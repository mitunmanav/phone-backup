//! Files a backup keeps only in the cloud (straight to cloud, beta): sent, checked against the
//! company's fingerprint, then removed from this computer. The list stands in for them, so a
//! backup does not copy them from the phone again and a send does not trash them in the cloud.

use crate::disk::{self, BackupRel, BackupRoot};
use crate::library::HISTORY;
use std::collections::BTreeMap;
use std::io;
use std::path::Path;

/// The list, at the top of a backup folder: one line per file, "path<TAB>size<TAB>time<TAB>sha256".
pub const HELD: &str = "cloud-held.txt";

/// A file kept only in the cloud: its size and modified time as they were on this computer, and
/// its SHA-256.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeldFile {
    pub len: u64,
    pub mtime: i64,
    pub sha256: String,
}

/// The files a backup keeps only in the cloud, by their path inside the backup.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Held {
    pub files: BTreeMap<BackupRel, HeldFile>,
}

impl Held {
    /// The list of the backup `root`. A file in an older version counts only while that version
    /// is still kept on this computer: once the cleanup rule removes it, so does the cloud.
    /// No list, or one that cannot be read, holds nothing.
    pub fn read(root: &Path) -> Held {
        let path = root.at(&BackupRel::fixed(HELD));
        let Ok(text) = std::fs::read_to_string(path) else {
            return Held::default();
        };
        let mut held = Held::from_text(&text);
        held.files.retain(|rel, _| match run_of(rel.as_str()) {
            Some(run) => BackupRel::new(&format!("{HISTORY}/{run}"))
                .is_some_and(|dir| disk::is_plain_dir(&root.at(&dir))),
            None => true,
        });
        held
    }

    /// The list as `to_text` wrote it; a line that does not read is dropped.
    pub fn from_text(text: &str) -> Held {
        let files = text
            .lines()
            .filter_map(|line| {
                let mut f = line.split('\t');
                let rel = BackupRel::new(f.next()?)?;
                let len = f.next()?.parse().ok()?;
                let mtime = f.next()?.parse().ok()?;
                let sha256 = f.next().filter(|s| is_sha(s))?.to_string();
                Some((rel, HeldFile { len, mtime, sha256 }))
            })
            .collect();
        Held { files }
    }

    pub fn to_text(&self) -> String {
        self.files
            .iter()
            .map(|(rel, f)| format!("{}\t{}\t{}\t{}\n", rel.as_str(), f.len, f.mtime, f.sha256))
            .collect()
    }

    /// Saves the list whole, or removes it when it holds nothing.
    pub fn save(&self, root: &Path) -> io::Result<()> {
        let path = root.at(&BackupRel::fixed(HELD));
        if self.files.is_empty() {
            return match std::fs::remove_file(&path) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            };
        }
        disk::write_whole(&path, self.to_text().as_bytes())
    }

    /// True when the backup keeps some of its latest files only in the cloud.
    pub fn any_latest(&self) -> bool {
        self.files.keys().any(|rel| run_of(rel.as_str()).is_none())
    }

    /// The files of the latest backup, not of its older versions.
    pub fn latest(&self) -> impl Iterator<Item = (&BackupRel, &HeldFile)> {
        self.files
            .iter()
            .filter(|(rel, _)| run_of(rel.as_str()).is_none())
    }
}

/// The run an older version's path is in: "history/<run>/..." gives "<run>".
fn run_of(rel: &str) -> Option<&str> {
    rel.strip_prefix(HISTORY)?
        .strip_prefix('/')?
        .split('/')
        .next()
}

