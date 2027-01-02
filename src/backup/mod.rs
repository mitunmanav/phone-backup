//! Copies an Android phone to this computer over ADB (USB or Wi-Fi) or MTP.
//! Everything runs locally; nothing is sent to any server.

// A path inside a backup is made from a checked BackupRel, never by joining text: see
// clippy/backup-paths, which CI runs on this module.
#![cfg_attr(not(test), deny(clippy::disallowed_methods))]
// Numbers and places in this module come from a phone or a backup, which can hold anything:
// arithmetic that could overflow and indexing that could panic are refused here.
#![cfg_attr(
    not(test),
    warn(
        clippy::arithmetic_side_effects,
        clippy::indexing_slicing,
        clippy::cast_possible_truncation
    )
)]

mod adb;
mod checksums;
mod data;
mod listing;
mod local;
pub(crate) mod mtp;
mod names;
mod pull;
mod report;
pub(crate) mod tag;

pub use adb::{
    Job, PHONE_ID, PreparedBackup, adb_backup, adb_backup_answers, adb_backup_prepared,
    adb_backup_run, adb_backup_run_answers, next_folder, prepare_backup, pull_one, read_folders,
    read_sizes, too_long,
};
pub(crate) use adb::{NextFolder, PIECES, app_folder_denied, next_folder_state};
pub use checksums::{
    CARD_NAMES, CARD_NAMES_JOURNAL, CHECKSUMS, DAMAGED_SUMS, RENAMED, RENAMED_JOURNAL,
    SUMS_CHANGED, backup_rel, load_renamed, load_sums, read_sums, rel, sha256, sha256_bytes,
    unhashed, update_sums, verify, write_sums,
};
pub(crate) use checksums::{
    Folded, FoldedMap, card_names_damage_note, load_names_counted, load_renamed_counted,
    normalize_sums, renamed_damage_note, same_file, same_file_or_gone, save_names,
    update_sums_with,
};
pub(crate) use checksums::{load_sum_file, load_sum_file_inside, read_inside, sign_sums};
pub(crate) use data::{SavedFile, saved_attachments, saved_attachments_inside};
pub use data::{keep_data, sums_lost};
pub(crate) use local::{Disk, phone_sums};
pub use mtp::{mtp_backup, mtp_backup_answers, mtp_folders};
#[doc(hidden)]
pub use mtp::{mtp_lists_only, mtp_shows_no_storage};
pub(crate) use report::refused_last;
pub use report::{
    CONTACT_PHOTOS, REPORT, RESTORE_REPORT, diagnostics, names_lost_report, phone_report,
    report_lost, save_report,
};
pub use tag::{FolderAnswer, ID_PUT_BACK, NOT_ON_PHONE, ON_PHONE, PHONE_TAG, SAVED_ON_PHONE};
#[cfg(feature = "fuzzing")]
#[doc(hidden)]
pub use {
    adb::fuzz_apps,
    checksums::{fuzz_renamed, fuzz_sums},
    listing::fuzz_listing,
};

use crate::disk::{BackupLock, Bytes, lock_backup};
use crate::job::{FolderQuestion, JobError, Msg};
use crate::password::locked;
use crate::words::size;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// What a backup did with one kind of personal data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kept {
    /// Read from the phone and saved on this computer.
    Saved,
    /// Picture messages saved, but some of their pictures were not.
    Partly,
    /// The phone did not allow reading it.
    Refused,
    /// Read from the phone, but this computer could not save it.
    NotSaved,
}

/// How one kind of personal data came out, told as soon as it is settled: before the files are
/// copied, so a backup stopped later still shows what it saved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settled {
    /// Its place in `restore::PERSONAL`.
    pub kind: usize,
    pub kept: Kept,
    /// Saved, but a line of `Summary::gaps` says what may be missing from it.
    pub gap: bool,
}

impl Settled {
    /// This and `other`, of the same kind on another phone of the same backup, as one.
    pub fn with(self, other: Settled) -> Settled {
        let kept = if self.kept == other.kept {
            self.kept
        } else {
            Kept::Partly
        };
        Settled {
            kept,
            gap: self.gap || other.gap,
            ..self
        }
    }
}

