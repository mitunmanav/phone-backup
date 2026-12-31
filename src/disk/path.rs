//! Paths inside a backup, and the one list of characters Windows refuses in a name.
//!
//! A [`BackupRel`] is a place inside a backup written with `/`: relative, every part a name
//! Windows can keep, and no part one of this app's unfinished copies. It is made only by
//! [`BackupRel::new`], which checks all that, or [`BackupRel::fixed`] for a name written in
//! this code. [`BackupRoot::at`] is the only way to turn one into a path on this computer, so a
//! name read from a damaged `run.json`, checksum list, list of renamed files or archive can
//! never point outside the backup or at a file Windows would take for another.
//!
//! A [`PhonePath`] is the same for the phone: a place under one of its storage roots that a
//! restore may write to.

// Names in this module come from a phone or a backup, which can hold anything:
// arithmetic that could overflow and indexing that could panic are refused here.
#![cfg_attr(
    not(test),
    warn(
        clippy::arithmetic_side_effects,
        clippy::indexing_slicing,
        clippy::cast_possible_truncation
    )
)]

use std::borrow::{Borrow, Cow};
use std::fmt;
use std::ops::Deref;
use std::path::{Path, PathBuf};

/// The characters Windows refuses in a file or folder name, besides the control characters.
/// The only such list in the app.
pub const FORBIDDEN: &str = r#"<>:"/\|?*"#;

/// True for a character Windows refuses in a name: a control character or one of [`FORBIDDEN`].
pub fn refused(c: char) -> bool {
    c < ' ' || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
}

/// True for one part of a path that Windows keeps as it is: not empty, not `.` or `..`, no
/// refused character, no trailing dot or space (Windows drops them, so `a.` and `a` would be
/// one file), and no device name such as `CON` or `nul.txt`.
pub fn fit_part(part: &str) -> bool {
    !part.is_empty()
        && part != "."
        && part != ".."
        && !part.bytes().any(|b| {
            b < b' '
                || matches!(
                    b,
                    b'<' | b'>' | b':' | b'"' | b'/' | b'\\' | b'|' | b'?' | b'*'
                )
        })
        && !part.ends_with(['.', ' '])
        && !super::is_device_name(part)
}

/// `name` with letter case taken out, so two names Windows takes for one file read the same.
/// Letter by letter, as Windows does: `str::to_lowercase` gives a capital sigma another small
/// letter at the end of a word than inside one.
pub fn fold_case(name: &str) -> String {
    if name.is_ascii() {
        name.to_ascii_lowercase()
    } else {
        name.chars().flat_map(char::to_lowercase).collect()
    }
}

/// True when Windows takes `a` and `b` for the same name: the same letters by Windows' own table
/// of capital letters. For tests, which hold [`fold_case`] to it.
#[cfg(all(test, windows))]
pub(crate) fn same_on_windows(a: &str, b: &str) -> bool {
    a.encode_utf16()
        .map(capital)
        .eq(b.encode_utf16().map(capital))
}

/// The capital of one UTF-16 unit in Windows' own table, the one file names are compared by.
#[cfg(all(test, windows))]
fn capital(c: u16) -> u16 {
    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn RtlUpcaseUnicodeChar(c: u16) -> u16;
    }
    // SAFETY: it takes one UTF-16 unit and gives one back, and reads nothing else.
    unsafe { RtlUpcaseUnicodeChar(c) }
}

/// Where Windows' table is not at hand: the same letters, each made small on its own.
#[cfg(all(test, not(windows)))]
pub(crate) fn same_on_windows(a: &str, b: &str) -> bool {
    a.chars()
        .flat_map(char::to_lowercase)
        .eq(b.chars().flat_map(char::to_lowercase))
}

/// A place inside a backup, such as `files/DCIM/a.jpg`. See the module notes.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BackupRel(Cow<'static, str>);

impl BackupRel {
    /// `text` as a place inside a backup, or None when it is empty, starts with `/`, has a part
    /// Windows cannot keep (see [`fit_part`]), or has a part that is one of this app's
    /// unfinished copies.
    pub fn new(text: &str) -> Option<Self> {
        Self::checks(text).then(|| Self(Cow::Owned(text.to_string())))
    }

    /// [`BackupRel::new`] for text already owned, kept rather than copied: for paths read by
    /// the hundred thousand, as from a version record.
    pub fn from_string(text: String) -> Option<Self> {
        Self::checks(&text).then_some(Self(Cow::Owned(text)))
    }

