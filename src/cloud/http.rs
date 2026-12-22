//! The one web client of the cloud copies. Every request to Google, Microsoft or Dropbox goes
//! through [`Web`], which sets the timeouts and turns what went wrong into words the user can
//! act on.

use std::io::{Read, Write};
use std::sync::Arc;
use std::time::Duration;
use ureq::http;

/// How long a connection may take to open.
const CONNECT: Duration = Duration::from_secs(30);
/// How long one read or write may wait for the other side.
const IDLE: Duration = Duration::from_secs(120);
/// The most an answer read whole may hold: lists and replies, never a file's contents.
const MOST_READ_WHOLE: u64 = 32 << 20;

/// One request, built up before it is sent.
#[derive(Clone, Debug)]
pub(crate) struct Call {
    pub(crate) method: &'static str,
    pub(crate) url: String,
    pub(crate) headers: Vec<(&'static str, String)>,
    pub(crate) body: Vec<u8>,
}

impl Call {
    fn new(method: &'static str, url: impl Into<String>) -> Call {
        Call {
            method,
            url: url.into(),
            headers: Vec::new(),
            body: Vec::new(),
        }
    }

    pub(crate) fn get(url: impl Into<String>) -> Call {
        Call::new("GET", url)
    }

    pub(crate) fn post(url: impl Into<String>) -> Call {
        Call::new("POST", url)
    }

    pub(crate) fn put(url: impl Into<String>) -> Call {
        Call::new("PUT", url)
    }

    pub(crate) fn patch(url: impl Into<String>) -> Call {
        Call::new("PATCH", url)
    }

    pub(crate) fn delete(url: impl Into<String>) -> Call {
        Call::new("DELETE", url)
    }

    /// The same request with one more header.
    pub(crate) fn header(mut self, name: &'static str, value: impl Into<String>) -> Call {
        self.headers.push((name, value.into()));
        self
    }

    /// The same request, signed in with this access key.
    pub(crate) fn bearer(self, token: &str) -> Call {
        self.header("Authorization", format!("Bearer {token}"))
    }

    /// The same request carrying `value` as JSON.
    pub(crate) fn json(self, value: &serde_json::Value) -> Call {
        self.bytes(
            "application/json; charset=UTF-8",
            value.to_string().into_bytes(),
        )
    }

    /// The same request carrying a form, as sign-in pages take it.
    pub(crate) fn form(self, fields: &[(&str, &str)]) -> Call {
        let text = fields
            .iter()
            .map(|(k, v)| format!("{}={}", escape(k), escape(v)))
            .collect::<Vec<_>>()
            .join("&");
        self.bytes("application/x-www-form-urlencoded", text.into_bytes())
    }

    /// The same request carrying these bytes.
    pub(crate) fn bytes(mut self, content_type: &str, body: Vec<u8>) -> Call {
        self.headers
            .push(("Content-Type", content_type.to_string()));
        self.body = body;
        self
    }
}

/// An answer: its status, headers and, unless it was written elsewhere, its body.
#[derive(Clone, Debug, Default)]
pub(crate) struct Reply {
    pub(crate) status: u16,
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) body: Vec<u8>,
}

impl Reply {
    /// The value of header `name`, whatever its case.
    pub(crate) fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// The body read as JSON, or why it did not read.
    pub(crate) fn json(&self) -> Result<serde_json::Value, WebError> {
        serde_json::from_slice(&self.body)
            .map_err(|e| WebError::Other(format!("an answer that did not read ({e})")))
    }

    /// True for a 2xx status.
    pub(crate) fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

/// What went wrong with a request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum WebError {
    /// The company's servers could not be reached: no internet, or a name that did not resolve.
    Offline,
    /// They were reached, then stopped answering.
    TimedOut,
    /// An answer that was not a success, with its body for the error words in it.
    Status { code: u16, body: String },
    /// Anything else, in words.
    Other(String),
}

impl WebError {
    /// Words for the user, naming `company`.
    pub(crate) fn words(&self, company: &str) -> String {
        match self {
            WebError::Offline => format!(
                "Can't reach {company}. Check that this computer is online, then press Try again."
            ),
            WebError::TimedOut => format!(
                "{company} stopped answering. Check the internet connection, then press Try again."
            ),
            WebError::Status { code, .. } => {
                format!("{company} refused the request (error {code}). Press Try again later.")
            }
            WebError::Other(why) => format!("Talking to {company} failed: {why}."),
        }
    }
}

