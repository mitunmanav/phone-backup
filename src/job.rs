//! Running a long job off the window thread: progress messages, stop and pause, and parallel work.

use crate::backup::Summary;
use crate::phone::{AdbState, Device, Phone};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

/// One job's Stop and Pause buttons. The window makes a new one for each job and keeps it to
/// press; the job runs under it ([`Cancel::enter`]), so code deep in the job asks [`stopped`]
/// and [`hold`] without being handed it. Two jobs, or two tests, never see each other's Stop.
#[derive(Clone, Debug, Default)]
pub struct Cancel(Arc<Buttons>);

#[derive(Debug, Default)]
struct Buttons {
    stop: AtomicBool,
    pause: AtomicBool,
    /// Raised by each press of Pause, so a phone checks again after each pause.
    pauses: AtomicUsize,
    /// Threads waiting in a pause now, only for tests to know a wait began.
    waiting: AtomicUsize,
    phones: Mutex<HashMap<String, Watched>>,
}

/// Own serial, Android ID, ID file, pause count at the last check, and its answer.
type Watched = (
    String,
    Option<String>,
    Option<String>,
    usize,
    Option<JobError>,
);

thread_local! {
    /// The job this thread works for, while it does.
    static CURRENT: RefCell<Option<Cancel>> = const { RefCell::new(None) };
}

impl Cancel {
    /// Buttons for a new job: not stopped, not paused.
    pub fn new() -> Self {
        Self::default()
    }

    /// Presses Stop: the job ends at its next check, and a running adb command is killed.
    pub fn stop(&self) {
        self.0.stop.store(true, Ordering::Relaxed);
    }

    /// Presses Pause (true) or Resume (false).
    pub fn pause(&self, on: bool) {
        if on {
            self.0.pauses.fetch_add(1, Ordering::SeqCst);
            self.0.pause.store(true, Ordering::SeqCst);
        } else {
            self.0.pause.store(false, Ordering::SeqCst);
        }
    }

    /// True once Stop was pressed.
    pub fn stopped(&self) -> bool {
        self.0.stop.load(Ordering::Relaxed)
    }

    /// True while paused.
    pub fn paused(&self) -> bool {
        self.0.pause.load(Ordering::Relaxed)
    }

    /// Threads waiting in a pause now, only for tests to know a wait began.
    pub fn waiting(&self) -> usize {
        self.0.waiting.load(Ordering::Relaxed)
    }

    /// Checks at each pause since the last check, holding the lock so threads share the answer.
    fn check_phone(&self, device: &dyn Device) -> Option<JobError> {
        let serial = device.serial().to_string();
        let mut phones = self.0.phones.lock().unwrap_or_else(|e| e.into_inner());
        let phone = phones.get(&serial)?;
        if phone.4 == Some(JobError::AnotherPhone) {
            return Some(JobError::AnotherPhone);
        }
        let count = self.0.pauses.load(Ordering::SeqCst);
        if phone.3 == count {
            return phone.4.clone();
        }
        let answer = check_phone(device, self, &phone.clone());
        let phone = phones.get_mut(&serial)?;
        phone.3 = count;
        phone.4 = answer.clone();
        answer
    }

    /// Waits while paused; true when the job was stopped, before or during the wait.
    pub fn hold(&self) -> bool {
        while self.paused() && !self.stopped() {
            std::thread::sleep(Duration::from_millis(200));
        }
        self.stopped()
    }

    /// Runs the rest of this thread's work under these buttons, until the returned guard is
    /// dropped: [`stopped`] and [`hold`] on this thread then answer for them.
    #[must_use = "the job runs under these buttons only while the guard is kept"]
    pub fn enter(&self) -> Entered {
        let before = CURRENT.with(|c| c.replace(Some(self.clone())));
        Entered { before }
    }

    /// The buttons of the job this thread works for. Outside a job: buttons nobody presses.
    pub fn current() -> Self {
        CURRENT.with(|c| c.borrow().clone()).unwrap_or_default()
    }
}

/// Keeps a thread working under a job's [`Cancel`]; dropping it puts back what was there.
#[derive(Debug)]
pub struct Entered {
    before: Option<Cancel>,
}

impl Drop for Entered {
    fn drop(&mut self) {
        let before = self.before.take();
        CURRENT.with(|c| *c.borrow_mut() = before);
    }
}

/// True once Stop was pressed for the job this thread works for.
pub fn stopped() -> bool {
    CURRENT.with(|c| c.borrow().as_ref().is_some_and(Cancel::stopped))
}

/// Waits while the job this thread works for is paused; true when it was stopped, before or
/// during the wait.
pub fn hold() -> bool {
    let cancel = Cancel::current();
    hold_while(&|| cancel.paused())
}

