//! Which iPhone an Apple backup folder holds and in what state: `Info.plist`, `Manifest.plist`
//! and `Status.plist`, and where Apple's own apps keep their backups on this computer.

use plist::{Dictionary, Value};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// What an Apple backup folder says about itself.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BackupInfo {
    /// The backup folder (the one holding `Manifest.db`).
    pub folder: PathBuf,
    /// The name the owner gave the iPhone, such as "Asha's iPhone".
    pub name: String,
    /// Apple's model code, such as "iPhone15,2".
    pub model: String,
    /// The iOS version, such as "18.2".
    pub ios: String,
    /// The iPhone's unique ID (UDID); the folder's own name when the files do not say.
    pub udid: String,
    /// When the backup was made, in ms since 1970, when it says.
    pub made_ms: Option<i64>,
    /// The iPhone encrypted it with its backup password.
    pub encrypted: bool,
    /// The last backup into this folder ended; false when it was cut off part way.
    pub finished: bool,
}

/// The property list at `path`, as a dictionary. None when it is missing or not one.
pub(crate) fn dictionary(path: &Path) -> Option<Dictionary> {
    Value::from_file(path).ok()?.into_dictionary()
}

fn text(d: &Dictionary, keys: &[&str]) -> String {
    keys.iter()
        .find_map(|k| d.get(k).and_then(Value::as_string))
        .unwrap_or_default()
        .trim()
        .to_string()
}

fn ms_of(date: &plist::Date) -> Option<i64> {
    let since = SystemTime::from(*date).duration_since(UNIX_EPOCH).ok()?;
    i64::try_from(since.as_millis()).ok()
}

/// Reads the Apple backup in `folder`. Err, in words for the user, when it is not one.
pub fn read_info(folder: &Path) -> Result<BackupInfo, String> {
    let named = |name: &str| {
        let mut path = folder.to_path_buf();
        path.push(name);
        path
    };
    let not_one = || {
        format!(
            "{} is not an iPhone backup: it has no Manifest.db. Choose the folder named after the iPhone's ID, inside MobileSync\\Backup.",
            folder.display()
        )
    };
    if !named("Manifest.db").is_file() {
        return Err(not_one());
    }
    let info = dictionary(&named("Info.plist")).unwrap_or_default();
    let manifest = dictionary(&named("Manifest.plist")).unwrap_or_default();
    let lockdown = manifest
        .get("Lockdown")
        .and_then(Value::as_dictionary)
        .cloned()
        .unwrap_or_default();
    let status = dictionary(&named("Status.plist")).unwrap_or_default();
    let mut name = text(&info, &["Device Name", "Display Name"]);
    if name.is_empty() {
        name = text(&lockdown, &["DeviceName"]);
    }
    let mut model = text(&info, &["Product Type"]);
    if model.is_empty() {
        model = text(&lockdown, &["ProductType"]);
    }
    let mut ios = text(&info, &["Product Version"]);
    if ios.is_empty() {
        ios = text(&lockdown, &["ProductVersion"]);
    }
    let mut udid = text(&info, &["Unique Identifier", "Target Identifier"]);
    if udid.is_empty() {
        udid = text(&lockdown, &["UniqueDeviceID"]);
    }
    if udid.is_empty() {
        udid = folder
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
    }
    let made_ms = info
        .get("Last Backup Date")
        .or_else(|| status.get("Date"))
        .and_then(Value::as_date)
        .and_then(|d| ms_of(&d));
    let encrypted = manifest
        .get("IsEncrypted")
        .and_then(Value::as_boolean)
        .unwrap_or(false);
    // Older backups have no Status.plist; a cut-off one says "new" or "uploading".
    let finished = status
        .get("SnapshotState")
        .and_then(Value::as_string)
        .is_none_or(|s| s == "finished");
    Ok(BackupInfo {
        folder: folder.to_path_buf(),
        name: if name.is_empty() {
            "iPhone".into()
        } else {
            name
        },
        model,
        ios,
        udid,
        made_ms,
        encrypted,
        finished,
    })
}

/// The folders Apple's own apps keep their backups in on this computer: iTunes from Apple's
/// website, and iTunes from the Microsoft Store or the Apple Devices app. Those that exist.
pub fn apple_folders() -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut add = |base: Option<std::ffi::OsString>, parts: &[&str]| {
        if let Some(base) = base {
            let mut path = PathBuf::from(base);
            path.extend(parts);
            if path.is_dir() {
                found.push(path);
            }
        }
    };
    add(
        std::env::var_os("APPDATA"),
        &["Apple Computer", "MobileSync", "Backup"],
    );
    add(
        std::env::var_os("USERPROFILE"),
        &["Apple", "MobileSync", "Backup"],
    );
    found
}

