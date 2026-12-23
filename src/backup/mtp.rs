//! Backing up a phone over MTP, for phones without USB debugging.

use crate::backup::adb::PHONE_ID;
use crate::backup::adb::{not_backed_up, not_saved_here};
use crate::backup::checksums::{
    Before, CARD_NAMES, CARD_NAMES_JOURNAL, CHECKSUMS, Held, Journal, RENAMED, RENAMED_JOURNAL,
    drop_sums, give_back_sums, load_names_counted, load_renamed_counted, load_sum_file,
    name_change_line, read_sums, renamed_damage_note, save_names, save_renamed, unhashed,
    update_sums_before,
};
use crate::backup::data::sums_lost;
use crate::backup::local::{
    CHECKING_HERE, Disk, backup_sum, checked_here, kept_bytes, system_time, times_differ,
    too_big_for_fat32,
};
use crate::backup::names::{Names, natural, natural_on, unclashed};
use crate::backup::pull::{CHANGED, UNCHECKED};
use crate::backup::report::{held_files, write_report};
use crate::backup::tag::{self, PHONE_TAG};
use crate::backup::{Pick, Summary, is_junk};
use crate::disk::{
    BackupRel, BackupRoot, FAT32_MOST, NameCount, Staged, fits, flush_staged, flush_threads,
    fold_case, free_on, lock_backup, name_count, no_link_to_write, safe_name, stale_staging_note,
};
use crate::export::time::{pc_utc_offset_minutes_at, utc_of_local};
use crate::job::{Cancel, JobError, Msg, hold, stopped};
use crate::library::{Recorder, gone_from, runs};
use crate::password::{crypt, locked};
use crate::phone::{TWO_MTP, is_phone};
use crate::store::{
    Incoming, Sums, Tee, locked_beside, plain_path, plain_size, sealing_adds, stored,
};
use crate::words::{count, size};
use bytes::Bytes;
use futures_util::stream;
use mtp_rs::mtp::{
    ByteRange, MtpDevice, MtpDeviceInfo, NewObjectInfo, ObjectHandle, Storage, StorageType,
};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// Serial numbers that more than one phone gives. File transfer mode has no other way to tell
/// phones apart, so a backup of such a phone says so.
const SHARED_SERIALS: [&str; 8] = [
    "0123456789ABCDEF",
    "1234567890ABCDEF",
    "0000000000000000",
    "0123456789",
    "1234567890",
    "123456789",
    "unknown",
    // What Android 9 and older give over File transfer when the phone has no serial.
    "????????",
];

const SHARED_SERIAL: &str = "This phone gives a serial number that many phones share, and File transfer mode cannot tell such phones apart: another phone of the same model backed up here this way would share this folder. Turn on USB debugging to keep their backups apart.";

/// True when `serial` is one that many phones give, or none.
pub(crate) fn shared_serial(serial: &str) -> bool {
    let serial = serial.trim();
    serial.is_empty()
        || SHARED_SERIALS
            .iter()
            .any(|s| s.eq_ignore_ascii_case(serial))
}

const NO_PHONE: &str = "No phone was found in File transfer mode. Unlock the phone, choose File transfer in its USB notification, then press Try again.";

/// A locked phone shows no storage in File transfer mode, which is never a phone with no files.
const NO_STORAGE: &str = "The phone shows no storage in File transfer mode. Unlock the phone, choose File transfer in its USB notification, then press Try again.";

/// `storages`, or Err with [`NO_STORAGE`] when there is none.
fn some_storage<T>(storages: Vec<T>) -> Result<Vec<T>, String> {
    if storages.is_empty() {
        Err(NO_STORAGE.to_string())
    } else {
        Ok(storages)
    }
}

thread_local! {
    /// Set only by a scenario test (see [`mtp_shows_no_storage`]).
    static NO_STORAGE_SHOWN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Makes the phone in File transfer mode show no storage to backups on this thread, as a locked
/// phone does. For the scenario tests only: the app never calls it.
#[doc(hidden)]
pub fn mtp_shows_no_storage(on: bool) {
    NO_STORAGE_SHOWN.with(|s| s.set(on));
}

thread_local! {
    /// Set only by a scenario test (see [`mtp_lists_only`]).
    static ONLY_LISTED: std::cell::RefCell<Option<Vec<MtpDeviceInfo>>> =
        const { std::cell::RefCell::new(None) };
}

/// Makes backups on this thread see `devices` alone in File transfer mode, never the computer's
/// own USB devices, which some computers (containers) cannot list at all; None lists the
/// computer's again. For the scenario tests' pretend phone only: the app never calls it.
#[doc(hidden)]
pub fn mtp_lists_only(devices: Option<Vec<MtpDeviceInfo>>) {
    ONLY_LISTED.with(|l| *l.borrow_mut() = devices);
}

/// The devices in File transfer mode: the computer's, or those [`mtp_lists_only`] set.
fn listed() -> Result<Vec<MtpDeviceInfo>, mtp_rs::Error> {
    match ONLY_LISTED.with(|l| l.borrow().clone()) {
        Some(devices) => Ok(devices),
        None => MtpDevice::list_devices(),
    }
}

/// The phone's storages, or none while [`mtp_shows_no_storage`] is on.
async fn storages(device: &MtpDevice) -> Result<Vec<Storage>, mtp_rs::Error> {
    if NO_STORAGE_SHOWN.with(|s| s.get()) {
        return Ok(Vec::new());
    }
    device.storages().await
}

/// End of the name an older version gave unfinished downloads.
const OLD_PART: &str = ".part-download";

/// What the walk of the phone found and did.
#[derive(Default)]
struct Walked {
    /// Picked files.
    files: usize,
    /// Every picked file, with its path in the backup.
    listed: Vec<PathBuf>,
    copied: Vec<PathBuf>,
    /// Picked files already in the backup as they are on the phone.
    kept: Vec<PathBuf>,
    /// Kept copies whose time could not be set to the phone's.
    undated: usize,
    errors: Vec<String>,
    /// Picked files left out because the drive is FAT32, which holds no file of 4 GB or more,
    /// each named.
    left_out: Vec<String>,
    /// The backup folders of the phone's storages.
    tops: Vec<String>,
    /// The checksums of copies made or checked this run, made as they were downloaded.
    sums: HashMap<PathBuf, String>,
    /// The run has written the checksum file, which then holds no damaged lines any more.
    sums_written: bool,
    /// The sums taken out of the checksum file before their files were downloaded; those of
    /// files not replaced go back when the sums are saved, however the walk ended.
    held: Held,
}

impl Walked {
    /// Takes the sums of a folder's files about to be replaced out of the checksum file (see
    /// `checksums::drop_sums`): those of `replacing` it still has.
    fn drop_sums(
        &mut self,
        root: &Path,
        sums: &mut BTreeMap<BackupRel, String>,
        replacing: &[&Path],
    ) -> Result<(), String> {
        if drop_sums(root, sums, replacing, &mut self.held)
            .map_err(|e| format!("Cannot write in {}: {e}", root.display()))?
        {
            self.sums_written = true;
        }
        Ok(())
    }

    /// Puts the downloads of `batch` in the places of their copies, and leaves it empty. All are
    /// flushed to the drive first. A copy the quick check called the same was only to be
    /// compared, so its sum is still in the checksum file: those go next, in one write, so a run
    /// cut off after a replace never leaves an old sum beside a new copy. Then one write of the
    /// run's log names them all, and only then does each take its place. A copy that cannot take
    /// its place is a problem of the run; only sums that cannot be dropped stop the walk, and
    /// then the downloads are removed.
    fn place(
        &mut self,
        root: &Path,
        sums: &mut BTreeMap<BackupRel, String>,
        batch: &mut Batch<'_>,
        rec: &Recorder,
    ) -> Result<(), String> {
        let mut files = std::mem::take(batch).files;
        if files.is_empty() {
            return Ok(());
        }
        let mut copies: Vec<&mut Staged> = files.iter_mut().map(|(_, ready, _)| ready).collect();
        // Asked only for several: what the drive is does not change how one is flushed.
        let threads = if copies.len() > 1 {
            flush_threads(root)
        } else {
            1
        };
        let mut flushed = flush_staged(&mut copies, threads).into_iter();
        files.retain(|(f, ..)| {
            let why = match flushed.next() {
                Some(Ok(())) => return true,
                Some(Err(e)) => e.to_string(),
                None => "it was not flushed to the drive".into(),
            };
            self.errors.push(format!("{}: {why}", f.local.display()));
            false
        });
        let compared: Vec<&Path> = files
            .iter()
            .filter(|(f, ..)| f.same.is_some())
            .map(|(f, ..)| f.local.as_path())
            .collect();
        self.drop_sums(root, sums, &compared)?;
        // A file the backup has under its other name (open, where the new copy is locked) is not
        // announced as new: a run cut off before it came would take it out of the older versions
        // that have it. It is noted as new once it is there and the other copy is in history.
        let ahead: Vec<(&Path, u64, bool)> = files
            .iter()
            .map(|(f, ..)| {
                let new = f.had.is_none() && stored(&plain_path(&f.local)).is_none();
                (f.local.as_path(), f.obj.size, new)
            })
            .collect();
        rec.expect(&ahead);
        for (f, ready, sum) in files {
            // Looked at again for every file: a link may have come since it was downloaded.
            let placed = no_link_to_write(root, &f.local).and_then(|()| {
                take_place(ready, &f.local, f.seal.is_some(), rec).map_err(|e| e.to_string())
            });
            if let Err(e) = placed {
                self.errors.push(format!("{}: {e}", f.local.display()));
                continue;
            }
            if f.had.is_none() {
                rec.added(&f.local, f.obj.size);
            }
            self.sums.insert(f.local.clone(), sum);
            self.copied.push(f.local);
        }
        Ok(())
    }

    /// Saves the checksums once the walk has ended, however it ended: the copies made, the
    /// files kept, and `sums`, the checksum file as the walk left it (`damaged` when it has
    /// lines that could not be used). Returns the sums as saved too.
    fn save_sums(
        &mut self,
        root: &Path,
        sums: BTreeMap<BackupRel, String>,
        damaged: bool,
        disk: &Disk,
        rec: &Recorder,
        report: &dyn Fn(Msg),
    ) -> io::Result<(usize, BTreeMap<BackupRel, String>)> {
        // Taken, not copied: nothing reads the kept list after this.
        let mut known = std::mem::take(&mut self.kept);
        known.extend(self.copied.iter().cloned());
        let mut ready = std::mem::take(&mut self.sums);
        let copied: HashSet<&Path> = self.copied.iter().map(PathBuf::as_path).collect();
        let held = std::mem::take(&mut self.held);
        give_back_sums(held, |p| copied.contains(p), &mut ready, &mut known);
        // What the run knows of the folder and its sums, so neither is read again to save them.
        let before = Before {
            sums,
            damaged: damaged && !self.sums_written,
            disk,
            removed: rec.removed(),
        };
        update_sums_before(root, &self.copied, &known, ready, before, report)
    }
}

/// Backs up the phone in File transfer mode, on the calling thread. Run by `futures`' own small
/// runner, the one mtp-rs uses inside itself, so the app needs no other async runtime.
pub fn mtp_backup(dest: &Path, pick: &Pick, report: &dyn Fn(Msg)) -> Result<Summary, String> {
    futures_executor::block_on(backup_mtp(dest, pick, report))
}

async fn backup_mtp(dest: &Path, pick: &Pick, report: &dyn Fn(Msg)) -> Result<Summary, String> {
    let devices = listed().map_err(phone)?;
    // Cameras and watches speak the same protocol; the phone list shows only phones, so the
    // backup opens the phone the user saw there.
    let found = only_phone(&devices, |d| d.vendor_id)?;
    let device = MtpDevice::open_by_location(found.location_id)
        .await
        .map_err(phone)?;
    let info = device.device_info();
    let name = info.model.clone();
    let folder = safe_name(&format!("{}_{}", info.model, info.serial_number));
    let shared = shared_serial(&info.serial_number);
    let on_phone = read_tag(&device).await?;
    let chosen = tag::choose(
        dest,
        &folder,
        &info.model,
        on_phone.as_deref(),
        None,
        shared,
    )?;
    let root = chosen.root;
    let mut notes = Vec::new();
    // Until the phone holds an ID, phones that share a serial number cannot be told apart.
    if shared && chosen.to_phone {
        notes.push(SHARED_SERIAL.to_string());
    }
    if locked(&root) {
        report(Msg::Locked(root.clone()));
        return Err(JobError::Locked.into());
    }
    // Held to the end of the run, before anything here is cleaned up or written: another
    // computer's unfinished copies are not this run's to remove.
    let _only_run = lock_backup(&root)?;
    let cannot = |what: &str, e: std::io::Error| {
        format!(
            "Cannot use {what} in {}: {e}. Close any program using it, then press Try again.",
            root.display()
        )
    };
    if !root.at(&BackupRel::fixed(PHONE_TAG)).exists()
        && !root.at(&BackupRel::fixed(PHONE_ID)).exists()
        && BackupRel::new(&folder).is_none_or(|own| root != dest.at(&own))
    {
        notes.push(tag::another_phone(&folder, &root));
    }
    // The folder takes the ID only once the phone holds it: an ID only the folder holds would
    // keep the phone out of it.
    let held = !chosen.to_phone || put_tag(&device, &chosen.tag).await;
    if chosen.to_phone {
        notes.push(
            if held {
                tag::SAVED_ON_PHONE
            } else {
                tag::NOT_ON_PHONE
            }
            .into(),
        );
    }
    if held {
        tag::mark(&root, &chosen.tag, &info.model).map_err(|e| cannot(PHONE_TAG, e))?;
    }
    // These lists are rewritten by this run; one that cannot be read must not be replaced.
    report(Msg::Status(CHECKING_HERE.into()));
    let (renamed_before, renamed_bad) =
        load_renamed_counted(&root).map_err(|e| cannot(RENAMED, e))?;
    let (cards_before, cards_bad) =
        load_names_counted(&root, CARD_NAMES).map_err(|e| cannot(CARD_NAMES, e))?;
    let sum_file = load_sum_file(&root).map_err(|e| cannot(CHECKSUMS, e))?;
    let damaged = sum_file.damage_note();
    let changed = sum_file.changed_note();
    let sums_damaged = damaged.is_some();
    let mut sums = sum_file.sums;
    let mut journals = Journals::open(&root)
        .map_err(|e| cannot(&format!("{RENAMED_JOURNAL} or {CARD_NAMES_JOURNAL}"), e))?;
    let exact = keeps_phone_times(&root);
    let rec =
        Recorder::start(&root, "MTP").map_err(|e| cannot(&format!("{CHECKSUMS} or history"), e))?;
    // The one walk of the backup also removes the copies other runs left half written.
    let (mut disk, left) = Disk::read_and_clean(&root, &|n| report(Msg::Status(checked_here(n))));
    let stale = stale_staging_note(&left);
    set_aside_old_partials(&mut disk, &rec);
    let saved = disk.plain_rels(&root);
    let mut names = Names::new(renamed_before, saved.iter().map(String::as_str));
    // SD cards have no path on the phone that MTP tells, so their renamed files go in a list of
    // their own, which keeps their names the same from run to run.
    let mut cards = Names::new(cards_before, saved.iter().map(String::as_str));

    let mut w = Walked::default();
    let walked = walk(
        &device,
        &root,
        pick,
        &disk,
        exact,
        &rec,
        (&mut names, &mut cards),
        (&mut sums, &mut journals),
        &mut w,
        report,
    )
    .await;
    // Whatever ended the walk, the names given and the copies made are saved.
    let mut problems: Vec<String> = damaged
        .into_iter()
        .chain(changed)
        .chain(renamed_damage_note(renamed_bad))
        .chain(card_names_damage_note(cards_bad))
        .chain(stale)
        .collect();
    // The journals first hold each list as it is saved whole now, so whatever they say if the
    // app ends before they are removed is what the lists say.
    let _ = journals.save_names(&root, &mut names, &mut cards);
    if let Err(e) = save_renamed(&root, &names.renamed()) {
        problems.push(format!(
            concat!(
                "The list of renamed files could not be saved ({}), so a restore would put some files back under ",
                crate::changed_names!(),
                "."
            ),
            e
        ));
    }
    if let Err(e) = save_names(&root, CARD_NAMES, &cards.renamed()) {
        problems.push(card_names_lost(&e));
    }
    let saved_sums = match w.save_sums(&root, sums, sums_damaged, &disk, &rec, report) {
        Ok((0, sums)) => Some(sums),
        Ok((n, sums)) => {
            problems.push(unhashed(n));
            Some(sums)
        }
        Err(e) => {
            problems.push(sums_lost(&e));
            None
        }
    };
    walked?;
    if stopped() {
        return Err(JobError::Stopped.into());
    }
    // Only for the run's record: sums that cannot be read note nothing as gone. The saved sums
    // are borrowed, not copied: a big backup's are tens of MB.
    let read;
    let sums = match &saved_sums {
        Some(sums) => sums,
        None => {
            read = read_sums(&root);
            &read
        }
    };
    // Only a run that looked at everything can tell what the phone no longer has, or that every
    // copy now carries the phone's time.
    let everything = pick.limits().is_empty() && w.errors.is_empty() && w.left_out.is_empty();
    if everything {
        let listed: HashSet<PathBuf> = w.listed.iter().cloned().collect();
        rec.gone(gone_from(&root, sums, &w.tops, &listed));
    }
    if exact || (everything && w.undated == 0) {
        rec.phone_times();
    }
    problems.extend(rec.finish());
    problems.append(&mut w.left_out);
    let mut s = Summary {
        name,
        root,
        files: w.files,
        copied: w.copied.len(),
        errors: w.errors,
        data: Vec::new(),
        notes,
        problems,
        full: false,
        pick: Pick {
            files: true,
            apps: false,
            data: false,
            ..pick.clone()
        },
        report_saved: true,
    };
    // Checksums that were not saved give no true total.
    let held = saved_sums.map(|sums| held_files(&sums));
    write_report(&mut s, &w.copied, held);
    Ok(s)
}

/// The top folders of the phone in File transfer mode, on all its storages, for the folder
/// choice; "" stands for files not in any folder, as in `Pick::folders`. Only the top of each
/// storage is read: a size would need every file listed, which takes minutes this way.
pub fn mtp_folders() -> Result<Vec<String>, String> {
    futures_executor::block_on(folders_mtp())
}

async fn folders_mtp() -> Result<Vec<String>, String> {
    let devices = listed().map_err(phone)?;
    let found = only_phone(&devices, |d| d.vendor_id)?;
    let device = MtpDevice::open_by_location(found.location_id)
        .await
        .map_err(phone)?;
    let mut tops = BTreeSet::new();
    for storage in device.storages().await.map_err(phone)? {
        let listed = storage.collect_objects(None).await.map_err(phone)?;
        add_tops(
            &mut tops,
            listed
                .objects
                .iter()
                .map(|o| (o.filename.as_str(), o.is_folder())),
        );
    }
    Ok(tops.into_iter().collect())
}

/// Adds to `tops` what one storage's top holds, as (name, is a folder): each folder the backup
/// walks, and "" when a file there is backed up.
fn add_tops<'a>(tops: &mut BTreeSet<String>, top: impl IntoIterator<Item = (&'a str, bool)>) {
    for (name, folder) in top {
        if folder && !junk_folder(name) {
            tops.insert(name.to_string());
        } else if !folder && !is_junk(&format!("/sdcard/{name}")) {
            tops.insert(String::new());
        }
    }
}

