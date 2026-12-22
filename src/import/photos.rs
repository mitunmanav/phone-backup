//! Photos and videos of a Google Takeout, or of any folder, put into the new backup by album,
//! with the day each was taken from the small JSON file Google writes beside it.

use super::{Gathered, Into};
use crate::disk::{Staged, fold_case, safe_name};
use crate::export::is_media;
use crate::job;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

/// Where the photos go in the backup, and on a phone after a restore.
const PLACE: &str = "files/Pictures/Imported";

/// Google cuts the name before ".json" at this many letters.
const CUT: usize = 46;

/// What Google writes after a photo's name in newer Takeouts, cut short when the name is long.
const TAIL: &str = "supplemental-metadata";

/// The photos and videos among `files`, found below `folder`.
pub(super) fn found(folder: &Path, files: &[PathBuf]) -> Vec<PathBuf> {
    let mut photos: Vec<PathBuf> = files
        .iter()
        .filter(|f| is_media(folder, f))
        .cloned()
        .collect();
    // Google writes a photo into "Photos from 2024" and again into each of its albums: the
    // albums come first, so the copy kept is in the album with a name.
    photos.sort_by_key(|p| (is_year_album(p), p.clone()));
    photos
}

fn album(photo: &Path) -> String {
    let folder = photo.parent().and_then(Path::file_name);
    folder.unwrap_or_default().to_string_lossy().into_owned()
}

/// "Photos from 2024", in any language: an album whose name ends in a year.
fn is_year_album(photo: &Path) -> bool {
    let album = album(photo);
    let last = album.rsplit(' ').next().unwrap_or_default();
    album.contains(' ') && last.len() == 4 && last.bytes().all(|b| b.is_ascii_digit())
}

/// Copies `photos` into the new backup, each once. A file that cannot be read is counted and
/// the rest go on.
pub(super) fn copy(
    photos: &[PathBuf],
    into: &Into,
    gathered: &mut Gathered,
    say: &dyn Fn(String),
) -> io::Result<()> {
    let mut sidecars: HashMap<PathBuf, Vec<Sidecar>> = HashMap::new();
    let mut taken: HashSet<String> = HashSet::new();
    // The contents copied so far, by size: only photos of one size are compared.
    let mut copied: HashMap<u64, HashSet<[u8; 32]>> = HashMap::new();
    for (i, photo) in photos.iter().enumerate() {
        if job::stopped() {
            return Ok(());
        }
        if i % 20 == 0 {
            say(format!(
                "Copying photos and videos: {} of {}…",
                crate::words::count(i),
                crate::words::count(photos.len())
            ));
        }
        let folder = photo.parent().unwrap_or(photo);
        let beside = sidecars
            .entry(folder.to_path_buf())
            .or_insert_with(|| read_sidecars(folder));
        let name = photo.file_name().unwrap_or_default().to_string_lossy();
        let when = beside
            .iter()
            .find(|s| s.is_of(&name))
            .map(|s| s.taken)
            .or_else(|| {
                let made = fs::metadata(photo).ok()?.modified().ok()?;
                Some(made.duration_since(UNIX_EPOCH).ok()?.as_secs())
            });
        let size = match fs::metadata(photo) {
            Ok(m) => m.len(),
            Err(_) => {
                gathered.unread = gathered.unread.saturating_add(1);
                continue;
            }
        };
        let same_size = copied.entry(size).or_default();
        if !same_size.is_empty()
            && sum(photo, &mut io::sink()).is_ok_and(|s| same_size.contains(&s))
        {
            gathered.copies = gathered.copies.saturating_add(1);
            continue;
        }
        let rel = free_name(&album(photo), &name, &mut taken);
        let to = into.place(&rel)?;
        let mut staged = Staged::new(&to)?;
        let sum = match sum(photo, staged.file()?) {
            Ok(sum) => sum,
            // A full drive ends the import; a photo that does not read is left out.
            Err(Failed::Writing(e)) => return Err(e),
            Err(Failed::Reading) => {
                gathered.unread = gathered.unread.saturating_add(1);
                continue;
            }
        };
        if let Some(at) = when.and_then(|s| UNIX_EPOCH.checked_add(Duration::from_secs(s))) {
            staged.file()?.set_modified(at)?;
        }
        staged.commit()?;
        same_size.insert(sum);
        let hex: String = sum.iter().map(|b| format!("{b:02x}")).collect();
        gathered.sums.insert(to, hex);
        gathered.photos = gathered.photos.saturating_add(1);
    }
    Ok(())
}

enum Failed {
    Reading,
    Writing(io::Error),
}

/// Copies `from` to `to` and returns the SHA-256 of what was copied.
fn sum(from: &Path, to: &mut dyn Write) -> Result<[u8; 32], Failed> {
    let mut file = fs::File::open(from).map_err(|_| Failed::Reading)?;
    let mut sum = Sha256::new();
    let mut buffer = vec![0; 1 << 18];
    loop {
        let n = file.read(&mut buffer).map_err(|_| Failed::Reading)?;
        let read = buffer.get(..n).unwrap_or_default();
        if read.is_empty() {
            return Ok(sum.finalize().into());
        }
        sum.update(read);
        to.write_all(read).map_err(Failed::Writing)?;
    }
}

