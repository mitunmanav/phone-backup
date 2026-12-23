//! A backup as one `.zip` file, to move it to another drive or hand it to someone, and back.
//! The archive holds the backup's files as ordinary files (sealed ones opened), with a fresh
//! `checksums.sha256` for them, so Windows or 7-Zip open it without this app. With a password
//! each file is encrypted with WinZip AES-256, which 7-Zip reads. Photos, videos and other
//! files that are already compressed are stored as they are; text is compressed.

use crate::backup::{
    CARD_NAMES, CHECKSUMS, RENAMED, load_names_counted, load_renamed, load_sums, rel, save_names,
    write_sums,
};
use crate::disk::{
    self, BackupRel, BackupRoot, STAGING_PREFIX, Staged, Unfinished, free_on, is_staging,
    process_alive, safe_name, walk,
};
use crate::job::{JobError, Msg};
use crate::library::history::stamp;
use crate::library::survey::{Survey, directory_fits, entry_time, survey};
use crate::password::{
    LOCK, LOCK_COPY, SIGNED_LISTS, Scope, crypt, finished_lock_of, forget, hex, key, key_settings,
    make_recovery, protect_until, relist, sealed_without_lock, set_password, set_scope, sign_lists,
    unhex,
};
use crate::store::{
    Incoming, StoredFile, Sums, is_scratch_folder, one_form_each, plain_path, plain_size, protects,
    seal_for,
};
use crate::words::{changed_since_backup, count, files, size, were};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use zeroize::Zeroizing;

/// Says what the archive was made from, so opening it can protect the backup again.
const MARK: &str = "phone-backup-archive.json";
/// The longest archive marker read; the one this app writes is a few hundred bytes.
const MAX_MARK: u64 = 64 << 10;

/// Whether `name` is one of `names` in any letter case: on Windows `Encryption.json` is the same
/// file as `encryption.json`. Windows compares names by their capitals, where a dotless `ı` is
/// `I` and a long `ſ` is `S`, so names are matched both in capitals and in small letters: taking
/// one more file for one of these is safe, missing one is not.
fn is_named(name: &str, names: &[&str]) -> bool {
    let upper = |s: &str| s.chars().flat_map(char::to_uppercase).collect::<String>();
    names
        .iter()
        .any(|n| disk::fold_case(name) == disk::fold_case(n) || upper(name) == upper(n))
}

/// Bytes gathered before a write to the disk, as for every other copy: the zip encoder hands
/// over many small pieces.
const WRITE_BUFFER: usize = 1 << 18;

/// The zip "extended timestamp" field: the file time in whole UTC seconds. The basic zip time
/// has 2-second steps, which would make the next backup copy many files again.
const EXTENDED_TIME: u16 = 0x5455;

/// Already compressed: zipping them again only costs time.
const STORED: [&str; 24] = [
    "jpg", "jpeg", "png", "gif", "webp", "heic", "heif", "avif", "mp4", "mov", "3gp", "mkv",
    "webm", "avi", "mp3", "m4a", "aac", "ogg", "opus", "flac", "apk", "zip", "7z", "rar",
];

/// How the zip crate fails an entry that gives more than its declared size.
const ZIP_TOO_BIG: &str = "File is larger than its declared uncompressed size";

/// Said when an entry of a zip without a password cannot be read: the password is not to blame.
const DAMAGED_OR_UNKNOWN: &str =
    "This archive is damaged or uses a kind of zip this app cannot open.";

/// The words for a stop, in both directions.
const STOPPED_SAVE: &str = "You stopped it. No archive was saved.";
const STOPPED_OPEN: &str = "You stopped it. The part unpacked so far was removed.";

/// A writer that hashes what goes through it.
struct Hashing<W: Write> {
    w: W,
    h: sha2::Sha256,
}

impl<W: Write> Hashing<W> {
    fn new(w: W) -> Self {
        Hashing {
            w,
            h: sha2::Digest::new(),
        }
    }
    fn sum(self) -> String {
        hex(&sha2::Digest::finalize(self.h))
    }
}

impl<W: Write> Write for Hashing<W> {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        let n = self.w.write(b)?;
        sha2::Digest::update(&mut self.h, &b[..n]);
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.w.flush()
    }
}

/// A reader that fails once `stop` says so, so Stop ends even one very large file.
struct Stoppable<'a, R: Read> {
    r: R,
    stop: &'a dyn Fn() -> bool,
}

impl<R: Read> Read for Stoppable<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if (self.stop)() {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "stopped"));
        }
        self.r.read(buf)
    }
}

/// Copies all of `r` into `w`, ending early, with an error, when `stop` says so.
fn copy_until_stopped(r: impl Read, w: &mut impl Write, stop: &dyn Fn() -> bool) -> io::Result<()> {
    let mut r = Stoppable { r, stop };
    let mut buf = vec![0; 1 << 18];
    loop {
        // Interrupted means stop here, so it is not retried as io::copy would.
        let n = r.read(&mut buf)?;
        if n == 0 {
            return Ok(());
        }
        w.write_all(&buf[..n])?;
    }
}

/// The files that go into an archive: every file of the backup, hidden files and phone files
/// ending in `.part` included, but not exports, this app's unfinished copies, links, or the
/// backup's own checksums and password files, which do not describe the archive's files. Err
/// when a folder cannot be read, so an archive never leaves files out without saying so.
fn archive_files(root: &Path, sealed: bool) -> Result<Vec<PathBuf>, String> {
    let found = walk(root, is_scratch_folder);
    if let Some((path, e)) = found.errors.first() {
        return Err(format!("Cannot read {}: {e}", path.display()));
    }
    let all: Vec<PathBuf> = found
        .files
        .into_iter()
        .filter(|f| f.rel != CHECKSUMS && !is_named(&f.rel, &[LOCK, LOCK_COPY, SIGNED_LISTS]))
        .map(|f| f.path)
        .collect();
    // A file kept both plain and sealed would go in the zip twice under one name. Only the
    // form the backup uses now is added: the sealed one in a backup with a password.
    Ok(one_form_each(all, sealed))
}

/// Unix seconds as a zip time (local time is not known here, so UTC).
fn zip_time(secs: i64) -> zip::DateTime {
    let s = stamp(secs);
    let num = |a: usize, b: usize| s.get(a..b).and_then(|x| x.parse().ok()).unwrap_or(0);
    zip::DateTime::from_date_and_time(
        num(0, 4),
        num(5, 7) as u8,
        num(8, 10) as u8,
        num(11, 13) as u8,
        num(13, 15) as u8,
        num(15, 17) as u8,
    )
    .unwrap_or_default()
}

/// The zip options for one file: its time to the second, compressed or not, with the password.
fn entry_options<'k>(
    name: &str,
    when: i64,
    size: u64,
    password: Option<&'k str>,
) -> Result<zip::write::FullFileOptions<'k, 'static>, String> {
    let ext = Path::new(name)
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let method = if STORED.contains(&ext.as_str()) {
        zip::CompressionMethod::Stored
    } else {
        zip::CompressionMethod::Deflated
    };
    let mut opts = zip::write::FullFileOptions::default()
        .compression_method(method)
        .last_modified_time(zip_time(when))
        .large_file(size >= u32::MAX as u64 / 2);
    // The field holds a signed 32-bit time: one past 2038 would read as 1901 elsewhere, so such
    // a file keeps only the basic zip time.
    if let Ok(secs) = i32::try_from(when) {
        let mut field = vec![1];
        field.extend_from_slice(&secs.to_le_bytes());
        opts.add_extra_field(EXTENDED_TIME, field, false)
            .map_err(|e| format!("Cannot add {name}: {e}"))?;
    }
    if let Some(pw) = password {
        opts = opts.with_aes_encryption(zip::AesMode::Aes256, pw);
    }
    Ok(opts)
}

/// Writes backup `root` into the zip file `to`, encrypted with `password` when given. A
/// backup with a password must be given one. `stop` ends it early; then no file is left.
pub fn save_archive(
    root: &Path,
    to: &Path,
    password: Option<&str>,
    say: &dyn Fn(String),
    stop: &dyn Fn() -> bool,
) -> Result<String, JobError> {
    let lock = finished_lock_of(root)?;
    if lock.is_some() && password.is_none_or(str::is_empty) {
        return Err("This backup has a password, so its archive needs one too.".into());
    }
    // Sealed files are opened with the backup's key as they are added.
    if lock.is_some() && key(root).is_none() {
        return Err(JobError::Locked);
    }
    let list = archive_files(root, lock.is_some())?;
    // Only files the backup lists are listed in the archive: its own reports and history
    // change on the next backup, and must not read as damage then.
    // Checksums that cannot be read would make an archive that lists nothing to check.
    let listed = load_sums(root).map_err(|e| format!("Cannot read {e}"))?;
    let mut staged = Staged::new(to).map_err(|e| format!("Cannot create {}: {e}", to.display()))?;
    let file = staged
        .file()
        .map_err(|e| format!("Cannot create {}: {e}", to.display()))?;
    let mut zip = zip::ZipWriter::new(BufWriter::with_capacity(WRITE_BUFFER, file));
    let mut sums = String::new();
    // What each file holds, by its name in the archive, for the marker's check.
    let mut contents = BTreeMap::new();
    let (mut total, mut changed) = (0u64, 0);
    for (n, f) in list.iter().enumerate() {
        if stop() {
            return Err(STOPPED_SAVE.into());
        }
        let plain = plain_path(f);
        let name = rel(root, &plain);
        say(format!(
            "Adding {} of {}: {name}",
            count(n + 1),
            files(list.len())
        ));
        let meta = fs::metadata(f).map_err(|e| format!("Cannot read {name}: {e}"))?;
        let size = plain_size(f, meta.len()).unwrap_or(meta.len());
        let when = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs() as i64);
        zip.start_file(name.as_str(), entry_options(&name, when, size, password)?)
            .map_err(|e| format!("Cannot add {name}: {e}"))?;
        let mut w = Hashing::new(&mut zip);
        let added = StoredFile::at(f)
            .open_listed()
            .and_then(|(r, listed)| copy_until_stopped(r, &mut w, stop).map(|()| listed));
        if stop() {
            return Err(STOPPED_SAVE.into());
        }
        let listed_sum = added.map_err(|e| format!("Cannot add {name}: {e}"))?;
        let sum = w.sum();
        contents.insert(name.to_string(), sum.clone());
        if let Some(old) = listed.get(rel(root, f).as_str()) {
            // A plain file that rotted since its backup keeps its old sum, so the damage
            // still shows. A sealed file that opened is whole since it was sealed (its seal
            // is checked), and is listed by its sealed bytes; it is listed by any other sum
            // only when it had rotted before it was sealed, and then that old sum is kept too.
            let damaged = *old != listed_sum.of(&sum);
            let kept = if damaged {
                changed += 1;
                old
            } else {
                &sum
            };
            sums += &format!("{kept}  {name}\n");
        }
        total = total.saturating_add(size);
    }
    let mut opts = zip::write::SimpleFileOptions::default();
    if let Some(pw) = password {
        opts = opts.with_aes_encryption(zip::AesMode::Aes256, pw);
    }
    contents.insert(
        CHECKSUMS.to_string(),
        hex(&<sha2::Sha256 as sha2::Digest>::digest(sums.as_bytes())),
    );
    let scope = lock.as_ref().map(|l| l.scope);
    let mark = make_mark(scope, password, &contents)?;
    for (name, text) in [(CHECKSUMS, sums), (MARK, mark)] {
        zip.start_file(name, opts)
            .and_then(|()| zip.write_all(text.as_bytes()).map_err(Into::into))
            .map_err(|e| format!("Cannot add {name}: {e}"))?;
    }
    let finish = |e: &dyn std::fmt::Display| format!("Cannot finish the archive: {e}");
    zip.finish()
        .map_err(|e| finish(&e))?
        .into_inner()
        .map_err(|e| finish(&e))?;
    staged
        .commit()
        .map_err(|e| format!("Cannot save {}: {e}", to.display()))?;
    let mut said = format!(
        "Saved {} ({}) as {}.",
        files(list.len()),
        size(total),
        to.display()
    );
    if changed > 0 {
        said += &format!(
            " {}; the archive keeps {} old {}, so Verify will list {}.",
            changed_since_backup(changed),
            if changed == 1 { "its" } else { "their" },
            if changed == 1 {
                "checksum"
            } else {
                "checksums"
            },
            if changed == 1 { "it" } else { "them" }
        );
    }
    said += if password.is_some() {
        crate::by_system!(
            " Windows cannot open an archive with a password; 7-Zip can, or open it here.",
            " Some file managers cannot open an archive with a password; 7-Zip can, or open it here."
        )
    } else {
        " Anyone with the file can open it."
    };
    Ok(said)
}

/// The scope as the marker writes it.
fn scope_word(scope: Option<Scope>) -> &'static str {
    match scope {
        None => "none",
        Some(Scope::Data) => "data",
        Some(Scope::All) => "all",
    }
}

/// What the marker's check covers: the scope, and every file's name and SHA-256 in the archive.
fn checked_text(scope: Option<Scope>, contents: &BTreeMap<String, String>) -> Vec<u8> {
    let mut text = format!(
        "phone-backup archive mark v2\nscope={}\n",
        scope_word(scope)
    );
    for (name, sum) in contents {
        text += &format!("{sum}  {name}\n");
    }
    text.into_bytes()
}

/// The archive's marker: what the backup's password protected, and, in a zip with a password,
/// a check made from that password over the scope and every file the archive holds. Zip names
/// are not encrypted, so without the check anyone could put in the marker of another archive
/// with the same password, and the backup would come back less protected.
fn make_mark(
    scope: Option<Scope>,
    password: Option<&str>,
    contents: &BTreeMap<String, String>,
) -> Result<String, String> {
    let mut mark = serde_json::json!({
        "version": 2,
        "scope": scope.map(|s| scope_word(Some(s))),
    });
    if let Some(pw) = password {
        let salt: [u8; 16] = crypt::random();
        let (m, t, p) = key_settings();
        let key = crypt::from_password(pw, &salt, m, t, p)?;
        mark["salt"] = hex(&salt).into();
        mark["m"] = m.into();
        mark["t"] = t.into();
        mark["p"] = p.into();
        mark["check"] = hex(&crypt::sign(&key, &checked_text(scope, contents))).into();
    }
    Ok(mark.to_string())
}

