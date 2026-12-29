//! Reading a backup's sample back the way a restore reads it, into a temporary folder on this
//! computer, and checking every copy against the backup's checksums.

use crate::backup::{SUMS_CHANGED, load_sum_file_inside};
use crate::disk::{BackupRel, BackupRoot, Inside};
use crate::drill::sample::{Sample, pick};
use crate::job::{Msg, stopped};
use crate::password::ListCheck;
use crate::restore::{Scratch, saved_counts_inside};
use crate::store::{
    needs_password, own_sum_inside_until, plain_path, plain_sha256_inside_until, plain_sha256_until,
};
use crate::words::{count, files, or_list};
use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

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
    /// This computer did not keep the test copy as it was written, such as when an antivirus
    /// program took it away; nothing about the backup.
    NoCopy,
}

/// What a test restore found.
#[derive(Debug, Default)]
struct Found {
    files: usize,
    /// The number of apps read back.
    apps: usize,
    /// The number of app installer files read back: an app may have several.
    installers: usize,
    /// Each kind of personal data read back, with how many items it holds.
    kinds: Vec<(&'static str, usize)>,
    /// Kinds of personal data that could not be read back.
    unread_kinds: Vec<&'static str>,
    /// Files that did not come back whole, each with what went wrong.
    bad: Vec<(String, Problem)>,
    /// Files with no room for a test copy on this computer, each with true for an app
    /// installer.
    no_room: Vec<(String, bool)>,
    /// Test copies this computer did not keep as they were written, each with true for an app
    /// installer.
    no_copy: Vec<(String, bool)>,
    /// A test copy or its folder that could not be deleted.
    temp_left: Option<PathBuf>,
    /// The drive holding the test copies, in words for the user.
    scratch_drive: &'static str,
}

/// What a test restore says when Stop ends it.
const STOPPED_TEST: &str = "You stopped the test restore. The backup was not changed.";

/// Restores a sample of the backup at `root` to a temporary folder on this computer, never to
/// a phone: about 50 files from all its folders and its biggest one, every personal-data file
/// and some app installers. Each copy is checked against the backup's checksums, the personal
/// data is read and counted, and the temporary folder is deleted. `seed` picks the sample.
/// Ok says it passed, Err why it did not, both in words for the user. Nothing in the backup
/// changes.
pub fn drill(root: &Path, seed: u64, report: &dyn Fn(Msg)) -> Result<String, String> {
    drill_until(root, seed, report, &stopped)
}

/// [`drill`], ending early when `stop` answers true.
fn drill_until(
    root: &Path,
    seed: u64,
    report: &dyn Fn(Msg),
    stop: &dyn Fn() -> bool,
) -> Result<String, String> {
    if needs_password(root, true) {
        return Err("This backup has a password. Enter it first: a test restore opens the backup the way a restore does.".into());
    }
    let scratch = Scratch::new().map_err(no_room)?;
    drill_in(root, seed, scratch, report, stop)
}

/// [`drill_until`] with the temporary folder already made, so a test can hold it undeletable.
fn drill_in(
    root: &Path,
    seed: u64,
    mut scratch: Scratch,
    report: &dyn Fn(Msg),
    stop: &dyn Fn() -> bool,
) -> Result<String, String> {
    let inside = Inside::new(root);
    let file = load_sum_file_inside(&inside).map_err(|e| {
        format!(
            "The checksum file could not be read ({e}). Close any program using it, then try again."
        )
    })?;
    if file.signed == ListCheck::Changed {
        return Err(SUMS_CHANGED.into());
    }
    if file.bad_lines > 0 || file.twice > 0 {
        return Err("The checksum file has lines that could not be read or that disagree, so it cannot be trusted. Verify the backup, then back up the phone again to write a new one.".into());
    }
    let sums = file.sums;
    if sums.is_empty() {
        return Err("This backup has no checksums yet, so a test restore has nothing to check against. Back it up again to add them.".into());
    }
    let listed: Vec<(String, u64)> = sums
        .keys()
        .map(|rel| {
            let len = inside
                .open(&inside.root().at(rel))
                .and_then(|f| f.metadata())
                .map_or(0, |m| m.len());
            (rel.as_str().to_string(), len)
        })
        .collect();
    let Sample { files, data, apps } = pick(&listed, seed);
    if files.is_empty() && data.is_empty() && apps.is_empty() {
        return Err("This backup holds no files, personal data or apps to read back.".into());
    }
    let into = match scratch.batch() {
        Ok(into) => into,
        Err(e) => return Err(no_room_on(e, scratch.drive_words())),
    };
    let mut found = Found::default();
    let all: Vec<(&String, bool)> = files
        .iter()
        .chain(&data)
        .map(|f| (f, false))
        .chain(apps.iter().map(|a| (a, true)))
        .collect();
    for (n, (rel, app)) in all.iter().enumerate() {
        if stop() {
            return Err(STOPPED_TEST.into());
        }
        report(Msg::Progress {
            done: n,
            total: all.len(),
            now: rel.to_string(),
        });
        let sum = BackupRel::new(rel).and_then(|r| sums.get(r.as_str()));
        let (checked, left) = match sum {
            Some(sum) => read_back_inside(&inside, rel, sum, &into, n, *app, stop),
            None => (Err(Problem::Unread), None),
        };
        if let Some(left) = left {
            found.temp_left = Some(left);
        }
        if stop() {
            return Err(STOPPED_TEST.into());
        }
        if let Err(problem) = checked {
            match problem {
                Problem::NoRoom => found.no_room.push((rel.to_string(), *app)),
                Problem::NoCopy => found.no_copy.push((rel.to_string(), *app)),
                problem => found.bad.push((rel.to_string(), problem)),
            }
        }
    }
    found.files = files.len() + data.len();
    found.apps = app_count(apps.iter().map(String::as_str));
    found.installers = apps.len();
    for (name, items) in saved_counts_inside(&inside) {
        match items {
            Some(n) => found.kinds.push((name, n)),
            None => found.unread_kinds.push(name),
        }
    }
    found.scratch_drive = scratch.drive_words();
    let dir = scratch.path().to_path_buf();
    if scratch.close().is_ok() {
        found.temp_left = None;
    } else {
        found.temp_left = Some(dir);
    }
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
    no_room_on(e, SCRATCH_DRIVE)
}

fn no_room_on(e: io::Error, drive: &str) -> String {
    format!(
        "No temporary folder could be made on this computer ({e}). Free some space on {drive}, then try again."
    )
}

/// Copies the backup's file `rel` into the folder `into` as a restore reads it, opening it if
/// it is sealed, and checks the copy: what was read must match `sum`, its line in the
/// checksums, and the copy must hold the file's own bytes. An app installer must also open as
/// one. The copy is deleted after. When the backup's own file is whole, a test copy this
/// computer did not keep, or could not open, is [`Problem::NoCopy`], not a fault of the backup.
#[cfg(test)]
fn read_back(
    root: &Path,
    rel: &str,
    sum: &str,
    into: &Path,
    n: usize,
    app: bool,
    stop: &dyn Fn() -> bool,
) -> Result<(), Problem> {
    let inside = Inside::new(root);
    read_back_inside(&inside, rel, sum, into, n, app, stop).0
}

/// [`read_back`], opening every backup file through `inside`, never through a link. A test copy
/// that could not be deleted is returned beside the result.
fn read_back_inside(
    inside: &Inside,
    rel: &str,
    sum: &str,
    into: &Path,
    n: usize,
    app: bool,
    stop: &dyn Fn() -> bool,
) -> (Result<(), Problem>, Option<PathBuf>) {
    let path = match BackupRel::new(rel) {
        Some(rel) => inside.root().at(&rel),
        None => return (Err(Problem::Unread), None),
    };
    let Some(name) = plain_path(&path)
        .file_name()
        .map(|f| format!("{n}-{}", f.to_string_lossy()))
    else {
        return (Err(Problem::Unread), None);
    };
    let copy =
        match Scratch::opened_if_whole_until_inside(inside, &path, &name, Some(into), sum, stop) {
            Ok(Some(copy)) => copy,
            Ok(None) => return (Err(Problem::Changed), None),
            Err(e) => {
                let problem = problem(&e);
                if matches!(problem, Problem::Missing | Problem::Unread)
                    && !stop()
                    && whole_in_backup(inside, &path, sum, stop)
                {
                    return (Err(Problem::NoCopy), None);
                }
                return (Err(problem), None);
            }
        };
    let checked = check_copy(inside, &path, &copy, sum, app, stop);
    let left = match fs::remove_file(&copy) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Some(copy),
        _ => None,
    };
    (checked, left)
}

