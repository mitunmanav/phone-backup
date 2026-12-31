package org.phonebackup.companion

import android.Manifest
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.Service
import android.content.ContentProviderOperation
import android.content.ContentValues
import android.content.Intent
import android.content.pm.PackageManager
import android.database.Cursor
import android.net.Uri
import android.os.Build
import android.provider.CalendarContract
import android.provider.CallLog
import android.provider.ContactsContract
import android.provider.Telephony
import android.system.ErrnoException
import android.system.Os
import android.system.OsConstants
import java.io.BufferedWriter
import java.io.File
import java.io.IOException
import java.net.BindException
import java.net.InetAddress
import java.net.ServerSocket
import java.net.Socket
import java.net.SocketTimeoutException
import java.util.TimeZone
import org.json.JSONArray
import org.json.JSONObject
import kotlin.concurrent.thread

private const val PORT = 47621
private const val IDLE_MS = 10 * 60 * 1000
/** The columns of a picture message's part the helper lists. */
private val PART_COLUMNS = arrayOf("ct", "cl", "text")
/** Marks a picture message this app is still adding; the mark goes once all its parts are in. */
private const val PENDING = "phonebackup-pending"
/** The note the PC reads when Android stopped the helper for its daily time limit. */
private const val TIME_LIMIT = "time_limit"

/** Answers the PC over a loopback socket that adb forwards. See docs/android-design.md section 3. */
class BridgeService : Service() {
    /** The token, the proof, the note and the connection each start from the PC changes. */
    private val starts = Starts()
    /** The listening socket, closed when Android says time is up. */
    @Volatile private var server: ServerSocket? = null

    override fun onBind(intent: Intent?) = null

    /**
     * The PC removes each attachment once its message is added, but a job cut short (an unplug,
     * a Stop) leaves the rest behind. A helper kept on the phone between jobs would hold copies
     * of those pictures until the next restore, so they go as soon as the service ends.
     */
    override fun onDestroy() {
        getExternalFilesDir("in")?.let(::emptyInbox)
        super.onDestroy()
    }

    /**
     * Android 15 and later give a data-sync service 6 hours a day. When they pass, the service
     * must stop at once, or Android ends the helper with an error. The PC sees its connection
     * close and says so.
     */
    override fun onTimeout(startId: Int, fgsType: Int) {
        starts.timeUp()
        try {
            server?.close()
        } catch (_: IOException) {
        }
        note(TIME_LIMIT, starts.note)
        stopSelf()
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        // Before anything that can fail: the PC opens the helper's screens with this key next.
        ScreenKey.remember(this, intent)
        try {
            startForeground(1, notification())
        } catch (_: IllegalStateException) {
            // Android 12 and later refuse after the day's time is used up, until the helper is
            // opened on the phone. Said to the PC through the note, not by ending the helper.
            note(TIME_LIMIT, intent?.getStringExtra("note"))
            stopSelf()
            return START_NOT_STICKY
        }
        // Made by the app, so the PC's `adb push` of message attachments lands in a folder it can read.
        getExternalFilesDir("in")
        when (
            starts.start(
                intent?.getStringExtra("token"),
                intent?.getStringExtra("proof"),
                intent?.getStringExtra("note"),
            )
        ) {
            Starts.Then.SERVE -> thread { serve() }
            Starts.Then.SERVING -> {}
            Starts.Then.STOP -> {
                if (starts.isTimedOut) note(TIME_LIMIT, intent?.getStringExtra("note"))
                stopSelf()
            }
        }
        return START_NOT_STICKY
    }

    private fun notification(): Notification {
        val builder = if (Build.VERSION.SDK_INT >= 26) {
            getSystemService(NotificationManager::class.java).createNotificationChannel(
                NotificationChannel("bridge", "Connected to computer", NotificationManager.IMPORTANCE_LOW),
            )
            Notification.Builder(this, "bridge")
        } else {
            @Suppress("DEPRECATION")
            Notification.Builder(this)
        }
        return builder
            .setSmallIcon(R.drawable.ic_notification)
            .setContentTitle("Phone Backup is connected to your computer")
            .build()
    }

    /** Where the PC reads why the helper is not listening; it asks only when hello gets no answer. */
    private fun stateFile() = getExternalFilesDir(null)?.let { File(it, "state") }

