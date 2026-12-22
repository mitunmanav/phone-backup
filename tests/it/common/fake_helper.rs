//! A stand-in for Phone Backup Helper, the Android app that reads and adds contacts, calls,
//! calendar events and messages. It answers the helper's line protocol (docs/android-design.md
//! section 3) on this computer, the way `companion/.../BridgeService.kt` does, and keeps the
//! phone's personal data in memory. Unless a test says otherwise it is already the phone's
//! messages app, so a messages restore never waits for a tap; `Role` plays the user who answers
//! the phone's messages-app screens.
//!
//! The transcripts in tests/it/data/helper-protocol hold it to what the helper says: this file
//! replays them in `tests/it/phone.rs`, and the helper's own JVM tests replay the same files.

use phone_backup::phone::SMS_APP;
use serde_json::{Map, Value, json};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex, MutexGuard};

/// The picture message parts whose text `content query` prints; the others print NULL.
const TEXT_TYPES: [&str; 2] = ["text/plain", "application/smil"];

/// The fields the helper lists of each kind, as `BridgeService.kt` asks the phone for them.
const SMS: [&str; 10] = [
    "address",
    "date",
    "date_sent",
    "read",
    "seen",
    "type",
    "status",
    "subject",
    "body",
    "locked",
];
const CALLS: [&str; 7] = [
    "number",
    "name",
    "date",
    "duration",
    "type",
    "presentation",
    "features",
];
const EVENTS: [&str; 15] = [
    "title",
    "dtstart",
    "dtend",
    "allDay",
    "eventLocation",
    "description",
    "rrule",
    "duration",
    "eventTimezone",
    "eventEndTimezone",
    "rdate",
    "exrule",
    "exdate",
    "availability",
    "accessLevel",
];

/// One picture message part: a text, or a file with its bytes.
#[derive(Clone)]
pub struct Part {
    pub ct: String,
    pub cl: String,
    pub text: String,
    pub bytes: Vec<u8>,
}

/// One picture message, with its people as `(address, type)`.
#[derive(Clone)]
pub struct Mms {
    pub date: String,
    pub msg_box: String,
    pub sub: String,
    pub addresses: Vec<(String, String)>,
    pub parts: Vec<Part>,
}

/// What the phone's contacts, call log, calendar and messages hold. Contacts are data rows, one
/// per detail, as Android keeps them; the other kinds are one object per item.
#[derive(Clone, Default)]
pub struct Personal {
    pub contacts: Vec<Value>,
    pub calls: Vec<Value>,
    pub events: Vec<Value>,
    pub sms: Vec<Value>,
    pub mms: Vec<Mms>,
    next_contact: u64,
    /// The `_id` last given to a contact's detail row, as `people` lists them.
    next_detail: u64,
    /// The `_id` last given to a text, as `texts` lists them.
    next_text: u64,
    /// The titles of the phone's contact groups; a group's id is its place here plus 100.
    groups: Vec<String>,
    /// What hello says besides the proof: `app`, `sdk` and `perms`. A recent phone that has
    /// granted every permission, unless set.
    pub about: Option<Value>,
    /// The phone's time zone, given to an added event that names none. UTC unless set.
    pub zone: Option<String>,
    /// The helper adds the next batch, then hangs up without answering, as when the wait for
    /// its answer runs out.
    pub hang_up_after_insert: bool,
    /// Picture messages (numbered from 1) the phone hides from the helper, as Android can hide
    /// rows from an app; `content query` still lists them.
    pub hidden_mms: Vec<usize>,
    /// Picture messages (numbered from 1) deleted from the phone through the helper.
    pub deleted_mms: Vec<usize>,
    pub role: Role,
    /// The phone's SIMs, as `sims` lists them.
    pub sims: Vec<Value>,
    /// The phone does not let the helper send texts.
    pub send_denied: bool,
    /// Android's result for each part of a text to a number, "" for a part it says nothing of. A
    /// text to any other number goes out in one part.
    pub send_results: Map<String, Value>,
    /// The texts sent: to whom, what, and the SIM's subscription id or "" for the usual one.
    pub sent: Vec<(String, String, String)>,
    /// The numbers the user blocked, which only the messages app may read and add.
    pub blocked: Vec<Value>,
    /// The wallpapers the helper copies out for the PC: which screen, the phone file and its
    /// size. The test puts the file on the phone too.
    pub wallpapers: Vec<(String, String, u64)>,
    /// The phone refuses the wallpaper to apps, as Android 13 and newer do.
    pub wallpaper_refused: bool,
    /// Each wallpaper the helper set: which screen and the picture's bytes.
    pub wallpaper_set: Vec<(String, Vec<u8>)>,
}

/// What the user does when the helper asks to become the messages app.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum Asked {
    /// Picks the helper.
    #[default]
    Picks,
    /// Says no, or Android says no for them.
    Refuses,
    /// Leaves the phone alone.
    Ignores,
}

