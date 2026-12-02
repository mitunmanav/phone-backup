//! The `checksums.sha256` file: hashing what a backup holds and checking it later.

use crate::backup::adb::stamps;
use crate::disk::write_whole;
use crate::job::{Msg, par_map, stopped};
use crate::library::verify_history;
use crate::words::{count, files};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

/// Lists files whose name was changed to be legal on Windows: "files/Docs/_CON.txt<TAB>/sdcard/Docs/CON.txt".
pub const RENAMED: &str = "renamed.txt";

/// The renamed files of a backup folder: path inside it (with `/`) to the phone path.
pub fn renamed(root: &Path) -> BTreeMap<String, String> {
    fs::read_to_string(root.join(RENAMED))
        .unwrap_or_default()
        .lines()
        // safe_name turns tabs into `_`, so the first tab always ends the local path.
        .filter_map(|l| {
            l.split_once('\t')
                .map(|(a, b)| (a.to_string(), b.to_string()))
        })
        .collect()
}

/// Adds `more` (path inside the backup with `/`, phone path) to the backup's renamed files.
/// Written whole or not at all: restore reads this list to put the real names back.
pub(crate) fn save_renamed(
    root: &Path,
    more: impl IntoIterator<Item = (String, String)>,
) -> std::io::Result<()> {
    let mut map = renamed(root);
    let before = map.clone();
    map.extend(more);
    if map == before && root.join(RENAMED).exists() {
        return Ok(());
    }
    let text: String = map
        .iter()
        .map(|(local, remote)| format!("{local}\t{remote}\n"))
        .collect();
    fs::create_dir_all(root)?;
    write_whole(&root.join(RENAMED), text.as_bytes())
}

/// SHA-256 of every file in a backup, in `sha256sum` format so `sha256sum -c` can check it too.
pub const CHECKSUMS: &str = "checksums.sha256";

/// The sums of a backup folder: path inside it (with `/`) to the hex SHA-256.
pub fn read_sums(root: &Path) -> BTreeMap<String, String> {
    fs::read_to_string(root.join(CHECKSUMS))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| {
            l.split_once("  ")
                .map(|(sum, path)| (path.to_string(), sum.to_string()))
        })
        .collect()
}

