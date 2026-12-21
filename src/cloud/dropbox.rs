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

/// Files up to this size go up in one request; bigger ones in an upload session.
const ONE_REQUEST: u64 = 8 << 20;
/// The size of each part of an upload session: a multiple of 4 MiB, as Dropbox asks.
const PART: u64 = 8 << 20;

impl Dropbox {
    fn rpc(&self, route: &str, arg: &Value) -> Result<Value, CloudError> {
        rpc(&self.keys, &self.ends.api, route, Some(arg), &*self.wait)
    }

    /// Calls `route` and gives its refusal as it came, for a caller that expects one kind.
    fn rpc_reply(&self, route: &str, arg: &Value) -> Result<Reply, CloudError> {
        self.keys.send(
            &Call::post(format!("{}/2/{route}", self.ends.api)).json(arg),
            &*self.wait,
        )
    }

    /// A call to the content host, with its argument in the `Dropbox-API-Arg` header.
    fn content(&self, route: &str, arg: &Value) -> Call {
        Call::post(format!("{}/2/{route}", self.ends.content))
            .header("Dropbox-API-Arg", header_json(arg))
    }

    fn files(&self, folder: &str, recursive: bool) -> Result<Vec<Value>, CloudError> {
        let first = self.rpc_reply(
            "files/list_folder",
            &json!({"path": path(folder), "recursive": recursive, "limit": 2000}),
        )?;
        if first.status == 409 && summary(&first).starts_with("path/not_found") {
            return Ok(Vec::new());
        }
        if !first.ok() {
            return Err(refused(&first));
        }
        let mut page = first
            .json()
            .map_err(|e| CloudError::Other(e.words("Dropbox")))?;
        let mut out = Vec::new();
        loop {
            out.extend(page["entries"].as_array().cloned().unwrap_or_default());
            if page["has_more"].as_bool() != Some(true) {
                return Ok(out);
            }
            let cursor = page["cursor"].as_str().unwrap_or("").to_string();
            page = self.rpc("files/list_folder/continue", &json!({"cursor": cursor}))?;
        }
    }

    /// Deletes `rel` into Dropbox's deleted files, where it stays recoverable; one that is not
    /// there is no error.
    fn delete(&self, rel: &str) -> Result<(), CloudError> {
        let reply = self.rpc_reply("files/delete_v2", &json!({"path": path(rel)}))?;
        if reply.ok() || reply.status == 409 && summary(&reply).contains("not_found") {
            return Ok(());
        }
        Err(refused(&reply))
    }
}

/// A path in the app's folder as Dropbox writes it: from `/`, and "" for the folder itself.
fn path(rel: &str) -> String {
    match rel {
        "" => String::new(),
        rel => format!("/{rel}"),
    }
}

/// A file as Dropbox lists it.
fn entry_of(file: &Value) -> Option<Entry> {
    let rel = file["path_display"]
        .as_str()?
        .trim_start_matches('/')
        .to_string();
    crate::disk::BackupRel::new(&rel)?;
    Some(Entry {
        rel,
        len: file["size"].as_u64().unwrap_or(0),
        print: file["content_hash"].as_str().map(str::to_string),
    })
}

impl Remote for Dropbox {
    fn kind(&self) -> Kind {
        Kind::Dropbox
    }

    fn account(&self) -> &str {
        &self.account
    }

    fn print_kind(&self) -> PrintKind {
        PrintKind::Dropbox
    }

    fn list(&self, folder: &str) -> Result<Vec<Entry>, CloudError> {
        let mut out: Vec<Entry> = self
            .files(folder, true)?
            .iter()
            .filter(|f| f[".tag"].as_str() == Some("file"))
            .filter_map(entry_of)
            .collect();
        out.sort_by(|a, b| a.rel.cmp(&b.rel));
        Ok(out)
    }

    fn folders(&self) -> Result<Vec<String>, CloudError> {
        let mut out: Vec<String> = self
            .files("", false)?
            .iter()
            .filter(|f| f[".tag"].as_str() == Some("folder"))
            .filter_map(|f| f["name"].as_str().map(str::to_string))
            .collect();
        out.sort();
        Ok(out)
    }

