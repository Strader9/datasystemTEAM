"""Experimental small-database replication via etcd v3. Only private workspaces may be edited."""
import base64
import io
import itertools
from contextlib import closing
import copy
import sqlite3
import tempfile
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

import stream_meta
from page_map import PageMap, tokens


def descriptor_digest(refs):
    checksum = hashlib.sha256()
    for token in json.JSONEncoder(sort_keys=True).iterencode(refs):
        checksum.update(token.encode())
    return checksum.hexdigest()


def enc(data):
    return base64.b64encode(data).decode()


def digest(data):
    return hashlib.sha256(data).hexdigest()


def map_digest(pages):
    # Preserve the existing JSON representation without a second full byte buffer.
    checksum = hashlib.sha256()
    for piece in tokens(pages):
        checksum.update(piece.encode())
    return checksum.hexdigest()


def identity(path, image):
    stat = path.stat()
    return (stat.st_dev, stat.st_ino, stat.st_size, stat.st_mtime_ns, image["page_stamp"])


class Cluster:
    def __init__(self, config, engine):
        self.serial = threading.Lock()
        self.verify_every = config.get("verify_every", 1)
        self.scrub_interval = config.get("scrub_interval", 0)
        if type(self.scrub_interval) is not int or self.scrub_interval < 0:
            raise ValueError("invalid scrub_interval")
        self.shared_maps = config.get("shared_maps", False)
        if type(self.verify_every) is not int or self.verify_every < 1 or type(self.shared_maps) is not bool:
            raise ValueError("invalid publication policy")
        self.verify_round = 0
        self.proof = {}
        self.checked = self.cached = self.reused_vectors = 0
        self.upload_epoch = None
        self.mark_revision = None
        self.delete_uncertain = False
        self.gc_seconds = config.get("gc_seconds", 300)
        if type(self.gc_seconds) is not int or self.gc_seconds < 1:
            raise ValueError("invalid gc_seconds")
        self._publishing_uncertain = False
        self.gc_index_kib = config.get("gc_index_kib", 1024 * 1024)
        if type(self.gc_index_kib) is not int or not 8 <= self.gc_index_kib <= 2 ** 32:
            raise ValueError("invalid gc_index_kib")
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
        query = {"key": self.key(name)}
        if self.mark_revision is not None:
            query["revision"] = str(self.mark_revision)
        rows = self.call("kv/range", query).get("kvs", [])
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
            if not renew:
                self.upload_epoch = self.get("upload-epoch")
            self.renew = time.monotonic() + self.ttl / 3
        return ok

    @property
    def unsafe(self):
        return self.delete_uncertain or self._publishing_uncertain

    def fence(self):
        if time.monotonic() >= self.renew and not self.acquire(True):
            raise RuntimeError("leadership expired")
        if self.get("leader") != self.token or self.get("head") != self.head:
            raise RuntimeError("stale leader or version")

    def _pieces(self, record):
        prefix = ("wal/" + record["version"] + "/manifest/"
                  if record.get("private_chunks") else "manifest/")
        for tag in record["chunks"]:
            part = self.get(prefix + tag)
            if not part or digest(part) != tag:
                raise ValueError("missing or damaged manifest chunk")
            yield part

    def _store_vector(self, ids):
        stream = iter(ids)
        tags = []
        while group := list(itertools.islice(stream, 2048)):
            block = bytes.fromhex("".join(group))
            tag = digest(block)
            key = "refs/" + tag
            if not self.put(key, block, [self.compare(key, None)]) and self.get(key) != block:
                raise ValueError("damaged shared reference block")
            tags.append(tag)
        return tags

    def _expand(self, record, marks, destination):
        refs = record["refs"]
        if descriptor_digest(refs) != record["map_sha256"]:
            raise ValueError("damaged file descriptors")
        pages = {} if destination is None else destination
        for name, tags in refs.items():
            count = 0
            if marks is None:
                ids = [] if destination is None else destination.vector(name)
            for tag in tags:
                if not re.fullmatch("[a-f0-9]{64}", tag):
                    raise ValueError("invalid reference block id")
                block = self.get("refs/" + tag)
                if not block or len(block) % 32 or len(block) > 65536 or digest(block) != tag:
                    raise ValueError("missing or damaged reference block")
                items = (block[i:i+32] for i in range(0, len(block), 32))
                if marks is not None:
                    marks.execute("INSERT OR IGNORE INTO live VALUES (?)", (b"R" + bytes.fromhex(tag),))
                    marks.executemany("INSERT OR IGNORE INTO live VALUES (?)", ((v,) for v in items))
                else:
                    ids.extend(v.hex() for v in items)
                count += len(block) // 32
            if destination is None:
                pages[name] = count if marks is not None else ids
        return dict(record, pages=pages)

    def manifest(self, head, marks=None, destination=None):
        record = json.loads(head)
        if "chunks" not in record:
            if "refs" in record:
                return self._expand(record, marks, destination)
            return record if marks is None else stream_meta.compact([head], marks)
        parts = self._pieces(record)
        if record.get("layout") == "refs1":
            full = self._expand(json.loads(b"".join(parts)), marks, destination)
        elif marks is not None or "map_sha256" in record:
            full = stream_meta.compact(parts, marks, restore=marks is None, destination=destination)
        else:
            full = json.loads(b"".join(parts))
        if any(full.get(k) != v for k, v in record.items()
               if k not in ("chunks", "private_chunks")):
            raise ValueError("manifest header mismatch")
        return full

    def pack(self, record):
        parts = stream_meta.encoded(record)
        first = next(parts)
        if len(first) < 131072:
            return first
        chunks = []
        for part in itertools.chain((first,), parts):
            tag = digest(part)
            # Only version-private chunks can be retired with the WAL.
            name = ("wal/" + record["version"] + "/manifest/"
                    if "lineage" in record else "manifest/") + tag
            if not self.put(name, part, [self.compare(name, None)]) and self.get(name) != part:
                raise ValueError("manifest collision")
            chunks.append(tag)
        stub = {k: v for k, v in record.items() if k not in ("pages", "wal", "stream", "refs")}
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
        source = io.BytesIO(wal) if isinstance(wal, bytes) else wal
        signature = hashlib.sha256()
        size = 0
        for part in stream_meta.blocks(source):
            key = f"wal/{version}/{size}"
            if not self.put(key, part, [self.compare(key, None)]):
                raise ValueError("duplicate WAL version")
            signature.update(part)
            size += len(part)
        return {"bytes": size, "sha256": signature.hexdigest()}

    def wal_blocks(self, record):
        if "stream" not in record:
            yield base64.b64decode(record["wal"], validate=True)
            return
        size = record["stream"]["bytes"]
        signature = hashlib.sha256()
        for offset in range(0, size, 65536):
            part = self.get(f"wal/{record['version']}/{offset}")
            if not part or len(part) != min(65536, size - offset):
                raise ValueError("missing or truncated WAL block")
            signature.update(part)
            yield part
        if signature.hexdigest() != record["stream"]["sha256"]:
            raise ValueError("damaged WAL stream")

    def read_wal(self, record):
        return b"".join(self.wal_blocks(record))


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
        if not old.get("gc_root") and (self.gc_interval or "track_from" in old):
            # Never guess an old floor. Wait for an entire new window of verified
            # maps, and install the first new root in the normal publication CAS.
            record["track_from"] = old.get("track_from", seq)
        if seq - floor["seq"] > limit:
            link = "next/" + floor["id"]
            successor = self.get(link)
            step = json.loads(successor or b"{}")
            if (step.get("parent") != floor["id"] or step.get("lineage") != old["lineage"]
                    or step.get("seq") != floor["seq"] + 1
                    or not re.fullmatch("[0-9a-f]{32}", floor["version"])):
                raise ValueError("broken retention chain")
            if ("track_from" in record and step["seq"] >= record["track_from"]
                    and step.get("map_sha256")):
                record["gc_root"] = True
                del record["track_from"]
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
        # A detached reader never renews a stale lease or changes endpoint order
        # for foreground requests. No database or network I/O under the snapshot lock.
        with self.serial:
            if self.unsafe:
                raise RuntimeError("discard uncertain collector")
            view = copy.copy(self)
            view.previous = None
            view.renew = float("inf")
        if not view.head:
            raise ValueError("no committed head")
        view.head, view.mark_revision = view.latest()
        if not view.head:
            raise RuntimeError("collection superseded")
        view.fence()
        with tempfile.TemporaryDirectory(prefix="scale-mark-") as scratch:
            with closing(sqlite3.connect(str(Path(scratch) / "marks.db"))) as marks:
                marks.execute("PRAGMA page_size=4096")
                marks.execute(f"PRAGMA max_page_count={self.gc_index_kib // 4}")
                marks.execute("PRAGMA cache_size=-2048")
                marks.execute("PRAGMA mmap_size=0")
                marks.execute("PRAGMA journal_mode=OFF")
                marks.execute("CREATE TABLE live(tag BLOB PRIMARY KEY) WITHOUT ROWID")

                def mark(head):
                    record = view.manifest(head, marks)
                    log, _ = stream_meta.wal_info(view.wal_blocks(record))
                    if log["files"].keys() != record["pages"].keys():
                        raise ValueError("incomplete page map")
                    if not re.fullmatch("[a-f0-9]{32}", record["version"]):
                        raise ValueError("invalid version")
                    marks.execute("INSERT INTO live VALUES (?)", (bytes.fromhex(record["version"]),))
                    for name, count in record["pages"].items():
                        if count != log["files"][name]["pages"]:
                            raise ValueError("invalid page references")
                    marks.commit()

                for head in view.retained():
                    mark(head)
                versions, pages = marks.execute(
                    "SELECT sum(length(tag)=16),sum(length(tag)=32) FROM live").fetchone()
                links = view.call("kv/range", dict(key=view.key("next/"), range_end=view.key("next0"),
                                                  count_only=True, revision=str(view.mark_revision)))
                view.mark_revision = None
                if int(links.get("count", 0)) != versions - 1:
                    raise ValueError("untracked history links")
                index_bytes = marks.execute("PRAGMA page_count").fetchone()[0] * 4096
                counts = dict(versions=versions, live_pages=pages, pages=0, objects=0,
                              index_bytes=index_bytes)
                return self._sweep(view, marks, counts, dry_run, mark)

    def _sweep(self, view, marks, counts, dry_run, mark):
        batch = []
        counts["caught_up"] = counts["rebased"] = counts["retries"] = 0
        deadline = time.monotonic() + self.gc_seconds

        def catch_up():
            target = self.head
            if target == view.head:
                return
            # Read one consistent MVCC revision even if retention advances
            # during marking. Keep the index and inventory cursor across gaps.
            if time.monotonic() >= deadline:
                raise RuntimeError("collection superseded")
            target, revision = view.latest()
            view.mark_revision = revision
            if not target or self.unsafe or view.get("leader") != view.token:
                raise RuntimeError("collection fenced")
            if view.expired(view.head, target):
                view.head = target
                kept = 0
                for child in view.retained():
                    if time.monotonic() >= deadline:
                        raise RuntimeError("collection superseded")
                    mark(child)
                    kept += 1
                counts["rebased"] += 1
                counts["caught_up"] += kept
            else:
                while view.head != target:
                    if time.monotonic() >= deadline:
                        raise RuntimeError("collection superseded")
                    child = view.next_commit(target)
                    if json.loads(child).get("parent") != digest(view.head):
                        raise RuntimeError("collection superseded")
                    mark(child)
                    view.head = child
                    counts["caught_up"] += 1
            node = json.loads(target)
            links = view.call("kv/range", dict(key=view.key("next/"), range_end=view.key("next0"),
                                              count_only=True, revision=str(revision)))
            if int(links.get("count", 0)) != node["seq"] - node["floor"]["seq"]:
                raise ValueError("untracked history links")
            view.mark_revision = None
            for name, revision in batch.copy():
                tag = (b"R" if name.startswith("refs/") else b"") + bytes.fromhex(name.split("/")[1])
                if marks.execute("SELECT 1 FROM live WHERE tag=?", (tag,)).fetchone():
                    batch.remove((name, revision))
                    counts["pages" if name.startswith("page/") else "objects"] -= 1

        def flush():
            while batch:
                if attempt():
                    return
                if self.head == view.head or time.monotonic() >= deadline:
                    raise RuntimeError("collection fenced")
                counts["retries"] += 1
            catch_up()

        def attempt():
            catch_up()
            if not batch or dry_run:
                batch.clear()
                return True
            checks = [self.compare("leader", view.token), self.compare("head", view.head)]
            checks.extend(dict(key=self.key(name), target="MOD", result="EQUAL", mod_revision=rev)
                          for name, rev in batch)
            deletes = [dict(request_delete_range=dict(key=self.key(name))) for name, _ in batch]
            # Capture the completed upload epoch, then release the mutex BEFORE
            # sending deletes. A racing writer changes the epoch before page reuse.
            with self.serial:
                if self.unsafe:
                    raise RuntimeError("collection superseded")
                if self.head != view.head:
                    return False
                checks.append(self.compare("upload-epoch", self.upload_epoch))
            try:
                ok = view.call("kv/txn", dict(compare=checks, success=deletes)).get("succeeded")
            except Exception:
                self.delete_uncertain = True
                raise
            if ok:
                batch.clear()
            return ok

        for prefix, pattern, counter in (
                ("page", r"page/([a-f0-9]{64})", "pages"),
                ("refs", r"refs/([a-f0-9]{64})", "objects"),
                ("wal", r"wal/([a-f0-9]{32})/(?:[0-9]+|manifest/[a-f0-9]{64})", "objects")):
            for name, revision in view.inventory(prefix):
                catch_up()
                match = re.fullmatch(pattern, name)
                if not match or marks.execute("SELECT 1 FROM live WHERE tag=?",
                                              ((b"R" if prefix == "refs" else b"") + bytes.fromhex(match[1]),)).fetchone():
                    continue
                counts[counter] += 1
                batch.append((name, revision))
                if len(batch) == 48:
                    flush()
        flush()
        if view.get("leader") != view.token:
            raise RuntimeError("collection fenced")
        counts["index_bytes"] = marks.execute("PRAGMA page_count").fetchone()[0] * 4096
        return counts

    def publish(self, db):
        with self.serial:
            if self.unsafe:
                raise RuntimeError("discard uncertain collector")
            self._publish(db)

    def _publish(self, db):
        if self.verify_every == 1:
            subprocess.run([self.engine, "--verify", db], check=True, stdout=subprocess.DEVNULL)
        with (db / "commit.wal").open("rb") as source:
            log, signature = stream_meta.wal_info(stream_meta.blocks(source))
        self.checked = 2 * sum(image["len"] for image in log["files"].values())
        self.cached = self.reused_vectors = 0
        if self.verify_every > 1:
            previous = self.previous
            trusted = {}
            if previous and self.verify_round % self.verify_every:
                for name, image in log["files"].items():
                    if previous["stamps"].get(name, (None,))[-1] == image["page_stamp"]:
                        for side in ("live/", "redo/"):
                            if side + name in self.proof:
                                trusted[side + name] = self.proof[side + name]
            self.proof = {}
            receipt = json.loads(subprocess.check_output([self.engine, "--verify-publication", db],
                                                        input=json.dumps(trusted).encode()))
            if receipt["generation"] != log["generation"]:
                raise ValueError("generation changed during verification")
            self.checked, self.cached = receipt["checked"], receipt["skipped"]
            self.verify_round += 1
        self.uploaded = self.hashed = self.skipped = 0
        if self.previous and self.previous["signature"] == signature:
            self.fence()
            return
        # Even a delayed deletion from an earlier sweep must fail its CAS
        # before we rely on the presence of a staged or previously orphaned page.
        epoch = uuid.uuid4().hex.encode()
        if not self.put("upload-epoch", epoch, [self.compare("leader", self.token),
                                                self.compare("head", self.head)]):
            raise RuntimeError("publication fenced")
        self.upload_epoch = epoch
        redo = db / log["generation"].replace(".generation-", ".redo-")
        previous = self.previous
        pages = PageMap()
        refs = {}
        stamps = {}
        pending = {}
        for name in sorted(log["files"]):
            file = redo / name
            stamp = stamps[name] = identity(file, log["files"][name])
            if (previous and stamp[1] and previous["stamps"].get(name) == stamp
                    and ((self.shared_maps and name in previous["refs"]) or previous["pages"].get(name) is not None)):
                if self.shared_maps and name in previous["refs"]:
                    refs[name] = previous["refs"][name]
                    self.reused_vectors += 1
                elif self.shared_maps:
                    # Convert unchanged legacy vectors once on format upgrade.
                    refs[name] = self._store_vector(previous["pages"][name])
                else:
                    pages.vector(name).extend(previous["pages"][name])
                self.skipped += log["files"][name]["pages"]
                continue
            ids = pages.vector(name)
            if self.shared_maps:
                refs[name] = []
                group = []
            with file.open("rb") as f:
                while block := f.read(4096):
                    key = digest(block)
                    self.hashed += 1
                    known = (previous and previous["pages"].locate(key)) or pages.locate(key)
                    ids.extend((key,))
                    if self.shared_maps:
                        group.append(key)
                        if len(group) == 2048:
                            refs[name].extend(self._store_vector(group))
                            group.clear()
                    if known:
                        continue
                    if self.renew and time.monotonic() >= self.renew and not self.acquire(True):
                        raise RuntimeError("publication fenced")
                    pending["page/" + key] = block
                    if len(pending) == 64:
                        self.upload_batch(pending)
            if self.shared_maps and group:
                refs[name].extend(self._store_vector(group))
            if stamp != identity(file, log["files"][name]):
                raise ValueError("redo changed during publication")
        self.upload_batch(pending)
        self.map_bytes = pages.finish()
        parent = digest(self.head) if self.head else None
        version = uuid.uuid4().hex
        record = dict(version=version, parent=parent, pages=pages)
        writes = []
        self.advance_history(record, writes)
        if self.shared_maps:
            # Changed vectors were emitted directly while hashing the redo image.
            del record["pages"]
            record.update(layout="refs1", refs=refs, map_sha256=descriptor_digest(refs))
        elif record.get("gc_root") or "track_from" in record:
            record["map_sha256"] = map_digest(pages)
        with (db / "commit.wal").open("rb") as source:
            record["stream"] = self.upload_wal(version, source)
        if record["stream"]["sha256"] != signature:
            raise ValueError("WAL changed during upload")
        head = self.pack(record)
        if len(head) > 400000:
            raise ValueError("experimental cluster manifest limit")
        conditions = [self.compare("leader", self.token), self.compare("head", self.head),
                      self.compare("upload-epoch", epoch)]
        writes.append({"request_put": {"key": self.key("head"), "value": enc(head)}})
        if not parent and record.get("gc_root"):
            writes.append(dict(request_put=dict(key=self.key("gc-floor"), value=enc(head))))
        if parent:
            link = "next/" + parent
            conditions.append(self.compare(link, None))
            writes.append({"request_put": {"key": self.key(link), "value": enc(head)}})
        self._publishing_uncertain = True
        try:
            committed = self.call("kv/txn", {"compare": conditions, "success": writes}).get("succeeded")
        except (OSError, http.client.HTTPException, json.JSONDecodeError):
            # Never retry publication. The random version identifies this exact attempt.
            if self.get("head") != head or self.get("leader") != self.token:
                raise
            committed = True
        self._publishing_uncertain = False
        if not committed:
            raise RuntimeError("publication fenced")
        self.head = head
        if self.verify_every > 1:
            self.proof = receipt["stamps"]
        self.previous = dict(pages=pages, refs=record.get("refs", {}), generation=log["generation"],
                             signature=signature, stamps=stamps)

    def restore(self, db, head, prior=None):
        pages = PageMap()
        self.proof = {}
        record = self.manifest(head, destination=pages)
        if record["pages"] is not pages:
            for name, ids in record["pages"].items():
                pages.vector(name).extend(ids)
            record["pages"] = pages
        self.map_bytes = pages.finish()
        self.fetched = self.reused = self.linked = 0
        old = None
        if prior and self.previous:
            old_log = self.previous
            src = prior / old_log["generation"].replace(".generation-", ".redo-")
            old = self.previous["pages"]
        db.mkdir(parents=True, exist_ok=True)
        pending_wal = db / ".receiving-wal"
        with pending_wal.open("xb") as out:
            def receive():
                for part in self.wal_blocks(record):
                    out.write(part)
                    yield part
            log, signature = stream_meta.wal_info(receive())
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
                stream = iter(ids)
                while group := list(itertools.islice(stream, 64)):
                    locations = {key: old.locate(key) if old is not None else None for key in group}
                    batch = self.download_batch([k for k, pos in locations.items() if pos is None])
                    for key in group:
                        page = batch.get(key)
                        if locations[key] is not None:
                            filename, offset = locations[key]
                            try:
                                with (src / filename).open("rb") as inp:
                                    inp.seek(offset)
                                    page = inp.read(4096)
                            except OSError:
                                pass
                            if page and digest(page) == key:
                                self.reused += 1
                            else:
                                page = self.get("page/" + key)
                                self.fetched += 1
                        if not page or digest(page) != key:
                            raise ValueError("missing or corrupt replica page")
                        out.write(page)
        stamps = {name: identity(redo / name, image) for name, image in log["files"].items()}
        pending_wal.replace(db / "commit.wal")
        for mode in ("--recover", "--verify"):
            subprocess.run([self.engine, mode, db], check=True, stdout=subprocess.DEVNULL)
        self.head = head
        self.previous = dict(pages=pages, refs=record.get("refs", {}), generation=log["generation"],
                             signature=signature, stamps=stamps)
