//! Google Drive: the app's backups live in `My Drive/Phone Backup`, made by the app. The app
//! asks only for `drive.file`, which lets it see and change the files it made and nothing else
//! in the user's Drive; Google lists it as a non-sensitive permission.

use crate::cloud::error::CloudError;
use crate::cloud::http::{Call, RealWait, Reply, Wait, Web, escape};
use crate::cloud::kind::{AppIds, Kind};
use crate::cloud::remote::{Entry, PrintKind, Remote, Resume, Source, Space, parent};
use crate::cloud::secret::Vault;
use crate::cloud::signin::{Keys, OAuth, connect};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::sync::{Arc, Mutex};

/// The app's folder in My Drive.
const ROOT_NAME: &str = "Phone Backup";
const FOLDER: &str = "application/vnd.google-apps.folder";
/// The fields asked for each file.
const FILE_FIELDS: &str = "id,name,parents,mimeType,size,sha256Checksum";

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
    /// The app's folders and files by path, read once and kept up to date by this app's own
    /// changes; read again by every full listing.
    tree: Mutex<Option<Tree>>,
}

/// A file or folder of the app's in Drive.
#[derive(Clone, Debug)]
struct Node {
    id: String,
    folder: bool,
    len: u64,
    sha256: Option<String>,
}

/// The app's folder in Drive and everything in it, by path from it.
#[derive(Clone, Debug, Default)]
struct Tree {
    root: Option<String>,
    nodes: BTreeMap<String, Node>,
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
            tree: Mutex::new(None),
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
            tree: Mutex::new(None),
        }
    }

    /// The account's email.
    pub fn account(&self) -> &str {
        &self.account
    }

    fn send(&self, call: Call) -> Result<Reply, CloudError> {
        self.keys.send(&call, &*self.wait)
    }

    /// Sends `call` and reads its answer as JSON; a refusal is told in words.
    fn ask(&self, call: Call) -> Result<Value, CloudError> {
        let reply = self.send(call)?;
        if !reply.ok() {
            return Err(refused(&reply));
        }
        reply
            .json()
            .map_err(|e| CloudError::Other(e.words("Google")))
    }

    fn api(&self, path: &str) -> String {
        format!("{}{path}", self.ends.api)
    }

    /// Every file and folder the app made, read anew from Drive.
    fn read_tree(&self) -> Result<Tree, CloudError> {
        let mut all: Vec<Value> = Vec::new();
        let mut page = String::new();
        loop {
            let mut url = self.api(&format!(
                "/drive/v3/files?q={}&fields=nextPageToken,files({FILE_FIELDS})&pageSize=1000&spaces=drive",
                escape("trashed=false")
            ));
            if !page.is_empty() {
                url.push_str(&format!("&pageToken={}", escape(&page)));
            }
            let json = self.ask(Call::get(url))?;
            all.extend(json["files"].as_array().cloned().unwrap_or_default());
            match json["nextPageToken"].as_str() {
                Some(next) if !next.is_empty() => page = next.to_string(),
                _ => break,
            }
        }
        Ok(tree_of(&all))
    }

    /// Runs `f` on the tree, reading it first if it was not read yet.
    fn with_tree<T>(&self, f: impl FnOnce(&mut Tree) -> T) -> Result<T, CloudError> {
        let mut held = self.tree.lock().unwrap_or_else(|e| e.into_inner());
        if held.is_none() {
            *held = Some(self.read_tree()?);
        }
        Ok(f(held.as_mut().unwrap_or_else(|| unreachable!())))
    }

    fn node(&self, rel: &str) -> Result<Option<Node>, CloudError> {
        self.with_tree(|t| t.nodes.get(rel).cloned())
    }

    /// The id of the folder `rel` ("" for the app's own folder), made with its parents when it
    /// is not there.
    fn folder(&self, rel: &str) -> Result<String, CloudError> {
        let root = match self.with_tree(|t| t.root.clone())? {
            Some(root) => root,
            None => {
                let id = self.make_folder(ROOT_NAME, None)?;
                self.with_tree(|t| t.root = Some(id.clone()))?;
                id
            }
        };
        let mut id = root;
        let mut path = String::new();
        for part in rel.split('/').filter(|p| !p.is_empty()) {
            path = if path.is_empty() {
                part.to_string()
            } else {
                format!("{path}/{part}")
            };
            id = match self.node(&path)? {
                Some(n) if n.folder => n.id,
                Some(_) => {
                    return Err(CloudError::Other(format!(
                        "{path} in Google Drive is a file where the app keeps a folder."
                    )));
                }
                None => {
                    let made = self.make_folder(part, Some(&id))?;
                    let node = Node {
                        id: made.clone(),
                        folder: true,
                        len: 0,
                        sha256: None,
                    };
                    self.with_tree(|t| t.nodes.insert(path.clone(), node))?;
                    made
                }
            };
        }
        Ok(id)
    }

    fn make_folder(&self, name: &str, parent: Option<&str>) -> Result<String, CloudError> {
        let mut meta = json!({"name": name, "mimeType": FOLDER});
        if let Some(parent) = parent {
            meta["parents"] = json!([parent]);
        }
        let json = self.ask(Call::post(self.api("/drive/v3/files?fields=id")).json(&meta))?;
        json["id"]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| CloudError::Other("Google gave no id for a new folder.".into()))
    }

    /// Notes the file Google just made or changed at `rel`, and gives it as an [`Entry`].
    fn noted(&self, rel: &str, file: &Value) -> Result<Entry, CloudError> {
        let node = node_of(file);
        let entry = Entry {
            rel: rel.to_string(),
            len: node.len,
            print: node.sha256.clone(),
        };
        self.with_tree(|t| t.nodes.insert(rel.to_string(), node))?;
        Ok(entry)
    }
}

