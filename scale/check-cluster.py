"""Start three disposable loopback etcd members and two independent Scale workspaces."""
import json
import base64
import os
import shutil
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import time
from cluster import Cluster

engine, etcd = sys.argv[1:3]
with tempfile.TemporaryDirectory() as temp:
    root = Path(temp)
    engine = shutil.copy(engine, root / "engine")
    sockets = [socket.socket() for _ in range(6)]
    for sock in sockets:
        sock.bind(("127.0.0.1", 0))
    urls = ["http://127.0.0.1:" + str(s.getsockname()[1]) for s in sockets]
    for sock in sockets:
        sock.close()
    members = ",".join(f"n{i}={urls[i+3]}" for i in range(3))
    procs = []
    try:
        for i in range(3):
            procs.append(subprocess.Popen([etcd, "--name", f"n{i}", "--data-dir", root / str(i),
                "--initial-cluster", members, "--listen-client-urls", urls[i],
                "--advertise-client-urls", urls[i], "--listen-peer-urls", urls[i+3],
                "--initial-advertise-peer-urls", urls[i+3], "--log-level", "error"]))
        cfg = dict(name="test", servers=urls[:3], ttl=10)
        a, b = Cluster(cfg, engine), Cluster(cfg, engine)
        for _ in range(100):
            try:
                if a.acquire():
                    break
            except OSError:
                time.sleep(.1)
        assert not b.acquire()
        assert len(a.preflight()["members"]) == 3
        duplicate = Cluster(dict(cfg, servers=[urls[0], urls[1], urls[0]]), engine)
        try:
            duplicate.preflight()
        except ValueError:
            pass
        else:
            raise AssertionError("duplicate member accepted")
        if len(sys.argv) > 3:
            from real_cluster import exercise
            exercise(engine, root, urls[:3], Path(sys.argv[3]))
            cfg["name"] = "following"
            a = Cluster(cfg, engine)
            b = Cluster(cfg, engine)
            assert a.acquire()
        db = root / "one"
        def sql(db, query):
            return subprocess.check_output([engine, db], input=query.encode())
        sql(db, "CREATE TABLE t(id INT); INSERT INTO t VALUES(1);")
        assert a.acquire(True)
        a.publish(db)
        baseline = root / "baseline"
        b.restore(baseline, b.get("head"))
        sql(db, "INSERT INTO t VALUES(2);")
        a.publish(db)
        total = sum(map(len, json.loads(a.head)["pages"].values()))
        assert 0 < a.uploaded < total
        print("incremental", a.uploaded, "of", total, flush=True)
        other = root / "two"
        gap = Cluster(dict(cfg, name="empty"), engine)
        gap.head = b.head
        try:
            gap.next_commit(a.head)
        except ValueError:
            pass
        else:
            raise AssertionError("skipped missing WAL link")
        assert b.next_commit(a.head) == a.head
        b.restore(other, b.next_commit(b.get("head")), baseline)
        assert sql(other, "SELECT id FROM t ORDER BY id;") == b"id\n1\n2\n"
        procs[0].terminate()
        procs[0].wait()
        for _ in range(160):
            if b.acquire():
                break
            time.sleep(.1)
        b.fence()
        a.servers = b.servers
        sql(db, "INSERT INTO t VALUES(99);")
        try:
            a.publish(db)
        except RuntimeError as error:
            assert "fenced" in str(error)
        else:
            raise AssertionError("old leader published")
        sql(other, "INSERT INTO t VALUES(3);")
        b.publish(other)
        final = root / "three"
        a.restore(final, a.get("head"))
        assert sql(final, "SELECT id FROM t ORDER BY id;") == b"id\n1\n2\n3\n"
        print("quorum takeover and stale writer rejection OK")
        # Two independent gateway workspaces never share database files.
        cfg["servers"] = urls[1:3]
        config = root / "cluster.json"
        config.write_text(json.dumps(cfg))
        services = []
        try:
            for i in range(2):
                state = root / f"state{i}"
                state.mkdir()
                (state / "roles.json").write_text(json.dumps({str(os.getuid()): "writer"}))
                work = root / f"work{i}"
                work.mkdir()
                service = subprocess.Popen([sys.executable, Path(__file__).with_name("gateway.py"),
                    work, state, root / f"unused{i}", "--cluster", config, "--engine", engine])
                services.append(service)
                if i == 1:
                    def wait_for_shadow():
                        generation = json.loads(base64.b64decode(
                            b.manifest(b.get("head"))["wal"])[8:])["generation"]
                        for _ in range(200):
                            assert service.poll() is None and not (state / "scale.sock").exists()
                            for ptr in work.glob("*/db/current-generation"):
                                try:
                                    if ptr.read_text() == generation:
                                        return
                                except FileNotFoundError:
                                    pass
                            time.sleep(.05)
                        raise AssertionError("candidate missed current version")

                    wait_for_shadow()
                    with socket.socket(socket.AF_UNIX) as writer:
                        writer.settimeout(20)
                        writer.connect(str(root / "state0" / "scale.sock"))
                        writer.sendall(b'{"sql":"INSERT INTO t VALUES(5)"}\n')
                        with writer.makefile("rb") as stream:
                            assert json.loads(stream.readline())["status"]
                    wait_for_shadow()
                    services[0].kill()
                    services[0].wait()
                for _ in range(600):
                    assert service.poll() is None
                    if (state / "scale.sock").exists():
                        break
                    time.sleep(.05)
                with socket.socket(socket.AF_UNIX) as client:
                    client.settimeout(20)
                    client.connect(str(state / "scale.sock"))
                    query = "INSERT INTO t VALUES(4)" if i == 0 else "SELECT id FROM t ORDER BY id"
                    client.sendall(json.dumps({"sql": query}).encode() + b"\n")
                    with client.makefile("rb") as stream:
                        result = json.loads(stream.readline())
                    if i == 0:
                        assert result["status"]
                    else:
                        assert result["rows"] == [[1], [2], [3], [4], [5]]
            print("gateway takeover across private workspaces OK")
        finally:
            for service in services:
                if service.poll() is None:
                    service.kill()
                service.wait()
        procs[1].terminate()
        procs[1].wait()
        minority = Cluster(dict(cfg, servers=[urls[2]]), engine)
        try:
            minority.acquire()
        except (OSError, RuntimeError):
            pass
        else:
            raise AssertionError("minority unexpectedly returned a linearizable read")
        print("no quorum, election unavailable as expected")
    finally:
        for p in procs:
            if p.poll() is None:
                p.terminate()
            p.wait()
