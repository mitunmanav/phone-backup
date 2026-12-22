//! The photo gallery: a backup's photos and videos by the day they were taken, and the photos
//! taken on this day in earlier years. Only reads; no picture ever leaves the backup.

// Numbers in this module come from a backup, which can hold anything: arithmetic that could
// overflow and indexing that could panic are refused here.
#![cfg_attr(
    not(test),
    warn(
        clippy::arithmetic_side_effects,
        clippy::indexing_slicing,
        clippy::cast_possible_truncation
    )
)]

mod known;
mod past;

pub use crate::export::Taken;
pub use past::{Past, on_this_day};

use crate::disk::Inside;
use crate::export::{file_date, is_media, is_video, own_date};
use crate::job::{self, JobError, par_map};
use crate::words::count;
use crate::{password, restore};
use known::Known;
use std::cmp::Reverse;
use std::path::{Path, PathBuf};

/// One photo or video of a backup.
#[derive(Debug, Clone, PartialEq)]
pub struct Photo {
    /// Its copy in the backup, sealed or not.
    pub path: PathBuf,
    pub bytes: u64,
    /// When it was taken. None when neither the photo, its name nor its file time says.
    pub taken: Option<Taken>,
    /// The photo or its name says so itself; a file time alone may be the day it was copied.
    pub sure: bool,
    pub video: bool,
}

/// A backup's photos and videos.
#[derive(Debug, Default)]
pub struct Gallery {
    /// Newest first; those without any date come last.
    pub photos: Vec<Photo>,
    /// What could not be listed, in words for the user.
    pub note: Option<String>,
}

impl Gallery {
    /// The months the photos fall in, newest first.
    pub fn months(&self) -> Vec<Month> {
        let mut from: usize = 0;
        self.photos
            .chunk_by(|a, b| month(a) == month(b))
            .map(|same| {
                let range = from..from.saturating_add(same.len());
                from = range.end;
                Month {
                    of: same.first().and_then(month),
                    photos: range,
                }
            })
            .collect()
    }
}

/// The photos of one month.
#[derive(Debug, PartialEq)]
pub struct Month {
    /// The year and month; None for the photos without any date.
    pub of: Option<(u16, u16)>,
    /// Where its photos start and end among the gallery's.
    pub photos: std::ops::Range<usize>,
}

fn month(photo: &Photo) -> Option<(u16, u16)> {
    photo.taken.map(|t| (t.year, t.month))
}

/// Today, by this computer's clock and time zone.
pub fn today() -> Option<Taken> {
    let now = std::time::SystemTime::now();
    let secs = now.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
    file_date(i64::try_from(secs).ok()?)
}

/// The photos and videos of the backup at `root`, as of run `version` (None: the latest). Their
/// dates are read once and remembered, so opening the same backup again is quick; of a backup
/// with a password nothing is remembered past this session. `say` hears how far it is.
pub fn gallery(
    root: &Path,
    version: Option<&str>,
    say: &dyn Fn(String),
) -> Result<Gallery, JobError> {
    if crate::store::needs_password(root, true) {
        return Err(JobError::Locked);
    }
    let listing = match restore::backup_listing(root, version) {
        Ok(listing) => listing,
        Err(e) if restore::no_files_saved(&e) => restore::Listing::default(),
        Err(e) => return Err(e.into()),
    };
    let note = listing.note();
    let media: Vec<_> = listing
        .files
        .into_iter()
        .filter(|(path, ..)| is_media(root, path))
        .collect();
    let mut known = Known::open(!password::has_password(root));
    let inside = Inside::new(root);
    // Every time of this gallery is in one time zone, asked for once.
    let _zone = crate::export::time::hold_zone();
    let mut said = usize::MAX;
    let dates = par_map(
        &media,
        |(path, size, mtime)| {
            let key = known::key(root, path, *size, *mtime);
            match known.get(key) {
                Some(date) => (key, date),
                None if job::stopped() => (key, None),
                None => (key, own_date(&inside, path)),
            }
        },
        &mut |n| {
            let hundreds = n.checked_div(100).unwrap_or(0);
            if hundreds != said {
                said = hundreds;
                say(format!(
                    "Reading when each photo was taken: {} of {}…",
                    count(n),
                    count(media.len())
                ));
            }
        },
    );
    if job::stopped() {
        return Err("You stopped it before every photo was read.".into());
    }
    for (key, date) in &dates {
        known.learn(*key, *date);
    }
    known.save();
    let mut photos: Vec<Photo> = media
        .into_iter()
        .zip(dates)
        .map(|((path, bytes, mtime), (_, own))| Photo {
            taken: own.or_else(|| file_date(mtime)),
            sure: own.is_some(),
            video: is_video(&path),
            path,
            bytes,
        })
        .collect();
    photos.sort_by_key(|p| Reverse(p.taken));
    Ok(Gallery { photos, note })
}
