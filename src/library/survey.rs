//! Looking over a zip archive's entries before anything is unpacked: their names as places
//! in a backup, whether they have a password, and how big they are once unpacked.

use crate::disk::{self, BackupRel};
use crate::library::archive::secs_of;
use std::collections::HashMap;
use std::io::{self, Read};

/// What the archive's entries say before anything is unpacked.
pub(super) struct Survey {
    /// Each entry's place in the backup, in the archive's order.
    pub(super) names: Vec<BackupRel>,
    /// Some entry has a password.
    pub(super) encrypted: bool,
    /// Bytes once unpacked.
    pub(super) unpacked: u64,
}

/// The most entries an archive may hold: far more than any phone's files, yet a list of
/// names that fits in memory.
const MAX_ENTRIES: usize = 2_000_000;

/// `name` (a path inside the archive, `/` or `\\` between its parts, a folder's ending in one)
/// as a place in the backup; None when a backup cannot hold it.
pub(super) fn entry_rel(name: &str) -> Option<BackupRel> {
    BackupRel::new(name.replace('\\', "/").trim_end_matches('/'))
}

/// Looks over every entry first: an archive mixing files with and without a password, or
/// holding two entries whose names differ only in case (one would overwrite the other on
/// Windows), or a name that would land outside the folder or that Windows cannot keep, or
/// far too many entries, is refused.
pub(super) fn survey<R: Read + io::Seek>(a: &mut zip::ZipArchive<R>) -> Result<Survey, String> {
    if a.len() > MAX_ENTRIES {
        return Err(
            "This archive holds far more files than a phone backup, so it was not opened.".into(),
        );
    }
    // Each name in lower case, and whether it is a folder: two folders may share a name, but
    // a file may share it with nothing.
    let (mut names, mut seen) = (Vec::new(), HashMap::<String, bool>::new());
    let (mut with, mut without, mut unpacked) = (0, 0, 0u64);
    let mut twice = |key: String, folder: bool| match seen.insert(key, folder) {
        Some(before) => !(before && folder),
        None => false,
    };
    for i in 0..a.len() {
        let damaged = || "This file is not a zip archive, or it is damaged.".to_string();
        let f = a.by_index_raw(i).map_err(|_| damaged())?;
        let name = f.name().map_err(|_| damaged())?.into_owned();
        // Phone Backup never writes such a name, so the archive was made or changed elsewhere:
        // leaving the file out without a word would lose it quietly. On Windows the zip
        // library also turns down names Windows cannot keep, so those are told apart first.
        let climbs = name.split(['/', '\\']).any(|part| part == "..");
        let outside = f.enclosed_name().is_none();
        let Some(rel) = entry_rel(&name) else {
            // On Windows the zip library also turns down names Windows cannot keep.
            let fit = name
                .split(['/', '\\'])
                .filter(|part| !part.is_empty())
                .all(disk::fit_part);
            let why = if climbs || (outside && fit) {
                "would land outside its folder"
            } else {
                "Windows cannot keep"
            };
            return Err(format!(
                "This archive holds a file named {name} that {why}, so it was not opened."
            ));
        };
        names.push(rel);
        let key = disk::fold_case(&name.replace('\\', "/"));
        let parts: Vec<&str> = key.split('/').filter(|p| !p.is_empty()).collect();
        for n in 1..parts.len() {
            if twice(parts[..n].join("/"), true) {
                return Err(format!(
                    "This archive holds {name} twice, so it was not opened."
                ));
            }
        }
        if f.is_dir() {
            if twice(parts.join("/"), true) {
                return Err(format!(
                    "This archive holds {name} twice, so it was not opened."
                ));
            }
            continue;
        }
        if f.encrypted() {
            with += 1;
        } else {
            without += 1;
        }
        unpacked = unpacked.saturating_add(f.size());
        if twice(parts.join("/"), false) {
            return Err(format!(
                "This archive holds {name} twice, so it was not opened."
            ));
        }
    }
    if with > 0 && without > 0 {
        return Err(
            "Some files in this archive have a password and some do not, so it was not opened."
                .into(),
        );
    }
    Ok(Survey {
        names,
        encrypted: with > 0,
        unpacked,
    })
}

/// The file time an entry carries: to the second when the archive has it, else the basic zip
/// time (2-second steps, read as UTC).
pub(super) fn entry_time<R: Read>(f: &zip::read::ZipFile<'_, R>) -> Option<u64> {
    let exact = f.extra_data_fields().find_map(|e| match e {
        zip::extra_fields::ExtraField::ExtendedTimestamp(t) => t.mod_time(),
        _ => None,
    });
    // Signed: a time before 1970 is not one this app can set, so the basic time is used.
    if let Some(t) = exact.and_then(|t| u64::try_from(t as i32).ok()) {
        return Some(t);
    }
    let t = f.last_modified()?;
    secs_of(&format!(
        "{:04}-{:02}-{:02}_{:02}{:02}{:02}",
        t.year(),
        t.month(),
        t.day(),
        t.hour(),
        t.minute(),
        t.second()
    ))
}
