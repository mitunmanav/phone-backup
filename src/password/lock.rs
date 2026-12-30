//! A backup's password: `encryption.json` beside `checksums.sha256`, and the keys unlocked in
//! this session. The file holds the Argon2id settings and salt, the data key wrapped by the
//! password's key, what the password protects, and the data key wrapped by the recovery key.
//! It never holds the password or the data key itself.
//!
//! Every sealed file depends on this one small file, so it is saved like this: written whole
//! and synced under a staging name and renamed into place, first as a second copy,
//! `encryption.json.bak`, then as itself. If the first is ever damaged, the copy still opens
//! the backup.

use crate::disk::{delete, write_whole};
use crate::password::crypt::{self, Key};
use crate::store::protects;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

/// The file that marks a backup as password protected.
pub const LOCK: &str = "encryption.json";

/// The second copy of [`LOCK`], read when the first cannot be.
pub const LOCK_COPY: &str = "encryption.json.bak";

/// What a backup's password protects.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    /// Contacts, calls, messages, calendar and picture message files (`data/`).
    Data,
    /// Everything copied from the phone: also files, SD cards and apps.
    All,
}

impl Scope {
    fn word(self) -> &'static str {
        match self {
            Scope::Data => "data",
            Scope::All => "all",
        }
    }
}

/// A change to the backup's files that was started and not finished (stopped, or the app
/// closed): sealing them for the scope, or opening them all before the password goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pending {
    Protect,
    Remove,
}

/// A backup's `encryption.json`.
#[derive(Clone, Debug, PartialEq)]
pub struct Lock {
    /// Random, so an unlocked key follows the backup through a rename or a move.
    pub id: String,
    salt: Vec<u8>,
    m: u32,
    t: u32,
    p: u32,
    /// The data key wrapped by the password's key.
    pub(super) wrapped: Vec<u8>,
    pub scope: Scope,
    /// The data key wrapped by the recovery key's key, when one was made.
    pub(super) recovery: Option<Vec<u8>>,
    pub pending: Option<Pending>,
    /// [`crypt::sign`] of everything above, made with the data key. Files saved before 2.1.1
    /// have none until their next change.
    sig: Option<[u8; 32]>,
}

/// Said when a password file's signature does not match what it says.
pub const CHANGED: &str = "This backup's password settings were changed outside Phone Backup, so it was not opened. If you did not change them, someone else may have. Put encryption.json back from a copy of the backup.";

impl Lock {
    fn to_json(&self) -> String {
        let v = serde_json::json!({
            "version": if self.sig.is_some() { 2 } else { 1 },
            "id": self.id,
            "kdf": "argon2id",
            "m": self.m,
            "t": self.t,
            "p": self.p,
            "salt": hex(&self.salt),
            "key": hex(&self.wrapped),
            "scope": self.scope.word(),
            "recovery": self.recovery.as_deref().map(hex),
            "unfinished": match self.pending {
                Some(Pending::Protect) => Some("protect"),
                Some(Pending::Remove) => Some("remove"),
                None => None,
            },
            "sig": self.sig.as_ref().map(|s| hex(s)),
        });
        serde_json::to_string_pretty(&v).unwrap_or_default() + "\n"
    }

    /// What the signature covers: every setting, one per line, in a fixed order.
    fn settings(&self) -> Vec<u8> {
        format!(
            "phone-backup settings v1\nid={}\nkdf=argon2id\nm={}\nt={}\np={}\nsalt={}\nkey={}\nscope={}\nrecovery={}\nunfinished={}\n",
            self.id,
            self.m,
            self.t,
            self.p,
            hex(&self.salt),
            hex(&self.wrapped),
            self.scope.word(),
            self.recovery.as_deref().map(hex).unwrap_or_default(),
            match self.pending {
                Some(Pending::Protect) => "protect",
                Some(Pending::Remove) => "remove",
                None => "",
            },
        )
        .into_bytes()
    }

    /// Signs the file with the data key. Called last, after every other change.
    fn sign(&mut self, data: &Key) {
        self.sig = Some(crypt::sign(data, &self.settings()));
    }

    /// True when a key in it was sealed the way 2.1.1 and later seal keys. Those versions sign
    /// every file they seal one in, so such a file without a signature was changed.
    fn needs_sig(&self) -> bool {
        self.wrapped.len() == crypt::WRAPPED
            || self
                .recovery
                .as_ref()
                .is_some_and(|r| r.len() == crypt::WRAPPED)
    }

    /// True when a key in it is still sealed the way versions before 2.1.1 sealed keys. Such a
    /// key opens a file with no signature, so signing a file that holds one would protect
    /// nothing: whoever takes the signature off and the other key out has an old file again.
    fn holds_old(&self) -> bool {
        self.wrapped.len() == crypt::WRAPPED_OLD
            || self
                .recovery
                .as_ref()
                .is_some_and(|r| r.len() == crypt::WRAPPED_OLD)
    }

    /// Seals the data key with `with`, the new way unless this unsigned file keeps another key
    /// sealed the old way or its lists could not be signed: then it stays a file from before
    /// 2.1.1, all of a kind.
    pub(super) fn seal(
        &self,
        with: &Key,
        data: &Key,
        other: Option<&Vec<u8>>,
        keep_old: bool,
    ) -> Vec<u8> {
        if self.sig.is_none() && (keep_old || other.is_some_and(|k| k.len() == crypt::WRAPPED_OLD))
        {
            crypt::wrap_old(with, data)
        } else {
            crypt::wrap(with, data)
        }
    }

    /// Seals anew, the way 2.1.1 and later do, the key of this file that `with` opens when it
    /// is sealed the old way, and returns what it holds now. None when there is no such key.
    fn renew(&mut self, with: &Key, data: &Key) -> Option<Vec<u8>> {
        let old = |w: &Vec<u8>| {
            w.len() == crypt::WRAPPED_OLD
                && matches!(crypt::unwrap(with, w), Some(crypt::Unwrapped::Old(_)))
        };
        let slot = match &mut self.recovery {
            Some(r) if old(r) => r,
            _ if old(&self.wrapped) => &mut self.wrapped,
            _ => return None,
        };
        *slot = crypt::wrap(with, data);
        Some(slot.clone())
    }

    /// True when `with` opens one of this file's keys.
    fn opens(&self, with: &Key) -> bool {
        std::iter::once(&self.wrapped)
            .chain(&self.recovery)
            .any(|w| crypt::unwrap(with, w).is_some())
    }

    /// True when `data` may open what this file protects: its signature matches, or it is a
    /// file from before 2.1.1 that has none and was never seen signed (`was_signed`).
    fn holds(&self, data: &Key, was_signed: bool) -> bool {
        match &self.sig {
            Some(sig) => crypt::signed(data, &self.settings(), sig),
            None => !was_signed && !self.needs_sig(),
        }
    }

    /// The data key `with` opens from `wrapped`, one of this file's sealed keys, and whether
    /// that key was sealed the old way. `wrong` says the key was the wrong one.
    pub(super) fn open(
        &self,
        with: &Key,
        wrapped: &[u8],
        wrong: &str,
    ) -> Result<(Key, bool), String> {
        let (data, old) = match crypt::unwrap(with, wrapped) {
            None => return Err(wrong.into()),
            Some(crypt::Unwrapped::Changed) => return Err(CHANGED.into()),
            Some(crypt::Unwrapped::Key(k)) => (k, false),
            Some(crypt::Unwrapped::Old(k)) => (k, true),
        };
        if !self.holds(&data, false) {
            return Err(CHANGED.into());
        }
        Ok((data, old))
    }