/// [`hold`] for a pause that `paused` tells of, so a test can count how often it is asked.
pub fn hold_while(paused: &dyn Fn() -> bool) -> bool {
    while paused() && !stopped() {
        std::thread::sleep(Duration::from_millis(200));
    }
    stopped()
}

pub fn hold_phone(device: &dyn Device) -> Option<JobError> {
    hold_phone_while(device, &mut || {})
}

pub fn hold_phone_while(device: &dyn Device, on_wait: &mut dyn FnMut()) -> Option<JobError> {
    let cancel = Cancel::current();
    if other_phone(device.serial()) {
        return Some(JobError::AnotherPhone);
    }
    if cancel.stopped() {
        return Some(JobError::Stopped);
    }
    if cancel.paused() {
        cancel.0.waiting.fetch_add(1, Ordering::Relaxed);
        while cancel.paused() && !cancel.stopped() {
            std::thread::sleep(Duration::from_millis(200));
            on_wait();
        }
        cancel.0.waiting.fetch_sub(1, Ordering::Relaxed);
    }
    cancel.check_phone(device)
}

/// True when `serial` was found to be another phone after a pause in this job.
pub fn other_phone(serial: &str) -> bool {
    let cancel = Cancel::current();
    let phones = cancel.0.phones.lock().unwrap_or_else(|e| e.into_inner());
    phones
        .get(serial)
        .is_some_and(|p| p.4 == Some(JobError::AnotherPhone))
}

/// True when any phone in this job was found to be another phone after a pause.
pub fn any_other_phone() -> bool {
    let cancel = Cancel::current();
    let phones = cancel.0.phones.lock().unwrap_or_else(|e| e.into_inner());
    phones.values().any(|p| p.4 == Some(JobError::AnotherPhone))
}

fn watch(device: &dyn Device, answers: impl FnOnce() -> (String, Option<String>, Option<String>)) {
    let Some(cancel) = CURRENT.with(|c| c.borrow().clone()) else {
        return;
    };
    let serial = device.serial().to_string();
    let mut phones = cancel.0.phones.lock().unwrap_or_else(|e| e.into_inner());
    if phones.contains_key(&serial) {
        return;
    }
    let count = cancel.0.pauses.load(Ordering::SeqCst);
    let at = if cancel.paused() {
        count.saturating_sub(1)
    } else {
        count
    };
    let (id, android_id, tag) = answers();
    phones.insert(serial, (id, android_id, tag, at, None));
}

pub fn watch_phone(device: &dyn Device) {
    watch(device, || {
        (
            device.id(),
            device.android_id(),
            device.tag().ok().flatten(),
        )
    });
}

pub fn watch_phone_known(phone: &dyn Device, id: String, aid: Option<String>, tag: Option<String>) {
    watch(phone, || (id, aid, tag));
}

pub fn phone_tag_written(device: &dyn Device, tag: &str) {
    if let Some(cancel) = CURRENT.with(|c| c.borrow().clone()) {
        let mut phones = cancel.0.phones.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(phone) = phones.get_mut(device.serial()) {
            phone.2 = Some(tag.to_string());
        }
    }
}

fn check_phone(device: &dyn Device, cancel: &Cancel, start: &Watched) -> Option<JobError> {
    if cancel.stopped() {
        return Some(JobError::Stopped);
    }
    if let Some(why) = device.interrupted() {
        return Some(why);
    }
    let (id, android_id) = (device.id(), device.android_id());
    let Ok(tag) = device.tag() else {
        // A phone that stopped answering is disconnected, never another phone.
        return Some(JobError::Disconnected);
    };
    if let Some(why) = device.interrupted() {
        return Some(why);
    }
    let (start_id, start_android, start_tag, ..) = start;
    let changed = id != *start_id && !(id == device.serial() && *start_id != device.serial())
        || android_id != *start_android
        || tag != *start_tag;
    changed.then_some(JobError::AnotherPhone)
}

/// The time a wait goes by. `Real` sleeps; `Test` only counts, so a scenario test of a
/// three-minute wait for the user takes no time and gives the same answer on every run.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Clock {
    #[default]
    Real,
    Test,
}

/// How a [`poll_until`] wait ended.
#[derive(Debug, PartialEq, Eq)]
pub enum Waited<T> {
    /// `check` gave this answer.
    Done(T),
    /// `cancel` said to stop.
    Cancelled,
    /// The time ran out.
    TimedOut,
}