    private fun note(why: String, noteId: String?) {
        try {
            stateFile()?.writeText(noteLine(why, noteId))
        } catch (_: IOException) {
        }
    }

    private fun serve() {
        // A note from an earlier start must not explain this one.
        stateFile()?.let(::clearState)
        try {
            ServerSocket(PORT, 1, InetAddress.getByName("127.0.0.1")).use { listening ->
                server = listening
                listening.soTimeout = IDLE_MS
                while (!starts.isTimedOut) {
                    val socket = try {
                        listening.accept()
                    } catch (_: SocketTimeoutException) {
                        // Nothing else stops the service if the PC disappears; a PC still connected keeps it.
                        if (starts.busy) continue else break
                    }
                    // Each on its own thread, so one that says nothing cannot keep the PC waiting.
                    starts.accepted(socket)
                    thread { connection(socket, listening) }
                }
            }
        } catch (_: BindException) {
            // Another app holds the port. Without this note the PC could only say "unlock the phone".
            note("port_in_use", starts.note)
        } catch (_: IOException) {
            // Closed after the PC's bye, or by Android: the PC starts the service again if it still needs it.
        } finally {
            // A start that came while this was ending is a PC about to connect: it must find a listener.
            server = null
            if (starts.stoppedListening()) thread { serve() } else stopSelf()
        }
    }

    /** Serves one connection; once its PC says bye, the listener stops too. */
    private fun connection(socket: Socket, listening: ServerSocket) {
        val bye = try {
            socket.use { !handle(it) }
        } catch (_: IOException) {
            // Dropped, or closed by a newer start or connection.
            false
        } finally {
            starts.ended(socket)
        }
        if (bye) {
            try {
                listening.close()
            } catch (_: IOException) {
            }
        }
    }

    /** Runs one connection. Returns false once the PC says bye. */
    private fun handle(socket: Socket): Boolean {
        // Another app on the phone that connects and says nothing must not hold a thread for long.
        socket.soTimeout = HELLO_MS
        val reader = socket.getInputStream().bufferedReader()
        val writer = socket.getOutputStream().bufferedWriter()
        val protocol = Protocol(androidPhone, starts.token, starts.proof) { message, flush -> writer.send(message, flush) }
        return protocol.connection(reader) {
            if (starts.greeted(socket)) {
                socket.soTimeout = IDLE_MS
                true
            } else {
                false
            }
        }
    }

    /** The phone as the protocol sees it: Android's providers and settings. */
    private val androidPhone = object : Phone {
        override fun about(): JSONObject = JSONObject()
            .put("app", BuildConfigVersion)
            .put("sdk", Build.VERSION.SDK_INT)
            .put("perms", JSONObject()
                .put("contacts", granted(Manifest.permission.READ_CONTACTS))
                .put("sms", granted(Manifest.permission.READ_SMS))
                .put("calllog", granted(Manifest.permission.READ_CALL_LOG))
                .put("calendar", granted(Manifest.permission.READ_CALENDAR)))

        override fun list(kind: String, each: (JSONObject) -> Unit): Boolean {
            when (kind) {
                "contacts" -> {
                    val groups = userGroups()
                    rows(
                        ContactsContract.Data.CONTENT_URI,
                        arrayOf("contact_id", "raw_contact_id", "mimetype", "display_name", "is_primary", "is_super_primary") +
                            (1..15).map { "data$it" },
                        // A photo row's thumbnail.
                        bytes = setOf("data15"),
                    ) { each(withGroupTitle(it, groups)) }
                }
                "sms" -> listSms(each)
                "calllog" -> rows(CallLog.Calls.CONTENT_URI, CALL_FIELDS + arrayOf("new", "is_read"), each = each)
                "calendar" -> {
                    val reminders = reminders()
                    rows(
                        CalendarContract.Events.CONTENT_URI,
                        EVENT_FIELDS + arrayOf(
                            "hasAlarm", "calendar_id", "calendar_displayName", "account_name", "account_type",
                            // So the PC can leave out deleted and cancelled events, and the single
                            // changed or cancelled occurrences of a repeating one.
                            "deleted", "eventStatus", "original_id", "original_sync_id",
                            // Only to find the event's reminders; another phone's ids mean nothing.
                            "_id",
                        ),
                    ) { event ->
                        val id = event.remove("_id")
                        reminders[id]?.let { event.put("reminders", it) }
                        each(event)
                    }
                }
                "mms" -> listMms(each)
                else -> return false
            }
            return true
        }

        override fun openPart(part: Long) = contentResolver.openInputStream(Uri.parse("content://mms/part/$part"))

        override fun isMessagesApp() = Telephony.Sms.getDefaultSmsPackage(this@BridgeService) == packageName

        override fun dropHalfAddedMms() {
            contentResolver.delete(Telephony.Mms.CONTENT_URI, "tr_id=?", arrayOf(PENDING))
        }

        override fun add(kind: String, item: JSONObject): Boolean = when (kind) {
            "contacts" -> addContact(item)
            "calllog" -> contentResolver.insert(CallLog.Calls.CONTENT_URI, callRow(item).toValues()) != null
            "calendar" -> addEvent(item)
            // Works only while the helper is the phone's messages app; the provider files it by number.
            "sms" -> contentResolver.insert(Telephony.Sms.CONTENT_URI, smsRow(item).toValues()).added()
            "mms" -> addMms(item)
            else -> false
        }

        override fun messagesApp(): JSONObject {
            val current = Telephony.Sms.getDefaultSmsPackage(this@BridgeService)
            return JSONObject()
                .put("default", current == packageName)
                .put("package", current ?: "")
                .put("name", current?.let { label(it) } ?: "")
                // How the user answered the PC's last request to become the messages app.
                .put("request", MainActivity.answer)
        }
    }

