//! Backing up a phone, and a backup folder as the other features read it: checksums and
//! Verify, a password that seals the files, and the lists restore and the tools take from it.

use crate::common::{
    FOLDER, FakeMtp, FakePhone, ID_FILE, TIME, all_but_apps, back_up, files_only, folder,
    personal_only, put, while_paused,
};
use phone_backup::backup::{
    CHECKSUMS, FolderAnswer, Kept, NOT_ON_PHONE, ON_PHONE, PHONE_ID, PHONE_TAG, Pick, REPORT,
    SAVED_ON_PHONE, Settled, Summary, adb_backup, adb_backup_answers, load_renamed, load_sums,
    mtp_backup, mtp_backup_answers, mtp_shows_no_storage, read_folders, read_sizes, sha256,
    update_sums, verify, write_sums,
};
use phone_backup::disk::{FAT32_MOST, ignores_case, is_staging, walk};
use phone_backup::job::{Cancel, FolderQuestion, JobError, Msg};
use phone_backup::library::{file_as_of, runs};
use phone_backup::password::{Scope, forget, protect, set_password};
use phone_backup::phone::helper_version;
use phone_backup::restore::saved_apps;
use phone_backup::store::{is_sealed, needs_password, read_text, write_file};
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn quiet(_: phone_backup::job::Msg) {}

/// Every file of a backup at `root`, as full paths, for `update_sums`.
fn every(root: &Path, rels: &[&str]) -> Vec<PathBuf> {
    rels.iter().map(|r| root.join(r)).collect()
}

#[test]
fn verify_finds_a_copy_changed_after_the_backup() {
    let dir = folder();
    let root = dir.path();
    let files = ["files/DCIM/a.jpg", "files/Docs/b.txt"];
    put(root, &[(files[0], "photo"), (files[1], "text")]);
    update_sums(root, &[], &every(root, &files), &quiet).unwrap();
    assert!(verify(root, &quiet).unwrap().starts_with("All "));

    fs::write(root.join(files[1]), "changed").unwrap();
    let said = verify(root, &quiet).unwrap_err();
    assert!(said.starts_with("1 file is changed"), "{said}");
    assert!(said.contains("files/Docs/b.txt"), "{said}");
}

#[test]
fn a_checksum_file_written_on_another_computer_is_read() {
    let dir = folder();
    let root = dir.path();
    put(root, &[("files/a.txt", "abc")]);
    // sha256sum in binary mode, with Windows line ends.
    let sum = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    fs::write(root.join(CHECKSUMS), format!("{sum} *files/a.txt\r\n")).unwrap();
    assert_eq!(load_sums(root).unwrap()["files/a.txt"], sum);
    assert!(verify(root, &quiet).unwrap().starts_with("All "));
}

#[test]
fn sealed_copies_of_one_photo_are_found_as_duplicates() {
    let dir = folder();
    let root = dir.path();
    fs::create_dir_all(root.join("files/DCIM")).unwrap();
    set_password(root, "pw", Scope::All).unwrap();
    write_file(root, &root.join("files/DCIM/a.jpg"), b"photo bytes").unwrap();
    write_file(root, &root.join("files/DCIM/b.jpg"), b"photo bytes").unwrap();
    write_file(root, &root.join("files/DCIM/c.jpg"), b"other bytes").unwrap();
    // Each sealed copy has its own bytes; the photos inside are what match.
    let (dupes, _) = phone_backup::tools::duplicates(root, &|_| {}).unwrap();
    assert_eq!(dupes.len(), 1);
    assert_eq!(dupes[0].len(), 2);
    forget(root);
}

#[test]
fn a_sealed_app_is_listed_for_restore() {
    let dir = folder();
    let root = dir.path();
    fs::create_dir_all(root.join("apps/com.x")).unwrap();
    set_password(root, "pw", Scope::All).unwrap();
    write_file(root, &root.join("apps/com.x/base.apk"), b"apk").unwrap();
    let apps = saved_apps(root).unwrap();
    assert_eq!(apps.len(), 1);
    assert_eq!(apps[0].1, [root.join("apps/com.x/base.apk.pbenc")]);
    forget(root);
}

#[test]
fn a_forgotten_password_is_asked_for_again_only_where_it_seals() {
    let all = folder();
    set_password(all.path(), "pw", Scope::All).unwrap();
    assert!(!needs_password(all.path(), true));
    forget(all.path());
    assert!(needs_password(all.path(), true));
    assert!(needs_password(all.path(), false));

    // A password for personal data only leaves the files open.
    let data = folder();
    set_password(data.path(), "pw", Scope::Data).unwrap();
    forget(data.path());
    assert!(!needs_password(data.path(), true));
    assert!(needs_password(data.path(), false));
}

/// A phone with two photos and a note, each in its own folder or shared with another.
fn phone_with_photos() -> FakePhone {
    let phone = FakePhone::new();
    phone.put("/sdcard/DCIM/Camera/a.jpg", "photo a");
    phone.put("/sdcard/DCIM/Camera/b.jpg", "photo b");
    phone.put("/sdcard/Documents/notes.txt", "notes");
    phone
}

fn text(root: &Path, rel: &str) -> String {
    fs::read_to_string(root.join(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
}

#[test]
fn a_first_backup_copies_every_file_and_app_of_the_phone() {
    let phone = phone_with_photos();
    phone.add_app("com.example", &[("base.apk", "installer")]);
    let dest = folder();
    let pick = Pick {
        data: false,
        ..Pick::default()
    };

    let s = adb_backup(&phone, "Pixel", dest.path(), pick, &quiet).unwrap();

    assert_eq!((s.files, s.copied), (4, 4), "{:?}", s.errors);
    assert_eq!(text(&s.root, "files/DCIM/Camera/a.jpg"), "photo a");
    assert_eq!(text(&s.root, "files/Documents/notes.txt"), "notes");
    assert_eq!(text(&s.root, "apps/com.example/base.apk"), "installer");
    assert!(verify(&s.root, &quiet).unwrap().starts_with("All "));
}

#[test]
fn a_pick_of_two_single_files_backs_up_only_those_two() {
    let phone = phone_with_photos();
    let dest = folder();
    let pick = Pick {
        only: Arc::new(["DCIM/Camera/a.jpg".into(), "Documents/notes.txt".into()].into()),
        ..files_only()
    };

    let s = adb_backup(&phone, "Pixel", dest.path(), pick, &quiet).unwrap();

    assert_eq!(s.copied, 2, "{:?}", s.errors);
    assert_eq!(text(&s.root, "files/DCIM/Camera/a.jpg"), "photo a");
    assert_eq!(text(&s.root, "files/Documents/notes.txt"), "notes");
    assert!(!s.root.join("files/DCIM/Camera/b.jpg").exists());
}

#[test]
fn a_pick_of_single_files_copies_only_them_with_every_type_off_or_files_off() {
    for (files, kinds) in [(true, [false; 5]), (false, [true; 5]), (false, [false; 5])] {
        let phone = phone_with_photos();
        let dest = folder();
        let pick = Pick {
            files,
            apps: false,
            data: false,
            kinds,
            only: Arc::new(["DCIM/Camera/a.jpg".into()].into()),
            ..Pick::default()
        };

        let s = adb_backup(&phone, "Pixel", dest.path(), pick, &quiet).unwrap();

        assert_eq!(
            (s.copied, s.files),
            (1, 1),
            "files {files}, kinds {kinds:?}: {:?}",
            s.errors
        );
        assert_eq!(text(&s.root, "files/DCIM/Camera/a.jpg"), "photo a");
        assert!(!s.root.join("files/DCIM/Camera/b.jpg").exists());
        assert!(!s.root.join("files/Documents/notes.txt").exists());
        assert!(s.pick.files);
    }
}

#[test]
fn one_ticked_type_copies_only_that_type() {
    let phone = FakePhone::new();
    phone.put("/sdcard/DCIM/a.jpg", "photo");
    phone.put("/sdcard/DCIM/b.mp4", "video");
    phone.put("/sdcard/Music/c.mp3", "song");
    phone.put("/sdcard/Documents/d.pdf", "document");
    let dest = folder();
    let pick = Pick {
        files: true,
        apps: false,
        data: false,
        kinds: [false, true, false, false, false],
        ..Pick::default()
    };

    let s = adb_backup(&phone, "Pixel", dest.path(), pick.clone(), &quiet).unwrap();

    assert_eq!(s.copied, 1, "{:?}", s.errors);
    assert!(s.root.join("files/DCIM/b.mp4").exists());
    assert!(!s.root.join("files/DCIM/a.jpg").exists());
    assert!(!s.root.join("files/Music/c.mp3").exists());
    assert!(!s.root.join("files/Documents/d.pdf").exists());

    let phone = FakeMtp::new(&["Internal shared storage"]);
    phone.put(
        0,
        &[
            ("DCIM/a.jpg", "photo"),
            ("DCIM/b.mp4", "video"),
            ("Music/c.mp3", "song"),
            ("Documents/d.pdf", "document"),
        ],
    );
    let dest = folder();

    let s = mtp_backup(dest.path(), &pick, &quiet).unwrap();

    assert_eq!(s.copied, 1, "{:?}", s.errors);
    assert!(s.root.join("files/DCIM/b.mp4").exists());
    assert!(!s.root.join("files/DCIM/a.jpg").exists());
    assert!(!s.root.join("files/Music/c.mp3").exists());
    assert!(!s.root.join("files/Documents/d.pdf").exists());
}

#[test]
fn a_second_backup_copies_only_changed_files_and_keeps_the_old_copy_in_history() {
    let phone = phone_with_photos();
    let dest = folder();
    let root = back_up(&phone, dest.path());
    phone.put_at("/sdcard/Documents/notes.txt", "notes, edited", TIME + 60);
    let pulls = phone.pulls();

    let s = adb_backup(&phone, "Pixel", dest.path(), files_only(), &quiet).unwrap();

    assert_eq!((s.files, s.copied), (3, 1));
    assert_eq!(phone.pulls(), pulls + 1);
    assert_eq!(text(&root, "files/Documents/notes.txt"), "notes, edited");
    let runs = runs(&root);
    assert_eq!(runs.len(), 2);
    let old = file_as_of(&root, Some(&runs[0].name), "files/Documents/notes.txt")
        .unwrap()
        .unwrap();
    assert_eq!(fs::read_to_string(old).unwrap(), "notes");
}

/// The lock another computer's run leaves in the backup folder `root`, taken `ago` seconds ago.
fn locked_elsewhere(root: &Path, ago: u64) -> PathBuf {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let lock = root.join(".phone-backup-lock.part");
    fs::write(
        &lock,
        format!(
            "Phone Backup is using this backup folder.\npid 4242\ncomputer OTHER-PC-7\nsince {}\n",
            now - ago
        ),
    )
    .unwrap();
    lock
}

#[test]
fn a_backup_waits_while_another_computer_backs_up_into_the_same_folder() {
    let phone = phone_with_photos();
    let dest = folder();
    let root = back_up(&phone, dest.path());
    phone.put_at("/sdcard/Documents/notes.txt", "notes, edited", TIME + 60);
    let lock = locked_elsewhere(&root, 60);

    let Err(err) = adb_backup(&phone, "Pixel", dest.path(), files_only(), &quiet) else {
        panic!("the backup ran beside the other computer's");
    };

    assert!(err.contains("OTHER-PC-7"), "{err}");
    assert!(err.contains("Wait until it has finished"), "{err}");
    assert_eq!(text(&root, "files/Documents/notes.txt"), "notes");
    assert!(lock.exists());
}

#[test]
fn a_lock_left_a_day_ago_by_another_computer_is_taken_over() {
    let phone = phone_with_photos();
    let dest = folder();
    let root = back_up(&phone, dest.path());
    phone.put_at("/sdcard/Documents/notes.txt", "notes, edited", TIME + 60);
    let lock = locked_elsewhere(&root, 2 * 24 * 60 * 60);

    let s = adb_backup(&phone, "Pixel", dest.path(), files_only(), &quiet).unwrap();

    assert_eq!(s.copied, 1);
    assert_eq!(text(&root, "files/Documents/notes.txt"), "notes, edited");
    assert!(!lock.exists());
}

#[cfg(unix)]
#[test]
fn a_backup_can_be_opened_by_no_other_account_on_the_computer() {
    use std::os::unix::fs::PermissionsExt;
    let phone = phone_with_photos();
    let dest = folder();

    let root = back_up(&phone, dest.path());

    let mode = fs::metadata(&root).unwrap().permissions().mode();
    assert_eq!(mode & 0o077, 0, "{mode:o}");
}

#[cfg(unix)]
#[test]
fn a_backup_never_writes_through_a_linked_folder() {
    let phone = FakePhone::new();
    phone.put("/sdcard/DCIM/a.jpg", "photo");
    phone.put("/sdcard/Documents/b.txt", "notes");
    let (dest, outside) = (folder(), folder());
    let root = back_up(&phone, dest.path());
    // Someone swaps a backup folder for a link to a folder of theirs.
    fs::remove_dir_all(root.join("files/DCIM")).unwrap();
    std::os::unix::fs::symlink(outside.path(), root.join("files/DCIM")).unwrap();
    phone.put_at("/sdcard/DCIM/a.jpg", "a new photo", TIME + 60);

    let s = adb_backup(&phone, "Pixel", dest.path(), files_only(), &quiet).unwrap();

    assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 0);
    assert!(
        s.errors.iter().any(|e| e.contains(phone_backup::a_link!())),
        "{:?}",
        s.errors
    );
    assert_eq!(text(&root, "files/Documents/b.txt"), "notes");
}

#[test]
fn an_unplug_mid_backup_keeps_the_old_copies_and_right_checksums() {
    let phone = FakePhone::new();
    for dir in ["/sdcard/A", "/sdcard/B", "/sdcard/C"] {
        phone.put_folder(dir, "f.txt", "first", TIME);
    }
    let dest = folder();
    let root = back_up(&phone, dest.path());
    for dir in ["/sdcard/A", "/sdcard/B", "/sdcard/C"] {
        phone.put_folder(dir, "f.txt", "second, longer", TIME + 60);
    }
    // One pull for each of these folders: A arrives whole, B is cut off by the unplug.
    phone.unplug_after_pulls(1);

    let r = adb_backup(&phone, "Pixel", dest.path(), files_only(), &quiet);

    assert_eq!(r.err(), Some(JobError::Disconnected.to_string()));
    assert_eq!(text(&root, "files/A/f.txt"), "second, longer");
    assert_eq!(text(&root, "files/B/f.txt"), "first");
    assert_eq!(text(&root, "files/C/f.txt"), "first");
    assert!(verify(&root, &quiet).unwrap().starts_with("All "));
    let names: Vec<String> = fs::read_dir(&root)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(names.iter().all(|n| !n.ends_with(".part")), "{names:?}");
}

/// Backs up a phone whose every file changed since its first backup, with one new file, and cuts
/// it with `cut` at each pull in turn. After each cut no file is half there, and the next backup
/// finishes with every older copy kept.
fn cut_at_every_pull(cut: fn(&FakePhone, usize), why: JobError) {
    const OLD: [&str; 5] = [
        "files/A/a.txt",
        "files/A/b.txt",
        "files/B/c.txt",
        "files/C/d.txt",
        "apps/com.example/base.apk",
    ];
    const NEW: &str = "files/D/new.txt";
    let on_phone = |rel: &str| match rel.strip_prefix("files/") {
        Some(rest) => format!("/sdcard/{rest}"),
        None => "/data/app/com.example/base.apk".to_string(),
    };
    let pick = || Pick {
        data: false,
        ..Pick::default()
    };
    let cut_run = |n: usize| -> bool {
        let phone = FakePhone::new();
        phone.add_app("com.example", &[]);
        for rel in OLD {
            phone.put(&on_phone(rel), format!("first {rel}"));
        }
        let dest = folder();
        let root = adb_backup(&phone, "Pixel", dest.path(), pick(), &quiet)
            .unwrap()
            .root;
        let first = runs(&root)[0].name.clone();
        for rel in OLD.into_iter().chain([NEW]) {
            phone.put_at(&on_phone(rel), format!("second, longer {rel}"), TIME + 60);
        }
        cut(&phone, n);

        let r = adb_backup(&phone, "Pixel", dest.path(), pick(), &quiet);

        let was_cut = r.is_err();
        if was_cut {
            assert_eq!(r.err(), Some(why.to_string()), "pull {n}");
        }
        let read = |version: Option<&str>, rel: &str| {
            let found = file_as_of(&root, version, rel).unwrap()?;
            Some(fs::read_to_string(found).unwrap())
        };
        let mut arrived = 0;
        for rel in OLD.into_iter().chain([NEW]) {
            let now = read(None, rel);
            if now == Some(format!("second, longer {rel}")) {
                arrived += 1;
            } else {
                let old = (rel != NEW).then(|| format!("first {rel}"));
                assert_eq!(now, old, "pull {n}");
            }
        }
        assert_eq!(arrived == 6, !was_cut, "pull {n}: {arrived} arrived");
        let said = verify(&root, &quiet);
        assert!(
            said.as_ref().is_ok_and(|s| s.starts_with("All ")),
            "pull {n}: {said:?}"
        );
        let left = unfinished(&root);
        assert!(left.is_empty(), "pull {n}: {left:?}");

        phone.plug_in();
        phone.clear_stop();
        let s = adb_backup(&phone, "Pixel", dest.path(), pick(), &quiet).unwrap();

        assert!(
            s.errors.is_empty() && s.problems.is_empty(),
            "pull {n}: {:?} {:?}",
            s.errors,
            s.problems
        );
        assert_eq!(s.copied, 6 - arrived, "pull {n}");
        for rel in OLD {
            assert_eq!(
                read(None, rel),
                Some(format!("second, longer {rel}")),
                "pull {n}"
            );
            assert_eq!(
                read(Some(&first), rel),
                Some(format!("first {rel}")),
                "pull {n}"
            );
        }
        assert_eq!(
            read(None, NEW),
            Some(format!("second, longer {NEW}")),
            "pull {n}"
        );
        assert_eq!(read(Some(&first), NEW), None, "pull {n}");
        let said = verify(&root, &quiet);
        assert!(
            said.as_ref().is_ok_and(|s| s.starts_with("All ")),
            "pull {n}: {said:?}"
        );
        was_cut
    };

    // The five files, which come in one pull as their folders are small, then the app.
    assert_eq!((0..).find(|&n| !cut_run(n)), Some(6));
}

/// The unfinished copies anywhere under `dir`, which walks pass over.
fn unfinished(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if is_staging(&path.file_name().unwrap().to_string_lossy()) {
            found.push(path);
        } else if path.is_dir() {
            found.extend(unfinished(&path));
        }
    }
    found
}

