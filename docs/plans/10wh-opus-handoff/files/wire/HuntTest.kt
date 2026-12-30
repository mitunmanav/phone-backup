package org.phonebackup.companion

import android.content.ContentProvider
import android.content.ContentValues
import android.content.Context
import android.database.Cursor
import android.database.sqlite.SQLiteCursor
import android.database.sqlite.SQLiteDatabase
import android.database.sqlite.SQLiteQueryBuilder
import android.net.Uri
import android.provider.Telephony
import org.json.JSONObject
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config

/** As AOSP's SmsProvider answers content://sms: the sms table, newest first unless told. */
class FakeSms : ContentProvider() {
    companion object {
        lateinit var db: SQLiteDatabase
        var queries = 0
        var fills = 0
    }
    override fun onCreate() = true
    override fun query(u: Uri, p: Array<String>?, s: String?, a: Array<String>?, o: String?): Cursor {
        queries++
        val qb = SQLiteQueryBuilder().apply { tables = "sms" }
        return qb.query(db, p, s, a, null, null, o ?: "date DESC")
    }
    override fun getType(u: Uri): String? = null
    override fun insert(u: Uri, v: ContentValues?): Uri? = null
    override fun delete(u: Uri, s: String?, a: Array<String>?) = 0
    override fun update(u: Uri, v: ContentValues?, s: String?, a: Array<String>?) = 0
}

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], manifest = Config.NONE)
class HuntTest {
    private fun fill(n: Int) {
        val ctx = RuntimeEnvironment.getApplication()
        val f = ctx.getDatabasePath("sms$n.db"); f.parentFile!!.mkdirs()
        val db = SQLiteDatabase.openOrCreateDatabase(f, null)
        db.execSQL("CREATE TABLE sms(_id INTEGER PRIMARY KEY,thread_id INTEGER,address TEXT,person INTEGER,date INTEGER,date_sent INTEGER DEFAULT 0,protocol INTEGER,read INTEGER DEFAULT 0,status INTEGER DEFAULT -1,type INTEGER,reply_path_present INTEGER,subject TEXT,body TEXT,service_center TEXT,locked INTEGER DEFAULT 0,sub_id INTEGER DEFAULT -1,error_code INTEGER DEFAULT 0,creator TEXT,seen INTEGER DEFAULT 0)")
        db.execSQL("CREATE INDEX typeThreadIdDateIndex ON sms(type, thread_id, date)")
        db.beginTransaction()
        val st = db.compileStatement("INSERT INTO sms(thread_id,address,date,date_sent,read,type,body,service_center,creator,seen) VALUES(?,?,?,?,1,?,?,'+447700900000','com.google.android.apps.messaging',1)")
        for (i in 0 until n) {
            st.bindLong(1, (i % 300).toLong()); st.bindString(2, "+4479460%05d".format(i % 4000))
            // Two texts in a hundred share a time, as parts of a burst do.
            val d = 1_700_000_000_000L + (if (i % 100 == 1) i - 1 else i) * 60_000L
            st.bindLong(3, d); st.bindLong(4, d - 1000); st.bindLong(5, (1 + i % 2).toLong())
            st.bindString(6, "Message $i: see you at the station at six, \"platform 2\", and bring the tickets we bought last week")
            st.executeInsert()
        }
        db.setTransactionSuccessful(); db.endTransaction()
        FakeSms.db = db
    }

    /** Contiguous date ranges, newest first, of about `size` rows: each fits one window. */
    private fun paged(ctx: Context, columns: Array<String>, size: Int, each: (JSONObject) -> Unit) {
        val uri = Telephony.Sms.CONTENT_URI
        val cuts = ArrayList<Long>()
        ctx.contentResolver.query(uri, arrayOf("date"), null, null, null)!!.use { c ->
            var inPage = 0; var last = Long.MIN_VALUE
            while (c.moveToNext()) {
                if (c.isNull(0)) break
                val d = c.getLong(0)
                if (inPage >= size && d != last) { cuts += last; inPage = 0 }
                inPage++; last = d
            }
        }
        var above: Long? = null
        for (cut in cuts + listOf<Long?>(null)) {
            val (w, a) = when {
                above == null && cut == null -> null to null
                above == null -> "date>=?" to arrayOf(cut.toString())
                cut == null -> "date<? OR date IS NULL" to arrayOf(above.toString())
                else -> "date<? AND date>=?" to arrayOf(above.toString(), cut.toString())
            }
            ctx.contentResolver.query(uri, columns, w, a, null)!!.use { eachRow(it, each = each) }
            above = cut
        }
    }

