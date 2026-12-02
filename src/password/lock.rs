//! A backup's password: `encryption.json` beside `checksums.sha256`, and the keys unlocked in
//! this session. The file holds the Argon2id settings and salt, the data key wrapped by the
//! password's key, what the password protects, and the data key wrapped by the recovery key.
//! It never holds the password or the data key itself.

use crate::password::crypt::{self, Key};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::Mutex;

/// The file that marks a backup as password protected.
pub const LOCK: &str = "encryption.json";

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
    wrapped: Vec<u8>,
    pub scope: Scope,
    /// The data key wrapped by the recovery key's key, when one was made.
    recovery: Option<Vec<u8>>,
    pub pending: Option<Pending>,
}

impl Lock {
    fn to_json(&self) -> String {
        let v = serde_json::json!({
            "version": 1,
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
        });
        serde_json::to_string_pretty(&v).unwrap_or_default() + "\n"
    }

    fn from_json(text: &str) -> Result<Lock, String> {
        let bad = || format!("{LOCK} is damaged or from a newer version of Phone Backup.");
        let v: serde_json::Value = serde_json::from_str(text).map_err(|_| bad())?;
        if v["version"].as_u64() != Some(1) || v["kdf"].as_str() != Some("argon2id") {
            return Err(bad());
        }
        let num = |k: &str| {
            v[k].as_u64()
                .and_then(|n| u32::try_from(n).ok())
                .ok_or_else(bad)
        };
        let bytes = |k: &str| v[k].as_str().and_then(unhex).ok_or_else(bad);
        Ok(Lock {
            id: v["id"].as_str().ok_or_else(bad)?.to_string(),
            salt: bytes("salt")?,
            m: num("m")?,
            t: num("t")?,
            p: num("p")?,
            wrapped: bytes("key")?,
            scope: match v["scope"].as_str() {
                Some("data") => Scope::Data,
                Some("all") => Scope::All,
                _ => return Err(bad()),
            },
            recovery: match &v["recovery"] {
                serde_json::Value::Null => None,
                r => Some(r.as_str().and_then(unhex).ok_or_else(bad)?),
            },
            pending: match v["unfinished"].as_str() {
                Some("protect") => Some(Pending::Protect),
                Some("remove") => Some(Pending::Remove),
                _ => None,
            },
        })
    }
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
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

/// Argon2id settings for new passwords. Tests use tiny ones so they run fast.
fn settings() -> (u32, u32, u32) {
    if cfg!(test) {
        (8, 1, 1)
    } else {
        (crypt::ARGON_M, crypt::ARGON_T, crypt::ARGON_P)
    }
}

/// The keys unlocked in this session, by backup id. Wiped when the app closes.
static KEYS: Mutex<BTreeMap<String, Key>> = Mutex::new(BTreeMap::new());

fn keys() -> std::sync::MutexGuard<'static, BTreeMap<String, Key>> {
    KEYS.lock().unwrap_or_else(|e| e.into_inner())
}

/// The backup's password file, or None when it has no password. Err when the file is there
/// but cannot be read: such a backup must be treated as protected, never written as plain.
pub fn lock_of(root: &Path) -> Result<Option<Lock>, String> {
    match fs::read_to_string(root.join(LOCK)) {
        Ok(text) => Lock::from_json(&text).map(Some),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("Cannot read {LOCK}: {e}")),
    }
}

/// True when the backup has a password, or a password file that cannot be read.
pub fn has_password(root: &Path) -> bool {
    root.join(LOCK).exists()
}

fn save(root: &Path, lock: &Lock) -> Result<(), String> {
    let part = root.join(format!("{LOCK}.part"));
    fs::write(&part, lock.to_json())
        .and_then(|()| fs::rename(&part, root.join(LOCK)))
        .map_err(|e| {
            let _ = fs::remove_file(&part);
            format!("Cannot save {LOCK}: {e}")
        })
}

