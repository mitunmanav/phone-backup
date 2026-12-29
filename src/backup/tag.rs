//! The random ID Phone Backup keeps in a small hidden file on each phone, and in that phone's
//! backup folder. Over File transfer, Android 10 and later give each phone a random serial
//! number that is not the one USB debugging gives, and older phones can give one that many
//! phones share. The ID keeps one phone's backups in one folder either way, and two phones'
//! backups apart.

use crate::backup::adb::{PHONE_ID, backup_folder_of};
use crate::backup::mtp::shared_serial;
use crate::disk::{self, BackupRel, BackupRoot, write_whole};
use crate::password::crypt;
use crate::phone::Device;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

/// The hidden file at the top of the phone's own storage that holds its ID.
pub const ON_PHONE: &str = ".phone-backup-id";

/// The file at the top of a backup folder that holds its phone's ID, then its model.
pub const PHONE_TAG: &str = "phone-tag.txt";

/// What a backup tells the user when it has saved the ID on the phone.
pub const SAVED_ON_PHONE: &str = "Phone Backup saved a small hidden file, .phone-backup-id, at the top of this phone's storage. It holds only a random number, which keeps this phone's backups together in one folder and apart from any other phone's.";

/// What a backup tells the user when the phone did not take the ID.
pub const NOT_ON_PHONE: &str = "The phone did not take Phone Backup's small ID file, so a backup of it in the other connection mode may go to a separate folder. Unlock the phone and back up again to try again.";

/// What a backup tells the user when it starts a new folder `root` beside `name`, which
/// another phone's backup holds.
pub(crate) fn another_phone(name: &str, root: &Path) -> String {
    format!(
        "Another phone with the same model and serial number is backed up in {name}, so this phone has its own folder, {}. A phone reset to its factory settings also counts as another phone.",
        root.file_name().unwrap_or_default().to_string_lossy()
    )
}

/// Asks the phone, over USB debugging, for the ID it holds.
pub(crate) const READ: &str = "if [ -f /sdcard/.phone-backup-id ]; then cat /sdcard/.phone-backup-id; echo; echo __pb_tag=1; else echo __pb_tag=0; fi";

/// Saves `tag` on the phone over USB debugging, then reads it back.
pub(crate) fn write_line(tag: &str) -> String {
    format!("echo {tag} > /sdcard/{ON_PHONE}; {READ}")
}

/// What the phone said to [`READ`]: Some(None) when it holds no ID, or a file that is not one;
/// None when the answer did not end as it should.
pub(crate) fn answer(said: &str) -> Option<Option<String>> {
    let said = said.trim_end();
    let (body, last) = said.rsplit_once('\n').unwrap_or(("", said));
    match last.trim() {
        "__pb_tag=0" => Some(None),
        "__pb_tag=1" => Some(valid(body)),
        _ => None,
    }
}

/// A new ID: 32 random hex digits.
pub(crate) fn new_tag() -> String {
    crate::password::hex(&crypt::random::<16>())
}

/// `text` as an ID, when it is one: 32 hex digits, around which spaces and line ends are left.
pub(crate) fn valid(text: &str) -> Option<String> {
    let t = text.trim();
    (t.len() == 32 && t.bytes().all(|b| b.is_ascii_hexdigit())).then(|| t.to_ascii_lowercase())
}

/// The backup folder a phone's backup goes into, and the ID that goes with it.
#[derive(Debug, PartialEq)]
pub(crate) struct Folder {
    pub root: PathBuf,
    /// The phone's ID: the one it holds, else its folder's, else a new one.
    pub tag: String,
    /// True when the phone does not hold `tag` yet.
    pub to_phone: bool,
}

/// The user's answer about one folder for one phone (its adb serial or MTP location id, model,
/// Android ID and ID file's value) in one job only.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FolderAnswer {
    pub phone: String,
    pub model: String,
    pub android_id: Option<String>,
    pub phone_id: Option<String>,
    pub folder: PathBuf,
    pub yes: bool,
}

/// What [`choose`] found: a folder to back up into, or a folder it must ask about first.
#[derive(Debug, PartialEq)]
pub(crate) enum Chosen {
    Folder(Folder),
    Ask(PathBuf),
}

