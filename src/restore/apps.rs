//! Restoring saved apps to a phone.

use super::files::backup_sums;
use super::scratch::{Scratch, needs_copy};
use crate::backup::{PIECES, rel};
use crate::disk::{BackupRel, BackupRoot, walk};
use crate::job::{JobError, Msg, hold_phone, par_map, stopped};
use crate::password::hex;
use crate::phone::Device;
use crate::phone::helper::{is_helper, refused_why};
use crate::restore::preview::{Part, Row};
use crate::store::{first_locked, plain_path, plain_sha256_until, plain_size, read_text, stored};
use crate::words::{count, were};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

/// The start of `saved_apps`' error for a folder with no saved apps.
pub(super) const NO_APPS: &str = "This folder has no saved apps.";

/// What scanning a folder found: saved apps as (package, its APK files), app folders that
/// could not be read, as (package, folder, error), why the apps folder itself could not be
/// read, and the folder it read.
struct ScannedApps {
    packages: Vec<(String, Vec<PathBuf>)>,
    unreadable: Vec<(String, PathBuf, std::io::Error)>,
    root_error: Option<String>,
    apps_dir: PathBuf,
}

/// Lists the saved apps under the backup folder or its `apps` folder, and the app folders that
/// could not be read.
fn scan_apps(folder: &Path) -> Result<ScannedApps, String> {
    let inner = folder.at(&BackupRel::fixed("apps"));
    let has_apps_dir = fs::symlink_metadata(&inner).is_ok_and(|m| m.is_dir());
    let apps = if has_apps_dir {
        inner
    } else {
        folder.to_path_buf()
    };
    if let Err(e) = fs::read_dir(&apps) {
        let err = format!("Cannot open {}: {e}", apps.display());
        return if has_apps_dir {
            Ok(ScannedApps {
                packages: Vec::new(),
                unreadable: Vec::new(),
                root_error: Some(err),
                apps_dir: apps,
            })
        } else {
            Err(err)
        };
    }
    // Only `<package>/<file>`: deeper folders are not part of a saved app. When given a backup
    // root without an `apps` folder, skip its other backup folders (but not when `apps` itself
    // was picked, where a package name may start with `storage_`).
    let skip_backup_dirs = !has_apps_dir
        && folder
            .file_name()
            .is_none_or(|n| !n.eq_ignore_ascii_case("apps"))
        && (crate::library::is_ours(folder)
            || [
                BackupRel::fixed("files"),
                BackupRel::fixed("data"),
                BackupRel::fixed("history"),
            ]
            .iter()
            .any(|d| fs::symlink_metadata(folder.at(d)).is_ok_and(|m| m.is_dir())));
    let found = walk(&apps, |rel| {
        rel.contains('/')
            || (skip_backup_dirs
                && (matches!(rel, "files" | "data" | "history")
                    || rel.starts_with("sdcard_")
                    || rel.starts_with("storage_")))
    });
    let mut by_package: BTreeMap<String, Vec<PathBuf>> = BTreeMap::new();
    for f in found.files {
        let Some((pkg, _)) = f.rel.split_once('/') else {
            continue;
        };
        let apk = plain_path(&f.path)
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("apk"));
        // The helper app is never saved, so an old backup's copy of it is not offered either.
        if apk && !is_helper(pkg) {
            by_package.entry(pkg.to_string()).or_default().push(f.path);
        }
    }
    let mut root_error = None;
    let mut unreadable: BTreeMap<String, (PathBuf, std::io::Error)> = BTreeMap::new();
    for (path, e) in found.errors {
        let rel = match path.strip_prefix(&apps) {
            Ok(rel) => rel,
            Err(_) => {
                root_error.get_or_insert_with(|| format!("Cannot read {}: {e}", path.display()));
                continue;
            }
        };
        let Some(pkg) = rel
            .components()
            .next()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
        else {
            root_error.get_or_insert_with(|| format!("Cannot read {}: {e}", path.display()));
            continue;
        };
        if is_helper(&pkg) {
            continue;
        }
        let dir = BackupRel::new(&pkg)
            .map(|r| apps.at(&r))
            .unwrap_or_else(|| {
                path.parent()
                    .map_or_else(|| path.clone(), Path::to_path_buf)
            });
        unreadable.entry(pkg).or_insert((dir, e));
    }
    // A package folder that could not be read whole may be missing pieces: leave it out.
    for pkg in unreadable.keys() {
        by_package.remove(pkg);
    }
    let packages: Vec<(String, Vec<PathBuf>)> = by_package.into_iter().collect();
    let unreadable: Vec<(String, PathBuf, std::io::Error)> = unreadable
        .into_iter()
        .map(|(pkg, (dir, e))| (pkg, dir, e))
        .collect();
    if packages.is_empty() && unreadable.is_empty() && root_error.is_none() {
        return Err(format!(
            "{NO_APPS} Choose the phone's backup folder, the one that holds the apps folder."
        ));
    }
    Ok(ScannedApps {
        packages,
        unreadable,
        root_error,
        apps_dir: apps,
    })
}

