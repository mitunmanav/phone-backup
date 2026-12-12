//! Reading and writing files inside a backup, sealed or plain.

use crate::backup::{rel, sha256_bytes};
use crate::disk::{Staged, write_whole};
use crate::job::JobError;
use crate::library::HISTORY;
use crate::password::{
    CHANGED, LOCK, LOCK_COPY, Scope, changed_since_unlock, crypt, hex, key, key_of, lock_of, locked,
};
use std::fs;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;
use zeroize::Zeroizing;

/// `rel` (a path inside the backup, with `/`) without the `history/<run>/` in front.
fn latest_rel(rel: &str) -> &str {
    rel.strip_prefix(HISTORY)
        .and_then(|r| r.strip_prefix('/'))
        .and_then(|r| r.split_once('/'))
        .map_or(rel, |(_, r)| r)
}

/// True when a file at `rel` is protected under `scope`. The backup's own lists (checksums,
/// report, names, `run.json`) and exports are never protected.
pub fn protects(scope: Scope, rel: &str) -> bool {
    let rel = latest_rel(rel);
    let top = rel.split('/').next().unwrap_or_default();
    if !rel.contains('/') {
        return false;
    }
    match scope {
        Scope::Data => top == "data",
        // Also files the app makes from them, such as the HEIC tool's JPGs.
        Scope::All => top != crate::export::EXPORTS && top != HISTORY,
    }
}

/// Folders at the top of a backup that hold no phone files: exports made from it. The folder a
/// USB backup pulls into has a staging name, which every walk leaves out by itself.
pub fn is_scratch_folder(rel: &str) -> bool {
    rel == crate::export::EXPORTS
}

/// The error for a sealed file whose backup is not unlocked.
fn locked_error() -> io::Error {
    JobError::Locked.into_io(io::ErrorKind::PermissionDenied)
}

/// The backup folder holding `path`: the nearest folder above it with a password file.
pub fn root_of(path: &Path) -> Option<PathBuf> {
    path.ancestors()
        .skip(1)
        .find(|a| a.join(LOCK).is_file() || a.join(LOCK_COPY).is_file())
        .map(Path::to_path_buf)
}

/// True for a sealed file (`.pbenc`).
pub fn is_sealed(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == crypt::EXT)
}

/// `path` without `.pbenc`: the file's own name.
pub fn plain_path(path: &Path) -> PathBuf {
    if is_sealed(path) {
        path.with_extension("")
    } else {
        path.to_path_buf()
    }
}

/// Where the copy of `path` is kept: `path` itself, or its sealed copy. None when neither is.
pub fn stored(path: &Path) -> Option<PathBuf> {
    if path.exists() {
        return Some(path.to_path_buf());
    }
    let sealed = crypt::sealed_path(path);
    sealed.exists().then_some(sealed)
}

/// The key that opens a sealed file: its backup's, when unlocked in this session.
fn key_near(sealed: &Path) -> io::Result<crypt::Key> {
    root_of(sealed)
        .and_then(|r| key(&r))
        .ok_or_else(locked_error)
}

/// Reads a file of a backup. `path` may name the file or its sealed copy; a sealed copy is
/// opened with its backup's key. The bytes are wiped from memory when dropped: they may be a
/// sealed file's messages or contacts.
pub fn read_file(path: &Path) -> io::Result<Zeroizing<Vec<u8>>> {
    let at = stored(path).ok_or(io::ErrorKind::NotFound)?;
    if !is_sealed(&at) {
        return fs::read(at).map(Zeroizing::new);
    }
    let k = key_near(&at)?;
    let mut out = Zeroizing::new(Vec::new());
    crypt::decrypt(&k, &mut BufReader::new(fs::File::open(&at)?), &mut *out)?;
    Ok(out)
}

