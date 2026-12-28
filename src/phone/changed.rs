//! A phone setting that a job changes for its own time and puts back after: airplane mode during
//! a restore, "stay awake while charging" during any job. The steps are always the same, so they
//! live here once. A mark holding what putting it back needs is saved whole on this computer
//! before the setting changes; the setting is put back when the job's guard is dropped, however
//! the job ends; and the mark goes once the setting is back. A mark that stays, after a crash or
//! an unplug, lets the next connect of the phone put the setting back.

use super::Device;
use std::fs;
use std::path::{Path, PathBuf};

/// Puts a setting back on a phone from what its mark holds. True when it is back.
pub type PutBack = fn(&dyn Device, &str) -> bool;

/// The mark in `marks` for the phone or adb serial `key`: a file name Windows allows, a
/// different one for every key. Letters, digits and '-' stay as they are; any other character
/// becomes '_' and its bytes in hex, so "a:b" and "a_b" never share a mark. A name Windows keeps
/// for a device, such as "CON", gets a '_' after it, which no other key can end with.
pub fn mark_of(marks: &Path, key: &str) -> PathBuf {
    let mut name = String::new();
    for c in key.chars() {
        if c.is_ascii_alphanumeric() || c == '-' {
            name.push(c);
        } else {
            for b in c.to_string().bytes() {
                name += &format!("_{b:02X}");
            }
        }
    }
    if name.is_empty() || crate::disk::is_device_name(&name) {
        name.push('_');
    }
    marks.join(name)
}

/// The phone a mark belongs to, as written in the lines after its first one.
#[derive(Default, Debug, PartialEq, Eq)]
pub struct MarkIdentity {
    pub id: Option<String>,
    pub android_id: Option<String>,
    pub tag: Option<String>,
}

impl MarkIdentity {
    /// Whether every identity field the mark holds is `device`'s. False when one differs or the
    /// phone cannot answer for one it holds.
    pub fn matches(&self, device: &dyn Device) -> bool {
        if let Some(id) = &self.id
            && device.id() != *id
        {
            return false;
        }
        if let Some(android_id) = &self.android_id
            && device.android_id().as_deref() != Some(android_id.as_str())
        {
            return false;
        }
        if let Some(tag) = &self.tag
            && device.tag().ok().flatten().as_deref() != Some(tag.as_str())
        {
            return false;
        }
        true
    }

    /// [`Self::matches`] against values already read from the phone.
    pub fn matches_values(
        &self,
        id: Option<&str>,
        android_id: Option<&str>,
        tag: Option<&str>,
    ) -> bool {
        self.id.as_deref().is_none_or(|want| Some(want) == id)
            && self
                .android_id
                .as_deref()
                .is_none_or(|want| Some(want) == android_id)
            && self.tag.as_deref().is_none_or(|want| Some(want) == tag)
    }
}

/// A mark note whose first line is `first`, followed by the phone's identity lines. An empty or
/// multi-line value is left out.
pub fn mark_note(first: &str, id: &str, android_id: Option<&str>, tag: Option<&str>) -> String {
    let one_line = |value: &str| !value.is_empty() && !value.contains(['\n', '\r']);
    let mut note = first.to_string();
    if one_line(id) {
        note.push_str("\nid=");
        note.push_str(id);
    }
    if let Some(android_id) = android_id.filter(|v| one_line(v)) {
        note.push_str("\nandroid_id=");
        note.push_str(android_id);
    }
    if let Some(tag) = tag.filter(|v| one_line(v)) {
        note.push_str("\ntag=");
        note.push_str(tag);
    }
    note
}

/// Splits a mark note into its first line and identity. A 1-line note is an old mark with no
/// identity; any other line must be an identity line, once each. None when the note is cut off
/// or holds anything else.
pub fn parse_mark(note: &str) -> Option<(&str, MarkIdentity)> {
    let mut lines = note.split('\n');
    let first = lines.next()?;
    let mut identity = MarkIdentity::default();
    for line in lines {
        let (field, value) = line.split_once('=')?;
        let slot = match field {
            "id" => &mut identity.id,
            "android_id" => &mut identity.android_id,
            "tag" => &mut identity.tag,
            _ => return None,
        };
        if value.is_empty() || slot.is_some() {
            return None;
        }
        *slot = Some(value.to_string());
    }
    Some((first, identity))
}

/// A setting changed on a phone for one job. Dropping it puts the setting back.
#[must_use = "the setting is put back as soon as this is dropped"]
pub struct Changed<'a> {
    device: &'a dyn Device,
    mark: PathBuf,
    note: String,
    put_back: PutBack,
    /// False once the setting was put back, or tried.
    armed: bool,
}

