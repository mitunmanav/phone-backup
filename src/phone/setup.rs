//! Getting adb onto this computer and checking for a newer app release.

use crate::phone::adb::AdbState;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

/// Google publishes no checksum for this download; besides HTTPS, adb.exe and its two DLLs
/// must carry Google's own valid code signature (see `signed_by_google`).
#[cfg(windows)]
const PLATFORM_TOOLS: &str =
    "https://dl.google.com/android/repository/platform-tools-latest-windows.zip";

fn system_root() -> PathBuf {
    std::env::var_os("SystemRoot").map_or_else(|| r"C:\Windows".into(), PathBuf::from)
}

/// Windows' own Explorer, by full path for the same reason as `windows_tool`. Given a folder it
/// shows it, given a file it opens it in the app chosen for it.
#[cfg(not(target_os = "linux"))]
pub fn explorer() -> Command {
    Command::new(system_root().join("explorer.exe"))
}

/// On Linux, xdg-open does what Explorer does: a folder opens in the file manager, a file in the
/// app chosen for it. From the system's own folder, never searched for; the app's package needs
/// xdg-utils, which holds it.
#[cfg(target_os = "linux")]
pub fn explorer() -> Command {
    Command::new("/usr/bin/xdg-open")
}

/// Starts `c` and lets it run on its own, as opening a folder, a file or scrcpy does. On Linux
/// a thread waits for it to end: a program started and never waited for stays behind as a dead
/// process for as long as the app runs.
pub fn start_alone(c: &mut Command) -> std::io::Result<()> {
    #[cfg(target_os = "linux")]
    return start_waited(c, |_| {});
    #[cfg(not(target_os = "linux"))]
    c.spawn().map(drop)
}

