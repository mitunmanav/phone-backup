package org.phonebackup.companion

import android.database.Cursor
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
