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
/// seen.
///
/// How it lists, step by step:
///
/// - Batches. `find -print0` hands the files to `xargs -0 -s BATCH`, which runs `stat` on at
///   most `BATCH` bytes of names at a time. It used `find -exec stat {} +`, but a newer toybox
///   `find` fills a batch up to the kernel's limit without counting `stat -c '%s %Y %n'`
///   itself: on a real phone a big folder made one batch too long, `find` printed "exec stat:
///   Argument list too long" and gave up on the rest of the storage.
/// - Errors on their own stream. `find` walks the storage while `stat` prints, and `stat`
///   prints its lines in chunks that may end inside a line. When their errors shared the stream
///   of `stat`'s lines, a real phone's test found a `find` error about an app's folder spliced
///   into a file's line in 1 run of 6: the listing read as incomplete and that file was missing.
///   So every error of the pipe, from `find`, `xargs`, `sh` and `stat`, goes to a third stream
///   (fd 3), saved in the shell while the pipe runs; only `stat`'s lines go to the output (fd
///   4). After the pipe ended, the saved errors are printed to the output, each a whole line,
///   before the exit code's line.
/// - Exit code. A pipe hides how `find` ended, so `find` and `xargs` write their exit codes to
///   the third stream too, each on a line of its own (`__f=` for `find`, `__x=` for `xargs`),
///   and those lines are not printed. The listing's exit code is `xargs`'s, or `find`'s when
///   `xargs` ended well: `find` often ends with 1 for the app folders Android keeps shut, which
///   leaves the listing complete, and must not hide a `stat` that failed without a word. A code
///   not found leaves the exit code's line empty, and the listing is taken as cut short.
/// - Empty storage. `stat` runs through `sh`, so that a storage with no files runs nothing: an
///   older `xargs` runs its command once even on empty input.
/// - Three ways to list, newest first. First, when its probes pass, `xargs -0 -s` runs `stat`
///   in batches of `BATCH` bytes. Android 6's Toybox `xargs -0 -s` passes `-print0`, `-0` and
///   `-s` through a single-file probe but drops the entry that crosses a batch limit, and its
///   `find -path` cannot match a path across `/`; so a second probe sends a long batch through
///   `xargs` too, and when either probe fails the next way runs. Second, when `read -r -d ''`
///   reads NUL-delimited names (Android 6's `mksh` and `bash`), one `find -print0` pipes into a
///   `sh` loop that batches names at 16,384 bytes and runs `stat` on each batch. This way
///   handles newline names and folders at any depth and never drops a traversal error; it uses
///   neither `-path` nor `-prune`. Third, when `read -d ''` or `find -print0` is missing (such
///   as `dash`), each file is `stat`ed by `find -exec sh -c 'stat ...' {} ';'`, with errors on
///   fd 3 and a line there when `stat` fails without a word. The names with a line break are
///   found by `find -path` when its probe shows `-path` crosses `/`, or by the NUL-safe
///   `read -r -d ''` loop when it does not (Android 6).
pub(super) fn listing_command(root: &str) -> String {
    let root = sh_quote(root);
    format!(
        r#"nl=$(printf '\nx'); nl=${{nl%x}}; cr=$(printf '\r'); {{ s=$( {{ if [ "$(find /system/bin/sh -print0 2>/dev/null | xargs -0 -s {BATCH} echo 2>&1)" = /system/bin/sh ] && [ "$(w=aaaaaaaaaa; w=$w$w$w$w$w$w$w$w$w$w; w=$w$w$w$w$w$w$w$w$w$w; w=$w$w; for i in 1 2 3 4 5 6 7 8; do printf '%s\0%s\0%s\0%s\0%s\0' "$w" "$w" "$w" "$w" "$w"; done 2>/dev/null | xargs -0 -s {BATCH} sh -c 'for a; do printf x; done' sh 2>&1)" = xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx ]; then {{ find {root}/ -type f -print0 2>&3; echo __f=$? >&3; }} | xargs -0 -s {BATCH} sh -c '[ $# = 0 ] || exec stat -c "%s %Y %n" "$@"' sh >&4 2>&3; echo __x=$? >&3; elif [ "$(find /system/bin/sh -print0 2>/dev/null | {{ IFS= read -r -d '' x && printf '%s' "$x"; }} 2>/dev/null)" = /system/bin/sh ] && [ "$(printf 'a\0b\0' 2>/dev/null | {{ IFS= read -r -d '' x && IFS= read -r -d '' y && printf '%s:%s' "$x" "$y"; }} 2>/dev/null)" = a:b ]; then {{ find {root}/ -type f -print0 2>&3; echo __f=$? >&3; }} | {{ set --; n=0; x=0; while IFS= read -r -d '' f; do if [ $# -gt 0 ] && [ $((n+${{#f}}+1)) -gt 16384 ]; then stat -c '%s %Y %n' "$@" >&4 2>&3 || x=2; set --; n=0; fi; set -- "$@" "$f"; n=$((n+${{#f}}+1)); done; [ $# = 0 ] || stat -c '%s %Y %n' "$@" >&4 2>&3 || x=2; echo __x=$x >&3; }}; else find {root}/ -type f -exec sh -c 'stat -c "%s %Y %n" "$1" || echo "stat: $1: could not be read" >&3' sh {{}} ';' >&4 2>&3; echo __f=$? >&3; echo __x=0 >&3; fi; }} 3>&1 ); }} 4>&1; printf '%s\n' "$s" | while IFS= read -r l; do case $l in __f=*|__x=*) ;; *) printf '%s\n' "$l" ;; esac; done; t=$nl$s; f=${{t##*"$nl"__f=}}; f=${{f%%[!0-9]*}}; e=${{t##*"$nl"__x=}}; e=${{e%%[!0-9]*}}; [ "$e" = 0 ] && e=$f; echo {END}$e; echo {NAMES}; if [ "$(find /system/bin/sh -path '/sys*sh' 2>/dev/null)" = /system/bin/sh ]; then find {root}/ -type f \( -path "*$nl*" -o -path "*$cr*" \) -print0 2>/dev/null; elif [ "$(printf 'a\0b\0' 2>/dev/null | {{ IFS= read -r -d '' x && IFS= read -r -d '' y && printf '%s:%s' "$x" "$y"; }} 2>/dev/null)" = a:b ]; then find {root}/ -type f -print0 2>/dev/null | while IFS= read -r -d '' f; do case "$f" in *"$nl"*|*"$cr"*) printf '%s\0' "$f" ;; esac; done; else find {root}/ -type f \( -path "*$nl*" -o -path "*$cr*" \) -print0 2>/dev/null; fi; echo {NAMES_END}"#
    )
}