#[test]
fn a_backup_unplugged_at_any_pull_keeps_whole_files_and_finishes_next_time() {
    cut_at_every_pull(FakePhone::unplug_after_pulls, JobError::Disconnected);
}

#[test]
fn a_backup_stopped_at_any_pull_keeps_whole_files_and_finishes_next_time() {
    cut_at_every_pull(FakePhone::stop_after_pulls, JobError::Stopped);
}

#[test]
fn a_protected_backup_seals_every_file() {
    let phone = phone_with_photos();
    let dest = folder();
    let root = back_up(&phone, dest.path());
    set_password(&root, "pw", Scope::All).unwrap();
    protect(&root, &quiet).unwrap();
    phone.put("/sdcard/Documents/new.txt", "new");
    phone.put_at("/sdcard/DCIM/Camera/a.jpg", "photo a, edited", TIME + 60);

    let s = adb_backup(&phone, "Pixel", dest.path(), files_only(), &quiet).unwrap();

    assert_eq!(s.copied, 2, "{:?}", s.errors);
    let saved = walk(&root.join("files"), |_| false).files;
    assert_eq!(saved.len(), 4);
    assert!(saved.iter().all(|f| is_sealed(&f.path)), "{saved:?}");
    let a = root.join("files/DCIM/Camera/a.jpg.pbenc");
    assert_eq!(
        read_text(&a).as_deref().map(String::as_str),
        Some("photo a, edited")
    );
    assert!(verify(&root, &quiet).unwrap().starts_with("All "));
    forget(&root);
}

#[test]
fn stop_in_a_first_backup_keeps_whole_files_and_no_half_one() {
    let phone = FakePhone::new();
    phone.put_folder("/sdcard/A", "a.txt", "first folder", TIME);
    phone.put_folder("/sdcard/B", "b.txt", "second folder", TIME);
    phone.stop_after_pulls(1);
    let dest = folder();

    let r = adb_backup(&phone, "Pixel", dest.path(), files_only(), &quiet);

    assert_eq!(r.err(), Some(JobError::Stopped.to_string()));
    let saved: Vec<String> = walk(dest.path(), |_| false)
        .files
        .into_iter()
        .map(|f| f.rel)
        .filter(|r| r.contains("/files/"))
        .collect();
    assert!(saved.contains(&"Pixel_FAKE0001/files/A/a.txt".to_string()));
    assert!(saved.iter().all(|r| r.contains("/files/A/")), "{saved:?}");
    assert_eq!(saved.len(), FOLDER);
}

#[test]
fn a_file_deleted_on_the_phone_stays_in_the_backup() {
    let phone = phone_with_photos();
    let dest = folder();
    let root = back_up(&phone, dest.path());
    phone.remove("/sdcard/DCIM/Camera/b.jpg");

    let s = adb_backup(&phone, "Pixel", dest.path(), files_only(), &quiet).unwrap();

    assert_eq!((s.files, s.copied), (2, 0));
    assert_eq!(text(&root, "files/DCIM/Camera/b.jpg"), "photo b");
    assert!(verify(&root, &quiet).unwrap().starts_with("All "));
}

#[test]
fn an_sd_card_that_cannot_be_read_is_named_and_the_rest_is_saved() {
    let phone = phone_with_photos();
    phone.put("/storage/1234-ABCD/Music/song.mp3", "song");
    phone.unreadable("/storage/1234-ABCD");
    let dest = folder();

    let s = adb_backup(&phone, "Pixel", dest.path(), files_only(), &quiet).unwrap();

    assert_eq!(s.copied, 3);
    assert!(
        s.problems
            .iter()
            .any(|n| n.starts_with("The SD card 1234-ABCD could not be read")),
        "{:?}",
        s.problems
    );
    assert!(!s.root.join("sdcard_1234-ABCD").exists());
}

#[test]
fn a_failed_storage_check_is_said_not_taken_as_no_sd_card() {
    let phone = phone_with_photos();
    phone.put("/storage/1234-ABCD/Music/song.mp3", "song");
    phone.cut_answers("ls /storage");
    let dest = folder();

    let s = adb_backup(&phone, "Pixel", dest.path(), files_only(), &quiet).unwrap();

    assert_eq!(s.copied, 3);
    assert_eq!(
        s.problems,
        ["Could not check for an SD card, so any SD card was not backed up this time."]
    );
}

#[test]
fn unreadable_sd_card_makes_the_backup_finish_with_problems() {
    let phone = phone_with_photos();
    phone.put("/storage/1234-ABCD/Music/song.mp3", "song");
    phone.unreadable("/storage/1234-ABCD");
    let dest = folder();

    let s = adb_backup(&phone, "Pixel", dest.path(), files_only(), &quiet).unwrap();

    assert_eq!(s.problems.len(), 1, "{:?}", s.problems);
    let report = text(&s.root, REPORT);
    assert!(
        report.contains("Problems (1):\nThe SD card 1234-ABCD could not be read"),
        "{report}"
    );
}

#[test]
fn a_backup_after_a_kill_mid_pull_finishes_and_verifies_clean() {
    let dest = folder();
    let phone = FakePhone::new();
    for name in ["a", "b"] {
        phone.put(&format!("/sdcard/DCIM/{name}.jpg"), format!("photo {name}"));
    }
    let root = back_up(&phone, dest.path());
    // What a kill while pulling a new photo leaves: half of it in the pulling folder, and a
    // half-written copy beside its place.
    phone.put("/sdcard/DCIM/c.jpg", "photo c");
    put(
        &root,
        &[
            (".phone-backup-pulling.part/batch/c.jpg", "pho"),
            ("files/DCIM/.phone-backup-999999-0.part", "pho"),
        ],
    );

    back_up(&phone, dest.path());

    assert_eq!(
        fs::read_to_string(root.join("files/DCIM/c.jpg")).unwrap(),
        "photo c"
    );
    assert!(!root.join(".phone-backup-pulling.part").exists());
    let said = verify(&root, &quiet).unwrap();
    assert!(said.starts_with("All 3 files match"), "{said}");
}

#[test]
fn a_half_copy_a_killed_run_left_is_removed_by_the_next_backup() {
    let dest = folder();
    let phone = FakePhone::new();
    phone.put("/sdcard/DCIM/a.jpg", "photo a");
    let root = back_up(&phone, dest.path());
    let half = root.join("files/DCIM/.phone-backup-999999-0.part");
    put(&root, &[("files/DCIM/.phone-backup-999999-0.part", "pho")]);
    put(&root, &[("files/DCIM/a.jpg.part", "a phone file")]);

    let s = adb_backup(&phone, "Pixel", dest.path(), files_only(), &quiet).unwrap();

    assert!(s.problems.is_empty(), "{:?}", s.problems);
    assert!(!half.exists());
    assert!(root.join("files/DCIM/a.jpg.part").exists());
}

#[test]
fn a_file_named_with_a_line_break_is_named_and_the_rest_is_saved() {
    let phone = phone_with_photos();
    phone.put("/sdcard/DCIM/Camera/a.jpg\nb.jpg", "odd");
    let dest = folder();

    let s = adb_backup(&phone, "Pixel", dest.path(), files_only(), &quiet).unwrap();

    assert!(s.errors.is_empty(), "{:?}", s.errors);
    assert_eq!(s.copied, 3);
    assert_eq!(
        s.problems,
        [
            "/sdcard/DCIM/Camera/a.jpg⏎b.jpg was not backed up because its name has a line break in it. Rename it on the phone, then back up again."
        ]
    );
}

#[test]
fn a_phone_file_named_like_an_unfinished_copy_is_saved_once_and_seen_next_time() {
    let phone = FakePhone::new();
    phone.put("/sdcard/Notes/.phone-backup-notes.part", "notes");
    let dest = folder();
    let root = back_up(&phone, dest.path());
    let pulls = phone.pulls();

    back_up(&phone, dest.path());

    assert_eq!(phone.pulls(), pulls);
    assert_eq!(
        text(&root, "files/Notes/.phone-backup-notes.part_"),
        "notes"
    );
}

#[test]
fn a_same_size_edit_one_hour_later_is_copied_on_a_drive_that_keeps_exact_times() {
    let phone = phone_with_photos();
    let dest = folder();
    let root = back_up(&phone, dest.path());
    phone.put_at("/sdcard/Documents/notes.txt", "NOTES", TIME + 3600);

    let s = adb_backup(&phone, "Pixel", dest.path(), files_only(), &quiet).unwrap();

    assert_eq!(s.copied, 1);
    assert_eq!(text(&root, "files/Documents/notes.txt"), "NOTES");
}

#[test]
fn checking_contents_copies_a_file_changed_without_a_new_size_or_time() {
    let phone = phone_with_photos();
    let dest = folder();
    let root = back_up(&phone, dest.path());
    phone.put_at("/sdcard/Documents/notes.txt", "NOTES", TIME);
    let quick = adb_backup(&phone, "Pixel", dest.path(), files_only(), &quiet).unwrap();
    assert_eq!(quick.copied, 0, "the quick check cannot see this edit");
    let pick = Pick {
        check_contents: true,
        ..files_only()
    };

    let s = adb_backup(&phone, "Pixel", dest.path(), pick, &quiet).unwrap();

    assert_eq!(s.copied, 1, "{:?}", s.errors);
    assert_eq!(text(&root, "files/Documents/notes.txt"), "NOTES");
    assert!(verify(&root, &quiet).unwrap().starts_with("All "));
}

#[test]
fn checking_contents_on_a_phone_without_sha256sum_copies_nothing_unchanged_and_says_so() {
    let phone = phone_with_photos();
    let dest = folder();
    back_up(&phone, dest.path());
    phone.drop_sha256sum();
    let pick = Pick {
        check_contents: true,
        ..files_only()
    };

    let s = adb_backup(&phone, "Pixel", dest.path(), pick, &quiet).unwrap();

    assert!(s.errors.is_empty(), "{:?}", s.errors);
    assert!(s.problems.is_empty(), "{:?}", s.problems);
    assert_eq!(s.copied, 0);
    let note = "This phone cannot make checksums, so file contents were not checked: files were compared by size and date only.";
    assert!(s.notes.iter().any(|n| n == note), "{:?}", s.notes);
    let report = fs::read_to_string(s.root.join(REPORT)).unwrap();
    assert!(report.contains(note), "{report}");
}

/// What a backup with "Check file contents" said while it checked.
struct Checked {
    ended: Result<(), String>,
    /// The counts of the phone's hashing: (done, total).
    on_phone: Vec<(usize, usize)>,
    /// The counts of the copies on this computer, with the file each names.
    here: Vec<(usize, usize, String)>,
}

/// Backs up `phone` into `dest` with "Check file contents" on. `each` sees every message first.
fn counts_while_checking(phone: &FakePhone, dest: &Path, each: &dyn Fn(&Msg)) -> Checked {
    let on_phone = std::cell::RefCell::new(Vec::new());
    let here = std::cell::RefCell::new(Vec::new());
    let pick = Pick {
        check_contents: true,
        ..files_only()
    };
    let r = adb_backup(phone, "Pixel", dest, pick, &|m| {
        each(&m);
        if let Msg::Checking { done, total, now } = m {
            if now.is_empty() {
                on_phone.borrow_mut().push((done, total));
            } else {
                here.borrow_mut().push((done, total, now));
            }
        }
    });
    Checked {
        ended: r.map(|_| ()),
        on_phone: on_phone.into_inner(),
        here: here.into_inner(),
    }
}

#[test]
fn checking_contents_counts_the_files_hashed_on_the_phone_and_here() {
    let phone = phone_with_photos();
    let dest = folder();
    back_up(&phone, dest.path());

    let Checked {
        ended,
        on_phone,
        here,
    } = counts_while_checking(&phone, dest.path(), &|_| {});

    ended.unwrap();
    assert_eq!(on_phone.last(), Some(&(3, 3)), "{on_phone:?}");
    assert!(here.iter().all(|(_, total, _)| *total == 3), "{here:?}");
    assert_eq!(here.last().map(|(done, ..)| *done), Some(3), "{here:?}");
}

/// The status lines a backup of `phone` into `dest` with `pick` says.
fn statuses(phone: &FakePhone, dest: &Path, pick: Pick) -> Vec<String> {
    let said = std::cell::RefCell::new(Vec::new());
    adb_backup(phone, "Pixel", dest, pick, &|m| {
        if let Msg::Status(s) = m {
            said.borrow_mut().push(s);
        }
    })
    .unwrap();
    said.into_inner()
}

#[test]
fn reading_the_phones_file_list_counts_the_files_found() {
    let phone = FakePhone::new();
    for i in 0..1200 {
        phone.put(&format!("/sdcard/DCIM/{i}.jpg"), "photo");
    }
    let dest = folder();
    // Nothing is copied: each file is over the size limit.
    let pick = Pick {
        max_size: Some(0),
        ..files_only()
    };

    let said = statuses(&phone, dest.path(), pick);

    let reading = "Reading the file list on Pixel…";
    let at = |s: &str| said.iter().position(|l| l == s);
    let first = at(reading).expect("reading said");
    let counted = at(&format!("{reading} 1,000 files found")).expect("a count");
    let all = at(&format!("{reading} 1,200 files found")).expect("the whole count");
    assert!(first < counted && counted < all, "{said:?}");
}

#[test]
fn checking_the_backup_on_this_computer_counts_its_files() {
    let phone = phone_with_photos();
    let dest = folder();
    let root = back_up(&phone, dest.path());
    for i in 0..600 {
        put(&root, &[(&format!("files/Old/{i}.jpg"), "old")]);
    }

    let said = statuses(&phone, dest.path(), files_only());

    let checking = "Checking the backup on this computer…";
    assert_eq!(said.first().map(String::as_str), Some(checking), "{said:?}");
    assert!(said.contains(&format!("{checking} 500 files")), "{said:?}");
    let last = said.iter().rfind(|s| s.starts_with(checking)).unwrap();
    let n: usize = last[checking.len()..]
        .trim()
        .trim_end_matches(" files")
        .replace(',', "")
        .parse()
        .unwrap();
    assert!(n > 600, "{last}");
}

#[test]
fn the_sizes_on_the_phone_come_from_its_listing() {
    let phone = FakePhone::new();
    phone.put("/sdcard/DCIM/a.jpg", "photo");
    phone.put("/sdcard/notes.txt", "notes!");

    let (files, _) = read_sizes(&phone, true).unwrap();

    assert!(files.contains(&("DCIM/a.jpg".to_string(), 5)), "{files:?}");
    assert!(files.contains(&("notes.txt".to_string(), 6)), "{files:?}");
}

#[test]
fn read_sizes_reads_only_apps_when_files_are_not_wanted() {
    let phone = FakePhone::new();
    phone.put("/sdcard/DCIM/a.jpg", "photo");
    phone.add_app("com.example", &[("base.apk", "12345")]);

    let (files, apps) = read_sizes(&phone, false).unwrap();

    assert!(files.is_empty(), "{files:?}");
    assert_eq!(apps, 5);
    let lines = phone.shell_lines();
    assert!(
        !lines
            .iter()
            .any(|l| l.contains("find ") || l.contains("ls /storage")),
        "{lines:?}"
    );
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("pkgs=$(pm list packages -3)")),
        "{lines:?}"
    );
}

#[test]
fn read_sizes_for_files_still_lists_their_storages() {
    let phone = FakePhone::new();
    phone.put("/sdcard/DCIM/a.jpg", "photo");
    phone.add_app("com.example", &[("base.apk", "12345")]);

    let (files, apps) = read_sizes(&phone, true).unwrap();

    assert!(files.contains(&("DCIM/a.jpg".to_string(), 5)), "{files:?}");
    assert_eq!(apps, 5);
    assert!(
        phone
            .shell_lines()
            .iter()
            .any(|l| l.contains("find ") && l.contains("/sdcard")),
        "the storage is listed"
    );
}

#[test]
fn a_phone_that_breaks_off_while_reading_sizes_is_an_error_for_files() {
    let phone = FakePhone::new();
    phone.put("/sdcard/DCIM/a.jpg", "photo");
    phone.unreadable("/sdcard");

    let read = read_sizes(&phone, true);

    assert!(read.is_err(), "{read:?}");
}

#[test]
fn a_phone_that_breaks_off_while_reading_sizes_is_an_error_for_apps_alone() {
    let phone = FakePhone::new();
    phone.add_app("com.example", &[("base.apk", "12345")]);
    phone.cut_answers("pkgs=$(pm list packages -3)");

    let read = read_sizes(&phone, false);

    assert!(read.is_err(), "{read:?}");
}

