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

use crate::disk::{BackupRel, BackupRoot};
use crate::job::Msg;
use crate::phone::changed::put_back_left;
use crate::phone::helper::STILL_MESSAGES_APP;
use crate::phone::{Changed, Device, Notice, is_wifi, mark_of};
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

/// Whether a restore turned on airplane mode on this phone and has not turned it off yet.
pub fn marked(marks: &Path, serial: &str) -> bool {
    mark_of(marks, serial).exists()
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
    let mark = mark_of(marks, device.serial());
    Changed::change(device, mark, device.serial(), turn_off, || {
        switch(device, true)
    })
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
    let airplane = turn_on(device, marks);
    let mut result = work();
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
    put_back_left(device, &mark_of(marks, device.serial()), turn_off)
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
}
