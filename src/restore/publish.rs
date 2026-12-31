//! Putting restored files in their place on the phone without ever replacing one. Each file of a
//! batch is pushed into a folder of the restore's own beside its place and checked there; then it
//! is moved to its place only if no file has its name by then, so a file another app saved there
//! during the restore is never replaced. Clean-up removes only those folders, never a file at
//! its real name: a copy that broke off never reaches its place.
//!
//! Android's shell has no move that refuses to replace (toybox `mv -n` also checks first), so a
//! file saved in the same microsecond as the move can still be replaced; nothing closer is
//! possible without root.

use crate::disk::{self, write_whole};
use crate::phone::{Device, Each, LINE, answered, sh_quote};
use std::collections::HashSet;
use std::fs;
use std::ops::Range;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

/// Start of the name of each folder a restore pushes into on the phone; it ends in `.part`.
const TEMP: &str = ".phone-backup-restore-";

/// The phone folders a restore made and may not have removed, as `<phone id>\t<phone path>`
/// lines, in the backup folder: the next restore to that phone removes them, and nothing else.
/// Named as a staging file, so nothing that lists the backup takes it for a file of it.
fn pending_list(root: &Path) -> std::path::PathBuf {
    disk::staging_path(root, "restoring")
}

/// The list's name, as every version so far has written it.
#[cfg(test)]
const PENDING: &str = ".phone-backup-restoring.part";

/// The last line of every publish or clean-up line: without it the answer was cut short.
const DONE: &str = "phone-backup-done";

/// A folder of this restore's own in each of `dirs`, the folders of its batches in order: one
/// that is in two batches gets two.
pub(super) fn temp_folders(dirs: &[&str]) -> Vec<String> {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let run = format!("{}-{stamp}", std::process::id());
    dirs.iter()
        .enumerate()
        .map(|(n, dir)| format!("{dir}/{TEMP}{run}-{n}.part"))
        .collect()
}

/// A copy pushed to the phone, on its way to its place there.
pub(super) struct Copy {
    /// Where it was pushed: in a folder of the restore's own beside its place, under the name
    /// it keeps. So its place is this path without that folder, and a move never leaves a
    /// folder's own part of the storage, where Android would copy the file instead.
    pub(super) at: String,
    /// The size it must have there.
    pub(super) size: u64,
}

/// The parts of a copy's path: the folder of its place, the restore's own folder there, and the
/// file's name.
fn parts(at: &str) -> (&str, &str, &str) {
    let (folder, name) = at.rsplit_once('/').unwrap_or(("", at));
    let (place, own) = folder.rsplit_once('/').unwrap_or(("", folder));
    (place, own, name)
}

/// What all of `names` start with.
fn shared_start<'a>(names: impl Iterator<Item = &'a str>) -> &'a str {
    names
        .reduce(|a, b| {
            let same = a.chars().zip(b.chars()).take_while(|(a, b)| a == b);
            &a[..same.map(|(c, _)| c.len_utf8()).sum()]
        })
        .unwrap_or_default()
}

/// The start of a shell line that puts the paths of the restore's own folders `folders`, in
/// order, in the shell's own list (`$@`). Their names, long and alike, would fill most of the
/// line: `$p` holds what they all start with, and each word is `<place>/<rest of the name>`.
fn folders_head(folders: &[String]) -> String {
    let split = |f| str::rsplit_once(f, '/').unwrap_or(("", f));
    let start = shared_start(folders.iter().map(|f| split(f).1));
    let words: Vec<String> = folders
        .iter()
        .map(|f| {
            let (place, own) = split(f);
            sh_quote(&format!("{place}/{}", &own[start.len()..]))
        })
        .collect();
    format!(
        r#"p={}; set --; for z in {}; do set -- "$@" "${{z%/*}}/$p${{z##*/}}"; done; "#,
        sh_quote(start),
        words.join(" ")
    )
}

/// The start of a shell line that puts the paths of the copies at `at` in `$@`, as
/// [`folders_head`] does for folders, spelling each folder and each file name once: a restore of
/// many small files would else need many times the lines. A word with a `/` is a folder, and one
/// without is a file in it, as no name holds a `/`.
fn copies_head(at: &[&str]) -> String {
    let start = shared_start(at.iter().map(|a| parts(a).1));
    let mut words = String::new();
    let mut last = None;
    for copy in at {
        let (place, own, name) = parts(copy);
        if last != Some((place, own)) {
            words += &sh_quote(&format!("{place}/{}", &own[start.len()..]));
            words.push(' ');
            last = Some((place, own));
        }
        words += &sh_quote(name);
        words.push(' ');
    }
    format!(
        r#"p={}; set --; for z in {}; do case "$z" in */*) d="${{z%/*}}/$p${{z##*/}}" ;; *) set -- "$@" "$d/$z" ;; esac; done; "#,
        sh_quote(start),
        words.trim_end()
    )
}

/// `count` items in as few shell lines of at most [`LINE`] bytes as `line`, which makes the one
/// for a range of them, needs. An item too long for any line goes alone.
fn fitting(count: usize, line: impl Fn(Range<usize>) -> String) -> Vec<(Range<usize>, String)> {
    let mut lines = Vec::new();
    let mut first = 0;
    while first < count {
        let mut fits = (first..first + 1, line(first..first + 1));
        for end in first + 2..=count {
            let more = line(first..end);
            if more.len() > LINE {
                break;
            }
            fits = (first..end, more);
        }
        first = fits.0.end;
        lines.push(fits);
    }
    lines
}

/// `sha256sum` of the copies at `at`, as [`Device::hash_each`] gives it, in fewer lines. Stop
/// ends it; the copies of a line cut short are unanswered.
pub(super) fn hash_copies(device: &dyn Device, at: &[&str]) -> Each {
    let mut each = Each::default();
    for (range, line) in fitting(at.len(), |range| {
        format!("{}sha256sum \"$@\"; echo {DONE}", copies_head(&at[range]))
    }) {
        match device.shell(&line).ok().as_deref().and_then(answered) {
            Some(out) => each.out += out,
            None => each
                .unanswered
                .extend(at[range].iter().map(|a| a.to_string())),
        }
    }
    each
}

/// The shell line that moves the copies `copies`, the first one numbered `first`, to their
/// places, one after the other. One `stat` says which copies are there and how big (`$s`, a
/// `<path>|<size>` line each); then for each copy (`$1`, with its size `$z`), only when that
/// `stat` found it with its size: `HAD:<i>` when a file is at its place `$f` by then, which is
/// left as it is (a link there counts, even one that leads nowhere), else the move, and `OK:<i>`
/// when it worked. In the `case` pattern the copy's path stands in quotes, so a name holding
/// spaces or glob characters matches itself and nothing else. A copy of the wrong size, or one
/// the `stat` did not list, prints nothing and stays where it is. The match is exact only
/// because no copy's name holds a line break: the name is the destination's last part, and
/// `PhonePath::new` in src/disk/path.rs refuses control characters, so that check must stay.
fn publish_line(copies: &[Copy], first: usize) -> String {
    let at: Vec<&str> = copies.iter().map(|c| c.at.as_str()).collect();
    let sizes: Vec<String> = copies.iter().map(|c| c.size.to_string()).collect();
    format!(
        r#"{}nl=$(printf '\nx'); nl=${{nl%x}}; s=$nl$(stat -c '%n|%s' "$@" 2>/dev/null)$nl; i={first}; for z in {}; do f="${{1%/*/*}}/${{1##*/}}"; case "$s" in *"$nl$1|$z$nl"*) if [ -e "$f" ] || [ -L "$f" ]; then echo "HAD:$i"; else mv "$1" "$f" && echo "OK:$i"; fi ;; esac; shift; i=$((i+1)); done; echo {DONE}"#,
        copies_head(&at),
        sizes.join(" ")
    )
}

