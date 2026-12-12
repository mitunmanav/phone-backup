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
import java.io.Reader
import java.net.BindException
import java.net.InetAddress
import java.net.ServerSocket
import java.net.Socket
import java.security.MessageDigest
import java.util.TimeZone
import org.json.JSONArray
import org.json.JSONException
import org.json.JSONObject
import kotlin.concurrent.thread

private const val PORT = 47621
private const val PROTO = 1
private const val IDLE_MS = 10 * 60 * 1000
/** How long a new connection has to say hello: the PC does at once, and the helper serves one at a time. */
private const val HELLO_MS = 10 * 1000
private const val MAX_LINE_CHARS = 64 * 1024
/** Marks a picture message this app is still adding; the mark goes once all its parts are in. */
private const val PENDING = "phonebackup-pending"
/** The note the PC reads when Android stopped the helper for its daily time limit. */
private const val TIME_LIMIT = "time_limit"

/** Answers the PC over a loopback socket that adb forwards. See docs/android-design.md section 3. */
class BridgeService : Service() {
    @Volatile private var token: String? = null
    /** Said back in hello, so the PC knows it reached this app and not another one on the port. */
    @Volatile private var proof: String? = null
    /** Guards `serving` and `startedAgain`: starts come on the main thread, the end of serve() on its own. */
    private val lock = Any()
    private var serving = false
    /** A start came while serve() was running and no connection has come since: serve again if it ends. */
    private var startedAgain = false
    /** The listening socket and the PC's connection, closed when Android says time is up. */
    @Volatile private var server: ServerSocket? = null
    @Volatile private var client: Socket? = null
    /** Set once Android's time limit for this kind of service has passed: no more serving. */
    @Volatile private var timedOut = false

    override fun onBind(intent: Intent?) = null

