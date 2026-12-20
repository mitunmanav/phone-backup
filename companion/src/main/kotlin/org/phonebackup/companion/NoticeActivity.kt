package org.phonebackup.companion

import android.app.Activity
import android.content.Intent
import android.os.Bundle
import android.view.Gravity
import android.view.WindowManager
import android.widget.TextView

/**
 * The PC opens this while a restore or transfer changes the phone, or while a backup reads it,
 * and closes it at the end with "done". It only asks: there is no screen pinning, so the user can
 * still leave it.
 */
class NoticeActivity : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        // Another app on the phone may neither show this notice nor close it.
        if (!ScreenKey.sentByPc(this, intent)) return finish()
        if (intent?.getBooleanExtra("done", false) == true) return finish()
        // Awake while the notice shows, so the user sees it rather than a locked phone.
        window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        setContentView(TextView(this).apply {
            text = noticeText(
                backup = intent?.getBooleanExtra("backup", false) == true,
                transfer = intent?.getBooleanExtra("transfer", false) == true,
            )
            gravity = Gravity.CENTER
            setTextAppearance(android.R.style.TextAppearance_DeviceDefault_Large)
            val margin = (24 * resources.displayMetrics.density).toInt()
            setPadding(margin, margin, margin, margin)
        })
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        if (intent.getBooleanExtra("done", false) && ScreenKey.sentByPc(this, intent)) finish()
    }
}

/**
 * What the notice says. A restore or transfer changes the phone, so the user is asked to leave it
 * alone; a backup only reads it, so the user may go on using it. When the PC asks for both a
 * backup and a transfer, the warning wins. With neither, it is a restore: what PC apps from
 * before the backup notice open.
 */
internal fun noticeText(backup: Boolean, transfer: Boolean): String = when {
    transfer -> "Transfer in progress\n\nDon't use the phone, or files could be lost.\n\nThis screen closes by itself when your computer is done."
    backup -> "Backup in progress\n\nYou can leave this screen on; your phone stays awake until the backup ends.\n\nThis screen closes by itself when your computer is done."
    else -> "Restore in progress\n\nDon't use the phone, or files could be lost.\n\nThis screen closes by itself when your computer is done."
}
