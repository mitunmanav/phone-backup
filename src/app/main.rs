// No console window behind the app on Windows.
#![windows_subsystem = "windows"]
// Tests build their made-up backups with plain writes; the app writes through src/disk.
#![cfg_attr(test, allow(clippy::disallowed_methods))]

mod clip;
mod events;
mod fixture;
mod jobs;
mod lifecycle;
mod prefs;
mod sound;
mod ui;

use eframe::egui::{
    self, Align, Align2, Color32, FontFamily, FontId, Layout, Rect, RichText, Stroke, StrokeKind,
    TextStyle, vec2,
};
use fixture::*;
use jobs::Event;
use lifecycle::remove_old_open_copies;
use phone_backup::backup::{FolderList, KINDS, Kept, Pick, Summary, Tally};
use phone_backup::job::Msg;
use phone_backup::phone::Phone;
use phone_backup::restore::FLAGS;
use phone_backup::words::{count, files, or_list, size};
use phone_backup::{
    auto, backup, disk, estimate, export, job, library, password, phone, restore, store, tools,
    words,
};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};
use std::{env, fs, thread};
use ui::*;

/// What the bar at the foot of the Back up and Restore pages says and offers.
struct Cmd {
    title: String,
    note: String,
    label: &'static str,
    enabled: bool,
    /// Restore only: what the main button runs, and whether it only checks.
    plan: Option<(Plan, bool)>,
    /// A finished job: the main button opens this instead of running anything.
    open: Option<PathBuf>,
    /// A finished or stopped job: offer a way back to the choices, so it is not the end of the
    /// road.
    again: bool,
}

/// Debug builds opened on PB_FIXTURE test data: they must not save their fake folder, zoom or
/// window size over the real settings.
fn test_run() -> bool {
    cfg!(debug_assertions) && env::var_os("PB_FIXTURE").is_some()
}

fn main() -> eframe::Result {
    dlls_from_system32_only();
    // The desktop's settings are asked while the window is made, not before it shows.
    #[cfg(target_os = "linux")]
    ask_desktop_ahead();
    let Some(_one_window) = lifecycle::OneWindow::claim(lifecycle::ONE_WINDOW) else {
        lifecycle::say_already_open();
        return Ok(());
    };
    let viewport = egui::ViewportBuilder::default();
    // Linux only: eframe also names the folder of the saved window size after it, which on
    // Windows would lose the size saved so far.
    #[cfg(target_os = "linux")]
    let viewport = viewport.with_app_id(lifecycle::APP_ID);
    let options = eframe::NativeOptions {
        viewport: viewport
            .with_title("Phone Backup")
            .with_inner_size([960.0, 700.0])
            .with_min_inner_size([360.0, 540.0])
            .with_icon({
                let (rgba, n) = logo_pixels(true);
                egui::IconData {
                    rgba,
                    width: n as u32,
                    height: n as u32,
                }
            }),
        persist_window: !test_run(),
        wgpu_options: graphics(),
        ..Default::default()
    };
    eframe::run_native(
        "Phone Backup",
        options,
        Box::new(|cc| Ok(Box::new(App::new(cc)))),
    )
}

/// DLLs loaded from now on come from System32 only, never from the folder the exe sits in: a
/// portable exe in Downloads may sit beside a planted DLL of a system name. build.rs sets the
/// same rule for the DLLs the exe needs at start.
fn dlls_from_system32_only() {
    #[cfg(windows)]
    {
        const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x0000_0800;
        // Declared here: windows-sys has it only behind a feature this app does not otherwise need.
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn SetDefaultDllDirectories(flags: u32) -> i32;
        }
        // SAFETY: takes a flag value and changes only where this process looks for DLLs.
        // A failure leaves Windows' usual search, which is no worse than before.
        unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) };
    }
}

/// eframe's graphics setup, with two changes measured in docs/plans/17-speed.md (phase 6). The
/// window draws with DX12, which used the least GPU memory and GPU time; OpenGL, which used
/// twice the GPU time while the courier walks, only where DX12 has no graphics card. Both are
/// looked for as the window opens: checking for DX12 before it delayed the window by 70 ms
/// and saved only 4 to 12 MB. And wgpu sets GPU memory aside in blocks of 8 to 64 MB rather
/// than 128 to 256 MB: the window needs a few MB.
fn graphics() -> eframe::egui_wgpu::WgpuConfiguration {
    use eframe::egui_wgpu::{WgpuConfiguration, WgpuSetup};
    use eframe::wgpu::{DeviceDescriptor, MemoryHints};
    let mut config = WgpuConfiguration::default();
    // One frame waiting to be shown, not eframe's two: the window draws little, and DX12 then
    // keeps one buffer fewer (docs/plans/17-speed.md).
    config.surface.desired_maximum_frame_latency = Some(1);
    if let WgpuSetup::CreateNew(new) = &mut config.wgpu_setup {
        let device = new.device_descriptor.clone();
        new.device_descriptor = Arc::new(move |adapter| {
            let asked = device(adapter);
            DeviceDescriptor {
                memory_hints: MemoryHints::MemoryUsage,
                // DX12 sets aside a table entry for every texture that can be in use at once,
                // a million by default: about 60 MB of memory and 60 MB of GPU memory for a
                // window that holds a few hundred pictures at most (docs/plans/17-speed-limits.md).
                required_limits: eframe::wgpu::Limits {
                    max_non_sampler_bindings: TEXTURES_AT_ONCE
                        .min(adapter.limits().max_non_sampler_bindings),
                    ..asked.required_limits
                },
                ..asked
            }
        });
        new.native_adapter_selector = Some(Arc::new(|adapters, surface| {
            adapters
                .iter()
                .filter(|a| surface.is_none_or(|s| a.is_surface_supported(s)))
                .min_by_key(|a| adapter_rank(&a.get_info()))
                .cloned()
                .ok_or_else(|| NO_ADAPTER.into())
        }));
    }
    config
}

/// Why the window cannot open, when no graphics adapter can draw it: in the graphics engines
/// each system's window uses.
const NO_ADAPTER: &str = phone_backup::by_system!(
    "No DX12 or OpenGL graphics adapter can draw the window.",
    "No Vulkan or OpenGL graphics adapter can draw the window."
);

/// The most textures the window can hold at once: each picture shown is one. Far above what it
/// holds (400 thumbnails kept, the previews of one conversation): their memory runs out first.
const TEXTURES_AT_ONCE: u32 = 65_536;

/// The order graphics adapters are tried in, lowest first: a graphics card before software
/// drawing; DX12 before OpenGL; and, as eframe chose before, a card of its own before one
/// built into the processor.
fn adapter_rank(info: &eframe::wgpu::AdapterInfo) -> (bool, bool, u8) {
    use eframe::wgpu::{Backend, DeviceType};
    let software = matches!(info.device_type, DeviceType::Cpu | DeviceType::Other);
    let kind = match info.device_type {
        DeviceType::DiscreteGpu => 0,
        DeviceType::IntegratedGpu => 1,
        _ => 2,
    };
    (software, info.backend != Backend::Dx12, kind)
}

/// The files in a backup: path, size and time, from `restore::backup_listing`.
type Listed = Result<Vec<(PathBuf, u64, i64)>, String>;
/// What `backup::read_sizes` found: every file and its size when files were asked for, and the
/// size of the apps.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Measured {
    /// Every file as (path inside its storage, size); None when only apps were measured.
    pub(crate) files: Option<Arc<Vec<(String, u64)>>>,
    /// The total size of the installed apps.
    pub(crate) apps: u64,
}
/// What `backup::mtp_folders` found: the phone's top folders, or why it could not read them.
type TopFolders = Result<FolderList, String>;
/// What one part of a phone's backup folder was read to hold: None when it was not asked for
/// (files or apps were not wanted), Some(None) when it could not be read, Some(Some(_)) when read.
type ReadPart<T> = Option<Option<T>>;
/// The files and apps size a phone's backup folder holds (None before its first backup there),
/// or why they could not be read.
type HeldReading = Result<Option<(PathBuf, ReadPart<Arc<estimate::Held>>, ReadPart<u64>)>, String>;

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Backup,
    Restore,
    Transfer,
    Tools,
    Settings,
    /// A backup's messages, contacts, calls and calendar, opened from Tools.
    Read,
    /// Pages opened from Settings.
    Privacy,
    License,
    /// How to turn on USB debugging, opened from Back up or Settings.
    Help,
}