/// The phone's messages app and the user who answers the screens about it.
#[derive(Clone, Default)]
pub struct Role {
    /// The app that holds the role; empty while the helper does.
    pub holder: String,
    /// What the user does on the helper's "be the messages app" screen.
    pub asked: Asked,
    /// Whether the user picks the old app again on the default apps screen.
    pub switches_back: bool,
    /// The app the helper took the role from, for the user to pick again.
    before: String,
    /// The answer to the last ask, as the helper keeps it: "<ask id>:denied" after a no.
    answer: String,
    /// Each screen the phone was asked to open: "ask", "sending" or "default apps".
    pub screens: Vec<String>,
    /// What the helper's notice did, in order: "backup" when a backup opened it, "closed" when
    /// the PC closed it.
    pub notices: Vec<String>,
    /// The helper stops answering about the role once it has added messages, as one still busy
    /// with a batch that Stop cut short does; the phone's settings still answer.
    pub quiet_after_adding: bool,
    /// Set once the helper has gone quiet.
    quiet: bool,
}

impl Role {
    /// The phone opens the screen named by an `am start` line, and the user answers it.
    pub fn open(&mut self, line: &str) {
        if line.contains("--ez sms_role true") {
            self.screens.push("ask".into());
            let ask = line.split("--es ask ").nth(1).unwrap_or("").trim();
            match self.asked {
                Asked::Picks => self.before = std::mem::take(&mut self.holder),
                Asked::Refuses => self.answer = format!("{ask}:denied"),
                Asked::Ignores => {}
            }
        } else if line.contains("--ez sending true") {
            self.screens.push("sending".into());
        } else if line.contains(".NoticeActivity") {
            let what = if line.contains("--ez done true") {
                "closed"
            } else if line.contains("--ez backup true") {
                "backup"
            } else {
                "restore"
            };
            self.notices.push(what.into());
        } else if line.contains("MANAGE_DEFAULT_APPS_SETTINGS") {
            self.screens.push("default apps".into());
            if self.switches_back && self.holder.is_empty() {
                self.holder = std::mem::take(&mut self.before);
            }
        }
    }

    /// What the phone's shell prints for `line`: the messages app for the settings question,
    /// nothing for a screen it opens.
    pub fn shell(&mut self, line: &str) -> String {
        if line == SMS_APP {
            let holder = if self.holder.is_empty() {
                "org.phonebackup.companion"
            } else {
                "com.example.messages"
            };
            return format!("{holder}\n{holder}\n__pb_end=0\n");
        }
        self.open(line);
        String::new()
    }

    fn answer(&self, id: &Value) -> Value {
        if self.quiet {
            return with_id(id, json!({"ok": false, "error": "busy"}));
        }
        let helper = self.holder.is_empty();
        // Android has no name for an app it cannot find; the helper then gives its package.
        with_id(
            id,
            json!({
                "ok": true,
                "default": helper,
                "package": if helper { "org.phonebackup.companion" } else { self.holder.as_str() },
                "name": if helper { "Phone Backup Helper" } else { self.holder.as_str() },
                "request": self.answer,
            }),
        )
    }
}

impl Personal {
    /// The phone a transcript starts with: its `phone` line (see the README beside the
    /// transcripts). Gives the token and proof hello checks and says.
    pub fn from_transcript(phone: &Value) -> (Self, String, String) {
        let items = |kind: &str| phone[kind].as_array().cloned().unwrap_or_default();
        let s = |v: &Value, k: &str| v[k].as_str().unwrap_or("").to_string();
        let mms = items("mms")
            .iter()
            .map(|m| Mms {
                date: s(m, "date"),
                msg_box: s(m, "msg_box"),
                sub: s(m, "sub"),
                addresses: m["addresses"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|a| (s(a, "address"), s(a, "type")))
                    .collect(),
                parts: m["parts"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|p| Part {
                        ct: s(p, "ct"),
                        cl: s(p, "cl"),
                        text: s(p, "text"),
                        bytes: Vec::new(),
                    })
                    .collect(),
            })
            .collect();
        let holder = match phone["sms_app"].as_str() {
            None | Some("org.phonebackup.companion") => String::new(),
            Some(app) => app.to_string(),
        };
        let personal = Personal {
            contacts: items("contacts"),
            calls: items("calllog"),
            events: items("calendar"),
            sms: items("sms"),
            mms,
            about: Some(json!({"app": phone["app"], "sdk": phone["sdk"], "perms": phone["perms"]})),
            sims: items("sims"),
            send_denied: phone["send_denied"] == true,
            send_results: phone["send_results"]
                .as_object()
                .cloned()
                .unwrap_or_default(),
            zone: phone["zone"].as_str().map(str::to_string),
            role: Role {
                holder,
                answer: s(phone, "sms_role_request"),
                ..Role::default()
            },
            ..Personal::default()
        };
        (personal, s(phone, "token"), s(phone, "proof"))
    }

