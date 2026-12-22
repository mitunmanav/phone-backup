//! The ciphers an encrypted Apple backup uses: AES key wrap (RFC 3394) for the keys, and
//! AES-256 in CBC mode with no starting vector for the files, padded as PKCS #7.

use aes::Aes256;
use aes::cipher::{BlockCipherDecrypt, KeyInit};
use std::io::{self, Read};
use zeroize::Zeroizing;

/// The value every key wrapped by RFC 3394 starts with once unwrapped.
const WRAP_CHECK: [u8; 8] = [0xA6; 8];

/// A 256-bit key, wiped from memory when dropped.
pub(crate) type Key = Zeroizing<[u8; 32]>;

fn cipher(key: &[u8]) -> Option<Aes256> {
    Aes256::new_from_slice(key).ok()
}

/// `wrapped` unwrapped with `kek` (RFC 3394). None when `kek` is the wrong key or `wrapped`
/// is not a wrapped key: the check value at its start does not come out.
pub(crate) fn unwrap_key(kek: &[u8], wrapped: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
    let aes = cipher(kek)?;
    if !wrapped.len().is_multiple_of(8) || wrapped.len() < 24 {
        return None;
    }
    let mut halves = wrapped.chunks_exact(8);
    let mut a: [u8; 8] = halves.next()?.try_into().ok()?;
    let mut r: Zeroizing<Vec<[u8; 8]>> =
        Zeroizing::new(halves.filter_map(|h| h.try_into().ok()).collect());
    let n = r.len() as u64;
    for j in (0..6u64).rev() {
        for (i, half) in r.iter_mut().enumerate().rev() {
            let t = n * j + i as u64 + 1;
            let mut block = aes::Block::default();
            for ((b, x), y) in block.iter_mut().zip(a).zip(t.to_be_bytes()) {
                *b = x ^ y;
            }
            for (b, x) in block.iter_mut().skip(8).zip(*half) {
                *b = x;
            }
            aes.decrypt_block(&mut block);
            for (x, b) in a.iter_mut().zip(block.iter()) {
                *x = *b;
            }
            for (x, b) in half.iter_mut().zip(block.iter().skip(8)) {
                *x = *b;
            }
        }
    }
    (a == WRAP_CHECK).then(|| Zeroizing::new(r.iter().flatten().copied().collect()))
}

/// `data` decrypted with `key`, AES-256-CBC from a zero starting vector, with no padding taken
/// off: for `Manifest.db`, whose size is whole blocks. None for a wrong key size or data that
/// is not whole blocks.
pub(crate) fn decrypt_blocks(key: &[u8], data: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
    let aes = cipher(key)?;
    if !data.len().is_multiple_of(16) {
        return None;
    }
    let mut out = Zeroizing::new(Vec::with_capacity(data.len()));
    let mut before = [0u8; 16];
    for chunk in data.chunks_exact(16) {
        let mut block = aes::Block::default();
        block.copy_from_slice(chunk);
        aes.decrypt_block(&mut block);
        out.extend(block.iter().zip(before).map(|(b, p)| b ^ p));
        before.copy_from_slice(chunk);
    }
    Some(out)
}

/// The PKCS #7 padding at the end of `plain` taken off. None when it is not padding.
pub(crate) fn unpad(mut plain: Zeroizing<Vec<u8>>) -> Option<Zeroizing<Vec<u8>>> {
    let pad = usize::from(*plain.last()?);
    if pad == 0 || pad > 16 || pad > plain.len() {
        return None;
    }
    let keep = plain.len().checked_sub(pad)?;
    if plain.get(keep..)?.iter().any(|&b| usize::from(b) != pad) {
        return None;
    }
    plain.truncate(keep);
    Some(plain)
}