/// What the running (or last) job is.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Job {
    Backup,
    /// Restores, checks and phone-to-phone transfers: they all end in a restore.
    Restore,
    /// Copying files from one backup into another.
    Copy,
    /// Moving a backup to the Recycle Bin (the Trash on Linux); it cannot be stopped.
    Delete,
    /// Re-hashing a backup against its checksums.
    Verify,
    /// Reading a sample of a backup back to a temporary folder to prove it comes back.
    Drill,
    /// Exporting a backup to files other apps open.
    Export,
    /// Sealing or opening a backup's files after its password changed.
    Protect,
}

/// A page of the password dialog.
enum PwStep {
    /// Giving a backup a password: typed twice, whether it protects everything, and the
    /// "I understand" tick.
    New {
        pw: zeroize::Zeroizing<String>,
        again: zeroize::Zeroizing<String>,
        all: bool,
        sure: bool,
        err: Option<String>,
    },
    /// What to do with a backup that has a password: whether it protects everything, a change
    /// that was stopped part way, and whether a recovery key was made. Read once when the
    /// dialog opens, not on every frame.
    Menu {
        all: bool,
        pending: Option<password::Pending>,
        recovery: bool,
        /// What finishes protecting a backup from before 2.1.1, when something does.
        finish: Option<&'static str>,
    },
    Change {
        pw: zeroize::Zeroizing<String>,
        again: zeroize::Zeroizing<String>,
        err: Option<String>,
    },
    /// Asks before the password is removed.
    Remove,
    /// Asks before photos and files are saved without the password.
    Narrow,
    /// Asks before a new recovery key replaces the old one.
    Rekey,
    /// Chosen in the menu: finish a change that was stopped, protect this much, lock now.
    Finish,
    Scope(password::Scope),
    Lock,
    NewRecovery,
}

impl PwStep {
    fn new() -> PwStep {
        PwStep::New {
            pw: Default::default(),
            again: Default::default(),
            all: false,
            sure: false,
            err: None,
        }
    }

    /// The menu of a backup that has a password, as its lock file says now.
    fn menu(path: &Path) -> Result<PwStep, String> {
        let lock = password::lock_of(path)?;
        Ok(PwStep::Menu {
            all: lock
                .as_ref()
                .is_some_and(|l| l.scope == password::Scope::All),
            pending: lock.as_ref().and_then(|l| l.pending),
            recovery: password::has_recovery(path),
            finish: password::to_finish_signing(path),
        })
    }
}

/// How many older versions a backup keeps: words, at most this many runs that replaced a file,
/// runs newer than this many months. Pruning runs after a backup with no errors and never touches the latest.
const KEEP: [(&str, Option<usize>, Option<u32>); 7] = [
    ("Keep all", None, None),
    ("The last 5", Some(5), None),
    ("The last 10", Some(10), None),
    ("The last 30", Some(30), None),
    ("From the last 3 months", None, Some(3)),
    ("From the last 6 months", None, Some(6)),
    ("From the last year", None, Some(12)),
];

/// Runs a job or a backup by itself again once the password it stopped for is typed.
#[derive(Clone)]
enum Rerun {
    /// The job that stopped for the password.
    Job(Job),
    /// A backup by hand that asked about a folder, with the answers given so far.
    Backup(Box<BackupRerun>),
    /// A transfer or its check that asked about a folder, with the answers given so far.
    Transfer(Box<TransferRerun>),
    /// The backup by itself that stopped for its folder's password.
    ByItself(Box<ByItself>),
    /// Finishing the stopped password change of this backup.
    Finish(PathBuf),
}

/// A backup by hand that asked about a folder and starts again with these answers.
#[derive(Clone)]
struct BackupRerun {
    answers: Vec<backup::FolderAnswer>,
}

/// A transfer, or its check, that asked about a folder and starts again with these answers.
#[derive(Clone)]
struct TransferRerun {
    plan: Option<(Plan, bool)>,
    space_unknown_ok: bool,
    answers: Vec<backup::FolderAnswer>,
}

/// What a folder answer starts again: a backup by hand, or a transfer.
#[derive(Clone)]
enum FolderRetry {
    Backup,
    Transfer(Box<TransferRerun>),
}

/// The folder question on screen: which phone and folder, the answers already given in this
/// job before it, and what an answer starts again.
#[derive(Clone)]
struct FolderAsk {
    question: job::FolderQuestion,
    answers: Vec<backup::FolderAnswer>,
    retry: FolderRetry,
}

/// A backup that started by itself: the phone, and its folder and choices.
#[derive(Clone)]
struct ByItself {
    serial: String,
    model: String,
    look: auto::Look,
}

enum Ask {
    /// The backup, and how many older versions go with it.
    Delete(PathBuf, usize),
    /// A backup that could not go to the Trash because its drive has none (Linux): deleted for
    /// good only once the user says so.
    DeleteForGood(PathBuf),
    /// A backup's older versions, newest first, and the one ticked (None: the latest).
    History(PathBuf, Vec<library::Run>, Option<String>),
    /// The folder, the name being typed, and why the last try was refused.
    Rename(PathBuf, String, Option<String>),
    /// The backup to copy from, and the one chosen to copy into.
    Copy(PathBuf, Option<PathBuf>),
    /// A backup's password is needed: the backup, the password (or recovery key) being typed,
    /// why the last try failed, what to run again once it is unlocked, whether the recovery key
    /// is typed instead of the password, and whether the backup has one.
    Unlock(
        PathBuf,
        zeroize::Zeroizing<String>,
        Option<String>,
        Option<Rerun>,
        bool,
        bool,
    ),
    /// A backup folder may belong to another phone sharing this one's serial number, and whether
    /// the user said it is this phone's.
    Folder(FolderAsk, bool),
    /// A new recovery key, shown once, and whether the user ticked that they kept it.
    Recovery(PathBuf, zeroize::Zeroizing<String>, bool),
    /// Saving a backup as one zip: the backup, the password typed twice (none for a plain
    /// archive), why the last try was refused, and whether the backup has a password (then the
    /// archive must have one too).
    Archive(
        PathBuf,
        zeroize::Zeroizing<String>,
        zeroize::Zeroizing<String>,
        Option<String>,
        bool,
    ),
    /// Opening a zip that has a password: the file, the password, why the last try failed.
    OpenArchive(PathBuf, zeroize::Zeroizing<String>, Option<String>),
    /// The password dialog of a backup.
    Password(PathBuf, PwStep),
    /// Something went wrong that the user must hear of: a title and what to do.
    Note(String, String),
    /// A restore, or a transfer when true, whose phone did not say how much space is free, or
    /// whose backup has lists changed since they were signed: the plan to run if the user goes
    /// on, and what the check said of each storage and changed list.
    SpaceUnknown(Plan, Vec<String>, bool),
    /// A restore, or a transfer when true, about to take over the phone: the plan, and whether
    /// the user already chose to go on without knowing the free space or despite changed lists.
    TakeOver(Plan, bool, bool),
}

impl Ask {
    /// Asks for the password of `root`, then runs `rerun` when it stopped for it.
    fn unlock(root: PathBuf, rerun: Option<Rerun>) -> Ask {
        let recovery = password::has_recovery(&root);
        Ask::Unlock(root, Default::default(), None, rerun, false, recovery)
    }
}

/// The "Open display settings on the phone" button under the lock warning: the warning it
/// belongs to (the phone's serial and the warning's words), whether its command still runs, and
/// what to say below the warning once it answered.
#[derive(Default)]
struct SettingsPress {
    about: Option<(String, String)>,
    running: bool,
    said: Option<String>,
}

impl SettingsPress {
    fn clear(&mut self) {
        let running = self.running;
        *self = Self {
            running,
            ..Self::default()
        };
    }

    fn matches(&self, serial: &str, words: &str) -> bool {
        self.about
            .as_ref()
            .is_some_and(|(s, w)| s == serial && w == words)
    }
}

