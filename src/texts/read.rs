//! The phone's conversations as the helper lists them now.

use crate::export::{filed_under, number_key};
use crate::people::{Halt, Phone};
use crate::phone::conn::Failure;
use crate::phone::helper::Helper;
use serde_json::Value;
use std::collections::BTreeMap;

/// One text or picture message on the phone.
#[derive(Clone, Debug, PartialEq)]
pub struct Message {
    /// A picture message, not a text.
    pub picture: bool,
    /// When it was sent or received, in milliseconds since 1970.
    pub ms: i64,
    /// Sent by the phone's owner.
    pub me: bool,
    /// The phone could not send it.
    pub failed: bool,
    pub body: String,
    /// The names of its pictures, videos and other files.
    pub files: Vec<String>,
    /// As the phone lists it, with its `_id`.
    pub(super) item: Value,
}

/// One conversation, oldest message first.
#[derive(Clone, Debug, PartialEq)]
pub struct Chat {
    /// The number's last ten digits, or the sender's name in lower case.
    pub key: String,
    /// The number or sender as the newest message has it: where a reply goes.
    pub number: String,
    /// The contact's name, "" when there is none.
    pub name: String,
    /// The subscription id of the SIM its newest message was on, when the phone says.
    pub sim: Option<String>,
    pub messages: Vec<Message>,
}

impl Chat {
    /// A conversation with `number`, whose texts are when, whether the owner wrote it, and what.
    pub fn of(number: &str, name: &str, texts: &[(i64, bool, &str)]) -> Chat {
        let messages = texts.iter().map(|(ms, me, body)| Message {
            picture: false,
            ms: *ms,
            me: *me,
            failed: false,
            body: (*body).into(),
            files: Vec::new(),
            item: Value::Null,
        });
        Chat {
            key: number_key(number),
            number: number.into(),
            name: name.into(),
            sim: None,
            messages: messages.collect(),
        }
    }

    /// The contact's name, or the number.
    pub fn who(&self) -> &str {
        match self.name.is_empty() {
            true => &self.number,
            false => &self.name,
        }
    }

    /// Whether a text can be sent there: a sender such as "HDFCBK" has no number.
    pub fn can_reply(&self) -> bool {
        super::send::number(&self.number).is_some()
    }

    /// When its newest message was.
    pub fn newest(&self) -> i64 {
        self.messages.last().map_or(0, |m| m.ms)
    }
}

/// What the phone holds now.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Texts {
    /// Its conversations, newest first.
    pub chats: Vec<Chat>,
    /// Its contacts' names, each with a number, by name: to choose who a text goes to.
    pub book: Vec<(String, String)>,
}

/// `ms`, milliseconds since 1970, as this computer's zone shows it.
pub fn when(ms: i64) -> String {
    let _zone = crate::export::time::hold_zone();
    crate::export::time::when_ms(ms)
}

/// `item`'s `key` as text, "" when it has none.
pub(super) fn text<'a>(item: &'a Value, key: &str) -> &'a str {
    item.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// Why a step on the phone's messages ended, in words for the user.
pub(super) fn why(failure: &Failure) -> String {
    match failure {
        Failure::Denied => "The phone did not let Phone Backup Helper use your messages. Allow its permissions on the phone, then try again.".into(),
        Failure::Stopped => "Stopped.".into(),
        Failure::NotDefaultSms => "Phone Backup Helper stopped being the messages app, so the rest were left on the phone.".into(),
        Failure::Lost => "The phone stopped answering. Plug it back in and press Refresh to see what is there now.".into(),
        Failure::Failed(code) => format!("The phone could not do it ({code})."),
    }
}

/// The phone's conversations now, newest first, with the names of its contacts.
pub fn read(phone: &Phone, say: &dyn Fn(String)) -> Result<Texts, Halt> {
    let helper = phone.helper(say)?;
    say("Reading the phone's messages…".into());
    list(&helper)
}

pub(super) fn list(helper: &Helper) -> Result<Texts, Halt> {
    let items = |kind: &str| helper.items(kind).map_err(|e| why(&e));
    // Without contacts, conversations go by number.
    let contacts = items("contacts").unwrap_or_default();
    let book = book(&contacts);
    Ok(Texts {
        chats: chats(items("texts")?, items("mms")?, &book),
        book,
    })
}

/// The names of the phone's `contacts`, each with each of its numbers once, by name.
fn book(contacts: &[Value]) -> Vec<(String, String)> {
    let mut book: BTreeMap<(String, String), (String, String)> = BTreeMap::new();
    for row in contacts {
        let (name, number) = (text(row, "display_name"), text(row, "data1"));
        if text(row, "mimetype") == "vnd.android.cursor.item/phone_v2"
            && !name.is_empty()
            && !number.is_empty()
        {
            book.entry((name.to_lowercase(), number_key(number)))
                .or_insert_with(|| (name.to_string(), number.to_string()));
        }
    }
    book.into_values().collect()
}

