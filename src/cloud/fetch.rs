//! Getting a backup back from the cloud, and checking a cloud copy without downloading it.

use crate::cloud::error::CloudError;
use crate::cloud::manifest::{Checked, Manifest};
use crate::cloud::remote::Remote;
use crate::cloud::send::{listed, read_record};
use crate::job::Msg;
use crate::words::{files, size};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::io::Write;
use std::path::{Path, PathBuf};

/// Which parts of a cloud backup to download.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Parts {
    /// The top-level folders to download, such as `files` and `apps`; None for all of them.
    /// The files at the top of the backup (its checksums, report and password file) always
    /// come down: the backup needs them.
    pub folders: Option<BTreeSet<String>>,
}

impl Parts {
    fn wants(&self, rel: &str) -> bool {
        match (&self.folders, rel.split_once('/')) {
            (Some(wanted), Some((top, _))) => wanted.contains(top),
            _ => true,
        }
    }
}

/// Where a backup from the cloud is saved under `dest`: its own name, or, when a backup of that
/// name is already on this computer, beside it with the company's name, so neither is mixed
/// with the other.
pub fn download_place(dest: &Path, folder: &str, cloud: &dyn Remote) -> PathBuf {
    let own = dest.join(folder);
    let taken = own.exists() && !own.join(MARK).exists();
    match taken {
        true => dest.join(format!("{folder} (from {})", cloud.kind().name())),
        false => own,
    }
}

/// A file in a folder still being downloaded, so a download stopped part way carries on into the
/// same folder next time; removed when the download is done.
const MARK: &str = ".pb-downloading";

/// Downloads the cloud backup `folder` into `into` (see [`download_place`]), the parts `parts`
/// asks for. Files already there with the contents the cloud's record lists are kept, so a
/// download stopped part way carries on. Each file is checked against the record; then the
/// whole backup against its own checksums. Says the result in words.
pub fn download_backup(
    cloud: &dyn Remote,
    folder: &str,
    into: &Path,
    parts: &Parts,
    report: &dyn Fn(Msg),
) -> Result<String, CloudError> {
    let company = cloud.kind().name();
    let cannot = |e: std::io::Error| {
        CloudError::Other(format!("Could not save to {}: {e}.", into.display()))
    };
    std::fs::create_dir_all(into).map_err(cannot)?;
    crate::disk::write_whole(&into.join(MARK), b"").map_err(cannot)?;
    report(Msg::Status(format!("Reading what {company} holds…")));
    let listing = listed(cloud, folder)?;
    // The password file first: a locked backup's record can be checked only once it is unlocked.
    for name in [crate::password::LOCK, crate::password::LOCK_COPY] {
        if listing.iter().any(|e| e.rel == name) {
            fetch_one(cloud, folder, name, into)?;
        }
    }
    let (record, mut notes) = match read_record(cloud, folder, into)? {
        Checked::Trusted(m) => (Some(m), Vec::new()),
        Checked::None => (None, Vec::new()),
        Checked::Untrusted(why) => (
            None,
            vec![format!(
                "{why} The files were checked against the backup's own checksums alone."
            )],
        ),
    };
    if parts.folders.is_some() && record.is_none() {
        return Err(CloudError::Other(
            "Only the whole backup can be downloaded, as the cloud's record of it did not check out.".into(),
        ));
    }
    let todo: Vec<_> = listing.iter().filter(|e| parts.wants(&e.rel)).collect();
    let total: u64 = todo.iter().map(|e| e.len).sum();
    if let Some(free) = crate::disk::free_space(into)
        && !crate::disk::fits(total, Some(free))
    {
        return Err(CloudError::Other(format!(
            "{} is needed on this computer and {} is free. Free up space, or choose another folder.",
            size(total),
            size(free)
        )));
    }
    let mut done = 0u64;
    for (n, e) in todo.iter().enumerate() {
        if crate::job::stopped() {
            return Err(CloudError::Stopped);
        }
        report(Msg::Progress {
            done: n,
            total: todo.len(),
            now: e.rel.clone(),
        });
        report(Msg::Step {
            done: (done >> 20) as usize,
            total: (total >> 20).max(1) as usize,
            line: format!(
                "Downloading from {company}: {} of {}",
                size(done),
                size(total)
            ),
        });
        let expected = record.as_ref().and_then(|m: &Manifest| m.files.get(&e.rel));
        let here = local(into, &e.rel);
        let have = expected.is_some_and(|r| {
            here.metadata().is_ok_and(|m| m.len() == r.len)
                && crate::backup::sha256(&here).is_ok_and(|s| s == r.sha256)
        });
        if !have {
            let got = fetch_one(cloud, folder, &e.rel, into)?;
            if let Some(r) = expected
                && got != r.sha256
            {
                return Err(CloudError::Other(format!(
                    "{} came down from {company} changed since it was sent. Nothing was restored; press Try again.",
                    e.rel
                )));
            }
        }
        done += e.len;
    }
    // A whole backup is checked against its own checksums too; a part of one cannot be, as the
    // checksums list what was left in the cloud, so each of its files was checked against the
    // record above.
    let checked = match parts.folders {
        None => {
            report(Msg::Status("Checking the downloaded backup…".into()));
            crate::backup::verify(into, report).map_err(CloudError::Other)?
        }
        Some(_) => String::new(),
    };
    let _ = std::fs::remove_file(into.join(MARK));
    notes.insert(
        0,
        format!(
            "Downloaded {} ({}). {checked}",
            files(todo.len()),
            size(total)
        ),
    );
    Ok(notes.join(" "))
}

