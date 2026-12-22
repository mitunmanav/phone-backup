//! Contacts on the live phone, from this computer: read, added, edited, deleted, joined where they
//! are one person twice, and brought in from other apps' files. The phone's backup first gets a
//! copy of every contact that is about to change, which can be put back.

// Rows come from a phone, a backup or another app's file, which can hold anything: arithmetic that
// could overflow and indexing that could panic are refused here.
#![cfg_attr(
    not(test),
    warn(
        clippy::arithmetic_side_effects,
        clippy::indexing_slicing,
        clippy::cast_possible_truncation
    )
)]

mod change;
mod draft;
mod earlier;
mod files;
mod read;
mod twins;

pub use change::{Changed, Phone, add, delete, join, put_back, read, save, split};
pub use draft::{Draft, Entry, Photo, Sort};
pub(crate) use earlier::when as kept_when;
pub use earlier::{Copy, copies};
pub use files::{Layout, Opened, READS, open_files, save_file};
pub use read::{Account, Card, Detail, Person, groups, homes};
pub use twins::{MOST_JOINED, twins};

use crate::job::JobError;
use std::path::PathBuf;

/// What a job on the phone's contacts brings back for the Phone page.
pub enum News {
    Read(Vec<Person>),
    Changed(Changed),
    Copies(Vec<Copy>),
}

/// Why a job on the phone's contacts or messages did not finish.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Halt {
    /// The phone's backup, which first gets a copy of what would change, has a password that was
    /// not entered this session.
    Locked(PathBuf),
    /// Anything else, in words for the user.
    Said(String),
}

impl From<String> for Halt {
    fn from(words: String) -> Self {
        Halt::Said(words)
    }
}

impl From<&str> for Halt {
    fn from(words: &str) -> Self {
        Halt::Said(words.into())
    }
}

impl Halt {
    /// The reason in words.
    pub fn words(&self) -> String {
        match self {
            Halt::Locked(_) => JobError::Locked.to_string(),
            Halt::Said(words) => words.clone(),
        }
    }
}
