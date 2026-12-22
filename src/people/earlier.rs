//! The copies of contacts kept in the phone's backup before a change from this computer: one file
//! a change, in `data/changed/`, sealed like the rest of `data` when the backup has a password. A
//! backup leaves them alone, however many versions it keeps.

use super::Halt;
use super::draft::put_account;
use super::read::{Card, Person};
use crate::disk::{BackupRel, BackupRoot};
use crate::job::JobError;
use crate::{library, store};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// Where the copies are, inside the phone's backup.
const CHANGED: BackupRel = BackupRel::fixed("data/changed");

/// What every copy's file name starts with; the date and time follow.
const CONTACTS: &str = "contacts-";

/// The kinds of detail kept: those the helper adds. Others belong to apps such as WhatsApp, which
/// add their own again.
pub(super) fn kept(kind: &str) -> bool {
    matches!(
        kind,
        "name"
            | "phone_v2"
            | "email_v2"
            | "postal-address_v2"
            | "organization"
            | "im"
            | "nickname"
            | "note"
            | "website"
            | "contact_event"
            | "relation"
            | "sip_address"
            | "photo"
            | "group_membership"
    )
}

/// One copy kept before a change.
#[derive(Clone, Debug, PartialEq)]
pub struct Copy {
    /// Its file's name, which names the copy.
    pub file: String,
    /// "2026-12-22 18:30".
    pub when: String,
    /// It was kept before contacts were deleted, not edited.
    pub deleted: bool,
    /// The names of the contacts in it.
    pub names: Vec<String>,
    pub(super) contacts: Vec<Value>,
}

/// Keeps a copy of `cards` in the backup `root` before they change. Read back before it counts.
pub(super) fn keep(root: &Path, deleted: bool, cards: &[(&Person, &Card)]) -> Result<(), Halt> {
    let _only_run = crate::disk::lock_backup(root)?;
    let contacts: Vec<Value> = cards
        .iter()
        .map(|(person, card)| {
            let details = card.details.iter().filter(|d| kept(&d.kind));
            let rows: Vec<Value> = details.map(super::read::Detail::row).collect();
            let mut item =
                json!({"name": person.title(), "raw_contact_id": card.raw, "rows": rows});
            put_account(&mut item, card.account.as_ref());
            item
        })
        .collect();
    let text = json!({"deleted": deleted, "contacts": contacts}).to_string();
    let folder = root.at(&CHANGED);
    std::fs::create_dir_all(&folder).map_err(|e| cannot_keep(&e))?;
    let stamp = library::stamp_now();
    let first =
        BackupRel::new(&format!("{CONTACTS}{stamp}")).ok_or("This computer gave no time.")?;
    let name =
        (2..100)
            .map(|n| first.numbered('_', n))
            .fold(first.clone(), |free, next| match taken(root, &free) {
                true => next,
                false => free,
            });
    let at = place(root, &name).ok_or("This computer gave no time.")?;
    let written = store::write_file(root, &at, text.as_bytes()).map_err(|e| halt(root, &e))?;
    let back = store::read_file(&written).map_err(|e| halt(root, &e))?;
    // So Verify checks it with the rest. Without it the copy is still there and readable.
    let listed = std::slice::from_ref(&written);
    let _ = crate::backup::update_sums(root, listed, listed, &|_| {});
    if back.as_slice() != text.as_bytes() {
        return Err("The copy kept first did not read back as written, so nothing on the phone was changed. Check the backup drive.".into());
    }
    Ok(())
}

fn cannot_keep(e: &std::io::Error) -> Halt {
    Halt::Said(format!(
        "A copy could not be kept in the phone's backup first ({e}), so nothing on the phone was changed."
    ))
}

fn halt(root: &Path, e: &std::io::Error) -> Halt {
    match JobError::of_io(e) {
        Some(JobError::Locked) => Halt::Locked(root.to_path_buf()),
        _ => cannot_keep(e),
    }
}

