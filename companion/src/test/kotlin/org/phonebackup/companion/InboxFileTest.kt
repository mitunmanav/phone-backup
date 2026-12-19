package org.phonebackup.companion

import java.io.File
import java.nio.file.Files
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assume.assumeNoException
import org.junit.Before
import org.junit.Test

class InboxFileTest {
    // The JVM has no android.system.Os, so these tests ask the JVM whether a file is a link.
    private val jvmLink: (File) -> Boolean = { Files.isSymbolicLink(it.toPath()) }

    private lateinit var home: File
    private lateinit var inbox: File

    @Before
    fun makeInbox() {
        home = Files.createTempDirectory("helper").toFile()
        inbox = File(home, "in").apply { mkdir() }
        File(inbox, "12_a.jpg").writeText("picture")
        File(home, "state").writeText("port_in_use\n")
    }

    @After
    fun removeInbox() {
        home.deleteRecursively()
    }

    @Test
    fun anAttachmentInTheInboxIsFound() {
        assertEquals(File(inbox, "12_a.jpg"), inboxFile(inbox, "12_a.jpg", jvmLink))
    }

    @Test
    fun aNameThatLeadsOutOfTheInboxIsRefused() {
        assertNull(inboxFile(inbox, "../state", jvmLink))
        assertNull(inboxFile(inbox, "..", jvmLink))
        assertNull(inboxFile(inbox, ".", jvmLink))
        assertNull(inboxFile(inbox, "", jvmLink))
        assertNull(inboxFile(inbox, File(home, "state").path, jvmLink))
        assertNull(inboxFile(inbox, "sub/12_a.jpg", jvmLink))
        assertNull(inboxFile(inbox, "..\\state", jvmLink))
    }

    @Test
    fun aLinkInTheInboxThatPointsOutIsRefused() {
        val link = File(inbox, "link.jpg").toPath()
        try {
            Files.createSymbolicLink(link, File(home, "state").toPath())
        } catch (e: Exception) {
            // Windows lets only some accounts make links.
            assumeNoException(e)
        }

        assertNull(inboxFile(inbox, "link.jpg", jvmLink))
    }
}
