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

/// Files up to this size go up in one request; bigger ones in an upload session.
const ONE_REQUEST: u64 = 4 << 20;
/// The size of each part of an upload session: Microsoft takes multiples of 320 KiB, each under
/// 60 MiB.
const PART: u64 = 30 * (320 << 10);
/// The fields asked for each file or folder.
const ITEM_FIELDS: &str = "id,name,size,file,folder";

impl OneDrive {
    fn send(&self, call: Call) -> Result<Reply, CloudError> {
        self.keys.send(&call, &*self.wait)
    }

    fn ask(&self, call: Call) -> Result<Value, CloudError> {
        let reply = self.send(call)?;
        if !reply.ok() {
            return Err(refused(&reply));
        }
        reply
            .json()
            .map_err(|e| CloudError::Other(e.words("Microsoft")))
    }

    /// The address of the item at `rel` in the app's folder ("" for the folder itself).
    fn item(&self, rel: &str) -> String {
        let root = format!("{}/me/drive/special/approot", self.ends.graph);
        if rel.is_empty() {
            return root;
        }
        let path: Vec<String> = rel.split('/').map(escape).collect();
        format!("{root}:/{}:", path.join("/"))
    }

    /// The item at `rel`, or None when there is none.
    fn find(&self, rel: &str) -> Result<Option<Value>, CloudError> {
        let reply = self.send(Call::get(format!(
            "{}?$select={ITEM_FIELDS}",
            self.item(rel)
        )))?;
        match reply.status {
            404 => Ok(None),
            _ if reply.ok() => reply
                .json()
                .map(Some)
                .map_err(|e| CloudError::Other(e.words("Microsoft"))),
            _ => Err(refused(&reply)),
        }
    }

    fn id_of(&self, rel: &str) -> Result<Option<String>, CloudError> {
        Ok(self
            .find(rel)?
            .and_then(|item| item["id"].as_str().map(str::to_string)))
    }

    /// Everything directly in the folder `rel`; nothing when there is no such folder.
    fn children(&self, rel: &str) -> Result<Vec<Value>, CloudError> {
        let mut url = format!("{}/children?$select={ITEM_FIELDS}&$top=999", self.item(rel));
        let mut out = Vec::new();
        loop {
            let reply = self.send(Call::get(&url))?;
            if reply.status == 404 {
                return Ok(out);
            }
            if !reply.ok() {
                return Err(refused(&reply));
            }
            let json = reply
                .json()
                .map_err(|e| CloudError::Other(e.words("Microsoft")))?;
            out.extend(json["value"].as_array().cloned().unwrap_or_default());
            match json["@odata.nextLink"].as_str() {
                // The next page, only ever from Microsoft Graph itself.
                Some(next) if next.starts_with(&self.ends.graph) => url = next.to_string(),
                _ => return Ok(out),
            }
        }
    }

    /// The id of the folder `rel`, made with its parents when it is not there.
    fn folder(&self, rel: &str) -> Result<String, CloudError> {
        if let Some(id) = self.id_of(rel)? {
            return Ok(id);
        }
        let parent_id = self.folder(parent(rel))?;
        let name = rel.rsplit('/').next().unwrap_or(rel);
        let reply = self.send(
            Call::post(format!(
                "{}/me/drive/items/{parent_id}/children",
                self.ends.graph
            ))
            .json(
                &json!({"name": name, "folder": {}, "@microsoft.graph.conflictBehavior": "fail"}),
            ),
        )?;
        match reply.status {
            // Made at the same moment by another send.
            409 => self
                .id_of(rel)?
                .ok_or_else(|| CloudError::Other(format!("Could not make {rel} in OneDrive."))),
            _ if reply.ok() => reply
                .json()
                .map_err(|e| CloudError::Other(e.words("Microsoft")))?["id"]
                .as_str()
                .map(str::to_string)
                .ok_or_else(|| CloudError::Other(format!("Could not make {rel} in OneDrive."))),
            _ => Err(refused(&reply)),
        }
    }