/// Asks `check` at once and then every `every` until it answers, `cancel` says to stop or
/// `limit` has gone by on `clock`. `check` is asked once more when the time is up, so an
/// answer that came during the last wait still counts.
pub fn poll_until<T>(
    clock: Clock,
    limit: Duration,
    every: Duration,
    cancel: impl Fn() -> bool,
    mut check: impl FnMut() -> Option<T>,
) -> Waited<T> {
    let start = std::time::Instant::now();
    let mut counted = Duration::ZERO;
    loop {
        if cancel() {
            return Waited::Cancelled;
        }
        if let Some(answer) = check() {
            return Waited::Done(answer);
        }
        let gone = match clock {
            Clock::Real => start.elapsed(),
            Clock::Test => counted,
        };
        if gone >= limit {
            return Waited::TimedOut;
        }
        let nap = every.min(limit - gone);
        match clock {
            Clock::Real => std::thread::sleep(nap),
            Clock::Test => counted += nap,
        }
    }
}

/// Runs `work` on every item across a few threads and returns the results in item order.
/// `tick` runs on the calling thread about 20 times a second with how many items are done, so
/// progress can be shown by code that is not thread-safe. Four threads at most: more gain little
/// on one disk, and a spinning disk slows down when many files are read at once.
pub fn par_map<T: Sync, R: Send>(
    items: &[T],
    work: impl Fn(&T) -> R + Sync,
    tick: &mut dyn FnMut(usize),
) -> Vec<R> {
    let threads = std::thread::available_parallelism()
        .map_or(2, |n| n.get())
        .clamp(1, 4);
    par_map_on(threads, items, work, tick)
}

/// [`par_map`] on `threads` threads, for a drive known to gain from more than four
/// ([`crate::disk::read_threads`]).
pub fn par_map_on<T: Sync, R: Send>(
    threads: usize,
    items: &[T],
    work: impl Fn(&T) -> R + Sync,
    tick: &mut dyn FnMut(usize),
) -> Vec<R> {
    // Nothing to do: no worker, and no wait for one to finish.
    if items.is_empty() {
        tick(0);
        return Vec::new();
    }
    let threads = threads.clamp(1, items.len());
    let (next, done) = (AtomicUsize::new(0), AtomicUsize::new(0));
    // The workers work for the same job, so they see its Stop.
    let cancel = Cancel::current();
    let mut out: Vec<Option<R>> = std::iter::repeat_with(|| None).take(items.len()).collect();
    std::thread::scope(|s| {
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                s.spawn(|| {
                    let _job = cancel.enter();
                    let mut mine = Vec::new();
                    loop {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        let Some(item) = items.get(i) else { break };
                        mine.push((i, work(item)));
                        done.fetch_add(1, Ordering::Relaxed);
                    }
                    mine
                })
            })
            .collect();
        let mut nap = Duration::from_millis(1);
        while !workers.iter().all(|w| w.is_finished()) {
            tick(done.load(Ordering::Relaxed));
            std::thread::sleep(nap);
            nap = (nap * 2).min(Duration::from_millis(50));
        }
        for w in workers {
            // A panic in `work` is passed on, as it would be without threads.
            for (i, r) in w.join().unwrap_or_else(|e| std::panic::resume_unwind(e)) {
                out[i] = Some(r);
            }
        }
    });
    tick(items.len());
    out.into_iter().flatten().collect()
}

/// Why a job ended early, for the code that has to tell one reason from another. Each says to
/// the user what it always said; only [`JobError::Other`] carries its own words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JobError {
    /// Stop was pressed.
    Stopped,
    /// The phone went away.
    Disconnected,
    /// Another phone is connected in this phone's place.
    AnotherPhone,
    /// The phone stopped answering, so the job was ended.
    Stalled,
    /// The backup has a password that was not entered this session (`Msg::Locked`).
    Locked,
    /// The backup needs to know whether a folder holds this phone's backups (`Msg::AskFolder`).
    AskFolder,
    /// Anything else, in words for the user.
    Other(String),
}

impl JobError {
    /// The reason an io error carries, when one of these was put in it (as reading a sealed
    /// file of a locked backup does).
    pub fn of_io(e: &std::io::Error) -> Option<JobError> {
        e.get_ref()?.downcast_ref::<JobError>().cloned()
    }

    /// An io error of `kind` that carries this reason, for [`JobError::of_io`] to find again.
    pub fn into_io(self, kind: std::io::ErrorKind) -> std::io::Error {
        std::io::Error::new(kind, self)
    }
}

