//! Opens a WhatsApp chat backup locked end to end (`.crypt15`) with the user's 64-digit key.
//!
//! The form, as the open-source wa-crypt-tools documents it, written here from that
//! description: the file starts with a protobuf header, its length first as a varint. The
//! header's field 3 holds field 1, the 16-byte IV. The rest is AES-256-GCM: the data, its 16-byte
//! tag, and for a single database a 16-byte checksum after the tag. The AES key is HKDF-SHA256
//! of the 32-byte key, with no salt and the info `backup encryption`. Inside is zlib, and inside
//! that a SQLite database (or a ZIP for backups of several files).

use aes_gcm::AesGcm;
use aes_gcm::aead::array::Array;
use aes_gcm::aead::consts::U16;
use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::aes::Aes256;
use std::io::Read;
use zeroize::Zeroizing;

/// AES-256-GCM with WhatsApp's 16-byte IV.
type Cipher = AesGcm<Aes256, U16>;

/// What the key is turned into before it opens a backup.
const INFO: &[u8] = b"backup encryption";

/// The largest chat database read into memory: past this the backup is refused, not read.
const MOST: u64 = 4 << 30;

/// The user's 64-digit key, as 32 bytes. Never stored and never written anywhere.
pub struct Key(Zeroizing<[u8; 32]>);

impl Key {
    /// The key from the 64 digits (0-9 and a-f) WhatsApp showed, with any spaces or dashes the
    /// user typed between groups.
    pub fn parse(text: &str) -> Result<Key, String> {
        let digits: Zeroizing<Vec<u8>> = Zeroizing::new(
            text.bytes()
                .filter(|b| !b.is_ascii_whitespace() && *b != b'-')
                .collect(),
        );
        if digits.len() != 64 {
            return Err(format!(
                "The key has {} digits; WhatsApp's key has 64.",
                digits.len()
            ));
        }
        let mut key = Zeroizing::new([0u8; 32]);
        for (byte, pair) in key.iter_mut().zip(digits.chunks(2)) {
            let half = |c: u8| (c as char).to_digit(16);
            let (Some(&hi), Some(&lo)) = (pair.first(), pair.get(1)) else {
                return Err("The key has a digit missing.".into());
            };
            match (half(hi), half(lo)) {
                (Some(h), Some(l)) => *byte = (h * 16 + l) as u8,
                _ => {
                    return Err(
                        "The key can hold only the digits 0 to 9 and the letters a to f.".into(),
                    );
                }
            }
        }
        Ok(Key(key))
    }

    /// The AES key this key opens backups with. HKDF gives 32 bytes without fail; `None`
    /// stands for a failure that cannot happen, so no panic is kept in the code.
    fn cipher(&self) -> Option<Cipher> {
        let mut k = Zeroizing::new([0u8; 32]);
        hkdf::Hkdf::<sha2::Sha256>::new(None, self.0.as_slice())
            .expand(INFO, k.as_mut_slice())
            .ok()?;
        Some(Cipher::new((&*k).into()))
    }
}

/// Why a backup did not open.
#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    /// The key is not the one this backup was locked with.
    WrongKey,
    /// Not a backup locked end to end, or one cut short or changed.
    NotReadable(String),
}

impl Refused {
    pub fn words(&self) -> String {
        match self {
            Refused::WrongKey => "This key does not open the chat backup. Check the 64 digits \
                WhatsApp showed when you turned on end-to-end encrypted backup."
                .into(),
            Refused::NotReadable(why) => why.clone(),
        }
    }
}

fn not_readable(why: &str) -> Refused {
    Refused::NotReadable(why.into())
}

/// A varint at the start of `bytes`, and the bytes after it.
fn varint(bytes: &[u8]) -> Option<(u64, &[u8])> {
    let mut value = 0u64;
    for (i, b) in bytes.iter().enumerate().take(10) {
        value |= u64::from(b & 0x7f) << (7 * i);
        if b & 0x80 == 0 {
            return Some((value, bytes.get(i + 1..)?));
        }
    }
    None
}

