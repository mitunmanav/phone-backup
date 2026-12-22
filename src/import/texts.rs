//! The XML files of SMS Backup & Restore: texts, picture messages and calls.

use super::base64::decoded;
use super::xml::{Tag, Tags};
use super::{Gathered, Into};
use crate::backup::{SavedPart, attachment_name};
use crate::job;
use serde_json::{Value, json};
use std::fs;
use std::io::{self, BufReader};
use std::path::Path;

/// Reads the file at `path` into `gathered`, writing the pictures of its messages into the new
/// backup as they come. False when it holds no texts or calls, such as another app's XML.
pub(super) fn read(path: &Path, into: &Into, gathered: &mut Gathered) -> io::Result<bool> {
    let mut tags = Tags::new(BufReader::with_capacity(1 << 16, fs::File::open(path)?));
    let mut ours = false;
    while let Some(tag) = tags.next()? {
        if job::stopped() {
            return Ok(ours);
        }
        match tag.name.as_str() {
            "smses" | "calls" => ours = true,
            // Another XML may have tags of these names: only inside the app's own list.
            _ if !ours || tag.closes => {}
            "sms" => text(&tag, gathered),
            "call" => call(&tag, gathered),
            "mms" => picture_message(&tag, &mut tags, into, gathered)?,
            _ => {}
        }
    }
    Ok(ours)
}

/// The value of `name`, empty when there is none.
fn value(tag: &Tag, name: &str) -> String {
    tag.get(name).unwrap_or_default().to_string()
}

/// A time in ms; None when it is no number, so nothing without a date is made up one.
fn time(tag: &Tag) -> Option<i64> {
    tag.get("date")?.trim().parse().ok().filter(|&ms| ms > 0)
}

fn text(tag: &Tag, gathered: &mut Gathered) {
    let Some(date) = time(tag) else {
        gathered.unread = gathered.unread.saturating_add(1);
        return;
    };
    let address = value(tag, "address");
    let kind = tag.get("type").unwrap_or("1").to_string();
    // The body "null" is a message that says null; a text always has a body.
    let body = tag.raw("body").unwrap_or_default().to_string();
    if !gathered.first_time(&["sms", &address, &date.to_string(), &kind, &body]) {
        return;
    }
    gathered.sms.push(json!({
        "address": address,
        "date": date.to_string(),
        "date_sent": value(tag, "date_sent"),
        "type": kind,
        "read": tag.get("read").unwrap_or("1"),
        "body": body,
    }));
}

fn call(tag: &Tag, gathered: &mut Gathered) {
    let Some(date) = time(tag) else {
        gathered.unread = gathered.unread.saturating_add(1);
        return;
    };
    let number = value(tag, "number");
    let kind = tag.get("type").unwrap_or("1").to_string();
    let duration = tag.get("duration").unwrap_or("0").to_string();
    if !gathered.first_time(&["call", &number, &date.to_string(), &kind, &duration]) {
        return;
    }
    let name = tag.get("contact_name").filter(|n| *n != "(Unknown)");
    gathered.calls.push(json!({
        "number": number,
        "name": name.unwrap_or_default(),
        "date": date.to_string(),
        "duration": duration,
        "type": kind,
    }));
}