struct App {
    /// Wakes the window when a worker has news for it.
    ctx: egui::Context,
    tx: mpsc::Sender<Event>,
    rx: mpsc::Receiver<Event>,
    /// A job of the command bar runs; cleared when its last message reaches the window.
    busy: Arc<AtomicBool>,
    /// The phone watcher: told when the running job reads or writes a phone, as phone detection
    /// waits meanwhile, and when to look again.
    lookout: phone::Lookout,
    /// The number of the running or last job; messages of other jobs are dropped.
    job_id: u64,
    /// The number of the last backup started; a look that returns after one stays silent.
    backup_id: u64,
    /// What the running copy or delete works on: the backup, and the one copied into.
    tidying: Option<(PathBuf, Option<PathBuf>)>,
    /// Phones that failed in a backup that saved another phone: one line each.
    phones_failed: Vec<String>,
    /// Dialogs from workers that wait for the open one to close.
    asks_waiting: Vec<Ask>,
    /// Phones (adb serials) a restore left in airplane mode that were tried this run.
    airplane_tried: HashSet<String>,
    /// Phones (adb serials) a job left with "stay awake while charging" changed that were tried
    /// this run.
    awake_tried: HashSet<String>,
    /// The open dialog's answer is being worked out (a password checked): its buttons wait.
    ask_busy: bool,
    /// A backup is being renamed on a worker: the Rename dialog waits for the answer.
    renaming: bool,
    /// A backup folder was renamed while a plugged-in phone was looked at.
    look_again: bool,
    /// When Stop and close was chosen, while the job is still stopping.
    closing_since: Option<Instant>,
    /// The user chose Close anyway: the window closes without waiting for the job.
    force_close: bool,
    /// The newest listing of the backup folder; older ones that arrive late are dropped.
    scan_id: u64,
    /// The backup folder is being listed.
    scanning: bool,
    /// Why the last listing of the backup folder failed, until one works again.
    scan_err: Option<String>,
    /// A worker is adding up backup folder sizes; another walk waits for it.
    sizing: bool,
    /// The folders were listed again while sizes were being added up: add up once more.
    size_again: bool,
    /// Folder sizes already added up, kept until a job may have changed them.
    size_cache: HashMap<PathBuf, u64>,
    /// Bumped whenever the folder sizes may have changed, so a walk started before is not kept.
    size_gen: u64,
    /// No reading of the phone's sizes before this time: the last one was cut short or failed.
    measure_after: Option<Instant>,
    /// The buttons of the reading of the phone's sizes: any job that starts presses its Stop.
    sizes_cancel: job::Cancel,
    /// Why the phone with this serial could not tell its sizes, until a reading works.
    sizes_err: Option<(String, String)>,
    /// The number of the newest reading of the phone's sizes; only its answer is taken.
    sizes_asked: u64,
    /// The phone the running backup is on now, and its warning: a new phone's start takes the
    /// warning of the phone before away.
    job_warning: Option<job::Warning>,
    /// The display settings button's last press under the lock warning.
    settings_press: SettingsPress,
    /// The number of the newest Wi-Fi request; older answers are dropped.
    wifi_req: u64,
    /// Diagnostics are being written.
    diag_working: bool,
    /// Why the last diagnostics could not be saved.
    diag_err: Option<String>,
    /// None until the first check has finished.
    phones: Option<Vec<Phone>>,
    /// How adb is, as the last look found it.
    adb: phone::AdbState,
    /// The look owes an answer about adb: "Check again" was pressed or "Get adb" ended, and
    /// the `Msg::Adb` that answers it clears it.
    adb_checking: bool,
    /// That answer is for a press of "Check again": Missing is told as "not there yet".
    adb_check_pressed: bool,
    /// The user ticked Google's terms; the download stays locked until then.
    adb_agreed: bool,
    adb_working: bool,
    /// Why the last download of adb did not work.
    adb_err: Option<String>,
    update_working: bool,
    /// What the last click on Check for updates found.
    update: Option<Result<Option<String>, String>>,
    /// The phone report is being read and saved.
    report_working: bool,
    report_err: Option<String>,
    /// What slows the cable to the phone with this serial, read once each time it is plugged in.
    cable: Option<(String, Option<phone::SlowCable>)>,
    /// Whether the drive holding the backup folder says it may fail: the folder last asked
    /// about, what it said and when, whether a question is under way, and whether it must be
    /// asked again.
    drive_failing: Option<DriveFailing>,
    /// The number of the newest question whether the backup folder's drive says it is failing;
    /// only its answer is taken.
    drive_asked: u64,
    /// The folder "Find another…" picked, while its listing is asked for: going to another page
    /// and back must not list the folder shown before instead.
    pending_scan: Option<PathBuf>,
    dest: PathBuf,
    /// The backup folder a new user starts with: missing is not an error until one is chosen.
    default_dest: PathBuf,
    pick: Pick,
    /// What `backup::read_sizes` found on a phone, by serial; None while it runs. Measured's
    /// files are None when only apps were measured, until files are read too.
    sizes: Option<(String, Option<Measured>)>,
    /// The sizes for the current choices, worked out again only when they change.
    tally: Option<(Pick, Tally)>,
    /// The files the next backup will copy, worked out again only when what they come from changes.
    fresh: Option<Fresh>,
    /// The "Choose folders and files" dialog is open.
    choosing: bool,
    /// The top folders `backup::read_folders` found on the phone with this serial, for the
    /// folder choice; None inside while they are read.
    adb_folders: Option<(String, Option<TopFolders>)>,
    /// The number of the newest quick reading of USB-debugging folders; only its answer is taken.
    adb_asked: u64,
    /// The buttons of the quick folder read: any job that starts presses its Stop.
    adb_folders_cancel: job::Cancel,
    /// The top folders `backup::mtp_folders` found on the phone in File transfer mode, by its
    /// name and serial, read each time the dialog opens; None inside while they are read.
    mtp_folders: Option<(String, Option<String>, Option<TopFolders>)>,
    /// `backup::mtp_folders` has the phone open: a backup in File transfer mode waits for it.
    mtp_reading: bool,
    /// A backup by hand or by itself was unlocked while another job was running: it runs when
    /// that job ends.
    again: Option<Rerun>,
    /// The folder answers of the backup by hand that is running, or that stopped for a password.
    backup_answers: Vec<backup::FolderAnswer>,
    /// How the running transfer or its check started, so a folder answer starts it again.
    transfer_run: Option<TransferRerun>,
    status: String,
    now: String,
    fraction: Option<f32>,
    /// How far the last job had got when it ended.
    stopped_at: Option<f32>,
    /// The running or last backup's bytes copied and to copy, per tile (`Msg::Tiles`).
    tiles: Option<([u64; 6], [u64; 6])>,
    /// What the running or last backup, or its last phone, had copied of what it had to copy, as
    /// `tiles`, kept after it ended for the tiles to show.
    moved: Option<([u64; 6], [u64; 6])>,
    /// The choices the running or last backup was started with.
    ran: Option<Pick>,
    /// What became of each kind of personal data in the running or last backup.
    settled: Vec<backup::Settled>,
    /// The parts the running or last restore is done with, and whether each is all on the phone.
    back: Vec<(restore::Part, bool)>,
    /// The parts that restore was asked for.
    asked_back: Vec<restore::Part>,
    /// Whether that restore got as far as putting things on the phone.
    onto: bool,
    /// The folder last asked about, the room left on it (None while it is read, or unknown),
    /// when it was asked or last read, and whether it is being read now; None after a backup
    /// changes that.
    free: Option<(PathBuf, Option<u64>, Instant, bool)>,
    /// The number of the last free-space question; only its answer is taken.
    free_asked: u64,
    /// The whole size of the drive holding the backup folder, with the folder it was read for.
    drive_size: Option<(PathBuf, u64)>,
    /// The files and apps the connected phone's backup folder holds, for the estimate of what
    /// the next backup copies: the phone's serial, the backup folder setting it was read for,
    /// and None while it is read, then the backup folder and what each wanted part was read
    /// (None when not asked for, Some(None) when it could not be read, Some(Some(_)) when read)
    /// or why the folder could not be read; all None before the phone's first backup there.
    held: Option<(String, PathBuf, Option<HeldReading>)>,
    /// Whether the folder that backs itself up has a password, once looked for; None while it is.
    auto_password: Option<(PathBuf, Option<bool>)>,
    /// The phones that were plugged in when the app opened.
    there_at_open: Vec<String>,
    /// The number of the newest reading of what a phone's backup folder holds; only its
    /// answer is taken.
    held_asked: u64,
    /// A part of the folder in `held` that was not wanted before is being read; the folder and
    /// what is known of it stay meanwhile.
    held_more: bool,
    /// Bytes a second that earlier backups reached, by connection and phone model (`speed_key`).
    speeds: BTreeMap<String, u64>,
    /// The last test restore of each backup folder: when (Unix seconds) and whether it passed.
    drills: BTreeMap<PathBuf, (u64, bool)>,
    /// Backup folders whose phone backs itself up when plugged in, with when the last backup
    /// by itself that finished started (Unix seconds).
    auto: BTreeMap<PathBuf, u64>,
    /// The choices of the last backup made by hand of each folder in `auto`.
    auto_picks: BTreeMap<PathBuf, Pick>,
    /// The backup that started by itself and is running, and when it started (Unix seconds);
    /// None for any other backup.
    auto_running: Option<(ByItself, u64)>,
    /// For each folder in `auto`, when its last backup by itself started (Unix seconds) and how
    /// many started that day. Not saved: opening the app again starts the count anew.
    auto_tries: BTreeMap<PathBuf, (u64, u8)>,
    /// When the progress bar last appeared, for the time left.
    progress_from: Instant,
    /// True once this job's progress started its clock; a later status line does not restart it.
    timed: bool,
    /// The last count of files done and to do, so a count that starts over is a new phase.
    counted: (usize, usize),
    /// The time left, learned from progress seen to move.
    pace: Pace,
    /// When Pause was pressed, while the job is paused.
    paused_at: Option<Instant>,
    /// The running job's Stop and Pause buttons; each job gets new ones.
    cancel: job::Cancel,
    result: Option<Result<Vec<Summary>, String>>,
    pair_addr: String,
    pair_code: String,
    connect_addr: String,
    wifi_msg: Option<Result<String, String>>,
    /// The step of the Wi-Fi dialog that `wifi_msg` and "Working…" are about: they show there.
    wifi_step: ui::WifiStep,
    wifi_working: bool,
    wifi_open: bool,
    /// The QR code on screen while waiting for the phone to scan it.
    qr: Option<qrcodegen::QrCode>,
    /// Which phone maker's USB debugging steps are shown.
    brand: usize,
    /// The page the help page goes back to.
    help_from: Tab,
    /// The page of the running job, which Help and Settings lead back to.
    job_page: Tab,
    /// The page last left for Help, Settings, Privacy or License: what is shown there counts
    /// as that page's when coming back.
    side_from: Tab,
    /// Height of the command bar last frame; its text wraps on narrow windows.
    bar_h: f32,
    /// Where the page's top is now: above its place in the window by as much as it is scrolled.
    page_top: Option<f32>,
    /// Asking whether to stop a running backup before closing.
    confirm_close: bool,
    /// Asking whether to close while a recovery key is on screen or a password is being set.
    confirm_key_close: bool,
    /// "Close anyway" was chosen for the recovery key: the close goes on without asking again.
    key_close_ok: bool,
    /// The question came from the Stop button: stopping leaves the window open.
    stop_only: bool,
    /// Close as soon as the stopped backup has finished cleaning up.
    closing: bool,
    tab: Tab,
    /// When the page (or intro step) last changed, for its fade.
    tab_at: Instant,
    /// The app's mark in the side rail, made the first time it is drawn.
    logo: Option<egui::TextureHandle>,
    /// Windows' "Animation effects" setting.
    motion: bool,
    /// The first-run step on screen; None once it is done or skipped.
    intro: Option<usize>,
    /// Play a sound when a backup or restore ends.
    sound: bool,
    /// Which of `sound::SOUNDS` to play.
    sound_pick: usize,
    /// The report of the last restore, for its Open report button.
    restore_report: Option<PathBuf>,
    job: Job,
    /// The backup last checked and what the check found.
    verified: Option<(PathBuf, Result<String, String>)>,
    /// The backup last given a test restore and what it found.
    drilled: Option<(PathBuf, Result<String, String>)>,
    /// What became of the last phone plugged in that backs itself up: it started, or why not.
    auto_said: Option<String>,
    /// The last restore or transfer: what it did and how many files and apps failed, or why it stopped.
    restore_msg: Option<Result<(String, usize), String>>,
    /// What the last export made, and its folder for the Open folder button.
    export_msg: Option<(PathBuf, Result<String, String>)>,
    /// The running restore is only a check; holds what it checks.
    checking: Option<Plan>,
    /// The last check and what it found. Restore now is offered only while the choices still match.
    preview: Option<(Plan, Result<String, String>)>,
    /// The rows of the last restore check, for the preview table, with the plan checked.
    rows: Option<(Plan, Vec<restore::Row>)>,
    backups: Vec<library::Saved>,
    /// The folder the Restore and Tools pages show and list.
    scanned: PathBuf,
    /// The folder `backups` was last read from successfully.
    backups_dir: Option<PathBuf>,
    chosen: Option<PathBuf>,
    restore_files: bool,
    restore_apps: bool,
    /// Which of `restore::PERSONAL` to restore.
    restore_personal: [bool; 4],
    /// Files chosen in the picker for one backup folder: (folder, chosen, files it holds).
    only: Option<(PathBuf, Arc<HashSet<PathBuf>>, usize)>,
    /// Which of `KEEP` says how many older versions each backup keeps.
    keep: usize,
    /// The older version chosen for one backup folder: (folder, run name). None: the latest.
    version: Option<(PathBuf, String)>,
    picker: Option<Picker>,
    /// Phone to phone: the serials of the phone to copy from and the one to copy to.
    from: Option<String>,
    to: Option<String>,
    /// Each phone's name as the Transfer page last showed it, by serial: a phone unplugged
    /// after its transfer is still named.
    pair_names: HashMap<String, String>,
    /// Back up the phone copied to before anything changes on it.
    safety: bool,
    /// The source phone's serial, the backup folder its last transfer check made and what that
    /// check backed up (the folder holds older backups too).
    source: Option<(String, PathBuf, Arc<HashSet<PathBuf>>)>,
    ask: Option<Ask>,
    /// What the last copy between backups or delete said.
    tidy_msg: Option<Result<String, String>>,
    /// The title above it after a change to a backup's password.
    protect_title: &'static str,
    /// A job just ended: its page scrolls up once, to the result.
    to_result: bool,
    /// "Get adb in Settings" was pressed: Settings scrolls once to the box about adb.
    to_adb: bool,
    tool_tx: mpsc::Sender<tools::Done>,
    tool_rx: mpsc::Receiver<tools::Done>,
    /// The Tools panel whose job is running, and what it says.
    /// Which tool the Tools page shows.
    tool: usize,
    tool_busy: Option<&'static str>,
    /// The running tool's Stop button; each tool gets a new one.
    tool_cancel: job::Cancel,
    /// Stop was pressed on the running tool: ask first.
    stop_tool: bool,
    /// A dialog with a password field was open: once it closes, what egui kept of the typing
    /// (its undo steps hold the text) is dropped.
    typed_secret: bool,
    /// The zoom this app last set for the window's size; None once the user zoomed by hand.
    auto_zoom: Option<f32>,
    tool_status: String,
    /// What the last tool said, and in which panel.
    tool_msg: Option<(&'static str, Result<String, String>)>,
    /// The backup whose "jpg" folder was looked for after HEIC to JPG ended, and whether it
    /// is there (None while it is looked for): looked for once, off the window's thread.
    jpg_seen: Option<(PathBuf, Option<bool>)>,
    /// The backup whose merged contacts file was looked for, and whether it is there (None
    /// while it is looked for): looked for once, off the window's thread.
    merged_seen: Option<(PathBuf, Option<bool>)>,
    /// The number of that look: an answer to an earlier one is not taken.
    merged_asked: u64,
    /// Groups of identical files, the rows of the list showing them, and what the search could
    /// not read in the backup.
    dupes: Option<(tools::Groups, Rows, Option<String>)>,
    /// Copies ticked for deleting; the first of each group starts unticked.
    ticked: HashSet<PathBuf>,
    /// What the ticks come to, worked out again only when they change: the list can be long.
    ticked_sum: DupesTicked,
    /// Files chosen to delete from the phone: (backup folder, files).
    free_pick: Option<(PathBuf, Arc<HashSet<PathBuf>>)>,
    /// A delete waiting for the user's yes.
    confirm: Option<Confirm>,
    scrcpy: Option<PathBuf>,
    /// The phone chosen to see the screen of, when several are in.
    screen_phone: Option<String>,
    /// The backup open on the Read page.
    reading: Option<Reading>,
    /// Debug builds only: which test data is shown instead of the real phones and backups.
    fixture: Fixture,
    /// Debug builds only: scroll position to open at, for screenshots.
    scroll: Option<f32>,
    /// Debug builds only: save a picture of the window here, then close.
    shot: Option<PathBuf>,
    /// Debug builds only: print a line with the time of each frame drawn, to count redraws.
    frames: bool,
}

/// A restore's choices: phone serial, backup folder, files, apps, the chosen files (None: all),
/// and which of `restore::PERSONAL` to put back.
type Plan = (
    String,
    PathBuf,
    bool,
    bool,
    Option<Arc<HashSet<PathBuf>>>,
    [bool; 4],
);

/// Rows of the duplicate list: (group, file in it, or None for the group's heading).
type Rows = Vec<(usize, Option<usize>)>;

/// A delete that asks first.
enum Confirm {
    /// Copies to delete in the backup folder they were found in: each with its size and a copy
    /// of the same file that stays.
    Copies(PathBuf, Vec<(PathBuf, u64, PathBuf)>),
    /// Files on the phone (serial) whose copy in the backup (folder) matches, and how many
    /// chosen ones do not.
    Phone(String, PathBuf, Vec<tools::OnPhone>, usize),
}

/// The app's fonts, each file read by `read`: Windows 11's Segoe UI Variable, or Windows 10's
/// older Segoe UI files, or egui's built-in font when both are missing. Every family the app
/// names ("semibold", "icons") exists whatever is missing, because egui panics on one that does
/// not.
/// The fonts the Linux app carries (assets/fonts), in place of the Windows fonts `app_fonts`
/// asks for by file name: Inter for Segoe UI Variable, whose weight and size settings it has too,
/// and the Fluent icons for Segoe Fluent Icons, under the same characters.
#[cfg(target_os = "linux")]
fn linux_font(file: &str) -> Option<Vec<u8>> {
    match file {
        "SegUIVar.ttf" => Some(LINUX_TEXT_FONT.to_vec()),
        "SegoeIcons.ttf" => Some(LINUX_ICON_FONT.to_vec()),
        _ => None,
    }
}

#[cfg(any(target_os = "linux", test))]
const LINUX_TEXT_FONT: &[u8] = include_bytes!("../../assets/fonts/InterVariable.ttf");
#[cfg(any(target_os = "linux", test))]
const LINUX_ICON_FONT: &[u8] = include_bytes!("../../assets/fonts/linux-icons.ttf");

fn app_fonts(read: impl Fn(&str) -> Option<Vec<u8>>) -> egui::FontDefinitions {
    let mut fonts = egui::FontDefinitions::default();
    let weight = |bytes: &'static [u8], wght: f32| {
        egui::FontData::from_static(bytes).tweak(egui::FontTweak {
            coords: egui::epaint::text::VariationCoords::new([(b"wght", wght), (b"opsz", 14.0)]),
            ..Default::default()
        })
    };
    let (regular, semibold_face) = match read("SegUIVar.ttf") {
        Some(var) => {
            // One copy of the file (1.85 MB) for both weights; fonts last as long as the app.
            let var: &'static [u8] = Box::leak(var.into_boxed_slice());
            (Some(weight(var, 400.0)), Some(weight(var, 600.0)))
        }
        None => (
            read("segoeui.ttf").map(egui::FontData::from_owned),
            read("seguisb.ttf").map(egui::FontData::from_owned),
        ),
    };
    let proportional = fonts.families.entry(FontFamily::Proportional).or_default();
    if let Some(face) = regular {
        proportional.insert(0, "segoe".into());
        fonts.font_data.insert("segoe".into(), Arc::new(face));
    }
    let plain = fonts.families[&FontFamily::Proportional].clone();
    let mut bold = plain.clone();
    if let Some(face) = semibold_face {
        fonts.font_data.insert("segoe-sb".into(), Arc::new(face));
        bold.insert(0, "segoe-sb".into());
    }
    fonts
        .families
        .insert(FontFamily::Name("semibold".into()), bold);
    // Windows 11's icon font, or Windows 10's. Without either the icons fall back to text.
    let mut icons = plain;
    if let Some(face) = read("SegoeIcons.ttf").or_else(|| read("SegMDL2.ttf")) {
        fonts
            .font_data
            .insert("icons".into(), Arc::new(egui::FontData::from_owned(face)));
        icons.insert(0, "icons".into());
    }
    fonts
        .families
        .insert(FontFamily::Name("icons".into()), icons);
    fonts
}

