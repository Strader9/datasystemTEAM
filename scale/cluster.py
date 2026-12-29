"""Experimental small-database replication via etcd v3. Only private workspaces may be edited."""
import base64
import hashlib
import http.client
import json
from pathlib import Path
import re
import ssl
import subprocess
import time
import threading
import urllib.request
import uuid


def enc(data):
    return base64.b64encode(data).decode()


def digest(data):
    return hashlib.sha256(data).hexdigest()


class Cluster:
    def __init__(self, config, engine):
        self.serial = threading.Lock()
        self.unsafe = False
        self.gc_interval = config.get("gc_interval", 0)
        if type(self.gc_interval) is not int or self.gc_interval < 0:
            raise ValueError("invalid gc_interval")
        self.engine = engine
        self.servers = config["servers"]
        if not self.servers or not re.fullmatch("[A-Za-z0-9_-]+", config["name"]):
            raise ValueError("bad cluster configuration")
        self.prefix = "/scale/" + config["name"] + "/"
        self.history = config.get("history_limit")
        if self.history is not None and (type(self.history) is not int or self.history < 1):
            raise ValueError("history_limit must be a positive integer")
        self.cluster_id = config.get("cluster_id")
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
        if self.cluster_id is not None and route != "kv/range":
            # Probe the selected endpoint before a mutation, including after failover.
            self.call("kv/range", {"key": self.key("leader"), "keys_only": True})
        for server in self.servers:
            try:
                req = urllib.request.Request(server + "/v3/" + route, json.dumps(body).encode(),
                                             {"Content-Type": "application/json"})
                with urllib.request.urlopen(req, context=self.context, timeout=2) as r:
                    reply = json.load(r)
                if self.cluster_id is not None and str(reply.get("header", {}).get("cluster_id")) != str(self.cluster_id):
                    raise ValueError("wrong etcd cluster")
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

    def latest(self):
        # Pair a linearizable snapshot with its revision to cover the gap
        # between reading the head and opening the notification stream.
        reply = self.call("kv/range", {"key": self.key("head")})
        rows = reply.get("kvs", [])
        return (base64.b64decode(rows[0]["value"]) if rows else None,
                int(reply["header"]["revision"]))

    def wait_change(self, revision):
        start, leader = self.key("head"), self.key("leader")
        body = {"create_request": {"key": start, "range_end": self.key("leader\x00"),
                                   "start_revision": str(revision + 1)}}
        # Events wake the follower. Only an authoritative read and a
        # successful conditional transaction can make it the leader.
        req = urllib.request.Request(self.servers[0] + "/v3/watch", json.dumps(body).encode(),
                                     {"Content-Type": "application/json"})
        try:
            with urllib.request.urlopen(req, context=self.context, timeout=min(10, self.ttl)) as stream:
                for line in stream:
                    response = json.loads(line).get("result", {})
                    if not response or response.get("canceled"):
                        return "resync"
                    for event in response.get("events", []):
                        key = event["kv"]["key"]
                        if key == start:
                            return "commit"
                        if key == leader and event.get("type") == "DELETE":
                            return "election"
        except (OSError, http.client.HTTPException, ValueError):
            self.servers = self.servers[1:] + self.servers[:1]
            time.sleep(.2)
        return "resync"

    @staticmethod
    def expired(head, latest):
        old, new = json.loads(head), json.loads(latest)
        return (old.get("lineage") and old["lineage"] == new.get("lineage")
                and old["seq"] < new["floor"]["seq"])

    def next_commit(self, latest):
        if not self.head or latest == self.head:
            return latest
        if self.expired(self.head, latest):
            return latest
        parent = digest(self.head)
        head = self.get("next/" + parent)
        if head is None:
            current = self.get("head")
            if current and self.expired(self.head, current):
                return current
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
        prefix = ("wal/" + record["version"] + "/manifest/"
                  if record.get("private_chunks") else "manifest/")
        raw = bytearray()
        for tag in record["chunks"]:
            part = self.get(prefix + tag)
            if not part or digest(part) != tag:
                raise ValueError("missing or damaged manifest chunk")
            raw.extend(part)
        full = json.loads(raw)
        if any(full.get(k) != v for k, v in record.items()
               if k not in ("chunks", "private_chunks")):
            raise ValueError("manifest header mismatch")
        return full

    def pack(self, record):
        raw = json.dumps(record, separators=(",", ":")).encode()
        if len(raw) <= 131072:
            return raw
        chunks = []
        for pos in range(0, len(raw), 131072):
            part = raw[pos:pos + 131072]
            tag = digest(part)
            # Only version-private chunks can be retired with the WAL.
            name = ("wal/" + record["version"] + "/manifest/"
                    if "lineage" in record else "manifest/") + tag
            if not self.put(name, part, [self.compare(name, None)]) and self.get(name) != part:
                raise ValueError("manifest collision")
            chunks.append(tag)
        stub = {k: v for k, v in record.items() if k not in ("pages", "wal", "stream")}
        if "lineage" in record:
            stub["private_chunks"] = True
        return json.dumps(dict(stub, chunks=chunks)).encode()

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

    def upload_wal(self, version, wal):
        for offset in range(0, len(wal), 65536):
            key = f"wal/{version}/{offset}"
            if not self.put(key, wal[offset:offset+65536], [self.compare(key, None)]):
                raise ValueError("duplicate WAL version")
        return {"bytes": len(wal), "sha256": digest(wal)}

    def read_wal(self, record):
        if "stream" not in record:
            return base64.b64decode(record["wal"], validate=True)
        size = record["stream"]["bytes"]
        data = bytearray()
        for offset in range(0, size, 65536):
            part = self.get(f"wal/{record['version']}/{offset}")
            if not part or len(part) != min(65536, size - offset):
                raise ValueError("missing or truncated WAL block")
            data.extend(part)
        if digest(data) != record["stream"]["sha256"]:
            raise ValueError("damaged WAL stream")
        return bytes(data)

    def advance_history(self, record, writes):
        old = json.loads(self.head) if self.head else {}
        if "lineage" not in old:
            if self.history:
                record.update(lineage=record["version"], seq=0, floor={"seq": 0},
                              history_limit=self.history)
                if self.head is None:
                    record["gc_root"] = True
            return
        if old.get("gc_root"):
            record["gc_root"] = True
        limit = old["history_limit"]
        if self.history is not None and self.history != limit:
            raise ValueError("history_limit differs from initialized retention policy")
        floor = old["floor"]
        if "id" not in floor:
            floor = dict(seq=0, id=record["parent"], version=old["version"])
        seq = old["seq"] + 1
        if seq - floor["seq"] > limit:
            link = "next/" + floor["id"]
            successor = self.get(link)
            step = json.loads(successor or b"{}")
            if (step.get("parent") != floor["id"] or step.get("lineage") != old["lineage"]
                    or step.get("seq") != floor["seq"] + 1
                    or not re.fullmatch("[0-9a-f]{32}", floor["version"])):
                raise ValueError("broken retention chain")
            if record.get("gc_root"):
                writes.append(dict(request_put=dict(key=self.key("gc-floor"), value=enc(successor))))
            prefix = "wal/" + floor["version"]
            writes.extend([dict(request_delete_range=dict(key=self.key(link))),
                           dict(request_delete_range=dict(key=self.key(prefix + "/"),
                                                          range_end=self.key(prefix + "0")))])
            floor = dict(seq=step["seq"], id=digest(successor), version=step["version"])
        record.update(lineage=old["lineage"], seq=seq, floor=floor, history_limit=limit)

    def retained(self):
        latest = json.loads(self.head)
        if not latest.get("gc_root"):
            raise ValueError("collection requires a tracked retention root")
        floor = latest["floor"]
        head = self.get("gc-floor")
        if not head or digest(head) != floor.get("id", digest(self.head)):
            raise ValueError("missing or damaged retention root")
        parent = None
        for seq in range(floor["seq"], latest["seq"] + 1):
            if time.monotonic() >= self.renew:
                self.fence()
            node = json.loads(head)
            if (node.get("seq") != seq or node.get("lineage") != latest["lineage"]
                    or (parent and node.get("parent") != parent)):
                raise ValueError("invalid retention chain")
            yield head
            if seq < latest["seq"]:
                parent = digest(head)
                head = self.get("next/" + parent)
                if not head:
                    raise ValueError("missing retained link")
        if head != self.head:
            raise ValueError("retention chain does not reach head")

    def inventory(self, prefix):
        start = self.key(prefix + "/")
        while True:
            if time.monotonic() >= self.renew:
                self.fence()
            reply = self.call("kv/range", dict(key=start, range_end=self.key(prefix + "0"),
                              keys_only=True, limit="512", sort_target="KEY", sort_order="ASCEND"))
            for row in reply.get("kvs", []):
                raw = base64.b64decode(row["key"], validate=True)
                yield raw[len(self.prefix):].decode(), row["mod_revision"]
            if not reply.get("more"):
                return
            start = enc(raw + b"\x00")

    def collect(self, *, dry_run=True):
        with self.serial:
            if self.unsafe:
                raise RuntimeError("discard uncertain collector")
            self.fence()
            pages, versions = set(), set()
            for head in self.retained():
                record = self.manifest(head)
                log = json.loads(self.read_wal(record)[8:])
                if digest(json.dumps(record["pages"], sort_keys=True).encode()) != record["map_sha256"]:
                    raise ValueError("damaged page map")
                if set(log["files"]) != set(record["pages"]):
                    raise ValueError("incomplete page map")
                versions.add(record["version"])
                for name, ids in record["pages"].items():
                    if (len(ids) != (log["files"][name]["len"] + 4095) // 4096
                            or any(not re.fullmatch("[a-f0-9]{64}", tag) for tag in ids)):
                        raise ValueError("invalid page references")
                    pages.update(ids)
            counts = dict(versions=len(versions), live_pages=len(pages), pages=0, objects=0)
            batch = []

            def sweep():
                if not batch or dry_run:
                    batch.clear()
                    return
                checks = [self.compare("leader", self.token), self.compare("head", self.head)]
                checks.extend(dict(key=self.key(name), target="MOD", result="EQUAL", mod_revision=rev)
                              for name, rev in batch)
                deletes = [dict(request_delete_range=dict(key=self.key(name))) for name, _ in batch]
                # An uncertain delete must not race a later upload under this token.
                self.unsafe = True
                if not self.call("kv/txn", dict(compare=checks, success=deletes)).get("succeeded"):
                    raise RuntimeError("collection fenced")
                self.unsafe = False
                batch.clear()

            for prefix in ("page", "wal"):
                for name, revision in self.inventory(prefix):
                    if prefix == "page":
                        if not re.fullmatch("page/[a-f0-9]{64}", name) or name[5:] in pages:
                            continue
                        counts["pages"] += 1
                    else:
                        match = re.fullmatch(r"wal/([a-f0-9]{32})/(?:[0-9]+|manifest/[a-f0-9]{64})", name)
                        if not match or match[1] in versions:
                            continue
                        counts["objects"] += 1
                    batch.append((name, revision))
                    if len(batch) == 48:
                        sweep()
            sweep()
            self.fence()
            return counts

    def publish(self, db):
        with self.serial:
            if self.unsafe:
                raise RuntimeError("discard uncertain collector")
            self._publish(db)

    def _publish(self, db):
        subprocess.run([self.engine, "--verify", db], check=True, stdout=subprocess.DEVNULL)
        wal = (db / "commit.wal").read_bytes()
        if self.previous and self.previous.get("wal") == enc(wal):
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
        version = uuid.uuid4().hex
        record = dict(version=version, parent=parent, pages=pages)
        writes = []
        self.advance_history(record, writes)
        if record.get("gc_root"):
            record["map_sha256"] = digest(json.dumps(pages, sort_keys=True).encode())
        record["stream"] = self.upload_wal(version, wal)
        head = self.pack(record)
        if len(head) > 400000:
            raise ValueError("experimental cluster manifest limit")
        conditions = [self.compare("leader", self.token), self.compare("head", self.head)]
        writes.append({"request_put": {"key": self.key("head"), "value": enc(head)}})
        if not parent and record.get("gc_root"):
            writes.append(dict(request_put=dict(key=self.key("gc-floor"), value=enc(head))))
        if parent:
            link = "next/" + parent
            conditions.append(self.compare(link, None))
            writes.append({"request_put": {"key": self.key(link), "value": enc(head)}})
        self.unsafe = True
        try:
            committed = self.call("kv/txn", {"compare": conditions, "success": writes}).get("succeeded")
        except (OSError, http.client.HTTPException, json.JSONDecodeError):
            # Never retry publication. The random version identifies this exact attempt.
            if self.get("head") != head or self.get("leader") != self.token:
                raise
            committed = True
        self.unsafe = False
        if not committed:
            raise RuntimeError("publication fenced")
        self.head = head
        self.previous = dict(record, wal=enc(wal))

    def restore(self, db, head, prior=None):
        record = self.manifest(head)
        self.fetched = self.reused = self.linked = 0
        old = {}
        if prior and self.previous:
            old_log = json.loads(base64.b64decode(self.previous["wal"])[8:])
            src = prior / old_log["generation"].replace(".generation-", ".redo-")
            for name, ids in self.previous["pages"].items():
                for i, key in enumerate(ids):
                    old[key] = (src / name, i * 4096)
        wal = self.read_wal(record)
        log = json.loads(wal[8:])
        if not re.fullmatch(r"\.generation-[A-Za-z0-9]+", log["generation"]):
            raise ValueError("invalid generation")
        redo = db / log["generation"].replace(".generation-", ".redo-")
        redo.mkdir(parents=True)
        (redo / ".journal").touch()
        live = db / log["generation"]
        live.mkdir()
        for name in log["files"]:
            if not re.fullmatch(r"[A-Za-z0-9_-][A-Za-z0-9_.-]*", name):
                raise ValueError("invalid WAL path")
            ids = record["pages"][name]
            if prior and self.previous and self.previous["pages"].get(name) == ids:
                # Reuse each immutable image independently. Never link live to redo.
                for previous, dest in ((prior / old_log["generation"], live), (src, redo)):
                    candidate = previous / name
                    try:
                        if candidate.is_symlink():
                            continue
                        with candidate.open("rb") as inp:
                            if not all(digest(inp.read(4096)) == key for key in ids) or inp.read(1):
                                continue
                        (dest / name).hardlink_to(candidate)
                        self.linked += 1
                    except OSError:
                        pass
                if (redo / name).is_file():
                    self.reused += len(ids)
                    continue
            with (redo / name).open("xb") as out:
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
        self.previous = dict(record, wal=enc(wal))
