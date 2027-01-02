//! Moving one phone onto another through a backup.

use crate::backup::{FolderAnswer, Kept, Pick, Summary, adb_backup_run_answers};
use crate::job::Msg;
use crate::phone::Device;
use crate::restore::files::restore_in;
use crate::restore::personal::PERSONAL;
use crate::words::{count, files};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

/// A backup folder and the files and app installers one run put or kept in it.
type RunFiles = (PathBuf, HashSet<PathBuf>);

/// What the check of each source backup folder saw this session, for `transfer_now`.
static CHECKED: Mutex<Option<HashMap<PathBuf, Checked>>> = Mutex::new(None);

#[derive(Default)]
struct Checked {
    /// Which of `PERSONAL` the run could not read from the old phone. The data folder then
    /// holds an older run's copy, which must not move as if it were today's; `transfer_now`
    /// leaves those kinds out as the check said.
    unread: [bool; 4],
    /// The size and time of each file of the run as the check saw it.
    stamps: HashMap<PathBuf, Stamp>,
}

/// A file's size and modified time.
type Stamp = (u64, Option<SystemTime>);

fn stamp(path: &Path) -> Option<Stamp> {
    let m = path.symlink_metadata().ok().filter(|m| m.is_file())?;
    Some((m.len(), m.modified().ok()))
}

/// Why a checked transfer did not start: a file the check counted is gone from the backup, or
/// is no longer as the check saw it.
const CHANGED: &str = "The backup changed since the check. Press Check transfer again.";

/// Phone to phone, first step: backs up `from` (phone, model), then checks what restoring that
/// backup to `to` would do. Returns the new backup's folder and the files and apps of this run, once
/// made, and what was found. Only that run moves: the folder holds earlier backups of the phone too.
pub fn transfer_check(
    from: (&dyn Device, &str),
    to: (&dyn Device, &str),
    dest: &Path,
    pick: Pick,
    report: &dyn Fn(Msg),
) -> (Option<RunFiles>, Result<String, String>) {
    transfer_check_answers(from, to, dest, pick, &[], report)
}

/// [`transfer_check`] carrying the user's answers about folders in this job.
pub fn transfer_check_answers(
    from: (&dyn Device, &str),
    to: (&dyn Device, &str),
    dest: &Path,
    pick: Pick,
    answers: &[FolderAnswer],
    report: &dyn Fn(Msg),
) -> (Option<RunFiles>, Result<String, String>) {
    // Before the backup, which can take hours: without the new phone it is wasted.
    if !to.0.connected() {
        return (
            None,
            Err(format!(
                "{} is not connected. Plug it in, then check the transfer again.",
                to.1
            )),
        );
    }
    // The source backup can take hours: remember the target now, so a pause and a swap of it
    // are caught when the check starts.
    crate::job::watch_phone(to.0);
    let (s, ran) = match adb_backup_run_answers(from.0, from.1, dest, pick.clone(), answers, report)
    {
        Ok(s) => s,
        Err(e) => return (None, Err(format!("Backing up {}: {e}", from.1))),
    };
    let mut said = format!("{} is backed up.", from.1);
    if !s.errors.is_empty() {
        said += &format!(
            " {} could not be copied from it, so {} will not move.",
            files(s.errors.len()),
            if s.errors.len() == 1 { "it" } else { "they" }
        );
    }
    let (pick, scoped) = transfer_scope(&s, pick, from.1);
    remember_check(&s.root, &s, &ran);
    let more = s.problems.iter().chain(&s.gaps).chain(&s.notes);
    for line in scoped.iter().chain(more) {
        said += "\n";
        said += line;
    }
    // The files check does not re-read the phone: a swap during the source backup is caught here.
    if let Some(why) = crate::job::hold_phone(to.0) {
        return (Some((s.root, ran)), Err(as_transfer(why.to_string())));
    }
    let found = restore_in(to, &s.root, pick, Some(&ran), None, true, true, report);
    // Another phone in the target's place ended the check: ask the source nothing more.
    if crate::job::other_phone(to.0.serial()) {
        let said = found.map(|(m, _)| as_transfer(m)).map_err(as_transfer);
        return (Some((s.root, ran)), said);
    }
    // On screen only: the check is not saved, and names of accounts stay off disk.
    let accounts = accounts(&from.0.shell("dumpsys account").unwrap_or_default());
    let sign_in = match accounts.is_empty() {
        true => String::new(),
        false => format!("\nSign in again on {}: {}.", to.1, accounts.join(", ")),
    };
    let said = match found.map(|(m, _)| as_transfer(m)).map_err(as_transfer) {
        Ok(m) => Ok(format!("{said}\n{m}{sign_in}")),
        Err(e) => Err(format!("{said}\n{e}")),
    };
    (Some((s.root, ran)), said)
}

