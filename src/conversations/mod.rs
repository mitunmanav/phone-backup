//! Single conversations: a backup or a restore limited to the text and picture messages of the
//! conversations a person ticks. A conversation is one number or sender, matched by its last ten
//! digits, as the Read page groups them; a picture message to several people belongs to the one
//! person the Read page files it under (see [`filed_under`]). Nothing here talks to a phone.

// Rows come from a phone or a backup, which can hold anything: arithmetic that could overflow
// and indexing that could panic are refused here.
#![cfg_attr(
    not(test),
    warn(clippy::arithmetic_side_effects, clippy::indexing_slicing)
)]

use crate::export::time::{hold_zone, when_ms};
use crate::export::{
    filed_under, messages, mms_tables, names, number_key, people, picture_messages, read_data,
    records, who,
};
use crate::job::JobError;
use crate::library;
use crate::phone::helper::{json_list, text_rows};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

/// The keys of a text message, as sms.txt holds them.
const SMS_KEYS: [&str; 4] = ["address", "date", "type", "body"];
/// The keys of each list in mms.txt: the messages, their parts and their people.
const MMS_KEYS: [&str; 4] = ["_id", "date", "msg_box", "sub"];
const PART_KEYS: [&str; 5] = ["_id", "mid", "ct", "cl", "text"];
const OLD_PART_KEYS: [&str; 4] = ["mid", "ct", "cl", "text"];

/// One conversation a backup holds, for a list to tick.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Conversation {
    /// What a choice keeps: see [`key`].
    pub key: String,
    /// The contact's name and number, or the number or sender alone.
    pub who: String,
    /// Text and picture messages in it.
    pub messages: usize,
    /// When its newest message was, in milliseconds since 1970, and in words.
    pub newest: i64,
    pub when: String,
}

/// The key a choice of conversations keeps for `address`, a number or a sender's name: its last
/// ten digits, or the name in lower case.
pub fn key(address: &str) -> String {
    number_key(address)
}

/// The conversations in the latest copy of the backup at `root`, newest first.
pub fn in_backup(root: &Path) -> Result<Vec<Conversation>, JobError> {
    let read = |name: &str| -> Result<String, JobError> {
        let Some(path) = library::file_in(root, None, &format!("data/{name}")) else {
            return Ok(String::new());
        };
        Ok(read_data(root, &path)?.unwrap_or_default())
    };
    let names = names(&people(&read("contacts.txt")?));
    let mut by_key: BTreeMap<String, Conversation> = BTreeMap::new();
    let all = messages(&read("sms.txt")?, &names).into_iter().chain(
        picture_messages(root, None, &read("mms.txt")?, &names)
            .into_iter()
            .map(|(m, _)| m),
    );
    for (ms, number, name, ..) in all {
        let who = who(&number, &name);
        let entry = by_key.entry(key(&number)).or_insert_with(|| Conversation {
            key: key(&number),
            who: String::new(),
            messages: 0,
            newest: i64::MIN,
            when: String::new(),
        });
        entry.messages = entry.messages.saturating_add(1);
        if ms >= entry.newest {
            entry.newest = ms;
            entry.who = if who.is_empty() {
                "Unknown number".into()
            } else {
                who
            };
        }
    }
    let mut list: Vec<Conversation> = by_key.into_values().collect();
    list.sort_by_key(|c| std::cmp::Reverse(c.newest));
    let _zone = hold_zone();
    for c in &mut list {
        c.when = when_ms(c.newest);
    }
    Ok(list)
}

/// What is left of a list of messages once only the chosen conversations are kept.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Kept {
    /// The list as the backup saves it.
    pub text: String,
    /// The helper's fuller copy, when there was one.
    pub json: Option<String>,
    /// Messages kept, of how many.
    pub kept: usize,
    pub of: usize,
}

/// sms.txt and its helper copy `json` with only the messages of the `chosen` conversations.
/// The text is made from the same rows as the JSON, so a restore takes the two as one copy.
pub(crate) fn keep_sms(text: &str, json: Option<&str>, chosen: &BTreeSet<String>) -> Kept {
    let items: Vec<Value> = match json.and_then(|j| serde_json::from_str(j).ok()) {
        Some(items) => items,
        None => records(text, &SMS_KEYS)
            .into_iter()
            .map(|row| {
                let fields = SMS_KEYS.iter().zip(row).filter(|(_, v)| !v.is_empty());
                Value::Object(fields.map(|(k, v)| (k.to_string(), v.into())).collect())
            })
            .collect(),
    };
    let of = items.len();
    let kept: Vec<Value> = items
        .into_iter()
        .filter(|item| wanted("sms", item, chosen))
        .collect();
    Kept {
        text: text_rows(&kept, &SMS_KEYS),
        json: json.map(|_| json_list(&kept)),
        kept: kept.len(),
        of,
    }
}