/// The conversations of the phone's `texts` and picture messages `mms`.
fn chats(texts: Vec<Value>, mms: Vec<Value>, book: &[(String, String)]) -> Vec<Chat> {
    let mut names: BTreeMap<String, &str> = BTreeMap::new();
    for (name, number) in book {
        names.entry(number_key(number)).or_insert(name);
    }
    let mut chats: BTreeMap<String, Chat> = BTreeMap::new();
    let all = texts
        .into_iter()
        .map(|t| (text(&t, "address").to_string(), text_message(t)))
        .chain(mms.into_iter().map(|m| (sender(&m), picture_message(m))));
    for (number, message) in all {
        let key = number_key(&number);
        let chat = chats.entry(key.clone()).or_insert_with(|| Chat {
            name: names.get(&key).unwrap_or(&"").to_string(),
            key,
            number: String::new(),
            sim: None,
            messages: Vec::new(),
        });
        if chat.number.is_empty() || message.ms >= chat.newest() {
            chat.number = number;
        }
        chat.messages.push(message);
    }
    let mut chats: Vec<Chat> = chats.into_values().collect();
    for chat in &mut chats {
        chat.messages.sort_by_key(|m| m.ms);
        chat.sim = chat
            .messages
            .iter()
            .rev()
            .map(|m| text(&m.item, "sub_id"))
            .find(|sim| sim.parse::<u32>().is_ok())
            .map(str::to_string);
        if let Some(last) = chat.messages.iter().rev().find(|m| !m.picture) {
            chat.number = text(&last.item, "address").to_string();
        }
    }
    chats.sort_by_key(|c| std::cmp::Reverse(c.newest()));
    chats
}

fn text_message(item: Value) -> Message {
    let kind = text(&item, "type");
    Message {
        picture: false,
        ms: text(&item, "date").parse().unwrap_or(0),
        // 1 is received; 2 sent, 3 draft, 4 outbox, 5 failed and 6 queued are all the owner's.
        me: kind != "1",
        failed: kind == "5",
        body: text(&item, "body").to_string(),
        files: Vec::new(),
        item,
    }
}

/// The person a picture message is filed under.
fn sender(item: &Value) -> String {
    let people: Vec<(&str, &str)> = list_of(item, "addresses")
        .iter()
        .map(|a| (text(a, "address"), text(a, "type")))
        .collect();
    filed_under(text(item, "msg_box") == "1", &people).to_string()
}

fn list_of<'a>(item: &'a Value, key: &str) -> &'a [Value] {
    item.get(key)
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

fn picture_message(item: Value) -> Message {
    let parts = list_of(&item, "parts");
    let texts = parts.iter().filter(|p| text(p, "ct") == "text/plain");
    let body: Vec<&str> = texts.map(|p| text(p, "text")).collect();
    let body: Vec<&str> = std::iter::once(text(&item, "sub"))
        .chain(body)
        .filter(|t| !t.is_empty())
        .collect();
    let files = parts
        .iter()
        .filter(|p| !matches!(text(p, "ct"), "" | "text/plain" | "application/smil"))
        .map(|p| match text(p, "cl") {
            "" => text(p, "ct").to_string(),
            name => name.to_string(),
        })
        .collect();
    Message {
        picture: true,
        // Picture messages keep their time in seconds.
        ms: text(&item, "date")
            .parse::<i64>()
            .unwrap_or(0)
            .saturating_mul(1000),
        me: text(&item, "msg_box") != "1",
        failed: text(&item, "msg_box") == "5",
        body: body.join("\n"),
        files,
        item,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn texts_and_picture_messages_of_one_number_are_one_conversation() {
        let texts = vec![
            json!({"_id": "1", "address": "+91 98450 12345", "date": "1700000000000", "type": "1", "body": "hi", "sub_id": "3"}),
            json!({"_id": "2", "address": "HDFCBK", "date": "1700000500000", "type": "1", "body": "code"}),
            json!({"_id": "3", "address": "09845012345", "date": "1700000300000", "type": "5", "body": "late", "sub_id": "-1"}),
        ];
        let mms = vec![
            json!({"_id": "9", "date": "1700000200", "msg_box": "1", "sub": "",
            "addresses": [{"address": "+919845012345", "type": "137"}, {"address": "me", "type": "151"}],
            "parts": [{"ct": "application/smil", "cl": "s", "text": ""}, {"ct": "text/plain", "cl": "", "text": "look"}, {"ct": "image/jpeg", "cl": "a.jpg", "text": ""}]}),
        ];
        let contacts = vec![
            json!({"mimetype": "vnd.android.cursor.item/phone_v2", "display_name": "Ann", "data1": "9845012345"}),
        ];

        let chats = chats(texts, mms, &book(&contacts));

        assert_eq!(chats.len(), 2);
        assert_eq!(chats[0].who(), "HDFCBK");
        assert!(!chats[0].can_reply());
        let ann = &chats[1];
        assert_eq!((ann.who(), ann.number.as_str()), ("Ann", "09845012345"));
        assert_eq!(ann.sim.as_deref(), Some("3"));
        let bodies: Vec<&str> = ann.messages.iter().map(|m| m.body.as_str()).collect();
        assert_eq!(bodies, ["hi", "look", "late"]);
        assert_eq!(ann.messages[1].files, ["a.jpg"]);
        assert!(ann.messages[2].me && ann.messages[2].failed);
        assert!(ann.can_reply());
    }
}