pub struct Summary {
    pub name: String,
    pub root: PathBuf,
    pub files: usize,
    pub copied: usize,
    pub errors: Vec<String>,
    /// What became of contacts, call history, messages and the calendar. Empty for MTP.
    pub data: Vec<(&'static str, Kept)>,
    /// What may be missing from the backup though nothing failed, one line each, such as
    /// messages the phone may have hidden. Shown before anything else.
    pub gaps: Vec<String>,
    /// What is good to know and changes nothing in the backup.
    pub notes: Vec<String>,
    /// What went wrong besides the copies, one sentence each: a list the backup could not save,
    /// or a part of the phone it could not read. Each counts as a problem, is shown for every
    /// kind of backup and keeps older versions from being removed.
    pub problems: Vec<String>,
    pub full: bool,
    /// What was asked for.
    pub pick: Pick,
    /// False when report.txt could not be saved: the one there, if any, is from an earlier
    /// backup, so the screen must not send the user to it.
    pub report_saved: bool,
}

/// The top folders of a phone for the folder choice, and whether some could not be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FolderList {
    /// Folder names; "" stands for files not in any folder, as in [`Pick::folders`].
    pub names: Vec<String>,
    /// True when entries the phone could not describe were left out, so a folder may be missing.
    pub partial: bool,
}

/// What the user chose to back up.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pick {
    pub files: bool,
    pub apps: bool,
    pub data: bool,
    /// Top-level folders to copy, matched on the phone and its SD cards; empty copies them all.
    /// "" stands for files that are not in any folder.
    pub folders: BTreeSet<String>,
    /// Which of `KINDS` to copy.
    pub kinds: [bool; 5],
    /// Files bigger than this many bytes are skipped.
    pub max_size: Option<u64>,
    /// Backup only: single files picked by hand, as paths inside the phone's storage. When any
    /// are picked, only they are copied, whatever the folders, types and size say. Shared, as it can
    /// hold every path on the phone: a copy costs nothing, and is known to be equal at a glance.
    pub only: Arc<BTreeSet<String>>,
    /// Backup only: a file whose size and time are unchanged is still compared by contents, and
    /// copied when they differ. Off by default, as it reads every file again.
    pub check_contents: bool,
    /// Which of `PERSONAL` to save or put back, when `data` is on. A backup saves Messages with
    /// its picture messages; a kind left out keeps its last copy in the backup.
    pub personal: [bool; 4],
    /// Restore only: copy files even though the phone did not say how much space is free, or
    /// the backup's lists were changed since they were signed, as the user chose after being
    /// asked.
    pub space_unknown_ok: bool,
    /// Restore only: each file is checked against the backup's checksum just before it is sent,
    /// and one that changed on this computer since the backup is left out. On by default.
    pub check_before_restore: bool,
    /// Restore only: each copied file is hashed on the phone and compared with what was sent;
    /// one that differs is removed and counted as not copied. On by default.
    pub check_after_restore: bool,
    /// Backup only: Phone Backup Helper stays on the phone after a backup, and the next one
    /// installs it only when it is missing, older than this app's or lost its permissions. Off
    /// by default: it is installed for each job and removed after.
    pub keep_helper: bool,
}

impl Default for Pick {
    fn default() -> Self {
        Pick {
            files: true,
            apps: true,
            data: true,
            folders: BTreeSet::new(),
            kinds: [true; 5],
            max_size: None,
            only: Arc::default(),
            check_contents: false,
            personal: [true; 4],
            space_unknown_ok: false,
            check_before_restore: true,
            check_after_restore: true,
            keep_helper: false,
        }
    }
}

impl Pick {
    /// True when the backup saves personal data: `data` is on with one of `personal` at least.
    /// Otherwise the helper app never goes on the phone.
    pub fn saves_personal(&self) -> bool {
        self.data && self.personal.contains(&true)
    }

    /// True when files are to be saved: single files are picked, or files are on with a type ticked.
    pub fn saves_files(&self) -> bool {
        !self.only.is_empty() || (self.files && self.kinds.contains(&true))
    }

    /// True when nothing is picked to save: no files, apps or personal data.
    pub fn saves_nothing(&self) -> bool {
        !self.saves_files() && !self.apps && !self.saves_personal()
    }

    /// The top-level folders of the phone's storage that can hold a file to copy, or None when
    /// any can. "" stands for files that are not in any folder.
    pub(crate) fn wanted_tops(&self) -> Option<BTreeSet<&str>> {
        if !self.only.is_empty() {
            let tops = self
                .only
                .iter()
                .map(|p| p.split_once('/').map_or("", |(top, _)| top));
            return Some(tops.collect());
        }
        (!self.folders.is_empty()).then(|| self.folders.iter().map(String::as_str).collect())
    }