    /** Rows only counted, nothing kept: the listing's own cost. Medians of 5, taking turns. */
    @Test fun smsClean() {
        Robolectric.setupContentProvider(FakeSms::class.java, "sms")
        val service = Robolectric.buildService(BridgeService::class.java).get()
        val phone = BridgeService::class.java.getDeclaredField("androidPhone").apply { isAccessible = true }.get(service) as Phone
        val uri = Telephony.Sms.CONTENT_URI
        for (n in listOf(5_000, 25_000, 50_000, 100_000, 200_000)) {
            fill(n)
            val ms = Array(3) { ArrayList<Double>() }
            repeat(6) { round ->
                for (way in 0..2) {
                    var rows = 0; var chars = 0L
                    val each = { o: JSONObject -> rows++; chars += o.toString().length }
                    val t = System.nanoTime()
                    when (way) {
                        0 -> phone.list("sms", each)
                        1 -> paged(service, SMS_LIST_FIELDS, 4000, each)
                        else -> service.contentResolver.query(uri, SMS_LIST_FIELDS, null, null, null)!!.use { c -> while (c.moveToNext()) rows++ }
                    }
                    if (round > 0) ms[way] += (System.nanoTime() - t) / 1e6
                    check(rows == n)
                }
            }
            println("HUNT clean sms n=$n: helper now=%.0f ms, date pages=%.0f ms, cursor alone now=%.0f ms".format(*ms.map { it.sorted()[2] }.toTypedArray()))
        }
    }

    @Test fun smsListing() {
        Robolectric.setupContentProvider(FakeSms::class.java, "sms")
        val service = Robolectric.buildService(BridgeService::class.java).get()
        val phone = BridgeService::class.java.getDeclaredField("androidPhone").apply { isAccessible = true }.get(service) as Phone
        for (n in listOf(1_000, 10_000, 30_000, 100_000)) {
            fill(n)
            // How often the window is filled again, and rows stepped over to do it.
            var windows = 0; var start = -1
            FakeSms.db.rawQuery("SELECT ${SMS_LIST_FIELDS.joinToString()} FROM sms ORDER BY date DESC", null).use { c ->
                while (c.moveToNext()) { val s = (c as SQLiteCursor).window.startPosition; if (s != start) { start = s; windows++ } }
            }
            fun timed(run: ((JSONObject) -> Unit) -> Unit): Pair<Double, List<String>> {
                var rows = ArrayList<String>(); val ms = ArrayList<Double>()
                repeat(3) {
                    rows = ArrayList(n); val t = System.nanoTime()
                    run { o -> rows.add(o.toString()) }
                    ms += (System.nanoTime() - t) / 1e6
                }
                return ms.sorted()[1] to rows
            }
            val (now, a) = timed { phone.list("sms", it) }
            val uri = Telephony.Sms.CONTENT_URI
            val (byId, c1) = timed { e -> service.contentResolver.query(uri, SMS_LIST_FIELDS, null, null, "_id")!!.use { eachRow(it, each = e) } }
            val (idRange, c2) = timed { e ->
                val max = service.contentResolver.query(uri, arrayOf("_id"), null, null, "_id DESC")!!.use { if (it.moveToFirst()) it.getLong(0) else 0L }
                var at = 0L
                while (at < max) { service.contentResolver.query(uri, SMS_LIST_FIELDS, "_id>? AND _id<=?", arrayOf("$at", "${at + 3000}"), "_id")!!.use { eachRow(it, each = e) }; at += 3000 }
            }
            val (p4500, d) = timed { paged(service, SMS_LIST_FIELDS, 4500, it) }
            println("HUNT sms n=$n sorted by _id: whole=%.0f ms, id ranges=%.0f ms same=${c1 == c2} rows=${c1.size}; date pages of 4500=%.0f ms same=${d == a}".format(byId, idRange, p4500))
            // The whole answer as it goes to the PC, through the real protocol.
            val wire = ArrayList<Double>(); var chars = 0L
            repeat(3) { chars = 0; val t = System.nanoTime()
                Protocol(phone, "t", "p") { m, _ -> chars += m.toString().length + 1 }.connection("{\"id\":1,\"op\":\"hello\",\"token\":\"t\"}\n{\"id\":\"l\",\"op\":\"list\",\"kind\":\"sms\"}\n".reader())
                wire += (System.nanoTime() - t) / 1e6 }
            println("HUNT sms n=$n through the protocol=%.0f ms, $chars chars".format(wire.sorted()[1]))
            val (then, b) = timed { paged(service, SMS_LIST_FIELDS, 3000, it) }
            // Only the reading, without the JSON.
            fun bare(f: () -> Unit): Double { val t = System.nanoTime(); f(); return (System.nanoTime() - t) / 1e6 }
            val step = bare { FakeSms.db.rawQuery("SELECT ${SMS_LIST_FIELDS.joinToString()} FROM sms ORDER BY date DESC", null).use { c -> while (c.moveToNext()) c.getString(8) } }
            println("HUNT sms n=$n windows=$windows helper list now=%.0f ms paged=%.0f ms same=${a == b} rows=${a.size} cursor-only=%.0f ms".format(now, then, step))
        }
    }

