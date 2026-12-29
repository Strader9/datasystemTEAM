"""Exercise compact metadata across every byte boundary and measure parser allocations."""
import hashlib
import json
import sqlite3
import tempfile
import tracemalloc
import zlib
from contextlib import closing
from pathlib import Path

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
assert published.locate(f"{99999:064x}") == ("unique", 99999 * 4096)
assert sum(map(len, tokens(published))) == len('{"unique": []}') + 100000 * 68 - 2
peak = tracemalloc.get_traced_memory()[1]
tracemalloc.stop()
print("publish map bytes", logical, "Python peak", peak)
assert peak < 4 << 20
del published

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
        emit(b'{"files":{"a":{"len":4294967296,"pages":[')
        for i in range(1024):
            emit((b"," if i else b"") + b",".join([b"3812950661"]*1024))
        emit(b"]}}}")
        data.seek(4)
        data.write(crc.to_bytes(4, "little"))
        data.seek(0)
        tracemalloc.start()
        assert wal_info(blocks(data))[0]["files"]["a"]["pages"] == 1048576
        peak = tracemalloc.get_traced_memory()[1]
        tracemalloc.stop()
        print("WAL bytes", data.tell(), "Python peak", peak)
        assert peak < 4 << 20
