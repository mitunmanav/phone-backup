//! Reads the chats in an opened WhatsApp database, in memory only: it is never written to disk.
//!
//! WhatsApp has two layouts. Since 2021 the database has `message`, `chat`, `jid` and
//! `message_media`; before that, one `messages` table and `chat_list`. Both are read; anything
//! else gives a clear message. Names of people are not in this database (they are in WhatsApp's
//! `wa.db`), so chats carry phone numbers, and group subjects.

use rusqlite::{Connection, OptionalExtension, Row};
use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, HashMap};
use zeroize::Zeroizing;

/// A file sent in a message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Media {
    /// What it is in words: photo, video, voice message, document, sticker.
    pub kind: &'static str,
    /// Where WhatsApp keeps it, from the app's folder (`Media/WhatsApp Images/IMG-1.jpg`), when
    /// the database says.
    pub path: Option<String>,
}

/// One message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    /// When it was sent, in ms since 1970.
    pub ms: i64,
    /// True when the phone's owner sent it.
    pub me: bool,
    /// Who sent it in a group: their phone number or WhatsApp address.
    pub from: Option<String>,
    pub text: String,
    pub media: Option<Media>,
}

/// One chat, with its messages oldest first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chat {
    /// WhatsApp's address for the chat (`919800000000@s.whatsapp.net`, `...@g.us`).
    pub address: String,
    /// The group's name, for a group.
    pub subject: Option<String>,
    pub lines: Vec<Line>,
}

impl Chat {
    /// True for a group chat.
    pub fn is_group(&self) -> bool {
        self.address.ends_with("@g.us")
    }

    /// The number of a one-to-one chat, from its address.
    pub fn number(&self) -> Option<&str> {
        let (user, server) = self.address.split_once('@')?;
        (server == "s.whatsapp.net" && !user.is_empty()).then_some(user)
    }
}

/// One row of WhatsApp's `jid` table.
#[derive(Default)]
struct Jid {
    user: Option<String>,
    server: Option<String>,
    raw: Option<String>,
}

impl Jid {
    fn server(&self) -> &str {
        self.server
            .as_deref()
            .filter(|s| !s.is_empty())
            .or_else(|| self.raw.as_deref()?.rsplit_once('@').map(|(_, s)| s))
            .unwrap_or("")
    }

    fn user(&self) -> Option<&str> {
        self.user.as_deref().filter(|u| !u.is_empty()).or_else(|| {
            self.raw
                .as_deref()?
                .split_once('@')
                .map(|(u, _)| u)
                .filter(|u| !u.is_empty())
        })
    }

    fn raw(&self) -> Option<&str> {
        self.raw.as_deref().filter(|r| !r.is_empty())
    }

    fn is_lid(&self) -> bool {
        self.server() == "lid"
    }

    fn phone(&self) -> Option<&str> {
        (self.server() == "s.whatsapp.net")
            .then(|| self.user())
            .flatten()
    }

    fn address(&self) -> Option<String> {
        self.raw().map(str::to_string).or_else(|| {
            let user = self.user()?;
            Some(match self.server() {
                "" => user.to_string(),
                server => format!("{user}@{server}"),
            })
        })
    }
}

fn all_jids(conn: &Connection) -> rusqlite::Result<HashMap<i64, Jid>> {
    let mut stmt = conn.prepare("SELECT _id, user, server, raw_string FROM jid")?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            Jid {
                user: r.get(1)?,
                server: r.get(2)?,
                raw: r.get(3)?,
            },
        ))
    })?;
    let mut out = HashMap::new();
    for row in rows {
        let (id, jid) = row?;
        out.insert(id, jid);
    }
    Ok(out)
}

/// The links from hidden ids to real jids. Empty when `jid_map` is missing or has other
/// columns, as older databases do.
fn lid_links(conn: &Connection) -> HashMap<i64, i64> {
    let Ok(mut stmt) = conn.prepare("SELECT lid_row_id, jid_row_id FROM jid_map") else {
        return HashMap::new();
    };
    let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))) else {
        return HashMap::new();
    };
    rows.flatten().collect()
}

fn mapped_phone<'a>(
    id: i64,
    jids: &'a HashMap<i64, Jid>,
    links: &HashMap<i64, i64>,
) -> Option<&'a Jid> {
    let jid = jids.get(links.get(&id)?)?;
    jid.phone().map(|_| jid)
}

fn sender_words(id: i64, jids: &HashMap<i64, Jid>, links: &HashMap<i64, i64>) -> Option<String> {
    let jid = jids.get(&id)?;
    if let Some(user) = jid.phone() {
        return Some(user.to_string());
    }
    if jid.is_lid() {
        if let Some(mapped) = mapped_phone(id, jids, links)
            && let Some(user) = mapped.phone()
        {
            return Some(user.to_string());
        }
        return Some("Someone in the group".into());
    }
    match jid.address() {
        Some(address) if !address.is_empty() => Some(address),
        _ => Some("Someone in the group".into()),
    }
}

