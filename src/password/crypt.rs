//! Password protection for backups. A backup with a password has one random data key. The
//! password, run through Argon2id, unlocks (unwraps) that key; the password itself is never
//! stored. Each protected file `X` is saved as `X.pbenc`:
//!
//! - 4 bytes `PBE2`, then a random 32-byte file id;
//! - the file in 1 MiB chunks, each sealed with AES-256-GCM (16-byte tag) under a key made for
//!   this file alone (HKDF-SHA256 of the data key and the file id). Chunk `i` uses the nonce
//!   `0000000 ‖ i (big-endian u32) ‖ last`, where `last` is 1 only on the final chunk, so a file
//!   cut short, reordered or with a changed byte fails to open instead of opening wrong;
//! - every chunk also carries, as data checked but not stored, `phone-backup place v1` and a
//!   line end, then the file's place in its backup: its path there without `.pbenc` and without
//!   `history/<run>/` in front, in small letters. A sealed file moved to another place, such as
//!   two files swapped, then fails to open; one moved into history and back still opens.
//!
//! Files sealed before 2.2 start with `PBE1` and carry no place. They still open.
//!
//! Files are read and written a chunk at a time, so videos never sit whole in memory.

// Numbers and places in this module come from a phone or a backup, which can hold anything:
// arithmetic that could overflow and indexing that could panic are refused here.
#![cfg_attr(
    not(test),
    warn(
        clippy::arithmetic_side_effects,
        clippy::indexing_slicing,
        clippy::cast_possible_truncation
    )
)]

use crate::store::Sealing;
use aes_gcm::Aes256Gcm;
use aes_gcm::aead::{Aead, AeadInOut, KeyInit, Nonce, Payload, Tag};
use std::io::{self, Read, Write};
use zeroize::Zeroizing;

/// The name ending of a protected file.
pub const EXT: &str = "pbenc";

const MAGIC: &[u8; 4] = b"PBE2";

/// The start of a file sealed before files were bound to their place: still opened.
const MAGIC_OLD: &[u8; 4] = b"PBE1";

const ID: usize = 32;

/// Bytes before the first chunk: magic and file id.
pub const HEAD: u64 = (MAGIC.len() + ID) as u64;

const CHUNK: usize = 1 << 20;

const TAG: usize = 16;

/// The first size of a chunk buffer. A buffer grows towards a whole chunk only as a file fills
/// it, so a small file, such as a 4 KiB thumbnail, is not given two 1 MiB buffers.
const FIRST_BUFFER: usize = 16 << 10;

const FILE_INFO: &[u8] = b"phone-backup file key v1";

const SETTINGS_INFO: &[u8] = b"phone-backup settings key v1";

const PLACE_INFO: &[u8] = b"phone-backup place v1\n";

const LISTS_INFO: &[u8] = b"phone-backup lists key v1";

const LIST_INFO: &[u8] = b"phone-backup list v1\n";

/// What every chunk of a file is bound to besides its key, id and number.
#[derive(Clone, Copy, Debug)]
enum Bound<'a> {
    /// Its place in the backup (`PBE2`).
    Place(&'a str),
    /// Nothing: how files were sealed before 2.2 (`PBE1`). Only tests still write these.
    #[cfg(test)]
    Nothing,
}

impl Bound<'_> {
    fn magic(self) -> &'static [u8; 4] {
        match self {
            Bound::Place(_) => MAGIC,
            #[cfg(test)]
            Bound::Nothing => MAGIC_OLD,
        }
    }

    fn data(self) -> Option<Vec<u8>> {
        match self {
            Bound::Place(place) => Some(place_data(place)),
            #[cfg(test)]
            Bound::Nothing => None,
        }
    }
}

/// The data each chunk of a file kept at `place` is bound to.
fn place_data(place: &str) -> Vec<u8> {
    [PLACE_INFO, place.as_bytes()].concat()
}

/// Argon2id settings: 64 MiB of memory, 3 passes, 1 lane.
pub const ARGON_M: u32 = 64 * 1024;

pub const ARGON_T: u32 = 3;

pub const ARGON_P: u32 = 1;

/// The key every file of one backup is sealed with. Wiped from memory when dropped.
#[derive(Clone)]
pub struct Key(Zeroizing<[u8; 32]>);

impl Key {
    /// A new random key.
    pub fn random() -> Key {
        Key(Zeroizing::new(random()))
    }

    pub(crate) fn bytes(&self) -> &[u8; 32] {
        &self.0
    }

    pub(crate) fn from_bytes(b: [u8; 32]) -> Key {
        Key(Zeroizing::new(b))
    }
}

impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Key(…)")
    }
}

/// Where the protected copy of `path` is kept: `path` with `.pbenc` added.
pub fn sealed_path(path: &std::path::Path) -> std::path::PathBuf {
    let mut p = path.as_os_str().to_owned();
    p.push(".");
    p.push(EXT);
    p.into()
}

/// Random bytes from the operating system.
pub fn random<const N: usize>() -> [u8; N] {
    let mut b = [0; N];
    // The OS random source does not fail on any Windows or Linux this app runs on.
    #[expect(
        clippy::expect_used,
        reason = "no random source means no safe key at all, and the OS source does not fail on any system this app runs on"
    )]
    getrandom::fill(&mut b).expect("the system random number source failed");
    b
}

/// The key a password gives with this salt and these Argon2id settings.
pub fn from_password(password: &str, salt: &[u8], m: u32, t: u32, p: u32) -> Result<Key, String> {
    use argon2::{Algorithm, Argon2, Params, Version};
    let params = Params::new(m, t, p, Some(32)).map_err(|e| format!("Bad key settings: {e}"))?;
    let mut out = Zeroizing::new([0; 32]);
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(password.as_bytes(), salt, out.as_mut_slice())
        .map_err(|e| format!("Could not make the key: {e}"))?;
    Ok(Key(out))
}

/// Largest Argon2id memory setting read from a password file: 1 GiB, in KiB. A damaged or
/// changed file could otherwise ask for terabytes and end the app.
pub const MAX_ARGON_M: u32 = 1 << 20;

/// Largest number of Argon2id passes read from a password file, so a damaged one cannot hang.
pub const MAX_ARGON_T: u32 = 16;

/// Largest number of Argon2id lanes read from a password file.
pub const MAX_ARGON_P: u32 = 8;

/// Shortest salt read from a password file. New passwords use 16 bytes.
pub const MIN_SALT: usize = 16;

/// Bytes of a key sealed the way versions before 2.1.1 did: nonce, key and tag.
pub const WRAPPED_OLD: usize = 12 + 32 + TAG;

/// Bytes of a key sealed by [`wrap`]: a first byte that says how, then nonce, key and tag.
pub const WRAPPED: usize = 1 + WRAPPED_OLD;

/// First byte of a key sealed by [`wrap`].
const SEALED_V2: u8 = 2;

