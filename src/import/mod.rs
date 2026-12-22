//! Import: messages, calls, contacts, calendars and photos other apps saved, made into a new
//! backup this app can read, search, export and restore. Reads the texts and calls of SMS Backup
//! & Restore, contact and calendar files of any app, and an unpacked Google Takeout. Never
//! changes a backup that is there already.

// What is read here comes from other apps' files, which can hold anything: arithmetic that could
// overflow and indexing that could panic are refused here.
#![cfg_attr(
    not(test),
    warn(
        clippy::arithmetic_side_effects,
        clippy::indexing_slicing,
        clippy::cast_possible_truncation
    )
)]

mod base64;
mod csv;
mod ics;
mod photos;
mod texts;
mod vcard;
mod xml;

pub(crate) use base64::decoded;
pub(crate) use vcard::small_photo;

use crate::backup::{PARTS, parts_text, save_report, update_sums_with, vcard as contact_file};
use crate::disk::{self, BackupRel, BackupRoot, walk};
use crate::job;
use crate::library::{move_into_place, reserve_unpack_folder};
use crate::phone::helper::{kind_of, text_rows};
use crate::words::{count, files, size};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use texts::PictureMessages;

/// The kinds of file the import takes, by their names' endings.
pub const TAKES: [&str; 5] = ["xml", "vcf", "csv", "ics", "ical"];

/// The kinds of file contacts are read from, by their names' endings.
pub const CONTACT_FILES: [&str; 2] = ["vcf", "csv"];

/// The detail rows of every contact in `files`, .vcf cards or .csv tables, each contact once, and
/// the names of files that hold none or cannot be read.
pub(crate) fn contacts_in(files: &[PathBuf]) -> (Vec<Value>, Vec<String>) {
    let mut gathered = Gathered::default();
    let mut none = Vec::new();
    for file in files {
        let found = fs::read(file).map_or(0, |bytes| read_contacts(file, &bytes, &mut gathered));
        if found == 0 {
            none.push(
                file.file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
            );
        }
    }
    (gathered.contacts, none)
}

/// Reads the contacts of `file`, which holds `bytes`, by its name's ending. Returns how many.
fn read_contacts(file: &Path, bytes: &[u8], gathered: &mut Gathered) -> usize {
    let text = vcard::text_of(bytes);
    match ending(file).as_str() {
        "csv" => csv::read(&text, gathered),
        _ => vcard::read(&text, gathered),
    }
}

/// What an import made.
#[derive(Debug)]
pub struct Imported {
    /// The new backup.
    pub folder: PathBuf,
    /// What is in it, and what could not be read, in words for the user.
    pub said: String,
}

/// Everything read so far.
#[derive(Default)]
struct Gathered {
    contacts: Vec<Value>,
    /// How many people `contacts` is about: it has a row for each detail.
    people: usize,
    sms: Vec<Value>,
    calls: Vec<Value>,
    events: Vec<Value>,
    mms: PictureMessages,
    photos: usize,
    /// Photos left out because the same one was copied from another album.
    copies: usize,
    /// Things in the files that could not be read.
    unread: usize,
    /// The SHA-256 of each file already written.
    sums: HashMap<PathBuf, String>,
    /// What was seen, so a message in two files comes once.
    seen: HashSet<[u8; 32]>,
    last_id: u64,
}

impl Gathered {
    /// False when the item these words make up was read before.
    fn first_time(&mut self, words: &[&str]) -> bool {
        let mut sum = Sha256::new();
        for word in words {
            sum.update(word.len().to_le_bytes());
            sum.update(word);
        }
        self.seen.insert(sum.finalize().into())
    }

    fn next_id(&mut self) -> String {
        self.last_id = self.last_id.saturating_add(1);
        self.last_id.to_string()
    }

    /// "1,204 texts, 12 picture messages", leaving out what there is none of.
    fn list(&self) -> Vec<String> {
        [
            (self.people, "contact"),
            (self.sms.len(), "text message"),
            (self.mms.list.len(), "picture message"),
            (self.calls.len(), "call"),
            (self.events.len(), "calendar event"),
            (self.photos, "photo or video"),
        ]
        .into_iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, what)| match (n, what) {
            (1, _) => format!("1 {what}"),
            (_, "photo or video") => format!("{} photos and videos", count(n)),
            _ => format!("{} {what}s", count(n)),
        })
        .collect()
    }
}

/// The new backup's folder while it is being made.
struct Into {
    root: PathBuf,
}

impl Into {
    /// Where `rel` goes, with the folder it is in made.
    fn place(&self, rel: &str) -> io::Result<PathBuf> {
        let rel = BackupRel::new(rel)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "not a backup name"))?;
        let at = self.root.at(&rel);
        if let Some(folder) = at.parent() {
            fs::create_dir_all(folder)?;
        }
        Ok(at)
    }

    fn write(&self, rel: &str, bytes: &[u8]) -> io::Result<()> {
        disk::write_whole(&self.place(rel)?, bytes)
    }
}

