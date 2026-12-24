//! Saving personal data during a backup: messages, MMS attachments and contacts.

use crate::backup::adb::{complete, ended, listed};
use crate::backup::names::file_name;
use crate::disk::{BackupRel, BackupRoot, Staged, file_id, fold_case, safe_name};
use crate::export::mms_tables;
use crate::job::JobError;
use crate::library::{AsOf, Recorder, file_in};
use crate::password::{crypt, hex};
use crate::phone::Device;
use crate::store::{self, plain_size, read_text};
use crate::tools::folded;
use sha2::Digest;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

/// Saves one of the personal data files, sealed when the backup's password protects it.
/// Unchanged text is left as it is; changed text first moves the older copy into the run's
/// history. Written whole to a staging file first, so a full disk never leaves half a file in
/// its place. `before` is called with the file's place just before it changes, and not when it
/// stays as it is; an error from it leaves the older copy in place.
pub(crate) fn keep_data(
    rec: &Recorder,
    path: &Path,
    text: &str,
    before: &mut BeforeChange,
) -> std::io::Result<DataFile> {
    keep_bytes(rec, path, text.as_bytes(), &[], before)
}

/// What is done just before a file of the backup changes: its sum leaves the checksum file (see
/// `checksums::Changing::before`).
pub(crate) type BeforeChange<'a> = dyn FnMut(&Path) -> std::io::Result<()> + 'a;

/// A file saved by [`keep_data`].
pub(crate) struct DataFile {
    /// Where it is, sealed or not.
    pub(crate) at: PathBuf,
    /// The SHA-256 of the copy that was there, when it already held what was to be saved, so
    /// nothing was written; None when the file was written.
    pub(crate) unchanged: Option<String>,
}

/// [`keep_data`] for any bytes. `others` are files the folder lists that `path` may be another
/// name of, in other capitals (see [`one_file`]). The older copy of such a file is kept in
/// history under the name it has, and the new one is saved under `path`, also when it holds the
/// same (see [`Recorder::replace_named`]).
fn keep_bytes(
    rec: &Recorder,
    path: &Path,
    plain: &[u8],
    others: &[PathBuf],
    before: &mut BeforeChange,
) -> std::io::Result<DataFile> {
    let key = rec.seal_for(path);
    let target = match key {
        Some(_) => crypt::sealed_path(path),
        None => path.to_path_buf(),
    };
    // A plain copy left from before the password moves aside too, so only one copy is latest. So
    // does a sealed one the password no longer asks for, such as the list of an app's pieces.
    let locked = store::locked_beside(path).filter(|_| key.is_none());
    let aside = key.map_or(locked.as_deref(), |_| Some(path));
    let named = |at: &Path| others.iter().any(|other| other == at);
    let other_name = |other: &Path, at: &Path| !named(at) && one_file(other, at);
    let older: Vec<&Path> = others
        .iter()
        .map(PathBuf::as_path)
        .filter(|o| other_name(o, &target) || aside.is_some_and(|aside| other_name(o, aside)))
        .collect();
    // A copy there that cannot be read is still replaced, not added. One there under another
    // name is replaced under that name, and this name is new.
    let existed = target.exists() && !older.iter().any(|o| other_name(o, &target));
    let old = existed.then(|| fs::read(&target).ok()).flatten();
    if let Some(old) = old.filter(|old| store::holds(key, &target, old, plain)) {
        return Ok(DataFile {
            at: target,
            unchanged: Some(hex(&sha2::Sha256::digest(&old))),
        });
    }
    let bytes = store::stored_bytes(key, &target, plain)?;
    if let Some(dir) = target.parent() {
        fs::create_dir_all(dir)?;
    }
    // Dropped on any error below, which removes it and leaves the older copy in place.
    let mut staged = Staged::new(&target)?;
    staged.file()?.write_all(&bytes)?;
    before(&target)?;
    rec.replace_named(&target, aside, &older, cfg!(windows), || staged.commit())?;
    if !existed {
        rec.added(&target, bytes.len() as u64);
    }
    Ok(DataFile {
        at: target,
        unchanged: None,
    })
}

/// True when `other` and `path` name one file, as two names that differ only in capitals do on
/// Windows, and on FAT and exFAT drives elsewhere. The drive says so itself; when it cannot tell,
/// two such names count as one file, so a new file is never taken for the older one.
fn one_file(other: &Path, path: &Path) -> bool {
    let name = |p: &Path| p.file_name().map(|n| fold_case(&n.to_string_lossy()));
    match (file_id(other), file_id(path)) {
        (Ok(other), Ok(path)) => other == path,
        _ => path.exists() && name(other) == name(path),
    }
}

/// What saving the picture message attachments did.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Attachments {
    /// Files written this time.
    pub(crate) written: Vec<PathBuf>,
    /// Every attachment file the backup holds, new or from earlier runs.
    pub(crate) held: Vec<PathBuf>,
    /// False when one could not be read from the phone or written here.
    pub(crate) all_saved: bool,
    /// Set when Stop or an unplug ended the reading.
    pub(crate) stop: Option<JobError>,
}

/// Saves the pictures, videos and other files sent in picture messages as `<part id>_<name>`
/// in `dir`, with [`PARTS`] saying which message each belongs to. `mms` is the mms.txt just
/// read, which gives each message's date, and `before` is as for [`keep_data`].
pub(crate) fn mms_attachments(
    phone: &dyn Device,
    dir: &Path,
    rec: &Recorder,
    mms: &str,
    before: &mut BeforeChange,
    saving: &dyn Fn(usize, usize),
) -> Attachments {
    let parts = phone
        .shell(&ended(
            "content query --uri content://mms/part --projection _id:mid:ct:cl",
        ))
        .unwrap_or_default();
    let read = |id: u64| {
        let bytes = phone.exec_out(&read_part(id));
        // Stop or an unplug cuts the read short; a short file would be kept for good.
        match phone.interrupted() {
            Some(why) => Err(why),
            None => Ok(bytes),
        }
    };
    save_attachments(&parts, mms, dir, rec, &read, before, saving)
}

/// The list in `data/mms` of the attachments saved there: one line per part, `<part id>`,
/// `<message id>`, `<message date>`, `<size>` and `<file name>`, split by tabs. Part ids start
/// again after a factory reset and can be reused after a delete, so a file is the part's only
/// while its message and size still match.
pub(crate) const PARTS: &str = "parts.txt";

/// What [`PARTS`] says of one saved attachment.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SavedPart {
    /// The id of its message, and that message's date, as mms.txt gives them.
    pub(crate) mid: String,
    pub(crate) date: String,
    /// Its size in bytes, before any sealing.
    pub(crate) size: u64,
    /// Its file's own name (not sealed) in `data/mms`.
    pub(crate) file: String,
}

/// The parts [`PARTS`] lists, by part id. A line that does not read is left out: its part is
/// read from the phone again.
pub(crate) fn parts_list(text: &str) -> BTreeMap<u64, SavedPart> {
    text.lines()
        .filter_map(|line| {
            let mut f = line.split('\t');
            let id = f.next()?.parse().ok()?;
            let part = SavedPart {
                mid: f.next()?.to_string(),
                date: f.next()?.to_string(),
                size: f.next()?.parse().ok()?,
                file: f.next()?.to_string(),
            };
            f.next().is_none().then_some((id, part))
        })
        .collect()
}

/// One saved picture message attachment of a backup, as of a run: its copy, sealed or not, and
/// what [`PARTS`] says it was saved for, in a backup that lists its attachments.
pub(crate) struct SavedFile {
    pub(crate) at: PathBuf,
    pub(crate) of: Option<SavedPart>,
}

