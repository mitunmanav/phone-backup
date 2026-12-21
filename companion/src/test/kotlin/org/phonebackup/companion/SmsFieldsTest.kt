package org.phonebackup.companion

import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.fail
import org.junit.Test

class SmsFieldsTest {
    private fun text(address: String) = JSONObject().put("address", address)

    @Test
    fun aListedTextSaysWhichSimItWasOn() {
        assertEquals(SMS_FIELDS.toList() + "sub_id", SMS_LIST_FIELDS.toList())
        assertEquals("sub_id", SUBSCRIPTION_ID)
    }

    @Test
    fun aTextPutBackDoesNotSayWhichSimItWasOn() {
        val saved = JSONObject()
            .put("address", "+15550100")
            .put("date", "1700000000000")
            .put("sub_id", "2")

        val row = smsRow(saved)

        assertFalse(row.containsKey("sub_id"))
        assertEquals("+15550100", row["address"])
    }

    @Test
    fun aTextListAsksForTheSimAndGivesEachRowOnce() {
        val asked = mutableListOf<List<String>>()
        val seen = mutableListOf<String>()
        val query: (Array<String>, (JSONObject) -> Unit) -> Unit = { columns, each ->
            asked += columns.toList()
            each(text("1"))
            each(text("2"))
        }

        listedRows(SMS_LIST_FIELDS, SMS_FIELDS, query) { seen += it.getString("address") }

        assertEquals(listOf(SMS_LIST_FIELDS.toList()), asked)
        assertEquals(listOf("1", "2"), seen)
    }

    @Test
    fun aPhoneWithoutTheSimColumnIsListedWithoutIt() {
        val asked = mutableListOf<List<String>>()
        val seen = mutableListOf<String>()
        val query: (Array<String>, (JSONObject) -> Unit) -> Unit = { columns, each ->
            asked += columns.toList()
            if (columns.contains(SUBSCRIPTION_ID)) throw IllegalArgumentException("no such column: sub_id")
            each(text("1"))
            each(text("2"))
        }

        listedRows(SMS_LIST_FIELDS, SMS_FIELDS, query) { seen += it.getString("address") }

        assertEquals(listOf(SMS_LIST_FIELDS.toList(), SMS_FIELDS.toList()), asked)
        assertEquals(listOf("1", "2"), seen)
    }

    @Test
    fun aListThatFailsAfterARowIsNotAskedAgain() {
        var asked = 0
        val seen = mutableListOf<String>()
        val query: (Array<String>, (JSONObject) -> Unit) -> Unit = { _, each ->
            asked++
            each(text("1"))
            throw IllegalStateException("provider stopped")
        }

        try {
            listedRows(SMS_LIST_FIELDS, SMS_FIELDS, query) { seen += it.getString("address") }
            fail("the failure did not reach the caller")
        } catch (e: IllegalStateException) {
            assertEquals("provider stopped", e.message)
        }
        assertEquals(1, asked)
        assertEquals(listOf("1"), seen)
    }
}
