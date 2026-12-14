package org.phonebackup.companion

import java.io.Closeable
import java.io.IOException

/**
 * What the PC's starts of the helper decide, kept apart from Android so the JVM tests can check
 * it: the token and proof each new connection is checked against, whether a listener has to run,
 * and which connection a newer start closes. Starts come on the main thread, connections on the
 * listener's own.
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

    private var serving = false

    /** A start came while listening and no connection has come since: listen again if it ends. */
    private var startedAgain = false

    /** The connection being served. */
    private var client: Closeable? = null

    /** A connection a newer start closed: its PC has gone, and the next one is about to connect. */
    private var replaced: Closeable? = null

    /** Set once Android's time limit for this kind of service has passed: no more serving. */
    private var timedOut = false

    /**
     * A start from the PC with its `token` and `proof`. A new token closes the connection served
     * now: that PC has gone, perhaps without the phone noticing, and must not keep the next one
     * waiting. A start with no token changes nothing while listening.
     */
    fun start(token: String?, proof: String?): Then = synchronized(lock) {
        if (timedOut) return Then.STOP
        if (token.isNullOrEmpty()) return if (serving) Then.SERVING else Then.STOP
        this.token = token
        this.proof = proof
        client?.let {
            replaced = it
            client = null
            closeQuietly(it)
        }
        if (serving) {
            startedAgain = true
            Then.SERVING
        } else {
            serving = true
            Then.SERVE
        }
    }

    /** A connection came and is served now. */
    fun connected(connection: Closeable) = synchronized(lock) {
        client = connection
        startedAgain = false
    }

    /** The connection's serving ended; true when a newer start closed it, so listening goes on. */
    fun ended(connection: Closeable): Boolean = synchronized(lock) {
        if (client === connection) client = null
        val byStart = replaced === connection
        if (byStart) replaced = null
        byStart
    }

    /** The listener stopped; true when a start came meanwhile, so it must listen again. */
    fun stoppedListening(): Boolean = synchronized(lock) {
        client = null
        if (startedAgain && !timedOut) {
            startedAgain = false
            true
        } else {
            serving = false
            false
        }
    }

    /** Android's time is up: the connection is closed, and no start serves again. */
    fun timeUp() = synchronized(lock) {
        timedOut = true
        startedAgain = false
        client?.let(::closeQuietly)
    }

    val isTimedOut: Boolean
        get() = synchronized(lock) { timedOut }
}

private fun closeQuietly(connection: Closeable) {
    try {
        connection.close()
    } catch (_: IOException) {
    }
}