/// The date of the last backup in `root` as `YYYY-MM-DD`, when it can be read.
pub(crate) fn last_backup(root: &Path) -> Option<String> {
    let stamp = fs::metadata(root.at(&BackupRel::fixed("report.txt")))
        .or_else(|_| fs::metadata(root.at(&BackupRel::fixed("errors.log"))))
        .or_else(|_| fs::metadata(root))
        .and_then(|m| m.modified())
        .ok()?;
    let secs = stamp.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
    let ms = i64::try_from(secs).ok()?.checked_mul(1000)?;
    let when = crate::export::time::when_ms(ms);
    Some(when.split_whitespace().next().unwrap_or(&when).to_string())
}

/// What a backup folder says of the phone it holds.
#[derive(Default)]
struct Held {
    /// The ID and model in its [`PHONE_TAG`].
    tag: Option<(String, String)>,
    /// The Android ID in its [`PHONE_ID`], left by a USB debugging backup.
    android_id: Option<String>,
}

/// The text of `path`, or None when there is no such file.
fn read_if_there(path: &Path) -> Result<Option<String>, String> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!(
            "Cannot read {}: {e}. Close any program using it, then press Try again.",
            path.display()
        )),
    }
}

/// The ID and model in the [`PHONE_TAG`] of `dir`, if it has one that reads as such.
pub(crate) fn tag_of(dir: &Path) -> Result<Option<(String, String)>, String> {
    Ok(
        read_if_there(&dir.at(&BackupRel::fixed(PHONE_TAG)))?.and_then(|text| {
            let mut lines = text.lines();
            let tag = valid(lines.next()?)?;
            Some((tag, lines.next().unwrap_or_default().trim().to_string()))
        }),
    )
}

fn held(dir: &Path) -> Result<Held, String> {
    Ok(Held {
        tag: tag_of(dir)?,
        android_id: read_if_there(&dir.at(&BackupRel::fixed(PHONE_ID)))?
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty()),
    })
}

/// True when `a` and `b` name the same model. `adb devices`, which USB debugging names a phone
/// by, turns every character but letters and digits into "_", which the app shows as a space:
/// File transfer's "SM-G991B" is USB debugging's "SM G991B".
fn same_model(a: &str, b: &str) -> bool {
    let plain = |m: &str| -> String {
        m.chars()
            .map(|c| if c.is_alphanumeric() { c } else { ' ' })
            .collect()
    };
    plain(a) == plain(b)
}

/// True for a plain folder in `dest` that is neither a link nor an unpacking folder.
fn usable_folder(dir: &Path) -> bool {
    let Some(name) = dir.file_name().map(|n| n.to_string_lossy().into_owned()) else {
        return false;
    };
    !disk::is_staging(&name) && disk::is_plain_dir(dir)
}

/// The folder in `dest` that holds the ID `tag` for a phone of model `model`, under any name.
/// When several hold it, the one named `name` is taken, else the first.
fn find(dest: &Path, name: &str, tag: &str, model: &str) -> Result<Option<PathBuf>, String> {
    let Ok(entries) = fs::read_dir(dest) else {
        return Ok(None);
    };
    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    let mut found = Vec::new();
    for dir in dirs {
        if !usable_folder(&dir) {
            continue;
        }
        if let Some((held, held_model)) = tag_of(&dir)?
            && held == tag
            && same_model(&held_model, model)
        {
            found.push(dir);
        }
    }
    if let Some(named) = found
        .iter()
        .find(|dir| dir.file_name().is_some_and(|n| n == name))
    {
        return Ok(Some(named.clone()));
    }
    Ok(found.into_iter().next())
}

/// One folder in `dest`, among those of ours with no phone ID, whose phone ID is `android_id`.
/// A folder that cannot be read, a link, one not of ours, or an unpacking folder counts for
/// nothing; a `phone-id.txt` that cannot be read is an error.
fn find_renamed(
    dest: &Path,
    android_id: &str,
    answers: &[(PathBuf, bool)],
) -> Result<Option<PathBuf>, String> {
    let Ok(entries) = fs::read_dir(dest) else {
        return Ok(None);
    };
    let mut dirs: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    dirs.sort();
    let mut found = Vec::new();
    for dir in dirs {
        if !usable_folder(&dir) {
            continue;
        }
        if !crate::library::is_ours(&dir) || crate::library::saved(&dir).is_none() {
            continue;
        }
        let Ok(tag) = tag_of(&dir) else {
            continue;
        };
        if tag.is_some() {
            continue;
        }
        let id = read_if_there(&dir.at(&BackupRel::fixed(PHONE_ID)))?;
        if id.as_deref().map(str::trim) != Some(android_id) {
            continue;
        }
        if answers.iter().any(|(p, yes)| p == &dir && !*yes) {
            continue;
        }
        found.push(dir);
    }
    Ok((found.len() == 1).then(|| found.remove(0)))
}