/// The folders can be chosen before the whole phone is listed for their sizes.
#[test]
fn the_folders_to_choose_from_come_without_listing_every_file() {
    let phone = FakePhone::new();
    phone.put("/sdcard/DCIM/Camera/a.jpg", "photo");
    phone.put("/sdcard/Download/b.pdf", "paper");
    phone.put("/sdcard/notes.txt", "notes!");

    let folders = read_folders(&phone).unwrap();

    assert_eq!(folders.names, ["", "DCIM", "Download"]);
    assert!(!folders.partial);
    assert!(!phone.shell_lines().iter().any(|l| l.contains("find ")));
}

#[test]
fn a_top_folder_with_a_line_break_is_not_offered_and_marks_the_list_partial() {
    let phone = FakePhone::new();
    phone.put("/sdcard/DCIM/a.jpg", "photo");
    phone.put("/sdcard/odd\nfile.jpg", "photo");
    assert!(
        !read_folders(&phone).unwrap().partial,
        "no folder is missing"
    );
    phone.put("/sdcard/odd\nfolder/a.jpg", "photo");

    let folders = read_folders(&phone).unwrap();

    assert_eq!(folders.names, ["DCIM"]);
    assert!(folders.partial);
}

#[test]
fn an_empty_phone_has_no_folders_to_choose_from_and_is_no_error() {
    let folders = read_folders(&FakePhone::new()).unwrap();

    assert!(folders.names.is_empty() && !folders.partial, "{folders:?}");
}

#[test]
fn an_unreadable_storage_gives_an_error_for_the_folders_to_choose_from() {
    let phone = FakePhone::new();
    phone.put("/sdcard/DCIM/a.jpg", "photo");
    phone.unreadable("/sdcard");

    let folders = read_folders(&phone);

    assert!(folders.is_err(), "{folders:?}");
}

/// A job that starts presses Stop on the reading of the sizes: it ends at once and asks the
/// phone nothing more, so it never reads the phone beside the job.
#[test]
fn a_size_reading_ended_for_a_job_lists_nothing_more() {
    let phone = FakePhone::new();
    phone.put("/sdcard/DCIM/a.jpg", "photo");
    let cancel = Cancel::new();
    let _reading = cancel.enter();
    cancel.stop();

    let read = read_sizes(&phone, true);

    assert_eq!(read.unwrap_err(), JobError::Stopped.to_string());
    let lines = phone.shell_lines();
    assert!(!lines.iter().any(|l| l.contains("find ")), "{lines:?}");
}

#[test]
fn stop_while_the_copies_here_are_checked_ends_the_backup() {
    let phone = phone_with_photos();
    let dest = folder();
    back_up(&phone, dest.path());
    let cancel = Cancel::new();
    let _job = cancel.enter();

    let checked = counts_while_checking(&phone, dest.path(), &|m| {
        if matches!(m, Msg::Checking { now, .. } if !now.is_empty()) {
            cancel.stop();
        }
    });

    assert_eq!(checked.ended.unwrap_err(), JobError::Stopped.to_string());
}

#[test]
fn checking_contents_copies_again_a_computer_copy_changed_on_the_drive() {
    let phone = phone_with_photos();
    let dest = folder();
    let root = back_up(&phone, dest.path());
    let copy = root.join("files/Documents/notes.txt");
    let when = fs::metadata(&copy).unwrap().modified().unwrap();
    fs::write(&copy, "NOTES").unwrap();
    fs::File::options()
        .write(true)
        .open(&copy)
        .unwrap()
        .set_modified(when)
        .unwrap();
    let pick = Pick {
        check_contents: true,
        ..files_only()
    };

    let s = adb_backup(&phone, "Pixel", dest.path(), pick, &quiet).unwrap();

    assert_eq!(s.copied, 1, "{:?}", s.errors);
    assert_eq!(text(&root, "files/Documents/notes.txt"), "notes");
}

#[test]
fn a_file_rewritten_while_it_is_copied_is_not_kept_and_is_copied_next_time() {
    let phone = phone_with_photos();
    phone.save_during_pull("/sdcard/Documents/notes.txt", "NOTES", TIME + 60);
    let dest = folder();

    let first = adb_backup(&phone, "Pixel", dest.path(), files_only(), &quiet).unwrap();
    let next = adb_backup(&phone, "Pixel", dest.path(), files_only(), &quiet).unwrap();

    assert_eq!(first.errors.len(), 1);
    assert!(
        first.errors[0].contains("changed on the phone while copying"),
        "{:?}",
        first.errors
    );
    assert!(next.errors.is_empty(), "{:?}", next.errors);
    assert_eq!(text(&next.root, "files/Documents/notes.txt"), "NOTES");
}

/// A first backup of an app with two pieces, before any change to the app: the phone, its
/// destination, the pick and the backup folder.
fn split_app_backup() -> (FakePhone, tempfile::TempDir, Pick, PathBuf) {
    let phone = FakePhone::new();
    phone.add_app(
        "com.x",
        &[("base.apk", "old base"), ("split.apk", "old split")],
    );
    let dest = folder();
    let pick = Pick {
        files: false,
        data: false,
        ..Pick::default()
    };
    let root = adb_backup(&phone, "Pixel", dest.path(), pick.clone(), &quiet)
        .unwrap()
        .root;
    (phone, dest, pick, root)
}

#[test]
fn an_app_update_whose_one_piece_fails_keeps_the_old_set_whole_until_the_next_backup() {
    let (phone, dest, pick, root) = split_app_backup();
    phone.put_at("/data/app/com.x/base.apk", "new base!", TIME + 60);
    phone.put_at("/data/app/com.x/split.apk", "new split!", TIME + 60);
    phone.break_pull("/data/app/com.x/base.apk");

    let broken = adb_backup(&phone, "Pixel", dest.path(), pick.clone(), &quiet).unwrap();
    let old = (
        text(&root, "apps/com.x/base.apk"),
        text(&root, "apps/com.x/split.apk"),
    );
    phone.mend();
    adb_backup(&phone, "Pixel", dest.path(), pick, &quiet).unwrap();

    assert_eq!(broken.errors.len(), 2, "{:?}", broken.errors);
    assert_eq!(old, ("old base".into(), "old split".into()));
    // The app's old list stayed in the backup, so the run that kept it does not call it gone.
    let kept = &runs(&root)[1];
    assert!(kept.gone.is_empty(), "{:?}", kept.gone);
    assert_eq!(text(&root, "apps/com.x/split.apk"), "new split!");
    assert_eq!(
        text(&root, "apps/com.x/pieces.txt"),
        "base.apk\t9\nsplit.apk\t10\n"
    );
}

#[test]
fn a_sealed_app_list_kept_after_a_failed_piece_is_not_gone() {
    let (phone, dest, pick, root) = split_app_backup();
    set_password(&root, "pw", Scope::All).unwrap();
    protect(&root, &quiet).unwrap();
    assert!(root.join("apps/com.x/pieces.txt.pbenc").exists());
    phone.put_at("/data/app/com.x/base.apk", "new base!", TIME + 60);
    phone.break_pull("/data/app/com.x/base.apk");

    adb_backup(&phone, "Pixel", dest.path(), pick, &quiet).unwrap();

    let kept = runs(&root).pop().unwrap();
    assert!(kept.gone.is_empty(), "{:?}", kept.gone);
    forget(&root);
}

/// What a crash just before the checksums are saved leaves: an app updated without one of its
/// pieces, a new piece list and new contacts are in place, and Verify finds no file changed or
/// missing, only the new ones without a checksum yet.
#[test]
fn a_crash_before_the_checksums_are_saved_leaves_no_old_checksum_for_a_changed_file() {
    let phone = FakePhone::with_helper();
    phone.add_app(
        "com.x",
        &[("base.apk", "old base"), ("split.apk", "old split")],
    );
    phone.add_contact("Asha Rao", &[("phone_v2", "+91 98450 12345")]);
    let dest = folder();
    let pick = Pick {
        files: false,
        ..Pick::default()
    };
    let root = adb_backup(&phone, "Pixel", dest.path(), pick.clone(), &quiet)
        .unwrap()
        .root;
    assert!(verify(&root, &quiet).is_ok());
    phone.remove("/data/app/com.x/split.apk");
    phone.put_at("/data/app/com.x/base.apk", "new base!", TIME + 60);
    phone.add_contact("Ravi Kumar", &[("phone_v2", "+91 98450 54321")]);
    let said = std::cell::RefCell::new(None);
    let at_the_end = |m: Msg| {
        if matches!(&m, Msg::Status(s) if s == "Saving checksums…") {
            said.replace(Some(verify(&root, &quiet)));
        }
    };

    adb_backup(&phone, "Pixel", dest.path(), pick, &at_the_end).unwrap();

    let said = said.into_inner().expect("checksums saved");
    let said = said.err().unwrap_or_default();
    assert!(
        !said.contains("changed") && !said.contains("missing"),
        "{said}"
    );
    assert!(verify(&root, &quiet).is_ok());
}

#[test]
fn an_app_whose_piece_the_phone_could_not_list_keeps_its_old_set() {
    let (phone, dest, pick, root) = split_app_backup();
    let pieces = text(&root, "apps/com.x/pieces.txt");
    phone.put_at("/data/app/com.x/base.apk", "new base!", TIME + 60);
    phone.break_stat("/data/app/com.x/split.apk");

    let s = adb_backup(&phone, "Pixel", dest.path(), pick, &quiet).unwrap();

    assert_eq!(text(&root, "apps/com.x/base.apk"), "old base");
    assert_eq!(text(&root, "apps/com.x/split.apk"), "old split");
    assert_eq!(text(&root, "apps/com.x/pieces.txt"), pieces);
    assert!(
        s.problems.iter().any(|p| p.contains("com.x")),
        "{:?}",
        s.problems
    );
}

/// A file that grew to 4 GB or more, and an app with such a piece, are left out on a FAT32
/// drive: the file still counts as seen (not gone), and the app keeps its old pieces and list.
#[cfg(debug_assertions)]
#[test]
fn a_file_and_an_app_left_out_for_their_size_keep_their_last_backup() {
    use phone_backup::disk::force_fat32;

    let phone = FakePhone::new();
    phone.put_at("/sdcard/DCIM/photo.jpg", "small photo", TIME);
    phone.add_app(
        "com.x",
        &[("base.apk", "old base"), ("split.apk", "old split")],
    );
    let dest = folder();
    let pick = Pick {
        data: false,
        ..Pick::default()
    };
    let root = adb_backup(&phone, "Pixel", dest.path(), pick.clone(), &quiet)
        .unwrap()
        .root;
    let list = text(&root, "apps/com.x/pieces.txt");

    phone.put_at("/sdcard/DCIM/photo.jpg", "big photo", TIME + 60);
    phone.claim_size("/sdcard/DCIM/photo.jpg", FAT32_MOST + 1);
    phone.put_at("/data/app/com.x/base.apk", "new base!", TIME + 60);
    phone.put_at("/data/app/com.x/split.apk", "new split!", TIME + 60);
    phone.claim_size("/data/app/com.x/split.apk", FAT32_MOST + 1);
    let _fat32 = force_fat32(dest.path());
    let s = adb_backup(&phone, "Pixel", dest.path(), pick, &quiet).unwrap();

    assert_eq!(text(&root, "files/DCIM/photo.jpg"), "small photo");
    assert_eq!(text(&root, "apps/com.x/base.apk"), "old base");
    assert_eq!(text(&root, "apps/com.x/split.apk"), "old split");
    assert_eq!(text(&root, "apps/com.x/pieces.txt"), list);
    let kept = runs(&root).pop().unwrap();
    assert!(kept.gone.is_empty(), "{:?}", kept.gone);
    assert!(
        s.problems.iter().any(|p| p.contains("photo.jpg")),
        "{:?}",
        s.problems
    );
    assert!(
        s.problems.iter().any(|p| p.contains("com.x")),
        "{:?}",
        s.problems
    );
}

#[test]
fn a_second_phone_with_the_same_serial_number_gets_its_own_folder() {
    let first = phone_with_photos();
    let second = FakePhone::new();
    second.set_android_id("b2");
    second.put("/sdcard/Documents/notes.txt", "other phone's notes");
    let dest = folder();
    let first_root = back_up(&first, dest.path());

    let s = adb_backup(&second, "Pixel", dest.path(), files_only(), &quiet).unwrap();

    assert_eq!(s.root, dest.path().join("Pixel_FAKE0001_2"));
    assert_eq!(text(&first_root, "files/Documents/notes.txt"), "notes");
    assert_eq!(
        text(&s.root, "files/Documents/notes.txt"),
        "other phone's notes"
    );
    assert!(s.notes[0].contains("its own folder"), "{:?}", s.notes);
}

const SHARED_SERIAL: &str = "0123456789ABCDEF";

fn old_folder(dest: &Path, name: &str) -> PathBuf {
    let root = dest.join(name);
    put(&root, &[("files/old.txt", "old"), (REPORT, "report")]);
    root
}

/// A shared-serial phone that asked about the old `Pixel_<serial>` folder, with an affirmative
/// answer copied from its one question. The destination stays alive in the returned folder.
fn shared_serial_affirmative_answer() -> (tempfile::TempDir, PathBuf, [FolderAnswer; 1]) {
    let phone = FakePhone::named("adb-a", SHARED_SERIAL);
    phone.set_android_id("androidA");
    phone.put("/sdcard/Documents/notes.txt", "notes");
    let dest = folder();
    let old = old_folder(dest.path(), &format!("Pixel_{SHARED_SERIAL}"));
    let asked = std::cell::RefCell::new(Vec::new());
    let report = |m: Msg| {
        if let Msg::AskFolder(q) = m {
            asked.borrow_mut().push(q);
        }
    };
    adb_backup(&phone, "Pixel", dest.path(), files_only(), &report)
        .err()
        .expect("asks about the folder");
    let asked = asked.into_inner();
    assert_eq!(asked.len(), 1);
    let answers = [FolderAnswer {
        phone: asked[0].phone.clone(),
        model: asked[0].model.clone(),
        android_id: asked[0].android_id.clone(),
        phone_id: asked[0].phone_id.clone(),
        folder: old.clone(),
        yes: true,
    }];
    (dest, old, answers)
}

#[test]
fn a_shared_serial_usb_folder_with_no_phone_id_asks_before_writing_anything() {
    let phone = FakePhone::named("adb-a", SHARED_SERIAL);
    phone.set_android_id("androidA");
    phone.put("/sdcard/Documents/notes.txt", "notes");
    let dest = folder();
    let old = old_folder(dest.path(), &format!("Pixel_{SHARED_SERIAL}"));
    let asked = std::cell::RefCell::new(Vec::new());
    let report = |m: Msg| {
        if let Msg::AskFolder(q) = m {
            asked.borrow_mut().push(q);
        }
    };

    let err = adb_backup(&phone, "Pixel", dest.path(), files_only(), &report)
        .err()
        .expect("asks about the folder");

    assert_eq!(err, JobError::AskFolder.to_string());
    let asked = asked.into_inner();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].phone, "adb-a");
    assert_eq!(asked[0].model, "Pixel");
    assert_eq!(asked[0].folder, old);
    assert!(asked[0].last_backup.is_some(), "{:?}", asked[0]);
    assert!(!old.join(PHONE_TAG).exists() && !old.join(PHONE_ID).exists());
    assert_eq!(phone.file(ID_FILE), None);
    assert_eq!(
        fs::read_dir(&old).unwrap().count(),
        2,
        "nothing was written in the folder"
    );
    assert_eq!(
        fs::read_dir(dest.path()).unwrap().count(),
        1,
        "no new folder or lock"
    );
    assert_eq!(phone.pulls(), 0);
}

#[test]
fn a_yes_answer_goes_on_in_the_shared_serial_folder_and_marks_it() {
    let phone = FakePhone::named("adb-a", SHARED_SERIAL);
    phone.set_android_id("androidA");
    phone.put("/sdcard/Documents/notes.txt", "notes");
    let dest = folder();
    let old = old_folder(dest.path(), &format!("Pixel_{SHARED_SERIAL}"));
    let answers = [FolderAnswer {
        phone: "adb-a".into(),
        model: "Pixel".into(),
        android_id: Some("androidA".into()),
        phone_id: None,
        folder: old.clone(),
        yes: true,
    }];

    let s =
        adb_backup_answers(&phone, "Pixel", dest.path(), files_only(), &answers, &quiet).unwrap();

    assert_eq!(s.root, old);
    assert!(s.errors.is_empty(), "{:?}", s.errors);
    assert_eq!(text(&old, "files/Documents/notes.txt"), "notes");
    assert_eq!(text(&old, "files/old.txt"), "old");
    assert!(old.join(PHONE_TAG).is_file());
    assert!(old.join(PHONE_ID).is_file());
    assert!(phone.file(ID_FILE).is_some());
    assert!(
        s.notes.contains(&SAVED_ON_PHONE.to_string()),
        "{:?}",
        s.notes
    );
}

#[test]
fn a_no_answer_begins_a_new_folder_once_the_phone_holds_the_id() {
    let phone = FakePhone::named("adb-a", SHARED_SERIAL);
    phone.set_android_id("androidA");
    phone.put("/sdcard/Documents/notes.txt", "notes");
    let dest = folder();
    let old = old_folder(dest.path(), &format!("Pixel_{SHARED_SERIAL}"));
    let answers = [FolderAnswer {
        phone: "adb-a".into(),
        model: "Pixel".into(),
        android_id: Some("androidA".into()),
        phone_id: None,
        folder: old.clone(),
        yes: false,
    }];

    let s =
        adb_backup_answers(&phone, "Pixel", dest.path(), files_only(), &answers, &quiet).unwrap();

    let new = dest.path().join(format!("Pixel_{SHARED_SERIAL}_2"));
    assert_eq!(s.root, new);
    assert_eq!(text(&old, "files/old.txt"), "old");
    assert!(!old.join(PHONE_TAG).exists());
    assert!(new.join(PHONE_TAG).is_file());
    assert!(new.join(PHONE_ID).is_file());
    assert!(phone.file(ID_FILE).is_some());
    assert_eq!(text(&new, "files/Documents/notes.txt"), "notes");
    assert!(
        s.notes.iter().any(|n| n.contains("its own folder")),
        "{:?}",
        s.notes
    );
}

