//! Reading and writing files inside a backup, sealed or plain.

use crate::backup::{rel, sha256_bytes};
use crate::disk::{self, Staged, fold_case, same_file, write_whole};
use crate::job::JobError;
use crate::library::HISTORY;
use crate::password::{
    CHANGED, LOCK, LOCK_COPY, Scope, changed_since_unlock, crypt, hex, key, key_of, lock_of,
    locked, times_locked,
};
use crate::phone::Seal;
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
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

/// How many bytes sealing adds to a file of `size` bytes kept at `path`; None for a plain one.
pub(crate) fn sealing_adds(path: &Path, size: u64) -> Option<u64> {
    is_sealed(path).then(|| crypt::sealed_len(size).saturating_sub(size))
}

/// `path` without `.pbenc`: the file's own name.
pub fn plain_path(path: &Path) -> PathBuf {
    if is_sealed(path) {
        path.with_extension("")
    } else {
        path.to_path_buf()
    }
}

/// The other name a file kept at `path` can have: plain for a sealed one, sealed for a plain one.
pub(crate) fn other_form(path: &Path) -> PathBuf {
    match is_sealed(path) {
        true => plain_path(path),
        false => crypt::sealed_path(path),
    }
}

/// The locked copy left beside `path`, the open name of a file whose new copy is about to take its
/// place: it moves into history then, or every older version would lose it. Left by a password
/// change that was cut short, when the password now leaves the file open. None when an open copy
/// is there too: that one is replaced, and the locked one stays until the change is finished, as
/// a version whose history held both could not be changed. Only in a backup with a password:
/// elsewhere such a name can be a phone file's own. A copy that cannot be looked at counts as
/// there, so moving it fails and nothing takes its place.
pub(crate) fn locked_beside(path: &Path) -> Option<PathBuf> {
    let sealed = crypt::sealed_path(path);
    let there = !is_sealed(path)
        && sealed.try_exists().unwrap_or(true)
        && !path.try_exists().unwrap_or(true)
        && root_of(path).is_some();
    there.then_some(sealed)
}

/// Where the copy of `path` is kept: `path` itself, or its sealed copy. None when neither is.
pub fn stored(path: &Path) -> Option<PathBuf> {
    if path.exists() {
        return Some(path.to_path_buf());
    }
    let sealed = crypt::sealed_path(path);
    sealed.exists().then_some(sealed)
}

/// Leave to seal and open files with [`crypt`]. Only this module can make one, and each of
/// crypt's sealing and opening functions takes one, so the compiler refuses a crypto call
/// anywhere else: features go through [`StoredFile`] and the functions here.
///
/// ```compile_fail
/// let leave = phone_backup::store::Sealing(());
/// ```
///
/// ```compile_fail
/// let key = phone_backup::password::crypt::Key::random();
/// let sealed = phone_backup::password::crypt::encrypt_bytes(&key, b"messages");
/// ```
pub struct Sealing(());

/// The one leave, used by this module's own calls.
const LEAVE: Sealing = Sealing(());

/// A file of a backup as it is kept on disk: plain, or sealed with the backup's password.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoredFile {
    Plain(PathBuf),
    Sealed(PathBuf),
    /// A sealed file moved for a moment to `at`, a name in its folder that is no file's own:
    /// still the file sealed for `home`, where it belongs, and opened as that one.
    SealedAside {
        at: PathBuf,
        home: PathBuf,
    },
}

/// Where the file at `path` (named plain or sealed) is kept, as a [`StoredFile`]. None when
/// neither form is there.
pub fn locate(path: &Path) -> Option<StoredFile> {
    stored(path).map(|at| StoredFile::at(&at))
}

impl StoredFile {
    /// The file kept at `path`, plain or sealed as its name says. It need not exist.
    pub fn at(path: &Path) -> StoredFile {
        match is_sealed(path) {
            true => StoredFile::Sealed(path.to_path_buf()),
            false => StoredFile::Plain(path.to_path_buf()),
        }
    }

    /// Where the file is on disk.
    pub fn path(&self) -> &Path {
        match self {
            StoredFile::Plain(p) | StoredFile::Sealed(p) => p,
            StoredFile::SealedAside { at, .. } => at,
        }
    }

    /// For a sealed file: where it is, and where it belongs, whose place it was sealed for.
    fn sealed_home(&self) -> Option<(&Path, &Path)> {
        match self {
            StoredFile::Plain(_) => None,
            StoredFile::Sealed(p) => Some((p, p)),
            StoredFile::SealedAside { at, home } => Some((at, home)),
        }
    }

    /// The same file kept at `to`, such as under a name it was moved aside to.
    pub fn moved_to(&self, to: PathBuf) -> StoredFile {
        match self {
            StoredFile::Plain(_) => StoredFile::Plain(to),
            StoredFile::Sealed(home) | StoredFile::SealedAside { home, .. } => {
                StoredFile::SealedAside {
                    at: to,
                    home: home.clone(),
                }
            }
        }
    }

    /// Where a file kept like this one would be kept under the plain name `plain`: at `plain`,
    /// or at its sealed copy.
    pub fn named(&self, plain: &Path) -> PathBuf {
        match self {
            StoredFile::Plain(_) => plain.to_path_buf(),
            _ => crypt::sealed_path(plain),
        }
    }

    /// The file's own bytes, a chunk at a time: a sealed file is opened with its backup's key,
    /// and a read fails where it was changed or cut short. Err when its backup is locked.
    pub fn open(&self) -> io::Result<Box<dyn Read + Send>> {
        self.open_file(fs::File::open(self.path())?)
    }

    /// [`StoredFile::open`], the file opened through `inside`: never through a link or junction
    /// on its way, even one swapped in after the backup was listed.
    pub fn open_inside(&self, inside: &crate::disk::Inside) -> io::Result<Box<dyn Read + Send>> {
        self.open_file(inside.open(self.path())?)
    }

    /// [`StoredFile::open_hashed`], the file opened through `inside`.
    pub fn open_hashed_inside(
        &self,
        inside: &crate::disk::Inside,
    ) -> io::Result<(Box<dyn Read + Send>, ReadSum)> {
        self.hashed(self.open_inside(inside)?)
    }

    /// The own bytes of this file, already open as `file`.
    fn open_file(&self, file: fs::File) -> io::Result<Box<dyn Read + Send>> {
        let r = BufReader::with_capacity(1 << 18, file);
        Ok(match self.sealed_home() {
            None => Box::new(r),
            Some((_, home)) => {
                let (key, place) = key_and_place(home)?;
                Box::new(crypt::opener(&LEAVE, &key, &place, r)?)
            }
        })
    }

    /// [`StoredFile::open`], with what `checksums.sha256` lists for the file, known once all of
    /// it was read: a sealed file's sealed bytes are hashed on the way in, so they are not read
    /// a second time for it.
    pub fn open_listed(&self) -> io::Result<(Box<dyn Read + Send>, ListedSum)> {
        let Some((at, home)) = self.sealed_home() else {
            return Ok((self.open()?, ListedSum(None)));
        };
        let sum = Arc::new(Mutex::new(<sha2::Sha256 as sha2::Digest>::new()));
        let tee = SharedTee {
            r: fs::File::open(at)?,
            sum: Arc::clone(&sum),
        };
        let r = BufReader::with_capacity(1 << 18, tee);
        let (key, place) = key_and_place(home)?;
        let opened = crypt::opener(&LEAVE, &key, &place, r)?;
        Ok((Box::new(opened), ListedSum(Some(sum))))
    }

    /// [`StoredFile::open`], with the SHA-256 of the file's own bytes as they are read: the bytes
    /// a copy of it holds, known once all of it was read.
    pub fn open_hashed(&self) -> io::Result<(Box<dyn Read + Send>, ReadSum)> {
        self.hashed(self.open()?)
    }

    /// `opened`, the file's own bytes, hashed as they are read.
    fn hashed(&self, opened: Box<dyn Read + Send>) -> io::Result<(Box<dyn Read + Send>, ReadSum)> {
        let sum = Arc::new(Mutex::new(<sha2::Sha256 as sha2::Digest>::new()));
        let r = SharedTee {
            r: opened,
            sum: Arc::clone(&sum),
        };
        Ok((Box::new(r), ReadSum(sum)))
    }

    /// SHA-256 of the file's own bytes. Read in chunks.
    pub fn hash(&self) -> io::Result<[u8; 32]> {
        match self.sealed_home() {
            None => sha256_bytes(self.path()),
            Some((at, home)) => sealed_sha256(at, home),
        }
    }

    /// Ok when the file opens where it is kept: a sealed file's first chunk is opened, which
    /// fails (`InvalidData`) for a file sealed for another place or another backup, or one
    /// whose start was changed. A plain file always opens. Err when its backup is locked.
    pub fn opens(&self) -> io::Result<()> {
        if self.sealed_home().is_none() {
            return Ok(());
        }
        let mut first = [0; 1];
        self.open()?.read(&mut first).map(drop)
    }

    /// [`StoredFile::opens`], the file opened through `inside`, never through a link.
    pub fn opens_inside(&self, inside: &crate::disk::Inside) -> io::Result<()> {
        if self.sealed_home().is_none() {
            return Ok(());
        }
        let mut first = [0; 1];
        self.open_inside(inside)?.read(&mut first).map(drop)
    }