/// Gives the backup a password: a new data key, wrapped by the password, saved in
/// `encryption.json` and unlocked for this session. Files already in the backup are not
/// changed here.
pub fn set_password(root: &Path, password: &str, scope: Scope) -> Result<(), String> {
    if has_password(root) {
        return Err("This backup already has a password.".into());
    }
    fs::create_dir_all(root).map_err(|e| format!("Cannot create {}: {e}", root.display()))?;
    let (m, t, p) = settings();
    let salt: [u8; 16] = crypt::random();
    let data = Key::random();
    let lock = Lock {
        id: hex(&crypt::random::<16>()),
        salt: salt.to_vec(),
        m,
        t,
        p,
        wrapped: crypt::wrap(&crypt::from_password(password, &salt, m, t, p)?, &data),
        scope,
        recovery: None,
        pending: None,
    };
    save(root, &lock)?;
    keys().insert(lock.id, data);
    Ok(())
}

/// Unlocks the backup for this session. Wrong passwords say so.
pub fn unlock(root: &Path, password: &str) -> Result<(), String> {
    let lock = lock_of(root)?.ok_or("This backup has no password.")?;
    let with = crypt::from_password(password, &lock.salt, lock.m, lock.t, lock.p)?;
    let data =
        crypt::unwrap(&with, &lock.wrapped).ok_or("That password does not open this backup.")?;
    keys().insert(lock.id, data);
    Ok(())
}

const BASE32: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

const RECOVERY_INFO: &[u8] = b"phone-backup recovery key v1";

/// The key a recovery key's 20 bytes give. They are random, so no slow Argon2id is needed.
fn recovery_key(bytes: &[u8]) -> Key {
    let mut k = [0; 32];
    hkdf::Hkdf::<sha2::Sha256>::new(None, bytes)
        .expand(RECOVERY_INFO, &mut k)
        .expect("32 bytes is a valid HKDF length");
    Key::from_bytes(k)
}

/// 20 bytes as 32 letters and digits in groups of four: "ABCD-EFGH-…".
fn recovery_text(bytes: &[u8; 20]) -> String {
    let mut bits = 0u64;
    let (mut n, mut out) = (0, String::new());
    for &b in bytes {
        bits = (bits << 8) | u64::from(b);
        n += 8;
        while n >= 5 {
            n -= 5;
            if out.len() % 5 == 4 {
                out.push('-');
            }
            out.push(BASE32[((bits >> n) & 31) as usize] as char);
        }
    }
    out
}

/// Reads a typed recovery key. Spaces, dashes and letter case do not matter, and 0, 1 and 8
/// are read as the letters O, I and B they look like.
fn recovery_bytes(text: &str) -> Option<[u8; 20]> {
    let mut bits = 0u64;
    let (mut n, mut out) = (0, Vec::new());
    for c in text.chars().filter(|c| !c.is_whitespace() && *c != '-') {
        let c = match c.to_ascii_uppercase() {
            '0' => 'O',
            '1' => 'I',
            '8' => 'B',
            c => c,
        };
        let v = BASE32.iter().position(|&b| b as char == c)? as u64;
        bits = (bits << 5) | v;
        n += 5;
        if n >= 8 {
            n -= 8;
            out.push((bits >> n) as u8);
        }
    }
    out.try_into().ok()
}

/// Makes a new recovery key for an unlocked backup and returns it to show once. A key made
/// before stops working.
pub fn make_recovery(root: &Path) -> Result<String, String> {
    let mut lock = lock_of(root)?.ok_or("This backup has no password.")?;
    let data = key_of(&lock).ok_or("Unlock the backup first.")?;
    let bytes: [u8; 20] = crypt::random();
    lock.recovery = Some(crypt::wrap(&recovery_key(&bytes), &data));
    save(root, &lock)?;
    Ok(recovery_text(&bytes))
}

