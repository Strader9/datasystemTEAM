"""Optional keyed audit verification."""
import hashlib
import hmac
import json
import os
import stat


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