/// The app's own fonts: Windows' own there, and on Linux the ones that come with the app.
fn load_fonts(ctx: &egui::Context) {
    #[cfg(not(target_os = "linux"))]
    {
        let font_dir = PathBuf::from(env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into()))
            .join("Fonts");
        ctx.set_fonts(app_fonts(|file| fs::read(font_dir.join(file)).ok()));
    }
    #[cfg(target_os = "linux")]
    ctx.set_fonts(app_fonts(linux_font));
}

/// The app's own sizes, spacing and colours.
fn dress(ctx: &egui::Context) {
    ctx.all_styles_mut(|s| {
        s.text_styles = [
            // Windows 11 ramp: subtitle 20, body 14, caption 12.
            (TextStyle::Heading, semibold(16.0)),
            (TextStyle::Body, FontId::proportional(14.0)),
            (TextStyle::Button, FontId::proportional(14.0)),
            (TextStyle::Small, FontId::proportional(12.0)),
            (TextStyle::Monospace, FontId::monospace(13.0)),
        ]
        .into();
        // Desktop sizes: 32 px controls, not 44 px touch targets.
        s.spacing.interact_size.y = 32.0;
        if !motion_on() {
            s.animation_time = 0.0;
        }
        s.spacing.button_padding = vec2(12.0, 5.0);
        s.spacing.item_spacing = vec2(8.0, 8.0);
        s.spacing.icon_width = 18.0;
        s.spacing.icon_width_inner = 10.0;
        s.spacing.icon_spacing = 8.0;
        // The scroll bar gets its own strip; floating, it covered the right edge of full-width buttons.
        // Its handle takes the text colour: by default it is the field colour, the same as its
        // track, so nothing showed that a dialog or list scrolls.
        s.spacing.scroll = egui::style::ScrollStyle {
            foreground_color: true,
            ..egui::style::ScrollStyle::solid()
        };
    });
    ctx.set_visuals_of(egui::Theme::Light, visuals(false));
    ctx.set_visuals_of(egui::Theme::Dark, visuals(true));
}

