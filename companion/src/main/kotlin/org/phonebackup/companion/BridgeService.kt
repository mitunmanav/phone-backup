package org.phonebackup.companion

import android.Manifest
import android.annotation.SuppressLint
import android.annotation.TargetApi
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.app.WallpaperManager
import android.content.BroadcastReceiver
import android.content.ContentProviderOperation
import android.content.ContentResolver
import android.content.ContentUris
import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageManager
import android.database.Cursor
import android.net.Uri
import android.os.Build
import android.os.ParcelFileDescriptor
import android.provider.BlockedNumberContract
import android.provider.CalendarContract
import android.provider.CallLog
import android.provider.ContactsContract
import android.provider.Telephony
import android.telephony.SmsManager
import android.telephony.SubscriptionManager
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
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger
import org.json.JSONArray
import org.json.JSONObject
import kotlin.concurrent.thread

private const val PORT = 47621
private const val IDLE_MS = 10 * 60 * 1000
/** How long to wait for a text to go out: the phone may ask its user about it first. */
private const val SEND_WAIT_S = 90L
/** The columns of a contact's detail row the helper lists. */
private val CONTACT_LIST_COLUMNS =
    arrayOf("contact_id", "raw_contact_id", "mimetype", "display_name", "is_primary", "is_super_primary") + (1..15).map { "data$it" }
/** The columns of a picture message's part the helper lists. */
private val PART_COLUMNS = arrayOf("ct", "cl", "text")
/** Marks a picture message this app is still adding; the mark goes once all its parts are in. */
private const val PENDING = "phonebackup-pending"
/** The note the PC reads when Android stopped the helper for its daily time limit. */
private const val TIME_LIMIT = "time_limit"

