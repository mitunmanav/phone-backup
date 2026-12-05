//! Copying files from the phone into the backup without ever leaving half a file under a real
//! name. Each file is pulled into the backup's staging folder (`PULLING`) first; only a whole
//! file takes its place, and only once the older copy has moved into history.

use crate::backup::Job;
use crate::backup::local::{PULLING, system_time};
use crate::disk::Staged;
use crate::job::{Msg, STOPPED, hold};
use crate::password::crypt;
use crate::phone::Device;
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// What a pull did.
#[derive(Default)]
pub(crate) struct Pulled {
    /// Jobs whose file arrived whole and took its place.
    pub(crate) arrived: Vec<Job>,
    /// Files tried that did not arrive, as "phone path -> path here: why".
    pub(crate) errors: Vec<String>,
    /// Set when the pull ended early: Stop, or the phone was unplugged.
    pub(crate) stop: Option<&'static str>,
}

/// Most files in one `adb pull`, so progress moves inside a big Camera folder.
const BATCH: usize = 200;
/// Most characters of phone paths in one `adb pull`, well under Windows' 32,767 per command line.
const BATCH_CHARS: usize = 20_000;

/// Copies `jobs` with one `adb pull` per batch of files from one folder (one per file is far
/// slower). A file whose name in the backup differs from the phone's is pulled alone.
/// `keep(old, replaced)` keeps an older copy in history: with `replaced` a new copy is then
/// renamed over it, so it stays in place until then; otherwise it moves out of the latest
/// folder. False leaves the old one and the new copy is dropped. `each` hears of the jobs that arrived after every pull. A job with a
/// `.pbenc` path is sealed with `seal` as it takes its place.
pub(crate) fn pull(
    phone: &dyn Device,
    jobs: Vec<Job>,
    root: &Path,
    seal: Option<&crypt::Key>,
    keep: &dyn Fn(&Path, bool) -> bool,
    report: &dyn Fn(Msg),
    each: &dyn Fn(&[Job]),
) -> Pulled {
    let total = jobs.len();
    let tmp = root.join(PULLING);
    let mut out = Pulled::default();
    let (batches, single) = group(jobs);
    let mut done = 0;
    let mut step = |batch: &[Job], to: &Path, now: String, out: &mut Pulled| -> bool {
        if hold() {
            out.stop = Some(STOPPED);
            return false;
        }
        report(Msg::Progress { done, total, now });
        let _ = fs::remove_dir_all(&tmp);
        let ready = fs::create_dir_all(&tmp).and_then(|()| match batch {
            [_] => Ok(()),
            _ => fs::create_dir_all(to),
        });
        if let Err(e) = ready {
            out.errors
                .extend(batch.iter().map(|j| failure(j, &format!("{e}"))));
            done += batch.len();
            return true;
        }
        let remotes: Vec<&str> = batch.iter().map(|j| j.remote.as_str()).collect();
        phone.pull(&remotes, to);
        let mut arrived = Vec::new();
        for job in batch {
            let pulled = match batch {
                [_] => to.to_path_buf(),
                _ => to.join(phone_name(&job.remote)),
            };
            match take_place(&pulled, job, seal, keep) {
                Ok(()) => arrived.push(job.clone()),
                Err(e) => out.errors.push(failure(job, &e)),
            }
        }
        each(&arrived);
        done += batch.len();
        let all = arrived.len() == batch.len();
        out.arrived.extend(arrived);
        // A file that did not arrive may mean the phone is gone: then every later pull fails too.
        if !all && let Some(why) = phone.interrupted() {
            out.stop = Some(why);
            return false;
        }
        true
    };
    'all: {
        for (dir, jobs) in &batches {
            let now = dir.strip_prefix(root).unwrap_or(dir).display().to_string();
            for batch in split(jobs) {
                if !step(batch, &tmp.join("batch"), now.clone(), &mut out) {
                    break 'all;
                }
            }
        }
        for job in &single {
            let one = std::slice::from_ref(job);
            if !step(one, &tmp.join("one"), job.remote.clone(), &mut out) {
                break 'all;
            }
        }
    }
    let _ = fs::remove_dir_all(&tmp);
    report(Msg::Progress {
        done,
        total,
        now: String::new(),
    });
    out
}

