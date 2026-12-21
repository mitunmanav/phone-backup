//! The one way the library talks to a cloud, whichever company's it is. Paths are relative to the
//! app's own folder there, with `/` between parts, such as `Pixel 8_1a2b/files/DCIM/a.jpg`.

use crate::cloud::error::CloudError;
use crate::cloud::kind::Kind;
use std::io::{Read, Seek, Write};

/// A file in the cloud.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// Its path from the app's folder.
    pub rel: String,
    pub len: u64,
    /// The company's own fingerprint of its contents (see [`PrintKind`]), when it gave one.
    pub print: Option<String>,
}

/// Which fingerprint a company gives for a file's contents.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrintKind {
    /// SHA-256, as the backup's `checksums.sha256` holds (Google Drive).
    Sha256,
    /// Microsoft's QuickXorHash, in base64 (OneDrive).
    QuickXor,
    /// Dropbox's content hash: SHA-256 of the SHA-256 of each 4 MB block, in hex.
    Dropbox,
}

/// How full the account is, and whose it is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Space {
    /// The account's email, or its name when the company gives no email.
    pub account: String,
    pub used: u64,
    /// None when the company sets no limit.
    pub total: Option<u64>,
}

impl Space {
    /// The room left, or None when there is no limit.
    pub fn free(&self) -> Option<u64> {
        self.total.map(|t| t.saturating_sub(self.used))
    }
}

/// A file's contents to send: read from the start, or from where an earlier try stopped.
pub trait Source: Read + Seek {}
impl<T: Read + Seek> Source for T {}

/// Where an upload keeps the address of its session, so a send cut off (by the network, or by
/// closing the app) carries on inside the file next time. The address is a key in itself, so it
/// is kept like a sign-in.
pub trait Resume {
    fn load(&self) -> Option<String>;
    fn save(&self, session: &str);
    fn clear(&self);
}

/// A resume place that keeps nothing: every upload starts from the first byte.
pub struct NoResume;

impl Resume for NoResume {
    fn load(&self) -> Option<String> {
        None
    }
    fn save(&self, _: &str) {}
    fn clear(&self) {}
}

/// One company's cloud, signed in to one account.
pub trait Remote: Send + Sync {
    fn kind(&self) -> Kind;

    /// The account's email or name, as the user signed in.
    fn account(&self) -> &str;

    /// The fingerprint the company gives for each file.
    fn print_kind(&self) -> PrintKind;

    /// Every file under the folder `folder` (empty for the app's whole folder), at any depth.
    /// A folder that is not there holds no files.
    fn list(&self, folder: &str) -> Result<Vec<Entry>, CloudError>;

    /// The folders directly in the app's folder: one per backup.
    fn folders(&self) -> Result<Vec<String>, CloudError>;

    /// Sends `len` bytes from `src` to the file `rel`, making its folders as needed and
    /// replacing a file already there, and gives the file as the cloud now lists it. The file
    /// appears under `rel` only once every byte arrived. A session saved in `resume` is carried on
    /// from the byte the company says it has. `sent` hears the bytes sent so far.
    fn upload(
        &self,
        rel: &str,
        src: &mut dyn Source,
        len: u64,
        resume: &dyn Resume,
        sent: &dyn Fn(u64),
    ) -> Result<Entry, CloudError>;

    /// Writes the file `rel` to `to`, from byte `from` on.
    fn download(&self, rel: &str, from: u64, to: &mut dyn Write) -> Result<(), CloudError>;

    /// Moves the file `from` to `to`, replacing a file already there.
    fn rename(&self, from: &str, to: &str) -> Result<(), CloudError>;

    /// Moves the file `rel` to the company's bin, never deleting it for good.
    fn trash(&self, rel: &str) -> Result<(), CloudError>;

    /// How full the account is.
    fn space(&self) -> Result<Space, CloudError>;

    /// Asks the company to cancel the app's keys, where it has a way, and forgets them here.
    fn sign_out(&self) -> Result<(), CloudError>;
}

/// The parent folder of `rel`, or "" at the top.
pub(crate) fn parent(rel: &str) -> &str {
    rel.rsplit_once('/').map_or("", |(dir, _)| dir)
}

/// A cloud kept in memory for the unit tests, with Google's fingerprints.
#[cfg(test)]
pub(crate) mod fake {
    use super::*;
    use sha2::{Digest, Sha256};
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    #[derive(Default)]
    pub(crate) struct FakeCloud {
        pub(crate) files: Mutex<BTreeMap<String, Vec<u8>>>,
        pub(crate) bin: Mutex<Vec<String>>,
        /// Room in the account, when it has a limit.
        pub(crate) total: Option<u64>,
    }

    impl FakeCloud {
        pub(crate) fn file(&self, rel: &str) -> Option<Vec<u8>> {
            self.files.lock().unwrap().get(rel).cloned()
        }

        pub(crate) fn names(&self) -> Vec<String> {
            self.files.lock().unwrap().keys().cloned().collect()
        }

        fn entry(rel: &str, bytes: &[u8]) -> Entry {
            Entry {
                rel: rel.into(),
                len: bytes.len() as u64,
                print: Some(crate::password::hex(&Sha256::digest(bytes))),
            }
        }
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
            let files = self.files.lock().unwrap();
            Ok(files
                .iter()
                .filter(|(rel, _)| folder.is_empty() || rel.starts_with(&format!("{folder}/")))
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
            let mut bytes = Vec::new();
            src.take(len)
                .read_to_end(&mut bytes)
                .map_err(|e| CloudError::Other(e.to_string()))?;
            let used: u64 = self
                .files
                .lock()
                .unwrap()
                .values()
                .map(|b| b.len() as u64)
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
            let bytes = self
                .file(rel)
                .ok_or_else(|| CloudError::Other(format!("{rel} is not in the cloud")))?;
            to.write_all(&bytes[from as usize..])
                .map_err(|e| CloudError::Other(e.to_string()))
        }

        fn rename(&self, from: &str, to: &str) -> Result<(), CloudError> {
            let mut files = self.files.lock().unwrap();
            let bytes = files
                .remove(from)
                .ok_or_else(|| CloudError::Other(format!("{from} is not in the cloud")))?;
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

    #[test]
    fn the_fake_cloud_keeps_what_is_sent_and_trashes_to_its_bin() {
        let cloud = FakeCloud::default();
        let mut src = std::io::Cursor::new(b"photo".to_vec());

        let got = cloud
            .upload("Pixel/files/a.jpg", &mut src, 5, &NoResume, &|_| {})
            .unwrap();
        cloud
            .rename("Pixel/files/a.jpg", "Pixel/files/b.jpg")
            .unwrap();
        cloud.trash("Pixel/files/b.jpg").unwrap();

        assert_eq!(got.len, 5);
        assert!(cloud.names().is_empty());
        assert_eq!(*cloud.bin.lock().unwrap(), ["Pixel/files/b.jpg"]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_parent_of_a_top_level_file_is_the_app_folder() {
        assert_eq!(parent("a/b/c.jpg"), "a/b");
        assert_eq!(parent("c.jpg"), "");
    }

    #[test]
    fn an_account_without_a_limit_has_no_free_space_figure() {
        let limited = Space {
            used: 10,
            total: Some(15),
            ..Space::default()
        };
        assert_eq!(limited.free(), Some(5));
        assert_eq!(Space::default().free(), None);
    }
}
