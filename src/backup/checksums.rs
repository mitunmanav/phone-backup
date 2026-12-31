//! The `checksums.sha256` file: hashing what a backup holds and checking it later.

use crate::backup::local::{Disk, HISTORY};
use crate::disk::{self, BackupRel, BackupRoot, walk, write_whole};
use crate::job::{Msg, par_map, par_map_on, stopped};
use crate::library::{HistoryCheck, verify_history};
use crate::password::{ListCheck, check_list, check_list_inside, crypt::Key, sign_missing};
use crate::store::{StoredFile, plain_path};
use crate::tools::MERGED;
use crate::words::{count, files, were};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Display;
use std::fs;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// Lists files whose name was changed to be legal on Windows: "files/Docs/_CON.txt<TAB>/sdcard/Docs/CON.txt".
pub const RENAMED: &str = "renamed.txt";

/// The same for files on an SD card or USB drive read over File transfer, whose path on the phone
/// is not known: "storage_SD/Docs/_CON.txt<TAB>storage_SD/Docs/CON.txt". It keeps their names
/// the same from run to run, and restore reads it to put them back under their real names.
pub const CARD_NAMES: &str = "card-names.txt";

/// The renamed files of a backup folder: path inside it (with `/`) to the phone path, or why
/// the list could not be read. A backup without one has none renamed.
pub fn load_renamed(root: &Path) -> io::Result<BTreeMap<BackupRel, String>> {
    load_renamed_counted(root).map(|(map, _)| map)
}

/// [`load_renamed`], with how many lines could not be read: blank lines aside, those that are
/// not a path inside the backup, a tab and a phone path.
pub(crate) fn load_renamed_counted(
    root: &Path,
) -> io::Result<(BTreeMap<BackupRel, String>, usize)> {
    load_names_counted(root, RENAMED)
}

/// A list of renamed files, [`RENAMED`] or [`CARD_NAMES`], with how many lines could not be read,
/// and the changes its journal holds applied.
pub(crate) fn load_names_counted(
    root: &Path,
    list: &str,
) -> io::Result<(BTreeMap<BackupRel, String>, usize)> {
    let (mut map, mut bad) = names_in(&read_or_empty(&list_at(root, list)?)?);
    for line in journal_text(root, journal_of(list))?.lines() {
        match name_change(line) {
            Some((local, Some(remote))) => {
                map.insert(local, remote.to_string());
            }
            Some((local, None)) => {
                map.remove(&local);
            }
            None => bad = usize::saturating_add(bad, 1),
        }
    }
    Ok((map, bad))
}

/// While a File transfer backup runs, the changes to a list of renamed files since it was last
/// written whole: one line each, on the drive before the change it records takes effect.
/// Whoever reads the list applies them. The list is written whole once, at the end of the run,
/// and its journal is then removed. "+" with a line of the list sets a path's entry, "-" with a
/// path removes it. The checksum file has none: `sha256sum -c` reads it alone, so it is written
/// before the copies it would call changed are replaced.
pub const RENAMED_JOURNAL: &str = "renamed.txt.journal";
/// [`RENAMED_JOURNAL`] for [`CARD_NAMES`].
pub const CARD_NAMES_JOURNAL: &str = "card-names.txt.journal";

/// The journal of the list `list`, [`RENAMED`] or [`CARD_NAMES`].
fn journal_of(list: &str) -> &'static str {
    match list {
        RENAMED => RENAMED_JOURNAL,
        _ => CARD_NAMES_JOURNAL,
    }
}

/// The lines of the journal `journal` that were written whole, or "" without one. A crash can cut
/// only the last line short, and that line has no line break yet; cut inside a letter, it is not
/// even text.
fn journal_text(root: &Path, journal: &str) -> io::Result<String> {
    let path = list_at(root, journal)?;
    let named = |e: io::Error| io::Error::new(e.kind(), format!("{}: {e}", path.display()));
    let mut bytes = match fs::read(&path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(String::new()),
        found => found.map_err(named)?,
    };
    bytes.truncate(whole_len(&bytes));
    String::from_utf8(bytes).map_err(|e| named(io::Error::new(io::ErrorKind::InvalidData, e)))
}

/// How many of a journal's `bytes` are lines written whole.
fn whole_len(bytes: &[u8]) -> usize {
    let last = bytes.iter().rposition(|&b| b == b'\n');
    last.map_or(0, |at| at.saturating_add(1))
}

/// A line of a list's journal: the path, and the phone path it now has, or None when it has
/// none any more. None for a line that is neither.
fn name_change(line: &str) -> Option<(BackupRel, Option<&str>)> {
    if let Some(set) = line.strip_prefix('+') {
        let (local, remote) = set.split_once('\t')?;
        Some((BackupRel::new(local)?, Some(remote)))
    } else {
        Some((BackupRel::new(line.strip_prefix('-')?)?, None))
    }
}

/// The journal line that sets `local`'s entry to `remote`, or removes it for None.
pub(crate) fn name_change_line(local: &str, remote: Option<&str>) -> String {
    match remote {
        Some(remote) => format!("+{local}\t{remote}\n"),
        None => format!("-{local}\n"),
    }
}

/// A list's journal being added to.
pub(crate) struct Journal {
    list: &'static str,
    /// It ends in a whole line: this run's last write to it went well.
    whole: bool,
}

impl Journal {
    /// The journal of `list` ([`RENAMED`] or [`CARD_NAMES`]) in the backup `root`, after what an
    /// earlier run that did not end left in it. Err when it is there and cannot be read.
    pub(crate) fn open(root: &Path, list: &str) -> io::Result<Journal> {
        let list = journal_of(list);
        journal_text(root, list)?;
        Ok(Journal { list, whole: false })
    }

    /// Adds `lines`, each ending in a line break, to the journal, synced to the drive before
    /// this returns. A line a crash or failed write left cut short is removed first: it is not
    /// a change, and a line break written after it must not turn it into one.
    pub(crate) fn add(&mut self, root: &Path, lines: &str) -> io::Result<()> {
        let path = list_at(root, self.list)?;
        disk::no_link_to_write(root, &path).map_err(io::Error::other)?;
        let mut file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)?;
        if !self.whole {
            let mut old = Vec::new();
            file.read_to_end(&mut old)?;
            let keep = whole_len(&old);
            if keep < old.len() {
                file.set_len(keep as u64)?;
            }
        }
        file.seek(SeekFrom::End(0))?;
        self.whole = false;
        disk::append_synced(&mut file, lines)?;
        self.whole = true;
        Ok(())
    }
}

/// Removes the journal of `list`, once `list` is written whole: what it held is in the list.
/// One that cannot be removed only says again what the list says.
fn clear_journal(root: &Path, list: &str) {
    if let Ok(path) = list_at(root, journal_of(list)) {
        let _ = disk::delete(&path);
    }
}

/// Reads the text of a list of renamed files, with how many lines could not be read.
pub(super) fn names_in(text: &str) -> (BTreeMap<BackupRel, String>, usize) {
    let mut map = BTreeMap::new();
    let mut bad = 0;
    for l in text.lines().map(|l| l.trim_end_matches('\r')) {
        // safe_name turns tabs into `_`, so the first tab always ends the local path.
        match l.split_once('\t') {
            Some((local, remote)) if let Some(local) = BackupRel::new(local) => {
                map.insert(local, remote.to_string());
            }
            _ if l.is_empty() => {}
            _ => bad = usize::saturating_add(bad, 1),
        }
    }
    (map, bad)
}

/// A list of renamed files as it is saved; [`names_in`] reads it back.
pub(super) fn names_text(map: &BTreeMap<impl Display + Ord, String>) -> String {
    map.iter()
        .map(|(local, remote)| format!("{local}\t{remote}\n"))
        .collect()
}

/// The problem note for `bad` lines of the list of renamed files that could not be read, or
/// None.
pub(crate) fn renamed_damage_note(bad: usize) -> Option<String> {
    (bad > 0).then(|| match bad {
        1 => crate::by_system!(
            "1 line of the list of renamed files could not be read and was left out, so a restore may put the file it named back under its Windows name.",
            "1 line of the list of renamed files could not be read and was left out, so a restore may put the file it named back under the name the backup gave it."
        )
        .to_string(),
        n => format!(
            concat!(
                "{} lines of the list of renamed files could not be read and were left out, so a restore may put the files they named back under ",
                crate::changed_names!(),
                "."
            ),
            count(n)
        ),
    })
}

/// The problem note for `bad` lines of the list of SD card names that could not be read, or None.
pub(crate) fn card_names_damage_note(bad: usize) -> Option<String> {
    (bad > 0).then(|| match bad {
        1 => "1 line of the list of SD card names could not be read and was left out, so a restore may put the file it named back under the name the backup gave it, and the next backup may copy it again under a new name.".to_string(),
        n => format!(
            "{} lines of the list of SD card names could not be read and were left out, so a restore may put the files they named back under the names the backup gave them, and the next backup may copy them again under new names.",
            count(n)
        ),
    })
}

/// Where the list named `list` ([`RENAMED`] or [`CARD_NAMES`]) is in the backup `root`.
fn list_at(root: &Path, list: &str) -> io::Result<PathBuf> {
    let name = BackupRel::new(list).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{list} is not a name a backup can hold"),
        )
    })?;
    Ok(root.at(&name))
}

/// The text of `path`, or "" when there is no such file. Any other error is passed on, so a
/// list that is there but cannot be read is never taken for an empty one and written over.
fn read_or_empty(path: &Path) -> io::Result<String> {
    read_or_empty_with(path, &|p| fs::read_to_string(p))
}

fn read_or_empty_with(
    path: &Path,
    read: &dyn Fn(&Path) -> io::Result<String>,
) -> io::Result<String> {
    match read(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        other => other.map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", path.display()))),
    }
}

/// Saves the backup's list of renamed files whole, when it changed. Restore reads this list to
/// put the real names back.
pub(crate) fn save_renamed(
    root: &Path,
    map: &BTreeMap<impl Display + Ord, String>,
) -> io::Result<()> {
    save_names(root, RENAMED, map)
}

/// Saves a list of renamed files, [`RENAMED`] or [`CARD_NAMES`], whole when it changed. An empty
/// list that was never written is not written either.
pub(crate) fn save_names(
    root: &Path,
    list: &str,
    map: &BTreeMap<impl Display + Ord, String>,
) -> io::Result<()> {
    let text = names_text(map);
    let path = list_at(root, list)?;
    if !read_or_empty(&path).is_ok_and(|old| old == text) {
        fs::create_dir_all(root)?;
        write_whole(&path, text.as_bytes())?;
    }
    clear_journal(root, list);
    Ok(())
}

/// SHA-256 of every file in a backup, in `sha256sum` format so `sha256sum -c` can check it too.
pub const CHECKSUMS: &str = "checksums.sha256";

/// The sums of a backup folder: path inside it (with `/`) to the hex SHA-256. A file that cannot
/// be read counts as empty, so this is only for what is shown or noted, never for a list that
/// is written back or a check: those read them with [`load_sums`].
pub fn read_sums(root: &Path) -> BTreeMap<BackupRel, String> {
    load_sums(root).unwrap_or_default()
}

/// The sums a run just saved, or when they were not saved, for its record only, the best effort
/// read of `root`. A run's own sums are borrowed, never copied: a big backup's are tens of MB.
pub(crate) fn saved_or_read<'a>(
    saved: &'a Option<BTreeMap<BackupRel, String>>,
    root: &Path,
) -> std::borrow::Cow<'a, BTreeMap<BackupRel, String>> {
    match saved {
        Some(sums) => std::borrow::Cow::Borrowed(sums),
        None => std::borrow::Cow::Owned(read_sums(root)),
    }
}

/// [`read_sums`], or why the file could not be read. A backup without one has no sums yet.
pub fn load_sums(root: &Path) -> io::Result<BTreeMap<BackupRel, String>> {
    Ok(load_sum_file(root)?.sums)
}

/// Where a checksum file with lines that could not be read is kept before it is saved over.
pub const DAMAGED_SUMS: &str = "checksums.sha256.damaged";

/// A backup's checksum file as read: the sums, and what in it could not be used.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct SumFile {
    pub(crate) sums: BTreeMap<BackupRel, String>,
    /// Lines that are not a sum and a path inside the backup.
    pub(crate) bad_lines: usize,
    /// Paths listed twice with different sums. They get no sum: neither can be trusted.
    pub(crate) twice: usize,
    /// What the file's signature says of it, in a backup with a password.
    pub(crate) signed: ListCheck,
}

impl SumFile {
    /// The problem note for a checksum file with lines that could not be used, or None.
    pub(crate) fn damage_note(&self) -> Option<String> {
        let n = self.bad_lines.saturating_add(self.twice);
        (n > 0).then(|| {
            format!(
                "{} of the checksum file could not be used, so the files {} named have new checksums from their copies in the backup. The old file is kept as {DAMAGED_SUMS}.",
                match n {
                    1 => "1 line".to_string(),
                    n => format!("{} lines", count(n)),
                },
                if n == 1 { "it" } else { "they" }
            )
        })
    }

