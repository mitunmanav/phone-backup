//! The copies of messages kept in the phone's backup before they are deleted from the phone: one
//! folder a time in `data/deleted/`, laid out as a backup's own `data`, so a restore reads it and
//! puts the messages back. A backup leaves them alone, however many versions it keeps.

use super::Message;
use crate::backup::{PARTS, SavedPart, parts_text};
use crate::disk::{BackupRel, BackupRoot};
use crate::export::mms_tables;
use crate::job::JobError;
use crate::people::Halt;
use crate::phone::helper::{json_list, kind_of, text_rows};
use crate::restore::{record_key, saved_items};
use crate::{backup, library, store};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};

/// Where the copies are, inside the phone's backup.
const DELETED: BackupRel = BackupRel::fixed("data/deleted");

/// What says what a copy holds.
const ABOUT: &str = "about.json";

/// One copy kept before messages were deleted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Kept {
    /// Its folder, which a restore reads as a backup.
    pub folder: PathBuf,
    /// "2026-12-22 18:30".
    pub when: String,
    pub messages: usize,
    /// Whose conversations they are from.
    pub who: Vec<String>,
}

/// Which of the picture messages `chosen` the backup `root` holds with every file, by their place
/// in `chosen`, each with the id the backup keeps it under.
pub(super) fn pictures_in_backup(root: &Path, chosen: &[&Message]) -> HashMap<usize, String> {
    let ids: Vec<String> = data(root, "mms.txt")
        .and_then(|t| Some(mms_tables(&t)?.0))
        .unwrap_or_default()
        .into_iter()
        .map(|[id, ..]| id)
        .collect();
    let saved = saved_items(root, None, "mms").map_or_else(Vec::new, |(items, _)| items);
    let mut free: HashMap<String, Vec<String>> = HashMap::new();
    for (item, id) in saved.iter().zip(ids).rev() {
        if item.get("unsaved").is_none() {
            free.entry(record_key("mms", item)).or_default().push(id);
        }
    }
    let mut found = HashMap::new();
    for (at, message) in chosen.iter().enumerate() {
        let id = free.get_mut(&record_key("mms", &message.item));
        if let Some(id) = id.and_then(Vec::pop) {
            found.insert(at, id);
        }
    }
    found
}

fn data(root: &Path, name: &str) -> Option<zeroize::Zeroizing<String>> {
    let at = library::file_in(root, None, &format!("data/{name}"))?;
    store::read_text(&at)
}

/// A new copy's folder being filled.
struct Copying<'a> {
    root: &'a Path,
    folder: BackupRel,
    written: Vec<PathBuf>,
}

impl Copying<'_> {
    fn place(&self, name: &str) -> io::Result<PathBuf> {
        let name = BackupRel::new(name).ok_or(io::ErrorKind::InvalidInput)?;
        let at = self.root.at(&self.folder.child(&name));
        if let Some(folder) = at.parent() {
            std::fs::create_dir_all(folder)?;
        }
        Ok(at)
    }

    fn write(&mut self, name: &str, text: &str) -> io::Result<()> {
        let at = store::write_file(self.root, &self.place(name)?, text.as_bytes())?;
        self.written.push(at);
        Ok(())
    }
}

/// Keeps a copy of `texts`, as the phone lists them, and of `pictures`, whose ids the backup `root`
/// keeps them under, with their files. Everything is read back before it counts. Returns the new
/// copy's folder.
pub(super) fn keep(
    root: &Path,
    texts: &[&Message],
    pictures: &HashSet<String>,
    who: &[&str],
) -> Result<PathBuf, Halt> {
    let _only_run = crate::disk::lock_backup(root)?;
    let stamp = library::stamp_now();
    let first = BackupRel::new(&stamp).ok_or("This computer gave no time.")?;
    let name =
        (2..100)
            .map(|n| first.numbered('_', n))
            .fold(first.clone(), |free, next| {
                match root.at(&DELETED.child(&free)).exists() {
                    true => next,
                    false => free,
                }
            });
    let mut to = Copying {
        root,
        folder: DELETED.child(&name),
        written: Vec::new(),
    };
    let folder = root.at(&to.folder);
    let of = texts.len().saturating_add(pictures.len());
    let filled = fill(&mut to, texts, pictures, who).and_then(|()| {
        // Read back as a restore reads it.
        let back = |kind| saved_items(&folder, None, kind).map_or(0, |(items, _)| whole(&items));
        match back("sms").saturating_add(back("mms")) == of {
            true => Ok(()),
            false => Err(io::Error::other("it did not read back as written")),
        }
    });
    if let Err(e) = filled {
        // Its own folder, made above under a name that was free: nothing else is in it.
        let _ = std::fs::remove_dir_all(&folder);
        return Err(match JobError::of_io(&e) {
            Some(JobError::Locked) => Halt::Locked(root.to_path_buf()),
            _ => format!("A copy could not be kept in the phone's backup first ({e}), so nothing was deleted.").into(),
        });
    }
    // So Verify checks them with the rest. Without it they are still there and readable.
    let _ = backup::update_sums(root, &to.written, &to.written, &|_| {});
    Ok(folder)
}

