"""Exercise compact metadata across every byte boundary and measure parser allocations."""
import hashlib
import os
import time
import json
import sqlite3
import tempfile
import tracemalloc
import zlib
from contextlib import closing
from pathlib import Path
from unittest.mock import patch

from cluster import Cluster, digest
from page_map import PageMap, tokens
from stream_meta import blocks, compact, encoded, wal_info


def fragments(data):
    for i in range(len(data) + 1):
        yield (data[:i], data[i:])
    yield (data[i:i+1] for i in range(len(data)))


def envelope(payload):
    return b"DSW2" + zlib.crc32(payload).to_bytes(4, "little") + payload


def reject(function, *args):
    try:
        function(*args)
    except ValueError:
        return
    raise AssertionError("corrupt input accepted")


# Exercise distinct keys as well as repeated hashes. A full scratch volume
# must stop construction, never silently return a partial index.
limited = PageMap()
limited.db.execute("PRAGMA max_page_count=4")
try:
    limited.vector("data").extend(f"{i:064x}" for i in range(10000))
except sqlite3.OperationalError as error:
    assert "full" in str(error).lower(), error
else:
    raise AssertionError("page index ignored disk limit")
del limited

tracemalloc.start()
published = PageMap()
published.vector("unique").extend(f"{i:064x}" for i in range(100000))
logical = published.finish()
assert logical < 8 << 20
assert published.locate(f"{100001:064x}") is None
assert published.locate(f"{99999:064x}") == ("unique", 99999 * 4096)
assert sum(map(len, tokens(published))) == len('{"unique": []}') + 100000 * 68 - 2
peak = tracemalloc.get_traced_memory()[1]
tracemalloc.stop()
print("publish map bytes", logical, "Python peak", peak)
assert peak < 4 << 20
del published

# Force a version-private chunked descriptor, including empty files and
# many files sharing one block. No etcd process needed for this round trip.
objects = {}
node = object.__new__(Cluster)
node.get = objects.get
node.compare = lambda key, value: None
node.put = lambda key, value, conditions: objects.setdefault(key, value) == value
tags = node._store_vector(iter(["a" * 64]))
refs = {str(i): tags for i in range(2200)}
refs["empty"] = []
header = node.pack(dict(version="v", lineage="test", refs=refs, layout="refs1",
                        map_sha256=digest(json.dumps(refs, sort_keys=True).encode())))
assert len(json.loads(header)["chunks"]) >= 2
expanded = node.manifest(header)["pages"]
assert expanded["empty"] == [] and expanded["2199"] == ["a" * 64]
objects.pop(next(key for key in objects if key.startswith("wal/")))
reject(node.manifest, header)

pages = {"a.rows": [], "b.rows": ["f" * 64, "1" * 64], "c.rows": ["f" * 64]}
manifest = dict(pages=pages, map_sha256=hashlib.sha256(json.dumps(pages).encode()).hexdigest())
raw = b"".join(encoded(manifest))
assert raw == json.dumps(manifest, separators=(",", ":")).encode()
restored = PageMap()
assert compact([raw], restore=True, destination=restored)["pages"] is restored
assert b"".join(encoded(dict(manifest, pages=restored))) == raw
assert restored.locate("1" * 64) == ("b.rows", 4096)
restored.db.execute("UPDATE refs SET tag=zeroblob(32) WHERE file=1 AND pos=1")
reject(list, restored["b.rows"])

with closing(sqlite3.connect(":memory:")) as cache:
    cache.execute("CREATE TABLE live(tag BLOB PRIMARY KEY)")
    for parts in fragments(raw):
        chunks = list(parts)
        assert compact(chunks, restore=True) == manifest
        assert compact(chunks, cache)["pages"] == {"a.rows": 0, "b.rows": 2, "c.rows": 1}
    assert cache.execute("SELECT count(*) FROM live").fetchone()[0] == 2
    reject(compact, [raw.replace(b"f"*64, b"a"*64)], cache)
    reject(compact, [raw[:raw.index(b"1"*64)]], cache)