#[test]
fn a_no_answer_without_the_phones_id_copies_and_makes_nothing() {
    let phone = FakePhone::named("adb-a", SHARED_SERIAL);
    phone.set_android_id("");
    phone.refuse_id_file();
    phone.put("/sdcard/Documents/notes.txt", "notes");
    let dest = folder();
    let old = old_folder(dest.path(), &format!("Pixel_{SHARED_SERIAL}"));
    let answers = [FolderAnswer {
        phone: "adb-a".into(),
        model: "Pixel".into(),
        android_id: None,
        phone_id: None,
        folder: old.clone(),
        yes: false,
    }];

    let err = adb_backup_answers(&phone, "Pixel", dest.path(), files_only(), &answers, &quiet)
        .err()
        .expect("cannot begin a new folder");

    assert!(err.contains("new folder"), "{err}");
    assert!(err.contains("USB debugging"), "{err}");
    assert!(
        !dest
            .path()
            .join(format!("Pixel_{SHARED_SERIAL}_2"))
            .exists()
    );
    assert_eq!(fs::read_dir(dest.path()).unwrap().count(), 1);
    assert_eq!(fs::read_dir(&old).unwrap().count(), 2);
    assert!(!old.join(PHONE_TAG).exists() && !old.join(PHONE_ID).exists());
    assert_eq!(phone.file(ID_FILE), None);
    assert_eq!(phone.pulls(), 0);
}

/// Its Android ID, which the new folder keeps, tells the phones apart as well.
#[test]
fn a_no_answer_begins_a_new_folder_for_a_phone_with_an_android_id_that_refuses_the_id_file() {
    let phone = FakePhone::named("adb-a", SHARED_SERIAL);
    phone.set_android_id("androidA");
    phone.refuse_id_file();
    phone.put("/sdcard/Documents/notes.txt", "notes");
    let dest = folder();
    let old = old_folder(dest.path(), &format!("Pixel_{SHARED_SERIAL}"));
    let answers = [FolderAnswer {
        phone: "adb-a".into(),
        model: "Pixel".into(),
        android_id: Some("androidA".into()),
        phone_id: None,
        folder: old.clone(),
        yes: false,
    }];
    let second = dest.path().join(format!("Pixel_{SHARED_SERIAL}_2"));

    // The next backup asks about the old folder again, but not about the new one.
    for _ in 0..2 {
        let backed_up =
            adb_backup_answers(&phone, "Pixel", dest.path(), files_only(), &answers, &quiet)
                .unwrap();
        assert_eq!(backed_up.root, second);
    }
    assert_eq!(fs::read_dir(&old).unwrap().count(), 2, "left alone");
}

/// Nothing is there to be mixed up with, so a phone that refuses the ID file is still backed up.
#[test]
fn the_first_backup_of_a_shared_serial_asks_nothing_and_needs_no_id_file() {
    let phone = FakePhone::named("adb-a", SHARED_SERIAL);
    phone.set_android_id("");
    phone.refuse_id_file();
    phone.put("/sdcard/Documents/notes.txt", "notes");
    let dest = folder();

    let backed_up = adb_backup(&phone, "Pixel", dest.path(), files_only(), &quiet).unwrap();

    assert_eq!(
        backed_up.root,
        dest.path().join(format!("Pixel_{SHARED_SERIAL}"))
    );
    assert!(backed_up.root.join("files/Documents/notes.txt").exists());
}

#[test]
fn an_answer_does_not_hold_for_another_android_id() {
    let (dest, old, answers) = shared_serial_affirmative_answer();
    let other = FakePhone::named("adb-a", SHARED_SERIAL);
    other.set_android_id("androidB");
    other.put("/sdcard/Documents/notes.txt", "other notes");

    let err = adb_backup_answers(&other, "Pixel", dest.path(), files_only(), &answers, &quiet)
        .err()
        .expect("another Android ID asks again");

    assert_eq!(err, JobError::AskFolder.to_string());
    assert!(!old.join(PHONE_TAG).exists());
}

#[test]
fn an_answer_does_not_hold_for_another_id_file_on_the_phone() {
    let (dest, old, answers) = shared_serial_affirmative_answer();
    let other = FakePhone::named("adb-a", SHARED_SERIAL);
    other.set_android_id("androidA");
    other.set_id_file("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb");
    other.put("/sdcard/Documents/notes.txt", "other notes");

    let err = adb_backup_answers(&other, "Pixel", dest.path(), files_only(), &answers, &quiet)
        .err()
        .expect("another phone ID asks again");

    assert_eq!(err, JobError::AskFolder.to_string());
    assert!(!old.join(PHONE_TAG).exists());
}

#[test]
fn an_answer_does_not_hold_for_another_phone_or_folder() {
    let phone = FakePhone::named("adb-a", SHARED_SERIAL);
    phone.set_android_id("androidA");
    phone.put("/sdcard/Documents/notes.txt", "notes");
    let dest = folder();
    let old = old_folder(dest.path(), &format!("Pixel_{SHARED_SERIAL}"));
    let other_phone = [FolderAnswer {
        phone: "adb-b".into(),
        model: "Pixel".into(),
        android_id: Some("androidA".into()),
        phone_id: None,
        folder: old.clone(),
        yes: true,
    }];
    let err = adb_backup_answers(
        &phone,
        "Pixel",
        dest.path(),
        files_only(),
        &other_phone,
        &quiet,
    )
    .err()
    .expect("another phone's answer does not hold");
    assert_eq!(err, JobError::AskFolder.to_string());
    let other_folder = [FolderAnswer {
        phone: "adb-a".into(),
        model: "Pixel".into(),
        android_id: Some("androidA".into()),
        phone_id: None,
        folder: dest.path().join("Other"),
        yes: true,
    }];
    let err = adb_backup_answers(
        &phone,
        "Pixel",
        dest.path(),
        files_only(),
        &other_folder,
        &quiet,
    )
    .err()
    .expect("an answer for another folder does not hold");
    assert_eq!(err, JobError::AskFolder.to_string());
    assert!(!old.join(PHONE_TAG).exists() && !old.join(PHONE_ID).exists());
}

fn mtp_shared_ask(
    phone: &FakeMtp,
    dest: &Path,
    old: &Path,
) -> (
    Option<phone_backup::backup::Summary>,
    String,
    Vec<FolderQuestion>,
) {
    let asked = std::cell::RefCell::new(Vec::new());
    let report = |m: Msg| {
        if let Msg::AskFolder(q) = m {
            asked.borrow_mut().push(q);
        }
    };
    let result = mtp_backup(dest, &files_only(), &report);
    let (s, err) = match result {
        Ok(s) => (Some(s), String::new()),
        Err(e) => (None, e),
    };
    assert_eq!(err, JobError::AskFolder.to_string());
    let asked = asked.into_inner();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].folder, old);
    assert_eq!(asked[0].model, "Pixel MTP");
    assert!(asked[0].last_backup.is_some(), "{:?}", asked[0]);
    assert_eq!(fs::read_dir(old).unwrap().count(), 2);
    assert_eq!(fs::read_dir(dest).unwrap().count(), 1);
    assert!(!phone.storage(0).join(ON_PHONE).exists());
    (s, err, asked)
}

/// A File transfer phone (writable or read-only) that asked about the old folder for the shared
/// serial, with the user's yes or no answer copied from its one question. The phone stays alive
/// in the returned value so its registration stays held for the test.
fn mtp_shared_answer(
    writable: bool,
    yes: bool,
) -> (FakeMtp, tempfile::TempDir, PathBuf, [FolderAnswer; 1]) {
    let phone = if writable {
        FakeMtp::named(&["Internal shared storage"], "Pixel MTP", SHARED_SERIAL)
    } else {
        FakeMtp::read_only(&["Internal shared storage"], "Pixel MTP", SHARED_SERIAL)
    };
    phone.put(0, &[("DCIM/phone.jpg", "phone photo")]);
    let dest = folder();
    let old = old_folder(dest.path(), &format!("Pixel MTP_{SHARED_SERIAL}"));
    let (_, _, asked) = mtp_shared_ask(&phone, dest.path(), &old);
    let answers = [FolderAnswer {
        phone: asked[0].phone.clone(),
        model: asked[0].model.clone(),
        android_id: asked[0].android_id.clone(),
        phone_id: asked[0].phone_id.clone(),
        folder: old.clone(),
        yes,
    }];
    (phone, dest, old, answers)
}

#[test]
fn a_shared_serial_file_transfer_folder_with_no_phone_id_asks_before_writing_anything() {
    let phone = FakeMtp::named(&["Internal shared storage"], "Pixel MTP", SHARED_SERIAL);
    phone.put(0, &[("DCIM/phone.jpg", "phone photo")]);
    let dest = folder();
    let old = old_folder(dest.path(), &format!("Pixel MTP_{SHARED_SERIAL}"));

    let (s, err, asked) = mtp_shared_ask(&phone, dest.path(), &old);

    assert!(s.is_none());
    assert_eq!(err, JobError::AskFolder.to_string());
    assert!(!old.join(PHONE_TAG).exists() && !old.join(PHONE_ID).exists());
    assert!(!phone.storage(0).join(ON_PHONE).exists());
    assert!(!asked[0].phone.is_empty());

    let answers = [FolderAnswer {
        phone: asked[0].phone.clone(),
        model: asked[0].model.clone(),
        android_id: asked[0].android_id.clone(),
        phone_id: asked[0].phone_id.clone(),
        folder: old.clone(),
        yes: true,
    }];
    let made = mtp_backup_answers(dest.path(), &files_only(), &answers, &quiet).unwrap();
    assert_eq!(made.root, old);
    assert_eq!(text(&old, "files/DCIM/phone.jpg"), "phone photo");
    assert_eq!(text(&old, "files/old.txt"), "old");
    assert!(old.join(PHONE_TAG).is_file());
    assert!(phone.storage(0).join(ON_PHONE).is_file());
}

#[test]
fn a_file_transfer_no_answer_begins_a_new_folder_once_the_phone_holds_the_id() {
    let (phone, dest, old, answers) = mtp_shared_answer(true, false);

    let s = mtp_backup_answers(dest.path(), &files_only(), &answers, &quiet).unwrap();

    let new = dest.path().join(format!("Pixel MTP_{SHARED_SERIAL}_2"));
    assert_eq!(s.root, new);
    assert_eq!(text(&old, "files/old.txt"), "old");
    assert!(!old.join(PHONE_TAG).exists());
    assert!(new.join(PHONE_TAG).is_file());
    assert!(phone.storage(0).join(ON_PHONE).is_file());
    assert_eq!(text(&new, "files/DCIM/phone.jpg"), "phone photo");
    assert!(
        s.notes.iter().any(|n| n.contains("its own folder")),
        "{:?}",
        s.notes
    );
}

#[test]
fn a_file_transfer_no_answer_without_the_phones_id_copies_and_makes_nothing() {
    let (phone, dest, old, answers) = mtp_shared_answer(false, false);

    let err = mtp_backup_answers(dest.path(), &files_only(), &answers, &quiet)
        .err()
        .expect("cannot begin a new folder");

    assert!(err.contains("new folder"), "{err}");
    assert!(err.contains("USB debugging"), "{err}");
    assert_eq!(fs::read_dir(dest.path()).unwrap().count(), 1);
    assert_eq!(fs::read_dir(&old).unwrap().count(), 2);
    assert!(!old.join(PHONE_TAG).exists() && !old.join(PHONE_ID).exists());
    assert!(!phone.storage(0).join(ON_PHONE).exists());
}

#[test]
fn a_file_transfer_backup_that_took_the_id_does_not_say_another_phone_would_share_it() {
    let (phone, dest, _old, answers) = mtp_shared_answer(true, true);

    let s = mtp_backup_answers(dest.path(), &files_only(), &answers, &quiet).unwrap();

    assert!(phone.storage(0).join(ON_PHONE).is_file());
    assert!(
        !s.notes.iter().any(|n| n.contains("share this folder")),
        "{:?}",
        s.notes
    );
}

#[test]
fn a_file_transfer_backup_without_the_phones_id_says_the_next_backup_asks_again() {
    let (_phone, dest, _old, answers) = mtp_shared_answer(false, true);

    let s = mtp_backup_answers(dest.path(), &files_only(), &answers, &quiet).unwrap();

    assert!(
        s.notes
            .iter()
            .any(|n| n.contains("next backup") && n.contains("ask")),
        "{:?}",
        s.notes
    );
}

#[test]
fn a_file_transfer_yes_without_the_phones_id_asks_again_next_time() {
    let (phone, dest, old, answers) = mtp_shared_answer(false, true);

    let s = mtp_backup_answers(dest.path(), &files_only(), &answers, &quiet).unwrap();
    assert_eq!(s.root, old);
    assert!(!old.join(PHONE_TAG).exists());
    assert!(!phone.storage(0).join(ON_PHONE).exists());
    let err = mtp_backup(dest.path(), &files_only(), &quiet)
        .err()
        .expect("asks again next time");
    assert_eq!(err, JobError::AskFolder.to_string());
}

#[test]
fn the_same_phone_keeps_backing_up_into_its_folder() {
    let phone = phone_with_photos();
    let dest = folder();
    let root = back_up(&phone, dest.path());

    let s = adb_backup(&phone, "Pixel", dest.path(), files_only(), &quiet).unwrap();

    assert_eq!(s.root, root);
    assert!(s.notes.is_empty(), "{:?}", s.notes);
}

#[test]
fn a_backup_says_when_the_phone_has_a_work_profile() {
    let phone = phone_with_photos();
    phone.add_work_profile();
    let dest = folder();

    let s = adb_backup(&phone, "Pixel", dest.path(), files_only(), &quiet).unwrap();

    assert!(
        s.gaps.iter().any(|n| n
            == "Apps and files in a work profile, Secure Folder, dual apps or another user were not backed up."),
        "{:?}",
        s.gaps
    );
}

#[cfg(unix)]
#[cfg_attr(
    as_root,
    ignore = "root reads any file or folder, so none can be made unreadable"
)]
#[test]
fn a_backup_with_an_unhashable_file_says_so() {
    use std::os::unix::fs::PermissionsExt;
    let phone = FakePhone::new();
    phone.put("/sdcard/DCIM/a.jpg", "photo");
    let dest = folder();
    let root = back_up(&phone, dest.path());
    fs::remove_file(root.join(CHECKSUMS)).unwrap();
    let photo = root.join("files/DCIM/a.jpg");
    fs::set_permissions(&photo, fs::Permissions::from_mode(0o000)).unwrap();
    assert!(
        fs::read(&photo).is_err(),
        "this user reads any file, as root does, so the test cannot run"
    );

    let s = adb_backup(&phone, "Pixel", dest.path(), files_only(), &quiet).unwrap();

    assert!(
        s.problems
            .iter()
            .any(|p| p.starts_with("1 file could not be read to save its checksum")),
        "{:?}",
        s.problems
    );
}

/// A backup folder for the fake phone in `dest` whose `data` folder is a file, so nothing of
/// the personal data can be saved there; and the folder.
fn data_folder_blocked(dest: &Path) -> PathBuf {
    let root = dest.join("Pixel_FAKE0001");
    put(&root, &[("data", "a file where the data folder goes")]);
    root
}

#[test]
fn a_backup_of_personal_data_alone_leaves_the_files_outside_data_unread() {
    let phone = FakePhone::with_helper();
    phone.put("/sdcard/DCIM/a.jpg", "photo");
    phone.add_contact("Asha Rao", &[("phone_v2", "+91 98450 12345")]);
    let dest = folder();
    let root = adb_backup(&phone, "Pixel", dest.path(), Pick::default(), &quiet)
        .unwrap()
        .root;
    fs::remove_file(root.join("files/DCIM/a.jpg")).unwrap();
    // A copy a crashed run left half written: a walk of files/ would remove it.
    let left = root.join("files/.phone-backup-4000000000-1.part");
    fs::write(&left, "half").unwrap();
    phone.add_contact("Ravi Kumar", &[("phone_v2", "+91 98450 54321")]);

    let s = adb_backup(&phone, "Pixel", dest.path(), personal_only(), &quiet).unwrap();

    assert!(s.data.contains(&("Contacts", Kept::Saved)), "{:?}", s.data);
    assert!(text(&root, "data/contacts.vcf").contains("Ravi Kumar"));
    assert!(left.exists());
    let sums = load_sums(&root).unwrap();
    assert!(sums.keys().any(|k| k.as_str() == "files/DCIM/a.jpg"));
    assert!(runs(&root).pop().unwrap().gone.is_empty());
}

/// A contacts-only backup with files ticked but no file kind: no file is listed or copied.
/// `lines` is the number of shell lines `phone` had before the backup.
fn contacts_only_backup(phone: &FakePhone, dest: &Path, root: &Path, lines: usize) -> Summary {
    let pick = Pick {
        files: true,
        apps: false,
        kinds: [false; 5],
        personal: [true, false, false, false],
        ..Pick::default()
    };

    let s = adb_backup(phone, "Pixel", dest, pick, &quiet).unwrap();

    let new_lines = &phone.shell_lines()[lines..];
    assert!(
        !new_lines
            .iter()
            .any(|l| l.contains("find /sdcard") || l.contains("-type f")),
        "{new_lines:?}"
    );
    assert!(s.data.contains(&("Contacts", Kept::Saved)), "{:?}", s.data);
    assert!(text(root, "data/contacts.vcf").contains("Asha Rao"));
    assert_eq!((s.files, s.copied), (0, 0), "{:?}", s.errors);
    assert!(!s.pick.files, "{:?}", s.pick);
    assert!(verify(root, &quiet).unwrap().starts_with("All "));
    s
}

