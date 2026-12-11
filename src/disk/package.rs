//! Whether this app runs as the Microsoft Store version, and the folder it keeps its tools in.

use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};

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

/// The folder this app may keep adb and scrcpy in, or None when no folder is known.
pub fn tools_dir() -> Option<PathBuf> {
    let exe_dir = exe_dir();
    let packaged = is_packaged();
    // The Store version's own folder is never used, so there is no need to try writing there.
    let writable = !packaged && exe_dir.as_deref().is_some_and(can_write_in);
    let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    pick_tools_dir(packaged, exe_dir.as_deref(), writable, local.as_deref())
}

/// The folders to look for adb and scrcpy in, in order: beside this app (not for the Store
/// version), then the tools folder.
pub fn tool_dirs() -> Vec<PathBuf> {
    pick_tool_dirs(is_packaged(), exe_dir(), tools_dir())
}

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

fn exe_dir() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(Path::to_path_buf))
}

/// True when a small file can be made and removed in `dir`.
fn can_write_in(dir: &Path) -> bool {
    let probe = dir.join(probe_name());
    let made = OpenOptions::new().write(true).create_new(true).open(&probe);
    made.is_ok() && fs::remove_file(&probe).is_ok()
}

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

    #[test]
    fn two_write_checks_never_share_a_file_name() {
        // Two threads checking the same folder at once must not trip over each other's file.
        assert_ne!(probe_name(), probe_name());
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
}
