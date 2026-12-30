//! Putting restored files in their place on the phone without ever replacing one. Each batch is
//! pushed into a folder of the restore's own beside its files and checked there; then each file
//! is moved to its place only if no file has its name by then, so a file another app saved there
//! during the restore is never replaced. Clean-up removes only those folders, never a file at
//! its real name: a copy that broke off never reaches its place.
//!
//! Android's shell has no move that refuses to replace (toybox `mv -n` also checks first), so a
//! file saved in the same microsecond as the move can still be replaced; nothing closer is
//! possible without root.

use crate::disk::{self, write_whole};
use crate::phone::{Device, LINE, sh_quote, step_lines};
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

/// A folder of this restore's own for each batch, beside the files of `dirs` (one per batch).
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

/// One step of a publish line: the copy at `temp` goes to its place when the line's one
/// `stat` found it whole, or a command with no copy of its own, such as removing the temp
/// folder.
pub(super) struct Step {
    temp: String,
    shell: String,
}

impl From<String> for Step {
    fn from(shell: String) -> Step {
        Step {
            temp: String::new(),
            shell,
        }
    }
}

/// The shell step that moves the copy pushed to `temp` to its place `to`, when the line's one
/// `stat` (`s`, with `nl` holding a line break) found it with `size` bytes: it prints `OK:<i>`
/// when moved, and `HAD:<i>` when a file was at `to` by then, which is left as it is; a link
/// there counts, even one that leads nowhere. The copy and its size are quoted, so a name
/// holding spaces, quotes or glob or case characters still matches itself and nothing else. A
/// copy of the wrong size, or one the `stat` did not list, matches nothing, prints nothing and
/// stays in the temp folder. The match is exact only because no copy's name holds a line break:
/// the temp name is the destination's last part, and `PhonePath::new` in src/disk/path.rs
/// refuses control characters, so that check must stay.
pub(super) fn publish_step(i: usize, temp: &str, to: &str, size: u64) -> Step {
    let (t, f) = (sh_quote(temp), sh_quote(to));
    Step {
        temp: temp.to_string(),
        shell: format!(
            "case \"$nl$s$nl\" in *\"$nl\"{t}\"|\"'{size}'\"$nl\"*) {{ [ -e {f} ] || [ -L {f} ] && echo HAD:{i} || {{ mv {t} {f} && echo OK:{i}; }}; }} ;; esac"
        ),
    }
}

/// What the phone said about the publish steps.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Published {
    /// Steps whose file is now in its place.
    pub(super) moved: HashSet<usize>,
    /// Steps whose place already held a file: nothing was moved.
    pub(super) had: HashSet<usize>,
    /// Steps of lines whose answer was cut short: the file may or may not be in its place.
    pub(super) unanswered: HashSet<usize>,
}

