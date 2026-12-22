//! The phone's apps from this computer: listed with their version, size and date, installed
//! from installer files and bundles, removed, turned off and on, saved to this computer, and
//! their settings opened on the phone.

use crate::backup::app_installers;
use crate::disk;
use crate::job::{Msg, stopped};
use crate::phone::{Device, sh_quote};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Path, PathBuf};

/// One app on the phone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppInfo {
    pub package: String,
    /// As the app says it, such as "2.24.1"; None when the phone does not say.
    pub version: Option<String>,
    /// Its installer files together; 0 for an app of the system's, which is not counted.
    pub size: u64,
    /// When it was installed or last updated (seconds since 1970), when known.
    pub updated: Option<i64>,
    /// Part of the phone's system, not installed by the user.
    pub system: bool,
    /// Turned off.
    pub off: bool,
}

/// Apps that keep the phone working: turning one off or removing it can leave the phone hard to
/// use, so the page never offers it.
const NEVER_TOUCH: &[&str] = &[
    "android",
    "com.android.systemui",
    "com.android.settings",
    "com.android.phone",
    "com.android.shell",
    "com.android.packageinstaller",
    "com.google.android.packageinstaller",
    "com.android.permissioncontroller",
    "com.google.android.permissioncontroller",
    "com.android.launcher3",
    "com.google.android.apps.nexuslauncher",
    "com.sec.android.app.launcher",
    "com.miui.home",
    "com.oneplus.launcher",
    "com.android.inputmethod.latin",
    "com.google.android.inputmethod.latin",
    "com.samsung.android.honeyboard",
    "com.google.android.gms",
    "com.android.vending",
    "com.android.bluetooth",
    "com.android.nfc",
    "com.android.server.telecom",
    "com.android.providers.telephony",
    "com.android.providers.settings",
    "com.android.providers.media",
    "com.android.providers.contacts",
    "com.android.providers.downloads",
    "com.android.externalstorage",
    "com.android.mtp",
];

/// True when `package` keeps the phone working and is never turned off or removed from here.
pub fn never_touch(package: &str) -> bool {
    NEVER_TOUCH.contains(&package)
}

/// Said in place of clearing an app's cache.
pub const NO_CACHE_CLEARING: &str = "Clearing another app's cache needs root on today's Android, so it is not offered. The app's own settings on the phone can clear it: use Open settings on the phone.";

/// The packages `pm list packages <flags> --user 0` names.
fn packages(phone: &dyn Device, flags: &str) -> Result<BTreeSet<String>, String> {
    let said = phone.shell(&format!(
        "pm list packages {flags} --user 0; echo __pb_end=0"
    ))?;
    if !said.contains("__pb_end=0") {
        return Err(NOT_LISTED.into());
    }
    Ok(said
        .lines()
        .filter_map(|l| l.trim().strip_prefix("package:"))
        .map(str::to_string)
        .collect())
}

const NOT_LISTED: &str =
    "The phone's apps could not be listed. Unlock the phone and keep it unlocked, then try again.";

/// Each of `packages`' version as `dumpsys package` gives it.
fn versions(phone: &dyn Device, packages: &[&String]) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for chunk in packages.chunks(40) {
        let list = chunk
            .iter()
            .map(|p| sh_quote(p))
            .collect::<Vec<_>>()
            .join(" ");
        let said = phone
            .shell(&format!(
                r#"for p in {list}; do echo "__pb_pkg $p"; dumpsys package "$p" | grep -m1 'versionName='; done"#
            ))
            .unwrap_or_default();
        out.extend(parse_versions(&said));
    }
    out
}

/// What the version line above printed: package to version.
fn parse_versions(said: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let mut at: Option<&str> = None;
    for line in said.lines().map(str::trim) {
        if let Some(pkg) = line.strip_prefix("__pb_pkg ") {
            at = Some(pkg);
        } else if let (Some(pkg), Some(v)) = (at, line.strip_prefix("versionName=")) {
            if !v.is_empty() && v != "null" {
                out.insert(pkg.to_string(), v.to_string());
            }
            at = None;
        }
    }
    out
}