/// Sealed into every key [`wrap`] makes. A key sealed with it never opens the old way, so its
/// first byte cannot be taken off to pass it for one sealed before password files were signed.
const SIGNED: &[u8] = b"phone-backup signed settings v1";

/// True when Argon2id settings read from a file are safe to run: within the limits above.
pub fn sane_settings(m: u32, t: u32, p: u32, salt_len: usize) -> bool {
    (1..=MAX_ARGON_P).contains(&p)
        && (p.saturating_mul(8)..=MAX_ARGON_M).contains(&m)
        && (1..=MAX_ARGON_T).contains(&t)
        && salt_len >= MIN_SALT
}

/// Seals `key` with `with`: a first byte, a random 12-byte nonce, then the sealed key and its
/// tag (61 bytes).
pub fn wrap(with: &Key, key: &Key) -> Vec<u8> {
    let nonce: [u8; 12] = random();
    [
        [SEALED_V2].as_slice(),
        nonce.as_slice(),
        &seal_key(with, key, &nonce, SIGNED),
    ]
    .concat()
}

/// A key sealed the way versions before 2.1.1 did: nonce, key and tag, with nothing bound in.
/// Only for a password file that still holds another key sealed so, and so stays unsigned.
pub(crate) fn wrap_old(with: &Key, key: &Key) -> Vec<u8> {
    let nonce: [u8; 12] = random();
    [nonce.as_slice(), &seal_key(with, key, &nonce, b"")].concat()
}

/// `key` sealed with `with` under `nonce`, with `aad` bound in: the sealed key and its tag.
fn seal_key(with: &Key, key: &Key, nonce: &[u8; 12], aad: &[u8]) -> Vec<u8> {
    #[expect(clippy::expect_used, reason = "sealing 32 bytes in memory cannot fail")]
    Aes256Gcm::new(with.bytes().into())
        .encrypt(
            &Nonce::<Aes256Gcm>::from(*nonce),
            Payload {
                msg: key.bytes().as_slice(),
                aad,
            },
        )
        .expect("a 32-byte key always seals")
}

/// What [`unwrap`] found in a sealed key.
pub enum Unwrapped {
    /// Opened, sealed by [`wrap`].
    Key(Key),
    /// Opened, sealed the way versions before 2.1.1 did.
    Old(Key),
    /// Sealed by [`wrap`], with its first byte taken off: the file that held it was changed.
    Changed,
}

/// Opens what `wrap` sealed, or a key sealed the old way. None for the wrong key or damaged
/// bytes.
pub fn unwrap(with: &Key, wrapped: &[u8]) -> Option<Unwrapped> {
    match wrapped {
        [SEALED_V2, rest @ ..] if wrapped.len() == WRAPPED => {
            open_sealed(with, rest, SIGNED).map(Unwrapped::Key)
        }
        _ if wrapped.len() == WRAPPED_OLD => match open_sealed(with, wrapped, b"") {
            Some(key) => Some(Unwrapped::Old(key)),
            None => open_sealed(with, wrapped, SIGNED).map(|_| Unwrapped::Changed),
        },
        _ => None,
    }
}

/// Opens a nonce, sealed key and tag sealed with `aad`.
fn open_sealed(with: &Key, wrapped: &[u8], aad: &[u8]) -> Option<Key> {
    let (nonce, sealed) = wrapped.split_at_checked(12)?;
    let nonce: [u8; 12] = nonce.try_into().ok()?;
    let open = Zeroizing::new(
        Aes256Gcm::new(with.bytes().into())
            .decrypt(
                &Nonce::<Aes256Gcm>::from(nonce),
                Payload { msg: sealed, aad },
            )
            .ok()?,
    );
    if open.len() != 32 {
        return None;
    }
    let mut key = Zeroizing::new([0; 32]);
    key.copy_from_slice(&open);
    Some(Key(key))
}

/// Signs a password file's `settings` with the data key: HMAC-SHA256 under a key made from it
/// for this alone, so nobody without the password can change what the file says.
pub fn sign(key: &Key, settings: &[u8]) -> [u8; 32] {
    use hmac::Mac;
    let mut mac = settings_mac(key);
    mac.update(settings);
    mac.finalize().into_bytes().into()
}

/// True when `sig` is [`sign`] of `settings` with `key`. Compared in constant time.
pub fn signed(key: &Key, settings: &[u8], sig: &[u8]) -> bool {
    use hmac::Mac;
    let mut mac = settings_mac(key);
    mac.update(settings);
    mac.verify_slice(sig).is_ok()
}

fn settings_mac(key: &Key) -> hmac::Hmac<sha2::Sha256> {
    mac_for(key, SETTINGS_INFO)
}

/// Signs `bytes`, a list a backup keeps beside its files (its checksums, or a version's
/// record) saved under the name `name`, with the data key: HMAC-SHA256 under a key made from it
/// for lists alone, so nobody without the password can change a list, or pass one off as
/// another, unseen. `name` holds no line break.
pub fn sign_list(key: &Key, name: &str, bytes: &[u8]) -> [u8; 32] {
    use hmac::Mac;
    list_mac(key, name, bytes).finalize().into_bytes().into()
}

/// True when `sig` is [`sign_list`] of `name` and `bytes` with `key`. Compared in constant time.
pub fn signed_list(key: &Key, name: &str, bytes: &[u8], sig: &[u8]) -> bool {
    use hmac::Mac;
    list_mac(key, name, bytes).verify_slice(sig).is_ok()
}

fn list_mac(key: &Key, name: &str, bytes: &[u8]) -> hmac::Hmac<sha2::Sha256> {
    use hmac::Mac;
    let mut mac = mac_for(key, LISTS_INFO);
    mac.update(LIST_INFO);
    mac.update(name.as_bytes());
    mac.update(b"\n");
    mac.update(bytes);
    mac
}

#[expect(
    clippy::expect_used,
    reason = "32 bytes is a valid HKDF length and HMAC takes any key length: neither can fail"
)]
fn mac_for(key: &Key, info: &[u8]) -> hmac::Hmac<sha2::Sha256> {
    use hmac::KeyInit as _;
    let mut k = Zeroizing::new([0; 32]);
    hkdf::Hkdf::<sha2::Sha256>::new(None, key.bytes())
        .expand(info, k.as_mut_slice())
        .expect("32 bytes is a valid HKDF length");
    hmac::Hmac::<sha2::Sha256>::new_from_slice(k.as_slice()).expect("HMAC takes any key length")
}

/// The key for one file: HKDF-SHA256 of the data key, salted with the file's id.
fn file_cipher(key: &Key, id: &[u8; ID]) -> Aes256Gcm {
    let mut k = Zeroizing::new([0; 32]);
    #[expect(clippy::expect_used, reason = "32 bytes is a valid HKDF length")]
    hkdf::Hkdf::<sha2::Sha256>::new(Some(id), key.bytes())
        .expand(FILE_INFO, k.as_mut_slice())
        .expect("32 bytes is a valid HKDF length");
    Aes256Gcm::new((&*k).into())
}