    /// Reads a password file. Settings that would make Argon2id take terabytes of memory or
    /// hours, and keys of the wrong size, are refused as damage before anything runs.
    fn from_json(text: &str) -> Result<Lock, String> {
        let bad = || format!("{LOCK} is damaged or from a newer version of Phone Backup.");
        let v: serde_json::Value = serde_json::from_str(text).map_err(|_| bad())?;
        let version = v["version"].as_u64();
        if !matches!(version, Some(1 | 2)) || v["kdf"].as_str() != Some("argon2id") {
            return Err(bad());
        }
        let num = |k: &str| {
            v[k].as_u64()
                .and_then(|n| u32::try_from(n).ok())
                .ok_or_else(bad)
        };
        let bytes = |k: &str| v[k].as_str().and_then(unhex).ok_or_else(bad);
        let key = |b: Vec<u8>| {
            [crypt::WRAPPED, crypt::WRAPPED_OLD]
                .contains(&b.len())
                .then_some(b)
                .ok_or_else(bad)
        };
        let lock = Lock {
            id: v["id"]
                .as_str()
                .filter(|id| !id.is_empty())
                .ok_or_else(bad)?
                .to_string(),
            salt: bytes("salt")?,
            m: num("m")?,
            t: num("t")?,
            p: num("p")?,
            wrapped: key(bytes("key")?)?,
            scope: match v["scope"].as_str() {
                Some("data") => Scope::Data,
                Some("all") => Scope::All,
                _ => return Err(bad()),
            },
            recovery: match &v["recovery"] {
                serde_json::Value::Null => None,
                r => Some(key(r.as_str().and_then(unhex).ok_or_else(bad)?)?),
            },
            // A change this version does not know may be half done: not read as none.
            pending: match &v["unfinished"] {
                serde_json::Value::Null => None,
                p => match p.as_str() {
                    Some("protect") => Some(Pending::Protect),
                    Some("remove") => Some(Pending::Remove),
                    _ => return Err(bad()),
                },
            },
            // Version 2 is signed; version 1, from before 2.1.1, is not.
            sig: match (version, &v["sig"]) {
                (Some(1), serde_json::Value::Null) => None,
                (Some(2), s) => Some(
                    s.as_str()
                        .and_then(unhex)
                        .and_then(|b| <[u8; 32]>::try_from(b).ok())
                        .ok_or_else(bad)?,
                ),
                _ => return Err(bad()),
            },
        };
        if !crypt::sane_settings(lock.m, lock.t, lock.p, lock.salt.len()) {
            return Err(bad());
        }
        Ok(lock)
    }
}

/// For the fuzz targets in fuzz/: reads any text as a password file. What is read must come
/// back the same once it is saved.
#[cfg(feature = "fuzzing")]
pub fn fuzz_lock(text: &str) {
    if let Ok(lock) = Lock::from_json(text) {
        assert_eq!(Lock::from_json(&lock.to_json()), Ok(lock));
    }
}

/// `b` as lower-case hex digits, two a byte, as `checksums.sha256` writes a sum.
pub fn hex(b: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(b.len().saturating_mul(2));
    for byte in b {
        for half in [byte >> 4, byte & 15] {
            out.extend(DIGITS.get(usize::from(half)).map(|&d| char::from(d)));
        }
    }
    out
}

pub(crate) fn unhex(s: &str) -> Option<Vec<u8>> {
    s.len()
        .is_multiple_of(2)
        .then(|| {
            (0..s.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
                .collect()
        })
        .flatten()
}

/// Argon2id settings for new passwords in the app.
const FULL: (u32, u32, u32) = (crypt::ARGON_M, crypt::ARGON_T, crypt::ARGON_P);

/// Argon2id settings for new passwords. Tests use tiny ones so they run fast: this library's own
/// tests, and the scenario and window tests through the `cheap-test-passwords` feature. Only the
/// dev-dependency in Cargo.toml turns that on, so no normal or release build has it.
pub(crate) fn settings() -> (u32, u32, u32) {
    if cfg!(any(test, feature = "cheap-test-passwords")) {
        (8, 1, 1)
    } else {
        FULL
    }
}

/// What is kept of a backup unlocked in this session: its data key, whether its password file
/// was signed then, and, for a file from before 2.1.1 that could not be signed yet, the key that
/// opened it: the next change of its other key seals both anew, so the file can be signed.
type Unlocked = (Key, bool, Option<Key>);

/// The backups unlocked in this session, by id. Wiped when the app closes.
static KEYS: Mutex<BTreeMap<String, Unlocked>> = Mutex::new(BTreeMap::new());

pub(super) fn keys() -> std::sync::MutexGuard<'static, BTreeMap<String, Unlocked>> {
    KEYS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Held while a password file is read, changed and saved, so two changes at once (a tool and a
/// job, say) cannot undo each other.
static SAVING: Mutex<()> = Mutex::new(());

/// Password files already read, by backup folder, with the size and time they had. Reading a
/// thousand sealed files then reads `encryption.json` once, not a thousand times.
#[derive(Default)]
struct Cache {
    /// By canonical path, so every spelling of a folder shares one entry.
    entries: HashMap<PathBuf, Cached>,
    /// The spelling each folder was last read through, to skip canonicalizing it again.
    raw: HashMap<PathBuf, PathBuf>,
}

struct Cached {
    len: u64,
    time: SystemTime,
    lock: Lock,
}
static READ: Mutex<Option<Cache>> = Mutex::new(None);

fn read_cache() -> std::sync::MutexGuard<'static, Option<Cache>> {
    READ.lock().unwrap_or_else(|e| e.into_inner())
}

/// The cache's key for a backup folder: one for every spelling of it, so a change saved
/// through one spelling is seen through the others.
fn cache_key(root: &Path) -> PathBuf {
    fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf())
}

/// True when a file saved at `time` may have been saved again since with no change to its time:
/// a FAT drive keeps times in 2-second steps, so a save within the same step, with the same
/// size, looks unchanged. Such a file is read again rather than taken from the cache.
fn just_saved(time: std::time::SystemTime) -> bool {
    !time
        .elapsed()
        .is_ok_and(|since| since >= std::time::Duration::from_secs(3))
}

fn forget_read(root: &Path) {
    let key = cache_key(root);
    if let Some(cache) = read_cache().as_mut() {
        cache.entries.remove(&key);
        cache.raw.remove(root);
        cache.raw.retain(|_, cached| cached != &key);
    }
}

/// The backup's password file, or None when it has no password. Err when the file is there
/// but cannot be read: such a backup must be treated as protected, never written as plain.
/// When `encryption.json` is damaged or missing, its second copy answers for it.
pub fn lock_of(root: &Path) -> Result<Option<Lock>, String> {
    read_through(root, true)
}

/// Said when a change to a backup's password was stopped part way: its files are partly in
/// the old form and partly in the new, so nothing may copy them until it is finished.
pub const UNFINISHED: &str = "A change to this backup's password was not finished. Choose Lock on the backup to finish it first.";

/// [`lock_of`], or Err with [`UNFINISHED`] when a change to the password was not finished.
pub fn finished_lock_of(root: &Path) -> Result<Option<Lock>, String> {
    let lock = lock_of(root)?;
    if lock.as_ref().is_some_and(|l| l.pending.is_some()) {
        return Err(UNFINISHED.into());
    }
    Ok(lock)
}

/// [`lock_of`], from the cache when `cached` and the file's size and time are unchanged. A
/// change is always read from the drive: another program can save the file with the same size
/// and, on a FAT drive, within the same 2 seconds, and saving a stale copy would undo it.
pub(super) fn read_through(root: &Path, cached: bool) -> Result<Option<Lock>, String> {
    let main = root.join(LOCK);
    let stamp = fs::metadata(&main)
        .ok()
        .and_then(|m| Some((m.len(), m.modified().ok()?)));
    // The same spelling as last time: skip the canonicalizing system call.
    if cached
        && let Some((len, time)) = stamp
        && let Some(lock) = read_cache().as_ref().and_then(|cache| {
            let key = cache.raw.get(root)?;
            let entry = cache.entries.get(key)?;
            ((entry.len, entry.time) == (len, time) && !just_saved(time))
                .then(|| entry.lock.clone())
        })
    {
        return Ok(Some(lock));
    }
    let key = stamp.map(|_| cache_key(root));
    if cached
        && let Some((len, time)) = stamp
        && let Some(key) = &key
        && let Some(lock) = read_cache().as_ref().and_then(|cache| {
            let entry = cache.entries.get(key)?;
            ((entry.len, entry.time) == (len, time) && !just_saved(time))
                .then(|| entry.lock.clone())
        })
    {
        if let Some(cache) = read_cache().as_mut() {
            cache.raw.insert(root.to_path_buf(), key.clone());
        }
        return Ok(Some(lock));
    }
    match read_lock(&main) {
        Ok(Some(lock)) => {
            if let (Some((len, time)), Some(key)) = (stamp, key) {
                let mut guard = read_cache();
                let cache = guard.get_or_insert_with(Cache::default);
                cache.raw.insert(root.to_path_buf(), key.clone());
                cache.entries.insert(
                    key,
                    Cached {
                        len,
                        time,
                        lock: lock.clone(),
                    },
                );
            }
            Ok(Some(lock))
        }
        Ok(None) => read_lock(&root.join(LOCK_COPY)),
        Err(e) => match read_lock(&root.join(LOCK_COPY)) {
            Ok(Some(copy)) => Ok(Some(copy)),
            _ => Err(e),
        },
    }
}

fn read_lock(path: &Path) -> Result<Option<Lock>, String> {
    match fs::read_to_string(path) {
        Ok(text) => Lock::from_json(&text).map(Some),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("Cannot read {LOCK}: {e}")),
    }
}

/// True when the backup has a password, or a password file that cannot be read.
pub fn has_password(root: &Path) -> bool {
    [LOCK, LOCK_COPY]
        .iter()
        .any(|name| root.join(name).try_exists().unwrap_or(true))
}

