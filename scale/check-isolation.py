"""Enforce a real file-size ceiling during DML and run a concurrent limited solver."""
import json
from pathlib import Path
import resource
import shutil
import subprocess
import sys
import tempfile


def restrict():
    resource.setrlimit(resource.RLIMIT_FSIZE, (1024, 1024))


with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    engine = shutil.copy(sys.argv[1], root / "engine")
    db = root / "db"
    def sql(text):
        return subprocess.check_output([engine, db], input=text.encode(), timeout=30)

    sql("CREATE TABLE t(id INT); INSERT INTO t VALUES(1);")
    old = (db / "commit.wal").read_bytes()
    failed = subprocess.run([engine, db], input=b"INSERT INTO t VALUES(2);",
                            preexec_fn=restrict, capture_output=True, timeout=30)
    assert failed.returncode != 0 and (db / "commit.wal").read_bytes() == old
    for mode in ("--recover", "--verify"):
        subprocess.run([engine, mode, db], check=True)
    assert sql("SELECT id FROM t;") == b"id\n1\n"
    costs = root / "costs"
    with costs.open("wb") as f:
        f.truncate(40000000)
    cmd = [sys.executable, Path(__file__).with_name("isolated-solver.py"), "--engine", engine,
           "--memory-mib", "96", "--cpu-seconds", "60", "--", "--solve-quota",
           costs, "64", root / "work", "2"]
    with subprocess.Popen(cmd, stdout=subprocess.PIPE) as solver:
        for i in range(2, 22):
            sql(f"INSERT INTO t VALUES({i});")
        output, _ = solver.communicate(timeout=90)
        assert solver.returncode == 0
        result = json.loads(output)
        assert result["rows"] == 10000000 and result["selected"] == list(range(64))
    assert sql("SELECT COUNT(*) AS n FROM t;") == b"n\n21\n"
    subprocess.run([engine, "--verify", db], check=True)
    print("limited write rollback, 10M solver and concurrent DML OK")
