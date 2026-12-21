//! Signing in to a cloud the way the companies ask desktop apps to: the company's own page opens
//! in the browser, the user signs in there (the app never sees the password), and the browser
//! hands a one-time code back to the app on 127.0.0.1. The code is worth nothing without the
//! secret only this run of the app holds (PKCE, RFC 7636).

use crate::cloud::error::CloudError;
use crate::cloud::http::{Call, Reply, Wait, Web, WebError, escape, unescape};
use crate::cloud::secret::Vault;
use sha2::{Digest, Sha256};
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

/// How one company signs an app in: its pages, the app's ID there and what it asks for.
#[derive(Clone, Debug)]
pub(crate) struct OAuth {
    pub(crate) company: &'static str,
    /// The sign-in page the browser opens.
    pub(crate) auth_url: String,
    /// Where a code or a refresh key is swapped for an access key.
    pub(crate) token_url: String,
    /// The app's ID with the company, from the release build (docs/CLOUD-DEV.md).
    pub(crate) client_id: String,
    /// Google gives desktop apps a "secret" too, and says it is not one: it ships in the app.
    pub(crate) client_secret: Option<String>,
    pub(crate) scopes: String,
    /// How the address the browser comes back to is written for this company.
    pub(crate) redirect_host: &'static str,
    /// The port, for a company that needs it fixed.
    pub(crate) port: Option<u16>,
    /// More fields for the sign-in page, such as asking for a key that lasts.
    pub(crate) extra: Vec<(&'static str, &'static str)>,
}

/// The keys a sign-in or a refresh gave.
pub(crate) struct Tokens {
    pub(crate) access: Zeroizing<String>,
    /// How long `access` lasts.
    pub(crate) lasts: Duration,
    /// The key that gets new access keys; kept in the vault. Not every refresh gives a new one.
    pub(crate) refresh: Option<Zeroizing<String>>,
}

/// Shows that keys are there, never what they are.
impl std::fmt::Debug for Tokens {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tokens")
            .field("lasts", &self.lasts)
            .field("refresh", &self.refresh.is_some())
            .finish_non_exhaustive()
    }
}

impl OAuth {
    /// The sign-in page's full address for one sign-in.
    pub(crate) fn page(&self, redirect: &str, state: &str, pkce: &Pkce) -> String {
        let mut fields = vec![
            ("client_id", self.client_id.as_str()),
            ("redirect_uri", redirect),
            ("response_type", "code"),
            ("scope", self.scopes.as_str()),
            ("state", state),
            ("code_challenge", pkce.challenge.as_str()),
            ("code_challenge_method", "S256"),
        ];
        fields.extend(self.extra.iter().copied());
        let query: Vec<String> = fields
            .iter()
            .filter(|(_, v)| !v.is_empty())
            .map(|(k, v)| format!("{}={}", escape(k), escape(v)))
            .collect();
        format!("{}?{}", self.auth_url, query.join("&"))
    }

    /// Runs a whole sign-in: opens the company's page with `open`, waits for the browser to
    /// come back, and swaps the code for keys. `cancelled` ends the wait.
    pub(crate) fn sign_in(
        &self,
        web: &Web,
        open: &dyn Fn(&str) -> Result<(), String>,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Tokens, CloudError> {
        if self.client_id.is_empty() {
            return Err(CloudError::Other(format!(
                "This copy of Phone Backup was built without an app ID for {}, so it cannot sign in there. docs/CLOUD-DEV.md says how to add one.",
                self.company
            )));
        }
        let pkce = Pkce::new().map_err(CloudError::Other)?;
        let state = new_state().map_err(CloudError::Other)?;
        let back = Loopback::open(self.port).map_err(CloudError::Other)?;
        let redirect = back.redirect_uri(self.redirect_host);
        open(&self.page(&redirect, &state, &pkce)).map_err(CloudError::Other)?;
        let code = match back
            .wait(&state, SIGN_IN_TIME, cancelled)
            .map_err(CloudError::Other)?
        {
            Came::Code(code) => code,
            Came::Refused => {
                return Err(CloudError::Other(format!(
                    "You said no on {}'s page, so nothing was connected.",
                    self.company
                )));
            }
        };
        let mut form = vec![
            ("grant_type", "authorization_code"),
            ("code", code.as_str()),
            ("redirect_uri", redirect.as_str()),
            ("client_id", self.client_id.as_str()),
            ("code_verifier", pkce.verifier.as_str()),
        ];
        if let Some(secret) = &self.client_secret {
            form.push(("client_secret", secret));
        }
        let tokens = self.ask_for_keys(web, &form)?;
        if tokens.refresh.is_none() {
            return Err(CloudError::Other(format!(
                "{} did not give a key that lasts, so the app could not stay signed in. Press Connect to try again.",
                self.company
            )));
        }
        Ok(tokens)
    }

    /// A new access key for the refresh key `refresh`.
    pub(crate) fn refresh(&self, web: &Web, refresh: &str) -> Result<Tokens, CloudError> {
        let mut form = vec![
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh),
            ("client_id", self.client_id.as_str()),
        ];
        if let Some(secret) = &self.client_secret {
            form.push(("client_secret", secret));
        }
        self.ask_for_keys(web, &form)
    }