/// The bytes of length-delimited field `number` in the protobuf message `msg`.
fn field(mut msg: &[u8], number: u64) -> Option<&[u8]> {
    while !msg.is_empty() {
        let (tag, rest) = varint(msg)?;
        msg = match tag & 7 {
            0 => varint(rest)?.1,
            1 => rest.get(8..)?,
            2 => {
                let (len, rest) = varint(rest)?;
                let len = usize::try_from(len).ok()?;
                let value = rest.get(..len)?;
                if tag >> 3 == number {
                    return Some(value);
                }
                rest.get(len..)?
            }
            5 => rest.get(4..)?,
            _ => return None,
        };
    }
    None
}

/// The IV in a header, and the locked data after the header.
fn header(file: &[u8]) -> Option<([u8; 16], &[u8])> {
    let iv_of =
        |prefix: &[u8]| -> Option<[u8; 16]> { field(field(prefix, 3)?, 1)?.try_into().ok() };
    let (len, rest) = varint(file)?;
    let len = usize::try_from(len).ok()?;
    if let Some(iv) = rest.get(..len).and_then(iv_of) {
        return Some((iv, rest.get(len..)?));
    }
    // Older readers saw the varint's second byte as a flag; a one-byte length then a 1 reads the
    // same way here.
    let rest = rest.strip_prefix(&[1])?;
    let iv = iv_of(rest.get(..len)?)?;
    Some((iv, rest.get(len..)?))
}

/// The database inside a chat backup `file` locked end to end, opened with `key`. Nothing of
/// it is kept unless the whole backup opens.
pub fn open(file: &[u8], key: &Key) -> Result<Zeroizing<Vec<u8>>, Refused> {
    let (iv, data) = header(file).ok_or_else(|| {
        not_readable(
            "This chat backup is not end-to-end encrypted, or it is damaged. Turn on \
             end-to-end encrypted backup in WhatsApp, back up again, then copy the phone again.",
        )
    })?;
    let cipher = key.cipher().ok_or(Refused::WrongKey)?;
    let nonce = Array::from(iv);
    // A single database ends with a 16-byte checksum after the tag; a backup of several files
    // ends with the tag.
    let with_checksum = data.len().checked_sub(16).and_then(|n| data.get(..n));
    let opened = with_checksum
        .and_then(|d| cipher.decrypt(&nonce, d).ok())
        .or_else(|| cipher.decrypt(&nonce, data).ok())
        .map(Zeroizing::new)
        .ok_or(Refused::WrongKey)?;
    let mut out = Zeroizing::new(Vec::new());
    flate2::read::ZlibDecoder::new(opened.as_slice())
        .take(MOST + 1)
        .read_to_end(&mut out)
        .map_err(|_| not_readable("The chat backup opened, but what is inside is damaged."))?;
    if out.len() as u64 > MOST {
        return Err(not_readable(
            "The chat backup is larger than this app can read: over 4 GB of chats.",
        ));
    }
    Ok(out)
}

