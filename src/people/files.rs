//! The phone's contacts from and to files on this computer: cards and tables of other apps.

use super::change::contacts;
use super::read::{Detail, Person};
use crate::export::layouts;
use crate::{backup, disk, import, restore};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// The kinds of file contacts are read from, by their names' endings.
pub const READS: [&str; 2] = import::CONTACT_FILES;

/// Contacts read from files, to be added to the phone.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Opened {
    /// As the helper adds them.
    pub items: Vec<Value>,
    /// The files that hold no contacts.
    pub none: Vec<String>,
}

impl Opened {
    /// "12 contacts in the file.", and which files held none.
    pub fn said(&self) -> String {
        let mut said = format!("Found {}.", contacts(self.items.len()));
        for file in &self.none {
            said += &format!(" There are none in {file}.");
        }
        said
    }
}

/// Reads the contacts of `files`. Err when none holds any.
pub fn open_files(files: &[PathBuf]) -> Result<Opened, String> {
    let (rows, none) = import::contacts_in(files);
    let items = restore::contacts(&rows);
    if items.is_empty() {
        return Err("There are no contacts in that file. Choose a .vcf file, or a .csv table saved by Google Contacts or Outlook.".into());
    }
    Ok(Opened { items, none })
}

/// What kind of file contacts are saved as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    /// Contact cards, which phones and most apps read.
    Cards,
    /// The table Google Contacts imports.
    Google,
    /// The table Outlook imports.
    Outlook,
}

impl Layout {
    pub const ALL: [Layout; 3] = [Layout::Cards, Layout::Google, Layout::Outlook];

    /// The file's usual name.
    pub fn file_name(self) -> &'static str {
        match self {
            Layout::Cards => "contacts.vcf",
            Layout::Google => "contacts-google.csv",
            Layout::Outlook => "contacts-outlook.csv",
        }
    }
}

/// Saves `people` in the file `to`, whole or not at all. Says how many.
pub fn save_file(people: &[&Person], layout: Layout, to: &Path) -> Result<String, String> {
    let mut rows = Vec::new();
    for person in people {
        for detail in person.cards.iter().flat_map(|c| &c.details) {
            let mut row = Detail::row(detail);
            if let Some(row) = row.as_object_mut() {
                row.insert("contact_id".into(), person.id.clone().into());
                row.insert("display_name".into(), person.name.clone().into());
            }
            rows.push(row);
        }
    }
    let text = match layout {
        Layout::Cards => backup::vcard(Some(&json!(rows).to_string()), ""),
        Layout::Google => layouts::google(&restore::contacts(&rows)),
        Layout::Outlook => layouts::outlook(&restore::contacts(&rows)),
    };
    disk::write_whole(to, text.as_bytes())
        .map_err(|e| format!("Cannot save {}: {e}.", to.display()))?;
    Ok(format!(
        "Saved {} to {}.",
        contacts(people.len()),
        to.display()
    ))
}

#[cfg(test)]
mod tests {
    use super::super::read::{people, tests::row};
    use super::*;

    #[test]
    fn contacts_saved_in_each_layout_are_read_back() {
        let list = people(&[
            row(1, 1, 1, "com.google a@x.com", "name", "Ann Lee"),
            row(2, 1, 1, "com.google a@x.com", "phone_v2", "+1 555 0100"),
            row(3, 1, 2, "com.whatsapp WhatsApp", "phone_v2", "+1 555 0100"),
            row(4, 2, 3, "", "email_v2", "bo@x.com"),
        ]);
        let all: Vec<&Person> = list.iter().collect();
        let dir = tempfile::tempdir().unwrap();
        for layout in Layout::ALL {
            let at = dir.path().join(layout.file_name());

            let said = save_file(&all, layout, &at).unwrap();
            let opened = open_files(&[at]).unwrap();

            assert!(said.starts_with("Saved 2 contacts to "), "{said}");
            assert_eq!(opened.items.len(), 2, "{layout:?}");
            assert_eq!(opened.items[0]["name"], "Ann Lee");
            let rows = opened.items[0]["rows"].as_array().unwrap();
            let numbers = rows.iter().filter(|r| r["data1"] == "+1 555 0100");
            assert_eq!(numbers.count(), 1, "{layout:?}");
        }
    }

    #[test]
    fn a_file_with_no_contacts_is_named() {
        let dir = tempfile::tempdir().unwrap();
        let (cards, bills) = (dir.path().join("a.vcf"), dir.path().join("bills.csv"));
        std::fs::write(&cards, "BEGIN:VCARD\nFN:Ann\nTEL:1\nEND:VCARD\n").unwrap();
        std::fs::write(&bills, "Date,Amount\n1,2\n").unwrap();

        let opened = open_files(&[cards, bills.clone()]).unwrap();

        assert_eq!(
            opened.said(),
            "Found 1 contact. There are none in bills.csv."
        );
        assert!(open_files(&[bills]).unwrap_err().contains("no contacts"));
    }
}
