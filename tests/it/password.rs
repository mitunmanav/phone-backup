//! A password on a backup made from a phone: sealing every file and opening them again.

use crate::common::{FakePhone, TIME, back_up, files_only, folder};
use phone_backup::backup::{Pick, adb_backup, verify};
use phone_backup::disk::{is_staging, walk};
use phone_backup::library::runs;
use phone_backup::password::{
    SIGNED_LISTS, Scope, forget, protect, set_password, unlock, unprotect,
};
use phone_backup::restore::restore_version;
use phone_backup::store::{is_sealed, plain_path, read_file};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

fn quiet(_: phone_backup::job::Msg) {}

/// Every file under `root/files`, as (path without `.pbenc`, contents).
fn contents(root: &Path) -> Vec<(String, Vec<u8>)> {
    let mut all: Vec<_> = walk(&root.join("files"), |_| false)
        .files
        .into_iter()
        .map(|f| {
            let plain = plain_path(&f.path).to_string_lossy().into_owned();
            (plain, read_file(&f.path).unwrap().to_vec())
        })
        .collect();
    all.sort();
    all
}

#[test]
fn turning_protection_on_and_off_keeps_every_file_readable() {
    let phone = FakePhone::new();
    phone.put("/sdcard/DCIM/a.jpg", "photo");
    phone.put("/sdcard/Documents/it's $x.txt", "awkward name");
    phone.put("/sdcard/Documents/empty.txt", "");
    let dest = folder();
    let root = back_up(&phone, dest.path());
    let before = contents(&root);

    set_password(&root, "pw", Scope::All).unwrap();
    protect(&root, &quiet).unwrap();
    let sealed = walk(&root.join("files"), |_| false).files;
    assert!(sealed.iter().all(|f| is_sealed(&f.path)), "{sealed:?}");
    assert_eq!(contents(&root), before);
    assert!(verify(&root, &quiet).unwrap().starts_with("All "));

    unprotect(&root, &quiet).unwrap();
    let open = walk(&root.join("files"), |_| false).files;
    assert!(open.iter().all(|f| !is_sealed(&f.path)), "{open:?}");
    assert_eq!(contents(&root), before);
    assert!(verify(&root, &quiet).unwrap().starts_with("All "));
    forget(&root);
}

/// A copy of a backup with a password made by Phone Backup 2.1, whose files are sealed in the
/// older form and whose checksum list has no key check: password `pw`, everything protected,
/// `files/DCIM/a.jpg` backed up twice. Deleted when the test ends.
fn backup_sealed_by_2_1() -> (tempfile::TempDir, std::path::PathBuf) {
    fn copy(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).unwrap();
        for e in std::fs::read_dir(from).unwrap() {
            let e = e.unwrap();
            if e.file_type().unwrap().is_dir() {
                copy(&e.path(), &to.join(e.file_name()));
            } else {
                std::fs::copy(e.path(), to.join(e.file_name())).unwrap();
            }
        }
    }
    let dest = folder();
    let root = dest.path().join("Pixel_FAKE0001");
    copy(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/it/data/sealed-by-2.1"),
        &root,
    );
    (dest, root)
}

#[test]
fn the_run_records_an_older_version_wrote_read_as_written() {
    let (_dest, root) = backup_sealed_by_2_1();

    let runs = runs(&root);

    let named = |p: &str| p.to_string();
    assert_eq!(runs.len(), 2);
    let (first, second) = (&runs[0], &runs[1]);
    assert_eq!(
        (
            first.name.as_str(),
            first.when,
            first.seq,
            first.how.as_str()
        ),
        ("2026-12-14_062528", 1797229528, 1, "USB or Wi-Fi")
    );
    assert_eq!(
        first
            .added
            .iter()
            .map(|(p, size)| (named(p.as_str()), *size))
            .collect::<Vec<_>>(),
        [
            (named("files/DCIM/a.jpg.pbenc"), 11),
            (named("files/DCIM/b.jpg.pbenc"), 12),
            (named("files/Documents/note.txt.pbenc"), 6),
        ]
    );
    assert!(first.replaced.is_empty() && first.gone.is_empty());
    assert_eq!((second.when, second.seq), (1797229529, 2));
    assert_eq!(second.replaced.len(), 1);
    let kept = &second.replaced[0];
    assert_eq!(
        (kept.path.as_str(), kept.size, kept.sum.as_deref()),
        (
            "files/DCIM/a.jpg.pbenc",
            63,
            Some("1a672cd0024f051e39fb23dacbf2f45e3121b15003a722810a4fcc307f56ca29")
        )
    );
    for run in &runs {
        assert!(run.finished && !run.phone_times, "{run:?}");
        assert_eq!((run.bad_paths, run.damaged), (0, false), "{run:?}");
    }
}

