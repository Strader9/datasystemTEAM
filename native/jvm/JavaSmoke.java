package scale;

import com.google.gson.JsonObject;
import java.nio.file.Files;
import java.nio.file.Paths;
import java.nio.charset.StandardCharsets;

public class JavaSmoke {
    public static void main(String[] args) throws Exception {
        ScaleDatabase db = new ScaleDatabase(args[0], args[1]);
        db.execute("CREATE TABLE t(id INT PRIMARY KEY, label TEXT)");
        if (!db.capabilities(true).getAsJsonObject("filesystem").get("exclusive_lock").getAsBoolean())
            throw new AssertionError("directory lock");
        for (int i=0; i<4; ++i)
            db.request("INSERT INTO t VALUES(?,?)", 9007199254740993L+i, "手机🌐'; ? " + i);
        try {
            db.batch("DELETE FROM t WHERE id=9007199254740993; INSERT INTO t VALUES(9007199254740994,'duplicate')");
            throw new AssertionError("duplicate should fail");
        } catch (IllegalStateException expected) { }
        JsonObject page=db.page("SELECT id,label FROM t WHERE id>? ORDER BY id",null,1,1024,0);
        if (page.get("total").getAsInt()!=4 ||
            page.getAsJsonArray("rows").get(0).getAsJsonArray().get(0).getAsLong()!=9007199254740993L)
            throw new AssertionError(page);
        Files.write(Paths.get(args[2]),page.get("cursor").getAsString().getBytes(StandardCharsets.UTF_8));
        System.out.println("Java: transaction rollback and first page OK");
    }
}
