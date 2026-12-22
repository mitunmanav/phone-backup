//! The parts of the phone's setup only the helper can reach: the wallpaper, which Android shares
//! with apps alone and only up to Android 12, and the blocked numbers, which only the phone's
//! messages app may read and add, so the helper is lent that role for a moment.

use crate::job::Msg;
use crate::phone::conn::Failure;
use crate::phone::{Device, Helper, sh_quote};
use crate::restore::{Previous, RoleFor, give_back_sms_role, take_sms_role_for};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// Where a backup keeps the blocked numbers, inside its folder.
pub const BLOCKED_FILE: &str = "data/blocked.json";

/// Where a backup keeps the home screen's wallpaper, inside its folder.
const HOME_WALLPAPER: &str = "data/wallpaper-home";
/// Where a backup keeps the lock screen's wallpaper, inside its folder.
const LOCK_WALLPAPER: &str = "data/wallpaper-lock";

/// The wallpapers a backup keeps, each its name inside the backup and the screen it is for.
pub const WALLPAPERS: [(&str, &str); 2] = [(HOME_WALLPAPER, "home"), (LOCK_WALLPAPER, "lock")];

/// Where the helper leaves the wallpaper for this computer to copy, on the phone.
const HELPER_OUT: &str = "/storage/emulated/0/Android/data/org.phonebackup.companion/files/out/";

const NOT_SHARED: &str = "This phone does not share its wallpaper with apps (Android 13 and newer keep it), so it was not saved.";

/// Saves the phone's wallpapers through `save` (a name inside the backup and the bytes). The
/// files saved, and a line for the backup's result when one is worth saying.
pub(crate) fn save_wallpaper(
    phone: &dyn Device,
    helper: &Helper,
    save: &dyn Fn(&str, &[u8]) -> std::io::Result<PathBuf>,
) -> (Vec<PathBuf>, Option<String>) {
    let items = match helper.items("wallpaper") {
        Ok(items) => items,
        Err(Failure::Denied) => return (Vec::new(), Some(NOT_SHARED.into())),
        // A helper from before 2.6 knows no wallpaper; one that stopped answering says so
        // through the rest of the backup.
        Err(_) => return (Vec::new(), None),
    };
    let mut written = Vec::new();
    let mut failed = false;
    for item in &items {
        let which = item.get("which").and_then(Value::as_str).unwrap_or("");
        let remote = item.get("file").and_then(Value::as_str).unwrap_or("");
        let size = item.get("size").and_then(Value::as_u64);
        let Some((rel, _)) = WALLPAPERS.iter().find(|(_, w)| *w == which) else {
            continue;
        };
        // Only the helper's own folder: a path from anywhere else is not copied.
        if !remote.starts_with(HELPER_OUT) || remote.contains("..") {
            continue;
        }
        match pulled(phone, remote, size).and_then(|bytes| save(rel, &bytes).ok()) {
            Some(path) => written.push(path),
            None => failed = true,
        }
        let _ = phone.shell(&format!("rm -f {}", sh_quote(remote)));
    }
    let note = match (failed, written.len()) {
        (true, _) => Some(
            "The wallpaper could not all be copied from the phone, so it was not saved this time."
                .into(),
        ),
        (false, 0) => Some(
            "The phone uses a moving or built-in wallpaper, which has no picture to save.".into(),
        ),
        (false, 1) => Some("Wallpaper saved.".into()),
        (false, _) => Some("Home and lock screen wallpapers saved.".into()),
    };
    (written, note)
}

/// The bytes of the phone file `remote`, copied whole; None when the copy fell short.
fn pulled(phone: &dyn Device, remote: &str, size: Option<u64>) -> Option<Vec<u8>> {
    let mut scratch = crate::restore::Scratch::new().ok()?;
    let local = scratch.batch().ok()?.join("wallpaper");
    phone.pull(&[remote], &local);
    let bytes = std::fs::read(&local).ok()?;
    (!bytes.is_empty() && size.is_none_or(|s| s == bytes.len() as u64)).then_some(bytes)
}

