"""Exercise two service contenders, peer roles, replication and takeover on Linux."""
import json
import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import time

import standby
from guard import Audit

engine = Path(sys.argv[1]) if len(sys.argv) > 1 else standby.ENGINE
with tempfile.TemporaryDirectory() as tmp:
    state = Path(tmp)
    db, archive = state / "db", state / "archive"
    subprocess.run([engine, db], check=True,
                   input=b"CREATE TABLE t(id INT PRIMARY KEY); INSERT INTO t VALUES(1);"
                         b"CREATE TABLE notes(id INT PRIMARY KEY,tenant INT,msg TEXT);"
                         b"INSERT INTO notes VALUES(1,7,'a'),(2,8,'b');")
    args = [sys.executable, str(Path(__file__).with_name("gateway.py")), db,
            state, archive, "--engine", engine]

    key = state / "private.key"
    key.write_bytes(os.urandom(32))
    key.chmod(0o600)
    args.extend(["--audit-key", key])

    def role(name):
        (state / "roles.json").write_text(json.dumps({str(os.getuid()): name}))

    def request(sql):
        with socket.socket(socket.AF_UNIX) as client:
            client.settimeout(10)
            client.connect(str(state / "scale.sock"))
            client.sendall(json.dumps(sql if isinstance(sql, dict) else {"sql": sql}).encode() + b"\n")
            with client.makefile("rb") as stream:
                return json.loads(stream.readline())

    def events():
        return [json.loads(x) for x in (state / "audit.jsonl").read_text().splitlines()]

    def ready(proc):
        for _ in range(300):
            assert proc.poll() is None
            if (state / "audit.jsonl").exists() and any(
                    e["pid"] == proc.pid and e["event"] == "ready" for e in events()):
                return
            time.sleep(.05)
        raise AssertionError("takeover timed out")

    procs = []
    try:
        role("none")
        procs.append(subprocess.Popen(args))
        ready(procs[0])
        procs.append(subprocess.Popen(args))
        read = "SELECT id FROM t ORDER BY id"
        assert request(read)["error"] == "denied"
        role({"select": {"t": ["id"]}})
        with socket.socket(socket.AF_UNIX) as malformed:
            malformed.settimeout(10)
            malformed.connect(str(state / "scale.sock"))
            malformed.sendall(b"{bad json}\n")
            with malformed.makefile("rb") as stream:
                assert json.loads(stream.readline())["error"] == "denied"
        assert request({"table": "t", "columns": ["id"]})["rows"] == [[1]]
        assert request({"table": "t", "columns": ["secret"]})["error"] == "denied"
        assert request({"table": "x", "columns": ["id"]})["error"] == "denied"
        assert request(read)["error"] == "denied"
        role("reader")
        assert request(read)["rows"] == [[1]]
        assert request("/*test*/ DELETE FROM t")["error"] == "rejected"
        role("writer")
        (state / "roles.json").chmod(0o666)
        assert "error" in request("INSERT INTO t VALUES(2)")
        (state / "roles.json").chmod(0o600)
        assert request("INSERT INTO t VALUES(2)")["status"]
        standby.ENGINE = engine
        replica = standby.check(archive)
        assert (replica / "current-generation").read_bytes() == (db / "current-generation").read_bytes()
        assert len([e for e in events() if e["event"] == "ready"]) == 1
        procs[0].kill()
        procs[0].wait()
        ready(procs[1])
        assert request(read)["rows"] == [[1], [2]]
        assert request("INSERT INTO t VALUES(3)")["status"]
        role({"select": {"t": {"columns": ["id"], "where": {"id": 2}}}})
        assert request({"table": "t", "columns": ["id"]})["rows"] == [[2]]
        assert request({"table": "t", "columns": ["id"], "where": {"id": 1}})["error"] == "denied"
        role({"select": {"t": {"columns": ["id"], "where": {}}}})
        assert request({"table": "t", "columns": ["id"]})["error"] == "denied"
        role({"update": {"notes": {"key": "id", "where": {"tenant": 7}, "columns": ["msg"]}}})
        change = {"table": "notes", "key": 1, "changes": {"msg": "new ' text"}}
        assert request({**change, "key": 2})["error"] == "denied"
        assert request({**change, "changes": {"tenant": 9}})["error"] == "denied"
        assert request(change)["status"] == "UPDATE 1"
        role("reader")
        assert request("SELECT msg FROM notes ORDER BY id")["rows"] == [["new ' text"], ["b"]]
        records = events()
        assert len({e["epoch"] for e in records}) == 2
        assert sum(e["event"] == "finished" for e in records) == 19
        assert sum(e["event"] == "replicated" for e in records) == 5
        Audit(state, key)
        tampered = state / "tampered"
        tampered.mkdir()
        (tampered / "audit.jsonl").write_text((state / "audit.jsonl").read_text().replace(
            '"event": "elected"', '"event": "changed"', 1))
        try:
            Audit(tampered, key)
        except ValueError:
            pass
        else:
            raise AssertionError("changed audit accepted")
        print("peer roles, audit, replica and leader kill/takeover OK")
    finally:
        for proc in procs:
            if proc.poll() is None:
                proc.kill()
            proc.wait()
