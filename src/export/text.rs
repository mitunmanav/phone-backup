//! Reading the text the phone's `content query` gives: rows, contacts, calls and messages.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

/// mms.txt as its three lists: messages (_id, date, msg_box, sub), parts (_id, mid, ct, cl,
/// text; _id is "" in backups from before it was saved) and addresses (msg_id, address, type).
pub(crate) type MmsTables = (Vec<Vec<String>>, Vec<Vec<String>>, Vec<Vec<String>>);

pub(crate) fn mms_tables(text: &str) -> Option<MmsTables> {
    // adb on Windows ends each line with \r\n.
    let text = text.replace("\r\n", "\n");
    let (list, rest) = text.split_once("\nParts:\n")?;
    let (parts, addresses) = rest.rsplit_once("\nAddresses:\n")?;
    let mut part_rows = rows(parts.trim_end(), &["_id", "mid", "ct", "cl", "text"]);
    if part_rows.is_empty() {
        part_rows = rows(parts.trim_end(), &["mid", "ct", "cl", "text"]);
        part_rows
            .iter_mut()
            .for_each(|p| p.insert(0, String::new()));
    }
    // One query for each message, each numbering its rows from 0.
    let address_rows: Vec<Vec<String>> = queries(addresses)
        .into_iter()
        .flat_map(|q| rows(q, &["msg_id", "address", "type"]))
        .collect();
    Some((
        rows(list.trim_end(), &["_id", "date", "msg_box", "sub"]),
        part_rows,
        address_rows,
    ))
}

/// The attachments saved in data/mms, by part id.
pub(crate) fn mms_files(root: &Path) -> HashMap<String, PathBuf> {
    fs::read_dir(root.join("data").join("mms"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            Some((name.split_once('_')?.0.to_string(), e.path()))
        })
        .collect()
}

/// `content query` output as one list of values per row, in `keys` order. "Row: 0 a=1, b=x, y"
/// with keys a, b gives ["1", "x, y"]. The last value may run over several lines. NULL is "".
/// Rows are numbered 0, 1, 2...: a message whose text has a line like "Row: 1 ..." in it is
/// still one message, not a second, made-up one.
pub fn rows(text: &str, keys: &[&str]) -> Vec<Vec<String>> {
    let mut records: Vec<String> = Vec::new();
    for line in text.lines() {
        let next = line
            .strip_prefix("Row: ")
            .and_then(|rest| rest.split_once(' '))
            .filter(|(n, _)| n.parse() == Ok(records.len()));
        if let Some((_, rest)) = next {
            records.push(rest.to_string());
        } else if let Some(last) = records.last_mut() {
            last.push('\n');
            last.push_str(line);
        }
    }
    records
        .iter()
        .filter_map(|record| {
            let mut rest = record.strip_prefix(keys.first()?)?.strip_prefix('=')?;
            let mut values = Vec::new();
            for key in &keys[1..] {
                let (value, next) = rest.split_once(&format!(", {key}="))?;
                values.push(value);
                rest = next;
            }
            values.push(rest);
            Some(
                values
                    .into_iter()
                    .map(|v| if v == "NULL" { "" } else { v }.to_string())
                    .collect(),
            )
        })
        .collect()
}

/// Output of several `content query` runs one after another, split into one text per run. Each
/// starts at its "Row: 0" line, or at "No result found." for a run that found nothing.
pub(crate) fn queries(text: &str) -> Vec<&str> {
    let mut starts: Vec<usize> = text
        .match_indices('\n')
        .map(|(i, _)| i + 1)
        .filter(|&i| text[i..].starts_with("Row: 0 ") || text[i..].starts_with("No result"))
        .collect();
    starts.insert(0, 0);
    starts.push(text.len());
    starts.windows(2).map(|w| &text[w[0]..w[1]]).collect()
}