/// Imports `chosen`, files or folders, into a new backup in the folder of backups `dest`.
/// `say` hears how far it is. Nothing is left behind when it fails or is stopped.
pub fn import(chosen: &[PathBuf], dest: &Path, say: &dyn Fn(String)) -> Result<Imported, String> {
    let found = Found::of(chosen)?;
    let bytes: u64 = found
        .photos
        .iter()
        .filter_map(|p| fs::metadata(p).ok())
        .fold(0, |sum, m| sum.saturating_add(m.len()));
    let free = disk::free_on(dest);
    if !disk::fits(bytes, free) {
        return Err(format!(
            "The photos need {}, and the drive has {} free. Free some space or choose another drive for your backups.",
            size(bytes),
            size(free.unwrap_or(0))
        ));
    }
    let root = reserve_unpack_folder(dest)
        .map_err(|e| format!("Cannot create a folder in {}: {e}", dest.display()))?;
    let into = Into { root };
    let made = fill(&found, &into, say).and_then(|(list, said)| {
        let folder = move_into_place(&into.root, dest, &folder_name())
            .map_err(|e| format!("Cannot name the new backup's folder: {e}"))?;
        let said = format!(
            "Imported {} into {}.{said}",
            list.join(", "),
            folder.display()
        );
        Ok(Imported { folder, said })
    });
    if made.is_err() {
        // Its own folder, made above under a name of its own: nothing else is in it.
        let _ = fs::remove_dir_all(&into.root);
    }
    made
}

/// For the fuzz targets in fuzz/: any text read as each kind of file the import takes.
#[cfg(feature = "fuzzing")]
pub fn fuzz_import(text: &str) {
    let mut gathered = Gathered::default();
    let mut tags = xml::Tags::new(text.as_bytes());
    while let Ok(Some(_)) = tags.next() {}
    vcard::read(text, &mut gathered);
    ics::read(text, &mut gathered);
    csv::read(text, &mut gathered);
}

/// "Imported 2026-12-22", by this computer's clock.
fn folder_name() -> String {
    match crate::gallery::today() {
        Some(t) => format!("Imported {}-{:02}-{:02}", t.year, t.month, t.day),
        None => "Imported".into(),
    }
}

/// The files to read, by what is in them.
#[derive(Default)]
struct Found {
    texts: Vec<PathBuf>,
    contacts: Vec<PathBuf>,
    calendars: Vec<PathBuf>,
    photos: Vec<PathBuf>,
}

impl Found {
    fn of(chosen: &[PathBuf]) -> Result<Found, String> {
        let mut found = Found::default();
        for path in chosen {
            if path.is_dir() {
                if crate::library::is_ours(path) {
                    return Err(format!(
                        "{} is a phone backup already: it shows on Restore when it is in your backup folder.",
                        path.display()
                    ));
                }
                let all = walk(path, |_| false);
                if let Some((dir, e)) = all.errors.first() {
                    return Err(format!("Cannot open {}: {e}", dir.display()));
                }
                let mut all: Vec<PathBuf> = all.files.into_iter().map(|f| f.path).collect();
                // A table beside cards holds the same contacts, with fewer details.
                if all.iter().any(|f| ending(f) == "vcf") {
                    all.retain(|f| ending(f) != "csv");
                }
                found.photos.extend(photos::found(path, &all));
                found.sort(all);
            } else {
                found.sort(vec![path.clone()]);
            }
        }
        if found.texts.is_empty()
            && found.contacts.is_empty()
            && found.calendars.is_empty()
            && found.photos.is_empty()
        {
            let zip = chosen.iter().any(|p| ending(p) == "zip");
            return Err(match zip {
                true => "Unpack the .zip first, then choose the folder it makes.".into(),
                false => "There is nothing to import there. Choose the .xml files of SMS Backup & Restore, contacts (.vcf or .csv), calendars (.ics), or the folder of an unpacked Google Takeout.".into(),
            });
        }
        Ok(found)
    }

    fn sort(&mut self, files: Vec<PathBuf>) {
        for file in files {
            match ending(&file).as_str() {
                "xml" => self.texts.push(file),
                "vcf" | "csv" => self.contacts.push(file),
                "ics" | "ical" => self.calendars.push(file),
                _ => {}
            }
        }
    }
}