    fn upload(
        &self,
        rel: &str,
        src: &mut dyn Source,
        len: u64,
        resume: &dyn Resume,
        sent: &dyn Fn(u64),
    ) -> Result<Entry, CloudError> {
        if len > ONE_REQUEST || resume.load().is_some() {
            let file = self.upload_in_parts(rel, src, len, resume, sent)?;
            resume.clear();
            return entry_of(&file)
                .ok_or_else(|| CloudError::Other("Dropbox listed the file oddly.".into()));
        }
        let mut bytes = Vec::with_capacity(len as usize);
        src.take(len)
            .read_to_end(&mut bytes)
            .map_err(|e| CloudError::Other(format!("Could not read the file to send: {e}.")))?;
        let commit = commit(rel);
        let reply = self.keys.send(
            &self
                .content("files/upload", &commit)
                .bytes("application/octet-stream", bytes),
            &*self.wait,
        )?;
        if !reply.ok() {
            return Err(refused(&reply));
        }
        sent(len);
        let file = reply
            .json()
            .map_err(|e| CloudError::Other(e.words("Dropbox")))?;
        entry_of(&file).ok_or_else(|| CloudError::Other("Dropbox listed the file oddly.".into()))
    }

    fn download(&self, rel: &str, from: u64, to: &mut dyn Write) -> Result<(), CloudError> {
        let mut call = self.content("files/download", &json!({"path": path(rel)}));
        if from > 0 {
            call = call.header("Range", format!("bytes={from}-"));
        }
        let reply = self.keys.send_to(&call, to)?;
        match reply.status {
            200 if from == 0 => Ok(()),
            206 => Ok(()),
            _ => Err(refused(&reply)),
        }
    }

    fn rename(&self, from: &str, to: &str) -> Result<(), CloudError> {
        // A move onto a file is refused, so the one being replaced goes first.
        self.delete(to)?;
        self.rpc(
            "files/move_v2",
            &json!({"from_path": path(from), "to_path": path(to), "autorename": false}),
        )
        .map(drop)
    }

    fn trash(&self, rel: &str) -> Result<(), CloudError> {
        self.delete(rel)
    }

    fn space(&self) -> Result<Space, CloudError> {
        let usage = rpc(
            &self.keys,
            &self.ends.api,
            "users/get_space_usage",
            None,
            &*self.wait,
        )?;
        Ok(Space {
            account: self.account.clone(),
            used: usage["used"].as_u64().unwrap_or(0),
            total: usage["allocation"]["allocated"].as_u64(),
        })
    }

    fn sign_out(&self) -> Result<(), CloudError> {
        // Asking Dropbox to cancel the key is a courtesy: the key leaves this computer either way.
        let _ = rpc(
            &self.keys,
            &self.ends.api,
            "auth/token/revoke",
            None,
            &*self.wait,
        );
        self.keys.forget()
    }
}

