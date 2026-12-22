//! Contact files (.vcf) of any app: vCard 2.1, 3.0 and 4.0.

use super::Gathered;
use super::base64::decoded;
use serde_json::{Map, Value};
use std::collections::HashMap;

const MIME: &str = "vnd.android.cursor.item/";

/// The longest side of a contact's photo, in pixels: what a phone shows, and small enough to
/// come back to one with the contact.
const PHOTO: u32 = 256;

/// One property of a card: `item1.TEL;TYPE=CELL:+1 555`.
#[derive(Default)]
pub(super) struct Line {
    group: String,
    name: String,
    /// Every parameter in upper case, `TYPE=` left out: "CELL", "ENCODING=B".
    about: Vec<String>,
    value: String,
    /// What the user called it, for a line read from a table; a card says it on a line of its own.
    label: String,
}

impl Line {
    fn of(text: &str) -> Option<Line> {
        let (head, value) = text.split_once(':')?;
        let mut parts = head.split(';');
        let name = parts.next()?.trim().to_uppercase();
        let (group, name) = match name.rsplit_once('.') {
            Some((group, name)) => (group.to_string(), name.to_string()),
            None => (String::new(), name),
        };
        let about = parts
            .flat_map(|p| {
                let p = p.trim().to_uppercase();
                match p.strip_prefix("TYPE=") {
                    Some(types) => types
                        .trim_matches('"')
                        .split(',')
                        .map(str::to_string)
                        .collect(),
                    None => vec![p],
                }
            })
            .collect();
        Some(Line {
            group,
            name,
            about,
            value: value.to_string(),
            label: String::new(),
        })
    }

    /// A line with these types ("WORK FAX" is both), its value already written as a card's.
    pub(super) fn made(name: &str, types: &str, value: String) -> Line {
        Line {
            group: String::new(),
            name: name.into(),
            about: types.split_whitespace().map(str::to_string).collect(),
            value,
            label: String::new(),
        }
    }

    /// The line with a type of the user's own, `label`; `n` tells it from the others.
    pub(super) fn called(self, label: &str, n: usize) -> Line {
        Line {
            group: format!("ITEM{n}"),
            label: label.into(),
            ..self
        }
    }

    pub(super) fn is_named(&self, name: &str) -> bool {
        self.name == name
    }

    fn is(&self, word: &str) -> bool {
        self.about.iter().any(|a| a == word)
    }

    fn quoted(&self) -> bool {
        self.is("QUOTED-PRINTABLE") || self.is("ENCODING=QUOTED-PRINTABLE")
    }

    /// The value's parts, split at each `;` that is not part of the text.
    fn parts(&self) -> Vec<String> {
        let mut parts = vec![String::new()];
        let mut chars = self.value.chars();
        while let Some(c) = chars.next() {
            let last = parts.last_mut();
            match (c, last) {
                ('\\', Some(last)) => match chars.next() {
                    Some('n' | 'N') => last.push('\n'),
                    Some(c) => last.push(c),
                    None => last.push('\\'),
                },
                (';', _) => parts.push(String::new()),
                (c, Some(last)) => last.push(c),
                _ => {}
            }
        }
        parts.iter().map(|p| p.trim().to_string()).collect()
    }

    /// The whole value as text.
    fn text(&self) -> String {
        self.parts().join(";")
    }
}

/// The bytes of quoted-printable text: "=C3=A9" is "é".
fn unquoted(text: &str) -> String {
    let mut out = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let Some((&b, more)) = rest.split_first() {
        rest = more;
        let hex = (b == b'=')
            .then(|| more.split_at_checked(2))
            .flatten()
            .and_then(|(two, after)| {
                let byte = u8::from_str_radix(std::str::from_utf8(two).ok()?, 16).ok()?;
                Some((byte, after))
            });
        match hex {
            Some((byte, after)) => {
                out.push(byte);
                rest = after;
            }
            None => out.push(b),
        }
    }
    text_of(&out)
}

/// Bytes as text: UTF-8, or else the letters old phones wrote, one byte each.
pub(super) fn text_of(bytes: &[u8]) -> String {
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_string(),
        Err(_) => bytes.iter().map(|&b| char::from(b)).collect(),
    }
}

/// The lines of `text` with the ones folded over several put together.
pub(super) fn unfolded(text: &str) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for raw in text.lines() {
        let soft = |l: &String| {
            // vCard 2.1 carries a quoted-printable value on with "=" at the line's end.
            let head = l.split(':').next().unwrap_or_default().to_uppercase();
            l.ends_with('=') && head.contains("QUOTED-PRINTABLE")
        };
        match (raw.strip_prefix([' ', '\t']), lines.last_mut()) {
            (_, Some(last)) if soft(last) => {
                last.pop();
                last.push_str(raw);
            }
            (Some(more), Some(last)) => last.push_str(more),
            _ => lines.push(raw.to_string()),
        }
    }
    lines
}

