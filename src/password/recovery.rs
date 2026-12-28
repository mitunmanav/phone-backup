//! A backup's recovery key: 32 letters and digits that open it in place of the password,
//! made once and shown once.

use crate::password::crypt::{self, Key};
use crate::password::lock::{hold_unlocked, lock_of, read_through, sign_old, unlocked, update};
use std::path::Path;
use zeroize::{Zeroize, Zeroizing};

const BASE32: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

const RECOVERY_INFO: &[u8] = b"phone-backup recovery key v1";

/// Letters and digits in a recovery key: 20 bytes, 5 bits each.
const RECOVERY_LEN: usize = 32;

/// The key a recovery key's 20 bytes give. They are random, so no slow Argon2id is needed.
pub(super) fn recovery_key(bytes: &[u8]) -> Key {
    let mut k = Zeroizing::new([0; 32]);
    #[expect(clippy::expect_used, reason = "32 bytes is a valid HKDF length")]
    hkdf::Hkdf::<sha2::Sha256>::new(None, bytes)
        .expand(RECOVERY_INFO, k.as_mut_slice())
        .expect("32 bytes is a valid HKDF length");
    Key::from_bytes(*k)
}

/// Letters and digits in a recovery key as it is shown: 32, with a dash after each four.
const SHOWN_LEN: usize = RECOVERY_LEN + RECOVERY_LEN / 4 - 1;

/// 20 bytes as 32 letters and digits in groups of four: "ABCD-EFGH-…". Made at its full size
/// at once, so no shorter copy is left behind in memory, and wiped when dropped.
pub(super) fn recovery_text(bytes: &[u8; 20]) -> Zeroizing<String> {
    let mut bits = 0u64;
    let (mut n, mut out) = (0, Zeroizing::new(String::with_capacity(SHOWN_LEN)));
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
    // The bits shifted through hold the key too.
    bits.zeroize();
    out
}

/// Reads a typed recovery key: exactly 32 letters and digits. Spaces, dashes and letter case
/// do not matter, and 0, 1 and 8 are read as the letters O, I and B they look like. Read
/// straight from `text`, so no copy of the key is kept on the way.
pub(super) fn recovery_bytes(text: &str) -> Option<Zeroizing<[u8; 20]>> {
    let symbols = || text.chars().filter(|c| !c.is_whitespace() && *c != '-');
    if symbols().count() != RECOVERY_LEN {
        return None;
    }
    let mut bits = 0u64;
    let mut n = 0;
    let mut out = Zeroizing::new([0u8; 20]);
    let mut at = 0;
    for c in symbols() {
        let c = match c.to_ascii_uppercase() {
            '0' => 'O',
            '1' => 'I',
            '8' => 'B',
            c => c,
        };
        let Some(v) = BASE32.iter().position(|&b| b as char == c) else {
            bits.zeroize();
            return None;
        };
        bits = (bits << 5) | v as u64;
        n += 5;
        if n >= 8 {
            n -= 8;
            out[at] = (bits >> n) as u8;
            at += 1;
        }
    }
    // The bits shifted through hold the key too.
    bits.zeroize();
    Some(out)
}

/// Makes a new recovery key for an unlocked backup and returns it to show once. A key made
/// before stops working.
pub fn make_recovery(root: &Path) -> Result<Zeroizing<String>, String> {
    update(root, |lock, data, keep_old| {
        let bytes = Zeroizing::new(crypt::random::<20>());
        lock.recovery =
            Some(lock.seal(&recovery_key(&*bytes), data, Some(&lock.wrapped), keep_old));
        Ok(recovery_text(&bytes))
    })
}

/// True when the backup has a recovery key.
pub fn has_recovery(root: &Path) -> bool {
    lock_of(root).is_ok_and(|l| l.is_some_and(|l| l.recovery.is_some()))
}

/// Unlocks the backup for this session with its recovery key instead of the password. Like
/// `unlock`, it reads the password file from the drive, never the cache.
pub fn unlock_with_recovery(root: &Path, text: &str) -> Result<(), String> {
    let lock = read_through(root, false)?.ok_or("This backup has no password.")?;
    let wrapped = lock
        .recovery
        .as_ref()
        .ok_or("This backup has no recovery key.")?;
    let bytes = recovery_bytes(text).ok_or("A recovery key has 32 letters and digits.")?;
    let with = recovery_key(&*bytes);
    let (data, _) = lock.open(
        &with,
        wrapped,
        "That recovery key does not open this backup.",
    )?;
    hold_unlocked(&lock, &with, &data);
    let signed = sign_old(root, &lock, &with, &data, |l| l.recovery.as_mut());
    unlocked(lock, with, data, signed);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::password::{Scope, forget, set_password};

    #[test]
    fn a_new_recovery_key_is_wiped_from_memory_when_dropped() {
        let root = tempfile::tempdir().unwrap();
        set_password(root.path(), "pw", Scope::Data).unwrap();

        // The type is the promise: dropping the key wipes it.
        let made: Result<Zeroizing<String>, String> = make_recovery(root.path());
        let text: Zeroizing<String> = recovery_text(&[7; 20]);

        assert_eq!(made.unwrap().len(), 39);
        assert_eq!(text.len(), 39);
        forget(root.path());
    }
}
