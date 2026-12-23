//! Whether this app runs as the Microsoft Store version, and the folder it keeps its tools in.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
#[cfg(any(not(target_os = "linux"), test))]
use std::sync::Mutex;

/// True when Windows runs this app from a Microsoft Store package.
#[cfg(windows)]
pub fn is_packaged() -> bool {
    use std::sync::OnceLock;
    use windows_sys::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER;
    use windows_sys::Win32::Storage::Packaging::Appx::GetCurrentPackageFullName;
    static PACKAGED: OnceLock<bool> = OnceLock::new();
    *PACKAGED.get_or_init(|| {
        let mut len = 0u32;
        // SAFETY: `len` outlives the call; a length of 0 with a null buffer only asks for the size.
        let err = unsafe { GetCurrentPackageFullName(&mut len, std::ptr::null_mut()) };
        // A package answers that the name needs room; no package answers APPMODEL_ERROR_NO_PACKAGE.
        err == ERROR_INSUFFICIENT_BUFFER
    })
}

/// Other systems are only used for tests and development: there is no Store version there.
#[cfg(not(windows))]
pub fn is_packaged() -> bool {
    false
}

/// The folder this app keeps what it must remember between runs in, such as which phone
/// settings it changed and has to put back: the app's own folder on Windows. Elsewhere, for
/// tests and development, the user's state folder, so that a restart of the computer keeps it;
/// the temporary folder only when no other is known.
pub fn state_dir() -> PathBuf {
    pick_state_dir(|key| std::env::var_os(key), &std::env::temp_dir())
}

fn pick_state_dir(env: impl Fn(&str) -> Option<OsString>, temp: &Path) -> PathBuf {
    // A relative state or home folder would depend on where the app was started from.
    let set = |key| env(key).map(PathBuf::from).filter(|p| p.is_absolute());
    let base = env("LOCALAPPDATA")
        .map(PathBuf::from)
        .or_else(|| set("XDG_STATE_HOME"))
        .or_else(|| {
            set("HOME").map(|home| match cfg!(target_os = "macos") {
                true => home.join("Library").join("Application Support"),
                false => home.join(".local").join("state"),
            })
        })
        .unwrap_or_else(|| temp.to_path_buf());
    base.join("Phone Backup")
}

/// The folder this app may keep adb and scrcpy in, or None when no folder is known.
#[cfg(not(target_os = "linux"))]
pub fn tools_dir() -> Option<PathBuf> {
    let exe_dir = exe_dir();
    let packaged = is_packaged();
    // The Store version's own folder is never used, so there is no need to try writing there.
    let writable = !packaged
        && exe_dir
            .as_deref()
            .is_some_and(|d| writable(&WRITABLE, d, can_write_in));
    let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    pick_tools_dir(packaged, exe_dir.as_deref(), writable, local.as_deref())
}

/// The folder this app keeps adb and scrcpy in on Linux: the user's data folder. Never beside the
/// program, which sits in a folder only the system changes, such as /usr/bin.
#[cfg(target_os = "linux")]
pub fn tools_dir() -> Option<PathBuf> {
    pick_data_tools_dir(|key| std::env::var_os(key))
}

/// The folders to look for adb and scrcpy in, in order: beside this app (not for the Store
/// version), then the tools folder.
#[cfg(not(target_os = "linux"))]
pub fn tool_dirs() -> Vec<PathBuf> {
    pick_tool_dirs(is_packaged(), exe_dir(), tools_dir())
}

/// The folders to look for adb and scrcpy in on Linux: the tools folder alone.
#[cfg(target_os = "linux")]
pub fn tool_dirs() -> Vec<PathBuf> {
    tools_dir().into_iter().collect()
}

/// `$XDG_DATA_HOME/Phone Backup/tools`, or `~/.local/share/Phone Backup/tools` when that is not
/// set. A relative setting depends on where the app was started from, so it is not used.
#[cfg(any(target_os = "linux", test))]
fn pick_data_tools_dir(env: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    let set = |key| env(key).map(PathBuf::from).filter(|p| p.is_absolute());
    let data = set("XDG_DATA_HOME").or_else(|| set("HOME").map(|h| h.join(".local").join("share")));
    data.map(|d| d.join("Phone Backup").join("tools"))
}

#[cfg(any(not(target_os = "linux"), test))]
/// The Store version may not change its own folder; a download may, unless it sits somewhere
/// only an administrator can change, such as Program Files.
fn pick_tools_dir(
    packaged: bool,
    exe_dir: Option<&Path>,
    exe_dir_writable: bool,
    local_appdata: Option<&Path>,
) -> Option<PathBuf> {
    match exe_dir {
        Some(dir) if !packaged && exe_dir_writable => Some(dir.to_path_buf()),
        _ => local_appdata.map(|l| l.join("Phone Backup").join("tools")),
    }
}

