package org.phonebackup.companion

import android.app.Activity
import android.content.Intent
import android.os.Bundle
import android.view.Gravity
import android.view.WindowManager
import android.widget.TextView

/**
 * The PC opens this while a restore or transfer changes the phone, and closes it at the end with
 * "done". It only asks: there is no screen pinning, so the user can still leave it.
 */
class NoticeActivity : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        // Another app on the phone may neither show this notice nor close it.
        if (!ScreenKey.sentByPc(this, intent)) return finish()
        if (intent?.getBooleanExtra("done", false) == true) return finish()
        // Awake while the notice shows, so the user sees it rather than a locked phone.
        window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        val what = if (intent?.getBooleanExtra("transfer", false) == true) "Transfer" else "Restore"
        setContentView(TextView(this).apply {
            text = "$what in progress\n\nDon't use the phone, or files could be lost.\n\nThis screen closes by itself when your computer is done."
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
