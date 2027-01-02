//! The Read page's model: a backup's messages, contacts, calls and calendar, ready to show.

use super::calendar::{Event, checked_events};
use super::format::{call_rows, contact_rows, who};
use super::read_data;
use super::text::{Message, calls, messages, mms_tables, names, number_key, people};
use super::time::{hold_zone, utc, when, when_ms};
use crate::backup::refused_last;
use crate::job::JobError;
use crate::library;
use crate::restore::PERSONAL;
use crate::words::or_list;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

/// One conversation on the Read page, oldest message first.
pub struct Thread {
    pub who: String,
    pub messages: Vec<Said>,
}

/// A picture message's attachments: name, and the saved file if it can be found.
pub(crate) type Files = Vec<(String, Option<PathBuf>)>;

/// One text or picture message on the Read page.
pub struct Said {
    pub when: String,
    /// Sent by the phone's owner.
    pub me: bool,
    pub text: String,
    pub files: Files,
}

/// Said on the Read page in place of a calendar that cannot be trusted.
const DAMAGED_CALENDAR: &str = "calendar.json is damaged, so the calendar is not shown.";

/// What the Read page shows. Contacts, calls and events are [title, details] rows.
pub struct Book {
    pub threads: Vec<Thread>,
    pub contacts: Vec<[String; 2]>,
    pub calls: Vec<[String; 2]>,
    pub events: Vec<[String; 2]>,
    /// Which of `restore::PERSONAL` the phone did not let the last backup read.
    pub refused: [bool; 4],
    /// Why a part is left out, such as a damaged calendar.json; None when nothing is.
    pub note: Option<String>,
}

/// Reads a backup's messages, contacts, calls and calendar for the Read page, as the backup was
/// right after run `version` (None: the latest). Newest come first, contacts by name. Only reads.
pub fn book_as_of(root: &Path, version: Option<&str>) -> Result<Book, JobError> {
    let version = version.map(|name| library::as_of(root, name)).transpose()?;
    let _zone = hold_zone();
    let read = |name: &str| -> Result<String, JobError> {
        let Some(path) = library::file_in(root, version.as_ref(), &format!("data/{name}")) else {
            return Ok(String::new());
        };
        Ok(read_data(root, &path)?.unwrap_or_default())
    };
    let people = people(&read("contacts.txt")?);
    let names = names(&people);

    let mut all: Vec<(String, Message, Files)> = messages(&read("sms.txt")?, &names)
        .into_iter()
        .map(|m| (number_key(&m.1), m, Vec::new()))
        .chain(
            picture_messages(root, version.as_ref(), &read("mms.txt")?, &names)
                .into_iter()
                .map(|(m, files)| (number_key(&m.1), m, files)),
        )
        .collect();
    all.sort_by(|a, b| (&a.0, a.1.0).cmp(&(&b.0, b.1.0)));
    let mut threads: Vec<(i64, Thread)> = Vec::new();
    let mut rows = all.into_iter().peekable();
    while let Some((key, message, files)) = rows.next() {
        let mut chat = vec![(message, files)];
        while rows.peek().is_some_and(|(k, _, _)| k == &key) {
            if let Some((_, message, files)) = rows.next() {
                chat.push((message, files));
            }
        }
        let Some((last, _)) = chat.last() else {
            continue;
        };
        let (at, who) = (
            last.0,
            match who(&last.1, &last.2) {
                w if w.is_empty() => "Unknown number".to_string(),
                w => w,
            },
        );
        let messages = chat
            .into_iter()
            .map(|((ms, _, _, me, text), files)| Said {
                when: when_ms(ms),
                me,
                text,
                files,
            })
            .collect();
        threads.push((at, Thread { who, messages }));
    }
    threads.sort_by_key(|t| std::cmp::Reverse(t.0));
    let threads: Vec<Thread> = threads.into_iter().map(|t| t.1).collect();

    let mut contacts: Vec<[String; 2]> = contact_rows(&people)
        .map(|[name, numbers, emails]| {
            let details = [numbers, emails]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("; ");
            if name.is_empty() {
                [details, String::new()]
            } else {
                [name, details]
            }
        })
        .collect();
    contacts.sort_by_cached_key(|c| c[0].to_lowercase());

    let mut calls = calls(&read("call_log.txt")?, &names);
    calls.sort_by_cached_key(|c| std::cmp::Reverse(c[2].parse::<i64>().unwrap_or(0)));
    let calls: Vec<[String; 2]> = call_rows(&calls)
        .map(|[date, number, name, kind, duration]| {
            let title = match who(&number, &name) {
                w if w.is_empty() => "Private number".to_string(),
                w => w,
            };
            [title, format!("{date}, {kind}, {duration}")]
        })
        .collect();

    let json = read("calendar.json")?;
    let text = read("calendar.txt")?;
    // As in an export: without a calendar.json that fits, deleted and cancelled events cannot
    // be told apart, so none are shown.
    let events = checked_events(&text, Some(&json));
    let note = events.is_none().then(|| DAMAGED_CALENDAR.to_string());
    let mut events = events.unwrap_or_default();
    events.retain(|e| !e.hidden);
    events.sort_by_cached_key(|e| std::cmp::Reverse(e.start.parse::<i64>().unwrap_or(0)));
    let events: Vec<[String; 2]> = events.iter().map(event_row).collect();

    // An older version is not what that report tells of.
    let refused = match version {
        None => refused_last(root),
        Some(_) => [false; 4],
    };
    if threads.is_empty() && contacts.is_empty() && calls.is_empty() && events.is_empty() {
        let kinds = PERSONAL.iter().zip(refused).filter(|(_, refused)| *refused);
        let kinds: Vec<String> = kinds.map(|(kind, _)| kind.to_lowercase()).collect();
        let why = note.unwrap_or_else(|| match kinds.is_empty() {
            true => "This backup has no messages, contacts, calls or calendar to read.".into(),
            false => format!(
                "This backup has nothing to read: the phone did not allow reading {}.",
                or_list(&kinds)
            ),
        });
        return Err(why.into());
    }
    Ok(Book {
        threads,
        contacts,
        calls,
        events,
        refused,
        note,
    })
}