/// True when the backup has a recovery key.
pub fn has_recovery(root: &Path) -> bool {
    lock_of(root).is_ok_and(|l| l.is_some_and(|l| l.recovery.is_some()))
}

/// Unlocks the backup for this session with its recovery key instead of the password.
pub fn unlock_with_recovery(root: &Path, text: &str) -> Result<(), String> {
    let lock = lock_of(root)?.ok_or("This backup has no password.")?;
    let wrapped = lock
        .recovery
        .as_ref()
        .ok_or("This backup has no recovery key.")?;
    let bytes = recovery_bytes(text).ok_or("A recovery key has 32 letters and digits.")?;
    let data = crypt::unwrap(&recovery_key(&bytes), wrapped)
        .ok_or("That recovery key does not open this backup.")?;
    keys().insert(lock.id, data);
    Ok(())
}

/// Replaces the password of an unlocked backup. Only the small wrapped key changes.
pub fn change_password(root: &Path, password: &str) -> Result<(), String> {
    let mut lock = lock_of(root)?.ok_or("This backup has no password.")?;
    let data = key_of(&lock).ok_or("Unlock the backup first.")?;
    let (m, t, p) = settings();
    let salt: [u8; 16] = crypt::random();
    lock.wrapped = crypt::wrap(&crypt::from_password(password, &salt, m, t, p)?, &data);
    (lock.salt, lock.m, lock.t, lock.p) = (salt.to_vec(), m, t, p);
    save(root, &lock)
}

/// Sets what the password protects. Callers convert the files to match.
pub fn set_scope(root: &Path, scope: Scope) -> Result<(), String> {
    let mut lock = lock_of(root)?.ok_or("This backup has no password.")?;
    lock.scope = scope;
    save(root, &lock)
}

/// Marks a change to the backup's files as started (Some) or finished (None).
pub(crate) fn set_pending(root: &Path, pending: Option<Pending>) -> Result<(), String> {
    let mut lock = lock_of(root)?.ok_or("This backup has no password.")?;
    lock.pending = pending;
    save(root, &lock)
}

/// Removes the password file. Callers first open every protected file.
pub(crate) fn drop_password(root: &Path) -> Result<(), String> {
    if let Ok(Some(lock)) = lock_of(root) {
        keys().remove(&lock.id);
    }
    match fs::remove_file(root.join(LOCK)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(format!("Cannot remove {LOCK}: {e}"))
        }
        _ => Ok(()),
    }
}

pub fn key_of(lock: &Lock) -> Option<Key> {
    keys().get(&lock.id).cloned()
}

/// The backup's data key, when it has a password and is unlocked in this session.
pub fn key(root: &Path) -> Option<Key> {
    key_of(&lock_of(root).ok()??)
}

/// True when the backup has a password that was not entered in this session.
pub fn locked(root: &Path) -> bool {
    has_password(root) && key(root).is_none()
}

/// Forgets the backup's key, so the password is asked again.
pub fn forget(root: &Path) {
    if let Ok(Some(lock)) = lock_of(root) {
        keys().remove(&lock.id);
    }
}