impl Dropbox {
    /// Sends a file in parts through an upload session, carrying on a session saved in
    /// `resume`: Dropbox says which byte it expects when told the wrong one.
    fn upload_in_parts(
        &self,
        rel: &str,
        src: &mut dyn Source,
        len: u64,
        resume: &dyn Resume,
        sent: &dyn Fn(u64),
    ) -> Result<Value, CloudError> {
        let read_failed =
            |e: std::io::Error| CloudError::Other(format!("Could not read the file to send: {e}."));
        let mut part = vec![0u8; PART.min(len.max(1)) as usize];
        let mut read = |src: &mut dyn Source, at: u64, n: usize| -> Result<Vec<u8>, CloudError> {
            src.seek(SeekFrom::Start(at)).map_err(read_failed)?;
            src.read_exact(&mut part[..n]).map_err(read_failed)?;
            Ok(part[..n].to_vec())
        };
        let (session, mut at) = match resume.load() {
            // Dropbox tells the byte it expects at the first call.
            Some(id) => (id, 0),
            None => {
                let n = PART.min(len) as usize;
                let first = read(src, 0, n)?;
                let reply = self.keys.send(
                    &self
                        .content("files/upload_session/start", &json!({"close": false}))
                        .bytes("application/octet-stream", first),
                    &*self.wait,
                )?;
                if !reply.ok() {
                    return Err(refused(&reply));
                }
                let id = reply
                    .json()
                    .map_err(|e| CloudError::Other(e.words("Dropbox")))?["session_id"]
                    .as_str()
                    .map(str::to_string)
                    .ok_or_else(|| CloudError::Other("Dropbox gave no upload session.".into()))?;
                resume.save(&id);
                (id, n as u64)
            }
        };
        sent(at);
        let mut stalls = 0u32;
        loop {
            if crate::job::stopped() {
                return Err(CloudError::Stopped);
            }
            let last = len - at <= PART;
            let n = PART.min(len - at) as usize;
            let body = read(src, at, n)?;
            let cursor = json!({"session_id": session, "offset": at});
            let call = match last {
                true => self.content(
                    "files/upload_session/finish",
                    &json!({"cursor": cursor, "commit": commit(rel)}),
                ),
                false => self.content(
                    "files/upload_session/append_v2",
                    &json!({"cursor": cursor, "close": false}),
                ),
            }
            .bytes("application/octet-stream", body);
            match self.keys.send_once(&call)? {
                Ok(reply) if reply.ok() && last => {
                    sent(len);
                    return reply
                        .json()
                        .map_err(|e| CloudError::Other(e.words("Dropbox")));
                }
                Ok(reply) if reply.ok() => {
                    at += n as u64;
                    stalls = 0;
                }
                Ok(reply) if reply.status == 409 => {
                    let json = reply.json().unwrap_or_default();
                    match json["error"]["lookup_failed"]["correct_offset"].as_u64() {
                        Some(right) => at = right.min(len),
                        None if summary(&reply).contains("not_found") => {
                            resume.clear();
                            return Err(CloudError::Other(
                                "Dropbox ended the upload session. Press Try again to start that file again.".into(),
                            ));
                        }
                        None => return Err(refused(&reply)),
                    }
                }
                Ok(reply) if reply.status < 500 && reply.status != 429 => {
                    return Err(refused(&reply));
                }
                // Cut off or busy: the next try is told which byte Dropbox expects.
                _ => {
                    stalls += 1;
                    if stalls > 8
                        || !self
                            .wait
                            .wait(std::time::Duration::from_secs(1 << stalls.min(6)))
                    {
                        return Err(CloudError::Other(
                            "The connection to Dropbox kept dropping. The upload carries on from where it stopped next time.".into(),
                        ));
                    }
                }
            }
            sent(at);
        }
    }
}