fn chunk_nonce(i: u32, last: bool) -> Nonce<Aes256Gcm> {
    let mut n = [0; 12];
    n[7..11].copy_from_slice(&i.to_be_bytes());
    n[11] = u8::from(last);
    Nonce::<Aes256Gcm>::from(n)
}

/// A chunk said to be longer than its buffer, which never happens.
fn chunk_too_long() -> io::Error {
    io::Error::other("a chunk is longer than its buffer")
}

/// Reads until `buf` is full or the input ends. Returns how much was read.
fn read_full(r: &mut impl Read, buf: &mut [u8]) -> io::Result<usize> {
    let mut n = 0;
    while let Some(rest) = buf.get_mut(n..).filter(|rest| !rest.is_empty()) {
        match r.read(rest) {
            Ok(0) => break,
            Ok(k) => n = n.saturating_add(k),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(n)
}

/// Reads until `buf` holds `want` bytes or the input ends, growing `buf` (by doubling, from
/// [`FIRST_BUFFER`]) only while the input fills it. Returns how much was read. A buffer left
/// behind as it grows is zeroed, as it may hold plain bytes.
fn fill(r: &mut impl Read, buf: &mut Zeroizing<Vec<u8>>, want: usize) -> io::Result<usize> {
    if buf.len() < want.min(FIRST_BUFFER) {
        *buf = Zeroizing::new(vec![0; want.min(FIRST_BUFFER)]);
    }
    let mut n = 0;
    loop {
        let room = buf.len().min(want);
        let rest = buf.get_mut(n..room).ok_or_else(chunk_too_long)?;
        n = n.saturating_add(read_full(r, rest)?);
        if n < room || room == want {
            return Ok(n);
        }
        let mut bigger = Zeroizing::new(vec![0; room.saturating_mul(2).min(want)]);
        bigger
            .get_mut(..n)
            .ok_or_else(chunk_too_long)?
            .copy_from_slice(buf.get(..n).ok_or_else(chunk_too_long)?);
        *buf = bigger;
    }
}

/// The key was already checked when the backup was unlocked, so a file that does not open is
/// damaged, or was sealed for another backup.
fn damaged() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "the file is damaged, or it belongs to another backup",
    )
}

/// Seals everything `r` gives into `w`, for the file kept at `place`. Returns the number of
/// plain bytes.
fn encrypt(key: &Key, place: &str, r: &mut impl Read, w: &mut impl Write) -> io::Result<u64> {
    encrypt_with_id(key, &random(), Bound::Place(place), r, w)
}

fn encrypt_with_id(
    key: &Key,
    id: &[u8; ID],
    bound: Bound<'_>,
    r: &mut impl Read,
    w: &mut impl Write,
) -> io::Result<u64> {
    encrypt_chunks(key, id, bound, CHUNK, r, w)
}

/// Seals `r` in chunks of `chunk` bytes: [`CHUNK`], but for a test that wants many.
fn encrypt_chunks(
    key: &Key,
    id: &[u8; ID],
    bound: Bound<'_>,
    chunk: usize,
    r: &mut impl Read,
    w: &mut impl Write,
) -> io::Result<u64> {
    let cipher = file_cipher(key, id);
    let aad = bound.data();
    w.write_all(bound.magic())?;
    w.write_all(id)?;
    let (mut cur, mut next) = (Zeroizing::new(Vec::new()), Zeroizing::new(Vec::new()));
    let mut n = fill(r, &mut cur, chunk)?;
    let (mut i, mut total) = (0u32, 0u64);
    loop {
        // Only a short chunk, or a full one with nothing after it, is the last.
        let m = if n == chunk {
            fill(r, &mut next, chunk)?
        } else {
            0
        };
        let last = m == 0;
        let msg = cur.get_mut(..n).ok_or_else(chunk_too_long)?;
        let aad = aad.as_deref().unwrap_or_default();
        seal_chunk(&cipher, aad, (i, last), msg, w)?;
        total = total.saturating_add(n as u64);
        if last {
            return Ok(total);
        }
        i = i.checked_add(1).ok_or_else(too_large)?;
        std::mem::swap(&mut cur, &mut next);
        n = m;
    }
}

fn too_large() -> io::Error {
    io::Error::other("the file is too large to protect")
}

/// Seals the chunk `msg`, number `i` and maybe the `last`, where it lies, then writes it with
/// its tag after it: the same bytes as a sealed copy made beside it, without a new buffer for
/// each chunk.
fn seal_chunk(
    cipher: &Aes256Gcm,
    aad: &[u8],
    (i, last): (u32, bool),
    msg: &mut [u8],
    w: &mut impl Write,
) -> io::Result<()> {
    let tag = cipher
        .encrypt_inout_detached(&chunk_nonce(i, last), aad, (&mut *msg).into())
        .map_err(|_| io::Error::other("could not seal a chunk"))?;
    w.write_all(msg)?;
    w.write_all(&tag)
}

/// Seals what is written to it into `w`, as [`encrypt`] seals what it reads: for bytes that
/// arrive a piece at a time. The last chunk is marked, so a whole chunk is held back until more
/// comes or [`Sealer::finish`] says that was all. Dropped without that call, or after a write
/// failed, what `w` got has no last chunk and does not open.
pub struct Sealer<W: Write> {
    w: W,
    cipher: Aes256Gcm,
    aad: Vec<u8>,
    chunk: usize,
    /// The plain bytes of the chunk held back, its first `n`. Zeroed when dropped or outgrown.
    held: Zeroizing<Vec<u8>>,
    n: usize,
    i: u32,
    /// A chunk could not be written whole: nothing after it may be.
    broken: bool,
}

impl<W: Write> Sealer<W> {
    /// Writes the head of the file kept at `place`, with a random id of its own, to `w`.
    fn new(key: &Key, place: &str, w: W) -> io::Result<Self> {
        Sealer::with_chunk(key, &random(), place, CHUNK, w)
    }

    /// [`Sealer::new`] with the id `id`, in chunks of `chunk` bytes.
    fn with_chunk(
        key: &Key,
        id: &[u8; ID],
        place: &str,
        chunk: usize,
        mut w: W,
    ) -> io::Result<Self> {
        w.write_all(MAGIC)?;
        w.write_all(id)?;
        Ok(Sealer {
            w,
            cipher: file_cipher(key, id),
            aad: place_data(place),
            chunk,
            held: Zeroizing::new(Vec::new()),
            n: 0,
            i: 0,
            broken: false,
        })
    }