    /// The size of the file's own bytes, when `stored_len` bytes are kept on disk. None for a
    /// sealed file of a size no sealed file has.
    pub fn plain_len(&self, stored_len: u64) -> Option<u64> {
        match self {
            StoredFile::Plain(_) => Some(stored_len),
            _ => crypt::plain_len(stored_len),
        }
    }

    /// Moves the file to `to`, a name in the same backup in the same form (see
    /// [`StoredFile::named`]), never over a file there: a plain file with `rename`, a sealed
    /// one sealed again for its new place, since it is bound to the place it was sealed for.
    /// Err `AlreadyExists` when a file is at `to`.
    pub fn move_to(
        &self,
        to: &Path,
        rename: impl FnOnce(&Path, &Path) -> io::Result<()>,
    ) -> io::Result<()> {
        match self.sealed_home() {
            None => rename(self.path(), to),
            Some((at, home)) => move_sealed(at, home, to),
        }
    }

    /// [`copy_plain`] of this file to `dst`.
    pub fn copy_to(&self, dst: &Path, seal: Option<&crypt::Key>) -> io::Result<PathBuf> {
        copy_with(self, dst, seal, false, false).map(|c| c.at)
    }
}

/// The file at `path`'s own bytes, a chunk at a time ([`StoredFile::open`]). `path` may name
/// the file or its sealed copy.
pub fn open(path: &Path) -> io::Result<Box<dyn Read + Send>> {
    locate(path).ok_or(io::ErrorKind::NotFound)?.open()
}

/// `len` of the own bytes of the file stored at `path` from byte `at`: fewer at the file's
/// end. A plain file is read from `at`; a sealed one is opened from its start, and what was
/// opened is kept when a later chunk will not open. None when it cannot be read at all. The file
/// is opened through `inside`, never through a link or junction.
pub fn read_part(inside: &disk::Inside, path: &Path, at: u64, len: u64) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    match StoredFile::at(path) {
        StoredFile::Plain(p) => {
            use std::io::Seek;
            let mut file = inside.open(&p).ok()?;
            file.seek(io::SeekFrom::Start(at)).ok()?;
            file.take(len).read_to_end(&mut out).ok()?;
        }
        sealed => {
            let mut r = sealed.open_inside(inside).ok()?;
            io::copy(&mut (&mut r).take(at), &mut io::sink()).ok()?;
            let _ = r.take(len).read_to_end(&mut out);
        }
    }
    Some(out)
}

/// True when `a` and `b` hold the same file, each opened if sealed. Two plain files are
/// compared byte by byte; any other pair by their own bytes, opened a chunk at a time. Either
/// way the reading stops at the first difference. False when either cannot be read.
pub fn same_contents(a: &StoredFile, b: &StoredFile) -> bool {
    if let (StoredFile::Plain(a), StoredFile::Plain(b)) = (a, b) {
        return same_file(a, b);
    }
    let len = |f: &StoredFile| {
        fs::metadata(f.path())
            .ok()
            .and_then(|m| f.plain_len(m.len()))
    };
    if let (Some(x), Some(y)) = (len(a), len(b))
        && x != y
    {
        return false;
    }
    let (Ok(mut a), Ok(mut b)) = (a.open(), b.open()) else {
        return false;
    };
    let (mut ba, mut bb) = (vec![0u8; 1 << 16], vec![0u8; 1 << 16]);
    loop {
        let Ok(n) = a.read(&mut ba) else {
            return false;
        };
        if n == 0 {
            return b.read(&mut bb[..1]).is_ok_and(|m| m == 0);
        }
        if b.read_exact(&mut bb[..n]).is_err() || ba[..n] != bb[..n] {
            return false;
        }
    }
}

/// The sum `checksums.sha256` lists for the file at `path` when it is the sum of the file's
/// own bytes: a plain file's. A sealed file is listed by its sealed bytes, which differ each
/// time the same file is sealed, so it has none. Nothing is read.
pub fn own_listed_sum<'a>(path: &Path, listed: Option<&'a str>) -> Option<&'a str> {
    listed.filter(|_| !is_sealed(path))
}

/// SHA-256 of the own bytes of the file at `path`, in hex, when the file is as `listed`, its
/// line in `checksums.sha256`, says: for a plain file that line itself, nothing read; a sealed
/// file is opened and hashed in one read that also checks its sealed bytes against the line.
/// None when there is no line, or a sealed file cannot be opened or is not as listed.
pub fn own_sum(path: &Path, listed: Option<&str>) -> Option<String> {
    let listed = listed?;
    let stored = StoredFile::at(path);
    let Some((at, home)) = stored.sealed_home() else {
        return Some(listed.to_string());
    };
    let (key, place) = key_and_place(home).ok()?;
    let mut sealed = Tee::new(BufReader::new(fs::File::open(at).ok()?), true);
    let mut own = Hasher(sha2::Digest::new());
    crypt::open(&LEAVE, &key, &place, &mut sealed, &mut own).ok()?;
    io::copy(&mut sealed, &mut io::sink()).ok()?;
    let as_listed = sealed.sum()?.eq_ignore_ascii_case(listed);
    as_listed.then(|| hex_sum(own.0))
}

/// What `checksums.sha256` lists for a file read through [`StoredFile::open_listed`].
pub struct ListedSum(Option<Arc<Mutex<sha2::Sha256>>>);

impl ListedSum {
    /// The listed sum of the file, once all of it was read, given `own`, the SHA-256 (hex) of
    /// its own bytes as they were read: that same sum for a plain file; for a sealed one, the
    /// sum of its sealed bytes.
    pub fn of(self, own: &str) -> String {
        match self.0 {
            None => own.to_string(),
            Some(sum) => {
                let sum = sum.lock().unwrap_or_else(PoisonError::into_inner).clone();
                hex(&sha2::Digest::finalize(sum))
            }
        }
    }
}

/// The SHA-256 of what was read so far through [`StoredFile::open_hashed`].
pub struct ReadSum(Arc<Mutex<sha2::Sha256>>);

impl ReadSum {
    /// That SHA-256, as `checksums.sha256` writes one.
    pub fn hex(&self) -> String {
        hex_sum(
            self.0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone(),
        )
    }
}

/// A reader that hashes every byte it hands on into a sum it shares, so the sum can be read
/// after the reader was handed to another one.
struct SharedTee<R: Read> {
    r: R,
    sum: Arc<Mutex<sha2::Sha256>>,
}

impl<R: Read> Read for SharedTee<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.r.read(buf)?;
        let mut sum = self.sum.lock().unwrap_or_else(PoisonError::into_inner);
        sha2::Digest::update(&mut *sum, buf.get(..n).unwrap_or_default());
        Ok(n)
    }
}

/// The backup whose password the first sealed file among `paths` needs, when it was not
/// entered in this session: nothing can be read from it until it is.
pub fn first_locked<'a>(paths: impl IntoIterator<Item = &'a Path>) -> Option<PathBuf> {
    paths
        .into_iter()
        .find(|p| is_sealed(p))
        .and_then(root_of)
        .filter(|root| locked(root))
}

/// `files` with a file kept both plain and sealed (`x` and `x.pbenc`, left by a stop part way
/// through a password change) listed once: in its sealed form when `sealed`, else plain.
pub fn one_form_each(files: Vec<PathBuf>, sealed: bool) -> Vec<PathBuf> {
    let names: std::collections::HashSet<PathBuf> = files.iter().cloned().collect();
    let pair = |f: &Path| match is_sealed(f) {
        true => names.contains(&plain_path(f)),
        false => names.contains(&crypt::sealed_path(f)),
    };
    let keep: Vec<bool> = files
        .iter()
        .map(|f| !pair(f) || is_sealed(f) == sealed)
        .collect();
    files
        .into_iter()
        .zip(keep)
        .filter_map(|(f, k)| k.then_some(f))
        .collect()
}

/// `plain` as kept on disk at `at` (named plain or sealed): sealed with `seal` for that place,
/// or as it is. Err when it is to be sealed and no backup with a password holds `at`.
pub fn stored_bytes(seal: Option<&crypt::Key>, at: &Path, plain: &[u8]) -> io::Result<Vec<u8>> {
    match seal {
        Some(k) => Ok(crypt::seal_bytes(&LEAVE, k, &place_of(at)?, plain)),
        None => Ok(plain.to_vec()),
    }
}

/// True when `stored`, kept at `at` sealed with `seal` or plain, holds exactly `plain`. A sealed
/// copy differs on every write, so the bytes inside it are compared.
pub fn holds(seal: Option<&crypt::Key>, at: &Path, stored: &[u8], plain: &[u8]) -> bool {
    match seal {
        Some(k) => place_of(at).is_ok_and(|place| {
            crypt::open_bytes(&LEAVE, k, &place, stored).is_ok_and(|o| o.as_slice() == plain)
        }),
        None => stored == plain,
    }
}

/// `plain` sealed with `key` for `place`, for tests that need sealed bytes outside a backup.
#[cfg(test)]
pub(crate) fn seal_for_test(key: &crypt::Key, place: &str, plain: &[u8]) -> Vec<u8> {
    crypt::seal_bytes(&LEAVE, key, place, plain)
}

