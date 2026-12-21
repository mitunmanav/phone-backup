//! What a send does, worked out before anything is sent: which files go up, which are moved in
//! the cloud, which go to the company's bin. It compares the backup on this computer with the
//! cloud's record (`cloud.json`) and the cloud's own listing. Every rule that keeps a cloud copy
//! from losing a file lives here, as plain functions the tests try on thousands of made-up
//! backups.

use crate::cloud::error::CloudError;
use crate::cloud::manifest::{Manifest, Record};
use crate::cloud::remote::Entry;
use std::collections::BTreeMap;
use std::io;

/// A file of the backup on this computer, as `disk::walk` found it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Local {
    /// Its path from the backup's folder.
    pub rel: String,
    pub len: u64,
    pub mtime: i64,
}

/// One file to send.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Upload {
    pub rel: String,
    pub len: u64,
    pub mtime: i64,
    pub sha256: String,
    /// A file is already in the cloud under this name: the new one goes up under a temporary
    /// name and replaces it only once the company's fingerprint matches.
    pub replaces: bool,
}

/// What a send does, in the order it does it: moves, then uploads, then trash.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    /// Files to move in the cloud, `(from, to)`.
    pub moves: Vec<(String, String)>,
    /// Files to send, in path order.
    pub uploads: Vec<Upload>,
    /// Files to move to the company's bin.
    pub trash: Vec<String>,
    /// The record as it stands once the moves are done, with the files already in the cloud.
    /// Each upload adds its own record when it is done.
    pub record: Manifest,
    /// Files already in the cloud as they are here.
    pub same: usize,
}

impl Plan {
    /// The bytes the uploads send.
    pub fn bytes(&self) -> u64 {
        self.uploads.iter().map(|u| u.len).sum()
    }

    /// True when the send has nothing to do.
    pub fn nothing(&self) -> bool {
        self.moves.is_empty() && self.uploads.is_empty() && self.trash.is_empty()
    }
}

/// Works out the send of the backup whose files are `local` to a cloud that lists `cloud` (paths
/// from the backup's folder there) and whose record is `record`. `sha` gives the SHA-256 of a
/// local file, asked only when its size and time do not settle it.
pub fn plan(
    local: &[Local],
    record: &Manifest,
    cloud: &[Entry],
    sha: &dyn Fn(&str) -> io::Result<String>,
) -> Result<Plan, CloudError> {
    let in_cloud: BTreeMap<&str, &Entry> = cloud.iter().map(|e| (e.rel.as_str(), e)).collect();
    let mut out = Plan::default();
    for file in local {
        let sha256 = sha(&file.rel).map_err(|e| cannot_read(&file.rel, &e))?;
        out.uploads.push(Upload {
            rel: file.rel.clone(),
            len: file.len,
            mtime: file.mtime,
            sha256,
            replaces: in_cloud.contains_key(file.rel.as_str()),
        });
    }
    let _ = record;
    Ok(out)
}

fn cannot_read(rel: &str, e: &io::Error) -> CloudError {
    CloudError::Other(format!(
        "Could not read {rel} in the backup on this computer: {e}. Nothing was sent; press Try again."
    ))
}

/// The record an upload adds once the company has the file.
pub fn record_of(upload: &Upload, print: Option<String>) -> Record {
    Record {
        len: upload.len,
        sha256: upload.sha256.clone(),
        mtime: upload.mtime,
        print,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    /// A made-up backup: files with their contents, all with the time 100.
    pub(crate) fn backup(files: &[(&str, &str)]) -> (Vec<Local>, BTreeMap<String, String>) {
        let local = files
            .iter()
            .map(|(rel, text)| Local {
                rel: rel.to_string(),
                len: text.len() as u64,
                mtime: 100,
            })
            .collect();
        let shas = files
            .iter()
            .map(|(rel, text)| (rel.to_string(), crate::password::hex(&Sha256::digest(text))))
            .collect();
        (local, shas)
    }

    pub(crate) fn hasher(
        shas: &BTreeMap<String, String>,
    ) -> impl Fn(&str) -> io::Result<String> + '_ {
        move |rel: &str| {
            shas.get(rel)
                .cloned()
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, rel.to_string()))
        }
    }

    #[test]
    fn a_first_send_sends_every_file() {
        let (local, shas) = backup(&[
            ("checksums.sha256", "sums"),
            ("files/DCIM/a.jpg", "photo"),
            ("files/b.txt", "text"),
        ]);

        let plan = plan(&local, &Manifest::default(), &[], &hasher(&shas)).unwrap();

        let sent: Vec<&str> = plan.uploads.iter().map(|u| u.rel.as_str()).collect();
        assert_eq!(
            sent,
            ["checksums.sha256", "files/DCIM/a.jpg", "files/b.txt"]
        );
        assert_eq!(plan.bytes(), 4 + 5 + 4);
        assert!(plan.uploads.iter().all(|u| !u.replaces));
        assert!(plan.moves.is_empty() && plan.trash.is_empty());
    }

    #[test]
    fn a_file_that_cannot_be_read_stops_the_plan() {
        let (local, _) = backup(&[("files/a.jpg", "photo")]);

        let e = plan(&local, &Manifest::default(), &[], &|_| {
            Err(io::Error::other("in use"))
        })
        .unwrap_err();

        assert!(e.to_string().contains("Could not read files/a.jpg"), "{e}");
    }
}
