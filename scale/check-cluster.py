"""Start three disposable loopback etcd members and two independent Scale workspaces."""
import json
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
    # Ephemeral test credentials for client and peer TLS on loopback only.
    ca, key, cert = root / "ca.pem", root / "node.key", root / "node.pem"
    def openssl(*args):
        subprocess.run(["openssl", *args], check=True, stderr=subprocess.PIPE)
    openssl("req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1", "-subj",
            "/CN=Scale Test CA", "-keyout", root / "ca.key", "-out", ca,
            "-addext", "basicConstraints=critical,CA:TRUE", "-addext", "keyUsage=critical,keyCertSign,cRLSign")
    openssl("req", "-newkey", "rsa:2048", "-nodes", "-subj", "/CN=scale-test",
            "-keyout", key, "-out", root / "node.csr")
    (root / "ext").write_text("subjectAltName=IP:127.0.0.1\nextendedKeyUsage=serverAuth,clientAuth\n")
    openssl("x509", "-req", "-in", root / "node.csr", "-CA", ca, "-CAkey", root / "ca.key",
            "-CAcreateserial", "-days", "1", "-out", cert, "-extfile", root / "ext")
    urls = ["https://127.0.0.1:" + str(s.getsockname()[1]) for s in sockets]
    for sock in sockets:
        sock.close()
    members = ",".join(f"n{i}={urls[i+3]}" for i in range(3))
    procs = []
    try:
        for i in range(3):
            procs.append(subprocess.Popen([etcd, "--name", f"n{i}", "--data-dir", root / str(i),
                "--trusted-ca-file", ca, "--cert-file", cert, "--key-file", key, "--client-cert-auth",
                "--peer-trusted-ca-file", ca, "--peer-cert-file", cert, "--peer-key-file", key,
                "--peer-client-cert-auth", "--initial-cluster", members, "--listen-client-urls", urls[i],
                "--advertise-client-urls", urls[i], "--listen-peer-urls", urls[i+3],
                "--initial-advertise-peer-urls", urls[i+3], "--log-level", "error"]))
        cfg = dict(name="test", servers=urls[:3], ttl=10, ca=str(ca), cert=str(cert), key=str(key))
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
        from check_gc import exercise as exercise_gc
        exercise_gc(engine, root, cfg)
        if not a.acquire(True):
            assert a.acquire()
        if len(sys.argv) > 3:
            from real_cluster import exercise
            exercise(engine, root, cfg, Path(sys.argv[3]))
            cfg["name"] = "following"
            a = Cluster(cfg, engine)
            b = Cluster(cfg, engine)
            assert a.acquire()
        cfg.update(history_limit=1, cluster_id=a.preflight()["cluster"])
        a.history = b.history = 1
        a.cluster_id = b.cluster_id = cfg["cluster_id"]
        wrong = Cluster(dict(cfg, cluster_id="0"), engine)
        try:
            wrong.put("wrong", b"bad", [])
        except ValueError:
            assert b.get("wrong") is None
        else:
            raise AssertionError("wrong cluster accepted")
        payload = bytes(range(256)) * 700
        sample = dict(version="fixture", stream=a.upload_wal("fixture", payload))
        assert b.read_wal(sample) == payload
        assert a.put("wal/fixture/65536", bytes(65536), [])
        try:
            b.read_wal(sample)
        except ValueError:
            pass
        else:
            raise AssertionError("corrupt WAL accepted")
        db = root / "one"
        def sql(db, query):
            return subprocess.check_output([engine, db], input=query.encode())
        sql(db, "CREATE TABLE t(id INT); INSERT INTO t VALUES(1);")
        assert a.acquire(True)
        a.publish(db)
        baseline = root / "baseline"
        first, revision = b.latest()
        b.restore(baseline, first)
        sql(db, "INSERT INTO t VALUES(2);")
        original = a.call
        attempts = []
        def drop_ack(route, body):
            result = original(route, body)
            if route == "kv/txn" and any(
                    op.get("request_put", {}).get("key") == a.key("head")
                    for op in body["success"]):
                attempts.append(result["succeeded"])
                raise ConnectionResetError("injected lost publication acknowledgement")
            return result
        a.call = drop_ack
        try:
            a.publish(db)
        finally:
            a.call = original
        assert attempts == [True] and a.head == b.get("head")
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
        # The write predates watch creation. Revision replay must still wake us.
        assert b.wait_change(revision) == "commit"
        assert b.next_commit(a.head) == a.head
        b.restore(other, b.next_commit(b.get("head")), baseline)
        assert b.linked > 0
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
        from cluster import digest
        assert b.get("next/" + digest(first)) is None
        assert b.get("wal/" + json.loads(first)["version"] + "/0") is None
        lag = Cluster(dict(cfg, servers=b.servers), engine)
        lag.head = first
        assert lag.next_commit(b.head) == b.head
        lag.restore(root / "lag", lag.next_commit(b.head))
        assert (root / "lag/commit.wal").read_bytes() == (other / "commit.wal").read_bytes()
        damaged = root / "lag"
        (damaged / "commit.wal").write_bytes(b"DSW2")
        gen = (damaged / "current-generation").read_text()
        largest = max(lag.previous["pages"], key=lambda k: len(lag.previous["pages"][k]))
        for image in (gen, gen.replace(".generation-", ".redo-")):
            (damaged / image / largest).write_bytes(b"bad")
        assert subprocess.run([engine, "--verify", damaged], capture_output=True).returncode
        healed = root / "healed"
        lag.restore(healed, lag.get("head"), damaged)
        assert lag.fetched > 0 and sql(healed, "SELECT id FROM t ORDER BY id;") == b"id\n1\n2\n3\n"
        assert a.next_commit(b.head) == b.head
        final = root / "three"
        a.restore(final, a.get("head"))
        assert sql(final, "SELECT id FROM t ORDER BY id;") == b"id\n1\n2\n3\n"
        print("quorum takeover and stale writer rejection OK")
        # Two independent gateway workspaces never share database files.
        cfg.update(gc_interval=1, scrub_interval=1, shared_maps=True, verify_every=3)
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
                test_engine = engine
                if i == 1:
                    # Hold the first scrub worker while a foreground commit is served.
                    test_engine = root / "delayed-engine"
                    test_engine.write_text("""#!/bin/sh
if [ "$1" = "--scrub" ]; then
  touch "$0.running"
  while [ ! -e "$0.release" ]; do sleep 0.05; done
fi
exec "$(dirname "$0")/engine" "$@"
""")
                    test_engine.chmod(0o700)
                service = subprocess.Popen([sys.executable, Path(__file__).with_name("gateway.py"),
                    work, state, root / f"unused{i}", "--cluster", config, "--engine", test_engine])
                services.append(service)
                if i == 1:
                    def wait_for_shadow():
                        generation = json.loads(b.read_wal(
                            b.manifest(b.get("head")))[8:])["generation"]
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
            for _ in range(100):
                if any(json.loads(row)["event"] == "collection"
                       for row in (state / "audit.jsonl").read_text().splitlines() if row.endswith("}")):
                    break
                time.sleep(.05)
            else:
                raise AssertionError("idle gateway did not collect")
            for _ in range(150):
                if (root / "delayed-engine.running").exists():
                    break
                time.sleep(.05)
            else:
                raise AssertionError("missing background scrub")
            try:
                with socket.socket(socket.AF_UNIX) as client:
                    client.settimeout(5)
                    client.connect(str(state / "scale.sock"))
                    client.sendall(b'{"sql":"INSERT INTO t VALUES(6)"}\n')
                    with client.makefile("rb") as stream:
                        assert json.loads(stream.readline())["status"]
            finally:
                (root / "delayed-engine.release").touch()
            journal = state / "audit.jsonl"
            for _ in range(100):
                if '"scrub_verified"' in journal.read_text():
                    break
                time.sleep(.05)
            else:
                raise AssertionError("idle gateway did not scrub")
            saved = b.get("head")
            ptr = next(work.glob("*/db/current-generation"))
            victim = next((ptr.parent / ptr.read_text()).glob("*.schema"))
            stamp = victim.stat()
            payload = bytearray(victim.read_bytes())
            payload[0] ^= 1
            victim.write_bytes(payload)
            os.utime(victim, ns=(stamp.st_atime_ns, stamp.st_mtime_ns))
            assert service.wait(timeout=15) != 0
            assert '"scrub_failed"' in journal.read_text() and b.get("head") == saved
            print("gateway takeover and idle silent corruption refusal OK")
        finally:
            (root / "delayed-engine.release").touch()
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
