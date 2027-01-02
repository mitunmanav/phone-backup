//! Plain-English sizes, counts and lists for messages shown to the user, and the words for the
//! parts of the computer that Windows and Linux call by different names.

/// 1_200_000_000_000 -> "1.2 TB", 1_500_000_000 -> "1.5 GB", 350_000_000 -> "350 MB", 1_500 -> "2 KB"
pub fn size(bytes: u64) -> String {
    if bytes <= 999_000 {
        format!("{} KB", bytes.div_ceil(1_000))
    } else if bytes >= 999_950_000_000 {
        format!("{:.1} TB", bytes as f64 / 1e12)
    } else if bytes >= 1_000_000_000 {
        format!("{:.1} GB", bytes as f64 / 1e9)
    } else {
        format!("{} MB", bytes.div_ceil(1_000_000))
    }
}

/// How much of `total` is done, short enough for a tile: both in the total's unit, which is said
/// once. 34 MB and 331 MB -> "34 of 331 MB"
pub fn part_of(done: u64, total: u64) -> String {
    let whole = size(total);
    if (100_000_000_000..999_950_000_000).contains(&total) {
        return format!("{} of {} GB", done / 1_000_000_000, total / 1_000_000_000);
    }
    let part = match whole.rsplit(' ').next() {
        Some("KB") => done.div_ceil(1_000).to_string(),
        Some("MB") => done.div_ceil(1_000_000).to_string(),
        Some("GB") => format!("{:.1}", done as f64 / 1e9),
        _ => format!("{:.1}", done as f64 / 1e12),
    };
    format!("{part} of {whole}")
}

/// 1280 -> "1,280"
pub fn count(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// 1 -> "1 file", 1280 -> "1,280 files"
pub fn files(n: usize) -> String {
    format!("{} {}", count(n), if n == 1 { "file" } else { "files" })
}

/// The verb for a count: "1 file was", "2 files were".
pub fn were(n: usize) -> &'static str {
    if n == 1 { "was" } else { "were" }
}

/// 1 -> "1 file had changed since it was backed up", 2 -> "2 files had changed since they were
/// backed up": for files that no longer match the checksum the backup lists.
pub fn changed_since_backup(n: usize) -> String {
    format!(
        "{} had changed since {} backed up",
        files(n),
        if n == 1 { "it was" } else { "they were" }
    )
}

/// ["a"] -> "a", ["a", "b"] -> "a or b", ["a", "b", "c"] -> "a, b or c"
pub fn or_list(items: &[String]) -> String {
    join_list(items, "or")
}

/// ["a"] -> "a", ["a", "b"] -> "a and b", ["a", "b", "c"] -> "a, b and c"
pub fn and_list(items: &[String]) -> String {
    join_list(items, "and")
}

fn join_list(items: &[String], conj: &str) -> String {
    match items.split_last() {
        Some((last, [])) => last.clone(),
        Some((last, rest)) => format!("{} {conj} {last}", rest.join(", ")),
        None => String::new(),
    }
}

// The parts of the computer each system names its own way. Macros, so that they join other text
// in `concat!` and the whole stays one `&'static str`. Windows keeps the words it has always had.

/// "this PC" on Windows, "this computer" on Linux.
#[macro_export]
macro_rules! this_pc {
    () => {
        $crate::by_system!("this PC", "this computer")
    };
}

/// "your PC" on Windows, "your computer" on Linux.
#[macro_export]
macro_rules! your_pc {
    () => {
        $crate::by_system!("your PC", "your computer")
    };
}

/// Where a deleted backup goes and can be brought back from: "the Recycle Bin", "the Trash".
#[macro_export]
macro_rules! the_trash {
    () => {
        $crate::by_system!("the Recycle Bin", "the Trash")
    };
}

/// The program that shows the computer's folders: "Explorer", "your file manager".
#[macro_export]
macro_rules! file_manager {
    () => {
        $crate::by_system!("Explorer", "your file manager")
    };
}

/// A folder entry that leads somewhere else: "a link or junction" on Windows, "a symbolic link"
/// on Linux, which has no junctions.
#[macro_export]
macro_rules! a_link {
    () => {
        $crate::by_system!("a link or junction", "a symbolic link")
    };
}

