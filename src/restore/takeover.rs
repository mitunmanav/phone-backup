//! While a restore or a transfer changes a phone, Phone Backup takes it over: the helper shows a
//! notice asking the user to leave the phone alone, and airplane mode keeps calls and messages
//! from arriving. A file saved on the phone while the restore puts one back at the same path can
//! be lost: neither `mv -n` nor a test before `mv` closes that gap on Android's shell (see the
//! fix plan, 4.3 and 4.4), so the user is asked not to use the phone instead.
//!
//! Airplane mode is used only over USB (over Wi-Fi it would cut the connection the restore runs
//! on), only where the phone's shell can switch it, and only when it was off. It is turned off
//! again however the job ends. A mark kept on this computer until then lets the next connect of
//! the phone turn it off when the job could not, such as after an unplug.

use crate::backup::mtp::shared_serial;
use crate::disk::{BackupRel, BackupRoot};
use crate::job::Msg;
use crate::phone::changed::{MarkIdentity, mark_note, parse_mark};
use crate::phone::helper::STILL_MESSAGES_APP;
use crate::phone::{Changed, Device, Notice, is_wifi, mark_of};
use std::fs;
use std::path::{Path, PathBuf};

/// Reads airplane mode as "enabled" or "disabled"; with " enable" or " disable", switches it.
/// Android 11 and later have it; on older phones the shell prints an error instead.
const AIRPLANE: &str = "cmd connectivity airplane-mode";

/// The end of a restore's words when airplane mode could not be turned off again.
const STILL_ON: &str = "Airplane mode is still on: the phone did not answer when Phone Backup turned it off. Turn it off in the phone's quick settings, or connect the phone again and Phone Backup turns it off.";

/// Where the marks are kept: in the app's state folder, which a restart keeps.
pub fn marks_dir() -> PathBuf {
    crate::disk::state_dir().at(&BackupRel::fixed("airplane"))
}

/// The mark 2.1.0 gave the phone with adb serial `serial`: every character other than an ASCII
/// letter or digit became '_'. It holds the serial, so two serials can share its name.
#[cfg(test)]
fn mark_2_1_0_of(marks: &Path, serial: &str) -> PathBuf {
    let name: String = serial
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    marks.join(name)
}

/// The marks there are for a phone with adb serial `serial`, each with the identity it records.
/// Each counts only when its first line is exactly `serial`, as every release wrote it: an older
/// name for one serial can be today's for another, and Windows ignores letter case. A mark that
/// is empty, cut off, unreadable or of another serial is left alone.
fn left_on_marks(marks: &Path, serial: &str) -> Vec<(PathBuf, MarkIdentity)> {
    let Ok(entries) = fs::read_dir(marks) else {
        return Vec::new();
    };
    entries
        .filter_map(|entry| {
            let entry = entry.ok()?;
            if !entry.file_type().ok()?.is_file() {
                return None;
            }
            let path = entry.path();
            let note = fs::read_to_string(&path).ok()?;
            let (first, identity) = parse_mark(&note)?;
            (first == serial).then_some((path, identity))
        })
        .collect()
}

/// Whether a restore turned on airplane mode on this phone and has not turned it off yet.
pub fn marked(marks: &Path, serial: &str) -> bool {
    !left_on_marks(marks, serial).is_empty()
}

/// Airplane mode from what `AIRPLANE` printed: None when the phone cannot say.
fn read_airplane(said: &str) -> Option<bool> {
    match said.trim() {
        "enabled" => Some(true),
        "disabled" => Some(false),
        _ => None,
    }
}

/// Airplane mode now, run to the end even after Stop. None when the phone cannot say.
fn airplane(device: &dyn Device) -> Option<bool> {
    read_airplane(&device.shell_to_end(AIRPLANE).ok()?)
}

/// Switches airplane mode and reads it back. True when it is now `on`.
fn switch(device: &dyn Device, on: bool) -> bool {
    let to = if on { "enable" } else { "disable" };
    let _ = device.shell_to_end(&format!("{AIRPLANE} {to}"));
    airplane(device) == Some(on)
}

/// Turns airplane mode off again, as it was before a restore turned it on. True when it is off.
fn turn_off(device: &dyn Device, _note: &str) -> bool {
    switch(device, false)
}