/// How many of `items` a restore could add with everything in them.
fn whole(items: &[Value]) -> usize {
    items.iter().filter(|i| i.get("unsaved").is_none()).count()
}

fn fill(
    to: &mut Copying,
    texts: &[&Message],
    pictures: &HashSet<String>,
    who: &[&str],
) -> io::Result<()> {
    let items: Vec<Value> = texts
        .iter()
        .map(|m| {
            let mut item = m.item.clone();
            // The phone gives a deleted text's id to a new one.
            if let Some(item) = item.as_object_mut() {
                item.remove("_id");
            }
            item
        })
        .collect();
    let keys = kind_of("sms.txt").map_or(&[][..], |(_, keys)| keys);
    to.write("data/sms.json", &json_list(&items))?;
    let rows = match items.is_empty() {
        true => "No result found.\n".to_string(),
        false => text_rows(&items, keys),
    };
    to.write("data/sms.txt", &rows)?;
    if !pictures.is_empty() {
        copy_pictures(to, pictures)?;
    }
    let messages = texts.len().saturating_add(pictures.len());
    let about = json!({"messages": messages, "who": who}).to_string();
    to.write(ABOUT, &about)
}

/// The picture messages with these ids, out of the backup's own lists, and their files.
fn copy_pictures(to: &mut Copying, ids: &HashSet<String>) -> io::Result<()> {
    let gone = || io::Error::other("the backup's picture messages could not be read");
    let text = data(to.root, "mms.txt").ok_or_else(gone)?;
    let (list, parts, people) = mms_tables(&text).ok_or_else(gone)?;
    let list: Vec<_> = list
        .into_iter()
        .filter(|[id, ..]| ids.contains(id))
        .collect();
    let parts: Vec<_> = parts.into_iter().filter(|p| ids.contains(&p[1])).collect();
    let people: Vec<_> = people.into_iter().filter(|p| ids.contains(&p[0])).collect();
    let saved = backup::saved_attachments(to.root, None).0;
    let mut files: BTreeMap<u64, SavedPart> = BTreeMap::new();
    for [id, mid, ..] in &parts {
        let (Some(file), Ok(n)) = (saved.get(id), id.parse()) else {
            continue;
        };
        let name = store::plain_path(&file.at);
        let name = name.file_name().unwrap_or_default().to_string_lossy();
        let at = to.place(&format!("data/mms/{name}"))?;
        let seal = store::seal_in(to.root, &at)?;
        let copy = store::copy_plain(&file.at, &at, seal.as_ref())?;
        let stored = std::fs::metadata(&copy)?.len();
        let date = list.iter().find(|m| m[0] == *mid).map(|m| m[1].clone());
        files.insert(
            n,
            SavedPart {
                mid: mid.clone(),
                date: date.unwrap_or_default(),
                size: store::plain_size(&copy, stored).unwrap_or(stored),
                file: name.into_owned(),
            },
        );
        to.written.push(copy);
    }
    to.write(&format!("data/mms/{PARTS}"), &parts_text(&files))?;
    to.write(
        "data/mms.txt",
        &crate::conversations::mms_text(
            &list.iter().collect::<Vec<_>>(),
            &parts.iter().collect::<Vec<_>>(),
            &people.iter().collect::<Vec<_>>(),
        ),
    )
}

/// The copies kept in the backup `root`, newest first. One that cannot be read is left out.
pub fn kept(root: &Path) -> Result<Vec<Kept>, Halt> {
    let mut out = Vec::new();
    let entries = std::fs::read_dir(root.at(&DELETED));
    for entry in entries.into_iter().flatten().flatten() {
        let folder = entry.path();
        let about = folder.at(&BackupRel::fixed(ABOUT));
        let Some(stored) = store::stored(&about) else {
            continue;
        };
        if store::first_locked([stored.as_path()]).is_some() {
            return Err(Halt::Locked(root.to_path_buf()));
        }
        let read = store::read_text(&about).and_then(|t| serde_json::from_str::<Value>(&t).ok());
        let Some(about) = read else {
            continue;
        };
        let messages = about.get("messages").and_then(Value::as_u64).unwrap_or(0);
        let who = about.get("who").and_then(Value::as_array);
        out.push(Kept {
            when: crate::people::kept_when(&entry.file_name().to_string_lossy()),
            messages: usize::try_from(messages).unwrap_or(usize::MAX),
            who: who
                .into_iter()
                .flatten()
                .filter_map(|w| Some(w.as_str()?.to_string()))
                .collect(),
            folder,
        });
    }
    out.sort_by(|a, b| b.folder.cmp(&a.folder));
    Ok(out)
}
