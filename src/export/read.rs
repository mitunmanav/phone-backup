//! The Read page's model: a backup's messages, contacts, calls and calendar, ready to show.

use super::format::{call_rows, contact_rows, who};
use super::text::{
    EVENT_KEYS, Message, calls, messages, mms_files, mms_tables, names, number_key, people, rows,
};
use super::time::{time, when};
use crate::{library, store};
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

/// What the Read page shows. Contacts, calls and events are [title, details] rows.
pub struct Book {
    pub threads: Vec<Thread>,
    pub contacts: Vec<[String; 2]>,
    pub calls: Vec<[String; 2]>,
    pub events: Vec<[String; 2]>,
}

/// Reads a backup's messages, contacts, calls and calendar for the Read page, as the backup was
/// right after run `version` (None: the latest). Newest come first, contacts by name. Only reads.
pub fn book_as_of(root: &Path, version: Option<&str>) -> Result<Book, String> {
    let read = |name: &str| {
        library::file_as_of(root, version, &format!("data/{name}"))
            .and_then(|p| store::read_text(&p))
            .unwrap_or_default()
    };
    let people = people(&read("contacts.txt"));
    let names = names(&people);

    let mut all: Vec<(Message, Files)> = messages(&read("sms.txt"), &names)
        .into_iter()
        .map(|m| (m, Vec::new()))
        .collect();
    all.extend(picture_messages(root, &read("mms.txt"), &names));
    all.sort_by_key(|(m, _)| (number_key(&m.1), m.0));
    let mut threads: Vec<(i64, Thread)> = all
        .chunk_by(|a, b| number_key(&a.0.1) == number_key(&b.0.1))
        .map(|chat| {
            let last = &chat[chat.len() - 1].0;
            let who = match who(&last.1, &last.2) {
                w if w.is_empty() => "Unknown number".to_string(),
                w => w,
            };
            let messages = chat
                .iter()
                .map(|((ms, _, _, me, text), files)| Said {
                    when: when(&ms.to_string()),
                    me: *me,
                    text: text.clone(),
                    files: files.clone(),
                })
                .collect();
            (last.0, Thread { who, messages })
        })
        .collect();
    threads.sort_by_key(|t| std::cmp::Reverse(t.0));
    let threads: Vec<Thread> = threads.into_iter().map(|t| t.1).collect();

    let mut contacts: Vec<[String; 2]> = contact_rows(&people)
        .map(|c| {
            let details = [c[1].as_str(), c[2].as_str()]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("; ");
            if c[0].is_empty() {
                [details, String::new()]
            } else {
                [c[0].clone(), details]
            }
        })
        .collect();
    contacts.sort_by_key(|c| c[0].to_lowercase());

    let mut calls = calls(&read("call_log.txt"), &names);
    calls.sort_by_key(|c| std::cmp::Reverse(c[2].parse::<i64>().unwrap_or(0)));
    let calls: Vec<[String; 2]> = call_rows(&calls)
        .map(|c| {
            let title = match who(&c[1], &c[2]) {
                w if w.is_empty() => "Private number".to_string(),
                w => w,
            };
            [title, format!("{}, {}, {}", c[0], c[3], c[4])]
        })
        .collect();

    let mut events = rows(&read("calendar.txt"), &EVENT_KEYS);
    events.sort_by_key(|e| std::cmp::Reverse(e[1].parse::<i64>().unwrap_or(0)));
    let events: Vec<[String; 2]> = events.iter().map(|e| event_row(e)).collect();

    if threads.is_empty() && contacts.is_empty() && calls.is_empty() && events.is_empty() {
        return Err("This backup has no messages, contacts, calls or calendar to read.".into());
    }
    Ok(Book {
        threads,
        contacts,
        calls,
        events,
    })
}

