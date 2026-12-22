package scale;

import com.google.gson.*;
import com.sun.jna.Library;
import com.sun.jna.Native;
import com.sun.jna.Pointer;
import java.nio.charset.StandardCharsets;
import java.util.Objects;

/** Synchronous UTF-8 binding. Use a background executor on mobile. */
public final class ScaleDatabase {
    public interface Api extends Library {
        Pointer scale_sql(byte[] directory, byte[] sql);
        Pointer scale_batch(byte[] directory, byte[] sql);
        Pointer scale_request(byte[] directory, byte[] json);
        Pointer scale_capabilities(byte[] directory, byte probe);
        void scale_free(Pointer result);
    }
    private final Api api;
    private final byte[] directory;
    private static byte[] utf8(String value) {
        return (checked(value) + "\0").getBytes(StandardCharsets.UTF_8);
    }

    public ScaleDatabase(String library, String directory) {
        this.directory = utf8(directory);
        api = Native.load(checked(library), Api.class);
    }
    private static String checked(String text) {
        if (Objects.requireNonNull(text).isEmpty() || text.indexOf('\0') >= 0)
            throw new IllegalArgumentException("empty or NUL-containing input");
        return text;
    }
    private JsonObject result(Pointer p) {
        if (p == null) throw new IllegalStateException("empty Scale response");
        String raw;
        try { raw = p.getString(0, "UTF-8"); }
        finally { api.scale_free(p); }
        JsonObject reply = JsonParser.parseString(raw).getAsJsonObject();
        if (!reply.get("ok").getAsBoolean())
            throw new IllegalStateException(reply.get("error").getAsString());
        return reply.getAsJsonObject("result");
    }
    public JsonObject capabilities(boolean probe) {
        return result(api.scale_capabilities(directory, (byte)(probe ? 1 : 0)));
    }
    public JsonObject execute(String sql) { return result(api.scale_sql(directory, utf8(sql))); }
    public JsonObject batch(String sql) { return result(api.scale_batch(directory, utf8(sql))); }
    public JsonObject request(String sql, Object... params) {
        return submit(sql, params, null, null, null, false);
    }
    public JsonObject page(String sql, String cursor, int limit, int rowBytes, Object... params) {
        return submit(sql, params, cursor, limit, rowBytes, true);
    }
    private JsonObject submit(String sql, Object[] params, String cursor,
                              Integer limit, Integer bytes, boolean compact) {
        JsonObject q = new JsonObject();
        q.addProperty("sql", checked(sql));
        JsonArray values = new JsonArray();
        for (Object p : params) {
            if (p instanceof String) values.add((String)p);
            else if (p instanceof Long || p instanceof Integer || p instanceof Short || p instanceof Byte)
                values.add((Number)p);
            else throw new IllegalArgumentException("expected integer or string");
        }
        q.add("params", values);
        if (cursor != null) q.addProperty("cursor", cursor);
        if (limit != null) q.addProperty("limit", limit);
        if (bytes != null) q.addProperty("row_bytes", bytes);
        q.addProperty("compact", compact);
        return result(api.scale_request(directory, utf8(q.toString())));
    }
}