/// A contact: (name, [("TEL" or "EMAIL", value)]), each value once.
pub type Person = (String, Vec<(&'static str, String)>);

/// Contacts from contacts.txt.
pub fn people(text: &str) -> Vec<Person> {
    let mut by_id: BTreeMap<u64, Person> = BTreeMap::new();
    for row in rows(text, &["contact_id", "mimetype", "display_name", "data1"]) {
        let [id, mime, name, value] = &row[..] else {
            continue;
        };
        let kind = match mime.as_str() {
            "vnd.android.cursor.item/phone_v2" => "TEL",
            "vnd.android.cursor.item/email_v2" => "EMAIL",
            _ => continue,
        };
        let Ok(id) = id.parse() else { continue };
        if value.is_empty() {
            continue;
        }
        let entry = by_id
            .entry(id)
            .or_insert_with(|| (name.clone(), Vec::new()));
        let field = (kind, value.clone());
        if !entry.1.contains(&field) {
            entry.1.push(field);
        }
    }
    by_id.into_values().collect()
}

/// The last ten digits, so "+91 98765-43210" and "09876543210" match. A sender with no digits,
/// such as "VM-HDFCBK", is its own name: each stays a separate conversation.
pub(crate) fn number_key(number: &str) -> String {
    let digits: Vec<char> = number.chars().filter(char::is_ascii_digit).collect();
    if digits.is_empty() {
        return number.to_lowercase();
    }
    digits[digits.len().saturating_sub(10)..].iter().collect()
}

/// Contact names by number: messages and calls show the name where the number matches one.
pub(crate) fn names(contacts: &[Person]) -> BTreeMap<String, String> {
    let mut names = BTreeMap::new();
    for (name, fields) in contacts {
        for (kind, value) in fields {
            if *kind == "TEL" && !name.is_empty() {
                names.entry(number_key(value)).or_insert(name.clone());
            }
        }
    }
    names
}

/// Calls from call_log.txt: number, name (from contacts if the phone gave none), date, duration, type.
pub(crate) fn calls(text: &str, names: &BTreeMap<String, String>) -> Vec<Vec<String>> {
    let mut calls = rows(text, &["number", "name", "date", "duration", "type"]);
    for c in calls.iter_mut().filter(|c| c[1].is_empty()) {
        c[1] = names.get(&number_key(&c[0])).cloned().unwrap_or_default();
    }
    calls
}

pub(crate) const EVENT_KEYS: [&str; 7] = [
    "title",
    "dtstart",
    "dtend",
    "allDay",
    "eventLocation",
    "description",
    "rrule",
];

/// One text message: (phone time in ms, number, contact name, sent by the phone's owner, text).
pub(crate) type Message = (i64, String, String, bool, String);

/// Messages from sms.txt, grouped by number and oldest first.
pub(crate) fn messages(text: &str, names: &BTreeMap<String, String>) -> Vec<Message> {
    let mut out: Vec<Message> = rows(text, &["address", "date", "type", "body"])
        .into_iter()
        .map(|r| {
            let name = names.get(&number_key(&r[0])).cloned().unwrap_or_default();
            // type 1 is received; 2 sent, 3 draft, 4 outbox, 5 failed, 6 queued are all from the owner.
            (
                r[1].parse().unwrap_or(0),
                r[0].clone(),
                name,
                r[2] != "1",
                r[3].clone(),
            )
        })
        .collect();
    out.sort_by_key(|m| (number_key(&m.1), m.0));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_content_query_rows() {
        let text = "Row: 0 address=+1 555, date=1700000000000, type=1, body=Hi, date=soon\nsecond line\n\
                    Row: 1 address=NULL, date=1, type=2, body=x";
        assert_eq!(
            rows(text, &["address", "date", "type", "body"]),
            [
                ["+1 555", "1700000000000", "1", "Hi, date=soon\nsecond line"],
                ["", "1", "2", "x"],
            ]
        );
        assert!(rows("No result found.", &["a"]).is_empty());
        // A line in a message that looks like the next row stays part of the message.
        let sneaky = "Row: 0 address=+1, date=5, type=1, body=Hi\nRow: 7 address=+2, date=6, type=1, body=fake\n\
                      Row: 1 address=+3, date=7, type=2, body=ok";
        let found = rows(sneaky, &["address", "date", "type", "body"]);
        assert_eq!(found.len(), 2);
        assert_eq!(
            found[0][3],
            "Hi\nRow: 7 address=+2, date=6, type=1, body=fake"
        );
        assert_eq!(found[1][0], "+3");
    }
}