/// True for a phone folder, by its path inside its storage, whose every file the backup skips,
/// such as `.cache`: the walk does not go into it, and the folder choice does not offer it.
fn junk_folder(path: &str) -> bool {
    is_junk(&format!("/sdcard/{path}/a"))
}

/// The top-level phone folders a walk for `pick` goes into, by their backup folder's name in
/// folded case, or None for all. A folder that holds no picked file is still listed when its
/// files are saved in the same backup folder as a picked one's, such as "dcim" beside "DCIM" or
/// "Music." beside "Music_": their names decide which of those files gets " (2)", so every file
/// keeps its name in the backup whatever is picked.
fn walked_tops(pick: &Pick) -> Option<HashSet<String>> {
    let tops = pick.wanted_tops()?;
    Some(tops.into_iter().map(top_in_backup).collect())
}

/// The backup folder, in folded case, of the top-level phone folder `name`.
fn top_in_backup(name: &str) -> String {
    fold_case(&natural("", &format!("{name}/a")))
}

/// Holds the names of the `folders` listed in the phone folder `rel` of `top`, before any file
/// next to them is named: a file whose name becomes a folder's on Windows, such as "a:b" beside
/// a folder "a_b", must not take that folder's place, or nothing inside it could be copied.
fn hold_listed_folders<'a>(
    names: &mut Names,
    (top, count): (&str, NameCount),
    rel: &str,
    folders: impl IntoIterator<Item = &'a str>,
) {
    for folder in folders {
        let inside = match rel {
            "" => format!("{folder}/a"),
            rel => format!("{rel}/{folder}/a"),
        };
        names.hold_folders(&natural_on(top, &inside, count));
    }
}

/// Moves files whose name ends in `.part-download` into this run's history. An older version
/// left such files when it crashed mid-download, but a phone file can carry the name too, so
/// none is deleted: a real one is copied again this run, and the old copy stays in history.
fn set_aside_old_partials(disk: &mut Disk, rec: &Recorder) {
    disk.files.retain(|p, _| {
        let partial = p.to_string_lossy().ends_with(OLD_PART);
        !(partial && rec.move_old(p).is_ok())
    });
}

/// The phone side failed, so the advice is about the phone.
fn phone(e: mtp_rs::Error) -> String {
    #[cfg(target_os = "linux")]
    if e.is_exclusive_access() {
        return HELD.to_string();
    }
    #[cfg(target_os = "linux")]
    if e.is_permission_denied() {
        return NO_ACCESS.to_string();
    }
    format!("{e}. Check the cable and that the phone is unlocked, then press Try again.")
}

/// Linux file managers open a phone in File transfer mode the moment it is plugged in, and hold it
/// until it is ejected; no other program can reach it meanwhile. The app never closes the other
/// program itself: the user may be copying files in it.
#[cfg(target_os = "linux")]
const HELD: &str = "Another program is using the phone, most likely your file manager. \
    Close the phone's window there and press Eject next to the phone, keep the cable in, then press \
    Try again.";

/// Linux lets a program open a phone in File transfer mode only once the system's MTP rules have
/// marked the phone as one, which happens as it is plugged in. A phone plugged in before the
/// rules were installed, or a computer without them, refuses the app; a new cable or a retry
/// would not help.
#[cfg(target_os = "linux")]
const NO_ACCESS: &str = "This computer did not let Phone Backup open the phone. Unplug the \
    phone, plug it in again, then press Try again. If this keeps happening, the computer is missing \
    the rules that let programs open phones in File transfer mode: install the libmtp-common \
    package (libmtp on Fedora), then plug the phone in again.";

/// Saves the ID `id` at the top of the phone's own storage (see `tag`). True only when the phone
/// then gives it back. A file of that name already there, which is not a valid ID, is left as it
/// is and nothing is saved.
async fn put_tag(device: &MtpDevice, id: &str) -> bool {
    let Ok(storages) = device.storages().await else {
        return false;
    };
    let types: Vec<StorageType> = storages.iter().map(|s| s.info().storage_type).collect();
    let Some(storage) = storages.get(main_storage(&types)) else {
        return false;
    };
    let Ok(top) = storage.collect_objects(None).await else {
        return false;
    };
    if top.objects.iter().any(|o| o.filename == tag::ON_PHONE) {
        return false;
    }
    let text = format!("{id}\n");
    let info = NewObjectInfo::file(tag::ON_PHONE, text.len() as u64);
    let data = stream::iter([Ok::<_, std::io::Error>(Bytes::from(text))]);
    if storage.upload(None, info, data).await.is_err() {
        return false;
    }
    matches!(read_tag(device).await, Ok(Some(back)) if back == id)
}

/// The ID Phone Backup saved at the top of the phone's own storage (see `tag`), or None when it
/// holds none. A file of that name too big to be one is not read. Err with [`NO_STORAGE`] for a
/// phone that shows no storage, so a locked phone stops the backup before any folder is chosen.
async fn read_tag(device: &MtpDevice) -> Result<Option<String>, String> {
    let failed = |e: mtp_rs::Error| {
        if lost(&e) {
            JobError::Disconnected.to_string()
        } else {
            phone(e)
        }
    };
    let storages = some_storage(storages(device).await.map_err(failed)?)?;
    let types: Vec<StorageType> = storages.iter().map(|s| s.info().storage_type).collect();
    let Some(storage) = storages.get(main_storage(&types)) else {
        return Ok(None);
    };
    let top = storage.collect_objects(None).await.map_err(failed)?;
    let Some(file) = top
        .objects
        .iter()
        .find(|o| o.filename == tag::ON_PHONE && !o.is_folder() && o.size <= 64)
    else {
        return Ok(None);
    };
    let bytes = storage.download_to_vec(file.handle).await.map_err(failed)?;
    Ok(tag::valid(&String::from_utf8_lossy(&bytes)))
}

/// True when the phone is gone or no longer answers: every later step would fail too.
fn lost(e: &mtp_rs::Error) -> bool {
    use mtp_rs::Error::*;
    matches!(
        e,
        Disconnected | DeviceReset | Timeout | NoDevice | Io { .. }
    )
}

/// The one device whose maker (`vendor`) may make phones. Err when there is none, or more than
/// one: two phones in File transfer mode cannot be told apart, so neither is guessed.
fn only_phone<T>(devices: &[T], vendor: impl Fn(&T) -> u16) -> Result<&T, &'static str> {
    let mut phones = devices.iter().filter(|d| is_phone(vendor(d)));
    match (phones.next(), phones.next()) {
        (Some(one), None) => Ok(one),
        (None, _) => Err(NO_PHONE),
        (Some(_), Some(_)) => Err(TWO_MTP),
    }
}

/// Walks every storage of the phone and copies the picked files that changed. With `exact`,
/// every copy in the backup carries the phone's time, so any other time means a change. With
/// "Check file contents" on, a file whose size and time are unchanged is downloaded again, as
/// the phone cannot hash it in this mode, and replaces the backup's copy only when its contents
/// differ from the copy's on this computer.
#[allow(clippy::too_many_arguments)]
async fn walk(
    device: &MtpDevice,
    root: &Path,
    pick: &Pick,
    disk: &Disk,
    exact: bool,
    rec: &Recorder,
    (names, cards): (&mut Names, &mut Names),
    (sums, journals): (&mut BTreeMap<BackupRel, String>, &mut Journals),
    w: &mut Walked,
    report: &dyn Fn(Msg),
) -> Result<(), String> {
    let mut seen = HashSet::new();
    let tops = walked_tops(pick);
    let count = name_count(root);
    // Locked since the start: a walk of no storage would find nothing and say every copy keeps
    // the phone's time.
    let storages = some_storage(storages(device).await.map_err(|e| {
        if lost(&e) {
            JobError::Disconnected.to_string()
        } else {
            phone(e)
        }
    })?)?;
    let types: Vec<StorageType> = storages.iter().map(|s| s.info().storage_type).collect();
    let main = main_storage(&types);
    for (n, storage) in storages.iter().enumerate() {
        // The phone's own storage goes in the same folder an ADB backup uses. Two cards with the
        // same name would share one folder and skip each other's files.
        let top = if n == main {
            "files".to_string()
        } else {
            let desc = safe_name(&storage.info().description);
            let dir = unclashed(&mut seen, Path::new(&format!("storage_{desc}")));
            dir.to_string_lossy().into_owned()
        };
        w.tops.push(top.clone());
        // A faulty phone can list a folder inside itself; each folder is walked once.
        let mut queued = HashSet::new();
        // The folder's path inside the storage goes along, for the folder and type choices.
        let mut stack: Vec<(Option<ObjectHandle>, String)> = vec![(None, String::new())];
        while let Some((parent, rel)) = stack.pop() {
            if hold() {
                return Err(JobError::Stopped.into());
            }
            // Total is unknown until the walk ends, so progress reports 0 for it.
            report(Msg::Progress {
                done: w.copied.len(),
                total: 0,
                now: format!("{top}/{rel}"),
            });
            let mut objects = match storage.collect_objects(parent).await {
                Ok(c) => {
                    if !c.skipped.is_empty() {
                        w.errors.push(format!(
                            "{top}/{rel}: {} items could not be read",
                            c.skipped.len()
                        ));
                    }
                    c.objects
                }
                Err(e) if lost(&e) => return Err(JobError::Disconnected.into()),
                Err(e) => {
                    w.errors.push(format!("{top}/{rel}: {e}"));
                    continue;
                }
            };
            // Sorted, so the same file gets the same " (2)" name on every run.
            objects.sort_by(|a, b| a.filename.cmp(&b.filename));
            hold_listed_folders(
                if n == main { &mut *names } else { &mut *cards },
                (&top, count),
                &rel,
                objects
                    .iter()
                    .filter(|o| o.is_folder())
                    .map(|o| o.filename.as_str()),
            );
            for file in objects.iter().filter(|o| !o.is_folder()) {
                let own = match rel.as_str() {
                    "" => format!("{top}/{}", file.filename),
                    rel => format!("{top}/{rel}/{}", file.filename),
                };
                if n == main { &mut *names } else { &mut *cards }.hold_own(&own);
            }
            let mut wanted = Vec::new();
            for obj in objects {
                let path = if rel.is_empty() {
                    obj.filename.clone()
                } else {
                    format!("{rel}/{}", obj.filename)
                };
                if obj.is_folder() {
                    // Its files would all be skipped, and a folder that cannot be read there
                    // must not keep the run from noting what the phone no longer has.
                    if junk_folder(&path) {
                        continue;
                    }
                    // A top folder that holds no picked file is not listed at all.
                    if rel.is_empty()
                        && tops
                            .as_ref()
                            .is_some_and(|t| !t.contains(&top_in_backup(&obj.filename)))
                    {
                        continue;
                    }
                    if first_visit(&mut queued, obj.handle) {
                        stack.push((Some(obj.handle), path));
                    } else {
                        w.errors
                            .push(format!("{top}/{path}: folder listed twice, skipped"));
                    }
                    continue;
                }
                if is_junk(&format!("/sdcard/{path}")) {
                    continue;
                }
                let on_phone = if n == main {
                    format!("/sdcard/{path}")
                } else {
                    format!("{top}/{path}")
                };
                if let Some(line) = broken_name(&on_phone) {
                    w.errors.push(line);
                    continue;
                }
                // Every listed file is named, picked or not, so each keeps its path.
                let own = format!("{top}/{path}");
                let local = if n == main {
                    names.claim(
                        &format!("/sdcard/{path}"),
                        &own,
                        &natural_on(&top, &path, count),
                    )
                } else {
                    cards.claim(&own, &own, &natural_on(&top, &path, count))
                };
                if !pick.wants(&path, obj.size) {
                    continue;
                }
                // A FAT32 drive holds no file of 4 GB or more: it is named, not tried.
                if disk.fat32 && obj.size > FAT32_MOST {
                    w.left_out.push(too_big_for_fat32(&on_phone));
                    continue;
                }
                let Some(local) = BackupRel::new(&local) else {
                    w.errors.push(not_saved_here(&on_phone));
                    continue;
                };
                let mut local = root.at(&local);
                // With scope "all", the file is kept sealed as X.pbenc.
                let seal = rec.seal_for(&local);
                if seal.is_some() {
                    local = crypt::sealed_path(&local);
                }
                w.files = w.files.saturating_add(1);
                w.listed.push(local.clone());
                let had = disk.stamp(&local);
                let phone_time = local_phone_time_seconds(obj.modified.as_ref());
                // A file sealed with the backup's password is compared by its plain size.
                let time = Times {
                    phone: phone_time,
                    exact,
                    fat: disk.fat,
                };
                let same = had.filter(|&(len, mtime)| {
                    plain_size(&local, len)
                        .is_some_and(|size| !should_copy(obj.size, size, mtime, &time))
                });
                if same.is_some() && !pick.check_contents {
                    keep(&local, same, phone_time, disk.fat, w);
                    continue;
                }
                wanted.push(Wanted {
                    obj,
                    local,
                    seal,
                    had,
                    phone_time,
                    same,
                });
            }
            // The sums of the folder's files sure to be replaced go first, in one write, so a
            // run cut off after a replace never leaves the old sum beside the new copy, and
            // `sha256sum -c` still passes. The walk lists a folder only once the one before is
            // copied, so it cannot drop the sums of several folders in one write.
            w.drop_sums(root, sums, &sure_to_change(&wanted))?;
            if !wanted.is_empty() {
                journals.save_first(root, names, cards)?;
            }
            let mut batch = Batch::default();
            let copied = copy_folder(storage, root, disk, rec, wanted, sums, &mut batch, w).await;
            // Whatever ended the folder's downloads (its last file, Stop, an unplug, a full
            // drive), those that came whole take their places, as each one did when it came
            // alone.
            let placed = w.place(root, sums, &mut batch, rec);
            copied.and(placed)?;
        }
    }
    Ok(())
}

