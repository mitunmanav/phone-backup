//! Sending a backup to the cloud: one file at a time, each checked against the company's own
//! fingerprint before the cloud's record counts it as sent.

use crate::cloud::claim::{CLOUD_LOCK, Claim};
use crate::cloud::error::CloudError;
use crate::cloud::hash::print_of;
use crate::cloud::manifest::{
    Checked, MANIFEST, MANIFEST_SIG, Manifest, Record, check_manifest, sign_manifest,
};
use crate::cloud::plan::{Local, Upload, plan, record_of};
use crate::cloud::remote::{NoResume, Remote, Resume};
use crate::cloud::secret::Vault;
use crate::job::Msg;
use crate::words::size;
use std::io::Cursor;
use std::path::Path;
use std::time::{Duration, Instant};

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

/// What a send did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Sent {
    /// Files sent, and their bytes.
    pub files: usize,
    pub bytes: u64,
    /// Files moved into history in the cloud, and files moved to the company's bin.
    pub moved: usize,
    pub trashed: usize,
    /// Files that were already in the cloud as they are here.
    pub same: usize,
    /// What the user should know, such as a record that did not check out.
    pub notes: Vec<String>,
}

impl Sent {
    /// One line for the user.
    pub fn line(&self, cloud: &str) -> String {
        let mut line = match self.files {
            0 => format!("{cloud} was already up to date."),
            n => format!(
                "Sent {} ({}) to {cloud}.",
                crate::words::files(n),
                size(self.bytes)
            ),
        };
        for note in &self.notes {
            line.push(' ');
            line.push_str(note);
        }
        line
    }
}

/// How often the cloud's record is saved while a long send goes on, so a send cut off loses
/// little of its record: files sent but not recorded are only compared again next time.
const SAVE_EVERY: Duration = Duration::from_secs(120);
/// How often the cloud lock says the send still goes on.
const RENEW_EVERY: Duration = Duration::from_secs(1800);

/// Where an upload's session is kept between runs: in the vault, like a sign-in, named by the
/// cloud, the account and the file, so a send of a changed file never carries on an old one.
pub struct VaultResume {
    vault: Vault,
    name: String,
}

impl VaultResume {
    pub fn new(vault: &Vault, cloud: &dyn Remote, folder: &str, upload: &Upload) -> VaultResume {
        use sha2::{Digest, Sha256};
        let key = format!(
            "{}\n{}\n{folder}\n{}\n{}\n{}",
            cloud.kind().key(),
            cloud.account(),
            upload.rel,
            upload.len,
            upload.sha256
        );
        VaultResume {
            vault: vault.clone(),
            name: format!("session/{}", crate::password::hex(&Sha256::digest(key))),
        }
    }
}

impl Resume for VaultResume {
    fn load(&self) -> Option<String> {
        self.vault.read(&self.name).map(|s| s.to_string())
    }
    fn save(&self, session: &str) {
        let _ = self.vault.save(&self.name, session);
    }
    fn clear(&self) {
        let _ = self.vault.delete(&self.name);
    }
}

/// The name of this computer, for the cloud lock.
fn computer() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "Another computer".into())
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// The backup folder's name, which is its folder's name in the cloud too.
pub fn folder_of(root: &Path) -> Result<String, CloudError> {
    root.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| crate::disk::BackupRel::new(n).is_some())
        .ok_or_else(|| {
            CloudError::Other(format!(
                "{} cannot be sent: its folder name cannot be used in the cloud.",
                root.display()
            ))
        })
}

/// The cloud's files in the backup folder `folder`, by path from it, without the cloud copy's
/// own files.
pub(crate) fn listed(
    cloud: &dyn Remote,
    folder: &str,
) -> Result<Vec<crate::cloud::remote::Entry>, CloudError> {
    let prefix = format!("{folder}/");
    Ok(cloud
        .list(folder)?
        .into_iter()
        .filter_map(|mut e| {
            e.rel = e.rel.strip_prefix(&prefix)?.to_string();
            (![MANIFEST, MANIFEST_SIG, CLOUD_LOCK].contains(&e.rel.as_str())).then_some(e)
        })
        .collect())
}