/// `read_file` as text, or None when it cannot be read. Wiped from memory when dropped.
pub fn read_text(path: &Path) -> Option<Zeroizing<String>> {
    let mut bytes = read_file(path).ok()?;
    match String::from_utf8(std::mem::take(&mut *bytes)) {
        Ok(text) => Some(Zeroizing::new(text)),
        Err(e) => {
            // Not text: the bytes are wiped all the same.
            drop(Zeroizing::new(e.into_bytes()));
            None
        }
    }
}

/// SHA-256 as 64 lower-case hex digits, as `checksums.sha256` holds it.
fn hex_sum(h: sha2::Sha256) -> String {
    hex(&sha2::Digest::finalize(h))
}

/// A writer that only hashes.
struct Hasher(sha2::Sha256);

impl Write for Hasher {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        sha2::Digest::update(&mut self.0, b);
        Ok(b.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// SHA-256 of a file's own bytes: a sealed copy is opened first. Read in chunks.
pub fn plain_sha256(path: &Path) -> io::Result<[u8; 32]> {
    let at = stored(path).ok_or(io::ErrorKind::NotFound)?;
    if !is_sealed(&at) {
        return sha256_bytes(&at);
    }
    sealed_sha256(&at)
}

/// SHA-256 of the file sealed at `path`, whatever its name, opened with its backup's key.
pub fn sealed_sha256(path: &Path) -> io::Result<[u8; 32]> {
    let k = key_near(path)?;
    let mut h = Hasher(sha2::Digest::new());
    crypt::decrypt(&k, &mut BufReader::new(fs::File::open(path)?), &mut h)?;
    Ok(sha2::Digest::finalize(h.0).into())
}

/// A reader or writer that hashes the bytes going through it, when asked to.
struct Tee<T> {
    inner: T,
    hash: Option<sha2::Sha256>,
}

impl<T> Tee<T> {
    fn new(inner: T, hash: bool) -> Self {
        Tee {
            inner,
            hash: hash.then(sha2::Digest::new),
        }
    }
    fn sum(self) -> Option<String> {
        self.hash.map(hex_sum)
    }
}

impl<R: Read> Read for Tee<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        if let Some(h) = &mut self.hash {
            sha2::Digest::update(h, &buf[..n]);
        }
        Ok(n)
    }
}