/// What the run `s` did with the personal data `label`, if it asked for it.
fn kept(s: &Summary, label: &str) -> Option<Kept> {
    s.data.iter().find(|(l, _)| *l == label).map(|(_, k)| *k)
}

/// Which of `PERSONAL` the run `s` did not save: the phone did not allow reading it, or this
/// computer could not save it.
fn unread(s: &Summary) -> [bool; 4] {
    PERSONAL.map(|p| matches!(kept(s, p), Some(Kept::Refused | Kept::NotSaved)))
}

fn remember_check(root: &Path, s: &Summary, ran: &HashSet<PathBuf>) {
    let checked = Checked {
        unread: unread(s),
        stamps: ran
            .iter()
            .filter_map(|f| Some((f.clone(), stamp(f)?)))
            .collect(),
    };
    let mut map = CHECKED.lock().unwrap_or_else(|e| e.into_inner());
    map.get_or_insert_with(HashMap::new)
        .insert(root.to_path_buf(), checked);
}

fn recall_unread(root: &Path) -> [bool; 4] {
    let map = CHECKED.lock().unwrap_or_else(|e| e.into_inner());
    map.as_ref()
        .and_then(|m| m.get(root))
        .map_or_else(Default::default, |c| c.unread)
}

/// True when every file of `ran` is still a plain file, of the size and time the check of
/// `root` saw. A file the check did not see, or a folder no check of this session saw, is not
/// as checked: what moves must be what the check showed.
fn as_checked(root: &Path, ran: &HashSet<PathBuf>) -> bool {
    let map = CHECKED.lock().unwrap_or_else(|e| e.into_inner());
    let Some(stamps) = map.as_ref().and_then(|m| m.get(root)).map(|c| &c.stamps) else {
        return false;
    };
    ran.iter().all(|f| match (stamp(f), stamps.get(f)) {
        (Some(now), Some(then)) => now == *then,
        _ => false,
    })
}

/// `pick` without the personal data the source run `s` did not save from `from` (the old
/// phone's name), and a line for each kind left out. Picture messages share the Messages
/// choice, so those not saved only get a line.
fn transfer_scope(s: &Summary, mut pick: Pick, from: &str) -> (Pick, Vec<String>) {
    let mut said = Vec::new();
    for (k, off) in unread(s).into_iter().enumerate() {
        if off && pick.data && pick.personal[k] {
            pick.personal[k] = false;
            let why = match kept(s, PERSONAL[k]) {
                Some(Kept::NotSaved) => "could not be saved on this computer".to_string(),
                _ => format!("could not be read from {from}"),
            };
            said.push(format!("{} {why}, so they will not move.", PERSONAL[k]));
        }
    }
    if pick.data && pick.personal[3] {
        let line = match kept(s, "Picture messages") {
            Some(Kept::Refused) => Some(format!(
                "Picture messages could not be read from {from}; only those saved in an earlier backup of it can move."
            )),
            Some(Kept::NotSaved) => Some(format!(
                "Picture messages from {from} could not be saved on this computer; only those saved in an earlier backup of it can move."
            )),
            Some(Kept::Partly) => Some(format!(
                "Some pictures in picture messages from {from} could not be saved, so those pictures will not move."
            )),
            _ => None,
        };
        said.extend(line);
    }
    (pick, said)
}

