package org.phonebackup.companion

import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.assertArrayEquals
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

    private fun rowsOf(vararg rows: JSONObject) = contactRows(JSONObject().put("rows", JSONArray(rows.toList())))!!

    @Test
    fun aPhotoComesBackAsItsBytesWithoutTheOldPhonesFileId() {
        val photo = JSONObject()
            .put("mimetype", PHOTO_MIMETYPE)
            .put("data14", "88")
            .put("data15_base64", "/9j/4A==")
            .put("is_primary", "1")

        val row = rowsOf(photo).single()

        assertEquals(setOf("mimetype", "is_primary", "data15"), row.keys)
        assertArrayEquals(byteArrayOf(0xFF.toByte(), 0xD8.toByte(), 0xFF.toByte(), 0xE0.toByte()), row["data15"] as ByteArray)
    }

    @Test
    fun aPhotoWithoutReadableBytesIsLeftOutAndTheContactKept() {
        val name = JSONObject().put("mimetype", "vnd.android.cursor.item/name").put("data1", "Asha Rao")
        val noBytes = JSONObject().put("mimetype", PHOTO_MIMETYPE).put("data14", "88")
        val notBase64 = JSONObject().put("mimetype", PHOTO_MIMETYPE).put("data15_base64", "not base64!")

        val rows = rowsOf(name, noBytes, notBase64)

        assertEquals(listOf("vnd.android.cursor.item/name"), rows.map { it["mimetype"] })
    }

    @Test
    fun aGroupIsKeptByItsTitleAndOneWithoutATitleIsLeftOut() {
        val titled = JSONObject().put("mimetype", GROUP_MIMETYPE).put("data1", "7").put(GROUP_TITLE, " Book club ")
        val oldBackup = JSONObject().put("mimetype", GROUP_MIMETYPE).put("data1", "7")

        val rows = rowsOf(titled, oldBackup)

        assertEquals(listOf(mapOf<String, Any>("mimetype" to GROUP_MIMETYPE, GROUP_TITLE to "Book club")), rows)
    }
}
