"""Readers for Scale's compact DSW2 and replication metadata, not general JSON."""
import hashlib
import json
import re
import zlib
from page_map import record_tokens


def blocks(file):
    while part := file.read(65536):
        yield part


def encoded(record):
    pending = bytearray()
    for token in record_tokens(record):
        pending.extend(token.encode())
        while len(pending) >= 131072:
            yield bytes(pending[:131072])
            del pending[:131072]
    if pending:
        yield bytes(pending)


def compact(parts, marks=None, *, restore=False, destination=None):
    # Only the flat page vectors can grow with the length of a single file.
    # Replace them with counts before decoding the remaining per-file metadata.
    meta = bytearray()
    active = False
    count = 0
    tail = b""
    previous = None
    vectors = {} if destination is None else destination
    manifest = marks is not None or restore
    checksum = hashlib.sha256(b"{")
    fingerprints = []
    for part in parts:
        start = 0
        while start < len(part):
            if not active:
                pos = part.find(b"[", start)
                if pos < 0:
                    meta.extend(part[start:])
                    break
                meta.extend(part[start:pos])
                key = re.search(rb'"([A-Za-z0-9_.-]+)":$', meta[-1024:])
                if not key or (not manifest and key[1] != b"pages"):
                    raise ValueError("unexpected metadata vector")
                if manifest:
                    if previous is not None:
                        if key[1] <= previous:
                            raise ValueError("unordered page map")
                        checksum.update(b", ")
                    previous = key[1]
                    if destination is not None:
                        destination.vector(previous.decode())
                    else:
                        vectors[previous.decode()] = [] if restore else 0
                    checksum.update(b'"' + previous + b'": [')
                if not manifest:
                    fingerprint = hashlib.sha256()
                start, count, active = pos + 1, 0, True
            end = part.find(b"]", start)
            chunk = tail + part[start:end if end >= 0 else None]
            if not manifest:
                # Decode complete runs in C. Keep only the unfinished decimal
                # across reads, even for many millions of checksums.
                if end < 0:
                    chunk, separator, tail = chunk.rpartition(b",")
                    if len(tail) > 10:
                        raise ValueError("oversize page checksum")
                    if not separator:
                        break
                else:
                    tail = b""
                if chunk:
                    if chunk.translate(None, b"0123456789,"):
                        raise ValueError("invalid page checksum")
                    numbers = json.loads(b"[" + chunk + b"]")
                    if max(numbers) > 0xffffffff:
                        raise ValueError("invalid page checksum")
                    if count:
                        fingerprint.update(b",")
                    fingerprint.update(chunk)
                    count += len(numbers)
                    del numbers
                elif count or end < 0:
                    raise ValueError("empty page checksum")
                if end < 0:
                    break
                fingerprints.append(fingerprint.digest())
                meta.extend(str(count).encode())
                active, start = False, end + 1
                continue
            values = chunk.split(b",")
            tail = values.pop() if end < 0 else b""
            if len(tail) > 66:
                raise ValueError("oversize metadata element")
            if end >= 0 and not count and values == [b""]:
                values = []
            if values:
                if any(not re.fullmatch(rb'"[0-9a-f]{64}"', v) for v in values):
                    raise ValueError("invalid page digest")
                checksum.update((b", " if count else b"") + b", ".join(values))
                if restore:
                    vectors[previous.decode()].extend(v[1:-1].decode() for v in values)
                else:
                    marks.executemany("INSERT OR IGNORE INTO live VALUES (?)",
                                      ((bytes.fromhex(v[1:-1].decode()),) for v in values))

            count += len(values)
            if end < 0:
                break
            checksum.update(b"]")
            if not restore:
                vectors[previous.decode()] = count
            meta.extend(str(count).encode())
            active, start = False, end + 1
    if active:
        raise ValueError("truncated page vector")
    record = json.loads(meta)
    if manifest:
        checksum.update(b"}")
        if record["pages"].keys() != vectors.keys():
            raise ValueError("invalid manifest vectors")
        record["pages"] = vectors
        if checksum.hexdigest() != record["map_sha256"]:
            raise ValueError("damaged page map")
    else:
        for image, stamp in zip(record["files"].values(), fingerprints, strict=True):
            image["page_stamp"] = stamp
    return record


def wal_info(parts):
    signature = hashlib.sha256()
    header = bytearray()
    crc = 0

    def payload():
        nonlocal crc
        for part in parts:
            signature.update(part)
            take = 8 - len(header)
            header.extend(part[:take])
            data = part[take:]
            crc = zlib.crc32(data, crc)
            yield data

    log = compact(payload())
    if header[:4] != b"DSW2" or len(header) != 8 or int.from_bytes(header[4:], "little") != crc:
        raise ValueError("invalid WAL envelope")
    for image in log["files"].values():
        if image["pages"] != (image["len"] + 4095) // 4096:
            raise ValueError("inconsistent WAL page count")
    return log, signature.hexdigest()
