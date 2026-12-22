//! The iPhone's texts and iMessages (`sms.db`) with their attachments, as an Android backup saves
//! messages: one-to-one texts in `sms.txt`, and group chats and messages with attachments as
//! picture messages in `mms.txt`, their files in `data/mms`.

use super::rows::{columns, or_null, rows};
use super::time::unix_ms;
use rusqlite::Connection;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

pub(crate) const DOMAIN: &str = "HomeDomain";
pub(crate) const DATABASE: &str = "Library/SMS/sms.db";
/// Where attachments are kept: `~/Library/SMS/Attachments/...` is this domain's
/// `Library/SMS/Attachments/...`.
pub(crate) const ATTACHMENTS_DOMAIN: &str = "MediaDomain";

/// An attachment to copy into `data/mms`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Attachment {
    /// The part's id in `mms.txt`.
    pub part: u64,
    /// Its file's name in `data/mms`: `<part>_<name>`, made safe.
    pub file: String,
    /// Where it is in the backup (in [`ATTACHMENTS_DOMAIN`]).
    pub path: String,
    /// The message id and date (seconds) `mms.txt` gives, for `parts.txt`.
    pub mid: String,
    pub date: String,
}

/// The messages in the forms the backup saves.
#[derive(Debug, Default)]
pub(crate) struct Messages {
    pub sms: String,
    pub mms: String,
    pub attachments: Vec<Attachment>,
    /// Texts in `sms.txt`, and picture messages in `mms.txt`.
    pub texts: usize,
    pub pictures: usize,
}

/// One message as `sms.db` holds it.
struct Said {
    id: i64,
    /// ms since 1970.
    when: i64,
    me: bool,
    text: String,
    /// The other person, for a message received: their handle.
    from: String,
    chat: Option<i64>,
}

/// The text inside an `attributedBody` archive, which newer iOS keeps in place of `text`: the
/// string that follows the `NSString` class name, after its `+` marker and its length.
pub(crate) fn archived_text(blob: &[u8]) -> Option<String> {
    let at = blob.windows(8).position(|w| w == b"NSString")?;
    let rest = blob.get(at.checked_add(8)?..)?;
    let plus = rest.iter().take(12).position(|&b| b == b'+')?;
    let rest = rest.get(plus.checked_add(1)?..)?;
    let (len, start): (usize, usize) = match *rest.first()? {
        0x81 => (
            usize::from(u16::from_le_bytes(rest.get(1..3)?.try_into().ok()?)),
            3,
        ),
        0x82 => (
            usize::try_from(u32::from_le_bytes(rest.get(1..5)?.try_into().ok()?)).ok()?,
            5,
        ),
        n => (usize::from(n), 1),
    };
    let text = rest.get(start..start.checked_add(len)?)?;
    String::from_utf8(text.to_vec()).ok()
}

fn sms_file_name(part: u64, name: &str) -> String {
    crate::disk::safe_name(&format!("{part}_{name}"))
}