/// How far an archive's marker can be trusted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Marked {
    /// Its check matches the password and what the archive holds, or the zip has no password
    /// to check it with.
    Trusted,
    /// No marker at all.
    Missing,
    /// Saved by a version that wrote no check.
    Unchecked,
    /// A check that does not match: changed, or from another archive.
    Wrong,
}

/// Whether `mark`'s check matches `password` and `contents`, what the unpacked archive holds.
fn check_mark(
    mark: Option<&serde_json::Value>,
    password: &str,
    contents: &BTreeMap<String, String>,
) -> Marked {
    let Some(mark) = mark else {
        return Marked::Missing;
    };
    let Some(check) = mark["check"].as_str() else {
        return Marked::Unchecked;
    };
    let scope = match &mark["scope"] {
        serde_json::Value::Null => None,
        serde_json::Value::String(s) if s == "data" => Some(Scope::Data),
        serde_json::Value::String(s) if s == "all" => Some(Scope::All),
        _ => return Marked::Wrong,
    };
    let num = |k: &str| mark[k].as_u64().and_then(|n| u32::try_from(n).ok());
    let (Some(salt), Some(check), Some(m), Some(t), Some(p)) = (
        mark["salt"].as_str().and_then(unhex),
        unhex(check),
        num("m"),
        num("t"),
        num("p"),
    ) else {
        return Marked::Wrong;
    };
    if !crypt::sane_settings(m, t, p, salt.len()) {
        return Marked::Wrong;
    }
    match crypt::from_password(password, &salt, m, t, p) {
        Ok(key) if crypt::signed(&key, &checked_text(scope, contents), &check) => Marked::Trusted,
        _ => Marked::Wrong,
    }
}

/// True when the zip file holds files with a password.
pub fn archive_has_password(zip_file: &Path) -> Result<bool, String> {
    let mut a = open_zip(zip_file)?;
    for i in 0..a.len() {
        if let Ok(f) = a.by_index_raw(i)
            && f.encrypted()
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn open_zip(zip_file: &Path) -> Result<zip::ZipArchive<BufReader<fs::File>>, String> {
    let mut f =
        fs::File::open(zip_file).map_err(|e| format!("Cannot open {}: {e}", zip_file.display()))?;
    directory_fits(&mut f).map_err(|e| format!("Cannot read {}: {e}", zip_file.display()))??;
    zip::ZipArchive::new(BufReader::new(f))
        .map_err(|_| "This file is not a zip archive, or it is damaged.".to_string())
}

/// What `open_archive` made: the new backup, what it says, and its recovery key when it was
/// protected again with the archive's password.
pub struct Opened {
    pub folder: PathBuf,
    pub said: String,
    pub recovery: Option<Zeroizing<String>>,
}

/// Unpacks a Phone Backup zip into a new folder in `dest`, named after the file. A backup that
/// had a password gets the archive's password again, protecting as much as before.
pub fn open_archive(
    zip_file: &Path,
    dest: &Path,
    password: Option<&str>,
    say: &dyn Fn(String),
    stop: &dyn Fn() -> bool,
) -> Result<Opened, String> {
    let mut a = open_zip(zip_file)?;
    let survey = survey(&mut a)?;
    let ours = survey.names.iter().any(|n| {
        n == CHECKSUMS
            || is_named(n, &[MARK])
            || ["files/", "apps/", "data/", "sdcard_"]
                .iter()
                .any(|p| n.starts_with(p))
    });
    if !ours {
        return Err("This archive does not hold a phone backup.".into());
    }
    if survey.encrypted && password.is_none_or(str::is_empty) {
        return Err("This archive has a password. Type it to open it.".into());
    }
    let needed = room_needed(&survey);
    if let Some(free) = free_on(dest)
        && free < needed
    {
        return Err(format!(
            "This archive needs {} free, and the drive has {}. Free some space or choose another place.",
            size(needed),
            size(free)
        ));
    }
    let stem = safe_name(&zip_file.file_stem().unwrap_or_default().to_string_lossy());
    remove_stale_unpacks(dest);
    // Everything is unpacked, sealed on the way, under a staging name, which the backup list
    // never shows, and takes the real name only once it is whole and sealed: a stop, a crash or
    // a failed seal never leaves half a backup, nor one without its password.
    let staging = reserve_unpack_folder(dest)
        .map_err(|e| format!("Cannot create a folder in {}: {e}", dest.display()))?;
    let made = make_backup(&mut a, &survey, &staging, password, say, stop);
    let Made {
        n,
        shortened,
        mismatched,
        missing,
        sealed,
    } = match made {
        Ok(done) => done,
        Err(e) => {
            forget(&staging);
            let _ = fs::remove_dir_all(&staging);
            return Err(e);
        }
    };
    let folder = match move_into_place(&staging, dest, &stem) {
        Ok(folder) => folder,
        Err(e) => {
            forget(&staging);
            let _ = fs::remove_dir_all(&staging);
            return Err(format!("Cannot name the unpacked folder: {e}"));
        }
    };
    let mut said = format!("Unpacked {} into {}.", files(n), folder.display());
    if shortened > 0 {
        let (it, was) = if shortened == 1 {
            ("it", "was")
        } else {
            ("they", "were")
        };
        said += &format!(
            " {} had names too long for this drive, so {it} {was} given shorter ones. A restore still puts phone files back under their own names.",
            files(shortened)
        );
    }
    if mismatched > 0 {
        said += &format!(
            " {} did not match the archive's checksums; Verify will list them.",
            files(mismatched)
        );
    }
    if missing > 0 {
        said += &format!(
            " {} the archive lists {} not in it; Verify will list {} as missing.",
            files(missing),
            were(missing),
            if missing == 1 { "it" } else { "them" }
        );
    }
    let recovery = sealed.and_then(|(made, marked)| {
        let key = password_note(made, &mut said);
        said += match marked {
            Marked::Trusted => "",
            Marked::Missing => " Its password settings were missing from the archive, so every file was protected. If you did not change the archive, someone else may have.",
            Marked::Unchecked => " The archive was saved by an older version of Phone Backup, so how much its password protected could not be checked, and every file was protected.",
            Marked::Wrong => " Its password settings do not match the archive, so every file was protected. If you did not change the archive, someone else may have.",
        };
        key
    });
    Ok(Opened {
        folder,
        said,
        recovery,
    })
}

/// A new recovery key, or why none could be made.
type Recovery = Result<Zeroizing<String>, String>;

/// Adds to `said` that the opened backup has the archive's password, and that no recovery key
/// was made when making it failed. Returns the key when it was made.
fn password_note(made: Recovery, said: &mut String) -> Option<Zeroizing<String>> {
    *said += " It has the archive's password, as the backup it came from had one.";
    match made {
        Ok(key) => Some(key),
        Err(e) => {
            *said += &format!(
                " No recovery key was made ({e}). Choose Make a recovery key on the backup to try again."
            );
            None
        }
    }
}

/// What the archive's `mark` claims the backup's password protected, before what was unpacked
/// can prove it: what each file is sealed by as it is unpacked. None when it claims there was
/// no password. In a zip with a password, everything when the mark is missing or can prove
/// nothing: anyone can take it out without the password.
fn claimed_scope(mark: Option<&serde_json::Value>, encrypted: bool) -> Option<Scope> {
    let said = match mark.map(|m| &m["scope"]) {
        Some(serde_json::Value::String(s)) if s == "data" => Some(Scope::Data),
        Some(serde_json::Value::String(s)) if s == "all" => Some(Scope::All),
        _ => None,
    };
    if !encrypted {
        // A zip without a password has no password to check its mark with: the mark says how
        // much the password typed protects.
        return said;
    }
    match mark {
        Some(m) if m["check"].is_string() && m["scope"].is_null() => None,
        Some(m) if m["check"].is_string() => said.or(Some(Scope::All)),
        _ => Some(Scope::All),
    }
}

/// What [`make_backup`] made.
struct Made {
    /// Files unpacked.
    n: usize,
    /// Files whose names were too long for this drive.
    shortened: usize,
    /// Files that did not match the archive's checksums.
    mismatched: usize,
    /// Files the archive's checksums list that it did not hold.
    missing: usize,
    /// The recovery key and how far the mark was trusted; None for a backup with no password.
    sealed: Option<(Recovery, Marked)>,
}

/// Unpacks the archive into the empty folder `staging`, with its lists as the files are there. A
/// backup that had a password gets the archive's again, before its first file: each file its mark
/// claims was protected is sealed as it is unpacked, so no plain copy of it reaches the drive.
/// Once everything is unpacked the mark's check says whether the mark belongs to this archive;
/// when it does not, whatever is still plain is sealed too.
fn make_backup<R: Read + io::Seek>(
    a: &mut zip::ZipArchive<R>,
    survey: &Survey,
    staging: &Path,
    password: Option<&str>,
    say: &dyn Fn(String),
    stop: &dyn Fn() -> bool,
) -> Result<Made, String> {
    let password = password.filter(|p| !p.is_empty());
    let pw = password.unwrap_or_default().as_bytes();
    let mark = read_mark(a, survey, pw)?;
    let claimed = password
        .and_then(|p| claimed_scope(mark.as_ref(), survey.encrypted).map(|scope| (p, scope)));
    let seal = match claimed {
        Some((p, scope)) => {
            set_password(staging, p, scope)?;
            Some((key(staging).ok_or(JobError::Locked)?, scope))
        }
        None => None,
    };
    let shorter = shorter_names(&survey.names);
    let placing = Placing {
        folder: staging,
        shorter: &shorter,
        seal: seal.as_ref().map(|(key, scope)| (key, *scope)),
    };
    let files = unpack(a, survey, &placing, pw, say, stop)?;
    // Only files: a folder entry is not unpacked by itself.
    let moved: Vec<(&BackupRel, &BackupRel)> = shorter
        .iter()
        .filter(|(_, to)| files.contains_key(&staging.at(to)))
        .filter_map(|(&i, to)| Some((survey.names.get(i)?, to)))
        .collect();
    let (mismatched, missing) = list_unpacked(staging, &files, &moved)?;
    if seal.is_some() {
        // The lists that needed no change are still the archive's, not signed yet.
        sign_lists(staging);
    }
    let mut made = Made {
        n: files.len(),
        shortened: moved.len(),
        mismatched,
        missing,
        sealed: None,
    };
    let Some(password) = password else {
        return Ok(made);
    };
    let marked = if survey.encrypted {
        let contents = files
            .iter()
            .map(|(at, file)| (rel(staging, at), file.own.clone()))
            .collect();
        check_mark(mark.as_ref(), password, &contents)
    } else {
        Marked::Trusted
    };
    match (marked, seal.map(|(_, scope)| scope)) {
        // Saved from a backup with no password.
        (Marked::Trusted, None) => return Ok(made),
        // All it protects was sealed as it was unpacked.
        (Marked::Trusted, Some(_)) | (_, Some(Scope::All)) => {}
        // Anyone can put in the mark of another archive: leaving the backup open, or less
        // protected, would undo its password quietly.
        (_, Some(Scope::Data)) => {
            set_scope(staging, Scope::All)?;
            seal_rest(staging, say, stop)?;
        }
        (_, None) => {
            set_password(staging, password, Scope::All)?;
            seal_rest(staging, say, stop)?;
        }
    }
    made.sealed = Some((make_recovery(staging), marked));
    Ok(made)
}

/// Seals the files of the unpacked backup in `staging` that its password protects and that are
/// still plain, as after a mark that proved false.
fn seal_rest(staging: &Path, say: &dyn Fn(String), stop: &dyn Fn() -> bool) -> Result<(), String> {
    let sealed = protect_until(
        staging,
        &|m| {
            if let Msg::Progress { done, total, now } = m {
                say(format!(
                    "Protecting {} of {}: {now}",
                    count(done + 1),
                    files(total)
                ));
            }
        },
        stop,
    );
    // The unpack is thrown away on Stop, so the words about finishing it later do not apply.
    if stop() {
        return Err(STOPPED_OPEN.into());
    }
    sealed.map(drop)
}

/// How many files are sealed at once ([`crate::job::par_map`]'s most threads), each beside its
/// plain copy until it is whole.
const SEALED_AT_ONCE: u64 = 4;

/// Free room an unpack needs: its files, the room every job leaves Windows ([`disk::SPARE`]),
/// and for an archive with a password, room to seal its biggest files again side by side, as
/// when its mark proves false once everything is unpacked.
fn room_needed(survey: &Survey) -> u64 {
    let again = match survey.encrypted {
        true => SEALED_AT_ONCE.saturating_mul(crypt::sealed_len(survey.largest)),
        false => 0,
    };
    survey
        .unpacked
        .saturating_add(disk::SPARE)
        .saturating_add(again)
}

/// Removes unpacks that a crash or a power cut cut short in the backups folder `dest`: staging
/// folders whose run has ended. Their files may be plain copies of protected ones, so they go
/// at the app's start, not only before the next unpack.
pub fn remove_stale_unpacks(dest: &Path) {
    remove_stale_unpacks_at(dest, SystemTime::now());
}

/// After this long untouched, an unpack folder counts as left by a run that ended, on any
/// computer: one on a shared drive may belong to another computer, whose process numbers mean
/// nothing here.
const UNPACK_KEPT: Duration = Duration::from_secs(24 * 60 * 60);

/// [`remove_stale_unpacks`] as at `now`. An unpack of this computer goes once its process has
/// ended; any unpack goes once it was untouched for [`UNPACK_KEPT`].
fn remove_stale_unpacks_at(dest: &Path, now: SystemTime) {
    let (me, here) = (std::process::id(), this_computer());
    for entry in fs::read_dir(dest).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some((pid, computer)) = is_staging(&name).then(|| unpack_owner(&name)).flatten() else {
            continue;
        };
        let mine = computer.is_some_and(|c| c.eq_ignore_ascii_case(&here));
        let ended_here = mine && pid != me && !process_alive(pid);
        let untouched = entry
            .metadata()
            .and_then(|m| m.modified())
            .is_ok_and(|t| now.duration_since(t).is_ok_and(|age| age > UNPACK_KEPT));
        if (ended_here || untouched) && entry.file_type().is_ok_and(|t| t.is_dir()) {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

/// The process and computer that reserved an unpack folder, from its name. An older app's
/// folder names no computer.
fn unpack_owner(name: &str) -> Option<(u32, Option<String>)> {
    let (pid, rest) = name.strip_prefix(STAGING_PREFIX)?.split_once(UNPACKING)?;
    let computer = rest
        .split_once(ON)
        .and_then(|(_, c)| c.split('.').next())
        .map(str::to_string);
    Some((pid.parse().ok()?, computer))
}

/// Marks a staging folder that holds an archive being unpacked.
const UNPACKING: &str = "-open-";

/// Comes before the computer's name in an unpack folder's name.
const ON: &str = "-on-";

/// This computer's name as it can be part of a folder name: its letters and digits.
fn this_computer() -> String {
    disk::computer_name()
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect()
}

/// The unpack folder in `dest` of process `pid` on this computer, with `id` to tell it apart.
fn unpack_path(dest: &Path, pid: u32, id: &str) -> PathBuf {
    disk::staging_path(
        dest,
        &format!("{pid}{UNPACKING}{id}{ON}{}", this_computer()),
    )
}

/// The name of that folder.
#[cfg(test)]
fn unpack_name(pid: u32, id: &str) -> String {
    unpack_path(Path::new(""), pid, id)
        .to_string_lossy()
        .into_owned()
}

/// Reserves a new, empty staging folder in `dest` for an unpack. Off Windows it is for this user
/// alone, as every backup folder is: it becomes the backup.
fn reserve_unpack_folder(dest: &Path) -> io::Result<PathBuf> {
    fs::create_dir_all(dest)?;
    for _ in 0..16 {
        let id = hex(&crypt::random::<8>());
        let at = unpack_path(dest, std::process::id(), &id);
        match own_folder(&at) {
            Ok(()) => return Ok(at),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "Could not reserve a unique folder",
    ))
}

/// Makes the folder `at`, which must not be there yet: off Windows for this user alone, where
/// the drive keeps who may read what.
fn own_folder(at: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        fs::DirBuilder::new().mode(0o700).create(at)?;
        let mode = fs::metadata(at)?.permissions().mode();
        if mode & 0o077 != 0 {
            let _ = fs::set_permissions(at, fs::Permissions::from_mode(mode & 0o700));
        }
        Ok(())
    }
    #[cfg(not(unix))]
    fs::create_dir(at)
}

/// Renames the whole unpack to `stem`, or "stem (2)" and so on when that name is taken.
fn move_into_place(staging: &Path, dest: &Path, stem: &str) -> io::Result<PathBuf> {
    let named = |name: &str| {
        BackupRel::new(name).map(|n| dest.at(&n)).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{name} cannot be the name of a backup folder"),
            )
        })
    };
    for k in 1..1000 {
        let folder = if k == 1 {
            named(stem)?
        } else {
            named(&format!("{stem} ({k})"))?
        };
        if fs::symlink_metadata(&folder).is_ok() {
            continue;
        }
        // On the same drive, a folder rename is all or nothing.
        match crate::disk::rename_patiently(staging, &folder) {
            Ok(()) => return Ok(folder),
            // Another program took the name in the meantime.
            Err(_) if fs::symlink_metadata(&folder).is_ok() => {}
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "Every name for it is taken",
    ))
}

