package org.phonebackup.companion

import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Test

class ContactRowsTest {
    private fun keptColumns(vararg columns: String): Set<String> {
        val row = JSONObject()
        for (column in columns) row.put(column, "x")
        val item = JSONObject().put("rows", JSONArray().put(row))
        return contactRows(item)!!.single().keys
    }

    @Test
    fun theFifteenDataColumnsAndTheMarksAreKept() {
        val data = (1..15).map { "data$it" }.toTypedArray()

        val kept = keptColumns(*data, "mimetype", "is_primary", "is_super_primary")

        assertEquals(setOf(*data, "mimetype", "is_primary", "is_super_primary"), kept)
    }

    @Test
    fun dataColumnsAndroidDoesNotHaveAreDropped() {
        val kept = keptColumns("data1", "data0", "data16", "data99", "data01", "_id", "raw_contact_id")

        assertEquals(setOf("data1"), kept)
    }
}