/// A place for `name` in `album` no other photo has: "a.jpg", "a (2).jpg"…
fn free_name(album: &str, name: &str, taken: &mut HashSet<String>) -> String {
    let (album, name) = (safe_name(album), safe_name(name));
    let (stem, ext) = match name.rsplit_once('.') {
        Some((stem, ext)) => (stem.to_string(), format!(".{ext}")),
        None => (name, String::new()),
    };
    let mut n: usize = 1;
    loop {
        let numbered = match n {
            1 => format!("{stem}{ext}"),
            n => format!("{stem} ({n}){ext}"),
        };
        let rel = format!("{PLACE}/{album}/{numbered}");
        if taken.insert(fold_case(&rel)) {
            return rel;
        }
        n = n.saturating_add(1);
    }
}

/// What Google wrote beside a photo.
struct Sidecar {
    /// The photo's name, as far as the JSON's own name holds it.
    of: String,
    /// The "(1)" of a second photo with one name, which Google puts in another place.
    number: Option<u32>,
    /// When it was taken, in Unix seconds.
    taken: u64,
}

fn read_sidecars(folder: &Path) -> Vec<Sidecar> {
    fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let stem = name.strip_suffix(".json")?;
            // The biggest ones hold a face or two: far under this.
            let small = entry.metadata().ok()?.len() < 1 << 20;
            let text = small.then(|| fs::read_to_string(entry.path()).ok())??;
            let json: serde_json::Value = serde_json::from_str(&text).ok()?;
            let taken = json
                .pointer("/photoTakenTime/timestamp")?
                .as_str()?
                .parse()
                .ok()?;
            let (of, number) = numbered(stem);
            Some(Sidecar {
                of: of.to_string(),
                number,
                taken,
            })
        })
        .collect()
}

/// "a.jpg(1)" as "a.jpg" and 1.
fn numbered(name: &str) -> (&str, Option<u32>) {
    name.strip_suffix(')')
        .and_then(|n| n.rsplit_once('('))
        .and_then(|(rest, n)| Some((rest, n.parse().ok()?)))
        .map_or((name, None), |(rest, n)| (rest, Some(n)))
}

impl Sidecar {
    /// True when this is the JSON of the photo `name`. "a(1).jpg" has its JSON in "a.jpg(1).json",
    /// "a-edited.jpg" in "a.jpg.json", and a long name is cut short in its JSON's.
    fn is_of(&self, name: &str) -> bool {
        let (stem, ext) = name.rsplit_once('.').unwrap_or((name, ""));
        let (stem, number) = numbered(stem);
        let stem = stem.strip_suffix("-edited").unwrap_or(stem);
        let whole = format!("{stem}.{ext}");
        if number != self.number {
            return false;
        }
        if self.of == whole {
            return true;
        }
        match self.of.strip_prefix(&format!("{whole}.")) {
            Some(tail) => TAIL.starts_with(tail),
            None => self.of.chars().count() >= CUT.saturating_sub(1) && whole.starts_with(&self.of),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn is_of(json: &str, photo: &str) -> bool {
        let (of, number) = numbered(json.strip_suffix(".json").unwrap());
        let sidecar = Sidecar {
            of: of.into(),
            number,
            taken: 0,
        };
        sidecar.is_of(photo)
    }

    #[test]
    fn a_photo_finds_the_json_google_wrote_for_it() {
        for (json, photo) in [
            ("IMG_1.jpg.json", "IMG_1.jpg"),
            ("IMG_1.jpg.supplemental-metadata.json", "IMG_1.jpg"),
            (
                "IMG_20200101_123456789.jpg.supplemental-me.json",
                "IMG_20200101_123456789.jpg",
            ),
            ("IMG_1.jpg(1).json", "IMG_1(1).jpg"),
            ("IMG_1.jpg.supplemental-metadata(1).json", "IMG_1(1).jpg"),
            ("IMG_1.jpg.json", "IMG_1-edited.jpg"),
            (
                "Screenshot_20200101-123456_A very long app nam.json",
                "Screenshot_20200101-123456_A very long app name.jpg",
            ),
        ] {
            assert!(is_of(json, photo), "{json} for {photo}");
        }
        for (json, photo) in [
            ("IMG_1.jpg.json", "IMG_1(1).jpg"),
            ("IMG_1.jpg(1).json", "IMG_1.jpg"),
            ("IMG_1.jpg.json", "IMG_10.jpg"),
            ("IMG_1.jpg.notes.json", "IMG_1.jpg"),
            ("IMG.json", "IMG_1.jpg"),
        ] {
            assert!(!is_of(json, photo), "{json} for {photo}");
        }
    }

    #[test]
    fn a_year_folder_is_told_from_an_album_in_any_language() {
        for (folder, year) in [
            ("Photos from 2024", true),
            ("Fotos von 2024", true),
            ("Goa trip", false),
            ("2024", false),
        ] {
            let photo = Path::new("Takeout").join(folder).join("a.jpg");
            assert_eq!(is_year_album(&photo), year, "{folder}");
        }
    }

    #[test]
    fn two_photos_never_share_a_name() {
        let mut taken = HashSet::new();
        let mut name = |n: &str| free_name("Goa", n, &mut taken);
        assert_eq!(name("a.jpg"), format!("{PLACE}/Goa/a.jpg"));
        assert_eq!(name("A.JPG"), format!("{PLACE}/Goa/A (2).JPG"));
    }
}
