"""Linux multi-domain recovery regression. UCI datasets and licenses in README."""
from collections import Counter
import csv
from decimal import Decimal
import hashlib
import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
from zipfile import ZipFile

engine = sys.argv[1]


def archive(name, checksum):
    path = Path(f"target/uci-{name}.zip")
    with path.open("rb") as stream:
        assert hashlib.file_digest(stream, "sha256").hexdigest() == checksum
    return ZipFile(path)


def run(*args, data=b""):
    return subprocess.check_output([engine, *args], input=data, timeout=120)


def check(name, columns, rows, sql, expected):
    with tempfile.TemporaryDirectory() as scratch:
        root = Path(scratch)
        db, backup, clone = root / "db", root / "backup", root / "clone"
        source = root / f"{name}.csv"
        with source.open("w", newline="") as out:
            writer = csv.writer(out)
            writer.writerow(columns)
            writer.writerows(rows)
        assert json.loads(run("--import-file", db, name, source))["count"] == len(rows)

        def validate(path):
            run("--scrub", path)
            request = {"sql": sql, "limit": 250}
            rows_seen = []
            while True:
                page = json.loads(run("--request", path, data=json.dumps(request).encode()))
                assert page["total"] == len(expected) and page["rows"]
                rows_seen.extend(page["rows"])
                if not page["cursor"]:
                    break
                assert len(rows_seen) < len(expected)
                request["cursor"] = page["cursor"]
            assert rows_seen == expected, name
            actual = run(path, data=(sql + ";").encode()).decode().splitlines()[1:]
            assert len(actual) == len(expected), (name, len(actual), len(expected))
            for line, row in zip(actual, expected):
                assert line == "\t".join(map(str, row)), (name, line, row)

        validate(db)
        run("--backup", db, backup)
        # Copy before injecting damage, since the backup can share live inodes.
        shutil.copytree(backup / "db", clone)
        gen = (clone / "current-generation").read_text()
        victim = max((clone / gen).glob("*.rows"), key=lambda f: f.stat().st_size)
        stamp = victim.stat()
        with victim.open("r+b") as f:
            f.seek(stamp.st_size // 2)
            bit = f.read(1)[0] ^ 1
            f.seek(-1, 1)
            f.write(bytes([bit]))
        os.utime(victim, ns=(stamp.st_atime_ns, stamp.st_mtime_ns))
        failure = subprocess.run([engine, "--scrub", clone], capture_output=True, timeout=120)
        assert failure.returncode == 1 and b"image checksum mismatch" in failure.stderr, failure
        run("--recover", clone)
        validate(clone)
        validate(db)
        print(name, len(rows), "rows", len(expected), "groups, recovery OK", flush=True)


# Mobility: compare hourly rider classes with independently supplied daily totals.
with archive("bike", "b70182d0d0508e9abbb79306ce5c0cec34869000f8220175ac83d11dbe845401") as z:
    daily = [[r["dteday"], int(r["cnt"])] for r in csv.DictReader(io.StringIO(z.read("day.csv").decode()))]
    rides = [(r["dteday"], r["hr"], r["casual"], r["registered"])
             for r in csv.DictReader(io.StringIO(z.read("hour.csv").decode()))]
assert len(rides) == 17379 and len(daily) == 731
check("rides", ["service_day", "slot", "casual", "members"], rides,
      "SELECT service_day,SUM(casual+members) AS n FROM rides GROUP BY service_day ORDER BY service_day", daily)

# Quality control: screen low scores, preserving pH as an exact integer.
samples = []
counts, acidity = Counter(), Counter()
with archive("wine", "3ed56667f4b828242bd732d7d1dd7f2861e54432239d7fa63877014cbb0304d4") as z:
    for color in ("red", "white"):
        data = io.StringIO(z.read(f"winequality-{color}.csv").decode())
        for row in csv.DictReader(data, delimiter=";"):
            score, ph = int(row["quality"]), int(Decimal(row["pH"]) * 100)
            samples.append((color, score, ph))
            if score < 5:
                counts[color] += 1
                acidity[color] += ph
assert len(samples) == 6497
check("samples", ["color", "score", "ph100"], samples,
      "SELECT color,COUNT(*) AS n,SUM(ph100) AS ph FROM samples WHERE score<5 GROUP BY color ORDER BY color",
      [[c, counts[c], acidity[c]] for c in sorted(counts)])

# Energy telemetry: retain missing minutes separately from observed zero load.
hours = {}
gaps, spikes = Counter(), Counter()
with archive("power", "9f84b46ade8a2d8e1286ec4b2b6c2987a45a755c59f263be3b3b3d10dfbda3ff") as z:
    with z.open("household_power_consumption.txt") as stream:
        next(stream)
        for line in stream:
            date, clock, power, _ = line.split(b";", 3)
            bucket = hours.setdefault((date, clock[:2]), [0, 0, 0])
            year = int(date[-4:])
            if power in (b"?", b""):
                bucket[1] += 1
                gaps[year] += 1
            else:
                bucket[0] += 1
                watts = int(Decimal(power.decode()) * 1000)
                bucket[2] = max(bucket[2], watts)
                spikes[year] = max(spikes[year], watts)
assert sum(v[0] for v in hours.values()) == 2049280 and sum(gaps.values()) > 0
check("meters", ["yr", "reading_date", "slot", "observed", "missing", "peak_w"],
      [(int(d[-4:]), d.decode(), int(h), *v) for (d, h), v in hours.items()],
      "SELECT yr,SUM(missing) AS gaps,MAX(peak_w) AS peak FROM meters GROUP BY yr ORDER BY yr",
      [[y, gaps[y], spikes[y]] for y in sorted(spikes)])
