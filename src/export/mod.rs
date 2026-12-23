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
mod zone;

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
use std::io::{ErrorKind, Read};
use std::path::Path;
use text::{calls, messages, names, number_key_sorted};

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
    // Never while another run uses the backup: the export would read files it is changing.
    let _only_run = crate::disk::lock_backup(root)?;
    export_until(root, report, &job::stopped)
}

/// A data file of a backup as text, sealed or not. None when the backup does not have it;
/// [`JobError::Locked`] when it is sealed and the password was not entered this session. It is
/// read never through a link or junction below the backup folder `root`.
pub(crate) fn read_data(root: &Path, path: &Path) -> Result<Option<String>, JobError> {
    match store::read_file_inside(&crate::disk::Inside::new(root), path) {
        Ok(bytes) => Ok(Some(String::from_utf8_lossy(&bytes).into_owned())),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) if JobError::of_io(&e) == Some(JobError::Locked) => Err(JobError::Locked),
        Err(e) => Err(format!("Cannot read {}: {e}", path.display()).into()),
    }
}

/// [`export`], ending early when `stop` answers true. Every file is written whole under a
/// side name first, so a crash never leaves half an export; one that already holds the same is
/// left as it is. A file that cannot be written does not stop the others; the answer names it.
/// An export of a kind the backup no longer has data for is removed, so the folder never mixes
/// old and new.
fn export_until(
    root: &Path,
    report: &dyn Fn(Msg),
    stop: &dyn Fn() -> bool,
) -> Result<String, JobError> {
    // Every time in the export is in one zone, asked for once.
    let _zone = time::hold_zone();
    let out = root.join(EXPORTS);
    if !disk::no_link_below(root, &out) {
        return Err(format!(
            concat!(
                "Cannot export to {}: ",
                crate::a_link!(),
                " is in its way in the backup folder, so nothing was written."
            ),
            out.display()
        )
        .into());
    }
    fs::create_dir_all(&out).map_err(|e| format!("Cannot create {}: {e}", out.display()))?;
    // Everything is read first: a locked backup stops here, before any file changes.
    let data = |name: &str| read_data(root, &root.join("data").join(name));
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
    let events = match (&calendar_txt, &calendar_json) {
        (Some(text), Some(json)) => {
            let events = calendar::checked_events(text, Some(json));
            if events.is_none() {
                problems.push(
                    "calendar.json is damaged, so the calendar export was left as it was.".into(),
                );
            }
            events
        }
        _ => None,
    };
    let calendar_read = events.is_some();
    let events = events.unwrap_or_default();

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

    // Like contacts, data with no rows makes no file. A kind whose data could not be read
    // keeps its last export.
    let readable = |text: &Option<String>| text.is_some();
    // Texts alone, or picture messages alone, would replace an export that had both.
    let messages_read = readable(&sms_txt) && readable(&mms_txt);
    // Each file's text is made just before it is written, so only one is held at a time.
    let wanted: [(bool, Option<Vec<Make>>); 4] = [
        (
            readable(&contacts_txt),
            (!contacts.is_empty()).then(|| -> Vec<Make> {
                vec![
                    Box::new(|| contacts_csv(&contacts)),
                    Box::new(|| contacts_html(&contacts)),
                ]
            }),
        ),
        (
            readable(&calls_txt),
            (!calls.is_empty()).then(|| -> Vec<Make> {
                vec![
                    Box::new(|| calls_csv(&calls)),
                    Box::new(|| calls_html(&calls)),
                ]
            }),
        ),
        (
            messages_read,
            (messages_read && !messages.is_empty()).then(|| -> Vec<Make> {
                vec![
                    Box::new(|| messages_csv(&messages)),
                    Box::new(|| messages_html(&messages)),
                    Box::new(|| messages_txt(&messages)),
                ]
            }),
        ),
        (
            calendar_read,
            (calendar_read && !events.iter().all(|e| e.hidden))
                .then(|| -> Vec<Make> { vec![Box::new(|| calendar::ics(&events))] }),
        ),
    ];
    let inside = disk::Inside::new(root);
    let mut made = Vec::new();
    for ((kind, names), (read, makers)) in KINDS.iter().zip(wanted) {
        match makers {
            Some(makers) => {
                let mut whole = true;
                for (name, make) in names.iter().zip(makers) {
                    let (path, text) = (out.join(name), make());
                    if holds(&inside, &path, &text, *kind == "calendar") {
                        continue;
                    }
                    if let Err(e) = disk::write_whole(&path, text.as_bytes()) {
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

/// True when the export at `path` already holds `text`, so it need not be written again; a
/// `calendar` also when only the time it was made is older. The file is opened through `inside`,
/// never through a link. One that cannot be read, or is cut short, does not hold it.
fn holds(inside: &disk::Inside, path: &Path, text: &str, calendar: bool) -> bool {
    let Ok(mut file) = inside.open(path) else {
        return false;
    };
    let size = u64::try_from(text.len()).ok();
    if !file
        .metadata()
        .is_ok_and(|m| m.is_file() && Some(m.len()) == size)
    {
        return false;
    }
    if calendar {
        let mut old = String::new();
        return file.read_to_string(&mut old).is_ok()
            && calendar::same_but_made_earlier(&old, text);
    }
    // A part at a time, so the text of a long history is not held twice.
    let mut old = Vec::new();
    text.as_bytes().chunks(1 << 16).all(|part| {
        old.resize(part.len(), 0);
        file.read_exact(&mut old).is_ok() && old == part
    })
}

/// Makes the text of one export file.
type Make<'a> = Box<dyn Fn() -> String + 'a>;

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
        assert_eq!(read_data(dir.path(), &dir.path().join("sms.txt")), Ok(None));
    }

    #[test]
    fn a_bad_byte_does_not_drop_a_whole_data_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sms.txt");
        fs::write(&path, b"Row: 0 body=caf\xe9\n").unwrap();
        assert_eq!(
            read_data(dir.path(), &path),
            Ok(Some("Row: 0 body=caf\u{fffd}\n".to_string()))
        );
    }

    #[test]
    fn a_data_folder_that_is_a_link_is_not_read() {
        let (dir, outside) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        fs::write(outside.path().join("sms.txt"), "not the backup's").unwrap();
        crate::disk::link_folder(outside.path(), &dir.path().join("data"));
        let path = dir.path().join("data").join("sms.txt");
        assert!(read_data(dir.path(), &path).is_err());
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

    /// Writes one contact as a backup data file under `root`.
    fn one_contact(root: &Path) {
        fs::create_dir_all(root.join("data")).unwrap();
        fs::write(
            root.join("data/contacts.txt"),
            "Row: 0 contact_id=1, mimetype=vnd.android.cursor.item/phone_v2, display_name=Ann, data1=+1 555 0100\n",
        )
        .unwrap();
    }

    #[test]
    fn an_exports_folder_that_is_a_link_is_refused_and_nothing_is_written_outside() {
        let (dir, outside) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let root = dir.path();
        one_contact(root);
        crate::disk::link_folder(outside.path(), &root.join(EXPORTS));

        let said = export_until(root, &|_| {}, &|| false)
            .unwrap_err()
            .to_string();

        assert!(said.contains(crate::a_link!()), "{said}");
        assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 0);
    }

    #[test]
    fn a_photos_folder_that_is_a_link_is_refused_and_nothing_is_written_outside() {
        let (dir, outside) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let root = dir.path();
        one_contact(root);
        fs::create_dir_all(root.join("files/DCIM")).unwrap();
        fs::write(root.join("files/DCIM/a.jpg"), "photo").unwrap();
        fs::create_dir_all(root.join(EXPORTS)).unwrap();
        crate::disk::link_folder(outside.path(), &root.join(EXPORTS).join("photos"));

        let said = export_until(root, &|_| {}, &|| false)
            .unwrap_err()
            .to_string();

        assert!(said.contains(crate::a_link!()), "{said}");
        assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 0);
        assert!(root.join(EXPORTS).join("contacts.csv").is_file());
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