fn failure(job: &Job, why: &str) -> String {
    format!("{} -> {}: {why}", job.remote, job.local.display())
}

/// The file name a phone path has.
fn phone_name(remote: &str) -> &str {
    remote.rsplit('/').next().unwrap_or(remote)
}

/// Jobs that can share an `adb pull`, by the folder they go to, and the jobs that must go alone:
/// adb names a pulled file after the phone's file, so one renamed for Windows is pulled alone.
fn group(jobs: Vec<Job>) -> (BTreeMap<PathBuf, Vec<Job>>, Vec<Job>) {
    let mut batches: BTreeMap<PathBuf, Vec<Job>> = BTreeMap::new();
    let mut single = Vec::new();
    for job in jobs {
        let name = crate::store::plain_path(&job.local);
        let same_name = name.file_name().and_then(|n| n.to_str()) == Some(phone_name(&job.remote));
        match (same_name, job.local.parent()) {
            (true, Some(dir)) => batches.entry(dir.to_path_buf()).or_default().push(job),
            _ => single.push(job),
        }
    }
    (batches, single)
}

/// `jobs` cut into batches of at most `BATCH` files and `BATCH_CHARS` characters of paths.
fn split(jobs: &[Job]) -> Vec<&[Job]> {
    let mut out = Vec::new();
    let mut start = 0;
    while start < jobs.len() {
        let (mut end, mut len) = (start, 0);
        while end < jobs.len()
            && end - start < BATCH
            && (end == start || len + jobs[end].remote.len() < BATCH_CHARS)
        {
            len += jobs[end].remote.len() + 3;
            end += 1;
        }
        out.push(&jobs[start..end]);
        start = end;
    }
    out
}

/// Puts a pulled file in its job's place once it is whole: it must have the size the phone
/// listed. The older copy moves into history first; when that fails the new copy is dropped.
fn take_place(
    pulled: &Path,
    job: &Job,
    seal: Option<&crypt::Key>,
    keep: &dyn Fn(&Path, bool) -> bool,
) -> Result<(), String> {
    let len = fs::metadata(pulled)
        .map_err(|_| "did not arrive".to_string())?
        .len();
    if len != job.size {
        let _ = fs::remove_file(pulled);
        return Err(format!("arrived with {len} of {} bytes", job.size));
    }
    if let Some(dir) = job.local.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    if crate::store::is_sealed(&job.local) {
        let key = seal.ok_or("the backup's password is not entered")?;
        let staged = seal_into(pulled, &job.local, key, job.mtime).map_err(|e| e.to_string());
        let _ = fs::remove_file(pulled);
        let staged = staged?;
        // A plain copy left from before the password moves aside too, so the backup never
        // holds the file both plain and sealed.
        if !keep(&job.local, true) || !keep(&crate::store::plain_path(&job.local), false) {
            return Err("the older copy could not be moved into history".into());
        }
        return staged.commit().map_err(|e| e.to_string());
    }
    // adb named the file, so it is staged in `PULLING` rather than beside its place; it is
    // flushed to the drive before the rename, as `Staged::commit` does.
    fs::OpenOptions::new()
        .write(true)
        .open(pulled)
        .and_then(|f| f.sync_all())
        .map_err(|e| e.to_string())?;
    if !keep(&job.local, true) {
        let _ = fs::remove_file(pulled);
        return Err("the older copy could not be moved into history".into());
    }
    fs::rename(pulled, &job.local).map_err(|e| e.to_string())
}

