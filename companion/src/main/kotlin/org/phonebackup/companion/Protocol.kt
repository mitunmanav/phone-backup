package org.phonebackup.companion

import java.io.IOException
import java.io.Reader
import java.security.MessageDigest
import org.json.JSONArray
import org.json.JSONException
import org.json.JSONObject

/** The version of the line protocol in hello; the PC refuses a helper that says another. */
internal const val PROTO = 1
/** A longer line ends the connection, so another app on the phone cannot exhaust memory. */
internal const val MAX_LINE_CHARS = 64 * 1024
/** How long a new connection has in all to say hello: the PC does at once. */
internal const val HELLO_MS = 10 * 1000

/** The fields of a text message the helper lists and adds. */
internal val SMS_FIELDS = arrayOf("address", "date", "date_sent", "read", "seen", "type", "status", "subject", "body", "locked")

/**
 * The SIM a text was on, Android 5.1 and later: Telephony.TextBasedSmsColumns.SUBSCRIPTION_ID.
 * Listed with each text, never added back: a subscription id belongs to one phone, and the helper
 * cannot tell which SIMs this phone has.
 */
internal const val SUBSCRIPTION_ID = "sub_id"

/** The fields `list` reads of a text: [SMS_FIELDS] and the SIM it was on. */
internal val SMS_LIST_FIELDS = SMS_FIELDS + SUBSCRIPTION_ID

/** A text's own id on this phone, which `texts` lists too, to delete it by. */
internal const val TEXT_ID = "_id"

/**
 * Every row `query` gives with `columns`, or, when it throws before giving any row (a column
 * the phone's provider lacks), every row with `fallback`. A failure after a row was given is
 * thrown on, and a row is never given twice.
 */
internal fun listedRows(
    columns: Array<String>,
    fallback: Array<String>,
    query: (Array<String>, (JSONObject) -> Unit) -> Unit,
    each: (JSONObject) -> Unit,
) {
    var given = 0
    try {
        query(columns) {
            given++
            each(it)
        }
    } catch (e: Exception) {
        if (given > 0) throw e
        query(fallback, each)
    }
}

/** The fields of a call the PC sends back; the helper adds `new` and `is_read` itself. */
internal val CALL_FIELDS = arrayOf("number", "name", "date", "duration", "type", "presentation", "features")

/** The fields of a calendar event the PC sends back. */
internal val EVENT_FIELDS = arrayOf(
    "title", "dtstart", "dtend", "allDay", "eventLocation", "description", "rrule", "duration",
    "eventTimezone", "eventEndTimezone", "rdate", "exrule", "exdate", "availability", "accessLevel",
)

/** The columns of a contact's detail row the helper writes: Android has data1 to data15. Ids are Android's own. */
private val CONTACT_COLUMN = Regex("data([1-9]|1[0-5])|mimetype|is_primary|is_super_primary")

/** A contact's photo row: its thumbnail is in data15, as bytes. */
internal const val PHOTO_MIMETYPE = "vnd.android.cursor.item/photo"

/** A contact's group row: data1 is the group's id on the phone it was read on. */
internal const val GROUP_MIMETYPE = "vnd.android.cursor.item/group_membership"

/** The title of a contact's group, which the listing adds and the restore finds the group by. */
internal const val GROUP_TITLE = "group_title"

/** The most reminders an event comes back with; Android's calendars offer five. */
internal const val MAX_REMINDERS = 5

/**
 * What the protocol needs from the phone. [BridgeService] answers from Android; the JVM tests
 * answer from memory, replaying the transcripts in tests/it/data/helper-protocol that the PC's
 * stand-in for this app replays too.
 */
internal interface Phone {
    /** `app`, `sdk` and `perms`, said in hello. */
    fun about(): JSONObject

    /** Gives each item of `kind` to `each`; false for a kind the helper does not list. */
    fun list(kind: String, each: (JSONObject) -> Unit): Boolean

    /** Whether this app is the phone's messages app, the only one Android lets add messages. */
    fun isMessagesApp(): Boolean

    /** Removes a picture message this app was still adding when it was stopped. */
    fun dropHalfAddedMms()

    /** Adds one item of `kind`; false when the phone did not take it. */
    fun add(kind: String, item: JSONObject): Boolean

    /** Does `op` (see [CHANGES]) to one item of `kind` already on the phone; false when nothing changed. */
    fun change(op: String, kind: String, item: JSONObject): Boolean

