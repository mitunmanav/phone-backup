//! Sending a backup to the cloud: one file at a time, each checked against the company's own
//! fingerprint before the cloud's record counts it as sent.

use crate::cloud::error::CloudError;
use crate::cloud::hash::print_of;
use crate::cloud::manifest::Record;
use crate::cloud::plan::{Upload, record_of};
use crate::cloud::remote::{Remote, Resume};
use std::path::Path;

/// What a file being replaced goes up as first, beside the file it replaces: the old copy stays
/// whole until the new one is checked. A plan trashes any left behind by a send cut off between
/// the two steps.
pub const SENDING: &str = ".pbsend";

/// Sends one file of the plan, `upload`, from `local` (its path on this computer) to `folder`
/// in the cloud, and gives its record once the company's fingerprint matches the file here. A
/// file that replaces another goes up under a temporary name first and takes the other's place
/// only once checked, so a cut connection or a damaged upload never leaves the cloud without a
/// whole copy.
pub fn send_file(
    cloud: &dyn Remote,
    folder: &str,
    upload: &Upload,
    local: &Path,
    resume: &dyn Resume,
    sent: &dyn Fn(u64),
) -> Result<Record, CloudError> {
    let cannot_read = |e: std::io::Error| {
        CloudError::Other(format!(
            "Could not read {} in the backup on this computer: {e}.",
            upload.rel
        ))
    };
    let expected = print_of(cloud.print_kind(), local, &upload.sha256).map_err(cannot_read)?;
    let target = format!("{folder}/{}", upload.rel);
    let first = match upload.replaces {
        true => format!("{target}{SENDING}"),
        false => target.clone(),
    };
    let mut file = std::fs::File::open(local).map_err(cannot_read)?;
    let got = cloud.upload(&first, &mut file, upload.len, resume, sent)?;
    resume.clear();
    let matches = got.len == upload.len
        && got
            .print
            .as_deref()
            .is_none_or(|p| p.eq_ignore_ascii_case(&expected));
    if !matches {
        let _ = cloud.trash(&first);
        return Err(CloudError::Other(format!(
            "{} arrived at {} changed on the way, so it was not kept. Press Try again.",
            upload.rel,
            cloud.kind().name()
        )));
    }
    if upload.replaces {
        cloud.rename(&first, &target)?;
    }
    Ok(record_of(upload, got.print.or(Some(expected))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloud::kind::Kind;
    use crate::cloud::remote::fake::FakeCloud;
    use crate::cloud::remote::{Entry, NoResume, PrintKind, Source, Space};
    use sha2::{Digest, Sha256};

    fn upload(dir: &Path, rel: &str, text: &str, replaces: bool) -> (Upload, std::path::PathBuf) {
        let path = dir.join(rel.replace('/', "_"));
        std::fs::write(&path, text).unwrap();
        (
            Upload {
                rel: rel.into(),
                len: text.len() as u64,
                mtime: 7,
                sha256: crate::password::hex(&Sha256::digest(text)),
                replaces,
            },
            path,
        )
    }

    #[test]
    fn a_new_file_goes_up_under_its_own_name_and_is_recorded_with_its_fingerprint() {
        let dir = tempfile::tempdir().unwrap();
        let cloud = FakeCloud::default();
        let (u, path) = upload(dir.path(), "files/a.jpg", "photo", false);

        let record = send_file(&cloud, "Pixel_1", &u, &path, &NoResume, &|_| {}).unwrap();

        assert_eq!(cloud.file("Pixel_1/files/a.jpg").unwrap(), b"photo");
        assert_eq!(record.print.as_deref(), Some(u.sha256.as_str()));
        assert_eq!(record.mtime, 7);
    }

    #[test]
    fn a_file_that_replaces_another_takes_its_place_only_once_whole() {
        let dir = tempfile::tempdir().unwrap();
        let cloud = FakeCloud::default();
        cloud
            .files
            .lock()
            .unwrap()
            .insert("Pixel_1/files/a.txt".into(), b"old".to_vec());
        let (u, path) = upload(dir.path(), "files/a.txt", "new", true);

        send_file(&cloud, "Pixel_1", &u, &path, &NoResume, &|_| {}).unwrap();

        assert_eq!(cloud.names(), ["Pixel_1/files/a.txt"]);
        assert_eq!(cloud.file("Pixel_1/files/a.txt").unwrap(), b"new");
    }

    /// A cloud that damages what it receives.
    struct Damaging(FakeCloud);

    impl Remote for Damaging {
        fn kind(&self) -> Kind {
            self.0.kind()
        }
        fn print_kind(&self) -> PrintKind {
            self.0.print_kind()
        }
        fn list(&self, folder: &str) -> Result<Vec<Entry>, CloudError> {
            self.0.list(folder)
        }
        fn folders(&self) -> Result<Vec<String>, CloudError> {
            self.0.folders()
        }
        fn upload(
            &self,
            rel: &str,
            _: &mut dyn Source,
            len: u64,
            resume: &dyn Resume,
            sent: &dyn Fn(u64),
        ) -> Result<Entry, CloudError> {
            let junk = vec![b'x'; len as usize];
            self.0
                .upload(rel, &mut std::io::Cursor::new(junk), len, resume, sent)
        }
        fn download(
            &self,
            rel: &str,
            from: u64,
            to: &mut dyn std::io::Write,
        ) -> Result<(), CloudError> {
            self.0.download(rel, from, to)
        }
        fn rename(&self, from: &str, to: &str) -> Result<(), CloudError> {
            self.0.rename(from, to)
        }
        fn trash(&self, rel: &str) -> Result<(), CloudError> {
            self.0.trash(rel)
        }
        fn space(&self) -> Result<Space, CloudError> {
            self.0.space()
        }
        fn sign_out(&self) -> Result<(), CloudError> {
            self.0.sign_out()
        }
    }

    #[test]
    fn a_file_that_arrives_changed_is_trashed_and_the_old_copy_stays() {
        let dir = tempfile::tempdir().unwrap();
        let cloud = Damaging(FakeCloud::default());
        cloud
            .0
            .files
            .lock()
            .unwrap()
            .insert("Pixel_1/files/a.txt".into(), b"old".to_vec());
        let (u, path) = upload(dir.path(), "files/a.txt", "new", true);

        let e = send_file(&cloud, "Pixel_1", &u, &path, &NoResume, &|_| {}).unwrap_err();

        assert!(e.to_string().contains("changed on the way"), "{e}");
        assert_eq!(cloud.0.file("Pixel_1/files/a.txt").unwrap(), b"old");
        assert_eq!(*cloud.0.bin.lock().unwrap(), ["Pixel_1/files/a.txt.pbsend"]);
    }
}
