package org.phonebackup.companion

import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class StateNoteTest {
    @Test
    fun aNoteCarriesTheNoteIdOfTheStartThatWroteIt() {
        assertEquals("port_in_use p1\n", noteLine("port_in_use", "p1"))
        assertEquals("time_limit p2\n", noteLine("time_limit", "p2"))
        assertEquals("port_in_use\n", noteLine("port_in_use", null))
        assertEquals("time_limit\n", noteLine("time_limit", ""))
    }

    @Test
    fun aStaleStateFileIsRemovedOrEmptied() {
        val dir = File.createTempFile("state", "dir").apply {
            delete()
            mkdir()
            deleteOnExit()
        }
        val state = File(dir, "state").apply { writeText("port_in_use old\n") }

        clearState(state)

        assertFalse(state.exists())
        clearState(state)
    }

    @Test
    fun aStateFileThatCannotBeDeletedIsEmptied() {
        val dir = File.createTempFile("state", "dir").apply {
            delete()
            mkdir()
            deleteOnExit()
        }
        val plain = File(dir, "state")
        val state = object : File(plain.path) {
            override fun delete() = false
        }
        state.writeText("port_in_use old\n")

        try {
            clearState(state)

            assertTrue(state.exists())
            assertEquals("", state.readText())
        } finally {
            plain.delete()
            dir.delete()
        }
    }

    @Test
    fun onlyAnAddedRowCountsAsSaved() {
        assertFalse(lastPathSegmentAdded(null))
        assertFalse(lastPathSegmentAdded("0"))
        assertTrue(lastPathSegmentAdded("12"))
    }
}