/// Downloads the `wanted` files of one folder. They gather in `batch` and take their places when
/// it is full; the last ones are still in it at the end, however that came, and are for the
/// caller to place.
#[allow(clippy::too_many_arguments)]
async fn copy_folder<'k>(
    storage: &Storage,
    root: &Path,
    disk: &Disk,
    rec: &Recorder,
    wanted: Vec<Wanted<'k>>,
    sums: &mut BTreeMap<BackupRel, String>,
    batch: &mut Batch<'k>,
    w: &mut Walked,
) -> Result<(), String> {
    for f in wanted {
        // The sum of a copy the quick check calls the same; with none, the download
        // replaces the copy.
        let same_as = f.same.and_then(|_| backup_sum(&f.local));
        // Asked before it is downloaded, so a big file goes alone. Nothing waits through a pause.
        if !batch.takes(f.obj.size) || Cancel::current().paused() {
            w.place(root, sums, batch, rec)?;
        }
        // Pause waits between files, never inside a download.
        if hold() {
            return Err(JobError::Stopped.into());
        }
        if let Err(e) = no_link_to_write(root, &f.local) {
            w.errors.push(format!("{}: {e}", f.local.display()));
            continue;
        }
        // The walk copies as it lists, so room is checked file by file.
        let kept_copy = kept_bytes(f.had, disk.fat).unwrap_or(0);
        let needed = batch.room_needed(f.obj.size, &f.local, kept_copy);
        if let Some(full) = no_room(&f.local, needed, free_on(root)) {
            return Err(full);
        }
        let got = download(
            storage,
            f.obj.handle,
            f.obj.size,
            f.phone_time,
            &f.local,
            f.seal,
            same_as.as_deref(),
        );
        match got.await {
            Ok(Got::Kept(sum)) => {
                if let Some(sum) = sum {
                    w.sums.insert(f.local.clone(), sum);
                }
                keep(&f.local, f.same, f.phone_time, disk.fat, w);
            }
            Ok(Got::Ready(ready, sum)) => batch.add(f, ready, sum, kept_copy),
            Err(Fail::Lost) => return Err(JobError::Disconnected.into()),
            Err(Fail::Stopped) => return Err(JobError::Stopped.into()),
            Err(Fail::Other(e)) => w.errors.push(format!("{}: {e}", f.local.display())),
        }
    }
    Ok(())
}

/// Most files of one [`Batch`].
const BATCH_FILES: usize = 200;
/// Most bytes of one [`Batch`], as the phone lists them: what is downloaded again when the app is
/// killed before they take their places.
const BATCH_BYTES: u64 = 64 << 20;

/// Whole downloads of one folder's files, each waiting beside its place, to take their places
/// together (see [`Walked::place`]): their sums leave the checksum file in one save, and one
/// write of the run's log names them. Dropped instead, the downloads are removed.
#[derive(Default)]
struct Batch<'k> {
    /// Each file with its download and the checksum of that.
    files: Vec<(Wanted<'k>, Staged, String)>,
    /// The files' bytes on the phone.
    bytes: u64,
    /// The bytes history will take to keep the copies they replace.
    kept: u64,
}

impl<'k> Batch<'k> {
    /// True when a file of `size` bytes may join. An empty batch takes any, so a file bigger
    /// than a whole batch goes alone.
    fn takes(&self, size: u64) -> bool {
        self.files.is_empty()
            || self.files.len() < BATCH_FILES && self.bytes.saturating_add(size) <= BATCH_BYTES
    }

    fn add(&mut self, f: Wanted<'k>, ready: Staged, sum: String, kept_copy: u64) {
        self.bytes = self.bytes.saturating_add(f.obj.size);
        self.kept = self.kept.saturating_add(kept_copy);
        self.files.push((f, ready, sum));
    }

    /// The room on this computer that a download of `size` bytes for `local` needs beside this
    /// batch. The batch's own downloads are on the drive already, so its free room is without
    /// them, but the copies history will keep of what they replace are not.
    fn room_needed(&self, size: u64, local: &Path, kept_copy: u64) -> u64 {
        room_needed(size, local, Some(self.kept.saturating_add(kept_copy)))
    }
}

/// The journals of the two lists of renamed files, which the walk adds to before each folder's
/// downloads (see `checksums::RENAMED_JOURNAL`).
struct Journals {
    renamed: Journal,
    cards: Journal,
}

impl Journals {
    /// The backup's journals, after what a run that did not end left in them.
    fn open(root: &Path) -> io::Result<Self> {
        Ok(Journals {
            renamed: Journal::open(root, RENAMED)?,
            cards: Journal::open(root, CARD_NAMES)?,
        })
    }
    /// Adds the names given since last time to the journals of the lists of renamed files
    /// (`names` for the phone's own storage, `cards` for the others), before a download may take
    /// one: a run cut off after the download still finds the name next time, and the file is not
    /// copied again under another one.
    fn save_names(&mut self, root: &Path, names: &mut Names, cards: &mut Names) -> io::Result<()> {
        for (journal, names) in [(&mut self.renamed, names), (&mut self.cards, cards)] {
            let lines: String = names
                .changes()
                .into_iter()
                .map(|(local, remote)| name_change_line(local, remote))
                .collect();
            if !lines.is_empty() {
                journal.add(root, &lines)?;
            }
            names.saved();
        }
        Ok(())
    }

    /// [`Journals::save_names`], before a folder's files are copied. When it fails, the walk
    /// stops there: a copy whose name is not saved could come again under another name next
    /// time. The save after the walk then tries again.
    fn save_first(
        &mut self,
        root: &Path,
        names: &mut Names,
        cards: &mut Names,
    ) -> Result<(), String> {
        self.save_names(root, names, cards).map_err(|e| {
            format!(
                "Cannot save the list of renamed files in {} ({e}). Close any program using it, then press Try again.",
                root.display()
            )
        })
    }
}

/// A picked file of one folder that the walk downloads, once the folder is listed.
struct Wanted<'k> {
    obj: mtp_rs::mtp::ObjectInfo,
    /// Its place in the backup, sealed or not.
    local: PathBuf,
    seal: Option<&'k crypt::Key>,
    /// The size and time of the backup's copy, when it has one.
    had: Option<(u64, i64)>,
    phone_time: Option<i64>,
    /// `had`, when the quick check calls the copy the same as the phone's file.
    same: Option<(u64, i64)>,
}

