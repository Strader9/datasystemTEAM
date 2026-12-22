"""Publish immutable, verified cold standby snapshots. One source per trusted archive."""
import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import time
import uuid

ENGINE = Path(__file__).resolve().parents[1] / "target/release" / (
    "datasystem_team.exe" if os.name == "nt" else "datasystem_team")


def run(*args):
    subprocess.run([ENGINE, *args], check=True, stdout=subprocess.DEVNULL)


def sync_dir(path):
    if os.name == "posix":
        fd = os.open(path, os.O_RDONLY | os.O_DIRECTORY)
        try:
            os.fsync(fd)
        finally:
            os.close(fd)


def publish(source, archive, execute=run):
    if archive.resolve().is_relative_to(source.resolve()):
        raise ValueError("archive inside database")
    archive.mkdir(mode=0o700, exist_ok=True)
    lock = archive / ".publishing"
    lock.mkdir()
    try:
        slot = uuid.uuid4().hex
        dest = archive / slot
        started = time.time_ns()
        execute("--backup", source, dest)
        db = dest / "db"
        execute("--verify", db)
        record = dict(slot=slot, generation=(db / "current-generation").read_text(),
                      started_ns=started, verified_ns=time.time_ns())
        with (dest / "receipt.json").open("x", encoding="utf8") as f:
            json.dump(record, f)
            f.flush()
            os.fsync(f.fileno())
        sync_dir(dest)
        sync_dir(archive)
        with (lock / "next").open("x", encoding="ascii") as f:
            f.write(slot)
            f.flush()
            os.fsync(f.fileno())
        os.replace(lock / "next", archive / "CURRENT")
        sync_dir(archive)
        return record
    finally:
        (lock / "next").unlink(missing_ok=True)
        lock.rmdir()


def check(archive):
    slot = (archive / "CURRENT").read_text(encoding="ascii")
    if not re.fullmatch("[0-9a-f]{32}", slot):
        raise ValueError("invalid standby slot")
    dest = archive / slot
    db = dest / "db"
    if dest.is_symlink() or db.is_symlink() or db.resolve() != archive.resolve() / slot / "db":
        raise ValueError("invalid standby path")
    record = json.loads((dest / "receipt.json").read_text(encoding="utf8"))
    if record["slot"] != slot or record["generation"] != (db / "current-generation").read_text():
        raise ValueError("standby receipt mismatch")
    run("--verify", db)
    return db


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("archive", type=Path)
    parser.add_argument("--refresh-from", type=Path)
    args = parser.parse_args()
    if args.refresh_from:
        print(json.dumps(publish(args.refresh_from, args.archive)))
    else:
        print(check(args.archive))
