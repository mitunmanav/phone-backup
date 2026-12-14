//! Checking the copies kept in a backup's history against their recorded checksums.

use crate::backup::sha256;
use crate::disk::{BackupRoot, no_link_below};
use crate::job::{Msg, stopped};
use crate::library::history::{HISTORY, RUN, record_changed, run_dir, try_runs};
use crate::store::StoredFile;
use crate::words::{count, files};
use std::path::Path;

/// What re-hashing the copies kept in history found.
#[derive(Debug, Default, PartialEq)]
pub struct HistoryCheck {
    /// Copies checked against a recorded sum.
    pub checked: usize,
    /// Copies that are there but have no recorded sum, so nothing proves they are unchanged.
    pub no_sum: usize,
    /// Problems in words, one line per version that has any.
    pub lines: Vec<String>,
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
    let total: usize = runs.iter().map(|r| r.replaced.len()).sum();
    let mut done = 0;
    // Unlocked, a sealed copy is also opened, which shows one sealed for another place.
    let unlocked = crate::password::key(root).is_some();
    for run in &runs {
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
        let Some(dir) = run_dir(root, &run.name) else {
            continue;
        };
        let (mut changed, mut missing, mut unread) = (Vec::new(), Vec::new(), Vec::new());
        for r in &run.replaced {
            if stopped() {
                return found;
            }
            report(Msg::Progress {
                done,
                total,
                now: format!("{HISTORY}/{}/{}", run.name, r.path),
            });
            done += 1;
            let at = dir.at(&r.path);
            if !no_link_below(root, &at) {
                unread.push(r.path.as_str());
                continue;
            }
            match &r.sum {
                Some(want) => match sha256(&at) {
                    Err(_) => missing.push(r.path.as_str()),
                    Ok(s) => {
                        found.checked += 1;
                        let opens = || !unlocked || StoredFile::at(&at).opens().is_ok();
                        if s != *want || !opens() {
                            changed.push(r.path.as_str());
                        }
                    }
                },
                None if !at.is_file() => missing.push(r.path.as_str()),
                None => found.no_sum += 1,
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