/// The web client: one per company, so connections to it are kept and used again.
#[derive(Clone)]
pub(crate) struct Web {
    agent: ureq::Agent,
}

impl Default for Web {
    fn default() -> Self {
        Web::new()
    }
}

impl Web {
    /// A client that checks certificates against the system's own store: Windows', or on Linux
    /// the certificates the distribution keeps.
    pub(crate) fn new() -> Web {
        let tls = ureq::tls::TlsConfig::builder()
            .root_certs(ureq::tls::RootCerts::PlatformVerifier)
            .unversioned_rustls_crypto_provider(Arc::new(
                rustls::crypto::aws_lc_rs::default_provider(),
            ))
            .build();
        let config = ureq::Agent::config_builder()
            // A refusal is an answer to read, not an error to lose its words in.
            .http_status_as_error(false)
            // Google answers a part of an upload with 308, which is not a redirect there; the one
            // redirect the app follows, a download's, is followed in `send_to`.
            .max_redirects(0)
            .timeout_connect(Some(CONNECT))
            .timeout_per_read(Some(IDLE))
            .timeout_per_write(Some(IDLE))
            .user_agent(concat!("PhoneBackup/", env!("CARGO_PKG_VERSION")))
            .tls_config(tls)
            .build();
        Web {
            agent: config.new_agent(),
        }
    }

    /// Sends `call` and reads its answer whole.
    pub(crate) fn send(&self, call: &Call) -> Result<Reply, WebError> {
        let mut reply = self.start(call)?;
        let body = reply
            .1
            .with_config()
            .limit(MOST_READ_WHOLE)
            .read_to_vec()
            .map_err(failed)?;
        reply.0.body = body;
        Ok(reply.0)
    }

    /// Sends `call` and, when it succeeds, writes its body to `to` as it arrives, for a file's
    /// contents. The reply's own body is left empty; an answer that is not a success is read
    /// whole instead, for its error words.
    pub(crate) fn send_to(&self, call: &Call, to: &mut dyn Write) -> Result<Reply, WebError> {
        let (mut reply, mut body) = self.start(call)?;
        // A company may answer a download with the address the file is really at (OneDrive
        // does): it is followed once, over https, without the sign-in key, which that address
        // does not need and must never be handed.
        if matches!(reply.status, 301 | 302 | 303 | 307)
            && let Some(at) = reply.header("Location").map(str::to_string)
        {
            if !at.starts_with("https://") && !cfg!(test) {
                return Err(WebError::Other(
                    "a download sent elsewhere than https".into(),
                ));
            }
            let mut again = Call::get(at);
            again.headers = call
                .headers
                .iter()
                .filter(|(k, _)| !k.eq_ignore_ascii_case("Authorization"))
                .cloned()
                .collect();
            (reply, body) = self.start(&again)?;
        }
        if !reply.ok() {
            reply.body = body
                .into_with_config()
                .limit(MOST_READ_WHOLE)
                .read_to_vec()
                .map_err(failed)?;
            return Ok(reply);
        }
        let mut reader = body.into_with_config().limit(u64::MAX).reader();
        copy(&mut reader, to)?;
        Ok(reply)
    }

    fn start(&self, call: &Call) -> Result<(Reply, ureq::Body), WebError> {
        let mut request = http::Request::builder().method(call.method).uri(&call.url);
        for (k, v) in &call.headers {
            request = request.header(*k, v);
        }
        let request = request
            .body(call.body.as_slice())
            .map_err(|e| WebError::Other(e.to_string()))?;
        let started = std::time::Instant::now();
        let response = self.agent.run(request);
        log_call(
            call,
            response.as_ref().map(|r| r.status().as_u16()),
            started,
        );
        let response = response.map_err(failed)?;
        let status = response.status().as_u16();
        let headers = response
            .headers()
            .iter()
            .map(|(k, v)| {
                (
                    k.to_string(),
                    String::from_utf8_lossy(v.as_bytes()).into_owned(),
                )
            })
            .collect();
        Ok((
            Reply {
                status,
                headers,
                body: Vec::new(),
            },
            response.into_body(),
        ))
    }
}

/// With PB_LOG set, adds each cloud request to `phone-backup-cloud.log` in the temp folder: its
/// status, time and method, and its address as [`for_log`] shows it. Never a header or a body,
/// so no sign-in key, upload link or file contents reaches the log.
fn log_call(call: &Call, status: Result<u16, &ureq::Error>, started: std::time::Instant) {
    if std::env::var_os("PB_LOG").is_none() {
        return;
    }
    if let Ok(mut log) =
        crate::disk::open_own_log(&std::env::temp_dir().join("phone-backup-cloud.log"))
    {
        let _ = writeln!(log, "{}", log_line(call, status, started.elapsed()));
    }
}