/// The most bytes of file names one `stat` of the listing gets, given to `xargs -s` in the
/// listing and in its test of the phone's tools. Set by the listing rather than left to the
/// tools, since a newer toybox `find` that chose its own batch size made one too long. Every
/// phone's kernel takes far more (Linux takes a quarter of the stack limit, at least 128 KiB,
/// for the whole command and its environment): even with toybox 0.6's `xargs` (Android 6),
/// which counts each name and its NUL but not the 8-byte pointer to it, the names and pointers
/// of one command stay under 120 KiB.
const BATCH: u32 = 65536;

/// What `listing_command` printed, split into the listing, which ends with the line of the exit
/// code, and the names with a line break, each ending in NUL; None when it was cut short. The
/// names end the output. File names may hold the marker's text, in the listing and among the
/// names, so the marker taken is the first that starts a line right after the exit code's line,
/// is followed by nothing but whole names, and holds every name as a whole file line in the
/// listing before it. A false marker in the listing is followed by the rest of the listing,
/// which is no file's line there, so it is passed over; a false marker in a name in the names
/// section comes after the real marker, which is taken first.
fn split_at_names(out: &str) -> Option<(&str, &str)> {
    let body = out.trim_end_matches(['\r', '\n']).strip_suffix(NAMES_END)?;
    body.match_indices(NAMES).find_map(|(at, _)| {
        let listed = body.get(..at)?;
        let last = listed.strip_suffix('\n')?.trim_end_matches('\r');
        let last = last.rsplit_once('\n').map_or(last, |(_, l)| l);
        last.strip_prefix(END)?.trim().parse::<i32>().ok()?;
        let rest = body.get(at.saturating_add(NAMES.len())..)?;
        let names = rest
            .strip_prefix("\r\n")
            .or_else(|| rest.strip_prefix('\n'))?;
        let whole = names.is_empty()
            || (names.ends_with('\0') && !names.starts_with('\0') && !names.contains("\0\0"));
        if !whole {
            return None;
        }
        let parts: Vec<&str> = names.split('\0').filter(|n| !n.is_empty()).collect();
        without_named_lines(listed, &parts)?;
        Some((listed, names))
    })
}