/// The backup folder in `dest` for a phone of model `model` that holds the ID `on_phone` (None
/// when it holds none) and gives the Android ID `android_id` (only over USB debugging), with
/// the answers `answers` already given about folders in this job.
///
/// A phone that holds an ID goes to the folder that holds the same ID and model, whatever its
/// name: a File transfer backup and a USB debugging backup of one phone meet there. Otherwise
/// it goes to the first of `name`, `name_2`, `name_3`... that is its own:
/// - a folder that holds an ID is another phone's, unless the phone holds none and gives the
///   Android ID the folder holds: then its ID file was deleted, and it gets the folder's back;
/// - a folder that holds no ID is the phone's unless it holds another Android ID, or, when the
///   serial number is `shared` by many phones and no Android ID settles it, only with the
///   user's yes;
/// - a folder that does not exist yet is the phone's, unless over USB debugging one folder of
///   ours with no phone ID has this phone's Android ID: that one is taken instead.
///
/// When evidence disagrees, a new folder is taken: one phone's backups in two folders is safe,
/// two phones' backups in one folder is not.
pub(crate) fn choose(
    dest: &Path,
    name: &str,
    model: &str,
    on_phone: Option<&str>,
    android_id: Option<&str>,
    shared: bool,
    answers: &[(PathBuf, bool)],
) -> Result<Chosen, String> {
    let first = BackupRel::new(name)
        .ok_or_else(|| format!("{name} cannot be the name of a backup folder."))?;
    if let Some(tag) = on_phone
        && let Some(root) = find(dest, name, tag, model)?
    {
        return Ok(Chosen::Folder(Folder {
            root,
            tag: tag.to_string(),
            to_phone: false,
        }));
    }
    for n in 1.. {
        let dir = match n {
            1 => dest.at(&first),
            n => dest.at(&first.numbered('_', n)),
        };
        let exists = dir.exists();
        let held = held(&dir)?;
        let same_android = |held: &Option<String>| match (android_id, held) {
            (Some(a), Some(h)) => Some(a == h),
            _ => None,
        };
        let settled = same_android(&held.android_id);
        let ours = match (&held.tag, on_phone) {
            // A folder with this ID and model was found above.
            (Some(_), Some(_)) => false,
            (Some(_), None) => settled == Some(true),
            (None, _) => match settled {
                Some(same) => same,
                None => !(android_id.is_none() && held.android_id.is_some() && shared),
            },
        };
        if !ours {
            continue;
        }
        if exists && held.tag.is_none() && shared && settled.is_none() {
            let answer = answers
                .iter()
                .rev()
                .find(|(p, _)| p == &dir)
                .map(|(_, y)| *y);
            match answer {
                Some(true) => {}
                Some(false) => continue,
                None => return Ok(Chosen::Ask(dir)),
            }
        }
        if !exists
            && let Some(id) = android_id
            && let Some(root) = find_renamed(dest, id, answers)?
        {
            let tag = on_phone.map(str::to_string).unwrap_or_else(new_tag);
            return Ok(Chosen::Folder(Folder {
                to_phone: on_phone != Some(tag.as_str()),
                root,
                tag,
            }));
        }
        let tag = on_phone
            .map(str::to_string)
            .or(held.tag.map(|(t, _)| t))
            .unwrap_or_else(new_tag);
        return Ok(Chosen::Folder(Folder {
            to_phone: on_phone != Some(tag.as_str()),
            root: dir,
            tag,
        }));
    }
    unreachable!("1.. never ends")
}

/// What a restore tells the user when it has put the backup's ID back on the phone.
pub const ID_PUT_BACK: &str = "Phone Backup put its small ID file back on the phone, so its next backups go on in this backup's folder.";

/// After a restore of the backup in `root` to `phone`, of model `model`: puts the backup's ID
/// back on the phone when the phone holds none and the backup is its own, as after a factory
/// reset. The backup is its own only when its folder is named after this phone's model and
/// serial number, that serial number is not one many phones share, and no second folder beside
/// it shows another phone giving it too. Says so when it did.
pub(crate) fn give_back(phone: &dyn Device, model: &str, root: &Path) -> Option<&'static str> {
    let id = phone.id();
    let name = backup_folder_of(phone, &id, model).ok()?;
    if shared_serial(&id) {
        return None;
    }
    let dest = root.parent()?;
    if root.file_name()? != name.as_str()
        || BackupRel::new(&format!("{name}_2")).is_none_or(|second| dest.at(&second).exists())
    {
        return None;
    }
    if phone.tag().ok()?.is_some() {
        return None;
    }
    let (tag, held_model) = tag_of(root).ok()??;
    if !same_model(&held_model, model) {
        return None;
    }
    if !crate::job::same_phone_now(phone) {
        return None;
    }
    phone.put_tag(&tag).ok()?;
    crate::job::phone_tag_written(phone, &tag);
    Some(ID_PUT_BACK)
}