/// Picture messages from mms.txt, which holds three lists, as of run `version` (None: the
/// latest). Attachments are saved as `data/mms/<part id>_<name>`; backups from before part ids
/// were saved give names without files. In a backup that lists its attachments, a file saved
/// for another message is never shown as this one's: the attachment's name then says it was
/// not saved.
pub(crate) fn picture_messages(
    root: &Path,
    version: Option<&library::AsOf>,
    text: &str,
    names: &BTreeMap<String, String>,
) -> Vec<(Message, Files)> {
    let Some((list, part_rows, address_rows)) = mms_tables(text) else {
        return Vec::new();
    };
    let (saved, listed) = crate::backup::saved_attachments(root, version);

    // Parts and addresses by message, so each message finds its own at once.
    let mut parts_of: HashMap<&str, Vec<&[String; 5]>> = HashMap::new();
    for p in &part_rows {
        parts_of.entry(p[1].as_str()).or_default().push(p);
    }
    let mut people_of: HashMap<&str, Vec<&[String; 3]>> = HashMap::new();
    for a in &address_rows {
        if !a[1].is_empty() && a[1] != "insert-address-token" {
            people_of.entry(a[0].as_str()).or_default().push(a);
        }
    }
    list.iter()
        .map(|m| {
            // Box 1 is received; the others are from the owner. These dates are in seconds.
            let me = m[2] != "1";
            let ms = m[1].parse::<i64>().unwrap_or(0).saturating_mul(1000);
            let parts = parts_of.get(m[0].as_str()).map_or(&[][..], Vec::as_slice);
            let text: Vec<&str> = parts
                .iter()
                .filter(|p| p[2] == "text/plain")
                .map(|p| p[4].as_str())
                .collect();
            let text = match text.join("\n") {
                t if t.is_empty() => m[3].clone(),
                t => t,
            };
            let files = parts
                .iter()
                .filter(|p| !["", "text/plain", "application/smil"].contains(&p[2].as_str()))
                .map(|p| {
                    let name = if p[3].is_empty() { "Attachment" } else { &p[3] };
                    let file = saved
                        .get(&p[0])
                        .filter(|f| f.fits(&p[0], &p[1], &m[1], &p[3]))
                        .map(|f| f.at.clone());
                    match file {
                        None if listed => (format!("{name} (not saved)"), None),
                        file => (name.to_string(), file),
                    }
                })
                .collect();
            // Address type 137 is the sender, 151 a recipient; "No result found." can follow it.
            // shortcut: a group message files under one person, until the page shows group chats.
            let want = if me { "151" } else { "137" };
            let people = people_of.get(m[0].as_str()).map_or(&[][..], Vec::as_slice);
            let number = people
                .iter()
                .find(|a| a[2].starts_with(want))
                .or(people.first())
                .map_or(String::new(), |a| a[1].clone());
            let name = names.get(&number_key(&number)).cloned().unwrap_or_default();
            ((ms, number, name, me, text), files)
        })
        .collect()
}

/// [title, "2026-10-31 14:05, place, Repeats, description"], on one line.
pub(crate) fn event_row(e: &Event) -> [String; 2] {
    // All-day events are stored as UTC midnights, so local time could show the day before.
    let start = if e.all_day {
        e.start.parse().ok().and_then(utc).map_or_else(
            || when(&e.start),
            |[y, m, d, ..]| format!("{y}-{m:02}-{d:02}, all day"),
        )
    } else {
        when(&e.start)
    };
    let about = e.about.split_whitespace().collect::<Vec<_>>().join(" ");
    let repeats = if e.rrule.is_empty() { "" } else { "Repeats" };
    let details = [start.as_str(), &e.place, repeats, &about]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(", ");
    let title = if e.title.is_empty() {
        "No title"
    } else {
        &e.title
    };
    [title.to_string(), details]
}