/// Every message in `db`, the iPhone's `sms.db`, in the backup's forms.
pub(crate) fn read(db: &Connection) -> Result<Messages, String> {
    let cols = columns(db, "message");
    if cols.is_empty() {
        return Err("the message database has no messages table".into());
    }
    let handles: BTreeMap<i64, String> = db
        .prepare("SELECT ROWID, id FROM handle")
        .and_then(|mut q| {
            q.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
                .map(|rows| rows.flatten().collect())
        })
        .unwrap_or_default();
    // Each chat's people, by handle.
    let mut people: BTreeMap<i64, BTreeSet<String>> = BTreeMap::new();
    if let Ok(mut q) = db.prepare("SELECT chat_id, handle_id FROM chat_handle_join") {
        let found = q.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)));
        for (chat, handle) in found.into_iter().flatten().flatten() {
            if let Some(h) = handles.get(&handle) {
                people.entry(chat).or_default().insert(h.clone());
            }
        }
    }
    let chat_of: BTreeMap<i64, i64> = db
        .prepare("SELECT message_id, chat_id FROM chat_message_join")
        .and_then(|mut q| {
            q.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))
                .map(|rows| rows.flatten().collect())
        })
        .unwrap_or_default();
    let mut files_of: BTreeMap<i64, Vec<(String, String, String)>> = BTreeMap::new();
    if let Ok(mut q) = db.prepare(
        "SELECT j.message_id, a.filename, a.mime_type, a.transfer_name FROM message_attachment_join j JOIN attachment a ON a.ROWID = j.attachment_id ORDER BY a.ROWID",
    ) {
        let found = q.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                r.get::<_, Option<String>>(3)?.unwrap_or_default(),
            ))
        });
        for (message, filename, mime, name) in found.into_iter().flatten().flatten() {
            let path = filename
                .strip_prefix("~/")
                .or_else(|| filename.strip_prefix("/var/mobile/"))
                .unwrap_or(&filename)
                .to_string();
            if path.is_empty() {
                continue;
            }
            let name = if name.is_empty() {
                path.rsplit('/').next().unwrap_or("attachment").to_string()
            } else {
                name
            };
            let mime = if mime.is_empty() {
                "application/octet-stream".into()
            } else {
                mime
            };
            files_of.entry(message).or_default().push((path, mime, name));
        }
    }
    let sql = format!(
        "SELECT ROWID, {}, {}, {}, {}, {}, {}, {} FROM message ORDER BY date, ROWID",
        or_null(&cols, "text"),
        or_null(&cols, "attributedBody"),
        or_null(&cols, "handle_id"),
        or_null(&cols, "date"),
        or_null(&cols, "is_from_me"),
        or_null(&cols, "item_type"),
        or_null(&cols, "associated_message_type"),
    );
    let mut q = db.prepare(&sql).map_err(|e| e.to_string())?;
    let found = q
        .query_map([], |r| {
            let id: i64 = r.get(0)?;
            let text: Option<String> = r.get(1).ok().flatten();
            let body: Option<Vec<u8>> = r.get(2).ok().flatten();
            let handle: Option<i64> = r.get(3).ok().flatten();
            let date: Option<f64> = r.get(4).ok().flatten();
            let me: Option<i64> = r.get(5).ok().flatten();
            let item: Option<i64> = r.get(6).ok().flatten();
            let reaction: Option<i64> = r.get(7).ok().flatten();
            Ok((id, text, body, handle, date, me, item, reaction))
        })
        .map_err(|e| e.to_string())?;
    let mut all = Vec::new();
    for (id, text, body, handle, date, me, item, _reaction) in found.flatten() {
        // Other kinds of item are a group renamed, someone added and the like: not messages.
        if item.unwrap_or(0) != 0 {
            continue;
        }
        let text = text
            .filter(|t| !t.trim().is_empty())
            .or_else(|| body.as_deref().and_then(archived_text))
            .unwrap_or_default()
            // iMessage marks where an attachment sat with U+FFFC.
            .replace('\u{FFFC}', "")
            .trim()
            .to_string();
        if text.is_empty() && !files_of.contains_key(&id) {
            continue;
        }
        all.push(Said {
            id,
            when: date.and_then(unix_ms).unwrap_or(0),
            me: me.unwrap_or(0) != 0,
            text,
            from: handle
                .and_then(|h| handles.get(&h))
                .cloned()
                .unwrap_or_default(),
            chat: chat_of.get(&id).copied(),
        });
    }
    let mut sms = Vec::new();
    let mut mms_rows = Vec::new();
    let mut part_rows = Vec::new();
    let mut addresses = String::new();
    let mut attachments = Vec::new();
    let mut part: u64 = 0;
    for m in &all {
        let others: Vec<String> = match m.chat.and_then(|c| people.get(&c)) {
            Some(p) if !p.is_empty() => p.iter().cloned().collect(),
            _ if !m.from.is_empty() => vec![m.from.clone()],
            _ => Vec::new(),
        };
        let files = files_of.get(&m.id);
        if others.len() <= 1 && files.is_none() {
            let who = others.first().cloned().unwrap_or_else(|| m.from.clone());
            sms.push(vec![
                who,
                m.when.to_string(),
                if m.me { "2" } else { "1" }.into(),
                m.text.clone(),
            ]);
            continue;
        }
        let mid = m.id.to_string();
        let date = (m.when / 1000).to_string();
        mms_rows.push(vec![
            mid.clone(),
            date.clone(),
            if m.me { "2" } else { "1" }.into(),
            String::new(),
        ]);
        if !m.text.is_empty() {
            part = part.saturating_add(1);
            part_rows.push(vec![
                part.to_string(),
                mid.clone(),
                "text/plain".into(),
                "text_0.txt".into(),
                m.text.clone(),
            ]);
        }
        for (path, mime, name) in files.into_iter().flatten() {
            part = part.saturating_add(1);
            part_rows.push(vec![
                part.to_string(),
                mid.clone(),
                mime.clone(),
                name.clone(),
                String::new(),
            ]);
            attachments.push(Attachment {
                part,
                file: sms_file_name(part, name),
                path: path.clone(),
                mid: mid.clone(),
                date: date.clone(),
            });
        }
        // Who sent it (137) and who it went to (151), as Android lists a picture message's people.
        let mut people_rows = Vec::new();
        if m.me {
            people_rows.push(vec![
                mid.clone(),
                "insert-address-token".into(),
                "137".into(),
            ]);
            for o in &others {
                people_rows.push(vec![mid.clone(), o.clone(), "151".into()]);
            }
        } else {
            people_rows.push(vec![mid.clone(), m.from.clone(), "137".into()]);
            for o in others.iter().filter(|o| **o != m.from) {
                people_rows.push(vec![mid.clone(), o.clone(), "151".into()]);
            }
        }
        addresses.push_str(&rows(&["msg_id", "address", "type"], &people_rows));
    }
    let mut mms = rows(&["_id", "date", "msg_box", "sub"], &mms_rows);
    mms.push_str("\nParts:\n");
    mms.push_str(&rows(&["_id", "mid", "ct", "cl", "text"], &part_rows));
    mms.push_str("\nAddresses:\n");
    mms.push_str(&addresses);
    Ok(Messages {
        texts: sms.len(),
        pictures: mms_rows.len(),
        sms: rows(&["address", "date", "type", "body"], &sms),
        mms,
        attachments,
    })
}

