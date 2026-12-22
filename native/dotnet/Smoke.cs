using System;
using System.IO;
using System.Runtime.InteropServices;
using DataSystem.Scale;

var handle = NativeLibrary.Load(Path.GetFullPath(args[0]));
NativeLibrary.SetDllImportResolver(typeof(Database).Assembly,
    (name, _, _) => name == "datasystem_team" ? handle : IntPtr.Zero);
var db = new Database(args[1]);
const string sql = "SELECT id,label FROM t WHERE id>? ORDER BY id";
string cursor = File.ReadAllText(args[2]);
var page = db.Page(sql, new object[] { 0 }, cursor);
var rows = page.GetProperty("rows");
if (rows.GetArrayLength() != 2 || rows[0][0].GetInt64()!=9007199254740995L ||
    rows[1][1].GetString()!="手机🌐'; ? 3" || page.GetProperty("cursor").GetString()!=null)
    throw new Exception(page.ToString());
db.Request("UPDATE t SET label=? WHERE id=?", "后台恢复", 9007199254740995L);
try
{
    db.Page(sql,new object[] { 0 },cursor);
    throw new Exception("Accepted stale cursor");
}
catch (InvalidOperationException error) when (error.Message.Contains("40001")) { }
Console.WriteLine("C#: Kotlin cursor, int64, stale read and " + db.Capabilities().GetProperty("arch") + " OK");