/// One line of the cloud log.
fn log_line(call: &Call, status: Result<u16, &ureq::Error>, took: Duration) -> String {
    let status = match status {
        Ok(code) => code.to_string(),
        Err(e) => format!("failed ({})", failed_kind(e)),
    };
    format!(
        "{status} {} ms {} {}",
        took.as_millis(),
        call.method,
        for_log(&call.url)
    )
}

/// What kind of failure `e` was, in a word, without the address or anything else it holds.
fn failed_kind(e: &ureq::Error) -> &'static str {
    match of_ureq(e) {
        WebError::Offline => "offline",
        WebError::TimedOut => "timed out",
        _ => "error",
    }
}

/// An address as the log shows it: the company's host and the parts of the path that name an
/// API, with the query left out and every long part (an upload link's key, a file's id) as `…`.
/// An upload session's address is a key in itself: whoever has it can write to the file.
pub(crate) fn for_log(url: &str) -> String {
    let no_query = url.split(['?', '#']).next().unwrap_or("");
    let (scheme, rest) = no_query.split_once("://").unwrap_or(("", no_query));
    let mut parts = rest.split('/');
    let host = parts.next().unwrap_or("");
    let path: Vec<&str> = parts.map(|p| if p.len() > 20 { "…" } else { p }).collect();
    format!("{scheme}://{host}/{}", path.join("/"))
}

/// The pause between two tries of a request. The app waits for real, a little at a time so Stop
/// is heard; tests only note how long they would have waited.
pub(crate) trait Wait {
    /// Waits `time`; false when Stop was pressed before it ended.
    fn wait(&self, time: Duration) -> bool;
}

/// Waits for real, and stops waiting when the job's Stop is pressed.
pub(crate) struct RealWait;

impl Wait for RealWait {
    fn wait(&self, time: Duration) -> bool {
        let until = std::time::Instant::now() + time;
        while std::time::Instant::now() < until {
            if crate::job::stopped() {
                return false;
            }
            let left = until.saturating_duration_since(std::time::Instant::now());
            std::thread::sleep(left.min(Duration::from_millis(200)));
        }
        !crate::job::stopped()
    }
}

/// How many times a request is tried in all before its error is given up on.
const TRIES: u32 = 8;
/// The longest pause between tries the app chooses itself.
const MOST_BACKOFF: Duration = Duration::from_secs(64);
/// The longest pause a company may ask for before the app gives up instead.
const MOST_ASKED: Duration = Duration::from_secs(15 * 60);

impl Web {
    /// Sends `call`, trying again after a pause when the company is busy or the connection
    /// failed: 1, 2, 4 seconds and so on, or as long as the company's `Retry-After` asks.
    /// Gives the last answer or error after [`TRIES`] tries, or when Stop is pressed.
    pub(crate) fn send_retrying(&self, call: &Call, wait: &dyn Wait) -> Result<Reply, WebError> {
        retrying(|| self.send(call), wait, SystemClock.now())
    }
}

/// [`Web::send_retrying`] for any `send`, with the time read once as `now` (seconds since 1970)
/// for a `Retry-After` given as a date.
pub(crate) fn retrying(
    mut send: impl FnMut() -> Result<Reply, WebError>,
    wait: &dyn Wait,
    now: i64,
) -> Result<Reply, WebError> {
    let mut backoff = Duration::from_secs(1);
    let mut tries = 0;
    loop {
        tries += 1;
        let answer = send();
        let pause = match &answer {
            Ok(reply) if busy(reply) => match retry_after(reply, now) {
                Some(asked) if asked > MOST_ASKED => return answer,
                Some(asked) => asked,
                None => backoff,
            },
            Err(WebError::Offline | WebError::TimedOut) => backoff,
            _ => return answer,
        };
        if tries >= TRIES || !wait.wait(pause) {
            return answer;
        }
        backoff = (backoff * 2).min(MOST_BACKOFF);
    }
}

/// True for an answer that means "too busy now, try again later".
fn busy(reply: &Reply) -> bool {
    match reply.status {
        408 | 429 | 500 | 502 | 503 | 504 => true,
        // Google says "slow down" this way too.
        403 => {
            let body = String::from_utf8_lossy(&reply.body);
            body.contains("rateLimitExceeded") || body.contains("userRateLimitExceeded")
        }
        _ => false,
    }
}