#[test]
fn a_backup_sealed_by_an_older_version_still_opens_verifies_and_restores() {
    let (_dest, root) = backup_sealed_by_2_1();
    unlock(&root, "pw").unwrap();

    // Its password file is signed but its lists never were (a build from before lists were
    // signed): they cannot be told from changed ones, so Verify says so of the lists alone, and
    // a restore asks first. Every file still opens and matches.
    let said = verify(&root, &quiet).unwrap_err();
    assert!(said.starts_with("The checksum file was changed"), "{said}");
    assert!(
        !said.contains(" are changed") && !said.contains(" is changed"),
        "{said}"
    );
    assert_eq!(
        *read_file(&root.join("files/Documents/note.txt")).unwrap(),
        *b"a note"
    );
    let go_on = || Pick {
        space_unknown_ok: true,
        ..files_only()
    };
    let new = FakePhone::new();
    let (said, failed) =
        restore_version(&new, "Pixel", &root, go_on(), None, None, false, &quiet).unwrap();
    assert_eq!(failed, 0, "{said}");
    assert_eq!(
        new.file("/sdcard/DCIM/a.jpg").as_deref(),
        Some(&b"first photo, edited"[..])
    );
    let first = runs(&root)[0].name.clone();
    let older = FakePhone::new();
    let (said, failed) = restore_version(
        &older,
        "Pixel",
        &root,
        go_on(),
        None,
        Some(&first),
        false,
        &quiet,
    )
    .unwrap();
    assert_eq!(failed, 0, "{said}");
    assert_eq!(
        older.file("/sdcard/DCIM/a.jpg").as_deref(),
        Some(&b"first photo"[..])
    );
    forget(&root);
}

/// A backup of two photos with everything protected, locked again, in which someone without
/// the password swapped the two sealed files and the two lines of the checksum list that name
/// them, so each sum still matches the file under its name.
fn backup_with_two_sealed_files_swapped() -> (tempfile::TempDir, std::path::PathBuf) {
    let phone = FakePhone::new();
    phone.put("/sdcard/DCIM/a.jpg", "photo a");
    phone.put("/sdcard/DCIM/b.jpg", "photo b");
    let dest = folder();
    let root = back_up(&phone, dest.path());
    set_password(&root, "pw", Scope::All).unwrap();
    protect(&root, &quiet).unwrap();
    forget(&root);

    let (a, b) = (
        root.join("files/DCIM/a.jpg.pbenc"),
        root.join("files/DCIM/b.jpg.pbenc"),
    );
    let (bytes_a, bytes_b) = (std::fs::read(&a).unwrap(), std::fs::read(&b).unwrap());
    std::fs::write(&a, &bytes_b).unwrap();
    std::fs::write(&b, &bytes_a).unwrap();
    let sums = root.join("checksums.sha256");
    let text = std::fs::read_to_string(&sums).unwrap();
    let swapped: String = text
        .lines()
        .map(|line| match line.split_once("  ") {
            Some((sum, "files/DCIM/a.jpg.pbenc")) => format!("{sum}  files/DCIM/b.jpg.pbenc\n"),
            Some((sum, "files/DCIM/b.jpg.pbenc")) => format!("{sum}  files/DCIM/a.jpg.pbenc\n"),
            _ => format!("{line}\n"),
        })
        .collect();
    assert_ne!(swapped, text);
    std::fs::write(&sums, swapped).unwrap();
    (dest, root)
}

