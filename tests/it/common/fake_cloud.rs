//! A cloud kept in memory for the scenario tests: it holds files by path, keeps what it trashed
//! in a bin, and can be told to be full or to drop the connection after some uploads.

use phone_backup::cloud::{CloudError, Entry, Kind, PrintKind, Remote, Resume, Source, Space};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::sync::Mutex;

#[derive(Default)]
pub struct FakeCloud {
    files: Mutex<BTreeMap<String, Vec<u8>>>,
    bin: Mutex<Vec<String>>,
    /// The account's room, when it has a limit.
    total: Option<u64>,
    /// Uploads that succeed before the connection drops for good.
    uploads_left: Mutex<Option<usize>>,
}

impl FakeCloud {
    pub fn new() -> FakeCloud {
        FakeCloud::default()
    }

    /// A cloud with room for `total` bytes.
    pub fn with_room(total: u64) -> FakeCloud {
        FakeCloud {
            total: Some(total),
            ..FakeCloud::default()
        }
    }

    /// The connection drops after `n` more uploads.
    pub fn drop_after(&self, n: usize) {
        *self.uploads_left.lock().unwrap() = Some(n);
    }

    /// The connection works again.
    pub fn reconnect(&self) {
        *self.uploads_left.lock().unwrap() = None;
    }

    pub fn file(&self, rel: &str) -> Option<Vec<u8>> {
        self.files.lock().unwrap().get(rel).cloned()
    }

    pub fn names(&self) -> Vec<String> {
        self.files.lock().unwrap().keys().cloned().collect()
    }

    pub fn binned(&self) -> Vec<String> {
        self.bin.lock().unwrap().clone()
    }

    /// Every byte the cloud holds, all files together.
    pub fn all_bytes(&self) -> Vec<u8> {
        self.files
            .lock()
            .unwrap()
            .values()
            .flatten()
            .copied()
            .collect()
    }

    /// Changes a file in the cloud behind the app's back.
    pub fn tamper(&self, rel: &str, bytes: &[u8]) {
        self.files
            .lock()
            .unwrap()
            .insert(rel.into(), bytes.to_vec());
    }

    fn entry(rel: &str, bytes: &[u8]) -> Entry {
        let sum = Sha256::digest(bytes);
        Entry {
            rel: rel.into(),
            len: bytes.len() as u64,
            print: Some(sum.iter().map(|b| format!("{b:02x}")).collect()),
        }
    }
}

fn gone(rel: &str) -> CloudError {
    CloudError::Other(format!("{rel} is not in the cloud"))
}

impl Remote for FakeCloud {
    fn kind(&self) -> Kind {
        Kind::GoogleDrive
    }

    fn account(&self) -> &str {
        "anna@example.com"
    }

    fn print_kind(&self) -> PrintKind {
        PrintKind::Sha256
    }

    fn list(&self, folder: &str) -> Result<Vec<Entry>, CloudError> {
        let prefix = format!("{folder}/");
        Ok(self
            .files
            .lock()
            .unwrap()
            .iter()
            .filter(|(rel, _)| folder.is_empty() || rel.starts_with(&prefix))
            .map(|(rel, bytes)| FakeCloud::entry(rel, bytes))
            .collect())
    }

    fn folders(&self) -> Result<Vec<String>, CloudError> {
        let mut out: Vec<String> = self
            .names()
            .iter()
            .filter_map(|rel| rel.split_once('/').map(|(top, _)| top.to_string()))
            .collect();
        out.dedup();
        Ok(out)
    }

    fn upload(
        &self,
        rel: &str,
        src: &mut dyn Source,
        len: u64,
        _: &dyn Resume,
        sent: &dyn Fn(u64),
    ) -> Result<Entry, CloudError> {
        if let Some(left) = self.uploads_left.lock().unwrap().as_mut() {
            if *left == 0 {
                return Err(CloudError::Other("Can't reach Google.".into()));
            }
            *left -= 1;
        }
        let mut bytes = Vec::new();
        src.take(len).read_to_end(&mut bytes).unwrap();
        let used: u64 = self
            .files
            .lock()
            .unwrap()
            .iter()
            .filter(|(name, _)| name.as_str() != rel)
            .map(|(_, b)| b.len() as u64)
            .sum();
        if let Some(total) = self.total
            && used + len > total
        {
            return Err(CloudError::Full {
                company: "Google",
                needed: len,
                free: total.saturating_sub(used),
            });
        }
        sent(len);
        self.files.lock().unwrap().insert(rel.into(), bytes.clone());
        Ok(FakeCloud::entry(rel, &bytes))
    }

    fn download(&self, rel: &str, from: u64, to: &mut dyn Write) -> Result<(), CloudError> {
        let bytes = self.file(rel).ok_or_else(|| gone(rel))?;
        to.write_all(&bytes[from as usize..])
            .map_err(|e| CloudError::Other(e.to_string()))
    }

    fn rename(&self, from: &str, to: &str) -> Result<(), CloudError> {
        let mut files = self.files.lock().unwrap();
        let bytes = files.remove(from).ok_or_else(|| gone(from))?;
        files.insert(to.into(), bytes);
        Ok(())
    }

    fn trash(&self, rel: &str) -> Result<(), CloudError> {
        if self.files.lock().unwrap().remove(rel).is_some() {
            self.bin.lock().unwrap().push(rel.into());
        }
        Ok(())
    }

    fn space(&self) -> Result<Space, CloudError> {
        let used = self
            .files
            .lock()
            .unwrap()
            .values()
            .map(|b| b.len() as u64)
            .sum();
        Ok(Space {
            account: "anna@example.com".into(),
            used,
            total: self.total,
        })
    }

    fn sign_out(&self) -> Result<(), CloudError> {
        Ok(())
    }
}
