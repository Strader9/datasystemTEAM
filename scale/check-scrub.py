"""Linux sparse DSW2 fixture. No live workspace is touched."""
import fcntl
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import time
import zlib

engine = sys.argv[1]
groups = int(sys.argv[2]) if len(sys.argv) > 2 else 256
assert groups >= 16
length = groups * 1024 * 4096


def scan(mode, rotate=False):
    peak = 0
    rotated = False
    with subprocess.Popen([engine, mode, db], stdout=subprocess.DEVNULL) as proc:
        info = Path(f"/proc/{proc.pid}")
        deadline = time.monotonic() + 180
        try:
            while proc.poll() is None:
                if time.monotonic() > deadline:
                    raise TimeoutError(mode)
                try:
                    for line in (info / "status").read_text().splitlines():
                        if line.startswith("VmRSS:"):
                            peak = max(peak, int(line.split()[1]))
                    if rotate and not rotated:
                        for fd in (info / "fd").iterdir():
                            if os.readlink(fd) != str(live / "rows"):
                                continue
                            pos = (info / "fdinfo" / fd.name).read_text().splitlines()[0]
                            if int(pos.split()[1]) == 0:
                                continue
                            # Freeze the scan mid-file. Holding publication.lock here
                            # would prevent even the first step of a new commit.
                            proc.send_signal(signal.SIGSTOP)
                            try:
                                with (db / "publication.lock").open() as lock:
                                    fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
                                    for path in (live / "rows", redo / "rows", primary, mirror):
                                        path.unlink()
                                rotated = True
                            finally:
                                proc.send_signal(signal.SIGCONT)
                            break
                except (FileNotFoundError, ProcessLookupError):
                    pass
                time.sleep(.002)
            assert proc.returncode == 0 and rotated == rotate
        finally:
            if proc.poll() is None:
                proc.kill()
    print(mode, "sampled peak RSS KiB", peak, "retired during scan", rotated, flush=True)


with tempfile.TemporaryDirectory() as temp:
    db = Path(temp)
    live = db / ".generation-Abc123"
    redo = db / ".redo-Abc123"
    for root in (live, redo):
        root.mkdir()
        with (root / "rows").open("wb") as image:
            image.truncate(length)
    (redo / ".journal").touch()
    (db / "publication.lock").touch()
    (db / "current-generation").write_text(live.name)
    primary, mirror = db / "commit.wal", db / "commit.mirror"
    group = b",".join([str(zlib.crc32(bytes(4096))).encode()] * 1024)
    for path in (primary, mirror):
        with path.open("wb") as out:
            out.write(b"DSW2" + bytes(4))
            start = (b'{"generation":".generation-Abc123","files":{"rows":{"len":'
                     + str(length).encode() + b',"modified":{"secs_since_epoch":1,"nanos_since_epoch":0},"pages":[')
            out.write(start)
            crc = zlib.crc32(start)
            for i in range(groups):
                chunk = (b"," if i else b"") + group
                out.write(chunk)
                crc = zlib.crc32(chunk, crc)
            out.write(b"]}}}")
            out.seek(4)
            out.write(zlib.crc32(b"]}}}", crc).to_bytes(4, "little"))
    print("bytes per image", length, "WAL bytes", primary.stat().st_size, flush=True)
    with mirror.open("r+b") as out:
        out.seek(65536)
        original = out.read(1)
        out.seek(65536)
        out.write(b"x")
    for mode in ("--verify", "--scrub"):
        result = subprocess.run([engine, mode, db], capture_output=True, timeout=30)
        assert result.returncode == 1 and b"mirror mismatch" in result.stderr, result
    with mirror.open("r+b") as out:
        out.seek(65536)
        out.write(original)
    scan("--verify")
    scan("--scrub", rotate=True)

    # Valid envelope with malformed contents must still be rejected. Use
    # a partial final page and a real zero-length image for boundary cases.
    for root in (live, redo):
        (root / "rows").write_bytes(b"end")
        (root / "empty").touch()
    modified = b'"modified":{"secs_since_epoch":1,"nanos_since_epoch":0}'
    check = str(zlib.crc32(b"end")).encode()
    payload = (b'{"generation":".generation-Abc123","files":{"rows":{"pages":['
               + check + b'],"len":3,' + modified + b'},"empty":{"len":0,'
               + modified + b',"pages":[]}}}')
    for value, expected in (
            (payload, 0),
            (payload.replace(check, b""), 1),
            (payload.replace(check, check + b",0"), 1),
            (payload.replace(check, b"4294967296"), 1),
            (payload.replace(b"Abc123", b"Abc124"), 1),
            (payload.replace(b'"empty":', b'"rows":'), 1),
            (payload.replace(b'"len":3', b'"len":3,"len":3'), 1),
            (payload + b"{}", 1)):
        data = b"DSW2" + zlib.crc32(value).to_bytes(4, "little") + value
        primary.write_bytes(data)
        mirror.write_bytes(data)
        result = subprocess.run([engine, "--scrub", db], capture_output=True, timeout=30)
        assert result.returncode == expected, (result, value)
    print("partial and empty images, duplicate keys and torn vectors OK")

with tempfile.TemporaryDirectory() as temp:
    db = Path(temp)
    subprocess.run([engine, db], input=b"CREATE TABLE t(id INT);", check=True, timeout=30)
    snapshot = db / ".snapshot-Abc123"
    snapshot.mkdir()
    (snapshot / ".reader-snapshot").touch()
    pending = db / ".pending-commit-Abc123"
    pending.touch()
    with (db / "snapshots.lock").open("a") as readers, (db / "prepare.lock").open("a") as writers:
        for handle in (readers, writers):
            fcntl.flock(handle, fcntl.LOCK_SH)
        subprocess.run([engine, "--recover", db], check=True, timeout=30)
        assert snapshot.is_dir() and pending.exists()
    subprocess.run([engine, "--recover", db], check=True, timeout=30)
    assert not snapshot.exists() and not pending.exists()
    print("recovery respects active snapshots and preparations OK")
