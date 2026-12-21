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
    // A record counts only while the cloud still lists its file at its size: one removed or
    // changed in the company's own app is sent again.
    let held = |rel: &str| {
        record
            .files
            .get(rel)
            .filter(|r| in_cloud.get(rel).is_some_and(|e| e.len == r.len))
    };
    for file in local {
        let kept = held(&file.rel);
        if let Some(r) = kept
            && r.len == file.len
            && r.mtime == file.mtime
        {
            out.record.files.insert(file.rel.clone(), r.clone());
            out.same += 1;
            continue;
        }
        let sha256 = sha(&file.rel).map_err(|e| cannot_read(&file.rel, &e))?;
        if let Some(r) = kept
            && r.len == file.len
            && r.sha256 == sha256
        {
            // The same contents with another time, as after a copy to another computer.
            let r = Record {
                mtime: file.mtime,
                ..r.clone()
            };
            out.record.files.insert(file.rel.clone(), r);
            out.same += 1;
            continue;
        }
        out.uploads.push(Upload {
            rel: file.rel.clone(),
            len: file.len,
            mtime: file.mtime,
            sha256,
            replaces: in_cloud.contains_key(file.rel.as_str()),
        });
    }
    // Files the cloud holds that this computer's backup no longer has keep their records.
    let here: std::collections::BTreeSet<&str> = local.iter().map(|f| f.rel.as_str()).collect();
    for (rel, r) in &record.files {
        if !here.contains(rel.as_str()) && held(rel).is_some() {
            out.record.files.insert(rel.clone(), r.clone());
        }
    }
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

    /// The record and listing of a cloud that holds exactly `local`.
    pub(crate) fn sent(local: &[Local], shas: &BTreeMap<String, String>) -> (Manifest, Vec<Entry>) {
        let mut m = Manifest::default();
        let mut listed = Vec::new();
        for f in local {
            m.files.insert(
                f.rel.clone(),
                Record {
                    len: f.len,
                    sha256: shas[&f.rel].clone(),
                    mtime: f.mtime,
                    print: None,
                },
            );
            listed.push(Entry {
                rel: f.rel.clone(),
                len: f.len,
                print: None,
            });
        }
        (m, listed)
    }

    #[test]
    fn a_later_send_sends_only_new_and_changed_files() {
        let (before, shas) = backup(&[("files/a.jpg", "photo"), ("files/b.txt", "old")]);
        let (record, listed) = sent(&before, &shas);
        let (mut now, mut shas_now) = backup(&[
            ("files/a.jpg", "photo"),
            ("files/b.txt", "new"),
            ("files/c.mp4", "video"),
        ]);
        now[1].mtime = 200;
        shas_now.insert("files/z.txt".into(), "unused".into());

        let plan = plan(&now, &record, &listed, &hasher(&shas_now)).unwrap();

        let sent: Vec<(&str, bool)> = plan
            .uploads
            .iter()
            .map(|u| (u.rel.as_str(), u.replaces))
            .collect();
        assert_eq!(sent, [("files/b.txt", true), ("files/c.mp4", false)]);
        assert_eq!(plan.same, 1);
        assert_eq!(
            plan.record.files.len(),
            1,
            "only a.jpg is recorded until the rest is sent"
        );
    }

    #[test]
    fn a_file_with_a_new_time_but_the_same_contents_is_not_sent_again() {
        let (before, shas) = backup(&[("files/a.jpg", "photo")]);
        let (record, listed) = sent(&before, &shas);
        let mut now = before.clone();
        now[0].mtime = 999;

        let plan = plan(&now, &record, &listed, &hasher(&shas)).unwrap();

        assert!(plan.uploads.is_empty());
        assert_eq!(plan.record.files["files/a.jpg"].mtime, 999);
    }

    #[test]
    fn a_file_removed_from_the_cloud_in_the_companys_app_is_sent_again() {
        let (local, shas) = backup(&[("files/a.jpg", "photo"), ("files/b.jpg", "other")]);
        let (record, mut listed) = sent(&local, &shas);
        listed.retain(|e| e.rel != "files/a.jpg");
        listed[0].len = 1;

        let plan = plan(&local, &record, &listed, &hasher(&shas)).unwrap();

        let sent: Vec<(&str, bool)> = plan
            .uploads
            .iter()
            .map(|u| (u.rel.as_str(), u.replaces))
            .collect();
        assert_eq!(sent, [("files/a.jpg", false), ("files/b.jpg", true)]);
    }

    #[test]
    fn files_only_the_cloud_still_holds_keep_their_records() {
        let (before, shas) = backup(&[("files/a.jpg", "photo"), ("files/gone.jpg", "x")]);
        let (record, listed) = sent(&before, &shas);
        let now = vec![before[0].clone()];

        let plan = plan(&now, &record, &listed, &hasher(&shas)).unwrap();

        assert!(plan.nothing());
        assert!(plan.record.files.contains_key("files/gone.jpg"));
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
