//! Taking the backups and settings made by the five old releases through every feature of
//! today's code. Every test copies the sample it uses into a temporary folder first, so the
//! files under `data/old-releases` are never changed.

use crate::common::{
    FakeMtp, FakePhone, ID_FILE, TIME, back_up, files_only, folder, personal_only,
};
use phone_backup::auto::look;
use phone_backup::backup::{PHONE_TAG, Pick, adb_backup, mtp_backup, update_sums, verify};
use phone_backup::disk::walk;
use phone_backup::drill::drill;
use phone_backup::estimate::{held_apps, held_files};
use phone_backup::export::{book_as_of, export};
use phone_backup::job::Msg;
#[cfg(target_os = "linux")]
use phone_backup::library::delete_backup;
use phone_backup::library::{
    archive_has_password, file_as_of, merge_backups, open_archive, prune, rename_backup, runs,
    save_archive, saved_backups, verify_history,
};
use phone_backup::password::{
    LOCK, LOCK_COPY, Scope, change_password, forget, has_password, lock_of, make_recovery, protect,
    set_password, set_scope, unlock, unlock_with_recovery, unprotect,
};
use phone_backup::restore::{backup_files, restore_version, transfer_check, transfer_now};
use phone_backup::store::{plain_path, read_file, stored};
use phone_backup::tools::{
    chosen_on_phone, delete_copies, delete_from_phone, duplicates, heic_to_jpg, match_on_phone,
    merge_contacts, unmerge_contacts,
};
use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, UNIX_EPOCH};
use tempfile::TempDir;

fn quiet(_: Msg) {}

fn say(_: String) {}

const RELEASES: [&str; 5] = ["v2.0.0", "v2.0.1", "v2.1.0", "v2.1.1", "v2.1.2"];
const MTP_RELEASES: [&str; 2] = ["v2.1.1", "v2.1.2"];
const OLD_UNSIGNED_RELEASES: [&str; 3] = ["v2.0.0", "v2.0.1", "v2.1.0"];
const FILE_TRANSFER_SAMPLES: [(&str, &str); 5] = [
    ("v2.0.0", "file-transfer-by-hand"),
    ("v2.0.1", "file-transfer-by-hand"),
    ("v2.1.0", "file-transfer-by-hand"),
    ("v2.1.1", "file-transfer"),
    ("v2.1.2", "file-transfer"),
];
const TWO_COLORS: &[u8] = include_bytes!("data/two-colors.heic");

fn data_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/it/data/old-releases")
}

fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), &target)
                .unwrap_or_else(|e| panic!("copy {}: {e}", entry.path().display()));
        }
    }
}

fn only_dir(parent: &Path) -> PathBuf {
    let mut dirs: Vec<PathBuf> = fs::read_dir(parent)
        .unwrap()
        .flatten()
        .filter(|entry| entry.file_type().unwrap().is_dir())
        .map(|entry| entry.path())
        .collect();
    assert_eq!(dirs.len(), 1, "one backup folder in {}", parent.display());
    dirs.pop().unwrap()
}

/// A copy of `release/sample` in a temporary folder: the directory holding the backup folder,
/// and the backup folder itself.
fn copy_sample(release: &str, sample: &str) -> (TempDir, PathBuf, PathBuf) {
    let dir = folder();
    let parent = dir.path().join(sample);
    copy_tree(&data_dir().join(release).join(sample), &parent);
    let root = only_dir(&parent);
    (dir, parent, root)
}

fn copy_file(from: &Path, dir: &Path) -> PathBuf {
    let to = dir.join(from.file_name().unwrap());
    fs::copy(from, &to).unwrap_or_else(|e| panic!("copy {}: {e}", from.display()));
    to
}

fn unique_secs(path: &Path) -> i64 {
    let meta = fs::metadata(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    match meta.modified().unwrap().duration_since(UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_secs()).unwrap(),
        Err(e) => -i64::try_from(e.duration().as_secs()).unwrap(),
    }
}

fn stored_mtime(root: &Path, rel: &str) -> Option<i64> {
    stored(&root.join(rel)).map(|p| unique_secs(&p))
}

fn set_mtime(path: &Path, secs: i64) {
    let at = if secs >= 0 {
        UNIX_EPOCH + Duration::from_secs(secs as u64)
    } else {
        UNIX_EPOCH - Duration::from_secs(secs.unsigned_abs())
    };
    fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(at)
        .unwrap();
}

