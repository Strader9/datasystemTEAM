"""Differential test on D. Chen's UCI Online Retail (CC BY 4.0, doi:10.24432/C5BW33)."""
import csv
from decimal import Decimal, ROUND_HALF_EVEN
import hashlib
import io
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import tempfile
from zipfile import ZipFile

from openpyxl import load_workbook

SOURCE = Path("target/uci-retail.zip")
HASH = "f5385cbb54bbebf7196389109c6b0621faab0c304e3702548165e71c84aede8b"
ENGINE = Path("target/release") / ("datasystem_team.exe" if os.name == "nt" else "datasystem_team")


def prepare(root):
    if hashlib.sha256(SOURCE.read_bytes()).hexdigest() != HASH:
        raise ValueError("Unexpected UCI archive checksum")
    with ZipFile(SOURCE) as archive:
        book = load_workbook(io.BytesIO(archive.read("Online Retail.xlsx")), read_only=True,
                             data_only=True, keep_links=False)
    rows = book.active.iter_rows(values_only=True)
    assert next(rows) == ("InvoiceNo", "StockCode", "Description", "Quantity",
                          "InvoiceDate", "UnitPrice", "CustomerID", "Country")
    places = {}
    rounded = 0
    with (root / "sales.csv").open("w", newline="", encoding="utf8") as f:
        out = csv.writer(f)
        out.writerow("rid invoice sku descr qty sold price4 buyer cid".split())
        for rid, (inv, sku, desc, qty, sold, price, buyer, country) in enumerate(rows, 1):
            units = Decimal(str(price)) * 10000
            price4 = int(units.to_integral_value(rounding=ROUND_HALF_EVEN))
            rounded += units != price4
            cid = places.setdefault(country, len(places) + 1)
            out.writerow([rid, inv, sku, desc, qty, sold, price4, buyer, cid])
    book.close()
    assert rid == 541909
    with (root / "regions.csv").open("w", newline="", encoding="utf8") as f:
        out = csv.writer(f)
        out.writerow(["cid", "country"])
        out.writerows((cid, country) for country, cid in places.items())
    print(rid, "lines,", len(places), "countries,", rounded, "prices rounded", flush=True)


def check(root, temp):
    db = temp / "scale"
    ref = sqlite3.connect(temp / "reference.sqlite")
    ref.executescript("""
        CREATE TABLE sales(rid INTEGER, invoice TEXT, sku TEXT, descr TEXT, qty INTEGER,
                           sold TEXT, price4 INTEGER, buyer TEXT, cid INTEGER);
        CREATE TABLE regions(cid INTEGER, country TEXT);
    """)

    def run(*args, data=""):
        return subprocess.run([ENGINE, *args], input=data, encoding="utf8", stdout=subprocess.PIPE,
                              check=True, timeout=300).stdout.strip()

    for table in ("sales", "regions"):
        path = root / (table + ".csv")
        with path.open(encoding="utf8", newline="") as f:
            rows = csv.reader(f)
            fields = next(rows)
            markers = ",".join("?" for _ in fields)
            ref.executemany(f"INSERT INTO {table} VALUES({markers})", rows)
        count = ref.execute(f"SELECT COUNT(*) FROM {table}").fetchone()[0]
        assert json.loads(run("--import-file", db, table, path))["count"] == count

    def compare(label, sql, params=()):
        expected = [list(row) for row in ref.execute(sql, params)]
        payload = json.dumps({"sql": sql, "params": params, "limit": 500})
        got = json.loads(run("--request", db, data=payload))
        assert got["total"] == len(expected) and got["rows"] == expected, label
        print(label, len(expected), "rows OK", flush=True)

    compare("totals", "SELECT COUNT(*) AS n,SUM(qty) AS units,SUM(price4*qty) AS net FROM sales")
    compare("negative", "SELECT COUNT(*) AS n,SUM(qty) AS units FROM sales WHERE qty<0")
    compare("blank buyers", "SELECT COUNT(*) AS n FROM sales WHERE buyer=''")
    compare("blank descriptions", "SELECT COUNT(*) AS n FROM sales WHERE descr=''")
    special = {1, 541909}
    for char in (",", "'", '"'):
        ids = ref.execute("SELECT rid FROM sales WHERE instr(descr,?)>0 LIMIT 5", [char]).fetchall()
        special.update(row[0] for row in ids)
    assert len(special) > 2
    markers = ",".join("?" for _ in special)
    compare("quoted text", "SELECT rid,descr,sku,invoice,sold FROM sales WHERE rid IN "
            f"({markers}) ORDER BY rid", sorted(special))
    repeated = ref.execute("SELECT invoice,sku FROM sales GROUP BY invoice,sku,descr,qty,sold,"
                           "price4,buyer,cid HAVING COUNT(*)>1 ORDER BY MIN(rid) LIMIT 1").fetchone()
    assert repeated
    compare("duplicate lines", "SELECT invoice,sku,descr,qty,sold,price4,cid FROM sales "
            "WHERE invoice=? AND sku=? ORDER BY rid", repeated)
    compare("top products", "SELECT sku,COUNT(*) AS n FROM sales GROUP BY sku ORDER BY n DESC,sku LIMIT 20")
    compare("market totals", "SELECT r.country,COUNT(*) AS n,SUM(s.qty) AS units FROM sales s "
            "JOIN regions r ON s.cid=r.cid GROUP BY r.country ORDER BY r.country")
    lookup = "SELECT COUNT(*) AS n,SUM(qty) AS units FROM sales WHERE cid=?"
    keys = ref.execute("SELECT cid,COUNT(*) AS n FROM sales GROUP BY cid ORDER BY n DESC,cid").fetchall()
    for stage in ("scan", "index"):
        if stage == "index":
            run(db, data="CREATE INDEX market ON sales(cid);")
        for key in (keys[0][0], keys[-1][0], -1):
            compare(stage, lookup, [key])
    print("largest/smallest markets", keys[0][1], keys[-1][1])
    print("negative/blank buyer/blank description", ref.execute(
        "SELECT SUM(qty<0),SUM(buyer=''),SUM(descr='') FROM sales").fetchone())
    ref.close()
    print(run("--verify", db))
    assert run("--recover", db) == "RECOVER repaired_files=0"


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        prepare(Path(tmp))
        check(Path(tmp), Path(tmp))