/// The path on this computer of `rel` inside `root`.
fn local(root: &Path, rel: &str) -> PathBuf {
    rel.split('/')
        .fold(root.to_path_buf(), |p, part| p.join(part))
}

/// Downloads one file into its place in `into`, written beside it and swapped in whole, and
/// gives its SHA-256.
fn fetch_one(
    cloud: &dyn Remote,
    folder: &str,
    rel: &str,
    into: &Path,
) -> Result<String, CloudError> {
    if crate::disk::BackupRel::new(rel).is_none() {
        return Err(CloudError::Other(format!(
            "{rel} is not a name a backup can hold."
        )));
    }
    let path = local(into, rel);
    let cannot = |e: std::io::Error| CloudError::Other(format!("Could not save {rel}: {e}."));
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(cannot)?;
    }
    let mut staged = crate::disk::Staged::new(&path).map_err(cannot)?;
    let mut hashed = Hashing {
        to: staged.file().map_err(cannot)?,
        sha: Sha256::new(),
    };
    cloud.download(&format!("{folder}/{rel}"), 0, &mut hashed)?;
    let sha = crate::password::hex(&hashed.sha.finalize());
    staged.commit().map_err(cannot)?;
    Ok(sha)
}

/// Writes to `to` and hashes what it writes.
struct Hashing<W: Write> {
    to: W,
    sha: Sha256,
}

impl<W: Write> Write for Hashing<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let n = self.to.write(buf)?;
        self.sha.update(&buf[..n]);
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.to.flush()
    }
}

/// What checking a cloud copy found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CloudCheck {
    pub checked: usize,
    /// Files the record lists that the cloud no longer holds, or holds changed.
    pub missing: Vec<String>,
    pub changed: Vec<String>,
}

impl CloudCheck {
    pub fn line(&self, company: &str) -> String {
        if self.missing.is_empty() && self.changed.is_empty() {
            return format!(
                "All {} in {company} match what was sent.",
                files(self.checked)
            );
        }
        format!(
            "{} missing and {} changed in {company}. Send the backup again to put them back.",
            files(self.missing.len()),
            files(self.changed.len())
        )
    }
}

