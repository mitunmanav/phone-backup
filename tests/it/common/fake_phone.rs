//! A phone made of files in memory. It answers the shell lines that backup, restore and Free up
//! space send, the way an Android phone's shell does, so scenario tests drive the real library
//! code with no phone. It can be unplugged or stopped partway through a backup, and it records
//! every shell line, push and install. `FakePhone::with_helper` also runs a stand-in for the
//! helper app, for contacts, calls, calendar and messages (see `fake_helper.rs`).

use super::fake_helper::{Asked, Mms, Part, Personal, serve};
use super::fake_home::FakeHome;
use phone_backup::backup::sha256;
use phone_backup::job::{Cancel, JobError};
use phone_backup::phone::{
    Device, HELPER_DUMPSYS, HELPER_UNINSTALL, Helper, Landed, Listed, Notice, Outgoing, Put, Sent,
    helper_version, pull_listed_by_streams,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, UNIX_EPOCH};

/// Where the phone keeps Phone Backup's ID for it.
pub const ID_FILE: &str = "/sdcard/.phone-backup-id";

/// The time `put` gives a file, in Unix seconds.
pub const TIME: i64 = 1_700_000_000;

/// Free space the phone reports, in bytes.
const FREE: u64 = 64 << 30;

/// Where the helper reads the picture message attachments pushed to it.
const INBOX: &str = "/sdcard/Android/data/org.phonebackup.companion/files/in";

/// The start of Android's own contact detail types.
const MIME: &str = "vnd.android.cursor.item/";

/// How a pull that goes wrong ends the job.
#[derive(Clone, Copy)]
enum Cut {
    Unplug,
    Stop,
}

#[derive(Default)]
struct State {
    /// Free space the phone says it has, when a test set one; otherwise [`FREE`].
    free: Option<u64>,
    /// What `dumpsys diskstats` prints: the phone's own count of its apps.
    diskstats: String,
    /// What `dumpsys account` prints.
    accounts: String,
    /// What `getprop` gives for these names.
    props: BTreeMap<String, String>,
    /// Every file on the phone: path to (contents, modified time).
    files: BTreeMap<String, (Vec<u8>, i64)>,
    /// Apps installed by the user, whose installers sit in `/data/app/<package>/`.
    apps: BTreeSet<String>,
    /// Apps installed only in a work profile: `pm list packages --user 0` leaves them out.
    work_apps: BTreeSet<String>,
    /// Apps of the phone's system, not the user's.
    system_apps: BTreeSet<String>,
    /// Apps turned off (`pm disable-user`).
    off_apps: BTreeSet<String>,
    /// The keyboard and the home screen, texting and phone apps in use, as the phone prints
    /// them: a keyboard as `package/service`.
    in_use: Vec<String>,
    /// How the phone is set up: its settings, sounds, default apps, Wi-Fi names and the
    /// permissions its apps were given.
    setup: Setup,
    /// The home screen app and what it holds; None on a phone that names no home screen app.
    home: Option<FakeHome>,
    /// Other Android users beside the main user 0, such as a work profile: id and name.
    extra_users: Vec<(u32, String)>,
    /// Folders whose listing fails, as an SD card that cannot be read.
    unreadable: BTreeSet<String>,
    pulls: usize,
    /// After this many whole pulls, the next copies half of each file and the job ends.
    cut: Option<(usize, Cut)>,
    pushes: usize,
    /// After this many whole pushes, the next copies half of each file and the phone is gone.
    push_cut: Option<usize>,
    /// The phone does not let Phone Backup save its ID file.
    id_refused: bool,
    gone: bool,
    stopped: bool,
    lines: Vec<String>,
    /// Files another app saves on the phone while the next push runs.
    during_push: Vec<(String, Vec<u8>)>,
    /// Files another app saves on the phone while the next pull of them runs: (contents, time).
    during_pull: BTreeMap<String, (Vec<u8>, i64)>,
    /// Files whose pulls copy only half of them.
    half_pulls: BTreeSet<String>,
    /// App installer files whose `stat` fails in the app list.
    unstat: BTreeSet<String>,
    /// Sizes a test claims for files, larger than their bytes: a file of 4 GB or more without
    /// writing 4 GB. Used by the listings only, never by a pull.
    claimed: BTreeMap<String, u64>,
    /// `content` programs started on the phone to read picture messages.
    mms_programs: usize,
    /// Times the helper app was started.
    helpers: usize,
    /// The helper app left on the phone: its versionCode, and whether it still has its
    /// permissions. None while the phone has none.
    helper_on_phone: Option<(u32, bool)>,
    /// Times the helper app was installed.
    helper_installs: usize,
    /// Reading the senders of picture messages on the phone fails, as when its provider throws.
    mms_senders_fail: bool,
    /// Files reach the phone only by push: it has no direct way (`Device::send`).
    push_only: bool,
    /// The direct way fails for every file, so each goes by push.
    direct_fails: bool,
    /// Runs once, as the first file is sent or pushed to the phone.
    before_sending: Option<Box<dyn FnOnce() + Send>>,
    /// Pushes copy only half of each file, as when the cable is pulled mid-copy.
    short_pushes: bool,
    /// Pushes change the first byte of each file, keeping its size, as a damaged copy would.
    garbled_pushes: bool,
    /// The shell has no `sha256sum`, as on some older phones.
    no_sha256sum: bool,
    /// Paths that `rm` cannot remove, with everything under them.
    stuck: BTreeSet<String>,
    /// A file another app saves at a path the moment the file there is moved away.
    on_move: BTreeMap<String, Vec<u8>>,
    /// Starts of shell lines whose answer loses its last line, as if cut short.
    cut_answers: Vec<String>,
    /// Folders `mkdir` made, empty or not.
    dirs: BTreeSet<String>,
    /// Folders where nothing can be made or saved.
    read_only: BTreeSet<String>,
    pushed: Vec<String>,
    /// The computer's path of every file pushed, in order.
    pushed_from: Vec<PathBuf>,
    /// Plain copies pushed (files in a restore's temp folder) not yet seen gone from the computer.
    copies_out: Vec<PathBuf>,
    /// For each push, how many plain copies pushed before it were still on the computer then.
    left_at_push: Vec<usize>,
    installed: Vec<Vec<String>>,
    /// The next install fails because Stop is pressed while it runs.
    stop_in_install: bool,
    /// Airplane mode as `cmd connectivity airplane-mode` reads and sets it; None on a phone
    /// whose shell cannot.
    airplane: Option<bool>,
    /// For each push, whether airplane mode was on then.
    airplane_at_push: Vec<bool>,
    /// "Stay awake while charging" (`stay_on_while_plugged_in`); None while it is not set.
    stay_on: Option<u8>,
    /// The phone does not let "stay awake while charging" be changed.
    stay_on_refused: bool,
    /// Whether a charger powers the phone, as `dumpsys battery` says; None: it says nothing.
    charging: Option<bool>,
    /// Stop is pressed on these buttons once a shell line holding this text has run.
    stop_after_line: Option<(String, Cancel)>,
    /// After this many shell lines, the phone is gone before it runs the next.
    line_cut: Option<usize>,
    /// Before the shell line with this number (from 0), another app saves the file.
    before_line: Option<(usize, String, Vec<u8>)>,
    /// Commands Free up space's delete lines may still run before the phone switches off.
    delete_commands: Option<usize>,
    /// `tar` streams the phone sent, as for a folder of small files.
    streams: usize,
    /// Files another app changes on the phone as the next stream starts: (contents, time).
    before_stream: BTreeMap<String, (Vec<u8>, i64)>,
}

pub struct FakePhone {
    serial: String,
    id: String,
    android_id: Mutex<String>,
    state: Arc<Mutex<State>>,
    /// Contacts, calls, calendar and messages; only the helper and `content query` reach them.
    personal: Arc<Mutex<Personal>>,
    /// Whether the helper app installs and answers.
    helper: bool,
}

impl State {
    /// The size a listing gives for `p`: a test's claim, else its bytes.
    fn size(&self, p: &str, bytes: &[u8]) -> u64 {
        self.claimed.get(p).copied().unwrap_or(bytes.len() as u64)
    }
}

impl Default for FakePhone {
    fn default() -> Self {
        Self::new()
    }
}

impl FakePhone {
    /// An empty phone that is plugged in.
    pub fn new() -> Self {
        FakePhone {
            serial: "fake-serial".into(),
            id: "FAKE0001".into(),
            android_id: Mutex::new("a1b2c3d4e5f60001".into()),
            state: Arc::default(),
            personal: Arc::default(),
            helper: false,
        }
    }

    /// An empty phone that is plugged in and runs the helper app, so contacts, calls, calendar
    /// and messages can be backed up and restored.
    pub fn with_helper() -> Self {
        FakePhone {
            helper: true,
            ..FakePhone::new()
        }
    }

    /// An empty phone connected over Wi-Fi: its adb serial is an address and port.
    pub fn on_wifi() -> Self {
        FakePhone {
            serial: "192.168.1.20:5555".into(),
            ..FakePhone::new()
        }
    }

    /// The same phone, joined again under adb serial `serial`: as after a Wi-Fi job ends and
    /// the phone is plugged in by USB, or Wireless debugging starts again on another port.
    pub fn joined_as(&self, serial: &str) -> Self {
        FakePhone {
            serial: serial.into(),
            id: self.id.clone(),
            android_id: Mutex::new(self.android_id.lock().unwrap().clone()),
            state: Arc::clone(&self.state),
            personal: Arc::clone(&self.personal),
            helper: self.helper,
        }
    }

    /// Gives the phone a shell that reads and switches airplane mode, as Android 11 and later
    /// have, with airplane mode `on` or off now.
    pub fn airplane_mode(&self, on: bool) {
        self.state().airplane = Some(on);
    }

    /// Whether airplane mode is on; None on a phone whose shell cannot say.
    pub fn airplane_on(&self) -> Option<bool> {
        self.state().airplane
    }

    /// For each push, whether airplane mode was on then.
    pub fn airplane_during_pushes(&self) -> Vec<bool> {
        self.state().airplane_at_push.clone()
    }

    /// Sets "stay awake while charging" as the phone keeps it; None leaves it not set.
    pub fn set_stay_on(&self, value: Option<u8>) {
        self.state().stay_on = value;
    }

    /// "Stay awake while charging" now; None while it is not set.
    pub fn stay_on(&self) -> Option<u8> {
        self.state().stay_on
    }

    /// The phone refuses to change "stay awake while charging", as some phones' makers set it.
    pub fn refuse_stay_on(&self) {
        self.state().stay_on_refused = true;
    }

