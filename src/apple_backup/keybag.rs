//! The key bag of an encrypted Apple backup (`BackupKeyBag` in `Manifest.plist`): which keys the
//! backup password unlocks. Apple Platform Security, "Keybags for Data Protection".

use super::crypto::{Key, unwrap_key};
use sha1::Sha1;
use sha2::Sha256;
use std::collections::BTreeMap;
use zeroize::Zeroizing;

/// A class key wrapped with the key the backup password gives (`WRAP` bit 2).
const WRAPPED_BY_PASSWORD: u32 = 2;

/// One protection class's key, still wrapped.
#[derive(Default)]
struct ClassKey {
    class: Option<u32>,
    wrap: u32,
    wrapped: Vec<u8>,
}

/// A key bag as read, before the password unlocks it.
#[derive(Default)]
pub(crate) struct Keybag {
    /// The password's first round (iOS 10.2 and later): PBKDF2-SHA256 salt and rounds.
    first_salt: Option<Vec<u8>>,
    first_rounds: Option<u32>,
    /// The second round, PBKDF2-SHA1: salt and rounds.
    salt: Vec<u8>,
    rounds: u32,
    classes: Vec<ClassKey>,
}

/// The class keys the password unlocked, by protection class.
pub(crate) struct ClassKeys(BTreeMap<u32, Zeroizing<Vec<u8>>>);

/// Why a key bag did not unlock.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Unlock {
    WrongPassword,
    Damaged,
}

/// The tag and value of each entry: four letters, a big-endian length, then that many bytes.
fn entries(mut data: &[u8]) -> Option<Vec<([u8; 4], &[u8])>> {
    let mut out = Vec::new();
    while !data.is_empty() {
        let tag: [u8; 4] = data.get(..4)?.try_into().ok()?;
        let len = u32::from_be_bytes(data.get(4..8)?.try_into().ok()?);
        let end = 8usize.checked_add(usize::try_from(len).ok()?)?;
        out.push((tag, data.get(8..end)?));
        data = data.get(end..)?;
    }
    Some(out)
}

fn number(value: &[u8]) -> Option<u32> {
    Some(u32::from_be_bytes(value.try_into().ok()?))
}

impl Keybag {
    /// The key bag in `data`, or None when it is not one.
    pub(crate) fn read(data: &[u8]) -> Option<Keybag> {
        let mut bag = Keybag::default();
        let mut seen_own_uuid = false;
        let mut current: Option<ClassKey> = None;
        for (tag, value) in entries(data)? {
            match &tag {
                b"UUID" if !seen_own_uuid => seen_own_uuid = true,
                b"UUID" => {
                    bag.classes.extend(current.take());
                    current = Some(ClassKey::default());
                }
                b"CLAS" => {
                    if let Some(c) = current.as_mut() {
                        c.class = number(value);
                    }
                }
                b"WRAP" => {
                    if let Some(c) = current.as_mut() {
                        c.wrap = number(value).unwrap_or(0);
                    }
                }
                b"WPKY" => {
                    if let Some(c) = current.as_mut() {
                        c.wrapped = value.to_vec();
                    }
                }
                b"SALT" => bag.salt = value.to_vec(),
                b"ITER" => bag.rounds = number(value)?,
                b"DPSL" => bag.first_salt = Some(value.to_vec()),
                b"DPIC" => bag.first_rounds = Some(number(value)?),
                _ => {}
            }
        }
        bag.classes.extend(current);
        (bag.rounds > 0 && !bag.salt.is_empty() && !bag.classes.is_empty()).then_some(bag)
    }

    /// The class keys `password` unlocks. Every key the password wraps must unwrap: one that
    /// does not means the password is wrong.
    pub(crate) fn unlock(&self, password: &str) -> Result<ClassKeys, Unlock> {
        let mut first: Key = Zeroizing::new([0; 32]);
        let input: &[u8] = match (&self.first_salt, self.first_rounds) {
            (Some(salt), Some(rounds)) if rounds > 0 => {
                pbkdf2::pbkdf2_hmac::<Sha256>(password.as_bytes(), salt, rounds, &mut *first);
                &*first
            }
            _ => password.as_bytes(),
        };
        let mut key: Key = Zeroizing::new([0; 32]);
        pbkdf2::pbkdf2_hmac::<Sha1>(input, &self.salt, self.rounds, &mut *key);
        let mut keys = BTreeMap::new();
        for class in &self.classes {
            let Some(id) = class.class else { continue };
            if class.wrap & WRAPPED_BY_PASSWORD == 0 || class.wrapped.is_empty() {
                continue;
            }
            let Some(unwrapped) = unwrap_key(&*key, &class.wrapped) else {
                return Err(Unlock::WrongPassword);
            };
            keys.insert(id, unwrapped);
        }
        if keys.is_empty() {
            return Err(Unlock::Damaged);
        }
        Ok(ClassKeys(keys))
    }
}

