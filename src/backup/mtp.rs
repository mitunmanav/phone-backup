//! Backing up a phone over MTP, for phones without USB debugging.

use crate::backup::adb::unclashed;
use crate::backup::checksums::{read_sums, rel, save_renamed, update_sums};
use crate::backup::data::sums_lost;
use crate::backup::report::write_report;
use crate::backup::{Pick, Summary, is_junk};
use crate::disk::safe_name;
use crate::job::{LOCKED, Msg, STOPPED, hold, stopped};
use crate::library::{Recorder, gone_from};
use crate::password::{crypt, locked};
use crate::store::{plain_size, seal_beside};
use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

#[tokio::main(flavor = "current_thread")]
pub async fn mtp_backup(dest: &Path, pick: &Pick, report: &dyn Fn(Msg)) -> Result<Summary, String> {
    use mtp_rs::mtp::{ByteRange, MtpDevice};
    use std::io::Write;

    // The phone side failed, so the advice is about the phone.
    let phone = |e: mtp_rs::Error| {
        format!("{e}. Check the cable and that the phone is unlocked, then press Try again.")
    };
    let device = MtpDevice::open_first().await.map_err(phone)?;
    let info = device.device_info();
    let name = info.model.clone();
    let root = dest.join(safe_name(&format!("{}_{}", info.model, info.serial_number)));
    let (mut files, mut copied, mut errors) = (0, Vec::new(), Vec::new());
    let mut kept = Vec::new();
    if locked(&root) {
        report(Msg::Locked(root.clone()));
        return Err(LOCKED.into());
    }
    // Files whose Windows name differs from the phone's: (path in the backup, phone path).
    let mut renames = Vec::new();
    let rec = Recorder::start(&root, "MTP");
    // Windows ignores letter case, so IMG.jpg and img.jpg would overwrite each other.
    let mut seen = HashSet::new();

    for (n, storage) in device.storages().await.map_err(phone)?.iter().enumerate() {
        let desc = &storage.info().description;
        // First storage is the phone's internal storage: same folder an ADB backup uses.
        let base = if n == 0 {
            root.join("files")
        } else {
            // Two cards with the same name would share one folder and skip each other's files.
            unclashed(
                &mut seen,
                &root.join(format!("storage_{}", safe_name(desc))),
            )
        };
        // The folder's path inside the storage goes along, for the folder and type choices.
        let mut stack = vec![(None, base.clone(), String::new())];
        while let Some((parent, dir, rel)) = stack.pop() {
            if hold() {
                // Copied files may replace older ones whose sums no longer match.
                let _ = update_sums(&root, &copied, &[], report);
                return Err(STOPPED.into());
            }
            let now = dir
                .strip_prefix(&root)
                .unwrap_or(&dir)
                .display()
                .to_string();
            // Total is unknown until the walk ends, so progress reports 0 for it.
            report(Msg::Progress {
                done: copied.len(),
                total: 0,
                now,
            });
            let objects = match storage.list_objects(parent).await {
                // Sorted, so the same file gets the same " (2)" name on every run.
                Ok(mut o) => {
                    o.sort_by(|a, b| a.filename.cmp(&b.filename));
                    o
                }
                Err(e) => {
                    errors.push(format!("{}: {e}", dir.display()));
                    continue;
                }
            };
            for obj in objects {
                let local = dir.join(safe_name(&obj.filename));
                let path = if rel.is_empty() {
                    obj.filename.clone()
                } else {
                    format!("{rel}/{}", obj.filename)
                };
                if obj.is_folder() {
                    if obj.filename != ".thumbnails" {
                        stack.push((Some(obj.handle), local, path));
                    }
                    continue;
                }
                let local = unclashed(&mut seen, &local);
                if is_junk(&format!("/sdcard/{path}")) || !pick.wants(&path, obj.size) {
                    continue;
                }
                // With scope "all", the file is kept sealed as X.pbenc.
                let seal = rec.seal_for(&local);
                let local = match seal {
                    Some(_) => crypt::sealed_path(&local),
                    None => local,
                };
                files += 1;
                // Names changed for Windows go back to the phone under their real names.
                if n == 0 && super::checksums::rel(&base, &local) != path {
                    renames.push((
                        super::checksums::rel(&root, &local),
                        format!("/sdcard/{path}"),
                    ));
                }
                // A file sealed with the backup's password is compared by its plain size.
                if let Ok(metadata) = fs::metadata(&local)
                    && let Some(backup_size) = plain_size(&local, metadata.len())
                {
                    let (phone_time, backup_time) = if backup_size == obj.size {
                        let phone_time = local_phone_time_seconds(obj.modified.as_ref());
                        let backup_time = metadata
                            .modified()
                            .ok()
                            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                            .and_then(|time| i64::try_from(time.as_secs()).ok());
                        (phone_time, backup_time)
                    } else {
                        (None, None)
                    };
                    if !should_copy(obj.size, backup_size, phone_time, backup_time) {
                        kept.push(local);
                        continue;
                    }
                }
                // Pause waits between files, never inside a download.
                if hold() {
                    let _ = update_sums(&root, &copied, &[], report);
                    return Err(STOPPED.into());
                }
                let existed = local.exists();
                // The whole name plus a suffix, so it never matches another file's name.
                let mut part = local.clone().into_os_string();
                part.push(".part-download");
                let part = PathBuf::from(part);
                let result: Result<(), String> = async {
                    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
                    let mut out = fs::File::create(&part).map_err(|e| e.to_string())?;
                    let mut dl = storage
                        .download(obj.handle, ByteRange::Full)
                        .await
                        .map_err(|e| e.to_string())?;
                    while let Some(chunk) = dl.next_chunk().await {
                        if stopped() {
                            return Err(STOPPED.to_string());
                        }
                        out.write_all(&chunk.map_err(|e| e.to_string())?)
                            .map_err(|e| e.to_string())?;
                    }
                    drop(out);
                    let ready = match seal {
                        Some(key) => {
                            seal_beside(&part, &local, key, None).map_err(|e| e.to_string())?
                        }
                        None => part.clone(),
                    };
                    // Only a fully downloaded file gets its real name, once the older copy is kept.
                    if let Err(e) = rec.keep_old(&local) {
                        let _ = fs::remove_file(&ready);
                        return Err(e.to_string());
                    }
                    fs::rename(&ready, &local).map_err(|e| e.to_string())
                }
                .await;
                match result {
                    Ok(()) => {
                        if !existed {
                            rec.added(&local, obj.size);
                        }
                        copied.push(local)
                    }
                    Err(e) => {
                        let _ = fs::remove_file(&part);
                        errors.push(format!("{}: {e}", local.display()));
                    }
                }
            }
        }
    }
    let _ = fs::create_dir_all(&root);
    kept.extend(copied.iter().cloned());
    let mut notes = match update_sums(&root, &copied, &kept, report) {
        Ok(()) => Vec::new(),
        Err(e) => vec![sums_lost(&e)],
    };
    if let Err(e) = save_renamed(&root, renames) {
        notes.push(format!(
            "The list of renamed files could not be saved ({e}), so a restore would put some files back under their Windows names."
        ));
    }
    // Only a run that looked at everything can tell what the phone no longer has.
    if pick.limits().is_empty() && errors.is_empty() {
        let tops: BTreeSet<String> = kept
            .iter()
            .filter_map(|p| {
                let r = rel(&root, p);
                Some(r.split_once('/')?.0.to_string())
            })
            .collect();
        let tops: Vec<String> = tops.into_iter().collect();
        rec.gone(gone_from(
            &root,
            &read_sums(&root),
            &tops,
            &kept.iter().cloned().collect(),
        ));
    }
    rec.finish();
    let s = Summary {
        name,
        root,
        files,
        copied: copied.len(),
        errors,
        data: Vec::new(),
        notes,
        full: false,
        pick: Pick {
            files: true,
            apps: false,
            data: false,
            ..pick.clone()
        },
    };
    write_report(&s, &copied);
    Ok(s)
}