/// The most bytes one part of an unpacked name may have. Drives Linux keeps its files on take
/// names of at most 255 bytes, and a sealed copy adds `.pbenc`. A zip made on Windows may hold
/// longer ones: Windows counts a letter of Hindi or Chinese as one, where Linux counts three.
/// Windows names are left as they are.
const PART_MOST: Option<usize> = if cfg!(target_os = "linux") {
    Some(255 - 1 - crypt::EXT.len())
} else {
    None
};

/// The entries of `names`, by their place there, whose name has a part too long for this
/// drive, each with the shorter name it is unpacked under: each long part cut as a backup made
/// here cuts it, and a file whose shorter name another entry has gets " (2)" and so on.
fn shorter_names(names: &[BackupRel]) -> BTreeMap<usize, BackupRel> {
    let long = |part: &str| PART_MOST.is_some_and(|most| part.len() > most);
    let mut out = BTreeMap::new();
    if !names.iter().any(|n| n.split('/').any(long)) {
        return out;
    }
    let mut taken: HashSet<String> = names.iter().map(|n| disk::fold_case(n)).collect();
    for (i, name) in names.iter().enumerate() {
        if !name.split('/').any(long) {
            continue;
        }
        let parts: Vec<String> = name
            .split('/')
            .map(|p| if long(p) { safe_name(p) } else { p.to_string() })
            .collect();
        let (last, dirs) = parts
            .split_last()
            .map_or(("", &[][..]), |(l, d)| (l.as_str(), d));
        let short = (1..1000)
            .filter_map(|n| {
                let last = match (n, last.rsplit_once('.')) {
                    (1, _) => last.to_string(),
                    (_, Some((stem, ext))) if !stem.is_empty() => format!("{stem} ({n}).{ext}"),
                    _ => format!("{last} ({n})"),
                };
                BackupRel::new(&[dirs, &[last]].concat().join("/"))
            })
            .find(|r| taken.insert(disk::fold_case(r)));
        if let Some(short) = short {
            out.insert(i, short);
        }
    }
    out
}

/// Keeps the phone names of the files unpacked under shorter names, `moved` from their name in
/// the archive to the one they have: in `renamed.txt` for a phone file, in the list of an SD
/// card saved over File transfer for one of those, so a restore puts each back as it was.
fn keep_names(folder: &Path, moved: &[(&BackupRel, &BackupRel)]) -> Result<(), String> {
    let cannot = |e: io::Error| format!("Cannot save the list of renamed files: {e}");
    let mut renamed = load_renamed(folder).map_err(cannot)?;
    let mut cards = load_names_counted(folder, CARD_NAMES).map_err(cannot)?.0;
    let plain =
        |r: &BackupRel| BackupRel::new(&plain_path(Path::new(r.as_str())).to_string_lossy());
    for (was, now) in moved {
        let (Some(was), Some(now)) = (plain(was), plain(now)) else {
            continue;
        };
        let (top, inner) = was.split_once('/').unwrap_or_default();
        let phone = match top {
            "files" => Some(format!("/sdcard/{inner}")),
            _ => top
                .strip_prefix("sdcard_")
                .map(|card| format!("/storage/{card}/{inner}")),
        };
        if let Some(phone) = renamed.remove(&was).or(phone) {
            renamed.insert(now, phone);
        } else if top.starts_with("storage_") {
            let real = cards.remove(&was).unwrap_or_else(|| was.to_string());
            cards.insert(now, real);
        }
    }
    save_names(folder, RENAMED, &renamed).map_err(cannot)?;
    save_names(folder, CARD_NAMES, &cards).map_err(cannot)
}

/// A file as [`unpack`] wrote it.
struct UnpackedFile {
    /// Where its copy is: its own place, or that of its sealed copy.
    at: PathBuf,
    /// The SHA-256 of its own bytes, as the archive's lists give it.
    own: String,
    /// The SHA-256 of its copy, as the backup lists it.
    sum: String,
}

/// Where [`unpack`] puts each file, and how.
struct Placing<'a> {
    /// The unfinished folder they go in.
    folder: &'a Path,
    /// The shorter names some get ([`shorter_names`]).
    shorter: &'a BTreeMap<usize, BackupRel>,
    /// The key of that folder's password, and what it protects.
    seal: Option<(&'a crypt::Key, Scope)>,
}

/// Opens entry `i` of the archive, with its password when it has one.
fn open_entry<'a, R: Read + io::Seek>(
    a: &'a mut zip::ZipArchive<R>,
    i: usize,
    encrypted: bool,
    pw: &[u8],
) -> Result<zip::read::ZipFile<'a, R>, String> {
    if encrypted {
        a.by_index_decrypt(i, pw)
    } else {
        a.by_index(i)
    }
    .map_err(|e| match e {
        zip::result::ZipError::InvalidPassword if encrypted => {
            "That password does not open this archive.".to_string()
        }
        _ => DAMAGED_OR_UNKNOWN.to_string(),
    })
}

/// The archive's mark, wherever in it it is: read before anything is unpacked, as it says what
/// is sealed on the way. None when it has none.
fn read_mark<R: Read + io::Seek>(
    a: &mut zip::ZipArchive<R>,
    survey: &Survey,
    pw: &[u8],
) -> Result<Option<serde_json::Value>, String> {
    let mut mark = None;
    for (i, name) in survey.names.iter().enumerate() {
        if !is_named(name, &[MARK]) {
            continue;
        }
        let f = open_entry(a, i, survey.encrypted, pw)?;
        if f.is_dir() {
            continue;
        }
        // A few hundred bytes when this app wrote it: a damaged archive must not make it fill
        // this computer's memory.
        let mut text = String::new();
        f.take(MAX_MARK + 1)
            .read_to_string(&mut text)
            .map_err(|_| match survey.encrypted {
                true => "That password does not open this archive, or it is damaged.",
                false => DAMAGED_OR_UNKNOWN,
            })?;
        if text.len() as u64 > MAX_MARK {
            return Err("This archive is damaged.".into());
        }
        mark = Some(
            serde_json::from_str::<serde_json::Value>(&text)
                .map_err(|_| "This archive is damaged.".to_string())?,
        );
    }
    Ok(mark)
}

/// Writes every entry into the unfinished folder of `placing`, which is unfinished until it takes
/// its real name: each file under its own name, or sealed under that of its sealed copy. They are
/// flushed to the drive in batches, the last before this returns. Gives each file by the place of
/// its own name.
fn unpack<R: Read + io::Seek>(
    a: &mut zip::ZipArchive<R>,
    survey: &Survey,
    placing: &Placing<'_>,
    pw: &[u8],
    say: &dyn Fn(String),
    stop: &dyn Fn() -> bool,
) -> Result<HashMap<PathBuf, UnpackedFile>, String> {
    let not_flushed =
        |(at, e): (PathBuf, io::Error)| format!("Cannot unpack {}: {e}", rel(placing.folder, &at));
    let mut unpacked = HashMap::new();
    let mut unfinished = Unfinished::new(placing.folder);
    for i in 0..a.len() {
        if stop() {
            return Err(STOPPED_OPEN.into());
        }
        let mut f = open_entry(a, i, survey.encrypted, pw)?;
        // The survey read every entry's name as a place in the backup, in the same order.
        let name = survey
            .names
            .get(i)
            .ok_or_else(|| "This archive is damaged.".to_string())?;
        if f.is_dir() {
            continue;
        }
        let name_s = name.as_str();
        // A password file is never taken from an archive: the backup gets its own, and with
        // it signatures of its own. The mark was read already.
        if is_named(name_s, &[LOCK, LOCK_COPY, SIGNED_LISTS, MARK]) {
            continue;
        }
        say(format!(
            "Unpacking {} of {}: {name_s}",
            count(i + 1),
            count(survey.names.len())
        ));
        let named = placing.shorter.get(&i).unwrap_or(name);
        let to = placing.folder.at(named);
        let at = match placing.seal {
            // Sealed by some other backup, whose key is not here.
            Some(_) if named.ends_with(&format!(".{}", crypt::EXT)) => {
                return Err(sealed_without_lock());
            }
            Some((_, scope)) if protects(scope, named) => crypt::sealed_path(&to),
            _ => to.clone(),
        };
        if let Some(dir) = to.parent() {
            fs::create_dir_all(dir).map_err(|e| format!("Cannot create {}: {e}", dir.display()))?;
        }
        let when = entry_time(&f);
        // No entry may give more than it declares: the free space was checked against those
        // sizes, so a crafted archive cannot fill the drive.
        let declared = f.size();
        let mut too_big = false;
        let seal = seal_for(placing.seal.map(|(key, _)| key), &at);
        // Under its own name, with no rename: the whole folder is unfinished until it takes its
        // name. Each file is still flushed before that, in batches.
        let written = unfinished.write(&at, |file| -> io::Result<Sums> {
            let to_file = BufWriter::with_capacity(WRITE_BUFFER, &mut *file);
            let mut out = Incoming::new(to_file, seal, true)?;
            let mut capped = (&mut f).take(declared.saturating_add(1));
            // AES archives are checked at the end of each file, so a wrong byte fails here.
            // The zip crate also stops at the declared size; the cap holds whatever it does.
            copy_until_stopped(&mut capped, &mut out, stop).inspect_err(|e| {
                too_big = e.to_string() == ZIP_TOO_BIG;
            })?;
            if capped.limit() == 0 {
                too_big = true;
                return Err(io::Error::from(io::ErrorKind::InvalidData));
            }
            // All of it came and passed: only now does a sealed copy get its end.
            let (mut to_file, sums) = out.finish()?;
            to_file.flush()?;
            drop(to_file);
            if let Some(t) = when {
                file.set_modified(UNIX_EPOCH + Duration::from_secs(t))?;
            }
            Ok(sums)
        });
        match written {
            Ok(Sums { own, sum }) => {
                let own = own.unwrap_or_else(|| sum.clone());
                unpacked.insert(to, UnpackedFile { at, own, sum });
            }
            Err(_) if stop() => return Err(STOPPED_OPEN.into()),
            Err(_) if too_big => return Err("This archive is damaged.".into()),
            Err(e) => {
                return Err(if survey.encrypted {
                    "That password does not open this archive, or it is damaged.".into()
                } else {
                    format!("Cannot unpack {name_s}: {e}")
                });
            }
        }
        unfinished.flush_when_full().map_err(not_flushed)?;
    }
    unfinished.flush().map_err(not_flushed)?;
    Ok(unpacked)
}

