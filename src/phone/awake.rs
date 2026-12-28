//! While a job reads or changes a phone over USB debugging, the phone is kept awake: a phone that
//! goes to sleep can stall the job. "Stay awake while charging" (Developer options) is turned on
//! for the job and put back after it. The value from before is kept on this computer until then,
//! so the next connect of the phone puts it back when the job could not, such as after a crash or
//! an unplug. Over File transfer the app cannot change the setting.

use super::Device;
use super::adb::{QUICK, adb, logged_for};
use super::changed::{Changed, MarkIdentity, mark_note, mark_of, parse_mark, put_back_left};
use super::devices::{is_wifi, on_charger};
use crate::backup::mtp::shared_serial;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The setting, as `settings get`, `put` and `delete` name it.
const SETTING: &str = "global stay_on_while_plugged_in";

/// Awake on every charger: a mains plug, USB and wireless (Android's `BATTERY_PLUGGED_AC`,
/// `_USB` and `_WIRELESS`: 1, 2 and 4).
const EVERY_CHARGER: u8 = 7;

/// Where the marks are kept: in the app's state folder, which a restart keeps.
pub fn awake_marks() -> PathBuf {
    crate::disk::state_dir().join("awake")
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
    let Some((value, _)) = parse_mark(note) else {
        return false;
    };
    read(value).is_some_and(|before| set(device, before))
}

/// The phone's mark name from its serial number, own serial number and Android ID.
pub fn mark_key_of(serial: &str, id: &str, android_id: Option<&str>) -> Option<String> {
    if shared_serial(id) || (id == serial && is_wifi(id)) {
        return android_id.map(|a| format!("android_id {a}"));
    }
    Some(id.to_string())
}

/// What names a phone's stay-awake mark and the identity saved with it. A shared serial with no
/// Android ID falls back to Phone Backup's ID file on the phone; None when that gives nothing.
fn mark_for(
    device: &dyn Device,
    id: &str,
    android_id: Option<&str>,
) -> Option<(String, MarkIdentity)> {
    let serial = device.serial();
    let tag = if shared_serial(id) && android_id.is_none() {
        device.tag().ok().flatten()
    } else {
        None
    };
    let key = mark_key_of(serial, id, android_id)
        .or_else(|| tag.as_ref().map(|tag| format!("tag {tag}")))?;
    // On Wi-Fi a phone with no serial number of its own gives the connection's address as `id`,
    // which changes each time; Android's ID names it instead.
    let recorded_id = (!(id == serial && is_wifi(serial))).then_some(id);
    Some((
        key,
        MarkIdentity {
            id: recorded_id.map(str::to_string),
            android_id: android_id.map(str::to_string),
            tag,
        },
    ))
}

/// [`mark_for`] with the phone's identity read now.
fn mark_for_device(device: &dyn Device) -> Option<(String, MarkIdentity)> {
    let id = device.id();
    let android_id = device.android_id();
    mark_for(device, &id, android_id.as_deref())
}

/// A mark file's value and the identity it records, when it reads and holds a value.
fn mark_at(path: &Path) -> Option<(Option<u8>, MarkIdentity)> {
    let note = fs::read_to_string(path).ok()?;
    let (value, identity) = parse_mark(&note)?;
    Some((read(value)?, identity))
}

/// A mark older versions left: a 2.1.0 to 2.1.2 one-line mark at `mark_of(marks, id)`, or a
/// `tag <tag>` mark from when Android's ID could not be read. None when the phone's own mark
/// exists or none matches it. Never asks the phone's tag unless its ID is shared.
fn old_mark(
    device: &dyn Device,
    marks: &Path,
    key: &str,
    identity: &MarkIdentity,
) -> Option<PathBuf> {
    let primary = mark_of(marks, key);
    if primary.exists() {
        return None;
    }
    if let Some(id) = identity.id.as_deref() {
        let legacy = mark_of(marks, id);
        if legacy != primary
            && mark_at(&legacy).is_some_and(|(_, recorded)| recorded == MarkIdentity::default())
        {
            return Some(legacy);
        }
    }
    let id = identity.id.as_deref()?;
    if !shared_serial(id) {
        return None;
    }
    let android_id = identity.android_id.as_deref()?;
    if mark_of(marks, &format!("android_id {android_id}")).exists() {
        return None;
    }
    let tag = device.tag().ok().flatten()?;
    let tag_mark = mark_of(marks, &format!("tag {tag}"));
    (tag_mark != primary
        && mark_at(&tag_mark).is_some_and(|(_, recorded)| {
            recorded.matches_values(
                identity.id.as_deref(),
                identity.android_id.as_deref(),
                Some(&tag),
            )
        }))
    .then_some(tag_mark)
}

