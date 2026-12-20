package org.phonebackup.companion

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class NoticeTextTest {
    @Test
    fun aBackupNoticeSaysThePhoneStaysAwakeAndMayStillBeUsed() {
        val text = noticeText(backup = true, transfer = false)

        assertTrue(text.startsWith("Backup in progress\n\n"))
        assertTrue(text.contains("your phone stays awake until the backup ends"))
        assertTrue(text.endsWith("This screen closes by itself when your computer is done."))
        assertFalse(text.contains("Don't use the phone"))
    }

    @Test
    fun aTransferNoticeIsWordedAsBefore() {
        assertEquals(
            "Transfer in progress\n\nDon't use the phone, or files could be lost.\n\nThis screen closes by itself when your computer is done.",
            noticeText(backup = false, transfer = true),
        )
    }

    @Test
    fun withNeitherExtraTheNoticeIsTheRestoreOneAsBefore() {
        assertEquals(
            "Restore in progress\n\nDon't use the phone, or files could be lost.\n\nThis screen closes by itself when your computer is done.",
            noticeText(backup = false, transfer = false),
        )
    }

    @Test
    fun whenBothABackupAndATransferAreAskedTheTransferWarningWins() {
        assertEquals(noticeText(backup = false, transfer = true), noticeText(backup = true, transfer = true))
    }
}
