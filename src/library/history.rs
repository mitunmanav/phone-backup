//! Older versions of a backup. The phone's folder always holds the latest copy of everything,
//! as plain files. Each run that changed something also gets a folder in `history/` that holds
//! the copies it replaced and a `run.json` listing what it added, replaced and found gone from
//! the phone. Any earlier state is the latest folder with later runs' replaced copies swapped back in.

use super::record::{Record, RecordOut, Want, parse_record, read_log_line};
use crate::backup::{backup_rel, load_sums, rel, sha256};
use crate::disk::{
    BackupRel, BackupRoot, Staged, append_synced, copy_whole, delete, fold_case, link,
    no_link_below, rename_patiently, walk, write_whole,
};
use crate::password::{
    ListCheck, Scope, check_list, crypt, key_of, lock_of, save_all_signed, save_signed,
};
use crate::store::{locked_beside, plain_path, protects, stored};
use crate::words::count;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, UNIX_EPOCH};

/// The folder inside a backup that holds older versions.
pub const HISTORY: &str = "history";

pub(super) const RUN: &str = "run.json";

/// The place in a backup of the record of the run `name`, as its signature names it.
pub(crate) fn record_name(name: &str) -> String {
    format!("{HISTORY}/{name}/{RUN}")
}

/// The run whose record is at `list`, as [`record_name`] gives it.
pub(super) fn recorded_run(list: &str) -> Option<&str> {
    let run = list.strip_prefix(HISTORY)?.strip_prefix('/')?;
    run.strip_suffix(RUN)?.strip_suffix('/')
}

/// The run's journal while it goes on: its place and start, then one line per copy kept and per
/// file added, each on the drive before the backup goes on, so a kill or a power cut loses none.
/// `run.json` is written once, when the run ends, and the log is removed once it holds it all.
const LOG: &str = "run.log";

/// The `run.json` that could not be read, kept as it was before its run's record is written
/// again, so what it held is never lost to a guess.
const DAMAGED_RUN: &str = "run.json.damaged";

/// A file a run replaced: its path inside the backup, and the size and SHA-256 of the copy
/// that was replaced, which now lives in the run's history folder.
#[derive(Clone, Debug, PartialEq)]
pub struct Replaced {
    pub path: BackupRel,
    pub size: u64,
    pub sum: Option<String>,
}

/// One backup run, as `history/<name>/run.json` records it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Run {
    /// The run's folder name, such as "2026-11-10_143205", its local start time.
    pub name: String,
    /// Start time in Unix seconds, to show and to prune by.
    pub when: i64,
    /// The run's place in the backup's order: 1 for the first run that recorded one, and up.
    /// Runs keep this order even when the computer's clock was set back. 0 for runs saved by
    /// older versions of the app, which are placed by `when`.
    pub seq: u64,
    /// How the phone was read: "USB or Wi-Fi" or "MTP".
    pub how: String,
    /// Files new in the backup, with their size.
    pub added: Vec<(BackupRel, u64)>,
    pub replaced: Vec<Replaced>,
    /// Files the phone no longer had. They stay in the backup.
    pub gone: Vec<BackupRel>,
    /// False when the run was stopped or failed part way.
    pub finished: bool,
    /// True when, after this run, every copy of a phone file in the backup carries the phone's
    /// own time, so a File transfer backup can compare times exactly. Copies saved in File
    /// transfer mode by older versions carry the day they were downloaded instead.
    pub phone_times: bool,
    /// Entries of `run.json` left out because their path is missing or leads outside the
    /// backup. The app never writes such an entry; one there was changed by hand or damaged.
    pub bad_paths: usize,
    /// Its `run.json` is there but could not be read: what is shown is rebuilt from the run's
    /// folder, and the original is kept as `run.json.damaged` before it is ever written again.
    pub damaged: bool,
}

impl Run {
    /// "2026-11-10 14:32" from the folder name, or the name itself.
    pub fn title(&self) -> String {
        let n = &self.name;
        match (n.get(..10), n.get(11..13), n.get(13..15)) {
            (Some(day), Some(h), Some(m)) if n.as_bytes().get(10) == Some(&b'_') => {
                format!("{day} {h}:{m}")
            }
            _ => n.clone(),
        }
    }

    /// What the run did, in a few words: "12 new, 3 replaced, 1 gone from the phone".
    pub fn said(&self) -> String {
        let mut parts = Vec::new();
        if !self.added.is_empty() {
            parts.push(format!("{} new", count(self.added.len())));
        }
        if !self.replaced.is_empty() {
            parts.push(format!("{} replaced", count(self.replaced.len())));
        }
        if !self.gone.is_empty() {
            parts.push(format!("{} gone from the phone", count(self.gone.len())));
        }
        let mut said = if parts.is_empty() {
            "Nothing changed".to_string()
        } else {
            parts.join(", ")
        };
        if !self.finished {
            said += " (stopped part way)";
        }
        said
    }

    /// True for a run that changed no file and found none gone: it is no version of its own, as
    /// the backup after it is the backup before it. A record that is damaged, or lists paths this
    /// app never writes, may leave out what it changed.
    pub(super) fn nothing(&self) -> bool {
        self.added.is_empty()
            && self.replaced.is_empty()
            && self.gone.is_empty()
            && self.bad_paths == 0
            && !self.damaged
    }

    fn to_json(&self) -> String {
        let out = RecordOut {
            started: self.when,
            seq: self.seq,
            how: &self.how,
            finished: self.finished,
            phone_times: self.phone_times,
            added: &self.added,
            replaced: &self.replaced,
            gone: &self.gone,
        };
        serde_json::to_string_pretty(&out).unwrap_or_default()
    }

    /// Reads a run's whole record from its text.
    #[cfg(any(test, feature = "fuzzing"))]
    fn from_json(name: &str, text: &str) -> Option<Run> {
        Some(Run::from_record(name, parse_record(text, Want::All)?))
    }

    /// The run a record read as `r` holds. An entry whose path is missing or would lead outside
    /// the backup is left out and counted in `bad_paths`, so nothing reads or hashes a file
    /// elsewhere.
    fn from_record(name: &str, r: Record) -> Run {
        let mut bad = 0;
        let mut safe = |p: Option<String>| match p.and_then(BackupRel::from_string) {
            Some(p) => Some(p),
            None => {
                bad += 1;
                None
            }
        };
        let added = r
            .added
            .into_iter()
            .filter_map(|e| Some((safe(e.path)?, e.size.unwrap_or(0))))
            .collect();
        let replaced = r
            .replaced
            .into_iter()
            .filter_map(|e| {
                Some(Replaced {
                    path: safe(e.path)?,
                    size: e.size.unwrap_or(0),
                    sum: e.sum,
                })
            })
            .collect();
        let gone = r.gone.into_iter().filter_map(|e| safe(e.str())).collect();
        Run {
            name: name.to_string(),
            when: r.started.unwrap_or(0),
            seq: r.seq.unwrap_or(0),
            how: r.how.unwrap_or_default(),
            finished: r.finished.unwrap_or(false),
            phone_times: r.phone_times.unwrap_or(false),
            added,
            replaced,
            gone,
            bad_paths: bad,
            damaged: false,
        }
    }
}

/// For the fuzz targets in fuzz/: reads any text as a run's record. What is read must come back
/// the same once it is saved.
#[cfg(feature = "fuzzing")]
pub fn fuzz_run(text: &str) {
    if let Some(mut run) = Run::from_json("2026-11-10_143205", text) {
        let saved = run.to_json();
        run.bad_paths = 0;
        assert_eq!(Run::from_json(&run.name, &saved).as_ref(), Some(&run));
    }
}

/// Every run kept in a backup's history, oldest first. A run folder whose `run.json` is
/// missing (the app was closed mid-run) counts every file in it as replaced.
pub fn runs(root: &Path) -> Vec<Run> {
    runs_read(root, read_run)
}

/// True when `root` still keeps the run `name`: [`runs`] would list it. Only its folder is
/// looked at, so nothing is read or walked.
pub fn keeps_run(root: &Path, name: &str) -> bool {
    // As `runs_read`: a real folder, never a link to one.
    run_dir(root, name).is_some_and(|dir| fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir()))
}

/// [`runs`] from their records alone (`run.json` and `run.log`): a copy in a run's folder that
/// neither lists is left out, so no run's folder is walked. For what the records hold, such as
/// a run's place, start, or files gone from the phone, and for counting runs.
pub(crate) fn run_records(root: &Path) -> Vec<Run> {
    runs_read(root, read_record)
}

/// Every run kept in `root`'s history, each read by `read`, oldest first.
fn runs_read(root: &Path, read: fn(String, &Path) -> Run) -> Vec<Run> {
    let mut runs: Vec<Run> = fs::read_dir(root.at(&BackupRel::fixed(HISTORY)))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()))
        // The app names a run's folder after its start time; no other name is a run.
        .filter(|(name, _)| BackupRel::new(name).is_some())
        .map(|(name, dir)| read(name, &dir))
        .collect();
    in_order(&mut runs);
    runs
}

/// How many runs a backup lists as its versions: those that finished, and those stopped part
/// way that still kept copies of files they replaced. Only a run stopped part way whose records
/// list no copy has its folder looked into.
pub fn versions(root: &Path) -> usize {
    run_records(root)
        .iter()
        .filter(|r| {
            r.finished
                || !r.replaced.is_empty()
                || run_dir(root, &r.name).is_some_and(|dir| !kept_in(&dir).is_empty())
        })
        .count()
}

/// As [`runs`], but Err when the backup's history folder is there and cannot be read: then
/// every older version would look gone, and a restore or a tidy-up must not act on that.
pub(crate) fn try_runs(root: &Path) -> Result<Vec<Run>, String> {
    read_runs(root).map_err(|e| {
        format!(
            "The older versions of this backup could not be read ({e}). Check the drive, then try again."
        )
    })
}

/// [`try_runs`], with the error as the drive gave it.
fn read_runs(root: &Path) -> std::io::Result<Vec<Run>> {
    read_runs_by(root, read_run)
}

/// [`read_runs`], each run read by `read`.
fn read_runs_by(root: &Path, read: fn(String, &Path) -> Run) -> std::io::Result<Vec<Run>> {
    let entries = match fs::read_dir(root.at(&BackupRel::fixed(HISTORY))) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        found => found?,
    };
    let mut runs = Vec::new();
    for e in entries {
        let e = e?;
        let name = e.file_name().to_string_lossy().into_owned();
        if e.file_type()?.is_dir() && BackupRel::new(&name).is_some() {
            runs.push(read(name, &e.path()));
        }
    }
    in_order(&mut runs);
    Ok(runs)
}

/// The folder of the run named `name` in `root`'s history; None for a name no run's folder
/// has (see [`runs`]).
pub(crate) fn run_dir(root: &Path, name: &str) -> Option<PathBuf> {
    Some(
        root.at(&BackupRel::fixed(HISTORY))
            .at(&BackupRel::new(name)?),
    )
}

/// One run from its folder: `run.json`, with what its `run.log` adds, and every copy in the
/// folder that neither lists counted as replaced, its checksum unknown. A run stopped by a
/// crash or a power cut so still links each copy it kept to its version.
fn read_run(name: String, dir: &Path) -> Run {
    let mut run = read_record(name, dir);
    let listed: HashSet<String> = run
        .replaced
        .iter()
        .map(|r| plain_rel(&r.path).to_string())
        .collect();
    for (path, size) in kept_in(dir) {
        if !listed.contains(plain_rel(&path)) {
            run.replaced.push(Replaced {
                path,
                size,
                sum: None,
            });
        }
    }
    run
}

/// One run from its records alone: `run.json`, with what its `run.log` adds.
fn read_record(name: String, dir: &Path) -> Run {
    read_record_of(name, dir, Want::All)
}

/// One run's place, from its records alone, as [`read_record`] finds it; nothing else of the
/// run is kept.
fn read_seq(name: String, dir: &Path) -> Run {
    read_record_of(name, dir, Want::Seq)
}

/// The files one run found gone from the phone, from its record, as [`read_record`] finds
/// them; nothing else of the run is kept.
fn read_gone(name: String, dir: &Path) -> Run {
    read_record_of(name, dir, Want::Gone)
}

/// [`read_record`], keeping only what `want` names.
fn read_record_of(name: String, dir: &Path, want: Want) -> Run {
    let rebuilt = |damaged| Run {
        when: fs::metadata(dir)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs() as i64),
        name: name.clone(),
        damaged,
        ..Run::default()
    };
    // Only a run that never saved its record is rebuilt quietly; one whose record is there but
    // does not read is marked, so it is never written over unseen.
    let mut run = match fs::read_to_string(dir.at(&BackupRel::fixed(RUN))) {
        Ok(text) => parse_record(&text, want)
            .map(|r| Run::from_record(&name, r))
            .unwrap_or_else(|| rebuilt(true)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => rebuilt(false),
        Err(_) => rebuilt(true),
    };
    match want {
        Want::All => add_logged(&mut run, dir),
        Want::Seq => seq_logged(&mut run, dir),
        // A run's log lists no file gone from the phone.
        Want::Gone => {}
    }
    run
}

/// Adds the lines of the run's `run.log` that `run` does not list. A copy the log names but
/// that is not in the folder was never made: the run ended before it.
fn add_logged(run: &mut Run, dir: &Path) {
    let Ok(text) = fs::read_to_string(dir.at(&BackupRel::fixed(LOG))) else {
        return;
    };
    let mut added: HashSet<BackupRel> = run.added.iter().map(|(p, _)| p.clone()).collect();
    let mut replaced: HashSet<BackupRel> = run.replaced.iter().map(|r| r.path.clone()).collect();
    // A line cut short by a power cut does not read, and is left out.
    for l in text.lines().filter_map(read_log_line) {
        // A run with no record of its own takes its place and start from its log.
        if run.seq == 0
            && let Some(seq) = l.seq.u64()
        {
            run.seq = seq;
            run.when = l.when.i64().unwrap_or(run.when);
            // Logs of versions before 2.1.1 do not say it.
            if let Some(how) = l.how.str() {
                run.how = how;
            }
            continue;
        }
        if let Some(path) = l.added.path.as_deref().and_then(BackupRel::new) {
            if added.insert(path.clone()) {
                run.added.push((path, l.added.size.unwrap_or(0)));
            }
        } else if let Some(path) = l.replaced.path.as_deref().and_then(BackupRel::new)
            && fs::symlink_metadata(dir.at(&path)).is_ok()
            && replaced.insert(path.clone())
        {
            run.replaced.push(Replaced {
                path,
                size: l.replaced.size.unwrap_or(0),
                sum: l.replaced.sum,
            });
        }
    }
}

/// [`add_logged`] for the run's place alone: the log's lines are read only until it is found.
/// The place leads the log, so this is most often its first line.
fn seq_logged(run: &mut Run, dir: &Path) {
    use std::io::BufRead as _;
    if run.seq != 0 {
        return;
    }
    let Ok(log) = fs::File::open(dir.at(&BackupRel::fixed(LOG))) else {
        return;
    };
    // A line that is not text is passed over: a run numbered here is numbered at least as high
    // as `add_logged` finds it, so a new run still follows it.
    for line in std::io::BufReader::new(log).split(b'\n') {
        let Ok(line) = line else { return };
        let Some(seq) = std::str::from_utf8(&line)
            .ok()
            .and_then(|l| read_log_line(l.trim_end_matches('\r')))
            .and_then(|l| l.seq.u64())
        else {
            continue;
        };
        run.seq = seq;
        if seq != 0 {
            return;
        }
    }
}

/// Sorts runs oldest first. Runs from versions before runs were numbered (`seq` 0) came before
/// any numbered run, so they go first, in the clock's order. The clock places the rest; runs
/// that recorded their place then take the clock's places for their group in that order, so a
/// clock set back cannot swap two of them. A run whose record is damaged has lost its place
/// and is placed by the clock alone.
pub(super) fn in_order(runs: &mut [Run]) {
    runs.sort_by(|a, b| {
        let numbered = |r: &Run| r.seq > 0 || r.damaged;
        (numbered(a), a.when, &a.name).cmp(&(numbered(b), b.when, &b.name))
    });
    let slots: Vec<usize> = (0..runs.len()).filter(|&i| runs[i].seq > 0).collect();
    let mut placed: Vec<Run> = slots
        .iter()
        .map(|&i| std::mem::take(&mut runs[i]))
        .collect();
    placed.sort_by_key(|r| r.seq);
    for (slot, run) in slots.into_iter().zip(placed) {
        runs[slot] = run;
    }
}

/// Every file under a run's folder but its record, as (path inside it with `/`, size).
fn kept_in(dir: &Path) -> Vec<(BackupRel, u64)> {
    walk(dir, |_| false)
        .files
        .into_iter()
        .filter(|f| ![RUN, LOG, DAMAGED_RUN].contains(&f.rel.as_str()))
        .filter_map(|f| Some((BackupRel::new(&f.rel)?, f.len)))
        .collect()
}

/// A path inside the backup without `.pbenc`: versions are matched by the file's own name, so
/// a copy sealed or opened since still counts as the same file.
fn plain_rel(path: &str) -> &str {
    path.strip_suffix(&format!(".{}", crypt::EXT)[..])
        .unwrap_or(path)
}