/// (package, its APK files) for each app saved under the backup folder or its `apps` folder.
/// Links and junctions are left alone: an installer is only ever taken from the backup itself.
pub fn saved_apps(folder: &Path) -> Result<Vec<(String, Vec<PathBuf>)>, String> {
    let ScannedApps {
        packages,
        unreadable,
        root_error,
        ..
    } = scan_apps(folder)?;
    if let Some(e) = root_error {
        return Err(e);
    }
    if let Some((_, path, e)) = unreadable.first() {
        return Err(format!("Cannot read {}: {e}", path.display()));
    }
    Ok(packages)
}

/// The apps of `packages` whose APK files are all in `only`, and the names of those `only`
/// holds some pieces of but not all: installed with a piece missing, an app fails or breaks, so
/// it is left out whole. Apps with none in `only` are dropped without a word.
fn only_in(
    packages: Vec<(String, Vec<PathBuf>)>,
    only: &HashSet<PathBuf>,
) -> (Vec<(String, Vec<PathBuf>)>, Vec<String>) {
    let (mut kept, mut split) = (Vec::new(), Vec::new());
    for (pkg, apks) in packages {
        match apks.iter().filter(|a| only.contains(*a)).count() {
            0 => {}
            n if n == apks.len() => kept.push((pkg, apks)),
            _ => split.push(pkg),
        }
    }
    (kept, split)
}

/// The installers to send for the app whose saved APKs are `apks`: the pieces its
/// `pieces.txt` lists, each there with the size it was saved with. None when one is missing,
/// has another size, or the list cannot be read. A backup from before piece lists needs at least
/// the base installer.
fn whole_set(apks: &[PathBuf]) -> Option<Vec<PathBuf>> {
    let dir = apks.first()?.parent()?;
    let name = |a: &PathBuf| {
        plain_path(a)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
    };
    let list = dir.at(&BackupRel::fixed(PIECES));
    if stored(&list).is_none() {
        let base = apks
            .iter()
            .any(|a| name(a).is_some_and(|n| n.eq_ignore_ascii_case("base.apk")));
        return base.then(|| apks.to_vec());
    }
    let mut set = Vec::new();
    for line in read_text(&list)?.lines() {
        let (piece, len) = line.trim_end_matches('\r').split_once('\t')?;
        let len: u64 = len.parse().ok()?;
        let saved = apks.iter().find(|a| {
            name(a).as_deref() == Some(piece)
                && fs::metadata(a).is_ok_and(|m| plain_size(a, m.len()) == Some(len))
        })?;
        set.push(saved.clone());
    }
    (!set.is_empty()).then_some(set)
}

/// What a restore of apps says when Stop ends it.
const STOPPED_APPS: &str = "You stopped the restore. Apps installed so far stay on the phone.";

/// The backup folder that holds the apps of `folder`, which may be the backup or its `apps`
/// folder: where its checksums are.
fn apps_root(folder: &Path) -> PathBuf {
    match fs::symlink_metadata(folder.at(&BackupRel::fixed("apps"))) {
        Ok(m) if m.is_dir() => folder.to_path_buf(),
        _ => folder.parent().unwrap_or(folder).to_path_buf(),
    }
}

/// True when the installer at `apk` has a checksum in `sums` and still matches it. False too
/// when `stop` ended the reading: only an answer from before Stop says anything of the file.
fn saved_whole(
    root: &Path,
    apk: &Path,
    sums: &BTreeMap<crate::disk::BackupRel, String>,
    stop: &dyn Fn() -> bool,
) -> bool {
    sums.get(rel(root, apk).as_str()).is_some_and(|sum| {
        plain_sha256_until(apk, stop).is_ok_and(|now| hex(&now).eq_ignore_ascii_case(sum))
    })
}

/// The line for apps left out because an installer does not match its checksum, or None.
fn damaged_line(names: &[String]) -> Option<String> {
    let n = match names.len() {
        0 => return None,
        1 => "1 app".to_string(),
        n => format!("{} apps", count(n)),
    };
    Some(format!(
        "Left out {n} whose installer is damaged or was not saved whole: {}. Run Verify, then back up the phone again.",
        names.join(", ")
    ))
}

/// The line for apps left out because the backup has no checksum list to check them by, or None.
fn unchecked_line(names: &[String]) -> Option<String> {
    let (n, their) = match names.len() {
        0 => return None,
        1 => ("1 app".to_string(), "its installer was"),
        n => (format!("{} apps", count(n)), "their installers were"),
    };
    Some(format!(
        "Left out {n} because this backup has no checksum list, so nothing shows {their} saved whole: {}. Back up the phone again to make the list.",
        names.join(", ")
    ))
}

/// The line for apps left out because their backup lacks a piece, or None.
fn missing_piece_line(names: &[String]) -> Option<String> {
    let (n, it) = match names.len() {
        0 => return None,
        1 => ("1 app".to_string(), "it"),
        n => (format!("{} apps", count(n)), "they"),
    };
    Some(format!(
        "Left out {n} whose backup is missing a piece, so {it} would not install whole: {}. Back up the phone again.",
        names.join(", ")
    ))
}