/// This phone's mark to put back: its own, the Android ID mark another phone's mark pushed it
/// to, or an older mark it still reads. None when there is none.
fn left_mark(
    device: &dyn Device,
    marks: &Path,
    key: &str,
    identity: &MarkIdentity,
) -> Option<PathBuf> {
    let primary = mark_of(marks, key);
    match fs::read_to_string(&primary) {
        Ok(note) => {
            let (value, recorded) = parse_mark(&note)?;
            read(value)?;
            if recorded.matches(device) {
                return Some(primary);
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return None,
    }
    if let Some(android_id) = identity.android_id.as_deref() {
        let aid_key = format!("android_id {android_id}");
        if aid_key != key {
            let secondary = mark_of(marks, &aid_key);
            match fs::read_to_string(&secondary) {
                Ok(note) => {
                    let (value, recorded) = parse_mark(&note)?;
                    read(value)?;
                    if recorded.matches(device) {
                        return Some(secondary);
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => return None,
            }
        }
    }
    old_mark(device, marks, key, identity)
}

/// Turns on "stay awake while charging" for a job, keeping the chargers the user had picked,
/// until the returned guard is dropped. Marked first, so no way out of the job leaves it changed
/// unmarked. None, with nothing changed, when the phone cannot say what the setting is, the
/// mark cannot be saved or the phone has nothing to name it after (see `mark_key_of`).
pub fn stay_awake<'a>(device: &'a dyn Device, marks: &Path) -> Option<Changed<'a>> {
    let (key, identity) = mark_for_device(device)?;
    stay_awake_with_key(device, marks, key, identity)
}

fn stay_awake_with_key<'a>(
    device: &'a dyn Device,
    marks: &Path,
    key: String,
    identity: MarkIdentity,
) -> Option<Changed<'a>> {
    let now = get(device)?;
    let mut mark = mark_of(marks, &key);
    let aid_key = identity
        .android_id
        .as_deref()
        .map(|a| format!("android_id {a}"));
    let mut before: Option<Option<u8>> = None;
    match fs::read_to_string(&mark) {
        Ok(note) => {
            let (value, recorded) = parse_mark(&note)?;
            if recorded.matches(device) {
                before = Some(read(value)?);
            } else {
                // Another phone's mark at this name: this phone uses its Android ID's mark.
                let aid_key = aid_key.as_deref().filter(|k| *k != key)?;
                mark = mark_of(marks, aid_key);
                before = match fs::read_to_string(&mark) {
                    Ok(note) => {
                        let (value, recorded) = parse_mark(&note)?;
                        if !recorded.matches(device) {
                            return None;
                        }
                        Some(read(value)?)
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(now),
                    Err(_) => return None,
                };
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if let Some(aid_key) = aid_key.as_deref().filter(|k| *k != key) {
                let secondary = mark_of(marks, aid_key);
                match fs::read_to_string(&secondary) {
                    Ok(note) => {
                        let (value, recorded) = parse_mark(&note)?;
                        if recorded.matches(device) {
                            mark = secondary;
                            before = Some(read(value)?);
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(_) => return None,
                }
            }
        }
        Err(_) => return None,
    }
    let mut old = None;
    if before.is_none() {
        if let Some(path) = old_mark(device, marks, &key, &identity) {
            before = Some(mark_at(&path)?.0);
            old = Some(path);
        } else {
            before = Some(now);
        }
    }
    let before = before?;
    let value = before.map_or_else(|| "null".to_string(), |v| v.to_string());
    let note = mark_note(
        &value,
        identity.id.as_deref().unwrap_or(""),
        identity.android_id.as_deref(),
        identity.tag.as_deref(),
    );
    let saved = Changed::change(device, mark.clone(), &note, put_back, || {
        set(device, Some(before.unwrap_or(0) | EVERY_CHARGER));
        // Not put back when the phone did not take it: the guard does that at the end.
        true
    });
    if saved.is_some()
        && let Some(old) = old
        && old != mark
    {
        let _ = fs::remove_file(old);
    }
    saved
}

/// What a backup tells the user when the phone may lock during it: it is not charging, so "stay
/// awake while charging" does nothing.
pub const MAY_LOCK: &str = "Your phone may lock during the backup. Plug it into a charger, or set the screen timeout to its longest in Settings, Display, Screen timeout.";

/// What a job tells the user when the phone would not take "stay awake while charging".
pub const AWAKE_REFUSED: &str = "The phone did not let Phone Backup keep it awake, so it may lock during the backup. Keep it unlocked, or set the screen timeout to its longest.";

/// Whether a charger powers the phone, from `dumpsys battery`; None when the phone does not say.
pub fn charging(device: &dyn Device) -> Option<bool> {
    on_charger(&device.shell_to_end("dumpsys battery").ok()?)
}

/// The shell line that opens the phone's display settings, where the screen timeout is.
const DISPLAY_SETTINGS: &str = "am start -a android.settings.DISPLAY_SETTINGS";

/// The adb command that opens `serial`'s display settings.
fn display_settings_command(serial: &str) -> Command {
    let mut c = adb();
    c.args(["-s", serial, "shell", DISPLAY_SETTINGS]);
    c
}

/// Whether `am start` opened the screen: it exited well (`Some(true)`) and printed no "Error:"
/// line, nor "Activity not started because", with which it also exits 0. Brought to the front
/// ("not started, its current task has been brought to the front") is open. `None` means adb did
/// not answer.
fn opened(exit_ok: Option<bool>, said: &str) -> bool {
    let refused = |l: &str| l.starts_with("Error:") || l.contains("Activity not started because");
    exit_ok == Some(true) && !said.lines().any(|l| refused(l.trim_start()))
}

/// Opens the display settings of the phone `serial` through adb's short command path, with its
/// time limit. True only when the phone opened them. Changes no setting.
pub fn open_display_settings(serial: &str) -> bool {
    let mut c = display_settings_command(serial);
    match logged_for(&mut c, QUICK) {
        Ok(out) => {
            let said = format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            opened(Some(out.status.success()), &said)
        }
        Err(_) => opened(None, ""),
    }
}

/// [`stay_awake`] for a job, with what to tell the user, if anything: [`AWAKE_REFUSED`] when the
/// phone did not take the setting, else [`MAY_LOCK`] when no charger powers it, so the setting
/// does nothing. Nothing when the phone gives no answer on its charger: no warning is better
/// than a wrong one.
pub fn awake_for_job<'a>(
    device: &'a dyn Device,
    marks: &Path,
) -> (Option<Changed<'a>>, Option<&'static str>) {
    awake_for_job_with(device, marks, mark_for_device(device))
}

/// [`awake_for_job`] for a phone whose serial number and Android ID are already known.
pub fn awake_for_job_known<'a>(
    device: &'a dyn Device,
    marks: &Path,
    id: &str,
    android_id: Option<&str>,
) -> (Option<Changed<'a>>, Option<&'static str>) {
    awake_for_job_with(device, marks, mark_for(device, id, android_id))
}

fn awake_for_job_with<'a>(
    device: &'a dyn Device,
    marks: &Path,
    mark: Option<(String, MarkIdentity)>,
) -> (Option<Changed<'a>>, Option<&'static str>) {
    let awake = mark.and_then(|(key, identity)| stay_awake_with_key(device, marks, key, identity));
    let held = awake.is_some()
        && get(device).is_some_and(|v| v.unwrap_or(0) & EVERY_CHARGER == EVERY_CHARGER);
    let warning = if !held {
        Some(AWAKE_REFUSED)
    } else if charging(device) == Some(false) {
        Some(MAY_LOCK)
    } else {
        None
    };
    (awake, warning)
}

/// When a job left the setting changed (see `stay_awake`), puts it back: Some(true) when it did,
/// Some(false) when the phone did not answer, None when nothing was left changed.
pub fn awake_left_on(device: &dyn Device, marks: &Path) -> Option<bool> {
    let (key, identity) = mark_for_device(device)?;
    let mark = left_mark(device, marks, &key, &identity)?;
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

    /// A phone that keeps the setting in memory and lists the shell lines it ran. Its adb serial
    /// is also what `id` gives, as for a phone that gives no serial number of its own.
    struct Settings {
        value: std::sync::Mutex<Option<u8>>,
        ran: std::sync::Mutex<Vec<String>>,
        serial: &'static str,
        android_id: Option<&'static str>,
        tag: Option<&'static str>,
        tag_calls: std::sync::atomic::AtomicUsize,
    }

    impl Settings {
        fn new(serial: &'static str, value: Option<u8>) -> Self {
            Settings {
                value: value.into(),
                ran: Vec::new().into(),
                serial,
                android_id: None,
                tag: None,
                tag_calls: std::sync::atomic::AtomicUsize::new(0),
            }
        }

        fn tag_calls(&self) -> usize {
            self.tag_calls.load(std::sync::atomic::Ordering::Relaxed)
        }
    }

    impl Device for Settings {
        fn serial(&self) -> &str {
            self.serial
        }
        fn id(&self) -> String {
            self.serial.into()
        }
        fn android_id(&self) -> Option<String> {
            self.android_id.map(String::from)
        }
        fn tag(&self) -> Result<Option<String>, String> {
            self.tag_calls
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Ok(self.tag.map(String::from))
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
        let phone = Settings::new("R58M123", Some(2));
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

    #[test]
    fn over_wifi_a_phone_with_no_serial_number_is_marked_by_its_android_id() {
        let marks = tempfile::tempdir().unwrap();
        let phone = Settings {
            android_id: Some("a1b2c3d4"),
            ..Settings::new("192.168.1.5:5555", Some(2))
        };

        // Left on, as by a crash.
        std::mem::forget(stay_awake(&phone, marks.path()).unwrap());

        assert!(mark_of(marks.path(), "android_id a1b2c3d4").exists());
        assert!(!mark_of(marks.path(), "192.168.1.5:5555").exists());
        let again = Settings {
            android_id: Some("a1b2c3d4"),
            ..Settings::new("192.168.1.5:41235", Some(2 | EVERY_CHARGER))
        };
        assert_eq!(awake_left_on(&again, marks.path()), Some(true));
        assert_eq!(*again.value.lock().unwrap(), Some(2));
        assert!(!awake_marked(marks.path()));
    }

    #[test]
    fn over_wifi_a_phone_with_nothing_to_name_it_by_is_not_kept_awake() {
        let marks = tempfile::tempdir().unwrap();
        let phone = Settings::new("192.168.1.5:5555", Some(2));

        assert!(stay_awake(&phone, marks.path()).is_none());

        assert_eq!(*phone.value.lock().unwrap(), Some(2));
        assert!(!awake_marked(marks.path()));
    }

    #[test]
    fn over_usb_the_mark_keeps_the_serial_number() {
        let marks = tempfile::tempdir().unwrap();
        let phone = Settings::new("R58M123", Some(2));

        std::mem::forget(stay_awake(&phone, marks.path()).unwrap());

        assert!(mark_of(marks.path(), "R58M123").exists());
    }

    #[test]
    fn two_phones_with_a_shared_serial_keep_separate_marks() {
        let marks = tempfile::tempdir().unwrap();
        let phone_a = Settings {
            android_id: Some("aaa111"),
            ..Settings::new("0123456789abcdef", Some(2))
        };
        let phone_b = Settings {
            android_id: Some("bbb222"),
            ..Settings::new("0123456789abcdef", Some(3))
        };

        std::mem::forget(stay_awake(&phone_a, marks.path()).unwrap());
        std::mem::forget(stay_awake(&phone_b, marks.path()).unwrap());

        let mark_a = mark_of(marks.path(), "android_id aaa111");
        let mark_b = mark_of(marks.path(), "android_id bbb222");
        assert!(mark_a.exists());
        assert!(mark_b.exists());
        assert_eq!(*phone_a.value.lock().unwrap(), Some(2 | EVERY_CHARGER));
        assert_eq!(*phone_b.value.lock().unwrap(), Some(3 | EVERY_CHARGER));

        assert_eq!(awake_left_on(&phone_b, marks.path()), Some(true));
        assert_eq!(*phone_b.value.lock().unwrap(), Some(3));
        assert!(!mark_b.exists());
        assert!(mark_a.exists());
        assert_eq!(*phone_a.value.lock().unwrap(), Some(2 | EVERY_CHARGER));

        assert_eq!(awake_left_on(&phone_a, marks.path()), Some(true));
        assert_eq!(*phone_a.value.lock().unwrap(), Some(2));
        assert!(!mark_a.exists());
    }

    #[test]
    fn a_shared_serial_phone_with_nothing_to_name_it_is_not_kept_awake() {
        let marks = tempfile::tempdir().unwrap();
        let phone = Settings::new("0123456789abcdef", Some(2));

        assert!(stay_awake(&phone, marks.path()).is_none());

        assert_eq!(*phone.value.lock().unwrap(), Some(2));
        assert!(!awake_marked(marks.path()));
    }

    #[test]
    fn two_phones_with_the_same_serial_and_id_do_not_clobber_each_others_marks() {
        let marks = tempfile::tempdir().unwrap();
        let phone_a = Settings {
            android_id: Some("aaa111"),
            ..Settings::new("R58M123", Some(2))
        };
        let phone_b = Settings {
            android_id: Some("bbb222"),
            ..Settings::new("R58M123", Some(3))
        };

        std::mem::forget(stay_awake(&phone_a, marks.path()).unwrap());
        let mark = mark_of(marks.path(), "R58M123");
        assert!(mark.exists());
        let before = fs::read_to_string(&mark).unwrap();

        std::mem::forget(stay_awake(&phone_b, marks.path()).unwrap());
        assert_eq!(*phone_b.value.lock().unwrap(), Some(3 | EVERY_CHARGER));
        assert_eq!(fs::read_to_string(&mark).unwrap(), before);
        let mark_b = mark_of(marks.path(), "android_id bbb222");
        assert!(fs::read_to_string(&mark_b).unwrap().starts_with("3\n"));

        assert_eq!(awake_left_on(&phone_b, marks.path()), Some(true));
        assert_eq!(*phone_b.value.lock().unwrap(), Some(3));
        assert!(!mark_b.exists());
        assert!(mark.exists());
        assert_eq!(*phone_a.value.lock().unwrap(), Some(2 | EVERY_CHARGER));

        assert_eq!(awake_left_on(&phone_a, marks.path()), Some(true));
        assert_eq!(*phone_a.value.lock().unwrap(), Some(2));
        assert!(!mark.exists());
    }

    #[test]
    fn a_secondary_mark_is_recovered_when_the_primary_is_gone() {
        let marks = tempfile::tempdir().unwrap();
        let phone = Settings {
            android_id: Some("bbb222"),
            ..Settings::new("R58M123", Some(3 | EVERY_CHARGER))
        };
        let secondary = mark_of(marks.path(), "android_id bbb222");
        fs::write(&secondary, mark_note("3", "R58M123", Some("bbb222"), None)).unwrap();

        assert_eq!(awake_left_on(&phone, marks.path()), Some(true));
        assert_eq!(*phone.value.lock().unwrap(), Some(3));
        assert!(!secondary.exists());
    }

    #[test]
    fn an_old_one_line_mark_still_recovers() {
        let marks = tempfile::tempdir().unwrap();
        let phone = Settings::new("R58M123", Some(2 | EVERY_CHARGER));
        let mark = mark_of(marks.path(), "R58M123");
        fs::write(&mark, "2").unwrap();

        assert_eq!(awake_left_on(&phone, marks.path()), Some(true));

        assert_eq!(*phone.value.lock().unwrap(), Some(2));
        assert!(!mark.exists());
    }

    #[test]
    fn an_old_shared_serial_one_line_mark_still_recovers_and_is_then_replaced() {
        let marks = tempfile::tempdir().unwrap();
        let phone = Settings {
            android_id: Some("aaa111"),
            ..Settings::new("0123456789abcdef", Some(2 | EVERY_CHARGER))
        };
        let legacy = mark_of(marks.path(), "0123456789abcdef");
        fs::write(&legacy, "2").unwrap();
        assert_eq!(awake_left_on(&phone, marks.path()), Some(true));
        assert_eq!(*phone.value.lock().unwrap(), Some(2));
        assert!(!legacy.exists());
        assert_eq!(phone.tag_calls(), 0);

        let marks = tempfile::tempdir().unwrap();
        let phone = Settings {
            android_id: Some("aaa111"),
            ..Settings::new("0123456789abcdef", Some(2))
        };
        let legacy = mark_of(marks.path(), "0123456789abcdef");
        fs::write(&legacy, "2").unwrap();
        let awake = stay_awake(&phone, marks.path()).unwrap();
        let mark = mark_of(marks.path(), "android_id aaa111");
        assert!(mark.exists());
        assert!(fs::read_to_string(&mark).unwrap().starts_with("2\n"));
        assert!(!legacy.exists());
        assert_eq!(*phone.value.lock().unwrap(), Some(2 | EVERY_CHARGER));
        drop(awake);
        assert_eq!(*phone.value.lock().unwrap(), Some(2));
        assert!(!mark.exists());
        assert_eq!(phone.tag_calls(), 0);
    }

    #[test]
    fn an_old_mark_whose_identity_is_not_default_is_left_alone() {
        let marks = tempfile::tempdir().unwrap();
        let phone = Settings {
            android_id: Some("aaa111"),
            ..Settings::new("0123456789abcdef", Some(7))
        };
        let legacy = mark_of(marks.path(), "0123456789abcdef");
        fs::write(&legacy, "2\nid=OTHER").unwrap();

        assert_eq!(awake_left_on(&phone, marks.path()), None);
        assert_eq!(*phone.value.lock().unwrap(), Some(7));
        assert!(legacy.exists());

        let awake = stay_awake(&phone, marks.path()).unwrap();
        let mark = mark_of(marks.path(), "android_id aaa111");
        assert!(fs::read_to_string(&mark).unwrap().starts_with("7\n"));
        assert!(legacy.exists());
        assert_eq!(*phone.value.lock().unwrap(), Some(7 | EVERY_CHARGER));
        drop(awake);
        assert_eq!(*phone.value.lock().unwrap(), Some(7));
    }

    #[test]
    fn a_tag_mark_from_a_previous_android_id_failure_is_used_and_replaced() {
        let phone = |value| Settings {
            android_id: Some("aaa111"),
            tag: Some("tag-a"),
            ..Settings::new("0123456789abcdef", Some(value))
        };

        let marks = tempfile::tempdir().unwrap();
        let phone_left = phone(2 | EVERY_CHARGER);
        let tag_mark = mark_of(marks.path(), "tag tag-a");
        fs::write(
            &tag_mark,
            mark_note("2", "0123456789abcdef", None, Some("tag-a")),
        )
        .unwrap();
        assert_eq!(awake_left_on(&phone_left, marks.path()), Some(true));
        assert_eq!(*phone_left.value.lock().unwrap(), Some(2));
        assert!(!tag_mark.exists());
        assert_eq!(phone_left.tag_calls(), 1);

        let marks = tempfile::tempdir().unwrap();
        let phone_stay = phone(2);
        let tag_mark = mark_of(marks.path(), "tag tag-a");
        fs::write(
            &tag_mark,
            mark_note("2", "0123456789abcdef", None, Some("tag-a")),
        )
        .unwrap();
        let awake = stay_awake(&phone_stay, marks.path()).unwrap();
        let mark = mark_of(marks.path(), "android_id aaa111");
        assert!(fs::read_to_string(&mark).unwrap().starts_with("2\n"));
        assert!(!tag_mark.exists());
        assert_eq!(*phone_stay.value.lock().unwrap(), Some(2 | EVERY_CHARGER));
        drop(awake);
        assert_eq!(*phone_stay.value.lock().unwrap(), Some(2));
        assert!(!mark.exists());

        // A tag mark recording another phone is left alone.
        let marks = tempfile::tempdir().unwrap();
        let phone_other = phone(2 | EVERY_CHARGER);
        let wrong = mark_of(marks.path(), "tag tag-a");
        fs::write(
            &wrong,
            mark_note("2", "0123456789abcdef", None, Some("tag-b")),
        )
        .unwrap();
        assert_eq!(awake_left_on(&phone_other, marks.path()), None);
        assert!(wrong.exists());

        // An Android ID mark already there is used instead and no tag is asked for.
        let marks = tempfile::tempdir().unwrap();
        let phone_own = phone(5 | EVERY_CHARGER);
        let mark = mark_of(marks.path(), "android_id aaa111");
        fs::write(
            &mark,
            mark_note("5", "0123456789abcdef", Some("aaa111"), None),
        )
        .unwrap();
        let tag_mark = mark_of(marks.path(), "tag tag-a");
        fs::write(
            &tag_mark,
            mark_note("2", "0123456789abcdef", None, Some("tag-a")),
        )
        .unwrap();
        assert_eq!(awake_left_on(&phone_own, marks.path()), Some(true));
        assert_eq!(*phone_own.value.lock().unwrap(), Some(5));
        assert!(!mark.exists());
        assert!(tag_mark.exists());
        assert_eq!(phone_own.tag_calls(), 0);
    }

    #[test]
    fn a_non_shared_phone_never_asks_for_its_tag() {
        let marks = tempfile::tempdir().unwrap();
        let phone = Settings {
            android_id: Some("aaa111"),
            tag: Some("tag-a"),
            ..Settings::new("R58M123", Some(7))
        };
        let tag_mark = mark_of(marks.path(), "tag tag-a");
        fs::write(&tag_mark, mark_note("2", "R58M123", None, Some("tag-a"))).unwrap();

        assert_eq!(awake_left_on(&phone, marks.path()), None);
        assert_eq!(phone.tag_calls(), 0);
        assert!(tag_mark.exists());

        let awake = stay_awake(&phone, marks.path()).unwrap();
        assert_eq!(phone.tag_calls(), 0);
        assert!(tag_mark.exists());
        drop(awake);
    }

    #[test]
    fn opening_display_settings_runs_am_start_on_the_phone() {
        let c = display_settings_command("R58M123");
        let args: Vec<String> = c
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();

        assert_eq!(
            args,
            [
                "-s",
                "R58M123",
                "shell",
                "am start -a android.settings.DISPLAY_SETTINGS"
            ]
        );
    }

    #[test]
    fn display_settings_count_as_open_only_when_am_started_without_an_error() {
        assert!(opened(
            Some(true),
            "Starting: Intent { act=android.settings.DISPLAY_SETTINGS }\n"
        ));
        // am start can exit 0 and still print an error when it could not open the screen.
        assert!(!opened(
            Some(true),
            "Starting: Intent { act=android.settings.DISPLAY_SETTINGS }\nError: Activity not started, unable to resolve Intent\n"
        ));
        for kept in [
            "Warning: Activity not started because the current activity is being kept for the user.\n",
            "Warning: Activity not started because intent should be handled by the caller\n",
        ] {
            assert!(!opened(Some(true), kept), "{kept}");
        }
        assert!(opened(
            Some(true),
            "Warning: Activity not started, its current task has been brought to the front\n"
        ));
        assert!(!opened(Some(false), ""));
        assert!(!opened(None, ""));
    }
}