impl<W: Write> Write for Tee<W> {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(b)?;
        if let Some(h) = &mut self.hash {
            sha2::Digest::update(h, &b[..n]);
        }
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// What [`copy_hashed`] wrote.
#[derive(Debug)]
pub(crate) struct Copied {
    /// Where the copy is: the destination, or its sealed copy.
    pub at: PathBuf,
    /// SHA-256 of the source file's bytes as stored (sealed bytes for a sealed file).
    pub source_sum: String,
    /// SHA-256 of the copy's bytes as stored, as `checksums.sha256` lists it.
    pub sum: String,
}

/// Copies the file at `src` (plain or sealed) to `dst`, sealing it with `seal` (then saved as
/// `dst.pbenc`). The copy keeps the source's file time. It is written under a staging name,
/// synced, and only then renamed into place, so a stop or a power cut never leaves half a file
/// under the real name, and a phone file named like a side file is never touched. Sealed files
/// are read a chunk at a time, so a large video is never held in memory. Returns where the copy is.
pub fn copy_plain(src: &Path, dst: &Path, seal: Option<&crypt::Key>) -> io::Result<PathBuf> {
    copy_with(src, dst, seal, false).map(|c| c.at)
}

/// [`copy_plain`] that also hashes what it reads and writes, in the same pass.
pub(crate) fn copy_hashed(src: &Path, dst: &Path, seal: Option<&crypt::Key>) -> io::Result<Copied> {
    copy_with(src, dst, seal, true)
}

fn copy_with(src: &Path, dst: &Path, seal: Option<&crypt::Key>, hash: bool) -> io::Result<Copied> {
    let at = stored(src).ok_or(io::ErrorKind::NotFound)?;
    let target = match seal {
        Some(_) => crypt::sealed_path(dst),
        None => dst.to_path_buf(),
    };
    let source = fs::File::open(&at)?;
    let when = source.metadata()?.modified().ok();
    let mut staged = Staged::new(&target)?;
    let mut r = Tee::new(BufReader::with_capacity(1 << 18, source), hash);
    let mut w = Tee::new(BufWriter::with_capacity(1 << 18, staged.file()?), hash);
    match (is_sealed(&at), seal) {
        (false, None) => io::copy(&mut r, &mut w).map(|_| ()),
        (true, None) => crypt::decrypt(&key_near(&at)?, &mut r, &mut w).map(|_| ()),
        (false, Some(k)) => crypt::encrypt(k, &mut r, &mut w).map(|_| ()),
        (true, Some(k)) => {
            let from = key_near(&at)?;
            if from.bytes() == k.bytes() {
                // Same key: the sealed bytes already are what the copy needs.
                io::copy(&mut r, &mut w).map(|_| ())
            } else {
                // Opened and sealed again a chunk at a time.
                let mut opener = crypt::Opener::new(&from, &mut r)?;
                crypt::encrypt(k, &mut opener, &mut w).map(|_| ())
            }
        }
    }?;
    w.flush()?;
    let (source_sum, sum) = (r.sum(), w.sum());
    if let Some(t) = when {
        staged.file()?.set_modified(t)?;
    }
    staged.commit()?;
    Ok(Copied {
        at: target,
        source_sum: source_sum.unwrap_or_default(),
        sum: sum.unwrap_or_default(),
    })
}

/// The key to seal a file at `path` with, when backup `root`'s password protects that place.
/// Err when it protects it but was not unlocked.
pub fn seal_in(root: &Path, path: &Path) -> io::Result<Option<crypt::Key>> {
    match lock_of(root).map_err(io::Error::other)? {
        // A scope changed outside the app must not send files out plain.
        Some(l) if changed_since_unlock(&l) => Err(io::Error::other(CHANGED)),
        Some(l) if protects(l.scope, &rel(root, path)) => {
            key_of(&l).map(Some).ok_or_else(locked_error)
        }
        _ => Ok(None),
    }
}

/// The plain size of the file stored at `path`, sealed or not.
pub fn plain_size(path: &Path, stored_len: u64) -> Option<u64> {
    if is_sealed(path) {
        crypt::plain_len(stored_len)
    } else {
        Some(stored_len)
    }
}

/// True when reading the backup needs a password not yet entered: for its personal data, or
/// with `files` for its files and apps, which only scope "all" protects.
pub fn needs_password(root: &Path, files: bool) -> bool {
    locked(root)
        && (!files
            || lock_of(root)
                .map(|l| l.is_none_or(|l| l.scope == Scope::All))
                .unwrap_or(true))
}

/// Writes `bytes` to `path` in backup `root`, sealed when its password protects that place.
/// Returns where the file is.
pub fn write_file(root: &Path, path: &Path, bytes: &[u8]) -> io::Result<PathBuf> {
    let sealed = crypt::sealed_path(path);
    let (at, other) = match seal_in(root, path)? {
        Some(k) => {
            write_whole(&sealed, &crypt::encrypt_bytes(&k, bytes))?;
            (sealed, path.to_path_buf())
        }
        None => {
            write_whole(path, bytes)?;
            (path.to_path_buf(), sealed)
        }
    };
    // An older copy in the other form would be read in place of this one, or kept beside it.
    match fs::remove_file(&other) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(at),
    }
}

const OPEN_PREFIX: &str = "phone-backup-open-";

/// The folder for opened copies of sealed files, emptied when the app closes.
fn open_dir() -> PathBuf {
    std::env::temp_dir().join(format!("{OPEN_PREFIX}{}", std::process::id()))
}

/// A plain copy of a sealed file in a temporary folder, for opening in another program.
/// Plain files are returned as they are.
pub fn open_copy(path: &Path) -> io::Result<PathBuf> {
    let at = stored(path).ok_or(io::ErrorKind::NotFound)?;
    if !is_sealed(&at) {
        return Ok(at);
    }
    let dir = open_slot()?;
    let name = plain_path(&at);
    copy_plain(&at, &dir.join(name.file_name().unwrap_or_default()), None)
}

