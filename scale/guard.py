"""Restricted projection requests and optional keyed audit verification."""
import hashlib
import hmac
import json
import os
import re
import stat


def projection(policy, data):
    request = json.loads(data)
    if set(request) != {"table", "columns"}:
        raise ValueError("projection requires only table and columns")
    table, columns = request["table"], request["columns"]
    if set(policy) != {"select"}:
        raise ValueError("unknown policy option")
    allowed = policy["select"].get(table, [])
    filters = {}
    if isinstance(allowed, dict):
        if set(allowed) != {"columns", "where"} or not isinstance(allowed["where"], dict) or not allowed["where"]:
            raise ValueError("missing row restriction")
        filters = allowed["where"]
        allowed = allowed["columns"]
    if (not isinstance(allowed, list) or not isinstance(columns, list) or not columns
            or not all(isinstance(x, str) and re.fullmatch("[A-Za-z_][A-Za-z0-9_]*", x)
                       for x in [table, *columns, *filters]) or not set(columns) <= set(allowed)):
        raise ValueError("unauthorized projection")
    names = ",".join('"' + x + '"' for x in columns)
    sql = f'SELECT {names} FROM "{table}"'
    if filters:
        if any(type(v) not in (int, str) for v in filters.values()):
            raise ValueError("invalid filter value")
        sql += " WHERE " + " AND ".join(f'"{name}"=?' for name in filters)
    return json.dumps({"sql": sql, "params": list(filters.values())}).encode()


class Audit:
    def __init__(self, state, keyfile):
        self.path = state / "audit.jsonl"
        self.key = None
        self.last = "0" * 64
        if keyfile is not None:
            meta = keyfile.lstat()
            if (not stat.S_ISREG(meta.st_mode) or meta.st_mode & 0o077
                    or meta.st_uid != os.getuid()):
                raise PermissionError("audit key must be private")
            self.key = keyfile.read_bytes()
            if len(self.key) < 32:
                raise ValueError("provide at least 32 random bytes")
            if self.path.exists():
                with self.path.open("r", encoding="utf8") as log:
                    for line in log:
                        row = json.loads(line)
                        tag = row.pop("mac")
                        if not hmac.compare_digest(tag, self.mac(row)):
                            raise ValueError("audit authentication failed")
                        self.last = tag

    def mac(self, row):
        message = self.last.encode() + json.dumps(row, sort_keys=True).encode()
        return hmac.new(self.key, message, hashlib.sha256).hexdigest()

    def append(self, row):
        if self.key:
            self.last = row["mac"] = self.mac(row)
        with self.path.open("a", encoding="utf8") as log:
            log.write(json.dumps(row) + "\n")
            log.flush()
            os.fsync(log.fileno())