    /// Adds a contact made of `rows` (`{"mimetype", "data1"...}`) as one new contact, its name
    /// taken from its name row, else its first detail, as Android shows it. Only the columns the
    /// helper writes are kept, and a row that is not an object is left out, as the helper does.
    pub fn add_contact(&mut self, rows: &[Value]) {
        self.add_contact_in(rows, ("", ""));
    }

    /// [`Personal::add_contact`], kept in the account of this type and name, such as Google's.
    pub fn add_contact_in(&mut self, rows: &[Value], account: (&str, &str)) {
        self.next_contact += 1;
        let id = self.next_contact.to_string();
        let objects = || rows.iter().filter(|r| r.is_object());
        let name = objects()
            .find(|r| r["mimetype"] == NAME)
            .or(objects().next())
            .map(|r| field(r, "data1"))
            .unwrap_or_default();
        let mut about = json!({"contact_id": id, "raw_contact_id": id, "display_name": name});
        for (key, value) in [("account_type", account.0), ("account_name", account.1)] {
            if !value.is_empty() {
                about[key] = value.into();
            }
        }
        self.add_rows(rows, &about);
    }

    /// Adds `rows` to the contact that `about`, one of its rows, belongs to.
    fn add_rows(&mut self, rows: &[Value], about: &Value) {
        for row in rows.iter().filter_map(Value::as_object) {
            let mut data = Map::new();
            for key in CONTACT_COLUMNS {
                if let Some(value) = about.get(key) {
                    data.insert(key.into(), value.clone());
                }
            }
            let mimetype = row.get("mimetype").map(text).unwrap_or_default();
            if mimetype == PHOTO {
                // The thumbnail's bytes, which the helper lists as Base64 again.
                let Some(photo) = row
                    .get(PHOTO_BYTES)
                    .map(text)
                    .filter(|p| is_base64(p) && !p.is_empty())
                else {
                    continue;
                };
                data.insert("mimetype".into(), PHOTO.into());
                data.insert(PHOTO_BYTES.into(), photo.into());
                self.contacts.push(Value::Object(data));
                continue;
            }
            if mimetype == GROUP {
                // Found or made by its title; the listing names it again.
                let title = row.get(GROUP_TITLE).map(text).unwrap_or_default();
                let title = title.trim();
                if title.is_empty() {
                    continue;
                }
                data.insert("mimetype".into(), GROUP.into());
                data.insert("data1".into(), self.group_id(title).into());
                data.insert(GROUP_TITLE.into(), title.into());
                self.contacts.push(Value::Object(data));
                continue;
            }
            for (key, value) in row {
                if contact_column(key) && !value.is_null() {
                    data.insert(key.clone(), text(value).into());
                }
            }
            self.contacts.push(Value::Object(data));
        }
    }

    /// The id of the contact group called `title`, made when the phone has none.
    pub fn group_id(&mut self, title: &str) -> String {
        let at = match self.groups.iter().position(|g| g == title) {
            Some(at) => at,
            None => {
                self.groups.push(title.to_string());
                self.groups.len() - 1
            }
        };
        (at + 100).to_string()
    }

    /// Adds a detail row, which `row` makes, to the contact called `name`.
    pub fn add_detail(&mut self, name: &str, row: impl FnOnce(&mut Self) -> Value) {
        let Some(contact) = self
            .contacts
            .iter()
            .find(|c| c["display_name"] == name)
            .cloned()
        else {
            return;
        };
        let mut detail = row(self);
        for key in ["contact_id", "raw_contact_id", "display_name"] {
            detail[key] = contact[key].clone();
        }
        self.contacts.push(detail);
    }

    /// The `content query` text of picture messages that backup reads first: messages, then
    /// `Parts:`, then the line `Addresses:`.
    pub fn mms_list_text(&self) -> String {
        let mut text = query_rows(self.mms.iter().enumerate().map(|(i, m)| {
            format!(
                "_id={}, date={}, msg_box={}, sub={}",
                i + 1,
                m.date,
                m.msg_box,
                or_null(&m.sub)
            )
        }));
        text += "\nParts:\n";
        text += &query_rows(self.parts().map(|(id, mid, p)| {
            let shown = if TEXT_TYPES.contains(&p.ct.as_str()) {
                or_null(&p.text)
            } else {
                "NULL"
            };
            format!(
                "_id={id}, mid={mid}, ct={}, cl={}, text={shown}",
                p.ct, p.cl
            )
        }));
        text + "\nAddresses:\n"
    }

    /// The `content query` text of the senders of picture messages `ids` (numbered from 1),
    /// one query for each.
    pub fn senders_text(&self, ids: &[usize]) -> String {
        let mut text = String::new();
        for &id in ids {
            let Some(m) = id.checked_sub(1).and_then(|i| self.mms.get(i)) else {
                text += "No result found.\n";
                continue;
            };
            text += &query_rows(
                m.addresses
                    .iter()
                    .map(|(a, t)| format!("msg_id={id}, address={a}, type={t}")),
            );
        }
        text
    }

