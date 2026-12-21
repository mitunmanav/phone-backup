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
    /// A client that checks certificates against Windows' own store.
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
        let (mut reply, body) = self.start(call)?;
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
        let response = self.agent.run(request).map_err(failed)?;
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
    match e {
        ureq::Error::HostNotFound | ureq::Error::ConnectionFailed => WebError::Offline,
        ureq::Error::Timeout(_) => WebError::TimedOut,
        ureq::Error::Io(e) => of_io(&e),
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