/// True when the copy at `copy` reads whole with the SHA-256 `want`.
fn copy_reads_whole(copy: &Path, want: &str, stop: &dyn Fn() -> bool) -> bool {
    plain_sha256_until(copy, stop)
        .ok()
        .is_some_and(|read| hex_text(&read).eq_ignore_ascii_case(want))
}

/// Checks the made copy at `copy` against the backup's file at `path`, whose checksum line is
/// `sum`, and opens it as an installer when `app` is true. A copy this computer did not keep is
/// [`Problem::NoCopy`]. A sealed file whose own sum cannot be taken is a fault of the backup.
fn check_copy(
    inside: &Inside,
    path: &Path,
    copy: &Path,
    sum: &str,
    app: bool,
    stop: &dyn Fn() -> bool,
) -> Result<(), Problem> {
    let Some(want) = own_sum_inside_until(inside, path, Some(sum), stop) else {
        if stop() {
            return Err(Problem::Unread);
        }
        // The backup's drive may be gone: a file that cannot be read is not called different.
        return Err(match plain_sha256_inside_until(inside, path, stop) {
            Ok(_) => Problem::Changed,
            Err(e) if e.kind() == io::ErrorKind::NotFound => Problem::Missing,
            Err(_) => Problem::Unread,
        });
    };
    if !copy_reads_whole(copy, &want, stop) {
        return Err(Problem::NoCopy);
    }
    if !app {
        return Ok(());
    }
    match opens_as_installer(copy) {
        Ok(true) => Ok(()),
        Ok(false) if copy_reads_whole(copy, &want, stop) => Err(Problem::Changed),
        Ok(false) => Err(Problem::NoCopy),
        Err(_) => Err(Problem::NoCopy),
    }
}

/// True when the backup's own file at `path` is whole: its stored bytes hash to `sum`, its
/// line in the checksums, and a sealed file opens with its key.
fn whole_in_backup(inside: &Inside, path: &Path, sum: &str, stop: &dyn Fn() -> bool) -> bool {
    plain_sha256_inside_until(inside, path, stop)
        .ok()
        .is_some_and(|own| hex_text(&own).eq_ignore_ascii_case(sum))
        && own_sum_inside_until(inside, path, Some(sum), stop).is_some()
}

/// SHA-256 bytes as 64 lower-case hex digits, as `checksums.sha256` holds them.
fn hex_text(hash: &[u8; 32]) -> String {
    hash.iter().map(|b| format!("{b:02x}")).collect()
}

/// What an error from making the test copy says about the backup. [`read_back`] turns Missing
/// and Unread into [`Problem::NoCopy`] when the backup's own file is whole. A drive with no
/// room on this computer says nothing about the backup: a test restore writes only the copy
/// there.
fn problem(e: &io::Error) -> Problem {
    match e.kind() {
        io::ErrorKind::NotFound => Problem::Missing,
        io::ErrorKind::InvalidData => Problem::Changed,
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => Problem::NoRoom,
        _ => Problem::Unread,
    }
}

