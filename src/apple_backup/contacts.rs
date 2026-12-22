//! The iPhone's contacts (`AddressBook.sqlitedb`, with photos from `AddressBookImages.sqlitedb`)
//! as the rows the Read page reads and a full vCard file.

use super::rows::{columns, or_null, rows, vcard_text};
use super::time::unix_ms;
use rusqlite::Connection;
use std::collections::BTreeMap;
use std::fmt::Write as _;

pub(crate) const DOMAIN: &str = "HomeDomain";
pub(crate) const BOOK: &str = "Library/AddressBook/AddressBook.sqlitedb";
pub(crate) const IMAGES: &str = "Library/AddressBook/AddressBookImages.sqlitedb";

/// `ABMultiValue.property` for each kind of detail.
const PHONE: i64 = 3;
const EMAIL: i64 = 4;
const ADDRESS: i64 = 5;
const URL: i64 = 22;

/// One contact as the iPhone keeps it.
#[derive(Default, Debug, Clone, PartialEq)]
pub(crate) struct Contact {
    pub id: i64,
    pub first: String,
    pub middle: String,
    pub last: String,
    pub prefix: String,
    pub suffix: String,
    pub nickname: String,
    pub organization: String,
    pub job: String,
    pub note: String,
    /// Birthday as YYYY-MM-DD.
    pub birthday: String,
    /// (label, number).
    pub phones: Vec<(String, String)>,
    pub emails: Vec<(String, String)>,
    pub urls: Vec<(String, String)>,
    /// (label, street, city, region, postal code, country).
    pub addresses: Vec<(String, [String; 5])>,
    pub photo: Option<Vec<u8>>,
}

impl Contact {
    /// The name shown for the contact: given and family name, else nickname, else company.
    pub(crate) fn display_name(&self) -> String {
        let parts: Vec<&str> = [
            &self.prefix,
            &self.first,
            &self.middle,
            &self.last,
            &self.suffix,
        ]
        .into_iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
        if !parts.is_empty() {
            return parts.join(" ");
        }
        [&self.nickname, &self.organization]
            .into_iter()
            .map(|s| s.trim())
            .find(|s| !s.is_empty())
            .unwrap_or_default()
            .to_string()
    }
}

/// Apple's own labels ("_$!<Mobile>!$_") as plain words; the owner's own labels stay as typed.
fn label(raw: &str) -> String {
    raw.strip_prefix("_$!<")
        .and_then(|l| l.strip_suffix(">!$_"))
        .unwrap_or(raw)
        .to_string()
}

/// A birthday as Apple keeps it (seconds since 2001, as text or a number) as YYYY-MM-DD.
fn birthday(raw: &str) -> String {
    let Ok(seconds) = raw.trim().parse::<f64>() else {
        return String::new();
    };
    unix_ms(seconds)
        .and_then(chrono::DateTime::from_timestamp_millis)
        .map(|d| {
            use chrono::Datelike;
            format!("{:04}-{:02}-{:02}", d.year(), d.month(), d.day())
        })
        .unwrap_or_default()
}

