//! The fingerprints Dropbox and OneDrive give for a file's contents, worked out here the same
//! way, so a file sent can be checked against what the company says it received. Google Drive
//! gives SHA-256, which the backup's `checksums.sha256` already uses.

use sha2::{Digest, Sha256};

/// The size of the blocks Dropbox hashes one by one.
const DROPBOX_BLOCK: usize = 4 << 20;

/// Dropbox's content hash: the SHA-256 of each 4 MiB block, one after another, hashed again
/// with SHA-256, in lowercase hex (dropbox.com/developers/reference/content-hash).
#[derive(Clone, Default)]
pub(crate) struct DropboxHash {
    blocks: Sha256,
    block: Sha256,
    in_block: usize,
}

impl DropboxHash {
    pub(crate) fn update(&mut self, mut bytes: &[u8]) {
        while !bytes.is_empty() {
            let take = bytes.len().min(DROPBOX_BLOCK - self.in_block);
            self.block.update(&bytes[..take]);
            self.in_block += take;
            bytes = &bytes[take..];
            if self.in_block == DROPBOX_BLOCK {
                self.end_block();
            }
        }
    }

    fn end_block(&mut self) {
        let block = std::mem::take(&mut self.block).finalize();
        self.blocks.update(block);
        self.in_block = 0;
    }

    pub(crate) fn finish(mut self) -> String {
        if self.in_block > 0 {
            self.end_block();
        }
        crate::password::hex(&self.blocks.finalize())
    }
}

/// Microsoft's QuickXorHash: a 160-bit shift-and-xor of the bytes with the length mixed into
/// its last eight bytes, in standard base64 (learn.microsoft.com, "QuickXorHash").
#[derive(Clone, Default)]
pub(crate) struct QuickXor {
    cells: [u64; 3],
    length: u64,
    shift: usize,
}

const WIDTH: usize = 160;
const SHIFT: usize = 11;

impl QuickXor {
    pub(crate) fn update(&mut self, bytes: &[u8]) {
        let mut cell = self.shift / 64;
        let mut offset = self.shift % 64;
        for i in 0..bytes.len().min(WIDTH) {
            let last = cell == self.cells.len() - 1;
            let bits = if last { 32 } else { 64 };
            // Every WIDTH-th byte lands on the same bits, so those bytes are xored first.
            let byte = bytes.iter().skip(i).step_by(WIDTH).fold(0u8, |x, b| x ^ b);
            if offset <= bits - 8 {
                self.cells[cell] ^= u64::from(byte) << offset;
            } else {
                let next = if last { 0 } else { cell + 1 };
                self.cells[cell] ^= u64::from(byte) << offset;
                self.cells[next] ^= u64::from(byte) >> (bits - offset);
            }
            offset += SHIFT;
            while offset >= bits {
                cell = if last { 0 } else { cell + 1 };
                offset -= bits;
            }
        }
        self.shift = (self.shift + SHIFT * (bytes.len() % WIDTH)) % WIDTH;
        self.length = self.length.wrapping_add(bytes.len() as u64);
    }

    pub(crate) fn finish(self) -> String {
        let mut out = [0u8; 20];
        out[..8].copy_from_slice(&self.cells[0].to_le_bytes());
        out[8..16].copy_from_slice(&self.cells[1].to_le_bytes());
        out[16..].copy_from_slice(&self.cells[2].to_le_bytes()[..4]);
        for (i, b) in self.length.to_le_bytes().iter().enumerate() {
            out[12 + i] ^= b;
        }
        base64(&out)
    }
}

/// The fingerprint a company of kind `kind` gives for the file at `path`, worked out here from
/// the file itself; `sha256` is used as it is where the company gives SHA-256.
pub(crate) fn print_of(
    kind: crate::cloud::remote::PrintKind,
    path: &std::path::Path,
    sha256: &str,
) -> std::io::Result<String> {
    use crate::cloud::remote::PrintKind;
    use std::io::Read;
    if kind == PrintKind::Sha256 {
        return Ok(sha256.to_string());
    }
    let mut file = std::fs::File::open(path)?;
    let mut buf = vec![0; 1 << 18];
    let (mut dropbox, mut quick) = (DropboxHash::default(), QuickXor::default());
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        match kind {
            PrintKind::Dropbox => dropbox.update(&buf[..n]),
            _ => quick.update(&buf[..n]),
        }
    }
    Ok(match kind {
        PrintKind::Dropbox => dropbox.finish(),
        _ => quick.finish(),
    })
}