/// The line for apps left out because their folder in the backup could not be read, or None.
fn unreadable_line(apps: &[(String, PathBuf, std::io::Error)]) -> Option<String> {
    let (n, their) = match apps.len() {
        0 => return None,
        1 => ("1 app".to_string(), "its folder"),
        n => (format!("{} apps", count(n)), "their folders"),
    };
    let names: Vec<String> = apps
        .iter()
        .map(|(pkg, _, e)| format!("{pkg} ({e})"))
        .collect();
    Some(format!(
        "Left out {n} because {their} in the backup could not be read: {}. Check the drive, then restore again.",
        names.join(", ")
    ))
}

/// Lists every app of the phone's main user, then an end line, so a list cut short shows; a
/// list that failed says so. An app only in a work profile is not there for the user. A phone
/// whose `pm` does not take `--user` lists every app.
const PACKAGES: &str =
    "pm list packages --user 0 || pm list packages || echo __pb_failed; echo __pb_end=0";

/// The apps in what [`PACKAGES`] printed, or None when the list failed or did not come whole:
/// an app missing from a part of the list would look not installed. Every phone lists the
/// system itself, `android`.
fn parse_packages(out: &str) -> Option<HashSet<String>> {
    let mut lines: Vec<&str> = out.lines().map(|l| l.trim_end_matches('\r')).collect();
    if lines.pop() != Some("__pb_end=0") || lines.contains(&"__pb_failed") {
        return None;
    }
    let apps: HashSet<String> = lines
        .iter()
        .filter_map(|l| l.trim().strip_prefix("package:"))
        .map(String::from)
        .collect();
    apps.contains("android").then_some(apps)
}

