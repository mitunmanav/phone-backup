//! OneDrive: the app's backups live in `Apps/Phone Backup`, the folder Microsoft gives each app.
//! The app asks only for `Files.ReadWrite.AppFolder`, which reaches that folder and nothing else
//! in the user's OneDrive, plus the account's name to show who is signed in.

use crate::cloud::error::CloudError;
use crate::cloud::http::{Call, RealWait, Reply, Wait, Web, WebError, escape};
use crate::cloud::kind::{AppIds, Kind};
use crate::cloud::remote::{Entry, PrintKind, Remote, Resume, Source, Space, parent};
use crate::cloud::secret::Vault;
use crate::cloud::signin::{Keys, OAuth, connect};
use serde_json::{Value, json};
use std::io::{Read, SeekFrom, Write};
use std::sync::Arc;

/// Microsoft's addresses. The app always uses the real ones; tests point them at 127.0.0.1.
#[derive(Clone, Debug)]
pub struct MicrosoftEndpoints {
    pub auth: String,
    pub token: String,
    /// Microsoft Graph, with its version, without a slash at the end.
    pub graph: String,
}

impl MicrosoftEndpoints {
    pub fn real() -> MicrosoftEndpoints {
        MicrosoftEndpoints {
            auth: "https://login.microsoftonline.com/common/oauth2/v2.0/authorize".into(),
            token: "https://login.microsoftonline.com/common/oauth2/v2.0/token".into(),
            graph: "https://graph.microsoft.com/v1.0".into(),
        }
    }
}

/// The app's own folder, a key that lasts, and the account's name.
const SCOPES: &str = "Files.ReadWrite.AppFolder offline_access User.Read";

/// How Microsoft signs this app in: a public client, so no secret.
fn oauth(ids: &AppIds, ends: &MicrosoftEndpoints) -> OAuth {
    OAuth {
        company: "Microsoft",
        auth_url: ends.auth.clone(),
        token_url: ends.token.clone(),
        client_id: ids.microsoft.clone(),
        client_secret: None,
        scopes: SCOPES.into(),
        redirect_host: "localhost",
        port: None,
        extra: Vec::new(),
    }
}

/// One signed-in Microsoft account's OneDrive.
pub struct OneDrive {
    keys: Keys,
    ends: MicrosoftEndpoints,
    wait: Arc<dyn Wait + Send + Sync>,
    account: String,
}

impl OneDrive {
    /// Signs in in the browser, opened with `open`, and keeps the sign-in in `vault`.
    pub fn connect(
        ids: &AppIds,
        ends: MicrosoftEndpoints,
        vault: &Vault,
        open: &dyn Fn(&str) -> Result<(), String>,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<OneDrive, CloudError> {
        let wait: Arc<dyn Wait + Send + Sync> = Arc::new(RealWait);
        let graph = ends.graph.clone();
        let (keys, account) = connect(
            &oauth(ids, &ends),
            &Web::new(),
            vault,
            Kind::OneDrive,
            open,
            cancelled,
            &|keys| whose(keys, &graph, &*wait),
        )?;
        Ok(OneDrive {
            keys,
            ends,
            wait,
            account,
        })
    }

    /// The account `account`, signed in earlier, with its key in `vault`.
    pub fn saved(ids: &AppIds, ends: MicrosoftEndpoints, vault: &Vault, account: &str) -> OneDrive {
        OneDrive {
            keys: Keys::new(
                oauth(ids, &ends),
                Web::new(),
                vault.clone(),
                format!("{}/{account}", Kind::OneDrive.key()),
            ),
            ends,
            wait: Arc::new(RealWait),
            account: account.to_string(),
        }
    }

    /// The account's email or sign-in name.
    pub fn account(&self) -> &str {
        &self.account
    }
}

/// The account's email, or the name it signs in with.
fn whose(keys: &Keys, graph: &str, wait: &dyn Wait) -> Result<String, CloudError> {
    let reply = keys.send(
        &Call::get(format!("{graph}/me?$select=mail,userPrincipalName")),
        wait,
    )?;
    if !reply.ok() {
        return Err(refused(&reply));
    }
    let me = reply
        .json()
        .map_err(|e| CloudError::Other(e.words("Microsoft")))?;
    Ok(me["mail"]
        .as_str()
        .or(me["userPrincipalName"].as_str())
        .unwrap_or("your Microsoft account")
        .to_string())
}

/// A refusal from Microsoft, with the reason it gave when it gave one.
fn refused(reply: &Reply) -> CloudError {
    let json = reply.json().unwrap_or_default();
    let code = json["error"]["code"].as_str().unwrap_or("");
    if code == "quotaLimitReached" || reply.status == 507 {
        return CloudError::Other(
            "Your OneDrive is full. Free up space there, then press Try again.".into(),
        );
    }
    let mut words = WebError::Status {
        code: reply.status,
        body: String::new(),
    }
    .words("Microsoft");
    if let Some(why) = json["error"]["message"].as_str().filter(|w| !w.is_empty()) {
        words = format!("{words} Microsoft said: {why}");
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

    fn ids() -> AppIds {
        AppIds {
            microsoft: "ms-app".into(),
            ..AppIds::default()
        }
    }

    fn ends(server: &Server) -> MicrosoftEndpoints {
        MicrosoftEndpoints {
            auth: "https://login.microsoftonline.com/common/oauth2/v2.0/authorize".into(),
            token: server.url("/token"),
            graph: server.url("/v1.0"),
        }
    }

    fn browser(page: &str) -> Result<(), String> {
        let field = |name: &str| {
            page.split(['?', '&'])
                .find_map(|p| p.strip_prefix(&format!("{name}=")))
                .map(crate::cloud::http::unescape)
                .unwrap_or_default()
        };
        assert_eq!(field("scope"), SCOPES);
        let (redirect, state) = (field("redirect_uri"), field("state"));
        assert!(redirect.starts_with("http://localhost:"), "{redirect}");
        std::thread::spawn(move || {
            let port: u16 = redirect
                .trim_start_matches("http://localhost:")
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

    pub(crate) fn microsoft(seen: &Seen) -> Option<Answer> {
        if seen.path == "/token" {
            assert!(
                !seen.text().contains("client_secret"),
                "a public client has no secret"
            );
            return Some(Answer::json(
                200,
                r#"{"access_token":"a1","expires_in":3600,"refresh_token":"r1"}"#,
            ));
        }
        if seen.path.starts_with("/v1.0/me?") {
            return Some(Answer::json(
                200,
                r#"{"mail":null,"userPrincipalName":"anna@outlook.com"}"#,
            ));
        }
        None
    }

    #[test]
    fn connecting_signs_in_without_a_secret_and_names_the_account() {
        let server = Server::start(|seen| microsoft(seen).unwrap_or(Answer::status(404)));
        let vault = Vault::in_memory();

        let drive = OneDrive::connect(&ids(), ends(&server), &vault, &browser, &|| false).unwrap();

        assert_eq!(drive.account(), "anna@outlook.com");
        assert!(vault.read("onedrive/anna@outlook.com").is_some());
    }

    #[test]
    fn a_full_onedrive_says_so_in_plain_words() {
        let full = Reply {
            status: 507,
            body: br#"{"error":{"code":"quotaLimitReached","message":"Insufficient Space"}}"#
                .to_vec(),
            ..Reply::default()
        };
        assert!(
            refused(&full)
                .to_string()
                .starts_with("Your OneDrive is full")
        );
    }
}