/// How long `Retry-After` asks to wait: a number of seconds, or a date (`now` is the time in
/// seconds since 1970). A date already past asks for no wait.
fn retry_after(reply: &Reply, now: i64) -> Option<Duration> {
    let value = reply.header("Retry-After")?.trim();
    if let Ok(secs) = value.parse::<u64>() {
        return Some(Duration::from_secs(secs));
    }
    let at = http_date(value)?;
    Some(Duration::from_secs(u64::try_from(at - now).unwrap_or(0)))
}

/// Seconds since 1970 of a web date such as `Wed, 21 Oct 2015 07:28:00 GMT`.
fn http_date(text: &str) -> Option<i64> {
    let mut parts = text.split_whitespace().skip(1);
    let day: i64 = parts.next()?.parse().ok()?;
    let month = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ]
    .iter()
    .position(|m| Some(*m) == parts.clone().next())? as i64
        + 1;
    parts.next();
    let year: i64 = parts.next()?.parse().ok()?;
    let mut hms = parts.next()?.split(':').map(|n| n.parse::<i64>().ok());
    let (h, m, s) = (hms.next()??, hms.next()??, hms.next()??);
    if parts.next() != Some("GMT") || !(1..=31).contains(&day) {
        return None;
    }
    // Days from 1970 to the date (Howard Hinnant's days_from_civil).
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + h * 3600 + m * 60 + s)
}

/// Reads the time, so the code that reads it can be tested at a time of its choosing.
struct SystemClock;

impl SystemClock {
    fn now(&self) -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as i64)
    }
}

/// Copies a body to `to`, telling a cut connection from a full disk.
fn copy(from: &mut dyn Read, to: &mut dyn Write) -> Result<(), WebError> {
    let mut buf = vec![0; 256 << 10];
    loop {
        let n = match from.read(&mut buf) {
            Ok(0) => return Ok(()),
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(of_io(&e)),
        };
        to.write_all(&buf[..n])
            .map_err(|e| WebError::Other(format!("could not save what arrived ({e})")))?;
    }
}

/// A ureq error as one of ours.
fn failed(e: ureq::Error) -> WebError {
    of_ureq(&e)
}

fn of_ureq(e: &ureq::Error) -> WebError {
    match e {
        ureq::Error::HostNotFound | ureq::Error::ConnectionFailed => WebError::Offline,
        ureq::Error::Timeout(_) => WebError::TimedOut,
        ureq::Error::Io(e) => of_io(e),
        e => WebError::Other(e.to_string()),
    }
}

/// An io error while talking to a company, as one of ours.
fn of_io(e: &std::io::Error) -> WebError {
    use std::io::ErrorKind::*;
    match e.kind() {
        ConnectionRefused | NotConnected | HostUnreachable | NetworkUnreachable | NetworkDown => {
            WebError::Offline
        }
        TimedOut | WouldBlock => WebError::TimedOut,
        _ => WebError::Other(e.to_string()),
    }
}

