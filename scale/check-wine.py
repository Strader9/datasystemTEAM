"""Concurrent replay of UCI Wine Quality, Cortez et al. 2009, CC BY 4.0, doi:10.24432/C56S3T."""
from concurrent.futures import ThreadPoolExecutor
import csv
from decimal import Decimal
import hashlib
import io
import os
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
fault_interval = int(sys.argv[3]) if len(sys.argv) > 3 else 0
backup_interval = int(sys.argv[4]) if len(sys.argv) > 4 else 0
repair_every = int(sys.argv[5]) if len(sys.argv) > 5 else 0
assert rounds > 0 and min(fault_interval, backup_interval, repair_every) >= 0
assert backup_interval or not repair_every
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
    # A reader may observe any subset of this round's eight atomic updates.
    subsets = {(0, 0, 0)}
    for delta in buckets:
        subsets |= {tuple(a + b for a, b in zip(state, delta)) for state in subsets}

    def interrupted(cycle):
        phase = ("after_frames", "before_publish")[(cycle // fault_interval) % 2]
        result = subprocess.run([engine, db], input=b"UPDATE tally SET balance=42 WHERE id=1;",
                                env={**os.environ, "DATASYSTEM_TEST_FAILPOINT": phase},
                                capture_output=True, timeout=120)
        assert result.returncode == 86, (cycle, result.stderr)

    def verify_snapshot(cycle, lines, expected):
        base = tuple((cycle - 1) * x for x in totals)
        assert len(lines) == expected * 2
        last = 0
        for line in lines[1::2]:
            n, q, ph, balance = map(int, line.split())
            assert n == -balance and n >= last and 0 <= q <= 10*n and 0 <= ph <= 500*n
            assert (n - base[0], q - base[1], ph - base[2]) in subsets, (cycle, line)
            last = n

    def read(cycle):
        verify_snapshot(cycle, run(query * 20).splitlines(), 20)

    scrub = os.environ.get("SCALE_SOAK_SCRUB") == "1"

    def scan():
        subprocess.run([engine, "--scrub", db], check=True, timeout=120)

    def backup(cycle):
        with tempfile.TemporaryDirectory(dir=root) as scratch:
            dest = Path(scratch) / "backup"
            for args in (("--backup", db, dest), ("--verify", dest / "db")):
                subprocess.run([engine, *args], check=True, stdout=subprocess.DEVNULL, timeout=120)
            rows = subprocess.check_output([engine, dest / "db"], input=query, text=True, timeout=120)
            verify_snapshot(cycle, rows.splitlines(), 1)
            if repair_every and (cycle // backup_interval) % repair_every == 0:
                # Never mutate a potentially hard-linked backup or the live database.
                clone = Path(shutil.copytree(dest / "db", Path(scratch) / "disposable"))
                gen = (clone / "current-generation").read_text()
                if (cycle // backup_interval // repair_every) % 2:
                    gen = gen.replace(".generation-", ".redo-")
                    phase = "after_redo_repair"
                else:
                    phase = "after_repair_sync"
                victim = next((clone / gen).glob("*.schema"))
                original = victim.read_bytes()
                if (cycle // backup_interval // repair_every) % 4 < 2:
                    # Same length and mtime, alternating live and redo copies.
                    stamp = victim.stat()
                    damaged = bytearray(original)
                    damaged[(cycle // backup_interval) % len(original)] ^= 1
                    victim.write_bytes(damaged)
                    os.utime(victim, ns=(stamp.st_atime_ns, stamp.st_mtime_ns))
                else:
                    victim.write_bytes(original[:len(original) // 2])
                bad = subprocess.run([engine, "--verify", clone], capture_output=True, timeout=120)
                assert bad.returncode == 1, bad
                if scrub:
                    failed = subprocess.run([engine, "--scrub", clone], capture_output=True, timeout=120)
                    assert failed.returncode == 1, failed
                crash = subprocess.run([engine, "--recover", clone], capture_output=True, timeout=120,
                                       env={**os.environ, "DATASYSTEM_TEST_FAILPOINT": phase})
                assert crash.returncode == 86, crash
                for mode in ("--recover", "--verify"):
                    subprocess.run([engine, mode, clone], check=True, stdout=subprocess.DEVNULL, timeout=120)
                assert victim.read_bytes() == original
                assert subprocess.check_output([engine, clone], input=query, text=True, timeout=120) == rows

    # Bound telemetry memory even during multi-day runs. Include process startup.
    histogram = [0] * 33
    worst_us = peak_bytes = 0

    def timed(fn, *args):
        begin = time.monotonic_ns()
        fn(*args)
        return (time.monotonic_ns() - begin) // 1000

    def p99_upper(bins):
        count = 0
        total = sum(bins)
        for bits, frequency in enumerate(bins):
            count += frequency
            if count * 100 >= total * 99:
                return (1 << bits) - 1

    # Sample after all subprocesses have exited. An interrupted publication may
    # still leave staging files until the next successful writer.
    budget = int(os.environ.get("SCALE_SOAK_MAX_BYTES", "0"))
    fd_dir = Path("/proc/self/fd")
    initial_fds = len(list(fd_dir.iterdir())) if fd_dir.is_dir() else None
    window = [0] * len(histogram)
    start = window_start = time.monotonic()
    with ThreadPoolExecutor(max_workers=14) as pool:
        for cycle in range(1, rounds + 1):
            jobs = [pool.submit(timed, write, b) for b in buckets] + [pool.submit(read, cycle) for _ in range(4)]
            if scrub:
                jobs.insert(0, pool.submit(scan))
            if fault_interval and cycle % fault_interval == 0:
                jobs.insert(0, pool.submit(interrupted, cycle))
            if backup_interval and cycle % backup_interval == 0:
                jobs.append(pool.submit(backup, cycle))
            for job in jobs:
                elapsed = job.result()
                if elapsed is not None:
                    histogram[elapsed.bit_length()] += 1
                    worst_us = max(worst_us, elapsed)
                    window[elapsed.bit_length()] += 1
            assert tuple(map(int, run(query).splitlines()[1].split())) == tuple(
                cycle * x for x in (*totals, -totals[0]))
            if cycle % 10 == 0 or cycle == rounds:
                assert run("", "--verify").startswith("VERIFY files=")
                assert run("", "--recover") == "RECOVER repaired_files=0"
                size = sum(f.stat().st_size for f in db.rglob("*") if f.is_file())
                peak_bytes = max(size, peak_bytes)
                if budget and size > budget:
                    raise AssertionError((cycle, "database bytes", size, budget))
                if initial_fds is not None:
                    current = len(list(fd_dir.iterdir()))
                    assert current <= initial_fds + 4, (cycle, "driver descriptors", current, initial_fds)
                if cycle % 500 and cycle != rounds:
                    continue
                print(cycle, "rounds", 8 * cycle, "writes", 80 * cycle, "snapshots",
                      round(time.monotonic() - start, 2), "seconds",
                      "writer p99 <=", p99_upper(histogram), "us, max", worst_us, "us",
                      "window p99 <=", p99_upper(window), "us",
                      "window writes/s", round(sum(window) / (time.monotonic() - window_start), 1),
                      "crashes", cycle // fault_interval if fault_interval else 0,
                      "verified backups", cycle // backup_interval if backup_interval else 0,
                      "interrupted repairs", cycle // backup_interval // repair_every if repair_every else 0,
                      "db bytes", size, "sampled peak", peak_bytes, flush=True)
                window = [0] * len(histogram)
                window_start = time.monotonic()
    # Let a sole writer reclaim the last interrupted transaction after all readers exit.
    if fault_interval:
        assert run("UPDATE tally SET balance=balance WHERE id=1;") == "UPDATE 1"
        assert not list(db.glob(".pending-commit-*"))
        assert not list(db.glob(".tmp*"))
        assert tuple(map(int, run(query).splitlines()[1].split())) == tuple(
            rounds * x for x in (*totals, -totals[0]))
        assert run("", "--verify").startswith("VERIFY files=")
        print("post-cleanup bytes", sum(f.stat().st_size for f in db.rglob("*") if f.is_file()))