    /// The `content query` text of every picture message part, without its text.
    pub fn parts_text(&self) -> String {
        query_rows(
            self.parts()
                .map(|(id, mid, p)| format!("_id={id}, mid={mid}, ct={}, cl={}", p.ct, p.cl)),
        )
    }

    /// The bytes of picture message part `id`, as `content read` prints them.
    pub fn part_bytes(&self, id: usize) -> Option<Vec<u8>> {
        self.parts()
            .find(|(n, ..)| *n == id)
            .map(|(.., p)| p.bytes.clone())
    }

    /// Every part as (part id, message id, part), numbered from 1 in order.
    fn parts(&self) -> impl Iterator<Item = (usize, usize, &Part)> {
        self.mms
            .iter()
            .enumerate()
            .flat_map(|(i, m)| m.parts.iter().map(move |p| (i + 1, p)))
            .enumerate()
            .map(|(n, (mid, p))| (n + 1, mid, p))
    }

    /// The contacts' detail rows as `people` lists them, each with its own `_id`.
    pub fn people(&mut self) -> Vec<Value> {
        for row in &mut self.contacts {
            self.next_detail += 1;
            if row["_id"].is_null() {
                row["_id"] = self.next_detail.to_string().into();
            }
        }
        self.contacts.clone()
    }

    /// The texts as `texts` lists them, each with its own `_id`.
    pub fn texts(&mut self) -> Vec<Value> {
        for text in &mut self.sms {
            self.next_text += 1;
            if text["_id"].is_null() {
                text["_id"] = self.next_text.to_string().into();
            }
        }
        self.sms.clone()
    }

    /// Changes one item of `kind` already on the phone, as the helper does; false when it would
    /// count it failed.
    fn change(&mut self, op: &str, kind: &str, item: &Value) -> bool {
        let (id, date) = (field(item, "_id"), field(item, "date"));
        match kind {
            "sms" => {
                let before = self.sms.len();
                self.sms
                    .retain(|m| m["_id"] != id || field(m, "date") != date);
                return self.sms.len() < before;
            }
            "mms" => {
                // A deleted one leaves its place, so the others keep their ids.
                let at = id.parse::<usize>().ok().and_then(|id| id.checked_sub(1));
                let found = at
                    .and_then(|at| self.mms.get(at))
                    .is_some_and(|m| m.date == date);
                let gone = at.is_some_and(|at| self.deleted_mms.contains(&(at + 1)));
                if found && !gone {
                    self.deleted_mms.extend(at.map(|at| at + 1));
                }
                return found && !gone;
            }
            _ => {}
        }
        let raw = field(item, "raw_contact_id");
        match op {
            "update" => self.update_contact(&raw, item),
            "delete" => {
                let before = self.contacts.len();
                self.contacts.retain(|c| c["raw_contact_id"] != raw);
                self.contacts.len() < before
            }
            "join" => self.join_contacts(item),
            _ => false,
        }
    }