    /// Seals and writes the chunk held back.
    fn seal_held(&mut self, last: bool) -> io::Result<()> {
        if self.broken {
            return Err(io::Error::other("an earlier part could not be written"));
        }
        // The chunk is sealed where it lies, so after a failed write it cannot be sealed again.
        self.broken = true;
        let msg = self.held.get_mut(..self.n).ok_or_else(chunk_too_long)?;
        seal_chunk(&self.cipher, &self.aad, (self.i, last), msg, &mut self.w)?;
        self.n = 0;
        self.broken = false;
        Ok(())
    }

    /// Makes room in `held` for more bytes, by doubling up to a chunk. The buffer left behind
    /// is zeroed, as it holds plain bytes.
    fn grow(&mut self) -> io::Result<()> {
        let room = self.held.len().saturating_mul(2).max(FIRST_BUFFER);
        let mut bigger = Zeroizing::new(vec![0; room.min(self.chunk)]);
        bigger
            .get_mut(..self.n)
            .ok_or_else(chunk_too_long)?
            .copy_from_slice(self.held.get(..self.n).ok_or_else(chunk_too_long)?);
        self.held = bigger;
        Ok(())
    }

    /// Every byte of the file was written: seals the last chunk, marked as the last, and gives
    /// back what was written to. Only this makes a file that opens.
    pub fn finish(mut self) -> io::Result<W> {
        self.seal_held(true)?;
        Ok(self.w)
    }
}

impl<W: Write> Write for Sealer<W> {
    fn write(&mut self, plain: &[u8]) -> io::Result<usize> {
        if plain.is_empty() {
            return Ok(0);
        }
        if self.n == self.chunk {
            // More comes after the chunk held back, so it is not the last.
            let next = self.i.checked_add(1).ok_or_else(too_large)?;
            self.seal_held(false)?;
            self.i = next;
        }
        if self.n == self.held.len() {
            self.grow()?;
        }
        let room = self.held.get_mut(self.n..).ok_or_else(chunk_too_long)?;
        let k = room.len().min(plain.len());
        let (to, _) = room.split_at_mut(k);
        let (from, _) = plain.split_at(k);
        to.copy_from_slice(from);
        self.n = self.n.saturating_add(k);
        Ok(k)
    }

    /// Flushes what was sealed so far; the chunk held back stays held.
    fn flush(&mut self) -> io::Result<()> {
        self.w.flush()
    }
}

impl<W: Write> std::fmt::Debug for Sealer<W> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Sealer(…)")
    }
}

/// Opens a sealed stream from `r` into `w`, for the file kept at `place`. Fails, having maybe
/// written part, when the key is wrong, the file was sealed for another place, or it was
/// changed or cut short. Returns the number of plain bytes.
fn decrypt(key: &Key, place: &str, r: &mut impl Read, w: &mut impl Write) -> io::Result<u64> {
    let mut opener = Opener::new(key, place, r)?;
    let mut total: u64 = 0;
    while opener.open_next()? {
        w.write_all(opener.opened())?;
        total = total.saturating_add(opener.len as u64);
    }
    Ok(total)
}

/// Reads the plain bytes of a sealed stream, one chunk at a time, so a sealed file can be fed
/// to another writer (sealed again under another key, hashed, zipped) without ever being held
/// whole in memory. A read fails when the key is wrong or the file was changed or cut short;
/// bytes before the bad chunk may already have been read.
pub struct Opener<R: Read> {
    r: R,
    cipher: Aes256Gcm,
    /// The data every chunk is bound to: none for a file sealed before 2.2.
    aad: Option<Vec<u8>>,
    /// The size of a whole sealed chunk.
    sealed_chunk: usize,
    /// The sealed chunk to open next, and the one after it, read ahead to tell the last one.
    /// Each is opened where it lies and then becomes `open`, so all three may hold plain bytes.
    cur: Zeroizing<Vec<u8>>,
    next: Zeroizing<Vec<u8>>,
    /// Bytes in `cur`; None once the last chunk is open.
    n: Option<usize>,
    i: u32,
    /// The chunk opened last, its first `len` bytes, handed out from `at`.
    open: Zeroizing<Vec<u8>>,
    len: usize,
    at: usize,
}

impl<R: Read> Opener<R> {
    /// Reads the head of the sealed stream of the file kept at `place`. Fails when it is not
    /// a sealed file.
    fn new(key: &Key, place: &str, r: R) -> io::Result<Self> {
        Opener::with_chunk(key, place, CHUNK, r)
    }

    /// [`Opener::new`] for a stream sealed in chunks of `chunk` bytes.
    fn with_chunk(key: &Key, place: &str, chunk: usize, mut r: R) -> io::Result<Self> {
        let sealed_chunk = chunk.saturating_add(TAG);
        let mut head = [0; MAGIC.len() + ID];
        if read_full(&mut r, &mut head)? < head.len() {
            return Err(damaged());
        }
        let aad = match head.get(..4) {
            Some(m) if m == MAGIC => Some(place_data(place)),
            Some(m) if m == MAGIC_OLD => None,
            _ => return Err(damaged()),
        };
        #[expect(
            clippy::expect_used,
            reason = "the head read above is exactly the magic and the id"
        )]
        let id: [u8; ID] = head[4..].try_into().expect("HEAD is magic and id");
        let mut cur = Zeroizing::new(Vec::new());
        let n = fill(&mut r, &mut cur, sealed_chunk)?;
        Ok(Opener {
            r,
            cipher: file_cipher(key, &id),
            aad,
            sealed_chunk,
            cur,
            next: Zeroizing::new(Vec::new()),
            n: Some(n),
            i: 0,
            open: Zeroizing::new(Vec::new()),
            len: 0,
            at: 0,
        })
    }

    /// The plain bytes of the chunk opened last.
    fn opened(&self) -> &[u8] {
        self.open.get(..self.len).unwrap_or_default()
    }

    /// Opens the next chunk into `open`. False when every chunk was opened.
    fn open_next(&mut self) -> io::Result<bool> {
        let Some(n) = self.n else {
            return Ok(false);
        };
        // Only a short chunk, or a full one with nothing after it, is the last.
        let m = if n == self.sealed_chunk {
            fill(&mut self.r, &mut self.next, self.sealed_chunk)?
        } else {
            0
        };
        let last = m == 0;
        let len = n.checked_sub(TAG).ok_or_else(damaged)?;
        let (msg, tag) = self
            .cur
            .get_mut(..n)
            .ok_or_else(chunk_too_long)?
            .split_at_mut(len);
        let tag = Tag::<Aes256Gcm>::try_from(&*tag).map_err(|_| damaged())?;
        let nonce = chunk_nonce(self.i, last);
        let aad = self.aad.as_deref().unwrap_or_default();
        self.cipher
            .decrypt_inout_detached(&nonce, aad, msg.into(), &tag)
            .map_err(|_| damaged())?;
        // The chunk just opened is handed out; the buffer handed out before is read into next.
        std::mem::swap(&mut self.open, &mut self.cur);
        (self.len, self.at) = (len, 0);
        if last {
            self.n = None;
        } else {
            self.i = self.i.checked_add(1).ok_or_else(damaged)?;
            std::mem::swap(&mut self.cur, &mut self.next);
            self.n = Some(m);
        }
        Ok(true)
    }
}