#[test]
fn two_sealed_files_swapped_while_locked_are_not_restored_as_each_other() {
    let (_dest, root) = backup_with_two_sealed_files_swapped();
    unlock(&root, "pw").unwrap();

    let new = FakePhone::new();
    let stopped = restore_version(
        &new,
        "Pixel",
        &root,
        files_only(),
        None,
        None,
        false,
        &quiet,
    )
    .unwrap_err();
    assert!(stopped.contains("checksum file was changed"), "{stopped}");
    assert!(new.pushed().is_empty(), "{stopped}");
    // Told, the user goes on: the swapped files are still refused.
    let go_on = Pick {
        space_unknown_ok: true,
        ..files_only()
    };
    let (said, failed) =
        restore_version(&new, "Pixel", &root, go_on, None, None, false, &quiet).unwrap();

    assert_eq!(failed, 2, "{said}");
    assert!(new.file("/sdcard/DCIM/a.jpg").is_none(), "{said}");
    assert!(new.file("/sdcard/DCIM/b.jpg").is_none(), "{said}");
    assert!(said.contains("could not be copied"), "{said}");
    assert!(said.contains("checksum file was changed"), "{said}");
    forget(&root);
}

/// A backup with a password whose signature file, `checksums.sig`, was deleted: what it keeps
/// can no longer be told from a changed one, so verify, restore and app restore say so, and a
/// restore asks before it copies anything.
#[test]
fn a_deleted_signature_file_is_reported_and_a_restore_asks_first() {
    let phone = FakePhone::new();
    phone.put("/sdcard/DCIM/a.jpg", "photo a");
    let dest = folder();
    let root = back_up(&phone, dest.path());
    set_password(&root, "pw", Scope::Data).unwrap();
    std::fs::remove_file(root.join(SIGNED_LISTS)).unwrap();

    let verified = verify(&root, &quiet).unwrap_err();
    assert!(verified.contains("checksum file was changed"), "{verified}");

    let new = FakePhone::new();
    let (check, _) =
        restore_version(&new, "Pixel", &root, files_only(), None, None, true, &quiet).unwrap();
    assert!(check.contains("checksum file was changed"), "{check}");
    assert!(check.contains("You will be asked"), "{check}");
    let apps = Pick {
        files: false,
        data: false,
        ..Pick::default()
    };
    for pick in [files_only(), apps] {
        let e = restore_version(&new, "Pixel", &root, pick, None, None, false, &quiet).unwrap_err();
        assert!(e.contains("checksum file was changed"), "{e}");
        assert!(e.contains("Nothing was copied"), "{e}");
    }
    assert!(new.pushed().is_empty());

    let go_on = Pick {
        space_unknown_ok: true,
        ..files_only()
    };
    let (said, failed) =
        restore_version(&new, "Pixel", &root, go_on, None, None, false, &quiet).unwrap();
    assert_eq!(failed, 0, "{said}");
    assert_eq!(
        new.file("/sdcard/DCIM/a.jpg").as_deref(),
        Some(&b"photo a"[..])
    );
    forget(&root);
}

#[test]
fn verify_names_both_sealed_files_swapped_while_locked_and_the_changed_checksum_file() {
    let (_dest, root) = backup_with_two_sealed_files_swapped();
    unlock(&root, "pw").unwrap();

    let said = verify(&root, &quiet).unwrap_err();

    assert!(said.contains("2 files are changed"), "{said}");
    assert!(said.contains("files/DCIM/a.jpg.pbenc"), "{said}");
    assert!(said.contains("files/DCIM/b.jpg.pbenc"), "{said}");
    assert!(said.contains("checksum file was changed"), "{said}");
    forget(&root);
}

#[test]
fn a_checksum_line_changed_while_locked_is_caught_once_unlocked() {
    let phone = FakePhone::new();
    phone.put("/sdcard/DCIM/a.jpg", "photo a");
    phone.put("/sdcard/Documents/note.txt", "a note");
    let dest = folder();
    let root = back_up(&phone, dest.path());
    set_password(&root, "pw", Scope::Data).unwrap();
    protect(&root, &quiet).unwrap();
    forget(&root);
    // The photo is kept plain under this scope: someone changes it and its checksum line.
    std::fs::write(root.join("files/DCIM/a.jpg"), "not the photo").unwrap();
    let sums = root.join("checksums.sha256");
    let text = std::fs::read_to_string(&sums).unwrap();
    let new_sum = phone_backup::backup::sha256(&root.join("files/DCIM/a.jpg")).unwrap();
    let edited: String = text
        .lines()
        .map(|line| match line.split_once("  ") {
            Some((_, "files/DCIM/a.jpg")) => format!("{new_sum}  files/DCIM/a.jpg\n"),
            _ => format!("{line}\n"),
        })
        .collect();
    std::fs::write(&sums, edited).unwrap();

    unlock(&root, "pw").unwrap();
    let said = verify(&root, &quiet).unwrap_err();

    assert!(said.contains("checksum file was changed"), "{said}");
    forget(&root);
}