/// Reads the cloud's record of `folder` for the backup `root`, if `listing` (the whole folder,
/// paths from the app's folder) shows one.
pub(crate) fn read_record(
    cloud: &dyn Remote,
    folder: &str,
    root: &Path,
) -> Result<Checked, CloudError> {
    let names: Vec<String> = cloud.list(folder)?.into_iter().map(|e| e.rel).collect();
    let fetch = |name: &str| -> Result<Option<Vec<u8>>, CloudError> {
        let rel = format!("{folder}/{name}");
        if !names.contains(&rel) {
            return Ok(None);
        }
        let mut bytes = Vec::new();
        cloud.download(&rel, 0, &mut bytes)?;
        Ok(Some(bytes))
    };
    let (record, sig) = (fetch(MANIFEST)?, fetch(MANIFEST_SIG)?);
    check_manifest(root, record.as_deref(), sig.as_deref())
}

/// A time no file has: a file recorded with it is read again at the next send.
const RECHECK: i64 = i64::MIN;

/// `record` as it can be saved at `now`: a file changed in the last two seconds could change
/// again within the same second, keeping its size and time, so its time is not kept and the
/// next send reads it again to see.
fn settled(record: &Manifest, now: i64) -> Manifest {
    let mut out = record.clone();
    for r in out.files.values_mut() {
        if r.mtime >= now.saturating_sub(2) {
            r.mtime = RECHECK;
        }
    }
    out
}

/// Saves `record` as the cloud's record of `folder`, signed when the backup `root` has a
/// password.
pub(crate) fn save_record(
    cloud: &dyn Remote,
    folder: &str,
    root: &Path,
    record: &Manifest,
) -> Result<(), CloudError> {
    let bytes = settled(record, now()).to_bytes();
    let sig = sign_manifest(root, &bytes)?;
    let put = |name: &str, bytes: Vec<u8>| {
        let len = bytes.len() as u64;
        cloud
            .upload(
                &format!("{folder}/{name}"),
                &mut Cursor::new(bytes),
                len,
                &NoResume,
                &|_| {},
            )
            .map(drop)
    };
    put(MANIFEST, bytes)?;
    if let Some(sig) = sig {
        put(MANIFEST_SIG, sig.into_bytes())?;
    }
    Ok(())
}

/// Sends the backup `root` to `cloud`: only what is new or changed, each file checked against the
/// company's fingerprint, the cloud's record saved as it goes. `vault` keeps upload sessions so a
/// cut-off send carries on inside a file. Says how far it got through `report`.
pub fn send_backup(
    cloud: &dyn Remote,
    root: &Path,
    vault: &Vault,
    report: &dyn Fn(Msg),
) -> Result<Sent, CloudError> {
    let company = cloud.kind().name();
    if crate::password::locked(root) {
        return Err(CloudError::Locked);
    }
    let folder = folder_of(root)?;
    // No backup or other job changes the folder while it is sent.
    let _only_run = crate::disk::lock_backup(root).map_err(CloudError::Other)?;
    report(Msg::Status(format!("Reading what {company} holds…")));
    let claim = Claim::take(cloud, &folder, &computer(), now())?;
    let result = send_claimed(cloud, root, &folder, vault, report, &claim);
    let released = claim.release(now());
    let sent = result?;
    released?;
    Ok(sent)
}