impl SavedFile {
    /// True when this file was saved for part `id`, named `name`, of message `mid` from `date`.
    /// Always true in a backup that does not list its attachments: there the part id is all
    /// there is to go by.
    pub(crate) fn fits(&self, id: &str, mid: &str, date: &str, name: &str) -> bool {
        let Some(of) = &self.of else {
            return true;
        };
        // The backup names a part without a name "part"; its text gives such a name as empty.
        // Backups made before names ending in ".pbenc" got a "_" kept them without it.
        let named = |n: &str| {
            let given = format!("{id}_{n}");
            of.file == file_name(&given) || of.file == safe_name(&given)
        };
        let name = name.trim();
        of.mid == mid && of.date == date && (named(name) || name.is_empty() && named("part"))
    }
}

/// The picture message attachments saved in `data/mms` as of run `version` (None: the latest),
/// by part id, and whether the backup lists them (see [`PARTS`]). A listed backup gives only the
/// files listed whose size still matches, so a file left by an earlier message with the same
/// part id never stands in for another's picture; older backups give every file.
pub(crate) fn saved_attachments(
    root: &Path,
    version: Option<&AsOf>,
) -> (HashMap<String, SavedFile>, bool) {
    let list = file_in(root, version, &format!("data/mms/{PARTS}")).and_then(|at| read_text(&at));
    if let Some(list) = list {
        let files = parts_list(&list)
            .into_iter()
            .filter_map(|(id, p)| {
                let at = file_in(root, version, &format!("data/mms/{}", p.file))?;
                let len = fs::metadata(&at).ok()?.len();
                (plain_size(&at, len) == Some(p.size)).then_some(())?;
                Some((id.to_string(), SavedFile { at, of: Some(p) }))
            })
            .collect();
        return (files, true);
    }
    let dir = root
        .at(&BackupRel::fixed("data"))
        .at(&BackupRel::fixed("mms"));
    let files = crate::disk::walk(&dir, |_| true)
        .files
        .into_iter()
        .filter_map(|f| {
            let part = f.rel.split_once('_')?.0.to_string();
            let at = match version {
                None => f.path,
                Some(v) => v.stored(root, &format!("data/mms/{}", f.rel))?,
            };
            Some((part, SavedFile { at, of: None }))
        })
        .collect();
    (files, false)
}

/// [`PARTS`] as text.
fn parts_text(list: &BTreeMap<u64, SavedPart>) -> String {
    list.iter()
        .map(|(id, p)| format!("{id}\t{}\t{}\t{}\t{}\n", p.mid, p.date, p.size, p.file))
        .collect()
}

/// What follows an attachment's bytes when [`read_part`] read it to the end and the phone printed
/// no error.
const READ_END: &[u8] = b"\n__pb_read=0\n";

/// The shell line that prints the bytes of picture message part `id`, then a line saying
/// whether the phone printed an error or `content read` failed. `content read` says nothing
/// when it fails partway, and `exec-out` mixes its error text into the bytes, so the phone
/// looks at that text, and at its exit code (not 0 when it was killed), itself.
fn read_part(id: u64) -> String {
    format!(
        "{{ e=$(content read --uri content://mms/part/{id} 2>&1 >&3); s=$?; }} 3>&1; case \"$e\" in *Exception*|*Error*) r=1;; *) r=$s;; esac; printf '\\n__pb_read=%s\\n' $r"
    )
}

/// The attachment's own bytes from what [`read_part`] printed; None when the end line is
/// missing (the read was cut short) or says the phone printed an error.
fn split_trailer(said: &[u8]) -> Option<&[u8]> {
    said.strip_suffix(READ_END)
}

/// Files of an earlier message that had this part id leave the latest folder, after `before`
/// takes their sums out, but never the file kept now, which can have an older one's name in
/// other capitals. A move that fails is left for the next run.
fn move_older_parts(
    rec: &Recorder,
    others: &[PathBuf],
    plain: &Path,
    sealed: &Path,
    at: &Path,
    before: &mut BeforeChange,
) {
    for other in others {
        if other.as_path() != plain
            && other.as_path() != sealed
            && !one_file(other, at)
            && before(other).is_ok()
        {
            let _ = rec.move_old(other);
        }
    }
}

/// Words `content read` prints instead of the file when it fails. `exec-out` passes them on as
/// if they were the file.
const READ_FAILED: [&[u8]; 3] = [
    b"Error while accessing provider",
    b"java.lang.",
    b"Exception in thread",
];

/// [`mms_attachments`] for a `content query` listing of parts made by [`ended`], with `read`
/// getting a part's bytes from the phone, or why the job must end. A listing that did not end
/// well, or a row in it that does not read as a part, keeps `all_saved` false.
fn save_attachments(
    parts: &str,
    mms: &str,
    dir: &Path,
    rec: &Recorder,
    read: &dyn Fn(u64) -> Result<Vec<u8>, JobError>,
    before: &mut BeforeChange,
    saving: &dyn Fn(usize, usize),
) -> Attachments {
    let mut out = Attachments {
        all_saved: true,
        ..Attachments::default()
    };
    let Some(parts) = complete(parts).filter(|p| listed(p)) else {
        out.all_saved = false;
        return out;
    };
    let dates: HashMap<String, String> = mms_tables(mms)
        .map(|(messages, ..)| messages.into_iter().map(|m| (m[0].clone(), m[1].clone())))
        .into_iter()
        .flatten()
        .collect();
    let list_path = dir.at(&BackupRel::fixed(PARTS));
    // Only a list not there yet starts empty: one that cannot be read must not be replaced by
    // a shorter one, so nothing is saved and the summary says some were not.
    let mut list = match crate::store::read_file(&list_path) {
        Ok(bytes) => match std::str::from_utf8(&bytes) {
            Ok(text) => parts_list(text),
            Err(_) => {
                out.all_saved = false;
                return out;
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
        Err(_) => {
            out.all_saved = false;
            return out;
        }
    };
    let list_before = list.clone();
    let mut by_id: HashMap<u64, Vec<PathBuf>> = HashMap::new();
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if let Some(id) = name.split_once('_').and_then(|(id, _)| id.parse().ok()) {
            by_id.entry(id).or_default().push(entry.path());
        }
    }
    // Each picture is counted as it is reached, whether it is read or already saved.
    let total = parts
        .lines()
        .filter(|row| matches!(mms_part(row), PartRow::File(..)))
        .count();
    let mut reached = 0usize;
    for row in parts.lines() {
        let (id, mid, name) = match mms_part(row) {
            PartRow::File(id, mid, name) => (id, mid, name),
            PartRow::Skipped => continue,
            PartRow::Unreadable => {
                out.all_saved = false;
                continue;
            }
        };
        saving(reached, total);
        reached = reached.saturating_add(1);
        let Some(part) = BackupRel::new(&file_name(&format!("{id}_{name}"))) else {
            out.all_saved = false;
            continue;
        };
        let plain = dir.at(&part);
        let sealed = crypt::sealed_path(&plain);
        let others = by_id.get(&id).map_or(&[][..], Vec::as_slice);
        let file = plain.file_name().unwrap_or_default().to_string_lossy();
        let date = dates.get(mid).map_or("", String::as_str);
        // A saved part is read again unless the list says it is this message's, and its file is
        // still the size it was saved at, in the form the backup's password asks for: a plain
        // copy left from before a password is sealed now. Its file is then read for nothing else.
        let form = match rec.seal_for(&plain) {
            Some(_) => &sealed,
            None => &plain,
        };
        let held = list
            .get(&id)
            .filter(|p| p.mid == mid && p.date == date && p.file == file)
            .filter(|p| fs::metadata(form).is_ok_and(|m| plain_size(form, m.len()) == Some(p.size)))
            .map(|_| form);
        if let Some(there) = held {
            // Any that an earlier run could not move.
            move_older_parts(rec, others, &plain, &sealed, there, before);
            out.held.push(there.clone());
            continue;
        }
        let said = match read(id) {
            Ok(said) => said,
            Err(why) => {
                out.stop = Some(why);
                break;
            }
        };
        let Some(bytes) =
            split_trailer(&said).filter(|b| !READ_FAILED.iter().any(|e| b.starts_with(e)))
        else {
            out.all_saved = false;
            continue;
        };
        // An empty part is saved too: picture messages can hold an empty file. An older copy
        // goes into the run's history first.
        let Ok(DataFile { at, unchanged }) = keep_bytes(rec, &plain, bytes, others, before) else {
            out.all_saved = false;
            continue;
        };
        move_older_parts(rec, others, &plain, &sealed, &at, before);
        if unchanged.is_none() {
            out.written.push(at.clone());
        }
        out.held.push(at);
        list.insert(
            id,
            SavedPart {
                mid: mid.to_string(),
                date: date.to_string(),
                size: bytes.len() as u64,
                file: file.into_owned(),
            },
        );
    }
    if out.stop.is_none() && total > 0 {
        saving(total, total);
    }
    // Also after a Stop: the list must name the files saved so far.
    if list != list_before {
        match keep_data(rec, &list_path, &parts_text(&list), before) {
            Ok(saved) => out.written.push(saved.at),
            Err(_) => out.all_saved = false,
        }
    }
    out.held.extend(crate::store::stored(&list_path));
    out
}

/// The note when checksums.sha256 could not be updated.
pub fn sums_lost(e: &std::io::Error) -> String {
    format!(
        "The checksum file could not be saved ({e}), so Verify may report this backup's new files as problems."
    )
}

/// One line of the listing of picture message parts.
#[derive(Debug, PartialEq)]
enum PartRow<'a> {
    /// A picture, video or other file: its part id, its message's id and its name.
    File(u64, &'a str, &'a str),
    /// Message text or layout, whose text is already in mms.txt, an empty line, or "No result".
    Skipped,
    /// A line that does not read as a part.
    Unreadable,
}