impl<R: Read> Read for Opener<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        while self.at == self.len {
            if !self.open_next()? {
                return Ok(0);
            }
        }
        let open = self.opened().get(self.at..).unwrap_or_default();
        let k = buf.len().min(open.len());
        let (from, _) = open.split_at(k);
        let (to, _) = buf.split_at_mut(k);
        to.copy_from_slice(from);
        self.at = self.at.saturating_add(k);
        Ok(k)
    }
}

impl<R: Read> std::fmt::Debug for Opener<R> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Opener(…)")
    }
}

/// Seals bytes in memory, for the file kept at `place`.
fn encrypt_bytes(key: &Key, place: &str, plain: &[u8]) -> Vec<u8> {
    let size = usize::try_from(sealed_len(plain.len() as u64)).unwrap_or(0);
    let mut out = Vec::with_capacity(size);
    #[expect(
        clippy::expect_used,
        reason = "sealing into memory has nothing that can fail"
    )]
    encrypt(key, place, &mut &plain[..], &mut out).expect("writing to memory does not fail");
    out
}

/// Opens bytes sealed by `encrypt_bytes` or `encrypt` for the file kept at `place`.
fn decrypt_bytes(key: &Key, place: &str, sealed: &[u8]) -> io::Result<Zeroizing<Vec<u8>>> {
    let mut out = Zeroizing::new(Vec::new());
    decrypt(key, place, &mut &sealed[..], &mut *out)?;
    Ok(out)
}

// Sealing and opening, for `store` alone. Each takes the leave `store::Sealing`, which only
// `store` can make, so the compiler refuses a crypto call anywhere else: a feature reads and
// writes a backup's files through `store`, never deciding for itself whether they are sealed.

/// [`encrypt`], for `store`.
pub fn seal(
    _: &Sealing,
    key: &Key,
    place: &str,
    r: &mut impl Read,
    w: &mut impl Write,
) -> io::Result<u64> {
    encrypt(key, place, r, w)
}

/// [`Sealer::new`], for `store`.
pub fn sealer<W: Write>(_: &Sealing, key: &Key, place: &str, w: W) -> io::Result<Sealer<W>> {
    Sealer::new(key, place, w)
}

/// [`decrypt`], for `store`.
pub fn open(
    _: &Sealing,
    key: &Key,
    place: &str,
    r: &mut impl Read,
    w: &mut impl Write,
) -> io::Result<u64> {
    decrypt(key, place, r, w)
}

/// [`Opener::new`], for `store`.
pub fn opener<R: Read>(_: &Sealing, key: &Key, place: &str, r: R) -> io::Result<Opener<R>> {
    Opener::new(key, place, r)
}

/// [`encrypt_bytes`], for `store`.
pub fn seal_bytes(_: &Sealing, key: &Key, place: &str, plain: &[u8]) -> Vec<u8> {
    encrypt_bytes(key, place, plain)
}

/// [`decrypt_bytes`], for `store`.
pub fn open_bytes(
    _: &Sealing,
    key: &Key,
    place: &str,
    sealed: &[u8],
) -> io::Result<Zeroizing<Vec<u8>>> {
    decrypt_bytes(key, place, sealed)
}

/// The size of a sealed file holding `plain` bytes.
pub fn sealed_len(plain: u64) -> u64 {
    let chunks = plain.div_ceil(CHUNK as u64).max(1);
    HEAD.saturating_add(plain)
        .saturating_add(chunks.saturating_mul(TAG as u64))
}

/// The plain size of a sealed file of `sealed` bytes, without opening it. None when no sealed
/// file has that size.
pub fn plain_len(sealed: u64) -> Option<u64> {
    let body = sealed.checked_sub(HEAD)?;
    let chunks = body.div_ceil((CHUNK + TAG) as u64).max(1);
    let plain = body.checked_sub(chunks.checked_mul(TAG as u64)?)?;
    (sealed_len(plain) == sealed).then_some(plain)
}