/// Every contact in `book`, the iPhone's address book, with photos from `images` when given.
/// Err when the address book has none of the tables it should.
pub(crate) fn read(book: &Connection, images: Option<&Connection>) -> Result<Vec<Contact>, String> {
    let cols = columns(book, "ABPerson");
    if cols.is_empty() {
        return Err("the address book has no contacts table".into());
    }
    let pick = |c: &str| or_null(&cols, c);
    let sql = format!(
        "SELECT ROWID, {}, {}, {}, {}, {}, {}, {}, {}, {}, {} FROM ABPerson ORDER BY ROWID",
        pick("First"),
        pick("Middle"),
        pick("Last"),
        pick("Prefix"),
        pick("Suffix"),
        pick("Nickname"),
        pick("Organization"),
        pick("JobTitle"),
        pick("Note"),
        pick("Birthday"),
    );
    let text = |r: &rusqlite::Row, i: usize| -> String {
        match r.get_ref(i) {
            Ok(rusqlite::types::ValueRef::Text(t)) => String::from_utf8_lossy(t).into_owned(),
            Ok(rusqlite::types::ValueRef::Real(f)) => f.to_string(),
            Ok(rusqlite::types::ValueRef::Integer(n)) => n.to_string(),
            _ => String::new(),
        }
    };
    let mut q = book.prepare(&sql).map_err(|e| e.to_string())?;
    let mut people: BTreeMap<i64, Contact> = q
        .query_map([], |r| {
            Ok(Contact {
                id: r.get(0)?,
                first: text(r, 1),
                middle: text(r, 2),
                last: text(r, 3),
                prefix: text(r, 4),
                suffix: text(r, 5),
                nickname: text(r, 6),
                organization: text(r, 7),
                job: text(r, 8),
                note: text(r, 9),
                birthday: birthday(&text(r, 10)),
                ..Contact::default()
            })
        })
        .map_err(|e| e.to_string())?
        .flatten()
        .map(|c| (c.id, c))
        .collect();
    let labels: BTreeMap<i64, String> = book
        .prepare("SELECT ROWID, value FROM ABMultiValueLabel")
        .and_then(|mut q| {
            q.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
                .map(|rows| rows.flatten().collect())
        })
        .unwrap_or_default();
    let label_of = |id: Option<i64>| {
        id.and_then(|i| labels.get(&i))
            .map_or(String::new(), |l| label(l))
    };
    // Address parts sit in ABMultiValueEntry, keyed by ABMultiValueEntryKey.
    let entry_keys: BTreeMap<i64, String> = book
        .prepare("SELECT ROWID, value FROM ABMultiValueEntryKey")
        .and_then(|mut q| {
            q.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
                .map(|rows| rows.flatten().collect())
        })
        .unwrap_or_default();
    let mut address_parts: BTreeMap<i64, [String; 5]> = BTreeMap::new();
    if let Ok(mut q) = book.prepare("SELECT parent_id, key, value FROM ABMultiValueEntry") {
        let found = q.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, Option<String>>(2)?.unwrap_or_default(),
            ))
        });
        for (parent, key, value) in found.into_iter().flatten().flatten() {
            let at = match entry_keys.get(&key).map(String::as_str) {
                Some("Street") => 0,
                Some("City") => 1,
                Some("State") => 2,
                Some("ZIP") => 3,
                Some("Country") => 4,
                _ => continue,
            };
            if let Some(slot) = address_parts.entry(parent).or_default().get_mut(at) {
                *slot = value;
            }
        }
    }
    let mut q = book
        .prepare("SELECT UID, record_id, property, label, value FROM ABMultiValue ORDER BY UID")
        .map_err(|e| e.to_string())?;
    let values = q
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, Option<i64>>(3)?,
                r.get::<_, Option<String>>(4)?.unwrap_or_default(),
            ))
        })
        .map_err(|e| e.to_string())?;
    for (uid, record, property, label_id, value) in values.flatten() {
        let Some(person) = people.get_mut(&record) else {
            continue;
        };
        let name = label_of(label_id);
        match property {
            PHONE if !value.trim().is_empty() => person.phones.push((name, value)),
            EMAIL if !value.trim().is_empty() => person.emails.push((name, value)),
            URL if !value.trim().is_empty() => person.urls.push((name, value)),
            ADDRESS => {
                if let Some(parts) = address_parts.remove(&uid) {
                    person.addresses.push((name, parts));
                }
            }
            _ => {}
        }
    }
    if let Some(images) = images {
        for table in ["ABThumbnailImage", "ABFullSizeImage"] {
            let sql = format!("SELECT record_id, data FROM {table}");
            let Ok(mut q) = images.prepare(&sql) else {
                continue;
            };
            let found = q.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Vec<u8>>(1)?)));
            for (record, data) in found.into_iter().flatten().flatten() {
                if let Some(person) = people.get_mut(&record)
                    && !data.is_empty()
                {
                    person.photo = Some(data);
                }
            }
        }
    }
    Ok(people.into_values().collect())
}