/// Sets the unpacked backup's lists: `checksums.sha256` keeps only the backup's own files
/// (older archives also listed reports and history, which change), and every run's lists
/// name the files as they are now, plain or sealed. A file whose bytes differ from the archive's
/// sum keeps that sum, so Verify lists it. Each list is saved once. Returns how many differed,
/// and how many the archive's checksums list that it did not hold.
fn list_unpacked(
    folder: &Path,
    unpacked: &HashMap<PathBuf, UnpackedFile>,
    moved: &[(&BackupRel, &BackupRel)],
) -> Result<(usize, usize), String> {
    let listed = load_sums(folder).map_err(|e| format!("Cannot read {e}"))?;
    // A file unpacked under a shorter name is listed under that name.
    let now: HashMap<&BackupRel, &BackupRel> = moved.iter().copied().collect();
    let own_files: BTreeMap<BackupRel, String> = listed
        .iter()
        .filter(|(path, _)| path.contains('/') && !path.starts_with("history/"))
        .map(|(p, s)| ((*now.get(p).unwrap_or(&p)).clone(), s.clone()))
        .collect();
    if !moved.is_empty() {
        keep_names(folder, moved)?;
    }
    let mut fresh: HashMap<PathBuf, String> = unpacked
        .values()
        .map(|f| (f.at.clone(), f.sum.clone()))
        .collect();
    let (mut mismatched, mut missing) = (0, 0);
    let mut kept = BTreeMap::new();
    for (path, sum) in own_files {
        let Some(file) = unpacked.get(&folder.at(&path)) else {
            missing += 1;
            kept.insert(path, sum);
            continue;
        };
        let to_list = if file.own == sum {
            file.sum.clone()
        } else {
            mismatched += 1;
            fresh.insert(file.at.clone(), sum.clone());
            sum
        };
        let named = BackupRel::new(&rel(folder, &file.at)).unwrap_or(path);
        kept.insert(named, to_list);
    }
    if kept != listed {
        write_sums(folder, &kept).map_err(|e| format!("Cannot save the checksums: {e}"))?;
    }
    relist(folder, &fresh)?;
    Ok((mismatched, missing))
}

/// "2026-11-10_143205" (UTC) as Unix seconds.
pub(super) fn secs_of(s: &str) -> Option<u64> {
    let num = |a: usize, b: usize| s.get(a..b)?.parse::<i64>().ok();
    let (y, m, d) = (num(0, 4)?, num(5, 7)?, num(8, 10)?);
    let (h, mi, se) = (num(11, 13)?, num(13, 15)?, num(15, 17)?);
    // Howard Hinnant's days-from-civil.
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    u64::try_from(days * 86_400 + h * 3600 + mi * 60 + se).ok()
}

