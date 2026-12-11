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

use crate::job::Msg;
use crate::phone::{Device, is_wifi};
use std::fs;
use std::path::{Path, PathBuf};

/// Reads airplane mode as "enabled" or "disabled"; with " enable" or " disable", switches it.
/// Android 11 and later have it; on older phones the shell prints an error instead.
const AIRPLANE: &str = "cmd connectivity airplane-mode";

/// The end of a restore's words when airplane mode could not be turned off again.
const STILL_ON: &str = "Airplane mode is still on: the phone did not answer when Phone Backup turned it off. Turn it off in the phone's quick settings, or connect the phone again and Phone Backup turns it off.";

/// Where the marks are kept: the app's own folder, or the temporary folder without one.
pub fn marks_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("Phone Backup")
        .join("airplane")
}

/// The mark of the phone with adb serial `serial` in `marks`.
fn mark_of(marks: &Path, serial: &str) -> PathBuf {
    let name: String = serial
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    marks.join(name)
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

/// Turns airplane mode off and removes the mark. False when the phone did not answer.
fn turn_off(device: &dyn Device, marks: &Path) -> bool {
    let off = switch(device, false);
    if off {
        let _ = fs::remove_file(mark_of(marks, device.serial()));
    }
    off
}

/// Turns airplane mode on when the phone is on USB, can switch it and has it off. Marked first,
/// so no way out of the job leaves it on unmarked. True when it is on.
fn turn_on(device: &dyn Device, marks: &Path) -> bool {
    if is_wifi(device.serial()) || airplane(device) != Some(false) {
        return false;
    }
    let mark = mark_of(marks, device.serial());
    let marked = fs::create_dir_all(marks).and_then(|_| fs::write(&mark, device.serial()));
    if marked.is_err() {
        return false;
    }
    if switch(device, true) {
        return true;
    }
    // Half switched or not at all: it was off before, so off is how it is left.
    turn_off(device, marks);
    false
}

/// Turns airplane mode off when dropped while still armed: a restore that panics must not leave
/// the phone offline until the next connect.
struct Airplane<'a> {
    device: &'a dyn Device,
    marks: &'a Path,
    on: bool,
}

impl Airplane<'_> {
    /// Turns it off now, if this turned it on. True when the phone would not turn it off.
    fn still_on(mut self) -> bool {
        std::mem::take(&mut self.on) && !turn_off(self.device, self.marks)
    }
}

impl Drop for Airplane<'_> {
    fn drop(&mut self) {
        if self.on {
            turn_off(self.device, self.marks);
        }
    }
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
    let airplane = Airplane {
        device,
        marks,
        on: turn_on(device, marks),
    };
    let mut result = work();
    drop(notice);
    if airplane.still_on() {
        let (Ok((text, _)) | Err(text)) = &mut result;
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(STILL_ON);
    }
    result
}

/// When a restore left airplane mode on (see `take_over`), turns it off: Some(true) when it did,
/// Some(false) when the phone did not answer, None when nothing was left on.
pub fn airplane_left_on(device: &dyn Device, marks: &Path) -> Option<bool> {
    marked(marks, device.serial()).then(|| turn_off(device, marks))
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn every_serial_gets_a_mark_name_windows_allows() {
        let marks = Path::new("m");
        assert_eq!(mark_of(marks, "R58M123"), marks.join("R58M123"));
        assert_eq!(mark_of(marks, "a:b/c\\d"), marks.join("a_b_c_d"));
    }
}