    /// True when `text` may be a place inside a backup, as [`BackupRel::new`] says.
    pub(crate) fn checks(text: &str) -> bool {
        text.split('/')
            .all(|part| fit_part(part) && !super::is_staging(part))
    }

    /// A name written in this code, such as `apps` or `run.json`. Not checked when it is made:
    /// the tests check every one (see `every_fixed_name_is_a_backup_path`).
    pub const fn fixed(name: &'static str) -> Self {
        Self(Cow::Borrowed(name))
    }

    /// This path with `-n` added to its last part (`_n` when `sep` is `_`), such as `one-2` or
    /// `Pixel_7_ABC_2`. Always a backup path: a dash or underscore and digits after a part that
    /// a backup can hold leave no trailing dot or space, no device name and no temporary name.
    pub fn numbered(&self, sep: char, n: usize) -> BackupRel {
        let sep = if sep == '_' { '_' } else { '-' };
        Self(Cow::Owned(format!("{}{sep}{n}", self.0)))
    }

    /// The text, with `/` between parts.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// This place with `more` below it.
    pub fn child(&self, more: &BackupRel) -> BackupRel {
        Self(Cow::Owned(format!("{}/{}", self.0, more.0)))
    }

    /// The last part: the file or folder's own name.
    pub fn name(&self) -> &str {
        self.0.rsplit('/').next().unwrap_or_default()
    }
}

impl Deref for BackupRel {
    type Target = str;
    fn deref(&self) -> &str {
        &self.0
    }
}

impl Borrow<str> for BackupRel {
    fn borrow(&self) -> &str {
        &self.0
    }
}

impl AsRef<str> for BackupRel {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl PartialEq<str> for BackupRel {
    fn eq(&self, other: &str) -> bool {
        *self.0 == *other
    }
}

impl PartialEq<&str> for BackupRel {
    fn eq(&self, other: &&str) -> bool {
        *self.0 == **other
    }
}

impl fmt::Display for BackupRel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl fmt::Debug for BackupRel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&*self.0, f)
    }
}

/// A folder that holds backups or is one: the only way to make a path below it.
pub trait BackupRoot {
    /// The path of `rel` below this folder, with this computer's separator.
    fn at(&self, rel: &BackupRel) -> PathBuf;
}

impl BackupRoot for Path {
    fn at(&self, rel: &BackupRel) -> PathBuf {
        let mut out = self.to_path_buf();
        out.extend(rel.split('/'));
        out
    }
}

impl BackupRoot for PathBuf {
    fn at(&self, rel: &BackupRel) -> PathBuf {
        self.as_path().at(rel)
    }
}

/// A place on the phone that a restore may write to: below one of the phone's storage roots,
/// and not in another app's own folder. See [`PhonePath::new`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PhonePath(String);

impl PhonePath {
    /// `remote` when it lies below `root` (such as `/sdcard` or `/storage/1234-ABCD`) with no
    /// empty, `.` or `..` part, no `\` and no control character, and not in `Android/data` or
    /// `Android/obb`, where each app keeps its own files. A root that is only another name for
    /// the phone's own storage (`/storage/emulated`, `/storage/self`) is refused, as the app
    /// folders sit deeper there and this check would miss them. The error names the path.
    // See Android shared storage: https://developer.android.com/training/data-storage/shared
    pub fn new(root: &str, remote: &str) -> Result<Self, String> {
        let own = matches!(root, "/storage/emulated" | "/storage/self");
        let relative = remote.strip_prefix(root).and_then(|p| p.strip_prefix('/'));
        let valid = !own
            && relative.is_some_and(|p| {
                let mut parts = p.split('/');
                let first = parts.next().unwrap_or_default();
                let second = parts.next().unwrap_or_default();
                let app_folder = first.eq_ignore_ascii_case("android")
                    && (second.eq_ignore_ascii_case("data") || second.eq_ignore_ascii_case("obb"));
                !p.contains('\\')
                    && !p.chars().any(char::is_control)
                    && p.split('/').all(|part| !matches!(part, "" | "." | ".."))
                    && !app_folder
            });
        if valid {
            Ok(Self(remote.to_string()))
        } else {
            Err(format!(
                "The backup names a phone path that is not safe to write to: {remote}"
            ))
        }
    }