/// Forgets every unlocked key; they are wiped from memory.
pub fn forget_keys() {
    keys().clear();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("pb-lock-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn password_unlocks_and_wrong_password_does_not() {
        let root = dir("unlock");
        assert!(!has_password(&root) && !locked(&root));
        set_password(&root, "pw one", Scope::Data).unwrap();
        let data = key(&root).unwrap();
        assert!(set_password(&root, "again", Scope::Data).is_err());
        let text = fs::read_to_string(root.join(LOCK)).unwrap();
        assert!(!text.contains("pw one"));
        assert!(!text.contains(&hex(data.bytes())));

        forget(&root);
        assert!(locked(&root));
        assert_eq!(
            unlock(&root, "pw two"),
            Err("That password does not open this backup.".into())
        );
        unlock(&root, "pw one").unwrap();
        assert_eq!(key(&root).unwrap().bytes(), data.bytes());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn changing_the_password_keeps_the_data_key() {
        let root = dir("change");
        set_password(&root, "old", Scope::All).unwrap();
        let data = key(&root).unwrap();
        change_password(&root, "new").unwrap();
        forget(&root);
        assert!(unlock(&root, "old").is_err());
        unlock(&root, "new").unwrap();
        assert_eq!(key(&root).unwrap().bytes(), data.bytes());
        assert_eq!(lock_of(&root).unwrap().unwrap().scope, Scope::All);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn recovery_key_opens_the_backup_and_survives_a_password_change() {
        let root = dir("recovery");
        set_password(&root, "pw", Scope::Data).unwrap();
        assert!(!has_recovery(&root));
        let data = key(&root).unwrap();
        let text = make_recovery(&root).unwrap();
        assert!(has_recovery(&root));
        assert_eq!(text.len(), 39);
        assert_eq!(text.matches('-').count(), 7);
        assert!(!fs::read_to_string(root.join(LOCK)).unwrap().contains(&text));
        change_password(&root, "new password").unwrap();

        forget(&root);
        let typed = text.replace('O', "0").to_lowercase().replace('-', " ");
        unlock_with_recovery(&root, &typed).unwrap();
        assert_eq!(key(&root).unwrap().bytes(), data.bytes());
        forget(&root);
        let mut wrong = text.clone();
        wrong.replace_range(0..1, if text.starts_with('A') { "B" } else { "A" });
        assert_eq!(
            unlock_with_recovery(&root, &wrong),
            Err("That recovery key does not open this backup.".into())
        );
        assert!(unlock_with_recovery(&root, "ABCD").is_err());
        // A new key replaces the old one.
        unlock(&root, "new password").unwrap();
        let newer = make_recovery(&root).unwrap();
        forget(&root);
        assert!(unlock_with_recovery(&root, &text).is_err());
        unlock_with_recovery(&root, &newer).unwrap();
        forget(&root);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn recovery_text_round_trips() {
        for bytes in [[0u8; 20], [255; 20], crypt::random()] {
            assert_eq!(recovery_bytes(&recovery_text(&bytes)), Some(bytes));
        }
        assert_eq!(
            recovery_text(&[0; 20]),
            "AAAA-AAAA-AAAA-AAAA-AAAA-AAAA-AAAA-AAAA"
        );
    }

    #[test]
    fn unlocked_key_follows_a_renamed_backup() {
        let root = dir("rename");
        set_password(&root, "pw", Scope::Data).unwrap();
        let moved = root.with_file_name(format!("pb-lock-moved-{}", std::process::id()));
        let _ = fs::remove_dir_all(&moved);
        fs::rename(&root, &moved).unwrap();
        assert!(key(&moved).is_some());
        let _ = fs::remove_dir_all(&moved);
    }

    #[test]
    fn json_round_trips_and_damage_is_refused() {
        let lock = Lock {
            id: "ab".into(),
            salt: vec![1, 2],
            m: 8,
            t: 1,
            p: 1,
            wrapped: vec![255, 0],
            scope: Scope::All,
            recovery: Some(vec![9]),
            pending: Some(Pending::Remove),
        };
        assert_eq!(Lock::from_json(&lock.to_json()).unwrap(), lock);
        assert!(Lock::from_json("{}").is_err());
        assert!(Lock::from_json(&lock.to_json().replace("\"all\"", "\"some\"")).is_err());
        assert!(Lock::from_json(&lock.to_json().replace("\"0102\"", "\"0x\"")).is_err());
        let root = dir("damaged");
        fs::write(root.join(LOCK), "not json").unwrap();
        assert!(has_password(&root) && locked(&root));
        assert!(lock_of(&root).is_err());
        let _ = fs::remove_dir_all(&root);
    }
}
