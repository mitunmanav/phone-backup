//! The iPhone's notes (`NoteStore.sqlite` of the Notes app) as plain text: each note's text is
//! read from its gzipped protobuf. Formatting, drawings and attachments are left out; locked
//! notes cannot be read without their own password, and are counted.

use super::rows::{columns, or_null};
use flate2::read::GzDecoder;
use rusqlite::Connection;
use std::io::Read;

pub(crate) const DOMAIN: &str = "AppDomainGroup-group.com.apple.notes";
pub(crate) const DATABASE: &str = "NoteStore.sqlite";

/// The largest note read: 50 MB of text. Larger is damage.
const MOST: u64 = 50 << 20;

/// One note.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Note {
    pub title: String,
    pub text: String,
}

/// The notes in `db`, and how many were locked.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Notes {
    pub notes: Vec<Note>,
    pub locked: usize,
}

/// A protobuf varint at the start of `data`, and the rest after it.
fn varint(data: &[u8]) -> Option<(u64, &[u8])> {
    let mut n: u64 = 0;
    for (i, &b) in data.iter().enumerate().take(10) {
        n |= u64::from(b & 0x7F) << (7 * i as u32);
        if b & 0x80 == 0 {
            return Some((n, data.get(i.checked_add(1)?..)?));
        }
    }
    None
}

/// The bytes of the first length-delimited field numbered `field` in the protobuf message `data`.
fn field(mut data: &[u8], want: u64) -> Option<&[u8]> {
    while !data.is_empty() {
        let (key, rest) = varint(data)?;
        let (number, kind) = (key >> 3, key & 7);
        data = match kind {
            0 => varint(rest)?.1,
            1 => rest.get(8..)?,
            2 => {
                let (len, rest) = varint(rest)?;
                let len = usize::try_from(len).ok()?;
                let value = rest.get(..len)?;
                if number == want {
                    return Some(value);
                }
                rest.get(len..)?
            }
            5 => rest.get(4..)?,
            _ => return None,
        };
    }
    None
}

/// A note's text from the Notes app's stored data: gzip, then protobuf fields 2 (document),
/// 3 (note) and 2 (its text).
pub(crate) fn note_text(stored: &[u8]) -> Option<String> {
    let mut plain = Vec::new();
    GzDecoder::new(stored)
        .take(MOST)
        .read_to_end(&mut plain)
        .ok()?;
    let text = field(field(field(&plain, 2)?, 3)?, 2)?;
    String::from_utf8(text.to_vec()).ok()
}

/// Every note in `db` that is not deleted.
pub(crate) fn read(db: &Connection) -> Result<Notes, String> {
    let cols = columns(db, "ZICCLOUDSYNCINGOBJECT");
    if cols.is_empty() || columns(db, "ZICNOTEDATA").is_empty() {
        return Err("the notes database has none of its tables".into());
    }
    let sql = format!(
        "SELECT {}, {}, {}, d.ZDATA FROM ZICCLOUDSYNCINGOBJECT o JOIN ZICNOTEDATA d ON d.ZNOTE = o.Z_PK ORDER BY o.Z_PK",
        or_null(&cols, "ZTITLE1"),
        or_null(&cols, "ZISPASSWORDPROTECTED"),
        or_null(&cols, "ZMARKEDFORDELETION"),
    );
    let mut q = db.prepare(&sql).map_err(|e| e.to_string())?;
    let found = q
        .query_map([], |r| {
            Ok((
                r.get::<_, Option<String>>(0)
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
                r.get::<_, Option<i64>>(1).ok().flatten().unwrap_or(0) != 0,
                r.get::<_, Option<i64>>(2).ok().flatten().unwrap_or(0) != 0,
                r.get::<_, Option<Vec<u8>>>(3)
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
            ))
        })
        .map_err(|e| e.to_string())?;
    let mut out = Notes::default();
    for (title, locked, deleted, data) in found.flatten() {
        if deleted {
            continue;
        }
        if locked {
            out.locked = out.locked.saturating_add(1);
            continue;
        }
        let Some(text) = note_text(&data) else {
            continue;
        };
        let title = if title.trim().is_empty() {
            text.lines().next().unwrap_or("Note").trim().to_string()
        } else {
            title.trim().to_string()
        };
        out.notes.push(Note { title, text });
    }
    Ok(out)
}

#[cfg(test)]
pub(crate) mod make {
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use std::io::Write;

    fn delimited(number: u8, inner: &[u8]) -> Vec<u8> {
        let mut out = vec![(number << 3) | 2];
        let mut len = inner.len();
        loop {
            let b = (len & 0x7F) as u8;
            len >>= 7;
            if len == 0 {
                out.push(b);
                break;
            }
            out.push(b | 0x80);
        }
        out.extend_from_slice(inner);
        out
    }

    /// A note's stored data as the Notes app writes it, with a number field before the text.
    pub(crate) fn stored(text: &str) -> Vec<u8> {
        let mut note = vec![0x08, 0x01];
        note.extend(delimited(2, text.as_bytes()));
        let document = delimited(3, &note);
        let mut proto = vec![0x08, 0x00];
        proto.extend(delimited(2, &document));
        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        gz.write_all(&proto).unwrap();
        gz.finish().unwrap()
    }

    pub(crate) const NOTES_SQL: &str = "
        CREATE TABLE ZICCLOUDSYNCINGOBJECT (Z_PK INTEGER PRIMARY KEY, ZTITLE1 TEXT,
            ZISPASSWORDPROTECTED INTEGER, ZMARKEDFORDELETION INTEGER);
        CREATE TABLE ZICNOTEDATA (Z_PK INTEGER PRIMARY KEY, ZNOTE INTEGER, ZDATA BLOB);
        INSERT INTO ZICCLOUDSYNCINGOBJECT VALUES (1, 'Shopping', 0, 0), (2, 'Bank', 1, 0),
            (3, 'Old', 0, 1), (4, NULL, 0, 0);
    ";
}

#[cfg(test)]
mod tests {
    use super::make::{NOTES_SQL, stored};
    use super::*;

    #[test]
    fn a_notes_text_comes_out_of_its_stored_data() {
        assert_eq!(
            note_text(&stored("milk\neggs")).as_deref(),
            Some("milk\neggs")
        );
        assert_eq!(note_text(b"not gzip"), None);
    }

    #[test]
    fn reads_notes_and_counts_locked_ones() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(NOTES_SQL).unwrap();
        for (note, text) in [
            (1, "milk"),
            (2, "secret"),
            (3, "gone"),
            (4, "Call Ravi\nabout rent"),
        ] {
            db.execute(
                "INSERT INTO ZICNOTEDATA (ZNOTE, ZDATA) VALUES (?1, ?2)",
                rusqlite::params![note, stored(text)],
            )
            .unwrap();
        }

        let notes = read(&db).unwrap();

        assert_eq!(notes.locked, 1);
        assert_eq!(
            notes.notes,
            [
                Note {
                    title: "Shopping".into(),
                    text: "milk".into()
                },
                Note {
                    title: "Call Ravi".into(),
                    text: "Call Ravi\nabout rent".into()
                }
            ]
        );
    }

    #[test]
    fn a_long_note_has_a_long_length() {
        let text = "a".repeat(1000);

        assert_eq!(note_text(&stored(&text)), Some(text));
    }
}