    private fun granted(permission: String) = checkSelfPermission(permission) == PackageManager.PERMISSION_GRANTED

    /** Each row at `uri`, its text and number columns as text; empty ones are left out. */
    private fun rows(uri: Uri, columns: Array<String>, bytes: Set<String> = emptySet(), each: (JSONObject) -> Unit) {
        rowsOf(uri, columns).use { eachRow(it, bytes, each) }
    }

    /**
     * The contact groups the user made, by id. A phone that will not tell is listed without
     * them: the contacts themselves still matter more.
     */
    private fun userGroups(): Map<String, String> = try {
        rowsOf(
            ContactsContract.Groups.CONTENT_URI,
            arrayOf("_id", "title", "system_id", "deleted"),
        ).use { userGroups(it) }
    } catch (_: Exception) {
        emptyMap()
    }

    /**
     * Texts with the SIM each was on; a phone whose provider lacks that column is listed without
     * it. Asked for a stretch of dates at a time (see [datePages]); a phone that will not give the
     * dates alone is asked for all at once.
     */
    private fun listSms(each: (JSONObject) -> Unit) {
        val pages = try {
            rowsOf(Telephony.Sms.CONTENT_URI, arrayOf("date")).use { datePages(it) }
        } catch (_: Exception) {
            listOf(DatePage())
        }
        listedRows(SMS_LIST_FIELDS, SMS_FIELDS, { columns, row ->
            for (page in pages) {
                rowsOf(Telephony.Sms.CONTENT_URI, columns, page.where, page.args).use { rows ->
                    eachRow(rows) { if (page.holds(it)) row(it) }
                }
            }
        }, each)
    }

    /** Every event's reminders, by the event's id; none when the phone will not tell. */
    private fun reminders(): Map<String, JSONArray> = try {
        rowsOf(
            CalendarContract.Reminders.CONTENT_URI,
            arrayOf("event_id", "minutes", "method"),
        ).use { tablesByKey(it, arrayOf("minutes", "method")) }
    } catch (_: Exception) {
        emptyMap()
    }

