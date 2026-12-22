"""Exercise physical backups and process crashes on disposable databases."""
import os
from pathlib import Path
import subprocess
import tempfile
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
        run("--recover", restored)
        run("--verify", restored)
        assert path.read_bytes() == original
        assert run(restored, sql=read) == before
    (live / "unexpected.rows").write_bytes(b"extra")
    run("--verify", restored, code=1)
    run("--verify", db)
    print("Backup publication, crash recovery, concurrent snapshots and corruption checks OK")