impl ClassKeys {
    /// A file or the manifest's own key, `wrapped` with the key of protection `class`. None
    /// when that class's key is not unlocked or the key does not unwrap.
    pub(crate) fn unwrap(&self, class: u32, wrapped: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
        unwrap_key(self.0.get(&class)?, wrapped)
    }
}

/// The other direction, for tests that build an encrypted backup the way an iPhone does.
#[cfg(test)]
pub(crate) mod make {
    use super::super::crypto::make::wrap_key;
    use sha1::Sha1;
    use sha2::Sha256;

    pub(crate) const SALT: &[u8] = b"salt-of-twenty-b";
    pub(crate) const FIRST_SALT: &[u8] = b"first-salt-twenty-bytes!";

    fn entry(out: &mut Vec<u8>, tag: &[u8; 4], value: &[u8]) {
        out.extend_from_slice(tag);
        out.extend_from_slice(&(value.len() as u32).to_be_bytes());
        out.extend_from_slice(value);
    }

    /// The key the password gives, with a few rounds so tests are quick.
    pub(crate) fn password_key(password: &str) -> [u8; 32] {
        let mut first = [0u8; 32];
        pbkdf2::pbkdf2_hmac::<Sha256>(password.as_bytes(), FIRST_SALT, 3, &mut first);
        let mut key = [0u8; 32];
        pbkdf2::pbkdf2_hmac::<Sha1>(&first, SALT, 2, &mut key);
        key
    }

    /// A key bag whose classes 1 to 4 have the keys `[class; 32]`, wrapped by `password`.
    pub(crate) fn keybag(password: &str) -> Vec<u8> {
        let key = password_key(password);
        let mut out = Vec::new();
        entry(&mut out, b"VERS", &4u32.to_be_bytes());
        entry(&mut out, b"TYPE", &1u32.to_be_bytes());
        entry(&mut out, b"UUID", &[0xAA; 16]);
        entry(&mut out, b"HMCK", &[0; 40]);
        entry(&mut out, b"WRAP", &0u32.to_be_bytes());
        entry(&mut out, b"SALT", SALT);
        entry(&mut out, b"ITER", &2u32.to_be_bytes());
        entry(&mut out, b"DPWT", &1u32.to_be_bytes());
        entry(&mut out, b"DPIC", &3u32.to_be_bytes());
        entry(&mut out, b"DPSL", FIRST_SALT);
        for class in 1u8..=4 {
            entry(&mut out, b"UUID", &[class; 16]);
            entry(&mut out, b"CLAS", &u32::from(class).to_be_bytes());
            entry(&mut out, b"WRAP", &3u32.to_be_bytes());
            entry(&mut out, b"KTYP", &0u32.to_be_bytes());
            entry(&mut out, b"WPKY", &wrap_key(&key, &[class; 32]));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::make::keybag;
    use super::*;
    use crate::apple_backup::crypto::make::wrap_key;

    #[test]
    fn the_right_password_unlocks_every_class() {
        let keys = Keybag::read(&keybag("open sesame"))
            .unwrap()
            .unlock("open sesame")
            .unwrap();
        let file_key = wrap_key(&[3; 32], &[8; 32]);

        assert_eq!(keys.unwrap(3, &file_key).unwrap().as_slice(), [8; 32]);
        assert!(keys.unwrap(9, &file_key).is_none());
    }

    #[test]
    fn a_wrong_password_is_said_as_wrong() {
        let bag = Keybag::read(&keybag("open sesame")).unwrap();

        assert_eq!(
            bag.unlock("open says me").err(),
            Some(Unlock::WrongPassword)
        );
    }

    #[test]
    fn damage_is_not_a_key_bag() {
        let mut bag = keybag("x");
        bag.truncate(bag.len() - 3);

        assert!(Keybag::read(&bag).is_none());
        assert!(Keybag::read(b"nonsense").is_none());
    }
}