    /**
     * Sends one text, from the SIM with the subscription id `sim`, or the phone's usual one. Gives
     * Android's result for each part a long text is sent in, null for a part it said nothing of.
     */
    fun send(to: String, body: String, sim: Int?): List<Int?>

    /** `default`, `package`, `name` and `request`, for `sms_role`. */
    fun messagesApp(): JSONObject
}

/** The operations that change what the phone already has, each with the kinds it takes. */
private val CHANGES = mapOf(
    "update" to setOf("contacts"),
    "delete" to setOf("contacts", "sms", "mms"),
    "join" to setOf("contacts"),
)

/** The kinds `insert` adds. */
private val INSERT_KINDS = setOf("contacts", "calllog", "calendar", "sms", "mms", "blocked", "wallpaper")

/**
 * The helper's side of one connection (docs/android-design.md section 3): hello with the token
 * first, then one request a line until `bye`. `send` writes one answer line; its second
 * argument says whether to send it at once or let it wait in the buffer with the next. `clock`
 * counts milliseconds from any fixed point, for the hello's time limit.
 */
internal class Protocol(
    private val phone: Phone,
    private val token: String?,
    private val proof: String?,
    private val clock: () -> Long = { System.nanoTime() / 1_000_000 },
    private val send: (JSONObject, Boolean) -> Unit,
) {
    /**
     * Runs one connection from `reader`. Returns false once the PC says bye. `greeted` runs
     * once hello is answered. A connection that drops, says anything but a hello with the token
     * first, or takes longer than [HELLO_MS] in all to say it, is closed on its own; a failure to
     * read after hello is thrown.
     */
    fun connection(reader: Reader, greeted: () -> Unit = {}): Boolean {
        // In all, not for each read: an app sending a letter now and then must not hold the helper.
        val helloBy = clock() + HELLO_MS
        val line = try {
            reader.readLimitedLine { clock() > helloBy }
        } catch (_: IOException) {
            return true
        }
        val first = parse(line) ?: return true
        val id = first.opt("id")
        if (first.optString("op") != "hello" || !tokenMatches(first.optString("token"))) {
            send(failure(id, "bad_token"), true)
            return true
        }
        send(hello(id), true)
        greeted()
        while (true) {
            val request = parse(reader.readLimitedLine()) ?: return true
            if (request.optString("op") == "bye") {
                send(JSONObject().put("id", request.opt("id")).put("ok", true), true)
                return false
            }
            answer(request)
        }
    }

    private fun tokenMatches(sent: String): Boolean {
        val expected = token ?: return false
        return MessageDigest.isEqual(sent.toByteArray(), expected.toByteArray())
    }

    private fun hello(id: Any?): JSONObject {
        val answer = JSONObject().put("id", id).put("ok", true).put("proto", PROTO).put("proof", proof ?: "")
        val about = phone.about()
        for (key in about.keys()) answer.put(key, about.get(key))
        return answer
    }

    private fun answer(request: JSONObject) {
        val id = request.opt("id")
        try {
            when (val op = request.optString("op")) {
                "list" -> list(id, request.optString("kind"))
                "insert" -> insert(id, request.optString("kind"), request.optJSONArray("items") ?: JSONArray())
                in CHANGES -> change(id, op, request.optString("kind"), request.optJSONArray("items") ?: JSONArray())
                "send" -> send(id, request)
                "sms_role" -> {
                    val answer = JSONObject().put("id", id).put("ok", true)
                    val role = phone.messagesApp()
                    for (key in role.keys()) answer.put(key, role.get(key))
                    send(answer, true)
                }
                else -> send(failure(id, "unknown_op"), true)
            }
        } catch (_: SecurityException) {
            send(failure(id, "permission_denied"), true)
        } catch (_: IllegalArgumentException) {
            // A column this Android version lacks. Answering keeps the helper alive for the other
            // lists; the PC reads this one the older way.
            send(failure(id, "query_failed"), true)
        } catch (e: IOException) {
            // The connection itself failed: nothing can be answered.
            throw e
        } catch (_: Exception) {
            // Any other provider failure ends only this request, not the helper.
            send(failure(id, "query_failed"), true)
        }
    }

    private fun list(id: Any?, kind: String) {
        var count = 0
        val known = phone.list(kind) { item ->
            // Sent together: the writer's buffer goes out when full and at the end.
            send(JSONObject().put("id", id).put("item", item), false)
            count++
        }
        send(if (known) JSONObject().put("id", id).put("end", true).put("count", count) else failure(id, "unknown_kind"), true)
    }

    /** Adds each item on its own, so one bad item fails alone. The PC sends only what the phone lacks. */
    private fun insert(id: Any?, kind: String, items: JSONArray) {
        // Android quietly drops messages from any other app while still answering as if added.
        if ((kind == "sms" || kind == "mms" || kind == "blocked") && !phone.isMessagesApp()) return send(failure(id, "not_default_sms"), true)
        if (kind !in INSERT_KINDS) return send(failure(id, "unknown_kind"), true)
        // A picture message this app was still adding when it was stopped is half there: remove it.
        if (kind == "mms") {
            try {
                phone.dropHalfAddedMms()
            } catch (_: Exception) {
                // Left for the next restore to try; the messages are still added.
            }
        }
        var inserted = 0
        for (i in 0 until items.length()) {
            val ok = try {
                items.optJSONObject(i)?.let { phone.add(kind, it) } ?: false
            } catch (_: Exception) {
                false
            }
            if (ok) inserted++
        }
        send(JSONObject().put("id", id).put("ok", true).put("inserted", inserted).put("failed", items.length() - inserted), true)
    }

    /** Sends the one text the user wrote on the computer. The PC paces several of them. */
    private fun send(id: Any?, request: JSONObject) {
        val to = request.optString("to").trim()
        val body = request.optString("body")
        if (to.isEmpty() || body.isBlank()) return send(failure(id, "bad_request"), true)
        val results = phone.send(to, body, request.optString("sub_id").toIntOrNull())
        val answer = JSONObject().put("id", id).put("ok", true)
            .put("parts", results.size)
            .put("sent", results.count { it == SENT })
            .put("why", results.firstOrNull { it != SENT }.let { if (results.all { r -> r == SENT }) "" else whyNotSent(it) })
        send(answer, true)
    }

    /** Changes each item on its own, so one the phone refuses fails alone. A missing permission ends them all. */
    private fun change(id: Any?, op: String, kind: String, items: JSONArray) {
        if (kind !in CHANGES.getValue(op)) return send(failure(id, "unknown_kind"), true)
        // From any other app Android ignores the delete and still answers as if it were done.
        if (kind != "contacts" && !phone.isMessagesApp()) return send(failure(id, "not_default_sms"), true)
        var done = 0
        for (i in 0 until items.length()) {
            val ok = try {
                items.optJSONObject(i)?.let { phone.change(op, kind, it) } ?: false
            } catch (e: SecurityException) {
                throw e
            } catch (_: Exception) {
                false
            }
            if (ok) done++
        }
        send(JSONObject().put("id", id).put("ok", true).put("done", done).put("failed", items.length() - done), true)
    }
}

