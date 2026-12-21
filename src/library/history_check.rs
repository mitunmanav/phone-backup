//! Checking the copies kept in a backup's history against their recorded checksums.

use crate::backup::read_inside;
use crate::disk::{BackupRoot, Inside};
use crate::job::{Msg, par_map, stopped};
use crate::library::history::{HISTORY, RUN, Replaced, record_changed, run_dir, try_runs};
use crate::store::StoredFile;
use crate::words::{count, files};
use std::io;
use std::path::{Path, PathBuf};

/// What re-hashing the copies kept in history found.
#[derive(Debug, Default, PartialEq)]
pub struct HistoryCheck {
    /// Copies checked against a recorded sum.
    pub checked: usize,
    /// Copies that are there but have no recorded sum, so nothing proves they are unchanged.
    pub no_sum: usize,
    /// Problems in words, one line per version that has any.
    pub lines: Vec<String>,
    /// Copies kept only in the cloud (see `Held`), not checked here.
    pub in_cloud: usize,
}

/// What re-hashing one copy kept in history found.
enum Seen {
    /// Reached through a link or junction, so not read, or there but could not be read.
    Unread,
    Missing,
    /// It has a recorded sum, and matches it.
    Matches,
    /// It has a recorded sum and no longer matches it, or, unlocked, its seal does not open.
    Changed,
    /// There, but with no recorded sum.
    NoSum,
    /// Not looked at: Stop was pressed.
    NotLooked,
}

/// Re-hashes the copy `r` kept in the history folder `dir` of the backup that `inside` opens.
/// The copy is opened as the latest copies are, so the file read is the one checked for links.
fn look_at(inside: &Inside, dir: &Path, r: &Replaced, unlocked: bool) -> Seen {
    let at = dir.at(&r.path);
    match &r.sum {
        Some(want) => match read_inside(inside, &at) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Seen::Missing,
            Err(_) => Seen::Unread,
            Ok(s) => {
                let opens = || !unlocked || StoredFile::at(&at).opens_inside(inside).is_ok();
                if s != *want || !opens() {
                    Seen::Changed
                } else {
                    Seen::Matches
                }
            }
        },
        None => match inside.open(&at) {
            Ok(file) if file.metadata().is_ok_and(|m| m.is_file()) => Seen::NoSum,
            Ok(_) => Seen::Missing,
            Err(e) if e.kind() == io::ErrorKind::NotFound => Seen::Missing,
            Err(_) => Seen::Unread,
        },
    }
}

