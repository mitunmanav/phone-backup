//! Signing in to a cloud the way the companies ask desktop apps to: the company's own page opens
//! in the browser, the user signs in there (the app never sees the password), and the browser
//! hands a one-time code back to the app on 127.0.0.1. The code is worth nothing without the
//! secret only this run of the app holds (PKCE, RFC 7636).

use crate::cloud::http::unescape;
use sha2::{Digest, Sha256};
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::time::{Duration, Instant};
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

/// How long the app waits for the user to finish on the company's page.
pub(crate) const SIGN_IN_TIME: Duration = Duration::from_secs(5 * 60);

/// The place on this computer the browser comes back to: a port on 127.0.0.1, open only for one
/// sign-in. Nothing from another computer can reach it.
pub(crate) struct Loopback {
    listener: TcpListener,
    port: u16,
}

/// What the sign-in page handed back.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Came {
    /// The one-time code, from a request that carried our `state`.
    Code(Zeroizing<String>),
    /// The user said no on the company's page.
    Refused,
}

impl Loopback {
    /// Opens a port the system picks, or `port` when the company needs it fixed.
    pub(crate) fn open(port: Option<u16>) -> Result<Loopback, String> {
        let listener = TcpListener::bind(("127.0.0.1", port.unwrap_or(0))).map_err(|e| {
            format!("Could not open a place for the browser to come back to: {e}. Close other programs that sign in, then press Try again.")
        })?;
        let port = listener
            .local_addr()
            .map_err(|e| format!("Could not open a place for the browser to come back to: {e}."))?
            .port();
        listener
            .set_nonblocking(true)
            .map_err(|e| format!("Could not open a place for the browser to come back to: {e}."))?;
        Ok(Loopback { listener, port })
    }

    /// The address the company sends the browser back to, written with `host`
    /// (`127.0.0.1` or `localhost`, whichever the company was told).
    pub(crate) fn redirect_uri(&self, host: &str) -> String {
        format!("http://{host}:{}/", self.port)
    }