internal fun failure(id: Any?, code: String): JSONObject = JSONObject().put("id", id).put("ok", false).put("error", code)

/** One line, or null at the end of the stream, past [MAX_LINE_CHARS] or once `late` says so. */
internal fun Reader.readLimitedLine(late: () -> Boolean = { false }): String? {
    val line = StringBuilder()
    while (line.length <= MAX_LINE_CHARS) {
        if (late()) return null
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

/** The item's `keys` that it has, as text: the providers store them in their own types. */
private fun fields(item: JSONObject, keys: Array<String>): LinkedHashMap<String, Any> {
    val out = LinkedHashMap<String, Any>()
    for (key in keys) if (item.has(key) && !item.isNull(key)) out[key] = item.optString(key)
    return out
}

/** A call as the helper adds it: old calls must not show up as new missed calls. */
internal fun callRow(item: JSONObject): Map<String, Any> = fields(item, CALL_FIELDS).apply {
    put("new", 0)
    put("is_read", 1)
}

/** A text message as the helper adds it: read unless the backup says otherwise. */
internal fun smsRow(item: JSONObject): Map<String, Any> = fields(item, SMS_FIELDS).apply {
    if (!containsKey("read")) put("read", 1)
    if (!containsKey("seen")) put("seen", 1)
    // Outbox and queued messages come back as failed, so no messages app sends them again.
    item.optString("type").toIntOrNull()?.let { put("type", smsType(it)) }
}

/**
 * A calendar event as the helper adds it, without its calendar, or null without a start. A
 * repeating event gets a duration and no end; any other an end. `zone` is the phone's time zone,
 * for an event that names none.
 */
internal fun eventRow(item: JSONObject, zone: String): Map<String, Any>? {
    val event = fields(item, EVENT_FIELDS)
    event["hasAlarm"] = if (eventReminders(item).isEmpty()) 0 else 1
    val allDay = item.optString("allDay") == "1"
    // Android keeps all-day events in UTC.
    if (allDay) event["eventTimezone"] = "UTC"
    if (!event.containsKey("eventTimezone")) event["eventTimezone"] = zone
    val start = item.optString("dtstart").toLongOrNull() ?: return null
    val repeating = item.optString("rrule").isNotEmpty() || item.optString("rdate").isNotEmpty()
    val span = eventSpan(start, item.optString("dtend").toLongOrNull(), item.optString("duration"), allDay, repeating)
    event.remove("dtend")
    event.remove("duration")
    span.end?.let { event["dtend"] = it }
    span.duration?.let { event["duration"] = it }
    return event
}

/**
 * An event's reminders as the helper adds them: `minutes` before the start and `method` (1 is
 * an alert), each once, at most [MAX_REMINDERS]. Minutes of -1 mean the calendar's usual time.
 */
internal fun eventReminders(item: JSONObject): List<Map<String, Int>> {
    val saved = item.optJSONArray("reminders") ?: return emptyList()
    return (0 until saved.length())
        .mapNotNull { saved.optJSONObject(it) }
        .mapNotNull { reminder ->
            val minutes = reminder.optString("minutes").toIntOrNull()?.takeIf { it >= -1 } ?: return@mapNotNull null
            val method = reminder.optString("method").toIntOrNull()?.takeIf { it in 0..4 } ?: 1
            mapOf("minutes" to minutes, "method" to method)
        }
        .distinct()
        .take(MAX_REMINDERS)
}

/**
 * A contact's detail rows as the helper writes them, or null when the item has none. A photo
 * row gets its thumbnail back as bytes; a group row keeps only its group's title, as the group's
 * id is the old phone's, and the helper finds or makes the group by it. Either without what it
 * needs is left out.
 */
internal fun contactRows(item: JSONObject): List<Map<String, Any>>? {
    val rows = item.optJSONArray("rows") ?: return null
    return (0 until rows.length()).mapNotNull { rows.optJSONObject(it) }.mapNotNull { row ->
        val kept: MutableMap<String, Any> = row.keys().asSequence()
            .filter { CONTACT_COLUMN.matches(it) }
            .associateWithTo(LinkedHashMap()) { row.optString(it) }
        when (row.optString("mimetype")) {
            PHOTO_MIMETYPE -> {
                val photo = fromBase64(row.optString("data15$BASE64_SUFFIX"))?.takeIf { it.size <= MAX_KEPT_BYTES }
                    ?: return@mapNotNull null
                kept.keys.retainAll(setOf("mimetype", "is_primary", "is_super_primary"))
                kept["data15"] = photo
            }
            GROUP_MIMETYPE -> {
                val title = row.optString(GROUP_TITLE).trim().takeIf { it.isNotEmpty() } ?: return@mapNotNull null
                kept.keys.retainAll(setOf("mimetype"))
                kept[GROUP_TITLE] = title
            }
        }
        kept
    }
}

/**
 * The ids in the list `key` of an item: whole numbers above 0, each once. Null when one is not
 * such a number, so a request with a damaged id changes nothing.
 */
internal fun idsIn(item: JSONObject, key: String): List<Long>? {
    val list = item.optJSONArray(key) ?: return emptyList()
    val ids = (0 until list.length()).map { list.optString(it).toLongOrNull()?.takeIf { id -> id > 0 } ?: return null }
    return ids.distinct()
}

/** Every two of `ids`: Android joins contacts, or keeps them apart, two at a time. */
internal fun pairs(ids: List<Long>): List<Pair<Long, Long>> =
    ids.flatMapIndexed { i, a -> ids.drop(i + 1).map { b -> a to b } }

/** The most contacts joined at once: more than any person has, and few enough for one request. */
internal const val MAX_JOINED = 30

/** Android's result for a part of a text that went out: Activity.RESULT_OK. */
internal const val SENT = -1

/** Why a part of a text did not go out, from Android's result (SmsManager.RESULT_…), null for none. */
internal fun whyNotSent(result: Int?): String = when (result) {
    null -> "no_answer"
    // The phone is in flight mode, or its radio is off.
    2, 100 -> "radio_off"
    4 -> "no_service"
    // The user or the phone's rules said no, or too many texts went out in a short time.
    5, 6, 7, 8, 33 -> "refused"
    else -> "failed"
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