    /// Lists the files under `rel`, at any depth, into `out`.
    fn walk(&self, rel: &str, out: &mut Vec<Entry>) -> Result<(), CloudError> {
        for item in self.children(rel)? {
            let Some(name) = item["name"].as_str() else {
                continue;
            };
            let path = if rel.is_empty() {
                name.to_string()
            } else {
                format!("{rel}/{name}")
            };
            if item["folder"].is_object() {
                self.walk(&path, out)?;
            } else if crate::disk::BackupRel::new(&path).is_some() {
                out.push(entry_of(&path, &item));
            }
        }
        Ok(())
    }
}

impl OneDrive {
    /// Sends a file in pieces through an upload session, carrying on a session saved in `resume`
    /// from the byte Microsoft expects next. The session's address is the key to it, so it is
    /// sent no sign-in key, as Microsoft asks.
    fn upload_in_parts(
        &self,
        rel: &str,
        src: &mut dyn Source,
        len: u64,
        resume: &dyn Resume,
        sent: &dyn Fn(u64),
    ) -> Result<Value, CloudError> {
        let web = self.keys.web();
        let read_failed =
            |e: std::io::Error| CloudError::Other(format!("Could not read the file to send: {e}."));
        let mut at = 0;
        let mut session = resume.load();
        if let Some(url) = &session {
            match self.expected(url)? {
                Some(next) => at = next,
                None => session = None,
            }
        }
        let session = match session {
            Some(url) => url,
            None => {
                at = 0;
                let made = self.ask(
                    Call::post(format!("{}/createUploadSession", self.item(rel)))
                        .json(&json!({"item": {"@microsoft.graph.conflictBehavior": "replace"}})),
                )?;
                let url = made["uploadUrl"]
                    .as_str()
                    .filter(|u| u.starts_with("https://") || cfg!(test))
                    .ok_or_else(|| CloudError::Other("Microsoft gave no upload session.".into()))?
                    .to_string();
                resume.save(&url);
                url
            }
        };
        sent(at);
        let mut part = vec![0u8; PART.min(len.max(1)) as usize];
        let mut stalls = 0u32;
        loop {
            if crate::job::stopped() {
                return Err(CloudError::Stopped);
            }
            src.seek(SeekFrom::Start(at)).map_err(read_failed)?;
            let n = PART.min(len - at) as usize;
            src.read_exact(&mut part[..n]).map_err(read_failed)?;
            let end = (at + n as u64).saturating_sub(1);
            let call = Call::put(&session)
                .header("Content-Range", format!("bytes {at}-{end}/{len}"))
                .bytes("application/octet-stream", part[..n].to_vec());
            let next = match web.send(&call) {
                Ok(reply) if reply.status == 200 || reply.status == 201 => {
                    sent(len);
                    return reply
                        .json()
                        .map_err(|e| CloudError::Other(e.words("Microsoft")));
                }
                Ok(reply) if reply.status == 202 => {
                    next_expected(&reply.json().unwrap_or_default())
                }
                Ok(reply) if reply.status == 404 => {
                    resume.clear();
                    return Err(CloudError::Other(
                        "Microsoft ended the upload session. Press Try again to start that file again.".into(),
                    ));
                }
                Ok(reply) if reply.status < 500 && reply.status != 429 => {
                    return Err(refused(&reply));
                }
                _ => {
                    stalls += 1;
                    if stalls > 8
                        || !self
                            .wait
                            .wait(std::time::Duration::from_secs(1 << stalls.min(6)))
                    {
                        return Err(CloudError::Other(
                            "The connection to Microsoft kept dropping. The upload carries on from where it stopped next time.".into(),
                        ));
                    }
                    match self.expected(&session)? {
                        Some(n) => Some(n),
                        None => {
                            resume.clear();
                            return Err(CloudError::Other(
                                "Microsoft ended the upload session. Press Try again to start that file again.".into(),
                            ));
                        }
                    }
                }
            };
            let next = next.unwrap_or(at);
            if next > at {
                stalls = 0;
            }
            at = next.min(len);
            sent(at);
        }
    }

    /// The byte the session `url` expects next, or None when Microsoft no longer knows it.
    fn expected(&self, url: &str) -> Result<Option<u64>, CloudError> {
        let reply = self
            .keys
            .web()
            .send_retrying(&Call::get(url), &*self.wait)
            .map_err(|e| CloudError::Other(e.words("Microsoft")))?;
        match reply.status {
            404 => Ok(None),
            _ if reply.ok() => Ok(Some(
                next_expected(&reply.json().unwrap_or_default()).unwrap_or(0),
            )),
            _ => Err(refused(&reply)),
        }
    }
}