/// The backup as it was right after one run: the latest folder, with `swap` files taken from
/// a later run's history instead, and `skip` files left out because they came later. Both
/// are keyed by the file's own name, without `.pbenc`.
#[derive(Default, Debug, PartialEq)]
pub struct AsOf {
    pub swap: HashMap<String, PathBuf>,
    pub skip: HashSet<String>,
    /// The SHA-256 the run recorded for each copy in `swap` that has one, by the copy's path in
    /// history without `.pbenc`.
    pub sums: HashMap<PathBuf, String>,
}

impl AsOf {
    /// The SHA-256 recorded for the history copy at `copy` when the run that replaced it kept
    /// one; None for a copy in the latest folder, or one kept without a sum.
    pub fn sum_of(&self, copy: &Path) -> Option<&str> {
        self.sums.get(&plain_path(copy)).map(String::as_str)
    }

    /// `path` (inside the backup, with `/`) in this version, as [`file_as_of`] finds it.
    pub fn stored(&self, root: &Path, path: &str) -> Option<PathBuf> {
        inside_copy(root, &self.file(root, path)?)
    }

    /// Where the copy of `path` (inside the backup, with `/`, sealed name or not) is for this
    /// version, or None when the version did not have it yet. A copy from a later run's
    /// history is found by either name.
    pub fn file(&self, root: &Path, path: &str) -> Option<PathBuf> {
        let plain = plain_rel(path);
        if self.skip.contains(plain) {
            return None;
        }
        match self.swap.get(plain) {
            Some(old) => Some(stored(old).unwrap_or_else(|| old.clone())),
            None => Some(root.at(&BackupRel::new(path)?)),
        }
    }
}

/// The backup as it was right after run `name`. Err when no run of that name is kept: a later
/// backup removed it, and the latest files must never stand in for it.
pub fn as_of(root: &Path, name: &str) -> Result<AsOf, String> {
    as_of_in(root, &try_runs(root)?, name).ok_or_else(|| no_longer_kept(name))
}

/// [`as_of`] among the kept `runs`, oldest first; None when no run is named `name`.
fn as_of_in(root: &Path, runs: &[Run], name: &str) -> Option<AsOf> {
    let mut v = AsOf::default();
    let at = runs.iter().position(|r| r.name == name)?;
    // The first later run to touch a file decides: it replaced the copy this version had, or
    // added a file this version did not have.
    let mut decided = HashSet::new();
    for later in &runs[at + 1..] {
        let Some(dir) = run_dir(root, &later.name) else {
            continue;
        };
        for r in &later.replaced {
            let plain = plain_rel(&r.path);
            if decided.insert(plain.to_string()) {
                let copy = plain_path(&dir.at(&r.path));
                if let Some(sum) = &r.sum {
                    v.sums.insert(copy.clone(), sum.clone());
                }
                v.swap.insert(plain.to_string(), copy);
            }
        }
        for (path, _) in &later.added {
            let plain = plain_rel(path);
            if decided.insert(plain.to_string()) {
                v.skip.insert(plain.to_string());
            }
        }
    }
    Some(v)
}

/// True when the record of run `name` was changed since this app signed it (see
/// `password::check_list`). A record that is unsigned, or cannot be checked, is taken as it is.
pub(crate) fn record_changed(root: &Path, name: &str) -> bool {
    run_dir(root, name)
        .and_then(|dir| fs::read(dir.at(&BackupRel::fixed(RUN))).ok())
        .is_some_and(|bytes| check_list(root, &record_name(name), &bytes) == ListCheck::Changed)
}

/// Signs the record of every run kept, as it is now, when the backup is unlocked: for a
/// password just set, which finds them unsigned.
pub(crate) fn sign_records(root: &Path) -> std::io::Result<()> {
    for run in read_runs(root)? {
        let Some(dir) = run_dir(root, &run.name) else {
            continue;
        };
        match fs::read(dir.at(&BackupRel::fixed(RUN))) {
            Ok(bytes) => save_signed(root, &record_name(&run.name), &bytes, || Ok(()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// The titles of the runs whose records the backup as it was right after run `name` is put
/// together from ([`as_of`]), the later ones, that were changed since this app signed them.
pub fn changed_records(root: &Path, name: &str) -> Vec<String> {
    let runs = try_runs(root).unwrap_or_default();
    let later = runs.iter().skip_while(|r| r.name != name).skip(1);
    later
        .filter(|r| record_changed(root, &r.name))
        .map(Run::title)
        .collect()
}

/// What a restore or the Read page says when the version picked is not kept any more.
fn no_longer_kept(name: &str) -> String {
    let run = Run {
        name: name.to_string(),
        ..Run::default()
    };
    format!(
        "The version from {} is no longer kept. Pick another version.",
        run.title()
    )
}

/// `path` (inside the backup, with `/`) as of run `version`, or the latest for None: the copy
/// itself or its sealed copy. None when that version did not have it, or its copy is reached
/// through a link or junction. Err when that version is no longer kept.
pub fn file_as_of(
    root: &Path,
    version: Option<&str>,
    path: &str,
) -> Result<Option<PathBuf>, String> {
    let v = version.map(|name| as_of(root, name)).transpose()?;
    Ok(file_in(root, v.as_ref(), path))
}

/// [`file_as_of`] for a version already found with [`as_of`] (None: the latest), so a job that
/// reads many files reads the history once.
pub fn file_in(root: &Path, version: Option<&AsOf>, path: &str) -> Option<PathBuf> {
    match version {
        None => inside_copy(root, &root.at(&BackupRel::new(path)?)),
        Some(v) => v.stored(root, path),
    }
}

/// The copy at `at` or its sealed copy, unless a link or junction is on its way: then it could
/// be any file on this computer.
fn inside_copy(root: &Path, at: &Path) -> Option<PathBuf> {
    stored(at).filter(|p| no_link_below(root, p))
}

/// Rewrites every run's file names with `name` (a sealed file's name changes when its
/// backup's password is turned on or off). A replaced copy in `fresh` (just rewritten) gets
/// the SHA-256 given there; one renamed earlier and not in `fresh` is hashed again. Err when
/// a run's `run.json` could not be saved.
pub fn rename_in_runs(
    root: &Path,
    name: &dyn Fn(&Path, &str) -> String,
    fresh: &HashMap<PathBuf, String>,
) -> Result<(), String> {
    // A history that cannot be read would keep its old names unseen, and lose its copies.
    let mut changed: Vec<(PathBuf, Run)> = Vec::new();
    for mut run in try_runs(root)? {
        let Some(dir) = run_dir(root, &run.name) else {
            continue;
        };
        let before = run.clone();
        // A name that is not one a backup can hold stays as it was: the app never makes one.
        let renamed = |at: &Path, p: &BackupRel| BackupRel::new(&name(at, p)).unwrap_or(p.clone());
        for (p, _) in &mut run.added {
            *p = renamed(root, p);
        }
        for r in &mut run.replaced {
            let new = renamed(&dir, &r.path);
            let at = dir.at(&new);
            // A copy with no sum stays without one: a fresh hash cannot prove its old content.
            if r.sum.is_some() {
                if let Some(sum) = fresh.get(&at) {
                    r.sum = Some(sum.clone());
                } else if new != r.path {
                    // Never a file reached through a link: it could be anywhere on this computer.
                    r.sum = no_link_below(root, &at).then(|| sha256(&at).ok()).flatten();
                }
            }
            r.path = new;
        }
        if run != before {
            if run.damaged {
                copy_whole(
                    &dir.at(&BackupRel::fixed(RUN)),
                    &dir.at(&BackupRel::fixed(DAMAGED_RUN)),
                )
                .map_err(|e| {
                    format!(
                        "Cannot keep {HISTORY}/{}/{RUN} aside before saving it again: {e}",
                        run.name
                    )
                })?;
            }
            changed.push((dir, run));
        }
    }
    // The signatures of all the new records are saved once, before the first record is.
    let names: Vec<String> = changed.iter().map(|(_, r)| record_name(&r.name)).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let json = |i: usize| {
        changed
            .get(i)
            .map(|(_, run)| run.to_json())
            .unwrap_or_default()
    };
    save_all_signed(root, &names, json, |i| {
        let Some((dir, _)) = changed.get(i) else {
            return Ok(());
        };
        write_whole(&dir.at(&BackupRel::fixed(RUN)), json(i).as_bytes())?;
        // Its lines are in run.json now, under the new names.
        let _ = delete(&dir.at(&BackupRel::fixed(LOG)));
        Ok(())
    })
    .map_err(|(i, e)| {
        let name = names.get(i).copied().unwrap_or(HISTORY);
        format!("Cannot save {name}: {e}")
    })
}

/// How often a run's whole record is saved while it goes on, once its log could not be written.
/// While the log can be, each change is in the log and the record is saved only at the end.
const SAVE_EVERY: Duration = Duration::from_secs(30);

/// The details of the file at `path`, or None when there is no file there. Any other error is
/// returned: a file whose details cannot be read is never taken for a missing one, or it would
/// be replaced with no copy kept.
fn existing(path: &Path) -> std::io::Result<Option<fs::Metadata>> {
    match fs::metadata(path) {
        Ok(meta) => Ok(Some(meta)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Records one run while it happens. Each copy kept and each file added goes into the run's
/// log on the drive as it happens, and `run.json` is saved once, when the run ends, so a
/// stopped, failed, crashed or powered-off run still lists the copies it moved aside and the
/// files it added. Only when the log cannot be written is `run.json` saved while the run goes
/// on: soon after the change the log missed, then at most every [`SAVE_EVERY`].
pub struct Recorder {
    root: PathBuf,
    dir: PathBuf,
    /// The backup's checksums from before the run, for the sums of replaced copies.
    sums: BTreeMap<BackupRel, String>,
    run: RefCell<Run>,
    /// The backup's key and what it protects, when it has a password.
    seal: Option<(crypt::Key, Scope)>,
    /// When `run.json` was last saved, if it was.
    saved: Cell<Option<Instant>>,
    /// The run's log, once open.
    log: RefCell<Option<fs::File>>,
    /// A line could not be written to the log: from then on `run.json` is saved as the run goes.
    log_failed: Cell<bool>,
    /// Why the record could not be saved, the first time it could not.
    failed: RefCell<Option<String>>,
    /// The last save is done.
    ended: Cell<bool>,
    /// Changes whose log line is already on the drive, announced ahead with [`Recorder::expect`]:
    /// (true for a kept copy, false for a new file; its path inside the backup).
    logged: RefCell<HashSet<(bool, BackupRel)>>,
    /// The paths of `run.replaced`, kept beside it so asking whether this run kept a copy of a
    /// file does not search the whole list.
    kept: RefCell<HashSet<BackupRel>>,
    /// Files this run moved out of the latest folder, and did not put back.
    removed: RefCell<HashSet<BackupRel>>,
}

impl Recorder {
    /// Starts recording a run. Err when the backup's checksums cannot be read: the copies the
    /// run moves aside would be kept without their sums, and could never be checked. Err too
    /// when its older versions cannot be listed: the run would be numbered 1 again and sort
    /// before the runs it follows.
    pub(crate) fn start(root: &Path, how: &str) -> std::io::Result<Recorder> {
        let when = std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as i64);
        let base = stamp_now();
        let history = root.at(&BackupRel::fixed(HISTORY));
        let mut name = base.clone();
        let mut n = 1;
        while BackupRel::new(&name).is_some_and(|n| history.at(&n).exists()) {
            n += 1;
            name = format!("{base}_{n}");
        }
        Recorder::with_name(root, how, name, when)
    }

    fn with_name(root: &Path, how: &str, name: String, when: i64) -> std::io::Result<Recorder> {
        // A damaged record can hold the largest number there is: one more would not fit.
        let seq = read_runs_by(root, read_seq)?
            .iter()
            .map(|r| r.seq)
            .max()
            .unwrap_or(0)
            .checked_add(1)
            .ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "The record of older versions in this backup is damaged: a run number is too large.",
                )
            })?;
        // A password file that cannot be read may mean a password: copies must not go plain.
        let lock = lock_of(root).map_err(std::io::Error::other)?;
        Ok(Recorder {
            root: root.to_path_buf(),
            dir: run_dir(root, &name).ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!("{name} cannot be the name of a version's folder"),
                )
            })?,
            sums: load_sums(root)?,
            seal: lock.and_then(|l| Some((key_of(&l)?, l.scope))),
            run: RefCell::new(Run {
                name,
                when,
                seq,
                how: how.to_string(),
                ..Run::default()
            }),
            saved: Cell::new(None),
            log: RefCell::new(None),
            log_failed: Cell::new(false),
            failed: RefCell::new(None),
            ended: Cell::new(false),
            logged: RefCell::new(HashSet::new()),
            kept: RefCell::new(HashSet::new()),
            removed: RefCell::new(HashSet::new()),
        })
    }

    /// A run with a set name and start time, for tests.
    #[cfg(test)]
    pub(crate) fn named(root: &Path, name: &str, when: i64) -> Recorder {
        Recorder::with_name(root, "test", name.to_string(), when).unwrap()
    }

    /// Keeps the copy at `path` in history before a new one is renamed over it. The copy stays
    /// where it is until then, so the latest folder never lacks the file, even when the
    /// rename fails or the app ends first. History gets a second name for the same file (a
    /// hard link, instant); a drive without hard links (exFAT, FAT32) gets a full copy.
    /// Fails when it cannot be kept; then it must not be replaced.
    pub(crate) fn keep_old(&self, path: &Path) -> std::io::Result<()> {
        self.keep_old_with(path, link)
    }

    /// `keep_old`, with `link` making the second name.
    fn keep_old_with(
        &self,
        path: &Path,
        link: impl Fn(&Path, &Path) -> std::io::Result<()>,
    ) -> std::io::Result<()> {
        let Some((kept, to, meta)) = self.place_in_history(path)? else {
            return Ok(());
        };
        self.log_replaced(&kept);
        if link(path, &to).is_err() {
            copy_with_time(path, &to, &meta)?;
        }
        self.note_replaced(kept);
        Ok(())
    }

    /// Moves the copy at `path` into history when nothing takes its place: it leaves the
    /// latest folder. Same disk, so instant. Fails, leaving the file where it is, when it
    /// cannot be moved.
    pub(crate) fn move_old(&self, path: &Path) -> std::io::Result<()> {
        let Some((kept, to, _)) = self.place_in_history(path)? else {
            // Kept earlier in this run: only the latest name goes.
            if existing(path)?.is_some() {
                delete(path)?;
                self.note_removed(path);
            }
            return Ok(());
        };
        self.log_replaced(&kept);
        // Inside the same backup folder, where a rename is all or nothing.
        rename_patiently(path, &to)?;
        self.note_removed(path);
        self.note_replaced(kept);
        Ok(())
    }

    fn note_removed(&self, path: &Path) {
        if let Some(key) = backup_rel(&self.root, path) {
            self.removed.borrow_mut().insert(key);
        }
    }

    /// The files this run has moved out of the latest folder so far, by their path inside the
    /// backup, so the folder need not be read again to know they are gone.
    pub(crate) fn removed(&self) -> HashSet<BackupRel> {
        self.removed.borrow().clone()
    }

    /// Puts the copy this run kept of `path` back in its place, over whatever is there now,
    /// when what was to take its place could not: the latest folder holds it again, and the
    /// run no longer lists it. Nothing to do when this run kept no copy of `path`.
    pub(crate) fn put_back(&self, path: &Path) -> std::io::Result<()> {
        let Some(key) = backup_rel(&self.root, path) else {
            return Ok(());
        };
        if !self.kept.borrow().contains(&key) {
            return Ok(());
        }
        // Renamed over the file, so a rename that fails leaves the file at `path` where it is.
        // The copy kept by `keep_old` can be a second name of the very file still at `path`;
        // renaming one name of a file over another does nothing on Linux and macOS, so both
        // stay, and then the kept name, a second name of what `path` holds, goes.
        let kept = self.dir.at(&key);
        rename_patiently(&kept, path)?;
        if existing(&kept)?.is_some() {
            delete(&kept)?;
        }
        self.removed.borrow_mut().remove(&key);
        self.kept.borrow_mut().remove(&key);
        let mut run = self.run.borrow_mut();
        run.replaced.retain(|r| r.path != key);
        // Saved now, so a record saved earlier never names a copy that is no longer there. The
        // log needs nothing: it lists only copies still in the run's folder.
        if self.saved.get().is_some()
            && let Err(e) = self.save(&run)
        {
            self.failed_with(&e);
        }
        Ok(())
    }

    /// Puts a new copy in the place of `path` with `commit`, once the copy there is kept in
    /// history. `aside`, a copy left in the other form (plain or sealed), moves into history too, so
    /// the backup never holds the file both plain and sealed. When a step fails after a copy has
    /// moved, every copy this call moved comes back from history: the latest folder holds the
    /// file as it was, and the run lists no copy that nothing replaced.
    pub(crate) fn replace(
        &self,
        path: &Path,
        aside: Option<&Path>,
        commit: impl FnOnce() -> std::io::Result<()>,
    ) -> std::io::Result<()> {
        self.replace_named(path, aside, &[], false, commit)
    }

    /// [`Recorder::replace`], when the drive finds the copy at `path` or `aside` under a name in
    /// other capitals: `named` are those names, as the folder lists them. The copies are kept in
    /// history under these, the names the older versions and the checksums know them by. With
    /// `named_stay` (Windows) they stay in place until the new copy is renamed over them, which
    /// gives the file its new name. FAT and exFAT drives under Linux keep the old name then, so
    /// elsewhere the copies move into history first, as `aside` does.
    pub(crate) fn replace_named(
        &self,
        path: &Path,
        aside: Option<&Path>,
        named: &[&Path],
        named_stay: bool,
        commit: impl FnOnce() -> std::io::Result<()>,
    ) -> std::io::Result<()> {
        let mut moved = Vec::new();
        let done = (|| {
            // First, so history has these copies already when `path` and `aside` are looked at.
            let named = named.iter().map(|old| (*old, named_stay));
            let aside = aside.map(|old| (old, false));
            for (old, stays) in named.chain([(path, true)]).chain(aside) {
                // A copy this run kept earlier stays in history whatever happens now.
                let earlier = self.keeps(old);
                if stays {
                    self.keep_old(old)?;
                } else {
                    self.move_old(old)?;
                }
                if !earlier {
                    moved.push(old);
                }
            }
            commit()
        })();
        let Err(e) = done else {
            for old in named {
                self.note_removed(old);
            }
            return Ok(());
        };
        for old in moved {
            if let Err(back) = self.put_back(old) {
                return Err(std::io::Error::other(format!(
                    "{e}; the older copy is in this run's history ({back})"
                )));
            }
        }
        Err(e)
    }

    /// True when this run already keeps a copy of the file at `path` in history.
    fn keeps(&self, path: &Path) -> bool {
        backup_rel(&self.root, path).is_some_and(|key| self.kept.borrow().contains(&key))
    }

    /// The copy at `path` as this run keeps it, its place in this run's history and its
    /// metadata. None when there is no such file, or this run already kept a copy of it: a
    /// file replaced twice in one run keeps the copy from before the run.
    fn place_in_history(
        &self,
        path: &Path,
    ) -> std::io::Result<Option<(Replaced, PathBuf, fs::Metadata)>> {
        let Some(meta) = existing(path)? else {
            return Ok(None);
        };
        let key = self.key(path)?;
        let to = self.dir.at(&key);
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent)?;
        }
        if to.try_exists()? {
            return Ok(None);
        }
        let kept = Replaced {
            sum: self.sums.get(&key).cloned(),
            path: key,
            size: meta.len(),
        };
        Ok(Some((kept, to, meta)))
    }

    /// `path`'s place inside the backup. Err for a name no backup can hold: its copy is not
    /// kept, and it is not replaced either.
    fn key(&self, path: &Path) -> std::io::Result<BackupRel> {
        backup_rel(&self.root, path).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("{} has a name a backup cannot keep", path.display()),
            )
        })
    }

    fn note_replaced(&self, kept: Replaced) {
        self.kept.borrow_mut().insert(kept.path.clone());
        self.run.borrow_mut().replaced.push(kept);
        self.save_soon();
    }

    /// Logs a copy before it is made, so it is linked to this run even if the app ends the
    /// next moment. A logged copy that was never made is not listed. One announced ahead is
    /// on the drive already.
    fn log_replaced(&self, kept: &Replaced) {
        if !self.logged.borrow().contains(&(true, kept.path.clone())) {
            self.log_all(&[replaced_line(kept)]);
        }
    }

    /// Announces a batch of `files` about to take their place, each with its size and whether
    /// it is new in the backup, in one write and one sync of the run's log: the copies they
    /// replace (one left in the other form too) and the files they add. Each change of the
    /// batch then needs no sync of its own, and its line is still on the drive before it. A
    /// file announced that never arrives changes nothing: its kept copy is not there, and a
    /// version before this run never had it.
    pub(crate) fn expect(&self, files: &[(&Path, u64, bool)]) {
        let mut lines = Vec::new();
        let mut keys = Vec::new();
        for (path, size, new) in files {
            if *new && let Some(key) = backup_rel(&self.root, path) {
                lines.push(added_line(&key, *size));
                keys.push((false, key));
            }
            let plain = plain_path(path);
            let aside = if plain == *path {
                locked_beside(path)
            } else {
                Some(plain)
            };
            for old in [Some(*path), aside.as_deref()].into_iter().flatten() {
                let Ok(meta) = fs::metadata(old) else {
                    continue;
                };
                let Some(key) = backup_rel(&self.root, old) else {
                    continue;
                };
                // Kept earlier in this run: the copy from before the run stays.
                if self.dir.at(&key).exists() {
                    continue;
                }
                let kept = Replaced {
                    sum: self.sums.get(&key).cloned(),
                    path: key.clone(),
                    size: meta.len(),
                };
                lines.push(replaced_line(&kept));
                keys.push((true, key));
            }
        }
        if !lines.is_empty() && self.log_all(&lines) {
            self.logged.borrow_mut().extend(keys);
        }
    }

    /// The key to seal the file at `path` with, when the backup's password protects it.
    pub(crate) fn seal_for(&self, path: &Path) -> Option<&crypt::Key> {
        let (key, scope) = self.seal.as_ref()?;
        protects(*scope, &rel(&self.root, path)).then_some(key)
    }

    /// Notes a file that is new in the backup, once it is there.
    pub(crate) fn added(&self, path: &Path, size: u64) {
        // A name no backup can hold was never written there by the app.
        let Some(path) = backup_rel(&self.root, path) else {
            return;
        };
        if !self.logged.borrow().contains(&(false, path.clone())) {
            self.log_all(&[added_line(&path, size)]);
        }
        self.run.borrow_mut().added.push((path, size));
        self.save_soon();
    }

    /// Notes files the phone no longer has (paths inside the backup). Ones an earlier run
    /// already noted are left out, so each run lists only what went since.
    pub(crate) fn gone(&self, mut paths: Vec<BackupRel>) {
        let before: HashSet<BackupRel> = runs_read(&self.root, read_gone)
            .into_iter()
            .flat_map(|r| r.gone)
            .collect();
        paths.retain(|p| !before.contains(p));
        self.run.borrow_mut().gone = paths;
    }

    /// Notes that after this run every copy of a phone file carries the phone's own time.
    pub(crate) fn phone_times(&self) {
        self.run.borrow_mut().phone_times = true;
    }

    /// The run ended as asked. Saves its record; returns a problem note for the backup when
    /// the record could not be saved at some point of the run.
    pub(crate) fn finish(self) -> Option<String> {
        self.run.borrow_mut().finished = true;
        self.save_last();
        self.failed.borrow_mut().take()
    }

    /// Appends `lines` to the run's log, written in one go and synced to the drive once before
    /// the backup goes on, so a power cut right after still finds them. False when they could
    /// not be.
    fn log_all(&self, lines: &[serde_json::Value]) -> bool {
        let mut log = self.log.borrow_mut();
        let fresh = log.is_none();
        let written = (|| {
            if fresh {
                fs::create_dir_all(&self.dir)?;
                *log = Some(
                    fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(self.dir.at(&BackupRel::fixed(LOG)))?,
                );
            }
            let Some(file) = log.as_mut() else {
                return Ok(());
            };
            let mut text: String = lines.iter().map(|l| format!("{l}\n")).collect();
            // The run's place and start lead its log, so a run stopped by a crash before its
            // record was saved still sorts where it ran.
            if fresh {
                let run = self.run.borrow();
                text.insert_str(
                    0,
                    &format!(
                        "{}\n",
                        serde_json::json!({"seq": run.seq, "when": run.when, "how": run.how})
                    ),
                );
            }
            append_synced(file, &text)
        })();
        drop(log);
        match written {
            Ok(()) => true,
            Err(e) => {
                self.log_failed.set(true);
                self.failed_with(&e);
                false
            }
        }
    }

    /// Once the log could not be written: saves `run.json` when it was never saved, or not for
    /// [`SAVE_EVERY`]. While the log works, it holds every change and nothing is saved here.
    fn save_soon(&self) {
        if !self.log_failed.get() {
            return;
        }
        let due = self.saved.get().is_none_or(|t| t.elapsed() >= SAVE_EVERY);
        if due {
            if let Err(e) = self.save(&self.run.borrow()) {
                self.failed_with(&e);
            }
            self.saved.set(Some(Instant::now()));
        }
    }

    fn save(&self, run: &Run) -> std::io::Result<()> {
        fs::create_dir_all(&self.dir)?;
        let json = run.to_json();
        save_signed(&self.root, &record_name(&run.name), json.as_bytes(), || {
            write_whole(&self.dir.at(&BackupRel::fixed(RUN)), json.as_bytes())
        })
    }

    /// The last save of the run's record, once: then its log is no longer needed.
    fn save_last(&self) {
        if self.ended.replace(true) {
            return;
        }
        let mut run = self.run.borrow_mut();
        // A run that did nothing is not a version worth listing. The log of one that stopped
        // stays: it may name a file that arrived just before.
        if (run.nothing() && !run.finished) || !self.root.is_dir() {
            return;
        }
        if run.nothing() && !self.notes_phone_times(&run) && self.leave_nothing() {
            return;
        }
        run.added.sort();
        run.replaced.sort_by(|a, b| a.path.cmp(&b.path));
        run.gone.sort();
        match self.save(&run) {
            Ok(()) => {
                // Closed first: Windows does not delete a file that is open.
                self.log.borrow_mut().take();
                let _ = delete(&self.dir.at(&BackupRel::fixed(LOG)));
            }
            Err(e) => self.failed_with(&e),
        }
    }

    /// True when `run` says that every copy carries the phone's time and the newest run kept
    /// does not: File transfer backups compare times by that note, so it is saved.
    fn notes_phone_times(&self, run: &Run) -> bool {
        let noted = |r: &Run| r.finished && r.phone_times;
        run.phone_times && !run_records(&self.root).last().is_some_and(noted)
    }

    /// Removes what a finished run that changed nothing left in history: its log and its
    /// folders, each only when it is empty. False when its record was saved while it went on, or
    /// its folder holds any copy, which its record must then list.
    fn leave_nothing(&self) -> bool {
        // Closed first: Windows does not delete a file that is open.
        self.log.borrow_mut().take();
        if !self.dir.exists() {
            return true;
        }
        let log = self.dir.at(&BackupRel::fixed(LOG));
        if self.saved.get().is_some()
            || !kept_in(&self.dir).is_empty()
            || (delete(&log).is_err() && log.exists())
        {
            return false;
        }
        remove_empty_folders(&self.dir);
        if let Some(history) = self.dir.parent() {
            let _ = fs::remove_dir(history);
        }
        true
    }

    fn failed_with(&self, e: &std::io::Error) {
        let mut failed = self.failed.borrow_mut();
        if failed.is_none() {
            *failed = Some(format!(
                "The record of this backup's changes could not be saved in {} ({e}), so restoring an earlier version may give some newer files.",
                format_args!(
                    "{HISTORY}/{}",
                    self.dir.file_name().unwrap_or_default().to_string_lossy()
                )
            ));
        }
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.save_last();
    }
}

