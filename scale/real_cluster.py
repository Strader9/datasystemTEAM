"""Optional UCI regression against a disposable three-member etcd cluster."""
import csv
import hashlib
import io
import json
import os
from pathlib import Path
import subprocess
import sqlite3
from zipfile import ZipFile

from cluster import Cluster


def exercise(engine, root, config, retail):
    source = root / "source"
    cfg = dict(config, name="real", ttl=60, history_limit=5)
    primary, replica = Cluster(cfg, engine), Cluster(cfg, engine)

    def run(*args, sql=""):
        return subprocess.check_output([engine, *args], input=sql.encode(), timeout=180).decode().strip()

    bike = Path("target/uci-bike.zip")
    assert hashlib.sha256(bike.read_bytes()).hexdigest() == (
        "b70182d0d0508e9abbb79306ce5c0cec34869000f8220175ac83d11dbe845401")
    with ZipFile(bike) as archive:
        daily = {r["dteday"]: int(r["cnt"]) for r in
                 csv.DictReader(io.StringIO(archive.read("day.csv").decode()))}
        (root / "rides.csv").write_bytes(archive.read("hour.csv"))
    for name, path, count in (("sales", retail / "sales.csv", 541909),
                              ("rides", root / "rides.csv", 17379)):
        assert json.loads(run("--import-file", source, name, path))["count"] == count
    run(source, sql="CREATE TABLE dailychecks(id INT, rides INT);")
    run(source, sql="CREATE TABLE sample(id INT, rides INT); INSERT INTO sample VALUES(1,987654321);")
    grouped = "SELECT dteday,SUM(cnt) AS n FROM rides GROUP BY dteday ORDER BY dteday;"
    totals = "SELECT COUNT(*) AS n,SUM(qty) AS units,SUM(price4*qty) AS net FROM sales;"
    expected = run(source, sql=totals)
    run("--scrub", source)
    assert primary.acquire()
    primary.publish(source)
    assert "chunks" in json.loads(primary.head)
    print("initial pages", primary.uploaded, "chunks", len(json.loads(primary.head)["chunks"]), flush=True)
    old = root / "warm"
    replica.restore(old, replica.get("head"))
    assert run(old, sql=totals) == expected
    assert run(old, sql=grouped).splitlines()[1:] == [
        f"{day}\t{daily[day]}" for day in sorted(daily)]
    print("validated", len(daily), "daily totals", expected, flush=True)
    # A damaged cached image must never be propagated to the next replica.
    gen = (old / "current-generation").read_text()
    redo = old / gen.replace(".generation-", ".redo-")
    file = max(redo.iterdir(), key=lambda p: p.stat().st_size)
    with file.open("r+b") as f:
        byte = f.read(1)
        f.seek(0)
        f.write(bytes([byte[0] ^ 1]))
    failed = subprocess.run([engine, "--scrub", old], capture_output=True, timeout=120)
    assert failed.returncode == 1 and b"image checksum mismatch" in failed.stderr, failed
    assert primary.acquire(True)
    history = Cluster(cfg, engine)
    history.head = replica.head
    primary.shared_maps = True
    primary.verify_every = 3
    for i, value in enumerate(daily.values(), 1):
        run(source, sql=f"INSERT INTO dailychecks VALUES({i},{value});")
        run(source, sql=f"UPDATE sample SET rides={value} WHERE id=1; OPTIMIZE TABLE sample;")
        primary.publish(source)
        print("replica hashed", primary.hashed, "reused", primary.skipped, "index bytes", primary.map_bytes, flush=True)
        print("kernel checked", primary.checked, "cached", primary.cached, "reused vectors", primary.reused_vectors, flush=True)
        if i > 1:
            assert primary.reused_vectors and primary.map_bytes < 100000
        if i in (2, 3, 5):
            assert primary.cached > 100000000 and primary.checked < 1000000
        else:
            assert primary.cached == 0
        assert primary.skipped > 20000 and primary.hashed < 100
        assert primary.uploaded < 10
        if i == 5:
            break
    for _ in range(5):
        assert history.head != primary.head
        history.head = history.next_commit(primary.head)
    assert history.head == primary.head
    first = json.loads(replica.head)
    assert first["private_chunks"]
    prefix = "wal/" + first["version"] + "/manifest/"
    assert primary.get(prefix + first["chunks"][0])
    run(source, sql="INSERT INTO dailychecks VALUES(6,0);")
    primary.publish(source)
    assert all(primary.get(prefix + tag) is None for tag in first["chunks"])
    assert replica.next_commit(primary.head) == primary.head
    assert history.next_commit(primary.head) == primary.head
    print("expired manifest removed, both catch-up paths OK", flush=True)
    budget = primary.gc_index_kib
    primary.gc_index_kib = 8
    try:
        primary.collect(dry_run=False)
    except sqlite3.OperationalError as error:
        assert error.sqlite_errorcode == sqlite3.SQLITE_FULL
    else:
        raise AssertionError("mark index exceeded quota")
    finally:
        primary.gc_index_kib = budget
    primary.fence()
    preview = primary.collect()
    assert preview["index_bytes"] > 8192
    assert preview["pages"] > 0, preview
    assert preview["versions"] == 6 and preview["live_pages"] > 5000
    assert primary.collect(dry_run=False) == preview
    assert primary.collect()["pages"] == 0
    print("collection", preview, flush=True)
    new = root / "updated"
    replica.restore(new, replica.get("head"), old)
    assert replica.reused > 5000 and 0 < replica.fetched < 30
    assert run(new, sql=totals) == expected
    assert run(new, sql="SELECT SUM(rides) AS n FROM dailychecks;") == (
        "n\n" + str(sum(list(daily.values())[:5])))
    assert replica.linked > 0
    print("linked images", replica.linked, "warm restore fetched", replica.fetched, "reused", replica.reused, flush=True)
    fault = subprocess.run([engine, "--recover", old],
                           env={**os.environ, "DATASYSTEM_TEST_FAILPOINT": "after_redo_repair"})
    assert fault.returncode == 86
    run("--recover", old)
    run("--verify", old)
    assert run(old, sql=totals) == expected
    print("interrupted redo repair OK", flush=True)