impl<'a> Changed<'a> {
    /// Saves `note` whole as the `mark`, then runs `change`. None, with nothing changed, when
    /// the mark cannot be saved. Also None when `change` says it failed: whatever it half did is
    /// put back with `put_back`, which is handed `note`.
    pub fn change(
        device: &'a dyn Device,
        mark: PathBuf,
        note: &str,
        put_back: PutBack,
        change: impl FnOnce() -> bool,
    ) -> Option<Self> {
        let saved = match mark.parent() {
            Some(marks) => fs::create_dir_all(marks),
            None => Ok(()),
        };
        saved
            .and_then(|_| crate::disk::write_whole(&mark, note.as_bytes()))
            .ok()?;
        let mut changed = Changed {
            device,
            mark,
            note: note.to_string(),
            put_back,
            armed: true,
        };
        if change() {
            return Some(changed);
        }
        changed.back();
        None
    }

    /// Puts the setting back now. False when the phone would not, so its mark stays.
    pub fn put_back(mut self) -> bool {
        self.back()
    }

    /// Leaves the setting as it is and keeps the mark, so the next connect puts it back.
    pub fn leave(mut self) {
        self.armed = false;
    }

    fn back(&mut self) -> bool {
        if !std::mem::take(&mut self.armed) {
            return true;
        }
        if !crate::job::same_phone_now(self.device) {
            // Another phone is connected now: keep the mark for the right phone and write nothing
            // to this one.
            return false;
        }
        if !parse_mark(&self.note).is_some_and(|(_, id)| id.matches(self.device)) {
            // The same serial names another phone now, without a pause to show the swap: keep the
            // mark for the phone it was written for and write nothing to this one.
            return false;
        }
        put_back_and_unmark(self.device, &self.mark, &self.note, self.put_back)
    }
}

impl Drop for Changed<'_> {
    fn drop(&mut self) {
        self.back();
    }
}

/// Puts the setting back with what `note` holds, then removes the `mark`. False, with the mark
/// kept, when the phone did not answer.
fn put_back_and_unmark(device: &dyn Device, mark: &Path, note: &str, put_back: PutBack) -> bool {
    let back = put_back(device, note);
    if back {
        let _ = fs::remove_file(mark);
    }
    back
}