#[test]
fn a_backup_with_a_password_checks_clean_after_another_backup() {
    let phone = FakePhone::new();
    phone.put("/sdcard/DCIM/a.jpg", "photo a");
    let dest = folder();
    let root = back_up(&phone, dest.path());
    set_password(&root, "pw", Scope::All).unwrap();
    protect(&root, &quiet).unwrap();
    phone.put("/sdcard/DCIM/a.jpg", "photo a, edited");
    assert_eq!(back_up(&phone, dest.path()), root);

    assert!(verify(&root, &quiet).unwrap().starts_with("All "));
    forget(&root);
}

/// In every file of [`secrets`], so an open copy of one is known wherever it is.
const OPEN_BYTES: &str = "the file's own bytes, open to anyone";

/// Phone files of each kind that reaches a backup its own way, each holding [`OPEN_BYTES`]:
/// photos of one folder, a big video, small files enough for one stream, one whose name Windows
/// cannot keep, and an app.
fn secrets(phone: &FakePhone) -> Vec<String> {
    let bytes = |many: usize| format!("{OPEN_BYTES}\n").repeat(many);
    let files = [
        ("/sdcard/DCIM/a.jpg", 100),
        ("/sdcard/DCIM/b.jpg", 300),
        ("/sdcard/DCIM/long video.mp4", 40_000),
        ("/sdcard/Notes/to: me.txt", 1),
        ("/sdcard/Notes/1.txt", 1),
        ("/sdcard/Notes/2.txt", 2),
        ("/sdcard/Notes/3.txt", 200),
        ("/sdcard/Notes/4.txt", 3000),
        ("/sdcard/Notes/5.txt", 4),
    ];
    for (path, many) in files {
        phone.put(path, bytes(many));
    }
    let app = "/data/app/com.x/base.apk";
    phone.add_app("com.x", &[("base.apk", &bytes(50))]);
    files
        .iter()
        .map(|(path, _)| path.to_string())
        .chain([app.to_string()])
        .collect()
}

/// The files under `dir`, unfinished ones and staging folders too, that hold [`OPEN_BYTES`].
fn open_to_anyone(dir: &Path) -> Vec<PathBuf> {
    let (mut found, mut todo) = (Vec::new(), vec![dir.to_path_buf()]);
    while let Some(dir) = todo.pop() {
        for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
            let at = entry.path();
            if at.is_dir() {
                todo.push(at);
            } else if let Ok(bytes) = fs::read(&at)
                && String::from_utf8_lossy(&bytes).contains(OPEN_BYTES)
            {
                found.push(at);
            }
        }
    }
    found
}