/// The accounts in `dumpsys account`, as "Google (a…@gmail.com)": each once, names masked.
fn accounts(dumpsys: &str) -> Vec<String> {
    const NAMES: [(&str, &str); 8] = [
        ("com.google", "Google"),
        ("com.whatsapp", "WhatsApp"),
        ("com.whatsapp.w4b", "WhatsApp Business"),
        ("org.telegram.messenger", "Telegram"),
        ("com.facebook.auth.login", "Facebook"),
        ("com.osp.app.signin", "Samsung account"),
        ("com.xiaomi", "Xiaomi account"),
        ("com.microsoft.workaccount", "Microsoft"),
    ];
    let mut out: Vec<String> = Vec::new();
    for line in dumpsys.lines() {
        let Some(rest) = line.trim().strip_prefix("Account {name=") else {
            continue;
        };
        let Some((name, kind)) = rest
            .strip_suffix('}')
            .and_then(|r| r.rsplit_once(", type="))
        else {
            continue;
        };
        let kind = NAMES
            .iter()
            .find(|(t, _)| *t == kind)
            .map_or(kind, |(_, n)| *n);
        let first: String = name.chars().take(1).collect();
        let masked = match name.split_once('@') {
            Some((_, domain)) => format!("{first}…@{domain}"),
            None => format!("{first}…"),
        };
        let said = format!("{kind} ({masked})");
        if !out.contains(&said) {
            out.push(said);
        }
    }
    out
}

/// The restore's words as the Transfer page says them: a transfer ends in a restore.
fn as_transfer(said: String) -> String {
    said.replace("stopped the restore", "stopped the transfer")
        .replace("the restore needs", "the transfer needs")
        .replace("restore again", "transfer again")
        .replace("Restore again", "Transfer again")
}

/// Whether a safety backup lets the move go on. Only files it could not copy stop it: a move
/// only adds to the new phone, and a note (such as "some messages may be missing" on a phone
/// with none) or a kind the phone would not show leaves nothing at risk.
fn safety_ok(s: &Summary) -> bool {
    s.errors.is_empty()
}

/// What to say about a safety backup that `safety_ok` let through, and how many things it
/// could not save or went wrong besides its copies.
fn safety_said(s: &Summary) -> (String, usize) {
    let unsaved: Vec<String> = s
        .data
        .iter()
        .filter_map(|(label, kept)| match kept {
            Kept::Saved => None,
            Kept::Partly => Some(format!("some pictures in {}", label.to_lowercase())),
            Kept::Refused | Kept::NotSaved => Some(label.to_string()),
        })
        .collect();
    let mut said = format!("Safety backup of {} saved in {}", s.name, s.root.display());
    said += &match unsaved.len() {
        0 => ".".to_string(),
        1 => format!(
            ", but {} could not be saved; see report.txt there.",
            unsaved[0]
        ),
        n => format!(
            ", but {} things could not be saved ({}); see report.txt there.",
            count(n),
            unsaved.join(", ")
        ),
    };
    for line in s.problems.iter().chain(&s.gaps).chain(&s.notes) {
        said += " ";
        said += line;
    }
    (said + "\n", unsaved.len() + s.problems.len())
}

/// Phone to phone, second step: with `safety`, first backs up all of `to` (phone, model) into
/// its own folder; then restores `ran`, the files and apps of the check's backup in `folder`, to it.
/// The failed count includes what the safety backup could not save.
pub fn transfer_now(
    to: (&dyn Device, &str),
    dest: &Path,
    folder: &Path,
    ran: &HashSet<PathBuf>,
    pick: Pick,
    safety: bool,
    report: &dyn Fn(Msg),
) -> Result<(String, usize), String> {
    transfer_now_answers(to, dest, (folder, ran), pick, safety, &[], report)
}

/// [`transfer_now`] carrying the user's answers about folders in this job.
pub fn transfer_now_answers(
    to: (&dyn Device, &str),
    dest: &Path,
    checked: (&Path, &HashSet<PathBuf>),
    pick: Pick,
    safety: bool,
    answers: &[FolderAnswer],
    report: &dyn Fn(Msg),
) -> Result<(String, usize), String> {
    transfer_now_run(to, dest, checked, pick, safety, answers, None, report)
}