/// `parts.txt` for the attachments saved, with their sizes: see `backup::PARTS`.
pub(crate) fn parts_list(saved: &[(&Attachment, u64)]) -> String {
    let mut out = String::new();
    for (a, size) in saved {
        let _ = writeln!(out, "{}\t{}\t{}\t{size}\t{}", a.part, a.mid, a.date, a.file);
    }
    out
}

#[cfg(test)]
pub(crate) mod make {
    /// A message database with iOS 16 to 18's tables: a one-to-one chat, a group chat and a
    /// photo.
    pub(crate) const SMS_SQL: &str = "
        CREATE TABLE handle (ROWID INTEGER PRIMARY KEY, id TEXT, service TEXT);
        CREATE TABLE chat (ROWID INTEGER PRIMARY KEY, chat_identifier TEXT, style INTEGER);
        CREATE TABLE chat_handle_join (chat_id INTEGER, handle_id INTEGER);
        CREATE TABLE chat_message_join (chat_id INTEGER, message_id INTEGER);
        CREATE TABLE message (ROWID INTEGER PRIMARY KEY, guid TEXT, text TEXT, attributedBody BLOB,
            handle_id INTEGER, service TEXT, date INTEGER, is_from_me INTEGER, item_type INTEGER,
            associated_message_type INTEGER, cache_has_attachments INTEGER);
        CREATE TABLE attachment (ROWID INTEGER PRIMARY KEY, filename TEXT, mime_type TEXT,
            transfer_name TEXT, total_bytes INTEGER);
        CREATE TABLE message_attachment_join (message_id INTEGER, attachment_id INTEGER);
        INSERT INTO handle VALUES (1, '+919876543210', 'iMessage'), (2, 'mum@example.com', 'iMessage');
        INSERT INTO chat VALUES (1, '+919876543210', 45), (2, 'chat123', 43);
        INSERT INTO chat_handle_join VALUES (1, 1), (2, 1), (2, 2);
        INSERT INTO message VALUES (1, 'a', 'Hi there', NULL, 1, 'iMessage', 788918400000000000, 0, 0, 0, 0);
        INSERT INTO message VALUES (2, 'b', 'Hello', NULL, 0, 'SMS', 788918460000000000, 1, 0, 0, 0);
        INSERT INTO message VALUES (3, 'c', 'Dinner?', NULL, 2, 'iMessage', 788918520000000000, 0, 0, 0, 1);
        INSERT INTO message VALUES (4, 'd', NULL, NULL, 0, 'iMessage', 788918580000000000, 1, 1, 0, 0);
        INSERT INTO chat_message_join VALUES (1, 1), (1, 2), (2, 3), (2, 4);
        INSERT INTO attachment VALUES (1, '~/Library/SMS/Attachments/ab/12/G1/IMG_0001.HEIC',
            'image/heic', 'IMG_0001.HEIC', 5);
        INSERT INTO message_attachment_join VALUES (3, 1);
    ";
}

