//! An Apple backup made into this app's backup folder for that iPhone: photos and videos of the
//! Camera Roll as files, personal data in `data/`, checksums, history and the report, as every
//! backup has. Used for an Apple Devices or iTunes backup already on this computer, and by the
//! iPhone backup once the iPhone has sent its Apple backup.

use super::info::BackupInfo;
use super::manifest::Opened;
use super::save::{Saved, keep_stream, save_into};
use crate::backup::{Kept, Pick, Summary, unhashed, update_sums, write_report};
use crate::disk::{BackupRel, BackupRoot, lock_backup, safe_name, write_whole};
use crate::job::{JobError, Msg, stopped};
use crate::library::Recorder;
use crate::password::locked;
use crate::words::count;
use std::path::{Path, PathBuf};

/// The file at the top of an iPhone's backup folder that names the iPhone it holds, by its
/// unique ID (UDID).
pub const IPHONE_ID: &str = "iphone-id.txt";

/// Where the Camera Roll is in an Apple backup.
const CAMERA_ROLL: &str = "CameraRollDomain";
const DCIM: &str = "Media/DCIM/";

/// The name of the iPhone's backup folder: its name and the start of its unique ID, so two
/// iPhones both called "iPhone" get folders of their own.
pub fn iphone_folder_name(info: &BackupInfo) -> String {
    let short: String = info
        .udid
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(8)
        .collect();
    safe_name(&format!("{}_{short}", info.name.trim()))
}

/// The backup folder in `dest` for the iPhone `info` describes, made ready: not locked by a
/// password left closed, held against another run, and marked with the iPhone's ID.
pub(crate) fn ready_folder(
    dest: &Path,
    info: &BackupInfo,
    report: &dyn Fn(Msg),
) -> Result<(PathBuf, crate::disk::BackupLock), String> {
    let name = BackupRel::new(&iphone_folder_name(info))
        .ok_or_else(|| format!("{} cannot be a folder name here.", info.name))?;
    let root = dest.at(&name);
    if locked(&root) {
        report(Msg::Locked(root.clone()));
        return Err(JobError::Locked.into());
    }
    std::fs::create_dir_all(&root).map_err(|e| {
        format!(
            "Cannot make the backup folder {} ({e}). Choose another folder.",
            root.display()
        )
    })?;
    let held = lock_backup(&root)?;
    let id = root.at(&BackupRel::fixed(IPHONE_ID));
    if !id.exists() {
        write_whole(&id, format!("{}\n", info.udid).as_bytes())
            .map_err(|e| format!("Cannot write in {} ({e}).", root.display()))?;
    }
    Ok((root, held))
}

/// What copying files into a backup did: every file looked at, those written this time, and
/// what went wrong, each a sentence for the user.
#[derive(Debug, Default)]
pub(crate) struct Copied {
    pub held: Vec<PathBuf>,
    pub written: Vec<PathBuf>,
    pub problems: Vec<String>,
}

/// Copies the Camera Roll of `backup` into `files/DCIM`, leaving copies already there whole.
pub(crate) fn camera_roll(
    backup: &Opened,
    root: &Path,
    rec: &Recorder,
    report: &dyn Fn(Msg),
) -> Result<Copied, JobError> {
    let found = backup.find_under(CAMERA_ROLL, DCIM);
    let (mut held, mut written, mut problems) = (Vec::new(), Vec::new(), Vec::new());
    let mut failed = 0usize;
    for (n, entry) in found.iter().enumerate() {
        if stopped() {
            return Err(JobError::Stopped);
        }
        report(Msg::Progress {
            done: n,
            total: found.len(),
            now: entry.path.clone(),
        });
        let Some(rest) = entry.path.strip_prefix(DCIM) else {
            continue;
        };
        let Some(at) = BackupRel::new(&format!("files/DCIM/{rest}")) else {
            failed = failed.saturating_add(1);
            continue;
        };
        let path = root.at(&at);
        let saved = backup
            .reader(entry)
            .and_then(|mut r| keep_stream(rec, &path, &mut r, entry.size));
        match saved {
            Ok((p, wrote)) => {
                if wrote {
                    written.push(p.clone());
                }
                held.push(p);
            }
            Err(_) => failed = failed.saturating_add(1),
        }
    }
    if failed > 0 {
        problems.push(format!(
            "{} photos or videos could not be copied from the iPhone backup. Back up again to try them again.",
            count(failed)
        ));
    }
    Ok(Copied {
        held,
        written,
        problems,
    })
}

/// What became of each kind of personal data, for the summary and report.
pub(crate) fn kept(saved: &Saved, encrypted: bool) -> Vec<(&'static str, Kept)> {
    let mut out = vec![("Contacts", Kept::Saved), ("Messages", Kept::Saved)];
    if encrypted || saved.calls > 0 {
        out.push(("Call history", Kept::Saved));
    }
    out.push(("Calendar", Kept::Saved));
    out
}

/// Checksums for what the run wrote, its history record closed and the report saved: the end
/// every iPhone backup shares.
pub(crate) fn finish(
    mut summary: Summary,
    rec: Recorder,
    written: &[PathBuf],
    held: &[PathBuf],
    report: &dyn Fn(Msg),
) -> Summary {
    report(Msg::Status("Saving checksums…".into()));
    match update_sums(&summary.root, written, held, report) {
        Ok(0) => {}
        Ok(n) => summary.problems.push(unhashed(n)),
        Err(e) => summary.problems.push(crate::backup::sums_lost(&e)),
    }
    summary.problems.extend(rec.finish());
    write_report(&mut summary, written, Some(held.len()));
    summary
}

/// Makes the Apple backup in `apple_folder` (encrypted ones need their `password`) into this
/// app's backup folder for that iPhone in `dest`: its photos and videos, contacts, messages,
/// call history, calendar, notes and voice memos. A second import of a newer backup of the same
/// iPhone adds what changed, keeping older copies in history.
pub fn import_backup(
    apple_folder: &Path,
    password: Option<&str>,
    dest: &Path,
    report: &dyn Fn(Msg),
) -> Result<Summary, String> {
    report(Msg::Status("Opening the iPhone backup…".into()));
    let backup = Opened::open(apple_folder, password).map_err(|e| e.to_string())?;
    if !backup.info().finished {
        return Err("This iPhone backup was cut off before it ended, so it may be missing files. Back the iPhone up again with the Apple Devices app or iTunes, then try again.".into());
    }
    let (root, _held) = ready_folder(dest, backup.info(), report)?;
    let rec = Recorder::start(&root, "iPhone backup on this PC").map_err(|e| {
        format!(
            "Cannot read the checksums or history in {} ({e}). Close any program using it, then try again.",
            root.display()
        )
    })?;
    let Copied {
        mut held,
        mut written,
        mut problems,
    } = camera_roll(&backup, &root, &rec, report).map_err(String::from)?;
    let photos = held.len();
    let copied = written.len();
    let saved = save_into(&backup, &root, &rec, report).map_err(String::from)?;
    held.extend(saved.held.iter().cloned());
    written.extend(saved.written.iter().cloned());
    problems.extend(saved.problems.iter().cloned());
    let summary = Summary {
        name: backup.info().name.clone(),
        root,
        files: photos,
        copied,
        errors: Vec::new(),
        data: kept(&saved, backup.info().encrypted),
        notes: vec![saved.saved.clone()],
        problems,
        full: true,
        pick: Pick::default(),
        report_saved: true,
    };
    Ok(finish(summary, rec, &written, &held, report))
}