impl App {
    /// Bigger windows get bigger everything, not just more empty space, up to 120%. Ctrl+plus
    /// or minus turns this off: the user's own zoom always wins. Ctrl+0, back to 100%, turns
    /// it on again.
    fn auto_zoom(&mut self, ctx: &egui::Context) {
        let z = ctx.zoom_factor();
        if self.auto_zoom.is_none() && z == 1.0 {
            self.auto_zoom = Some(z);
        }
        let Some(set) = self.auto_zoom else { return };
        if (z - set).abs() > 0.001 {
            self.auto_zoom = None;
            return;
        }
        let r = ctx.content_rect();
        let want = (r.width() * z / 1280.0)
            .min(r.height() * z / 800.0)
            .clamp(1.0, 1.2);
        // Only a clear change counts, and in 5% steps: a slow drag must not redraw the fonts
        // each frame, and a window on the line between two steps must not flip.
        if (want - z).abs() > 0.06 || (want == 1.0 && z != 1.0) {
            let want = (want * 20.0).round() / 20.0;
            ctx.set_zoom_factor(want);
            self.auto_zoom = Some(want);
        }
    }

    fn new(cc: &eframe::CreationContext) -> Self {
        let ctx = &cc.egui_ctx;
        // When the window system does not say whether the desktop is dark, its settings may.
        #[cfg(target_os = "linux")]
        if let Some(dark) = desktop_dark() {
            ctx.options_mut(|o| o.fallback_theme = fallback_theme(Some(dark)));
        }
        // And when the desktop changes it later, at once, as on Windows.
        #[cfg(target_os = "linux")]
        {
            let ctx = ctx.clone();
            follow_desktop_theme(move |dark| {
                ctx.options_mut(|o| o.fallback_theme = fallback_theme(dark));
                ctx.request_repaint();
            });
        }

        load_fonts(ctx);
        dress(ctx);
        let read = |key: &str| cc.storage.and_then(|s| s.get_string(key));
        let prefs = prefs::Prefs::from_kv(read, prefs::default_dest());
        GREY.store(prefs.grey, Ordering::Relaxed);
        let mut app = App::with(ctx.clone(), prefs);
        if app.auto_zoom.is_some() {
            app.auto_zoom = Some(ctx.zoom_factor());
        }
        sound::warm();
        {
            // Looks for phones each time adb or Windows says a device changed, except while a
            // job is using a phone or adb is being downloaded.
            app.adb_checking = true;
            let (tx, ctx, lookout) = (app.tx.clone(), ctx.clone(), app.lookout.clone());
            // The window hears only of changes, so it stays asleep while nothing happens.
            let mut looker = jobs::Looker::default();
            phone::watch_phones(&app.lookout, move |list| {
                let busy = lookout.is_busy();
                let forced = !busy && lookout.take_ask_adb();
                let mut open = true;
                let mut send = |msg| {
                    if tx.send(Event::Msg(0, msg)).is_ok() {
                        ctx.request_repaint();
                    } else {
                        open = false;
                    }
                };
                let found = looker.look(
                    busy,
                    forced,
                    || phone::detect_in(list()),
                    phone::adb_now,
                    phone::adb_state,
                    &mut send,
                );
                open.then_some(found)
            });
        }
        // Plain copies of locked files left by a run that crashed or was killed, and archives
        // it was unpacking (a slow or network drive must not hold up the window), and plain
        // copies on their way to a phone, left by a restore that crashed. A full temp folder
        // must not hold up the window either. Each skips what this run makes: its own folder,
        // and push folders newer than a day.
        let (dest, now) = (app.dest.clone(), std::time::SystemTime::now());
        thread::spawn(move || {
            jobs::caught(|| {
                remove_old_open_copies(&env::temp_dir(), std::process::id());
                for home in restore::push_copy_folders() {
                    restore::remove_old_push_copies(&home, now);
                }
                library::remove_stale_unpacks(&dest)
            })
        });
        // A crash of the window itself still deletes this run's plain copies.
        let before = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if thread::current().name() == Some("main") {
                store::remove_open_copies();
                // The app is about to end: no key is left in memory for a crash report.
                password::forget_keys_now();
            }
            before(info);
        }));
        #[cfg(debug_assertions)]
        if test_run() {
            app.intro = None;
            let spec = env::var("PB_FIXTURE").unwrap_or_default();
            for word in app.apply_fixture(ctx, &spec) {
                eprintln!("PB_FIXTURE: unknown word {word:?}");
            }
            // A fixture ignores Msg::Adb, so no answer would end "Checking adb…".
            app.adb_checking &= app.fixture == Fixture::Real;
        }
        app
    }

    /// The window's state before anything is shown, with the settings `prefs`.
    fn with(ctx: egui::Context, prefs: prefs::Prefs) -> Self {
        let (tx, rx) = mpsc::channel();
        let (tool_tx, tool_rx) = mpsc::channel();
        Self {
            ctx,
            tx,
            rx,
            busy: Arc::new(AtomicBool::new(false)),
            lookout: phone::Lookout::default(),
            job_id: 0,
            backup_id: 0,
            tidying: None,
            phones_failed: Vec::new(),
            asks_waiting: Vec::new(),
            airplane_tried: HashSet::new(),
            awake_tried: HashSet::new(),
            ask_busy: false,
            renaming: false,
            look_again: false,
            closing_since: None,
            force_close: false,
            scan_id: 0,
            scanning: false,
            scan_err: None,
            sizing: false,
            size_again: false,
            size_cache: HashMap::new(),
            size_gen: 0,
            measure_after: None,
            sizes_cancel: job::Cancel::new(),
            sizes_err: None,
            sizes_asked: 0,
            job_warning: None,
            settings_press: SettingsPress::default(),
            wifi_req: 0,
            diag_working: false,
            diag_err: None,
            phones: None,
            adb: phone::AdbState::Ready,
            adb_checking: false,
            adb_check_pressed: false,
            adb_agreed: false,
            adb_working: false,
            adb_err: None,
            update_working: false,
            update: None,
            report_working: false,
            report_err: None,
            cable: None,
            drive_failing: None,
            drive_asked: 0,
            pending_scan: None,
            dest: prefs.dest,
            default_dest: prefs::default_dest(),
            pick: prefs.pick,
            sizes: None,
            tally: None,
            fresh: None,
            choosing: false,
            adb_folders: None,
            adb_asked: 0,
            adb_folders_cancel: job::Cancel::new(),
            mtp_folders: None,
            mtp_reading: false,
            again: None,
            backup_answers: Vec::new(),
            transfer_run: None,
            status: String::new(),
            now: String::new(),
            fraction: None,
            stopped_at: None,
            tiles: None,
            moved: None,
            ran: None,
            settled: Vec::new(),
            back: Vec::new(),
            asked_back: Vec::new(),
            onto: false,
            free: None,
            free_asked: 0,
            drive_size: None,
            held: None,
            auto_password: None,
            there_at_open: Vec::new(),
            held_asked: 0,
            held_more: false,
            speeds: prefs.speeds,
            drills: prefs.drills,
            auto: prefs.auto,
            auto_picks: prefs.auto_picks,
            auto_running: None,
            auto_tries: BTreeMap::new(),
            progress_from: Instant::now(),
            timed: false,
            counted: (0, 0),
            pace: Pace::default(),
            paused_at: None,
            cancel: job::Cancel::new(),
            result: None,
            pair_addr: prefs.pair_addr,
            pair_code: String::new(),
            connect_addr: prefs.connect_addr,
            wifi_msg: None,
            wifi_step: ui::WifiStep::Connect,
            wifi_working: false,
            wifi_open: false,
            qr: None,
            brand: 0,
            help_from: Tab::Backup,
            job_page: Tab::Backup,
            side_from: Tab::Backup,
            page_top: None,
            bar_h: 64.0,
            confirm_close: false,
            confirm_key_close: false,
            key_close_ok: false,
            stop_only: false,
            closing: false,
            tab: Tab::Backup,
            tab_at: Instant::now(),
            logo: None,
            motion: motion_on(),
            // A first run has no saved backup folder yet.
            intro: prefs.first_run.then_some(0),
            sound: prefs.sound,
            sound_pick: prefs.sound_pick,
            restore_report: None,
            job: Job::Backup,
            verified: None,
            drilled: None,
            auto_said: None,
            restore_msg: None,
            export_msg: None,
            checking: None,
            preview: None,
            rows: None,
            backups: Vec::new(),
            scanned: PathBuf::new(),
            backups_dir: None,
            chosen: None,
            restore_files: true,
            restore_apps: true,
            restore_personal: [true; 4],
            only: None,
            keep: prefs.keep,
            version: None,
            picker: None,
            from: None,
            pair_names: HashMap::new(),
            to: None,
            safety: true,
            source: None,
            ask: None,
            tidy_msg: None,
            protect_title: "",
            to_result: false,
            to_adb: false,
            tool_tx,
            tool_rx,
            tool: 0,
            tool_busy: None,
            tool_cancel: job::Cancel::new(),
            stop_tool: false,
            typed_secret: false,
            // Off for good once the user zoomed by hand; `new` sets the factor itself.
            auto_zoom: prefs.auto_zoom.then_some(1.0),
            tool_status: String::new(),
            tool_msg: None,
            jpg_seen: None,
            merged_seen: None,
            merged_asked: 0,
            dupes: None,
            ticked: HashSet::new(),
            ticked_sum: DupesTicked::default(),
            free_pick: None,
            confirm: None,
            scrcpy: None,
            screen_phone: None,
            reading: None,
            fixture: Fixture::Real,
            scroll: None,
            shot: None,
            frames: false,
        }
    }

    /// The settings to save, as they stand now.
    fn prefs(&self) -> prefs::Prefs {
        prefs::Prefs {
            dest: self.dest.clone(),
            first_run: false,
            pick: self.pick.clone(),
            pair_addr: self.pair_addr.clone(),
            connect_addr: self.connect_addr.clone(),
            sound: self.sound,
            sound_pick: self.sound_pick,
            keep: self.keep,
            grey: GREY.load(Ordering::Relaxed),
            auto_zoom: self.auto_zoom.is_some(),
            speeds: self.speeds.clone(),
            drills: self.drills.clone(),
            auto: self.auto.clone(),
            auto_picks: self.auto_picks.clone(),
        }
    }
}

