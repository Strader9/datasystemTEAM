"""Small ctypes binding. No external Python dependencies."""
import ctypes as c
import json
from pathlib import Path


class ScaleError(RuntimeError):
    pass


class Database:
    def __init__(self, library, directory):
        self._lib = c.CDLL(str(Path(library).resolve()))
        self._directory = str(Path(directory).resolve()).encode("utf-8")
        self._lib.scale_free.argtypes = [c.c_void_p]
        self._lib.scale_free.restype = None
        for fn in (self._lib.scale_sql, self._lib.scale_request, self._lib.scale_batch):
            fn.argtypes = [c.c_char_p, c.c_char_p]
            fn.restype = c.c_void_p

    def _invoke(self, fn, text):
        if "\0" in text:
            raise ValueError("NUL in SQL text")
        ptr = fn(self._directory, text.encode("utf-8"))
        return self._decode(ptr)

    def _decode(self, ptr):
        if not ptr:
            raise ScaleError("empty native response")
        try:
            reply = json.loads(c.string_at(ptr))
        finally:
            self._lib.scale_free(ptr)
        if not reply["ok"]:
            raise ScaleError(reply["error"])
        return reply["result"]

    def execute(self, sql):
        return self._invoke(self._lib.scale_sql, sql)

    def batch(self, sql):
        return self._invoke(self._lib.scale_batch, sql)

    def request(self, sql, params=(), *, offset=0, limit=None, row_bytes=None, generation=None,
                cursor=None, compact=False):
        payload = dict(sql=sql, params=list(params), offset=offset,
                       limit=limit, row_bytes=row_bytes, generation=generation, cursor=cursor, compact=compact)
        return self._invoke(self._lib.scale_request,
                            json.dumps(payload, allow_nan=False, ensure_ascii=False))

    def capabilities(self, probe=False):
        fn = self._lib.scale_capabilities
        fn.argtypes = [c.c_char_p, c.c_uint8]
        fn.restype = c.c_void_p
        return self._decode(fn(self._directory, int(bool(probe))))

    def pages(self, sql, params=(), *, checkpoint=None, **options):
        """Yield (page, next checkpoint). Persist after consuming each page."""
        options.setdefault("limit", 64)
        if options["limit"] is None:
            raise ValueError("expected page size")
        params = list(params)
        position = checkpoint or {}
        while True:
            if "cursor" in position:
                position = {"cursor": position["cursor"]}
            page = self.request(sql, params, **options, **position)
            if "next_offset" not in page:
                raise ScaleError("expected SELECT")
            pos = page["next_offset"]
            position = None if pos is None else dict(offset=pos, generation=page["generation"], cursor=page["cursor"])
            yield page, position
            if position is None:
                break
