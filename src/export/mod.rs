//! Turns a backup's contacts, call history, messages and calendar into files other programs
//! open (CSV, HTML, TXT, ICS), and sorts its photos and videos into year and month folders.
//! Reads the backup; writes only inside its `exports` folder.

// Numbers and places in this module come from a phone or a backup, which can hold anything:
// arithmetic that could overflow and indexing that could panic are refused here.
#![cfg_attr(
    not(test),
    warn(
        clippy::arithmetic_side_effects,
        clippy::indexing_slicing,
        clippy::cast_possible_truncation
    )
)]

mod calendar;
mod format;
mod photos;
mod read;
mod text;
pub(crate) mod time;

pub use read::{Book, Said, Thread, book_as_of};
pub use text::{Person, people, rows};

pub(crate) use calendar::duration_ms;
#[cfg(feature = "fuzzing")]
#[doc(hidden)]
pub use calendar::fuzz_calendar;
#[cfg(feature = "fuzzing")]
#[doc(hidden)]
pub use photos::fuzz_heif;
#[cfg(test)]
pub(crate) use photos::sort_photos_for_test;
pub(crate) use text::{EVENT_KEYS, mms_tables, number_key, records};

use crate::job::{JobError, Msg};
use crate::words::files;
use crate::{disk, job, password, store};
use format::{
    calls_csv, calls_html, contacts_csv, contacts_html, messages_csv, messages_html, messages_txt,
};
use read::picture_messages;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;
use text::{Message, calls, messages, names, number_key_sorted};

/// The folder inside a backup that exports go to.
pub const EXPORTS: &str = "exports";

/// The files each kind of export makes, and what the message calls that kind.
const KINDS: [(&str, &[&str]); 4] = [
    ("contacts", &["contacts.csv", "contacts.html"]),
    ("call history", &["calls.csv", "calls.html"]),
    (
        "messages",
        &["messages.csv", "messages.html", "messages.txt"],
    ),
    ("calendar", &["calendar.ics"]),
];

/// Writes every export the backup has data for into `<root>/exports` and says what was made.
/// Stops when the Stop button is pressed.
pub fn export(root: &Path, report: &dyn Fn(Msg)) -> Result<String, JobError> {
    export_until(root, report, &job::stopped)
}

/// A data file of a backup as text, sealed or not. None when the backup does not have it;
/// [`JobError::Locked`] when it is sealed and the password was not entered this session.
pub(crate) fn read_data(path: &Path) -> Result<Option<String>, JobError> {
    match store::read_file(path) {
        Ok(bytes) => Ok(Some(String::from_utf8_lossy(&bytes).into_owned())),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) if JobError::of_io(&e) == Some(JobError::Locked) => Err(JobError::Locked),
        Err(e) => Err(format!("Cannot read {}: {e}", path.display()).into()),
    }
}

