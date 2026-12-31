//! Looking over a zip archive's entries before anything is unpacked: their names as places
//! in a backup, whether they have a password, and how big they are once unpacked.

use crate::disk::{self, BackupRel};
use crate::library::archive::secs_of;
use std::collections::HashMap;
use std::io::{self, Read, Seek, SeekFrom};

/// What the archive's entries say before anything is unpacked.
pub(super) struct Survey {
    /// Each entry's place in the backup, in the archive's order.
    pub(super) names: Vec<BackupRel>,
    /// Some entry has a password.
    pub(super) encrypted: bool,
    /// Bytes once unpacked.
    pub(super) unpacked: u64,
    /// Bytes of the biggest file once unpacked.
    pub(super) largest: u64,
}

/// How much an archive's list of entries may hold before it is read in full.
pub(super) struct Limits {
    /// The most entries: far more than any phone's files, yet a list that fits in memory.
    pub(super) entries: usize,
    /// The most bytes of all names together.
    pub(super) name_bytes: usize,
    /// The most bytes of one name: longer than any path a phone or Windows keeps.
    pub(super) name_len: usize,
}

pub(super) const LIMITS: Limits = Limits {
    entries: 2_000_000,
    name_bytes: 128 << 20,
    name_len: 4096,
};

/// The most bytes the list of entries may take in the file: room for every name and a few
/// hundred bytes beside each.
fn directory_limit(limits: &Limits) -> u64 {
    (limits.entries as u64)
        .saturating_mul(256)
        .saturating_add(limits.name_bytes as u64)
}

const FAR_MORE: &str =
    "This archive holds far more files than a phone backup, so it was not opened.";

/// Reads only the end of the zip file, where it says how many entries it holds and how big
/// their list is, so a list far too big is refused before the zip library reads all of it.
/// Every place in the end that could be read as that record is checked, since which one the
/// zip library takes is its own choice. What cannot be read is left for the zip library to
/// turn down.
pub(super) fn directory_fits(f: &mut (impl Read + Seek)) -> io::Result<Result<(), String>> {
    directory_fits_within(f, &LIMITS)
}

fn directory_fits_within(
    f: &mut (impl Read + Seek),
    limits: &Limits,
) -> io::Result<Result<(), String>> {
    const END: [u8; 4] = [0x50, 0x4b, 0x05, 0x06];
    const END64: [u8; 4] = [0x50, 0x4b, 0x06, 0x06];
    const FINDER64: [u8; 4] = [0x50, 0x4b, 0x06, 0x07];
    let len = f.seek(SeekFrom::End(0))?;
    // The record (22 bytes), a comment of up to 65,535 bytes after it, and the 20 bytes before
    // it that point at the larger record of a zip64 archive.
    let back = len.min(20 + 22 + 65_535);
    let start = len.saturating_sub(back);
    f.seek(SeekFrom::Start(start))?;
    let mut tail = Vec::new();
    f.take(back).read_to_end(&mut tail)?;
    // The little-endian number of `n` bytes at `at`, or 0 past the end.
    let num = |b: &[u8], at: usize, n: usize| {
        b.get(at..at.saturating_add(n)).map_or(0, |s| {
            s.iter().rev().fold(0u64, |v, &x| v << 8 | u64::from(x))
        })
    };
    for at in (0..tail.len().saturating_sub(21)).rev() {
        if tail[at..at + 4] != END {
            continue;
        }
        // All ones means the number is kept in the zip64 record instead.
        let (mut count, mut size) = (num(&tail, at + 10, 2), num(&tail, at + 12, 4));
        count = if count == 0xffff { 0 } else { count };
        size = if size == 0xffff_ffff { 0 } else { size };
        let finder = at.checked_sub(20).filter(|&l| tail[l..l + 4] == FINDER64);
        if let Some(l) = finder {
            let mut big = [0u8; 56];
            f.seek(SeekFrom::Start(num(&tail, l + 8, 8)))?;
            if f.read_exact(&mut big).is_ok() && big[..4] == END64 {
                count = count.max(num(&big, 32, 8));
                size = size.max(num(&big, 40, 8));
            }
        }
        if count > limits.entries as u64 || size > directory_limit(limits) {
            return Ok(Err(FAR_MORE.into()));
        }
    }
    Ok(Ok(()))
}

/// `name` (a path inside the archive, `/` or `\\` between its parts, a folder's ending in one)
/// as a place in the backup; None when a backup cannot hold it.
pub(super) fn entry_rel(name: &str) -> Option<BackupRel> {
    BackupRel::new(name.replace('\\', "/").trim_end_matches('/'))
}

/// Why an archive's file name is refused: one that Windows cannot keep, which on Linux too a
/// backup never holds, so it can be opened on Windows.
pub(super) const CANNOT_KEEP: &str =
    crate::by_system!("Windows cannot keep", "a backup cannot keep");