    fn ask_for_keys(&self, web: &Web, form: &[(&str, &str)]) -> Result<Tokens, CloudError> {
        let reply = web
            .send(&Call::post(&self.token_url).form(form))
            .map_err(|e| CloudError::Other(e.words(self.company)))?;
        read_tokens(&reply, self.company)
    }
}

/// The keys in a token answer. A refused key (`invalid_grant`) means the user must sign in
/// again; any other refusal is told in words.
fn read_tokens(reply: &Reply, company: &'static str) -> Result<Tokens, CloudError> {
    let json = reply.json().unwrap_or_default();
    if !reply.ok() {
        let error = json["error"].as_str().unwrap_or("");
        if reply.status == 400 && error == "invalid_grant" || reply.status == 401 {
            return Err(CloudError::SignInAgain(company));
        }
        return Err(CloudError::Other(
            WebError::Status {
                code: reply.status,
                body: String::new(),
            }
            .words(company),
        ));
    }
    let access = json["access_token"]
        .as_str()
        .filter(|a| !a.is_empty())
        .ok_or_else(|| CloudError::Other(format!("{company} gave no access key.")))?;
    Ok(Tokens {
        access: Zeroizing::new(access.to_string()),
        lasts: Duration::from_secs(json["expires_in"].as_u64().unwrap_or(3600)),
        refresh: json["refresh_token"]
            .as_str()
            .filter(|r| !r.is_empty())
            .map(|r| Zeroizing::new(r.to_string())),
    })
}

/// The keys of one signed-in account while the app runs: the access key in memory, renewed a
/// minute before it runs out or when the company refuses it, and the refresh key in the vault,
/// replaced whenever the company gives a new one.
pub(crate) struct Keys {
    oauth: OAuth,
    web: Web,
    vault: Vault,
    /// The account's name in the vault, such as `gdrive/anna@gmail.com`.
    name: String,
    access: Mutex<Option<(Zeroizing<String>, Instant)>>,
}

impl Keys {
    pub(crate) fn new(oauth: OAuth, web: Web, vault: Vault, name: String) -> Keys {
        Keys {
            oauth,
            web,
            vault,
            name,
            access: Mutex::new(None),
        }
    }

    /// Keeps the keys of a fresh sign-in: the refresh key in the vault, the access key here.
    pub(crate) fn keep(&self, tokens: &Tokens) -> Result<(), CloudError> {
        if let Some(refresh) = &tokens.refresh {
            self.vault
                .save(&self.name, refresh)
                .map_err(CloudError::Other)?;
        }
        *self.access.lock().unwrap_or_else(|e| e.into_inner()) =
            Some((tokens.access.clone(), Instant::now() + tokens.lasts));
        Ok(())
    }

    /// An access key that is good now.
    pub(crate) fn access(&self) -> Result<Zeroizing<String>, CloudError> {
        let mut held = self.access.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((key, until)) = held.as_ref()
            && Instant::now() + Duration::from_secs(60) < *until
        {
            return Ok(key.clone());
        }
        let refresh = self
            .vault
            .read(&self.name)
            .ok_or(CloudError::SignInAgain(self.oauth.company))?;
        let tokens = self.oauth.refresh(&self.web, &refresh)?;
        if let Some(new) = &tokens.refresh
            && new.as_str() != refresh.as_str()
        {
            self.vault
                .save(&self.name, new)
                .map_err(CloudError::Other)?;
        }
        let key = tokens.access.clone();
        *held = Some((tokens.access, Instant::now() + tokens.lasts));
        Ok(key)
    }

    /// Sends `call` signed with a good access key, retrying when the company is busy. When the
    /// company refuses the key once, a new one is fetched and the call sent again; refused
    /// twice, the user must sign in again.
    pub(crate) fn send(&self, call: &Call, wait: &dyn Wait) -> Result<Reply, CloudError> {
        let company = self.oauth.company;
        let words = |e: WebError| CloudError::Other(e.words(company));
        let reply = self
            .web
            .send_retrying(&call.clone().bearer(&self.access()?), wait)
            .map_err(words)?;
        if reply.status != 401 {
            return Ok(reply);
        }
        *self.access.lock().unwrap_or_else(|e| e.into_inner()) = None;
        let reply = self
            .web
            .send_retrying(&call.clone().bearer(&self.access()?), wait)
            .map_err(words)?;
        match reply.status {
            401 => Err(CloudError::SignInAgain(company)),
            _ => Ok(reply),
        }
    }

