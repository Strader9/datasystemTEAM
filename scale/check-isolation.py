"""Enforce a real file-size ceiling during DML and run a concurrent limited solver."""
import json
import os
import signal
import time
import fcntl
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
           "--pool", root, "--wall-seconds", "90", "--memory-mib", "96", "--cpu-seconds", "60", "--", "--solve-quota",
           costs, "64", root / "work", "2"]
    (root / "max-slots").write_text("1")
    (root / "max-cores").write_text("1")
    cmd[2:2] = ["--slots", "4", "--cores", "4"]
    with (root / "slot-0.lock").open("a+b") as held:
        fcntl.flock(held, fcntl.LOCK_EX)
        busy = subprocess.run(cmd, capture_output=True, timeout=10)
        assert busy.returncode == 75 and not (root / "work").exists()
        assert sql("SELECT id FROM t;") == b"id\n1\n"
    (root / "max-slots").write_text("4")
    (root / "memory-mib").write_text("128")
    fifo = root / "blocked-input"
    os.mkfifo(fifo)
    blocked = cmd.copy()
    blocked[blocked.index(costs)] = fifo
    blocked[blocked.index("--wall-seconds") + 1] = "3"
    cpus = sorted(os.sched_getaffinity(0))
    reserve = int(len(cpus) > 1)
    blocked[2:2] = ["--reserve-cores", str(reserve), "--open-files", "64"]
    with subprocess.Popen(blocked) as busy_solver:
        for _ in range(100):
            if resource.prlimit(busy_solver.pid, resource.RLIMIT_NOFILE)[0] == 64:
                break
            time.sleep(.005)
        assert resource.prlimit(busy_solver.pid, resource.RLIMIT_NOFILE)[0] == 64
        assert resource.prlimit(busy_solver.pid, resource.RLIMIT_CORE) == (0, 0)
        assert os.sched_getaffinity(busy_solver.pid) == {cpus[reserve]}
        contender = cmd.copy()
        contender[2:2] = ["--slots", "2"]
        denied = subprocess.run(contender, capture_output=True, timeout=10)
        assert denied.returncode == 75 and b"memory budget" in denied.stderr
        assert busy_solver.wait(timeout=10) == -signal.SIGALRM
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