#[test]
fn a_backup_of_contacts_alone_lists_no_files_and_leaves_the_files_alone() {
    let phone = FakePhone::with_helper();
    phone.put("/sdcard/DCIM/a.jpg", "photo");
    phone.put("/sdcard/Documents/notes.txt", "notes");
    phone.add_contact("Asha Rao", &[("phone_v2", "+91 98450 12345")]);
    let dest = folder();
    let root = adb_backup(&phone, "Pixel", dest.path(), all_but_apps(), &quiet)
        .unwrap()
        .root;
    let lines = phone.shell_lines().len();
    let pulls = phone.pulls();

    contacts_only_backup(&phone, dest.path(), &root, lines);

    assert_eq!(phone.pulls(), pulls, "no file is copied");
    let last = runs(&root).pop().unwrap();
    assert!(last.added.is_empty(), "{:?}", last.added);
    assert!(last.replaced.is_empty(), "{:?}", last.replaced);
    assert!(last.gone.is_empty(), "{:?}", last.gone);
    let again = adb_backup(&phone, "Pixel", dest.path(), all_but_apps(), &quiet).unwrap();
    assert!(again.errors.is_empty(), "{:?}", again.errors);
    assert_eq!(again.copied, 0, "{:?}", again.errors);
}

#[test]
fn a_backup_of_contacts_alone_saves_them_when_storage_cannot_be_read() {
    let phone = FakePhone::with_helper();
    phone.put("/sdcard/DCIM/a.jpg", "photo");
    phone.add_contact("Asha Rao", &[("phone_v2", "+91 98450 12345")]);
    let dest = folder();
    let root = adb_backup(&phone, "Pixel", dest.path(), all_but_apps(), &quiet)
        .unwrap()
        .root;
    phone.unreadable("/sdcard");
    let lines = phone.shell_lines().len();

    let s = contacts_only_backup(&phone, dest.path(), &root, lines);

    assert!(s.errors.is_empty(), "{:?}", s.errors);
    assert!(s.problems.is_empty(), "{:?}", s.problems);
}

#[test]
fn contacts_vcf_holds_every_saved_contact_and_detail() {
    let phone = FakePhone::with_helper();
    phone.add_contact_rows(&[json!({
        "mimetype": "vnd.android.cursor.item/name",
        "data1": "Meera Nair"
    })]);
    phone.add_contact_rows(&[
        json!({"mimetype": "vnd.android.cursor.item/name", "data1": "Priya Sharma", "data2": "Priya", "data3": "Sharma"}),
        json!({"mimetype": "vnd.android.cursor.item/postal-address_v2", "data1": "12 MG Road, Bengaluru", "data4": "12 MG Road", "data7": "Bengaluru", "data9": "560001", "data10": "India"}),
        json!({"mimetype": "vnd.android.cursor.item/organization", "data1": "Acme Labs", "data4": "Engineer", "data5": "R&D"}),
        json!({"mimetype": "vnd.android.cursor.item/contact_event", "data1": "1990-05-12", "data2": "3"}),
        json!({"mimetype": "vnd.android.cursor.item/note", "data1": "Call after 6pm"}),
    ]);
    let dest = folder();

    let s = adb_backup(&phone, "Pixel", dest.path(), personal_only(), &quiet).unwrap();

    let vcf = text(&s.root, "data/contacts.vcf");
    assert!(vcf.contains("FN:Meera Nair"), "{vcf}");
    assert!(vcf.contains("FN:Priya Sharma"), "{vcf}");
    assert!(vcf.contains("N:Sharma;Priya;;;"), "{vcf}");
    assert!(
        vcf.contains("ADR:;;12 MG Road;Bengaluru;;560001;India"),
        "{vcf}"
    );
    assert!(vcf.contains("ORG:Acme Labs;R&D"), "{vcf}");
    assert!(vcf.contains("TITLE:Engineer"), "{vcf}");
    assert!(vcf.contains("BDAY:1990-05-12"), "{vcf}");
    assert!(vcf.contains("NOTE:Call after 6pm"), "{vcf}");
}

#[test]
fn personal_data_this_computer_could_not_save_is_not_blamed_on_the_phone() {
    let phone = FakePhone::with_helper();
    phone.add_contact("Asha Rao", &[("phone_v2", "+91 98450 12345")]);
    let dest = folder();
    let root = data_folder_blocked(dest.path());

    let s = adb_backup(&phone, "Pixel", dest.path(), personal_only(), &quiet).unwrap();

    assert!(
        s.data.contains(&("Contacts", Kept::NotSaved)),
        "{:?}",
        s.data
    );
    let report = text(&root, REPORT);
    assert!(
        report.contains("Contacts: could not be saved on this computer"),
        "{report}"
    );
    assert!(
        !report.contains("Contacts: the phone did not allow"),
        "{report}"
    );
}

#[test]
fn picture_messages_saved_without_some_pictures_are_partly_saved() {
    let phone = FakePhone::with_helper();
    phone.add_picture_message("+919900054321", TIME, "The view", "IMG_0001.jpg", b"jpeg");
    let dest = folder();
    let root = dest.path().join("Pixel_FAKE0001");
    put(
        &root,
        &[("data/mms", "a file where the pictures folder goes")],
    );

    let s = adb_backup(&phone, "Pixel", dest.path(), personal_only(), &quiet).unwrap();

    assert!(
        s.data.contains(&("Picture messages", Kept::Partly)),
        "{:?}",
        s.data
    );
    let report = text(&root, REPORT);
    assert!(
        report.contains("Picture messages: saved, but some of their pictures could not be"),
        "{report}"
    );
}

/// A phone with one of each kind of personal data.
fn phone_with_personal_data() -> FakePhone {
    let phone = FakePhone::with_helper();
    phone.add_contact("Asha Rao", &[("phone_v2", "+91 98450 12345")]);
    phone.add_call("+919845012345", TIME, 60, 1);
    phone.add_event("Dentist", TIME, TIME + 3600, "");
    phone.add_text("+919845012345", TIME, 1, "See you soon");
    phone
}

/// Personal data alone, of the kinds of `restore::PERSONAL` turned on in `personal`.
fn personal(personal: [bool; 4]) -> Pick {
    Pick {
        personal,
        ..personal_only()
    }
}

#[test]
fn only_the_picked_kinds_of_personal_data_are_read_and_saved() {
    let phone = phone_with_personal_data();
    let dest = folder();
    // Contacts and Messages, of Contacts, Call history, Calendar and Messages.
    let pick = personal([true, false, false, true]);

    let s = adb_backup(&phone, "Pixel", dest.path(), pick, &quiet).unwrap();

    let kinds: Vec<&str> = s.data.iter().map(|(k, _)| *k).collect();
    assert_eq!(kinds, ["Contacts", "Messages", "Picture messages"]);
    assert!(s.root.join("data/contacts.vcf").exists() && s.root.join("data/sms.txt").exists());
    assert!(!s.root.join("data/call_log.txt").exists());
    assert!(!s.root.join("data/calendar.txt").exists());
    let lines = phone.shell_lines();
    assert!(
        !lines
            .iter()
            .any(|l| l.contains("call_log") || l.contains("calendar"))
    );
}

#[test]
fn a_kind_of_personal_data_left_out_keeps_its_last_copy() {
    let phone = phone_with_personal_data();
    let dest = folder();
    let root = adb_backup(&phone, "Pixel", dest.path(), personal_only(), &quiet)
        .unwrap()
        .root;
    let calls = text(&root, "data/call_log.txt");
    phone.add_call("+919845054321", TIME + 60, 30, 2);
    phone.add_contact("Ravi Kumar", &[("phone_v2", "+91 98450 54321")]);

    adb_backup(
        &phone,
        "Pixel",
        dest.path(),
        personal([true, false, false, false]),
        &quiet,
    )
    .unwrap();

    assert_eq!(text(&root, "data/call_log.txt"), calls);
    assert!(text(&root, "data/contacts.vcf").contains("Ravi Kumar"));
    let sums = load_sums(&root).unwrap();
    assert!(sums.keys().any(|k| k.as_str() == "data/call_log.txt"));
    assert!(verify(&root, &quiet).is_ok());
    assert!(runs(&root).pop().unwrap().gone.is_empty());
}

/// A backup cut off while it reads one kind leaves the checksum file as it is then: each file
/// that is about to change has no sum there, and the other kinds keep theirs.
#[test]
fn only_the_picked_kind_is_without_checksums_while_it_is_read() {
    for password in [false, true] {
        for kind in 0..4 {
            let at = format!("kind {kind}, password {password}");
            let phone = phone_with_personal_data();
            phone.add_picture_message("+15550100", TIME, "one", "one.jpg", b"one");
            let dest = folder();
            let root = adb_backup(&phone, "Pixel", dest.path(), personal_only(), &quiet)
                .unwrap()
                .root;
            if password {
                set_password(&root, "pw", Scope::Data).unwrap();
                protect(&root, &quiet).unwrap();
            }
            let sums = || -> Vec<String> {
                let sums = load_sums(&root).unwrap();
                sums.keys().map(|k| k.as_str().to_string()).collect()
            };
            let files = |sums: &[String]| -> Vec<(String, Vec<u8>)> {
                let data = sums.iter().filter(|k| k.starts_with("data/"));
                data.map(|k| (k.clone(), fs::read(root.join(k)).unwrap()))
                    .collect()
            };
            let before = files(&sums());
            assert_eq!(before.len(), 12, "{at}: {before:?}");
            phone.add_contact("Bob Ray", &[("phone_v2", "+1 555 0101")]);
            phone.add_call("+15550101", TIME, 5, 1);
            phone.add_event("Dentist", TIME, TIME + 60, "");
            phone.add_text("+15550101", TIME, 1, "second");
            phone.add_picture_message("+15550101", TIME, "two", "two.jpg", b"two");
            let mut picked = [false; 4];
            picked[kind] = true;
            let while_read = std::cell::RefCell::new(None);
            adb_backup(&phone, "Pixel", dest.path(), personal(picked), &|m| {
                if matches!(m, Msg::Step { .. }) {
                    while_read.borrow_mut().get_or_insert_with(sums);
                }
            })
            .unwrap();
            let while_read = while_read.take().unwrap();

            let after = files(&sums());
            let changed = |k: &String| {
                let of = |l: &[(String, Vec<u8>)]| l.iter().find(|(p, _)| p == k).cloned();
                of(&before) != of(&after)
            };
            for (file, _) in &before {
                let name = file.trim_start_matches("data/");
                let of_kind = [
                    &["contacts"][..],
                    &["call_log"],
                    &["calendar"],
                    &["sms", "mms"],
                ][kind]
                    .iter()
                    .any(|k| name.starts_with(k));
                assert_eq!(while_read.contains(file), !of_kind, "{at}: {file}");
                assert!(!changed(file) || of_kind, "{at}: {file} changed");
            }
            assert!(before.iter().any(|(k, _)| changed(k)), "{at}: none changed");
            assert!(before.iter().all(|(k, _)| sums().contains(k)), "{at}");
            forget(&root);
        }
    }
}

/// A file with two different sums in the checksum file has none that counts, but both lines are
/// there: they too must be gone before the file changes.
#[test]
fn damaged_checksum_lines_of_a_picked_kind_go_before_it_is_read() {
    let phone = phone_with_personal_data();
    let dest = folder();
    let root = adb_backup(&phone, "Pixel", dest.path(), personal_only(), &quiet)
        .unwrap()
        .root;
    fs::remove_file(root.join("data/call_log.json")).unwrap();
    let list = root.join(CHECKSUMS);
    let mut lines: Vec<String> = text(&root, CHECKSUMS)
        .lines()
        .filter(|l| !l.contains("data/call_log."))
        .map(String::from)
        .collect();
    lines.push(format!("{}  data/call_log.txt", "1".repeat(64)));
    lines.push(format!("{}  data/call_log.txt", "2".repeat(64)));
    fs::write(&list, lines.join("\n") + "\n").unwrap();
    let while_read = std::cell::RefCell::new(None);

    adb_backup(
        &phone,
        "Pixel",
        dest.path(),
        personal([false, true, false, false]),
        &|m| {
            if matches!(m, Msg::Step { .. }) {
                while_read
                    .borrow_mut()
                    .get_or_insert_with(|| fs::read_to_string(&list).unwrap());
            }
        },
    )
    .unwrap();

    let while_read = while_read.take().unwrap();
    assert!(!while_read.contains("data/call_log.txt"), "{while_read}");
    assert!(while_read.contains("data/contacts.txt"), "{while_read}");
}

#[test]
fn no_kind_of_personal_data_picked_puts_no_helper_on_the_phone() {
    let phone = phone_with_personal_data();
    phone.put("/sdcard/DCIM/a.jpg", "photo");
    let dest = folder();
    let pick = Pick {
        apps: false,
        personal: [false; 4],
        ..Pick::default()
    };

    let s = adb_backup(&phone, "Pixel", dest.path(), pick, &quiet).unwrap();

    assert_eq!(phone.helpers_started(), 0);
    assert!(phone.notices().is_empty(), "{:?}", phone.notices());
    assert!(s.data.is_empty(), "{:?}", s.data);
    assert!(!s.root.join("data").exists());
}

/// Backs up `phone`'s files and personal data, and gives how it ended with what the helper's
/// notice had done when the file list was first read.
fn notices_by_listing(phone: &FakePhone) -> (Result<Summary, String>, Vec<String>) {
    let dest = folder();
    let at_listing = std::cell::RefCell::new(None);
    let each = |m: Msg| {
        if let Msg::Status(s) = m
            && s == "Reading the file list on Pixel…"
            && at_listing.borrow().is_none()
        {
            at_listing.replace(Some(phone.notices()));
        }
    };
    let r = adb_backup(phone, "Pixel", dest.path(), all_but_apps(), &each);
    (r, at_listing.into_inner().unwrap_or_default())
}

#[test]
fn the_backup_notice_stays_open_through_the_file_part_and_closes_at_the_end() {
    let phone = phone_with_personal_data();
    phone.put("/sdcard/DCIM/a.jpg", "photo");

    let (r, at_listing) = notices_by_listing(&phone);

    assert!(r.is_ok(), "{:?}", r.err());
    assert_eq!(at_listing, ["backup"]);
    assert_eq!(phone.notices(), ["backup", "closed"]);
}

#[test]
fn the_backup_notice_closes_when_stop_ends_the_backup() {
    let phone = phone_with_personal_data();
    phone.put("/sdcard/DCIM/a.jpg", "photo");
    phone.put("/sdcard/DCIM/b.jpg", "photo b");
    phone.stop_after_pulls(0);

    let (r, at_listing) = notices_by_listing(&phone);

    assert_eq!(r.err(), Some(JobError::Stopped.to_string()));
    assert_eq!(at_listing, ["backup"]);
    assert_eq!(phone.notices(), ["backup", "closed"]);
}

#[test]
fn the_backup_notice_closes_when_an_unplug_ends_the_backup() {
    let phone = phone_with_personal_data();
    phone.put("/sdcard/DCIM/a.jpg", "photo");
    phone.unplug_after_pulls(0);

    let (r, _) = notices_by_listing(&phone);

    assert_eq!(r.err(), Some(JobError::Disconnected.to_string()));
    // Asked of the phone even so: one that is back by then closes it.
    assert_eq!(phone.notices(), ["backup", "closed"]);
}

#[test]
fn the_backup_notice_closes_when_an_error_ends_the_backup() {
    let phone = phone_with_personal_data();
    phone.unreadable("/sdcard");

    let (r, at_listing) = notices_by_listing(&phone);

    assert!(r.is_err());
    assert_eq!(at_listing, ["backup"]);
    assert_eq!(phone.notices(), ["backup", "closed"]);
}

/// Backs up `phone`'s personal data, with the helper kept between backups when `keep`, and
/// gives what the backup said as it went.
fn back_up_personal(phone: &FakePhone, dest: &Path, keep: bool) -> Vec<String> {
    let said = std::cell::RefCell::new(Vec::new());
    let pick = Pick {
        keep_helper: keep,
        ..personal_only()
    };
    let s = adb_backup(phone, "Pixel", dest, pick, &|m| {
        if let Msg::Status(s) = m {
            said.borrow_mut().push(s);
        }
    })
    .unwrap();
    assert!(s.data.contains(&("Contacts", Kept::Saved)), "{:?}", s.data);
    said.into_inner()
}

#[test]
fn the_helper_is_installed_for_each_backup_and_removed_after_unless_kept() {
    let phone = phone_with_personal_data();
    let dest = folder();

    let said = back_up_personal(&phone, dest.path(), false);
    back_up_personal(&phone, dest.path(), false);

    assert_eq!(phone.helper_installs(), 2);
    assert_eq!(phone.helper_on_phone(), None);
    assert!(
        said.iter()
            .any(|s| s.starts_with("Removing Phone Backup Helper"))
    );
}

#[test]
fn a_kept_helper_of_this_apps_version_is_not_installed_again() {
    let phone = phone_with_personal_data();
    let dest = folder();

    let said = back_up_personal(&phone, dest.path(), true);
    assert_eq!(phone.helper_installs(), 1);
    assert_eq!(phone.helper_on_phone(), Some(helper_version()));
    back_up_personal(&phone, dest.path(), true);

    assert_eq!(phone.helper_installs(), 1);
    assert_eq!(phone.helper_on_phone(), Some(helper_version()));
    assert!(!said.iter().any(|s| s.starts_with("Removing")), "{said:?}");
    // Each backup still shows its notice, and closes it at the end.
    assert_eq!(phone.notices(), ["backup", "closed", "backup", "closed"]);
}