    /**
     * Picture messages in the shape the PC restores them, without attachment bytes: what tells a
     * restored one from one already on the phone, and its `_id`, by which a backup files its
     * senders. {"_id", "date", "msg_box", "sub", "addresses":
     * [{"address", "type"}], "parts": [{"ct", "cl", "text"}]}.
     */
    private fun listMms(each: (JSONObject) -> Unit) {
        // Every message's parts in one query; a phone that refuses it is asked message by message.
        // Android has no such query for the people, so they are asked message by message.
        val allParts = try {
            rowsOf(Uri.parse("content://mms/part"), arrayOf("mid") + PART_COLUMNS).use { tablesByKey(it, PART_COLUMNS) }
        } catch (_: Exception) {
            null
        }
        rowsOf(Telephony.Mms.CONTENT_URI, arrayOf("_id", "date", "msg_box", "sub", "tr_id")).use { rows ->
            while (rows.moveToNext()) {
                // A half-added one of ours is removed before the next insert, not counted as there.
                if (rows.getString(4) == PENDING) continue
                val mid = rows.getString(0)
                val item = JSONObject()
                    .put("_id", mid)
                    .put("date", rows.getString(1) ?: "")
                    .put("msg_box", rows.getString(2) ?: "")
                    .put("sub", rows.getString(3) ?: "")
                    .put("addresses", table(Uri.parse("content://mms/$mid/addr"), arrayOf("address", "type")))
                    .put("parts", allParts?.let { it[mid] ?: JSONArray() } ?: table(Uri.parse("content://mms/$mid/part"), PART_COLUMNS))
                each(item)
            }
        }
    }

    /**
     * The rows at `uri`, or those `where` fits. A provider that gives no rows at all (one that is
     * missing or disabled) throws, so the request fails with `query_failed` and is never read as
     * "nothing there".
     */
    private fun rowsOf(uri: Uri, columns: Array<String>, where: String? = null, args: Array<String>? = null): Cursor =
        contentResolver.query(uri, columns, where, args, null)
            ?: throw IllegalStateException("no answer from $uri")

    /** The text `columns` of every row at `uri`, as a list of objects. */
    private fun table(uri: Uri, columns: Array<String>) = rowsOf(uri, columns).use { table(it, columns) }

    /** The values as the providers take them. */
    private fun Map<String, Any?>.toValues() = ContentValues().apply {
        for ((key, value) in this@toValues) {
            when (value) {
                null -> putNull(key)
                is Int -> put(key, value)
                is Long -> put(key, value)
                else -> put(key, value.toString())
            }
        }
    }

    /** One raw contact in the phone's own (local) account, with every detail the PC sends. */
    private fun addContact(item: JSONObject): Boolean {
        val rows = contactRows(item) ?: return false
        // A group the phone will not make leaves the contact out of it, not off the phone.
        val values = contactValues(rows) { title ->
            try { groupId(title) } catch (_: Exception) { null }
        } ?: return false
        val ops = arrayListOf(
            ContentProviderOperation.newInsert(ContactsContract.RawContacts.CONTENT_URI)
                .withValue(ContactsContract.RawContacts.ACCOUNT_TYPE, null)
                .withValue(ContactsContract.RawContacts.ACCOUNT_NAME, null)
                .build(),
        )
        for (row in values) {
            val op = ContentProviderOperation.newInsert(ContactsContract.Data.CONTENT_URI)
                .withValueBackReference(ContactsContract.Data.RAW_CONTACT_ID, 0)
            for ((key, value) in row) op.withValue(key, value)
            ops += op.build()
        }
        contentResolver.applyBatch(ContactsContract.AUTHORITY, ops)
        return true
    }

    /**
     * The id of the group called `title` in the phone's own (local) account, where restored
     * contacts go: Android puts a contact only in a group of its own account. Made when missing.
     */
    private fun groupId(title: String): Long? {
        val found = contentResolver.query(
            ContactsContract.Groups.CONTENT_URI,
            arrayOf("_id"),
            "title=? AND account_type IS NULL AND account_name IS NULL AND deleted=0",
            arrayOf(title),
            null,
        )?.use { if (it.moveToFirst()) it.getLong(0) else null }
        return found ?: contentResolver.insert(
            ContactsContract.Groups.CONTENT_URI,
            ContentValues().apply {
                put("title", title)
                putNull("account_type")
                putNull("account_name")
                put("group_visible", 1)
            },
        )?.lastPathSegment?.toLongOrNull()
    }

    private var calendarId: Long? = null