/// Reads the phone's blocked numbers, lending the helper the messages app for the moment it
/// takes, and saves them through `save`. The file saved, and the line for the backup's result.
pub(crate) fn save_blocked(
    helper: &mut Helper,
    phone: &str,
    report: &dyn Fn(Msg),
    save: &dyn Fn(&str, &[u8]) -> std::io::Result<PathBuf>,
) -> (Vec<PathBuf>, String) {
    let mut previous: Option<Previous> = None;
    let read = take_sms_role_for(RoleFor::Blocked, helper, phone, report, &mut previous)
        .and_then(|()| {
            report(Msg::Status("Reading the blocked numbers…".into()));
            helper.items("blocked").map_err(|why| match why {
                Failure::Denied | Failure::NotDefaultSms => {
                    "Blocked numbers were not saved: the phone did not let Phone Backup Helper read them.".to_string()
                }
                _ => "Blocked numbers were not saved: the phone stopped answering.".to_string(),
            })
        });
    let back = previous.and_then(|p| give_back_sms_role(helper, phone, &p, report));
    let (written, line) = match read {
        Ok(items) => {
            let numbers: Vec<Value> = items
                .iter()
                .filter_map(|i| {
                    let number = i.get("original_number")?.as_str()?.trim();
                    (!number.is_empty()).then(|| {
                        json!({
                            "original_number": number,
                            "e164_number": i.get("e164_number").and_then(Value::as_str).unwrap_or(""),
                        })
                    })
                })
                .collect();
            let text = format!("{:#}\n", Value::Array(numbers.clone()));
            match save(BLOCKED_FILE, text.as_bytes()) {
                Ok(path) => (
                    vec![path],
                    match numbers.len() {
                        1 => "1 blocked number saved.".to_string(),
                        n => format!("{n} blocked numbers saved."),
                    },
                ),
                Err(e) => (
                    Vec::new(),
                    format!("Blocked numbers could not be saved on this computer ({e})."),
                ),
            }
        }
        Err(why) => (Vec::new(), why),
    };
    let line = match back {
        Some(note) => format!("{line} {note}"),
        None => line,
    };
    (written, line)
}

/// The blocked numbers saved in the backup at `root`; None when it has none or they do not read.
pub fn saved_blocked(root: &Path) -> Option<Vec<String>> {
    use crate::disk::{BackupRel, BackupRoot};
    let path = crate::store::stored(&root.at(&BackupRel::fixed(BLOCKED_FILE)))?;
    let text = crate::store::read_text(&path)?;
    let list: Vec<Value> = serde_json::from_str(&text).ok()?;
    Some(
        list.iter()
            .filter_map(|i| i.get("original_number")?.as_str().map(String::from))
            .filter(|n| !n.trim().is_empty())
            .collect(),
    )
}

/// The wallpapers saved in the backup at `root`, each its file there and its screen.
pub fn saved_wallpapers(root: &Path) -> Vec<(PathBuf, &'static str)> {
    use crate::disk::{BackupRel, BackupRoot};
    let home = BackupRel::fixed(HOME_WALLPAPER);
    let lock = BackupRel::fixed(LOCK_WALLPAPER);
    [(home, "home"), (lock, "lock")]
        .into_iter()
        .filter_map(|(rel, which)| crate::store::stored(&root.at(&rel)).map(|p| (p, which)))
        .collect()
}

/// A number as compared with another: its digits, the last ten of them, so "+44 7700 900123"
/// and "07700900123" match; a number with letters, such as a sender's name, as it is in lower
/// case.
fn number_key(number: &str) -> String {
    let digits: String = number.chars().filter(char::is_ascii_digit).collect();
    if digits.len() >= 7 && !number.chars().any(char::is_alphabetic) {
        digits
            .get(digits.len().saturating_sub(10)..)
            .unwrap_or(&digits)
            .to_string()
    } else {
        number.trim().to_lowercase()
    }
}

/// The numbers of `saved` that the phone's `blocked` list lacks.
fn missing<'a>(saved: &'a [String], blocked: &[Value]) -> Vec<&'a String> {
    let have: std::collections::BTreeSet<String> = blocked
        .iter()
        .filter_map(|b| b.get("original_number")?.as_str().map(number_key))
        .collect();
    saved
        .iter()
        .filter(|n| !have.contains(&number_key(n)))
        .collect()
}

