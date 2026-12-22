//! One search over every backup: messages, contacts, call numbers, calendar events and file
//! names, in the latest backup and in the earlier versions it keeps. Only reads: no index is
//! ever written, into a backup or anywhere else.

// What is searched comes from a phone or a backup, which can hold anything: arithmetic that
// could overflow and indexing that could panic are refused here.
#![cfg_attr(
    not(test),
    warn(
        clippy::arithmetic_side_effects,
        clippy::indexing_slicing,
        clippy::cast_possible_truncation
    )
)]

mod words;

pub use words::Words;

use crate::export::{Book, NOTHING_TO_READ, book_as_of};
use crate::job::{self, JobError};
use crate::library::{self, AsOf, Run};
use crate::{restore, store};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// The most finds of one kind shown for one backup: a common word is in thousands of messages,
/// and a longer word finds the one meant.
pub const MOST: usize = 200;

/// The data files a search reads, by their names in a backup.
const DATA: [&str; 6] = [
    "contacts.txt",
    "sms.txt",
    "mms.txt",
    "call_log.txt",
    "calendar.txt",
    "calendar.json",
];

/// What was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Message,
    Contact,
    Call,
    Event,
    File,
}

/// One find.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Hit {
    pub kind: Kind,
    /// Who or what it is: a conversation, a contact, a file's name.
    pub title: String,
    /// The message, the number, or the folder of the file.
    pub details: String,
    /// The earlier version it is only in, by its run's name; None for the latest backup.
    pub version: Option<String>,
    /// The file found, sealed or not.
    pub file: Option<PathBuf>,
}

/// What one backup had.
#[derive(Debug, Default)]
pub struct Place {
    pub root: PathBuf,
    pub name: String,
    pub hits: Vec<Hit>,
    /// Finds past [`MOST`] of a kind, not listed.
    pub more: usize,
}

/// What a search of every backup found.
#[derive(Debug, Default)]
pub struct Found {
    pub places: Vec<Place>,
    /// Backups whose password was not entered, by name.
    pub locked: Vec<String>,
    /// Backups that could not be read whole, by name, and why.
    pub unread: Vec<(String, String)>,
}

/// Searches `backups`, each a folder and its name, for `words`. `say` hears which one it is on.
/// Ends early when the Stop button is pressed, with what it has.
pub fn search(backups: &[(PathBuf, String)], words: &Words, say: &dyn Fn(String)) -> Found {
    let mut found = Found::default();
    for (root, name) in backups {
        if job::stopped() {
            break;
        }
        say(format!("Searching {name}…"));
        if store::needs_password(root, false) {
            found.locked.push(name.clone());
            continue;
        }
        let mut one = Search::new(root, name, words);
        let mut why = one.data(None).err();
        why = why.or(one.files().err());
        library::each_earlier(root, &mut |run, version| {
            if !job::stopped() {
                let failed = one.earlier(run, version).err();
                why = why.take().or(failed);
            }
        });
        if let Some(why) = why {
            found.unread.push((name.clone(), why));
        }
        if !one.place.hits.is_empty() {
            found.places.push(one.place);
        }
    }
    found
}

/// The search of one backup.
struct Search<'a> {
    words: &'a Words,
    place: Place,
    /// Finds so far, whichever version they are in: one in the latest backup is not listed
    /// again for each version that had it too.
    seen: HashSet<(Kind, String, String)>,
    /// How many of each kind are listed.
    listed: HashMap<Kind, usize>,
    /// Where each data file was in the versions already read: versions with the same data are
    /// read once.
    read: HashSet<Vec<Option<PathBuf>>>,
}

impl<'a> Search<'a> {
    fn new(root: &Path, name: &str, words: &'a Words) -> Self {
        let latest = DATA
            .iter()
            .map(|f| library::file_in(root, None, &format!("data/{f}")))
            .collect();
        Search {
            words,
            place: Place {
                root: root.to_path_buf(),
                name: name.to_string(),
                ..Place::default()
            },
            seen: HashSet::new(),
            listed: HashMap::new(),
            read: HashSet::from([latest]),
        }
    }

    fn add(&mut self, hit: Hit) {
        let key = (hit.kind, hit.title.clone(), hit.details.clone());
        if hit.kind != Kind::File && !self.seen.insert(key) {
            return;
        }
        let listed = self.listed.entry(hit.kind).or_default();
        if *listed >= MOST {
            self.place.more = self.place.more.saturating_add(1);
            return;
        }
        *listed = listed.saturating_add(1);
        self.place.hits.push(hit);
    }

    /// The messages, contacts, calls and calendar of version `version` (None: the latest).
    fn data(&mut self, version: Option<&str>) -> Result<(), String> {
        let book = match book_as_of(&self.place.root, version) {
            Ok(book) => book,
            // A backup of files alone has nothing to read here.
            Err(JobError::Other(why)) if why == NOTHING_TO_READ => return Ok(()),
            Err(e) => return Err(e.into()),
        };
        self.book(&book, version);
        book.note.map_or(Ok(()), Err)
    }

    fn book(&mut self, book: &Book, version: Option<&str>) {
        let hit = |kind, title: &str, details: &str| Hit {
            kind,
            title: title.to_string(),
            details: details.to_string(),
            version: version.map(str::to_string),
            file: None,
        };
        for thread in &book.threads {
            // Newest first: those are the ones listed when there are many.
            for said in thread.messages.iter().rev() {
                if self.words.are_in(&said.text, &thread.who) {
                    let from = if said.me { "Me" } else { "Them" };
                    let details = format!("{}, {from}: {}", said.when, said.text);
                    self.add(hit(Kind::Message, &thread.who, &details));
                }
            }
        }
        for (kind, rows) in [
            (Kind::Contact, &book.contacts),
            (Kind::Call, &book.calls),
            (Kind::Event, &book.events),
        ] {
            for [title, details] in rows {
                if self.words.are_in(title, details) {
                    self.add(hit(kind, title, details));
                }
            }
        }
    }

    /// The names of the backup's files. Every file a phone ever had stays in the latest
    /// folder, so earlier versions have no other names.
    fn files(&mut self) -> Result<(), String> {
        let root = self.place.root.clone();
        let listing = match restore::backup_listing(&root, None) {
            Ok(listing) => listing,
            Err(e) if restore::no_files_saved(&e) => return Ok(()),
            Err(e) => return Err(e),
        };
        for (path, ..) in &listing.files {
            let plain = store::plain_path(path);
            let name = plain
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            if !self.words.are_in(&name, "") {
                continue;
            }
            let folder = plain
                .parent()
                .and_then(|p| p.strip_prefix(&root).ok())
                .map_or(String::new(), |p| p.to_string_lossy().replace('\\', "/"));
            self.add(Hit {
                kind: Kind::File,
                title: name,
                details: folder,
                version: None,
                file: Some(path.clone()),
            });
        }
        listing.note().map_or(Ok(()), Err)
    }

    /// What the version after `run` had that later ones no longer have.
    fn earlier(&mut self, run: &Run, version: &AsOf) -> Result<(), String> {
        let root = &self.place.root;
        let at: Vec<Option<PathBuf>> = DATA
            .iter()
            .map(|f| library::file_in(root, Some(version), &format!("data/{f}")))
            .collect();
        if at.iter().all(Option::is_none) || !self.read.insert(at) {
            return Ok(());
        }
        self.data(Some(&run.name))
    }
}
