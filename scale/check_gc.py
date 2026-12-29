"""Exercise interrupted mark/sweep in a disposable etcd namespace."""
from concurrent.futures import ThreadPoolExecutor
import json
import os
import subprocess
import threading
from cluster import Cluster, digest


def exercise(engine, root, config):
    cfg = dict(config, name="sweep", history_limit=2, ttl=30)
    leader = Cluster(cfg, engine)
    assert leader.acquire()
    db = root / "sweep"

    def sql(path, text):
        return subprocess.check_output([engine, path], input=text.encode(), timeout=30)

    sql(db, "CREATE TABLE journal(id INT);")
    for i in range(5):
        sql(db, f"INSERT INTO journal VALUES({i});")
        leader.publish(db)
    heads = list(leader.retained())
    assert len(heads) == 3
    # Interrupt a publication after uploading the private WAL and new pages.
    sql(db, "INSERT INTO journal VALUES(99);")
    pack = leader.pack

    def interrupt(record):
        raise InterruptedError("staged but not published")

    leader.pack = interrupt
    try:
        leader.publish(db)
    except InterruptedError:
        pass
    else:
        raise AssertionError("missing upload fault")
    leader.pack = pack
    for start in range(0, 576, 48):
        pending = {}
        for i in range(start, start + 48):
            data = f"garbage-{i}".encode()
            pending["page/" + digest(data)] = data
        leader.upload_batch(pending)
    orphan = "wal/" + "f" * 32 + "/manifest/" + "a" * 64
    assert leader.put(orphan, b"orphan", [])
    preview = leader.collect()
    assert preview["pages"] >= 576 and preview["objects"] == 2
    assert leader.get(orphan)
    # Lose an acknowledgement after the first batch. Only a fresh leader can resume.
    call = leader.call

    def lose_ack(route, body):
        response = call(route, body)
        if any("request_delete_range" in op for op in body.get("success", [])):
            raise ConnectionResetError("lost delete response")
        return response

    leader.call = lose_ack
    try:
        leader.collect(dry_run=False)
    except ConnectionResetError:
        assert leader.unsafe
    else:
        raise AssertionError("missing cleanup fault")
    leader.call = call
    try:
        leader.publish(db)
    except RuntimeError as error:
        assert "uncertain" in str(error)
    else:
        raise AssertionError("uncertain collector published")

    def takeover(previous, options=cfg):
        node = Cluster(options, engine)
        node.head = node.get("head")
        assert node.head == previous.head
        # Expire only this test's leader key without waiting for its TTL.
        reply = call("kv/txn", dict(compare=[node.compare("leader", previous.token)],
                     success=[dict(request_delete_range=dict(key=node.key("leader")))]))
        assert reply["succeeded"] and node.acquire(expected=node.head)
        return node

    second = takeover(leader)
    remaining = second.collect()
    assert remaining["pages"] == preview["pages"] - 48
    next_leader = []
    original = second.call

    def race(route, body):
        if any("request_delete_range" in op for op in body.get("success", [])):
            next_leader.append(takeover(second))
        return original(route, body)

    second.call = race
    try:
        second.collect(dry_run=False)
    except RuntimeError as error:
        assert "fenced" in str(error)
    else:
        raise AssertionError("former leader swept after takeover")
    active, = next_leader
    assert active.collect(dry_run=False) == remaining
    assert active.get(orphan) is None
    assert active.collect()["pages"] == 0
    for n, head in enumerate(heads, 3):
        target = root / f"retained-{n}"
        Cluster(cfg, engine).restore(target, head)
        assert sql(target, "SELECT id FROM journal ORDER BY id;").splitlines() == [
            b"id", *(str(i).encode() for i in range(n))]
    # Stage unreferenced pages that the next publication will reuse. Pause
    # after the inventory has queued them, before any delete is sent.
    pack = active.pack
    active.pack = interrupt
    try:
        active.publish(db)
    except InterruptedError:
        pass
    finally:
        active.pack = pack
    assert 0 < active.collect()["pages"] < 48
    entered, resume, started = threading.Event(), threading.Event(), threading.Event()
    inventory = active.inventory

    def paused(prefix):
        yield from inventory(prefix)
        if prefix == "page":
            entered.set()
            assert resume.wait(10)

    def publish():
        started.set()
        active.publish(db)

    active.inventory = paused
    with ThreadPoolExecutor(max_workers=2) as pool:
        sweeping = pool.submit(active.collect, dry_run=False)
        assert entered.wait(10)
        writing = pool.submit(publish)
        assert started.wait(10)
        writing.result(timeout=8)
        resume.set()
        outcome = sweeping.result(timeout=30)
        assert outcome["caught_up"] == 1 and outcome["pages"] == 0
    active.inventory = inventory
    active.collect(dry_run=False)
    latest = root / "concurrent"
    Cluster(cfg, engine).restore(latest, active.head)
    assert sql(latest, "SELECT id FROM journal ORDER BY id;").splitlines()[-1] == b"99"
    # Force a delayed delete to arrive after the next writer has reused an
    # orphan page but before the new head exists. Head comparison alone fails here.
    sql(db, "INSERT INTO journal VALUES(1000);")
    active.pack = interrupt
    try:
        active.publish(db)
    except InterruptedError:
        pass
    active.pack = pack
    assert active.collect()["pages"] > 0
    deleting, staged, release_delete, release_write = [threading.Event() for _ in range(4)]
    transport = active.call

    def delay_delete(route, body):
        if any("request_delete_range" in op for op in body.get("success", [])):
            deleting.set()
            assert release_delete.wait(15)
        return transport(route, body)

    def delay_head(record):
        staged.set()
        assert release_write.wait(15)
        return pack(record)

    active.call, active.pack = delay_delete, delay_head
    with ThreadPoolExecutor(max_workers=2) as pool:
        pending = pool.submit(active.collect, dry_run=False)
        assert deleting.wait(10)
        writer = pool.submit(active.publish, db)
        try:
            assert staged.wait(8)
            release_delete.set()
            try:
                pending.result(timeout=8)
            except RuntimeError as error:
                assert "fenced" in str(error)
            else:
                raise AssertionError("late delete passed upload fence")
        finally:
            release_delete.set()
            release_write.set()
        writer.result(timeout=10)
    active.call, active.pack = transport, pack
    cold = root / "post-race"
    Cluster(cfg, engine).restore(cold, active.head)
    assert sql(cold, "SELECT id FROM journal ORDER BY id;").splitlines()[-1] == b"1000"

    # Backlog larger than the old 16-link limit.
    long_cfg = dict(cfg, name="catchup", history_limit=32, ttl=60)
    busy = Cluster(long_cfg, engine)
    assert busy.acquire()
    busy.publish(db)
    inventory = busy.inventory

    def backlog(prefix):
        if prefix == "page":
            for i in range(24):
                sql(db, f"INSERT INTO journal VALUES({2000+i});")
                busy.publish(db)
        yield from inventory(prefix)

    busy.inventory = backlog
    assert busy.collect(dry_run=False)["caught_up"] == 24
    rolled = root / "caught-up"
    Cluster(long_cfg, engine).restore(rolled, busy.head)
    assert sql(rolled, "SELECT id FROM journal ORDER BY id;").splitlines()[-1] == b"2023"
    print("delayed delete fenced during upload, 24 successors verified", flush=True)
    # Roll the entire retention window between a sweep's compare and delete.
    # Neither the page inventory nor the disk mark set should be restarted.
    short_cfg = dict(cfg, name="rolling", ttl=60)
    rolling = Cluster(short_cfg, engine)
    assert rolling.acquire()
    feed = root / "feed"
    sql(feed, "CREATE TABLE feed(id INT); INSERT INTO feed VALUES(0);")
    rolling.publish(feed)
    garbage = "page/" + digest(b"lost")
    assert rolling.put(garbage, b"lost", [])
    send = rolling.call
    scans = []
    pending_race = [True]

    def race_commit(route, body):
        if body.get("key") == rolling.key("page/"):
            scans.append(1)
        if pending_race and any(op.get("request_delete_range", {}).get("key") == rolling.key(garbage)
                                for op in body.get("success", [])):
            pending_race.pop()
            for i in range(1, 7):
                sql(feed, f"INSERT INTO feed VALUES({i});")
                rolling.publish(feed)
        return send(route, body)

    rolling.call = race_commit
    stats = rolling.collect(dry_run=False)
    assert stats["rebased"] == stats["retries"] == len(scans) == 1, stats
    assert rolling.get(garbage) is None
    for i, head in enumerate(rolling.retained(), 5):
        path = root / f"roll-{i}"
        Cluster(short_cfg, engine).restore(path, head)
        assert len(sql(path, "SELECT id FROM feed;").splitlines()) == i + 1
    print("retention rollover continued in one sweep", stats, flush=True)
    assert active.put("gc-floor", b"broken", [])
    try:
        active.collect(dry_run=False)
    except ValueError:
        pass
    else:
        raise AssertionError("collected with corrupt root")
    vectors = dict(cfg, name="vectors", history_limit=1, shared_maps=True, verify_every=3, ttl=90)
    node = Cluster(vectors, engine)
    assert node.acquire()
    source = root / "vectors"
    sql(source, "CREATE TABLE feed(id INT);")
    for i in range(24):
        sql(source, f"INSERT INTO feed VALUES({i});")
        node.publish(source)
        if i % 3 == 0:
            assert node.cached == 0 and node.checked > 0
        if i % 5 == 4:
            node.collect(dry_run=False)
    saved = node.head
    live = source / node.previous["generation"]
    victim = next(f for f in live.iterdir() if f.is_file() and f.stat().st_size)
    stat = victim.stat()
    data = victim.read_bytes()
    victim.write_bytes(bytes([data[0] ^ 1]) + data[1:])
    os.utime(victim, ns=(stat.st_atime_ns, stat.st_mtime_ns))
    try:
        node.publish(source)
    except subprocess.CalledProcessError:
        assert node.get("head") == saved
    else:
        raise AssertionError("scheduled scrub missed silent damage")
    subprocess.check_call([engine, "--recover", source], stdout=subprocess.DEVNULL)
    node.publish(source)
    orphan = "refs/" + digest(b"x" * 32)
    assert node.put(orphan, b"x" * 32, [])
    node.collect(dry_run=False)
    assert node.get(orphan) is None
    for i, head in enumerate(node.retained()):
        path = root / f"vector-{i}"
        Cluster(vectors, engine).restore(path, head)
        assert sql(path, "SELECT id FROM feed;").decode().splitlines() == ["id", *map(str, range(23 + i))]
    tag = next(t for tags in json.loads(saved)["refs"].values() for t in tags)
    assert node.put("refs/" + tag, b"bad", [])
    assert node.put(orphan, b"x" * 32, [])
    for operation in (lambda: node.collect(dry_run=False),
                      lambda: Cluster(vectors, engine).restore(root / "invalid", saved)):
        try:
            operation()
        except ValueError as error:
            assert "reference block" in str(error)
        else:
            raise AssertionError("accepted damaged reference block")
    assert node.get(orphan) is not None
    print("periodic scrub, shared map rollover and corruption refusal OK", flush=True)
    # Reproduce an older bounded history with no gc-floor or map fingerprints.
    legacy = Cluster(dict(cfg, name="upgrade"), engine)
    assert legacy.acquire()
    old_pack = legacy.pack

    def legacy_pack(record):
        record.pop("gc_root", None)
        record.pop("map_sha256", None)
        return old_pack(record)

    legacy.pack = legacy_pack
    for i in range(3):
        sql(db, f"INSERT INTO journal VALUES({100+i});")
        legacy.publish(db)
    assert not legacy.get("gc-floor")
    legacy.pack = old_pack
    legacy.gc_interval = 1
    for i in range(3):
        sql(db, f"INSERT INTO journal VALUES({3000+i});")
        legacy.publish(db)
        if i < 2:
            assert not legacy.get("gc-floor")
            assert not json.loads(legacy.head).get("gc_root")
        if i == 0:
            # Restart after one upgrade publication. Resume from the committed head.
            legacy = takeover(legacy, dict(cfg, name="upgrade", gc_interval=1))
    assert legacy.get("gc-floor")
    assert legacy.collect(dry_run=False)["versions"] == 3
    for i, retained in enumerate(legacy.retained()):
        path = root / f"upgrade-{i}"
        Cluster(dict(cfg, name="upgrade"), engine).restore(path, retained)
        assert sql(path, "SELECT id FROM journal ORDER BY id;").splitlines()[-1] == str(3000+i).encode()
    assert legacy.put("next/" + "0" * 64, b"unknown", [])
    try:
        legacy.collect(dry_run=False)
    except ValueError as error:
        assert "untracked" in str(error)
    else:
        raise AssertionError("ignored extra history link")
    print("legacy retention rollover, restart and unknown-link refusal OK", flush=True)
    print("collection interrupted, fenced and resumed", preview, flush=True)