/// Checks the cloud copy of `folder` against its record. Without `whole`, by the fingerprints
/// the company gives, downloading nothing; with it, by downloading every file and hashing it
/// here, without saving it. `root` is the backup on this computer, for its password.
pub fn check_cloud(
    cloud: &dyn Remote,
    folder: &str,
    root: &Path,
    whole: bool,
    report: &dyn Fn(Msg),
) -> Result<CloudCheck, CloudError> {
    let record = match read_record(cloud, folder, root)? {
        Checked::Trusted(m) => m,
        Checked::None => {
            return Err(CloudError::Other(
                "Nothing of this backup was sent there yet.".into(),
            ));
        }
        Checked::Untrusted(why) => {
            return Err(CloudError::Other(format!(
                "{why} Send the backup again to fix it."
            )));
        }
    };
    let listing: std::collections::BTreeMap<String, crate::cloud::remote::Entry> =
        listed(cloud, folder)?
            .into_iter()
            .map(|e| (e.rel.clone(), e))
            .collect();
    let mut out = CloudCheck::default();
    for (n, (rel, r)) in record.files.iter().enumerate() {
        if crate::job::stopped() {
            return Err(CloudError::Stopped);
        }
        report(Msg::Checking {
            done: n,
            total: record.files.len(),
            now: rel.clone(),
        });
        let Some(e) = listing.get(rel) else {
            out.missing.push(rel.clone());
            continue;
        };
        let same = match whole {
            true => {
                let mut hashed = Hashing {
                    to: std::io::sink(),
                    sha: Sha256::new(),
                };
                cloud.download(&format!("{folder}/{rel}"), 0, &mut hashed)?;
                crate::password::hex(&hashed.sha.finalize()) == r.sha256
            }
            false => {
                e.len == r.len
                    && match (&e.print, &r.print) {
                        (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
                        _ => true,
                    }
            }
        };
        if !same {
            out.changed.push(rel.clone());
        }
        out.checked += 1;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloud::remote::fake::FakeCloud;
    use crate::cloud::secret::Vault;
    use crate::cloud::send::send_backup;

    fn backup() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Pixel_1");
        let mut sums = std::collections::BTreeMap::new();
        for (rel, text) in [("files/DCIM/a.jpg", "photo"), ("apps/x.apk", "app")] {
            let path = local(&root, rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
            sums.insert(
                crate::disk::BackupRel::new(rel).unwrap(),
                crate::backup::sha256(&path).unwrap(),
            );
        }
        crate::backup::write_sums(&root, &sums).unwrap();
        (dir, root)
    }

    #[test]
    fn a_backup_comes_back_whole_or_only_the_parts_asked_for() {
        let (_dir, root) = backup();
        let cloud = FakeCloud::default();
        send_backup(&cloud, &root, &Vault::in_memory(), &|_| {}).unwrap();
        let away = tempfile::tempdir().unwrap();

        let all = away.path().join("all");
        download_backup(&cloud, "Pixel_1", &all, &Parts::default(), &|_| {}).unwrap();
        let some = away.path().join("some");
        let parts = Parts {
            folders: Some(["apps".to_string()].into()),
        };
        download_backup(&cloud, "Pixel_1", &some, &parts, &|_| {}).unwrap();

        assert_eq!(
            std::fs::read(local(&all, "files/DCIM/a.jpg")).unwrap(),
            b"photo"
        );
        assert!(!local(&some, "files/DCIM/a.jpg").exists());
        assert_eq!(std::fs::read(local(&some, "apps/x.apk")).unwrap(), b"app");
        assert!(!all.join(MARK).exists());
        assert!(
            !local(&all, "cloud.json").exists(),
            "the cloud's own files stay there"
        );
    }

    #[test]
    fn a_file_changed_in_the_cloud_is_found_without_downloading_and_never_restored() {
        let (_dir, root) = backup();
        let cloud = FakeCloud::default();
        send_backup(&cloud, &root, &Vault::in_memory(), &|_| {}).unwrap();
        cloud
            .files
            .lock()
            .unwrap()
            .insert("Pixel_1/files/DCIM/a.jpg".into(), b"tampered".to_vec());
        cloud.files.lock().unwrap().remove("Pixel_1/apps/x.apk");

        let quick = check_cloud(&cloud, "Pixel_1", &root, false, &|_| {}).unwrap();
        let whole = check_cloud(&cloud, "Pixel_1", &root, true, &|_| {}).unwrap();
        let into = tempfile::tempdir().unwrap();
        let e = download_backup(
            &cloud,
            "Pixel_1",
            &into.path().join("x"),
            &Parts::default(),
            &|_| {},
        )
        .unwrap_err();

        assert_eq!(quick.changed, ["files/DCIM/a.jpg"]);
        assert_eq!(quick.missing, ["apps/x.apk"]);
        assert_eq!(whole, quick);
        assert!(e.to_string().contains("changed since it was sent"), "{e}");
    }

    #[test]
    fn a_backup_already_on_this_computer_is_never_downloaded_over() {
        let (dir, root) = backup();
        let cloud = FakeCloud::default();

        assert_eq!(
            download_place(dir.path(), "Pixel_1", &cloud),
            dir.path().join("Pixel_1 (from Google Drive)")
        );
        assert_eq!(
            download_place(dir.path(), "Galaxy", &cloud),
            dir.path().join("Galaxy")
        );
        let _ = root;
    }
}