/// A file or folder as Drive lists it.
fn node_of(file: &Value) -> Node {
    Node {
        id: file["id"].as_str().unwrap_or("").to_string(),
        folder: file["mimeType"].as_str() == Some(FOLDER),
        len: file["size"]
            .as_str()
            .and_then(|s| s.parse().ok())
            .or_else(|| file["size"].as_u64())
            .unwrap_or(0),
        sha256: file["sha256Checksum"].as_str().map(str::to_ascii_lowercase),
    }
}

/// The app's tree from everything Drive lists for it: the folder named [`ROOT_NAME`] that no
/// other listed folder holds, and the paths of everything under it. Of two files with one name
/// in one folder (Drive allows it), the first listed is used.
fn tree_of(files: &[Value]) -> Tree {
    let ids: BTreeMap<&str, &Value> = files
        .iter()
        .filter_map(|f| Some((f["id"].as_str()?, f)))
        .collect();
    let parent_of = |f: &Value| f["parents"][0].as_str().map(str::to_string);
    let root = files
        .iter()
        .find(|f| {
            f["name"].as_str() == Some(ROOT_NAME)
                && f["mimeType"].as_str() == Some(FOLDER)
                && parent_of(f).is_none_or(|p| !ids.contains_key(p.as_str()))
        })
        .and_then(|f| f["id"].as_str())
        .map(str::to_string);
    let mut tree = Tree {
        root: root.clone(),
        nodes: BTreeMap::new(),
    };
    let Some(root) = root else {
        return tree;
    };
    // The path of each id, worked out from its parents; None when it is not under the root.
    let mut paths: BTreeMap<String, Option<String>> = BTreeMap::new();
    paths.insert(root.clone(), Some(String::new()));
    fn path_of(
        id: &str,
        ids: &BTreeMap<&str, &Value>,
        paths: &mut BTreeMap<String, Option<String>>,
        depth: usize,
    ) -> Option<String> {
        if let Some(known) = paths.get(id) {
            return known.clone();
        }
        let file = ids.get(id)?;
        let name = file["name"].as_str()?;
        let parent = file["parents"][0].as_str()?;
        let found = match depth < 64 {
            true => path_of(parent, ids, paths, depth + 1),
            false => None,
        }
        .map(|p| {
            if p.is_empty() {
                name.to_string()
            } else {
                format!("{p}/{name}")
            }
        });
        paths.insert(id.to_string(), found.clone());
        found
    }
    for file in files {
        let Some(id) = file["id"].as_str() else {
            continue;
        };
        if id == root {
            continue;
        }
        if let Some(path) = path_of(id, &ids, &mut paths, 0)
            && !path.is_empty()
            && crate::disk::BackupRel::new(&path).is_some()
        {
            tree.nodes.entry(path).or_insert_with(|| node_of(file));
        }
    }
    tree
}

