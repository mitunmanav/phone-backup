//! Transactional writes for backup metadata and small payloads.
//! A staging file is owned by one writer. Never truncate or remove another writer's file.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn stage(path: &Path) -> io::Result<(PathBuf, File)> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("No parent folder"))?;
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::other("No file name"))?;
    for _ in 0..128 {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let part = format!(".phone-backup-write-{}-{id}.part", std::process::id());
        if name.to_string_lossy().to_lowercase() == part.to_lowercase() {
            continue;
        }
        let part = parent.join(part);
        match File::create_new(&part) {
            Ok(file) => return Ok((part, file)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "Could not allocate a unique backup staging file",
    ))
}

/// Write and sync before replacing the destination. A failed write preserves the old file.
/// A process crash may leave an orphan staging file; later writes never reuse it.
pub fn write_whole(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_streamed(path, |file| file.write_all(bytes))
}

/// Like [`write_whole`] for a payload written in parts: `write` gets the staging file.
pub fn write_streamed(
    path: &Path,
    write: impl FnOnce(&mut File) -> io::Result<()>,
) -> io::Result<()> {
    let (part, mut file) = stage(path)?;
    let result = write(&mut file).and_then(|()| file.sync_all());
    drop(file);
    // Antivirus can hold a new or replaced file for a moment.
    let result = result.and_then(|()| super::rename_patiently(&part, path));
    if result.is_err() {
        let _ = fs::remove_file(&part);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_write_preserves_previous_payload_and_allows_retry() {
        let root =
            std::env::temp_dir().join(format!("phone-backup-atomic-test-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let dest = root.join("payload");
        let unrelated = root.join("payload.part");
        fs::write(&dest, b"good").unwrap();
        fs::write(&unrelated, b"untouched").unwrap();

        let error = write_streamed(&dest, |file| {
            file.write_all(b"partial")?;
            Err(io::Error::other("injected write failure"))
        });
        assert!(error.is_err());
        assert_eq!(fs::read(&dest).unwrap(), b"good");
        assert_eq!(fs::read(&unrelated).unwrap(), b"untouched");
        assert_eq!(fs::read_dir(&root).unwrap().count(), 2);

        write_whole(&dest, b"new").unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"new");
        assert_eq!(fs::read(&unrelated).unwrap(), b"untouched");
        assert_eq!(fs::read_dir(&root).unwrap().count(), 2);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn failed_commit_preserves_destination_and_cleans_staging() {
        let root =
            std::env::temp_dir().join(format!("phone-backup-atomic-commit-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let dest = root.join("existing-directory");
        fs::create_dir(&dest).unwrap();
        let sentinel = dest.join("keep");
        fs::write(&sentinel, b"untouched").unwrap();

        assert!(write_whole(&dest, b"new payload").is_err());
        assert_eq!(fs::read(&sentinel).unwrap(), b"untouched");
        assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
        fs::remove_dir_all(&root).unwrap();
    }
}
