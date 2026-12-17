//! Listing a phone's files over adb: the shell command, and reading what it printed.

use crate::backup::adb::app_folder_denied;
use crate::backup::is_junk;
use crate::phone::{Device, sh_quote};
use std::borrow::Cow;

/// Parses a `stat -c '%s %Y %n'` line into (size, mtime, rest).
pub(crate) fn parse_stat(line: &str) -> Option<(u64, i64, &str)> {
    let mut it = line.splitn(3, ' ');
    Some((
        it.next()?.parse().ok()?,
        it.next()?.parse().ok()?,
        it.next()?,
    ))
}

/// The last line of a listing command, with the exit code of what it ran. Without it the
/// listing was cut short.
pub(super) const END: &str = "__pb_end=";

/// One storage's files as the phone listed them: (size, mtime, path on the phone).
#[derive(Debug, PartialEq)]
pub(super) struct Listing {
    pub(super) rows: Vec<(u64, i64, String)>,
    /// False when some folder could not be read for another reason than being an app's private
    /// folder: then a file missing from `rows` may still be on the phone.
    pub(super) complete: bool,
    /// Files whose name has a line break: the backup's lists keep one file a line, so they are
    /// not backed up, and named.
    pub(super) broken_names: Vec<String>,
}

/// Starts and ends the names with a line break that `listing_command` prints, each ending in a
/// NUL byte.
const NAMES: &str = "__pb_names_start";
const NAMES_END: &str = "__pb_names_end";

/// What `listing_command` prints for `listed`, with `names` (each ending in NUL) after it.
#[cfg(test)]
pub(super) fn printed(listed: &str, names: &str) -> String {
    format!("{listed}{NAMES}\n{names}{NAMES_END}\n")
}

/// Lists every file under `root` with its size and time, then the exit code, then the files
/// whose path holds a line break (LF or CR), in their own name or a folder's, which split their
/// line of the listing. Errors go into the listing too, so a folder that could not be read is
/// seen. Android 6's `find` runs nothing for `-exec ... +`, so a phone whose `find` does not
/// pass a test file that way runs `stat` once per file instead.
pub(super) fn listing_command(root: &str) -> String {
    let root = sh_quote(root);
    format!(
        r#"x=+; [ "$(find /system/bin/sh -exec echo {{}} + 2>/dev/null)" = /system/bin/sh ] || x=';'; find {root}/ -type f -exec stat -c '%s %Y %n' {{}} "$x" 2>&1; echo {END}$?; nl=$(printf '\nx'); nl=${{nl%x}}; cr=$(printf '\r'); echo {NAMES}; find {root}/ -type f \( -path "*$nl*" -o -path "*$cr*" \) -print0 2>/dev/null; echo {NAMES_END}"#
    )
}

/// What `listing_command` printed, split into the listing and the names with a line break, the
/// lines those names made taken out of the listing; None when it was cut short.
fn without_broken_names(out: &str) -> Option<(Cow<'_, str>, Vec<String>)> {
    // The marker comes after the listing, whose file names may hold its text too.
    let (listed, rest) = out.rsplit_once(NAMES)?;
    let (names, _) = rest.rsplit_once(NAMES_END)?;
    let names = names
        .strip_prefix("\r\n")
        .or_else(|| names.strip_prefix('\n'))
        .unwrap_or(names);
    let names: Vec<String> = names
        .split('\0')
        .filter(|n| !n.is_empty())
        .map(String::from)
        .collect();
    // Copied only when a line is taken out: most phones have no such name.
    let mut listed = Cow::Borrowed(listed);
    // Longest first: a name can begin another one ("a\nb" and "a\nb\nc"), and the shorter must
    // not be found inside the longer's line.
    let mut longest_first: Vec<&String> = names.iter().collect();
    longest_first.sort_by_key(|n| std::cmp::Reverse(n.len()));
    for name in longest_first {
        // Its line is `<size> <time> <name>`, with the name's line breaks in it.
        let spaced = format!(" {name}");
        let mut from = 0;
        while let Some(at) = listed
            .get(from..)
            .and_then(|rest| rest.find(&spaced))
            .map(|i| i.saturating_add(from))
        {
            let end = at.saturating_add(spaced.len());
            let start = listed
                .get(..at)
                .and_then(|before| before.rfind('\n'))
                .map_or(0, |i| i.saturating_add(1));
            let numbers = listed
                .get(start..at)
                .and_then(|head| head.split_once(' '))
                .is_some_and(|(a, b)| a.parse::<u64>().is_ok() && b.parse::<i64>().is_ok());
            let whole = matches!(
                listed.get(end..).map(|rest| rest.chars().next()),
                Some(None | Some('\n' | '\r'))
            );
            if numbers && whole {
                listed.to_mut().replace_range(start..end, "");
                break;
            }
            from = end;
        }
    }
    Some((listed, names))
}