/// What a check before a restore says of the blocked numbers and wallpapers in the backup at
/// `root`; it does not ask the phone.
pub fn check_lines(root: &Path, blocked: bool) -> Vec<String> {
    let mut lines = Vec::new();
    if !saved_wallpapers(root).is_empty() {
        lines.push("The wallpaper will be put back.".into());
    }
    if blocked && let Some(numbers) = saved_blocked(root).filter(|n| !n.is_empty()) {
        lines.push(format!(
            "{} will be added to the phone's blocked numbers; the phone asks to make Phone Backup Helper the messages app for a moment.",
            crate::words::count(numbers.len())
        ));
    }
    lines
}

/// Puts the wallpapers saved in the backup at `root` back on the phone through the helper. The
/// line for the restore's result, and whether any failed.
pub(crate) fn put_back_wallpaper(
    device: &dyn Device,
    helper: &Helper,
    root: &Path,
) -> Option<(String, bool)> {
    let saved = saved_wallpapers(root);
    if saved.is_empty() {
        return None;
    }
    let inbox = helper.inbox();
    let mut set = 0;
    for (path, which) in &saved {
        let name = format!("wallpaper-{which}");
        let ok = plain_copy(path).is_some_and(|(_scratch, local)| {
            device
                .push(std::slice::from_ref(&local), &format!("{inbox}/{name}"))
                .is_ok()
                && helper
                    .insert("wallpaper", &[&json!({"which": which, "file": name})])
                    .is_ok_and(|(added, _)| added == 1)
        });
        if ok {
            set += 1;
        }
    }
    Some(if set == saved.len() {
        ("Wallpaper put back.".into(), false)
    } else {
        (
            "The phone did not take the saved wallpaper; set it yourself from the backup's data folder.".into(),
            true,
        )
    })
}

/// A plain copy of the backup file `path`, sealed or not, in a folder of its own that is removed
/// with the returned scratch.
fn plain_copy(path: &Path) -> Option<(crate::restore::Scratch, PathBuf)> {
    let bytes = crate::store::read_file(path).ok()?;
    let mut scratch = crate::restore::Scratch::new().ok()?;
    let local = scratch.batch().ok()?.join("wallpaper");
    crate::disk::write_whole(&local, &bytes).ok()?;
    Some((scratch, local))
}

/// Adds the blocked numbers saved in the backup at `root` that the phone lacks. The helper must
/// hold the messages app already. The line for the restore's result and how many failed.
pub(crate) fn put_back_blocked(helper: &Helper, root: &Path) -> Option<(String, usize)> {
    let saved = saved_blocked(root).filter(|n| !n.is_empty())?;
    let on_phone = match helper.items("blocked") {
        Ok(list) => list,
        Err(_) => {
            return Some((
                "Blocked numbers were not added: the phone did not let Phone Backup Helper read them.".into(),
                saved.len(),
            ));
        }
    };
    let new = missing(&saved, &on_phone);
    if new.is_empty() {
        return Some(("Blocked numbers: all already on the phone.".into(), 0));
    }
    let items: Vec<Value> = new.iter().map(|n| json!({"original_number": n})).collect();
    let refs: Vec<&Value> = items.iter().collect();
    let (added, failed) = helper.insert("blocked", &refs).unwrap_or((0, refs.len()));
    Some(match failed {
        0 => (
            format!("Blocked numbers: {} added.", crate::words::count(added)),
            0,
        ),
        n => (
            format!(
                "Blocked numbers: {} added, {n} could not be added; block them in the phone's Phone app.",
                crate::words::count(added)
            ),
            n,
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_number_matches_the_same_number_written_another_way() {
        let saved = [
            "+44 7700 900123".to_string(),
            "0800 555 0199".to_string(),
            "SPAMCO".to_string(),
        ];
        let blocked = [
            json!({"original_number": "07700900123"}),
            json!({"original_number": "spamco"}),
        ];

        assert_eq!(missing(&saved, &blocked), [&saved[1]]);
    }
}
