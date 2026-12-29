package org.phonebackup.companion

import java.io.Closeable
import java.io.IOException

/**
 * What the PC's starts of the helper decide, kept apart from Android so the JVM tests can check
 * it: the token and proof each new connection is checked against, whether a listener has to run,
 * and which connections a newer start or connection closes. Starts come on the main thread, each
 * connection on its own.
 */
internal class Starts {
    /** What the service does with a start. */
    enum class Then {
        /** Start listening. */
        SERVE,

        /** Already listening: nothing more to do. */
        SERVING,

        /** Stop the service. */
        STOP,
    }

    private val lock = Any()

    /** The token the next connection must say in hello. */
    @Volatile var token: String? = null
        private set

    /** Said back in hello, so the PC knows it reached this app and not another one on the port. */
    @Volatile var proof: String? = null
        private set

    /** Tells the PC which start a state file note belongs to; never the token or the proof. */
    @Volatile var note: String? = null
        private set

    private var serving = false

    /** A start came while listening and no connection has come since: listen again if it ends. */
    private var startedAgain = false

    /** The connection that proved the token, served now. */
    private var client: Closeable? = null

    /** Connections that have not said hello yet, oldest first. */
    private val waiting = ArrayDeque<Closeable>()

    /** Set once Android's time limit for this kind of service has passed: no more serving. */
    private var timedOut = false

    /**
     * A start from the PC with its `token`, `proof` and `note` ID. A new token closes every
     * connection made before it: that PC has gone, perhaps without the phone noticing, and the
     * next one connects after its start. A start with no token changes nothing while listening.
     */
    fun start(token: String?, proof: String?, note: String? = null): Then = synchronized(lock) {
        if (timedOut) return Then.STOP
        if (token.isNullOrEmpty()) return if (serving) Then.SERVING else Then.STOP
        this.token = token
        this.proof = proof
        this.note = note
        closeAll()
        if (serving) {
            startedAgain = true
            Then.SERVING
        } else {
            serving = true
            Then.SERVE
        }
    }

    /**
     * A connection came and waits for its hello. Past [MAX_WAITING] the oldest waiting one is
     * closed, so another app opening connections cannot use up the phone's threads.
     */
    fun accepted(connection: Closeable) = synchronized(lock) {
        waiting.addLast(connection)
        if (waiting.size > MAX_WAITING) closeQuietly(waiting.removeFirst())
    }

    /**
     * A waiting connection proved the token and is served now; one served before it is closed.
     * False for one a new start or time-up already took away: it is closed and changes nothing.
     */
    fun greeted(connection: Closeable): Boolean = synchronized(lock) {
        val wasWaiting = waiting.remove(connection)
        if (timedOut || !wasWaiting) {
            closeQuietly(connection)
            return false
        }
        client?.takeIf { it !== connection }?.let(::closeQuietly)
        client = connection
        startedAgain = false
        true
    }

    /** The connection's serving ended. */
    fun ended(connection: Closeable) = synchronized(lock) {
        waiting.remove(connection)
        if (client === connection) client = null
    }

    /** Whether a connection that proved the token is served: the listener waits on for it. */
    val busy: Boolean
        get() = synchronized(lock) { client != null }

    /** The listener stopped; true when a start came meanwhile, so it must listen again. */
    fun stoppedListening(): Boolean = synchronized(lock) {
        if (startedAgain && !timedOut) {
            startedAgain = false
            true
        } else {
            serving = false
            false
        }
    }

    /** Android's time is up: every connection is closed, and no start serves again. */
    fun timeUp() = synchronized(lock) {
        timedOut = true
        startedAgain = false
        closeAll()
    }

    private fun closeAll() {
        client?.let(::closeQuietly)
        client = null
        waiting.forEach(::closeQuietly)
        waiting.clear()
    }

    val isTimedOut: Boolean
        get() = synchronized(lock) { timedOut }
}

/** How many connections may wait for their hello at once. */
internal const val MAX_WAITING = 8

private fun closeQuietly(connection: Closeable) {
    try {
        connection.close()
    } catch (_: IOException) {
    }
}
