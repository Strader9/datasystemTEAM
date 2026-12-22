package scale
import java.io.File

fun main(args: Array<String>) {
    val db = ScaleDatabase(args[0], args[1])
    val sql = "SELECT id,label FROM t WHERE id>? ORDER BY id"
    val file = File(args[2])
    val start = file.readText()
    val page = db.pages(sql, listOf(0L), start, pageSize=1).first()
    check(page.result.getAsJsonArray("rows")[0].asJsonArray[1].asString == "手机🌐'; ? 1")
    check(runCatching { db.pages(sql, listOf(1), start).first() }.isFailure)
    check(db.pages(sql, listOf(0), start, pageSize=1).count()==3)
    file.writeText(checkNotNull(page.nextCursor))
    println("Kotlin: resumed Java cursor, changed parameters rejected")
}
