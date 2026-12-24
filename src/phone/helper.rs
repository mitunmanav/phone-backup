//! Runs the Android helper app for one job: installed fresh, then removed again, unless the user
//! keeps it on the phone between jobs. A restore uses the kept copy when it is surely this app's
//! own and can work, and leaves it there.
//! See docs/android-design.md section 3.2.
//!
//! Three layers: installing and removing the helper (`start_with`, `Installed`, and
//! `Notice` for the screen a restore shows), the wire protocol (`Conn`, `hello`, `list_all`,
//! `insert`), and merging its answers into a backup (`fuller`, `note`, `text_rows`).

// Numbers and places in this module come from a phone or a backup, which can hold anything:
// arithmetic that could overflow and indexing that could panic are refused here.
#![cfg_attr(
    not(test),
    warn(
        clippy::arithmetic_side_effects,
        clippy::indexing_slicing,
        clippy::cast_possible_truncation
    )
)]

use crate::job::{Clock, JobError, Waited, poll_until, stopped};
use crate::password::{crypt, hex};
use crate::phone::StreamedInstall;
use crate::phone::adb::{
    NO_ADB, adb, interrupted, log_helper, logged, run_said, said_success, shell,
};
use crate::phone::conn::{Conn, Failure, LOOK, MAX_ITEMS, PROTO, Wire};
use crate::phone::link::Link;
use serde_json::Value;
use std::cell::RefCell;
use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// Empty in a build made without the Android tools; see build.rs.
pub(crate) const APK: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/helper.apk"));

pub(crate) const PACKAGE: &str = "org.phonebackup.companion";

/// True for the helper app's package, which is never saved as one of the phone's apps.
pub(crate) fn is_helper(package: &str) -> bool {
    package == PACKAGE
}

/// The port the helper listens on, on the phone.
const PORT: u16 = 47621;

/// True from when a restore asks the phone to make the helper its messages app until it has
/// handed that back or said it could not. Closing the window meanwhile leaves the helper as the
/// messages app, so the user is told to choose theirs again.
pub static HOLDS_MESSAGES_ROLE: AtomicBool = AtomicBool::new(false);

/// An open connection to the helper. Dropping it removes the helper from the phone.
pub struct Helper {
    conn: RefCell<Conn>,
    /// None for a helper this app did not install (see `connect`): nothing to open on the phone
    /// or to remove.
    installed: Option<Installed>,
    /// How long the waits for the user on the phone take (see `on_made_up_phone`).
    clock: Clock,
    /// Where the shell lines this helper runs on the phone itself go when it was not installed
    /// by this app: the made-up phone of a scenario test.
    shell: Option<Shell>,
    /// The key the helper's screens are opened with (see `service_start`).
    key: String,
    /// The backup notice is open on the phone (see `show_backup_notice`).
    notice: bool,
    /// Left on the phone after this job (see `keep`). Set once a made-up phone was told to
    /// remove it, too.
    stays: bool,
}

/// Runs a shell line on a made-up phone (an `am start` that opens a screen, or the messages-app
/// question) and gives what it printed.
pub type Shell = Box<dyn Fn(&str) -> String + Send + Sync>;

/// Removes the helper when dropped, so every way out of a job cleans up. A phone unplugged by then
/// keeps it until its next job, which starts by removing the old copy.
struct Installed {
    serial: String,
    /// The port on this computer; 0 until adb has chosen one.
    port: u16,
    /// Left on the phone: it is still the phone's messages app, and removing that leaves some
    /// phones with none.
    keep: bool,
    /// This copy was on the phone before the job, at the user's wish: leave it there if it is
    /// not the messages app.
    stays: bool,
    /// The command that closes the notice on the phone, None unless a notice is open.
    close: Option<String>,
}

impl Installed {
    /// Removes the helper from the phone now in one shell line with the messages-app question,
    /// unless it stays as the phone's messages app or was there at the user's wish. The note
    /// says so when the phone may still have it afterwards, or keeps it as the messages app.
    /// Done once: dropping it after does nothing more.
    fn remove(&mut self) -> Option<String> {
        let serial = self.serial.as_str();
        if self.port != 0 {
            let forward = format!("tcp:{}", self.port);
            let _ = logged(adb().args(["-s", serial, "forward", "--remove", &forward]));
            self.port = 0;
        }
        if self.keep {
            return None;
        }
        // Also when the user made it the messages app after this job stopped waiting for that,
        // or an earlier restore cut short left it so.
        self.keep = true;
        let line = removal_line(self.close.as_deref(), self.stays);
        let out = logged(adb().args(["-s", serial, "shell", &line])).ok();
        let said = out.as_ref().map(|o| String::from_utf8_lossy(&o.stdout));
        match read_removal(said.as_deref(), self.stays) {
            Removal::Removed => None,
            Removal::Stay(note) => note.map(str::to_string),
        }
    }
}

impl Drop for Installed {
    fn drop(&mut self) {
        let _ = self.remove();
    }
}

/// What happened to the helper at the end of a job.
#[derive(Debug, PartialEq)]
enum Removal {
    /// The helper was removed from the phone.
    Removed,
    /// It stays on the phone, with what the user is told, if anything.
    Stay(Option<&'static str>),
}

/// The one shell line that asks whether the helper is the phone's messages app and removes it
/// only after a whole answer that does not name it, in the same shell. `close` is the notice's
/// closing command, when one is open. Its three cases are the answers of `read_sms_app`
/// (Some(true), Some(false), None): it must never remove where that one gives another answer than
/// Some(false). Only standard output is asked about here, also on an old phone whose adb mixes the
/// errors in, and an answer with no small letter keeps the helper.
fn removal_line(close: Option<&str>, stays: bool) -> String {
    let close = close.map(|c| format!("{c}; ")).unwrap_or_default();
    let removal = match stays {
        true => format!("{close}echo __pb_kept=wish"),
        false => format!(
            "pm uninstall {PACKAGE}; echo __pb_list; pm list packages {PACKAGE}; echo __pb_listed=$?"
        ),
    };
    format!(
        "o=$({SMS_APP}); case $o in *{PACKAGE}*) {close}echo __pb_kept=messages;; *[a-z]*'\n'__pb_end=0) {removal};; *) {close}echo __pb_kept=unsure;; esac"
    )
}

/// What `removal_line` did on the phone, from what it printed (None: adb did not run or gave
/// up): whether the helper stays or was removed, and what the user is told when it stays. The
/// line's own words are read here, not the phone's answer about its messages app.
fn read_removal(out: Option<&str>, stays: bool) -> Removal {
    let lines: Vec<&str> = out
        .into_iter()
        .flat_map(str::lines)
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let last = lines.last().copied();
    if last == Some("__pb_kept=messages") {
        return Removal::Stay(Some(STILL_MESSAGES_APP));
    }
    if last == Some("__pb_kept=wish") {
        return Removal::Stay(None);
    }
    if last == Some("__pb_listed=0") {
        let own = format!("package:{PACKAGE}");
        let mut after_list = false;
        let mut listed = false;
        for &line in &lines {
            if line == "__pb_list" {
                after_list = true;
            } else if after_list && line == own {
                listed = true;
            }
        }
        if after_list && !listed {
            return Removal::Removed;
        }
    }
    Removal::Stay((!stays).then_some(NOT_REMOVED))
}

/// What the user hears when the helper stays because it is still the phone's messages app.
pub const STILL_MESSAGES_APP: &str = "Phone Backup Helper is still the messages app on the phone, so it stays there. In the phone's Settings, under Default apps, choose your messages app again; then you can uninstall Phone Backup Helper.";

/// What the user hears when the helper should have left the phone but may still be on it.
pub const NOT_REMOVED: &str = "Phone Backup Helper could not be removed from the phone. The next backup or restore with this phone removes it, or remove it yourself in the phone's Settings, under Apps.";

/// What the user sees while the helper installs: the phone may show a screen that waits for
/// them. A first line, then a second one under it (see `running_words` in the app).
pub const INSTALLING: &str = "Installing the helper app…\nMost phones show nothing. If yours asks, tap Install. On some phones the button says Install anyway. It is removed again at the end, unless Settings keeps it between backups.";
pub const STARTING: &str = "Starting Phone Backup Helper on the phone…\nKeep the phone unlocked.";
pub const REMOVING: &str = "Removing Phone Backup Helper from the phone…";

/// Puts the helper on the phone as `put` says, starts it and connects to it. `say` hears each
/// step for the user.
pub fn start(serial: &str, put: Put, say: &dyn Fn(&str)) -> Result<Helper, String> {
    start_with(serial, &token(), &token(), put, say)
}

/// `start` with the `token` the helper checks and the `proof` it echoes back; only the helper
/// gets the proof, so an app that took its port first cannot echo it.
fn start_with(
    serial: &str,
    token: &str,
    proof: &str,
    put: Put,
    say: &dyn Fn(&str),
) -> Result<Helper, String> {
    if APK.is_empty() {
        return Err(NO_HELPER.into());
    }
    // The copy a notice on screen put there serves this job too; the notice keeps or removes it.
    // It also keeps the notice's key, which closes the notice at the end.
    let (key, install) = borrow_notice(serial, put);
    let mut installed = Installed {
        serial: serial.to_string(),
        port: 0,
        keep: key.is_some(),
        stays: false,
        close: None,
    };
    if install {
        put_on(serial, put, say)?;
    }
    let key = key.unwrap_or_else(self::token);

    say(STARTING);
    let am = start_verb(&shell(serial, "getprop ro.build.version.sdk"));
    let start = service_start(am, &key, Some((token, proof)));
    let started = logged(adb().args(["-s", serial, "shell", &start]));
    if let Some(e) = interrupted(serial) {
        return Err(e.into());
    }
    if let Some(words) = started.as_ref().ok().and_then(am_refused) {
        return Err(format!(
            "The phone would not start Phone Backup Helper ({words}). Restart the phone, then try again."
        ));
    }

    let forward = format!("tcp:{PORT}");
    let out = logged(adb().args(["-s", serial, "forward", "tcp:0", &forward]))
        .map_err(|_| NO_FORWARD.to_string())?;
    installed.port = String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse()
        .map_err(|_| NO_FORWARD.to_string())?;
    let mut helper = match Helper::connect(installed.port, token, proof) {
        Ok(helper) => helper,
        Err(e) if e == SILENT => return Err(silent_why(serial)),
        Err(e) => return Err(e),
    };
    helper.installed = Some(installed);
    helper.key = key;
    Ok(helper)
}

/// The shell line that starts the helper's service with `am`, giving it the `key` its screens
/// are opened with and, to serve a job, the `token` it checks and the `proof` it echoes. Only
/// adb's shell may start the service, so only this computer can give the key: another app on
/// the phone that opens a screen without it is ignored. Without a token the service keeps the
/// key and stops at once.
fn service_start(am: &str, key: &str, serve: Option<(&str, &str)>) -> String {
    let mut line = format!("am {am} -n {PACKAGE}/.BridgeService --es key {key}");
    if let Some((token, proof)) = serve {
        line += &format!(" --es token {token} --es proof {proof}");
    }
    line
}

/// What the helper's notice is about.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Shown {
    Restore,
    Transfer,
    /// A backup only reads the phone: the notice keeps it awake and lets the user go on using it.
    Backup,
}

/// The `am start` arguments that open the helper's notice about `shown` or, with `done`, close
/// it.
fn notice_args(key: &str, shown: Shown, done: bool) -> String {
    let what = match (done, shown) {
        (true, _) => "--ez done true",
        (false, Shown::Restore) => "--ez transfer false",
        (false, Shown::Transfer) => "--ez transfer true",
        (false, Shown::Backup) => "--ez backup true",
    };
    format!("-n {PACKAGE}/.NoticeActivity --es key {key} {what}")
}

/// The shell line that opens the helper's notice about `shown` or, with `done`, closes it.
fn notice_line(key: &str, shown: Shown, done: bool) -> String {
    format!("am start {}", notice_args(key, shown, done))
}

/// How the helper goes on the phone for a job.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Put {
    /// Removed first, where the phone allows it, then installed: for each job unless the user
    /// keeps the helper, and for a kept copy that is missing or newer than this app's.
    Fresh,
    /// Installed over the copy the user keeps, which is older than this app's or lost its
    /// permissions: the install grants them again.
    Over,
    /// The kept copy is this app's own and can work (see `put_for`, `put_for_restore`): nothing
    /// to install.
    Ready,
}

/// The shell line a made-up phone hears when the helper leaves it at the end of a job.
pub const UNINSTALL: &str = "pm uninstall org.phonebackup.companion";

/// The shell line that describes the helper on the phone, read by `put_for`.
pub const DUMPSYS: &str = "dumpsys package org.phonebackup.companion";

/// The shell line a restore reads to see whether the kept helper is this app's own copy with
/// its permissions and enabled for the user: `DUMPSYS`, a marker, then the APK's SHA-256.
pub const RESTORE_LOOK: &str = "dumpsys package org.phonebackup.companion; echo __pb_sum; p=$(pm path org.phonebackup.companion); sha256sum \"${p#package:}\"";

/// The helper's versionCode this app carries, read from companion/build.gradle.kts when the app
/// was built (see build.rs).
pub fn carried_version() -> u32 {
    env!("HELPER_VERSION").parse().unwrap_or(0)
}

/// The SHA-256 of the helper APK this app carries, or None when it carries none.
pub fn carried_sum() -> Option<String> {
    if APK.is_empty() {
        return None;
    }
    Some(hex(&<sha2::Sha256 as sha2::Digest>::digest(APK)))
}

/// The helper's versionCode in what `DUMPSYS` printed; None when the phone has no helper or
/// did not answer.
fn version_on_phone(said: &str) -> Option<u32> {
    said.split_whitespace()
        .find_map(|word| word.strip_prefix("versionCode="))
        .and_then(|v| v.parse().ok())
}

/// The permissions the helper reads a backup with. Android 11 and later take them back from an
/// app left unused for months.
const READS: [&str; 4] = [
    "android.permission.READ_CONTACTS",
    "android.permission.READ_SMS",
    "android.permission.READ_CALL_LOG",
    "android.permission.READ_CALENDAR",
];

/// The permissions a restore needs the helper to hold, which installing it grants.
const RESTORE_PERMS: [&str; 9] = [
    "android.permission.READ_CONTACTS",
    "android.permission.READ_SMS",
    "android.permission.READ_CALL_LOG",
    "android.permission.READ_CALENDAR",
    "android.permission.WRITE_CONTACTS",
    "android.permission.WRITE_CALL_LOG",
    "android.permission.WRITE_CALENDAR",
    "android.permission.RECEIVE_SMS",
    "android.permission.RECEIVE_MMS",
];

/// A notification permission newer Androids list, which must not be taken away either.
const NOTIFICATION_PERMISSION: &str = "android.permission.POST_NOTIFICATIONS";

/// Whether what `DUMPSYS` printed shows every one of `READS` granted: a line
/// "<permission>: granted=true" for each, and none saying granted=false.
fn reads_granted(said: &str) -> bool {
    permissions_granted(said, &READS, &[])
}

/// Whether each of `required` has a line "<permission>: granted=true" and none of them, nor
/// any of `optional`, has a line saying granted=false.
fn permissions_granted(said: &str, required: &[&str], optional: &[&str]) -> bool {
    required.iter().all(|perm| {
        let (granted, denied) = permission_states(said, perm);
        granted && !denied
    }) && optional.iter().all(|perm| !permission_states(said, perm).1)
}