/// Turns airplane mode on when the phone is on USB, can switch it and has it off, until the
/// returned guard is dropped. Marked first, so no way out of the job leaves it on unmarked. None
/// when it was not turned on; a half switch is turned off at once, as it was off before.
fn turn_on<'a>(device: &'a dyn Device, marks: &Path) -> Option<Changed<'a>> {
    if is_wifi(device.serial()) || airplane(device) != Some(false) {
        return None;
    }
    let id = device.id();
    let android_id = device.android_id();
    // The tag is asked for only when Android's ID cannot tell phones with one serial apart.
    let tag = if android_id.is_none() {
        device.tag().ok().flatten()
    } else {
        None
    };
    if (shared_serial(device.serial()) || shared_serial(&id))
        && android_id.is_none()
        && tag.is_none()
    {
        return None;
    }
    // True when the mark there is missing, empty, or this phone's own; false for another
    // phone's; Err when it cannot be read.
    let free_at = |path: &Path| match fs::read_to_string(path) {
        Ok(text) if text.is_empty() => Ok(true),
        Ok(text) => match parse_mark(&text) {
            Some((first, identity)) => Ok(first == device.serial()
                && identity.matches_values(Some(&id), android_id.as_deref(), tag.as_deref())),
            None => Err(()),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(true),
        Err(_) => Err(()),
    };
    let primary = mark_of(marks, device.serial());
    let mark = match free_at(&primary) {
        Ok(true) => primary,
        Ok(false) => {
            // Another phone's, still waiting for it: leave it and use this phone's own name.
            let suffix = android_id
                .as_deref()
                .map(|a| format!("android_id {a}"))
                .or_else(|| tag.as_deref().map(|t| format!("tag {t}")))?;
            let secondary = mark_of(marks, &format!("{} {suffix}", device.serial()));
            match free_at(&secondary) {
                Ok(true) => secondary,
                _ => return None,
            }
        }
        Err(()) => return None,
    };
    let note = mark_note(device.serial(), &id, android_id.as_deref(), tag.as_deref());
    Changed::change(device, mark, &note, turn_off, || switch(device, true))
}

/// Runs `work`, a restore (or, with `transfer`, a transfer) that changes the phone, with the phone
/// taken over: the helper's notice on its screen and airplane mode on, where each can be. Neither
/// stops the restore when the phone will not have it. Airplane mode is turned off again at the
/// end; when the phone does not answer then, the words say so and the mark stays in `marks`.
pub fn take_over(
    device: &dyn Device,
    marks: &Path,
    transfer: bool,
    report: &dyn Fn(Msg),
    work: impl FnOnce() -> Result<(String, usize), String>,
) -> Result<(String, usize), String> {
    let say = |s: &str| report(Msg::Status(s.into()));
    let notice = device.notice(transfer, &say).ok();
    let _refresh = crate::job::RefreshPhone(device);
    let airplane = turn_on(device, marks);
    let mut result = work();
    // Another phone is connected in this one's place: nothing is put back or cleaned up on it,
    // and the airplane-mode mark stays for the right phone. The guards skip their writes too.
    if !crate::job::same_phone_now(device) {
        if crate::job::other_phone(device.serial()) {
            return Err(crate::job::JobError::AnotherPhone.to_string());
        }
        // The phone could not be confirmed: leave it alone for real. Drop would re-read, may
        // succeed, and write; disarm so the mark stays and a later connect puts airplane mode
        // back. The notice would write on drop too.
        if let Some(notice) = notice {
            notice.leave();
        }
        if let Some(guard) = airplane {
            guard.leave();
            let (Ok((text, _)) | Err(text)) = &mut result;
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(STILL_ON);
        }
        return result;
    }
    let note = notice.and_then(Notice::remove).filter(|note| {
        let (Ok((text, _)) | Err(text)) = &result;
        !said_already(text, note)
    });
    let mut add = |line: &str| {
        let (Ok((text, _)) | Err(text)) = &mut result;
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(line);
    };
    if let Some(note) = note {
        add(&note);
    }
    if airplane.is_some_and(|on| !on.put_back()) {
        add(STILL_ON);
    }
    result
}

/// Whether the restore's `words` already say what the notice's `note` says: a restore that could
/// not hand the messages app back says so itself, naming the app to choose.
fn said_already(words: &str, note: &str) -> bool {
    note == STILL_MESSAGES_APP && words.contains("is still the messages app")
}