/// What the phone said about the copies it was to move.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Published {
    /// Copies that are now in their place.
    pub(super) moved: HashSet<usize>,
    /// Copies whose place already held a file: nothing was moved.
    pub(super) had: HashSet<usize>,
    /// Copies of lines whose answer was cut short: the file may or may not be in its place.
    pub(super) unanswered: HashSet<usize>,
}

/// Reads the answer `out` to the publish line of the copies numbered `steps`.
pub(super) fn published(out: &str, steps: Range<usize>, into: &mut Published) {
    let mut lines = out.lines().map(|l| l.trim_end_matches('\r'));
    if lines.next_back() != Some(DONE) {
        into.unanswered.extend(steps);
        return;
    }
    for line in lines {
        let number = |tag: &str| line.strip_prefix(tag)?.parse::<usize>().ok();
        if let Some(i) = number("OK:").filter(|i| steps.contains(i)) {
            into.moved.insert(i);
        } else if let Some(i) = number("HAD:").filter(|i| steps.contains(i)) {
            into.had.insert(i);
        }
    }
}

/// Moves the copies `copies` to their places on the phone, to the end even after Stop, and reads
/// what became of each, by its number in `copies`.
pub(super) fn publish(device: &dyn Device, copies: &[Copy]) -> Published {
    let mut out = Published::default();
    for (range, line) in fitting(copies.len(), |r| publish_line(&copies[r.clone()], r.start)) {
        let said = device.shell_to_end(&line).unwrap_or_default();
        published(&said, range, &mut out);
    }
    out
}

/// Does `what` on the phone to the folders of the restore's own `folders` (`$@` in the shell),
/// each line sent with `run`. Returns those it printed, and those of lines whose answer was cut
/// short.
fn on_folders(
    folders: &[String],
    what: &str,
    run: impl Fn(&str) -> String,
) -> (Vec<String>, Vec<String>) {
    let (mut named, mut unanswered) = (Vec::new(), Vec::new());
    let line = |range| format!("{}{what}; echo {DONE}", folders_head(&folders[range]));
    for (range, line) in fitting(folders.len(), line) {
        let said = run(&line);
        let lines: Vec<&str> = said.lines().map(|l| l.trim_end_matches('\r')).collect();
        let answered = lines.last() == Some(&DONE);
        for folder in &folders[range] {
            if !answered {
                unanswered.push(folder.clone());
            } else if lines.contains(&folder.as_str()) {
                named.push(folder.clone());
            }
        }
    }
    (named, unanswered)
}

/// Makes each folder of `$@`, with the folders it is in, and prints each one not there then.
const MAKE: &str = r#"mkdir -p "$@"; for d; do [ -d "$d" ] || echo "$d"; done"#;

/// Removes each folder of `$@` and prints each one still there.
const REMOVE: &str = r#"rm -rf "$@"; for d; do [ -e "$d" ] && echo "$d"; done"#;

/// Makes the phone folders `folders`, each in the folder its files go back to, which is made
/// too. Returns those the phone would not make; one it did not say about is not among them.
pub(super) fn make_folders(device: &dyn Device, folders: &[String]) -> HashSet<String> {
    let run = |line: &str| device.shell_to_end(line).unwrap_or_default();
    on_folders(folders, MAKE, run).0.into_iter().collect()
}

/// Removes the phone folders `folders`. Returns those still there, counting every folder of a
/// line whose answer was cut short.
pub(super) fn remove_folders(device: &dyn Device, folders: &[String]) -> Vec<String> {
    let run = |line: &str| device.shell_to_end(line).unwrap_or_default();
    let (mut left, unanswered) = on_folders(folders, REMOVE, run);
    left.extend(unanswered);
    left
}

/// The lines of the pending list in `root`, as (phone id, phone folder); none when there is no
/// list. Err when the list is there but cannot be read.
fn pending_lines(root: &Path) -> std::io::Result<Vec<(String, String)>> {
    let text = match fs::read_to_string(pending_list(root)) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        read => read?,
    };
    Ok(pending_in(&text))
}

/// Reads the text of a pending list, as [`pending_lines`] gives it.
fn pending_in(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|l| {
            let (id, dir) = l.split_once('\t')?;
            // Only folders a restore names so, on the storage a restore writes to, in case the
            // list was edited.
            let name = dir.rsplit('/').next()?;
            let on_storage = dir.starts_with("/sdcard/") || dir.starts_with("/storage/");
            (on_storage
                && name.starts_with(TEMP)
                && name.ends_with(".part")
                && dir.split('/').all(|part| part != "..")
                && !dir.chars().any(char::is_control))
            .then(|| (id.to_string(), dir.to_string()))
        })
        .collect()
}

/// The pending list as it is saved: the lines `had`, with `folders` in place of those of phone
/// `id`.
fn pending_text(had: Vec<(String, String)>, id: &str, folders: &[String]) -> String {
    let mut text: String = had
        .into_iter()
        .filter(|(other, _)| other != id)
        .map(|(other, dir)| format!("{other}\t{dir}\n"))
        .collect();
    for dir in folders {
        text += &format!("{id}\t{dir}\n");
    }
    text
}