impl std::fmt::Display for JobError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            JobError::Stopped => {
                "You stopped the backup. Files copied so far are kept; press Try again to continue."
            }
            JobError::Disconnected => {
                "The phone was disconnected. Files copied so far are kept; plug it back in and press Try again to continue."
            }
            JobError::AnotherPhone => {
                "Another phone is connected now, so the job was ended. Files copied so far are kept; connect the first phone again and press Try again."
            }
            JobError::Stalled => {
                "The phone stopped answering, so the job was ended. Files copied so far are kept; unlock the phone and check its cable or Wi-Fi, then press Try again."
            }
            JobError::Locked => "This backup has a password. Enter it to continue.",
            JobError::AskFolder => {
                "Phone Backup cannot tell whether a backup folder holds this phone's backups, because many phones share its serial number. Start it again to answer whether the folder is this phone's."
            }
            JobError::Other(words) => words,
        })
    }
}

impl std::error::Error for JobError {}

impl From<String> for JobError {
    fn from(words: String) -> Self {
        JobError::Other(words)
    }
}

impl From<&str> for JobError {
    fn from(words: &str) -> Self {
        JobError::Other(words.into())
    }
}

/// For the many jobs whose errors are only shown: the reason in words.
impl From<JobError> for String {
    fn from(e: JobError) -> Self {
        e.to_string()
    }
}

/// What a backup says about the phone it is on now: the phone it is about (its adb serial, or
/// None in File transfer mode), and the warning for the user. `None` words start a phone and
/// take the warning of the phone before away.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Warning {
    pub serial: Option<String>,
    pub words: Option<String>,
}

/// A question a backup asks before it writes anything: which phone a folder in doubt belongs
/// to, by serial, model, Android ID, ID file and the folder's last backup date.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FolderQuestion {
    pub phone: String,
    pub model: String,
    pub mtp: bool,
    pub android_id: Option<String>,
    pub phone_id: Option<String>,
    pub folder: PathBuf,
    pub last_backup: Option<String>,
}

/// What the backup reports back to the window while it runs.
pub enum Msg {
    Status(String),
    /// A restore check's count for one kind of thing: what a restore would add.
    Preview(crate::restore::Row),
    Progress {
        done: usize,
        total: usize,
        now: String,
    },
    /// How far "Check file contents" got: files hashed on the phone, then their copies on this
    /// computer (`now`, the one being read).
    Checking {
        done: usize,
        total: usize,
        now: String,
    },
    /// A step of a job that is not a copy of files, such as saving personal data: its line for
    /// the user, and how many of its parts are done of how many, for a progress bar.
    Step {
        done: usize,
        total: usize,
        line: String,
    },
    /// A backup's bytes copied and to copy, for each of `KINDS` and then apps.
    Tiles([u64; 6], [u64; 6]),
    /// The phones connected.
    Phones(Vec<Phone>),
    /// How adb is, as the phone watch found it, and whether the window had asked for it: a look
    /// begun before that may still tell of the adb there was.
    Adb(AdbState, bool),
    Wifi(Result<String, String>),
    /// The download of adb ended.
    GotAdb(Result<(), String>),
    /// What the update check found: a newer version, or None for up to date.
    Update(Result<Option<String>, String>),
    /// The phone report was saved and opened, or why it was not.
    PhoneReport(Result<(), String>),
    Done(Result<Vec<Summary>, String>),
    /// What `backup::read_sizes` found on the phone with this serial.
    Sizes(String, Vec<(String, u64)>, u64),
    /// A restore or transfer ended: what it did and how many files and apps failed, or why it stopped.
    Restored(Result<(String, usize), String>),
    /// The backup folder checked and what the check found.
    Verified(PathBuf, Result<String, String>),
    /// A test restore of a backup folder ended: Ok when it passed, Err when it did not, both in
    /// words.
    Drilled(PathBuf, Result<String, String>),
    /// An export ended: its folder, and what it made or why it stopped.
    Exported(PathBuf, Result<String, JobError>),
    /// A phone-to-phone check: the source phone's serial, its backup folder and the files and
    /// apps of this run, once backed up.
    Transferred(
        Option<(String, PathBuf, HashSet<PathBuf>)>,
        Result<String, String>,
    ),
    /// A copy between backups, or a delete, ended.
    Tidied(Result<String, String>),
    /// Sizes of backup folders, in bytes.
    FolderSizes(Vec<(PathBuf, u64)>),
    /// The job needs this backup's password first.
    Locked(PathBuf),
    /// The job needs to know whether a folder holds this phone's backups or another phone's.
    AskFolder(FolderQuestion),
    /// What the user should know while the job runs, such as a phone that may lock during it.
    Warning(Warning),
}

/// Keeps Windows from sleeping while this thread runs a job; `false` lets it sleep again.
#[cfg_attr(not(any(windows, target_os = "linux")), allow(unused_variables))]
pub fn keep_awake(on: bool) {
    // SAFETY: only sets a flag for the calling thread; no pointers involved.
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Power::*;
        SetThreadExecutionState(if on {
            ES_CONTINUOUS | ES_SYSTEM_REQUIRED
        } else {
            ES_CONTINUOUS
        });
    }
    #[cfg(target_os = "linux")]
    awake::AWAKE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .set(on, awake::inhibit, awake::desktop);
}

