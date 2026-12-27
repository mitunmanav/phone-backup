//! The random ID Phone Backup keeps in a small hidden file on each phone, and in that phone's
//! backup folder. Over File transfer, Android 10 and later give each phone a random serial
//! number that is not the one USB debugging gives, and older phones can give one that many
//! phones share. The ID keeps one phone's backups in one folder either way, and two phones'
//! backups apart.

use crate::backup::adb::PHONE_ID;
use crate::backup::adb::backup_folder;
use crate::backup::mtp::shared_serial;
use crate::disk::{BackupRel, BackupRoot, write_whole};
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
    crypt::random::<16>()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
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

/// The folder in `dest` that holds the ID `tag` for a phone of model `model`, under any name.
fn find(dest: &Path, tag: &str, model: &str) -> Result<Option<PathBuf>, String> {
    let Ok(entries) = fs::read_dir(dest) else {
        return Ok(None);
    };
    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    for dir in dirs {
        if let Some((held, held_model)) = tag_of(&dir)?
            && held == tag
            && same_model(&held_model, model)
        {
            return Ok(Some(dir));
        }
    }
    Ok(None)
}

/// The backup folder in `dest` for a phone of model `model` that holds the ID `on_phone` (None
/// when it holds none) and gives the Android ID `android_id` (only over USB debugging).
///
/// A phone that holds an ID goes to the folder that holds the same ID and model, whatever its
/// name: a File transfer backup and a USB debugging backup of one phone meet there. Otherwise
/// it goes to the first of `name`, `name_2`, `name_3`... that is its own:
/// - a folder that holds an ID is another phone's, unless the phone holds none and gives the
///   Android ID the folder holds: then its ID file was deleted, and it gets the folder's back;
/// - a folder that holds no ID is the phone's unless it holds another Android ID, or, for a
///   phone that gives none (File transfer), holds an Android ID and the serial number is
///   `shared` by many phones;
/// - a folder that does not exist yet is the phone's.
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
) -> Result<Folder, String> {
    if let Some(tag) = on_phone
        && let Some(root) = find(dest, tag, model)?
    {
        return Ok(Folder {
            root,
            tag: tag.to_string(),
            to_phone: false,
        });
    }
    let first = BackupRel::new(name)
        .ok_or_else(|| format!("{name} cannot be the name of a backup folder."))?;
    for n in 1.. {
        let dir = match n {
            1 => dest.at(&first),
            n => dest.at(&first.numbered('_', n)),
        };
        let held = held(&dir)?;
        let same_android = |held: &Option<String>| match (android_id, held) {
            (Some(a), Some(h)) => Some(a == h),
            _ => None,
        };
        let ours = match (&held.tag, on_phone) {
            // A folder with this ID and model was found above.
            (Some(_), Some(_)) => false,
            (Some(_), None) => same_android(&held.android_id) == Some(true),
            (None, _) => match same_android(&held.android_id) {
                Some(same) => same,
                None => !(android_id.is_none() && held.android_id.is_some() && shared),
            },
        };
        if ours {
            let tag = on_phone
                .map(str::to_string)
                .or(held.tag.map(|(t, _)| t))
                .unwrap_or_else(new_tag);
            return Ok(Folder {
                to_phone: on_phone != Some(tag.as_str()),
                root: dir,
                tag,
            });
        }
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
    let name = backup_folder(phone, model).ok()?;
    if shared_serial(&phone.id()) {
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
    phone.put_tag(&tag).ok()?;
    Some(ID_PUT_BACK)
}

/// Saves the ID `tag` and the phone's `model` in its backup folder `root`, unless it holds an
/// ID already.
pub(crate) fn mark(root: &Path, tag: &str, model: &str) -> std::io::Result<()> {
    let path = root.at(&BackupRel::fixed(PHONE_TAG));
    if path.exists() {
        return Ok(());
    }
    fs::create_dir_all(root)?;
    write_whole(&path, format!("{tag}\n{model}\n").as_bytes())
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

        let f = choose(
            dest.path(),
            "Pixel 8_9f86d0",
            "Pixel 8",
            Some(A),
            None,
            false,
        )
        .unwrap();

        assert_eq!(name(&f), "Pixel 8_R58M12");
        assert!(!f.to_phone);
    }

    /// USB debugging names a model as `adb devices` does, with "-" turned into a space.
    #[test]
    fn a_phone_finds_its_folder_whichever_way_its_model_was_spelled() {
        let dest = tempfile::tempdir().unwrap();
        mark(&dest.path().join("SM G991B_R58M12"), A, "SM G991B").unwrap();

        let f = choose(
            dest.path(),
            "SM-G991B_9f86d0",
            "SM-G991B",
            Some(A),
            None,
            false,
        )
        .unwrap();

        assert_eq!(name(&f), "SM G991B_R58M12");
    }

    #[test]
    fn an_id_in_a_folder_of_another_model_is_not_this_phones() {
        let dest = tempfile::tempdir().unwrap();
        mark(&dest.path().join("Pixel 8_R58M12"), A, "Pixel 8").unwrap();

        let f = choose(
            dest.path(),
            "Galaxy A15_X1",
            "Galaxy A15",
            Some(A),
            None,
            false,
        )
        .unwrap();

        assert_eq!(name(&f), "Galaxy A15_X1");
    }

    #[test]
    fn a_folder_holding_another_phones_id_gets_a_new_folder_beside_it() {
        let dest = tempfile::tempdir().unwrap();
        mark(&dest.path().join("Note_0123"), A, "Note").unwrap();

        let f = choose(dest.path(), "Note_0123", "Note", Some(B), None, true).unwrap();

        assert_eq!(name(&f), "Note_0123_2");
        assert_eq!(f.tag, B);
    }

    #[test]
    fn a_phone_without_an_id_does_not_take_a_folder_that_holds_one() {
        let dest = tempfile::tempdir().unwrap();
        mark(&dest.path().join("Note_0123"), A, "Note").unwrap();

        let f = choose(dest.path(), "Note_0123", "Note", None, None, false).unwrap();

        assert_eq!(name(&f), "Note_0123_2");
        assert!(f.to_phone);
        assert_ne!(f.tag, A);
    }

    #[test]
    fn a_phone_whose_id_file_was_deleted_gets_its_folders_id_back_by_its_android_id() {
        let dest = tempfile::tempdir().unwrap();
        mark(&dest.path().join("Note_0123"), A, "Note").unwrap();
        android_mark(dest.path(), "Note_0123", "a1");

        let f = choose(dest.path(), "Note_0123", "Note", None, Some("a1"), false).unwrap();

        assert_eq!(name(&f), "Note_0123");
        assert_eq!(f.tag, A);
        assert!(f.to_phone);
    }

    #[test]
    fn a_folder_with_no_id_is_taken_and_given_the_phones() {
        let dest = tempfile::tempdir().unwrap();
        fs::create_dir_all(dest.path().join("Note_0123/files")).unwrap();

        let f = choose(dest.path(), "Note_0123", "Note", Some(A), None, false).unwrap();

        assert_eq!(name(&f), "Note_0123");
        assert_eq!(f.tag, A);
        assert!(!f.to_phone);
    }

    #[test]
    fn a_folder_marked_with_another_android_id_is_left_alone() {
        let dest = tempfile::tempdir().unwrap();
        android_mark(dest.path(), "Note_0123", "a1");

        let f = choose(dest.path(), "Note_0123", "Note", None, Some("b2"), false).unwrap();

        assert_eq!(name(&f), "Note_0123_2");
    }

    #[test]
    fn each_phone_finds_its_own_folder_again() {
        let dest = tempfile::tempdir().unwrap();
        android_mark(dest.path(), "Note_0123", "a1");
        android_mark(dest.path(), "Note_0123_2", "b2");

        let found = ["a1", "b2", "c3"].map(|id| {
            name(&choose(dest.path(), "Note_0123", "Note", None, Some(id), false).unwrap())
        });

        assert_eq!(found, ["Note_0123", "Note_0123_2", "Note_0123_3"]);
    }

    #[test]
    fn over_file_transfer_a_folder_another_backup_marked_is_kept_apart_when_the_serial_is_shared() {
        let dest = tempfile::tempdir().unwrap();
        android_mark(dest.path(), "Note_0123456789ABCDEF", "a1");

        let shared = choose(
            dest.path(),
            "Note_0123456789ABCDEF",
            "Note",
            None,
            None,
            true,
        )
        .unwrap();
        let own = choose(
            dest.path(),
            "Note_0123456789ABCDEF",
            "Note",
            None,
            None,
            false,
        )
        .unwrap();

        assert_eq!(name(&shared), "Note_0123456789ABCDEF_2");
        assert_eq!(name(&own), "Note_0123456789ABCDEF");
    }

    #[test]
    fn a_new_phone_gets_a_new_folder_and_a_new_id() {
        let dest = tempfile::tempdir().unwrap();

        let f = choose(dest.path(), "Note_0123", "Note", None, Some("a1"), false).unwrap();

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
}