/// Reads `Row: 2 _id=3, mid=1, ct=image/jpeg, cl=pic.jpg` as the file (3, "1", "pic.jpg").
fn mms_part(row: &str) -> PartRow<'_> {
    if row.trim().is_empty() || row.starts_with("No result") {
        return PartRow::Skipped;
    }
    let read = || {
        let rest = row.strip_prefix("Row: ")?.split_once(' ')?.1;
        let (id, rest) = rest.strip_prefix("_id=")?.split_once(", mid=")?;
        let (mid, rest) = rest.split_once(", ct=")?;
        let (ct, cl) = rest.split_once(", cl=")?;
        Some((id.parse::<u64>().ok()?, mid, ct, cl))
    };
    match read() {
        None => PartRow::Unreadable,
        Some((_, _, "NULL" | "text/plain" | "application/smil", _)) => PartRow::Skipped,
        Some((id, mid, _, "NULL")) => PartRow::File(id, mid, "part"),
        Some((id, mid, _, cl)) => PartRow::File(id, mid, cl.trim()),
    }
}

const CONTACT_MIME: &str = "vnd.android.cursor.item/";

/// One saved contact's details, built from its data rows as a vCard 3.0 card.
#[derive(Default)]
struct Card {
    name: String,
    name_row: String,
    name_parts: Option<[String; 5]>,
    lines: Vec<String>,
    seen: HashSet<String>,
}

/// One saved contact data row, with its data1 to data15 columns.
struct ContactRow {
    id: u64,
    kind: String,
    name: String,
    data: [String; 16],
}

impl ContactRow {
    fn data(&self, n: usize) -> &str {
        self.data.get(n).map_or("", String::as_str)
    }
}

fn empty_data() -> [String; 16] {
    std::array::from_fn(|_| String::new())
}