    /// True when the file at `rel` (its path inside the phone's storage) is to be copied.
    pub fn wants(&self, rel: &str, size: u64) -> bool {
        if !self.only.is_empty() {
            return self.only.contains(rel);
        }
        self.wants_kind(kind(rel))
            && self.max_size.is_none_or(|m| size <= m)
            && self.in_folders(rel)
    }

    /// True when files of type `k` (see [`kind`]) are chosen.
    fn wants_kind(&self, k: usize) -> bool {
        self.kinds.get(k).copied().unwrap_or(false)
    }

    /// The folder, type and size choices in words, or "" when they copy everything.
    pub fn limits(&self) -> String {
        match self.only.len() {
            0 => {}
            1 => return "Only 1 picked file.".into(),
            n => return format!("Only {n} picked files."),
        }
        let and = |items: Vec<String>| match items.split_last() {
            Some((last, [])) => last.clone(),
            Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
            None => String::new(),
        };
        let mut said = Vec::new();
        if !self.folders.is_empty() {
            let mut names: Vec<_> = self.folders.iter().collect();
            names.sort_by_key(|f| f.is_empty());
            let names = names
                .into_iter()
                .map(|f| {
                    if f.is_empty() {
                        "files not in a folder".into()
                    } else {
                        f.clone()
                    }
                })
                .collect();
            said.push(format!("Only {}.", and(names)));
        }
        if self.kinds != [true; 5] {
            let kinds: Vec<_> = self
                .kinds
                .iter()
                .zip(KINDS)
                .filter(|(chosen, _)| **chosen)
                .map(|(_, name)| name.to_lowercase())
                .collect();
            said.push(if kinds.is_empty() {
                "No files.".into()
            } else {
                format!("Only {}.", and(kinds))
            });
        }
        if let Some(max) = self.max_size {
            said.push(format!("Skips files over {}.", size(max)));
        }
        said.join(" ")
    }

    fn in_folders(&self, rel: &str) -> bool {
        let top = rel.split_once('/').map_or("", |(top, _)| top);
        self.folders.is_empty() || self.folders.contains(top)
    }
}

pub const KINDS: [&str; 5] = ["Photos", "Videos", "Music", "Documents", "Other files"];

/// Which of `KINDS` a file is, by its extension.
pub(crate) fn kind(path: &str) -> usize {
    let ext = path
        .rsplit_once('.')
        .map_or("", |(_, e)| e)
        .to_ascii_lowercase();
    [
        &[
            "jpg", "jpeg", "png", "heic", "heif", "webp", "gif", "bmp", "dng", "tif", "tiff", "raw",
        ][..],
        &["mp4", "mkv", "mov", "3gp", "webm", "avi", "m4v", "ts"],
        &[
            "mp3", "m4a", "aac", "flac", "wav", "ogg", "opus", "amr", "wma", "mid",
        ],
        &[
            "pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "txt", "odt", "ods", "odp", "rtf",
            "csv", "epub", "md",
        ],
    ]
    .iter()
    .position(|list| list.contains(&ext.as_str()))
    .unwrap_or(4)
}

/// Sizes of each choice, for the files on the phone: (path inside its storage, size).
/// A folder's size is all it holds, so the user sees what ticking it adds; a type's size counts
/// the chosen folders.
pub struct Tally {
    pub folders: BTreeMap<String, Bytes>,
    pub kinds: [Bytes; 5],
    pub total: Bytes,
    pub count: usize,
}

pub fn tally(files: &[(String, u64)], pick: &Pick) -> Tally {
    let mut t = Tally {
        folders: BTreeMap::new(),
        kinds: [Bytes(0); 5],
        total: Bytes(0),
        count: 0,
    };
    for (rel, size) in files {
        let k = kind(rel);
        let fits = pick.max_size.is_none_or(|m| *size <= m);
        let top = rel.split_once('/').map_or("", |(top, _)| top);
        *t.folders.entry(top.to_string()).or_default() += *size;
        if fits
            && pick.in_folders(rel)
            && let Some(of_kind) = t.kinds.get_mut(k)
        {
            *of_kind += *size;
        }
        if pick.wants(rel, *size) {
            t.total += *size;
            t.count = t.count.saturating_add(1);
        }
    }
    t
}