/// For the fuzz targets in fuzz/: opens any bytes as an archive, as [`open_archive`] does until
/// it seals the files again. Each file must get a place of its own, inside the folder.
#[cfg(feature = "fuzzing")]
pub fn fuzz_zip(data: &[u8]) {
    let Ok(Ok(())) = directory_fits(&mut io::Cursor::new(data)) else {
        return;
    };
    let Ok(mut a) = zip::ZipArchive::new(io::Cursor::new(data)) else {
        return;
    };
    let Ok(found) = survey(&mut a) else {
        return;
    };
    let Ok(folder) = reserve_unpack_folder(&std::env::temp_dir()) else {
        return;
    };
    let placing = Placing {
        folder: &folder,
        shorter: &BTreeMap::new(),
        seal: None,
    };
    let made = read_mark(&mut a, &found, b"password")
        .and_then(|_| unpack(&mut a, &found, &placing, b"password", &|_| {}, &|| false));
    if let Ok(unpacked) = made {
        let places: std::collections::HashSet<String> = unpacked
            .keys()
            .map(|at| disk::fold_case(&at.to_string_lossy()))
            .collect();
        assert_eq!(places.len(), unpacked.len(), "two files in one place");
        for at in unpacked.keys() {
            let inside = at.strip_prefix(&folder).is_ok_and(|rel| {
                let mut parts = rel.components().peekable();
                parts.peek().is_some()
                    && parts.all(|p| matches!(p, std::path::Component::Normal(_)))
            });
            assert!(inside, "{} is outside its folder", at.display());
        }
        let _ = list_unpacked(&folder, &unpacked, &[]);
    }
    let _ = fs::remove_dir_all(&folder);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disk::{odd, same_on_windows};
    use crate::library::survey::entry_rel;
    use proptest::prelude::*;

    /// A zip in memory with an empty file, or a folder, at each name as it is given.
    fn zip_of(names: &[(String, bool)]) -> zip::ZipArchive<io::Cursor<Vec<u8>>> {
        let mut zip = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
        let plain = zip::write::SimpleFileOptions::default();
        for (name, folder) in names {
            // The very same name twice is refused by the zip library already.
            let _ = if *folder {
                zip.add_directory(name.as_str(), plain)
            } else {
                zip.start_file(name.as_str(), plain)
            };
        }
        zip.finish_into_readable().unwrap()
    }

    /// What an archive holds is turned down, or lands strictly inside the folder it is opened
    /// into, with no two files in one place and none where another needs a folder.
    fn an_accepted_archive_lands_inside(names: &[(String, bool)]) -> Result<(), TestCaseError> {
        let mut zip = zip_of(names);
        let Ok(found) = survey(&mut zip) else {
            return Ok(());
        };
        let root = Path::new(if cfg!(windows) { r"C:\b" } else { "/b" });
        let mut places = Vec::new();
        for (i, rel) in found.names.iter().enumerate() {
            let at = root.at(rel);
            prop_assert_eq!(&std::path::absolute(&at).unwrap(), &at);
            prop_assert!(at.starts_with(root) && at != root, "{rel:?}");
            places.push((rel.as_str(), zip.by_index_raw(i).unwrap().is_dir()));
        }
        prop_assert_eq!(places.len(), zip.len());
        for (n, (a, a_folder)) in places.iter().enumerate() {
            for (m, (b, b_folder)) in places.iter().enumerate().filter(|(m, _)| *m != n) {
                let same = same_on_windows(a, b);
                prop_assert!(!same || (*a_folder && *b_folder), "{a:?} {n} and {b:?} {m}");
                let holds = b
                    .match_indices('/')
                    .any(|(at, _)| same_on_windows(&b[..at], a));
                prop_assert!(!holds || *a_folder, "{a:?} is a file and {b:?} is in it");
            }
        }
        Ok(())
    }

    /// An archive of files with names this app gives is never turned down, so the rule above
    /// is not kept by refusing everything.
    fn a_clean_archive_is_accepted(files: &[String]) -> Result<(), TestCaseError> {
        let names: Vec<(String, bool)> = files
            .iter()
            .enumerate()
            .map(|(n, name)| (format!("files/{n}/{}", safe_name(name)), false))
            .filter(|(name, _)| !is_staging(name.rsplit('/').next().unwrap()))
            .collect();
        let found = survey(&mut zip_of(&names)).map_err(TestCaseError::fail)?;
        prop_assert_eq!(found.names.len(), names.len());
        Ok(())
    }

    /// Entries of an archive: odd names and folders, with parts shared often enough to clash.
    fn entries() -> impl Strategy<Value = Vec<(String, bool)>> {
        let part = prop_oneof![
            6 => proptest::sample::select(["a", "A", "b", "é", "É", "σ", "Σ", "ς"].as_slice())
                .prop_map(String::from),
            1 => odd::name(),
        ];
        let name = prop_oneof![
            6 => proptest::collection::vec(part, 1..4).prop_map(|parts| parts.join("/")),
            1 => odd::any_path(),
        ];
        proptest::collection::vec((name, proptest::bool::weighted(0.2)), 1..6)
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1_000))]
        #[test]
        fn an_archive_opens_strictly_inside_its_folder_or_not_at_all(
            entries in entries(),
            files in proptest::collection::vec(odd::name(), 0..4),
        ) {
            an_accepted_archive_lands_inside(&entries)?;
            a_clean_archive_is_accepted(&files)?;
        }
    }

    mod many {
        use super::*;

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(100_000))]
            #[test]
            #[ignore = "100,000 cases: run with cargo full"]
            fn an_archive_opens_strictly_inside_its_folder_or_not_at_all(
                entries in entries(),
                files in proptest::collection::vec(odd::name(), 0..4),
            ) {
                an_accepted_archive_lands_inside(&entries)?;
                a_clean_archive_is_accepted(&files)?;
            }
        }
    }
    use crate::backup::{REPORT, update_sums, verify};
    use crate::password::{forget, lock_of, protect, unlock};
    use crate::store::read_text;

    fn backup(root: &Path) {
        fs::create_dir_all(root.join("files/DCIM")).unwrap();
        fs::create_dir_all(root.join("data")).unwrap();
        fs::write(root.join("files/DCIM/a.jpg"), "photo").unwrap();
        fs::write(root.join("data/sms.txt"), "Row: 0 body=hello\n").unwrap();
        fs::write(root.join(REPORT), "report").unwrap();
        let all = [root.join("files/DCIM/a.jpg"), root.join("data/sms.txt")];
        update_sums(root, &all, &all, &|_| {}).unwrap();
    }

    fn zip_with(path: &Path, entries: &[(&str, Option<&str>)]) {
        let mut w = zip::ZipWriter::new(fs::File::create(path).unwrap());
        for (name, pw) in entries {
            let mut opts = zip::write::SimpleFileOptions::default();
            if let Some(pw) = pw {
                opts = opts.with_aes_encryption(zip::AesMode::Aes256, pw);
            }
            w.start_file(*name, opts).unwrap();
            w.write_all(b"x").unwrap();
        }
        w.finish().unwrap();
    }

    #[test]
    fn times_round_trip() {
        assert_eq!(secs_of(&stamp(1_794_407_525)), Some(1_794_407_525));
        assert_eq!(secs_of("1970-01-01_000000"), Some(0));
        let t = zip_time(1_794_407_525);
        assert_eq!((t.year(), t.month(), t.day(), t.hour()), (2026, 11, 11, 14));
    }

    #[test]
    fn two_greek_names_windows_takes_for_one_are_refused() {
        let out = tempfile::tempdir().unwrap();
        let at = out.path().join("twice.zip");
        let mut zip = zip::ZipWriter::new(fs::File::create(&at).unwrap());
        for name in ["files/ΟΔΟΣ", "files/οδοσ"] {
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
        }
        zip.finish().unwrap();

        let Err(said) = open_archive(&at, out.path(), None, &|_| {}, &|| false) else {
            panic!("the archive was opened");
        };

        assert_eq!(
            said,
            "This archive holds files/οδοσ twice, so it was not opened."
        );
    }

    #[test]
    fn file_times_come_back_to_the_second() {
        let (root, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        backup(root.path());
        let odd = UNIX_EPOCH + Duration::from_secs(1_700_000_001);
        fs::File::options()
            .write(true)
            .open(root.path().join("files/DCIM/a.jpg"))
            .unwrap()
            .set_modified(odd)
            .unwrap();
        let zip = out.path().join("Pixel.zip");

        save_archive(root.path(), &zip, None, &|_| {}, &|| false).unwrap();
        let opened = open_archive(&zip, out.path(), None, &|_| {}, &|| false).unwrap();

        let back = fs::metadata(opened.folder.join("files/DCIM/a.jpg")).unwrap();
        assert_eq!(back.modified().unwrap(), odd);
    }

    #[test]
    fn a_file_time_after_2038_is_not_written_as_one_before_1970() {
        let (root, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        backup(root.path());
        // 2040, to an even second: the basic zip time has 2-second steps.
        let late = UNIX_EPOCH + Duration::from_secs(2_208_988_800);
        fs::File::options()
            .write(true)
            .open(root.path().join("files/DCIM/a.jpg"))
            .unwrap()
            .set_modified(late)
            .unwrap();
        let zip = out.path().join("Pixel.zip");

        save_archive(root.path(), &zip, None, &|_| {}, &|| false).unwrap();

        let mut archive = zip::ZipArchive::new(fs::File::open(&zip).unwrap()).unwrap();
        let entry = archive.by_name("files/DCIM/a.jpg").unwrap();
        let fields = entry.extra_data_fields().count();
        assert_eq!(entry_time(&entry), Some(2_208_988_800));
        assert_eq!(fields, 0);
    }

    #[test]
    fn plain_archive_round_trips_into_a_new_backup() {
        let (root, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        backup(root.path());
        let zip = out.path().join("Pixel.zip");
        let said = save_archive(root.path(), &zip, None, &|_| {}, &|| false).unwrap();
        assert!(said.starts_with("Saved 3 files"), "{said}");
        assert!(!archive_has_password(&zip).unwrap());
        let opened = open_archive(&zip, out.path(), None, &|_| {}, &|| false).unwrap();
        assert_eq!(opened.folder, out.path().join("Pixel"));
        assert!(opened.recovery.is_none());
        assert_eq!(
            fs::read_to_string(out.path().join("Pixel/files/DCIM/a.jpg")).unwrap(),
            "photo"
        );
        assert!(verify(&opened.folder, &|_| {}).is_ok());
        assert!(!out.path().join("Pixel").join(MARK).exists());
        // A second copy gets its own folder.
        let again = open_archive(&zip, out.path(), None, &|_| {}, &|| false).unwrap();
        assert_eq!(again.folder, out.path().join("Pixel (2)"));
    }

    #[test]
    fn hidden_and_part_files_go_into_the_archive_and_come_back() {
        let (root, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        backup(root.path());
        fs::create_dir_all(root.path().join("files/.hidden")).unwrap();
        fs::write(root.path().join("files/.hidden/a.jpg"), "hidden").unwrap();
        fs::write(root.path().join("files/b.part"), "partial").unwrap();
        fs::write(root.path().join("files/.phone-backup-1-0.part"), "ours").unwrap();
        let zip = out.path().join("Pixel.zip");

        let said = save_archive(root.path(), &zip, None, &|_| {}, &|| false).unwrap();
        let opened = open_archive(&zip, out.path(), None, &|_| {}, &|| false).unwrap();

        assert!(said.starts_with("Saved 5 files"), "{said}");
        let read = |p: &str| fs::read_to_string(opened.folder.join(p)).unwrap();
        assert_eq!(read("files/.hidden/a.jpg"), "hidden");
        assert_eq!(read("files/b.part"), "partial");
        assert!(!opened.folder.join("files/.phone-backup-1-0.part").exists());
    }

    #[test]
    fn a_damaged_plain_file_keeps_its_old_checksum_in_the_archive() {
        let (root, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        backup(root.path());
        let old = load_sums(root.path()).unwrap()["files/DCIM/a.jpg"].clone();
        fs::write(root.path().join("files/DCIM/a.jpg"), "phot0").unwrap();
        let zip = out.path().join("Pixel.zip");

        let said = save_archive(root.path(), &zip, None, &|_| {}, &|| false).unwrap();

        assert!(
            said.contains("1 file had changed since it was backed up; the archive keeps its old checksum, so Verify will list it."),
            "{said}"
        );
        let mut text = String::new();
        open_zip(&zip)
            .unwrap()
            .by_name(CHECKSUMS)
            .unwrap()
            .read_to_string(&mut text)
            .unwrap();
        assert!(text.contains(&format!("{old}  files/DCIM/a.jpg")), "{text}");
    }

    #[test]
    fn a_file_damaged_before_it_was_sealed_keeps_its_old_checksum_in_the_archive() {
        let (root, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (root, out) = (root.path(), out.path());
        backup(root);
        let old = load_sums(root).unwrap()["data/sms.txt"].clone();
        fs::write(root.join("data/sms.txt"), "Row: 0 body=hellO\n").unwrap();
        set_password(root, "backup pw", Scope::Data).unwrap();
        let protected = protect(root, &|_| {}).unwrap();
        assert!(protected.contains("data/sms.txt"), "{protected}");
        let zip = out.join("Locked.zip");

        let said = save_archive(root, &zip, Some("zip pw"), &|_| {}, &|| false).unwrap();
        let opened = open_archive(&zip, out, Some("zip pw"), &|_| {}, &|| false).unwrap();

        assert!(
            said.contains("1 file had changed since it was backed up"),
            "{said}"
        );
        let mut text = String::new();
        open_zip(&zip)
            .unwrap()
            .by_name_decrypt(CHECKSUMS, b"zip pw")
            .unwrap()
            .read_to_string(&mut text)
            .unwrap();
        assert!(text.contains(&format!("{old}  data/sms.txt")), "{text}");
        // The damage still shows after the archive is opened again.
        let checked = verify(&opened.folder, &|_| {}).unwrap_err();
        assert!(checked.contains("sms.txt"), "{checked}");
        forget(&opened.folder);
        forget(root);
    }

    #[test]
    fn an_opened_archive_still_verifies_after_its_reports_change() {
        let (root, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        backup(root.path());
        let zip = out.path().join("Pixel.zip");
        save_archive(root.path(), &zip, None, &|_| {}, &|| false).unwrap();
        let opened = open_archive(&zip, out.path(), None, &|_| {}, &|| false).unwrap();

        fs::write(opened.folder.join(REPORT), "the next backup's report").unwrap();

        assert!(verify(&opened.folder, &|_| {}).is_ok());
    }

    #[test]
    fn protected_backup_archives_with_a_password_and_comes_back_protected() {
        let (root, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (root, out) = (root.path(), out.path());
        backup(root);
        set_password(root, "backup pw", Scope::Data).unwrap();
        protect(root, &|_| {}).unwrap();
        let zip = out.join("Locked.zip");
        assert!(save_archive(root, &zip, None, &|_| {}, &|| false).is_err());
        assert!(!zip.exists());
        // Stopping leaves no file.
        assert!(save_archive(root, &zip, Some("zip pw"), &|_| {}, &|| true).is_err());
        assert_eq!(fs::read_dir(out).unwrap().count(), 0);
        save_archive(root, &zip, Some("zip pw"), &|_| {}, &|| false).unwrap();
        assert!(archive_has_password(&zip).unwrap());

        // Inside, the files are plain and encrypted by the zip's own AES. The signatures of
        // the backup's lists are its own, like its password file, and stay behind.
        let mut a = open_zip(&zip).unwrap();
        assert!(root.join(SIGNED_LISTS).exists());
        assert!(a.by_name_decrypt(SIGNED_LISTS, b"zip pw").is_err());
        let mut text = String::new();
        a.by_name_decrypt("data/sms.txt", b"zip pw")
            .unwrap()
            .read_to_string(&mut text)
            .unwrap();
        assert_eq!(text, "Row: 0 body=hello\n");
        assert!(a.by_name_decrypt("data/sms.txt", b"wrong").is_err());

        assert!(open_archive(&zip, out, None, &|_| {}, &|| false).is_err());
        assert!(open_archive(&zip, out, Some("wrong"), &|_| {}, &|| false).is_err());
        assert!(!out.join("Locked").exists());
        let opened = open_archive(&zip, out, Some("zip pw"), &|_| {}, &|| false).unwrap();
        assert!(opened.recovery.is_some());
        assert!(opened.folder.join("data/sms.txt.pbenc").exists());
        assert_eq!(
            *read_text(&opened.folder.join("data/sms.txt")).unwrap(),
            "Row: 0 body=hello\n"
        );
        assert!(verify(&opened.folder, &|_| {}).is_ok());
        forget(&opened.folder);
        unlock(&opened.folder, "zip pw").unwrap();
        forget(&opened.folder);
        forget(root);
    }

    #[test]
    fn stop_while_protecting_an_unpacked_backup_keeps_nothing() {
        let (root, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (root, dest) = (root.path(), tempfile::tempdir().unwrap());
        backup(root);
        set_password(root, "backup pw", Scope::Data).unwrap();
        protect(root, &|_| {}).unwrap();
        let zip = out.path().join("Locked.zip");
        save_archive(root, &zip, Some("zip pw"), &|_| {}, &|| false).unwrap();
        // The mark of another archive proves false, so the files it did not have sealed as they
        // were unpacked are sealed at the end.
        let other = tempfile::tempdir().unwrap();
        with_entry_from(&zip, &protected_zip(other.path(), Scope::Data), MARK);

        // Stop is pressed once the unpack has started protecting the rest.
        let sealing = std::cell::Cell::new(false);
        let say = |line: String| sealing.set(sealing.get() || line.starts_with("Protecting"));
        let err = open_archive(&zip, dest.path(), Some("zip pw"), &say, &|| sealing.get())
            .err()
            .unwrap();

        assert_eq!(err, STOPPED_OPEN);
        assert!(sealing.get());
        assert_eq!(fs::read_dir(dest.path()).unwrap().count(), 0);
        forget(root);
    }

    /// Stop pressed while a file is sealed as it is unpacked: nothing is kept.
    #[test]
    fn stop_while_files_are_sealed_as_they_are_unpacked_keeps_nothing() {
        let (zips, dest) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let zip = protected_zip(zips.path(), Scope::All);
        let begun = std::cell::Cell::new(0);
        let say = |line: String| begun.set(begun.get() + i32::from(line.starts_with("Unpacking")));

        let err = open_archive(&zip, dest.path(), Some("zip pw"), &say, &|| begun.get() > 1)
            .err()
            .unwrap();

        assert_eq!(err, STOPPED_OPEN);
        assert_eq!(fs::read_dir(dest.path()).unwrap().count(), 0);
    }

    /// A file of many sealed pieces comes back as it was, sealed as it is unpacked.
    #[test]
    fn a_big_file_sealed_as_it_is_unpacked_comes_back_byte_for_byte() {
        let (root, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (root, out) = (root.path(), out.path());
        backup(root);
        let big: Vec<u8> = (0..2_500_000u32).map(|i| (i * 7 / 3) as u8).collect();
        fs::write(root.join("files/DCIM/big.mp4"), &big).unwrap();
        set_password(root, "backup pw", Scope::All).unwrap();
        protect(root, &|_| {}).unwrap();
        let zip = out.join("Pixel.zip");
        save_archive(root, &zip, Some("zip pw"), &|_| {}, &|| false).unwrap();

        let opened = open_archive(&zip, out, Some("zip pw"), &|_| {}, &|| false).unwrap();

        let at = opened.folder.join("files/DCIM/big.mp4");
        assert!(!at.exists());
        assert!(*crate::store::read_file(&at).unwrap() == big);
        forget(&opened.folder);
        forget(root);
    }

    #[test]
    fn a_file_kept_both_plain_and_sealed_goes_in_once_in_the_form_in_use() {
        let (root, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (root, out) = (root.path(), out.path());
        backup(root);
        set_password(root, "backup pw", Scope::Data).unwrap();
        protect(root, &|_| {}).unwrap();
        // A stop part way through left the old plain copy beside the sealed one.
        fs::write(root.join("data/sms.txt"), "an older plain copy").unwrap();
        let zip = out.join("Pair.zip");

        save_archive(root, &zip, Some("zip pw"), &|_| {}, &|| false).unwrap();

        let mut text = String::new();
        open_zip(&zip)
            .unwrap()
            .by_name_decrypt("data/sms.txt", b"zip pw")
            .unwrap()
            .read_to_string(&mut text)
            .unwrap();
        assert_eq!(text, "Row: 0 body=hello\n");
        forget(root);

        // Without a password, the plain copy is the one in use.
        let plain = tempfile::tempdir().unwrap();
        let plain = plain.path();
        backup(plain);
        fs::write(plain.join("data/sms.txt.pbenc"), "left by an old password").unwrap();
        let list = archive_files(plain, false).unwrap();
        assert!(list.contains(&plain.join("data/sms.txt")));
        assert!(!list.contains(&plain.join("data/sms.txt.pbenc")));
    }

    #[test]
    fn an_unfinished_password_change_must_be_finished_before_archiving() {
        let (root, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        backup(root.path());
        set_password(root.path(), "pw", Scope::Data).unwrap();
        protect(root.path(), &|_| {}).unwrap();
        // A change that was stopped part way, as its password file records it.
        for name in [LOCK, LOCK_COPY] {
            let path = root.path().join(name);
            let text = fs::read_to_string(&path).unwrap();
            let stopped = text.replace("\"unfinished\": null", "\"unfinished\": \"protect\"");
            assert_ne!(stopped, text);
            fs::write(&path, stopped).unwrap();
        }
        let zip = out.path().join("Pixel.zip");

        let err = save_archive(root.path(), &zip, Some("pw"), &|_| {}, &|| false).unwrap_err();

        assert!(err.to_string().contains("not finished"), "{err}");
        assert!(!zip.exists());
        forget(root.path());
    }

    #[test]
    fn mixed_password_and_plain_entries_are_refused() {
        let out = tempfile::tempdir().unwrap();
        let zip = out.path().join("mixed.zip");
        zip_with(&zip, &[("files/a.jpg", Some("pw")), ("files/b.jpg", None)]);
        let err = open_archive(&zip, out.path(), Some("pw"), &|_| {}, &|| false)
            .err()
            .unwrap();
        assert!(err.contains("some do not"), "{err}");
    }

    #[test]
    fn names_windows_cannot_keep_are_refused() {
        let out = tempfile::tempdir().unwrap();
        for bad in [
            "files/a?b.jpg",
            "files/a|b.jpg",
            "files/CON.txt",
            "files/notes.",
            "files/x /a.jpg",
        ] {
            let zip = out.path().join("bad.zip");
            zip_with(&zip, &[("files/ok.jpg", None), (bad, None)]);
            let err = open_archive(&zip, out.path(), None, &|_| {}, &|| false)
                .err()
                .unwrap();
            assert!(
                err.contains(crate::library::survey::CANNOT_KEEP),
                "{bad}: {err}"
            );
        }
        assert!(entry_rel("sdcard_1234-AB/DCIM/IMG_1.jpg").is_some());
        assert!(entry_rel("history/2026-12-08_101010/files/a.txt.pbenc").is_some());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_name_too_long_for_a_linux_drive_is_unpacked_shorter_and_restores_as_it_was() {
        use sha2::Digest;
        let out = tempfile::tempdir().unwrap();
        // 304 bytes on Linux, 100 letters on Windows, which keeps names of up to 255.
        let long = format!("{}.jpg", "名".repeat(100));
        let zip = out.path().join("Pixel.zip");
        let mut w = zip::ZipWriter::new(fs::File::create(&zip).unwrap());
        let sums = format!(
            "{}  files/DCIM/{long}\n{}  files/a.jpg\n",
            hex(&sha2::Sha256::digest(b"long")),
            hex(&sha2::Sha256::digest(b"a")),
        );
        for (name, body) in [
            (format!("files/DCIM/{long}"), "long"),
            ("files/a.jpg".to_string(), "a"),
            (CHECKSUMS.to_string(), sums.as_str()),
        ] {
            w.start_file(name.as_str(), zip::write::SimpleFileOptions::default())
                .unwrap();
            w.write_all(body.as_bytes()).unwrap();
        }
        w.finish().unwrap();

        let opened = open_archive(&zip, out.path(), None, &|_| {}, &|| false).unwrap();

        assert!(
            opened
                .said
                .contains("1 file had names too long for this drive"),
            "{}",
            opened.said
        );
        let short: Vec<PathBuf> = fs::read_dir(opened.folder.join("files/DCIM"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        assert_eq!(short.len(), 1);
        assert!(
            PART_MOST.is_some_and(|most| short[0].file_name().unwrap().len() <= most),
            "{short:?}"
        );
        assert_eq!(fs::read_to_string(&short[0]).unwrap(), "long");
        assert!(verify(&opened.folder, &|_| {}).is_ok());
        let (jobs, _) = crate::restore::saved_files(&opened.folder, None).unwrap();
        let phone: Vec<&str> = jobs.iter().map(|j| j.remote.as_str()).collect();
        assert_eq!(
            phone,
            [
                "/sdcard/DCIM/".to_string() + &long,
                "/sdcard/a.jpg".to_string()
            ]
        );
    }

    #[test]
    fn a_file_and_a_folder_named_alike_are_refused() {
        let out = tempfile::tempdir().unwrap();
        let zip = out.path().join("case.zip");
        zip_with(
            &zip,
            &[("files/Photos/a.jpg", None), ("files/photos", None)],
        );
        let err = open_archive(&zip, out.path(), None, &|_| {}, &|| false)
            .err()
            .unwrap();
        assert!(err.contains("twice"), "{err}");

        // Two files in folders that differ only in case land in one folder: that is fine.
        let zip = out.path().join("merge.zip");
        zip_with(
            &zip,
            &[("files/Photos/a.jpg", None), ("files/photos/b.jpg", None)],
        );
        assert!(open_archive(&zip, out.path(), None, &|_| {}, &|| false).is_ok());
    }

    #[test]
    fn names_that_differ_only_in_case_are_refused() {
        let out = tempfile::tempdir().unwrap();
        let zip = out.path().join("case.zip");
        zip_with(&zip, &[("files/A.jpg", None), ("files/a.jpg", None)]);
        let err = open_archive(&zip, out.path(), None, &|_| {}, &|| false)
            .err()
            .unwrap();
        assert!(err.contains("twice"), "{err}");
    }

    #[test]
    fn entries_that_climb_out_refuse_the_archive() {
        let out = tempfile::tempdir().unwrap();
        let zip = out.path().join("odd.zip");
        zip_with(&zip, &[("files/a.jpg", None), ("../outside.txt", None)]);

        let err = open_archive(&zip, out.path(), None, &|_| {}, &|| false)
            .err()
            .unwrap();

        assert_eq!(
            err,
            "This archive holds a file named ../outside.txt that would land outside its folder, so it was not opened."
        );
        assert!(!out.path().join("outside.txt").exists());
        assert_eq!(left_beside_zip(out.path()), Vec::<String>::new());
    }

    #[test]
    fn password_files_in_an_archive_are_skipped() {
        let out = tempfile::tempdir().unwrap();
        let zip = out.path().join("odd.zip");
        zip_with(
            &zip,
            &[("files/a.jpg", None), (LOCK, None), (SIGNED_LISTS, None)],
        );
        let opened = open_archive(&zip, out.path(), None, &|_| {}, &|| false).unwrap();
        assert!(opened.folder.join("files/a.jpg").exists());
        assert!(!opened.folder.join(LOCK).exists());
        assert!(!opened.folder.join(SIGNED_LISTS).exists());
        assert!(!crate::password::has_password(&opened.folder));
    }

    #[test]
    fn password_files_and_the_marker_in_other_letter_case_are_not_unpacked() {
        let out = tempfile::tempdir().unwrap();
        let zip = out.path().join("odd.zip");
        zip_texts(
            &zip,
            &[
                ("files/a.jpg", "photo"),
                ("Encryption.JSON", "a lock from somewhere else"),
                ("ENCRYPTION.json.bak", "a lock from somewhere else"),
                (
                    "Phone-Backup-Archive.json",
                    r#"{"version": 1, "scope": "all"}"#,
                ),
            ],
        );

        let opened = open_archive(&zip, out.path(), None, &|_| {}, &|| false).unwrap();

        let mut names: Vec<String> = fs::read_dir(&opened.folder)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert!(
            !names
                .iter()
                .any(|n| n.to_lowercase().starts_with("encryption")),
            "{names:?}"
        );
        assert!(
            !names.iter().any(|n| n.eq_ignore_ascii_case(MARK)),
            "{names:?}"
        );
        assert!(!crate::password::has_password(&opened.folder));
    }

    #[test]
    fn password_file_names_with_letters_that_capitalize_to_plain_ones_are_caught() {
        // A dotless i and a long s are written I and S in capitals.
        assert!(is_named("encryptıon.json", &[LOCK]));
        assert!(is_named("encryption.jſon", &[LOCK_COPY, LOCK]));
        assert!(is_named("phone-backup-archıve.json", &[MARK]));
        assert!(is_named("ENCRYPTION.JSON.BAK", &[LOCK_COPY]));
        assert!(!is_named("encryption.json.bak", &[LOCK]));
        assert!(!is_named("encryption.jsonx", &[LOCK]));
    }

    /// Windows' own table of capitals: any letter it takes for one in these names, put in its
    /// place, still names the file.
    #[cfg(windows)]
    #[test]
    fn every_name_windows_takes_for_a_password_file_or_the_marker_is_caught() {
        let names = [LOCK, LOCK_COPY, MARK];
        let mut letters: Vec<char> = names.concat().chars().collect();
        letters.sort_unstable();
        letters.dedup();
        for c in (0x80..=0xffff).filter_map(char::from_u32) {
            for &l in &letters {
                if !same_on_windows(&c.to_string(), &l.to_string()) {
                    continue;
                }
                for name in names {
                    for (at, _) in name.match_indices(l) {
                        let odd = format!("{}{c}{}", &name[..at], &name[at + 1..]);
                        assert!(is_named(&odd, &[name]), "{odd:?} is {name} on Windows");
                    }
                }
            }
        }
    }

    #[test]
    fn stopping_an_unpack_removes_the_new_folder() {
        let (root, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        backup(root.path());
        let zip = out.path().join("Pixel.zip");
        save_archive(root.path(), &zip, None, &|_| {}, &|| false).unwrap();
        let err = open_archive(&zip, out.path(), None, &|_| {}, &|| true)
            .err()
            .unwrap();
        assert_eq!(err, STOPPED_OPEN);
        assert!(!out.path().join("Pixel").exists());
    }

    /// What is in `dir` besides the zip.
    fn left_beside_zip(dir: &Path) -> Vec<String> {
        fs::read_dir(dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| !n.ends_with(".zip"))
            .collect()
    }

    /// The unpacked backup in `folder` holds the files of [`backup`], each whole.
    fn assert_unpacked_whole(folder: &Path, at: &str) {
        let read = |p: &str| fs::read_to_string(folder.join(p)).unwrap();
        assert_eq!(read("files/DCIM/a.jpg"), "photo", "{at}");
        assert_eq!(read("data/sms.txt"), "Row: 0 body=hello\n", "{at}");
    }

    /// Each step of an unpack fails in turn, alone or with every step after it: the backup is
    /// then not there at all, and nothing is left beside the archive, or it is there whole.
    #[test]
    fn an_unpack_cut_off_at_any_step_leaves_no_backup_or_a_whole_one() {
        use crate::disk::{After, cut_off};
        let (root, zips) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        backup(root.path());
        let zip = zips.path().join("Pixel.zip");
        save_archive(root.path(), &zip, None, &|_| {}, &|| false).unwrap();
        for after in [After::Works, After::Fails] {
            for n in 0.. {
                let out = tempfile::tempdir().unwrap();
                let at = format!("step {n}, {after:?}");

                let (opened, cut) = cut_off(n, after, || {
                    open_archive(&zip, out.path(), None, &|_| {}, &|| false)
                });

                match opened {
                    Ok(opened) => assert_unpacked_whole(&opened.folder, &at),
                    Err(_) => assert_eq!(left_beside_zip(out.path()), Vec::<String>::new(), "{at}"),
                }
                if !cut {
                    assert!(n > 4, "only {n} steps");
                    break;
                }
            }
        }
    }

    /// How many files are in the unfinished folder of an unpack in `dir`.
    fn unpacked_so_far(dir: &Path) -> usize {
        fs::read_dir(dir)
            .unwrap()
            .flatten()
            .filter(|e| is_staging(&e.file_name().to_string_lossy()))
            .map(|e| walk(&e.path(), |_| false).files.len())
            .sum()
    }

    /// The files of `zip` that are there at each step of its unpack in `out`.
    fn files_at_each_step(zip: &Path, out: &Path) -> Vec<usize> {
        let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let (looked, at) = (std::rc::Rc::clone(&seen), out.to_path_buf());
        let look = move || looked.borrow_mut().push(unpacked_so_far(&at));
        let opened =
            crate::disk::at_each_step(look, || open_archive(zip, out, None, &|_| {}, &|| false));
        assert!(opened.is_ok());
        seen.take()
    }

    /// 200 files are made, then each is flushed, before the next is made: never one flushed
    /// alone before the next is there, nor more than 200 waiting.
    #[test]
    fn unpacked_files_are_flushed_in_batches_before_the_next_ones_are_made() {
        let (zips, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let zip = zips.path().join("Pixel.zip");
        let names: Vec<String> = (0..201).map(|n| format!("files/{n:03}.txt")).collect();
        let entries: Vec<_> = names.iter().map(|n| (n.as_str(), None)).collect();
        zip_with(&zip, &entries);

        let steps = files_at_each_step(&zip, out.path());

        let made = 0..200;
        let batch = made.chain(std::iter::repeat_n(200, 200));
        let want: Vec<usize> = batch.chain([200, 201]).collect();
        assert_eq!(steps[..want.len()], want);
    }

    /// Each flush of a batch fails in turn, while those beside it work: the backup never takes
    /// its name, and the message names the file, not the archive's password.
    #[test]
    fn a_flush_that_fails_in_the_middle_of_a_batch_leaves_no_backup() {
        use crate::disk::{After, cut_off};
        let (zips, probe) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let zip = zips.path().join("Pixel.zip");
        let names = ["files/a.txt", "files/b.txt", "files/c.txt", "files/d.txt"];
        zip_with(&zip, &names.map(|n| (n, None)));
        let steps = files_at_each_step(&zip, probe.path());
        assert_eq!(steps[..8], [0, 1, 2, 3, 4, 4, 4, 4]);
        for (n, name) in names.iter().enumerate() {
            let out = tempfile::tempdir().unwrap();

            let (opened, cut) = cut_off(names.len() + n, After::Works, || {
                open_archive(&zip, out.path(), None, &|_| {}, &|| false)
            });

            assert!(cut);
            let said = opened.err().unwrap();
            let file = name.trim_start_matches("files/");
            assert!(
                said.starts_with("Cannot unpack") && said.contains(file),
                "{said}"
            );
            assert_eq!(left_beside_zip(out.path()), Vec::<String>::new(), "{name}");
        }
    }

    /// An unpack killed at any step, as a crash or a power cut would end it, leaves no backup
    /// under a real name: only its unfinished folder, which the next start removes.
    #[test]
    fn an_unpack_killed_at_any_step_leaves_only_a_folder_the_next_start_removes() {
        let app = crate::disk::Killable::new(
            "library::archive::tests::an_unpack_killed_at_any_step_leaves_only_a_folder_the_next_start_removes",
            |dir| {
                open_archive(&dir.join("Pixel.zip"), dir, None, &|_| {}, &|| false).unwrap();
            },
        );
        let root = tempfile::tempdir().unwrap();
        backup(root.path());
        for n in 0.. {
            let dir = tempfile::tempdir().unwrap();
            save_archive(
                root.path(),
                &dir.path().join("Pixel.zip"),
                None,
                &|_| {},
                &|| false,
            )
            .unwrap();

            if !app.run(n, dir.path()) {
                assert!(n > 4, "only {n} steps");
                assert_unpacked_whole(&dir.path().join("Pixel"), "whole run");
                break;
            }

            assert!(!dir.path().join("Pixel").exists(), "step {n}");
            remove_stale_unpacks(dir.path());
            assert_eq!(
                left_beside_zip(dir.path()),
                Vec::<String>::new(),
                "step {n}"
            );
        }
    }

    /// In every protected file of [`protected_zip`], so an open copy is known wherever it is.
    const OPEN_BYTES: &str = "the file's own bytes, open to anyone";

    /// The files of [`protected_zip`]: an empty one and one with an older copy in history too.
    fn protected_files() -> [(&'static str, String); 5] {
        let lines = |many: usize| format!("{OPEN_BYTES}\n").repeat(many);
        [
            ("files/DCIM/a.jpg", lines(100)),
            ("files/DCIM/empty.jpg", String::new()),
            ("files/DCIM/b.jpg", lines(3)),
            ("data/sms.txt", lines(2)),
            ("history/r1/files/DCIM/b.jpg", lines(1)),
        ]
    }

    /// Saves in `dir` the archive, with the password "zip pw", of a backup whose password
    /// protects `scope`.
    fn protected_zip(dir: &Path, scope: Scope) -> PathBuf {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        for (name, text) in protected_files() {
            let at = root.join(name);
            fs::create_dir_all(at.parent().unwrap()).unwrap();
            if !name.starts_with(crate::library::HISTORY) {
                fs::write(at, text).unwrap();
            }
        }
        // The run replaces b.jpg, so it keeps the older copy and lists it.
        let new = fs::read(root.join("files/DCIM/b.jpg")).unwrap();
        fs::write(root.join("files/DCIM/b.jpg"), &protected_files()[4].1).unwrap();
        let all: Vec<PathBuf> = protected_files()[..4]
            .iter()
            .map(|(name, _)| root.join(name))
            .collect();
        update_sums(root, &all, &all, &|_| {}).unwrap();
        let rec = crate::library::Recorder::named(root, "r1", 1);
        rec.added(&root.join("files/DCIM/a.jpg"), 1);
        rec.replace(&root.join("files/DCIM/b.jpg"), None, || {
            disk::write_whole(&root.join("files/DCIM/b.jpg"), &new)
        })
        .unwrap();
        assert!(rec.finish().is_none());
        update_sums(root, &all, &all, &|_| {}).unwrap();
        set_password(root, "backup pw", scope).unwrap();
        protect(root, &|_| {}).unwrap();
        let zip = dir.join("Pixel.zip");
        save_archive(root, &zip, Some("zip pw"), &|_| {}, &|| false).unwrap();
        forget(root);
        zip
    }

    /// The backup in `folder` holds every file of [`protected_zip`] whole, sealed when `scope`
    /// protects it and never in both forms, and its lists name each as it is on the drive.
    fn assert_protected_whole(folder: &Path, scope: Scope, at: &str) {
        assert_eq!(lock_of(folder).unwrap().unwrap().scope, scope, "{at}");
        for (name, text) in protected_files() {
            let plain = folder.join(name);
            let sealed = crypt::sealed_path(&plain);
            let is = (plain.exists(), sealed.exists());
            let protects = crate::store::protects(scope, name);
            assert_eq!(is, (!protects, protects), "{at}: {name}");
            assert!(*read_text(&plain).unwrap() == text, "{at}: {name}");
        }
        assert!(verify(folder, &|_| {}).is_ok(), "{at}");
        let run = &crate::library::runs(folder)[0];
        let ending = |rel: &str| match crate::store::protects(scope, rel) {
            true => format!("{rel}.pbenc"),
            false => rel.to_string(),
        };
        assert_eq!(run.added[0].0.as_str(), ending("files/DCIM/a.jpg"), "{at}");
        let kept = &run.replaced[0];
        assert_eq!(kept.path.as_str(), ending("files/DCIM/b.jpg"), "{at}");
        let copy = folder.join("history/r1").join(kept.path.as_str());
        let sum = crate::backup::sha256(&copy).unwrap();
        assert_eq!(kept.sum.as_deref(), Some(sum.as_str()), "{at}");
        assert!(!run.damaged, "{at}");
    }

    /// Opens `zip` in `dest` and gives the backup with the open copies of protected files, and
    /// the texts the record of the run had, that were there at any step.
    fn opened_watched(zip: &Path, dest: &Path) -> (Opened, Vec<PathBuf>, Vec<String>) {
        use std::cell::RefCell;
        use std::rc::Rc;
        let seen = Rc::new(RefCell::new((Vec::new(), Vec::<String>::new())));
        let (looked, at) = (Rc::clone(&seen), dest.to_path_buf());
        let look = move || {
            let mut seen = looked.borrow_mut();
            seen.0.extend(disk::files_holding(&at, OPEN_BYTES));
            for run in disk::every_file(&at) {
                let text = fs::read_to_string(&run).unwrap_or_default();
                if run.ends_with("history/r1/run.json") && seen.1.last() != Some(&text) {
                    seen.1.push(text);
                }
            }
        };
        let opened = disk::at_each_step(look, || {
            open_archive(zip, dest, Some("zip pw"), &|_| {}, &|| false).unwrap()
        });
        let (open, records) = seen.take();
        (opened, open, records)
    }

    #[test]
    fn a_protected_archive_opens_with_no_open_copy_on_the_drive_and_saves_each_record_once() {
        let zips = tempfile::tempdir().unwrap();
        let zip = protected_zip(zips.path(), Scope::All);
        let dest = tempfile::tempdir().unwrap();

        let (opened, open, records) = opened_watched(&zip, dest.path());

        assert!(open.is_empty(), "open on the drive: {open:?}");
        // As it came out of the archive, then as it stays.
        assert_eq!(records.len(), 2, "{records:?}");
        assert!(!opened.said.contains("every file was protected"));
        assert_protected_whole(&opened.folder, Scope::All, "All");
        forget(&opened.folder);
    }

    /// The mark says what the password protected, wherever it is in the zip, and only that is
    /// sealed. With no mark, or one that already shows it proves nothing, everything is, from
    /// the start.
    #[test]
    fn an_archive_is_sealed_as_it_is_unpacked_with_what_its_mark_says() {
        let zips = tempfile::tempdir().unwrap();
        let zip = protected_zip(zips.path(), Scope::Data);
        let dest = tempfile::tempdir().unwrap();
        let sms = |open: &[PathBuf]| open.iter().any(|p| p.ends_with("data/sms.txt"));

        let (opened, open, records) = opened_watched(&zip, dest.path());

        assert!(!sms(&open), "{open:?}");
        // No name in it changed, so it stays as it came.
        assert_eq!(records.len(), 1, "{records:?}");
        assert!(!opened.said.contains("every file was protected"));
        assert_protected_whole(&opened.folder, Scope::Data, "Data");
        forget(&opened.folder);

        without_entry(&zip, MARK);
        let (opened, open, _) = opened_watched(&zip, dest.path());
        let left: Vec<_> = open
            .iter()
            .filter(|p| !p.starts_with(dest.path().join("Pixel")))
            .collect();
        assert!(left.is_empty(), "{left:?}");
        assert!(opened.said.contains("settings were missing"));
        assert_protected_whole(&opened.folder, Scope::All, "no mark");
        forget(&opened.folder);
    }

    /// A mark that proves false at the end, here of another archive with the same password,
    /// said too little: the rest is sealed before the folder takes its name.
    #[test]
    fn a_mark_that_proves_false_has_everything_sealed_before_the_backup_is_there() {
        let (zips, others) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let zip = protected_zip(zips.path(), Scope::All);
        // Not the same files, so its mark does not fit.
        let other = protected_zip(others.path(), Scope::Data);
        with_entry_from(&zip, &other, MARK);
        let dest = tempfile::tempdir().unwrap();

        let (opened, open, _) = opened_watched(&zip, dest.path());

        assert!(opened.said.contains("do not match the archive"));
        for at in &open {
            let top = at.strip_prefix(dest.path()).unwrap().iter().next().unwrap();
            assert!(is_staging(&top.to_string_lossy()), "{}", at.display());
        }
        assert!(disk::files_holding(dest.path(), OPEN_BYTES).is_empty());
        assert_protected_whole(&opened.folder, Scope::All, "false mark");
        forget(&opened.folder);
    }

    /// A file that had changed since it was backed up keeps its old sum in the archive's list:
    /// it is counted, and Verify names it, sealed or not.
    #[test]
    fn a_damaged_file_sealed_as_it_is_unpacked_is_still_named() {
        let (root, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (root, out) = (root.path(), out.path());
        backup(root);
        set_password(root, "backup pw", Scope::All).unwrap();
        for name in ["files/DCIM/a.jpg", "data/sms.txt"] {
            fs::write(root.join(name), "rotted").unwrap();
        }
        protect(root, &|_| {}).unwrap();
        let zip = out.join("Pixel.zip");
        save_archive(root, &zip, Some("zip pw"), &|_| {}, &|| false).unwrap();

        let opened = open_archive(&zip, out, Some("zip pw"), &|_| {}, &|| false).unwrap();

        assert!(
            opened
                .said
                .contains("2 files did not match the archive's checksums"),
            "{}",
            opened.said
        );
        let named = verify(&opened.folder, &|_| {}).unwrap_err();
        assert!(
            named.contains("a.jpg") && named.contains("sms.txt"),
            "{named}"
        );
        forget(&opened.folder);
        forget(root);
    }

    /// Cuts the unpack of `zip`, of a backup with all of it protected, off at each step in turn,
    /// as [`an_unpack_cut_off_at_any_step_leaves_no_backup_or_a_whole_one`] does.
    fn cut_off_at_each_step(zip: &Path) {
        use crate::disk::{After, cut_off};
        for after in [After::Works, After::Fails] {
            for n in 0.. {
                let out = tempfile::tempdir().unwrap();
                let at = format!("step {n}, {after:?}");

                let (opened, cut) = cut_off(n, after, || {
                    open_archive(zip, out.path(), Some("zip pw"), &|_| {}, &|| false)
                });

                match opened {
                    Ok(opened) => {
                        let open = disk::files_holding(out.path(), OPEN_BYTES);
                        assert!(open.is_empty(), "{at}: {open:?}");
                        assert_protected_whole(&opened.folder, Scope::All, &at);
                        forget(&opened.folder);
                    }
                    Err(_) => {
                        assert_eq!(left_beside_zip(out.path()), Vec::<String>::new(), "{at}");
                    }
                }
                if !cut {
                    assert!(n > 12, "only {n} steps");
                    break;
                }
            }
        }
    }

    #[test]
    fn a_protected_unpack_cut_off_at_any_step_leaves_no_backup_or_a_whole_one() {
        let zips = tempfile::tempdir().unwrap();
        cut_off_at_each_step(&protected_zip(zips.path(), Scope::All));
    }

    #[test]
    fn an_unpack_with_a_false_mark_cut_off_at_any_step_leaves_no_backup_or_a_whole_one() {
        let (zips, others) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let zip = protected_zip(zips.path(), Scope::All);
        with_entry_from(&zip, &protected_zip(others.path(), Scope::Data), MARK);
        cut_off_at_each_step(&zip);
    }

    /// Killed at any step it leaves no backup under a real name, and in the unfinished folder
    /// that the next start removes no protected file is open.
    #[test]
    fn a_protected_unpack_killed_at_any_step_leaves_nothing_open_and_no_backup() {
        let open_it = |dir: &Path| {
            open_archive(
                &dir.join("Pixel.zip"),
                dir,
                Some("zip pw"),
                &|_| {},
                &|| false,
            )
        };
        let app = crate::disk::Killable::new(
            "library::archive::tests::a_protected_unpack_killed_at_any_step_leaves_nothing_open_and_no_backup",
            |dir| {
                open_it(dir).unwrap();
            },
        );
        let zips = tempfile::tempdir().unwrap();
        let zip = protected_zip(zips.path(), Scope::All);
        for n in 0.. {
            let dir = tempfile::tempdir().unwrap();
            fs::copy(&zip, dir.path().join("Pixel.zip")).unwrap();

            let killed = app.run(n, dir.path());

            let open = disk::files_holding(dir.path(), OPEN_BYTES);
            assert!(open.is_empty(), "step {n}: {open:?}");
            if !killed {
                assert!(n > 12, "only {n} steps");
                let folder = dir.path().join("Pixel");
                unlock(&folder, "zip pw").unwrap();
                assert_protected_whole(&folder, Scope::All, "whole run");
                forget(&folder);
                break;
            }
            assert!(!dir.path().join("Pixel").exists(), "step {n}");
            remove_stale_unpacks(dir.path());
            let left = left_beside_zip(dir.path());
            assert_eq!(left, Vec::<String>::new(), "step {n}");
        }
    }

    #[test]
    fn stopping_part_way_through_an_unpack_leaves_nothing_behind() {
        let (root, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        backup(root.path());
        let zip = out.path().join("Pixel.zip");
        save_archive(root.path(), &zip, None, &|_| {}, &|| false).unwrap();
        // Stops once the first file is written.
        let asked = std::cell::Cell::new(0);
        let stop = || {
            asked.set(asked.get() + 1);
            asked.get() > 3
        };
        let err = open_archive(&zip, out.path(), None, &|_| {}, &stop)
            .err()
            .unwrap();
        assert_eq!(err, STOPPED_OPEN);
        assert!(asked.get() > 3);
        assert_eq!(left_beside_zip(out.path()), Vec::<String>::new());
    }

    #[test]
    fn an_unpack_in_progress_is_not_listed_as_a_backup() {
        let (root, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        backup(root.path());
        let zip = out.path().join("Pixel.zip");
        save_archive(root.path(), &zip, None, &|_| {}, &|| false).unwrap();
        let listed_while_unpacking = std::cell::Cell::new(0);
        let say = |_: String| {
            listed_while_unpacking.set(
                listed_while_unpacking.get() + crate::library::saved_backups(out.path()).len(),
            );
        };
        let opened = open_archive(&zip, out.path(), None, &say, &|| false).unwrap();
        assert_eq!(listed_while_unpacking.get(), 0);
        assert_eq!(crate::library::saved_backups(out.path()).len(), 1);
        assert_eq!(opened.folder, out.path().join("Pixel"));
    }

    #[test]
    fn an_unpack_takes_the_next_free_name() {
        let (root, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        backup(root.path());
        let zip = out.path().join("Pixel.zip");
        save_archive(root.path(), &zip, None, &|_| {}, &|| false).unwrap();
        fs::create_dir(out.path().join("Pixel")).unwrap();
        let opened = open_archive(&zip, out.path(), None, &|_| {}, &|| false).unwrap();
        assert_eq!(opened.folder, out.path().join("Pixel (2)"));
        assert_eq!(fs::read_dir(out.path().join("Pixel")).unwrap().count(), 0);
    }

    /// A process that runs until its input is closed.
    fn waiting_process() -> std::process::Child {
        let mut command = if cfg!(windows) {
            let mut c = std::process::Command::new("findstr");
            c.arg("x");
            c
        } else {
            std::process::Command::new("cat")
        };
        command
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap()
    }

    /// An unpack folder in `dest` as process `pid` on this computer reserves it, holding a
    /// plain file.
    fn unpack_of(dest: &Path, pid: u32) -> PathBuf {
        unpack_on(dest, &unpack_name(pid, "aa"))
    }

    /// An unpack folder named `name` in `dest`, holding a plain file.
    fn unpack_on(dest: &Path, name: &str) -> PathBuf {
        let at = dest.join(name);
        fs::create_dir_all(at.join("data")).unwrap();
        fs::write(at.join("data/sms.txt"), "Row: 0 body=hello\n").unwrap();
        at
    }

    #[test]
    fn an_unpack_of_another_computer_is_left_alone_for_a_day() {
        let out = tempfile::tempdir().unwrap();
        let mut ended = waiting_process();
        drop(ended.stdin.take());
        ended.wait().unwrap();
        // Its number means nothing here: on the other computer it may still run.
        let name = format!(
            "{STAGING_PREFIX}{}{UNPACKING}bb-on-OTHERPC.part",
            ended.id()
        );
        let theirs = unpack_on(out.path(), &name);

        remove_stale_unpacks_at(out.path(), SystemTime::now());
        assert!(theirs.exists());

        remove_stale_unpacks_at(out.path(), SystemTime::now() + 2 * UNPACK_KEPT);
        assert!(!theirs.exists());
    }

    #[test]
    fn an_unpack_folder_names_this_computer() {
        let name = unpack_name(42, "ab12");
        assert_eq!(unpack_owner(&name), Some((42, Some(this_computer()))));
        assert!(is_staging(&name), "{name}");
    }

    #[test]
    fn an_unpack_whose_run_ended_is_removed() {
        let out = tempfile::tempdir().unwrap();
        let mut ended = waiting_process();
        drop(ended.stdin.take());
        ended.wait().unwrap();
        let old = unpack_of(out.path(), ended.id());

        remove_stale_unpacks(out.path());

        assert!(!old.exists());
    }

    #[test]
    fn an_unpack_still_running_is_kept() {
        let out = tempfile::tempdir().unwrap();
        let mut running = waiting_process();
        let theirs = unpack_of(out.path(), running.id());
        let mine = unpack_of(out.path(), std::process::id());

        remove_stale_unpacks(out.path());

        let kept = theirs.exists() && mine.exists();
        drop(running.stdin.take());
        running.wait().unwrap();
        assert!(kept);
    }

    #[test]
    fn only_unpack_folders_are_removed_as_stale() {
        let out = tempfile::tempdir().unwrap();
        let mut ended = waiting_process();
        drop(ended.stdin.take());
        ended.wait().unwrap();
        let pid = ended.id();
        let other = out
            .path()
            .join(format!("{STAGING_PREFIX}{pid}-seal-bb.part"));
        fs::create_dir_all(&other).unwrap();
        fs::create_dir(out.path().join("Pixel")).unwrap();

        remove_stale_unpacks(out.path());

        assert!(other.exists());
        assert!(out.path().join("Pixel").exists());
    }

    /// Writes a plain zip at `path` holding `entries` (name, contents).
    fn zip_texts(path: &Path, entries: &[(&str, &str)]) {
        let mut w = zip::ZipWriter::new(fs::File::create(path).unwrap());
        for (name, text) in entries {
            w.start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            w.write_all(text.as_bytes()).unwrap();
        }
        w.finish().unwrap();
    }

    #[test]
    fn a_file_listed_but_missing_from_the_archive_is_said() {
        let out = tempfile::tempdir().unwrap();
        let zip = out.path().join("Pixel.zip");
        let sum = |text: &str| hex(&<sha2::Sha256 as sha2::Digest>::digest(text));
        let sums = format!(
            "{}  files/a.jpg\n{}  files/gone.jpg\n",
            sum("photo"),
            sum("gone")
        );
        zip_texts(&zip, &[("files/a.jpg", "photo"), (CHECKSUMS, &sums)]);

        let opened = open_archive(&zip, out.path(), None, &|_| {}, &|| false).unwrap();

        assert!(
            opened.said.contains(
                " 1 file the archive lists was not in it; Verify will list it as missing."
            ),
            "{}",
            opened.said
        );
        assert!(!opened.said.contains("did not match"), "{}", opened.said);
        let found = verify(&opened.folder, &|_| {}).unwrap_err();
        assert!(found.contains("files/gone.jpg"), "{found}");
    }

    #[test]
    fn a_recovery_key_that_could_not_be_made_is_said() {
        let mut said = String::new();
        let key = password_note(Err("the drive is full".into()), &mut said);
        assert_eq!(key, None);
        assert_eq!(
            said,
            " It has the archive's password, as the backup it came from had one. No recovery key was made (the drive is full). Choose Make a recovery key on the backup to try again."
        );

        let mut said = String::new();
        assert_eq!(
            password_note(Ok(Zeroizing::new("key".into())), &mut said)
                .as_deref()
                .map(String::as_str),
            Some("key")
        );
        assert!(!said.contains("No recovery key"), "{said}");
    }

    #[test]
    fn an_unpack_needs_room_for_its_files_the_spare_and_a_seal_again() {
        let plain = Survey {
            names: Vec::new(),
            encrypted: false,
            unpacked: 1_000,
            largest: 600,
        };
        assert_eq!(room_needed(&plain), 1_000 + disk::SPARE);
        // Sealed again on four threads at once, each beside its plain copy.
        let sealed = Survey {
            encrypted: true,
            ..plain
        };
        let again = 4 * crypt::sealed_len(600);
        assert_eq!(room_needed(&sealed), 1_000 + disk::SPARE + again);
    }

    #[test]
    fn an_entry_bigger_than_it_says_is_refused() {
        let out = tempfile::tempdir().unwrap();
        let zip = out.path().join("Pixel.zip");
        zip_with(&zip, &[("files/a.jpg", None)]);
        // The entry holds 1 byte; both its headers now say 0.
        let mut bytes = fs::read(&zip).unwrap();
        for (sig, at) in [([0x50, 0x4b, 3, 4], 22), ([0x50, 0x4b, 1, 2], 24)] {
            let start = bytes.windows(4).position(|w| w == sig).unwrap();
            let field = &mut bytes[start + at..start + at + 4];
            assert_eq!(field, 1u32.to_le_bytes());
            field.copy_from_slice(&0u32.to_le_bytes());
        }
        fs::write(&zip, bytes).unwrap();

        let err = open_archive(&zip, out.path(), None, &|_| {}, &|| false)
            .err()
            .unwrap();

        assert_eq!(err, "This archive is damaged.");
        assert_eq!(left_beside_zip(out.path()), Vec::<String>::new());
    }

    /// `zip` again, without the entry `left_out`, the rest copied as they are, still encrypted.
    fn without_entry(zip: &Path, left_out: &str) {
        let copy = zip.with_extension("copy");
        let mut a = open_zip(zip).unwrap();
        let mut w = zip::ZipWriter::new(fs::File::create(&copy).unwrap());
        for i in 0..a.len() {
            let f = a.by_index_raw(i).unwrap();
            if f.name().unwrap() != left_out {
                w.raw_copy_file(f).unwrap();
            }
        }
        w.finish().unwrap();
        drop(a);
        fs::rename(&copy, zip).unwrap();
    }

    #[test]
    fn a_password_zip_whose_mark_was_taken_out_comes_back_protected_and_says_so() {
        let (root, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (root, out) = (root.path(), out.path());
        backup(root);
        set_password(root, "backup pw", Scope::Data).unwrap();
        protect(root, &|_| {}).unwrap();
        let zip = out.join("Locked.zip");
        save_archive(root, &zip, Some("zip pw"), &|_| {}, &|| false).unwrap();
        // Zip names are not encrypted: taking the mark out needs no password.
        without_entry(&zip, MARK);

        let opened = open_archive(&zip, out, Some("zip pw"), &|_| {}, &|| false).unwrap();

        assert!(opened.recovery.is_some());
        let lock = lock_of(&opened.folder).unwrap().unwrap();
        assert_eq!(lock.scope, Scope::All);
        assert!(opened.folder.join("files/DCIM/a.jpg.pbenc").exists());
        assert!(
            opened.said.contains("password settings were missing"),
            "{}",
            opened.said
        );
        forget(&opened.folder);
        forget(root);
    }

    /// `zip` again, with its entry `name` taken from the zip `from`, still encrypted.
    fn with_entry_from(zip: &Path, from: &Path, name: &str) {
        let copy = zip.with_extension("copy");
        let (mut a, mut other) = (open_zip(zip).unwrap(), open_zip(from).unwrap());
        let mut w = zip::ZipWriter::new(fs::File::create(&copy).unwrap());
        for i in 0..a.len() {
            let f = a.by_index_raw(i).unwrap();
            if f.name().unwrap() != name {
                w.raw_copy_file(f).unwrap();
            }
        }
        w.raw_copy_file(other.by_name_raw(name.as_bytes()).unwrap())
            .unwrap();
        w.finish().unwrap();
        drop((a, other));
        fs::rename(&copy, zip).unwrap();
    }

    #[test]
    fn a_marker_from_another_archive_with_the_same_password_does_not_open_it_unprotected() {
        let (plain, locked, out) = (
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
        );
        let (plain, locked, out) = (plain.path(), locked.path(), out.path());
        backup(plain);
        backup(locked);
        fs::write(plain.join("files/DCIM/b.jpg"), "another photo").unwrap();
        set_password(locked, "backup pw", Scope::All).unwrap();
        protect(locked, &|_| {}).unwrap();
        let (open_zip_a, sealed_zip_b) = (out.join("A.zip"), out.join("B.zip"));
        save_archive(plain, &open_zip_a, Some("zip pw"), &|_| {}, &|| false).unwrap();
        save_archive(locked, &sealed_zip_b, Some("zip pw"), &|_| {}, &|| false).unwrap();
        // The marker of A, which says "no password", put into B.
        with_entry_from(&sealed_zip_b, &open_zip_a, MARK);

        let opened = open_archive(&sealed_zip_b, out, Some("zip pw"), &|_| {}, &|| false).unwrap();

        let lock = lock_of(&opened.folder).unwrap().unwrap();
        assert_eq!(lock.scope, Scope::All);
        assert!(opened.folder.join("files/DCIM/a.jpg.pbenc").exists());
        assert!(
            opened.said.contains("do not match the archive"),
            "{}",
            opened.said
        );
        forget(&opened.folder);
        forget(locked);
    }

    #[test]
    fn an_archive_saved_by_an_older_version_comes_back_with_everything_protected() {
        let out = tempfile::tempdir().unwrap();
        let zip = out.path().join("Old.zip");
        let mut w = zip::ZipWriter::new(fs::File::create(&zip).unwrap());
        let opts = zip::write::SimpleFileOptions::default()
            .with_aes_encryption(zip::AesMode::Aes256, "pw");
        for (name, text) in [
            ("files/a.jpg", "photo"),
            ("data/sms.txt", "Row: 0 body=hello\n"),
            (MARK, r#"{"version":1,"scope":"data"}"#),
        ] {
            w.start_file(name, opts).unwrap();
            w.write_all(text.as_bytes()).unwrap();
        }
        w.finish().unwrap();

        let opened = open_archive(&zip, out.path(), Some("pw"), &|_| {}, &|| false).unwrap();

        assert_eq!(lock_of(&opened.folder).unwrap().unwrap().scope, Scope::All);
        assert!(opened.said.contains("older version"), "{}", opened.said);
        forget(&opened.folder);
    }

    #[test]
    fn a_backup_without_a_password_saved_into_a_password_zip_comes_back_without_one() {
        let (root, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (root, out) = (root.path(), out.path());
        backup(root);
        let zip = out.join("Plain.zip");
        save_archive(root, &zip, Some("zip pw"), &|_| {}, &|| false).unwrap();

        let opened = open_archive(&zip, out, Some("zip pw"), &|_| {}, &|| false).unwrap();

        assert!(opened.recovery.is_none());
        assert!(lock_of(&opened.folder).unwrap().is_none());
        assert!(!opened.said.contains("password"), "{}", opened.said);
    }

    #[test]
    fn a_protected_archive_that_cannot_be_sealed_leaves_no_backup() {
        let out = tempfile::tempdir().unwrap();
        let zip = out.path().join("Pixel.zip");
        zip_texts(
            &zip,
            &[
                ("files/x.jpg.pbenc", "sealed by some other backup"),
                ("files/a.jpg", "photo"),
                (MARK, r#"{"version": 1, "scope": "all"}"#),
            ],
        );

        let err = open_archive(&zip, out.path(), Some("pw"), &|_| {}, &|| false)
            .err()
            .unwrap();

        assert!(err.contains("is gone"), "{err}");
        assert_eq!(left_beside_zip(out.path()), Vec::<String>::new());
    }

    #[test]
    fn an_archive_marker_far_too_long_is_refused() {
        let out = tempfile::tempdir().unwrap();
        let zip = out.path().join("long.zip");
        let mut w = zip::ZipWriter::new(fs::File::create(&zip).unwrap());
        let opts = zip::write::SimpleFileOptions::default();
        w.start_file("files/a.jpg", opts).unwrap();
        w.write_all(b"x").unwrap();
        w.start_file(MARK, opts).unwrap();
        w.write_all(format!("{{\"note\":\"{}\"}}", "x".repeat(100_000)).as_bytes())
            .unwrap();
        w.finish().unwrap();

        let err = open_archive(&zip, out.path(), None, &|_| {}, &|| false)
            .err()
            .unwrap();

        assert_eq!(err, "This archive is damaged.");
        assert_eq!(left_beside_zip(out.path()), Vec::<String>::new());
    }

    #[test]
    fn a_damaged_plain_zip_is_not_called_a_wrong_password() {
        let out = tempfile::tempdir().unwrap();
        let zip = out.path().join("Pixel.zip");
        let mark = r#"{"version": 1, "scope": null}"#;
        zip_texts(&zip, &[("files/a.jpg", "photo"), (MARK, mark)]);
        // Both of the marker's headers now name compression method 6, which this app cannot
        // unpack.
        let mut bytes = fs::read(&zip).unwrap();
        for (sig, method, name) in [([0x50, 0x4b, 3, 4], 8, 30), ([0x50, 0x4b, 1, 2], 10, 46)] {
            let start = (0..bytes.len() - 4)
                .find(|&at| {
                    bytes[at..].starts_with(&sig) && bytes[at + name..].starts_with(MARK.as_bytes())
                })
                .unwrap();
            bytes[start + method..start + method + 2].copy_from_slice(&6u16.to_le_bytes());
        }
        fs::write(&zip, bytes).unwrap();

        let err = open_archive(&zip, out.path(), None, &|_| {}, &|| false)
            .err()
            .unwrap();

        assert_eq!(
            err,
            "This archive is damaged or uses a kind of zip this app cannot open."
        );
        assert_eq!(left_beside_zip(out.path()), Vec::<String>::new());
    }

    #[test]
    fn other_zips_are_refused() {
        let out = tempfile::tempdir().unwrap();
        let zip = out.path().join("photos.zip");
        zip_with(&zip, &[("holiday.jpg", None)]);
        let err = open_archive(&zip, out.path(), None, &|_| {}, &|| false)
            .err()
            .unwrap();
        assert_eq!(err, "This archive does not hold a phone backup.");
        let not_zip = out.path().join("x.zip");
        fs::write(&not_zip, "no").unwrap();
        assert!(open_archive(&not_zip, out.path(), None, &|_| {}, &|| false).is_err());
    }
}
