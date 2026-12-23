//! Saved backups as a whole: passwords, archives and merging working together on real folders.

use crate::common::{FakePhone, TIME, back_up, files_only, folder, put};
use phone_backup::backup::adb_backup;
use phone_backup::backup::{update_sums, verify};
use phone_backup::job::JobError;
use phone_backup::library::{
    HISTORY, delete_backup, file_as_of, merge_backups, open_archive, rename_backup, runs,
    save_archive, saved_backups,
};
use phone_backup::password::{
    LOCK, Scope, forget, has_password, protect, set_password, unlock, unprotect,
};
use phone_backup::restore::restore_version;
use phone_backup::store::read_text;
use std::cell::Cell;
use std::fs;
use std::path::{Path, PathBuf};

/// Forgets a backup's unlocked key when the test ends, pass or fail.
struct Unlocked(PathBuf);

impl Drop for Unlocked {
    fn drop(&mut self) {
        forget(&self.0);
    }
}

/// A backup at `root` holding `files`, with checksums for them, like one a backup run made.
fn backup(root: &Path, files: &[(&str, &str)]) {
    put(root, files);
    let all: Vec<PathBuf> = files.iter().map(|(p, _)| root.join(p)).collect();
    update_sums(root, &all, &all, &|_| {}).expect("write checksums");
}

const PHONE: [(&str, &str); 5] = [
    ("files/DCIM/a.jpg", "photo"),
    ("files/WhatsApp/Media/.Statuses/s.jpg", "status"),
    ("files/.nomedia", ""),
    ("files/Download/film.mp4.part", "half a download"),
    ("data/sms.txt", "Row: 0 body=hello\n"),
];

#[test]
fn a_fully_protected_backup_survives_an_archive_round_trip_and_password_removal() {
    let (dir, out) = (folder(), folder());
    let root = dir.path().join("Pixel_1");
    backup(&root, &PHONE);
    set_password(&root, "pw", Scope::All).unwrap();
    let _keys = Unlocked(root.clone());
    protect(&root, &|_| {}).unwrap();
    let zip = out.path().join("Pixel.zip");

    save_archive(&root, &zip, Some("zip pw"), &|_| {}, &|| false).unwrap();
    let opened = open_archive(&zip, out.path(), Some("zip pw"), &|_| {}, &|| false).unwrap();
    let _opened_keys = Unlocked(opened.folder.clone());
    assert!(verify(&opened.folder, &|_| {}).is_ok());
    unprotect(&opened.folder, &|_| {}).unwrap();

    assert!(!has_password(&opened.folder));
    for (rel, text) in PHONE {
        assert_eq!(
            fs::read_to_string(opened.folder.join(rel)).unwrap(),
            text,
            "{rel}"
        );
    }
    assert!(verify(&opened.folder, &|_| {}).is_ok());
}

#[test]
fn a_damaged_password_file_does_not_lose_the_backup() {
    let dir = folder();
    let root = dir.path().join("Pixel_1");
    backup(&root, &PHONE);
    set_password(&root, "pw", Scope::Data).unwrap();
    let _keys = Unlocked(root.clone());
    protect(&root, &|_| {}).unwrap();
    forget(&root);

    fs::write(root.join(LOCK), "{ half wri").unwrap();
    unlock(&root, "pw").unwrap();

    assert_eq!(
        read_text(&root.join("data/sms.txt"))
            .as_deref()
            .map(String::as_str),
        Some("Row: 0 body=hello\n")
    );
}

#[test]
fn merging_two_protected_backups_keeps_both_verifiable() {
    let dir = folder();
    let (a, b) = (dir.path().join("A_1"), dir.path().join("B_2"));
    backup(&a, &[("files/DCIM/a.jpg", "from a"), ("data/sms.txt", "a")]);
    backup(&b, &[("files/DCIM/b.jpg", "from b"), ("data/sms.txt", "b")]);
    for (root, pw) in [(&a, "pw a"), (&b, "pw b")] {
        set_password(root, pw, Scope::All).unwrap();
        protect(root, &|_| {}).unwrap();
    }
    let _keys = (Unlocked(a.clone()), Unlocked(b.clone()));

    let said = merge_backups(&a, &b, &|_| {}).unwrap();

    assert!(said.starts_with("Copied 2 files."), "{said}");
    assert_eq!(
        read_text(&b.join("files/DCIM/a.jpg"))
            .as_deref()
            .map(String::as_str),
        Some("from a")
    );
    assert_eq!(
        read_text(&b.join("data/sms (2).txt"))
            .as_deref()
            .map(String::as_str),
        Some("a")
    );
    assert!(b.join("files/DCIM/a.jpg.pbenc").exists());
    assert!(verify(&a, &|_| {}).is_ok());
    assert!(verify(&b, &|_| {}).is_ok());
}