/// mms.txt with only the picture messages of the `chosen` conversations, their parts and their
/// people, in the form `content query` prints them. A list that cannot be read is kept whole.
pub(crate) fn keep_mms(text: &str, chosen: &BTreeSet<String>) -> Kept {
    let Some((list, parts, people)) = mms_tables(text) else {
        return Kept {
            text: text.to_string(),
            json: None,
            kept: 0,
            of: 0,
        };
    };
    // Each message's people at once, not a scan of every row per message.
    let mut by_message: HashMap<&str, Vec<&[String; 3]>> = HashMap::new();
    for p in &people {
        by_message.entry(p[0].as_str()).or_default().push(p);
    }
    let people_of = |id: &str| by_message.get(id).cloned().unwrap_or_default();
    let kept: Vec<&[String; 4]> = list
        .iter()
        .filter(|m| {
            let pairs: Vec<(&str, &str)> = people_of(&m[0])
                .iter()
                .map(|p| (p[1].as_str(), p[2].as_str()))
                .collect();
            chosen.contains(&key(filed_under(m[2] == "1", &pairs)))
        })
        .collect();
    let ids: BTreeSet<&str> = kept.iter().map(|m| m[0].as_str()).collect();
    let parts: Vec<&[String; 5]> = parts
        .iter()
        .filter(|p| ids.contains(p[1].as_str()))
        .collect();
    let people: Vec<&[String; 3]> = kept.iter().flat_map(|m| people_of(&m[0])).collect();
    let out = mms_text(&kept, &parts, &people);
    Kept {
        text: out,
        json: None,
        kept: kept.len(),
        of: list.len(),
    }
}

/// mms.txt with these messages, their parts and their people, in the form `content query` prints
/// them.
pub(crate) fn mms_text(
    list: &[&[String; 4]],
    parts: &[&[String; 5]],
    people: &[&[String; 3]],
) -> String {
    let mut out = rows_text(list.iter().map(|m| &m[..]), &MMS_KEYS);
    out.push_str("\nParts:\n");
    // Backups from before part ids were saved list parts without them.
    if parts.iter().any(|p| p[0].is_empty()) {
        out += &rows_text(
            parts.iter().map(|p| p.get(1..).unwrap_or_default()),
            &OLD_PART_KEYS,
        );
    } else {
        out += &rows_text(parts.iter().map(|p| &p[..]), &PART_KEYS);
    }
    out.push_str("\nAddresses:\n");
    let mut of: HashMap<&str, Vec<&[String; 3]>> = HashMap::new();
    for person in people {
        of.entry(person[0].as_str()).or_default().push(person);
    }
    for m in list {
        let rows = of.get(m[0].as_str()).map_or(&[][..], Vec::as_slice);
        out += &rows_text(rows.iter().map(|p| &p[..]), &["msg_id", "address", "type"]);
    }
    out
}

/// Rows as `content query` prints them, numbered from 0, an empty value as NULL; "No result
/// found." for none.
fn rows_text<'a>(rows: impl Iterator<Item = &'a [String]>, keys: &[&str]) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    for (n, row) in rows.enumerate() {
        // Writing to a String cannot fail.
        let _ = write!(out, "Row: {n} ");
        for (i, (k, v)) in keys.iter().zip(row).enumerate() {
            let v = if v.is_empty() { "NULL" } else { v.as_str() };
            let _ = write!(out, "{}{k}={v}", if i > 0 { ", " } else { "" });
        }
        out.push('\n');
    }
    if out.is_empty() {
        out.push_str("No result found.\n");
    }
    out
}

/// True when the saved message `item` of helper kind `kind` ("sms" or "mms", in the shape a
/// restore adds it) is in one of the `chosen` conversations. Any other kind always is.
pub(crate) fn wanted(kind: &str, item: &Value, chosen: &BTreeSet<String>) -> bool {
    let text = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    match kind {
        "sms" => chosen.contains(&key(&text(item, "address"))),
        "mms" => {
            let people: Vec<(String, String)> = item
                .get("addresses")
                .and_then(Value::as_array)
                .map_or(&[][..], Vec::as_slice)
                .iter()
                .map(|p| (text(p, "address"), text(p, "type")))
                .collect();
            let pairs: Vec<(&str, &str)> = people
                .iter()
                .map(|(a, t)| (a.as_str(), t.as_str()))
                .collect();
            chosen.contains(&key(filed_under(text(item, "msg_box") == "1", &pairs)))
        }
        _ => true,
    }
}

