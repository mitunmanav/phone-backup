//! A stand-in for Phone Backup Helper, the Android app that reads and adds contacts, calls,
//! calendar events and messages. It answers the helper's line protocol (docs/android-design.md
//! section 3) on this computer, the way `companion/.../BridgeService.kt` does, and keeps the
//! phone's personal data in memory. Unless a test says otherwise it is already the phone's
//! messages app, so a messages restore never waits for a tap; `Role` plays the user who answers
//! the phone's messages-app screens.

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
    /// The helper adds the next batch, then hangs up without answering, as when the wait for
    /// its answer runs out.
    pub hang_up_after_insert: bool,
    pub role: Role,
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
    /// Each screen the phone was asked to open: "ask" or "default apps".
    pub screens: Vec<String>,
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
            return json!({"id": id, "ok": false, "error": "busy"});
        }
        let helper = self.holder.is_empty();
        json!({
            "id": id,
            "ok": true,
            "default": helper,
            "package": if helper { "org.phonebackup.companion" } else { "" },
            "name": if helper { "Phone Backup Helper" } else { self.holder.as_str() },
            "request": self.answer,
        })
    }
}

impl Personal {
    /// Adds a contact made of `rows` (`{"mimetype", "data1"...}`) as one new contact, its name
    /// taken from its name row, else its first detail, as Android shows it.
    pub fn add_contact(&mut self, rows: &[Value]) {
        self.next_contact += 1;
        let id = self.next_contact.to_string();
        let name = rows
            .iter()
            .find(|r| r["mimetype"] == "vnd.android.cursor.item/name")
            .or(rows.first())
            .and_then(|r| r["data1"].as_str())
            .unwrap_or("")
            .to_string();
        for row in rows {
            let mut data = Map::new();
            data.insert("contact_id".into(), id.clone().into());
            data.insert("raw_contact_id".into(), id.clone().into());
            data.insert("display_name".into(), name.clone().into());
            for (key, value) in row.as_object().into_iter().flatten() {
                if key == "mimetype" || key.starts_with("data") || key.starts_with("is_") {
                    data.insert(key.clone(), value.clone());
                }
            }
            self.contacts.push(Value::Object(data));
        }
    }

    /// The `content query` text of picture messages that backup reads: messages, then
    /// `Parts:`, then `Addresses:` with one query for each message.
    pub fn mms_text(&self) -> String {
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
        text += "\nAddresses:\n";
        for (i, m) in self.mms.iter().enumerate() {
            text += &query_rows(
                m.addresses
                    .iter()
                    .map(|(a, t)| format!("msg_id={}, address={a}, type={t}", i + 1)),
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

    /// The helper's list of one kind, or None for a kind it does not know.
    fn list(&self, kind: &str) -> Option<Vec<Value>> {
        Some(match kind {
            "contacts" => self.contacts.clone(),
            "calllog" => self.calls.clone(),
            "calendar" => self.events.clone(),
            "sms" => self.sms.clone(),
            "mms" => self.mms.iter().map(mms_item).collect(),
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
        match kind {
            "contacts" => match item["rows"].as_array() {
                Some(rows) => {
                    self.add_contact(rows);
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
            "calendar" => match event(item) {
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
                if matches!(item["type"].as_str(), Some("4" | "6")) {
                    sms.insert("type".into(), "5".into());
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

/// The `keys` of `item` that it has, as text.
fn fields(item: &Value, keys: &[&str]) -> Map<String, Value> {
    keys.iter()
        .filter_map(|k| Some((k.to_string(), item[*k].as_str()?.into())))
        .collect()
}

/// An event as Android keeps it: a single one with an end, a repeating one with a duration.
fn event(item: &Value) -> Option<Value> {
    let mut e = fields(item, &EVENTS);
    let start: i64 = item["dtstart"].as_str()?.parse().ok()?;
    let all_day = item["allDay"] == "1";
    let end: Option<i64> = item["dtend"].as_str().and_then(|t| t.parse().ok());
    let length = end
        .filter(|end| *end >= start)
        .map_or(if all_day { 86_400_000 } else { 3_600_000 }, |end| {
            end - start
        });
    let repeating = ["rrule", "rdate"]
        .iter()
        .any(|k| item[*k].as_str().is_some_and(|t| !t.is_empty()));
    e.remove("dtend");
    if repeating {
        e.entry("duration")
            .or_insert_with(|| format!("P{}S", length / 1000).into());
    } else {
        e.remove("duration");
        e.insert("dtend".into(), (start + length).to_string().into());
    }
    e.insert(
        "calendar_displayName".into(),
        "Restored by Phone Backup".into(),
    );
    e.insert("hasAlarm".into(), "0".into());
    Some(Value::Object(e))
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

/// A picture message as the helper lists it: no attachment bytes.
fn mms_item(m: &Mms) -> Value {
    json!({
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
        while lines.read_line(&mut line).unwrap_or(0) > 0 {
            let request: Value = serde_json::from_str(&line).unwrap_or_default();
            line.clear();
            let said: String = answers(&request, &mut lock(&personal), &*inbox, &token, &proof)
                .iter()
                .map(|answer| format!("{answer}\n"))
                .collect();
            if request["op"] == "insert" && lock(&personal).hang_up_after_insert {
                return;
            }
            if out.write_all(said.as_bytes()).is_err() {
                return;
            }
        }
    });
    port
}

fn lock(personal: &Mutex<Personal>) -> MutexGuard<'_, Personal> {
    personal.lock().unwrap_or_else(|e| e.into_inner())
}

/// The lines the helper sends back for one request.
fn answers(
    request: &Value,
    personal: &mut Personal,
    inbox: &dyn Fn(&str) -> Option<Vec<u8>>,
    token: &str,
    proof: &str,
) -> Vec<Value> {
    let id = &request["id"];
    let error = |code: &str| vec![json!({"id": id, "ok": false, "error": code})];
    match request["op"].as_str().unwrap_or("") {
        "hello" if request["token"] == token => {
            vec![json!({"id": id, "ok": true, "proto": 1, "proof": proof})]
        }
        "hello" => error("bad_token"),
        "list" => match personal.list(request["kind"].as_str().unwrap_or("")) {
            Some(items) => {
                let count = items.len();
                let mut lines: Vec<Value> = items
                    .into_iter()
                    .map(|item| json!({"id": id, "item": item}))
                    .collect();
                lines.push(json!({"id": id, "end": true, "count": count}));
                lines
            }
            None => error("unknown_kind"),
        },
        "insert" => {
            let kind = request["kind"].as_str().unwrap_or("");
            let items = request["items"].as_array().cloned().unwrap_or_default();
            let inserted = items
                .iter()
                .filter(|item| personal.insert(kind, item, inbox))
                .count();
            let failed = items.len() - inserted;
            personal.role.quiet |= personal.role.quiet_after_adding;
            vec![json!({"id": id, "ok": true, "inserted": inserted, "failed": failed})]
        }
        "sms_role" => vec![personal.role.answer(id)],
        _ => error("unknown_op"),
    }
}
