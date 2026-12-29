"""Transient ordered page references and reverse lookups for a single replica image."""
import hashlib
import json
import sqlite3
import weakref


class PageMap(dict):
    def __init__(self):
        super().__init__()
        # Empty filename creates a private, automatically deleted SQLite database.
        # A gateway may hand the map to another thread under its publication lock.
        self.db = sqlite3.connect("", check_same_thread=False)
        # sqlite connections have internal cycles. Release scratch space as
        # soon as the image is discarded, including on failed publications.
        weakref.finalize(self, self.db.close)
        self.db.execute("PRAGMA cache_size=-1024")
        self.db.execute("PRAGMA mmap_size=0")
        self.db.execute("PRAGMA journal_mode=OFF")
        self.db.execute("CREATE TABLE refs(file INTEGER, pos INTEGER, tag BLOB NOT NULL,"
                        " PRIMARY KEY(file,pos)) WITHOUT ROWID")
        self.db.execute("CREATE INDEX by_tag ON refs(substr(tag,1,8))")
        self.names = []

    def vector(self, name):
        if name in self:
            raise ValueError("duplicate replica file")
        self[name] = PageVector(self.db, len(self.names))
        self.names.append(name)
        return self[name]

    def locate(self, tag):
        raw = bytes.fromhex(tag)
        row = self.db.execute("SELECT file,pos FROM refs WHERE substr(tag,1,8)=? AND tag=? LIMIT 1",
                              (raw[:8], raw)).fetchone()
        return (self.names[row[0]], row[1] * 4096) if row else None

    def finish(self):
        self.db.commit()
        return self.db.execute("PRAGMA page_count").fetchone()[0] * self.db.execute(
            "PRAGMA page_size").fetchone()[0]


class PageVector:
    def __init__(self, db, number):
        self.db = db
        self.number = number
        self.size = 0
        self.check = hashlib.sha256()

    def __len__(self):
        return self.size

    def extend(self, tags):
        def rows():
            for tag in tags:
                raw = bytes.fromhex(tag)
                self.check.update(raw)
                yield self.number, self.size, raw
                self.size += 1
        self.db.executemany("INSERT INTO refs VALUES (?,?,?)", rows())

    def __iter__(self):
        check = hashlib.sha256()
        count = 0
        for pos, raw in self.db.execute("SELECT pos,tag FROM refs WHERE file=? ORDER BY pos",
                                        (self.number,)):
            if pos != count or len(raw) != 32:
                raise ValueError("broken page index")
            check.update(raw)
            count += 1
            yield raw.hex()
        if count != self.size or check.digest() != self.check.digest():
            raise ValueError("damaged page index")

    def __eq__(self, other):
        return (isinstance(other, PageVector) and len(self) == len(other)
                and self.check.digest() == other.check.digest())


def tokens(pages, compact=False):
    """Keep the original map hash and compact wire representation byte-compatible."""
    sep, colon = (",", ":") if compact else (", ", ": ")
    yield "{"
    for i, name in enumerate(sorted(pages)):
        if i:
            yield sep
        yield json.dumps(name) + colon + "["
        for n, tag in enumerate(pages[name]):
            if n:
                yield sep
            yield '"' + tag + '"'
        yield "]"
    yield "}"


def record_tokens(record):
    encoder = json.JSONEncoder(separators=(",", ":"))
    if not isinstance(record.get("pages"), PageMap):
        yield from encoder.iterencode(record)
        return
    yield "{"
    for i, (name, value) in enumerate(record.items()):
        if i:
            yield ","
        yield json.dumps(name) + ":"
        if name == "pages":
            yield from tokens(value, compact=True)
        else:
            yield from encoder.iterencode(value)
    yield "}"