/// The contacts as `contacts.txt` rows: one per phone number and email, as the Read page reads
/// them, and a name row for each contact.
pub(crate) fn rows_text(contacts: &[Contact]) -> String {
    let mut items = Vec::new();
    for c in contacts {
        let id = c.id.to_string();
        let name = c.display_name();
        items.push(vec![
            id.clone(),
            "vnd.android.cursor.item/name".into(),
            name.clone(),
            name.clone(),
        ]);
        for (_, number) in &c.phones {
            items.push(vec![
                id.clone(),
                "vnd.android.cursor.item/phone_v2".into(),
                name.clone(),
                number.clone(),
            ]);
        }
        for (_, email) in &c.emails {
            items.push(vec![
                id.clone(),
                "vnd.android.cursor.item/email_v2".into(),
                name.clone(),
                email.clone(),
            ]);
        }
    }
    rows(&["contact_id", "mimetype", "display_name", "data1"], &items)
}

/// A label as a vCard TYPE.
fn vcard_type(label: &str) -> String {
    match label.to_ascii_lowercase().as_str() {
        "mobile" | "iphone" => "CELL".into(),
        "home" => "HOME".into(),
        "work" => "WORK".into(),
        "main" => "MAIN".into(),
        "homefax" | "workfax" | "otherfax" => "FAX".into(),
        "pager" => "PAGER".into(),
        _ => "OTHER".into(),
    }
}

