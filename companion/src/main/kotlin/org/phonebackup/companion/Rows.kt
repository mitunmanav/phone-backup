package org.phonebackup.companion

import android.database.Cursor
import org.json.JSONArray
import org.json.JSONObject

/**
 * Each row of `rows` as an object of its text and number columns, as text; empty ones and
 * bytes are left out. Only the Cursor interface is used, so the JVM tests can give their own.
 */
internal fun eachRow(rows: Cursor, each: (JSONObject) -> Unit) {
    // The names are the same on every row; only a cell's kind can differ from row to row.
    val names = Array(rows.columnCount) { rows.getColumnName(it) }
    while (rows.moveToNext()) {
        val item = JSONObject()
        for (column in names.indices) {
            // shortcut: photos are left out because bytes do not travel in JSON, add them with `adb pull` (section 3.3) when restore needs them.
            val type = rows.getType(column)
            if (type != Cursor.FIELD_TYPE_NULL && type != Cursor.FIELD_TYPE_BLOB) item.put(names[column], rows.getString(column))
        }
        each(item)
    }
}

/** The text `columns` of a row, which the query asked for from column `first` on; an empty one as "". */
private fun textRow(rows: Cursor, columns: Array<String>, first: Int): JSONObject {
    val row = JSONObject()
    for (i in columns.indices) {
        if (rows.getType(first + i) != Cursor.FIELD_TYPE_BLOB) row.put(columns[i], rows.getString(first + i) ?: "")
    }
    return row
}

/** Every row of `rows`, asked for with `columns`, as a list of objects of its text columns. */
internal fun table(rows: Cursor, columns: Array<String>): JSONArray = JSONArray().apply {
    while (rows.moveToNext()) put(textRow(rows, columns, 0))
}

/**
 * The rows of `rows`, asked for with a key column and then `columns`, as one list of objects a
 * key, each in the order the rows came: every message's parts from one query.
 */
internal fun tablesByKey(rows: Cursor, columns: Array<String>): Map<String, JSONArray> {
    val tables = HashMap<String, JSONArray>()
    while (rows.moveToNext()) {
        val key = rows.getString(0) ?: continue
        tables.getOrPut(key) { JSONArray() }.put(textRow(rows, columns, 1))
    }
    return tables
}