/// Starts `c`, and on a thread of its own waits for it to end, then hands how it ended to `then`.
#[cfg(target_os = "linux")]
fn start_waited(
    c: &mut Command,
    then: impl FnOnce(std::io::Result<std::process::ExitStatus>) + Send + 'static,
) -> std::io::Result<()> {
    let mut child = c.spawn()?;
    std::thread::spawn(move || then(child.wait()));
    Ok(())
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

/// The download options every fetch uses: HTTPS only with its redirects, an error on failure,
/// and giving up on a dead connection, not a slow one.
#[cfg(any(windows, target_os = "linux"))]
fn curl_policy(c: &mut Command) -> &mut Command {
    c.args(["--fail", "--location", "--silent", "--show-error"])
        .args(["--proto", "=https", "--proto-redir", "=https"])
        .args([
            "--connect-timeout",
            "30",
            "--speed-limit",
            "1",
            "--speed-time",
            "60",
        ])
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

/// The number in front of an error curl said, such as "curl: (6)": the words after it differ
/// between versions. None when curl itself did not start.
fn curl_error(said: &str) -> Option<u32> {
    said.split_once("curl: (")
        .and_then(|(_, rest)| rest.split_once(')'))
        .and_then(|(n, _)| n.parse().ok())
}

/// Why adb could not be downloaded and what to do, from what curl said.
fn no_download(said: &str) -> String {
    let what_to_do = match curl_error(said) {
        // No name, no connection, or one that went quiet.
        Some(5..=7 | 28 | 52 | 55 | 56) => "Check the internet connection, then try again.",
        // The secure connection was refused or opened by something in between.
        Some(35 | 53 | 54 | 58..=60 | 77 | 80 | 82 | 83 | 90 | 91) => {
            "Something on this network or computer is in the way, often a company or school filter or an antivirus. Try another network, such as your phone's hotspot."
        }
        // Google's server answered with a refusal.
        Some(22) => {
            "Google's site refused it, often because a company or school network blocks downloads. Try another network, such as your phone's hotspot."
        }
        // The computer ran out of room for it.
        Some(23) => "Free up some space on this computer, then try again.",
        Some(_) => "Check the internet connection, then try again.",
        // curl itself did not start.
        None => crate::by_system!(
            "Windows' own download tool did not start: an antivirus or a company rule may block it.",
            "The download tool curl did not start. Install the curl package, then try again."
        ),
    };
    format!("Could not download adb ({said}). {what_to_do}")
}

#[cfg(windows)]
fn get_adb_into(dir: &Path) -> Result<(), String> {
    let part = dir.join("platform-tools.part");
    let _ = fs::remove_dir_all(&part);
    fs::create_dir_all(&part).map_err(|e| cannot_save(dir, &e))?;
    let zip = part.join("platform-tools.zip");
    let result = run_tool(
        curl_policy(&mut windows_tool("curl.exe"))
            // Platform Tools is about 8 MB; far more is not that download.
            .args(["--max-filesize", "200000000"])
            .arg("--output")
            .arg(&zip)
            .arg(PLATFORM_TOOLS),
    )
    .map_err(|e| no_download(&e))
    .and_then(|()| {
        install_adb(
            &zip,
            &part,
            dir,
            &signed_by_google,
            &crate::phone::adb::state_at,
        )
    });
    let _ = fs::remove_dir_all(&part);
    result
}

/// The organization on Google's code signature, matched exactly.
#[cfg(windows)]
const GOOGLE: &str = "Google LLC";

/// True when the program at `path` carries a valid code signature, from a certificate Windows
/// trusts, made out to Google. Anything else, an unsigned file included, is false.
#[cfg(windows)]
pub(crate) fn signed_by_google(path: &Path) -> bool {
    windows::signer(path).as_deref() == Some(GOOGLE)
}

/// Code signatures are a Windows matter: on Linux the download is checked against the size and
/// sum in Google's list instead.
#[cfg(not(windows))]
pub(crate) fn signed_by_google(_: &Path) -> bool {
    false
}

/// Elsewhere, where only tests run, nothing is downloaded.
#[cfg(not(any(windows, target_os = "linux")))]
fn get_adb_into(_: &Path) -> Result<(), String> {
    Err("Getting adb works on Windows and Linux only.".into())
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

/// Downloads Google's Platform Tools for Linux into `dir`. Google's list of SDK downloads names
/// the newest stable Platform Tools with its size and SHA-1 sum; the download is installed only
/// when both match (Linux programs carry no code signature to check instead).
#[cfg(target_os = "linux")]
fn get_adb_into(dir: &Path) -> Result<(), String> {
    let part = dir.join("platform-tools.part");
    let _ = fs::remove_dir_all(&part);
    fs::create_dir_all(&part).map_err(|e| cannot_save(dir, &e))?;
    let result = download_linux_adb(dir, &part);
    let _ = fs::remove_dir_all(&part);
    result
}

#[cfg(target_os = "linux")]
fn download_linux_adb(dir: &Path, part: &Path) -> Result<(), String> {
    let list = part.join("repository.xml");
    // The list is about half a megabyte.
    run_tool(&mut fetch(linux::SDK_LIST, &list, 20_000_000)).map_err(|e| no_download(&e))?;
    let list = fs::read_to_string(&list).map_err(|e| no_download(&e.to_string()))?;
    let archive = linux::newest_stable(&list).ok_or(
        "Google's list of downloads does not name a Platform Tools for Linux. Try again later.",
    )?;
    let zip = part.join("platform-tools.zip");
    let address = format!("{}{}", linux::SDK_FILES, archive.file);
    run_tool(&mut fetch(&address, &zip, 200_000_000)).map_err(|e| no_download(&e))?;
    linux::install(&zip, part, &archive)?;
    install_unpacked(
        &part.join("platform-tools"),
        dir,
        &crate::phone::adb::state_at,
    )
}

/// curl, from the system's own folder, saving `address` to `to`: HTTPS only, at most `most`
/// bytes, giving up on a dead connection but not on a slow one.
#[cfg(target_os = "linux")]
fn fetch(address: &str, to: &Path, most: u64) -> Command {
    let mut c = Command::new(linux::CURL);
    curl_policy(&mut c)
        .arg("--max-filesize")
        .arg(most.to_string())
        .arg("--output")
        .arg(to)
        .arg(address);
    c
}

#[cfg(target_os = "linux")]
mod linux {
    use sha1::{Digest, Sha1};
    use std::fs;
    use std::io::{self, Read};
    use std::path::Path;

    /// curl from the system's own folder: never searched for on PATH, which may hold anything.
    /// The app's package needs the curl package.
    pub(super) const CURL: &str = "/usr/bin/curl";

    /// Google's list of every Android SDK download, with its size and checksum.
    pub(super) const SDK_LIST: &str = "https://dl.google.com/android/repository/repository2-3.xml";

    /// Where the files the list names are downloaded from.
    pub(super) const SDK_FILES: &str = "https://dl.google.com/android/repository/";

    /// One download the list names.
    #[derive(Debug, PartialEq)]
    pub(super) struct Archive {
        /// The file's name, as the list gives it: `platform-tools_r37.0.3-linux.zip`.
        pub file: String,
        pub size: u64,
        /// The SHA-1 sum, in lower-case hex.
        pub sha1: String,
    }

    /// The Platform Tools for Linux on this computer's processor in Google's list `list`: of
    /// the stable ones, the newest. None when the list names none, or names it oddly.
    pub(super) fn newest_stable(list: &str) -> Option<Archive> {
        let packages = list.split("<remotePackage ").skip(1);
        packages
            .filter(|p| p.starts_with("path=\"platform-tools\""))
            .map(|p| p.split("</remotePackage>").next().unwrap_or_default())
            .filter(|p| within(p, "<channelRef ref=\"", "\"") == Some("channel-0"))
            .filter_map(|p| Some((revision(p)?, linux_archive(p)?)))
            .max_by(|a, b| a.0.cmp(&b.0))
            .map(|(_, archive)| archive)
    }

    /// The text between `open` and the next `close` in `text`.
    fn within<'a>(text: &'a str, open: &str, close: &str) -> Option<&'a str> {
        let (_, after) = text.split_once(open)?;
        Some(after.split_once(close)?.0)
    }

    fn revision(package: &str) -> Option<[u32; 3]> {
        let revision = within(package, "<revision>", "</revision>")?;
        let part = |name: &str| {
            within(revision, &format!("<{name}>"), &format!("</{name}>"))
                .map_or(Some(0), |n| n.trim().parse().ok())
        };
        Some([part("major")?, part("minor")?, part("micro")?])
    }

    fn linux_archive(package: &str) -> Option<Archive> {
        let arch = if cfg!(target_arch = "aarch64") {
            "aarch64"
        } else {
            "x64"
        };
        package.split("<archive>").skip(1).find_map(|a| {
            let host = within(a, "<host-os>", "</host-os>")?;
            let fits = within(a, "<host-arch>", "</host-arch>").is_none_or(|h| h == arch);
            if host != "linux" || !fits {
                return None;
            }
            let file = within(a, "<url>", "</url>")?.trim().to_string();
            let size = within(a, "<size>", "</size>")?.trim().parse().ok()?;
            let sha1 = within(a, "<checksum type=\"sha1\">", "</checksum>")?
                .trim()
                .to_lowercase();
            // A bare file name in Google's own folder: never another place.
            let plain = file.starts_with("platform-tools_")
                && file.ends_with(".zip")
                && file
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b));
            let sum = sha1.len() == 40 && sha1.bytes().all(|b| b.is_ascii_hexdigit());
            (plain && sum).then_some(Archive { file, size, sha1 })
        })
    }

    /// Checks the download `zip` against `archive`, unpacks it into `part` and makes adb
    /// runnable. Nothing is unpacked from a download that does not match.
    pub(super) fn install(zip: &Path, part: &Path, archive: &Archive) -> Result<(), String> {
        let changed = "The downloaded adb does not match Google's list, so it was not installed. Try again later.";
        let (size, sum) = size_and_sha1(zip)
            .map_err(|e| format!("Could not read the download ({e}). Try again."))?;
        if size != archive.size || sum != archive.sha1 {
            return Err(changed.into());
        }
        unpack(zip, part).map_err(|e| format!("Could not unpack adb ({e}). Try again."))?;
        let adb = part.join("platform-tools").join("adb");
        if !fs::symlink_metadata(&adb).is_ok_and(|m| m.is_file()) {
            return Err("The download did not contain adb. Try again.".into());
        }
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&adb, fs::Permissions::from_mode(0o755))
            .map_err(|e| format!("Could not make adb runnable ({e}). Try again."))
    }

    /// The most the unpacked files may hold together: Platform Tools is about 20 MB unpacked.
    const UNPACKED_MOST: u64 = 500_000_000;

    /// Unpacks the zip at `zip` into `part`: folders and plain files only, each inside `part`,
    /// with a file's run bit kept. A link in the zip, or a name leading outside, is refused.
    fn unpack(zip: &Path, part: &Path) -> io::Result<()> {
        use std::os::unix::fs::OpenOptionsExt;
        let mut z = zip::ZipArchive::new(fs::File::open(zip)?).map_err(io::Error::other)?;
        let mut total = 0u64;
        for i in 0..z.len() {
            let mut entry = z.by_index(i).map_err(io::Error::other)?;
            let shown = entry.name().map(|n| n.to_string()).unwrap_or_default();
            let refused = |why: &str| io::Error::other(format!("{why}: {shown}"));
            let name = entry
                .enclosed_name()
                .ok_or_else(|| refused("a name leading outside"))?;
            let to = part.join(name);
            if entry.is_dir() {
                fs::create_dir_all(&to)?;
                continue;
            }
            if entry.is_symlink() || !entry.is_file() {
                return Err(refused("not a plain file"));
            }
            total = total.saturating_add(entry.size());
            if total > UNPACKED_MOST {
                return Err(io::Error::other(
                    "it unpacks to far more than Platform Tools",
                ));
            }
            if let Some(parent) = to.parent() {
                fs::create_dir_all(parent)?;
            }
            let runs = entry.unix_mode().is_some_and(|m| m & 0o111 != 0);
            let mut out = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(if runs { 0o755 } else { 0o644 })
                .open(&to)?;
            io::copy(&mut entry.by_ref().take(UNPACKED_MOST), &mut out)?;
        }
        Ok(())
    }

    fn size_and_sha1(path: &Path) -> io::Result<(u64, String)> {
        let mut file = fs::File::open(path)?;
        let (mut hash, mut size, mut buf) = (Sha1::new(), 0u64, vec![0u8; 1 << 16]);
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hash.update(buf.get(..n).unwrap_or_default());
            size = size.saturating_add(n as u64);
        }
        Ok((size, crate::password::hex(&hash.finalize())))
    }
}

