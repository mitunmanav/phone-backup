package org.phonebackup.companion

import android.database.Cursor
import java.lang.reflect.Proxy
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Test

class RowsTest {
    /** A cell of a made-up query: its kind as a Cursor names it, and its text. */
    private data class Cell(val type: Int, val text: String?)

    private fun text(value: String) = Cell(Cursor.FIELD_TYPE_STRING, value)
    private fun number(value: Long) = Cell(Cursor.FIELD_TYPE_INTEGER, value.toString())
    private val empty = Cell(Cursor.FIELD_TYPE_NULL, null)
    private val bytes = Cell(Cursor.FIELD_TYPE_BLOB, null)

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
}