fn send_claimed(
    cloud: &dyn Remote,
    root: &Path,
    folder: &str,
    vault: &Vault,
    report: &dyn Fn(Msg),
    claim: &Claim,
) -> Result<Sent, CloudError> {
    let company = cloud.kind().name();
    let mut out = Sent::default();
    let record = match read_record(cloud, folder, root)? {
        Checked::Trusted(m) => m,
        Checked::None => Manifest::default(),
        Checked::Untrusted(why) => {
            out.notes.push(format!(
                "{why} Every file was compared again, and nothing in {company} was moved or trashed."
            ));
            Manifest::default()
        }
    };
    let walked = crate::disk::walk(root, |_| false);
    if let Some((path, e)) = walked.errors.first() {
        return Err(CloudError::Other(format!(
            "Could not read {} in the backup on this computer: {e}. Nothing was sent.",
            path.display()
        )));
    }
    let mut local: Vec<Local> = walked
        .files
        .iter()
        .map(|f| Local {
            rel: f.rel.clone(),
            len: f.len,
            mtime: f.mtime,
        })
        .collect();
    // Files kept only in the cloud count as the backup's own, as they were when they left.
    let held = crate::library::Held::read(root);
    let here: std::collections::HashSet<&str> =
        walked.files.iter().map(|f| f.rel.as_str()).collect();
    let held_only = |rel: &str| held.files.contains_key(rel) && !here.contains(rel);
    local.extend(
        held.files
            .iter()
            .filter(|(rel, _)| !here.contains(rel.as_str()))
            .map(|(rel, h)| Local {
                rel: rel.as_str().to_string(),
                len: h.len,
                mtime: h.mtime,
            }),
    );
    let in_cloud = listed(cloud, folder)?;
    report(Msg::Status("Comparing the backup with the cloud…".into()));
    let sha = |rel: &str| match held.files.get(rel) {
        Some(h) if held_only(rel) => Ok(h.sha256.clone()),
        _ => crate::backup::sha256(&local_path(root, rel)),
    };
    let mut todo = plan(&local, &record, &in_cloud, &sha)?;
    adopt_sent(cloud, root, &in_cloud, &mut todo)?;
    out.same = todo.same;
    if todo.nothing() && record == todo.record {
        return Ok(out);
    }
    let needed = todo.bytes();
    if let Some(free) = cloud.space()?.free()
        && needed > free
    {
        return Err(CloudError::Full {
            company: cloud.kind().company(),
            needed,
            free,
        });
    }
    let mut record = todo.record.clone();
    for (from, to) in &todo.moves {
        cloud.rename(&format!("{folder}/{from}"), &format!("{folder}/{to}"))?;
        out.moved += 1;
    }
    save_record(cloud, folder, root, &record)?;
    let (mut saved_at, mut renewed_at) = (Instant::now(), Instant::now());
    let total = todo.uploads.len();
    let mut not_here = 0;
    for (n, upload) in todo.uploads.iter().enumerate() {
        if crate::job::stopped() {
            save_record(cloud, folder, root, &record)?;
            return Err(CloudError::Stopped);
        }
        // Kept only in another cloud: there is nothing on this computer to send.
        if held_only(&upload.rel) {
            not_here += 1;
            continue;
        }
        let before = out.bytes;
        let line = |done: u64| {
            format!(
                "Sending to {company}: {} of {}",
                size(before + done),
                size(needed)
            )
        };
        report(Msg::Progress {
            done: n,
            total,
            now: upload.rel.clone(),
        });
        let resume = VaultResume::new(vault, cloud, folder, upload);
        let step = |done: u64| {
            report(Msg::Step {
                done: ((before + done) >> 20) as usize,
                total: (needed >> 20).max(1) as usize,
                line: line(done),
            })
        };
        let sent = send_file(
            cloud,
            folder,
            upload,
            &local_path(root, &upload.rel),
            &resume,
            &step,
        );
        match sent {
            Ok(r) => {
                record.files.insert(upload.rel.clone(), r);
                out.files += 1;
                out.bytes += upload.len;
            }
            Err(e) => {
                // What was sent so far stays recorded, so Try again carries on from there.
                let _ = save_record(cloud, folder, root, &record);
                return Err(e);
            }
        }
        if saved_at.elapsed() >= SAVE_EVERY {
            save_record(cloud, folder, root, &record)?;
            saved_at = Instant::now();
        }
        if renewed_at.elapsed() >= RENEW_EVERY {
            claim.renew(now())?;
            renewed_at = Instant::now();
        }
    }
    if not_here > 0 {
        out.notes.push(format!(
            crate::by_system!("{} kept only in another cloud could not be sent: download the backup to this PC, then send again.", "{} kept only in another cloud could not be sent: download the backup to this computer, then send again."),
            crate::words::files(not_here)
        ));
    }
    for rel in &todo.trash {
        cloud.trash(&format!("{folder}/{rel}"))?;
        record.files.remove(rel);
        out.trashed += 1;
    }
    save_record(cloud, folder, root, &record)?;
    report(Msg::Progress {
        done: total,
        total,
        now: String::new(),
    });
    Ok(out)
}

/// Files the cloud already holds with the same contents, though its record does not list them,
/// as when a send was cut off before it could save its record: they are recorded, not sent
/// again. The company's fingerprint decides, worked out here from the file.
fn adopt_sent(
    cloud: &dyn Remote,
    root: &Path,
    in_cloud: &[crate::cloud::remote::Entry],
    todo: &mut crate::cloud::plan::Plan,
) -> Result<(), CloudError> {
    let listed: std::collections::BTreeMap<&str, &crate::cloud::remote::Entry> =
        in_cloud.iter().map(|e| (e.rel.as_str(), e)).collect();
    let mut left = Vec::new();
    for upload in std::mem::take(&mut todo.uploads) {
        let there = listed
            .get(upload.rel.as_str())
            .filter(|e| e.len == upload.len)
            .and_then(|e| e.print.clone());
        let same = match &there {
            Some(print) => print_of(
                cloud.print_kind(),
                &local_path(root, &upload.rel),
                &upload.sha256,
            )
            .is_ok_and(|mine| mine.eq_ignore_ascii_case(print)),
            None => false,
        };
        match same {
            true => {
                todo.record
                    .files
                    .insert(upload.rel.clone(), record_of(&upload, there));
                todo.same += 1;
            }
            false => left.push(upload),
        }
    }
    todo.uploads = left;
    Ok(())
}