    /// The problem note for a checksum file changed since it was signed, or None. A backup
    /// says it before it saves and signs the file again, so the change is not passed over.
    pub(crate) fn changed_note(&self) -> Option<String> {
        (self.signed == ListCheck::Changed).then(|| {
            format!("{SUMS_CHANGED} This backup saved it again with checksums of the files as they are now: verify the backup and check the files you care about.")
        })
    }
}

/// For the fuzz targets in fuzz/: reads any text as a checksum file, and checks the answer:
/// each sum is 64 lower-case hex digits beside a path inside the backup that the text holds, and
/// every line it has is counted once, as a sum, a bad line or a path listed twice.
#[cfg(feature = "fuzzing")]
pub fn fuzz_sums(text: &str) {
    let read = parse_sums(text);
    for (path, sum) in &read.sums {
        assert!(
            sum.len() == 64 && sum.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
            "{sum:?}"
        );
        assert!(
            BackupRel::new(path.as_str()).is_some(),
            "{:?}",
            path.as_str()
        );
        assert!(text.contains(path.as_str()), "{:?}", path.as_str());
    }
    let lines = text
        .lines()
        .filter(|l| !l.trim_end_matches('\r').is_empty())
        .count();
    assert!(read.sums.len() + read.bad_lines + read.twice <= lines);
}

/// For the fuzz targets in fuzz/: reads any text as a list of renamed files.
#[cfg(feature = "fuzzing")]
pub fn fuzz_renamed(text: &str) {
    let _ = names_in(text);
}

/// The backup's checksum file, or why it could not be read.
pub(crate) fn load_sum_file(root: &Path) -> io::Result<SumFile> {
    let text = read_or_empty(&root.at(&BackupRel::fixed(CHECKSUMS)))?;
    Ok(SumFile {
        signed: check_list(root, CHECKSUMS, text.as_bytes()),
        ..parse_sums(&text)
    })
}

/// [`load_sum_file`], opening the checksum file and its signatures through `inside`: never
/// through a link or junction.
pub(crate) fn load_sum_file_inside(inside: &disk::Inside<'_>) -> io::Result<SumFile> {
    let path = inside.root().at(&BackupRel::fixed(CHECKSUMS));
    let text = read_or_empty_with(&path, &|p| {
        let mut text = String::new();
        inside.open(p)?.read_to_string(&mut text)?;
        Ok(text)
    })?;
    Ok(SumFile {
        signed: check_list_inside(inside, CHECKSUMS, text.as_bytes()),
        ..parse_sums(&text)
    })
}

/// The problem line for a checksum file changed since it was signed: by someone without the
/// password, or by an older version of this app, which signs nothing.
pub const SUMS_CHANGED: &str = "The checksum file was changed since Phone Backup last saved it, so its checksums cannot be trusted: someone without the password may have changed files and their checksums. An older version of Phone Backup used on this backup changes it like this too.";

/// Reads `sha256sum` lines, `<hex>  <path>` or `<hex> *<path>`, with LF or CRLF endings. A line
/// whose path would lead outside the backup is left out, so Verify never reads such a file,
/// and counted with the other lines that are not a sum. A path listed twice with different
/// sums gets none, rather than whichever came last.
fn parse_sums(text: &str) -> SumFile {
    let mut out = SumFile::default();
    let mut conflicting = std::collections::BTreeSet::new();
    for line in text.lines().map(|l| l.trim_end_matches('\r')) {
        if line.is_empty() {
            continue;
        }
        let read = line.split_at_checked(64).and_then(|(sum, path)| {
            let path = path
                .strip_prefix("  ")
                .or_else(|| path.strip_prefix(" *"))?;
            let path = BackupRel::new(path)?;
            sum.bytes()
                .all(|b| b.is_ascii_hexdigit())
                .then(|| (path, sum.to_ascii_lowercase()))
        });
        let Some((path, sum)) = read else {
            out.bad_lines = out.bad_lines.saturating_add(1);
            continue;
        };
        match out.sums.get(&path) {
            Some(had) if *had != sum => {
                conflicting.insert(path);
            }
            _ => {
                out.sums.insert(path, sum);
            }
        }
    }
    for path in &conflicting {
        out.sums.remove(path);
    }
    out.twice = conflicting.len();
    out
}

/// True when `text` has any line [`parse_sums`] cannot use or any path listed twice with
/// different sums. Borrows slices directly from `text` and stops on the first defect so
/// [`write_sums`] checks a huge checksum file without building a second `BTreeMap`.
fn has_damaged_lines(text: &str) -> bool {
    let mut seen: HashMap<&str, &str> = HashMap::new();
    for line in text.lines().map(|l| l.trim_end_matches('\r')) {
        if line.is_empty() {
            continue;
        }
        let Some((sum, rest)) = line.split_at_checked(64) else {
            return true;
        };
        let Some(path) = rest.strip_prefix("  ").or_else(|| rest.strip_prefix(" *")) else {
            return true;
        };
        if !sum.bytes().all(|b| b.is_ascii_hexdigit()) || !BackupRel::checks(path) {
            return true;
        }
        if let Some(had) = seen.insert(path, sum)
            && !had.eq_ignore_ascii_case(sum)
        {
            return true;
        }
    }
    false
}

/// `path` inside `root`, with `/` as `sha256sum` writes it.
/// [`rel`] as a place inside the backup; None for a name that cannot be one.
pub fn backup_rel(root: &Path, path: &Path) -> Option<BackupRel> {
    BackupRel::new(&rel(root, path))
}

pub fn rel(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

pub fn sha256(path: &Path) -> io::Result<String> {
    to_hex(sha256_bytes(path)?)
}

fn to_hex(sum: [u8; 32]) -> io::Result<String> {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut hex = String::with_capacity(64);
    for b in sum {
        for half in [b >> 4, b & 15] {
            hex.extend(HEX.get(usize::from(half)).map(|&h| char::from(h)));
        }
    }
    Ok(hex)
}

/// SHA-256 of a file, read in chunks so large videos never sit in memory.
pub fn sha256_bytes(path: &Path) -> io::Result<[u8; 32]> {
    sha256_of(fs::File::open(path)?)
}

thread_local! {
    /// The buffer each thread hashes through, made once for the thread instead of for every
    /// file: most files in a backup are small, and making and zeroing it cost more than them.
    /// 256 KB reads: fewer system calls than small ones, and still small enough to stay in cache.
    static HASH_BUF: std::cell::RefCell<Vec<u8>> = std::cell::RefCell::new(vec![0; 1 << 18]);
}

/// SHA-256 of what is left to read in `file`.
fn sha256_of(mut file: fs::File) -> io::Result<[u8; 32]> {
    use sha2::Digest;
    let mut hasher = sha2::Sha256::new();
    HASH_BUF.with_borrow_mut(|buf| {
        loop {
            match file.read(buf)? {
                0 => return Ok(hasher.finalize().into()),
                n => hasher.update(
                    buf.get(..n)
                        .ok_or_else(|| io::Error::other("read past the buffer"))?,
                ),
            }
        }
    })
}

/// Drops the sums of `fresh` files (just rewritten) and of files gone from the folder, then
/// hashes each `known` file that has no sum. Old sums of untouched files are kept, so a later
/// backup hashes only what it copied. Returns how many files could not be read to hash, Stop
/// aside: they have no sum until a later backup reads them. A checksum file that cannot be
/// read is an error and is left as it is; a failed write leaves the old file whole.
pub fn update_sums(
    root: &Path,
    fresh: &[PathBuf],
    known: &[PathBuf],
    report: &dyn Fn(Msg),
) -> io::Result<usize> {
    update_sums_with(root, fresh, known, HashMap::new(), report)
}

/// `update_sums`, with sums already made for some of the `known` files, such as by a `Hasher`
/// while they were copied. Those files are not read again.
pub(crate) fn update_sums_with(
    root: &Path,
    fresh: &[PathBuf],
    known: &[PathBuf],
    ready: HashMap<PathBuf, String>,
    report: &dyn Fn(Msg),
) -> io::Result<usize> {
    update_sums_by(root, fresh, known, ready, None, &sha256, &stopped, report).map(|(n, _)| n)
}

/// What a backup run already knows of its backup folder, so saving its checksums reads neither
/// the checksum file nor the whole folder again.
pub(crate) struct Before<'a> {
    /// The sums the checksum file holds now.
    pub(crate) sums: BTreeMap<BackupRel, String>,
    /// The checksum file has lines that could not be used, so it is written again.
    pub(crate) damaged: bool,
    /// The sums were changed in memory since the file was read, such as keys whose letter case
    /// was normalized, so the file is written even when nothing else changed.
    pub(crate) dirty: bool,
    /// The folder as it was at the start of the run.
    pub(crate) disk: &'a Disk,
    /// Files the run has moved out of the latest folder since (see `Recorder::removed`).
    pub(crate) removed: HashSet<BackupRel>,
}

/// `update_sums_with`, from what the run knows already (`before`), and with the sums as saved,
/// so the run reads them neither.
pub(crate) fn update_sums_before(
    root: &Path,
    fresh: &[PathBuf],
    known: &[PathBuf],
    ready: HashMap<PathBuf, String>,
    before: Before,
    report: &dyn Fn(Msg),
) -> io::Result<(usize, BTreeMap<BackupRel, String>)> {
    update_sums_by(
        root,
        fresh,
        known,
        ready,
        Some(before),
        &sha256,
        &stopped,
        report,
    )
}

/// Maps each folded path in `there` to its one real path, or to None when two paths fold alike.
fn build_folded_there(there: &HashSet<String>) -> HashMap<String, Option<BackupRel>> {
    let mut map: HashMap<String, Option<BackupRel>> = HashMap::new();
    for name in there {
        let Some(key) = BackupRel::new(name) else {
            continue;
        };
        match map.get_mut(&disk::fold_case(name)) {
            Some(slot) => *slot = None,
            None => {
                map.insert(disk::fold_case(name), Some(key));
            }
        }
    }
    map
}

/// Rewrites the sums whose path differs only in letter case from the one file on disk with that
/// folded name, when the disk itself confirms it is that file. A stale sum under another
/// spelling is dropped when the real spelling already has a sum. When two keys in the sums fold
/// to the same name, neither is trusted as the unique source: both stay as they are so Verify and
/// Restore flag the ambiguity instead of silently picking one. True when any key changed.
fn normalize_sums_with(
    root: &Path,
    disk: &Disk,
    sums: &mut BTreeMap<BackupRel, String>,
    there: &HashSet<String>,
    folded_there: &HashMap<String, Option<BackupRel>>,
) -> bool {
    let folded_sources = folded_sum_keys(sums);
    let stale: Vec<BackupRel> = sums
        .keys()
        .filter(|key| disk.covers(key.as_str()) && !there.contains(key.as_str()))
        .cloned()
        .collect();
    let mut changed = false;
    for key in stale {
        let folded = disk::fold_case(key.as_str());
        let Some(Some(real)) = folded_there.get(&folded) else {
            continue;
        };
        if !same_file(root, &key, real) {
            continue;
        }
        if sums.contains_key(real) {
            sums.remove(&key);
            changed = true;
            continue;
        }
        if !matches!(folded_sources.get(&folded), Some(Some(only)) if *only == key) {
            continue;
        }
        if let Some(sum) = sums.remove(&key) {
            changed = true;
            sums.insert(real.clone(), sum);
        }
    }
    changed
}

/// [`normalize_sums_with`] on a walk of the backup, for the loaded checksum file before a run
/// uses its keys. True when any key changed.
pub(crate) fn normalize_sums(
    root: &Path,
    disk: &Disk,
    sums: &mut BTreeMap<BackupRel, String>,
) -> bool {
    if !disk::ignores_case(root) {
        return false;
    }
    let there: HashSet<String> = disk.files.keys().map(|p| rel(root, p)).collect();
    let folded_there = build_folded_there(&there);
    normalize_sums_with(root, disk, sums, &there, &folded_there)
}

/// True when `a` and `b` name the same file on disk under `root`: neither is reached through a
/// link, both are plain files, and on Unix they have the same device and inode while on Windows
/// they have the same real path. A path that only differs in letter case matches on a drive
/// that ignores case; two distinct files on a case-sensitive drive do not.
pub(crate) fn same_file(root: &Path, a: &BackupRel, b: &BackupRel) -> bool {
    if a == b {
        return true;
    }
    let (pa, pb) = (root.at(a), root.at(b));
    if !disk::no_link_below(root, &pa) || !disk::no_link_below(root, &pb) {
        return false;
    }
    let (ma, mb) = match (fs::symlink_metadata(&pa), fs::symlink_metadata(&pb)) {
        (Ok(a), Ok(b)) => (a, b),
        _ => return false,
    };
    if !ma.is_file() || !mb.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ma.dev() == mb.dev() && ma.ino() == mb.ino()
    }
    #[cfg(windows)]
    {
        matches!(
            (fs::canonicalize(&pa), fs::canonicalize(&pb)),
            (Ok(a), Ok(b)) if a == b
        )
    }
    #[cfg(not(any(unix, windows)))]
    {
        false
    }
}