/// Keeping Linux awake. The system's login manager (logind) holds off sleep for as long as a
/// program it was asked by runs: `systemd-inhibit` here, which in turn runs `cat` on a pipe this
/// app holds. Ending the hold closes the pipe; if the app closes or crashes, the system closes it,
/// so sleep is never held off after the app is gone. One hold serves every job running at once.
///
/// Before systemd 257 (Ubuntu 24.04, Mint 22, Fedora 41) logind ignores a hold for the user who
/// took it, and the desktop's automatic suspend is asked for as that same user. So the desktop
/// itself is asked too, through its portal: its hold ends when the request is closed or when the app's
/// connection to it closes, so it too ends with the app.
#[cfg(target_os = "linux")]
mod awake {
    use std::process::{Child, Command, Stdio};
    use std::sync::Mutex;

    pub(super) static AWAKE: Mutex<Awake> = Mutex::new(Awake {
        jobs: 0,
        hold: None,
        desktop: None,
    });

    /// How many jobs want the computer awake, and what holds off sleep for them.
    pub(super) struct Awake {
        pub(super) jobs: usize,
        pub(super) hold: Option<Child>,
        pub(super) desktop: Option<DesktopHold>,
    }

    impl Awake {
        /// One more job wants the computer awake (`on`), or one fewer. The first starts the
        /// holds with `start` and `desktop`; the last one out ends them.
        pub(super) fn set(
            &mut self,
            on: bool,
            start: impl FnOnce() -> Option<Child>,
            desktop: impl FnOnce() -> Option<DesktopHold>,
        ) {
            if on {
                self.jobs += 1;
                if self.jobs == 1 {
                    self.hold = start();
                    self.desktop = desktop();
                }
            } else {
                self.jobs = self.jobs.saturating_sub(1);
                if self.jobs == 0 {
                    if let Some(mut hold) = self.hold.take() {
                        drop(hold.stdin.take());
                        let _ = hold.kill();
                        let _ = hold.wait();
                    }
                    self.desktop = None;
                }
            }
        }
    }

    /// Asks logind to hold off sleep until the pipe to `cat` closes. None when the system has
    /// no logind (a computer without systemd): it then sleeps as it would.
    pub(super) fn inhibit() -> Option<Child> {
        Command::new(SYSTEMD_INHIBIT)
            .args(INHIBIT)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .ok()
    }

    /// systemd-inhibit from the system's own folder: never searched for on PATH, which may hold
    /// anything, such as a program in ~/.local/bin run at every job.
    pub(super) const SYSTEMD_INHIBIT: &str = "/usr/bin/systemd-inhibit";

    /// What `systemd-inhibit` is told: sleep only, as Windows is told (the screen may still turn
    /// off), and refused, not just put off, while the hold lasts.
    pub(super) const INHIBIT: [&str; 5] = [
        "--what=sleep",
        "--who=Phone Backup",
        "--why=A phone backup or restore is running",
        "--mode=block",
        "cat",
    ];

    /// What the desktop portal is asked to hold off: suspend (4) and going idle (8), which is
    /// what starts the desktop's automatic suspend. The library built without the window never
    /// asks the desktop (see `desktop`), so there only its tests use what follows.
    #[cfg_attr(not(feature = "gui"), allow(dead_code))]
    pub(super) const DESKTOP_FLAGS: u32 = 4 | 8;

    /// The reason the desktop may show for the hold.
    #[cfg_attr(not(feature = "gui"), allow(dead_code))]
    pub(super) const WHY: &str = "A phone backup or restore is running";

    /// A connection to the desktop portal, as the hold needs it.
    #[cfg_attr(not(feature = "gui"), allow(dead_code))]
    pub(super) trait Portal: Send {
        /// Asks the portal to hold off what `flags` names; the request's handle, or None when it
        /// refused or is not there.
        fn inhibit(&self, flags: u32, why: &str) -> Option<String>;
        /// Ends the hold asked for under `handle`.
        fn close(&self, handle: &str);
    }

    /// The desktop's hold while it lasts: dropping it closes the request, then the connection.
    pub(super) struct DesktopHold {
        portal: Box<dyn Portal>,
        handle: String,
    }

    #[cfg_attr(not(feature = "gui"), allow(dead_code))]
    impl DesktopHold {
        /// Asks `portal` to keep the computer awake. None when it would not: the computer then
        /// has only logind's hold.
        pub(super) fn ask(portal: Box<dyn Portal>) -> Option<DesktopHold> {
            let handle = portal.inhibit(DESKTOP_FLAGS, WHY)?;
            Some(DesktopHold { portal, handle })
        }
    }

