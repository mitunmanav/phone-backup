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

/// `bytes` in standard base64, with `=` padding.
pub(crate) fn base64(bytes: &[u8]) -> String {
    let mut out = crate::cloud::signin::base64url(bytes)
        .replace('-', "+")
        .replace('_', "/");
    while out.len() % 4 != 0 {
        out.push('=');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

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