fn should_copy(
    phone_size: u64,
    backup_size: u64,
    phone_time: Option<i64>,
    backup_time: Option<i64>,
) -> bool {
    phone_size != backup_size
        || matches!((phone_time, backup_time), (Some(phone), Some(backup)) if phone > backup)
}

fn phone_time_seconds(
    modified: Option<&mtp_rs::mtp::DateTime>,
    offset: mtp_rs::mtp::UtcOffset,
) -> Option<i64> {
    modified?.to_unix_seconds_with_fallback(offset)
}

fn local_phone_time_seconds(modified: Option<&mtp_rs::mtp::DateTime>) -> Option<i64> {
    use mtp_rs::mtp::UtcOffset;

    let utc_seconds = phone_time_seconds(modified, UtcOffset::UTC)?;
    let offset = pc_utc_offset_minutes_at(utc_seconds)?;
    phone_time_seconds(modified, UtcOffset::from_minutes(offset)?)
}

#[cfg(windows)]
fn pc_utc_offset_minutes_at(utc_seconds: i64) -> Option<i16> {
    use mtp_rs::mtp::{DateTime, UtcOffset};
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};

    let ticks = u64::try_from(
        utc_seconds
            .checked_add(11_644_473_600)?
            .checked_mul(10_000_000)?,
    )
    .ok()?;
    let file_time = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    // SAFETY: both calls only read and fill the structs they are given; null means the current time zone.
    let local = unsafe {
        let mut utc = std::mem::zeroed();
        if FileTimeToSystemTime(&file_time, &mut utc) == 0 {
            return None;
        }
        let mut local = utc;
        if SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut local) == 0 {
            return None;
        }
        local
    };
    let local_as_utc = DateTime::new(
        local.wYear,
        u8::try_from(local.wMonth).ok()?,
        u8::try_from(local.wDay).ok()?,
        u8::try_from(local.wHour).ok()?,
        u8::try_from(local.wMinute).ok()?,
        u8::try_from(local.wSecond).ok()?,
    )?
    .to_unix_seconds_with_fallback(UtcOffset::UTC)?;
    let offset_seconds = local_as_utc.checked_sub(utc_seconds)?;
    i16::try_from(offset_seconds / 60).ok()
}