/// Reads every card of `text` into `gathered`, one time each: Google Takeout writes a contact
/// into the file of each of its groups. Returns how many cards there were.
pub(super) fn read(text: &str, gathered: &mut Gathered) -> usize {
    let mut cards: usize = 0;
    let mut card: Option<Vec<Line>> = None;
    for line in unfolded(text) {
        match line.trim().to_uppercase().as_str() {
            "BEGIN:VCARD" => card = Some(Vec::new()),
            "END:VCARD" => {
                if let Some(lines) = card.take() {
                    cards = cards.saturating_add(1);
                    add(&lines, gathered);
                }
            }
            _ => {
                if let (Some(card), Some(mut line)) = (&mut card, Line::of(&line)) {
                    if line.quoted() {
                        line.value = unquoted(&line.value);
                    }
                    card.push(line);
                }
            }
        }
    }
    cards
}

/// What a number, address or date is for, as Android numbers it.
fn kind_of(line: &Line, kinds: &[(&str, &str)], other: &str) -> String {
    let fax = line.is("FAX") && line.name == "TEL";
    let found = kinds.iter().find(|(word, _)| line.is(word));
    match (fax, found) {
        (true, Some(("WORK", _))) => "4".into(),
        (true, _) => "5".into(),
        (_, Some((_, kind))) => kind.to_string(),
        (_, None) => other.into(),
    }
}