/// Looks over every entry first: an archive mixing files with and without a password, or
/// holding two entries whose names differ only in case (one would overwrite the other on
/// Windows), or a name that would land outside the folder or that Windows cannot keep, or
/// far too many entries, is refused. Only the archive's list is read, which is in memory by
/// now; unpacking checks each file's own header as it opens the file.
pub(super) fn survey<R: Read + io::Seek>(a: &mut zip::ZipArchive<R>) -> Result<Survey, String> {
    survey_within(a, &LIMITS)
}

fn survey_within<R: Read + io::Seek>(
    a: &mut zip::ZipArchive<R>,
    limits: &Limits,
) -> Result<Survey, String> {
    if a.len() > limits.entries {
        return Err(FAR_MORE.into());
    }
    let mut name_bytes = 0usize;
    // Each name in lower case, and whether it is a folder: two folders may share a name, but
    // a file may share it with nothing.
    let (mut names, mut seen) = (Vec::new(), HashMap::<String, bool>::new());
    let (mut with, mut without, mut unpacked, mut largest) = (0, 0, 0u64, 0u64);
    let mut twice = |key: String, folder: bool| match seen.insert(key, folder) {
        Some(before) => !(before && folder),
        None => false,
    };
    for i in 0..a.len() {
        let damaged = || "This file is not a zip archive, or it is damaged.".to_string();
        let f = a.by_index_data(i).map_err(|_| damaged())?;
        let name = f.name().map_err(|_| damaged())?.into_owned();
        // Every name is kept, with a copy in lower case and each folder above it, so their
        // total is what the list costs in memory.
        if name.len() > limits.name_len {
            return Err(
                "This archive holds a file whose name is far too long, so it was not opened."
                    .into(),
            );
        }
        name_bytes = name_bytes.saturating_add(name.len());
        if name_bytes > limits.name_bytes {
            return Err(FAR_MORE.into());
        }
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
                CANNOT_KEEP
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
        largest = largest.max(f.size());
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
        largest,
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A zip in memory with an empty file at each of `count` names `files/<n>/<long>`.
    fn zip_of(count: usize, long: &str) -> zip::ZipArchive<io::Cursor<Vec<u8>>> {
        let mut zip = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
        let plain = zip::write::SimpleFileOptions::default();
        for n in 0..count {
            zip.start_file(format!("files/{n}/{long}"), plain).unwrap();
        }
        zip.finish_into_readable().unwrap()
    }

    const SMALL: Limits = Limits {
        entries: 10_000,
        name_bytes: 64 << 10,
        name_len: 200,
    };

    #[test]
    fn an_archive_whose_names_add_up_to_too_much_is_not_opened() {
        let mut zip = zip_of(3_000, &"a".repeat(30));
        let Err(why) = survey_within(&mut zip, &SMALL) else {
            panic!("opened");
        };
        assert!(why.contains("far more files"), "{why}");
    }

    #[test]
    fn an_archive_with_one_name_far_too_long_is_not_opened() {
        let mut zip = zip_of(1, &"a".repeat(300));
        let Err(why) = survey_within(&mut zip, &SMALL) else {
            panic!("opened");
        };
        assert!(why.contains("far too long"), "{why}");
    }

    fn bytes_of(zip: zip::ZipArchive<io::Cursor<Vec<u8>>>) -> io::Cursor<Vec<u8>> {
        io::Cursor::new(zip.into_inner().into_inner())
    }

    #[test]
    fn an_archive_that_says_its_list_is_huge_is_refused_before_the_list_is_read() {
        let mut file = bytes_of(zip_of(3, "a")).into_inner();
        let end = file.len() - 22;
        assert_eq!(file[end..end + 4], [0x50, 0x4b, 0x05, 0x06]);
        file[end + 12..end + 16].copy_from_slice(&0x7fff_ffffu32.to_le_bytes());
        let why = directory_fits(&mut io::Cursor::new(file)).unwrap();
        assert!(why.unwrap_err().contains("far more files"));
    }

    #[test]
    fn a_zip64_archive_with_too_many_entries_is_refused_before_the_list_is_read() {
        let mut file = bytes_of(zip_of(70_000, "x"));
        let why = directory_fits_within(&mut file, &SMALL).unwrap();
        assert!(why.unwrap_err().contains("far more files"));
        assert!(directory_fits(&mut file).unwrap().is_ok());
    }

    #[test]
    fn an_archive_is_looked_over_in_its_list_alone() {
        let zip = zip_of(1_000, "a");
        let own: Vec<usize> = (0..zip.len())
            .map(|i| zip.by_index_data(i).unwrap().header_start() as usize)
            .collect();
        let mut file = bytes_of(zip).into_inner();
        for start in own {
            file[start..start + 30].fill(0);
        }
        let mut zip = zip::ZipArchive::new(io::Cursor::new(file)).unwrap();

        assert_eq!(survey_within(&mut zip, &SMALL).unwrap().names.len(), 1_000);
    }

    #[test]
    fn an_archive_within_the_limits_is_opened() {
        assert!(
            directory_fits_within(&mut bytes_of(zip_of(1_000, "a")), &SMALL)
                .unwrap()
                .is_ok()
        );
        let mut zip = zip_of(1_000, &"a".repeat(30));
        assert_eq!(survey_within(&mut zip, &SMALL).unwrap().names.len(), 1_000);
    }
}
