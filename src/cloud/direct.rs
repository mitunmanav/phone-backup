//! Straight to cloud (beta): once a backup's files are safely in every connected cloud, they
//! leave this computer. The backup folder keeps a list of them (`library::Held`), so the next
//! backup copies from the phone only what is new, and the next send moves a replaced file to
//! the cloud's older versions instead of losing it.

use crate::cloud::manifest::{Checked, Manifest};
use crate::cloud::send::{folder_of, listed, read_record};
use crate::cloud::{CloudError, Remote};
use crate::disk::BackupRel;
use crate::library::{HISTORY, Held, HeldFile};
use crate::words::{files, size};
use std::collections::HashMap;
use std::path::Path;

/// What [`release_sent`] did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Released {
    /// Files removed from this computer, and their bytes.
    pub files: usize,
    pub bytes: u64,
    /// Files that stayed because a cloud did not hold the same bytes.
    pub kept: usize,
}

impl Released {
    pub fn line(&self) -> String {
        let mut line = match self.files {
            0 => crate::by_system!(
                "Nothing was removed from this PC.",
                "Nothing was removed from this computer."
            )
            .to_string(),
            n => format!(
                crate::by_system!(
                    "{} ({}) now kept only in the cloud were removed from this PC.",
                    "{} ({}) now kept only in the cloud were removed from this computer."
                ),
                files(n),
                size(self.bytes)
            ),
        };
        if self.kept > 0 {
            line += &format!(
                crate::by_system!(
                    " {} stayed on this PC: the cloud did not have the same copy.",
                    " {} stayed on this computer: the cloud did not have the same copy."
                ),
                files(self.kept)
            );
        }
        line
    }
}

/// True for a file that may live in the cloud alone: photos, videos and other files from the
/// phone and its cards, in the latest backup or an older version. Apps, contacts, messages and
/// the backup's own lists stay on this computer, where restore and the Read page need them.
pub fn may_leave(rel: &str) -> bool {
    let inner = match rel.strip_prefix(HISTORY).and_then(|r| r.strip_prefix('/')) {
        Some(r) => match r.split_once('/') {
            Some((_, inner)) => inner,
            None => return false,
        },
        None => rel,
    };
    let top = inner.split('/').next().unwrap_or_default();
    inner.contains('/')
        && (top == "files" || top.starts_with("sdcard_") || top.starts_with("storage_"))
}

/// What `cloud` holds of the backup `root`: its record, when it can be trusted, and the
/// fingerprint the company gives for each file now.
type Holds = (Manifest, HashMap<String, Option<String>>);

fn trusted_record(cloud: &dyn Remote, root: &Path) -> Result<Holds, CloudError> {
    let folder = folder_of(root)?;
    let prints = listed(cloud, &folder)?
        .into_iter()
        .map(|e| (e.rel, e.print))
        .collect();
    match read_record(cloud, &folder, root)? {
        Checked::Trusted(m) => Ok((m, prints)),
        Checked::None => Err(CloudError::Other(format!(
            crate::by_system!(
                "{} has no record of this backup yet, so nothing was removed from this PC.",
                "{} has no record of this backup yet, so nothing was removed from this computer."
            ),
            cloud.kind().name()
        ))),
        Checked::Untrusted(why) => Err(CloudError::Other(format!(
            crate::by_system!(
                "{why} Nothing was removed from this PC.",
                "{why} Nothing was removed from this computer."
            ),
            why = why
        ))),
    }
}

/// Removes from this computer each file of the backup `root` that every one of `clouds` holds
/// with the same SHA-256, and for which the company gives today the fingerprint it gave on
/// receipt. Each file is read again
/// first; the list of held files is saved before any file goes, so a cut-off run never loses
/// track of one. Run only right after a send to each of `clouds` that went well.
pub fn release_sent(root: &Path, clouds: &[&dyn Remote]) -> Result<Released, CloudError> {
    if clouds.is_empty() {
        return Ok(Released::default());
    }
    if crate::password::locked(root) {
        return Err(CloudError::Locked);
    }
    let records = clouds
        .iter()
        .map(|c| trusted_record(*c, root))
        .collect::<Result<Vec<_>, _>>()?;
    let _only_run = crate::disk::lock_backup(root).map_err(CloudError::Other)?;
    let walked = crate::disk::walk(root, |_| false);
    let mut out = Released::default();
    let mut held = Held::read(root);
    let mut going = Vec::new();
    for f in walked.files.iter().filter(|f| may_leave(&f.rel)) {
        if crate::job::stopped() {
            return Err(CloudError::Stopped);
        }
        let Some(rel) = BackupRel::new(&f.rel) else {
            continue;
        };
        let Ok(sha) = crate::backup::sha256(&f.path) else {
            out.kept += 1;
            continue;
        };
        // Recorded with these bytes, and the company still gives the fingerprint it gave then.
        let everywhere = records.iter().all(|(r, now)| {
            r.files.get(&f.rel).is_some_and(|e| {
                e.sha256 == sha
                    && e.len == f.len
                    && e.print.is_some()
                    && now.get(&f.rel) == Some(&e.print)
            })
        });
        if !everywhere {
            out.kept += 1;
            continue;
        }
        held.files.insert(
            rel,
            HeldFile {
                len: f.len,
                mtime: f.mtime,
                sha256: sha,
            },
        );
        going.push(f);
    }
    if going.is_empty() {
        return Ok(out);
    }
    held.save(root).map_err(|e| {
        CloudError::Other(format!(
            crate::by_system!("Could not save the list of files kept in the cloud ({e}). Nothing was removed from this PC.", "Could not save the list of files kept in the cloud ({e}). Nothing was removed from this computer."),
            e = e
        ))
    })?;
    for f in going {
        if std::fs::remove_file(&f.path).is_ok() {
            out.files += 1;
            out.bytes = out.bytes.saturating_add(f.len);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_photos_videos_and_files_may_live_in_the_cloud_alone() {
        for rel in [
            "files/DCIM/a.jpg",
            "sdcard_1234/Music/b.mp3",
            "storage_SD/c.txt",
            "history/2026-01-01_100000/files/DCIM/a.jpg",
            "files/DCIM/a.jpg.pbenc",
        ] {
            assert!(may_leave(rel), "{rel}");
        }
        for rel in [
            "checksums.sha256",
            "data/contacts.txt",
            "apps/com.example/base.apk",
            "history/2026-01-01_100000/run.json",
            "history/2026-01-01_100000/data/sms.txt",
            "files",
            "history",
        ] {
            assert!(!may_leave(rel), "{rel}");
        }
    }

    #[test]
    fn the_line_says_what_left_and_what_stayed() {
        let r = Released {
            files: 2,
            bytes: 2048,
            kept: 1,
        };
        let line = r.line();
        assert!(line.starts_with("2 files"), "{line}");
        assert!(line.contains("1 file stayed"), "{line}");
        assert_eq!(
            Released::default().line(),
            crate::by_system!(
                "Nothing was removed from this PC.",
                "Nothing was removed from this computer."
            )
        );
    }
}