/// `text` with every byte but letters, digits and `-._~` written as `%XX`, for a form or an
/// address.
pub(crate) fn escape(text: &str) -> String {
    let mut out = String::new();
    for b in text.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// What `escape` wrote, read back; `+` reads as a space, as forms send it.
pub(crate) fn unescape(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = bytes
            .get(i + 1..i + 3)
            .and_then(|h| std::str::from_utf8(h).ok())
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        match (bytes[i], hex) {
            (b'+', _) => out.push(b' '),
            (b'%', Some(b)) => {
                out.push(b);
                i += 2;
            }
            (b, _) => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloud::test_server::{Answer, Server};

    #[test]
    fn a_request_reaches_the_server_with_its_headers_and_body() {
        let server = Server::start(|_| Answer::json(200, r#"{"ok":true}"#));
        let web = Web::new();

        let reply = web
            .send(
                &Call::post(server.url("/files?x=1"))
                    .bearer("key")
                    .form(&[("a", "b c")]),
            )
            .unwrap();

        assert_eq!(reply.status, 200);
        assert_eq!(reply.json().unwrap()["ok"], true);
        let seen = &server.seen()[0];
        assert_eq!(seen.method, "POST");
        assert_eq!(seen.path, "/files?x=1");
        assert_eq!(seen.header("authorization"), Some("Bearer key"));
        assert_eq!(seen.text(), "a=b%20c");
    }

    #[test]
    fn a_refusal_is_an_answer_with_its_words_kept() {
        let server = Server::start(|_| Answer::json(403, r#"{"error":"quota"}"#));

        let reply = Web::new().send(&Call::get(server.url("/"))).unwrap();

        assert_eq!(reply.status, 403);
        assert!(!reply.ok());
        assert_eq!(reply.json().unwrap()["error"], "quota");
    }

    #[test]
    fn a_body_is_written_out_as_it_arrives() {
        let server = Server::start(|_| Answer::status(200).body(b"file contents"));
        let mut saved = Vec::new();

        let reply = Web::new()
            .send_to(&Call::get(server.url("/f")), &mut saved)
            .unwrap();

        assert_eq!(reply.status, 200);
        assert!(reply.body.is_empty());
        assert_eq!(saved, b"file contents");
    }

    #[test]
    fn a_308_is_an_answer_not_a_redirect() {
        let server = Server::start(|_| Answer::status(308).header("Range", "bytes=0-9"));

        let reply = Web::new().send(&Call::put(server.url("/session"))).unwrap();

        assert_eq!(reply.status, 308);
        assert_eq!(reply.header("range"), Some("bytes=0-9"));
    }

    #[test]
    fn a_download_sent_elsewhere_is_followed_once_without_the_key() {
        let file = Server::start(|_| Answer::status(200).body(b"contents"));
        let to = file.url("/really/here");
        let api = Server::start(move |_| Answer::status(302).header("Location", &to));
        let mut saved = Vec::new();

        let reply = Web::new()
            .send_to(
                &Call::get(api.url("/content"))
                    .bearer("secret")
                    .header("Range", "bytes=2-"),
                &mut saved,
            )
            .unwrap();

        assert_eq!((reply.status, saved.as_slice()), (200, &b"contents"[..]));
        let seen = &file.seen()[0];
        assert_eq!(seen.header("authorization"), None);
        assert_eq!(seen.header("range"), Some("bytes=2-"));
    }

    #[test]
    fn nothing_listening_reads_as_no_internet() {
        // A port that was free a moment ago, with nothing on it now.
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();

        let e = Web::new()
            .send(&Call::get(format!("http://127.0.0.1:{port}/")))
            .unwrap_err();

        assert_eq!(e, WebError::Offline);
        assert_eq!(
            e.words("Google"),
            "Can't reach Google. Check that this computer is online, then press Try again."
        );
    }

    /// Notes each wait instead of waiting; says Stop after `stop_after` waits, if given.
    #[derive(Default)]
    struct Noted {
        waits: std::cell::RefCell<Vec<Duration>>,
        stop_after: Option<usize>,
    }

    impl Wait for Noted {
        fn wait(&self, time: Duration) -> bool {
            self.waits.borrow_mut().push(time);
            self.stop_after
                .is_none_or(|n| self.waits.borrow().len() < n)
        }
    }

    fn answers(list: Vec<Result<Reply, WebError>>) -> impl FnMut() -> Result<Reply, WebError> {
        let mut list = list.into_iter();
        move || list.next().expect("no more answers")
    }

    fn reply(status: u16, headers: &[(&str, &str)]) -> Result<Reply, WebError> {
        Ok(Reply {
            status,
            headers: headers
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            body: Vec::new(),
        })
    }

    #[test]
    fn a_busy_company_is_asked_again_after_longer_and_longer_pauses() {
        let wait = Noted::default();

        let got = retrying(
            answers(vec![
                reply(503, &[]),
                Err(WebError::Offline),
                reply(500, &[]),
                reply(200, &[]),
            ]),
            &wait,
            0,
        );

        assert_eq!(got.unwrap().status, 200);
        assert_eq!(
            *wait.waits.borrow(),
            [1, 2, 4].map(Duration::from_secs).to_vec()
        );
    }

    #[test]
    fn retry_after_is_followed_in_seconds_or_as_a_date() {
        let wait = Noted::default();
        let now = http_date("Wed, 21 Oct 2015 07:28:00 GMT").unwrap();

        let got = retrying(
            answers(vec![
                reply(429, &[("Retry-After", "30")]),
                reply(503, &[("Retry-After", "Wed, 21 Oct 2015 07:29:40 GMT")]),
                reply(429, &[("Retry-After", "Tue, 20 Oct 2015 07:29:40 GMT")]),
                reply(201, &[]),
            ]),
            &wait,
            now,
        );

        assert_eq!(got.unwrap().status, 201);
        assert_eq!(
            *wait.waits.borrow(),
            [30, 100, 0].map(Duration::from_secs).to_vec()
        );
    }

    #[test]
    fn a_wait_too_long_or_a_plain_refusal_is_given_back_at_once() {
        let wait = Noted::default();

        let long = retrying(
            answers(vec![reply(429, &[("Retry-After", "86400")])]),
            &wait,
            0,
        );
        let refused = retrying(answers(vec![reply(404, &[])]), &wait, 0);

        assert_eq!(long.unwrap().status, 429);
        assert_eq!(refused.unwrap().status, 404);
        assert!(wait.waits.borrow().is_empty());
    }

    #[test]
    fn tries_end_after_the_last_one_or_when_stop_is_pressed() {
        let wait = Noted::default();
        let got = retrying(
            answers((0..TRIES).map(|_| Err(WebError::TimedOut)).collect()),
            &wait,
            0,
        );
        assert_eq!(got.unwrap_err(), WebError::TimedOut);
        assert_eq!(wait.waits.borrow().len() as u32, TRIES - 1);
        assert_eq!(wait.waits.borrow().last(), Some(&MOST_BACKOFF));

        let stopped = Noted {
            stop_after: Some(1),
            ..Noted::default()
        };
        let got = retrying(answers(vec![reply(503, &[]), reply(200, &[])]), &stopped, 0);
        assert_eq!(got.unwrap().status, 503);
    }

    #[test]
    fn google_saying_slow_down_counts_as_busy() {
        let slow = Reply {
            status: 403,
            body: br#"{"error":{"errors":[{"reason":"userRateLimitExceeded"}]}}"#.to_vec(),
            ..Reply::default()
        };
        let denied = Reply {
            status: 403,
            body: br#"{"error":{"errors":[{"reason":"forbidden"}]}}"#.to_vec(),
            ..Reply::default()
        };
        assert!(busy(&slow));
        assert!(!busy(&denied));
    }

    #[test]
    fn web_dates_read_as_seconds_since_1970() {
        assert_eq!(http_date("Thu, 01 Jan 1970 00:00:00 GMT"), Some(0));
        assert_eq!(
            http_date("Wed, 21 Oct 2015 07:28:00 GMT"),
            Some(1_445_412_480)
        );
        assert_eq!(
            http_date("Sat, 29 Feb 2020 12:00:00 GMT"),
            Some(1_582_977_600)
        );
        assert_eq!(http_date("soon"), None);
        assert_eq!(http_date("Wed, 21 Foo 2015 07:28:00 GMT"), None);
    }

    #[test]
    fn the_log_shows_no_key_upload_link_or_file_id() {
        let upload = Call::put(
            "https://my.microsoftpersonalcontent.com/personal/abcdef0123456789/_api/v2.0/drive/items/01ABCDEFGHIJKLMNOPQRSTUVWXYZ/uploadSession?guid='0f7a'&tempauth=eyJ0eXAiOiJKV1Qi",
        )
        .bearer("ya29.secret-access-key")
        .bytes("application/octet-stream", b"photo bytes".to_vec());
        let drive = Call::put(
            "https://www.googleapis.com/upload/drive/v3/files?uploadType=resumable&upload_id=ADPycdvsecret",
        );

        let lines = [
            log_line(&upload, Ok(202), Duration::from_millis(12)),
            log_line(&drive, Ok(308), Duration::from_millis(5)),
        ];

        assert_eq!(
            lines[0],
            "202 12 ms PUT https://my.microsoftpersonalcontent.com/personal/abcdef0123456789/_api/v2.0/drive/items/…/uploadSession"
        );
        assert_eq!(
            lines[1],
            "308 5 ms PUT https://www.googleapis.com/upload/drive/v3/files"
        );
        for secret in ["ya29", "tempauth", "eyJ0", "ADPycdv", "photo", "01ABCDEFGH"] {
            assert!(lines.iter().all(|l| !l.contains(secret)), "{secret}");
        }
    }

    #[test]
    fn escaped_text_reads_back_as_it_was() {
        for text in ["plain", "a b&c=d", "ünï/cødé?#", "100%", ""] {
            assert_eq!(unescape(&escape(text)), text);
        }
        assert_eq!(unescape("a+b%2Fc"), "a b/c");
        assert_eq!(unescape("50%"), "50%");
        assert_eq!(unescape("%é"), "%é");
    }
}