/// True when the file at `path` is an Android app installer: a zip holding a manifest. Err
/// when the file itself cannot be opened.
fn opens_as_installer(path: &Path) -> io::Result<bool> {
    let file = fs::File::open(path)?;
    let Ok(zip) = zip::ZipArchive::new(io::BufReader::new(file)) else {
        return Ok(false);
    };
    Ok(zip.index_for_name("AndroidManifest.xml").is_some())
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
    let tested =
        (found.files + found.installers).saturating_sub(found.no_room.len() + found.no_copy.len());
    if found.bad.is_empty() && found.unread_kinds.is_empty() {
        if !found.no_room.is_empty() {
            return Err(no_room_words(found) + &left_behind(found));
        }
        if !found.no_copy.is_empty() {
            return Err(no_copy_words(found) + &left_behind(found));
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
        let copies = match found.temp_left {
            Some(_) => left_behind(found),
            None => " The test copies were deleted.".into(),
        };
        return Ok(said + &copies);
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
            said += &format!(
                " {} of the {} read back {words}, for example {}.",
                count(paths.len()),
                count(tested),
                some_paths(paths.iter().copied())
            );
        }
    }
    if !found.unread_kinds.is_empty() {
        let kinds: Vec<String> = found.unread_kinds.iter().map(|k| k.to_string()).collect();
        said += &format!(" {} could not be read back.", or_list(&kinds));
    }
    if !found.no_room.is_empty() {
        let (no_room_files, no_room_apps) = copy_counts(&found.no_room);
        said += &format!(
            " {} could not be tested because this computer has no room, for example {}.",
            copies(no_room_files, no_room_apps),
            some_paths(found.no_room.iter().map(|(path, _)| path.as_str()))
        );
    }
    if !found.no_copy.is_empty() {
        let (no_copy_files, no_copy_apps) = copy_counts(&found.no_copy);
        said += &format!(
            " {} could not be tested because this computer did not keep the test copy, for example {}.",
            copies(no_copy_files, no_copy_apps),
            some_paths(found.no_copy.iter().map(|(path, _)| path.as_str()))
        );
    }
    said += " Verify the backup to find every damaged file, then back up the phone again to copy them while it still has them.";
    Err(said + &left_behind(found))
}

/// The warning for test copies that could not be deleted, or nothing.
fn left_behind(found: &Found) -> String {
    match &found.temp_left {
        Some(path) => format!(
            " Some of the test copies could not be deleted: they are still in {}. Delete that folder yourself.",
            path.display()
        ),
        None => String::new(),
    }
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

/// How many files and apps are in one list of test copies that could not be made or were not
/// kept: an app may have several installers.
fn copy_counts(list: &[(String, bool)]) -> (usize, usize) {
    let files = list.iter().filter(|(_, app)| !*app).count();
    let apps = app_count(
        list.iter()
            .filter(|(_, app)| *app)
            .map(|(path, _)| path.as_str()),
    );
    (files, apps)
}

/// How many apps have a test copy in either list that could not be made or was not kept.
fn affected_apps(found: &Found) -> usize {
    app_count(
        found
            .no_room
            .iter()
            .chain(&found.no_copy)
            .filter(|(_, app)| *app)
            .map(|(path, _)| path.as_str()),
    )
}

/// Up to three paths joined for the user, with ", " between them.
fn some_paths<'a>(paths: impl Iterator<Item = &'a str>) -> String {
    paths.take(3).collect::<Vec<_>>().join(", ")
}

/// How many apps the installer files at `paths` belong to: an app may come in several.
fn app_count<'a>(paths: impl Iterator<Item = &'a str>) -> usize {
    paths
        .filter_map(|path| path.split('/').nth(1))
        .collect::<BTreeSet<_>>()
        .len()
}

/// "3 files", "2 apps" or "3 files and 2 apps": how many files and apps.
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

/// The words for a test restore that found nothing wrong with the backup but could not make
/// some test copies on this computer: no room for those in `no_room`, and an antivirus program
/// may have taken those in `no_copy`.
fn no_room_words(found: &Found) -> String {
    let (no_room_files, no_room_apps) = copy_counts(&found.no_room);
    let (no_copy_files, no_copy_apps) = copy_counts(&found.no_copy);
    let mut said = match found.no_room.as_slice() {
        [(path, _)] => format!(
            "The test restore could not finish: this computer has no room for a test copy of {path}."
        ),
        many => format!(
            "The test restore could not finish: this computer has no room for test copies of {}, for example {}.",
            copies(no_room_files, no_room_apps),
            some_paths(many.iter().map(|(path, _)| path.as_str()))
        ),
    };
    if !found.no_copy.is_empty() {
        match found.no_copy.as_slice() {
            [(path, _)] => {
                said += &format!(
                    " It also did not keep the test copy of {path}. An antivirus program may have taken it away."
                );
            }
            many => {
                said += &format!(
                    " It also did not keep the test copies of {}, for example {}. An antivirus program may have taken them away.",
                    copies(no_copy_files, no_copy_apps),
                    some_paths(many.iter().map(|(path, _)| path.as_str()))
                );
            }
        }
    }
    let other = copies(
        found
            .files
            .saturating_sub(no_room_files)
            .saturating_sub(no_copy_files),
        found.apps.saturating_sub(affected_apps(found)),
    );
    if !other.is_empty() {
        said += &format!(" The other {other} came back exactly as they were backed up.");
    }
    said += &read_fine(found);
    let drive = match found.scratch_drive {
        "" => "the system drive",
        drive => drive,
    };
    if found.no_copy.is_empty() {
        said + &format!(" Free some space on {drive}, then try again. The backup was not changed.")
    } else {
        said + &format!(
            " Free some space on {drive} and look in your antivirus program for what it blocked, then try again. The backup was not changed."
        )
    }
}