    /// Sends `call` once, signed, without trying again when the company is busy: for a step
    /// that must ask the company where it got to before it is repeated, such as a part of an
    /// upload. A refused key is renewed and the call sent once more. The outer error is a
    /// sign-in that no longer works; the inner result is what the company or the network said.
    pub(crate) fn send_once(&self, call: &Call) -> Result<Result<Reply, WebError>, CloudError> {
        let reply = self.web.send(&call.clone().bearer(&self.access()?));
        if !matches!(&reply, Ok(r) if r.status == 401) {
            return Ok(reply);
        }
        *self.access.lock().unwrap_or_else(|e| e.into_inner()) = None;
        let reply = self.web.send(&call.clone().bearer(&self.access()?));
        match reply {
            Ok(r) if r.status == 401 => Err(CloudError::SignInAgain(self.oauth.company)),
            other => Ok(other),
        }
    }

    /// Like [`Keys::send`], writing a successful answer's body to `to` as it arrives.
    pub(crate) fn send_to(&self, call: &Call, to: &mut dyn Write) -> Result<Reply, CloudError> {
        let company = self.oauth.company;
        let reply = self
            .web
            .send_to(&call.clone().bearer(&self.access()?), to)
            .map_err(|e| CloudError::Other(e.words(company)))?;
        match reply.status {
            401 => {
                *self.access.lock().unwrap_or_else(|e| e.into_inner()) = None;
                Err(CloudError::SignInAgain(company))
            }
            _ => Ok(reply),
        }
    }

    /// Forgets the keys: the refresh key leaves the vault.
    pub(crate) fn forget(&self) -> Result<(), CloudError> {
        *self.access.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.vault.delete(&self.name).map_err(CloudError::Other)
    }

    /// The refresh key, for a company's call that cancels it.
    pub(crate) fn refresh_key(&self) -> Option<Zeroizing<String>> {
        self.vault.read(&self.name)
    }

    pub(crate) fn company(&self) -> &'static str {
        self.oauth.company
    }

    pub(crate) fn web(&self) -> &Web {
        &self.web
    }
}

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

