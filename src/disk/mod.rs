//! Files and folders on this computer: free space, safe names, sizes, the Recycle Bin and safe writes.

mod atomic_write;
mod staging;
mod walk;

pub use atomic_write::{write_streamed, write_whole};
pub use staging::{PREFIX as STAGING_PREFIX, Staged, is_staging};
pub use walk::{Found, Walk, walk};

use std::fs;
use std::io::Read;
use std::path::Path;

/// Bytes the current user may still write on the drive holding `path`.
#[cfg(windows)]
pub fn free_space(path: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0u64;
    // SAFETY: `wide` is NUL-terminated and outlives the call; null pointers skip the other outputs.
    let ok = unsafe {
        windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut free,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    (ok != 0).then_some(free)
}

#[cfg(not(windows))]
pub fn free_space(_: &Path) -> Option<u64> {
    None
}

/// Free room for `path`, which may not exist yet: the nearest folder that does answers for it.
pub fn free_on(path: &Path) -> Option<u64> {
    path.ancestors().find_map(free_space)
}

/// Makes a phone file name legal on Windows (no <>:"/\|?*, no trailing dot/space, no CON/NUL...).
pub fn safe_name(name: &str) -> String {
    let mut s: String = name
        .chars()
        .map(|c| {
            if c < ' ' || r#"<>:"/\|?*"#.contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    if s.ends_with(['.', ' ']) {
        s = s.trim_end_matches(['.', ' ']).to_string() + "_";
    }
    let stem = s.split('.').next().unwrap_or("").to_ascii_uppercase();
    let reserved = ["CON", "PRN", "AUX", "NUL"].contains(&stem.as_str())
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.as_bytes()[3].is_ascii_digit());
    if reserved || s.is_empty() {
        s.insert(0, '_');
    }
    s
}

/// Total bytes of the files in a folder and the folders inside it.
pub fn folder_size(path: &Path) -> u64 {
    fs::read_dir(path)
        .into_iter()
        .flatten()
        .flatten()
        // DirEntry metadata does not follow links, so a link cannot loop the walk.
        .map(|e| match e.metadata() {
            Ok(m) if m.is_dir() => folder_size(&e.path()),
            Ok(m) => m.len(),
            Err(_) => 0,
        })
        .sum()
}

#[cfg(windows)]
pub fn recycle(path: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::{
        FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT,
        FOF_WANTNUKEWARNING, SHFILEOPSTRUCTW, SHFileOperationW,
    };
    // A list of paths that ends with two NULs.
    let from: Vec<u16> = path.as_os_str().encode_wide().chain([0, 0]).collect();
    let mut op = SHFILEOPSTRUCTW {
        wFunc: FO_DELETE,
        pFrom: from.as_ptr(),
        fFlags: (FOF_ALLOWUNDO
            | FOF_NOCONFIRMATION
            | FOF_WANTNUKEWARNING
            | FOF_SILENT
            | FOF_NOERRORUI) as u16,
        ..Default::default()
    };
    // SAFETY: `from` is double-NUL-terminated and outlives the call; the other pointers are null.
    let code = unsafe { SHFileOperationW(&mut op) };
    if op.fAnyOperationsAborted != 0 {
        Err("You chose to keep it, so the backup was not deleted.".into())
    } else if code != 0 {
        Err(format!(
            "Windows could not delete {} (code {code}). Close any window showing files from it and try again.",
            path.display()
        ))
    } else {
        Ok(())
    }
}

#[cfg(not(windows))]
pub fn recycle(_: &Path) -> Result<(), String> {
    Err("Deleting backups works on Windows only.".into())
}

/// True when both files hold the same bytes.
pub fn same_file(a: &Path, b: &Path) -> bool {
    use std::io::BufReader;
    let (Ok(fa), Ok(fb)) = (fs::File::open(a), fs::File::open(b)) else {
        return false;
    };
    if fa.metadata().map(|m| m.len()).ok() != fb.metadata().map(|m| m.len()).ok() {
        return false;
    }
    let (mut ra, mut rb) = (BufReader::new(fa), BufReader::new(fb));
    let (mut ba, mut bb) = (vec![0u8; 65536], vec![0u8; 65536]);
    loop {
        let Ok(n) = ra.read(&mut ba) else {
            return false;
        };
        // The sizes match, so the end of one file is the end of both.
        if n == 0 {
            return true;
        }
        if rb.read_exact(&mut bb[..n]).is_err() || ba[..n] != bb[..n] {
            return false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn makes_windows_safe_names() {
        assert_eq!(safe_name("photo.jpg"), "photo.jpg");
        assert_eq!(safe_name("a:b?c*.txt"), "a_b_c_.txt");
        assert_eq!(safe_name("ends with dot."), "ends with dot_");
        assert_eq!(safe_name("CON"), "_CON");
        assert_eq!(safe_name("nul.txt"), "_nul.txt");
        assert_eq!(safe_name("COM1"), "_COM1");
        assert_eq!(safe_name("COMMA"), "COMMA");
        assert_eq!(safe_name(""), "_");
    }

    #[test]
    fn compares_file_bytes() {
        let dir = std::env::temp_dir().join(format!("phone-backup-same-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let big: Vec<u8> = (0..200_000u32).map(|i| i as u8).collect();
        let mut other = big.clone();
        other[150_000] ^= 1;
        fs::write(dir.join("a"), &big).unwrap();
        fs::write(dir.join("b"), &big).unwrap();
        fs::write(dir.join("c"), &other).unwrap();
        let r = (
            same_file(&dir.join("a"), &dir.join("b")),
            same_file(&dir.join("a"), &dir.join("c")),
        );
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(r, (true, false));
    }
}
