"""Exercise interrupted mark/sweep in a disposable etcd namespace."""
from concurrent.futures import ThreadPoolExecutor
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

    def takeover(previous):
        node = Cluster(cfg, engine)
        node.head = previous.head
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
    # Pause a sweep after marking. A competing publisher must wait until it finishes.
    entered, resume, started = threading.Event(), threading.Event(), threading.Event()
    inventory = active.inventory

    def paused(prefix):
        entered.set()
        assert resume.wait(10)
        yield from inventory(prefix)

    def publish():
        started.set()
        active.publish(db)

    active.inventory = paused
    with ThreadPoolExecutor(max_workers=2) as pool:
        sweeping = pool.submit(active.collect, dry_run=False)
        assert entered.wait(10)
        writing = pool.submit(publish)
        assert started.wait(10) and active.serial.locked() and not writing.done()
        resume.set()
        sweeping.result(timeout=30)
        writing.result(timeout=30)
    active.inventory = inventory
    active.collect(dry_run=False)
    latest = root / "concurrent"
    Cluster(cfg, engine).restore(latest, active.head)
    assert sql(latest, "SELECT id FROM journal ORDER BY id;").splitlines()[-1] == b"99"
    assert active.put("gc-floor", b"broken", [])
    try:
        active.collect(dry_run=False)
    except ValueError:
        pass
    else:
        raise AssertionError("collected with corrupt root")
    print("collection interrupted, fenced and resumed", preview, flush=True)
