"""UCI Bank Marketing, Moro, Rita & Cortez (2014), CC BY 4.0, doi:10.24432/C5K306."""
from collections import Counter
import csv
import hashlib
import io
import json
from pathlib import Path
import subprocess
import sys
import tempfile
from zipfile import ZipFile

engine = Path(sys.argv[1]) if len(sys.argv) > 1 else Path("target/release/datasystem_team")
source = Path("target/uci-bank.zip").read_bytes()
assert hashlib.sha256(source).hexdigest() == "e0bf5f5de5b846e2f18e9d90606637267d46dfa260e0f17bb12e605db5efbeb4"
with ZipFile(io.BytesIO(source)) as outer, ZipFile(io.BytesIO(outer.read("bank-additional.zip"))) as inner:
    data = inner.read("bank-additional/bank-additional-full.csv").decode()

with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    db = root / "db"
    records = root / "records.csv"
    counts = Counter()
    durations = Counter()
    with records.open("w", newline="", encoding="utf8") as f:
        out = csv.writer(f)
        out.writerow(["rid", "job", "channel", "duration", "campaign", "outcome"])
        for i, row in enumerate(csv.DictReader(io.StringIO(data), delimiter=";"), 1):
            out.writerow([i, row["job"], row["contact"], row["duration"], row["campaign"], row["y"]])
            counts[row["job"]] += 1
            durations[row["job"]] += int(row["duration"])
    assert sum(counts.values()) == 41188
    subprocess.run([engine, "--import-file", db, "calls", records], check=True, stdout=subprocess.DEVNULL)
    query = {"sql": "SELECT job,COUNT(*) AS n,SUM(duration) AS seconds FROM calls GROUP BY job ORDER BY job"}
    actual = json.loads(subprocess.check_output([engine, "--request", db], input=json.dumps(query).encode()))
    assert actual["rows"] == [[k, counts[k], durations[k]] for k in sorted(counts)]
    grant = {"columns": ["duration"], "where": {"job": counts.most_common(1)[0][0]}}
    policy = {"select": {"calls": grant}}
    request = {"table": "calls", "columns": ["duration"], "limit": 499}

    def scoped(body, ok=True):
        response = subprocess.run([engine, "--request-scoped", db], capture_output=True, timeout=60,
                                  input=json.dumps({"request": body, "policy": policy}).encode())
        if not ok:
            assert response.returncode and not response.stdout
            return
        response.check_returncode()
        return json.loads(response.stdout)

    n = total = 0
    while True:
        page = scoped(request)
        n += len(page["rows"])
        total += sum(value for value, in page["rows"])
        if not page["cursor"]:
            break
        request["cursor"] = page["cursor"]
    group = grant["where"]["job"]
    assert (n, total) == (counts[group], durations[group])
    for extra in ({"columns": ["outcome"]}, {"columns": ["*"]}, {"table": "other"},
                  {"where": {}}, {"sql": "SELECT * FROM calls"}):
        scoped({**request, **extra}, False)
    grant["where"]["job"] = "unknown"
    scoped(request, False)
    policy["update"] = {"calls": {"key": "rid", "columns": ["duration", "job"],
                                  "where": {"job": "housemaid"}}}
    write = {"table": "calls", "key": 1, "changes": {"duration": 262}}
    before = (db / "commit.wal").read_bytes()
    scoped({**write, "key": 2}, False)
    scoped({**write, "changes": {"job": "admin."}}, False)
    scoped({**write, "changes": {"campaign": 0}}, False)
    policy["update"]["calls"]["key"] = "channel"
    scoped({**write, "key": "telephone"}, False)
    assert before == (db / "commit.wal").read_bytes()
    policy["update"]["calls"]["key"] = "rid"
    policy["update"]["calls"]["allowed_values"] = {"duration": [262]}
    for value in (261, "262", -1):
        scoped({**write, "changes": {"duration": value}}, False)
    assert scoped(write)["status"] == "UPDATE 1"
    assert subprocess.check_output([engine, db], input=b"SELECT duration FROM calls WHERE rid=1;").splitlines()[-1] == b"262"
    print("Bank Marketing: 41188 records,", len(counts), "groups,", n, "authorized rows, denials OK")
