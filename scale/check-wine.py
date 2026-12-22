"""Concurrent replay of UCI Wine Quality, Cortez et al. 2009, CC BY 4.0, doi:10.24432/C56S3T."""
from concurrent.futures import ThreadPoolExecutor
import csv
from decimal import Decimal
import hashlib
import io
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time
from zipfile import ZipFile

source = Path("target/uci-wine.zip").read_bytes()
assert hashlib.sha256(source).hexdigest() == "3ed56667f4b828242bd732d7d1dd7f2861e54432239d7fa63877014cbb0304d4"
rounds = int(sys.argv[2])
assert rounds > 0
with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    engine = shutil.copy(sys.argv[1], root / Path(sys.argv[1]).name)
    db = root / "db"

    def run(sql, *args):
        return subprocess.check_output([engine, *args, db], input=sql, text=True, timeout=120).strip()

    buckets = [[0, 0, 0] for _ in range(8)]
    with ZipFile(io.BytesIO(source)) as archive:
        for color in ("red", "white"):
            data = archive.read(f"winequality-{color}.csv").decode()
            for i, row in enumerate(csv.DictReader(io.StringIO(data), delimiter=";")):
                group = buckets[i % len(buckets)]
                group[0] += 1
                group[1] += int(row["quality"])
                group[2] += int(Decimal(row["pH"]) * 100)
    totals = tuple(map(sum, zip(*buckets)))
    assert totals[0] == 6497
    run("CREATE TABLE tally(id INT PRIMARY KEY,n INT,q INT,ph INT,balance INT);"
        "INSERT INTO tally VALUES(1,0,0,0,0);")

    def write(batch):
        n, q, ph = batch
        assert run(f"UPDATE tally SET n=n+{n},q=q+{q},ph=ph+{ph},balance=balance-{n} WHERE id=1;") == "UPDATE 1"

    query = "SELECT n,q,ph,balance FROM tally;\n"
    def read():
        lines = run(query * 20).splitlines()
        assert len(lines) == 40
        last = 0
        for line in lines[1::2]:
            n, q, ph, balance = map(int, line.split())
            assert n == -balance and n >= last and 0 <= q <= 10*n and 0 <= ph <= 500*n
            last = n

    # Bound telemetry memory even during multi-day runs. Include process startup.
    histogram = [0] * 33
    worst_us = peak_bytes = measured = 0

    def timed(fn, *args):
        begin = time.monotonic_ns()
        fn(*args)
        return (time.monotonic_ns() - begin) // 1000

    def p99_upper():
        count = 0
        for bits, frequency in enumerate(histogram):
            count += frequency
            if count * 100 >= measured * 99:
                return (1 << bits) - 1

    start = time.monotonic()
    with ThreadPoolExecutor(max_workers=12) as pool:
        for cycle in range(1, rounds + 1):
            jobs = [pool.submit(timed, write, b) for b in buckets] + [pool.submit(read) for _ in range(4)]
            for job in jobs:
                elapsed = job.result()
                if elapsed is not None:
                    histogram[elapsed.bit_length()] += 1
                    worst_us = max(worst_us, elapsed)
                    measured += 1
            assert tuple(map(int, run(query).splitlines()[1].split())) == tuple(
                cycle * x for x in (*totals, -totals[0]))
            if cycle % 10 == 0 or cycle == rounds:
                assert run("", "--verify").startswith("VERIFY files=")
                assert run("", "--recover") == "RECOVER repaired_files=0"
                size = sum(f.stat().st_size for f in db.rglob("*") if f.is_file())
                peak_bytes = max(size, peak_bytes)
                if cycle % 500 and cycle != rounds:
                    continue
                print(cycle, "rounds", 8 * cycle, "writes", 80 * cycle, "snapshots",
                      round(time.monotonic() - start, 2), "seconds",
                      "writer p99 <=", p99_upper(), "us, max", worst_us, "us",
                      "db bytes", size, "sampled peak", peak_bytes, flush=True)