    /// Sends one text, as the helper does: its answer, or the error it gives.
    fn send(&mut self, request: &Value) -> Result<Value, &'static str> {
        let (to, body) = (field(request, "to"), field(request, "body"));
        let to = to.trim();
        if to.is_empty() || body.trim().is_empty() {
            return Err("bad_request");
        }
        if self.send_denied {
            return Err("permission_denied");
        }
        let results = match self.send_results.get(to).and_then(Value::as_array) {
            Some(results) => results.iter().map(Value::as_i64).collect(),
            None => vec![Some(-1)],
        };
        let why = match results.iter().find(|r| **r != Some(-1)) {
            None => "",
            Some(None) => "no_answer",
            Some(Some(2 | 100)) => "radio_off",
            Some(Some(4)) => "no_service",
            Some(Some(5..=8 | 33)) => "refused",
            Some(Some(_)) => "failed",
        };
        let sent = results.iter().filter(|r| **r == Some(-1)).count();
        if sent > 0 {
            self.sent
                .push((to.to_string(), body, field(request, "sub_id")));
        }
        Ok(json!({"ok": true, "parts": results.len(), "sent": sent, "why": why}))
    }

    fn update_contact(&mut self, raw: &str, item: &Value) -> bool {
        let Some(remove) = ids(item, "remove") else {
            return false;
        };
        let mine: Vec<Value> = self
            .contacts
            .iter()
            .filter(|c| c["raw_contact_id"] == raw)
            .cloned()
            .collect();
        let new = item["rows"].as_array().cloned().unwrap_or_default();
        let known = |id: &String| mine.iter().any(|c| c["_id"] == *id);
        let Some(first) = mine.first().filter(|_| remove.iter().all(known)) else {
            return false;
        };
        let before = self.contacts.len();
        self.add_rows(&new, first);
        if remove.is_empty() && self.contacts.len() == before {
            return false;
        }
        self.contacts
            .retain(|c| c["raw_contact_id"] != raw || !remove.iter().any(|id| c["_id"] == *id));
        if let Some(name) = new.iter().find(|r| r["mimetype"] == NAME) {
            for row in &mut self.contacts {
                if row["raw_contact_id"] == raw {
                    row["display_name"] = field(name, "data1").into();
                }
            }
        }
        true
    }

    fn join_contacts(&mut self, item: &Value) -> bool {
        let Some(raws) = ids(item, "raw_contact_ids").filter(|i| (2..=30).contains(&i.len()))
        else {
            return false;
        };
        let of = |raw: &String| self.contacts.iter().find(|c| c["raw_contact_id"] == *raw);
        if raws.iter().any(|raw| of(raw).is_none()) {
            return false;
        }
        let shown = of(&raws[0]).map(|c| c["contact_id"].clone());
        for row in &mut self.contacts {
            if raws.iter().any(|raw| row["raw_contact_id"] == *raw) {
                row["contact_id"] = match item["apart"] == true {
                    true => row["raw_contact_id"].clone(),
                    false => shown.clone().unwrap_or_default(),
                };
            }
        }
        true
    }

    /// The helper's list of one kind, or None for a kind it does not know.
    fn list(&mut self, kind: &str) -> Option<Vec<Value>> {
        Some(match kind {
            "contacts" => {
                let mut rows = self.contacts.clone();
                for row in rows.iter_mut().filter_map(Value::as_object_mut) {
                    row.retain(|k, _| !OWN_COLUMNS.contains(&k.as_str()));
                }
                rows
            }
            "people" => self.people(),
            "calllog" => self.calls.clone(),
            "calendar" => self.events.clone(),
            "sms" => {
                let mut texts = self.sms.clone();
                for text in texts.iter_mut().filter_map(Value::as_object_mut) {
                    text.remove("_id");
                }
                texts
            }
            "texts" => self.texts(),
            "mms" => self
                .mms
                .iter()
                .enumerate()
                .filter(|(i, _)| !self.hidden_mms.contains(&(i + 1)))
                .filter(|(i, _)| !self.deleted_mms.contains(&(i + 1)))
                .map(|(i, m)| mms_item(i + 1, m))
                .collect(),
            "sims" => self.sims.clone(),
            "blocked" => self.blocked.clone(),
            "wallpaper" => self
                .wallpapers
                .iter()
                .map(|(which, file, size)| json!({"which": which, "file": file, "size": size}))
                .collect(),
            _ => return None,
        })
    }

    /// Adds one item of `kind` as the helper does; false when the helper would count it failed.
    /// `inbox` gives a pushed attachment's bytes by file name.
    fn insert(
        &mut self,
        kind: &str,
        item: &Value,
        inbox: &dyn Fn(&str) -> Option<Vec<u8>>,
    ) -> bool {
        if !item.is_object() {
            return false;
        }
        match kind {
            "contacts" => match item["rows"].as_array() {
                Some(rows) => {
                    self.add_contact_in(
                        rows,
                        (&field(item, "account_type"), &field(item, "account_name")),
                    );
                    true
                }
                None => false,
            },
            "calllog" => {
                let mut call = fields(item, &CALLS);
                call.insert("new".into(), "0".into());
                call.insert("is_read".into(), "1".into());
                self.calls.push(Value::Object(call));
                true
            }
            "calendar" => match event(item, self.zone.as_deref().unwrap_or("UTC")) {
                Some(e) => {
                    self.events.push(e);
                    true
                }
                None => false,
            },
            "sms" => {
                let mut sms = fields(item, &SMS);
                for key in ["read", "seen"] {
                    sms.entry(key).or_insert_with(|| "1".into());
                }
                // Outbox and queued texts come back as failed, so no messages app sends them again.
                if let Ok(kind) = field(item, "type").parse::<i32>() {
                    let kind = if matches!(kind, 4 | 6) { 5 } else { kind };
                    sms.insert("type".into(), kind.to_string().into());
                }
                self.sms.push(Value::Object(sms));
                true
            }
            "mms" => match mms(item, inbox) {
                Some(m) => {
                    self.mms.push(m);
                    true
                }
                None => false,
            },
            "blocked" => {
                let number = field(item, "original_number");
                if number.is_empty() {
                    return false;
                }
                self.blocked.push(json!({"original_number": number}));
                true
            }
            "wallpaper" => match inbox(&field(item, "file")) {
                Some(bytes) => {
                    self.wallpaper_set.push((field(item, "which"), bytes));
                    true
                }
                None => false,
            },
            _ => false,
        }
    }
}

/// `content query` rows, numbered from 0; "No result found." when there are none.
fn query_rows(rows: impl Iterator<Item = String>) -> String {
    let text: String = rows
        .enumerate()
        .map(|(n, row)| format!("Row: {n} {row}\n"))
        .collect();
    if text.is_empty() {
        "No result found.\n".into()
    } else {
        text
    }
}

fn or_null(text: &str) -> &str {
    if text.is_empty() { "NULL" } else { text }
}

