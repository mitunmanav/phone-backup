//! Getting adb onto this computer and checking for a newer app release.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

/// Google publishes no checksum for this download; besides HTTPS, adb.exe and its two DLLs
/// must carry Google's own valid code signature (see `signed_by_google`).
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

/// Downloads Google's Platform Tools into this app's tools folder, where `adb_path` looks. The
/// caller has the user's agreement to Google's terms.
pub fn get_adb() -> Result<(), String> {
    let dir = crate::disk::tools_dir().ok_or(crate::by_system!(
        "This app's folder cannot be found.",
        "Your home folder cannot be found."
    ))?;
    make_tools_dir(&dir)?;
    get_adb_into(&dir)
}

fn make_tools_dir(dir: &Path) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| cannot_save(dir, &e))
}

/// The tools folder could not be made. For a download that is already its second choice,
/// after this app's own folder, so moving the app is the way out. The Store version has
/// nowhere else to go, and neither does Linux, where the tools folder is always in the home folder.
fn cannot_save(dir: &Path, e: &std::io::Error) -> String {
    if crate::disk::is_packaged() || cfg!(target_os = "linux") {
        format!("Cannot save to {}: {e}. Try again.", dir.display())
    } else {
        format!(
            "Cannot save to {}: {e}. Move this app to a folder you can change, such as your Desktop, then try again.",
            dir.display()
        )
    }
}

fn get_adb_into(dir: &Path) -> Result<(), String> {
    let part = dir.join("platform-tools.part");
    let _ = fs::remove_dir_all(&part);
    fs::create_dir_all(&part).map_err(|e| cannot_save(dir, &e))?;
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
            // Platform Tools is about 8 MB; far more is not that download.
            .args(["--max-filesize", "200000000"])
            .arg("--output")
            .arg(&zip)
            .arg(PLATFORM_TOOLS),
    )
    .map_err(|e| {
        format!("Could not download adb ({e}). Check the internet connection, then try again.")
    })
    .and_then(|()| install_adb(&zip, &part, dir, &signed_by_google));
    let _ = fs::remove_dir_all(&part);
    result
}

/// The organization on Google's code signature, matched exactly.
#[cfg_attr(not(windows), allow(dead_code))]
const GOOGLE: &str = "Google LLC";

/// True when the program at `path` carries a valid code signature, from a certificate Windows
/// trusts, made out to Google. Anything else, an unsigned file included, is false.
#[cfg(windows)]
pub(crate) fn signed_by_google(path: &Path) -> bool {
    windows::signer(path).as_deref() == Some(GOOGLE)
}

/// Code signatures are a Windows matter: elsewhere nothing is downloaded.
#[cfg(not(windows))]
pub(crate) fn signed_by_google(_: &Path) -> bool {
    false
}

#[cfg(windows)]
mod windows {
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use windows_sys::Win32::Security::Cryptography::{
        CERT_NAME_ATTR_TYPE, CertGetNameStringW, szOID_ORGANIZATION_NAME,
    };
    use windows_sys::Win32::Security::WinTrust::{
        WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_DATA, WINTRUST_FILE_INFO, WTD_CHOICE_FILE,
        WTD_REVOKE_NONE, WTD_STATEACTION_CLOSE, WTD_STATEACTION_VERIFY, WTD_UI_NONE,
        WTHelperGetProvCertFromChain, WTHelperGetProvSignerFromChain,
        WTHelperProvDataFromStateData, WinVerifyTrust,
    };

    /// The name on the certificate that signed `path`, once Windows has checked that the
    /// signature is whole and comes from a certificate it trusts. None otherwise.
    pub(super) fn signer(path: &Path) -> Option<String> {
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        let mut file = WINTRUST_FILE_INFO {
            cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32,
            pcwszFilePath: wide.as_ptr(),
            ..Default::default()
        };
        let mut data = WINTRUST_DATA {
            cbStruct: size_of::<WINTRUST_DATA>() as u32,
            dwUIChoice: WTD_UI_NONE,
            fdwRevocationChecks: WTD_REVOKE_NONE,
            dwUnionChoice: WTD_CHOICE_FILE,
            dwStateAction: WTD_STATEACTION_VERIFY,
            ..Default::default()
        };
        data.Anonymous.pFile = &mut file;
        let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
        // SAFETY: `data` and `file` point at `wide`, which outlives both calls; the state the
        // check opens is closed again below whatever it found.
        let trusted =
            unsafe { WinVerifyTrust(std::ptr::null_mut(), &mut action, (&raw mut data).cast()) }
                == 0;
        let name = trusted.then(|| signer_name(data.hWVTStateData)).flatten();
        data.dwStateAction = WTD_STATEACTION_CLOSE;
        // SAFETY: closes the state the call above opened.
        unsafe { WinVerifyTrust(std::ptr::null_mut(), &mut action, (&raw mut data).cast()) };
        name
    }

