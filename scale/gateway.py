"""Linux local active/passive request service. Use a dedicated service account."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import fcntl
import json
import os
from pathlib import Path
import socket
import stat
import struct
import subprocess
import time
import uuid

import standby
import tempfile
from guard import Audit
from cluster import Cluster


def serve(db, state, archive, engine, keyfile=None, cluster=None):
    # All contenders must use one private database and one trusted state directory.
    if state.stat().st_uid != os.getuid() or state.stat().st_mode & 0o022:
        raise PermissionError("state must be owned by service and not group/world writable")
    with (db / "gateway.lock").open("a+b") as lease:
        fcntl.flock(lease, fcntl.LOCK_EX)
        epoch = uuid.uuid4().hex
        journal = Audit(state, keyfile)

        def audit(event, **fields):
            row = dict(ns=time.time_ns(), epoch=epoch, pid=os.getpid(), event=event, **fields)
            journal.append(row)

        def invoke(*args, data=b""):
            # A surviving writer keeps the lease until it exits.
            return subprocess.run([engine, *args], input=data, capture_output=True,
                                  pass_fds=(lease.fileno(),), timeout=120)

        def checked(*args):
            invoke(*args).check_returncode()

        audit("elected")
        standby.sync_dir(state)
        checked("--recover", db)
        checked("--verify", db)
        # This archive is exclusively managed by the elected service.
        stale = archive / ".publishing"
        if not cluster and stale.exists():
            stale.rename(archive / (".interrupted-" + epoch))
            audit("interrupted_refresh")
        copied = None

        next_gc = time.monotonic() + cluster.gc_interval if cluster else None

        scrub = cluster.scrub_interval if cluster else 0
        next_scrub = time.monotonic() + scrub
        scan = None

        def check_scan():
            nonlocal scan, next_scrub
            if scan is None or not scan.done():
                return
            try:
                scan.result()
            except Exception as error:
                audit("scrub_failed", reason=type(error).__name__)
                raise
            scan = None
            cluster.fence()
            audit("scrub_verified")
            next_scrub = time.monotonic() + scrub

        def refresh():
            nonlocal copied
            check_scan()
            if cluster:
                cluster.fence()
            if (db / "current-generation").read_text() != copied:
                if cluster:
                    cluster.publish(db)
                    copied = (db / "current-generation").read_text()
                    audit("replicated", generation=copied, uploaded=cluster.uploaded,
                          hashed_pages=cluster.hashed, skipped_pages=cluster.skipped,
                          map_bytes=cluster.map_bytes, checked_bytes=cluster.checked,
                          cached_bytes=cluster.cached, reused_vectors=cluster.reused_vectors)
                    return
                receipt = standby.publish(db, archive, checked)
                copied = receipt["generation"]
                audit("replicated", **receipt)

        refresh()
        interval = cluster.gc_interval if cluster else 0
        if interval and not json.loads(cluster.head).get("gc_root"):
            audit("collection_waiting", reason="untracked history")
        task = None

        def maintain():
            nonlocal next_gc, task
            if task is not None:
                if not task.done():
                    return
                try:
                    outcome = task.result()
                except Exception as error:
                    audit("collection_aborted", reason=type(error).__name__)
                    if cluster.unsafe:
                        raise
                else:
                    audit("collection", **outcome)
                task = None
                next_gc = time.monotonic() + interval
            if time.monotonic() >= next_gc:
                if json.loads(cluster.head).get("gc_root"):
                    task = worker.submit(cluster.collect, dry_run=False)
                else:
                    next_gc = time.monotonic() + interval

        endpoint = state / "scale.sock"
        if endpoint.exists():
            if not stat.S_ISSOCK(endpoint.lstat().st_mode):
                raise ValueError("unexpected endpoint file")
            endpoint.unlink()
        with ThreadPoolExecutor(max_workers=2 if scrub else 1) as worker, socket.socket(socket.AF_UNIX) as listener:
            listener.bind(str(endpoint))
            endpoint.chmod(0o660)
            listener.listen(32)
            listener.settimeout(1)
            audit("ready")
            while True:
                refresh()
                if scrub and scan is None and time.monotonic() >= next_scrub:
                    scan = worker.submit(checked, "--scrub", db)
                if interval:
                    maintain()
                try:
                    conn, _ = listener.accept()
                except socket.timeout:
                    continue
                with conn:
                    check_scan()
                    conn.settimeout(5)
                    pid, uid, _ = struct.unpack("3i", conn.getsockopt(
                        socket.SOL_SOCKET, socket.SO_PEERCRED, struct.calcsize("3i")))
                    tag = dict(request=uuid.uuid4().hex, uid=uid, client_pid=pid)
                    audit("accepted", **tag)
                    result = {"error": "denied"}
                    status = "denied"
                    try:
                        policy = state / "roles.json"
                        meta = policy.lstat()
                        if (not stat.S_ISREG(meta.st_mode) or meta.st_uid != os.getuid()
                                or meta.st_mode & 0o022):
                            raise PermissionError("untrusted role policy")
                        roles = json.loads(policy.read_text())
                        role = roles.get(str(uid))
                        with conn.makefile("rb") as stream:
                            data = stream.readline(1048577)
                        scoped = isinstance(role, dict)
                        if (scoped or role in ("reader", "writer")) and len(data) <= 1048576 and data.endswith(b"\n"):
                            if scoped:
                                try:
                                    data = json.dumps({"policy": role, "request": json.loads(data)}).encode()
                                except (ValueError, RecursionError):
                                    audit("finished", status="denied", **tag)
                                    try:
                                        conn.sendall(b'{"error":"denied"}\n')
                                    except OSError:
                                        audit("delivery_failed", **tag)
                                    continue
                                role, mode = "scoped", "--request-scoped"
                            else:
                                mode = "--request-read-only" if role == "reader" else "--request"
                            audit("dispatch", role=role, size=len(data), **tag)
                            if cluster:
                                cluster.fence()
                            proc = invoke(mode, db, data=data)
                            if proc.returncode:
                                if proc.returncode < 0 or b"outcome uncertain" in proc.stderr:
                                    status = "uncertain"
                                else:
                                    status = ("denied" if scoped else "rejected") if b"42501:" in proc.stderr else "failed"
                                result = {"error": status}
                            else:
                                result = json.loads(proc.stdout)
                                status = result.get("status", "query")
                                refresh()
                    except (ValueError, AttributeError, OSError, subprocess.SubprocessError, RuntimeError):
                        status = "uncertain"
                        result = {"error": "outcome uncertain, inspect before retry"}
                    check_scan()
                    audit("finished", status=status, **tag)
                    if cluster and status == "uncertain":
                        raise RuntimeError("uncertain outcome, discard private workspace")
                    try:
                        conn.sendall(json.dumps(result).encode() + b"\n")
                    except OSError:
                        audit("delivery_failed", **tag)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    for name in ("db", "state", "archive"):
        parser.add_argument(name, type=Path)
    parser.add_argument("--engine", type=Path, default=standby.ENGINE)
    parser.add_argument("--audit-key", type=Path)
    parser.add_argument("--cluster", type=Path)
    parser.add_argument("--bootstrap", action="store_true")
    parser.add_argument("--preflight", action="store_true")
    args = parser.parse_args()
    if not args.db.is_dir() or not args.state.is_dir():
        parser.error("expected an existing database and service state directory")
    os.umask(0o077)
    if args.cluster:
        cluster = Cluster(json.loads(args.cluster.read_text()), args.engine.resolve())
        if args.preflight:
            print(json.dumps(cluster.preflight()))
        elif args.bootstrap:
            if not cluster.acquire():
                raise RuntimeError("cluster already has a leader")
            if cluster.get("head") is not None:
                raise ValueError("cluster already initialized")
            with tempfile.TemporaryDirectory() as tmp:
                seed = Path(tmp) / "seed"
                subprocess.run([cluster.engine, "--backup", args.db.resolve(), seed], check=True)
                cluster.publish(seed / "db")
        else:
            # Build a verified shadow while another process owns the lease.
            # Never serve a shadow without rechecking the authoritative head.
            current = private = None
            try:
                while True:
                    head, revision = cluster.latest()
                    if head is None:
                        raise ValueError("bootstrap cluster before serving")
                    if cluster.head != head:
                        stage = tempfile.TemporaryDirectory(dir=args.db)
                        dest = Path(stage.name).resolve() / "db"
                        target = cluster.next_commit(head)
                        try:
                            cluster.restore(dest, target, private)
                        except ValueError:
                            stage.cleanup()
                            newest = cluster.get("head")
                            if newest and cluster.expired(target, newest):
                                continue
                            raise
                        if current:
                            current.cleanup()
                        current, private = stage, dest
                        if cluster.head != head:
                            continue
                    if cluster.acquire(expected=cluster.head):
                        serve(private, args.state.resolve(), args.archive.resolve(), args.engine.resolve(),
                              args.audit_key, cluster)
                        break
                    cluster.wait_change(revision)
            finally:
                if current:
                    current.cleanup()
    elif args.bootstrap or args.preflight:
        parser.error("--bootstrap and --preflight require --cluster")
    else:
        serve(args.db.resolve(), args.state.resolve(), args.archive.resolve(), args.engine.resolve(),
              args.audit_key)