#[test]
fn an_archive_opened_elsewhere_merges_back_as_already_there() {
    let (dir, out) = (folder(), folder());
    let root = dir.path().join("Pixel_1");
    backup(&root, &PHONE);
    let zip = out.path().join("Pixel.zip");
    save_archive(&root, &zip, None, &|_| {}, &|| false).unwrap();
    let opened = open_archive(&zip, out.path(), None, &|_| {}, &|| false).unwrap();

    let said = merge_backups(&opened.folder, &root, &|_| {}).unwrap();

    assert!(said.starts_with("Copied 0 files. 5 files were"), "{said}");
    assert!(verify(&root, &|_| {}).is_ok());
}

/// As the freedesktop.org Trash specification sets out: a backup on the drive of the home Trash
/// goes there, one on another drive (a USB drive in the drive jobs) to that drive's own Trash.
/// The home Trash is a folder of the test's own, never the user's.
#[cfg(target_os = "linux")]
#[test]
fn a_deleted_backup_goes_to_the_trash_of_its_drive_with_nothing_else_removed() {
    use phone_backup::disk::with_home_trash;
    use std::os::unix::fs::MetadataExt;
    let dir = folder();
    // A name of its own, so a drive's Trash kept between runs never holds it already.
    let name = format!(
        "Pixel {}",
        dir.path().file_name().unwrap().to_string_lossy()
    );
    let (a, b) = (dir.path().join(&name), dir.path().join("Pixel 9"));
    backup(&a, &PHONE);
    backup(&b, &PHONE);
    let home_dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let home = home_dir.path().join("Trash");
    let drive = |p: &Path| fs::metadata(p).unwrap().dev();
    let real = a.canonicalize().unwrap();
    let uid = fs::metadata("/proc/self").unwrap().uid();
    // The note gives the full path in the home Trash, the path below the drive's top folder in a
    // drive's own.
    let (trash, was) = match drive(&real) == drive(home_dir.path()) {
        true => (home.clone(), real.clone()),
        false => {
            let top = real
                .ancestors()
                .skip(1)
                .take_while(|p| drive(p) == drive(&real))
                .last()
                .unwrap();
            let shared = top.join(".Trash").join(uid.to_string());
            let trash = match shared.exists() {
                true => shared,
                false => top.join(format!(".Trash-{uid}")),
            };
            (trash, real.strip_prefix(top).unwrap().to_path_buf())
        }
    };

    let said = with_home_trash(&home, || delete_backup(&a)).unwrap();

    let place = trash.join("files").join(&name);
    let note = trash.join("info").join(format!("{name}.trashinfo"));
    let found = fs::read_to_string(place.join("files/DCIM/a.jpg"));
    let noted = fs::read_to_string(&note);
    // A drive's Trash outlives the test: what it put there goes.
    if trash != home {
        let _ = fs::remove_dir_all(&place);
        let _ = fs::remove_file(&note);
    }
    assert!(said.starts_with("Moved "), "{said}");
    assert_eq!(found.unwrap(), "photo", "{said}");
    let was = was.to_str().unwrap().replace(' ', "%20");
    assert!(noted.unwrap().contains(&format!("\nPath={was}\n")));
    assert!(!a.exists());
    assert!(verify(&b, &|_| {}).is_ok());
    let left: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(left, ["Pixel 9"]);
}

/// On a FAT or exFAT drive the folder is found by its name in any capitals, so the rename
/// must still change them.
#[test]
fn a_backup_renamed_only_in_capitals_takes_the_new_capitals() {
    let dir = folder();
    let old = dir.path().join("pixel 8");
    backup(&old, &PHONE);

    let moved = rename_backup(&old, "Pixel 8").unwrap();

    assert_eq!(moved, dir.path().join("Pixel 8"));
    let names: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names, ["Pixel 8"]);
    assert!(verify(&moved, &|_| {}).is_ok());
}