/// The lines of user 0's own part of a restore's `dumpsys`: after the `User 0:` line that has
/// ` installed=`, up to the next line starting with `User ` or the `__pb_sum` marker.
fn user_zero_part(said: &str) -> String {
    let mut out = String::new();
    let mut inside = false;
    for line in said.lines() {
        let trimmed = line.trim();
        if trimmed == "__pb_sum" {
            break;
        }
        if trimmed.starts_with("User ") {
            inside = trimmed.starts_with("User 0:") && trimmed.contains(" installed=");
            continue;
        }
        if inside {
            out.push_str(trimmed);
            out.push('\n');
        }
    }
    out
}

/// Whether user 0's own part has every one of `RESTORE_PERMS` granted, and none of them or
/// `POST_NOTIFICATIONS` says granted=false anywhere in the dump.
fn restore_permissions_granted(said: &str) -> bool {
    let user_zero = user_zero_part(said);
    let granted = RESTORE_PERMS
        .iter()
        .all(|perm| permission_states(&user_zero, perm).0);
    let denied = RESTORE_PERMS
        .iter()
        .chain(std::iter::once(&NOTIFICATION_PERMISSION))
        .any(|perm| permission_states(said, perm).1);
    granted && !denied
}

/// Whether `said` has a granted=true and a granted=false line for `perm`.
fn permission_states(said: &str, perm: &str) -> (bool, bool) {
    let mut granted = false;
    let mut denied = false;
    for line in said.lines() {
        if let Some(state) = line
            .trim()
            .strip_prefix(perm)
            .and_then(|rest| rest.strip_prefix(": "))
        {
            granted |= state.starts_with("granted=true");
            denied |= state.starts_with("granted=false");
        }
    }
    (granted, denied)
}

/// The SHA-256 printed after the `__pb_sum` marker, or None when there is not exactly one.
fn sum_after_marker(said: &str) -> Option<&str> {
    let mut lines = said.lines();
    lines.by_ref().find(|line| line.trim() == "__pb_sum")?;
    let mut sum = None;
    for line in lines {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if sum.is_some() {
            return None;
        }
        let hash = line.split_whitespace().next()?;
        if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        sum = Some(hash);
    }
    sum
}

/// Whether the `User 0:` line says the helper is installed, not hidden, not suspended (Android 6
/// does not say) and enabled for user 0 (enabled=0 is the default state, 1 is enabled).
fn user_zero_ready(said: &str) -> bool {
    let state = said
        .lines()
        .map(str::trim)
        .find(|line| line.starts_with("User 0:") && line.contains(" installed="));
    let has = |word: &str| state.is_some_and(|line| line.split_whitespace().any(|w| w == word));
    has("installed=true")
        && has("hidden=false")
        && !has("suspended=true")
        && (has("enabled=0") || has("enabled=1"))
}

/// How a helper the user keeps between backups goes on the phone, from what `DUMPSYS` printed
/// (None: the phone did not answer). One missing, or newer than this app's (an older Phone
/// Backup cannot install over it), goes on fresh; one older, or that lost its permissions, is
/// installed over; this app's own version with its permissions is used as it is.
pub fn put_for(said: Option<&str>) -> Put {
    let carried = carried_version();
    let Some(said) = said else {
        return Put::Fresh;
    };
    match version_on_phone(said) {
        None => Put::Fresh,
        Some(v) if v > carried => Put::Fresh,
        Some(v) if v < carried => Put::Over,
        Some(_) if reads_granted(said) => Put::Ready,
        Some(_) => Put::Over,
    }
}

/// How a kept helper goes on the phone for a restore, from what `RESTORE_LOOK` printed (None:
/// the phone did not answer). Only this app's own APK, with every permission it needs and
/// enabled for user 0, is used as it is; anything less goes on fresh.
pub fn put_for_restore(said: Option<&str>) -> Put {
    put_for_restore_with(carried_sum().as_deref(), said)
}

/// [`put_for_restore`] with this app's carried APK sum given, for a build that carries no APK.
pub fn put_for_restore_with(carried: Option<&str>, said: Option<&str>) -> Put {
    let Some(carried) = carried.filter(|sum| !sum.is_empty()) else {
        return Put::Fresh;
    };
    let Some(said) = said else {
        return Put::Fresh;
    };
    let Some(sum) = sum_after_marker(said) else {
        return Put::Fresh;
    };
    if !sum.eq_ignore_ascii_case(carried)
        || !restore_permissions_granted(said)
        || !user_zero_ready(said)
    {
        return Put::Fresh;
    }
    Put::Ready
}

/// Installs the helper as `put` says, replacing an older copy.
fn put_on(serial: &str, put: Put, say: &dyn Fn(&str)) -> Result<(), String> {
    // A copy left by an earlier job because it is still the messages app stays; the install
    // below replaces it in place, so one the phone could not answer about stays too. A copy
    // the user keeps between jobs is replaced in place as well.
    match put {
        Put::Ready => return Ok(()),
        Put::Over => {}
        Put::Fresh => {
            if removable(sms_app(serial)) {
                let _ = logged(adb().args(["-s", serial, "uninstall", PACKAGE]));
            }
        }
    }
    say(INSTALLING);
    let ended = install_helper(&Link::local(), serial, APK, || install_from_file(serial));
    // Whatever came of it, a job that Stop, a stalled phone or an unplug ended says that.
    match interrupted(serial) {
        Some(e) => Err(e.into()),
        None => ended,
    }
}

/// Puts `apk` on the phone through `link`, or calls `from_file` when the phone cannot take it
/// as a stream. A refusal is not tried again through a file.
fn install_helper(
    link: &Link,
    serial: &str,
    apk: &[u8],
    from_file: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    match link.install_from_memory(serial, "-r -g", apk) {
        StreamedInstall::Done => Ok(()),
        StreamedInstall::Refused(said) => Err(install_error(&said)),
        StreamedInstall::Halted => Err(JobError::Disconnected.into()),
        StreamedInstall::Without => from_file(),
        StreamedInstall::Damaged | StreamedInstall::Unreadable(_) => Err(install_error("")),
    }
}

/// Installs the helper APK through a temporary file with `adb install -r -g`.
fn install_from_file(serial: &str) -> Result<(), String> {
    // A name of its own: the job's token must not show up in the temp folder.
    let file = std::env::temp_dir().join(format!("phone-backup-helper-{}.apk", token()));
    crate::disk::write_whole(&file, APK)
        .map_err(|e| format!("Cannot prepare the phone helper: {e}."))?;
    // No time limit: the phone may wait for the user to confirm the install, or run a Play
    // Protect check first. Stop or an unplug still end it.
    let mut install = adb();
    install
        .args(["-s", serial, "install", "-r", "-g"])
        .arg(&file);
    let said = run_said(install);
    let _ = fs::remove_file(&file);
    let said = said.ok_or_else(|| NO_ADB.to_string())?;
    if !said_success(&said) {
        return Err(install_error(&said));
    }
    Ok(())
}

/// The helper's full-screen notice on a phone (see `Device::notice`). Dropping it closes the
/// notice and removes the helper, unless the helper is the phone's messages app or was there at
/// the user's wish.
pub struct Notice {
    installed: Installed,
    /// The key the notice was opened with, which closes it too.
    key: String,
}

/// A phone that shows a notice.
struct Showing {
    serial: String,
    key: String,
    /// The notice uses a copy the user kept: it stays unless a job puts its own copy there.
    kept: bool,
}

/// The adb serials of phones showing a notice, each with the notice's key and whether it uses
/// a copy the user kept. A helper started on one of them meanwhile uses the copy already there:
/// installing it again would close the notice, and some phones ask the user to tap Install each
/// time.
static SHOWING: Mutex<Vec<Showing>> = Mutex::new(Vec::new());

/// For `serial` and `put`: the notice's key when a helper is borrowed from it, and whether the
/// helper must be put on the phone first. No notice installs. A notice whose copy was installed
/// for this job is always borrowed; one that uses a kept copy is borrowed only for `Put::Ready`,
/// and any other put installs over it and marks the notice's copy as one the job removes.
fn borrow_notice(serial: &str, put: Put) -> (Option<String>, bool) {
    let mut list = SHOWING.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = list.iter_mut().find(|entry| entry.serial == serial) else {
        return (None, true);
    };
    let key = Some(entry.key.clone());
    if entry.kept && put != Put::Ready {
        entry.kept = false;
        return (key, true);
    }
    (key, false)
}

/// Takes the notice for `serial` off the list of phones showing one, giving whether it uses a
/// copy the user kept.
fn take_showing(serial: &str) -> Option<bool> {
    let mut list = SHOWING.lock().unwrap_or_else(|e| e.into_inner());
    let at = list.iter().position(|entry| entry.serial == serial)?;
    Some(list.remove(at).kept)
}

/// Puts the helper on the phone as `put` says and opens its notice that a restore (or, with
/// `transfer`, a transfer) is changing the phone.
pub fn notice(
    serial: &str,
    put: Put,
    transfer: bool,
    say: &dyn Fn(&str),
) -> Result<Notice, String> {
    if APK.is_empty() {
        return Err(NO_HELPER.into());
    }
    let mut installed = Installed {
        serial: serial.to_string(),
        port: 0,
        keep: false,
        stays: put == Put::Ready,
        close: None,
    };
    put_on(serial, put, say)?;
    let key = token();
    let am = start_verb(&shell(serial, "getprop ro.build.version.sdk"));
    let start = service_start(am, &key, None);
    let started = logged(adb().args(["-s", serial, "shell", &start]));
    let refused = started.as_ref().ok().and_then(am_refused).is_some();
    if refused && put == Put::Ready {
        if let Some(e) = interrupted(serial) {
            // Leave the kept copy alone: this notice was never opened.
            installed.keep = true;
            return Err(e.into());
        }
        installed.stays = false;
        put_on(serial, Put::Fresh, say)?;
        let _ = logged(adb().args(["-s", serial, "shell", &start]));
    }
    let shown = if transfer {
        Shown::Transfer
    } else {
        Shown::Restore
    };
    let open = notice_line(&key, shown, false);
    let _ = logged(adb().args(["-s", serial, "shell", &open]));
    let kept = installed.stays;
    SHOWING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(Showing {
            serial: serial.to_string(),
            key: key.clone(),
            kept,
        });
    Ok(Notice { installed, key })
}

impl Notice {
    /// Closes the notice and removes the helper now, as dropping it does, unless it stays. The
    /// note says when the phone may still have the helper afterwards, or keeps it as the
    /// messages app.
    pub fn remove(mut self) -> Option<String> {
        self.close();
        self.installed.remove()
    }

    /// Takes the phone off the list of those showing a notice, sets whether the copy stays at
    /// the user's wish and gives `installed` the command that closes it. Sends nothing itself.
    fn close(&mut self) {
        if self.installed.keep {
            return;
        }
        let serial = self.installed.serial.clone();
        if let Some(kept) = take_showing(&serial) {
            self.installed.stays = kept;
        }
        self.installed.close = Some(format!(
            "{} >/dev/null 2>&1",
            notice_line(&self.key, Shown::Restore, true)
        ));
    }
}

impl Drop for Notice {
    fn drop(&mut self) {
        self.close();
    }
}

const NO_HELPER: &str = "This copy of Phone Backup was built without its phone helper, so contacts, calls, messages and calendar cannot be read. Get Phone Backup from the Microsoft Store or GitHub.";

const NO_FORWARD: &str = "adb could not open a connection to the phone. Try again.";

/// What `hello` says when nothing answered. `start_with` then asks the phone why.
const SILENT: &str =
    "The helper app on the phone did not answer. Unlock the phone, then try again.";

/// The `am` command that starts the helper on a phone whose `getprop ro.build.version.sdk` said
/// `sdk`. Android 8 (26) and newer stop a plain service started from the computer; a phone that
/// did not say is most likely one of those.
fn start_verb(sdk: &str) -> &'static str {
    match sdk.trim().parse::<u32>() {
        Ok(..26) => "startservice",
        _ => "start-foreground-service",
    }
}

/// The field `key` of a helper answer. A field the answer leaves out reads as null, as indexing
/// a JSON value does, without indexing.
pub(super) fn field<'a>(answer: &'a Value, key: &str) -> &'a Value {
    static NULL: Value = Value::Null;
    answer.get(key).unwrap_or(&NULL)
}

/// The moment `wait` from now. A wait too long for the clock is a year, which no job waits.
pub(super) fn deadline(wait: Duration) -> Instant {
    let now = Instant::now();
    now.checked_add(wait)
        .or_else(|| now.checked_add(Duration::from_secs(365 * 24 * 3600)))
        .unwrap_or(now)
}

/// The words of `am`'s "Error: ..." line when the phone refused; phones print it on either output.
fn am_refused(out: &std::process::Output) -> Option<String> {
    start_refused(&format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    ))
}

/// The words of `am`'s "Error: ..." line, when it printed one.
fn start_refused(said: &str) -> Option<String> {
    said.lines()
        .find_map(|l| l.trim().strip_prefix("Error:"))
        .map(|w| w.trim().trim_end_matches('.').to_string())
}

/// Where the helper writes why it could not listen (see `BridgeService.serve`).
fn state_file() -> String {
    format!("/sdcard/Android/data/{PACKAGE}/files/state")
}

/// Why the helper did not answer, asked of the phone: the helper's own note that another app
/// holds its port or that Android stopped it for the day, or the helper no longer running. The plain "did not answer" otherwise.
fn silent_why(serial: &str) -> String {
    let ask = format!(
        "cat {} 2>/dev/null; echo; pidof {PACKAGE} >/dev/null; echo __pb_end=$?",
        state_file()
    );
    let said = logged(adb().args(["-s", serial, "shell", &ask]))
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    silent_words(&said).into()
}

/// `silent_why` from what the phone printed.
fn silent_words(said: &str) -> &'static str {
    if said.contains("port_in_use") {
        "Another app on the phone is using the connection Phone Backup Helper needs. Restart the phone, then try again."
    } else if said.contains("time_limit") {
        // Android 15 and later give the helper's kind of work 6 hours a day, counted again once
        // the app is opened.
        "Android paused Phone Backup Helper after hours of work today. Open Phone Backup Helper on the phone once, then try again."
    } else if said.lines().any(|l| l.trim() == "__pb_end=1") {
        // pidof found no helper running (exit 1); a phone without pidof says 127.
        "The phone closed Phone Backup Helper before it could answer. Turn off battery saver, keep the phone unlocked, then try again."
    } else {
        SILENT
    }
}

impl Helper {
    /// Connects to a helper already listening on this computer's `port` that checks `token` and
    /// echoes `proof`, such as the stand-in a scenario test runs. Nothing is installed, opened on
    /// the phone or removed afterwards.
    pub fn connect(port: u16, token: &str, proof: &str) -> Result<Helper, String> {
        let socket = hello(port, token, proof)?;
        let conn = Conn::new(socket)
            .map_err(|_| "adb could not open a connection to the phone. Try again.".to_string())?;
        Ok(Helper {
            conn: RefCell::new(conn),
            installed: None,
            clock: Clock::Real,
            shell: None,
            key: self::token(),
            notice: false,
            stays: false,
        })
    }

    /// For a scenario test: the shell lines this helper runs on the phone go to `shell` in place
    /// of a phone, and its waits for the user count time without sleeping.
    pub fn on_made_up_phone(mut self, shell: Shell) -> Helper {
        self.clock = Clock::Test;
        self.shell = Some(shell);
        self
    }

    /// How long the waits for the user on the phone take.
    pub fn clock(&self) -> Clock {
        self.clock
    }

