//! Pruning a backup's history: deleting its oldest versions by count or by age.

use crate::disk::{
    BackupRel, BackupRoot, STAGING_PREFIX, is_staging, rename_patiently, staging_path, walk,
};
use crate::library::history::{HISTORY, Run, in_order, recorded_run, run_dir, try_runs};
use crate::password::{SIGNED_LISTS, forget_signatures_of};
use std::fs;
use std::path::{Path, PathBuf};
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
/// `months` months, stay. Nothing in the latest folder is touched. Returns how many went. Only
/// runs that changed something count, and the newest of them always stays: older versions of
/// the app kept a run for every backup, also one that changed nothing.
/// Age never removes a run after one that is not old, and nothing goes by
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
    let history = root.at(&BackupRel::fixed(HISTORY));
    let staged_as = |run: &str| staging_path(&history, &format!("{PRUNING}{run}"));
    // The runs' folders renamed out of the list, not deleted yet: each with its run's name, or
    // None for one an earlier prune renamed but could not finish deleting. No run lists those.
    let mut staged: Vec<(PathBuf, Option<&str>)> = Vec::new();
    for left in fs::read_dir(&history).into_iter().flatten().flatten() {
        let name = left.file_name().to_string_lossy().into_owned();
        if name.starts_with(&format!("{STAGING_PREFIX}{PRUNING}")) && is_staging(&name) {
            staged.push((left.path(), None));
        }
    }
    let mut failed = None;
    let mut gone = 0;
    for run in &runs[..to_prune(&runs, keep, months, now)] {
        let Some(dir) = run_dir(root, &run.name) else {
            continue;
        };
        // Renamed out of the list first, all or nothing, so a delete that fails part way never
        // leaves a run listed with some of its copies gone.
        let to = staged_as(&run.name);
        if to.exists()
            && let Err(e) = remove_run_folder(&to)
        {
            failed = Some(format!("Could not delete {}: {e}", to.display()));
            break;
        }
        staged.retain(|(at, _)| *at != to);
        if let Err(e) = rename_patiently(&dir, &to) {
            failed = Some(format!("Could not delete {}: {e}", dir.display()));
            break;
        }
        staged.push((to, Some(&run.name)));
        gone += 1;
    }
    // The signatures of all of them go in one save, while their folders still say which they are:
    // a prune cut off before it is done again by the next. Never that of a run which is there.
    let updated = match staged.is_empty() {
        true => Ok(()),
        false => forget_signatures_of(root, |list| {
            recorded_run(list).is_some_and(|run| {
                staged.iter().any(|(at, _)| *at == staged_as(run))
                    && run_dir(root, run)
                        .is_some_and(|dir| dir.try_exists().is_ok_and(|there| !there))
            })
        }),
    };
    for (at, run) in &staged {
        let removed = remove_run_folder(at);
        if let (Err(e), Some(run)) = (removed, run) {
            failed.get_or_insert(format!(
                "Could not finish deleting the older version {run}: {e}. It is no longer listed; the next tidy-up tries again."
            ));
        }
    }
    match (updated, failed) {
        (Ok(()), None) => {}
        (Ok(()), Some(e)) => return Err(e),
        (Err(sig), Some(e)) => {
            return Err(format!("{e} {SIGNED_LISTS} could not be updated: {sig}."));
        }
        (Err(e), None) => {
            let names: Vec<&str> = staged.iter().filter_map(|(_, run)| *run).collect();
            return Err(match names.as_slice() {
                [] => format!("{SIGNED_LISTS} could not be updated: {e}."),
                [one] => format!(
                    "The older version {one} was removed, but {SIGNED_LISTS} could not be updated: {e}. The extra signature line does no harm."
                ),
                all => format!(
                    "The older versions {} were removed, but {SIGNED_LISTS} could not be updated: {e}. The extra signature lines do no harm.",
                    all.join(", ")
                ),
            });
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
    let changed = || (0..runs.len()).filter(|&i| !runs[i].nothing());
    let too_many = keep.map_or(0, |k| {
        let over = changed().count().saturating_sub(k.max(1));
        // Up to the last run too many.
        changed().take(over).last().map_or(0, |i| i + 1)
    });
    // Age stops before the newest run that changed something, or the newest when none did.
    let newest_kept = changed()
        .next_back()
        .or(runs.len().checked_sub(1))
        .unwrap_or(0);
    let newest = runs.iter().map(|r| r.when).max().unwrap_or(0);
    let by_age = months.filter(|_| now >= newest);
    // Runs go by age oldest first, only up to the first one that is not old: a middle run that
    // only looks old (the clock was wrong when it ran) stays, or an older version would show a
    // later copy.
    let old = by_age.map_or(0, |m| {
        runs[..newest_kept]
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