/// A value as the helper reads it with `optString`: text as it is, anything else written out.
fn text(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// The `key` of `item` as text, or "" when it has none.
fn field(item: &Value, key: &str) -> String {
    item.get(key)
        .filter(|v| !v.is_null())
        .map(text)
        .unwrap_or_default()
}

/// The `keys` of `item` that it has, as text.
fn fields(item: &Value, keys: &[&str]) -> Map<String, Value> {
    keys.iter()
        .filter_map(|k| {
            let value = item.get(*k).filter(|v| !v.is_null())?;
            Some((k.to_string(), text(value).into()))
        })
        .collect()
}

/// A contact's photo row, its thumbnail's bytes as Base64 text.
const PHOTO: &str = "vnd.android.cursor.item/photo";
const PHOTO_BYTES: &str = "data15_base64";
/// A contact's group row, which the helper lists with its group's title.
const GROUP: &str = "vnd.android.cursor.item/group_membership";
const GROUP_TITLE: &str = "group_title";

const NAME: &str = "vnd.android.cursor.item/name";
/// What every detail row of a contact says of the contact itself.
const CONTACT_COLUMNS: [&str; 6] = [
    "contact_id",
    "raw_contact_id",
    "display_name",
    "account_type",
    "account_name",
    "read_only",
];
/// What only `people` lists.
const OWN_COLUMNS: [&str; 4] = ["_id", "account_type", "account_name", "read_only"];

/// The ids in the list `key` of an item, each once, or None when one is not a number above 0.
fn ids(item: &Value, key: &str) -> Option<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    for id in item[key].as_array().into_iter().flatten() {
        let id = text(id)
            .parse::<i64>()
            .ok()
            .filter(|id| *id > 0)?
            .to_string();
        if !out.contains(&id) {
            out.push(id);
        }
    }
    Some(out)
}

/// Whether `text` is standard Base64 with its padding, as the helper reads it.
fn is_base64(text: &str) -> bool {
    let body = text.trim_end_matches('=');
    text.len().is_multiple_of(4)
        && text.len() - body.len() <= 2
        && body
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/')
}

/// An event's reminders as the helper adds them and lists them again: minutes before the start
/// (-1 for the calendar's usual time) and method (1 an alert, unless saved as 0 to 4), each once,
/// at most five.
fn reminders(item: &Value) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    for reminder in item["reminders"].as_array().into_iter().flatten() {
        let Some(minutes) = field(reminder, "minutes")
            .parse::<i32>()
            .ok()
            .filter(|m| *m >= -1)
        else {
            continue;
        };
        let method = field(reminder, "method")
            .parse::<i32>()
            .ok()
            .filter(|m| (0..=4).contains(m))
            .unwrap_or(1);
        let kept = json!({"minutes": minutes.to_string(), "method": method.to_string()});
        if !out.contains(&kept) && out.len() < 5 {
            out.push(kept);
        }
    }
    out
}

/// A column of a contact's detail row the helper writes: `data1` to `data15` (all Android has),
/// `mimetype`, `is_primary` and `is_super_primary`.
fn contact_column(key: &str) -> bool {
    let data = key.strip_prefix("data").is_some_and(|n| {
        n.bytes().all(|b| b.is_ascii_digit())
            && !n.starts_with('0')
            && n.parse::<u8>().is_ok_and(|n| (1..=15).contains(&n))
    });
    data || matches!(key, "mimetype" | "is_primary" | "is_super_primary")
}

const DAY_MS: i64 = 86_400_000;
const HOUR_MS: i64 = 3_600_000;

/// An event as Android keeps it: a single one with an end, a repeating one with a duration.
/// Older backups lack one or the other, so each is worked out from what is there: an hour, or a
/// day for an all-day event, when neither is. `zone` is the phone's, for an event naming none.
fn event(item: &Value, zone: &str) -> Option<Value> {
    let mut e = fields(item, &EVENTS);
    let alarms = reminders(item);
    e.insert(
        "hasAlarm".into(),
        if alarms.is_empty() { "0" } else { "1" }.into(),
    );
    if !alarms.is_empty() {
        e.insert("reminders".into(), alarms.into());
    }
    let all_day = field(item, "allDay") == "1";
    // Android keeps all-day events in UTC.
    if all_day {
        e.insert("eventTimezone".into(), "UTC".into());
    }
    e.entry("eventTimezone").or_insert_with(|| zone.into());
    let start: i64 = field(item, "dtstart").parse().ok()?;
    let duration = field(item, "duration");
    let end: Option<i64> = field(item, "dtend").parse().ok();
    let length = end
        .filter(|end| *end >= start)
        .map(|end| end.wrapping_sub(start))
        .or_else(|| duration_millis(&duration))
        .unwrap_or(if all_day { DAY_MS } else { HOUR_MS });
    let repeating = ["rrule", "rdate"]
        .iter()
        .any(|k| !field(item, k).is_empty());
    e.remove("dtend");
    e.remove("duration");
    if !repeating {
        e.insert(
            "dtend".into(),
            start.wrapping_add(length).to_string().into(),
        );
    } else if !duration.is_empty() && duration_millis(&duration).is_some() {
        e.insert("duration".into(), duration.into());
    } else if all_day {
        e.insert(
            "duration".into(),
            format!("P{}D", (length / DAY_MS).max(1)).into(),
        );
    } else {
        e.insert("duration".into(), format!("P{}S", length / 1000).into());
    }
    e.insert(
        "calendar_displayName".into(),
        "Restored by Phone Backup".into(),
    );
    Some(Value::Object(e))
}