/// The listing with each name's line (`<size> <time> <name>`, with the name's line breaks in
/// it) taken out; None when some name has no whole line. Copied only when a line is taken out:
/// most phones have no such name.
fn without_named_lines<'a>(listed: &'a str, names: &[&str]) -> Option<Cow<'a, str>> {
    let mut listed = Cow::Borrowed(listed);
    // Longest first: a name can begin another one ("a\nb" and "a\nb\nc"), and the shorter must
    // not be found inside the longer's line.
    let mut longest_first: Vec<&str> = names.to_vec();
    longest_first.sort_by_key(|n| std::cmp::Reverse(n.len()));
    for name in longest_first {
        let spaced = format!(" {name}");
        let mut from = 0;
        let mut found = false;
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
                found = true;
                break;
            }
            from = end;
        }
        if !found {
            return None;
        }
    }
    Some(listed)
}

/// What `listing_command` printed, split into the listing and the names with a line break, the
/// lines those names made taken out of the listing; None when it was cut short.
fn without_broken_names(out: &str) -> Option<(Cow<'_, str>, Vec<String>)> {
    let (listed, names) = split_at_names(out)?;
    let names: Vec<String> = names
        .split('\0')
        .filter(|n| !n.is_empty())
        .map(String::from)
        .collect();
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let listed = without_named_lines(listed, &refs)?;
    Some((listed, names))
}

/// Reads what `listing_command` printed; None when it was cut short. "Permission denied" is
/// how Android keeps apps' private folders shut and does not make a listing incomplete; any
/// other folder refused, any other line that is not a file, and any exit code but 0, or 1 with
/// only such folders refused, does: a file missing from it is then never taken as gone.
pub(super) fn parse_listing(out: &str) -> Option<Listing> {
    let (out, broken_names) = without_broken_names(out)?;
    let lines: Vec<&str> = out.lines().map(|l| l.trim_end_matches('\r')).collect();
    let (last, files) = lines.split_last()?;
    let code = last.strip_prefix(END)?.trim().parse::<i32>().ok()?;
    let (mut rows, mut denied, mut failed) = (Vec::new(), false, false);
    for line in files {
        if let Some((size, mtime, path)) = parse_stat(line) {
            if !is_junk(path) {
                rows.push((size, mtime, path.to_string()));
            }
        } else if app_folder_denied(line) {
            denied = true;
        } else if !line.is_empty() {
            failed = true;
        }
    }
    Some(Listing {
        rows,
        complete: !failed && (code == 0 || (code == 1 && denied)),
        broken_names: broken_names.into_iter().filter(|n| !is_junk(n)).collect(),
    })
}

/// The files under `remote_root`, or None when the phone did not finish the list.
pub(super) fn listing(
    phone: &dyn Device,
    remote_root: &str,
    on_lines: &dyn Fn(usize),
) -> Option<Listing> {
    parse_listing(
        &phone
            .shell_counted(&listing_command(remote_root), on_lines)
            .unwrap_or_default(),
    )
}