impl Remote for GoogleDrive {
    fn kind(&self) -> Kind {
        Kind::GoogleDrive
    }

    fn print_kind(&self) -> PrintKind {
        PrintKind::Sha256
    }

    fn list(&self, folder: &str) -> Result<Vec<Entry>, CloudError> {
        let tree = self.read_tree()?;
        let prefix = format!("{folder}/");
        let out = tree
            .nodes
            .iter()
            .filter(|(rel, n)| !n.folder && (folder.is_empty() || rel.starts_with(&prefix)))
            .map(|(rel, n)| Entry {
                rel: rel.clone(),
                len: n.len,
                print: n.sha256.clone(),
            })
            .collect();
        *self.tree.lock().unwrap_or_else(|e| e.into_inner()) = Some(tree);
        Ok(out)
    }

    fn folders(&self) -> Result<Vec<String>, CloudError> {
        let tree = self.read_tree()?;
        let out = tree
            .nodes
            .iter()
            .filter(|(rel, n)| n.folder && !rel.contains('/'))
            .map(|(rel, _)| rel.clone())
            .collect();
        *self.tree.lock().unwrap_or_else(|e| e.into_inner()) = Some(tree);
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
        let name = rel.rsplit('/').next().unwrap_or(rel);
        let folder = self.folder(parent(rel))?;
        let existing = self.node(rel)?.filter(|n| !n.folder).map(|n| n.id);
        let _ = resume;
        let file = self.upload_whole(name, &folder, existing.as_deref(), src, len)?;
        sent(len);
        self.noted(rel, &file)
    }

    fn download(&self, rel: &str, from: u64, to: &mut dyn Write) -> Result<(), CloudError> {
        let node = self
            .node(rel)?
            .filter(|n| !n.folder)
            .ok_or_else(|| CloudError::Other(format!("{rel} is not in Google Drive.")))?;
        let mut call = Call::get(self.api(&format!("/drive/v3/files/{}?alt=media", node.id)));
        if from > 0 {
            call = call.header("Range", format!("bytes={from}-"));
        }
        let reply = self.keys.send_to(&call, to)?;
        match reply.status {
            200 if from == 0 => Ok(()),
            206 => Ok(()),
            200 => Err(CloudError::Other(
                "Google sent the whole file again instead of the rest of it.".into(),
            )),
            _ => Err(refused(&reply)),
        }
    }

    fn rename(&self, from: &str, to: &str) -> Result<(), CloudError> {
        let node = self
            .node(from)?
            .ok_or_else(|| CloudError::Other(format!("{from} is not in Google Drive.")))?;
        let old_parent = self.folder(parent(from))?;
        let new_parent = self.folder(parent(to))?;
        // Drive lets two files share a name, so the one being replaced leaves first.
        if self.node(to)?.is_some() {
            self.trash(to)?;
        }
        let mut url = self.api(&format!("/drive/v3/files/{}?fields={FILE_FIELDS}", node.id));
        if old_parent != new_parent {
            url.push_str(&format!(
                "&addParents={new_parent}&removeParents={old_parent}"
            ));
        }
        let name = to.rsplit('/').next().unwrap_or(to);
        let file = self.ask(Call::patch(url).json(&json!({"name": name})))?;
        self.with_tree(|t| t.nodes.remove(from))?;
        self.noted(to, &file).map(drop)
    }