    /**
     * Android 15 and later give a data-sync service 6 hours a day. When they pass, the service
     * must stop at once, or Android ends the helper with an error. The PC sees its connection
     * close and says so.
     */
    override fun onTimeout(startId: Int, fgsType: Int) {
        timedOut = true
        synchronized(lock) { startedAgain = false }
        try {
            client?.close()
            server?.close()
        } catch (_: IOException) {
        }
        note(TIME_LIMIT)
        stopSelf()
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        try {
            startForeground(1, notification())
        } catch (_: IllegalStateException) {
            // Android 12 and later refuse after the day's time is used up, until the helper is
            // opened on the phone. Said to the PC through the note, not by ending the helper.
            note(TIME_LIMIT)
            stopSelf()
            return START_NOT_STICKY
        }
        token = intent?.getStringExtra("token")
        proof = intent?.getStringExtra("proof")
        // Made by the app, so the PC's `adb push` of message attachments lands in a folder it can read.
        getExternalFilesDir("in")
        if (token.isNullOrEmpty() || timedOut) {
            stopSelf()
            return START_NOT_STICKY
        }
        synchronized(lock) {
            if (serving) {
                startedAgain = true
            } else {
                serving = true
                thread { serve() }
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

    private fun note(why: String) {
        try {
            stateFile()?.writeText("$why\n")
        } catch (_: IOException) {
        }
    }

    private fun serve() {
        // A note from an earlier start must not explain this one.
        stateFile()?.delete()
        try {
            ServerSocket(PORT, 1, InetAddress.getByName("127.0.0.1")).use { listening ->
                server = listening
                // Nothing else stops the service if the PC disappears.
                listening.soTimeout = IDLE_MS
                var open = !timedOut
                while (open) open = listening.accept().use {
                    client = it
                    synchronized(lock) { startedAgain = false }
                    handle(it)
                }
            }
        } catch (_: BindException) {
            // Another app holds the port. Without this note the PC could only say "unlock the phone".
            note("port_in_use")
        } catch (_: IOException) {
            // A timeout or a dropped connection: the PC starts the service again if it still needs it.
        } finally {
            // A start that came while this was ending is a PC about to connect: it must find a listener.
            server = null
            client = null
            synchronized(lock) {
                if (startedAgain && !timedOut) {
                    startedAgain = false
                    thread { serve() }
                } else {
                    serving = false
                    stopSelf()
                }
            }
        }
    }

    /** Runs one connection. Returns false once the PC says bye. */
    private fun handle(socket: Socket): Boolean {
        // Another app on the phone that connects and says nothing must not hold the helper for long.
        socket.soTimeout = HELLO_MS
        val reader = socket.getInputStream().bufferedReader()
        val writer = socket.getOutputStream().bufferedWriter()
        // A connection that says nothing in time, or drops before hello, is closed on its own;
        // the helper keeps listening for the PC.
        val line = try {
            reader.readLimitedLine()
        } catch (_: IOException) {
            return true
        }
        val first = parse(line) ?: return true
        val id = first.opt("id")
        if (first.optString("op") != "hello" || !tokenMatches(first.optString("token"))) {
            writer.send(JSONObject().put("id", id).put("ok", false).put("error", "bad_token"))
            return true
        }
        writer.send(hello(id))
        socket.soTimeout = IDLE_MS
        while (true) {
            val request = parse(reader.readLimitedLine()) ?: return true
            if (request.optString("op") == "bye") {
                writer.send(JSONObject().put("id", request.opt("id")).put("ok", true))
                return false
            }
            answer(request, writer)
        }
    }

    /** Null at the end of the stream or past the limit, so another app on the phone cannot exhaust memory. */
    private fun Reader.readLimitedLine(): String? {
        val line = StringBuilder()
        while (line.length <= MAX_LINE_CHARS) {
            val char = read()
            if (char == '\n'.code) return line.toString()
            if (char < 0) return null
            line.append(char.toChar())
        }
        return null
    }

    private fun parse(line: String?): JSONObject? = try {
        line?.let { JSONObject(it) }
    } catch (_: JSONException) {
        null
    }

    private fun tokenMatches(sent: String): Boolean {
        val expected = token ?: return false
        return MessageDigest.isEqual(sent.toByteArray(), expected.toByteArray())
    }

    private fun hello(id: Any?) = JSONObject()
        .put("id", id)
        .put("ok", true)
        .put("app", BuildConfigVersion)
        .put("proto", PROTO)
        .put("proof", proof ?: "")
        .put("sdk", Build.VERSION.SDK_INT)
        .put("perms", JSONObject()
            .put("contacts", granted(Manifest.permission.READ_CONTACTS))
            .put("sms", granted(Manifest.permission.READ_SMS))
            .put("calllog", granted(Manifest.permission.READ_CALL_LOG))
            .put("calendar", granted(Manifest.permission.READ_CALENDAR)))

    private fun granted(permission: String) = checkSelfPermission(permission) == PackageManager.PERMISSION_GRANTED

    private fun answer(request: JSONObject, writer: BufferedWriter) {
        val id = request.opt("id")
        try {
            when (request.optString("op")) {
                "list" -> when (request.optString("kind")) {
                    "contacts" -> list(
                        id,
                        ContactsContract.Data.CONTENT_URI,
                        arrayOf("contact_id", "raw_contact_id", "mimetype", "display_name", "is_primary", "is_super_primary") +
                            (1..15).map { "data$it" },
                        writer,
                    )
                    "sms" -> list(
                        id,
                        Telephony.Sms.CONTENT_URI,
                        arrayOf("address", "date", "date_sent", "read", "seen", "type", "status", "subject", "body", "locked"),
                        writer,
                    )
                    "calllog" -> list(
                        id,
                        CallLog.Calls.CONTENT_URI,
                        arrayOf("number", "name", "date", "duration", "type", "new", "is_read", "presentation", "features"),
                        writer,
                    )
                    "calendar" -> list(
                        id,
                        CalendarContract.Events.CONTENT_URI,
                        arrayOf(
                            "title", "dtstart", "dtend", "allDay", "eventLocation", "description", "rrule",
                            "duration", "eventTimezone", "eventEndTimezone", "rdate", "exrule", "exdate",
                            "availability", "accessLevel", "hasAlarm", "calendar_id", "calendar_displayName",
                            "account_name", "account_type",
                            // So the PC can leave out deleted and cancelled events, and the single
                            // changed or cancelled occurrences of a repeating one.
                            "deleted", "eventStatus", "original_id", "original_sync_id",
                        ),
                        writer,
                    )
                    "mms" -> listMms(id, writer)
                    else -> writer.send(error(id, "unknown_kind"))
                }
                "insert" -> insert(id, request.optString("kind"), request.optJSONArray("items") ?: JSONArray(), writer)
                "sms_role" -> {
                    val current = Telephony.Sms.getDefaultSmsPackage(this)
                    writer.send(JSONObject()
                        .put("id", id)
                        .put("ok", true)
                        .put("default", current == packageName)
                        .put("package", current ?: "")
                        .put("name", current?.let { label(it) } ?: "")
                        // How the user answered the PC's last request to become the messages app.
                        .put("request", MainActivity.answer))
                }
                else -> writer.send(error(id, "unknown_op"))
            }
        } catch (_: SecurityException) {
            writer.send(error(id, "permission_denied"))
        } catch (_: IllegalArgumentException) {
            // A column this Android version lacks. Answering keeps the helper alive for the other
            // lists; the PC reads this one the older way.
            writer.send(error(id, "query_failed"))
        } catch (e: IOException) {
            // The connection itself failed: nothing can be answered.
            throw e
        } catch (_: Exception) {
            // Any other provider failure ends only this request, not the helper.
            writer.send(error(id, "query_failed"))
        }
    }

    private fun error(id: Any?, code: String) = JSONObject().put("id", id).put("ok", false).put("error", code)

    private fun list(id: Any?, uri: Uri, columns: Array<String>, writer: BufferedWriter) {
        var count = 0
        rowsOf(uri, columns).use { rows ->
            while (rows.moveToNext()) {
                val item = JSONObject()
                for (column in 0 until rows.columnCount) {
                    // shortcut: photos are left out because bytes do not travel in JSON, add them with `adb pull` (section 3.3) when restore needs them.
                    if (rows.getType(column) !in listOf(Cursor.FIELD_TYPE_NULL, Cursor.FIELD_TYPE_BLOB)) {
                        item.put(rows.getColumnName(column), rows.getString(column))
                    }
                }
                // Sent together: the writer's buffer goes out when full and at the end.
                writer.send(JSONObject().put("id", id).put("item", item), flush = false)
                count++
            }
        }
        writer.send(JSONObject().put("id", id).put("end", true).put("count", count))
    }

    /**
     * Picture messages in the shape the PC restores them, without attachment bytes: what tells a
     * restored one from one already on the phone. {"date", "msg_box", "sub", "addresses":
     * [{"address", "type"}], "parts": [{"ct", "cl", "text"}]}.
     */
    private fun listMms(id: Any?, writer: BufferedWriter) {
        var count = 0
        rowsOf(Telephony.Mms.CONTENT_URI, arrayOf("_id", "date", "msg_box", "sub", "tr_id")).use { rows ->
            while (rows.moveToNext()) {
                // A half-added one of ours is removed before the next insert, not counted as there.
                if (rows.getString(4) == PENDING) continue
                val mid = rows.getString(0)
                val item = JSONObject()
                    .put("date", rows.getString(1) ?: "")
                    .put("msg_box", rows.getString(2) ?: "")
                    .put("sub", rows.getString(3) ?: "")
                    .put("addresses", table(Uri.parse("content://mms/$mid/addr"), arrayOf("address", "type")))
                    .put("parts", table(Uri.parse("content://mms/$mid/part"), arrayOf("ct", "cl", "text")))
                writer.send(JSONObject().put("id", id).put("item", item))
                count++
            }
        }
        writer.send(JSONObject().put("id", id).put("end", true).put("count", count))
    }

    /**
     * The rows at `uri`. A provider that gives no rows at all (one that is missing or disabled)
     * throws, so the request fails with `query_failed` and is never read as "nothing there".
     */
    private fun rowsOf(uri: Uri, columns: Array<String>): Cursor =
        contentResolver.query(uri, columns, null, null, null)
            ?: throw IllegalStateException("no answer from $uri")

    /** The text `columns` of every row at `uri`, as a list of objects. */
    private fun table(uri: Uri, columns: Array<String>) = JSONArray().apply {
        rowsOf(uri, columns).use { rows ->
            while (rows.moveToNext()) {
                val row = JSONObject()
                for (column in columns.indices) {
                    if (rows.getType(column) != Cursor.FIELD_TYPE_BLOB) row.put(columns[column], rows.getString(column) ?: "")
                }
                put(row)
            }
        }
    }

    /** Adds each item on its own, so one bad item fails alone. The PC sends only what the phone lacks. */
    private fun insert(id: Any?, kind: String, items: JSONArray, writer: BufferedWriter) {
        // Android quietly drops messages from any other app while still answering as if added.
        if ((kind == "sms" || kind == "mms") && Telephony.Sms.getDefaultSmsPackage(this) != packageName) {
            return writer.send(error(id, "not_default_sms"))
        }
        val add: (JSONObject) -> Boolean = when (kind) {
            "contacts" -> this::addContact
            "calllog" -> this::addCall
            "calendar" -> this::addEvent
            "sms" -> this::addSms
            "mms" -> this::addMms
            else -> return writer.send(error(id, "unknown_kind"))
        }
        // A picture message this app was still adding when it was stopped is half there: remove it.
        if (kind == "mms") {
            try {
                contentResolver.delete(Telephony.Mms.CONTENT_URI, "tr_id=?", arrayOf(PENDING))
            } catch (_: Exception) {
                // Left for the next restore to try; the messages are still added.
            }
        }
        var inserted = 0
        for (i in 0 until items.length()) {
            val ok = try {
                items.optJSONObject(i)?.let(add) ?: false
            } catch (_: Exception) {
                false
            }
            if (ok) inserted++
        }
        writer.send(JSONObject().put("id", id).put("ok", true).put("inserted", inserted).put("failed", items.length() - inserted))
    }

    /** The item's `keys` that it has, as text: the providers store them in their own types. */
    private fun values(item: JSONObject, vararg keys: String) = ContentValues().apply {
        for (key in keys) if (item.has(key) && !item.isNull(key)) put(key, item.optString(key))
    }

    /** One raw contact in the phone's own (local) account, with every detail the PC sends. */
    private fun addContact(item: JSONObject): Boolean {
        val rows = item.optJSONArray("rows") ?: return false
        val column = Regex("data[0-9]{1,2}|mimetype|is_primary|is_super_primary")
        val ops = arrayListOf(
            ContentProviderOperation.newInsert(ContactsContract.RawContacts.CONTENT_URI)
                .withValue(ContactsContract.RawContacts.ACCOUNT_TYPE, null)
                .withValue(ContactsContract.RawContacts.ACCOUNT_NAME, null)
                .build(),
        )
        for (i in 0 until rows.length()) {
            val row = rows.optJSONObject(i) ?: continue
            val op = ContentProviderOperation.newInsert(ContactsContract.Data.CONTENT_URI)
                .withValueBackReference(ContactsContract.Data.RAW_CONTACT_ID, 0)
            for (key in row.keys()) if (column.matches(key)) op.withValue(key, row.optString(key))
            ops += op.build()
        }
        contentResolver.applyBatch(ContactsContract.AUTHORITY, ops)
        return true
    }

    private fun addCall(item: JSONObject): Boolean {
        val call = values(item, "number", "name", "date", "duration", "type", "presentation", "features")
        // Old calls must not show up as new missed calls.
        call.put("new", 0)
        call.put("is_read", 1)
        return contentResolver.insert(CallLog.Calls.CONTENT_URI, call) != null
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
        val event = values(
            item, "title", "dtstart", "dtend", "allDay", "eventLocation", "description", "rrule", "duration",
            "eventTimezone", "eventEndTimezone", "rdate", "exrule", "exdate", "availability", "accessLevel",
        )
        event.put("calendar_id", restoredCalendar())
        // Reminders are not in backups.
        event.put("hasAlarm", 0)
        val allDay = item.optString("allDay") == "1"
        // Android keeps all-day events in UTC.
        if (allDay) event.put("eventTimezone", "UTC")
        if (!event.containsKey("eventTimezone")) event.put("eventTimezone", TimeZone.getDefault().id)
        val start = item.optString("dtstart").toLongOrNull() ?: return false
        val repeating = item.optString("rrule").isNotEmpty() || item.optString("rdate").isNotEmpty()
        val span = eventSpan(start, item.optString("dtend").toLongOrNull(), item.optString("duration"), allDay, repeating)
        // A repeating event needs a duration and no end; any other needs an end.
        event.remove("dtend")
        event.remove("duration")
        span.end?.let { event.put("dtend", it) }
        span.duration?.let { event.put("duration", it) }
        return contentResolver.insert(CalendarContract.Events.CONTENT_URI, event).added()
    }

    /** Works only while the helper is the phone's messages app; the provider files it by number. */
    private fun addSms(item: JSONObject): Boolean {
        val sms = values(item, "address", "date", "date_sent", "read", "seen", "type", "status", "subject", "body", "locked")
        if (!sms.containsKey("read")) sms.put("read", 1)
        if (!sms.containsKey("seen")) sms.put("seen", 1)
        // Outbox and queued messages come back as failed, so no messages app sends them again.
        item.optString("type").toIntOrNull()?.let { sms.put("type", smsType(it)) }
        return contentResolver.insert(Telephony.Sms.CONTENT_URI, sms).added()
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
        val uri = contentResolver.insert(Telephony.Mms.CONTENT_URI, message)
        if (!uri.added()) return false
        val mid = uri!!.lastPathSegment ?: return false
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

    /** A row Android really added: a refused message write still answers, with row 0. */
    private fun Uri?.added() = this != null && lastPathSegment.let { it != null && it != "0" }

    private fun label(pkg: String): String = try {
        packageManager.getApplicationLabel(packageManager.getApplicationInfo(pkg, 0)).toString()
    } catch (_: PackageManager.NameNotFoundException) {
        pkg
    }

    private val BuildConfigVersion: String
        get() = packageManager.getPackageInfo(packageName, 0).versionName ?: ""

    private fun BufferedWriter.send(message: JSONObject, flush: Boolean = true) {
        write(message.toString())
        newLine()
        if (flush) flush()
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
 * Whether `file` is a link. Asked with lstat, which every Android this helper runs on has:
 * java.nio.file only came with Android 8, and on Android 6 and 7 calling it ends the helper.
 */
internal fun isLink(file: File): Boolean = try {
    OsConstants.S_ISLNK(Os.lstat(file.path).st_mode)
} catch (_: ErrnoException) {
    false
}

/** Outbox (4) and queued (6) text messages as failed (5): kept, but never sent again. */
internal fun smsType(type: Int) = if (type == 4 || type == 6) 5 else type

/** An outbox (4) picture message as failed (5): kept, but never sent again. */
internal fun mmsBox(box: Int) = if (box == 4) 5 else box

/** When an event ends: `end` for a single event, `duration` (RFC 2445) for a repeating one. */
internal data class EventSpan(val end: Long?, val duration: String?)

/**
 * A single event needs an end and a repeating one a duration. Older backups lack one or the
 * other, so each is worked out from what is there: an hour, or a day for an all-day event, when
 * neither is.
 */
internal fun eventSpan(start: Long, end: Long?, duration: String, allDay: Boolean, repeating: Boolean): EventSpan {
    val length = end?.takeIf { it >= start }?.let { it - start }
        ?: durationMillis(duration)
        ?: if (allDay) 86_400_000L else 3_600_000L
    if (!repeating) return EventSpan(start + length, null)
    if (duration.isNotEmpty() && durationMillis(duration) != null) return EventSpan(null, duration)
    val text = if (allDay) "P${maxOf(1, length / 86_400_000)}D" else "P${length / 1000}S"
    return EventSpan(null, text)
}

/** An RFC 2445 duration such as P1D, PT1H or P3600S in milliseconds; null if it is not one. */
internal fun durationMillis(text: String): Long? {
    val parts = Regex("""[+]?P(?:(\d+)W)?(?:(\d+)D)?T?(?:(\d+)H)?(?:(\d+)M)?(?:(\d+)S)?""")
        .matchEntire(text.trim()) ?: return null
    if (parts.groupValues.drop(1).all { it.isEmpty() }) return null
    val (w, d, h, m, sec) = parts.groupValues.drop(1).map { it.toLongOrNull() ?: 0L }
    return ((((w * 7 + d) * 24 + h) * 60 + m) * 60 + sec) * 1000
}