/// Reinstalls the apps saved in a backup's `apps` folder (one folder of APKs per app) that are
/// not on the phone yet. Only the apps come back, not their data or logins.
/// With `check`, installs nothing and says what a restore would do. `only` limits it to those
/// APK files of the backup. Also returns how many apps failed to install.
pub fn restore_apps(
    device: &dyn Device,
    folder: &Path,
    only: Option<&HashSet<PathBuf>>,
    check: bool,
    report: &dyn Fn(Msg),
) -> Result<(String, usize), String> {
    let ScannedApps {
        mut packages,
        mut unreadable,
        mut root_error,
        apps_dir,
    } = scan_apps(folder)?;
    let mut unfit = Vec::new();
    if let Some(o) = only {
        (packages, unfit) = only_in(packages, o);
        unreadable.retain(|(_, dir, _)| o.iter().any(|p| p.starts_with(dir)));
        if !o.iter().any(|p| p.starts_with(&apps_dir)) {
            root_error = None;
        }
        // None of the picked files is an app: there is nothing to say about apps.
        if packages.is_empty() && unfit.is_empty() && unreadable.is_empty() && root_error.is_none()
        {
            return Ok((String::new(), 0));
        }
    }
    if packages.is_empty()
        && unfit.is_empty()
        && unreadable.is_empty()
        && let Some(err) = &root_error
    {
        return Ok((format!("Apps: {err}"), 1));
    }
    if let Some(root) = first_locked(packages.iter().flat_map(|p| &p.1).map(PathBuf::as_path)) {
        report(Msg::Locked(root));
        return Err(JobError::Locked.into());
    }
    if !device.connected() {
        return Err(DISCONNECTED_APPS.into());
    }
    crate::job::watch_phone(device);
    let Some(installed) = parse_packages(&device.shell(PACKAGES).unwrap_or_default()) else {
        if !device.connected() {
            return Err(DISCONNECTED_APPS.into());
        }
        return Err("The phone did not say which apps it has, so no app was installed. Unlock the phone, then restore again.".into());
    };
    let total = packages.len() + unfit.len() + unreadable.len();
    packages.retain(|(pkg, _)| !installed.contains(pkg));
    unfit.retain(|pkg| !installed.contains(pkg));
    unreadable.retain(|(pkg, _, _)| !installed.contains(pkg));
    // Only apps still to install are looked at: one already on the phone needs nothing. An
    // installer is sent only when it matches its checksum; a backup without a checksum list
    // installs no app, since nothing shows its installers are whole.
    report(Msg::Status("Checking the saved apps…".into()));
    if let Some(why) = hold_phone(device) {
        return Err(apps_ended(why));
    }
    let root = apps_root(folder);
    let sums = backup_sums(&root)?;
    let (mut damaged, mut unchecked, mut sets) = (Vec::new(), Vec::new(), Vec::new());
    for (pkg, apks) in packages {
        match whole_set(&apks) {
            None => unfit.push(pkg),
            Some(_) if sums.is_none() => unchecked.push(pkg),
            Some(set) => sets.push((pkg, set)),
        }
    }
    // Every installer is hashed once, a few at a time; Pause waits before each and Stop ends
    // the check. One that goes through a plain copy (sealed, or a path too long for adb.exe) is
    // checked as that copy is made, just before its app is installed, so it is read once; a
    // check alone makes no copies, so it hashes it here.
    let apks: Vec<&Path> = sets
        .iter()
        .flat_map(|(_, set)| set)
        .map(PathBuf::as_path)
        .collect();
    let later = |apk: &Path| !check && needs_copy(apk);
    let whole = match &sums {
        Some(sums) => par_map(
            &apks,
            |apk| {
                hold_phone(device).is_none()
                    && (later(apk) || saved_whole(&root, apk, sums, &stopped))
            },
            &mut |done| {
                report(Msg::Progress {
                    done,
                    total: apks.len(),
                    now: String::new(),
                })
            },
        ),
        None => Vec::new(),
    };
    if let Some(why) = hold_phone(device) {
        return Err(apps_ended(why));
    }
    let mut whole = whole.into_iter();
    packages = Vec::new();
    for (pkg, set) in sets {
        // Each app takes as many answers as it has installers; the next app's follow.
        let answers: Vec<bool> = whole.by_ref().take(set.len()).collect();
        match answers.len() == set.len() && answers.iter().all(|&w| w) {
            true => packages.push((pkg, set)),
            false => damaged.push(pkg),
        }
    }
    unfit.sort();
    let left_out_said = |damaged: &[String]| -> Vec<String> {
        [
            missing_piece_line(&unfit),
            damaged_line(damaged),
            unchecked_line(&unchecked),
        ]
        .into_iter()
        .flatten()
        .collect()
    };
    let left_out = unfit.len() + damaged.len() + unchecked.len() + unreadable.len();
    if check {
        let names: Vec<&str> = packages.iter().take(3).map(|(p, _)| p.as_str()).collect();
        report(Msg::Preview(Row {
            kind: "Apps",
            part: Part::Apps,
            in_backup: total,
            already: total
                .saturating_sub(packages.len())
                .saturating_sub(left_out),
            add: packages.len(),
            bytes: None,
            examples: names.iter().map(|n| (*n).to_string()).collect(),
        }));
        let mut said = match (packages.len(), left_out) {
            (0, 0) => "Apps: every saved app is already on the phone.".to_string(),
            (0, _) => "Apps: none will be installed.".to_string(),
            (n, 0) => format!(
                "Apps: will install {} of {}, for example {}. The rest are already on the phone.",
                count(n),
                count(total),
                names.join(", ")
            ),
            (n, _) => format!(
                "Apps: will install {} of {}, for example {}.",
                count(n),
                count(total),
                names.join(", ")
            ),
        };
        for line in left_out_said(&damaged)
            .into_iter()
            .chain(unreadable_line(&unreadable))
        {
            said += " ";
            said += &line;
        }
        if let Some(err) = &root_error {
            said += " ";
            said += err;
        }
        return Ok((said, unreadable.len() + usize::from(root_error.is_some())));
    }
    let (mut done, mut failed) = (0, Vec::new());
    for (pkg, _, e) in &unreadable {
        failed.push(format!("{pkg} (folder could not be read: {e})"));
    }
    // Plain copies of sealed installers and of those whose path is too long for adb.exe.
    let mut scratch = Scratch::new().ok();
    for (n, (pkg, apks)) in packages.iter().enumerate() {
        if let Some(why) = hold_phone(device) {
            return Err(apps_ended(why));
        }
        report(Msg::Status(format!(
            "Installing app {} of {}: {pkg}",
            n + 1,
            packages.len()
        )));
        // One folder per app, deleted after; an installer that cannot be opened fails the app,
        // and one copied that does not match its checksum leaves it out as damaged.
        let into = scratch.as_mut().and_then(|s| s.batch().ok());
        let mut opened = Vec::new();
        let mut whole = true;
        for apk in apks {
            let name = plain_path(apk);
            let name = name.file_name().unwrap_or_default().to_string_lossy();
            let got = match needs_copy(apk) {
                true => match sums.as_ref().and_then(|s| s.get(rel(&root, apk).as_str())) {
                    Some(sum) => {
                        Scratch::opened_if_whole_until(apk, &name, into.as_deref(), sum, &stopped)
                    }
                    None => Ok(None),
                },
                false => Ok(Some(apk.to_path_buf())),
            };
            match got {
                Ok(Some(copy)) => opened.push(copy),
                Ok(None) => {
                    whole = false;
                    break;
                }
                Err(_) => {
                    // A sealed file changed in any way no longer opens: its checksum tells
                    // damage from a file this computer could not read.
                    whole = !needs_copy(apk)
                        || sums
                            .as_ref()
                            .is_none_or(|s| saved_whole(&root, apk, s, &stopped));
                    opened.clear();
                    break;
                }
            }
        }
        // An installer whose reading Stop ended is neither damaged nor unreadable.
        if stopped() {
            return Err(STOPPED_APPS.into());
        }
        let installed = match (whole, opened.is_empty()) {
            (false, _) => None,
            (true, true) => Some(Err(
                "its installer files could not be opened on this computer",
            )),
            (true, false) => Some(device.install(&opened).map_err(|said| refused_why(&said))),
        };
        if let Some(dir) = into {
            let _ = fs::remove_dir_all(dir);
        }
        let Some(installed) = installed else {
            damaged.push(pkg.clone());
            continue;
        };
        match installed {
            Ok(()) => done += 1,
            // An install cut short by Stop is not the phone refusing the app.
            Err(_) if device.interrupted() == Some(JobError::Stopped) => {
                return Err(STOPPED_APPS.into());
            }
            Err(_) if !device.connected() => return Err(DISCONNECTED_APPS.into()),
            Err(why) => failed.push(format!("{pkg} ({why})")),
        }
    }
    let already = total - packages.len() - left_out;
    let mut msg = format!(
        "Installed {done} of {} {}. {} {} already on the phone.",
        count(total),
        if total == 1 { "app" } else { "apps" },
        count(already),
        were(already)
    );
    if !failed.is_empty() {
        msg += &format!(" Could not install: {}.", failed.join(", "));
    }
    for line in left_out_said(&damaged) {
        msg += " ";
        msg += &line;
    }
    if let Some(err) = &root_error {
        msg += " ";
        msg += err;
    }
    Ok((
        msg,
        failed.len()
            + unfit.len()
            + damaged.len()
            + unchecked.len()
            + usize::from(root_error.is_some()),
    ))
}