/// For the fuzz targets in fuzz/: reads any text as a phone's file listing, and checks the
/// answer: complete only when a line gave exit code 0, or 1 beside an app's folder refused, and
/// every file listed is in the text.
#[cfg(feature = "fuzzing")]
pub fn fuzz_listing(out: &str) {
    let Some(listing) = parse_listing(out) else {
        return;
    };
    let lines: Vec<&str> = out.lines().map(|l| l.trim_end_matches('\r')).collect();
    let ended = |code: i32| {
        lines.iter().any(|l| {
            l.strip_prefix(END)
                .and_then(|c| c.trim().parse::<i32>().ok())
                == Some(code)
        })
    };
    let denied = lines.iter().any(|l| app_folder_denied(l));
    assert!(
        !listing.complete || ended(0) || (ended(1) && denied),
        "complete without exit code 0, or 1 with an app's folder refused"
    );
    for (_, _, path) in &listing.rows {
        assert!(out.contains(path.as_str()), "{path:?}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backup::adb::not_backed_up;
    #[cfg(unix)]
    use std::fs;

    #[test]
    fn the_listing_command_fits_an_android_6_shell_line() {
        assert!(listing_command("/sdcard").len() < crate::phone::LINE);
    }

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
    /// `find` and `xargs` that pass it through lists in batches, ones that do not list file by
    /// file. Both must list the same.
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

    /// Runs the listing on this computer's shell for a folder and a file whose names have a line
    /// break, nested too: the files inside are named as not backed up, and no part of their name
    /// becomes a file.
    #[cfg(unix)]
    #[test]
    fn a_file_in_a_folder_with_a_line_break_is_named_as_not_backed_up() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("sdcard");
        fs::create_dir_all(root.join("odd\nfolder/sub")).unwrap();
        fs::write(root.join("odd\nfolder/sub/x.jpg"), "four").unwrap();
        fs::create_dir_all(root.join("sub")).unwrap();
        fs::write(root.join("sub/bad\nname.jpg"), "four").unwrap();
        fs::write(root.join("sub/ok.jpg"), "four").unwrap();
        fs::write(root.join("a.jpg"), "four").unwrap();
        let root = root.to_str().unwrap();
        for probe in [format!("{root}/a.jpg"), "/no/such/file".to_string()] {
            let out = std::process::Command::new("sh")
                .arg("-c")
                .arg(listing_command(root).replace("/system/bin/sh", &probe))
                .output()
                .unwrap();

            let list = parse_listing(&String::from_utf8_lossy(&out.stdout)).unwrap();

            let mut names = list.broken_names.clone();
            names.sort();
            let mut want_names = vec![
                format!("{root}/odd\nfolder/sub/x.jpg"),
                format!("{root}/sub/bad\nname.jpg"),
            ];
            want_names.sort();
            assert_eq!(names, want_names);
            let mut rows: Vec<String> = list.rows.into_iter().map(|r| r.2).collect();
            rows.sort();
            let mut want_rows = vec![format!("{root}/a.jpg"), format!("{root}/sub/ok.jpg")];
            want_rows.sort();
            assert_eq!(rows, want_rows);
            assert!(list.complete);
        }
    }

    /// Runs the listing on this computer's shell, its `stat` swapped for one that refuses more
    /// than `limit` bytes of arguments, as a phone's kernel refuses a command line over its
    /// limit, and exits with `exit` after a run it did not refuse. The phone's test file is
    /// `a.jpg` in `root`, so its tools are taken to run commands in batches; with `batched`
    /// false they fail the test and the listing takes its other way.
    #[cfg(unix)]
    fn listed_with_a_strict_stat(
        root: &std::path::Path,
        limit: usize,
        exit: i32,
        batched: bool,
    ) -> Listing {
        parse_listing(&printed_with_tools(root, limit, exit, "", batched, None)).unwrap()
    }

    /// What the listing printed with `listed_with_a_strict_stat`'s `stat`, which also writes
    /// `say` as an error when it is not empty, and complains when its errors would go into the
    /// stream of its lines, with the listing taking its batched way or its other way, and with
    /// `xargs` replaced by the script `xargs` when given.
    #[cfg(unix)]
    fn printed_with_tools(
        root: &std::path::Path,
        limit: usize,
        exit: i32,
        say: &str,
        batched: bool,
        xargs: Option<&str>,
    ) -> String {
        printed_with_shell(root, limit, exit, say, batched, xargs, "sh")
    }

    /// [`printed_with_tools`], run by the shell `shell` (`sh` or `bash`).
    #[cfg(unix)]
    fn printed_with_shell(
        root: &std::path::Path,
        limit: usize,
        exit: i32,
        say: &str,
        batched: bool,
        xargs: Option<&str>,
        shell: &str,
    ) -> String {
        use std::os::unix::fs::PermissionsExt;
        let bin = tempfile::tempdir().unwrap();
        let stat = bin.path().join("stat");
        fs::write(
            &stat,
            "#!/bin/sh\nn=0; for a; do n=$((n+${#a}+1)); done\n\
             [ \"$n\" -le \"$PB_LIMIT\" ] || { echo 'stat: Argument list too long' >&2; exit 1; }\n\
             if [ /dev/fd/1 -ef /dev/fd/2 ]; then echo 'stat: errors share the listing' >&2; fi\n\
             [ -z \"$PB_SAY\" ] || echo \"$PB_SAY\" >&2\n\
             PATH=$PB_REAL_PATH stat \"$@\" || exit\nexit \"$PB_EXIT\"\n",
        )
        .unwrap();
        fs::set_permissions(&stat, fs::Permissions::from_mode(0o755)).unwrap();
        if let Some(script) = xargs {
            let xargs = bin.path().join("xargs");
            fs::write(&xargs, script).unwrap();
            fs::set_permissions(&xargs, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let path = std::env::var("PATH").unwrap();
        let root = root.to_str().unwrap();
        let probe = match batched {
            true => format!("{root}/a.jpg"),
            false => "/no/such/file".to_string(),
        };
        let line = listing_command(root).replace("/system/bin/sh", &probe);
        let out = std::process::Command::new(shell)
            .arg("-c")
            .arg(line)
            .env("PATH", format!("{}:{path}", bin.path().display()))
            .env("PB_REAL_PATH", path)
            .env("PB_LIMIT", limit.to_string())
            .env("PB_EXIT", exit.to_string())
            .env("PB_SAY", say)
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    /// Toybox 0.6's `xargs -0 -s` (Android 6): passes a single-file probe but drops the entry
    /// that crosses each batch limit.
    #[cfg(unix)]
    const TOYBOX_XARGS: &str = r#"#!/bin/sh
[ "$1" = -0 ] && [ "$2" = -s ] || exit 1
limit=$3
shift 3
cmd=
for a in "$@"; do
  case $a in *\'*) exit 1;; esac
  cmd="$cmd '$a'"
done
tr '\0' '\n' | {
  n=0; batch=
  while IFS= read -r item; do
    case $item in *\'*) exit 1;; esac
    len=$(( ${#item} + 1 ))
    if [ "$n" -gt 0 ] && [ $((n + len)) -gt "$limit" ]; then
      eval "$cmd $batch"
      n=0; batch=
      continue
    fi
    batch="$batch '$item'"
    n=$((n + len))
  done
  if [ "$n" -gt 0 ]; then eval "$cmd $batch"; fi
}
"#;

    /// `find` and `stat` run at once, and `stat` prints in chunks that may end inside a line:
    /// their errors never go into the stream of its lines, where one could split a file's line.
    #[cfg(unix)]
    #[test]
    fn errors_of_the_listing_never_share_the_stream_of_stats_lines() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("sdcard");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("a.jpg"), "x").unwrap();

        for batched in [true, false] {
            let out = printed_with_tools(&root, 100_000, 0, "", batched, None);

            assert!(!out.contains("errors share the listing"), "{out}");
            assert!(parse_listing(&out).unwrap().complete, "{out}");
        }
    }

    /// Errors of `find` and of `stat` still reach the listing whole, each on its own line, and
    /// count as they did: an app's folder kept shut does not make it incomplete, other errors do.
    #[cfg(unix)]
    #[test]
    fn errors_of_find_and_stat_reach_the_listing_whole() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("sdcard");
        let app = root.join("Android/data/com.x");
        fs::create_dir_all(&app).unwrap();
        fs::write(root.join("a.jpg"), "x").unwrap();
        fs::set_permissions(&app, fs::Permissions::from_mode(0o000)).unwrap();
        // Run as root, every folder can be read: find has nothing to say.
        let readable = fs::read_dir(&app).is_ok();
        let said = "stat: '/sdcard/x': I/O error";

        for batched in [true, false] {
            let quiet = printed_with_tools(&root, 100_000, 0, "", batched, None);
            let failed = printed_with_tools(&root, 100_000, 0, said, batched, None);

            // GNU find may quote the path with curly quotes.
            let denied = |l: &str| {
                l.starts_with("find: ")
                    && (l.ends_with("Android/data/com.x': Permission denied")
                        || l.ends_with("Android/data/com.x\u{2019}: Permission denied"))
            };
            assert!(failed.lines().any(|l| l == said), "{failed}");
            assert!(!parse_listing(&failed).unwrap().complete, "{failed}");
            if !readable {
                for out in [&quiet, &failed] {
                    assert!(out.lines().any(denied), "{out}");
                }
                let list = parse_listing(&quiet).unwrap();
                assert_eq!(list.rows.len(), 1);
                assert!(list.complete, "{quiet}");
            }
        }
        fs::set_permissions(&app, fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// A phone's `find -exec stat {} +` once made a batch longer than its kernel allows, and
    /// gave up on the rest of the storage. Every command the listing runs stays far below any
    /// phone's limit, so a big folder is listed whole.
    #[cfg(unix)]
    #[test]
    fn a_folder_of_thousands_of_files_is_listed_whole() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("sdcard");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("a.jpg"), "x").unwrap();
        for i in 0..3000 {
            fs::write(
                root.join(format!("IMG_20261219_{i:06}_long_enough_name.jpg")),
                "x",
            )
            .unwrap();
        }

        let batched =
            parse_listing(&printed_with_tools(&root, 100_000, 0, "", true, None)).unwrap();
        let queued = parse_listing(&printed_with_shell(
            &root,
            100_000,
            0,
            "",
            true,
            Some(TOYBOX_XARGS),
            "bash",
        ))
        .unwrap();
        for list in [batched, queued] {
            assert_eq!(list.rows.len(), 3001);
            assert!(list.complete);
        }
    }

    /// Toybox 0.6's `xargs -0 -s` (Android 6) drops the entry that crosses each batch limit.
    /// The listing notices that and lists every file without it by reading NUL-delimited names
    /// with `read -r -d ''`, including folders and files whose names hold a line break.
    #[cfg(unix)]
    #[test]
    fn a_listing_on_a_phone_whose_xargs_drops_a_batch_boundary_entry_lists_every_file() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("sdcard");
        fs::create_dir_all(root.join("odd\nfolder/sub")).unwrap();
        fs::write(root.join("odd\nfolder/sub/x.jpg"), "four").unwrap();
        fs::create_dir_all(root.join("sub")).unwrap();
        fs::write(root.join("sub/bad\nname.jpg"), "four").unwrap();
        fs::write(root.join("a.jpg"), "x").unwrap();
        for i in 0..3000 {
            fs::write(
                root.join(format!("IMG_20261219_{i:06}_long_enough_name.jpg")),
                "x",
            )
            .unwrap();
        }
        let locked = root.join("Private");
        fs::create_dir_all(&locked).unwrap();
        fs::write(locked.join("hidden.jpg"), "x").unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        // Run as root, every folder can be read: then the locked folder is listed too.
        let readable = fs::read_dir(&locked).is_ok();

        let out = printed_with_shell(&root, 100_000, 0, "", true, Some(TOYBOX_XARGS), "bash");
        let list = parse_listing(&out).unwrap();
        let mut names = list.broken_names.clone();
        names.sort();
        let mut want_names = vec![
            format!("{}/odd\nfolder/sub/x.jpg", root.to_str().unwrap()),
            format!("{}/sub/bad\nname.jpg", root.to_str().unwrap()),
        ];
        want_names.sort();
        assert_eq!(names, want_names);
        assert_eq!(list.rows.len(), if readable { 3002 } else { 3001 });
        assert_eq!(list.complete, readable);
        assert!(
            list.rows
                .iter()
                .all(|r| !r.2.contains('\n') && !r.2.contains('\r'))
        );
        let _ = fs::set_permissions(&locked, fs::Permissions::from_mode(0o755));

        // A stat that failed without a word still makes the listing incomplete.
        let out = printed_with_shell(&root, 100_000, 1, "", true, Some(TOYBOX_XARGS), "bash");
        let list = parse_listing(&out).unwrap();
        assert_eq!(list.rows.len(), 3002);
        assert!(!list.complete);
    }

    /// A shell without `read -r -d ''` (such as Linux's `dash`) still lists every file and names
    /// the ones with a line break, through the `find -exec` fallback.
    #[cfg(unix)]
    #[test]
    fn a_shell_without_nul_read_lists_through_the_find_exec_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("sdcard");
        fs::create_dir_all(root.join("odd\nfolder/sub")).unwrap();
        fs::write(root.join("odd\nfolder/sub/x.jpg"), "four").unwrap();
        fs::create_dir_all(root.join("sub")).unwrap();
        fs::write(root.join("sub/bad\nname.jpg"), "four").unwrap();
        fs::write(root.join("sub/ok.jpg"), "four").unwrap();
        fs::write(root.join("a.jpg"), "four").unwrap();

        let out = printed_with_shell(&root, 100_000, 0, "", true, Some(TOYBOX_XARGS), "sh");
        let list = parse_listing(&out).unwrap();
        let root_s = root.to_str().unwrap();
        let mut rows: Vec<String> = list.rows.into_iter().map(|r| r.2).collect();
        rows.sort();
        let mut want_rows = vec![format!("{root_s}/a.jpg"), format!("{root_s}/sub/ok.jpg")];
        want_rows.sort();
        assert_eq!(rows, want_rows);
        let mut names = list.broken_names;
        names.sort();
        let mut want_names = vec![
            format!("{root_s}/odd\nfolder/sub/x.jpg"),
            format!("{root_s}/sub/bad\nname.jpg"),
        ];
        want_names.sort();
        assert_eq!(names, want_names);
        assert!(list.complete);
    }

    /// A `stat` that failed without a word still makes the listing incomplete.
    #[cfg(unix)]
    #[test]
    fn a_stat_that_failed_silently_makes_the_listing_incomplete() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("sdcard");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("a.jpg"), "x").unwrap();

        for batched in [true, false] {
            let list = listed_with_a_strict_stat(&root, 100_000, 1, batched);

            assert_eq!(list.rows.len(), 1);
            assert!(!list.complete);
        }
    }

    /// `find` that could not read a folder makes the listing incomplete, though its files go
    /// on to `stat` through a pipe, which hides how `find` ended.
    #[cfg(unix)]
    #[test]
    fn a_folder_find_could_not_read_makes_the_listing_incomplete() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("sdcard");
        fs::create_dir_all(root.join("Private")).unwrap();
        fs::write(root.join("a.jpg"), "x").unwrap();
        fs::write(root.join("Private/b.jpg"), "x").unwrap();
        let locked = root.join("Private");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        // Run as root, every folder can be read: nothing to show.
        let readable = fs::read_dir(&locked).is_ok();

        let lists =
            [true, false].map(|batched| listed_with_a_strict_stat(&root, 100_000, 0, batched));

        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        if !readable {
            for list in lists {
                assert_eq!(list.rows.len(), 1);
                assert!(!list.complete);
            }
        }
    }

    /// `find` ends with 1 when an app's folder is kept shut, which alone leaves the listing
    /// complete; a `stat` that then failed without a word still makes it incomplete.
    #[cfg(unix)]
    #[test]
    fn a_stat_that_failed_silently_beside_a_shut_app_folder_makes_the_listing_incomplete() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("sdcard");
        let app = root.join("Android/data/com.x");
        fs::create_dir_all(&app).unwrap();
        fs::write(root.join("a.jpg"), "x").unwrap();
        fs::write(app.join("b.jpg"), "x").unwrap();
        fs::set_permissions(&app, fs::Permissions::from_mode(0o000)).unwrap();
        // Run as root, every folder can be read: nothing to show.
        let readable = fs::read_dir(&app).is_ok();

        let ways = [true, false].map(|batched| {
            (
                listed_with_a_strict_stat(&root, 100_000, 0, batched),
                listed_with_a_strict_stat(&root, 100_000, 1, batched),
            )
        });

        fs::set_permissions(&app, fs::Permissions::from_mode(0o755)).unwrap();
        if !readable {
            for (stat_ok, stat_failed) in ways {
                assert!(stat_ok.complete);
                assert_eq!(stat_failed.rows.len(), 1);
                assert!(!stat_failed.complete);
            }
        }
    }

    /// What a phone with toybox 0.8.13 printed when its `find -exec stat {} +` made a batch
    /// longer than its kernel allows: the files before it, then `find` gave up on the rest.
    #[test]
    fn a_find_that_gave_up_on_a_batch_too_long_is_not_complete() {
        let out = "5 1700000000 /sdcard/Big/1.jpg\n6 1700000000 /sdcard/Big/2.jpg\nfind: exec stat: Argument list too long\n__pb_end=127\n";

        let list = parse_listing(&printed(out, "")).unwrap();

        assert_eq!(list.rows.len(), 2);
        assert!(!list.complete);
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
    fn a_listing_that_failed_is_not_complete_even_with_an_app_folder_denied() {
        let denied = "find: '/sdcard/Android/data/com.x': Permission denied\n";
        let cases = [
            // `find` killed, or not found, after an app folder was refused.
            format!("5 1700000000 /sdcard/a.jpg\n{denied}__pb_end=137\n"),
            format!("5 1700000000 /sdcard/a.jpg\n{denied}__pb_end=127\n"),
            format!("5 1700000000 /sdcard/a.jpg\n{denied}__pb_end=2\n"),
            // An error line from another tool than find or stat.
            format!("5 1700000000 /sdcard/a.jpg\n{denied}toybox: out of memory\n__pb_end=1\n"),
            "5 1700000000 /sdcard/a.jpg\nsh: find: inaccessible or not found\n__pb_end=0\n"
                .to_string(),
        ];
        for out in cases {
            assert_eq!(
                parse_listing(&printed(&out, "")).map(|l| l.complete),
                Some(false),
                "{out}"
            );
        }
    }

    #[test]
    fn a_name_with_a_line_break_holding_the_names_marker_is_still_named() {
        let name = "/sdcard/a\n__pb_names_start";
        let out = printed(
            &format!("5 1700000000 /sdcard/z.jpg\n7 1700000000 {name}\n__pb_end=0\n"),
            &format!("{name}\0"),
        );

        let list = parse_listing(&out).unwrap();

        assert_eq!(list.rows, [(5, 1_700_000_000, "/sdcard/z.jpg".to_string())]);
        assert_eq!(list.broken_names, [name]);
        assert!(list.complete);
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

    /// A listing with `craft` as a name between the two ordinary files and again in the names
    /// section: both ordinary files stay and the crafted name is still broken.
    fn crafted_name_keeps_neighbors(craft: &str, neighbors: [&str; 2]) {
        let [before, after] = neighbors;
        let out = printed(
            &format!(
                "5 1700000000 {before}\n6 1700000000 {craft}\n7 1700000000 {after}\n__pb_end=0\n"
            ),
            &format!("{craft}\0"),
        );

        let list = parse_listing(&out).unwrap();

        assert_eq!(
            list.rows,
            [
                (5, 1_700_000_000, before.to_string()),
                (7, 1_700_000_000, after.to_string())
            ]
        );
        assert_eq!(list.broken_names, [craft]);
        assert!(list.complete);
    }

    #[test]
    fn a_name_like_the_end_and_marker_does_not_hide_the_files_after_it() {
        let craft = "/sdcard/x\n__pb_end=0\n__pb_names_start";

        crafted_name_keeps_neighbors(craft, ["/sdcard/a.jpg", "/sdcard/later.jpg"]);
    }

    #[test]
    fn a_marker_and_a_path_in_a_name_do_not_move_the_names_section() {
        let craft = "/sdcard/x\n__pb_end=0\n__pb_names_start\n/sdcard/y";

        crafted_name_keeps_neighbors(craft, ["/sdcard/y", "/sdcard/z.jpg"]);
    }

    #[test]
    fn a_cut_short_listing_with_a_crafted_name_still_returns_none() {
        let craft = "/sdcard/x\n__pb_end=0\n__pb_names_start";
        let out = printed(
            &format!(
                "5 1700000000 /sdcard/a.jpg\n6 1700000000 {craft}\n7 1700000000 /sdcard/later.jpg\n"
            ),
            &format!("{craft}\0"),
        );

        assert_eq!(parse_listing(&out), None);
    }
}