/// Every app on the phone for the user (`--user 0`): the user's own first, then the system's,
/// each by name. Only reads.
pub fn list_apps(phone: &dyn Device) -> Result<Vec<AppInfo>, String> {
    let all = packages(phone, "")?;
    let system = packages(phone, "-s")?;
    let off = packages(phone, "-d")?;
    let mut sizes: BTreeMap<String, (u64, i64)> = BTreeMap::new();
    for (pkg, _, size, mtime) in app_installers(phone)? {
        let at = sizes.entry(pkg).or_default();
        at.0 = at.0.saturating_add(size);
        at.1 = at.1.max(mtime);
    }
    let own: Vec<&String> = all.iter().filter(|p| !system.contains(*p)).collect();
    let versions = versions(phone, &own);
    let mut apps: Vec<AppInfo> = all
        .iter()
        .filter(|p| !crate::phone::helper::is_helper(p))
        .map(|p| AppInfo {
            package: p.clone(),
            version: versions.get(p).cloned(),
            size: sizes.get(p).map_or(0, |s| s.0),
            updated: sizes.get(p).map(|s| s.1),
            system: system.contains(p),
            off: off.contains(p),
        })
        .collect();
    apps.sort_by(|a, b| (a.system, &a.package).cmp(&(b.system, &b.package)));
    Ok(apps)
}

/// Whether `pm` said it did what it was asked.
fn done(said: &str) -> bool {
    said.lines().any(|l| {
        l.trim() == "Success"
            || l.contains("new state: disabled")
            || l.contains("new state: enabled")
    })
}

/// Removes the app `package` for the user, keeping its data on the phone when `keep_data`, so
/// installing it again brings it back. Never an app the phone needs.
pub fn uninstall(phone: &dyn Device, package: &str, keep_data: bool) -> Result<(), String> {
    if never_touch(package) {
        return Err(KEEPS_PHONE_WORKING.into());
    }
    let keep = if keep_data { "-k " } else { "" };
    let said = phone.shell(&format!(
        "pm uninstall {keep}--user 0 {}",
        sh_quote(package)
    ))?;
    match done(&said) {
        true => Ok(()),
        false => Err(format!(
            "The phone did not remove {package}: {}",
            said.trim()
        )),
    }
}

const KEEPS_PHONE_WORKING: &str =
    "This app keeps the phone working, so it cannot be turned off or removed from here.";

/// Turns the app `package` off (`on` false) or on again. A turned-off app stays installed and
/// keeps its data; it just does not run or show. Never an app the phone needs.
pub fn set_on(phone: &dyn Device, package: &str, on: bool) -> Result<(), String> {
    if !on && never_touch(package) {
        return Err(KEEPS_PHONE_WORKING.into());
    }
    let what = if on { "enable" } else { "disable-user" };
    let said = phone.shell(&format!("pm {what} --user 0 {}", sh_quote(package)))?;
    match done(&said) {
        true => Ok(()),
        false => Err(format!(
            "The phone did not turn {package} {}: {}",
            if on { "on" } else { "off" },
            said.trim()
        )),
    }
}

/// Opens the app's own page in the phone's Settings, where its storage, permissions and cache
/// are.
pub fn open_settings(phone: &dyn Device, package: &str) -> Result<(), String> {
    phone.shell(&format!(
        "am start -a android.settings.APPLICATION_DETAILS_SETTINGS -d {}",
        sh_quote(&format!("package:{package}"))
    ))?;
    Ok(())
}

/// Saves the installer files of `package` into the folder `to` on this computer: one file as
/// `<package>.apk`, a set of several into a folder of that name. Never over a file already
/// there. Says where it saved.
pub fn save_apk(phone: &dyn Device, package: &str, to: &Path) -> Result<PathBuf, String> {
    let said = phone.shell(&format!("pm path {}; echo __pb_end=0", sh_quote(package)))?;
    if !said.contains("__pb_end=0") {
        return Err(NOT_LISTED.into());
    }
    let paths: Vec<&str> = said
        .lines()
        .filter_map(|l| l.trim().strip_prefix("package:"))
        .collect();
    if paths.is_empty() {
        return Err(format!(
            "The phone did not say where {package} is installed."
        ));
    }
    let name = disk::safe_name(package);
    let (dir, single) = match paths.len() {
        1 => (to.to_path_buf(), true),
        _ => (fresh(to, &name), false),
    };
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    for remote in &paths {
        let file_name = match single {
            true => format!("{name}.apk"),
            false => disk::safe_name(remote.rsplit('/').next().unwrap_or(remote)),
        };
        let target = fresh(&dir, &file_name);
        let part = disk::reserve(&target).map_err(|e| e.to_string())?;
        phone.pull(&[remote], &part);
        if std::fs::metadata(&part).map_or(0, |m| m.len()) == 0 {
            let _ = disk::delete(&part);
            return Err(format!("The phone did not send {remote}."));
        }
        disk::rename_patiently(&part, &target).map_err(|e| e.to_string())?;
        if single {
            return Ok(target);
        }
    }
    Ok(dir)
}