/// Saves `text` in the backup file `name` of `root`, unless it is there already. The name is
/// checked as a path inside a backup, so it can never lead out of `root`.
pub(crate) fn mark_file(root: &Path, name: &BackupRel, text: &str) -> std::io::Result<()> {
    let path = root.at(name);
    if path.exists() {
        return Ok(());
    }
    fs::create_dir_all(root)?;
    write_whole(&path, text.as_bytes())
}

/// Saves the ID `tag` and the phone's `model` in its backup folder `root`, unless it holds an
/// ID already.
pub(crate) fn mark(root: &Path, tag: &str, model: &str) -> std::io::Result<()> {
    mark_file(
        root,
        &BackupRel::fixed(PHONE_TAG),
        &format!("{tag}\n{model}\n"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    /// Marks `dir` in `dest` with the Android ID `id`, as a USB debugging backup does.
    fn android_mark(dest: &Path, dir: &str, id: &str) {
        let root = dest.join(dir);
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join(PHONE_ID), format!("{id}\n")).unwrap();
    }

    /// An old 2.0.x backup in `dest`: files and a report, no phone ID, and the Android ID `id`.
    fn old_backup(dest: &Path, dir: &str, id: &str) -> PathBuf {
        let root = dest.join(dir);
        fs::create_dir_all(root.join("files")).unwrap();
        fs::write(root.join("files/a.txt"), "a").unwrap();
        fs::write(root.join("report.txt"), "report").unwrap();
        fs::write(root.join(PHONE_ID), format!("{id}\n")).unwrap();
        root
    }

    fn folder_of(result: Result<Chosen, String>) -> Folder {
        match result.unwrap() {
            Chosen::Folder(f) => f,
            Chosen::Ask(p) => panic!("asked about {}", p.display()),
        }
    }

    fn asked(result: Result<Chosen, String>) -> PathBuf {
        match result.unwrap() {
            Chosen::Ask(p) => p,
            Chosen::Folder(f) => panic!("chose {}", f.root.display()),
        }
    }

    fn name(f: &Folder) -> String {
        f.root.file_name().unwrap().to_string_lossy().into_owned()
    }

    #[test]
    fn the_phones_answer_says_whether_it_holds_an_id() {
        assert_eq!(
            answer(&format!("{A}\n\n__pb_tag=1\n")),
            Some(Some(A.into()))
        );
        assert_eq!(
            answer(&format!("{A}\r\n\r\n__pb_tag=1\r\n")),
            Some(Some(A.into()))
        );
        assert_eq!(answer("__pb_tag=0\n"), Some(None));
        assert_eq!(answer("not an id\n\n__pb_tag=1\n"), Some(None));
        assert_eq!(answer(""), None);
        assert_eq!(answer(&format!("{A}\n")), None);
    }

    #[test]
    fn a_new_id_is_32_hex_digits_and_new_each_time() {
        let (one, two) = (new_tag(), new_tag());
        assert_eq!(valid(&one), Some(one.clone()));
        assert_ne!(one, two);
    }

    #[test]
    fn a_phone_with_an_id_finds_its_folder_under_another_name() {
        let dest = tempfile::tempdir().unwrap();
        mark(&dest.path().join("Pixel 8_R58M12"), A, "Pixel 8").unwrap();

        let f = folder_of(choose(
            dest.path(),
            "Pixel 8_9f86d0",
            "Pixel 8",
            Some(A),
            None,
            false,
            &[],
        ));

        assert_eq!(name(&f), "Pixel 8_R58M12");
        assert!(!f.to_phone);
    }

    /// USB debugging names a model as `adb devices` does, with "-" turned into a space.
    #[test]
    fn a_phone_finds_its_folder_whichever_way_its_model_was_spelled() {
        let dest = tempfile::tempdir().unwrap();
        mark(&dest.path().join("SM G991B_R58M12"), A, "SM G991B").unwrap();

        let f = folder_of(choose(
            dest.path(),
            "SM-G991B_9f86d0",
            "SM-G991B",
            Some(A),
            None,
            false,
            &[],
        ));

        assert_eq!(name(&f), "SM G991B_R58M12");
    }

    #[test]
    fn an_id_in_a_folder_of_another_model_is_not_this_phones() {
        let dest = tempfile::tempdir().unwrap();
        mark(&dest.path().join("Pixel 8_R58M12"), A, "Pixel 8").unwrap();

        let f = folder_of(choose(
            dest.path(),
            "Galaxy A15_X1",
            "Galaxy A15",
            Some(A),
            None,
            false,
            &[],
        ));

        assert_eq!(name(&f), "Galaxy A15_X1");
    }

    #[test]
    fn a_folder_holding_another_phones_id_gets_a_new_folder_beside_it() {
        let dest = tempfile::tempdir().unwrap();
        mark(&dest.path().join("Note_0123"), A, "Note").unwrap();

        let f = folder_of(choose(
            dest.path(),
            "Note_0123",
            "Note",
            Some(B),
            None,
            true,
            &[],
        ));

        assert_eq!(name(&f), "Note_0123_2");
        assert_eq!(f.tag, B);
    }

    #[test]
    fn a_phone_without_an_id_does_not_take_a_folder_that_holds_one() {
        let dest = tempfile::tempdir().unwrap();
        mark(&dest.path().join("Note_0123"), A, "Note").unwrap();

        let f = folder_of(choose(
            dest.path(),
            "Note_0123",
            "Note",
            None,
            None,
            false,
            &[],
        ));

        assert_eq!(name(&f), "Note_0123_2");
        assert!(f.to_phone);
        assert_ne!(f.tag, A);
    }

    #[test]
    fn a_phone_whose_id_file_was_deleted_gets_its_folders_id_back_by_its_android_id() {
        let dest = tempfile::tempdir().unwrap();
        mark(&dest.path().join("Note_0123"), A, "Note").unwrap();
        android_mark(dest.path(), "Note_0123", "a1");

        let f = folder_of(choose(
            dest.path(),
            "Note_0123",
            "Note",
            None,
            Some("a1"),
            false,
            &[],
        ));

        assert_eq!(name(&f), "Note_0123");
        assert_eq!(f.tag, A);
        assert!(f.to_phone);
    }

    #[test]
    fn a_folder_with_no_id_is_taken_and_given_the_phones() {
        let dest = tempfile::tempdir().unwrap();
        fs::create_dir_all(dest.path().join("Note_0123/files")).unwrap();

        let f = folder_of(choose(
            dest.path(),
            "Note_0123",
            "Note",
            Some(A),
            None,
            false,
            &[],
        ));

        assert_eq!(name(&f), "Note_0123");
        assert_eq!(f.tag, A);
        assert!(!f.to_phone);
    }

    #[test]
    fn a_folder_marked_with_another_android_id_is_left_alone() {
        let dest = tempfile::tempdir().unwrap();
        android_mark(dest.path(), "Note_0123", "a1");

        let f = folder_of(choose(
            dest.path(),
            "Note_0123",
            "Note",
            None,
            Some("b2"),
            false,
            &[],
        ));

        assert_eq!(name(&f), "Note_0123_2");
    }

    #[test]
    fn each_phone_finds_its_own_folder_again() {
        let dest = tempfile::tempdir().unwrap();
        android_mark(dest.path(), "Note_0123", "a1");
        android_mark(dest.path(), "Note_0123_2", "b2");

        let found = ["a1", "b2", "c3"].map(|id| {
            name(&folder_of(choose(
                dest.path(),
                "Note_0123",
                "Note",
                None,
                Some(id),
                false,
                &[],
            )))
        });

        assert_eq!(found, ["Note_0123", "Note_0123_2", "Note_0123_3"]);
    }

    #[test]
    fn over_file_transfer_a_folder_another_backup_marked_is_kept_apart_when_the_serial_is_shared() {
        let dest = tempfile::tempdir().unwrap();
        android_mark(dest.path(), "Note_0123456789ABCDEF", "a1");

        let shared = folder_of(choose(
            dest.path(),
            "Note_0123456789ABCDEF",
            "Note",
            None,
            None,
            true,
            &[],
        ));
        let own = folder_of(choose(
            dest.path(),
            "Note_0123456789ABCDEF",
            "Note",
            None,
            None,
            false,
            &[],
        ));

        assert_eq!(name(&shared), "Note_0123456789ABCDEF_2");
        assert_eq!(name(&own), "Note_0123456789ABCDEF");
    }

    #[test]
    fn a_new_phone_gets_a_new_folder_and_a_new_id() {
        let dest = tempfile::tempdir().unwrap();

        let f = folder_of(choose(
            dest.path(),
            "Note_0123",
            "Note",
            None,
            Some("a1"),
            false,
            &[],
        ));

        assert_eq!(name(&f), "Note_0123");
        assert!(valid(&f.tag).is_some());
        assert!(f.to_phone);
    }

    #[test]
    fn a_folder_keeps_the_id_it_was_given_first() {
        let dest = tempfile::tempdir().unwrap();
        let root = dest.path().join("Note_0123");
        mark(&root, A, "Note").unwrap();

        mark(&root, B, "Note").unwrap();

        assert_eq!(
            fs::read_to_string(root.join(PHONE_TAG)).unwrap(),
            format!("{A}\nNote\n")
        );
    }

    /// All the ways a folder that is there can be decided, over both connection modes: a
    /// folder in doubt asks, an answer for it settles it, and a serial that is not shared or
    /// an Android ID that settles it never asks.
    #[test]
    fn the_folder_choice_table_covers_both_modes_shared_serials_and_answers() {
        // (folder tag, on-phone id, phone android id, folder android id, shared, answer,
        //  whether it asks, chosen folder suffix, expected tag, expected to_phone)
        type Case = (
            Option<&'static str>,
            Option<&'static str>,
            Option<&'static str>,
            Option<&'static str>,
            bool,
            Option<bool>,
            bool,
            &'static str,
            Option<&'static str>,
            bool,
        );
        let cases: &[Case] = &[
            // USB debugging, no folder ID: settled by Android IDs, never asks.
            (
                None,
                Some(A),
                Some("x"),
                Some("x"),
                true,
                None,
                false,
                "",
                Some(A),
                false,
            ),
            (
                None,
                Some(A),
                Some("x"),
                Some("y"),
                true,
                None,
                false,
                "_2",
                Some(A),
                false,
            ),
            // USB debugging, either side has no Android ID and serial shared: asks.
            (
                None,
                Some(A),
                Some("x"),
                None,
                true,
                None,
                true,
                "",
                Some(A),
                false,
            ),
            (
                None,
                Some(A),
                Some("x"),
                None,
                true,
                Some(true),
                false,
                "",
                Some(A),
                false,
            ),
            (
                None,
                Some(A),
                Some("x"),
                None,
                true,
                Some(false),
                false,
                "_2",
                Some(A),
                false,
            ),
            // An answer for another folder does not settle this one.
            (
                None,
                Some(A),
                Some("x"),
                None,
                true,
                Some(true),
                true,
                "",
                Some(A),
                false,
            ),
            // Not shared: taken without asking.
            (
                None,
                Some(A),
                Some("x"),
                None,
                false,
                None,
                false,
                "",
                Some(A),
                false,
            ),
            // A folder holding another phone's ID: not ours, no question.
            (
                Some(A),
                Some(B),
                Some("x"),
                None,
                true,
                None,
                false,
                "_2",
                Some(B),
                false,
            ),
            // No ID on the phone: gets the folder's ID back by Android ID, no question.
            (
                Some(A),
                None,
                Some("x"),
                Some("x"),
                true,
                None,
                false,
                "",
                Some(A),
                true,
            ),
            // No ID on the phone, folder holds no phone ID or Android ID and serial shared.
            (
                None,
                None,
                Some("x"),
                None,
                true,
                None,
                true,
                "",
                None,
                true,
            ),
            (
                None,
                None,
                Some("x"),
                None,
                true,
                Some(true),
                false,
                "",
                None,
                true,
            ),
            (
                None,
                None,
                Some("x"),
                None,
                true,
                Some(false),
                false,
                "_2",
                None,
                true,
            ),
            // No ID on the phone and serial not shared: taken without asking.
            (
                None,
                None,
                Some("x"),
                None,
                false,
                None,
                false,
                "",
                None,
                true,
            ),
            // File transfer, folder has no Android ID, serial shared: asks.
            (None, None, None, None, true, None, true, "", None, true),
            (
                None,
                None,
                None,
                None,
                true,
                Some(true),
                false,
                "",
                None,
                true,
            ),
            (
                None,
                None,
                None,
                None,
                true,
                Some(false),
                false,
                "_2",
                None,
                true,
            ),
            (None, None, None, None, false, None, false, "", None, true),
            // File transfer, folder has another Android ID: kept apart when shared.
            (
                None,
                None,
                None,
                Some("x"),
                true,
                None,
                false,
                "_2",
                None,
                true,
            ),
        ];
        for (
            n,
            &(
                tag,
                on_phone,
                android,
                folder_android,
                shared,
                answer,
                asks,
                suffix,
                expected_tag,
                to_phone,
            ),
        ) in cases.iter().enumerate()
        {
            let dest = tempfile::tempdir().unwrap();
            let root = dest.path().join("Note_0123");
            fs::create_dir_all(&root).unwrap();
            if let Some(t) = tag {
                mark(&root, t, "Note").unwrap();
            }
            if let Some(a) = folder_android {
                fs::write(root.join(PHONE_ID), format!("{a}\n")).unwrap();
            }
            let answers: Vec<(PathBuf, bool)> = answer
                .map(|yes| {
                    let folder = if n == 5 {
                        dest.path().join("Other")
                    } else {
                        root.clone()
                    };
                    vec![(folder, yes)]
                })
                .unwrap_or_default();
            let result = choose(
                dest.path(),
                "Note_0123",
                "Note",
                on_phone,
                android,
                shared,
                &answers,
            );
            if asks {
                assert_eq!(asked(result), root, "case {n}");
            } else {
                let f = folder_of(result);
                assert_eq!(
                    name(&f),
                    format!("Note_0123{suffix}"),
                    "case {n}: {tag:?} {on_phone:?} {android:?} {folder_android:?} {shared} {answer:?}"
                );
                match expected_tag {
                    Some(t) => assert_eq!(f.tag, t, "case {n}"),
                    None => assert!(valid(&f.tag).is_some(), "case {n}"),
                }
                assert_eq!(f.to_phone, to_phone, "case {n}");
            }
        }
    }

    #[test]
    fn a_no_answer_looks_at_the_next_folder_and_may_ask_about_it_too() {
        let dest = tempfile::tempdir().unwrap();
        let first = dest.path().join("Note_0123");
        let second = dest.path().join("Note_0123_2");
        let third = dest.path().join("Note_0123_3");
        for dir in [&first, &second, &third] {
            fs::create_dir_all(dir).unwrap();
        }
        let answers = vec![(first.clone(), false)];

        let result = choose(dest.path(), "Note_0123", "Note", None, None, true, &answers);

        assert_eq!(asked(result), second);
    }

    #[test]
    fn a_yes_answer_holds_for_that_folder_only_and_no_for_the_next_makes_a_new_one() {
        let dest = tempfile::tempdir().unwrap();
        let first = dest.path().join("Note_0123");
        let second = dest.path().join("Note_0123_2");
        for dir in [&first, &second] {
            fs::create_dir_all(dir).unwrap();
        }
        let no_both = vec![(first.clone(), false), (second.clone(), false)];

        let f = folder_of(choose(
            dest.path(),
            "Note_0123",
            "Note",
            Some(A),
            Some("x"),
            true,
            &no_both,
        ));

        assert_eq!(name(&f), "Note_0123_3");
        assert_eq!(f.tag, A);
    }

    #[test]
    fn old_renamed_backup_is_found_by_its_exact_android_id_whatever_its_name() {
        let dest = tempfile::tempdir().unwrap();
        let old = old_backup(dest.path(), "Holiday photos", "a1");
        old_backup(dest.path(), "Another phone", "b2");

        let f = folder_of(choose(
            dest.path(),
            "Note_0123",
            "Note",
            None,
            Some("a1"),
            false,
            &[],
        ));

        assert_eq!(f.root, old);
        assert!(valid(&f.tag).is_some());
        assert!(f.to_phone, "the phone holds no ID yet");
    }

    #[test]
    fn two_old_renamed_backups_with_one_android_id_leave_the_choice_as_today() {
        let dest = tempfile::tempdir().unwrap();
        old_backup(dest.path(), "Old one", "a1");
        old_backup(dest.path(), "Old two", "a1");

        let f = folder_of(choose(
            dest.path(),
            "Note_0123",
            "Note",
            None,
            Some("a1"),
            false,
            &[],
        ));

        assert_eq!(name(&f), "Note_0123");
    }

    #[test]
    fn the_phones_own_named_folder_is_taken_before_an_old_renamed_one() {
        let dest = tempfile::tempdir().unwrap();
        let own = dest.path().join("Note_0123");
        fs::create_dir_all(own.join("files")).unwrap();
        old_backup(dest.path(), "Old name", "a1");

        let f = folder_of(choose(
            dest.path(),
            "Note_0123",
            "Note",
            None,
            Some("a1"),
            false,
            &[],
        ));

        assert_eq!(f.root, own);
    }

    #[test]
    fn a_folder_that_is_not_ours_is_not_an_old_backup() {
        let dest = tempfile::tempdir().unwrap();
        let not_ours = dest.path().join("Not ours");
        fs::create_dir_all(&not_ours).unwrap();
        fs::write(not_ours.join(PHONE_ID), "a1\n").unwrap();
        fs::write(not_ours.join("report.txt"), "report").unwrap();

        let f = folder_of(choose(
            dest.path(),
            "Note_0123",
            "Note",
            None,
            Some("a1"),
            false,
            &[],
        ));

        assert_eq!(name(&f), "Note_0123");
    }

    #[test]
    fn an_unpacking_folder_is_not_an_old_backup() {
        let dest = tempfile::tempdir().unwrap();
        let staging = dest.path().join(".phone-backup-1-open-ab.part");
        fs::create_dir_all(staging.join("files")).unwrap();
        fs::write(staging.join(PHONE_ID), "a1\n").unwrap();
        fs::write(staging.join("report.txt"), "report").unwrap();

        let f = folder_of(choose(
            dest.path(),
            "Note_0123",
            "Note",
            None,
            Some("a1"),
            false,
            &[],
        ));

        assert_eq!(name(&f), "Note_0123");
    }

    #[test]
    fn a_link_to_an_old_backup_is_not_an_old_backup() {
        let dest = tempfile::tempdir().unwrap();
        let real_parent = dest.path().join("real");
        fs::create_dir_all(&real_parent).unwrap();
        let real = old_backup(&real_parent, "Real", "a1");
        let linked = dest.path().join("Linked");
        crate::disk::link_folder(&real, &linked);

        let f = folder_of(choose(
            dest.path(),
            "Note_0123",
            "Note",
            None,
            Some("a1"),
            false,
            &[],
        ));

        assert_eq!(name(&f), "Note_0123");
    }

    #[test]
    fn the_phones_id_in_a_link_or_unpacking_folder_is_not_its_folder() {
        let dest = tempfile::tempdir().unwrap();
        let real_parent = dest.path().join("real");
        fs::create_dir_all(&real_parent).unwrap();
        let real = real_parent.join("Real");
        mark(&real, A, "Note").unwrap();
        crate::disk::link_folder(&real, &dest.path().join("Linked"));
        mark(&dest.path().join(".phone-backup-1-open-ab.part"), A, "Note").unwrap();

        let f = folder_of(choose(
            dest.path(),
            "Note_0123",
            "Note",
            Some(A),
            None,
            false,
            &[],
        ));

        assert_eq!(name(&f), "Note_0123");
        assert!(!f.to_phone);
    }

    #[test]
    fn several_folders_with_the_id_take_the_named_one_else_the_first() {
        let dest = tempfile::tempdir().unwrap();
        mark(&dest.path().join("A old"), A, "Note").unwrap();
        mark(&dest.path().join("Note_0123"), A, "Note").unwrap();

        let named = folder_of(choose(
            dest.path(),
            "Note_0123",
            "Note",
            Some(A),
            None,
            false,
            &[],
        ));
        assert_eq!(name(&named), "Note_0123");

        fs::remove_dir_all(dest.path().join("Note_0123")).unwrap();
        mark(&dest.path().join("B old"), A, "Note").unwrap();
        let first = folder_of(choose(
            dest.path(),
            "Note_0123",
            "Note",
            Some(A),
            None,
            false,
            &[],
        ));
        assert_eq!(name(&first), "A old");
    }

    #[test]
    fn an_unreadable_phone_id_in_an_old_folder_is_an_error() {
        let dest = tempfile::tempdir().unwrap();
        let root = old_backup(dest.path(), "Old", "a1");
        fs::remove_file(root.join(PHONE_ID)).unwrap();
        fs::create_dir(root.join(PHONE_ID)).unwrap();

        let e = choose(
            dest.path(),
            "Note_0123",
            "Note",
            None,
            Some("a1"),
            false,
            &[],
        )
        .unwrap_err();

        assert!(e.contains("phone-id.txt") || e.contains("Old"), "{e}");
    }

    #[test]
    fn an_old_renamed_folder_with_a_phone_id_is_not_found_by_android_id() {
        let dest = tempfile::tempdir().unwrap();
        let root = old_backup(dest.path(), "Old", "a1");
        mark(&root, A, "Note").unwrap();

        let f = folder_of(choose(
            dest.path(),
            "Note_0123",
            "Note",
            None,
            Some("a1"),
            false,
            &[],
        ));

        assert_eq!(name(&f), "Note_0123");
    }
}