/// `path` inside `root`, with `/` as `sha256sum` writes it.
pub fn rel(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

pub fn sha256(path: &Path) -> std::io::Result<String> {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut hex = String::with_capacity(64);
    for b in sha256_bytes(path)? {
        hex.push(HEX[usize::from(b >> 4)] as char);
        hex.push(HEX[usize::from(b & 15)] as char);
    }
    Ok(hex)
}

/// SHA-256 of a file, read in chunks so large videos never sit in memory.
pub fn sha256_bytes(path: &Path) -> std::io::Result<[u8; 32]> {
    use sha2::Digest;
    let (mut file, mut hasher) = (fs::File::open(path)?, sha2::Sha256::new());
    // 256 KB reads: fewer system calls than small ones, and still small enough to stay in cache.
    let mut buf = vec![0; 1 << 18];
    loop {
        match file.read(&mut buf)? {
            0 => return Ok(hasher.finalize().into()),
            n => hasher.update(&buf[..n]),
        }
    }
}

/// Drops the sums of `fresh` files (just rewritten) and of files gone from the folder, then
/// hashes each `known` file that has no sum. Old sums of untouched files are kept, so a later
/// backup hashes only what it copied. A failed write leaves the old checksum file whole.
pub fn update_sums(
    root: &Path,
    fresh: &[PathBuf],
    known: &[PathBuf],
    report: &dyn Fn(Msg),
) -> std::io::Result<()> {
    update_sums_with(root, fresh, known, HashMap::new(), report)
}

/// `update_sums`, with sums already made for some of the `known` files, such as by a `Hasher`
/// while they were copied. Those files are not read again.
pub(crate) fn update_sums_with(
    root: &Path,
    fresh: &[PathBuf],
    known: &[PathBuf],
    mut ready: HashMap<PathBuf, String>,
    report: &dyn Fn(Msg),
) -> std::io::Result<()> {
    let old = read_sums(root);
    let mut sums = old.clone();
    // One walk of the folder says which files are there; only names it misses (another letter
    // case, an unreadable folder) are asked about one by one.
    let there: HashSet<String> = stamps(root).keys().map(|p| rel(root, p)).collect();
    sums.retain(|path, _| there.contains(path) || root.join(path).is_file());
    for p in fresh {
        sums.remove(&rel(root, p));
    }
    let mut todo: Vec<&PathBuf> = Vec::new();
    for p in known {
        let key = rel(root, p);
        if sums.contains_key(&key) {
            continue;
        }
        match ready.remove(p) {
            Some(sum) => {
                sums.insert(key, sum);
            }
            None => todo.push(p),
        }
    }
    let mut said = usize::MAX;
    let hashed = par_map(
        &todo,
        // A file that failed to copy is not there to hash; it gets its sum next time.
        |p| (!stopped()).then(|| sha256(p).ok()).flatten(),
        &mut |n| {
            // Many files: say how far it got, a few times a second at most.
            if todo.len() > 100 && n / 100 != said / 100 {
                said = n;
                report(Msg::Status(format!(
                    "Saving checksums: {} of {}…",
                    count(n),
                    files(todo.len())
                )));
            }
        },
    );
    for (p, sum) in todo.iter().zip(hashed) {
        if let Some(sum) = sum {
            sums.insert(rel(root, p), sum);
        }
    }
    if sums == old {
        return Ok(());
    }
    write_sums(root, &sums)
}

/// Saves the backup's checksums whole: a failed write leaves the old file as it was.
pub fn write_sums(root: &Path, sums: &BTreeMap<String, String>) -> std::io::Result<()> {
    let text: String = sums
        .iter()
        .map(|(path, sum)| format!("{sum}  {path}\n"))
        .collect();
    write_whole(&root.join(CHECKSUMS), text.as_bytes())
}

/// Hashes files on a few threads while the backup goes on copying, so each file is read while
/// it is still in memory and the copy does not wait for it.
pub(crate) struct Hasher {
    tx: Option<std::sync::mpsc::Sender<PathBuf>>,
    workers: Vec<std::thread::JoinHandle<Vec<(PathBuf, String)>>>,
}

impl Hasher {
    pub(crate) fn new() -> Self {
        let (tx, rx) = std::sync::mpsc::channel::<PathBuf>();
        let rx = std::sync::Arc::new(std::sync::Mutex::new(rx));
        let workers = (0..2)
            .map(|_| {
                let rx = rx.clone();
                std::thread::spawn(move || {
                    let mut done = Vec::new();
                    loop {
                        let next = rx.lock().unwrap_or_else(|e| e.into_inner()).recv();
                        let Ok(path) = next else { break };
                        if stopped() {
                            break;
                        }
                        if let Ok(sum) = sha256(&path) {
                            done.push((path, sum));
                        }
                    }
                    done
                })
            })
            .collect();
        Hasher {
            tx: Some(tx),
            workers,
        }
    }

    /// Queues a file that has arrived whole.
    pub(crate) fn add(&self, path: PathBuf) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(path);
        }
    }

    /// Waits for the queued files and returns their sums.
    pub(crate) fn finish(mut self) -> HashMap<PathBuf, String> {
        drop(self.tx.take());
        std::mem::take(&mut self.workers)
            .into_iter()
            .flat_map(|w| w.join().unwrap_or_default())
            .collect()
    }
}