/** Answers the PC over a loopback socket that adb forwards. See docs/android-design.md section 3. */
class BridgeService : Service() {
    /** The token, the proof and the connection each start from the PC changes. */
    private val starts = Starts()
    /** How many texts were sent, so each hears only its own answers. */
    private val sent = AtomicInteger()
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
        note(TIME_LIMIT)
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
            note(TIME_LIMIT)
            stopSelf()
            return START_NOT_STICKY
        }
        // Made by the app, so the PC's `adb push` of message attachments lands in a folder it can read.
        getExternalFilesDir("in")
        when (starts.start(intent?.getStringExtra("token"), intent?.getStringExtra("proof"))) {
            Starts.Then.SERVE -> thread { serve() }
            Starts.Then.SERVING -> {}
            Starts.Then.STOP -> stopSelf()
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
            note("port_in_use")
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
            socket.soTimeout = IDLE_MS
            starts.greeted(socket)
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
                        CONTACT_LIST_COLUMNS,
                        // A photo row's thumbnail.
                        bytes = setOf("data15"),
                    ) { each(withGroupTitle(it, groups)) }
                }
                "people" -> listPeople(each)
                "sms" -> listSms(SMS_LIST_FIELDS, SMS_FIELDS, each)
                "texts" -> listSms(SMS_LIST_FIELDS + TEXT_ID, SMS_FIELDS + TEXT_ID, each)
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
                "sims" -> listSims(each)
                // Only the messages app may read these: anything else is refused with a
                // SecurityException, which the PC hears as permission_denied.
                "blocked" -> if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.N) listBlocked(each)
                "wallpaper" -> if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.N) listWallpaper(each)
                else -> return false
            }
            return true
        }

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
            "blocked" -> Build.VERSION.SDK_INT >= Build.VERSION_CODES.N && addBlocked(item)
            "wallpaper" -> Build.VERSION.SDK_INT >= Build.VERSION_CODES.N && setWallpaper(item)
            else -> false
        }

        override fun change(op: String, kind: String, item: JSONObject): Boolean = when (op) {
            "update" -> updateContact(item)
            "delete" -> when (kind) {
                "sms" -> deleteMessage(Telephony.Sms.CONTENT_URI, item)
                "mms" -> deleteMessage(Telephony.Mms.CONTENT_URI, item)
                else -> deleteContact(item)
            }
            "join" -> joinContacts(item)
            else -> false
        }

        override fun send(to: String, body: String, sim: Int?) = sendText(to, body, sim)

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

    /** The numbers the user blocked, as typed and in international form. */
    @TargetApi(Build.VERSION_CODES.N)
    private fun listBlocked(each: (JSONObject) -> Unit) {
        rows(
            BlockedNumberContract.BlockedNumbers.CONTENT_URI,
            arrayOf(
                BlockedNumberContract.BlockedNumbers.COLUMN_ORIGINAL_NUMBER,
                BlockedNumberContract.BlockedNumbers.COLUMN_E164_NUMBER,
            ),
            each = each,
        )
    }

    @TargetApi(Build.VERSION_CODES.N)
    private fun addBlocked(item: JSONObject): Boolean {
        val number = item.optString(BlockedNumberContract.BlockedNumbers.COLUMN_ORIGINAL_NUMBER).trim()
        if (number.isEmpty()) return false
        val values = ContentValues().apply { put(BlockedNumberContract.BlockedNumbers.COLUMN_ORIGINAL_NUMBER, number) }
        return contentResolver.insert(BlockedNumberContract.BlockedNumbers.CONTENT_URI, values) != null
    }

    /**
     * The home and lock screen wallpapers, each copied to files/out for the PC to pull. None for a
     * moving or built-in wallpaper, which has no file; the lock screen's only when it differs.
     * Android 13 and newer refuse this to apps with a SecurityException.
     */
    @TargetApi(Build.VERSION_CODES.N)
    private fun listWallpaper(each: (JSONObject) -> Unit) {
        val out = getExternalFilesDir("out") ?: return
        val manager = WallpaperManager.getInstance(this)
        for ((which, flag) in listOf("home" to WallpaperManager.FLAG_SYSTEM, "lock" to WallpaperManager.FLAG_LOCK)) {
            val file = File(out, "wallpaper-$which")
            val size = manager.getWallpaperFile(flag)?.use { pfd ->
                ParcelFileDescriptor.AutoCloseInputStream(pfd.dup()).use { input ->
                    file.outputStream().use { input.copyTo(it) }
                }
            } ?: continue
            each(JSONObject().put("which", which).put("file", file.absolutePath).put("size", size))
        }
    }

    /** Sets the home or lock screen wallpaper from a file the PC put in files/in, then removes it. */
    @TargetApi(Build.VERSION_CODES.N)
    private fun setWallpaper(item: JSONObject): Boolean {
        val inbox = getExternalFilesDir("in") ?: return false
        val file = inboxFile(inbox, item.optString("file"))?.takeIf { it.isFile } ?: return false
        val flag = if (item.optString("which") == "lock") WallpaperManager.FLAG_LOCK else WallpaperManager.FLAG_SYSTEM
        val set = file.inputStream().use { WallpaperManager.getInstance(this).setStream(it, null, true, flag) }
        file.delete()
        return set != 0
    }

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

    /** Texts with the SIM each was on; a phone whose provider lacks that column is listed with the `fallback` columns. */
    private fun listSms(columns: Array<String>, fallback: Array<String>, each: (JSONObject) -> Unit) {
        listedRows(columns, fallback, { asked, row -> rows(Telephony.Sms.CONTENT_URI, asked, each = row) }, each)
    }

    /**
     * Deletes one message, by its id and its date: the phone gives the id of a deleted message to
     * a new one, which must never go in its place.
     */
    private fun deleteMessage(all: Uri, item: JSONObject): Boolean {
        val id = item.optString("_id").toLongOrNull() ?: return false
        val date = item.optString("date").toLongOrNull() ?: return false
        return contentResolver.delete(all, "_id=? AND date=?", arrayOf("$id", "$date")) == 1
    }

    /** The SIMs in the phone, with `default` on the one texts go out from unless told otherwise. */
    @SuppressLint("MissingPermission") // Without it Android throws, which the PC hears as permission_denied.
    private fun listSims(each: (JSONObject) -> Unit) {
        val usual = if (Build.VERSION.SDK_INT >= 24) SubscriptionManager.getDefaultSmsSubscriptionId() else null
        val sims = getSystemService(SubscriptionManager::class.java)?.activeSubscriptionInfoList ?: return
        for (sim in sims) {
            val item = JSONObject()
                .put("sub_id", "${sim.subscriptionId}")
                .put("slot", "${sim.simSlotIndex}")
                .put("name", sim.displayName?.toString() ?: "")
                .put("carrier", sim.carrierName?.toString() ?: "")
            if (sim.subscriptionId == usual) item.put("default", "1")
            each(item)
        }
    }

    /**
     * Sends one text and waits for what became of each part. Android keeps it in the messages app
     * as sent. A phone that asks its user first, as for a number that costs extra, answers once
     * they have.
     */
    @SuppressLint("MissingPermission") // Without it Android throws, which the PC hears as permission_denied.
    private fun sendText(to: String, body: String, sim: Int?): List<Int?> {
        val sms = messagesOf(sim)
        val parts = sms.divideMessage(body)
        val results = arrayOfNulls<Int>(parts.size)
        val waiting = CountDownLatch(parts.size)
        val action = "$packageName.SENT.${sent.incrementAndGet()}"
        val receiver = object : BroadcastReceiver() {
            override fun onReceive(context: Context, intent: Intent) {
                val part = intent.getIntExtra("part", -1)
                if (part !in results.indices || results[part] != null) return
                results[part] = resultCode
                waiting.countDown()
            }
        }
        if (Build.VERSION.SDK_INT >= 33) {
            registerReceiver(receiver, IntentFilter(action), RECEIVER_NOT_EXPORTED)
        } else {
            @SuppressLint("UnspecifiedRegisterReceiverFlag")
            registerReceiver(receiver, IntentFilter(action))
        }
        try {
            val answers = parts.indices.mapTo(ArrayList()) { part ->
                val intent = Intent(action).setPackage(packageName).putExtra("part", part)
                PendingIntent.getBroadcast(this, part, intent, PendingIntent.FLAG_ONE_SHOT or PendingIntent.FLAG_IMMUTABLE)
            }
            if (parts.size == 1) {
                sms.sendTextMessage(to, null, body, answers[0], null)
            } else {
                sms.sendMultipartTextMessage(to, null, parts, answers, null)
            }
            waiting.await(SEND_WAIT_S, TimeUnit.SECONDS)
        } finally {
            unregisterReceiver(receiver)
        }
        return results.toList()
    }

    /** What sends texts from the SIM with the subscription id `sim`, or from the phone's usual one. */
    @Suppress("DEPRECATION")
    private fun messagesOf(sim: Int?): SmsManager = when {
        Build.VERSION.SDK_INT >= 31 -> getSystemService(SmsManager::class.java).let { if (sim == null) it else it.createForSubscriptionId(sim) }
        sim == null -> SmsManager.getDefault()
        else -> SmsManager.getSmsManagerForSubscriptionId(sim)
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
     * The rows at `uri`. A provider that gives no rows at all (one that is missing or disabled)
     * throws, so the request fails with `query_failed` and is never read as "nothing there".
     */
    private fun rowsOf(uri: Uri, columns: Array<String>): Cursor =
        contentResolver.query(uri, columns, null, null, null)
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

    /** The account a contact is kept in, such as a Google account; none is the phone's own (local) one. */
    private data class Account(val type: String, val name: String)

    /** The account an item names, or null for the phone's own. */
    private fun accountOf(item: JSONObject): Account? {
        val account = Account(item.optString("account_type"), item.optString("account_name"))
        return account.takeIf { it.type.isNotEmpty() && it.name.isNotEmpty() }
    }

    /**
     * The contacts as `contacts` lists them, with what changing one needs: each detail's own
     * `_id`, the account the contact is kept in, and `read_only` for an account whose app does
     * not take changes made elsewhere.
     */
    private fun listPeople(each: (JSONObject) -> Unit) {
        val groups = userGroups()
        val accounts = contactAccounts()
        val readOnly = readOnlyAccounts()
        rows(ContactsContract.Data.CONTENT_URI, arrayOf("_id") + CONTACT_LIST_COLUMNS, bytes = setOf("data15")) { row ->
            accounts[row.optString("raw_contact_id")]?.let {
                row.put("account_type", it.type).put("account_name", it.name)
                if (it.type in readOnly) row.put("read_only", "1")
            }
            each(withGroupTitle(row, groups))
        }
    }

    /** The account of each contact that is in one, by the contact's raw id. */
    private fun contactAccounts(): Map<String, Account> =
        rowsOf(ContactsContract.RawContacts.CONTENT_URI, arrayOf("_id", "account_type", "account_name")).use { rows ->
            val accounts = HashMap<String, Account>()
            while (rows.moveToNext()) {
                val type = rows.getString(1) ?: continue
                accounts[rows.getString(0)] = Account(type, rows.getString(2) ?: "")
            }
            accounts
        }

    /** The kinds of account whose app keeps its contacts to itself, such as a chat app's. */
    private fun readOnlyAccounts(): Set<String> = ContentResolver.getSyncAdapterTypes()
        .filter { it.authority == ContactsContract.AUTHORITY && !it.supportsUploading() }
        .map { it.accountType }
        .toSet()

    /** One raw contact with every detail the PC sends, in the account it names, else the phone's own. */
    private fun addContact(item: JSONObject): Boolean {
        val rows = contactRows(item) ?: return false
        val account = accountOf(item)
        val ops = arrayListOf(
            ContentProviderOperation.newInsert(ContactsContract.RawContacts.CONTENT_URI)
                .withValue(ContactsContract.RawContacts.ACCOUNT_TYPE, account?.type)
                .withValue(ContactsContract.RawContacts.ACCOUNT_NAME, account?.name)
                .build(),
        )
        for (row in rows) {
            val op = newDetail(row, account) ?: continue
            ops += op.withValueBackReference(ContactsContract.Data.RAW_CONTACT_ID, 0).build()
        }
        contentResolver.applyBatch(ContactsContract.AUTHORITY, ops)
        return true
    }

    /** A new detail row for a contact in `account`, or null for a group the phone will not make. */
    private fun newDetail(row: Map<String, Any>, account: Account?): ContentProviderOperation.Builder? {
        val op = ContentProviderOperation.newInsert(ContactsContract.Data.CONTENT_URI)
        val title = row[GROUP_TITLE] as? String
        if (title != null) {
            // A group the phone will not make leaves the contact out of it, not off the phone.
            val group = try { groupId(title, account) } catch (_: Exception) { null } ?: return null
            return op.withValue("mimetype", GROUP_MIMETYPE).withValue("data1", group)
        }
        for ((key, value) in row) op.withValue(key, value)
        return op
    }

    /**
     * Changes one contact: takes away the details in `remove`, by their `_id`, and adds those in
     * `rows`, all or none. A contact or detail that is not there any more changes nothing, so
     * what the user did on the phone meanwhile is never undone.
     */
    private fun updateContact(item: JSONObject): Boolean {
        val raw = item.optString("raw_contact_id").toLongOrNull() ?: return false
        val remove = idsIn(item, "remove") ?: return false
        val account = accountOf(item)
        val ops = arrayListOf(
            ContentProviderOperation.newAssertQuery(ContactsContract.RawContacts.CONTENT_URI)
                .withSelection("_id=? AND deleted=0", arrayOf("$raw"))
                .withExpectedCount(1)
                .build(),
        )
        for (id in remove) {
            ops += ContentProviderOperation.newDelete(ContactsContract.Data.CONTENT_URI)
                .withSelection("_id=? AND raw_contact_id=?", arrayOf("$id", "$raw"))
                .withExpectedCount(1)
                .build()
        }
        for (row in contactRows(item).orEmpty()) {
            val op = newDetail(row, account) ?: continue
            ops += op.withValue(ContactsContract.Data.RAW_CONTACT_ID, raw).build()
        }
        if (ops.size == 1) return false
        contentResolver.applyBatch(ContactsContract.AUTHORITY, ops)
        return true
    }

    /** Deletes one raw contact. One in a synced account goes from that account too. */
    private fun deleteContact(item: JSONObject): Boolean {
        val raw = item.optString("raw_contact_id").toLongOrNull() ?: return false
        return contentResolver.delete(ContentUris.withAppendedId(ContactsContract.RawContacts.CONTENT_URI, raw), null, null) > 0
    }

    /**
     * Makes the phone show several raw contacts as one person, or, with `apart`, each on its own.
     * Nothing is deleted and each stays in its account.
     */
    private fun joinContacts(item: JSONObject): Boolean {
        val ids = idsIn(item, "raw_contact_ids")?.takeIf { it.size in 2..MAX_JOINED } ?: return false
        val type = if (item.optBoolean("apart")) {
            ContactsContract.AggregationExceptions.TYPE_KEEP_SEPARATE
        } else {
            ContactsContract.AggregationExceptions.TYPE_KEEP_TOGETHER
        }
        val ops = pairs(ids).mapTo(ArrayList()) { (a, b) ->
            ContentProviderOperation.newUpdate(ContactsContract.AggregationExceptions.CONTENT_URI)
                .withValue(ContactsContract.AggregationExceptions.TYPE, type)
                .withValue(ContactsContract.AggregationExceptions.RAW_CONTACT_ID1, a)
                .withValue(ContactsContract.AggregationExceptions.RAW_CONTACT_ID2, b)
                .build()
        }
        contentResolver.applyBatch(ContactsContract.AUTHORITY, ops)
        return true
    }

    /**
     * The id of the group called `title` in `account` (null for the phone's own): Android puts a
     * contact only in a group of its own account. Made when missing.
     */
    private fun groupId(title: String, account: Account?): Long? {
        val (where, of) = when (account) {
            null -> "account_type IS NULL AND account_name IS NULL" to emptyArray<String>()
            else -> "account_type=? AND account_name=?" to arrayOf(account.type, account.name)
        }
        val found = contentResolver.query(
            ContactsContract.Groups.CONTENT_URI,
            arrayOf("_id"),
            "title=? AND $where AND deleted=0",
            arrayOf(title) + of,
            null,
        )?.use { if (it.moveToFirst()) it.getLong(0) else null }
        return found ?: contentResolver.insert(
            ContactsContract.Groups.CONTENT_URI,
            ContentValues().apply {
                put("title", title)
                put("account_type", account?.type)
                put("account_name", account?.name)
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
        val event = eventRow(item, TimeZone.getDefault().id) ?: return false
        val values = event.toValues()
        values.put("calendar_id", restoredCalendar())
        val added = contentResolver.insert(CalendarContract.Events.CONTENT_URI, values)
        if (!added.added()) return false
        val id = added?.lastPathSegment ?: return true
        for (reminder in eventReminders(item)) {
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