/// Where and how an upload is saved: under its path, replacing a file there, without telling the
/// user's other devices about each file.
fn commit(rel: &str) -> Value {
    json!({"path": path(rel), "mode": "overwrite", "autorename": false, "mute": true})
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

    use std::collections::BTreeMap;
    use std::sync::Mutex;

    #[derive(Clone, Debug, Default)]
    struct UploadSession {
        got: Vec<u8>,
    }

    /// A Dropbox kept in memory behind the test server: files by lowercase path, as Dropbox
    /// keeps paths without case.
    #[derive(Default)]
    pub(crate) struct FakeDropbox {
        pub(crate) files: Mutex<BTreeMap<String, (String, Vec<u8>)>>,
        pub(crate) deleted: Mutex<Vec<String>>,
        sessions: Mutex<BTreeMap<String, UploadSession>>,
        pub(crate) page_size: usize,
        pub(crate) cut_next_part_at: Mutex<Option<usize>>,
        pub(crate) revoked: Mutex<bool>,
    }

    fn meta(display: &str, bytes: &[u8]) -> Value {
        let mut h = crate::cloud::hash::DropboxHash::default();
        h.update(bytes);
        json!({".tag": "file", "name": display.rsplit('/').next().unwrap(), "path_display": display, "path_lower": display.to_lowercase(), "size": bytes.len(), "content_hash": h.finish()})
    }

    fn conflict(summary: &str) -> Answer {
        Answer::json(
            409,
            &json!({"error_summary": summary, "error": {}}).to_string(),
        )
    }

    impl FakeDropbox {
        pub(crate) fn file(&self, path: &str) -> Option<Vec<u8>> {
            self.files
                .lock()
                .unwrap()
                .get(&path.to_lowercase())
                .map(|(_, b)| b.clone())
        }

        fn arg(seen: &Seen) -> Value {
            let header = seen.header("Dropbox-API-Arg").unwrap();
            assert!(header.is_ascii());
            serde_json::from_str(header).unwrap()
        }

        fn save(&self, commit: &Value, bytes: Vec<u8>) -> Answer {
            assert_eq!(commit["mode"], "overwrite");
            let display = commit["path"].as_str().unwrap().to_string();
            let m = meta(&display, &bytes);
            self.files
                .lock()
                .unwrap()
                .insert(display.to_lowercase(), (display, bytes));
            Answer::json(200, &m.to_string())
        }

        pub(crate) fn answer(&self, seen: &Seen) -> Answer {
            assert_eq!(seen.method, "POST", "every Dropbox call is a POST");
            let body: Value = serde_json::from_slice(&seen.body).unwrap_or(Value::Null);
            match seen.path.as_str() {
                "/2/files/list_folder" | "/2/files/list_folder/continue" => {
                    let (folder, recursive, start) = match body["cursor"].as_str() {
                        Some(c) => {
                            let (f, rest) = c.split_once('|').unwrap();
                            let (r, s) = rest.split_once('|').unwrap();
                            (f.to_string(), r == "1", s.parse::<usize>().unwrap())
                        }
                        None => (
                            body["path"].as_str().unwrap().to_lowercase(),
                            body["recursive"] == true,
                            0,
                        ),
                    };
                    let files = self.files.lock().unwrap();
                    let under: Vec<&(String, Vec<u8>)> = files
                        .iter()
                        .filter(|(lower, _)| {
                            folder.is_empty() || lower.starts_with(&format!("{folder}/"))
                        })
                        .map(|(_, f)| f)
                        .collect();
                    if !folder.is_empty() && under.is_empty() {
                        return conflict("path/not_found/..");
                    }
                    let mut entries: Vec<Value> = Vec::new();
                    if recursive {
                        entries.extend(under.iter().map(|(d, b)| meta(d, b)));
                    } else {
                        let mut names: Vec<String> = under
                            .iter()
                            .filter_map(|(d, _)| {
                                d.trim_start_matches('/')
                                    .split_once('/')
                                    .map(|(top, _)| top.to_string())
                            })
                            .collect();
                        names.dedup();
                        entries.extend(names.iter().map(|n| json!({".tag": "folder", "name": n, "path_display": format!("/{n}")})));
                    }
                    let size = if self.page_size == 0 {
                        2000
                    } else {
                        self.page_size
                    };
                    let page: Vec<Value> = entries.iter().skip(start).take(size).cloned().collect();
                    let more = start + size < entries.len();
                    let cursor = format!(
                        "{folder}|{}|{}",
                        if recursive { "1" } else { "0" },
                        start + size
                    );
                    Answer::json(
                        200,
                        &json!({"entries": page, "cursor": cursor, "has_more": more}).to_string(),
                    )
                }
                "/content/2/files/upload" => {
                    assert!(seen.body.len() as u64 <= ONE_REQUEST);
                    self.save(&FakeDropbox::arg(seen), seen.body.clone())
                }
                "/content/2/files/download" => {
                    let arg = FakeDropbox::arg(seen);
                    let Some(bytes) = self.file(arg["path"].as_str().unwrap()) else {
                        return conflict("path/not_found/..");
                    };
                    match seen.header("Range") {
                        Some(r) => {
                            let from: usize = r
                                .trim_start_matches("bytes=")
                                .trim_end_matches('-')
                                .parse()
                                .unwrap();
                            Answer::status(206).body(&bytes[from..])
                        }
                        None => Answer::status(200).body(&bytes),
                    }
                }
                "/content/2/files/upload_session/start" => {
                    let sid = format!("s{}", self.sessions.lock().unwrap().len() + 1);
                    let mut s = UploadSession::default();
                    s.got.extend_from_slice(&seen.body);
                    self.sessions.lock().unwrap().insert(sid.clone(), s);
                    Answer::json(200, &json!({"session_id": sid}).to_string())
                }
                "/content/2/files/upload_session/append_v2"
                | "/content/2/files/upload_session/finish" => {
                    let arg = FakeDropbox::arg(seen);
                    let sid = arg["cursor"]["session_id"].as_str().unwrap().to_string();
                    let offset = arg["cursor"]["offset"].as_u64().unwrap() as usize;
                    let mut sessions = self.sessions.lock().unwrap();
                    let Some(s) = sessions.get_mut(&sid) else {
                        return conflict("lookup_failed/not_found/");
                    };
                    if offset != s.got.len() {
                        return Answer::json(409, &json!({"error_summary": "lookup_failed/incorrect_offset/..", "error": {".tag": "lookup_failed", "lookup_failed": {".tag": "incorrect_offset", "correct_offset": s.got.len()}}}).to_string());
                    }
                    let mut body = seen.body.clone();
                    if let Some(cut) = self.cut_next_part_at.lock().unwrap().take() {
                        body.truncate(cut);
                        s.got.extend_from_slice(&body);
                        return Answer::status(503);
                    }
                    assert!(
                        body.len().is_multiple_of(4 << 20) || seen.path.ends_with("finish"),
                        "parts are multiples of 4 MiB"
                    );
                    s.got.extend_from_slice(&body);
                    if seen.path.ends_with("finish") {
                        let done = sessions.remove(&sid).unwrap();
                        drop(sessions);
                        return self.save(&arg["commit"], done.got);
                    }
                    Answer::json(200, "null")
                }
                "/2/files/delete_v2" => {
                    let lower = body["path"].as_str().unwrap().to_lowercase();
                    match self.files.lock().unwrap().remove(&lower) {
                        Some((d, _)) => {
                            self.deleted.lock().unwrap().push(d);
                            Answer::json(200, "{}")
                        }
                        None => conflict("path_lookup/not_found/.."),
                    }
                }
                "/2/files/move_v2" => {
                    assert_eq!(body["autorename"], false);
                    let to = body["to_path"].as_str().unwrap().to_string();
                    let mut files = self.files.lock().unwrap();
                    if files.contains_key(&to.to_lowercase()) {
                        return conflict("to/conflict/file/..");
                    }
                    let (_, bytes) = files
                        .remove(&body["from_path"].as_str().unwrap().to_lowercase())
                        .unwrap();
                    let m = meta(&to, &bytes);
                    files.insert(to.to_lowercase(), (to, bytes));
                    Answer::json(200, &json!({"metadata": m}).to_string())
                }
                "/2/users/get_space_usage" => Answer::json(
                    200,
                    r#"{"used":2048,"allocation":{".tag":"individual","allocated":2147483648}}"#,
                ),
                "/2/auth/token/revoke" => {
                    *self.revoked.lock().unwrap() = true;
                    Answer::json(200, "null")
                }
                _ => dropbox_page(seen).unwrap_or(Answer::status(404)),
            }
        }
    }

    pub(crate) fn dropbox_with(fake: FakeDropbox) -> (Dropbox, Arc<FakeDropbox>, Server) {
        let fake = Arc::new(fake);
        let f = fake.clone();
        let server = Server::start(move |seen| f.answer(seen));
        let vault = Vault::in_memory();
        vault.save("dropbox/anna@example.com", "r1").unwrap();
        let mut d = Dropbox::saved(&ids(), ends(&server), &vault, "anna@example.com");
        d.wait = Arc::new(NoWait);
        (d, fake, server)
    }

    fn send(d: &Dropbox, rel: &str, bytes: &[u8]) -> Entry {
        d.upload(
            rel,
            &mut std::io::Cursor::new(bytes.to_vec()),
            bytes.len() as u64,
            &crate::cloud::remote::NoResume,
            &|_| {},
        )
        .unwrap()
    }

    #[test]
    fn a_small_file_goes_up_in_one_request_with_its_content_hash() {
        let (d, fake, _server) = dropbox_with(FakeDropbox::default());

        let got = send(&d, "Pixel_1/files/Café.jpg", b"photo");
        send(&d, "Pixel_1/files/Café.jpg", b"photo two");

        assert_eq!(fake.file("/Pixel_1/files/Café.jpg").unwrap(), b"photo two");
        let mut h = crate::cloud::hash::DropboxHash::default();
        h.update(b"photo");
        assert_eq!(got.print, Some(h.finish()));
        assert_eq!(got.rel, "Pixel_1/files/Café.jpg");
    }

    #[test]
    fn a_listing_reads_every_page_and_a_missing_folder_holds_nothing() {
        let (d, _fake, _server) = dropbox_with(FakeDropbox {
            page_size: 1,
            ..FakeDropbox::default()
        });
        send(&d, "Pixel_1/files/a.jpg", b"photo");
        send(&d, "Pixel_1/files/b/c.txt", b"text");
        send(&d, "Galaxy_2/files/d.txt", b"other");

        let listed: Vec<String> = d
            .list("Pixel_1")
            .unwrap()
            .into_iter()
            .map(|e| e.rel)
            .collect();

        assert_eq!(listed, ["Pixel_1/files/a.jpg", "Pixel_1/files/b/c.txt"]);
        assert_eq!(d.folders().unwrap(), ["Galaxy_2", "Pixel_1"]);
        assert!(d.list("Nothing").unwrap().is_empty());
    }

    #[test]
    fn a_move_onto_a_file_deletes_that_one_first_into_dropboxs_deleted_files() {
        let (d, fake, _server) = dropbox_with(FakeDropbox::default());
        send(&d, "Pixel_1/files/a.txt", b"v1");
        send(&d, "Pixel_1/files/b.txt", b"old b");

        d.rename("Pixel_1/files/a.txt", "Pixel_1/history/r1/files/a.txt")
            .unwrap();
        d.rename("Pixel_1/history/r1/files/a.txt", "Pixel_1/files/b.txt")
            .unwrap();
        d.trash("Pixel_1/files/never.txt").unwrap();

        assert_eq!(fake.file("/Pixel_1/files/b.txt").unwrap(), b"v1");
        assert_eq!(*fake.deleted.lock().unwrap(), ["/Pixel_1/files/b.txt"]);
    }

    #[test]
    fn a_download_can_start_part_way_and_signing_out_cancels_the_key() {
        let (d, fake, _server) = dropbox_with(FakeDropbox::default());
        send(&d, "Pixel_1/files/a.txt", b"0123456789");

        let mut rest = Vec::new();
        d.download("Pixel_1/files/a.txt", 7, &mut rest).unwrap();
        let space = d.space().unwrap();
        d.sign_out().unwrap();

        assert_eq!(rest, b"789");
        assert_eq!((space.used, space.total), (2048, Some(2_147_483_648)));
        assert!(*fake.revoked.lock().unwrap());
        assert_eq!(d.space().unwrap_err(), CloudError::SignInAgain("Dropbox"));
    }

    #[derive(Default)]
    struct Kept(Mutex<Option<String>>);

    impl Resume for Kept {
        fn load(&self) -> Option<String> {
            self.0.lock().unwrap().clone()
        }
        fn save(&self, session: &str) {
            *self.0.lock().unwrap() = Some(session.into());
        }
        fn clear(&self) {
            *self.0.lock().unwrap() = None;
        }
    }

    fn video(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i * 13 % 241) as u8).collect()
    }

    #[test]
    fn a_big_file_goes_up_in_parts_of_4_mib_multiples() {
        let (d, fake, _server) = dropbox_with(FakeDropbox::default());
        let bytes = video(2 * PART as usize + 4321);

        let got = d
            .upload(
                "Pixel_1/files/v.mp4",
                &mut std::io::Cursor::new(bytes.clone()),
                bytes.len() as u64,
                &Kept::default(),
                &|_| {},
            )
            .unwrap();

        assert_eq!(fake.file("/Pixel_1/files/v.mp4").unwrap(), bytes);
        let mut h = crate::cloud::hash::DropboxHash::default();
        h.update(&bytes);
        assert_eq!(got.print, Some(h.finish()));
    }

    #[test]
    fn a_part_cut_off_or_a_restart_carries_on_from_the_byte_dropbox_expects() {
        let (mut d, fake, _server) = dropbox_with(FakeDropbox {
            cut_next_part_at: Mutex::new(Some(1_000_000)),
            ..FakeDropbox::default()
        });
        let bytes = video(2 * PART as usize + 9);
        let kept = Kept::default();
        struct Stopped;
        impl Wait for Stopped {
            fn wait(&self, _: Duration) -> bool {
                false
            }
        }
        d.wait = Arc::new(Stopped);
        let len = bytes.len() as u64;
        assert!(
            d.upload(
                "Pixel_1/files/v.mp4",
                &mut std::io::Cursor::new(bytes.clone()),
                len,
                &kept,
                &|_| {}
            )
            .is_err()
        );
        assert!(kept.load().is_some());

        d.wait = Arc::new(NoWait);
        d.upload(
            "Pixel_1/files/v.mp4",
            &mut std::io::Cursor::new(bytes.clone()),
            len,
            &kept,
            &|_| {},
        )
        .unwrap();

        assert_eq!(fake.file("/Pixel_1/files/v.mp4").unwrap(), bytes);
        assert!(kept.load().is_none());
    }

    #[test]
    fn the_api_arg_header_is_plain_ascii() {
        let arg = json!({"path": "/Pixel/files/café 😀.jpg"});

        let header = header_json(&arg);

        assert!(header.is_ascii(), "{header}");
        assert_eq!(serde_json::from_str::<Value>(&header).unwrap(), arg);
    }
}