/// When a job left a setting changed, so its `mark` stayed, puts it back: Some(true) when it
/// did, Some(false) when the phone did not answer, None when there is no mark.
pub fn put_back_left(device: &dyn Device, mark: &Path, put_back: PutBack) -> Option<bool> {
    let note = fs::read_to_string(mark).ok()?;
    Some(put_back_and_unmark(device, mark, &note, put_back))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

    /// A phone with one setting, "on" or "off", that answers or does not.
    struct Switch {
        on: AtomicBool,
        answers: AtomicBool,
    }

    impl Switch {
        fn new() -> Self {
            Switch {
                on: false.into(),
                answers: true.into(),
            }
        }
    }

    impl Device for Switch {
        fn serial(&self) -> &str {
            "R58M123"
        }
        fn id(&self) -> String {
            "R58M123".into()
        }
        fn shell(&self, line: &str) -> Result<String, String> {
            if !self.answers.load(Relaxed) {
                return Err("the phone is gone".into());
            }
            self.on.store(line == "on", Relaxed);
            Ok(String::new())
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

    /// Switches the setting off when the mark says "was off".
    fn switch_off(device: &dyn Device, note: &str) -> bool {
        note == "was off" && device.shell("off").is_ok()
    }

    fn switch_on(phone: &Switch) -> bool {
        phone.shell("on").is_ok()
    }

    #[test]
    fn every_phone_gets_a_mark_name_windows_allows() {
        let marks = Path::new("m");
        let name = |key| mark_of(marks, key).file_name().unwrap().to_owned();
        assert_eq!(name("R58M123"), "R58M123");
        assert_eq!(name("emulator-5554"), "emulator-5554");
        assert_eq!(name("192.168.1.20:5555"), "192_2E168_2E1_2E20_3A5555");
        assert_eq!(name("a/b\\c"), "a_2Fb_5Cc");
        for device in ["CON", "nul", "COM1", "LPT9"] {
            assert_eq!(name(device), format!("{device}_").as_str());
        }
        assert_eq!(name(""), "_");
    }

    #[test]
    fn two_phones_never_share_a_mark() {
        let marks = Path::new("m");
        let keys = [
            "a:b", "a_b", "a.b", "a b", "ab", "CON", "CON_", "é", "_C3_A9",
        ];
        let names: std::collections::HashSet<_> = keys.iter().map(|k| mark_of(marks, k)).collect();
        assert_eq!(names.len(), keys.len());
    }

    #[test]
    fn the_setting_is_marked_before_it_changes_and_put_back_when_dropped() {
        let marks = tempfile::tempdir().unwrap();
        let mark = marks.path().join("m").join("R58M123");
        let phone = Switch::new();

        let changed = Changed::change(&phone, mark.clone(), "was off", switch_off, || {
            assert_eq!(fs::read_to_string(&mark).unwrap(), "was off");
            switch_on(&phone)
        });

        assert!(changed.is_some());
        assert!(phone.on.load(Relaxed));
        drop(changed);
        assert!(!phone.on.load(Relaxed));
        assert!(!mark.exists());
    }

    #[test]
    fn a_mark_that_cannot_be_saved_changes_nothing() {
        let marks = tempfile::tempdir().unwrap();
        let phone = Switch::new();
        crate::disk::fail_writes_at(Some(crate::disk::WriteStep::Write));

        let changed = Changed::change(
            &phone,
            marks.path().join("R58M123"),
            "was off",
            switch_off,
            || switch_on(&phone),
        );
        crate::disk::fail_writes_at(None);

        assert!(changed.is_none());
        assert!(!phone.on.load(Relaxed));
        assert_eq!(fs::read_dir(marks.path()).unwrap().count(), 0);
    }

    #[test]
    fn a_change_that_fails_is_put_back_at_once() {
        let marks = tempfile::tempdir().unwrap();
        let mark = marks.path().join("R58M123");
        let phone = Switch::new();

        let changed = Changed::change(&phone, mark.clone(), "was off", switch_off, || {
            switch_on(&phone);
            false
        });

        assert!(changed.is_none());
        assert!(!phone.on.load(Relaxed));
        assert!(!mark.exists());
    }

    #[test]
    fn a_phone_that_does_not_answer_keeps_its_mark_for_the_next_connect() {
        let marks = tempfile::tempdir().unwrap();
        let mark = marks.path().join("R58M123");
        let phone = Switch::new();
        let changed = Changed::change(&phone, mark.clone(), "was off", switch_off, || {
            switch_on(&phone)
        })
        .unwrap();

        phone.answers.store(false, Relaxed);
        assert!(!changed.put_back());
        assert!(mark.exists());

        phone.answers.store(true, Relaxed);
        assert_eq!(put_back_left(&phone, &mark, switch_off), Some(true));
        assert!(!phone.on.load(Relaxed));
        assert!(!mark.exists());
        assert_eq!(put_back_left(&phone, &mark, switch_off), None);
    }

    #[test]
    fn a_panic_still_puts_the_setting_back() {
        let marks = tempfile::tempdir().unwrap();
        let mark = marks.path().join("R58M123");
        let phone = Switch::new();

        let crashed = std::thread::scope(|s| {
            s.spawn(|| {
                let _changed = Changed::change(&phone, mark.clone(), "was off", switch_off, || {
                    switch_on(&phone)
                });
                panic!("a job that went wrong");
            })
            .join()
        });

        assert!(crashed.is_err());
        assert!(!phone.on.load(Relaxed));
        assert!(!mark.exists());
    }

    /// A phone whose identity a test can swap, with one setting.
    struct SwapSwitch {
        serial: String,
        id: std::sync::Mutex<String>,
        android_id: std::sync::Mutex<Option<String>>,
        tag: std::sync::Mutex<Option<String>>,
        on: AtomicBool,
        wrote: AtomicBool,
    }

    impl SwapSwitch {
        fn new() -> Self {
            Self {
                serial: "adb-a".into(),
                id: std::sync::Mutex::new("PHONEA".into()),
                android_id: std::sync::Mutex::new(Some("aaa111".into())),
                tag: std::sync::Mutex::new(Some("tag-a".into())),
                on: false.into(),
                wrote: false.into(),
            }
        }

        fn swap(&self) {
            *self.android_id.lock().unwrap() = Some("bbb222".into());
            *self.tag.lock().unwrap() = Some("tag-b".into());
        }
    }

    impl Device for SwapSwitch {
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
            Ok(self.tag.lock().unwrap().clone())
        }
        fn shell(&self, line: &str) -> Result<String, String> {
            self.wrote.store(true, Relaxed);
            self.on.store(line == "on", Relaxed);
            Ok(String::new())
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

    fn switch_off_swap(device: &dyn Device, note: &str) -> bool {
        note == "was off" && device.shell("off").is_ok()
    }

    #[test]
    fn drop_after_pause_swap_and_stop_leaves_the_new_phone_alone() {
        let marks = tempfile::tempdir().unwrap();
        let mark = marks.path().join("adb-a");
        let phone = SwapSwitch::new();
        let cancel = crate::job::Cancel::new();
        let _job = cancel.enter();
        crate::job::watch_phone(&phone);
        let changed = Changed::change(&phone, mark.clone(), "was off", switch_off_swap, || {
            phone.shell("on").is_ok()
        })
        .unwrap();
        phone.wrote.store(false, Relaxed);
        cancel.pause(true);
        phone.swap();
        cancel.stop();
        drop(changed);
        assert!(!phone.wrote.load(Relaxed));
        assert!(phone.on.load(Relaxed));
        assert!(mark.exists());
    }

    fn switch_off_marked(device: &dyn Device, note: &str) -> bool {
        parse_mark(note).is_some_and(|(first, _)| first == "was off") && device.shell("off").is_ok()
    }

    #[test]
    fn drop_after_a_silent_same_serial_swap_leaves_the_new_phone_alone() {
        let marks = tempfile::tempdir().unwrap();
        let mark = marks.path().join("adb-a");
        let phone = SwapSwitch::new();
        let cancel = crate::job::Cancel::new();
        let _job = cancel.enter();
        crate::job::watch_phone(&phone);
        let note = mark_note("was off", "PHONEA", Some("aaa111"), Some("tag-a"));
        let changed = Changed::change(&phone, mark.clone(), &note, switch_off_marked, || {
            phone.shell("on").is_ok()
        })
        .unwrap();
        phone.wrote.store(false, Relaxed);
        phone.swap();
        drop(changed);
        assert!(!phone.wrote.load(Relaxed));
        assert!(phone.on.load(Relaxed));
        assert!(mark.exists());
    }

    #[test]
    fn drop_after_pause_and_stop_on_the_same_phone_still_puts_the_setting_back() {
        let marks = tempfile::tempdir().unwrap();
        let mark = marks.path().join("adb-a");
        let phone = SwapSwitch::new();
        let cancel = crate::job::Cancel::new();
        let _job = cancel.enter();
        crate::job::watch_phone(&phone);
        let changed = Changed::change(&phone, mark.clone(), "was off", switch_off_swap, || {
            phone.shell("on").is_ok()
        })
        .unwrap();
        cancel.pause(true);
        cancel.stop();
        drop(changed);
        assert!(!phone.on.load(Relaxed));
        assert!(!mark.exists());
    }

    #[test]
    fn a_mark_note_lists_only_the_identity_fields_it_holds() {
        let note = mark_note("was off", "PHONEA", Some("aaa111"), Some("tag-a"));
        assert_eq!(note, "was off\nid=PHONEA\nandroid_id=aaa111\ntag=tag-a");
        let (first, identity) = parse_mark(&note).unwrap();
        assert_eq!(first, "was off");
        assert_eq!(
            identity,
            MarkIdentity {
                id: Some("PHONEA".into()),
                android_id: Some("aaa111".into()),
                tag: Some("tag-a".into()),
            }
        );

        let only_id = mark_note("2", "PHONEA", None, None);
        assert_eq!(only_id, "2\nid=PHONEA");
        assert_eq!(
            parse_mark(&only_id).unwrap().1,
            MarkIdentity {
                id: Some("PHONEA".into()),
                ..MarkIdentity::default()
            }
        );
        let no_lines = mark_note("2", "", Some("a\nb"), Some(""));
        assert_eq!(no_lines, "2");
        assert_eq!(
            parse_mark(&no_lines).unwrap(),
            ("2", MarkIdentity::default())
        );
    }

    #[test]
    fn old_one_line_marks_stay_valid_and_bad_identity_lines_are_rejected() {
        assert_eq!(
            parse_mark("R58M123"),
            Some(("R58M123", MarkIdentity::default()))
        );
        for bad in [
            "R58M123\n",
            "R58M123\nid=",
            "R58M123\nid=a\nid=b",
            "R58M123\nandroid_id=a\nandroid_id=b",
            "R58M123\ntag=a\ntag=b",
            "R58M123\ngarbage",
            "R58M123\nfoo=bar",
            "R58M123\n\nid=a",
        ] {
            assert_eq!(parse_mark(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn a_mark_identity_matches_only_the_phone_it_names() {
        let phone = SwapSwitch::new();
        let identity = MarkIdentity {
            id: Some("PHONEA".into()),
            android_id: Some("aaa111".into()),
            tag: Some("tag-a".into()),
        };
        assert!(identity.matches(&phone));
        assert!(identity.matches_values(Some("PHONEA"), Some("aaa111"), Some("tag-a")));

        phone.swap();
        assert!(!identity.matches(&phone));
        assert!(!identity.matches_values(Some("PHONEA"), Some("bbb222"), Some("tag-b")));
        assert!(MarkIdentity::default().matches(&phone));
    }
}