    /// The organization (O) on the first signer's own certificate in a checked signature's
    /// state. Not its display name: that is the common name, which says less about who it is.
    fn signer_name(state: windows_sys::Win32::Foundation::HANDLE) -> Option<String> {
        // SAFETY: `state` is open; each pointer is checked before it is read, and the name is
        // written into a buffer of the length given.
        unsafe {
            let data = WTHelperProvDataFromStateData(state);
            if data.is_null() {
                return None;
            }
            let signer = WTHelperGetProvSignerFromChain(data, 0, 0, 0);
            if signer.is_null() {
                return None;
            }
            let cert = WTHelperGetProvCertFromChain(signer, 0);
            if cert.is_null() || (*cert).pCert.is_null() {
                return None;
            }
            let mut name = [0u16; 256];
            let len = CertGetNameStringW(
                (*cert).pCert,
                CERT_NAME_ATTR_TYPE,
                0,
                szOID_ORGANIZATION_NAME.cast(),
                name.as_mut_ptr(),
                name.len() as u32,
            ) as usize;
            // The length counts the closing NUL; 1 means no name.
            (len > 1).then(|| String::from_utf16_lossy(&name[..len - 1]))
        }
    }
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
    // A test version such as 1.0.0-rc1 reads as its numbers, and comes before 1.0.0 itself.
    let numbers = |v: &str| {
        let (numbers, test) = v.split_once('-').map_or((v, false), |(n, _)| (n, true));
        let numbers = numbers
            .split('.')
            .map(|n| n.parse::<u32>().ok())
            .collect::<Option<Vec<_>>>()?;
        Some((numbers, !test))
    };
    let latest = address.rsplit_once("/tag/v").map_or("", |x| x.1.trim());
    let Some(new) = numbers(latest) else {
        return Err("GitHub's answer could not be read. Try again later.".into());
    };
    Ok((new > numbers(current).unwrap_or_default()).then(|| latest.to_string()))
}

/// Unpacks the download into `part`, a folder of its own, and moves it into place only once
/// adb.exe is there and `signed` vouches for it and its DLLs, so a broken or changed download
/// never leaves a tool behind.
fn install_adb(
    zip: &Path,
    part: &Path,
    dir: &Path,
    signed: &dyn Fn(&Path) -> bool,
) -> Result<(), String> {
    run_tool(
        windows_tool("tar.exe")
            .arg("-xf")
            .arg(zip)
            .arg("-C")
            .arg(part),
    )
    .map_err(|e| format!("Could not unpack adb ({e}). Try again."))?;
    let unpacked = part.join("platform-tools");
    if !["adb.exe"]
        .iter()
        .chain(&ADB_DLLS)
        .all(|f| unpacked.join(f).is_file())
    {
        return Err("The download did not contain adb. Try again.".into());
    }
    if !["adb.exe"]
        .iter()
        .chain(&ADB_DLLS)
        .all(|f| signed(&unpacked.join(f)))
    {
        return Err(
            "The downloaded adb is not signed by Google, so it was not installed. Try again later."
                .into(),
        );
    }
    let target = dir.join("platform-tools");
    if target.exists() {
        return Err(format!(
            "{} already exists without adb.exe in it. Move or rename that folder, then try again.",
            target.display()
        ));
    }
    // Only the checked files go into place: the download holds other programs and DLLs, and
    // a DLL beside adb.exe would be loaded by it.
    let checked = part.join("checked");
    let kept = checked.join("platform-tools");
    fs::create_dir_all(&kept).map_err(|e| cannot_save(dir, &e))?;
    for f in ["adb.exe"].iter().chain(&ADB_DLLS) {
        crate::disk::rename_patiently(&unpacked.join(f), &kept.join(f))
            .map_err(|e| format!("Cannot save to {}: {e}. Try again.", dir.display()))?;
    }
    // A virus scanner may hold the new files for a moment while it looks at them.
    // On the same drive, a folder rename is all or nothing.
    let moved = retried(5, Duration::from_millis(500), || {
        crate::disk::rename_patiently(&kept, &target)
    });
    moved.map_err(|e| format!("Cannot save to {}: {e}. Try again.", dir.display()))
}

/// The files adb.exe will not start without, shipped beside it.
const ADB_DLLS: [&str; 2] = ["AdbWinApi.dll", "AdbWinUsbApi.dll"];

