//! Getting adb onto this computer and checking for a newer app release.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Google publishes no checksum for this download, so HTTPS is the only check on it.
const PLATFORM_TOOLS: &str =
    "https://dl.google.com/android/repository/platform-tools-latest-windows.zip";

fn system_root() -> PathBuf {
    std::env::var_os("SystemRoot").map_or_else(|| r"C:\Windows".into(), PathBuf::from)
}

/// Windows' own Explorer, by full path for the same reason as `windows_tool`.
pub fn explorer() -> Command {
    Command::new(system_root().join("explorer.exe"))
}

/// curl or tar from Windows itself. Never searched for: this app's folder may hold anything,
/// such as a Downloads folder with a file of the same name.
pub fn windows_tool(name: &str) -> Command {
    #[cfg_attr(not(windows), allow(unused_mut))]
    let mut c = Command::new(system_root().join("System32").join(name));
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut c, 0x0800_0000); // CREATE_NO_WINDOW
    c
}

/// Runs a Windows tool; on failure, what it printed.
fn run_tool(c: &mut Command) -> Result<(), String> {
    let out = c.output().map_err(|e| e.to_string())?;
    if out.status.success() {
        return Ok(());
    }
    Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
}

/// Downloads Google's Platform Tools next to this app, where `adb_path` looks. The caller has
/// the user's agreement to Google's terms.
pub fn get_adb() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let dir = exe.parent().ok_or("This app's folder cannot be found.")?;
    get_adb_into(dir)
}

fn get_adb_into(dir: &Path) -> Result<(), String> {
    let part = dir.join("platform-tools.part");
    let _ = fs::remove_dir_all(&part);
    fs::create_dir_all(&part).map_err(|e| {
        format!(
            "Cannot save to {}: {e}. Move this app to a folder you can change, such as your Desktop, then try again.",
            dir.display()
        )
    })?;
    let zip = part.join("platform-tools.zip");
    let result = run_tool(
        windows_tool("curl.exe")
            .args(["--fail", "--location", "--silent", "--show-error"])
            .args(["--proto", "=https", "--proto-redir", "=https"])
            // Give up on a dead connection, not on a slow one.
            .args([
                "--connect-timeout",
                "30",
                "--speed-limit",
                "1",
                "--speed-time",
                "60",
            ])
            .arg("--output")
            .arg(&zip)
            .arg(PLATFORM_TOOLS),
    )
    .map_err(|e| {
        format!("Could not download adb ({e}). Check the internet connection, then try again.")
    })
    .and_then(|()| install_adb(&zip, &part, dir));
    let _ = fs::remove_dir_all(&part);
    result
}

/// Asks GitHub where its latest-release address points. Some(version) when that is newer than
/// this app. Only ever called from a click.
pub fn check_update() -> Result<Option<String>, String> {
    let reach = |e: String| {
        format!("Could not reach GitHub ({e}). Check the internet connection, then try again.")
    };
    let out = windows_tool("curl.exe")
        .args(["--silent", "--show-error", "--proto", "=https"])
        .args(["--max-time", "30", "--output", "NUL"])
        .args(["--write-out", "%{redirect_url}"])
        .arg(concat!(env!("CARGO_PKG_REPOSITORY"), "/releases/latest"))
        .output()
        .map_err(|e| reach(e.to_string()))?;
    if !out.status.success() {
        return Err(reach(
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ));
    }
    newer_release(
        &String::from_utf8_lossy(&out.stdout),
        env!("CARGO_PKG_VERSION"),
    )
}

/// The version in a ".../releases/tag/v1.2.3" address, when it is newer than `current`.
fn newer_release(address: &str, current: &str) -> Result<Option<String>, String> {
    let numbers = |v: &str| {
        v.split('.')
            .map(|n| n.parse::<u32>().ok())
            .collect::<Option<Vec<_>>>()
    };
    let latest = address.rsplit_once("/tag/v").map_or("", |x| x.1.trim());
    let Some(new) = numbers(latest) else {
        return Err("GitHub's answer could not be read. Try again later.".into());
    };
    Ok((new > numbers(current).unwrap_or_default()).then(|| latest.to_string()))
}