/// Removes `dir` and the folders in it that hold no file. A folder that is not empty is not
/// removed by any system, and a link is not looked into.
fn remove_empty_folders(dir: &Path) {
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            remove_empty_folders(&entry.path());
        }
    }
    let _ = fs::remove_dir(dir);
}

/// Copies `from` to `to` whole and with its time (`meta` is `from`'s), through a staging file,
/// so a crash never leaves half a copy under the real name.
fn copy_with_time(from: &Path, to: &Path, meta: &fs::Metadata) -> std::io::Result<()> {
    let mut staged = Staged::new(to)?;
    let out = staged.file()?;
    std::io::copy(&mut fs::File::open(from)?, out)?;
    if let Ok(t) = meta.modified() {
        out.set_modified(t)?;
    }
    staged.commit()
}

/// Paths in the backup's storage folders (and `apps` with `apps`) that a run did not list:
/// the phone no longer has them. `listed` holds the run's files, with full paths. On a drive
/// where a name differing only in case is the same file (every drive on Windows; FAT and exFAT on
/// Linux), case does not count: a file the phone renamed from `IMG.JPG` to `img.jpg` is not gone.
pub fn gone_from(
    root: &Path,
    sums: &BTreeMap<BackupRel, String>,
    tops: &[String],
    listed: &HashSet<PathBuf>,
) -> Vec<BackupRel> {
    gone_from_with(root, sums, tops, listed, crate::disk::ignores_case(root))
}

fn gone_from_with(
    root: &Path,
    sums: &BTreeMap<BackupRel, String>,
    tops: &[String],
    listed: &HashSet<PathBuf>,
    any_case: bool,
) -> Vec<BackupRel> {
    let fold = |s: String| if any_case { fold_case(&s) } else { s };
    let listed: HashSet<String> = listed.iter().map(|p| fold(rel(root, p))).collect();
    sums.keys()
        .filter(|k| {
            tops.iter().any(|t| {
                k.strip_prefix(t.as_str())
                    .is_some_and(|r| r.starts_with('/'))
            })
        })
        .filter(|k| !listed.contains(&fold(k.to_string())))
        .cloned()
        .collect()
}

/// The log line of a copy kept in history.
fn replaced_line(kept: &Replaced) -> serde_json::Value {
    serde_json::json!({
        "replaced": { "path": kept.path.as_str(), "size": kept.size, "sha256": kept.sum }
    })
}

/// The log line of a file new in the backup.
fn added_line(path: &BackupRel, size: u64) -> serde_json::Value {
    serde_json::json!({ "added": { "path": path.as_str(), "size": size } })
}

/// The local date and time as a folder name: "2026-11-10_143205".
#[cfg(windows)]
fn stamp_now() -> String {
    // SAFETY: GetLocalTime only fills the struct it is given.
    let t = unsafe {
        let mut t = std::mem::zeroed();
        windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut t);
        t
    };
    format!(
        "{}-{:02}-{:02}_{:02}{:02}{:02}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
    )
}

/// The local date and time as a folder name, in the zone Linux names; UTC when it names none.
#[cfg(target_os = "linux")]
fn stamp_now() -> String {
    let ms = std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX));
    local_stamp(ms)
}

/// Unix time in ms as a folder name in local time: "2026-11-10_143205".
#[cfg(target_os = "linux")]
fn local_stamp(ms: i64) -> String {
    crate::export::time::local(ms).map_or_else(
        || stamp(ms.div_euclid(1000)),
        |[y, mo, d, h, mi, s]| format!("{y}-{mo:02}-{d:02}_{h:02}{mi:02}{s:02}"),
    )
}

/// The UTC date and time as a folder name, where the local time zone is not read.
#[cfg(not(any(windows, target_os = "linux")))]
fn stamp_now() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    stamp(secs)
}