fn place(root: &Path, name: &BackupRel) -> Option<PathBuf> {
    let file = BackupRel::new(&format!("{name}.json"))?;
    Some(root.at(&CHANGED.child(&file)))
}

fn taken(root: &Path, name: &BackupRel) -> bool {
    place(root, name).is_some_and(|at| store::stored(&at).is_some())
}

/// The copies kept in the backup `root`, newest first. One that cannot be read is left out.
pub fn copies(root: &Path) -> Result<Vec<Copy>, Halt> {
    let mut out = Vec::new();
    let entries = std::fs::read_dir(root.at(&CHANGED));
    for entry in entries.into_iter().flatten().flatten() {
        let plain = store::plain_path(&entry.path());
        let name = plain.file_stem().unwrap_or_default().to_string_lossy();
        let Some(stamp) = name.strip_prefix(CONTACTS) else {
            continue;
        };
        if crate::store::first_locked([entry.path().as_path()]).is_some() {
            return Err(Halt::Locked(root.to_path_buf()));
        }
        let read =
            store::read_text(&plain).and_then(|text| serde_json::from_str::<Value>(&text).ok());
        let Some(Value::Array(contacts)) = read.as_ref().and_then(|r| r.get("contacts")).cloned()
        else {
            continue;
        };
        let names = contacts.iter().filter_map(|c| c.get("name")?.as_str());
        out.push(Copy {
            file: name.to_string(),
            when: when(stamp),
            deleted: read.as_ref().and_then(|r| r.get("deleted")) == Some(&Value::Bool(true)),
            names: names.map(str::to_string).collect(),
            contacts,
        });
    }
    out.sort_by(|a, b| b.file.cmp(&a.file));
    Ok(out)
}

/// "2026-12-22_183005" as "2026-12-22 18:30".
pub(crate) fn when(stamp: &str) -> String {
    let (day, time) = stamp.split_once('_').unwrap_or((stamp, ""));
    match (time.get(..2), time.get(2..4)) {
        (Some(h), Some(m)) => format!("{day} {h}:{m}"),
        _ => day.to_string(),
    }
}

/// What putting `contact` of a copy back does to the phone, whose cards are `cards` now: an item to
/// add when the contact is gone (true), else one that makes its card what it was. None when the
/// card is that already.
pub(super) fn put_back(contact: &Value, cards: &[&Card]) -> Option<(bool, Value)> {
    let raw = contact.get("raw_contact_id").and_then(Value::as_str);
    let rows = contact.get("rows").and_then(Value::as_array)?;
    let Some(card) = cards.iter().find(|c| Some(c.raw.as_str()) == raw) else {
        let mut item = contact.clone();
        // An account that has gone from the phone would take the contact with it.
        let account = |c: &&&Card| {
            c.account.as_ref().is_some_and(|a| {
                contact.get("account_type").and_then(Value::as_str) == Some(&a.kind)
                    && contact.get("account_name").and_then(Value::as_str) == Some(&a.name)
            })
        };
        if !cards.iter().any(|c| account(&c))
            && let Some(item) = item.as_object_mut()
        {
            item.remove("account_type");
            item.remove("account_name");
        }
        return Some((true, item));
    };
    let now: Vec<(&str, Value)> = card
        .details
        .iter()
        .filter(|d| kept(&d.kind))
        .map(|d| (d.id.as_str(), d.row()))
        .collect();
    let remove: Vec<&str> = now
        .iter()
        .filter(|(_, row)| !rows.contains(row))
        .map(|(id, _)| *id)
        .collect();
    let add: Vec<&Value> = rows
        .iter()
        .filter(|row| !now.iter().any(|(_, r)| r == *row))
        .collect();
    if remove.is_empty() && add.is_empty() {
        return None;
    }
    let mut item = json!({"raw_contact_id": card.raw, "remove": remove, "rows": add});
    put_account(&mut item, card.account.as_ref());
    Some((false, item))
}