    /// A charger powers the phone (true) or none does (false), as `dumpsys battery` says.
    pub fn set_charging(&self, on: bool) {
        self.state().charging = Some(on);
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn personal(&self) -> MutexGuard<'_, Personal> {
        self.personal.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Adds a contact named `name` with `details`, each `(type, value)` such as
    /// `("phone_v2", "+91 98450 12345")` or `("email_v2", "asha@example.com")`.
    pub fn add_contact(&self, name: &str, details: &[(&str, &str)]) {
        let rows: Vec<Value> = std::iter::once(("name", name))
            .chain(details.iter().copied())
            .map(|(kind, value)| json!({"mimetype": format!("{MIME}{kind}"), "data1": value}))
            .collect();
        self.personal().add_contact(&rows);
    }

    /// Adds a contact from its Android data rows, with any `data1` to `data15` columns.
    pub fn add_contact_rows(&self, rows: &[Value]) {
        self.personal().add_contact(rows);
    }

    /// Adds a contact kept in an account, its type and name split by a space ("com.google
    /// ann@x.com"; "" for the phone's own), with details as [`FakePhone::add_contact`] takes them.
    pub fn add_contact_in(&self, account: &str, name: &str, details: &[(&str, &str)]) {
        let rows: Vec<Value> = std::iter::once(("name", name))
            .chain(details.iter().copied())
            .map(|(kind, value)| json!({"mimetype": format!("{MIME}{kind}"), "data1": value}))
            .collect();
        let account = account.split_once(' ').unwrap_or_default();
        self.personal().add_contact_in(&rows, account);
    }

    /// The app of the account type `kind` keeps its contacts to itself, as WhatsApp does.
    pub fn only_reads(&self, kind: &str) {
        for row in &mut self.personal().contacts {
            if row["account_type"] == kind {
                row["read_only"] = "1".into();
            }
        }
    }

    /// Changes a number on the phone, as its user would.
    pub fn change_number(&self, from: &str, to: &str) {
        for row in &mut self.personal().contacts {
            if row["data1"] == from {
                row["data1"] = to.into();
            }
        }
    }

    /// Gives the contact called `name` a photo, its thumbnail's bytes as Base64 `photo`.
    pub fn give_photo(&self, name: &str, photo: &str) {
        self.personal().add_detail(
            name,
            |_| json!({"mimetype": format!("{MIME}photo"), "data15_base64": photo}),
        );
    }

    /// Puts the contact called `name` in the group called `title`, made when the phone has none.
    pub fn put_in_group(&self, name: &str, title: &str) {
        self.personal().add_detail(name, |personal| {
            json!({
                "mimetype": format!("{MIME}group_membership"),
                "data1": personal.group_id(title),
                "group_title": title,
            })
        });
    }

    /// Each contact with a photo as "name: photo", sorted.
    pub fn photos(&self) -> Vec<String> {
        self.details("photo", "data15_base64")
    }

    /// Each contact in a group as "name: group", sorted.
    pub fn groups(&self) -> Vec<String> {
        self.details("group_membership", "group_title")
    }

    /// Each detail of `kind` as "name: its `key`", sorted.
    fn details(&self, kind: &str, key: &str) -> Vec<String> {
        let personal = self.personal();
        let mut out: Vec<String> = personal
            .contacts
            .iter()
            .filter(|row| row["mimetype"] == format!("{MIME}{kind}"))
            .map(|row| {
                let text = |k: &str| row[k].as_str().unwrap_or("").to_string();
                format!("{}: {}", text("display_name"), text(key))
            })
            .collect();
        out.sort();
        out
    }

    /// Adds a reminder `minutes` before the event called `title`, as an alert.
    pub fn remind(&self, title: &str, minutes: i32) {
        let mut personal = self.personal();
        for event in personal.events.iter_mut().filter(|e| e["title"] == title) {
            if !event["reminders"].is_array() {
                event["reminders"] = json!([]);
            }
            if let Some(list) = event["reminders"].as_array_mut() {
                list.push(json!({"minutes": minutes.to_string(), "method": "1"}));
            }
            event["hasAlarm"] = "1".into();
        }
    }

    /// Each event with reminders as "title: minutes, minutes" (the minutes before its start),
    /// sorted.
    pub fn reminders(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .personal()
            .events
            .iter()
            .filter_map(|e| {
                let minutes: Vec<&str> = e["reminders"]
                    .as_array()?
                    .iter()
                    .filter_map(|r| r["minutes"].as_str())
                    .collect();
                Some(format!(
                    "{}: {}",
                    e["title"].as_str().unwrap_or(""),
                    minutes.join(", ")
                ))
            })
            .collect();
        out.sort();
        out
    }

    /// Adds a call with `number` at `date` (Unix milliseconds) that lasted `secs`; `kind` is
    /// Android's call type: 1 incoming, 2 outgoing, 3 missed.
    pub fn add_call(&self, number: &str, date: i64, secs: u32, kind: u8) {
        self.personal().calls.push(json!({
            "number": number,
            "date": date.to_string(),
            "duration": secs.to_string(),
            "type": kind.to_string(),
        }));
    }

    /// Adds a calendar event from `start` to `end` (Unix milliseconds); `rrule` repeats it,
    /// such as "FREQ=WEEKLY", or "" for none. A repeating event keeps a duration, not an end,
    /// as Android does.
    pub fn add_event(&self, title: &str, start: i64, end: i64, rrule: &str) {
        let mut event = json!({
            "title": title,
            "dtstart": start.to_string(),
            "allDay": "0",
            "calendar_displayName": "Personal",
        });
        if rrule.is_empty() {
            event["dtend"] = end.to_string().into();
        } else {
            event["rrule"] = rrule.into();
            event["duration"] = format!("P{}S", (end - start) / 1000).into();
        }
        self.personal().events.push(event);
    }

    /// Adds a text message with `address` at `date` (Unix milliseconds); `kind` is Android's
    /// type: 1 received, 2 sent.
    pub fn add_text(&self, address: &str, date: i64, kind: u8, body: &str) {
        self.personal().sms.push(json!({
            "address": address,
            "date": date.to_string(),
            "type": kind.to_string(),
            "body": body,
            "read": "1",
            "seen": "1",
        }));
    }

    /// Adds a picture message from `address` dated `date` (seconds) with only `text` in it.
    pub fn add_picture_text(&self, address: &str, date: i64, text: &str) {
        self.personal().mms.push(Mms {
            date: date.to_string(),
            msg_box: "1".into(),
            sub: String::new(),
            addresses: vec![(address.into(), "137".into())],
            parts: vec![Part {
                ct: "text/plain".into(),
                cl: "text_0.txt".into(),
                text: text.into(),
                bytes: Vec::new(),
            }],
        });
    }

    /// The phone hides picture message number `id` (from 1, in the order added) from the
    /// helper, as Android can hide rows from an app; `content query` still lists it.
    pub fn hide_picture_message_from_helper(&self, id: usize) {
        self.personal().hidden_mms.push(id);
    }

    /// Every read of picture message senders on the phone fails: `content query` of
    /// `content://mms/<id>/addr` prints an exception, so the line ends badly.
    pub fn fail_picture_message_senders(&self) {
        self.state().mms_senders_fail = true;
    }

    /// Adds a received picture message from `address` at `date` (Unix seconds, as Android dates
    /// them) with `text` and one picture, `name` holding `bytes`.
    pub fn add_picture_message(
        &self,
        address: &str,
        date: i64,
        text: &str,
        name: &str,
        bytes: &[u8],
    ) {
        let part = |ct: &str, cl: &str, text: &str, bytes: &[u8]| Part {
            ct: ct.into(),
            cl: cl.into(),
            text: text.into(),
            bytes: bytes.to_vec(),
        };
        self.personal().mms.push(Mms {
            date: date.to_string(),
            msg_box: "1".into(),
            sub: String::new(),
            addresses: vec![(address.into(), "137".into())],
            parts: vec![
                part("image/jpeg", name, "", bytes),
                part("text/plain", "text_0.txt", text, b""),
            ],
        });
    }

    /// Adds a picture message from `address` dated `date` (seconds) with `text` and each
    /// picture as `(name, bytes)`.
    pub fn add_picture_message_pictures(
        &self,
        address: &str,
        date: i64,
        text: &str,
        pictures: &[(&str, &[u8])],
    ) {
        let part = |ct: &str, cl: &str, text: &str, bytes: &[u8]| Part {
            ct: ct.into(),
            cl: cl.into(),
            text: text.into(),
            bytes: bytes.to_vec(),
        };
        let mut parts: Vec<Part> = pictures
            .iter()
            .map(|&(name, bytes)| part("image/jpeg", name, "", bytes))
            .collect();
        parts.push(part("text/plain", "text_0.txt", text, b""));
        self.personal().mms.push(Mms {
            date: date.to_string(),
            msg_box: "1".into(),
            sub: String::new(),
            addresses: vec![(address.into(), "137".into())],
            parts,
        });
    }

    /// Each contact as "name: detail, detail", the details sorted, the contacts sorted.
    pub fn contacts(&self) -> Vec<String> {
        let personal = self.personal();
        let mut by_id: BTreeMap<&str, (String, Vec<String>)> = BTreeMap::new();
        for row in &personal.contacts {
            let text = |k: &str| row[k].as_str().unwrap_or("").to_string();
            let entry = by_id
                .entry(row["contact_id"].as_str().unwrap_or(""))
                .or_insert_with(|| (text("display_name"), Vec::new()));
            // A photo or a group is not a detail of its own; `photos` and `groups` list them.
            let kind = row["mimetype"]
                .as_str()
                .unwrap_or("")
                .trim_start_matches(MIME);
            if !matches!(kind, "name" | "photo" | "group_membership") {
                entry.1.push(text("data1"));
            }
        }
        let mut contacts: Vec<String> = by_id
            .into_values()
            .map(|(name, mut details)| {
                details.sort();
                format!("{name}: {}", details.join(", "))
            })
            .collect();
        contacts.sort();
        contacts
    }

    /// Each call as "number date duration type", sorted.
    pub fn calls(&self) -> Vec<String> {
        lines(
            &self.personal().calls,
            &["number", "date", "duration", "type"],
        )
    }

    /// Each event as "title start end-or-duration rrule", sorted.
    pub fn events(&self) -> Vec<String> {
        let events = self.personal().events.clone();
        let mut out: Vec<String> = events
            .iter()
            .map(|e| {
                let text = |k: &str| e[k].as_str().unwrap_or("");
                let start: i64 = text("dtstart").parse().unwrap_or(0);
                let length = match text("dtend").parse::<i64>() {
                    Ok(end) => (end - start) / 1000,
                    Err(_) => text("duration")
                        .trim_start_matches('P')
                        .trim_end_matches('S')
                        .parse()
                        .unwrap_or(0),
                };
                format!("{} {start} {length}s {}", text("title"), text("rrule"))
            })
            .collect();
        out.sort();
        out
    }

    /// Each text message as "address date type body", sorted.
    pub fn texts(&self) -> Vec<String> {
        lines(&self.personal().sms, &["address", "date", "type", "body"])
    }

    /// Each picture message as "address date text" with its pictures as (name, bytes), sorted.
    pub fn picture_messages(&self) -> Vec<(String, Vec<Picture>)> {
        let personal = self.personal();
        let mut out: Vec<(String, Vec<Picture>)> = personal
            .mms
            .iter()
            .enumerate()
            .filter(|(i, _)| !personal.deleted_mms.contains(&(i + 1)))
            .map(|(_, m)| {
                let people: Vec<&str> = m.addresses.iter().map(|(a, _)| a.as_str()).collect();
                let text: Vec<&str> = m
                    .parts
                    .iter()
                    .filter(|p| p.ct == "text/plain")
                    .map(|p| p.text.as_str())
                    .collect();
                let files = m
                    .parts
                    .iter()
                    .filter(|p| p.ct != "text/plain" && p.ct != "application/smil")
                    .map(|p| (p.cl.clone(), p.bytes.clone()))
                    .collect();
                (
                    format!("{} {} {}", people.join(","), m.date, text.join(" ")),
                    files,
                )
            })
            .collect();
        out.sort();
        out
    }

    /// Puts a file on the phone at `path` (such as `/sdcard/DCIM/a.jpg`), dated `TIME`.
    pub fn put(&self, path: &str, bytes: impl AsRef<[u8]>) {
        self.put_at(path, bytes, TIME);
    }

    /// Lists `path` with `size` bytes until the file is put again or removed, whatever its
    /// contents: for a file of 4 GB or more that a test never copies.
    pub fn claim_size(&self, path: &str, size: u64) {
        self.state().claimed.insert(path.into(), size);
    }

    /// Puts a file on the phone, last changed at `mtime` (Unix seconds).
    pub fn put_at(&self, path: &str, bytes: impl AsRef<[u8]>, mtime: i64) {
        let mut s = self.state();
        s.claimed.remove(path);
        s.files
            .insert(path.into(), (bytes.as_ref().to_vec(), mtime));
    }

    /// Installs an app with its installer files `(name, contents)`.
    pub fn add_app(&self, package: &str, apks: &[(&str, &str)]) {
        let mut s = self.state();
        s.apps.insert(package.into());
        for (name, bytes) in apks {
            s.files.insert(
                format!("/data/app/{package}/{name}"),
                (bytes.as_bytes().to_vec(), TIME),
            );
        }
    }

    /// Adds an app of the phone's system, which the user did not install.
    pub fn add_system_app(&self, package: &str) {
        self.state().system_apps.insert(package.into());
    }

    /// Sets the setting `key` in `space` (system, secure or global) to `value`.
    pub fn set_setting(&self, space: &str, key: &str, value: &str) {
        self.state()
            .setup
            .settings
            .insert((space.into(), key.into()), value.into());
    }

    /// The value of the setting `key` in `space`, None when it is not set.
    pub fn setting(&self, space: &str, key: &str) -> Option<String> {
        self.state()
            .setup
            .settings
            .get(&(space.to_string(), key.to_string()))
            .cloned()
    }

    /// Turns dark mode to `mode`: yes, no or auto.
    pub fn set_night(&self, mode: &str) {
        self.state().setup.night = Some(mode.into());
    }

    pub fn night(&self) -> Option<String> {
        self.state().setup.night.clone()
    }

    /// Adds a sound file to the media store, as the phone's id `id`, and returns its address.
    pub fn add_sound(&self, id: u64, path: &str, title: &str) -> String {
        let volume = if path.starts_with("/system/") {
            "internal"
        } else {
            "external"
        };
        self.state()
            .setup
            .media
            .push((id, volume.into(), path.into(), title.into()));
        format!("content://media/{volume}/audio/media/{id}")
    }

    /// The app holding the default role `role`, such as BROWSER.
    pub fn set_default_app(&self, role: &str, app: &str) {
        self.state().setup.roles.push((role.into(), app.into()));
    }

    /// The Wi-Fi networks the phone knows, by name.
    pub fn know_wifi(&self, names: &[&str]) {
        self.state().setup.wifi = names.iter().map(|n| n.to_string()).collect();
    }

    /// The user gave the installed app `package` the permissions `perms`.
    pub fn grant(&self, package: &str, perms: &[&str]) {
        self.state()
            .setup
            .granted
            .entry(package.into())
            .or_default()
            .extend(perms.iter().map(|p| p.to_string()));
    }

    /// The permissions the app `package` was given.
    pub fn granted(&self, package: &str) -> Vec<String> {
        self.state()
            .setup
            .granted
            .get(package)
            .map(|g| g.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// The phone uses `apps` as its keyboard (`package/service`) and its home screen, texting
    /// or phone app.
    pub fn uses(&self, apps: &[&str]) {
        self.state().in_use = apps.iter().map(|a| a.to_string()).collect();
    }

    /// The phone's home screen app is `home`.
    pub fn home_screen(&self, home: FakeHome) {
        self.state().home = Some(home);
    }

    /// The apps turned off.
    pub fn apps_off(&self) -> Vec<String> {
        self.state().off_apps.iter().cloned().collect()
    }

    /// True while the user's app `package` is installed.
    pub fn has_app(&self, package: &str) -> bool {
        self.state().apps.contains(package)
    }

    /// Stop is pressed while the next app installs, so that install fails.
    pub fn stop_during_install(&self) {
        self.state().stop_in_install = true;
    }

    /// The helper adds the next batch, then hangs up without answering.
    pub fn hang_up_after_insert(&self) {
        self.personal().hang_up_after_insert = true;
    }

    /// Makes `app` the phone's messages app in place of the helper.
    pub fn messages_app(&self, app: &str) {
        self.personal().role.holder = app.into();
    }

    /// Another app is the phone's messages app, and its user lends that to the helper and takes
    /// it back when asked.
    pub fn messages_app_lent(&self) {
        let mut personal = self.personal();
        personal.role.holder = "com.example.messages".into();
        personal.role.asked = Asked::Picks;
        personal.role.switches_back = true;
    }

    /// The phone has a SIM with subscription id `id`, called `name`; `usual` when it sends texts
    /// from it unless told otherwise.
    pub fn add_sim(&self, id: &str, name: &str, usual: bool) {
        let mut sim = json!({"sub_id": id, "slot": "0", "name": name, "carrier": ""});
        if usual {
            sim["default"] = "1".into();
        }
        self.personal().sims.push(sim);
    }

    /// Android gives these results for the parts of a text to `number`; -1 is sent.
    pub fn sending_ends(&self, number: &str, results: &[i64]) {
        self.personal()
            .send_results
            .insert(number.into(), json!(results));
    }

    /// The phone does not let the helper send texts.
    pub fn refuse_sending(&self) {
        self.personal().send_denied = true;
    }

    /// Each text the helper sent: to whom, what, and the SIM's id or "" for the usual one.
    pub fn texts_sent(&self) -> Vec<(String, String, String)> {
        self.personal().sent.clone()
    }

    /// The user blocked `numbers` on the phone.
    pub fn block(&self, numbers: &[&str]) {
        let mut personal = self.personal();
        for n in numbers {
            personal
                .blocked
                .push(serde_json::json!({"original_number": n, "e164_number": ""}));
        }
    }

    /// The numbers blocked on the phone now.
    pub fn blocked_numbers(&self) -> Vec<String> {
        self.personal()
            .blocked
            .iter()
            .filter_map(|b| b["original_number"].as_str().map(String::from))
            .collect()
    }

    /// The phone's wallpaper for the screen `which` (home or lock) holds `bytes`; the helper
    /// copies it to its own folder when asked.
    pub fn wallpaper(&self, which: &str, bytes: &[u8]) {
        let file = format!(
            "/storage/emulated/0/Android/data/org.phonebackup.companion/files/out/wallpaper-{which}"
        );
        self.put(&file, bytes);
        self.personal()
            .wallpapers
            .push((which.into(), file, bytes.len() as u64));
    }

    /// The phone keeps its wallpaper from apps, as Android 13 and newer do.
    pub fn refuse_wallpaper(&self) {
        self.personal().wallpaper_refused = true;
    }

    /// Each wallpaper the helper set: which screen and the picture.
    pub fn wallpapers_set(&self) -> Vec<(String, Vec<u8>)> {
        self.personal().wallpaper_set.clone()
    }

    /// What the user does when the helper asks to become the messages app.
    pub fn user_when_asked(&self, asked: Asked) {
        self.personal().role.asked = asked;
    }

    /// The user picks the old messages app again when the phone shows its default apps.
    pub fn user_switches_back(&self) {
        self.personal().role.switches_back = true;
    }

    /// Once the helper has added messages it stops answering about the role, as when Stop cut
    /// a batch short and it is still adding it.
    pub fn helper_busy_after_adding(&self) {
        self.personal().role.quiet_after_adding = true;
    }

    /// The phone's messages app now; "Phone Backup Helper" while the helper is.
    pub fn messages_app_now(&self) -> String {
        let role = &self.personal().role;
        if role.holder.is_empty() {
            "Phone Backup Helper".into()
        } else {
            role.holder.clone()
        }
    }

    /// Each messages-app screen the phone opened, in order: "ask" or "default apps".
    pub fn role_screens(&self) -> Vec<String> {
        self.personal().role.screens.clone()
    }

    /// What the helper's notice did, in order: "backup" when opened for a backup, "closed".
    pub fn notices(&self) -> Vec<String> {
        self.personal().role.notices.clone()
    }

    /// Installs an app in the phone's work profile only.
    pub fn add_work_app(&self, package: &str) {
        self.state().work_apps.insert(package.into());
    }

    /// Gives the phone a work profile as Android user 10, as a managed profile is.
    pub fn add_work_profile(&self) {
        self.state().extra_users.push((10, "Work profile".into()));
    }

    pub fn remove(&self, path: &str) {
        let mut s = self.state();
        s.files.remove(path);
        s.claimed.remove(path);
    }

    /// The contents of the phone file at `path`.
    pub fn file(&self, path: &str) -> Option<Vec<u8>> {
        self.state().files.get(path).map(|f| f.0.clone())
    }

    /// When the phone file at `path` was last changed (Unix seconds), the date Gallery shows.
    pub fn time(&self, path: &str) -> Option<i64> {
        self.state().files.get(path).map(|f| f.1)
    }

    /// Every file path on the phone but Phone Backup's ID file, sorted: the files that are
    /// the user's.
    pub fn paths(&self) -> Vec<String> {
        let s = self.state();
        s.files.keys().filter(|p| *p != ID_FILE).cloned().collect()
    }

    /// Makes listing the folder `root` fail, as for an SD card the phone cannot read.
    pub fn unreadable(&self, root: &str) {
        self.state().unreadable.insert(root.into());
    }

    /// After `n` more whole pulls, the next one copies half of each file and the phone is gone.
    pub fn unplug_after_pulls(&self, n: usize) {
        let mut s = self.state();
        s.cut = Some((s.pulls + n, Cut::Unplug));
    }

    /// After `n` more whole pushes, the next one copies half of each file and the phone is gone.
    pub fn unplug_after_pushes(&self, n: usize) {
        let mut s = self.state();
        s.push_cut = Some(s.pushes + n);
    }

    /// Plugs the phone back in after it was unplugged.
    pub fn plug_in(&self) {
        let mut s = self.state();
        s.gone = false;
        s.cut = None;
        s.push_cut = None;
        s.line_cut = None;
        s.delete_commands = None;
    }

    /// Every folder `mkdir` made that is still there, sorted.
    pub fn folders(&self) -> Vec<String> {
        self.state().dirs.iter().cloned().collect()
    }

    /// Stop no longer counts as pressed, as when the user starts the next job.
    pub fn clear_stop(&self) {
        let mut s = self.state();
        s.stopped = false;
        s.cut = None;
    }

    /// After `n` more shell lines, the phone is gone before it runs the next.
    pub fn unplug_after_lines(&self, n: usize) {
        let mut s = self.state();
        s.line_cut = Some(s.lines.len() + n);
    }

    /// After `n` more shell lines, another app saves `bytes` at `path` before the next runs.
    pub fn save_after_lines(&self, n: usize, path: &str, bytes: impl AsRef<[u8]>) {
        let mut s = self.state();
        s.before_line = Some((s.lines.len() + n, path.into(), bytes.as_ref().to_vec()));
    }

    /// The phone switches off once Free up space's delete lines ran `n` more commands: each file
    /// takes three, moving it aside, reading it and deleting it or moving it back.
    pub fn switch_off_after_delete_commands(&self, n: usize) {
        self.state().delete_commands = Some(n);
    }

    /// After `n` more whole pulls, the next one copies half of each file and Stop counts as
    /// pressed.
    pub fn stop_after_pulls(&self, n: usize) {
        let mut s = self.state();
        s.cut = Some((s.pulls + n, Cut::Stop));
    }

    /// Another app saves `bytes` at `path` while the next push runs.
    pub fn save_during_push(&self, path: &str, bytes: impl AsRef<[u8]>) {
        self.state()
            .during_push
            .push((path.into(), bytes.as_ref().to_vec()));
    }

    /// Another app saves `bytes`, dated `mtime`, at `path` while the next pull of that file runs:
    /// the pull copies the old bytes, and the phone then lists the new file.
    pub fn save_during_pull(&self, path: &str, bytes: impl AsRef<[u8]>, mtime: i64) {
        self.state()
            .during_pull
            .insert(path.into(), (bytes.as_ref().to_vec(), mtime));
    }

    /// Another app saves `bytes` at `path`, a minute later than the file there, as the next
    /// `tar` stream starts: the backup listed the old file, and the stream sends the new one.
    pub fn change_before_stream(&self, path: &str, bytes: impl AsRef<[u8]>) {
        let mut s = self.state();
        let mtime = s.files.get(path).map_or(TIME, |(_, t)| *t) + 60;
        s.before_stream
            .insert(path.into(), (bytes.as_ref().to_vec(), mtime));
    }

    /// How many `tar` streams the phone sent.
    pub fn streams(&self) -> usize {
        self.state().streams
    }

    /// From now on, each pull of `path` copies only half of it, as when that one file fails.
    pub fn break_pull(&self, path: &str) {
        self.state().half_pulls.insert(path.into());
    }

    /// From now on, `stat` of the app installer at `path` fails in the app list.
    pub fn break_stat(&self, path: &str) {
        self.state().unstat.insert(path.into());
    }

    /// How many times the helper app was started.
    pub fn helpers_started(&self) -> usize {
        self.state().helpers
    }

    /// Leaves a helper app of `version` on the phone, as an earlier backup kept it, with its
    /// permissions or, with `granted` false, after Android took them back.
    pub fn keeps_helper(&self, version: u32, granted: bool) {
        self.state().helper_on_phone = Some((version, granted));
    }

    /// The versionCode of the helper app on the phone, if it has one.
    pub fn helper_on_phone(&self) -> Option<u32> {
        self.state().helper_on_phone.map(|(v, _)| v)
    }

    /// How many times the helper app was installed.
    pub fn helper_installs(&self) -> usize {
        self.state().helper_installs
    }

    /// How many `content` programs were started on the phone to read picture messages.
    pub fn mms_programs(&self) -> usize {
        self.state().mms_programs
    }

    /// Files reach the phone only by push, as through adb.exe alone: there is no direct way.
    pub fn push_only(&self) {
        self.state().push_only = true;
    }

    /// The direct way fails for every file sent, as when the adb server refuses it: each one
    /// goes by push after all.
    pub fn fail_direct_sends(&self) {
        self.state().direct_fails = true;
    }

    /// `then` runs once, after the restore has listed the backup and just before the first
    /// file is sent or pushed: someone changing the backup folder mid-restore.
    pub fn before_sending(&self, then: impl FnOnce() + Send + 'static) {
        self.state().before_sending = Some(Box::new(then));
    }

    /// Runs what [`FakePhone::before_sending`] was given, once.
    fn sending_starts(&self) {
        let then = self.state().before_sending.take();
        if let Some(then) = then {
            then();
        }
    }

    /// How many files were pushed from a file on this computer, not sent from the backup as
    /// they were read.
    pub fn files_pushed_from_disk(&self) -> usize {
        self.state().pushed_from.len()
    }

    /// One push or send of `files` (phone path, bytes, time), from `locals` on this computer
    /// when it is a push, with every fault the phone was told to show.
    fn arrive(&self, locals: &[PathBuf], files: Vec<(String, Vec<u8>, i64)>) -> Result<(), String> {
        let mut s = self.state();
        if s.gone {
            return Err("the phone is gone".into());
        }
        s.pushes += 1;
        let airplane = s.airplane == Some(true);
        s.airplane_at_push.push(airplane);
        s.copies_out.retain(|p| p.exists());
        let left = s.copies_out.len();
        s.left_at_push.push(left);
        let copies = locals
            .iter()
            .filter(|p| p.to_string_lossy().contains("phone-backup-push-"));
        s.copies_out.extend(copies.cloned());
        s.pushed_from.extend_from_slice(locals);
        let cut = s.push_cut.is_some_and(|n| s.pushes > n);
        for (at, bytes, mtime) in files {
            let mut bytes = match s.short_pushes || cut {
                true => bytes[..bytes.len() / 2].to_vec(),
                false => bytes,
            };
            if s.garbled_pushes
                && let Some(first) = bytes.first_mut()
            {
                *first ^= 0xff;
            }
            s.pushed.push(at.clone());
            if held(&s.read_only, &at) {
                continue;
            }
            s.files.insert(at, (bytes, mtime));
        }
        for (path, bytes) in std::mem::take(&mut s.during_push) {
            s.files.insert(path, (bytes, TIME));
        }
        if cut {
            s.gone = true;
            return Err("the phone is gone".into());
        }
        Ok(())
    }

    /// From now on, each push copies only half of every file.
    pub fn break_pushes(&self) {
        self.state().short_pushes = true;
    }

    /// From now on, each push changes the first byte of every file and keeps its size.
    pub fn garble_pushes(&self) {
        self.state().garbled_pushes = true;
    }

    /// From now on, the shell has no `sha256sum`.
    pub fn drop_sha256sum(&self) {
        self.state().no_sha256sum = true;
    }

    /// From now on, `rm` cannot remove `path` or anything under it.
    pub fn stick(&self, path: &str) {
        self.state().stuck.insert(path.into());
    }

    /// Another app saves `bytes` at `path` the moment the file there is moved away.
    pub fn save_when_moved(&self, path: &str, bytes: impl AsRef<[u8]>) {
        self.state()
            .on_move
            .insert(path.into(), bytes.as_ref().to_vec());
    }

    /// From now on, the answer to each shell line that starts with `start` loses its last line,
    /// as when the phone's answer is cut short.
    pub fn cut_answers(&self, start: &str) {
        self.state().cut_answers.push(start.into());
    }

    /// From now on, the phone says it has only `bytes` free, as a nearly full phone does.
    pub fn set_free(&self, bytes: u64) {
        self.state().free = Some(bytes);
    }

    /// Each of `accounts`, by its name and type, is signed in on the phone, and no other.
    pub fn sign_in(&self, accounts: &[(&str, &str)]) {
        let list: String = accounts
            .iter()
            .map(|(name, kind)| format!("    Account {{name={name}, type={kind}}}\n"))
            .collect();
        self.state().accounts = format!("  Accounts: {}\n{list}", accounts.len());
    }

    /// `getprop name` gives `value`.
    pub fn say_prop(&self, name: &str, value: &str) {
        self.state().props.insert(name.into(), value.into());
    }

    /// The phone counts its apps to `app`, their data to `data` and their caches to `cache` bytes.
    pub fn apps_take(&self, app: u64, data: u64, cache: u64) {
        self.state().diskstats = format!(
            "Latency: 0ms [512B Data Write]\nApp Size: {app}\nApp Data Size: {data}\nApp Cache Size: {cache}\nPhotos Size: 7\n"
        );
    }

    /// From now on, nothing can be made or saved in `folder` or under it, as on an SD card the
    /// phone mounts read-only.
    pub fn read_only(&self, folder: &str) {
        self.state().read_only.insert(folder.into());
    }

    /// Undoes `break_pushes`, `break_pull`, `break_stat` and `stick`: the phone works as it
    /// should again.
    pub fn mend(&self) {
        let mut s = self.state();
        s.short_pushes = false;
        s.half_pulls.clear();
        s.unstat.clear();
        s.stuck.clear();
    }

    /// Gives the phone another Android ID, as another phone with the same serial number has.
    pub fn set_android_id(&self, id: &str) {
        *self.android_id.lock().unwrap_or_else(|e| e.into_inner()) = id.into();
    }

    /// Makes the phone refuse Phone Backup's ID file, as a phone whose storage is full does.
    pub fn refuse_id_file(&self) {
        self.state().id_refused = true;
    }

    /// Unplugs the phone now.
    pub fn unplug(&self) {
        self.state().gone = true;
    }

    /// How many `adb pull`s the job made.
    pub fn pulls(&self) -> usize {
        self.state().pulls
    }

    /// Presses Stop on `cancel` as soon as a shell line holding `text` has run, as a user
    /// would while the phone works on it.
    pub fn stop_after_line(&self, text: &str, cancel: &Cancel) {
        self.state().stop_after_line = Some((text.into(), cancel.clone()));
    }

    /// Presses Stop if `line` is the one `stop_after_line` waits for.
    fn after_line(&self, line: &str) {
        let pressed = self
            .state()
            .stop_after_line
            .take_if(|(text, _)| line.contains(text.as_str()));
        if let Some((_, cancel)) = pressed {
            cancel.stop();
        }
    }

    /// Every shell line the job sent, in order.
    pub fn shell_lines(&self) -> Vec<String> {
        self.state().lines.clone()
    }

    /// The phone path of every file pushed, in order.
    pub fn pushed(&self) -> Vec<String> {
        self.state().pushed.clone()
    }

    /// For each push, how many plain copies pushed before it were still on the computer: the
    /// plain copies of a protected backup are deleted batch by batch.
    pub fn earlier_pushes_left(&self) -> Vec<usize> {
        self.state().left_at_push.clone()
    }

    /// The installer file names of each install, in order.
    pub fn installed(&self) -> Vec<Vec<String>> {
        self.state().installed.clone()
    }

    fn run(&self, line: &str) -> Result<String, String> {
        let mut s = self.state();
        if s.line_cut.is_some_and(|n| s.lines.len() >= n) {
            s.gone = true;
        }
        if s.gone {
            return Err("the phone is gone".into());
        }
        let number = s.lines.len();
        if let Some((_, path, bytes)) = s.before_line.take_if(|(n, ..)| *n == number) {
            s.files.insert(path, (bytes, TIME));
        }
        s.lines.push(line.into());
        // Phone Backup's ID file is read, or saved and read back, in one line.
        if line.contains(ID_FILE) {
            if let Some(tag) = line.strip_prefix("echo ").and_then(|r| r.split(' ').next())
                && !s.id_refused
            {
                s.files
                    .insert(ID_FILE.into(), (format!("{tag}\n").into_bytes(), TIME));
            }
            return Ok(match s.files.get(ID_FILE) {
                Some((b, _)) => format!("{}\n__pb_tag=1\n", String::from_utf8_lossy(b)),
                None => "__pb_tag=0\n".into(),
            });
        }
        if line == HELPER_DUMPSYS {
            return Ok(match s.helper_on_phone {
                Some((version, granted)) => dumpsys_helper(version, granted),
                None => "Unable to find package: org.phonebackup.companion\n".into(),
            });
        }
        if let Some(rest) = line.strip_prefix("cmd connectivity airplane-mode") {
            return Ok(match (s.airplane, rest.trim()) {
                // What an older phone prints for a command its shell does not have.
                (None, _) => "Unknown command: airplane-mode\n".into(),
                (Some(on), "") => format!("{}\n", if on { "enabled" } else { "disabled" }),
                (Some(_), "enable") => {
                    s.airplane = Some(true);
                    String::new()
                }
                (Some(_), "disable") => {
                    s.airplane = Some(false);
                    String::new()
                }
                _ => "Unknown command\n".into(),
            });
        }
        // A home screen app's own backup files, by the end of their names, newest first.
        if line.starts_with("find /sdcard/ -maxdepth 5 -type f \\(")
            && let Some(end) = line
                .split("-name '*")
                .nth(1)
                .and_then(|rest| rest.split('\'').next())
        {
            return Ok(s
                .files
                .iter()
                .filter(|(p, _)| {
                    p.starts_with("/sdcard/")
                        && p.ends_with(end)
                        && !p.starts_with("/sdcard/Android/")
                })
                .map(|(p, (_, t))| format!("{t} {p}\n"))
                .collect());
        }
        if line.contains("echo \"__pb_home") {
            return Ok(match &s.home {
                Some(home) => home.read_answer(),
                None => "__pb_home \n__pb_end\n".into(),
            });
        }
        if let Some(out) = setup_answer(&mut s, line) {
            return Ok(out);
        }
        if line.starts_with("settings get secure default_input_method;") {
            return Ok(s.in_use.iter().map(|a| format!("{a}\n")).collect());
        }
        if line == "dumpsys battery" {
            return Ok(s.charging.map_or(String::new(), |on| {
                format!(
                    "Current Battery Service state:\n  AC powered: false\n  USB powered: {on}\n  Wireless powered: false\n  level: 80\n"
                )
            }));
        }
        if let Some(rest) = line.strip_prefix("settings ")
            && let Some((verb, rest)) = rest.split_once(" global stay_on_while_plugged_in")
        {
            return Ok(match (verb, rest.trim().parse()) {
                ("get", _) => s.stay_on.map_or("null".into(), |v| v.to_string()) + "\n",
                ("put", Ok(_)) if s.stay_on_refused => {
                    "java.lang.SecurityException: Permission denial\n".into()
                }
                ("put", Ok(v)) => {
                    s.stay_on = Some(v);
                    String::new()
                }
                ("delete", _) => {
                    s.stay_on = None;
                    "Deleted 1 rows\n".into()
                }
                _ => "Bad argument\n".into(),
            });
        }
        // Picture messages are read with `content query`, each answer ended as `ended` makes it;
        // each `content` the line runs is a program started on the phone.
        if line.contains("content://mms/$id/addr")
            && let Some(rest) = line.split("for id in ").nth(1)
        {
            let ids: Vec<usize> = (rest.split("; do").next().unwrap_or(""))
                .split_whitespace()
                .filter_map(|id| id.trim_matches('\'').parse().ok())
                .collect();
            s.mms_programs += ids.len();
            if s.mms_senders_fail {
                return Ok("\n__pb_end=1\n".into());
            }
            return Ok(self.personal().senders_text(&ids) + "\n__pb_end=0\n");
        }
        if line.contains("content://mms --projection _id:date:msg_box:sub") {
            s.mms_programs += 2;
            return Ok(self.personal().mms_list_text() + "\n__pb_end=0\n");
        }
        if line.contains("content://mms/part --projection _id:mid:ct:cl; ") {
            return Ok(self.personal().parts_text() + "\n__pb_end=0\n");
        }
        // The end line a batch of commands prints, so a cut-off answer shows.
        if line == "settings get secure android_id" {
            let id = self.android_id.lock().unwrap_or_else(|e| e.into_inner());
            return Ok(format!("{id}\n"));
        }
        let said = match line.strip_suffix("; echo phone-backup-done") {
            Some(rest) => answer(&mut s, &self.id, rest) + "phone-backup-done\n",
            None => answer(&mut s, &self.id, line),
        };
        // Switched off in the middle of the line: what it said is lost.
        if s.gone {
            return Err("the phone is gone".into());
        }
        Ok(
            match s.cut_answers.iter().any(|c| line.starts_with(c.as_str())) {
                true => without_last_line(&said),
                false => said,
            },
        )
    }
}

impl Device for FakePhone {
    fn serial(&self) -> &str {
        &self.serial
    }

    fn id(&self) -> String {
        self.id.clone()
    }

    fn shell(&self, line: &str) -> Result<String, String> {
        let out = self.run(line);
        self.after_line(line);
        out
    }

    fn shell_to_end(&self, line: &str) -> Result<String, String> {
        let out = self.run(line);
        self.after_line(line);
        out
    }

    /// Answers only `content read` of a picture message part, ended as the backup asks.
    fn exec_out(&self, line: &str) -> Vec<u8> {
        if self.state().gone {
            return Vec::new();
        }
        let id = line
            .split("content://mms/part/")
            .nth(1)
            .and_then(|rest| rest.split(' ').next())
            .and_then(|id| id.parse().ok());
        match id.and_then(|id| self.personal().part_bytes(id)) {
            Some(mut bytes) => {
                bytes.extend_from_slice(b"\n__pb_read=0\n");
                bytes
            }
            None => b"\n__pb_read=1\n".to_vec(),
        }
    }

    fn helper(&self, put: Put, _say: &dyn Fn(&str)) -> Result<Helper, String> {
        self.state().helpers += 1;
        if !self.helper || self.state().gone {
            return Err(
                "The helper app on the phone did not answer. Unlock the phone, then try again."
                    .into(),
            );
        }
        // Installed as the job asked; a kept copy that is ready is used as it is.
        if put != Put::Ready {
            let mut s = self.state();
            s.helper_installs += 1;
            s.helper_on_phone = Some((helper_version(), true));
        }
        let state = Arc::clone(&self.state);
        let inbox = move |name: &str| {
            let s = state.lock().unwrap_or_else(|e| e.into_inner());
            s.files.get(&format!("{INBOX}/{name}")).map(|f| f.0.clone())
        };
        let (token, proof) = ("fake-token", "fake-proof");
        let port = serve(Arc::clone(&self.personal), Box::new(inbox), token, proof);
        let personal = Arc::clone(&self.personal);
        let phone = Arc::clone(&self.state);
        let shell = move |line: &str| {
            if line == HELPER_UNINSTALL {
                phone
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .helper_on_phone = None;
                return String::new();
            }
            let mut p = personal.lock().unwrap_or_else(|e| e.into_inner());
            p.role.shell(line)
        };
        Ok(Helper::connect(port, token, proof)?.on_made_up_phone(Box::new(shell)))
    }

    /// The real notice needs the helper installed on a phone; a restore goes on without it.
    fn notice(&self, _transfer: bool, _say: &dyn Fn(&str)) -> Result<Notice, String> {
        Err("No notice on a made-up phone.".into())
    }

    fn pull(&self, remotes: &[&str], to: &Path) {
        self.copy_out(remotes, to);
    }

    /// As a phone that adb's own protocol reaches: each whole copy comes with the SHA-256 of
    /// its bytes. A copy cut short comes as adb.exe would leave it, with none.
    fn pull_landed(&self, remotes: &[&str], to: &Path) -> Vec<Option<Landed>> {
        self.copy_out(remotes, to)
            .into_iter()
            .map(|whole| {
                let at = whole?;
                let sum = sha256(&at).expect("hash a pulled file");
                let file = fs::File::options()
                    .write(true)
                    .open(&at)
                    .expect("open a pulled file");
                Some(Landed { file, sum })
            })
            .collect()
    }

    /// As a phone whose `tar` passed its test: the app's own streams of small files, from a
    /// `tar` stream made of the phone's files as they are when it starts. The rest are copied
    /// alone. A phone set up to cut, stop or change a pull copies every file alone, as before.
    fn pull_listed(&self, files: &[Listed<'_>], to: &Path) -> Vec<Option<Landed>> {
        let remotes: Vec<&str> = files.iter().map(|f| f.remote).collect();
        let streams = {
            let s = self.state();
            !s.gone
                && !s.stopped
                && s.cut.is_none()
                && remotes
                    .iter()
                    .all(|r| !s.half_pulls.contains(*r) && !s.during_pull.contains_key(*r))
        };
        if !streams {
            return self.pull_landed(&remotes, to);
        }
        let mut landed = pull_listed_by_streams(files, to, &mut |dir, names| {
            let mut s = self.state();
            s.streams += 1;
            let changed = std::mem::take(&mut s.before_stream);
            s.files.extend(changed);
            Some(Box::new(std::io::Cursor::new(tar_of(&s.files, dir, names))))
        });
        let rest: Vec<usize> = (0..landed.len()).filter(|&i| landed[i].is_none()).collect();
        if !rest.is_empty() {
            let alone: Vec<&str> = rest.iter().map(|&i| remotes[i]).collect();
            for (i, copy) in rest.into_iter().zip(self.pull_landed(&alone, to)) {
                landed[i] = copy;
            }
        }
        landed
    }

    fn push(&self, locals: &[PathBuf], to: &str) -> Result<(), String> {
        self.sending_starts();
        let mut files = Vec::new();
        for local in locals {
            let bytes = fs::read(local).map_err(|e| e.to_string())?;
            let mtime = fs::metadata(local)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_secs() as i64);
            let at = match to.strip_suffix('/') {
                Some(dir) => format!(
                    "{dir}/{}",
                    local.file_name().unwrap_or_default().to_string_lossy()
                ),
                None => to.to_string(),
            };
            files.push((at, bytes, mtime));
        }
        self.arrive(locals, files)
    }

    /// Takes the files the way a push takes them, one batch a call; a file it could not read
    /// goes by push. A phone gone, or unplugged during the batch, halts every file of it.
    fn send(&self, files: &mut [Outgoing<'_>], dir: &str) -> Option<Vec<Sent>> {
        self.sending_starts();
        {
            let s = self.state();
            if s.push_only {
                return None;
            }
            if s.direct_fails {
                return Some(vec![Sent::Push; files.len()]);
            }
        }
        let (mut how, mut arriving) = (Vec::new(), Vec::new());
        for file in files.iter_mut() {
            let mut bytes = Vec::new();
            match (file.open)().and_then(|mut r| r.read_to_end(&mut bytes)) {
                Ok(_) => {
                    arriving.push((format!("{dir}{}", file.name), bytes, file.mtime));
                    how.push(Sent::Done);
                }
                Err(_) => how.push(Sent::Push),
            }
        }
        if !arriving.is_empty() && self.arrive(&[], arriving).is_err() {
            how = vec![Sent::Halted; how.len()];
        }
        Some(how)
    }

    fn install(&self, apks: &[PathBuf]) -> Result<(), String> {
        let mut s = self.state();
        if s.gone {
            return Err("the phone is gone".into());
        }
        if std::mem::take(&mut s.stop_in_install) {
            s.stopped = true;
            return Err(String::new());
        }
        let names = apks
            .iter()
            .map(|a| a.file_name().unwrap_or_default().to_string_lossy().into())
            .collect();
        s.installed.push(names);
        Ok(())
    }

    fn connected(&self) -> bool {
        !self.state().gone
    }

    fn interrupted(&self) -> Option<JobError> {
        let s = self.state();
        if s.stopped {
            Some(JobError::Stopped)
        } else if s.gone {
            Some(JobError::Disconnected)
        } else {
            None
        }
    }
}

/// A picture in a picture message: its name and bytes.
pub type Picture = (String, Vec<u8>);

/// The `keys` of each item, joined by spaces, one line per item, sorted.
fn lines(items: &[Value], keys: &[&str]) -> Vec<String> {
    let mut out: Vec<String> = items
        .iter()
        .map(|i| {
            keys.iter()
                .map(|k| i[*k].as_str().unwrap_or(""))
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect();
    out.sort();
    out
}

impl FakePhone {
    /// Copies the phone files `remotes` with their times: one file to the path `to`, unless `to`
    /// is a folder, or several into the folder `to`, as a phone's pull does. Gives where each
    /// whole copy landed; None for one missing, or cut short by a set-up cut or broken pull.
    fn copy_out(&self, remotes: &[&str], to: &Path) -> Vec<Option<PathBuf>> {
        let mut s = self.state();
        if s.gone || s.stopped {
            return remotes.iter().map(|_| None).collect();
        }
        s.pulls += 1;
        let cut = s.cut.filter(|(n, _)| s.pulls > *n).map(|(_, how)| how);
        let mut whole = Vec::with_capacity(remotes.len());
        for remote in remotes {
            let Some((bytes, mtime)) = s.files.get(*remote) else {
                whole.push(None);
                continue;
            };
            let half = cut.is_some() || s.half_pulls.contains(*remote);
            let bytes = match half {
                true => &bytes[..bytes.len() / 2],
                false => &bytes[..],
            };
            let at = match remotes {
                [_] if !to.is_dir() => to.to_path_buf(),
                _ => to.join(remote.rsplit('/').next().unwrap_or(remote)),
            };
            fs::write(&at, bytes).expect("write a pulled file");
            set_time(&at, *mtime);
            whole.push((!half).then_some(at));
        }
        for remote in remotes {
            if let Some(file) = s.during_pull.remove(*remote) {
                s.files.insert(remote.to_string(), file);
            }
        }
        match cut {
            Some(Cut::Unplug) => s.gone = true,
            Some(Cut::Stop) => s.stopped = true,
            None => {}
        }
        whole
    }
}

/// What `tar -cf - -C dir names...` sends from the phone's `files`: a ustar entry for each name
/// there, with a GNU long-name entry before a name too long for its header, as Android's
/// `tar` writes them. A name not there is left out, as `tar` skips a file it cannot read.
fn tar_of(files: &BTreeMap<String, (Vec<u8>, i64)>, dir: &str, names: &[&str]) -> Vec<u8> {
    fn header(name: &[u8], size: usize, mtime: i64, kind: u8) -> [u8; 512] {
        let mut h = [0u8; 512];
        h[..name.len().min(100)].copy_from_slice(&name[..name.len().min(100)]);
        let octal = |h: &mut [u8; 512], at: usize, len: usize, n: u64| {
            let text = format!("{n:0w$o}\0", w = len - 1);
            h[at..at + len].copy_from_slice(text.as_bytes());
        };
        octal(&mut h, 100, 8, 0o644);
        octal(&mut h, 108, 8, 0);
        octal(&mut h, 116, 8, 0);
        octal(&mut h, 124, 12, size as u64);
        octal(&mut h, 136, 12, mtime.max(0) as u64);
        h[156] = kind;
        h[257..263].copy_from_slice(b"ustar\0");
        h[263..265].copy_from_slice(b"00");
        h[148..156].fill(b' ');
        let sum: u32 = h.iter().map(|&b| u32::from(b)).sum();
        h[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
        h
    }
    fn entry(out: &mut Vec<u8>, name: &[u8], data: &[u8], mtime: i64, kind: u8) {
        out.extend_from_slice(&header(name, data.len(), mtime, kind));
        out.extend_from_slice(data);
        out.resize(out.len().div_ceil(512) * 512, 0);
    }
    let mut out = Vec::new();
    for name in names {
        let Some((bytes, mtime)) = files.get(&format!("{dir}/{name}")) else {
            continue;
        };
        if name.len() > 100 {
            let mut long = name.as_bytes().to_vec();
            long.push(0);
            entry(&mut out, b"././@LongLink", &long, 0, b'L');
        }
        entry(&mut out, name.as_bytes(), bytes, *mtime, b'0');
    }
    out.extend_from_slice(&[0; 1024]);
    out
}

fn set_time(path: &Path, mtime: i64) {
    let at = UNIX_EPOCH + Duration::from_secs(mtime.max(0) as u64);
    fs::File::options()
        .write(true)
        .open(path)
        .and_then(|f| f.set_modified(at))
        .expect("set a pulled file's time");
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// What the phone's shell prints for `line`. Lines it does not know print nothing.
fn answer(s: &mut State, id: &str, line: &str) -> String {
    let w = words(line);
    let arg = |i: usize| w.get(i).map(String::as_str).unwrap_or("");
    let under = |root: &str| format!("{}/", root.trim_end_matches('/'));
    if let Some(at) = line.find("-exec stat") {
        // The listing, found by the `find` of its file-by-file way. It lists in batches
        // instead when the phone's find and xargs pass its test; both print the same.
        let from = line[..at].rfind("find ").unwrap_or(0);
        let root = under(words(&line[from..]).get(1).map_or("", String::as_str));
        // Then the names with a line break, each ending in NUL.
        let names = |out: String| -> String {
            let broken: String = s
                .files
                .keys()
                .filter(|p| p.starts_with(&root) && p.contains(['\n', '\r']))
                .map(|p| format!("{p}\0"))
                .collect();
            format!("{out}__pb_names_start\n{broken}__pb_names_end\n")
        };
        if s.unreadable.iter().any(|u| root.starts_with(&under(u))) {
            return names(format!("find: '{root}': Input/output error\n__pb_end=1\n"));
        }
        let out: String = s
            .files
            .iter()
            .filter(|(p, _)| p.starts_with(&root))
            .map(|(p, (b, t))| format!("{} {t} {p}\n", s.size(p, b)))
            .collect();
        return names(out + "__pb_end=0\n");
    }
    if let Some(rest) = line.strip_prefix("echo; ls -1Ap ") {
        let root = words(rest.trim_end_matches("; echo __pb_end=$?"))
            .first()
            .cloned()
            .unwrap_or_default();
        let tops: std::collections::BTreeSet<String> = s
            .files
            .keys()
            .filter_map(|p| p.strip_prefix(&root))
            .map(|p| match p.split_once('/') {
                Some((folder, _)) => format!("{folder}/\n"),
                None => format!("{p}\n"),
            })
            .collect();
        return tops.into_iter().collect::<String>() + "__pb_end=0\n";
    }
    if line.starts_with("find ") && line.contains(" -type d ") {
        let root = under(arg(1));
        let mut dirs: BTreeSet<&str> = s.dirs.iter().map(String::as_str).collect();
        for path in s.files.keys() {
            let mut at = path.as_str();
            while let Some((up, _)) = at.rsplit_once('/') {
                dirs.insert(up);
                at = up;
            }
        }
        let inside = dirs.into_iter().filter(|d| d.starts_with(&root));
        return format!("{root}\n") + &inside.map(|d| format!("{d}\n")).collect::<String>();
    }
    if line.starts_with("find ") {
        let root = under(arg(1));
        // A listing that asks for its exit code gets it, and its errors.
        let ended = line.ends_with("; echo __pb_end=$?");
        if ended && s.unreadable.iter().any(|u| root.starts_with(&under(u))) {
            return format!("find: '{root}': Input/output error\n__pb_end=1\n");
        }
        let out: String = s
            .files
            .keys()
            .filter(|p| p.starts_with(&root))
            .map(|p| format!("{p}\n"))
            .collect();
        return match ended {
            true => out + "__pb_end=0\n",
            false => out,
        };
    }
    if line.starts_with("pkgs=$(pm list packages -3)") {
        let mut out = String::new();
        for pkg in &s.apps {
            let dir = format!("/data/app/{pkg}/");
            for (p, (b, t)) in s.files.iter().filter(|(p, _)| p.starts_with(&dir)) {
                out += &match s.unstat.contains(p) {
                    true => format!("__pb_app_failed {pkg}\n"),
                    false => format!("{} {t} {pkg} {p}\n", s.size(p, b)),
                };
            }
        }
        return out + "__pb_end=0\n";
    }
    if let Some(rest) = line.strip_prefix("for d in ") {
        let list = rest.split_once("; do").map_or("", |(l, _)| l);
        let mut out: String = words(list)
            .into_iter()
            .filter(|d| !s.dirs.contains(d) && !exists(s, d))
            .map(|d| format!("{d}\n"))
            .collect();
        if let Some((_, end)) = line.rsplit_once("echo ") {
            out += &format!("{}\n", end.trim());
        }
        return out;
    }
    if line.starts_with("for f in ") {
        let list = line
            .strip_prefix("for f in ")
            .and_then(|r| r.split_once("; do"))
            .map_or("", |(l, _)| l);
        let mut out: String = words(list)
            .into_iter()
            .filter(|p| exists(s, p) || s.dirs.contains(p))
            .map(|p| format!("Y {p}\n"))
            .collect();
        if let Some((_, end)) = line.rsplit_once("echo ") {
            out += &format!("{}\n", end.trim());
        }
        return out;
    }
    if line.starts_with("rm -rf ") && line.contains("[ -e ") {
        return clean_up(s, line);
    }
    if line.contains("echo HAD:") {
        return publish(s, line);
    }
    if line.contains("echo DEL:") {
        return line
            .split("; ")
            .filter(|step| step.starts_with("mv "))
            .filter_map(|step| delete_if_same(s, step))
            .collect();
    }
    if line == "ls /storage; echo __pb_end=$?" {
        let cards: BTreeSet<&str> = s
            .files
            .keys()
            .filter_map(|p| p.strip_prefix("/storage/")?.split('/').next())
            .filter(|card| !["emulated", "self"].contains(card))
            .collect();
        let mut out = "emulated\nself\n".to_string();
        for card in cards {
            out += &format!("{card}\n");
        }
        return out + "__pb_end=0\n";
    }
    match (arg(0), arg(1)) {
        ("pm", "list") if arg(2) == "users" => {
            let mut out = "Users:\n\tUserInfo{0:Owner:13} running\n".to_string();
            for (id, name) in &s.extra_users {
                out += &format!("\tUserInfo{{{id}:{name}:30}} running\n");
            }
            out
        }
        ("pm", "list") if w.iter().any(|a| a == "-s" || a == "-d") => {
            let (mut out, listed) = match w.iter().any(|a| a == "-s") {
                true => ("package:android\n".to_string(), &s.system_apps),
                false => (String::new(), &s.off_apps),
            };
            for pkg in listed {
                out += &format!("package:{pkg}\n");
            }
            if line.ends_with("; echo __pb_end=0") {
                out += "__pb_end=0\n";
            }
            out
        }
        ("pm", "list") => {
            let mut out = "package:android\n".to_string();
            for pkg in s.apps.iter().chain(&s.system_apps) {
                out += &format!("package:{pkg}\n");
            }
            // Without `--user 0` the list holds every profile's apps.
            if !line.starts_with("pm list packages --user 0") {
                for pkg in &s.work_apps {
                    out += &format!("package:{pkg}\n");
                }
            }
            if line.ends_with("; echo __pb_end=0") {
                out += "__pb_end=0\n";
            }
            out
        }
        ("pm", "uninstall") => {
            let pkg = w.last().cloned().unwrap_or_default();
            match s.apps.remove(&pkg) {
                true => {
                    let dir = format!("/data/app/{pkg}/");
                    s.files.retain(|p, _| !p.starts_with(&dir));
                    "Success\n".into()
                }
                false => "Failure [DELETE_FAILED_INTERNAL_ERROR]\n".into(),
            }
        }
        ("pm", "disable-user") | ("pm", "enable") => {
            let pkg = w.last().cloned().unwrap_or_default();
            if !s.apps.contains(&pkg) && !s.system_apps.contains(&pkg) {
                return format!("Error: Unknown package: {pkg}\n");
            }
            if arg(1) == "enable" {
                s.off_apps.remove(&pkg);
                format!("Package {pkg} new state: enabled\n")
            } else {
                s.off_apps.insert(pkg.clone());
                format!("Package {pkg} new state: disabled-user\n")
            }
        }
        ("pm", "path") => {
            let pkg = arg(2).trim_end_matches(';').to_string();
            let dir = format!("/data/app/{pkg}/");
            let mut out: String = s
                .files
                .keys()
                .filter(|p| p.starts_with(&dir))
                .map(|p| format!("package:{p}\n"))
                .collect();
            if line.ends_with("echo __pb_end=0") {
                out += "__pb_end=0\n";
            }
            out
        }
        ("stat", "-f") => format!("{} 4096\n", s.free.unwrap_or(FREE) / 4096),
        ("df", "-k") => format!(
            "Filesystem 1K-blocks Used Available Use% Mounted on\n/dev/fuse {} 0 {} 0% {}\n",
            s.free.unwrap_or(FREE) / 1024,
            s.free.unwrap_or(FREE) / 1024,
            arg(2)
        ),
        ("stat", "-c") => w[3..]
            .iter()
            .filter_map(|p| {
                let (bytes, t) = s.files.get(p)?;
                Some(match arg(2) {
                    "%s %Y %n" => format!("{} {t} {p}\n", s.size(p, bytes)),
                    _ => format!("{} {p}\n", s.size(p, bytes)),
                })
            })
            .collect(),
        ("sha256sum", _) if s.no_sha256sum => String::new(),
        ("sha256sum", "/dev/null") => format!("{}  /dev/null\n", sha256_hex(b"")),
        ("sha256sum", _) => w[1..]
            .iter()
            .filter_map(|p| Some(format!("{}  {p}\n", sha256_hex(&s.files.get(p)?.0))))
            .collect(),
        ("mkdir", "-p") => {
            for dir in w[2..].iter().filter(|d| !held(&s.read_only, d)) {
                let mut at = dir.trim_end_matches('/');
                while !at.is_empty() {
                    s.dirs.insert(at.to_string());
                    at = at.rsplit_once('/').map_or("", |(up, _)| up);
                }
            }
            String::new()
        }
        ("rm", _) => {
            // Steps joined with "; ", as the phone manager sends them.
            for step in line.split("; ").filter(|step| step.starts_with("rm ")) {
                for p in words(step).iter().skip(1).filter(|p| !p.starts_with('-')) {
                    remove(s, p);
                }
            }
            String::new()
        }
        // Only a folder with nothing in it goes.
        ("rmdir", _) => {
            for step in line.split("; ").filter(|step| step.starts_with("rmdir ")) {
                let dir = words(step).get(1).cloned().unwrap_or_default();
                let inside = format!("{dir}/");
                if !exists(s, &dir) && !s.dirs.iter().any(|d| d.starts_with(&inside)) {
                    s.dirs.remove(&dir);
                }
            }
            String::new()
        }
        ("dumpsys", "diskstats") => s.diskstats.clone(),
        ("dumpsys", "account") => s.accounts.clone(),
        ("getprop", name) if s.props.contains_key(name) => format!("{}\n", s.props[name]),
        ("mv", _) => {
            let no_clobber = w.iter().any(|a| a == "-n");
            if let [from, to] = &w[1..]
                .iter()
                .filter(|a| !a.starts_with('-'))
                .collect::<Vec<_>>()[..]
                && !(no_clobber && (exists(s, to) || s.dirs.contains(*to)))
            {
                move_path(s, from, to);
            }
            String::new()
        }
        ("getprop", "ro.build.version.sdk") => "34\n".into(),
        ("getprop", "ro.serialno") => format!("{id}\n"),
        _ => String::new(),
    }
}

/// `text` without its last line.
fn without_last_line(text: &str) -> String {
    let body = text.strip_suffix('\n').unwrap_or(text);
    match body.rfind('\n') {
        Some(at) => body[..=at].to_string(),
        None => String::new(),
    }
}

/// True when `path` is one of `folders` or inside one.
fn held(folders: &BTreeSet<String>, path: &str) -> bool {
    folders
        .iter()
        .any(|h| path == h || path.starts_with(&format!("{h}/")))
}

/// Removes the file or folder `path`, but nothing `stick` holds.
fn remove(s: &mut State, path: &str) {
    let inside = format!("{path}/");
    let stuck = s.stuck.clone();
    s.files
        .retain(|f, _| held(&stuck, f) || (f != path && !f.starts_with(&inside)));
    s.dirs
        .retain(|d| held(&stuck, d) || (d != path && !d.starts_with(&inside)));
}

/// Moves the file or folder `from`, with all inside it, to `to`.
fn move_path(s: &mut State, from: &str, to: &str) {
    let inside = format!("{from}/");
    let moved = |p: &str| format!("{to}{}", &p[from.len()..]);
    let files: Vec<(String, (Vec<u8>, i64))> = s
        .files
        .iter()
        .filter(|(p, _)| *p == from || p.starts_with(&inside))
        .map(|(p, v)| (moved(p), v.clone()))
        .collect();
    let dirs: Vec<String> = s
        .dirs
        .iter()
        .filter(|d| *d == from || d.starts_with(&inside))
        .map(|d| moved(d))
        .collect();
    remove(s, from);
    s.files.extend(files);
    s.dirs.extend(dirs);
}

/// True when the phone has the file `path`, or a folder there with files in it.
fn exists(s: &State, path: &str) -> bool {
    let inside = format!("{path}/");
    s.files.contains_key(path) || s.files.keys().any(|f| f.starts_with(&inside))
}

/// A restore's clean-up line: each step `rm -rf 'D'; [ -e 'D' ] && echo 'D'`.
fn clean_up(s: &mut State, line: &str) -> String {
    let mut out = String::new();
    for step in line.split("rm -rf ").skip(1) {
        let Some(dir) = words(step).into_iter().next() else {
            continue;
        };
        let dir = dir.trim_end_matches(';').to_string();
        remove(s, &dir);
        if exists(s, &dir) {
            out += &format!("{dir}\n");
        }
    }
    out
}

/// A restore's publish line: one `stat` of the line's copies, then a `case` step per copy
/// that moves `T` to `F` when the `stat` found `T` with the given size and no file is at `F`,
/// printing `OK:i`, or `HAD:i` when one is.
fn publish(s: &mut State, line: &str) -> String {
    // What the line's one `stat` prints for the copies it finds: `path|size`, a line each,
    // with a line break on each side as the `case`s see it.
    let mut seen = String::from("\n");
    if let Some((_, rest)) = line.split_once("s=$(stat -c '%n|%s' ")
        && let Some((args, _)) = rest.split_once(" 2>/dev/null);")
    {
        for temp in words(args) {
            if let Some((bytes, _)) = s.files.get(&temp) {
                let size = s.size(&temp, bytes);
                seen += &format!("{temp}|{size}\n");
            }
        }
    }
    seen += "\n";
    let mut out = String::new();
    for step in line.split("; case \"$nl$s$nl\" in ").skip(1) {
        // The pattern holds the copy and its size, quoted; the body names its place and step.
        let Some((pattern, body)) = step.split_once("\"$nl\"*) ") else {
            continue;
        };
        let Some((pattern, size)) = pattern
            .strip_prefix("*\"$nl\"")
            .and_then(|p| p.rsplit_once("\"|\""))
        else {
            continue;
        };
        let temp = words(pattern).into_iter().next().unwrap_or_default();
        let size = words(size).into_iter().next().unwrap_or_default();
        let w = words(body);
        let after = |key: &str| {
            let at = w.iter().position(|x| x == key)?;
            w.get(at + 1).cloned()
        };
        let (Some(to), Some(n)) = (after("-e"), after("echo")) else {
            continue;
        };
        let Some(i) = n.strip_prefix("HAD:") else {
            continue;
        };
        if !seen.contains(&format!("\n{temp}|{size}\n")) {
            continue;
        }
        if exists(s, &to) {
            out += &format!("HAD:{i}\n");
        } else if let Some(file) = s.files.remove(&temp) {
            s.files.insert(to, file);
            out += &format!("OK:{i}\n");
        }
    }
    // The batch's temp folder goes at the end of the line.
    for step in line.split("; ").filter(|step| step.starts_with("rm -rf ")) {
        if let Some(dir) = words(step).get(2) {
            remove(s, dir);
        }
    }
    out
}

/// Runs one step of Free up space's delete line: moves the file aside, removes it when its
/// SHA-256 is still the one given, and otherwise puts it back unless a new file took its name.
/// Returns what the step prints.
fn delete_if_same(s: &mut State, step: &str) -> Option<String> {
    let w = words(step);
    let (path, aside) = (w.get(1)?.clone(), w.get(2)?.clone());
    let (_, after) = step.split_once("= '")?;
    let (sum, _) = after.split_once('\'')?;
    let (_, n) = step.split_once("echo DEL:")?;
    let i: usize = n.split_whitespace().next()?.parse().ok()?;
    if !s.files.contains_key(&path) || !runs_on(s) {
        return None;
    }
    let file = s.files.remove(&path)?;
    if let Some(bytes) = s.on_move.remove(&path) {
        s.files.insert(path.clone(), (bytes, TIME));
    }
    // Off before the file was read, or before it was deleted or put back: it stays aside.
    if !runs_on(s) || !runs_on(s) {
        s.files.insert(aside, file);
        return None;
    }
    if sha256_hex(&file.0) == sum {
        return Some(format!("DEL:{i}\n"));
    }
    if s.files.contains_key(&path) {
        s.files.insert(aside, file);
        return Some(format!("KEPT:{i}\n"));
    }
    s.files.insert(path, file);
    None
}

/// Counts one command of a delete line; false once the phone has switched off.
fn runs_on(s: &mut State) -> bool {
    match &mut s.delete_commands {
        None => {}
        Some(0) => s.gone = true,
        Some(n) => *n -= 1,
    }
    !s.gone
}

/// The words of a shell line, with single quotes and backslashes taken off as the shell does.
fn words(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut word: Option<String> = None;
    let mut quoted = false;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                quoted = !quoted;
                word.get_or_insert_with(String::new);
            }
            '\\' if !quoted => {
                if let Some(next) = chars.next() {
                    word.get_or_insert_with(String::new).push(next);
                }
            }
            c if c.is_whitespace() && !quoted => out.extend(word.take()),
            c => word.get_or_insert_with(String::new).push(c),
        }
    }
    out.extend(word);
    out
}

/// What `dumpsys package` prints about a helper app of `version`, shortened to the parts the
/// app reads, with its read permissions `granted` or taken back.
fn dumpsys_helper(version: u32, granted: bool) -> String {
    let perms: String = ["READ_CONTACTS", "READ_SMS", "READ_CALL_LOG", "READ_CALENDAR"]
        .iter()
        .map(|p| format!("        android.permission.{p}: granted={granted}, flags=[ USER_SENSITIVE_WHEN_GRANTED|USER_SENSITIVE_WHEN_DENIED]\n"))
        .collect();
    format!(
        "Packages:\n  Package [org.phonebackup.companion] (7e1c2a9):\n    versionCode={version} minSdk=23 targetSdk=36\n    versionName=0.1\n    requested permissions:\n      android.permission.READ_CONTACTS\n      android.permission.READ_SMS\n    User 0: ceDataInode=0 installed=true hidden=false\n      runtime permissions:\n{perms}"
    )
}

/// How a fake phone is set up.
#[derive(Default)]
struct Setup {
    settings: BTreeMap<(String, String), String>,
    night: Option<String>,
    /// Sounds in the media store: id, volume, file and title.
    media: Vec<(u64, String, String, String)>,
    roles: Vec<(String, String)>,
    wifi: Vec<String>,
    granted: BTreeMap<String, BTreeSet<String>>,
}

/// The fake phone's answer to the setup's own commands; None for any other line.
fn setup_answer(s: &mut State, line: &str) -> Option<String> {
    if line.contains("stay_on_while_plugged_in") {
        return None;
    }
    let apps_line = line.contains("do echo \"__pb_app $p\"");
    let setup_line = line.starts_with("echo \"__pb_set ")
        || line.starts_with("settings put ")
        || line.starts_with("cmd uimode night ")
        || line.starts_with("pm grant ")
        || (line.starts_with("content query --uri ") && line.contains("audio/media"))
        || line == "pm list packages -3; echo __pb_end"
        || apps_line;
    if !setup_line {
        return None;
    }
    let mut out = String::new();
    if apps_line {
        for app in s.apps.clone() {
            out += &format!(
                "__pb_app {app}\n    versionName=1.0\n    firstInstallTime=2024-03-01 10:22:11\n    installerPackageName=com.android.vending\n    runtime permissions:\n"
            );
            for perm in s.setup.granted.get(&app).cloned().unwrap_or_default() {
                out += &format!("      {perm}: granted=true, flags=[ USER_SET ]\n");
            }
        }
        return Some(out + "__pb_end\n");
    }
    if line == "pm list packages -3; echo __pb_end" {
        for app in &s.apps {
            out += &format!("package:{app}\n");
        }
        return Some(out + "__pb_end\n");
    }
    for step in line.split("; ") {
        let w = words(step);
        let arg = |i: usize| w.get(i).map(String::as_str).unwrap_or("");
        if let Some(rest) = step.strip_prefix("echo \"__pb_set ") {
            let mut parts = rest.split(' ');
            let (space, key) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
            let value = s
                .setup
                .settings
                .get(&(space.to_string(), key.to_string()))
                .cloned()
                .unwrap_or_else(|| "null".into());
            out += &format!("__pb_set {space} {key} {value}\n");
        } else if step.starts_with("echo \"__pb_night ") {
            let mode = s.setup.night.clone().unwrap_or_else(|| "no".into());
            out += &format!("__pb_night Night mode: {mode}\n");
        } else if let Some(rest) = step.strip_prefix("echo \"__pb_sound ") {
            let key = rest.split(' ').next().unwrap_or("");
            let value = s
                .setup
                .settings
                .get(&("system".to_string(), key.to_string()))
                .cloned()
                .unwrap_or_else(|| "null".into());
            out += &format!("__pb_sound {key} {value}\n");
        } else if let Some(rest) = step.strip_prefix("echo \"__pb_role ") {
            let role = rest.split(' ').next().unwrap_or("");
            let app = s
                .setup
                .roles
                .iter()
                .find(|(r, _)| r == role)
                .map_or(String::new(), |(_, a)| format!("{a} "));
            out += &format!("__pb_role {role} {app}\n");
        } else if step.starts_with("cmd wifi list-networks") {
            out += "__pb_wifi Network Id      SSID                         Security type\n";
            for (i, name) in s.setup.wifi.iter().enumerate() {
                out +=
                    &format!("__pb_wifi {i}               {name}                     wpa2-psk\n");
            }
        } else if step.starts_with("settings put ") {
            s.setup
                .settings
                .insert((arg(2).into(), arg(3).into()), arg(4).into());
            if step.contains("&& echo __pb_done") {
                out += "__pb_done\n";
            }
        } else if step.starts_with("cmd uimode night ") {
            s.setup.night = Some(arg(3).into());
        } else if step.starts_with("pm grant ") {
            if s.apps.contains(arg(2)) {
                s.setup
                    .granted
                    .entry(arg(2).into())
                    .or_default()
                    .insert(arg(3).into());
            } else {
                out += "__pb_no\n";
            }
        } else if step.starts_with("content query --uri ") {
            // A search by file names it after --where; a reading of one sound names its id.
            match w.iter().position(|a| a == "--where") {
                Some(at) => {
                    let wanted = w.get(at + 1).map(String::as_str).unwrap_or("");
                    let path = wanted
                        .trim_start_matches("_data=")
                        .trim_matches('\'')
                        .replace("''", "'");
                    match s.setup.media.iter().find(|m| m.2 == path) {
                        Some((id, ..)) => out += &format!("Row: 0 _id={id}\n"),
                        None => out += "No result found.\n",
                    }
                }
                None => {
                    let id: u64 = arg(3)
                        .rsplit('/')
                        .next()
                        .and_then(|i| i.parse().ok())
                        .unwrap_or(0);
                    match s.setup.media.iter().find(|m| m.0 == id) {
                        Some((_, _, path, title)) => {
                            out += &format!("Row: 0 _data={path}, title={title}\n")
                        }
                        None => out += "No result found.\n",
                    }
                }
            }
        } else if step.starts_with("echo __pb_end") {
            out += "__pb_end\n";
        }
    }
    Some(out)
}