    impl Drop for DesktopHold {
        fn drop(&mut self) {
            self.portal.close(&self.handle);
        }
    }

    /// The desktop's hold, through the session's D-Bus. None without a desktop portal.
    #[cfg(feature = "gui")]
    pub(super) fn desktop() -> Option<DesktopHold> {
        bus::connect().and_then(|bus| DesktopHold::ask(Box::new(bus)))
    }

    /// The library built without the window has no D-Bus library: logind's hold only.
    #[cfg(not(feature = "gui"))]
    pub(super) fn desktop() -> Option<DesktopHold> {
        None
    }

    /// The portal over the session's D-Bus, through zbus.
    #[cfg(feature = "gui")]
    mod bus {
        use futures_executor::block_on;
        use std::collections::HashMap;
        use std::time::Duration;
        use zbus::Connection;
        use zbus::zvariant::{OwnedObjectPath, Value};

        const PORTAL: &str = "org.freedesktop.portal.Desktop";

        /// A job's start waits on the desktop at most this long for each answer.
        const WAIT: Duration = Duration::from_secs(5);

        /// A connection of the app's own to the session's D-Bus. None when there is none, as
        /// under su or on a computer without a desktop.
        pub(super) fn connect() -> Option<Connection> {
            let builder = zbus::connection::Builder::session().ok()?;
            block_on(builder.method_timeout(WAIT).build()).ok()
        }

        impl super::Portal for Connection {
            fn inhibit(&self, flags: u32, why: &str) -> Option<String> {
                let options = HashMap::from([("reason", Value::from(why))]);
                let reply = block_on(self.call_method(
                    Some(PORTAL),
                    "/org/freedesktop/portal/desktop",
                    Some("org.freedesktop.portal.Inhibit"),
                    "Inhibit",
                    &("", flags, options),
                ))
                .ok()?;
                let handle: OwnedObjectPath = reply.body().deserialize().ok()?;
                Some(handle.as_str().to_owned())
            }

            fn close(&self, handle: &str) {
                let _ = block_on(self.call_method(
                    Some(PORTAL),
                    handle,
                    Some("org.freedesktop.portal.Request"),
                    "Close",
                    &(),
                ));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reason_put_in_an_io_error_is_found_again() {
        let locked = JobError::Locked.into_io(std::io::ErrorKind::PermissionDenied);
        assert_eq!(locked.kind(), std::io::ErrorKind::PermissionDenied);
        assert_eq!(JobError::of_io(&locked), Some(JobError::Locked));
        assert_eq!(locked.to_string(), JobError::Locked.to_string());

        // The same words alone are not the reason.
        let look_alike = std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            JobError::Locked.to_string(),
        );
        assert_eq!(JobError::of_io(&look_alike), None);
        assert_eq!(JobError::of_io(&std::io::Error::other("disk full")), None);
    }

    #[test]
    fn other_words_stay_as_they_were_written() {
        let e: JobError = "Cannot read sms.txt".into();
        assert_eq!(e, JobError::Other("Cannot read sms.txt".into()));
        assert_eq!(String::from(e), "Cannot read sms.txt");
        assert_ne!(
            JobError::from(JobError::Stopped.to_string()),
            JobError::Stopped
        );
    }

    #[test]
    fn par_map_keeps_order_and_counts_to_the_end() {
        let items: Vec<u32> = (0..1000).collect();
        let mut last = 0;
        let out = par_map(&items, |n| n * 2, &mut |done| last = done);
        assert_eq!(out, items.iter().map(|n| n * 2).collect::<Vec<_>>());
        assert_eq!(last, 1000);
        assert!(par_map(&[] as &[u32], |n| *n, &mut |_| {}).is_empty());
    }

    #[test]
    #[should_panic(expected = "item 7 is bad")]
    fn par_map_passes_on_a_panic_in_the_work() {
        let items: Vec<u32> = (0..20).collect();
        par_map(
            &items,
            |n| {
                assert!(*n != 7, "item 7 is bad");
                *n
            },
            &mut |_| {},
        );
    }

    #[test]
    fn stop_and_pause_are_pressed_for_one_job_only() {
        let (mine, theirs) = (Cancel::new(), Cancel::new());
        let _job = mine.enter();
        assert!(!stopped());

        theirs.stop();
        theirs.pause(true);
        assert!(!stopped());
        assert!(!hold());

        mine.stop();
        assert!(stopped());
        assert!(hold());
        assert!(theirs.stopped() && mine.stopped());
    }

