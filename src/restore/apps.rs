//! Restoring saved apps to a phone.

use crate::job::{LOCKED, Msg, hold};
use crate::password::locked;
use crate::phone::{adb, connected, run, shell};
use crate::store::{copy_plain, is_sealed, plain_path, root_of};
use crate::words::{count, were};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

/// The start of `saved_apps`' error for a folder with no saved apps.
pub(super) const NO_APPS: &str = "This folder has no saved apps.";

/// (package, its APK files) for each app saved under the backup folder or its `apps` folder.
pub fn saved_apps(folder: &Path) -> Result<Vec<(String, Vec<PathBuf>)>, String> {
    let apps = if folder.join("apps").is_dir() {
        folder.join("apps")
    } else {
        folder.to_path_buf()
    };
    let mut packages: Vec<(String, Vec<PathBuf>)> = fs::read_dir(&apps)
        .map_err(|e| format!("Cannot open {}: {e}", apps.display()))?
        .flatten()
        .filter_map(|d| {
            let apks: Vec<PathBuf> = fs::read_dir(d.path())
                .ok()?
                .flatten()
                .map(|f| f.path())
                .filter(|p| {
                    plain_path(p)
                        .extension()
                        .is_some_and(|e| e.eq_ignore_ascii_case("apk"))
                })
                .collect();
            (!apks.is_empty()).then(|| (d.file_name().to_string_lossy().into_owned(), apks))
        })
        .collect();
    if packages.is_empty() {
        return Err(format!(
            "{NO_APPS} Choose the phone's backup folder, the one that holds the apps folder."
        ));
    }
    packages.sort();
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

/// Reinstalls the apps saved in a backup's `apps` folder (one folder of APKs per app) that are
/// not on the phone yet. Only the apps come back, not their data or logins.
/// With `check`, installs nothing and says what a restore would do. `only` limits it to those
/// APK files of the backup. Also returns how many apps failed to install.
pub fn restore_apps(
    serial: &str,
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
    if !connected(serial) {
        return Err(DISCONNECTED_APPS.into());
    }
    let installed = shell(serial, "pm list packages");
    let total = packages.len();
    packages.retain(|(pkg, _)| {
        !installed
            .lines()
            .any(|l| l.trim() == format!("package:{pkg}"))
    });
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
    for (n, (pkg, apks)) in packages.iter().enumerate() {
        if hold() {
            return Err("You stopped the restore. Apps installed so far stay on the phone.".into());
        }
        report(Msg::Status(format!(
            "Installing app {} of {}: {pkg}",
            n + 1,
            packages.len()
        )));
        // Sealed installers are opened into a temporary folder first, and deleted after.
        let tmp = std::env::temp_dir().join(format!("phone-backup-apks-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let opened: Vec<PathBuf> = apks
            .iter()
            .map(|a| match is_sealed(a) {
                false => Ok(a.clone()),
                true => fs::create_dir_all(&tmp).and_then(|()| {
                    copy_plain(
                        a,
                        &tmp.join(plain_path(a).file_name().unwrap_or_default()),
                        None,
                    )
                }),
            })
            .collect::<Result<_, _>>()
            .unwrap_or_default();
        let mut c = adb();
        c.args(["-s", serial, "install-multiple", "-r"])
            .args(&opened);
        let installed = !opened.is_empty() && String::from_utf8_lossy(&run(c)).contains("Success");
        let _ = fs::remove_dir_all(&tmp);
        if installed {
            done += 1;
        } else if !connected(serial) {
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
        let root = std::env::temp_dir().join(format!("phone-backup-test-{}", std::process::id()));
        let app = root.join("apps").join("com.example");
        fs::create_dir_all(&app).unwrap();
        fs::write(app.join("base.apk"), "").unwrap();
        fs::write(app.join("split_config.en.APK"), "").unwrap();
        fs::write(app.join("notes.txt"), "").unwrap();
        fs::create_dir_all(root.join("apps").join("empty")).unwrap();
        let found = saved_apps(&root).unwrap();
        // The apps folder itself works as well as the phone's folder.
        assert_eq!(saved_apps(&root.join("apps")).unwrap().len(), 1);
        fs::remove_dir_all(&root).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].0, "com.example");
        assert_eq!(found[0].1.len(), 2);
        assert!(saved_apps(&root).is_err());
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