/// A picture message: its own tag was read, its parts and people follow until `</mms>`.
fn picture_message<R: io::BufRead>(
    head: &Tag,
    tags: &mut Tags<R>,
    into: &Into,
    gathered: &mut Gathered,
) -> io::Result<()> {
    let mut parts: Vec<Tag> = Vec::new();
    let mut people: Vec<[String; 2]> = Vec::new();
    while let Some(mut tag) = tags.next()? {
        match tag.name.as_str() {
            "mms" if tag.closes => break,
            "part" if !tag.closes => parts.push(tag),
            "addr" if !tag.closes => {
                let address = tag.take("address").unwrap_or_default();
                people.push([address, value(&tag, "type")]);
            }
            _ => {}
        }
    }
    let Some(date) = time(head) else {
        gathered.unread = gathered.unread.saturating_add(1);
        return Ok(());
    };
    // The phone keeps the time of these in seconds.
    let seconds = date.div_euclid(1000).to_string();
    let received = head.get("msg_box").unwrap_or("1") == "1";
    if people.is_empty() {
        // A group is written as one address, its people split by "~".
        let kind = if received { "137" } else { "151" };
        let all = head.get("address").unwrap_or_default().split('~');
        people = all.map(|a| [a.to_string(), kind.to_string()]).collect();
    }
    let first = people.first().map_or("", |p| p[0].as_str());
    let words: String = parts.iter().filter_map(|p| p.get("text")).collect();
    let count = parts.len().to_string();
    let boxed = head.get("msg_box").unwrap_or("1").to_string();
    if !gathered.first_time(&["mms", first, &seconds, &boxed, &words, &count]) {
        return Ok(());
    }
    let id = gathered.next_id();
    gathered.mms.list.push([
        id.clone(),
        seconds.clone(),
        boxed,
        one_line(head.get("sub").unwrap_or_default()),
    ]);
    for [address, kind] in people {
        gathered.mms.people.push([id.clone(), address, kind]);
    }
    for mut part in parts {
        let part_id = gathered.next_id();
        let kind = value(&part, "ct");
        let name = ["cl", "name", "fn"]
            .iter()
            .find_map(|n| part.get(n))
            .map(one_line)
            .unwrap_or_default();
        if let Some(data) = part.take("data").filter(|d| !d.is_empty()) {
            match decoded(&data) {
                Some(bytes) => {
                    let named = if name.is_empty() { "part" } else { &name };
                    let file = attachment_name(&format!("{part_id}_{named}"));
                    into.write(&format!("data/mms/{file}"), &bytes)?;
                    let saved = SavedPart {
                        mid: id.clone(),
                        date: seconds.clone(),
                        size: bytes.len() as u64,
                        file,
                    };
                    let n = part_id.parse().unwrap_or(0);
                    gathered.mms.files.insert(n, saved);
                }
                None => gathered.unread = gathered.unread.saturating_add(1),
            }
        }
        let text = value(&part, "text");
        gathered
            .mms
            .parts
            .push([part_id, id.clone(), kind, name, text]);
    }
    Ok(())
}

/// A name or a subject, which a backup's lists hold on one line.
fn one_line(text: &str) -> String {
    text.split(['\r', '\n']).collect::<Vec<_>>().join(" ")
}

/// Picture messages, with the files in them listed as a backup lists them.
#[derive(Default)]
pub(super) struct PictureMessages {
    /// Id, time in seconds, received (1) or sent (2), subject.
    pub list: Vec<[String; 4]>,
    /// Id, message id, type, name, text.
    pub parts: Vec<[String; 5]>,
    /// Message id, address, sender (137) or recipient (151).
    pub people: Vec<[String; 3]>,
    pub files: std::collections::BTreeMap<u64, SavedPart>,
}

impl PictureMessages {
    /// `mms.txt`: the three lists as the phone prints them.
    pub fn text(&self) -> String {
        fn rows<const N: usize>(keys: [&str; N], rows: &[[String; N]]) -> String {
            let items: Vec<Value> = rows
                .iter()
                .map(|row| {
                    let of = keys.iter().zip(row).filter(|(_, v)| !v.is_empty());
                    Value::Object(of.map(|(k, v)| (k.to_string(), v.clone().into())).collect())
                })
                .collect();
            crate::phone::helper::text_rows(&items, &keys)
        }
        format!(
            "{}\nParts:\n{}\nAddresses:\n{}",
            rows(["_id", "date", "msg_box", "sub"], &self.list),
            rows(["_id", "mid", "ct", "cl", "text"], &self.parts),
            rows(["msg_id", "address", "type"], &self.people),
        )
    }
}