/// For the fuzz targets in fuzz/: reads any bytes as a sealed file and as a wrapped key, as a
/// doctored backup could hand them over. They must fail, never crash.
#[cfg(feature = "fuzzing")]
pub fn fuzz_sealed(data: &[u8]) {
    let key = Key::from_bytes([7; 32]);
    let _ = decrypt_bytes(&key, "files/a.jpg", data);
    let _ = plain_len(data.len() as u64);
    let _ = unwrap(&key, data);
    if let Ok(mut opened) = Opener::new(&key, "files/a.jpg", data) {
        let _ = io::copy(&mut opened, &mut io::sink());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// Where the files these tests seal are kept.
    const PLACE: &str = "files/a.jpg";

    /// One thing done to a sealed file: a byte changed, a byte taken out, or the end cut off.
    #[derive(Clone, Copy, Debug)]
    enum Harm {
        Change(prop::sample::Index, u8),
        Drop(prop::sample::Index),
        Cut(prop::sample::Index),
    }

    fn harm() -> impl Strategy<Value = Harm> {
        let at = any::<prop::sample::Index>;
        prop_oneof![
            (at(), 1u8..).prop_map(|(at, by)| Harm::Change(at, by)),
            at().prop_map(Harm::Drop),
            at().prop_map(Harm::Cut),
        ]
    }

    /// What is sealed, in chunks of `chunk` bytes, opens as it was, and not at all with any one
    /// harm done to it: what a reader got before the bad chunk is the start of the real file.
    fn only_the_whole_file_opens(
        plain: &[u8],
        chunk: usize,
        harm: Harm,
    ) -> Result<(), TestCaseError> {
        let key = Key::from_bytes([7; 32]);
        let mut sealed = Vec::new();
        encrypt_chunks(
            &key,
            &[3; ID],
            Bound::Place(PLACE),
            chunk,
            &mut &plain[..],
            &mut sealed,
        )
        .unwrap();
        let open = |sealed: &[u8]| {
            let mut got = Vec::new();
            let said = Opener::with_chunk(&key, PLACE, chunk, sealed)
                .and_then(|mut opener| opener.read_to_end(&mut got));
            (got, said.is_ok())
        };
        prop_assert_eq!(open(&sealed), (plain.to_vec(), true));

        let len = sealed.len();
        match harm {
            Harm::Change(at, by) => sealed[at.index(len)] ^= by,
            Harm::Drop(at) => drop(sealed.remove(at.index(len))),
            Harm::Cut(at) => sealed.truncate(at.index(len)),
        }
        let (got, whole) = open(&sealed);
        prop_assert!(!whole);
        prop_assert!(plain.starts_with(&got));
        Ok(())
    }

    /// Contents of none to many chunks, whole and cut short.
    fn contents() -> impl Strategy<Value = Vec<u8>> {
        proptest::collection::vec(any::<u8>(), 0..200)
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1_000))]
        #[test]
        fn a_sealed_file_opens_as_it_was_and_not_at_all_once_harmed(
            plain in contents(),
            chunk in 1usize..50,
            harm in harm(),
        ) {
            only_the_whole_file_opens(&plain, chunk, harm)?;
        }

        #[test]
        fn a_sealed_file_opens_only_at_the_place_it_was_sealed_for(
            plain in contents(),
            chunk in 1usize..50,
            place in "[a-zé/._ ]{0,12}",
            other in "[a-zé/._ ]{0,12}",
        ) {
            only_its_own_place_opens(&plain, chunk, &place, &other)?;
        }
    }

    /// A file sealed for `place` opens there, and at `other` only when it is the same place.
    /// A file sealed the older way, bound to no place, opens at both.
    fn only_its_own_place_opens(
        plain: &[u8],
        chunk: usize,
        place: &str,
        other: &str,
    ) -> Result<(), TestCaseError> {
        let key = Key::from_bytes([7; 32]);
        let open = |sealed: &[u8], at: &str| {
            let mut got = Vec::new();
            Opener::with_chunk(&key, at, chunk, sealed)
                .and_then(|mut opener| opener.read_to_end(&mut got))
                .map(|_| got)
                .ok()
        };
        for bound in [Bound::Place(place), Bound::Nothing] {
            let mut sealed = Vec::new();
            encrypt_chunks(&key, &[3; ID], bound, chunk, &mut &plain[..], &mut sealed).unwrap();
            prop_assert_eq!(open(&sealed, place), Some(plain.to_vec()));
            let anywhere = matches!(bound, Bound::Nothing) || place == other;
            prop_assert_eq!(open(&sealed, other).is_some(), anywhere);
        }
        Ok(())
    }

    mod many {
        use super::*;

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(100_000))]
            #[test]
            #[ignore = "100,000 cases: run with cargo full"]
            fn a_sealed_file_opens_as_it_was_and_not_at_all_once_harmed(
                plain in contents(),
                chunk in 1usize..50,
                harm in harm(),
            ) {
                only_the_whole_file_opens(&plain, chunk, harm)?;
            }
        }
    }

    fn key(b: u8) -> Key {
        Key::from_bytes([b; 32])
    }

    fn sum(bytes: &[u8]) -> String {
        use sha2::Digest;
        sha2::Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    /// Bytes that differ from chunk to chunk, so a swap of two chunks would show.
    fn sample(n: usize) -> Vec<u8> {
        (0..n)
            .map(|i| (i % 251) as u8 ^ (i / CHUNK) as u8)
            .collect()
    }

    #[test]
    fn round_trips_every_size() {
        let k = key(7);
        for n in [
            0,
            1,
            15,
            16,
            17,
            CHUNK - 1,
            CHUNK,
            CHUNK + 1,
            2 * CHUNK,
            2 * CHUNK + 5,
        ] {
            let plain = sample(n);
            let sealed = encrypt_bytes(&k, PLACE, &plain);
            assert_eq!(sealed.len() as u64, sealed_len(n as u64), "size {n}");
            assert_eq!(plain_len(sealed.len() as u64), Some(n as u64), "size {n}");
            assert_eq!(
                *decrypt_bytes(&k, PLACE, &sealed).unwrap(),
                plain,
                "size {n}"
            );
        }
    }

    /// A reader that counts how many bytes were taken from it.
    struct Counting<'a> {
        bytes: &'a [u8],
        taken: std::rc::Rc<std::cell::Cell<usize>>,
    }

    impl Read for Counting<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = self.bytes.read(buf)?;
            self.taken.set(self.taken.get() + n);
            Ok(n)
        }
    }

    #[test]
    fn opener_streams_without_reading_far_ahead() {
        let (k, plain) = (key(6), sample(3 * CHUNK + 7));
        let sealed = encrypt_bytes(&k, PLACE, &plain);
        let taken = std::rc::Rc::new(std::cell::Cell::new(0));
        let source = Counting {
            bytes: &sealed,
            taken: taken.clone(),
        };
        let mut opener = Opener::new(&k, PLACE, source).unwrap();

        let mut first = [0; 1];
        opener.read_exact(&mut first).unwrap();
        let ahead_after_one_byte = taken.get();
        let mut rest = Vec::new();
        opener.read_to_end(&mut rest).unwrap();

        assert!(ahead_after_one_byte <= HEAD as usize + 2 * (CHUNK + TAG));
        assert_eq!([&first[..], &rest].concat(), plain);
    }

    #[test]
    fn opener_fails_on_a_cut_file() {
        let k = key(6);
        let sealed = encrypt_bytes(&k, PLACE, &sample(CHUNK + 3));
        let mut opener = Opener::new(&k, PLACE, &sealed[..sealed.len() - 1]).unwrap();
        assert!(io::copy(&mut opener, &mut io::sink()).is_err());
    }

    #[test]
    fn refuses_argon2_settings_that_could_end_the_app() {
        assert!(sane_settings(ARGON_M, ARGON_T, ARGON_P, 16));
        assert!(sane_settings(8, 1, 1, 16));
        for (m, t, p, salt) in [
            (1 << 31, 3, 1, 16),
            (ARGON_M, 0, 1, 16),
            (ARGON_M, 1_000_000, 1, 16),
            (ARGON_M, 3, 0, 16),
            (ARGON_M, 3, 64, 16),
            (4, 1, 1, 16),
            (ARGON_M, 3, 1, 4),
        ] {
            assert!(
                !sane_settings(m, t, p, salt),
                "m={m} t={t} p={p} salt={salt}"
            );
        }
    }

    #[test]
    fn same_file_seals_differently_each_time() {
        let k = key(7);
        assert_ne!(
            encrypt_bytes(&k, PLACE, b"same"),
            encrypt_bytes(&k, PLACE, b"same")
        );
    }

    #[test]
    fn known_answer_keeps_the_format_fixed() {
        // A change here means files saved by an older version would no longer open. Both sums
        // were checked against Python's `cryptography` (AESGCM, HKDF, Argon2id).
        let mut out = Vec::new();
        let plain = sample(CHUNK + 100);
        encrypt_with_id(&key(1), &[2; ID], Bound::Nothing, &mut &plain[..], &mut out).unwrap();
        assert_eq!(&out[..4], b"PBE1");
        assert_eq!(&out[4..36], &[2; ID]);
        assert_eq!(sum(&out), KNOWN);
        let small = from_password("correct horse", b"0123456789abcdef", 8, 1, 1).unwrap();
        assert_eq!(sum(small.bytes()), KNOWN_ARGON);
        // Such a file still opens, wherever it is kept.
        assert_eq!(*decrypt_bytes(&key(1), PLACE, &out).unwrap(), plain);
        assert_eq!(
            *decrypt_bytes(&key(1), "data/sms.txt", &out).unwrap(),
            plain
        );
    }

    #[test]
    fn known_answer_keeps_the_placed_format_fixed() {
        // A change here means files saved by this version would no longer open.
        let mut out = Vec::new();
        let plain = sample(CHUNK + 100);
        let bound = Bound::Place("files/dcim/a.jpg");
        encrypt_with_id(&key(1), &[2; ID], bound, &mut &plain[..], &mut out).unwrap();
        assert_eq!(&out[..4], b"PBE2");
        assert_eq!(&out[4..36], &[2; ID]);
        assert_eq!(sum(&out), KNOWN_PLACED);
    }

    // Checked against Python's `cryptography` too.
    const KNOWN_PLACED: &str = "ea1b3de38e4b0f64bd955a970e3ce25501923fbe6e7427a3998318af15318da4";

    /// Sealing as versions before 2.1.1 did: a whole chunk buffer read at once, and each chunk
    /// sealed into a new buffer with its tag.
    fn sealed_the_old_way(id: &[u8; ID], bound: Bound<'_>, chunk: usize, plain: &[u8]) -> Vec<u8> {
        let cipher = file_cipher(&key(1), id);
        let aad = bound.data();
        let mut out = [&bound.magic()[..], id].concat();
        let pieces: Vec<&[u8]> = if plain.is_empty() {
            vec![&[]]
        } else {
            plain.chunks(chunk).collect()
        };
        for (i, msg) in pieces.iter().enumerate() {
            let nonce = chunk_nonce(i as u32, i + 1 == pieces.len());
            let sealed = match &aad {
                Some(aad) => cipher.encrypt(&nonce, Payload { msg, aad }),
                None => cipher.encrypt(&nonce, *msg),
            };
            out.extend(sealed.unwrap());
        }
        out
    }

    #[test]
    fn sealing_in_place_writes_the_same_bytes_as_before() {
        for bound in [Bound::Nothing, Bound::Place("files/dcim/a.jpg")] {
            for (chunk, n) in [
                (CHUNK, 0),
                (CHUNK, 1),
                (CHUNK, 4096),
                (CHUNK, FIRST_BUFFER),
                (CHUNK, FIRST_BUFFER + 1),
                (CHUNK, CHUNK - 1),
                (CHUNK, CHUNK),
                (CHUNK, CHUNK + 1),
                (CHUNK, 3 * CHUNK + 5),
                (100, 1000),
                (100, 1001),
            ] {
                let plain = sample(n);
                let mut out = Vec::new();
                encrypt_chunks(&key(1), &[2; ID], bound, chunk, &mut &plain[..], &mut out).unwrap();
                assert!(
                    out == sealed_the_old_way(&[2; ID], bound, chunk, &plain),
                    "{bound:?}, {n} bytes in chunks of {chunk}"
                );
                let mut opened = Vec::new();
                Opener::with_chunk(&key(1), "files/dcim/a.jpg", chunk, &out[..])
                    .unwrap()
                    .read_to_end(&mut opened)
                    .unwrap();
                assert!(opened == plain, "{bound:?}, {n} bytes in chunks of {chunk}");
            }
        }
    }

    #[test]
    fn sealing_what_arrives_writes_the_same_bytes_as_sealing_what_is_read() {
        let place = "files/dcim/a.jpg";
        for (chunk, n) in [
            (CHUNK, 0),
            (CHUNK, 1),
            (CHUNK, FIRST_BUFFER),
            (CHUNK, FIRST_BUFFER + 1),
            (CHUNK, CHUNK - 1),
            (CHUNK, CHUNK),
            (CHUNK, CHUNK + 1),
            (CHUNK, 2 * CHUNK),
            (CHUNK, 3 * CHUNK + 5),
            (100, 1000),
            (100, 1001),
        ] {
            let plain = sample(n);
            for piece in [1, 7, 4099, CHUNK + 1] {
                // Single bytes only for a file they do not make slow.
                if n / piece > 1 << 17 {
                    continue;
                }
                let sealer = Sealer::with_chunk(&key(1), &[2; ID], place, chunk, Vec::new());
                let mut sealer = sealer.unwrap();
                for part in plain.chunks(piece) {
                    sealer.write_all(part).unwrap();
                }
                assert!(
                    sealer.finish().unwrap()
                        == sealed_the_old_way(&[2; ID], Bound::Place(place), chunk, &plain),
                    "{n} bytes in chunks of {chunk}, in pieces of {piece}"
                );
            }
        }
    }

    #[test]
    fn a_small_file_gets_a_small_buffer() {
        let mut buf = Zeroizing::new(Vec::new());
        assert_eq!(fill(&mut &sample(4096)[..], &mut buf, CHUNK).unwrap(), 4096);
        assert_eq!(buf.len(), FIRST_BUFFER);
        let big = sample(3 * CHUNK);
        let mut r = &big[..];
        assert_eq!(fill(&mut r, &mut buf, CHUNK).unwrap(), CHUNK);
        assert_eq!(buf.len(), CHUNK);
        assert!(buf[..] == big[..CHUNK]);
        // A buffer already grown is used again as it is.
        assert_eq!(fill(&mut r, &mut buf, CHUNK).unwrap(), CHUNK);
        assert!(buf[..] == big[CHUNK..2 * CHUNK]);
    }

    #[test]
    fn a_file_sealed_for_one_place_does_not_open_at_another() {
        let k = key(1);
        let sealed = encrypt_bytes(&k, "files/dcim/a.jpg", b"photo a");
        assert_eq!(
            *decrypt_bytes(&k, "files/dcim/a.jpg", &sealed).unwrap(),
            *b"photo a"
        );
        for other in ["files/dcim/b.jpg", "files/dcim/a.jpg ", "", "data/sms.txt"] {
            let err = decrypt_bytes(&k, other, &sealed).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidData, "{other:?}");
        }
        // Read as a file of the older form, it does not open either.
        let mut old = sealed.clone();
        old[..4].copy_from_slice(b"PBE1");
        assert!(decrypt_bytes(&k, "files/dcim/a.jpg", &old).is_err());
    }

    const KNOWN: &str = "83dc082c64582525b4b3f3d34d5269f387258e116c7557d8851069356e7d8f51";
    const KNOWN_ARGON: &str = "e88cb49eb353122e64b06ad822b7ed54ac53fef3ef1d3acb896620522b151f8a";

    #[test]
    fn wrong_key_fails_cleanly() {
        let sealed = encrypt_bytes(&key(1), PLACE, b"secret messages");
        let err = decrypt_bytes(&key(2), PLACE, &sealed).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn cut_or_changed_files_fail() {
        let k = key(3);
        let sealed = encrypt_bytes(&k, PLACE, &sample(2 * CHUNK + 10));
        // Cut at the end, cut exactly after a whole chunk, and cut inside the header.
        let chunk_end = HEAD as usize + CHUNK + TAG;
        for cut in [sealed.len() - 1, chunk_end, 10, 0] {
            assert!(
                decrypt_bytes(&k, PLACE, &sealed[..cut]).is_err(),
                "cut at {cut}"
            );
        }
        for at in [0, 5, HEAD as usize, chunk_end + 3, sealed.len() - 1] {
            let mut bad = sealed.clone();
            bad[at] ^= 1;
            assert!(decrypt_bytes(&k, PLACE, &bad).is_err(), "changed byte {at}");
        }
        // Two chunks swapped.
        let one = HEAD as usize..chunk_end;
        let two = chunk_end..chunk_end + CHUNK + TAG;
        let mut swapped = sealed[..HEAD as usize].to_vec();
        swapped.extend_from_slice(&sealed[two]);
        swapped.extend_from_slice(&sealed[one]);
        swapped.extend_from_slice(&sealed[chunk_end + CHUNK + TAG..]);
        assert!(decrypt_bytes(&k, PLACE, &swapped).is_err());
    }

    fn opened(found: Option<Unwrapped>) -> (&'static str, Option<[u8; 32]>) {
        match found {
            Some(Unwrapped::Key(k)) => ("new", Some(*k.bytes())),
            Some(Unwrapped::Old(k)) => ("old", Some(*k.bytes())),
            Some(Unwrapped::Changed) => ("changed", None),
            None => ("none", None),
        }
    }

    #[test]
    fn wraps_and_unwraps_the_data_key() {
        let (pw, data) = (key(4), Key::random());
        let wrapped = wrap(&pw, &data);
        assert_eq!(wrapped.len(), 1 + 12 + 32 + 16);
        assert_eq!(opened(unwrap(&pw, &wrapped)), ("new", Some(*data.bytes())));
        assert!(unwrap(&key(5), &wrapped).is_none());
        assert!(unwrap(&pw, &wrapped[..20]).is_none());
    }

    #[test]
    fn a_key_sealed_before_2_1_1_still_opens_and_says_so() {
        let (pw, data) = (key(4), Key::random());
        let wrapped = wrap_old(&pw, &data);
        assert_eq!(opened(unwrap(&pw, &wrapped)), ("old", Some(*data.bytes())));
        assert!(unwrap(&key(5), &wrapped).is_none());
    }

    #[test]
    fn a_new_key_with_its_first_byte_taken_off_is_found_out() {
        let (pw, data) = (key(4), Key::random());
        let wrapped = wrap(&pw, &data);
        assert_eq!(opened(unwrap(&pw, &wrapped[1..])), ("changed", None));
        // Another first byte is damage, not an old key.
        let mut other = wrapped.clone();
        other[0] = 3;
        assert!(unwrap(&pw, &other).is_none());
    }

    #[test]
    fn a_signature_matches_only_its_settings_and_key() {
        let data = Key::random();
        let sig = sign(&data, b"scope=all");
        assert!(signed(&data, b"scope=all", &sig));
        assert!(!signed(&data, b"scope=data", &sig));
        assert!(!signed(&Key::random(), b"scope=all", &sig));
        assert!(!signed(&data, b"scope=all", &sig[..31]));
    }

    #[test]
    fn a_list_signature_matches_only_its_list_name_and_key() {
        let data = Key::random();
        let sig = sign_list(&data, "checksums.sha256", b"ab  files/a.jpg\n");
        assert!(signed_list(
            &data,
            "checksums.sha256",
            b"ab  files/a.jpg\n",
            &sig
        ));
        assert!(!signed_list(
            &data,
            "checksums.sha256",
            b"ab  files/b.jpg\n",
            &sig
        ));
        assert!(!signed_list(
            &data,
            "history/r1/run.json",
            b"ab  files/a.jpg\n",
            &sig
        ));
        assert!(!signed_list(
            &Key::random(),
            "checksums.sha256",
            b"ab  files/a.jpg\n",
            &sig
        ));
        // Not the settings signature under another name: each has a key of its own.
        assert!(!signed(&data, b"ab  files/a.jpg\n", &sig));
    }

    #[test]
    fn password_gives_the_same_key_only_with_the_same_salt() {
        let a = from_password("pw", b"saltsaltsaltsalt", 8, 1, 1).unwrap();
        let b = from_password("pw", b"saltsaltsaltsalt", 8, 1, 1).unwrap();
        let c = from_password("pw", b"other salt here!", 8, 1, 1).unwrap();
        let d = from_password("pW", b"saltsaltsaltsalt", 8, 1, 1).unwrap();
        assert_eq!(a.bytes(), b.bytes());
        assert_ne!(a.bytes(), c.bytes());
        assert_ne!(a.bytes(), d.bytes());
    }

    #[test]
    fn no_sealed_file_has_impossible_sizes() {
        assert_eq!(plain_len(0), None);
        assert_eq!(plain_len(HEAD + TAG as u64 - 1), None);
        assert_eq!(plain_len(HEAD + TAG as u64), Some(0));
    }

    mod speed {
        use super::*;

        /// How fast files are sealed and opened. Run with `cargo speed`.
        #[test]
        #[ignore = "timing run"]
        fn seals_and_opens_256_mb() {
            let (k, plain) = (key(9), sample(256 << 20));
            let t = std::time::Instant::now();
            let sealed = encrypt_bytes(&k, PLACE, &plain);
            let seal = t.elapsed();
            let t = std::time::Instant::now();
            decrypt_bytes(&k, PLACE, &sealed).unwrap();
            let open = t.elapsed();
            let mbs = |d: std::time::Duration| 256.0 / d.as_secs_f64();
            println!("seal {:.0} MB/s, open {:.0} MB/s", mbs(seal), mbs(open));
        }

        /// How fast many small files, such as thumbnails, are sealed and opened.
        #[test]
        #[ignore = "timing run"]
        fn seals_and_opens_20_000_small_files() {
            let (k, plain) = (key(9), sample(4096));
            let t = std::time::Instant::now();
            let sealed: Vec<Vec<u8>> = (0..20_000)
                .map(|_| encrypt_bytes(&k, PLACE, &plain))
                .collect();
            let seal = t.elapsed();
            let t = std::time::Instant::now();
            for s in &sealed {
                decrypt_bytes(&k, PLACE, s).unwrap();
            }
            let open = t.elapsed();
            let each = |d: std::time::Duration| d.as_secs_f64() * 1e6 / 20_000.0;
            println!(
                "small: 20,000 files of 4 KiB: seal {seal:?} ({:.1} µs each), open {open:?} ({:.1} µs each)",
                each(seal),
                each(open)
            );
        }
    }
}