/// The words for a test restore that found nothing wrong with the backup but this computer did
/// not keep some test copies.
fn no_copy_words(found: &Found) -> String {
    let (no_copy_files, no_copy_apps) = copy_counts(&found.no_copy);
    let mut said = match found.no_copy.as_slice() {
        [(path, _)] => format!(
            "The test restore could not finish: this computer did not keep the test copy of {path}. An antivirus program may have taken it away."
        ),
        many => format!(
            "The test restore could not finish: this computer did not keep the test copies of {}, for example {}. An antivirus program may have taken them away.",
            copies(no_copy_files, no_copy_apps),
            some_paths(many.iter().map(|(path, _)| path.as_str()))
        ),
    };
    let other = copies(
        found.files.saturating_sub(no_copy_files),
        found.apps.saturating_sub(no_copy_apps),
    );
    if !other.is_empty() {
        said += &format!(" The other {other} came back exactly as they were backed up.");
    }
    said += &read_fine(found);
    said + " Look in your antivirus program for what it blocked, then try again. The backup was not changed."
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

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
            installers: 2,
            kinds: vec![("Contacts", 812), ("Call history", 1)],
            ..Found::default()
        };

        assert_eq!(
            words(&found).unwrap(),
            "Test restore passed. 51 files and 2 apps came back exactly as they were backed up. Personal data read back fine: 812 contacts, 1 call. The test copies were deleted."
        );
    }

    #[test]
    fn app_count_counts_apps_not_installer_files() {
        let one = [
            "apps/com.a/base.apk",
            "apps/com.a/split_config.en.apk",
            "apps/com.a/split_config.he.apk",
            "apps/com.a/split_config.xx.apk",
            "apps/com.a/split_config.zh.apk",
        ];
        let two = [
            "apps/com.a/base.apk",
            "apps/com.a/split_config.en.apk",
            "apps/com.b/base.apk",
        ];
        let none: [&str; 0] = [];

        assert_eq!(app_count(one.into_iter()), 1);
        assert_eq!(app_count(two.into_iter()), 2);
        assert_eq!(app_count(none.into_iter()), 0);
    }

    #[test]
    fn a_pass_counts_apps_not_their_installer_files() {
        let found = Found {
            files: 3,
            apps: 1,
            installers: 5,
            ..Found::default()
        };

        assert_eq!(
            words(&found).unwrap(),
            "Test restore passed. 3 files and 1 app came back exactly as they were backed up. The test copies were deleted."
        );
    }

    #[test]
    fn a_failure_counts_installer_files_not_apps() {
        let found = Found {
            files: 3,
            apps: 1,
            installers: 5,
            bad: vec![("apps/com.a/split_config.en.apk".into(), Problem::Changed)],
            ..Found::default()
        };

        let said = words(&found).unwrap_err();

        assert!(
            said.contains(
                "1 of the 8 read back came back different from what was backed up, for example apps/com.a/split_config.en.apk."
            ),
            "{said}"
        );
    }

    #[test]
    fn no_room_for_parts_of_one_app_counts_it_once() {
        let found = Found {
            files: 3,
            apps: 2,
            installers: 6,
            no_room: vec![
                ("apps/com.a/base.apk".into(), true),
                ("apps/com.a/split_config.en.apk".into(), true),
            ],
            ..Found::default()
        };

        let said = words(&found).unwrap_err();

        assert_eq!(
            said,
            "The test restore could not finish: this computer has no room for test copies of 1 app, for example apps/com.a/base.apk, apps/com.a/split_config.en.apk. The other 3 files and 1 app came back exactly as they were backed up. Free some space on the system drive, then try again. The backup was not changed."
        );
    }

    #[test]
    fn a_drill_refuses_a_checksum_file_with_unreadable_lines() {
        let root = tempfile::tempdir().unwrap();
        let sum = plain_file(root.path(), REL, b"photo");
        fs::write(
            root.path().join(crate::backup::CHECKSUMS),
            format!("{sum}  {REL}\nnot a checksum line\n"),
        )
        .unwrap();
        let quiet = |_: Msg| {};

        let got = drill(root.path(), 1, &quiet);

        assert!(
            matches!(&got, Err(e) if e.contains("cannot be trusted")),
            "{got:?}"
        );
    }

    #[test]
    fn a_drill_refuses_a_checksum_file_with_conflicting_lines() {
        let root = tempfile::tempdir().unwrap();
        let sum = plain_file(root.path(), REL, b"photo");
        let other = "0".repeat(64);
        let second = "1".repeat(64);
        fs::write(
            root.path().join(crate::backup::CHECKSUMS),
            format!(
                "{sum}  {REL}\n{other}  files/DCIM/other.jpg\n{second}  files/DCIM/other.jpg\n"
            ),
        )
        .unwrap();
        let quiet = |_: Msg| {};

        let got = drill(root.path(), 1, &quiet);

        assert!(
            matches!(&got, Err(e) if e.contains("cannot be trusted")),
            "{got:?}"
        );
    }

    #[test]
    fn a_drill_refuses_a_checksum_file_whose_signature_was_tampered_with() {
        let root = tempfile::tempdir().unwrap();
        let sum = plain_file(root.path(), REL, b"photo");
        fs::write(
            root.path().join(crate::backup::CHECKSUMS),
            format!("{sum}  {REL}\n"),
        )
        .unwrap();
        crate::password::set_password(root.path(), "pw", crate::password::Scope::All).unwrap();
        let root = SealedTemp(root);
        let other = "0".repeat(64);
        fs::write(
            root.path().join(crate::backup::CHECKSUMS),
            format!("{other}  {REL}\n"),
        )
        .unwrap();
        let quiet = |_: Msg| {};

        let got = drill(root.path(), 1, &quiet);

        assert!(
            matches!(&got, Err(e) if e.contains("cannot be trusted")),
            "{got:?}"
        );
    }

    #[test]
    fn a_drill_refuses_a_backup_file_replaced_by_a_link_to_outside() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let sum = plain_file(root.path(), REL, b"photo");
        fs::write(
            root.path().join(crate::backup::CHECKSUMS),
            format!("{sum}  {REL}\n"),
        )
        .unwrap();
        fs::write(outside.path().join("big.bin"), b"photo").unwrap();
        let folder = root.path().join("files").join("DCIM");
        fs::remove_dir_all(&folder).unwrap();
        crate::disk::link_folder(outside.path(), &folder);
        let quiet = |_: Msg| {};

        let got = drill(root.path(), 1, &quiet);

        assert!(got.is_err(), "{got:?}");
        assert_eq!(fs::read(outside.path().join("big.bin")).unwrap(), b"photo");
    }

    #[cfg(unix)]
    #[test]
    fn a_drill_refuses_a_checksum_file_replaced_by_a_link_to_outside() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let sum = plain_file(root.path(), REL, b"photo");
        fs::write(
            outside.path().join(crate::backup::CHECKSUMS),
            format!("{sum}  {REL}\n"),
        )
        .unwrap();
        std::os::unix::fs::symlink(
            outside.path().join(crate::backup::CHECKSUMS),
            root.path().join(crate::backup::CHECKSUMS),
        )
        .unwrap();
        let quiet = |_: Msg| {};

        let got = drill(root.path(), 1, &quiet);

        assert!(
            matches!(&got, Err(e) if e.contains("checksum file could not be read")),
            "{got:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_drill_does_not_read_personal_data_replaced_by_a_link_to_outside() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let sum = plain_file(root.path(), REL, b"photo");
        fs::write(
            root.path().join(crate::backup::CHECKSUMS),
            format!("{sum}  {REL}\n"),
        )
        .unwrap();
        fs::create_dir_all(root.path().join("data")).unwrap();
        let contacts = "Row: 0 contact_id=1, mimetype=vnd.android.cursor.item/name, display_name=Outside, data1=1\n";
        fs::write(outside.path().join("contacts.txt"), contacts).unwrap();
        std::os::unix::fs::symlink(
            outside.path().join("contacts.txt"),
            root.path().join("data").join("contacts.txt"),
        )
        .unwrap();
        let quiet = |_: Msg| {};

        let said = drill(root.path(), 1, &quiet).unwrap();

        assert!(!said.contains("Personal data"), "{said}");
        assert_eq!(
            fs::read_to_string(outside.path().join("contacts.txt")).unwrap(),
            contacts
        );
    }

    #[test]
    fn a_test_restore_whose_copies_could_not_be_deleted_does_not_say_they_were() {
        let root = tempfile::tempdir().unwrap();
        let sum = plain_file(root.path(), REL, b"photo");
        fs::write(
            root.path().join(crate::backup::CHECKSUMS),
            format!("{sum}  {REL}\n"),
        )
        .unwrap();
        let mut scratch = Scratch::new().unwrap();
        let stuck = scratch.batch().unwrap();
        let leftover = scratch.path().to_path_buf();
        #[cfg(windows)]
        let held = {
            use std::os::windows::fs::OpenOptionsExt;
            let at = stuck.join("held");
            fs::write(&at, "held").unwrap();
            fs::OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(&at)
                .unwrap()
        };
        #[cfg(unix)]
        let locked = {
            use std::os::unix::fs::PermissionsExt;
            let at = stuck.join("stuck");
            fs::create_dir(&at).unwrap();
            fs::write(at.join("held"), "held").unwrap();
            fs::set_permissions(&at, fs::Permissions::from_mode(0o500)).unwrap();
            at
        };
        let quiet = |_: Msg| {};

        let said =
            drill_in(root.path(), 1, scratch, &quiet, &|| false).unwrap_or_else(|e| panic!("{e}"));

        #[cfg(windows)]
        drop(held);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&locked, fs::Permissions::from_mode(0o700));
        }
        assert!(!said.contains("The test copies were deleted."), "{said}");
        assert!(said.contains(&leftover.display().to_string()), "{said}");
        let _ = fs::remove_dir_all(&leftover);
    }

    #[test]
    fn a_drill_counts_an_app_with_several_parts_once() {
        let root = tempfile::tempdir().unwrap();
        let file_sum = plain_file(root.path(), "files/DCIM/photo.jpg", b"photo");
        let parts = [
            "apps/com.a/base.apk",
            "apps/com.a/split_config.en.apk",
            "apps/com.a/split_config.he.apk",
        ];
        let mut checksums = format!("{file_sum}  files/DCIM/photo.jpg\n");
        for part in parts {
            let at = root.path().join(part);
            fs::create_dir_all(at.parent().unwrap()).unwrap();
            let mut zip = zip::ZipWriter::new(fs::File::create(&at).unwrap());
            zip.start_file(
                "AndroidManifest.xml",
                zip::write::SimpleFileOptions::default(),
            )
            .unwrap();
            io::Write::write_all(&mut zip, b"manifest").unwrap();
            zip.finish().unwrap();
            checksums += &format!("{}  {part}\n", crate::backup::sha256(&at).unwrap());
        }
        fs::write(root.path().join(crate::backup::CHECKSUMS), checksums).unwrap();
        let quiet = |_: Msg| {};

        let said = drill(root.path(), 1, &quiet).unwrap();

        assert_eq!(
            said,
            "Test restore passed. 1 file and 1 app came back exactly as they were backed up. The test copies were deleted."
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

        assert!(opens_as_installer(&apk).unwrap());
        assert!(!opens_as_installer(&text).unwrap());
        assert!(opens_as_installer(&dir.path().join("missing.apk")).is_err());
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
            installers: 2,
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
            installers: 2,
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
    fn no_room_names_the_drive_the_test_copies_are_on() {
        let said = |drive| {
            words(&Found {
                files: 1,
                no_room: vec![("files/DCIM/film.mp4".into(), false)],
                scratch_drive: drive,
                ..Found::default()
            })
            .unwrap_err()
        };

        assert!(
            said("the drive that holds your home folder").contains(
                "Free some space on the drive that holds your home folder, then try again."
            )
        );
        assert!(
            said("the system drive")
                .contains("Free some space on the system drive, then try again.")
        );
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
    fn one_file_not_kept_names_it_and_says_the_others_came_back() {
        let found = Found {
            files: 52,
            apps: 2,
            installers: 2,
            no_copy: vec![("files/DCIM/film.mp4".into(), false)],
            ..Found::default()
        };

        let said = words(&found).unwrap_err();

        assert_eq!(
            said,
            "The test restore could not finish: this computer did not keep the test copy of files/DCIM/film.mp4. An antivirus program may have taken it away. The other 51 files and 2 apps came back exactly as they were backed up. Look in your antivirus program for what it blocked, then try again. The backup was not changed."
        );
        assert!(!said.starts_with("Test restore failed"), "{said}");
    }

    #[test]
    fn several_files_not_kept_are_counted_and_named() {
        let found = Found {
            files: 52,
            apps: 2,
            installers: 2,
            no_copy: vec![
                ("files/DCIM/a.mp4".into(), false),
                ("files/DCIM/b.mp4".into(), false),
            ],
            ..Found::default()
        };

        let said = words(&found).unwrap_err();

        assert_eq!(
            said,
            "The test restore could not finish: this computer did not keep the test copies of 2 files, for example files/DCIM/a.mp4, files/DCIM/b.mp4. An antivirus program may have taken them away. The other 50 files and 2 apps came back exactly as they were backed up. Look in your antivirus program for what it blocked, then try again. The backup was not changed."
        );
        assert!(!said.starts_with("Test restore failed"), "{said}");
    }

    #[test]
    fn no_copy_words_say_personal_data_read_back_fine() {
        let found = Found {
            files: 1,
            kinds: vec![("Contacts", 812)],
            no_copy: vec![("files/DCIM/film.mp4".into(), false)],
            ..Found::default()
        };

        assert_eq!(
            words(&found).unwrap_err(),
            "The test restore could not finish: this computer did not keep the test copy of files/DCIM/film.mp4. An antivirus program may have taken it away. Personal data read back fine: 812 contacts. Look in your antivirus program for what it blocked, then try again. The backup was not changed."
        );
    }

    #[test]
    fn no_room_and_lost_copies_say_both() {
        let found = Found {
            files: 52,
            apps: 2,
            installers: 2,
            no_room: vec![("files/DCIM/film.mp4".into(), false)],
            no_copy: vec![("files/DCIM/photo.jpg".into(), false)],
            ..Found::default()
        };

        let said = words(&found).unwrap_err();

        assert_eq!(
            said,
            "The test restore could not finish: this computer has no room for a test copy of files/DCIM/film.mp4. It also did not keep the test copy of files/DCIM/photo.jpg. An antivirus program may have taken it away. The other 50 files and 2 apps came back exactly as they were backed up. Free some space on the system drive and look in your antivirus program for what it blocked, then try again. The backup was not changed."
        );
        assert!(!said.starts_with("Test restore failed"), "{said}");
    }

    #[test]
    fn both_lists_count_an_app_they_share_once() {
        let found = Found {
            files: 10,
            apps: 3,
            installers: 4,
            no_room: vec![
                ("files/DCIM/film.mp4".into(), false),
                ("apps/com.a/base.apk".into(), true),
            ],
            no_copy: vec![
                ("apps/com.a/split_config.en.apk".into(), true),
                ("files/DCIM/photo.jpg".into(), false),
            ],
            ..Found::default()
        };

        let said = words(&found).unwrap_err();

        assert_eq!(
            said,
            "The test restore could not finish: this computer has no room for test copies of 1 file and 1 app, for example files/DCIM/film.mp4, apps/com.a/base.apk. It also did not keep the test copies of 1 file and 1 app, for example apps/com.a/split_config.en.apk, files/DCIM/photo.jpg. An antivirus program may have taken them away. The other 8 files and 2 apps came back exactly as they were backed up. Free some space on the system drive and look in your antivirus program for what it blocked, then try again. The backup was not changed."
        );
    }

    #[test]
    fn a_lost_copy_with_a_damaged_file_still_fails() {
        let found = Found {
            files: 10,
            bad: vec![("files/DCIM/a.jpg".into(), Problem::Changed)],
            no_copy: vec![("files/DCIM/film.mp4".into(), false)],
            ..Found::default()
        };

        let said = words(&found).unwrap_err();

        assert_eq!(
            said,
            "Test restore failed. 1 of the 9 read back came back different from what was backed up, for example files/DCIM/a.jpg. 1 file could not be tested because this computer did not keep the test copy, for example files/DCIM/film.mp4. Verify the backup to find every damaged file, then back up the phone again to copy them while it still has them."
        );
    }

    #[test]
    fn no_room_words_say_personal_data_read_back_fine() {
        let with_others = Found {
            files: 52,
            apps: 2,
            installers: 2,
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

    const BIG: usize = (4 << 18) + 17;
    const REL: &str = "files/DCIM/big.bin";

    fn content(n: usize) -> Vec<u8> {
        (0..n).map(|i| (i % 251) as u8).collect()
    }

    fn plain_file(root: &Path, rel: &str, bytes: &[u8]) -> String {
        let at = root.join(rel);
        fs::create_dir_all(at.parent().unwrap()).unwrap();
        fs::write(&at, bytes).unwrap();
        crate::backup::sha256(&at).unwrap()
    }

    struct SealedTemp(tempfile::TempDir);

    impl SealedTemp {
        fn path(&self) -> &Path {
            self.0.path()
        }
    }

    impl Drop for SealedTemp {
        fn drop(&mut self) {
            crate::password::forget(self.0.path());
        }
    }

    fn sealed_file(bytes: &[u8]) -> (SealedTemp, String, String) {
        let dir = tempfile::tempdir().unwrap();
        crate::password::set_password(dir.path(), "pw", crate::password::Scope::All).unwrap();
        let root = SealedTemp(dir);
        let at = root.path().join(REL);
        fs::create_dir_all(at.parent().unwrap()).unwrap();
        let sealed = crate::store::write_file(root.path(), &at, bytes).unwrap();
        let rel = crate::backup::rel(root.path(), &sealed);
        let sum = crate::backup::sha256(&sealed).unwrap();
        (root, rel, sum)
    }

    struct Stops {
        copy: PathBuf,
        count: Cell<usize>,
        after: usize,
    }

    impl Stops {
        fn new(copy: PathBuf, after: usize) -> Self {
            Self {
                copy,
                count: Cell::new(0),
                after,
            }
        }

        fn stop(&self) -> bool {
            if !self.copy.exists() {
                return false;
            }
            if self.count.get() >= self.after {
                return true;
            }
            self.count.set(self.count.get() + 1);
            self.count.get() >= self.after
        }
    }

    #[test]
    fn stopping_in_the_first_read_ends_read_back_early_plain_and_sealed() {
        let bytes = content(BIG);

        let root = tempfile::tempdir().unwrap();
        let sum = plain_file(root.path(), REL, &bytes);
        let into = tempfile::tempdir().unwrap();
        let asked = Cell::new(0);
        let stop = || {
            asked.set(asked.get() + 1);
            asked.get() >= 2
        };
        let got = read_back(root.path(), REL, &sum, into.path(), 0, false, &stop);
        assert_eq!(got, Err(Problem::Unread));
        assert_eq!(asked.get(), 3);
        assert_eq!(fs::read_dir(into.path()).unwrap().count(), 0);
        assert_eq!(fs::read(root.path().join(REL)).unwrap(), bytes);

        let (root, rel, sum) = sealed_file(&bytes);
        let before = fs::read(root.path().join(&rel)).unwrap();
        let into = tempfile::tempdir().unwrap();
        let asked = Cell::new(0);
        let stop = || {
            asked.set(asked.get() + 1);
            asked.get() >= 2
        };
        let got = read_back(root.path(), &rel, &sum, into.path(), 0, false, &stop);
        assert_eq!(got, Err(Problem::Unread));
        assert_eq!(asked.get(), 3);
        assert_eq!(fs::read_dir(into.path()).unwrap().count(), 0);
        assert_eq!(fs::read(root.path().join(&rel)).unwrap(), before);
    }

    #[test]
    fn stopping_in_the_second_read_ends_read_back_early_plain_and_sealed() {
        let bytes = content(BIG);

        let root = tempfile::tempdir().unwrap();
        let sum = plain_file(root.path(), REL, &bytes);
        let into = tempfile::tempdir().unwrap();
        let copy = into.path().join("0-big.bin");
        let stops = Stops::new(copy.clone(), 2);
        let got = read_back(root.path(), REL, &sum, into.path(), 0, false, &|| {
            stops.stop()
        });
        assert_eq!(got, Err(Problem::NoCopy));
        assert_eq!(stops.count.get(), 2);
        assert!(!copy.exists());
        assert_eq!(fs::read_dir(into.path()).unwrap().count(), 0);

        let (root, rel, sum) = sealed_file(&bytes);
        let into = tempfile::tempdir().unwrap();
        let copy = into.path().join("0-big.bin");
        let stops = Stops::new(copy.clone(), 2);
        let got = read_back(root.path(), &rel, &sum, into.path(), 0, false, &|| {
            stops.stop()
        });
        assert_eq!(got, Err(Problem::Unread));
        assert_eq!(stops.count.get(), 2);
        assert!(!copy.exists());
        assert_eq!(fs::read_dir(into.path()).unwrap().count(), 0);
    }

    #[test]
    fn stopping_in_the_third_read_ends_read_back_early_for_a_sealed_file() {
        let bytes = content(BIG);
        let (root, rel, sum) = sealed_file(&bytes);
        let into = tempfile::tempdir().unwrap();
        let copy = into.path().join("0-big.bin");
        // How often the second and third read ask when nothing stops them; the first read's asks
        // do not count because the copy is not there yet.
        let never = Stops::new(copy.clone(), usize::MAX);
        let whole = read_back(root.path(), &rel, &sum, into.path(), 0, false, &|| {
            never.stop()
        });
        assert_eq!(whole, Ok(()));
        // The third read, of the copy, asks once per 256 KB block and once at the end.
        let third_read_asks = BIG.div_ceil(1 << 18) + 1;
        let all_asks = never.count.get();
        assert!(third_read_asks + 3 < all_asks, "{all_asks}");
        // Stop on the third ask of the third read: early in the read of the copy.
        let stop_in_third = all_asks - third_read_asks + 3;
        let stops = Stops::new(copy.clone(), stop_in_third);
        let got = read_back(root.path(), &rel, &sum, into.path(), 0, false, &|| {
            stops.stop()
        });
        assert_eq!(got, Err(Problem::NoCopy));
        assert_eq!(stops.count.get(), stop_in_third);
        assert!(!copy.exists());
        assert_eq!(fs::read_dir(into.path()).unwrap().count(), 0);
    }

    #[test]
    fn a_copy_lost_before_it_is_read_back_is_no_problem_of_the_backup() {
        let (root, rel, sum) = sealed_file(b"photo");
        let into = tempfile::tempdir().unwrap();
        let copy = into.path().join("0-big.bin");
        // The copy is deleted while the backup's own file is read, before the copy is opened.
        let stop = || {
            let _ = fs::remove_file(&copy);
            false
        };
        let got = read_back(root.path(), &rel, &sum, into.path(), 0, false, &stop);
        assert_eq!(got, Err(Problem::NoCopy));
        assert!(!copy.exists());
    }

    #[test]
    fn a_missing_copy_folder_is_no_problem_of_the_backup_only_when_the_file_is_whole() {
        let root = tempfile::tempdir().unwrap();
        let sum = plain_file(root.path(), REL, b"photo");
        let missing = root.path().join("no-such-folder");

        let got = read_back(root.path(), REL, &sum, &missing, 0, false, &|| false);
        assert_eq!(got, Err(Problem::NoCopy));

        let damaged = tempfile::tempdir().unwrap();
        let damaged_sum = plain_file(damaged.path(), REL, b"photo");
        fs::write(damaged.path().join(REL), b"changed").unwrap();
        let got = read_back(
            damaged.path(),
            REL,
            &damaged_sum,
            &missing,
            0,
            false,
            &|| false,
        );
        assert_ne!(got, Err(Problem::NoCopy));

        let gone = tempfile::tempdir().unwrap();
        let gone_sum = plain_file(gone.path(), REL, b"photo");
        fs::remove_file(gone.path().join(REL)).unwrap();
        let got = read_back(gone.path(), REL, &gone_sum, &missing, 0, false, &|| false);
        assert_ne!(got, Err(Problem::NoCopy));
    }

    #[test]
    fn a_changed_copy_is_no_problem_of_the_backup() {
        let root = tempfile::tempdir().unwrap();
        let sum = plain_file(root.path(), REL, b"photo");
        let into = tempfile::tempdir().unwrap();
        let copy = into.path().join("0-big.bin");
        let stop = || {
            if copy.exists() {
                fs::write(&copy, b"changed").unwrap();
            }
            false
        };
        let got = read_back(root.path(), REL, &sum, into.path(), 0, false, &stop);
        assert_eq!(got, Err(Problem::NoCopy));
        assert!(!copy.exists());

        let (root, rel, sum) = sealed_file(b"photo");
        let into = tempfile::tempdir().unwrap();
        let copy = into.path().join("0-big.bin");
        let stop = || {
            if copy.exists() {
                fs::write(&copy, b"changed").unwrap();
            }
            false
        };
        let got = read_back(root.path(), &rel, &sum, into.path(), 0, false, &stop);
        assert_eq!(got, Err(Problem::NoCopy));
        assert!(!copy.exists());
    }

    #[test]
    fn an_app_copy_changed_before_it_opens_is_no_problem_of_the_backup() {
        let root = tempfile::tempdir().unwrap();
        let rel = "apps/com.a/base.apk";
        let at = root.path().join(rel);
        fs::create_dir_all(at.parent().unwrap()).unwrap();
        let mut zip = zip::ZipWriter::new(fs::File::create(&at).unwrap());
        zip.start_file(
            "AndroidManifest.xml",
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        io::Write::write_all(&mut zip, b"manifest").unwrap();
        zip.finish().unwrap();
        let sum = crate::backup::sha256(&at).unwrap();
        let into = tempfile::tempdir().unwrap();
        let copy = into.path().join("0-base.apk");
        let asks = Cell::new(0);
        let overwritten = Cell::new(false);
        // Overwrite the copy at the second ask while it is hashed: the read gets the data once
        // and asks once more at its end, so the hash still matches.
        let stop = || {
            if !copy.exists() {
                return false;
            }
            asks.set(asks.get() + 1);
            if asks.get() == 2 {
                fs::write(&copy, b"short").unwrap();
                overwritten.set(true);
            }
            false
        };
        let got = read_back(root.path(), rel, &sum, into.path(), 0, true, &stop);
        assert_eq!(got, Err(Problem::NoCopy));
        assert!(overwritten.get());
        assert!(!copy.exists());
    }

    #[test]
    fn a_backup_file_removed_while_a_sealed_copy_is_made_is_missing() {
        let (root, rel, sum) = sealed_file(b"photo");
        let backup = root.path().join(&rel);
        let into = tempfile::tempdir().unwrap();
        let deleted = Cell::new(false);
        let stop = || {
            if !deleted.get() {
                fs::remove_file(&backup).unwrap();
                deleted.set(true);
            }
            false
        };
        let got = read_back(root.path(), &rel, &sum, into.path(), 0, false, &stop);
        assert_eq!(got, Err(Problem::Missing));
        assert!(deleted.get());
        assert!(!backup.exists());
        assert_eq!(fs::read_dir(into.path()).unwrap().count(), 0);
    }

    #[test]
    fn after_stop_ends_the_second_read_the_backup_file_is_not_opened_again() {
        let (root, rel, sum) = sealed_file(b"photo");
        let backup = root.path().join(&rel);
        let into = tempfile::tempdir().unwrap();
        let copy = into.path().join("0-big.bin");
        // The copy is there from the second read on. The backup's file is deleted as that read
        // is stopped, so opening it once more would say Missing.
        let stop = || {
            if copy.exists() {
                let _ = fs::remove_file(&backup);
                return true;
            }
            false
        };
        let got = read_back(root.path(), &rel, &sum, into.path(), 0, false, &stop);
        assert_eq!(got, Err(Problem::Unread));
        assert!(!backup.exists());
        assert_eq!(fs::read_dir(into.path()).unwrap().count(), 0);
    }

    #[test]
    fn an_app_file_whole_in_the_backup_but_not_an_installer_is_changed() {
        let root = tempfile::tempdir().unwrap();
        let rel = "apps/com.a/base.apk";
        let sum = plain_file(root.path(), rel, b"not an installer");
        let into = tempfile::tempdir().unwrap();

        let got = read_back(root.path(), rel, &sum, into.path(), 0, true, &|| false);

        assert_eq!(got, Err(Problem::Changed));
    }

    #[test]
    fn a_damaged_file_in_the_backup_is_still_changed() {
        let root = tempfile::tempdir().unwrap();
        let sum = plain_file(root.path(), REL, b"photo");
        fs::write(root.path().join(REL), b"damaged").unwrap();
        let into = tempfile::tempdir().unwrap();

        let got = read_back(root.path(), REL, &sum, into.path(), 0, false, &|| false);

        assert_eq!(got, Err(Problem::Changed));
    }

    fn contents(root: &Path) -> Vec<(PathBuf, Vec<u8>)> {
        let mut all = Vec::new();
        let mut dirs = vec![root.to_path_buf()];
        while let Some(dir) = dirs.pop() {
            for entry in fs::read_dir(dir).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    dirs.push(path);
                } else {
                    all.push((path.clone(), fs::read(&path).unwrap()));
                }
            }
        }
        all.sort();
        all
    }

    #[test]
    fn a_whole_test_restore_stopped_mid_file_gives_the_stop_words() {
        let root = tempfile::tempdir().unwrap();
        let big = content(BIG);
        let big_sum = plain_file(root.path(), "files/DCIM/film.mp4", &big);
        let small_sum = plain_file(root.path(), "files/Movies/note.txt", b"small");
        fs::write(
            root.path().join(crate::backup::CHECKSUMS),
            format!("{big_sum}  files/DCIM/film.mp4\n{small_sum}  files/Movies/note.txt\n"),
        )
        .unwrap();
        let quiet = |_: Msg| {};
        assert!(
            drill_until(root.path(), 1, &quiet, &|| false)
                .unwrap()
                .starts_with("Test restore passed.")
        );
        let before = contents(root.path());

        let asked = Cell::new(0);
        let stop = || {
            asked.set(asked.get() + 1);
            asked.get() >= 3
        };
        let got = drill_until(root.path(), 1, &quiet, &stop);

        assert_eq!(got, Err(STOPPED_TEST.into()));
        // Once before the file, twice in it, once more to see whether to check the backup is
        // whole, and once after it.
        assert_eq!(asked.get(), 5);
        assert_eq!(contents(root.path()), before);
    }
}