fn chat_address(id: i64, jids: &HashMap<i64, Jid>, links: &HashMap<i64, i64>) -> String {
    let Some(jid) = jids.get(&id) else {
        return String::new();
    };
    if jid.phone().is_some() {
        return jid.address().unwrap_or_default();
    }
    if jid.is_lid()
        && let Some(mapped) = mapped_phone(id, jids, links)
    {
        return mapped.address().unwrap_or_default();
    }
    jid.address().unwrap_or_default()
}

/// The mark for a message kind that has no text or file of its own.
fn mark(kind: Option<i64>) -> Option<&'static str> {
    match kind {
        Some(4 | 14) => Some("contact"),
        Some(5 | 16) => Some("location"),
        Some(66 | 109) => Some("poll"),
        Some(15) => Some("deleted message"),
        _ => None,
    }
}

/// What a message says, with a mark for the kinds this app cannot show whole. A deleted message
/// shows its mark alone, as in WhatsApp.
fn shown(kind: Option<i64>, text: String, has_media: bool) -> String {
    if let Some(mark) = mark(kind) {
        return if text.is_empty() || kind == Some(15) {
            format!("[{mark}]")
        } else {
            format!("[{mark}] {text}")
        };
    }
    if text.is_empty() && !has_media {
        "[message this app cannot show]".to_string()
    } else {
        text
    }
}

fn has_column(conn: &Connection, table: &str, column: &str) -> bool {
    let sql = format!("PRAGMA table_info({table})");
    conn.prepare(&sql)
        .and_then(|mut stmt| {
            let names = stmt
                .query_map([], |r| r.get::<_, String>(1))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(names.iter().any(|name| name == column))
        })
        .unwrap_or(false)
}

/// What a sent file is, from its type.
fn kind(mime: Option<&str>, sticker: bool) -> &'static str {
    let mime = mime.unwrap_or_default();
    if sticker || mime == "image/webp" {
        "sticker"
    } else if mime.starts_with("image/") {
        "photo"
    } else if mime.starts_with("video/") {
        "video"
    } else if mime.starts_with("audio/") {
        "voice message"
    } else {
        "document"
    }
}

/// Opens `db`, an SQLite database in memory, read only, changing its two WAL bytes in place.
fn connect(db: &mut [u8]) -> Result<Connection, String> {
    if !db.starts_with(b"SQLite format 3\0") {
        return Err("The chat backup opened, but it holds no chat database.".into());
    }
    // WhatsApp's database may be in WAL mode; in memory it is read as an ordinary database.
    for at in [18, 19] {
        if let Some(b) = db.get_mut(at) {
            *b = 1;
        }
    }
    let mut conn = Connection::open_in_memory().map_err(|e| e.to_string())?;
    let len = db.len();
    conn.deserialize_read_exact("main", &*db, len, true)
        .map_err(|e| format!("The chat database cannot be read: {e}"))?;
    Ok(conn)
}

fn has_table(conn: &Connection, name: &str) -> bool {
    conn.query_row(
        "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1",
        [name],
        |_| Ok(()),
    )
    .optional()
    .ok()
    .flatten()
    .is_some()
}

fn damaged(e: rusqlite::Error) -> String {
    format!("The chats are in a form this app cannot read yet ({e}).")
}

/// Every chat in `db`, an opened WhatsApp database, with its messages. Chats with no messages
/// and WhatsApp's Status updates are left out.
pub fn read(db: &mut [u8]) -> Result<Vec<Chat>, String> {
    let conn = connect(db)?;
    read_chats(&conn)
}

/// [`read`] for the backup's own buffer, wiped and dropped as soon as SQLite has its copy.
pub(crate) fn read_owned(mut db: Zeroizing<Vec<u8>>) -> Result<Vec<Chat>, String> {
    let conn = connect(&mut db)?;
    drop(db);
    read_chats(&conn)
}

fn read_chats(conn: &Connection) -> Result<Vec<Chat>, String> {
    let chats = if ["message", "chat", "jid"]
        .iter()
        .all(|t| has_table(conn, t))
    {
        read_new(conn)
    } else if has_table(conn, "messages") {
        read_old(conn)
    } else {
        return Err("The chats are in a form this app does not know yet.".into());
    }
    .map_err(damaged)?;
    Ok(chats
        .into_values()
        .filter(|c| !c.lines.is_empty() && c.address != "status@broadcast" && c.address != "-1")
        .collect())
}