/// Unix seconds as "2026-11-10_143205" (UTC).
#[cfg_attr(windows, allow(dead_code))]
pub(crate) fn stamp(secs: i64) -> String {
    let (days, rest) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Howard Hinnant's days-to-civil.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y}-{m:02}-{d:02}_{:02}{:02}{:02}",
        rest / 3600,
        rest / 60 % 60,
        rest % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backup::update_sums;
    use crate::disk::{After, Killable, cut_off, opened_under};
    use crate::library::prune::{prune_at, to_prune};
    use crate::library::{HistoryCheck, prune, verify_history};
    use crate::password::{forget, key, set_password};
    use crate::store::read_text;
    use proptest::prelude::*;

    const DAY: i64 = 86_400;

    /// A start time on a clock that was right, wrong by days or months, or damaged.
    fn clock() -> impl Strategy<Value = i64> {
        prop_oneof![
            20 => (0i64..400).prop_map(|day| day * DAY),
            1 => any::<i64>(),
        ]
    }

    /// The runs of one backup as read from its folder: each added and replaced some of a few
    /// files, some have no number (versions before runs were numbered) or a damaged record.
    fn any_runs() -> impl Strategy<Value = Vec<Run>> {
        let touched = proptest::collection::vec((0usize..4, any::<bool>()), 0..4);
        let run = (clock(), 0u8..10, touched);
        proptest::collection::vec(run, 0..8).prop_map(|all| {
            let unnumbered = all.iter().take_while(|(_, kind, _)| *kind == 0).count();
            all.into_iter()
                .enumerate()
                .map(|(i, (when, kind, touched))| {
                    let mut run = Run {
                        name: format!("run-{i}"),
                        when,
                        // A run is numbered after those before it; versions that did not number
                        // theirs came first. A damaged record has lost its number.
                        seq: if i < unnumbered || kind == 1 {
                            0
                        } else {
                            i as u64 + 1
                        },
                        damaged: i >= unnumbered && kind == 1,
                        ..Run::default()
                    };
                    for (file, new) in touched {
                        let path = BackupRel::new(&format!("files/{file}")).unwrap();
                        if new {
                            run.added.push((path, 1));
                        } else {
                            run.replaced.push(Replaced {
                                path,
                                size: 1,
                                sum: None,
                            });
                        }
                    }
                    run
                })
                .collect()
        })
    }

    /// Pruning takes the oldest runs and no others, as many as asked, and every version still
    /// kept is made of the same files as before.
    fn pruning_changes_no_kept_version(
        mut runs: Vec<Run>,
        keep: Option<usize>,
        months: Option<u32>,
        now: i64,
    ) -> Result<(), TestCaseError> {
        let root = Path::new("backup");
        in_order(&mut runs);

        let gone = to_prune(&runs, keep, months, now);
        // The runs left, as the next look at the folder reads them.
        let mut left = runs[gone..].to_vec();
        in_order(&mut left);

        for run in &runs[gone..] {
            prop_assert_eq!(
                as_of_in(root, &left, &run.name),
                as_of_in(root, &runs, &run.name)
            );
        }
        let real = |runs: &[Run]| runs.iter().filter(|r| !r.nothing()).count();
        // The newest run that changed something stays, whatever is asked.
        prop_assert!(real(&left) >= real(&runs).min(1));
        // The runs that go by number alone: up to the last one too many that changed something.
        let mut over = 0;
        if let Some(k) = keep {
            let k = k.max(1);
            prop_assert!(real(&left) <= k || runs.iter().any(|r| r.damaged));
            while real(&runs[over..]) > k {
                over += 1;
            }
            if months.is_none() {
                prop_assert!(real(&left) >= real(&runs).min(k), "a run too few");
            }
        }
        let age = |run: &Run| i128::from(now) - i128::from(run.when);
        let most = i128::from(months.unwrap_or(0)) * 30 * i128::from(DAY);
        for run in &runs[over..gone.max(over)] {
            prop_assert!(months.is_some() && age(run) > most, "{run:?} is not old");
        }
        if gone > over {
            prop_assert!(!left.is_empty(), "age took the newest run");
            prop_assert!(runs.iter().all(|r| age(r) >= 0), "the clock is behind");
        }
        Ok(())
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1_000))]
        #[test]
        fn pruning_takes_only_the_oldest_and_changes_no_kept_version(
            runs in any_runs(),
            keep in proptest::option::of(0usize..9),
            months in proptest::option::of(prop_oneof![9 => 0u32..14, 1 => any::<u32>()]),
            now in clock(),
        ) {
            pruning_changes_no_kept_version(runs, keep, months, now)?;
        }
    }

    mod many {
        use super::*;

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(100_000))]
            #[test]
            #[ignore = "100,000 cases: run with cargo full"]
            fn pruning_takes_only_the_oldest_and_changes_no_kept_version(
                runs in any_runs(),
                keep in proptest::option::of(0usize..9),
                months in proptest::option::of(prop_oneof![9 => 0u32..14, 1 => any::<u32>()]),
                now in clock(),
            ) {
                pruning_changes_no_kept_version(runs, keep, months, now)?;
            }
        }
    }

    /// One run: writes `files` (path, text) into the latest folder, keeping replaced copies.
    fn backup(root: &Path, name: &str, when: i64, files: &[(&str, &str)]) {
        let rec = Recorder::named(root, name, when);
        let mut written = Vec::new();
        for (path, text) in files {
            let p = root.join(path);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            if p.exists() {
                rec.keep_old(&p).unwrap();
            } else {
                rec.added(&p, text.len() as u64);
            }
            replace(&p, text);
            written.push(p.clone());
        }
        update_sums(root, &written, &written, &|_| {}).unwrap();
        rec.finish();
    }

    /// Puts a new file with `text` at `path` the way a backup does: renamed over the old one.
    fn replace(path: &Path, text: &str) {
        let mut staged = Staged::new(path).unwrap();
        std::io::Write::write_all(staged.file().unwrap(), text.as_bytes()).unwrap();
        staged.commit().unwrap();
    }

    /// Three runs: a.txt "one" then "two" then "three"; b.txt in run 1, c.txt in run 3.
    fn three_runs(root: &Path) {
        backup(
            root,
            "r1",
            1,
            &[("files/a.txt", "one"), ("files/b.txt", "bee")],
        );
        backup(root, "r2", 2, &[("files/a.txt", "two")]);
        backup(
            root,
            "r3",
            3,
            &[("files/a.txt", "three"), ("files/c.txt", "sea")],
        );
    }

    fn names(root: &Path) -> Vec<String> {
        runs(root).into_iter().map(|r| r.name).collect()
    }

    fn sha256_text(s: &str) -> String {
        use sha2::Digest;
        crate::password::hex(&sha2::Sha256::digest(s.as_bytes()))
    }

    #[test]
    fn protected_data_is_sealed_and_kept_like_plain_data() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        set_password(root, "pw", Scope::Data).unwrap();
        let k = key(root).unwrap();
        let sms = root.join("data/sms.txt");
        fs::create_dir_all(sms.parent().unwrap()).unwrap();
        // A plain copy from before the password.
        fs::write(&sms, "old plain").unwrap();
        let open = |p: &Path| {
            String::from_utf8(
                crate::store::open_bytes(&k, p, &fs::read(p).unwrap())
                    .unwrap()
                    .to_vec(),
            )
            .unwrap()
        };

        let rec = Recorder::named(root, "r1", 1);
        let keep_data = |rec: &Recorder, path: &Path, text: &str| {
            let saved = crate::backup::keep_data(rec, path, text, &mut |_| Ok(()));
            saved.map(|file| file.at)
        };
        let at = keep_data(&rec, &sms, "one").unwrap();
        assert_eq!(at, crypt::sealed_path(&sms));
        assert!(!sms.exists());
        assert_eq!(open(&at), "one");
        let before = fs::read(&at).unwrap();
        keep_data(&rec, &sms, "one").unwrap();
        assert_eq!(fs::read(&at).unwrap(), before, "unchanged text is kept");
        rec.finish();
        assert_eq!(
            fs::read_to_string(root.join("history/r1/data/sms.txt")).unwrap(),
            "old plain"
        );

        let rec = Recorder::named(root, "r2", 2);
        keep_data(&rec, &sms, "two").unwrap();
        // Files outside the scope stay plain.
        let calls = keep_data(&rec, &root.join("report-like.txt"), "plain").unwrap();
        assert_eq!(fs::read_to_string(calls).unwrap(), "plain");
        rec.finish();
        assert_eq!(open(&crypt::sealed_path(&sms)), "two");
        assert_eq!(open(&root.join("history/r2/data/sms.txt.pbenc")), "one");
        let all = runs(root);
        assert_eq!(all.last().unwrap().replaced[0].path, "data/sms.txt.pbenc");
        // Each version reads back by the file's own name.
        let read =
            |v: Option<&str>| read_text(&file_as_of(root, v, "data/sms.txt").unwrap().unwrap());
        assert_eq!(*read(Some("r1")).unwrap(), "one");
        assert_eq!(*read(None).unwrap(), "two");
        assert_eq!(file_as_of(root, None, "data/none.txt"), Ok(None));
        forget(root);
    }

    /// A Linux user in India sees the clock on their wall in the folder name, not UTC.
    #[cfg(target_os = "linux")]
    #[test]
    fn names_runs_by_local_time_on_linux() {
        let _india = crate::export::time::hold_zone_named("Asia/Kolkata");
        assert_eq!(local_stamp(1_794_407_525_000), "2026-11-11_200205");
        assert_eq!(local_stamp(0), "1970-01-01_053000");
    }

    #[test]
    fn names_runs_by_time() {
        assert_eq!(stamp(0), "1970-01-01_000000");
        assert_eq!(stamp(1_794_407_525), "2026-11-11_143205");
        let run = Run {
            name: "2026-11-11_153205".into(),
            ..Run::default()
        };
        assert_eq!(run.title(), "2026-11-11 15:32");
    }

    #[test]
    fn keeps_each_replaced_copy() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        three_runs(root);
        let read = |p: &str| fs::read_to_string(root.join(p)).unwrap();
        assert_eq!(read("files/a.txt"), "three");
        assert_eq!(read("history/r2/files/a.txt"), "one");
        assert_eq!(read("history/r3/files/a.txt"), "two");
        // Unchanged files are never copied into history.
        assert!(!root.join("history/r2/files/b.txt").exists());
        assert!(!root.join("history/r3/files/b.txt").exists());

        let runs = runs(root);
        assert_eq!(names(root), ["r1", "r2", "r3"]);
        assert_eq!(runs[0].added.len(), 2);
        assert_eq!(runs[2].said(), "1 new, 1 replaced");
        // The sum of the replaced copy came from the checksums of the run before.
        assert_eq!(
            runs[1].replaced[0].sum.as_deref(),
            Some(sha256_text("one").as_str())
        );
    }

    #[test]
    fn reads_any_version() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        three_runs(root);
        let text = |v: Option<&str>, p: &str| {
            file_as_of(root, v, p)
                .unwrap()
                .map(|f| fs::read_to_string(f).unwrap())
        };
        assert_eq!(text(Some("r1"), "files/a.txt").as_deref(), Some("one"));
        assert_eq!(text(Some("r2"), "files/a.txt").as_deref(), Some("two"));
        assert_eq!(text(Some("r3"), "files/a.txt").as_deref(), Some("three"));
        assert_eq!(text(None, "files/a.txt").as_deref(), Some("three"));
        assert_eq!(text(Some("r1"), "files/b.txt").as_deref(), Some("bee"));
        // c.txt came in run 3.
        assert_eq!(text(Some("r2"), "files/c.txt"), None);
        assert_eq!(text(Some("r3"), "files/c.txt").as_deref(), Some("sea"));
    }

    #[test]
    fn an_old_version_never_falls_back_to_the_latest_copy_under_its_other_name() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        backup(root, "r1", 1, &[("files/a.jpg", "old")]);
        backup(root, "r2", 2, &[("files/a.jpg", "new")]);
        // Both copies sealed since, but r2's record still names the plain one.
        for p in ["files/a.jpg", "history/r2/files/a.jpg"] {
            fs::rename(root.join(p), root.join(format!("{p}.pbenc"))).unwrap();
        }

        let old = file_as_of(root, Some("r1"), "files/a.jpg")
            .unwrap()
            .unwrap();

        assert_eq!(old, root.join("history/r2/files/a.jpg.pbenc"));
        assert_eq!(fs::read_to_string(old).unwrap(), "old");
    }

    #[test]
    fn a_version_found_once_reads_the_same_files_as_its_name() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        three_runs(root);
        let paths = ["files/a.txt", "files/b.txt", "files/c.txt"];
        let v = as_of(root, "r1").unwrap();

        let found: Vec<_> = paths.iter().map(|p| file_in(root, Some(&v), p)).collect();

        let by_name: Vec<_> = paths
            .iter()
            .map(|p| file_as_of(root, Some("r1"), p).unwrap())
            .collect();
        assert_eq!(found, by_name);
    }

    #[test]
    fn an_unknown_version_is_an_error_not_the_latest() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        three_runs(root);

        let read = file_as_of(root, Some("2026-11-10_143205"), "files/a.txt");

        assert_eq!(
            read,
            Err(
                "The version from 2026-11-10 14:32 is no longer kept. Pick another version.".into()
            )
        );
    }

    #[test]
    fn a_closed_run_still_counts() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("history/r1/files")).unwrap();
        fs::write(root.join("history/r1/files/a.txt"), "old").unwrap();
        let runs = runs(root);
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].replaced[0].path, "files/a.txt");
        assert!(!runs[0].finished);
    }

    #[test]
    fn a_crashed_run_still_lists_the_files_it_added() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        backup(root, "r1", 1, &[("files/a.txt", "one")]);
        let rec = Recorder::named(root, "r2", 2);
        fs::write(root.join("files/new.txt"), "new").unwrap();
        rec.added(&root.join("files/new.txt"), 3);

        // A crash: the record is never dropped.
        std::mem::forget(rec);

        assert_eq!(file_as_of(root, Some("r1"), "files/new.txt"), Ok(None));
        assert!(!runs(root)[1].finished);
    }

    /// Three finished runs, one stopped after it kept a copy, one stopped before it kept
    /// any, one that noted a file gone from the phone, and one whose record was never saved,
    /// with a copy only its folder holds.
    fn runs_of_every_kind(root: &Path) {
        three_runs(root);
        let rec = Recorder::named(root, "r4", 4);
        rec.keep_old(&root.join("files/a.txt")).unwrap();
        replace(&root.join("files/a.txt"), "four");
        std::mem::forget(rec);
        let rec = Recorder::named(root, "r5", 5);
        fs::write(root.join("files/new.txt"), "new").unwrap();
        rec.added(&root.join("files/new.txt"), 3);
        std::mem::forget(rec);
        let rec = Recorder::named(root, "r6", 6);
        rec.gone(vec![BackupRel::fixed("files/b.txt")]);
        rec.finish();
        let dir = root.join(HISTORY).join("r7");
        fs::create_dir_all(dir.join("files")).unwrap();
        fs::write(dir.join("files/c.txt"), "sea").unwrap();
    }

    #[test]
    fn run_records_agree_with_whole_runs_on_all_but_copies_their_folders_hold() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        runs_of_every_kind(root);

        let whole = runs(root);
        let records = run_records(root);

        let key = |r: &Run| (r.name.clone(), r.seq, r.when, r.gone.clone(), r.finished);
        assert_eq!(
            records.iter().map(key).collect::<Vec<_>>(),
            whole.iter().map(key).collect::<Vec<_>>()
        );
        assert_eq!(whole.len(), 7);
    }

    #[test]
    fn versions_counts_the_runs_a_backup_lists() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        runs_of_every_kind(root);

        let listed = runs(root)
            .iter()
            .filter(|r| r.finished || !r.replaced.is_empty())
            .count();

        assert_eq!(versions(root), listed);
        // All but r5, which kept no copy.
        assert_eq!(listed, 6);
    }

    #[test]
    fn a_run_that_crashed_before_its_record_keeps_its_place_from_its_log() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        backup(root, "r1", 1_700_000_000, &[("files/a.txt", "one")]);
        let rec = Recorder::named(root, "r2", 1_700_000_100);
        fs::write(root.join("files/new.txt"), "new").unwrap();
        rec.added(&root.join("files/new.txt"), 3);
        std::mem::forget(rec);
        let run_dir = root.join(HISTORY).join("r2");
        let _ = fs::remove_file(run_dir.join(RUN));
        // The folder's own time says nothing reliable: here it is before r1.
        set_folder_time(
            &run_dir,
            UNIX_EPOCH + std::time::Duration::from_secs(1_600_000_000),
        );

        let runs = runs(root);

        let order: Vec<_> = runs.iter().map(|r| (r.name.as_str(), r.seq)).collect();
        assert_eq!(order, [("r1", 1), ("r2", 2)]);
        assert_eq!(runs[1].when, 1_700_000_100);
        assert_eq!(runs[1].added, [(BackupRel::fixed("files/new.txt"), 3)]);
    }

    fn set_folder_time(dir: &Path, time: std::time::SystemTime) {
        #[cfg(not(windows))]
        let folder = fs::File::open(dir);
        // Windows opens a folder only with FILE_FLAG_BACKUP_SEMANTICS, and its time only with
        // FILE_WRITE_ATTRIBUTES.
        #[cfg(windows)]
        let folder = {
            use std::os::windows::fs::OpenOptionsExt;
            fs::OpenOptions::new()
                .access_mode(0x0100)
                .custom_flags(0x0200_0000)
                .open(dir)
        };
        folder.unwrap().set_modified(time).unwrap();
    }

    #[test]
    fn runs_from_older_versions_stay_first_when_the_clock_was_set_back() {
        let run = |name: &str, when, seq| Run {
            name: name.into(),
            when,
            seq,
            ..Run::default()
        };
        let mut runs = vec![run("r3", 50, 2), run("r1", 100, 0), run("r2", 200, 1)];
        in_order(&mut runs);
        let names: Vec<_> = runs.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["r1", "r2", "r3"]);
    }

    /// Sets `key` in run `name`'s record to `value`, as a damaged or hand-edited file might.
    fn damage_run(root: &Path, name: &str, key: &str, value: serde_json::Value) {
        let path = root.join(HISTORY).join(name).join(RUN);
        let mut run: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        run[key] = value;
        fs::write(&path, run.to_string()).unwrap();
    }

    #[test]
    fn a_run_number_too_large_to_follow_is_an_error_not_a_crash() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        backup(root, "r1", 0, &[("files/a.txt", "one")]);
        damage_run(root, "r1", "seq", serde_json::json!(u64::MAX));

        let started = Recorder::start(root, "test");

        let err = started.err().expect("no run can follow the largest number");
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    }

    #[test]
    fn a_start_time_far_in_the_past_is_pruned_not_a_crash() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let day = 86_400;
        backup(root, "r1", 0, &[("files/a.txt", "one")]);
        backup(root, "r2", 100 * day, &[("files/a.txt", "two")]);
        damage_run(root, "r1", "started", serde_json::json!(i64::MIN));

        assert_eq!(prune_at(root, None, Some(1), 101 * day), Ok(1));
        assert_eq!(names(root), ["r2"]);
    }

    /// A run numbered 1 again would sort before the runs it follows, and a restore would take
    /// their copies for the latest.
    #[test]
    fn a_run_does_not_start_when_the_older_versions_cannot_be_read() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        // A file where the folder of older versions should be: listing it fails.
        fs::write(root.join(HISTORY), "").unwrap();

        assert!(Recorder::start(root, "test").is_err());
    }

    /// Copies it moves aside would be kept plain in a backup with a password.
    #[test]
    fn a_run_does_not_start_when_the_password_file_cannot_be_read() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join(crate::password::LOCK), "not json").unwrap();

        assert!(Recorder::start(root, "test").is_err());
    }

    #[test]
    fn a_run_killed_before_its_save_still_links_its_old_copies() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        backup(
            root,
            "r1",
            1,
            &[("files/a.txt", "one"), ("files/b.txt", "bee")],
        );
        let (a, b) = (root.join("files/a.txt"), root.join("files/b.txt"));
        let rec = Recorder::named(root, "r2", 2);
        rec.keep_old(&b).unwrap();
        replace(&b, "bea");
        rec.keep_old(&a).unwrap();
        replace(&a, "two");

        std::mem::forget(rec);

        let r2 = &runs(root)[1];
        let kept = r2
            .replaced
            .iter()
            .find(|r| r.path == "files/a.txt")
            .unwrap();
        assert_eq!(kept.sum.as_deref(), Some(sha256_text("one").as_str()));
        let old = file_as_of(root, Some("r1"), "files/a.txt")
            .unwrap()
            .unwrap();
        assert_eq!(fs::read_to_string(old).unwrap(), "one");
    }

    #[test]
    fn an_older_version_skips_a_file_added_just_before_a_crash() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        backup(root, "r1", 1, &[("files/a.txt", "one")]);
        let rec = Recorder::named(root, "r2", 2);
        let a = root.join("files/a.txt");
        rec.keep_old(&a).unwrap();
        replace(&a, "two");
        let new = root.join("files/new.txt");
        fs::write(&new, "new").unwrap();
        rec.added(&new, 3);

        std::mem::forget(rec);

        assert_eq!(file_as_of(root, Some("r1"), "files/new.txt"), Ok(None));
    }

    #[test]
    fn a_batch_is_on_the_drive_before_any_of_its_files_change() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        backup(root, "r1", 1, &[("files/a.txt", "one")]);
        let (a, new) = (root.join("files/a.txt"), root.join("files/new.txt"));
        let rec = Recorder::named(root, "r2", 2);
        let lines = || fs::read_to_string(root.join("history/r2/run.log")).unwrap();

        rec.expect(&[(&a, 3, false), (&new, 3, true)]);

        let before = lines();
        rec.keep_old(&a).unwrap();
        replace(&a, "two");
        fs::write(&new, "new").unwrap();
        rec.added(&new, 3);
        // The run's place first, then one line for each file.
        assert_eq!(before.lines().count(), 3);
        assert!(
            before.starts_with("{\"how\":\"test\",\"seq\":2,"),
            "{before}"
        );
        assert!(before.contains("\"files/a.txt\"") && before.contains("\"files/new.txt\""));
        assert_eq!(lines(), before);
    }

    #[test]
    fn a_batch_cut_short_by_a_crash_keeps_old_copies_and_skips_new_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        backup(root, "r1", 1, &[("files/a.txt", "one")]);
        let (a, new) = (root.join("files/a.txt"), root.join("files/new.txt"));
        let rec = Recorder::named(root, "r2", 2);
        rec.expect(&[(&a, 3, false), (&new, 3, true)]);
        rec.keep_old(&a).unwrap();
        replace(&a, "two");
        fs::write(&new, "new").unwrap();

        std::mem::forget(rec);

        let old = file_as_of(root, Some("r1"), "files/a.txt").unwrap();
        assert_eq!(
            old.map(|p| fs::read_to_string(p).unwrap()).as_deref(),
            Some("one")
        );
        assert_eq!(file_as_of(root, Some("r1"), "files/new.txt"), Ok(None));
    }

    #[test]
    fn a_copy_its_record_does_not_list_still_counts_as_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        backup(
            root,
            "r1",
            1,
            &[("files/a.txt", "one"), ("files/b.txt", "bee")],
        );
        backup(root, "r2", 2, &[("files/a.txt", "two")]);
        fs::rename(
            root.join("files/b.txt"),
            root.join("history/r2/files/b.txt"),
        )
        .unwrap();

        let r2 = &runs(root)[1];

        assert_eq!(r2.replaced.len(), 2);
        assert_eq!(r2.replaced[1].path, "files/b.txt");
        assert_eq!(r2.replaced[1].sum, None);
    }

    /// A run with every kind of entry, as a record holds it.
    fn full_run() -> Run {
        Run {
            name: "r1".into(),
            when: -5,
            seq: 7,
            how: "MTP \"quoted\" é".into(),
            added: vec![
                (BackupRel::fixed("files/a.jpg"), 3),
                (BackupRel::fixed("files/ü/b c.jpg"), u64::MAX),
            ],
            replaced: vec![
                Replaced {
                    path: BackupRel::fixed("files/c.jpg"),
                    size: 9,
                    sum: Some("ab".repeat(32)),
                },
                Replaced {
                    path: BackupRel::fixed("files/d.jpg"),
                    size: 0,
                    sum: None,
                },
            ],
            gone: vec![BackupRel::fixed("files/e.jpg")],
            finished: true,
            phone_times: true,
            bad_paths: 0,
            damaged: false,
        }
    }

    /// A record as versions before 2.1.1 wrote it: a JSON tree, printed.
    fn tree_written(run: &Run) -> String {
        let replaced: Vec<_> = run
            .replaced
            .iter()
            .map(
                |r| serde_json::json!({ "path": r.path.as_str(), "size": r.size, "sha256": r.sum }),
            )
            .collect();
        let added: Vec<_> = run
            .added
            .iter()
            .map(|(p, s)| serde_json::json!({ "path": p.as_str(), "size": s }))
            .collect();
        let v = serde_json::json!({
            "version": 1,
            "started": run.when,
            "seq": run.seq,
            "how": run.how,
            "finished": run.finished,
            "phone_times": run.phone_times,
            "added": added,
            "replaced": replaced,
            "gone": run.gone.iter().map(BackupRel::as_str).collect::<Vec<_>>(),
        });
        serde_json::to_string_pretty(&v).unwrap()
    }

    /// A record as versions before 2.1.1 read it: through a JSON tree.
    fn tree_read(name: &str, text: &str) -> Option<Run> {
        let v: serde_json::Value = serde_json::from_str(text).ok()?;
        if !v.is_object() {
            return None;
        }
        let bad = Cell::new(0);
        let safe = |p: Option<&str>| match p.and_then(BackupRel::new) {
            Some(p) => Some(p),
            None => {
                bad.set(bad.get() + 1);
                None
            }
        };
        let path = |e: &serde_json::Value| safe(e["path"].as_str());
        let list = |key: &str| v[key].as_array().cloned().unwrap_or_default();
        let mut run = Run {
            name: name.to_string(),
            when: v["started"].as_i64().unwrap_or(0),
            seq: v["seq"].as_u64().unwrap_or(0),
            how: v["how"].as_str().unwrap_or_default().to_string(),
            finished: v["finished"].as_bool().unwrap_or(false),
            phone_times: v["phone_times"].as_bool().unwrap_or(false),
            added: list("added")
                .iter()
                .filter_map(|e| Some((path(e)?, e["size"].as_u64().unwrap_or(0))))
                .collect(),
            replaced: list("replaced")
                .iter()
                .filter_map(|e| {
                    Some(Replaced {
                        path: path(e)?,
                        size: e["size"].as_u64().unwrap_or(0),
                        sum: e["sha256"].as_str().map(str::to_string),
                    })
                })
                .collect(),
            gone: list("gone")
                .iter()
                .filter_map(|e| safe(e.as_str()))
                .collect(),
            bad_paths: 0,
            damaged: false,
        };
        run.bad_paths = bad.get();
        Some(run)
    }

    #[test]
    fn a_record_is_written_byte_for_byte_as_earlier_versions_wrote_it() {
        let run = full_run();
        assert_eq!(run.to_json(), tree_written(&run));
        let empty = Run::default();
        assert_eq!(empty.to_json(), tree_written(&empty));
    }

    #[test]
    fn a_record_reads_as_earlier_versions_read_it_however_odd() {
        let texts = [
            tree_written(&full_run()),
            "{}".into(),
            "[]".into(),
            "7".into(),
            "".into(),
            "{} x".into(),
            "{\"seq\": 1".into(),
            // Values of other kinds than the app writes.
            r#"{"started": 1.5, "seq": -3, "how": 4, "finished": "yes", "phone_times": null,
                "added": {"path": "files/a"}, "replaced": "files/b", "gone": 5, "version": [1]}"#
                .into(),
            r#"{"started": 18446744073709551615, "seq": 18446744073709551615}"#.into(),
            r#"{"started": -9223372036854775808, "seq": 1e3}"#.into(),
            // Entries of every odd shape, paths outside the backup among them.
            r#"{"added": [{"path": "files/a", "size": -1}, {"path": "../x", "size": 2}, "files/b",
                [], null, {"size": 3}, {"path": 5}, {"path": "files/c", "size": 2.0,
                "extra": {"deep": [1, {"x": null}]}}],
                "replaced": [{"path": "files/d", "sha256": 5}, {"path": "files/e", "sha256": null},
                {"path": "/abs", "sha256": "ab"}, {"path": "files/f", "sha256": "ab", "size": 1}],
                "gone": ["files/g", 1, null, "", "files/../h", {"path": "files/i"}]}"#
                .into(),
            // A key given twice takes its last value, an entry's keys too.
            r#"{"seq": 1, "seq": 2, "added": [], "added": [{"path": "files/a", "path": "files/b",
                "size": 1, "size": "x"}], "how": "a", "how": null}"#
                .into(),
            "{\"how\": \"\\u00e9\\n\\\"\", \"gone\": [\"files/\\u00fc\"]}".into(),
        ];
        for text in texts {
            assert_eq!(Run::from_json("r", &text), tree_read("r", &text), "{text}");
        }
    }

    #[test]
    fn a_run_writes_its_record_once_at_its_end_and_its_log_meanwhile() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        backup(root, "r1", 1, &[("files/a.txt", "one")]);
        let a = root.join("files/a.txt");
        let rec = Recorder::named(root, "r2", 2);
        rec.keep_old(&a).unwrap();
        replace(&a, "two");
        fs::write(root.join("files/b.txt"), "bee").unwrap();
        rec.added(&root.join("files/b.txt"), 3);

        let record = root.join("history/r2/run.json");
        assert!(!record.exists(), "the record was written before the end");
        // Read meanwhile, the run is what its log says.
        let r2 = &runs(root)[1];
        assert_eq!((r2.seq, r2.added.len(), r2.replaced.len()), (2, 1, 1));

        assert_eq!(rec.finish(), None);
        assert!(record.exists());
        assert!(!root.join("history/r2/run.log").exists());
        assert_eq!(runs(root)[1], {
            let mut r2 = r2.clone();
            r2.finished = true;
            r2
        });
    }

    #[test]
    fn a_run_whose_log_cannot_be_written_saves_its_record_as_it_goes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("files")).unwrap();
        // A folder where the log goes: it cannot be opened as a file.
        fs::create_dir_all(root.join("history/r1/run.log")).unwrap();
        let rec = Recorder::named(root, "r1", 1);
        fs::write(root.join("files/a.txt"), "one").unwrap();

        rec.added(&root.join("files/a.txt"), 3);

        let saved = fs::read_to_string(root.join("history/r1/run.json")).unwrap();
        let run = Run::from_json("r1", &saved).unwrap();
        assert_eq!(run.added, [(BackupRel::fixed("files/a.txt"), 3)]);
        assert!(rec.finish().is_some());
    }

    #[test]
    fn a_new_run_follows_a_run_numbered_only_in_its_log() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        backup(root, "r1", 1, &[("files/a.txt", "one")]);
        let crashed = Recorder::named(root, "r2", 1);
        // Numbered past r1, as a run started after many others would be.
        crashed.run.borrow_mut().seq = 9;
        fs::write(root.join("files/b.txt"), "bee").unwrap();
        crashed.added(&root.join("files/b.txt"), 3);
        std::mem::forget(crashed);

        let next = Recorder::named(root, "r3", 3);

        assert_eq!(next.run.borrow().seq, 10);
    }

    #[test]
    fn a_failed_history_save_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("files")).unwrap();
        let rec = Recorder::named(root, "r1", 1);
        fs::create_dir_all(root.join("history")).unwrap();
        fs::write(
            root.join("history/r1"),
            "a file where the run's folder goes",
        )
        .unwrap();
        fs::write(root.join("files/a.txt"), "one").unwrap();
        rec.added(&root.join("files/a.txt"), 3);

        let said = rec.finish();

        assert!(
            said.as_deref().is_some_and(
                |s| s.starts_with("The record of this backup's changes could not be saved")
            ),
            "{said:?}"
        );
    }

    #[test]
    fn a_finished_run_leaves_no_log() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        backup(root, "r1", 1, &[("files/a.txt", "one")]);

        backup(root, "r2", 2, &[("files/a.txt", "two")]);

        assert!(!root.join("history/r2").join(LOG).exists());
        assert!(root.join("history/r2").join(RUN).exists());
    }

    #[test]
    fn a_run_that_changed_nothing_leaves_nothing_stopped_or_finished() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        set_password(root, "pw", Scope::Data).unwrap();
        backup(root, "r1", 1, &[("files/a.txt", "one")]);
        let kept = runs(root);
        let written = opened_under(root);
        let sigs = || fs::read(root.join(crate::password::SIGNED_LISTS)).unwrap();
        let signed = sigs();

        drop(Recorder::start(root, "test").unwrap());
        assert_eq!(Recorder::start(root, "test").unwrap().finish(), None);

        assert_eq!(runs(root), kept);
        assert_eq!(fs::read_dir(root.join(HISTORY)).unwrap().count(), 1);
        assert_eq!(opened_under(root), written, "nothing is written");
        assert!(sigs() == signed);
        forget(root);
    }

    /// A run that announced a file and kept a copy, and then put the copy back.
    fn undone_run(root: &Path, name: &str) -> Recorder {
        let a = root.join("files/a.txt");
        let rec = Recorder::named(root, name, 2);
        rec.expect(&[(&a, 3, false), (&root.join("files/never.txt"), 3, true)]);
        rec.keep_old(&a).unwrap();
        rec.put_back(&a).unwrap();
        rec
    }

    #[test]
    fn a_run_that_put_back_all_it_changed_goes_with_its_log_and_empty_folders() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        backup(root, "r1", 1, &[("files/a.txt", "one")]);

        let rec = undone_run(root, "r2");
        assert!(root.join("history/r2").join(LOG).exists());
        assert_eq!(rec.finish(), None);

        assert!(!root.join("history/r2").exists());
        assert_eq!(names(root), ["r1"]);
        // The first backup of all, when it changed nothing: no history either.
        let first = tempfile::tempdir().unwrap();
        fs::create_dir_all(first.path().join("files")).unwrap();
        fs::write(first.path().join("files/a.txt"), "one").unwrap();
        undone_run(first.path(), "r1").finish();
        assert!(!first.path().join(HISTORY).exists());
    }

    #[test]
    fn a_run_folder_that_holds_any_copy_stays_and_is_listed() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        backup(root, "r1", 1, &[("files/a.txt", "one")]);
        let rec = undone_run(root, "r2");
        fs::write(root.join("history/r2/files/b.txt"), "a copy").unwrap();

        rec.finish();

        assert_eq!(names(root), ["r1", "r2"]);
        assert_eq!(runs(root)[1].replaced[0].path, *"files/b.txt");
        assert!(root.join("history/r2").join(RUN).exists());
    }

    #[test]
    fn an_empty_run_cut_off_while_it_goes_changes_no_version() {
        for after in [After::Works, After::Fails] {
            for n in 0.. {
                let dir = tempfile::tempdir().unwrap();
                let root = dir.path();
                backup(root, "r1", 1, &[("files/a.txt", "one")]);
                let rec = undone_run(root, "r2");

                let (_, cut) = cut_off(n, after, || rec.finish());

                let at = format!("step {n}, {after:?}");
                let one = file_as_of(root, Some("r1"), "files/a.txt")
                    .unwrap()
                    .unwrap();
                assert_eq!(fs::read_to_string(one).unwrap(), "one", "{at}");
                assert!(
                    runs(root).iter().skip(1).all(|r| r.replaced.is_empty()),
                    "{at}"
                );
                if !cut {
                    assert!(n > 0);
                    break;
                }
            }
        }
    }

    /// A finished run that changed nothing, as older versions of the app left one.
    fn empty_run_of_before(root: &Path, name: &str, when: i64, seq: u64) {
        let run = Run {
            name: name.into(),
            when,
            seq,
            finished: true,
            ..Run::default()
        };
        let dir = root.join(HISTORY).join(name);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(RUN), run.to_json()).unwrap();
    }

    #[test]
    fn ten_backups_that_changed_nothing_push_no_version_out() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        three_runs(root);
        for n in 4..14 {
            empty_run_of_before(root, &format!("r{n}"), n, n as u64);
        }
        for _ in 0..10 {
            Recorder::start(root, "test").unwrap().finish();
            assert_eq!(prune(root, Some(3), None), Ok(0));
        }
        let old = file_as_of(root, Some("r1"), "files/a.txt")
            .unwrap()
            .unwrap();
        assert_eq!(fs::read_to_string(old).unwrap(), "one");

        // One too many goes, and still by the versions that changed something.
        assert_eq!(prune(root, Some(2), None), Ok(1));
        assert_eq!(names(root)[..2], ["r2", "r3"]);
        assert_eq!(prune(root, Some(1), None), Ok(1));
        assert_eq!(names(root)[0], "r3");
    }

    #[test]
    fn age_keeps_the_newest_version_that_changed_something() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        three_runs(root);
        empty_run_of_before(root, "r4", 500 * DAY, 4);

        assert_eq!(prune_at(root, None, Some(1), 501 * DAY), Ok(2));

        assert_eq!(names(root), ["r3", "r4"]);
    }

    /// The note that every copy carries the phone's time decides how the next File transfer
    /// backup compares files, so an empty run still leaves it when the newest run kept has none.
    #[test]
    fn an_empty_run_still_notes_phone_times_once() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        backup(root, "r1", 1, &[("files/a.txt", "one")]);
        for name in ["r2", "r3"] {
            let rec = Recorder::named(root, name, 2);
            rec.phone_times();
            rec.finish();
        }

        assert_eq!(names(root), ["r1", "r2"]);
        assert!(runs(root)[1].phone_times);
    }

    #[test]
    fn runs_keep_their_order_when_the_clock_was_set_back() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        backup(root, "b-first", 300, &[("files/a.txt", "one")]);
        backup(root, "a-second", 200, &[("files/a.txt", "two")]);
        backup(root, "c-third", 100, &[("files/a.txt", "three")]);

        assert_eq!(names(root), ["b-first", "a-second", "c-third"]);
        let text =
            |v| fs::read_to_string(file_as_of(root, Some(v), "files/a.txt").unwrap().unwrap());
        assert_eq!(text("b-first").unwrap(), "one");
        assert_eq!(text("a-second").unwrap(), "two");
    }

    #[test]
    fn runs_from_older_versions_go_first_in_time_order() {
        let mut runs = vec![
            Run {
                name: "new".into(),
                when: 10,
                seq: 1,
                ..Run::default()
            },
            Run {
                name: "old-2".into(),
                when: 5,
                ..Run::default()
            },
            Run {
                name: "old-1".into(),
                when: 1,
                ..Run::default()
            },
        ];
        in_order(&mut runs);
        let names: Vec<_> = runs.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["old-1", "old-2", "new"]);
    }

    #[test]
    fn pruning_never_moves_a_run_with_a_damaged_record_past_another() {
        // The clock was set back after r1, and r3's record is damaged: the clock alone places
        // it, between r1 and r2 as they now stand, and without r1 it would come after r2.
        let run = |name: &str, when, seq, damaged| Run {
            name: name.into(),
            when,
            seq,
            damaged,
            added: vec![(BackupRel::fixed("files/a.txt"), 1)],
            ..Run::default()
        };
        let mut runs = [
            run("r1", 10, 1, false),
            run("r2", 1, 2, false),
            run("r3", 5, 0, true),
        ];
        in_order(&mut runs);
        assert_eq!(runs.each_ref().map(|r| r.name.as_str()), ["r1", "r3", "r2"]);

        assert_eq!(to_prune(&runs, Some(2), None, 20), 0);
        assert_eq!(to_prune(&runs, Some(1), None, 20), 2);
    }

    #[test]
    fn prunes_oldest_runs_by_count() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        three_runs(root);
        assert_eq!(prune(root, Some(2), None), Ok(1));
        assert_eq!(names(root), ["r2", "r3"]);
        assert_eq!(
            fs::read_to_string(root.join("files/a.txt")).unwrap(),
            "three"
        );
    }

    #[cfg_attr(
        as_root,
        ignore = "root deletes from any folder, so none can be made to refuse a delete"
    )]
    #[test]
    fn a_prune_that_fails_part_way_leaves_no_half_run() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let files = [("files/a.txt", "one"), ("files/b.txt", "bee")];
        backup(root, "r1", 1, &files);
        backup(
            root,
            "r2",
            2,
            &[("files/a.txt", "two"), ("files/b.txt", "be")],
        );
        backup(root, "r3", 3, &[("files/a.txt", "three")]);
        let listed = |runs: Vec<Run>| -> Vec<(String, Vec<String>)> {
            let mut runs: Vec<_> = runs
                .into_iter()
                .map(|r| {
                    let mut kept: Vec<String> =
                        r.replaced.iter().map(|k| k.path.to_string()).collect();
                    kept.sort();
                    (r.name, kept)
                })
                .collect();
            runs.sort();
            runs
        };
        let before = listed(runs(root));
        // One copy in r2 cannot be deleted: held open on Windows, its folder read-only elsewhere.
        let held = root.join("history/r2/files/b.txt");
        #[cfg(windows)]
        let _hold = {
            use std::os::windows::fs::OpenOptionsExt;
            fs::OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(&held)
                .unwrap()
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let folder = held.parent().unwrap();
            fs::set_permissions(folder, fs::Permissions::from_mode(0o555)).unwrap();
        }

        assert!(prune(root, Some(1), None).is_err());

        // Each run left is listed as it was, never with part of its copies gone.
        let after = listed(runs(root));
        assert!(
            after.iter().all(|run| before.contains(run)),
            "{before:?}\n{after:?}"
        );
        assert!(after.iter().any(|(name, _)| name == "r3"));
        // And every copy it lists is still there.
        for (name, kept) in &after {
            for path in kept {
                let copy = root.join("history").join(name).join(path);
                assert!(copy.exists(), "{name} lists {path}, which is gone");
            }
        }
    }

    #[test]
    fn a_pruned_run_leaves_no_signature_behind() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        set_password(root, "pw", Scope::Data).unwrap();
        three_runs(root);
        let sigs = || fs::read_to_string(root.join(crate::password::SIGNED_LISTS)).unwrap();
        assert!(sigs().contains("  history/r1/run.json\n"));

        assert_eq!(prune(root, Some(2), None), Ok(1));

        assert!(!sigs().contains("history/r1/"), "{}", sigs());
        assert!(sigs().contains("  history/r2/run.json\n"));
    }

    #[test]
    fn a_prune_whose_signature_cannot_be_saved_still_removes_the_version_and_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        set_password(root, "pw", Scope::Data).unwrap();
        three_runs(root);
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                crate::disk::fail_writes_at(None);
            }
        }
        let _reset = Reset;
        crate::disk::fail_writes_at(Some(crate::disk::WriteStep::Write));

        let said = prune(root, Some(2), None).unwrap_err();

        assert!(said.contains("older version r1 was removed"), "{said}");
        assert!(said.contains("could not be updated"), "{said}");
        assert_eq!(names(root), ["r2", "r3"]);
        let left: Vec<_> = fs::read_dir(root.join("history"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(left.len(), 2, "{left:?}");
        assert!(!left.iter().any(|n| n.contains("pruning")), "{left:?}");
        let sigs = fs::read_to_string(root.join(crate::password::SIGNED_LISTS)).unwrap();
        assert!(sigs.contains("history/r1/run.json"), "{sigs}");
        assert!(sigs.contains("history/r2/run.json"), "{sigs}");
        assert!(sigs.contains("history/r3/run.json"), "{sigs}");
    }

    /// Each different state of the signature file of `root` that a step of `job` finds, and what
    /// it is at the end: one more than the times it was saved.
    fn sig_states(root: &Path, job: impl FnOnce()) -> usize {
        let states = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let (seen, at) = (states.clone(), root.join(crate::password::SIGNED_LISTS));
        let look = move || {
            let now = fs::read(&at).unwrap();
            if seen.borrow().last() != Some(&now) {
                seen.borrow_mut().push(now);
            }
        };
        crate::disk::at_each_step(look.clone(), job);
        look();
        states.borrow().len()
    }

    #[test]
    fn a_prune_of_several_runs_saves_the_signatures_once() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        set_password(root, "pw", Scope::Data).unwrap();
        three_runs(root);

        let states = sig_states(root, || assert_eq!(prune(root, Some(1), None), Ok(2)));

        assert_eq!(states, 2);
        assert_eq!(names(root), ["r3"]);
        forget(root);
    }

    /// What a prune cut off anywhere must leave, and the next prune after it.
    fn pruned_then_pruned_again(root: &Path, at: &str) {
        let sigs = || fs::read_to_string(root.join(crate::password::SIGNED_LISTS)).unwrap();
        for name in names(root) {
            assert!(!record_changed(root, &name), "{at}: {name}");
        }
        assert_eq!(names(root).last().map(String::as_str), Some("r3"), "{at}");

        let again = prune(root, Some(1), None);

        assert!(again.is_ok(), "{at}: {again:?}");
        assert_eq!(names(root), ["r3"], "{at}");
        assert!(!record_changed(root, "r3"), "{at}");
        let left: Vec<_> = fs::read_dir(root.join(HISTORY)).unwrap().collect();
        assert_eq!(left.len(), 1, "{at}: {left:?}");
        for gone in ["history/r1/", "history/r2/"] {
            assert!(!sigs().contains(gone), "{at}: {}", sigs());
        }
        forget(root);
    }

    #[test]
    fn a_prune_cut_off_at_any_step_leaves_no_signature_after_the_next() {
        for n in 0.. {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            set_password(root, "pw", Scope::Data).unwrap();
            three_runs(root);

            let (said, cut) = cut_off(n, After::Works, || prune(root, Some(1), None));

            assert_eq!(said.is_err(), cut, "{n}: {said:?}");
            // When only the signatures could not be saved, the runs are gone: only their lines
            // stay, which match no list, and the prune says so.
            if names(root) != ["r3"] || !cut {
                pruned_then_pruned_again(root, &format!("step {n}"));
            }
            if !cut {
                break;
            }
        }
    }

    #[test]
    fn a_prune_killed_at_any_step_leaves_no_signature_after_the_next() {
        let killable = Killable::new(
            "library::history::tests::a_prune_killed_at_any_step_leaves_no_signature_after_the_next",
            |root| {
                crate::password::unlock(root, "pw").unwrap();
                prune(root, Some(1), None).unwrap();
            },
        );
        for n in 0.. {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            set_password(root, "pw", Scope::Data).unwrap();
            three_runs(root);

            let killed = killable.run(n, root);

            pruned_then_pruned_again(root, &format!("step {n}"));
            if !killed {
                break;
            }
        }
    }

    /// A run that took the name of one whose prune was cut off keeps its own signature.
    #[test]
    fn the_rest_of_an_older_prune_takes_no_signature_of_a_run_with_its_name() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        set_password(root, "pw", Scope::Data).unwrap();
        three_runs(root);
        let left = crate::disk::staging_path(&root.join(HISTORY), "pruning-r3");
        fs::create_dir(&left).unwrap();

        assert_eq!(prune(root, Some(3), None), Ok(0));

        assert!(!left.exists());
        assert!(!record_changed(root, "r3"));
        forget(root);
    }

    #[test]
    fn new_names_in_every_run_save_the_signatures_twice_not_once_for_each_run() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        set_password(root, "pw", Scope::Data).unwrap();
        three_runs(root);
        let renamed = |_: &Path, p: &str| format!("{p}.new");

        let states = sig_states(root, || {
            rename_in_runs(root, &renamed, &HashMap::new()).unwrap();
        });

        assert_eq!(states, 3);
        for name in ["r1", "r2", "r3"] {
            assert!(!record_changed(root, name), "{name}");
        }
        let sigs = fs::read_to_string(root.join(crate::password::SIGNED_LISTS)).unwrap();
        assert_eq!(sigs.matches("history/").count(), 3, "{sigs}");
        forget(root);
    }

    #[test]
    fn new_names_cut_off_at_any_step_leave_no_run_changed() {
        for after in [After::Works, After::Fails] {
            for n in 0.. {
                let dir = tempfile::tempdir().unwrap();
                let root = dir.path();
                set_password(root, "pw", Scope::Data).unwrap();
                three_runs(root);
                let rename = |new: &'static str| {
                    let named = move |_: &Path, p: &str| match p.ends_with(new) {
                        true => p.to_string(),
                        false => format!("{p}{new}"),
                    };
                    rename_in_runs(root, &named, &HashMap::new())
                };

                let (said, cut) = cut_off(n, after, || rename(".new"));

                for name in ["r1", "r2", "r3"] {
                    assert!(
                        !record_changed(root, name),
                        "{after:?} {n} {name}: {said:?}"
                    );
                }
                rename(".new").unwrap();
                for run in runs(root) {
                    assert!(!record_changed(root, &run.name), "{after:?} {n}");
                    assert!(run.added.iter().all(|(p, _)| p.ends_with(".new")));
                }
                forget(root);
                if !cut {
                    break;
                }
            }
        }
    }

    #[test]
    fn pruning_by_age_keeps_the_newest_run() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        three_runs(root);
        // Every run here started in 1970, far over a month ago.
        assert_eq!(prune(root, None, Some(1)), Ok(2));
        assert_eq!(names(root), ["r3"]);
        assert_eq!(
            fs::read_to_string(root.join("files/a.txt")).unwrap(),
            "three"
        );
    }

    #[test]
    fn pruning_by_age_waits_while_the_clock_is_behind_the_newest_run() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let day = 86_400;
        backup(root, "r1", 0, &[("files/a.txt", "one")]);
        backup(root, "r2", 400 * day, &[("files/a.txt", "two")]);
        backup(root, "r3", 500 * day, &[("files/a.txt", "three")]);

        assert_eq!(prune_at(root, None, Some(1), 300 * day), Ok(0));
        assert_eq!(prune_at(root, None, Some(1), 501 * day), Ok(2));
        assert_eq!(names(root), ["r3"]);
    }

    /// A middle run that looks old (the clock was wrong when it ran) stays while an older run
    /// does not look old: deleting it would make the older version show the wrong copy.
    #[test]
    fn pruning_by_age_never_removes_a_middle_run() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let day = 86_400;
        backup(root, "r1", 290 * day, &[("files/a.txt", "one")]);
        backup(root, "r2", 0, &[("files/a.txt", "two")]);
        backup(root, "r3", 300 * day, &[("files/a.txt", "three")]);

        assert_eq!(prune_at(root, None, Some(1), 301 * day), Ok(0));
        assert_eq!(names(root), ["r1", "r2", "r3"]);
        let text = fs::read_to_string(
            file_as_of(root, Some("r1"), "files/a.txt")
                .unwrap()
                .unwrap(),
        );
        assert_eq!(text.unwrap(), "one");
    }

    #[test]
    fn pruning_by_count_and_age_together_removes_either() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let day = 86_400;
        backup(root, "r1", 0, &[("files/a.txt", "one")]);
        backup(root, "r2", 100 * day, &[("files/a.txt", "two")]);
        backup(root, "r3", 200 * day, &[("files/a.txt", "three")]);
        backup(root, "r4", 201 * day, &[("files/a.txt", "four")]);

        // Count leaves three (drops r1); age drops r2, over a month older than day 202.
        assert_eq!(prune_at(root, Some(3), Some(1), 202 * day), Ok(2));
        assert_eq!(names(root), ["r3", "r4"]);
    }

    #[test]
    fn renaming_in_runs_follows_new_names_and_sums() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        backup(root, "r1", 1, &[("files/a.txt", "one")]);
        backup(root, "r2", 2, &[("files/a.txt", "two")]);
        let kept = root.join("history/r2/files/a.txt.pbenc");
        fs::rename(root.join("history/r2/files/a.txt"), &kept).unwrap();
        let fresh = HashMap::from([(kept, "f00d".to_string())]);
        let sealed = |_: &Path, p: &str| format!("{}.pbenc", plain_rel(p));

        rename_in_runs(root, &sealed, &fresh).unwrap();

        let runs = runs(root);
        assert_eq!(runs[0].added[0].0, "files/a.txt.pbenc");
        assert_eq!(runs[1].replaced[0].path, "files/a.txt.pbenc");
        assert_eq!(runs[1].replaced[0].sum.as_deref(), Some("f00d"));
    }

    #[test]
    fn checks_history_copies() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        backup(
            root,
            "r1",
            1,
            &[("files/a.txt", "one"), ("files/b.txt", "bee")],
        );
        backup(
            root,
            "r2",
            2,
            &[("files/a.txt", "two"), ("files/b.txt", "bea")],
        );
        assert_eq!(verify_history(root, &|_| {}).checked, 2);
        fs::write(root.join("history/r2/files/a.txt"), "ONE").unwrap();
        fs::remove_file(root.join("history/r2/files/b.txt")).unwrap();
        let HistoryCheck { checked, lines, .. } = verify_history(root, &|_| {});
        assert_eq!(checked, 1);
        assert_eq!(lines.len(), 2);
        assert!(lines[0].contains("1 file changed") && lines[0].contains("files/a.txt"));
        assert!(lines[1].contains("missing") && lines[1].contains("files/b.txt"));
    }

    #[test]
    fn copies_checked_side_by_side_are_still_told_a_version_at_a_time() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let names: Vec<String> = (0..30).map(|i| format!("files/{i:02}.txt")).collect();
        for (n, run) in ["r1", "r2", "r3", "r4"].iter().enumerate() {
            let files: Vec<(&str, String)> = names
                .iter()
                .map(|p| (p.as_str(), format!("{run} {p}")))
                .collect();
            let files: Vec<(&str, &str)> = files.iter().map(|(p, t)| (*p, t.as_str())).collect();
            backup(root, run, n as i64 + 1, &files);
        }
        fs::write(root.join("history/r2/files/07.txt"), "changed").unwrap();
        fs::remove_file(root.join("history/r3/files/03.txt")).unwrap();
        fs::write(root.join("history/r4/files/29.txt"), "changed").unwrap();

        let HistoryCheck { checked, lines, .. } = verify_history(root, &|_| {});

        assert_eq!(checked, 3 * 30 - 1);
        assert_eq!(lines.len(), 3, "{lines:?}");
        assert!(lines[0].contains("changed") && lines[0].contains("files/07.txt"));
        assert!(lines[1].contains("missing") && lines[1].contains("files/03.txt"));
        assert!(lines[2].contains("changed") && lines[2].contains("files/29.txt"));
    }

    #[cfg(unix)]
    #[test]
    fn a_history_copy_reached_through_a_link_is_not_read() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        backup(root, "r1", 1, &[("files/a.txt", "one")]);
        backup(root, "r2", 2, &[("files/a.txt", "two")]);
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("a.txt"), "one").unwrap();
        fs::remove_dir_all(root.join("history/r2/files")).unwrap();
        std::os::unix::fs::symlink(outside.path(), root.join("history/r2/files")).unwrap();

        let HistoryCheck { checked, lines, .. } = verify_history(root, &|_| {});

        assert_eq!(checked, 0);
        assert!(lines[0].contains("1 file could not be read"), "{lines:?}");
    }

    #[test]
    fn unsafe_paths_in_run_json_are_ignored_and_counted() {
        let text = r#"{"added": [{"path": "files/a.txt"}, {"path": "../x"}, {"size": 3}],
            "replaced": [{"path": "/etc/passwd"}, {"path": "files/b.txt"}],
            "gone": ["files/c.txt", "C:/x", "files/../../y"]}"#;

        let run = Run::from_json("r1", text).unwrap();

        assert_eq!(run.added, [(BackupRel::fixed("files/a.txt"), 0)]);
        assert_eq!(run.replaced.len(), 1);
        assert_eq!(run.gone, ["files/c.txt"]);
        assert_eq!(run.bad_paths, 5);
    }

    #[test]
    fn verify_names_a_run_record_with_unsafe_paths() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("history/r1")).unwrap();
        let record = r#"{"seq": 1, "replaced": [{"path": "../../secret", "sha256": "00"}]}"#;
        fs::write(root.join("history/r1/run.json"), record).unwrap();

        let lines = verify_history(root, &|_| {}).lines;

        assert_eq!(
            lines,
            [
                "Version r1: its record lists 1 file that would lead outside the backup, so it was left out."
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_link_inside_history_is_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        backup(root, "r1", 1, &[("files/a.txt", "one")]);
        backup(root, "r2", 2, &[("files/a.txt", "two")]);
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("a.txt.pbenc"), "elsewhere").unwrap();
        fs::remove_dir_all(root.join("history/r2/files")).unwrap();
        std::os::unix::fs::symlink(outside.path(), root.join("history/r2/files")).unwrap();
        let sealed = |_: &Path, p: &str| format!("{}.pbenc", plain_rel(p));

        rename_in_runs(root, &sealed, &HashMap::new()).unwrap();

        assert_eq!(runs(root)[1].replaced[0].sum, None);
        assert_eq!(file_as_of(root, Some("r1"), "files/a.txt"), Ok(None));
    }

    #[test]
    fn verify_names_a_damaged_record_and_a_history_it_cannot_read() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        backup(root, "r1", 1, &[("files/a.txt", "one")]);
        backup(root, "r2", 2, &[("files/a.txt", "two")]);
        fs::write(root.join("history/r2/run.json"), "{\"seq\": 2, \"rep").unwrap();

        let lines = verify_history(root, &|_| {}).lines;
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].contains("history/r2/run.json) is damaged"));

        // A history folder that cannot be listed is said, not taken as no history at all.
        fs::remove_dir_all(root.join(HISTORY)).unwrap();
        fs::write(root.join(HISTORY), "not a folder").unwrap();
        let lines = verify_history(root, &|_| {}).lines;
        assert_eq!(lines.len(), 1);
        assert!(lines[0].starts_with("The older versions of this backup could not be read"));
        let sealed = |_: &Path, p: &str| format!("{}.pbenc", plain_rel(p));
        assert!(rename_in_runs(root, &sealed, &HashMap::new()).is_err());
    }

    #[test]
    fn a_damaged_run_json_is_kept_aside_not_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        backup(root, "r1", 1, &[("files/a.txt", "one")]);
        backup(root, "r2", 2, &[("files/a.txt", "two")]);
        fs::write(
            root.join("history/r2/run.json"),
            "{\"seq\": 2, \"replaced\": [",
        )
        .unwrap();
        let sealed = |_: &Path, p: &str| format!("{}.pbenc", plain_rel(p));

        rename_in_runs(root, &sealed, &HashMap::new()).unwrap();

        assert_eq!(
            fs::read_to_string(root.join("history/r2/run.json.damaged")).unwrap(),
            "{\"seq\": 2, \"replaced\": ["
        );
    }

    #[test]
    fn renaming_never_invents_a_sum_for_an_unchecked_copy() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("history/r1/files")).unwrap();
        let sealed_copy = root.join("history/r1/files/a.txt.pbenc");
        fs::write(&sealed_copy, "sealed").unwrap();
        let sealed = |_: &Path, p: &str| format!("{}.pbenc", plain_rel(p));
        let fresh = HashMap::from([(sealed_copy, "00".to_string())]);

        rename_in_runs(root, &sealed, &fresh).unwrap();

        assert_eq!(runs(root)[0].replaced[0].sum, None);
    }

    #[cfg(unix)]
    #[cfg_attr(
        as_root,
        ignore = "root reads any file or folder, so none can be made unreadable"
    )]
    #[test]
    fn an_unreadable_history_folder_is_an_error_for_versions() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        three_runs(root);
        let history = root.join(HISTORY);
        fs::set_permissions(&history, fs::Permissions::from_mode(0o000)).unwrap();
        assert!(
            fs::read_dir(&history).is_err(),
            "this user reads any folder, as root does, so the test cannot run"
        );

        let found = as_of(root, "r1").map(|_| ());

        fs::set_permissions(&history, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(
            found.is_err_and(
                |e| e.starts_with("The older versions of this backup could not be read")
            ),
        );
    }

    #[test]
    fn history_copies_without_a_sum_are_reported_as_unchecked() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("history/r1/files")).unwrap();
        fs::write(root.join("history/r1/files/a.txt"), "old").unwrap();

        let found = verify_history(root, &|_| {});

        assert_eq!(
            found,
            HistoryCheck {
                checked: 0,
                no_sum: 1,
                lines: Vec::new()
            }
        );
    }

    #[test]
    fn lists_files_gone_from_the_phone() {
        let root = PathBuf::from("root");
        let sums: BTreeMap<BackupRel, String> = [
            "files/a",
            "files/b",
            "apps/x/base.apk",
            "data/sms.txt",
            "filesy/c",
        ]
        .iter()
        .map(|p| (BackupRel::new(p).unwrap(), String::new()))
        .collect();
        let listed: HashSet<PathBuf> = [root.join("files").join("a")].into();
        assert_eq!(
            gone_from(&root, &sums, &["files".into()], &listed),
            ["files/b"]
        );
    }

    #[test]
    fn a_name_changed_only_in_case_is_not_gone_where_case_does_not_count() {
        let root = PathBuf::from("root");
        let sums: BTreeMap<BackupRel, String> =
            [(BackupRel::fixed("files/IMG.JPG"), String::new())].into();
        let listed: HashSet<PathBuf> = [root.join("files").join("img.jpg")].into();
        let tops = ["files".to_string()];
        assert!(gone_from_with(&root, &sums, &tops, &listed, true).is_empty());
        assert_eq!(
            gone_from_with(&root, &sums, &tops, &listed, false),
            ["files/IMG.JPG"]
        );
    }

    #[test]
    fn a_replaced_file_is_never_missing_from_the_latest_folder() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        backup(root, "r1", 1, &[("files/a.txt", "one")]);
        let latest = root.join("files/a.txt");
        let rec = Recorder::named(root, "r2", 2);

        rec.keep_old(&latest).unwrap();
        {
            let mut failed = Staged::new(&latest).unwrap();
            std::io::Write::write_all(failed.file().unwrap(), b"two").unwrap();
        }
        rec.finish();

        assert_eq!(fs::read_to_string(&latest).unwrap(), "one");
        assert_eq!(
            fs::read_to_string(root.join("history/r2/files/a.txt")).unwrap(),
            "one"
        );
    }

    #[test]
    fn a_new_copy_renamed_in_leaves_the_old_one_in_history() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        backup(root, "r1", 1, &[("files/a.txt", "one")]);

        backup(root, "r2", 2, &[("files/a.txt", "two")]);

        assert_eq!(*read_text(&root.join("files/a.txt")).unwrap(), "two");
        assert_eq!(
            fs::read_to_string(root.join("history/r2/files/a.txt")).unwrap(),
            "one"
        );
    }

    /// A new picture takes an older one's name in other capitals. With `named_stay` false the
    /// older copy moves into history before the rename, so the folder holds only the new name;
    /// with it true (Windows) it stays until the rename, and the folder still holds only the new
    /// name. Staying is tried on Windows alone: elsewhere the new copy would get the older name on a
    /// drive that ignores capitals, and be a second file on one that does not.
    #[test]
    fn a_new_name_takes_the_place_of_an_older_one_in_other_capitals() {
        for named_stay in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            if named_stay && !cfg!(windows) {
                continue;
            }
            let folder = root.join("files");
            fs::create_dir_all(&folder).unwrap();
            let old = folder.join("IMG.JPG");
            fs::write(&old, "old").unwrap();
            let new = folder.join("img.jpg");
            let rec = Recorder::named(root, "r2", 2);
            let mut staged = Staged::new(&new).unwrap();
            std::io::Write::write_all(staged.file().unwrap(), b"new").unwrap();

            let done = rec.replace_named(&new, None, &[&old], named_stay, || {
                let there = fs::read_dir(&folder)
                    .unwrap()
                    .any(|e| e.unwrap().file_name().to_string_lossy() == "IMG.JPG");
                assert_eq!(
                    there, named_stay,
                    "the older name in the folder before the rename"
                );
                staged.commit()
            });
            assert!(done.is_ok(), "{done:?}");
            rec.finish();

            let mut names: Vec<String> = fs::read_dir(&folder)
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            assert_eq!(names, ["img.jpg"], "named_stay: {named_stay}");
            assert_eq!(fs::read_to_string(folder.join("img.jpg")).unwrap(), "new");
            let history = root.join("history/r2/files");
            let mut kept: Vec<String> = fs::read_dir(&history)
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            kept.sort();
            assert_eq!(kept, ["IMG.JPG"], "named_stay: {named_stay}");
            assert_eq!(fs::read_to_string(history.join("IMG.JPG")).unwrap(), "old");
            let runs = runs(root);
            assert_eq!(runs.len(), 1, "named_stay: {named_stay}");
            let listed: Vec<&str> = runs[0].replaced.iter().map(|r| r.path.as_str()).collect();
            assert_eq!(listed, ["files/IMG.JPG"], "named_stay: {named_stay}");
        }
    }

    /// A new copy that cannot take its older one's place after the older one moved into history
    /// leaves the older copy back under its old name, with nothing in history and nothing listed.
    #[test]
    fn an_older_name_moved_for_a_new_copy_comes_back_when_the_new_one_cannot_take_its_place() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let folder = root.join("files");
        fs::create_dir_all(&folder).unwrap();
        let old = folder.join("IMG.JPG");
        fs::write(&old, "old").unwrap();
        let new = folder.join("img.jpg");
        let rec = Recorder::named(root, "r2", 2);

        let done = rec.replace_named(&new, None, &[&old], false, || {
            Err(std::io::Error::other(
                "the new copy could not take its place",
            ))
        });
        assert!(done.is_err());
        rec.finish();

        let names: Vec<String> = fs::read_dir(&folder)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["IMG.JPG"]);
        assert_eq!(fs::read_to_string(&old).unwrap(), "old");
        assert!(!root.join("history/r2/files/IMG.JPG").exists());
        assert!(!root.join("history/r2/files/img.jpg").exists());
        let runs = runs(root);
        assert!(runs.iter().all(|r| r.replaced.is_empty()), "{runs:?}");
    }

    #[test]
    fn a_drive_without_hard_links_gets_a_whole_copy_in_history() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        backup(root, "r1", 1, &[("files/a.txt", "one")]);
        let latest = root.join("files/a.txt");
        let when = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
        fs::File::options()
            .write(true)
            .open(&latest)
            .unwrap()
            .set_modified(when)
            .unwrap();
        let rec = Recorder::named(root, "r2", 2);

        let no_links = |_: &Path, _: &Path| Err(std::io::ErrorKind::Unsupported.into());
        rec.keep_old_with(&latest, no_links).unwrap();
        rec.finish();

        let kept = root.join("history/r2/files/a.txt");
        assert_eq!(fs::read_to_string(&latest).unwrap(), "one");
        assert_eq!(fs::read_to_string(&kept).unwrap(), "one");
        assert_eq!(fs::metadata(&kept).unwrap().modified().unwrap(), when);
        assert_eq!(runs(root)[1].replaced[0].path, "files/a.txt");
    }

    #[test]
    fn a_file_that_leaves_the_latest_folder_is_moved_into_history() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        backup(root, "r1", 1, &[("files/a.txt", "one")]);
        let latest = root.join("files/a.txt");

        let rec = Recorder::named(root, "r2", 2);
        rec.move_old(&latest).unwrap();
        rec.finish();

        assert!(!latest.exists());
        assert_eq!(
            fs::read_to_string(root.join("history/r2/files/a.txt")).unwrap(),
            "one"
        );
    }

    #[test]
    fn a_copy_put_back_is_latest_again_and_no_longer_listed() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        backup(
            root,
            "r1",
            1,
            &[("files/a.txt", "one"), ("files/b.txt", "bee")],
        );
        let (a, b) = (root.join("files/a.txt"), root.join("files/b.txt"));

        let rec = Recorder::named(root, "r2", 2);
        rec.move_old(&a).unwrap();
        rec.keep_old(&b).unwrap();
        replace(&b, "new");
        rec.put_back(&a).unwrap();
        rec.put_back(&b).unwrap();
        // A file this run kept no copy of is left as it is.
        rec.put_back(&root.join("files/c.txt")).unwrap();
        rec.finish();

        assert_eq!(fs::read_to_string(&a).unwrap(), "one");
        assert_eq!(fs::read_to_string(&b).unwrap(), "bee");
        assert!(runs(root).iter().all(|r| r.replaced.is_empty()));
    }

    #[test]
    fn a_run_is_kept_exactly_when_runs_lists_it() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        backup(root, "r1", 1, &[("files/a.txt", "one")]);
        backup(root, "r2", 2, &[("files/a.txt", "two")]);
        fs::write(root.join("history/r3"), "a file, not a run").unwrap();

        let listed: Vec<String> = runs(root).into_iter().map(|r| r.name).collect();

        assert_eq!(listed, ["r1", "r2"]);
        for name in ["r1", "r2", "r3", "r4", "..", ""] {
            assert_eq!(
                keeps_run(root, name),
                listed.iter().any(|n| n == name),
                "{name}"
            );
        }
    }

    #[test]
    fn a_run_that_replaced_many_files_knows_which_copies_it_still_keeps() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let names: Vec<String> = (0..500).map(|i| format!("files/{i}.txt")).collect();
        let files: Vec<(&str, &str)> = names.iter().map(|n| (n.as_str(), "old")).collect();
        backup(root, "r1", 1, &files);
        let paths: Vec<PathBuf> = names.iter().map(|n| root.join(n)).collect();

        let rec = Recorder::named(root, "r2", 2);
        for path in &paths {
            rec.keep_old(path).unwrap();
        }
        for path in paths.iter().step_by(2) {
            rec.put_back(path).unwrap();
        }
        // Replaced again: a copy put back is kept again, one still kept stays as it was.
        rec.keep_old(&paths[0]).unwrap();
        rec.keep_old(&paths[1]).unwrap();

        for (i, path) in paths.iter().enumerate() {
            assert_eq!(rec.keeps(path), i < 2 || i % 2 == 1, "{i}");
        }
        rec.finish();
        assert_eq!(runs(root).last().unwrap().replaced.len(), 251);
    }

    #[test]
    fn the_run_knows_which_files_it_moved_out_until_they_are_put_back() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        backup(
            root,
            "r1",
            1,
            &[
                ("files/a.txt", "one"),
                ("files/b.txt", "bee"),
                ("files/c.txt", "c"),
            ],
        );
        let (a, b, c) = (
            root.join("files/a.txt"),
            root.join("files/b.txt"),
            root.join("files/c.txt"),
        );

        let rec = Recorder::named(root, "r2", 2);
        rec.move_old(&a).unwrap();
        rec.move_old(&b).unwrap();
        // Kept, not moved: still in the latest folder.
        rec.keep_old(&c).unwrap();
        rec.put_back(&b).unwrap();

        assert_eq!(
            rec.removed(),
            HashSet::from([BackupRel::fixed("files/a.txt")])
        );
    }

    #[test]
    fn a_put_back_that_fails_leaves_the_live_file_in_place() {
        for n in 0..3 {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            backup(root, "r1", 1, &[("files/a.txt", "one")]);
            let a = root.join("files/a.txt");

            let rec = Recorder::named(root, "r2", 2);
            rec.keep_old(&a).unwrap();
            replace(&a, "new");
            let (put, _) = cut_off(n, After::Fails, || rec.put_back(&a));

            if put.is_err() {
                // The file stays in the latest folder, and the kept copy in history.
                assert_eq!(fs::read_to_string(&a).unwrap(), "new", "step {n}");
                let kept = root.join("history/r2/files/a.txt");
                assert_eq!(fs::read_to_string(kept).unwrap(), "one", "step {n}");
            } else {
                assert_eq!(fs::read_to_string(&a).unwrap(), "one", "step {n}");
            }
            rec.finish();
        }
    }

    #[test]
    fn a_copy_kept_and_put_back_before_anything_replaced_it_leaves_no_history_copy() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        backup(root, "r1", 1, &[("files/a.txt", "one")]);
        let a = root.join("files/a.txt");

        let rec = Recorder::named(root, "r2", 2);
        rec.keep_old(&a).unwrap();
        // The new copy never took its place.
        rec.put_back(&a).unwrap();
        rec.finish();

        assert_eq!(fs::read_to_string(&a).unwrap(), "one");
        assert!(!root.join("history/r2/files/a.txt").exists());
        assert!(runs(root).iter().all(|r| r.replaced.is_empty()));
    }

    /// A file whose details cannot be read is not taken for a missing one: keeping or moving it
    /// fails, so nothing replaces it with no copy kept. (A name Windows refuses gives an error
    /// other than "not found".)
    #[cfg(windows)]
    #[test]
    fn a_file_that_cannot_be_read_is_not_taken_for_a_missing_one() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        backup(root, "r1", 1, &[("files/a.txt", "one")]);
        let unreadable = root.join("files/a*.txt");
        assert_ne!(
            fs::metadata(&unreadable).unwrap_err().kind(),
            std::io::ErrorKind::NotFound
        );

        let rec = Recorder::named(root, "r2", 2);
        assert!(rec.keep_old(&unreadable).is_err());
        assert!(rec.move_old(&unreadable).is_err());
        rec.finish();
    }

    /// The same on Linux, where a file in a folder this user may not open gives an error other
    /// than "not found".
    #[cfg(unix)]
    #[test]
    fn a_file_in_a_folder_that_cannot_be_opened_is_not_taken_for_a_missing_one() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        backup(root, "r1", 1, &[("files/Locked/a.txt", "one")]);
        let locked = root.join("files/Locked");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        let unreadable = locked.join("a.txt");
        if fs::metadata(&unreadable).is_ok() {
            fs::set_permissions(&locked, fs::Permissions::from_mode(0o700)).unwrap();
            eprintln!("this user opens any folder: nothing checked");
            return;
        }

        let rec = Recorder::named(root, "r2", 2);
        let (kept, moved) = (rec.keep_old(&unreadable), rec.move_old(&unreadable));
        rec.finish();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o700)).unwrap();

        assert!(kept.is_err());
        assert!(moved.is_err());
        assert_eq!(fs::read_to_string(&unreadable).unwrap(), "one");
    }

    mod big {
        use super::*;

        /// Set `PB_EXFAT_DIR` to a folder on an exFAT or FAT32 drive; without it the test
        /// says so and checks nothing.
        #[test]
        #[ignore = "needs an exFAT drive: set PB_EXFAT_DIR"]
        fn keep_old_on_exfat_falls_back_to_a_copy() {
            let Some(drive) = std::env::var_os("PB_EXFAT_DIR") else {
                eprintln!("PB_EXFAT_DIR is not set: nothing checked");
                return;
            };
            let dir = tempfile::tempdir_in(drive).unwrap();
            let root = dir.path();
            backup(root, "r1", 1, &[("files/a.txt", "one")]);

            backup(root, "r2", 2, &[("files/a.txt", "two")]);

            assert_eq!(*read_text(&root.join("files/a.txt")).unwrap(), "two");
            assert_eq!(
                fs::read_to_string(root.join("history/r2/files/a.txt")).unwrap(),
                "one"
            );
        }
    }
    /// A backup run that replaces a.txt, adds c.txt and moves b.txt out of the latest folder,
    /// each new copy put in place only once the old one is kept. Returns the run's problem note.
    fn busy_run(root: &Path) -> Option<String> {
        let [a, b, c] = ["files/a.txt", "files/b.txt", "files/c.txt"].map(|p| root.join(p));
        let rec = Recorder::named(root, "r2", 2);
        rec.expect(&[(&a, 3, false), (&c, 3, true)]);
        if rec.keep_old(&a).is_ok() && write_whole(&a, b"two").is_err() {
            let _ = rec.put_back(&a);
        }
        if write_whole(&c, b"sea").is_ok() {
            rec.added(&c, 3);
        }
        let _ = rec.move_old(&b);
        rec.finish()
    }

    #[test]
    fn a_run_with_any_write_failing_keeps_every_older_copy_whole() {
        let run_cut_at = |n: usize, after: After| {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            backup(
                root,
                "r1",
                1,
                &[("files/a.txt", "one"), ("files/b.txt", "bee")],
            );
            let at = format!("step {n}, {after:?}");
            let text = |version: Option<&str>, path: &str| {
                let found = file_as_of(root, version, path).unwrap()?;
                Some(fs::read_to_string(found).unwrap())
            };

            let (problem, cut) = cut_off(n, after, || busy_run(root));

            // Each file is whole under its name or in history, and no unfinished copy is left.
            let files = walk(root, |_| false).files;
            let held = |name: &str| -> Vec<String> {
                files
                    .iter()
                    .filter(|f| f.path.ends_with(name))
                    .map(|f| fs::read_to_string(&f.path).unwrap())
                    .collect()
            };
            let (a, b, c) = (held("a.txt"), held("b.txt"), held("c.txt"));
            assert!(a.contains(&"one".into()), "{at}: {a:?}");
            assert!(a.iter().all(|t| t == "one" || t == "two"), "{at}: {a:?}");
            assert_eq!(b, ["bee"], "{at}");
            assert!(c.is_empty() || c == ["sea"], "{at}: {c:?}");
            // Read from the folder itself, as a walk passes over unfinished copies.
            for folder in ["files", "history/r2/files"] {
                for entry in fs::read_dir(root.join(folder)).into_iter().flatten() {
                    let name = entry.unwrap().file_name().into_string().unwrap();
                    assert!(!crate::disk::is_staging(&name), "{at}: {folder}/{name}");
                }
            }
            // A run that says nothing went wrong gives every version exactly.
            if problem.is_none() {
                assert_eq!(
                    text(Some("r1"), "files/a.txt").as_deref(),
                    Some("one"),
                    "{at}"
                );
                assert_eq!(
                    text(Some("r1"), "files/b.txt").as_deref(),
                    Some("bee"),
                    "{at}"
                );
                assert_eq!(text(Some("r1"), "files/c.txt"), None, "{at}");
            }

            // The next run carries on from whatever this one left.
            let latest = text(None, "files/a.txt");
            backup(root, "r3", 3, &[("files/a.txt", "three")]);
            assert_eq!(text(None, "files/a.txt").as_deref(), Some("three"), "{at}");
            assert_eq!(names(root).last().unwrap(), "r3", "{at}");
            if problem.is_none() && names(root).contains(&"r2".into()) {
                assert_eq!(text(Some("r2"), "files/a.txt"), latest, "{at}");
            }

            assert!(cut || problem.is_none(), "{at}: {problem:?}");
            cut
        };

        let steps = (0..).find(|&n| !run_cut_at(n, After::Works)).unwrap();
        let _ = (0..).find(|&n| !run_cut_at(n, After::Fails));

        assert!(steps > 15, "only {steps} steps were cut");
    }

    /// Timing runs: `cargo speed`. Each runs alone in a process of its own, so the peak memory
    /// it prints is its own.
    mod speed {
        use super::*;
        use std::time::Instant;

        const ALONE: &str = "PB_SPEED_ALONE";

        /// True in a process that runs the test `name` alone. Elsewhere starts that process,
        /// prints what it printed from `tag` on, and returns false.
        fn alone(name: &str, tag: &str) -> bool {
            if std::env::var_os(ALONE).is_some() {
                return true;
            }
            let module = module_path!().split_once("::").unwrap().1;
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args([&format!("{module}::{name}"), "--exact", "--ignored"])
                .args(["--nocapture", "--test-threads=1"])
                .env(ALONE, "1")
                .output()
                .unwrap();
            let said = String::from_utf8_lossy(&out.stdout);
            assert!(
                out.status.success(),
                "{said}{}",
                String::from_utf8_lossy(&out.stderr)
            );
            // The test's line follows the test runner's own "test <name> ... " on the same line.
            let tag = format!("{tag}: ");
            for line in said.lines().filter_map(|l| l.find(&tag).map(|i| &l[i..])) {
                println!("{line}");
            }
            false
        }

        /// The most memory this process has held so far.
        #[cfg(windows)]
        fn peak_memory() -> String {
            #[repr(C)]
            #[derive(Default)]
            struct Counters {
                size: u32,
                faults: u32,
                peak_working_set: usize,
                working_set: usize,
                pools: [usize; 4],
                private: usize,
                peak_private: usize,
            }
            #[link(name = "kernel32")]
            unsafe extern "system" {
                fn GetCurrentProcess() -> *mut std::ffi::c_void;
                fn K32GetProcessMemoryInfo(
                    process: *mut std::ffi::c_void,
                    counters: *mut Counters,
                    size: u32,
                ) -> i32;
            }
            let size = size_of::<Counters>() as u32;
            let mut c = Counters {
                size,
                ..Counters::default()
            };
            // SAFETY: `c` is a PROCESS_MEMORY_COUNTERS of the size given, and the handle is the
            // one Windows gives for this process.
            let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, size) };
            assert_ne!(ok, 0);
            format!(
                "peak memory {} MB working set, {} MB private",
                c.peak_working_set >> 20,
                c.peak_private >> 20
            )
        }

        #[cfg(not(windows))]
        fn peak_memory() -> String {
            let status = fs::read_to_string("/proc/self/status").unwrap_or_default();
            let peak = status.lines().find_map(|l| l.strip_prefix("VmHWM:"));
            format!("peak memory {}", peak.unwrap_or("not known").trim())
        }

        /// `n` new files of a run, from file number `from`.
        fn added(from: usize, n: usize) -> Vec<(BackupRel, u64)> {
            (from..from + n)
                .map(|i| {
                    let path = format!("files/DCIM/{:03}/IMG_{i:06}.jpg", i / 1000);
                    (BackupRel::new(&path).unwrap(), 3_000_000)
                })
                .collect()
        }

        /// Writes the record of run `name` (number `seq`) that added `files`.
        fn put_run(root: &Path, name: &str, seq: u64, files: Vec<(BackupRel, u64)>) {
            let run = Run {
                name: name.into(),
                when: seq as i64,
                seq,
                how: "USB or Wi-Fi".into(),
                added: files,
                finished: true,
                ..Run::default()
            };
            let dir = root.join(HISTORY).join(name);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join(RUN), run.to_json()).unwrap();
        }

        /// The version record of a run of 200,000 files: read, saved and read again, as a
        /// backup does at its start and end.
        #[test]
        #[ignore = "timing run"]
        fn run_json_of_200_000_files_is_read_saved_and_read() {
            if !alone(
                "run_json_of_200_000_files_is_read_saved_and_read",
                "runjson",
            ) {
                return;
            }
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let rec = Recorder::named(root, "r1", 1);
            put_run(root, "r1", 1, added(0, 200_000));
            let run_dir = root.join(HISTORY).join("r1");

            let started = Instant::now();
            let run = read_record("r1".into(), &run_dir);
            let read = started.elapsed();
            rec.save(&run).unwrap();
            let saved = started.elapsed() - read;
            let again = read_record("r1".into(), &run_dir);
            let took = started.elapsed();
            let size = fs::metadata(run_dir.join(RUN)).unwrap().len();

            assert_eq!(again.added.len(), 200_000);
            println!(
                "runjson: 200,000 files read, saved and read in {took:?} (read {read:?}, saved {saved:?}); record {:.1} MB; {}",
                size as f64 / 1e6,
                peak_memory()
            );
        }

        /// The versions of a backup with 20, the first of 200,000 files and each later one of
        /// 1,000, read as the Restore tab lists them.
        #[test]
        #[ignore = "timing run"]
        fn runs_of_20_versions_are_read() {
            if !alone("runs_of_20_versions_are_read", "runs") {
                return;
            }
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            put_run(root, "r01", 1, added(0, 200_000));
            for n in 2..=20 {
                put_run(
                    root,
                    &format!("r{n:02}"),
                    n,
                    added(200_000 + n as usize * 1000, 1000),
                );
            }

            let started = Instant::now();
            let listed = runs(root);
            let took = started.elapsed();
            let started = Instant::now();
            let counted = versions(root);
            let counting = started.elapsed();

            assert_eq!((listed.len(), counted), (20, 20));
            println!(
                "runs: 20 versions: runs {took:?}, versions {counting:?}; {}",
                peak_memory()
            );
        }

        /// A run of 200,000 new files recorded from its start to its end, in batches of 200 as
        /// a backup announces them, in a backup with the 20 versions of the test above.
        #[test]
        #[ignore = "timing run"]
        fn a_run_of_200_000_files_is_recorded() {
            if !alone("a_run_of_200_000_files_is_recorded", "record") {
                return;
            }
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            put_run(root, "r01", 1, added(0, 200_000));
            for n in 2..=20 {
                put_run(
                    root,
                    &format!("r{n:02}"),
                    n,
                    added(200_000 + n as usize * 1000, 1000),
                );
            }
            let files: Vec<(PathBuf, u64)> = added(300_000, 200_000)
                .into_iter()
                .map(|(p, size)| (root.at(&p), size))
                .collect();

            let started = Instant::now();
            let rec = Recorder::start(root, "USB or Wi-Fi").unwrap();
            let start = started.elapsed();
            for batch in files.chunks(200) {
                let ahead: Vec<(&Path, u64, bool)> =
                    batch.iter().map(|(p, s)| (p.as_path(), *s, true)).collect();
                rec.expect(&ahead);
                for (path, size) in batch {
                    rec.added(path, *size);
                }
            }
            let during = started.elapsed() - start;
            let ending = Instant::now();
            rec.gone(Vec::new());
            assert_eq!(rec.finish(), None);
            let end = ending.elapsed();

            assert_eq!(runs(root).len(), 21);
            println!(
                "record: 200,000 files: start {start:?}, during {during:?}, end {end:?}; {}",
                peak_memory()
            );
        }

        /// The copies kept in history checked by Verify: 4 versions of 5,000 small files each.
        #[test]
        #[ignore = "timing run"]
        fn history_check_of_20_000_copies() {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            for n in 1..=4u64 {
                let name = format!("r{n}");
                let replaced = added(0, 5_000)
                    .into_iter()
                    .map(|(path, _)| {
                        let at = root.join(HISTORY).join(&name).join(path.as_str());
                        if path.as_str().ends_with("000.jpg") {
                            fs::create_dir_all(at.parent().unwrap()).unwrap();
                        }
                        fs::write(&at, format!("{name} {path}")).unwrap();
                        let sum = Some(crate::backup::sha256(&at).unwrap());
                        Replaced { path, size: 0, sum }
                    })
                    .collect();
                let run = Run {
                    name: name.clone(),
                    when: n as i64,
                    seq: n,
                    how: "USB or Wi-Fi".into(),
                    replaced,
                    finished: true,
                    ..Run::default()
                };
                fs::write(root.join(HISTORY).join(&name).join(RUN), run.to_json()).unwrap();
            }

            let started = Instant::now();
            let found = verify_history(root, &|_| {});
            let took = started.elapsed();

            assert_eq!((found.checked, found.lines.len()), (20_000, 0), "{found:?}");
            println!("history: 20,000 copies checked in {took:?}");
        }
    }
}