    /// Waits for the browser to come back with the answer to the sign-in `state`, for at most
    /// `limit`, and gives up when `cancelled` says so. A request that is not the answer, or
    /// carries another `state`, is turned away and the wait goes on.
    pub(crate) fn wait(
        self,
        state: &str,
        limit: Duration,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Came, String> {
        let until = Instant::now() + limit;
        loop {
            if cancelled() {
                return Err("Sign-in cancelled.".into());
            }
            if Instant::now() >= until {
                return Err(
                    "The sign-in took too long, so it was cancelled. Press Connect to try again."
                        .into(),
                );
            }
            match self.listener.accept() {
                Ok((stream, _)) => {
                    if let Some(came) = answer(stream, state) {
                        return Ok(came);
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(100));
                }
                Err(e) => return Err(format!("The browser could not come back to the app: {e}.")),
            }
        }
    }
}

/// Reads one request and answers the browser. The answer to the sign-in when it is one.
fn answer(stream: TcpStream, state: &str) -> Option<Came> {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut out = stream.try_clone().ok()?;
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line).ok()?;
    let target = line.split_whitespace().nth(1).unwrap_or("");
    let (came, page) = read_answer(target, state);
    let (status, words) = match (&came, page) {
        (Some(Came::Code(_)), _) => (
            "200 OK",
            "You are signed in. You can close this tab and go back to Phone Backup.",
        ),
        (Some(Came::Refused), _) => (
            "200 OK",
            "Nothing was connected. You can close this tab and go back to Phone Backup.",
        ),
        (None, words) => ("400 Bad Request", words),
    };
    let body = format!(
        "<!DOCTYPE html><html><head><meta charset=\"utf-8\"><title>Phone Backup</title></head><body style=\"font-family:sans-serif;margin:3em\"><p>{words}</p></body></html>"
    );
    let _ = write!(
        out,
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    came
}

/// What the request for `target` (path and query) says about the sign-in `state`: the answer,
/// or None and the words to show for anything else.
fn read_answer(target: &str, state: &str) -> (Option<Came>, &'static str) {
    let Some((path, query)) = target.split_once('?') else {
        return (None, "This page is only for signing in to Phone Backup.");
    };
    if path != "/" {
        return (None, "This page is only for signing in to Phone Backup.");
    }
    let field = |name: &str| {
        query.split('&').find_map(|pair| {
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            (k == name).then(|| Zeroizing::new(unescape(v)))
        })
    };
    if field("state").as_deref().map(|s| s.as_str()) != Some(state) {
        return (
            None,
            "This answer did not come from the sign-in Phone Backup started.",
        );
    }
    if let Some(code) = field("code").filter(|c| !c.is_empty()) {
        return (Some(Came::Code(code)), "");
    }
    if field("error").is_some() {
        return (Some(Came::Refused), "");
    }
    (None, "This page is only for signing in to Phone Backup.")
}

/// The command that opens `url`, a company's sign-in page, in the user's own browser: Windows'
/// Explorer hands a web address to the default browser. Only an `https` address is opened, so a
/// mistake can never run a program or open a file.
pub(crate) fn browser(url: &str) -> Result<std::process::Command, String> {
    if !url.starts_with("https://") || url.chars().any(|c| c.is_whitespace() || c == '"') {
        return Err("The sign-in page's address is not one the app opens.".into());
    }
    let mut c = crate::phone::explorer();
    c.arg(url);
    Ok(c)
}

/// Opens `url` in the user's browser (see [`browser`]).
pub(crate) fn open_browser(url: &str) -> Result<(), String> {
    browser(url)?
        .spawn()
        .map(drop)
        .map_err(|e| format!("Could not open the browser: {e}. Open it, then press Connect again."))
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

    /// Sends `target` to the loopback port as a browser would, and gives back the status line.
    fn visit(port: u16, target: &str) -> String {
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        write!(s, "GET {target} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").unwrap();
        let mut status = String::new();
        BufReader::new(s).read_line(&mut status).unwrap();
        status
    }

    #[test]
    fn the_code_from_the_browser_is_taken_only_with_our_state() {
        let back = Loopback::open(None).unwrap();
        let port = back.port;
        assert_eq!(
            back.redirect_uri("127.0.0.1"),
            format!("http://127.0.0.1:{port}/")
        );
        let waiting = std::thread::spawn(move || back.wait("s1", SIGN_IN_TIME, &|| false));

        assert!(visit(port, "/favicon.ico").contains("400"));
        assert!(visit(port, "/?code=stolen&state=other").contains("400"));
        assert!(visit(port, "/?code=4%2F0Ab&state=s1&scope=x").contains("200"));

        assert_eq!(
            waiting.join().unwrap(),
            Ok(Came::Code(Zeroizing::new("4/0Ab".into())))
        );
    }

    #[test]
    fn saying_no_on_the_companys_page_ends_the_wait() {
        assert_eq!(
            read_answer("/?error=access_denied&state=s1", "s1").0,
            Some(Came::Refused)
        );
        assert_eq!(read_answer("/?error=access_denied&state=s2", "s1").0, None);
        assert_eq!(read_answer("/?state=s1", "s1").0, None);
        assert_eq!(read_answer("/?code=&state=s1", "s1").0, None);
    }

    #[test]
    fn the_wait_ends_on_cancel_or_when_time_is_up() {
        let back = Loopback::open(None).unwrap();
        let e = back.wait("s", SIGN_IN_TIME, &|| true).unwrap_err();
        assert_eq!(e, "Sign-in cancelled.");

        let back = Loopback::open(None).unwrap();
        let e = back.wait("s", Duration::ZERO, &|| false).unwrap_err();
        assert!(e.starts_with("The sign-in took too long"), "{e}");
    }

    #[test]
    fn only_a_web_address_is_handed_to_the_browser() {
        let url = "https://accounts.google.com/o/oauth2/v2/auth?client_id=a&state=b";
        let c = browser(url).unwrap();
        // explorer.exe on Windows, xdg-open on Linux: each hands a web address to the browser.
        assert_eq!(c.get_program(), crate::phone::explorer().get_program());
        assert_eq!(c.get_args().collect::<Vec<_>>(), [url]);

        for bad in [
            "http://accounts.google.com/",
            "file:///C:/Windows/system32/calc.exe",
            "C:\\Windows\\notepad.exe",
            "https://a.com/\" --x",
        ] {
            assert!(browser(bad).is_err(), "{bad}");
        }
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