#[cfg(any(not(target_os = "linux"), test))]
fn pick_tool_dirs(
    packaged: bool,
    exe_dir: Option<PathBuf>,
    tools: Option<PathBuf>,
) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = exe_dir.filter(|_| !packaged).into_iter().collect();
    if let Some(t) = tools.filter(|t| !dirs.contains(t)) {
        dirs.push(t);
    }
    dirs
}

#[cfg(not(target_os = "linux"))]
fn exe_dir() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(Path::to_path_buf))
}

#[cfg(any(not(target_os = "linux"), test))]
/// Whether `dir` can be written: `ask` once, then the answer is remembered. Only a good answer
/// is, and only for the folder it was asked for.
fn writable(known: &Mutex<Option<PathBuf>>, dir: &Path, ask: impl FnOnce(&Path) -> bool) -> bool {
    let mut known = known.lock().unwrap_or_else(|e| e.into_inner());
    if known.as_deref() == Some(dir) {
        return true;
    }
    let can = ask(dir);
    *known = can.then(|| dir.to_path_buf());
    can
}

#[cfg(any(not(target_os = "linux"), test))]
fn forget(known: &Mutex<Option<PathBuf>>) {
    *known.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// The folder last found writable, for [`tools_dir`], which many screens ask on every look.
#[cfg(not(target_os = "linux"))]
static WRITABLE: Mutex<Option<PathBuf>> = Mutex::new(None);

/// Makes the next [`tools_dir`] try writing again: for before and after a write there failed.
pub fn check_tools_dir_again() {
    #[cfg(not(target_os = "linux"))]
    forget(&WRITABLE);
}

#[cfg(not(target_os = "linux"))]
/// True when a small file can be made and removed in `dir`.
fn can_write_in(dir: &Path) -> bool {
    use std::fs::{self, OpenOptions};
    let probe = dir.join(probe_name());
    let made = OpenOptions::new().write(true).create_new(true).open(&probe);
    made.is_ok() && fs::remove_file(&probe).is_ok()
}

#[cfg(any(not(target_os = "linux"), test))]
/// A file name no other check, in this app or another copy of it, uses at the same time.
fn probe_name() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    format!(".phone-backup-write-test-{}-{n}", std::process::id())
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXE: &str = r"D:\Apps\Phone Backup";
    const LOCAL: &str = r"C:\Users\Ann\AppData\Local";

    fn local_tools() -> PathBuf {
        Path::new(LOCAL).join("Phone Backup").join("tools")
    }

    /// The places a lookup of these settings gives, as `std::env::var_os` would.
    fn env_of<'a>(set: &'a [(&str, &str)]) -> impl Fn(&str) -> Option<OsString> + 'a {
        move |key| {
            set.iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| OsString::from(v))
        }
    }

    #[test]
    fn app_state_lives_in_the_local_app_folder_on_windows() {
        let temp = Path::new("/tmp");
        let env = env_of(&[("LOCALAPPDATA", LOCAL), ("XDG_STATE_HOME", "/s")]);
        assert_eq!(
            pick_state_dir(env, temp),
            Path::new(LOCAL).join("Phone Backup")
        );
    }

    #[test]
    fn app_state_off_windows_lives_in_the_user_state_folder_not_the_temporary_one() {
        let root = if cfg!(windows) { "C:/" } else { "/" };
        let (state, home) = (format!("{root}home/ann/state"), format!("{root}home/ann"));
        let temp = Path::new(root).join("tmp");
        let both = [("XDG_STATE_HOME", state.as_str()), ("HOME", home.as_str())];
        let dir = pick_state_dir(env_of(&both), &temp);
        assert_eq!(dir, Path::new(&state).join("Phone Backup"));
        let in_home = pick_state_dir(env_of(&[("HOME", &home)]), &temp);
        let expected = match cfg!(target_os = "macos") {
            true => Path::new(&home).join("Library").join("Application Support"),
            false => Path::new(&home).join(".local").join("state"),
        };
        assert_eq!(in_home, expected.join("Phone Backup"));
        // A relative setting is not a place to trust.
        let relative = [("XDG_STATE_HOME", "state"), ("HOME", home.as_str())];
        assert_eq!(pick_state_dir(env_of(&relative), &temp), in_home);
        assert_eq!(
            pick_state_dir(env_of(&[]), &temp),
            temp.join("Phone Backup")
        );
    }

    #[test]
    fn two_write_checks_never_share_a_file_name() {
        // Two threads checking the same folder at once must not trip over each other's file.
        assert_ne!(probe_name(), probe_name());
    }

    #[test]
    fn a_folder_found_writable_is_not_asked_again_until_a_write_there_fails() {
        let known = Mutex::new(None);
        let asked = std::cell::Cell::new(0);
        let can = std::cell::Cell::new(true);
        let ask = |_: &Path| {
            asked.set(asked.get() + 1);
            can.get()
        };
        assert!(writable(&known, Path::new(EXE), ask));
        assert!(writable(&known, Path::new(EXE), ask));
        assert_eq!(asked.get(), 1);

        // Made read-only later: noticed once a write there failed.
        can.set(false);
        forget(&known);
        assert!(!writable(&known, Path::new(EXE), ask));
        assert_eq!(asked.get(), 2);
    }

    #[test]
    fn only_a_good_answer_is_remembered_and_only_for_its_own_folder() {
        let known = Mutex::new(None);
        let asked = std::cell::Cell::new(0);
        let ask = |dir: &Path| {
            asked.set(asked.get() + 1);
            dir == Path::new(EXE)
        };
        assert!(!writable(&known, Path::new(LOCAL), ask));
        assert!(!writable(&known, Path::new(LOCAL), ask));
        assert_eq!(asked.get(), 2);

        assert!(writable(&known, Path::new(EXE), ask));
        assert!(writable(&known, Path::new(EXE), ask));
        assert!(!writable(&known, Path::new(LOCAL), ask));
        assert_eq!(asked.get(), 4);
    }

    #[test]
    fn the_store_version_keeps_tools_in_local_app_data() {
        let dir = pick_tools_dir(true, Some(Path::new(EXE)), true, Some(Path::new(LOCAL)));
        assert_eq!(dir, Some(local_tools()));
    }

    #[test]
    fn the_download_keeps_tools_beside_the_exe() {
        let dir = pick_tools_dir(false, Some(Path::new(EXE)), true, Some(Path::new(LOCAL)));
        assert_eq!(dir, Some(PathBuf::from(EXE)));
    }

    #[test]
    fn a_download_in_a_folder_it_cannot_change_uses_local_app_data() {
        let exe = Path::new(r"C:\Program Files\Phone Backup");
        let dir = pick_tools_dir(false, Some(exe), false, Some(Path::new(LOCAL)));
        assert_eq!(dir, Some(local_tools()));
    }

    #[test]
    fn no_known_folder_means_no_tools_folder() {
        assert_eq!(pick_tools_dir(false, None, false, None), None);
        assert_eq!(pick_tools_dir(true, Some(Path::new(EXE)), true, None), None);
        assert_eq!(
            pick_tools_dir(false, Some(Path::new(EXE)), false, None),
            None
        );
    }

    #[test]
    fn tool_folders_are_searched_beside_the_exe_first() {
        let exe = PathBuf::from(EXE);
        let both = pick_tool_dirs(false, Some(exe.clone()), Some(local_tools()));
        assert_eq!(both, [exe.clone(), local_tools()]);
        let same = pick_tool_dirs(false, Some(exe.clone()), Some(exe.clone()));
        assert_eq!(same, [PathBuf::from(EXE)]);
        let store = pick_tool_dirs(true, Some(exe), Some(local_tools()));
        assert_eq!(store, [local_tools()]);
    }

    #[test]
    fn linux_keeps_tools_in_the_user_data_folder() {
        let root = if cfg!(windows) { "C:/" } else { "/" };
        let (data, home) = (format!("{root}home/ann/data"), format!("{root}home/ann"));
        let both = [("XDG_DATA_HOME", data.as_str()), ("HOME", home.as_str())];
        let tools = |dir: PathBuf| Some(dir.join("Phone Backup").join("tools"));
        assert_eq!(
            pick_data_tools_dir(env_of(&both)),
            tools(PathBuf::from(&data))
        );
        let in_home = Path::new(&home).join(".local").join("share");
        assert_eq!(
            pick_data_tools_dir(env_of(&[("HOME", &home)])),
            tools(in_home.clone())
        );
        // A relative setting is not a place to trust.
        let relative = [("XDG_DATA_HOME", "data"), ("HOME", home.as_str())];
        assert_eq!(pick_data_tools_dir(env_of(&relative)), tools(in_home));
        assert_eq!(pick_data_tools_dir(env_of(&[("HOME", "ann")])), None);
        assert_eq!(pick_data_tools_dir(env_of(&[])), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_never_looks_for_tools_beside_the_program() {
        let beside = exe_dir_for_test();
        assert!(tool_dirs().iter().all(|d| Some(d) != beside.as_ref()));
        assert_eq!(tool_dirs(), tools_dir().into_iter().collect::<Vec<_>>());
    }

    #[cfg(target_os = "linux")]
    fn exe_dir_for_test() -> Option<PathBuf> {
        std::env::current_exe()
            .ok()?
            .parent()
            .map(Path::to_path_buf)
    }
}