/// Reads what `listing_command` printed; None when it was cut short. "Permission denied" is
/// how Android keeps apps' private folders shut and does not make a listing incomplete; any
/// other folder refused does.
pub(super) fn parse_listing(out: &str) -> Option<Listing> {
    let (out, broken_names) = without_broken_names(out)?;
    let (mut rows, mut code, mut denied, mut failed) = (Vec::new(), None, false, false);
    for line in out.lines().map(|l| l.trim_end_matches('\r')) {
        if let Some(rc) = line.strip_prefix(END) {
            code = rc.trim().parse::<i32>().ok();
        } else if let Some((size, mtime, path)) = parse_stat(line) {
            if !is_junk(path) {
                rows.push((size, mtime, path.to_string()));
            }
        } else if line.starts_with("find:") || line.starts_with("stat:") {
            if app_folder_denied(line) {
                denied = true;
            } else {
                failed = true;
            }
        }
    }
    let code = code?;
    Some(Listing {
        rows,
        complete: !failed && (code == 0 || denied),
        broken_names: broken_names.into_iter().filter(|n| !is_junk(n)).collect(),
    })
}

/// The files under `remote_root`, or None when the phone did not finish the list.
pub(super) fn listing(phone: &dyn Device, remote_root: &str) -> Option<Listing> {
    parse_listing(
        &phone
            .shell(&listing_command(remote_root))
            .unwrap_or_default(),
    )
}