/// Picture messages from mms.txt, which holds three lists. Attachments are saved as
/// `data/mms/<part id>_<name>`; backups from before part ids were saved give names without files.
pub(crate) fn picture_messages(
    root: &Path,
    text: &str,
    names: &BTreeMap<String, String>,
) -> Vec<(Message, Files)> {
    let Some((list, part_rows, address_rows)) = mms_tables(text) else {
        return Vec::new();
    };
    let saved = mms_files(root);

    // Parts and addresses by message, so each message finds its own at once.
    let mut parts_of: HashMap<&str, Vec<&Vec<String>>> = HashMap::new();
    for p in &part_rows {
        parts_of.entry(p[1].as_str()).or_default().push(p);
    }
    let mut people_of: HashMap<&str, Vec<&Vec<String>>> = HashMap::new();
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
                    (name.to_string(), saved.get(&p[0]).cloned())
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
pub(crate) fn event_row(e: &[String]) -> [String; 2] {
    let [title, start, _, all_day, place, about, rrule] = e else {
        return Default::default();
    };
    // All-day events are stored as UTC midnights, so local time could show the day before.
    let date = start
        .parse()
        .ok()
        .and_then(|ms| time(ms, false))
        .filter(|_| all_day == "1");
    let start = date.map_or(when(start), |[y, m, d, ..]| {
        format!("{y}-{m:02}-{d:02}, all day")
    });
    let about = about.split_whitespace().collect::<Vec<_>>().join(" ");
    let repeats = if rrule.is_empty() { "" } else { "Repeats" };
    let details = [start.as_str(), place, repeats, &about]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(", ");
    let title = if title.is_empty() { "No title" } else { title };
    [title.to_string(), details]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::export::{EXPORTS, export};
    use std::fs;

    #[test]
    fn reads_a_backup_for_the_read_page() {
        let root = std::env::temp_dir().join(format!("pb-book-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let data = root.join("data");
        fs::create_dir_all(&data).unwrap();
        assert!(book_as_of(&root, None).is_err());
        fs::write(
            data.join("contacts.txt"),
            "Row: 0 contact_id=1, mimetype=vnd.android.cursor.item/phone_v2, display_name=zed, data1=+91 98765 43210\n\
             Row: 1 contact_id=2, mimetype=vnd.android.cursor.item/email_v2, display_name=Ann, data1=a@b.c\n",
        )
        .unwrap();
        fs::write(
            data.join("sms.txt"),
            "Row: 0 address=VM-HDFCBK, date=3000, type=1, body=Paid\n\
             Row: 1 address=AX-AMAZON, date=1000, type=1, body=Sale\n\
             Row: 2 address=+919876543210, date=2000, type=2, body=Hi\n\
             Row: 3 address=09876543210, date=1500, type=1, body=Hello\nthere\n",
        )
        .unwrap();
        fs::write(
            data.join("call_log.txt"),
            "Row: 0 number=NULL, name=NULL, date=1000, duration=0, type=3\n\
             Row: 1 number=+919876543210, name=NULL, date=2000, duration=61, type=1\n",
        )
        .unwrap();
        let start = 1_767_225_600_000i64;
        fs::write(
            data.join("calendar.txt"),
            format!("Row: 0 title=Old, dtstart=1000, dtend=NULL, allDay=0, eventLocation=NULL, description=NULL, rrule=NULL\n\
                     Row: 1 title=NULL, dtstart={start}, dtend=NULL, allDay=1, eventLocation=Home, description=Line\nmore, rrule=FREQ=YEARLY\n"),
        )
        .unwrap();
        let b = book_as_of(&root, None).unwrap();
        // Senders with no digits stay apart, and the newest conversation comes first.
        let who: Vec<_> = b.threads.iter().map(|t| t.who.as_str()).collect();
        assert_eq!(who, ["VM-HDFCBK", "zed (+919876543210)", "AX-AMAZON"]);
        // The same number written two ways is one conversation, oldest message first.
        let chat = &b.threads[1].messages;
        assert_eq!((chat[0].me, chat[0].text.as_str()), (false, "Hello\nthere"));
        assert_eq!((chat[1].me, chat[1].text.as_str()), (true, "Hi"));
        assert_eq!(b.contacts[0], ["Ann", "a@b.c"]);
        assert_eq!(b.contacts[1], ["zed", "+91 98765 43210"]);
        assert!(b.calls[0][0].starts_with("zed"));
        assert!(b.calls[0][1].ends_with(", Incoming, 1:01"));
        assert_eq!(b.calls[1][0], "Private number");
        assert_eq!(b.events[0][0], "No title");
        assert!(!b.events[0][1].contains('\n'));
        assert!(b.events[0][1].ends_with(", Home, Repeats, Line more"));
        assert_eq!(b.events[1][0], "Old");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn reads_picture_messages() {
        let root = std::env::temp_dir().join(format!("pb-book-mms-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let data = root.join("data");
        fs::create_dir_all(data.join("mms")).unwrap();
        fs::write(data.join("mms").join("9_pic.jpg"), "x").unwrap();
        fs::write(
            data.join("sms.txt"),
            "Row: 0 address=+919876543210, date=2000000, type=1, body=Later\n",
        )
        .unwrap();
        let mms = "Row: 0 _id=1, date=1000, msg_box=1, sub=NULL\n\
                   Row: 1 _id=2, date=3000, msg_box=2, sub=Trip\n\
                   \nParts:\n\
                   Row: 0 _id=8, mid=1, ct=application/smil, cl=NULL, text=<smil/>\n\
                   Row: 1 _id=9, mid=1, ct=image/jpeg, cl=pic.jpg, text=NULL\n\
                   Row: 2 _id=10, mid=1, ct=text/plain, cl=NULL, text=Two\nlines\n\
                   Row: 3 _id=11, mid=2, ct=video/mp4, cl=NULL, text=NULL\n\
                   \nAddresses:\n\
                   Row: 0 msg_id=1, address=+919876543210, type=137\n\
                   Row: 1 msg_id=1, address=+1000, type=151\n\
                   No result found.\n\
                   Row: 0 msg_id=2, address=insert-address-token, type=137\n\
                   Row: 1 msg_id=2, address=+919876543210, type=151\n";
        fs::write(data.join("mms.txt"), mms.replace('\n', "\r\n")).unwrap();
        let b = book_as_of(&root, None).unwrap();
        // Dates in seconds sort among text messages in ms, in one conversation with the texts.
        assert_eq!(b.threads.len(), 1);
        let chat = &b.threads[0].messages;
        assert_eq!(chat.len(), 3);
        assert_eq!(chat[0].text, "Two\nlines");
        assert!(!chat[0].me);
        assert_eq!(chat[0].files.len(), 1);
        assert_eq!(chat[0].files[0].0, "pic.jpg");
        assert!(chat[0].files[0].1.as_ref().unwrap().ends_with("9_pic.jpg"));
        assert_eq!(chat[1].text, "Later");
        // No text: the subject shows. Not saved: the name shows without a file.
        assert_eq!(chat[2].text, "Trip");
        assert!(chat[2].me);
        assert_eq!(chat[2].files, [("Attachment".to_string(), None)]);
        // The export lists picture messages too, naming each attachment.
        export(&root, &|_| {}).unwrap();
        let txt = fs::read_to_string(root.join(EXPORTS).join("messages.txt")).unwrap();
        assert!(
            txt.contains("Them: Two\r\n    lines\r\n    [pic.jpg]\r\n"),
            "{txt}"
        );
        assert!(txt.contains("Me: Trip\r\n    [Attachment]\r\n"), "{txt}");
        assert_eq!(
            txt.matches(" Them: ").count() + txt.matches(" Me: ").count(),
            3
        );

        // A backup from before part ids were saved still reads, without the file.
        let old = mms
            .replace("_id=8, mid", "mid")
            .replace("_id=9, mid", "mid");
        let old = old
            .replace("_id=10, mid", "mid")
            .replace("_id=11, mid", "mid");
        fs::write(data.join("mms.txt"), old).unwrap();
        let b = book_as_of(&root, None).unwrap();
        assert_eq!(
            b.threads[0].messages[0].files,
            [("pic.jpg".to_string(), None)]
        );
        let _ = fs::remove_dir_all(&root);
    }
}