/// Adds one card's details, as the phone's own lists hold them: a row for each.
pub(super) fn add(card: &[Line], gathered: &mut Gathered) {
    // "item1.X-ABLabel:Boat" is what the user called item1's number.
    let labels: HashMap<&str, String> = card
        .iter()
        .filter(|l| l.name == "X-ABLABEL")
        .map(|l| {
            let text = l.text();
            let plain = text
                .strip_prefix("_$!<")
                .and_then(|t| t.strip_suffix(">!$_"));
            (l.group.as_str(), plain.unwrap_or(&text).to_string())
        })
        .collect();
    let find = |name: &str| card.iter().find(|l| l.name == name);
    let mut rows: Vec<Map<String, Value>> = Vec::new();
    let mut row = |kind: &str, fields: &[(&str, &str)]| {
        let mut row = Map::new();
        row.insert("mimetype".into(), format!("{MIME}{kind}").into());
        for (key, value) in fields.iter().filter(|(_, v)| !v.is_empty()) {
            row.insert(key.to_string(), value.to_string().into());
        }
        // A type alone says nothing.
        if row.keys().any(|k| k != "mimetype" && k != "data2") {
            rows.push(row);
        }
    };
    let names = find("N").map(Line::parts).unwrap_or_default();
    let part = |i: usize| names.get(i).map_or("", String::as_str);
    let written = find("FN").map(Line::text).unwrap_or_default();
    let joined = [part(3), part(1), part(2), part(0), part(4)]
        .into_iter()
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let called = |name: &str| find(name).map(Line::text).filter(|t| !t.is_empty());
    let display = [written, joined]
        .into_iter()
        .find(|n| !n.is_empty())
        .or_else(|| find("ORG").and_then(|l| l.parts().into_iter().next()))
        .or_else(|| called("NICKNAME"))
        .or_else(|| called("EMAIL"))
        .or_else(|| called("TEL"))
        .unwrap_or_default();
    if find("N").is_some() || find("FN").is_some() {
        row(
            "name",
            &[
                ("data1", &display),
                ("data2", part(1)),
                ("data3", part(0)),
                ("data4", part(3)),
                ("data5", part(2)),
                ("data6", part(4)),
            ],
        );
    }
    for line in card {
        let text = line.text();
        let label = match line.label.as_str() {
            "" => labels.get(line.group.as_str()).map_or("", String::as_str),
            own => own,
        };
        // A name of the user's own is type 0 with the name beside it.
        let typed = |kinds: &[(&str, &str)], other: &str| match (label, line.group.is_empty()) {
            ("", _) | (_, true) => kind_of(line, kinds, other),
            _ => "0".into(),
        };
        match line.name.as_str() {
            "TEL" => {
                let number = text.strip_prefix("tel:").unwrap_or(&text);
                let kind = typed(
                    &[
                        ("CELL", "2"),
                        ("WORK", "3"),
                        ("HOME", "1"),
                        ("PAGER", "6"),
                        ("MAIN", "12"),
                    ],
                    "7",
                );
                row(
                    "phone_v2",
                    &[("data1", number), ("data2", &kind), ("data3", label)],
                );
            }
            "EMAIL" => {
                let kind = typed(&[("HOME", "1"), ("WORK", "2")], "3");
                row(
                    "email_v2",
                    &[("data1", &text), ("data2", &kind), ("data3", label)],
                );
            }
            "ADR" => {
                let parts = line.parts();
                let at = |i: usize| parts.get(i).map_or("", String::as_str);
                let whole = [at(0), at(2), at(1), at(3), at(4), at(5), at(6)]
                    .into_iter()
                    .filter(|p| !p.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n");
                let kind = typed(&[("HOME", "1"), ("WORK", "2")], "3");
                if !whole.is_empty() {
                    row(
                        "postal-address_v2",
                        &[
                            ("data1", &whole),
                            ("data2", &kind),
                            ("data3", label),
                            ("data4", at(2)),
                            ("data5", at(0)),
                            ("data6", at(1)),
                            ("data7", at(3)),
                            ("data8", at(4)),
                            ("data9", at(5)),
                            ("data10", at(6)),
                        ],
                    );
                }
            }
            "ORG" => {
                let parts = line.parts();
                let at = |i: usize| parts.get(i).map_or("", String::as_str);
                let title = called("TITLE").unwrap_or_default();
                row(
                    "organization",
                    &[("data1", at(0)), ("data4", &title), ("data5", at(1))],
                );
            }
            "TITLE" if find("ORG").is_none() => row("organization", &[("data4", &text)]),
            "NOTE" => row("note", &[("data1", &text)]),
            "NICKNAME" => row("nickname", &[("data1", &text)]),
            "URL" => row("website", &[("data1", &text)]),
            "BDAY" => row("contact_event", &[("data1", &day(&text)), ("data2", "3")]),
            "ANNIVERSARY" | "X-ANNIVERSARY" => {
                row("contact_event", &[("data1", &day(&text)), ("data2", "1")]);
            }
            "CATEGORIES" => {
                // Google's own groups are on every account already.
                for group in text.split(',').map(str::trim) {
                    if !matches!(group, "" | "myContacts" | "starred") {
                        row("group_membership", &[("group_title", group)]);
                    }
                }
            }
            "PHOTO" => {
                if let Some(photo) = photo(line) {
                    row("photo", &[("data15_base64", &photo)]);
                }
            }
            _ => {}
        }
    }
    let same: Vec<String> = rows
        .iter()
        .map(|r| serde_json::to_string(r).unwrap_or_default())
        .collect();
    let mut key = vec!["card", display.as_str()];
    key.extend(same.iter().map(String::as_str));
    if rows.is_empty() || !gathered.first_time(&key) {
        return;
    }
    let id = gathered.next_id();
    gathered.people = gathered.people.saturating_add(1);
    for mut row in rows {
        row.insert("contact_id".into(), id.clone().into());
        row.insert("display_name".into(), display.clone().into());
        gathered.contacts.push(Value::Object(row));
    }
}

/// A birthday as a phone keeps it: "19900512" and "1990-05-12T00:00:00Z" are "1990-05-12", and
/// "--0512", one without a year, is "--05-12".
fn day(text: &str) -> String {
    let text = text.split('T').next().unwrap_or_default().trim();
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    let dashed = |md: &str| Some(format!("{}-{}", md.get(..2)?, md.get(2..)?));
    if let Some(md) = text.strip_prefix("--")
        && md.len() == 4
        && digits(md)
        && let Some(md) = dashed(md)
    {
        return format!("--{md}");
    }
    if text.len() == 8
        && digits(text)
        && let Some((y, md)) = text.split_at_checked(4)
        && let Some(md) = dashed(md)
    {
        return format!("{y}-{md}");
    }
    text.to_string()
}

/// The photo inside a card, small, as Base64; None for one that is a web address, which is
/// never opened, or does not read as a picture.
fn photo(line: &Line) -> Option<String> {
    let text = match line.value.split_once("base64,") {
        // vCard 4: "data:image/jpeg;base64,...".
        Some((_, data)) => data,
        None => line.value.as_str(),
    };
    small_photo(&decoded(text).filter(|b| b.len() > 16)?, PHOTO)
}

/// The picture `bytes` as a small JPEG, at most `side` pixels each way, in Base64; None when it
/// does not read as a picture, or is one too big to open.
pub(crate) fn small_photo(bytes: &[u8], side: u32) -> Option<String> {
    let reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    if reader
        .into_dimensions()
        .ok()
        .is_none_or(|(w, h)| u64::from(w).saturating_mul(u64::from(h)) > 50_000_000)
    {
        return None;
    }
    let picture = image::load_from_memory(bytes).ok()?;
    let small = picture.thumbnail(side, side).into_rgb8();
    let mut jpg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpg, 85)
        .encode_image(&small)
        .ok()?;
    Some(crate::cloud::base64(&jpg))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(card: &str) -> Vec<Value> {
        let mut gathered = Gathered::default();
        read(card, &mut gathered);
        gathered.contacts
    }

    fn row<'a>(rows: &'a [Value], kind: &str) -> &'a Value {
        let kind = format!("{MIME}{kind}");
        rows.iter()
            .find(|r| r["mimetype"] == kind.as_str())
            .unwrap_or_else(|| panic!("no {kind} in {rows:?}"))
    }

    #[test]
    fn a_google_card_keeps_every_detail() {
        let rows = rows(
            "BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Ann Lee\r\nN:Lee;Ann;;Dr.;\r\n\
             TEL;TYPE=CELL:+1 555 0100\r\nitem1.TEL:+1 555 0199\r\nitem1.X-ABLabel:Boat\r\n\
             EMAIL;TYPE=INTERNET;TYPE=WORK:ann@x.com\r\n\
             ADR;TYPE=HOME:;;1 High St;Town;;12345;UK\r\nORG:Acme\\, Inc.;Labs\r\nTITLE:Boss\r\n\
             BDAY:19900512\r\nNOTE:line one\\nline two\\; still\r\n\
             CATEGORIES:myContacts,Friends\r\nEND:VCARD\r\n",
        );
        assert_eq!(row(&rows, "name")["data4"], "Dr.");
        assert_eq!(row(&rows, "phone_v2")["data2"], "2");
        let boat = rows.iter().find(|r| r["data3"] == "Boat").unwrap();
        assert_eq!(
            (&boat["data1"], &boat["data2"]),
            (&"+1 555 0199".into(), &"0".into())
        );
        assert_eq!(row(&rows, "email_v2")["data2"], "2");
        assert_eq!(row(&rows, "postal-address_v2")["data7"], "Town");
        let work = row(&rows, "organization");
        assert_eq!(
            (&work["data1"], &work["data4"]),
            (&"Acme, Inc.".into(), &"Boss".into())
        );
        assert_eq!(row(&rows, "contact_event")["data1"], "1990-05-12");
        assert_eq!(row(&rows, "note")["data1"], "line one\nline two; still");
        assert_eq!(row(&rows, "group_membership")["group_title"], "Friends");
        assert!(
            rows.iter()
                .all(|r| r["contact_id"] == rows[0]["contact_id"])
        );
        assert!(rows.iter().all(|r| r["display_name"] == "Ann Lee"));
    }

    #[test]
    fn an_old_phones_card_is_read_in_its_own_letters() {
        let rows = rows(
            "BEGIN:VCARD\nVERSION:2.1\nN;CHARSET=UTF-8;ENCODING=QUOTED-PRINTABLE:M=C3=BCller;J=C3=\n=B6rg;;;\nTEL;HOME;FAX:123\nEND:VCARD\n",
        );
        assert_eq!(row(&rows, "name")["data1"], "Jörg Müller");
        assert_eq!(row(&rows, "phone_v2")["data2"], "5");
        assert_eq!(text_of(b"J\xf6rg"), "Jörg");
    }

    #[test]
    fn a_contact_in_two_files_is_one() {
        let card = "BEGIN:VCARD\nFN:Ann\nTEL:123\nEND:VCARD\n";
        let mut gathered = Gathered::default();
        assert_eq!(read(card, &mut gathered), 1);
        assert_eq!(read(card, &mut gathered), 1);
        assert_eq!(gathered.people, 1);
        // Another person of the same name stays.
        read("BEGIN:VCARD\nFN:Ann\nTEL:456\nEND:VCARD\n", &mut gathered);
        assert_eq!(gathered.people, 2);
    }

    #[test]
    fn a_photo_comes_small_and_one_on_the_web_is_not_fetched() {
        let mut png = Vec::new();
        image::RgbImage::new(900, 600)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let text = crate::cloud::base64(&png);
        let rows = rows(&format!(
            "BEGIN:VCARD\nFN:Ann\nPHOTO;ENCODING=B;TYPE=PNG:{text}\nEND:VCARD\n"
        ));
        let photo = row(&rows, "photo")["data15_base64"].as_str().unwrap();
        let photo = image::load_from_memory(&decoded(photo).unwrap()).unwrap();
        assert_eq!((photo.width(), photo.height()), (256, 171));

        let line = Line::of("PHOTO;VALUE=URI:https://example.com/a.jpg").unwrap();
        assert!(super::photo(&line).is_none());
    }

    #[test]
    fn birthdays_are_kept_as_a_phone_writes_them() {
        for (from, to) in [
            ("19900512", "1990-05-12"),
            ("1990-05-12T00:00:00Z", "1990-05-12"),
            ("--0512", "--05-12"),
            ("--05-12", "--05-12"),
            ("in May", "in May"),
        ] {
            assert_eq!(day(from), to, "{from}");
        }
    }
}