/// Reads the answer `out` to the publish line holding steps `steps`.
pub(super) fn published(out: &str, steps: std::ops::Range<usize>, into: &mut Published) {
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

/// What opens a publish line that moves copies: the one `stat` of every copy on it.
const STAT_HEAD: &str = "nl=$(printf '\\nx'); nl=${nl%x}; s=$(stat -c '%n|%s' ";
/// What closes that `stat`'s list of copies, before the steps.
const STAT_TAIL: &str = " 2>/dev/null); ";

/// One shell line of the publish steps: when it moves any copy, it opens with the one `stat`
/// of every copy on it, and each step's `case` matches its own copy and size in that answer, so
/// a line starts one `stat` beside its moves, not one per file.
fn publish_line(steps: &[Step], quoted: &[Option<String>], end: &str) -> String {
    let temps: Vec<&str> = quoted.iter().filter_map(Option::as_deref).collect();
    let mut line = String::new();
    if !temps.is_empty() {
        line.push_str(STAT_HEAD);
        line.push_str(&temps.join(" "));
        line.push_str(STAT_TAIL);
    }
    for step in steps {
        line.push_str(&step.shell);
        line.push_str("; ");
    }
    line.push_str("echo ");
    line.push_str(end);
    line
}

/// The byte length of a publish line with `step_bytes` of step shells and separators, and
/// `temps` quoted copies taking `temp_bytes` bytes together.
fn publish_line_len(step_bytes: usize, temps: usize, temp_bytes: usize, end: &str) -> usize {
    let stat = if temps == 0 {
        0
    } else {
        STAT_HEAD.len() + temp_bytes + temps - 1 + STAT_TAIL.len()
    };
    stat + step_bytes + "echo ".len() + end.len()
}

/// The publish steps as shell lines of at most [`LINE`] bytes, each ending with `echo <end>` so
/// that an answer cut short shows, with the numbers of the steps on each. A step too long for
/// a line with its `stat` goes alone, as in [`step_lines`].
fn publish_lines(steps: &[Step], end: &str) -> Vec<(Range<usize>, String)> {
    let quoted: Vec<Option<String>> = steps
        .iter()
        .map(|s| (!s.temp.is_empty()).then(|| sh_quote(&s.temp)))
        .collect();
    let mut lines = Vec::new();
    let mut first = 0;
    while first < steps.len() {
        let mut last = first + 1;
        let mut step_bytes = steps[first].shell.len() + 2;
        let mut temps = usize::from(quoted[first].is_some());
        let mut temp_bytes = quoted[first].as_ref().map_or(0, String::len);
        while last < steps.len() {
            let add_steps = steps[last].shell.len() + 2;
            let add_temps = usize::from(quoted[last].is_some());
            let add_temp_bytes = quoted[last].as_ref().map_or(0, String::len);
            let candidate = publish_line_len(
                step_bytes + add_steps,
                temps + add_temps,
                temp_bytes + add_temp_bytes,
                end,
            );
            if candidate > LINE {
                break;
            }
            step_bytes += add_steps;
            temps += add_temps;
            temp_bytes += add_temp_bytes;
            last += 1;
        }
        lines.push((
            first..last,
            publish_line(&steps[first..last], &quoted[first..last], end),
        ));
        first = last;
    }
    lines
}

/// Runs the publish steps on the phone, to the end even after Stop, and reads what each did.
pub(super) fn publish(device: &dyn Device, steps: &[Step]) -> Published {
    let mut out = Published::default();
    for (range, line) in publish_lines(steps, DONE) {
        let said = device.shell_to_end(&line).unwrap_or_default();
        published(&said, range, &mut out);
    }
    out
}

/// The shell lines that remove the phone folders `folders` and print each one still there.
fn clean_up_lines(folders: &[String]) -> Vec<(std::ops::Range<usize>, String)> {
    let steps: Vec<String> = folders
        .iter()
        .map(|d| {
            let d = sh_quote(d);
            format!("rm -rf {d}; [ -e {d} ] && echo {d}")
        })
        .collect();
    step_lines(&steps, DONE)
}

/// Removes the phone folders `folders`. Returns those still there, counting every folder of a
/// line whose answer was cut short.
fn remove_folders(device: &dyn Device, folders: &[String]) -> Vec<String> {
    let mut left = Vec::new();
    for (range, line) in clean_up_lines(folders) {
        let said = device.shell_to_end(&line).unwrap_or_default();
        let lines: Vec<&str> = said.lines().map(|l| l.trim_end_matches('\r')).collect();
        let answered = lines.last() == Some(&DONE);
        left.extend(
            folders[range]
                .iter()
                .filter(|d| !answered || lines.contains(&d.as_str()))
                .cloned(),
        );
    }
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
        assert!(
            phone
                .removed
                .lock()
                .unwrap()
                .iter()
                .any(|line| line.contains(&earlier))
        );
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
            let mut todo = vec!["/sdcard".to_string()];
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
        /// a `case` step per copy that moves it when that `stat` found it whole, then the
        /// removal of the batch's temp folder. Returns what it prints.
        fn publish_line(&self, line: &str) -> String {
            let quoted = |text: &str| -> Vec<String> {
                text.split('\'')
                    .skip(1)
                    .step_by(2)
                    .map(str::to_string)
                    .collect()
            };
            // What the line's one `stat` prints, a line break on each side, as the `case`s see it.
            let args = line
                .split("s=$(stat -c '%n|%s' ")
                .nth(1)
                .unwrap_or("")
                .split(" 2>/dev/null);")
                .next()
                .unwrap_or("");
            let mut seen = String::from("\n");
            for temp in quoted(args) {
                if let Ok(m) = fs::metadata(self.at(&temp)) {
                    seen += &format!("{temp}|{}\n", m.len());
                }
            }
            seen += "\n";
            let mut out = String::new();
            for step in line.split("; case \"$nl$s$nl\" in ").skip(1) {
                // The pattern holds the copy and the size it must have; the body names its place.
                let q = quoted(step);
                let (temp, size, to) = (q[0].as_str(), q[1].as_str(), q[2].as_str());
                let i = step
                    .split("echo HAD:")
                    .nth(1)
                    .and_then(|n| n.split_whitespace().next())
                    .unwrap();
                if !seen.contains(&format!("\n{temp}|{size}\n")) {
                    continue;
                }
                if self.at(to).symlink_metadata().is_ok() {
                    out += &format!("HAD:{i}\n");
                } else {
                    cut_here();
                    fs::rename(self.at(temp), self.at(to)).unwrap();
                    out += &format!("OK:{i}\n");
                }
            }
            for step in line.split("; rm -rf ").skip(1) {
                cut_here();
                let _ = fs::remove_dir_all(self.at(&quoted(step)[0]));
            }
            out + DONE + "\n"
        }

        /// Does one step of a clean-up line and returns what it prints.
        fn step(&self, step: &str) -> String {
            let quoted: Vec<&str> = step.split('\'').skip(1).step_by(2).collect();
            if step.starts_with("rm -rf ") {
                cut_here();
                let _ = fs::remove_dir_all(self.at(quoted[0]));
                String::new()
            } else if step.starts_with("[ -e ") {
                let there = self.at(quoted[0]).exists();
                if there {
                    format!("{}\n", quoted[0])
                } else {
                    String::new()
                }
            } else {
                format!("{}\n", step.strip_prefix("echo ").unwrap())
            }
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
                "emulated\n__pb_end=0\n".into()
            } else if line.starts_with("nl=$(printf ") {
                self.publish_line(line)
            } else if line.starts_with("find ") {
                let files = self.files().into_iter().map(|(path, _)| path + "\n");
                lines(files.collect(), "__pb_end=0")
            } else if line.starts_with("stat -f ") {
                "1000000 4096\n".into()
            } else if line.starts_with("mkdir -p ") {
                self.put(LATE.0, LATE.1);
                for dir in quoted() {
                    cut_here();
                    fs::create_dir_all(self.at(dir)).unwrap();
                }
                lines(Vec::new(), DONE)
            } else if line.starts_with("for d in ") {
                let missing = quoted().filter(|d| !self.at(d).is_dir());
                lines(missing.map(|d| format!("{d}\n")).collect(), CHECKED)
            } else if line.starts_with("for f in ") {
                let there = quoted().filter(|f| self.at(f).exists());
                lines(there.map(|f| format!("Y {f}\n")).collect(), CHECKED)
            } else if line.starts_with("getprop ") || line.starts_with("stat -c ") {
                // No Android version and no sizes: both only change the words at the end.
                lines(Vec::new(), DONE)
            } else {
                assert!(line.starts_with("[ ") || line.starts_with("rm "), "{line}");
                let steps = line.replace("; }; }", "");
                steps.split("; ").map(|step| self.step(step)).collect()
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

    /// The files of the backup the kill test restores, in three folders: so in three batches.
    const SAVED: [(&str, &str); 4] = [
        ("DCIM/a.jpg", "photo a"),
        ("DCIM/b.jpg", "photo b"),
        ("Music/c.mp3", "song c"),
        ("Notes/d.txt", "note d"),
    ];

    /// A file the phone has under the name of one in the backup. No restore may replace it.
    const ON_PHONE: (&str, &str) = ("/sdcard/DCIM/b.jpg", "another picture");

    /// Such a file too, but saved by another app once the restore has listed the phone's files: its
    /// batch is never sent, so the folder made for it stays until the restore ends.
    const LATE: (&str, &str) = ("/sdcard/Notes/d.txt", "another note");

    /// Phones MINE and OTHER and a backup to restore, all in one folder. An earlier restore to
    /// MINE was cut short, and with `other_waits` one to OTHER too: the backup lists their folders.
    fn phones_and_backup(other_waits: bool) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let backup = dir.path().join("backup");
        for (path, text) in SAVED {
            let at = backup.join("files").join(path);
            fs::create_dir_all(at.parent().unwrap()).unwrap();
            fs::write(at, text).unwrap();
        }
        for (id, waits) in [("MINE", true), ("OTHER", other_waits)] {
            let phone = DiskPhone::new(dir.path(), id);
            phone.put(ON_PHONE.0, ON_PHONE.1);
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
                let saved = SAVED.map(|(p, text)| (format!("/sdcard/{p}"), text));
                let theirs = [ON_PHONE, LATE].map(|(p, text)| (p.to_string(), text));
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
        assert_eq!(paths, SAVED.map(|(p, _)| format!("/sdcard/{p}")), "{at}");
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

    /// The one shell line `publish` sends for `steps`.
    fn line_of(steps: &[Step]) -> String {
        let mut lines = publish_lines(steps, DONE);
        assert_eq!(lines.len(), 1, "{lines:?}");
        lines.remove(0).1
    }

    /// A temp path of the shape the restore pushes into: a temp folder beside the files, the
    /// file's own name inside.
    fn temp_of(name: &str) -> String {
        format!("/sdcard/DCIM/.phone-backup-restore-1-2-0.part/{name}")
    }

    #[test]
    fn one_stat_a_line_names_every_copy_on_it() {
        // Long names, like the 150 a real phone's checklist restores, so the steps need many
        // lines: each still starts one stat of the copies on it, and ends with the done marker.
        let steps: Vec<Step> = (0..100)
            .map(|i| {
                let name = format!("{i:03} {}.txt", "a fairly long name ".repeat(5).trim_end());
                publish_step(
                    i,
                    &temp_of(&name),
                    &format!("/sdcard/DCIM/{name}"),
                    100 + i as u64,
                )
            })
            .collect();

        let lines = publish_lines(&steps, DONE);

        assert!(lines.len() > 1, "the test needs several lines");
        let mut named = HashSet::new();
        for (range, line) in &lines {
            assert!(line.len() <= LINE, "{} bytes: {line}", line.len());
            assert!(line.ends_with(&format!("; echo {DONE}")), "{line}");
            assert_eq!(line.matches("stat -c ").count(), 1, "{line}");
            assert_eq!(line.matches("case \"$nl$s$nl\" in ").count(), range.len());
            let temps: Vec<String> = range
                .clone()
                .map(|i| {
                    let name = format!("{i:03} {}.txt", "a fairly long name ".repeat(5).trim_end());
                    sh_quote(&temp_of(&name))
                })
                .collect();
            let (_, after) = line.split_once("s=$(stat -c '%n|%s' ").unwrap();
            let (args, _) = after.split_once(" 2>/dev/null); ").unwrap();
            assert_eq!(args, temps.join(" "), "{line}");
            named.extend(range.clone());
        }
        assert_eq!(named, (0..steps.len()).collect());
    }

    #[test]
    fn a_line_of_only_a_removal_asks_for_no_size() {
        let line = line_of(&[Step::from("rm -rf '/sdcard/DCIM/x.part'".to_string())]);

        assert_eq!(line, "rm -rf '/sdcard/DCIM/x.part'; echo phone-backup-done");
        let lines = publish_lines(
            &[
                publish_step(0, &temp_of("a.jpg"), "/sdcard/DCIM/a.jpg", 8),
                Step::from("rm -rf '/sdcard/DCIM/x.part'".to_string()),
            ],
            DONE,
        );
        // Both fit on one line: the removal is not a copy, so the one stat names only a.jpg.
        assert_eq!(lines.len(), 1, "{lines:?}");
        let (_, after) = lines[0].1.split_once("s=$(stat -c '%n|%s' ").unwrap();
        let (args, _) = after.split_once(" 2>/dev/null); ").unwrap();
        assert_eq!(args, sh_quote(&temp_of("a.jpg")));
        assert!(
            lines[0]
                .1
                .ends_with(&format!("rm -rf '/sdcard/DCIM/x.part'; echo {DONE}"))
        );
    }

    #[test]
    fn a_copy_name_with_shell_characters_is_matched_exactly() {
        let name = "a'b c*d?e[f]|g$h\"i; j";
        let temp = temp_of(name);
        let step = publish_step(7, &temp, &format!("/sdcard/DCIM/{name}"), 42);

        let line = line_of(&[step]);

        // The copy and its size are single-quoted in the pattern and the case's `|` is quoted
        // too, so no glob, quote or `|` in a name is the shell's own.
        let pattern = format!("*\"$nl\"{}\"|\"'42'\"$nl\"*", sh_quote(&temp));
        assert!(
            line.contains(&format!("case \"$nl$s$nl\" in {pattern}) ")),
            "{line}"
        );
        assert!(
            line.contains(&format!(
                "mv {} {}",
                sh_quote(&temp),
                sh_quote(&format!("/sdcard/DCIM/{name}"))
            )),
            "{line}"
        );
        assert!(line.ends_with(&format!("; echo {DONE}")), "{line}");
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

    #[cfg(unix)]
    #[test]
    fn publish_step_never_moves_over_a_link_that_leads_nowhere() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        fs::create_dir(at("t")).unwrap();
        fs::write(at("t/a.jpg"), "restored").unwrap();
        std::os::unix::fs::symlink(at("gone.jpg"), at("a.jpg")).unwrap();
        let temp = format!("{}/t/a.jpg", dir.path().display());

        let said = run(
            &line_of(&[publish_step(
                0,
                &temp,
                &at("a.jpg").display().to_string(),
                8,
            )]),
            dir.path(),
        );

        assert_eq!(said, "HAD:0\nphone-backup-done\n");
        assert!(fs::symlink_metadata(at("a.jpg")).unwrap().is_symlink());
        assert!(at("t/a.jpg").exists());
    }

    #[cfg(unix)]
    #[test]
    fn publish_step_moves_a_whole_copy_into_a_free_place() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        fs::create_dir(at("t")).unwrap();
        fs::write(at("t/a.jpg"), "restored").unwrap();
        let temp = format!("{}/t/a.jpg", dir.path().display());

        let said = run(
            &line_of(&[publish_step(
                3,
                &temp,
                &at("a.jpg").display().to_string(),
                8,
            )]),
            dir.path(),
        );

        assert_eq!(said, "OK:3\nphone-backup-done\n");
        assert_eq!(fs::read_to_string(at("a.jpg")).unwrap(), "restored");
        assert!(!at("t/a.jpg").exists());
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
        let to = |name: &str| at(name).display().to_string();

        let said = run(
            &line_of(&[
                publish_step(0, &temp("whole"), &to("whole"), 8),
                publish_step(1, &temp("short"), &to("short"), 8),
                publish_step(2, &temp("taken"), &to("taken"), 8),
                publish_step(3, &temp("missing"), &to("missing"), 8),
                publish_step(4, &temp("later"), &to("later"), 8),
            ]),
            dir.path(),
        );

        assert_eq!(said, "OK:0\nHAD:2\nOK:4\nphone-backup-done\n");
        assert_eq!(fs::read_to_string(at("whole")).unwrap(), "restored");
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

        let said = run(
            &line_of(&[publish_step(
                0,
                &temp("x*y.jpg"),
                &at("xZy.jpg").display().to_string(),
                8,
            )]),
            dir.path(),
        );

        assert_eq!(said, "phone-backup-done\n");
        assert!(at("t/xZy.jpg").exists());
        assert!(!at("xZy.jpg").exists());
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

        let lines = clean_up_lines(&folders);

        let named: Vec<String> = lines
            .iter()
            .flat_map(|(_, l)| l.split("rm -rf ").skip(1))
            .map(|s| s.split(';').next().unwrap().trim_matches('\'').to_string())
            .collect();
        assert_eq!(named, folders);
        assert!(
            named
                .iter()
                .all(|d| d.rsplit('/').next().unwrap().starts_with(TEMP))
        );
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
