//! Restoring saved apps to a phone.

use super::files::backup_sums;
use super::scratch::{Scratch, needs_copy};
use crate::backup::{PIECES, rel, sha256};
use crate::disk::{BackupRel, BackupRoot, walk};
use crate::job::{JobError, Msg, hold, par_map, stopped};
use crate::phone::helper::{is_helper, refused_why};
use crate::phone::{Device, Piece, StreamedInstall};
use crate::store::{StoredFile, first_locked, plain_path, plain_size, read_text, stored};
use crate::words::{count, were};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

/// The start of `saved_apps`' error for a folder with no saved apps.
pub(super) const NO_APPS: &str = "This folder has no saved apps.";

/// (package, its APK files) for each app saved under the backup folder or its `apps` folder.
/// Links and junctions are left alone: an installer is only ever taken from the backup itself.
pub fn saved_apps(folder: &Path) -> Result<Vec<(String, Vec<PathBuf>)>, String> {
    let inner = folder.at(&BackupRel::fixed("apps"));
    let apps = match fs::symlink_metadata(&inner) {
        Ok(m) if m.is_dir() => inner,
        _ => folder.to_path_buf(),
    };
    if let Err(e) = fs::read_dir(&apps) {
        return Err(format!("Cannot open {}: {e}", apps.display()));
    }
    // Only `<package>/<file>`: deeper folders are not part of a saved app.
    let found = walk(&apps, |rel| rel.contains('/'));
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
    let packages: Vec<(String, Vec<PathBuf>)> = by_package.into_iter().collect();
    if packages.is_empty() {
        return Err(format!(
            "{NO_APPS} Choose the phone's backup folder, the one that holds the apps folder."
        ));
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

/// True when the installer at `apk` has a checksum in `sums` and still matches it.
fn saved_whole(root: &Path, apk: &Path, sums: &BTreeMap<crate::disk::BackupRel, String>) -> bool {
    sums.get(rel(root, apk).as_str())
        .is_some_and(|sum| sha256(apk).is_ok_and(|now| now.eq_ignore_ascii_case(sum)))
}

/// What became of one app's install.
enum Outcome {
    /// The phone installed it.
    Done,
    /// It was left out as damaged.
    Damaged,
    /// The phone did not install it, for this reason.
    Failed(&'static str),
    /// Stop ended the restore.
    Stopped,
    /// An unplug ended the restore.
    Unplugged,
}

/// Installs an app the plain way: sealed installers and those whose path is too long for
/// adb.exe become copies in a scratch batch folder, the rest go as they are, and all go to
/// [`Device::install`]. A folder is made only when an installer needs a copy, and is deleted
/// after.
fn install_by_copy(
    device: &dyn Device,
    root: &Path,
    apks: &[PathBuf],
    sums: Option<&BTreeMap<BackupRel, String>>,
    scratch: &mut Scratch,
) -> Outcome {
    let into = if apks.iter().any(|apk| needs_copy(apk)) {
        scratch.batch().ok()
    } else {
        None
    };
    let mut opened = Vec::new();
    let mut whole = true;
    for apk in apks {
        let name = plain_path(apk);
        let name = name.file_name().unwrap_or_default().to_string_lossy();
        let got = match needs_copy(apk) {
            true => match sums.and_then(|s| s.get(rel(root, apk).as_str())) {
                Some(sum) => Scratch::opened_if_whole(apk, &name, into.as_deref(), sum),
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
                whole = !needs_copy(apk) || sums.is_none_or(|s| saved_whole(root, apk, s));
                opened.clear();
                break;
            }
        }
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
    match installed {
        None => Outcome::Damaged,
        Some(Ok(())) => Outcome::Done,
        // An install cut short by Stop is not the phone refusing the app.
        Some(Err(_)) if device.interrupted() == Some(JobError::Stopped) => Outcome::Stopped,
        Some(Err(_)) if !device.connected() => Outcome::Unplugged,
        Some(Err(why)) => Outcome::Failed(why),
    }
}

/// Installs an app with at least one installer that [`needs_copy`] by
/// [`Device::install_streamed`], each installer read and checked as it goes. A phone that
/// cannot stream, or an installer whose size cannot be learned, falls back to
/// [`install_by_copy`].
fn install_by_stream(
    device: &dyn Device,
    root: &Path,
    apks: &[PathBuf],
    sums: Option<&BTreeMap<BackupRel, String>>,
    scratch: &mut Scratch,
) -> Outcome {
    let Some(sums) = sums else {
        return Outcome::Damaged;
    };
    let sizes: Option<Vec<u64>> = apks
        .iter()
        .map(|apk| {
            fs::metadata(apk)
                .ok()
                .and_then(|m| plain_size(apk, m.len()))
        })
        .collect();
    let Some(sizes) = sizes else {
        return install_by_copy(device, root, apks, Some(sums), scratch);
    };
    let listed: Option<Vec<&str>> = apks
        .iter()
        .map(|apk| sums.get(rel(root, apk).as_str()).map(String::as_str))
        .collect();
    let Some(listed) = listed else {
        return Outcome::Damaged;
    };
    let mut pieces: Vec<Piece<'_>> = apks
        .iter()
        .zip(sizes)
        .zip(listed)
        .map(|((apk, size), sum)| Piece {
            size,
            sum,
            open: Box::new({
                let apk = apk.clone();
                move || StoredFile::at(&apk).open_listed()
            }),
        })
        .collect();
    match device.install_streamed(&mut pieces) {
        StreamedInstall::Without => install_by_copy(device, root, apks, Some(sums), scratch),
        StreamedInstall::Done => Outcome::Done,
        StreamedInstall::Refused(said) => Outcome::Failed(refused_why(&said)),
        StreamedInstall::Damaged => Outcome::Damaged,
        StreamedInstall::Unreadable(at) => {
            match apks.get(at).is_some_and(|apk| saved_whole(root, apk, sums)) {
                true => Outcome::Failed("its installer files could not be opened on this computer"),
                false => Outcome::Damaged,
            }
        }
        StreamedInstall::Halted => match device.interrupted() == Some(JobError::Stopped) {
            true => Outcome::Stopped,
            false => Outcome::Unplugged,
        },
    }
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
    let mut packages = saved_apps(folder)?;
    let mut unfit = Vec::new();
    if let Some(o) = only {
        (packages, unfit) = only_in(packages, o);
        // None of the picked files is an app: there is nothing to say about apps.
        if packages.is_empty() && unfit.is_empty() {
            return Ok((String::new(), 0));
        }
    }
    if let Some(root) = first_locked(packages.iter().flat_map(|p| &p.1).map(PathBuf::as_path)) {
        report(Msg::Locked(root));
        return Err(JobError::Locked.into());
    }
    if !device.connected() {
        return Err(DISCONNECTED_APPS.into());
    }
    let Some(installed) = parse_packages(&device.shell(PACKAGES).unwrap_or_default()) else {
        if !device.connected() {
            return Err(DISCONNECTED_APPS.into());
        }
        return Err("The phone did not say which apps it has, so no app was installed. Unlock the phone, then restore again.".into());
    };
    let total = packages.len() + unfit.len();
    packages.retain(|(pkg, _)| !installed.contains(pkg));
    unfit.retain(|pkg| !installed.contains(pkg));
    // Only apps still to install are looked at: one already on the phone needs nothing. An
    // installer is sent only when it matches its checksum; a backup without a checksum list
    // installs no app, since nothing shows its installers are whole.
    report(Msg::Status("Checking the saved apps…".into()));
    if hold() {
        return Err(STOPPED_APPS.into());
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
    // the check. One that needs a copy of its plain bytes (sealed, or a path too long for
    // adb.exe) is checked as it is sent or copied, just before its app is installed, so it is
    // read once; a check alone sends nothing and makes no copy, so it hashes it here.
    let apks: Vec<&Path> = sets
        .iter()
        .flat_map(|(_, set)| set)
        .map(PathBuf::as_path)
        .collect();
    let later = |apk: &Path| !check && needs_copy(apk);
    let whole = match &sums {
        Some(sums) => par_map(
            &apks,
            |apk| !hold() && (later(apk) || saved_whole(&root, apk, sums)),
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
    if stopped() {
        return Err(STOPPED_APPS.into());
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
    let left_out = unfit.len() + damaged.len() + unchecked.len();
    if check {
        let names: Vec<&str> = packages.iter().take(3).map(|(p, _)| p.as_str()).collect();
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
        for line in left_out_said(&damaged) {
            said += " ";
            said += &line;
        }
        return Ok((said, 0));
    }
    let (mut done, mut failed) = (0, Vec::new());
    // Plain copies for installers that need one and do not go by stream.
    let mut scratch = Scratch::new();
    for (n, (pkg, apks)) in packages.iter().enumerate() {
        if hold() {
            return Err(STOPPED_APPS.into());
        }
        report(Msg::Status(format!(
            "Installing app {} of {}: {pkg}",
            n + 1,
            packages.len()
        )));
        let ended = match apks.iter().any(|apk| needs_copy(apk)) {
            true => install_by_stream(device, &root, apks, sums.as_ref(), &mut scratch),
            false => install_by_copy(device, &root, apks, sums.as_ref(), &mut scratch),
        };
        match ended {
            Outcome::Done => done += 1,
            Outcome::Damaged => damaged.push(pkg.clone()),
            Outcome::Failed(why) => failed.push(format!("{pkg} ({why})")),
            Outcome::Stopped => return Err(STOPPED_APPS.into()),
            Outcome::Unplugged => return Err(DISCONNECTED_APPS.into()),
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
    Ok((
        msg,
        failed.len() + unfit.len() + damaged.len() + unchecked.len(),
    ))
}

const DISCONNECTED_APPS: &str = "The phone was disconnected. Apps installed so far stay on the phone; plug it back in and restore again to continue.";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backup::CHECKSUMS;
    use crate::password::{Scope, forget, protect, set_password};
    use std::io::Read;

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

        assert!(!saved_whole(dir.path(), &apk, &sums));
    }

    #[test]
    fn a_checksum_held_in_capitals_still_matches() {
        let (dir, apk) = summed_app();
        let sum = sha256(&apk).unwrap().to_uppercase();
        let sums = BTreeMap::from([(
            crate::disk::BackupRel::fixed("apps/com.example/base.apk"),
            sum,
        )]);

        assert!(saved_whole(dir.path(), &apk, &sums));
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

        assert!(saved_whole(dir.path(), &apk, &sums));
        assert!(!saved_whole(dir.path(), &split, &sums));
        assert_eq!(
            damaged_line(&["com.example".into()]).unwrap(),
            "Left out 1 app whose installer is damaged or was not saved whole: com.example. Run Verify, then back up the phone again."
        );
    }

    /// A backup folder with a password for everything, holding one made-up app whose only
    /// installer is `apk` and is sealed by `protect`.
    fn locked_app_backup(apk: &[u8]) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let app = root.join("apps").join("org.example.locked");
        fs::create_dir_all(&app).unwrap();
        let apk_at = app.join("base.apk");
        fs::write(&apk_at, apk).unwrap();
        fs::write(app.join(PIECES), format!("base.apk\t{}\n", apk.len())).unwrap();
        let sum = sha256(&apk_at).unwrap();
        fs::write(
            root.join(CHECKSUMS),
            format!("{sum}  apps/org.example.locked/base.apk\n"),
        )
        .unwrap();
        set_password(&root, "pw", Scope::All).unwrap();
        protect(&root, &|_| {}).unwrap();
        (dir, root)
    }

    #[test]
    fn a_locked_app_backup_opens_to_the_same_bytes() {
        let bytes: &[u8] = b"a made-up installer for the phone";
        let (_dir, root) = locked_app_backup(bytes);
        let phone = MadeUpPhone {
            streams: true,
            reads: std::sync::Mutex::new(Vec::new()),
        };

        let (said, failed) = restore_apps(&phone, &root, None, false, &|_| {}).unwrap();

        assert_eq!(failed, 0, "{said}");
        assert!(said.starts_with("Installed 1 of 1 app."), "{said}");
        let reads = phone.reads.lock().unwrap();
        assert_eq!(reads.len(), 1, "{reads:?}");
        assert_eq!(reads.first().map(Vec::as_slice), Some(bytes));
        forget(&root);
    }

    /// A phone with no apps that refuses adb's install; with `streams`, it takes an app sent as a
    /// stream and keeps its bytes in `reads`.
    struct MadeUpPhone {
        streams: bool,
        reads: std::sync::Mutex<Vec<Vec<u8>>>,
    }

    impl Device for MadeUpPhone {
        fn install_streamed(&self, pieces: &mut [Piece<'_>]) -> StreamedInstall {
            if !self.streams {
                return StreamedInstall::Without;
            }
            let read = pieces.first_mut().and_then(|piece| {
                (piece.open)().ok().and_then(|(mut from, _)| {
                    let mut bytes = Vec::new();
                    from.read_to_end(&mut bytes).ok().map(|_| bytes)
                })
            });
            match read {
                Some(bytes) => {
                    self.reads.lock().unwrap().push(bytes);
                    StreamedInstall::Done
                }
                None => StreamedInstall::Unreadable(0),
            }
        }

        fn serial(&self) -> &str {
            "made-up"
        }

        fn id(&self) -> String {
            "made-up".into()
        }

        fn shell_to_end(&self, _: &str) -> Result<String, String> {
            Ok(String::new())
        }

        fn shell(&self, _: &str) -> Result<String, String> {
            Ok("package:android\n__pb_end=0\n".into())
        }

        fn pull(&self, _: &[&str], _: &Path) {}

        fn push(&self, _: &[PathBuf], _: &str) -> Result<(), String> {
            Ok(())
        }

        fn install(&self, _: &[PathBuf]) -> Result<(), String> {
            Err("Failure".into())
        }

        fn connected(&self) -> bool {
            true
        }
    }

    #[test]
    fn an_app_that_needs_no_copy_makes_no_scratch_folder() {
        let dir = tempfile::tempdir().unwrap();
        let apk = dir.path().join("apps/com.example/base.apk");
        fs::create_dir_all(apk.parent().unwrap()).unwrap();
        fs::write(&apk, "base").unwrap();
        let scratch_base = dir.path().join("scratch");
        fs::create_dir(&scratch_base).unwrap();
        let mut scratch = Scratch::new_in(&scratch_base);
        let phone = MadeUpPhone {
            streams: true,
            reads: std::sync::Mutex::new(Vec::new()),
        };

        let ended = install_by_copy(
            &phone,
            dir.path(),
            std::slice::from_ref(&apk),
            None,
            &mut scratch,
        );

        assert!(matches!(ended, Outcome::Failed(_)));
        assert_eq!(fs::read_dir(&scratch_base).unwrap().count(), 0);
    }

    #[test]
    fn a_sealed_installer_that_matches_its_sum_but_does_not_open_is_not_blamed_on_the_phone() {
        let dir = tempfile::tempdir().unwrap();
        let apk = dir.path().join("apps/com.example/base.apk.pbenc");
        fs::create_dir_all(apk.parent().unwrap()).unwrap();
        fs::write(&apk, "x".repeat(500)).unwrap();
        let sums = BTreeMap::from([(
            BackupRel::fixed("apps/com.example/base.apk.pbenc"),
            sha256(&apk).unwrap(),
        )]);
        let mut scratch = Scratch::new();

        for streams in [true, false] {
            let ended = install_by_stream(
                &MadeUpPhone {
                    streams,
                    reads: std::sync::Mutex::new(Vec::new()),
                },
                dir.path(),
                std::slice::from_ref(&apk),
                Some(&sums),
                &mut scratch,
            );

            let Outcome::Failed(why) = ended else {
                panic!("streams {streams}: it counted as damaged, installed or ended");
            };
            assert_eq!(
                why, "its installer files could not be opened on this computer",
                "streams {streams}"
            );
        }
    }

    mod on_phone {
        use super::*;
        use crate::phone::{AdbDevice, adb, run, shell};

        fn serial() -> String {
            std::env::var("PB_E2E_SERIAL").expect("PB_E2E_SERIAL")
        }

        /// A locked backup's app is left out as damaged when its sealed installer is damaged,
        /// and restored to the phone when it is whole, on Android 14 and Android 6.
        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn a_locked_app_is_restored_to_the_phone_and_a_damaged_one_is_not() {
            let serial = serial();
            let package = crate::phone::helper::PACKAGE;
            let apk = crate::phone::helper::APK;
            assert!(
                !apk.is_empty(),
                "Build the helper app first (step 3 of docs/PHONE-CHECKLIST.md): this build has no helper APK."
            );
            let uninstall = || {
                let mut c = adb();
                c.args(["-s", serial.as_str(), "uninstall", package]);
                let _ = run(c);
            };
            let package_path = || shell(&serial, &format!("pm path {package}"));

            uninstall();
            let (_dir, root) = locked_app_backup(apk);
            let sealed = root.join("apps/org.example.locked/base.apk.pbenc");
            let whole = fs::read(&sealed).unwrap();
            let mut damaged = whole.clone();
            let last = damaged.len() - 1;
            damaged[last] ^= 1;
            fs::write(&sealed, &damaged).unwrap();
            let device = AdbDevice::new(serial.clone());

            let (said, failed) = restore_apps(&device, &root, None, false, &|_| {}).unwrap();

            assert!(said.contains("whose installer is damaged"), "{said}");
            assert_eq!(failed, 1, "{said}");
            let listed = package_path();
            assert!(
                !listed
                    .lines()
                    .any(|line| line.trim().starts_with("package:")),
                "damaged restore installed {package}: {listed}"
            );

            fs::write(&sealed, &whole).unwrap();
            let (said, failed) = restore_apps(&device, &root, None, false, &|_| {}).unwrap();

            assert_eq!(failed, 0, "{said}");
            assert!(said.contains("Installed 1 of 1 app."), "{said}");
            let listed = package_path();
            assert!(
                listed
                    .lines()
                    .any(|line| line.trim().starts_with("package:")),
                "restored app is not on the phone: {listed}"
            );
            uninstall();
            forget(&root);
        }
    }
}
