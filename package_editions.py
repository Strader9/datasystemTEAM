"""Package only tracked sources and the two selected release executables."""
from pathlib import Path
from subprocess import check_output
from zipfile import ZipFile, ZIP_DEFLATED

ROOT = Path(__file__).resolve().parent
OUT = ROOT / "editions-out"


def source_files(*paths):
    data = check_output(["git", "ls-files", "-z", "--", *paths], cwd=ROOT)
    return [x for x in data.decode("utf-8").split(chr(0)) if x]


def package(edition, kind, files):
    folder = f"DataSystem-{edition}"
    archive = OUT / f"{folder}-{kind}.zip"
    with ZipFile(archive, "w", ZIP_DEFLATED) as z:
        for file in files:
            name = file.removeprefix("lite/") if edition == "Lite" else file
            if name == "target/release/datasystem_lite.exe":
                name = "datasystem_lite.exe"
            if file == "README.md" and edition == "Scale":
                text = (ROOT / file).read_text(encoding="utf8")
                body = text.split("## Scale 大规模版", 1)[1]
                intro = "# DataSystem Scale\n\n"
                if kind == "windows":
                    intro += "解压后双击 launch-terminal.cmd，或安装 Node.js 18+ 后双击 launch-nexus.cmd。可在包内运行 node scale/benchmark.mjs 1000000。下文源码构建命令仅适用于源码包。\n"
                z.writestr(f"{folder}/{name}", intro + body)
            else:
                z.write(ROOT / file, f"{folder}/{name}")
    with ZipFile(archive) as z:
        if z.testzip() is not None:
            raise ValueError(f"CRC failure in {archive}")
    print(archive.name, archive.stat().st_size)


if __name__ == "__main__":
    OUT.mkdir(exist_ok=True)
    lite = source_files("lite")
    scale = source_files("src", "tests", "browser", "gui", "scale", "Cargo.*",
                         "README.md", "demo*.sql", "demo-index.ps1", "launch*.cmd",
                         "workbench.ps1", "docs/browser-guide.md", "docs/discovery.png")
    package("Lite", "source", lite)
    package("Scale", "source", scale)
    runtime = ["lite/start.cmd", "lite/demo.cmd", "lite/index.html", "lite/demo.sql",
               "lite/server.mjs", "lite/README.md", "lite/target/release/datasystem_lite.exe"]
    package("Lite", "windows", runtime)
    package("Scale", "windows", [f for f in scale if f.startswith(("gui/", "launch", "demo", "scale/", "docs/"))
                                  and not f.endswith(".test.mjs")] +
            ["README.md", "workbench.ps1", "target/release/datasystem_team.exe"])
