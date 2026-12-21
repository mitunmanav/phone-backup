//! Pruning a backup's history: deleting its oldest versions by count or by age.

use crate::disk::{
    BackupRel, BackupRoot, STAGING_PREFIX, is_staging, rename_patiently, staging_path, walk,
};
use crate::library::history::{HISTORY, Run, in_order, record_name, run_dir, try_runs};
use crate::password::{SIGNED_LISTS, forget_signature};
use std::fs;
use std::path::Path;
use std::time::UNIX_EPOCH;

/// Deletes a run's folder. Windows refuses to delete read-only files, so on failure their
/// read-only mark is cleared and it tries once more.
fn remove_run_folder(dir: &Path) -> std::io::Result<()> {
    let first = fs::remove_dir_all(dir);
    if first.is_err() && cfg!(windows) {
        for f in walk(dir, |_| false).files {
            if let Ok(meta) = fs::metadata(&f.path) {
                let mut perms = meta.permissions();
                // Windows only: this clears the read-only mark, it opens nothing to others.
                #[allow(clippy::permissions_set_readonly_false)]
                perms.set_readonly(false);
                let _ = fs::set_permissions(&f.path, perms);
            }
        }
        return fs::remove_dir_all(dir);
    }
    first
}

/// Deletes the oldest runs' folders so that at most `keep` runs, or only runs newer than
/// `months` months, stay. Nothing in the latest folder is touched. Returns how many went.
/// Age never removes the newest run, nor a run after one that is not old, and nothing goes by
/// age while the clock reads earlier than the newest run's start: the clock is then wrong, and
/// ages read from it would be too. Fewer go when a damaged record would change places.
pub fn prune(root: &Path, keep: Option<usize>, months: Option<u32>) -> Result<usize, String> {
    let now = std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    prune_at(root, keep, months, now)
}

pub(super) fn prune_at(
    root: &Path,
    keep: Option<usize>,
    months: Option<u32>,
    now: i64,
) -> Result<usize, String> {
    let runs = try_runs(root)?;
    let going = &runs[..to_prune(&runs, keep, months, now)];
    delete_runs(root, going)
}

/// The names of the runs, of `runs` oldest first, that the cleanup rule (at most `keep` runs, or
/// only runs newer than `months` months, at the time `now`) removes. [`prune`] deletes these on
/// this computer; a cloud copy trashes the same ones.
pub fn runs_to_prune(
    runs: &[Run],
    keep: Option<usize>,
    months: Option<u32>,
    now: i64,
) -> Vec<String> {
    runs[..to_prune(runs, keep, months, now)]
        .iter()
        .map(|r| r.name.clone())
        .collect()
}

/// Deletes the folders of `going`, runs of the backup `root`, and their signatures.
fn delete_runs(root: &Path, going: &[Run]) -> Result<usize, String> {
    let history = root.at(&BackupRel::fixed(HISTORY));
    // Folders an earlier prune renamed but could not finish deleting: no run lists them.
    for left in fs::read_dir(&history).into_iter().flatten().flatten() {
        let name = left.file_name().to_string_lossy().into_owned();
        if name.starts_with(&format!("{STAGING_PREFIX}{PRUNING}")) && is_staging(&name) {
            let _ = remove_run_folder(&left.path());
        }
    }
    let mut gone = 0;
    for run in going {
        let Some(dir) = run_dir(root, &run.name) else {
            continue;
        };
        // Renamed out of the list first, all or nothing, so a delete that fails part way never
        // leaves a run listed with some of its copies gone.
        let staged = staging_path(&history, &format!("{PRUNING}{}", run.name));
        if staged.exists() {
            remove_run_folder(&staged)
                .map_err(|e| format!("Could not delete {}: {e}", staged.display()))?;
        }
        rename_patiently(&dir, &staged)
            .map_err(|e| format!("Could not delete {}: {e}", dir.display()))?;
        gone += 1;
        let updated = forget_signature(root, &record_name(&run.name));
        let removed = remove_run_folder(&staged).err().map(|e| {
            format!(
                "Could not finish deleting the older version {}: {e}. It is no longer listed; the next tidy-up tries again.",
                run.name
            )
        });
        match (updated, removed) {
            (Ok(()), None) => {}
            (Err(e), None) => {
                return Err(format!(
                    "The older version {} was removed, but {SIGNED_LISTS} could not be updated: {e}. The extra signature line does no harm.",
                    run.name
                ));
            }
            (Ok(()), Some(e)) => return Err(e),
            (Err(sig), Some(e)) => {
                return Err(format!("{e} {SIGNED_LISTS} could not be updated: {sig}."));
            }
        }
    }
    if fs::read_dir(&history).is_ok_and(|mut d| d.next().is_none()) {
        let _ = fs::remove_dir(&history);
    }
    Ok(gone)
}

/// What the staging name of a run folder being deleted starts with, after [`PREFIX`].
const PRUNING: &str = "pruning-";

/// How many of `runs`, oldest first, [`prune`] removes.
pub(super) fn to_prune(runs: &[Run], keep: Option<usize>, months: Option<u32>, now: i64) -> usize {
    let too_many = keep.map_or(0, |k| runs.len().saturating_sub(k));
    let newest = runs.iter().map(|r| r.when).max().unwrap_or(0);
    let by_age = months.filter(|_| now >= newest);
    // Runs go by age oldest first, only up to the first one that is not old: a middle run that
    // only looks old (the clock was wrong when it ran) stays, or an older version would show a
    // later copy.
    let old = by_age.map_or(0, |m| {
        runs[..runs.len().saturating_sub(1)]
            .iter()
            .take_while(|run| now.saturating_sub(run.when) > i64::from(m) * 30 * 86_400)
            .count()
    });
    let most = too_many.max(old);
    if !runs.iter().any(|r| r.damaged) {
        return most;
    }
    // A run with a damaged record is placed by the clock alone. Where that clock was once wrong,
    // taking an earlier run away can move it past a run it stood before, and its version would
    // then show other files. Fewer runs go in that case: one kept too long does no harm.
    let order_stays = |gone: &usize| {
        let mut left: Vec<Run> = runs[*gone..]
            .iter()
            .map(|r| Run {
                name: r.name.clone(),
                when: r.when,
                seq: r.seq,
                damaged: r.damaged,
                ..Run::default()
            })
            .collect();
        in_order(&mut left);
        left.iter()
            .map(|r| &r.name)
            .eq(runs[*gone..].iter().map(|r| &r.name))
    };
    (0..=most).rev().find(order_stays).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(name: &str, when: i64) -> Run {
        Run {
            name: name.into(),
            when,
            seq: when as u64,
            finished: true,
            ..Run::default()
        }
    }

    #[test]
    fn the_runs_to_prune_are_the_oldest_beyond_the_count_kept() {
        let runs = [run("a", 10), run("b", 20), run("c", 30)];

        assert_eq!(runs_to_prune(&runs, Some(1), None, 40), ["a", "b"]);
        assert_eq!(
            runs_to_prune(&runs, Some(3), None, 40),
            Vec::<String>::new()
        );
        assert_eq!(runs_to_prune(&[], Some(1), None, 40), Vec::<String>::new());
    }
}
