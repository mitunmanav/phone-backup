package org.phonebackup.companion

import java.io.File
import java.io.FileNotFoundException
import java.io.FilterInputStream
import java.io.IOException
import java.io.InputStream
import java.io.Reader
import kotlin.io.encoding.Base64
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test

/**
 * Replays tests/it/data/helper-protocol against [Protocol], the helper's side of the line
 * protocol. The PC's stand-in for the helper replays the same files (tests/it/phone.rs),
 * so the two cannot drift apart. The phone is kept in memory, as that stand-in keeps it.
 */
class TranscriptTest {
    private val folder = File(System.getProperty("transcripts") ?: "../tests/it/data/helper-protocol")

    @Test
    fun everyTranscriptIsAnsweredAsWritten() {
        val files = folder.listFiles { f -> f.name.endsWith(".jsonl") }?.sortedBy { it.name }.orEmpty()
        assertTrue("no transcripts in $folder", files.size >= 5)
        for (file in files) replay(file)
    }

    @Test
    fun aDifferentAnswerIsCaught() {
        val transcript = """
            {"phone": {"token": "t", "proof": "p", "app": "0.1", "sdk": 34, "perms": {}}}
            {"send": {"id": 1, "op": "hello", "token": "t"}}
            {"get": {"id": 1, "ok": true, "app": "0.1", "proto": 2, "proof": "p", "sdk": 34, "perms": {}}}
        """.trimIndent()
        val file = File.createTempFile("changed", ".jsonl").apply { writeText(transcript) }
        try {
            replay(file)
            fail("a changed answer was not caught")
        } catch (e: AssertionError) {
            assertTrue(e.message.orEmpty(), e.message.orEmpty().contains("line 3"))
        } finally {
            file.delete()
        }
    }

    @Test
    fun aLineTooLongEndsTheConnection() {
        val phone = MemoryPhone(JSONObject().put("token", "t"))
        val said = mutableListOf<JSONObject>()
        val protocol = Protocol(phone, "t", "p") { message, _ -> said += message }
        val long = "{\"id\": 1, \"op\": \"hello\", \"token\": \"t\", \"pad\": \"${"x".repeat(MAX_LINE_CHARS)}\"}\n"
        assertTrue(protocol.connection(long.reader()))
        assertEquals(emptyList<JSONObject>(), said)
    }

    @Test
    fun aHelloSentALetterAtATimeIsClosedOnceItsTimeIsUp() {
        var now = 0L
        val said = mutableListOf<JSONObject>()
        val protocol = Protocol(MemoryPhone(JSONObject()), "t", "p", clock = { now }) { message, _ -> said += message }
        val slow = Trickle("{\"id\": 1, \"op\": \"hello\", \"token\": \"t\"}\n") { now += 1000 }

        assertTrue(protocol.connection(slow))

        assertEquals(emptyList<JSONObject>(), said)
        assertTrue("read ${slow.sent} letters", slow.sent <= HELLO_MS / 1000 + 1)
    }

    @Test
    fun aSlowHelloWithinItsTimeIsAnswered() {
        var now = 0L
        val said = mutableListOf<JSONObject>()
        val phone = MemoryPhone(JSONObject().put("app", "0.1").put("sdk", 34).put("perms", JSONObject()))
        val protocol = Protocol(phone, "t", "p", clock = { now }) { message, _ -> said += message }

        protocol.connection(Trickle("{\"id\": 1, \"op\": \"hello\", \"token\": \"t\"}\n") { now += 100 })

        assertEquals(true, said.single().optBoolean("ok"))
    }

    @Test
    fun aConnectionNoLongerServedStopsAfterHello() {
        val phone = MemoryPhone(JSONObject().put("app", "0.1").put("sdk", 34).put("perms", JSONObject()))
        val said = mutableListOf<JSONObject>()
        val protocol = Protocol(phone, "t", "p") { message, _ -> said += message }
        val lines = "{\"id\": 1, \"op\": \"hello\", \"token\": \"t\"}\n{\"id\": 2, \"op\": \"list\", \"kind\": \"contacts\"}\n"

        assertTrue(protocol.connection(lines.reader()) { false })

        assertEquals(1, said.size)
    }

    /** The answers to one `read_part` of a phone that opens `file` for it. */
    private fun readPart(file: InputStream): List<JSONObject> {
        val memory = MemoryPhone(JSONObject().put("app", "0.1").put("sdk", 34).put("perms", JSONObject()))
        val phone = object : Phone by memory {
            override fun openPart(part: Long) = file
        }
        val said = mutableListOf<JSONObject>()
        val lines = "{\"id\": 1, \"op\": \"hello\", \"token\": \"t\"}\n{\"id\": 2, \"op\": \"read_part\", \"part\": 7}\n"
        Protocol(phone, "t", "p") { message, _ -> said += message }.connection(lines.reader())
        return said.drop(1)
    }

