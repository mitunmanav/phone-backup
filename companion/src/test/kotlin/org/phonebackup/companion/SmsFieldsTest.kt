package org.phonebackup.companion

import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class SmsFieldsTest {
    @Test
    fun aListedTextSaysWhichSimItWasOn() {
        assertEquals("sub_id", SUBSCRIPTION_ID)
        assertTrue(SMS_LIST_FIELDS.toList().containsAll(SMS_FIELDS.toList()))
        assertEquals(SMS_FIELDS.size + 1, SMS_LIST_FIELDS.size)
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
}
