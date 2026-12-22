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
            found.bad.push((rel.to_string(), problem));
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

/// Where the temporary folder goes: Windows' temp folder on the system drive; on Linux the
/// user's cache folder, in the home folder (see `restore::Scratch`).
const SCRATCH_DRIVE: &str = if cfg!(target_os = "linux") {
    "the drive that holds your home folder"
} else {
    "the system drive"
};

fn no_room(e: io::Error) -> String {
    format!(
        "No temporary folder could be made on this computer ({e}). Free some space on {SCRATCH_DRIVE}, then try again."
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

fn problem(e: &io::Error) -> Problem {
    match e.kind() {
        io::ErrorKind::NotFound => Problem::Missing,
        io::ErrorKind::InvalidData => Problem::Changed,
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
    let apps = match found.apps {
        0 => String::new(),
        1 => " and 1 app".into(),
        n => format!(" and {} apps", count(n)),
    };
    let read: Vec<String> = found.kinds.iter().map(|(k, n)| items(k, *n)).collect();
    if found.bad.is_empty() && found.unread_kinds.is_empty() {
        let mut said = format!(
            "Test restore passed. {}{apps} came back exactly as they were backed up.",
            files(found.files)
        );
        if !read.is_empty() {
            said += &format!(" Personal data read back fine: {}.", read.join(", "));
        }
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
                count(found.files + found.apps),
                shown.join(", ")
            );
        }
    }
    if !found.unread_kinds.is_empty() {
        let kinds: Vec<String> = found.unread_kinds.iter().map(|k| k.to_string()).collect();
        said += &format!(" {} could not be read back.", or_list(&kinds));
    }
    said += " Verify the backup to find every damaged file, then back up the phone again to copy them while it still has them.";
    Err(said)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_room_for_the_temporary_folder_says_which_drive_to_free() {
        let said = no_room(io::Error::other("disk full"));

        #[cfg(target_os = "linux")]
        assert!(
            said.contains("the drive that holds your home folder"),
            "{said}"
        );
        #[cfg(windows)]
        assert!(said.contains("the system drive"), "{said}");
        assert!(said.contains("disk full"), "{said}");
    }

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
}