/// When a restore left airplane mode on (see `take_over`), turns it off: Some(true) when it did,
/// Some(false) when the phone did not answer, None when nothing was left on.
pub fn airplane_left_on(device: &dyn Device, marks: &Path) -> Option<bool> {
    let left: Vec<PathBuf> = left_on_marks(marks, device.serial())
        .into_iter()
        .filter(|(_, identity)| identity.matches(device))
        .map(|(mark, _)| mark)
        .collect();
    if left.is_empty() {
        return None;
    }
    let off = switch(device, false);
    if off {
        for mark in &left {
            let _ = fs::remove_file(mark);
        }
    }
    Some(off)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_messages_app_note_is_said_once() {
        let handed_back = "Contacts: added 4 of 4.";
        let not_handed_back = "Phone Backup Helper is still the messages app on Pixel, so it stays there. In Settings, under Default apps, choose Messages again; then you can uninstall Phone Backup Helper.";
        assert!(!said_already(handed_back, STILL_MESSAGES_APP));
        assert!(said_already(not_handed_back, STILL_MESSAGES_APP));
        assert!(!said_already(not_handed_back, "something else"));
    }

    #[test]
    fn airplane_and_stay_awake_marks_share_the_app_state_folder() {
        let state = crate::disk::state_dir();
        assert_eq!(marks_dir().parent(), Some(state.as_path()));
        assert!(marks_dir().ends_with("airplane"));
        assert_eq!(crate::phone::awake_marks().parent(), Some(state.as_path()));
    }

    #[test]
    fn only_a_clear_answer_reads_as_airplane_mode() {
        assert_eq!(read_airplane("enabled\r\n"), Some(true));
        assert_eq!(read_airplane("disabled\n"), Some(false));
        for unclear in [
            "",
            "Unknown command: airplane-mode",
            "cmd: Can't find service",
        ] {
            assert_eq!(read_airplane(unclear), None, "{unclear}");
        }
    }

    #[test]
    fn a_phone_with_a_serial_windows_keeps_for_a_device_is_marked() {
        let marks = tempfile::tempdir().unwrap();
        let mark = mark_of(marks.path(), "NUL");
        std::fs::write(&mark, "NUL").unwrap();
        assert!(marked(marks.path(), "NUL"));
        assert!(!marked(marks.path(), "nul_"));
    }

    /// A phone with airplane mode, which answers or does not, and counts the times it was
    /// switched off.
    struct Plane {
        serial: &'static str,
        on: std::sync::atomic::AtomicBool,
        answers: std::sync::atomic::AtomicBool,
        off_switches: std::sync::atomic::AtomicUsize,
    }

    impl Plane {
        fn new(serial: &'static str, on: bool) -> Self {
            use std::sync::atomic::AtomicBool;
            Plane {
                serial,
                on: AtomicBool::new(on),
                answers: AtomicBool::new(true),
                off_switches: std::sync::atomic::AtomicUsize::new(0),
            }
        }

        fn is_on(&self) -> bool {
            self.on.load(std::sync::atomic::Ordering::Relaxed)
        }

        fn off_switches(&self) -> usize {
            self.off_switches.load(std::sync::atomic::Ordering::Relaxed)
        }
    }

    impl Device for Plane {
        fn serial(&self) -> &str {
            self.serial
        }

        fn id(&self) -> String {
            self.serial.into()
        }

        fn shell(&self, line: &str) -> Result<String, String> {
            use std::sync::atomic::Ordering;
            if !self.answers.load(Ordering::Relaxed) {
                return Err("the phone is gone".into());
            }
            let Some(rest) = line.strip_prefix(AIRPLANE) else {
                return Ok(String::new());
            };
            let on = self.on.load(Ordering::Relaxed);
            match rest.trim() {
                "" => Ok(if on { "enabled" } else { "disabled" }.into()),
                "enable" => {
                    self.on.store(true, Ordering::Relaxed);
                    Ok(String::new())
                }
                "disable" => {
                    self.on.store(false, Ordering::Relaxed);
                    self.off_switches.fetch_add(1, Ordering::Relaxed);
                    Ok(String::new())
                }
                _ => Ok("Unknown command: airplane-mode\n".into()),
            }
        }

        fn shell_to_end(&self, line: &str) -> Result<String, String> {
            self.shell(line)
        }

        fn pull(&self, _: &[&str], _: &Path) {}

        fn push(&self, _: &[PathBuf], _: &str) -> Result<(), String> {
            Err("not in this test".into())
        }

        fn install(&self, _: &[PathBuf]) -> Result<(), String> {
            Err("not in this test".into())
        }

        fn connected(&self) -> bool {
            self.answers.load(std::sync::atomic::Ordering::Relaxed)
        }

        fn notice(&self, _: bool, _: &dyn Fn(&str)) -> Result<Notice, String> {
            Err("not in this test".into())
        }
    }

    #[test]
    fn a_2_1_0_mark_is_found_for_a_serial_with_a_dash() {
        let marks = tempfile::tempdir().unwrap();
        let old = marks.path().join("a_b");
        std::fs::write(&old, "a-b").unwrap();
        let other = mark_of(marks.path(), "R58M123");
        std::fs::write(&other, "R58M123").unwrap();
        let phone = Plane::new("a-b", true);

        assert!(marked(marks.path(), "a-b"));
        assert_eq!(airplane_left_on(&phone, marks.path()), Some(true));

        assert_eq!(phone.off_switches(), 1);
        assert!(!phone.is_on());
        assert!(!old.exists());
        assert!(other.exists(), "only this phone's mark goes");
    }

    #[test]
    fn a_2_1_0_mark_is_found_for_a_serial_with_an_underscore() {
        let marks = tempfile::tempdir().unwrap();
        let old = marks.path().join("a_b");
        std::fs::write(&old, "a_b").unwrap();
        let phone = Plane::new("a_b", true);

        assert!(marked(marks.path(), "a_b"));
        assert_eq!(airplane_left_on(&phone, marks.path()), Some(true));

        assert_eq!(phone.off_switches(), 1);
        assert!(!phone.is_on());
        assert!(!old.exists());
        assert!(!mark_of(marks.path(), "a_b").exists());
    }

    #[test]
    fn a_serial_of_letters_and_digits_only_uses_one_mark() {
        let marks = tempfile::tempdir().unwrap();
        let mark = mark_of(marks.path(), "R58M123");
        std::fs::write(&mark, "R58M123").unwrap();
        let phone = Plane::new("R58M123", true);

        assert!(marked(marks.path(), "R58M123"));
        assert_eq!(airplane_left_on(&phone, marks.path()), Some(true));

        assert_eq!(phone.off_switches(), 1);
        assert!(!phone.is_on());
        assert!(!mark.exists());
    }

    #[test]
    fn a_mark_of_another_serial_with_the_same_2_1_0_name_is_left_alone() {
        let marks = tempfile::tempdir().unwrap();
        let old = marks.path().join("a_b");
        std::fs::write(&old, "a_b").unwrap();
        let dash = Plane::new("a-b", true);

        assert!(!marked(marks.path(), "a-b"));
        assert_eq!(airplane_left_on(&dash, marks.path()), None);
        assert_eq!(dash.off_switches(), 0);
        assert!(dash.is_on());
        assert_eq!(std::fs::read_to_string(&old).unwrap(), "a_b");

        std::fs::write(&old, "a-b").unwrap();
        let underscore = Plane::new("a_b", true);
        assert!(!marked(marks.path(), "a_b"));
        assert_eq!(airplane_left_on(&underscore, marks.path()), None);
        assert_eq!(underscore.off_switches(), 0);
        assert!(underscore.is_on());
        assert_eq!(std::fs::read_to_string(&old).unwrap(), "a-b");
    }

    #[test]
    fn an_empty_cut_off_unreadable_or_other_serials_mark_changes_nothing() {
        for content in [b"".as_slice(), b"a-", &[0xff, 0xfe], b"a_b"] {
            let marks = tempfile::tempdir().unwrap();
            let old = marks.path().join("a_b");
            std::fs::write(&old, content).unwrap();
            let phone = Plane::new("a-b", true);

            assert!(!marked(marks.path(), "a-b"), "{content:?}");
            assert_eq!(airplane_left_on(&phone, marks.path()), None, "{content:?}");
            assert_eq!(phone.off_switches(), 0, "{content:?}");
            assert!(phone.is_on(), "{content:?}");
            assert_eq!(std::fs::read(&old).unwrap(), content, "{content:?}");
        }
    }

    #[test]
    fn another_phones_mark_at_todays_name_is_left_alone() {
        let marks = tempfile::tempdir().unwrap();
        // 2.1.0's name for "a-5Fb" is today's for "a_b".
        let mark = mark_2_1_0_of(marks.path(), "a-5Fb");
        assert_eq!(mark, mark_of(marks.path(), "a_b"));
        std::fs::write(&mark, "a-5Fb").unwrap();
        let other = Plane::new("a_b", true);

        assert!(!marked(marks.path(), "a_b"));
        assert_eq!(airplane_left_on(&other, marks.path()), None);

        assert!(other.is_on(), "its user turned airplane mode on");
        assert!(mark.exists());
        let phone = Plane::new("a-5Fb", true);
        assert_eq!(airplane_left_on(&phone, marks.path()), Some(true));
        assert!(!phone.is_on() && !mark.exists());
    }

    #[test]
    fn a_restore_never_takes_the_mark_of_another_phone() {
        let marks = tempfile::tempdir().unwrap();
        let mark = mark_2_1_0_of(marks.path(), "a-5Fb");
        std::fs::write(&mark, "a-5Fb").unwrap();
        let phone = Plane::new("a_b", false);

        let done = take_over(&phone, marks.path(), false, &|_| {}, || {
            assert!(!phone.is_on(), "it could not be marked");
            Ok(("done".into(), 0))
        });

        assert_eq!(done, Ok(("done".into(), 0)));
        assert_eq!(std::fs::read_to_string(&mark).unwrap(), "a-5Fb");

        // One cut off names no phone: it is written over.
        std::fs::write(&mark, "").unwrap();
        take_over(&phone, marks.path(), false, &|_| {}, || {
            assert!(phone.is_on());
            Ok(("done".into(), 0))
        })
        .unwrap();
        assert!(!phone.is_on() && !mark.exists());
    }

    #[test]
    fn a_mark_at_todays_name_that_cannot_be_read_changes_nothing() {
        let marks = tempfile::tempdir().unwrap();
        std::fs::create_dir(mark_of(marks.path(), "a-b")).unwrap();
        let phone = Plane::new("a-b", true);

        assert_eq!(airplane_left_on(&phone, marks.path()), None);

        assert!(phone.is_on());
    }

    #[test]
    fn both_marks_are_cleared_with_one_switch() {
        let marks = tempfile::tempdir().unwrap();
        let new = mark_of(marks.path(), "a-b");
        let old = marks.path().join("a_b");
        std::fs::write(&new, "a-b").unwrap();
        std::fs::write(&old, "a-b").unwrap();
        let phone = Plane::new("a-b", true);

        assert!(marked(marks.path(), "a-b"));
        assert_eq!(airplane_left_on(&phone, marks.path()), Some(true));

        assert_eq!(phone.off_switches(), 1);
        assert!(!phone.is_on());
        assert!(!new.exists());
        assert!(!old.exists());
    }

    #[test]
    fn a_phone_that_does_not_answer_keeps_both_marks() {
        let marks = tempfile::tempdir().unwrap();
        let new = mark_of(marks.path(), "a-b");
        let old = marks.path().join("a_b");
        std::fs::write(&new, "a-b").unwrap();
        std::fs::write(&old, "a-b").unwrap();
        let phone = Plane::new("a-b", true);
        phone
            .answers
            .store(false, std::sync::atomic::Ordering::Relaxed);

        assert_eq!(airplane_left_on(&phone, marks.path()), Some(false));
        assert!(
            new.exists() && old.exists(),
            "both marks stay while the phone does not answer"
        );
        assert!(phone.is_on());

        phone
            .answers
            .store(true, std::sync::atomic::Ordering::Relaxed);
        assert_eq!(airplane_left_on(&phone, marks.path()), Some(true));
        assert_eq!(phone.off_switches(), 1);
        assert!(!phone.is_on());
        assert!(!new.exists() && !old.exists());
    }

    #[test]
    fn take_over_still_marks_with_todays_name_and_turns_airplane_mode_off() {
        let marks = tempfile::tempdir().unwrap();
        let phone = Plane::new("a-b", false);

        let result = take_over(&phone, marks.path(), false, &|_| {}, || {
            assert!(marked(marks.path(), "a-b"));
            assert!(mark_of(marks.path(), "a-b").exists());
            assert!(!marks.path().join("a_b").exists());
            assert!(phone.is_on());
            Ok(("done".into(), 0))
        });

        assert_eq!(result, Ok(("done".into(), 0)));
        assert_eq!(phone.off_switches(), 1);
        assert!(!phone.is_on());
        assert!(!mark_of(marks.path(), "a-b").exists());
    }

    /// A phone with airplane mode whose identity a test can swap.
    struct SwapPlane {
        serial: String,
        id: std::sync::Mutex<String>,
        android_id: std::sync::Mutex<Option<String>>,
        tag: std::sync::Mutex<Option<String>>,
        tag_fails: std::sync::atomic::AtomicBool,
        tag_fail_once: std::sync::atomic::AtomicBool,
        on: std::sync::atomic::AtomicBool,
        off_switches: std::sync::atomic::AtomicUsize,
    }

    impl SwapPlane {
        fn new() -> Self {
            Self {
                serial: "adb-a".into(),
                id: std::sync::Mutex::new("PHONEA".into()),
                android_id: std::sync::Mutex::new(Some("aaa111".into())),
                tag: std::sync::Mutex::new(Some("tag-a".into())),
                tag_fails: std::sync::atomic::AtomicBool::new(false),
                tag_fail_once: std::sync::atomic::AtomicBool::new(false),
                on: std::sync::atomic::AtomicBool::new(false),
                off_switches: std::sync::atomic::AtomicUsize::new(0),
            }
        }

        fn swap(&self) {
            *self.android_id.lock().unwrap() = Some("bbb222".into());
            *self.tag.lock().unwrap() = Some("tag-b".into());
        }

        fn identify(&self, id: &str, android_id: Option<&str>, tag: Option<&str>) {
            *self.id.lock().unwrap() = id.into();
            *self.android_id.lock().unwrap() = android_id.map(String::from);
            *self.tag.lock().unwrap() = tag.map(String::from);
        }

        fn with_serial(serial: &str) -> Self {
            let mut phone = Self::new();
            phone.serial = serial.into();
            phone
        }
    }

    impl Device for SwapPlane {
        fn serial(&self) -> &str {
            &self.serial
        }
        fn id(&self) -> String {
            self.id.lock().unwrap().clone()
        }
        fn android_id(&self) -> Option<String> {
            self.android_id.lock().unwrap().clone()
        }
        fn tag(&self) -> Result<Option<String>, String> {
            if self.tag_fails.load(std::sync::atomic::Ordering::Relaxed) {
                return Err("no answer".into());
            }
            if self
                .tag_fail_once
                .swap(false, std::sync::atomic::Ordering::Relaxed)
            {
                return Err("no answer".into());
            }
            Ok(self.tag.lock().unwrap().clone())
        }
        fn shell(&self, line: &str) -> Result<String, String> {
            let Some(rest) = line.strip_prefix(AIRPLANE) else {
                return Ok(String::new());
            };
            let on = self.on.load(std::sync::atomic::Ordering::Relaxed);
            match rest.trim() {
                "" => Ok(if on { "enabled" } else { "disabled" }.into()),
                "enable" => {
                    self.on.store(true, std::sync::atomic::Ordering::Relaxed);
                    Ok(String::new())
                }
                "disable" => {
                    self.on.store(false, std::sync::atomic::Ordering::Relaxed);
                    self.off_switches
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    Ok(String::new())
                }
                _ => Ok("Unknown command: airplane-mode\n".into()),
            }
        }
        fn shell_to_end(&self, line: &str) -> Result<String, String> {
            self.shell(line)
        }
        fn pull(&self, _: &[&str], _: &Path) {}
        fn push(&self, _: &[PathBuf], _: &str) -> Result<(), String> {
            Err("not in this test".into())
        }
        fn install(&self, _: &[PathBuf]) -> Result<(), String> {
            Err("not in this test".into())
        }
        fn connected(&self) -> bool {
            true
        }
    }

    #[test]
    fn take_over_after_pause_swap_and_stop_leaves_the_new_phone_alone() {
        let marks = tempfile::tempdir().unwrap();
        let phone = SwapPlane::new();
        let cancel = crate::job::Cancel::new();
        let _job = cancel.enter();
        crate::job::watch_phone(&phone);
        let result = take_over(&phone, marks.path(), false, &|_| {}, || {
            cancel.pause(true);
            phone.swap();
            cancel.stop();
            Ok(("done".into(), 0))
        });
        assert_eq!(result, Err(crate::job::JobError::AnotherPhone.to_string()));
        assert_eq!(
            phone
                .off_switches
                .load(std::sync::atomic::Ordering::Relaxed),
            0
        );
        assert!(phone.on.load(std::sync::atomic::Ordering::Relaxed));
        assert!(mark_of(marks.path(), "adb-a").exists());
    }

    #[test]
    fn take_over_when_the_phone_cannot_be_confirmed_still_says_airplane_mode_is_on() {
        let marks = tempfile::tempdir().unwrap();
        let phone = SwapPlane::new();
        let cancel = crate::job::Cancel::new();
        let _job = cancel.enter();
        crate::job::watch_phone(&phone);
        let result = take_over(&phone, marks.path(), false, &|_| {}, || {
            cancel.pause(true);
            phone
                .tag_fails
                .store(true, std::sync::atomic::Ordering::Relaxed);
            cancel.stop();
            Ok(("done".into(), 0))
        });
        let said = result.expect("cleanup still reports the restore");
        assert!(said.0.contains(STILL_ON), "{}", said.0);
        assert_eq!(
            phone
                .off_switches
                .load(std::sync::atomic::Ordering::Relaxed),
            0
        );
        assert!(phone.on.load(std::sync::atomic::Ordering::Relaxed));
        assert!(mark_of(marks.path(), "adb-a").exists());
    }

    #[test]
    fn take_over_when_the_phone_answers_again_on_drop_still_leaves_airplane_mode_on() {
        let marks = tempfile::tempdir().unwrap();
        let phone = SwapPlane::new();
        let cancel = crate::job::Cancel::new();
        let _job = cancel.enter();
        crate::job::watch_phone(&phone);
        let result = take_over(&phone, marks.path(), false, &|_| {}, || {
            cancel.pause(true);
            phone
                .tag_fail_once
                .store(true, std::sync::atomic::Ordering::Relaxed);
            cancel.stop();
            Ok(("done".into(), 0))
        });
        let said = result.expect("cleanup still reports the restore");
        assert!(said.0.contains(STILL_ON), "{}", said.0);
        assert_eq!(
            phone
                .off_switches
                .load(std::sync::atomic::Ordering::Relaxed),
            0
        );
        assert!(phone.on.load(std::sync::atomic::Ordering::Relaxed));
        assert!(mark_of(marks.path(), "adb-a").exists());
    }

    #[test]
    fn take_over_after_pause_and_stop_on_the_same_phone_still_turns_airplane_mode_off() {
        let marks = tempfile::tempdir().unwrap();
        let phone = SwapPlane::new();
        let cancel = crate::job::Cancel::new();
        let _job = cancel.enter();
        crate::job::watch_phone(&phone);
        let result = take_over(&phone, marks.path(), false, &|_| {}, || {
            cancel.pause(true);
            cancel.stop();
            Ok(("done".into(), 0))
        });
        assert_eq!(result, Ok(("done".into(), 0)));
        assert_eq!(
            phone
                .off_switches
                .load(std::sync::atomic::Ordering::Relaxed),
            1
        );
        assert!(!phone.on.load(std::sync::atomic::Ordering::Relaxed));
        assert!(!mark_of(marks.path(), "adb-a").exists());
    }

    #[test]
    fn a_replacement_phone_with_the_same_serial_does_not_clear_the_mark() {
        let marks = tempfile::tempdir().unwrap();
        let original = SwapPlane::new();
        let guard = turn_on(&original, marks.path()).unwrap();
        guard.leave();
        let mark = mark_of(marks.path(), "adb-a");
        assert!(mark.exists());
        assert!(original.on.load(std::sync::atomic::Ordering::Relaxed));

        let replacement = SwapPlane::new();
        replacement.identify("PHONEB", Some("bbb222"), Some("tag-b"));
        replacement
            .on
            .store(true, std::sync::atomic::Ordering::Relaxed);
        assert_eq!(airplane_left_on(&replacement, marks.path()), None);
        assert_eq!(
            replacement
                .off_switches
                .load(std::sync::atomic::Ordering::Relaxed),
            0
        );
        assert!(replacement.on.load(std::sync::atomic::Ordering::Relaxed));
        assert!(mark.exists());

        assert_eq!(airplane_left_on(&original, marks.path()), Some(true));
        assert!(!original.on.load(std::sync::atomic::Ordering::Relaxed));
        assert!(!mark.exists());
    }

    #[test]
    fn another_phone_at_the_same_serial_does_not_write_over_a_mark() {
        use std::sync::atomic::Ordering::Relaxed;
        let marks = tempfile::tempdir().unwrap();
        let original = SwapPlane::new();
        let guard = turn_on(&original, marks.path()).unwrap();
        guard.leave();
        let mark = mark_of(marks.path(), "adb-a");
        let before = std::fs::read_to_string(&mark).unwrap();

        let replacement = SwapPlane::new();
        replacement.identify("PHONEB", Some("bbb222"), Some("tag-b"));
        let guard = turn_on(&replacement, marks.path()).unwrap();
        assert!(replacement.on.load(Relaxed));
        assert_eq!(std::fs::read_to_string(&mark).unwrap(), before);
        let secondary = mark_of(marks.path(), "adb-a android_id bbb222");
        assert!(secondary.exists());
        guard.leave();

        assert_eq!(airplane_left_on(&replacement, marks.path()), Some(true));
        assert!(!replacement.on.load(Relaxed));
        assert!(!secondary.exists());
        assert_eq!(std::fs::read_to_string(&mark).unwrap(), before);

        assert_eq!(airplane_left_on(&original, marks.path()), Some(true));
        assert!(!original.on.load(Relaxed));
        assert!(!mark.exists());
    }

    #[test]
    fn another_phone_at_a_taken_secondary_mark_is_not_served() {
        use std::sync::atomic::Ordering::Relaxed;
        let marks = tempfile::tempdir().unwrap();
        let original = SwapPlane::new();
        let guard = turn_on(&original, marks.path()).unwrap();
        guard.leave();
        let other = SwapPlane::new();
        other.identify("PHONEB", Some("bbb222"), Some("tag-b"));
        let guard = turn_on(&other, marks.path()).unwrap();
        guard.leave();
        let secondary = mark_of(marks.path(), "adb-a android_id bbb222");
        let before = std::fs::read_to_string(&secondary).unwrap();

        let third = SwapPlane::new();
        third.identify("PHONEC", Some("bbb222"), Some("tag-b"));
        assert!(turn_on(&third, marks.path()).is_none());
        assert!(!third.on.load(Relaxed));
        assert_eq!(std::fs::read_to_string(&secondary).unwrap(), before);
    }

    #[test]
    fn airplane_mode_uses_a_tag_only_when_android_id_is_missing() {
        use std::sync::atomic::Ordering::Relaxed;
        let marks = tempfile::tempdir().unwrap();
        let original = SwapPlane::with_serial("0123456789abcdef");
        original.identify("0123456789abcdef", None, Some("tag-a"));
        let guard = turn_on(&original, marks.path()).unwrap();
        guard.leave();
        let mark = mark_of(marks.path(), "0123456789abcdef");
        let note = std::fs::read_to_string(&mark).unwrap();
        assert!(note.contains("\ntag=tag-a"), "{note}");
        assert!(!note.contains("android_id="), "{note}");

        let other = SwapPlane::with_serial("0123456789abcdef");
        other.identify("0123456789abcdef", None, Some("tag-b"));
        other.on.store(true, Relaxed);
        assert_eq!(airplane_left_on(&other, marks.path()), None);
        assert_eq!(
            other
                .off_switches
                .load(std::sync::atomic::Ordering::Relaxed),
            0
        );
        assert!(other.on.load(Relaxed));
        assert!(mark.exists());

        other.on.store(false, Relaxed);
        let guard = turn_on(&other, marks.path()).unwrap();
        assert!(other.on.load(Relaxed));
        let secondary = mark_of(marks.path(), "0123456789abcdef tag tag-b");
        assert!(secondary.exists());
        guard.leave();
        assert_eq!(airplane_left_on(&other, marks.path()), Some(true));
        assert!(!secondary.exists());
        assert!(mark.exists());
    }

    #[test]
    fn a_deleted_tag_with_android_id_still_recovers_airplane_mode() {
        use std::sync::atomic::Ordering::Relaxed;
        let marks = tempfile::tempdir().unwrap();
        let original = SwapPlane::with_serial("0123456789abcdef");
        original.identify("0123456789abcdef", Some("aaa111"), Some("tag-a"));
        let guard = turn_on(&original, marks.path()).unwrap();
        guard.leave();
        let mark = mark_of(marks.path(), "0123456789abcdef");
        let note = std::fs::read_to_string(&mark).unwrap();
        assert!(note.contains("android_id=aaa111"), "{note}");
        assert!(!note.contains("tag="), "{note}");

        let reset = SwapPlane::with_serial("0123456789abcdef");
        reset.identify("0123456789abcdef", Some("bbb222"), None);
        reset.on.store(true, Relaxed);
        assert_eq!(airplane_left_on(&reset, marks.path()), None);
        assert_eq!(
            reset
                .off_switches
                .load(std::sync::atomic::Ordering::Relaxed),
            0
        );
        assert!(reset.on.load(Relaxed));
        assert!(mark.exists());

        *original.tag.lock().unwrap() = None;
        assert_eq!(airplane_left_on(&original, marks.path()), Some(true));
        assert!(!original.on.load(Relaxed));
        assert!(!mark.exists());
    }

    #[test]
    fn two_phones_with_a_shared_serial_keep_their_own_marks() {
        let marks = tempfile::tempdir().unwrap();
        let phone_a = SwapPlane::with_serial("0123456789abcdef");
        phone_a.identify("0123456789abcdef", Some("aaa111"), None);
        let guard = turn_on(&phone_a, marks.path()).unwrap();
        guard.leave();
        let mark = mark_of(marks.path(), "0123456789abcdef");
        assert!(mark.exists());

        let phone_b = SwapPlane::with_serial("0123456789abcdef");
        phone_b.identify("0123456789abcdef", Some("bbb222"), None);
        phone_b.on.store(true, std::sync::atomic::Ordering::Relaxed);
        assert_eq!(airplane_left_on(&phone_b, marks.path()), None);
        assert_eq!(
            phone_b
                .off_switches
                .load(std::sync::atomic::Ordering::Relaxed),
            0
        );
        assert!(phone_b.on.load(std::sync::atomic::Ordering::Relaxed));
        assert!(mark.exists());

        assert_eq!(airplane_left_on(&phone_a, marks.path()), Some(true));
        assert!(!phone_a.on.load(std::sync::atomic::Ordering::Relaxed));
        assert!(!mark.exists());
    }

    #[test]
    fn a_shared_serial_phone_with_nothing_to_tell_it_apart_gets_no_airplane_mode() {
        let marks = tempfile::tempdir().unwrap();
        let phone = SwapPlane::with_serial("0123456789abcdef");
        phone.identify("PHONEA", None, None);
        assert!(turn_on(&phone, marks.path()).is_none());
        assert!(!phone.on.load(std::sync::atomic::Ordering::Relaxed));
        assert!(!mark_of(marks.path(), "0123456789abcdef").exists());
    }

    #[test]
    fn an_old_one_line_mark_for_a_shared_serial_still_turns_airplane_mode_off() {
        let marks = tempfile::tempdir().unwrap();
        let mark = mark_of(marks.path(), "0123456789abcdef");
        std::fs::write(&mark, "0123456789abcdef").unwrap();
        let phone = SwapPlane::with_serial("0123456789abcdef");
        phone.identify("0123456789abcdef", Some("aaa111"), None);
        phone.on.store(true, std::sync::atomic::Ordering::Relaxed);
        assert!(marked(marks.path(), "0123456789abcdef"));
        assert_eq!(airplane_left_on(&phone, marks.path()), Some(true));
        assert_eq!(
            phone
                .off_switches
                .load(std::sync::atomic::Ordering::Relaxed),
            1
        );
        assert!(!phone.on.load(std::sync::atomic::Ordering::Relaxed));
        assert!(!mark.exists());
    }

    #[test]
    fn a_corrupted_multi_line_mark_changes_nothing() {
        let marks = tempfile::tempdir().unwrap();
        let mark = mark_of(marks.path(), "adb-a");
        let content = "adb-a\nid=PHONEA\ngarbage";
        std::fs::write(&mark, content).unwrap();
        let phone = SwapPlane::new();
        phone.on.store(true, std::sync::atomic::Ordering::Relaxed);
        assert!(!marked(marks.path(), "adb-a"));
        assert_eq!(airplane_left_on(&phone, marks.path()), None);
        assert_eq!(
            phone
                .off_switches
                .load(std::sync::atomic::Ordering::Relaxed),
            0
        );
        assert!(phone.on.load(std::sync::atomic::Ordering::Relaxed));
        assert_eq!(std::fs::read_to_string(&mark).unwrap(), content);
    }
}