/// Saves both copies, each synced before it replaces the old one.
fn save(root: &Path, lock: &Lock) -> Result<(), String> {
    save_with(root, lock, write_whole)
}

/// [`save`] with its own write. The copy goes first: [`LOCK`] is read first, so if it then
/// cannot be saved, the old one still answers, the copy is put back as it was, and the error
/// the caller gets is true: nothing changed.
fn save_with(
    root: &Path,
    lock: &Lock,
    write: impl Fn(&Path, &[u8]) -> std::io::Result<()>,
) -> Result<(), String> {
    let text = lock.to_json();
    let copy = root.join(LOCK_COPY);
    let old_copy = match fs::read(&copy) {
        Ok(old) => Ok(Some(old)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    };
    let saved = write(&copy, text.as_bytes()).and_then(|()| {
        write(&root.join(LOCK), text.as_bytes()).inspect_err(|_| {
            // An old copy that could not be read stays replaced: the old main file answers.
            let _ = match &old_copy {
                Ok(Some(old)) => write(&copy, old),
                Ok(None) => delete(&copy),
                Err(_) => Ok(()),
            };
        })
    });
    forget_read(root);
    saved.map_err(|e| format!("Cannot save {LOCK}: {e}"))
}

/// Reads the backup's password file from the drive, lets `change` change it, given the data
/// key and whether its keys must stay sealed the old way, and saves it, with no other change in
/// between.
pub(super) fn update<T>(
    root: &Path,
    change: impl FnOnce(&mut Lock, &Key, bool) -> Result<T, String>,
) -> Result<T, String> {
    // Never while another run uses the backup: it may be changing its files to match.
    let _only_run = crate::disk::lock_backup(root)?;
    let _saving = SAVING.lock().unwrap_or_else(|e| e.into_inner());
    let mut lock = read_through(root, false)?.ok_or("This backup has no password.")?;
    // What the password protects is changed only by someone who can open the backup, even in
    // a file from before 2.1.1 that has no signature to break. A signed file is signed again
    // after the change, which needs the data key too.
    let Some(data) = key_of(&lock) else {
        return Err("Unlock the backup first.".into());
    };
    let was_signed = lock.sig.is_some();
    // Sign an unsigned file's lists before it can be saved signed; if that fails it stays
    // unsigned, with its keys sealed the old way, so it still opens.
    let lists_ok = was_signed || sign_lists(root, &data).is_ok();
    let keep_old = !was_signed && !lists_ok;
    // In a file from before 2.1.1, the key that opened it this session is sealed anew first,
    // so the key the change seals is sealed anew too (see `Lock::seal`) and the file can be
    // signed. Should a key sealed the old way stay, it is put back as it was: half a file
    // sealed anew and unsigned would not open.
    let opener = keys().get(&lock.id).and_then(|held| held.2.clone());
    let before = lock.clone();
    let renewed = match &opener {
        Some(with) if !was_signed && lists_ok => lock.renew(with, &data),
        _ => None,
    };
    let out = change(&mut lock, &data, keep_old)?;
    if lock.holds_old() && renewed.is_some() {
        if renewed.as_ref() == Some(&lock.wrapped) {
            lock.wrapped = before.wrapped;
        }
        if renewed.as_ref() == lock.recovery.as_ref() {
            lock.recovery = before.recovery;
        }
    }
    // A file from before 2.1.1 that still holds a key sealed the old way, or whose lists could
    // not be signed, is left unsigned.
    let signed = was_signed || (lists_ok && !lock.holds_old());
    if signed {
        lock.sign(&data);
    }
    save(root, &lock)?;
    let opener = opener.filter(|with| !signed && lock.opens(with));
    keys().insert(lock.id, (data, signed, opener));
    Ok(out)
}

/// True when the lists of the backup `root` must be signed: its password file is, so the lists
/// were signed with it (see `lists`). A password file that cannot be read cannot be unlocked
/// either, so nothing is checked against it.
pub(super) fn signs_lists(root: &Path) -> bool {
    lock_of(root).is_ok_and(|l| l.is_some_and(|l| l.sig.is_some()))
}

/// Keeps `data`, the key `opened` gave when `with` opened it, for this session while its lists
/// are signed and the password file saved, unsigned for now. For a file left unsigned, `with`
/// is kept until it can be: it opens only this backup, whose data key is kept anyway.
pub(super) fn hold_unlocked(opened: &Lock, with: &Key, data: &Key) {
    if opened.sig.is_none() {
        keys().insert(opened.id.clone(), (data.clone(), false, Some(with.clone())));
    }
}

/// Keeps `data`, the key `opened` gave when `with` opened it, for this session; `signed` says
/// whether the password file is signed now. For one left unsigned, `with` is kept until it
/// can be: it opens only this backup, whose data key is kept anyway.
pub(super) fn unlocked(opened: Lock, with: Key, data: Key, signed: bool) {
    keys().insert(opened.id, (data, signed, (!signed).then_some(with)));
}

/// What the user can do to finish protecting a backup unlocked in this session whose password
/// file is from before 2.1.1 and still unsigned, because its other key is sealed the old way:
/// make a new recovery key when the password opened it, or change the password when the
/// recovery key did. None for any other backup.
pub fn to_finish_signing(root: &Path) -> Option<&'static str> {
    let lock = lock_of(root).ok()??;
    let (_, _, with) = keys().get(&lock.id).cloned()?;
    let with = with.filter(|_| lock.sig.is_none() && lock.holds_old())?;
    Some(match crypt::unwrap(&with, &lock.wrapped) {
        Some(_) => "Make a new recovery key to finish protecting this backup.",
        None => "Change the password to finish protecting this backup.",
    })
}

/// Signs the backup's lists as they are now, once it is unlocked: for a password just set, or a
/// password file from before 2.1.1 signed for the first time, which find them unsigned. A list
/// that already has a signature is left as it is, so a change still shows. One that cannot be
/// signed stays unsigned, and then counts as changed.
fn sign_lists(root: &Path, key: &Key) -> std::io::Result<()> {
    crate::backup::sign_sums(root, key)?;
    crate::library::sign_records(root, key)
}

/// Seals the key `with` opened the way 2.1.1 and later do, when it was sealed the old way, and
/// signs the file. `wrapped` picks the sealed key: the password's or the recovery key's. A file
/// whose other key is still sealed the old way is left as it is: that key cannot be sealed anew
/// without its own secret, and a signature beside it would protect nothing. Lists are signed
/// before the password file is. Nothing is saved when the file changed since it was read, and a
/// drive that cannot be written leaves it as it was: it still opens. True when the file is
/// signed after this.
pub(super) fn sign_old(
    root: &Path,
    opened: &Lock,
    with: &Key,
    data: &Key,
    wrapped: fn(&mut Lock) -> Option<&mut Vec<u8>>,
) -> bool {
    let Ok(_only_run) = crate::disk::lock_backup(root) else {
        return false;
    };
    let _saving = SAVING.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(Some(mut lock)) = read_through(root, false) else {
        return false;
    };
    if lock != *opened {
        return lock.sig.is_some() && lock.holds(data, true);
    }
    let was_signed = lock.sig.is_some();
    match wrapped(&mut lock) {
        Some(w) if w.len() == crypt::WRAPPED_OLD => *w = crypt::wrap(with, data),
        _ if was_signed => return true,
        _ => {}
    }
    if !was_signed && lock.holds_old() {
        return false;
    }
    if !was_signed && sign_lists(root, data).is_err() {
        return false;
    }
    lock.sign(data);
    save(root, &lock).is_ok() || was_signed
}

/// Refuses a new password when a file under the walked folder is sealed: a backup whose
/// password file went missing still has them, and a new password would not open them. A folder
/// that could not be read may hold one too, so it also refuses.
fn no_sealed_files(walk: &crate::disk::Walk) -> Result<(), String> {
    let ending = format!(".{}", crypt::EXT);
    if walk.files.iter().any(|f| f.rel.ends_with(&ending)) {
        return Err(format!(
            "This backup holds protected files, but its {LOCK} is gone, so a new password would not open them. Put {LOCK} back from a copy of the backup first."
        ));
    }
    // A folder that is not there holds nothing.
    if let Some((folder, e)) = walk
        .errors
        .iter()
        .find(|(_, e)| e.kind() != std::io::ErrorKind::NotFound)
    {
        return Err(format!(
            "Cannot read {}: {e}. It may hold protected files, so no password was set.",
            folder.display()
        ));
    }
    Ok(())
}