    @Test
    fun anAttachmentLongerThanALineComesInOrderAndWhole() {
        val bytes = ByteArray(2 * PART_CHUNK + 5) { (it * 31).toByte() }
        // Given a few bytes at a time, as a pipe from another app can.
        val slow = object : FilterInputStream(bytes.inputStream()) {
            override fun read(into: ByteArray, offset: Int, length: Int) = super.read(into, offset, minOf(length, 1000))
        }

        val said = readPart(slow)

        assertEquals(4, said.size)
        assertTrue(said.dropLast(1).all { it.getString("data").length <= 64 * 1024 })
        assertArrayEquals(bytes, said.dropLast(1).map { Base64.decode(it.getString("data")) }.reduce(ByteArray::plus))
        assertEquals(bytes.size, said.last().getInt("size"))
    }

    @Test
    fun anAttachmentThatFailsPartwayIsAnsweredWithAnErrorAndTheConnectionGoesOn() {
        val failing = object : InputStream() {
            private var left = PART_CHUNK + 1
            override fun read(): Int = if (left-- > 0) 1 else throw IOException("the phone's storage failed")
        }

        val said = readPart(failing)

        assertEquals(2, said.size)
        assertFalse(said.last().has("end"))
        assertEquals("query_failed", said.last().getString("error"))
    }

    /** Sends `text` one letter a read, calling `each` after every letter, then ends. */
    private class Trickle(private val text: String, private val each: () -> Unit) : Reader() {
        var sent = 0

        override fun read(buffer: CharArray, offset: Int, length: Int): Int {
            if (sent >= text.length) return -1
            buffer[offset] = text[sent++]
            each()
            return 1
        }

        override fun close() {}
    }

    private fun replay(file: File) {
        val lines = file.readLines().withIndex().filter { it.value.isNotBlank() }.map { (n, text) -> n + 1 to JSONObject(text) }
        val header = lines.firstOrNull()?.second?.optJSONObject("phone") ?: throw AssertionError("${file.name}: no phone first")
        val phone = MemoryPhone(header)
        val said = mutableListOf<JSONObject>()
        val protocol = Protocol(phone, phone.state.optString("token"), phone.state.optString("proof")) { message, _ -> said += message }

        // What the PC sends, in order; the expected answers, with the line each is on.
        val sent = StringBuilder()
        val expected = mutableListOf<Pair<Int, JSONObject>>()
        var closes = false
        for ((n, line) in lines.drop(1)) {
            assertFalse("${file.name} line $n: nothing may follow closed", closes)
            when {
                line.has("send") -> sent.append(line.get("send").let { if (it is String) it else it.toString() }).append('\n')
                line.has("get") -> expected += n to line.getJSONObject("get")
                line.has("closed") -> closes = true
                else -> throw AssertionError("${file.name} line $n: not a transcript line")
            }
        }
        // A helper that should close must not read on: the PC would still be waiting for it.
        val reader = PcLines(sent.toString(), endsWithClose = closes, name = file.name)
        protocol.connection(reader)
        for ((i, pair) in expected.withIndex()) {
            val (n, want) = pair
            val got = said.getOrNull(i) ?: throw AssertionError("${file.name} line $n: no answer, wanted $want")
            assertTrue("${file.name} line $n: wanted $want, got $got", sameJson(want, got))
        }
        assertEquals("${file.name}: answers past the transcript", expected.size, said.size)
    }

    /**
     * True when two JSON values hold the same: objects with the same keys and values, arrays
     * with the same items in order, numbers of the same value. Android's own org.json, which
     * tests compile against, has no `similar`.
     */
    private fun sameJson(a: Any?, b: Any?): Boolean = when {
        a is JSONObject && b is JSONObject ->
            a.length() == b.length() && a.keys().asSequence().all { b.has(it) && sameJson(a.get(it), b.get(it)) }
        a is JSONArray && b is JSONArray ->
            a.length() == b.length() && (0 until a.length()).all { sameJson(a.get(it), b.get(it)) }
        a is Number && b is Number ->
            java.math.BigDecimal(a.toString()).compareTo(java.math.BigDecimal(b.toString())) == 0
        else -> a == b
    }

    /** The PC's lines. At their end the PC waits, unless the transcript says the helper closes. */
    private class PcLines(text: String, private val endsWithClose: Boolean, private val name: String) : Reader() {
        private val inner = text.reader()

        override fun read(buffer: CharArray, offset: Int, length: Int): Int {
            val n = inner.read(buffer, offset, length)
            if (n < 0 && endsWithClose) throw AssertionError("$name: the helper read on where it should have closed")
            return n
        }