/// A chat backup made the way WhatsApp makes one, from `plain` and `key`, with `iv`. Only for
/// tests: WhatsApp's own backups are never written by this app.
#[doc(hidden)]
pub fn lock_for_test(
    plain: &[u8],
    key: &Key,
    iv: [u8; 16],
    checksum: bool,
) -> std::io::Result<Vec<u8>> {
    use std::io::Write;
    let mut packed = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
    packed.write_all(plain)?;
    let packed = packed.finish()?;
    let locked = key
        .cipher()
        .and_then(|c| c.encrypt(&Array::from(iv), packed.as_slice()).ok())
        .ok_or_else(|| std::io::Error::other("could not seal the test backup"))?;
    // Field 3 holding field 1, the IV; then field 4, as WhatsApp writes its version there.
    let mut prefix = vec![0x08, 0x02, 0x1a, 18, 0x0a, 16];
    prefix.extend_from_slice(&iv);
    prefix.extend_from_slice(&[0x22, 0x04, 0x0a, 0x02, b'2', b'6']);
    let mut file = vec![prefix.len() as u8];
    file.extend(prefix);
    file.extend(locked);
    if checksum {
        file.extend_from_slice(&[0xc5; 16]);
    }
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIGITS: &str = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";
    const IV: [u8; 16] = [7; 16];

    fn key() -> Key {
        Key::parse(DIGITS).unwrap()
    }

    #[test]
    fn the_key_is_read_with_the_spaces_whatsapp_shows_between_groups() {
        let grouped: String = DIGITS
            .as_bytes()
            .chunks(4)
            .map(|c| std::str::from_utf8(c).unwrap().to_uppercase())
            .collect::<Vec<_>>()
            .join(" ");
        assert_eq!(*Key::parse(&grouped).unwrap().0, *key().0);
    }

    #[test]
    fn a_key_of_the_wrong_length_or_with_other_letters_is_refused() {
        assert_eq!(
            Key::parse("0011").err().unwrap(),
            "The key has 4 digits; WhatsApp's key has 64."
        );
        let other = DIGITS.replacen('a', "g", 1);
        assert!(Key::parse(&other).err().unwrap().contains("0 to 9"));
    }

    #[test]
    fn a_backup_opens_with_its_key_with_or_without_a_checksum() {
        let plain = b"SQLite format 3\0 and the chats".repeat(50);
        for checksum in [true, false] {
            let file = lock_for_test(&plain, &key(), IV, checksum).unwrap();
            assert_eq!(*open(&file, &key()).unwrap(), plain);
        }
    }

    #[test]
    fn another_key_is_refused_and_gives_nothing_back() {
        let file = lock_for_test(b"chats", &key(), IV, true).unwrap();
        let other = Key::parse(&DIGITS.replace('0', "1")).unwrap();
        assert_eq!(open(&file, &other).unwrap_err(), Refused::WrongKey);
        assert!(Refused::WrongKey.words().contains("64 digits"));
    }

    #[test]
    fn a_backup_changed_after_it_was_made_is_refused() {
        let mut file = lock_for_test(b"chats", &key(), IV, true).unwrap();
        if let Some(b) = file.get_mut(40) {
            *b ^= 1;
        }
        assert!(open(&file, &key()).is_err());
    }

    #[test]
    fn a_backup_without_an_end_to_end_header_says_how_to_make_one() {
        let refused = open(&[0x05, 0x12, 0x03, 1, 2, 3, 9, 9], &key()).unwrap_err();
        assert!(
            refused.words().contains("Turn on end-to-end"),
            "{refused:?}"
        );
        assert!(open(&[], &key()).is_err());
        assert!(open(&[0xff; 12], &key()).is_err());
    }

    #[test]
    fn a_header_longer_than_one_byte_of_length_is_read() {
        let mut prefix = vec![0x1a, 18, 0x0a, 16];
        prefix.extend_from_slice(&IV);
        // Version text long enough that the header's length needs two bytes.
        prefix.extend_from_slice(&[0x22, 120]);
        prefix.extend(std::iter::repeat_n(b'v', 120));
        let mut file = vec![(prefix.len() as u8) | 0x80, (prefix.len() >> 7) as u8];
        file.extend(&prefix);
        file.extend_from_slice(b"rest");
        let (iv, rest) = header(&file).unwrap();
        assert_eq!(iv, IV);
        assert_eq!(rest, b"rest");
    }

    #[test]
    fn the_older_reading_of_a_flag_after_a_short_length_still_finds_the_iv() {
        let mut prefix = vec![0x1a, 18, 0x0a, 16];
        prefix.extend_from_slice(&IV);
        let mut file = vec![prefix.len() as u8, 1];
        file.extend(&prefix);
        file.extend_from_slice(b"rest");
        assert_eq!(header(&file).unwrap(), (IV, &b"rest"[..]));
    }
}