fn json_text(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

fn contact_row(id: &str, kind: &str, name: &str, data: [String; 16]) -> Option<ContactRow> {
    Some(ContactRow {
        id: id.parse().ok()?,
        kind: kind.to_string(),
        name: name.to_string(),
        data,
    })
}

fn row_from_json(item: &serde_json::Value) -> Option<ContactRow> {
    let text = |key: &str| item.get(key).map(json_text).unwrap_or_default();
    let mut data = empty_data();
    for n in 1..=15 {
        if let Some(value) = item.get(format!("data{n}"))
            && let Some(slot) = data.get_mut(n)
        {
            *slot = json_text(value);
        }
    }
    contact_row(
        &text("contact_id"),
        &text("mimetype"),
        &text("display_name"),
        data,
    )
}

/// Contact rows from the helper's JSON when saved, else the `content query` text.
fn contact_rows(json: Option<&str>, text: &str) -> Vec<ContactRow> {
    let parsed = json.and_then(|j| serde_json::from_str::<serde_json::Value>(j).ok());
    if let Some(items) = parsed.as_ref().and_then(serde_json::Value::as_array) {
        let rows: Vec<ContactRow> = items.iter().filter_map(row_from_json).collect();
        if !rows.is_empty() {
            return rows;
        }
    }
    crate::export::rows(text, &["contact_id", "mimetype", "display_name", "data1"])
        .into_iter()
        .filter_map(|[id, mime, name, value]| {
            let mut data = empty_data();
            if let Some(slot) = data.get_mut(1) {
                *slot = value;
            }
            contact_row(&id, &mime, &name, data)
        })
        .collect()
}

fn add_line(card: &mut Card, line: String) {
    if card.seen.insert(line.clone()) {
        card.lines.push(line);
    }
}

fn add_value(card: &mut Card, prop: &str, value: &str) {
    if !value.is_empty() {
        add_line(card, format!("{prop}:{}", vcard_escape(value)));
    }
}

fn add_structured(card: &mut Card, prop: &str, parts: &[&str]) {
    if parts.iter().all(|p| p.is_empty()) {
        return;
    }
    let parts: Vec<String> = parts.iter().map(|p| vcard_escape(p)).collect();
    add_line(card, format!("{prop}:{}", parts.join(";")));
}

/// Turns saved contact rows into a vCard 3.0 file that Google Contacts and phones can import:
/// every saved contact, with its phone numbers, emails, addresses, company, title, birthday,
/// notes and other saved details. Uses the helper's JSON when it is there, else the text rows.
pub(crate) fn vcard(json: Option<&str>, text: &str) -> String {
    let mut cards: BTreeMap<u64, Card> = BTreeMap::new();
    for row in contact_rows(json, text) {
        let card = cards.entry(row.id).or_default();
        if card.name.is_empty() && !row.name.is_empty() {
            card.name = row.name.clone();
        }
        let kind = row.kind.strip_prefix(CONTACT_MIME).unwrap_or(&row.kind);
        match kind {
            "name" => {
                if card.name_row.is_empty() {
                    card.name_row = row.data(1).to_string();
                }
                let parts = [
                    row.data(3),
                    row.data(2),
                    row.data(5),
                    row.data(4),
                    row.data(6),
                ];
                if card.name_parts.is_none() && parts.iter().any(|p| !p.is_empty()) {
                    card.name_parts = Some(parts.map(str::to_string));
                }
            }
            "phone_v2" => add_value(card, "TEL", row.data(1)),
            "email_v2" => add_value(card, "EMAIL", row.data(1)),
            "postal-address_v2" => {
                let parts = [
                    row.data(5),
                    row.data(6),
                    row.data(4),
                    row.data(7),
                    row.data(8),
                    row.data(9),
                    row.data(10),
                ];
                if parts.iter().any(|p| !p.is_empty()) {
                    add_structured(card, "ADR", &parts);
                } else if !row.data(1).is_empty() {
                    add_line(card, format!("ADR:;;{};;;;", vcard_escape(row.data(1))));
                }
            }
            "organization" => {
                let company = row.data(1);
                let department = row.data(5);
                if !company.is_empty() || !department.is_empty() {
                    let line = if department.is_empty() {
                        format!("ORG:{}", vcard_escape(company))
                    } else {
                        format!("ORG:{};{}", vcard_escape(company), vcard_escape(department))
                    };
                    add_line(card, line);
                }
                add_value(card, "TITLE", row.data(4));
            }
            "note" => add_value(card, "NOTE", row.data(1)),
            "nickname" => add_value(card, "NICKNAME", row.data(1)),
            "website" => add_value(card, "URL", row.data(1)),
            "im" => add_value(card, "IMPP", row.data(1)),
            "contact_event" => {
                let prop = match row.data(2).trim() {
                    "3" => "BDAY",
                    "1" => "X-ANNIVERSARY",
                    _ => "X-CONTACT-EVENT",
                };
                add_value(card, prop, row.data(1));
            }
            "relation" => add_value(card, "X-RELATION", row.data(1)),
            "sip_address" => add_value(card, "X-SIP", row.data(1)),
            _ => {}
        }
    }
    let mut out = String::new();
    for card in cards.into_values() {
        let name = if card.name.is_empty() {
            &card.name_row
        } else {
            &card.name
        };
        if name.is_empty() && card.lines.is_empty() {
            continue;
        }
        out += "BEGIN:VCARD\r\nVERSION:3.0\r\n";
        let fn_line = format!("FN:{}", vcard_escape(name));
        out += &format!("{}\r\n", folded(&fn_line));
        let n_line = match &card.name_parts {
            Some(parts) => {
                let parts: Vec<String> = parts.iter().map(|p| vcard_escape(p)).collect();
                format!("N:{}", parts.join(";"))
            }
            None => format!("N:;{};;;", vcard_escape(name)),
        };
        out += &format!("{}\r\n", folded(&n_line));
        for line in &card.lines {
            out += &format!("{}\r\n", folded(line));
        }
        out += "END:VCARD\r\n";
    }
    out
}

fn vcard_escape(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace(',', "\\,")
        .replace(';', "\\;")
        .replace('\r', "")
        .replace('\n', "\\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disk::{After, cut_off};
    use crate::job::JobError;

    /// [`super::keep_data`] in a backup with no sums to take out first.
    fn keep_data(rec: &Recorder, path: &Path, text: &str) -> std::io::Result<DataFile> {
        super::keep_data(rec, path, text, &mut |_| Ok(()))
    }

    /// [`super::save_attachments`] in a backup with no sums to take out first.
    fn save_attachments(
        parts: &str,
        mms: &str,
        dir: &Path,
        rec: &Recorder,
        read: &dyn Fn(u64) -> Result<Vec<u8>, JobError>,
        saving: &dyn Fn(usize, usize),
    ) -> Attachments {
        super::save_attachments(parts, mms, dir, rec, read, &mut |_| Ok(()), saving)
    }

    /// Runs the read line on this computer's shell, with `content` printing half a file and
    /// then ending with `code` and no error text, as when the phone kills it.
    #[cfg(unix)]
    #[test]
    fn an_attachment_read_killed_with_no_error_text_is_not_saved() {
        let run = |code: u8| {
            let line = format!(
                "content() {{ printf half; return {code}; }}; {}",
                read_part(5)
            );
            std::process::Command::new("sh")
                .arg("-c")
                .arg(line)
                .output()
                .unwrap()
                .stdout
        };

        assert_eq!(split_trailer(&run(0)), Some(&b"half"[..]));
        assert_eq!(split_trailer(&run(137)), None);
    }

    #[test]
    fn writes_vcards() {
        let rows = "Row: 0 contact_id=7, mimetype=vnd.android.cursor.item/phone_v2, display_name=Ann; Lee, data1=+1 555\n\
            Row: 1 contact_id=7, mimetype=vnd.android.cursor.item/phone_v2, display_name=Ann; Lee, data1=+1 555\n\
            Row: 2 contact_id=7, mimetype=vnd.android.cursor.item/email_v2, display_name=Ann; Lee, data1=ann@x.com\n\
            Row: 3 contact_id=7, mimetype=vnd.android.cursor.item/name, display_name=Ann; Lee, data1=Ann\n\
            Row: 4 contact_id=9, mimetype=vnd.android.cursor.item/phone_v2, display_name=NULL, data1=112\n\
            Row: 5 contact_id=10, mimetype=vnd.android.cursor.item/note, display_name=Bo, data1=line one\n\
            line two\n\
            Row: 6 contact_id=11, mimetype=vnd.android.cursor.item/name, display_name=Only Name, data1=Only Name";
        assert_eq!(
            vcard(None, rows),
            "BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Ann\\; Lee\r\nN:;Ann\\; Lee;;;\r\nTEL:+1 555\r\nEMAIL:ann@x.com\r\nEND:VCARD\r\n\
             BEGIN:VCARD\r\nVERSION:3.0\r\nFN:\r\nN:;;;;\r\nTEL:112\r\nEND:VCARD\r\n\
             BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Bo\r\nN:;Bo;;;\r\nNOTE:line one\\nline two\r\nEND:VCARD\r\n\
             BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Only Name\r\nN:;Only Name;;;\r\nEND:VCARD\r\n"
        );
        assert_eq!(vcard_escape("a\r\nb"), "a\\nb");
    }

    #[test]
    fn writes_every_saved_detail_from_the_helper_json() {
        let json = r#"[
            {"contact_id":"7","mimetype":"vnd.android.cursor.item/name","display_name":"Ann; Lee","data1":"Ann; Lee","data2":"Ann","data3":"Lee"},
            {"contact_id":"7","mimetype":"vnd.android.cursor.item/phone_v2","display_name":"Ann; Lee","data1":"+1 555,0100"},
            {"contact_id":"7","mimetype":"vnd.android.cursor.item/postal-address_v2","display_name":"Ann; Lee","data1":"1 High St\nTown","data4":"1 High St","data5":"PO 7","data7":"Town","data9":"12345","data10":"UK"},
            {"contact_id":"7","mimetype":"vnd.android.cursor.item/organization","display_name":"Ann; Lee","data1":"Acme, Inc.","data4":"Boss","data5":"Labs; R&D"},
            {"contact_id":"7","mimetype":"vnd.android.cursor.item/contact_event","display_name":"Ann; Lee","data1":"1990-05-12","data2":"3"},
            {"contact_id":"7","mimetype":"vnd.android.cursor.item/note","display_name":"Ann; Lee","data1":"line one\nline two"}
        ]"#;
        let got = vcard(Some(json), "");
        assert_eq!(
            got,
            "BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Ann\\; Lee\r\nN:Lee;Ann;;;\r\nTEL:+1 555\\,0100\r\n\
             ADR:PO 7;;1 High St;Town;;12345;UK\r\nORG:Acme\\, Inc.;Labs\\; R&D\r\nTITLE:Boss\r\n\
             BDAY:1990-05-12\r\nNOTE:line one\\nline two\r\nEND:VCARD\r\n"
        );
    }

    #[test]
    fn an_address_with_only_its_formatted_text_still_goes_in() {
        let json = r#"[{"contact_id":"7","mimetype":"vnd.android.cursor.item/postal-address_v2","display_name":"Bo","data1":"9 Low Rd\nTown"}]"#;
        let got = vcard(Some(json), "");
        assert!(got.contains("ADR:;;9 Low Rd\\nTown;;;;\r\n"), "{got}");
    }

    #[test]
    fn long_lines_fold_without_splitting_a_character() {
        let note = "é".repeat(60);
        let json = format!(
            r#"[{{"contact_id":"7","mimetype":"vnd.android.cursor.item/note","display_name":"Bo","data1":"{note}"}}]"#
        );
        let got = vcard(Some(&json), "");
        assert!(
            got.lines().all(|l| l.len() <= 75),
            "a line is longer than 75 bytes: {got:?}"
        );
        assert!(got.replace("\r\n ", "").contains(&note), "{got:?}");
    }

    #[test]
    fn reads_mms_parts() {
        let cases = [
            (
                "Row: 2 _id=3, mid=1, ct=image/jpeg, cl=pic.jpg",
                PartRow::File(3, "1", "pic.jpg"),
            ),
            (
                "Row: 3 _id=4, mid=1, ct=video/mp4, cl=NULL",
                PartRow::File(4, "1", "part"),
            ),
            (
                "Row: 5 _id=6, mid=2, ct=image/png, cl=a, b.png",
                PartRow::File(6, "2", "a, b.png"),
            ),
            (
                "Row: 1 _id=2, mid=1, ct=text/plain, cl=NULL",
                PartRow::Skipped,
            ),
            ("Row: 0 _id=1, mid=1, ct=NULL, cl=NULL", PartRow::Skipped),
            ("No result found.", PartRow::Skipped),
            (
                "Row: 4 _id=x, mid=1, ct=image/png, cl=a.png",
                PartRow::Unreadable,
            ),
            ("second line of a name.png", PartRow::Unreadable),
        ];
        for (row, want) in cases {
            assert_eq!(mms_part(row), want, "{row}");
        }
    }

    /// Two picture messages: 4, sent at 100, and 9, sent at 200.
    const MMS: &str = "Row: 0 _id=4, date=100, msg_box=1, sub=NULL\nRow: 1 _id=9, date=200, msg_box=1, sub=NULL\n\nParts:\n\nAddresses:\n";

    /// Message 4's two attachments, as the phone lists them.
    const LISTING: &str = "Row: 0 _id=1, mid=4, ct=image/jpeg, cl=a.jpg\nRow: 1 _id=2, mid=4, ct=image/png, cl=b.png\n\n__pb_end=0\n";

    /// What the phone prints for an attachment `bytes` read to the end with no error.
    fn whole(bytes: &[u8]) -> Vec<u8> {
        [bytes, READ_END].concat()
    }

    /// A backup with a run started, and its `data/mms` folder.
    fn backup() -> (tempfile::TempDir, PathBuf, Recorder) {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("data").join("mms");
        fs::create_dir_all(&dir).unwrap();
        let rec = Recorder::start(root.path(), "test").unwrap();
        (root, dir, rec)
    }

    /// Part 1 saved earlier as `1_a.jpg`, holding `bytes`, as an attachment of `message` sent at `date`.
    fn saved_before(dir: &Path, bytes: &str, message: &str, date: &str) {
        fs::write(dir.join("1_a.jpg"), bytes).unwrap();
        let line = format!("1\t{message}\t{date}\t{}\t1_a.jpg\n", bytes.len());
        fs::write(dir.join(PARTS), line).unwrap();
    }

    #[test]
    fn an_unchanged_part_is_not_read_again() {
        let (_root, dir, rec) = backup();
        saved_before(&dir, "saved before", "4", "100");
        let read = |id: u64| match id {
            1 => panic!("part 1 is read again"),
            _ => Ok(whole(format!("part {id}").as_bytes())),
        };

        let got = save_attachments(LISTING, MMS, &dir, &rec, &read, &|_, _| {});

        assert!(got.all_saved && got.stop.is_none());
        assert_eq!(got.written, [dir.join("2_b.png"), dir.join(PARTS)]);
        assert_eq!(got.held[..2], [dir.join("1_a.jpg"), dir.join("2_b.png")]);
        assert_eq!(fs::read_to_string(dir.join("2_b.png")).unwrap(), "part 2");
    }

    #[test]
    fn a_list_of_parts_that_cannot_be_read_stays_as_it_was() {
        let (_root, dir, rec) = backup();
        // Not text: it cannot be read as a list, nor be replaced by an empty one.
        let unreadable = b"1\t4\t100\t3\t1_a.jpg\n\xff\xfe\n".to_vec();
        fs::write(dir.join(PARTS), &unreadable).unwrap();
        let read = |id: u64| -> Result<Vec<u8>, JobError> {
            panic!("part {id} is read with no list to keep it in")
        };

        let got = save_attachments(LISTING, MMS, &dir, &rec, &read, &|_, _| {});

        assert!(!got.all_saved);
        assert!(got.written.is_empty(), "{:?}", got.written);
        assert_eq!(fs::read(dir.join(PARTS)).unwrap(), unreadable);
    }

    #[test]
    fn a_plain_attachment_is_sealed_once_the_backup_has_a_password() {
        use crate::password::{Scope, set_password};
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("data/mms");
        fs::create_dir_all(&dir).unwrap();
        saved_before(&dir, "saved before", "4", "100");
        set_password(root.path(), "pw", Scope::Data).unwrap();
        let rec = Recorder::start(root.path(), "test").unwrap();
        let read = |id: u64| match id {
            1 => Ok(whole(b"saved before")),
            _ => Ok(whole(format!("part {id}").as_bytes())),
        };

        let got = save_attachments(LISTING, MMS, &dir, &rec, &read, &|_, _| {});
        rec.finish();

        assert!(got.all_saved);
        assert!(dir.join("1_a.jpg.pbenc").exists());
        assert!(!dir.join("1_a.jpg").exists());
        let kept = crate::library::runs(root.path())
            .into_iter()
            .flat_map(|r| r.replaced)
            .any(|r| r.path.as_str() == "data/mms/1_a.jpg");
        assert!(kept, "the plain copy is not in history");
        crate::password::forget(root.path());
    }

    #[test]
    fn an_attachment_named_like_a_sealed_copy_is_saved_under_another_name() {
        let (_root, dir, rec) = backup();
        let parts = "Row: 0 _id=3, mid=4, ct=application/octet-stream, cl=x.pbenc\n\n__pb_end=0\n";

        let got = save_attachments(
            parts,
            MMS,
            &dir,
            &rec,
            &|_| Ok(whole(b"not sealed")),
            &|_, _| {},
        );

        assert!(got.all_saved);
        assert_eq!(
            fs::read_to_string(dir.join("3_x.pbenc_")).unwrap(),
            "not sealed"
        );
        assert!(!dir.join("3_x.pbenc").exists());
    }

    #[test]
    fn a_reused_part_id_from_another_message_is_read_again() {
        let (_root, dir, rec) = backup();
        saved_before(&dir, "old photo", "4", "100");
        let parts = "Row: 0 _id=1, mid=9, ct=image/jpeg, cl=a.jpg\n\n__pb_end=0\n";

        let got = save_attachments(
            parts,
            MMS,
            &dir,
            &rec,
            &|_| Ok(whole(b"new photo")),
            &|_, _| {},
        );

        assert!(got.all_saved);
        assert_eq!(
            fs::read_to_string(dir.join("1_a.jpg")).unwrap(),
            "new photo"
        );
        let list = parts_list(&fs::read_to_string(dir.join(PARTS)).unwrap());
        assert_eq!(
            (list[&1].mid.as_str(), list[&1].date.as_str()),
            ("9", "200")
        );
    }

    #[test]
    fn a_listed_file_fits_only_its_own_message() {
        let file = SavedFile {
            at: PathBuf::from("1_a.jpg"),
            of: parts_list("1\t4\t100\t3\t1_a.jpg\n").remove(&1),
        };

        let fits = [
            ("4", "100", "a.jpg"),
            ("9", "100", "a.jpg"),
            ("4", "200", "a.jpg"),
            ("4", "100", "b.jpg"),
        ]
        .map(|(mid, date, name)| file.fits("1", mid, date, name));

        assert_eq!(fits, [true, false, false, false]);
    }

    #[test]
    fn a_listed_file_whose_size_changed_is_left_out() {
        let (root, dir, _rec) = backup();
        saved_before(&dir, "photo", "4", "100");
        fs::write(dir.join("1_a.jpg"), "cut").unwrap();

        let (files, listed) = saved_attachments(root.path(), None);

        assert_eq!((files.len(), listed), (0, true));
    }

    #[test]
    fn an_older_version_gives_the_attachment_listed_then() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("data").join("mms");
        fs::create_dir_all(&dir).unwrap();
        saved_before(&dir, "old photo", "4", "100");
        let rec = Recorder::named(root.path(), "r1", 1);
        rec.added(&dir.join("1_a.jpg"), 9);
        rec.finish();
        let rec = Recorder::named(root.path(), "r2", 2);
        let parts = "Row: 0 _id=1, mid=9, ct=image/jpeg, cl=a.jpg\n\n__pb_end=0\n";
        save_attachments(
            parts,
            MMS,
            &dir,
            &rec,
            &|_| Ok(whole(b"new photo")),
            &|_, _| {},
        );
        rec.finish();
        let first = crate::library::as_of(root.path(), "r1").unwrap();

        let (files, _) = saved_attachments(root.path(), Some(&first));

        let file = &files["1"];
        assert!(file.fits("1", "4", "100", "a.jpg"));
        assert_eq!(fs::read(&file.at).unwrap(), b"old photo");
    }

    #[test]
    fn the_replaced_attachment_goes_to_history() {
        let (root, dir, rec) = backup();
        saved_before(&dir, "old photo", "4", "100");
        let parts = "Row: 0 _id=1, mid=9, ct=image/jpeg, cl=a.jpg\n\n__pb_end=0\n";

        save_attachments(
            parts,
            MMS,
            &dir,
            &rec,
            &|_| Ok(whole(b"new photo")),
            &|_, _| {},
        );
        rec.finish();

        let runs = crate::library::runs(root.path());
        let kept: Vec<&str> = runs[0].replaced.iter().map(|r| r.path.as_str()).collect();
        assert!(kept.contains(&"data/mms/1_a.jpg"), "{kept:?}");
    }

    #[test]
    fn an_older_file_with_the_same_part_id_leaves_the_latest_folder() {
        let (_root, dir, rec) = backup();
        fs::write(dir.join("1_old.jpg"), "old photo").unwrap();

        let got = save_attachments(LISTING, MMS, &dir, &rec, &|_| Ok(whole(b"new")), &|_, _| {});

        assert!(got.all_saved);
        assert!(!dir.join("1_old.jpg").exists());
        assert!(dir.join("1_a.jpg").exists());
    }

    /// A new picture takes an older one's part id under quite another name. The older one's move
    /// fails once; after the next run, with the new picture held, only the new one is left and
    /// the older one is in that run's history.
    #[test]
    fn an_older_picture_left_behind_moves_on_the_next_run() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("data").join("mms");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("1_old.jpg"), "old photo").unwrap();
        fs::write(dir.join(PARTS), "1\t4\t100\t9\t1_old.jpg\n").unwrap();
        let parts = "Row: 0 _id=1, mid=9, ct=image/jpeg, cl=a.jpg\n\n__pb_end=0\n";
        let rec = Recorder::named(root.path(), "r1", 1);
        let got = super::save_attachments(
            parts,
            MMS,
            &dir,
            &rec,
            &|_| Ok(whole(b"new photo")),
            &mut |path| match path.ends_with("1_old.jpg") {
                true => Err(std::io::Error::other("the move failed once")),
                false => Ok(()),
            },
            &|_, _| {},
        );
        assert!(got.all_saved);
        assert_eq!(
            fs::read_to_string(dir.join("1_old.jpg")).unwrap(),
            "old photo"
        );
        assert_eq!(
            fs::read_to_string(dir.join("1_a.jpg")).unwrap(),
            "new photo"
        );
        rec.finish();

        let rec = Recorder::named(root.path(), "r2", 2);
        let got = super::save_attachments(
            parts,
            MMS,
            &dir,
            &rec,
            &|_| panic!("the new picture is held"),
            &mut |_| Ok(()),
            &|_, _| {},
        );
        rec.finish();
        assert!(got.all_saved);
        assert!(!dir.join("1_old.jpg").exists());
        assert_eq!(
            fs::read_to_string(dir.join("1_a.jpg")).unwrap(),
            "new photo"
        );
        assert_eq!(
            fs::read(root.path().join("history/r2/data/mms/1_old.jpg")).unwrap(),
            b"old photo"
        );
        let old = crate::library::as_of(root.path(), "r1").unwrap();
        let kept = old.file(root.path(), "data/mms/1_old.jpg").unwrap();
        assert_eq!(fs::read(kept).unwrap(), b"old photo");
    }

    /// Also when the two pictures hold the same: the list names the new one as it is in the folder.
    #[test]
    fn the_same_picture_named_in_other_capitals_is_saved_under_its_new_name() {
        let (root, dir, rec) = backup();
        fs::write(dir.join("1_A.JPG"), "photo").unwrap();

        let got = save_attachments(
            LISTING,
            MMS,
            &dir,
            &rec,
            &|_| Ok(whole(b"photo")),
            &|_, _| {},
        );
        rec.finish();

        assert!(got.all_saved);
        let mut names: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        names.sort();
        assert_eq!(names, ["1_a.jpg", "2_b.png", PARTS]);
        let run = crate::library::runs(root.path()).remove(0);
        let kept: Vec<&str> = run.replaced.iter().map(|r| r.path.as_str()).collect();
        assert_eq!(kept, ["data/mms/1_A.JPG"]);
        // A second backup with nothing left over asks nothing and moves nothing.
        let rec = Recorder::start(root.path(), "test").unwrap();
        let mut asked = Vec::new();
        let got = super::save_attachments(
            LISTING,
            MMS,
            &dir,
            &rec,
            &|_| panic!("a held picture is read again"),
            &mut |path| {
                asked.push(path.to_path_buf());
                Ok(())
            },
            &|_, _| {},
        );
        rec.finish();
        assert!(got.all_saved);
        assert!(got.written.is_empty(), "{:?}", got.written);
        assert!(asked.is_empty(), "{asked:?}");
        assert_eq!(crate::library::runs(root.path()).len(), 1);
    }

    /// On a drive that ignores capitals, the held picture is the one the folder lists under other
    /// capitals. On a drive that tells them apart, the held picture is missing, so the part is read
    /// again: the new one takes its name and the older one leaves.
    #[test]
    fn a_held_picture_is_not_moved_when_the_folder_lists_it_in_other_capitals() {
        let (root, dir, rec) = backup();
        fs::write(dir.join("1_A.JPG"), "old").unwrap();
        fs::write(dir.join(PARTS), "1\t4\t100\t3\t1_a.jpg\n").unwrap();
        let parts = "Row: 0 _id=1, mid=4, ct=image/jpeg, cl=a.jpg\n\n__pb_end=0\n";
        let ignores = crate::disk::ignores_case(&dir);
        let read = |_: u64| {
            assert!(!ignores, "the held picture is read again");
            Ok(whole(b"new"))
        };
        let mut before = |_: &Path| {
            assert!(!ignores, "the held picture is touched");
            Ok(())
        };
        let got = super::save_attachments(parts, MMS, &dir, &rec, &read, &mut before, &|_, _| {});
        rec.finish();

        assert!(got.all_saved);
        if ignores {
            assert_eq!(fs::read_to_string(dir.join("1_A.JPG")).unwrap(), "old");
            assert!(got.written.is_empty(), "{:?}", got.written);
            assert!(crate::library::runs(root.path()).is_empty());
        } else {
            assert_eq!(fs::read_to_string(dir.join("1_a.jpg")).unwrap(), "new");
            assert!(!dir.join("1_A.JPG").exists());
            let run = crate::library::runs(root.path()).remove(0);
            let kept: Vec<&str> = run.replaced.iter().map(|r| r.path.as_str()).collect();
            assert_eq!(kept, ["data/mms/1_A.JPG"]);
        }
    }

    #[test]
    fn an_empty_attachment_that_read_cleanly_is_saved() {
        let (_root, dir, rec) = backup();

        let got = save_attachments(LISTING, MMS, &dir, &rec, &|_| Ok(whole(b"")), &|_, _| {});

        assert!(got.all_saved);
        assert_eq!(got.held[..2], [dir.join("1_a.jpg"), dir.join("2_b.png")]);
        assert_eq!(fs::metadata(dir.join("1_a.jpg")).unwrap().len(), 0);
    }

    #[test]
    fn a_read_without_its_end_line_is_not_saved() {
        let (_root, dir, rec) = backup();

        let got = save_attachments(
            LISTING,
            MMS,
            &dir,
            &rec,
            &|_| Ok(b"half a pho".to_vec()),
            &|_, _| {},
        );

        assert!(!got.all_saved);
        assert!(got.held.is_empty());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
    }

    #[test]
    fn a_read_that_reports_an_error_is_not_saved() {
        let (_root, dir, rec) = backup();
        let read = |_| Ok(b"half a pho\n__pb_read=1\n".to_vec());

        let got = save_attachments(LISTING, MMS, &dir, &rec, &read, &|_, _| {});

        assert!(!got.all_saved);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
    }

    #[test]
    fn an_error_printed_by_the_phone_is_not_saved_as_the_file() {
        let (_root, dir, rec) = backup();
        let read = |_| Ok(whole(b"Error while accessing provider:mms"));

        let got = save_attachments(LISTING, MMS, &dir, &rec, &read, &|_, _| {});

        assert!(!got.all_saved);
        assert!(got.held.is_empty());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
    }

    #[test]
    fn a_failed_parts_listing_is_not_all_saved() {
        let (_root, dir, rec) = backup();
        let failed = "Row: 0 _id=1, mid=4, ct=image/jpeg, cl=a.jpg\n\n__pb_end=1\n";

        let got = save_attachments(
            failed,
            MMS,
            &dir,
            &rec,
            &|_| panic!("nothing to read"),
            &|_, _| {},
        );

        assert!(!got.all_saved);
    }

    #[test]
    fn an_unreadable_part_row_is_not_all_saved() {
        let (_root, dir, rec) = backup();
        let parts = "Row: 0 _id=?, mid=4, ct=image/jpeg, cl=a.jpg\nRow: 1 _id=2, mid=4, ct=image/png, cl=b.png\n\n__pb_end=0\n";

        let got = save_attachments(parts, MMS, &dir, &rec, &|_| Ok(whole(b"b")), &|_, _| {});

        assert!(!got.all_saved);
        assert_eq!(got.held[0], dir.join("2_b.png"));
    }

    #[test]
    fn text_and_layout_parts_are_still_skipped_quietly() {
        let (_root, dir, rec) = backup();
        let parts = "Row: 0 _id=1, mid=4, ct=application/smil, cl=smil.xml\nRow: 1 _id=2, mid=4, ct=text/plain, cl=text_0.txt\n\n__pb_end=0\n";

        let got = save_attachments(
            parts,
            MMS,
            &dir,
            &rec,
            &|_| panic!("nothing to read"),
            &|_, _| {},
        );

        assert!(got.all_saved);
        assert!(got.held.is_empty());
    }

    #[test]
    fn stop_while_reading_saves_nothing_more() {
        let (_root, dir, rec) = backup();
        let read = |id: u64| match id {
            1 => Ok(whole(b"one")),
            _ => Err(JobError::Stopped),
        };

        let got = save_attachments(LISTING, MMS, &dir, &rec, &read, &|_, _| {});

        assert_eq!(got.stop, Some(JobError::Stopped));
        assert_eq!(got.written, [dir.join("1_a.jpg"), dir.join(PARTS)]);
        assert!(!dir.join("2_b.png").exists());
        let list = parts_list(&fs::read_to_string(dir.join(PARTS)).unwrap());
        assert_eq!(list.keys().collect::<Vec<_>>(), [&1]);
    }

    #[test]
    fn keep_data_moves_changed_text_into_history_and_leaves_same_text() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let sms = root.join("data/sms.txt");
        let rec = Recorder::start(root, "test").unwrap();
        keep_data(&rec, &sms, "one").unwrap();
        keep_data(&rec, &sms, "one").unwrap();
        keep_data(&rec, &sms, "two").unwrap();
        rec.finish();
        assert_eq!(fs::read_to_string(&sms).unwrap(), "two");
        let runs = crate::library::runs(root);
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].replaced.len(), 1);
        // Only the file itself is in the data folder: no staging file is left.
        assert_eq!(fs::read_dir(root.join("data")).unwrap().count(), 1);
    }

    /// The sum of a file leaves the checksum file just before the file changes. When it cannot,
    /// the file stays as it was: text, an attachment and one an earlier message left.
    #[test]
    fn a_file_whose_sum_cannot_be_taken_out_is_neither_replaced_nor_moved() {
        let (root, dir, rec) = backup();
        let sms = root.path().join("data/sms.txt");
        fs::write(&sms, "old").unwrap();
        saved_before(&dir, "old photo", "4", "100");
        let full = |_: &Path| Err(std::io::Error::other("the drive is full"));
        let same_name = "Row: 0 _id=1, mid=9, ct=image/jpeg, cl=a.jpg\n\n__pb_end=0\n";
        let new_name = "Row: 0 _id=1, mid=9, ct=image/jpeg, cl=b.jpg\n\n__pb_end=0\n";
        let save = |parts: &str, before: &mut BeforeChange| {
            let read = |_| Ok(whole(b"new photo"));
            super::save_attachments(parts, MMS, &dir, &rec, &read, before, &|_, _| {})
        };
        let old_photo = || fs::read_to_string(dir.join("1_a.jpg")).unwrap();

        assert!(super::keep_data(&rec, &sms, "new", &mut { full }).is_err());
        assert_eq!(fs::read_to_string(&sms).unwrap(), "old");
        // Nothing changes, so nothing is asked.
        let same = super::keep_data(&rec, &sms, "old", &mut { full }).unwrap();
        assert_eq!(same.unchanged, crate::backup::sha256(&sms).ok());

        let got = save(same_name, &mut { full });
        assert!(!got.all_saved && got.written.is_empty(), "{got:?}");
        assert_eq!(old_photo(), "old photo");

        // The new file has no sum yet, but the one it leaves behind does.
        let got = save(new_name, &mut |path| match path.ends_with("1_a.jpg") {
            true => full(path),
            false => Ok(()),
        });
        assert!(got.all_saved, "{got:?}");
        assert_eq!(old_photo(), "old photo");
        assert!(dir.join("1_b.jpg").exists());
        rec.finish();
    }

    #[test]
    fn saving_cut_off_at_any_step_leaves_one_whole_copy_and_its_history_agrees() {
        for n in 0.. {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let sms = root.join("data/sms.txt");
            fs::create_dir_all(root.join("data")).unwrap();
            fs::write(&sms, "old").unwrap();
            let rec = Recorder::named(root, "r1", 1);

            let (saved, cut) = cut_off(n, After::Works, || keep_data(&rec, &sms, "new"));
            rec.finish();

            let kept = root.join("history/r1/data/sms.txt");
            let listed = crate::library::runs(root)
                .iter()
                .any(|r| !r.replaced.is_empty());
            if saved.is_ok() {
                assert_eq!(fs::read_to_string(&sms).unwrap(), "new", "step {n}");
                assert_eq!(fs::read_to_string(&kept).unwrap(), "old", "step {n}");
                assert!(listed, "step {n}");
            } else {
                assert_eq!(fs::read_to_string(&sms).unwrap(), "old", "step {n}");
                assert!(
                    !kept.exists(),
                    "step {n}: history kept a copy nothing replaced"
                );
                assert!(!listed, "step {n}: the run lists a copy nothing replaced");
            }
            if !cut {
                break;
            }
        }
    }

    /// An app's list of pieces, which a password for personal data alone leaves open, beside its
    /// older one, locked still as when opening the files was cut short.
    #[test]
    fn an_open_list_saved_beside_a_locked_one_keeps_that_in_the_older_version() {
        use crate::password::{Scope, protect, set_password, set_scope};
        let name = "apps/com.x/pieces.txt";
        for after in [After::Fails, After::Works] {
            for n in 0.. {
                let dir = tempfile::tempdir().unwrap();
                let root = dir.path();
                let list = root.join(name);
                let rec = Recorder::named(root, "r1", 1);
                keep_data(&rec, &list, "old").unwrap();
                rec.finish();
                set_password(root, "pw", Scope::All).unwrap();
                protect(root, &|_| {}).unwrap();
                set_scope(root, Scope::Data).unwrap();
                let rec = Recorder::named(root, "r2", 2);

                let (saved, cut) = cut_off(n, after, || {
                    let saved = keep_data(&rec, &list, "new");
                    rec.finish();
                    saved
                });

                let step = format!("step {n}, {after:?}");
                let version = crate::library::as_of(root, "r1").unwrap();
                let older = file_in(root, Some(&version), name).unwrap();
                assert_eq!(*read_text(&older).unwrap(), "old", "{step}");
                let sealed = crypt::sealed_path(&list);
                if saved.is_ok() {
                    assert_eq!(fs::read_to_string(&list).unwrap(), "new", "{step}");
                    assert!(!sealed.exists(), "{step}: it is there twice");
                } else {
                    assert!(!list.exists(), "{step}");
                    assert!(sealed.exists() || after == After::Fails, "{step}");
                }
                crate::password::forget(root);
                if !cut {
                    break;
                }
            }
        }
    }

    #[cfg(unix)]
    #[cfg_attr(
        as_root,
        ignore = "root reads any file or folder, so none can be made unreadable"
    )]
    #[test]
    fn a_copy_that_could_not_be_read_is_replaced_not_added() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let sms = root.join("data/sms.txt");
        fs::create_dir_all(root.join("data")).unwrap();
        fs::write(&sms, "old").unwrap();
        fs::set_permissions(&sms, fs::Permissions::from_mode(0o000)).unwrap();
        assert!(
            fs::read(&sms).is_err(),
            "this user reads any file, as root does, so the test cannot run"
        );
        let rec = Recorder::start(root, "test").unwrap();

        keep_data(&rec, &sms, "new").unwrap();
        rec.finish();

        let runs = crate::library::runs(root);
        assert!(runs[0].added.is_empty(), "{:?}", runs[0].added);
        assert_eq!(runs[0].replaced.len(), 1);
    }

    /// Windows only: Linux lets a file be renamed over a read-only one, so the copy would take its
    /// place there.
    #[cfg(windows)]
    #[test]
    fn a_sealed_copy_that_cannot_take_its_place_leaves_the_plain_one_latest() {
        use crate::password::{Scope, set_password};
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let sms = root.join("data/sms.txt");
        fs::create_dir_all(root.join("data")).unwrap();
        fs::write(&sms, "old plain").unwrap();
        set_password(root, "pw", Scope::All).unwrap();
        // A plain copy left from before the password, and a read-only sealed copy the new one
        // cannot be renamed over.
        fs::write(&sms, "old plain").unwrap();
        let sealed = crypt::sealed_path(&sms);
        fs::write(&sealed, "old sealed").unwrap();
        let read_only = |on: bool| {
            let mut p = fs::metadata(&sealed).unwrap().permissions();
            p.set_readonly(on);
            fs::set_permissions(&sealed, p).unwrap();
        };
        read_only(true);
        let rec = Recorder::start(root, "test").unwrap();

        let got = keep_data(&rec, &sms, "new");
        rec.finish();
        read_only(false);

        assert!(got.is_err());
        assert_eq!(fs::read_to_string(&sms).unwrap(), "old plain");
        crate::password::forget(root);
    }

    /// Against a real phone or emulator with the seeded picture message (docs/e2e-seed.sh). It
    /// only reads.
    mod on_phone {
        use super::*;
        use crate::phone::{AdbDevice, adb, run};

        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn attachment_bytes_match_the_phones_file() {
            let serial = std::env::var("PB_E2E_SERIAL").expect("PB_E2E_SERIAL");
            let root = tempfile::tempdir().unwrap();
            let rec = Recorder::start(root.path(), "test").unwrap();

            let phone = AdbDevice::new(serial.as_str());
            let got = mms_attachments(
                &phone,
                &root.path().join("data/mms"),
                &rec,
                "",
                &mut |_| Ok(()),
                &|_, _| {},
            );

            assert!(got.all_saved && got.stop.is_none(), "{got:?}");
            // Android 6 does not let the shell add messages, so the seed may have none.
            let Some(seed) = got
                .held
                .iter()
                .find(|f| f.to_string_lossy().ends_with("_e2e.jpg"))
            else {
                let mms = crate::phone::shell(
                    &serial,
                    "content query --uri content://mms --projection _id --where \"sub='E2E'\"",
                );
                assert!(
                    !mms.contains("Row:"),
                    "the seeded picture is missing: {mms}"
                );
                return;
            };
            let name = seed.file_name().unwrap().to_string_lossy();
            let id = name.split('_').next().unwrap();
            let mut c = adb();
            c.args([
                "-s",
                &serial,
                "exec-out",
                &format!("content read --uri content://mms/part/{id}"),
            ]);
            assert_eq!(fs::read(seed).unwrap(), run(c));
        }
    }
}