// Paths in the listing that are caches or unfinished files, not user data: app caches, picture
// previews, files still being saved and WhatsApp stickers. WhatsApp's copies of media you sent
// are kept, as some exist nowhere else (taken inside WhatsApp, or the original was deleted), and
// so is the phone's own trash, which still holds photos the user may want back.
pub(crate) fn is_junk(path: &str) -> bool {
    path.contains("/.thumbnails/")
        || path.contains("/.pending-")
        || path.contains("/.cache/")
        || (path.contains("/Android/data/") && path.contains("/cache/"))
        || (path.contains("/WhatsApp/Media/") && path.contains("/WhatsApp Stickers/"))
        // Phone Backup's own ID file, which a restore must never put on another phone.
        || path
            .rsplit_once('/')
            .is_some_and(|(_, name)| name == tag::ON_PHONE)
}

/// What identifies the phone whose backup folder is chosen: its serial or MTP location, model,
/// Android ID (none in File transfer mode) and ID file.
pub(crate) struct FolderPhone<'a> {
    pub(crate) key: &'a str,
    pub(crate) model: &'a str,
    pub(crate) mtp: bool,
    pub(crate) android_id: Option<&'a str>,
    pub(crate) on_phone: Option<&'a str>,
}

/// Filters this job's folder `answers` to this phone's, picks its backup folder in `dest` (named
/// after `name`), and reports a question when the folder is in doubt. Returns the chosen folder
/// and whether an answer about this phone declined a folder.
pub(crate) fn choose_folder(
    dest: &Path,
    name: &str,
    phone: &FolderPhone<'_>,
    shared: bool,
    answers: &[tag::FolderAnswer],
    report: &dyn Fn(Msg),
) -> Result<(tag::Folder, bool), String> {
    let answers: Vec<(PathBuf, bool)> = answers
        .iter()
        .filter(|a| {
            a.phone == phone.key
                && a.model == phone.model
                && a.android_id.as_deref() == phone.android_id
                && a.phone_id.as_deref() == phone.on_phone
        })
        .map(|a| (a.folder.clone(), a.yes))
        .collect();
    let chosen = match tag::choose(
        dest,
        name,
        phone.model,
        phone.on_phone,
        phone.android_id,
        shared,
        &answers,
    )? {
        tag::Chosen::Folder(folder) => folder,
        tag::Chosen::Ask(folder) => {
            report(Msg::AskFolder(FolderQuestion {
                phone: phone.key.to_string(),
                model: phone.model.to_string(),
                mtp: phone.mtp,
                android_id: phone.android_id.map(str::to_string),
                phone_id: phone.on_phone.map(str::to_string),
                folder: folder.clone(),
                last_backup: tag::last_backup(&folder),
            }));
            return Err(JobError::AskFolder.into());
        }
    };
    let declined = answers.iter().any(|(_, yes)| !yes);
    Ok((chosen, declined))
}

