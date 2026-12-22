"""Run sequential native/QEMU checks. Only the temporary database is modified."""
import json
import os
from pathlib import Path
import subprocess
import tempfile

TARGETS = [
    ("x86_64", None, "x86_64-unknown-linux-musl"),
    ("loongarch64", "loongarch64", "loongarch64-unknown-linux-musl"),
    ("arm", "arm", "armv7-unknown-linux-musleabihf"),
    ("powerpc64", "ppc64", "powerpc64-unknown-linux-musl"),
    ("riscv64", "riscv64", "riscv64gc-unknown-linux-musl"),
    ("aarch64", "aarch64", "aarch64-unknown-linux-musl"),
]


def check(root):
    db = str(root / "跨平台 db")
    exe = []
    def run(*args, sql=""):
        p = subprocess.run([*exe, *args], input=sql, encoding="utf-8",
                           capture_output=True, timeout=90)
        if p.returncode:
            raise RuntimeError((exe, args, p.stdout, p.stderr))
        return p.stdout.strip()

    def request(sql, params, **options):
        return json.loads(run("--request", db, sql=json.dumps(
            {"sql": sql, "params": params, **options}, ensure_ascii=False)))

    expected = []
    carry = None
    ordered = "SELECT id,v FROM t ORDER BY id"
    for i, (arch, emulator, triple) in enumerate(TARGETS + TARGETS[:1]):
        base = Path(os.environ.get("CARGO_TARGET_DIR", "target"))
        engine = str(base / triple / "debug" / "datasystem_team")
        exe = [engine]
        if emulator:
            exe.insert(0, str(Path(os.environ.get("QEMU_DIR", "")) / ("qemu-" + emulator)))
        caps = json.loads(run("--capabilities", str(root)))
        assert caps["arch"] == arch and caps["disk_endian"] == "little", caps
        assert caps["endian"] == ("big" if arch == "powerpc64" else "little"), caps
        assert caps["pointer_bits"] == (32 if arch == "arm" else 64)
        assert caps["filesystem"]["exclusive_lock"] and caps["filesystem"]["replace"]
        if not i:
            run(db, sql="CREATE TABLE t(id INT PRIMARY KEY,v TEXT); CREATE INDEX ix ON t(id);")
        else:
            assert run("--recover", db) == "RECOVER repaired_files=0"
            assert request("SELECT id,v FROM t ORDER BY id", [])["rows"] == expected
            last = expected[-1]
            assert request("SELECT v FROM t WHERE id=?", [last[0]])["rows"] == [[last[1]]]
        if carry is not None:
            rest = request(ordered, [], cursor=carry, compact=True)
            assert rest["rows"] == expected[1:] and rest["cursor"] is None
        row = [-9007199254740993 + i, "设备·" + arch + " ?'"]
        request("INSERT INTO t VALUES(?,?)", row)
        expected.append(row)
        run(db, sql="BEGIN; DELETE FROM t; ROLLBACK;")
        assert request("SELECT id,v FROM t ORDER BY id", [])["rows"] == expected
        page = request(ordered, [], limit=1, compact=True)
        carry = page["cursor"]
        assert bool(carry) == (len(expected) > 1)
        print(arch, caps["profile"], len(expected), "rows OK", flush=True)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        check(Path(tmp))
