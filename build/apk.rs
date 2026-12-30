//! Whether a file is a whole APK, for build.rs. The layout tests include this file to test it,
//! since cargo runs no tests of a build script.

/// Whether `bytes` look like a whole APK: a zip that starts with a file and ends with its
/// directory. One cut short, as a stopped copy or a full disk leaves it, would fail only on the
/// phone.
pub fn whole_apk(bytes: &[u8]) -> bool {
    // The end record is 22 bytes, then a comment of up to 65,535 bytes that must reach exactly
    // to the end of the file.
    const END: usize = 22;
    if bytes.len() < END {
        return false;
    }
    let from = bytes.len().saturating_sub(END + usize::from(u16::MAX));
    let ends_whole = (from..=bytes.len() - END).rev().any(|at| {
        bytes[at..].starts_with(b"PK\x05\x06")
            && at + END + usize::from(u16::from_le_bytes([bytes[at + 20], bytes[at + 21]]))
                == bytes.len()
    });
    bytes.starts_with(b"PK\x03\x04") && ends_whole
}

#[cfg(test)]
mod tests {
    use super::whole_apk;

    /// The smallest zip with one stored file, `a` holding `x`, then `comment` after its end record.
    fn zip(comment: &[u8]) -> Vec<u8> {
        let mut z = Vec::new();
        z.extend_from_slice(b"PK\x03\x04\x0a\x00\x00\x00\x00\x00\x00\x00\x00\x00");
        z.extend_from_slice(&0x8cdc_1683_u32.to_le_bytes()); // crc32 of "x"
        z.extend_from_slice(&[1, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0]);
        z.extend_from_slice(b"ax");
        let directory = z.len() as u32;
        z.extend_from_slice(b"PK\x01\x02\x14\x00\x0a\x00\x00\x00\x00\x00\x00\x00\x00\x00");
        z.extend_from_slice(&0x8cdc_1683_u32.to_le_bytes());
        z.extend_from_slice(&[1, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        z.extend_from_slice(&[0; 4]);
        z.extend_from_slice(&[0; 4]);
        z.extend_from_slice(b"a");
        let size = z.len() as u32 - directory;
        z.extend_from_slice(b"PK\x05\x06\x00\x00\x00\x00\x01\x00\x01\x00");
        z.extend_from_slice(&size.to_le_bytes());
        z.extend_from_slice(&directory.to_le_bytes());
        z.extend_from_slice(&(comment.len() as u16).to_le_bytes());
        z.extend_from_slice(comment);
        z
    }

    #[test]
    fn a_whole_zip_is_a_whole_apk() {
        assert!(whole_apk(&zip(b"")));
        assert!(whole_apk(&zip(b"signed")));
    }

    #[test]
    fn an_apk_cut_short_is_refused() {
        let whole = zip(b"signed");
        for cut in [0, 4, 30, whole.len() - 22, whole.len() - 1] {
            assert!(!whole_apk(&whole[..cut]), "cut at {cut}");
        }
    }

    #[test]
    fn a_file_that_is_no_zip_is_refused() {
        assert!(!whole_apk(b"<html>Not found</html>"));
        let mut bad_start = zip(b"");
        bad_start[..4].copy_from_slice(b"XXXX");
        assert!(!whole_apk(&bad_start));
    }

    #[test]
    fn a_file_shorter_than_an_end_record_is_refused() {
        // An end record's start with less than its 22 bytes after it.
        for len in 4..22 {
            let mut short = b"PK\x05\x06".to_vec();
            short.resize(len, 0);
            assert!(!whole_apk(&short), "{len} bytes");
        }
    }
}