/// A new empty folder for one file copied out to be opened in another program, emptied when the
/// app closes. A folder per file keeps two files of the same name apart.
pub fn open_slot() -> io::Result<PathBuf> {
    let dir = open_dir().join(hex(&crypt::random::<4>()));
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// How many times closing tries to delete the opened copies, and the wait between tries.
const REMOVE_TRIES: u32 = 8;
const REMOVE_WAIT: Duration = Duration::from_millis(250);

/// Deletes the opened copies of sealed files. On Windows a program still showing one holds it
/// for a moment, so a failed delete is tried again for about 2 seconds. True when some are still
/// there: the next start of the app removes them. Copies left by a crash also wait for it.
pub fn remove_open_copies() -> bool {
    remove_retrying(&open_dir(), REMOVE_TRIES, REMOVE_WAIT, |dir| {
        fs::remove_dir_all(dir)
    })
}

/// Runs `remove` on `dir` up to `tries` times, `wait` apart, until it is gone. True when it is
/// still there.
fn remove_retrying(
    dir: &Path,
    tries: u32,
    wait: Duration,
    mut remove: impl FnMut(&Path) -> io::Result<()>,
) -> bool {
    for n in 1..=tries {
        match remove(dir) {
            Ok(()) => return false,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return false,
            Err(_) if n < tries => std::thread::sleep(wait),
            Err(_) => {}
        }
    }
    dir.exists()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::password::crypt::Key;
    use crate::password::{forget, set_password};
    use std::time::UNIX_EPOCH;

    /// A backup folder with a password over `scope`, deleted and forgotten when the test ends.
    struct Protected(tempfile::TempDir);

    impl Protected {
        fn new(scope: Scope) -> Protected {
            let dir = tempfile::tempdir().unwrap();
            set_password(dir.path(), "pw", scope).unwrap();
            Protected(dir)
        }
        fn path(&self) -> &Path {
            self.0.path()
        }
    }

    impl Drop for Protected {
        fn drop(&mut self) {
            forget(self.path());
        }
    }

    fn sum_of(bytes: &[u8]) -> [u8; 32] {
        use sha2::Digest;
        sha2::Sha256::digest(bytes).into()
    }

    #[test]
    fn a_protected_file_is_written_sealed_and_read_by_either_name() {
        let root = Protected::new(Scope::Data);
        let sms = root.path().join("data/sms.txt");
        fs::create_dir_all(sms.parent().unwrap()).unwrap();

        let at = write_file(root.path(), &sms, b"hello").unwrap();

        assert_eq!(at, crypt::sealed_path(&sms));
        assert_eq!(stored(&sms), Some(at.clone()));
        assert_eq!(plain_path(&at), sms);
        assert_eq!(root_of(&at).as_deref(), Some(root.path()));
        assert_eq!(*read_file(&sms).unwrap(), b"hello");
        assert_eq!(*read_file(&at).unwrap(), b"hello");
        assert_eq!(plain_sha256(&at).unwrap(), sum_of(b"hello"));
    }

    #[test]
    fn a_new_copy_takes_out_the_older_copy_in_the_other_form() {
        let root = Protected::new(Scope::Data);
        let sms = root.path().join("data/sms.txt");
        fs::create_dir_all(sms.parent().unwrap()).unwrap();
        fs::write(&sms, b"old plain").unwrap();

        let at = write_file(root.path(), &sms, b"new sealed").unwrap();

        assert!(!sms.exists());
        assert_eq!(*read_file(&sms).unwrap(), b"new sealed");

        let note = root.path().join("note.txt");
        let sealed_note = crypt::sealed_path(&note);
        fs::copy(&at, &sealed_note).unwrap();
        write_file(root.path(), &note, b"plain").unwrap();
        assert!(!sealed_note.exists());
        assert_eq!(*read_file(&note).unwrap(), b"plain");
    }

    #[test]
    fn opened_text_is_wiped_when_dropped() {
        let root = Protected::new(Scope::Data);
        let sms = root.path().join("data/sms.txt");
        fs::create_dir_all(sms.parent().unwrap()).unwrap();
        write_file(root.path(), &sms, b"a secret").unwrap();
        let bytes = root.path().join("data/raw.bin");
        fs::write(&bytes, [0xff, 0xfe, 0x00]).unwrap();

        // The type is the promise: both come back wrapped, so dropping them wipes them.
        let text: Option<Zeroizing<String>> = read_text(&sms);
        let raw: io::Result<Zeroizing<Vec<u8>>> = read_file(&bytes);
        assert_eq!(text.as_deref().map(String::as_str), Some("a secret"));
        assert_eq!(*raw.unwrap(), [0xff, 0xfe, 0x00]);
        assert!(read_text(&bytes).is_none());
    }

    #[test]
    fn a_file_outside_the_scope_stays_plain() {
        let root = Protected::new(Scope::Data);
        let note = root.path().join("note.txt");
        assert_eq!(write_file(root.path(), &note, b"x").unwrap(), note);
        assert_eq!(*read_file(&note).unwrap(), b"x");
    }

    #[test]
    fn a_locked_backup_is_neither_read_nor_written() {
        let root = Protected::new(Scope::Data);
        let sms = root.path().join("data/sms.txt");
        fs::create_dir_all(sms.parent().unwrap()).unwrap();
        write_file(root.path(), &sms, b"hello").unwrap();
        forget(root.path());

        assert_eq!(
            read_file(&sms).map_err(|e| e.kind()),
            Err(io::ErrorKind::PermissionDenied)
        );
        assert!(write_file(root.path(), &sms, b"new").is_err());
    }

    #[test]
    fn copies_open_reseal_and_keep_the_file_time() {
        let root = Protected::new(Scope::Data);
        let sms = root.path().join("data/sms.txt");
        fs::create_dir_all(sms.parent().unwrap()).unwrap();
        let at = write_file(root.path(), &sms, b"hello").unwrap();
        let when = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        fs::File::options()
            .write(true)
            .open(&at)
            .unwrap()
            .set_modified(when)
            .unwrap();
        let out = tempfile::tempdir().unwrap();

        let plain = copy_plain(&at, &out.path().join("sms.txt"), None).unwrap();
        let other = Key::random();
        let resealed = copy_plain(&at, &out.path().join("again.txt"), Some(&other)).unwrap();

        assert_eq!(fs::read(&plain).unwrap(), b"hello");
        assert_eq!(resealed, out.path().join("again.txt.pbenc"));
        let back = crypt::decrypt_bytes(&other, &fs::read(&resealed).unwrap()).unwrap();
        assert_eq!(back.as_slice(), b"hello");
        for copy in [&plain, &resealed] {
            assert_eq!(fs::metadata(copy).unwrap().modified().unwrap(), when);
        }
        assert_eq!(fs::read_dir(out.path()).unwrap().count(), 2);
    }

    #[test]
    fn a_copy_under_the_same_key_keeps_the_sealed_bytes() {
        let root = Protected::new(Scope::Data);
        let sms = root.path().join("data/sms.txt");
        fs::create_dir_all(sms.parent().unwrap()).unwrap();
        let at = write_file(root.path(), &sms, b"hello").unwrap();
        let k = key(root.path()).unwrap();

        let copy = copy_plain(&at, &root.path().join("data/copy.txt"), Some(&k)).unwrap();

        assert_eq!(fs::read(copy).unwrap(), fs::read(&at).unwrap());
    }

    #[test]
    fn a_large_sealed_file_is_resealed_under_another_key() {
        let root = Protected::new(Scope::All);
        let video = root.path().join("files/v.mp4");
        fs::create_dir_all(video.parent().unwrap()).unwrap();
        let plain: Vec<u8> = (0..(3 << 20) + 11).map(|i| (i % 253) as u8).collect();
        let at = write_file(root.path(), &video, &plain).unwrap();
        let (other, out) = (Key::random(), tempfile::tempdir().unwrap());

        let copied = copy_hashed(&at, &out.path().join("v.mp4"), Some(&other)).unwrap();

        let sealed = fs::read(&copied.at).unwrap();
        assert_eq!(*crypt::decrypt_bytes(&other, &sealed).unwrap(), plain);
        assert_eq!(copied.sum, hex(&sum_of(&sealed)));
        assert_eq!(copied.source_sum, hex(&sum_of(&fs::read(&at).unwrap())));
    }

    #[test]
    fn a_copy_never_touches_a_phone_file_named_like_a_side_file() {
        let dir = tempfile::tempdir().unwrap();
        let (src, dst) = (dir.path().join("in.mp4"), dir.path().join("movie.mp4"));
        fs::write(&src, "new").unwrap();
        fs::write(dir.path().join("movie.mp4.part"), "the phone's own").unwrap();

        copy_plain(&src, &dst, None).unwrap();

        assert_eq!(fs::read_to_string(&dst).unwrap(), "new");
        assert_eq!(
            fs::read_to_string(dir.path().join("movie.mp4.part")).unwrap(),
            "the phone's own"
        );
    }

    #[test]
    fn a_failed_copy_leaves_nothing_behind() {
        let root = Protected::new(Scope::Data);
        let sms = root.path().join("data/sms.txt");
        fs::create_dir_all(sms.parent().unwrap()).unwrap();
        let at = write_file(root.path(), &sms, b"hello").unwrap();
        forget(root.path());
        let out = tempfile::tempdir().unwrap();

        assert!(copy_plain(&at, &out.path().join("sms.txt"), None).is_err());

        assert_eq!(fs::read_dir(out.path()).unwrap().count(), 0);
    }

    #[test]
    fn open_copies_are_removed_again_when_the_first_delete_fails() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("open");
        fs::create_dir_all(dir.join("ab12")).unwrap();
        fs::write(dir.join("ab12/photo.jpg"), "photo").unwrap();
        let mut tries = 0;

        let left = remove_retrying(&dir, 3, Duration::ZERO, |d| {
            tries += 1;
            if tries == 1 {
                Err(io::Error::from(io::ErrorKind::PermissionDenied))
            } else {
                fs::remove_dir_all(d)
            }
        });

        assert!(!left);
        assert!(!dir.exists());
        assert_eq!(tries, 2);
    }

    #[test]
    fn open_copies_that_cannot_be_removed_are_said_to_be_left() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("open");
        fs::create_dir_all(&dir).unwrap();

        let left = remove_retrying(&dir, 3, Duration::ZERO, |_| {
            Err(io::Error::from(io::ErrorKind::PermissionDenied))
        });

        assert!(left);
    }

    #[test]
    fn scope_decides_which_files_are_protected() {
        for (rel, data, all) in [
            ("data/sms.txt", true, true),
            ("data/mms/12_a.jpg", true, true),
            ("history/2026-11-10_143205/data/sms.txt", true, true),
            ("files/DCIM/a.jpg", false, true),
            ("sdcard_1/x.txt", false, true),
            ("apps/com.x/base.apk", false, true),
            ("history/2026-11-10_143205/files/DCIM/a.jpg", false, true),
            ("history/2026-11-10_143205/run.json", false, false),
            ("jpg/files/DCIM/a.jpg", false, true),
            ("checksums.sha256", false, false),
            ("report.txt", false, false),
            ("encryption.json", false, false),
            ("exports/messages.html", false, false),
            ("data", false, false),
        ] {
            assert_eq!(protects(Scope::Data, rel), data, "{rel}");
            assert_eq!(protects(Scope::All, rel), all, "{rel}");
        }
    }
}
