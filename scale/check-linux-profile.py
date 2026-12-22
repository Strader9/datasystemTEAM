"""Inject os-release, meminfo and cgroup files through QEMU's path prefix.
These fixtures exercise detection; they do not boot a vendor distribution.
"""
from pathlib import Path
import json
import os
import subprocess
import tempfile

target = Path(os.environ.get("CARGO_TARGET_DIR", "target"))
exe = target / "aarch64-unknown-linux-musl/debug/datasystem_team"
qemu = Path(os.environ.get("QEMU_DIR", "")) / "qemu-aarch64"


def run(root, *args, data="", override=None):
    env = os.environ.copy()
    env.pop("DATASYSTEM_PROFILE", None)
    if override:
        env["DATASYSTEM_PROFILE"] = override
    output = subprocess.run([str(qemu), "-L", str(root), str(exe), *args],
                            input=data, capture_output=True, encoding="utf-8",
                            env=env, timeout=90, check=True)
    return output.stdout.strip()


with tempfile.TemporaryDirectory() as work:
    root = Path(work)
    release = root / "etc/os-release"
    memory = root / "sys/fs/cgroup/memory.max"
    physical = root / "proc/meminfo"
    for f in (memory, physical, release):
        f.parent.mkdir(parents=True, exist_ok=True)
    physical.write_text("MemTotal: 4194304 kB\n")
    for name in ("UOS", "Kylin", "openEuler", "Deepin", "openKylin"):
        release.write_text('NAME="test fixture"\nID="' + name + '"\n')
        memory.write_text("134217728\n")
        caps = json.loads(run(root, "--capabilities", str(root)))
        assert caps["linux_id"] == name.lower(), caps
        assert caps["memory_hint_bytes"] == 134217728 and caps["profile"] == "compact", caps
        assert caps["filesystem"]["exclusive_lock"]
        db = root / ("测试 " + name)
        run(root, str(db), data="CREATE TABLE t(id INT); INSERT INTO t VALUES(1),(2);")
        assert run(root, str(db), data="SELECT SUM(id) AS n FROM t;") == "n\n3"
        print(name, "fixture, compact SQL OK", flush=True)
    assert json.loads(run(root, "--capabilities", override="standard"))["profile"] == "standard"
    memory.write_text("max\n")
    assert json.loads(run(root, "--capabilities"))["profile"] == "standard"
    physical.write_text("MemTotal: 524288 kB\n")
    assert json.loads(run(root, "--capabilities"))["profile"] == "compact"