/// Every Apple backup directly inside `folders`, newest first. Folders that are not backups,
/// and backups that cannot be read, are left out.
pub fn find_backups(folders: &[PathBuf]) -> Vec<BackupInfo> {
    let mut found: Vec<BackupInfo> = folders
        .iter()
        .filter_map(|f| std::fs::read_dir(f).ok())
        .flat_map(|entries| entries.flatten())
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .filter_map(|p| read_info(&p).ok())
        .collect();
    found.sort_by(|a, b| b.made_ms.cmp(&a.made_ms).then(a.name.cmp(&b.name)));
    found
}

/// The other direction, for tests that build an Apple backup.
#[cfg(test)]
pub(crate) mod make {
    use plist::{Dictionary, Value};
    use std::path::Path;

    pub(crate) fn write(folder: &Path, name: &str, dict: Dictionary) {
        Value::Dictionary(dict)
            .to_file_xml(folder.join(name))
            .unwrap();
    }

    /// `Info.plist`, `Status.plist` and a `Manifest.plist` saying whether it is encrypted.
    pub(crate) fn info_files(folder: &Path, name: &str, udid: &str, manifest: Dictionary) {
        let mut info = Dictionary::new();
        info.insert("Device Name".into(), name.into());
        info.insert("Product Type".into(), "iPhone15,2".into());
        info.insert("Product Version".into(), "18.2".into());
        info.insert("Unique Identifier".into(), udid.into());
        info.insert(
            "Last Backup Date".into(),
            Value::Date(
                (std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_767_225_600)).into(),
            ),
        );
        write(folder, "Info.plist", info);
        let mut status = Dictionary::new();
        status.insert("SnapshotState".into(), "finished".into());
        write(folder, "Status.plist", status);
        write(folder, "Manifest.plist", manifest);
    }
}

#[cfg(test)]
mod tests {
    use super::make::{info_files, write};
    use super::*;
    use std::fs;

    #[test]
    fn reads_what_the_backup_says_about_the_iphone() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("Manifest.db"), "").unwrap();
        info_files(
            dir.path(),
            "Asha's iPhone",
            "00008110-ABC",
            Dictionary::new(),
        );

        let info = read_info(dir.path()).unwrap();

        assert_eq!(info.name, "Asha's iPhone");
        assert_eq!(info.model, "iPhone15,2");
        assert_eq!(info.ios, "18.2");
        assert_eq!(info.udid, "00008110-ABC");
        assert_eq!(info.made_ms, Some(1_767_225_600_000));
        assert!(!info.encrypted);
        assert!(info.finished);
    }

    #[test]
    fn a_cut_off_encrypted_backup_says_so() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("Manifest.db"), "").unwrap();
        let mut manifest = Dictionary::new();
        manifest.insert("IsEncrypted".into(), true.into());
        info_files(dir.path(), "x", "y", manifest);
        let mut status = Dictionary::new();
        status.insert("SnapshotState".into(), "uploading".into());
        write(dir.path(), "Status.plist", status);

        let info = read_info(dir.path()).unwrap();

        assert!(info.encrypted);
        assert!(!info.finished);
    }

    #[test]
    fn a_folder_without_a_manifest_is_not_a_backup() {
        let dir = tempfile::tempdir().unwrap();

        let e = read_info(dir.path()).unwrap_err();

        assert!(e.contains("not an iPhone backup"), "{e}");
    }

    #[test]
    fn finds_the_backups_in_a_folder_newest_first() {
        let dir = tempfile::tempdir().unwrap();
        for (udid, secs) in [("old", 1_000u64), ("new", 2_000)] {
            let folder = dir.path().join(udid);
            fs::create_dir(&folder).unwrap();
            fs::write(folder.join("Manifest.db"), "").unwrap();
            let mut info = Dictionary::new();
            info.insert(
                "Last Backup Date".into(),
                Value::Date((std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs)).into()),
            );
            write(&folder, "Info.plist", info);
        }
        fs::create_dir(dir.path().join("not a backup")).unwrap();

        let found = find_backups(&[dir.path().to_path_buf()]);

        let ids: Vec<&str> = found.iter().map(|b| b.udid.as_str()).collect();
        assert_eq!(ids, ["new", "old"]);
        assert_eq!(found[0].name, "iPhone");
    }
}
