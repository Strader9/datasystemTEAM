"""Compile and exercise both external callers against one Linux build."""
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

with tempfile.TemporaryDirectory() as work:
    root = Path(work)
    lib = root / "libscale.a"
    shutil.copyfile(sys.argv[1], lib)
    for compiler, flags, src in [
        ("cc", ["-std=c11"], "native/smoke.c"),
        ("c++", ["-std=c++17"], "native/smoke.cpp"),
    ]:
        app = root / compiler
        subprocess.run([compiler, *flags, "-Wall", "-Wextra", "-Werror", "-I", "native/include",
                        src, str(lib), "-ldl", "-lpthread", "-lm", "-o", str(app)], check=True)
        subprocess.run([str(app), str(root / "测试 db")], check=True)
