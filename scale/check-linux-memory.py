"""Exercise the Linux engine under a real per-process address space limit."""
import json
import os
from pathlib import Path
import resource
import subprocess
import tempfile

ENGINE = Path(os.environ.get("CARGO_TARGET_DIR", "target")) / "x86_64-unknown-linux-musl/debug/datasystem_team"
COUNT = 50000


def restrict():
    resource.setrlimit(resource.RLIMIT_AS, (128 << 20, 128 << 20))


def run(*args, sql=""):
    return subprocess.run(
        [ENGINE, *args], input=sql, text=True, stdout=subprocess.PIPE,
        check=True, preexec_fn=restrict, timeout=120,
        env={**os.environ, "DATASYSTEM_PROFILE": "compact"},
    ).stdout.strip()


with tempfile.TemporaryDirectory() as tmp:
    db = Path(tmp) / "db"
    csv = Path(tmp) / "orders.csv"
    with csv.open("w") as f:
        f.write("id,amount\n")
        for i in range(1, COUNT + 1):
            f.write(f"{i},{i % 991}\n")
    assert json.loads(run("--import-file", db, "orders", csv))["count"] == COUNT
    run(db, sql="CREATE INDEX ix ON orders(id);")
    assert run(db, sql="SELECT SUM(amount) AS s FROM orders;") == (
        "s\n" + str(sum(i % 991 for i in range(1, COUNT + 1))))
    query = {"sql": "SELECT id,amount FROM orders WHERE id>? ORDER BY id", "params": [0]}
    for start in (1, 65):
        page = json.loads(run("--request", db, sql=json.dumps(query)))
        assert page["total"] == COUNT
        assert page["rows"] == [[i, i % 991] for i in range(start, start + 64)]
        query["cursor"] = page["cursor"]
    assert run("--recover", db) == "RECOVER repaired_files=0"
    print(COUNT, "rows OK, peak child RSS KiB", resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss)