/// Gives the backup a password: a new data key, wrapped by the password, saved in
/// `encryption.json` and unlocked for this session. Files already in the backup are not
/// changed here: when it protects any, it is saved as a change not finished, so an app that
/// closes before they are sealed offers to finish it and never takes them for protected.
pub fn set_password(root: &Path, password: &str, scope: Scope) -> Result<(), String> {
    let _only_run = crate::disk::lock_backup(root)?;
    let _saving = SAVING.lock().unwrap_or_else(|e| e.into_inner());
    if has_password(root) {
        return Err("This backup already has a password.".into());
    }
    let found = crate::disk::walk(root, |_| false);
    no_sealed_files(&found)?;
    let to_seal = found.files.iter().any(|f| protects(scope, &f.rel));
    fs::create_dir_all(root).map_err(|e| format!("Cannot create {}: {e}", root.display()))?;
    let (m, t, p) = settings();
    let salt: [u8; 16] = crypt::random();
    let data = Key::random();
    let mut lock = Lock {
        id: hex(&crypt::random::<16>()),
        salt: salt.to_vec(),
        m,
        t,
        p,
        wrapped: crypt::wrap(&crypt::from_password(password, &salt, m, t, p)?, &data),
        scope,
        recovery: None,
        pending: to_seal.then_some(Pending::Protect),
        sig: None,
    };
    // Signatures left from an earlier password would not match the new key.
    super::lists::forget_signatures(root)
        .map_err(|e| format!("Cannot remove {}: {e}", super::lists::SIGNED_LISTS))?;
    if let Err(e) = sign_lists(root, &data) {
        let _ = super::lists::forget_signatures(root);
        return Err(format!(
            "This backup's lists could not be signed: {e}. No password was set."
        ));
    }
    lock.sign(&data);
    if let Err(e) = save(root, &lock) {
        let _ = super::lists::forget_signatures(root);
        return Err(e);
    }
    keys().insert(lock.id, (data, true, None));
    Ok(())
}

/// Unlocks the backup for this session. Wrong passwords say so. Slow on purpose (Argon2id), so
/// callers with a window run it away from the window's thread. The password file is read from
/// the drive, never the cache: an edit of the same size within one tick of its time must not open.
pub fn unlock(root: &Path, password: &str) -> Result<(), String> {
    let lock = read_through(root, false)?.ok_or("This backup has no password.")?;
    let with = crypt::from_password(password, &lock.salt, lock.m, lock.t, lock.p)?;
    let (data, _) = lock.open(
        &with,
        &lock.wrapped,
        "That password does not open this backup.",
    )?;
    hold_unlocked(&lock, &with, &data);
    let signed = sign_old(root, &lock, &with, &data, |l| Some(&mut l.wrapped));
    unlocked(lock, with, data, signed);
    Ok(())
}

/// Replaces the password of an unlocked backup. Only the small wrapped key changes: the data
/// key stays, so an old copy of `encryption.json` still opens with the old password, and that
/// key opens files sealed after the change too. Removing the password and setting a new one
/// makes a new key; the change dialog says so for when someone may know the old password.
pub fn change_password(root: &Path, password: &str) -> Result<(), String> {
    let (m, t, p) = settings();
    let salt: [u8; 16] = crypt::random();
    let with = crypt::from_password(password, &salt, m, t, p)?;
    update(root, |lock, data, keep_old| {
        lock.wrapped = lock.seal(&with, data, lock.recovery.as_ref(), keep_old);
        (lock.salt, lock.m, lock.t, lock.p) = (salt.to_vec(), m, t, p);
        Ok(())
    })
}

/// Sets what the password protects. Callers convert the files to match; until then it is a change
/// not finished.
pub fn set_scope(root: &Path, scope: Scope) -> Result<(), String> {
    update(root, |lock, _, _| {
        lock.scope = scope;
        lock.pending = Some(Pending::Protect);
        Ok(())
    })
}

/// Marks a change to the backup's files as started (Some) or finished (None).
pub(crate) fn set_pending(root: &Path, pending: Option<Pending>) -> Result<(), String> {
    update(root, |lock, _, _| {
        lock.pending = pending;
        Ok(())
    })
}

/// Removes the password file and its copy. Callers first open every protected file. The copy
/// goes first, so a stop in between still leaves the backup marked as protected.
pub(crate) fn drop_password(root: &Path) -> Result<(), String> {
    let _saving = SAVING.lock().unwrap_or_else(|e| e.into_inner());
    if let Ok(Some(lock)) = lock_of(root) {
        keys().remove(&lock.id);
    }
    forget_read(root);
    // Signatures first: lists left unsigned while the password file is still there are taken
    // as they are.
    super::lists::forget_signatures(root)
        .map_err(|e| format!("Cannot remove {}: {e}", super::lists::SIGNED_LISTS))?;
    for name in [LOCK_COPY, LOCK] {
        match delete(&root.join(name)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                return Err(format!("Cannot remove {name}: {e}"));
            }
            _ => {}
        }
    }
    Ok(())
}

/// The data key unlocked for `lock` in this session, when its signature still matches. A file
/// changed since, or another backup given the same id, asks for the password again.
pub fn key_of(lock: &Lock) -> Option<Key> {
    let (data, was_signed, _) = keys().get(&lock.id).cloned()?;
    lock.holds(&data, was_signed).then_some(data)
}

/// True when `lock`'s backup was unlocked in this session and its password file no longer
/// matches its signature: nothing it says can be trusted, not even which files go plain.
pub fn changed_since_unlock(lock: &Lock) -> bool {
    let held = keys().get(&lock.id).cloned();
    held.is_some_and(|(data, was_signed, _)| !lock.holds(&data, was_signed))
}

/// The backup's data key, when it has a password and is unlocked in this session.
pub fn key(root: &Path) -> Option<Key> {
    key_of(&lock_of(root).ok()??)
}

/// True when the backup has a password that was not entered in this session.
pub fn locked(root: &Path) -> bool {
    has_password(root) && key(root).is_none()
}

/// Forgets the backup's key, so the password is asked again, and its password file as read.
pub fn forget(root: &Path) {
    if let Ok(Some(lock)) = lock_of(root) {
        keys().remove(&lock.id);
    }
    forget_read(root);
}

/// Forgets every unlocked key; they are wiped from memory.
pub fn forget_keys() {
    keys().clear();
}