/// The first byte of the first range in `nextExpectedRanges`.
fn next_expected(json: &Value) -> Option<u64> {
    json["nextExpectedRanges"][0]
        .as_str()?
        .split('-')
        .next()?
        .parse()
        .ok()
}

/// A file as Microsoft lists it.
fn entry_of(rel: &str, item: &Value) -> Entry {
    Entry {
        rel: rel.to_string(),
        len: item["size"].as_u64().unwrap_or(0),
        print: item["file"]["hashes"]["quickXorHash"]
            .as_str()
            .map(str::to_string),
    }
}

impl Remote for OneDrive {
    fn kind(&self) -> Kind {
        Kind::OneDrive
    }

    fn account(&self) -> &str {
        &self.account
    }

    fn print_kind(&self) -> PrintKind {
        PrintKind::QuickXor
    }

    fn list(&self, folder: &str) -> Result<Vec<Entry>, CloudError> {
        let mut out = Vec::new();
        self.walk(folder, &mut out)?;
        out.sort_by(|a, b| a.rel.cmp(&b.rel));
        Ok(out)
    }

    fn folders(&self) -> Result<Vec<String>, CloudError> {
        let mut out: Vec<String> = self
            .children("")?
            .iter()
            .filter(|item| item["folder"].is_object())
            .filter_map(|item| item["name"].as_str().map(str::to_string))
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
            let item = self.upload_in_parts(rel, src, len, resume, sent)?;
            resume.clear();
            return Ok(entry_of(rel, &item));
        }
        let mut bytes = Vec::with_capacity(len as usize);
        src.take(len)
            .read_to_end(&mut bytes)
            .map_err(|e| CloudError::Other(format!("Could not read the file to send: {e}.")))?;
        let item = self.ask(
            Call::put(format!("{}/content", self.item(rel)))
                .bytes("application/octet-stream", bytes),
        )?;
        sent(len);
        Ok(entry_of(rel, &item))
    }

    fn download(&self, rel: &str, from: u64, to: &mut dyn Write) -> Result<(), CloudError> {
        let mut call = Call::get(format!("{}/content", self.item(rel)));
        if from > 0 {
            call = call.header("Range", format!("bytes={from}-"));
        }
        let reply = self.keys.send_to(&call, to)?;
        match reply.status {
            200 if from == 0 => Ok(()),
            206 => Ok(()),
            404 => Err(CloudError::Other(format!("{rel} is not in OneDrive."))),
            _ => Err(refused(&reply)),
        }
    }

    fn rename(&self, from: &str, to: &str) -> Result<(), CloudError> {
        let id = self
            .id_of(from)?
            .ok_or_else(|| CloudError::Other(format!("{from} is not in OneDrive.")))?;
        let parent_id = self.folder(parent(to))?;
        let name = to.rsplit('/').next().unwrap_or(to);
        self.ask(
            Call::patch(format!(
                "{}/me/drive/items/{id}?@microsoft.graph.conflictBehavior=replace",
                self.ends.graph
            ))
            .json(&json!({"name": name, "parentReference": {"id": parent_id}})),
        )
        .map(drop)
    }

    fn trash(&self, rel: &str) -> Result<(), CloudError> {
        let Some(id) = self.id_of(rel)? else {
            return Ok(());
        };
        // A delete in OneDrive goes to its recycle bin, where it stays for 30 days.
        let reply = self.send(Call::delete(format!(
            "{}/me/drive/items/{id}",
            self.ends.graph
        )))?;
        match reply.status {
            204 | 404 => Ok(()),
            _ if reply.ok() => Ok(()),
            _ => Err(refused(&reply)),
        }
    }

    fn space(&self) -> Result<Space, CloudError> {
        let drive = self.ask(Call::get(format!(
            "{}/me/drive?$select=quota,owner",
            self.ends.graph
        )))?;
        Ok(Space {
            account: self.account.clone(),
            used: drive["quota"]["used"].as_u64().unwrap_or(0),
            total: drive["quota"]["total"].as_u64(),
        })
    }

    fn sign_out(&self) -> Result<(), CloudError> {
        // Microsoft has no call that cancels a personal account's key: the Sign out dialog
        // links account.live.com/consent/Manage, where the user can remove the app.
        self.keys.forget()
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

    use std::collections::BTreeMap;
    use std::sync::Mutex;

    #[derive(Clone, Debug, Default)]
    pub(crate) struct Item {
        pub(crate) name: String,
        pub(crate) parent: String,
        pub(crate) folder: bool,
        pub(crate) bytes: Vec<u8>,
    }

    #[derive(Clone, Debug, Default)]
    struct UploadSession {
        path: String,
        total: u64,
        got: Vec<u8>,
    }

    /// A OneDrive kept in memory behind the test server, answering the calls the app makes the
    /// way Microsoft's documentation says Graph does.
    #[derive(Default)]
    pub(crate) struct FakeOneDrive {
        pub(crate) items: Mutex<BTreeMap<String, Item>>,
        pub(crate) recycled: Mutex<Vec<String>>,
        sessions: Mutex<BTreeMap<String, UploadSession>>,
        next: Mutex<u64>,
        pub(crate) page_size: usize,
        pub(crate) cut_next_part_at: Mutex<Option<usize>>,
    }

    impl FakeOneDrive {
        fn id(&self) -> String {
            let mut n = self.next.lock().unwrap();
            *n += 1;
            format!("item{n}")
        }

        /// The id of the item at `path` from the app folder ("root" for the folder).
        fn id_at(&self, path: &str) -> Option<String> {
            let items = self.items.lock().unwrap();
            let mut id = "root".to_string();
            for part in path.split('/').filter(|p| !p.is_empty()) {
                id = items
                    .iter()
                    .find(|(_, i)| i.parent == id && i.name == part)?
                    .0
                    .clone();
            }
            Some(id)
        }

        pub(crate) fn at(&self, path: &str) -> Option<Item> {
            let id = self.id_at(path)?;
            self.items.lock().unwrap().get(&id).cloned()
        }

        /// Makes the folders of `path` and gives the id of its last one.
        fn mkdirs(&self, path: &str) -> String {
            let mut id = "root".to_string();
            for part in path.split('/').filter(|p| !p.is_empty()) {
                let found = self
                    .items
                    .lock()
                    .unwrap()
                    .iter()
                    .find(|(_, i)| i.parent == id && i.name == part)
                    .map(|(k, _)| k.clone());
                id = match found {
                    Some(f) => f,
                    None => {
                        let new = self.id();
                        self.items.lock().unwrap().insert(
                            new.clone(),
                            Item {
                                name: part.into(),
                                parent: id,
                                folder: true,
                                bytes: Vec::new(),
                            },
                        );
                        new
                    }
                };
            }
            id
        }

        fn put_file(&self, path: &str, bytes: Vec<u8>) -> Value {
            let parent = self.mkdirs(crate::cloud::remote::parent(path));
            let name = path.rsplit('/').next().unwrap().to_string();
            let existing = self.id_at(path);
            let id = existing.unwrap_or_else(|| self.id());
            let item = Item {
                name,
                parent,
                folder: false,
                bytes,
            };
            self.items.lock().unwrap().insert(id.clone(), item.clone());
            json_of(&id, &item)
        }

        pub(crate) fn answer(&self, base: &str, seen: &Seen) -> Answer {
            let m = seen.method.as_str();
            let (path, _) = seen.path.split_once('?').unwrap_or((&seen.path, ""));
            let path = crate::cloud::http::unescape(path);
            let root = "/v1.0/me/drive/special/approot";
            if let Some(rest) = path.strip_prefix("/upload/") {
                assert_eq!(
                    seen.header("authorization"),
                    None,
                    "an upload link takes no key"
                );
                let mut sessions = self.sessions.lock().unwrap();
                let Some(session) = sessions.get_mut(rest) else {
                    return Answer::status(404);
                };
                if m == "PUT" {
                    let range = seen.header("Content-Range").unwrap();
                    let from: usize = range
                        .trim_start_matches("bytes ")
                        .split('-')
                        .next()
                        .unwrap()
                        .parse()
                        .unwrap();
                    session.total = range.rsplit('/').next().unwrap().parse().unwrap();
                    assert_eq!(from, session.got.len(), "pieces come in order");
                    let mut body = seen.body.clone();
                    assert!(body.len() < 60 << 20);
                    if let Some(cut) = self.cut_next_part_at.lock().unwrap().take() {
                        body.truncate(cut);
                        session.got.extend_from_slice(&body);
                        return Answer::status(503);
                    }
                    assert!(
                        from as u64 + body.len() as u64 == session.total
                            || body.len().is_multiple_of(320 << 10),
                        "pieces are multiples of 320 KiB"
                    );
                    session.got.extend_from_slice(&body);
                }
                if session.total > 0 && session.got.len() as u64 == session.total {
                    let done = sessions.remove(rest).unwrap();
                    drop(sessions);
                    return Answer::json(201, &self.put_file(&done.path, done.got).to_string());
                }
                let next = json!({"nextExpectedRanges": [format!("{}-", session.got.len())]});
                return Answer::json(if m == "PUT" { 202 } else { 200 }, &next.to_string());
            }
            if let Some(id) = path.strip_prefix("/dl/") {
                let items = self.items.lock().unwrap();
                let bytes = &items[id].bytes;
                return match seen.header("Range") {
                    Some(r) => {
                        let from: usize = r
                            .trim_start_matches("bytes=")
                            .trim_end_matches('-')
                            .parse()
                            .unwrap();
                        Answer::status(206).body(&bytes[from..])
                    }
                    None => Answer::status(200).body(bytes),
                };
            }
            if path == "/v1.0/me/drive" {
                return Answer::json(
                    200,
                    r#"{"quota":{"used":1000,"total":5368709120},"owner":{}}"#,
                );
            }
            if let Some(rest) = path.strip_prefix("/v1.0/me/drive/items/") {
                let (id, tail) = rest.split_once('/').unwrap_or((rest, ""));
                let id = id.to_string();
                if m == "DELETE" {
                    let removed = self.items.lock().unwrap().remove(&id);
                    return match removed {
                        Some(i) => {
                            self.recycled.lock().unwrap().push(i.name);
                            Answer::status(204)
                        }
                        None => Answer::status(404),
                    };
                }
                if m == "POST" && tail == "children" {
                    let body: Value = serde_json::from_slice(&seen.body).unwrap();
                    let name = body["name"].as_str().unwrap().to_string();
                    let exists = self
                        .items
                        .lock()
                        .unwrap()
                        .values()
                        .any(|i| i.parent == id && i.name == name);
                    if exists {
                        return Answer::status(409);
                    }
                    let new = self.id();
                    let item = Item {
                        name,
                        parent: id,
                        folder: true,
                        bytes: Vec::new(),
                    };
                    self.items.lock().unwrap().insert(new.clone(), item.clone());
                    return Answer::json(201, &json_of(&new, &item).to_string());
                }
                if m == "PATCH" {
                    assert!(
                        seen.path.contains("conflictBehavior=replace"),
                        "{}",
                        seen.path
                    );
                    let body: Value = serde_json::from_slice(&seen.body).unwrap();
                    let name = body["name"].as_str().unwrap().to_string();
                    let to = body["parentReference"]["id"].as_str().unwrap().to_string();
                    let mut items = self.items.lock().unwrap();
                    let clash = items
                        .iter()
                        .find(|(k, i)| i.parent == to && i.name == name && **k != id)
                        .map(|(k, _)| k.clone());
                    if let Some(c) = clash {
                        items.remove(&c);
                    }
                    let item = items.get_mut(&id).unwrap();
                    item.name = name;
                    item.parent = to;
                    let item = item.clone();
                    return Answer::json(200, &json_of(&id, &item).to_string());
                }
            }
            let Some(rest) = path.strip_prefix(root) else {
                return microsoft(seen).unwrap_or(Answer::status(404));
            };
            // `approot`, `approot/children`, `approot:/a/b:`, `approot:/a/b:/children` ...
            let (item_path, tail) = match rest.strip_prefix(":/") {
                Some(r) => {
                    let end = r.find(':').unwrap();
                    (
                        r[..end].to_string(),
                        r[end + 1..].trim_start_matches('/').to_string(),
                    )
                }
                None => (String::new(), rest.trim_start_matches('/').to_string()),
            };
            match (m, tail.as_str()) {
                ("GET", "") => match self.id_at(&item_path) {
                    Some(id) if id == "root" => Answer::json(200, r#"{"id":"root","folder":{}}"#),
                    Some(id) => {
                        let item = self.items.lock().unwrap()[&id].clone();
                        Answer::json(200, &json_of(&id, &item).to_string())
                    }
                    None => Answer::json(404, r#"{"error":{"code":"itemNotFound"}}"#),
                },
                ("GET", "children") => {
                    let Some(id) = self.id_at(&item_path) else {
                        return Answer::status(404);
                    };
                    let start: usize = seen
                        .path
                        .split("skip=")
                        .nth(1)
                        .and_then(|n| n.parse().ok())
                        .unwrap_or(0);
                    let size = if self.page_size == 0 {
                        999
                    } else {
                        self.page_size
                    };
                    let items = self.items.lock().unwrap();
                    let all: Vec<Value> = items
                        .iter()
                        .filter(|(_, i)| i.parent == id)
                        .map(|(k, i)| json_of(k, i))
                        .collect();
                    let mut out =
                        json!({"value": all.iter().skip(start).take(size).collect::<Vec<_>>()});
                    if start + size < all.len() {
                        out["@odata.nextLink"] = json!(format!(
                            "{base}{root}:/{item_path}:/children?skip={}",
                            start + size
                        ));
                    }
                    Answer::json(200, &out.to_string())
                }
                ("GET", "content") => match self.id_at(&item_path) {
                    Some(id) => Answer::status(302).header("Location", &format!("{base}/dl/{id}")),
                    None => Answer::status(404),
                },
                ("PUT", "content") => {
                    assert!(seen.body.len() as u64 <= ONE_REQUEST);
                    Answer::json(
                        201,
                        &self.put_file(&item_path, seen.body.clone()).to_string(),
                    )
                }
                ("POST", "createUploadSession") => {
                    let sid = self.id();
                    let total = seen.header("X-Pb-Len").map_or(0, |l| l.parse().unwrap());
                    let _ = total;
                    self.sessions.lock().unwrap().insert(
                        sid.clone(),
                        UploadSession {
                            path: item_path,
                            total: 0,
                            got: Vec::new(),
                        },
                    );
                    Answer::json(
                        200,
                        &json!({"uploadUrl": format!("{base}/upload/{sid}")}).to_string(),
                    )
                }
                _ => Answer::status(404),
            }
        }
    }

    fn json_of(id: &str, item: &Item) -> Value {
        let mut v = json!({"id": id, "name": item.name});
        if item.folder {
            v["folder"] = json!({"childCount": 0});
        } else {
            let mut h = crate::cloud::hash::QuickXor::default();
            h.update(&item.bytes);
            v["size"] = json!(item.bytes.len());
            v["file"] = json!({"hashes": {"quickXorHash": h.finish()}});
        }
        v
    }

    pub(crate) fn onedrive_with(fake: FakeOneDrive) -> (OneDrive, Arc<FakeOneDrive>, Server) {
        let fake = Arc::new(fake);
        let base = Arc::new(Mutex::new(String::new()));
        let (f, b) = (fake.clone(), base.clone());
        let server = Server::start(move |seen| f.answer(&b.lock().unwrap(), seen));
        *base.lock().unwrap() = server.url("");
        let vault = Vault::in_memory();
        vault.save("onedrive/anna@outlook.com", "r1").unwrap();
        let mut d = OneDrive::saved(&ids(), ends(&server), &vault, "anna@outlook.com");
        d.wait = Arc::new(NoWait);
        (d, fake, server)
    }

    fn send(d: &OneDrive, rel: &str, bytes: &[u8]) -> Entry {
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
    fn a_small_file_goes_up_by_its_path_and_comes_back_with_its_quickxorhash() {
        let (d, fake, _server) = onedrive_with(FakeOneDrive::default());

        let got = send(&d, "Pixel_1/files/DCIM/a b.jpg", b"photo");
        send(&d, "Pixel_1/files/DCIM/a b.jpg", b"photo two");

        assert_eq!(
            fake.at("Pixel_1/files/DCIM/a b.jpg").unwrap().bytes,
            b"photo two"
        );
        let mut h = crate::cloud::hash::QuickXor::default();
        h.update(b"photo");
        assert_eq!(got.print, Some(h.finish()));
    }

    #[test]
    fn a_listing_walks_every_folder_page_by_page() {
        let (d, _fake, _server) = onedrive_with(FakeOneDrive {
            page_size: 1,
            ..FakeOneDrive::default()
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
    fn a_file_moves_into_a_new_folder_and_replaces_one_there() {
        let (d, fake, _server) = onedrive_with(FakeOneDrive::default());
        send(&d, "Pixel_1/files/a.txt", b"v1");
        send(&d, "Pixel_1/files/b.txt", b"old b");

        d.rename("Pixel_1/files/a.txt", "Pixel_1/history/r1/files/a.txt")
            .unwrap();
        d.rename("Pixel_1/history/r1/files/a.txt", "Pixel_1/files/b.txt")
            .unwrap();

        assert_eq!(fake.at("Pixel_1/files/b.txt").unwrap().bytes, b"v1");
        assert!(fake.at("Pixel_1/files/a.txt").is_none());
        assert!(fake.at("Pixel_1/history/r1/files").unwrap().folder);
    }

    #[test]
    fn a_delete_goes_to_the_recycle_bin_and_a_download_follows_microsofts_link() {
        let (d, fake, _server) = onedrive_with(FakeOneDrive::default());
        send(&d, "Pixel_1/files/a.txt", b"0123456789");

        let mut rest = Vec::new();
        d.download("Pixel_1/files/a.txt", 4, &mut rest).unwrap();
        d.trash("Pixel_1/files/a.txt").unwrap();
        d.trash("Pixel_1/files/a.txt").unwrap();

        assert_eq!(rest, b"456789");
        assert_eq!(*fake.recycled.lock().unwrap(), ["a.txt"]);
    }

    #[test]
    fn the_account_says_how_full_it_is_and_signing_out_forgets_the_key() {
        let (d, _fake, _server) = onedrive_with(FakeOneDrive::default());

        let space = d.space().unwrap();
        d.sign_out().unwrap();

        assert_eq!((space.used, space.total), (1000, Some(5_368_709_120)));
        assert_eq!(space.account, "anna@outlook.com");
        assert_eq!(d.space().unwrap_err(), CloudError::SignInAgain("Microsoft"));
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
        (0..len).map(|i| (i * 17 % 251) as u8).collect()
    }

    #[test]
    fn a_big_file_goes_up_in_pieces_of_320_kib_multiples_without_the_key() {
        let (d, fake, _server) = onedrive_with(FakeOneDrive::default());
        let bytes = video(ONE_REQUEST as usize + PART as usize + 999);

        let got = d
            .upload(
                "Pixel_1/files/v.mp4",
                &mut std::io::Cursor::new(bytes.clone()),
                bytes.len() as u64,
                &Kept::default(),
                &|_| {},
            )
            .unwrap();

        assert_eq!(fake.at("Pixel_1/files/v.mp4").unwrap().bytes, bytes);
        let mut h = crate::cloud::hash::QuickXor::default();
        h.update(&bytes);
        assert_eq!(got.print, Some(h.finish()));
    }

    #[test]
    fn a_piece_cut_off_or_a_restart_carries_on_from_the_byte_microsoft_expects() {
        let (mut d, fake, server) = onedrive_with(FakeOneDrive {
            cut_next_part_at: Mutex::new(Some(123_456)),
            ..FakeOneDrive::default()
        });
        let bytes = video(ONE_REQUEST as usize + 5);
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
        let from = Mutex::new(None);
        d.upload(
            "Pixel_1/files/v.mp4",
            &mut std::io::Cursor::new(bytes.clone()),
            len,
            &kept,
            &|n| {
                from.lock().unwrap().get_or_insert(n);
            },
        )
        .unwrap();

        assert_eq!(*from.lock().unwrap(), Some(123_456));
        assert_eq!(fake.at("Pixel_1/files/v.mp4").unwrap().bytes, bytes);
        let sessions = server
            .seen()
            .iter()
            .filter(|s| s.path.contains("createUploadSession"))
            .count();
        assert_eq!(sessions, 1);
        assert!(kept.load().is_none());
    }

    #[test]
    fn the_next_byte_is_read_from_next_expected_ranges() {
        assert_eq!(
            next_expected(&json!({"nextExpectedRanges": ["327680-"]})),
            Some(327_680)
        );
        assert_eq!(
            next_expected(&json!({"nextExpectedRanges": ["0-99", "200-"]})),
            Some(0)
        );
        assert_eq!(next_expected(&json!({})), None);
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
