from scale import Database, ScaleError
from tempfile import TemporaryDirectory
from pathlib import Path
import json
import sys

name = {"win32": "datasystem_team.dll", "darwin": "libdatasystem_team.dylib"}.get(
    sys.platform, "libdatasystem_team.so"
)
library = sys.argv[1] if len(sys.argv) > 1 else Path("target/debug") / name
with TemporaryDirectory() as root:
    home = Path(root) / "移动端"
    db = Database(library, home)
    db.execute("CREATE TABLE t(id INT PRIMARY KEY, v TEXT)")
    sql = "SELECT id,v FROM t ORDER BY id"
    for i in range(4):
        db.request("INSERT INTO t VALUES (?,?)", [i, "数据'; -- ?"])
    first, cursor = next(db.pages(sql, limit=2))
    assert first["rows"] == [[0, "数据'; -- ?"], [1, "数据'; -- ?"]]
    assert cursor["offset"] == 2
    assert db.capabilities(probe=True)["request_api"] == 1
    try:
        next(db.pages("SELECT id FROM t", checkpoint=cursor))
        raise AssertionError("accepted cursor for a different query")
    except ScaleError:
        pass
    del db
    db = Database(library, home)
    last, end = next(db.pages(sql, checkpoint=json.loads(json.dumps(cursor))))
    assert end is None and last["rows"][0][0] == 2
    try:
        next(db.pages("DELETE FROM t"))
        raise AssertionError("iterator accepted a write")
    except ScaleError:
        pass
    assert db.request(sql)["total"] == 4
    db.request("DELETE FROM t WHERE id=?", [2])
    try:
        next(db.pages(sql, checkpoint=cursor))
        raise AssertionError("accepted stale page")
    except ScaleError as exc:
        assert "40001" in str(exc)
    db.execute("CREATE TABLE wide(id INT, note TEXT)")
    value = '中🌐"\\\n' * 25
    for key in range(70):
        db.request("INSERT INTO wide VALUES (?,?)", [key, value])
    ordered = "SELECT id,note FROM wide ORDER BY id"
    assert len(db.request(ordered, compact=True)["rows"]) == 64
    seen = []
    for page, _ in db.pages(ordered, compact=True, row_bytes=1024):
        size = sum(len(json.dumps(row, ensure_ascii=False, separators=(",", ":")).encode())
                   for row in page["rows"])
        assert 0 < size == page["row_bytes"] <= 1024
        seen.extend(row[0] for row in page["rows"])
    assert seen == list(range(70))
    print("Python FFI: bound SQL, restart, stale generation and compact row budget OK")