/// Opens bytes sealed with `key` to be kept at `at`, for tests that check what was sealed.
#[cfg(test)]
pub(crate) fn open_bytes(
    key: &crypt::Key,
    at: &Path,
    sealed: &[u8],
) -> io::Result<Zeroizing<Vec<u8>>> {
    crypt::open_bytes(&LEAVE, key, &place_of(at)?, sealed)
}

/// How a file kept at `at` is sealed as it arrives: with `key`, for that place. None for one
/// kept plain, and with no key.
pub(crate) fn seal_for<'a>(key: Option<&'a crypt::Key>, at: &'a Path) -> Option<Seal<'a>> {
    key.filter(|_| is_sealed(at)).map(|key| (key, at))
}

/// The size of the own bytes in a copy of `stored` bytes that came sealed, or plain. None for a
/// size no sealed copy has.
pub(crate) fn own_len(sealed: bool, stored: u64) -> Option<u64> {
    match sealed {
        true => crypt::plain_len(stored),
        false => Some(stored),
    }
}

/// A copy pulled from the phone, waiting in a staging folder.
pub(crate) struct Waiting<'a> {
    /// Where it is.
    pub at: &'a Path,
    /// Its place in the backup.
    pub place: &'a Path,
    /// It was sealed for its place as it came.
    pub sealed: bool,
    /// The copy, when it is still open from being written here.
    pub open: Option<fs::File>,
}

/// Flushes to the drive, up to `threads` at once, each of `copies` that takes its place as it is,
/// and says for each, in order, whether that worked. A plain copy whose place is sealed is not
/// flushed, and is Ok: it is sealed into a new copy, which is flushed as it is committed
/// ([`seal_staged_hashed`]).
pub(crate) fn flush_as_they_are(copies: Vec<Waiting<'_>>, threads: usize) -> Vec<io::Result<()>> {
    let to_seal = |c: &Waiting<'_>| is_sealed(c.place) && !c.sealed;
    let sealed_next: Vec<bool> = copies.iter().map(to_seal).collect();
    // A copy still open from being written here is flushed through that handle; one to be
    // sealed is closed, as the seal reads it by its path.
    let as_they_are: Vec<(&Path, Option<fs::File>)> = copies
        .into_iter()
        .filter(|c| !to_seal(c))
        .map(|c| (c.at, c.open))
        .collect();
    let mut flushed = disk::flush_all_open(as_they_are, threads).into_iter();
    sealed_next
        .into_iter()
        .map(|sealed_next| match sealed_next {
            true => Ok(()),
            false => flushed
                .next()
                .unwrap_or_else(|| Err(io::Error::other("it was not flushed to the drive"))),
        })
        .collect()
}

/// A sealed copy of the plain file at `plain`, staged beside `sealed`, ready to commit, with the
/// SHA-256 of the sealed bytes, made as they are written: what `checksums.sha256` lists for the
/// copy. Read and sealed a chunk at a time.
pub(crate) fn seal_staged_hashed(
    plain: &Path,
    sealed: &Path,
    key: &crypt::Key,
) -> io::Result<(Staged, String)> {
    let mut staged = Staged::new(sealed)?;
    let sum = {
        let mut r = BufReader::with_capacity(1 << 18, fs::File::open(plain)?);
        let mut w = SealingWriter::new(staged.file()?, key, sealed, false)?;
        io::copy(&mut r, &mut w)?;
        w.finish()?.1.sum
    };
    Ok((staged, sum))
}

/// Seals a file's own bytes as they arrive, a piece at a time, so only the sealed ones reach the
/// drive. Nothing in it says when the file is whole: only [`SealingWriter::finish`] does, called
/// once every check of the transfer passed. Dropped without it, what was written does not open,
/// and whoever made the staging file removes it.
pub(crate) struct SealingWriter<W: Write>(Tee<crypt::Sealer<Tee<Gather<W>>>>);

/// The SHA-256 of a file written by a [`SealingWriter`] or an [`Incoming`].
pub(crate) struct Sums {
    /// Of its own bytes. For a sealed copy only when asked for.
    pub own: Option<String>,
    /// Of the bytes as stored, as `checksums.sha256` lists the copy.
    pub sum: String,
}

impl<W: Write> SealingWriter<W> {
    /// Seals into `w`, a staging file, with `key` for the file's place at `sealed`. Hashes the
    /// file's own bytes too with `hash_own`.
    pub(crate) fn new(
        w: W,
        key: &crypt::Key,
        sealed: &Path,
        hash_own: bool,
    ) -> io::Result<SealingWriter<W>> {
        let out = Tee::new(Gather::new(w), true);
        let sealer = crypt::sealer(&LEAVE, key, &place_of(sealed)?, out)?;
        Ok(SealingWriter(Tee::new(sealer, hash_own)))
    }

    /// The whole file was written: seals its end, and gives back what was written to with the
    /// sums. Not flushed to the drive yet.
    pub(crate) fn finish(self) -> io::Result<(W, Sums)> {
        let (sealer, own) = self.0.finish();
        let (out, sum) = sealer.finish()?.finish();
        let w = out.finish()?;
        let sum = sum.ok_or_else(no_sum)?;
        Ok((w, Sums { own, sum }))
    }
}

fn no_sum() -> io::Error {
    io::Error::other("no sum was made")
}

/// How much [`Gather`] hands on at once: enough for most photos to be one write. A USB stick wrote
/// about 1% more with 1 MB than with the 64 KB a phone sends at a time, and least with this.
const GATHERED: usize = 4 << 20;

/// Gathers small pieces before they are written, so a drive gets few long writes and not many
/// short ones. The memory grows with what comes, so a small file never takes a whole [`GATHERED`].
/// What could not be written is said by the write that tried, or by [`Gather::finish`], and by
/// every one after it: a file with a gap never looks written. Dropped without `finish`, it
/// writes nothing more, as the copy is given up then.
pub(crate) struct Gather<W: Write> {
    w: W,
    held: Vec<u8>,
    /// Something could not be written whole: nothing after it may be.
    broken: bool,
}

impl<W: Write> Gather<W> {
    fn new(w: W) -> Gather<W> {
        Gather {
            w,
            held: Vec::new(),
            broken: false,
        }
    }

    /// Writes `more`, or with None what is held.
    fn put(&mut self, more: Option<&[u8]>) -> io::Result<()> {
        if self.broken {
            return Err(io::Error::other("an earlier part could not be written"));
        }
        self.broken = true;
        self.w.write_all(more.unwrap_or(&self.held))?;
        self.broken = false;
        if more.is_none() {
            self.held.clear();
        }
        Ok(())
    }

    /// Writes what is still held, and gives back what was written to.
    fn finish(mut self) -> io::Result<W> {
        self.put(None)?;
        Ok(self.w)
    }
}

impl<W: Write> Write for Gather<W> {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        if self.held.len() == GATHERED {
            self.put(None)?;
        }
        // Enough for a write of its own: not copied first.
        if self.held.is_empty()
            && let Some((whole, _)) = b.split_at_checked(GATHERED)
        {
            self.put(Some(whole))?;
            return Ok(GATHERED);
        }
        let n = b.len().min(GATHERED - self.held.len());
        let need = self.held.len() + n;
        if need > self.held.capacity() {
            let room = need.max(self.held.capacity() * 2).min(GATHERED);
            self.held.reserve_exact(room - self.held.len());
        }
        self.held.extend_from_slice(&b[..n]);
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.put(None)?;
        self.w.flush()
    }
}

/// Where a file's own bytes go as they arrive, a piece at a time: into its copy as they are, or
/// sealed on the way. Hashed as they pass, so the copy is not read again for its checksum.
pub(crate) enum Incoming<W: Write> {
    Plain(Tee<Gather<W>>),
    Sealed(Box<SealingWriter<W>>),
}

impl<W: Write> Incoming<W> {
    /// Writes into `w`, a staging file, sealed when `seal` gives the key and the sealed copy's
    /// place. `hash_own` as in [`SealingWriter::new`]; a plain copy's own bytes always are.
    pub(crate) fn new(w: W, seal: Option<Seal<'_>>, hash_own: bool) -> io::Result<Incoming<W>> {
        Ok(match seal {
            Some((key, sealed)) => {
                Incoming::Sealed(Box::new(SealingWriter::new(w, key, sealed, hash_own)?))
            }
            None => Incoming::Plain(Tee::new(Gather::new(w), true)),
        })
    }

    /// The whole file was written, and every check of the transfer passed: ends the copy, and
    /// gives back what was written to with the sums. Not flushed to the drive yet. Without this
    /// a sealed copy does not open.
    pub(crate) fn finish(self) -> io::Result<(W, Sums)> {
        match self {
            Incoming::Plain(tee) => {
                let (out, sum) = tee.finish();
                let w = out.finish()?;
                let sum = sum.ok_or_else(no_sum)?;
                let own = Some(sum.clone());
                Ok((w, Sums { own, sum }))
            }
            Incoming::Sealed(w) => w.finish(),
        }
    }
}