#[cfg(unix)]
#[test]
fn an_opened_archive_can_be_opened_by_no_other_account_on_the_computer() {
    use std::os::unix::fs::PermissionsExt;
    let (dir, out) = (folder(), folder());
    let root = dir.path().join("Pixel_1");
    backup(&root, &PHONE);
    let zip = out.path().join("Pixel.zip");
    save_archive(&root, &zip, None, &|_| {}, &|| false).unwrap();

    let opened = open_archive(&zip, out.path(), None, &|_| {}, &|| false).unwrap();

    let mode = fs::metadata(&opened.folder).unwrap().permissions().mode();
    assert_eq!(mode & 0o077, 0, "{mode:o}");
}

#[test]
fn a_file_damaged_before_archiving_is_listed_by_verify_after_opening() {
    let (dir, out) = (folder(), folder());
    let root = dir.path().join("Pixel_1");
    backup(&root, &PHONE);
    // The photo rots on disk after its backup: same size, other bytes.
    fs::write(root.join("files/DCIM/a.jpg"), "phot0").unwrap();
    let zip = out.path().join("Pixel.zip");

    let said = save_archive(&root, &zip, None, &|_| {}, &|| false).unwrap();
    let opened = open_archive(&zip, out.path(), None, &|_| {}, &|| false).unwrap();

    assert!(said.contains("1 file had changed"), "{said}");
    let found = verify(&opened.folder, &|_| {}).unwrap_err();
    assert!(found.contains("files/DCIM/a.jpg"), "{found}");
}

#[test]
fn a_damaged_file_in_the_target_gets_the_good_copy_beside_it() {
    let dir = folder();
    let (a, b) = (dir.path().join("A_1"), dir.path().join("B_2"));
    backup(&a, &[("files/DCIM/a.jpg", "photo")]);
    backup(&b, &[("files/DCIM/a.jpg", "photo")]);
    // B's copy rots on disk: same size, other bytes, its checksum unchanged.
    fs::write(b.join("files/DCIM/a.jpg"), "phot0").unwrap();

    let said = merge_backups(&a, &b, &|_| {}).unwrap();

    assert!(
        said.contains(
            "1 file in this backup no longer matched its checksum; the good copy was added beside it."
        ),
        "{said}"
    );
    assert_eq!(
        fs::read_to_string(b.join("files/DCIM/a (2).jpg")).unwrap(),
        "photo"
    );
    // The damaged copy is left as it is, and Verify still lists it.
    assert_eq!(
        fs::read_to_string(b.join("files/DCIM/a.jpg")).unwrap(),
        "phot0"
    );
    let found = verify(&b, &|_| {}).unwrap_err();
    assert!(found.contains("files/DCIM/a.jpg"), "{found}");
    assert!(!found.contains("a (2).jpg"), "{found}");
}

#[test]
fn deleting_a_folder_that_only_looks_like_a_backup_is_refused() {
    let dir = folder();
    let mine = dir.path().join("My projects");
    put(
        &mine,
        &[("files/plan.txt", "plan"), ("apps/notes.txt", "notes")],
    );

    let e = delete_backup(&mine).unwrap_err();

    assert_eq!(
        e,
        "This folder has none of Phone Backup's own files, so it was left alone."
    );
    assert_eq!(
        fs::read_to_string(mine.join("files/plan.txt")).unwrap(),
        "plan"
    );
}

#[test]
fn verify_after_a_kill_before_checksums_were_saved_names_only_the_new_files() {
    let dir = folder();
    let root = dir.path().join("Pixel_1");
    backup(&root, &PHONE);
    // A kill after a new photo was saved and before its checksum was: the photo, and the
    // half copy of the next one.
    put(
        &root,
        &[
            ("files/DCIM/new.jpg", "new photo"),
            ("files/DCIM/.phone-backup-999999-1.part", "half"),
        ],
    );

    let said = verify(&root, &|_| {}).unwrap_err();

    assert_eq!(
        said.lines().next(),
        Some(
            "1 file could not be checked because it has no checksum, for example files/DCIM/new.jpg. A backup adds checksums for the files the phone still has."
        ),
        "{said}"
    );
    assert!(
        !said.contains(".phone-backup-") && !said.contains("a.jpg"),
        "{said}"
    );
}

