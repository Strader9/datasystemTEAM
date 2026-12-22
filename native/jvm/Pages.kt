package scale

import com.google.gson.JsonObject

data class ScalePage(val result: JsonObject, val nextCursor: String?)

/** Pull pages on demand. Persist nextCursor only after processing the page. */
fun ScaleDatabase.pages(
    sql: String, params: List<Any> = emptyList(), resume: String? = null,
    pageSize: Int = 64, rowBytes: Int = 262144
): Sequence<ScalePage> {
    val args = params.toTypedArray()
    return sequence {
        var cursor = resume
        do {
            val result = page(sql, cursor, pageSize, rowBytes, *args)
            cursor = result.get("cursor").takeUnless { it.isJsonNull }?.asString
            yield(ScalePage(result, cursor))
        } while (cursor != null)
    }
}