/// Checks the backup folder `root` is not locked for a password, then locks it for this run. The
/// returned guard must stay in the caller's outer scope so the folder stays locked until the run
/// ends.
pub(crate) fn lock_folder(root: &Path, report: &dyn Fn(Msg)) -> Result<BackupLock, String> {
    if locked(root) {
        report(Msg::Locked(root.to_path_buf()));
        return Err(JobError::Locked.into());
    }
    // Held to the end of the run, before anything here is cleaned up or written: another
    // computer's unfinished copies are not this run's to remove.
    lock_backup(root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_files_when_single_files_or_a_ticked_type_are_picked() {
        let mut pick = Pick::default();
        assert!(pick.saves_files() && !pick.saves_nothing());

        pick.kinds = [false; 5];
        assert!(!pick.saves_files());
        assert!(
            !pick.saves_nothing(),
            "apps and personal data are still picked"
        );
        pick.apps = false;
        pick.data = false;
        assert!(pick.saves_nothing());

        pick.only = Arc::new(["DCIM/a.jpg".into()].into());
        assert!(pick.saves_files() && !pick.saves_nothing());

        let pick = Pick {
            files: false,
            apps: false,
            data: false,
            ..Pick::default()
        };
        assert!(pick.saves_nothing());
    }

    #[test]
    fn every_file_the_pick_wants_is_in_one_of_its_wanted_top_folders() {
        let paths = [
            "a.jpg",
            "DCIM/a.jpg",
            "dcim/b.jpg",
            "Download/x/a.pdf",
            "Music/a.mp3",
        ];
        let folders = |f: &[&str]| f.iter().map(|s| s.to_string()).collect();
        let mut picks = vec![Pick::default()];
        for chosen in [&["DCIM"][..], &["", "Download"], &["Music", "dcim"]] {
            picks.push(Pick {
                folders: folders(chosen),
                ..Pick::default()
            });
        }
        picks.push(Pick {
            only: Arc::new(folders(&["Download/x/a.pdf", "a.jpg"])),
            ..Pick::default()
        });
        for pick in &picks {
            for path in paths {
                let top = path.split_once('/').map_or("", |(top, _)| top);
                let in_wanted = pick.wanted_tops().is_none_or(|t| t.contains(top));
                assert!(in_wanted || !pick.wants(path, 1), "{path}");
            }
        }
    }

    #[test]
    fn limits_say_no_files_when_no_type_is_picked() {
        let mut pick = Pick::default();
        assert_eq!(pick.limits(), "");
        pick.kinds = [true, false, false, true, false];
        assert_eq!(pick.limits(), "Only photos and documents.");
        pick.kinds = [false; 5];
        assert_eq!(pick.limits(), "No files.");
    }

    #[test]
    fn picked_files_alone_are_wanted_whatever_the_other_choices() {
        let mut pick = Pick {
            kinds: [false; 5],
            folders: ["Music".to_string()].into(),
            ..Pick::default()
        };
        pick.only = Arc::new(["DCIM/a.jpg".to_string(), "b.txt".to_string()].into());
        assert!(pick.wants("DCIM/a.jpg", 1) && pick.wants("b.txt", 1));
        assert!(!pick.wants("DCIM/c.jpg", 1) && !pick.wants("Music/a.jpg", 1));
        assert_eq!(pick.limits(), "Only 2 picked files.");
    }

    #[test]
    fn skips_junk() {
        assert!(is_junk("/sdcard/DCIM/.thumbnails/1.jpg"));
        assert!(is_junk("/sdcard/Android/data/com.x/cache/a"));
        assert!(!is_junk("/sdcard/Documents/cache/notes.txt"));
        assert!(!is_junk("/sdcard/DCIM/Camera/IMG_1.jpg"));
        assert!(is_junk("/sdcard/Movies/.cache/x.bin"));
        let wa = "/sdcard/Android/media/com.whatsapp/WhatsApp/Media";
        assert!(is_junk(&format!("{wa}/WhatsApp Stickers/s.webp")));
        assert!(is_junk("/sdcard/DCIM/Camera/.pending-1700000000-IMG_3.jpg"));
        assert!(is_junk("/storage/emulated/0/.phone-backup-id"));
        assert!(!is_junk("/sdcard/Documents/Sent/letter.pdf"));
    }

    #[test]
    fn whatsapp_sent_media_is_backed_up() {
        let wa = "/sdcard/Android/media/com.whatsapp/WhatsApp/Media";
        assert!(!is_junk(&format!("{wa}/WhatsApp Images/Sent/IMG-1.jpg")));
        assert!(!is_junk(&format!("{wa}/WhatsApp Video/Sent/VID-1.mp4")));
        assert!(!is_junk(
            "/sdcard/DCIM/Camera/.trashed-1700000000-IMG_2.jpg"
        ));
    }

    #[test]
    fn picks_folders_types_and_sizes() {
        let files: Vec<(String, u64)> = [
            ("DCIM/Camera/a.JPG", 10),
            ("DCIM/b.mp4", 2000),
            ("Music/s.mp3", 30),
            ("notes.txt", 5),
        ]
        .iter()
        .map(|(p, s)| (p.to_string(), *s))
        .collect();
        let mut pick = Pick::default();
        assert_eq!(pick.limits(), "");
        assert_eq!(tally(&files, &pick).total, Bytes(2045));
        pick.folders = BTreeSet::from(["DCIM".to_string(), String::new()]);
        pick.kinds[1] = false;
        pick.max_size = Some(1000);
        assert!(pick.wants("DCIM/x/y.png", 1000) && !pick.wants("DCIM/y.png", 1001));
        assert!(!pick.wants("DCIM/v.mp4", 1) && !pick.wants("Music/s.mp3", 1));
        assert!(pick.wants("notes.txt", 1));
        let t = tally(&files, &pick);
        // Each folder shows its whole size, whatever is ticked, so the user sees what it holds.
        assert_eq!(t.folders["Music"], Bytes(30));
        assert_eq!(t.folders["DCIM"], Bytes(2010));
        assert_eq!(t.kinds.map(u64::from), [10, 0, 0, 5, 0]);
        assert_eq!((t.total, t.count), (Bytes(15), 2));
        assert_eq!(
            pick.limits(),
            "Only DCIM and files not in a folder. Only photos, music, documents and other files. Skips files over 1 KB."
        );
    }
}