impl<W: Write> Write for Incoming<W> {
    fn write(&mut self, plain: &[u8]) -> io::Result<usize> {
        match self {
            Incoming::Plain(w) => w.write(plain),
            Incoming::Sealed(w) => w.write(plain),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        match self {
            Incoming::Plain(w) => w.flush(),
            Incoming::Sealed(w) => w.flush(),
        }
    }
}

impl<W: Write> Write for SealingWriter<W> {
    fn write(&mut self, plain: &[u8]) -> io::Result<usize> {
        self.0.write(plain)
    }
    /// Hands on what was sealed so far; the last piece waits for [`SealingWriter::finish`].
    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

/// The place in backup `root` that a file sealed at `path` is bound to: its path there,
/// without `.pbenc` and without `history/<run>/` in front, in small letters. A move into
/// history and back keeps it, and so does a folder Windows shows in other capitals.
fn place_in(root: &Path, path: &Path) -> String {
    fold_case(latest_rel(&rel(root, &plain_path(path))))
}

/// The place a file sealed at `path` is bound to, in the backup holding it. Err when no backup
/// with a password holds it.
fn place_of(path: &Path) -> io::Result<String> {
    root_of(path)
        .map(|root| place_in(&root, path))
        .ok_or_else(|| io::Error::other("no backup with a password holds this file"))
}

/// The key that opens a file sealed for `home`, its backup's when unlocked in this session,
/// and the place it was sealed for.
fn key_and_place(home: &Path) -> io::Result<(crypt::Key, String)> {
    let root = root_of(home).ok_or_else(locked_error)?;
    let key = key(&root).ok_or_else(locked_error)?;
    Ok((key, place_in(&root, home)))
}

/// Reads a file of a backup. `path` may name the file or its sealed copy; a sealed copy is
/// opened with its backup's key. The bytes are wiped from memory when dropped: they may be a
/// sealed file's messages or contacts.
pub fn read_file(path: &Path) -> io::Result<Zeroizing<Vec<u8>>> {
    read_file_from(path, &|at| fs::File::open(at))
}

/// [`read_file`], the file opened through `inside`: never through a link or junction.
pub fn read_file_inside(inside: &disk::Inside, path: &Path) -> io::Result<Zeroizing<Vec<u8>>> {
    read_file_from(path, &|at| inside.open(at))
}

/// [`read_file`], the file kept at a path opened with `open`.
fn read_file_from(
    path: &Path,
    open: &dyn Fn(&Path) -> io::Result<fs::File>,
) -> io::Result<Zeroizing<Vec<u8>>> {
    let at = stored(path).ok_or(io::ErrorKind::NotFound)?;
    let mut out = Zeroizing::new(Vec::new());
    if !is_sealed(&at) {
        open(&at)?.read_to_end(&mut out)?;
        return Ok(out);
    }
    let (k, place) = key_and_place(&at)?;
    crypt::open(
        &LEAVE,
        &k,
        &place,
        &mut BufReader::new(open(&at)?),
        &mut *out,
    )?;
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
    locate(path).ok_or(io::ErrorKind::NotFound)?.hash()
}

/// SHA-256 of the file sealed at `path` for `home`, opened with its backup's key.
fn sealed_sha256(path: &Path, home: &Path) -> io::Result<[u8; 32]> {
    let (k, place) = key_and_place(home)?;
    let mut h = Hasher(sha2::Digest::new());
    crypt::open(
        &LEAVE,
        &k,
        &place,
        &mut BufReader::new(fs::File::open(path)?),
        &mut h,
    )?;
    Ok(sha2::Digest::finalize(h.0).into())
}

/// A reader or writer that hashes the bytes going through it, when asked to.
pub(crate) struct Tee<T> {
    inner: T,
    hash: Option<sha2::Sha256>,
}

impl<T> Tee<T> {
    pub(crate) fn new(inner: T, hash: bool) -> Self {
        Tee {
            inner,
            hash: hash.then(sha2::Digest::new),
        }
    }
    fn sum(self) -> Option<String> {
        self.hash.map(hex_sum)
    }
    /// What it wrote to, and the SHA-256 of what went through it when it hashes.
    pub(crate) fn finish(self) -> (T, Option<String>) {
        (self.inner, self.hash.map(hex_sum))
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
    let src = locate(src).ok_or(io::ErrorKind::NotFound)?;
    copy_with(&src, dst, seal, false, false).map(|c| c.at)
}

/// [`copy_plain`] that also hashes what it reads and writes, in the same pass.
pub(crate) fn copy_hashed(src: &Path, dst: &Path, seal: Option<&crypt::Key>) -> io::Result<Copied> {
    let src = locate(src).ok_or(io::ErrorKind::NotFound)?;
    copy_with(&src, dst, seal, true, true)
}

/// [`copy_plain`] that also hashes what it reads, in the same pass, and returns that SHA-256:
/// the bytes as stored, which `checksums.sha256` lists.
pub(crate) fn copy_read_hashed(src: &Path, dst: &Path) -> io::Result<String> {
    let src = locate(src).ok_or(io::ErrorKind::NotFound)?;
    copy_with(&src, dst, None, true, false).map(|c| c.source_sum)
}

/// [`copy_plain`] of the stored file `src`, hashing what it reads with `hash_source` and what it
/// writes with `hash_copy`. A sealed copy is sealed for its own place, so a sealed file is only
/// copied as it is when it goes to the same place with the same key.
fn copy_with(
    src: &StoredFile,
    dst: &Path,
    seal: Option<&crypt::Key>,
    hash_source: bool,
    hash_copy: bool,
) -> io::Result<Copied> {
    let at = src.path();
    let target = match seal {
        Some(_) => crypt::sealed_path(dst),
        None => dst.to_path_buf(),
    };
    let source = fs::File::open(at)?;
    let when = source.metadata()?.modified().ok();
    let mut staged = Staged::new(&target)?;
    let mut r = Tee::new(BufReader::with_capacity(1 << 18, source), hash_source);
    let mut w = Tee::new(BufWriter::with_capacity(1 << 18, staged.file()?), hash_copy);
    match (src.sealed_home(), seal) {
        (None, None) => io::copy(&mut r, &mut w).map(|_| ()),
        (Some((_, home)), None) => {
            let (from, place) = key_and_place(home)?;
            crypt::open(&LEAVE, &from, &place, &mut r, &mut w).map(|_| ())
        }
        (None, Some(k)) => crypt::seal(&LEAVE, k, &place_of(&target)?, &mut r, &mut w).map(|_| ()),
        (Some((_, home)), Some(k)) => {
            let (from, place) = key_and_place(home)?;
            let to = place_of(&target)?;
            if from.bytes() == k.bytes() && place == to {
                // Same key and place: the sealed bytes already are what the copy needs.
                io::copy(&mut r, &mut w).map(|_| ())
            } else {
                // Opened and sealed again a chunk at a time.
                let mut opener = crypt::opener(&LEAVE, &from, &place, &mut r)?;
                crypt::seal(&LEAVE, k, &to, &mut opener, &mut w).map(|_| ())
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

/// Moves the file at `at`, sealed for `home`, to `to`, a sealed name in the same backup, sealed
/// again for that place: renamed as it is, it would no longer open there. Written whole beside
/// `to`; the file where it was is removed once the new one is in place. Err `AlreadyExists`,
/// with nothing changed, when a file is at `to`.
fn move_sealed(at: &Path, home: &Path, to: &Path) -> io::Result<()> {
    if to.exists() {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    let (key, place) = key_and_place(home)?;
    let source = fs::File::open(at)?;
    let when = source.metadata()?.modified().ok();
    let mut staged = Staged::new(to)?;
    {
        let mut r = BufReader::with_capacity(1 << 18, source);
        let mut w = BufWriter::with_capacity(1 << 18, staged.file()?);
        let mut opener = crypt::opener(&LEAVE, &key, &place, &mut r)?;
        crypt::seal(&LEAVE, &key, &place_of(to)?, &mut opener, &mut w)?;
        w.into_inner().map_err(|e| e.into_error())?;
    }
    if let Some(t) = when {
        staged.file()?.set_modified(t)?;
    }
    staged.commit()?;
    fs::remove_file(at)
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
    StoredFile::at(path).plain_len(stored_len)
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
            write_whole(
                &sealed,
                &crypt::seal_bytes(&LEAVE, &k, &place_of(&sealed)?, bytes),
            )?;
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

/// A file as another program can open it.
#[derive(Debug)]
pub struct Opened {
    /// Where it is.
    pub path: PathBuf,
    /// The folder made for a plain copy of a sealed file, to delete when it is no longer open.
    /// None for a plain file, opened where it is.
    pub folder: Option<PathBuf>,
}

/// The file at `path` (named plain or sealed) as another program can open it: a plain file as
/// it is, a sealed one copied out plain to a temporary folder emptied when the app closes. The
/// copy is made only when `room` accepts its size in bytes.
pub fn open_copy(path: &Path, room: impl FnOnce(u64) -> io::Result<()>) -> io::Result<Opened> {
    open_copy_in(&open_dir(), path, room)
}

/// [`open_copy`] with the copy's folder made in `base`.
fn open_copy_in(
    base: &Path,
    path: &Path,
    room: impl FnOnce(u64) -> io::Result<()>,
) -> io::Result<Opened> {
    Copies::new().open_in(base, path, room)
}

/// What a locked file was when a copy was made of it.
#[derive(Debug, PartialEq)]
struct Mark {
    /// Its first bytes: the magic and its random id, new each time a file is sealed.
    head: [u8; crypt::HEAD as usize],
    len: u64,
    /// How often its backup had been locked again.
    locked: u64,
}

impl Mark {
    /// Of the file at `at`, sealed for `home`.
    fn of(at: &Path, home: &Path) -> io::Result<Mark> {
        let locked = times_locked(&root_of(home).ok_or_else(locked_error)?);
        let mut file = fs::File::open(at)?;
        let len = file.metadata()?.len();
        let mut head = [0; crypt::HEAD as usize];
        file.read_exact(&mut head)?;
        Ok(Mark { head, len, locked })
    }
}

/// A finished plain copy: of what, where, and the SHA-256 of its own bytes.
struct Kept {
    mark: Mark,
    copy: PathBuf,
    sum: String,
}

/// The plain copies one part of the app made of locked files, so that opening a file again does
/// not write it again. By where the locked file is; in memory only. Each part of the app has its
/// own, as it removes its copies when it is done with them.
#[derive(Default)]
pub struct Copies(Mutex<BTreeMap<PathBuf, Kept>>);

impl Copies {
    pub const fn new() -> Copies {
        Copies(Mutex::new(BTreeMap::new()))
    }

    /// [`open_copy`], handing out the copy made before while it still stands for the file. Reads
    /// that copy and the file whole to know, so not on the window's thread.
    pub fn open(
        &self,
        path: &Path,
        room: impl FnOnce(u64) -> io::Result<()>,
    ) -> io::Result<Opened> {
        self.open_in(&open_dir(), path, room)
    }

    fn open_in(
        &self,
        base: &Path,
        path: &Path,
        room: impl FnOnce(u64) -> io::Result<()>,
    ) -> io::Result<Opened> {
        let file = locate(path).ok_or(io::ErrorKind::NotFound)?;
        let Some((at, home)) = file.sealed_home() else {
            return Ok(Opened {
                path: file.path().to_path_buf(),
                folder: None,
            });
        };
        // None for a file too damaged to have a head: making the copy says what is wrong.
        let mark = Mark::of(at, home).ok();
        if let Some(copy) = mark.as_ref().and_then(|m| self.standing(&file, at, m)) {
            return Ok(Opened {
                folder: copy.parent().map(Path::to_path_buf),
                path: copy,
            });
        }
        room(fs::metadata(at)?.len())?;
        let dir = open_slot_in(base)?;
        let name = plain_path(at);
        let to = dir.join(name.file_name().unwrap_or_default());
        let copy = copy_with(&file, &to, None, false, true)
            // Only while empty: the copy's own drop has removed what came of it. The copy's
            // error is the one told.
            .inspect_err(|_| {
                let _ = fs::remove_dir(&dir);
            })?;
        if let Some(mark) = mark {
            let kept = Kept {
                mark,
                copy: copy.at.clone(),
                sum: copy.sum,
            };
            self.kept().insert(at.to_path_buf(), kept);
        }
        Ok(Opened {
            path: copy.at,
            folder: Some(dir),
        })
    }

    /// The copy made of `file`, kept at `at`, when the file is still as `mark` says, the copy is
    /// there, can be read and holds what was written to it, and the file, read whole again, holds
    /// the same. So a file damaged since is told as it is when a copy is made, and only the
    /// writing is spared.
    fn standing(&self, file: &StoredFile, at: &Path, mark: &Mark) -> Option<PathBuf> {
        let (copy, sum) = {
            let kept = self.kept();
            let k = kept.get(at).filter(|k| k.mark == *mark)?;
            (k.copy.clone(), k.sum.clone())
        };
        // Not held while the two are read, which takes a while for a long video.
        if hex(&sha256_bytes(&copy).ok()?) != sum {
            return None;
        }
        // Err when the backup is locked.
        let mut own = Tee::new(io::sink(), true);
        io::copy(&mut file.open().ok()?, &mut own).ok()?;
        (own.sum()? == sum).then_some(copy)
    }

    fn kept(&self) -> std::sync::MutexGuard<'_, BTreeMap<PathBuf, Kept>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A new empty folder for one file copied out to be opened in another program, emptied when the
/// app closes. A folder per file keeps two files of the same name apart.
pub fn open_slot() -> io::Result<PathBuf> {
    open_slot_in(&open_dir())
}

/// A new empty folder in `base`, which is made if it is not there. Off Windows `base` sits in a
/// folder other users share, so both are this user's alone, and a `base` someone else made, or
/// a link, is refused.
fn open_slot_in(base: &Path) -> io::Result<PathBuf> {
    let dir = base.join(hex(&crypt::random::<4>()));
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
        let mut private = fs::DirBuilder::new();
        private.mode(0o700);
        match private.create(base) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            other => other?,
        }
        // A new folder of a random name: made here, so it is this user's.
        private.create(&dir)?;
        let (made, there) = (fs::metadata(&dir)?, fs::symlink_metadata(base)?);
        if !there.is_dir() || there.uid() != made.uid() {
            let _ = fs::remove_dir(&dir);
            return Err(io::Error::other(
                "the folder for opened files is not this user's",
            ));
        }
        if there.mode() & 0o077 != 0 {
            fs::set_permissions(base, fs::Permissions::from_mode(0o700))?;
        }
    }
    #[cfg(not(unix))]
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

/// Deletes one folder made by `open_slot`, with the copy in it, trying again for about 2 seconds
/// while a program still holds the copy. True when it is still there: closing the app, or its
/// next start, removes it. Any other folder is left alone. Takes a while, so not on the window's
/// thread.
pub fn remove_open_copy(dir: &Path) -> bool {
    if dir.parent() != Some(open_dir().as_path()) {
        return dir.exists();
    }
    remove_retrying(dir, REMOVE_TRIES, REMOVE_WAIT, |dir| {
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
    use crate::password::{forget, set_password, unlock};
    use std::time::UNIX_EPOCH;

    /// `plain` written to a sealing writer for `at` in pieces of `piece` bytes, not finished.
    fn sealing(key: &Key, at: &Path, plain: &[u8], piece: usize) -> SealingWriter<Vec<u8>> {
        let mut w = SealingWriter::new(Vec::new(), key, at, true).unwrap();
        for part in plain.chunks(piece) {
            w.write_all(part).unwrap();
        }
        w
    }

    /// The sizes round a sealed chunk of 1 MiB, each with bytes that differ along the file.
    fn sizes() -> impl Iterator<Item = Vec<u8>> {
        let chunk = 1 << 20;
        [0, 1, chunk - 1, chunk, chunk + 1, 2 * chunk, 3 * chunk + 7]
            .into_iter()
            .map(|n| (0..n).map(|i| (i % 251) as u8 ^ (i >> 16) as u8).collect())
    }

    #[test]
    fn bytes_sealed_as_they_arrive_open_as_they_were_and_both_sums_are_right() {
        let root = Protected::new(Scope::All);
        let at = root.path().join("files/a.jpg.pbenc");
        let key = key(root.path()).unwrap();
        fs::create_dir_all(at.parent().unwrap()).unwrap();
        for plain in sizes() {
            for piece in [977, 65_536, (1 << 20) + 3] {
                let what = format!("{} bytes in pieces of {piece}", plain.len());
                let (sealed, sums) = sealing(&key, &at, &plain, piece).finish().unwrap();

                assert_eq!(sums.own.unwrap(), hex(&sum_of(&plain)), "{what}");
                assert_eq!(sums.sum, hex(&sum_of(&sealed)), "{what}");
                assert_eq!(sealed.len() as u64, crypt::sealed_len(plain.len() as u64));
                // Read as every sealed file is, also by the versions before.
                fs::write(&at, &sealed).unwrap();
                assert!(*read_file(&at).unwrap() == plain, "{what}");
                // Kept anywhere else, it does not open.
                let other = root.path().join("files/b.jpg.pbenc");
                assert!(open_bytes(&key, &other, &sealed).is_err(), "{what}");
            }
        }
        // Each file has an id of its own, so the same bytes never give the same file.
        let again = || sealing(&key, &at, b"same", 4).finish().unwrap().0;
        assert_ne!(again(), again());
    }

    #[test]
    fn a_file_whose_end_was_never_said_does_not_open() {
        let root = Protected::new(Scope::All);
        let at = root.path().join("files/a.jpg.pbenc");
        let key = key(root.path()).unwrap();
        for plain in sizes() {
            let got = Arc::new(Mutex::new(Vec::new()));
            let out = Shared(Arc::clone(&got));
            let mut w = SealingWriter::new(out, &key, &at, false).unwrap();
            w.write_all(&plain).unwrap();
            w.flush().unwrap();
            drop(w);
            let got = got.lock().unwrap();
            assert!(!got.is_empty());
            let said = open_bytes(&key, &at, &got);
            assert!(said.is_err(), "{} bytes", plain.len());
        }
    }

    /// Bytes written where a test still sees them once the writer is gone.
    struct Shared(Arc<Mutex<Vec<u8>>>);

    impl Write for Shared {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().write(b)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// Counts the writes a file gets, and the bytes of each.
    #[derive(Default)]
    struct Counted(Vec<usize>);

    impl Write for Counted {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            self.0.push(b.len());
            Ok(b.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn bytes_that_arrive_in_small_pieces_reach_the_file_in_few_long_writes() {
        let root = Protected::new(Scope::All);
        let at = root.path().join("files/a.jpg.pbenc");
        let key = key(root.path()).unwrap();
        for (len, whole) in [(2 * GATHERED + 7, 2), (3_000_000, 0), (20_000, 0)] {
            let plain = vec![7; len];
            for seal in [None, Some((&key, &*at))] {
                let mut w = Incoming::new(Counted::default(), seal, false).unwrap();
                for piece in plain.chunks(60_000) {
                    w.write_all(piece).unwrap();
                }
                let (writes, _) = w.finish().unwrap();

                let stored = match seal {
                    Some(_) => crypt::sealed_len(len as u64) as usize,
                    None => len,
                };
                let mut wanted = vec![GATHERED; whole];
                wanted.push(stored - whole * GATHERED);
                assert_eq!(writes.0, wanted, "sealed: {}", seal.is_some());
            }
        }
    }

    /// Takes `room` bytes, then says once that the drive is full; after that it takes all.
    struct FullOnce {
        room: usize,
        got: Shared,
        said: bool,
    }

    impl Write for FullOnce {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            if !self.said && self.room == 0 {
                self.said = true;
                return Err(io::ErrorKind::StorageFull.into());
            }
            let n = if self.said {
                b.len()
            } else {
                b.len().min(self.room)
            };
            self.room -= n.min(self.room);
            self.got.write(&b[..n])
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// A small file takes little memory, and a big one no more than what is written at once.
    #[test]
    fn what_is_gathered_takes_no_more_memory_than_the_file_needs() {
        for (len, most) in [(100, 100), (20_000, 20_000), (9_000_000, GATHERED)] {
            let mut w = Gather::new(io::sink());
            for piece in vec![7; len].chunks(60_000) {
                w.write_all(piece).unwrap();
                assert!(w.held.capacity() <= most, "{len}: {}", w.held.capacity());
            }
        }
    }

    /// As the test below, for a plain copy, and for small files, whose bytes are first written
    /// when the end is said. A write that failed counts for the whole copy, even when the drive
    /// takes everything after it.
    #[test]
    fn a_copy_whose_gathered_bytes_could_not_be_written_never_ends_well() {
        let root = Protected::new(Scope::All);
        let at = root.path().join("files/a.jpg.pbenc");
        let key = key(root.path()).unwrap();
        for len in [100, 20_000, GATHERED, 2 * GATHERED + 100] {
            let plain = vec![7; len];
            for seal in [None, Some((&key, &*at))] {
                for room in [0, 10, 99, len - 1] {
                    let got = Arc::new(Mutex::new(Vec::new()));
                    let out = FullOnce {
                        room,
                        got: Shared(Arc::clone(&got)),
                        said: false,
                    };
                    let mut w = Incoming::new(out, seal, false).unwrap();
                    let failed = plain
                        .chunks(60_000)
                        .filter(|part| w.write_all(part).is_err())
                        .count();
                    let what = format!("{len} bytes, {room} of room, sealed: {}", seal.is_some());
                    assert_eq!(failed > 0, len > GATHERED && room < GATHERED, "{what}");
                    let flushed = w.flush();
                    assert!(seal.is_some() || flushed.is_err(), "{what}");
                    assert!(w.finish().is_err(), "{what}");
                    // Nothing is written after the failure, so what is there shows it is short.
                    assert!(got.lock().unwrap().len() <= room, "{what}");
                }
            }
        }
    }

    #[test]
    fn a_failed_write_is_said_and_never_gives_a_file_with_other_bytes() {
        let root = Protected::new(Scope::All);
        let at = root.path().join("files/a.jpg.pbenc");
        let key = key(root.path()).unwrap();
        let plain = vec![7; (2 << 20) + 100];
        let whole = crypt::sealed_len(plain.len() as u64) as usize;
        for room in [0, 10, 36, 5000, (1 << 20) + 40, (1 << 20) + 60, whole - 1] {
            let got = Arc::new(Mutex::new(Vec::new()));
            let out = FullOnce {
                room,
                got: Shared(Arc::clone(&got)),
                said: false,
            };
            let mut w = SealingWriter::new(out, &key, &at, false).unwrap();
            // Every write is tried, also after one failed, and then the end is said.
            let failed = plain
                .chunks(65_536)
                .filter(|part| w.write_all(part).is_err())
                .count();
            let ended = w.finish();
            assert!(failed > 0 || ended.is_err(), "{room} bytes of room");
            assert!(ended.is_err(), "{room} bytes of room");
            // Nothing is written after a failure, so no such file opens.
            let got = got.lock().unwrap();
            assert!(open_bytes(&key, &at, &got).is_err(), "{room}");
        }
    }

    /// Only a copy that takes its place as it is gets flushed: a missing one then fails. One
    /// to be sealed is left to its seal, so a missing one is not even looked at.
    #[test]
    fn only_copies_that_take_their_place_as_they_are_are_flushed() {
        let waiting = |at, place, sealed| Waiting {
            at,
            place,
            sealed,
            open: None,
        };
        let dir = tempfile::tempdir().unwrap();
        let (here, gone) = (dir.path().join("here"), dir.path().join("gone"));
        fs::write(&here, "x").unwrap();
        let place = |name: &str| dir.path().join(name);
        let (a, b, c) = (place("a.jpg"), place("b.jpg.pbenc"), place("c.jpg"));

        let done = flush_as_they_are(
            vec![
                waiting(&here, &a, false),
                waiting(&gone, &b, false),
                waiting(&gone, &c, false),
                // Sealed as it came: it takes its place as it is, so it must be flushed.
                waiting(&here, &b, true),
                waiting(&gone, &b, true),
            ],
            4,
        );

        let ok: Vec<bool> = done.iter().map(Result::is_ok).collect();
        assert_eq!(ok, [true, true, false, true, false]);
    }

    #[cfg(unix)]
    #[test]
    fn opened_copies_go_in_folders_only_this_user_can_open() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().join("open");
        let slot = open_slot_in(&base).unwrap();
        assert_eq!((mode(&base), mode(&slot)), (0o700, 0o700));
        // A folder left open to others is closed again.
        fs::set_permissions(&base, fs::Permissions::from_mode(0o777)).unwrap();
        let again = open_slot_in(&base).unwrap();
        assert_eq!((mode(&base), mode(&again)), (0o700, 0o700));
        // A link in its place is refused.
        let link = tmp.path().join("link");
        std::os::unix::fs::symlink(&base, &link).unwrap();
        assert!(open_slot_in(&link).is_err());
    }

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
        // Another backup with a password, which has another key.
        let out = Protected::new(Scope::Data);

        let plain = copy_plain(&at, &out.path().join("sms.txt"), None).unwrap();
        let other = key(out.path()).unwrap();
        let resealed = copy_plain(&at, &out.path().join("again.txt"), Some(&other)).unwrap();

        assert_eq!(fs::read(&plain).unwrap(), b"hello");
        assert_eq!(resealed, out.path().join("again.txt.pbenc"));
        let back = open_bytes(&other, &resealed, &fs::read(&resealed).unwrap()).unwrap();
        assert_eq!(back.as_slice(), b"hello");
        assert_eq!(*read_file(&resealed).unwrap(), *b"hello");
        for copy in [&plain, &resealed] {
            assert_eq!(fs::metadata(copy).unwrap().modified().unwrap(), when);
        }
    }

    #[test]
    fn a_copy_under_the_same_key_to_the_same_place_keeps_the_sealed_bytes() {
        let root = Protected::new(Scope::Data);
        let sms = root.path().join("data/sms.txt");
        fs::create_dir_all(sms.parent().unwrap()).unwrap();
        let at = write_file(root.path(), &sms, b"hello").unwrap();
        let before = fs::read(&at).unwrap();
        let k = key(root.path()).unwrap();

        let copy = copy_plain(&at, &sms, Some(&k)).unwrap();
        assert_eq!(fs::read(copy).unwrap(), before);

        // At another place it is sealed again for that place, so it opens there.
        let elsewhere = copy_plain(&at, &root.path().join("data/copy.txt"), Some(&k)).unwrap();
        assert_ne!(fs::read(&elsewhere).unwrap(), before);
        assert_eq!(*read_file(&elsewhere).unwrap(), *b"hello");
    }

    #[test]
    fn a_large_sealed_file_is_resealed_under_another_key() {
        let root = Protected::new(Scope::All);
        let video = root.path().join("files/v.mp4");
        fs::create_dir_all(video.parent().unwrap()).unwrap();
        let plain: Vec<u8> = (0..(3 << 20) + 11).map(|i| (i % 253) as u8).collect();
        let at = write_file(root.path(), &video, &plain).unwrap();
        let out = Protected::new(Scope::All);
        let other = key(out.path()).unwrap();
        fs::create_dir_all(out.path().join("files")).unwrap();

        let copied = copy_hashed(&at, &out.path().join("files/v.mp4"), Some(&other)).unwrap();

        let sealed = fs::read(&copied.at).unwrap();
        assert_eq!(*open_bytes(&other, &copied.at, &sealed).unwrap(), plain);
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
    fn one_opened_copy_is_removed_and_no_other_folder() {
        let dir = open_slot().unwrap();
        fs::write(dir.join("photo.jpg"), "photo").unwrap();
        let other = tempfile::tempdir().unwrap();

        assert!(!remove_open_copy(&dir));
        assert!(!dir.exists());
        assert!(remove_open_copy(other.path()));
        assert!(other.path().exists());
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

    /// Backup `root` with `plain` written at `rel` (sealed, as scope "all" protects it), and
    /// the same bytes in a plain file outside it.
    fn sealed_and_plain(root: &Protected, rel: &str, plain: &[u8]) -> (PathBuf, tempfile::TempDir) {
        let at = root.path().join(rel);
        fs::create_dir_all(at.parent().unwrap()).unwrap();
        let sealed = write_file(root.path(), &at, plain).unwrap();
        let out = tempfile::tempdir().unwrap();
        fs::write(out.path().join("plain"), plain).unwrap();
        (sealed, out)
    }

    #[test]
    fn a_stored_file_is_known_by_its_name_and_read_as_its_own_bytes() {
        let root = Protected::new(Scope::All);
        let plain: Vec<u8> = (0..(1 << 20) + 5).map(|i| (i % 251) as u8).collect();
        let (sealed, out) = sealed_and_plain(&root, "files/a.jpg", &plain);
        let file = locate(&root.path().join("files/a.jpg")).unwrap();

        assert_eq!(file, StoredFile::Sealed(sealed.clone()));
        let mut read = Vec::new();
        file.open().unwrap().read_to_end(&mut read).unwrap();
        assert_eq!(read, plain);
        assert_eq!(file.hash().unwrap(), sum_of(&plain));
        let len = fs::metadata(&sealed).unwrap().len();
        assert_eq!(file.plain_len(len), Some(plain.len() as u64));
        assert_eq!(
            StoredFile::at(&out.path().join("plain")),
            StoredFile::Plain(out.path().join("plain"))
        );
        assert!(locate(&root.path().join("files/none.jpg")).is_none());
    }

    #[test]
    fn a_file_moved_aside_or_renamed_keeps_its_form() {
        let sealed = StoredFile::at(Path::new("b/a.jpg.pbenc"));
        let aside = sealed.moved_to(PathBuf::from("b/.reserved"));

        assert_eq!(
            aside,
            StoredFile::SealedAside {
                at: PathBuf::from("b/.reserved"),
                home: PathBuf::from("b/a.jpg.pbenc")
            }
        );
        assert_eq!(aside.path(), Path::new("b/.reserved"));
        assert_eq!(
            sealed.named(Path::new("b/a (kept).jpg")),
            Path::new("b/a (kept).jpg.pbenc")
        );
        let plain = StoredFile::at(Path::new("b/a.jpg"));
        assert_eq!(plain.named(Path::new("b/c.jpg")), Path::new("b/c.jpg"));
    }

    #[test]
    fn contents_are_compared_by_their_own_bytes_in_either_form() {
        let root = Protected::new(Scope::All);
        let plain: Vec<u8> = (0..(1 << 19) + 9).map(|i| (i % 249) as u8).collect();
        let (sealed, out) = sealed_and_plain(&root, "files/a.jpg", &plain);
        let other = write_file(root.path(), &root.path().join("files/b.jpg"), &plain).unwrap();
        let mut last = plain.clone();
        *last.last_mut().unwrap() ^= 1;
        fs::write(out.path().join("last"), &last).unwrap();
        fs::write(out.path().join("short"), &plain[..plain.len() - 1]).unwrap();
        let (sealed, other) = (StoredFile::Sealed(sealed), StoredFile::Sealed(other));
        let at = |n: &str| StoredFile::Plain(out.path().join(n));

        assert!(same_contents(&sealed, &at("plain")));
        assert!(same_contents(&at("plain"), &sealed));
        assert!(
            same_contents(&sealed, &other),
            "sealed twice, the same file"
        );
        assert!(!same_contents(&sealed, &at("last")));
        assert!(!same_contents(&sealed, &at("short")));
        assert!(!same_contents(&at("plain"), &at("last")));
        // Set aside in its folder under a name without `.pbenc`, it is still read as sealed.
        let aside = root.path().join("files/.aside");
        fs::copy(sealed.path(), &aside).unwrap();
        assert!(same_contents(&sealed.moved_to(aside), &at("plain")));
        forget(root.path());
        assert!(
            !same_contents(&sealed, &at("plain")),
            "a locked file reads as no match"
        );
    }

    #[test]
    fn a_part_of_a_file_is_the_same_plain_or_sealed() {
        let root = Protected::new(Scope::All);
        let plain: Vec<u8> = (0..(1 << 19) + 77).map(|i| (i % 241) as u8).collect();
        let (sealed, out) = sealed_and_plain(&root, "files/a.heic", &plain);
        let end = plain.len() as u64;

        for (at, len) in [(0, 16), (300_000, 70_000), (end - 10, 100), (end + 5, 10)] {
            let want = plain.get(at as usize..).unwrap_or_default();
            let want = &want[..want.len().min(len as usize)];
            let sealed_in = disk::Inside::new(root.path());
            assert_eq!(
                read_part(&sealed_in, &sealed, at, len).unwrap(),
                want,
                "sealed {at}"
            );
            let plain_at = out.path().join("plain");
            let plain_in = disk::Inside::new(out.path());
            assert_eq!(
                read_part(&plain_in, &plain_at, at, len).unwrap(),
                want,
                "plain {at}"
            );
        }
        let none_in = disk::Inside::new(out.path());
        assert!(read_part(&none_in, &out.path().join("none"), 0, 4).is_none());
    }

    #[test]
    fn listed_sums_are_of_the_own_bytes_only_for_plain_files() {
        let root = Protected::new(Scope::All);
        let (sealed, out) = sealed_and_plain(&root, "files/a.jpg", b"photo");
        let plain = out.path().join("plain");
        let own = hex(&sum_of(b"photo"));

        assert_eq!(own_listed_sum(&plain, Some("abc")), Some("abc"));
        assert_eq!(own_listed_sum(&sealed, Some("abc")), None);
        assert_eq!(own_sum(&plain, Some("abc")).as_deref(), Some("abc"));
        assert_eq!(own_sum(&plain, None), None);
        assert_eq!(listed_sum_read(&plain, &own), own);
        let stored = hex(&sum_of(&fs::read(&sealed).unwrap()));
        assert_eq!(listed_sum_read(&sealed, &own), stored);
        assert_eq!(own_sum(&sealed, Some(&stored)), Some(own.clone()));
        assert_eq!(own_sum(&sealed, Some(&stored.to_uppercase())), Some(own));
        assert_eq!(own_sum(&sealed, Some("abc")), None);
        assert_eq!(own_sum(&sealed, None), None);
    }

    /// Reads the file at `path` through [`StoredFile::open_listed`] and gives its listed sum.
    fn listed_sum_read(path: &Path, own: &str) -> String {
        let (mut r, sum) = StoredFile::at(path).open_listed().unwrap();
        io::copy(&mut r, &mut io::sink()).unwrap();
        sum.of(own)
    }

    #[test]
    fn a_sealed_file_read_once_gives_the_sum_of_its_sealed_bytes() {
        let root = Protected::new(Scope::All);
        let plain: Vec<u8> = (0..(3 << 20) + 7).map(|i| (i % 251) as u8).collect();
        let (sealed, _out) = sealed_and_plain(&root, "files/b.mp4", &plain);
        let (mut r, sum) = StoredFile::at(&sealed).open_listed().unwrap();
        let mut read = Vec::new();
        r.read_to_end(&mut read).unwrap();
        assert_eq!(read, plain);
        assert_eq!(sum.of("ignored"), hex(&sum_of(&fs::read(&sealed).unwrap())));
    }

    #[test]
    fn the_first_sealed_file_says_whether_a_password_is_needed() {
        let root = Protected::new(Scope::Data);
        let sms = root.path().join("data/sms.txt");
        fs::create_dir_all(sms.parent().unwrap()).unwrap();
        let sealed = write_file(root.path(), &sms, b"hello").unwrap();
        let plain = root.path().join("files/a.jpg");
        let paths = [plain.as_path(), sealed.as_path()];

        assert_eq!(first_locked(paths), None, "unlocked");
        forget(root.path());
        assert_eq!(first_locked(paths), Some(root.path().to_path_buf()));
        assert_eq!(first_locked([plain.as_path()]), None, "nothing sealed");
    }

    #[test]
    fn a_file_kept_in_both_forms_is_listed_once() {
        let files = ["a.jpg", "a.jpg.pbenc", "b.jpg", "c.jpg.pbenc"].map(PathBuf::from);

        assert_eq!(
            one_form_each(files.to_vec(), true),
            ["a.jpg.pbenc", "b.jpg", "c.jpg.pbenc"].map(PathBuf::from)
        );
        assert_eq!(
            one_form_each(files.to_vec(), false),
            ["a.jpg", "b.jpg", "c.jpg.pbenc"].map(PathBuf::from)
        );
    }

    #[test]
    fn bytes_kept_sealed_hold_the_bytes_inside_them() {
        let root = Protected::new(Scope::Data);
        let k = key(root.path()).unwrap();
        let (at, calls) = (
            root.path().join("data/sms.txt.pbenc"),
            root.path().join("data/calls.txt"),
        );
        let sealed = stored_bytes(Some(&k), &at, b"messages").unwrap();

        assert_ne!(sealed, b"messages");
        assert!(holds(Some(&k), &at, &sealed, b"messages"));
        assert!(!holds(Some(&k), &at, &sealed, b"message"));
        assert!(!holds(Some(&Key::random()), &at, &sealed, b"messages"));
        // Kept at another place, the same bytes do not open.
        assert!(!holds(Some(&k), &calls, &sealed, b"messages"));
        assert_eq!(stored_bytes(None, &calls, b"calls").unwrap(), b"calls");
        assert!(holds(None, &calls, b"calls", b"calls"));
        assert!(!holds(None, &at, &sealed, b"messages"));
    }

    #[test]
    fn only_a_sealed_file_is_copied_out_to_be_opened() {
        let root = Protected::new(Scope::All);
        let (sealed, out) = sealed_and_plain(&root, "files/a.jpg", b"photo");
        let plain = out.path().join("plain");

        let opened = open_copy(&plain, |_| panic!("no copy, no room needed")).unwrap();
        assert_eq!((opened.path, opened.folder), (plain, None));
        let full = open_copy(&sealed, |_| Err(io::ErrorKind::StorageFull.into()));
        assert_eq!(
            full.map_err(|e| e.kind()).unwrap_err(),
            io::ErrorKind::StorageFull
        );
        let opened = open_copy(&root.path().join("files/a.jpg"), |_| Ok(())).unwrap();
        assert_eq!(fs::read(&opened.path).unwrap(), b"photo");
        assert_eq!(opened.folder.as_deref(), opened.path.parent());
        fs::remove_dir_all(opened.folder.unwrap()).unwrap();
    }

    #[test]
    fn a_copy_that_fails_leaves_no_folder_behind() {
        let root = Protected::new(Scope::All);
        let (sealed, _out) = sealed_and_plain(&root, "files/a.jpg", b"photo");
        let mut bytes = fs::read(&sealed).unwrap();
        *bytes.last_mut().unwrap() ^= 1;
        fs::write(&sealed, bytes).unwrap();
        let base = tempfile::tempdir().unwrap();

        let failed = open_copy_in(base.path(), &sealed, |_| Ok(()));

        assert_eq!(failed.unwrap_err().kind(), io::ErrorKind::InvalidData);
        assert_eq!(fs::read_dir(base.path()).unwrap().count(), 0);
    }

    /// A locked `files/a.mp4` holding `first`, opened once through `copies`.
    fn opened_once(copies: &Copies) -> (Protected, PathBuf, Opened) {
        let root = Protected::new(Scope::All);
        let (sealed, _out) = sealed_and_plain(&root, "files/a.mp4", b"first");
        let opened = copies.open(&sealed, |_| Ok(())).unwrap();
        (root, sealed, opened)
    }

    /// Opens `sealed` again, expects a new copy that holds `bytes`, and removes both copies.
    fn gives_a_new_copy(copies: &Copies, sealed: &Path, before: &Opened, bytes: &[u8]) {
        let again = copies.open(sealed, |_| Ok(())).unwrap();
        assert_ne!(again.path, before.path);
        assert_eq!(fs::read(&again.path).unwrap(), bytes);
        remove(before);
        remove(&again);
    }

    fn remove(opened: &Opened) {
        let _ = fs::remove_dir_all(opened.folder.as_ref().unwrap());
    }

    #[test]
    fn a_file_opened_again_is_handed_the_copy_made_before() {
        let copies = Copies::new();
        let (_root, sealed, first) = opened_once(&copies);

        let again = copies.open(&sealed, |_| panic!("no copy, no room needed"));

        let again = again.unwrap();
        assert_eq!((&again.path, &again.folder), (&first.path, &first.folder));
        remove(&first);
    }

    #[test]
    fn a_copy_is_not_handed_to_another_keeper_of_copies() {
        let (_root, sealed, first) = opened_once(&Copies::new());

        gives_a_new_copy(&Copies::new(), &sealed, &first, b"first");
    }

    #[test]
    fn a_copy_another_program_changed_is_left_and_a_new_one_made() {
        let copies = Copies::new();
        let (_root, sealed, first) = opened_once(&copies);
        fs::write(&first.path, b"edits").unwrap();

        let again = copies.open(&sealed, |_| Ok(())).unwrap();

        assert_eq!(fs::read(&again.path).unwrap(), b"first");
        assert_eq!(fs::read(&first.path).unwrap(), b"edits");
        remove(&first);
        remove(&again);
    }

    #[test]
    fn a_copy_that_is_gone_is_made_again() {
        let copies = Copies::new();
        let (_root, sealed, first) = opened_once(&copies);
        remove(&first);

        gives_a_new_copy(&copies, &sealed, &first, b"first");
    }

    #[test]
    fn a_file_replaced_in_the_backup_is_copied_again() {
        let copies = Copies::new();
        let (root, sealed, first) = opened_once(&copies);
        // The same size, so only its new random id tells them apart.
        write_file(root.path(), &root.path().join("files/a.mp4"), b"other").unwrap();

        gives_a_new_copy(&copies, &sealed, &first, b"other");
    }

    #[test]
    fn a_file_cut_short_in_the_backup_is_not_opened_from_its_old_copy() {
        let copies = Copies::new();
        let (_root, sealed, first) = opened_once(&copies);
        let whole = fs::read(&sealed).unwrap();
        fs::write(&sealed, &whole[..whole.len() - 1]).unwrap();

        let again = copies.open(&sealed, |_| Ok(()));

        assert_eq!(again.unwrap_err().kind(), io::ErrorKind::InvalidData);
        remove(&first);
    }

    #[test]
    fn a_file_damaged_since_it_was_opened_is_not_opened_from_its_old_copy() {
        let copies = Copies::new();
        let (_root, sealed, first) = opened_once(&copies);
        // Of the same size and random id: only its own seal tells.
        let mut bytes = fs::read(&sealed).unwrap();
        *bytes.last_mut().unwrap() ^= 1;
        fs::write(&sealed, bytes).unwrap();

        let again = copies.open(&sealed, |_| Ok(()));

        assert_eq!(again.unwrap_err().kind(), io::ErrorKind::InvalidData);
        remove(&first);
    }

    #[test]
    fn a_backup_locked_again_hands_out_no_copy_made_before() {
        let copies = Copies::new();
        let (root, sealed, first) = opened_once(&copies);
        forget(root.path());
        let locked = copies.open(&sealed, |_| Ok(()));
        assert_eq!(locked.unwrap_err().kind(), io::ErrorKind::PermissionDenied);

        unlock(root.path(), "pw").unwrap();

        gives_a_new_copy(&copies, &sealed, &first, b"first");
    }

    #[test]
    fn a_backup_locked_and_unlocked_between_two_opens_gives_a_new_copy() {
        let copies = Copies::new();
        let (root, sealed, first) = opened_once(&copies);
        forget(root.path());
        unlock(root.path(), "pw").unwrap();

        gives_a_new_copy(&copies, &sealed, &first, b"first");
    }

    #[test]
    fn a_new_copy_still_asks_for_room() {
        let copies = Copies::new();
        let (_root, sealed, first) = opened_once(&copies);
        fs::write(&first.path, b"edits").unwrap();

        let full = copies.open(&sealed, |_| Err(io::ErrorKind::StorageFull.into()));

        assert_eq!(full.unwrap_err().kind(), io::ErrorKind::StorageFull);
        remove(&first);
    }

    #[cfg(windows)]
    #[test]
    fn a_copy_that_cannot_be_read_is_made_again() {
        use std::os::windows::fs::OpenOptionsExt;
        let copies = Copies::new();
        let (_root, sealed, first) = opened_once(&copies);
        // Held as a program might hold it: no one else may read it.
        let held = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&first.path)
            .unwrap();

        let again = copies.open(&sealed, |_| Ok(())).unwrap();

        assert_ne!(again.path, first.path);
        drop(held);
        remove(&first);
        remove(&again);
    }

    #[test]
    fn a_locked_copy_moves_aside_only_for_an_open_one_that_is_not_there_yet() {
        let dir = tempfile::tempdir().unwrap();
        let photo = dir.path().join("a.jpg");
        let sealed = crypt::sealed_path(&photo);
        fs::write(&sealed, "locked").unwrap();
        // With no password the name is a phone file's own.
        assert_eq!(locked_beside(&photo), None);
        fs::write(dir.path().join(LOCK), "{}").unwrap();
        assert_eq!(locked_beside(&photo), Some(sealed.clone()));
        assert_eq!(locked_beside(&sealed), None);
        fs::write(&photo, "open").unwrap();
        assert_eq!(locked_beside(&photo), None);
        fs::remove_file(&photo).unwrap();
        fs::remove_file(&sealed).unwrap();
        assert_eq!(locked_beside(&photo), None);
    }
}
