package org.phonebackup.companion

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class ScreenKeyTest {
    @Test
    fun aScreenOpenedWithThePcsKeyIsTrusted() {
        assertTrue(keyMatches("3f2a", "3f2a"))
    }

    @Test
    fun aScreenOpenedWithoutTheKeyOrWithAnotherIsIgnored() {
        assertFalse(keyMatches(null, "3f2a"))
        assertFalse(keyMatches("", "3f2a"))
        assertFalse(keyMatches("3f2b", "3f2a"))
        assertFalse(keyMatches("3f2a0", "3f2a"))
    }

    @Test
    fun beforeThePcGaveAKeyNoScreenIsTrusted() {
        assertFalse(keyMatches("", null))
        assertFalse(keyMatches("", ""))
        assertFalse(keyMatches("3f2a", null))
    }

    @Test
    fun aFailedSaveIsTriedOnceMoreThenSaid() {
        var tries = 0
        assertTrue(commitOrRetry { ++tries == 2 })
        assertEquals(2, tries)

        tries = 0
        assertFalse(commitOrRetry { tries++; false })
        assertEquals(2, tries)
    }
}
