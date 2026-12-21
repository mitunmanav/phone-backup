//! Dropbox: the app's backups live in `Apps/Phone Backup`, the folder Dropbox gives an app of the
//! "App folder" kind; the app cannot see the rest of the user's Dropbox.

use crate::cloud::error::CloudError;
use crate::cloud::http::{Call, RealWait, Reply, Wait, Web, WebError};
use crate::cloud::kind::{AppIds, Kind};
use crate::cloud::remote::{Entry, PrintKind, Remote, Resume, Source, Space};
use crate::cloud::secret::Vault;
use crate::cloud::signin::{Keys, OAuth, connect};
use serde_json::{Value, json};
use std::io::{Read, SeekFrom, Write};
use std::sync::Arc;

/// Dropbox's addresses. The app always uses the real ones; tests point them at 127.0.0.1.
#[derive(Clone, Debug)]
pub struct DropboxEndpoints {
    pub auth: String,
    pub token: String,
    /// The API host for calls, without a slash at the end.
    pub api: String,
    /// The host files go up to and come down from.
    pub content: String,
}

impl DropboxEndpoints {
    pub fn real() -> DropboxEndpoints {
        DropboxEndpoints {
            auth: "https://www.dropbox.com/oauth2/authorize".into(),
            token: "https://api.dropboxapi.com/oauth2/token".into(),
            api: "https://api.dropboxapi.com".into(),
            content: "https://content.dropboxapi.com".into(),
        }
    }
}

/// The port the browser comes back to: Dropbox takes only the exact address the app was set up
/// with, `http://localhost:53139/` (docs/CLOUD-DEV.md).
pub const DROPBOX_PORT: u16 = 53139;

/// Reading and writing files in the app's folder, and the account's name and space.
const SCOPES: &str = "files.metadata.read files.content.read files.content.write account_info.read";

/// How Dropbox signs this app in: with PKCE alone, so no secret, and a key that lasts.
fn oauth(ids: &AppIds, ends: &DropboxEndpoints) -> OAuth {
    OAuth {
        company: "Dropbox",
        auth_url: ends.auth.clone(),
        token_url: ends.token.clone(),
        client_id: ids.dropbox.clone(),
        client_secret: None,
        scopes: SCOPES.into(),
        redirect_host: "localhost",
        port: Some(DROPBOX_PORT),
        extra: vec![("token_access_type", "offline")],
    }
}

/// One signed-in Dropbox account.
pub struct Dropbox {
    keys: Keys,
    ends: DropboxEndpoints,
    wait: Arc<dyn Wait + Send + Sync>,
    account: String,
}

