//! Base64, the text form pictures have inside message and contact files.

/// The bytes `text` stands for; None when it is not Base64. Line breaks and spaces are left
/// out, as files fold long lines.
pub(super) fn decoded(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len());
    let (mut bits, mut held) = (0u32, 0u8);
    let mut ended = false;
    for b in text.bytes() {
        let six = match b {
            b'A'..=b'Z' => b.wrapping_sub(b'A'),
            b'a'..=b'z' => b.wrapping_sub(b'a').wrapping_add(26),
            b'0'..=b'9' => b.wrapping_sub(b'0').wrapping_add(52),
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => {
                ended = true;
                continue;
            }
            b' ' | b'\r' | b'\n' | b'\t' => continue,
            _ => return None,
        };
        if ended {
            return None;
        }
        bits = (bits << 6) | u32::from(six);
        held = held.wrapping_add(6);
        if held >= 8 {
            held = held.wrapping_sub(8);
            let [.., byte] = (bits >> held).to_be_bytes();
            out.push(byte);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_written_as_base64_comes_back() {
        for len in 0..70u8 {
            let bytes: Vec<u8> = (0..len).map(|n| n.wrapping_mul(37)).collect();
            let text = crate::cloud::base64(&bytes);
            assert_eq!(decoded(&text), Some(bytes), "{text}");
        }
        assert_eq!(decoded("SGVs\r\n bG8="), Some(b"Hello".to_vec()));
        assert_eq!(decoded("not base64!"), None);
        assert_eq!(decoded("SGVsbG8=SGVs"), None);
    }
}