/// Backs [`secrets`] up into a backup with a password, twice, the phone's files changed in
/// between, looking at the drive before each line the phone is sent: right after every pull too.
/// Returns the backup's folder and the open copies seen in it.
fn open_copies_during_a_backup(phone: &FakePhone, dest: &Path) -> (PathBuf, Vec<PathBuf>) {
    let root = back_up(phone, dest);
    set_password(&root, "pw", Scope::All).unwrap();
    protect(&root, &quiet).unwrap();
    let all = secrets(phone);
    let seen = Arc::new(Mutex::new((0, Vec::new())));
    let (looked, at) = (Arc::clone(&seen), root.clone());
    phone.look_at_each_line(move || {
        let mut looked = looked.lock().unwrap();
        looked.0 += 1;
        looked.1.extend(open_to_anyone(&at));
    });
    let pick = || Pick {
        data: false,
        ..Pick::default()
    };
    for (nth, time) in [("first", TIME), ("second", TIME + 600)] {
        for path in &all {
            let bytes = phone.file(path).unwrap();
            phone.put_at(path, [&bytes[..], nth.as_bytes()].concat(), time);
        }
        let s = adb_backup(phone, "Pixel", dest, pick(), &quiet).unwrap();
        assert!(s.errors.is_empty(), "{:?}", s.errors);
        assert_eq!(s.copied, all.len(), "{nth}");
    }
    let (looks, open) = std::mem::take(&mut *seen.lock().unwrap());
    assert!(looks > 8, "looked only {looks} times");
    assert!(open_to_anyone(&root).is_empty(), "left behind");
    // What the backup holds is what the phone has, and its list agrees.
    let kept = contents(&root);
    assert_eq!(kept.len(), 10);
    for path in all
        .iter()
        .filter(|p| !p.contains(':') && !p.contains("/app/"))
    {
        let name = path.rsplit('/').next().unwrap();
        let copy = kept.iter().find(|(at, _)| at.ends_with(name)).unwrap();
        assert!(copy.1 == phone.file(path).unwrap(), "{name}");
    }
    assert!(verify(&root, &quiet).unwrap().starts_with("All "));
    forget(&root);
    (root, open)
}

#[test]
fn a_backup_with_a_password_never_has_an_open_copy_of_a_file_on_the_drive() {
    let (phone, dest) = (FakePhone::new(), folder());
    phone.put("/sdcard/before.txt", "saved before the password");

    let (_, open) = open_copies_during_a_backup(&phone, dest.path());

    assert!(open.is_empty(), "open on the drive: {open:?}");
    assert!(phone.streams() > 1, "no small files came in one stream");
}

/// adb.exe writes the files it copies itself, so those are open until they are locked: in the
/// staging folder, never in a file's place.
#[test]
fn only_a_copy_adb_exe_makes_is_open_and_only_while_it_waits() {
    let (phone, dest) = (FakePhone::new(), folder());
    phone.put("/sdcard/before.txt", "saved before the password");
    phone.adb_exe_only();

    let (root, open) = open_copies_during_a_backup(&phone, dest.path());

    assert!(!open.is_empty(), "adb.exe's copies were not seen");
    for at in open {
        let top = at.strip_prefix(&root).unwrap().iter().next().unwrap();
        assert!(is_staging(&top.to_string_lossy()), "{}", at.display());
    }
}

#[test]
fn an_older_copy_and_its_record_changed_while_locked_are_caught_once_unlocked() {
    let phone = FakePhone::new();
    phone.put("/sdcard/DCIM/a.jpg", "first photo");
    let dest = folder();
    let root = back_up(&phone, dest.path());
    phone.put("/sdcard/DCIM/a.jpg", "first photo, edited");
    back_up(&phone, dest.path());
    set_password(&root, "pw", Scope::All).unwrap();
    protect(&root, &quiet).unwrap();
    forget(&root);
    // Someone without the password changes the older copy and the sum its version recorded.
    let [first, second] = [0, 1].map(|i| runs(&root)[i].name.clone());
    let kept = root.join("history").join(&second);
    let copy = walk(&kept.join("files"), |_| false).files[0].path.clone();
    let old_sum = phone_backup::backup::sha256(&copy).unwrap();
    std::fs::write(&copy, "not the first photo").unwrap();
    let new_sum = phone_backup::backup::sha256(&copy).unwrap();
    let record = kept.join("run.json");
    let text = std::fs::read_to_string(&record).unwrap();
    assert!(text.contains(&old_sum));
    std::fs::write(&record, text.replace(&old_sum, &new_sum)).unwrap();

    unlock(&root, "pw").unwrap();
    let said = verify(&root, &quiet).unwrap_err();
    assert!(said.contains("its record"), "{said}");
    assert!(said.contains("was changed since"), "{said}");
    let older = FakePhone::new();
    let said = restore_version(
        &older,
        "Pixel",
        &root,
        files_only(),
        None,
        Some(&first),
        false,
        &quiet,
    )
    .unwrap_err();
    assert!(said.contains("The record of the version from"), "{said}");
    assert!(said.contains("Nothing was copied"), "{said}");
    assert!(older.pushed().is_empty(), "{said}");
    forget(&root);
}