    /** content://mms, /part and /<id>/addr, as AOSP's MmsProvider answers them. */
    class FakeMms : ContentProvider() {
        companion object { lateinit var db: SQLiteDatabase; var queries = 0 }
        override fun onCreate() = true
        override fun query(u: Uri, p: Array<String>?, s: String?, a: Array<String>?, o: String?): Cursor {
            queries++
            val seg = u.pathSegments
            return when {
                seg.isEmpty() -> db.query("pdu", p, s, a, null, null, o ?: "date DESC")
                seg[0] == "part" -> db.query("part", p, s, a, null, null, o)
                seg[1] == "addr" -> db.query("addr", p, "msg_id=" + seg[0], null, null, null, o)
                else -> db.query("part", p, "mid=" + seg[0], null, null, null, o)
            }
        }
        override fun getType(u: Uri): String? = null
        override fun insert(u: Uri, v: ContentValues?): Uri? = null
        override fun delete(u: Uri, s: String?, a: Array<String>?) = 0
        override fun update(u: Uri, v: ContentValues?, s: String?, a: Array<String>?) = 0
    }

    @Test fun mmsListing() {
        Robolectric.setupContentProvider(FakeMms::class.java, "mms")
        val service = Robolectric.buildService(BridgeService::class.java).get()
        val phone = BridgeService::class.java.getDeclaredField("androidPhone").apply { isAccessible = true }.get(service) as Phone
        for (n in listOf(1_000, 10_000)) {
            val f = RuntimeEnvironment.getApplication().getDatabasePath("mms$n.db"); f.parentFile!!.mkdirs()
            val db = SQLiteDatabase.openOrCreateDatabase(f, null)
            db.execSQL("CREATE TABLE pdu(_id INTEGER PRIMARY KEY,date INTEGER,msg_box INTEGER,sub TEXT,tr_id TEXT)")
            db.execSQL("CREATE TABLE addr(_id INTEGER PRIMARY KEY,msg_id INTEGER,contact_id INTEGER,address TEXT,type INTEGER,charset INTEGER)")
            db.execSQL("CREATE TABLE part(_id INTEGER PRIMARY KEY,mid INTEGER,seq INTEGER,ct TEXT,cl TEXT,text TEXT)")
            db.execSQL("CREATE INDEX addrMsgIdIndex ON addr(msg_id)")
            db.beginTransaction()
            for (i in 1..n) {
                db.execSQL("INSERT INTO pdu VALUES($i,${1_700_000_000L + i},1,NULL,'T$i')")
                for (t in listOf(137, 151)) db.execSQL("INSERT INTO addr(msg_id,address,type,charset) VALUES($i,'+44794600$t',$t,106)")
                for (ct in listOf("application/smil", "image/jpeg", "text/plain")) db.execSQL("INSERT INTO part(mid,seq,ct,cl,text) VALUES($i,0,'$ct','p$i','some text here')")
            }
            db.setTransactionSuccessful(); db.endTransaction()
            FakeMms.db = db
            var rows = 0; val ms = ArrayList<Double>()
            repeat(3) { rows = 0; FakeMms.queries = 0; val t = System.nanoTime(); phone.list("mms") { rows++ }; ms += (System.nanoTime() - t) / 1e6 }
            println("HUNT mms n=$n rows=$rows queries=${FakeMms.queries} list=%.0f ms (no binder)".format(ms.sorted()[1]))
        }
    }
}