impl App {
    /// True while any dialog is up, which Esc closes first.
    fn dialog_open(&self) -> bool {
        self.wifi_open
            || self.picker.is_some()
            || self.choosing
            || self.ask.is_some()
            || self.confirm.is_some()
            || self.stop_tool
            || self.confirm_key_close
            || self.confirm_close
            || jobs::file_dialog_open()
    }

    /// Esc leaves a page for the one it opened from, unless it closed a dialog in this frame
    /// (`dialog_was_open`) or a dialog is still up.
    fn esc_after_dialogs(&mut self, ctx: &egui::Context, dialog_was_open: bool) {
        if dialog_was_open || self.dialog_open() || !ctx.input(|i| i.key_pressed(egui::Key::Escape))
        {
            return;
        }
        match self.tab {
            // Privacy and License open from Settings.
            Tab::Privacy | Tab::License => self.go(Tab::Settings),
            Tab::Help => self.go(self.help_from),
            // With the search box focused, Esc only leaves the box.
            Tab::Read if ctx.memory(|m| m.focused().is_none()) => self.go(Tab::Tools),
            _ => {}
        }
    }
}

/// Keeps the words shown on pointing at something inside a narrow window.
fn fit_hints(ctx: &egui::Context) {
    let width = (ctx.content_rect().width() - 32.0).min(500.0);
    if ctx.global_style().spacing.tooltip_width != width {
        ctx.all_styles_mut(|s| s.spacing.tooltip_width = width);
    }
}

