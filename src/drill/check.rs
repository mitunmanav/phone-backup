//! Reading a backup's sample back the way a restore reads it, into a temporary folder on this
//! computer, and checking every copy against the backup's checksums.

use crate::backup::load_sums;
use crate::disk::{BackupRel, BackupRoot};
use crate::drill::sample::{Sample, pick};
use crate::job::{Msg, stopped};
use crate::restore::{Scratch, saved_counts};
use crate::store::{needs_password, own_sum, plain_path, plain_sha256};
use crate::words::{count, files, or_list};
use std::fs;
use std::io;
use std::path::Path;

/// What went wrong with one file read back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Problem {
    /// Not in the backup any more.
    Missing,
    /// It came back different from what was backed up, or its seal did not open.
    Changed,
    /// There, but it could not be read: open in another program, or a failing drive.
    Unread,
    /// This computer had no room for the test copy; nothing about the backup.
    NoRoom,
}

/// What a test restore found.
#[derive(Debug, Default)]
struct Found {
    files: usize,
    apps: usize,
    /// Each kind of personal data read back, with how many items it holds.
    kinds: Vec<(&'static str, usize)>,
    /// Kinds of personal data that could not be read back.
    unread_kinds: Vec<&'static str>,
    /// Files that did not come back whole, each with what went wrong.
    bad: Vec<(String, Problem)>,
    /// Files with no room for a test copy on this computer, each with true for an app
    /// installer.
    no_room: Vec<(String, bool)>,
}

/// Restores a sample of the backup at `root` to a temporary folder on this computer, never to
/// a phone: about 50 files from all its folders and its biggest one, every personal-data file
/// and some app installers. Each copy is checked against the backup's checksums, the personal
/// data is read and counted, and the temporary folder is deleted. `seed` picks the sample.
/// Ok says it passed, Err why it did not, both in words for the user. Nothing in the backup
/// changes.
pub fn drill(root: &Path, seed: u64, report: &dyn Fn(Msg)) -> Result<String, String> {
    if needs_password(root, true) {
        return Err("This backup has a password. Enter it first: a test restore opens the backup the way a restore does.".into());
    }
    let sums = load_sums(root).map_err(|e| {
        format!(
            "The checksum file could not be read ({e}). Close any program using it, then try again."
        )
    })?;
    if sums.is_empty() {
        return Err("This backup has no checksums yet, so a test restore has nothing to check against. Back it up again to add them.".into());
    }
    let listed: Vec<(String, u64)> = sums
        .keys()
        .map(|rel| {
            let len = fs::metadata(root.at(rel)).map_or(0, |m| m.len());
            (rel.as_str().to_string(), len)
        })
        .collect();
    let Sample { files, data, apps } = pick(&listed, seed);
    if files.is_empty() && data.is_empty() && apps.is_empty() {
        return Err("This backup holds no files, personal data or apps to read back.".into());
    }
    let mut scratch = Scratch::new().map_err(no_room)?;
    let into = scratch.batch().map_err(no_room)?;
    let mut found = Found::default();
    let all: Vec<(&String, bool)> = files
        .iter()
        .chain(&data)
        .map(|f| (f, false))
        .chain(apps.iter().map(|a| (a, true)))
        .collect();
    for (n, (rel, app)) in all.iter().enumerate() {
        if stopped() {
            return Err("You stopped the test restore. The backup was not changed.".into());
        }
        report(Msg::Progress {
            done: n,
            total: all.len(),
            now: rel.to_string(),
        });
        let sum = BackupRel::new(rel).and_then(|r| sums.get(r.as_str()));
        let checked = match sum {
            Some(sum) => read_back(root, rel, sum, &into, n, *app),
            None => Err(Problem::Unread),
        };
        if let Err(problem) = checked {
            match problem {
                Problem::NoRoom => found.no_room.push((rel.to_string(), *app)),
                problem => found.bad.push((rel.to_string(), problem)),
            }
        }
    }
    found.files = files.len() + data.len();
    found.apps = apps.len();
    for (name, items) in saved_counts(root) {
        match items {
            Some(n) => found.kinds.push((name, n)),
            None => found.unread_kinds.push(name),
        }
    }
    drop(scratch);
    words(&found)
}

fn no_room(e: io::Error) -> String {
    format!(
        "No temporary folder could be made on this computer ({e}). Free some space on the system drive, then try again."
    )
}

/// Copies the backup's file `rel` into the folder `into` as a restore reads it, opening it if
/// it is sealed, and checks the copy: what was read must match `sum`, its line in the
/// checksums, and the copy must hold the file's own bytes. An app installer must also open as
/// one. The copy is deleted after.
fn read_back(
    root: &Path,
    rel: &str,
    sum: &str,
    into: &Path,
    n: usize,
    app: bool,
) -> Result<(), Problem> {
    let path = root.at(&BackupRel::new(rel).ok_or(Problem::Unread)?);
    let name = plain_path(&path)
        .file_name()
        .map(|f| format!("{n}-{}", f.to_string_lossy()))
        .ok_or(Problem::Unread)?;
    let copy = match Scratch::opened_if_whole(&path, &name, Some(into), sum) {
        Ok(Some(copy)) => copy,
        Ok(None) => return Err(Problem::Changed),
        Err(e) => return Err(problem(&e)),
    };
    let whole = plain_sha256(&copy)
        .ok()
        .map(|own| own.iter().map(|b| format!("{b:02x}")).collect::<String>())
        .zip(own_sum(&path, Some(sum)))
        .is_some_and(|(read, want)| read.eq_ignore_ascii_case(&want));
    let opens = !app || opens_as_installer(&copy);
    let _ = fs::remove_file(&copy);
    if whole && opens {
        Ok(())
    } else {
        Err(Problem::Changed)
    }
}

/// What a failed read back says about the backup. A drive with no room on this computer says
/// nothing about the backup: a test restore writes only the copy there.
fn problem(e: &io::Error) -> Problem {
    match e.kind() {
        io::ErrorKind::NotFound => Problem::Missing,
        io::ErrorKind::InvalidData => Problem::Changed,
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => Problem::NoRoom,
        _ => Problem::Unread,
    }
}

/// True when the file at `path` is an Android app installer: a zip holding a manifest.
fn opens_as_installer(path: &Path) -> bool {
    fs::File::open(path)
        .ok()
        .and_then(|f| zip::ZipArchive::new(io::BufReader::new(f)).ok())
        .is_some_and(|zip| zip.index_for_name("AndroidManifest.xml").is_some())
}

/// What one kind of personal data's items are called in a count.
fn items(kind: &str, n: usize) -> String {
    let (one, many) = match kind {
        "Contacts" => ("contact", "contacts"),
        "Call history" => ("call", "calls"),
        "Calendar" => ("event", "events"),
        "Picture messages" => ("picture message", "picture messages"),
        _ => ("message", "messages"),
    };
    format!("{} {}", count(n), if n == 1 { one } else { many })
}

/// The result in words: Ok when everything came back whole, Err with what did not.
fn words(found: &Found) -> Result<String, String> {
    let (no_room_files, no_room_apps) = no_room_counts(found);
    let tested_files = found.files.saturating_sub(no_room_files);
    let tested_apps = found.apps.saturating_sub(no_room_apps);
    if found.bad.is_empty() && found.unread_kinds.is_empty() {
        if !found.no_room.is_empty() {
            return Err(no_room_words(found, no_room_files, no_room_apps));
        }
        let apps = match found.apps {
            0 => String::new(),
            1 => " and 1 app".into(),
            n => format!(" and {} apps", count(n)),
        };
        let mut said = format!(
            "Test restore passed. {}{apps} came back exactly as they were backed up.",
            files(found.files)
        );
        said += &read_fine(found);
        return Ok(said + " The test copies were deleted.");
    }
    let mut said = String::from("Test restore failed.");
    for (what, words) in [
        (
            Problem::Changed,
            "came back different from what was backed up",
        ),
        (Problem::Missing, "are missing from the backup"),
        (Problem::Unread, "could not be read"),
    ] {
        let paths: Vec<&str> = found
            .bad
            .iter()
            .filter(|(_, p)| *p == what)
            .map(|(f, _)| f.as_str())
            .collect();
        if !paths.is_empty() {
            let shown: Vec<&str> = paths.iter().take(3).copied().collect();
            said += &format!(
                " {} of the {} read back {words}, for example {}.",
                count(paths.len()),
                count(tested_files + tested_apps),
                shown.join(", ")
            );
        }
    }
    if !found.unread_kinds.is_empty() {
        let kinds: Vec<String> = found.unread_kinds.iter().map(|k| k.to_string()).collect();
        said += &format!(" {} could not be read back.", or_list(&kinds));
    }
    if !found.no_room.is_empty() {
        let shown: Vec<&str> = found
            .no_room
            .iter()
            .take(3)
            .map(|(path, _)| path.as_str())
            .collect();
        said += &format!(
            " {} could not be tested because this computer has no room, for example {}.",
            copies(no_room_files, no_room_apps),
            shown.join(", ")
        );
    }
    said += " Verify the backup to find every damaged file, then back up the phone again to copy them while it still has them.";
    Err(said)
}

/// " Personal data read back fine: 812 contacts, 1 call.", or nothing when none was read.
fn read_fine(found: &Found) -> String {
    let read: Vec<String> = found.kinds.iter().map(|(k, n)| items(k, *n)).collect();
    if read.is_empty() {
        String::new()
    } else {
        format!(" Personal data read back fine: {}.", read.join(", "))
    }
}

/// How many of the files with no room for a test copy are files and app installers.
fn no_room_counts(found: &Found) -> (usize, usize) {
    let (mut files, mut apps) = (0, 0);
    for (_, app) in &found.no_room {
        if *app {
            apps += 1;
        } else {
            files += 1;
        }
    }
    (files, apps)
}

/// "3 files", "2 apps" or "3 files and 2 apps": how many files and app installers.
fn copies(file_count: usize, app_count: usize) -> String {
    let apps = match app_count {
        0 => String::new(),
        1 => "1 app".into(),
        n => format!("{} apps", count(n)),
    };
    match file_count {
        0 => apps,
        n if app_count == 0 => files(n),
        n => format!("{} and {apps}", files(n)),
    }
}

/// The words for a test restore that found nothing wrong with the backup but had no room on
/// this computer for some copies.
fn no_room_words(found: &Found, no_room_files: usize, no_room_apps: usize) -> String {
    let mut said = match found.no_room.as_slice() {
        [(path, _)] => format!(
            "The test restore could not finish: this computer has no room for a test copy of {path}."
        ),
        many => {
            let shown: Vec<&str> = many.iter().take(3).map(|(path, _)| path.as_str()).collect();
            format!(
                "The test restore could not finish: this computer has no room for test copies of {}, for example {}.",
                copies(no_room_files, no_room_apps),
                shown.join(", ")
            )
        }
    };
    let other = copies(
        found.files.saturating_sub(no_room_files),
        found.apps.saturating_sub(no_room_apps),
    );
    if !other.is_empty() {
        said += &format!(" The other {other} came back exactly as they were backed up.");
    }
    said += &read_fine(found);
    said + " Free some space on the system drive, then try again. The backup was not changed."
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pass_names_what_came_back() {
        let found = Found {
            files: 51,
            apps: 2,
            kinds: vec![("Contacts", 812), ("Call history", 1)],
            ..Found::default()
        };

        assert_eq!(
            words(&found).unwrap(),
            "Test restore passed. 51 files and 2 apps came back exactly as they were backed up. Personal data read back fine: 812 contacts, 1 call. The test copies were deleted."
        );
    }

    #[test]
    fn a_failure_names_the_damaged_files_and_what_to_do() {
        let found = Found {
            files: 10,
            bad: vec![
                ("files/DCIM/a.jpg".into(), Problem::Changed),
                ("files/DCIM/b.jpg".into(), Problem::Missing),
            ],
            unread_kinds: vec!["Contacts"],
            ..Found::default()
        };

        let said = words(&found).unwrap_err();

        assert!(said.starts_with("Test restore failed."), "{said}");
        assert!(said.contains("1 of the 10 read back came back different from what was backed up, for example files/DCIM/a.jpg."), "{said}");
        assert!(
            said.contains("are missing from the backup, for example files/DCIM/b.jpg."),
            "{said}"
        );
        assert!(said.contains("Contacts could not be read back."), "{said}");
        assert!(said.ends_with("while it still has them."), "{said}");
    }

    #[test]
    fn a_zip_with_a_manifest_opens_as_an_installer_and_text_does_not() {
        let dir = tempfile::tempdir().unwrap();
        let apk = dir.path().join("base.apk");
        let mut zip = zip::ZipWriter::new(fs::File::create(&apk).unwrap());
        zip.start_file(
            "AndroidManifest.xml",
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        io::Write::write_all(&mut zip, b"manifest").unwrap();
        zip.finish().unwrap();
        let text = dir.path().join("split.apk");
        fs::write(&text, "not an installer").unwrap();

        assert!(opens_as_installer(&apk));
        assert!(!opens_as_installer(&text));
    }

    #[test]
    fn a_full_drive_is_no_problem_of_the_backup() {
        let kind = |kind| problem(&io::Error::from(kind));
        assert_eq!(kind(io::ErrorKind::StorageFull), Problem::NoRoom);
        assert_eq!(kind(io::ErrorKind::QuotaExceeded), Problem::NoRoom);
    }

    #[test]
    fn one_file_with_no_room_names_it_and_says_the_others_came_back() {
        let found = Found {
            files: 52,
            apps: 2,
            no_room: vec![("files/DCIM/film.mp4".into(), false)],
            ..Found::default()
        };

        let said = words(&found).unwrap_err();

        assert_eq!(
            said,
            "The test restore could not finish: this computer has no room for a test copy of files/DCIM/film.mp4. The other 51 files and 2 apps came back exactly as they were backed up. Free some space on the system drive, then try again. The backup was not changed."
        );
        assert!(!said.starts_with("Test restore failed"), "{said}");
        assert!(
            !said.contains("passed") && !said.contains("failed"),
            "{said}"
        );
    }

    #[test]
    fn several_files_with_no_room_are_counted_and_named() {
        let found = Found {
            files: 52,
            apps: 2,
            no_room: vec![
                ("files/DCIM/a.mp4".into(), false),
                ("files/DCIM/b.mp4".into(), false),
            ],
            ..Found::default()
        };

        let said = words(&found).unwrap_err();

        assert_eq!(
            said,
            "The test restore could not finish: this computer has no room for test copies of 2 files, for example files/DCIM/a.mp4, files/DCIM/b.mp4. The other 50 files and 2 apps came back exactly as they were backed up. Free some space on the system drive, then try again. The backup was not changed."
        );
        assert!(!said.starts_with("Test restore failed"), "{said}");
    }

    #[test]
    fn no_room_when_nothing_was_tested_says_nothing_about_others() {
        let found = Found {
            files: 1,
            no_room: vec![("files/DCIM/film.mp4".into(), false)],
            ..Found::default()
        };

        let said = words(&found).unwrap_err();

        assert_eq!(
            said,
            "The test restore could not finish: this computer has no room for a test copy of files/DCIM/film.mp4. Free some space on the system drive, then try again. The backup was not changed."
        );
        assert!(!said.contains("came back"), "{said}");
        assert!(!said.starts_with("Test restore failed"), "{said}");
    }

    #[test]
    fn no_room_with_a_damaged_file_still_fails_and_leaves_it_out_of_the_count() {
        let found = Found {
            files: 10,
            bad: vec![("files/DCIM/a.jpg".into(), Problem::Changed)],
            no_room: vec![("files/DCIM/film.mp4".into(), false)],
            ..Found::default()
        };

        let said = words(&found).unwrap_err();

        assert!(said.starts_with("Test restore failed."), "{said}");
        assert!(said.contains("files/DCIM/a.jpg"), "{said}");
        assert!(
            said.contains(
                "1 of the 9 read back came back different from what was backed up, for example files/DCIM/a.jpg."
            ),
            "{said}"
        );
        assert!(
            said.contains(
                "1 file could not be tested because this computer has no room, for example files/DCIM/film.mp4."
            ),
            "{said}"
        );
    }

    #[test]
    fn no_room_words_say_personal_data_read_back_fine() {
        let with_others = Found {
            files: 52,
            apps: 2,
            kinds: vec![("Contacts", 812), ("Call history", 1)],
            no_room: vec![("files/DCIM/film.mp4".into(), false)],
            ..Found::default()
        };

        assert_eq!(
            words(&with_others).unwrap_err(),
            "The test restore could not finish: this computer has no room for a test copy of files/DCIM/film.mp4. The other 51 files and 2 apps came back exactly as they were backed up. Personal data read back fine: 812 contacts, 1 call. Free some space on the system drive, then try again. The backup was not changed."
        );

        let alone = Found {
            files: 1,
            kinds: vec![("Contacts", 812), ("Call history", 1)],
            no_room: vec![("files/DCIM/film.mp4".into(), false)],
            ..Found::default()
        };

        assert_eq!(
            words(&alone).unwrap_err(),
            "The test restore could not finish: this computer has no room for a test copy of files/DCIM/film.mp4. Personal data read back fine: 812 contacts, 1 call. Free some space on the system drive, then try again. The backup was not changed."
        );
    }
}