/// The path on this computer of `rel`, a path the walk of the backup `root` gave.
fn local_path(root: &Path, rel: &str) -> std::path::PathBuf {
    rel.split('/')
        .fold(root.to_path_buf(), |p, part| p.join(part))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_changed_just_before_its_record_is_saved_is_read_again_next_time() {
        let mut record = Manifest::default();
        for (rel, mtime) in [("old", 100), ("new", 999), ("phone", 1_000 - 3)] {
            record.files.insert(
                rel.into(),
                Record {
                    len: 1,
                    sha256: "a".repeat(64),
                    mtime,
                    print: None,
                },
            );
        }
        let saved = settled(&record, 1_000);
        assert_eq!(saved.files["old"].mtime, 100);
        assert_eq!(saved.files["phone"].mtime, 997);
        assert_eq!(saved.files["new"].mtime, RECHECK);
        assert_eq!(Manifest::from_bytes(&saved.to_bytes()).unwrap(), saved);
    }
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
        fn account(&self) -> &str {
            self.0.account()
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

    fn write(root: &Path, rel: &str, text: &str) {
        let path = local_path(root, rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn backup(files: &[(&str, &str)]) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Pixel_1");
        for (rel, text) in files {
            write(&root, rel, text);
        }
        (dir, root)
    }

    #[test]
    fn a_backup_is_sent_with_its_record_and_a_second_send_sends_nothing() {
        let (_dir, root) = backup(&[("checksums.sha256", "sums"), ("files/DCIM/a.jpg", "photo")]);
        let cloud = FakeCloud::default();
        let vault = Vault::in_memory();

        let first = send_backup(&cloud, &root, &vault, &|_| {}).unwrap();
        let second = send_backup(&cloud, &root, &vault, &|_| {}).unwrap();

        assert_eq!((first.files, first.bytes), (2, 4 + 5));
        assert_eq!(cloud.file("Pixel_1/files/DCIM/a.jpg").unwrap(), b"photo");
        let record = Manifest::from_bytes(&cloud.file("Pixel_1/cloud.json").unwrap()).unwrap();
        assert_eq!(record.files.len(), 2);
        assert_eq!((second.files, second.same), (0, 2));
        assert_eq!(
            second.line("Google Drive"),
            "Google Drive was already up to date."
        );
        assert!(
            cloud.file("Pixel_1/cloud.sig").is_none(),
            "no password, no signature"
        );
    }

    #[test]
    fn a_send_that_does_not_fit_stops_before_sending_anything() {
        let photo = "p".repeat(600);
        let (_dir, root) = backup(&[("files/a.jpg", &photo)]);
        // Room for the cloud lock, not for the photo.
        let cloud = FakeCloud {
            total: Some(1150),
            ..FakeCloud::default()
        };
        cloud
            .files
            .lock()
            .unwrap()
            .insert("Other/x".into(), vec![0; 850]);

        let e = send_backup(&cloud, &root, &Vault::in_memory(), &|_| {}).unwrap_err();

        assert!(matches!(e, CloudError::Full { needed: 600, .. }), "{e:?}");
        assert!(cloud.file("Pixel_1/files/a.jpg").is_none());
    }

    #[test]
    fn a_locked_backup_asks_for_its_password_and_a_signed_record_is_kept_beside_it() {
        let (_dir, root) = backup(&[("files/a.jpg", "photo")]);
        crate::password::set_password(&root, "pw", crate::password::Scope::All).unwrap();
        let cloud = FakeCloud::default();

        send_backup(&cloud, &root, &Vault::in_memory(), &|_| {}).unwrap();
        assert!(cloud.file("Pixel_1/cloud.sig").is_some());

        crate::password::forget(&root);
        assert_eq!(
            send_backup(&cloud, &root, &Vault::in_memory(), &|_| {}).unwrap_err(),
            CloudError::Locked
        );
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