/// An RFC 2445 duration such as P1D, PT1H or P3600S in milliseconds; None if it is not one.
/// Weeks, days, hours, minutes and seconds, each at most once and in that order, with an
/// optional `T` before the hours, as the helper reads it.
fn duration_millis(text: &str) -> Option<i64> {
    let text = text.trim();
    let mut rest = text.strip_prefix('+').unwrap_or(text).strip_prefix('P')?;
    let units = ['W', 'D', 'H', 'M', 'S'];
    let mut amounts = [None::<i64>; 5];
    let (mut next, mut timed) = (0, false);
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix('T') {
            if timed || next > 2 {
                return None;
            }
            (timed, next, rest) = (true, 2, after);
            continue;
        }
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        let unit = rest[digits..].chars().next()?;
        let at = units
            .iter()
            .position(|u| *u == unit)
            .filter(|at| *at >= next)?;
        if digits == 0 {
            return None;
        }
        amounts[at] = Some(rest[..digits].parse().unwrap_or(0));
        (next, rest) = (at + 1, &rest[digits + 1..]);
    }
    if amounts.iter().all(Option::is_none) {
        return None;
    }
    let [w, d, h, m, s] = amounts.map(|a| a.unwrap_or(0));
    let days = w.wrapping_mul(7).wrapping_add(d);
    let hours = days.wrapping_mul(24).wrapping_add(h);
    let minutes = hours.wrapping_mul(60).wrapping_add(m);
    Some(minutes.wrapping_mul(60).wrapping_add(s).wrapping_mul(1000))
}

/// A picture message from an insert item, its files read from the inbox; None when one is
/// missing there, or the message has no date or no one to come from or go to.
fn mms(item: &Value, inbox: &dyn Fn(&str) -> Option<Vec<u8>>) -> Option<Mms> {
    let list = |k: &str| item[k].as_array().cloned().unwrap_or_default();
    let s = |v: &Value, k: &str| v[k].as_str().unwrap_or("").to_string();
    let addresses: Vec<(String, String)> = list("addresses")
        .iter()
        .map(|a| (s(a, "address"), s(a, "type")))
        .filter(|(a, _)| !a.is_empty() && a != "insert-address-token")
        .collect();
    s(item, "date").parse::<i64>().ok()?;
    if addresses.is_empty() {
        return None;
    }
    let mut parts = Vec::new();
    for p in list("parts") {
        let file = s(&p, "file");
        let (text, bytes) = match file.as_str() {
            "" => (s(&p, "text"), Vec::new()),
            name => (String::new(), inbox(name)?),
        };
        parts.push(Part {
            ct: s(&p, "ct"),
            cl: s(&p, "cl"),
            text,
            bytes,
        });
    }
    let msg_box = match s(item, "msg_box").as_str() {
        "4" => "5".to_string(),
        b => b.to_string(),
    };
    Some(Mms {
        date: s(item, "date"),
        msg_box,
        sub: s(item, "sub"),
        addresses,
        parts,
    })
}

/// Picture message number `id` as the helper lists it: no attachment bytes.
fn mms_item(id: usize, m: &Mms) -> Value {
    json!({
        "_id": id.to_string(),
        "date": m.date,
        "msg_box": m.msg_box,
        "sub": m.sub,
        "addresses": m.addresses.iter().map(|(a, t)| json!({"address": a, "type": t})).collect::<Vec<_>>(),
        "parts": m.parts.iter().map(|p| json!({"ct": p.ct, "cl": p.cl, "text": p.text})).collect::<Vec<_>>(),
    })
}

/// Gives the bytes of the file named in the helper's inbox on the phone, if it is there.
pub type Inbox = Box<dyn Fn(&str) -> Option<Vec<u8>> + Send>;