        override fun close() = inner.close()
    }

    /** A phone kept in memory, adding items as the helper shapes them and as Android shows them. */
    private class MemoryPhone(val state: JSONObject) : Phone {
        private val kept = mutableMapOf<String, MutableList<JSONObject>>()
        private var contacts = 0

        init {
            for (kind in listOf("contacts", "calllog", "calendar", "sms", "mms")) {
                val items = state.optJSONArray(kind) ?: JSONArray()
                kept[kind] = (0 until items.length()).map { items.getJSONObject(it) }.toMutableList()
            }
        }

        private val smsApp = state.optString("sms_app").ifEmpty { "org.phonebackup.companion" }

        override fun about(): JSONObject = JSONObject()
            .put("app", state.get("app"))
            .put("sdk", state.get("sdk"))
            .put("perms", state.get("perms"))

        override fun list(kind: String, each: (JSONObject) -> Unit): Boolean {
            val items = kept[kind] ?: return false
            items.forEach(each)
            return true
        }

        /** The files of the transcript's `part_files`, by part id; Android throws for one it has not. */
        override fun openPart(part: Long): InputStream {
            val file = state.optJSONObject("part_files")?.optString("$part", null) ?: throw FileNotFoundException("part $part")
            return Base64.decode(file).inputStream()
        }

        override fun isMessagesApp() = smsApp == "org.phonebackup.companion"

        override fun dropHalfAddedMms() {}

        override fun add(kind: String, item: JSONObject): Boolean {
            val row = when (kind) {
                "contacts" -> return addContact(item)
                "mms" -> return addMms(item)
                "calllog" -> callRow(item)
                "sms" -> smsRow(item)
                // Android names the calendar the helper made.
                "calendar" -> (eventRow(item, state.optString("zone").ifEmpty { "UTC" }) ?: return false) +
                    ("calendar_displayName" to "Restored by Phone Backup")
                else -> throw UnsupportedOperationException("no $kind in transcripts")
            }
            kept.getValue(kind) += text(row)
            return true
        }

        /** As Android keeps a new contact: one data row a detail, with the contact's ids and name. */
        private fun addContact(item: JSONObject): Boolean {
            val rows = contactRows(item) ?: return false
            contacts++
            val name = (rows.firstOrNull { it["mimetype"] == "vnd.android.cursor.item/name" } ?: rows.firstOrNull())?.get("data1") ?: ""
            for (row in rows) {
                val ids = mapOf("contact_id" to "$contacts", "raw_contact_id" to "$contacts", "display_name" to name)
                kept.getValue("contacts") += text(ids + row)
            }
            return true
        }

        /**
         * As the helper adds a picture message (BridgeService.addMms): it needs a date and someone
         * to come from or go to, and an outbox one comes back as failed. Its files would be read
         * from the helper's inbox, which a phone in memory has none of, as the PC's stand-in has
         * none: a message with a file is not added. Listed as Android lists it, without the bytes.
         */
        private fun addMms(item: JSONObject): Boolean {
            val addresses = item.optJSONArray("addresses") ?: JSONArray()
            val people = JSONArray()
            for (i in 0 until addresses.length()) {
                val person = addresses.optJSONObject(i) ?: JSONObject()
                val address = person.optString("address")
                if (address.isEmpty() || address == "insert-address-token") continue
                people.put(JSONObject().put("address", address).put("type", person.optString("type")))
            }
            if (item.optString("date").toLongOrNull() == null) return false
            if (people.length() == 0) return false
            val parts = item.optJSONArray("parts") ?: JSONArray()
            val listed = JSONArray()
            for (i in 0 until parts.length()) {
                val part = parts.optJSONObject(i) ?: JSONObject()
                if (part.optString("file").isNotEmpty()) return false
                listed.put(JSONObject().put("ct", part.optString("ct")).put("cl", part.optString("cl")).put("text", part.optString("text")))
            }
            val box = item.optString("msg_box").let { if (it == "4") "5" else it }
            val messages = kept.getValue("mms")
            messages += JSONObject()
                .put("_id", "${messages.size + 1}")
                .put("date", item.optString("date"))
                .put("msg_box", box)
                .put("sub", item.optString("sub"))
                .put("addresses", people)
                .put("parts", listed)
            return true
        }

        override fun messagesApp(): JSONObject {
            val helper = isMessagesApp()
            return JSONObject()
                .put("default", helper)
                .put("package", smsApp)
                .put("name", if (helper) "Phone Backup Helper" else smsApp)
                .put("request", state.optString("sms_role_request"))
        }

        /** Every value as text, as a provider's query gives it. */
        private fun text(row: Map<String, Any?>) = JSONObject().apply {
            for ((key, value) in row) if (value != null) put(key, value.toString())
        }
    }
}
