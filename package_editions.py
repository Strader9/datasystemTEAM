"""Build the Lite course source and demo archives. Scale stays in development."""
from pathlib import Path
from subprocess import check_output
from zipfile import ZipFile, ZIP_DEFLATED

ROOT = Path(__file__).resolve().parent
OUT = ROOT / "editions-out"


def source_files(*paths):
    data = check_output(["git", "ls-files", "-z", "--", *paths], cwd=ROOT)
    return [x for x in data.decode("utf-8").split(chr(0)) if x]


def package(kind, files):
    folder = "DataSystem-Lite"
    archive = OUT / f"{folder}-{kind}.zip"
    with ZipFile(archive, "w", ZIP_DEFLATED) as z:
        for file in files:
            name = file.removeprefix("lite/")
            if name == "target/release/datasystem_lite.exe":
                name = "datasystem_lite.exe"
            z.write(ROOT / file, f"{folder}/{name}")
    with ZipFile(archive) as z:
        if z.testzip() is not None:
            raise ValueError(f"CRC failure in {archive}")
    print(archive.name, archive.stat().st_size)


if __name__ == "__main__":
    OUT.mkdir(exist_ok=True)
    lite = source_files("lite")
    package("source", lite)
    runtime = ["lite/start.cmd", "lite/demo.cmd", "lite/index.html", "lite/demo.sql",
               "lite/server.mjs", "lite/README.md", "lite/target/release/datasystem_lite.exe"]
    package("windows", runtime)