fn sample_phone_tag(root: &Path) -> Option<String> {
    fs::read_to_string(root.join(PHONE_TAG))
        .ok()
        .and_then(|text| text.lines().next().map(str::trim).map(str::to_string))
        .filter(|t| t.len() == 32 && t.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn set_phone_tag(phone: &FakePhone, root: &Path) {
    if let Some(tag) = sample_phone_tag(root) {
        phone.put(ID_FILE, format!("{tag}\n"));
    }
}

/// The personal data the maker's phone held, and the text added after a password was set.
fn maker_personal(extra_text: bool) -> FakePhone {
    let phone = FakePhone::with_helper();
    phone.add_contact("Ann Lee", &[("phone_v2", "+1 555 0100")]);
    phone.add_contact("Ann Lee", &[("phone_v2", "+1 555 0100")]);
    phone.add_contact("Bob Ray", &[("email_v2", "bob@example.com")]);
    phone.add_call("+15550100", TIME, 60, 1);
    phone.add_event("Meeting", TIME, TIME + 3600, "");
    phone.add_text("+15550100", TIME, 1, "Hello there");
    phone.add_picture_message("+15550100", TIME, "A tiny picture", "tiny.jpg", b"tinyjpg");
    if extra_text {
        phone.add_text("+15550100", TIME + 120, 1, "After the password");
    }
    phone
}

fn extra_text(sample: &str) -> bool {
    matches!(sample, "password-all" | "password-data")
}

/// A phone like the one that made the sample: its files in the backup with the times the
/// backup holds for them, its apps, and its personal data.
fn maker_phone(root: &Path, sample: &str) -> FakePhone {
    let phone = maker_personal(extra_text(sample));
    phone.add_app("com.example.tiny", &[("base.apk", "tiny apk")]);
    if let Some(at) = stored_mtime(root, "apps/com.example.tiny/base.apk") {
        phone.put_at("/data/app/com.example.tiny/base.apk", "tiny apk", at);
    }
    let entries: &[(&str, &str, &[u8])] = &[
        (
            "/sdcard/DCIM/photo.jpg",
            "files/DCIM/photo.jpg",
            b"photo one edited",
        ),
        ("/sdcard/DCIM/tiny.heic", "files/DCIM/tiny.heic", TWO_COLORS),
        (
            "/sdcard/DCIM/Case.jpg",
            "files/DCIM/Case.jpg",
            b"upper case photo",
        ),
        (
            "/sdcard/DCIM/case.jpg",
            "files/DCIM/case (2).jpg",
            b"lower case photo",
        ),
        (
            "/sdcard/Documents/note.txt",
            "files/Documents/note.txt",
            b"a note",
        ),
        (
            "/sdcard/Documents/a:b.txt",
            "files/Documents/a_b.txt",
            b"colon name",
        ),
        (
            "/sdcard/Documents/same-two.bin",
            "files/Documents/same-two.bin",
            b"duplicate bytes",
        ),
        (
            "/sdcard/Documents/added.txt",
            "files/Documents/added.txt",
            b"added in run two",
        ),
        (
            "/sdcard/Download/data.bin",
            "files/Download/data.bin",
            b"download data",
        ),
        (
            "/sdcard/Download/same-one.bin",
            "files/Download/same-one.bin",
            b"duplicate bytes",
        ),
        (
            "/storage/1234-ABCD/Pictures/card.jpg",
            "sdcard_1234-ABCD/Pictures/card.jpg",
            b"card photo",
        ),
    ];
    for &(phone_path, local, bytes) in entries {
        let at = stored_mtime(root, local).unwrap_or(TIME + 120);
        phone.put_at(phone_path, bytes, at);
    }
    if extra_text(sample) {
        let at = stored_mtime(root, "files/Documents/after-password.txt").unwrap_or(TIME);
        phone.put_at(
            "/sdcard/Documents/after-password.txt",
            "copied after password",
            at,
        );
    }
    phone
}

fn change_note_on_phone(phone: &FakePhone, root: &Path) {
    let old = stored_mtime(root, "files/Documents/note.txt").unwrap_or(TIME);
    phone.put_at(
        "/sdcard/Documents/note.txt",
        "note, edited again",
        old + 300,
    );
}

/// Every file a backup holds, by its name without `.pbenc`, opened while its password (if any)
/// is held in this session.
fn user_files(root: &Path) -> Vec<(String, Vec<u8>)> {
    fn visit(root: &Path, dir: &Path, out: &mut Vec<(String, Vec<u8>)>) {
        let mut entries: Vec<_> = fs::read_dir(dir).unwrap().map(|e| e.unwrap()).collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let path = entry.path();
            if entry.file_type().unwrap().is_dir() {
                visit(root, &path, out);
            } else if entry.file_type().unwrap().is_file() {
                let plain = plain_path(&path);
                let rel = plain
                    .strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                let bytes = read_file(&path)
                    .unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
                    .to_vec();
                out.push((rel, bytes));
            }
        }
    }
    let mut out = Vec::new();
    let mut top: Vec<_> = fs::read_dir(root).unwrap().map(|e| e.unwrap()).collect();
    top.sort_by_key(|e| e.file_name());
    for entry in top {
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = entry.path();
        if entry.file_type().unwrap().is_dir() {
            if name != "history" {
                visit(root, &path, &mut out);
            }
        } else if !matches!(
            name.as_str(),
            "report.txt"
                | "checksums.sha256"
                | "renamed.txt"
                | "phone-id.txt"
                | "phone-tag.txt"
                | "encryption.json"
                | "encryption.json.bak"
                | "checksums.sig"
                | "card-names.txt"
                | "restore-report.txt"
                | "errors.log"
                | "checksums.sha256.damaged"
        ) {
            let plain = plain_path(&path);
            let rel = plain
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            out.push((rel, read_file(&path).unwrap().to_vec()));
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// The files the maker's phone left in the plain sample, with their bytes.
fn plain_backup_files() -> Vec<(String, Vec<u8>)> {
    let files: Vec<(&str, Vec<u8>)> = vec![
        ("apps/com.example.tiny/base.apk", b"tiny apk".to_vec()),
        ("apps/com.example.tiny/pieces.txt", b"base.apk\t8\n".to_vec()),
        (
            "data/calendar.json",
            b"[\n{\"allDay\":\"0\",\"calendar_displayName\":\"Personal\",\"dtend\":\"1700003600\",\"dtstart\":\"1700000000\",\"title\":\"Meeting\"}\n]\n".to_vec(),
        ),
        (
            "data/calendar.txt",
            b"Row: 0 title=Meeting, dtstart=1700000000, dtend=1700003600, allDay=0, eventLocation=NULL, description=NULL, rrule=NULL\n".to_vec(),
        ),
        (
            "data/call_log.json",
            b"[\n{\"date\":\"1700000000\",\"duration\":\"60\",\"number\":\"+15550100\",\"type\":\"1\"}\n]\n".to_vec(),
        ),
        (
            "data/call_log.txt",
            b"Row: 0 number=+15550100, name=NULL, date=1700000000, duration=60, type=1\n".to_vec(),
        ),
        (
            "data/contacts.json",
            b"[\n{\"contact_id\":\"1\",\"data1\":\"Ann Lee\",\"display_name\":\"Ann Lee\",\"mimetype\":\"vnd.android.cursor.item/name\",\"raw_contact_id\":\"1\"},\n{\"contact_id\":\"1\",\"data1\":\"+1 555 0100\",\"display_name\":\"Ann Lee\",\"mimetype\":\"vnd.android.cursor.item/phone_v2\",\"raw_contact_id\":\"1\"},\n{\"contact_id\":\"2\",\"data1\":\"Ann Lee\",\"display_name\":\"Ann Lee\",\"mimetype\":\"vnd.android.cursor.item/name\",\"raw_contact_id\":\"2\"},\n{\"contact_id\":\"2\",\"data1\":\"+1 555 0100\",\"display_name\":\"Ann Lee\",\"mimetype\":\"vnd.android.cursor.item/phone_v2\",\"raw_contact_id\":\"2\"},\n{\"contact_id\":\"3\",\"data1\":\"Bob Ray\",\"display_name\":\"Bob Ray\",\"mimetype\":\"vnd.android.cursor.item/name\",\"raw_contact_id\":\"3\"},\n{\"contact_id\":\"3\",\"data1\":\"bob@example.com\",\"display_name\":\"Bob Ray\",\"mimetype\":\"vnd.android.cursor.item/email_v2\",\"raw_contact_id\":\"3\"}\n]\n".to_vec(),
        ),
        (
            "data/contacts.txt",
            b"Row: 0 contact_id=1, mimetype=vnd.android.cursor.item/name, display_name=Ann Lee, data1=Ann Lee\nRow: 1 contact_id=1, mimetype=vnd.android.cursor.item/phone_v2, display_name=Ann Lee, data1=+1 555 0100\nRow: 2 contact_id=2, mimetype=vnd.android.cursor.item/name, display_name=Ann Lee, data1=Ann Lee\nRow: 3 contact_id=2, mimetype=vnd.android.cursor.item/phone_v2, display_name=Ann Lee, data1=+1 555 0100\nRow: 4 contact_id=3, mimetype=vnd.android.cursor.item/name, display_name=Bob Ray, data1=Bob Ray\nRow: 5 contact_id=3, mimetype=vnd.android.cursor.item/email_v2, display_name=Bob Ray, data1=bob@example.com\n".to_vec(),
        ),
        (
            "data/contacts.vcf",
            b"BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Ann Lee\r\nN:;Ann Lee;;;\r\nTEL:+1 555 0100\r\nEND:VCARD\r\nBEGIN:VCARD\r\nVERSION:3.0\r\nFN:Ann Lee\r\nN:;Ann Lee;;;\r\nTEL:+1 555 0100\r\nEND:VCARD\r\nBEGIN:VCARD\r\nVERSION:3.0\r\nFN:Bob Ray\r\nN:;Bob Ray;;;\r\nEMAIL:bob@example.com\r\nEND:VCARD\r\n".to_vec(),
        ),
        (
            "data/mms.txt",
            b"Row: 0 _id=1, date=1700000000, msg_box=1, sub=NULL\n\nParts:\nRow: 0 _id=1, mid=1, ct=image/jpeg, cl=tiny.jpg, text=NULL\nRow: 1 _id=2, mid=1, ct=text/plain, cl=text_0.txt, text=A tiny picture\n\nAddresses:\nRow: 0 msg_id=1, address=+15550100, type=137\n".to_vec(),
        ),
        (
            "data/mms/1_tiny.jpg",
            b"tinyjpg".to_vec(),
        ),
        (
            "data/mms/parts.txt",
            b"1\t1\t1700000000\t7\t1_tiny.jpg\n".to_vec(),
        ),
        (
            "data/sms.json",
            b"[\n{\"address\":\"+15550100\",\"body\":\"Hello there\",\"date\":\"1700000000\",\"read\":\"1\",\"seen\":\"1\",\"type\":\"1\"}\n]\n".to_vec(),
        ),
        (
            "data/sms.txt",
            b"Row: 0 address=+15550100, date=1700000000, type=1, body=Hello there\n".to_vec(),
        ),
        ("files/DCIM/Case.jpg", b"upper case photo".to_vec()),
        ("files/DCIM/case (2).jpg", b"lower case photo".to_vec()),
        ("files/DCIM/photo.jpg", b"photo one edited".to_vec()),
        ("files/DCIM/tiny.heic", TWO_COLORS.to_vec()),
        ("files/Documents/a_b.txt", b"colon name".to_vec()),
        ("files/Documents/added.txt", b"added in run two".to_vec()),
        ("files/Documents/note.txt", b"a note".to_vec()),
        ("files/Documents/same-two.bin", b"duplicate bytes".to_vec()),
        ("files/Download/data.bin", b"download data".to_vec()),
        ("files/Download/remove-me.bin", b"removed later".to_vec()),
        ("files/Download/same-one.bin", b"duplicate bytes".to_vec()),
        (
            "sdcard_1234-ABCD/Pictures/card.jpg",
            b"card photo".to_vec(),
        ),
    ];
    files
        .into_iter()
        .map(|(path, bytes)| (path.to_string(), bytes))
        .collect()
}

/// The files the maker's phone still holds in the plain sample, with their bytes, on the phone.
fn plain_phone_files() -> Vec<(String, Vec<u8>)> {
    let files: Vec<(&str, &[u8])> = vec![
        ("/sdcard/DCIM/Case.jpg", b"upper case photo"),
        ("/sdcard/DCIM/case.jpg", b"lower case photo"),
        ("/sdcard/DCIM/photo.jpg", b"photo one edited"),
        ("/sdcard/DCIM/tiny.heic", TWO_COLORS),
        ("/sdcard/Documents/a:b.txt", b"colon name"),
        ("/sdcard/Documents/added.txt", b"added in run two"),
        ("/sdcard/Documents/note.txt", b"a note"),
        ("/sdcard/Documents/same-two.bin", b"duplicate bytes"),
        ("/sdcard/Download/data.bin", b"download data"),
        ("/sdcard/Download/same-one.bin", b"duplicate bytes"),
        ("/storage/1234-ABCD/Pictures/card.jpg", b"card photo"),
    ];
    files
        .into_iter()
        .map(|(path, bytes)| (path.to_string(), bytes.to_vec()))
        .collect()
}

/// Adds the files and personal data of a second phone to `phone`, for the transfer tests.
fn add_source_data(phone: &FakePhone) {
    phone.put("/sdcard/DCIM/source.jpg", "source photo");
    phone.put("/sdcard/Documents/source.txt", "source note");
    phone.add_contact("Zoe Ng", &[("phone_v2", "+1 555 0199")]);
    phone.add_call("+15550199", TIME + 600, 45, 2);
    phone.add_event("Source event", TIME + 600, TIME + 4200, "");
    phone.add_text("+15550199", TIME + 600, 1, "From the source");
    phone.add_picture_message(
        "+15550199",
        TIME + 600,
        "Source picture",
        "source.jpg",
        b"sourcejpg",
    );
}

fn source_phone() -> FakePhone {
    let phone = FakePhone::with_helper();
    add_source_data(&phone);
    phone
}

fn phone_files(phone: &FakePhone) -> Vec<(String, Vec<u8>)> {
    phone
        .paths()
        .into_iter()
        .map(|path| {
            let bytes = phone
                .file(&path)
                .unwrap_or_else(|| panic!("{path} has no bytes"));
            (path, bytes)
        })
        .collect()
}

fn expected_after(
    before: &[(String, Vec<u8>)],
    changes: &[(&str, &[u8])],
    adds: &[(&str, &[u8])],
) -> Vec<(String, Vec<u8>)> {
    let mut out: Vec<(String, Vec<u8>)> = before
        .iter()
        .map(|(path, bytes)| {
            let next = changes
                .iter()
                .find(|(p, _)| *p == path.as_str())
                .map_or(bytes.clone(), |(_, b)| b.to_vec());
            (path.clone(), next)
        })
        .collect();
    for (path, bytes) in adds {
        out.push(((*path).to_string(), (*bytes).to_vec()));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

fn assert_verify_clean(root: &Path, at: &str) {
    let said = verify(root, &quiet).unwrap_or_else(|e| panic!("{at}: verify: {e}"));
    assert!(said.starts_with("All "), "{at}: verify said {said}");
    let history = verify_history(root, &quiet);
    assert!(
        history.lines.is_empty(),
        "{at}: history check said {:?}",
        history.lines
    );
}

/// Forgets a backup's unlocked key when the test ends, pass or fail.
struct Unlocked(PathBuf);

impl Drop for Unlocked {
    fn drop(&mut self) {
        forget(&self.0);
    }
}

fn listed_paths(parent: &Path) -> Vec<String> {
    saved_backups(parent)
        .into_iter()
        .map(|s| s.path.display().to_string())
        .collect()
}

#[test]
fn found_lists_every_old_backup_with_its_password_state() {
    for release in RELEASES {
        let samples = [
            ("plain", false, "Pixel"),
            ("used", false, "Renamed phone"),
            ("password-all", true, "Pixel"),
            ("password-data", true, "Pixel"),
            ("changed-password", true, "Pixel"),
            ("half-protected", true, "Pixel"),
            ("cut-off", false, "Pixel"),
        ];
        for (sample, locked, name) in samples {
            let at = format!("{release} {sample}");
            let (_dir, parent, root) = copy_sample(release, sample);
            let found = saved_backups(&parent);
            assert_eq!(found.len(), 1, "{at}: listed {:?}", listed_paths(&parent));
            assert_eq!(found[0].path, root, "{at}");
            assert_eq!(found[0].name, name, "{at}");
            assert_eq!(found[0].password, locked, "{at}");
            assert!(found[0].files, "{at}: files");
            assert!(found[0].apps, "{at}: apps");
        }
    }
    for (release, sample) in FILE_TRANSFER_SAMPLES {
        let at = format!("{release} {sample}");
        let (_dir, parent, root) = copy_sample(release, sample);
        let found = saved_backups(&parent);
        assert_eq!(found.len(), 1, "{at}: listed {:?}", listed_paths(&parent));
        assert_eq!(found[0].path, root, "{at}");
        assert_eq!(found[0].name, "Pixel MTP", "{at}");
        assert!(!found[0].password, "{at}");
        assert!(found[0].files, "{at}: files");
        assert!(!found[0].apps, "{at}: no apps");
    }
}

#[test]
fn found_lists_card_only_old_backups() {
    for release in MTP_RELEASES {
        for sample in ["card-only", "file-transfer"] {
            let at = format!("{release} {sample}");
            let (_dir, parent, root) = copy_sample(release, sample);
            let found = saved_backups(&parent);
            assert_eq!(found.len(), 1, "{at}: listed {:?}", listed_paths(&parent));
            assert_eq!(found[0].path, root, "{at}");
            assert!(found[0].files, "{at}: files");
            assert_eq!(found[0].name, "Pixel MTP", "{at}");
            assert!(!found[0].password, "{at}");
        }
    }
}

#[test]
fn verify_and_history_are_whole_for_old_backups() {
    let _one = password_guard();
    for release in RELEASES {
        for sample in ["plain", "password-all", "password-data", "changed-password"] {
            let at = format!("{release} {sample}");
            let (_dir, _parent, root) = copy_sample(release, sample);
            if matches!(
                sample,
                "password-all" | "password-data" | "changed-password"
            ) {
                unlock(&root, "pw").unwrap_or_else(|e| panic!("{at}: unlock: {e}"));
                let _keys = Unlocked(root.clone());
                assert_verify_clean(&root, &at);
            } else {
                assert_verify_clean(&root, &at);
            }
        }
    }
    for (release, sample) in FILE_TRANSFER_SAMPLES {
        let at = format!("{release} {sample}");
        let (_dir, _parent, root) = copy_sample(release, sample);
        assert_verify_clean(&root, &at);
    }
}

#[test]
fn verify_of_old_used_no_longer_complains_of_the_file_fix_contacts_made() {
    for release in RELEASES {
        let at = format!("{release} used");
        let (_dir, _parent, root) = copy_sample(release, "used");
        assert!(root.join("data/contacts-merged.vcf").exists(), "{at}");
        assert_verify_clean(&root, &at);
        let history = verify_history(&root, &quiet);
        assert!(
            history.lines.is_empty(),
            "{at}: history said {:?}",
            history.lines
        );
    }
}

#[test]
fn old_passwords_open_and_no_list_counts_as_changed_after_unlocking_again() {
    let _one = password_guard();
    for release in RELEASES {
        for sample in ["password-all", "password-data", "changed-password"] {
            let at = format!("{release} {sample}");
            let (_dir, _parent, root) = copy_sample(release, sample);
            assert!(
                unlock(&root, "wrong password").is_err(),
                "{at}: a wrong password opened it"
            );
            if sample == "changed-password" {
                assert!(
                    unlock(&root, "old").is_err(),
                    "{at}: old password opened it"
                );
            }
            unlock(&root, "pw").unwrap_or_else(|e| panic!("{at}: unlock pw: {e}"));
            let _keys = Unlocked(root.clone());
            assert_verify_clean(&root, &at);
            forget(&root);
            unlock(&root, "pw").unwrap_or_else(|e| panic!("{at}: second unlock: {e}"));
            assert_verify_clean(&root, &at);
        }
    }
}

#[test]
fn old_recovery_key_opens_and_old_passwords_open_their_own_backups() {
    let _one = password_guard();
    for release in RELEASES {
        let at = format!("{release} password-all");
        let (_dir, _parent, root) = copy_sample(release, "password-all");
        let key = fs::read_to_string(data_dir().join(release).join("recovery-key.txt")).unwrap();
        unlock_with_recovery(&root, key.trim())
            .unwrap_or_else(|e| panic!("{at}: recovery key: {e}"));
        let _keys = Unlocked(root.clone());
        assert_verify_clean(&root, &at);
        forget(&root);
        assert!(
            unlock_with_recovery(&root, "AAAA-BBBB-CCCC-DDDD-EEEE-FFFF-GGGG-HHHH").is_err(),
            "{at}: a wrong recovery key opened it"
        );
        unlock(&root, "pw").unwrap_or_else(|e| panic!("{at}: password: {e}"));
        assert_verify_clean(&root, &at);
    }
}

#[test]
fn changing_scope_password_and_recovery_key_keeps_every_old_file() {
    let _one = password_guard();
    for release in RELEASES {
        let at = format!("{release} password-all");
        let (_dir, _parent, root) = copy_sample(release, "password-all");
        unlock(&root, "pw").unwrap();
        let _keys = Unlocked(root.clone());
        let before = user_files(&root);
        assert_verify_clean(&root, &at);

        change_password(&root, "new pw").unwrap_or_else(|e| panic!("{at}: change: {e}"));
        forget(&root);
        assert!(unlock(&root, "pw").is_err(), "{at}: old password opened it");
        unlock(&root, "new pw").unwrap();
        assert_eq!(user_files(&root), before, "{at}: after changing password");
        assert_verify_clean(&root, &at);

        let key = make_recovery(&root).unwrap_or_else(|e| panic!("{at}: recovery: {e}"));
        forget(&root);
        unlock_with_recovery(&root, &key).unwrap_or_else(|e| panic!("{at}: recovery open: {e}"));
        assert_eq!(user_files(&root), before, "{at}: after recovery key");
        assert_verify_clean(&root, &at);

        forget(&root);
        unlock(&root, "new pw").unwrap();
        set_scope(&root, Scope::Data).unwrap();
        protect(&root, &quiet).unwrap_or_else(|e| panic!("{at}: scope to data: {e}"));
        assert_eq!(user_files(&root), before, "{at}: after scope Data");
        assert_verify_clean(&root, &at);
        set_scope(&root, Scope::All).unwrap();
        protect(&root, &quiet).unwrap_or_else(|e| panic!("{at}: scope to all: {e}"));
        assert_eq!(user_files(&root), before, "{at}: after scope All");
        assert_verify_clean(&root, &at);

        unprotect(&root, &quiet).unwrap_or_else(|e| panic!("{at}: remove password: {e}"));
        assert!(!has_password(&root), "{at}: still has a password");
        assert_eq!(user_files(&root), before, "{at}: after removing password");
        assert_verify_clean(&root, &at);
        let walked = walk(&root.join("files"), |_| false).files;
        assert_eq!(walked.len(), 12, "{at}: files in the folder");
        for path in walked {
            assert!(
                !phone_backup::store::is_sealed(&path.path),
                "{at}: still sealed: {}",
                path.path.display()
            );
        }
    }
}

#[test]
fn half_protected_old_backup_can_be_finished_without_loss() {
    let _one = password_guard();
    for release in RELEASES {
        let at = format!("{release} half-protected");
        let (_dir, _parent, root) = copy_sample(release, "half-protected");
        unlock(&root, "pw").unwrap_or_else(|e| panic!("{at}: unlock: {e}"));
        let _keys = Unlocked(root.clone());
        let before = user_files(&root);
        let lock = lock_of(&root).unwrap().unwrap();
        assert!(lock.pending.is_some(), "{at}: not unfinished");
        protect(&root, &quiet).unwrap_or_else(|e| panic!("{at}: finish: {e}"));
        assert!(lock_of(&root).unwrap().unwrap().pending.is_none(), "{at}");
        assert_eq!(user_files(&root), before, "{at}: finish lost a file");
        assert_verify_clean(&root, &at);
    }
}

#[test]
fn next_usb_backup_goes_on_in_old_plain_password_and_cut_off() {
    let _one = password_guard();
    for release in RELEASES {
        for sample in ["plain", "password-all", "password-data", "cut-off"] {
            let at = format!("{release} {sample}");
            let (_dir, parent, root) = copy_sample(release, sample);
            let phone = maker_phone(&root, sample);
            change_note_on_phone(&phone, &root);
            let had_password = matches!(sample, "password-all" | "password-data");
            if had_password {
                unlock(&root, "pw").unwrap();
            }
            let _keys = Unlocked(root.clone());
            let before = user_files(&root);
            let before_runs = runs(&root);
            let summary = adb_backup(&phone, "Pixel", &parent, Pick::default(), &quiet)
                .unwrap_or_else(|e| panic!("{at}: backup: {e}"));
            assert_eq!(summary.root, root, "{at}: started another folder");
            assert!(
                summary.errors.is_empty(),
                "{at}: errors {:?}",
                summary.errors
            );
            let expected_copied = if sample == "cut-off" { 2 } else { 1 };
            assert_eq!(summary.copied, expected_copied, "{at}: copied");

            let after_runs = runs(&root);
            assert_eq!(after_runs.len(), before_runs.len() + 1, "{at}: runs");
            let new = after_runs.last().unwrap();
            assert!(new.finished, "{at}: new run not finished");
            assert!(
                new.replaced
                    .iter()
                    .any(|r| r.path.as_str().starts_with("files/Documents/note.txt")),
                "{at}: note not in history: {:?}",
                new.replaced
            );
            let old = &new
                .replaced
                .iter()
                .find(|r| r.path.as_str().starts_with("files/Documents/note.txt"))
                .unwrap();
            let mut old_path = root.join("history").join(&new.name);
            for part in old.path.as_str().split('/') {
                old_path.push(part);
            }
            let old_bytes = read_file(&old_path).unwrap();
            assert_eq!(
                &old_bytes[..],
                b"a note",
                "{at}: old note contents in history"
            );
            let sealed = if had_password && sample == "password-all" {
                root.join("files/Documents/note.txt.pbenc")
            } else {
                root.join("files/Documents/note.txt")
            };
            assert_eq!(
                &read_file(&sealed).unwrap()[..],
                b"note, edited again",
                "{at}: latest note"
            );

            let gone: Vec<String> = new.gone.iter().map(|p| p.as_str().to_string()).collect();
            let expected_gone: Vec<&str> = match sample {
                "cut-off" => vec!["files/Download/remove-me.bin"],
                _ => vec![],
            };
            assert_eq!(gone, expected_gone, "{at}: gone from the phone");
            for note in &summary.notes {
                assert!(
                    !note.contains("gone")
                        && !note.contains("no longer")
                        && !note.contains("another phone"),
                    "{at}: wrongly noted {note}"
                );
            }

            let changes: &[(&str, &[u8])] = &[("files/Documents/note.txt", b"note, edited again")];
            let adds: &[(&str, &[u8])] = if sample == "cut-off" {
                &[("files/Documents/added.txt", b"added in run two")]
            } else {
                &[]
            };
            let after = user_files(&root);
            assert_eq!(
                after,
                expected_after(&before, changes, adds),
                "{at}: files besides the note and the new file changed"
            );
            assert_verify_clean(&root, &at);
        }
    }
}

#[test]
fn a_backup_by_itself_finds_an_old_folder_asks_for_sizes_and_goes_on_there() {
    for release in RELEASES {
        let at = format!("{release} plain");
        let (_dir, parent, root) = copy_sample(release, "plain");
        let phone = maker_phone(&root, "plain");
        set_phone_tag(&phone, &root);
        change_note_on_phone(&phone, &root);
        let asked = std::cell::Cell::new(None);

        let found = look(
            &phone,
            "Pixel",
            std::slice::from_ref(&parent),
            |folder| (folder == root).then(Pick::default),
            |files| {
                asked.set(Some(files));
                Ok((vec![("DCIM/photo.jpg".into(), 16)], 0))
            },
        )
        .unwrap_or_else(|e| panic!("{at}: look: {e}"))
        .unwrap_or_else(|| panic!("{at}: the old folder was not found"));

        assert_eq!(found.root, root, "{at}: found another folder");
        assert_eq!(found.dest(), parent, "{at}");
        assert_eq!(asked.get(), Some(true), "{at}: sizes asked for");
        let before = user_files(&root);
        let before_runs = runs(&root);
        let dest = found.dest().to_path_buf();
        let pick = found.pick.clone();
        let summary = adb_backup(&phone, "Pixel", &dest, pick, &quiet)
            .unwrap_or_else(|e| panic!("{at}: backup: {e}"));
        assert_eq!(summary.root, root, "{at}: backup started another folder");
        assert!(
            summary.errors.is_empty(),
            "{at}: errors {:?}",
            summary.errors
        );
        assert_eq!(summary.copied, 1, "{at}: copied");
        let after_runs = runs(&root);
        assert_eq!(after_runs.len(), before_runs.len() + 1, "{at}: runs");
        assert!(after_runs.last().unwrap().finished, "{at}: not finished");
        let changes: &[(&str, &[u8])] = &[("files/Documents/note.txt", b"note, edited again")];
        assert_eq!(
            user_files(&root),
            expected_after(&before, changes, &[]),
            "{at}: files after the backup"
        );
        assert_verify_clean(&root, &at);
    }
}

#[test]
fn next_usb_backup_goes_on_in_old_used() {
    for release in RELEASES {
        let at = format!("{release} used");
        let (_dir, parent, old_root) = copy_sample(release, "used");
        let root = parent.join("Pixel_FAKE0001");
        fs::rename(&old_root, &root).unwrap();
        let phone = maker_phone(&root, "used");
        change_note_on_phone(&phone, &root);
        let before = user_files(&root);
        let summary = adb_backup(&phone, "Pixel", &parent, Pick::default(), &quiet)
            .unwrap_or_else(|e| panic!("{at}: backup: {e}"));
        assert_eq!(summary.root, root, "{at}: started another folder");
        assert!(
            summary.errors.is_empty(),
            "{at}: errors {:?}",
            summary.errors
        );
        let after_runs = runs(&root);
        let new = after_runs.last().unwrap();
        assert_eq!(
            summary.copied, 2,
            "{at}: copied; new run added {:?}, replaced {:?}",
            new.added, new.replaced
        );
        assert!(
            new.added
                .iter()
                .any(|(p, _)| p.as_str() == "files/Download/same-one.bin"),
            "{at}: the duplicate deleted from the backup was not copied back from the phone: {:?}",
            new.added
        );
        assert!(new.finished, "{at}: new run not finished");
        let gone: Vec<String> = new.gone.iter().map(|p| p.as_str().to_string()).collect();
        assert_eq!(
            gone,
            ["files/Documents/from-second.txt"],
            "{at}: gone from the phone"
        );
        let changes: &[(&str, &[u8])] = &[("files/Documents/note.txt", b"note, edited again")];
        let adds: &[(&str, &[u8])] = &[("files/Download/same-one.bin", b"duplicate bytes")];
        assert_eq!(
            user_files(&root),
            expected_after(&before, changes, adds),
            "{at}: files besides the note and the copied duplicate changed"
        );
        assert_verify_clean(&root, &at);
    }
}

#[test]
fn next_usb_backup_into_used_leaves_verify_clean() {
    for release in RELEASES {
        let at = format!("{release} used");
        let (_dir, parent, old_root) = copy_sample(release, "used");
        let root = parent.join("Pixel_FAKE0001");
        fs::rename(&old_root, &root).unwrap();
        let phone = maker_phone(&root, "used");
        change_note_on_phone(&phone, &root);
        let summary = adb_backup(&phone, "Pixel", &parent, Pick::default(), &quiet)
            .unwrap_or_else(|e| panic!("{at}: backup: {e}"));
        assert_eq!(summary.root, root, "{at}: started another folder");
        assert!(
            summary.errors.is_empty(),
            "{at}: errors {:?}",
            summary.errors
        );
        assert_verify_clean(&root, &at);
    }
}

#[test]
fn next_usb_backup_into_renamed_used_keeps_or_starts_a_folder_by_release() {
    for release in RELEASES {
        let at = format!("{release} used");
        let (_dir, parent, root) = copy_sample(release, "used");
        let phone = maker_phone(&root, "used");
        set_phone_tag(&phone, &root);
        change_note_on_phone(&phone, &root);
        let before = user_files(&root);
        let summary = adb_backup(&phone, "Pixel", &parent, Pick::default(), &quiet)
            .unwrap_or_else(|e| panic!("{at}: backup: {e}"));
        assert!(
            summary.errors.is_empty(),
            "{at}: errors {:?}",
            summary.errors
        );
        let changes: &[(&str, &[u8])] = &[("files/Documents/note.txt", b"note, edited again")];
        assert_eq!(
            summary.root, root,
            "{at}: did not stay in the renamed folder"
        );
        let new = runs(&root).last().cloned().unwrap();
        assert_eq!(
            summary.copied, 2,
            "{at}: copied; added {:?}, replaced {:?}",
            new.added, new.replaced
        );
        let adds: &[(&str, &[u8])] = &[("files/Download/same-one.bin", b"duplicate bytes")];
        assert_eq!(
            user_files(&root),
            expected_after(&before, changes, adds),
            "{at}: files after the backup"
        );
        let mut folders: Vec<String> = fs::read_dir(&parent)
            .unwrap()
            .filter(|e| e.as_ref().unwrap().file_type().unwrap().is_dir())
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        folders.sort();
        assert_eq!(folders, ["Renamed phone"], "{at}: backup folders");
    }
}

#[test]
fn next_mtp_backup_goes_on_in_old_file_transfer_and_card_only() {
    for release in MTP_RELEASES {
        for sample in ["file-transfer", "card-only"] {
            let at = format!("{release} {sample}");
            let (_dir, parent, root) = copy_sample(release, sample);
            let tag = sample_phone_tag(&root).unwrap_or_else(|| panic!("{at}: no phone tag"));
            let phone = FakeMtp::new(&["Internal shared storage", "SD card"]);
            phone.put(0, &[(".phone-backup-id", &tag)]);
            let (pick, files): (Pick, Vec<(usize, &str, &str)>) = if sample == "file-transfer" {
                (
                    files_only(),
                    vec![
                        (0, "DCIM/phone.jpg", "files/DCIM/phone.jpg"),
                        (0, "Documents/note.txt", "files/Documents/note.txt"),
                        (1, "CardDocs/card.txt", "storage_SD card/CardDocs/card.txt"),
                        (
                            1,
                            "CardDocs/added.txt",
                            "storage_SD card/CardDocs/added.txt",
                        ),
                        (1, "CardDocs/CON.txt", "storage_SD card/CardDocs/_CON.txt"),
                    ],
                )
            } else {
                (
                    Pick {
                        folders: BTreeSet::from(["CardOnly".to_string()]),
                        ..files_only()
                    },
                    vec![
                        (1, "CardOnly/card.txt", "storage_SD card/CardOnly/card.txt"),
                        (1, "CardOnly/CON.txt", "storage_SD card/CardOnly/_CON.txt"),
                    ],
                )
            };
            let contents = [
                ("DCIM/phone.jpg", "phone photo"),
                ("Documents/note.txt", "phone note"),
                ("CardDocs/card.txt", "card note edited"),
                ("CardDocs/added.txt", "added on the card"),
                ("CardDocs/CON.txt", "card console file"),
                ("CardOnly/card.txt", "card note"),
                ("CardOnly/CON.txt", "card console file"),
            ];
            for &(storage, remote, local) in &files {
                let bytes = contents.iter().find(|(p, _)| *p == remote).unwrap().1;
                phone.put(storage, &[(remote, bytes)]);
                let backing = phone.storage(storage).join(remote);
                if let Some(mtime) = stored_mtime(&root, local) {
                    set_mtime(&backing, mtime);
                }
            }
            let s =
                mtp_backup(&parent, &pick, &quiet).unwrap_or_else(|e| panic!("{at}: backup: {e}"));
            assert_eq!(s.root, root, "{at}: started another folder");
            assert!(s.errors.is_empty(), "{at}: errors {:?}", s.errors);
            assert_eq!(
                s.copied, 0,
                "{at}: copied unchanged files again: {:?}",
                s.problems
            );
            assert_verify_clean(&root, &at);
        }
    }
}

/// A File transfer phone with the model and serial the USB debugging sample has.
struct MatchingMtp {
    location: u64,
    storages: Vec<PathBuf>,
    _dir: TempDir,
    _only: MutexGuard<'static, ()>,
}

static ONE_MATCHING_MTP: Mutex<()> = Mutex::new(());

/// Old samples of one release share their password file's id, so tests that unlock or forget
/// them must not run at the same time in one process.
static ONE_PASSWORD_AT_A_TIME: Mutex<()> = Mutex::new(());

fn password_guard() -> MutexGuard<'static, ()> {
    ONE_PASSWORD_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl MatchingMtp {
    fn new() -> Self {
        use mtp_rs::virtual_device::{
            VirtualDeviceConfig, VirtualStorageConfig, register_virtual_device,
        };
        let only = ONE_MATCHING_MTP
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let dir = folder();
        let descriptors = ["Internal shared storage", "SD card"];
        let storages: Vec<PathBuf> = (0..descriptors.len())
            .map(|n| dir.path().join(format!("storage{n}")))
            .collect();
        for s in &storages {
            fs::create_dir_all(s).unwrap();
        }
        let config = VirtualDeviceConfig {
            manufacturer: "Google".into(),
            model: "Pixel".into(),
            serial: "FAKE0001".into(),
            storages: descriptors
                .iter()
                .zip(&storages)
                .map(|(description, dir)| VirtualStorageConfig {
                    description: (*description).into(),
                    capacity: 1 << 30,
                    backing_dir: dir.clone(),
                    read_only: false,
                })
                .collect(),
            dates_include_offset: true,
            watch_backing_dirs: false,
            event_poll_interval: Duration::ZERO,
            ..Default::default()
        };
        let listed = register_virtual_device(&config);
        let location = listed.location_id;
        phone_backup::backup::mtp_lists_only(Some(vec![listed]));
        MatchingMtp {
            location,
            storages,
            _dir: dir,
            _only: only,
        }
    }

    fn storage(&self, n: usize) -> PathBuf {
        self.storages[n].clone()
    }

    fn put(&self, n: usize, files: &[(&str, &[u8])]) {
        for (path, bytes) in files {
            let at = self.storages[n].join(path);
            fs::create_dir_all(at.parent().unwrap()).unwrap();
            fs::write(at, bytes).unwrap();
        }
    }
}

impl Drop for MatchingMtp {
    fn drop(&mut self) {
        phone_backup::backup::mtp_lists_only(None);
        mtp_rs::virtual_device::unregister_virtual_device(self.location);
    }
}

#[test]
fn next_mtp_backup_goes_on_in_by_hand_file_transfer_samples() {
    let hand_releases: [&str; 3] = ["v2.0.0", "v2.0.1", "v2.1.0"];
    for release in hand_releases {
        let sample = "file-transfer-by-hand";
        let at = format!("{release} {sample}");
        let (_dir, parent, root) = copy_sample(release, sample);
        let before_runs = runs(&root);
        assert_eq!(before_runs.len(), 2, "{at}: runs before");
        let phone = FakeMtp::new(&["Internal shared storage", "SD card"]);
        if let Some(tag) = sample_phone_tag(&root) {
            phone.put(0, &[(".phone-backup-id", &tag)]);
        }
        let files: &[(usize, &str, &str)] = &[
            (0, "DCIM/phone.jpg", "files/DCIM/phone.jpg"),
            (0, "Documents/note.txt", "files/Documents/note.txt"),
            (1, "CardDocs/card.txt", "storage_SD card/CardDocs/card.txt"),
            (
                1,
                "CardDocs/added.txt",
                "storage_SD card/CardDocs/added.txt",
            ),
            (1, "CardDocs/CON.txt", "storage_SD card/CardDocs/_CON.txt"),
        ];
        let contents = [
            ("DCIM/phone.jpg", "phone photo"),
            ("Documents/note.txt", "phone note"),
            ("CardDocs/card.txt", "card note edited"),
            ("CardDocs/added.txt", "added on the card"),
            ("CardDocs/CON.txt", "card console file"),
        ];
        for &(storage, remote, local) in files {
            let bytes = contents.iter().find(|(p, _)| *p == remote).unwrap().1;
            phone.put(storage, &[(remote, bytes)]);
            let backing = phone.storage(storage).join(remote);
            if let Some(mtime) = stored_mtime(&root, local) {
                set_mtime(&backing, mtime);
            }
        }
        let mut expected = user_files(&root);
        // These releases wrote down no list of card names, so the next run does not know that
        // `CON.txt` is the old card file: it saves `_CON (3).txt`, keeps the old copies, and
        // notes `_CON (2).txt` gone from the phone.
        expected.push((
            "storage_SD card/CardDocs/_CON (3).txt".to_string(),
            b"card console file".to_vec(),
        ));
        expected.sort_by(|a, b| a.0.cmp(&b.0));

        let s = mtp_backup(&parent, &files_only(), &quiet)
            .unwrap_or_else(|e| panic!("{at}: backup: {e}"));

        assert_eq!(s.root, root, "{at}: started another folder");
        assert!(s.errors.is_empty(), "{at}: errors {:?}", s.errors);
        assert_eq!(s.copied, 1, "{at}: copied");
        assert_eq!(user_files(&root), expected, "{at}: files in the backup");
        assert_verify_clean(&root, &at);
        let after_runs = runs(&root);
        assert_eq!(after_runs.len(), before_runs.len() + 1, "{at}: runs");
        assert_eq!(
            &after_runs[..before_runs.len()],
            &before_runs[..],
            "{at}: earlier runs changed"
        );
        let new = after_runs.last().unwrap();
        assert!(new.finished, "{at}: new run not finished");
        let added: Vec<(&str, u64)> = new.added.iter().map(|(p, s)| (p.as_str(), *s)).collect();
        assert_eq!(
            added,
            [("storage_SD card/CardDocs/_CON (3).txt", 17)],
            "{at}: added"
        );
        assert!(new.replaced.is_empty(), "{at}: replaced {:?}", new.replaced);
        let gone: Vec<&str> = new.gone.iter().map(|p| p.as_str()).collect();
        assert_eq!(
            gone,
            ["storage_SD card/CardDocs/_CON (2).txt"],
            "{at}: gone"
        );
    }
}

#[test]
fn next_mtp_backup_goes_on_in_plain_made_over_usb_debugging() {
    let phone_guard = MatchingMtp::new();
    for release in RELEASES {
        let at = format!("{release} plain");
        let (_dir, parent, root) = copy_sample(release, "plain");
        if let Some(tag) = sample_phone_tag(&root) {
            phone_guard.put(0, &[(".phone-backup-id", format!("{tag}\n").as_bytes())]);
        } else {
            let id = phone_guard.storage(0).join(".phone-backup-id");
            let _ = fs::remove_file(id);
        }
        phone_guard.put(
            0,
            &[
                ("DCIM/photo.jpg", b"photo one edited"),
                ("DCIM/tiny.heic", TWO_COLORS),
                ("DCIM/Case.jpg", b"upper case photo"),
                ("Documents/note.txt", b"a note"),
                ("Documents/same-two.bin", b"duplicate bytes"),
                ("Documents/added.txt", b"added in run two"),
                ("Download/data.bin", b"download data"),
                ("Download/same-one.bin", b"duplicate bytes"),
            ],
        );
        phone_guard.put(1, &[("Pictures/card.jpg", b"card photo")]);
        let s = mtp_backup(&parent, &files_only(), &quiet)
            .unwrap_or_else(|e| panic!("{at}: backup: {e}"));
        assert_eq!(s.root, root, "{at}: started another folder");
        assert!(s.errors.is_empty(), "{at}: errors {:?}", s.errors);
        assert_verify_clean(&root, &at);
        // Each mode names the card's folder its own way, so the card's files are saved once more.
        let mut expected = plain_backup_files();
        expected.push((
            "storage_SD card/Pictures/card.jpg".to_string(),
            b"card photo".to_vec(),
        ));
        assert_eq!(user_files(&root), expected, "{at}: backup files");
    }
}

fn usb_backup_after_file_transfer(release: &str, sample: &str) {
    let at = format!("{release} {sample}");
    let (_dir, parent, old_root) = copy_sample(release, sample);
    // A phone gives the same serial number in both modes; the two made-up ones do not. Only a
    // backup with no phone ID is found by it.
    let root = match sample_phone_tag(&old_root) {
        Some(_) => old_root,
        None => {
            let root = parent.join("Pixel MTP_FAKE0001");
            fs::rename(&old_root, &root).unwrap();
            root
        }
    };
    let mut expected: Vec<(String, Vec<u8>)> = vec![
        ("files/DCIM/phone.jpg".to_string(), b"phone photo".to_vec()),
        (
            "files/Documents/note.txt".to_string(),
            b"phone note".to_vec(),
        ),
        (
            "storage_SD card/CardDocs/_CON.txt".to_string(),
            b"card console file".to_vec(),
        ),
        (
            "storage_SD card/CardDocs/added.txt".to_string(),
            b"added on the card".to_vec(),
        ),
        (
            "storage_SD card/CardDocs/card.txt".to_string(),
            b"card note edited".to_vec(),
        ),
    ];
    if sample == "file-transfer-by-hand" {
        expected.push((
            "storage_SD card/CardDocs/_CON (2).txt".to_string(),
            b"card console file".to_vec(),
        ));
    }
    expected.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(user_files(&root), expected, "{at}: before");
    let before_runs = runs(&root);
    assert_eq!(before_runs.len(), 2, "{at}: runs before");
    let phone = FakePhone::new();
    if let Some(tag) = sample_phone_tag(&root) {
        phone.put(ID_FILE, format!("{tag}\n"));
    }
    let files: &[(&str, &str, &str)] = &[
        (
            "/sdcard/DCIM/phone.jpg",
            "files/DCIM/phone.jpg",
            "phone photo",
        ),
        (
            "/sdcard/Documents/note.txt",
            "files/Documents/note.txt",
            "phone note",
        ),
        (
            "/storage/1234-ABCD/CardDocs/CON.txt",
            "storage_SD card/CardDocs/_CON.txt",
            "card console file",
        ),
        (
            "/storage/1234-ABCD/CardDocs/card.txt",
            "storage_SD card/CardDocs/card.txt",
            "card note edited",
        ),
        (
            "/storage/1234-ABCD/CardDocs/added.txt",
            "storage_SD card/CardDocs/added.txt",
            "added on the card",
        ),
    ];
    for &(remote, local, bytes) in files {
        let at_time = stored_mtime(&root, local).unwrap_or(TIME);
        phone.put_at(remote, bytes, at_time);
    }
    let s = adb_backup(&phone, "Pixel MTP", &parent, files_only(), &quiet)
        .unwrap_or_else(|e| panic!("{at}: backup: {e}"));
    assert_eq!(s.root, root, "{at}: started {} instead", s.root.display());
    assert!(s.errors.is_empty(), "{at}: errors {:?}", s.errors);
    // Each mode names the card's folder its own way, so the card's files are saved once more.
    // The hand samples' second copy of the console file is on the card only, not in the backup
    // this mode makes, which has one CON.txt from the phone.
    let mut after = expected.clone();
    for &(rest, bytes) in &[
        ("CardDocs/_CON.txt", &b"card console file"[..]),
        ("CardDocs/added.txt", &b"added on the card"[..]),
        ("CardDocs/card.txt", &b"card note edited"[..]),
    ] {
        after.push((format!("sdcard_1234-ABCD/{rest}"), bytes.to_vec()));
    }
    after.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(user_files(&root), after, "{at}: after");
    assert_eq!(s.copied, 3, "{at}: copied");
    assert_verify_clean(&root, &at);
    let after_runs = runs(&root);
    assert_eq!(after_runs.len(), before_runs.len() + 1, "{at}: runs");
    assert_eq!(
        &after_runs[..before_runs.len()],
        &before_runs[..],
        "{at}: earlier runs changed"
    );
    let new = after_runs.last().unwrap();
    assert!(new.finished, "{at}: new run not finished");
    let added: Vec<(&str, u64)> = new.added.iter().map(|(p, s)| (p.as_str(), *s)).collect();
    assert_eq!(
        added,
        [
            ("sdcard_1234-ABCD/CardDocs/_CON.txt", 17),
            ("sdcard_1234-ABCD/CardDocs/added.txt", 17),
            ("sdcard_1234-ABCD/CardDocs/card.txt", 16),
        ],
        "{at}: added"
    );
    assert!(new.replaced.is_empty(), "{at}: replaced {:?}", new.replaced);
    assert!(new.gone.is_empty(), "{at}: gone {:?}", new.gone);
}

#[test]
fn next_usb_backup_after_old_file_transfer_goes_on_in_its_folder() {
    for release in MTP_RELEASES {
        usb_backup_after_file_transfer(release, "file-transfer");
    }
}

#[test]
fn next_usb_backup_after_old_by_hand_file_transfer_goes_on_in_its_folder() {
    for release in ["v2.0.0", "v2.0.1", "v2.1.0"] {
        usb_backup_after_file_transfer(release, "file-transfer-by-hand");
    }
}

#[test]
fn transfer_from_the_phone_of_an_old_backup_goes_on_in_its_folder() {
    for release in RELEASES {
        let at = format!("{release} plain as the source");
        let (_dir, parent, root) = copy_sample(release, "plain");
        let old_phone = maker_phone(&root, "plain");
        let target = FakePhone::with_helper();
        target.put("/storage/1234-ABCD/.on-phone", "");
        let before = user_files(&root);
        let before_runs = runs(&root);

        let (made, checked) = transfer_check(
            (&old_phone, "Pixel"),
            (&target, "New"),
            &parent,
            Pick::default(),
            &quiet,
        );
        let (source_root, ran) = made.unwrap_or_else(|| panic!("{at}: no backup for {checked:?}"));
        assert_eq!(source_root, root, "{at}: started another folder");
        assert!(checked.is_ok(), "{at}: check: {checked:?}");
        let after_checks = runs(&root);
        assert_eq!(
            after_checks.len(),
            before_runs.len() + 1,
            "{at}: runs after the check backup"
        );
        let checked_run = after_checks.last().unwrap();
        assert!(checked_run.finished, "{at}: check backup not finished");
        assert!(
            checked_run.added.is_empty(),
            "{at}: added {:?}",
            checked_run.added
        );
        assert!(
            checked_run.replaced.is_empty(),
            "{at}: replaced {:?}",
            checked_run.replaced
        );
        assert!(
            checked_run.gone.is_empty(),
            "{at}: gone {:?}",
            checked_run.gone
        );
        assert_eq!(
            user_files(&root),
            before,
            "{at}: old backup changed by check"
        );
        assert_verify_clean(&root, &at);

        let (said, failed) = transfer_now(
            (&target, "New"),
            &parent,
            &source_root,
            &ran,
            Pick::default(),
            false,
            &quiet,
        )
        .unwrap_or_else(|e| panic!("{at}: transfer: {e}"));
        // case.jpg beside Case.jpg: see transfer_names_a_file_the_new_phone_cannot_hold.
        assert_eq!(failed, 1, "{at}: transfer: {said}");
        assert_eq!(
            user_files(&root),
            before,
            "{at}: old backup changed by transfer"
        );
        assert_eq!(
            runs(&root).len(),
            before_runs.len() + 1,
            "{at}: runs after transfer"
        );
        assert_verify_clean(&root, &at);

        let mut expected_files: Vec<(String, Vec<u8>)> = plain_phone_files()
            .into_iter()
            .filter(|(path, _)| path != "/sdcard/DCIM/case.jpg")
            .collect();
        expected_files.push(("/storage/1234-ABCD/.on-phone".to_string(), Vec::new()));
        expected_files.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(
            phone_files(&target),
            expected_files,
            "{at}: files on the new phone"
        );
        assert_eq!(
            target.installed(),
            vec![vec!["base.apk".to_string()]],
            "{at}: installed apps"
        );
        assert_eq!(
            target.installed_bytes(),
            [[b"tiny apk".to_vec()]],
            "{at}: the app's bytes"
        );
        let personal = maker_personal(false);
        assert_eq!(
            target.contacts(),
            ["Ann Lee: +1 555 0100", "Bob Ray: bob@example.com"],
            "{at}: contacts"
        );
        assert_eq!(target.calls(), personal.calls(), "{at}: calls");
        assert_eq!(target.events(), personal.events(), "{at}: events");
        assert_eq!(target.texts(), personal.texts(), "{at}: texts");
        assert_eq!(
            target.picture_messages(),
            personal.picture_messages(),
            "{at}: picture messages"
        );
    }
}

#[test]
fn transfer_names_a_file_the_new_phone_cannot_hold() {
    let at = "v2.1.2 plain as the source";
    let (_dir, parent, root) = copy_sample("v2.1.2", "plain");
    let old_phone = maker_phone(&root, "plain");
    let target = FakePhone::with_helper();
    target.put("/storage/1234-ABCD/.on-phone", "");

    let (made, checked) = transfer_check(
        (&old_phone, "Pixel"),
        (&target, "New"),
        &parent,
        Pick::default(),
        &quiet,
    );
    let (source_root, ran) = made.unwrap_or_else(|| panic!("{at}: no backup for {checked:?}"));
    let checked = match checked {
        Ok(said) | Err(said) => said,
    };
    assert!(
        checked.contains("/sdcard/DCIM/case.jpg")
            && checked.contains("same name apart from capital letters"),
        "{at}: the check did not name case.jpg: {checked}"
    );

    let (said, failed) = transfer_now(
        (&target, "New"),
        &parent,
        &source_root,
        &ran,
        Pick::default(),
        false,
        &quiet,
    )
    .unwrap_or_else(|e| panic!("{at}: transfer: {e}"));
    assert!(
        said.contains("/sdcard/DCIM/case.jpg")
            && said.contains("same name apart from capital letters"),
        "{at}: the transfer did not name case.jpg: {said}"
    );
    assert_eq!(
        said.matches("/sdcard/DCIM/case.jpg").count(),
        1,
        "{at}: the transfer named case.jpg more than once: {said}"
    );
    assert_eq!(failed, 1, "{at}: {said}");
}

#[test]
fn transfer_to_the_phone_of_an_old_backup_uses_its_old_folder_for_the_safety_backup() {
    for release in RELEASES {
        let at = format!("{release} plain as the target");
        let (_dir, parent, root) = copy_sample(release, "plain");
        let target = maker_phone(&root, "plain");
        let source = source_phone();
        source.set_android_id("sourceAndroid1");
        let before = user_files(&root);
        let before_runs = runs(&root);

        let (made, checked) = transfer_check(
            (&source, "Source"),
            (&target, "Pixel"),
            &parent,
            Pick::default(),
            &quiet,
        );
        let (source_root, ran) = made.unwrap_or_else(|| panic!("{at}: no backup for {checked:?}"));
        assert_eq!(
            source_root,
            parent.join("Source_FAKE0001"),
            "{at}: source folder"
        );
        assert!(checked.is_ok(), "{at}: check: {checked:?}");

        let (said, failed) = transfer_now(
            (&target, "Pixel"),
            &parent,
            &source_root,
            &ran,
            Pick::default(),
            true,
            &quiet,
        )
        .unwrap_or_else(|e| panic!("{at}: transfer: {e}"));
        assert_eq!(failed, 0, "{at}: {said}");
        assert!(
            said.starts_with(&format!(
                "Safety backup of Pixel saved in {}.",
                root.display()
            )),
            "{at}: safety backup went elsewhere: {said}"
        );
        let after_safety = runs(&root);
        assert_eq!(
            after_safety.len(),
            before_runs.len() + 1,
            "{at}: runs after the safety backup"
        );
        let safety_run = after_safety.last().unwrap();
        assert!(safety_run.finished, "{at}: safety backup not finished");
        assert!(
            safety_run.added.is_empty(),
            "{at}: added {:?}",
            safety_run.added
        );
        assert!(
            safety_run.replaced.is_empty(),
            "{at}: replaced {:?}",
            safety_run.replaced
        );
        assert!(
            safety_run.gone.is_empty(),
            "{at}: gone {:?}",
            safety_run.gone
        );
        assert_eq!(
            user_files(&root),
            before,
            "{at}: old backup changed by safety backup"
        );
        assert_verify_clean(&root, &at);

        let mut folders: Vec<String> = fs::read_dir(&parent)
            .unwrap()
            .filter(|e| e.as_ref().unwrap().file_type().unwrap().is_dir())
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        folders.sort();
        assert_eq!(
            folders,
            ["Pixel_FAKE0001", "Source_FAKE0001"],
            "{at}: backup folders"
        );

        let mut expected_files = plain_phone_files();
        expected_files.push((
            "/data/app/com.example.tiny/base.apk".to_string(),
            b"tiny apk".to_vec(),
        ));
        expected_files.extend([
            (
                "/sdcard/DCIM/source.jpg".to_string(),
                b"source photo".to_vec(),
            ),
            (
                "/sdcard/Documents/source.txt".to_string(),
                b"source note".to_vec(),
            ),
        ]);
        expected_files.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(
            phone_files(&target),
            expected_files,
            "{at}: files on the new phone"
        );
        let personal = maker_personal(false);
        add_source_data(&personal);
        assert_eq!(target.contacts(), personal.contacts(), "{at}: contacts");
        assert_eq!(target.calls(), personal.calls(), "{at}: calls");
        assert_eq!(target.events(), personal.events(), "{at}: events");
        assert_eq!(target.texts(), personal.texts(), "{at}: texts");
        assert_eq!(
            target.picture_messages(),
            personal.picture_messages(),
            "{at}: picture messages"
        );
    }
}

fn restored_sample(
    release: &str,
    sample: &str,
) -> (TempDir, PathBuf, PathBuf, FakePhone, String, usize) {
    let at = format!("{release} {sample}");
    let (_dir, _parent, root) = copy_sample(release, sample);
    let locked = matches!(
        sample,
        "password-all" | "password-data" | "changed-password" | "half-protected"
    );
    if locked {
        unlock(&root, "pw").unwrap_or_else(|e| panic!("{at}: unlock: {e}"));
        if sample == "half-protected" {
            protect(&root, &quiet).unwrap_or_else(|e| panic!("{at}: finish: {e}"));
        }
    }
    let new = FakePhone::with_helper();
    new.put("/storage/1234-ABCD/.on-phone", "");
    let (said, failed) = restore_version(
        &new,
        "Pixel",
        &root,
        Pick::default(),
        None,
        None,
        false,
        &quiet,
    )
    .unwrap_or_else(|e| panic!("{at}: restore: {e}"));
    if locked {
        forget(&root);
    }
    (_dir, _parent, root, new, said, failed)
}

#[test]
fn restore_everything_on_an_empty_phone_for_old_backups() {
    let _one = password_guard();
    for release in RELEASES {
        for sample in [
            "plain",
            "used",
            "password-all",
            "password-data",
            "changed-password",
            "half-protected",
            "cut-off",
        ] {
            let at = format!("{release} {sample}");
            let (_dir, _parent, root, new, said, failed) = restored_sample(release, sample);
            assert_eq!(failed, 1, "{at}: failed: {said}");
            assert!(
                said.contains("/sdcard/DCIM/case.jpg")
                    && said.contains("same name apart from capital letters"),
                "{at}: did not name the case twin: {said}"
            );
            let mut expected_files: Vec<(String, Vec<u8>)> = plain_backup_files()
                .into_iter()
                .filter_map(|(rel, bytes)| {
                    let phone = if rel == "files/DCIM/case (2).jpg" {
                        return None;
                    } else if rel == "files/Documents/a_b.txt" {
                        "/sdcard/Documents/a:b.txt".to_string()
                    } else if let Some(rest) = rel.strip_prefix("files/") {
                        format!("/sdcard/{rest}")
                    } else {
                        let rest = rel.strip_prefix("sdcard_")?;
                        let (card, path) = rest.split_once('/').unwrap();
                        format!("/storage/{card}/{path}")
                    };
                    Some((phone, bytes))
                })
                .collect();
            expected_files.push(("/storage/1234-ABCD/.on-phone".to_string(), Vec::new()));
            match sample {
                "cut-off" => {
                    expected_files.retain(|(p, _)| p != "/sdcard/Documents/added.txt");
                }
                "used" => {
                    expected_files.retain(|(p, _)| p != "/sdcard/Download/same-one.bin");
                    expected_files.push((
                        "/sdcard/Documents/from-second.txt".to_string(),
                        b"from the second backup".to_vec(),
                    ));
                }
                _ => {}
            }
            if extra_text(sample) {
                expected_files.push((
                    "/sdcard/Documents/after-password.txt".to_string(),
                    b"copied after password".to_vec(),
                ));
            }
            expected_files.sort_by(|a, b| a.0.cmp(&b.0));
            let restored_files: Vec<(String, Vec<u8>)> = new
                .paths()
                .into_iter()
                .map(|path| {
                    let bytes = new.file(&path).unwrap();
                    (path, bytes)
                })
                .collect();
            assert_eq!(restored_files, expected_files, "{at}: restored files");
            assert_eq!(
                new.installed(),
                vec![vec!["base.apk".to_string()]],
                "{at}: installed apps"
            );
            assert_eq!(
                new.installed_bytes(),
                [[b"tiny apk".to_vec()]],
                "{at}: the app's bytes"
            );
            let expected = maker_personal(extra_text(sample));
            assert_eq!(
                new.contacts(),
                ["Ann Lee: +1 555 0100", "Bob Ray: bob@example.com"],
                "{at}: contacts"
            );
            assert_eq!(new.calls(), expected.calls(), "{at}: calls");
            assert_eq!(new.events(), expected.events(), "{at}: events");
            assert_eq!(new.texts(), expected.texts(), "{at}: texts");
            assert_eq!(
                new.picture_messages(),
                expected.picture_messages(),
                "{at}: picture messages"
            );

            let before = (
                new.contacts(),
                new.calls(),
                new.events(),
                new.texts(),
                new.picture_messages(),
            );
            let root_locked = extra_text(sample)
                || matches!(
                    sample,
                    "password-all" | "password-data" | "changed-password" | "half-protected"
                );
            if matches!(
                sample,
                "password-all" | "password-data" | "changed-password" | "half-protected"
            ) {
                unlock(&root, "pw").unwrap();
            }
            let (said, failed) = restore_version(
                &new,
                "Pixel",
                &root,
                personal_only(),
                None,
                None,
                false,
                &quiet,
            )
            .unwrap_or_else(|e| panic!("{at}: second restore: {e}"));
            if root_locked {
                forget(&root);
            }
            assert_eq!(failed, 0, "{at}: second restore failed: {said}");
            assert_eq!(
                said.matches("added 0 of").count(),
                5,
                "{at}: second restore: {said}"
            );
            assert_eq!(
                (
                    new.contacts(),
                    new.calls(),
                    new.events(),
                    new.texts(),
                    new.picture_messages(),
                ),
                before,
                "{at}: personal data doubled"
            );
        }
    }
}

#[test]
fn restore_single_files_and_their_real_names_from_old_backups() {
    for release in RELEASES {
        let at = format!("{release} plain");
        let (_dir, _parent, root) = copy_sample(release, "plain");
        let one = root.join("files/DCIM/photo.jpg");
        let only: HashSet<PathBuf> = [one].into_iter().collect();
        let phone = FakePhone::new();
        let (said, failed) = restore_version(
            &phone,
            "Pixel",
            &root,
            files_only(),
            Some(&only),
            None,
            false,
            &quiet,
        )
        .unwrap_or_else(|e| panic!("{at}: single restore: {e}"));
        assert_eq!(failed, 0, "{at}: {said}");
        assert_eq!(phone.paths(), ["/sdcard/DCIM/photo.jpg"], "{at}");

        let cases: &[(&str, &str, &[u8])] = &[(
            "files/Documents/a_b.txt",
            "/sdcard/Documents/a:b.txt",
            b"colon name",
        )];
        for &(local, phone_path, bytes) in cases {
            let only: HashSet<PathBuf> = [root.join(local)].into_iter().collect();
            let phone = FakePhone::new();
            let (said, failed) = restore_version(
                &phone,
                "Pixel",
                &root,
                files_only(),
                Some(&only),
                None,
                false,
                &quiet,
            )
            .unwrap_or_else(|e| panic!("{at} {local}: {e}"));
            assert_eq!(failed, 0, "{at} {local}: {said}");
            assert_eq!(
                phone.file(phone_path).as_deref(),
                Some(bytes),
                "{at} {local}: paths {:?}",
                phone.paths()
            );
            assert_eq!(phone.paths(), [phone_path], "{at} {local}");
        }
    }
}

#[test]
fn restore_an_older_version_brings_back_the_old_photo_and_removed_file() {
    for release in RELEASES {
        let at = format!("{release} plain");
        let (_dir, _parent, root) = copy_sample(release, "plain");
        let first = runs(&root)[0].name.clone();
        let phone = FakePhone::new();
        phone.put("/storage/1234-ABCD/.on-phone", "");
        let (said, failed) = restore_version(
            &phone,
            "Pixel",
            &root,
            files_only(),
            None,
            Some(&first),
            false,
            &quiet,
        )
        .unwrap_or_else(|e| panic!("{at}: older restore: {e}"));
        assert_eq!(failed, 1, "{at}: {said}");
        assert_eq!(
            phone.file("/sdcard/DCIM/photo.jpg").as_deref(),
            Some(&b"photo one"[..]),
            "{at}: old photo"
        );
        assert_eq!(
            phone.file("/sdcard/Download/remove-me.bin").as_deref(),
            Some(&b"removed later"[..]),
            "{at}: removed file"
        );
        assert!(
            phone.file("/sdcard/Documents/added.txt").is_none(),
            "{at}: a file added later was in the older version"
        );
    }
}

#[test]
fn restore_windows_refused_names_under_their_real_names_from_old_backups() {
    for release in RELEASES {
        let at = format!("{release} plain");
        let (_dir, _parent, root) = copy_sample(release, "plain");
        let phone = FakePhone::new();
        phone.put("/storage/1234-ABCD/.on-phone", "");
        let (said, failed) = restore_version(
            &phone,
            "Pixel",
            &root,
            files_only(),
            None,
            None,
            false,
            &quiet,
        )
        .unwrap_or_else(|e| panic!("{at}: restore: {e}"));
        assert_eq!(failed, 1, "{at}: {said}");
        assert_eq!(
            phone.file("/sdcard/Documents/a:b.txt").as_deref(),
            Some(&b"colon name"[..]),
            "{at}: colon name"
        );
        assert!(phone.file("/sdcard/Documents/a_b.txt").is_none(), "{at}");
        assert_eq!(
            phone.file("/sdcard/DCIM/Case.jpg").as_deref(),
            Some(&b"upper case photo"[..]),
            "{at}: Case.jpg"
        );
        assert!(
            said.contains("/sdcard/DCIM/case.jpg")
                && said.contains("same name apart from capital letters"),
            "{at}: the case twin was not named: {said}"
        );
    }
}

#[test]
fn restore_sd_card_files_of_both_modes_from_old_backups() {
    for release in RELEASES {
        let at = format!("{release} plain");
        let (_dir, _parent, root) = copy_sample(release, "plain");
        let phone = FakePhone::new();
        phone.put("/storage/1234-ABCD/.on-phone", "");
        let (said, failed) = restore_version(
            &phone,
            "Pixel",
            &root,
            files_only(),
            None,
            None,
            false,
            &quiet,
        )
        .unwrap_or_else(|e| panic!("{at}: restore: {e}"));
        assert_eq!(failed, 1, "{at}: {said}");
        assert_eq!(
            phone
                .file("/storage/1234-ABCD/Pictures/card.jpg")
                .as_deref(),
            Some(&b"card photo"[..]),
            "{at}: USB card file"
        );
    }
    for (release, sample) in FILE_TRANSFER_SAMPLES {
        let at = format!("{release} {sample}");
        let (_dir, _parent, root) = copy_sample(release, sample);
        let phone = FakePhone::new();
        phone.put("/storage/1234-ABCD/.on-phone", "");
        let (said, failed) = restore_version(
            &phone,
            "Pixel",
            &root,
            files_only(),
            None,
            None,
            false,
            &quiet,
        )
        .unwrap_or_else(|e| panic!("{at}: restore: {e}"));
        assert_eq!(failed, 0, "{at}: {said}");
        // The hand-written samples of 2.0.0 to 2.1.0 kept no card names, so `_CON.txt` is
        // the name they restore under. Later releases kept them and restore `CON.txt`.
        let con = match sample {
            "file-transfer-by-hand" => "_CON.txt",
            _ => "CON.txt",
        };
        let mut expected: Vec<(String, Vec<u8>)> = vec![
            (
                "/sdcard/DCIM/phone.jpg".to_string(),
                b"phone photo".to_vec(),
            ),
            (
                "/sdcard/Documents/note.txt".to_string(),
                b"phone note".to_vec(),
            ),
            ("/storage/1234-ABCD/.on-phone".to_string(), Vec::new()),
            (
                format!("/storage/1234-ABCD/CardDocs/{con}"),
                b"card console file".to_vec(),
            ),
            (
                "/storage/1234-ABCD/CardDocs/added.txt".to_string(),
                b"added on the card".to_vec(),
            ),
            (
                "/storage/1234-ABCD/CardDocs/card.txt".to_string(),
                b"card note edited".to_vec(),
            ),
        ];
        if sample == "file-transfer-by-hand" {
            expected.push((
                "/storage/1234-ABCD/CardDocs/_CON (2).txt".to_string(),
                b"card console file".to_vec(),
            ));
        }
        expected.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(phone_files(&phone), expected, "{at}: files on the phone");
    }
    for release in MTP_RELEASES {
        let at = format!("{release} card-only");
        let (_dir, _parent, root) = copy_sample(release, "card-only");
        let phone = FakePhone::new();
        phone.put("/storage/1234-ABCD/.on-phone", "");
        let (said, failed) = restore_version(
            &phone,
            "Pixel",
            &root,
            files_only(),
            None,
            None,
            false,
            &quiet,
        )
        .unwrap_or_else(|e| panic!("{at}: restore: {e}"));
        assert_eq!(failed, 0, "{at}: {said}");
        let mut expected: Vec<(String, Vec<u8>)> = vec![
            ("/storage/1234-ABCD/.on-phone".to_string(), Vec::new()),
            (
                "/storage/1234-ABCD/CardOnly/CON.txt".to_string(),
                b"card console file".to_vec(),
            ),
            (
                "/storage/1234-ABCD/CardOnly/card.txt".to_string(),
                b"card note".to_vec(),
            ),
        ];
        expected.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(phone_files(&phone), expected, "{at}: files on the phone");
    }
}

#[test]
fn restore_an_older_file_transfer_version_brings_back_the_earlier_card_note() {
    for (release, sample) in FILE_TRANSFER_SAMPLES {
        let at = format!("{release} {sample}");
        let (_dir, _parent, root) = copy_sample(release, sample);
        let first = runs(&root)[0].name.clone();
        let phone = FakePhone::new();
        phone.put("/storage/1234-ABCD/.on-phone", "");

        let (said, failed) = restore_version(
            &phone,
            "Pixel",
            &root,
            files_only(),
            None,
            Some(&first),
            false,
            &quiet,
        )
        .unwrap_or_else(|e| panic!("{at}: older restore: {e}"));

        assert_eq!(failed, 0, "{at}: {said}");
        // The hand-written samples of 2.0.0 to 2.1.0 kept no card names; later ones did.
        let con = match sample {
            "file-transfer-by-hand" => "_CON.txt",
            _ => "CON.txt",
        };
        let expected: Vec<(String, Vec<u8>)> = vec![
            (
                "/sdcard/DCIM/phone.jpg".to_string(),
                b"phone photo".to_vec(),
            ),
            (
                "/sdcard/Documents/note.txt".to_string(),
                b"phone note".to_vec(),
            ),
            ("/storage/1234-ABCD/.on-phone".to_string(), Vec::new()),
            (
                format!("/storage/1234-ABCD/CardDocs/{con}"),
                b"card console file".to_vec(),
            ),
            (
                "/storage/1234-ABCD/CardDocs/card.txt".to_string(),
                b"card note".to_vec(),
            ),
        ];
        assert_eq!(phone_files(&phone), expected, "{at}: files on the phone");
    }
}

#[test]
fn restore_sd_card_con_file_keeps_its_real_name() {
    for release in MTP_RELEASES {
        for sample in ["file-transfer", "card-only"] {
            let at = format!("{release} {sample}");
            let (_dir, _parent, root) = copy_sample(release, sample);
            let phone = FakePhone::new();
            phone.put("/storage/1234-ABCD/.on-phone", "");
            let (said, failed) = restore_version(
                &phone,
                "Pixel",
                &root,
                files_only(),
                None,
                None,
                false,
                &quiet,
            )
            .unwrap_or_else(|e| panic!("{at}: restore: {e}"));
            assert_eq!(failed, 0, "{at}: {said}");
            let folder = if sample == "file-transfer" {
                "CardDocs"
            } else {
                "CardOnly"
            };
            let real = format!("/storage/1234-ABCD/{folder}/CON.txt");
            let wrong = format!("/storage/1234-ABCD/{folder}/_CON.txt");
            assert_eq!(
                phone.file(&real).as_deref(),
                Some(&b"card console file"[..]),
                "{at}: CON.txt not restored under its real name; had {wrong}: {:?}",
                phone.file(&wrong)
            );
            assert!(
                phone.file(&wrong).is_none(),
                "{at}: _CON.txt was restored too"
            );
        }
    }
}

#[test]
fn drill_read_export_and_rename_old_backups() {
    for release in RELEASES {
        let at = format!("{release} plain");
        let (_dir, parent, root) = copy_sample(release, "plain");
        // The sample's made-up installer is not a real zip, which drill checks an app installer
        // to be; leave the app out of the temporary copy so the old files and personal data
        // are tested.
        fs::remove_dir_all(root.join("apps")).unwrap();
        update_sums(&root, &[], &[], &quiet).unwrap();
        let said = drill(&root, 1, &quiet).unwrap_or_else(|e| panic!("{at}: drill: {e}"));
        assert!(said.starts_with("Test restore passed."), "{at}: {said}");

        let said = match export(&root, &quiet) {
            Ok(said) => said,
            Err(e) => {
                let said = e.to_string();
                assert!(said.starts_with("Exported "), "{at}: export: {said}");
                said
            }
        };
        assert!(said.starts_with("Exported "), "{at}: {said}");
        for name in [
            "contacts.csv",
            "contacts.html",
            "calls.csv",
            "calls.html",
            "messages.csv",
            "messages.html",
            "messages.txt",
            "calendar.ics",
        ] {
            assert!(
                root.join("exports").join(name).is_file(),
                "{at}: export missing {name}"
            );
        }
        let renamed = rename_backup(&root, "Old phone renamed")
            .unwrap_or_else(|e| panic!("{at}: rename: {e}"));
        assert_eq!(renamed, parent.join("Old phone renamed"), "{at}");
        assert!(!root.exists(), "{at}: old folder still there");
        assert_eq!(saved_backups(&parent).len(), 1, "{at}: listed after rename");
    }
}

#[test]
fn read_page_shows_latest_and_older_version_of_old_backups() {
    let _one = password_guard();
    for release in RELEASES {
        let at = format!("{release} password-all");
        let (_dir, _parent, root) = copy_sample(release, "password-all");
        unlock(&root, "pw").unwrap();
        let _keys = Unlocked(root.clone());
        let latest = book_as_of(&root, None).unwrap_or_else(|e| panic!("{at}: latest: {e}"));
        assert!(latest.note.is_none(), "{at}: note {:?}", latest.note);
        assert!(
            latest.contacts.iter().any(|c| c[0] == "Ann Lee"),
            "{at}: contacts {:?}",
            latest.contacts
        );
        assert_eq!(latest.calls.len(), 1, "{at}: calls");
        assert_eq!(latest.events.len(), 1, "{at}: events");
        let texts: String = latest
            .threads
            .iter()
            .flat_map(|t| t.messages.iter())
            .map(|m| m.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(texts.contains("Hello there"), "{at}: {texts}");
        assert!(
            texts.contains("After the password"),
            "{at}: latest text missing: {texts}"
        );
        assert!(texts.contains("A tiny picture"), "{at}: {texts}");
        let picture = latest
            .threads
            .iter()
            .flat_map(|t| t.messages.iter())
            .flat_map(|m| m.files.iter())
            .find(|(name, _)| name == "tiny.jpg")
            .unwrap_or_else(|| panic!("{at}: picture file not listed"));
        assert!(
            picture.1.as_deref().is_some_and(|p| p.is_file()),
            "{at}: picture file missing"
        );

        let first = runs(&root)[0].name.clone();
        let older = book_as_of(&root, Some(&first)).unwrap_or_else(|e| panic!("{at}: older: {e}"));
        let old_texts: String = older
            .threads
            .iter()
            .flat_map(|t| t.messages.iter())
            .map(|m| m.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(old_texts.contains("Hello there"), "{at}: {old_texts}");
        assert!(
            !old_texts.contains("After the password"),
            "{at}: older version had a later text: {old_texts}"
        );
    }
}

fn fresh_new_backup(extra: &str) -> (TempDir, PathBuf) {
    let dir = folder();
    let phone = FakePhone::new();
    phone.put("/sdcard/Notes/new.txt", extra);
    let root = back_up(&phone, dir.path());
    (dir, root)
}

#[test]
fn merge_old_and_new_backups_both_ways() {
    for release in RELEASES {
        let at = format!("{release} plain");
        // Old into new.
        let (_old_dir, _old_parent, old_root) = copy_sample(release, "plain");
        let (_new_dir, new_root) = fresh_new_backup("from the new backup");
        let said = merge_backups(&old_root, &new_root, &quiet)
            .unwrap_or_else(|e| panic!("{at} old into new: {e}"));
        assert!(said.starts_with("Copied "), "{at} old into new: {said}");
        assert_eq!(
            read_file(&new_root.join("files/DCIM/photo.jpg"))
                .unwrap()
                .as_slice(),
            b"photo one edited",
            "{at} old into new"
        );
        assert!(
            new_root.join("files/Notes/new.txt").is_file(),
            "{at} new file lost"
        );
        assert_verify_clean(&new_root, &format!("{at} old into new"));
        assert_verify_clean(&old_root, &format!("{at} old source"));

        // New into old.
        let (_old_dir, _old_parent, old_root) = copy_sample(release, "plain");
        let (_new_dir, new_root) = fresh_new_backup("from the new backup");
        let said = merge_backups(&new_root, &old_root, &quiet)
            .unwrap_or_else(|e| panic!("{at} new into old: {e}"));
        assert!(said.starts_with("Copied "), "{at} new into old: {said}");
        assert_eq!(
            read_file(&old_root.join("files/Notes/new.txt"))
                .unwrap()
                .as_slice(),
            b"from the new backup",
            "{at} new into old"
        );
        assert_verify_clean(&old_root, &format!("{at} new into old"));
    }
}

#[test]
fn merge_old_plain_backup_into_password_backup_keeps_it_protected() {
    let _one = password_guard();
    for release in RELEASES {
        let at = format!("{release} plain");
        let (_old_dir, _old_parent, old_root) = copy_sample(release, "plain");
        let (_new_dir, new_root) = fresh_new_backup("from the protected backup");
        set_password(&new_root, "pw", Scope::All).unwrap();
        unlock(&new_root, "pw").unwrap();
        protect(&new_root, &quiet).unwrap();
        let _keys = Unlocked(new_root.clone());
        let said = merge_backups(&old_root, &new_root, &quiet)
            .unwrap_or_else(|e| panic!("{at} into password: {e}"));
        assert!(said.starts_with("Copied "), "{at}: {said}");
        let sealed = new_root.join("files/DCIM/photo.jpg.pbenc");
        assert!(sealed.is_file(), "{at}: merged photo not sealed");
        assert!(
            !new_root.join("files/DCIM/photo.jpg").exists(),
            "{at}: plain photo left"
        );
        assert_eq!(
            read_file(&sealed).unwrap().as_slice(),
            b"photo one edited",
            "{at}: merged photo contents"
        );
        assert_verify_clean(&new_root, &format!("{at} into password"));
    }
}

#[test]
fn old_backups_are_accepted_for_deleting() {
    for release in RELEASES {
        for sample in [
            "plain",
            "used",
            "password-all",
            "password-data",
            "changed-password",
            "half-protected",
            "cut-off",
        ] {
            let at = format!("{release} {sample}");
            let (_dir, parent, root) = copy_sample(release, sample);
            assert!(root.is_dir(), "{at}: backup folder missing");
            assert_eq!(
                saved_backups(&parent).len(),
                1,
                "{at}: not accepted as a backup"
            );
            #[cfg(target_os = "linux")]
            {
                use phone_backup::disk::with_home_trash;
                use std::os::unix::fs::MetadataExt;
                let home_dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
                let home = home_dir.path().join("Trash");
                let real = root.canonicalize().unwrap();
                let drive = |p: &Path| fs::metadata(p).unwrap().dev();
                let same_drive = drive(&real) == drive(home_dir.path());
                if same_drive {
                    let said = with_home_trash(&home, || delete_backup(&real)).unwrap();
                    assert!(said.starts_with("Moved "), "{at}: {said}");
                    assert!(!root.exists(), "{at}: still there after delete");
                }
            }
        }
    }
    for (release, sample) in FILE_TRANSFER_SAMPLES {
        let at = format!("{release} {sample}");
        let (_dir, parent, _root) = copy_sample(release, sample);
        assert_eq!(
            saved_backups(&parent).len(),
            1,
            "{at}: not accepted as a backup"
        );
    }
}

#[test]
fn find_copies_and_delete_one_in_old_backups() {
    for release in RELEASES {
        let at = format!("{release} plain");
        let (_dir, _parent, root) = copy_sample(release, "plain");
        let (groups, unread) = duplicates(&root, &|_| {}).unwrap();
        assert!(
            unread.as_deref().is_none_or(|n| n.contains("case.jpg")),
            "{at}: unread {unread:?}"
        );
        let group = groups
            .iter()
            .find(|g| {
                g.iter().any(|(p, _)| p.ends_with("same-one.bin"))
                    && g.iter().any(|(p, _)| p.ends_with("same-two.bin"))
            })
            .unwrap_or_else(|| panic!("{at}: duplicate pair not found: {groups:?}"));
        assert_eq!(group.len(), 2, "{at}: {group:?}");
        let keep = group[0].clone();
        let delete = group[1].clone();
        let said = delete_copies(&root, &[(delete.0.clone(), delete.1, keep.0.clone())])
            .unwrap_or_else(|e| panic!("{at}: delete copy: {e}"));
        assert!(said.starts_with("Deleted 1 copy"), "{at}: {said}");
        assert!(!delete.0.exists(), "{at}: deleted copy still there");
        assert!(keep.0.is_file(), "{at}: kept copy gone");
        assert_verify_clean(&root, &at);
    }
}

#[test]
fn heic_to_jpg_sees_the_jpg_already_in_old_used_and_makes_one_for_plain() {
    for release in RELEASES {
        let at = format!("{release} used");
        let (_dir, _parent, root) = copy_sample(release, "used");
        let heic = root.join("files/DCIM/tiny.heic");
        let jpg = root.join("jpg/files/DCIM/tiny.jpg");
        assert!(jpg.is_file(), "{at}: old jpg missing");
        let time = fs::metadata(&heic).unwrap().modified().unwrap();
        fs::File::options()
            .write(true)
            .open(&jpg)
            .unwrap()
            .set_modified(time)
            .unwrap();
        let said = heic_to_jpg(&root, &|_| {}).unwrap_or_else(|e| panic!("{at}: {e}"));
        assert!(
            said.starts_with(
                "Saved 0 files as JPG in the backup's jpg folder. 1 file was converted before."
            ),
            "{at}: did not see the old JPG: {said}"
        );

        let at = format!("{release} plain");
        let (_dir, _parent, root) = copy_sample(release, "plain");
        let said = heic_to_jpg(&root, &|_| {}).unwrap_or_else(|e| panic!("{at}: {e}"));
        assert!(said.starts_with("Saved 1 file as JPG"), "{at}: {said}");
        assert!(
            root.join("jpg/files/DCIM/tiny.jpg").is_file(),
            "{at}: jpg not saved"
        );
        let again = heic_to_jpg(&root, &|_| {}).unwrap_or_else(|e| panic!("{at}: second: {e}"));
        assert!(
            again.starts_with(
                "Saved 0 files as JPG in the backup's jpg folder. 1 file was converted before."
            ),
            "{at}: converted twice: {again}"
        );
    }
}

#[test]
fn fix_contacts_and_undo_on_old_used() {
    for release in RELEASES {
        let at = format!("{release} used");
        let (_dir, _parent, root) = copy_sample(release, "used");
        let merged = root.join("data/contacts-merged.vcf");
        assert!(merged.is_file(), "{at}: old merged file missing");
        let original = fs::read(root.join("data/contacts.vcf")).unwrap();
        let undone = unmerge_contacts(&root).unwrap_or_else(|e| panic!("{at}: undo: {e}"));
        assert!(undone.starts_with("Removed "), "{at}: {undone}");
        assert!(!merged.exists(), "{at}: merged still there after undo");
        assert_eq!(
            fs::read(root.join("data/contacts.vcf")).unwrap(),
            original,
            "{at}"
        );

        let said = merge_contacts(&root).unwrap_or_else(|e| panic!("{at}: fix contacts: {e}"));
        assert!(said.starts_with("Merged "), "{at}: {said}");
        let text = fs::read_to_string(&merged).unwrap();
        assert!(
            text.contains("FN:Ann Lee") && text.contains("FN:Bob Ray"),
            "{at}: {text}"
        );
        assert_eq!(
            fs::read(root.join("data/contacts.vcf")).unwrap(),
            original,
            "{at}"
        );
    }
}

#[test]
fn prune_old_backup_and_estimate_what_it_holds() {
    let _one = password_guard();
    for release in RELEASES {
        let at = format!("{release} plain");
        let (_dir, _parent, root) = copy_sample(release, "plain");
        let before = runs(&root).len();
        assert_eq!(before, 3, "{at}: runs before prune");
        assert_eq!(prune(&root, Some(2), None).unwrap(), 1, "{at}: prune");
        assert_eq!(runs(&root).len(), 2, "{at}: runs after prune");
        assert_verify_clean(&root, &at);

        let held = held_files(&root).unwrap();
        assert_eq!(held.len(), 11, "{at}: held files {held:?}");
        assert_eq!(
            held.get("DCIM/photo.jpg")
                .map(|s| s.iter().copied().collect::<Vec<_>>()),
            Some(vec![16]),
            "{at}: held photo"
        );
        assert_eq!(
            held.get("Documents/a:b.txt")
                .map(|s| s.iter().copied().collect::<Vec<_>>()),
            Some(vec![10]),
            "{at}: held colon file"
        );
        assert_eq!(held_apps(&root).unwrap(), 19, "{at}: held apps");

        let at = format!("{release} password-all");
        let (_dir, _parent, root) = copy_sample(release, "password-all");
        unlock(&root, "pw").unwrap();
        let _keys = Unlocked(root.clone());
        let held = held_files(&root).unwrap();
        assert_eq!(held.len(), 12, "{at}: held files {held:?}");
        assert_eq!(
            held.get("Documents/after-password.txt")
                .map(|s| s.iter().copied().collect::<Vec<_>>()),
            Some(vec![21]),
            "{at}: held after-password"
        );
        assert_eq!(held_apps(&root).unwrap(), 19, "{at}: held apps");
    }
}

fn phone_with_backup_files(root: &Path) -> FakePhone {
    let phone = FakePhone::new();
    for (rel, bytes) in plain_backup_files() {
        let remote = match rel.as_str() {
            "files/DCIM/case (2).jpg" => "/sdcard/DCIM/case.jpg".to_string(),
            "files/Documents/a_b.txt" => "/sdcard/Documents/a:b.txt".to_string(),
            "sdcard_1234-ABCD/Pictures/card.jpg" => {
                "/storage/1234-ABCD/Pictures/card.jpg".to_string()
            }
            _ => match rel.strip_prefix("files/") {
                Some(rest) => format!("/sdcard/{rest}"),
                None => continue,
            },
        };
        let at = stored_mtime(root, &rel).unwrap_or(TIME + 120);
        phone.put_at(&remote, bytes, at);
    }
    phone
}

#[test]
fn free_up_space_frees_same_files_and_keeps_a_changed_one_in_old_backups() {
    for release in RELEASES {
        let at = format!("{release} plain");
        let all_phone_paths = [
            "/sdcard/DCIM/Case.jpg",
            "/sdcard/DCIM/case.jpg",
            "/sdcard/DCIM/photo.jpg",
            "/sdcard/DCIM/tiny.heic",
            "/sdcard/Documents/a:b.txt",
            "/sdcard/Documents/added.txt",
            "/sdcard/Documents/note.txt",
            "/sdcard/Documents/same-two.bin",
            "/sdcard/Download/data.bin",
            "/sdcard/Download/remove-me.bin",
            "/sdcard/Download/same-one.bin",
            "/storage/1234-ABCD/Pictures/card.jpg",
        ];
        for changed in [false, true] {
            let (_dir, _parent, root) = copy_sample(release, "plain");
            let phone = phone_with_backup_files(&root);
            assert_eq!(phone.paths(), all_phone_paths, "{at}: phone files");
            if changed {
                phone.put("/sdcard/DCIM/photo.jpg", "PHOTO one edited");
            }
            let chosen: HashSet<PathBuf> = backup_files(&root, None)
                .unwrap()
                .into_iter()
                .map(|f| f.0)
                .collect();
            let wanted = chosen_on_phone(&root, &chosen).unwrap();
            let (matched, left) = match_on_phone(&phone, &root, &wanted).unwrap();
            let mut matched_paths: Vec<String> =
                matched.iter().map(|(path, ..)| path.clone()).collect();
            matched_paths.sort();
            let expected_matched: Vec<&str> = all_phone_paths
                .iter()
                .copied()
                .filter(|p| *p != "/sdcard/DCIM/case.jpg")
                .filter(|p| !changed || *p != "/sdcard/DCIM/photo.jpg")
                .collect();
            assert_eq!(matched_paths, expected_matched, "{at}: matched");
            assert_eq!(left, usize::from(changed), "{at}: left count");
            let said = delete_from_phone(&phone, &root, &matched)
                .unwrap_or_else(|e| panic!("{at}: delete: {e}"));
            assert!(said.starts_with("Deleted "), "{at}: {said}");
            assert_eq!(
                phone.file("/sdcard/DCIM/case.jpg").as_deref(),
                Some(&b"lower case photo"[..]),
                "{at}: the case twin"
            );
            if changed {
                assert_eq!(
                    phone.paths(),
                    ["/sdcard/DCIM/case.jpg", "/sdcard/DCIM/photo.jpg"],
                    "{at}: {said}"
                );
                assert_eq!(
                    phone.file("/sdcard/DCIM/photo.jpg").as_deref(),
                    Some(&b"PHOTO one edited"[..]),
                    "{at}"
                );
            } else {
                assert_eq!(
                    phone.paths(),
                    ["/sdcard/DCIM/case.jpg"],
                    "{at}: left {:?}",
                    phone.paths()
                );
            }
        }
    }
}

#[test]
fn old_archives_open_with_the_right_password_verify_and_restore() {
    for release in RELEASES {
        let dir = folder();
        let plain_zip = copy_file(&data_dir().join(release).join("archive.zip"), dir.path());
        let out = dir.path().join("opened-plain");
        fs::create_dir_all(&out).unwrap();
        let at = format!("{release} archive.zip");
        assert!(
            !archive_has_password(&plain_zip).unwrap(),
            "{at}: says it has a password"
        );
        let opened = open_archive(&plain_zip, &out, None, &say, &|| false)
            .unwrap_or_else(|e| panic!("{at}: {e}"));
        assert_verify_clean(&opened.folder, &at);
        let phone = FakePhone::new();
        phone.put("/storage/1234-ABCD/.on-phone", "");
        let (said, failed) = restore_version(
            &phone,
            "Pixel",
            &opened.folder,
            files_only(),
            None,
            None,
            false,
            &quiet,
        )
        .unwrap_or_else(|e| panic!("{at}: restore: {e}"));
        assert_eq!(failed, 1, "{at}: {said}");
        assert_eq!(
            phone.file("/sdcard/DCIM/photo.jpg").as_deref(),
            Some(&b"photo one edited"[..]),
            "{at}: restored photo"
        );

        let at = format!("{release} archive-password.zip");
        let zip = copy_file(
            &data_dir().join(release).join("archive-password.zip"),
            dir.path(),
        );
        assert!(archive_has_password(&zip).unwrap(), "{at}: not encrypted");
        let no_pw_out = dir.path().join("opened-none");
        fs::create_dir_all(&no_pw_out).unwrap();
        assert!(
            open_archive(&zip, &no_pw_out, None, &say, &|| false).is_err(),
            "{at}: opened without a password"
        );
        let wrong_out = dir.path().join("opened-wrong");
        fs::create_dir_all(&wrong_out).unwrap();
        assert!(
            open_archive(&zip, &wrong_out, Some("wrong"), &say, &|| false).is_err(),
            "{at}: opened with a wrong password"
        );
        let right_out = dir.path().join("opened-right");
        fs::create_dir_all(&right_out).unwrap();
        let opened = open_archive(&zip, &right_out, Some("pw"), &say, &|| false)
            .unwrap_or_else(|e| panic!("{at}: right password: {e}"));
        assert_verify_clean(&opened.folder, &at);
        let phone = FakePhone::new();
        phone.put("/storage/1234-ABCD/.on-phone", "");
        let (said, failed) = restore_version(
            &phone,
            "Pixel",
            &opened.folder,
            files_only(),
            None,
            None,
            false,
            &quiet,
        )
        .unwrap_or_else(|e| panic!("{at}: restore: {e}"));
        assert_eq!(failed, 1, "{at}: {said}");
        assert_eq!(
            phone.file("/sdcard/DCIM/photo.jpg").as_deref(),
            Some(&b"photo one edited"[..]),
            "{at}: restored photo"
        );
    }
}

#[test]
fn save_a_new_archive_from_an_old_backup_and_open_it() {
    for release in RELEASES {
        let at = format!("{release} plain");
        let (_dir, _parent, root) = copy_sample(release, "plain");
        let out = folder();
        let zip = out.path().join("new.zip");
        let saved = save_archive(&root, &zip, None, &say, &|| false)
            .unwrap_or_else(|e| panic!("{at}: save: {e}"));
        assert!(saved.starts_with("Saved "), "{at}: {saved}");
        let unpack = out.path().join("unpacked");
        fs::create_dir_all(&unpack).unwrap();
        let opened = open_archive(&zip, &unpack, None, &say, &|| false)
            .unwrap_or_else(|e| panic!("{at}: open: {e}"));
        assert_verify_clean(&opened.folder, &at);
        assert_eq!(
            read_file(&opened.folder.join("files/DCIM/photo.jpg"))
                .unwrap()
                .as_slice(),
            b"photo one edited",
            "{at}: opened archive photo"
        );
    }
}

#[test]
fn cut_off_old_backup_is_finished_and_run_one_is_kept() {
    for release in RELEASES {
        let at = format!("{release} cut-off");
        let (_dir, parent, root) = copy_sample(release, "cut-off");
        let before = runs(&root);
        assert_eq!(before.len(), 2, "{at}: runs before");
        assert!(!before[1].finished, "{at}: second run finished");
        let run_one_files: Vec<(String, Vec<u8>)> = plain_backup_files()
            .into_iter()
            .filter(|(path, _)| path != "files/Documents/added.txt")
            .map(|(path, bytes)| match path.as_str() {
                "files/DCIM/photo.jpg" => (path, b"photo one".to_vec()),
                _ => (path, bytes),
            })
            .collect();
        let added: Vec<&str> = before[0].added.iter().map(|(p, _)| p.as_str()).collect();
        let expected: Vec<&str> = run_one_files.iter().map(|(p, _)| p.as_str()).collect();
        assert_eq!(added, expected, "{at}: run one added files");
        let phone = maker_phone(&root, "cut-off");
        let summary = adb_backup(&phone, "Pixel", &parent, Pick::default(), &quiet)
            .unwrap_or_else(|e| panic!("{at}: backup: {e}"));
        assert_eq!(summary.root, root, "{at}: started another folder");
        assert!(
            summary.errors.is_empty(),
            "{at}: errors {:?}",
            summary.errors
        );
        let after = runs(&root);
        assert_eq!(after.len(), 3, "{at}: runs after");
        assert_eq!(&after[..2], &before[..], "{at}: earlier runs changed");
        assert!(after[2].finished, "{at}: new run not finished");
        assert!(after[2].seq > after[1].seq, "{at}: sequence");
        assert!(
            after[2]
                .added
                .iter()
                .any(|(p, _)| p.as_str() == "files/Documents/added.txt"),
            "{at}: added.txt not copied: {:?}",
            after[2].added
        );
        for (path, bytes) in run_one_files {
            let local = file_as_of(&root, Some(&before[0].name), &path)
                .unwrap_or_else(|e| panic!("{at}: as of run one {path}: {e}"))
                .unwrap_or_else(|| panic!("{at}: run one file lost: {path}"));
            assert_eq!(
                read_file(&local).unwrap().as_slice(),
                bytes.as_slice(),
                "{at}: run one contents of {path} changed"
            );
        }
        assert_verify_clean(&root, &at);
    }
}

#[test]
fn unlocking_old_backup_when_lists_cannot_be_signed_leaves_password_file_unsigned() {
    let _one = password_guard();
    for release in OLD_UNSIGNED_RELEASES {
        let at = format!("{release} password-data lists cannot be signed");
        let (_dir, _parent, root) = copy_sample(release, "password-data");
        let sig = root.join("checksums.sig");
        fs::create_dir(&sig).unwrap();
        unlock(&root, "pw").unwrap_or_else(|e| panic!("{at}: unlock: {e}"));
        let _keys = Unlocked(root.clone());
        let text = fs::read_to_string(root.join(LOCK)).unwrap();
        let json: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert!(
            json["version"] == 1 && json.get("sig").is_none(),
            "{at}: the password file was saved signed while the lists could not be signed: {text}"
        );
        fs::remove_dir(&sig).unwrap();
        forget(&root);
        unlock(&root, "pw").unwrap_or_else(|e| panic!("{at}: second unlock: {e}"));
        assert_verify_clean(&root, &at);
    }
}

fn password_lock_json(root: &Path) -> serde_json::Value {
    serde_json::from_str(&fs::read_to_string(root.join(LOCK)).unwrap()).unwrap()
}

#[test]
fn changing_password_of_old_backup_when_lists_cannot_be_signed_keeps_it_opening() {
    let _one = password_guard();
    for release in OLD_UNSIGNED_RELEASES {
        let at = format!("{release} password-data change password lists blocked");
        let (_dir, _parent, root) = copy_sample(release, "password-data");
        let sig = root.join("checksums.sig");
        fs::create_dir(&sig).unwrap();
        unlock(&root, "pw").unwrap_or_else(|e| panic!("{at}: unlock: {e}"));
        let _keys = Unlocked(root.clone());

        change_password(&root, "new pw").unwrap_or_else(|e| panic!("{at}: change password: {e}"));

        let json = password_lock_json(&root);
        assert_eq!(json["version"], 1, "{at}: {json}");
        assert!(json["sig"].is_null(), "{at}: {json}");
        assert_eq!(json["key"].as_str().unwrap().len(), 120, "{at}: {json}");

        fs::remove_dir(&sig).unwrap();
        forget(&root);
        unlock(&root, "new pw").unwrap_or_else(|e| panic!("{at}: unlock new pw: {e}"));
        let json = password_lock_json(&root);
        assert_eq!(json["version"], 2, "{at}: {json}");
        assert!(json["sig"].is_string(), "{at}: {json}");
        assert_verify_clean(&root, &at);
    }
}

#[test]
fn changing_scope_of_old_backup_when_lists_cannot_be_signed_keeps_it_opening() {
    let _one = password_guard();
    for release in OLD_UNSIGNED_RELEASES {
        let at = format!("{release} password-data scope lists blocked");
        let (_dir, _parent, root) = copy_sample(release, "password-data");
        let sig = root.join("checksums.sig");
        fs::create_dir(&sig).unwrap();
        unlock(&root, "pw").unwrap_or_else(|e| panic!("{at}: unlock: {e}"));
        let _keys = Unlocked(root.clone());

        set_scope(&root, Scope::All).unwrap_or_else(|e| panic!("{at}: set scope: {e}"));

        let json = password_lock_json(&root);
        assert_eq!(json["version"], 1, "{at}: {json}");
        assert!(json["sig"].is_null(), "{at}: {json}");
        assert_eq!(json["key"].as_str().unwrap().len(), 120, "{at}: {json}");
        assert_eq!(json["scope"], "all", "{at}: {json}");
        assert_eq!(json["unfinished"], "protect", "{at}: {json}");

        fs::remove_dir(&sig).unwrap();
        forget(&root);
        unlock(&root, "pw").unwrap_or_else(|e| panic!("{at}: unlock again: {e}"));
        let json = password_lock_json(&root);
        assert_eq!(json["version"], 2, "{at}: {json}");
        assert!(json["sig"].is_string(), "{at}: {json}");
        protect(&root, &quiet).unwrap_or_else(|e| panic!("{at}: finish protect: {e}"));
        assert_verify_clean(&root, &at);
    }
}

#[test]
fn making_recovery_key_for_old_backup_when_lists_cannot_be_signed_keeps_it_opening() {
    let _one = password_guard();
    for release in OLD_UNSIGNED_RELEASES {
        let at = format!("{release} password-data make recovery lists blocked");
        let (_dir, _parent, root) = copy_sample(release, "password-data");
        let sig = root.join("checksums.sig");
        fs::create_dir(&sig).unwrap();
        unlock(&root, "pw").unwrap_or_else(|e| panic!("{at}: unlock: {e}"));
        let _keys = Unlocked(root.clone());

        let text = make_recovery(&root).unwrap_or_else(|e| panic!("{at}: make recovery: {e}"));

        let json = password_lock_json(&root);
        assert_eq!(json["version"], 1, "{at}: {json}");
        assert!(json["sig"].is_null(), "{at}: {json}");
        assert_eq!(json["key"].as_str().unwrap().len(), 120, "{at}: {json}");
        assert_eq!(
            json["recovery"].as_str().unwrap().len(),
            120,
            "{at}: {json}"
        );

        fs::remove_dir(&sig).unwrap();
        forget(&root);
        unlock_with_recovery(&root, &text).unwrap_or_else(|e| panic!("{at}: recovery open: {e}"));
        let json = password_lock_json(&root);
        assert_eq!(json["version"], 1, "{at}: {json}");
        assert!(json["sig"].is_null(), "{at}: {json}");

        forget(&root);
        unlock(&root, "pw").unwrap_or_else(|e| panic!("{at}: unlock pw: {e}"));
        let text = make_recovery(&root).unwrap_or_else(|e| panic!("{at}: remake recovery: {e}"));
        let json = password_lock_json(&root);
        assert_eq!(json["version"], 2, "{at}: {json}");
        assert!(json["sig"].is_string(), "{at}: {json}");

        forget(&root);
        unlock_with_recovery(&root, &text)
            .unwrap_or_else(|e| panic!("{at}: new recovery open: {e}"));
        assert_verify_clean(&root, &at);
    }
}

#[test]
fn unlocking_old_backup_with_recovery_key_when_lists_cannot_be_signed_stays_unsigned() {
    let _one = password_guard();
    for release in OLD_UNSIGNED_RELEASES {
        let at = format!("{release} password-all recovery unlock lists blocked");
        let (_dir, _parent, root) = copy_sample(release, "password-all");
        let key = fs::read_to_string(data_dir().join(release).join("recovery-key.txt")).unwrap();
        let sig = root.join("checksums.sig");
        fs::create_dir(&sig).unwrap();
        let before = fs::read(root.join(LOCK)).unwrap();

        unlock_with_recovery(&root, key.trim())
            .unwrap_or_else(|e| panic!("{at}: unlock recovery: {e}"));
        let _keys = Unlocked(root.clone());

        let json = password_lock_json(&root);
        assert_eq!(json["version"], 1, "{at}: {json}");
        assert!(json["sig"].is_null(), "{at}: {json}");
        assert_eq!(json["key"].as_str().unwrap().len(), 120, "{at}: {json}");
        assert_eq!(
            json["recovery"].as_str().unwrap().len(),
            120,
            "{at}: {json}"
        );

        fs::remove_dir(&sig).unwrap();
        forget(&root);
        unlock_with_recovery(&root, key.trim())
            .unwrap_or_else(|e| panic!("{at}: second unlock recovery: {e}"));
        let json = password_lock_json(&root);
        assert_eq!(json["version"], 1, "{at}: {json}");
        assert!(json["sig"].is_null(), "{at}: {json}");
        assert_eq!(fs::read(root.join(LOCK)).unwrap(), before, "{at}");

        change_password(&root, "new pw").unwrap_or_else(|e| panic!("{at}: change password: {e}"));
        let json = password_lock_json(&root);
        assert_eq!(json["version"], 2, "{at}: {json}");
        assert!(json["sig"].is_string(), "{at}: {json}");
        assert_verify_clean(&root, &at);
    }
}

#[test]
fn password_file_crash_cases_from_old_backups() {
    let _one = password_guard();
    for release in RELEASES {
        // The main password file missing, with its .bak copy there.
        let at = format!("{release} password-all main missing");
        let (_dir, _parent, root) = copy_sample(release, "password-all");
        fs::remove_file(root.join(LOCK)).unwrap();
        unlock(&root, "pw").unwrap_or_else(|e| panic!("{at}: unlock via .bak: {e}"));
        let _keys = Unlocked(root.clone());
        assert_verify_clean(&root, &at);
        drop(_keys);

        // A .bak from before the last change.
        let at = format!("{release} password-all stale .bak");
        let (_dir, _parent, root) = copy_sample(release, "password-all");
        unlock(&root, "pw").unwrap();
        let old_bak = fs::read(root.join(LOCK_COPY)).unwrap();
        change_password(&root, "new pw").unwrap();
        fs::write(root.join(LOCK_COPY), &old_bak).unwrap();
        forget(&root);
        assert!(
            unlock(&root, "pw").is_err(),
            "{at}: old password opened the main file"
        );
        unlock(&root, "new pw").unwrap_or_else(|e| panic!("{at}: new password: {e}"));
        assert_verify_clean(&root, &at);
        forget(&root);
        fs::remove_file(root.join(LOCK)).unwrap();
        unlock(&root, "pw").unwrap_or_else(|e| panic!("{at}: old .bak should open: {e}"));
        assert_verify_clean(&root, &at);
        drop(Unlocked(root.clone()));
    }

    for release in OLD_UNSIGNED_RELEASES {
        // A missing checksums.sig while the old password file is still unsigned.
        let at = format!("{release} password-all unsigned lists");
        let (_dir, _parent, root) = copy_sample(release, "password-all");
        let lock = fs::read_to_string(root.join(LOCK)).unwrap();
        let json: serde_json::Value = serde_json::from_str(&lock).unwrap();
        assert_eq!(
            json["version"], 1,
            "{at}: expected an unsigned old password file"
        );
        assert!(json.get("sig").is_none(), "{at}: expected no signature");
        let _ = fs::remove_file(root.join("checksums.sig"));
        unlock(&root, "pw").unwrap_or_else(|e| panic!("{at}: unlock: {e}"));
        assert_verify_clean(&root, &at);
        let _keys = Unlocked(root.clone());
        forget(&root);
        unlock(&root, "pw").unwrap();
        assert_verify_clean(&root, &at);

        // The state after a first unlock cut off before the lists were signed.
        let at = format!("{release} password-data first unlock cut off");
        let (_dir, _parent, root) = copy_sample(release, "password-data");
        unlock(&root, "pw").unwrap();
        let _keys = Unlocked(root.clone());
        let sig_file = root.join("checksums.sig");
        assert!(
            sig_file.is_file(),
            "{at}: today's unlock did not sign the lists"
        );
        fs::remove_file(&sig_file).unwrap();
        forget(&root);
        unlock(&root, "pw").unwrap();
        let warning = verify(&root, &quiet);
        assert!(
            matches!(&warning, Err(e) if e.contains("The checksum file was changed")),
            "{at}: the already signed password file with unsigned lists must still warn, said {warning:?}"
        );
    }
}

/// Copies 2.1.2's `plain`, `used`, `password-all` and `file-transfer` samples into the folder
/// named by `PB_GOING_BACK_OUT` and has today's code go on with each, for 2.1.2 to read them.
#[test]
#[ignore = "makes the going-back samples: set PB_GOING_BACK_OUT"]
fn make_going_back_samples() {
    let Some(out) = std::env::var_os("PB_GOING_BACK_OUT") else {
        return;
    };
    let out = PathBuf::from(out);
    fs::create_dir_all(&out).unwrap();
    for sample in ["plain", "used", "password-all"] {
        let dest = out.join(sample);
        assert!(!dest.exists(), "{} is there already", dest.display());
        fs::create_dir_all(&dest).unwrap();
        copy_tree(&data_dir().join("v2.1.2").join(sample), &dest);
        let root = only_dir(&dest);
        let phone = maker_phone(&root, sample);
        set_phone_tag(&phone, &root);
        change_note_on_phone(&phone, &root);
        if sample == "password-all" {
            unlock(&root, "pw").unwrap();
        }
        let _keys = Unlocked(root.clone());
        let summary = adb_backup(&phone, "Pixel", &dest, Pick::default(), &quiet)
            .unwrap_or_else(|e| panic!("{sample}: backup: {e}"));
        assert_eq!(summary.root, root, "{sample}: started another folder");
        assert!(
            summary.errors.is_empty(),
            "{sample}: errors {:?}",
            summary.errors
        );
    }
    {
        let dest = out.join("file-transfer");
        assert!(!dest.exists(), "{} is there already", dest.display());
        fs::create_dir_all(&dest).unwrap();
        copy_tree(&data_dir().join("v2.1.2").join("file-transfer"), &dest);
        let root = only_dir(&dest);
        let tag = sample_phone_tag(&root).unwrap();
        let phone = FakeMtp::new(&["Internal shared storage", "SD card"]);
        phone.put(
            0,
            &[
                (".phone-backup-id", &tag),
                ("DCIM/phone.jpg", "phone photo"),
                ("Documents/note.txt", "phone note"),
            ],
        );
        phone.put(
            1,
            &[
                ("CardDocs/CON.txt", "card console file"),
                ("CardDocs/card.txt", "card note edited today"),
                ("CardDocs/added.txt", "added on the card"),
                ("CardDocs/today.txt", "new on the card"),
            ],
        );
        for (storage, remote, local) in [
            (0, "DCIM/phone.jpg", "files/DCIM/phone.jpg"),
            (0, "Documents/note.txt", "files/Documents/note.txt"),
            (1, "CardDocs/CON.txt", "storage_SD card/CardDocs/_CON.txt"),
            (
                1,
                "CardDocs/added.txt",
                "storage_SD card/CardDocs/added.txt",
            ),
        ] {
            if let Some(mtime) = stored_mtime(&root, local) {
                set_mtime(&phone.storage(storage).join(remote), mtime);
            }
        }
        if let Some(mtime) = stored_mtime(&root, "storage_SD card/CardDocs/card.txt") {
            set_mtime(&phone.storage(1).join("CardDocs/card.txt"), mtime + 60);
        }
        let summary = mtp_backup(&dest, &files_only(), &quiet)
            .unwrap_or_else(|e| panic!("file-transfer: backup: {e}"));
        assert_eq!(summary.root, root, "file-transfer: started another folder");
        assert!(
            summary.errors.is_empty(),
            "file-transfer: errors {:?}",
            summary.errors
        );
    }
}