fn is_sha(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// When a held file `rel` is replaced or leaves the latest folder during the run whose folder is
/// `run_dir` (history/<run>): the list now names it as that older version, as a copy kept on
/// this computer would be. False when `rel` is not held, or its file is on this computer.
pub(crate) fn keep_held(root: &Path, rel: &BackupRel, run: &str) -> io::Result<Option<HeldFile>> {
    let mut held = Held::read(root);
    if disk::is_plain_file(&root.at(rel)) {
        return Ok(None);
    }
    let Some(file) = held.files.remove(rel) else {
        return Ok(None);
    };
    let Some(old) = BackupRel::new(&format!("{HISTORY}/{run}/{}", rel.as_str())) else {
        return Ok(None);
    };
    if let Some(parent) = root.at(&old).parent() {
        std::fs::create_dir_all(parent)?;
    }
    held.files.entry(old).or_insert_with(|| file.clone());
    held.save(root)?;
    Ok(Some(file))
}

/// Undoes [`keep_held`]: `rel` is held as the latest file again, when its older version in
/// `run` is held. True when it was.
pub(crate) fn put_back_held(root: &Path, rel: &BackupRel, run: &str) -> io::Result<bool> {
    let mut held = Held::read(root);
    let Some(old) = BackupRel::new(&format!("{HISTORY}/{run}/{}", rel.as_str())) else {
        return Ok(false);
    };
    let Some(file) = held.files.remove(&old) else {
        return Ok(false);
    };
    held.files.insert(rel.clone(), file);
    held.save(root)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const SHA: &str = "ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12";

    fn one(rel: &str) -> Held {
        let mut held = Held::default();
        held.files.insert(
            BackupRel::new(rel).unwrap(),
            HeldFile {
                len: 5,
                mtime: 1_700_000_000,
                sha256: SHA.into(),
            },
        );
        held
    }

    #[test]
    fn the_list_reads_back_as_it_was_saved() {
        let dir = tempfile::tempdir().unwrap();
        let held = one("files/DCIM/a b.jpg");
        held.save(dir.path()).unwrap();
        assert_eq!(Held::read(dir.path()), held);
        assert!(held.any_latest());
    }

    #[test]
    fn a_line_that_does_not_read_is_dropped() {
        let text = format!(
            "files/a.jpg\t5\t1\t{SHA}\n../x\t5\t1\t{SHA}\nfiles/b.jpg\tlots\t1\t{SHA}\nfiles/c.jpg\t5\t1\tnope\n"
        );
        let held = Held::from_text(&text);
        assert_eq!(held.files.len(), 1);
        assert!(held.files.contains_key("files/a.jpg"));
    }

    #[test]
    fn an_older_version_whose_run_was_cleaned_up_is_no_longer_held() {
        let dir = tempfile::tempdir().unwrap();
        one("history/2026-01-01_100000/files/a.jpg")
            .save(dir.path())
            .unwrap();
        assert!(Held::read(dir.path()).files.is_empty());

        fs::create_dir_all(dir.path().join("history/2026-01-01_100000")).unwrap();
        assert_eq!(Held::read(dir.path()).files.len(), 1);
        assert!(!Held::read(dir.path()).any_latest());
    }

    #[test]
    fn an_empty_list_leaves_no_file() {
        let dir = tempfile::tempdir().unwrap();
        one("files/a.jpg").save(dir.path()).unwrap();
        Held::default().save(dir.path()).unwrap();
        assert!(!dir.path().join(HELD).exists());
        Held::default().save(dir.path()).unwrap();
    }

    #[test]
    fn a_replaced_held_file_becomes_an_older_version_and_can_come_back() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        one("files/a.jpg").save(root).unwrap();
        let rel = BackupRel::new("files/a.jpg").unwrap();

        let kept = keep_held(root, &rel, "2026-02-02_100000").unwrap();
        assert_eq!(kept.map(|f| f.len), Some(5));
        let held = Held::read(root);
        assert!(!held.files.contains_key("files/a.jpg"));
        assert!(
            held.files
                .contains_key("history/2026-02-02_100000/files/a.jpg")
        );

        assert!(put_back_held(root, &rel, "2026-02-02_100000").unwrap());
        assert_eq!(Held::read(root), one("files/a.jpg"));
    }

    #[test]
    fn a_file_back_on_this_computer_or_never_held_is_left_to_the_usual_steps() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        one("files/a.jpg").save(root).unwrap();
        fs::create_dir_all(root.join("files")).unwrap();
        fs::write(root.join("files/a.jpg"), "new").unwrap();
        let rel = BackupRel::new("files/a.jpg").unwrap();
        assert!(keep_held(root, &rel, "r").unwrap().is_none());
        let other = BackupRel::new("files/b.jpg").unwrap();
        assert!(keep_held(root, &other, "r").unwrap().is_none());
    }
}