#[cfg(not(windows))]
fn pc_utc_offset_minutes_at(_: i64) -> Option<i16> {
    None
}

#[cfg(test)]
mod tests {
    use super::{phone_time_seconds, should_copy};
    use mtp_rs::mtp::{DateTime, UtcOffset};

    #[cfg(windows)]
    use super::pc_utc_offset_minutes_at;

    #[test]
    fn same_size_older_phone_time_is_skipped() {
        assert!(!should_copy(10, 10, Some(100), Some(101)));
    }

    #[test]
    fn same_size_equal_phone_time_is_skipped() {
        assert!(!should_copy(10, 10, Some(100), Some(100)));
    }

    #[test]
    fn same_size_newer_phone_time_is_copied() {
        assert!(should_copy(10, 10, Some(101), Some(100)));
    }

    #[test]
    fn different_sizes_are_copied_with_or_without_times() {
        assert!(should_copy(11, 10, Some(100), Some(200)));
        assert!(should_copy(11, 10, None, None));
    }

    #[test]
    fn missing_phone_time_uses_size_only() {
        assert!(!should_copy(10, 10, None, Some(100)));
        assert!(should_copy(11, 10, None, Some(100)));
    }

    #[test]
    fn missing_backup_time_uses_size_only() {
        assert!(!should_copy(10, 10, Some(200), None));
        assert!(should_copy(11, 10, Some(100), None));
    }

    #[test]
    fn zoneless_phone_time_uses_the_supplied_offset() {
        let phone_time = DateTime::new(2026, 10, 7, 14, 30, 0).unwrap();
        assert_eq!(
            phone_time_seconds(Some(&phone_time), UtcOffset::from_minutes(120).unwrap()),
            Some(1_791_376_200)
        );
    }

    #[cfg(windows)]
    #[test]
    fn pc_offset_for_fixed_date_is_within_fourteen_hours() {
        let minutes = pc_utc_offset_minutes_at(1_791_376_200).unwrap();
        assert!((-14 * 60..=14 * 60).contains(&minutes));
    }
}
