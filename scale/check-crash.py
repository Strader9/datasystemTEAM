"""Reproducible crash campaigns against a disposable two-table ledger."""
import os
from pathlib import Path
import random
import shutil
import subprocess
import sys
import tempfile

engine, cycles, seed = sys.argv[1:]
rng = random.Random(int(seed))
phases = ["", "after_frames", "before_publish", "after_primary", "after_wal", "after_publish"]
assert int(cycles) > 0


def run(*args, sql="", phase=""):
    result = subprocess.run([engine, *args], text=True, input=sql, capture_output=True,
                            env={**os.environ, "DATASYSTEM_TEST_FAILPOINT": phase}, timeout=60)
    assert result.returncode == (86 if phase else 0), (seed, phase, result)
    return result.stdout.splitlines()


with tempfile.TemporaryDirectory() as tmp:
    engine = shutil.copy(engine, Path(tmp) / Path(engine).name)
    db = Path(tmp) / "ledger"
    peak_bytes = 0
    balances = [1000000] * 6
    entries = []
    values = ",".join(f"({i},{n})" for i, n in enumerate(balances))
    run(db, sql="CREATE TABLE accounts(id INT PRIMARY KEY, amount INT);"
                "CREATE TABLE journal(id INT PRIMARY KEY, src INT, dst INT, qty INT);"
                f"INSERT INTO accounts VALUES{values};")
    for cycle in range(int(cycles)):
        rng.shuffle(phases)
        for j, phase in enumerate(phases):
            txn = cycle * len(phases) + j
            src, dst = rng.sample(range(len(balances)), 2)
            qty = rng.randint(1, 500)
            run(db, phase=phase, sql=f"BEGIN; UPDATE accounts SET amount=amount-{qty} WHERE id={src};"
                f"UPDATE accounts SET amount=amount+{qty} WHERE id={dst};"
                f"INSERT INTO journal VALUES({txn},{src},{dst},{qty}); COMMIT;")
            if phase not in ("after_frames", "before_publish"):
                balances[src] -= qty
                balances[dst] += qty
                entries.append(f"{txn}\t{src}\t{dst}\t{qty}")
            run("--recover", db)
            # This campaign owns the workspace and has no concurrent readers.
            assert not list(db.glob(".snapshot-*")), txn
            assert not list(db.glob(".pending-commit-*")), txn
            assert len(list(db.glob(".generation-*"))) == len(list(db.glob(".redo-*"))) == 1, txn
            size = sum(path.stat().st_size for path in db.rglob("*") if path.is_file())
            peak_bytes = max(peak_bytes, size)
            run("--verify", db)
            actual = run(db, sql="SELECT id,amount FROM accounts ORDER BY id;"
                                 "SELECT id,src,dst,qty FROM journal ORDER BY id;")
            expected = ["id\tamount", *(f"{i}\t{n}" for i, n in enumerate(balances)),
                        "id\tsrc\tdst\tqty", *entries]
            assert actual == expected, (seed, txn, phase, actual, expected)
    print("seed", seed, "transactions", txn + 1, "committed", len(entries), "peak bytes", peak_bytes)
