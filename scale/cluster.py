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

    def acquire(self, renew=False):
        if not renew and self.get("leader") is not None:
            return False
        lease = self.call("lease/grant", {"TTL": self.ttl})["ID"]
        ok = self.put("leader", self.token, [self.compare("leader", self.token if renew else None)], lease)
        if ok:
            self.renew = time.monotonic() + self.ttl / 3
        return ok

    def fence(self):
        if time.monotonic() >= self.renew and not self.acquire(True):
            raise RuntimeError("leadership expired")
        if self.get("leader") != self.token or self.get("head") != self.head:
            raise RuntimeError("stale leader or version")

    def publish(self, db):
        subprocess.run([self.engine, "--verify", db], check=True, stdout=subprocess.DEVNULL)
        wal = (db / "commit.wal").read_bytes()
        if self.head and json.loads(self.head)["wal"] == enc(wal):
            self.fence()
            return
        log = json.loads(wal[8:])
        redo = db / log["generation"].replace(".generation-", ".redo-")
        pages = {}
        self.uploaded = 0
        for name in log["files"]:
            ids = pages[name] = []
            with (redo / name).open("rb") as f:
                while block := f.read(4096):
                    key = digest(block)
                    ids.append(key)
                    path = "page/" + key
                    if self.call("kv/range", {"key": self.key(path), "keys_only": True}).get("kvs"):
                        continue
                    if self.put(path, block, [self.compare(path, None)]):
                        self.uploaded += 1
                    elif digest(self.get(path)) != key:
                        raise ValueError("corrupt replica page")
        head = json.dumps(dict(version=uuid.uuid4().hex, wal=enc(wal), pages=pages)).encode()
        if len(head) > 400000:
            raise ValueError("experimental cluster manifest limit")
        if not self.put("head", head, [self.compare("leader", self.token), self.compare("head", self.head)]):
            raise RuntimeError("publication fenced")
        self.head = head

    def restore(self, db, head):
        record = json.loads(head)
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
                for key in record["pages"][name]:
                    page = self.get("page/" + key)
                    if not page or digest(page) != key:
                        raise ValueError("missing or corrupt replica page")
                    out.write(page)
        (db / "commit.wal").write_bytes(wal)
        for mode in ("--recover", "--verify"):
            subprocess.run([self.engine, mode, db], check=True, stdout=subprocess.DEVNULL)
        self.head = head