wal = envelope(b'{"files":{"a.rows":{"len":4097,"pages":[0,4294967295]},"b":{"len":0,"pages":[]}}}')
# Simulate the object store to test a first publication spanning two full
# reference blocks plus one partial block, without any prior page map.
with tempfile.TemporaryDirectory() as scratch:
    root = Path(scratch)
    redo = root / ".redo-test"
    redo.mkdir()
    page = b"a" * 4096
    with (redo / "rows").open("wb") as image:
        for _ in range(4096):
            image.write(page)
        image.write(b"tail")
    checks = [zlib.crc32(page)] * 4096 + [zlib.crc32(b"tail")]
    log = dict(generation=".generation-test", files=dict(rows=dict(len=4096**2+4, pages=checks)))
    (root / "commit.wal").write_bytes(envelope(json.dumps(log, separators=(",", ":")).encode()))
    node = Cluster(dict(name="blocks", servers=["http://127.0.0.1:1"], shared_maps=True), "unused")
    objects = {}
    node.put = lambda key, value, conditions: objects.setdefault(key, value) == value
    node.get = objects.get
    node.call = lambda route, body: {"succeeded": True}
    node.upload_batch = lambda pending: pending.clear()
    with patch("cluster.subprocess.run"), patch("page_map.PageVector.__iter__", side_effect=AssertionError):
        node.publish(root)
    tags = json.loads(node.head)["refs"]["rows"]
    assert len(tags) == 3 and tags[0] == tags[1] != tags[2]
    assert node.manifest(node.head)["pages"]["rows"] == [digest(page)] * 4096 + [digest(b"tail")]

for invalid in (b",1", b"1,", b"01,2", b"1,,2", b"-0,1", b"1, 2", b"1,2e0", b"1,4294967296"):
    broken = envelope(wal[8:].replace(b"0,4294967295", invalid))
    for parts in fragments(broken):
        reject(wal_info, parts)
for parts in fragments(wal):
    info, signature = wal_info(parts)
    assert info["files"]["a.rows"]["page_stamp"] == hashlib.sha256(b"0,4294967295").digest()
    assert info["files"]["a.rows"]["pages"] == 2 and signature == hashlib.sha256(wal).hexdigest()
reject(wal_info, [wal[:4] + bytes(4) + wal[8:]])
reject(wal_info, [envelope(wal[8:].replace(b"4097", b"4096"))])
reject(wal_info, [envelope(wal[8:].replace(b"4294967295", b"4294967296"))])

with tempfile.TemporaryDirectory() as tmp, closing(sqlite3.connect(str(Path(tmp) / "marks"))) as db:
    db.execute("CREATE TABLE live(tag BLOB PRIMARY KEY) WITHOUT ROWID")
    # Repeated hashes model a large zero-filled file. Generate bounded batches
    # outside the measurement to isolate the parser from fixture creation.
    with tempfile.TemporaryFile() as data:
        data.write(b'{"pages":{"a":[')
        tag = b'"' + b"0"*64 + b'"'
        check = hashlib.sha256(b'{"a": [')
        for i in range(256):
            data.write((b"," if i else b"") + b",".join([tag]*1024))
            check.update((b", " if i else b"") + b", ".join([tag]*1024))
        check.update(b"]}")
        data.write(b']},"map_sha256":"' + check.hexdigest().encode() + b'"}')
        data.seek(0)
        tracemalloc.start()
        assert compact(blocks(data), db)["pages"]["a"] == 262144
        peak = tracemalloc.get_traced_memory()[1]
        tracemalloc.stop()
        print("manifest bytes", data.tell(), "Python peak", peak)
        assert peak < 4 << 20
        data.seek(0)
        tracemalloc.start()
        restored = PageMap()
        compact(blocks(data), restore=True, destination=restored)
        size = restored.finish()
        assert len(restored["a"]) == 262144
        assert sum(1 for _ in restored["a"]) == 262144
        peak = tracemalloc.get_traced_memory()[1]
        tracemalloc.stop()
        print("restore map bytes", size, "Python peak", peak)
        assert peak < 4 << 20
    with tempfile.TemporaryFile() as data:
        data.write(b"DSW2" + bytes(4))
        crc = 0
        def emit(part):
            global crc
            data.write(part)
            crc = zlib.crc32(part, crc)
        groups = int(os.environ.get("SCALE_WAL_GROUPS", "1024"))
        assert groups > 0
        emit(b'{"files":{"a":{"len":' + str(groups * 1024 * 4096).encode() + b',"pages":[')
        for i in range(groups):
            emit((b"," if i else b"") + b",".join([b"3812950661"]*1024))
        emit(b"]}}}")
        data.seek(4)
        data.write(crc.to_bytes(4, "little"))
        data.seek(0)
        tracemalloc.start()
        started = time.monotonic()
        assert wal_info(blocks(data))[0]["files"]["a"]["pages"] == groups * 1024
        peak = tracemalloc.get_traced_memory()[1]
        tracemalloc.stop()
        print("WAL bytes", data.tell(), "Python peak", peak, "seconds", time.monotonic() - started)
        assert peak < 4 << 20
