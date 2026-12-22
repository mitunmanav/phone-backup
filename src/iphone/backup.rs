//! Backing up an iPhone: Apple's own backup of it, sent by the iPhone into the backup's `apple`
//! folder and read into this app's files, and its photos and videos copied straight from it.

use super::link::{Details, Iphone, Progress};
use crate::apple_backup::{
    APPLE_FOLDER, BackupInfo, Copied, OpenError, Opened, finish, keep_stream, kept, ready_folder,
    save_into,
};
use crate::backup::{Pick, Summary};
use crate::disk::{BackupRel, BackupRoot, write_whole};
use crate::job::{JobError, Msg, stopped};
use crate::library::Recorder;
use crate::password::lock_of;
use crate::words::count;
use plist::{Dictionary, Value};
use std::path::Path;
use zeroize::Zeroizing;

/// What the user chose for an iPhone backup.
#[derive(Clone, Debug)]
pub struct IphonePick {
    /// Photos and videos of the Camera Roll.
    pub photos: bool,
    /// Apple's backup: contacts, messages, calls, calendar, notes and voice memos.
    pub personal: bool,
    /// The iPhone's own backup password, to read an encrypted backup. Never saved.
    pub password: Option<Zeroizing<String>>,
    /// A backup password to turn on for the iPhone first (which brings call history), when
    /// it has none.
    pub new_password: Option<Zeroizing<String>>,
}

impl Default for IphonePick {
    fn default() -> Self {
        IphonePick {
            photos: true,
            personal: true,
            password: None,
            new_password: None,
        }
    }
}

/// Said when a backup with a password would keep Apple's copy of the iPhone unencrypted.
pub const NEEDS_IPHONE_PASSWORD: &str = "This backup has a password, so the iPhone's own backup password must be on too, or Apple's copy of it would be readable here. Turn on \"Include call history\" and give the iPhone a backup password, then back up again.";

/// `Info.plist` beside Apple's backup, as the Apple Devices app writes it: which iPhone it holds.
fn info_plist(details: &Details) -> Vec<u8> {
    let mut d = Dictionary::new();
    let name = if details.name.is_empty() {
        "iPhone"
    } else {
        &details.name
    };
    d.insert("Device Name".into(), name.into());
    d.insert("Display Name".into(), name.into());
    d.insert("Product Type".into(), details.model.clone().into());
    d.insert("Product Version".into(), details.ios.clone().into());
    d.insert("Unique Identifier".into(), details.udid.clone().into());
    d.insert("Target Identifier".into(), details.udid.clone().into());
    d.insert("Target Type".into(), "Device".into());
    d.insert(
        "Last Backup Date".into(),
        Value::Date(std::time::SystemTime::now().into()),
    );
    let mut out = Vec::new();
    // Writing to memory cannot fail.
    let _ = Value::Dictionary(d).to_writer_xml(&mut out);
    out
}

