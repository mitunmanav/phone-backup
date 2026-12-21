//! Google Drive: the app's backups live in `My Drive/Phone Backup`, made by the app. The app
//! asks only for `drive.file`, which lets it see and change the files it made and nothing else
//! in the user's Drive; Google lists it as a non-sensitive permission.

use crate::cloud::error::CloudError;
use crate::cloud::http::{RealWait, Wait, Web};
use crate::cloud::kind::{AppIds, Kind};
use crate::cloud::secret::Vault;
use crate::cloud::signin::{Keys, OAuth, connect};
use serde_json::Value;
use std::sync::Arc;

/// Google's addresses. The app always uses the real ones; tests point them at 127.0.0.1.
#[derive(Clone, Debug)]
pub struct GoogleEndpoints {
    pub auth: String,
    pub token: String,
    pub revoke: String,
    /// The Drive API's host, without a slash at the end.
    pub api: String,
}

impl GoogleEndpoints {
    pub fn real() -> GoogleEndpoints {
        GoogleEndpoints {
            auth: "https://accounts.google.com/o/oauth2/v2/auth".into(),
            token: "https://oauth2.googleapis.com/token".into(),
            revoke: "https://oauth2.googleapis.com/revoke".into(),
            api: "https://www.googleapis.com".into(),
        }
    }
}

/// The one permission asked for: the files this app made, and nothing else in the Drive.
const SCOPE: &str = "https://www.googleapis.com/auth/drive.file";

/// How Google signs this app in.
fn oauth(ids: &AppIds, ends: &GoogleEndpoints) -> OAuth {
    OAuth {
        company: "Google",
        auth_url: ends.auth.clone(),
        token_url: ends.token.clone(),
        client_id: ids.google.clone(),
        client_secret: Some(ids.google_secret.clone()).filter(|s| !s.is_empty()),
        scopes: SCOPE.into(),
        redirect_host: "127.0.0.1",
        port: None,
        // A key that lasts, asked for anew each sign-in so Google always gives one.
        extra: vec![("access_type", "offline"), ("prompt", "consent")],
    }
}

/// One signed-in Google account's Drive.
pub struct GoogleDrive {
    keys: Keys,
    ends: GoogleEndpoints,
    wait: Arc<dyn Wait + Send + Sync>,
    account: String,
}