    fn trash(&self, rel: &str) -> Result<(), CloudError> {
        let Some(node) = self.node(rel)? else {
            return Ok(());
        };
        let url = self.api(&format!("/drive/v3/files/{}?fields=id", node.id));
        self.ask(Call::patch(url).json(&json!({"trashed": true})))?;
        self.with_tree(|t| t.nodes.remove(rel))?;
        Ok(())
    }

    fn space(&self) -> Result<Space, CloudError> {
        let about = about(&self.keys, &self.ends.api, &*self.wait)?;
        let quota = &about["storageQuota"];
        let number = |v: &Value| {
            v.as_str()
                .and_then(|s| s.parse().ok())
                .or_else(|| v.as_u64())
        };
        Ok(Space {
            account: account_of(&about),
            used: number(&quota["usage"]).unwrap_or(0),
            total: number(&quota["limit"]),
        })
    }

    fn sign_out(&self) -> Result<(), CloudError> {
        // Asking Google to cancel the key is a courtesy: the key leaves this computer either way.
        if let Some(refresh) = self.keys.refresh_key() {
            let _ = self
                .keys
                .web()
                .send(&Call::post(&self.ends.revoke).form(&[("token", refresh.as_str())]));
        }
        self.keys.forget()
    }
}

impl GoogleDrive {
    /// Sends a small file in one request, as a new file in `folder` or as new contents of the
    /// file `existing`.
    fn upload_whole(
        &self,
        name: &str,
        folder: &str,
        existing: Option<&str>,
        src: &mut dyn Source,
        len: u64,
    ) -> Result<Value, CloudError> {
        let mut bytes = Vec::with_capacity(len as usize);
        src.take(len)
            .read_to_end(&mut bytes)
            .map_err(|e| CloudError::Other(format!("Could not read the file to send: {e}.")))?;
        let boundary = format!(
            "pb{}",
            crate::cloud::signin::new_state().map_err(CloudError::Other)?
        );
        let meta = match existing {
            Some(_) => json!({}),
            None => json!({"name": name, "parents": [folder]}),
        };
        let mut body = format!(
            "--{boundary}\r\nContent-Type: application/json; charset=UTF-8\r\n\r\n{meta}\r\n--{boundary}\r\nContent-Type: application/octet-stream\r\n\r\n"
        )
        .into_bytes();
        body.extend_from_slice(&bytes);
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        let content = format!("multipart/related; boundary={boundary}");
        let call = match existing {
            Some(id) => Call::patch(self.api(&format!(
                "/upload/drive/v3/files/{id}?uploadType=multipart&fields={FILE_FIELDS}"
            ))),
            None => Call::post(self.api(&format!(
                "/upload/drive/v3/files?uploadType=multipart&fields={FILE_FIELDS}"
            ))),
        };
        self.ask(call.bytes(&content, body))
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

    /// A file or folder in the fake Drive.
    #[derive(Clone, Debug, Default)]
    pub(crate) struct File {
        pub(crate) name: String,
        pub(crate) parent: Option<String>,
        pub(crate) folder: bool,
        pub(crate) bytes: Vec<u8>,
        pub(crate) trashed: bool,
    }

    /// An open resumable session: the file it makes or changes, and what arrived.
    #[derive(Clone, Debug, Default)]
    struct Session {
        meta: Value,
        file: Option<String>,
        total: u64,
        got: Vec<u8>,
    }

    /// A Drive kept in memory behind the test server, answering the calls the app makes the
    /// way Google's documentation says Drive does.
    #[derive(Default)]
    pub(crate) struct FakeDrive {
        pub(crate) files: Mutex<BTreeMap<String, File>>,
        sessions: Mutex<BTreeMap<String, Session>>,
        next: Mutex<u64>,
        /// The next part of a resumable upload arrives only this far, as if the connection
        /// dropped: Google keeps what came and the app must ask before going on.
        pub(crate) cut_next_part_at: Mutex<Option<usize>>,
        pub(crate) page_size: usize,
    }

    fn query(path: &str, name: &str) -> Option<String> {
        let q = path.split_once('?')?.1;
        q.split('&').find_map(|p| {
            let (k, v) = p.split_once('=')?;
            (k == name).then(|| crate::cloud::http::unescape(v))
        })
    }

    impl FakeDrive {
        fn id(&self) -> String {
            let mut n = self.next.lock().unwrap();
            *n += 1;
            format!("id{n:04}")
        }

        fn json_of(&self, id: &str, f: &File) -> Value {
            let mut v = json!({"id": id, "name": f.name, "mimeType": if f.folder { FOLDER } else { "application/octet-stream" }});
            if let Some(p) = &f.parent {
                v["parents"] = json!([p]);
            }
            if !f.folder {
                v["size"] = json!(f.bytes.len().to_string());
                v["sha256Checksum"] = json!(crate::password::hex(
                    &<sha2::Sha256 as sha2::Digest>::digest(&f.bytes)
                ));
            }
            v
        }

        /// The file at `path` from the app's folder, with its contents.
        pub(crate) fn at(&self, path: &str) -> Option<File> {
            let files = self.files.lock().unwrap();
            let root = files
                .iter()
                .find(|(_, f)| f.name == ROOT_NAME && f.folder && !f.trashed)?
                .0
                .clone();
            let mut id = root;
            for part in path.split('/') {
                id = files
                    .iter()
                    .find(|(_, f)| {
                        f.parent.as_deref() == Some(id.as_str()) && f.name == part && !f.trashed
                    })?
                    .0
                    .clone();
            }
            files.get(&id).cloned()
        }

        pub(crate) fn trashed(&self) -> Vec<String> {
            self.files
                .lock()
                .unwrap()
                .values()
                .filter(|f| f.trashed)
                .map(|f| f.name.clone())
                .collect()
        }

        fn make(&self, meta: &Value, bytes: Vec<u8>) -> (String, File) {
            let f = File {
                name: meta["name"].as_str().unwrap_or("").into(),
                parent: meta["parents"][0]
                    .as_str()
                    .map(str::to_string)
                    .or(Some("root".into())),
                folder: meta["mimeType"].as_str() == Some(FOLDER),
                bytes,
                trashed: false,
            };
            let id = self.id();
            self.files.lock().unwrap().insert(id.clone(), f.clone());
            (id, f)
        }

        fn set_bytes(&self, id: &str, bytes: Vec<u8>) -> Option<File> {
            let mut files = self.files.lock().unwrap();
            let f = files.get_mut(id)?;
            f.bytes = bytes;
            Some(f.clone())
        }

        pub(crate) fn answer(&self, server_url: &str, seen: &Seen) -> Answer {
            let (path, _) = seen.path.split_once('?').unwrap_or((&seen.path, ""));
            let m = seen.method.as_str();
            if path == "/drive/v3/files" && m == "GET" {
                assert_eq!(query(&seen.path, "q").as_deref(), Some("trashed=false"));
                let start: usize = query(&seen.path, "pageToken")
                    .and_then(|t| t.parse().ok())
                    .unwrap_or(0);
                let size = if self.page_size == 0 {
                    1000
                } else {
                    self.page_size
                };
                let files = self.files.lock().unwrap();
                let live: Vec<Value> = files
                    .iter()
                    .filter(|(_, f)| !f.trashed)
                    .map(|(id, f)| self.json_of(id, f))
                    .collect();
                let page: Vec<Value> = live.iter().skip(start).take(size).cloned().collect();
                let mut out = json!({"files": page});
                if start + size < live.len() {
                    out["nextPageToken"] = json!((start + size).to_string());
                }
                return Answer::json(200, &out.to_string());
            }
            if path == "/drive/v3/files" && m == "POST" {
                let meta: Value = serde_json::from_slice(&seen.body).unwrap();
                let (id, _) = self.make(&meta, Vec::new());
                return Answer::json(200, &json!({"id": id}).to_string());
            }
            if (path == "/upload/drive/v3/files" || path.starts_with("/upload/drive/v3/files/"))
                && query(&seen.path, "upload_id").is_none()
            {
                let existing = path
                    .strip_prefix("/upload/drive/v3/files/")
                    .map(str::to_string);
                match query(&seen.path, "uploadType").as_deref() {
                    Some("multipart") => {
                        let (meta, bytes) = multipart(seen);
                        let (id, f) = match existing {
                            Some(id) => {
                                let f = self.set_bytes(&id, bytes).unwrap();
                                (id, f)
                            }
                            None => self.make(&meta, bytes),
                        };
                        return Answer::json(200, &self.json_of(&id, &f).to_string());
                    }
                    Some("resumable") => {
                        let total = seen
                            .header("X-Upload-Content-Length")
                            .unwrap()
                            .parse()
                            .unwrap();
                        let sid = self.id();
                        self.sessions.lock().unwrap().insert(
                            sid.clone(),
                            Session {
                                meta: serde_json::from_slice(&seen.body).unwrap(),
                                file: existing,
                                total,
                                got: Vec::new(),
                            },
                        );
                        return Answer::status(200).header("Location", &format!("{server_url}/upload/drive/v3/files?uploadType=resumable&upload_id={sid}"));
                    }
                    _ => {}
                }
            }
            if let Some(sid) = query(&seen.path, "upload_id")
                && m == "PUT"
            {
                let range = seen.header("Content-Range").unwrap().to_string();
                let mut sessions = self.sessions.lock().unwrap();
                let Some(session) = sessions.get_mut(&sid) else {
                    return Answer::status(404);
                };
                if let Some(r) = range
                    .strip_prefix("bytes ")
                    .and_then(|r| r.split('/').next())
                    && r != "*"
                {
                    let from: usize = r.split('-').next().unwrap().parse().unwrap();
                    assert_eq!(
                        from,
                        session.got.len(),
                        "a part starts where the last one ended"
                    );
                    let mut body = seen.body.clone();
                    if let Some(cut) = self.cut_next_part_at.lock().unwrap().take() {
                        body.truncate(cut);
                        session.got.extend_from_slice(&body);
                        return Answer::status(503);
                    }
                    assert!(
                        body.len() as u64 == session.total - from as u64
                            || body.len() % (256 << 10) == 0,
                        "parts are multiples of 256 KiB"
                    );
                    session.got.extend_from_slice(&body);
                }
                if session.got.len() as u64 == session.total {
                    let s = sessions.remove(&sid).unwrap();
                    drop(sessions);
                    let (id, f) = match s.file {
                        Some(id) => {
                            let f = self.set_bytes(&id, s.got).unwrap();
                            (id, f)
                        }
                        None => self.make(&s.meta, s.got),
                    };
                    return Answer::json(200, &self.json_of(&id, &f).to_string());
                }
                let mut a = Answer::status(308);
                if !session.got.is_empty() {
                    a = a.header("Range", &format!("bytes=0-{}", session.got.len() - 1));
                }
                return a;
            }
            if let Some(id) = path.strip_prefix("/drive/v3/files/") {
                if m == "GET" {
                    assert_eq!(query(&seen.path, "alt").as_deref(), Some("media"));
                    let files = self.files.lock().unwrap();
                    let f = files.get(id).unwrap();
                    return match seen.header("Range") {
                        Some(r) => {
                            let from: usize = r
                                .trim_start_matches("bytes=")
                                .trim_end_matches('-')
                                .parse()
                                .unwrap();
                            Answer::status(206).body(&f.bytes[from..])
                        }
                        None => Answer::status(200).body(&f.bytes),
                    };
                }
                if m == "PATCH" {
                    let change: Value = serde_json::from_slice(&seen.body).unwrap();
                    let mut files = self.files.lock().unwrap();
                    let f = files.get_mut(id).unwrap();
                    if let Some(name) = change["name"].as_str() {
                        f.name = name.into();
                    }
                    if change["trashed"] == json!(true) {
                        f.trashed = true;
                    }
                    if let Some(to) = query(&seen.path, "addParents") {
                        assert_eq!(query(&seen.path, "removeParents"), f.parent);
                        f.parent = Some(to);
                    }
                    let f = f.clone();
                    drop(files);
                    return Answer::json(200, &self.json_of(id, &f).to_string());
                }
            }
            if path == "/revoke" {
                return Answer::status(200);
            }
            google(seen).unwrap_or(Answer::status(404))
        }
    }

    /// The metadata and contents of a multipart upload.
    fn multipart(seen: &Seen) -> (Value, Vec<u8>) {
        let boundary = seen
            .header("Content-Type")
            .unwrap()
            .split("boundary=")
            .nth(1)
            .unwrap()
            .to_string();
        let body = &seen.body;
        let marker = format!("--{boundary}");
        let find = |from: usize, what: &[u8]| {
            (from..body.len())
                .find(|&i| body[i..].starts_with(what))
                .unwrap()
        };
        let first = find(0, marker.as_bytes());
        let meta_start = find(first, b"\r\n\r\n") + 4;
        let second = find(meta_start, marker.as_bytes());
        let meta: Value = serde_json::from_slice(&body[meta_start..second - 2]).unwrap();
        let data_start = find(second, b"\r\n\r\n") + 4;
        let end = find(data_start, format!("\r\n--{boundary}--").as_bytes());
        (meta, body[data_start..end].to_vec())
    }

    /// A signed-in Drive talking to a fresh fake Drive.
    pub(crate) fn drive() -> (GoogleDrive, Arc<FakeDrive>, Server) {
        drive_with(FakeDrive::default())
    }

    pub(crate) fn drive_with(fake: FakeDrive) -> (GoogleDrive, Arc<FakeDrive>, Server) {
        let fake = Arc::new(fake);
        let url = Arc::new(Mutex::new(String::new()));
        let (f, u) = (fake.clone(), url.clone());
        let server = Server::start(move |seen| f.answer(&u.lock().unwrap(), seen));
        *url.lock().unwrap() = server.url("");
        let vault = Vault::in_memory();
        vault.save("gdrive/anna@gmail.com", "r1").unwrap();
        let mut d = GoogleDrive::saved(&ids(), ends(&server), &vault, "anna@gmail.com");
        d.wait = Arc::new(NoWait);
        (d, fake, server)
    }

    fn send(d: &GoogleDrive, rel: &str, bytes: &[u8]) -> Entry {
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
    fn the_apps_folder_is_made_once_in_my_drive_and_found_again() {
        let (d, fake, server) = drive();

        send(&d, "Pixel_1/files/DCIM/a.jpg", b"photo");
        // A new run of the app finds the same folder instead of making another.
        let vault = Vault::in_memory();
        vault.save("gdrive/anna@gmail.com", "r1").unwrap();
        let mut again = GoogleDrive::saved(&ids(), ends(&server), &vault, "anna@gmail.com");
        again.wait = Arc::new(NoWait);
        send(&again, "Pixel_1/files/b.txt", b"text");

        let files = fake.files.lock().unwrap();
        let roots = files.values().filter(|f| f.name == ROOT_NAME).count();
        let pixels = files.values().filter(|f| f.name == "Pixel_1").count();
        assert_eq!((roots, pixels), (1, 1));
        let root = files.values().find(|f| f.name == ROOT_NAME).unwrap();
        assert_eq!(root.parent.as_deref(), Some("root"), "in My Drive itself");
    }

    #[test]
    fn a_listing_gives_every_file_with_its_size_and_sha256_page_by_page() {
        let (d, _fake, _server) = drive_with(FakeDrive {
            page_size: 2,
            ..FakeDrive::default()
        });
        send(&d, "Pixel_1/files/a.jpg", b"photo");
        send(&d, "Pixel_1/files/b/c.txt", b"text");
        send(&d, "Galaxy_2/files/d.txt", b"other");

        let listed = d.list("Pixel_1").unwrap();

        let names: Vec<&str> = listed.iter().map(|e| e.rel.as_str()).collect();
        assert_eq!(names, ["Pixel_1/files/a.jpg", "Pixel_1/files/b/c.txt"]);
        assert_eq!(listed[0].len, 5);
        assert_eq!(
            listed[0].print.as_deref(),
            Some(crate::password::hex(&<sha2::Sha256 as sha2::Digest>::digest(b"photo")).as_str())
        );
        assert_eq!(d.folders().unwrap(), ["Galaxy_2", "Pixel_1"]);
    }

    #[test]
    fn a_small_file_goes_up_in_one_request_and_replaces_one_already_there() {
        let (d, fake, server) = drive();

        let first = send(&d, "Pixel_1/report.txt", b"old");
        let second = send(&d, "Pixel_1/report.txt", b"new text");

        assert_eq!(fake.at("Pixel_1/report.txt").unwrap().bytes, b"new text");
        assert_eq!((first.len, second.len), (3, 8));
        let uploads: Vec<String> = server
            .seen()
            .iter()
            .filter(|s| s.path.starts_with("/upload/"))
            .map(|s| s.method.clone())
            .collect();
        assert_eq!(
            uploads,
            ["POST", "PATCH"],
            "the second send changes the same file"
        );
    }

    #[test]
    fn a_file_is_renamed_moved_and_replaces_the_one_at_its_new_place() {
        let (d, fake, _server) = drive();
        send(&d, "Pixel_1/files/a.txt", b"v1");
        send(&d, "Pixel_1/files/b.txt", b"old b");

        d.rename("Pixel_1/files/a.txt", "Pixel_1/history/r1/files/a.txt")
            .unwrap();
        d.rename("Pixel_1/history/r1/files/a.txt", "Pixel_1/files/b.txt")
            .unwrap();

        assert_eq!(fake.at("Pixel_1/files/b.txt").unwrap().bytes, b"v1");
        assert!(fake.at("Pixel_1/files/a.txt").is_none());
        assert_eq!(
            fake.trashed(),
            ["b.txt"],
            "the replaced copy went to the bin"
        );
    }

    #[test]
    fn a_trashed_file_goes_to_the_bin_and_a_missing_one_is_no_error() {
        let (d, fake, _server) = drive();
        send(&d, "Pixel_1/files/a.txt", b"v1");

        d.trash("Pixel_1/files/a.txt").unwrap();
        d.trash("Pixel_1/files/never.txt").unwrap();

        assert!(fake.at("Pixel_1/files/a.txt").is_none());
        assert_eq!(fake.trashed(), ["a.txt"]);
        assert!(d.list("").unwrap().is_empty());
    }

    #[test]
    fn a_download_starts_where_an_earlier_one_stopped() {
        let (d, _fake, _server) = drive();
        send(&d, "Pixel_1/files/a.txt", b"0123456789");

        let (mut whole, mut rest) = (Vec::new(), Vec::new());
        d.download("Pixel_1/files/a.txt", 0, &mut whole).unwrap();
        d.download("Pixel_1/files/a.txt", 6, &mut rest).unwrap();

        assert_eq!(
            (whole.as_slice(), rest.as_slice()),
            (&b"0123456789"[..], &b"6789"[..])
        );
        assert!(
            d.download("Pixel_1/files/none.txt", 0, &mut Vec::new())
                .is_err()
        );
    }

    #[test]
    fn the_account_says_whose_it_is_and_how_full() {
        let (d, _fake, _server) = drive();

        let space = d.space().unwrap();

        assert_eq!(space.account, "anna@gmail.com");
        assert_eq!(
            (space.used, space.total),
            (1_073_741_824, Some(16_106_127_360))
        );
    }

    #[test]
    fn signing_out_asks_google_to_cancel_the_key_and_forgets_it_here() {
        let (d, _fake, server) = drive();

        d.sign_out().unwrap();

        let revoke = server
            .seen()
            .into_iter()
            .find(|s| s.path == "/revoke")
            .unwrap();
        assert_eq!(revoke.text(), "token=r1");
        assert_eq!(d.space().unwrap_err(), CloudError::SignInAgain("Google"));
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