/// `forget_keys` for a crash: when this thread already holds the keys (it panicked while
/// using them), waiting for them would hang, so they are left and false is returned.
pub fn forget_keys_now() -> bool {
    match KEYS.try_lock() {
        Ok(mut keys) => {
            keys.clear();
            true
        }
        Err(std::sync::TryLockError::Poisoned(e)) => {
            e.into_inner().clear();
            true
        }
        Err(std::sync::TryLockError::WouldBlock) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::password::recovery::{
        has_recovery, make_recovery, recovery_bytes, recovery_key, recovery_text,
        unlock_with_recovery,
    };

    /// A backup folder that is deleted, and whose key is forgotten, when the test ends.
    struct Folder(tempfile::TempDir);

    impl Folder {
        fn new() -> Folder {
            Folder(tempfile::tempdir().unwrap())
        }
        fn path(&self) -> &Path {
            self.0.path()
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            forget(self.path());
        }
    }

    #[test]
    fn hex_writes_every_byte_as_two_lower_case_digits() {
        let all: Vec<u8> = (0..=255).collect();
        let expected: String = all.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hex(&all), expected);
        assert_eq!(unhex(&hex(&all)), Some(all));
        assert_eq!(hex(&[]), "");
    }

    fn sample() -> Lock {
        Lock {
            id: "ab".into(),
            salt: vec![1; 16],
            m: 8,
            t: 1,
            p: 1,
            wrapped: vec![255; crypt::WRAPPED],
            scope: Scope::All,
            recovery: Some(vec![9; crypt::WRAPPED]),
            pending: Some(Pending::Remove),
            sig: Some([7; 32]),
        }
    }

    /// Every other test makes passwords with tiny settings, so this one keeps the app's full cost
    /// covered: it is what the app ships, a reader accepts it, and its key opens what it wrapped.
    #[test]
    fn the_full_password_cost_makes_a_key_that_opens_what_it_wrapped() {
        assert_eq!(FULL, (64 * 1024, 3, 1));
        let (m, t, p) = FULL;
        assert!(crypt::sane_settings(m, t, p, 16));
        let salt: [u8; 16] = crypt::random();
        let data = Key::random();
        let wrapped = crypt::wrap(
            &crypt::from_password("pass", &salt, m, t, p).unwrap(),
            &data,
        );
        let again = crypt::from_password("pass", &salt, m, t, p).unwrap();
        assert!(crypt::unwrap(&again, &wrapped).is_some());
        let wrong = crypt::from_password("pasS", &salt, m, t, p).unwrap();
        assert!(crypt::unwrap(&wrong, &wrapped).is_none());
    }

    #[test]
    fn a_crash_while_the_keys_are_in_use_does_not_hang() {
        // Clearing every key would upset the other tests, so only the held case is tried.
        let held = keys();
        assert!(!forget_keys_now());
        drop(held);
    }

    #[test]
    fn password_unlocks_and_wrong_password_does_not() {
        let root = Folder::new();
        let root = root.path();
        assert!(!has_password(root) && !locked(root));
        set_password(root, "pw one", Scope::Data).unwrap();
        let data = key(root).unwrap();
        let text = fs::read_to_string(root.join(LOCK)).unwrap();
        assert!(!text.contains("pw one"));
        assert!(!text.contains(&hex(data.bytes())));

        forget(root);
        assert!(locked(root));
        assert_eq!(
            unlock(root, "pw two"),
            Err("That password does not open this backup.".into())
        );
        unlock(root, "pw one").unwrap();
        assert_eq!(key(root).unwrap().bytes(), data.bytes());
    }

    /// Saves the password file a version before 2.1.1 would have: version 1, unsigned, its keys
    /// sealed the old way, with a recovery key made of `recovery` when given. Returns the data key.
    fn save_old(root: &Path, password: &str, recovery: Option<&[u8; 20]>) -> Key {
        let salt = [3u8; 16];
        let data = Key::random();
        let lock = Lock {
            id: hex(&crypt::random::<16>()),
            salt: salt.to_vec(),
            m: 8,
            t: 1,
            p: 1,
            wrapped: crypt::wrap_old(
                &crypt::from_password(password, &salt, 8, 1, 1).unwrap(),
                &data,
            ),
            scope: Scope::All,
            recovery: recovery.map(|b| crypt::wrap_old(&recovery_key(b), &data)),
            pending: None,
            sig: None,
        };
        fs::write(root.join(LOCK), lock.to_json()).unwrap();
        data
    }

    /// Changes `encryption.json` the way someone editing it by hand would.
    fn edit(root: &Path, change: impl FnOnce(&mut serde_json::Map<String, serde_json::Value>)) {
        let main = root.join(LOCK);
        let mut v: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&main).unwrap()).unwrap();
        change(v.as_object_mut().unwrap());
        fs::write(&main, serde_json::to_string_pretty(&v).unwrap()).unwrap();
        // The copy would answer only for a damaged file, so it is left as it was.
    }

    /// Saves `root`'s password file changed by hand with a new salt, signed with its data key,
    /// the same size as before, and with its time put back to `when`.
    fn save_same_size_edit(root: &Path, when: SystemTime) -> Lock {
        let main = root.join(LOCK);
        let mut other = lock_of(root).unwrap().unwrap();
        other.salt[0] ^= 1;
        other.sign(&key(root).unwrap());
        assert_eq!(
            other.to_json().len(),
            fs::read_to_string(&main).unwrap().len()
        );
        fs::write(&main, other.to_json()).unwrap();
        fs::File::options()
            .write(true)
            .open(&main)
            .unwrap()
            .set_modified(when)
            .unwrap();
        other
    }

    #[test]
    fn an_old_password_file_opens_and_is_signed_when_unlocked() {
        let root = Folder::new();
        let root = root.path();
        let data = save_old(root, "pw", None);

        assert_eq!(
            unlock(root, "other"),
            Err("That password does not open this backup.".into())
        );
        unlock(root, "pw").unwrap();

        assert_eq!(key(root).unwrap().bytes(), data.bytes());
        let lock = lock_of(root).unwrap().unwrap();
        assert!(lock.sig.is_some());
        assert_eq!(lock.wrapped.len(), crypt::WRAPPED);
        assert!(
            fs::read_to_string(root.join(LOCK))
                .unwrap()
                .contains("\"version\": 2")
        );
        forget(root);
        unlock(root, "pw").unwrap();
        assert_eq!(key(root).unwrap().bytes(), data.bytes());
    }

    #[test]
    fn an_old_backups_unsigned_lists_are_taken_until_its_file_is_signed_then_signed() {
        use crate::password::{ListCheck, check_list};
        let root = Folder::new();
        let root = root.path();
        save_old(root, "pw", None);
        let sums = format!("{}  files/a.jpg\n", "0".repeat(64));
        fs::write(root.join("checksums.sha256"), &sums).unwrap();
        let unsigned = check_list(root, "checksums.sha256", sums.as_bytes());

        unlock(root, "pw").unwrap();

        assert_eq!(unsigned, ListCheck::Unsigned);
        assert_eq!(
            check_list(root, "checksums.sha256", sums.as_bytes()),
            ListCheck::Signed
        );
    }

    #[test]
    fn an_old_file_is_not_signed_while_another_run_uses_the_backup() {
        let root = Folder::new();
        let root = root.path();
        let data = save_old(root, "pw", None);
        let before = fs::read(root.join(LOCK)).unwrap();
        // The lock another run holds: `lock_backup` itself is reentrant for this run's jobs.
        let held = crate::disk::staging_path(root, "lock");
        let since = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        fs::write(
            &held,
            format!(
                "Phone Backup is using this backup folder.\npid 1\ncomputer another-{}\nsince {since}\n",
                crate::disk::computer_name()
            ),
        )
        .unwrap();

        unlock(root, "pw").unwrap();

        assert_eq!(key(root).unwrap().bytes(), data.bytes());
        assert_eq!(fs::read(root.join(LOCK)).unwrap(), before);
        assert!(lock_of(root).unwrap().unwrap().sig.is_none());

        fs::remove_file(&held).unwrap();
        unlock(root, "pw").unwrap();

        let lock = lock_of(root).unwrap().unwrap();
        assert!(lock.sig.is_some());
        assert_eq!(lock.wrapped.len(), crypt::WRAPPED);
        assert_eq!(key(root).unwrap().bytes(), data.bytes());
        assert!(
            fs::read_to_string(root.join(LOCK))
                .unwrap()
                .contains("\"version\": 2")
        );
    }

    #[test]
    fn a_first_unlock_whose_history_cannot_be_signed_leaves_the_file_unsigned() {
        use crate::password::{ListCheck, SIGNED_LISTS, check_list};
        let root = Folder::new();
        let root = root.path();
        let data = save_old(root, "pw", None);
        let sums = format!("{}  files/a.jpg\n", "0".repeat(64));
        fs::write(root.join("checksums.sha256"), &sums).unwrap();
        fs::write(root.join("history"), "not a folder").unwrap();

        unlock(root, "pw").unwrap();

        let lock = lock_of(root).unwrap().unwrap();
        assert!(lock.sig.is_none());
        assert_eq!(lock.wrapped.len(), crypt::WRAPPED_OLD);
        assert_eq!(key(root).unwrap().bytes(), data.bytes());
        assert!(root.join(SIGNED_LISTS).is_file());
        assert_eq!(
            check_list(root, "checksums.sha256", sums.as_bytes()),
            ListCheck::Signed
        );
        forget(root);

        fs::remove_file(root.join("history")).unwrap();
        unlock(root, "pw").unwrap();
        let lock = lock_of(root).unwrap().unwrap();
        assert!(lock.sig.is_some());
        assert_eq!(lock.wrapped.len(), crypt::WRAPPED);
        assert_eq!(key(root).unwrap().bytes(), data.bytes());
        assert_eq!(
            check_list(root, "checksums.sha256", sums.as_bytes()),
            ListCheck::Signed
        );
    }

    #[test]
    fn a_change_to_an_old_file_whose_lists_cannot_be_signed_keeps_it_old_and_unsigned() {
        use crate::password::SIGNED_LISTS;
        let root = Folder::new();
        let root = root.path();
        let data = save_old(root, "pw", None);
        fs::create_dir(root.join(SIGNED_LISTS)).unwrap();
        unlock(root, "pw").unwrap();

        set_pending(root, Some(Pending::Remove)).unwrap();

        let lock = lock_of(root).unwrap().unwrap();
        assert!(lock.sig.is_none());
        assert_eq!(lock.wrapped.len(), crypt::WRAPPED_OLD);
        assert_eq!(lock.pending, Some(Pending::Remove));
        assert_eq!(key(root).unwrap().bytes(), data.bytes());
        forget(root);
        fs::remove_dir(root.join(SIGNED_LISTS)).unwrap();
        unlock(root, "pw").unwrap();
        let lock = lock_of(root).unwrap().unwrap();
        assert!(lock.sig.is_some());
        assert_eq!(lock.wrapped.len(), crypt::WRAPPED);
        assert_eq!(lock.pending, Some(Pending::Remove));
        assert_eq!(key(root).unwrap().bytes(), data.bytes());
    }

    #[test]
    fn a_failed_set_password_leaves_no_password_and_no_signature() {
        use crate::password::SIGNED_LISTS;
        for step in [
            crate::disk::WriteStep::Reserve,
            crate::disk::WriteStep::Write,
            crate::disk::WriteStep::Sync,
            crate::disk::WriteStep::Rename,
        ] {
            let root = Folder::new();
            let root = root.path();
            crate::disk::fail_writes_at(Some(step));
            let out = set_password(root, "pw", Scope::All);
            crate::disk::fail_writes_at(None);

            assert!(out.is_err(), "{step:?}");
            assert!(!has_password(root), "{step:?}");
            assert!(!root.join(SIGNED_LISTS).exists(), "{step:?}");
            assert!(key(root).is_none(), "{step:?}");

            set_password(root, "pw", Scope::All).unwrap();
            assert!(lock_of(root).unwrap().unwrap().sig.is_some(), "{step:?}");
        }
    }

    #[test]
    fn a_first_unlock_whose_signature_write_fails_keeps_the_old_file_unsigned() {
        use crate::password::SIGNED_LISTS;
        for step in [
            crate::disk::WriteStep::Reserve,
            crate::disk::WriteStep::Write,
            crate::disk::WriteStep::Sync,
            crate::disk::WriteStep::Rename,
        ] {
            let root = Folder::new();
            let root = root.path();
            let data = save_old(root, "pw", None);
            let before = fs::read(root.join(LOCK)).unwrap();

            crate::disk::fail_writes_at(Some(step));
            let out = unlock(root, "pw");
            crate::disk::fail_writes_at(None);

            assert!(out.is_ok(), "{step:?}: {out:?}");
            assert_eq!(key(root).unwrap().bytes(), data.bytes(), "{step:?}");
            assert_eq!(fs::read(root.join(LOCK)).unwrap(), before, "{step:?}");
            assert!(!root.join(SIGNED_LISTS).exists(), "{step:?}");
            forget(root);

            unlock(root, "pw").unwrap();
            let lock = lock_of(root).unwrap().unwrap();
            assert!(lock.sig.is_some(), "{step:?}");
            assert_eq!(lock.wrapped.len(), crypt::WRAPPED, "{step:?}");
            assert_eq!(key(root).unwrap().bytes(), data.bytes(), "{step:?}");
        }
    }

    #[test]
    fn set_password_fails_cleanly_when_lists_cannot_be_signed() {
        use crate::password::SIGNED_LISTS;
        let root = Folder::new();
        let root = root.path();
        fs::write(root.join("history"), "not a folder").unwrap();

        let err = set_password(root, "pw", Scope::All).unwrap_err();

        assert!(err.contains("lists could not be signed"), "{err}");
        assert!(!has_password(root));
        assert!(!root.join(SIGNED_LISTS).exists());
        assert!(key(root).is_none());

        fs::remove_file(root.join("history")).unwrap();
        set_password(root, "pw", Scope::All).unwrap();
        assert!(has_password(root) && key(root).is_some());
    }

    #[test]
    fn set_password_cut_off_while_saving_leaves_no_password_or_signatures() {
        use crate::disk::{After, cut_off};
        use crate::password::SIGNED_LISTS;
        for n in [5, 9] {
            let root = Folder::new();
            let root = root.path();
            let (out, cut) = cut_off(n, After::Works, || set_password(root, "pw", Scope::All));

            assert!(cut && out.is_err(), "step {n}: {out:?}");
            assert!(!has_password(root), "step {n}");
            assert!(!root.join(SIGNED_LISTS).exists(), "step {n}");
            assert!(key(root).is_none(), "step {n}");

            set_password(root, "pw", Scope::All).unwrap();
        }
    }

    #[test]
    fn a_failed_cleanup_leaves_an_orphan_signature_that_is_not_taken_as_signed() {
        use crate::disk::{After, cut_off};
        use crate::password::{ListCheck, SIGNED_LISTS, check_list};
        let root = Folder::new();
        let root = root.path();
        let (out, cut) = cut_off(5, After::Fails, || set_password(root, "pw", Scope::All));

        assert!(cut && out.is_err(), "{out:?}");
        assert!(!has_password(root));
        assert!(root.join(SIGNED_LISTS).exists());
        assert_eq!(
            check_list(root, "checksums.sha256", b""),
            ListCheck::Unsigned
        );

        set_password(root, "pw", Scope::All).unwrap();
        assert!(lock_of(root).unwrap().unwrap().sig.is_some());
    }

    #[test]
    fn a_signed_file_does_not_get_its_missing_list_signature_back() {
        use crate::password::{ListCheck, SIGNED_LISTS, check_list};
        let root = Folder::new();
        let root = root.path();
        set_password(root, "pw", Scope::All).unwrap();
        fs::remove_file(root.join(SIGNED_LISTS)).unwrap();
        forget(root);

        unlock(root, "pw").unwrap();

        assert!(!root.join(SIGNED_LISTS).exists());
        assert_eq!(
            check_list(root, "checksums.sha256", b""),
            ListCheck::Changed
        );
    }

    #[test]
    fn an_old_file_opened_by_password_is_signed_once_a_new_recovery_key_is_made() {
        let root = Folder::new();
        let root = root.path();
        let data = save_old(root, "pw", Some(&[5u8; 20]));
        unlock(root, "pw").unwrap();
        assert_eq!(
            to_finish_signing(root),
            Some("Make a new recovery key to finish protecting this backup.")
        );

        let text = make_recovery(root).unwrap();

        let lock = lock_of(root).unwrap().unwrap();
        assert!(lock.sig.is_some() && !lock.holds_old());
        assert_eq!(to_finish_signing(root), None);
        forget(root);
        unlock(root, "pw").unwrap();
        assert_eq!(key(root).unwrap().bytes(), data.bytes());
        forget(root);
        unlock_with_recovery(root, &text).unwrap();
        assert_eq!(key(root).unwrap().bytes(), data.bytes());
    }

    #[test]
    fn an_old_file_opened_by_its_recovery_key_is_signed_once_the_password_is_changed() {
        let root = Folder::new();
        let root = root.path();
        let bytes = [5u8; 20];
        let data = save_old(root, "pw", Some(&bytes));
        unlock_with_recovery(root, &recovery_text(&bytes)).unwrap();
        assert_eq!(
            to_finish_signing(root),
            Some("Change the password to finish protecting this backup.")
        );

        change_password(root, "new pw").unwrap();

        let lock = lock_of(root).unwrap().unwrap();
        assert!(lock.sig.is_some() && !lock.holds_old());
        forget(root);
        unlock(root, "new pw").unwrap();
        assert_eq!(key(root).unwrap().bytes(), data.bytes());
        forget(root);
        unlock_with_recovery(root, &recovery_text(&bytes)).unwrap();
        assert_eq!(key(root).unwrap().bytes(), data.bytes());
    }

    #[test]
    fn another_change_to_an_old_file_opened_by_password_keeps_it_all_of_a_kind() {
        let root = Folder::new();
        let root = root.path();
        let bytes = [5u8; 20];
        let data = save_old(root, "pw", Some(&bytes));
        unlock(root, "pw").unwrap();

        set_scope(root, Scope::Data).unwrap();

        let lock = lock_of(root).unwrap().unwrap();
        assert!(lock.sig.is_none());
        assert_eq!(lock.wrapped.len(), crypt::WRAPPED_OLD);
        forget(root);
        unlock(root, "pw").unwrap();
        assert_eq!(key(root).unwrap().bytes(), data.bytes());
        forget(root);
        unlock_with_recovery(root, &recovery_text(&bytes)).unwrap();
        assert_eq!(key(root).unwrap().bytes(), data.bytes());
    }

    #[test]
    fn an_old_file_with_a_recovery_key_is_not_half_signed() {
        let root = Folder::new();
        let root = root.path();
        let bytes = [5u8; 20];
        let data = save_old(root, "pw", Some(&bytes));
        let before = fs::read(root.join(LOCK)).unwrap();

        // Each key opens it, but the other one, never typed, cannot be sealed anew: a signature
        // beside it would come off with that key, so the file is left as it was.
        unlock_with_recovery(root, &recovery_text(&bytes)).unwrap();
        assert_eq!(key(root).unwrap().bytes(), data.bytes());
        assert_eq!(fs::read(root.join(LOCK)).unwrap(), before);
        forget(root);
        unlock(root, "pw").unwrap();
        assert_eq!(key(root).unwrap().bytes(), data.bytes());
        assert_eq!(fs::read(root.join(LOCK)).unwrap(), before);
    }

    #[test]
    fn a_new_password_for_an_old_file_with_a_recovery_key_keeps_it_all_of_a_kind() {
        let root = Folder::new();
        let root = root.path();
        let bytes = [5u8; 20];
        let data = save_old(root, "pw", Some(&bytes));
        unlock(root, "pw").unwrap();

        change_password(root, "new pw").unwrap();

        let lock = lock_of(root).unwrap().unwrap();
        assert!(lock.sig.is_none());
        assert_eq!(lock.wrapped.len(), crypt::WRAPPED_OLD);
        forget(root);
        unlock(root, "new pw").unwrap();
        assert_eq!(key(root).unwrap().bytes(), data.bytes());
        forget(root);
        unlock_with_recovery(root, &recovery_text(&bytes)).unwrap();
        assert_eq!(key(root).unwrap().bytes(), data.bytes());
    }

    #[test]
    fn a_new_recovery_key_for_an_old_file_keeps_it_all_of_a_kind() {
        let root = Folder::new();
        let root = root.path();
        let data = save_old(root, "pw", Some(&[5u8; 20]));
        unlock_with_recovery(root, &recovery_text(&[5u8; 20])).unwrap();

        let text = make_recovery(root).unwrap();

        let lock = lock_of(root).unwrap().unwrap();
        assert!(lock.sig.is_none());
        assert_eq!(
            lock.recovery.as_ref().map(Vec::len),
            Some(crypt::WRAPPED_OLD)
        );
        forget(root);
        unlock_with_recovery(root, &text).unwrap();
        assert_eq!(key(root).unwrap().bytes(), data.bytes());
        forget(root);
        unlock(root, "pw").unwrap();
        assert_eq!(key(root).unwrap().bytes(), data.bytes());
    }

    #[test]
    fn a_same_size_change_with_the_old_time_put_back_is_refused() {
        let root = Folder::new();
        let root = root.path();
        set_password(root, "pw", Scope::All).unwrap();
        let text = make_recovery(root).unwrap();
        forget(root);
        lock_of(root).unwrap();
        let main = root.join(LOCK);
        let before = fs::metadata(&main).unwrap();

        // "all" and "data" have the same length, so only the contents tell the files apart.
        edit(root, |v| {
            v.insert("scope".into(), "data".into());
        });
        fs::File::options()
            .write(true)
            .open(&main)
            .unwrap()
            .set_modified(before.modified().unwrap())
            .unwrap();
        assert_eq!(fs::metadata(&main).unwrap().len(), before.len());

        assert_eq!(unlock(root, "pw"), Err(CHANGED.into()));
        assert_eq!(unlock_with_recovery(root, &text), Err(CHANGED.into()));
        assert!(key(root).is_none());
    }

    #[test]
    fn a_change_made_by_hand_while_unlocked_stops_files_going_plain() {
        let root = Folder::new();
        let root = root.path();
        set_password(root, "pw", Scope::All).unwrap();
        edit(root, |v| {
            v.insert("scope".into(), "data".into());
        });
        let lock = lock_of(root).unwrap().unwrap();

        let saved = fs::read_to_string(root.join(LOCK)).unwrap();
        assert_eq!(lock.scope, Scope::Data, "{saved}");
        assert!(key(root).is_none());
        assert!(changed_since_unlock(&lock));
        let e = crate::store::seal_in(root, &root.join("files/DCIM/a.jpg")).unwrap_err();
        assert_eq!(e.to_string(), CHANGED);
    }

    #[test]
    fn an_unfinished_removal_written_in_by_hand_is_refused() {
        let root = Folder::new();
        let root = root.path();
        set_password(root, "pw", Scope::All).unwrap();
        forget(root);
        edit(root, |v| {
            v.insert("unfinished".into(), "remove".into());
        });

        assert_eq!(unlock(root, "pw"), Err(CHANGED.into()));
    }

    #[test]
    fn a_signature_taken_off_is_found_out() {
        let root = Folder::new();
        let root = root.path();
        set_password(root, "pw", Scope::All).unwrap();
        forget(root);
        edit(root, |v| {
            v.insert("version".into(), 1.into());
            v.remove("sig");
            v.insert("scope".into(), "data".into());
        });
        assert_eq!(unlock(root, "pw"), Err(CHANGED.into()));

        // Taking the first byte off the key as well, to pass it for one sealed the old way.
        edit(root, |v| {
            let key = v["key"].as_str().unwrap()[2..].to_string();
            v.insert("key".into(), key.into());
        });
        assert_eq!(unlock(root, "pw"), Err(CHANGED.into()));
    }

    #[test]
    fn a_signed_file_is_not_changed_while_locked() {
        let root = Folder::new();
        let root = root.path();
        set_password(root, "pw", Scope::All).unwrap();
        forget(root);
        let before = fs::read(root.join(LOCK)).unwrap();

        assert_eq!(
            set_scope(root, Scope::Data),
            Err("Unlock the backup first.".into())
        );
        assert_eq!(fs::read(root.join(LOCK)).unwrap(), before);
    }

    #[test]
    fn an_old_unsigned_file_is_not_changed_while_locked() {
        let root = Folder::new();
        let root = root.path();
        save_old(root, "pw", None);
        let before = fs::read(root.join(LOCK)).unwrap();

        assert_eq!(
            set_scope(root, Scope::Data),
            Err("Unlock the backup first.".into())
        );
        assert_eq!(
            set_pending(root, Some(Pending::Remove)),
            Err("Unlock the backup first.".into())
        );
        assert_eq!(fs::read(root.join(LOCK)).unwrap(), before);
    }

    #[test]
    fn another_backup_given_the_same_id_does_not_use_its_key() {
        let (a, b) = (Folder::new(), Folder::new());
        set_password(a.path(), "pw a", Scope::All).unwrap();
        set_password(b.path(), "pw b", Scope::All).unwrap();
        forget(b.path());
        let id = lock_of(a.path()).unwrap().unwrap().id;
        edit(b.path(), |v| {
            v.insert("id".into(), id.into());
        });

        assert!(key(a.path()).is_some());
        assert!(key(b.path()).is_none());
        assert_eq!(unlock(b.path(), "pw b"), Err(CHANGED.into()));
    }

    #[test]
    fn a_second_password_is_refused() {
        let root = Folder::new();
        set_password(root.path(), "pw", Scope::Data).unwrap();
        assert!(set_password(root.path(), "again", Scope::Data).is_err());
    }

    #[test]
    fn a_new_password_is_refused_while_sealed_files_have_no_password_file() {
        let root = Folder::new();
        fs::create_dir_all(root.path().join("data")).unwrap();
        fs::write(root.path().join("data/sms.txt.pbenc"), "sealed").unwrap();
        let err = set_password(root.path(), "pw", Scope::Data).unwrap_err();
        assert!(err.contains("is gone"), "{err}");
        assert!(!has_password(root.path()));
    }

    #[test]
    fn a_folder_that_cannot_be_read_refuses_a_new_password() {
        let walk = |kind: std::io::ErrorKind| crate::disk::Walk {
            errors: vec![("C:/backup/data".into(), kind.into())],
            ..Default::default()
        };

        let err = no_sealed_files(&walk(std::io::ErrorKind::PermissionDenied)).unwrap_err();

        assert!(err.contains("C:/backup/data"), "{err}");
        // A folder that is not there holds nothing: a new backup has no folder yet.
        assert_eq!(no_sealed_files(&walk(std::io::ErrorKind::NotFound)), Ok(()));
    }

    #[test]
    fn changing_the_password_keeps_the_data_key() {
        let root = Folder::new();
        let root = root.path();
        set_password(root, "old", Scope::All).unwrap();
        let data = key(root).unwrap();
        change_password(root, "new").unwrap();
        forget(root);
        assert!(unlock(root, "old").is_err());
        unlock(root, "new").unwrap();
        assert_eq!(key(root).unwrap().bytes(), data.bytes());
        assert_eq!(lock_of(root).unwrap().unwrap().scope, Scope::All);
    }

    #[test]
    fn a_new_password_after_removing_the_old_one_uses_a_new_key() {
        let root = Folder::new();
        let root = root.path();
        set_password(root, "old", Scope::Data).unwrap();
        let before = key(root).unwrap();
        drop_password(root).unwrap();

        set_password(root, "new", Scope::Data).unwrap();

        assert_ne!(key(root).unwrap().bytes(), before.bytes());
    }

    #[test]
    fn a_change_saved_by_another_program_is_not_undone() {
        let root = Folder::new();
        let root = root.path();
        set_password(root, "pw", Scope::Data).unwrap();
        let when = fs::metadata(root.join(LOCK)).unwrap().modified().unwrap();
        // Another copy of the app saves a change of the same size within the same second.
        let other = save_same_size_edit(root, when);

        make_recovery(root).unwrap();

        assert_eq!(lock_of(root).unwrap().unwrap().salt, other.salt);
    }

    #[test]
    fn a_change_saved_again_within_the_same_step_is_seen_by_the_next_read() {
        let root = Folder::new();
        let root = root.path();
        set_password(root, "pw", Scope::Data).unwrap();
        let main = root.join(LOCK);
        fs::File::options()
            .write(true)
            .open(&main)
            .unwrap()
            .set_modified(SystemTime::now() + std::time::Duration::from_secs(60))
            .unwrap();
        let when = fs::metadata(&main).unwrap().modified().unwrap();
        let before = lock_of(root).unwrap().unwrap().salt.clone();
        // Another program saves a change of the same size and puts the time back, as a FAT
        // drive does for a save within the same 2-second step.
        let other = save_same_size_edit(root, when);

        let seen = lock_of(root).unwrap().unwrap();
        assert_ne!(seen.salt, before);
        assert_eq!(seen.salt, other.salt);
    }

    #[test]
    fn recovery_key_opens_the_backup_and_survives_a_password_change() {
        let root = Folder::new();
        let root = root.path();
        set_password(root, "pw", Scope::Data).unwrap();
        assert!(!has_recovery(root));
        let data = key(root).unwrap();
        let text = make_recovery(root).unwrap();
        assert!(has_recovery(root));
        assert!(
            !fs::read_to_string(root.join(LOCK))
                .unwrap()
                .contains(text.as_str())
        );
        change_password(root, "new password").unwrap();
        forget(root);

        let typed = text.replace('O', "0").to_lowercase().replace('-', " ");
        unlock_with_recovery(root, &typed).unwrap();

        assert_eq!(key(root).unwrap().bytes(), data.bytes());
    }

    #[test]
    fn a_wrong_recovery_key_is_refused() {
        let root = Folder::new();
        let root = root.path();
        set_password(root, "pw", Scope::Data).unwrap();
        let text = make_recovery(root).unwrap();
        forget(root);
        let mut wrong = text.clone();
        wrong.replace_range(0..1, if text.starts_with('A') { "B" } else { "A" });
        assert_eq!(
            unlock_with_recovery(root, &wrong),
            Err("That recovery key does not open this backup.".into())
        );
        assert!(unlock_with_recovery(root, "ABCD").is_err());
    }

    #[test]
    fn a_new_recovery_key_replaces_the_old_one() {
        let root = Folder::new();
        let root = root.path();
        set_password(root, "pw", Scope::Data).unwrap();
        let old = make_recovery(root).unwrap();
        let newer = make_recovery(root).unwrap();
        forget(root);
        assert!(unlock_with_recovery(root, &old).is_err());
        unlock_with_recovery(root, &newer).unwrap();
    }

    #[test]
    fn recovery_text_round_trips() {
        for bytes in [[0u8; 20], [255; 20], crypt::random()] {
            let text = recovery_text(&bytes);
            assert_eq!((text.len(), text.matches('-').count()), (39, 7));
            assert_eq!(recovery_bytes(&text).as_deref(), Some(&bytes));
        }
        assert_eq!(
            *recovery_text(&[0; 20]),
            "AAAA-AAAA-AAAA-AAAA-AAAA-AAAA-AAAA-AAAA"
        );
    }

    #[test]
    fn a_recovery_key_with_a_letter_too_many_or_too_few_is_refused() {
        let text = recovery_text(&[7; 20]);
        assert!(recovery_bytes(&format!("{}A", *text)).is_none());
        assert!(recovery_bytes(&text[..text.len() - 1]).is_none());
    }

    #[test]
    fn unlocked_key_follows_a_renamed_backup() {
        let parent = tempfile::tempdir().unwrap();
        let (root, moved) = (parent.path().join("a"), parent.path().join("b"));
        set_password(&root, "pw", Scope::Data).unwrap();
        fs::rename(&root, &moved).unwrap();
        assert!(key(&moved).is_some());
        forget(&moved);
    }

    #[test]
    fn json_round_trips() {
        assert_eq!(Lock::from_json(&sample().to_json()).unwrap(), sample());
    }

    #[test]
    fn damaged_json_is_refused() {
        let good = sample().to_json();
        for bad in [
            "{}".to_string(),
            good.replace("\"all\"", "\"some\""),
            good.replace(&hex(&[1; 16]), "0x"),
            good.replace(&hex(&[1; 16]), "01020304"),
            good.replace("\"m\": 8", "\"m\": 2147483648"),
            good.replace("\"t\": 1", "\"t\": 0"),
            good.replace("\"t\": 1", "\"t\": 1000000"),
            good.replace(&hex(&[255; crypt::WRAPPED]), "ffff"),
            good.replace("\"remove\"", "\"rotate\""),
            good.replace("\"remove\"", "1"),
            good.replace("\"id\": \"ab\"", "\"id\": \"\""),
        ] {
            assert!(Lock::from_json(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn an_unreadable_password_file_counts_as_locked() {
        let root = Folder::new();
        fs::write(root.path().join(LOCK), "not json").unwrap();
        assert!(has_password(root.path()) && locked(root.path()));
        assert!(lock_of(root.path()).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_that_cannot_be_looked_in_counts_as_having_a_password() {
        use std::os::unix::fs::PermissionsExt;
        let root = Folder::new();
        let root = root.path();
        fs::set_permissions(root, fs::Permissions::from_mode(0o000)).unwrap();
        if fs::metadata(root.join(LOCK)).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) {
            fs::set_permissions(root, fs::Permissions::from_mode(0o755)).unwrap();
            eprintln!("this user looks in any folder: nothing checked");
            return;
        }

        let found = has_password(root);

        fs::set_permissions(root, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(found);
    }

    #[test]
    fn the_second_copy_opens_a_backup_whose_password_file_is_damaged() {
        let root = Folder::new();
        let root = root.path();
        set_password(root, "pw", Scope::All).unwrap();
        forget(root);
        fs::write(root.join(LOCK), "").unwrap();

        unlock(root, "pw").unwrap();

        assert_eq!(lock_of(root).unwrap().unwrap().scope, Scope::All);
    }

    #[test]
    fn the_second_copy_answers_when_the_password_file_is_missing() {
        let root = Folder::new();
        let root = root.path();
        set_password(root, "pw", Scope::Data).unwrap();
        fs::remove_file(root.join(LOCK)).unwrap();
        assert!(has_password(root));
        assert!(lock_of(root).unwrap().is_some());
    }

    #[test]
    fn a_failed_save_changes_nothing() {
        let root = Folder::new();
        let root = root.path();
        set_password(root, "pw", Scope::Data).unwrap();
        let read = || {
            (
                fs::read_to_string(root.join(LOCK)).unwrap(),
                fs::read_to_string(root.join(LOCK_COPY)).unwrap(),
            )
        };
        let before = read();
        let mut changed = lock_of(root).unwrap().unwrap();
        changed.scope = Scope::All;
        // Each of the two writes fails in turn.
        for fails in [LOCK, LOCK_COPY] {
            let write = |path: &Path, bytes: &[u8]| {
                if path.ends_with(fails) {
                    Err(std::io::Error::other("full"))
                } else {
                    write_whole(path, bytes)
                }
            };

            assert!(save_with(root, &changed, write).is_err());

            assert_eq!(read(), before, "{fails} failed");
        }
    }

    #[test]
    fn every_save_leaves_both_copies_alike_and_no_side_files() {
        let root = Folder::new();
        let root = root.path();
        set_password(root, "pw", Scope::Data).unwrap();
        set_scope(root, Scope::All).unwrap();
        assert_eq!(
            fs::read(root.join(LOCK)).unwrap(),
            fs::read(root.join(LOCK_COPY)).unwrap()
        );
        // With the signature of the empty checksum list a backup with no files yet stands for.
        assert_eq!(fs::read_dir(root).unwrap().count(), 3);
    }

    #[test]
    fn a_change_is_seen_through_another_spelling_of_the_folder() {
        let root = Folder::new();
        let root = root.path();
        set_password(root, "pw", Scope::Data).unwrap();
        fs::create_dir(root.join("d")).unwrap();
        let other = root.join("d").join("..");
        let before = lock_of(&other).unwrap().unwrap();
        let time = fs::metadata(root.join(LOCK)).unwrap().modified().unwrap();

        change_password(root, "pw2").unwrap();
        // The same size and time: only the cache can tell.
        fs::File::options()
            .write(true)
            .open(root.join(LOCK))
            .unwrap()
            .set_modified(time)
            .unwrap();

        assert_ne!(lock_of(&other).unwrap().unwrap().salt, before.salt);
    }

    #[test]
    fn a_change_is_seen_at_once_by_the_next_read() {
        let root = Folder::new();
        let root = root.path();
        set_password(root, "pw", Scope::Data).unwrap();
        assert_eq!(lock_of(root).unwrap().unwrap().pending, None);
        set_pending(root, Some(Pending::Protect)).unwrap();
        assert_eq!(
            lock_of(root).unwrap().unwrap().pending,
            Some(Pending::Protect)
        );
        set_pending(root, Some(Pending::Remove)).unwrap();
        assert_eq!(
            lock_of(root).unwrap().unwrap().pending,
            Some(Pending::Remove)
        );
    }

    #[test]
    fn dropping_the_password_removes_both_copies() {
        let root = Folder::new();
        set_password(root.path(), "pw", Scope::Data).unwrap();
        drop_password(root.path()).unwrap();
        assert!(!has_password(root.path()));
        assert_eq!(lock_of(root.path()), Ok(None));
    }
}