impl GoogleDrive {
    /// Signs in in the browser, opened with `open`, and keeps the sign-in in `vault`.
    pub fn connect(
        ids: &AppIds,
        ends: GoogleEndpoints,
        vault: &Vault,
        open: &dyn Fn(&str) -> Result<(), String>,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<GoogleDrive, CloudError> {
        let wait: Arc<dyn Wait + Send + Sync> = Arc::new(RealWait);
        let o = oauth(ids, &ends);
        let api = ends.api.clone();
        let (keys, account) = connect(
            &o,
            &Web::new(),
            vault,
            Kind::GoogleDrive,
            open,
            cancelled,
            &|keys| {
                let about = about(keys, &api, &*wait)?;
                Ok(account_of(&about))
            },
        )?;
        Ok(GoogleDrive {
            keys,
            ends,
            wait,
            account,
        })
    }

    /// The account `account`, signed in earlier, with its key in `vault`.
    pub fn saved(ids: &AppIds, ends: GoogleEndpoints, vault: &Vault, account: &str) -> GoogleDrive {
        GoogleDrive {
            keys: Keys::new(
                oauth(ids, &ends),
                Web::new(),
                vault.clone(),
                format!("{}/{account}", Kind::GoogleDrive.key()),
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

/// Drive's `about` for the account: who it is and how full.
fn about(keys: &Keys, api: &str, wait: &dyn Wait) -> Result<Value, CloudError> {
    let url = format!(
        "{api}/drive/v3/about?fields=user(emailAddress,displayName),storageQuota(limit,usage)"
    );
    let reply = keys.send(&crate::cloud::http::Call::get(url), wait)?;
    if !reply.ok() {
        return Err(refused(&reply));
    }
    reply
        .json()
        .map_err(|e| CloudError::Other(e.words("Google")))
}

/// The account's email, or its name when Google gives no email.
fn account_of(about: &Value) -> String {
    let user = &about["user"];
    user["emailAddress"]
        .as_str()
        .or(user["displayName"].as_str())
        .unwrap_or("your Google account")
        .to_string()
}

/// A refusal from Google, with the reason Google gave when it gave one.
fn refused(reply: &crate::cloud::http::Reply) -> CloudError {
    let json = reply.json().unwrap_or_default();
    let why = json["error"]["message"].as_str().unwrap_or("");
    let mut words = crate::cloud::http::WebError::Status {
        code: reply.status,
        body: String::new(),
    }
    .words("Google");
    if !why.is_empty() {
        words = format!("{words} Google said: {why}");
    }
    CloudError::Other(words)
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

    pub(crate) fn ids() -> AppIds {
        AppIds {
            google: "app-id".into(),
            google_secret: "not-secret".into(),
            ..AppIds::default()
        }
    }

    fn ends(server: &Server) -> GoogleEndpoints {
        GoogleEndpoints {
            auth: "https://accounts.google.com/o/oauth2/v2/auth".into(),
            token: server.url("/token"),
            revoke: server.url("/revoke"),
            api: server.url(""),
        }
    }

    /// Plays the browser: comes back to the app with a good code.
    pub(crate) fn browser(page: &str) -> Result<(), String> {
        let field = |name: &str| {
            page.split(['?', '&'])
                .find_map(|p| p.strip_prefix(&format!("{name}=")))
                .map(crate::cloud::http::unescape)
                .unwrap_or_default()
        };
        assert_eq!(field("scope"), SCOPE);
        assert_eq!(field("access_type"), "offline");
        let (redirect, state) = (field("redirect_uri"), field("state"));
        std::thread::spawn(move || {
            let port: u16 = redirect
                .trim_start_matches("http://127.0.0.1:")
                .trim_end_matches('/')
                .parse()
                .unwrap();
            let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
            use std::io::{Read, Write};
            write!(s, "GET /?state={state}&code=good HTTP/1.1\r\n\r\n").unwrap();
            let _ = s.read_to_end(&mut Vec::new());
        });
        Ok(())
    }

    pub(crate) fn google(seen: &Seen) -> Option<Answer> {
        let path = seen.path.as_str();
        if path == "/token" {
            return Some(Answer::json(
                200,
                r#"{"access_token":"a1","expires_in":3599,"refresh_token":"r1"}"#,
            ));
        }
        if path.starts_with("/drive/v3/about") {
            assert_eq!(seen.header("authorization"), Some("Bearer a1"));
            return Some(Answer::json(
                200,
                r#"{"user":{"emailAddress":"anna@gmail.com","displayName":"Anna"},"storageQuota":{"limit":"16106127360","usage":"1073741824"}}"#,
            ));
        }
        None
    }

    #[test]
    fn connecting_signs_in_and_keeps_the_key_under_the_accounts_email() {
        let server = Server::start(|seen| google(seen).unwrap_or(Answer::status(404)));
        let vault = Vault::in_memory();

        let drive =
            GoogleDrive::connect(&ids(), ends(&server), &vault, &browser, &|| false).unwrap();

        assert_eq!(drive.account(), "anna@gmail.com");
        assert_eq!(
            vault
                .read("gdrive/anna@gmail.com")
                .as_deref()
                .map(|s| s.as_str()),
            Some("r1")
        );
    }

    #[test]
    fn an_account_with_no_email_is_named_by_its_name() {
        let about: Value = serde_json::from_str(r#"{"user":{"displayName":"Anna"}}"#).unwrap();
        assert_eq!(account_of(&about), "Anna");
        assert_eq!(account_of(&Value::Null), "your Google account");
    }
}