/// Reads one message row: text, from_me, timestamp, media path, media type, sticker.
fn line(row: &Row<'_>) -> rusqlite::Result<Line> {
    let text: Option<String> = row.get("text")?;
    let path: Option<String> = row.get("path")?;
    let mime: Option<String> = row.get("mime")?;
    let sticker: bool = row.get::<_, Option<i64>>("sticker")?.unwrap_or(0) != 0;
    let media = (path.is_some() || mime.is_some() || sticker).then(|| Media {
        kind: kind(mime.as_deref(), sticker),
        path: path.filter(|p| !p.is_empty()),
    });
    Ok(Line {
        ms: row.get::<_, Option<i64>>("ms")?.unwrap_or(0),
        me: row.get::<_, Option<i64>>("me")?.unwrap_or(0) != 0,
        from: None,
        text: text.unwrap_or_default(),
        media,
    })
}

/// The layout since 2021.
fn read_new(conn: &Connection) -> rusqlite::Result<BTreeMap<String, Chat>> {
    let jids = all_jids(conn)?;
    let links = lid_links(conn);
    let mut chats: BTreeMap<i64, Chat> = BTreeMap::new();
    let mut stmt = conn.prepare("SELECT chat._id, chat.jid_row_id, chat.subject FROM chat")?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, Option<i64>>(1)?,
            r.get::<_, Option<String>>(2)?,
        ))
    })?;
    for row in rows {
        let (id, jid_id, subject) = row?;
        let address = jid_id
            .map(|j| chat_address(j, &jids, &links))
            .unwrap_or_default();
        chats.insert(
            id,
            Chat {
                address,
                subject: subject.filter(|s| !s.is_empty()),
                lines: Vec::new(),
            },
        );
    }
    let media = has_table(conn, "message_media");
    let sql = format!(
        "SELECT message.chat_row_id AS chat, message.from_me AS me, message.timestamp AS ms, \
         message.text_data AS text, (message.message_type = 20) AS sticker, \
         message.message_type AS kind, message.sender_jid_row_id AS sender_id, {} \
         FROM message {} \
         WHERE COALESCE(message.message_type, -1) NOT IN (7, 8, 10, 11, 90) \
         ORDER BY message.chat_row_id, message.timestamp, message._id",
        if media {
            "message_media.file_path AS path, message_media.mime_type AS mime"
        } else {
            "NULL AS path, NULL AS mime"
        },
        if media {
            "LEFT JOIN message_media ON message_media.message_row_id = message._id"
        } else {
            ""
        }
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], |r| {
        let sender_id: Option<i64> = r.get("sender_id")?;
        let kind: Option<i64> = r.get("kind")?;
        let mut line = line(r)?;
        line.from = if line.me {
            None
        } else {
            sender_id.and_then(|id| sender_words(id, &jids, &links))
        };
        line.text = shown(kind, line.text, line.media.is_some());
        Ok((r.get::<_, i64>("chat")?, line))
    })?;
    for row in rows {
        let (chat, line) = row?;
        if let Some(c) = chats.get_mut(&chat) {
            c.lines.push(line);
        }
    }
    let mut by_address: BTreeMap<String, Chat> = BTreeMap::new();
    for (id, mut chat) in chats {
        chat.lines.sort_by_key(|l| l.ms);
        let key = if chat.address.is_empty() {
            format!("\0{id}")
        } else {
            chat.address.clone()
        };
        match by_address.entry(key) {
            Entry::Vacant(slot) => {
                slot.insert(chat);
            }
            Entry::Occupied(mut slot) => {
                let joined = slot.get_mut();
                if joined.subject.is_none() {
                    joined.subject = chat.subject;
                }
                joined.lines.extend(chat.lines);
                joined.lines.sort_by_key(|l| l.ms);
            }
        }
    }
    Ok(by_address)
}

/// The layout before 2021.
fn read_old(conn: &Connection) -> rusqlite::Result<BTreeMap<String, Chat>> {
    let mut chats: BTreeMap<String, Chat> = BTreeMap::new();
    if has_table(conn, "chat_list") {
        let mut stmt = conn.prepare("SELECT key_remote_jid, subject FROM chat_list")?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, Option<String>>(0)?,
                r.get::<_, Option<String>>(1)?,
            ))
        })?;
        for row in rows {
            let (address, subject) = row?;
            let address = address.unwrap_or_default();
            chats.insert(
                address.clone(),
                Chat {
                    address,
                    subject: subject.filter(|s| !s.is_empty()),
                    lines: Vec::new(),
                },
            );
        }
    }
    let kind = if has_column(conn, "messages", "media_wa_type") {
        "CAST(media_wa_type AS INTEGER)"
    } else {
        "NULL"
    };
    let sql = format!(
        "SELECT key_remote_jid AS chat, key_from_me AS me, timestamp AS ms, data AS text, \
         0 AS sticker, {kind} AS kind, remote_resource AS sender, \
         media_name AS path, media_mime_type AS mime FROM messages \
         WHERE (status IS NULL OR status != 6) AND ({kind} IS NULL OR {kind} NOT IN (8, 10, 11)) \
         ORDER BY key_remote_jid, timestamp, _id"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], |r| {
        let kind: Option<i64> = r.get("kind")?;
        let mut line = line(r)?;
        line.from = if line.me { None } else { r.get("sender")? };
        line.text = shown(kind, line.text, line.media.is_some());
        Ok((r.get::<_, Option<String>>("chat")?, line))
    })?;
    for row in rows {
        let (address, mut line) = row?;
        let address = address.unwrap_or_default();
        // The old layout names a sent file without its folder, and a group's sender by address.
        if let Some(m) = &mut line.media {
            m.path = None;
        }
        line.from = line
            .from
            .map(|f| f.split('@').next().unwrap_or_default().to_string());
        chats
            .entry(address.clone())
            .or_insert_with(|| Chat {
                address,
                subject: None,
                lines: Vec::new(),
            })
            .lines
            .push(line);
    }
    Ok(chats)
}