impl eframe::App for App {
    /// Job news is read here, not in `ui`: eframe calls only this while the window is
    /// minimized, so a job that ends then still plays its sound and flashes the taskbar.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        while let Ok(ev) = self.rx.try_recv() {
            self.on_event(ev);
        }
        while let Ok(done) = self.tool_rx.try_recv() {
            self.on_tool(done);
        }
        // A recovery key copied a minute ago leaves the clipboard, minimized or not. Until
        // then a repaint is asked for when the minute is up, which calls this again even
        // while the window is minimized.
        clip::clear_secret_when_due(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.auto_zoom(ui.ctx());
        fit_hints(ui.ctx());
        // About a second first, so measured sizes and fading scroll bars have settled.
        if let Some(path) = &self.shot
            && ui.ctx().cumulative_frame_nr() == 60
        {
            let path = path.clone();
            ui.ctx().request_screenshot(move |img| {
                let [w, h] = img.size;
                let _ = image::save_buffer(
                    &path,
                    img.as_raw(),
                    w as u32,
                    h as u32,
                    image::ExtendedColorType::Rgba8,
                );
                // Quit at once: a busy test screen would otherwise stop to ask before closing,
                // and the picture is all this run is for.
                eprintln!("PB_FIXTURE: saved {}", path.display());
                std::process::exit(0);
            });
        }
        if self.shot.is_some() {
            // No tooltip where the mouse happens to rest: the picture shows the page alone.
            ui.ctx()
                .all_styles_mut(|s| s.interaction.tooltip_delay = f32::INFINITY);
            ui.ctx().request_repaint();
        }
        if self.frames {
            let at = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis());
            eprintln!("PB_FIXTURE: frame {at}");
        }

        // Esc that closes a dialog must not also leave the page under it.
        let dialog_was_open = self.dialog_open();
        self.closing_window(ui.ctx());
        let t = tokens(ui.visuals().dark_mode);
        if self.wifi_open {
            self.wifi_dialog(ui.ctx(), &t);
        }
        self.picker_dialog(ui.ctx(), &t);
        // Hidden while its single-file picker is open, and back when that closes.
        if self.choosing && self.picker.is_none() {
            self.choose_dialog(ui.ctx(), &t);
        }
        self.ask_dialog(ui.ctx(), &t);
        self.confirm_dialog(ui.ctx());
        self.stop_tool_dialog(ui.ctx());
        // After the recovery key dialog, so this question shows on top of it.
        self.key_close_question(ui.ctx());
        // A file dialog open off the window's thread (Linux) shows on top of everything.
        if jobs::file_dialog_open() {
            file_dialog_wait(ui.ctx());
        }

        self.esc_after_dialogs(ui.ctx(), dialog_was_open);
        // A side rail when there is room, a strip across the top when not, nothing on the intro.
        let full = ui.max_rect();
        let main = if self.intro.is_some() {
            full
        } else if full.width() >= 720.0 {
            const RAIL: f32 = 164.0;
            let area = Rect::from_min_size(full.min, vec2(RAIL, full.height()));
            self.nav(ui, &t, area, true);
            full.with_min_x(area.right())
        } else {
            let area = Rect::from_min_size(full.min, vec2(full.width(), 54.0));
            self.nav(ui, &t, area, false);
            full.with_min_y(area.bottom())
        };
        let pad: i8 = if main.width() < 560.0 { 16 } else { 32 };
        ui.painter().rect_filled(main, 0, t.layer);
        ui.scope_builder(egui::UiBuilder::new().max_rect(main), |ui| {
            self.page(ui, &t, pad);
        });
    }

    fn on_exit(&mut self) {
        // Unlocked backup keys are wiped from memory, and opened copies of sealed files deleted.
        // A copy a viewer still holds after a few tries goes at the next start.
        password::forget_keys();
        store::remove_open_copies();
        // A recovery key still on the clipboard goes too, unless something was copied since.
        clip::clear_secret_now();
        #[cfg(target_os = "linux")]
        stop_following_desktop_theme();
        // An adb server the Store version started can keep its package "in use", so a Store
        // update or uninstall waits or fails. The GitHub exe leaves adb running for other tools.
        if disk::is_packaged() {
            phone::stop_server();
        }
    }

    fn persist_egui_memory(&self) -> bool {
        !test_run()
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        if test_run() {
            return;
        }
        for (key, value) in self.prefs().to_kv() {
            storage.set_string(key, value);
        }
    }
}