#[test]
fn a_kept_helper_older_than_this_apps_is_installed_over() {
    let phone = phone_with_personal_data();
    phone.keeps_helper(helper_version() - 1, true);

    back_up_personal(&phone, folder().path(), true);

    assert_eq!(phone.helper_installs(), 1);
    assert_eq!(phone.helper_on_phone(), Some(helper_version()));
}

#[test]
fn a_kept_helper_that_lost_its_permissions_is_installed_again_to_get_them_back() {
    let phone = phone_with_personal_data();
    phone.keeps_helper(helper_version(), false);

    back_up_personal(&phone, folder().path(), true);

    assert_eq!(phone.helper_installs(), 1);
}

#[test]
fn turning_the_switch_off_removes_a_kept_helper_after_the_next_backup() {
    let phone = phone_with_personal_data();
    phone.keeps_helper(helper_version(), true);

    back_up_personal(&phone, folder().path(), false);

    assert_eq!(phone.helper_installs(), 1);
    assert_eq!(phone.helper_on_phone(), None);
}

/// The lines of each step a backup of `phone`'s personal data says, with its count of parts.
fn steps(phone: &FakePhone) -> Vec<(String, usize, usize)> {
    let dest = folder();
    let said = std::cell::RefCell::new(Vec::new());
    adb_backup(phone, "Pixel", dest.path(), personal_only(), &|m| {
        if let Msg::Step { done, total, line } = m {
            said.borrow_mut().push((line, done, total));
        }
    })
    .unwrap();
    said.into_inner()
}

#[test]
fn saving_personal_data_says_which_kind_of_four_it_saves() {
    let phone = FakePhone::with_helper();
    phone.add_contact("Asha Rao", &[("phone_v2", "+91 98450 12345")]);

    let said = steps(&phone);

    let lines: Vec<(&str, usize)> = said.iter().map(|(l, d, _)| (l.as_str(), *d)).collect();
    assert_eq!(
        lines,
        [
            ("Saving contacts (1 of 4)…", 0),
            ("Saving call history (2 of 4)…", 1),
            ("Saving calendar (3 of 4)…", 2),
            ("Saving messages (4 of 4)…", 3),
            ("Saving picture messages (4 of 4)…", 3),
        ]
    );
    assert!(said.iter().all(|(_, _, total)| *total == 4));
}

/// Personal data is saved, with its checksums, before the phone's files are listed, so it is
/// safe even if the file part stalls; at the end the lines of `data/` and `files/` both match.
#[test]
fn personal_data_is_saved_with_its_checksums_before_the_files_are_listed() {
    let phone = phone_with_personal_data();
    phone.put("/sdcard/DCIM/Camera/a.jpg", "photo a");
    phone.put("/sdcard/DCIM/Camera/b.jpg", "photo b");
    let dest = folder();
    let pick = all_but_apps();
    let root = adb_backup(&phone, "Pixel", dest.path(), pick.clone(), &quiet)
        .unwrap()
        .root;
    phone.add_contact("Ravi Kumar", &[("phone_v2", "+91 98450 54321")]);
    phone.put_at("/sdcard/DCIM/Camera/a.jpg", "photo a, edited", TIME + 60);
    // What the backup folder held when the file list was first read.
    let at_listing = std::cell::RefCell::new(None);
    let saw_step = std::cell::Cell::new(false);
    let each = |m: Msg| match m {
        Msg::Step { .. } => saw_step.set(true),
        Msg::Status(s)
            if s == "Reading the file list on Pixel…" && at_listing.borrow().is_none() =>
        {
            let contacts = text(&root, "data/contacts.vcf");
            at_listing.replace(Some((saw_step.get(), contacts, sha256sum_c_fails(&root))));
        }
        _ => {}
    };

    let s = adb_backup(&phone, "Pixel", dest.path(), pick, &each).unwrap();

    let (stepped, contacts, fails) = at_listing.into_inner().expect("the file list read");
    assert!(stepped, "personal data saved after the file list");
    assert!(contacts.contains("Ravi Kumar"), "{contacts}");
    assert!(fails.is_empty(), "{fails:?}");
    assert_eq!(s.copied, 1, "{:?}", s.errors);
    let sums = load_sums(&root).unwrap();
    for rel in [
        "data/contacts.txt",
        "data/calendar.txt",
        "files/DCIM/Camera/a.jpg",
    ] {
        assert_eq!(
            sums.get(rel).map(String::as_str),
            sha256(&root.join(rel)).ok().as_deref(),
            "{rel}"
        );
    }
    assert!(sha256sum_c_fails(&root).is_empty());
    assert!(verify(&root, &quiet).unwrap().starts_with("All "));
}

#[test]
fn saving_picture_messages_counts_their_pictures() {
    let phone = with_picture_messages(FakePhone::with_helper(), 2);
    phone.add_picture_message("+919900054322", TIME + 9, "Again", "IMG_0002.jpg", b"jpeg2");

    let said = steps(&phone);

    let pictures: Vec<_> = said
        .iter()
        .filter(|(l, ..)| l.starts_with("Saving picture messages:"))
        .collect();
    assert_eq!(
        pictures.last().map(|(l, d, t)| (l.as_str(), *d, *t)),
        Some(("Saving picture messages: 2 of 2", 2, 2)),
        "{said:?}"
    );
}

/// `phone` with picture messages: one picture with its text, then `texts` with text only.
fn with_picture_messages(phone: FakePhone, texts: i64) -> FakePhone {
    phone.add_picture_message("+919900054321", TIME, "The view", "IMG_0001.jpg", b"jpeg");
    for i in 0..texts {
        phone.add_picture_text(&format!("+1555{i:07}"), TIME + 1 + i, "Hello");
    }
    phone
}

/// The `mms.txt` a personal data backup of `phone` saves.
fn mms_saved(phone: &FakePhone) -> String {
    let dest = folder();
    let s = adb_backup(phone, "Pixel", dest.path(), personal_only(), &quiet).unwrap();
    assert!(
        s.data.contains(&("Picture messages", Kept::Saved)),
        "{:?}",
        s.data
    );
    text(&s.root, "data/mms.txt")
}

#[test]
fn picture_message_senders_of_1000_messages_take_two_phone_programs_with_the_helper() {
    let phone = with_picture_messages(FakePhone::with_helper(), 999);

    let mms = mms_saved(&phone);

    assert_eq!(phone.mms_programs(), 2);
    assert_eq!(mms.matches(", address=").count(), 1000);
}

#[test]
fn picture_message_senders_are_saved_byte_for_byte_alike_with_or_without_the_helper() {
    let helped = with_picture_messages(FakePhone::with_helper(), 3);
    let alone = with_picture_messages(FakePhone::new(), 3);

    let (with, without) = (mms_saved(&helped), mms_saved(&alone));

    assert_eq!(with, without);
    assert_eq!((helped.mms_programs(), alone.mms_programs()), (2, 2 + 4));
}

/// The pictures a personal data backup of `phone` with three of them saves, by name.
fn pictures_saved(phone: &FakePhone) -> BTreeMap<String, Vec<u8>> {
    let long: Vec<u8> = (0..200_000u32).map(|i| (i * 7 % 251) as u8).collect();
    phone.add_picture_message("+919900054321", TIME, "The view", "IMG_0001.jpg", b"jpeg");
    phone.add_picture_message("+919900054321", TIME + 1, "Again", "IMG_0002.jpg", &long);
    phone.add_picture_message("+919900054321", TIME + 2, "Nothing", "IMG_0003.jpg", b"");
    let dest = folder();
    let s = adb_backup(phone, "Pixel", dest.path(), personal_only(), &quiet).unwrap();
    assert!(
        s.data.contains(&("Picture messages", Kept::Saved)),
        "{:?}",
        s.data
    );
    let entries = fs::read_dir(s.root.join("data/mms")).unwrap();
    entries
        .map(|e| e.unwrap())
        .map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            (name, fs::read(e.path()).unwrap())
        })
        .collect()
}

#[test]
fn the_helper_sends_the_pictures_of_picture_messages_with_no_phone_program() {
    let helped = FakePhone::with_helper();
    let alone = FakePhone::new();

    let (with, without) = (pictures_saved(&helped), pictures_saved(&alone));

    assert_eq!(with, without);
    assert!(with.len() >= 3, "{:?}", with.keys());
    assert_eq!((helped.part_programs(), alone.part_programs()), (0, 3));
}

#[test]
fn a_picture_the_helper_does_not_give_whole_is_read_on_the_phone() {
    let older = FakePhone::with_helper();
    older.helper_knows_no_parts();
    let damaging = FakePhone::with_helper();
    damaging.helper_damages_part(1);
    let alone = FakePhone::new();

    let want = pictures_saved(&alone);

    assert_eq!(pictures_saved(&older), want);
    assert_eq!(older.part_programs(), 3);
    assert_eq!(pictures_saved(&damaging), want);
    assert_eq!(damaging.part_programs(), 1);
}

#[test]
fn without_the_helper_picture_message_senders_are_read_by_the_ids_listed() {
    // No second listing of the ids: one that failed without a word gave no senders at all.
    let alone = with_picture_messages(FakePhone::new(), 2);

    let mms = mms_saved(&alone);

    assert_eq!(mms.matches(", address=").count(), 3);
    assert_eq!(alone.mms_programs(), 2 + 3);
}

/// What the backup said while it read who sent the picture messages: (done, total, line).
fn senders_steps(phone: &FakePhone) -> Vec<(usize, usize, String)> {
    let dest = folder();
    let steps = std::cell::RefCell::new(Vec::new());
    let report = |m: Msg| match m {
        Msg::Step { done, total, line } if line.contains("who sent") => {
            steps.borrow_mut().push((done, total, line));
        }
        _ => {}
    };
    let _ = adb_backup(phone, "Pixel", dest.path(), personal_only(), &report);
    steps.into_inner()
}

#[test]
fn the_slow_read_of_picture_message_senders_says_how_far_it_is() {
    let alone = with_picture_messages(FakePhone::new(), 59);

    let steps = senders_steps(&alone);

    let counts: Vec<(usize, usize)> = steps.iter().map(|(d, t, _)| (*d, *t)).collect();
    assert_eq!(counts, [(0, 60), (25, 60), (50, 60), (60, 60)]);
    assert_eq!(steps[1].2, "Reading who sent picture messages: 25 of 60");

    // Those the helper gave are done already, and with all of them there is nothing slow to say.
    let helped = with_picture_messages(FakePhone::with_helper(), 3);
    assert_eq!(senders_steps(&helped), []);
    helped.hide_picture_message_from_helper(3);
    let counts: Vec<(usize, usize)> = senders_steps(&helped).iter().map(|s| (s.0, s.1)).collect();
    assert_eq!(counts, [(3, 4), (4, 4)]);
}

#[test]
fn stop_ends_the_read_of_picture_message_senders_at_the_next_batch_and_keeps_the_last_copy() {
    let phone = with_picture_messages(FakePhone::new(), 59);
    let dest = folder();
    let root = adb_backup(&phone, "Pixel", dest.path(), personal_only(), &quiet)
        .unwrap()
        .root;
    let before = text(&root, "data/mms.txt");
    let asked = phone.mms_programs();
    let cancel = Cancel::new();
    let _job = cancel.enter();
    phone.stop_after_line("/addr", &cancel);

    let ended = adb_backup(&phone, "Pixel", dest.path(), personal_only(), &quiet);

    assert!(ended.is_err());
    assert_eq!(phone.mms_programs() - asked, 2 + 25, "one batch, no more");
    assert_eq!(text(&root, "data/mms.txt"), before);
}

#[test]
fn pause_holds_the_read_of_picture_message_senders_after_the_batch() {
    let phone = with_picture_messages(FakePhone::new(), 59);
    let dest = folder();
    let cancel = Cancel::new();
    let _job = cancel.enter();
    let (went_on, heard) = std::sync::mpsc::channel();
    let heard = std::cell::RefCell::new(Some(heard));
    let report = |m: Msg| match m {
        Msg::Step { done: 25, .. } => {
            cancel.pause(true);
            let (paused, heard) = (cancel.clone(), heard.take().unwrap());
            // Stop ends the pause, once the next batch was read or had its time to be.
            std::thread::spawn(move || {
                let _ = heard.recv_timeout(std::time::Duration::from_millis(300));
                paused.stop();
            });
        }
        Msg::Step { done: 50, .. } => _ = went_on.send(()),
        _ => {}
    };

    let ended = adb_backup(&phone, "Pixel", dest.path(), personal_only(), &report);

    assert!(ended.is_err());
    assert_eq!(phone.mms_programs(), 2 + 25, "nothing is read while paused");
}

#[test]
fn picture_messages_whose_senders_cannot_be_read_are_not_saved_as_whole() {
    let helped = with_picture_messages(FakePhone::with_helper(), 2);
    helped.hide_picture_message_from_helper(3);
    helped.fail_picture_message_senders();
    let dest = folder();

    let s = adb_backup(&helped, "Pixel", dest.path(), personal_only(), &quiet).unwrap();

    assert!(
        s.data.contains(&("Picture messages", Kept::Refused)),
        "{:?}",
        s.data
    );
    assert!(!s.root.join("data/mms.txt").exists());
}

#[test]
fn a_picture_message_hidden_from_the_helper_has_its_senders_read_on_the_phone() {
    let helped = with_picture_messages(FakePhone::with_helper(), 3);
    helped.hide_picture_message_from_helper(3);
    let alone = with_picture_messages(FakePhone::new(), 3);

    let (with, without) = (mms_saved(&helped), mms_saved(&alone));

    assert_eq!(helped.mms_programs(), 2 + 1);
    assert_eq!(with.matches(", address=").count(), 4);
    // The senders read on the phone come after those the helper gave; each names its message.
    let sorted = |text: &str| {
        let mut lines: Vec<String> = text.lines().map(String::from).collect();
        lines.sort();
        lines
    };
    assert_eq!(sorted(&with), sorted(&without));
}

#[test]
fn the_first_backup_saves_the_phones_id_on_it_and_in_its_folder_and_says_so() {
    let phone = phone_with_photos();
    let dest = folder();

    let s = adb_backup(&phone, "Pixel", dest.path(), files_only(), &quiet).unwrap();

    let on_phone = String::from_utf8(phone.file(ID_FILE).expect("the ID file")).unwrap();
    assert_eq!(on_phone.trim().len(), 32, "{on_phone}");
    assert_eq!(
        text(&s.root, PHONE_TAG),
        format!("{}\nPixel\n", on_phone.trim())
    );
    assert!(
        s.notes.contains(&SAVED_ON_PHONE.to_string()),
        "{:?}",
        s.notes
    );
}

#[test]
fn the_phones_id_file_is_not_backed_up() {
    let phone = phone_with_photos();
    let dest = folder();
    back_up(&phone, dest.path());

    let s = adb_backup(&phone, "Pixel", dest.path(), files_only(), &quiet).unwrap();

    assert!(!s.root.join("files").join(".phone-backup-id").exists());
    assert!(s.notes.is_empty(), "{:?}", s.notes);
}

#[test]
fn a_phone_holding_an_id_backs_up_into_the_folder_holding_it_under_any_name() {
    let phone = phone_with_photos();
    let id = "0123456789abcdef0123456789abcdef";
    phone.put(ID_FILE, format!("{id}\n"));
    let dest = folder();
    // As a File transfer backup of the same phone names its folder.
    let other = dest.path().join("Pixel_9f86d081884c7d659a2feaa0c55ad015");
    put(&other, &[(PHONE_TAG, &format!("{id}\nPixel\n"))]);

    let s = adb_backup(&phone, "Pixel", dest.path(), files_only(), &quiet).unwrap();

    assert_eq!(s.root, other);
    assert!(s.notes.is_empty(), "{:?}", s.notes);
}

#[test]
fn a_phone_that_refuses_the_id_file_is_still_backed_up_and_the_user_told() {
    let phone = phone_with_photos();
    phone.refuse_id_file();
    let dest = folder();

    let s = adb_backup(&phone, "Pixel", dest.path(), files_only(), &quiet).unwrap();

    assert_eq!(text(&s.root, "files/Documents/notes.txt"), "notes");
    assert!(s.notes.contains(&NOT_ON_PHONE.to_string()), "{:?}", s.notes);
    // The folder holds no ID the phone does not hold, so a File transfer backup still finds it.
    assert!(!s.root.join(PHONE_TAG).exists());
}

/// Every line of the checksum file of `root` that `sha256sum -c` would call FAILED: a file that
/// is not there, or whose SHA-256 is not the one the line gives.
fn sha256sum_c_fails(root: &Path) -> Vec<String> {
    fs::read_to_string(root.join(CHECKSUMS))
        .unwrap()
        .lines()
        .filter(|l| {
            let (sum, path) = l.split_at(64);
            let path = path.strip_prefix("  ").unwrap();
            sha256(&root.join(path)).ok().as_deref() != Some(sum)
        })
        .map(str::to_string)
        .collect()
}

/// What a File transfer backup cut short leaves in the backup `root` once it has placed a new
/// copy of `files/Docs/a.txt` ("second") and named the phone's `Docs/C:.txt`
/// `files/Docs/C_x.txt`: the checksum file without a's line, written before a's folder was
/// downloaded; the copies; and the journal of the list of renamed files, each line synced
/// before the change it records. The list itself is written only when a run ends.
fn cut_short_file_transfer_backup(root: &Path) {
    let mut sums = load_sums(root).unwrap();
    sums.retain(|path, _| path.as_str() != "files/Docs/a.txt");
    write_sums(root, &sums).unwrap();
    fs::write(root.join("files/Docs/a.txt"), "second").unwrap();
    fs::write(
        root.join("renamed.txt.journal"),
        "+files/Docs/C_x.txt\t/sdcard/Docs/C:.txt\n",
    )
    .unwrap();
    fs::write(root.join("files/Docs/C_x.txt"), "cee").unwrap();
    // Copies made over File transfer carry the phone's time.
    for (rel, time) in [
        ("files/Docs/a.txt", TIME + 60),
        ("files/Docs/C_x.txt", TIME),
    ] {
        let at = std::time::UNIX_EPOCH + std::time::Duration::from_secs(time as u64);
        let file = fs::File::options()
            .write(true)
            .open(root.join(rel))
            .unwrap();
        file.set_modified(at).unwrap();
    }
}

