"""Validate quota optimization and checkpoint recovery on UCI household power data."""
from decimal import Decimal
import hashlib
import heapq
import json
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import zipfile


def costs(archive, output):
    with zipfile.ZipFile(archive) as z, z.open("household_power_consumption.txt") as data:
        assert next(data).split(b";")[2] == b"Global_active_power"
        for line in data:
            value = line.split(b";", 3)[2]
            if value in (b"?", b""):
                continue
            watts = Decimal(value.decode("ascii")) * 1000
            assert watts == int(watts)
            output.write(struct.pack("<I", int(watts)))
            yield int(watts)


engine, archive = sys.argv[1:]
assert hashlib.sha256(Path(archive).read_bytes()).hexdigest() == "9f84b46ade8a2d8e1286ec4b2b6c2987a45a755c59f263be3b3b3d10dfbda3ff"
with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    source = root / "watts.u32"
    with source.open("wb") as out:
        best = heapq.nsmallest(4096, ((w, i) for i, w in enumerate(costs(archive, out))))
    rows = source.stat().st_size // 4
    assert rows == 2049280
    for threads in ("2", "1"):
        command = [sys.executable, Path(__file__).with_name("isolated-solver.py"),
                   "--engine", engine, "--memory-mib", "96", "--pool", root, "--",
                   "--solve-quota", source, "4096", root / "checkpoints", threads]
        result = json.loads(subprocess.check_output(command, timeout=90))
        assert result["rows"] == rows and result["cost"] == sum(w for w, _ in best)
        assert result["selected"] == [i for _, i in best]
        assert result["reused"] == (2 if threads == "1" else 0)
        print(rows, "readings, cost", result["cost"], "reused", result["reused"])