#[test]
fn restoring_an_old_version_after_a_crash_gives_the_old_file() {
    let dest = folder();
    let phone = FakePhone::new();
    phone.put("/sdcard/Documents/notes.txt", "notes");
    let root = back_up(&phone, dest.path());
    phone.put_at("/sdcard/Documents/notes.txt", "notes, edited", TIME + 60);
    back_up(&phone, dest.path());
    let [first, second] = &runs(&root)[..] else {
        panic!("two runs");
    };
    // As saved before the old copy was moved aside, when the app was then killed.
    let record = format!(
        r#"{{"version": 1, "seq": {}, "started": {}}}"#,
        second.seq, second.when
    );
    fs::write(
        root.join(HISTORY).join(&second.name).join("run.json"),
        record,
    )
    .unwrap();
    let new = FakePhone::new();

    let (said, failed) = restore_version(
        &new,
        "Pixel",
        &root,
        files_only(),
        None,
        Some(&first.name),
        false,
        &|_| {},
    )
    .unwrap();

    assert_eq!(failed, 0, "{said}");
    assert_eq!(
        new.file("/sdcard/Documents/notes.txt").as_deref(),
        Some(&b"notes"[..])
    );
}

#[test]
fn restoring_a_pruned_version_stops_with_a_message() {
    let dest = folder();
    let phone = FakePhone::new();
    phone.put("/sdcard/Documents/notes.txt", "notes");
    let root = back_up(&phone, dest.path());
    phone.put_at("/sdcard/Documents/notes.txt", "notes, edited", TIME + 60);
    back_up(&phone, dest.path());
    let first = runs(&root)[0].clone();
    fs::remove_dir_all(root.join(HISTORY).join(&first.name)).unwrap();
    let new = FakePhone::new();

    let said = restore_version(
        &new,
        "Pixel",
        &root,
        files_only(),
        None,
        Some(&first.name),
        false,
        &|_| {},
    );

    assert_eq!(
        said.map(|_| ()),
        Err(format!(
            "The version from {} is no longer kept. Pick another version.",
            first.title()
        ))
    );
}

#[test]
fn an_opened_protected_archive_has_its_password_before_it_is_listed() {
    let (dir, out) = (folder(), folder());
    let root = dir.path().join("Pixel_1");
    backup(&root, &PHONE);
    set_password(&root, "pw", Scope::Data).unwrap();
    let _keys = Unlocked(root.clone());
    protect(&root, &|_| {}).unwrap();
    let zip = out.path().join("Pixel.zip");
    save_archive(&root, &zip, Some("zip pw"), &|_| {}, &|| false).unwrap();
    let sealing = Cell::new(0);
    let listed_meanwhile = Cell::new(0);
    let say = |words: String| {
        // Each protected file is sealed as it is unpacked, so the password is there by then.
        if words.starts_with("Unpacking") && words.contains(": data/") {
            let mut folders = fs::read_dir(out.path()).unwrap().flatten();
            assert!(folders.any(|f| f.path().join("encryption.json").is_file()));
            sealing.set(sealing.get() + 1);
        }
        listed_meanwhile.set(listed_meanwhile.get() + saved_backups(out.path()).len());
    };

    let opened = open_archive(&zip, out.path(), Some("zip pw"), &say, &|| false).unwrap();
    let _opened_keys = Unlocked(opened.folder.clone());

    assert!(sealing.get() > 0);
    assert_eq!(listed_meanwhile.get(), 0);
    let listed = saved_backups(out.path());
    assert_eq!(listed.len(), 1);
    assert!(listed[0].password);
    assert!(opened.folder.join("data/sms.txt.pbenc").exists());
    assert!(!opened.folder.join("data/sms.txt").exists());
}

/// Every file named `name` under `dir`, at any depth.
fn named_files(dir: &Path, name: &str) -> Vec<PathBuf> {
    phone_backup::disk::walk(dir, |_| false)
        .files
        .into_iter()
        .filter(|f| f.path.file_name().is_some_and(|n| n == name))
        .map(|f| f.path)
        .collect()
}