/// Unpacks the download into `part`, a folder of its own, and moves it into place only once
/// adb.exe is there, so a broken download never leaves half a tool behind.
fn install_adb(zip: &Path, part: &Path, dir: &Path) -> Result<(), String> {
    run_tool(
        windows_tool("tar.exe")
            .arg("-xf")
            .arg(zip)
            .arg("-C")
            .arg(part),
    )
    .map_err(|e| format!("Could not unpack adb ({e}). Try again."))?;
    let unpacked = part.join("platform-tools");
    if !unpacked.join("adb.exe").is_file() {
        return Err("The download did not contain adb. Try again.".into());
    }
    let target = dir.join("platform-tools");
    if target.exists() {
        return Err(format!(
            "{} already exists without adb.exe in it. Move or rename that folder, then try again.",
            target.display()
        ));
    }
    fs::rename(&unpacked, &target)
        .map_err(|e| format!("Cannot save to {}: {e}. Try again.", dir.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn installs_adb_only_when_the_download_is_whole() {
        let root = std::env::temp_dir().join(format!("phone-backup-adb-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let (src, part, dir) = (root.join("src"), root.join("part"), root.join("app"));
        let tools = src.join("platform-tools");
        fs::create_dir_all(&tools).unwrap();
        fs::create_dir_all(&part).unwrap();
        fs::create_dir_all(&dir).unwrap();
        let zip_of = |name: &str| {
            let zip = root.join(name);
            let status = windows_tool("tar.exe")
                .arg("-a")
                .arg("-cf")
                .arg(&zip)
                .arg("-C")
                .arg(&src)
                .arg("platform-tools")
                .status()
                .unwrap();
            assert!(status.success());
            zip
        };
        fs::write(tools.join("readme.txt"), "").unwrap();
        let broken = zip_of("broken.zip");
        fs::write(tools.join("adb.exe"), "").unwrap();
        let whole = zip_of("whole.zip");

        assert!(install_adb(&broken, &part, &dir).is_err());
        assert!(!dir.join("platform-tools").exists());

        fs::remove_dir_all(part.join("platform-tools")).unwrap();
        install_adb(&whole, &part, &dir).unwrap();
        assert!(dir.join("platform-tools/adb.exe").is_file());

        // A folder already there is the user's: refuse, and leave it alone.
        fs::remove_file(dir.join("platform-tools/adb.exe")).unwrap();
        fs::write(dir.join("platform-tools/mine.txt"), "").unwrap();
        fs::remove_dir_all(part.join("platform-tools")).ok();
        assert!(install_adb(&whole, &part, &dir).is_err());
        assert!(dir.join("platform-tools/mine.txt").is_file());
        let _ = fs::remove_dir_all(&root);
    }

    /// Checks that Google's address still works: `cargo test google_adb -- --ignored`.
    #[cfg(windows)]
    #[test]
    #[ignore = "downloads about 8 MB from Google"]
    fn downloads_google_adb() {
        let dir = std::env::temp_dir().join(format!("phone-backup-google-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        get_adb_into(&dir).unwrap();
        let adb_exe = dir.join("platform-tools/adb.exe");
        assert!(
            Command::new(adb_exe)
                .arg("version")
                .status()
                .unwrap()
                .success()
        );
        assert!(!dir.join("platform-tools.part").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    /// Checks that GitHub's address still works: `cargo test github_update -- --ignored`.
    #[cfg(windows)]
    #[test]
    #[ignore = "asks GitHub over the internet"]
    fn github_update_address_answers() {
        println!("{:?}", check_update().unwrap());
    }

    #[test]
    fn spots_a_newer_release() {
        let at = |v: &str| format!("https://github.com/a/b/releases/tag/v{v}");
        let new = newer_release;
        assert_eq!(new(&at("0.10.0"), "0.9.0"), Ok(Some("0.10.0".into())));
        assert_eq!(new(&at("1.0.0"), "0.9.9"), Ok(Some("1.0.0".into())));
        assert_eq!(new(&at("0.9.0"), "0.9.0"), Ok(None));
        assert_eq!(new(&at("0.8.0"), "0.9.0"), Ok(None));
        assert!(new("", "0.9.0").is_err());
        assert!(new("https://github.com/a/b/releases", "0.9.0").is_err());
        assert!(new(&at("1.0.0-rc1"), "0.9.0").is_err());
    }
}
