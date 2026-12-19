package org.phonebackup.companion

import android.content.Context
import android.content.Intent
import java.security.MessageDigest

/**
 * The key the helper's screens are opened with. Any app on the phone can open them, so the PC
 * gives the service a fresh random key with each start, which only adb's shell can send, and
 * sends the same key with each screen it opens. A screen opened without it ignores what it was
 * asked to do. Kept in the app's private settings, so it outlives the service.
 */
internal object ScreenKey {
    private const val STORE = "screens"
    private const val KEY = "key"

    /** Keeps the key a start of the service brought, if it brought one. */
    fun remember(context: Context, intent: Intent?) {
        val key = intent?.getStringExtra(KEY)
        if (key.isNullOrEmpty()) return
        // Written at once: the screen may open after Android has ended this process.
        context.getSharedPreferences(STORE, Context.MODE_PRIVATE).edit().putString(KEY, key).commit()
    }

    /** Whether `intent` was sent by the PC: it carries the key the service was last given. */
    fun sentByPc(context: Context, intent: Intent?): Boolean =
        keyMatches(intent?.getStringExtra(KEY), context.getSharedPreferences(STORE, Context.MODE_PRIVATE).getString(KEY, null))
}

/** Whether `sent` is the `expected` key. With no key given yet, nothing matches. */
internal fun keyMatches(sent: String?, expected: String?): Boolean {
    if (sent.isNullOrEmpty() || expected.isNullOrEmpty()) return false
    return MessageDigest.isEqual(sent.toByteArray(), expected.toByteArray())
}
