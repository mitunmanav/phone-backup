//! Signing in to a cloud the way the companies ask desktop apps to: the company's own page opens
//! in the browser, the user signs in there (the app never sees the password), and the browser
//! hands a one-time code back to the app on 127.0.0.1. The code is worth nothing without the
//! secret only this run of the app holds (PKCE, RFC 7636).

use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

/// The pair of secrets for one sign-in: the app keeps `verifier` and sends only `challenge`
/// with the sign-in page, then proves it was the same app by sending `verifier` with the code.
pub(crate) struct Pkce {
    pub(crate) verifier: Zeroizing<String>,
    pub(crate) challenge: String,
}

impl Pkce {
    /// A new pair from 32 random bytes.
    pub(crate) fn new() -> Result<Pkce, String> {
        Ok(Pkce::from_verifier(base64url(&random_bytes::<32>()?)))
    }

    /// The pair for a known verifier: its challenge is the SHA-256 of it, as `S256` asks.
    pub(crate) fn from_verifier(verifier: String) -> Pkce {
        let challenge = base64url(&Sha256::digest(verifier.as_bytes()));
        Pkce {
            verifier: Zeroizing::new(verifier),
            challenge,
        }
    }
}

/// A random word the sign-in page must hand back unchanged, so an answer that did not come from
/// this sign-in is refused.
pub(crate) fn new_state() -> Result<String, String> {
    Ok(base64url(&random_bytes::<16>()?))
}

fn random_bytes<const N: usize>() -> Result<[u8; N], String> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|e| format!("Could not make a sign-in secret: {e}."))?;
    Ok(bytes)
}

/// `bytes` in base64 with `-` and `_` and no padding, as sign-in addresses carry it.
pub(crate) fn base64url(bytes: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, &b)| n | u32::from(b) << (16 - 8 * i));
        for i in 0..=chunk.len() {
            out.push(char::from(ABC[(n >> (18 - 6 * i) & 63) as usize]));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_challenge_matches_the_example_in_rfc_7636() {
        // RFC 7636, Appendix B.
        let pair = Pkce::from_verifier("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk".into());

        assert_eq!(
            pair.challenge,
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn a_new_verifier_is_43_safe_characters_and_never_the_same_twice() {
        let (a, b) = (Pkce::new().unwrap(), Pkce::new().unwrap());

        assert_eq!(a.verifier.len(), 43);
        assert!(
            a.verifier
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
        );
        assert_ne!(*a.verifier, *b.verifier);
        assert_ne!(new_state().unwrap(), new_state().unwrap());
    }

    #[test]
    fn base64url_matches_rfc_4648_without_padding() {
        // RFC 4648, section 10, with `=` left out.
        let cases = [
            ("", ""),
            ("f", "Zg"),
            ("fo", "Zm8"),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg"),
            ("fooba", "Zm9vYmE"),
            ("foobar", "Zm9vYmFy"),
        ];
        for (plain, coded) in cases {
            assert_eq!(base64url(plain.as_bytes()), coded);
        }
        assert_eq!(base64url(&[0xfb, 0xff]), "-_8");
    }
}