#[test]
fn a_file_transfer_backup_cut_short_keeps_checksums_sha256sum_passes_and_its_names() {
    let phone = FakePhone::new();
    phone.put("/sdcard/Docs/a.txt", "first");
    phone.put("/sdcard/Docs/b.txt", "bee");
    let dest = folder();
    let root = back_up(&phone, dest.path());

    cut_short_file_transfer_backup(&root);

    assert_eq!(sha256sum_c_fails(&root), Vec::<String>::new());
    let said = verify(&root, &quiet).unwrap_err();
    assert!(
        said.contains("no checksum") && !said.contains("changed"),
        "{said}"
    );
    assert_eq!(
        load_renamed(&root).unwrap()["files/Docs/C_x.txt"],
        "/sdcard/Docs/C:.txt"
    );

    phone.put_at("/sdcard/Docs/a.txt", "second", TIME + 60);
    phone.put("/sdcard/Docs/C:.txt", "cee");
    let s = adb_backup(&phone, "Pixel", dest.path(), files_only(), &quiet).unwrap();

    assert!(s.errors.is_empty(), "{:?}", s.errors);
    assert!(!root.join("renamed.txt.journal").exists());
    assert!(verify(&root, &quiet).unwrap().starts_with("All "));
    assert_eq!(sha256sum_c_fails(&root), Vec::<String>::new());
    // The name the cut-short run gave is kept: the file is not copied again under another.
    let docs: Vec<String> = fs::read_dir(root.join("files/Docs"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(docs.len(), 3, "{docs:?}");
    assert_eq!(text(&root, "files/Docs/C_x.txt"), "cee");
    assert_eq!(
        load_renamed(&root).unwrap()["files/Docs/C_x.txt"],
        "/sdcard/Docs/C:.txt"
    );
}

#[test]
fn a_backup_cut_short_after_some_replaced_files_leaves_checksums_sha256sum_passes() {
    let phone = FakePhone::new();
    let dirs = ["/sdcard/A", "/sdcard/B", "/sdcard/C", "/sdcard/D"];
    for dir in dirs {
        phone.put_folder(dir, "f.txt", "first", TIME);
    }
    let dest = folder();
    let root = back_up(&phone, dest.path());
    for dir in dirs {
        phone.put_folder(dir, "f.txt", "second", TIME + 60);
    }
    // Two folders' files arrive, then the cable is pulled.
    phone.unplug_after_pulls(2);

    let cut = adb_backup(&phone, "Pixel", dest.path(), files_only(), &quiet);

    assert_eq!(cut.err(), Some(JobError::Disconnected.to_string()));
    assert_eq!(text(&root, "files/A/f.txt"), "second");
    assert_eq!(sha256sum_c_fails(&root), Vec::<String>::new());
}

#[test]
fn a_folder_of_small_files_comes_in_one_stream_and_a_big_file_alone() {
    let phone = FakePhone::new();
    for name in ["a", "b", "c", "d"] {
        phone.put(&format!("/sdcard/DCIM/{name}.jpg"), format!("photo {name}"));
    }
    let big = vec![7u8; 300 * 1024];
    phone.put("/sdcard/DCIM/big.mp4", big.clone());
    let dest = folder();

    let root = back_up(&phone, dest.path());

    assert_eq!(phone.streams(), 1);
    for name in ["a", "b", "c", "d"] {
        let saved = fs::read_to_string(root.join(format!("files/DCIM/{name}.jpg"))).unwrap();
        assert_eq!(saved, format!("photo {name}"));
    }
    assert_eq!(fs::read(root.join("files/DCIM/big.mp4")).unwrap(), big);
    assert!(verify(&root, &quiet).unwrap().starts_with("All "));
}

#[test]
fn a_file_changed_after_the_listing_is_left_out_of_the_stream_named_and_the_rest_saved() {
    let phone = FakePhone::new();
    for name in ["a", "b", "c", "d"] {
        phone.put(&format!("/sdcard/DCIM/{name}.jpg"), format!("photo {name}"));
    }
    phone.change_before_stream("/sdcard/DCIM/a.jpg", "photo a, edited");
    let dest = folder();

    let s = adb_backup(&phone, "Pixel", dest.path(), files_only(), &quiet).unwrap();

    assert_eq!(phone.streams(), 1);
    assert_eq!(s.errors.len(), 1, "{:?}", s.errors);
    assert!(
        s.errors[0].starts_with("/sdcard/DCIM/a.jpg -> "),
        "{:?}",
        s.errors
    );
    let saved = |name: &str| fs::read_to_string(s.root.join(format!("files/DCIM/{name}"))).ok();
    assert_eq!(saved("a.jpg"), None);
    for name in ["b", "c", "d"] {
        assert_eq!(saved(&format!("{name}.jpg")), Some(format!("photo {name}")));
    }
    assert!(verify(&s.root, &quiet).unwrap().starts_with("All "));
}

#[test]
fn files_with_names_in_any_script_back_up_and_come_back_byte_for_byte() {
    let names = [
        "/sdcard/DCIM/Café crème.jpg",
        "/sdcard/DCIM/日本の写真.jpg",
        "/sdcard/DCIM/Фото 🎉.jpg",
        "/sdcard/Documents/ελληνικά/σημειώσεις.txt",
    ];
    let phone = FakePhone::new();
    for (i, name) in names.iter().enumerate() {
        phone.put(name, format!("file {i}"));
    }
    let dest = folder();

    let root = back_up(&phone, dest.path());
    let new = FakePhone::new();
    let (said, failed) =
        phone_backup::restore::restore_files(&new, &root, None, None, false, &quiet).unwrap();

    assert_eq!(failed, 0, "{said}");
    assert!(verify(&root, &quiet).unwrap().starts_with("All "));
    for (i, name) in names.iter().enumerate() {
        assert_eq!(
            new.file(name).as_deref(),
            Some(format!("file {i}").as_bytes()),
            "{name}"
        );
    }
}

#[test]
fn two_files_whose_names_differ_only_in_case_are_both_kept_and_one_goes_back_with_the_other_named()
{
    let phone = FakePhone::new();
    phone.put("/sdcard/DCIM/IMG.jpg", "upper");
    phone.put("/sdcard/DCIM/img.jpg", "lower");
    let dest = folder();

    let root = back_up(&phone, dest.path());
    let new = FakePhone::new();
    let (said, failed) =
        phone_backup::restore::restore_files(&new, &root, None, None, false, &quiet).unwrap();

    // Both are in the backup, one under another name; the phone's storage, which does not
    // tell capitals apart, gets one and the other is named.
    assert!(verify(&root, &quiet).unwrap().starts_with("All 2 "));
    assert_eq!(fs::read_dir(root.join("files/DCIM")).unwrap().count(), 2);
    assert_eq!(failed, 1, "{said}");
    assert!(
        said.contains("the same name apart from capital letters, and the phone cannot keep both, for example /sdcard/DCIM/img.jpg"),
        "{said}"
    );
    assert_eq!(
        new.file("/sdcard/DCIM/IMG.jpg").as_deref(),
        Some(&b"upper"[..])
    );
}

/// A phone folder renamed only in capitals, with a new file in it: on a drive that ignores case
/// (FAT and exFAT, also on Linux) the new file lands in the old folder, and no later run says a
/// file is gone from the phone while the phone still has it.
#[test]
fn a_folder_renamed_only_in_capitals_leaves_nothing_gone_from_the_phone() {
    let phone = FakePhone::new();
    phone.put("/sdcard/DCIM/Camera/a.jpg", "first");
    let dest = folder();
    let root = back_up(&phone, dest.path());
    phone.remove("/sdcard/DCIM/Camera/a.jpg");
    phone.put("/sdcard/DCIM/camera/a.jpg", "first");
    phone.put("/sdcard/DCIM/camera/b.jpg", "second");

    back_up(&phone, dest.path());
    back_up(&phone, dest.path());

    for run in runs(&root) {
        assert!(run.gone.is_empty(), "{}: {:?}", run.name, run.gone);
    }
    let said = verify(&root, &quiet).unwrap();
    assert!(said.starts_with("All "), "{said}");
}

#[test]
fn a_folder_renamed_only_in_capitals_verifies_and_restores_after_one_backup() {
    let phone = FakePhone::new();
    phone.put("/sdcard/DCIM/Camera/a.jpg", "first");
    let dest = folder();
    let root = back_up(&phone, dest.path());
    phone.remove("/sdcard/DCIM/Camera/a.jpg");
    phone.put("/sdcard/DCIM/camera/a.jpg", "first");
    phone.put("/sdcard/DCIM/camera/b.jpg", "second");
    phone.put("/sdcard/DCIM/camera/c:d.jpg", "colon");

    back_up(&phone, dest.path());

    let verified = verify(&root, &quiet);
    let new = FakePhone::new();
    let (said, failed) =
        phone_backup::restore::restore_files(&new, &root, None, None, false, &quiet).unwrap();
    assert!(
        verified.as_deref().is_ok_and(|s| s.starts_with("All ")),
        "{verified:?}"
    );
    assert_eq!(failed, 0, "{said}");
    for (path, body) in [
        ("/sdcard/DCIM/camera/a.jpg", "first"),
        ("/sdcard/DCIM/camera/b.jpg", "second"),
        ("/sdcard/DCIM/camera/c:d.jpg", "colon"),
    ] {
        assert_eq!(new.file(path).as_deref(), Some(body.as_bytes()), "{path}");
    }

    phone.put_at("/sdcard/DCIM/camera/b.jpg", "second, longer", TIME + 60);
    phone.put_at("/sdcard/DCIM/camera/c:d.jpg", "colon, longer", TIME + 60);
    back_up(&phone, dest.path());
    let verified = verify(&root, &quiet);
    let newer = FakePhone::new();
    let (said, failed) =
        phone_backup::restore::restore_files(&newer, &root, None, None, false, &quiet).unwrap();
    assert!(
        verified.as_deref().is_ok_and(|s| s.starts_with("All ")),
        "{verified:?}"
    );
    assert_eq!(failed, 0, "{said}");
    for (path, body) in [
        ("/sdcard/DCIM/camera/a.jpg", "first"),
        ("/sdcard/DCIM/camera/b.jpg", "second, longer"),
        ("/sdcard/DCIM/camera/c:d.jpg", "colon, longer"),
    ] {
        assert_eq!(newer.file(path).as_deref(), Some(body.as_bytes()), "{path}");
    }
}

#[test]
fn a_new_file_in_an_empty_folder_of_other_capitals_verifies_and_restores() {
    let phone = FakePhone::new();
    phone.put("/sdcard/Documents/keep.txt", "keep");
    let dest = folder();
    let root = back_up(&phone, dest.path());
    fs::create_dir_all(root.join("files/DCIM/Camera")).unwrap();
    phone.put("/sdcard/DCIM/camera/b.jpg", "second");

    back_up(&phone, dest.path());

    let verified = verify(&root, &quiet);
    let new = FakePhone::new();
    let (said, failed) =
        phone_backup::restore::restore_files(&new, &root, None, None, false, &quiet).unwrap();
    assert!(
        verified.as_deref().is_ok_and(|s| s.starts_with("All ")),
        "{verified:?}"
    );
    assert_eq!(failed, 0, "{said}");
    assert_eq!(
        new.file("/sdcard/DCIM/camera/b.jpg").as_deref(),
        Some(&b"second"[..])
    );
    assert!(new.file("/sdcard/DCIM/Camera/b.jpg").is_none());

    phone.put_at("/sdcard/DCIM/camera/b.jpg", "second, longer", TIME + 60);
    phone.put("/sdcard/DCIM/camera/c:d.jpg", "colon");
    back_up(&phone, dest.path());
    let verified = verify(&root, &quiet);
    assert!(
        verified.as_deref().is_ok_and(|s| s.starts_with("All ")),
        "{verified:?}"
    );
    let newer = FakePhone::new();
    let (said, failed) =
        phone_backup::restore::restore_files(&newer, &root, None, None, false, &quiet).unwrap();
    assert_eq!(failed, 0, "{said}");
    assert_eq!(
        newer.file("/sdcard/DCIM/camera/b.jpg").as_deref(),
        Some(&b"second, longer"[..])
    );
    assert_eq!(
        newer.file("/sdcard/DCIM/camera/c:d.jpg").as_deref(),
        Some(&b"colon"[..])
    );
    assert!(newer.file("/sdcard/DCIM/Camera/c:d.jpg").is_none());
}

#[test]
fn wrong_capital_checksums_and_renames_from_2_1_2_become_the_real_names() {
    let phone = FakePhone::new();
    phone.put("/sdcard/DCIM/Camera/a.jpg", "photo");
    phone.put("/sdcard/DCIM/Camera/c:d.jpg", "colon");
    let dest = folder();
    let root = back_up(&phone, dest.path());
    if !ignores_case(&root) {
        return;
    }
    let a = root.join("files/DCIM/Camera/a.jpg");
    let c = root.join("files/DCIM/Camera/c_d.jpg");
    fs::write(
        root.join(CHECKSUMS),
        format!(
            "{}  files/DCIM/camera/a.jpg\n{}  files/DCIM/camera/c_d.jpg\n",
            sha256(&a).unwrap(),
            sha256(&c).unwrap()
        ),
    )
    .unwrap();
    fs::write(
        root.join("renamed.txt"),
        "files/DCIM/camera/c_d.jpg\t/sdcard/DCIM/Camera/c:d.jpg\n",
    )
    .unwrap();

    phone.put_at("/sdcard/DCIM/Camera/c:d.jpg", "colon edited", TIME + 60);
    back_up(&phone, dest.path());

    let verified = verify(&root, &quiet).unwrap();
    assert_eq!(
        verified,
        "All 2 files match. Nothing has changed since they were backed up. The 1 file kept from older versions match too."
    );
    let sums = load_sums(&root).unwrap();
    assert_eq!(
        sums.keys().map(|k| k.as_str()).collect::<Vec<_>>(),
        ["files/DCIM/Camera/a.jpg", "files/DCIM/Camera/c_d.jpg"]
    );
    let renamed = load_renamed(&root).unwrap();
    assert_eq!(renamed.len(), 1, "{renamed:?}");
    assert!(
        renamed.contains_key("files/DCIM/Camera/c_d.jpg"),
        "{renamed:?}"
    );

    let new = FakePhone::new();
    let (said, failed) =
        phone_backup::restore::restore_files(&new, &root, None, None, false, &quiet).unwrap();
    assert_eq!(failed, 0, "{said}");
    assert_eq!(
        new.file("/sdcard/DCIM/Camera/a.jpg").as_deref(),
        Some(&b"photo"[..])
    );
    assert_eq!(
        new.file("/sdcard/DCIM/Camera/c:d.jpg").as_deref(),
        Some(&b"colon edited"[..])
    );
}

#[test]
fn renaming_a_folder_back_to_its_original_capitals_reuses_the_saved_file() {
    let phone = FakePhone::new();
    phone.put("/sdcard/DCIM/Camera/a.jpg", "first");
    let dest = folder();
    let root = back_up(&phone, dest.path());

    phone.remove("/sdcard/DCIM/Camera/a.jpg");
    phone.put("/sdcard/DCIM/camera/a.jpg", "first");
    phone.put("/sdcard/DCIM/camera/b.jpg", "second");
    back_up(&phone, dest.path());

    phone.remove("/sdcard/DCIM/camera/a.jpg");
    phone.remove("/sdcard/DCIM/camera/b.jpg");
    phone.put("/sdcard/DCIM/Camera/a.jpg", "first");
    phone.put("/sdcard/DCIM/Camera/b.jpg", "second");
    back_up(&phone, dest.path());

    let entries: Vec<String> = fs::read_dir(root.join("files/DCIM/Camera"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(entries.len(), 2, "{entries:?}");
    let verified = verify(&root, &quiet).unwrap();
    assert!(verified.starts_with("All 2 "), "{verified}");
}

// File transfer (MTP) mode, with the MTP library's own pretend phone (`common::FakeMtp`).

#[test]
fn a_backup_in_file_transfer_mode_copies_every_file_and_checks_out() {
    let phone = FakeMtp::new(&["Internal shared storage"]);
    phone.put(0, &[("DCIM/a.jpg", "photo"), ("Documents/n.txt", "notes")]);
    let dest = folder();

    let s = mtp_backup(dest.path(), &files_only(), &quiet).unwrap();

    assert!(s.errors.is_empty(), "{:?}", s.errors);
    assert_eq!((s.files, s.copied), (2, 2));
    assert_eq!(text(&s.root, "files/DCIM/a.jpg"), "photo");
    assert_eq!(text(&s.root, "files/Documents/n.txt"), "notes");
    let sums = load_sums(&s.root).unwrap();
    assert!(sums.contains_key("files/DCIM/a.jpg"), "{sums:?}");
    assert!(sums.contains_key("files/Documents/n.txt"), "{sums:?}");
    assert!(verify(&s.root, &quiet).unwrap().starts_with("All "));
    // The phone now holds the backup's ID, and the backup knows it.
    assert!(phone.storage(0).join(ON_PHONE).is_file());
    assert!(s.root.join(PHONE_TAG).is_file());

    // Nothing changed on the phone, so the next run copies nothing.
    let again = mtp_backup(dest.path(), &files_only(), &quiet).unwrap();
    assert_eq!((again.root, again.files, again.copied), (s.root, 2, 0));
}

#[test]
fn a_file_transfer_backup_of_single_files_copies_only_them() {
    for (files, kinds) in [(true, [false; 5]), (false, [true; 5]), (false, [false; 5])] {
        let phone = FakeMtp::new(&["Internal shared storage"]);
        phone.put(
            0,
            &[
                ("DCIM/a.jpg", "photo"),
                ("Documents/b.txt", "notes"),
                ("DCIM/c.jpg", "other"),
            ],
        );
        let dest = folder();
        let pick = Pick {
            files,
            apps: false,
            data: false,
            kinds,
            only: Arc::new(["DCIM/c.jpg".into()].into()),
            ..Pick::default()
        };

        let s = mtp_backup(dest.path(), &pick, &quiet).unwrap();

        assert_eq!(
            (s.copied, s.files),
            (1, 1),
            "files {files}, kinds {kinds:?}: {:?}",
            s.errors
        );
        assert_eq!(text(&s.root, "files/DCIM/c.jpg"), "other");
        assert!(!s.root.join("files/DCIM/a.jpg").exists());
        assert!(!s.root.join("files/Documents/b.txt").exists());
        assert!(s.pick.files);
    }
}

#[test]
fn a_file_transfer_backup_with_no_files_chosen_saves_no_files() {
    for pick in [
        Pick {
            files: true,
            apps: false,
            data: false,
            kinds: [false; 5],
            ..Pick::default()
        },
        Pick {
            files: false,
            apps: false,
            data: false,
            ..Pick::default()
        },
    ] {
        let phone = FakeMtp::new(&["Internal shared storage"]);
        phone.put(0, &[("DCIM/a.jpg", "photo")]);
        let dest = folder();

        let s = mtp_backup(dest.path(), &pick, &quiet).unwrap();

        assert_eq!((s.copied, s.files), (0, 0), "{:?}", s.errors);
        assert!(!s.pick.files, "{:?}", s.pick);
        assert!(s.errors.is_empty(), "{:?}", s.errors);
        assert!(!s.root.join("files").exists());
    }
}

#[test]
fn stop_in_file_transfer_mode_keeps_the_checksums_of_files_it_did_not_copy() {
    let phone = FakeMtp::new(&["Internal shared storage"]);
    phone.put(
        0,
        &[
            ("Docs/a.txt", "one"),
            ("Docs/b.txt", "two"),
            ("Music/c.mp3", "song"),
        ],
    );
    let dest = folder();
    let root = mtp_backup(dest.path(), &files_only(), &quiet).unwrap().root;
    let before = load_sums(&root).unwrap();
    assert_eq!(before.len(), 3, "{before:?}");
    // Both files of Docs change, so their sums leave the checksum file before their downloads.
    phone.put(
        0,
        &[("Docs/a.txt", "one, longer"), ("Docs/b.txt", "two, longer")],
    );
    let cancel = Cancel::new();
    let job = cancel.enter();

    // Stop is pressed as Docs is listed, so the walk stops before its first download.
    let ended = mtp_backup(dest.path(), &files_only(), &|m| {
        if matches!(&m, Msg::Progress { now, .. } if now == "files/Docs") {
            cancel.stop();
        }
    });

    drop(job);
    assert_eq!(ended.err(), Some(JobError::Stopped.to_string()));
    assert_eq!(load_sums(&root).unwrap(), before);
    assert_eq!(text(&root, "files/Docs/a.txt"), "one");
    assert!(verify(&root, &quiet).unwrap().starts_with("All "));
}

#[test]
fn two_sd_cards_with_one_name_each_keep_their_own_files_in_file_transfer_mode() {
    let phone = FakeMtp::new(&["Internal shared storage", "SD card", "SD card"]);
    phone.put(0, &[("DCIM/own.jpg", "phone")]);
    phone.put(1, &[("DCIM/x.jpg", "first card")]);
    phone.put(2, &[("DCIM/x.jpg", "second card")]);
    let dest = folder();

    let s = mtp_backup(dest.path(), &files_only(), &quiet).unwrap();

    assert!(s.errors.is_empty(), "{:?}", s.errors);
    assert_eq!((s.files, s.copied), (3, 3));
    assert_eq!(text(&s.root, "files/DCIM/own.jpg"), "phone");
    let mut cards: Vec<String> = fs::read_dir(&s.root)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("storage_"))
        .collect();
    cards.sort();
    assert_eq!(cards.len(), 2, "{cards:?}");
    let held: Vec<String> = cards
        .iter()
        .map(|card| text(&s.root, &format!("{card}/DCIM/x.jpg")))
        .collect();
    assert_eq!(held, ["first card", "second card"], "{cards:?}");
    assert!(verify(&s.root, &quiet).unwrap().starts_with("All "));

    // Each card keeps its folder from run to run, so nothing is copied again.
    let again = mtp_backup(dest.path(), &files_only(), &quiet).unwrap();
    assert_eq!((again.files, again.copied), (3, 0), "{:?}", again.errors);
}

#[test]
fn a_locked_phone_in_file_transfer_mode_is_asked_to_be_unlocked_not_backed_up_empty() {
    let phone = FakeMtp::new(&["Internal shared storage"]);
    phone.put(0, &[("DCIM/a.jpg", "photo")]);
    let dest = folder();
    // A locked phone opens but lists no storage.
    mtp_shows_no_storage(true);

    let ended = mtp_backup(dest.path(), &files_only(), &quiet);

    mtp_shows_no_storage(false);
    let said = ended
        .err()
        .expect("a locked phone is never a backup of 0 files");
    assert!(said.contains("Unlock the phone"), "{said}");
    // Nothing was chosen or written for it.
    assert_eq!(fs::read_dir(dest.path()).unwrap().count(), 0);
    assert!(!phone.storage(0).join(ON_PHONE).exists());
}

#[test]
fn a_file_the_phone_lists_twice_keeps_both_names_and_the_next_backup_finds_its_copy() {
    let phone = FakePhone::new();
    phone.put("/sdcard/Docs/C:.txt", "cee");
    phone.put("/sdcard/Docs/keep.txt", "keep");
    phone.list_twice("/sdcard/Docs/C:.txt");
    let dest = folder();

    let s = adb_backup(&phone, "Pixel", dest.path(), files_only(), &quiet).unwrap();

    assert!(s.errors.is_empty(), "{:?}", s.errors);
    let names = load_renamed(&s.root).unwrap();
    assert_eq!(names["files/Docs/C_.txt"].as_str(), "/sdcard/Docs/C:.txt");
    assert_eq!(
        names["files/Docs/C_ (2).txt"].as_str(),
        "/sdcard/Docs/C:.txt"
    );
    phone.list_once("/sdcard/Docs/C:.txt");
    let again = adb_backup(&phone, "Pixel", dest.path(), files_only(), &quiet).unwrap();

    assert!(again.errors.is_empty(), "{:?}", again.errors);
    assert_eq!(again.copied, 0, "{:?}", again.errors);
    let left: Vec<String> = fs::read_dir(s.root.join("files/Docs"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(left.len(), 3, "{left:?}");
    assert_eq!(load_renamed(&s.root).unwrap(), names);
    assert_eq!(text(&s.root, "files/Docs/keep.txt"), "keep");
    assert_eq!(text(&s.root, "files/Docs/C_.txt"), "cee");
    assert_eq!(text(&s.root, "files/Docs/C_ (2).txt"), "cee");
}

/// Runs `job` under `cancel`, paused before it starts, and while it waits swaps in another
/// phone, then resumes it.
fn run_paused(
    cancel: &Cancel,
    phone: &FakePhone,
    job: impl FnOnce() -> Result<Summary, String> + Send,
) -> Result<Summary, String> {
    cancel.pause(true);
    while_paused(
        cancel,
        |_| {
            let other = FakePhone::new();
            other.set_android_id("a1b2c3d4e5f60002");
            other.put("/sdcard/DCIM/new.jpg", "new photo");
            phone.swap_with(&other);
        },
        job,
    )
}

#[test]
fn another_phone_at_resume_ends_a_paused_backup_without_copying_from_it() {
    let phone = FakePhone::new();
    phone.put("/sdcard/DCIM/old.jpg", "old photo");
    let dest = folder();
    let cancel = Cancel::new();

    let ended = run_paused(&cancel, &phone, || {
        adb_backup(&phone, "Pixel", dest.path(), files_only(), &quiet)
    });

    assert_eq!(
        ended.map(|_| ()).unwrap_err(),
        JobError::AnotherPhone.to_string()
    );
    assert_eq!(phone.pulls(), 0);
    let root = dest.path().join("Pixel_FAKE0001");
    assert!(!root.join("files/DCIM/new.jpg").exists());
    assert!(!root.join("files/DCIM/old.jpg").exists());
    assert_eq!(
        phone.file("/sdcard/DCIM/new.jpg").as_deref(),
        Some(&b"new photo"[..])
    );
}

#[test]
fn a_backup_with_no_android_id_is_set_apart_by_the_phones_own_serial() {
    let phone = FakePhone::new();
    phone.set_android_id("");
    phone.put("/sdcard/DCIM/old.jpg", "old photo");
    let dest = folder();
    let cancel = Cancel::new();
    cancel.pause(true);

    let ended = while_paused(
        &cancel,
        |_| {
            let other = FakePhone::new();
            other.set_id("FAKE0002");
            other.put("/sdcard/DCIM/new.jpg", "new photo");
            phone.swap_with(&other);
        },
        || adb_backup(&phone, "Pixel", dest.path(), files_only(), &quiet),
    );

    assert_eq!(
        ended.map(|_| ()).unwrap_err(),
        JobError::AnotherPhone.to_string()
    );
    assert_eq!(phone.pulls(), 0);
    assert!(
        !dest
            .path()
            .join("Pixel_FAKE0001/files/DCIM/new.jpg")
            .exists()
    );
}

#[test]
fn another_id_file_at_resume_ends_a_paused_backup() {
    let phone = FakePhone::new();
    phone.set_id_file("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
    phone.put("/sdcard/DCIM/old.jpg", "old photo");
    let dest = folder();
    let cancel = Cancel::new();
    cancel.pause(true);

    let ended = while_paused(
        &cancel,
        |_| {
            let other = FakePhone::new();
            other.set_id_file("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb");
            other.put("/sdcard/DCIM/new.jpg", "new photo");
            phone.swap_with(&other);
        },
        || adb_backup(&phone, "Pixel", dest.path(), files_only(), &quiet),
    );

    assert_eq!(
        ended.map(|_| ()).unwrap_err(),
        JobError::AnotherPhone.to_string()
    );
    assert_eq!(phone.pulls(), 0);
}

#[test]
fn a_phone_without_the_id_file_at_resume_counts_as_another_phone() {
    let phone = FakePhone::named("adb-a", SHARED_SERIAL);
    phone.set_android_id("");
    phone.set_id_file("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
    phone.put("/sdcard/DCIM/old.jpg", "old photo");
    let dest = folder();
    let cancel = Cancel::new();
    cancel.pause(true);

    let ended = while_paused(
        &cancel,
        |_| {
            let other = FakePhone::named("adb-a", SHARED_SERIAL);
            other.set_android_id("");
            other.put("/sdcard/DCIM/new.jpg", "new photo");
            phone.swap_with(&other);
        },
        || adb_backup(&phone, "Pixel", dest.path(), files_only(), &quiet),
    );

    assert_eq!(
        ended.map(|_| ()).unwrap_err(),
        JobError::AnotherPhone.to_string()
    );
    assert_eq!(phone.pulls(), 0);
}

#[test]
fn a_paused_backup_goes_on_when_the_same_phone_is_plugged_back_in() {
    let phone = FakePhone::new();
    phone.put("/sdcard/DCIM/old.jpg", "old photo");
    let dest = folder();
    let cancel = Cancel::new();
    cancel.pause(true);

    let done = while_paused(
        &cancel,
        |_| {
            phone.unplug();
            phone.plug_in();
        },
        || adb_backup(&phone, "Pixel", dest.path(), files_only(), &quiet),
    );

    let s = done.unwrap();
    assert_eq!(s.copied, 1);
    assert_eq!(text(&s.root, "files/DCIM/old.jpg"), "old photo");
}

#[test]
fn another_phone_at_resume_during_the_copy_ahead_is_not_copied_from() {
    let phone = FakePhone::new();
    phone.put_folder("/sdcard/DCIM", "a.jpg", "old a", TIME);
    phone.put_folder("/sdcard/Docs", "b.txt", "old b", TIME);
    let dest = folder();
    let cancel = Cancel::new();
    let report = |m: Msg| {
        if matches!(&m, Msg::Progress { now, .. } if now.ends_with("Docs")) {
            cancel.pause(true);
        }
    };

    let ended = while_paused(
        &cancel,
        |_| {
            let other = FakePhone::new();
            other.set_android_id("a1b2c3d4e5f60002");
            other.put_folder("/sdcard/DCIM", "a.jpg", "new a", TIME);
            other.put_folder("/sdcard/Docs", "b.txt", "new b", TIME);
            phone.swap_with(&other);
        },
        || adb_backup(&phone, "Pixel", dest.path(), files_only(), &report),
    );

    assert_eq!(
        ended.map(|_| ()).unwrap_err(),
        JobError::AnotherPhone.to_string()
    );
    let root = dest.path().join("Pixel_FAKE0001");
    assert_eq!(text(&root, "files/DCIM/a.jpg"), "old a");
    assert!(!root.join("files/Docs/b.txt").exists());
}

#[test]
fn stop_during_a_pause_ends_a_backup_without_copying() {
    let phone = FakePhone::new();
    phone.put("/sdcard/DCIM/old.jpg", "old photo");
    let dest = folder();
    let cancel = Cancel::new();
    cancel.pause(true);

    let ended = while_paused(
        &cancel,
        |_| cancel.stop(),
        || adb_backup(&phone, "Pixel", dest.path(), files_only(), &quiet),
    );

    assert_eq!(
        ended.map(|_| ()).unwrap_err(),
        JobError::Stopped.to_string()
    );
    assert_eq!(phone.pulls(), 0);
}

/// Asserts `s` saved the phone's `photo.pbenc` as `photo.pbenc_` with its mapping, and returns
/// the backup folder.
fn check_renamed_photo(s: &Summary, contents: &str) -> PathBuf {
    assert!(s.errors.is_empty(), "{:?}", s.errors);
    let root = s.root.clone();
    assert_eq!(text(&root, "files/Docs/photo.pbenc_"), contents);
    assert_eq!(
        load_renamed(&root).unwrap()["files/Docs/photo.pbenc_"],
        "/sdcard/Docs/photo.pbenc"
    );
    root
}

/// Asserts only the one escaped file was saved under `files/Docs`.
fn assert_one_renamed_photo(root: &Path) {
    assert_eq!(
        fs::read_dir(root.join("files/Docs")).unwrap().count(),
        1,
        "no extra copies"
    );
}

#[test]
fn a_renamed_file_keeps_its_name_through_three_backups_in_both_modes() {
    let texts = ["one", "two!", "three!!"];
    let phone = FakePhone::new();
    phone.put("/sdcard/Docs/photo.pbenc", texts[0]);
    let dest = folder();
    let mut root = PathBuf::new();
    for (n, contents) in texts.into_iter().enumerate() {
        if n > 0 {
            phone.put_at("/sdcard/Docs/photo.pbenc", contents, TIME + 60 * n as i64);
        }
        let s = adb_backup(&phone, "Pixel", dest.path(), files_only(), &quiet).unwrap();
        root = check_renamed_photo(&s, contents);
    }
    assert_one_renamed_photo(&root);

    let phone = FakeMtp::new(&["Internal shared storage"]);
    phone.put(0, &[("Docs/photo.pbenc", texts[0])]);
    let dest = folder();
    let mut root = PathBuf::new();
    for (n, contents) in texts.into_iter().enumerate() {
        if n > 0 {
            phone.put(0, &[("Docs/photo.pbenc", contents)]);
        }
        let s = mtp_backup(dest.path(), &files_only(), &quiet).unwrap();
        root = check_renamed_photo(&s, contents);
    }
    assert_one_renamed_photo(&root);
}

/// What each kind of personal data came to, as a backup of `phone` tells it, and how it ended.
fn settled(phone: &FakePhone, pick: Pick) -> (Vec<Settled>, Result<Summary, String>) {
    let dest = folder();
    let told = std::cell::RefCell::new(Vec::new());
    let ended = adb_backup(phone, "Pixel", dest.path(), pick, &|m| {
        if let Msg::Settled(s) = m {
            told.borrow_mut().push(s);
        }
    });
    (told.into_inner(), ended)
}

#[test]
fn a_backup_stopped_among_its_files_has_told_what_it_saved_before_them() {
    let phone = phone_with_personal_data();
    phone.put("/sdcard/DCIM/a.jpg", "photo");
    phone.stop_after_pulls(0);

    let (told, ended) = settled(&phone, all_but_apps());

    assert!(ended.is_err());
    let kinds: Vec<usize> = told.iter().map(|s| s.kind).collect();
    assert_eq!(kinds, [0, 1, 2, 3], "Messages are told once");
    assert!(told.iter().all(|s| s.kept == Kept::Saved), "{told:?}");
}

#[test]
fn personal_data_the_phone_refused_is_never_told_as_saved() {
    let (told, ended) = settled(&FakePhone::new(), personal_only());

    assert!(ended.is_ok());
    assert!(!told.is_empty());
    assert!(told.iter().all(|s| s.kept == Kept::Refused), "{told:?}");
}