    /** A local calendar of its own: Android lets no app write into a Google account's calendar. */
    private fun restoredCalendar(): Long {
        calendarId?.let { return it }
        val account = "Phone Backup"
        contentResolver.query(
            CalendarContract.Calendars.CONTENT_URI,
            arrayOf("_id"),
            "account_type=? AND account_name=?",
            arrayOf(CalendarContract.ACCOUNT_TYPE_LOCAL, account),
            null,
        )?.use { if (it.moveToFirst()) return it.getLong(0).also { found -> calendarId = found } }
        val uri = CalendarContract.Calendars.CONTENT_URI.buildUpon()
            .appendQueryParameter(CalendarContract.CALLER_IS_SYNCADAPTER, "true")
            .appendQueryParameter("account_name", account)
            .appendQueryParameter("account_type", CalendarContract.ACCOUNT_TYPE_LOCAL)
            .build()
        val calendar = ContentValues().apply {
            put("account_name", account)
            put("account_type", CalendarContract.ACCOUNT_TYPE_LOCAL)
            put("name", "phone_backup")
            put("calendar_displayName", "Restored by Phone Backup")
            put("calendar_color", 0xFF2E7D32.toInt())
            put("calendar_access_level", CalendarContract.Calendars.CAL_ACCESS_OWNER)
            put("ownerAccount", account)
            put("visible", 1)
            put("sync_events", 1)
            put("calendar_timezone", TimeZone.getDefault().id)
        }
        val id = contentResolver.insert(uri, calendar)?.lastPathSegment?.toLong() ?: error("no calendar")
        calendarId = id
        return id
    }

    private fun addEvent(item: JSONObject): Boolean {
        val reminders = eventReminders(item)
        val event = eventRow(item, TimeZone.getDefault().id, reminders) ?: return false
        val values = event.toValues()
        values.put("calendar_id", restoredCalendar())
        val id = contentResolver.insert(CalendarContract.Events.CONTENT_URI, values).addedId() ?: return false
        for (reminder in reminders) {
            // A reminder the phone refuses leaves the event without it, not off the calendar.
            try {
                contentResolver.insert(
                    CalendarContract.Reminders.CONTENT_URI,
                    reminder.toValues().apply { put("event_id", id.toLong()) },
                )
            } catch (_: Exception) {
            }
        }
        return true
    }

    /** A picture message, its people and its parts. Attachments wait in files/in, put there by the PC. */
    private fun addMms(item: JSONObject): Boolean {
        val addresses = item.optJSONArray("addresses") ?: JSONArray()
        val parts = item.optJSONArray("parts") ?: JSONArray()
        val people = (0 until addresses.length())
            .mapNotNull { addresses.optJSONObject(it) }
            .filter { it.optString("address").let { a -> a.isNotEmpty() && a != "insert-address-token" } }
        val date = item.optString("date").toLongOrNull() ?: return false
        if (people.isEmpty()) return false
        val inbox = getExternalFilesDir("in") ?: return false
        val files = (0 until parts.length()).mapNotNull { parts.optJSONObject(it)?.optString("file") }.filter { it.isNotEmpty() }
        // A message must not come back without one of its pictures, nor with a file from outside the inbox.
        if (files.any { inboxFile(inbox, it)?.isFile != true }) return false
        // Outbox messages come back as failed, so no messages app sends them again.
        val box = mmsBox(item.optString("msg_box").toIntOrNull() ?: 1)
        val message = ContentValues().apply {
            put("thread_id", Telephony.Threads.getOrCreateThreadId(this@BridgeService, people.map { it.optString("address") }.toSet()))
            put("date", date)
            put("msg_box", box)
            put("read", 1)
            put("seen", 1)
            put("ct_t", "application/vnd.wap.multipart.related")
            // 132 is a received message, 128 a sent one.
            put("m_type", if (box == 1) 132 else 128)
            put("v", 18)
            put("text_only", if (files.isEmpty()) 1 else 0)
            put("tr_id", PENDING)
            item.optString("sub").takeIf { it.isNotEmpty() }?.let {
                put("sub", it)
                put("sub_cs", 106)
            }
        }
        val uri = contentResolver.insert(Telephony.Mms.CONTENT_URI, message) ?: return false
        val mid = uri.addedId() ?: return false
        try {
            for (person in people) {
                contentResolver.insert(Uri.parse("content://mms/$mid/addr"), ContentValues().apply {
                    put("msg_id", mid)
                    put("address", person.optString("address"))
                    put("type", person.optString("type").toIntOrNull() ?: 151)
                    put("charset", 106)
                }) ?: error("no address")
            }
            for (i in 0 until parts.length()) {
                val part = parts.optJSONObject(i) ?: continue
                val name = part.optString("cl")
                val row = ContentValues().apply {
                    put("mid", mid)
                    put("ct", part.optString("ct"))
                    put("cl", name)
                    put("name", name)
                    put("cid", "<$name>")
                }
                val file = part.optString("file")
                if (file.isEmpty()) {
                    row.put("text", part.optString("text"))
                    row.put("chset", 106)
                }
                val saved = contentResolver.insert(Uri.parse("content://mms/$mid/part"), row) ?: error("no part")
                if (file.isNotEmpty()) {
                    contentResolver.openOutputStream(saved)?.use { out ->
                        (inboxFile(inbox, file) ?: error("not in the inbox")).inputStream().use { it.copyTo(out) }
                    } ?: error("no part file")
                }
            }
            val done = ContentValues().apply { putNull("tr_id") }
            if (contentResolver.update(uri, done, null, null) < 1) error("still pending")
        } catch (_: Exception) {
            contentResolver.delete(uri, null, null)
            return false
        }
        return true
    }