/// A sealed copy of the file at `plain`, staged beside `sealed` with the phone's time `mtime`,
/// ready to commit.
pub(crate) fn seal_into(
    plain: &Path,
    sealed: &Path,
    key: &crypt::Key,
    mtime: i64,
) -> io::Result<Staged> {
    let mut staged = Staged::new(sealed)?;
    {
        let file = staged.file()?;
        let mut r = io::BufReader::new(fs::File::open(plain)?);
        let mut w = io::BufWriter::new(&mut *file);
        crypt::encrypt(key, &mut r, &mut w)?;
        w.into_inner().map_err(|e| e.into_error())?;
    }
    staged.file()?.set_modified(system_time(mtime))?;
    Ok(staged)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::job::STOPPED;
    use crate::phone::DISCONNECTED;
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A phone made of files in memory. After `pulls_before_stop` pulls, the next one copies
    /// only half of each file and the phone counts as stopped (or unplugged).
    pub(crate) struct FakePhone {
        pub(crate) files: HashMap<String, Vec<u8>>,
        pub(crate) pulls_before_stop: usize,
        pub(crate) why: &'static str,
        pub(crate) pulls: AtomicUsize,
        pub(crate) asked: Mutex<Vec<Vec<String>>>,
    }

    impl FakePhone {
        pub(crate) fn new(files: &[(&str, &str)]) -> Self {
            FakePhone {
                files: files
                    .iter()
                    .map(|(p, b)| (p.to_string(), b.as_bytes().to_vec()))
                    .collect(),
                pulls_before_stop: usize::MAX,
                why: STOPPED,
                pulls: AtomicUsize::new(0),
                asked: Mutex::new(Vec::new()),
            }
        }

        fn gone(&self) -> bool {
            self.pulls.load(Ordering::Relaxed) > self.pulls_before_stop
        }
    }

    impl Device for FakePhone {
        fn serial(&self) -> &str {
            "fake"
        }

        fn id(&self) -> String {
            "fake".into()
        }

        fn shell(&self, _: &str) -> Result<String, String> {
            Ok(String::new())
        }

        fn shell_to_end(&self, _: &str) -> Result<String, String> {
            Ok(String::new())
        }

        fn pull(&self, remotes: &[&str], to: &Path) {
            self.pulls.fetch_add(1, Ordering::Relaxed);
            self.asked
                .lock()
                .unwrap()
                .push(remotes.iter().map(|r| r.to_string()).collect());
            for remote in remotes {
                let Some(bytes) = self.files.get(*remote) else {
                    continue;
                };
                let bytes = if self.gone() {
                    &bytes[..bytes.len() / 2]
                } else {
                    &bytes[..]
                };
                let at = match remotes {
                    [_] => to.to_path_buf(),
                    _ => to.join(phone_name(remote)),
                };
                fs::write(at, bytes).unwrap();
            }
        }

        fn push(&self, _: &[PathBuf], _: &str) -> Result<(), String> {
            Err("this phone only gives files".into())
        }

        fn install(&self, _: &[PathBuf]) -> Result<(), String> {
            Err("this phone only gives files".into())
        }

        fn connected(&self) -> bool {
            !self.gone()
        }

        fn interrupted(&self) -> Option<&'static str> {
            self.gone().then_some(self.why)
        }
    }

    pub(crate) fn job(root: &Path, remote: &str, local: &str, size: usize) -> Job {
        Job {
            remote: remote.into(),
            size: size as u64,
            mtime: 1_700_000_000,
            local: root.join(local),
        }
    }

    fn quiet(_: Msg) {}

    fn pull_all(phone: &FakePhone, jobs: Vec<Job>, root: &Path) -> Pulled {
        pull(phone, jobs, root, None, &|_, _| true, &quiet, &|_| {})
    }

    #[test]
    fn seal_into_stages_a_sealed_copy_with_the_phone_time() {
        let dir = tempfile::tempdir().unwrap();
        let k = crypt::Key::random();
        let plain = dir.path().join("pulled");
        fs::write(&plain, "photo").unwrap();
        let sealed = dir.path().join("a.jpg.pbenc");

        let staged = seal_into(&plain, &sealed, &k, 1_700_000_000).unwrap();

        let name = staged.path().file_name().unwrap().to_string_lossy();
        assert!(crate::disk::is_staging(&name), "{name}");
        assert!(!sealed.exists());
        staged.commit().unwrap();
        assert_eq!(
            fs::metadata(&sealed).unwrap().modified().unwrap(),
            system_time(1_700_000_000)
        );
        let bytes = crypt::decrypt_bytes(&k, &fs::read(&sealed).unwrap()).unwrap();
        assert_eq!(bytes.as_slice(), b"photo");
    }

    #[test]
    fn whole_files_take_their_place_and_nothing_is_left_behind() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let phone = FakePhone::new(&[("/sdcard/D/a.jpg", "aaaa"), ("/sdcard/D/b:c.txt", "bb")]);
        let jobs = vec![
            job(root, "/sdcard/D/a.jpg", "files/D/a.jpg", 4),
            job(root, "/sdcard/D/b:c.txt", "files/D/b_c.txt", 2),
        ];
        let got = pull_all(&phone, jobs, root);
        assert!(
            got.errors.is_empty() && got.stop.is_none(),
            "{:?}",
            got.errors
        );
        assert_eq!(got.arrived.len(), 2);
        assert_eq!(
            fs::read_to_string(root.join("files/D/a.jpg")).unwrap(),
            "aaaa"
        );
        assert_eq!(
            fs::read_to_string(root.join("files/D/b_c.txt")).unwrap(),
            "bb"
        );
        assert!(!root.join(PULLING).exists());
    }

    #[test]
    fn a_renamed_file_is_pulled_alone() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let phone = FakePhone::new(&[("/sdcard/D/a.jpg", "a"), ("/sdcard/D/b:c.txt", "b")]);
        let jobs = vec![
            job(root, "/sdcard/D/a.jpg", "files/D/a.jpg", 1),
            job(root, "/sdcard/D/b:c.txt", "files/D/b_c.txt", 1),
        ];
        pull_all(&phone, jobs, root);
        assert_eq!(
            *phone.asked.lock().unwrap(),
            [vec!["/sdcard/D/a.jpg"], vec!["/sdcard/D/b:c.txt"]]
        );
    }

    #[test]
    fn stop_mid_pull_keeps_the_old_copy_and_adds_no_half_file() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("files/D")).unwrap();
        fs::write(root.join("files/D/old.jpg"), "old").unwrap();
        let mut phone = FakePhone::new(&[
            ("/sdcard/A/first.jpg", "11"),
            ("/sdcard/D/new.jpg", "new bytes"),
            ("/sdcard/D/old.jpg", "changed"),
        ]);
        phone.pulls_before_stop = 1;
        let jobs = vec![
            job(root, "/sdcard/A/first.jpg", "files/A/first.jpg", 2),
            job(root, "/sdcard/D/new.jpg", "files/D/new.jpg", 9),
            job(root, "/sdcard/D/old.jpg", "files/D/old.jpg", 7),
        ];
        let kept = RefCell::new(Vec::new());
        let keep = |p: &Path, _: bool| {
            kept.borrow_mut().push(p.to_path_buf());
            true
        };
        let got = pull(&phone, jobs, root, None, &keep, &quiet, &|_| {});
        assert_eq!(got.stop, Some(STOPPED));
        assert_eq!(got.arrived.len(), 1);
        assert!(!root.join("files/D/new.jpg").exists());
        assert_eq!(
            fs::read_to_string(root.join("files/D/old.jpg")).unwrap(),
            "old"
        );
        // Nothing went into history: the old copy was never replaced.
        assert!(kept.borrow().iter().all(|p| p.ends_with("first.jpg")));
        assert!(!root.join(PULLING).exists());
    }

    #[test]
    fn an_unplug_ends_the_pull_after_the_batch_that_failed() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let names: Vec<String> = (0..5).map(|i| format!("/sdcard/F{i}/x.jpg")).collect();
        let files: Vec<(&str, &str)> = names.iter().map(|n| (n.as_str(), "xx")).collect();
        let mut phone = FakePhone::new(&files);
        phone.pulls_before_stop = 1;
        phone.why = DISCONNECTED;
        let jobs = (0..5)
            .map(|i| job(root, &names[i], &format!("files/F{i}/x.jpg"), 2))
            .collect();
        let got = pull_all(&phone, jobs, root);
        assert_eq!(got.stop, Some(DISCONNECTED));
        assert_eq!(phone.pulls.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn progress_counts_only_files_that_arrived() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        // The phone lists b.jpg with 5 bytes, but only 2 come.
        let phone = FakePhone::new(&[("/sdcard/D/a.jpg", "aaa"), ("/sdcard/D/b.jpg", "bb")]);
        let jobs = vec![
            job(root, "/sdcard/D/a.jpg", "files/D/a.jpg", 3),
            job(root, "/sdcard/D/b.jpg", "files/D/b.jpg", 5),
        ];
        let heard = RefCell::new(Vec::new());
        let each = |js: &[Job]| {
            heard
                .borrow_mut()
                .extend(js.iter().map(|j| j.remote.clone()))
        };
        let got = pull(&phone, jobs, root, None, &|_, _| true, &quiet, &each);
        assert_eq!(*heard.borrow(), ["/sdcard/D/a.jpg"]);
        assert_eq!(got.errors.len(), 1);
        assert!(
            got.errors[0].contains("arrived with 2 of 5 bytes"),
            "{:?}",
            got.errors
        );
        assert!(!root.join("files/D/b.jpg").exists());
    }

    #[test]
    fn a_new_copy_waits_when_the_old_one_cannot_be_kept() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("files")).unwrap();
        fs::write(root.join("files/a.txt"), "old").unwrap();
        let phone = FakePhone::new(&[("/sdcard/a.txt", "new")]);
        let jobs = vec![job(root, "/sdcard/a.txt", "files/a.txt", 3)];
        let got = pull(&phone, jobs, root, None, &|_, _| false, &quiet, &|_| {});
        assert!(got.arrived.is_empty());
        assert_eq!(fs::read_to_string(root.join("files/a.txt")).unwrap(), "old");
    }

    #[test]
    fn a_sealed_file_is_sealed_with_the_phones_time() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let key = crypt::Key::random();
        let phone = FakePhone::new(&[("/sdcard/a.txt", "secret")]);
        let jobs = vec![job(root, "/sdcard/a.txt", "files/a.txt.pbenc", 6)];
        let got = pull(
            &phone,
            jobs,
            root,
            Some(&key),
            &|_, _| true,
            &quiet,
            &|_| {},
        );
        assert_eq!(got.arrived.len(), 1, "{:?}", got.errors);
        let sealed = fs::read(root.join("files/a.txt.pbenc")).unwrap();
        assert_eq!(
            crypt::decrypt_bytes(&key, &sealed).unwrap().as_slice(),
            b"secret"
        );
        let meta = fs::metadata(root.join("files/a.txt.pbenc")).unwrap();
        assert_eq!(crate::backup::local::stamp(&meta).1, 1_700_000_000);
        assert_eq!(fs::read_dir(root.join("files")).unwrap().count(), 1);
    }

    #[test]
    fn a_new_sealed_copy_moves_the_plain_one_aside() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("files")).unwrap();
        fs::write(root.join("files/a.txt"), "old plain").unwrap();
        let key = crypt::Key::random();
        let phone = FakePhone::new(&[("/sdcard/a.txt", "secret")]);
        let jobs = vec![job(root, "/sdcard/a.txt", "files/a.txt.pbenc", 6)];
        let kept = RefCell::new(Vec::new());
        let keep = |p: &Path, _: bool| {
            kept.borrow_mut().push(p.to_path_buf());
            let _ = fs::remove_file(p);
            true
        };
        let got = pull(&phone, jobs, root, Some(&key), &keep, &quiet, &|_| {});
        assert_eq!(got.arrived.len(), 1, "{:?}", got.errors);
        assert!(kept.borrow().contains(&root.join("files/a.txt")));
        let names: Vec<_> = fs::read_dir(root.join("files"))
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, ["a.txt.pbenc"]);
    }
}
