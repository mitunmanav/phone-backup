package org.phonebackup.companion

import android.Manifest
import android.app.Activity
import android.app.role.RoleManager
import android.content.ActivityNotFoundException
import android.content.Intent
import android.os.Build
import android.os.Bundle
import android.provider.Telephony
import android.widget.TextView

/** The PC opens this for the on-phone steps: permissions, and making the helper the messages app for a restore. */
class MainActivity : Activity() {
    companion object {
        /** The PC's id for its request to become the messages app, while the phone asks. */
        @Volatile private var asking = ""

        /** "<id>:granted" or "<id>:denied" once the user has answered; the service tells the PC. */
        @Volatile var answer = ""
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        // A messages app must open for "send a message to"; the helper's screen sends nothing.
        if (intent?.action == Intent.ACTION_SENDTO) return finish()
        // Only the PC may ask to become the messages app: another app's request would take the
        // place of the PC's, which then never hears the answer to its own.
        val smsRole = intent?.getBooleanExtra("sms_role", false) == true && ScreenKey.sentByPc(this, intent)
        setContentView(TextView(this).apply {
            text = if (smsRole) {
                "Phone Backup Helper\n\nTo put your messages back, choose Phone Backup Helper as the messages app for now. Your computer tells you how to switch back."
            } else {
                "Phone Backup Helper\n\nFollow the steps on your computer."
            }
            setTextAppearance(android.R.style.TextAppearance_DeviceDefault_Medium)
            val margin = (24 * resources.displayMetrics.density).toInt()
            // Android 15 and later draw under the status bar unless the screen makes room for it.
            setOnApplyWindowInsetsListener { view, insets ->
                @Suppress("DEPRECATION")
                view.setPadding(margin, margin + insets.systemWindowInsetTop, margin, margin)
                insets
            }
        })
        if (smsRole) {
            // A screen opened again (such as on turning the phone, or after Android closed the
            // helper while the phone asked) is still the same request.
            if (savedInstanceState != null) {
                asking = savedInstanceState.getString("asking") ?: asking
                return
            }
            asking = intent?.getStringExtra("ask") ?: ""
            val ask = if (Build.VERSION.SDK_INT >= 29) {
                getSystemService(RoleManager::class.java).createRequestRoleIntent(RoleManager.ROLE_SMS)
            } else {
                Intent(Telephony.Sms.Intents.ACTION_CHANGE_DEFAULT).putExtra(Telephony.Sms.Intents.EXTRA_PACKAGE_NAME, packageName)
            }
            try {
                @Suppress("DEPRECATION")
                startActivityForResult(ask, 2)
            } catch (_: ActivityNotFoundException) {
                // Some tablets have no screen for choosing the messages app: say no at once.
                if (asking.isNotEmpty()) answer = "$asking:denied"
                finish()
            }
            return
        }
        // Only for the PC, and only while the user writes a text on it.
        if (intent?.getBooleanExtra("sending", false) == true && ScreenKey.sentByPc(this, intent)) {
            requestPermissions(arrayOf(Manifest.permission.SEND_SMS, Manifest.permission.READ_PHONE_STATE), 1)
            return
        }
        requestPermissions(
            arrayOf(
                Manifest.permission.READ_CONTACTS, Manifest.permission.READ_SMS, Manifest.permission.READ_CALL_LOG,
                Manifest.permission.READ_CALENDAR, Manifest.permission.WRITE_CONTACTS, Manifest.permission.WRITE_CALL_LOG,
                Manifest.permission.WRITE_CALENDAR,
            ),
            1,
        )
    }

    override fun onSaveInstanceState(outState: Bundle) {
        super.onSaveInstanceState(outState)
        outState.putString("asking", asking)
    }

    @Deprecated("Deprecated in Java")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        // The PC sees the answer through sms_role. Android may refuse at once, without asking, after
        // two refusals; saying so spares the PC waiting for a choice that never comes.
        if (requestCode == 2 && asking.isNotEmpty()) {
            answer = "$asking:" + if (resultCode == RESULT_OK) "granted" else "denied"
        }
        finish()
    }
}