    private fun label(pkg: String): String = try {
        packageManager.getApplicationLabel(packageManager.getApplicationInfo(pkg, 0)).toString()
    } catch (_: PackageManager.NameNotFoundException) {
        pkg
    }

    private val BuildConfigVersion: String
        get() = packageManager.getPackageInfo(packageName, 0).versionName ?: ""

    private fun BufferedWriter.send(message: JSONObject, flush: Boolean) {
        write(message.toString())
        newLine()
        if (flush) flush()
    }
}

/** The row ID Android gave a real insert, or null for a null URI or a refusal (row 0). */
internal fun Uri?.addedId(): String? = this?.lastPathSegment?.takeIf { lastPathSegmentAdded(it) }

/** A row Android really added: a refused message write still answers, with row 0. */
internal fun Uri?.added(): Boolean = addedId() != null

/** Whether an insert's last path segment names a row rather than a refusal. */
internal fun lastPathSegmentAdded(segment: String?): Boolean = segment != null && segment != "0"

/** The line the state file holds: why the helper stopped, tagged with this start's note ID when known. */
internal fun noteLine(why: String, noteId: String?): String =
    if (noteId.isNullOrEmpty()) "$why\n" else "$why $noteId\n"

/** Removes an earlier note, or empties it when it cannot be removed, so it cannot explain this start. */
internal fun clearState(state: File) {
    if (state.exists() && !state.delete()) {
        try {
            state.writeText("")
        } catch (_: IOException) {
        }
    }
}

/**
 * The attachment called `name` in `inbox`, or null when the name is not a plain file name there:
 * a name with a folder in it, or one that leads out of the inbox, must not let a doctored backup
 * copy one of this app's own files into a message.
 */
internal fun inboxFile(inbox: File, name: String, isLink: (File) -> Boolean = ::isLink): File? {
    if (name.isEmpty() || name == "." || name == ".." || name.contains('/') || name.contains('\\') || name.contains('\u0000')) return null
    val file = File(inbox, name)
    // A link is refused outright: on some systems the canonical path does not follow it.
    if (isLink(file)) return null
    return file.takeIf { it.canonicalFile.parentFile == inbox.canonicalFile }
}

/**
 * Removes every file in `inbox`. A link is removed itself, never what it points to, and a folder
 * is left alone: the PC only ever puts plain files there.
 */
internal fun emptyInbox(inbox: File, isLink: (File) -> Boolean = ::isLink) {
    for (file in inbox.listFiles() ?: return) {
        if (isLink(file) || !file.isDirectory) file.delete()
    }
}

/**
 * Whether `file` is a link. Asked with lstat, which every Android this helper runs on has:
 * java.nio.file only came with Android 8, and on Android 6 and 7 calling it ends the helper.
 */
internal fun isLink(file: File): Boolean = try {
    OsConstants.S_ISLNK(Os.lstat(file.path).st_mode)
} catch (_: ErrnoException) {
    false
}