/// Asks GitHub where its latest-release address points. Some(version) when that is newer than
/// this app. Only ever called from a click.
pub fn check_update() -> Result<Option<String>, String> {
    #[cfg(windows)]
    let (mut curl, nowhere) = (windows_tool("curl.exe"), "NUL");
    #[cfg(target_os = "linux")]
    let (mut curl, nowhere) = (Command::new(linux::CURL), "/dev/null");
    #[cfg(not(any(windows, target_os = "linux")))]
    let (mut curl, nowhere) = (Command::new("/usr/bin/curl"), "/dev/null");
    let out = curl
        .args(["--silent", "--show-error", "--proto", "=https"])
        .args(["--max-time", "30", "--output", nowhere])
        .args(["--write-out", "%{redirect_url}"])
        .arg(concat!(env!("CARGO_PKG_REPOSITORY"), "/releases/latest"))
        .output()
        .map_err(|e| no_answer(&e.to_string()))?;
    if !out.status.success() {
        return Err(no_answer(&String::from_utf8_lossy(&out.stderr)));
    }
    newer_release(
        &String::from_utf8_lossy(&out.stdout),
        env!("CARGO_PKG_VERSION"),
    )
}

/// Why GitHub could not be asked for the newest version, from what curl said, in plain words.
fn no_answer(said: &str) -> String {
    match curl_error(said) {
        // No such name, no connection, or no answer in time.
        Some(5..=7 | 28 | 52 | 55 | 56) => "No internet, or GitHub does not answer. Check the connection, then try again.",
        // The secure connection was refused or opened by something in between.
        Some(35 | 53 | 54 | 58..=60 | 77 | 80 | 82 | 83 | 90 | 91) => "Something on this network or computer is in the way, often a company or school filter or an antivirus. Try another network.",
        _ => "GitHub could not be asked. Try again later.",
    }
    .into()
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

/// Unpacks the download into a folder of its own inside `part` and moves only the checked files,
/// which `signed` vouches for and which start, into `dir`, so nothing else from the download can
/// come along and nothing is installed unless adb starts.
#[cfg(windows)]
fn install_adb(
    zip: &Path,
    part: &Path,
    dir: &Path,
    signed: &dyn Fn(&Path) -> bool,
    starts: &dyn Fn(&Path) -> AdbState,
) -> Result<(), String> {
    let download = part.join("unpacked");
    fs::create_dir(&download).map_err(|e| cannot_save(dir, &e))?;
    run_tool(
        windows_tool("tar.exe")
            .arg("-xf")
            .arg(zip)
            .arg("-C")
            .arg(&download),
    )
    .map_err(|e| format!("Could not unpack adb ({e}). Try again."))?;
    let unpacked = download.join("platform-tools");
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
    // Only the checked files go into place: the download holds other programs and DLLs, and
    // a DLL beside adb.exe would be loaded by it. `checked` is made anew, so nothing unpacked
    // can already lie in it.
    let checked = part.join("checked");
    fs::create_dir(&checked).map_err(|e| cannot_save(dir, &e))?;
    let kept = checked.join("platform-tools");
    fs::create_dir(&kept).map_err(|e| cannot_save(dir, &e))?;
    for f in ["adb.exe"].iter().chain(&ADB_DLLS) {
        crate::disk::rename_patiently(&unpacked.join(f), &kept.join(f))
            .map_err(|e| format!("Cannot save to {}: {e}. Try again.", dir.display()))?;
    }
    install_unpacked(&kept, dir, starts)
}

/// Checks that the unpacked adb starts, then puts the folder in the first free
/// `platform-tools` or `platform-tools-N` in `dir`.
fn install_unpacked(
    unpacked: &Path,
    dir: &Path,
    starts: &dyn Fn(&Path) -> AdbState,
) -> Result<(), String> {
    check_start(starts, unpacked)?;
    move_into_place(unpacked, dir)
}

/// True when the unpacked adb answers `adb version`; anything else says why and what to do, and
/// installs nothing.
fn check_start(starts: &dyn Fn(&Path) -> AdbState, unpacked: &Path) -> Result<(), String> {
    match starts(&unpacked.join(ADB)) {
        AdbState::Ready => Ok(()),
        AdbState::CannotStart(why) => Err(format!(
            "The downloaded adb cannot start on this computer ({why}), so it was not installed. An antivirus or a company rule may block it; check that, then try again."
        )),
        AdbState::TooSlow => Err(
            "The downloaded adb did not answer in time, so it was not installed. Try again.".into(),
        ),
        AdbState::Missing => Err(
            "The downloaded adb could not be found to check, so it was not installed. Try again."
                .into(),
        ),
    }
}

/// The app's own adb folder name and the most numbered folders it may use beside it.
const PLATFORM_TOOLS_FOLDER: &str = "platform-tools";
pub(crate) const PLATFORM_TOOLS_MOST: usize = 9;

/// The `n`th of the app's own adb folder names: `platform-tools`, `platform-tools-2`, ...
fn platform_tools_folder(dir: &Path, n: usize) -> PathBuf {
    match n {
        1 => dir.join(PLATFORM_TOOLS_FOLDER),
        n => dir.join(format!("{PLATFORM_TOOLS_FOLDER}-{n}")),
    }
}

/// Moves the checked `platform-tools` folder `unpacked` into the name after the last one taken in
/// `dir`, so the highest number is the newest. Nothing already there is moved, changed or deleted.
fn move_into_place(unpacked: &Path, dir: &Path) -> Result<(), String> {
    let free = (1..=PLATFORM_TOOLS_MOST)
        .rev()
        .map(|n| platform_tools_folder(dir, n))
        .take_while(|p| {
            fs::symlink_metadata(p).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        })
        .last();
    let Some(target) = free else {
        return Err(format!(
            "Could not install adb: {} is there already, and it is the last name for it. Delete the old platform-tools folders in {}, then try again.",
            platform_tools_folder(dir, PLATFORM_TOOLS_MOST).display(),
            dir.display()
        ));
    };
    // A virus scanner may hold the new files for a moment while it looks at them.
    // On the same drive, a folder rename is all or nothing.
    let moved = retried(5, Duration::from_millis(500), || {
        crate::disk::rename_patiently(unpacked, &target)
    });
    moved.map_err(|e| format!("Cannot save to {}: {e}. Try again.", dir.display()))
}

/// adb's file name.
const ADB: &str = if cfg!(windows) { "adb.exe" } else { "adb" };

/// The files adb.exe will not start without, shipped beside it.
pub(crate) const ADB_DLLS: [&str; 2] = ["AdbWinApi.dll", "AdbWinUsbApi.dll"];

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
    fn a_failed_adb_download_says_what_is_in_the_way() {
        let offline = no_download("curl: (6) Could not resolve host: dl.google.com");
        let filtered = no_download("curl: (60) SSL certificate problem: self-signed certificate");
        let refused = no_download("curl: (22) The requested URL returned error: 403");
        let blocked = no_download("Access is denied. (os error 5)");

        assert!(offline.contains("internet connection"), "{offline}");
        assert!(filtered.contains("company or school filter"), "{filtered}");
        assert!(refused.contains("Google's site refused it"), "{refused}");
        assert!(blocked.contains("did not start"), "{blocked}");
        assert!(blocked.contains("Access is denied"), "{blocked}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_program_started_alone_is_waited_for_once_it_ends() {
        let (tx, ended) = std::sync::mpsc::channel();

        start_waited(&mut Command::new("/bin/true"), move |status| {
            let _ = tx.send(status.map(|s| s.success()).ok());
        })
        .unwrap();

        // Waited for, so it left no dead process behind.
        assert_eq!(ended.recv().unwrap(), Some(true));
    }

    #[test]
    fn a_tools_folder_that_cannot_be_made_names_the_way_out() {
        let e = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
        let text = cannot_save(Path::new("tools"), &e);
        assert!(text.starts_with("Cannot save to tools: "), "{text}");
        // Moving the program helps only where the tools folder can sit beside it.
        let moving_helps = cfg!(not(target_os = "linux")) && !crate::disk::is_packaged();
        assert_eq!(text.contains("Move this app"), moving_helps, "{text}");
    }

    /// Makes an adb folder at `dir` with adb and, on Windows, the DLLs beside it, holding `body`.
    fn fake_adb_folder(dir: &Path, body: &str) {
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join(ADB), body).unwrap();
        if cfg!(windows) {
            for dll in ADB_DLLS {
                fs::write(dir.join(dll), body).unwrap();
            }
        }
    }

    /// Stands in for `adb::state_at`: `state` only for a file named `ADB`, as the real check
    /// runs that file as a program.
    fn starts_with(state: AdbState) -> impl Fn(&Path) -> AdbState {
        move |adb: &Path| {
            if adb.is_file() && adb.file_name().is_some_and(|n| n == ADB) {
                state.clone()
            } else {
                AdbState::Missing
            }
        }
    }

    /// The files directly in `dir`, by name, with what each holds.
    fn files_in(dir: &Path) -> std::collections::BTreeMap<String, Vec<u8>> {
        fs::read_dir(dir)
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                assert!(entry.file_type().unwrap().is_file());
                (
                    entry.file_name().to_string_lossy().into_owned(),
                    fs::read(entry.path()).unwrap(),
                )
            })
            .collect()
    }

    #[cfg(windows)]
    fn install_ok(
        zip: &Path,
        part: &Path,
        dir: &Path,
        signed: &dyn Fn(&Path) -> bool,
    ) -> Result<(), String> {
        install_adb(zip, part, dir, signed, &starts_with(AdbState::Ready))
    }

    /// Zips the `platform-tools` folder inside `src` into `zip`, as Google ships it, and a
    /// `checked` folder there too when the test puts one in.
    #[cfg(windows)]
    fn zip_platform_tools(src: &Path, zip: &Path) -> PathBuf {
        let mut c = windows_tool("tar.exe");
        c.arg("-a")
            .arg("-cf")
            .arg(zip)
            .arg("-C")
            .arg(src)
            .arg("platform-tools");
        if src.join("checked").exists() {
            c.arg("checked");
        }
        let status = c.status().unwrap();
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
        install_ok(&zip, &part, &tools, &|_| true).unwrap();
        assert!(tools.join("platform-tools/adb.exe").is_file());
    }

    #[cfg(windows)]
    #[test]
    fn installs_adb_only_when_the_download_is_whole() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let (src, dir) = (root.join("src"), root.join("app"));
        let tools = src.join("platform-tools");
        fs::create_dir_all(&tools).unwrap();
        fs::create_dir_all(&dir).unwrap();
        let zip_of = |name: &str| zip_platform_tools(&src, &root.join(name));
        fs::write(tools.join("readme.txt"), "").unwrap();
        let broken = zip_of("broken.zip");
        fs::write(tools.join("adb.exe"), "").unwrap();
        for dll in ADB_DLLS {
            fs::write(tools.join(dll), "").unwrap();
        }
        let whole = zip_of("whole.zip");

        let part = root.join("part-broken");
        fs::create_dir(&part).unwrap();
        assert!(install_ok(&broken, &part, &dir, &|_| true).is_err());
        assert!(!dir.join("platform-tools").exists());

        let part = root.join("part-whole");
        fs::create_dir(&part).unwrap();
        install_ok(&whole, &part, &dir, &|_| true).unwrap();
        assert!(dir.join("platform-tools/adb.exe").is_file());

        // A folder already there is left as it was: the new adb goes beside it.
        fs::write(dir.join("platform-tools/mine.txt"), "").unwrap();
        let before = files_in(&dir.join("platform-tools"));
        let part = root.join("part-again");
        fs::create_dir(&part).unwrap();
        install_ok(&whole, &part, &dir, &|_| true).unwrap();
        assert_eq!(files_in(&dir.join("platform-tools")), before);
        assert!(dir.join("platform-tools-2/adb.exe").is_file());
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

        assert!(install_ok(&zip, &part, &dir, &|_| true).is_err());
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
        let old = dir.join("platform-tools");
        fake_adb_folder(&old, "old");
        let before = files_in(&old);

        let refused = install_ok(&zip, &part, &dir, &unsigned_dll).unwrap_err();
        assert!(refused.contains("not signed by Google"), "{refused}");
        assert!(refused.contains("Try again"), "{refused}");
        assert_eq!(files_in(&old), before);
        assert!(!dir.join("platform-tools-2").exists());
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

        install_ok(&zip, &part, &dir, &not_planted).unwrap();
        let installed = dir.join("platform-tools");
        assert!(installed.join("adb.exe").is_file());
        assert!(ADB_DLLS.iter().all(|f| installed.join(f).is_file()));
        assert!(!installed.join("planted.dll").exists());
        assert!(!installed.join("fastboot.exe").exists());
    }

    #[cfg(windows)]
    #[test]
    fn an_archive_cannot_put_an_extra_file_in_checked() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let (src, part, dir) = (root.join("src"), root.join("part"), root.join("app"));
        let tools = src.join("platform-tools");
        fs::create_dir_all(&tools).unwrap();
        fs::create_dir_all(&part).unwrap();
        fs::create_dir_all(&dir).unwrap();
        for file in ["adb.exe"].iter().chain(&ADB_DLLS) {
            fs::write(tools.join(file), "").unwrap();
        }
        fs::create_dir_all(src.join("checked/platform-tools")).unwrap();
        fs::write(src.join("checked/platform-tools/extra.dll"), "").unwrap();
        let zip = zip_platform_tools(&src, &root.join("pt.zip"));

        install_ok(&zip, &part, &dir, &|_| true).unwrap();

        let installed = dir.join("platform-tools");
        assert!(installed.join("adb.exe").is_file());
        assert!(!installed.join("extra.dll").exists());
        assert!(!installed.join("checked").exists());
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

    #[test]
    fn a_new_adb_goes_in_a_folder_after_the_last_one() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("tools");
        let old = platform_tools_folder(&dir, 1);
        fake_adb_folder(&old, "old");
        fs::write(old.join("mine.txt"), "my notes").unwrap();
        let before = files_in(&old);
        let new = tmp.path().join("part/platform-tools");
        fake_adb_folder(&new, "new");

        install_unpacked(&new, &dir, &starts_with(AdbState::Ready)).unwrap();

        assert_eq!(files_in(&old), before);
        let second = platform_tools_folder(&dir, 2);
        assert_eq!(fs::read_to_string(second.join(ADB)).unwrap(), "new");

        let before_second = files_in(&second);
        let newer = tmp.path().join("part-2/platform-tools");
        fake_adb_folder(&newer, "newer");
        install_unpacked(&newer, &dir, &starts_with(AdbState::Ready)).unwrap();

        assert_eq!(files_in(&old), before);
        assert_eq!(files_in(&second), before_second);
        assert!(platform_tools_folder(&dir, 3).join(ADB).is_file());

        // The search takes the highest number for the newest: a gap below is not filled.
        fs::remove_dir_all(&second).unwrap();
        let newest = tmp.path().join("part-3/platform-tools");
        fake_adb_folder(&newest, "newest");
        install_unpacked(&newest, &dir, &starts_with(AdbState::Ready)).unwrap();
        assert!(!second.exists());
        assert!(platform_tools_folder(&dir, 4).join(ADB).is_file());
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_old_platform_tools_folder_is_left_as_it_was() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("tools");
        fs::create_dir(&dir).unwrap();
        let target = tmp.path().join("old");
        fake_adb_folder(&target, "old");
        fs::write(target.join("mine.txt"), "my notes").unwrap();
        std::os::unix::fs::symlink(&target, dir.join("platform-tools")).unwrap();
        let before = files_in(&target);
        let new = tmp.path().join("part/platform-tools");
        fake_adb_folder(&new, "new");

        install_unpacked(&new, &dir, &starts_with(AdbState::Ready)).unwrap();

        assert_eq!(files_in(&target), before);
        assert!(
            fs::symlink_metadata(dir.join("platform-tools"))
                .unwrap()
                .is_symlink()
        );
        assert!(dir.join("platform-tools-2").join(ADB).is_file());
    }

    #[test]
    fn when_all_platform_tools_names_are_taken_nothing_is_installed() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("tools");
        for n in 1..=PLATFORM_TOOLS_MOST {
            fake_adb_folder(&platform_tools_folder(&dir, n), &format!("old {n}"));
        }
        let first = files_in(&platform_tools_folder(&dir, 1));
        let last = files_in(&platform_tools_folder(&dir, PLATFORM_TOOLS_MOST));
        let new = tmp.path().join("part/platform-tools");
        fake_adb_folder(&new, "new");
        let before_new = files_in(&new);

        let err = install_unpacked(&new, &dir, &starts_with(AdbState::Ready)).unwrap_err();

        assert!(err.contains(&dir.display().to_string()), "{err}");
        assert!(
            err.contains("Delete the old platform-tools folders"),
            "{err}"
        );
        assert!(err.contains("try again"), "{err}");
        assert_eq!(files_in(&platform_tools_folder(&dir, 1)), first);
        assert_eq!(
            files_in(&platform_tools_folder(&dir, PLATFORM_TOOLS_MOST)),
            last
        );
        assert_eq!(files_in(&new), before_new);
        assert!(!platform_tools_folder(&dir, PLATFORM_TOOLS_MOST + 1).exists());
    }

    #[test]
    fn a_new_adb_that_does_not_start_installs_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("tools");
        fs::create_dir(&dir).unwrap();
        let new = tmp.path().join("part/platform-tools");
        fake_adb_folder(&new, "new");
        let before = files_in(&new);

        let err = install_unpacked(
            &new,
            &dir,
            &starts_with(AdbState::CannotStart("blocked by antivirus".into())),
        )
        .unwrap_err();

        assert!(err.contains("cannot start"), "{err}");
        assert!(err.contains("blocked by antivirus"), "{err}");
        assert!(err.contains("antivirus"), "{err}");
        assert!(err.contains("company rule"), "{err}");
        assert!(err.contains("try again"), "{err}");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
        assert_eq!(files_in(&new), before);
    }

    #[test]
    fn a_slow_new_adb_installs_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("tools");
        fs::create_dir(&dir).unwrap();
        let new = tmp.path().join("part/platform-tools");
        fake_adb_folder(&new, "new");

        let err = install_unpacked(&new, &dir, &starts_with(AdbState::TooSlow)).unwrap_err();

        assert!(err.contains("did not answer in time"), "{err}");
        assert!(err.contains("Try again"), "{err}");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
    }

    #[cfg(target_os = "linux")]
    mod linux_download {
        use super::super::linux::{Archive, install, newest_stable};
        use super::*;
        use std::io::Write;
        use std::os::unix::fs::PermissionsExt;

        /// One package in Google's list, as the list writes it.
        fn package(revision: [u32; 3], channel: u32, archives: &str) -> String {
            let [major, minor, micro] = revision;
            format!(
                "<remotePackage path=\"platform-tools\"><revision><major>{major}</major>\
                 <minor>{minor}</minor><micro>{micro}</micro></revision>\
                 <channelRef ref=\"channel-{channel}\"/><archives>{archives}</archives>\
                 </remotePackage>"
            )
        }

        fn archive(os: &str, arch: Option<&str>, file: &str, sum: char) -> String {
            let arch = arch.map_or(String::new(), |a| format!("<host-arch>{a}</host-arch>"));
            let sha1 = sum.to_string().repeat(40);
            format!(
                "<archive><complete><size>12</size><checksum type=\"sha1\">{sha1}</checksum>\
                 <url>{file}</url></complete><host-os>{os}</host-os>{arch}</archive>"
            )
        }

        fn wanted(file: &str, sum: char) -> Option<Archive> {
            Some(Archive {
                file: file.into(),
                size: 12,
                sha1: sum.to_string().repeat(40),
            })
        }

        #[test]
        fn the_newest_stable_platform_tools_for_linux_is_picked() {
            let list = [
                package(
                    [37, 0, 4],
                    2,
                    &archive("linux", None, "platform-tools_r37.0.4-linux.zip", 'a'),
                ),
                package(
                    [37, 0, 3],
                    0,
                    &(archive("windows", None, "platform-tools_r37.0.3-win.zip", 'b')
                        + &archive("linux", None, "platform-tools_r37.0.3-linux.zip", 'c')),
                ),
                package(
                    [36, 0, 0],
                    0,
                    &archive("linux", None, "platform-tools_r36.0.0-linux.zip", 'd'),
                ),
            ]
            .concat();

            assert_eq!(
                newest_stable(&list),
                wanted("platform-tools_r37.0.3-linux.zip", 'c')
            );
        }

        #[test]
        fn a_download_for_another_processor_is_passed_over() {
            let list = package(
                [37, 0, 3],
                0,
                &(archive(
                    "linux",
                    Some("aarch64"),
                    "platform-tools_r37.0.3-linux-arm.zip",
                    'a',
                ) + &archive(
                    "linux",
                    Some("x64"),
                    "platform-tools_r37.0.3-linux.zip",
                    'b',
                )),
            );
            let expected = match cfg!(target_arch = "aarch64") {
                true => wanted("platform-tools_r37.0.3-linux-arm.zip", 'a'),
                false => wanted("platform-tools_r37.0.3-linux.zip", 'b'),
            };
            assert_eq!(newest_stable(&list), expected);
        }

        #[test]
        fn a_list_naming_another_place_or_an_odd_sum_gives_nothing() {
            let elsewhere = package(
                [37, 0, 3],
                0,
                &archive(
                    "linux",
                    None,
                    "https://example.com/platform-tools_r37.zip",
                    'a',
                ),
            );
            let climbs = package(
                [37, 0, 3],
                0,
                &archive("linux", None, "../platform-tools_r37.zip", 'a'),
            );
            let odd_sum = package(
                [37, 0, 3],
                0,
                &archive("linux", None, "platform-tools_r37.0.3-linux.zip", 'g'),
            );
            for list in [
                elsewhere,
                climbs,
                odd_sum,
                String::new(),
                "<remotePackage".into(),
            ] {
                assert_eq!(newest_stable(&list), None, "{list}");
            }
        }

        /// A zip as Google ships Platform Tools: adb and a file beside it, in `platform-tools`.
        fn platform_tools_zip(at: &Path, adb: bool) -> Archive {
            let mut zip = zip::ZipWriter::new(
                fs::File::options()
                    .write(true)
                    .create_new(true)
                    .open(at)
                    .unwrap(),
            );
            let runs = zip::write::SimpleFileOptions::default().unix_permissions(0o755);
            let plain = zip::write::SimpleFileOptions::default().unix_permissions(0o644);
            zip.add_directory("platform-tools/", plain).unwrap();
            if adb {
                zip.start_file("platform-tools/adb", runs).unwrap();
                zip.write_all(b"adb").unwrap();
            }
            zip.start_file("platform-tools/NOTICE.txt", plain).unwrap();
            zip.write_all(b"notice").unwrap();
            zip.finish().unwrap();
            let bytes = fs::read(at).unwrap();
            let sum = crate::password::hex(&<sha1::Sha1 as sha1::Digest>::digest(&bytes));
            Archive {
                file: "platform-tools_r37.0.3-linux.zip".into(),
                size: bytes.len() as u64,
                sha1: sum,
            }
        }

        #[test]
        fn a_download_that_matches_the_list_is_installed_and_runnable() {
            let dir = tempfile::tempdir().unwrap();
            let (zip, part) = (dir.path().join("pt.zip"), dir.path().join("part"));
            fs::create_dir(&part).unwrap();
            let listed = platform_tools_zip(&zip, true);

            install(&zip, &part, &listed).unwrap();
            install_unpacked(
                &part.join("platform-tools"),
                dir.path(),
                &starts_with(AdbState::Ready),
            )
            .unwrap();

            let adb = dir.path().join("platform-tools/adb");
            assert_eq!(fs::read_to_string(&adb).unwrap(), "adb");
            assert_eq!(
                fs::metadata(&adb).unwrap().permissions().mode() & 0o777,
                0o755
            );
            let notice = dir.path().join("platform-tools/NOTICE.txt");
            assert_eq!(
                fs::metadata(notice).unwrap().permissions().mode() & 0o777,
                0o644
            );
        }

        #[test]
        fn a_download_that_differs_from_the_list_is_not_unpacked() {
            let dir = tempfile::tempdir().unwrap();
            let (zip, part) = (dir.path().join("pt.zip"), dir.path().join("part"));
            fs::create_dir(&part).unwrap();
            let listed = platform_tools_zip(&zip, true);
            let wrong_sum = Archive {
                sha1: "0".repeat(40),
                ..listed
            };
            let wrong_size = Archive {
                size: 1,
                ..platform_tools_zip(&dir.path().join("b.zip"), true)
            };

            for listed in [wrong_sum, wrong_size] {
                let said = install(&zip, &part, &listed).unwrap_err();
                assert!(said.contains("does not match Google's list"), "{said}");
            }
            assert_eq!(fs::read_dir(&part).unwrap().count(), 0);
        }

        #[test]
        fn a_download_without_adb_is_not_installed() {
            let dir = tempfile::tempdir().unwrap();
            let (zip, part) = (dir.path().join("pt.zip"), dir.path().join("part"));
            fs::create_dir(&part).unwrap();
            let listed = platform_tools_zip(&zip, false);

            let said = install(&zip, &part, &listed).unwrap_err();

            assert_eq!(said, "The download did not contain adb. Try again.");
        }

        /// A zip with one entry: a link, or a file named to land outside the folder.
        fn zip_with(at: &Path, link: bool, name: &str) -> Archive {
            let mut zip = zip::ZipWriter::new(
                fs::File::options()
                    .write(true)
                    .create_new(true)
                    .open(at)
                    .unwrap(),
            );
            let plain = zip::write::SimpleFileOptions::default();
            if link {
                zip.add_symlink(name, "/etc/passwd", plain).unwrap();
            } else {
                zip.start_file(name, plain).unwrap();
                zip.write_all(b"x").unwrap();
            }
            zip.finish().unwrap();
            let bytes = fs::read(at).unwrap();
            let sum = crate::password::hex(&<sha1::Sha1 as sha1::Digest>::digest(&bytes));
            Archive {
                file: "platform-tools_r1-linux.zip".into(),
                size: bytes.len() as u64,
                sha1: sum,
            }
        }

        #[test]
        fn a_link_or_a_name_leading_outside_is_never_unpacked() {
            let dir = tempfile::tempdir().unwrap();
            for (n, (link, name)) in [(true, "platform-tools/adb"), (false, "../adb")]
                .into_iter()
                .enumerate()
            {
                let zip = dir.path().join(format!("{n}.zip"));
                let part = dir.path().join(format!("part{n}"));
                fs::create_dir(&part).unwrap();
                let listed = zip_with(&zip, link, name);

                let said = install(&zip, &part, &listed).unwrap_err();

                assert!(said.starts_with("Could not unpack adb"), "{said}");
                assert!(!part.join("platform-tools/adb").exists());
                assert!(!dir.path().join("adb").exists());
            }
        }
    }

    /// Checks that Google's and GitHub's addresses still work. `cargo full` runs them.
    #[cfg(any(windows, target_os = "linux"))]
    mod online {
        use super::*;

        /// Downloads about 8 MB from Google.
        #[cfg(windows)]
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

        /// Downloads Google's list of SDK downloads and about 10 MB of Platform Tools.
        #[cfg(target_os = "linux")]
        #[test]
        #[ignore = "needs internet"]
        fn downloads_google_adb_for_linux() {
            let tmp = tempfile::tempdir().unwrap();
            let dir = tmp.path();
            get_adb_into(dir).unwrap();
            let adb = dir.join("platform-tools/adb");
            let out = Command::new(&adb).arg("version").output().unwrap();
            assert!(out.status.success(), "{out:?}");
            let said = String::from_utf8_lossy(&out.stdout);
            assert!(said.starts_with("Android Debug Bridge version"), "{said}");
            assert!(!dir.join("platform-tools.part").exists());
        }

        #[test]
        #[ignore = "needs internet"]
        fn github_update_address_answers() {
            assert!(check_update().is_ok());
        }
    }

    #[test]
    fn an_update_check_without_internet_says_so_in_plain_words() {
        let offline = no_answer("curl: (28) Connection timed out after 30002 milliseconds");

        assert!(offline.starts_with("No internet"), "{offline}");
        for code in ["curl", "28", "milliseconds"] {
            assert!(!offline.contains(code), "{offline}");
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
        assert_eq!(new(&at("1.0"), "0.9.0"), Ok(Some("1.0".into())));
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
