"""Linux local active/passive request service. Use a dedicated service account."""
import argparse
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


def serve(db, state, archive, engine):
    # All contenders must use one private database and one trusted state directory.
    if state.stat().st_uid != os.getuid() or state.stat().st_mode & 0o022:
        raise PermissionError("state must be owned by service and not group/world writable")
    with (db / "gateway.lock").open("a+b") as lease:
        fcntl.flock(lease, fcntl.LOCK_EX)
        epoch = uuid.uuid4().hex

        def audit(event, **fields):
            row = dict(ns=time.time_ns(), epoch=epoch, pid=os.getpid(), event=event, **fields)
            with (state / "audit.jsonl").open("a", encoding="utf8") as log:
                log.write(json.dumps(row) + "\n")
                log.flush()
                os.fsync(log.fileno())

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
        if stale.exists():
            stale.rename(archive / (".interrupted-" + epoch))
            audit("interrupted_refresh")
        copied = None

        def refresh():
            nonlocal copied
            if (db / "current-generation").read_text() != copied:
                receipt = standby.publish(db, archive, checked)
                copied = receipt["generation"]
                audit("replicated", **receipt)

        refresh()
        endpoint = state / "scale.sock"
        if endpoint.exists():
            if not stat.S_ISSOCK(endpoint.lstat().st_mode):
                raise ValueError("unexpected endpoint file")
            endpoint.unlink()
        with socket.socket(socket.AF_UNIX) as listener:
            listener.bind(str(endpoint))
            endpoint.chmod(0o660)
            listener.listen(32)
            listener.settimeout(1)
            audit("ready")
            while True:
                refresh()
                try:
                    conn, _ = listener.accept()
                except socket.timeout:
                    continue
                with conn:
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
                        if role in ("reader", "writer") and len(data) <= 1048576 and data.endswith(b"\n"):
                            mode = "--request-read-only" if role == "reader" else "--request"
                            audit("dispatch", role=role, size=len(data), **tag)
                            proc = invoke(mode, db, data=data)
                            if proc.returncode:
                                if proc.returncode < 0 or b"outcome uncertain" in proc.stderr:
                                    status = "uncertain"
                                else:
                                    status = "rejected" if b"42501:" in proc.stderr else "failed"
                                result = {"error": status}
                            else:
                                result = json.loads(proc.stdout)
                                status = result.get("status", "query")
                                refresh()
                    except (ValueError, AttributeError, OSError, subprocess.SubprocessError):
                        status = "uncertain"
                        result = {"error": "outcome uncertain, inspect before retry"}
                    audit("finished", status=status, **tag)
                    try:
                        conn.sendall(json.dumps(result).encode() + b"\n")
                    except OSError:
                        audit("delivery_failed", **tag)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    for name in ("db", "state", "archive"):
        parser.add_argument(name, type=Path)
    parser.add_argument("--engine", type=Path, default=standby.ENGINE)
    args = parser.parse_args()
    if not args.db.is_dir() or not args.state.is_dir():
        parser.error("expected an existing database and service state directory")
    os.umask(0o077)
    serve(args.db.resolve(), args.state.resolve(), args.archive.resolve(), args.engine.resolve())
