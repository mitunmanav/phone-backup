//! While a job reads or changes a phone over USB debugging, the phone is kept awake: a phone that
//! goes to sleep can stall the job. "Stay awake while charging" (Developer options) is turned on
//! for the job and put back after it. The value from before is kept on this computer until then,
//! so the next connect of the phone puts it back when the job could not, such as after a crash or
//! an unplug. Over File transfer the app cannot change the setting.

use super::Device;
use super::changed::{Changed, mark_of, put_back_left};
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

/// Whether any phone has a mark in `marks`, so a phone may need its setting put back. Asking a
/// phone which one it is takes a call over adb; this takes none.
pub fn awake_marked(marks: &Path) -> bool {
    fs::read_dir(marks).is_ok_and(|mut d| d.next().is_some())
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

/// Puts the setting back to the value its mark holds. False when the phone did not answer, or
/// the mark holds no value.
fn put_back(device: &dyn Device, note: &str) -> bool {
    read(note).is_some_and(|before| set(device, before))
}

/// Turns on "stay awake while charging" for a job, keeping the chargers the user had picked,
/// until the returned guard is dropped. Marked first, so no way out of the job leaves it changed
/// unmarked. None, with nothing changed, when the phone cannot say what the setting is or the
/// mark cannot be saved. The mark is named after the phone's own serial number, which stays the
/// same over USB and Wi-Fi.
pub fn stay_awake<'a>(device: &'a dyn Device, marks: &Path) -> Option<Changed<'a>> {
    let now = get(device)?;
    let mark = mark_of(marks, &device.id());
    // A mark left by a crash or an unplug holds the value from before that job.
    let before = fs::read_to_string(&mark)
        .ok()
        .and_then(|s| read(&s))
        .unwrap_or(now);
    let note = before.map_or("null".into(), |v| v.to_string());
    Changed::change(device, mark, &note, put_back, || {
        set(device, Some(before.unwrap_or(0) | EVERY_CHARGER));
        // Not put back when the phone did not take it: the guard does that at the end.
        true
    })
}

/// When a job left the setting changed (see `stay_awake`), puts it back: Some(true) when it did,
/// Some(false) when the phone did not answer, None when nothing was left changed.
pub fn awake_left_on(device: &dyn Device, marks: &Path) -> Option<bool> {
    let mark = mark_of(marks, &device.id());
    // A mark that holds no value is not a change left behind.
    read(&fs::read_to_string(&mark).ok()?)?;
    put_back_left(device, &mark, put_back)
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

    /// A phone that keeps the setting in memory and lists the shell lines it ran.
    struct Settings {
        value: std::sync::Mutex<Option<u8>>,
        ran: std::sync::Mutex<Vec<String>>,
    }

    impl Device for Settings {
        fn serial(&self) -> &str {
            "R58M123"
        }
        fn id(&self) -> String {
            "R58M123".into()
        }
        fn shell(&self, line: &str) -> Result<String, String> {
            self.ran.lock().unwrap().push(line.into());
            let mut value = self.value.lock().unwrap();
            if let Some(v) = line.strip_prefix(&format!("settings put {SETTING} ")) {
                *value = v.parse().ok();
            } else if line == format!("settings delete {SETTING}") {
                *value = None;
            }
            Ok(value.map_or("null".into(), |v| v.to_string()))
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
    fn a_mark_that_cannot_be_saved_whole_changes_nothing() {
        let marks = tempfile::tempdir().unwrap();
        let phone = Settings {
            value: Some(2).into(),
            ran: Vec::new().into(),
        };
        for step in [
            crate::disk::WriteStep::Reserve,
            crate::disk::WriteStep::Write,
            crate::disk::WriteStep::Sync,
            crate::disk::WriteStep::Rename,
        ] {
            crate::disk::fail_writes_at(Some(step));
            let awake = stay_awake(&phone, marks.path());
            crate::disk::fail_writes_at(None);

            assert!(awake.is_none(), "{step:?}");
            assert!(!awake_marked(marks.path()), "{step:?}");
            assert_eq!(*phone.value.lock().unwrap(), Some(2), "{step:?}");
        }
        assert!(
            phone
                .ran
                .lock()
                .unwrap()
                .iter()
                .all(|l| l.starts_with("settings get"))
        );

        let awake = stay_awake(&phone, marks.path()).unwrap();
        assert_eq!(*phone.value.lock().unwrap(), Some(2 | EVERY_CHARGER));
        drop(awake);
        assert_eq!(*phone.value.lock().unwrap(), Some(2));
        assert!(!awake_marked(marks.path()));
    }
}
