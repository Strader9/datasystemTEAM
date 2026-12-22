"""Exercise physical backups and process crashes on disposable databases."""
import os
from pathlib import Path
import subprocess
import tempfile
import standby
from concurrent.futures import ThreadPoolExecutor

exe = Path("target/release") / ("datasystem_team.exe" if os.name == "nt" else "datasystem_team")


def run(*args, sql="", code=0, fault=""):
    p = subprocess.run([exe, *args], encoding="utf-8", input=sql, capture_output=True,
                       env={**os.environ, "DATASYSTEM_TEST_FAILPOINT": fault}, timeout=90)
    assert p.returncode == code, (args, p.returncode, p.stdout, p.stderr)
    return p.stdout.strip()


with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    db, dest = root / "live", root / "backup"
    read = "SELECT a,b FROM t WHERE id=1;"
    update = "UPDATE t SET a=a+1,b=b-1 WHERE id=1;"
    run(db, sql="CREATE TABLE t(id INT PRIMARY KEY,a INT,b INT);"
                "INSERT INTO t VALUES(1,0,100); CREATE INDEX ix ON t(id);")
    run("--verify", db)
    run("--backup", db, db / "nested", code=1)
    run("--backup", db, dest, fault="before_backup_publish", code=86)
    assert not (dest / "db").exists()
    run("--backup", db, dest, code=1)
    run(db, sql=update, fault="after_primary", code=86)
    run("--verify", db, code=1)
    run("--backup", db, root / "partial", code=1)
    run("--recover", db)
    run("--verify", db)
    assert run(db, sql=read) == "a\tb\n1\t99"
    with ThreadPoolExecutor(max_workers=1) as pool:
        writer = pool.submit(run, db, sql=(update + "\n") * 12)
        for n in range(3):
            target = root / str(n)
            run("--backup", db, target)
            run("--verify", target / "db")
            a, b = map(int, run(target / "db", sql=read).splitlines()[1].split())
            assert a + b == 100 and 1 <= a <= 13
        writer.result()
    assert run(db, sql=read) == "a\tb\n13\t87"
    handles = root / "handles"
    with subprocess.Popen([exe, "--backup", db, handles], stdin=subprocess.PIPE,
                          stderr=subprocess.PIPE, stdout=subprocess.PIPE,
                          env={**os.environ, "DATASYSTEM_TEST_FAILPOINT": "pause_handle_backup"}) as proc:
        try:
            assert proc.stderr.readline().strip() == b"PINNED"
            run(db, sql=update)
            assert run(db, sql=read) == "a\tb\n14\t86"
            run(db, sql="UPDATE t SET a=a-1,b=b+1 WHERE id=1;")
            assert proc.poll() is None
            proc.communicate(b"x", timeout=20)
            assert proc.returncode == 0
        finally:
            if proc.poll() is None:
                proc.kill()
    assert run(handles / "db", sql=read) == "a\tb\n13\t87"
    run("--verify", handles / "db")
    pinned = root / "pinned"
    with subprocess.Popen([exe, "--backup", db, pinned], stdin=subprocess.PIPE,
                          stderr=subprocess.PIPE, stdout=subprocess.PIPE,
                          env={**os.environ, "DATASYSTEM_TEST_FAILPOINT": "pause_pinned_backup"}) as proc:
        try:
            assert proc.stderr.readline().strip() == b"PINNED"
            run(db, sql=update)
            assert run(db, sql=read) == "a\tb\n14\t86"
            assert proc.poll() is None
            proc.communicate(b"x", timeout=20)
            assert proc.returncode == 0
        finally:
            if proc.poll() is None:
                proc.kill()
    assert run(pinned / "db", sql=read) == "a\tb\n13\t87"
    restored = root / "0" / "db"
    before = run(restored, sql=read)
    gen = (restored / "current-generation").read_text()
    live = restored / gen
    redo = restored / gen.replace(".generation-", ".redo-")
    for folder in (live, redo):
        path = next(folder.glob("*.schema"))
        original = path.read_bytes()
        damaged = bytes([original[0] ^ 1]) + original[1:]
        path.write_bytes(damaged)
        run("--verify", restored, code=1)
        assert path.read_bytes() == damaged
        bad = root / ("bad-" + folder.name)
        run("--backup", restored, bad, code=1)
        assert not (bad / "db").exists()
        if folder == redo:
            run("--recover", restored, code=86, fault="after_redo_repair")
        run("--recover", restored)
        run("--verify", restored)
        assert path.read_bytes() == original
        assert run(restored, sql=read) == before
    (live / "unexpected.rows").write_bytes(b"extra")
    run("--verify", restored, code=1)
    run("--verify", db)
    # Simulate metadata loss on a disposable replica, including the root pointer.
    lost = pinned / "db"
    for name in ("commit.wal", "commit.mirror", "current-generation"):
        (lost / name).unlink()
    run(lost, sql=read, code=1)
    run(lost, sql=update, code=1)
    assert not (lost / "commit.wal").exists()
    archive = root / "archive"
    first = standby.publish(db, archive)
    assert run(standby.check(archive), sql=read) == "a\tb\n14\t86"
    try:
        standby.publish(lost, archive)
    except subprocess.CalledProcessError:
        pass
    else:
        raise AssertionError("invalid source published")
    assert standby.check(archive).parent.name == first["slot"]
    run(db, sql=update)
    standby.publish(db, archive)
    assert run(standby.check(archive), sql=read) == "a\tb\n15\t85"
    assert run(archive / first["slot"] / "db", sql=read) == "a\tb\n14\t86"
    (archive / "CURRENT").write_text("../live")
    try:
        standby.check(archive)
    except ValueError:
        pass
    else:
        raise AssertionError("unsafe pointer accepted")
    print("Backup publication, crash recovery, concurrent snapshots and corruption checks OK")