/// Reads a file of an encrypted backup as its plain bytes, a block at a time, so a large video
/// is never all in memory. The padding is taken off at the end; bad padding is an error, as
/// that is what a wrong key or damaged file gives.
pub(crate) struct Decrypting<R> {
    from: R,
    aes: Aes256,
    before: [u8; 16],
    /// The last block decrypted, held back until it is known whether it is the last one.
    held: Option<Zeroizing<[u8; 16]>>,
    /// Plain bytes decrypted and not yet read.
    ready: Zeroizing<Vec<u8>>,
    at: usize,
    ended: bool,
}

impl<R: Read> Decrypting<R> {
    pub(crate) fn new(from: R, key: &[u8]) -> io::Result<Self> {
        Ok(Self {
            from,
            aes: cipher(key)
                .ok_or_else(|| io::Error::other("the file's key has the wrong size"))?,
            before: [0; 16],
            held: None,
            ready: Zeroizing::new(Vec::new()),
            at: 0,
            ended: false,
        })
    }

    /// The next 16 bytes of the stored file, or None at its end. A part block is damage.
    fn next_block(&mut self) -> io::Result<Option<[u8; 16]>> {
        let mut block = [0u8; 16];
        let mut got = 0;
        while got < block.len() {
            let Some(rest) = block.get_mut(got..) else {
                break;
            };
            match self.from.read(rest)? {
                0 if got == 0 => return Ok(None),
                0 => {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "the encrypted file ends part way through a block",
                    ));
                }
                n => got = got.saturating_add(n),
            }
        }
        Ok(Some(block))
    }

    /// Decrypts more of the file into `ready`.
    fn fill(&mut self) -> io::Result<()> {
        self.ready.clear();
        self.at = 0;
        // About 64 KB at a time.
        for _ in 0..4096 {
            let Some(stored) = self.next_block()? else {
                self.ended = true;
                let last = self.held.take().ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidData, "the encrypted file is empty")
                })?;
                let plain = unpad(Zeroizing::new(last.to_vec())).ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        "the file does not open with its key: wrong password or damaged file",
                    )
                })?;
                self.ready.extend_from_slice(&plain);
                return Ok(());
            };
            let mut block = aes::Block::default();
            block.copy_from_slice(&stored);
            self.aes.decrypt_block(&mut block);
            let mut plain = Zeroizing::new([0u8; 16]);
            for ((p, b), x) in plain.iter_mut().zip(block.iter()).zip(self.before) {
                *p = b ^ x;
            }
            self.before = stored;
            if let Some(last) = self.held.replace(plain) {
                self.ready.extend_from_slice(&*last);
            }
        }
        Ok(())
    }
}

impl<R: Read> Read for Decrypting<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        while self.at >= self.ready.len() {
            if self.ended {
                return Ok(0);
            }
            self.fill()?;
        }
        let rest = self.ready.get(self.at..).unwrap_or_default();
        let n = rest.len().min(buf.len());
        if let (Some(to), Some(from)) = (buf.get_mut(..n), rest.get(..n)) {
            to.copy_from_slice(from);
        }
        self.at = self.at.saturating_add(n);
        Ok(n)
    }
}

/// The other direction, for tests that build an encrypted backup the way an iPhone does.
#[cfg(test)]
pub(crate) mod make {
    use aes::Aes256;
    use aes::cipher::{BlockCipherEncrypt, KeyInit};

    pub(crate) fn wrap_key(kek: &[u8], key: &[u8]) -> Vec<u8> {
        let aes = Aes256::new_from_slice(kek).unwrap();
        let mut a = super::WRAP_CHECK;
        let mut r: Vec<[u8; 8]> = key.chunks(8).map(|c| c.try_into().unwrap()).collect();
        let n = r.len() as u64;
        for j in 0..6u64 {
            for (i, half) in r.iter_mut().enumerate() {
                let mut block = aes::Block::default();
                block[..8].copy_from_slice(&a);
                block[8..].copy_from_slice(half);
                aes.encrypt_block(&mut block);
                let t = n * j + i as u64 + 1;
                for (x, (b, y)) in a.iter_mut().zip(block[..8].iter().zip(t.to_be_bytes())) {
                    *x = b ^ y;
                }
                half.copy_from_slice(&block[8..]);
            }
        }
        let mut out = a.to_vec();
        out.extend(r.iter().flatten());
        out
    }

