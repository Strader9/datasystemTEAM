"""Run the native Java -> Kotlin -> .NET cursor handoff, no archives."""
import os
from pathlib import Path
import subprocess
import sys
import tempfile

def run(*args):
    subprocess.run(args, check=True)

lib = Path(sys.argv[1]).resolve(strict=True)
jars = [Path(p).resolve(strict=True) for p in os.environ["SCALE_JVM_CP"].split(os.pathsep) if p]
with tempfile.TemporaryDirectory() as temp:
    out = Path(temp)
    db = out / "移动端 db"
    checkpoint = out / "cursor"
    cp = os.pathsep.join(map(str, [out, *jars]))
    run("javac", "-encoding", "UTF-8", "-cp", cp, "-d", out,
        "native/jvm/ScaleDatabase.java", "native/jvm/JavaSmoke.java")
    run("java", "-cp", cp, "scale.JavaSmoke", lib, db, checkpoint)
    run("java", "-cp", cp, "org.jetbrains.kotlin.cli.jvm.K2JVMCompiler",
        "-no-stdlib", "-no-reflect", "-classpath", cp, "-d", out,
        "native/jvm/Pages.kt", "native/jvm/KotlinSmoke.kt")
    run("java", "-cp", cp, "scale.KotlinSmokeKt", lib, db, checkpoint)
    run("dotnet", "run", "--project", "native/dotnet/Smoke.csproj",
        "--artifacts-path", out / "dotnet", "--", lib, db, checkpoint)