/// Re-hashes every file listed in a backup's checksums and says which changed or went missing.
pub fn verify(root: &Path, report: &dyn Fn(Msg)) -> Result<String, String> {
    let sums = read_sums(root);
    if sums.is_empty() {
        return Err("This backup has no checksums yet. Back it up again to add them.".into());
    }
    let list: Vec<(&String, &String)> = sums.iter().collect();
    let mut shown = usize::MAX;
    // What is wrong with each file: (changed, missing, unreadable), or None when it matches.
    // Stop leaves the rest unread.
    let found = par_map(
        &list,
        |(path, sum)| match (!stopped()).then(|| sha256(&root.join(path))) {
            None => None,
            Some(Ok(s)) if s == **sum => None,
            Some(Ok(_)) => Some(0),
            Some(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => Some(1),
            // Open in another program, or a failing drive: there, but not checked.
            Some(Err(_)) => Some(2),
        },
        &mut |n| {
            if n != shown {
                shown = n;
                report(Msg::Progress {
                    done: n,
                    total: list.len(),
                    now: list.get(n).map(|(p, _)| p.to_string()).unwrap_or_default(),
                });
            }
        },
    );
    if stopped() {
        return Err("You stopped the check. The backup was not changed.".into());
    }
    let mut bad: [Vec<&str>; 3] = Default::default();
    for ((path, _), what) in list.iter().zip(found) {
        if let Some(what) = what {
            bad[what].push(path.as_str());
        }
    }
    let (older, history) = verify_history(root, report);
    if stopped() {
        return Err("You stopped the check. The backup was not changed.".into());
    }
    if bad.iter().all(Vec::is_empty) && history.is_empty() {
        let mut said = format!(
            "All {} match. Nothing has changed since they were backed up.",
            files(sums.len())
        );
        if older > 0 {
            said += &format!(" The {} kept from older versions match too.", files(older));
        }
        return Ok(said);
    }
    let mut msg = String::new();
    for (list, what) in bad.iter().zip(["changed", "missing", "could not be read"]) {
        if !list.is_empty() {
            let verb = match list.len() {
                _ if what == "could not be read" => "",
                1 => "is ",
                _ => "are ",
            };
            msg += &format!(
                "{} {verb}{what}, for example {}.\n",
                files(list.len()),
                list.iter().take(3).copied().collect::<Vec<_>>().join(", ")
            );
        }
    }
    if !bad[2].is_empty() {
        msg += "Close any program using them, or check the drive, then verify again.\n";
    }
    if !(bad[0].is_empty() && bad[1].is_empty()) {
        msg += "Back up again to copy them from the phone, if it still has them.\n";
    }
    for line in &history {
        msg += &format!("{line}\n");
    }
    if !history.is_empty() {
        msg += "Older versions cannot be copied again: the phone no longer has them.\n";
    }
    Err(msg.trim_end().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backup::report::REPORT;

    #[test]
    fn keeps_and_checks_sums() {
        let root = std::env::temp_dir().join(format!("phone-backup-sums-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let (a, b) = (root.join("files/DCIM/a.jpg"), root.join("data/sms.txt"));
        fs::create_dir_all(a.parent().unwrap()).unwrap();
        fs::create_dir_all(b.parent().unwrap()).unwrap();
        fs::write(&a, "abc").unwrap();
        fs::write(&b, "one").unwrap();
        fs::write(root.join(REPORT), "r").unwrap();
        let quiet = |_: Msg| {};
        let known = [a.clone(), b.clone()];
        update_sums(&root, &[], &known, &quiet).unwrap();
        let first = fs::read_to_string(root.join(CHECKSUMS)).unwrap();
        // sha256sum format, forward slashes, and the report is left out.
        assert!(first.contains(
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad  files/DCIM/a.jpg\n"
        ));
        assert_eq!(first.lines().count(), 2);
        assert!(
            verify(&root, &quiet)
                .unwrap()
                .starts_with("All 2 files match")
        );

        // A file not copied again keeps its old sum, even if it changed on disk since.
        let a_sum = read_sums(&root)["files/DCIM/a.jpg"].clone();
        fs::write(&a, "abd").unwrap();
        fs::write(&b, "two").unwrap();
        update_sums(&root, std::slice::from_ref(&b), &known, &quiet).unwrap();
        let second = read_sums(&root);
        assert_eq!(second["files/DCIM/a.jpg"], a_sum);
        assert_eq!(second["data/sms.txt"], sha256(&b).unwrap());
        fs::remove_file(&b).unwrap();
        let err = verify(&root, &quiet).unwrap_err();
        assert!(
            err.contains("1 file is changed, for example files/DCIM/a.jpg."),
            "{err}"
        );
        assert!(
            err.contains("1 file is missing, for example data/sms.txt."),
            "{err}"
        );
        // A gone file loses its sum on the next backup.
        update_sums(&root, &[], &[], &quiet).unwrap();
        assert_eq!(read_sums(&root).len(), 1);
        // A stale legacy staging path must not block future saves or be deleted.
        let part = root.join(format!("{CHECKSUMS}.part"));
        fs::create_dir(&part).unwrap();
        let sentinel = part.join("keep");
        fs::write(&sentinel, "untouched").unwrap();
        fs::write(&b, "three").unwrap();
        update_sums(&root, &[], std::slice::from_ref(&b), &quiet).unwrap();
        assert_eq!(read_sums(&root)["data/sms.txt"], sha256(&b).unwrap());
        assert_eq!(read_sums(&root)["files/DCIM/a.jpg"], a_sum);
        assert_eq!(fs::read_to_string(&sentinel).unwrap(), "untouched");
        fs::remove_dir_all(&root).unwrap();
        assert!(
            verify(&root, &quiet)
                .unwrap_err()
                .contains("no checksums yet")
        );
    }

    #[test]
    fn hashes_while_copying_and_keeps_those_sums() {
        let root = std::env::temp_dir().join(format!("pb-hasher-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("files")).unwrap();
        let (a, b) = (root.join("files/a.jpg"), root.join("files/b.jpg"));
        fs::write(&a, "abc").unwrap();
        fs::write(&b, "xyz").unwrap();
        let hasher = Hasher::new();
        hasher.add(a.clone());
        let mut ready = hasher.finish();
        assert_eq!(ready[&a], sha256(&a).unwrap());
        // A sum made while copying is used as it is: this one is not read again.
        ready.insert(a.clone(), "made-earlier".into());
        update_sums_with(&root, &[], &[a.clone(), b.clone()], ready, &|_| {}).unwrap();
        let sums = read_sums(&root);
        fs::remove_dir_all(&root).unwrap();
        assert_eq!(sums["files/a.jpg"], "made-earlier");
        assert_eq!(sums["files/b.jpg"].len(), 64);
    }
}
