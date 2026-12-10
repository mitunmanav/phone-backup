//! While a job reads or changes a phone over USB debugging, the phone is kept awake: a phone that
//! goes to sleep can stall the job. "Stay awake while charging" (Developer options) is turned on
//! for the job and put back after it. The value from before is kept on this computer until then,
//! so the next connect of the phone puts it back when the job could not, such as after a crash or
//! an unplug. Over File transfer the app cannot change the setting.

use super::Device;
use std::fs;
use std::path::{Path, PathBuf};

/// The setting, as `settings get`, `put` and `delete` name it.
const SETTING: &str = "global stay_on_while_plugged_in";

/// Awake on every charger: a mains plug, USB and wireless (Android's `BATTERY_PLUGGED_AC`,
/// `_USB` and `_WIRELESS`: 1, 2 and 4).
const EVERY_CHARGER: u8 = 7;

/// Where the marks are kept: the app's own folder, or the temporary folder without one.
pub fn awake_marks() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("Phone Backup")
        .join("awake")
}

/// The mark of the phone with adb serial `serial` in `marks`.
fn mark_of(marks: &Path, serial: &str) -> PathBuf {
    let name: String = serial
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    marks.join(name)
}

/// Whether a job changed the setting on this phone and has not put it back yet.
pub fn awake_marked(marks: &Path, serial: &str) -> bool {
    mark_of(marks, serial).exists()
}

/// The setting from what `settings get` printed: Some(None) when it is not set, None when the
/// phone cannot say.
fn read(said: &str) -> Option<Option<u8>> {
    match said.trim() {
        "null" => Some(None),
        value => value.parse().ok().map(Some),
    }
}

/// The setting now, read to the end even after Stop. None when the phone cannot say.
fn get(device: &dyn Device) -> Option<Option<u8>> {
    read(
        &device
            .shell_to_end(&format!("settings get {SETTING}"))
            .ok()?,
    )
}

/// Sets the setting to `value` (None: not set) and reads it back. True when it now is.
fn set(device: &dyn Device, value: Option<u8>) -> bool {
    let line = match value {
        Some(v) => format!("settings put {SETTING} {v}"),
        None => format!("settings delete {SETTING}"),
    };
    let _ = device.shell_to_end(&line);
    get(device) == Some(value)
}

/// Puts the setting back to `before` and removes the mark. False when the phone did not answer.
fn put_back(device: &dyn Device, marks: &Path, before: Option<u8>) -> bool {
    let back = set(device, before);
    if back {
        let _ = fs::remove_file(mark_of(marks, device.serial()));
    }
    back
}

/// Keeps the phone awake on any charger until dropped, then puts the setting back.
pub struct Awake<'a> {
    device: &'a dyn Device,
    marks: PathBuf,
    before: Option<u8>,
}

impl Drop for Awake<'_> {
    fn drop(&mut self) {
        put_back(self.device, &self.marks, self.before);
    }
}

/// Turns on "stay awake while charging" for a job, keeping the chargers the user had picked.
/// Marked first, so no way out of the job leaves it changed unmarked. None, with nothing
/// changed, when the phone cannot say what the setting is or the mark cannot be saved.
pub fn stay_awake<'a>(device: &'a dyn Device, marks: &Path) -> Option<Awake<'a>> {
    let now = get(device)?;
    let mark = mark_of(marks, device.serial());
    // A mark left by a crash or an unplug holds the value from before that job.
    let before = match fs::read_to_string(&mark).ok().and_then(|s| read(&s)) {
        Some(before) => before,
        None => {
            let text = now.map_or("null".into(), |v| v.to_string());
            fs::create_dir_all(marks)
                .and_then(|_| fs::write(&mark, text))
                .ok()?;
            now
        }
    };
    set(device, Some(before.unwrap_or(0) | EVERY_CHARGER));
    Some(Awake {
        device,
        marks: marks.to_path_buf(),
        before,
    })
}

/// When a job left the setting changed (see `stay_awake`), puts it back: Some(true) when it did,
/// Some(false) when the phone did not answer, None when nothing was left changed.
pub fn awake_left_on(device: &dyn Device, marks: &Path) -> Option<bool> {
    let before = read(&fs::read_to_string(mark_of(marks, device.serial())).ok()?)?;
    Some(put_back(device, marks, before))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_number_or_not_set_reads_as_the_setting() {
        assert_eq!(read("7\r\n"), Some(Some(7)));
        assert_eq!(read("null\n"), Some(None));
        for unclear in ["", "Bad argument", "-1", "999"] {
            assert_eq!(read(unclear), None, "{unclear}");
        }
    }

    #[test]
    fn every_serial_gets_a_mark_name_windows_allows() {
        let marks = Path::new("m");
        assert_eq!(
            mark_of(marks, "192.168.1.20:5555"),
            marks.join("192_168_1_20_5555")
        );
    }
}