/// What the list of renamed files gives back: without it a restore uses the names a backup
/// gave its files, "their Windows names" on Windows. On Linux too the backup gives each file a
/// name Windows can keep, so it can be opened there.
#[macro_export]
macro_rules! changed_names {
    () => {
        $crate::by_system!("their Windows names", "the names the backup gave them")
    };
}

/// The system's own name: "Windows", "Linux".
#[macro_export]
macro_rules! system_name {
    () => {
        $crate::by_system!("Windows", "Linux")
    };
}

/// One piece of text in each system's own words: the first on Windows and other systems, the
/// second on Linux. Each is a string literal, so the pick still joins other text in `concat!`.
#[macro_export]
macro_rules! by_system {
    ($windows:literal, $linux:literal $(,)?) => {
        $crate::__pick_system!($windows, $linux)
    };
}

#[doc(hidden)]
#[cfg(not(target_os = "linux"))]
#[macro_export]
macro_rules! __pick_system {
    ($windows:literal, $linux:literal) => {
        $windows
    };
}

#[doc(hidden)]
#[cfg(target_os = "linux")]
#[macro_export]
macro_rules! __pick_system {
    ($windows:literal, $linux:literal) => {
        $linux
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_names_links_and_renamed_files_its_own_way() {
        assert_eq!(crate::a_link!(), "a symbolic link");
        assert!(!crate::changed_names!().contains("Windows"));
        assert!(!crate::disk::LINK_IN_THE_WAY.contains("junction"));
    }

    #[test]
    fn and_list_joins_the_last_with_and() {
        let items = |s: &[&str]| s.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(and_list(&items(&["a"])), "a");
        assert_eq!(and_list(&items(&["a", "b", "c"])), "a, b and c");
    }

    #[test]
    fn writes_sizes_in_kb_mb_and_gb() {
        assert_eq!(size(1_500_000_000), "1.5 GB");
        assert_eq!(size(999_900_000_000), "999.9 GB");
        assert_eq!(size(999_950_000_000), "1.0 TB");
        assert_eq!(size(1_205_300_000_000), "1.2 TB");
        assert_eq!(size(350_000_000), "350 MB");
        assert_eq!(size(0), "0 KB");
        assert_eq!(size(1), "1 KB");
        assert_eq!(size(999_000), "999 KB");
        assert_eq!(size(999_001), "1 MB");
    }

    #[test]
    fn writes_counts_with_commas() {
        assert_eq!(count(0), "0");
        assert_eq!(count(999), "999");
        assert_eq!(count(1_280), "1,280");
        assert_eq!(count(1_234_567), "1,234,567");
    }

    #[test]
    fn says_file_or_files_and_was_or_were() {
        assert_eq!(files(1), "1 file");
        assert_eq!(files(0), "0 files");
        assert_eq!(files(1_280), "1,280 files");
        assert_eq!(were(1), "was");
        assert_eq!(were(2), "were");
    }

    #[test]
    fn joins_choices_with_or() {
        let list =
            |items: &[&str]| or_list(&items.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(list(&[]), "");
        assert_eq!(list(&["a"]), "a");
        assert_eq!(list(&["a", "b"]), "a or b");
        assert_eq!(list(&["a", "b", "c"]), "a, b or c");
    }

    /// The Windows words are the ones the app has always shown: nothing here changes them.
    #[cfg(not(target_os = "linux"))]
    #[test]
    fn windows_keeps_its_own_words() {
        assert_eq!(crate::this_pc!(), "this PC");
        assert_eq!(crate::your_pc!(), "your PC");
        assert_eq!(crate::the_trash!(), "the Recycle Bin");
        assert_eq!(crate::file_manager!(), "Explorer");
        assert_eq!(crate::system_name!(), "Windows");
        assert_eq!(concat!("free on ", crate::this_pc!()), "free on this PC");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_names_the_parts_of_a_linux_computer() {
        assert_eq!(crate::this_pc!(), "this computer");
        assert_eq!(crate::your_pc!(), "your computer");
        assert_eq!(crate::the_trash!(), "the Trash");
        assert_eq!(crate::file_manager!(), "your file manager");
        assert_eq!(crate::system_name!(), "Linux");
        assert_eq!(
            concat!("free on ", crate::this_pc!()),
            "free on this computer"
        );
    }
}
