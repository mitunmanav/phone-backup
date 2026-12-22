package org.phonebackup.companion

import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class ContactChangesTest {
    @Test
    fun idsAreReadOnceEachAndADamagedOneRefusesThemAll() {
        assertEquals(listOf(4L, 7L), idsIn(JSONObject("""{"remove": ["4", 7, "4"]}"""), "remove"))
        assertEquals(emptyList<Long>(), idsIn(JSONObject("{}"), "remove"))
        assertNull(idsIn(JSONObject("""{"remove": ["4", "4 OR 1=1"]}"""), "remove"))
        assertNull(idsIn(JSONObject("""{"remove": ["0"]}"""), "remove"))
    }

    @Test
    fun everyTwoContactsArePairedOnce() {
        assertEquals(listOf(1L to 2L, 1L to 3L, 2L to 3L), pairs(listOf(1, 2, 3)))
        assertEquals(emptyList<Pair<Long, Long>>(), pairs(listOf(1)))
    }
}