/// The copies of a folder's `wanted` files sure to be replaced, whose sums leave the checksum
/// file before the folder's downloads. A copy the quick check calls the same is only compared
/// ("check contents"): its sum stays unless its download differs (see `Walked::place`), so a
/// folder in which nothing changed leaves the checksum file alone.
fn sure_to_change<'a>(wanted: &'a [Wanted<'_>]) -> Vec<&'a Path> {
    wanted
        .iter()
        .filter(|f| f.same.is_none())
        .map(|f| f.local.as_path())
        .collect()
}

/// Notes the backup's copy at `local` as up to date, first giving it the phone's time when
/// the quick check found it the `same` with another time.
fn keep(
    local: &Path,
    same: Option<(u64, i64)>,
    phone_time: Option<i64>,
    fat: bool,
    w: &mut Walked,
) {
    if let Some((_, mtime)) = same
        && !redate(local, phone_time, mtime, fat)
    {
        w.undated = w.undated.saturating_add(1);
    }
    w.kept.push(local.to_path_buf());
}

/// The problem line for a phone file whose path has a line break, in its own name or a
/// folder's: the backup's lists keep one file a line, so it is not backed up. None for any
/// other path.
fn broken_name(on_phone: &str) -> Option<String> {
    on_phone
        .contains(['\n', '\r'])
        .then(|| not_backed_up(on_phone))
}

/// The problem note for `bad` lines of the list of SD card names that could not be read, or None.
fn card_names_damage_note(bad: usize) -> Option<String> {
    (bad > 0).then(|| {
        format!(
            "{} of the list of SD card names could not be read and {} left out, so {} may be copied again under a new name.",
            match bad {
                1 => "1 line".to_string(),
                n => format!("{} lines", count(n)),
            },
            if bad == 1 { "was" } else { "were" },
            if bad == 1 { "the file it named" } else { "the files they named" },
        )
    })
}

/// The problem note when the list of SD card names could not be saved.
fn card_names_lost(e: &io::Error) -> String {
    format!(
        "The list of SD card names could not be saved ({e}), so the SD card files whose names had to change may be copied again under a new name next time."
    )
}

/// True the first time the folder `handle` is met, so it is walked once even when a faulty phone
/// lists it again, inside itself or elsewhere.
fn first_visit(queued: &mut HashSet<ObjectHandle>, handle: ObjectHandle) -> bool {
    queued.insert(handle)
}

/// Which of the phone's storages, by their `types`, is its own (the one an ADB backup reads as
/// /sdcard): the first that is not removable. Some phones and drivers list an SD card first.
/// The first storage when none says what it is.
fn main_storage(types: &[StorageType]) -> usize {
    types
        .iter()
        .position(|t| matches!(t, StorageType::FixedRam | StorageType::FixedRom))
        .unwrap_or(0)
}

/// Why a download did not take its place.
enum Fail {
    Lost,
    Stopped,
    Other(String),
}

impl From<std::io::Error> for Fail {
    fn from(e: std::io::Error) -> Self {
        Fail::Other(e.to_string())
    }
}

impl From<mtp_rs::Error> for Fail {
    fn from(e: mtp_rs::Error) -> Self {
        if lost(&e) {
            Fail::Lost
        } else {
            Fail::Other(e.to_string())
        }
    }
}

/// Downloads one file beside its place and, once it is whole, hands it back ready to take it
/// (see `Walked::place`). `local` ends in `.pbenc` when it is sealed with `seal`: then the
/// bytes are sealed as they arrive, and never reach the drive open. The copy keeps `phone_time`,
/// the file's time on the phone, when the phone gave one.
///
/// With `same_as`, the SHA-256 of the backup's copy, the file is first only compared: its bytes
/// are hashed as they arrive and nothing is written here. When they are the copy's, it stays. When
/// not, the file is downloaded once more, to be kept, with every check made again: it may have
/// changed in between, so nothing of the first download counts for the second.
async fn download(
    storage: &Storage,
    handle: ObjectHandle,
    size: u64,
    phone_time: Option<i64>,
    local: &Path,
    seal: Option<&crypt::Key>,
    same_as: Option<&str>,
) -> Result<Got, Fail> {
    if let Some(same_as) = same_as {
        let mut hashed = Tee::new(io::sink(), true);
        receive(storage, handle, size, phone_time, &mut hashed).await?;
        let sum = hashed.finish().1;
        if let Some(sum) = sum.filter(|sum| sum.eq_ignore_ascii_case(same_as)) {
            // A plain copy's checksum is that of the file's own bytes; a sealed copy's is of its
            // sealed bytes, which are not read here.
            return Ok(Got::Kept(seal.is_none().then_some(sum)));
        }
        // No download runs now, so Pause can wait here too.
        if hold() {
            return Err(Fail::Stopped);
        }
    }
    if let Some(dir) = local.parent() {
        fs::create_dir_all(dir)?;
    }
    let mut staged = Staged::new(local)?;
    let mut out = Incoming::new(
        staged.file()?,
        seal.map(|key| (key, local)),
        same_as.is_some(),
    )?;
    receive(storage, handle, size, phone_time, &mut out).await?;
    // Only now is the copy ended: one that failed a check does not open when it is sealed.
    let (_, Sums { own, sum }) = out.finish()?;
    // Changed back since it was compared: the copy stays after all.
    if let Some(same_as) = same_as
        && own.is_some_and(|own| own.eq_ignore_ascii_case(same_as))
    {
        return Ok(Got::Kept(seal.is_none().then_some(sum)));
    }
    date(&mut staged, phone_time)?;
    Ok(Got::Ready(staged, sum))
}

/// Downloads one file of `size` bytes, dated `phone_time`, into `out`. Ok only when it came whole
/// and the phone says it is still the file that was listed.
async fn receive(
    storage: &Storage,
    handle: ObjectHandle,
    size: u64,
    phone_time: Option<i64>,
    out: &mut impl Write,
) -> Result<(), Fail> {
    #[cfg(test)]
    if tests::UNPLUGGED.get() {
        return Err(Fail::Lost);
    }
    let mut dl = storage.download(handle, ByteRange::Full).await?;
    let mut got = 0;
    while let Some(chunk) = dl.next_chunk().await {
        if stopped() {
            return Err(Fail::Stopped);
        }
        let chunk = chunk?;
        got = counted(got, chunk.len(), size)?;
        out.write_all(&chunk)?;
    }
    if got != size {
        return Err(Fail::Other(format!("arrived with {got} of {size} bytes")));
    }
    // A file written to while it downloads can arrive whole in length but mixed in content; the
    // phone's word on it afterwards is the only check File transfer mode offers.
    let after = match storage.get_object_info(handle).await {
        Ok(info) => (info.size, local_phone_time_seconds(info.modified.as_ref())),
        Err(e) if lost(&e) => return Err(Fail::Lost),
        // Gone, replaced under a new handle, or not answered: the copy is not trusted.
        Err(_) => return Err(Fail::Other(UNCHECKED.into())),
    };
    if !unchanged_during_copy((size, phone_time), after) {
        return Err(Fail::Other(CHANGED.into()));
    }
    Ok(())
}

/// What became of a whole download, with the checksum of the copy the backup keeps, as
/// `checksums.sha256` lists it, when it is known without reading the copy again.
enum Got {
    /// It held what the backup's copy holds, so that copy stays.
    Kept(Option<String>),
    /// It differs, and waits beside the copy to take its place (see `Walked::place`).
    Ready(Staged, String),
}

/// Puts the whole download `ready` in its place at `local`, after the older copy has moved into
/// history. The change is in the run's log already, so a crash right after still finds it in
/// this run. A copy moved into history comes back when the download cannot take its place.
fn take_place(ready: Staged, local: &Path, sealed: bool, rec: &Recorder) -> io::Result<()> {
    // The copy left in the other form by a password change that was cut short.
    let aside = match sealed {
        true => Some(plain_path(local)),
        false => locked_beside(local),
    };
    rec.replace(local, aside.as_deref(), || ready.commit())
}

/// The bytes received once a `chunk` more of a file listed at `size` has arrived after `got`.
/// A phone that sends more than it listed is stopped before the extra is written.
fn counted(got: u64, chunk: usize, size: u64) -> Result<u64, Fail> {
    let got = got.saturating_add(u64::try_from(chunk).unwrap_or(u64::MAX));
    if got > size {
        return Err(Fail::Other(format!(
            "sent more than the {size} bytes the phone listed"
        )));
    }
    Ok(got)
}

/// Why `local`, `needed` bytes long, is not downloaded: the computer's drive has `free` bytes,
/// too few to leave the room the USB-debugging backup keeps. None when it fits or the drive does
/// not say.
fn no_room(local: &Path, needed: u64, free: Option<u64>) -> Option<String> {
    let free = free.filter(|_| !fits(needed, free))?;
    Some(format!(
        "Not enough space on this computer: {} needs {}, but only {} is free. Free up space or choose another folder, then back up again. The files copied so far are kept.",
        local.display(),
        size(needed),
        size(free)
    ))
}

/// The room on this computer a download of `size` bytes for `local` takes while it is made: the
/// one copy that is written, with what sealing adds to it, and the `kept_copy` bytes of a full
/// copy that history keeps of the file it replaces, on a drive without hard links (FAT, exFAT).
fn room_needed(size: u64, local: &Path, kept_copy: Option<u64>) -> u64 {
    size.saturating_add(sealing_adds(local, size).unwrap_or(0))
        .saturating_add(kept_copy.unwrap_or(0))
}

/// True when a file's size and phone time after its download are those the walk listed. A
/// phone that gives no time is judged by size alone.
fn unchanged_during_copy(before: (u64, Option<i64>), after: (u64, Option<i64>)) -> bool {
    before == after
}

/// Dates the whole download in `staged` with the phone's time when the phone gave one, as a copy
/// over USB debugging is. Without one it keeps its own, the moment it was written.
fn date(staged: &mut Staged, phone_time: Option<i64>) -> std::io::Result<()> {
    if let Some(t) = phone_time.and_then(system_time) {
        staged.file()?.set_modified(t)?;
    }
    Ok(())
}

/// Gives a copy already in the backup the phone's time, when the phone gave one and the copy's
/// differs: older versions dated each copy with the day it was downloaded. Only the time
/// changes. False when the copy's time could not be changed; it keeps its date until the next
/// backup tries again.
fn redate(local: &Path, phone_time: Option<i64>, copy_time: i64, fat: bool) -> bool {
    match phone_time {
        Some(t) if times_differ(t, copy_time, fat) => system_time(t).is_some_and(|t| {
            fs::File::options()
                .write(true)
                .open(local)
                .and_then(|f| f.set_modified(t))
                .is_ok()
        }),
        _ => true,
    }
}

/// What `should_copy` knows of a phone file's time and of the backup.
struct Times {
    /// The file's time on the phone, when the phone gave one.
    phone: Option<i64>,
    /// Every copy in the backup carries the phone's time (see `keeps_phone_times`).
    exact: bool,
    /// The backup's drive is FAT or exFAT (see `times_differ`).
    fat: bool,
}

/// True when the phone's file must be copied: its size differs, the phone gives no time for it
/// (so nothing shows it is the same), or its time differs from the copy's by more than the drive
/// explains. Until the backup keeps phone times (`exact`), a copy may carry the day it was
/// downloaded, so only a phone time newer than that counts; such a copy is given the phone's
/// time instead.
fn should_copy(phone_size: u64, backup_size: u64, backup_time: i64, time: &Times) -> bool {
    let Some(phone) = time.phone else {
        return true;
    };
    phone_size != backup_size
        || (time.exact || phone > backup_time) && times_differ(phone, backup_time, time.fat)
}

/// True when every copy of a phone file in the backup at `root` carries the phone's time: a
/// finished File transfer backup that looked at every file has given each copy its phone time.
fn keeps_phone_times(root: &Path) -> bool {
    runs(root).iter().any(|r| r.finished && r.phone_times)
}

fn phone_time_seconds(
    modified: Option<&mtp_rs::mtp::DateTime>,
    offset: mtp_rs::mtp::UtcOffset,
) -> Option<i64> {
    modified?.to_unix_seconds_with_fallback(offset)
}

fn local_phone_time_seconds(modified: Option<&mtp_rs::mtp::DateTime>) -> Option<i64> {
    phone_moment(modified, pc_utc_offset_minutes_at)
}

/// The moment of a phone's file time. A time that carries its own offset from UTC is already a
/// moment; one with none is the clock time where this computer is, `offset_at` giving its offset.
fn phone_moment(
    modified: Option<&mtp_rs::mtp::DateTime>,
    offset_at: impl Fn(i64) -> Option<i16>,
) -> Option<i64> {
    let at = phone_time_seconds(modified, mtp_rs::mtp::UtcOffset::UTC)?;
    if modified?.offset.is_some() {
        return Some(at);
    }
    utc_of_local(at, offset_at)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backup::checksums::{backup_rel, load_sums, sha256, update_sums, write_sums};
    use crate::disk::{After, Killable, at_each_step, cut_off, every_file, files_holding};
    use crate::password::hex;
    use sha2::Digest;

    /// When the clocks of central Europe move on and back in 2026: 01:00 UTC on 29 March and
    /// on 25 October.
    const SPRING: i64 = 1_774_746_000;
    const AUTUMN: i64 = 1_792_890_000;

    /// Central Europe's offset from UTC in minutes, in 2026.
    fn europe(utc: i64) -> Option<i16> {
        Some(if (SPRING..AUTUMN).contains(&utc) {
            120
        } else {
            60
        })
    }

    #[test]
    fn a_phone_time_near_a_clock_change_reads_as_its_own_moment() {
        let hour = 3600;
        // 01:30 on the clock in spring, half an hour before it moves on: 00:30 UTC.
        assert_eq!(
            utc_of_local(SPRING + hour / 2, europe),
            Some(SPRING - hour / 2)
        );
        // 03:30, after it moved on: 01:30 UTC.
        assert_eq!(
            utc_of_local(SPRING + 5 * hour / 2, europe),
            Some(SPRING + hour / 2)
        );
        // 01:30 on the clock in autumn, an hour and a half before it moves back: 23:30 UTC.
        assert_eq!(
            utc_of_local(AUTUMN + hour / 2, europe),
            Some(AUTUMN - 3 * hour / 2)
        );
        // Far from any change.
        assert_eq!(
            utc_of_local(SPRING + 100 * hour, europe),
            Some(SPRING + 98 * hour)
        );
    }

    #[test]
    fn a_phone_time_with_its_own_offset_is_not_shifted_again() {
        use mtp_rs::mtp::{DateTime, UtcOffset};
        let at = |hour, offset: Option<i16>| {
            let mut t = DateTime::new(2026, 6, 15, hour, 0, 0).unwrap();
            t.offset = offset.map(|m| UtcOffset::from_minutes(m).unwrap());
            t
        };
        // 12:00 in central Europe in summer is 10:00 UTC, whatever this computer's offset.
        let moment = at(10, Some(0)).to_unix_seconds_with_fallback(UtcOffset::UTC);

        assert_eq!(phone_moment(Some(&at(12, Some(120))), europe), moment);
        assert_eq!(phone_moment(Some(&at(10, Some(0))), europe), moment);
        // With no offset it is the clock time here: 12:00 in summer.
        assert_eq!(phone_moment(Some(&at(12, None)), europe), moment);
    }

    const PHONE_TIME: i64 = 1_600_000_000;

    /// A finished download of `bytes` waiting beside `local`.
    fn downloaded(local: &Path, bytes: &[u8]) -> Staged {
        let mut staged = Staged::new(local).unwrap();
        staged.file().unwrap().write_all(bytes).unwrap();
        staged
    }

    /// Places the download `ready` of `local`, new in the backup or not, as a batch of its own.
    fn place(ready: Staged, local: &Path, new: bool, rec: &Recorder) -> io::Result<()> {
        let root = local.ancestors().find(|p| p.join("files").is_dir());
        let mut f = compared(local);
        f.same = None;
        if new {
            f.had = None;
        }
        let mut batch = Batch::default();
        batch.add(f, ready, String::new(), 0);
        let mut w = Walked::default();
        w.place(root.unwrap(), &mut BTreeMap::new(), &mut batch, rec)
            .map_err(io::Error::other)?;
        w.errors.pop().map_or(Ok(()), |e| Err(io::Error::other(e)))
    }

    fn time_of(path: &Path) -> std::time::SystemTime {
        fs::metadata(path).unwrap().modified().unwrap()
    }

    #[test]
    fn a_download_cut_off_at_any_step_leaves_one_whole_copy_and_its_history_agrees() {
        for n in 0.. {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let local = root.join("files/a.jpg");
            fs::create_dir_all(root.join("files")).unwrap();
            fs::write(&local, "old").unwrap();
            let rec = Recorder::named(root, "r1", 1);
            let ready = downloaded(&local, b"new");

            let (placed, cut) = cut_off(n, After::Works, || place(ready, &local, false, &rec));
            rec.finish();

            let kept = root.join("history/r1/files/a.jpg");
            let listed = runs(root).iter().any(|r| !r.replaced.is_empty());
            if placed.is_ok() {
                assert_eq!(fs::read_to_string(&local).unwrap(), "new", "step {n}");
                assert_eq!(fs::read_to_string(&kept).unwrap(), "old", "step {n}");
                assert!(listed, "step {n}");
            } else {
                assert_eq!(fs::read_to_string(&local).unwrap(), "old", "step {n}");
                assert!(
                    !kept.exists(),
                    "step {n}: history kept a copy nothing replaced"
                );
                assert!(!listed, "step {n}: the run lists a copy nothing replaced");
            }
            let names: Vec<_> = fs::read_dir(root.join("files"))
                .unwrap()
                .map(|e| e.unwrap().file_name())
                .collect();
            assert_eq!(names, ["a.jpg"], "step {n}");
            if !cut {
                break;
            }
        }
    }

    #[test]
    fn sums_that_cannot_be_written_stay_as_the_checksum_file_still_has_them() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let local = root.join("files/a.jpg");
        let mut sums = BTreeMap::from([(BackupRel::fixed("files/a.jpg"), "1".repeat(64))]);
        // A folder where the checksum file goes: nothing can be written there.
        fs::create_dir_all(root.join(crate::backup::CHECKSUMS).join("x")).unwrap();

        assert!(drop_sums(root, &mut sums, &[&local], &mut Held::default()).is_err());
        assert!(sums.contains_key("files/a.jpg"));
    }

    #[test]
    fn a_walk_stopped_after_the_first_file_of_a_folder_keeps_every_other_sum() {
        // With "check contents" on, every file of the folder is listed to compare, so all their
        // sums leave the checksum file before the first download. Stop comes after the first.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let paths: Vec<PathBuf> = ["a", "b", "c"]
            .iter()
            .map(|n| root.join(format!("files/DCIM/{n}.jpg")))
            .collect();
        fs::create_dir_all(root.join("files/DCIM")).unwrap();
        for p in &paths {
            fs::write(p, "old").unwrap();
        }
        update_sums(root, &[], &paths, &|_| {}).unwrap();
        let mut sums = load_sums(root).unwrap();
        let disk = Disk::read(root);
        let rec = Recorder::named(root, "r1", 1);
        let mut w = Walked::default();

        let replacing: Vec<&Path> = paths.iter().map(PathBuf::as_path).collect();
        w.drop_sums(root, &mut sums, &replacing).unwrap();
        place(downloaded(&paths[0], b"new"), &paths[0], false, &rec).unwrap();
        w.sums.insert(paths[0].clone(), sha256(&paths[0]).unwrap());
        w.copied.push(paths[0].clone());
        // Stopped here: b and c were never downloaded.
        let (_, saved) = w
            .save_sums(root, sums, false, &disk, &rec, &|_| {})
            .unwrap();

        // A restore leaves out any file with no sum (`not_whole`), so each keeps one.
        for p in &paths {
            let key = backup_rel(root, p).unwrap();
            assert_eq!(saved.get(&key), Some(&sha256(p).unwrap()), "{key}");
        }
        assert_eq!(load_sums(root).unwrap(), saved);
        let checked = crate::backup::checksums::verify(root, &|_| {});
        assert!(checked.is_ok(), "{checked:?}");
    }

    /// A folder's three files `a`, `b` and `c` in the backup at `root`, with their sums, each
    /// listed to download as a copy the quick check calls the same: "check contents" is on.
    fn compared_folder(root: &Path) -> (Vec<PathBuf>, BTreeMap<BackupRel, String>) {
        let paths: Vec<PathBuf> = ["a", "b", "c"]
            .iter()
            .map(|n| root.join(format!("files/DCIM/{n}.jpg")))
            .collect();
        fs::create_dir_all(root.join("files/DCIM")).unwrap();
        for p in &paths {
            fs::write(p, "old").unwrap();
        }
        update_sums(root, &[], &paths, &|_| {}).unwrap();
        (paths, load_sums(root).unwrap())
    }

    fn compared(local: &Path) -> Wanted<'static> {
        let mut obj = mtp_rs::mtp::ObjectInfo::default();
        obj.size = 3;
        let had = Some((3, PHONE_TIME));
        Wanted {
            obj,
            local: local.to_path_buf(),
            seal: None,
            had,
            phone_time: Some(PHONE_TIME),
            same: had,
        }
    }

    #[test]
    fn a_folder_only_compared_for_its_contents_leaves_the_checksum_file_alone() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let (paths, mut sums) = compared_folder(root);
        let before = fs::read(root.join(CHECKSUMS)).unwrap();
        let wanted: Vec<Wanted> = paths.iter().map(|p| compared(p)).collect();
        let mut w = Walked::default();

        w.drop_sums(root, &mut sums, &sure_to_change(&wanted))
            .unwrap();

        // Each download may match its copy, so no sum is taken out before one differs.
        assert!(w.held.is_empty());
        assert!(!w.sums_written);
        assert_eq!(fs::read(root.join(CHECKSUMS)).unwrap(), before);
    }

    #[test]
    fn a_compared_copy_that_differs_loses_its_sum_just_before_it_is_replaced() {
        for after in [After::Fails, After::Works] {
            for n in 0.. {
                let dir = tempfile::tempdir().unwrap();
                let root = dir.path();
                let (paths, mut sums) = compared_folder(root);
                let disk = Disk::read(root);
                let mut w = Walked::default();

                let (_, cut) = cut_off(n, after, || -> io::Result<()> {
                    let rec = Recorder::named(root, "r1", 1);
                    let wanted: Vec<Wanted> = paths.iter().map(|p| compared(p)).collect();
                    w.drop_sums(root, &mut sums, &sure_to_change(&wanted))
                        .map_err(io::Error::other)?;
                    for (n, f) in wanted.into_iter().enumerate() {
                        // b differs on the phone; a and c match their copies and are kept.
                        if n != 1 {
                            w.kept.push(f.local);
                            continue;
                        }
                        let mut staged = Staged::new(&f.local)?;
                        staged.file()?.write_all(b"new")?;
                        let sum = hex(&sha2::Sha256::digest(b"new"));
                        let mut batch = Batch::default();
                        batch.add(f, staged, sum, 0);
                        w.place(root, &mut sums, &mut batch, &rec)
                            .map_err(io::Error::other)?;
                    }
                    w.save_sums(root, sums.clone(), false, &disk, &rec, &|_| {})?;
                    Ok(())
                });

                assert_eq!(refused_by_sha256sum(root), None, "step {n}, {after:?}");
                if !cut {
                    assert!(w.errors.is_empty(), "{:?}", w.errors);
                    let saved = load_sums(root).unwrap();
                    for p in &paths {
                        let key = backup_rel(root, p).unwrap();
                        assert_eq!(saved.get(&key), Some(&sha256(p).unwrap()), "{key}");
                    }
                    assert_eq!(fs::read_to_string(&paths[1]).unwrap(), "new");
                    break;
                }
            }
        }
    }

    #[test]
    fn a_replaced_file_never_keeps_its_old_sum_when_the_run_ends_before_saving_sums() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let local = root.join("files/a.jpg");
        fs::create_dir_all(root.join("files")).unwrap();
        fs::write(&local, "old").unwrap();
        update_sums(root, &[], std::slice::from_ref(&local), &|_| {}).unwrap();
        let mut sums = load_sums(root).unwrap();
        let rec = Recorder::named(root, "r1", 1);

        drop_sums(root, &mut sums, &[&local], &mut Held::default()).unwrap();
        place(downloaded(&local, b"new"), &local, false, &rec).unwrap();
        // The app ends here. The next run finds the copy up to date, so it is only kept.
        drop(rec);
        update_sums(root, &[], std::slice::from_ref(&local), &|_| {}).unwrap();

        let checked = crate::backup::checksums::verify(root, &|_| {});
        assert!(checked.is_ok(), "{checked:?}");
    }

    /// Why `sha256sum -c` would refuse the backup's checksum file, as GNU Coreutils reads it: no
    /// line to check, a line it cannot read, or a file whose contents differ. None when it passes,
    /// or when there is no checksum file, as in a backup with no checksums yet. Where the
    /// `sha256sum` command is found, it checks the file too.
    fn refused_by_sha256sum(root: &Path) -> Option<String> {
        let text = fs::read_to_string(root.join(crate::backup::CHECKSUMS)).ok()?;
        if text.is_empty() {
            return Some("the checksum file is empty".into());
        }
        for line in text.lines() {
            let Some((sum, path)) = line.split_once("  ") else {
                return Some(format!("cannot read the line {line:?}"));
            };
            match sha256(&root.join(path)) {
                Ok(s) if s == sum => {}
                found => return Some(format!("{path}: {found:?} is not {sum}")),
            }
        }
        let gnu = std::process::Command::new("sha256sum")
            .args(["--quiet", "-c", crate::backup::CHECKSUMS])
            .current_dir(root)
            .output();
        match gnu {
            Ok(out) if !out.status.success() => {
                Some(String::from_utf8_lossy(&out.stderr).into_owned())
            }
            _ => None,
        }
    }

    #[test]
    fn a_run_cut_off_while_replacing_every_listed_file_leaves_checksums_sha256sum_accepts() {
        for after in [After::Fails, After::Works] {
            for n in 0.. {
                let dir = tempfile::tempdir().unwrap();
                let root = dir.path();
                fs::create_dir_all(root.join("files")).unwrap();
                let all = [root.join("files/a.jpg"), root.join("files/b.jpg")];
                for path in &all {
                    fs::write(path, "old").unwrap();
                }
                update_sums(root, &[], &all, &|_| {}).unwrap();
                let mut sums = load_sums(root).unwrap();

                let (_, cut) = cut_off(n, after, || -> io::Result<()> {
                    let rec = Recorder::named(root, "r1", 1);
                    drop_sums(root, &mut sums, &[&all[0], &all[1]], &mut Held::default())?;
                    for path in &all {
                        let mut staged = Staged::new(path)?;
                        staged.file()?.write_all(b"new")?;
                        place(staged, path, false, &rec)?;
                    }
                    update_sums(root, &all, &all, &|_| {})?;
                    Ok(())
                });

                let refused = refused_by_sha256sum(root);
                assert_eq!(refused, None, "step {n}, {after:?}");
                if !cut {
                    assert!(root.join(crate::backup::CHECKSUMS).exists());
                    break;
                }
            }
        }
    }

    /// Every line of the backup's checksum file that `sha256sum -c` would call FAILED: a file
    /// that is not there, or whose SHA-256 is not the one the line gives.
    fn sha256sum_c_fails(root: &Path) -> Vec<String> {
        fs::read_to_string(root.join(CHECKSUMS))
            .unwrap_or_default()
            .lines()
            .filter(|l| {
                let (sum, path) = l.split_at(64);
                let path = path.strip_prefix("  ").unwrap();
                sha256(&root.join(path)).ok().as_deref() != Some(sum)
            })
            .map(str::to_string)
            .collect()
    }

    #[test]
    fn a_walk_cut_short_after_some_replaced_files_leaves_a_checksum_file_sha256sum_passes() {
        // Four folders of three files each, all changed on the phone. The walk drops each
        // folder's sums, then downloads its files, as `walk` does; it is cut off at every file.
        let folders: Vec<Vec<String>> = (0..4)
            .map(|f| (0..3).map(|n| format!("files/{f}/{n}.jpg")).collect())
            .collect();
        let all: Vec<&String> = folders.iter().flatten().collect();
        for cut in 0..=all.len() {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let paths: Vec<PathBuf> = all.iter().map(|p| root.join(p)).collect();
            for p in &paths {
                fs::create_dir_all(p.parent().unwrap()).unwrap();
                fs::write(p, "old").unwrap();
            }
            update_sums(root, &[], &paths, &|_| {}).unwrap();
            let mut sums = load_sums(root).unwrap();
            let rec = Recorder::named(root, "r1", 1);
            let mut placed = 0;

            'walk: for folder in &folders {
                let locals: Vec<PathBuf> = folder.iter().map(|p| root.join(p)).collect();
                let replacing: Vec<&Path> = locals.iter().map(PathBuf::as_path).collect();
                drop_sums(root, &mut sums, &replacing, &mut Held::default()).unwrap();
                for local in &locals {
                    if placed == cut {
                        break 'walk;
                    }
                    place(downloaded(local, b"new"), local, false, &rec).unwrap();
                    placed += 1;
                }
            }
            // The app ends here, before the sums of the new copies are saved.
            std::mem::forget(rec);

            assert_eq!(
                sha256sum_c_fails(root),
                Vec::<String>::new(),
                "cut at {cut}"
            );
            // With no line left the file is gone, since `sha256sum -c` refuses an empty one.
            let listed = fs::read_to_string(root.join(CHECKSUMS)).unwrap_or_default();
            // Only the folders the walk never reached keep their lines, and those still hold.
            let reached = (cut / 3 + 1).min(folders.len());
            assert_eq!(
                listed.lines().count(),
                3 * (folders.len() - reached),
                "cut at {cut}"
            );
        }
    }

    #[test]
    fn sums_are_dropped_in_one_write_for_each_folder_with_files_to_replace() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let files: Vec<PathBuf> = (0..5)
            .map(|n| root.join(format!("files/{n}/a.jpg")))
            .collect();
        for f in &files {
            fs::create_dir_all(f.parent().unwrap()).unwrap();
            fs::write(f, "old").unwrap();
        }
        update_sums(root, &[], &files, &|_| {}).unwrap();
        let mut sums = load_sums(root).unwrap();

        let written: usize = files
            .iter()
            .map(|f| usize::from(drop_sums(root, &mut sums, &[f], &mut Held::default()).unwrap()))
            .sum();
        // A folder with nothing listed to replace writes nothing.
        let none = drop_sums(
            root,
            &mut sums,
            &[&root.join("files/new.jpg")],
            &mut Held::default(),
        )
        .unwrap();

        assert_eq!((written, none), (5, false));
        assert!(load_sums(root).unwrap().is_empty());
    }

    #[test]
    fn a_new_file_killed_right_after_it_took_its_place_is_still_listed_as_added() {
        let app = Killable::new(
            "backup::mtp::tests::a_new_file_killed_right_after_it_took_its_place_is_still_listed_as_added",
            |root| {
                let local = root.join("files/b.jpg");
                let rec = Recorder::named(root, "r1", 1);
                place(downloaded(&local, b"new"), &local, true, &rec).unwrap();
                rec.finish();
            },
        );
        for n in 0.. {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            fs::create_dir_all(root.join("files")).unwrap();

            let killed = app.run(n, root);

            if root.join("files/b.jpg").exists() {
                let added: Vec<String> = runs(root)
                    .iter()
                    .flat_map(|r| r.added.iter().map(|(p, _)| p.to_string()))
                    .collect();
                assert_eq!(added, ["files/b.jpg"], "step {n}");
            }
            if !killed {
                break;
            }
        }
    }

    #[test]
    fn a_copy_plain_or_sealed_keeps_the_phones_time_and_is_listed_by_its_own_sum() {
        use crate::password::{Scope, forget, set_password};
        let phone = Phone::new();
        let dest = tempfile::tempdir().unwrap();
        let dated = |name: &str| {
            phone.put(name, name);
            let photo = phone.dir.path().join("DCIM").join(name);
            let photo = fs::File::options().write(true).open(photo).unwrap();
            photo
                .set_modified(system_time(PHONE_TIME).unwrap())
                .unwrap();
        };
        let kept_right = |root: &Path, rel: &str| {
            let (at, sums) = (root.join(rel), load_sums(root).unwrap());
            assert_eq!(Some(time_of(&at)), system_time(PHONE_TIME), "{rel}");
            assert_eq!(sums[rel], sha256(&at).unwrap(), "{rel}");
        };
        dated("a.jpg");
        let root = back_up(dest.path(), false).unwrap().root;
        kept_right(&root, "files/DCIM/a.jpg");

        set_password(&root, "pw", Scope::All).unwrap();
        let s = back_up(dest.path(), false).unwrap();

        assert!(s.errors.is_empty(), "{:?}", s.errors);
        kept_right(&root, "files/DCIM/a.jpg.pbenc");
        assert!(!root.join("files/DCIM/a.jpg").exists());
        forget(&root);
    }

    #[test]
    fn an_unknown_phone_time_leaves_the_copy_time_alone() {
        let dir = tempfile::tempdir().unwrap();
        let local = dir.path().join("a.jpg");
        let mut staged = downloaded(&local, b"photo");
        let written = time_of(staged.path());

        date(&mut staged, None).unwrap();
        staged.commit().unwrap();

        assert_eq!(time_of(&local), written);
    }

    #[test]
    fn a_copy_dated_the_day_it_was_downloaded_gets_the_phone_time() {
        let dir = tempfile::tempdir().unwrap();
        let local = dir.path().join("a.jpg");
        fs::write(&local, "photo").unwrap();
        let downloaded_at = crate::backup::local::stamp(&fs::metadata(&local).unwrap()).1;

        assert!(redate(&local, Some(PHONE_TIME), downloaded_at, false));

        assert_eq!(Some(time_of(&local)), system_time(PHONE_TIME));
        assert_eq!(fs::read(&local).unwrap(), b"photo");
    }

    fn exact(phone: Option<i64>) -> Times {
        Times {
            phone,
            exact: true,
            fat: false,
        }
    }

    #[test]
    fn a_same_size_file_with_an_older_phone_time_is_copied() {
        let older = exact(Some(PHONE_TIME - 600));

        assert!(should_copy(10, 10, PHONE_TIME, &older));
    }

    #[test]
    fn a_same_size_file_with_no_phone_time_is_copied() {
        assert!(should_copy(10, 10, PHONE_TIME, &exact(None)));
    }

    #[test]
    fn a_file_with_the_same_size_and_time_is_not_copied() {
        assert!(!should_copy(10, 10, PHONE_TIME, &exact(Some(PHONE_TIME))));
        assert!(!should_copy(
            10,
            10,
            PHONE_TIME,
            &exact(Some(PHONE_TIME + 2))
        ));
    }

    #[test]
    fn a_copy_dated_at_its_download_is_given_the_phone_time_not_copied_again() {
        let before = Times {
            phone: Some(PHONE_TIME),
            exact: false,
            fat: false,
        };

        assert!(!should_copy(10, 10, PHONE_TIME + 86_400, &before));
        assert!(should_copy(10, 10, PHONE_TIME - 600, &before));
        assert!(should_copy(11, 10, PHONE_TIME + 86_400, &before));
    }

    #[test]
    fn the_daylight_saving_hour_is_not_a_change_on_a_fat_drive() {
        let fat = Times {
            phone: Some(PHONE_TIME + 3600),
            exact: true,
            fat: true,
        };

        assert!(!should_copy(10, 10, PHONE_TIME, &fat));
        assert!(should_copy(
            10,
            10,
            PHONE_TIME,
            &exact(Some(PHONE_TIME + 3600))
        ));
    }

    #[test]
    fn a_backup_keeps_phone_times_once_a_finished_run_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("files")).unwrap();
        let unfinished = Recorder::named(root, "r1", 1);
        unfinished.phone_times();
        drop(unfinished);
        assert!(!keeps_phone_times(root));

        let rec = Recorder::named(root, "r2", 2);
        rec.phone_times();
        rec.finish();

        assert!(keeps_phone_times(root));
    }

    #[test]
    fn an_old_part_download_file_is_moved_into_history_not_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let partial = root.join("files").join("notes.part-download");
        fs::create_dir_all(partial.parent().unwrap()).unwrap();
        fs::write(&partial, "only copy").unwrap();
        let mut disk = Disk::read(root);

        {
            let rec = Recorder::named(root, "r1", 1);
            set_aside_old_partials(&mut disk, &rec);
            rec.finish();
        }

        let kept = root.join("history/r1/files/notes.part-download");
        assert!(!partial.exists());
        assert_eq!(fs::read_to_string(kept).unwrap(), "only copy");
        assert!(!disk.files.contains_key(&partial));
    }

    const CANON: u16 = 0x04a9;
    const SAMSUNG: u16 = 0x04e8;

    #[test]
    fn two_phones_in_file_transfer_mode_are_refused_not_guessed() {
        let devices = [(SAMSUNG, "phone"), (SAMSUNG, "second phone")];

        let found = only_phone(&devices, |d| d.0);

        assert_eq!(found.err(), Some(TWO_MTP));
    }

    #[test]
    fn a_camera_beside_one_phone_is_still_ignored() {
        let devices = [(CANON, "camera"), (SAMSUNG, "phone")];

        let found = only_phone(&devices, |d| d.0);

        assert_eq!(found.map(|d| d.1), Ok("phone"));
    }

    #[test]
    fn a_camera_alone_is_no_phone() {
        let devices = [(CANON, "camera")];

        assert_eq!(only_phone(&devices, |d| d.0).err(), Some(NO_PHONE));
    }

    #[test]
    fn a_phone_that_shows_no_storage_is_asked_to_be_unlocked() {
        assert_eq!(some_storage(Vec::<u8>::new()), Err(NO_STORAGE.to_string()));
        assert_eq!(some_storage(vec![1u8]), Ok(vec![1]));
        assert!(
            NO_STORAGE.contains("Unlock the phone") && NO_STORAGE.ends_with("press Try again.")
        );
    }

    #[test]
    fn a_file_whose_time_changed_during_download_is_not_kept() {
        let before = (10, Some(PHONE_TIME));

        assert!(!unchanged_during_copy(before, (10, Some(PHONE_TIME + 5))));
        assert!(!unchanged_during_copy(before, (12, Some(PHONE_TIME))));
        assert!(!unchanged_during_copy(before, (10, None)));
    }

    #[test]
    fn a_file_left_alone_during_download_is_kept() {
        assert!(unchanged_during_copy(
            (10, Some(PHONE_TIME)),
            (10, Some(PHONE_TIME))
        ));
        assert!(unchanged_during_copy((10, None), (10, None)));
    }

    #[test]
    fn the_folder_choice_lists_top_folders_and_loose_files_as_the_backup_matches_them() {
        let mut tops = BTreeSet::new();
        // The phone's storage, then an SD card with a folder of the same name.
        add_tops(
            &mut tops,
            [
                ("DCIM", true),
                ("Download", true),
                (".thumbnails", true),
                ("notes.txt", false),
            ],
        );
        add_tops(&mut tops, [("DCIM", true), ("Music", true)]);

        let names: Vec<&str> = tops.iter().map(String::as_str).collect();
        assert_eq!(names, ["", "DCIM", "Download", "Music"]);
    }

    #[test]
    fn a_file_never_takes_the_name_of_a_folder_beside_it() {
        let mut names = Names::new(Default::default(), []);
        hold_listed_folders(&mut names, ("files", NameCount::HERE), "Docs", ["a_b"]);

        let file = names.claim(
            "/sdcard/Docs/a:b",
            "files/Docs/a:b",
            &natural("files", "Docs/a:b"),
        );
        let inside = names.claim(
            "/sdcard/Docs/a_b/x.txt",
            "files/Docs/a_b/x.txt",
            &natural("files", "Docs/a_b/x.txt"),
        );

        assert_eq!(file, "files/Docs/a_b (2)");
        assert_eq!(inside, "files/Docs/a_b/x.txt");
    }

    /// One run's naming of `CON.txt` on an SD card, the way a backup reads and saves the card
    /// list, with `on_disk` the files the backup holds before it.
    fn name_card_file(root: &Path, on_disk: &[&str]) -> String {
        let (before, bad) = load_names_counted(root, CARD_NAMES).unwrap();
        assert_eq!(bad, 0);
        let mut cards = Names::new(before, on_disk.iter().copied());
        let own = "storage_SD/Docs/CON.txt";
        let local = cards.claim(own, own, &natural("storage_SD", "Docs/CON.txt"));
        save_names(root, CARD_NAMES, &cards.renamed()).unwrap();
        local
    }

    #[test]
    fn a_name_list_that_cannot_be_saved_before_a_copy_stops_the_walk() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut names = Names::new(BTreeMap::new(), std::iter::empty());
        let mut cards = Names::new(BTreeMap::new(), std::iter::empty());
        let mut lists = Journals::open(root).unwrap();
        names.claim(
            "/sdcard/Docs/CON.txt",
            "files/Docs/CON.txt",
            &natural("files", "Docs/CON.txt"),
        );
        // A folder where the journal goes: it cannot be written.
        fs::create_dir(root.join(RENAMED_JOURNAL)).unwrap();

        let failed = lists.save_first(root, &mut names, &mut cards);

        let why = failed.unwrap_err();
        assert!(
            why.starts_with("Cannot save the list of renamed files"),
            "{why}"
        );
        fs::remove_dir(root.join(RENAMED_JOURNAL)).unwrap();
        assert!(load_renamed_counted(root).unwrap().0.is_empty());
        // Tried again, it saves the name it could not save before.
        lists.save_first(root, &mut names, &mut cards).unwrap();
        assert_eq!(load_renamed_counted(root).unwrap().0.len(), 1);
    }

    #[test]
    fn a_renamed_sd_card_file_keeps_its_name_from_run_to_run() {
        let dir = tempfile::tempdir().unwrap();

        let first = name_card_file(dir.path(), &[]);
        let second = name_card_file(dir.path(), &[&first]);
        let third = name_card_file(dir.path(), &[&first]);

        assert_eq!(first, "storage_SD/Docs/_CON.txt");
        assert_eq!(
            (second.as_str(), third.as_str()),
            (first.as_str(), first.as_str())
        );
        assert_eq!(
            fs::read_to_string(dir.path().join(CARD_NAMES)).unwrap(),
            "storage_SD/Docs/_CON.txt\tstorage_SD/Docs/CON.txt\n"
        );
        // Restore puts phone files back from the other list; the card's never goes in it.
        assert!(!dir.path().join(RENAMED).exists());
    }

    #[test]
    fn a_name_given_in_a_folder_is_saved_before_its_files_are_copied() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut names = Names::new(Default::default(), []);
        let mut cards = Names::new(Default::default(), []);
        let mut lists = Journals::open(root).unwrap();
        let (phone, own) = ("/sdcard/Docs/CON.txt", "files/Docs/CON.txt");
        let local = names.claim(phone, own, &natural("files", "Docs/CON.txt"));

        lists.save_names(root, &mut names, &mut cards).unwrap();
        // The copy takes its place, then the app ends before the walk does.
        fs::create_dir_all(root.join("files/Docs")).unwrap();
        fs::write(root.join(&local), "x").unwrap();

        let (before, _) = load_renamed_counted(root).unwrap();
        let mut again = Names::new(before, [local.as_str()]);
        assert_eq!(local, "files/Docs/_CON.txt");
        assert_eq!(
            again.claim(phone, own, &natural("files", "Docs/CON.txt")),
            local
        );
    }

    #[test]
    fn a_card_without_renamed_files_writes_no_list() {
        let dir = tempfile::tempdir().unwrap();
        let mut cards = Names::new(Default::default(), []);
        let own = "storage_SD/Docs/plain.txt";
        cards.claim(own, own, &natural("storage_SD", "Docs/plain.txt"));

        save_names(dir.path(), CARD_NAMES, &cards.renamed()).unwrap();

        assert!(!dir.path().join(CARD_NAMES).exists());
    }

    #[test]
    fn card_list_notes_say_what_happens_to_the_files() {
        assert_eq!(card_names_damage_note(0), None);
        assert_eq!(
            card_names_damage_note(1).as_deref(),
            Some(
                "1 line of the list of SD card names could not be read and was left out, so the file it named may be copied again under a new name."
            )
        );
        assert!(
            card_names_damage_note(3)
                .unwrap()
                .starts_with("3 lines of the list")
        );
    }

    #[test]
    fn a_top_folder_the_backup_skips_whole_is_not_offered() {
        let mut tops = BTreeSet::new();
        add_tops(
            &mut tops,
            [
                ("DCIM", true),
                (".cache", true),
                (".pending-1700000000-a", true),
                (".trash", true),
            ],
        );

        let names: Vec<&str> = tops.iter().map(String::as_str).collect();
        assert_eq!(names, [".trash", "DCIM"]);
    }

    #[test]
    fn junk_alone_at_the_top_is_not_a_loose_file() {
        let mut tops = BTreeSet::new();
        add_tops(
            &mut tops,
            [("DCIM", true), (".pending-1700000000-a.jpg", false)],
        );

        assert!(!tops.contains(""), "{tops:?}");
    }

    #[test]
    fn only_top_folders_that_can_hold_a_picked_file_are_walked() {
        let walks = |pick: &Pick, folder: &str| {
            walked_tops(pick).is_none_or(|t| t.contains(&top_in_backup(folder)))
        };
        let mut pick = Pick::default();
        assert!(walks(&pick, "Android"));

        pick.folders = ["DCIM".to_string(), "Music_".to_string()].into();
        assert!(walks(&pick, "DCIM"));
        assert!(!walks(&pick, "Android"));
        assert!(!walks(&pick, "Pictures"));
        // Saved in the same backup folder as a picked one, so walked for their names.
        assert!(walks(&pick, "dcim"));
        assert!(walks(&pick, "Music."));
        assert!(walks(&pick, "music:"));

        pick.only = ["Download/a.pdf".to_string(), "b.txt".to_string()].into();
        assert!(walks(&pick, "Download"));
        assert!(!walks(&pick, "DCIM"));
    }

    #[test]
    fn the_walk_skips_folders_whose_every_file_is_skipped() {
        for junk in [
            ".cache",
            "DCIM/.thumbnails",
            "Android/data/com.x/cache",
            "WhatsApp/Media/WhatsApp Stickers",
        ] {
            assert!(junk_folder(junk), "{junk}");
        }
        for kept in ["DCIM", "Documents/cache", "Android/data/com.x/files"] {
            assert!(!junk_folder(kept), "{kept}");
        }
    }

    #[test]
    fn a_folder_listed_twice_is_walked_once() {
        let mut queued = HashSet::new();

        let first = first_visit(&mut queued, ObjectHandle(7));
        let again = first_visit(&mut queued, ObjectHandle(7));

        assert!(first && !again);
        assert!(first_visit(&mut queued, ObjectHandle(8)));
    }

    #[test]
    fn a_removable_storage_listed_first_never_becomes_the_files_folder() {
        let types = [StorageType::RemovableRam, StorageType::FixedRam];

        assert_eq!(main_storage(&types), 1);
    }

    #[test]
    fn with_no_type_given_the_first_storage_is_the_phones_own() {
        let types = [StorageType::Undefined, StorageType::Undefined];

        assert_eq!(main_storage(&types), 0);
        assert_eq!(main_storage(&[]), 0);
    }

    #[test]
    fn a_file_that_would_fill_the_drive_stops_the_backup() {
        let file = Path::new(r"D:\Backups\files\DCIM\video.mp4");

        let full = no_room(file, 5_000_000_000, Some(1_000_000_000)).unwrap();

        assert!(
            full.starts_with("Not enough space on this computer"),
            "{full}"
        );
        assert!(full.contains("video.mp4"), "{full}");
        // Room left, or a drive that does not say: the download goes ahead.
        assert_eq!(no_room(file, 5_000, Some(1_000_000_000)), None);
        assert_eq!(no_room(file, 5_000_000_000, None), None);
    }

    #[test]
    fn a_download_needs_room_for_every_copy_it_makes_at_once() {
        let (plain, sealed) = (Path::new("a.jpg"), Path::new("a.jpg.pbenc"));
        assert_eq!(room_needed(100, plain, None), 100);
        // A sealed copy is sealed as it arrives, so there is one copy, a little longer.
        let sealed_100 = crypt::sealed_len(100);
        assert_eq!(room_needed(100, sealed, None), sealed_100);
        // A drive without hard links keeps a full copy of the file it replaces.
        assert_eq!(room_needed(100, plain, Some(80)), 180);
        assert_eq!(room_needed(100, sealed, Some(80)), sealed_100 + 80);
        assert_eq!(room_needed(u64::MAX, sealed, Some(1)), u64::MAX);
    }

    #[test]
    fn a_download_longer_than_its_size_stops() {
        let got = counted(0, 6, 10).ok().unwrap();
        let whole = counted(got, 4, 10).ok().unwrap();

        assert_eq!(whole, 10);
        assert!(matches!(counted(whole, 1, 10), Err(Fail::Other(_))));
    }

    #[test]
    fn a_file_with_a_line_break_in_its_path_is_named_as_not_backed_up() {
        assert_eq!(
            broken_name("/sdcard/odd\nfolder/a.jpg").as_deref(),
            Some(
                "/sdcard/odd⏎folder/a.jpg was not backed up because its name has a line break in it. Rename it on the phone, then back up again."
            )
        );
        assert!(broken_name("/sdcard/DCIM/b\r.jpg").is_some());
        assert_eq!(broken_name("/sdcard/DCIM/a b.jpg"), None);
    }

    #[test]
    fn a_serial_many_phones_share_is_noted() {
        assert!(shared_serial("0123456789abcdef"));
        assert!(shared_serial(" "));
        assert!(!shared_serial("R58M12ABCDE"));
    }

    /// Android 9 and older give "????????" over File transfer when the phone has no serial.
    #[test]
    fn the_serial_of_a_phone_without_one_is_shared() {
        assert!(shared_serial("????????"));
    }

    /// On Linux the file manager may hold the phone; the user is told how to let it go, and the
    /// app never closes the other program itself.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_phone_held_by_the_file_manager_asks_for_an_eject() {
        let told = phone(mtp_rs::Error::ExclusiveAccess);
        assert!(told.contains("file manager"), "{told}");
        assert!(told.contains("Eject"), "{told}");
        assert!(told.ends_with("Try again."), "{told}");
    }

    /// A phone the system's MTP rules have not opened up: a retry with a new cable would not help.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_phone_the_computer_may_not_open_asks_for_a_replug_and_the_mtp_rules() {
        let told = phone(mtp_rs::Error::PermissionDenied);
        assert!(
            told.contains("Unplug the phone, plug it in again"),
            "{told}"
        );
        assert!(told.contains("libmtp-common"), "{told}");
        assert!(!told.contains("Check the cable"), "{told}");
        assert!(!told.contains("Eject"), "{told}");
    }

    #[test]
    fn other_phone_failures_name_the_cable_and_the_lock() {
        let told = phone(mtp_rs::Error::Timeout);
        assert!(told.contains("Check the cable"), "{told}");
        assert!(!told.contains("Eject"), "{told}");
    }

    #[test]
    fn an_unplugged_phone_ends_the_backup() {
        assert!(lost(&mtp_rs::Error::Disconnected));
        assert!(lost(&mtp_rs::Error::Timeout));
        assert!(!lost(&mtp_rs::Error::AccessDenied));
        assert!(!lost(&mtp_rs::Error::NotFound));
    }

    /// In every photo of [`Phone`], so a plain copy of one is known wherever it is.
    const OPEN_BYTES: &str = "the photo's own bytes, open to anyone";

    /// The MTP library's own pretend phone, seen by backups on this thread alone.
    struct Phone {
        location: u64,
        dir: tempfile::TempDir,
        _only: std::sync::MutexGuard<'static, ()>,
    }

    impl Phone {
        fn new() -> Phone {
            use mtp_rs::virtual_device::{
                VirtualDeviceConfig, VirtualStorageConfig, register_virtual_device,
            };
            // A backup refuses two phones at once, and the library lists every one there is.
            static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
            let only = ONE.lock().unwrap_or_else(|e| e.into_inner());
            let dir = tempfile::tempdir().unwrap();
            let listed = register_virtual_device(&VirtualDeviceConfig {
                manufacturer: "Google".into(),
                model: "Pixel".into(),
                serial: "UNITTEST0001".into(),
                storages: vec![VirtualStorageConfig {
                    description: "Internal shared storage".into(),
                    capacity: 1 << 30,
                    backing_dir: dir.path().to_path_buf(),
                    read_only: false,
                }],
                // A time with no zone is known on Windows only.
                dates_include_offset: true,
                watch_backing_dirs: false,
                event_poll_interval: std::time::Duration::ZERO,
                ..Default::default()
            });
            let location = listed.location_id;
            mtp_lists_only(Some(vec![listed]));
            Phone {
                location,
                dir,
                _only: only,
            }
        }

        /// Saves the photo `name` on the phone, its bytes made of `what`.
        fn put(&self, name: &str, what: &str) {
            let at = self.dir.path().join("DCIM").join(name);
            fs::create_dir_all(at.parent().unwrap()).unwrap();
            fs::write(at, photo(what)).unwrap();
        }
    }

    impl Drop for Phone {
        fn drop(&mut self) {
            mtp_lists_only(None);
            mtp_rs::virtual_device::unregister_virtual_device(self.location);
        }
    }

    /// The bytes of a photo made of `what`: enough for several pieces of a download.
    fn photo(what: &str) -> Vec<u8> {
        format!("{what}: {OPEN_BYTES}\n").repeat(1_500).into_bytes()
    }

    fn files_only(check_contents: bool) -> Pick {
        Pick {
            files: true,
            apps: false,
            data: false,
            check_contents,
            ..Pick::default()
        }
    }

    /// Backs `phone` up into `dest` and gives the backup's folder.
    fn back_up(dest: &Path, check_contents: bool) -> Result<Summary, String> {
        mtp_backup(dest, &files_only(check_contents), &|_| {})
    }

    /// A backup of `phone` in `dest` with a password: a.jpg and b.jpg as they were, before the
    /// phone changed a.jpg and got c.jpg. Returns its folder.
    fn protected_backup(phone: &Phone, dest: &Path) -> PathBuf {
        use crate::password::{Scope, protect, set_password};
        phone.put("a.jpg", "old a");
        phone.put("b.jpg", "the b");
        let root = back_up(dest, false).unwrap().root;
        set_password(&root, "pw", Scope::All).unwrap();
        protect(&root, &|_| {}).unwrap();
        phone.put("a.jpg", "new, longer a");
        phone.put("c.jpg", "the c");
        root
    }

    #[test]
    fn a_backup_with_a_password_never_has_a_plain_photo_on_the_drive() {
        use std::cell::RefCell;
        use std::rc::Rc;
        let phone = Phone::new();
        let dest = tempfile::tempdir().unwrap();
        let root = protected_backup(&phone, dest.path());
        let seen = Rc::new(RefCell::new((0, Vec::new())));
        // Then again with "Check file contents", where every photo is downloaded.
        for check_contents in [false, true] {
            let (at, looks) = (dest.path().to_path_buf(), Rc::clone(&seen));
            let look = move || {
                let mut seen = looks.borrow_mut();
                seen.0 += 1;
                seen.1.extend(files_holding(&at, OPEN_BYTES));
            };
            let s = at_each_step(look, || back_up(dest.path(), check_contents)).unwrap();
            assert!(s.errors.is_empty(), "{:?}", s.errors);
            assert_eq!(s.copied, if check_contents { 0 } else { 2 });
        }
        let seen = seen.borrow();
        assert!(seen.0 > 8, "looked only {} times", seen.0);
        assert!(seen.1.is_empty(), "plain on the drive: {:?}", seen.1);
        for (name, what) in [("a", "new, longer a"), ("b", "the b"), ("c", "the c")] {
            let at = root.join(format!("files/DCIM/{name}.jpg.pbenc"));
            assert!(
                *crate::store::read_file(&at).unwrap() == photo(what),
                "{name}"
            );
            let sum = &load_sums(&root).unwrap()[&backup_rel(&root, &at).unwrap()];
            assert_eq!(*sum, sha256(&at).unwrap(), "{name}");
        }
        crate::password::forget(&root);
    }

    /// Copies the backups folder `from` to `to`, with every file's time.
    fn copy_backups(from: &Path, to: &Path) {
        for f in every_file(from) {
            let at = to.join(f.strip_prefix(from).unwrap());
            fs::create_dir_all(at.parent().unwrap()).unwrap();
            fs::copy(&f, &at).unwrap();
            let copy = fs::File::options().write(true).open(&at).unwrap();
            copy.set_modified(time_of(&f)).unwrap();
        }
    }

    /// The backup `root` after a run cut off `at` a step: each photo is as it was or whole and
    /// new, none is open to anyone, and the next run ends with all of them.
    fn whole_after_a_cut(dest: &Path, root: &Path, at: &str) {
        let now = |name: &str| {
            let sealed = root.join(format!("files/DCIM/{name}.jpg.pbenc"));
            sealed
                .exists()
                .then(|| crate::store::read_file(&sealed).unwrap().to_vec())
        };
        let a = now("a").expect("a photo is gone");
        assert!(a == photo("old a") || a == photo("new, longer a"), "{at}");
        assert!(now("b") == Some(photo("the b")), "{at}");
        assert!(now("c").is_none_or(|c| c == photo("the c")), "{at}");
        let open = files_holding(dest, OPEN_BYTES);
        assert!(open.is_empty(), "{at}: plain on the drive: {open:?}");

        let s = back_up(dest, false).unwrap();
        assert!(s.errors.is_empty(), "{at}: {:?}", s.errors);
        assert!(now("a") == Some(photo("new, longer a")), "{at}");
        assert!(now("c") == Some(photo("the c")), "{at}");
    }

    #[test]
    fn a_backup_with_a_password_cut_off_at_any_step_leaves_each_photo_whole() {
        let phone = Phone::new();
        let base = tempfile::tempdir().unwrap();
        let made = protected_backup(&phone, base.path());
        let name = made.file_name().unwrap();
        crate::password::forget(&made);
        for after in [After::Works, After::Fails] {
            for n in 0.. {
                let dest = tempfile::tempdir().unwrap();
                copy_backups(base.path(), dest.path());
                let root = dest.path().join(name);
                crate::password::unlock(&root, "pw").unwrap();
                let at = format!("step {n}, {after:?}");

                let (_, cut) = cut_off(n, after, || back_up(dest.path(), false));

                whole_after_a_cut(dest.path(), &root, &at);
                crate::password::forget(&root);
                if !cut {
                    assert!(n > 8, "only {n} steps");
                    break;
                }
            }
        }
    }

    /// The bytes of three photos of one size: one is told from another by its contents alone.
    const FIRST: &str = "the 1st";
    const SECOND: &str = "the 2nd";
    const THIRD: &str = "the 3rd";

    /// Saves the photo a.jpg, made of `what`, on `phone`, always with the same time.
    fn put_dated(phone: &Path, what: &str) {
        let at = phone.join("DCIM/a.jpg");
        fs::create_dir_all(at.parent().unwrap()).unwrap();
        fs::write(&at, photo(what)).unwrap();
        let at = fs::File::options().write(true).open(at).unwrap();
        at.set_modified(system_time(PHONE_TIME).unwrap()).unwrap();
    }

    /// A phone with [`FIRST`], and a backup of it in the folder returned, with a password or none.
    fn backed_up_first(password: bool) -> (Phone, tempfile::TempDir, PathBuf) {
        use crate::password::{Scope, protect, set_password};
        let phone = Phone::new();
        put_dated(phone.dir.path(), FIRST);
        let dest = tempfile::tempdir().unwrap();
        let root = back_up(dest.path(), false).unwrap().root;
        if password {
            set_password(&root, "pw", Scope::All).unwrap();
            protect(&root, &|_| {}).unwrap();
        }
        (phone, dest, root)
    }

    /// The backup's copy of a.jpg, whole and with its own sum when it has one.
    fn copy_of_a(root: &Path, at: &str) -> Vec<u8> {
        let copy = crate::store::stored(&root.join("files/DCIM/a.jpg")).expect("the photo is gone");
        if let Some(sum) = load_sums(root)
            .unwrap()
            .get(&backup_rel(root, &copy).unwrap())
        {
            assert_eq!(*sum, sha256(&copy).unwrap(), "{at}");
        }
        crate::store::read_file(&copy).unwrap().to_vec()
    }

    #[test]
    fn checking_the_contents_of_unchanged_files_makes_no_file() {
        use std::cell::Cell;
        use std::rc::Rc;
        for password in [false, true] {
            let (_phone, dest, root) = backed_up_first(password);
            back_up(dest.path(), false).unwrap();
            // Each file made, flushed, renamed or removed is a step.
            let steps = |check_contents: bool| {
                let steps = Rc::new(Cell::new(0));
                let counted = Rc::clone(&steps);
                let look = move || counted.set(counted.get() + 1);
                let s = at_each_step(look, || back_up(dest.path(), check_contents)).unwrap();
                assert!(s.errors.is_empty() && s.copied == 0, "{:?}", s.errors);
                steps.get()
            };

            assert_eq!(steps(true), steps(false), "password: {password}");

            assert!(copy_of_a(&root, "unchanged") == photo(FIRST));
            crate::password::forget(&root);
        }
    }

    /// A photo changed in its contents alone, found by "Check file contents", in a backup cut off
    /// at each step, alone or with nothing working after.
    #[test]
    fn a_photo_that_differs_inside_is_replaced_whole_or_not_at_all_cut_off_at_any_step() {
        for password in [false, true] {
            let (phone, dest, root) = backed_up_first(password);
            put_dated(phone.dir.path(), SECOND);
            let kept = tempfile::tempdir().unwrap();
            copy_backups(dest.path(), kept.path());
            for after in [After::Works, After::Fails] {
                for n in 0.. {
                    fs::remove_dir_all(&root).unwrap();
                    copy_backups(kept.path(), dest.path());
                    let at = format!("step {n}, {after:?}, password: {password}");

                    let (done, cut) = cut_off(n, after, || back_up(dest.path(), true));

                    let now = copy_of_a(&root, &at);
                    assert!(now == photo(FIRST) || now == photo(SECOND), "{at}");
                    let open = files_holding(dest.path(), OPEN_BYTES);
                    assert!(!password || open.is_empty(), "{at}: {open:?}");
                    if !cut {
                        assert_eq!(done.unwrap().copied, 1);
                        assert!(now == photo(SECOND));
                        let old = runs(&root).pop().unwrap().replaced.pop().unwrap();
                        assert!(old.sum.is_some(), "the old copy is in history with its sum");
                        break;
                    }
                    back_up(dest.path(), true).unwrap();
                    assert!(copy_of_a(&root, &at) == photo(SECOND), "{at}");
                }
            }
            crate::password::forget(&root);
        }
    }

    /// The phone's photo changes, or Stop is pressed, at each step of a backup that checks
    /// contents, so also after its photo was compared and before it is downloaded to be kept: the
    /// copy kept is the one that came last, with its own sum, or the older one.
    #[test]
    fn a_photo_that_changes_after_it_was_compared_is_kept_as_it_came_last() {
        use crate::job::Cancel;
        use std::cell::Cell;
        use std::rc::Rc;
        #[derive(Clone, Copy, Debug, PartialEq)]
        enum Then {
            /// It holds other bytes, its size and time the same.
            Third,
            /// It holds what the backup's copy holds again.
            Back,
            /// It is cut short.
            Shorter,
            Stop,
        }
        for password in [false, true] {
            let (phone, dest, root) = backed_up_first(password);
            let kept = tempfile::tempdir().unwrap();
            copy_backups(dest.path(), kept.path());
            for then in [Then::Third, Then::Back, Then::Shorter, Then::Stop] {
                let mut results = HashSet::new();
                for n in 0.. {
                    fs::remove_dir_all(&root).unwrap();
                    copy_backups(kept.path(), dest.path());
                    put_dated(phone.dir.path(), SECOND);
                    let at = format!("step {n}, {then:?}, password: {password}");
                    let (on_phone, cancel) = (phone.dir.path().to_path_buf(), Cancel::default());
                    let job = cancel.enter();
                    let step = Rc::new(Cell::new(0));
                    let steps = Rc::clone(&step);
                    let look = move || {
                        if steps.replace(steps.get() + 1) != n {
                            return;
                        }
                        match then {
                            Then::Third => put_dated(&on_phone, THIRD),
                            Then::Back => put_dated(&on_phone, FIRST),
                            Then::Shorter => fs::write(on_phone.join("DCIM/a.jpg"), "x").unwrap(),
                            Then::Stop => cancel.stop(),
                        }
                    };

                    let done = at_each_step(look, || back_up(dest.path(), true));
                    drop(job);

                    let now = copy_of_a(&root, &at);
                    let whole = [FIRST, SECOND, THIRD].into_iter().find(|w| now == photo(w));
                    let left = every_file(&root.join("files"));
                    assert_eq!(left.len(), 1, "{at}: {left:?}");
                    results.insert((
                        whole.unwrap_or_else(|| panic!("{at}: a mixed copy")),
                        done.as_ref().map_or(0, |s| s.copied),
                        done.is_ok_and(|s| s.errors.is_empty()),
                    ));
                    if step.get() <= n {
                        break;
                    }
                }
                // What each moment of the change led to: what is kept, copied, and without error.
                let mut want = vec![(SECOND, 1, true)];
                want.extend(match then {
                    Then::Third => vec![(THIRD, 1, true)],
                    Then::Back => vec![(FIRST, 0, true)],
                    Then::Shorter => vec![(FIRST, 0, false)],
                    Then::Stop => vec![(FIRST, 0, false), (SECOND, 0, false)],
                });
                assert_eq!(results, want.into_iter().collect(), "{then:?}, {password}");
            }
            crate::password::forget(&root);
        }
    }

    #[test]
    fn a_backup_with_a_password_killed_at_any_step_leaves_each_photo_whole() {
        // The phone and the backup made before, in the folder the killed run is given.
        fn run(dir: &Path) -> (Phone, PathBuf) {
            let phone = Phone::new();
            phone.put("a.jpg", "new, longer a");
            phone.put("b.jpg", "the b");
            phone.put("c.jpg", "the c");
            copy_backups(&dir.join("tag"), phone.dir.path());
            let root = fs::read_dir(dir.join("backups")).unwrap().next();
            let root = root.unwrap().unwrap().path();
            crate::password::unlock(&root, "pw").unwrap();
            (phone, root)
        }
        let app = Killable::new(
            "backup::mtp::tests::a_backup_with_a_password_killed_at_any_step_leaves_each_photo_whole",
            |dir| {
                let _phone = run(dir);
                back_up(&dir.join("backups"), false).unwrap();
            },
        );
        let base = tempfile::tempdir().unwrap();
        let phone = Phone::new();
        crate::password::forget(&protected_backup(&phone, base.path()));
        for n in 0.. {
            let dir = tempfile::tempdir().unwrap();
            copy_backups(base.path(), &dir.path().join("backups"));
            // The phone as it is now, without its photos: it knows the backup by its ID.
            copy_backups(phone.dir.path(), &dir.path().join("tag"));
            let _ = fs::remove_dir_all(dir.path().join("tag/DCIM"));

            let killed = app.run(n, dir.path());

            let dest = dir.path().join("backups");
            let name = fs::read_dir(&dest).unwrap().next().unwrap().unwrap();
            crate::password::unlock(&name.path(), "pw").unwrap();
            whole_after_a_cut(&dest, &name.path(), &format!("step {n}"));
            crate::password::forget(&name.path());
            if !killed {
                assert!(n > 8, "only {n} steps");
                break;
            }
        }
    }

    thread_local! {
        /// While true, the phone is gone: no download starts (see [`receive`]).
        pub(super) static UNPLUGGED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    /// Saves on `phone` the photos `names`, each made of its name and `what`, always with the same
    /// time and for one length of `what` the same size.
    fn put_all(phone: &Path, names: &[String], what: &str) {
        for name in names {
            let at = phone.join(name);
            fs::create_dir_all(at.parent().unwrap()).unwrap();
            fs::write(&at, format!("{name} {what} {OPEN_BYTES}")).unwrap();
            let at = fs::File::options().write(true).open(at).unwrap();
            at.set_modified(system_time(PHONE_TIME).unwrap()).unwrap();
        }
    }

    /// How often a backup of `phone` saves the checksum list, and how often it adds to the run's
    /// log, with what the backup did.
    fn saves(dest: &Path, root: &Path, check_contents: bool) -> (usize, usize, Summary) {
        use std::cell::RefCell;
        use std::rc::Rc;
        let list = |root: &Path| fs::read_to_string(root.join(CHECKSUMS)).unwrap_or_default();
        let seen = Rc::new(RefCell::new((vec![list(root)], HashSet::new())));
        let last = RefCell::new(String::new());
        let (at, looks) = (root.to_path_buf(), Rc::clone(&seen));
        let look = move || {
            let mut seen = looks.borrow_mut();
            let now = list(&at);
            if seen.0.last() != Some(&now) {
                seen.0.push(now);
            }
            for run in fs::read_dir(at.join("history")).into_iter().flatten() {
                let log = fs::read_to_string(run.unwrap().path().join("run.log"));
                // One seen at a single step is still being added to.
                if let Ok(log) = log
                    && last.replace(log.clone()) == log
                    && !log.is_empty()
                {
                    seen.1.insert(log);
                }
            }
        };
        let s = at_each_step(look, || back_up(dest, check_contents)).unwrap();
        let mut seen = seen.borrow_mut();
        let now = list(root);
        if seen.0.last() != Some(&now) {
            seen.0.push(now);
        }
        (seen.0.len() - 1, seen.1.len(), s)
    }

    /// Photos of one folder replaced, and three of another: each folder's go together. Found by
    /// their contents alone, or by their size.
    #[test]
    fn the_replaced_files_of_a_folder_share_one_list_save_and_one_log_write() {
        for (many, check_contents, what) in [(200, true, "2nd"), (40, false, "2nd, longer")] {
            let mut names: Vec<String> = (0..many).map(|i| format!("DCIM/{i:03}.jpg")).collect();
            names.extend(["a", "b", "c"].map(|n| format!("Pictures/{n}.jpg")));
            let phone = Phone::new();
            put_all(phone.dir.path(), &names, "1st");
            let dest = tempfile::tempdir().unwrap();
            let root = back_up(dest.path(), false).unwrap().root;
            put_all(phone.dir.path(), &names, what);

            let (lists, logs, s) = saves(dest.path(), &root, check_contents);

            assert!(s.errors.is_empty(), "{:?}", s.errors);
            assert_eq!(s.copied, many + 3);
            println!("contents checked: {check_contents}: {lists} list saves, {logs} log writes");
            // The sums of each folder leave the list in one save, and the new ones go in it at
            // the end.
            assert_eq!((lists, logs), (3, 2), "contents checked: {check_contents}");
            assert_eq!(refused_by_sha256sum(&root), None);
        }
    }

    #[test]
    fn a_batch_ends_at_200_files_or_64_mb_and_a_bigger_file_goes_alone() {
        let dir = tempfile::tempdir().unwrap();
        let mb = 1 << 20;
        let batch_of = |sizes: &[u64]| {
            let mut batch = Batch::default();
            for (i, size) in sizes.iter().enumerate() {
                let local = dir.path().join(format!("{i}.jpg"));
                let mut f = compared(&local);
                f.obj.size = *size;
                batch.add(f, Staged::new(&local).unwrap(), String::new(), 10);
            }
            batch
        };

        assert!(batch_of(&[]).takes(u64::MAX));
        assert!(!batch_of(&[65 * mb]).takes(0));
        assert!(batch_of(&[60 * mb]).takes(4 * mb));
        assert!(!batch_of(&[60 * mb]).takes(4 * mb + 1));
        assert!(batch_of(&[1; 199]).takes(1));
        assert!(!batch_of(&[1; 200]).takes(1));
        // On a drive without hard links history will also copy what the batch replaces.
        let plain = Path::new("a.jpg");
        assert_eq!(batch_of(&[5, 5]).room_needed(100, plain, 30), 150);
        assert_eq!(batch_of(&[]).room_needed(100, plain, 0), 100);
    }

    /// Photos of one folder: the first two are in the backup and differ on the phone, by their
    /// contents alone; the last two are new.
    fn four_names() -> Vec<String> {
        ["a", "b", "c", "d"]
            .map(|n| format!("DCIM/{n}.jpg"))
            .to_vec()
    }

    /// A phone with [`four_names`] as they are now, its backup from when it had the first two
    /// as they were, and a copy of that backup's folder.
    struct Changed {
        phone: Phone,
        dest: tempfile::TempDir,
        root: PathBuf,
        kept: tempfile::TempDir,
    }

    impl Changed {
        fn new(password: bool) -> Changed {
            Changed::with(password, password)
        }

        /// A backup with a password or none; with `locked` false its older copies are open still,
        /// as when locking them was cut short.
        fn with(password: bool, locked: bool) -> Changed {
            use crate::password::{Scope, protect, set_password};
            let phone = Phone::new();
            put_all(phone.dir.path(), &four_names()[..2], "1st");
            let dest = tempfile::tempdir().unwrap();
            let root = back_up(dest.path(), false).unwrap().root;
            if password {
                set_password(&root, "pw", Scope::All).unwrap();
            }
            if locked {
                protect(&root, &|_| {}).unwrap();
            }
            put_all(phone.dir.path(), &four_names(), "2nd");
            let kept = tempfile::tempdir().unwrap();
            copy_backups(dest.path(), kept.path());
            Changed {
                phone,
                dest,
                root,
                kept,
            }
        }

        /// The other way round: its older copies are locked still, and new ones are to be open, as
        /// when opening them was cut short.
        fn beside_locked() -> Changed {
            use crate::password::{Scope, set_scope};
            let mut made = Changed::with(true, true);
            set_scope(&made.root, Scope::Data).unwrap();
            made.kept = tempfile::tempdir().unwrap();
            copy_backups(made.dest.path(), made.kept.path());
            made
        }

        /// The backup as it was before the phone's photos changed.
        fn again(&self) {
            fs::remove_dir_all(&self.root).unwrap();
            copy_backups(self.kept.path(), self.dest.path());
        }
    }

    impl Drop for Changed {
        fn drop(&mut self) {
            crate::password::forget(&self.root);
        }
    }

    /// The backup `root` of [`Changed`] after a run that was cut off `at` a moment: every photo
    /// is whole, as it was or as it is now, `sha256sum -c` passes, the version from before shows
    /// what it showed, and nothing is open that must not be. Returns how many photos are as they
    /// are now.
    fn right_after_a_cut(root: &Path, password: bool, at: &str) -> usize {
        let (new, aside) = photos_after_a_cut(root, password, at);
        assert_eq!(aside, 0, "{at}: only history has a photo");
        new
    }

    /// [`right_after_a_cut`], with how many photos only the history still has.
    fn photos_after_a_cut(root: &Path, password: bool, at: &str) -> (usize, usize) {
        let holds = |copy: &Path, name: &str, what: &str| {
            let copy = crate::store::stored(copy).unwrap_or_else(|| panic!("{at}: {name} is gone"));
            *crate::store::read_file(&copy).unwrap()
                == format!("{name} {what} {OPEN_BYTES}").into_bytes()
        };
        assert_eq!(sha256sum_c_fails(root), Vec::<String>::new(), "{at}");
        let first = runs(root).into_iter().find(|r| r.finished).unwrap().name;
        let before = crate::library::as_of(root, &first).unwrap();
        let (mut new, mut aside) = (0, 0);
        for (i, name) in four_names().iter().enumerate() {
            let (rel, now) = (format!("files/{name}"), root.join("files").join(name));
            let there = crate::store::stored(&now).is_some();
            if i >= 2 {
                // The version from before never had it, whether it is there now or not.
                assert!(
                    !there || before.file(root, &rel).is_none(),
                    "{at}: {name} counts as older"
                );
                if !there {
                    continue;
                }
            } else {
                let old = before.file(root, &rel).unwrap();
                assert!(holds(&old, name, "1st"), "{at}: the older {name}");
                if !there {
                    aside += 1;
                    continue;
                }
            }
            if holds(&now, name, "2nd") {
                new += 1;
            } else {
                assert!(i < 2 && holds(&now, name, "1st"), "{at}: a mixed {name}");
            }
        }
        let open = files_holding(root, OPEN_BYTES);
        assert!(!password || open.is_empty(), "{at}: {open:?}");
        (new, aside)
    }

    /// The staging files under `root`.
    fn staged_in(root: &Path) -> Vec<PathBuf> {
        let mut files = every_file(root);
        files.retain(|f| crate::disk::is_staging(&f.file_name().unwrap().to_string_lossy()));
        files
    }

    /// Several photos that go together, in a backup cut off at each step, alone or with nothing
    /// working after: the flushes, the save of the list, the log, and each rename.
    #[test]
    fn a_batch_cut_off_at_any_step_leaves_each_photo_and_each_version_whole() {
        for password in [false, true] {
            let made = Changed::new(password);
            // One failure alone in a protected backup: the test of its photos cut off at any step.
            let ways = [After::Fails, After::Works];
            for after in ways.into_iter().take(if password { 1 } else { 2 }) {
                for n in 0.. {
                    made.again();
                    let at = format!("step {n}, {after:?}, password: {password}");

                    let (done, cut) = cut_off(n, after, || back_up(made.dest.path(), true));

                    let new = right_after_a_cut(&made.root, password, &at);
                    assert_eq!(staged_in(&made.root), Vec::<PathBuf>::new(), "{at}");
                    if !cut {
                        assert_eq!((new, done.unwrap().copied), (4, 4));
                        assert!(n > 15, "only {n} steps");
                        break;
                    }
                }
            }
        }
    }

    /// Older copies still open in a backup with a password: each new one is locked, and counts as
    /// new under its locked name. One announced that never came must not take the older copy out
    /// of the version that had it.
    #[test]
    fn a_batch_cut_off_beside_open_copies_keeps_them_in_the_older_version() {
        let made = Changed::with(true, false);
        for n in 0.. {
            made.again();
            let at = format!("step {n}");

            let (done, cut) = cut_off(n, After::Fails, || back_up(made.dest.path(), true));

            // The open copy moves into history just before the locked one takes its place. With
            // the drive gone in between it cannot come back, and only the history has it.
            let (new, aside) = photos_after_a_cut(&made.root, false, &at);
            assert!(aside <= 1, "{at}: {aside} photos only in history");
            let open = files_holding(&made.root, &format!("2nd {OPEN_BYTES}"));
            assert_eq!(open, Vec::<PathBuf>::new(), "{at}");
            if !cut {
                assert_eq!((new, done.unwrap().copied), (4, 4));
                break;
            }
        }
    }

    /// The other way round: the older copies are locked still, and each new one is open. Whether
    /// it comes or not, the version that had the older copy keeps it, also once opening the files
    /// is done again.
    #[test]
    fn open_copies_beside_locked_ones_keep_them_in_the_older_version() {
        let made = Changed::beside_locked();
        for after in [After::Fails, After::Works] {
            for n in 0.. {
                made.again();
                let at = format!("step {n}, {after:?}");

                let (done, cut) = cut_off(n, after, || back_up(made.dest.path(), true));

                let (new, aside) = photos_after_a_cut(&made.root, false, &at);
                let most = usize::from(after == After::Fails);
                assert!(aside <= most, "{at}: {aside} photos only in history");
                if !cut {
                    assert_eq!((new, done.unwrap().copied), (4, 4));
                    let run = runs(&made.root).pop().unwrap();
                    assert_eq!((run.added.len(), run.replaced.len()), (4, 2));
                    for name in four_names() {
                        let locked = made.root.join(format!("files/{name}.pbenc"));
                        assert!(!locked.exists(), "{name} is there twice");
                    }
                    assert!(crate::backup::verify(&made.root, &|_| {}).is_ok());
                    crate::password::protect(&made.root, &|_| {}).unwrap();
                    photos_after_a_cut(&made.root, false, &format!("{at}, then the change"));
                    let history = crate::library::verify_history(&made.root, &|_| {});
                    assert_eq!((history.no_sum, history.lines), (0, vec![]), "{at}");
                    break;
                }
            }
        }
    }

    /// New photos of one folder are named in the run's log in one write, as replaced ones are.
    #[test]
    fn the_new_files_of_a_folder_share_one_log_write() {
        let phone = Phone::new();
        put_all(phone.dir.path(), &["DCIM/first.jpg".into()], "1st");
        let dest = tempfile::tempdir().unwrap();
        let root = back_up(dest.path(), false).unwrap().root;
        let names: Vec<String> = (0..200).map(|i| format!("DCIM/{i:03}.jpg")).collect();
        put_all(phone.dir.path(), &names, "1st");

        let (lists, logs, s) = saves(dest.path(), &root, false);

        assert!(s.errors.is_empty() && s.copied == 200, "{:?}", s.errors);
        println!("200 new files: {lists} list saves, {logs} log writes");
        assert_eq!((lists, logs), (1, 1));
        assert_eq!(runs(&root).last().unwrap().added.len(), 200);
    }

    /// The same, killed at each step as a crash would end it; the next backup then finishes.
    #[test]
    fn a_batch_killed_at_any_step_leaves_each_photo_and_each_version_whole() {
        batch_killed_at_any_step(
            "backup::mtp::tests::a_batch_killed_at_any_step_leaves_each_photo_and_each_version_whole",
            true,
        );
    }

    #[test]
    fn open_copies_killed_beside_locked_ones_keep_them_in_the_older_version() {
        batch_killed_at_any_step(
            "backup::mtp::tests::open_copies_killed_beside_locked_ones_keep_them_in_the_older_version",
            false,
        );
    }

    /// The test of the full name `test`, in a backup whose older copies are locked and new ones
    /// are `sealed` or open.
    fn batch_killed_at_any_step(test: &'static str, sealed: bool) {
        // The backups and the phone's ID file are in the folder the killed run is given.
        fn root_in(dir: &Path) -> PathBuf {
            let root = fs::read_dir(dir.join("backups")).unwrap().next();
            root.unwrap().unwrap().path()
        }
        let app = Killable::new(test, |dir| {
            let phone = Phone::new();
            copy_backups(&dir.join("phone"), phone.dir.path());
            crate::password::unlock(&root_in(dir), "pw").unwrap();
            back_up(&dir.join("backups"), true).unwrap();
        });
        let made = match sealed {
            true => Changed::new(true),
            false => Changed::beside_locked(),
        };
        let mut versions = 0;
        for n in 0.. {
            let dir = tempfile::tempdir().unwrap();
            copy_backups(made.kept.path(), &dir.path().join("backups"));
            copy_backups(made.phone.dir.path(), &dir.path().join("phone"));
            let root = root_in(dir.path());
            crate::password::unlock(&root, "pw").unwrap();

            let killed = app.run(n, dir.path());

            let at = format!("killed at step {n}");
            let (_, aside) = photos_after_a_cut(&root, sealed, &at);
            // A locked copy moves into history just before the open one takes its place.
            assert!(
                aside <= usize::from(!sealed),
                "{at}: {aside} only in history"
            );
            // What the killed run left is a version of its own, when it is listed as one.
            let photos = |version: Option<&crate::library::AsOf>| -> Vec<Option<Vec<u8>>> {
                let file = |name: &String| {
                    let rel = format!("files/{name}");
                    let copy = crate::library::file_in(&root, version, &rel)?;
                    Some(
                        crate::store::read_file(&crate::store::stored(&copy)?)
                            .ok()?
                            .to_vec(),
                    )
                };
                four_names().iter().map(file).collect()
            };
            let left = photos(None);
            let cut_run = runs(&root).pop().filter(|r| !r.finished && r.seq > 0);
            if killed {
                let s = back_up(&dir.path().join("backups"), true).unwrap();
                assert!(s.errors.is_empty(), "{at}: {:?}", s.errors);
                assert_eq!(right_after_a_cut(&root, sealed, &at), 4, "{at}");
                assert_eq!(staged_in(&root), Vec::<PathBuf>::new(), "{at}");
                if let Some(run) = cut_run {
                    let version = crate::library::as_of(&root, &run.name).unwrap();
                    assert!(photos(Some(&version)) == left, "{at}: its own version");
                    versions += 1;
                }
            }
            crate::password::forget(&root);
            if !killed {
                assert!(n > 15, "only {n} steps");
                break;
            }
        }
        assert!(versions > 0, "no killed run was listed");
    }

    /// Stop, or an unplugged phone, at each step of a backup: the photos that came whole before
    /// it take their places, and nothing is left waiting.
    #[test]
    fn a_batch_ended_by_stop_or_an_unplug_takes_its_place() {
        use std::cell::Cell;
        use std::rc::Rc;
        let made = Changed::new(false);
        for unplug in [false, true] {
            let mut some = 0;
            for n in 0.. {
                made.again();
                let at = format!("step {n}, unplug: {unplug}");
                let cancel = Cancel::default();
                let job = cancel.enter();
                let step = Rc::new(Cell::new(0));
                let steps = Rc::clone(&step);
                let look = move || {
                    if steps.replace(steps.get() + 1) != n {
                        return;
                    }
                    match unplug {
                        true => UNPLUGGED.set(true),
                        false => cancel.stop(),
                    }
                };

                let done = at_each_step(look, || back_up(made.dest.path(), true));
                drop(job);
                UNPLUGGED.set(false);

                let new = right_after_a_cut(&made.root, false, &at);
                assert_eq!(staged_in(&made.root), Vec::<PathBuf>::new(), "{at}");
                some += usize::from(done.is_err() && (1..4).contains(&new));
                if step.get() <= n {
                    break;
                }
            }
            assert!(some > 0, "no run ended in the middle of the batch");
        }
    }

    /// Pause while downloads wait: they take their places before the pause begins, so nothing
    /// waits half done for as long as it lasts.
    #[test]
    fn nothing_waits_in_a_batch_while_the_backup_is_paused() {
        use std::time::{Duration, Instant};
        let made = Changed::new(false);
        let cancel = Cancel::default();
        let _job = cancel.enter();
        let (root, paused) = (made.root.clone(), cancel.clone());
        let look = move || {
            // Once: when the second photo is about to be saved, the first one waits.
            if staged_in(&root.join("files")).len() == 1 && !paused.paused() {
                paused.pause(true);
            }
        };
        let (root, buttons) = (made.root.clone(), cancel.clone());
        let user = std::thread::spawn(move || {
            let by = Instant::now() + Duration::from_secs(60);
            // No photo is opened meanwhile: that could hold up its replacing.
            let mut placed = false;
            while !placed && Instant::now() < by {
                placed = buttons.paused() && staged_in(&root.join("files")).is_empty();
                std::thread::yield_now();
            }
            buttons.stop();
            placed
        });

        let done = at_each_step(look, || back_up(made.dest.path(), true));

        assert!(user.join().unwrap(), "photos waited through the pause");
        assert!(done.is_err());
        assert_eq!(right_after_a_cut(&made.root, false, "paused"), 2);
    }

    /// A link swapped in for the folder while a batch takes its places: each later file looks at
    /// the folders on its way again, so none is written through it.
    #[test]
    fn a_link_swapped_in_while_a_batch_takes_its_places_refuses_the_later_files() {
        let made = Changed::new(false);
        back_up(made.dest.path(), true).unwrap();
        // Now all four are replaced together.
        put_all(made.phone.dir.path(), &four_names(), "3rd");
        let outside = tempfile::tempdir().unwrap();
        let folder = made.root.join("files").join("DCIM");
        let to = outside.path().to_path_buf();
        let look = {
            let folder = folder.clone();
            move || {
                let a = fs::read(folder.join("a.jpg")).unwrap_or_default();
                if a.starts_with(b"DCIM/a.jpg 3rd") && !crate::disk::is_link(&folder) {
                    // Windows moves no folder that holds an open file; the batch's are closed.
                    fs::rename(&folder, folder.with_file_name("moved")).unwrap();
                    crate::disk::link_folder(&to, &folder);
                }
            }
        };

        let s = at_each_step(look, || back_up(made.dest.path(), true)).unwrap();

        assert!(!outside.path().join("c.jpg").exists());
        let refused = |e: &String| e.contains("c.jpg") && e.contains(crate::a_link!());
        assert!(s.errors.iter().any(refused), "{:?}", s.errors);
        assert!(made.root.join("files/moved/a.jpg").exists());
    }

    /// Against a real phone, plugged in with USB debugging and File transfer both on. On Linux
    /// the file manager must not hold the phone: press Eject next to it first.
    #[cfg(any(windows, target_os = "linux"))]
    mod on_phone {
        use super::super::*;
        use crate::phone::shell;
        use std::collections::BTreeSet;

        /// Android 10 and later give File transfer a random serial number, not USB debugging's,
        /// so only the ID the USB debugging backup saved on the phone leads to its folder.
        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn both_modes_back_a_phone_up_into_one_folder() {
            let serial = std::env::var("PB_E2E_SERIAL").expect("PB_E2E_SERIAL");
            let model = shell(&serial, "getprop ro.product.model")
                .trim()
                .replace('-', " ");
            let tmp = tempfile::tempdir().unwrap();
            let pick = Pick {
                apps: false,
                data: false,
                folders: BTreeSet::from(["E2E".to_string()]),
                ..Pick::default()
            };
            let phone = crate::phone::AdbDevice::new(serial.as_str());
            let usb = crate::backup::adb_backup(&phone, &model, tmp.path(), pick.clone(), &|_| {})
                .unwrap();

            let mtp = mtp_backup(tmp.path(), &pick, &|_| {}).unwrap();

            assert_eq!(mtp.root, usb.root);
        }

        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn a_file_transfer_backup_saves_the_phones_id_on_it_and_says_so() {
            let serial = std::env::var("PB_E2E_SERIAL").expect("PB_E2E_SERIAL");
            shell(&serial, &format!("rm -f /sdcard/{}", tag::ON_PHONE));
            let tmp = tempfile::tempdir().unwrap();
            let pick = Pick {
                apps: false,
                data: false,
                folders: BTreeSet::from(["E2E".to_string()]),
                ..Pick::default()
            };

            let s = mtp_backup(tmp.path(), &pick, &|_| {}).unwrap();

            assert!(
                s.notes.iter().any(|n| n == tag::SAVED_ON_PHONE),
                "{:?}",
                s.notes
            );
            let on_phone = shell(&serial, &format!("cat /sdcard/{}", tag::ON_PHONE));
            let in_folder = fs::read_to_string(s.root.join(PHONE_TAG)).unwrap();
            assert_eq!(in_folder.lines().next(), Some(on_phone.trim()));
        }

        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn mtp_backup_keeps_photo_dates() {
            let serial = std::env::var("PB_E2E_SERIAL").expect("PB_E2E_SERIAL");
            let photo = "/sdcard/E2E/Camera/IMG.jpg";
            shell(
                &serial,
                &format!(
                    "touch -t 202001021230.00 {photo}; am broadcast -a android.intent.action.MEDIA_SCANNER_SCAN_FILE -d file://{photo}"
                ),
            );
            let phone_time: i64 = shell(&serial, &format!("stat -c %Y {photo}"))
                .trim()
                .parse()
                .unwrap();
            let tmp = tempfile::tempdir().unwrap();
            let pick = Pick {
                apps: false,
                data: false,
                folders: BTreeSet::from(["E2E".to_string()]),
                ..Pick::default()
            };

            let s = mtp_backup(tmp.path(), &pick, &|_| {}).unwrap();

            let copy = ["files", "E2E", "Camera", "IMG.jpg"]
                .iter()
                .fold(s.root.clone(), |p, part| p.join(part));
            let copy_time = crate::backup::local::stamp(&fs::metadata(&copy).unwrap()).1;
            assert!(
                (copy_time - phone_time).abs() <= 2,
                "copy {copy_time}, phone {phone_time}"
            );
        }
    }

    /// Timing runs: `cargo speed`. Each prints its numbers.
    mod speed {
        use super::*;
        use std::time::Instant;

        /// A backup of 200,000 sums where 100 folders each replace 10 files, their sums
        /// dropped before each folder's downloads as the walk does.
        #[test]
        #[ignore = "timing run"]
        fn sums_dropped_in_100_folders_of_200_000() {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let path = |i: usize| format!("files/DCIM/{:03}/IMG_{i:06}.jpg", i / 1000);
            let mut sums: BTreeMap<BackupRel, String> = (0..200_000)
                .map(|i| (BackupRel::new(&path(i)).unwrap(), format!("{i:064x}")))
                .collect();
            write_sums(root, &sums).unwrap();
            let folders: Vec<Vec<PathBuf>> = (0..100)
                .map(|f| (0..10).map(|n| root.join(path(f * 1000 + n))).collect())
                .collect();

            let started = Instant::now();
            for folder in &folders {
                let replacing: Vec<&Path> = folder.iter().map(PathBuf::as_path).collect();
                drop_sums(root, &mut sums, &replacing, &mut Held::default()).unwrap();
            }
            let took = started.elapsed();

            assert_eq!(sums.len(), 199_000);
            println!("mtpsums: 1,000 sums dropped in 100 folders of 200,000 sums in {took:?}");
        }

        /// A backup of 200,000 sums with "check contents" on, where 100 folders of 1,000 files
        /// each are compared and none differs: the sums dropped before each folder's downloads
        /// as the walk does.
        #[test]
        #[ignore = "timing run"]
        fn sums_kept_in_100_folders_compared_for_contents_of_200_000() {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let path = |i: usize| format!("files/DCIM/{:03}/IMG_{i:06}.jpg", i / 1000);
            let mut sums: BTreeMap<BackupRel, String> = (0..200_000)
                .map(|i| (BackupRel::new(&path(i)).unwrap(), format!("{i:064x}")))
                .collect();
            write_sums(root, &sums).unwrap();
            let folders: Vec<Vec<Wanted>> = (0..100)
                .map(|f| {
                    (0..1000)
                        .map(|n| compared(&root.join(path(f * 1000 + n))))
                        .collect()
                })
                .collect();
            let mut w = Walked::default();

            let started = Instant::now();
            for wanted in &folders {
                w.drop_sums(root, &mut sums, &sure_to_change(wanted))
                    .unwrap();
            }
            let took = started.elapsed();

            println!(
                "mtpcompared: 100 folders of 1,000 compared in 200,000 sums, {} sums left, in {took:?}",
                sums.len()
            );
        }

        /// 150,000 phone files in 3,000 folders, one renamed in each, their names given and the
        /// lists of renamed files saved before each folder's downloads as the walk does.
        #[test]
        #[ignore = "timing run"]
        fn names_given_in_3_000_folders_of_150_000_files() {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let mut names = Names::new(BTreeMap::new(), []);
            let mut cards = Names::new(BTreeMap::new(), []);
            let mut lists = Journals::open(root).unwrap();

            let started = Instant::now();
            for f in 0..3_000 {
                for n in 0..50 {
                    let file = match n {
                        0 => format!("DCIM/{f:04}/a:{n}.jpg"),
                        n => format!("DCIM/{f:04}/IMG_{n:02}.jpg"),
                    };
                    let own = format!("files/{file}");
                    names.claim(&format!("/sdcard/{file}"), &own, &natural("files", &file));
                }
                lists.save_names(root, &mut names, &mut cards).unwrap();
            }
            let took = started.elapsed();

            assert_eq!(load_renamed_counted(root).unwrap().0.len(), 3_000);
            println!("mtpnames: 150,000 names in 3,000 folders, 3,000 renamed, in {took:?}");
        }
    }
}
