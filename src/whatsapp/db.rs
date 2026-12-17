//! Reads the chats in an opened WhatsApp database, in memory only: it is never written to disk.
//!
//! WhatsApp has two layouts. Since 2021 the database has `message`, `chat`, `jid` and
//! `message_media`; before that, one `messages` table and `chat_list`. Both are read; anything
//! else gives a clear message. Names of people are not in this database (they are in WhatsApp's
//! `wa.db`), so chats carry phone numbers, and group subjects.

use rusqlite::{Connection, OptionalExtension, Row};
use std::collections::BTreeMap;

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

/// Opens `db`, an SQLite database in memory, read only.
fn connect(db: &[u8]) -> Result<Connection, String> {
    if !db.starts_with(b"SQLite format 3\0") {
        return Err("The chat backup opened, but it holds no chat database.".into());
    }
    let mut copy = zeroize::Zeroizing::new(db.to_vec());
    // WhatsApp's database may be in WAL mode; in memory it is read as an ordinary database.
    for at in [18, 19] {
        if let Some(b) = copy.get_mut(at) {
            *b = 1;
        }
    }
    let mut conn = Connection::open_in_memory().map_err(|e| e.to_string())?;
    let len = copy.len();
    conn.deserialize_read_exact("main", copy.as_slice(), len, true)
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
pub fn read(db: &[u8]) -> Result<Vec<Chat>, String> {
    let conn = connect(db)?;
    let chats = if ["message", "chat", "jid"]
        .iter()
        .all(|t| has_table(&conn, t))
    {
        read_new(&conn)
    } else if has_table(&conn, "messages") {
        read_old(&conn)
    } else {
        return Err("The chats are in a form this app does not know yet.".into());
    }
    .map_err(damaged)?;
    Ok(chats
        .into_values()
        .filter(|c| !c.lines.is_empty() && c.address != "status@broadcast")
        .collect())
}

/// Reads one message row: text, from_me, timestamp, sender, media path, media type, sticker.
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
        from: row.get("sender")?,
        text: text.unwrap_or_default(),
        media,
    })
}

/// The layout since 2021.
fn read_new(conn: &Connection) -> rusqlite::Result<BTreeMap<String, Chat>> {
    let mut chats: BTreeMap<i64, Chat> = BTreeMap::new();
    let mut stmt = conn.prepare(
        "SELECT chat._id, jid.raw_string, chat.subject FROM chat JOIN jid ON jid._id = chat.jid_row_id",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, Option<String>>(1)?,
            r.get::<_, Option<String>>(2)?,
        ))
    })?;
    for row in rows {
        let (id, address, subject) = row?;
        chats.insert(
            id,
            Chat {
                address: address.unwrap_or_default(),
                subject: subject.filter(|s| !s.is_empty()),
                lines: Vec::new(),
            },
        );
    }
    let media = has_table(conn, "message_media");
    let sql = format!(
        "SELECT message.chat_row_id AS chat, message.from_me AS me, message.timestamp AS ms, \
         message.text_data AS text, (message.message_type = 20) AS sticker, \
         CASE WHEN message.from_me = 0 THEN sender.user END AS sender, {} \
         FROM message LEFT JOIN jid AS sender ON sender._id = message.sender_jid_row_id {} \
         WHERE message.message_type != 7 ORDER BY message.chat_row_id, message.timestamp, message._id",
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
    let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>("chat")?, line(r)?)))?;
    for row in rows {
        let (chat, line) = row?;
        if line.text.is_empty() && line.media.is_none() {
            continue;
        }
        if let Some(c) = chats.get_mut(&chat) {
            c.lines.push(line);
        }
    }
    Ok(chats
        .into_values()
        .map(|c| (c.address.clone(), c))
        .collect())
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
    let mut stmt = conn.prepare(
        "SELECT key_remote_jid AS chat, key_from_me AS me, timestamp AS ms, data AS text, \
         0 AS sticker, CASE WHEN key_from_me = 0 THEN remote_resource END AS sender, \
         media_name AS path, media_mime_type AS mime FROM messages \
         WHERE status != 6 ORDER BY key_remote_jid, timestamp, _id",
    )?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, Option<String>>("chat")?, line(r)?)))?;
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
        if line.text.is_empty() && line.media.is_none() {
            continue;
        }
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
        let db = make_for_test(&[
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

        let chats = read(&db).unwrap();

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
        let db = make_for_test(&[(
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

        let line = &read(&db).unwrap()[0].lines[0];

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
        let db = make_for_test(&[
            (
                "status@broadcast",
                None,
                &[(1, false, None, "My trip", None, None)],
            ),
            (ANU, None, &[]),
        ])
        .unwrap();

        assert_eq!(read(&db).unwrap(), Vec::new());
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
        let db = conn.serialize("main").unwrap().to_vec();

        let chats = read(&db).unwrap();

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
        let db = conn.serialize("main").unwrap().to_vec();

        assert!(read(&db).unwrap_err().contains("does not know yet"));
        assert!(
            read(b"not a database")
                .unwrap_err()
                .contains("no chat database")
        );
    }

    #[test]
    fn a_database_saved_in_wal_mode_still_opens() {
        let mut db = make_for_test(&[(ANU, None, &[(1, true, None, "Hi", None, None)])]).unwrap();
        db[18] = 2;
        db[19] = 2;

        assert_eq!(read(&db).unwrap().len(), 1);
    }
}