/// `bytes` in standard base64, with `=` padding.
pub(crate) fn base64(bytes: &[u8]) -> String {
    let mut out = crate::cloud::signin::base64url(bytes)
        .replace('-', "+")
        .replace('_', "/");
    while !out.len().is_multiple_of(4) {
        out.push('=');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unhex(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
            .collect()
    }

    fn quick_xor(bytes: &[u8]) -> String {
        let mut h = QuickXor::default();
        h.update(bytes);
        h.finish()
    }

    #[test]
    fn quick_xor_matches_published_examples() {
        // Test vectors from rclone's QuickXorHash, checked against OneDrive.
        let cases = [
            ("", "AAAAAAAAAAAAAAAAAAAAAAAAAAA="),
            ("4a", "SgAAAAAAAAAAAAAAAQAAAAAAAAA="),
            ("d2964f", "0rDEEwAAAAAAAAAAAwAAAAAAAAA="),
            ("fda373cc214f4bf0", "/RjFHJgRgicsAR4ACAAAAAAAAAA="),
            (
                "d9fbb1841257b695857bc74e7dd19e1f",
                "O9tHLAghgSvYohKFyMMxnNCHaHg=",
            ),
            (
                "0d60005f9fc221fae612b8196bca2de99ada7926ee",
                "LR2Z0PjuRYGKQB/mhQAuMrAGZbQ=",
            ),
            (
                "d27ee7977609b62a72eb27946d53d6b5cda1e3959b17dbbc853cf9b4dc23ddd659c1f5d6924f863778",
                "YJLNK7JR64j9aODWfqDvEe/u6NU=",
            ),
            (
                "3dfc4c714774bc85ba55b1c6fee8ff6345baa84a0a9b2043d2761e6c429acca68a1be51a0ea0447264236df41e56754bba874ca0fa7b3fb4d1d61b57e67d959e41e1db6c43ca827c0bf6502a248da907d7be1f378ee75fe1156bf5ec490ae77c52f822a7a69565368fac91d58d084c0a9fdd1271afaa0d2837939590cdaaa805ef034b5e2940e180d33bd6c0c15410865f134e4766e96c3d62338767b93d1ecb82fe9685c41d32f47ea31e51c122d9ab202269e535a9307a70f3cf4c79eda070caadc0b29085181d67717e32602aff39a09c4b938a8bfd34587fb0350537",
                "QX/YEpG0gDsmhEpCdWhsxDzsfVE=",
            ),
        ];
        for (input, expected) in cases {
            assert_eq!(quick_xor(&unhex(input)), expected, "{input}");
        }
    }

    #[test]
    fn quick_xor_is_the_same_however_the_bytes_arrive() {
        let bytes: Vec<u8> = (0..5000u32).map(|i| (i * 7 + i / 13) as u8).collect();
        let whole = quick_xor(&bytes);
        for piece in [1, 7, 159, 160, 161, 1000] {
            let mut h = QuickXor::default();
            for chunk in bytes.chunks(piece) {
                h.update(chunk);
            }
            assert_eq!(h.finish(), whole, "pieces of {piece}");
        }
    }

    fn dropbox(bytes: &[u8], piece: usize) -> String {
        let mut h = DropboxHash::default();
        for chunk in bytes.chunks(piece.max(1)) {
            h.update(chunk);
        }
        h.finish()
    }

    #[test]
    fn the_dropbox_hash_hashes_each_4_mib_block_then_the_blocks() {
        // An empty file has no blocks: the hash of nothing.
        assert_eq!(
            dropbox(b"", 1),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );

        let bytes: Vec<u8> = (0..(DROPBOX_BLOCK * 2 + 10))
            .map(|i| (i % 251) as u8)
            .collect();
        let mut blocks = Sha256::new();
        for block in bytes.chunks(DROPBOX_BLOCK) {
            blocks.update(Sha256::digest(block));
        }
        let expected = crate::password::hex(&blocks.finalize());

        assert_eq!(dropbox(&bytes, bytes.len()), expected);
        assert_eq!(dropbox(&bytes, 1 << 20), expected);
        assert_eq!(dropbox(&bytes, 3_000_001), expected);
        // Exactly one block: no empty block is added after it.
        let one = &bytes[..DROPBOX_BLOCK];
        assert_eq!(
            dropbox(one, 4096),
            crate::password::hex(&Sha256::digest(Sha256::digest(one)))
        );
    }

    #[test]
    fn base64_is_padded() {
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(&[0xfb, 0xff, 0xbf]), "+/+/");
    }
}