#[cfg(test)]
mod tests {
    use super::super::read::{people, tests::row};
    use super::*;

    fn kind_of(row: &Value) -> &str {
        row["mimetype"]
            .as_str()
            .unwrap()
            .rsplit('/')
            .next()
            .unwrap()
    }

    fn list() -> Vec<Person> {
        people(&[
            row(1, 1, 1, "com.google a@x.com", "name", "Ann"),
            row(2, 1, 1, "com.google a@x.com", "phone_v2", "123"),
            row(3, 1, 1, "com.google a@x.com", "vnd.com.example.call", "x"),
            row(4, 2, 2, "", "name", "Bo"),
        ])
    }

    fn keep_all(root: &Path, deleted: bool) {
        let list = list();
        let cards: Vec<(&Person, &Card)> = list.iter().map(|p| (p, &p.cards[0])).collect();
        keep(root, deleted, &cards).unwrap();
    }

    #[test]
    fn each_change_keeps_a_copy_of_its_own() {
        let dir = tempfile::tempdir().unwrap();
        keep_all(dir.path(), true);
        keep_all(dir.path(), false);

        let kept = copies(dir.path()).unwrap();

        assert_eq!(kept.len(), 2);
        assert_ne!(kept[0].file, kept[1].file);
        assert_eq!(kept.iter().filter(|c| c.deleted).count(), 1);
        assert_eq!(kept[0].names, ["Ann", "Bo"]);
        let rows = kept[0].contacts[0]["rows"].as_array().unwrap();
        assert_eq!(
            rows.iter().map(kind_of).collect::<Vec<_>>(),
            ["name", "phone_v2"]
        );
        assert_eq!(kept[0].contacts[0]["account_name"], "a@x.com");
    }

    #[test]
    fn a_copy_in_a_protected_backup_is_sealed_and_needs_its_password() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        crate::password::set_password(root, "pw", crate::password::Scope::Data).unwrap();
        keep_all(root, true);

        let names: Vec<String> = std::fs::read_dir(root.join("data/changed"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(names.iter().all(|n| n.ends_with(".pbenc")), "{names:?}");
        assert_eq!(copies(root).unwrap().len(), 1);

        crate::password::forget(root);
        assert_eq!(copies(root), Err(Halt::Locked(root.to_path_buf())));
        let list = list();
        let locked = keep(root, true, &[(&list[0], &list[0].cards[0])]);
        assert_eq!(locked, Err(Halt::Locked(root.to_path_buf())));
    }

    #[test]
    fn a_deleted_contact_is_added_and_an_edited_one_becomes_what_it_was() {
        let dir = tempfile::tempdir().unwrap();
        keep_all(dir.path(), true);
        let kept = &copies(dir.path()).unwrap()[0].contacts;
        let mut now = list();
        let phone = &mut now[0].cards[0].details[1];
        phone.id = "9".into();
        phone.fields.insert("data1".into(), "456".into());
        let ann = &now[0].cards[0];

        let (new, item) = put_back(&kept[0], &[ann]).unwrap();
        assert!(!new);
        assert_eq!(item["remove"], json!(["9"]));
        assert_eq!(item["rows"].as_array().unwrap().len(), 1);
        assert_eq!(item["rows"][0]["data1"], "123");

        let (new, item) = put_back(&kept[1], &[ann]).unwrap();
        assert!(new && item["name"] == "Bo");
        // Its Google account has no contact left to show it is still there.
        let (_, item) = put_back(&kept[0], &[]).unwrap();
        assert_eq!(item["account_type"], Value::Null);

        let same = list();
        assert_eq!(put_back(&kept[0], &[&same[0].cards[0]]), None);
    }

    #[test]
    fn a_copy_says_when_it_was_kept() {
        assert_eq!(when("2026-12-22_183005"), "2026-12-22 18:30");
        assert_eq!(when("2026-12-22_183005_2"), "2026-12-22 18:30");
        assert_eq!(when("odd"), "odd");
    }
}