/// Starts the helper on this computer for one connection, checking `token` and echoing
/// `proof`, and returns its port. It works on `personal`; `inbox` gives the bytes of a file
/// pushed to its inbox on the phone.
pub fn serve(personal: Arc<Mutex<Personal>>, inbox: Inbox, token: &str, proof: &str) -> u16 {
    let server = TcpListener::bind(("127.0.0.1", 0)).expect("a free port");
    let port = server.local_addr().expect("a port").port();
    let (token, proof) = (token.to_string(), proof.to_string());
    std::thread::spawn(move || {
        let Ok((socket, _)) = server.accept() else {
            return;
        };
        // Each answer goes out in one write, at once, as the helper's buffered writer sends it.
        let _ = socket.set_nodelay(true);
        let mut lines = BufReader::new(socket.try_clone().expect("a socket"));
        let mut out = socket;
        let mut line = String::new();
        let mut greeted = false;
        while lines.read_line(&mut line).unwrap_or(0) > 0 {
            // A line that is not JSON ends the connection, before hello as after it.
            let Ok(request) = serde_json::from_str::<Value>(&line) else {
                return;
            };
            line.clear();
            let said: Vec<Value> = if greeted {
                answers(&request, &mut lock(&personal), &*inbox)
            } else {
                vec![hello(&request, &lock(&personal), &token, &proof)]
            };
            // Anything but a hello with the token first, and a bye, end the connection.
            let ends = if greeted {
                request["op"] == "bye"
            } else {
                said[0]["ok"] != true
            };
            let said: String = said.iter().map(|answer| format!("{answer}\n")).collect();
            if request["op"] == "insert"
                && std::mem::take(&mut lock(&personal).hang_up_after_insert)
            {
                return;
            }
            if out.write_all(said.as_bytes()).is_err() {
                return;
            }
            if ends {
                return;
            }
            greeted = true;
        }
    });
    port
}

/// The answer to the first line: hello with the token, or `bad_token` for anything else.
fn hello(request: &Value, personal: &Personal, token: &str, proof: &str) -> Value {
    let id = &request["id"];
    if request["op"] != "hello" || request["token"] != token {
        return with_id(id, json!({"ok": false, "error": "bad_token"}));
    }
    let mut answer = json!({"ok": true, "proto": 1, "proof": proof});
    let about = personal.about.clone().unwrap_or_else(|| {
        json!({
            "app": "0.1",
            "sdk": 34,
            "perms": {"contacts": true, "sms": true, "calllog": true, "calendar": true},
        })
    });
    for (key, value) in about.as_object().into_iter().flatten() {
        answer[key] = value.clone();
    }
    with_id(id, answer)
}

/// `answer` with the request's id, which the helper leaves out when the request has none.
fn with_id(id: &Value, mut answer: Value) -> Value {
    if !id.is_null() {
        answer["id"] = id.clone();
    }
    answer
}

fn lock(personal: &Mutex<Personal>) -> MutexGuard<'_, Personal> {
    personal.lock().unwrap_or_else(|e| e.into_inner())
}

/// The lines the helper sends back for one request after hello.
fn answers(
    request: &Value,
    personal: &mut Personal,
    inbox: &dyn Fn(&str) -> Option<Vec<u8>>,
) -> Vec<Value> {
    let id = &request["id"];
    let error = |code: &str| vec![with_id(id, json!({"ok": false, "error": code}))];
    match request["op"].as_str().unwrap_or("") {
        "bye" => vec![with_id(id, json!({"ok": true}))],
        "list" if request["kind"] == "blocked" && !personal.role.holder.is_empty() => {
            error("permission_denied")
        }
        "list" if request["kind"] == "wallpaper" && personal.wallpaper_refused => {
            error("permission_denied")
        }
        "list" => match personal.list(request["kind"].as_str().unwrap_or("")) {
            Some(items) => {
                let count = items.len();
                let mut lines: Vec<Value> = items
                    .into_iter()
                    .map(|item| with_id(id, json!({"item": item})))
                    .collect();
                lines.push(with_id(id, json!({"end": true, "count": count})));
                lines
            }
            None => error("unknown_kind"),
        },
        "insert" => {
            let kind = request["kind"].as_str().unwrap_or("");
            // Android drops messages from any app but the messages app while saying they were added.
            if matches!(kind, "sms" | "mms" | "blocked") && !personal.role.holder.is_empty() {
                return error("not_default_sms");
            }
            if !matches!(
                kind,
                "contacts" | "calllog" | "calendar" | "sms" | "mms" | "blocked" | "wallpaper"
            ) {
                return error("unknown_kind");
            }
            let items = request["items"].as_array().cloned().unwrap_or_default();
            let inserted = items
                .iter()
                .filter(|item| personal.insert(kind, item, inbox))
                .count();
            let failed = items.len() - inserted;
            personal.role.quiet |= personal.role.quiet_after_adding;
            vec![with_id(
                id,
                json!({"ok": true, "inserted": inserted, "failed": failed}),
            )]
        }
        op @ ("update" | "delete" | "join") => {
            let kind = request["kind"].as_str().unwrap_or("");
            if kind != "contacts" && !(op == "delete" && matches!(kind, "sms" | "mms")) {
                return error("unknown_kind");
            }
            if kind != "contacts" && !personal.role.holder.is_empty() {
                return error("not_default_sms");
            }
            let items = request["items"].as_array().cloned().unwrap_or_default();
            let done = items
                .iter()
                .filter(|i| personal.change(op, kind, i))
                .count();
            let failed = items.len() - done;
            vec![with_id(
                id,
                json!({"ok": true, "done": done, "failed": failed}),
            )]
        }
        "send" => match personal.send(request) {
            Ok(answer) => vec![with_id(id, answer)],
            Err(code) => error(code),
        },
        "sms_role" => vec![personal.role.answer(id)],
        _ => error("unknown_op"),
    }
}