    /// AES-256-CBC from a zero vector; `pad` adds PKCS #7 padding first.
    pub(crate) fn encrypt(key: &[u8], plain: &[u8], pad: bool) -> Vec<u8> {
        let aes = Aes256::new_from_slice(key).unwrap();
        let mut data = plain.to_vec();
        if pad {
            let n = 16 - data.len() % 16;
            data.extend(std::iter::repeat_n(n as u8, n));
        }
        let mut before = [0u8; 16];
        let mut out = Vec::new();
        for chunk in data.chunks(16) {
            let mut block = aes::Block::default();
            for ((b, c), p) in block.iter_mut().zip(chunk).zip(before) {
                *b = c ^ p;
            }
            aes.encrypt_block(&mut block);
            before.copy_from_slice(&block);
            out.extend_from_slice(&block);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::make::{encrypt, wrap_key};
    use super::*;

    /// RFC 3394, section 4.6: a 256-bit key wrapped with a 256-bit key.
    #[test]
    fn unwraps_the_rfc_example() {
        let hex = |s: &str| -> Vec<u8> {
            (0..s.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
                .collect()
        };
        let kek = hex("000102030405060708090A0B0C0D0E0F101112131415161718191A1B1C1D1E1F");
        let key = hex("00112233445566778899AABBCCDDEEFF000102030405060708090A0B0C0D0E0F");
        let wrapped =
            hex("28C9F404C4B810F4CBCCB35CFB87F8263F5786E2D80ED326CBC7F0E71A99F43BFB988B9B7A02DD21");

        assert_eq!(wrap_key(&kek, &key), wrapped);
        assert_eq!(unwrap_key(&kek, &wrapped).unwrap().as_slice(), key);
    }

    #[test]
    fn a_wrong_key_does_not_unwrap() {
        let wrapped = wrap_key(&[1; 32], &[2; 32]);

        assert!(unwrap_key(&[3; 32], &wrapped).is_none());
        assert!(unwrap_key(&[1; 32], &wrapped[..20]).is_none());
    }

    #[test]
    fn whole_blocks_decrypt_back() {
        let plain = [7u8; 48];
        let stored = encrypt(&[9; 32], &plain, false);

        assert_eq!(decrypt_blocks(&[9; 32], &stored).unwrap().as_slice(), plain);
        assert!(decrypt_blocks(&[9; 32], &stored[..20]).is_none());
    }

    #[test]
    fn a_file_reads_back_through_the_reader_with_its_padding_off() {
        for len in [0usize, 1, 15, 16, 17, 70_000] {
            let plain: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
            let stored = encrypt(&[4; 32], &plain, true);
            let mut out = Vec::new();

            Decrypting::new(stored.as_slice(), &[4; 32])
                .unwrap()
                .read_to_end(&mut out)
                .unwrap();

            assert_eq!(out, plain, "{len}");
        }
    }

    #[test]
    fn a_wrong_key_is_an_error_not_wrong_bytes() {
        let stored = encrypt(&[4; 32], b"secret text", true);
        let mut out = Vec::new();

        let read = Decrypting::new(stored.as_slice(), &[5; 32])
            .unwrap()
            .read_to_end(&mut out);

        assert!(read.is_err());
    }

    #[test]
    fn padding_is_checked() {
        assert_eq!(
            unpad(Zeroizing::new(vec![1, 2, 2, 2])).unwrap().as_slice(),
            [1, 2]
        );
        assert!(unpad(Zeroizing::new(vec![1, 2, 3, 2])).is_none());
        assert!(unpad(Zeroizing::new(vec![0])).is_none());
    }
}