/// While a file dialog is open off the window's thread (Linux), the window waits for it: a note
/// says where to look, and nothing behind it can be pressed, so the answer finds the window as
/// it was when the dialog opened.
fn file_dialog_wait(ctx: &egui::Context) {
    egui::Modal::new(egui::Id::unique("file dialog open"))
        .frame(dialog_frame(ctx))
        .show(ctx, |ui| {
            ui.label("Choose in the window that opened, or close it to come back here.");
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copied_recovery_key_leaves_the_clipboard_on_time_while_minimized() {
        // Minimized, eframe calls only `logic`: the minute must still be kept there.
        let ctx = egui::Context::default();
        let mut app = App::with(
            ctx.clone(),
            prefs::Prefs::from_kv(|_| None, env::temp_dir()),
        );
        clip::copied_at(Instant::now() - Duration::from_secs(61));

        eframe::App::logic(&mut app, &ctx, &mut eframe::Frame::_new_kittest());

        assert!(!clip::secret_waiting());
    }

    #[test]
    fn a_job_that_ends_while_the_window_is_minimized_is_taken_in_without_drawing() {
        // Minimized, eframe calls only `logic`, never `ui`: the end must still be read, so the
        // done sound plays and the taskbar flashes then, not when the window is shown again.
        let ctx = egui::Context::default();
        let mut app = App::with(
            ctx.clone(),
            prefs::Prefs::from_kv(|_| None, env::temp_dir()),
        );
        app.sound = false;
        app.job_id = 4;
        app.job = Job::Verify;
        app.busy.store(true, Ordering::Relaxed);
        let end = jobs::End::Msg(Msg::Verified("backup".into(), Ok("ok".into())));
        app.tx.send(Event::End(4, end)).unwrap();

        eframe::App::logic(&mut app, &ctx, &mut eframe::Frame::_new_kittest());

        assert!(!app.running());
        assert!(app.verified.is_some());
    }

    #[test]
    fn auto_zoom_comes_back_once_a_zoom_by_hand_is_reset() {
        let ctx = egui::Context::default();
        let mut app = App::with(
            ctx.clone(),
            prefs::Prefs::from_kv(|_| None, env::temp_dir()),
        );
        assert!(app.auto_zoom.is_some());
        // A zoom set takes effect from the next frame.
        let frame = |app: &mut App| {
            let mut out = ctx.run_ui(Default::default(), |ui| app.auto_zoom(ui.ctx()));
            out.textures_delta.clear();
        };

        // Ctrl and + zooms by hand: auto zoom stands aside.
        ctx.set_zoom_factor(1.5);
        frame(&mut app);
        assert!(app.auto_zoom.is_none());
        frame(&mut app);
        assert!(app.auto_zoom.is_none());

        // Ctrl and 0 puts the zoom back: auto zoom takes over again.
        ctx.set_zoom_factor(1.0);
        frame(&mut app);
        assert!(app.auto_zoom.is_some());
    }

    #[test]
    fn the_window_draws_with_dx12_and_with_opengl_only_where_dx12_is_missing() {
        use eframe::wgpu::{AdapterInfo, Backend, DeviceType};
        let mut adapters = [
            AdapterInfo::new(DeviceType::Cpu, Backend::Dx12),
            AdapterInfo::new(DeviceType::IntegratedGpu, Backend::Gl),
            AdapterInfo::new(DeviceType::IntegratedGpu, Backend::Dx12),
            AdapterInfo::new(DeviceType::DiscreteGpu, Backend::Gl),
            AdapterInfo::new(DeviceType::DiscreteGpu, Backend::Dx12),
        ];
        adapters.sort_by_key(adapter_rank);
        let order: Vec<_> = adapters
            .iter()
            .map(|a| (a.device_type, a.backend))
            .collect();

        assert_eq!(
            order,
            [
                (DeviceType::DiscreteGpu, Backend::Dx12),
                (DeviceType::IntegratedGpu, Backend::Dx12),
                (DeviceType::DiscreteGpu, Backend::Gl),
                (DeviceType::IntegratedGpu, Backend::Gl),
                // Software drawing comes last, even with DX12.
                (DeviceType::Cpu, Backend::Dx12),
            ]
        );
    }

    #[test]
    fn with_no_graphics_adapter_the_window_names_the_engines_of_its_system() {
        let eframe::egui_wgpu::WgpuSetup::CreateNew(new) = graphics().wgpu_setup else {
            panic!("the window makes its own graphics setup");
        };
        let choose = new.native_adapter_selector.unwrap();

        let said = choose(&[], None).err().unwrap();

        let engines = if cfg!(target_os = "linux") {
            "Vulkan or OpenGL"
        } else {
            "DX12 or OpenGL"
        };
        assert!(said.contains(engines), "{said}");
    }

    #[test]
    fn without_any_windows_font_every_family_the_app_names_still_exists() {
        let fonts = app_fonts(|_| None);
        for family in ["semibold", "icons"] {
            assert!(
                fonts
                    .families
                    .contains_key(&FontFamily::Name(family.into())),
                "{family}"
            );
        }
        assert_eq!(
            fonts.families[&FontFamily::Name("icons".into())],
            fonts.families[&FontFamily::Proportional]
        );
    }

    /// Every icon character written anywhere in the window's code.
    fn icons_the_app_uses() -> std::collections::BTreeSet<char> {
        let mut found = std::collections::BTreeSet::new();
        let mut folders = vec![PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/app")];
        while let Some(dir) = folders.pop() {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    folders.push(path);
                    continue;
                }
                let text = fs::read_to_string(&path).unwrap();
                for (at, _) in text.match_indices("\\u{E") {
                    // Four hex digits, as every icon is written; this search's own text is not.
                    let hex = text[at + 3..].split('}').next().unwrap_or_default();
                    let icon = u32::from_str_radix(hex, 16).ok().and_then(char::from_u32);
                    found.extend(icon.filter(|_| hex.len() == 4));
                }
            }
        }
        found
    }

    #[test]
    fn the_linux_icon_font_holds_every_icon_the_app_uses() {
        let face = ttf_parser::Face::parse(LINUX_ICON_FONT, 0).unwrap();
        let icons = icons_the_app_uses();
        assert!(icons.len() > 30, "{icons:?}");
        let missing: Vec<String> = icons
            .iter()
            .filter(|c| face.glyph_index(**c).is_none())
            .map(|c| format!("{:X}", *c as u32))
            .collect();
        assert!(
            missing.is_empty(),
            "assets/fonts/linux-icons.ttf has no icon for {missing:?}: add each to the table in \
             assets/fonts/make-linux-icons.py and run it again."
        );
    }

    #[test]
    fn a_linux_icon_is_drawn_in_the_middle_of_its_square() {
        let face = ttf_parser::Face::parse(LINUX_ICON_FONT, 0).unwrap();
        // The phone, narrow enough to show it, and a folder as wide as icons come.
        for icon in ['\u{E8EA}', '\u{E8B7}'] {
            let glyph = face.glyph_index(icon).unwrap();
            let drawn = face.glyph_bounding_box(glyph).unwrap();
            let start = i32::from(face.glyph_hor_side_bearing(glyph).unwrap());
            let wide = i32::from(drawn.x_max) - i32::from(drawn.x_min);
            let after = i32::from(face.glyph_hor_advance(glyph).unwrap()) - start - wide;

            assert!((start - after).abs() <= 2, "{icon:?}: {start} and {after}");
        }
    }

    #[test]
    fn the_linux_text_font_has_the_weights_and_size_the_app_asks_for() {
        let face = ttf_parser::Face::parse(LINUX_TEXT_FONT, 0).unwrap();
        let axis = |tag: &[u8; 4]| {
            let tag = ttf_parser::Tag::from_bytes(tag);
            face.variation_axes()
                .into_iter()
                .find(|a| a.tag == tag)
                .unwrap()
        };
        let (weight, size) = (axis(b"wght"), axis(b"opsz"));
        assert!(weight.min_value <= 400.0 && 600.0 <= weight.max_value);
        assert!(size.min_value <= 14.0 && 14.0 <= size.max_value);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_draws_with_the_fonts_it_carries() {
        let fonts = app_fonts(linux_font);
        assert_eq!(fonts.families[&FontFamily::Proportional][0], "segoe");
        assert_eq!(
            fonts.families[&FontFamily::Name("semibold".into())][0],
            "segoe-sb"
        );
        assert_eq!(
            fonts.families[&FontFamily::Name("icons".into())][0],
            "icons"
        );
    }

    #[test]
    fn segoe_comes_first_when_windows_has_it() {
        // Only stored here, never drawn, so any bytes do.
        let bytes = b"a font file".to_vec();
        let fonts = app_fonts(|file| (file == "segoeui.ttf").then(|| bytes.clone()));
        assert_eq!(fonts.families[&FontFamily::Proportional][0], "segoe");
        // No semibold file: bold falls back to the regular face.
        assert_eq!(
            fonts.families[&FontFamily::Name("semibold".into())][0],
            "segoe"
        );
    }
}