/// Re-hashes every replaced copy kept in history. A copy with no recorded sum (from a run that
/// crashed before saving its record) is only checked to be there, and counted as not checked:
/// a fresh hash cannot prove its old content. A copy reached through a link or junction is not
/// read: it could be anywhere on this computer.
pub fn verify_history(root: &Path, report: &dyn Fn(Msg)) -> HistoryCheck {
    let mut found = HistoryCheck::default();
    let runs = match try_runs(root) {
        Ok(runs) => runs,
        Err(e) => {
            found.lines.push(e);
            return found;
        }
    };
    // Unlocked, a sealed copy is also opened, which shows one sealed for another place.
    let unlocked = crate::password::key(root).is_some();
    // Every copy of every version is checked side by side; the words come after, a version
    // at a time.
    let dirs: Vec<Option<PathBuf>> = runs.iter().map(|r| run_dir(root, &r.name)).collect();
    let copies: Vec<(usize, &Replaced)> = runs
        .iter()
        .enumerate()
        .filter(|(i, _)| dirs.get(*i).is_some_and(Option::is_some))
        .flat_map(|(i, run)| run.replaced.iter().map(move |r| (i, r)))
        .collect();
    let mut shown = usize::MAX;
    let inside = Inside::new(root);
    let seen = par_map(
        &copies,
        |&(i, r)| match dirs.get(i).and_then(Option::as_ref) {
            Some(dir) if !stopped() => look_at(&inside, dir, r, unlocked),
            _ => Seen::NotLooked,
        },
        &mut |n| {
            if n != shown {
                shown = n;
                report(Msg::Progress {
                    done: n,
                    total: copies.len(),
                    now: copies
                        .get(n)
                        .and_then(|&(i, r)| Some((runs.get(i)?, r)))
                        .map(|(run, r)| format!("{HISTORY}/{}/{}", run.name, r.path))
                        .unwrap_or_default(),
                });
            }
        },
    );
    if stopped() {
        return found;
    }
    let held = crate::library::Held::read(root);
    let mut seen = seen.into_iter();
    for (run, dir) in runs.iter().zip(&dirs) {
        if record_changed(root, &run.name) {
            found.lines.push(format!(
                "Version {}: its record ({HISTORY}/{}/{RUN}) was changed since Phone Backup last saved it, so the checksums it lists cannot be trusted.",
                run.title(),
                run.name
            ));
        }
        if run.damaged {
            found.lines.push(format!(
                "Version {}: its record ({HISTORY}/{}/{RUN}) is damaged, so its list of older copies was made again from the files in its folder, without their checksums.",
                run.title(),
                run.name
            ));
        }
        if dir.is_none() {
            continue;
        }
        let (mut changed, mut missing, mut unread) = (Vec::new(), Vec::new(), Vec::new());
        for (r, seen) in run.replaced.iter().zip(seen.by_ref()) {
            let path = r.path.as_str();
            match seen {
                Seen::Unread => unread.push(path),
                Seen::Missing
                    if held
                        .files
                        .contains_key(format!("{HISTORY}/{}/{path}", run.name).as_str()) =>
                {
                    found.in_cloud += 1
                }
                Seen::Missing => missing.push(path),
                Seen::Matches => found.checked += 1,
                Seen::Changed => {
                    found.checked += 1;
                    changed.push(path);
                }
                Seen::NoSum => found.no_sum += 1,
                Seen::NotLooked => {}
            }
        }
        for (list, what) in [
            (&changed, "changed"),
            (&missing, "missing"),
            (&unread, "could not be read"),
        ] {
            if !list.is_empty() {
                found.lines.push(format!(
                    "Version {}: {} {what}, for example {}.",
                    run.title(),
                    files(list.len()),
                    list.iter().take(3).copied().collect::<Vec<_>>().join(", ")
                ));
            }
        }
        if run.bad_paths > 0 {
            found.lines.push(format!(
                "Version {}: its record lists {} that would lead outside the backup, so {} left out.",
                run.title(),
                match run.bad_paths {
                    1 => "1 file".to_string(),
                    n => format!("{} files", count(n)),
                },
                if run.bad_paths == 1 { "it was" } else { "they were" }
            ));
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disk::{BackupRel, link_folder};
    use std::fs;

    /// The copy at `path` in the history folder `run`, with the sum of what it holds now.
    fn copy(run: &Path, path: &str) -> Replaced {
        let path = BackupRel::new(path).unwrap();
        let at = run.at(&path);
        Replaced {
            size: fs::metadata(&at).unwrap().len(),
            sum: Some(crate::backup::sha256(&at).unwrap()),
            path,
        }
    }

    #[test]
    fn a_history_folder_swapped_for_a_link_mid_verify_is_refused() {
        let (dir, outside) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (root, run) = (dir.path(), dir.path().join(HISTORY).join("r2"));
        let files = run.join("files");
        fs::create_dir_all(&files).unwrap();
        fs::write(files.join("a.txt"), "one").unwrap();
        fs::write(files.join("b.txt"), "bee").unwrap();
        fs::write(outside.path().join("b.txt"), "bee").unwrap();
        let inside = Inside::new(root);
        let (a, b) = (copy(&run, "files/a.txt"), copy(&run, "files/b.txt"));
        assert!(matches!(look_at(&inside, &run, &a, false), Seen::Matches));

        // The folder was found clear with the first copy; it is swapped before the next.
        fs::remove_dir_all(&files).unwrap();
        link_folder(outside.path(), &files);

        assert!(matches!(look_at(&inside, &run, &b, false), Seen::Unread));
        let no_sum = Replaced { sum: None, ..b };
        assert!(matches!(
            look_at(&inside, &run, &no_sum, false),
            Seen::Unread
        ));
    }
}
