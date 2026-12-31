//! Backing up a phone over MTP, for phones without USB debugging.

use crate::backup::adb::PHONE_ID;
use crate::backup::adb::{not_backed_up, not_saved_here};
use crate::backup::checksums::{
    Before, CARD_NAMES, CARD_NAMES_JOURNAL, CHECKSUMS, Held, Journal, RENAMED, RENAMED_JOURNAL,
    card_names_damage_note, drop_sums, give_back_sums, load_names_counted, load_renamed_counted,
    load_sum_file, name_change_line, normalize_sums, renamed_damage_note, save_names, save_renamed,
    saved_or_read, unhashed, update_sums_before,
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
use crate::backup::{FolderList, FolderPhone, Pick, Summary, choose_folder, is_junk, lock_folder};
use crate::disk::{
    BackupRel, BackupRoot, FAT32_MOST, NameCount, Staged, fits, fold_case, free_on, name_count,
    safe_name, stale_staging_note,
};
use crate::export::time::{pc_utc_offset_minutes_at, utc_of_local};
use crate::job::{JobError, Msg, hold, stopped};
use crate::library::{Recorder, gone_from, runs};
use crate::password::{crypt, hex};
use crate::phone::{TWO_MTP, is_phone};
use crate::store::{plain_path, plain_size, seal_staged_hashed};
use crate::words::size;
use bytes::Bytes;
use futures_util::stream;
use mtp_rs::mtp::{
    ByteRange, MtpDevice, MtpDeviceInfo, NewObjectInfo, ObjectHandle, Storage, StorageType,
};
use sha2::Digest;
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

const SHARED_SERIAL: &str = "This phone gives a serial number that many phones share and did not take Phone Backup's ID file, so the next backup in File transfer mode will ask again whether this folder is this phone's. Turn on USB debugging to keep their backups apart.";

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
    /// The checksum file still holds lines that could not be used, until it is written.
    damaged: bool,
    /// The sums hold changes not yet written to disk, such as normalized key spellings.
    sums_dirty: bool,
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
        if drop_sums(root, sums, replacing, &mut self.held, self.damaged)
            .map_err(|e| format!("Cannot write in {}: {e}", root.display()))?
        {
            self.sums_written = true;
            self.damaged = false;
            self.sums_dirty = false;
        }
        Ok(())
    }

    /// Puts the download `ready`, with checksum `sum`, in the place of `f`'s copy. A copy the
    /// quick check called the same was only to be compared, so its sum is still in the checksum
    /// file: it goes first, in its own write, so a run cut off after the replace never leaves the
    /// old sum beside the new copy. A copy that cannot take its place is a problem of the run;
    /// only a sum that cannot be dropped stops the walk.
    fn replace(
        &mut self,
        root: &Path,
        sums: &mut BTreeMap<BackupRel, String>,
        f: Wanted<'_>,
        ready: Staged,
        sum: String,
        rec: &Recorder,
    ) -> Result<(), String> {
        if f.same.is_some() {
            self.drop_sums(root, sums, &[&f.local])?;
        }
        let new = f.had.is_none();
        if let Err(e) = place(ready, &f.local, f.seal.is_some(), f.obj.size, new, rec) {
            self.errors.push(format!("{}: {e}", f.local.display()));
            return Ok(());
        }
        if new {
            rec.added(&f.local, f.obj.size);
        }
        self.sums.insert(f.local.clone(), sum);
        self.copied.push(f.local);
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
            dirty: self.sums_dirty && !self.sums_written,
            disk,
            removed: rec.removed(),
        };
        let saved = update_sums_before(root, &self.copied, &known, ready, before, report);
        if saved.is_ok() {
            self.sums_dirty = false;
        }
        saved
    }
}

/// Backs up the phone in File transfer mode, on the calling thread. Run by `futures`' own small
/// runner, the one mtp-rs uses inside itself, so the app needs no other async runtime.
pub fn mtp_backup(dest: &Path, pick: &Pick, report: &dyn Fn(Msg)) -> Result<Summary, String> {
    futures_executor::block_on(backup_mtp(dest, pick, &[], report))
}

/// [`mtp_backup`] carrying the user's answers about folders in this job.
pub fn mtp_backup_answers(
    dest: &Path,
    pick: &Pick,
    answers: &[tag::FolderAnswer],
    report: &dyn Fn(Msg),
) -> Result<Summary, String> {
    futures_executor::block_on(backup_mtp(dest, pick, answers, report))
}