/// Signs in with `oauth`, asks `whose` for the account's name with the new keys, and keeps the
/// refresh key in `vault` under `<kind>/<account>`. The keys and the account's name.
pub(crate) fn connect(
    oauth: &OAuth,
    web: &Web,
    vault: &Vault,
    kind: crate::cloud::kind::Kind,
    open: &dyn Fn(&str) -> Result<(), String>,
    cancelled: &dyn Fn() -> bool,
    whose: &dyn Fn(&Keys) -> Result<String, CloudError>,
) -> Result<(Keys, String), CloudError> {
    let tokens = oauth.sign_in(web, open, cancelled)?;
    // Keys for this one question, kept in memory only: the account's name decides where the
    // refresh key is saved.
    let asking = Keys::new(
        oauth.clone(),
        web.clone(),
        Vault::in_memory(),
        String::new(),
    );
    asking.keep(&Tokens {
        access: tokens.access.clone(),
        lasts: tokens.lasts,
        refresh: None,
    })?;
    let account = whose(&asking)?;
    let keys = Keys::new(
        oauth.clone(),
        web.clone(),
        vault.clone(),
        format!("{}/{account}", kind.key()),
    );
    keys.keep(&tokens)?;
    Ok((keys, account))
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

    use crate::cloud::test_server::{Answer, Seen, Server};

    struct NoWait;
    impl Wait for NoWait {
        fn wait(&self, _: Duration) -> bool {
            true
        }
    }

    fn oauth(server: &Server) -> OAuth {
        OAuth {
            company: "Google",
            auth_url: "https://accounts.example/auth".into(),
            token_url: server.url("/token"),
            client_id: "app-id".into(),
            client_secret: Some("not-secret".into()),
            scopes: "drive.file email".into(),
            redirect_host: "127.0.0.1",
            port: None,
            extra: vec![("access_type", "offline")],
        }
    }

    /// A company's token page: a code `good` or the refresh key `r1` give keys; anything else
    /// is refused as Google refuses a cancelled key.
    fn token_page(seen: &Seen) -> Answer {
        let body = seen.text();
        if body.contains("code=good") || body.contains("refresh_token=r1") {
            Answer::json(
                200,
                r#"{"access_token":"a1","expires_in":3599,"refresh_token":"r1","token_type":"Bearer"}"#,
            )
        } else {
            Answer::json(400, r#"{"error":"invalid_grant"}"#)
        }
    }

    /// Plays the browser: reads the sign-in page's address and comes back with `code`.
    fn browser_saying(code: &'static str) -> impl Fn(&str) -> Result<(), String> {
        move |page: &str| {
            let field = |name: &str| {
                page.split(['?', '&'])
                    .find_map(|p| p.strip_prefix(&format!("{name}=")))
                    .map(unescape)
                    .unwrap()
            };
            let (redirect, state) = (field("redirect_uri"), field("state"));
            assert_eq!(field("code_challenge_method"), "S256");
            assert_eq!(field("access_type"), "offline");
            let port = redirect
                .trim_start_matches("http://127.0.0.1:")
                .trim_end_matches('/')
                .parse()
                .unwrap();
            std::thread::spawn(move || visit(port, &format!("/?state={state}&code={code}")));
            Ok(())
        }
    }

    #[test]
    fn a_sign_in_swaps_the_code_and_secret_for_keys_that_last() {
        let server = Server::start(token_page);

        let tokens = oauth(&server)
            .sign_in(&Web::new(), &browser_saying("good"), &|| false)
            .unwrap();

        assert_eq!(tokens.access.as_str(), "a1");
        assert_eq!(tokens.refresh.as_deref().map(|s| s.as_str()), Some("r1"));
        let sent = server.seen()[0].text();
        assert!(sent.contains("grant_type=authorization_code"), "{sent}");
        assert!(sent.contains("code_verifier="), "{sent}");
        assert!(sent.contains("client_secret=not-secret"), "{sent}");
    }

    #[test]
    fn a_build_without_an_app_id_says_so_before_opening_anything() {
        let server = Server::start(token_page);
        let mut o = oauth(&server);
        o.client_id.clear();

        let e = o
            .sign_in(&Web::new(), &|_| panic!("nothing opens"), &|| false)
            .unwrap_err();

        assert!(
            e.to_string().contains("built without an app ID for Google"),
            "{e}"
        );
    }

    #[test]
    fn an_access_key_is_renewed_from_the_vault_and_a_refused_one_asks_to_sign_in_again() {
        let server = Server::start(token_page);
        let vault = Vault::in_memory();
        vault.save("gdrive/a", "r1").unwrap();
        let keys = Keys::new(oauth(&server), Web::new(), vault.clone(), "gdrive/a".into());

        assert_eq!(keys.access().unwrap().as_str(), "a1");
        assert_eq!(keys.access().unwrap().as_str(), "a1");
        assert_eq!(server.seen().len(), 1, "the key is kept while it lasts");

        vault.save("gdrive/a", "cancelled").unwrap();
        *keys.access.lock().unwrap() = None;
        assert_eq!(
            keys.access().unwrap_err(),
            CloudError::SignInAgain("Google")
        );

        keys.forget().unwrap();
        assert!(vault.read("gdrive/a").is_none());
        assert_eq!(
            keys.access().unwrap_err(),
            CloudError::SignInAgain("Google")
        );
    }

    #[test]
    fn a_new_refresh_key_from_the_company_replaces_the_saved_one() {
        let server = Server::start(|seen: &Seen| {
            if seen.text().contains("refresh_token=old") {
                Answer::json(
                    200,
                    r#"{"access_token":"a2","expires_in":3600,"refresh_token":"new"}"#,
                )
            } else {
                Answer::json(400, r#"{"error":"invalid_grant"}"#)
            }
        });
        let vault = Vault::in_memory();
        vault.save("onedrive/a", "old").unwrap();
        let keys = Keys::new(
            oauth(&server),
            Web::new(),
            vault.clone(),
            "onedrive/a".into(),
        );

        assert_eq!(keys.access().unwrap().as_str(), "a2");

        assert_eq!(
            vault.read("onedrive/a").as_deref().map(|s| s.as_str()),
            Some("new")
        );
    }

    #[test]
    fn a_call_refused_once_gets_a_new_key_and_is_sent_again() {
        let api = Server::start(|seen: &Seen| match seen.header("authorization") {
            Some("Bearer a1") => Answer::status(401),
            _ => Answer::json(200, "{}"),
        });
        let tokens =
            Server::start(|_| Answer::json(200, r#"{"access_token":"a2","expires_in":3600}"#));
        let vault = Vault::in_memory();
        vault.save("gdrive/a", "r1").unwrap();
        let keys = Keys::new(oauth(&tokens), Web::new(), vault, "gdrive/a".into());
        keys.keep(&Tokens {
            access: Zeroizing::new("a1".into()),
            lasts: Duration::from_secs(3600),
            refresh: None,
        })
        .unwrap();

        let reply = keys.send(&Call::get(api.url("/about")), &NoWait).unwrap();

        assert_eq!(reply.status, 200);
        let auth: Vec<_> = api
            .seen()
            .iter()
            .map(|s| s.header("authorization").unwrap_or("").to_string())
            .collect();
        assert_eq!(auth, ["Bearer a1", "Bearer a2"]);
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