/// True when `a` and `b` are the same file on disk (plain or sealed), or when neither plain
/// nor sealed copy exists on disk at all (`NotFound`, such as a history-only path or a file
/// since removed). A path present on disk without its folded twin is not matched, nor is a
/// non-`NotFound` metadata error treated as absent.
pub(crate) fn same_file_or_gone(root: &Path, a: &BackupRel, b: &BackupRel) -> bool {
    let locate = |key: &BackupRel| -> Option<Option<BackupRel>> {
        let plain = root.at(key);
        match fs::symlink_metadata(&plain) {
            Ok(_) => return Some(Some(key.clone())),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(_) => return None,
        }
        let sealed = crate::password::crypt::sealed_path(&plain);
        match fs::symlink_metadata(&sealed) {
            Ok(_) => Some(backup_rel(root, &sealed)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Some(None),
            Err(_) => None,
        }
    };
    match (locate(a), locate(b)) {
        (Some(Some(sa)), Some(Some(sb))) => same_file(root, &sa, &sb),
        (Some(None), Some(None)) => true,
        _ => false,
    }
}

/// `update_sums_with`, with `hash` making each new sum, from `before` when the run knows it.
/// Once `stop` is true, only `fresh` files are still hashed: they are on this computer already
/// and would have no sum otherwise. Returns, with the files left unread, the sums as saved.
#[allow(clippy::too_many_arguments)]
fn update_sums_by(
    root: &Path,
    fresh: &[PathBuf],
    known: &[PathBuf],
    mut ready: HashMap<PathBuf, String>,
    before: Option<Before>,
    hash: &(dyn Fn(&Path) -> io::Result<String> + Sync),
    stop: &(dyn Fn() -> bool + Sync),
    report: &dyn Fn(Msg),
) -> io::Result<(usize, BTreeMap<BackupRel, String>)> {
    let (mut sums, damaged, dirty, start, removed) = match before {
        Some(b) => (b.sums, b.damaged, b.dirty, Some(b.disk), b.removed),
        None => {
            let file = load_sum_file(root)?;
            // A file with lines that could not be used is written again, its old self kept aside.
            let damaged = file.bad_lines.saturating_add(file.twice) > 0;
            (file.sums, damaged, false, None, HashSet::new())
        }
    };
    // Whether the table differs from what was read, or holds damaged lines a write clears.
    let mut changed = damaged || dirty;
    // One walk of the folder says which files are there, by their exact name, so a file renamed
    // in letter case only loses its old line. A name is asked about alone only when a folder
    // could not be read. A run that walked the folder at its start asks only about the files it
    // moved away since and those that were not there then, unless a file it copied took the
    // place of one whose name differs in letter case: then the folder is walked again.
    let names =
        |disk: &Disk| -> HashSet<String> { disk.files.keys().map(|p| rel(root, p)).collect() };
    let fresh_names: Vec<String> = fresh.iter().map(|p| rel(root, p)).collect();
    let at_start = start
        .map(|disk| (disk, names(disk)))
        .filter(|(disk, there)| {
            let folded: HashSet<String> = there.iter().map(|n| disk::fold_case(n)).collect();
            if fresh_names
                .iter()
                .any(|n| !there.contains(n) && folded.contains(&disk::fold_case(n)))
            {
                return false;
            }
            if !disk::ignores_case(root) {
                return true;
            }
            // Every folder that was there at the start, empty ones and parents of files included.
            // A fresh file in a brand-new folder needs no re-walk; one whose parent folder already
            // exists under other capitals does, so its spelling and the folder listing are rebuilt.
            let mut dirs: Vec<String> = disk.dir_rels(root);
            for n in there {
                let mut at = n.as_str();
                while let Some((dir, _)) = at.rsplit_once('/') {
                    dirs.push(dir.to_string());
                    at = dir;
                }
            }
            let exact_dirs: HashSet<&str> = dirs.iter().map(String::as_str).collect();
            let folded_dirs: HashSet<String> = dirs.iter().map(|d| disk::fold_case(d)).collect();
            !fresh_names.iter().any(|n| {
                n.rsplit_once('/').is_some_and(|(dir, _)| {
                    !exact_dirs.contains(dir) && folded_dirs.contains(&disk::fold_case(dir))
                })
            })
        });
    // A run that walked its data alone walks it again alone.
    let data_only = start.is_some_and(|disk| disk.data_only);
    let walked;
    let (disk, there, asked) = match at_start {
        Some((disk, there)) => (disk, there, true),
        None => {
            walked = if data_only {
                Disk::read_data(root)
            } else {
                Disk::read(root)
            };
            let there = names(&walked);
            (&walked, there, false)
        }
    };
    let folded_there: HashMap<String, Option<BackupRel>> = if disk::ignores_case(root) {
        build_folded_there(&there)
    } else {
        HashMap::new()
    };
    if normalize_sums_with(root, disk, &mut sums, &there, &folded_there) {
        changed = true;
    }
    let present = |key: &BackupRel| {
        // A file outside the folder walked was not looked at: its line stays as it was.
        if !disk.covers(key.as_str()) {
            return true;
        }
        let listed = there.contains(key.as_str());
        let ask = if asked {
            !listed || removed.contains(key)
        } else {
            !listed && !disk.complete
        };
        // Only a file the walk would have found: never one reached through a link or junction,
        // which could lead out of the backup.
        let found = || {
            let path = root.at(key);
            disk::no_link_below(root, &path) && path.is_file()
        };
        if ask { found() } else { listed }
    };
    let before = sums.len();
    sums.retain(|path, _| present(path));
    if sums.len() != before {
        changed = true;
    }
    // Remember sums removed only because their files are in `fresh_names`: if hashing yields
    // the exact same sum again, the table did not actually change.
    let mut replaced_fresh: HashMap<BackupRel, String> = HashMap::new();
    for name in &fresh_names {
        if let Some((key, sum)) = sums.remove_entry(name.as_str()) {
            replaced_fresh.insert(key, sum);
        }
    }
    if disk::ignores_case(root) {
        let fresh_keys: Vec<BackupRel> = fresh_names
            .iter()
            .filter_map(|n| BackupRel::new(n))
            .collect();
        let fresh_folded: HashSet<String> = fresh_keys
            .iter()
            .map(|n| disk::fold_case(n.as_str()))
            .collect();
        let drop_case: Vec<BackupRel> = sums
            .keys()
            .filter(|path| {
                let folded = disk::fold_case(path.as_str());
                fresh_folded.contains(&folded)
                    && fresh_keys
                        .iter()
                        .any(|f| disk::fold_case(f.as_str()) == folded && same_file(root, path, f))
            })
            .cloned()
            .collect();
        for path in drop_case {
            if let Some((key, sum)) = sums.remove_entry(&path) {
                replaced_fresh.insert(key, sum);
            }
        }
    }
    let mut todo: Vec<(&PathBuf, BackupRel)> = Vec::new();
    // A file can be known twice, such as a list both copied and kept; it is read once.
    let mut queued = std::collections::HashSet::new();
    for p in known {
        // A name that is not a backup path never gets a sum: nothing could read it back.
        let Some(mut key) = backup_rel(root, p) else {
            continue;
        };
        if !there.contains(key.as_str())
            && let Some(Some(real)) = folded_there.get(&disk::fold_case(key.as_str()))
            && same_file(root, &key, real)
        {
            key = real.clone();
        }
        // A file that failed to copy may be gone; it gets its sum when it is there again.
        if sums.contains_key(&key) || !present(&key) || queued.contains(&key) {
            continue;
        }
        match ready.remove(p) {
            Some(sum) => {
                if replaced_fresh.remove(&key).as_deref() != Some(sum.as_str()) {
                    changed = true;
                }
                sums.insert(key, sum);
            }
            None => {
                queued.insert(key.clone());
                todo.push((p, key));
            }
        }
    }
    let mut said = usize::MAX;
    let arrived: std::collections::HashSet<&PathBuf> = fresh.iter().collect();
    // None when Stop left the file unread, Err when it could not be read.
    let hashed = par_map(
        &todo,
        |(p, _)| (arrived.contains(p) || !stop()).then(|| hash(p)),
        &mut |n| {
            // Many files: say how far it got, a few times a second at most.
            if todo.len() > 100 && n / 100 != said / 100 {
                said = n;
                report(Msg::Status(format!(
                    "Saving checksums: {} of {}…",
                    count(n),
                    files(todo.len())
                )));
            }
        },
    );
    let mut unread = 0;
    for ((_, key), sum) in todo.iter().zip(hashed) {
        match sum {
            Some(Ok(sum)) => {
                if replaced_fresh.remove(key).as_deref() != Some(sum.as_str()) {
                    changed = true;
                }
                sums.insert(key.clone(), sum);
            }
            Some(Err(_)) => unread = usize::saturating_add(unread, 1),
            None => {}
        }
    }
    if !replaced_fresh.is_empty() {
        changed = true;
    }
    if changed {
        write_sums(root, &sums)?;
    }
    Ok((unread, sums))
}

/// The problem note for `n` files that got no checksum because they could not be read.
pub fn unhashed(n: usize) -> String {
    let (them, their) = if n == 1 {
        ("it", "its")
    } else {
        ("them", "their")
    };
    format!(
        "{} could not be read to save {their} checksum, so a restore leaves {them} out until the next backup. Close any program using {them}, then back up again.",
        files(n)
    )
}

/// Saves the backup's checksums whole: a failed write leaves the old file as it was. An old
/// file with lines that could not be used is first kept as [`DAMAGED_SUMS`], so what it held
/// is not lost; when that fails, nothing is written. In a backup with a password that is
/// unlocked, the file is signed (see `password::save_signed`).
pub fn write_sums(root: &Path, sums: &BTreeMap<BackupRel, String>) -> io::Result<()> {
    let path = root.at(&BackupRel::fixed(CHECKSUMS));
    match fs::read(&path) {
        Ok(old) => {
            if has_damaged_lines(&String::from_utf8_lossy(&old)) {
                write_whole(&root.at(&BackupRel::fixed(DAMAGED_SUMS)), &old)?;
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let text = sums_text(sums);
    // `sha256sum -c` refuses a file with no line, so with no sum left there is no file: a
    // backup with no checksums yet, as before its first backup ended.
    crate::password::save_signed(root, CHECKSUMS, text.as_bytes(), || match text.is_empty() {
        true => match disk::delete(&path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            done => done,
        },
        false => write_whole(&path, text.as_bytes()),
    })
}

/// Sums a backup run has taken out of the checksum file while their files may be replaced, by
/// file. See [`drop_sums`] and [`give_back_sums`].
pub(crate) type Held = HashMap<PathBuf, String>;

/// Takes the sums of the `replacing` files, and of the plain copy beside each sealed one, out
/// of `sums`, and saves the rest in one write, so a run cut off after a replace never leaves an
/// old sum beside a new copy and `sha256sum -c` still passes. What it takes goes in `held`,
/// for [`give_back_sums`]. True when it wrote; a failed write leaves `sums` and `held` as they
/// were. The USB-debugging and File transfer backups both use it, so they cannot drift apart.
pub(crate) fn drop_sums(
    root: &Path,
    sums: &mut BTreeMap<BackupRel, String>,
    replacing: &[&Path],
    held: &mut Held,
) -> io::Result<bool> {
    if replacing.is_empty() {
        return Ok(false);
    }
    // Built lazily only when a file present on disk may have a folded alias in `sums`.
    let mut folded: Option<HashMap<String, Vec<BackupRel>>> = None;
    let mut taken = Vec::new();
    let mut held_now = Vec::new();
    for path in replacing {
        let plain = crate::store::plain_path(path);
        let olds = std::iter::once(path.to_path_buf()).chain((plain != *path).then_some(plain));
        for p in olds {
            let removed = take_sums(root, sums, &mut folded, &p);
            if let Some((_, sum)) = removed.first() {
                held_now.push((p, sum.clone()));
            }
            taken.extend(removed);
        }
    }
    if taken.is_empty() {
        return Ok(false);
    }
    if let Err(e) = write_sums(root, sums) {
        sums.extend(taken);
        return Err(e);
    }
    held.extend(held_now);
    Ok(true)
}

fn folded_sum_keys(sums: &BTreeMap<BackupRel, String>) -> HashMap<String, Option<BackupRel>> {
    let mut map = HashMap::new();
    for key in sums.keys() {
        match map.get_mut(&disk::fold_case(key.as_str())) {
            Some(slot) => *slot = None,
            None => {
                map.insert(disk::fold_case(key.as_str()), Some(key.clone()));
            }
        }
    }
    map
}

fn folded_sum_groups(sums: &BTreeMap<BackupRel, String>) -> HashMap<String, Vec<BackupRel>> {
    let mut map: HashMap<String, Vec<BackupRel>> = HashMap::new();
    for key in sums.keys() {
        map.entry(disk::fold_case(key.as_str()))
            .or_default()
            .push(key.clone());
    }
    map
}

/// Takes every sum of `p` out of `sums`: its exact key first, plus on a drive that ignores
/// case any other key folding alike that the disk confirms is `p`. Skips building the folded
/// index when `p` is not on disk (a brand-new file has no confirmed alias).
fn take_sums(
    root: &Path,
    sums: &mut BTreeMap<BackupRel, String>,
    folded: &mut Option<HashMap<String, Vec<BackupRel>>>,
    p: &Path,
) -> Vec<(BackupRel, String)> {
    let Some(key) = backup_rel(root, p) else {
        return Vec::new();
    };
    let mut removed = Vec::new();
    if let Some(found) = sums.remove_entry(&key) {
        removed.push(found);
    }
    if !disk::ignores_case(root) || fs::symlink_metadata(p).is_err() {
        return removed;
    }
    let index = folded.get_or_insert_with(|| folded_sum_groups(sums));
    let folded_key = disk::fold_case(key.as_str());
    let Some(group) = index.get_mut(&folded_key) else {
        return removed;
    };
    let mut keep = Vec::new();
    for other in group.drain(..) {
        if other == key {
            continue;
        }
        if same_file(root, &key, &other) {
            if let Some(found) = sums.remove_entry(&other) {
                removed.push(found);
            }
        } else {
            keep.push(other);
        }
    }
    if keep.is_empty() {
        index.remove(&folded_key);
    } else {
        *group = keep;
    }
    removed
}

/// Gives back the sums [`drop_sums`] held for files the run did not replace, however the run
/// ended: each goes in `ready`, unless that has a newer one, and its file in `known`, so saving
/// the sums puts it back for each file still there. Without this, a file the run never reached
/// would have no sum, and a restore would leave it out as possibly cut off.
pub(crate) fn give_back_sums(
    held: Held,
    replaced: impl Fn(&Path) -> bool,
    ready: &mut HashMap<PathBuf, String>,
    known: &mut Vec<PathBuf>,
) {
    for (p, sum) in held {
        if replaced(&p) {
            continue;
        }
        known.push(p.clone());
        ready.entry(p).or_insert(sum);
    }
}

/// Signs the checksum file as it is now, when it has no signature yet: for a password just set,
/// or a password file from before 2.1.1 signed for the first time. With no file, the empty list
/// it stands for is signed, as [`write_sums`] signs it, so a backup with no checksums yet does
/// not count as changed.
pub(crate) fn sign_sums(root: &Path, key: &Key) -> io::Result<()> {
    let text = read_or_empty(&root.at(&BackupRel::fixed(CHECKSUMS)))?;
    sign_missing(root, key, CHECKSUMS, text.as_bytes())
}

/// The checksum file as it is saved; [`parse_sums`] reads it back.
fn sums_text(sums: &BTreeMap<BackupRel, String>) -> String {
    // Each line is "<sum>  <path>\n": its length is known, so the text is made in one string.
    let size = sums.iter().fold(0usize, |n, (path, sum)| {
        n.saturating_add(sum.len())
            .saturating_add(path.as_str().len())
            .saturating_add(3)
    });
    let mut text = String::with_capacity(size);
    for (path, sum) in sums {
        text.push_str(sum);
        text.push_str("  ");
        text.push_str(path.as_str());
        text.push('\n');
    }
    text
}

#[cfg(test)]
thread_local! {
    /// Files queued on this thread to be read again and hashed, for tests that count them.
    static HASHER_ADDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Files queued on this thread to be read again and hashed so far. Tests only.
#[cfg(test)]
pub(crate) fn hasher_adds() -> usize {
    HASHER_ADDS.get()
}

/// Hashes files on a few threads while the backup goes on copying, so each file is read while
/// it is still in memory and the copy does not wait for it. Stop does not end it: every file
/// queued has arrived on this computer and needs its sum.
pub(crate) struct Hasher {
    tx: std::sync::mpsc::Sender<PathBuf>,
    workers: Vec<std::thread::JoinHandle<Vec<(PathBuf, String)>>>,
}

impl Hasher {
    pub(crate) fn new() -> Self {
        let (tx, rx) = std::sync::mpsc::channel::<PathBuf>();
        let rx = std::sync::Arc::new(std::sync::Mutex::new(rx));
        let workers = (0..2)
            .map(|_| {
                let rx = rx.clone();
                std::thread::spawn(move || {
                    let mut done = Vec::new();
                    loop {
                        let next = rx.lock().unwrap_or_else(|e| e.into_inner()).recv();
                        let Ok(path) = next else { break };
                        if let Ok(sum) = sha256(&path) {
                            done.push((path, sum));
                        }
                    }
                    done
                })
            })
            .collect();
        Hasher { tx, workers }
    }

    /// Queues a file that has arrived whole.
    pub(crate) fn add(&self, path: PathBuf) {
        #[cfg(test)]
        HASHER_ADDS.set(HASHER_ADDS.get() + 1);
        let _ = self.tx.send(path);
    }

    /// Waits for the queued files and returns their sums.
    pub(crate) fn finish(self) -> HashMap<PathBuf, String> {
        let Hasher { tx, workers } = self;
        drop(tx);
        workers
            .into_iter()
            .flat_map(|w| w.join().unwrap_or_default())
            .collect()
    }
}

/// The folders of a backup that hold what came from the phone, which every file must have a
/// sum for: files, SD cards (`sdcard_*`, `storage_*` from MTP), apps and personal data.
pub(crate) fn holds_phone_files(rel: &str) -> bool {
    let top = rel.split('/').next().unwrap_or_default();
    rel.contains('/')
        && (["files", "apps", "data"].contains(&top)
            || top.starts_with("sdcard_")
            || top.starts_with("storage_"))
}

/// What Verify cannot check outside the checksum file's list.
struct Unlisted {
    /// Files of the backup's phone folders that have no sum.
    unsummed: Vec<String>,
    /// Folders and files of the backup that could not be read: what they hold is unknown.
    unreadable: usize,
    /// Links and junctions in the phone folders, never followed.
    links: usize,
}

/// What a [`FoldedMap`] found for a path.
pub(crate) enum Folded<'a, V> {
    Found(&'a V),
    Missing,
    Ambiguous,
}

/// A map of backup paths looked up by exact name first, then by a folded name unique on a drive
/// that ignores letter case. Built once so each lookup is O(1).
pub(crate) struct FoldedMap<'a, V> {
    map: &'a BTreeMap<BackupRel, V>,
    folded: HashMap<String, Option<(&'a BackupRel, &'a V)>>,
    folders_only: bool,
}

impl<'a, V> FoldedMap<'a, V> {
    pub(crate) fn new(root: &Path, map: &'a BTreeMap<BackupRel, V>) -> Self {
        let mut folded = HashMap::new();
        if disk::ignores_case(root) {
            for (key, value) in map {
                insert_folded(&mut folded, disk::fold_case(key.as_str()), key, value);
            }
        }
        Self {
            map,
            folded,
            folders_only: false,
        }
    }

    /// Folds only the folder part, as a file name in another letter case is another file.
    pub(crate) fn folders_only(root: &Path, map: &'a BTreeMap<BackupRel, V>) -> Self {
        let mut folded = HashMap::new();
        if disk::ignores_case(root) {
            for (key, value) in map {
                if let Some((folder, name)) = key.as_str().rsplit_once('/') {
                    insert_folded(
                        &mut folded,
                        format!("{}/{}", disk::fold_case(folder), name),
                        key,
                        value,
                    );
                }
            }
        }
        Self {
            map,
            folded,
            folders_only: true,
        }
    }

    /// The value for `key`: its exact entry first with no disk access, else a unique folded
    /// entry when the disk confirms it is the same file (or when neither is on disk).
    pub(crate) fn get_file(&self, root: &Path, key: &BackupRel) -> Folded<'a, V> {
        if let Some(value) = self.map.get(key.as_str()) {
            return Folded::Found(value);
        }
        if self.folded.is_empty() {
            return Folded::Missing;
        }
        let lookup = if self.folders_only {
            let Some((folder, name)) = key.as_str().rsplit_once('/') else {
                return Folded::Missing;
            };
            format!("{}/{}", disk::fold_case(folder), name)
        } else {
            disk::fold_case(key.as_str())
        };
        match self.folded.get(&lookup) {
            Some(Some((matched_key, value))) => {
                if same_file_or_gone(root, key, matched_key) {
                    Folded::Found(*value)
                } else {
                    Folded::Missing
                }
            }
            Some(None) => Folded::Ambiguous,
            None => Folded::Missing,
        }
    }

    pub(crate) fn get_unique_file(&self, root: &Path, key: &BackupRel) -> Option<&'a V> {
        match self.get_file(root, key) {
            Folded::Found(value) => Some(value),
            Folded::Missing | Folded::Ambiguous => None,
        }
    }
}

fn insert_folded<'a, V>(
    folded: &mut HashMap<String, Option<(&'a BackupRel, &'a V)>>,
    key: String,
    entry: &'a BackupRel,
    value: &'a V,
) {
    match folded.get_mut(&key) {
        Some(slot) => *slot = None,
        None => {
            folded.insert(key, Some((entry, value)));
        }
    }
}

/// Looks through the backup, history aside, for what Verify cannot check by the sums.
fn without_sums(root: &Path, sums: &BTreeMap<BackupRel, String>) -> Unlisted {
    let found = walk(root, |rel| rel == HISTORY);
    // A phone folder that is itself a link counts too: "files" holds phone files.
    let in_phone_folder = |p: &PathBuf| holds_phone_files(&format!("{}/", rel(root, p)));
    let merged = format!("data/{MERGED}");
    let listed = FoldedMap::new(root, sums);
    Unlisted {
        unreadable: found.errors.len(),
        links: found.links.iter().filter(|p| in_phone_folder(p)).count(),
        unsummed: found
            .files
            .into_iter()
            .filter(|f| {
                holds_phone_files(&f.rel)
                    && BackupRel::new(&f.rel)
                        .is_none_or(|key| listed.get_unique_file(root, &key).is_none())
            })
            // Fix contacts made it from contacts.vcf, and can make it again.
            .filter(|f| plain_path(Path::new(&f.rel)) != Path::new(&merged))
            .map(|f| f.rel)
            .collect(),
    }
}

/// Re-hashes every file listed in a backup's checksums and says which changed or went missing,
/// and which files of the backup have no sum to check them by.
pub fn verify(root: &Path, report: &dyn Fn(Msg)) -> Result<String, String> {
    let SumFile {
        sums,
        bad_lines,
        twice,
        signed,
    } = load_sum_file(root).map_err(|e| {
        format!("The checksum file could not be read ({e}). Close any program using it, then verify again.")
    })?;
    let list: Vec<(&BackupRel, &String)> = sums.iter().collect();
    let mut shown = usize::MAX;
    // Unlocked, a sealed file is also opened, which shows one sealed for another place.
    let unlocked = crate::password::key(root).is_some();
    // Each folder is looked at for links once, not for every file in it.
    let inside = disk::Inside::new(root);
    // What is wrong with each file: (changed, missing, unreadable), or None when it matches.
    // Stop leaves the rest unread.
    let found = par_map_on(
        disk::read_threads(root),
        &list,
        |(path, sum)| match (!stopped()).then(|| read_inside(&inside, &root.at(path))) {
            None => None,
            Some(Ok(s)) if s == **sum && !unlocked => None,
            Some(Ok(s)) if s == **sum => match StoredFile::at(&root.at(path)).opens() {
                Ok(()) => None,
                Err(e) if e.kind() == io::ErrorKind::InvalidData => Some(0),
                Err(_) => Some(2),
            },
            Some(Ok(_)) => Some(0),
            Some(Err(e)) if e.kind() == io::ErrorKind::NotFound => Some(1),
            // Open in another program, or a failing drive: there, but not checked.
            Some(Err(_)) => Some(2),
        },
        &mut |n| {
            if n != shown {
                shown = n;
                report(Msg::Progress {
                    done: n,
                    total: list.len(),
                    now: list.get(n).map(|(p, _)| p.to_string()).unwrap_or_default(),
                });
            }
        },
    );
    if stopped() {
        return Err("You stopped the check. The backup was not changed.".into());
    }
    let mut bad: [Vec<&str>; 3] = Default::default();
    for ((path, _), what) in list.iter().zip(found) {
        if let Some(list) = what.and_then(|what| bad.get_mut(what)) {
            list.push(path.as_str());
        }
    }
    let Unlisted {
        unsummed,
        unreadable,
        links,
    } = without_sums(root, &sums);
    let HistoryCheck {
        checked: older,
        no_sum,
        lines: history,
    } = verify_history(root, report);
    if stopped() {
        return Err("You stopped the check. The backup was not changed.".into());
    }
    let whole_history = history.is_empty() && no_sum == 0;
    let none = sums.is_empty() && bad_lines == 0 && twice == 0;
    if none && older == 0 && whole_history {
        return Err("This backup has no checksums yet. Back it up again to add them.".into());
    }
    let unlisted = unsummed.is_empty() && unreadable == 0 && links == 0;
    let whole_list = bad_lines == 0 && twice == 0 && signed != ListCheck::Changed;
    if bad.iter().all(Vec::is_empty) && unlisted && whole_list && whole_history {
        if none {
            let verb = if older == 1 { "matches" } else { "match" };
            return Ok(format!(
                "The {} kept from older versions {verb}.",
                files(older)
            ));
        }
        let mut said = format!(
            "All {} match. Nothing has changed since they were backed up.",
            files(sums.len())
        );
        if older > 0 {
            said += &format!(" The {} kept from older versions match too.", files(older));
        }
        return Ok(said);
    }
    let mut msg = String::new();
    for (list, what) in bad.iter().zip(["changed", "missing", "could not be read"]) {
        if !list.is_empty() {
            let verb = match list.len() {
                _ if what == "could not be read" => "",
                1 => "is ",
                _ => "are ",
            };
            msg += &format!(
                "{} {verb}{what}, {}.\n",
                files(list.len()),
                for_example(list)
            );
        }
    }
    if !bad[2].is_empty() {
        msg += "Close any program using them, or check the drive, then verify again.\n";
    }
    if !(bad[0].is_empty() && bad[1].is_empty()) {
        msg += "Back up again to copy them from the phone, if it still has them.\n";
    }
    if !unsummed.is_empty() {
        let names: Vec<&str> = unsummed.iter().map(String::as_str).collect();
        msg += &format!(
            "{} could not be checked because {} no checksum, {}. A backup adds checksums for the files the phone still has.\n",
            files(names.len()),
            if names.len() == 1 {
                "it has"
            } else {
                "they have"
            },
            for_example(&names)
        );
    }
    if bad_lines > 0 {
        msg += &format!(
            "{} of the checksum file could not be read. A backup keeps that file as {DAMAGED_SUMS} and makes new checksums.\n",
            match bad_lines {
                1 => "1 line".to_string(),
                n => format!("{} lines", count(n)),
            }
        );
    }
    if signed == ListCheck::Changed {
        msg += &format!("{SUMS_CHANGED}\n");
    }
    if twice > 0 {
        msg += &format!(
            "{} listed twice in the checksum file with different checksums, so {} not checked.\n",
            match twice {
                1 => "1 file is".to_string(),
                n => format!("{} files are", count(n)),
            },
            if twice == 1 { "it was" } else { "they were" }
        );
    }
    if unreadable > 0 {
        msg += &match unreadable {
            1 => "1 folder in the backup could not be read, so the files in it were not checked.\n"
                .to_string(),
            n => format!(
                "{} folders in the backup could not be read, so the files in them were not checked.\n",
                count(n)
            ),
        };
    }
    if links > 0 {
        msg += &format!(
            "{} in the backup {} not checked: a link can lead anywhere on this computer.\n",
            match links {
                1 => "1 link or shortcut folder".to_string(),
                n => format!("{} links or shortcut folders", count(n)),
            },
            were(links)
        );
    }
    for line in &history {
        msg += &format!("{line}\n");
    }
    if !history.is_empty() {
        msg += "Older versions cannot be copied again: the phone no longer has them.\n";
    }
    if no_sum > 0 {
        msg += &match no_sum {
            1 => "1 copy kept from an older version could not be checked because it has no checksum.\n".to_string(),
            n => format!(
                "{} copies kept from older versions could not be checked because they have no checksum.\n",
                count(n)
            ),
        };
    }
    Err(msg.trim_end().to_string())
}

/// The SHA-256 of `path`, a file inside the backup that `inside` opens. A link or junction on
/// its way is not followed: it could lead anywhere on this computer, so the file counts as one
/// that could not be read. The file read is the one checked: it is hashed as it was opened.
pub(crate) fn read_inside(inside: &disk::Inside<'_>, path: &Path) -> io::Result<String> {
    to_hex(sha256_of(inside.open(path)?)?)
}

/// "for example a, b, c": the first three paths.
fn for_example(paths: &[&str]) -> String {
    format!(
        "for example {}",
        paths.iter().take(3).copied().collect::<Vec<_>>().join(", ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backup::report::REPORT;
    use crate::disk::odd;
    use proptest::prelude::*;

    /// A line that may be in a checksum file: a sum and a path, right or wrong in any part.
    fn any_line() -> impl Strategy<Value = String> {
        let sum = prop_oneof![8 => "[0-9a-fA-F]{64}", 1 => "[0-9a-g]{60,66}"];
        let gap = proptest::sample::select(["  ", " *", " ", "\t"].as_slice());
        prop_oneof![
            8 => (sum, gap, odd::any_path()).prop_map(|(sum, gap, path)| format!("{sum}{gap}{path}")),
            1 => any::<String>(),
        ]
    }

    /// The sums `listed` are read back as they were saved, with or without Windows line ends,
    /// and whatever `lines` stand around them never add a path outside the backup.
    fn sums_read_back(
        listed: &BTreeMap<String, String>,
        lines: &[String],
        crlf: bool,
    ) -> Result<(), TestCaseError> {
        let sums: BTreeMap<BackupRel, String> = listed
            .iter()
            .filter_map(|(path, sum)| Some((BackupRel::new(path)?, sum.clone())))
            .collect();
        let mut saved = sums_text(&sums);
        if crlf {
            saved = saved.replace('\n', "\r\n");
        }
        let read = parse_sums(&saved);
        prop_assert_eq!(&read.sums, &sums);
        prop_assert_eq!((read.bad_lines, read.twice), (0, 0));

        let read = parse_sums(&format!("{saved}{}", lines.join("\n")));
        let root = Path::new(if cfg!(windows) { r"C:\b" } else { "/b" });
        for (path, sum) in &read.sums {
            let at = std::path::absolute(root.join(path.as_str())).unwrap();
            prop_assert!(at.starts_with(root) && at != root, "{path:?}");
            prop_assert!(sum.len() == 64 && sum.bytes().all(|b| b.is_ascii_hexdigit()));
        }
        // A saved sum is there still, unless another line gives the same path another one.
        for (path, sum) in &sums {
            match read.sums.get(path) {
                Some(got) => prop_assert_eq!(got, sum),
                None => prop_assert!(read.twice > 0, "{path:?} was lost"),
            }
        }
        Ok(())
    }

    type Sums = (BTreeMap<String, String>, Vec<String>, bool);

    fn any_sums() -> impl Strategy<Value = Sums> {
        (
            proptest::collection::btree_map(odd::path(), "[0-9a-f]{64}", 0..6),
            proptest::collection::vec(any_line(), 0..6),
            any::<bool>(),
        )
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1_000))]
        #[test]
        fn saved_sums_read_back_and_no_line_leads_outside((listed, lines, crlf) in any_sums()) {
            sums_read_back(&listed, &lines, crlf)?;
        }
    }

    mod many {
        use super::*;

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(100_000))]
            #[test]
            #[ignore = "100,000 cases: run with cargo full"]
            fn saved_sums_read_back_and_no_line_leads_outside((listed, lines, crlf) in any_sums()) {
                sums_read_back(&listed, &lines, crlf)?;
            }
        }
    }

    const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    /// A backup folder with `files` (path inside it, contents).
    fn backup(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (rel, body) in files {
            let path = dir.path().join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, body).unwrap();
        }
        dir
    }

    fn quiet(_: Msg) {}

    #[test]
    fn a_small_file_hashed_after_a_big_one_has_its_own_sum() {
        use sha2::Digest;
        let dir = tempfile::tempdir().unwrap();
        let (big, small) = (dir.path().join("big"), dir.path().join("small"));
        // Past the buffer, so the second read leaves the first's bytes behind in it.
        let bytes: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
        fs::write(&big, &bytes).unwrap();
        fs::write(&small, "abc").unwrap();

        let big_sum = sha256_bytes(&big).unwrap();
        let small_sum = sha256(&small).unwrap();

        assert_eq!(big_sum, <[u8; 32]>::from(sha2::Sha256::digest(&bytes)));
        assert_eq!(small_sum, ABC);
    }

    #[test]
    fn writes_sums_in_sha256sum_format_without_the_report() {
        let dir = backup(&[("files/DCIM/a.jpg", "abc"), (REPORT, "r")]);
        let a = dir.path().join("files/DCIM/a.jpg");
        update_sums(dir.path(), &[], &[a], &quiet).unwrap();
        let text = fs::read_to_string(dir.path().join(CHECKSUMS)).unwrap();
        assert_eq!(text, format!("{ABC}  files/DCIM/a.jpg\n"));
    }

    #[test]
    fn the_checksum_file_has_the_same_bytes_as_one_line_at_a_time_made() {
        let mut sums = BTreeMap::new();
        for path in [
            "files/DCIM/a.jpg",
            "files/Música/ü ñ.mp3",
            "files/写真/猫.png",
            "a",
        ] {
            sums.insert(BackupRel::new(path).unwrap(), ABC.to_string());
        }
        let one_at_a_time: String = sums
            .iter()
            .map(|(path, sum)| format!("{sum}  {path}\n"))
            .collect();

        assert_eq!(sums_text(&sums), one_at_a_time);
        assert_eq!(sums_text(&BTreeMap::new()), "");
    }

    #[test]
    fn with_no_sum_left_there_is_no_checksum_file_rather_than_an_empty_one() {
        let dir = backup(&[("files/a.jpg", "abc")]);
        let a = dir.path().join("files/a.jpg");
        update_sums(dir.path(), &[], &[a], &quiet).unwrap();

        write_sums(dir.path(), &BTreeMap::new()).unwrap();
        assert!(!dir.path().join(CHECKSUMS).exists());
        // Again, with no file to remove.
        write_sums(dir.path(), &BTreeMap::new()).unwrap();
        assert!(!dir.path().join(CHECKSUMS).exists());
        assert!(load_sums(dir.path()).unwrap().is_empty());
    }

    #[test]
    fn a_file_not_copied_again_keeps_its_old_sum() {
        let dir = backup(&[("files/a.jpg", "abc"), ("data/sms.txt", "one")]);
        let (a, b) = (
            dir.path().join("files/a.jpg"),
            dir.path().join("data/sms.txt"),
        );
        let known = [a.clone(), b.clone()];
        update_sums(dir.path(), &[], &known, &quiet).unwrap();
        fs::write(&a, "abd").unwrap();
        fs::write(&b, "two").unwrap();
        update_sums(dir.path(), std::slice::from_ref(&b), &known, &quiet).unwrap();
        let sums = read_sums(dir.path());
        assert_eq!(sums["files/a.jpg"], ABC);
        assert_eq!(sums["data/sms.txt"], sha256(&b).unwrap());
    }

    #[test]
    fn a_file_gone_from_the_folder_loses_its_sum() {
        let dir = backup(&[("files/a.jpg", "abc"), ("files/b.jpg", "b")]);
        let all = [
            dir.path().join("files/a.jpg"),
            dir.path().join("files/b.jpg"),
        ];
        update_sums(dir.path(), &[], &all, &quiet).unwrap();
        fs::remove_file(&all[1]).unwrap();
        update_sums(dir.path(), &[], &[], &quiet).unwrap();
        assert_eq!(
            read_sums(dir.path()).keys().collect::<Vec<_>>(),
            ["files/a.jpg"]
        );
    }

    #[test]
    fn an_old_fixed_staging_folder_is_left_alone() {
        let dir = backup(&[
            ("files/a.jpg", "abc"),
            ("checksums.sha256.part/keep", "mine"),
        ]);
        update_sums(dir.path(), &[], &[dir.path().join("files/a.jpg")], &quiet).unwrap();
        assert_eq!(read_sums(dir.path())["files/a.jpg"], ABC);
        let kept = dir.path().join("checksums.sha256.part/keep");
        assert_eq!(fs::read_to_string(kept).unwrap(), "mine");
    }

    #[test]
    fn an_unreadable_checksum_file_is_an_error_and_stays_as_it_was() {
        let dir = backup(&[("files/a.jpg", "abc")]);
        fs::write(dir.path().join(CHECKSUMS), [0xff, b'\n']).unwrap();
        let a = dir.path().join("files/a.jpg");
        assert!(update_sums(dir.path(), &[], &[a], &quiet).is_err());
        assert_eq!(fs::read(dir.path().join(CHECKSUMS)).unwrap(), [0xff, b'\n']);
        assert!(load_sums(dir.path()).is_err());
    }

    #[test]
    fn an_unreadable_rename_list_is_an_error_and_stays_as_it_was() {
        let dir = backup(&[]);
        fs::write(dir.path().join(RENAMED), [0xff]).unwrap();
        assert!(load_renamed(dir.path()).is_err());
    }

    #[test]
    fn reads_crlf_and_binary_mode_lines_but_never_paths_outside() {
        let text = format!(
            "{ABC}  files/a.jpg\r\n{ABC} *files/b.jpg\n{ABC}  ../secret\n{ABC}  /etc/x\n{ABC}  files/../../x\n{ABC}  C:/x\nnot a sum  files/c.jpg\n"
        );
        let read = parse_sums(&text);
        assert_eq!(
            read.sums.keys().collect::<Vec<_>>(),
            ["files/a.jpg", "files/b.jpg"]
        );
    }

    #[test]
    fn damaged_checksum_lines_are_counted() {
        let text = format!(
            "{ABC}  files/a.jpg\nnot a sum\n\n{ABC}  ../x\n{}",
            &ABC[..10]
        );

        let read = parse_sums(&text);

        assert_eq!(read.sums.len(), 1);
        assert_eq!(read.bad_lines, 3);
    }

    #[test]
    fn a_path_listed_twice_with_different_sums_has_no_sum() {
        let other = "0".repeat(64);
        let text = format!(
            "{ABC}  files/a.jpg\n{other}  files/a.jpg\n{ABC}  files/b.jpg\n{ABC}  files/b.jpg\n"
        );

        let read = parse_sums(&text);

        assert_eq!(read.sums.keys().collect::<Vec<_>>(), ["files/b.jpg"]);
        assert_eq!(read.twice, 1);
    }

    #[test]
    fn a_list_journal_sets_and_removes_entries_and_goes_with_the_next_whole_save() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let before = BTreeMap::from([
            (
                BackupRel::fixed("files/_A.txt"),
                "/sdcard/A:.txt".to_string(),
            ),
            (
                BackupRel::fixed("files/_B.txt"),
                "/sdcard/B:.txt".to_string(),
            ),
        ]);
        save_renamed(root, &before).unwrap();
        let mut journal = Journal::open(root, RENAMED).unwrap();
        let lines = [
            name_change_line("files/_C.txt", Some("/sdcard/C:.txt")),
            name_change_line("files/_A.txt", None),
            "not a change\n".to_string(),
            // Cut short by a crash: never read.
            "-files/_B".to_string(),
        ];
        journal.add(root, &lines.concat()).unwrap();

        let (read, bad) = load_renamed_counted(root).unwrap();

        assert_eq!(bad, 1);
        assert_eq!(
            read.keys().collect::<Vec<_>>(),
            ["files/_B.txt", "files/_C.txt"]
        );
        save_renamed(root, &read).unwrap();
        assert!(!root.join(RENAMED_JOURNAL).exists());
        assert_eq!(load_renamed_counted(root).unwrap(), (read, 0));
    }

    #[test]
    fn a_file_reached_through_a_link_in_the_backup_gets_no_sum() {
        let dir = backup(&[("files/a.jpg", "abc")]);
        let root = dir.path();
        let outside = backup(&[("b.jpg", "abc")]);
        crate::disk::link_folder(outside.path(), &root.join("files").join("Linked"));
        let start = crate::backup::local::Disk::read(root);
        let known = [root.join("files/a.jpg"), root.join("files/Linked/b.jpg")];
        let before = Before {
            sums: BTreeMap::new(),
            damaged: false,
            dirty: false,
            disk: &start,
            removed: HashSet::new(),
        };

        let (_, saved) =
            update_sums_before(root, &[], &known, HashMap::new(), before, &quiet).unwrap();

        assert_eq!(saved.keys().collect::<Vec<_>>(), ["files/a.jpg"]);
    }

    #[test]
    fn a_journal_cut_at_any_byte_of_a_line_is_dropped_before_the_next_line() {
        let line = name_change_line("files/_B.txt", None);
        for cut in 0..line.len() {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            save_renamed(
                root,
                &BTreeMap::from([(
                    BackupRel::fixed("files/_B.txt"),
                    "/sdcard/B:.txt".to_string(),
                )]),
            )
            .unwrap();
            fs::write(
                root.join(RENAMED_JOURNAL),
                format!(
                    "{}{}",
                    name_change_line("files/_A.txt", Some("/sdcard/A:.txt")),
                    &line[..cut]
                ),
            )
            .unwrap();
            let mut journal = Journal::open(root, RENAMED).unwrap();

            journal
                .add(
                    root,
                    &name_change_line("files/_C.txt", Some("/sdcard/C:.txt")),
                )
                .unwrap();

            let (read, bad) = load_renamed_counted(root).unwrap();
            assert_eq!(bad, 0, "cut {cut}");
            assert_eq!(
                read.keys().map(BackupRel::as_str).collect::<Vec<_>>(),
                ["files/_A.txt", "files/_B.txt", "files/_C.txt"],
                "cut {cut}"
            );
        }
    }

    /// A name of letters of several bytes, cut inside one: no text any more.
    #[test]
    fn a_journal_cut_inside_a_letter_is_read_without_its_last_line() {
        let whole = name_change_line("files/_A.txt", Some("/sdcard/A:.txt"));
        let line = name_change_line("files/_é.txt", Some("/sdcard/日:.txt"));
        for cut in 0..line.len() {
            let dir = tempfile::tempdir().unwrap();
            let bytes = [whole.as_bytes(), &line.as_bytes()[..cut]].concat();
            fs::write(dir.path().join(RENAMED_JOURNAL), bytes).unwrap();

            let (read, bad) = load_renamed_counted(dir.path()).unwrap();

            assert_eq!((read.len(), bad), (1, 0), "cut {cut}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_link_at_the_journals_place_is_not_written_through() {
        let dir = tempfile::tempdir().unwrap();
        let mine = tempfile::NamedTempFile::new().unwrap();
        fs::write(mine.path(), "no line end").unwrap();
        std::os::unix::fs::symlink(mine.path(), dir.path().join(RENAMED_JOURNAL)).unwrap();
        let mut journal = Journal::open(dir.path(), RENAMED).unwrap();

        assert!(journal.add(dir.path(), "-files/a.txt\n").is_err());

        assert_eq!(fs::read_to_string(mine.path()).unwrap(), "no line end");
    }

    #[test]
    fn a_journal_line_cut_off_by_a_failed_write_is_not_fused_with_the_next() {
        use crate::disk::{WriteStep, fail_writes_at};
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut journal = Journal::open(root, RENAMED).unwrap();
        let line = name_change_line("files/_A.txt", Some("/sdcard/A:.txt"));

        // Fails half way through: half the line is on the drive.
        fail_writes_at(Some(WriteStep::Write));
        assert!(journal.add(root, &line).is_err());
        fail_writes_at(None);
        journal.add(root, &line).unwrap();

        let (read, bad) = load_renamed_counted(root).unwrap();
        assert_eq!(bad, 0);
        assert_eq!(
            read,
            BTreeMap::from([(
                BackupRel::fixed("files/_A.txt"),
                "/sdcard/A:.txt".to_string()
            )])
        );
    }

    #[test]
    fn a_damaged_checksum_file_is_kept_aside_before_rewrite() {
        let dir = backup(&[("files/a.jpg", "abc")]);
        let damaged = format!("{ABC}  files/a.jpg\ngarbage\n");
        fs::write(dir.path().join(CHECKSUMS), &damaged).unwrap();
        let a = dir.path().join("files/a.jpg");

        update_sums(
            dir.path(),
            std::slice::from_ref(&a),
            std::slice::from_ref(&a),
            &quiet,
        )
        .unwrap();

        let kept = fs::read_to_string(dir.path().join(DAMAGED_SUMS)).unwrap();
        assert_eq!(kept, damaged);
        assert_eq!(load_sum_file(dir.path()).unwrap().bad_lines, 0);
    }

    #[test]
    fn has_damaged_lines_agrees_with_parse_sums_and_rehash_of_same_bytes_does_not_rewrite() {
        let cases = [
            format!("{ABC}  files/a.jpg\n"),
            format!(
                "{ABC}  files/a.jpg\r\n{}  files/a.jpg\r\n",
                ABC.to_ascii_uppercase()
            ),
            format!("{ABC}  files/a.jpg\ngarbage\n"),
            format!("{ABC}  files/a.jpg\n{}  files/a.jpg\n", "0".repeat(64)),
            format!("{ABC}  ../outside.jpg\n"),
            String::new(),
        ];
        for text in &cases {
            let parsed = parse_sums(text);
            assert_eq!(
                has_damaged_lines(text),
                parsed.bad_lines.saturating_add(parsed.twice) > 0,
                "{text:?}"
            );
        }

        // Re-hashing a fresh file whose bytes did not change must not rewrite checksums.sha256.
        let dir = backup(&[("files/a.jpg", "abc")]);
        let root = dir.path();
        let a = root.join("files/a.jpg");
        update_sums(root, &[], std::slice::from_ref(&a), &quiet).unwrap();
        let sums_path = root.join(CHECKSUMS);
        let old_time = std::time::SystemTime::now() - std::time::Duration::from_secs(60);
        fs::File::options()
            .write(true)
            .open(&sums_path)
            .unwrap()
            .set_modified(old_time)
            .unwrap();
        let before = fs::metadata(&sums_path).unwrap().modified().unwrap();

        update_sums(
            root,
            std::slice::from_ref(&a),
            std::slice::from_ref(&a),
            &quiet,
        )
        .unwrap();

        assert_eq!(
            fs::metadata(&sums_path).unwrap().modified().unwrap(),
            before
        );
    }

    #[test]
    fn verify_names_damaged_checksum_lines() {
        let dir = backup(&[("files/a.jpg", "abc")]);
        fs::write(
            dir.path().join(CHECKSUMS),
            format!("{ABC}  files/a.jpg\ngarbage\n"),
        )
        .unwrap();

        let err = verify(dir.path(), &quiet).unwrap_err();

        assert!(
            err.starts_with("1 line of the checksum file could not be read."),
            "{err}"
        );
    }

    #[test]
    fn verify_is_not_all_clear_with_unchecked_history() {
        let dir = backup(&[("files/a.jpg", "abc")]);
        fs::write(dir.path().join(CHECKSUMS), format!("{ABC}  files/a.jpg\n")).unwrap();
        fs::create_dir_all(dir.path().join("history/r1/files")).unwrap();
        fs::write(dir.path().join("history/r1/files/a.jpg"), "old").unwrap();

        let said = verify(dir.path(), &quiet);

        assert_eq!(
            said,
            Err("1 copy kept from an older version could not be checked because it has no checksum.".into())
        );
    }

    #[test]
    fn a_checksum_line_for_a_windows_device_name_is_not_used() {
        let read = parse_sums(&format!(
            "{ABC}  files/CON\n{ABC}  files/DCIM/nul.txt\n{ABC}  files/a.jpg\n"
        ));

        assert_eq!(read.sums.keys().collect::<Vec<_>>(), ["files/a.jpg"]);
        assert_eq!(read.bad_lines, 2);
    }

    #[test]
    fn bad_lines_of_the_rename_list_are_counted_and_named() {
        let dir = backup(&[]);
        let list = "files/_CON.txt\t/sdcard/CON.txt\nno tab here\n../x\t/sdcard/x\n\n";
        fs::write(dir.path().join(RENAMED), list).unwrap();

        let (map, bad) = load_renamed_counted(dir.path()).unwrap();

        assert_eq!(map.len(), 1);
        assert_eq!(bad, 2);
        assert_eq!(
            renamed_damage_note(bad).as_deref(),
            Some(concat!(
                "2 lines of the list of renamed files could not be read and were left out, so a restore may put the files they named back under ",
                crate::changed_names!(),
                "."
            ))
        );
        assert_eq!(renamed_damage_note(0), None);
    }

    #[test]
    fn a_rename_list_keeps_only_paths_inside_the_backup() {
        let dir = backup(&[]);
        let list = "files/_CON.txt\t/sdcard/CON.txt\r\n../x\t/sdcard/x\n";
        fs::write(dir.path().join(RENAMED), list).unwrap();
        let map = load_renamed(dir.path()).unwrap();
        assert_eq!(map.len(), 1);
        assert_eq!(map["files/_CON.txt"], "/sdcard/CON.txt");
    }

    #[test]
    fn saves_the_rename_list_only_when_it_changed() {
        let dir = backup(&[]);
        let map = BTreeMap::from([(BackupRel::fixed("files/_CON"), "/sdcard/CON".to_string())]);
        save_renamed(dir.path(), &map).unwrap();
        assert_eq!(load_renamed(dir.path()).unwrap(), map);
        save_renamed(dir.path(), &BTreeMap::<BackupRel, String>::new()).unwrap();
        assert!(load_renamed(dir.path()).unwrap().is_empty());
    }

    #[test]
    fn verify_says_which_files_changed_or_went_missing() {
        let dir = backup(&[("files/a.jpg", "abc"), ("data/sms.txt", "one")]);
        let all = [
            dir.path().join("files/a.jpg"),
            dir.path().join("data/sms.txt"),
        ];
        update_sums(dir.path(), &[], &all, &quiet).unwrap();
        assert!(
            verify(dir.path(), &quiet)
                .unwrap()
                .starts_with("All 2 files match")
        );
        fs::write(&all[0], "abd").unwrap();
        fs::remove_file(&all[1]).unwrap();
        let err = verify(dir.path(), &quiet).unwrap_err();
        assert!(
            err.contains("1 file is changed, for example files/a.jpg."),
            "{err}"
        );
        assert!(
            err.contains("1 file is missing, for example data/sms.txt."),
            "{err}"
        );
    }

    #[test]
    fn verify_never_says_all_match_while_a_file_has_no_sum() {
        let dir = backup(&[
            ("files/a.jpg", "abc"),
            ("data/mms/1_pic.jpg", "p"),
            (REPORT, "r"),
        ]);
        update_sums(dir.path(), &[], &[dir.path().join("files/a.jpg")], &quiet).unwrap();
        let err = verify(dir.path(), &quiet).unwrap_err();
        assert!(
            err.contains("1 file could not be checked because it has no checksum, for example data/mms/1_pic.jpg."),
            "{err}"
        );
    }

    #[test]
    fn verify_checks_the_older_versions_of_a_backup_with_no_latest_files() {
        let dir = backup(&[("files/a.jpg", "abc")]);
        let root = dir.path();
        assert!(
            verify(root, &quiet)
                .unwrap_err()
                .contains("no checksums yet")
        );
        let photo = root.join("files/a.jpg");
        update_sums(root, &[], std::slice::from_ref(&photo), &quiet).unwrap();
        let rec = crate::library::Recorder::named(root, "r1", 1);
        rec.keep_old(&photo).unwrap();
        rec.finish();
        fs::remove_file(&photo).unwrap();
        write_sums(root, &BTreeMap::new()).unwrap();

        assert_eq!(
            verify(root, &quiet).unwrap(),
            "The 1 file kept from older versions matches."
        );

        fs::write(root.join("history/r1/files/a.jpg"), "abd").unwrap();
        let err = verify(root, &quiet).unwrap_err();
        assert!(!err.contains("no checksums yet"), "{err}");
    }

    #[test]
    fn verify_leaves_out_the_merged_contacts_only_while_they_have_no_sum() {
        for name in ["data/contacts-merged.vcf", "data/contacts-merged.vcf.pbenc"] {
            let dir = backup(&[("files/a.jpg", "abc"), (name, "made by Fix contacts")]);
            let root = dir.path();
            update_sums(root, &[], &[root.join("files/a.jpg")], &quiet).unwrap();
            assert!(
                verify(root, &quiet)
                    .unwrap()
                    .starts_with("All 1 file match"),
                "{name}"
            );

            update_sums(root, &[], &[root.join(name)], &quiet).unwrap();
            fs::write(root.join(name), "changed since").unwrap();
            let err = verify(root, &quiet).unwrap_err();
            assert!(
                err.contains(&format!("1 file is changed, for example {name}.")),
                "{err}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_link_inside_the_backup_is_not_followed_by_verify() {
        let dir = backup(&[]);
        let outside = backup(&[("a.jpg", "abc")]);
        std::os::unix::fs::symlink(outside.path(), dir.path().join("files")).unwrap();
        let sums = BTreeMap::from([(BackupRel::fixed("files/a.jpg"), ABC.to_string())]);
        write_sums(dir.path(), &sums).unwrap();

        let err = verify(dir.path(), &quiet).unwrap_err();

        assert!(
            err.contains("1 file could not be read, for example files/a.jpg."),
            "{err}"
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_junction_inside_the_backup_is_not_followed_by_verify() {
        let dir = backup(&[]);
        let outside = backup(&[("a.jpg", "abc")]);
        let made = std::process::Command::new("cmd")
            .arg("/C")
            .arg("mklink")
            .arg("/J")
            .arg(dir.path().join("files"))
            .arg(outside.path())
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
        let sums = BTreeMap::from([(BackupRel::fixed("files/a.jpg"), ABC.to_string())]);
        write_sums(dir.path(), &sums).unwrap();

        let err = verify(dir.path(), &quiet).unwrap_err();

        assert!(
            err.contains("1 file could not be read, for example files/a.jpg."),
            "{err}"
        );
    }

    #[cfg(unix)]
    #[cfg_attr(
        as_root,
        ignore = "root reads any file or folder, so none can be made unreadable"
    )]
    #[test]
    fn verify_does_not_say_all_match_when_a_folder_cannot_be_read() {
        use std::os::unix::fs::PermissionsExt;
        let dir = backup(&[("files/a.jpg", "abc"), ("files/Locked/b.jpg", "b")]);
        let a = dir.path().join("files/a.jpg");
        update_sums(dir.path(), &[], &[a], &quiet).unwrap();
        let locked = dir.path().join("files/Locked");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        assert!(
            fs::read_dir(&locked).is_err(),
            "this user reads any folder, as root does, so the test cannot run"
        );

        let said = verify(dir.path(), &quiet);

        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        let err = said.unwrap_err();
        assert!(
            err.contains("1 folder in the backup could not be read"),
            "{err}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn verify_mentions_a_link_in_a_phone_folder() {
        let dir = backup(&[("files/a.jpg", "abc")]);
        update_sums(dir.path(), &[], &[dir.path().join("files/a.jpg")], &quiet).unwrap();
        let outside = backup(&[("b.jpg", "b")]);
        std::os::unix::fs::symlink(outside.path(), dir.path().join("files/Linked")).unwrap();

        let err = verify(dir.path(), &quiet).unwrap_err();

        assert_eq!(
            err,
            "1 link or shortcut folder in the backup was not checked: a link can lead anywhere on this computer."
        );
    }

    #[test]
    fn verify_without_sums_asks_for_a_backup() {
        let dir = backup(&[("files/a.jpg", "abc")]);
        let err = verify(dir.path(), &quiet).unwrap_err();
        assert!(err.contains("no checksums yet"), "{err}");
    }

    #[test]
    fn sums_made_while_copying_are_used_as_they_are() {
        let dir = backup(&[("files/a.jpg", "abc"), ("files/b.jpg", "xyz")]);
        let (a, b) = (
            dir.path().join("files/a.jpg"),
            dir.path().join("files/b.jpg"),
        );
        let hasher = Hasher::new();
        hasher.add(a.clone());
        let mut ready = hasher.finish();
        assert_eq!(ready[&a], ABC);
        // Not read again: the sum given is the one kept.
        let earlier = "0".repeat(64);
        ready.insert(a.clone(), earlier.clone());
        update_sums_with(dir.path(), &[], &[a, b.clone()], ready, &quiet).unwrap();
        let sums = read_sums(dir.path());
        assert_eq!(sums["files/a.jpg"], earlier);
        assert_eq!(sums["files/b.jpg"], sha256(&b).unwrap());
    }

    #[test]
    fn after_stop_a_file_that_arrived_still_gets_its_sum() {
        let dir = backup(&[("files/new.jpg", "abc"), ("files/old.jpg", "xyz")]);
        let (new, old) = (
            dir.path().join("files/new.jpg"),
            dir.path().join("files/old.jpg"),
        );

        update_sums_by(
            dir.path(),
            std::slice::from_ref(&new),
            &[new.clone(), old],
            HashMap::new(),
            None,
            &sha256,
            &|| true,
            &quiet,
        )
        .unwrap();

        // The file already in the backup waits for the next run, so Stop ends soon.
        assert_eq!(
            read_sums(dir.path()).into_iter().collect::<Vec<_>>(),
            [(BackupRel::fixed("files/new.jpg"), ABC.to_string())]
        );
    }

    #[test]
    fn a_file_that_cannot_be_hashed_is_counted() {
        let dir = backup(&[("files/a.jpg", "abc"), ("files/b.jpg", "xyz")]);
        let (a, b) = (
            dir.path().join("files/a.jpg"),
            dir.path().join("files/b.jpg"),
        );
        let locked = |p: &Path| match p.ends_with("b.jpg") {
            true => Err(io::ErrorKind::PermissionDenied.into()),
            false => sha256(p),
        };

        let unread = update_sums_by(
            dir.path(),
            &[],
            &[a, b],
            HashMap::new(),
            None,
            &locked,
            &|| false,
            &quiet,
        )
        .unwrap()
        .0;

        assert_eq!(unread, 1);
        assert_eq!(
            read_sums(dir.path()).keys().collect::<Vec<_>>(),
            ["files/a.jpg"]
        );
    }

    #[test]
    fn a_file_known_twice_is_read_once_and_counted_once() {
        let dir = backup(&[("files/a.jpg", "abc"), ("apps/x/pieces.txt", "base.apk")]);
        let (a, list) = (
            dir.path().join("files/a.jpg"),
            dir.path().join("apps/x/pieces.txt"),
        );
        let reads = std::sync::Mutex::new(Vec::new());
        let locked_list = |p: &Path| {
            reads.lock().unwrap().push(p.to_path_buf());
            match p.ends_with("pieces.txt") {
                true => Err(io::ErrorKind::PermissionDenied.into()),
                false => sha256(p),
            }
        };

        let known = [a.clone(), list.clone(), a.clone(), list.clone()];
        let unread = update_sums_by(
            dir.path(),
            &[],
            &known,
            HashMap::new(),
            None,
            &locked_list,
            &|| false,
            &quiet,
        )
        .unwrap()
        .0;

        assert_eq!(unread, 1);
        let mut reads = reads.into_inner().unwrap();
        reads.sort();
        assert_eq!(reads, [list, a]);
    }

    #[test]
    fn a_folder_only_folded_map_keeps_the_file_names_case() {
        let dir = backup(&[("files/Photos/A_b.jpg", "abc")]);
        let root = dir.path();
        if !disk::ignores_case(root) {
            return;
        }
        let map = BTreeMap::from([(
            BackupRel::fixed("files/Photos/A_b.jpg"),
            "right".to_string(),
        )]);
        let folded = FoldedMap::folders_only(root, &map);
        let key = |s: &str| BackupRel::new(s).unwrap();

        assert_eq!(
            folded
                .get_unique_file(root, &key("files/Photos/A_b.jpg"))
                .map(String::as_str),
            Some("right")
        );
        assert_eq!(
            folded
                .get_unique_file(root, &key("files/photos/A_b.jpg"))
                .map(String::as_str),
            Some("right")
        );
        assert!(
            folded
                .get_unique_file(root, &key("files/photos/a_b.jpg"))
                .is_none()
        );
    }

    #[test]
    fn a_name_that_changed_only_in_letter_case_keeps_one_line() {
        let dir = backup(&[("files/img.jpg", "abc")]);
        let sums = BTreeMap::from([(BackupRel::fixed("files/IMG.JPG"), ABC.to_string())]);
        write_sums(dir.path(), &sums).unwrap();
        update_sums(dir.path(), &[], &[dir.path().join("files/img.jpg")], &quiet).unwrap();
        assert_eq!(
            read_sums(dir.path()).keys().collect::<Vec<_>>(),
            ["files/img.jpg"]
        );
    }

    #[test]
    fn an_unchanged_backup_writes_the_normalized_checksum_spelling() {
        let dir = backup(&[("files/img.jpg", "abc")]);
        let root = dir.path();
        if !disk::ignores_case(root) {
            return;
        }
        let wrong = BackupRel::new("files/IMG.JPG").unwrap();
        write_sums(root, &BTreeMap::from([(wrong, ABC.to_string())])).unwrap();
        let disk = Disk::read(root);
        let mut sums = read_sums(root);
        let dirty = normalize_sums(root, &disk, &mut sums);
        assert!(dirty);
        assert_eq!(
            sums.keys().map(BackupRel::as_str).collect::<Vec<_>>(),
            ["files/img.jpg"]
        );

        let before = Before {
            sums,
            damaged: false,
            dirty,
            disk: &disk,
            removed: HashSet::new(),
        };
        let (_, saved) = update_sums_before(
            root,
            &[],
            &[root.join("files/img.jpg")],
            HashMap::new(),
            before,
            &quiet,
        )
        .unwrap();

        assert_eq!(
            fs::read_to_string(root.join(CHECKSUMS)).unwrap(),
            format!("{ABC}  files/img.jpg\n")
        );
        assert_eq!(
            saved.keys().map(BackupRel::as_str).collect::<Vec<_>>(),
            ["files/img.jpg"]
        );
    }

    #[test]
    fn two_wrong_case_checksum_lines_for_one_file_are_not_collapsed() {
        let dir = backup(&[("files/Photos/a.jpg", "abc")]);
        let root = dir.path();
        if !disk::ignores_case(root) {
            return;
        }
        let other = "0".repeat(64);
        let first = BackupRel::new("files/photos/a.jpg").unwrap();
        let second = BackupRel::new("files/PHOTOS/a.jpg").unwrap();
        write_sums(
            root,
            &BTreeMap::from([
                (first.clone(), ABC.to_string()),
                (second.clone(), other.clone()),
            ]),
        )
        .unwrap();
        let disk = Disk::read(root);
        let mut sums = read_sums(root);

        let dirty = normalize_sums(root, &disk, &mut sums);

        assert!(!dirty);
        assert_eq!(sums.len(), 2);
        assert_eq!(sums[&first], ABC);
        assert_eq!(sums[&second], other);
    }

    #[test]
    fn a_new_folder_at_a_fresh_look_does_not_walk_the_folder_again() {
        let dir = backup(&[("files/a.jpg", "abc")]);
        let root = dir.path();
        if !disk::ignores_case(root) {
            return;
        }
        let sums = BTreeMap::from([(BackupRel::new("files/a.jpg").unwrap(), ABC.to_string())]);
        write_sums(root, &sums).unwrap();
        let start = Disk::read(root);
        let b = root.join("files/NewFolder/b.jpg");
        fs::create_dir_all(b.parent().unwrap()).unwrap();
        fs::write(&b, "b").unwrap();
        let before = Before {
            sums,
            damaged: false,
            dirty: false,
            disk: &start,
            removed: HashSet::new(),
        };
        let walks = crate::disk::walks();

        let (_, saved) = update_sums_before(
            root,
            std::slice::from_ref(&b),
            std::slice::from_ref(&b),
            HashMap::new(),
            before,
            &quiet,
        )
        .unwrap();

        assert_eq!(crate::disk::walks() - walks, 0);
        assert!(saved.contains_key("files/NewFolder/b.jpg"));
    }

    /// Runs `during` on a backup made of `files` with every file summed, as a run does after it
    /// looked at the folder, then saves the sums with what the run knows from its start. Returns
    /// the checksum file then, and the one saved by reading the folder and the file again.
    fn saved_both_ways(
        files: &[(&str, &str)],
        during: impl Fn(&Path, &crate::library::Recorder) -> (Vec<PathBuf>, Vec<PathBuf>),
    ) -> (String, String) {
        let save = |from_start: bool| {
            let dir = backup(files);
            let root = dir.path();
            let all: Vec<PathBuf> = files.iter().map(|(rel, _)| root.join(rel)).collect();
            update_sums(root, &[], &all, &quiet).unwrap();
            let start = Disk::read(root);
            let sums = read_sums(root);
            let rec = crate::library::Recorder::named(root, "r1", 1);
            let (fresh, known) = during(root, &rec);
            if from_start {
                let before = Before {
                    sums,
                    damaged: false,
                    dirty: false,
                    disk: &start,
                    removed: rec.removed(),
                };
                let (unread, saved) =
                    update_sums_before(root, &fresh, &known, HashMap::new(), before, &quiet)
                        .unwrap();
                assert_eq!(unread, 0);
                assert_eq!(saved, read_sums(root));
            } else {
                update_sums(root, &fresh, &known, &quiet).unwrap();
            }
            fs::read_to_string(root.join(CHECKSUMS)).unwrap()
        };
        (save(true), save(false))
    }

    #[test]
    fn sums_saved_from_what_the_run_saw_at_its_start_match_a_fresh_look() {
        let files = [
            ("files/a.jpg", "a"),
            ("files/b.jpg", "b"),
            ("files/c.jpg", "c"),
            ("data/sms.txt", "one"),
        ];
        let (from_start, fresh_look) = saved_both_ways(&files, |root, rec| {
            // One file moved into history, one replaced, one new, one left as it was.
            rec.move_old(&root.join("files/b.jpg")).unwrap();
            let c = root.join("files/c.jpg");
            rec.keep_old(&c).unwrap();
            fs::write(&c, "new c").unwrap();
            let d = root.join("files/d.jpg");
            fs::write(&d, "d").unwrap();
            let a = root.join("files/a.jpg");
            (vec![c.clone(), d.clone()], vec![a, c, d])
        });
        assert_eq!(from_start, fresh_look);
        assert!(!from_start.contains("files/b.jpg"));
        assert!(from_start.contains("files/d.jpg"));
    }

    #[test]
    fn a_new_file_in_a_folder_named_in_other_capitals_matches_a_fresh_look() {
        let (from_start, fresh_look) =
            saved_both_ways(&[("files/DCIM/Camera/a.jpg", "a")], |root, _| {
                let planned = root.join("files/DCIM/camera/b.jpg");
                fs::create_dir_all(planned.parent().unwrap()).unwrap();
                fs::write(&planned, "b").unwrap();
                let a = root.join("files/DCIM/Camera/a.jpg");
                (vec![planned.clone()], vec![a, planned])
            });
        assert_eq!(from_start, fresh_look);
        #[cfg(windows)]
        assert!(
            from_start.contains("  files/DCIM/Camera/b.jpg\n"),
            "{from_start}"
        );
    }

    #[test]
    fn a_copy_named_like_an_old_file_in_other_letter_case_leaves_one_line_either_way() {
        let (from_start, fresh_look) = saved_both_ways(&[("files/img.jpg", "abc")], |root, _| {
            // Taking the place of the old copy under its new name, as on Windows.
            let new = root.join("files/IMG.JPG");
            fs::rename(root.join("files/img.jpg"), &new).unwrap();
            fs::write(&new, "new").unwrap();
            (vec![new.clone()], vec![new])
        });
        assert_eq!(from_start, fresh_look);
        assert_eq!(from_start.lines().count(), 1);
        // The line names the file as the drive does: in its new capitals on Windows, while Linux's
        // FAT and exFAT drivers keep a name's old capitals through a rename that changes only them.
        assert!(
            from_start.to_lowercase().ends_with("  files/img.jpg\n"),
            "{from_start}"
        );
        #[cfg(windows)]
        assert!(from_start.ends_with("  files/IMG.JPG\n"), "{from_start}");
    }

    #[test]
    fn a_file_put_back_from_history_keeps_its_sum() {
        let (from_start, fresh_look) = saved_both_ways(&[("files/a.jpg", "a")], |root, rec| {
            let a = root.join("files/a.jpg");
            rec.move_old(&a).unwrap();
            rec.put_back(&a).unwrap();
            (Vec::new(), vec![a])
        });
        assert_eq!(from_start, fresh_look);
        assert!(from_start.contains("files/a.jpg"));
    }

    #[test]
    fn held_sums_come_back_for_every_file_not_replaced_and_its_plain_copy() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("files")).unwrap();
        // a.jpg is about to be sealed as a.jpg.pbenc; b.jpg and c.jpg are to be replaced.
        let [a, b, c] = ["a.jpg", "b.jpg", "c.jpg"].map(|n| root.join("files").join(n));
        for p in [&a, &b, &c] {
            fs::write(p, "old").unwrap();
        }
        update_sums(root, &[], &[a.clone(), b.clone(), c.clone()], &|_| {}).unwrap();
        let mut sums = load_sums(root).unwrap();
        let sealed = crate::password::crypt::sealed_path(&a);
        let mut held = Held::default();

        let wrote = drop_sums(root, &mut sums, &[&sealed, &b, &c], &mut held).unwrap();
        assert!(wrote);
        assert!(load_sums(root).unwrap().is_empty());
        // Only c.jpg was replaced before the run ended.
        fs::write(&c, "new").unwrap();
        let (mut ready, mut known) = (HashMap::new(), Vec::new());
        give_back_sums(held, |p| p == c, &mut ready, &mut known);
        known.push(c.clone());
        update_sums_with(root, std::slice::from_ref(&c), &known, ready, &|_| {}).unwrap();

        let saved = load_sums(root).unwrap();
        for p in [&a, &b, &c] {
            let key = backup_rel(root, p).unwrap();
            assert_eq!(saved.get(&key), Some(&sha256(p).unwrap()), "{key}");
        }
        assert!(verify(root, &|_| {}).is_ok());
    }

    #[test]
    fn normalize_sums_drops_a_stale_wrong_case_line_beside_the_real_one() {
        let dir = backup(&[("files/DCIM/Camera/b.jpg", "current")]);
        let root = dir.path();
        if !disk::ignores_case(root) {
            return;
        }
        let real = BackupRel::fixed("files/DCIM/Camera/b.jpg");
        let stale = BackupRel::fixed("files/DCIM/camera/b.jpg");
        let good = sha256(&root.join("files/DCIM/Camera/b.jpg")).unwrap();
        let mut sums = BTreeMap::from([
            (real.clone(), good.clone()),
            (stale.clone(), "0".repeat(64)),
        ]);

        let changed = normalize_sums(root, &Disk::read(root), &mut sums);

        assert!(changed);
        assert_eq!(sums.len(), 1);
        assert_eq!(sums.get(&real), Some(&good));
        assert!(!sums.contains_key(&stale));
    }

    mod big {
        use super::*;

        #[test]
        #[ignore = "big files: run with cargo full"]
        fn checksums_a_file_over_4_gb() {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("big.bin");
            fs::File::create(&path)
                .unwrap()
                .set_len((4 << 30) + 1)
                .unwrap();

            assert_eq!(
                sha256(&path).unwrap(),
                "fbb82f7b353676bb562eb82157fcf0ea42c36492ca13ee56dbf82c08b6802c5c"
            );
        }
    }

    /// Timing runs: `cargo speed`. Each prints its numbers.
    mod speed {
        use super::*;
        use std::io::Write as _;
        use std::time::{Duration, Instant};

        fn median(mut took: Vec<Duration>) -> Duration {
            took.sort();
            took[took.len() / 2]
        }

        /// SHA-256 of a 1 GiB file just written, so read from the cache: one thread.
        #[test]
        #[ignore = "timing run"]
        fn sha_of_a_1_gib_file() {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("big.bin");
            let block: Vec<u8> = (0..1u32 << 20).map(|i| (i % 251) as u8).collect();
            let mut file = fs::File::create(&path).unwrap();
            for _ in 0..1024 {
                file.write_all(&block).unwrap();
            }
            drop(file);

            let started = Instant::now();
            sha256(&path).unwrap();
            let took = started.elapsed();

            println!(
                "sha: 1 GiB in {took:?}, {:.0} MiB/s",
                1024.0 / took.as_secs_f64()
            );
        }

        /// A checksum file of 200,000 lines, as a big backup has: saved, then read.
        #[test]
        #[ignore = "timing run"]
        fn sums_of_200_000_files_are_saved_and_read() {
            let dir = tempfile::tempdir().unwrap();
            let sums: BTreeMap<BackupRel, String> = (0..200_000)
                .map(|i| {
                    let path = format!("files/DCIM/{:03}/IMG_{i:06}.jpg", i / 1000);
                    (BackupRel::new(&path).unwrap(), format!("{i:064x}"))
                })
                .collect();
            let (mut saved, mut read) = (Vec::new(), Vec::new());

            for _ in 0..5 {
                let started = Instant::now();
                write_sums(dir.path(), &sums).unwrap();
                saved.push(started.elapsed());
                let started = Instant::now();
                assert_eq!(load_sums(dir.path()).unwrap().len(), sums.len());
                read.push(started.elapsed());
            }

            println!(
                "sums: 200,000 lines: write_sums {:?}, load_sums {:?} (medians of 5)",
                median(saved),
                median(read)
            );
        }

        /// Verify of a backup of 50,000 small files, after the backup hashed them. The files
        /// are new, so Defender looks at each the first time it is read: that is the hashing.
        #[test]
        #[ignore = "timing run"]
        fn verify_of_50_000_small_files() {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let files: Vec<PathBuf> = (0..50_000)
                .map(|i| root.join(format!("files/DCIM/{:02}/IMG_{i:05}.jpg", i / 1000)))
                .collect();
            for (i, file) in files.iter().enumerate() {
                if i % 1000 == 0 {
                    fs::create_dir_all(file.parent().unwrap()).unwrap();
                }
                fs::write(file, format!("photo {i}")).unwrap();
            }

            let started = Instant::now();
            update_sums(root, &files, &files, &|_| {}).unwrap();
            let hashed = started.elapsed();
            let mut checked = Vec::new();
            for _ in 0..3 {
                let started = Instant::now();
                let said = verify(root, &|_| {});
                checked.push(started.elapsed());
                assert!(said.is_ok(), "{said:?}");
            }

            println!(
                "verify: 50,000 small files: hashed new files {hashed:?}; verify {:?}, then {:?} and {:?}",
                checked[0], checked[1], checked[2]
            );
        }
    }
}