    #[test]
    fn outside_a_job_nothing_is_stopped_and_leaving_one_puts_back_the_last() {
        assert!(!stopped());
        let outer = Cancel::new();
        let _outer = outer.enter();
        {
            let inner = Cancel::new();
            inner.stop();
            let _inner = inner.enter();
            assert!(stopped());
        }
        assert!(!stopped());
        outer.stop();
        assert!(stopped());
        assert!(Cancel::current().stopped());
    }

    #[test]
    fn a_paused_job_waits_until_resumed_or_stopped() {
        let cancel = Cancel::new();
        let _job = cancel.enter();
        let looks = std::cell::Cell::new(0);

        // Resume is pressed on the second look at the button.
        cancel.pause(true);
        let resumed = hold_while(&|| {
            looks.set(looks.get() + 1);
            if looks.get() == 2 {
                cancel.pause(false);
            }
            cancel.paused()
        });
        assert!(!resumed);
        assert_eq!(looks.get(), 2);

        // Stop is pressed on the second look instead.
        looks.set(0);
        cancel.pause(true);
        let stopped = hold_while(&|| {
            looks.set(looks.get() + 1);
            if looks.get() == 2 {
                cancel.stop();
            }
            cancel.paused()
        });
        assert!(stopped);
        assert!(
            cancel.hold(),
            "a stopped job does not wait, even when paused"
        );
    }

    #[test]
    fn par_map_of_nothing_runs_no_work_and_counts_zero_once() {
        let mut ticks = Vec::new();
        let out = par_map_on(
            8,
            &[] as &[u32],
            |_| -> u32 { unreachable!("no item, no work") },
            &mut |done| ticks.push(done),
        );
        assert!(out.is_empty());
        assert_eq!(ticks, [0]);
    }

    #[test]
    fn par_map_workers_see_their_jobs_stop() {
        let cancel = Cancel::new();
        let _job = cancel.enter();
        let items: Vec<u32> = (0..64).collect();
        let seen = par_map(
            &items,
            |n| {
                if *n == 0 {
                    cancel.stop();
                }
                stopped()
            },
            &mut |_| {},
        );
        assert!(seen[0]);
        let other = std::thread::spawn(|| par_map(&[1], |_| stopped(), &mut |_| {}));
        assert_eq!(other.join().unwrap(), [false]);
    }

    #[test]
    fn a_wait_on_the_test_clock_asks_every_second_up_to_the_limit_and_once_more() {
        let mut asked = 0;
        let waited: Waited<()> = poll_until(
            Clock::Test,
            Duration::from_secs(180),
            Duration::from_secs(1),
            || false,
            || {
                asked += 1;
                None
            },
        );
        assert_eq!(waited, Waited::TimedOut);
        assert_eq!(asked, 181);
    }

    #[test]
    fn a_wait_ends_on_the_first_answer() {
        let mut asked = 0;
        let waited = poll_until(
            Clock::Test,
            Duration::from_secs(180),
            Duration::from_secs(1),
            || false,
            || {
                asked += 1;
                (asked == 3).then_some("switched")
            },
        );
        assert_eq!(waited, Waited::Done("switched"));
        assert_eq!(asked, 3);
    }

    #[test]
    fn a_cancel_ends_a_wait_before_the_next_question() {
        let asked = std::cell::Cell::new(0);
        let waited: Waited<()> = poll_until(
            Clock::Test,
            Duration::from_secs(180),
            Duration::from_secs(1),
            || asked.get() >= 2,
            || {
                asked.set(asked.get() + 1);
                None
            },
        );
        assert_eq!(waited, Waited::Cancelled);
        assert_eq!(asked.get(), 2);
    }

    #[test]
    fn the_last_nap_is_cut_to_the_time_left() {
        let mut asked = 0;
        let waited: Waited<()> = poll_until(
            Clock::Test,
            Duration::from_millis(2500),
            Duration::from_secs(1),
            || false,
            || {
                asked += 1;
                None
            },
        );
        assert_eq!(waited, Waited::TimedOut);
        // At 0, 1, 2 and 2.5 seconds.
        assert_eq!(asked, 4);
    }

    /// Timing runs: `cargo speed`.
    mod speed {
        use super::*;
        use std::time::Instant;

        /// A pass over an empty list, as the duplicates and free-space tools make when a
        /// group has nothing in it.
        #[test]
        #[ignore = "timing run"]
        fn par_map_of_nothing_per_call() {
            let calls = 1_000;
            let started = Instant::now();
            for _ in 0..calls {
                assert!(par_map_on(4, &[] as &[u32], |n| *n, &mut |_| {}).is_empty());
            }
            let took = started.elapsed();
            println!(
                "parnone: par_map_on of an empty list {:.2} µs per call ({calls} calls)",
                took.as_secs_f64() * 1e6 / f64::from(calls)
            );
        }
    }