/// The message when a new folder for a shared serial number cannot be made because the phone
/// did not take Phone Backup's ID file.
const NEW_FOLDER_NEEDS_ID: &str = "The phone did not take Phone Backup's ID file, so Phone Backup did not start a new folder for it: another phone with the same model and serial number could share the folder. Turn on USB debugging instead: it keeps their backups apart.";

async fn backup_mtp(
    dest: &Path,
    pick: &Pick,
    answers: &[tag::FolderAnswer],
    report: &dyn Fn(Msg),
) -> Result<Summary, String> {
    let mut pick = pick.clone();
    pick.files = pick.saves_files();
    let devices = listed().map_err(phone)?;
    // Cameras and watches speak the same protocol; the phone list shows only phones, so the
    // backup opens the phone the user saw there.
    let found = only_phone(&devices, |d| d.vendor_id)?;
    let phone_key = found.location_id.to_string();
    let device = MtpDevice::open_by_location(found.location_id)
        .await
        .map_err(phone)?;
    let info = device.device_info();
    let name = info.model.clone();
    let folder = safe_name(&format!("{}_{}", info.model, info.serial_number));
    let shared = shared_serial(&info.serial_number);
    let on_phone = read_tag(&device).await?;
    let (chosen, declined) = choose_folder(
        dest,
        &folder,
        &FolderPhone {
            key: &phone_key,
            model: &info.model,
            mtp: true,
            android_id: None,
            on_phone: on_phone.as_deref(),
        },
        shared,
        answers,
        report,
    )?;
    let root = chosen.root;
    // Beside a folder the user said is another phone's, a new one must hold what tells the two
    // apart, or the next backup would have to ask about both.
    let held_early = declined && chosen.to_phone && !root.exists();
    if held_early && !put_tag(&device, &chosen.tag).await {
        return Err(NEW_FOLDER_NEEDS_ID.into());
    }
    let mut notes = Vec::new();
    let _only_run = lock_folder(&root, report)?;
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
    let held = held_early || !chosen.to_phone || put_tag(&device, &chosen.tag).await;
    // Without the phone's ID, another phone sharing the serial number could share the folder:
    // the next backup has to ask again.
    if shared && chosen.to_phone && !held {
        notes.push(SHARED_SERIAL.to_string());
    }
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
    let mut rec =
        Recorder::start(&root, "MTP").map_err(|e| cannot(&format!("{CHECKSUMS} or history"), e))?;
    // The one walk of the backup also removes the copies other runs left half written.
    let (disk, left) = Disk::read_and_clean(&root, &|n| report(Msg::Status(checked_here(n))));
    let stale = stale_staging_note(&left);
    let saved = disk.plain_rels(&root);
    let dirs = disk.dir_rels(&root);
    let any_case = crate::disk::ignores_case(&root);
    let mut names = Names::new(renamed_before, saved.iter().map(String::as_str));
    names.on_case_blind_drive(any_case);
    names.seed_folders(dirs.iter().map(String::as_str));
    // SD cards have no path on the phone that MTP tells, so their renamed files go in a list of
    // their own, which keeps their names the same from run to run.
    let mut cards = Names::new(cards_before, saved.iter().map(String::as_str));
    cards.on_case_blind_drive(any_case);
    cards.seed_folders(dirs.iter().map(String::as_str));
    let sums_dirty = normalize_sums(&root, &disk, &mut sums);
    rec.normalize_sums(&root, &disk);

    let mut w = Walked {
        damaged: sums_damaged,
        sums_dirty,
        ..Walked::default()
    };
    let walked = walk(
        &device,
        &root,
        &pick,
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
    let sums = saved_or_read(&saved_sums, &root);
    // Only a run that looked at everything can tell what the phone no longer has, or that every
    // copy now carries the phone's time.
    let everything =
        pick.files && pick.limits().is_empty() && w.errors.is_empty() && w.left_out.is_empty();
    if everything {
        let listed: HashSet<PathBuf> = w.listed.iter().cloned().collect();
        rec.gone(gone_from(&root, &sums, &w.tops, &listed));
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
pub fn mtp_folders() -> Result<FolderList, String> {
    futures_executor::block_on(folders_mtp())
}

async fn folders_mtp() -> Result<FolderList, String> {
    let devices = listed().map_err(phone)?;
    let found = only_phone(&devices, |d| d.vendor_id)?;
    let device = MtpDevice::open_by_location(found.location_id)
        .await
        .map_err(phone)?;
    let mut tops = BTreeSet::new();
    let mut partial = false;
    for storage in some_storage(storages(&device).await.map_err(phone)?)? {
        let listed = storage.collect_objects(None).await.map_err(phone)?;
        partial |= !listed.skipped.is_empty();
        add_mtp_tops(
            &mut tops,
            &mut partial,
            listed
                .objects
                .iter()
                .map(|o| (o.filename.as_str(), o.is_folder())),
        );
    }
    Ok(FolderList {
        names: tops.into_iter().collect(),
        partial,
    })
}

/// Adds what one storage's top holds to `tops`, as [`add_tops`] does, leaving out a folder
/// whose name has a line break and marking `partial`: the backup copies nothing from such a
/// folder.
fn add_mtp_tops<'a>(
    tops: &mut BTreeSet<String>,
    partial: &mut bool,
    top: impl IntoIterator<Item = (&'a str, bool)>,
) {
    for (name, folder) in top {
        if folder && broken_name(name).is_some() {
            *partial = true;
        } else {
            add_tops(tops, [(name, folder)]);
        }
    }
}

/// Adds to `tops` what one storage's top holds, as (name, is a folder): each folder the backup
/// walks, and "" when a file there is backed up.
pub(super) fn add_tops<'a>(
    tops: &mut BTreeSet<String>,
    top: impl IntoIterator<Item = (&'a str, bool)>,
) {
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
    if !pick.files {
        return Ok(());
    }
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
        // The folder's path inside the storage goes along, for the folder and type choices.
        let mut folders = Folders::new();
        while let Some((parent, rel)) = folders.next() {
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
                    folders.push(&top, path, obj.handle, &mut w.errors);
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
            for f in wanted {
                // The sum of a copy the quick check calls the same; with none, the download
                // replaces the copy.
                let same_as = f.same.and_then(|_| backup_sum(&f.local));
                // Pause waits between files, never inside a download.
                if hold() {
                    return Err(JobError::Stopped.into());
                }
                if let Err(e) = crate::disk::no_link_to_write(root, &f.local) {
                    w.errors.push(format!("{}: {e}", f.local.display()));
                    continue;
                }
                // The walk copies as it lists, so room is checked file by file.
                let kept_copy = kept_bytes(f.had, disk.fat);
                let needed = room_needed(f.obj.size, f.seal.is_some(), kept_copy);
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
                    Ok(Got::Ready(ready, sum)) => w.replace(root, sums, f, ready, sum, rec)?,
                    Err(Fail::Lost) => return Err(JobError::Disconnected.into()),
                    Err(Fail::Stopped) => return Err(JobError::Stopped.into()),
                    Err(Fail::Other(e)) => w.errors.push(format!("{}: {e}", f.local.display())),
                }
            }
        }
    }
    Ok(())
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
/// ("check contents"): its sum stays unless its download differs (see `Walked::replace`), so a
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

/// The problem note when the list of SD card names could not be saved.
fn card_names_lost(e: &io::Error) -> String {
    format!(
        "The list of SD card names could not be saved ({e}), so the SD card files whose names had to change may be copied again under a new name next time."
    )
}

/// The folders of one storage still to walk, each walked once: a faulty phone can list a folder
/// inside itself or twice, so a handle already queued is skipped and named in `errors`.
struct Folders {
    queued: HashSet<ObjectHandle>,
    stack: Vec<(Option<ObjectHandle>, String)>,
}

impl Folders {
    /// The storage root, before any folder is walked.
    fn new() -> Self {
        Folders {
            queued: HashSet::new(),
            stack: vec![(None, String::new())],
        }
    }

    /// The next folder to walk, with its path inside the storage; None once all are walked.
    fn next(&mut self) -> Option<(Option<ObjectHandle>, String)> {
        self.stack.pop()
    }

    /// Queues the folder `handle` at `path` inside the storage, once: a repeat is named in
    /// `errors` and skipped.
    fn push(&mut self, top: &str, path: String, handle: ObjectHandle, errors: &mut Vec<String>) {
        if self.queued.insert(handle) {
            self.stack.push((Some(handle), path));
        } else {
            errors.push(format!("{top}/{path}: folder listed twice, skipped"));
        }
    }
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
/// (see `Walked::replace`). `local` ends in `.pbenc` when it is sealed with `seal`. The copy keeps
/// `phone_time`, the file's time on the phone, when the phone gave one. When the download has
/// the SHA-256 `same_as` (the backup's copy's), it is dropped and the copy stays.
async fn download(
    storage: &Storage,
    handle: ObjectHandle,
    size: u64,
    phone_time: Option<i64>,
    local: &Path,
    seal: Option<&crypt::Key>,
    same_as: Option<&str>,
) -> Result<Got, Fail> {
    let plain = plain_path(local);
    if let Some(dir) = plain.parent() {
        fs::create_dir_all(dir)?;
    }
    let mut staged = Staged::new(&plain)?;
    let mut dl = storage.download(handle, ByteRange::Full).await?;
    let mut got = 0;
    // Hashed as it arrives, so the copy is not read again for its checksum.
    let mut hasher = sha2::Sha256::new();
    {
        let mut out = std::io::BufWriter::new(staged.file()?);
        while let Some(chunk) = dl.next_chunk().await {
            if stopped() {
                return Err(Fail::Stopped);
            }
            let chunk = chunk?;
            got = counted(got, chunk.len(), size)?;
            hasher.update(&chunk);
            out.write_all(&chunk)?;
        }
        out.flush()?;
    }
    let plain_sum = hex(&hasher.finalize());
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
    if let Some(sum) = same_as
        && plain_sum.eq_ignore_ascii_case(sum)
    {
        // The plain copy's checksum is the download's; a sealed copy's is of its sealed bytes.
        return Ok(Got::Kept(seal.is_none().then_some(plain_sum)));
    }
    let (ready, sum) = ready_copy(staged, &plain_sum, local, seal, phone_time)?;
    Ok(Got::Ready(ready, sum))
}

/// What became of a whole download, with the checksum of the copy the backup keeps, as
/// `checksums.sha256` lists it, when it is known without reading the copy again.
enum Got {
    /// It held what the backup's copy holds, so that copy stays.
    Kept(Option<String>),
    /// It differs, and waits beside the copy to take its place (see `Walked::replace`).
    Ready(Staged, String),
}

/// Puts the whole download `ready` in its place at `local`, `size` bytes on the phone, after
/// the older copy has moved into history; `new` when the backup had no copy of it. The change
/// is in the run's log before it happens, so a crash right after still finds it in this run.
/// A copy moved into history comes back when the download cannot take its place.
fn place(
    ready: Staged,
    local: &Path,
    sealed: bool,
    size: u64,
    new: bool,
    rec: &Recorder,
) -> io::Result<()> {
    rec.expect(&[(local, size, new)]);
    let plain = plain_path(local);
    rec.replace(local, sealed.then_some(plain.as_path()), || ready.commit())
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

/// The room on this computer a download of `size` bytes takes while it is made: the download
/// itself, its sealed copy beside it while it is `sealed`, and the `kept_copy` bytes of a full
/// copy that history keeps of the file it replaces, on a drive without hard links (FAT, exFAT).
fn room_needed(size: u64, sealed: bool, kept_copy: Option<u64>) -> u64 {
    let sealed_copy = if sealed { size } else { 0 };
    size.saturating_add(sealed_copy)
        .saturating_add(kept_copy.unwrap_or(0))
}

/// True when a file's size and phone time after its download are those the walk listed. A
/// phone that gives no time is judged by size alone.
fn unchanged_during_copy(before: (u64, Option<i64>), after: (u64, Option<i64>)) -> bool {
    before == after
}

/// The whole download in `staged`, made ready to take its place at `local`: sealed with `seal`
/// when given, and dated with the phone's time when the phone gave one, as a copy over USB
/// debugging is. Without a phone time a plain copy keeps its own and a sealed one is dated now.
/// Also the checksum of the copy as stored: `plain_sum`, the download's, for a plain copy, and
/// that of the sealed bytes, made as they are written, for a sealed one.
fn ready_copy(
    mut staged: Staged,
    plain_sum: &str,
    local: &Path,
    seal: Option<&crypt::Key>,
    phone_time: Option<i64>,
) -> std::io::Result<(Staged, String)> {
    match seal {
        Some(key) => {
            let now = || {
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs() as i64)
            };
            let (mut sealed, sum) = seal_staged_hashed(staged.path(), local, key)?;
            if let Some(t) = system_time(phone_time.unwrap_or_else(now)) {
                sealed.file()?.set_modified(t)?;
            }
            Ok((sealed, sum))
        }
        None => {
            if let Some(t) = phone_time.and_then(system_time) {
                staged.file()?.set_modified(t)?;
            }
            Ok((staged, plain_sum.to_string()))
        }
    }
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
    use crate::backup::checksums::{
        backup_rel, drop_sums, load_sums, sha256, update_sums, write_sums,
    };
    use crate::disk::{After, Killable, cut_off};
    use std::sync::Arc;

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

    /// A pretend MTP phone with one storage, shown alone on this thread; its overrides are reset
    /// before it is unregistered when dropped.
    struct VirtualPhone {
        location: u64,
        _dir: tempfile::TempDir,
    }

    impl VirtualPhone {
        fn new(serial: &str, undescribable: &[&str]) -> Self {
            use mtp_rs::virtual_device::{
                VirtualDeviceConfig, VirtualStorageConfig, register_virtual_device,
            };
            let dir = tempfile::tempdir().unwrap();
            let storage = dir.path().join("storage");
            fs::create_dir_all(storage.join("DCIM")).unwrap();
            fs::write(storage.join("hidden.txt"), "x").unwrap();
            let config = VirtualDeviceConfig {
                manufacturer: "Google".into(),
                model: "Pixel MTP".into(),
                serial: serial.into(),
                storages: vec![VirtualStorageConfig {
                    description: "Internal shared storage".into(),
                    capacity: 1 << 30,
                    backing_dir: storage,
                    read_only: false,
                }],
                dates_include_offset: true,
                watch_backing_dirs: false,
                event_poll_interval: std::time::Duration::ZERO,
                undescribable_objects: undescribable.iter().map(|s| s.to_string()).collect(),
                ..Default::default()
            };
            let listed = register_virtual_device(&config);
            let location = listed.location_id;
            mtp_lists_only(Some(vec![listed]));
            Self {
                location,
                _dir: dir,
            }
        }
    }

    impl Drop for VirtualPhone {
        fn drop(&mut self) {
            mtp_shows_no_storage(false);
            mtp_lists_only(None);
            mtp_rs::virtual_device::unregister_virtual_device(self.location);
        }
    }

    #[test]
    fn a_folder_list_says_when_an_entry_could_not_be_read() {
        let _phone = VirtualPhone::new("MTPTEST0002", &["hidden.txt"]);

        let list = mtp_folders().unwrap();

        assert!(list.partial, "{list:?}");
        assert_eq!(list.names, ["DCIM"]);
    }

    #[test]
    fn a_locked_phone_shows_no_storage_rather_than_no_folders() {
        let _phone = VirtualPhone::new("MTPTEST0003", &[]);
        mtp_shows_no_storage(true);

        let list = mtp_folders();

        assert_eq!(list, Err(NO_STORAGE.to_string()));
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

            let (placed, cut) = cut_off(n, After::Works, || {
                place(ready, &local, false, 3, false, &rec)
            });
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

        assert!(drop_sums(root, &mut sums, &[&local], &mut Held::default(), false).is_err());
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
        place(
            downloaded(&paths[0], b"new"),
            &paths[0],
            false,
            3,
            false,
            &rec,
        )
        .unwrap();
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
                        w.replace(root, &mut sums, f, staged, sum, &rec)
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

        drop_sums(root, &mut sums, &[&local], &mut Held::default(), false).unwrap();
        place(downloaded(&local, b"new"), &local, false, 3, false, &rec).unwrap();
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
                    drop_sums(
                        root,
                        &mut sums,
                        &[&all[0], &all[1]],
                        &mut Held::default(),
                        false,
                    )?;
                    for path in &all {
                        let mut staged = Staged::new(path)?;
                        staged.file()?.write_all(b"new")?;
                        place(staged, path, false, 3, false, &rec)?;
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
                drop_sums(root, &mut sums, &replacing, &mut Held::default(), false).unwrap();
                for local in &locals {
                    if placed == cut {
                        break 'walk;
                    }
                    place(downloaded(local, b"new"), local, false, 3, false, &rec).unwrap();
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
            .map(|f| {
                usize::from(drop_sums(root, &mut sums, &[f], &mut Held::default(), false).unwrap())
            })
            .sum();
        // A folder with nothing listed to replace writes nothing.
        let none = drop_sums(
            root,
            &mut sums,
            &[&root.join("files/new.jpg")],
            &mut Held::default(),
            false,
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
                place(downloaded(&local, b"new"), &local, false, 3, true, &rec).unwrap();
                rec.added(&local, 3);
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
    fn an_mtp_copy_keeps_the_phone_file_time() {
        let dir = tempfile::tempdir().unwrap();
        crate::backup::pull::tests::in_a_backup_with_a_password(dir.path());
        let plain = dir.path().join("a.jpg");
        let sealed = dir.path().join("b.jpg.pbenc");
        let key = crypt::Key::random();

        ready_copy(
            downloaded(&plain, b"photo"),
            "",
            &plain,
            None,
            Some(PHONE_TIME),
        )
        .unwrap()
        .0
        .commit()
        .unwrap();
        let staged = downloaded(&dir.path().join("b.jpg"), b"photo");
        ready_copy(staged, "", &sealed, Some(&key), Some(PHONE_TIME))
            .unwrap()
            .0
            .commit()
            .unwrap();

        assert_eq!(Some(time_of(&plain)), system_time(PHONE_TIME));
        assert_eq!(Some(time_of(&sealed)), system_time(PHONE_TIME));
    }

    #[test]
    fn the_checksum_made_while_downloading_is_the_one_of_the_copy_kept() {
        let dir = tempfile::tempdir().unwrap();
        crate::backup::pull::tests::in_a_backup_with_a_password(dir.path());
        let plain = dir.path().join("a.jpg");
        let sealed = dir.path().join("b.jpg.pbenc");
        let key = crypt::Key::random();
        let photo_sum = hex(&sha2::Sha256::digest(b"photo"));

        let (staged, plain_sum) =
            ready_copy(downloaded(&plain, b"photo"), &photo_sum, &plain, None, None).unwrap();
        staged.commit().unwrap();
        let staged = downloaded(&dir.path().join("b.jpg"), b"photo");
        let (staged, sealed_sum) =
            ready_copy(staged, &photo_sum, &sealed, Some(&key), None).unwrap();
        staged.commit().unwrap();

        assert_eq!(plain_sum, sha256(&plain).unwrap());
        assert_eq!(sealed_sum, sha256(&sealed).unwrap());
        assert_ne!(sealed_sum, photo_sum);
    }

    #[test]
    fn an_unknown_phone_time_leaves_the_copy_time_alone() {
        let dir = tempfile::tempdir().unwrap();
        let local = dir.path().join("a.jpg");
        let staged = downloaded(&local, b"photo");
        let written = time_of(staged.path());

        ready_copy(staged, "", &local, None, None)
            .unwrap()
            .0
            .commit()
            .unwrap();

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
    fn a_mtp_folder_with_a_line_break_is_left_out_and_marks_the_list_partial() {
        let mut tops = BTreeSet::new();
        let mut partial = false;

        add_mtp_tops(
            &mut tops,
            &mut partial,
            [("DCIM", true), ("odd\nfolder", true), ("notes.txt", false)],
        );

        let names: Vec<&str> = tops.iter().map(String::as_str).collect();
        assert_eq!(names, ["", "DCIM"]);
        assert!(partial);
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
                "1 line of the list of SD card names could not be read and was left out, so a restore may put the file it named back under the name the backup gave it, and the next backup may copy it again under a new name."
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

        pick.only = Arc::new(["Download/a.pdf".to_string(), "b.txt".to_string()].into());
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
        let folder = ObjectHandle(7);
        let mut folders = Folders::new();
        let mut errors = Vec::new();
        let mut visited = Vec::new();
        while let Some((handle, path)) = folders.next() {
            visited.push((handle, path));
            if handle.is_none() {
                folders.push("files", "A".into(), folder, &mut errors);
                folders.push("files", "A".into(), folder, &mut errors);
                folders.push("files", "B".into(), ObjectHandle(8), &mut errors);
            }
        }

        assert_eq!(
            visited,
            [
                (None, String::new()),
                (Some(ObjectHandle(8)), "B".into()),
                (Some(folder), "A".into())
            ]
        );
        assert_eq!(errors, ["files/A: folder listed twice, skipped"]);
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
        assert_eq!(room_needed(100, false, None), 100);
        // Plain and sealed staging copies side by side.
        assert_eq!(room_needed(100, true, None), 200);
        // A drive without hard links keeps a full copy of the file it replaces.
        assert_eq!(room_needed(100, false, Some(80)), 180);
        assert_eq!(room_needed(100, true, Some(80)), 280);
        assert_eq!(room_needed(u64::MAX, true, Some(1)), u64::MAX);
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
                drop_sums(root, &mut sums, &replacing, &mut Held::default(), false).unwrap();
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
