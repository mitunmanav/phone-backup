package org.phonebackup.companion

import java.io.Closeable
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class StartsTest {
    private class Connection : Closeable {
        var closed = false

        override fun close() {
            closed = true
        }
    }

    @Test
    fun aStartWithANewTokenClosesTheConnectionOfTheOneBefore() {
        val starts = Starts()
        starts.start("old", "p1")
        val stale = Connection()
        starts.connected(stale)

        val then = starts.start("new", "p2")

        assertEquals(Starts.Then.SERVING, then)
        assertTrue(stale.closed)
        assertEquals("new", starts.token)
        assertEquals("p2", starts.proof)
        assertTrue("listening goes on for the next PC", starts.ended(stale))
    }

    @Test
    fun aStartWithNoTokenLeavesTheTokenAndTheConnectionAlone() {
        val starts = Starts()
        starts.start("t", "p")
        val connection = Connection()
        starts.connected(connection)

        val then = starts.start(null, null)

        assertEquals(Starts.Then.SERVING, then)
        assertEquals("t", starts.token)
        assertFalse(connection.closed)
        assertFalse(starts.ended(connection))
    }

    @Test
    fun aStartWithNoTokenStopsAHelperThatIsNotListening() {
        assertEquals(Starts.Then.STOP, Starts().start("", null))
    }

    @Test
    fun aConnectionThatEndsOnItsOwnEndsTheListener() {
        val starts = Starts()
        starts.start("t", "p")
        val connection = Connection()
        starts.connected(connection)

        assertFalse(starts.ended(connection))
        assertFalse(starts.stoppedListening())
        assertEquals(Starts.Then.SERVE, starts.start("t2", "p2"))
    }

    @Test
    fun aStartWhileTheListenerEndsMakesItListenAgain() {
        val starts = Starts()
        starts.start("t", "p")
        starts.start("t2", "p2")

        assertTrue(starts.stoppedListening())
    }

    @Test
    fun noStartServesOnceTimeIsUp() {
        val starts = Starts()
        starts.start("t", "p")
        val connection = Connection()
        starts.connected(connection)

        starts.timeUp()

        assertTrue(connection.closed)
        assertEquals(Starts.Then.STOP, starts.start("t2", "p2"))
        assertFalse(starts.stoppedListening())
    }
}