/// `name` in `dir`, or with " (2)"… when taken.
fn fresh(dir: &Path, name: &str) -> PathBuf {
    let first = dir.join(name);
    if !first.exists() {
        return first;
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s, format!(".{e}")),
        _ => (name, String::new()),
    };
    (2..)
        .map(|n| dir.join(format!("{stem} ({n}){ext}")))
        .find(|p| !p.exists())
        .unwrap_or(first)
}

/// The kinds of file Install takes: one installer, or a bundle of one app's split installers.
pub const INSTALLABLE: &[&str] = &["apk", "apks", "xapk", "apkm"];

/// Installs an app from `file`: an installer (`.apk`), a folder of one app's split installers,
/// or a bundle that holds them (`.apks`, `.xapk`, `.apkm`, which are zips). A bundle is opened
/// into a temporary folder here, and only its installers are sent. Says what it installed.
pub fn install(phone: &dyn Device, file: &Path, report: &dyn Fn(Msg)) -> Result<String, String> {
    let ext = file
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let name = file
        .file_name()
        .map_or(String::new(), |n| n.to_string_lossy().into_owned());
    report(Msg::Status(format!("Installing {name}…")));
    let mut scratch = None;
    let apks: Vec<PathBuf> = if file.is_dir() {
        let mut found: Vec<PathBuf> = std::fs::read_dir(file)
            .map_err(|e| e.to_string())?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("apk")))
            .collect();
        found.sort();
        found
    } else if ext == "apk" {
        vec![file.to_path_buf()]
    } else if INSTALLABLE.contains(&ext.as_str()) {
        let made = scratch.insert(crate::restore::Scratch::new().map_err(|e| e.to_string())?);
        let into = made.batch().map_err(|e| e.to_string())?;
        unpack(file, &into)?
    } else {
        return Err(format!(
            "{name} is not an app installer (.apk, .apks, .xapk or .apkm)."
        ));
    };
    if apks.is_empty() {
        return Err(format!("{name} holds no app installer."));
    }
    if stopped() {
        return Err("You stopped the install.".into());
    }
    phone.install(&apks).map_err(|e| {
        format!(
            "The phone did not install {name}: {}.",
            crate::phone::helper::refused_why(&e)
        )
    })?;
    Ok(format!("Installed {name}."))
}

/// Opens the bundle `zip` into `into`: its installers only, each under a plain name, never
/// another path inside it. The installers it held, sorted.
fn unpack(zip: &Path, into: &Path) -> Result<Vec<PathBuf>, String> {
    let file = std::fs::File::open(zip).map_err(|e| e.to_string())?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|_| format!("{} is not a bundle this app can open.", zip.display()))?;
    let mut out = Vec::new();
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| e.to_string())?;
        let Some(name) = entry
            .enclosed_name()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        else {
            continue;
        };
        if !entry.is_file() || !name.to_lowercase().ends_with(".apk") {
            continue;
        }
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes).map_err(|e| e.to_string())?;
        let at = fresh(into, &disk::safe_name(&name));
        disk::write_whole(&at, &bytes).map_err(|e| e.to_string())?;
        out.push(at);
    }
    out.sort();
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_read_for_each_package_and_a_missing_one_is_left_out() {
        let said = "__pb_pkg com.whatsapp\n    versionName=2.24.25.78\n__pb_pkg org.example.old\n__pb_pkg com.spotify.music\n    versionName=null\n";

        let got = parse_versions(said);

        assert_eq!(
            got.get("com.whatsapp").map(String::as_str),
            Some("2.24.25.78")
        );
        assert_eq!(got.len(), 1);
    }

    #[test]
    fn the_apps_a_phone_needs_are_never_offered() {
        assert!(never_touch("com.android.systemui"));
        assert!(never_touch("com.google.android.gms"));
        assert!(!never_touch("com.facebook.katana"));
    }

    #[test]
    fn a_bundle_gives_its_installers_and_nothing_else() {
        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path().join("app.xapk");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&bundle).unwrap());
        let plain = zip::write::SimpleFileOptions::default();
        for (name, body) in [
            ("com.app.apk", "base"),
            ("config.arm64_v8a.apk", "split"),
            ("manifest.json", "{}"),
            ("../../evil.apk", "outside"),
            ("Android/obb/com.app/main.obb", "data"),
        ] {
            zip.start_file(name, plain).unwrap();
            std::io::Write::write_all(&mut zip, body.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
        let into = dir.path().join("out");
        std::fs::create_dir(&into).unwrap();

        let apks = unpack(&bundle, &into).unwrap();

        let names: Vec<String> = apks
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["com.app.apk", "config.arm64_v8a.apk"]);
        assert!(!dir.path().join("evil.apk").exists());
    }
}