#[test]
fn a_backup_cut_short_leaves_its_record_and_the_next_one_follows_it() {
    let dest = folder();
    let phone = FakePhone::new();
    for dir in ["A", "B", "C"] {
        phone.put(&format!("/sdcard/{dir}/f.txt"), "first");
    }
    let root = back_up(&phone, dest.path());
    for dir in ["A", "B", "C"] {
        phone.put_at(&format!("/sdcard/{dir}/f.txt"), "second", TIME + 60);
    }
    phone.unplug_after_pulls(1);

    let cut = adb_backup(&phone, "Pixel", dest.path(), files_only(), &|_| {});

    assert_eq!(cut.err(), Some(JobError::Disconnected.to_string()));
    let after_cut = runs(&root);
    assert_eq!(after_cut.len(), 2);
    assert!(!after_cut[1].finished);
    assert_eq!(after_cut[1].replaced.len(), 1, "{:?}", after_cut[1]);
    // Its record is whole on the drive, and its log is gone.
    assert_eq!(named_files(&root.join(HISTORY), "run.json").len(), 2);
    assert!(named_files(&root.join(HISTORY), "run.log").is_empty());

    phone.plug_in();
    let s = adb_backup(&phone, "Pixel", dest.path(), files_only(), &|_| {}).unwrap();

    assert!(s.errors.is_empty(), "{:?}", s.errors);
    let all = runs(&root);
    assert_eq!(all.len(), 3);
    assert_eq!(all[..2], after_cut[..]);
    assert!(all[2].finished && all[2].seq > all[1].seq, "{all:?}");
    assert_eq!(all[2].replaced.len(), 2, "{:?}", all[2]);
    assert!(named_files(&root.join(HISTORY), "run.log").is_empty());
    assert!(verify(&root, &|_| {}).unwrap().starts_with("All "));
    let first = file_as_of(&root, Some(&all[0].name), "files/B/f.txt")
        .unwrap()
        .unwrap();
    assert_eq!(fs::read_to_string(first).unwrap(), "first");
}

#[test]
fn a_backup_killed_with_only_its_log_on_the_drive_is_listed_and_followed() {
    let dest = folder();
    let phone = FakePhone::new();
    phone.put("/sdcard/Documents/notes.txt", "notes");
    let root = back_up(&phone, dest.path());
    let first = runs(&root)[0].clone();
    // What a kill leaves once a run has saved a new file: the file, and the run's log, whose
    // first line gives the run's place, start and way in. A kill leaves no run.json: it is
    // written only when the run ends.
    phone.put("/sdcard/Documents/new.txt", "new");
    put(&root, &[("files/Documents/new.txt", "new")]);
    let killed = root.join(HISTORY).join("2000-01-01_000000");
    fs::create_dir_all(&killed).unwrap();
    fs::write(
        killed.join("run.log"),
        format!(
            "{{\"how\":\"USB or Wi-Fi\",\"seq\":{},\"when\":{}}}\n{}\n",
            first.seq + 1,
            first.when + 1,
            r#"{"added":{"path":"files/Documents/new.txt","size":3}}"#
        ),
    )
    .unwrap();

    let listed = runs(&root);

    assert_eq!(listed.len(), 2);
    let crashed = &listed[1];
    assert_eq!(
        (crashed.seq, crashed.how.as_str(), crashed.finished),
        (first.seq + 1, "USB or Wi-Fi", false)
    );
    assert_eq!(crashed.added.len(), 1);
    assert_eq!(
        file_as_of(&root, Some(&first.name), "files/Documents/new.txt"),
        Ok(None)
    );

    phone.put_at("/sdcard/Documents/notes.txt", "notes, edited", TIME + 60);
    back_up(&phone, dest.path());

    let all = runs(&root);
    assert_eq!(all.len(), 3);
    assert_eq!(all[2].seq, first.seq + 2, "{all:?}");
    assert!(all[2].finished);
    assert_eq!(all[1], listed[1]);
}

#[test]
fn a_record_saved_by_an_earlier_version_still_reads() {
    let dest = folder();
    let phone = FakePhone::new();
    phone.put("/sdcard/Documents/notes.txt", "notes");
    let root = back_up(&phone, dest.path());
    phone.put_at("/sdcard/Documents/notes.txt", "notes, edited", TIME + 60);
    back_up(&phone, dest.path());
    let second = runs(&root)[1].clone();
    let kept = &second.replaced[0];
    // As versions before typed records wrote it: keys in alphabetical order, two spaces.
    let old = format!(
        r#"{{
  "added": [],
  "finished": true,
  "gone": [],
  "how": "USB or Wi-Fi",
  "phone_times": false,
  "replaced": [
    {{
      "path": "{}",
      "sha256": "{}",
      "size": {}
    }}
  ],
  "seq": {},
  "started": {},
  "version": 1
}}"#,
        kept.path,
        kept.sum.as_deref().unwrap(),
        kept.size,
        second.seq,
        second.when
    );
    let record = root.join(HISTORY).join(&second.name).join("run.json");
    assert_eq!(fs::read_to_string(&record).unwrap(), old);
    fs::write(&record, &old).unwrap();

    assert_eq!(runs(&root)[1], second);
}