    /// The adb serial of the phone this app installed the helper on.
    fn serial(&self) -> Option<&str> {
        self.installed.as_ref().map(|i| i.serial.as_str())
    }

    /// Runs `am start` with `args` on the phone; true when the phone took it. A made-up
    /// phone always does.
    fn open(&self, args: &str) -> bool {
        let line = format!("am start {args}");
        if let Some(serial) = self.serial() {
            return logged(adb().args(["-s", serial, "shell", &line]))
                .is_ok_and(|o| am_refused(&o).is_none());
        }
        if let Some(shell) = &self.shell {
            shell(&line);
        }
        true
    }

    /// Whether the helper is the phone's messages app. Asked of the helper, and when it does
    /// not answer (still adding a batch that Stop cut short), of the phone's settings, which
    /// answer while the phone is plugged in. None when neither answers.
    pub fn holds_sms_role(&self) -> Option<bool> {
        if let Some(role) = self.sms_role() {
            return Some(role.default);
        }
        if let Some(serial) = self.serial() {
            return sms_app(serial);
        }
        read_sms_app(self.shell.as_ref().map(|shell| shell(SMS_APP)).as_deref())
    }
}

impl Drop for Helper {
    /// Closes the backup notice and says bye, so the helper ends at once. Without bye, a helper
    /// left on the phone as its messages app keeps waiting ten minutes for this connection to go
    /// quiet before it stops. The answer is not waited for.
    fn drop(&mut self) {
        self.close_notice();
        self.bye();
        self.leave_made_up_phone();
    }
}

impl Helper {
    /// Says bye once (see `drop`).
    fn bye(&mut self) {
        let conn = self.conn.get_mut();
        if conn.broken {
            return;
        }
        let _ = conn.writer.set_write_timeout(Some(Duration::from_secs(2)));
        let _ = conn.send(&format!(r#"{{"id":"{}","op":"bye"}}"#, next_id("bye")));
        conn.broken = true;
    }

    /// On a made-up phone, tells it the helper leaves, as `Installed` removes it from a real one,
    /// unless it stays. Done once.
    fn leave_made_up_phone(&mut self) {
        if self.installed.is_some() || std::mem::replace(&mut self.stays, true) {
            return;
        }
        if let Some(shell) = &self.shell {
            shell(UNINSTALL);
        }
    }

    /// Opens the helper's notice that a backup is running, which keeps the phone's screen on
    /// until the helper is removed or dropped: either closes it. The user may still leave it.
    pub fn show_backup_notice(&mut self) {
        self.notice = self.open(&notice_args(&self.key, Shown::Backup, false));
    }

    /// Closes the backup notice, if open. Not cut short by Stop; a phone that is gone keeps it
    /// until the user leaves it. Done once.
    fn close_notice(&mut self) {
        if std::mem::take(&mut self.notice) {
            self.open(&notice_args(&self.key, Shown::Backup, true));
        }
    }

    /// Ends the helper and removes it from the phone now, as dropping it does. The note says
    /// when the phone may still have it afterwards; none when it stays on purpose, as the
    /// phone's messages app or for the restore's notice. Use it no more after.
    pub fn remove(&mut self) -> Option<String> {
        self.close_notice();
        self.bye();
        self.leave_made_up_phone();
        self.installed.as_mut().and_then(Installed::remove)
    }
}

/// What to tell the user when the phone refused to install the helper, from its words.
fn install_error(said: &str) -> String {
    if said.contains("UPDATE_INCOMPATIBLE") || said.contains("VERSION_DOWNGRADE") {
        "Another copy of Phone Backup Helper is still the messages app on the phone. In the phone's Settings, under Default apps, choose your usual messages app again, then try again.".into()
    } else if said.contains("INSUFFICIENT_STORAGE") {
        "The phone is too full to take the helper app. Free up some space on the phone, then try again.".into()
    } else {
        "The phone refused the helper app. Tap Install when the phone asks. On some phones, first turn on \"Install via USB\" in Developer options, then try again.".into()
    }
}

/// Why the phone refused to install an app, from adb's words, for the restore's list of apps
/// that did not install.
pub(crate) fn refused_why(said: &str) -> &'static str {
    let has = |words: &[&str]| words.iter().any(|w| said.contains(w));
    if has(&["INSUFFICIENT_STORAGE"]) {
        "the phone is too full"
    } else if has(&["OLDER_SDK", "requires newer sdk"]) {
        "it needs a newer Android"
    } else if has(&["NO_MATCHING_ABIS", "CPU_ABI"]) {
        "it is made for a different kind of phone"
    } else if has(&["VERSION_DOWNGRADE"]) {
        "a newer version is already on the phone"
    } else if has(&["UPDATE_INCOMPATIBLE"]) {
        "a different copy of it is already on the phone"
    } else if has(&["MISSING_SPLIT", "INVALID_APK", "PARSE_FAILED"]) {
        "its installer files in the backup are incomplete"
    } else if has(&[
        "USER_RESTRICTED",
        "canceled",
        "ABORTED",
        "VERIFICATION_FAILURE",
    ]) {
        "the phone blocked it: tap Install when the phone asks, or turn on \"Install via USB\" in Developer options"
    } else {
        "the phone refused it"
    }
}

/// 128 random bits as hex, from the operating system's random source: the token the helper
/// checks, and the proof it echoes back.
pub(crate) fn token() -> String {
    hex(&crypt::random::<16>())
}

/// Connects and proves the token; the helper proves itself by echoing `proof`. Retries because
/// the helper needs a moment to start listening; until then adb accepts the connection and
/// closes it.
fn hello(port: u16, token: &str, proof: &str) -> Result<TcpStream, String> {
    let address = SocketAddr::from(([127, 0, 0, 1], port));
    let waited = poll_until(
        Clock::Real,
        Duration::from_secs(15),
        Duration::from_millis(200),
        stopped,
        || {
            let socket = TcpStream::connect_timeout(&address, LOOK).ok()?;
            // A helper that stops reading must not hold the job here, or past Stop.
            socket.set_write_timeout(Some(HELLO_WRITE)).ok()?;
            let request = format!(r#"{{"id":1,"op":"hello","token":"{token}"}}"#);
            let answer = serde_json::from_str::<Value>(&ask(&socket, &request, stopped)).ok()?;
            (field(&answer, "ok") == true).then(|| {
                if field(&answer, "proof") == proof && field(&answer, "proto") == PROTO {
                    Ok(socket)
                } else {
                    Err("Another app on the phone answered in place of Phone Backup Helper, so nothing was sent to it. Restart the phone, then try again.".to_string())
                }
            })
        },
    );
    match waited {
        Waited::Done(said) => said,
        Waited::Cancelled => Err(JobError::Stopped.into()),
        Waited::TimedOut => Err(SILENT.into()),
    }
}

/// The shell line that asks the phone which app is its messages app, as `sms_app` reads it.
pub const SMS_APP: &str = "cmd role get-role-holders android.app.role.SMS; settings get secure sms_default_application; echo __pb_end=$?";

/// Whether the helper is the phone's messages app; None when the phone did not answer.
/// Removing it while it is leaves some phones with none. Not killed by Stop, since it decides
/// whether the helper may be removed.
fn sms_app(serial: &str) -> Option<bool> {
    let out = logged(adb().args(["-s", serial, "shell", SMS_APP])).ok();
    read_sms_app(
        out.as_ref()
            .map(|o| String::from_utf8_lossy(&o.stdout))
            .as_deref(),
    )
}

/// The answer to `sms_app`'s question, from what the phone printed (None: adb did not run).
/// Naming the helper anywhere keeps it, the safe side. Otherwise the settings command must
/// have ended well (`__pb_end=0` last) and printed something, "null" when no app holds the
/// role; an error, a cut-off answer or an empty one means the phone did not answer. Its three
/// answers (Some(true), Some(false), None) are the three cases of `removal_line`, which must never
/// remove the helper where this gives another answer than Some(false).
fn read_sms_app(out: Option<&str>) -> Option<bool> {
    let out = out?;
    if out.contains(PACKAGE) {
        return Some(true);
    }
    let mut lines: Vec<&str> = out
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if lines.pop() != Some("__pb_end=0") || lines.is_empty() {
        return None;
    }
    Some(false)
}

/// True only when the phone said the helper is not its messages app.
fn removable(holder: Option<bool>) -> bool {
    holder == Some(false)
}

/// A new id for each request whose answer can come late.
fn next_id(op: &str) -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    format!("{op}-{}", NEXT.fetch_add(1, Ordering::Relaxed))
}

/// The longest hello answer taken. The real one is under 200 bytes; an app that holds the
/// helper's port must not fill this computer's memory with a line that never ends.
const MAX_HELLO: u64 = 4096;

/// How long writing hello may take before the try is given up.
const HELLO_WRITE: Duration = Duration::from_secs(5);

/// Sends one line and returns the one line that answers it within five seconds in all; empty
/// when the connection ends, the time runs out, the line is longer than `MAX_HELLO` or `stopped`
/// says Stop was pressed, which it is asked at each look.
fn ask(mut socket: &TcpStream, request: &str, stopped: fn() -> bool) -> String {
    let mut reply = Vec::new();
    if writeln!(socket, "{request}").is_err() {
        return String::new();
    }
    let end = deadline(Duration::from_secs(5));
    let mut reader = BufReader::new(socket);
    loop {
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() || stopped() {
            return String::new();
        }
        let _ = socket.set_read_timeout(Some(left.min(LOOK)));
        let room = (MAX_HELLO + 1).saturating_sub(reply.len() as u64);
        match (&mut reader).take(room).read_until(b'\n', &mut reply) {
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Ok(_) if reply.last() == Some(&b'\n') && reply.len() as u64 <= MAX_HELLO => {
                return String::from_utf8(reply).unwrap_or_default();
            }
            _ => return String::new(),
        }
    }
}

/// The phone's messages app now, as the helper sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmsRole {
    /// The helper is the messages app.
    pub default: bool,
    /// The name of the app that is, or "" when there is none.
    pub name: String,
    /// How the user answered the latest request to make the helper the messages app, as
    /// "<request id>:granted" or "<request id>:denied"; "" before any answer.
    pub answer: String,
}

/// The helper's kind for a data file, and the keys its `content query` text holds. None for a
/// file the helper does not read.
pub fn kind_of(file: &str) -> Option<(&'static str, &'static [&'static str])> {
    Some(match file {
        "contacts.txt" => (
            "contacts",
            &["contact_id", "mimetype", "display_name", "data1"],
        ),
        "sms.txt" => ("sms", &["address", "date", "type", "body"]),
        "call_log.txt" => ("calllog", &["number", "name", "date", "duration", "type"]),
        "calendar.txt" => (
            "calendar",
            &[
                "title",
                "dtstart",
                "dtend",
                "allDay",
                "eventLocation",
                "description",
                "rrule",
            ],
        ),
        _ => return None,
    })
}

impl Helper {
    /// Every item that goes in this data file, with all its fields. None when the helper does
    /// not read that file, or unless the whole list arrived: a part must never replace the last
    /// full copy.
    pub fn read(&self, file: &str) -> Option<Vec<Value>> {
        let (kind, _) = kind_of(file)?;
        // An empty list may mean hidden: a phone can answer "nothing" without an error, so the
        // old method has to confirm it.
        self.items(kind).ok().filter(|i| !i.is_empty())
    }

    /// Everything of one kind on the phone now, even none, or why the whole list did not arrive.
    pub fn items(&self, kind: &str) -> Result<Vec<Value>, Failure> {
        let mut conn = self.conn.borrow_mut();
        // A big list takes the phone a while to start sending.
        conn.timeout(60);
        list_all(&mut conn, kind)
    }

    /// Adds one batch of items of `kind` (see `batches`) to the phone. Returns how many were
    /// added and how many failed, as the helper counts them.
    pub fn insert(&self, kind: &str, items: &[&Value]) -> Result<(usize, usize), Failure> {
        let mut conn = self.conn.borrow_mut();
        // Adding a batch of contacts, or picture messages with videos, can take the phone a while.
        conn.timeout(600);
        let id = next_id("insert");
        // Timed for the PB_LOG log: the phone adds each item on its own, and a phone run tells
        // whether adding them together would be worth it (plan 17).
        let started = Instant::now();
        let added = conn
            .reply(&insert_request(&id, kind, items), &id, true)
            .and_then(|reply| {
                let n = |key: &str| {
                    field(&reply, key)
                        .as_u64()
                        .and_then(|n| usize::try_from(n).ok())
                };
                n("inserted").zip(n("failed")).ok_or(Failure::Lost)
            });
        let said = match &added {
            Ok((inserted, failed)) => format!("{inserted} added, {failed} failed"),
            Err(why) => format!("{why:?}"),
        };
        log_helper(&["insert", kind, &items.len().to_string()], &said, started);
        added
    }

    /// The phone's messages app now; None when the phone did not answer. Not cut short by
    /// Stop: after a Stop the restore still waits for the user to switch back, and each
    /// question takes a few seconds at most.
    pub fn sms_role(&self) -> Option<SmsRole> {
        let mut conn = self.conn.borrow_mut();
        conn.timeout(5);
        let id = next_id("sms_role");
        let request = format!(r#"{{"id":"{id}","op":"sms_role"}}"#);
        let reply = conn.reply(&request, &id, false).ok()?;
        let s = |key: &str| field(&reply, key).as_str().unwrap_or("").to_string();
        Some(SmsRole {
            default: field(&reply, "default").as_bool()?,
            name: s("name"),
            answer: s("request"),
        })
    }

    /// Opens the helper's screen on the phone to ask to become its messages app for now.
    /// Returns the request's id, which `SmsRole::answer` names once the user has answered.
    pub fn ask_sms_role(&self) -> String {
        // Random, so an answer the phone kept from an earlier run never reads as this one's.
        let ask = format!("ask-{}", token());
        self.open(&sms_role_screen(&self.key, &ask));
        ask
    }

    /// Opens the helper's screen on the phone, which asks for the permissions it needs.
    pub fn ask_permissions(&self) {
        self.open(&format!("-n {PACKAGE}/.MainActivity"));
    }

    /// Opens the phone's default apps screen, where the user picks the messages app; the
    /// Settings app on phones too old to have that screen.
    /// Not killed by Stop: after a Stop the user still has to switch back.
    pub fn open_default_apps(&self) {
        if !self.open("-a android.settings.MANAGE_DEFAULT_APPS_SETTINGS") {
            self.open("-a android.settings.SETTINGS");
        }
    }

    /// Where on the phone pushed files wait for the helper to read them.
    pub fn inbox(&self) -> String {
        format!("/sdcard/Android/data/{PACKAGE}/files/in")
    }

    /// Leaves the helper on the phone after this job.
    pub fn keep(&mut self) {
        self.stays = true;
        if let Some(installed) = &mut self.installed {
            installed.keep = true;
        }
    }

    /// Leaves the helper on the phone after this job because it was there before, at the user's
    /// wish (see `Installed::stays`). The messages-app note is still said, unlike `keep`.
    pub fn stay(&mut self) {
        self.stays = true;
        if let Some(installed) = &mut self.installed {
            installed.stays = true;
        }
    }
}

/// The `am start` arguments that open the helper's screen asking to become the phone's messages
/// app, for the request `ask`. Without the `key` the screen asks nothing.
fn sms_role_screen(key: &str, ask: &str) -> String {
    format!("-n {PACKAGE}/.MainActivity --es key {key} --ez sms_role true --es ask {ask}")
}

/// Requests longer than this many bytes are not sent: the helper drops a line over 64K characters.
const MAX_REQUEST: usize = 60_000;

fn insert_request(id: &str, kind: &str, items: &[&Value]) -> String {
    use std::fmt::Write as _;
    let mut out = format!(r#"{{"id":"{id}","op":"insert","kind":"{kind}","items":["#);
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        // Writing to a String cannot fail.
        let _ = write!(out, "{item}");
    }
    out.push_str("]}");
    out
}

/// How many bytes `item` takes in a request, counted without writing it out.
fn json_len(item: &Value) -> usize {
    struct Count(usize);
    impl Write for Count {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0 = self.0.saturating_add(b.len());
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut count = Count(0);
    // Counting cannot fail, and a Value always turns into JSON.
    let _ = serde_json::to_writer(&mut count, item);
    count.0
}

/// `items` in batches of at most 200 (20 picture messages, whose files take long to copy) that
/// each fit one request. An item too big for any request is left out and returned on its own.
pub fn batches<'a>(kind: &str, items: &[&'a Value]) -> (Vec<Vec<&'a Value>>, usize) {
    let most = if kind == "mms" { 20 } else { 200 };
    // Room for the longest id `next_id` makes.
    let empty = insert_request(&format!("insert-{}", u64::MAX), kind, &[]).len();
    let (mut out, mut too_big) = (Vec::new(), 0usize);
    let (mut batch, mut size) = (Vec::new(), empty);
    for item in items {
        let len = json_len(item).saturating_add(1);
        if empty.saturating_add(len) > MAX_REQUEST {
            too_big = too_big.saturating_add(1);
            continue;
        }
        if batch.len() == most || size.saturating_add(len) > MAX_REQUEST {
            out.push(std::mem::take(&mut batch));
            size = empty;
        }
        batch.push(*item);
        size = size.saturating_add(len);
    }
    out.push(batch);
    out.retain(|b| !b.is_empty());
    (out, too_big)
}

/// What is saved of one data file: the text `content query` would print, the helper's JSON
/// when it read the file, and how many items were saved with only their text fields.
#[derive(Debug, PartialEq)]
pub struct Fuller {
    pub text: String,
    pub json: Option<String>,
    pub plain: usize,
}

/// The helper's `items`, unless the old method sees more rows: a phone can hide rows from an
/// ordinary app without saying so, and a backup must not shrink because of it. Then each row
/// the helper did not give is added to its items with the fields of `old`'s text (`keys`), so
/// no row is lost and the others keep every detail. A row the helper gave that `old` lacks is
/// one that arrived after `old` was read when it is dated after every row of `old` (by a `date`
/// key); any other such row means the two disagree beyond hiding, and `old` alone is kept.
pub fn fuller(old: String, keys: &[&str], items: Option<Vec<Value>>) -> Fuller {
    let as_old = |old: String| Fuller {
        plain: old.lines().filter(|l| l.starts_with("Row: ")).count(),
        text: old,
        json: None,
    };
    let Some(mut items) = items else {
        return Fuller {
            text: old,
            json: None,
            plain: 0,
        };
    };
    let old_rows = crate::export::records(&old, keys);
    let helper_text = text_rows(&items, keys);
    let helper_rows = crate::export::records(&helper_text, keys);
    // A message or call that came in while the backup ran is newer than all `old` gave.
    let date_at = keys.iter().position(|k| *k == "date");
    let date = |row: &Vec<String>| date_at.and_then(|i| row.get(i)?.parse::<i64>().ok());
    let newest = old_rows.iter().filter_map(date).max();
    let arrived = |row: &Vec<String>| newest.is_some_and(|n| date(row).is_some_and(|d| d > n));
    let late = helper_rows.iter().filter(|r| arrived(r)).count();
    let mut plain: usize = 0;
    if old_rows.len() > helper_rows.len().saturating_sub(late) {
        let mut left: HashMap<&Vec<String>, usize> = HashMap::new();
        for row in &old_rows {
            let n = left.entry(row).or_default();
            *n = n.saturating_add(1);
        }
        for row in &helper_rows {
            match left.get_mut(row) {
                Some(n) if *n > 0 => *n = n.saturating_sub(1),
                _ if arrived(row) => {}
                _ => return as_old(old),
            }
        }
        for row in &old_rows {
            let Some(n) = left.get_mut(row).filter(|n| **n > 0) else {
                continue;
            };
            *n = n.saturating_sub(1);
            let fields = keys.iter().zip(row).filter(|(_, v)| !v.is_empty());
            items.push(Value::Object(
                fields
                    .map(|(k, v)| (k.to_string(), v.as_str().into()))
                    .collect(),
            ));
            plain = plain.saturating_add(1);
        }
    }
    Fuller {
        // Rows added from `old` change the text; otherwise it is the helper's, made above.
        text: if plain > 0 {
            text_rows(&items, keys)
        } else {
            helper_text
        },
        json: Some(json_list(&items)),
        plain,
    }
}

/// `items` as a JSON list, one item a line, as `fuller` saves them.
fn json_list(items: &[Value]) -> String {
    use std::fmt::Write as _;
    let mut out = String::from("[\n");
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            out.push_str(",\n");
        }
        // Writing to a String cannot fail.
        let _ = write!(out, "{item}");
    }
    out.push_str("\n]\n");
    out
}

