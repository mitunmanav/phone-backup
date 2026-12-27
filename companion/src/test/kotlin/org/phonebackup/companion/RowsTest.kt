package org.phonebackup.companion

import android.database.Cursor
import java.lang.reflect.Proxy
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Test

class RowsTest {
    /** A cell of a made-up query: its kind as a Cursor names it, and its text. */
    private data class Cell(val type: Int, val text: String?, val bytes: ByteArray? = null)

    private fun text(value: String) = Cell(Cursor.FIELD_TYPE_STRING, value)
    private fun number(value: Long) = Cell(Cursor.FIELD_TYPE_INTEGER, value.toString())
    private val empty = Cell(Cursor.FIELD_TYPE_NULL, null)
    private val bytes = Cell(Cursor.FIELD_TYPE_BLOB, null)
    private fun blob(vararg value: Int) = Cell(Cursor.FIELD_TYPE_BLOB, null, ByteArray(value.size) { value[it].toByte() })

    /** A Cursor over `rows` with `names` as its columns; counts how often a name is asked. */
    private class Rows(val names: List<String>, val rows: List<List<Cell>>) {
        var nameAsked = 0
        private var at = -1

        val cursor: Cursor = Proxy.newProxyInstance(Cursor::class.java.classLoader, arrayOf(Cursor::class.java)) { _, method, args ->
            when (method.name) {
                "getColumnCount" -> names.size
                "getColumnName" -> names[args[0] as Int].also { nameAsked++ }
                "moveToNext" -> (++at < rows.size)
                "getType" -> rows[at][args[0] as Int].type
                "getString" -> rows[at][args[0] as Int].text
                "getBlob" -> rows[at][args[0] as Int].bytes
                "close" -> null
                else -> throw UnsupportedOperationException(method.name)
            }
        } as Cursor
    }

    /** Android's org.json, which tests compile against, has no toMap. */
    private fun JSONObject.asMap() = keys().asSequence().associateWith { getString(it) }

    @Test
    fun eachRowKeepsTextAndNumbersAndLeavesOutEmptyCellsAndBytes() {
        val rows = Rows(
            listOf("address", "date", "subject", "photo"),
            listOf(
                listOf(text("+15550100"), number(1700000000000), empty, bytes),
                listOf(text("+15550101"), empty, text("Hi"), empty),
            ),
        )
        val seen = mutableListOf<JSONObject>()

        eachRow(rows.cursor) { seen += it }

        assertEquals(2, seen.size)
        assertEquals(mapOf("address" to "+15550100", "date" to "1700000000000"), seen[0].asMap())
        assertEquals(mapOf("address" to "+15550101", "subject" to "Hi"), seen[1].asMap())
    }

    @Test
    fun eachRowAsksEachColumnNameOnce() {
        val rows = Rows(listOf("a", "b"), List(50) { listOf(text("x"), text("y")) })

        eachRow(rows.cursor) {}

        assertEquals(2, rows.nameAsked)
    }

    @Test
    fun partsReadInOneQueryComeOutAsEachMessageAlone() {
        val columns = arrayOf("ct", "cl", "text")
        fun part(mid: Long, ct: String, cl: String, body: Cell) = listOf(number(mid), text(ct), text(cl), body)
        val all = listOf(
            part(4, "application/smil", "smil.xml", text("<smil/>")),
            part(9, "image/jpeg", "a.jpg", empty),
            part(4, "text/plain", "text_0.txt", text("Look")),
            part(4, "image/jpeg", "b.jpg", bytes),
        )
        val names = listOf("mid", "ct", "cl", "text")

        val byMessage = tablesByKey(Rows(names, all).cursor, columns)

        assertEquals(setOf("4", "9"), byMessage.keys)
        for ((mid, rows) in all.groupBy { it[0].text!! }) {
            val alone = table(Rows(names.drop(1), rows.map { it.drop(1) }).cursor, columns)
            assertEquals(alone.toString(), byMessage.getValue(mid).toString())
        }
        assertEquals(
            listOf("smil.xml", "text_0.txt", "b.jpg"),
            (0 until 3).map { byMessage.getValue("4").getJSONObject(it).getString("cl") },
        )
        assertEquals("", byMessage.getValue("9").getJSONObject(0).getString("text"))
        assertEquals(false, byMessage.getValue("4").getJSONObject(2).has("text"))
    }

    @Test
    fun aContactsPhotoIsKeptAsBase64OnlyWhenAskedForAndSmallEnough() {
        val names = listOf("mimetype", "data15")
        val small = listOf(text(PHOTO_MIMETYPE), blob(0xFF, 0xD8, 0xFF, 0xE0))
        val large = listOf(text(PHOTO_MIMETYPE), Cell(Cursor.FIELD_TYPE_BLOB, null, ByteArray(MAX_KEPT_BYTES + 1)))

        val kept = mutableListOf<JSONObject>()
        eachRow(Rows(names, listOf(small, large)).cursor, setOf("data15")) { kept += it }
        val plain = mutableListOf<JSONObject>()
        eachRow(Rows(names, listOf(small)).cursor) { plain += it }

        assertEquals(mapOf("mimetype" to PHOTO_MIMETYPE, "data15_base64" to "/9j/4A=="), kept[0].asMap())
        assertEquals(mapOf("mimetype" to PHOTO_MIMETYPE), kept[1].asMap())
        assertEquals(mapOf("mimetype" to PHOTO_MIMETYPE), plain[0].asMap())
    }

    @Test
    fun onlyGroupsTheUserMadeAreNamed() {
        val names = listOf("_id", "title", "system_id", "deleted")
        val groups = Rows(
            names,
            listOf(
                listOf(number(1), text("My Contacts"), text("Contacts"), number(0)),
                listOf(number(2), text("Book club"), empty, number(0)),
                listOf(number(3), text("Old team"), empty, number(1)),
                listOf(number(4), text("  "), empty, number(0)),
            ),
        )

        assertEquals(mapOf("2" to "Book club"), userGroups(groups.cursor))
    }

    @Test
    fun aGroupRowGetsItsTitleAndOtherRowsStayAsTheyAre() {
        val groups = mapOf("2" to "Book club")
        val member = JSONObject().put("mimetype", GROUP_MIMETYPE).put("data1", "2")
        val unknown = JSONObject().put("mimetype", GROUP_MIMETYPE).put("data1", "9")
        val phone = JSONObject().put("mimetype", "vnd.android.cursor.item/phone_v2").put("data1", "2")

        assertEquals("Book club", withGroupTitle(member, groups).optString(GROUP_TITLE))
        assertEquals(false, withGroupTitle(unknown, groups).has(GROUP_TITLE))
        assertEquals(false, withGroupTitle(phone, groups).has(GROUP_TITLE))
    }
}