/// Makes a database in WhatsApp's layout since 2021, from `chats` (address, subject, and
/// messages as (ms, me, sender, text, media path, mime)). Only for tests: no real chats are
/// kept with the code.
#[doc(hidden)]
#[expect(clippy::type_complexity, reason = "a made-up database for tests")]
pub fn make_for_test(
    chats: &[(
        &str,
        Option<&str>,
        &[(i64, bool, Option<&str>, &str, Option<&str>, Option<&str>)],
    )],
) -> rusqlite::Result<Vec<u8>> {
    let mut conn = Connection::open_in_memory()?;
    conn.execute_batch(
        "CREATE TABLE jid (_id INTEGER PRIMARY KEY, user TEXT, server TEXT, raw_string TEXT);
         CREATE TABLE chat (_id INTEGER PRIMARY KEY, jid_row_id INTEGER, subject TEXT);
         CREATE TABLE message (_id INTEGER PRIMARY KEY, chat_row_id INTEGER, from_me INTEGER,
             key_id TEXT, sender_jid_row_id INTEGER, timestamp INTEGER, text_data TEXT,
             message_type INTEGER);
         CREATE TABLE message_media (message_row_id INTEGER, file_path TEXT, mime_type TEXT);",
    )?;
    let jid = |address: &str| -> rusqlite::Result<i64> {
        let (user, server) = address.split_once('@').unwrap_or((address, ""));
        conn.execute(
            "INSERT INTO jid (user, server, raw_string) VALUES (?1, ?2, ?3)",
            (user, server, address),
        )?;
        Ok(conn.last_insert_rowid())
    };
    for (address, subject, lines) in chats {
        let chat_jid = jid(address)?;
        conn.execute(
            "INSERT INTO chat (jid_row_id, subject) VALUES (?1, ?2)",
            (chat_jid, subject),
        )?;
        let chat = conn.last_insert_rowid();
        for (ms, me, sender, text, path, mime) in lines.iter() {
            let sender = sender
                .map(|s| jid(&format!("{s}@s.whatsapp.net")))
                .transpose()?;
            let media = path.is_some() || mime.is_some();
            conn.execute(
                "INSERT INTO message (chat_row_id, from_me, key_id, sender_jid_row_id, timestamp, \
                 text_data, message_type) VALUES (?1, ?2, 'k', ?3, ?4, ?5, ?6)",
                (
                    chat,
                    me,
                    sender,
                    ms,
                    (!text.is_empty()).then_some(text),
                    i64::from(media),
                ),
            )?;
            if media {
                let message = conn.last_insert_rowid();
                conn.execute(
                    "INSERT INTO message_media VALUES (?1, ?2, ?3)",
                    (message, path, mime),
                )?;
            }
        }
    }
    Ok(conn.serialize("main")?.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANU: &str = "919800000001@s.whatsapp.net";
    const FAMILY: &str = "120363000000@g.us";

    #[test]
    fn chats_come_back_with_their_messages_in_order() {
        let mut db = make_for_test(&[
            (
                ANU,
                None,
                &[
                    (2_000, true, None, "See you at 6", None, None),
                    (1_000, false, None, "Are you coming?", None, None),
                ],
            ),
            (
                FAMILY,
                Some("Family"),
                &[(
                    3_000,
                    false,
                    Some("919800000002"),
                    "Dinner is ready",
                    None,
                    None,
                )],
            ),
        ])
        .unwrap();

        let chats = read(&mut db).unwrap();

        assert_eq!(chats.len(), 2);
        let anu = chats.iter().find(|c| c.address == ANU).unwrap();
        assert_eq!(anu.number(), Some("919800000001"));
        assert!(!anu.is_group());
        let texts: Vec<(&str, bool)> = anu.lines.iter().map(|l| (l.text.as_str(), l.me)).collect();
        assert_eq!(texts, [("Are you coming?", false), ("See you at 6", true)]);
        let family = chats.iter().find(|c| c.is_group()).unwrap();
        assert_eq!(family.subject.as_deref(), Some("Family"));
        assert_eq!(family.number(), None);
        assert_eq!(family.lines[0].from.as_deref(), Some("919800000002"));
    }

    #[test]
    fn a_sent_photo_keeps_its_place_in_whatsapps_folder() {
        let mut db = make_for_test(&[(
            ANU,
            None,
            &[(
                1_000,
                false,
                None,
                "",
                Some("Media/WhatsApp Images/IMG-20261201-WA0001.jpg"),
                Some("image/jpeg"),
            )],
        )])
        .unwrap();

        let line = &read(&mut db).unwrap()[0].lines[0];

        assert_eq!(
            line.media,
            Some(Media {
                kind: "photo",
                path: Some("Media/WhatsApp Images/IMG-20261201-WA0001.jpg".into())
            })
        );
    }

    #[test]
    fn status_updates_and_empty_chats_are_left_out() {
        let mut db = make_for_test(&[
            (
                "status@broadcast",
                None,
                &[(1, false, None, "My trip", None, None)],
            ),
            (ANU, None, &[]),
        ])
        .unwrap();

        assert_eq!(read(&mut db).unwrap(), Vec::new());
    }

    #[test]
    fn the_layout_before_2021_is_read_too() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE messages (_id INTEGER PRIMARY KEY, key_remote_jid TEXT, key_from_me INTEGER,
                 data TEXT, timestamp INTEGER, media_mime_type TEXT, media_name TEXT,
                 remote_resource TEXT, status INTEGER);
             CREATE TABLE chat_list (key_remote_jid TEXT, subject TEXT);
             INSERT INTO chat_list VALUES ('120363000000@g.us', 'Old friends');
             INSERT INTO messages VALUES (1, '120363000000@g.us', 0, 'Hello', 500, NULL, NULL,
                 '919800000003@s.whatsapp.net', 0);
             INSERT INTO messages VALUES (2, '120363000000@g.us', 0, NULL, 400, NULL, NULL, NULL, 6);
             INSERT INTO messages VALUES (3, '919800000001@s.whatsapp.net', 1, NULL, 600,
                 'video/mp4', 'VID-1.mp4', NULL, 0);",
        )
        .unwrap();
        let mut db = conn.serialize("main").unwrap().to_vec();

        let chats = read(&mut db).unwrap();

        let group = chats.iter().find(|c| c.is_group()).unwrap();
        assert_eq!(group.subject.as_deref(), Some("Old friends"));
        assert_eq!(group.lines.len(), 1);
        assert_eq!(group.lines[0].from.as_deref(), Some("919800000003"));
        let one = chats.iter().find(|c| !c.is_group()).unwrap();
        assert_eq!(one.lines[0].media.as_ref().unwrap().kind, "video");
    }

    #[test]
    fn a_database_of_another_kind_says_so() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE notes (body TEXT);")
            .unwrap();
        let mut db = conn.serialize("main").unwrap().to_vec();

        assert!(read(&mut db).unwrap_err().contains("does not know yet"));
        let mut not_a_database = *b"not a database";
        assert!(
            read(&mut not_a_database)
                .unwrap_err()
                .contains("no chat database")
        );
    }

    #[test]
    fn a_database_saved_in_wal_mode_still_opens() {
        let mut db = make_for_test(&[(ANU, None, &[(1, true, None, "Hi", None, None)])]).unwrap();
        db[18] = 2;
        db[19] = 2;

        assert_eq!(read(&mut db).unwrap().len(), 1);
    }

    #[test]
    fn a_wal_database_is_marked_for_reading_in_place() {
        let mut db = make_for_test(&[(ANU, None, &[(1, true, None, "Hi", None, None)])]).unwrap();
        db[18] = 2;
        db[19] = 2;

        let chats = read(&mut db).unwrap();

        assert_eq!(chats.len(), 1);
        assert_eq!([db[18], db[19]], [1, 1]);
    }

    fn raw(sql: &str) -> Vec<u8> {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(sql).unwrap();
        conn.serialize("main").unwrap().to_vec()
    }

    const NEW_SCHEMA: &str = "
        CREATE TABLE jid (_id INTEGER PRIMARY KEY, user TEXT, server TEXT, raw_string TEXT);
        CREATE TABLE chat (_id INTEGER PRIMARY KEY, jid_row_id INTEGER, subject TEXT);
        CREATE TABLE message (_id INTEGER PRIMARY KEY, chat_row_id INTEGER, from_me INTEGER,
            key_id TEXT, sender_jid_row_id INTEGER, timestamp INTEGER, text_data TEXT,
            message_type INTEGER);
        CREATE TABLE message_media (message_row_id INTEGER, file_path TEXT, mime_type TEXT);
    ";

    #[test]
    fn a_hidden_group_sender_shows_the_mapped_number_or_words() {
        let mut db = raw(&format!(
            "{NEW_SCHEMA}
             INSERT INTO jid VALUES (1, '919800000001', 's.whatsapp.net', '919800000001@s.whatsapp.net');
             INSERT INTO jid VALUES (2, '200000000000002', 'lid', '200000000000002@lid');
             INSERT INTO jid VALUES (3, '919800000003', 's.whatsapp.net', '919800000003@s.whatsapp.net');
             INSERT INTO jid VALUES (4, '200000000000004', 'lid', '200000000000004@lid');
             INSERT INTO jid VALUES (5, '120363000000', 'g.us', '120363000000@g.us');
             INSERT INTO jid VALUES (6, '200000000000006', 'newsletter', '200000000000006@newsletter');
             CREATE TABLE jid_map (lid_row_id INTEGER, jid_row_id INTEGER);
             INSERT INTO jid_map VALUES (4, 3);
             INSERT INTO chat VALUES (1, 5, 'Family');
             INSERT INTO message VALUES (1, 1, 0, 'k', 2, 1000, 'one', 0);
             INSERT INTO message VALUES (2, 1, 0, 'k', 4, 2000, 'two', 0);
             INSERT INTO message VALUES (3, 1, 0, 'k', 6, 3000, 'three', 0);
             INSERT INTO message VALUES (4, 1, 0, 'k', 1, 4000, 'four', 0);"
        ));

        let chats = read(&mut db).unwrap();

        let family = chats.iter().find(|c| c.is_group()).unwrap();
        let from: Vec<Option<&str>> = family.lines.iter().map(|l| l.from.as_deref()).collect();
        assert_eq!(
            from,
            [
                Some("Someone in the group"),
                Some("919800000003"),
                Some("200000000000006@newsletter"),
                Some("919800000001"),
            ]
        );
    }

    #[test]
    fn chats_without_a_jid_are_kept_apart() {
        let mut db = raw(&format!(
            "{NEW_SCHEMA}
             INSERT INTO chat VALUES (1, 99, NULL);
             INSERT INTO chat VALUES (2, 100, NULL);
             INSERT INTO message VALUES (1, 1, 0, 'k', NULL, 1000, 'first', 0);
             INSERT INTO message VALUES (2, 2, 0, 'k', NULL, 2000, 'second', 0);"
        ));

        let chats = read(&mut db).unwrap();

        assert_eq!(chats.len(), 2);
        assert!(chats.iter().all(|c| c.address.is_empty()));
        let mut texts: Vec<&str> = chats.iter().map(|c| c.lines[0].text.as_str()).collect();
        texts.sort_unstable();
        assert_eq!(texts, ["first", "second"]);
    }

    #[test]
    fn the_placeholder_address_minus_one_is_left_out_in_both_layouts() {
        let mut new = raw(&format!(
            "{NEW_SCHEMA}
             INSERT INTO jid VALUES (1, '-1', '', '-1');
             INSERT INTO chat VALUES (1, 1, NULL);
             INSERT INTO message VALUES (1, 1, 0, 'k', NULL, 1000, 'placeholder', 0);"
        ));
        assert_eq!(read(&mut new).unwrap(), Vec::new());

        let mut old = raw("
             CREATE TABLE messages (_id INTEGER PRIMARY KEY, key_remote_jid TEXT, key_from_me INTEGER,
                 data TEXT, timestamp INTEGER, media_mime_type TEXT, media_name TEXT,
                 remote_resource TEXT, status INTEGER, media_wa_type INTEGER);
             INSERT INTO messages VALUES (1, '-1', 0, 'placeholder', 1000, NULL, NULL, NULL, 0, 0);");
        assert_eq!(read(&mut old).unwrap(), Vec::new());
    }

    #[test]
    fn a_database_without_usable_jid_map_columns_still_opens() {
        for map in [
            "",
            "CREATE TABLE jid_map (something INTEGER); INSERT INTO jid_map VALUES (1);",
        ] {
            let mut db = raw(&format!(
                "{NEW_SCHEMA}
                 {map}
                 INSERT INTO jid VALUES (1, '200000000000001', 'lid', '200000000000001@lid');
                 INSERT INTO jid VALUES (2, '120363000000', 'g.us', '120363000000@g.us');
                 INSERT INTO chat VALUES (1, 2, 'Family');
                 INSERT INTO message VALUES (1, 1, 0, 'k', 1, 1000, 'hi', 0);"
            ));

            let chats = read(&mut db).unwrap();

            assert_eq!(
                chats[0].lines[0].from.as_deref(),
                Some("Someone in the group")
            );
        }
    }

    #[test]
    fn two_chats_of_one_person_are_joined_in_time_order() {
        let mut db = raw(&format!(
            "{NEW_SCHEMA}
             INSERT INTO jid VALUES (1, '919800000001', 's.whatsapp.net', '919800000001@s.whatsapp.net');
             INSERT INTO jid VALUES (2, '200000000000002', 'lid', '200000000000002@lid');
             INSERT INTO jid VALUES (3, '200000000000003', 'lid', '200000000000003@lid');
             INSERT INTO jid VALUES (4, '919800000004', 's.whatsapp.net', '919800000004@s.whatsapp.net');
             CREATE TABLE jid_map (lid_row_id INTEGER, jid_row_id INTEGER);
             INSERT INTO jid_map VALUES (2, 1);
             INSERT INTO chat VALUES (1, 1, NULL);
             INSERT INTO chat VALUES (2, 2, NULL);
             INSERT INTO chat VALUES (3, 3, NULL);
             INSERT INTO message VALUES (1, 1, 0, 'k', NULL, 3000, 'three', 0);
             INSERT INTO message VALUES (2, 1, 1, 'k', NULL, 1000, 'one', 0);
             INSERT INTO message VALUES (3, 2, 0, 'k', 4, 4000, 'four', 0);
             INSERT INTO message VALUES (4, 2, 1, 'k', NULL, 2000, 'two', 0);
             INSERT INTO message VALUES (5, 3, 0, 'k', 4, 5000, 'hidden', 0);"
        ));

        let mut chats = read(&mut db).unwrap();
        chats.sort_by(|a, b| a.address.cmp(&b.address));

        let together = chats
            .iter()
            .find(|c| c.address == ANU)
            .expect("the lid chat and the phone chat are one");
        let texts: Vec<&str> = together.lines.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(texts, ["one", "two", "three", "four"]);
        assert_eq!(together.number(), Some("919800000001"));
        let hidden = chats
            .iter()
            .find(|c| c.lines.iter().any(|l| l.text == "hidden"))
            .unwrap();
        assert_eq!(hidden.number(), None);
        assert!(hidden.address.ends_with("@lid"));
        assert_eq!(hidden.lines[0].from.as_deref(), Some("919800000004"));
    }

    #[test]
    fn messages_without_text_or_a_file_show_a_mark_and_keep_their_text() {
        let mut db = raw(&format!(
            "{NEW_SCHEMA}
             INSERT INTO jid VALUES (1, '919800000001', 's.whatsapp.net', '919800000001@s.whatsapp.net');
             INSERT INTO chat VALUES (1, 1, NULL);
             INSERT INTO message VALUES (1, 1, 0, 'k', NULL, 1000, NULL, 4);
             INSERT INTO message VALUES (2, 1, 0, 'k', NULL, 2000, 'Card', 14);
             INSERT INTO message VALUES (3, 1, 0, 'k', NULL, 3000, NULL, 5);
             INSERT INTO message VALUES (4, 1, 0, 'k', NULL, 4000, 'Here', 16);
             INSERT INTO message VALUES (5, 1, 0, 'k', NULL, 5000, NULL, 66);
             INSERT INTO message VALUES (6, 1, 0, 'k', NULL, 6000, 'Lunch?', 109);
             INSERT INTO message VALUES (7, 1, 0, 'k', NULL, 7000, NULL, 15);
             INSERT INTO message VALUES (8, 1, 0, 'k', NULL, 8000, NULL, 999);
             INSERT INTO message VALUES (9, 1, 0, 'k', NULL, 9000, 'Hello', 0);"
        ));

        let chats = read(&mut db).unwrap();

        let texts: Vec<&str> = chats[0].lines.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(
            texts,
            [
                "[contact]",
                "[contact] Card",
                "[location]",
                "[location] Here",
                "[poll]",
                "[poll] Lunch?",
                "[deleted message]",
                "[message this app cannot show]",
                "Hello",
            ]
        );
    }

    #[test]
    fn system_and_call_rows_stay_left_out() {
        let mut db = raw(&format!(
            "{NEW_SCHEMA}
             INSERT INTO jid VALUES (1, '919800000001', 's.whatsapp.net', '919800000001@s.whatsapp.net');
             INSERT INTO chat VALUES (1, 1, NULL);
             INSERT INTO message VALUES (1, 1, 0, 'k', NULL, 1000, NULL, 7);
             INSERT INTO message VALUES (2, 1, 0, 'k', NULL, 2000, NULL, 90);
             INSERT INTO message VALUES (3, 1, 0, 'k', NULL, 3000, '', 7);
             INSERT INTO message VALUES (4, 1, 0, 'k', NULL, 4000, NULL, 8);
             INSERT INTO message VALUES (5, 1, 0, 'k', NULL, 5000, NULL, 10);
             INSERT INTO message VALUES (6, 1, 0, 'k', NULL, 6000, NULL, 11);
             INSERT INTO message VALUES (7, 1, 0, 'k', NULL, 7000, 'kept', 0);"
        ));

        let chats = read(&mut db).unwrap();

        let texts: Vec<&str> = chats[0].lines.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(texts, ["kept"]);
    }

    #[test]
    fn a_chat_holding_only_system_rows_does_not_appear() {
        let mut db = raw(&format!(
            "{NEW_SCHEMA}
             INSERT INTO jid VALUES (1, '919800000001', 's.whatsapp.net', '919800000001@s.whatsapp.net');
             INSERT INTO chat VALUES (1, 1, NULL);
             INSERT INTO message VALUES (1, 1, 0, 'k', NULL, 1000, NULL, 7);"
        ));

        assert_eq!(read(&mut db).unwrap(), Vec::new());
    }

    #[test]
    fn the_old_layout_marks_contacts_and_locations_and_leaves_out_calls_and_system() {
        let mut db = raw("
             CREATE TABLE messages (_id INTEGER PRIMARY KEY, key_remote_jid TEXT, key_from_me INTEGER,
                 data TEXT, timestamp INTEGER, media_mime_type TEXT, media_name TEXT,
                 remote_resource TEXT, status INTEGER, media_wa_type INTEGER);
             CREATE TABLE chat_list (key_remote_jid TEXT, subject TEXT);
             INSERT INTO chat_list VALUES ('919800000001@s.whatsapp.net', NULL);
             INSERT INTO messages VALUES (1, '919800000001@s.whatsapp.net', 0, NULL, 1000, NULL, NULL, NULL, 0, 4);
             INSERT INTO messages VALUES (2, '919800000001@s.whatsapp.net', 0, 'Here', 2000, NULL, NULL, NULL, 0, 5);
             INSERT INTO messages VALUES (3, '919800000001@s.whatsapp.net', 0, NULL, 3000, NULL, NULL, NULL, 0, 8);
             INSERT INTO messages VALUES (4, '919800000001@s.whatsapp.net', 0, NULL, 4000, NULL, NULL, NULL, 0, 10);
             INSERT INTO messages VALUES (5, '919800000001@s.whatsapp.net', 0, NULL, 5000, NULL, NULL, NULL, 0, 11);
             INSERT INTO messages VALUES (6, '919800000001@s.whatsapp.net', 0, NULL, 6000, NULL, NULL, NULL, 6, 0);
             INSERT INTO messages VALUES (7, '919800000001@s.whatsapp.net', 0, NULL, 7000, 'image/jpeg', 'IMG-1.jpg', NULL, 0, 1);
             INSERT INTO messages VALUES (8, '919800000001@s.whatsapp.net', 0, 'Hi', 8000, NULL, NULL, NULL, 0, 0);");

        let chats = read(&mut db).unwrap();

        let texts: Vec<&str> = chats[0].lines.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(texts, ["[contact]", "[location] Here", "", "Hi"]);
        assert_eq!(
            chats[0].lines[2].media.as_ref().map(|m| m.kind),
            Some("photo")
        );
    }

    #[test]
    fn a_deleted_message_shows_no_text_even_when_whatsapp_kept_it() {
        let mut db = raw(&format!(
            "{NEW_SCHEMA}
             INSERT INTO jid VALUES (1, '919800000001', 's.whatsapp.net', '919800000001@s.whatsapp.net');
             INSERT INTO chat VALUES (1, 1, NULL);
             INSERT INTO message VALUES (1, 1, 0, 'k', NULL, 1000, 'taken back', 15);"
        ));

        let chats = read(&mut db).unwrap();

        assert_eq!(chats[0].lines[0].text, "[deleted message]");
    }

    #[test]
    fn old_messages_without_a_status_are_kept_and_the_owners_own_have_no_sender() {
        let mut db = raw("
             CREATE TABLE messages (_id INTEGER PRIMARY KEY, key_remote_jid TEXT, key_from_me INTEGER,
                 data TEXT, timestamp INTEGER, media_mime_type TEXT, media_name TEXT,
                 remote_resource TEXT, status INTEGER);
             INSERT INTO messages VALUES (1, '120363000000@g.us', 0, 'Hi', 1000, NULL, NULL,
                 '919800000002@s.whatsapp.net', NULL);
             INSERT INTO messages VALUES (2, '120363000000@g.us', 1, 'Hello', 2000, NULL, NULL,
                 '919800000003@s.whatsapp.net', 0);");

        let chats = read(&mut db).unwrap();

        let from: Vec<Option<&str>> = chats[0].lines.iter().map(|l| l.from.as_deref()).collect();
        assert_eq!(from, [Some("919800000002"), None]);
    }

    #[test]
    fn an_old_database_without_media_wa_type_still_opens_and_shows_the_last_words() {
        let mut db = raw("
             CREATE TABLE messages (_id INTEGER PRIMARY KEY, key_remote_jid TEXT, key_from_me INTEGER,
                 data TEXT, timestamp INTEGER, media_mime_type TEXT, media_name TEXT,
                 remote_resource TEXT, status INTEGER);
             INSERT INTO messages VALUES (1, '919800000001@s.whatsapp.net', 0, NULL, 1000, NULL, NULL, NULL, 0);");

        let chats = read(&mut db).unwrap();

        assert_eq!(chats[0].lines[0].text, "[message this app cannot show]");
    }
}