/// What the user hears when `plain` of a kind's items were saved with only their text fields.
pub fn plain_note(label: &str, plain: usize) -> Option<String> {
    (plain > 0).then(|| {
        format!(
            "{label}: {} saved with only their basic details; the phone gave Phone Backup Helper a shorter or different list.",
            crate::words::count(plain)
        )
    })
}

/// What the user must hear about one data file, given what `content query` gave (`old`), what is
/// being saved (`out`), whether it was saved, and why the helper did not start, if it did not.
pub fn note(file: &str, old: &str, out: &str, saved: bool, why: Option<&str>) -> Option<String> {
    let rows = |text: &str| text.starts_with("Row:");
    match (file, why) {
        ("contacts.txt" | "sms.txt" | "call_log.txt" | "calendar.txt", Some(why)) if !rows(out) => {
            Some(why.to_string())
        }
        // Only `content query` can show what the phone hid from the helper.
        ("sms.txt", _) if saved && !rows(old) => Some(
            "Some messages may be missing. Android can hide messages from backups, such as recent one-time codes, without saying so.".into(),
        ),
        _ => None,
    }
}

/// Reads one list to its end line, whose count must match. Its own id keeps late lines of an
/// earlier list out of this one. Each of its lines must come within the wait, however many
/// lines of other requests come between them.
fn list_all<W: Write, R: Wire>(conn: &mut Conn<W, R>, kind: &str) -> Result<Vec<Value>, Failure> {
    let id = next_id("list");
    let request = format!(r#"{{"id":"{id}","op":"list","kind":"{kind}"}}"#);
    if (conn.stopped)() {
        return Err(Failure::Stopped);
    }
    conn.send(&request)?;
    let mut items = Vec::new();
    let mut until = deadline(conn.wait);
    loop {
        let mut answer = conn.next(until, true)?;
        if field(&answer, "id") != id.as_str() {
            continue;
        }
        until = deadline(conn.wait);
        if field(&answer, "ok") == false {
            return Err(Failure::from_code(
                field(&answer, "error").as_str().unwrap_or(""),
            ));
        }
        if field(&answer, "end") == true {
            return match field(&answer, "count") == items.len() {
                true => Ok(items),
                false => Err(Failure::Lost),
            };
        }
        match answer.get_mut("item") {
            Some(_) if items.len() == MAX_ITEMS => return Err(Failure::Lost),
            Some(item) => items.push(item.take()),
            None => return Err(Failure::Lost),
        }
    }
}

/// The helper's rows in the text form `content query` prints.
pub(crate) fn text_rows(items: &[Value], keys: &[&str]) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    for (n, item) in items.iter().enumerate() {
        // Writing to a String cannot fail.
        let _ = write!(out, "Row: {n} ");
        for (i, key) in keys.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            let _ = write!(out, "{key}={}", item[*key].as_str().unwrap_or("NULL"));
        }
        out.push('\n');
    }
    out
}