    /// Keeping Linux awake, with a stand-in for systemd-inhibit and for the desktop portal.
    #[cfg(target_os = "linux")]
    mod awake {
        use crate::job::awake::*;
        use std::process::{Child, Command, Stdio};
        use std::sync::{Arc, Mutex};

        /// A stand-in for systemd-inhibit that runs until its pipe closes, as the real one does.
        fn held() -> Option<Child> {
            Command::new("cat")
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .spawn()
                .ok()
        }

        #[test]
        fn one_hold_serves_every_job_and_ends_with_the_last() {
            let mut awake = Awake {
                jobs: 0,
                hold: None,
                desktop: None,
            };

            awake.set(true, held, || None);
            let first = awake.hold.as_ref().map(Child::id);
            awake.set(true, held, || None);
            assert_eq!(awake.hold.as_ref().map(Child::id), first);
            awake.set(false, held, || None);
            assert!(awake.hold.is_some());
            awake.set(false, held, || None);

            assert!(awake.hold.is_none());
            assert_eq!(awake.jobs, 0);
        }

        #[test]
        fn a_job_ending_twice_does_not_end_another_jobs_hold() {
            let mut awake = Awake {
                jobs: 0,
                hold: None,
                desktop: None,
            };

            awake.set(false, held, || None);
            awake.set(true, held, || None);

            assert_eq!(awake.jobs, 1);
            assert!(awake.hold.is_some());
            awake.set(false, held, || None);
        }

        #[test]
        fn a_computer_without_logind_runs_the_job_awake_or_not() {
            let mut awake = Awake {
                jobs: 0,
                hold: None,
                desktop: None,
            };

            awake.set(true, || None, || None);
            awake.set(false, || None, || None);

            assert_eq!(awake.jobs, 0);
        }

        /// A stand-in for the desktop portal that writes down what it is asked.
        struct FakePortal(Arc<Mutex<Vec<String>>>);

        impl Portal for FakePortal {
            fn inhibit(&self, flags: u32, why: &str) -> Option<String> {
                let mut asked = self.0.lock().unwrap();
                asked.push(format!("inhibit {flags} {why}"));
                Some(format!("/request/{}", asked.len()))
            }

            fn close(&self, handle: &str) {
                self.0.lock().unwrap().push(format!("close {handle}"));
            }
        }

        #[test]
        fn the_desktop_is_asked_when_the_first_job_starts_and_let_go_when_the_last_ends() {
            let asked = Arc::new(Mutex::new(Vec::new()));
            let desktop = || DesktopHold::ask(Box::new(FakePortal(asked.clone())));
            let mut awake = Awake {
                jobs: 0,
                hold: None,
                desktop: None,
            };

            awake.set(true, || None, desktop);
            awake.set(true, || None, desktop);
            awake.set(false, || None, desktop);
            assert_eq!(
                *asked.lock().unwrap(),
                ["inhibit 12 A phone backup or restore is running"]
            );

            awake.set(false, || None, desktop);
            assert_eq!(
                *asked.lock().unwrap(),
                [
                    "inhibit 12 A phone backup or restore is running",
                    "close /request/1"
                ]
            );
            assert!(awake.desktop.is_none());
        }

        #[test]
        fn a_desktop_that_refuses_leaves_loginds_hold_in_place() {
            struct Refuses;
            impl Portal for Refuses {
                fn inhibit(&self, _: u32, _: &str) -> Option<String> {
                    None
                }
                fn close(&self, _: &str) {
                    unreachable!("nothing was held");
                }
            }
            let mut awake = Awake {
                jobs: 0,
                hold: None,
                desktop: None,
            };

            awake.set(true, held, || DesktopHold::ask(Box::new(Refuses)));

            assert!(awake.desktop.is_none());
            assert!(awake.hold.is_some());
            awake.set(false, held, || None);
            assert!(awake.hold.is_none());
        }

        #[test]
        fn systemd_inhibit_is_run_from_the_systems_folder_not_found_on_path() {
            assert!(std::path::Path::new(SYSTEMD_INHIBIT).is_absolute());
            assert!(SYSTEMD_INHIBIT.starts_with("/usr/bin/"));
        }

        #[test]
        fn logind_is_asked_to_refuse_sleep_and_to_wait_on_the_pipe() {
            assert!(INHIBIT.contains(&"--what=sleep"));
            assert!(INHIBIT.contains(&"--mode=block"));
            assert_eq!(INHIBIT.last(), Some(&"cat"));
        }
    }
}
