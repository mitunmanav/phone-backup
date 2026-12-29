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
        starts.accepted(stale)
        starts.greeted(stale)

        val then = starts.start("new", "p2")

        assertEquals(Starts.Then.SERVING, then)
        assertTrue(stale.closed)
        assertEquals("new", starts.token)
        assertEquals("p2", starts.proof)
        assertFalse(starts.busy)
    }

    @Test
    fun aStartKeepsItsNoteIdApartFromTheProof() {
        val starts = Starts()
        starts.start("t", "p", "n1")

        assertEquals("t", starts.token)
        assertEquals("p", starts.proof)
        assertEquals("n1", starts.note)

        starts.start(null, null)
        assertEquals("n1", starts.note)
    }

    @Test
    fun aStartWithNoTokenLeavesTheTokenAndTheConnectionAlone() {
        val starts = Starts()
        starts.start("t", "p")
        val connection = Connection()
        starts.accepted(connection)
        starts.greeted(connection)

        val then = starts.start(null, null)

        assertEquals(Starts.Then.SERVING, then)
        assertEquals("t", starts.token)
        assertFalse(connection.closed)
        assertTrue(starts.busy)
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
        starts.accepted(connection)
        starts.greeted(connection)

        starts.ended(connection)

        assertFalse(starts.busy)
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
        starts.accepted(connection)
        starts.greeted(connection)

        starts.timeUp()

        assertTrue(connection.closed)
        assertEquals(Starts.Then.STOP, starts.start("t2", "p2"))
        assertFalse(starts.stoppedListening())
    }

    @Test
    fun aConnectionThatProvesTheTokenReplacesTheOneServedBefore() {
        val starts = Starts()
        starts.start("t", "p")
        val first = Connection()
        val second = Connection()
        starts.accepted(first)
        starts.greeted(first)
        starts.accepted(second)

        starts.greeted(second)

        assertTrue(first.closed)
        assertFalse(second.closed)
        assertTrue(starts.busy)
    }

    @Test
    fun aConnectionThatSaysNothingDoesNotKeepTheListenerOn() {
        val starts = Starts()
        starts.start("t", "p")

        starts.accepted(Connection())

        assertFalse(starts.busy)
    }

    @Test
    fun pastTheLimitTheOldestConnectionWaitingForHelloIsClosed() {
        val starts = Starts()
        starts.start("t", "p")
        val connections = List(MAX_WAITING + 1) { Connection() }

        connections.forEach(starts::accepted)

        assertTrue(connections.first().closed)
        assertTrue(connections.drop(1).none { it.closed })
    }

    @Test
    fun aNewStartClosesConnectionsStillWaitingForHello() {
        val starts = Starts()
        starts.start("old", "p1")
        val waiting = Connection()
        starts.accepted(waiting)

        starts.start("new", "p2")

        assertTrue(waiting.closed)
    }

    @Test
    fun aStaleConnectionGreetedAfterANewStartLeavesTheNewOneServed() {
        val starts = Starts()
        starts.start("old", "p1")
        val stale = Connection()
        starts.accepted(stale)
        starts.start("new", "p2")
        val fresh = Connection()
        starts.accepted(fresh)
        assertTrue(starts.greeted(fresh))

        assertFalse(starts.greeted(stale))

        assertTrue(stale.closed)
        assertFalse(fresh.closed)
        assertTrue(starts.busy)
    }
}