/// For the fuzz targets in fuzz/: reads any text as what `content query` gave for a data file,
/// the line `@HELPER`, then all the helper sent when asked for the same (`@ID` stands for the
/// request's own id), over a connection in memory, and puts the two together as a backup does.
#[cfg(feature = "fuzzing")]
pub fn fuzz_helper(text: &str) {
    let _ = read_sms_app(Some(text));
    let (old, sent) = text.split_once("\n@HELPER\n").unwrap_or(("", text));
    // One input at a time, so the list asked for below gets the id after this one.
    let last: u64 = next_id("").trim_start_matches('-').parse().unwrap_or(0);
    let sent = sent.replace("@ID", &format!("list-{}", last.saturating_add(1)));
    let mut conn = Conn::over(std::io::sink(), std::io::Cursor::new(sent.into_bytes()));
    let items = list_all(&mut conn, "contacts").ok();
    for file in ["contacts.txt", "sms.txt", "call_log.txt", "calendar.txt"] {
        if let Some((_, keys)) = kind_of(file) {
            let _ = fuller(old.to_string(), keys, items.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::phone::wire::fake::{FakeServer, Pm, SERIAL};
    use serde_json::json;
    use std::net::TcpListener;
    use std::process::Output;

    /// A fake helper on this computer, listening on the returned port. It answers each request
    /// line with the next of `answers` (each may hold several lines; `@ID` stands for the
    /// request's own id), then hangs up.
    fn fake_port(answers: Vec<String>) -> u16 {
        let server = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = server.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (phone, _) = server.accept().unwrap();
            let mut requests = BufReader::new(phone.try_clone().unwrap());
            let mut phone = phone;
            for answer in answers {
                let mut request = String::new();
                if requests.read_line(&mut request).unwrap_or(0) == 0 {
                    return;
                }
                let id = serde_json::from_str::<Value>(&request)
                    .ok()
                    .and_then(|r| r["id"].as_str().map(String::from))
                    .unwrap_or_default();
                phone
                    .write_all(answer.replace("@ID", &id).as_bytes())
                    .unwrap();
            }
        });
        port
    }

    /// A connection to a fake helper that gives `answers`.
    fn fake(answers: &[&str]) -> Conn {
        let port = fake_port(answers.iter().map(|a| a.to_string()).collect());
        Conn::new(TcpStream::connect(("127.0.0.1", port)).unwrap()).unwrap()
    }

    fn list_from(sent: &str) -> Result<Vec<Value>, Failure> {
        list_all(&mut fake(&[sent]), "contacts")
    }

    const TWO: &str =
        "{\"id\":\"@ID\",\"item\":{\"a\":\"1\"}}\n{\"id\":\"@ID\",\"item\":{\"a\":\"2\"}}\n";

    #[test]
    fn a_whole_list_arrives() {
        let whole = format!("{TWO}{{\"id\":\"@ID\",\"end\":true,\"count\":2}}\n");
        assert_eq!(list_from(&whole).unwrap().len(), 2);
    }

    #[test]
    fn an_empty_list_is_still_a_list() {
        let empty = "{\"id\":\"@ID\",\"end\":true,\"count\":0}\n";
        assert_eq!(list_from(empty), Ok(Vec::new()));
    }

    #[test]
    fn a_list_shorter_than_its_count_is_lost() {
        let short = format!("{TWO}{{\"id\":\"@ID\",\"end\":true,\"count\":3}}\n");
        assert_eq!(list_from(&short), Err(Failure::Lost));
    }

    #[test]
    fn a_list_without_its_end_line_is_lost() {
        assert_eq!(list_from(TWO), Err(Failure::Lost));
    }

    #[test]
    fn a_list_cut_mid_line_is_lost() {
        assert_eq!(
            list_from("{\"id\":\"@ID\",\"item\":{\"a\":\"1"),
            Err(Failure::Lost)
        );
    }

    #[test]
    fn an_answer_line_longer_than_the_limit_is_lost_not_kept() {
        let long = format!(
            "{{\"id\":\"@ID\",\"item\":{{\"a\":\"{}\"}}}}\n{{\"id\":\"@ID\",\"end\":true,\"count\":1}}\n",
            "x".repeat(200)
        );
        let mut conn = fake(&[&long]);
        conn.most = 100;

        assert_eq!(list_all(&mut conn, "contacts"), Err(Failure::Lost));
    }

    #[test]
    fn a_refused_list_says_permission_was_denied() {
        let denied = "{\"id\":\"@ID\",\"ok\":false,\"error\":\"permission_denied\"}\n";
        assert_eq!(list_from(denied), Err(Failure::Denied));
    }

    #[test]
    fn a_failed_query_keeps_its_error_code() {
        let failed = "{\"id\":\"@ID\",\"ok\":false,\"error\":\"query_failed\"}\n";
        assert_eq!(
            list_from(failed),
            Err(Failure::Failed("query_failed".into()))
        );
    }

    #[test]
    fn lines_of_an_earlier_list_are_not_counted() {
        let late = "{\"id\":\"list-old\",\"item\":{}}\n{\"id\":\"@ID\",\"end\":true,\"count\":0}\n";
        assert_eq!(list_from(late), Ok(Vec::new()));
    }

    /// An answer that came too late for its request must not be read as the next one's.
    #[test]
    fn late_answers_are_skipped() {
        let late = r#"{"id":"insert-0","ok":true,"inserted":200,"failed":0}"#;
        let answer = format!("{late}\n{{\"id\":\"@ID\",\"ok\":true,\"default\":false}}\n");
        let mut conn = fake(&[&answer]);
        let id = next_id("sms_role");
        let request = format!(r#"{{"id":"{id}","op":"sms_role"}}"#);
        assert_eq!(conn.reply(&request, &id, true).unwrap()["default"], false);
    }

    #[test]
    fn a_helper_that_talks_but_never_answers_is_given_up_on() {
        let server = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = server.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (mut phone, _) = server.accept().unwrap();
            // Lines for some other request, without end, until the connection closes.
            while phone.write_all(b"{\"id\":\"other\",\"ok\":true}\n").is_ok() {}
        });
        let mut conn = Conn::new(TcpStream::connect(("127.0.0.1", port)).unwrap()).unwrap();
        conn.wait = Duration::from_millis(200);

        assert_eq!(
            conn.reply(r#"{"id":"r-1","op":"sms_role"}"#, "r-1", true),
            Err(Failure::Lost)
        );
    }

    /// A fake helper that accepts the connection, then sends `lines` forever without reading.
    fn chatty(lines: &'static [u8]) -> Conn {
        let server = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = server.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (mut phone, _) = server.accept().unwrap();
            while phone.write_all(lines).is_ok() {}
        });
        Conn::new(TcpStream::connect(("127.0.0.1", port)).unwrap()).unwrap()
    }

    /// A fake helper that accepts the connection and then says nothing until it closes.
    fn silent() -> (Conn, TcpListener) {
        let server = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = server.local_addr().unwrap().port();
        let conn = Conn::new(TcpStream::connect(("127.0.0.1", port)).unwrap()).unwrap();
        (conn, server)
    }

    /// How many times the silent helper's test has looked at Stop.
    static STOP_LOOKS: AtomicU64 = AtomicU64::new(0);

    #[test]
    fn stop_ends_the_wait_for_a_silent_helper() {
        let (mut conn, _server) = silent();
        conn.timeout(600);
        // Pressed after the request went out and the helper stayed silent for two looks.
        conn.stopped = || STOP_LOOKS.fetch_add(1, Ordering::Relaxed) >= 3;
        let asked = Instant::now();

        let answer = conn.reply(r#"{"id":"insert-1","op":"insert"}"#, "insert-1", true);

        assert_eq!(answer, Err(Failure::Stopped));
        assert!(
            asked.elapsed() < Duration::from_secs(5),
            "{:?}",
            asked.elapsed()
        );
    }

    #[test]
    fn a_request_made_after_stop_is_not_sent() {
        let (mut conn, server) = silent();
        conn.stopped = || true;

        let answer = conn.reply(r#"{"id":"insert-2","op":"insert"}"#, "insert-2", true);

        assert_eq!(answer, Err(Failure::Stopped));
        let (phone, _) = server.accept().unwrap();
        phone
            .set_read_timeout(Some(Duration::from_millis(200)))
            .unwrap();
        let mut sent = String::new();
        let _ = BufReader::new(phone).read_line(&mut sent);
        assert_eq!(sent, "");
    }

    #[test]
    fn the_messages_app_is_still_asked_after_stop() {
        let mut conn = fake(&["{\"id\":\"@ID\",\"ok\":true,\"default\":true,\"name\":\"\"}\n"]);
        conn.stopped = || true;
        let helper = Helper {
            conn: RefCell::new(conn),
            installed: None,
            clock: Clock::Real,
            shell: None,
            key: token(),
            notice: false,
            stays: false,
        };

        let role = helper.sms_role();

        assert_eq!(role.map(|r| r.default), Some(true));
    }

    #[test]
    fn nothing_is_read_after_an_answer_line_longer_than_the_limit() {
        let long = format!(
            "{{\"id\":\"@ID\",\"x\":\"{}\"}}\n{{\"id\":\"r-9\",\"ok\":true}}\n",
            "x".repeat(200)
        );
        let mut conn = fake(&[&long]);
        conn.most = 100;

        assert_eq!(
            conn.reply(r#"{"id":"r-8"}"#, "r-8", true),
            Err(Failure::Lost)
        );
        // The rest of the long line and the line after it are never taken as an answer.
        let until = Instant::now() + Duration::from_secs(1);
        assert_eq!(conn.next(until, true), Err(Failure::Lost));
    }

    #[test]
    fn a_list_gives_up_when_only_other_lines_come() {
        let mut conn = chatty(b"{\"id\":\"other\",\"item\":{}}\n");
        conn.wait = Duration::from_millis(300);
        let asked = Instant::now();

        assert_eq!(list_all(&mut conn, "contacts"), Err(Failure::Lost));
        assert!(
            asked.elapsed() < Duration::from_secs(5),
            "{:?}",
            asked.elapsed()
        );
    }

    /// How many times the silent hello's test has looked at Stop.
    static HELLO_STOP_LOOKS: AtomicU64 = AtomicU64::new(0);

    #[test]
    fn stop_ends_the_wait_for_a_hello_answer() {
        let server = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let socket = TcpStream::connect(server.local_addr().unwrap()).unwrap();
        // Pressed once hello went out and the helper stayed silent for two looks.
        let pressed = || HELLO_STOP_LOOKS.fetch_add(1, Ordering::Relaxed) >= 2;
        let asked = Instant::now();

        assert_eq!(ask(&socket, r#"{"id":1,"op":"hello"}"#, pressed), "");
        assert!(HELLO_STOP_LOOKS.load(Ordering::Relaxed) >= 3);
        assert!(
            asked.elapsed() < Duration::from_secs(4),
            "{:?}",
            asked.elapsed()
        );
    }

    #[test]
    fn a_hello_answer_that_never_ends_is_not_kept() {
        let server = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = server.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (mut phone, _) = server.accept().unwrap();
            while phone.write_all(&[b'x'; 1024]).is_ok() {}
        });
        let socket = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let asked = Instant::now();

        assert_eq!(ask(&socket, r#"{"id":1,"op":"hello"}"#, || false), "");
        assert!(
            asked.elapsed() < Duration::from_secs(5),
            "{:?}",
            asked.elapsed()
        );
    }

    #[test]
    fn a_helper_closed_by_this_app_hears_bye() {
        let (conn, server) = silent();
        drop(Helper {
            conn: RefCell::new(conn),
            installed: None,
            clock: Clock::Real,
            shell: None,
            key: token(),
            notice: false,
            stays: false,
        });

        let (phone, _) = server.accept().unwrap();
        let mut said = String::new();
        BufReader::new(phone).read_line(&mut said).unwrap();
        assert!(said.contains(r#""op":"bye""#), "{said}");
    }

    #[test]
    fn an_error_answer_to_an_insert_is_its_failure() {
        let mut conn = fake(&["{\"id\":\"@ID\",\"ok\":false,\"error\":\"unknown_kind\"}\n"]);
        let id = next_id("insert");
        let request = insert_request(&id, "x", &[]);
        assert_eq!(
            conn.reply(&request, &id, true),
            Err(Failure::Failed("unknown_kind".into()))
        );
    }

    #[test]
    fn an_insert_refused_for_not_being_the_messages_app_says_so() {
        let mut conn = fake(&["{\"id\":\"@ID\",\"ok\":false,\"error\":\"not_default_sms\"}\n"]);
        let id = next_id("insert");
        let request = insert_request(&id, "sms", &[]);
        assert_eq!(conn.reply(&request, &id, true), Err(Failure::NotDefaultSms));
    }

    fn hello_answer(answer: &str) -> Result<TcpStream, String> {
        hello(fake_port(vec![format!("{answer}\n")]), "t", "p")
    }

    #[test]
    fn the_helper_proves_itself_with_the_proof() {
        assert!(hello_answer(r#"{"id":1,"ok":true,"proto":1,"proof":"p"}"#).is_ok());
    }

    #[test]
    fn an_app_that_answers_without_the_proof_is_not_trusted() {
        let squatter = hello_answer(r#"{"id":1,"ok":true}"#).unwrap_err();
        assert!(
            squatter.starts_with("Another app on the phone"),
            "{squatter}"
        );
    }

    #[test]
    fn a_helper_of_another_protocol_is_not_trusted() {
        assert!(hello_answer(r#"{"id":1,"ok":true,"proto":2,"proof":"p"}"#).is_err());
    }

    #[test]
    fn what_the_removal_line_printed_says_whether_the_helper_stays_and_what_is_said() {
        let helper = format!("package:{PACKAGE}\n");
        let other = format!("package:{PACKAGE}.test\n");
        let cases: Vec<(&str, Option<String>, Removal, Removal)> = vec![
            (
                "messages app",
                Some("__pb_kept=messages\n".into()),
                Removal::Stay(Some(STILL_MESSAGES_APP)),
                Removal::Stay(Some(STILL_MESSAGES_APP)),
            ),
            (
                "messages app after other lines, CRLF",
                Some("something\n\r\n__pb_kept=messages\r\n\r\n".into()),
                Removal::Stay(Some(STILL_MESSAGES_APP)),
                Removal::Stay(Some(STILL_MESSAGES_APP)),
            ),
            (
                "wish",
                Some("__pb_kept=wish\n".into()),
                Removal::Stay(None),
                Removal::Stay(None),
            ),
            (
                "wish after closed notice, CRLF",
                Some("closed\r\n__pb_kept=wish\r\n".into()),
                Removal::Stay(None),
                Removal::Stay(None),
            ),
            (
                "removed",
                Some("__pb_list\n__pb_listed=0\n".into()),
                Removal::Removed,
                Removal::Removed,
            ),
            (
                "removed after uninstall output",
                Some("Success\n__pb_list\n__pb_listed=0\n".into()),
                Removal::Removed,
                Removal::Removed,
            ),
            (
                "removed, CRLF",
                Some("__pb_list\r\n__pb_listed=0\r\n".into()),
                Removal::Removed,
                Removal::Removed,
            ),
            (
                "another package only starting the same is not the helper",
                Some(format!("__pb_list\n{other}__pb_listed=0\n")),
                Removal::Removed,
                Removal::Removed,
            ),
            (
                "the helper before the list marker is not listed after it",
                Some(format!("{helper}__pb_list\n__pb_listed=0\n")),
                Removal::Removed,
                Removal::Removed,
            ),
            (
                "still listed",
                Some(format!("__pb_list\n{helper}__pb_listed=0\n")),
                Removal::Stay(Some(NOT_REMOVED)),
                Removal::Stay(None),
            ),
            (
                "still listed, CRLF",
                Some(format!("__pb_list\r\n{helper}__pb_listed=0\r\n")),
                Removal::Stay(Some(NOT_REMOVED)),
                Removal::Stay(None),
            ),
            (
                "list failed",
                Some("__pb_list\n__pb_listed=1\n".into()),
                Removal::Stay(Some(NOT_REMOVED)),
                Removal::Stay(None),
            ),
            (
                "listed without the list marker",
                Some("__pb_listed=0\n".into()),
                Removal::Stay(Some(NOT_REMOVED)),
                Removal::Stay(None),
            ),
            (
                "cut off before it listed",
                Some("__pb_list\n__pb_listed=".into()),
                Removal::Stay(Some(NOT_REMOVED)),
                Removal::Stay(None),
            ),
            (
                "unsure",
                Some("__pb_kept=unsure\n".into()),
                Removal::Stay(Some(NOT_REMOVED)),
                Removal::Stay(None),
            ),
            (
                "empty",
                Some(String::new()),
                Removal::Stay(Some(NOT_REMOVED)),
                Removal::Stay(None),
            ),
            (
                "blank lines",
                Some("\r\n\n".into()),
                Removal::Stay(Some(NOT_REMOVED)),
                Removal::Stay(None),
            ),
            (
                "no answer",
                None,
                Removal::Stay(Some(NOT_REMOVED)),
                Removal::Stay(None),
            ),
            (
                "the last line is the one that counts",
                Some("__pb_kept=messages\n__pb_kept=unsure\n".into()),
                Removal::Stay(Some(NOT_REMOVED)),
                Removal::Stay(None),
            ),
            (
                "wish after a listed line",
                Some("__pb_listed=0\n__pb_kept=wish\n".into()),
                Removal::Stay(None),
                Removal::Stay(None),
            ),
        ];
        for (name, out, stays_false, stays_true) in cases {
            assert_eq!(
                read_removal(out.as_deref(), false),
                stays_false,
                "{name}, stays=false"
            );
            assert_eq!(
                read_removal(out.as_deref(), true),
                stays_true,
                "{name}, stays=true"
            );
        }
    }

    /// The one shell line `removal_line` makes, run on this computer's shell with made-up
    /// `cmd`, `settings`, `pm` and `am` functions for the phone's answers.
    #[cfg(unix)]
    #[test]
    fn the_removal_line_asks_and_removes_as_read_sms_app_decides() {
        use std::fs;
        use std::process::Command;

        struct Case {
            name: &'static str,
            cmd_out: String,
            cmd_err: &'static str,
            cmd_code: &'static str,
            settings_out: String,
            settings_code: &'static str,
            list_out: String,
            uninstall_code: &'static str,
            stays: bool,
            holder: Option<bool>,
            removal: Removal,
            uninstall: bool,
            closes: bool,
        }
        let helper = format!("{PACKAGE}\n");
        let other = "com.android.messaging\n";
        let cases = [
            Case {
                name: "another app holds it",
                cmd_out: other.into(),
                cmd_err: "",
                cmd_code: "0",
                settings_out: other.into(),
                settings_code: "0",
                list_out: String::new(),
                uninstall_code: "0",
                stays: false,
                holder: Some(false),
                removal: Removal::Removed,
                uninstall: true,
                closes: false,
            },
            Case {
                name: "the helper holds the role only",
                cmd_out: helper.clone(),
                cmd_err: "",
                cmd_code: "0",
                settings_out: other.into(),
                settings_code: "0",
                list_out: String::new(),
                uninstall_code: "0",
                stays: false,
                holder: Some(true),
                removal: Removal::Stay(Some(STILL_MESSAGES_APP)),
                uninstall: false,
                closes: true,
            },
            Case {
                name: "the helper is named in the settings only",
                cmd_out: String::new(),
                cmd_err: "",
                cmd_code: "0",
                settings_out: helper.clone(),
                settings_code: "0",
                list_out: String::new(),
                uninstall_code: "0",
                stays: false,
                holder: Some(true),
                removal: Removal::Stay(Some(STILL_MESSAGES_APP)),
                uninstall: false,
                closes: true,
            },
            Case {
                name: "no app holds it",
                cmd_out: String::new(),
                cmd_err: "",
                cmd_code: "0",
                settings_out: "null\n".into(),
                settings_code: "0",
                list_out: String::new(),
                uninstall_code: "0",
                stays: false,
                holder: Some(false),
                removal: Removal::Removed,
                uninstall: true,
                closes: false,
            },
            Case {
                name: "no cmd role on an old phone",
                cmd_out: String::new(),
                cmd_err: "Error: unknown command 'role'\n",
                cmd_code: "1",
                settings_out: other.into(),
                settings_code: "0",
                list_out: String::new(),
                uninstall_code: "0",
                stays: false,
                holder: Some(false),
                removal: Removal::Removed,
                uninstall: true,
                closes: false,
            },
            Case {
                name: "nothing printed",
                cmd_out: String::new(),
                cmd_err: "",
                cmd_code: "0",
                settings_out: String::new(),
                settings_code: "0",
                list_out: String::new(),
                uninstall_code: "0",
                stays: false,
                holder: None,
                removal: Removal::Stay(Some(NOT_REMOVED)),
                uninstall: false,
                closes: true,
            },
            Case {
                name: "a name with no line break after it",
                cmd_out: String::new(),
                cmd_err: "",
                cmd_code: "0",
                settings_out: "com.android.messaging".into(),
                settings_code: "0",
                list_out: String::new(),
                uninstall_code: "0",
                stays: false,
                holder: None,
                removal: Removal::Stay(Some(NOT_REMOVED)),
                uninstall: false,
                closes: true,
            },
            Case {
                name: "only blank lines",
                cmd_out: String::new(),
                cmd_err: "",
                cmd_code: "0",
                settings_out: "\n\n".into(),
                settings_code: "0",
                list_out: String::new(),
                uninstall_code: "0",
                stays: false,
                holder: None,
                removal: Removal::Stay(Some(NOT_REMOVED)),
                uninstall: false,
                closes: true,
            },
            Case {
                name: "settings printed a name but failed",
                cmd_out: String::new(),
                cmd_err: "",
                cmd_code: "0",
                settings_out: other.into(),
                settings_code: "1",
                list_out: String::new(),
                uninstall_code: "0",
                stays: false,
                holder: None,
                removal: Removal::Stay(Some(NOT_REMOVED)),
                uninstall: false,
                closes: true,
            },
            Case {
                name: "uninstall refused and still listed",
                cmd_out: String::new(),
                cmd_err: "",
                cmd_code: "0",
                settings_out: other.into(),
                settings_code: "0",
                list_out: format!("package:{PACKAGE}\n"),
                uninstall_code: "1",
                stays: false,
                holder: Some(false),
                removal: Removal::Stay(Some(NOT_REMOVED)),
                uninstall: true,
                closes: false,
            },
            Case {
                name: "stays with another app as messages app",
                cmd_out: String::new(),
                cmd_err: "",
                cmd_code: "0",
                settings_out: other.into(),
                settings_code: "0",
                list_out: String::new(),
                uninstall_code: "0",
                stays: true,
                holder: Some(false),
                removal: Removal::Stay(None),
                uninstall: false,
                closes: true,
            },
        ];
        let funcs = r#"cmd() { printf '%s' "$PB_CMD_OUT"; printf '%s' "$PB_CMD_ERR" >&2; return "$PB_CMD_CODE"; }
settings() { printf '%s' "$PB_SET_OUT"; return "$PB_SET_CODE"; }
pm() {
    case "$1" in
        uninstall) echo uninstall >> "$PB_LOG"; return "$PB_UNINSTALL_CODE" ;;
        list) printf '%s' "$PB_LIST_OUT"; return 0 ;;
        *) return 1 ;;
    esac
}
am() { echo am >> "$PB_LOG"; }
"#;
        for case in cases {
            let dir = tempfile::tempdir().unwrap();
            let log = dir.path().join("log");
            for close in [Some("am start closed >/dev/null 2>&1"), None] {
                fs::write(&log, "").unwrap();
                let line = removal_line(close, case.stays);
                let out = Command::new("sh")
                    .arg("-c")
                    .arg(format!("{funcs}{line}\n"))
                    .env("PB_LOG", &log)
                    .env("PB_CMD_OUT", &case.cmd_out)
                    .env("PB_CMD_ERR", case.cmd_err)
                    .env("PB_CMD_CODE", case.cmd_code)
                    .env("PB_SET_OUT", &case.settings_out)
                    .env("PB_SET_CODE", case.settings_code)
                    .env("PB_UNINSTALL_CODE", case.uninstall_code)
                    .env("PB_LIST_OUT", &case.list_out)
                    .output()
                    .unwrap();
                let what = format!("{} with close={close:?}", case.name);
                assert!(out.status.success(), "{what}: {out:?}");
                let said = String::from_utf8_lossy(&out.stdout).into_owned();
                let events = fs::read_to_string(&log).unwrap_or_default();
                let uninstalls = events.lines().filter(|l| *l == "uninstall").count();
                let closes = events.lines().filter(|l| *l == "am").count();
                assert_eq!(
                    uninstalls,
                    usize::from(case.uninstall),
                    "{what}: pm uninstall"
                );
                assert_eq!(
                    closes,
                    usize::from(close.is_some() && case.closes),
                    "{what}: notice closed"
                );
                assert_eq!(
                    read_removal(Some(&said), case.stays),
                    case.removal,
                    "{what}: reading {said:?}"
                );

                let sms = Command::new("sh")
                    .arg("-c")
                    .arg(format!("{funcs}{SMS_APP}\n"))
                    .env("PB_LOG", &log)
                    .env("PB_CMD_OUT", &case.cmd_out)
                    .env("PB_CMD_ERR", case.cmd_err)
                    .env("PB_CMD_CODE", case.cmd_code)
                    .env("PB_SET_OUT", &case.settings_out)
                    .env("PB_SET_CODE", case.settings_code)
                    .env("PB_UNINSTALL_CODE", case.uninstall_code)
                    .env("PB_LIST_OUT", &case.list_out)
                    .output()
                    .unwrap();
                let sms_out = String::from_utf8_lossy(&sms.stdout).into_owned();
                assert_eq!(
                    read_sms_app(Some(&sms_out)),
                    case.holder,
                    "{what}: read_sms_app {sms_out:?}"
                );
                let wished =
                    said.trim().lines().next_back().map(str::trim) == Some("__pb_kept=wish");
                assert_eq!(
                    read_sms_app(Some(&sms_out)) == Some(false),
                    uninstalls > 0 || wished,
                    "{what}: removal allowed agrees with read_sms_app"
                );
            }
        }
    }

    #[test]
    fn an_unanswered_role_check_keeps_the_helper() {
        assert!(!removable(read_sms_app(None)));
        assert!(!removable(read_sms_app(Some(""))));
        assert!(!removable(read_sms_app(Some("\r\n"))));
        assert!(!removable(read_sms_app(Some("__pb_end=0\n"))));
    }

    #[test]
    fn a_failed_or_cut_off_role_check_keeps_the_helper() {
        let failed = "Error: unknown command 'role'\nnull\n__pb_end=1\n";
        assert_eq!(read_sms_app(Some(failed)), None);
        assert_eq!(read_sms_app(Some("null\n")), None);
        assert_eq!(read_sms_app(Some("null\n__pb_en")), None);
    }

    #[test]
    fn a_null_messages_app_answer_counts_as_not_the_helper() {
        let answer = read_sms_app(Some("\nnull\r\n__pb_end=0\r\n"));

        assert_eq!(answer, Some(false));
        assert!(removable(answer));
    }

    #[test]
    fn the_helper_named_as_messages_app_is_kept() {
        let answer = read_sms_app(Some(&format!("{PACKAGE}\n{PACKAGE}\n")));

        assert_eq!(answer, Some(true));
        assert!(!removable(answer));
    }

    /// A link to the fake phone `fake`.
    fn fake_link(fake: &FakeServer) -> Link {
        Link::faked(fake.server(), crate::phone::link::tests::exe_for(fake))
    }

    #[test]
    fn a_phone_that_takes_streams_gets_the_helper_without_the_old_way() {
        let fake = FakeServer::start(&[], true);
        let apk = b"helper bytes";
        let mut old_ran = false;

        let got = install_helper(&fake_link(&fake), SERIAL, apk, || {
            old_ran = true;
            Ok(())
        });

        assert_eq!(got, Ok(()));
        assert!(!old_ran);
        assert_eq!(
            fake.packages.lock().unwrap().installed,
            vec![vec![apk.to_vec()]]
        );
    }

    #[test]
    fn a_refused_streamed_install_gives_the_install_error_and_not_the_old_way() {
        let fake = FakeServer::start(&[], true);
        fake.packages.lock().unwrap().pm = Pm::RefuseWrite;
        let mut old_ran = false;

        let got = install_helper(&fake_link(&fake), SERIAL, b"helper", || {
            old_ran = true;
            Ok(())
        });

        assert!(got.unwrap_err().starts_with("The phone is too full"));
        assert!(!old_ran);
    }

    #[test]
    fn a_phone_without_streams_installs_the_helper_the_old_way() {
        let fake = FakeServer::start(&[], true);
        fake.packages.lock().unwrap().pm = Pm::NoCmd;
        let mut old_ran = false;

        let got = install_helper(&fake_link(&fake), SERIAL, b"helper", || {
            old_ran = true;
            Ok(())
        });

        assert_eq!(got, Ok(()));
        assert!(old_ran);
        assert!(fake.packages.lock().unwrap().asked.is_empty());
    }

    #[test]
    fn install_errors_say_what_to_do() {
        let kept = install_error("Failure [INSTALL_FAILED_UPDATE_INCOMPATIBLE: Package ...]");
        assert!(kept.contains("Default apps"), "{kept}");
        let newer = install_error("Failure [INSTALL_FAILED_VERSION_DOWNGRADE]");
        assert_eq!(newer, kept);
        let full = install_error("Failure [INSTALL_FAILED_INSUFFICIENT_STORAGE]");
        assert!(full.contains("too full"), "{full}");
        let blocked = install_error("Failure [INSTALL_FAILED_USER_RESTRICTED: Install canceled]");
        assert!(blocked.contains("Install via USB"), "{blocked}");
    }

    #[test]
    fn app_install_refusals_name_the_reason() {
        let why = |s| refused_why(s);
        assert_eq!(
            why("adb: failed to finalize session\nFailure [INSTALL_FAILED_INSUFFICIENT_STORAGE]"),
            "the phone is too full"
        );
        assert_eq!(
            why("Failure [INSTALL_FAILED_OLDER_SDK: Requires newer sdk version #34]"),
            "it needs a newer Android"
        );
        assert_eq!(
            why("Failure [INSTALL_FAILED_NO_MATCHING_ABIS: ...]"),
            "it is made for a different kind of phone"
        );
        assert!(
            why("Failure [INSTALL_FAILED_USER_RESTRICTED: Install canceled by user]")
                .contains("Install via USB")
        );
        assert_eq!(why("something new"), "the phone refused it");
    }

    #[test]
    fn every_screen_is_opened_with_the_key_the_service_was_given() {
        let start = service_start("start-foreground-service", "k3y", Some(("t0k", "pr0")));

        assert!(start.contains(".BridgeService --es key k3y"), "{start}");
        assert!(start.contains("--es token t0k --es proof pr0"), "{start}");
        for screen in [
            sms_role_screen("k3y", "ask-1"),
            notice_line("k3y", Shown::Transfer, false),
            notice_line("k3y", Shown::Backup, false),
            notice_line("k3y", Shown::Restore, true),
        ] {
            assert!(screen.contains("--es key k3y "), "{screen}");
        }
    }

    #[test]
    fn a_start_only_for_the_notice_gives_the_key_and_no_token() {
        let start = service_start("startservice", "k3y", None);

        assert_eq!(
            start,
            format!("am startservice -n {PACKAGE}/.BridgeService --es key k3y")
        );
    }

    #[test]
    fn the_notice_is_opened_and_closed_as_asked() {
        assert!(notice_line("k", Shown::Transfer, false).ends_with("--ez transfer true"));
        assert!(notice_line("k", Shown::Restore, false).ends_with("--ez transfer false"));
        assert!(notice_line("k", Shown::Backup, false).ends_with("--ez backup true"));
        assert!(notice_line("k", Shown::Backup, true).ends_with("--ez done true"));
        assert!(notice_line("k", Shown::Restore, true).ends_with("--ez done true"));
    }

    fn show_for_test(serial: &str, key: &str, kept: bool) {
        SHOWING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(Showing {
                serial: serial.into(),
                key: key.into(),
                kept,
            });
    }

    #[test]
    fn no_notice_installs_and_taking_a_notice_off_returns_only_its_own() {
        let serial = "unit-no-notice";
        assert_eq!(borrow_notice(serial, Put::Ready), (None, true));
        assert_eq!(borrow_notice(serial, Put::Fresh), (None, true));

        let (a, b) = ("unit-take-a", "unit-take-b");
        show_for_test(a, "key-a", true);
        show_for_test(b, "key-b", false);
        assert_eq!(take_showing(a), Some(true));
        assert_eq!(take_showing(a), None);
        assert_eq!(take_showing(b), Some(false));
        assert_eq!(take_showing(b), None);
    }

    #[test]
    fn a_notice_is_borrowed_for_the_job_it_installed_for_whatever_put_is_given() {
        for (i, put) in [Put::Ready, Put::Fresh, Put::Over].into_iter().enumerate() {
            let serial = format!("unit-job-notice-{i}");
            show_for_test(&serial, "key-job", false);
            assert_eq!(
                borrow_notice(&serial, put),
                (Some("key-job".into()), false),
                "{put:?}"
            );
            assert_eq!(take_showing(&serial), Some(false), "{put:?}");
        }
    }

    #[test]
    fn a_kept_notice_is_borrowed_for_ready_and_replaced_once_for_other_puts() {
        let serial = "unit-kept-ready";
        show_for_test(serial, "key-kept", true);
        assert_eq!(
            borrow_notice(serial, Put::Ready),
            (Some("key-kept".into()), false)
        );
        assert_eq!(take_showing(serial), Some(true));

        for (i, put) in [Put::Fresh, Put::Over].into_iter().enumerate() {
            let serial = format!("unit-kept-replaced-{i}");
            show_for_test(&serial, "key-kept", true);
            assert_eq!(
                borrow_notice(&serial, put),
                (Some("key-kept".into()), true),
                "{put:?}"
            );
            assert_eq!(
                borrow_notice(&serial, put),
                (Some("key-kept".into()), false),
                "{put:?} second try"
            );
            assert_eq!(take_showing(&serial), Some(false), "{put:?}");
        }
    }

    /// What `dumpsys package` prints about the helper, cut to its kinds of lines: the helper of
    /// `version` with its read permissions `granted` or taken back.
    fn dumpsys(version: u32, granted: &str) -> String {
        let perms: String = READS
            .iter()
            .map(|p| {
                format!("        {p}: granted={granted}, flags=[ USER_SENSITIVE_WHEN_GRANTED ]\n")
            })
            .collect();
        format!(
            "Activity Resolver Table:\n  Non-Data Actions:\n      android.intent.action.MAIN:\n        5d1c2e org.phonebackup.companion/.MainActivity filter 9b2a\n\nPackages:\n  Package [org.phonebackup.companion] (2f3a1b8):\n    userId=10234\n    pkg=Package{{8c41d2 org.phonebackup.companion}}\n    versionCode={version} minSdk=23 targetSdk=36\n    versionName=0.1\n    requested permissions:\n      android.permission.READ_CONTACTS\n      android.permission.READ_SMS\n      android.permission.READ_CALL_LOG\n      android.permission.READ_CALENDAR\n    install permissions:\n      android.permission.INTERNET: granted=true\n    User 0: ceDataInode=401 installed=true hidden=false suspended=false\n      runtime permissions:\n{perms}"
        )
    }

    #[test]
    fn the_helpers_version_on_the_phone_is_read_from_dumpsys() {
        assert_eq!(version_on_phone(&dumpsys(7, "true")), Some(7));
        assert_eq!(version_on_phone(&dumpsys(12, "true")), Some(12));
        for none in [
            "",
            "Unable to find package: org.phonebackup.companion\n",
            "    versionCode= minSdk=23\n",
            "    versionCode=seven\n",
        ] {
            assert_eq!(version_on_phone(none), None, "{none:?}");
        }
    }

    #[test]
    fn the_helper_has_its_permissions_only_when_dumpsys_shows_all_four_granted() {
        assert!(reads_granted(&dumpsys(7, "true")));
        assert!(!reads_granted(&dumpsys(7, "false")));
        // Listed only as requested, not granted: an Android that took them back may say no more.
        let requested_only = dumpsys(7, "true").replace("granted=true, flags", "flags");
        assert!(!reads_granted(&requested_only));
        let one_lost = dumpsys(7, "true").replace(
            "android.permission.READ_SMS: granted=true",
            "android.permission.READ_SMS: granted=false",
        );
        assert!(!reads_granted(&one_lost));
    }

    #[test]
    fn a_kept_helper_is_installed_only_when_missing_older_newer_or_without_its_permissions() {
        let now = carried_version();
        assert!(now >= 7, "{now}: build.rs read no versionCode");
        assert_eq!(put_for(Some(&dumpsys(now, "true"))), Put::Ready);
        assert_eq!(put_for(Some(&dumpsys(now, "false"))), Put::Over);
        assert_eq!(put_for(Some(&dumpsys(now - 1, "true"))), Put::Over);
        // An older Phone Backup cannot install its helper over a newer one.
        assert_eq!(put_for(Some(&dumpsys(now + 1, "true"))), Put::Fresh);
        assert_eq!(
            put_for(Some("Unable to find package: org.phonebackup.companion")),
            Put::Fresh
        );
        assert_eq!(put_for(None), Put::Fresh);
    }

    const CARRIED_SUM: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    /// One good answer to `RESTORE_LOOK`: this app's helper with every permission it needs and
    /// enabled for user 0.
    fn restore_look(sum: &str) -> String {
        let perms: String = RESTORE_PERMS
            .iter()
            .chain([NOTIFICATION_PERMISSION].iter())
            .map(|perm| {
                format!("        {perm}: granted=true, flags=[ USER_SENSITIVE_WHEN_GRANTED ]\n")
            })
            .collect();
        format!(
            "Packages:\n  Package [org.phonebackup.companion] (7e1c2a9):\n    versionCode=7 minSdk=23 targetSdk=36\n    User 0: ceDataInode=401 installed=true hidden=false suspended=false stopped=false notLaunched=false enabled=0\n      runtime permissions:\n{perms}__pb_sum\n{sum}  /data/app/org.phonebackup.companion/base.apk\n"
        )
    }

    #[test]
    fn a_restore_uses_only_this_apps_helper_with_every_permission_and_user_state_ready() {
        let carried = CARRIED_SUM;
        let good = restore_look(carried);
        assert_eq!(put_for_restore_with(Some(carried), Some(&good)), Put::Ready);
        assert_eq!(
            put_for_restore_with(Some(carried), Some(&good.replace('\n', "\r\n"))),
            Put::Ready
        );
        assert_eq!(
            put_for_restore_with(Some(carried), Some(&good.replace("enabled=0", "enabled=1"))),
            Put::Ready
        );
        // A build with no APK cannot match a copy on the phone.
        assert_eq!(put_for_restore_with(None, Some(&good)), Put::Fresh);
        assert_eq!(put_for_restore_with(Some(""), Some(&good)), Put::Fresh);

        let user10 = |permissions: &str| {
            format!(
                "    User 10: ceDataInode=402 installed=true hidden=false suspended=false enabled=0\n      runtime permissions:\n{permissions}__pb_sum\n"
            )
        };
        let write_line = "        android.permission.WRITE_CONTACTS: granted=true, flags=[ USER_SENSITIVE_WHEN_GRANTED ]\n";
        let only_on_user10 = good.replace(write_line, "").replace(
            "__pb_sum\n",
            &user10(
                "        android.permission.WRITE_CONTACTS: granted=true, flags=[ USER_SENSITIVE_WHEN_GRANTED ]\n",
            ),
        );
        assert_eq!(
            put_for_restore_with(Some(carried), Some(&only_on_user10)),
            Put::Fresh,
            "WRITE_CONTACTS missing for user 0 and granted only for user 10"
        );
        let all_perms: String = RESTORE_PERMS
            .iter()
            .chain([NOTIFICATION_PERMISSION].iter())
            .map(|perm| {
                format!("        {perm}: granted=true, flags=[ USER_SENSITIVE_WHEN_GRANTED ]\n")
            })
            .collect();
        let both_granted = good.replace("__pb_sum\n", &user10(&all_perms));
        assert_eq!(
            put_for_restore_with(Some(carried), Some(&both_granted)),
            Put::Ready,
            "all permissions granted for both users"
        );
        let denied_on_user10 = good.replace(
            "__pb_sum\n",
            &user10(
                "        android.permission.READ_CONTACTS: granted=false, flags=[ USER_SENSITIVE_WHEN_GRANTED ]\n",
            ),
        );
        assert_eq!(
            put_for_restore_with(Some(carried), Some(&denied_on_user10)),
            Put::Fresh,
            "granted for user 0 but granted=false for user 10"
        );

        let before_marker = good.split("__pb_sum").next().unwrap();
        let mut cases: Vec<(String, Option<String>)> = vec![
            ("no answer".into(), None),
            ("other sum".into(), Some(restore_look(&"f".repeat(64)))),
            ("no sum".into(), Some(format!("{before_marker}__pb_sum\n"))),
            (
                "sum only before marker".into(),
                Some(format!("{carried}  /old.apk\n{before_marker}__pb_sum\n")),
            ),
            (
                "disabled".into(),
                Some(good.replace("enabled=0", "enabled=3")),
            ),
            (
                "hidden".into(),
                Some(good.replace("hidden=false", "hidden=true")),
            ),
            (
                "suspended".into(),
                Some(good.replace("suspended=false", "suspended=true")),
            ),
            (
                "not installed for user 0".into(),
                Some(good.replace("installed=true", "installed=false")),
            ),
        ];
        for perm in RESTORE_PERMS {
            let line =
                format!("        {perm}: granted=true, flags=[ USER_SENSITIVE_WHEN_GRANTED ]\n");
            cases.push((format!("{perm} missing"), Some(good.replace(&line, ""))));
            cases.push((
                format!("{perm} denied"),
                Some(good.replace(
                    &format!("{perm}: granted=true"),
                    &format!("{perm}: granted=false"),
                )),
            ));
        }
        let post_line = format!(
            "        {NOTIFICATION_PERMISSION}: granted=true, flags=[ USER_SENSITIVE_WHEN_GRANTED ]\n"
        );
        cases.push((
            format!("{NOTIFICATION_PERMISSION} denied"),
            Some(good.replace(
                &format!("{NOTIFICATION_PERMISSION}: granted=true"),
                &format!("{NOTIFICATION_PERMISSION}: granted=false"),
            )),
        ));
        for (name, said) in &cases {
            assert_eq!(
                put_for_restore_with(Some(carried), said.as_deref()),
                Put::Fresh,
                "{name}"
            );
        }
        // Not listed on older Androids: missing is fine.
        assert_eq!(
            put_for_restore_with(Some(carried), Some(&good.replace(&post_line, ""))),
            Put::Ready
        );
    }

    #[test]
    fn the_carried_version_is_the_one_in_the_helpers_build_file() {
        let gradle = include_str!("../../companion/build.gradle.kts");
        let wanted = format!("versionCode = {}", carried_version());
        // A Windows checkout may have CRLF line endings, so compare each line without its end.
        assert!(
            gradle.lines().any(|line| line.trim() == wanted),
            "{}",
            carried_version()
        );
    }

    #[test]
    fn the_helper_is_started_the_way_its_android_wants() {
        assert_eq!(start_verb("23\n"), "startservice");
        assert_eq!(start_verb("26\n"), "start-foreground-service");
        assert_eq!(start_verb("35"), "start-foreground-service");
    }

    #[test]
    fn a_phone_that_hides_its_android_version_gets_the_newer_start() {
        // Most phones are Android 8 or newer, where the older start fails.
        assert_eq!(start_verb(""), "start-foreground-service");
        assert_eq!(start_verb("error: closed"), "start-foreground-service");
    }

    #[test]
    fn a_screen_the_phone_would_not_open_is_seen_on_either_output() {
        let said = |out: &str, err: &str| Output {
            status: Default::default(),
            stdout: out.into(),
            stderr: err.into(),
        };
        let unknown = "Error: Activity not started, unable to resolve Intent\n";
        assert!(am_refused(&said("Starting: Intent { act=x }\n", unknown)).is_some());
        assert!(am_refused(&said(unknown, "")).is_some());
        assert!(am_refused(&said("Starting: Intent { act=x }\n", "")).is_none());
    }

    #[test]
    fn a_service_the_phone_would_not_start_is_said() {
        assert_eq!(
            start_refused("Starting service: Intent { cmp=x/.BridgeService }\n"),
            None
        );
        assert_eq!(
            start_refused("Error: Not found; no service started.\n").as_deref(),
            Some("Not found; no service started")
        );
    }

    #[test]
    fn a_silent_helper_says_why_when_the_phone_knows() {
        assert!(silent_words("port_in_use\n__pb_end=0\n").starts_with("Another app"));
        assert!(silent_words("time_limit\n__pb_end=1\n").contains("Open Phone Backup Helper"));
        assert!(silent_words("\n__pb_end=1\n").contains("battery saver"));
        // A phone without pidof, or one that did not answer, keeps the plain words.
        assert_eq!(silent_words("\n__pb_end=127\n"), SILENT);
        assert_eq!(silent_words(""), SILENT);
    }

    #[test]
    fn tokens_are_128_bits_of_hex() {
        let t = token();
        assert_eq!(t.len(), 32);
        assert!(t.chars().all(|c| c.is_ascii_hexdigit()), "{t}");
    }

    fn items(v: Value) -> Option<Vec<Value>> {
        Some(v.as_array().unwrap().clone())
    }

    #[test]
    fn the_fuller_answer_wins() {
        let two = items(json!([{"a":"1"},{"a":"2"}]));
        let text = "Row: 0 a=1\nRow: 1 a=2\n";
        let refused = "Error: permission denied\n";
        let none = "No result found.\n";
        let one = "Row: 0 a=1\n";

        let saved: Vec<String> = [refused, none, one]
            .map(|old| fuller(old.to_string(), &["a"], two.clone()).text)
            .into();

        assert_eq!(saved, [text; 3]);
    }

    #[test]
    fn without_the_helper_the_old_text_is_kept() {
        let old = "Row: 0 a=1\n";

        let saved = fuller(old.to_string(), &["a"], None);

        assert_eq!(
            saved,
            Fuller {
                text: old.into(),
                json: None,
                plain: 0
            }
        );
    }

    #[test]
    fn helper_answer_is_kept_when_it_has_as_many_rows() {
        let old = "Row: 0 a=1\nRow: 1 a=2\n";
        let helper = items(json!([{"a":"2","b":"x"},{"a":"1","b":"y"}]));

        let saved = fuller(old.to_string(), &["a"], helper);

        assert_eq!(saved.text, "Row: 0 a=2\nRow: 1 a=1\n");
        assert_eq!(saved.plain, 0);
    }

    #[test]
    fn extra_rows_from_the_old_method_keep_the_helpers_details() {
        let old = "Row: 0 a=1, c=NULL\nRow: 1 a=2, c=NULL\nRow: 2 a=1, c=NULL\n";
        let helper = items(json!([{"a":"1","c":"","b":"x"}]));

        let saved = fuller(old.to_string(), &["a", "c"], helper);

        let json: Value = serde_json::from_str(&saved.json.unwrap()).unwrap();
        assert_eq!(
            (json, saved.plain),
            (json!([{"a":"1","c":"","b":"x"},{"a":"1"},{"a":"2"}]), 2)
        );
    }

    #[test]
    fn merged_text_and_json_still_match() {
        let keys = ["a", "c"];
        let old = "Row: 0 a=1, c=NULL\nRow: 1 a=2, c=z\n";
        let helper = items(json!([{"a":"2","c":"z","b":"x"}]));

        let saved = fuller(old.to_string(), &keys, helper);

        let json: Vec<Value> = serde_json::from_str(&saved.json.unwrap()).unwrap();
        let text_of_json = crate::export::rows(&text_rows(&json, &keys), &keys);
        assert_eq!(crate::export::rows(&saved.text, &keys), text_of_json);
    }

    /// A message arrives after `content query` read the list and before the helper did, while
    /// the phone hides another one from the helper.
    #[test]
    fn a_message_that_arrives_during_the_backup_keeps_the_others_details() {
        let keys = ["date", "a"];
        let old = "Row: 0 date=1, a=x\nRow: 1 date=2, a=y\nRow: 2 date=3, a=z\n";
        let helper = items(json!([
            {"date":"1","a":"x","b":"rich"},
            {"date":"3","a":"z","b":"rich"},
            {"date":"4","a":"w","b":"rich"}
        ]));

        let saved = fuller(old.to_string(), &keys, helper);

        let json: Value = serde_json::from_str(&saved.json.unwrap()).unwrap();
        assert_eq!(
            (json, saved.plain),
            (
                json!([
                    {"date":"1","a":"x","b":"rich"},
                    {"date":"3","a":"z","b":"rich"},
                    {"date":"4","a":"w","b":"rich"},
                    {"date":"2","a":"y"}
                ]),
                1
            )
        );
    }

    #[test]
    fn a_helper_row_older_than_the_old_list_still_keeps_the_old_list() {
        let keys = ["date", "a"];
        let old = "Row: 0 date=5, a=x\nRow: 1 date=6, a=y\n";
        let helper = items(json!([{"date":"4","a":"q"}]));

        let saved = fuller(old.to_string(), &keys, helper);

        assert_eq!((saved.text.as_str(), saved.json), (old, None));
    }

    #[test]
    fn a_helper_row_the_old_method_lacks_keeps_the_old_list() {
        let old = "Row: 0 a=1\nRow: 1 a=2\n";
        let helper = items(json!([{"a":"3"}]));

        let saved = fuller(old.to_string(), &["a"], helper);

        assert_eq!(
            (saved.text.as_str(), saved.json, saved.plain),
            (old, None, 2)
        );
    }

    #[test]
    fn items_saved_with_fewer_details_are_named() {
        let note = plain_note("Messages", 3);

        assert_eq!(
            note.as_deref(),
            Some(
                "Messages: 3 saved with only their basic details; the phone gave Phone Backup Helper a shorter or different list."
            )
        );
    }

    #[test]
    fn notes_say_only_what_the_user_can_miss() {
        let row = "Row: 0 a=1\n";
        let none = "No result found.\n";
        let refused = "Error: permission denied\n";
        let hidden = note("sms.txt", refused, row, true, None).unwrap();
        assert!(hidden.starts_with("Some messages may be missing"));
        // A phone with no messages looks the same as one that hides them all. It is only a
        // note: a phone-to-phone move does not stop for it.
        assert_eq!(note("sms.txt", none, none, true, None), Some(hidden));
        assert_eq!(note("sms.txt", row, row, true, None), None);
        assert_eq!(note("sms.txt", refused, refused, false, None), None);
        assert_eq!(note("contacts.txt", refused, row, true, None), None);

        let why = Some("Why.");
        for file in ["sms.txt", "contacts.txt", "call_log.txt", "calendar.txt"] {
            assert_eq!(note(file, refused, refused, false, why).unwrap(), "Why.");
        }
        assert_eq!(note("contacts.txt", row, row, true, why), None);
        assert_eq!(note("mms.txt", refused, refused, false, why), None);
    }

    #[test]
    fn message_rows_read_back_like_the_old_method() {
        let items = serde_json::json!([
            {"address":"+91 1","date":"5","type":"1","body":"a, b\nsecond line 日本"},
            {"date":"6","type":"2","body":"no number","subject":"not in the text form"},
        ]);
        let keys = ["address", "date", "type", "body"];
        assert_eq!(
            crate::export::rows(&text_rows(items.as_array().unwrap(), &keys), &keys),
            [
                ["+91 1", "5", "1", "a, b\nsecond line 日本"],
                ["", "6", "2", "no number"],
            ]
        );
    }

    #[test]
    fn contact_rows_read_back_like_the_old_method() {
        let phone = "vnd.android.cursor.item/phone_v2";
        let email = "vnd.android.cursor.item/email_v2";
        let items = serde_json::json!([
            {"contact_id":"7","mimetype":phone,"display_name":"Ann, \"Jr\" 日本","data1":"+91 1\n2"},
            {"contact_id":"7","mimetype":email,"display_name":"Ann, \"Jr\" 日本","data1":"a@b.c"},
            {"contact_id":"8","mimetype":phone,"data1":"3"},
            {"contact_id":"9","mimetype":"vnd.android.cursor.item/name","display_name":"Skip"},
        ]);
        let keys = ["contact_id", "mimetype", "display_name", "data1"];
        let people = crate::export::people(&text_rows(items.as_array().unwrap(), &keys));
        assert_eq!(
            people,
            [
                (
                    "Ann, \"Jr\" 日本".to_string(),
                    vec![
                        ("TEL", "+91 1\n2".to_string()),
                        ("EMAIL", "a@b.c".to_string())
                    ],
                ),
                (String::new(), vec![("TEL", "3".to_string())]),
            ]
        );
    }

    #[test]
    fn batches_fit_the_helpers_line_limit() {
        let small = serde_json::json!({"body": "hi"});
        let big = serde_json::json!({"body": "x".repeat(25_000)});
        let huge = serde_json::json!({"body": "x".repeat(70_000)});
        let items: Vec<&Value> = std::iter::repeat_n(&small, 450).collect();
        let (out, too_big) = batches("sms", &items);
        assert_eq!(out.iter().map(Vec::len).collect::<Vec<_>>(), [200, 200, 50]);
        assert_eq!(too_big, 0);
        let (out, too_big) = batches("sms", &[&big, &big, &huge, &big, &small]);
        assert_eq!(too_big, 1);
        assert_eq!(out.iter().map(Vec::len).collect::<Vec<_>>(), [2, 2]);
        for batch in out {
            assert!(insert_request(&next_id("insert"), "sms", &batch).len() <= MAX_REQUEST);
        }
        let mms: Vec<&Value> = std::iter::repeat_n(&small, 45).collect();
        let (out, _) = batches("mms", &mms);
        assert_eq!(out.iter().map(Vec::len).collect::<Vec<_>>(), [20, 20, 5]);
    }

    #[test]
    fn requests_and_lists_are_the_json_each_item_turns_into() {
        let items = json!([
            {"body": "Ann, \"Jr\" 日本\n\t\u{1}", "date": "1"},
            {"n": 2, "x": null, "list": [true, 1.5]},
            {},
        ]);
        let items = items.as_array().unwrap();
        let refs: Vec<&Value> = items.iter().collect();
        let each: Vec<String> = items.iter().map(Value::to_string).collect();
        for (item, text) in items.iter().zip(&each) {
            assert_eq!(json_len(item), text.len());
        }
        assert_eq!(
            insert_request("insert-1", "sms", &refs),
            format!(
                r#"{{"id":"insert-1","op":"insert","kind":"sms","items":[{}]}}"#,
                each.join(",")
            )
        );
        assert_eq!(json_list(items), format!("[\n{}\n]\n", each.join(",\n")));
        assert_eq!(json_list(&[]), "[\n\n]\n");
    }

    /// Against a real phone or emulator, with the helper built first. They install and remove
    /// the helper and read the phone's own data; they change nothing else on it.
    mod on_phone {
        use super::*;
        use crate::phone::{AdbDevice, Device};

        fn serial() -> String {
            std::env::var("PB_E2E_SERIAL").expect("PB_E2E_SERIAL")
        }

        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn helper_session_keeps_its_safety_rules() {
            let serial = serial();
            let shell = |cmd: &str| {
                let out = logged(adb().args(["-s", &serial, "shell", cmd])).unwrap();
                String::from_utf8_lossy(&out.stdout).into_owned()
            };
            let (token, proof) = (token(), token());
            let mut helper = start_with(&serial, &token, &proof, Put::Fresh, &|_| {}).unwrap();
            let installed = helper
                .installed
                .take()
                .expect("start_with installs the helper");
            let port = installed.port;
            assert!(!shell(&format!("dumpsys package {PACKAGE}")).contains("DEBUGGABLE"));
            // The helper serves one connection at a time. Closed without a bye, it stays up.
            helper.conn.get_mut().broken = true;
            drop(helper);
            let connect = || {
                let socket = TcpStream::connect(("127.0.0.1", port)).unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                socket
            };

            let wrong = connect();
            let refused = ask(&wrong, r#"{"id":1,"op":"hello","token":"wrong"}"#, || false);
            assert!(refused.contains("bad_token"), "{refused}");
            assert!(!refused.contains(&proof), "{refused}");
            drop(wrong);

            // A connection that never says hello is closed after a few seconds, not ten minutes.
            let silent = connect();
            silent
                .set_read_timeout(Some(Duration::from_secs(20)))
                .unwrap();
            let mut said = String::new();
            let read = BufReader::new(&silent).read_line(&mut said);
            assert!(matches!(read, Ok(0)), "{read:?} {said}");
            drop(silent);

            // Past the line limit the connection closes and the service stays up.
            let long = connect();
            assert_eq!(ask(&long, &"x".repeat(70_000), || false), "");
            drop(long);

            let right = hello(port, &token, &proof).unwrap();
            let reply = ask(&right, r#"{"id":2,"op":"set_default_sms"}"#, || false);
            assert!(reply.contains("unknown_op"), "{reply}");

            // Every contact comes as one line, then a last line with the count.
            let mut conn = Conn::new(right).unwrap();
            assert!(list_all(&mut conn, "contacts").is_ok());

            let bye = conn.reply(r#"{"id":"bye-1","op":"bye"}"#, "bye-1", true);
            assert!(bye.is_ok(), "{bye:?}");
            std::thread::sleep(Duration::from_secs(1));
            let services = shell(&format!("dumpsys activity services {PACKAGE}"));
            assert!(!services.contains("BridgeService"), "{services}");

            drop(installed);
            assert_eq!(shell(&format!("pm list packages {PACKAGE}")), "");
            let forwards = logged(adb().args(["-s", &serial, "forward", "--list"])).unwrap();
            let forwards = String::from_utf8_lossy(&forwards.stdout).into_owned();
            assert!(!forwards.contains(&format!("tcp:{port} ")), "{forwards}");
        }

        /// Checklist step 155: a kept helper that is right is used by a restore and stays; on a
        /// phone without sha256sum or after losing a permission it goes on fresh and is removed.
        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn a_kept_helper_is_used_by_a_restore_and_stays() {
            let serial = serial();
            let mut helper = start(&serial, Put::Fresh, &|_| {}).unwrap();
            helper.keep();
            drop(helper);
            let device = AdbDevice::new(serial.as_str()).keeping_helper(true);
            let hashed = device.can_hash();
            assert_eq!(
                device.restore_put(),
                if hashed { Put::Ready } else { Put::Fresh },
                "{:?}",
                device.shell_to_end(RESTORE_LOOK)
            );
            let notice = device.notice(false, &|_| {}).unwrap();
            let _ = notice.remove();
            let listed = shell(&serial, &format!("pm path {PACKAGE}"));
            assert_eq!(!listed.trim().is_empty(), hashed, "{listed}");
            if hashed {
                shell(
                    &serial,
                    &format!("pm revoke {PACKAGE} android.permission.WRITE_CONTACTS"),
                );
                assert_eq!(device.restore_put(), Put::Fresh);
            }
            shell(&serial, &format!("pm uninstall {PACKAGE}"));
        }

        /// Checklist step 156: on Android 10 or newer, a helper that is the phone's messages app
        /// stays when its notice is removed; once the role is given back, the next one goes.
        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn the_helper_leaves_only_when_it_is_not_the_messages_app() {
            let serial = serial();
            let role = "android.app.role.SMS";
            let sdk = shell(&serial, "getprop ro.build.version.sdk")
                .trim()
                .parse::<u32>()
                .unwrap_or(0);
            let mut kept = None;
            let mut kept_path = String::new();
            if sdk >= 29 {
                let before = shell(&serial, &format!("cmd role get-role-holders {role}"));
                let before: Vec<String> = before
                    .lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .map(String::from)
                    .collect();
                let first = notice(&serial, Put::Fresh, false, &|_| {}).unwrap();
                let _ = shell(
                    &serial,
                    &format!("cmd role add-role-holder {role} {PACKAGE}"),
                );
                kept = first.remove();
                kept_path = shell(&serial, &format!("pm path {PACKAGE}"));
                let _ = shell(
                    &serial,
                    &format!("cmd role remove-role-holder {role} {PACKAGE}"),
                );
                for holder in before.iter().filter(|h| !h.contains(' ')) {
                    let _ = shell(
                        &serial,
                        &format!("cmd role add-role-holder {role} {holder}"),
                    );
                }
            }
            let second = notice(&serial, Put::Fresh, false, &|_| {}).unwrap();
            let removed = second.remove();
            let path = shell(&serial, &format!("pm path {PACKAGE}"));
            if sdk >= 29 {
                assert_eq!(kept.as_deref(), Some(STILL_MESSAGES_APP));
                assert!(kept_path.contains(PACKAGE), "{kept_path}");
            }
            assert_eq!(removed, None);
            assert!(path.trim().is_empty(), "{path}");
        }

        /// Turns the phone's calendar off for a moment, then on again.
        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn a_disabled_calendar_provider_is_an_error_not_an_empty_calendar() {
            let serial = serial();
            let calendar = "com.android.providers.calendar";
            let helper = start(&serial, Put::Fresh, &|_| {}).unwrap();
            shell(&serial, &format!("pm disable-user --user 0 {calendar}"));

            let listed = helper.items("calendar");

            shell(&serial, &format!("pm enable {calendar}"));
            assert_eq!(listed, Err(Failure::Failed("query_failed".into())));
        }

        /// Checklist step 114: times one batch of 200 calls the helper adds, each on its own as
        /// now, so plan 17 can tell whether adding them together would gain anything. The calls
        /// are removed again.
        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn the_helper_adds_200_calls_and_says_how_long_it_took() {
            let serial = serial();
            let marker = "+1555987";
            let calls: Vec<Value> = (0..200)
                .map(|i| {
                    serde_json::json!({
                        "number": format!("{marker}{i:04}"),
                        "date": (1_700_000_000_000u64 + i * 60_000).to_string(),
                        "duration": "1",
                        "type": "1",
                    })
                })
                .collect();
            let batch: Vec<&Value> = calls.iter().collect();
            let helper = start(&serial, Put::Fresh, &|_| {}).unwrap();

            let started = Instant::now();
            let added = helper.insert("calllog", &batch);
            let took = started.elapsed();

            drop(helper);
            shell(
                &serial,
                &format!(
                    "content delete --uri content://call_log/calls --where \"number LIKE '{marker}%'\""
                ),
            );
            println!(
                "helper insert: 200 calls in {} ms, {:.2} ms a call",
                took.as_millis(),
                took.as_secs_f64() * 1000.0 / 200.0
            );
            assert_eq!(added, Ok((200, 0)));
        }

        /// What the helper reads must match what the old method reads, where a phone allows both.
        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn helper_contacts_match_the_old_method() {
            let serial = serial();
            let old = shell(
                &serial,
                "content query --uri content://com.android.contacts/data --projection contact_id:mimetype:display_name:data1",
            );
            let items = start(&serial, Put::Fresh, &|_| {})
                .unwrap()
                .read("contacts.txt")
                .unwrap();
            let text = text_rows(&items, kind_of("contacts.txt").unwrap().1);
            assert!(!crate::export::people(&old).is_empty());
            // The two methods may list a contact's fields in a different order.
            let sorted = |rows: &str| {
                let mut people = crate::export::people(rows);
                people.iter_mut().for_each(|p| p.1.sort());
                people
            };
            assert_eq!(sorted(&text), sorted(&old));
            // The old method folds linked copies of a contact into one row; the helper keeps each.
            assert!(items.len() >= old.matches("Row: ").count());
        }

        /// The seed's incoming message reaches the helper. Android may hide its shell-written one
        /// from the helper; the backup must keep that one anyway. Emulator only: see
        /// docs/e2e-seed.sh.
        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn helper_messages_lose_nothing() {
            let serial = serial();
            let old = shell(
                &serial,
                "content query --uri content://sms --projection address:date:type:body",
            );
            let items = start(&serial, Put::Fresh, &|_| {})
                .unwrap()
                .read("sms.txt")
                .unwrap();
            let text = text_rows(&items, kind_of("sms.txt").unwrap().1);
            let keys = ["address", "date", "type", "body"];
            let old_rows = crate::export::rows(&old, &keys);
            let rows = crate::export::rows(&text, &keys);
            assert!(rows.iter().any(|m| m[3] == "E2E incoming"), "{text}");
            assert!(rows.iter().all(|m| old_rows.contains(m)), "{text}\n{old}");
            assert_eq!(items.len(), rows.len());

            // Android 6 does not let the shell add messages, so the seed's own may be missing.
            let seeded = old.contains("E2E hello, 日本");
            let kept = fuller(old, &keys, Some(items)).text;
            assert_eq!(kept.contains("E2E hello, 日本"), seeded, "{kept}");
            assert!(kept.contains("E2E incoming"), "{kept}");
        }

        /// What the helper reads must match what the old method reads, where a phone allows both.
        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn helper_calls_match_the_old_method() {
            let serial = serial();
            let old = shell(
                &serial,
                "content query --uri content://call_log/calls --projection number:name:date:duration:type",
            );
            let items = start(&serial, Put::Fresh, &|_| {})
                .unwrap()
                .read("call_log.txt")
                .unwrap();
            let text = text_rows(&items, kind_of("call_log.txt").unwrap().1);
            let sorted = |rows: &str| {
                let mut calls =
                    crate::export::rows(rows, &["number", "name", "date", "duration", "type"]);
                calls.sort();
                calls
            };
            assert_eq!(sorted(&text), sorted(&old));
            assert!(
                sorted(&text).iter().any(|c| c[1] == "E2E, caller"),
                "{text}"
            );
            assert_eq!(items.len(), sorted(&text).len());
        }

        /// What the helper reads must match what the old method reads, where a phone allows both.
        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn helper_calendar_matches_the_old_method() {
            let serial = serial();
            let old = shell(
                &serial,
                "content query --uri content://com.android.calendar/events --projection title:dtstart:dtend:allDay:eventLocation:description:rrule",
            );
            let items = start(&serial, Put::Fresh, &|_| {})
                .unwrap()
                .read("calendar.txt")
                .unwrap();
            let text = text_rows(&items, kind_of("calendar.txt").unwrap().1);
            let sorted = |rows: &str| {
                let keys = [
                    "title",
                    "dtstart",
                    "dtend",
                    "allDay",
                    "eventLocation",
                    "description",
                    "rrule",
                ];
                let mut events = crate::export::rows(rows, &keys);
                events.sort();
                events
            };
            assert_eq!(sorted(&text), sorted(&old));
            assert!(
                sorted(&text).iter().any(|e| e[0] == "E2E dentist"),
                "{text}"
            );
            assert_eq!(items.len(), sorted(&text).len());
        }
    }

    mod speed {
        use super::*;
        use std::time::Instant;

        /// 100,000 text messages as the helper gives them.
        fn messages() -> Vec<Value> {
            (0..100_000)
                .map(|n| {
                    json!({
                        "_id": n.to_string(),
                        "thread_id": (n % 300).to_string(),
                        "address": format!("+4479460{:05}", n % 4_000),
                        "date": (1_700_000_000_000_i64 + n * 60_000).to_string(),
                        "type": "1",
                        "read": "1",
                        "body": format!("Message {n}: see you at the station at six, \"platform 2\""),
                    })
                })
                .collect()
        }

        /// A backup's text and JSON of the messages, as all came from the helper and as 1 %
        /// were hidden from it; and a restore's requests that add them back.
        #[test]
        #[ignore = "timing run"]
        fn helper_items_to_text() {
            let keys = [
                "_id",
                "thread_id",
                "address",
                "date",
                "type",
                "read",
                "body",
            ];
            let items = messages();
            let old = text_rows(&items, &keys);
            let hidden: Vec<Value> = items.iter().skip(1_000).cloned().collect();
            // The best of 5 runs, in ms; the copies each run takes in are made before its clock.
            let saving = |given: &[Value], plain: usize| {
                (0..5)
                    .map(|_| {
                        let (old, given) = (old.clone(), given.to_vec());
                        let started = Instant::now();
                        let saved = fuller(old, &keys, Some(given));
                        let took = started.elapsed().as_secs_f64() * 1e3;
                        assert_eq!(saved.plain, plain);
                        took
                    })
                    .fold(f64::MAX, f64::min)
            };
            let all = saving(&items, 0);
            let some = saving(&hidden, 1_000);
            let refs: Vec<&Value> = items.iter().collect();
            let sent = (0..5)
                .map(|_| {
                    let started = Instant::now();
                    let (parts, _) = batches("sms", &refs);
                    let bytes: usize = parts
                        .iter()
                        .map(|b| insert_request("insert-1", "sms", b).len())
                        .sum();
                    let took = started.elapsed().as_secs_f64() * 1e3;
                    assert!(bytes > 0);
                    took
                })
                .fold(f64::MAX, f64::min);
            println!(
                "helper: 100,000 messages saved {all:.0} ms, with 1 % hidden {some:.0} ms; restore requests {sent:.0} ms (best of 5)"
            );
        }
    }
}