/// Base64, for photos in the vCard.
fn base64(bytes: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3).saturating_mul(4));
    for chunk in bytes.chunks(3) {
        let b = [
            chunk.first().copied().unwrap_or(0),
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = u32::from(b[0]) << 16 | u32::from(b[1]) << 8 | u32::from(b[2]);
        let take = chunk.len().saturating_add(1);
        for i in 0..4usize {
            if i < take {
                let six = (n >> (18 - 6 * i as u32)) & 63;
                out.push(char::from(ABC.get(six as usize).copied().unwrap_or(b'A')));
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// The contacts as one vCard 3.0 file, every detail kept.
pub(crate) fn vcard(contacts: &[Contact]) -> String {
    let mut out = String::new();
    for c in contacts {
        out.push_str("BEGIN:VCARD\r\nVERSION:3.0\r\n");
        let _ = write!(
            out,
            "N:{};{};{};{};{}\r\n",
            vcard_text(&c.last),
            vcard_text(&c.first),
            vcard_text(&c.middle),
            vcard_text(&c.prefix),
            vcard_text(&c.suffix)
        );
        let _ = write!(out, "FN:{}\r\n", vcard_text(&c.display_name()));
        let mut line = |key: &str, value: &str| {
            if !value.trim().is_empty() {
                let _ = write!(out, "{key}:{}\r\n", vcard_text(value));
            }
        };
        line("NICKNAME", &c.nickname);
        line("ORG", &c.organization);
        line("TITLE", &c.job);
        line("NOTE", &c.note);
        line("BDAY", &c.birthday);
        for (l, number) in &c.phones {
            let _ = write!(out, "TEL;TYPE={}:{}\r\n", vcard_type(l), vcard_text(number));
        }
        for (l, email) in &c.emails {
            let _ = write!(
                out,
                "EMAIL;TYPE={}:{}\r\n",
                vcard_type(l),
                vcard_text(email)
            );
        }
        for (l, url) in &c.urls {
            let _ = write!(out, "URL;TYPE={}:{}\r\n", vcard_type(l), vcard_text(url));
        }
        for (l, [street, city, region, code, country]) in &c.addresses {
            let _ = write!(
                out,
                "ADR;TYPE={}:;;{};{};{};{};{}\r\n",
                vcard_type(l),
                vcard_text(street),
                vcard_text(city),
                vcard_text(region),
                vcard_text(code),
                vcard_text(country)
            );
        }
        if let Some(photo) = &c.photo {
            let _ = write!(out, "PHOTO;ENCODING=b;TYPE=JPEG:{}\r\n", base64(photo));
        }
        out.push_str("END:VCARD\r\n");
    }
    out
}

#[cfg(test)]
pub(crate) mod make {
    /// An address book with the tables iOS 16 to 18 use, and two contacts.
    pub(crate) const BOOK_SQL: &str = "
        CREATE TABLE ABPerson (ROWID INTEGER PRIMARY KEY, First TEXT, Last TEXT, Middle TEXT,
            Prefix TEXT, Suffix TEXT, Nickname TEXT, Organization TEXT, JobTitle TEXT, Note TEXT,
            Birthday TEXT);
        CREATE TABLE ABMultiValue (UID INTEGER PRIMARY KEY, record_id INTEGER, property INTEGER,
            identifier INTEGER, label INTEGER, value TEXT);
        CREATE TABLE ABMultiValueLabel (value TEXT);
        CREATE TABLE ABMultiValueEntry (parent_id INTEGER, key INTEGER, value TEXT);
        CREATE TABLE ABMultiValueEntryKey (value TEXT);
        INSERT INTO ABMultiValueLabel (ROWID, value) VALUES (1, '_$!<Mobile>!$_'), (2, 'Gym');
        INSERT INTO ABMultiValueEntryKey (ROWID, value) VALUES (1, 'Street'), (2, 'City');
        INSERT INTO ABPerson (ROWID, First, Last, Organization, Birthday)
            VALUES (1, 'Ravi', 'Kumar', 'Acme', '-284083200'), (2, NULL, NULL, 'Plumber Co', NULL);
        INSERT INTO ABMultiValue VALUES (10, 1, 3, 0, 1, '+91 98765 43210');
        INSERT INTO ABMultiValue VALUES (11, 1, 4, 0, 2, 'ravi@example.com');
        INSERT INTO ABMultiValue VALUES (12, 1, 5, 0, NULL, NULL);
        INSERT INTO ABMultiValue VALUES (13, 2, 3, 0, NULL, '044 1234 5678');
        INSERT INTO ABMultiValueEntry VALUES (12, 1, '1 Main St'), (12, 2, 'Chennai');
    ";
}

#[cfg(test)]
mod tests {
    use super::make::BOOK_SQL;
    use super::*;

    fn book() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(BOOK_SQL).unwrap();
        db
    }

    #[test]
    fn reads_every_detail() {
        let contacts = read(&book(), None).unwrap();

        let ravi = &contacts[0];
        assert_eq!(ravi.display_name(), "Ravi Kumar");
        assert_eq!(
            ravi.phones,
            [("Mobile".to_string(), "+91 98765 43210".to_string())]
        );
        assert_eq!(
            ravi.emails,
            [("Gym".to_string(), "ravi@example.com".to_string())]
        );
        assert_eq!(ravi.addresses[0].1[0], "1 Main St");
        assert_eq!(ravi.addresses[0].1[1], "Chennai");
        assert_eq!(ravi.birthday, "1992-01-01");
        assert_eq!(contacts[1].display_name(), "Plumber Co");
    }

    #[test]
    fn rows_give_the_read_page_its_people() {
        let text = rows_text(&read(&book(), None).unwrap());

        let people = crate::export::people(&text);

        assert_eq!(people.len(), 2);
        assert_eq!(people[0].0, "Ravi Kumar");
        assert!(
            people[0]
                .1
                .contains(&("EMAIL", "ravi@example.com".to_string()))
        );
    }

    #[test]
    fn the_vcard_keeps_names_numbers_and_photos() {
        let mut contacts = read(&book(), None).unwrap();
        contacts[0].photo = Some(b"abcd".to_vec());

        let card = vcard(&contacts);

        assert!(card.contains("N:Kumar;Ravi;;;\r\n"), "{card}");
        assert!(card.contains("TEL;TYPE=CELL:+91 98765 43210\r\n"));
        assert!(card.contains("ADR;TYPE=OTHER:;;1 Main St;Chennai;;;\r\n"));
        assert!(card.contains("PHOTO;ENCODING=b;TYPE=JPEG:YWJjZA==\r\n"));
        assert_eq!(card.matches("BEGIN:VCARD").count(), 2);
    }

    #[test]
    fn photos_come_from_the_image_book() {
        let images = Connection::open_in_memory().unwrap();
        images
            .execute_batch(
                "CREATE TABLE ABThumbnailImage (record_id INTEGER, format INTEGER, data BLOB);
                 INSERT INTO ABThumbnailImage VALUES (1, 0, x'FFD8FF');",
            )
            .unwrap();

        let contacts = read(&book(), Some(&images)).unwrap();

        assert_eq!(contacts[0].photo.as_deref(), Some(&[0xFF, 0xD8, 0xFF][..]));
    }

    #[test]
    fn base64_matches_the_standard() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
    }

    #[test]
    fn a_book_without_its_tables_is_an_error() {
        let db = Connection::open_in_memory().unwrap();

        assert!(read(&db, None).is_err());
    }
}
