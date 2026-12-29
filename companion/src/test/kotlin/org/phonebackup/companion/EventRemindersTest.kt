package org.phonebackup.companion

import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Test

class EventRemindersTest {
    private fun event(vararg reminders: Pair<String?, String?>): JSONObject {
        val list = JSONArray()
        for ((minutes, method) in reminders) {
            list.put(JSONObject().apply {
                minutes?.let { put("minutes", it) }
                method?.let { put("method", it) }
            })
        }
        return JSONObject().put("title", "Dentist").put("dtstart", "1767000000000").put("reminders", list)
    }

    @Test
    fun anEventWithRemindersComesBackWithThemAndItsAlarmOn() {
        val item = event("10" to "1", "1440" to "2")

        assertEquals(listOf(mapOf("minutes" to 10, "method" to 1), mapOf("minutes" to 1440, "method" to 2)), eventReminders(item))
        assertEquals(1, eventRow(item, "Asia/Kolkata")!!["hasAlarm"])
    }

    @Test
    fun anEventSavedWithoutRemindersHasItsAlarmOff() {
        val item = JSONObject().put("title", "Dentist").put("dtstart", "1767000000000").put("hasAlarm", "1")

        assertEquals(emptyList<Map<String, Int>>(), eventReminders(item))
        assertEquals(0, eventRow(item, "Asia/Kolkata")!!["hasAlarm"])
    }

    @Test
    fun remindersThatMakeNoSenseAreLeftOutAndAnUnknownMethodIsAnAlert() {
        val item = event("abc" to "1", "-5" to "1", null to "1", "30" to "9", "30" to null, "-1" to "1")

        assertEquals(listOf(mapOf("minutes" to 30, "method" to 1), mapOf("minutes" to -1, "method" to 1)), eventReminders(item))
    }

    @Test
    fun anEventComesBackWithAtMostFiveRemindersEachOnce() {
        val item = event(
            "0" to "1", "5" to "1", "10" to "1", "10" to "1", "15" to "1", "20" to "1", "25" to "1",
        )

        assertEquals(listOf(0, 5, 10, 15, 20), eventReminders(item).map { it["minutes"] })
    }
}