/// [`transfer_now_answers`] as the window runs a checked transfer: the safety backup asks about
/// its folder first, as a plain backup does; then the phone is kept awake, and taken over only
/// while files move back. `awake` and `marks` hold the marks that put those settings back.
#[allow(clippy::too_many_arguments)]
pub fn transfer_now_taken_over(
    to: (&dyn Device, &str),
    dest: &Path,
    checked: (&Path, &HashSet<PathBuf>),
    pick: Pick,
    safety: bool,
    answers: &[FolderAnswer],
    awake: &Path,
    marks: &Path,
    report: &dyn Fn(Msg),
) -> Result<(String, usize), String> {
    transfer_now_run(
        to,
        dest,
        checked,
        pick,
        safety,
        answers,
        Some((awake, marks)),
        report,
    )
}

/// The checked transfer. With `taken`, the window's marks: stay-awake after any folder question,
/// and airplane mode only around the restore.
#[allow(clippy::too_many_arguments)]
fn transfer_now_run(
    to: (&dyn Device, &str),
    dest: &Path,
    checked: (&Path, &HashSet<PathBuf>),
    mut pick: Pick,
    safety: bool,
    answers: &[FolderAnswer],
    taken: Option<(&Path, &Path)>,
    report: &dyn Fn(Msg),
) -> Result<(String, usize), String> {
    let (folder, ran) = checked;
    // A backup or a password change since the check moves or seals what it named, and a file
    // changed on this computer is not what it showed: what moves would no longer be that.
    // The restore writes its report into the backup, which no other run may change meanwhile.
    let _only_run = crate::disk::lock_backup(super::backup_root(folder))?;
    if !as_checked(folder, ran) {
        return Err(CHANGED.into());
    }
    let (mut said, mut missed) = (String::new(), 0);
    let prepared = if safety {
        Some(
            crate::backup::prepare_backup(to.0, to.1, dest, answers, report)
                .map_err(|e| format!("Safety backup of {}: {e} Nothing was restored.", to.1))?,
        )
    } else {
        None
    };
    let _awake = taken.and_then(|(awake, _)| crate::phone::stay_awake(to.0, awake));
    if let Some(prepared) = prepared {
        let (s, _) =
            crate::backup::adb_backup_prepared(to.0, to.1, dest, Pick::default(), prepared, report)
                .map_err(|e| format!("Safety backup of {}: {e} Nothing was restored.", to.1))?;
        if !safety_ok(&s) {
            return Err(format!(
                "Safety backup of {}: {} could not be copied, so nothing was restored. Review its report and retry.",
                to.1,
                files(s.errors.len())
            ));
        }
        (said, missed) = safety_said(&s);
        // The safety backup can take a long time, and it may share this folder (two phones of
        // one model with the same generic serial): look again before anything moves.
        if !as_checked(folder, ran) {
            return Err(format!("{said}{CHANGED}"));
        }
    }
    // As the check said: what the old phone did not show this time does not move.
    for (k, off) in recall_unread(folder).into_iter().enumerate() {
        pick.personal[k] &= !off;
    }
    let restore = || match restore_in(to, folder, pick, Some(ran), None, true, false, report)
        .map(|(m, n)| (as_transfer(m), n))
        .map_err(as_transfer)
    {
        Ok((m, n)) => Ok((said + &m, n + missed)),
        Err(e) => Err(said + &e),
    };
    match taken {
        Some((_, marks)) => crate::restore::take_over(to.0, marks, true, report, restore),
        None => restore(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::phone::AdbDevice;

    fn summary(errors: &[&str], data: &[(&'static str, Kept)], notes: &[&str]) -> Summary {
        Summary {
            name: "New".into(),
            root: PathBuf::from("New_1"),
            files: 0,
            copied: 0,
            errors: errors.iter().map(|e| e.to_string()).collect(),
            data: data.to_vec(),
            gaps: Vec::new(),
            notes: notes.iter().map(|n| n.to_string()).collect(),
            problems: Vec::new(),
            full: true,
            pick: Pick::default(),
            report_saved: true,
        }
    }

    #[test]
    fn a_checked_file_that_became_a_folder_is_no_longer_as_checked() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.jpg");
        std::fs::write(&file, "a").unwrap();
        let ran = HashSet::from([file.clone()]);
        remember_check(dir.path(), &summary(&[], &[], &[]), &ran);
        let before = as_checked(dir.path(), &ran);

        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();

        assert!(before);
        assert!(!as_checked(dir.path(), &ran));
    }

    #[test]
    fn a_file_the_check_did_not_see_is_not_as_checked() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.jpg");
        let ran = HashSet::from([file.clone()]);
        // The check could not see the file, then it was put there.
        remember_check(dir.path(), &summary(&[], &[], &[]), &ran);
        std::fs::write(&file, "a").unwrap();
        // And a folder never checked at all.
        let other = tempfile::tempdir().unwrap();
        let unchecked = other.path().join("b.jpg");
        std::fs::write(&unchecked, "b").unwrap();

        assert!(!as_checked(dir.path(), &ran));
        assert!(!as_checked(other.path(), &HashSet::from([unchecked])));
    }

    #[test]
    fn a_folder_no_check_saw_is_not_as_checked_even_with_nothing_ran() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("Old_1");
        std::fs::create_dir_all(&folder).unwrap();
        let ran = HashSet::new();

        assert!(!as_checked(&folder, &ran));
        let r = transfer_now(
            (&AdbDevice::new("no-phone"), "New"),
            dir.path(),
            &folder,
            &ran,
            Pick::default(),
            true,
            &|_| {},
        );
        assert_eq!(r, Err(CHANGED.into()));
    }

    #[test]
    fn transfer_stops_when_a_checked_file_is_gone() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("Old_1");
        let kept = folder.join("files/Old/DCIM/a.jpg");
        std::fs::create_dir_all(kept.parent().unwrap()).unwrap();
        std::fs::write(&kept, "a").unwrap();
        let ran = HashSet::from([kept, folder.join("files/Old/DCIM/b.jpg")]);

        let r = transfer_now(
            (&AdbDevice::new("no-phone"), "New"),
            dir.path(),
            &folder,
            &ran,
            Pick::default(),
            true,
            &|_| {},
        );

        assert_eq!(r, Err(CHANGED.into()));
    }

    const EMPTY_SMS: &str = "Some messages may be missing. Android can hide messages from backups, such as recent one-time codes, without saying so.";

    #[test]
    fn a_safety_backup_with_only_a_note_lets_the_move_go_on() {
        let s = summary(&[], &[("Messages", Kept::Saved)], &[EMPTY_SMS]);
        assert!(safety_ok(&s));
        let (said, missed) = safety_said(&s);
        assert!(said.contains(EMPTY_SMS), "{said}");
        assert_eq!(missed, 0);
    }

    #[test]
    fn a_safety_backup_that_failed_a_file_stops_the_move() {
        let s = summary(&["/sdcard/a.jpg -> a.jpg"], &[], &[]);
        assert!(!safety_ok(&s));
    }

    #[test]
    fn a_safety_backup_with_a_problem_says_it_and_counts_it() {
        let mut s = summary(&[], &[], &[]);
        s.problems
            .push("The checksum file could not be saved.".into());

        let (said, missed) = safety_said(&s);

        assert!(
            said.contains("The checksum file could not be saved."),
            "{said}"
        );
        assert_eq!(missed, 1);
    }

    #[test]
    fn a_safety_backup_says_what_it_could_not_save() {
        let s = summary(
            &[],
            &[("Contacts", Kept::Saved), ("Messages", Kept::Refused)],
            &[],
        );
        assert!(safety_ok(&s));
        let (said, missed) = safety_said(&s);
        assert_eq!(
            said,
            "Safety backup of New saved in New_1, but Messages could not be saved; see report.txt there.\n"
        );
        assert_eq!(missed, 1);
    }

    #[test]
    fn data_the_old_phone_did_not_show_does_not_move() {
        let s = summary(
            &[],
            &[
                ("Contacts", Kept::Saved),
                ("Call history", Kept::Refused),
                ("Messages", Kept::Saved),
                ("Calendar", Kept::Saved),
                ("Picture messages", Kept::Refused),
            ],
            &[],
        );
        let (pick, said) = transfer_scope(&s, Pick::default(), "Old");
        assert_eq!(pick.personal, [true, false, true, true]);
        assert_eq!(
            said,
            [
                "Call history could not be read from Old, so they will not move.",
                "Picture messages could not be read from Old; only those saved in an earlier backup of it can move."
            ]
        );
    }

    #[test]
    fn data_this_computer_could_not_save_does_not_move_and_says_why() {
        let s = summary(&[], &[("Contacts", Kept::NotSaved)], &[]);
        let (pick, said) = transfer_scope(&s, Pick::default(), "Old");
        assert!(!pick.personal[0]);
        assert_eq!(
            said,
            ["Contacts could not be saved on this computer, so they will not move."]
        );
    }

    #[test]
    fn picture_messages_partly_saved_move_and_say_what_is_missing() {
        let s = summary(&[], &[("Picture messages", Kept::Partly)], &[]);
        let (pick, said) = transfer_scope(&s, Pick::default(), "Old");
        assert!(pick.personal[3]);
        assert_eq!(
            said,
            [
                "Some pictures in picture messages from Old could not be saved, so those pictures will not move."
            ]
        );
    }

    #[test]
    fn a_kind_not_picked_needs_no_line() {
        let s = summary(&[], &[("Calendar", Kept::Refused)], &[]);
        let mut pick = Pick::default();
        pick.personal[2] = false;
        let (_, said) = transfer_scope(&s, pick, "Old");
        assert!(said.is_empty());
    }

    #[test]
    fn accounts_are_listed_once_and_masked() {
        let dumpsys = "Accounts: 3\n    Account {name=ann.lee@gmail.com, type=com.google}\n    Account {name=+919876543210, type=com.whatsapp}\n    Account {name=x, type=org.example.sync}\n\nAccount visibility:\n    Account {name=ann.lee@gmail.com, type=com.google}\n";
        assert_eq!(
            accounts(dumpsys),
            [
                "Google (a…@gmail.com)",
                "WhatsApp (+…)",
                "org.example.sync (x…)"
            ]
        );
        assert!(accounts("Accounts: 0\n").is_empty());
    }

    #[test]
    fn the_restores_words_become_the_transfers() {
        let said = as_transfer(
            "You stopped the restore. Restart the phone so the Gallery shows the restored photos. Restore again to retry.".into(),
        );
        assert_eq!(
            said,
            "You stopped the transfer. Restart the phone so the Gallery shows the restored photos. Transfer again to retry."
        );
    }

    /// Phone to phone with the same emulator on USB (PB_E2E_SERIAL) and on TCP
    /// (`adb connect 127.0.0.1:5555`) as the two ends. It is one phone, so this tests the flow,
    /// not files really moving between two phones: every file is already "on the other phone".
    mod on_phone {
        use super::*;
        use crate::backup::RESTORE_REPORT;
        use crate::library::saved_backups;
        use crate::phone::{AdbDevice, adb};
        use std::fs;

        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn phone_to_phone_moves_only_this_run() {
            let serial = std::env::var("PB_E2E_SERIAL").expect("PB_E2E_SERIAL");
            let tcp = "127.0.0.1:5555";
            let dest = tempfile::tempdir().unwrap();
            let dest = dest.path();
            let pick = Pick {
                files: true,
                apps: false,
                data: false,
                ..Pick::default()
            };
            let quiet = |_: Msg| {};
            // An earlier test may have unplugged the TCP end.
            let _ = adb().args(["connect", tcp]).output();
            let (from, to) = (AdbDevice::new(&serial), AdbDevice::new(tcp));
            let (run, found) =
                transfer_check((&from, "From"), (&to, "To"), dest, pick.clone(), &quiet);
            let (folder, ran) = run.expect("the first phone was backed up");
            let found = found.unwrap();
            assert!(
                found.starts_with("From is backed up.\nFiles: will copy 0 files"),
                "{found}"
            );
            assert!(
                !folder.join(RESTORE_REPORT).exists(),
                "a check writes no report"
            );
            // A file from an earlier backup of the first phone is in the folder but not in this run.
            let stale = folder.join("files/E2E/stale-from-earlier-run.txt");
            fs::write(&stale, "old").unwrap();
            let (done, _) =
                transfer_now((&to, "To"), dest, &folder, &ran, pick, true, &quiet).unwrap();
            assert!(done.starts_with("Safety backup of To saved in"), "{done}");
            // The safety backup has its own folder beside the source's.
            assert_eq!(saved_backups(dest).len(), 2);
            assert!(folder.join(RESTORE_REPORT).exists());
            assert!(
                !to.shell("ls /sdcard/E2E")
                    .unwrap_or_default()
                    .contains("stale-from-earlier-run"),
                "a file outside this run must not be restored"
            );
        }
    }
}
