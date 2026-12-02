//! Turns a backup's contacts, call history, messages and calendar into files other programs
//! open (CSV, HTML, TXT, ICS), and sorts its photos and videos into year and month folders.
//! Reads the backup; writes only inside its `exports` folder.

mod calendar;
mod format;
mod photos;
mod read;
mod text;
mod time;

pub use read::{Book, Said, Thread, book_as_of};
pub use text::{Person, people, rows};

pub(crate) use photos::sort_photos;
#[cfg(test)]
pub(crate) use photos::sort_photos_for_test;
pub(crate) use text::{EVENT_KEYS, mms_files, mms_tables, number_key};

use crate::job::Msg;
use crate::words::files;
use crate::{job, password, store};
use calendar::ics;
use format::{
    calls_csv, calls_html, contacts_csv, contacts_html, messages_csv, messages_html, messages_txt,
};
use read::picture_messages;
use std::fs;
use std::path::Path;
use std::sync::atomic::Ordering;
use text::{calls, messages, names};

/// The folder inside a backup that exports go to.
pub const EXPORTS: &str = "exports";

/// Writes every export the backup has data for into `<root>/exports` and says what was made.
pub fn export(root: &Path, report: &dyn Fn(Msg)) -> Result<String, String> {
    let out = root.join(EXPORTS);
    fs::create_dir_all(&out).map_err(|e| format!("Cannot create {}: {e}", out.display()))?;
    let read = |name: &str| store::read_text(&root.join("data").join(name));
    let write = |name: &str, text: String| {
        fs::write(out.join(name), text).map_err(|e| format!("Cannot write {name}: {e}"))
    };
    let mut made = Vec::new();

    report(Msg::Status(
        "Exporting contacts, calls and messages…".into(),
    ));
    let contacts = read("contacts.txt").map(|t| people(&t)).unwrap_or_default();
    if !contacts.is_empty() {
        write("contacts.csv", contacts_csv(&contacts))?;
        write("contacts.html", contacts_html(&contacts))?;
        made.push("contacts");
    }
    let names = names(&contacts);
    // Like contacts, data with no rows makes no file.
    let calls = read("call_log.txt")
        .map(|t| calls(&t, &names))
        .unwrap_or_default();
    if !calls.is_empty() {
        write("calls.csv", calls_csv(&calls))?;
        write("calls.html", calls_html(&calls))?;
        made.push("call history");
    }
    let mut messages = read("sms.txt")
        .map(|t| messages(&t, &names))
        .unwrap_or_default();
    // Picture and group messages, with each attachment named in brackets; the files are in data/mms.
    let pictures = read("mms.txt").map(|t| picture_messages(root, &t, &names));
    messages.extend(
        pictures
            .into_iter()
            .flatten()
            .map(|((ms, number, name, me, text), files)| {
                let lines =
                    std::iter::once(text).chain(files.into_iter().map(|(f, _)| format!("[{f}]")));
                let text = lines
                    .filter(|l| !l.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n");
                (ms, number, name, me, text)
            }),
    );
    messages.sort_by_key(|m| (number_key(&m.1), m.0));
    if !messages.is_empty() {
        write("messages.csv", messages_csv(&messages))?;
        write("messages.html", messages_html(&messages))?;
        write("messages.txt", messages_txt(&messages))?;
        made.push("messages");
    }
    // Backups from before the calendar was saved have no calendar.txt.
    let events = read("calendar.txt")
        .map(|t| rows(&t, &EVENT_KEYS))
        .unwrap_or_default();
    if !events.is_empty() {
        write("calendar.ics", ics(&events))?;
        made.push("calendar");
    }

    let photos = sort_photos(root, &out.join("photos"), report)?;
    if job::STOP.load(Ordering::Relaxed) {
        return Err(format!(
            "You stopped the export. {} sorted so far are in the exports folder.",
            files(photos)
        ));
    }
    if photos > 0 {
        made.push("photos and videos");
    }
    match made.len() {
        0 => Err(
            "This backup has no contacts, calls, messages, calendar or photos to export.".into(),
        ),
        _ => {
            let mut said = format!("Exported {} to {}.", made.join(", "), out.display());
            if password::has_password(root) {
                said += " Exports are ordinary files: the backup's password does not protect them.";
            }
            Ok(said)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::read::book_as_of;
    use super::*;
    use crate::{password, store};

    const NASTY: &str = "Hi, \"you\"\nline two 😀 <script>alert(1)</script> & done";

    #[test]
    fn exports_a_whole_backup() {
        let root = std::env::temp_dir().join(format!("pb-export-all-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let data = root.join("data");
        fs::create_dir_all(&data).unwrap();
        fs::create_dir_all(root.join("files")).unwrap();
        fs::write(
            data.join("contacts.txt"),
            "Row: 0 contact_id=1, mimetype=vnd.android.cursor.item/phone_v2, display_name=Ann \"A\" Lee, data1=+1 555 0100\n",
        )
        .unwrap();
        fs::write(
            data.join("call_log.txt"),
            "Row: 0 number=+15550100, name=NULL, date=1767225600000, duration=61, type=1\n",
        )
        .unwrap();
        fs::write(
            data.join("sms.txt"),
            format!("Row: 0 address=+15550100, date=1767225600000, type=1, body={NASTY}\nRow: 1 address=+15550100, date=1767225660000, type=2, body=Ok 👍\n"),
        )
        .unwrap();
        // The phone answers "No result found." for an empty calendar.
        fs::write(data.join("calendar.txt"), "No result found.\n").unwrap();
        let said = export(&root, &|_| {}).unwrap();
        assert!(said.starts_with("Exported contacts, call history, messages to "));
        let out = root.join(EXPORTS);
        for name in [
            "contacts.csv",
            "contacts.html",
            "calls.csv",
            "calls.html",
            "messages.csv",
            "messages.html",
            "messages.txt",
        ] {
            assert!(out.join(name).is_file(), "{name}");
        }
        // An empty calendar makes no calendar file.
        assert!(!out.join("calendar.ics").exists());
        assert!(
            fs::read_to_string(out.join("messages.txt"))
                .unwrap()
                .contains("== Ann \"A\" Lee (+15550100) ==")
        );
        assert!(
            fs::read_to_string(out.join("calls.csv"))
                .unwrap()
                .contains(",'+15550100,\"Ann \"\"A\"\" Lee\",Incoming,1:01")
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn reads_and_exports_a_protected_backup() {
        let root = std::env::temp_dir().join(format!("pb-book-sealed-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let data = root.join("data");
        fs::create_dir_all(data.join("mms")).unwrap();
        password::set_password(&root, "pw", password::Scope::Data).unwrap();
        let sms = "Row: 0 address=+15550100, date=1767225600000, type=1, body=Secret hello\n";
        store::write_file(&root, &data.join("sms.txt"), sms.as_bytes()).unwrap();
        let mms = "Row: 0 _id=7, date=1767225600, msg_box=1, sub=NULL\n\nParts:\nRow: 0 _id=9, mid=7, ct=image/jpeg, cl=pic.jpg, text=NULL\n\nAddresses:\nRow: 0 msg_id=7, address=+15550100, type=137\n";
        store::write_file(&root, &data.join("mms.txt"), mms.as_bytes()).unwrap();
        store::write_file(&root, &data.join("mms").join("9_pic.jpg"), b"jpeg bytes").unwrap();
        assert!(!data.join("sms.txt").exists());

        let book = book_as_of(&root, None).unwrap();
        let said: Vec<&str> = book.threads[0]
            .messages
            .iter()
            .map(|m| m.text.as_str())
            .collect();
        assert!(said.contains(&"Secret hello"), "{said:?}");
        // The attachment is found sealed, and opens as a plain copy outside the backup.
        let file = book.threads[0]
            .messages
            .iter()
            .flat_map(|m| m.files.iter())
            .find_map(|f| f.1.clone())
            .unwrap();
        assert!(store::is_sealed(&file));
        let copy = store::open_copy(&file).unwrap();
        assert!(!copy.starts_with(&root));
        assert_eq!(fs::read(&copy).unwrap(), b"jpeg bytes");
        assert_eq!(copy.file_name().unwrap(), "9_pic.jpg");

        let said = export(&root, &|_| {}).unwrap();
        assert!(said.contains("password does not protect them"), "{said}");
        let txt = fs::read_to_string(root.join(EXPORTS).join("messages.txt")).unwrap();
        assert!(txt.contains("Secret hello"));

        password::forget(&root);
        assert!(book_as_of(&root, None).is_err());
        let _ = fs::remove_dir_all(&root);
    }
}