/// For the fuzz targets in fuzz/: reads any text as a phone's file listing.
#[cfg(feature = "fuzzing")]
pub fn fuzz_listing(out: &str) {
    let _ = parse_listing(out);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backup::adb::not_backed_up;
    #[cfg(unix)]
    use std::fs;

    #[test]
    fn parses_stat_lines() {
        assert_eq!(
            parse_stat("1234 1700000000 /sdcard/DCIM/a b.jpg"),
            Some((1234, 1700000000, "/sdcard/DCIM/a b.jpg"))
        );
        assert_eq!(parse_stat("-5 -10 /sdcard/old.txt"), None);
        assert_eq!(
            parse_stat("5 -10 /sdcard/old.txt"),
            Some((5, -10, "/sdcard/old.txt"))
        );
        assert_eq!(parse_stat("find: /sdcard/x: Permission denied"), None);
        assert_eq!(parse_stat(""), None);
    }

    fn row(size: u64, path: &str) -> (u64, i64, String) {
        (size, 1_700_000_000, path.to_string())
    }

    /// Runs the listing on this computer's shell, with the phone's test file at `probe`: a
    /// `find` that passes it as `-exec ... +` does lists in batches, one that does not lists
    /// file by file. Both must list the same.
    #[cfg(unix)]
    #[test]
    fn a_listing_is_the_same_whether_find_runs_stat_in_batches_or_file_by_file() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("sdcard");
        fs::create_dir_all(root.join("sp ace")).unwrap();
        fs::write(root.join("a.jpg"), "four").unwrap();
        fs::write(root.join("sp ace/it's $x.txt"), "").unwrap();
        let root = root.to_str().unwrap();
        let shell = |probe: &str| {
            let line = listing_command(root).replace("/system/bin/sh", probe);
            let out = std::process::Command::new("sh")
                .arg("-c")
                .arg(line)
                .output()
                .unwrap();
            let mut rows = parse_listing(&String::from_utf8_lossy(&out.stdout))
                .unwrap()
                .rows;
            rows.sort();
            rows.into_iter()
                .map(|(size, _, path)| (size, path))
                .collect::<Vec<_>>()
        };

        let batched = shell(&format!("{root}/a.jpg"));
        let one_by_one = shell("/no/such/file");

        let want = vec![
            (0, format!("{root}/sp ace/it's $x.txt")),
            (4, format!("{root}/a.jpg")),
        ];
        assert_eq!(batched, want);
        assert_eq!(one_by_one, want);
    }

    /// Runs the listing on this computer's shell for a folder whose name has a line break: the
    /// files inside it are named as not backed up, and no part of their name becomes a file.
    #[cfg(unix)]
    #[test]
    fn a_file_in_a_folder_with_a_line_break_is_named_as_not_backed_up() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("sdcard");
        fs::create_dir_all(root.join("odd\nfolder")).unwrap();
        fs::write(root.join("odd\nfolder/x.jpg"), "four").unwrap();
        fs::write(root.join("a.jpg"), "four").unwrap();
        let root = root.to_str().unwrap();
        let out = std::process::Command::new("sh")
            .arg("-c")
            .arg(listing_command(root))
            .output()
            .unwrap();

        let list = parse_listing(&String::from_utf8_lossy(&out.stdout)).unwrap();

        assert_eq!(list.broken_names, [format!("{root}/odd\nfolder/x.jpg")]);
        assert_eq!(
            list.rows.into_iter().map(|r| r.2).collect::<Vec<_>>(),
            [format!("{root}/a.jpg")]
        );
    }

    #[test]
    fn a_listing_without_its_end_line_was_cut_short() {
        assert_eq!(
            parse_listing(&printed("5 1700000000 /sdcard/a.jpg\n", "")),
            None
        );
        assert_eq!(parse_listing(""), None);
        assert_eq!(
            parse_listing("5 1700000000 /sdcard/a.jpg\n__pb_end=0\n"),
            None
        );
    }

    #[test]
    fn a_listing_that_ended_well_is_complete() {
        let out = "5 1700000000 /sdcard/a.jpg\r\n7 1700000000 /sdcard/DCIM/.thumbnails/t.jpg\n__pb_end=0\n";
        let want = Listing {
            rows: vec![row(5, "/sdcard/a.jpg")],
            complete: true,
            broken_names: Vec::new(),
        };
        assert_eq!(parse_listing(&printed(out, "")), Some(want));
        assert_eq!(
            parse_listing(&printed("__pb_end=0\n", "")).map(|l| l.complete),
            Some(true)
        );
    }

    #[test]
    fn app_folders_kept_shut_do_not_make_a_listing_incomplete() {
        let out = "5 1700000000 /sdcard/a.jpg\nfind: '/sdcard/Android/data/com.x': Permission denied\n__pb_end=1\n";
        assert_eq!(
            parse_listing(&printed(out, "")).map(|l| l.complete),
            Some(true)
        );
    }

    #[test]
    fn a_denied_normal_folder_makes_the_listing_incomplete() {
        let out =
            "5 1700000000 /sdcard/a.jpg\nfind: '/sdcard/Private': Permission denied\n__pb_end=1\n";

        assert_eq!(
            parse_listing(&printed(out, "")).map(|l| l.complete),
            Some(false)
        );
    }

    #[test]
    fn other_errors_make_a_listing_incomplete() {
        let cases = [
            // A file that went while it was listed, and a storage that could not be read.
            "5 1700000000 /sdcard/a.jpg\nstat: '/sdcard/b.jpg': No such file or directory\n__pb_end=1\n",
            "find: '/sdcard/': No such file or directory\n__pb_end=1\n",
            // Failed with nothing said.
            "5 1700000000 /sdcard/a.jpg\n__pb_end=1\n",
        ];
        for out in cases {
            assert_eq!(
                parse_listing(&printed(out, "")).map(|l| l.complete),
                Some(false),
                "{out}"
            );
        }
    }

    #[test]
    fn a_listing_is_copied_only_to_take_out_a_name_with_a_line_break() {
        let plain = printed("5 1700000000 /sdcard/a.jpg\n__pb_end=0\n", "");
        let odd = printed(
            "5 1700000000 /sdcard/a.jpg\n7 1700000000 /sdcard/odd\nname.jpg\n__pb_end=0\n",
            "/sdcard/odd\nname.jpg\0",
        );

        let (plain, _) = without_broken_names(&plain).unwrap();
        let (odd, _) = without_broken_names(&odd).unwrap();

        assert!(matches!(plain, Cow::Borrowed(_)));
        assert_eq!(odd, "5 1700000000 /sdcard/a.jpg\n\n__pb_end=0\n");
    }

    #[test]
    fn a_file_name_with_a_line_break_is_named_as_not_backed_up() {
        let out = printed(
            "5 1700000000 /sdcard/a.jpg\n7 1700000000 /sdcard/odd\nname.jpg\n__pb_end=0\n",
            "/sdcard/odd\nname.jpg\0",
        );

        let list = parse_listing(&out).unwrap();

        assert_eq!(list.broken_names, ["/sdcard/odd\nname.jpg"]);
        assert_eq!(
            not_backed_up(&list.broken_names[0]),
            "/sdcard/odd⏎name.jpg was not backed up because its name has a line break in it. Rename it on the phone, then back up again."
        );
    }

    #[test]
    fn a_file_named_like_the_listings_marker_is_listed() {
        let out = printed(
            "5 1700000000 /sdcard/__pb_names_start.txt\n7 1700000000 /sdcard/b.jpg\n__pb_end=0\n",
            "",
        );

        let list = parse_listing(&out).unwrap();

        assert_eq!(
            list.rows,
            [
                (5, 1_700_000_000, "/sdcard/__pb_names_start.txt".to_string()),
                (7, 1_700_000_000, "/sdcard/b.jpg".to_string())
            ]
        );
        assert!(list.complete && list.broken_names.is_empty());
    }

    #[test]
    fn parts_of_a_name_with_a_line_break_never_become_files() {
        let out = printed(
            "5 1700000000 /sdcard/a\n7 1700000000 /sdcard/a\n9 9 /sdcard/b\r\n__pb_end=0\n",
            "/sdcard/a\n9 9 /sdcard/b\r\0",
        );

        let list = parse_listing(&out).unwrap();

        assert_eq!(list.rows, [(5, 1_700_000_000, "/sdcard/a".to_string())]);
        assert!(list.complete);
    }

    #[test]
    fn a_name_with_a_line_break_that_begins_another_is_taken_out_whole() {
        let out = printed(
            "1 1700000000 /sdcard/a\nb\nc\n2 1700000000 /sdcard/a\nb\n3 1700000000 /sdcard/z.jpg\n__pb_end=0\n",
            "/sdcard/a\nb\0/sdcard/a\nb\nc\0",
        );

        let list = parse_listing(&out).unwrap();

        assert_eq!(list.rows, [(3, 1_700_000_000, "/sdcard/z.jpg".to_string())]);
        assert_eq!(list.broken_names.len(), 2);
    }
}
