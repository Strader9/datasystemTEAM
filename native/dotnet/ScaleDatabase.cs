using System;
using System.Runtime.InteropServices;
using System.Text.Json;

namespace DataSystem.Scale;

public sealed class Database
{
    private const string Lib = "datasystem_team";
    private readonly string directory;
    public Database(string path) => directory = Check(path);

    [DllImport(Lib, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    private static extern IntPtr scale_sql([MarshalAs(UnmanagedType.LPUTF8Str)] string dir,
                                           [MarshalAs(UnmanagedType.LPUTF8Str)] string sql);
    [DllImport(Lib, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    private static extern IntPtr scale_batch([MarshalAs(UnmanagedType.LPUTF8Str)] string dir,
                                             [MarshalAs(UnmanagedType.LPUTF8Str)] string sql);
    [DllImport(Lib, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    private static extern IntPtr scale_request([MarshalAs(UnmanagedType.LPUTF8Str)] string dir,
                                               [MarshalAs(UnmanagedType.LPUTF8Str)] string request);
    [DllImport(Lib, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    private static extern IntPtr scale_capabilities([MarshalAs(UnmanagedType.LPUTF8Str)] string dir, byte probe);
    [DllImport(Lib, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    private static extern void scale_free(IntPtr ptr);

    private static string Check(string value)
    {
        if (string.IsNullOrEmpty(value) || value.Contains('\0'))
            throw new ArgumentException("Empty or NUL-containing input");
        return value;
    }

    private static JsonElement Read(IntPtr ptr)
    {
        if (ptr == IntPtr.Zero) throw new InvalidOperationException("Empty native response");
        string raw;
        try { raw = Marshal.PtrToStringUTF8(ptr)!; }
        finally { scale_free(ptr); }
        using var doc = JsonDocument.Parse(raw);
        var root = doc.RootElement;
        if (!root.GetProperty("ok").GetBoolean())
            throw new InvalidOperationException(root.GetProperty("error").GetString());
        return root.GetProperty("result").Clone();
    }

    public JsonElement Execute(string sql) => Read(scale_sql(directory, Check(sql)));
    public JsonElement Batch(string sql) => Read(scale_batch(directory, Check(sql)));
    public JsonElement Capabilities(bool probe = false) => Read(scale_capabilities(directory, (byte)(probe ? 1 : 0)));
    public JsonElement Request(string sql, params object[] values) => Submit(sql, values, null, null, null);
    public JsonElement Page(string sql, object[] values, string? cursor = null, int limit = 64, int rowBytes = 262144)
        => Submit(sql, values, cursor, limit, rowBytes);

    private JsonElement Submit(string sql, object[] values, string? cursor, int? limit, int? rowBytes)
    {
        foreach (object value in values)
            if (value is not (string or long or int or short or byte))
                throw new ArgumentException("Expected integer or string");
        var payload = new { sql = Check(sql), @params = values, cursor, limit,
                            row_bytes = rowBytes, compact = limit.HasValue };
        return Read(scale_request(directory, JsonSerializer.Serialize(payload)));
    }
}