fn ending(path: &Path) -> String {
    path.extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

/// Reads what was found and writes the new backup. Returns what it holds, and what else to say.
fn fill(found: &Found, into: &Into, say: &dyn Fn(String)) -> Result<(Vec<String>, String), String> {
    let mut gathered = Gathered::default();
    let mut from: Vec<String> = Vec::new();
    let mut not_read: Vec<String> = Vec::new();
    let _zone = crate::export::time::hold_zone();
    let name = |path: &Path| {
        let name = path.file_name().unwrap_or_default();
        name.to_string_lossy().into_owned()
    };
    for path in &found.texts {
        say(format!("Reading {}…", name(path)));
        match texts::read(path, into, &mut gathered) {
            Ok(true) => from.push(name(path)),
            // Some other app's XML in a folder.
            Ok(false) => {}
            Err(e) => not_read.push(format!("{}: {e}", name(path))),
        }
    }
    let calendar = |_: &Path, bytes: &[u8], gathered: &mut Gathered| {
        ics::read(&vcard::text_of(bytes), gathered)
    };
    for (paths, read) in [
        (
            &found.contacts,
            read_contacts as fn(&Path, &[u8], &mut Gathered) -> usize,
        ),
        (&found.calendars, calendar),
    ] {
        for path in paths {
            say(format!("Reading {}…", name(path)));
            match fs::read(path) {
                Ok(bytes) => {
                    if read(path, &bytes, &mut gathered) > 0 {
                        from.push(name(path));
                    }
                }
                Err(e) => not_read.push(format!("{}: {e}", name(path))),
            }
        }
    }
    let cannot = |e: io::Error| format!("Cannot write the new backup: {e}");
    photos::copy(&found.photos, into, &mut gathered, say).map_err(cannot)?;
    if job::stopped() {
        return Err("You stopped the import. Nothing was kept.".into());
    }
    let list = gathered.list();
    if list.is_empty() {
        return Err(match not_read.first() {
            Some(why) => format!("Nothing could be read. {why}"),
            None => "There is nothing to import there.".into(),
        });
    }
    say("Saving the new backup…".into());
    save(&gathered, into).map_err(cannot)?;

    let mut said = String::new();
    if gathered.copies > 0 {
        said += &format!(
            " {} left out: the same photo is in another album.",
            files(gathered.copies)
        );
    }
    if gathered.unread > 0 {
        said += &format!(
            " {} could not be read and {} left out.",
            match gathered.unread {
                1 => "1 item".to_string(),
                n => format!("{} items", count(n)),
            },
            crate::words::were(gathered.unread)
        );
    }
    for why in &not_read {
        said += &format!(" Not read, {why}.");
    }
    if gathered.photos > 0 {
        from.push(format!("{} photos and videos", count(gathered.photos)));
    }
    let body = format!(
        "Imported from files of other apps, not from a phone.\n\nHolds {}.\nRead from: {}.{}",
        list.join(", "),
        from.join(", "),
        said
    );
    save_report(
        &into.root.at(&BackupRel::fixed(crate::backup::REPORT)),
        "Import",
        &body,
    )
    .map_err(cannot)?;
    let all: Vec<PathBuf> = walk(&into.root, |_| false)
        .files
        .into_iter()
        .filter(|f| f.rel.contains('/'))
        .map(|f| f.path)
        .collect();
    update_sums_with(&into.root, &all, &all, gathered.sums, &|_| {}).map_err(cannot)?;
    Ok((list, said))
}

/// Writes the lists as a phone's own backup holds them: the full form and the plain rows, which
/// must agree.
fn save(gathered: &Gathered, into: &Into) -> io::Result<()> {
    for (file, items) in [
        ("contacts.txt", &gathered.contacts),
        ("sms.txt", &gathered.sms),
        ("call_log.txt", &gathered.calls),
        ("calendar.txt", &gathered.events),
    ] {
        if items.is_empty() {
            continue;
        }
        let keys = kind_of(file).map_or(&[][..], |(_, keys)| keys);
        let json = serde_json::to_string(items).map_err(io::Error::other)?;
        let text = text_rows(items, keys);
        let full = file.replace(".txt", ".json");
        into.write(&format!("data/{full}"), json.as_bytes())?;
        into.write(&format!("data/{file}"), text.as_bytes())?;
        if file == "contacts.txt" {
            let cards = contact_file(Some(&json), &text);
            into.write("data/contacts.vcf", cards.as_bytes())?;
        }
    }
    if !gathered.mms.list.is_empty() {
        into.write("data/mms.txt", gathered.mms.text().as_bytes())?;
        let list = parts_text(&gathered.mms.files);
        into.write(&format!("data/mms/{PARTS}"), list.as_bytes())?;
        // A backup with picture messages always has the texts' own list, if only an empty one.
        if gathered.sms.is_empty() {
            into.write("data/sms.txt", b"No result found.\n")?;
        }
    }
    Ok(())
}
