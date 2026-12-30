package org.phonebackup.companion

import android.database.Cursor
import kotlin.io.encoding.Base64
import org.json.JSONArray
import org.json.JSONObject

/**
 * Each row of `rows` as an object of its text and number columns, as text; empty ones and
 * bytes are left out. The bytes of a column named in `bytes` are kept as Base64 text under the
 * column's name and [BASE64_SUFFIX], when there are at most [MAX_KEPT_BYTES] of them: a
 * contact's photo is small, and an item must fit one line of the restore's requests. Only the
 * Cursor interface is used, so the JVM tests can give their own.
 */
internal fun eachRow(rows: Cursor, bytes: Set<String> = emptySet(), each: (JSONObject) -> Unit) {
    // The names are the same on every row; only a cell's kind can differ from row to row.
    val names = Array(rows.columnCount) { rows.getColumnName(it) }
    while (rows.moveToNext()) {
        val item = JSONObject()
        for (column in names.indices) {
            when (rows.getType(column)) {
                Cursor.FIELD_TYPE_NULL -> {}
                Cursor.FIELD_TYPE_BLOB -> if (names[column] in bytes) {
                    val kept = rows.getBlob(column)
                    if (kept != null && kept.isNotEmpty() && kept.size <= MAX_KEPT_BYTES) {
                        item.put(names[column] + BASE64_SUFFIX, Base64.encode(kept))
                    }
                }
                else -> item.put(names[column], rows.getString(column))
            }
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

/**
 * The groups the user made, by id: rows of `_id`, `title`, `system_id` and `deleted`. Android's
 * own groups, such as My Contacts, have a system id and come with every account, so they are
 * left out, as are deleted ones and those with no title.
 */
internal fun userGroups(rows: Cursor): Map<String, String> {
    val groups = HashMap<String, String>()
    while (rows.moveToNext()) {
        val id = rows.getString(0) ?: continue
        val title = rows.getString(1)?.trim().orEmpty()
        if (title.isEmpty() || !rows.getString(2).isNullOrEmpty() || rows.getString(3) == "1") continue
        groups[id] = title
    }
    return groups
}

/** A contact's group row names its group by id, which only this phone knows: adds the title. */
internal fun withGroupTitle(row: JSONObject, groups: Map<String, String>): JSONObject {
    if (row.optString("mimetype") == GROUP_MIMETYPE) groups[row.optString("data1")]?.let { row.put(GROUP_TITLE, it) }
    return row
}