impl Dropbox {
    /// Signs in in the browser, opened with `open`, and keeps the sign-in in `vault`.
    pub fn connect(
        ids: &AppIds,
        ends: DropboxEndpoints,
        vault: &Vault,
        open: &dyn Fn(&str) -> Result<(), String>,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Dropbox, CloudError> {
        let wait: Arc<dyn Wait + Send + Sync> = Arc::new(RealWait);
        let api = ends.api.clone();
        let (keys, account) = connect(
            &oauth(ids, &ends),
            &Web::new(),
            vault,
            Kind::Dropbox,
            open,
            cancelled,
            &|keys| {
                let me = rpc(keys, &api, "users/get_current_account", None, &*wait)?;
                Ok(me["email"]
                    .as_str()
                    .or(me["name"]["display_name"].as_str())
                    .unwrap_or("your Dropbox account")
                    .to_string())
            },
        )?;
        Ok(Dropbox {
            keys,
            ends,
            wait,
            account,
        })
    }

    /// The account `account`, signed in earlier, with its key in `vault`.
    pub fn saved(ids: &AppIds, ends: DropboxEndpoints, vault: &Vault, account: &str) -> Dropbox {
        Dropbox {
            keys: Keys::new(
                oauth(ids, &ends),
                Web::new(),
                vault.clone(),
                format!("{}/{account}", Kind::Dropbox.key()),
            ),
            ends,
            wait: Arc::new(RealWait),
            account: account.to_string(),
        }
    }

    /// The account's email.
    pub fn account(&self) -> &str {
        &self.account
    }
}

/// Calls the API route `route` with `arg` (none for routes that take `null`).
fn rpc(
    keys: &Keys,
    api: &str,
    route: &str,
    arg: Option<&Value>,
    wait: &dyn Wait,
) -> Result<Value, CloudError> {
    let call = Call::post(format!("{api}/2/{route}"));
    let call = match arg {
        Some(arg) => call.json(arg),
        None => call.bytes("application/json", b"null".to_vec()),
    };
    let reply = keys.send(&call, wait)?;
    if !reply.ok() {
        return Err(refused(&reply));
    }
    reply
        .json()
        .map_err(|e| CloudError::Other(e.words("Dropbox")))
}

/// The summary of a Dropbox refusal, such as `path/not_found/..`.
fn summary(reply: &Reply) -> String {
    reply.json().unwrap_or_default()["error_summary"]
        .as_str()
        .unwrap_or("")
        .to_string()
}

/// A refusal from Dropbox in words.
fn refused(reply: &Reply) -> CloudError {
    let why = summary(reply);
    if why.contains("insufficient_space") {
        return CloudError::Other(
            "Your Dropbox is full. Free up space there, then press Try again.".into(),
        );
    }
    let mut words = WebError::Status {
        code: reply.status,
        body: String::new(),
    }
    .words("Dropbox");
    if !why.is_empty() {
        words = format!("{words} Dropbox said: {why}");
    }
    CloudError::Other(words)
}

/// JSON for the `Dropbox-API-Arg` header, which must be plain ASCII: every other character is
/// written as `\uXXXX`, as Dropbox asks.
fn header_json(value: &Value) -> String {
    let mut out = String::new();
    for c in value.to_string().chars() {
        if c.is_ascii() {
            out.push(c);
        } else {
            let mut units = [0u16; 2];
            for u in c.encode_utf16(&mut units) {
                out.push_str(&format!("\\u{u:04x}"));
            }
        }
    }
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::cloud::test_server::{Answer, Seen, Server};
    use std::time::Duration;

    pub(crate) struct NoWait;
    impl Wait for NoWait {
        fn wait(&self, _: Duration) -> bool {
            true
        }
    }

    fn ids() -> AppIds {
        AppIds {
            dropbox: "db-key".into(),
            ..AppIds::default()
        }
    }

    fn ends(server: &Server) -> DropboxEndpoints {
        DropboxEndpoints {
            auth: "https://www.dropbox.com/oauth2/authorize".into(),
            token: server.url("/oauth2/token"),
            api: server.url(""),
            content: server.url("/content"),
        }
    }

    pub(crate) fn dropbox_page(seen: &Seen) -> Option<Answer> {
        if seen.path == "/oauth2/token" {
            assert!(!seen.text().contains("client_secret"));
            return Some(Answer::json(
                200,
                r#"{"access_token":"a1","expires_in":14400,"refresh_token":"r1","token_type":"bearer"}"#,
            ));
        }
        if seen.path == "/2/users/get_current_account" {
            assert_eq!(seen.text(), "null");
            return Some(Answer::json(
                200,
                r#"{"email":"anna@example.com","name":{"display_name":"Anna"}}"#,
            ));
        }
        None
    }

    #[test]
    fn connecting_comes_back_to_the_fixed_port_and_asks_for_a_key_that_lasts() {
        let server = Server::start(|seen| dropbox_page(seen).unwrap_or(Answer::status(404)));
        let vault = Vault::in_memory();
        let browser = |page: &str| {
            assert!(page.contains("token_access_type=offline"), "{page}");
            assert!(
                page.contains(&format!(
                    "redirect_uri=http%3A%2F%2Flocalhost%3A{DROPBOX_PORT}%2F"
                )),
                "{page}"
            );
            let state = page
                .split(['?', '&'])
                .find_map(|p| p.strip_prefix("state="))
                .unwrap()
                .to_string();
            std::thread::spawn(move || {
                use std::io::{Read, Write};
                let mut s = std::net::TcpStream::connect(("127.0.0.1", DROPBOX_PORT)).unwrap();
                write!(s, "GET /?state={state}&code=good HTTP/1.1\r\n\r\n").unwrap();
                let _ = s.read_to_end(&mut Vec::new());
            });
            Ok(())
        };

        let d = Dropbox::connect(&ids(), ends(&server), &vault, &browser, &|| false).unwrap();

        assert_eq!(d.account(), "anna@example.com");
        assert!(vault.read("dropbox/anna@example.com").is_some());
    }

    #[test]
    fn the_api_arg_header_is_plain_ascii() {
        let arg = json!({"path": "/Pixel/files/café 😀.jpg"});

        let header = header_json(&arg);

        assert!(header.is_ascii(), "{header}");
        assert_eq!(serde_json::from_str::<Value>(&header).unwrap(), arg);
    }
}
