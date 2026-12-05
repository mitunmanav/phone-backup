//! Restoring saved apps to a phone.

use super::scratch::Scratch;
use crate::disk::walk;
use crate::job::{LOCKED, Msg, hold};
use crate::password::locked;
use crate::phone::Device;
use crate::store::{is_sealed, plain_path, root_of};
use crate::words::{count, were};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

/// The start of `saved_apps`' error for a folder with no saved apps.
pub(super) const NO_APPS: &str = "This folder has no saved apps.";

/// (package, its APK files) for each app saved under the backup folder or its `apps` folder.
/// Links and junctions are left alone: an installer is only ever taken from the backup itself.
pub fn saved_apps(folder: &Path) -> Result<Vec<(String, Vec<PathBuf>)>, String> {
    let inner = folder.join("apps");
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
        if apk {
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

/// The apps of `packages` with only the APK files in `only`; apps left with none are dropped.
fn only_in(
    packages: Vec<(String, Vec<PathBuf>)>,
    only: &HashSet<PathBuf>,
) -> Vec<(String, Vec<PathBuf>)> {
    packages
        .into_iter()
        .map(|(pkg, apks)| (pkg, apks.into_iter().filter(|a| only.contains(a)).collect()))
        .filter(|(_, apks): &(String, Vec<PathBuf>)| !apks.is_empty())
        .collect()
}

/// Lists every app on the phone, then an end line, so a list cut short shows; a list that
/// failed says so.
const PACKAGES: &str = "pm list packages || echo __pb_failed; echo __pb_end=0";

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
    if let Some(o) = only {
        packages = only_in(packages, o);
    }
    if let Some(sealed) = packages.iter().flat_map(|p| &p.1).find(|a| is_sealed(a))
        && let Some(root) = root_of(sealed)
        && locked(&root)
    {
        report(Msg::Locked(root));
        return Err(LOCKED.into());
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
    let total = packages.len();
    packages.retain(|(pkg, _)| !installed.contains(pkg));
    if check {
        let names: Vec<&str> = packages.iter().take(3).map(|(p, _)| p.as_str()).collect();
        let said = match packages.len() {
            0 => "Apps: every saved app is already on the phone.".into(),
            n => format!(
                "Apps: will install {} of {}, for example {}. The rest are already on the phone.",
                count(n),
                count(total),
                names.join(", ")
            ),
        };
        return Ok((said, 0));
    }
    let (mut done, mut failed) = (0, Vec::new());
    // Plain copies of sealed installers and of those whose path is too long for adb.exe.
    let mut scratch = Scratch::new().ok();
    for (n, (pkg, apks)) in packages.iter().enumerate() {
        if hold() {
            return Err("You stopped the restore. Apps installed so far stay on the phone.".into());
        }
        report(Msg::Status(format!(
            "Installing app {} of {}: {pkg}",
            n + 1,
            packages.len()
        )));
        // One folder per app, deleted after; an installer that cannot be opened fails the app.
        let into = scratch.as_mut().and_then(|s| s.batch().ok());
        let opened: Vec<PathBuf> = apks
            .iter()
            .map(|a| {
                let name = plain_path(a);
                let name = name.file_name().unwrap_or_default().to_string_lossy();
                Scratch::pushable(a, &name, 0, into.as_deref())
            })
            .collect::<Result<_, _>>()
            .unwrap_or_default();
        let installed = !opened.is_empty() && device.install(&opened).is_ok();
        if let Some(dir) = into {
            let _ = fs::remove_dir_all(dir);
        }
        if installed {
            done += 1;
        } else if !device.connected() {
            return Err(DISCONNECTED_APPS.into());
        } else {
            failed.push(pkg.clone());
        }
    }
    let already = total - packages.len();
    let mut msg = format!(
        "Installed {done} of {} {}. {} {} already on the phone.",
        count(total),
        if total == 1 { "app" } else { "apps" },
        count(already),
        were(already)
    );
    if !failed.is_empty() {
        msg += &format!(
            " Could not install: {}. The phone may block apps from unknown sources or need a newer Android.",
            failed.join(", ")
        );
    }
    Ok((msg, failed.len()))
}

const DISCONNECTED_APPS: &str = "The phone was disconnected. Apps installed so far stay on the phone; plug it back in and restore again to continue.";

#[cfg(test)]
mod tests {
    use super::*;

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
    fn scopes_apps_to_one_run() {
        let a = |p: &str| PathBuf::from(p);
        let packages = vec![
            ("old.app".to_string(), vec![a("apps/old.app/base.apk")]),
            (
                "new.app".to_string(),
                vec![a("apps/new.app/base.apk"), a("apps/new.app/split.apk")],
            ),
        ];
        let ran = HashSet::from([a("apps/new.app/base.apk"), a("files/x.jpg")]);
        assert_eq!(
            only_in(packages, &ran),
            vec![("new.app".to_string(), vec![a("apps/new.app/base.apk")])]
        );
    }
}