    /// The path on the phone.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Deref for PhonePath {
    type Target = str;
    fn deref(&self) -> &str {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disk::odd;
    use proptest::prelude::*;

    /// Any text at all read as a place in a backup: what is accepted lies below the backup,
    /// part for part as it is written, and is a name Windows keeps as it is.
    fn accepted_paths_stay_inside(text: &str, n: usize) -> Result<(), TestCaseError> {
        let Some(rel) = BackupRel::new(text) else {
            return Ok(());
        };
        let root = Path::new(if cfg!(windows) { r"C:\b" } else { "/b" });
        for rel in [rel.clone(), rel.numbered('-', n), rel.child(&rel)] {
            let at = root.at(&rel);
            let below: Vec<String> = at
                .strip_prefix(root)
                .unwrap()
                .components()
                .map(|part| match part {
                    std::path::Component::Normal(name) => name.to_str().unwrap().to_string(),
                    other => panic!("{other:?} in {rel}"),
                })
                .collect();
            prop_assert_eq!(below.join("/"), rel.as_str());
            prop_assert!(!below.is_empty());
            // Windows' own reading of the path: it drops trailing dots and spaces, and takes
            // device names out of the folder.
            prop_assert_eq!(&std::path::absolute(&at).unwrap(), &at);
            prop_assert_eq!(BackupRel::new(&rel), Some(rel));
        }
        Ok(())
    }

    /// Any text read as a place on the phone: what is accepted lies below the storage root and
    /// outside the folders each app keeps to itself.
    fn accepted_phone_paths_stay_in_storage(text: &str) -> Result<(), TestCaseError> {
        let remote = format!("/sdcard/{text}");
        let Ok(path) = PhonePath::new("/sdcard", &remote) else {
            return Ok(());
        };
        let parts: Vec<&str> = path.split('/').skip(2).collect();
        prop_assert!(!parts.is_empty());
        prop_assert!(parts.iter().all(|p| !["", ".", ".."].contains(p)));
        prop_assert!(
            !(parts[0].eq_ignore_ascii_case("Android")
                && parts
                    .get(1)
                    .is_some_and(|p| ["data", "obb"].contains(&&*p.to_ascii_lowercase())))
        );
        Ok(())
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1_000))]
        #[test]
        fn any_accepted_path_stays_inside_and_keeps_its_name(text in odd::any_path(), n in 0usize..1000) {
            accepted_paths_stay_inside(&text, n)?;
            accepted_phone_paths_stay_in_storage(&text)?;
        }
    }

    mod many {
        use super::*;

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(100_000))]
            #[test]
            #[ignore = "100,000 cases: run with cargo full"]
            fn any_accepted_path_stays_inside_and_keeps_its_name(text in odd::any_path(), n in 0usize..1000) {
                accepted_paths_stay_inside(&text, n)?;
                accepted_phone_paths_stay_in_storage(&text)?;
            }
        }
    }

    #[test]
    fn names_windows_takes_for_one_fold_to_one() {
        // A capital sigma at the end of a word has a small letter of its own; Windows knows
        // only the other one.
        for (a, b) in [
            ("IMG.JPG", "img.jpg"),
            ("ÉTÉ.txt", "été.TXT"),
            ("ΟΔΟΣ 2.jpg", "οδοσ 2.jpg"),
        ] {
            assert!(same_on_windows(a, b), "{a} {b}");
            assert_eq!(fold_case(a), fold_case(b));
        }
        assert_ne!(fold_case("a.jpg"), fold_case("b.jpg"));
    }

    /// Every letter in turn, so a new version of Rust or Windows cannot part the two unseen.
    #[cfg(windows)]
    #[test]
    fn folding_case_never_parts_letters_windows_takes_for_one() {
        let mut by_capital = std::collections::HashMap::<u16, String>::new();
        for c in ('\0'..='\u{ffff}').map(String::from) {
            let unit = c.encode_utf16().next().unwrap();
            let first = by_capital
                .entry(capital(unit))
                .or_insert_with(|| fold_case(&c));
            assert_eq!(*first, fold_case(&c), "{c:?}");
        }
    }

    #[test]
    fn a_backup_path_stays_inside_and_keeps_its_name_on_windows() {
        for good in [
            "files/DCIM/a.jpg",
            "apps",
            "a b/c.d",
            "files/.nomedia",
            "名前/写真.jpg",
        ] {
            assert_eq!(BackupRel::new(good).as_deref(), Some(good), "{good}");
        }
        for bad in [
            "",
            "/etc/passwd",
            "files//a",
            "files/",
            "./a",
            "files/../../a",
            "..",
            "C:/a",
            "files\\..\\a",
            "files/a.",
            "files/a ",
            "files/CON",
            "files/nul.txt",
            "files/a|b",
            "files/a\nb",
            "files/.phone-backup-12-3.part",
        ] {
            assert_eq!(BackupRel::new(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn a_backup_path_is_made_below_its_root_part_by_part() {
        let root = Path::new("backups").join("Pixel");
        let rel = BackupRel::new("files/DCIM/a.jpg").unwrap();
        assert_eq!(
            root.at(&rel),
            Path::new("backups/Pixel/files/DCIM/a.jpg")
                .components()
                .collect::<PathBuf>()
        );
        assert_eq!(rel.name(), "a.jpg");
        let dir = BackupRel::fixed("files");
        assert_eq!(dir.child(&BackupRel::fixed("a")).as_str(), "files/a");
    }

    #[test]
    fn a_numbered_path_is_still_a_backup_path() {
        for name in ["one", "CO", "LPT", "Pixel 7_ABC", "files/a.b"] {
            for sep in ['-', '_', '/', '.'] {
                let n = BackupRel::new(name).unwrap().numbered(sep, 2);
                assert_eq!(BackupRel::new(n.as_str()).as_ref(), Some(&n), "{n}");
            }
        }
        assert_eq!(BackupRel::fixed("one").numbered('-', 0), "one-0");
        assert_eq!(BackupRel::fixed("p").numbered('_', 3), "p_3");
        assert_eq!(BackupRel::fixed("p").numbered('/', 3), "p-3");
    }

    #[test]
    fn a_backup_path_reads_as_its_text() {
        let rel = BackupRel::new("files/a.jpg").unwrap();
        assert_eq!(rel, "files/a.jpg");
        assert!(rel.starts_with("files/"));
        assert_eq!(rel.to_string(), "files/a.jpg");
        assert_eq!(format!("{rel:?}"), "\"files/a.jpg\"");
        let map = std::collections::BTreeMap::from([(rel, 1)]);
        assert_eq!(map.get("files/a.jpg"), Some(&1));
    }

    #[test]
    fn refused_characters_are_the_ones_windows_refuses() {
        for c in FORBIDDEN.chars().chain(['\0', '\t', '\u{1f}']) {
            assert!(refused(c), "{c:?}");
        }
        for c in ['a', ' ', '.', '-', 'é', '😀'] {
            assert!(!refused(c), "{c:?}");
        }
    }

    #[test]
    fn a_phone_path_stays_in_shared_storage() {
        assert_eq!(
            PhonePath::new("/sdcard", "/sdcard/DCIM/a.jpg").map(|p| p.as_str().to_string()),
            Ok("/sdcard/DCIM/a.jpg".to_string())
        );
        for bad in [
            "/sdcard",
            "/sdcard/",
            "/sdcard/../data/a",
            "/sdcard/Android/data/com.x/a",
            "/sdcard/android/OBB/a",
            "/sdcardx/a",
            "/sdcard/a\\b",
            "/sdcard/a\nb",
        ] {
            assert!(PhonePath::new("/sdcard", bad).is_err(), "{bad:?}");
        }
        assert!(PhonePath::new("/storage/emulated", "/storage/emulated/0/a").is_err());
    }

    /// Timing runs: `cargo speed`.
    mod speed {
        use super::*;
        use std::hint::black_box;
        use std::time::Instant;

        /// The path checks done for every file, a million times each.
        #[test]
        #[ignore = "timing run"]
        fn paths_checked_a_million_times() {
            let path = "files/DCIM/000/IMG_000000.jpg";
            let started = Instant::now();
            for _ in 0..1_000_000 {
                black_box(BackupRel::new(black_box(path)));
            }
            println!("BackupRel::new x 1,000,000: {:?}", started.elapsed());
            let started = Instant::now();
            for _ in 0..1_000_000 {
                black_box(fold_case(black_box(path)));
            }
            println!("fold_case x 1,000,000: {:?}", started.elapsed());
            let started = Instant::now();
            for _ in 0..1_000_000 {
                let _ = black_box(PhonePath::new("/sdcard", "/sdcard/DCIM/000/IMG_000000.jpg"));
            }
            println!("PhonePath::new x 1,000,000: {:?}", started.elapsed());
            let started = Instant::now();
            for _ in 0..1_000_000 {
                black_box(fit_part(black_box("IMG_000000.jpg")));
            }
            println!("fit_part x 1,000,000: {:?}", started.elapsed());
        }
    }
}