const DISCONNECTED_APPS: &str = "The phone was disconnected. Apps installed so far stay on the phone; plug it back in and restore again to continue.";

/// What an apps restore says when `why` ended it.
fn apps_ended(why: JobError) -> String {
    match why {
        JobError::Stopped => STOPPED_APPS.into(),
        JobError::AnotherPhone => why.to_string(),
        _ => DISCONNECTED_APPS.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backup::{CHECKSUMS, sha256};

    #[test]
    fn finds_saved_apps() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let app = root.join("apps").join("com.example");
        fs::create_dir_all(&app).unwrap();
        fs::write(app.join("base.apk"), "").unwrap();
        fs::write(app.join("split_config.en.APK"), "").unwrap();
        fs::write(app.join("notes.txt"), "").unwrap();
        fs::create_dir_all(root.join("apps").join("empty")).unwrap();
        let found = saved_apps(root).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].0, "com.example");
        assert_eq!(found[0].1.len(), 2);
    }

    #[test]
    fn the_helper_app_is_never_offered_for_restore() {
        let dir = tempfile::tempdir().unwrap();
        for package in ["org.phonebackup.companion", "com.example"] {
            let app = dir.path().join("apps").join(package);
            fs::create_dir_all(&app).unwrap();
            fs::write(app.join("base.apk"), "").unwrap();
        }
        let found = saved_apps(dir.path()).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].0, "com.example");
    }

    #[test]
    fn the_apps_folder_itself_can_be_picked() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("apps").join("com.example");
        fs::create_dir_all(&app).unwrap();
        fs::write(app.join("base.apk"), "").unwrap();
        assert_eq!(saved_apps(&dir.path().join("apps")).unwrap().len(), 1);
    }

    #[test]
    fn a_folder_without_saved_apps_says_so() {
        let dir = tempfile::tempdir().unwrap();
        assert!(saved_apps(dir.path()).err().unwrap().starts_with(NO_APPS));
    }

    #[test]
    fn installers_in_deeper_folders_are_not_apps() {
        let dir = tempfile::tempdir().unwrap();
        let deep = dir.path().join("apps").join("com.example").join("old");
        fs::create_dir_all(&deep).unwrap();
        fs::write(deep.join("base.apk"), "").unwrap();
        assert!(saved_apps(dir.path()).is_err());
    }

    #[cfg(unix)]
    #[cfg_attr(
        as_root,
        ignore = "root reads any file or folder, so none can be made unreadable"
    )]
    #[test]
    fn an_unreadable_app_folder_is_an_error_not_a_missing_app() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let apps = dir.path().join("apps");
        let app = apps.join("com.locked");
        let other = apps.join("com.example");
        fs::create_dir_all(&app).unwrap();
        fs::write(app.join("base.apk"), "").unwrap();
        fs::create_dir_all(&other).unwrap();
        fs::write(other.join("base.apk"), "").unwrap();
        fs::set_permissions(&app, fs::Permissions::from_mode(0o000)).unwrap();
        assert!(fs::read_dir(&app).is_err());
        let found = saved_apps(dir.path());
        fs::set_permissions(&app, fs::Permissions::from_mode(0o755)).unwrap();

        let e = found.unwrap_err();
        assert!(
            e.starts_with("Cannot read") && e.contains("com.locked"),
            "{e}"
        );
    }

    /// A phone that lists `android` and `installed`, and records what was installed.
    #[cfg(unix)]
    struct AppPhone {
        installs: std::sync::Mutex<Vec<Vec<PathBuf>>>,
        installed: Vec<String>,
    }

    #[cfg(unix)]
    impl AppPhone {
        fn new() -> Self {
            Self::with(&[])
        }

        fn with(installed: &[&str]) -> Self {
            Self {
                installs: std::sync::Mutex::new(Vec::new()),
                installed: installed.iter().map(|p| p.to_string()).collect(),
            }
        }
    }

    #[cfg(unix)]
    impl Device for AppPhone {
        fn serial(&self) -> &str {
            "test-phone"
        }
        fn id(&self) -> String {
            "TESTPHONE".into()
        }
        fn shell(&self, line: &str) -> Result<String, String> {
            match line == PACKAGES {
                true => {
                    let mut out = "package:android\n".to_string();
                    for pkg in &self.installed {
                        out.push_str(&format!("package:{pkg}\n"));
                    }
                    out.push_str("__pb_end=0\n");
                    Ok(out)
                }
                false => Ok(String::new()),
            }
        }
        fn shell_to_end(&self, line: &str) -> Result<String, String> {
            self.shell(line)
        }
        fn pull(&self, _: &[&str], _: &Path) {}
        fn push(&self, _: &[PathBuf], _: &str) -> Result<(), String> {
            Err("not in this test".into())
        }
        fn install(&self, apks: &[PathBuf]) -> Result<(), String> {
            self.installs.lock().unwrap().push(apks.to_vec());
            Ok(())
        }
        fn connected(&self) -> bool {
            true
        }
    }

    #[cfg(unix)]
    #[cfg_attr(
        as_root,
        ignore = "root reads any file or folder, so none can be made unreadable"
    )]
    #[test]
    fn a_backup_without_apps_and_an_unreadable_history_says_no_apps_and_restores_the_rest() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let history = dir.path().join("history");
        fs::create_dir_all(&history).unwrap();
        fs::set_permissions(&history, fs::Permissions::from_mode(0o000)).unwrap();
        assert!(fs::read_dir(&history).is_err());

        let apps = saved_apps(dir.path());
        let phone = AppPhone::new();
        let pick = crate::backup::Pick {
            files: false,
            apps: true,
            data: true,
            personal: [true; 4],
            ..Default::default()
        };
        let restored = crate::restore::files::restore_in(
            (&phone, "Test Phone"),
            dir.path(),
            pick,
            None,
            None,
            false,
            true,
            &|_| {},
        );
        fs::set_permissions(&history, fs::Permissions::from_mode(0o755)).unwrap();

        let e = apps.unwrap_err();
        assert!(e.starts_with(NO_APPS), "{e}");
        let (said, failed) = restored.unwrap();
        assert!(said.contains("Apps: none saved in this backup."), "{said}");
        assert!(
            said.contains("Contacts: none saved in this backup."),
            "{said}"
        );
        assert_eq!(failed, 0);
    }

    #[cfg(unix)]
    #[cfg_attr(
        as_root,
        ignore = "root reads any file or folder, so none can be made unreadable"
    )]
    #[test]
    fn an_unreadable_app_folder_is_reported_while_the_readable_app_still_installs() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let apps = dir.path().join("apps");
        let locked = apps.join("com.locked");
        let readable = apps.join("com.example");
        fs::create_dir_all(&locked).unwrap();
        fs::write(locked.join("base.apk"), "").unwrap();
        fs::create_dir_all(&readable).unwrap();
        fs::write(readable.join("base.apk"), "base").unwrap();
        let sum = sha256(&readable.join("base.apk")).unwrap();
        fs::write(
            dir.path().join(CHECKSUMS),
            format!("{sum}  apps/com.example/base.apk\n"),
        )
        .unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        assert!(fs::read_dir(&locked).is_err());
        let phone = AppPhone::new();
        let got = restore_apps(&phone, dir.path(), None, false, &|_| {});
        let only = HashSet::from([readable.join("base.apk")]);
        let picked = restore_apps(&AppPhone::new(), dir.path(), Some(&only), false, &|_| {});
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();

        let (msg, failed) = got.unwrap();
        assert!(
            phone
                .installs
                .lock()
                .unwrap()
                .iter()
                .any(|set| set.contains(&readable.join("base.apk"))),
            "{msg}"
        );
        assert!(
            msg.contains("com.locked") && msg.contains("folder could not be read"),
            "{msg}"
        );
        assert!(failed >= 1, "{failed}: {msg}");
        let (msg, failed) = picked.unwrap();
        assert_eq!(failed, 0, "{msg}");
        assert!(msg.starts_with("Installed 1 of 1 app"), "{msg}");
        assert!(!msg.contains("com.locked"), "{msg}");
    }

    #[cfg(unix)]
    #[cfg_attr(
        as_root,
        ignore = "root reads any file or folder, so none can be made unreadable"
    )]
    #[test]
    fn a_partly_readable_app_folder_is_left_out_whole_and_counted_once() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("apps").join("com.partly");
        fs::create_dir_all(&app).unwrap();
        fs::write(app.join("base.apk"), "").unwrap();
        fs::write(app.join("split.apk"), "").unwrap();
        // Listable, but its files cannot be read: each file errors, yet the folder counts once.
        fs::set_permissions(&app, fs::Permissions::from_mode(0o444)).unwrap();
        assert!(fs::read_dir(&app).is_ok());

        let scanned = scan_apps(dir.path()).unwrap();
        let restored = restore_apps(&AppPhone::new(), dir.path(), None, false, &|_| {});
        fs::set_permissions(&app, fs::Permissions::from_mode(0o755)).unwrap();

        assert!(scanned.packages.is_empty(), "{:?}", scanned.packages);
        assert_eq!(scanned.unreadable.len(), 1);
        assert_eq!(scanned.unreadable[0].0, "com.partly");
        let (msg, failed) = restored.unwrap();
        assert_eq!(failed, 1, "{msg}");
        assert_eq!(msg.matches("com.partly").count(), 1, "{msg}");
    }

    #[cfg(unix)]
    #[cfg_attr(
        as_root,
        ignore = "root reads any file or folder, so none can be made unreadable"
    )]
    #[test]
    fn an_already_installed_app_with_an_unreadable_folder_is_not_a_failure() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let locked = dir.path().join("apps").join("com.locked");
        fs::create_dir_all(&locked).unwrap();
        fs::write(locked.join("base.apk"), "").unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        assert!(fs::read_dir(&locked).is_err());
        let got = restore_apps(
            &AppPhone::with(&["com.locked"]),
            dir.path(),
            None,
            false,
            &|_| {},
        );
        let checked = restore_apps(
            &AppPhone::with(&["com.locked"]),
            dir.path(),
            None,
            true,
            &|_| {},
        );
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();

        let (msg, failed) = got.unwrap();
        assert_eq!(failed, 0, "{msg}");
        assert!(!msg.contains("Could not install"), "{msg}");
        assert!(!msg.contains("com.locked"), "{msg}");
        let (msg, failed) = checked.unwrap();
        assert_eq!(failed, 0, "{msg}");
        assert!(
            msg.contains("every saved app is already on the phone"),
            "{msg}"
        );
    }

    #[cfg(unix)]
    #[cfg_attr(
        as_root,
        ignore = "root reads any file or folder, so none can be made unreadable"
    )]
    #[test]
    fn an_unreadable_apps_folder_is_reported_and_personal_data_is_still_restored() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let apps = dir.path().join("apps");
        fs::create_dir_all(&apps).unwrap();
        fs::set_permissions(&apps, fs::Permissions::from_mode(0o000)).unwrap();
        assert!(fs::read_dir(&apps).is_err());

        let saved = saved_apps(dir.path());
        let phone = AppPhone::new();
        let pick = crate::backup::Pick {
            files: false,
            apps: true,
            data: true,
            personal: [true; 4],
            ..Default::default()
        };
        let restored = crate::restore::files::restore_in(
            (&phone, "Test Phone"),
            dir.path(),
            pick,
            None,
            None,
            false,
            true,
            &|_| {},
        );
        fs::set_permissions(&apps, fs::Permissions::from_mode(0o755)).unwrap();

        let e = saved.unwrap_err();
        assert!(
            e.starts_with(&format!("Cannot open {}: ", apps.display())),
            "{e}"
        );
        let (said, failed) = restored.unwrap();
        assert!(said.contains("Apps: Cannot open"), "{said}");
        assert!(
            said.contains("Contacts: none saved in this backup."),
            "{said}"
        );
        assert_eq!(failed, 1);
    }

    #[cfg(unix)]
    #[test]
    fn linked_app_folders_are_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let elsewhere = dir.path().join("elsewhere");
        fs::create_dir_all(&elsewhere).unwrap();
        fs::write(elsewhere.join("base.apk"), "").unwrap();
        let apps = dir.path().join("backup").join("apps");
        fs::create_dir_all(apps.join("com.real")).unwrap();
        fs::write(apps.join("com.real").join("base.apk"), "").unwrap();
        std::os::unix::fs::symlink(&elsewhere, apps.join("com.linked")).unwrap();
        std::os::unix::fs::symlink(elsewhere.join("base.apk"), apps.join("com.real/split.apk"))
            .unwrap();
        let found = saved_apps(&dir.path().join("backup")).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].0, "com.real");
        assert_eq!(found[0].1, [apps.join("com.real").join("base.apk")]);
    }

    #[test]
    fn an_app_list_without_its_end_line_is_refused() {
        assert_eq!(parse_packages("package:android\npackage:com.x\n"), None);
        assert_eq!(
            parse_packages("package:android\n__pb_failed\n__pb_end=0\n"),
            None
        );
        assert_eq!(parse_packages("package:com.x\n__pb_end=0\n"), None);
    }

    #[test]
    fn a_whole_app_list_is_read_as_before() {
        let apps = parse_packages("package:android\r\npackage:com.x\r\n__pb_end=0\r\n");

        assert_eq!(
            apps,
            Some(HashSet::from(["android".to_string(), "com.x".to_string()]))
        );
    }

    #[test]
    fn an_app_with_a_piece_left_out_of_the_move_is_dropped_whole() {
        let a = |p: &str| PathBuf::from(p);
        let packages = vec![
            ("old.app".to_string(), vec![a("apps/old.app/base.apk")]),
            (
                "new.app".to_string(),
                vec![a("apps/new.app/base.apk"), a("apps/new.app/split.apk")],
            ),
            ("whole.app".to_string(), vec![a("apps/whole.app/base.apk")]),
        ];
        let ran = HashSet::from([
            a("apps/new.app/base.apk"),
            a("apps/whole.app/base.apk"),
            a("files/x.jpg"),
        ]);

        let (kept, split) = only_in(packages, &ran);

        assert_eq!(
            kept,
            vec![("whole.app".to_string(), vec![a("apps/whole.app/base.apk")])]
        );
        assert_eq!(split, ["new.app"]);
    }

    #[test]
    fn an_app_without_a_base_piece_is_not_installed() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("apps/com.example");
        fs::create_dir_all(&app).unwrap();
        fs::write(app.join("split_config.en.apk"), "en").unwrap();

        assert_eq!(whole_set(&[app.join("split_config.en.apk")]), None);
    }

    #[test]
    fn an_app_whose_listed_piece_has_another_size_is_not_installed() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("apps/com.example");
        fs::create_dir_all(&app).unwrap();
        fs::write(app.join("base.apk"), "base").unwrap();
        fs::write(app.join(PIECES), "base.apk\t9\n").unwrap();

        assert_eq!(whole_set(&[app.join("base.apk")]), None);
    }

    #[test]
    fn only_the_listed_pieces_of_an_app_are_installed() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("apps/com.example");
        fs::create_dir_all(&app).unwrap();
        fs::write(app.join("base.apk"), "base").unwrap();
        fs::write(app.join("split_old.apk"), "old").unwrap();
        fs::write(app.join(PIECES), "base.apk\t4\n").unwrap();

        let set = whole_set(&[app.join("base.apk"), app.join("split_old.apk")]);

        assert_eq!(set, Some(vec![app.join("base.apk")]));
    }

    /// A backup holding one app of one installer, with its checksum.
    fn summed_app() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let apk = dir.path().join("apps/com.example/base.apk");
        fs::create_dir_all(apk.parent().unwrap()).unwrap();
        fs::write(&apk, "base").unwrap();
        let sum = sha256(&apk).unwrap();
        fs::write(
            dir.path().join(CHECKSUMS),
            format!("{sum}  apps/com.example/base.apk\n"),
        )
        .unwrap();
        (dir, apk)
    }

    #[test]
    fn an_installer_whose_checksum_differs_is_not_installed() {
        let (dir, apk) = summed_app();
        fs::write(&apk, "bad!").unwrap();
        let sums = backup_sums(dir.path()).unwrap().unwrap();

        assert!(!saved_whole(dir.path(), &apk, &sums, &|| false));
    }

    /// Every read of a file asks whether to stop first, so the asks count the reads.
    #[test]
    fn stop_while_an_installer_is_checked_ends_without_reading_the_rest() {
        let (dir, apk) = summed_app();
        fs::write(&apk, vec![7; 32 * (1 << 18)]).unwrap();
        let sums = BTreeMap::from([(
            BackupRel::new("apps/com.example/base.apk").unwrap(),
            sha256(&apk).unwrap(),
        )]);
        let asked = std::cell::Cell::new(0);
        let whole = |stop_at: usize| {
            asked.set(0);
            saved_whole(dir.path(), &apk, &sums, &|| {
                asked.set(asked.get() + 1);
                asked.get() >= stop_at
            })
        };

        assert!(whole(usize::MAX));
        // Its 32 reads and the one that finds its end.
        assert_eq!(asked.get(), 33);
        assert!(!whole(3));
        assert_eq!(asked.get(), 3);
    }

    #[test]
    fn a_checksum_held_in_capitals_still_matches() {
        let (dir, apk) = summed_app();
        let sum = sha256(&apk).unwrap().to_uppercase();
        let sums = BTreeMap::from([(
            crate::disk::BackupRel::fixed("apps/com.example/base.apk"),
            sum,
        )]);

        assert!(saved_whole(dir.path(), &apk, &sums, &|| false));
    }

    #[test]
    fn apps_left_out_for_want_of_a_checksum_list_are_named() {
        assert_eq!(unchecked_line(&[]), None);
        assert_eq!(
            unchecked_line(&["com.a".into(), "com.b".into()]).unwrap(),
            "Left out 2 apps because this backup has no checksum list, so nothing shows their installers were saved whole: com.a, com.b. Back up the phone again to make the list."
        );
    }

    #[test]
    fn an_installer_without_a_checksum_is_left_out_and_named() {
        let (dir, apk) = summed_app();
        let split = apk.with_file_name("split_en.apk");
        fs::write(&split, "en").unwrap();
        let sums = backup_sums(dir.path()).unwrap().unwrap();

        assert!(saved_whole(dir.path(), &apk, &sums, &|| false));
        assert!(!saved_whole(dir.path(), &split, &sums, &|| false));
        assert_eq!(
            damaged_line(&["com.example".into()]).unwrap(),
            "Left out 1 app whose installer is damaged or was not saved whole: com.example. Run Verify, then back up the phone again."
        );
    }
}