#[cfg(test)]
mod tests {
    use super::make::SMS_SQL;
    use super::*;

    fn db() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(SMS_SQL).unwrap();
        db
    }

    #[test]
    fn one_to_one_texts_go_in_sms_txt() {
        let m = read(&db()).unwrap();

        let rows = crate::export::rows(&m.sms, &["address", "date", "type", "body"]);

        assert_eq!(m.texts, 2);
        assert_eq!(rows[0], ["+919876543210", "1767225600000", "1", "Hi there"]);
        assert_eq!(rows[1], ["+919876543210", "1767225660000", "2", "Hello"]);
    }

    #[test]
    fn group_chats_and_attachments_are_picture_messages() {
        let m = read(&db()).unwrap();

        let (list, parts, people) = crate::export::mms_tables(&m.mms).unwrap();

        assert_eq!(m.pictures, 1);
        assert_eq!(list[0], ["3", "1767225720", "1", ""]);
        assert_eq!(
            parts[0][2..],
            [
                "text/plain".to_string(),
                "text_0.txt".into(),
                "Dinner?".into()
            ]
        );
        assert_eq!(
            parts[1][2..4],
            ["image/heic".to_string(), "IMG_0001.HEIC".into()]
        );
        assert!(people.contains(&["3".into(), "mum@example.com".into(), "137".into()]));
        assert!(people.contains(&["3".into(), "+919876543210".into(), "151".into()]));
        assert_eq!(
            m.attachments[0].path,
            "Library/SMS/Attachments/ab/12/G1/IMG_0001.HEIC"
        );
        assert_eq!(m.attachments[0].file, "2_IMG_0001.HEIC");
    }

    #[test]
    fn the_read_page_shows_them() {
        let m = read(&db()).unwrap();

        let texts = crate::export::messages(&m.sms, &BTreeMap::new());

        assert_eq!(texts.len(), 2);
        assert!(!texts[0].3, "received");
        assert!(texts[1].3, "sent");
    }

    #[test]
    fn text_in_the_archived_body_is_found() {
        let mut blob = b"\x04\x0bstreamtyped\x81\xe8\x03\x84\x01@\x84\x84\x84\x12NSAttributedString\x00\x84\x84\x08NSObject\x00\x85\x92\x84\x84\x84\x08NSString\x01\x94\x84\x01+".to_vec();
        blob.push(5);
        blob.extend_from_slice(b"hello");
        blob.extend_from_slice(b"\x86\x84\x02iI");

        assert_eq!(archived_text(&blob).as_deref(), Some("hello"));
        assert_eq!(archived_text(b"nothing here"), None);
    }

    #[test]
    fn long_archived_text_has_a_two_byte_length() {
        let text = "x".repeat(300);
        let mut blob = b"NSString\x01\x94\x84\x01+\x81".to_vec();
        blob.extend_from_slice(&300u16.to_le_bytes());
        blob.extend_from_slice(text.as_bytes());

        assert_eq!(archived_text(&blob), Some(text));
    }

    #[test]
    fn parts_txt_lists_each_saved_file() {
        let m = read(&db()).unwrap();

        let list = parts_list(&[(&m.attachments[0], 5)]);

        assert_eq!(list, "2\t3\t1767225720\t5\t2_IMG_0001.HEIC\n");
    }
}
