"""Experimental small-database replication via etcd v3. Only private workspaces may be edited."""
import base64
import hashlib
import json
from pathlib import Path
import re
import ssl
import subprocess
import time
import urllib.request
import uuid


def enc(data):
    return base64.b64encode(data).decode()


def digest(data):
    return hashlib.sha256(data).hexdigest()


class Cluster:
    def __init__(self, config, engine):
        self.engine = engine
        self.servers = config["servers"]
        if not self.servers or not re.fullmatch("[A-Za-z0-9_-]+", config["name"]):
            raise ValueError("bad cluster configuration")
        self.prefix = "/scale/" + config["name"] + "/"
        self.ttl = int(config.get("ttl", 30))
        if self.ttl < 5:
            raise ValueError("lease too short")
        self.context = ssl.create_default_context(cafile=config.get("ca"))
        if "cert" in config:
            self.context.load_cert_chain(config["cert"], config["key"])
        for url in self.servers:
            if not (url.startswith("https://") or re.fullmatch(r"http://127\.0\.0\.1:[0-9]+", url)):
                raise ValueError("remote etcd requires HTTPS")
        self.token = uuid.uuid4().hex.encode()
        self.head = None
        self.uploaded = 0
        self.renew = 0
        self.fetched = 0
        self.reused = 0
        self.previous = None

    def call(self, route, body):
        for server in self.servers:
            try:
                req = urllib.request.Request(server + "/v3/" + route, json.dumps(body).encode(),
                                             {"Content-Type": "application/json"})
                with urllib.request.urlopen(req, context=self.context, timeout=2) as r:
                    reply = json.load(r)
                if "error" in reply:
                    raise RuntimeError(reply["error"])
                self.servers = [server] + [s for s in self.servers if s != server]
                return reply
            except OSError:
                # Never replay a transaction whose acknowledgement could have been lost.
                if route != "kv/range":
                    raise
        raise ConnectionError("no available quorum endpoint")

    def preflight(self):
        """Read each configured endpoint directly, without failover hiding bad routing."""
        original = self.servers
        members = set()
        clusters = set()
        try:
            for endpoint in original:
                self.servers = [endpoint]
                header = self.call("kv/range", {"key": self.key("head"), "keys_only": True})["header"]
                members.add(header["member_id"])
                clusters.add(header["cluster_id"])
        finally:
            self.servers = original
        if len(clusters) != 1 or len(members) < 3 or len(members) != len(original):
            raise ValueError("expected at least three distinct members of one cluster")
        return {"cluster": clusters.pop(), "members": sorted(members)}

    def next_commit(self, latest):
        if not self.head or latest == self.head:
            return latest
        parent = digest(self.head)
        head = self.get("next/" + parent)
        if not head or json.loads(head).get("parent") != parent:
            raise ValueError("broken WAL history, restore a new verified baseline")
        return head

    def key(self, name):
        return enc((self.prefix + name).encode())

    def get(self, name):
        rows = self.call("kv/range", {"key": self.key(name)}).get("kvs", [])
        return base64.b64decode(rows[0].get("value", "")) if rows else None

    def compare(self, name, value):
        if value is None:
            return dict(key=self.key(name), target="VERSION", result="EQUAL", version="0")
        return dict(key=self.key(name), target="VALUE", result="EQUAL", value=enc(value))

    def put(self, name, value, conditions, lease=None):
        item = dict(key=self.key(name), value=enc(value))
        if lease is not None:
            item["lease"] = lease
        reply = self.call("kv/txn", dict(compare=conditions, success=[dict(request_put=item)]))
        return reply.get("succeeded", False)

    def acquire(self, renew=False, expected=None):
        if not renew and self.get("leader") is not None:
            return False
        lease = self.call("lease/grant", {"TTL": self.ttl})["ID"]
        conditions = [self.compare("leader", self.token if renew else None)]
        if expected is not None:
            conditions.append(self.compare("head", expected))
        ok = self.put("leader", self.token, conditions, lease)
        if ok:
            self.renew = time.monotonic() + self.ttl / 3
        return ok

    def fence(self):
        if time.monotonic() >= self.renew and not self.acquire(True):
            raise RuntimeError("leadership expired")
        if self.get("leader") != self.token or self.get("head") != self.head:
            raise RuntimeError("stale leader or version")

    def manifest(self, head):
        record = json.loads(head)
        if "chunks" not in record:
            return record
        raw = bytearray()
        for tag in record["chunks"]:
            part = self.get("manifest/" + tag)
            if not part or digest(part) != tag:
                raise ValueError("missing or damaged manifest chunk")
            raw.extend(part)
        return json.loads(raw)

    def pack(self, record):
        raw = json.dumps(record, separators=(",", ":")).encode()
        if len(raw) <= 131072:
            return raw
        chunks = []
        for pos in range(0, len(raw), 131072):
            part = raw[pos:pos + 131072]
            tag = digest(part)
            name = "manifest/" + tag
            if not self.put(name, part, [self.compare(name, None)]) and self.get(name) != part:
                raise ValueError("manifest collision")
            chunks.append(tag)
        return json.dumps(dict(version=record["version"], parent=record["parent"], chunks=chunks)).encode()

    def upload_batch(self, pending):
        if not pending:
            return
        ops = [dict(request_put=dict(key=self.key(name), value=enc(block)))
               for name, block in pending.items()]
        conditions = [self.compare(name, None) for name in pending]
        if self.call("kv/txn", dict(compare=conditions, success=ops)).get("succeeded"):
            self.uploaded += len(pending)
        else:
            for name, block in pending.items():
                if self.put(name, block, [self.compare(name, None)]):
                    self.uploaded += 1
                elif self.get(name) != block:
                    raise ValueError("corrupt replica page")
        pending.clear()

    def download_batch(self, keys):
        if not keys:
            return {}
        ops = [dict(request_range=dict(key=self.key("page/" + key))) for key in keys]
        reply = self.call("kv/txn", dict(success=ops))
        result = {}
        for item in reply["responses"]:
            rows = item["response_range"].get("kvs", [])
            if not rows:
                raise ValueError("missing replica page")
            page = base64.b64decode(rows[0]["value"])
            result[digest(page)] = page
        if set(result) != set(keys):
            raise ValueError("corrupt replica batch")
        self.fetched += len(keys)
        return result

    def publish(self, db):
        subprocess.run([self.engine, "--verify", db], check=True, stdout=subprocess.DEVNULL)
        wal = (db / "commit.wal").read_bytes()
        if self.previous and self.previous["wal"] == enc(wal):
            self.fence()
            return
        log = json.loads(wal[8:])
        redo = db / log["generation"].replace(".generation-", ".redo-")
        known = {key for keys in self.previous["pages"].values() for key in keys} if self.previous else set()
        pages = {}
        pending = {}
        self.uploaded = 0
        for name in log["files"]:
            ids = pages[name] = []
            with (redo / name).open("rb") as f:
                while block := f.read(4096):
                    key = digest(block)
                    ids.append(key)
                    if key in known:
                        continue
                    if self.renew and time.monotonic() >= self.renew and not self.acquire(True):
                        raise RuntimeError("publication fenced")
                    known.add(key)
                    pending["page/" + key] = block
                    if len(pending) == 64:
                        self.upload_batch(pending)
        self.upload_batch(pending)
        parent = digest(self.head) if self.head else None
        record = dict(version=uuid.uuid4().hex, parent=parent, wal=enc(wal), pages=pages)
        head = self.pack(record)
        if len(head) > 400000:
            raise ValueError("experimental cluster manifest limit")
        conditions = [self.compare("leader", self.token), self.compare("head", self.head)]
        writes = [{"request_put": {"key": self.key("head"), "value": enc(head)}}]
        if parent:
            link = "next/" + parent
            conditions.append(self.compare(link, None))
            writes.append({"request_put": {"key": self.key(link), "value": enc(head)}})
        if not self.call("kv/txn", {"compare": conditions, "success": writes}).get("succeeded"):
            raise RuntimeError("publication fenced")
        self.head = head
        self.previous = record

    def restore(self, db, head, prior=None):
        record = self.manifest(head)
        self.fetched = self.reused = 0
        old = {}
        if prior and self.previous:
            old_log = json.loads(base64.b64decode(self.previous["wal"])[8:])
            src = prior / old_log["generation"].replace(".generation-", ".redo-")
            for name, ids in self.previous["pages"].items():
                for i, key in enumerate(ids):
                    old[key] = (src / name, i * 4096)
        wal = base64.b64decode(record["wal"], validate=True)
        log = json.loads(wal[8:])
        if not re.fullmatch(r"\.generation-[A-Za-z0-9]+", log["generation"]):
            raise ValueError("invalid generation")
        redo = db / log["generation"].replace(".generation-", ".redo-")
        redo.mkdir(parents=True)
        (redo / ".journal").touch()
        for name in log["files"]:
            if not re.fullmatch(r"[A-Za-z0-9_-][A-Za-z0-9_.-]*", name):
                raise ValueError("invalid WAL path")
            with (redo / name).open("xb") as out:
                ids = record["pages"][name]
                for i, key in enumerate(ids):
                    if i % 64 == 0:
                        batch = self.download_batch(list(dict.fromkeys(
                            k for k in ids[i:i+64] if k not in old)))
                    page = batch.get(key)
                    if key in old:
                        path, offset = old[key]
                        try:
                            with path.open("rb") as inp:
                                inp.seek(offset)
                                page = inp.read(4096)
                        except OSError:
                            pass
                    if page and digest(page) == key:
                        if key in old:
                            self.reused += 1
                    else:
                        page = self.get("page/" + key)
                        self.fetched += 1
                    if not page or digest(page) != key:
                        raise ValueError("missing or corrupt replica page")
                    out.write(page)
        (db / "commit.wal").write_bytes(wal)
        for mode in ("--recover", "--verify"):
            subprocess.run([self.engine, mode, db], check=True, stdout=subprocess.DEVNULL)
        self.head = head
        self.previous = record