/// Backs up `phone` into its backup folder in `dest`, as `pick` says. Err, in words for the
/// user, when nothing could be backed up; a part that could not be is said in the summary.
pub fn iphone_backup(
    phone: &dyn Iphone,
    dest: &Path,
    pick: &IphonePick,
    report: &dyn Fn(Msg),
) -> Result<Summary, String> {
    report(Msg::Status("Asking the iPhone about itself…".into()));
    let mut details = phone.details()?;
    let udid = BackupRel::new(&details.udid)
        .filter(|_| !details.udid.contains('/'))
        .ok_or("The iPhone did not give its ID. Unplug it, plug it in again and unlock it.")?;
    let info = BackupInfo {
        name: if details.name.is_empty() {
            "iPhone".into()
        } else {
            details.name.clone()
        },
        model: details.model.clone(),
        ios: details.ios.clone(),
        udid: details.udid.clone(),
        encrypted: details.encrypts,
        finished: true,
        ..BackupInfo::default()
    };
    let (root, _held) = ready_folder(dest, &info, report)?;
    let apple_root = root.at(&BackupRel::fixed(APPLE_FOLDER));
    let cannot = |e: std::io::Error| format!("Cannot write in {} ({e}).", root.display());
    std::fs::create_dir_all(&apple_root).map_err(cannot)?;
    if let Some(password) = pick.new_password.as_ref().filter(|_| !details.encrypts) {
        report(Msg::Status(
            "Turning on the iPhone's backup password. If the iPhone asks, unlock it and type its passcode…".into(),
        ));
        phone.set_backup_password(&apple_root, password)?;
        details.encrypts = true;
    }
    let has_password = lock_of(&root).map_err(|e| e.to_string())?.is_some();
    if pick.personal && has_password && !details.encrypts {
        return Err(NEEDS_IPHONE_PASSWORD.into());
    }
    let rec = Recorder::start(&root, "iPhone over USB").map_err(|e| {
        format!(
            "Cannot read the checksums or history in {} ({e}). Close any program using it, then try again.",
            root.display()
        )
    })?;
    let (mut held, mut written, mut problems, mut notes) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let mut data = Vec::new();

    if pick.personal {
        let folder = apple_root.at(&udid);
        std::fs::create_dir_all(&folder).map_err(cannot)?;
        write_whole(
            &folder.at(&BackupRel::fixed("Info.plist")),
            &info_plist(&details),
        )
        .map_err(cannot)?;
        report(Msg::Status(
            "Backing up the iPhone. If it asks, unlock it and type its passcode to allow the backup…".into(),
        ));
        let progress = |p: Progress| {
            if p.percent >= 0.0 {
                report(Msg::Step {
                    done: p.percent.clamp(0.0, 100.0) as usize,
                    total: 100,
                    line: format!(
                        "Backing up the iPhone: {}% ({} received)…",
                        p.percent.clamp(0.0, 100.0).round(),
                        crate::words::size(p.bytes)
                    ),
                });
            }
            !stopped()
        };
        phone.apple_backup(&apple_root, &progress)?;
        match Opened::open(&folder, pick.password.as_ref().map(|p| p.as_str())) {
            Ok(backup) => {
                let saved = save_into(&backup, &root, &rec, report).map_err(String::from)?;
                held.extend(saved.held.iter().cloned());
                written.extend(saved.written.iter().cloned());
                problems.extend(saved.problems.iter().cloned());
                notes.push(saved.saved.clone());
                data = kept(&saved, details.encrypts);
            }
            Err(OpenError::NeedsPassword) => notes.push(
                "Apple's backup of the iPhone is saved, encrypted, in the apple folder. Type the iPhone's backup password when you back up to also save its contacts, messages and calls in a form this app shows.".into(),
            ),
            Err(e) => problems.push(e.to_string()),
        }
    }
    if stopped() {
        return Err(JobError::Stopped.into());
    }

    let mut photos = 0usize;
    let mut copied = 0usize;
    if pick.photos {
        report(Msg::Status("Reading the iPhone's photos…".into()));
        match phone.camera_roll() {
            Ok(found) => {
                let c = copy_photos(&found, phone, &root, &rec, report).map_err(String::from)?;
                photos = c.held.len();
                copied = c.written.len();
                held.extend(c.held);
                written.extend(c.written);
                problems.extend(c.problems);
            }
            Err(why) => problems.push(format!("The photos could not be read: {why}")),
        }
    }
    if pick.photos && photos == 0 && problems.is_empty() {
        notes.push("The iPhone has no photos or videos on it. Photos kept only in iCloud are not on the iPhone: turn on Download and Keep Originals (Settings, Photos) to get them.".into());
    } else if photos > 0 {
        notes.push(format!(
            "{} photos and videos are in the backup, {} copied this time.",
            count(photos),
            count(copied)
        ));
    }
    let summary = Summary {
        name: info.name,
        root,
        files: photos,
        copied,
        errors: Vec::new(),
        data,
        notes,
        problems,
        full: pick.photos && pick.personal,
        pick: Pick::default(),
        report_saved: true,
    };
    Ok(finish(summary, rec, &written, &held, report))
}

/// Copies the photos `found` on `phone` into `files/DCIM` of `root`. One copy already there
/// with the same size is left whole.
pub(crate) fn copy_photos(
    found: &[super::link::Photo],
    phone: &dyn Iphone,
    root: &Path,
    rec: &Recorder,
    report: &dyn Fn(Msg),
) -> Result<Copied, JobError> {
    let mut out = Copied::default();
    let mut failed = 0usize;
    for (n, photo) in found.iter().enumerate() {
        if stopped() {
            return Err(JobError::Stopped);
        }
        report(Msg::Progress {
            done: n,
            total: found.len(),
            now: photo.path.clone(),
        });
        let Some(at) = BackupRel::new(&format!("files/DCIM/{}", photo.path)) else {
            failed = failed.saturating_add(1);
            continue;
        };
        let path = root.at(&at);
        let saved = phone
            .open_photo(&photo.path)
            .map_err(std::io::Error::other)
            .and_then(|mut r| keep_stream(rec, &path, &mut r, Some(photo.size)));
        match saved {
            Ok((p, wrote)) => {
                if wrote {
                    out.written.push(p.clone());
                }
                out.held.push(p);
            }
            Err(_) => failed = failed.saturating_add(1),
        }
    }
    if failed > 0 {
        out.problems.push(format!(
            "{} photos or videos could not be copied from the iPhone. Keep it unlocked and plugged in, then back up again.",
            count(failed)
        ));
    }
    Ok(out)
}