/// [`export`], ending early when `stop` answers true. Every file is written whole under a
/// side name first, so a crash never leaves half an export. A file that cannot be written does
/// not stop the others; the answer names it. An export of a kind the backup no longer has
/// data for is removed, so the folder never mixes old and new.
fn export_until(
    root: &Path,
    report: &dyn Fn(Msg),
    stop: &dyn Fn() -> bool,
) -> Result<String, JobError> {
    // Every time in the export is in one zone, asked for once.
    let _zone = time::hold_zone();
    let out = root.join(EXPORTS);
    fs::create_dir_all(&out).map_err(|e| format!("Cannot create {}: {e}", out.display()))?;
    // Everything is read first: a locked backup stops here, before any file changes.
    let data = |name: &str| read_data(&root.join("data").join(name));
    let mut problems: Vec<String> = Vec::new();
    let mut unread = |name: &str| match data(name) {
        Ok(text) => Ok(Some(text.unwrap_or_default())),
        Err(JobError::Locked) => Err(JobError::Locked),
        Err(e) => {
            problems.push(e.into());
            Ok(None)
        }
    };
    let contacts_txt = unread("contacts.txt")?;
    let calls_txt = unread("call_log.txt")?;
    let sms_txt = unread("sms.txt")?;
    let mms_txt = unread("mms.txt")?;
    // Backups from before the calendar was saved have no calendar.txt.
    let calendar_txt = unread("calendar.txt")?;
    let calendar_json = unread("calendar.json")?;
    // Without calendar.json, deleted and cancelled events cannot be told apart: a calendar.json
    // that is there but cannot be read, or is damaged, keeps the last calendar export.
    let calendar_read = match (&calendar_txt, &calendar_json) {
        (Some(text), Some(json)) if !json.is_empty() && !calendar::json_fits(text, json) => {
            problems.push(
                "calendar.json is damaged, so the calendar export was left as it was.".into(),
            );
            false
        }
        (Some(_), Some(_)) => true,
        _ => false,
    };
    let calendar_json = calendar_json.filter(|j| !j.is_empty());

    report(Msg::Status(
        "Exporting contacts, calls and messages…".into(),
    ));
    let contacts = people(contacts_txt.as_deref().unwrap_or_default());
    let names = names(&contacts);
    let calls = calls(calls_txt.as_deref().unwrap_or_default(), &names);
    let mut messages = messages(sms_txt.as_deref().unwrap_or_default(), &names);
    // Picture and group messages, with each attachment named in brackets; the files are in data/mms.
    let pictures = picture_messages(root, None, mms_txt.as_deref().unwrap_or_default(), &names);
    messages.extend(
        pictures
            .into_iter()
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
    number_key_sorted(&mut messages);
    let events = calendar::events(
        calendar_txt.as_deref().unwrap_or_default(),
        calendar_json.as_deref(),
    );

    // Like contacts, data with no rows makes no file. A kind whose data could not be read
    // keeps its last export.
    let readable = |text: &Option<String>| text.is_some();
    let made_of = |files: Vec<String>| (!files.is_empty()).then_some(files);
    // Texts alone, or picture messages alone, would replace an export that had both.
    let messages_read = readable(&sms_txt) && readable(&mms_txt);
    let wanted: [(bool, Option<Vec<String>>); 4] = [
        (
            readable(&contacts_txt),
            (!contacts.is_empty()).then(|| vec![contacts_csv(&contacts), contacts_html(&contacts)]),
        ),
        (
            readable(&calls_txt),
            (!calls.is_empty()).then(|| vec![calls_csv(&calls), calls_html(&calls)]),
        ),
        (
            messages_read,
            made_of(message_files(&messages)).filter(|_| messages_read),
        ),
        (
            calendar_read,
            (calendar_read && !events.iter().all(|e| e.hidden))
                .then(|| vec![calendar::ics(&events)]),
        ),
    ];
    let mut made = Vec::new();
    for ((kind, names), (read, texts)) in KINDS.iter().zip(wanted) {
        match texts {
            Some(texts) => {
                let mut whole = true;
                for (name, text) in names.iter().zip(texts) {
                    if let Err(e) = disk::write_whole(&out.join(name), text.as_bytes()) {
                        whole = false;
                        problems.push(format!(
                            "Cannot write {name}: {e}. Close it in other programs."
                        ));
                    }
                }
                if whole {
                    made.push(*kind);
                }
            }
            None if read => {
                for name in names.iter() {
                    match fs::remove_file(out.join(name)) {
                        Err(e) if e.kind() != ErrorKind::NotFound => problems.push(format!(
                            "Cannot remove {name}, left from an earlier export: {e}"
                        )),
                        _ => {}
                    }
                }
            }
            None => {}
        }
    }

    let photos = photos::sort_photos(root, &out.join("photos"), report, stop).unwrap_or_else(|e| {
        problems.push(format!("Photos and videos were not sorted: {e}"));
        photos::Sorted::default()
    });
    if stop() {
        return Err(format!(
            "You stopped the export. {} sorted so far are in the exports folder.",
            files(photos.sorted)
        )
        .into());
    }
    if photos.sorted > 0 {
        made.push("photos and videos");
    }
    problems.extend(photos.problem());
    problems.extend(photos.unread);
    Ok(said(root, &out, &made, &problems)?)
}

/// The three message exports of messages sorted by conversation; none without messages.
fn message_files(messages: &[Message]) -> Vec<String> {
    if messages.is_empty() {
        return Vec::new();
    }
    vec![
        messages_csv(messages),
        messages_html(messages),
        messages_txt(messages),
    ]
}

/// What an export made, and what went wrong.
fn said(root: &Path, out: &Path, made: &[&str], problems: &[String]) -> Result<String, String> {
    let mut said = String::new();
    if !made.is_empty() {
        said = format!("Exported {} to {}.", made.join(", "), out.display());
        if password::has_password(root) {
            said += " Exports are ordinary files: the backup's password does not protect them.";
        }
    }
    if problems.is_empty() {
        return match made {
            [] => Err(
                "This backup has no contacts, calls, messages, calendar or photos to export."
                    .into(),
            ),
            _ => Ok(said),
        };
    }
    for problem in problems {
        if !said.is_empty() {
            said.push(' ');
        }
        said += problem;
    }
    Err(said)
}

/// For the fuzz targets in fuzz/: reads any text as a data file of rows, as `adb content query`
/// writes them, with a key that repeats and one read from the end.
#[cfg(feature = "fuzzing")]
#[doc(hidden)]
pub fn fuzz_rows(text: &str) {
    let _ = text::rows(text, &["address", "date", "body", "rrule"]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_data_file_is_no_data() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(read_data(&dir.path().join("sms.txt")), Ok(None));
    }

    #[test]
    fn a_bad_byte_does_not_drop_a_whole_data_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sms.txt");
        fs::write(&path, b"Row: 0 body=caf\xe9\n").unwrap();
        assert_eq!(
            read_data(&path),
            Ok(Some("Row: 0 body=caf\u{fffd}\n".to_string()))
        );
    }

    #[test]
    fn stop_ends_the_export_and_says_so() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join("files")).unwrap();
        fs::write(root.path().join("files/a.jpg"), "photo").unwrap();

        let said = export_until(root.path(), &|_| {}, &|| true);

        assert!(
            said.unwrap_err()
                .to_string()
                .starts_with("You stopped the export.")
        );
        assert!(!root.path().join(EXPORTS).join("photos").exists());
    }

    #[test]
    fn names_every_problem_after_what_was_made() {
        let root = Path::new("backup");
        let said = said(
            root,
            &root.join(EXPORTS),
            &["contacts"],
            &["Cannot write calls.csv: busy.".into()],
        );
        assert_eq!(
            said,
            Err(format!(
                "Exported contacts to {}. Cannot write calls.csv: busy.",
                root.join(EXPORTS).display()
            ))
        );
    }
}