/// The choice in words, for a backup's result: the messages of how many conversations were
/// saved.
pub(crate) fn line(kept: usize, of: usize, conversations: usize) -> String {
    let c = if conversations == 1 {
        "conversation"
    } else {
        "conversations"
    };
    format!(
        "Messages: saved only the {conversations} chosen {c} ({} of {} messages).",
        crate::words::count(kept),
        crate::words::count(of)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn asha() -> BTreeSet<String> {
        [key("+91 98450 12345")].into()
    }

    #[test]
    fn a_number_written_two_ways_is_one_conversation() {
        assert_eq!(key("+91 98450-12345"), key("09845012345"));
        assert_eq!(key("VM-HDFCBK"), key("vm-hdfcbk"));
        assert_ne!(key("VM-HDFCBK"), key("BX-HDFCBK"));
    }

    #[test]
    fn plain_texts_keep_their_lines_and_lose_other_conversations() {
        let text = "Row: 0 address=+919845012345, date=1, type=1, body=Running late,\n\
                    Row: 1 address=x, date=2\n\
                    Row: 1 address=+919900054321, date=3, type=1, body=Lunch?\n\
                    Row: 2 address=09845012345, date=4, type=2, body=No problem\n";

        let kept = keep_sms(text, None, &asha());

        assert_eq!((kept.kept, kept.of), (2, 3));
        assert_eq!(kept.json, None);
        let rows = records(&kept.text, &SMS_KEYS);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0][3], "Running late,\nRow: 1 address=x, date=2");
        assert_eq!(rows[1][3], "No problem");
    }

    #[test]
    fn the_helpers_copy_and_the_text_stay_one_copy() {
        let items = [
            json!({"address": "+919845012345", "date": "1", "type": "1", "body": "Hi", "read": "1"}),
            json!({"address": "+919900054321", "date": "2", "type": "1", "body": "Lunch?"}),
        ];
        let json = json_list(&items);
        let text = text_rows(&items, &SMS_KEYS);

        let kept = keep_sms(&text, Some(&json), &asha());

        let back: Vec<Value> = serde_json::from_str(kept.json.as_deref().unwrap()).unwrap();
        assert_eq!(back, [items[0].clone()]);
        assert_eq!(kept.text, text_rows(&back, &SMS_KEYS));
    }

    const MMS: &str = "Row: 0 _id=7, date=100, msg_box=1, sub=NULL\n\
                       Row: 1 _id=8, date=200, msg_box=2, sub=Desk\n\n\
                       Parts:\n\
                       Row: 0 _id=1, mid=7, ct=image/jpeg, cl=IMG_1.jpg, text=NULL\n\
                       Row: 1 _id=2, mid=8, ct=text/plain, cl=text_0.txt, text=My new desk\n\n\
                       Addresses:\n\
                       Row: 0 msg_id=7, address=+919845012345, type=137\n\
                       Row: 1 msg_id=7, address=+911111111111, type=151\n\
                       Row: 0 msg_id=8, address=insert-address-token, type=137\n\
                       Row: 1 msg_id=8, address=+919900054321, type=151\n";

    #[test]
    fn picture_messages_keep_their_parts_and_people() {
        let kept = keep_mms(MMS, &asha());

        assert_eq!((kept.kept, kept.of), (1, 2));
        let (list, parts, people) = mms_tables(&kept.text).unwrap();
        assert_eq!(list, [["7", "100", "1", ""].map(String::from)]);
        assert_eq!(parts.len(), 1);
        assert_eq!(parts[0][3], "IMG_1.jpg");
        assert_eq!(people.len(), 2);
    }

    #[test]
    fn a_sent_picture_message_goes_with_whom_it_was_sent_to() {
        let dev = [key("+919900054321")].into();

        let kept = keep_mms(MMS, &dev);

        let (list, parts, _) = mms_tables(&kept.text).unwrap();
        assert_eq!(list[0][0], "8");
        assert_eq!(parts[0][4], "My new desk");
    }

    #[test]
    fn no_picture_message_kept_still_reads_as_a_whole_list() {
        let kept = keep_mms(MMS, &BTreeSet::new());

        let (list, parts, people) = mms_tables(&kept.text).unwrap();
        assert!(list.is_empty() && parts.is_empty() && people.is_empty());
        assert_eq!(kept.kept, 0);
    }

    #[test]
    fn parts_saved_without_ids_stay_that_way() {
        let old = MMS
            .replace("Row: 0 _id=1, mid=7", "Row: 0 mid=7")
            .replace("Row: 1 _id=2, mid=8", "Row: 1 mid=8");

        let kept = keep_mms(&old, &asha());

        assert!(
            kept.text.contains("Row: 0 mid=7, ct=image/jpeg"),
            "{}",
            kept.text
        );
    }

    #[test]
    fn a_restore_matches_saved_messages_as_a_backup_does() {
        let chosen = asha();
        let received = json!({"msg_box": "1", "addresses": [
            {"address": "+919845012345", "type": "137"},
            {"address": "+911111111111", "type": "151"},
        ]});
        let sent_to_dev = json!({"msg_box": "2", "addresses": [
            {"address": "+919845012345", "type": "130"},
            {"address": "+919900054321", "type": "151"},
        ]});

        assert!(wanted("sms", &json!({"address": "09845012345"}), &chosen));
        assert!(!wanted(
            "sms",
            &json!({"address": "+919900054321"}),
            &chosen
        ));
        assert!(wanted("mms", &received, &chosen));
        assert!(!wanted("mms", &sent_to_dev, &chosen));
        assert!(wanted("contacts", &json!({}), &chosen));
    }

    #[test]
    fn the_result_says_how_many_were_kept() {
        assert_eq!(
            line(1280, 5000, 2),
            "Messages: saved only the 2 chosen conversations (1,280 of 5,000 messages)."
        );
    }
}