/// Saves the pending list in `root` with `folders` for phone `id`, keeping other phones' lines.
/// A list that cannot be read is left as it is, so no other phone's line is lost.
fn save_pending(root: &Path, id: &str, folders: &[String]) -> std::io::Result<()> {
    let text = pending_text(pending_lines(root)?, id, folders);
    if text.is_empty() {
        return match disk::delete(&pending_list(root)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    }
    write_whole(&pending_list(root), text.as_bytes())
}

/// This restore's folders on one phone, listed in the backup folder before anything is pushed
/// into them, so a restore cut short by an unplug or a crash leaves nothing the next one does
/// not remove.
pub(super) struct Temps {
    root: std::path::PathBuf,
    id: String,
    folders: Vec<String>,
    /// Whether the saved list holds these folders.
    saved: bool,
}

impl Temps {
    /// Removes the folders earlier restores left on this phone, then lists `folders` (this
    /// restore's) with any that could not be removed.
    pub(super) fn start(device: &dyn Device, root: &Path, folders: Vec<String>) -> Temps {
        let id = device.id();
        let earlier: Vec<String> = pending_lines(root)
            .unwrap_or_default()
            .into_iter()
            .filter(|(other, _)| *other == id)
            .map(|(_, dir)| dir)
            .collect();
        // Another phone, or one whose identity could not be confirmed, is left alone and the
        // saved list stays as it was.
        if !crate::job::same_phone_now(device) {
            let saved = folders.is_empty();
            let mut all = earlier;
            all.extend(folders);
            return Temps {
                root: root.to_path_buf(),
                id,
                folders: all,
                saved,
            };
        }
        let mut all = remove_folders(device, &earlier);
        all.extend(folders);
        // Without the list the folders are still removed at the end; only a restore cut short
        // would then leave them.
        let saved = save_pending(root, &id, &all).is_ok();
        Temps {
            root: root.to_path_buf(),
            id,
            folders: all,
            saved,
        }
    }

    /// Removes the folders. Returns those still on the phone, which stay listed for the next
    /// restore, and whether that list was saved. Another phone, or one whose identity could
    /// not be confirmed, is left alone and the saved list stays as it was.
    pub(super) fn finish(self, device: &dyn Device) -> (Vec<String>, bool) {
        if crate::job::same_phone_now(device) {
            let left = remove_folders(device, &self.folders);
            let listed = save_pending(&self.root, &self.id, &left).is_ok();
            (left, listed)
        } else {
            (self.folders, self.saved)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::SwapIdentity;
    use super::*;
    use crate::disk::{Killable, PhonePath, cut_here, odd, walk};
    use crate::phone::STORAGES;
    use crate::restore::restore_files;
    use proptest::prelude::*;
    use std::path::PathBuf;

    /// A phone whose identity a test can swap, and which records folder removals.
    struct CleanPhone {
        identity: SwapIdentity,
        removed: std::sync::Mutex<Vec<String>>,
    }

    impl CleanPhone {
        fn new() -> Self {
            Self {
                identity: SwapIdentity::new(),
                removed: std::sync::Mutex::new(Vec::new()),
            }
        }
    }

    impl Device for CleanPhone {
        fn serial(&self) -> &str {
            &self.identity.serial
        }
        fn id(&self) -> String {
            self.identity.id.lock().unwrap().clone()
        }
        fn android_id(&self) -> Option<String> {
            self.identity.android_id.lock().unwrap().clone()
        }
        fn tag(&self) -> Result<Option<String>, String> {
            Ok(self.identity.tag.lock().unwrap().clone())
        }
        fn shell(&self, _: &str) -> Result<String, String> {
            Ok(String::new())
        }
        fn shell_to_end(&self, line: &str) -> Result<String, String> {
            if line.contains("rm -rf") {
                self.removed.lock().unwrap().push(line.to_string());
            }
            Ok(format!("{LINE}\n"))
        }
        fn pull(&self, _: &[&str], _: &Path) {}
        fn push(&self, _: &[PathBuf], _: &str) -> Result<(), String> {
            Ok(())
        }
        fn install(&self, _: &[PathBuf]) -> Result<(), String> {
            Ok(())
        }
        fn connected(&self) -> bool {
            true
        }
    }

    #[test]
    fn finish_after_a_swap_removes_nothing_and_keeps_the_pending_list() {
        let dir = tempfile::tempdir().unwrap();
        let phone = CleanPhone::new();
        let cancel = crate::job::Cancel::new();
        let _job = cancel.enter();
        crate::job::watch_phone(&phone);
        let folder = "/sdcard/.phone-backup-restore-test.part".to_string();
        let pending = Temps::start(&phone, dir.path(), vec![folder.clone()]);
        let listed = pending_lines(dir.path()).unwrap();
        cancel.pause(true);
        phone.identity.swap();
        cancel.stop();
        let (left, saved) = pending.finish(&phone);
        assert!(phone.removed.lock().unwrap().is_empty());
        assert_eq!(pending_lines(dir.path()).unwrap(), listed);
        assert_eq!(left, vec![folder]);
        assert!(saved);
    }

    #[test]
    fn finish_after_a_failed_list_save_and_a_swap_says_the_list_was_not_saved() {
        let dir = tempfile::tempdir().unwrap();
        let phone = CleanPhone::new();
        let cancel = crate::job::Cancel::new();
        let _job = cancel.enter();
        crate::job::watch_phone(&phone);
        fs::write(dir.path().join(PENDING), b"\xff").unwrap();
        let folder = "/sdcard/.phone-backup-restore-test.part".to_string();
        let pending = Temps::start(&phone, dir.path(), vec![folder.clone()]);
        cancel.pause(true);
        phone.identity.swap();
        cancel.stop();
        let (left, saved) = pending.finish(&phone);
        assert_eq!(left, vec![folder]);
        assert!(!saved);
    }

    #[test]
    fn start_after_a_swap_removes_nothing_and_keeps_the_pending_list() {
        let dir = tempfile::tempdir().unwrap();
        let phone = CleanPhone::new();
        let cancel = crate::job::Cancel::new();
        let _job = cancel.enter();
        crate::job::watch_phone(&phone);
        let earlier = "/sdcard/.phone-backup-restore-old.part".to_string();
        save_pending(dir.path(), "PHONEA", std::slice::from_ref(&earlier)).unwrap();
        let listed = pending_lines(dir.path()).unwrap();
        cancel.pause(true);
        // Same serial and id, as two phones that share a serial: start still finds the list.
        *phone.identity.android_id.lock().unwrap() = Some("bbb222".into());
        *phone.identity.tag.lock().unwrap() = Some("tag-b".into());
        cancel.stop();
        let folder = "/sdcard/.phone-backup-restore-test.part".to_string();
        let _pending = Temps::start(&phone, dir.path(), vec![folder]);
        assert!(phone.removed.lock().unwrap().is_empty());
        assert_eq!(pending_lines(dir.path()).unwrap(), listed);
    }

    #[test]
    fn finish_while_paused_does_not_wait() {
        let dir = tempfile::tempdir().unwrap();
        let phone = std::sync::Arc::new(CleanPhone::new());
        let cancel = crate::job::Cancel::new();
        let _job = cancel.enter();
        crate::job::watch_phone(phone.as_ref());
        let folder = "/sdcard/.phone-backup-restore-test.part".to_string();
        let pending = Temps::start(phone.as_ref(), dir.path(), vec![folder.clone()]);
        cancel.pause(true);
        let worker_cancel = cancel.clone();
        let worker_phone = std::sync::Arc::clone(&phone);
        let worker = std::thread::spawn(move || {
            let _job = worker_cancel.enter();
            pending.finish(worker_phone.as_ref())
        });
        while !worker.is_finished() && cancel.waiting() == 0 {
            std::thread::yield_now();
        }
        let waited = cancel.waiting() > 0;
        cancel.pause(false);
        let (left, saved) = worker.join().unwrap();
        assert_eq!(left, vec![folder]);
        assert!(saved);
        assert!(!waited, "folder cleanup must not wait for Resume");
        assert!(
            phone
                .removed
                .lock()
                .unwrap()
                .iter()
                .any(|line| line.contains(".phone-backup-restore-test.part"))
        );
    }

    #[test]
    fn start_on_the_same_phone_still_removes_earlier_folders() {
        let dir = tempfile::tempdir().unwrap();
        let phone = CleanPhone::new();
        let cancel = crate::job::Cancel::new();
        let _job = cancel.enter();
        crate::job::watch_phone(&phone);
        let earlier = "/sdcard/.phone-backup-restore-old.part".to_string();
        save_pending(dir.path(), "PHONEA", std::slice::from_ref(&earlier)).unwrap();
        cancel.pause(true);
        cancel.stop();
        let folder = "/sdcard/.phone-backup-restore-test.part".to_string();
        let _pending = Temps::start(&phone, dir.path(), vec![folder]);
        let line = format!("{}{REMOVE}; echo {DONE}", folders_head(&[earlier]));
        assert_eq!(*phone.removed.lock().unwrap(), [line]);
    }

    /// The folders of one restore, each beside a file it may write: on the phone or its SD card.
    fn restore_folders() -> impl Strategy<Value = Vec<String>> {
        let place = (any::<bool>(), odd::path()).prop_map(|(card, rel)| {
            let root = if card {
                "/storage/1A2B-3C4D"
            } else {
                "/sdcard"
            };
            // A restore never writes to a name with one of these.
            let rel = rel.replace(|c: char| c == '\\' || c.is_control(), "_");
            let file = PhonePath::new(root, &format!("{root}/{rel}/a.jpg")).unwrap();
            file.rsplit_once('/').unwrap().0.to_string()
        });
        proptest::collection::vec(place, 0..4)
            .prop_map(|dirs| temp_folders(&dirs.iter().map(String::as_str).collect::<Vec<_>>()))
    }

    /// Whatever the list held, the folders saved for one phone are all read back, every other
    /// phone's line stays, and nothing but a restore's own folder is ever named.
    fn the_list_holds(old: &str, mine: &[String], theirs: &[String]) -> Result<(), TestCaseError> {
        let before = pending_in(&pending_text(pending_in(old), "THEIRS", theirs));
        let after = pending_in(&pending_text(before.clone(), "MINE", mine));

        for (_, dir) in &after {
            let (place, name) = dir.rsplit_once('/').unwrap();
            prop_assert!(name.starts_with(TEMP) && name.ends_with(".part"));
            prop_assert!(place.starts_with("/sdcard") || place.starts_with("/storage/"));
            prop_assert!(place.split('/').all(|part| part != ".."));
        }
        let of = |list: &[(String, String)], id: &str| -> Vec<String> {
            list.iter()
                .filter(|(i, _)| i == id)
                .map(|(_, dir)| dir.clone())
                .collect()
        };
        prop_assert_eq!(of(&after, "MINE"), mine);
        prop_assert_eq!(of(&after, "THEIRS"), theirs);
        let others = |list: Vec<(String, String)>| -> Vec<(String, String)> {
            list.into_iter().filter(|(id, _)| id != "MINE").collect()
        };
        prop_assert_eq!(others(after), others(before));
        Ok(())
    }

    /// What the phone answers to steps that moved (Some(true)), found a file there (Some(false))
    /// or did nothing, cut short at any place, is never read as more than was done.
    fn an_answer_is_never_overread(
        done: &[Option<bool>],
        first: usize,
        cut: prop::sample::Index,
    ) -> Result<(), TestCaseError> {
        let steps = first..first + done.len();
        let said: String = steps
            .clone()
            .zip(done)
            .filter_map(|(i, what)| {
                what.map(|moved| format!("{}:{i}\n", if moved { "OK" } else { "HAD" }))
            })
            .collect::<String>()
            + DONE
            + "\n";
        let got = |text: &str| {
            let mut got = Published::default();
            published(text, steps.clone(), &mut got);
            got
        };
        let which = |want: bool| -> HashSet<usize> {
            let all = steps.clone().zip(done);
            all.filter(|(_, d)| **d == Some(want))
                .map(|(i, _)| i)
                .collect()
        };
        let whole = got(&said);
        prop_assert_eq!(&whole.moved, &which(true));
        prop_assert_eq!(&whole.had, &which(false));
        prop_assert!(whole.unanswered.is_empty());

        let cut = got(&said[..cut.index(said.len())]);
        // Only the last line break may be missing; with less, nothing is taken as done.
        prop_assert!(cut == whole || cut.unanswered == steps.clone().collect());
        prop_assert!(cut == whole || (cut.moved.is_empty() && cut.had.is_empty()));
        Ok(())
    }

    /// A line of the list as a damaged or edited one may hold it.
    fn old_list() -> impl Strategy<Value = String> {
        let line = prop_oneof![
            4 => (odd::any_path(), any::<bool>()).prop_map(|(path, ours)| {
                let name = if ours { ".phone-backup-restore-1-2-0.part" } else { "DCIM" };
                format!("OTHER\t/sdcard/{path}/{name}")
            }),
            1 => any::<String>(),
        ];
        proptest::collection::vec(line, 0..5).prop_map(|lines| lines.join("\n"))
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1_000))]
        #[test]
        fn a_restores_own_folders_are_all_remembered_and_no_others(
            old in old_list(),
            mine in restore_folders(),
            theirs in restore_folders(),
            done in proptest::collection::vec(any::<Option<bool>>(), 0..8),
            first in 0usize..500,
            cut in any::<prop::sample::Index>(),
        ) {
            the_list_holds(&old, &mine, &theirs)?;
            an_answer_is_never_overread(&done, first, cut)?;
        }
    }

    mod many {
        use super::*;

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(100_000))]
            #[test]
            #[ignore = "100,000 cases: run with cargo full"]
            fn a_restores_own_folders_are_all_remembered_and_no_others(
                old in old_list(),
                mine in restore_folders(),
                theirs in restore_folders(),
                done in proptest::collection::vec(any::<Option<bool>>(), 0..8),
                first in 0usize..500,
                cut in any::<prop::sample::Index>(),
            ) {
                the_list_holds(&old, &mine, &theirs)?;
                an_answer_is_never_overread(&done, first, cut)?;
            }
        }
    }

    /// A phone whose storage is a folder on this computer, so it stays as it is when the app that
    /// restores to it is killed. Each change to it is a step the app can be killed at.
    struct DiskPhone {
        id: &'static str,
        storage: PathBuf,
    }

    impl DiskPhone {
        /// Phone `id`, kept in the folder `dir`.
        fn new(dir: &Path, id: &'static str) -> DiskPhone {
            DiskPhone {
                id,
                storage: dir.join(id),
            }
        }

        /// Where the phone's file or folder `path` is on this computer.
        fn at(&self, path: &str) -> PathBuf {
            self.storage.join(path.trim_start_matches('/'))
        }

        fn put(&self, path: &str, text: &str) {
            fs::create_dir_all(self.at(path).parent().unwrap()).unwrap();
            fs::write(self.at(path), text).unwrap();
        }

        /// Every file on the phone with what it holds, sorted by path.
        fn files(&self) -> Vec<(String, String)> {
            let found = walk(&self.storage, |_| false).files;
            let text = |path| fs::read_to_string(path).unwrap();
            found
                .into_iter()
                .map(|f| (format!("/{}", f.rel), text(f.path)))
                .collect()
        }

        /// The folders restores made on the phone that are still there.
        fn temps(&self) -> Vec<String> {
            let mut found = Vec::new();
            let mut todo = vec!["/sdcard".to_string(), format!("/storage/{CARD}")];
            while let Some(dir) = todo.pop() {
                for e in fs::read_dir(self.at(&dir)).unwrap().map(Result::unwrap) {
                    let name = e.file_name().to_string_lossy().into_owned();
                    let path = format!("{dir}/{name}");
                    if name.starts_with(TEMP) {
                        found.push(path);
                    } else if e.file_type().unwrap().is_dir() {
                        todo.push(path);
                    }
                }
            }
            found
        }

        /// Does a publish line as the phone's shell does: one `stat` of the line's copies, then
        /// for each copy that `stat` found whole, its move to its place when no file is there.
        /// Returns what it prints. None for a line with other shell text than the app's.
        fn publish_line(&self, line: &str) -> Option<String> {
            let quoted = |text: &str| -> Vec<String> {
                let parts = text.split('\'').skip(1).step_by(2);
                parts.map(str::to_string).collect()
            };
            let (own, rest) = line.strip_prefix("p=")?.split_once("; set --; for z in ")?;
            let (words, rest) = rest.split_once(
                r#"; do case "$z" in */*) d="${z%/*}/$p${z##*/}" ;; *) set -- "$@" "$d/$z" ;; esac; done; nl=$(printf '\nx'); nl=${nl%x}; s=$nl$(stat -c '%n|%s' "$@" 2>/dev/null)$nl; i="#,
            )?;
            let (first, rest) = rest.split_once("; for z in ")?;
            let sizes = rest.strip_suffix(
                r#"; do f="${1%/*/*}/${1##*/}"; case "$s" in *"$nl$1|$z$nl"*) if [ -e "$f" ] || [ -L "$f" ]; then echo "HAD:$i"; else mv "$1" "$f" && echo "OK:$i"; fi ;; esac; shift; i=$((i+1)); done; echo phone-backup-done"#,
            )?;
            let own = &quoted(own)[0];
            let (mut folder, mut copies) = ((String::new(), String::new()), Vec::new());
            for word in quoted(words) {
                match word.rsplit_once('/') {
                    Some((place, end)) => folder = (place.into(), format!("{place}/{own}{end}")),
                    None => copies.push((
                        self.at(&format!("{}/{word}", folder.1)),
                        self.at(&format!("{}/{word}", folder.0)),
                    )),
                }
            }
            let seen: Vec<Option<u64>> = copies
                .iter()
                .map(|(copy, _)| fs::metadata(copy).ok().map(|m| m.len()))
                .collect();
            let mut out = String::new();
            for (n, ((copy, to), size)) in copies.iter().zip(sizes.split(' ')).enumerate() {
                let i = first.parse::<usize>().unwrap() + n;
                if seen[n].map(|n| n.to_string()).as_deref() != Some(size) {
                    continue;
                }
                if to.symlink_metadata().is_ok() {
                    out += &format!("HAD:{i}\n");
                } else {
                    cut_here();
                    fs::rename(copy, to).unwrap();
                    out += &format!("OK:{i}\n");
                }
            }
            Some(out + DONE + "\n")
        }

        /// Does a line about the restore's own folders as the phone's shell does: makes them and
        /// prints each one not there then, or removes them and prints each one still there. None
        /// for any other line.
        fn folders_line(&self, line: &str) -> Option<String> {
            let quoted = |text: &str| -> Vec<String> {
                let parts = text.split('\'').skip(1).step_by(2);
                parts.map(str::to_string).collect()
            };
            let (own, rest) = line.strip_prefix("p=")?.split_once("; set --; for z in ")?;
            let (words, what) =
                rest.split_once(r#"; do set -- "$@" "${z%/*}/$p${z##*/}"; done; "#)?;
            let own = &quoted(own)[0];
            let folders = quoted(words).into_iter().map(|word| {
                let (place, end) = word.rsplit_once('/').unwrap();
                format!("{place}/{own}{end}")
            });
            let folders: Vec<String> = folders.collect();
            let named: Vec<&String> = match what.strip_suffix("; echo phone-backup-done")? {
                r#"mkdir -p "$@"; for d; do [ -d "$d" ] || echo "$d"; done"# => {
                    self.put(LATE.0, LATE.1);
                    for folder in &folders {
                        cut_here();
                        fs::create_dir_all(self.at(folder)).unwrap();
                    }
                    folders.iter().filter(|d| !self.at(d).is_dir()).collect()
                }
                r#"rm -rf "$@"; for d; do [ -e "$d" ] && echo "$d"; done"# => {
                    for folder in &folders {
                        cut_here();
                        let _ = fs::remove_dir_all(self.at(folder));
                    }
                    folders.iter().filter(|d| self.at(d).exists()).collect()
                }
                _ => return None,
            };
            let named: String = named.into_iter().map(|d| format!("{d}\n")).collect();
            Some(named + DONE + "\n")
        }
    }

    impl Device for DiskPhone {
        fn serial(&self) -> &str {
            self.id
        }

        fn id(&self) -> String {
            self.id.into()
        }

        fn shell(&self, line: &str) -> Result<String, String> {
            self.shell_to_end(line)
        }

        /// As on an older phone: the copies are checked by their size.
        fn can_hash(&self) -> bool {
            false
        }

        fn shell_to_end(&self, line: &str) -> Result<String, String> {
            let quoted = || line.split('\'').skip(1).step_by(2);
            let lines = |of: Vec<String>, end: &str| of.concat() + end + "\n";
            Ok(if line == STORAGES {
                format!("emulated\n{CARD}\n__pb_end=0\n")
            } else if line.starts_with("p=") {
                let folders = self.folders_line(line);
                folders.or_else(|| self.publish_line(line)).expect(line)
            } else if line.starts_with("find ") {
                let files = self.files().into_iter().map(|(path, _)| path + "\n");
                lines(files.collect(), "__pb_end=0")
            } else if line.starts_with("stat -f ") {
                "1000000 4096\n".into()
            } else if line.starts_with("for f in ") {
                let there = quoted().filter(|f| self.at(f).exists());
                lines(there.map(|f| format!("Y {f}\n")).collect(), CHECKED)
            } else if line.starts_with("getprop ") || line.starts_with("stat -c ") {
                // No Android version and no sizes: both only change the words at the end.
                lines(Vec::new(), DONE)
            } else {
                panic!("a line this phone does not know: {line}")
            })
        }

        fn pull(&self, _: &[&str], _: &Path) {}

        /// Each file arrives in two halves, so the app can be killed between them.
        fn push(&self, locals: &[PathBuf], to: &str) -> Result<(), String> {
            for local in locals {
                let name = local.file_name().unwrap().to_str().unwrap();
                let at = self.at(&format!("{to}{name}"));
                let bytes = fs::read(local).unwrap();
                cut_here();
                fs::write(&at, &bytes[..bytes.len() / 2]).unwrap();
                cut_here();
                fs::write(&at, &bytes).unwrap();
            }
            Ok(())
        }

        fn install(&self, _: &[PathBuf]) -> Result<(), String> {
            Err("this phone only takes files".into())
        }

        fn connected(&self) -> bool {
            true
        }
    }

    /// The last line of the answers to the restore's checks of files and folders.
    const CHECKED: &str = "phone-backup-checked";

    /// The phone's SD card.
    const CARD: &str = "1A2B-3C4D";

    /// The files of the backup the kill test restores, as their path in the backup, on the phone
    /// and their text: those of two folders of the phone in one batch, and the SD card's in
    /// another.
    const SAVED: [(&str, &str, &str); 4] = [
        ("files/DCIM/a.jpg", "/sdcard/DCIM/a.jpg", "photo a"),
        ("files/DCIM/b.jpg", "/sdcard/DCIM/b.jpg", "photo b"),
        ("files/Music/c.mp3", "/sdcard/Music/c.mp3", "song c"),
        (
            "sdcard_1A2B-3C4D/Notes/d.txt",
            "/storage/1A2B-3C4D/Notes/d.txt",
            "note d",
        ),
    ];

    /// A file the phone has under the name of one in the backup. No restore may replace it.
    const ON_PHONE: (&str, &str) = ("/sdcard/DCIM/b.jpg", "another picture");

    /// Such a file too, but saved by another app once the restore has listed the phone's files: its
    /// batch is never sent, so the folder made for it stays until the restore ends.
    const LATE: (&str, &str) = ("/storage/1A2B-3C4D/Notes/d.txt", "another note");

    /// Phones MINE and OTHER and a backup to restore, all in one folder. An earlier restore to
    /// MINE was cut short, and with `other_waits` one to OTHER too: the backup lists their folders.
    fn phones_and_backup(other_waits: bool) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let backup = dir.path().join("backup");
        for (path, _, text) in SAVED {
            let at = backup.join(path);
            fs::create_dir_all(at.parent().unwrap()).unwrap();
            fs::write(at, text).unwrap();
        }
        for (id, waits) in [("MINE", true), ("OTHER", other_waits)] {
            let phone = DiskPhone::new(dir.path(), id);
            phone.put(ON_PHONE.0, ON_PHONE.1);
            fs::create_dir_all(phone.at(&format!("/storage/{CARD}"))).unwrap();
            if waits {
                let left = temp_folders(&["/sdcard/DCIM"]);
                phone.put(&format!("{}/a.jpg", left[0]), "pho");
                save_pending(&backup, id, &left).unwrap();
            }
        }
        dir
    }

    /// Restores the backup in `dir` to its phone `id`.
    fn restore_to(id: &'static str, dir: &Path) -> Result<(String, usize), String> {
        let phone = DiskPhone::new(dir, id);
        restore_files(&phone, &dir.join("backup"), None, None, false, &|_| {})
    }

    /// Holds at any moment, on both phones: nothing was replaced, no file is half there under
    /// its real name, and every folder a restore left is on the list, so a later one finds it.
    fn assert_nothing_lost(dir: &Path, at: &str) {
        let listed = pending_lines(&dir.join("backup")).unwrap();
        for id in ["MINE", "OTHER"] {
            let phone = DiskPhone::new(dir, id);
            for temp in phone.temps() {
                assert!(
                    listed.contains(&(id.into(), temp.clone())),
                    "{at}: no restore will remove {temp} from {id}"
                );
            }
            let files = phone.files();
            assert!(
                files.contains(&(ON_PHONE.0.into(), ON_PHONE.1.into())),
                "{at}"
            );
            for (path, text) in files {
                let saved = SAVED.map(|(_, p, text)| (p, text));
                let theirs = [ON_PHONE, LATE];
                let want = theirs.into_iter().chain(saved).find(|(p, _)| *p == path);
                assert_eq!(want.map(|w| w.1), Some(text.as_str()), "{at}: {path}");
            }
        }
    }

    /// Phone `id` has every file of the backup once, and nothing else but the file it had.
    fn assert_restored(dir: &Path, id: &'static str, at: &str) {
        let phone = DiskPhone::new(dir, id);
        assert_eq!(phone.temps(), Vec::<String>::new(), "{at}: {id}");
        let paths: Vec<String> = phone.files().into_iter().map(|(path, _)| path).collect();
        assert_eq!(paths, SAVED.map(|(_, p, _)| p), "{at}");
        let listed = pending_lines(&dir.join("backup")).unwrap();
        assert!(listed.iter().all(|(of, _)| of != id), "{at}: {listed:?}");
    }

    /// A restore to MINE killed at each of its steps on the phone and on this computer. The next
    /// one is to the same phone, or to the other phone first: each is tried, with folders of the
    /// other phone on the list and without.
    #[test]
    fn a_restore_killed_at_any_step_leaves_no_folder_the_next_one_does_not_remove() {
        let app = Killable::new(
            "restore::publish::tests::a_restore_killed_at_any_step_leaves_no_folder_the_next_one_does_not_remove",
            |dir| assert_eq!(restore_to("MINE", dir).unwrap().1, 0),
        );
        let sweep = |other_waits: bool, next: &[&'static str]| {
            app.each_step(
                None,
                16, // more than 15 steps, checked below
                |_| phones_and_backup(other_waits),
                |dir| dir.path(),
                |n, dir, killed| {
                    let dir = dir.path();
                    let at =
                        format!("killed at step {n}, other_waits {other_waits}, then {next:?}");
                    assert_nothing_lost(dir, &at);
                    for id in next {
                        restore_to(id, dir).unwrap_or_else(|e| panic!("{at}: {e}"));
                        assert_nothing_lost(dir, &at);
                        assert_restored(dir, id, &at);
                    }
                    let left = pending_lines(&dir.join("backup")).unwrap();
                    let waits = other_waits && !next.contains(&"OTHER");
                    assert_eq!(left.len(), usize::from(waits), "{at}: {left:?}");
                    assert_eq!(pending_list(&dir.join("backup")).exists(), waits, "{at}");
                    killed
                },
            )
        };
        let cases = [false, true].into_iter().flat_map(|waits| {
            [["MINE"].as_slice(), &["OTHER", "MINE"]].map(move |next| (waits, next))
        });
        let counts: Vec<usize> = if std::env::var_os("PB_DRIVE_FS").is_some_and(|v| v == "ntfs-3g")
        {
            // ntfs-3g turns a deleted file into .fuse_hidden while a forked child still holds its fd.
            cases.map(|(waits, next)| sweep(waits, next)).collect()
        } else {
            std::thread::scope(|s| {
                let threads: Vec<_> = cases
                    .map(|(waits, next)| s.spawn(move || sweep(waits, next)))
                    .collect();
                threads.into_iter().map(|t| t.join().unwrap()).collect()
            })
        };
        for steps in counts {
            // Folders made, files pushed in halves and moved, folders removed, and two lists.
            assert!(steps > 15, "only {steps} steps were tried");
        }
    }

    #[test]
    fn the_list_of_phone_folders_keeps_its_name() {
        let root = Path::new("backup");
        assert_eq!(pending_list(root), root.join(PENDING));
        assert!(disk::is_staging(PENDING));
    }

    /// A copy at `at` of `size` bytes, as the restore pushes one.
    fn copy(at: impl Into<String>, size: u64) -> Copy {
        Copy {
            at: at.into(),
            size,
        }
    }

    /// A temp path of the shape the restore pushes into: a temp folder beside the files, the
    /// file's own name inside.
    fn temp_of(n: usize, name: &str) -> String {
        format!("/sdcard/DCIM/{n}/.phone-backup-restore-1-2-{n}.part/{name}")
    }

    #[test]
    fn a_publish_line_spells_each_folder_and_each_file_once() {
        // Long names, like the 150 a real phone's checklist restores, so the copies need many
        // lines: each still starts one stat of the copies on it, and ends with the done marker.
        let long = "a fairly long name ".repeat(5);
        let copies: Vec<Copy> = (0..100)
            .map(|i| {
                copy(
                    temp_of(i / 7, &format!("{i:03} {long}.txt")),
                    100 + i as u64,
                )
            })
            .collect();

        let lines = fitting(copies.len(), |r| publish_line(&copies[r.clone()], r.start));

        assert!(lines.len() > 1, "the test needs several lines");
        let mut next = 0;
        for (range, line) in &lines {
            assert_eq!(range.start, next);
            next = range.end;
            assert!(line.len() <= LINE, "{} bytes: {line}", line.len());
            assert!(line.ends_with(&format!("; echo {DONE}")), "{line}");
            assert_eq!(line.matches("stat -c ").count(), 1, "{line}");
            assert_eq!(line.matches(TEMP).count(), 1, "{line}");
            assert!(line.contains(&format!("; i={}; ", range.start)), "{line}");
            for i in range.clone() {
                assert_eq!(line.matches(&format!("'{i:03} ")).count(), 1, "{line}");
            }
            let folders = (range.start / 7..=(range.end - 1) / 7).count();
            assert_eq!(line.matches("'/sdcard/DCIM/").count(), folders, "{line}");
        }
        assert_eq!(next, copies.len());
    }

    #[test]
    fn a_copy_too_long_for_a_line_goes_alone() {
        let long = "a".repeat(LINE);
        let copies = ["a", &long, "b", "c"].map(|name| copy(temp_of(0, name), 1));

        let lines = fitting(copies.len(), |r| publish_line(&copies[r.clone()], r.start));

        let ranges: Vec<Range<usize>> = lines.into_iter().map(|(range, _)| range).collect();
        assert_eq!(ranges, [0..1, 1..2, 2..4]);
    }

    #[cfg(unix)]
    fn run(line: &str, dir: &Path) -> String {
        let out = std::process::Command::new("sh")
            .arg("-c")
            .arg(line)
            .current_dir(dir)
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    /// Whatever the names hold, the shell reads back the very paths the line was made for.
    #[cfg(unix)]
    #[test]
    fn the_shell_reads_back_every_copys_path() {
        let names = [
            "a'b c*d?e[f]|g$h\"i; j",
            "-n",
            "`id`",
            "$(id)",
            "*",
            " a  b ",
            "~",
            "#x",
            ".hid",
            "..two",
            "%s|1",
            "3:4 é日本.jpg",
        ];
        let folders = ["Music", "music", "it's $HOME", "-n", "a b/*", "é"];
        let dirs: Vec<String> = folders.iter().map(|f| format!("/sdcard/{f}")).collect();
        let temps = temp_folders(&dirs.iter().map(String::as_str).collect::<Vec<_>>());
        let at: Vec<String> = temps
            .iter()
            .flat_map(|temp| names.iter().map(move |name| format!("{temp}/{name}")))
            .collect();
        let at: Vec<&str> = at.iter().map(String::as_str).collect();

        for some in [&at[..], &at[5..6], &at[11..13], &at[..1]] {
            let line = format!(r#"{}for c; do printf '%s\n' "$c"; done"#, copies_head(some));
            assert_eq!(run(&line, Path::new("/")), some.join("\n") + "\n");
        }
    }

    #[cfg(unix)]
    #[test]
    fn publish_step_never_moves_over_a_link_that_leads_nowhere() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        fs::create_dir(at("t")).unwrap();
        fs::write(at("t/a.jpg"), "restored").unwrap();
        std::os::unix::fs::symlink(at("gone.jpg"), at("a.jpg")).unwrap();
        let temp = format!("{}/t/a.jpg", dir.path().display());

        let said = run(&publish_line(&[copy(temp, 8)], 0), dir.path());

        assert_eq!(said, "HAD:0\nphone-backup-done\n");
        assert!(fs::symlink_metadata(at("a.jpg")).unwrap().is_symlink());
        assert!(at("t/a.jpg").exists());
    }

    /// One line checks every copy against its own size and its own place: a wrong size and a
    /// missing copy do nothing, a whole copy moves where the place is free, and a file already
    /// at a place is left as it is.
    #[cfg(unix)]
    #[test]
    fn one_line_moves_whole_copies_only_and_replaces_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        fs::create_dir(at("t")).unwrap();
        fs::write(at("t/whole"), "restored").unwrap();
        fs::write(at("t/short"), "rest").unwrap();
        fs::write(at("t/taken"), "restored").unwrap();
        fs::write(at("t/later"), "restored").unwrap();
        fs::write(at("taken"), "made by another app").unwrap();
        let temp = |name: &str| format!("{}/t/{name}", dir.path().display());

        let copies = ["whole", "short", "taken", "missing", "later"];
        let said = run(
            &publish_line(&copies.map(|name| copy(temp(name), 8)), 3),
            dir.path(),
        );

        assert_eq!(said, "OK:3\nHAD:5\nOK:7\nphone-backup-done\n");
        assert_eq!(fs::read_to_string(at("whole")).unwrap(), "restored");
        assert!(!at("t/whole").exists());
        assert!(!at("short").exists());
        assert!(at("t/short").exists());
        assert_eq!(
            fs::read_to_string(at("taken")).unwrap(),
            "made by another app"
        );
        assert!(at("t/taken").exists());
        assert!(!at("missing").exists());
        assert_eq!(fs::read_to_string(at("later")).unwrap(), "restored");
    }

    /// Files of one name in several folders, with names the shell could take for its own, each
    /// reach their own place.
    #[cfg(unix)]
    #[test]
    fn one_line_moves_each_folders_copies_to_that_folder() {
        let dir = tempfile::tempdir().unwrap();
        let names = ["a.jpg", "a'b c$d[e]; (f)&g", "-n", "$(id)", "`id`", "..two"];
        let folders = ["Music", "it's $HOME", "[a-z]", "-n"];
        let mut copies = Vec::new();
        for folder in folders {
            let temp = dir.path().join(folder).join("t");
            fs::create_dir_all(&temp).unwrap();
            for name in names {
                let text = format!("{folder} {name}");
                fs::write(temp.join(name), &text).unwrap();
                copies.push(copy(
                    format!("{}/{name}", temp.display()),
                    text.len() as u64,
                ));
            }
        }

        let said = run(&publish_line(&copies, 0), dir.path());
        let mut got = Published::default();
        published(&said, 0..copies.len(), &mut got);

        assert_eq!(got.moved, (0..copies.len()).collect(), "{said}");
        for folder in folders {
            for name in names {
                let at = dir.path().join(folder).join(name);
                assert_eq!(fs::read_to_string(at).unwrap(), format!("{folder} {name}"));
            }
        }
    }

    /// A copy name holding a glob character matches only itself: a copy the line did not name
    /// has the same bytes, and must not be taken for it.
    #[cfg(unix)]
    #[test]
    fn a_glob_character_in_a_copy_name_matches_only_that_copy() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        fs::create_dir(at("t")).unwrap();
        fs::write(at("t/xZy.jpg"), "restored").unwrap();
        let temp = |name: &str| format!("{}/t/{name}", dir.path().display());

        let said = run(&publish_line(&[copy(temp("x*y.jpg"), 8)], 0), dir.path());

        assert_eq!(said, "phone-backup-done\n");
        assert!(at("t/xZy.jpg").exists());
        assert!(!at("xZy.jpg").exists() && !at("x*y.jpg").exists());
    }

    /// Each folder is made with the folders it is in, one that cannot be is named, and removing
    /// them names each one still there.
    #[cfg(unix)]
    #[test]
    fn folders_are_made_and_removed_in_one_line_that_names_what_failed() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("file"), "").unwrap();
        let place = |name: &str| format!("{}/{name}", dir.path().display());
        let places = ["a b/c", "it's $HOME", "file", "last"].map(place);
        let mut folders = temp_folders(&places.each_ref().map(String::as_str));
        let shell = |line: &str| run(line, dir.path());

        let (not_made, unanswered) = on_folders(&folders, MAKE, shell);

        assert_eq!(not_made, [folders[2].clone()]);
        assert!(unanswered.is_empty());
        for folder in [&folders[0], &folders[1], &folders[3]] {
            assert!(Path::new(folder).is_dir(), "{folder}");
            fs::write(Path::new(folder).join("half"), "a").unwrap();
        }
        // `rm` refuses to remove a folder under this name.
        folders[1] += "/.";
        let (left, unanswered) = on_folders(&folders, REMOVE, shell);
        assert_eq!(left, [folders[1].clone()]);
        assert!(unanswered.is_empty());
        assert!(!Path::new(&folders[0]).exists() && !Path::new(&folders[3]).exists());
        assert!(dir.path().join("a b/c").is_dir());
    }

    #[test]
    fn a_folder_check_names_the_missing_folders_unless_cut_off() {
        let folders = temp_folders(&["/storage/1234-AB/Music", "/sdcard/Music"]);
        let said = format!("{}\r\n{DONE}\r\n", folders[0]);

        let whole = on_folders(&folders, MAKE, |_| said.clone());
        let cut = on_folders(&folders, MAKE, |_| format!("{}\n", folders[0]));

        assert_eq!(whole, (vec![folders[0].clone()], Vec::new()));
        assert_eq!(cut, (Vec::new(), folders));
    }

    #[test]
    fn a_file_found_at_publish_counts_as_already_there() {
        let mut got = Published::default();

        published("OK:0\nHAD:1\nphone-backup-done\n", 0..2, &mut got);

        assert_eq!(got.moved, HashSet::from([0]));
        assert_eq!(got.had, HashSet::from([1]));
        assert!(got.unanswered.is_empty());
    }

    #[test]
    fn a_publish_answer_cut_short_leaves_its_files_unanswered() {
        let mut got = Published::default();

        published("OK:4\n", 4..6, &mut got);

        assert!(got.moved.is_empty());
        assert_eq!(got.unanswered, HashSet::from([4, 5]));
    }

    #[test]
    fn clean_up_names_only_the_restores_own_folder() {
        let folders = temp_folders(&["/sdcard/DCIM", "/sdcard/Music"]);

        let line = std::cell::RefCell::new(String::new());
        on_folders(&folders, REMOVE, |l| {
            assert!(line.replace(l.to_string()).is_empty(), "one line: {l}");
            String::new()
        });

        // One `rm`, for the folders in the shell's own list; every word of the list has the start
        // of a restore's own folder put before its last part.
        let line = line.into_inner();
        assert_eq!(line.matches("rm ").count(), 1, "{line}");
        assert!(line.contains("; rm -rf \"$@\"; "), "{line}");
        let (start, rest) = line.split_once("; set --; for z in ").unwrap();
        let start = start.strip_prefix("p='").unwrap().trim_end_matches('\'');
        assert!(start.starts_with(TEMP), "{line}");
        let (words, _) = rest.split_once("; do ").unwrap();
        let named: Vec<String> = words
            .split(' ')
            .map(|w| w.trim_matches('\'').rsplit_once('/').unwrap())
            .map(|(place, end)| format!("{place}/{start}{end}"))
            .collect();
        assert_eq!(named, folders);
    }

    #[test]
    fn the_pending_list_keeps_other_phones_lines() {
        let dir = tempfile::tempdir().unwrap();
        let mine = temp_folders(&["/sdcard/DCIM"]);
        let theirs = temp_folders(&["/sdcard/Music"]);
        save_pending(dir.path(), "OTHER", &theirs).unwrap();

        save_pending(dir.path(), "MINE", &mine).unwrap();
        save_pending(dir.path(), "MINE", &[]).unwrap();

        assert_eq!(
            pending_lines(dir.path()).unwrap(),
            [("OTHER".to_string(), theirs[0].clone())]
        );
    }

    #[test]
    fn a_pending_list_that_cannot_be_read_is_kept_as_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let unreadable = b"P\t/sdcard/DCIM/.phone-backup-restore-1.part\n\xff\n";
        fs::write(dir.path().join(PENDING), unreadable).unwrap();

        let saved = save_pending(dir.path(), "MINE", &temp_folders(&["/sdcard/Music"]));

        assert!(saved.is_err());
        assert_eq!(fs::read(dir.path().join(PENDING)).unwrap(), unreadable);
    }

    #[test]
    fn the_pending_list_never_names_a_folder_a_restore_did_not_make() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join(PENDING),
            "P\t/sdcard/DCIM\n\
             P\t/sdcard/../.phone-backup-restore-1.part\n\
             P\t/data/app/.phone-backup-restore-1.part\n\
             P\t.phone-backup-restore-1.part\n\
             P\t/sdcard/a\x1b/.phone-backup-restore-1.part\n",
        )
        .unwrap();

        assert!(pending_lines(dir.path()).unwrap().is_empty());
    }

    #[test]
    fn a_folder_with_two_dots_in_its_name_is_remembered() {
        let dir = tempfile::tempdir().unwrap();
        let folders = temp_folders(&["/sdcard/Trip 1..5"]);

        save_pending(dir.path(), "P", &folders).unwrap();

        assert_eq!(
            pending_lines(dir.path()).unwrap(),
            [("P".to_string(), folders[0].clone())]
        );
    }

    #[test]
    fn the_pending_list_keeps_folders_on_the_phone_and_its_sd_card() {
        let dir = tempfile::tempdir().unwrap();
        let folders = temp_folders(&["/sdcard/DCIM", "/storage/1A2B-3C4D/Music"]);
        save_pending(dir.path(), "P", &folders).unwrap();

        let kept: Vec<String> = pending_lines(dir.path())
            .unwrap()
            .into_iter()
            .map(|(_, d)| d)
            .collect();
        assert_eq!(kept, folders);
    }
}