/// Runs `step` up to `tries` times, `nap` apart, until it works; its last error otherwise.
fn retried<T, E>(
    tries: usize,
    nap: Duration,
    mut step: impl FnMut() -> Result<T, E>,
) -> Result<T, E> {
    let mut result = step();
    for _ in 1..tries {
        if result.is_ok() {
            break;
        }
        std::thread::sleep(nap);
        result = step();
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tools_folder_that_cannot_be_made_names_the_way_out() {
        let e = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
        let text = cannot_save(Path::new("tools"), &e);
        assert!(text.starts_with("Cannot save to tools: "), "{text}");
        // Moving the program helps only where the tools folder can sit beside it.
        let moving_helps = cfg!(not(target_os = "linux")) && !crate::disk::is_packaged();
        assert_eq!(text.contains("Move this app"), moving_helps, "{text}");
    }

    /// Zips the `platform-tools` folder inside `src` into `zip`, as Google ships it.
    #[cfg(windows)]
    fn zip_platform_tools(src: &Path, zip: &Path) -> PathBuf {
        let status = windows_tool("tar.exe")
            .arg("-a")
            .arg("-cf")
            .arg(zip)
            .arg("-C")
            .arg(src)
            .arg("platform-tools")
            .status()
            .unwrap();
        assert!(status.success());
        zip.to_path_buf()
    }

    /// The download itself needs the internet (see `online`), so this unpacks a made-up one
    /// into a tools folder that does not exist yet, as `get_adb` does after downloading.
    #[cfg(windows)]
    #[test]
    fn adb_downloads_into_the_tools_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let src = root.join("src");
        fs::create_dir_all(src.join("platform-tools")).unwrap();
        fs::write(src.join("platform-tools/adb.exe"), "").unwrap();
        for dll in ADB_DLLS {
            fs::write(src.join("platform-tools").join(dll), "").unwrap();
        }
        let zip = zip_platform_tools(&src, &root.join("pt.zip"));
        let tools = root.join("Local").join("Phone Backup").join("tools");

        make_tools_dir(&tools).unwrap();
        let part = tools.join("platform-tools.part");
        fs::create_dir(&part).unwrap();
        install_adb(&zip, &part, &tools, &|_| true).unwrap();
        assert!(tools.join("platform-tools/adb.exe").is_file());
    }

    #[cfg(windows)]
    #[test]
    fn installs_adb_only_when_the_download_is_whole() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let (src, part, dir) = (root.join("src"), root.join("part"), root.join("app"));
        let tools = src.join("platform-tools");
        fs::create_dir_all(&tools).unwrap();
        fs::create_dir_all(&part).unwrap();
        fs::create_dir_all(&dir).unwrap();
        let zip_of = |name: &str| zip_platform_tools(&src, &root.join(name));
        fs::write(tools.join("readme.txt"), "").unwrap();
        let broken = zip_of("broken.zip");
        fs::write(tools.join("adb.exe"), "").unwrap();
        for dll in ADB_DLLS {
            fs::write(tools.join(dll), "").unwrap();
        }
        let whole = zip_of("whole.zip");

        assert!(install_adb(&broken, &part, &dir, &|_| true).is_err());
        assert!(!dir.join("platform-tools").exists());

        fs::remove_dir_all(part.join("platform-tools")).unwrap();
        install_adb(&whole, &part, &dir, &|_| true).unwrap();
        assert!(dir.join("platform-tools/adb.exe").is_file());

        // A folder already there is the user's: refuse, and leave it alone.
        fs::remove_file(dir.join("platform-tools/adb.exe")).unwrap();
        fs::write(dir.join("platform-tools/mine.txt"), "").unwrap();
        fs::remove_dir_all(part.join("platform-tools")).ok();
        assert!(install_adb(&whole, &part, &dir, &|_| true).is_err());
        assert!(dir.join("platform-tools/mine.txt").is_file());
    }

    #[cfg(windows)]
    #[test]
    fn a_download_without_the_files_adb_needs_is_not_installed() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let (src, part, dir) = (root.join("src"), root.join("part"), root.join("app"));
        fs::create_dir_all(src.join("platform-tools")).unwrap();
        fs::create_dir_all(&part).unwrap();
        fs::write(src.join("platform-tools/adb.exe"), "").unwrap();
        fs::write(src.join("platform-tools").join(ADB_DLLS[0]), "").unwrap();
        let zip = zip_platform_tools(&src, &root.join("pt.zip"));

        assert!(install_adb(&zip, &part, &dir, &|_| true).is_err());
        assert!(!dir.join("platform-tools").exists());
    }

    #[cfg(windows)]
    #[test]
    fn a_download_not_signed_by_google_is_not_installed() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let (src, part, dir) = (root.join("src"), root.join("part"), root.join("app"));
        let tools = src.join("platform-tools");
        fs::create_dir_all(&tools).unwrap();
        fs::create_dir_all(&part).unwrap();
        for file in ["adb.exe"].iter().chain(&ADB_DLLS) {
            fs::write(tools.join(file), "").unwrap();
        }
        let zip = zip_platform_tools(&src, &root.join("pt.zip"));
        let unsigned_dll = |f: &Path| f.extension().is_none_or(|e| e != "dll");

        let refused = install_adb(&zip, &part, &dir, &unsigned_dll).unwrap_err();
        assert!(refused.contains("not signed by Google"), "{refused}");
        assert!(!dir.join("platform-tools").exists());
    }

    #[cfg(windows)]
    #[test]
    fn an_extra_unsigned_dll_in_the_download_is_not_installed() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let (src, part, dir) = (root.join("src"), root.join("part"), root.join("app"));
        let tools = src.join("platform-tools");
        fs::create_dir_all(&tools).unwrap();
        fs::create_dir_all(&part).unwrap();
        fs::create_dir_all(&dir).unwrap();
        for file in ["adb.exe", "planted.dll", "fastboot.exe"]
            .iter()
            .chain(&ADB_DLLS)
        {
            fs::write(tools.join(file), "").unwrap();
        }
        let zip = zip_platform_tools(&src, &root.join("pt.zip"));
        let not_planted = |f: &Path| f.file_name().is_none_or(|n| n != "planted.dll");

        install_adb(&zip, &part, &dir, &not_planted).unwrap();
        let installed = dir.join("platform-tools");
        assert!(installed.join("adb.exe").is_file());
        assert!(ADB_DLLS.iter().all(|f| installed.join(f).is_file()));
        assert!(!installed.join("planted.dll").exists());
        assert!(!installed.join("fastboot.exe").exists());
    }

    #[cfg(windows)]
    #[test]
    fn only_a_program_signed_by_google_passes_the_check() {
        let tmp = tempfile::tempdir().unwrap();
        let unsigned = tmp.path().join("adb.exe");
        fs::write(&unsigned, "MZ").unwrap();
        assert!(!signed_by_google(&unsigned));

        // Signed, by Microsoft: a real signature, but not Google's.
        let windir = std::env::var_os("WINDIR").unwrap();
        let notepad = Path::new(&windir).join("System32").join("notepad.exe");
        if windows::signer(&notepad).is_some() {
            assert!(!signed_by_google(&notepad));
        }
    }

    #[test]
    fn a_move_refused_for_a_moment_is_tried_again() {
        let mut refusals = 2;
        let moved = retried(5, Duration::ZERO, || {
            if refusals > 0 {
                refusals -= 1;
                Err("in use")
            } else {
                Ok(())
            }
        });
        assert_eq!(moved, Ok(()));
    }

    #[test]
    fn a_move_still_refused_gives_up() {
        let mut tries = 0;
        let moved: Result<(), _> = retried(5, Duration::ZERO, || {
            tries += 1;
            Err("in use")
        });
        assert_eq!((moved, tries), (Err("in use"), 5));
    }

    /// Checks that Google's and GitHub's addresses still work. `cargo full` runs them.
    #[cfg(windows)]
    mod online {
        use super::*;

        /// Downloads about 8 MB from Google.
        #[test]
        #[ignore = "needs internet"]
        fn downloads_google_adb() {
            let tmp = tempfile::tempdir().unwrap();
            let dir = tmp.path();
            get_adb_into(dir).unwrap();
            let adb_exe = dir.join("platform-tools/adb.exe");
            assert!(signed_by_google(&adb_exe));
            assert!(
                Command::new(adb_exe)
                    .arg("version")
                    .status()
                    .unwrap()
                    .success()
            );
            assert!(!dir.join("platform-tools.part").exists());
        }

        #[test]
        #[ignore = "needs internet"]
        fn github_update_address_answers() {
            assert!(check_update().is_ok());
        }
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
        assert!(new(&at("1.0"), "0.9.0").is_ok());
        assert!(new(&at("one"), "0.9.0").is_err());
    }

    #[test]
    fn a_test_version_reads_as_its_numbers() {
        let at = |v: &str| format!("https://github.com/a/b/releases/tag/v{v}");
        let new = newer_release;
        assert_eq!(new(&at("1.0.0-rc1"), "0.9.0"), Ok(Some("1.0.0-rc1".into())));
        assert_eq!(new(&at("0.8.0"), "0.9.0-rc1"), Ok(None));
    }

    #[test]
    fn the_finished_release_is_newer_than_its_test_version() {
        let at = |v: &str| format!("https://github.com/a/b/releases/tag/v{v}");
        let new = newer_release;
        assert_eq!(new(&at("1.0.0"), "1.0.0-rc1"), Ok(Some("1.0.0".into())));
        assert_eq!(new(&at("1.0.0-rc1"), "1.0.0"), Ok(None));
    }
}
