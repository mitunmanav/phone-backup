//! Finding adb and running its commands on a phone.

use crate::job::{JobError, stopped};
use crate::phone::devices::{Kept, kept};
use crate::phone::link::{Line, Link};
use crate::phone::{AdbDevice, Device};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant, SystemTime};

/// How adb is: missing, ready to run, there but unable to start (with the system's reason), or
/// too slow to answer `adb version`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AdbState {
    Missing,
    Ready,
    CannotStart(String),
    TooSlow,
}

/// An adb and when its files last changed.
type FoundAdb = Mutex<Option<(PathBuf, Vec<SystemTime>)>>;

/// The kept adb, shared by [`adb_path`] and [`adb_state`].
static FOUND: FoundAdb = Mutex::new(None);

/// The longest `adb version` may take before adb counts as too slow.
const VERSION_LIMIT: Duration = Duration::from_secs(10);

/// The words adb prints for `adb version`; anything else is not taken for adb.
const VERSION_WORDS: &str = "Android Debug Bridge version";

/// adb (adb.exe on Windows) in this app's tools folders (see `disk::tool_dirs`), then on PATH,
/// then in the Android SDK folders (see [`sdk_dirs`]). Most people never install the SDK, so the
/// adb this app downloads is the normal case. On Windows only an adb folder signed by Google
/// counts, adb.exe and the DLLs it starts with: this app's folder or PATH may hold any program of
/// that name. Never starts adb: the kept path while its files are unchanged, else the first
/// candidate.
pub fn adb_path() -> Option<PathBuf> {
    // Every adb command asks, so the last answer is kept while adb and its DLLs are unchanged.
    cached_adb(&FOUND, || candidate_adbs().next())
}

/// How adb is now: `adb version` is asked of the kept adb, then of each other candidate, and the
/// first that starts is kept. An answer is not remembered: an antivirus can block or free an adb
/// without changing it. Never call it on the window's thread: it starts no server, but may take
/// ten seconds for each candidate. Calls run one after another, so the later one decides.
pub fn adb_state() -> AdbState {
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
    let _held = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    adb_state_from(&FOUND, candidate_adbs(), &trusted_once, state_at)
}

/// The state of the adb at `adb`, asked now: the same check as [`adb_state`].
pub(crate) fn state_at(adb: &Path) -> AdbState {
    version_state(version_command(adb), VERSION_LIMIT)
}

/// `adb version` on `adb`, with no console window on Windows.
fn version_command(adb: &Path) -> Command {
    let mut c = Command::new(adb);
    c.arg("version");
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut c, 0x0800_0000); // CREATE_NO_WINDOW
    c
}

/// What running `c` (adb version) said: ready only on a zero exit code and adb's own words. The
/// command is ended after `limit`.
fn version_state(mut c: Command, limit: Duration) -> AdbState {
    match logged_for(&mut c, limit) {
        Ok(out) if out.status.success() => {
            let said = String::from_utf8_lossy(&out.stdout);
            if said.contains(VERSION_WORDS) {
                AdbState::Ready
            } else {
                let said = said.trim();
                let why = match said.is_empty() {
                    true => "it did not say it is adb".to_string(),
                    false => format!("it did not say it is adb: {said}"),
                };
                AdbState::CannotStart(why)
            }
        }
        Ok(out) => {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            let said = String::from_utf8_lossy(&out.stdout).trim().to_string();
            let why = if !err.is_empty() {
                err
            } else if !said.is_empty() {
                said
            } else {
                match out.status.code() {
                    Some(code) => format!("adb version ended with code {code}"),
                    None => "adb version was ended".to_string(),
                }
            };
            AdbState::CannotStart(why)
        }
        Err(e) if e.kind() == std::io::ErrorKind::TimedOut => AdbState::TooSlow,
        Err(e) => AdbState::CannotStart(e.to_string()),
    }
}

/// The state of the kept adb or, when that does not start, of the first of `candidates` that
/// does, which is then kept. When none starts, the first asked is kept and its state is the
/// answer. Only an adb that is `trusted` at that moment is asked or kept.
fn adb_state_from(
    kept: &FoundAdb,
    candidates: impl Iterator<Item = PathBuf>,
    trusted: &dyn Fn(&Path) -> bool,
    ask: impl Fn(&Path) -> AdbState,
) -> AdbState {
    let last = kept.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let mut asked = BTreeSet::new();
    let mut answer = None;
    for adb in last.map(|(p, _)| p).into_iter().chain(candidates) {
        if !asked.insert(adb.clone()) || !adb_files(&adb).iter().all(|f| trusted(f)) {
            continue;
        }
        // Read before asking: files that change meanwhile no longer match, and are looked at anew.
        let Some(times) = adb_file_times(&adb) else {
            continue;
        };
        let state = ask(&adb);
        let ready = state == AdbState::Ready;
        if ready || answer.is_none() {
            answer = Some(((adb, times), state));
        }
        if ready {
            break;
        }
    }
    let (found, state) = match answer {
        Some((adb, state)) => (Some(adb), state),
        None => (None, AdbState::Missing),
    };
    *kept.lock().unwrap_or_else(|e| e.into_inner()) = found;
    state
}

/// The last adb found, while adb and, on Windows, the DLLs beside it are all there and
/// unchanged; another search otherwise.
fn cached_adb(cache: &FoundAdb, find: impl FnOnce() -> Option<PathBuf>) -> Option<PathBuf> {
    let mut found = cache.lock().unwrap_or_else(|e| e.into_inner());
    if found
        .as_ref()
        .is_none_or(|(p, times)| adb_file_times(p).as_ref() != Some(times))
    {
        *found = find().and_then(|p| Some((adb_file_times(&p)?, p)).map(|(t, p)| (p, t)));
    }
    found.as_ref().map(|(p, _)| p.clone())
}

/// When the file at `path` last changed; None when it is not a file.
fn file_time(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path)
        .ok()
        .filter(std::fs::Metadata::is_file)
        .and_then(|m| m.modified().ok())
}

/// The adb [`adb_path`] gives now, with when its files last changed; None when none is found.
pub fn adb_now() -> Option<(PathBuf, Vec<SystemTime>)> {
    let adb = adb_path()?;
    let times = adb_file_times(&adb)?;
    Some((adb, times))
}

/// The files an adb folder must hold: adb itself and, on Windows, the DLLs it loads from its
/// own folder and will not start without.
fn adb_files(adb: &Path) -> Vec<PathBuf> {
    let mut files = vec![adb.to_path_buf()];
    if cfg!(windows)
        && let Some(dir) = adb.parent()
    {
        files.extend(
            crate::phone::setup::ADB_DLLS
                .iter()
                .map(|dll| dir.join(dll)),
        );
    }
    files
}

/// The change times of [`adb_files`], in the same order; None when any of them is not a file.
fn adb_file_times(adb: &Path) -> Option<Vec<SystemTime>> {
    adb_files(adb).iter().map(|p| file_time(p)).collect()
}

/// `trusted` for each file of an adb folder once while it is unchanged: checking a signature
/// takes a moment, and with no good adb found the search runs on every adb command.
fn trusted_once(path: &Path) -> bool {
    static SEEN: Mutex<BTreeMap<(PathBuf, SystemTime), bool>> = Mutex::new(BTreeMap::new());
    let Some(time) = file_time(path) else {
        return false;
    };
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    *seen
        .entry((path.to_path_buf(), time))
        .or_insert_with(|| trusted(path))
}

/// Windows checks the code signature (see `setup::signed_by_google`). Elsewhere there is none to
/// check: the adb this app downloads on Linux was checked against the sum in Google's list.
fn trusted(path: &Path) -> bool {
    if cfg!(windows) {
        crate::phone::setup::signed_by_google(path)
    } else {
        true
    }
}

/// Every candidate adb in order, each looked for only when it is asked for. On Linux the adb
/// whose server already runs is the only one.
fn candidate_adbs() -> Box<dyn Iterator<Item = PathBuf>> {
    #[cfg(target_os = "linux")]
    {
        let running = running_server_adb(std::path::Path::new("/proc"), &server_port());
        // Only the first look can tell: this app has started no server before it.
        let _ = SHARED_SERVER.set(running.is_some());
        if let Some(running) = running {
            return Box::new(std::iter::once(running));
        }
    }
    let on_path = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
        .unwrap_or_default();
    let sdk = sdk_dirs(|key| std::env::var_os(key));
    Box::new(adb_candidates(
        crate::disk::tool_dirs(),
        on_path,
        sdk,
        trusted_once,
    ))
}

/// True when another program's adb server was already running the first time this app looked
/// for adb. That server is theirs: the app uses it and leaves it running when it closes.
#[cfg(target_os = "linux")]
static SHARED_SERVER: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

/// The adb whose server already runs for this user on this computer, found in `proc` (the
/// system's list of running programs, `/proc`). On Linux an adb server is often running before
/// the app starts: Android Studio's, the system's own `adb` package or scrcpy's. When two adb
/// versions meet, the newer start kills the other's server, and a backup or transfer running
/// through it is cut off. Using the very adb that started the running server keeps both. None
/// when no server of this user's runs on `port`, or its program cannot be read.
#[cfg(target_os = "linux")]
fn running_server_adb(proc: &std::path::Path, port: &str) -> Option<PathBuf> {
    std::fs::read_dir(proc).ok()?.flatten().find_map(|entry| {
        let pid = entry.file_name();
        if !pid.to_string_lossy().bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let cmdline = std::fs::read(entry.path().join("cmdline")).ok()?;
        if !is_adb_server(&cmdline, port) {
            return None;
        }
        // Only this user's own programs can be read; another's server is left alone.
        let exe = entry.path().join("exe");
        let program = std::fs::read_link(&exe).ok()?;
        // A program replaced since it started (an update) is still reached through `exe`.
        Some(if program.is_file() { program } else { exe }).filter(|p| p.is_file())
    })
}

/// True when `cmdline` (as `/proc/<pid>/cmdline` gives it, words ended by NUL) is an adb
/// server listening on `port`: `adb -L tcp:5037 fork-server server --reply-fd 4`, as adb starts
/// it. `-L` left out means adb's own port, 5037.
#[cfg(target_os = "linux")]
fn is_adb_server(cmdline: &[u8], port: &str) -> bool {
    let words: Vec<&[u8]> = cmdline.split(|&b| b == 0).collect();
    let named_adb = words
        .first()
        .is_some_and(|w| w.rsplit(|&b| b == b'/').next() == Some(b"adb"));
    let serves = words
        .windows(2)
        .any(|w| w[0] == b"fork-server" && w[1] == b"server");
    let listens = words
        .windows(2)
        .find(|w| w[0] == b"-L")
        .map_or(port == "5037", |w| w[1] == format!("tcp:{port}").as_bytes());
    named_adb && serves && listens
}

/// The port adb uses for its server: 5037 unless `ANDROID_ADB_SERVER_PORT` says another.
#[cfg(target_os = "linux")]
fn server_port() -> String {
    std::env::var("ANDROID_ADB_SERVER_PORT")
        .ok()
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty())
        .unwrap_or_else(|| "5037".into())
}

/// The `platform-tools` folders of the Android SDKs this computer may have, where Android
/// Studio puts adb: on Windows the default one in the user's AppData. On Linux the SDK the
/// standard settings name (`ANDROID_HOME`, then the older `ANDROID_SDK_ROOT`), then Android
/// Studio's default, `~/Android/Sdk`. A relative setting is not used.
fn sdk_dirs(env: impl Fn(&str) -> Option<std::ffi::OsString>) -> Vec<PathBuf> {
    let set = |key| env(key).map(PathBuf::from).filter(|p| p.is_absolute());
    let sdks: Vec<PathBuf> = if cfg!(target_os = "linux") {
        let home = set("HOME").map(|h| h.join("Android").join("Sdk"));
        [set("ANDROID_HOME"), set("ANDROID_SDK_ROOT"), home]
            .into_iter()
            .flatten()
            .collect()
    } else {
        env("LOCALAPPDATA")
            .map(|d| PathBuf::from(d).join("Android").join("Sdk"))
            .into_iter()
            .collect()
    };
    sdks.into_iter().map(|s| s.join("platform-tools")).collect()
}

/// Every candidate adb in order: in each of `tools`, the folder itself, then `platform-tools-9`
/// down to `platform-tools-2`, then `platform-tools`, so the newest of the app's own comes first;
/// then `on_path`, then `sdk`. Only an adb whose files all exist and `trusted` vouches for is
/// named. On Linux, where no signature is checked, a relative entry on PATH (an empty one
/// is the folder the app was started in) is skipped: it would find an adb wherever the app
/// happens to start.
fn adb_candidates(
    tools: Vec<PathBuf>,
    on_path: Vec<PathBuf>,
    sdk: Vec<PathBuf>,
    trusted: impl Fn(&Path) -> bool,
) -> impl Iterator<Item = PathBuf> {
    let own = |d: PathBuf| {
        let numbered = (2..=crate::phone::setup::PLATFORM_TOOLS_MOST).rev();
        let mut dirs: Vec<PathBuf> = numbered
            .map(|n| d.join(format!("platform-tools-{n}")))
            .collect();
        dirs.push(d.join("platform-tools"));
        dirs.insert(0, d);
        dirs
    };
    let on_path = on_path
        .into_iter()
        .filter(|d| !cfg!(target_os = "linux") || d.is_absolute());
    tools
        .into_iter()
        .flat_map(own)
        .chain(on_path)
        .chain(sdk)
        .map(|d| d.join(if cfg!(windows) { "adb.exe" } else { "adb" }))
        .filter(move |p| adb_files(p).iter().all(|f| f.is_file() && trusted(f)))
}

/// The program `adb()` starts. With no adb found it is an empty name, which fails to start
/// rather than letting the system search for some other program called adb.
fn program(found: Option<PathBuf>) -> PathBuf {
    found.unwrap_or_default()
}

pub fn adb_installed() -> bool {
    adb_path().is_some()
}

/// adb without a console window flashing up on every call.
pub fn adb() -> Command {
    #[cfg_attr(not(windows), allow(unused_mut))]
    let mut c = Command::new(program(adb_path()));
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut c, 0x0800_0000); // CREATE_NO_WINDOW
    c
}

/// Set once the app ended the adb server as it closes: nothing may start it again.
static SERVER_ENDED: AtomicBool = AtomicBool::new(false);

/// Ends the adb server running on this computer, if adb is there. Any error is ignored: there is
/// nothing to do about it while the app closes. On Linux a server another program started (see
/// `SHARED_SERVER`) is left running, so its own work goes on.
pub fn stop_server() {
    SERVER_ENDED.store(true, Ordering::Relaxed);
    // Looking for adb first: on Linux that first look is what tells whose server runs.
    let installed = adb_installed();
    #[cfg(target_os = "linux")]
    let ours = !SHARED_SERVER.get().copied().unwrap_or(false);
    #[cfg(not(target_os = "linux"))]
    let ours = true;
    stop_server_if(installed && ours);
}

/// True once [`stop_server`] ran: the phone list stops looking, as asking adb.exe for the list
/// would start the server again.
pub(crate) fn server_ended() -> bool {
    SERVER_ENDED.load(Ordering::Relaxed)
}

/// `stop_server` when adb is installed and the server is this app's to end (`ends`); true when
/// adb was asked.
fn stop_server_if(ends: bool) -> bool {
    if ends {
        let _ = logged_for(adb().arg("kill-server"), Duration::from_secs(5));
    }
    ends
}

pub(crate) const NO_ADB: &str =
    "This computer does not have adb yet. Get it in Settings, under Phone connection.";

/// Runs a shell command on the phone and returns its stdout. Stderr (e.g. "Permission denied"
/// for unreadable folders) is ignored on purpose: we keep whatever could be read. A command
/// that prints nothing for [`IDLE`] is ended only when the phone then fails to answer a quick
/// command of its own, and the phone counts as stalled (see `interrupted`).
/// Sent the direct way when it can be, by adb.exe otherwise (see `phone::link`).
pub fn shell(serial: &str, cmd: &str) -> String {
    printed_text(Link::local().run(serial, Line::Shell(cmd), TEXT))
}

/// What a command printed, as text. Text that is already UTF-8, as a phone's listing is, stays
/// where it is instead of being copied: a listing of a million files is tens of megabytes.
pub(crate) fn printed_text(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
}

/// Runs a command and returns its stdout, or what it printed so far if Stop is pressed.
/// Unlike `output()`, this kills the command on Stop: a long `find` or `adb pull` would
/// otherwise keep running after the window closes. It is also ended when the phone it names
/// (`-s`) is gone.
pub fn run(c: Command) -> Vec<u8> {
    run_logged(c, COPY)
}

/// Runs an adb command that may wait on the phone for as long as it takes, such as an install
/// the phone asks the user to confirm first, and returns all it printed, its error output too:
/// adb says why an install failed there. Ended on Stop and when the phone is gone, never for
/// taking long. None when adb could not be started.
pub(crate) fn run_said(mut c: Command) -> Option<String> {
    let started = Instant::now();
    let ran = run_with(&mut c, COPY);
    log_adb(&c, ran.code, &ran.err, started);
    ran.started
        .then(|| String::from_utf8_lossy(&ran.out).into_owned() + &ran.err)
}

/// True when adb's answer to an install holds its own "Success" line. The word alone is not
/// enough: a refusal can name a file or folder called Success.
pub(crate) fn said_success(said: &str) -> bool {
    said.lines().any(|l| l.trim() == "Success")
}

/// `run_with`, with the command in the debug log.
pub(super) fn run_logged(c: Command, watch: Watch) -> Vec<u8> {
    run_logged_counted(c, watch, &|_| {})
}

/// `run_logged`, telling `on_lines` how many lines the command has printed so far as they come.
pub(super) fn run_logged_counted(
    mut c: Command,
    watch: Watch,
    on_lines: &dyn Fn(usize),
) -> Vec<u8> {
    let started = Instant::now();
    let ran = run_counted(&mut c, watch, on_lines);
    let err = match ran.stalled {
        true => format!("{} (ended: no answer)", ran.err),
        false => ran.err,
    };
    log_adb(&c, ran.code, &err, started);
    ran.out
}

/// When `run_with` gives up on a command that is still running.
#[derive(Clone, Copy)]
pub(crate) struct Watch {
    /// How long it may print nothing before the phone is asked whether it still answers; None
    /// for a copy, which prints nothing while it works.
    pub(crate) idle: Option<Duration>,
    /// Whether the phone still answers a quick command of its own.
    pub(crate) answers: fn(&str) -> bool,
    /// How often to ask adb whether the phone the command names is still there.
    pub(crate) every: Duration,
    /// The most it may print, in bytes.
    pub(crate) most: usize,
    /// Whether Stop ends it: [`stopped`] for most commands, never for a step that must report
    /// what it did.
    pub(crate) stop: fn() -> bool,
}

/// The most one phone command may print: far above a listing of a million files, but a
/// command that never stops printing must not fill this computer's memory.
const MAX_OUTPUT: usize = 1 << 30;

/// How long a shell command may print nothing before the phone is asked whether it still
/// answers. A healthy phone can be silent far longer (hashing a big video, looking through a
/// folder of a million files), so silence alone never ends a command: only silence and no
/// answer to a quick command of its own.
pub(crate) const IDLE: Duration = Duration::from_secs(300);

/// The longest the phone may take to answer while it is busy with a slow command.
const ANSWER_WITHIN: Duration = Duration::from_secs(30);

/// Whether the phone runs a quick command of its own: a phone busy with a slow command still
/// does, a phone that stopped answering does not.
fn answers(serial: &str) -> bool {
    Link::local()
        .quick(
            serial,
            Line::Shell("echo phone-backup-here"),
            ANSWER_WITHIN,
            MAX_QUICK_OUTPUT,
        )
        .is_ok_and(|o| String::from_utf8_lossy(&o).contains("phone-backup-here"))
}

/// Copies, installs and reads print nothing while they work: only a phone that is gone ends
/// them.
pub(crate) const COPY: Watch = Watch {
    idle: None,
    answers,
    every: Duration::from_secs(15),
    most: MAX_OUTPUT,
    stop: stopped,
};

/// Shell commands: one silent for [`IDLE`] on a phone that no longer answers is ended too.
pub(crate) const TEXT: Watch = Watch {
    idle: Some(IDLE),
    ..COPY
};

/// Shell commands that must report what they did, such as a delete: as [`TEXT`], but Stop
/// does not end them.
pub(crate) const THROUGH: Watch = Watch {
    stop: || false,
    ..TEXT
};

/// What a command run by `run_with` did.
#[derive(Debug, Default)]
struct Ran {
    /// What it printed.
    out: Vec<u8>,
    /// Its exit code; None when it was ended or could not start.
    code: Option<i32>,
    /// The end of its error output, at most [`ERR_TAIL`] bytes, for the debug log.
    err: String,
    /// It was ended because it printed nothing for too long while the phone did not answer, or
    /// printed far too much, so what it printed is cut short.
    stalled: bool,
    /// False when the command could not be started at all, such as adb missing.
    started: bool,
}

/// How much of a command's error output is kept: its last words say why it failed.
const ERR_TAIL: usize = 4096;

/// Runs `c` to its end, keeping its exit code and the end of its error output. It is ended on
/// Stop, when the phone it names (`-s`) is gone, when it prints more than `watch` allows, and
/// when it prints nothing for longer than `watch` allows and the phone then does not answer;
/// in the last two cases the phone counts as stalled.
fn run_with(c: &mut Command, watch: Watch) -> Ran {
    run_counted(c, watch, &|_| {})
}

/// `run_with`, telling `on_lines` how many lines the command has printed so far as they come.
fn run_counted(c: &mut Command, watch: Watch, on_lines: &dyn Fn(usize)) -> Ran {
    // No input: a command that waits for some would otherwise wait on this app's own.
    let Ok(mut child) = c
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    else {
        return Ran::default();
    };
    count_start(c);
    let serial = serial_of(c);
    // Read in threads so a big listing cannot fill a pipe and stall the command.
    let printed = Arc::new(AtomicUsize::new(0));
    let lines = Arc::new(AtomicUsize::new(0));
    let mut stdout = child.stdout.take();
    let (counter, line_counter) = (printed.clone(), lines.clone());
    let (closed, mut ending) = closing();
    let reader = std::thread::spawn(move || {
        let _closed = closed;
        let mut out = Vec::new();
        let mut buf = [0; 8192];
        if let Some(s) = stdout.as_mut() {
            while let Ok(n @ 1..) = s.read(&mut buf) {
                let room = watch.most - out.len();
                let kept = &buf[..n.min(room)];
                let more = kept.iter().filter(|b| **b == b'\n').count();
                line_counter.fetch_add(more, Ordering::Relaxed);
                out.extend_from_slice(kept);
                if n > room {
                    // One past the most marks the answer as too long.
                    counter.store(watch.most + 1, Ordering::Relaxed);
                    break;
                }
                counter.store(out.len(), Ordering::Relaxed);
            }
        }
        out
    });
    let errors = tail(child.stderr.take(), ERR_TAIL);
    let (mut code, mut stalled) = (None, false);
    let (mut asked, mut heard, mut seen) = (Instant::now(), Instant::now(), 0);
    let mut told = 0;
    let mut tell = || {
        let now = lines.load(Ordering::Relaxed);
        if now != told {
            told = now;
            on_lines(now);
        }
    };
    let mut nap = FIRST_NAP;
    loop {
        match child.try_wait() {
            Ok(None) => {
                tell();
                let now = printed.load(Ordering::Relaxed);
                if now != seen {
                    (seen, heard) = (now, Instant::now());
                }
                let silent = watch.idle.is_some_and(|idle| heard.elapsed() > idle);
                // A slow command on a healthy phone is silent too: it goes on while the phone
                // still answers, and the phone is asked again after the next silent stretch.
                let lost = silent && !serial.as_deref().is_some_and(watch.answers);
                if silent && !lost {
                    heard = Instant::now();
                }
                stalled = now > watch.most || lost;
                let gone = asked.elapsed() > watch.every
                    && serial.as_deref().is_some_and(|s| {
                        asked = Instant::now();
                        !connected(s)
                    });
                if (watch.stop)() || stalled || gone {
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
                nap = wait(&mut ending, nap);
            }
            Ok(Some(status)) => {
                code = status.code();
                break;
            }
            Err(_) => break,
        }
    }
    // Wait for all the output before checking whether there was too much: a command can end
    // with its last bytes still in the pipe.
    let out = reader.join().unwrap_or_default();
    stalled |= printed.load(Ordering::Relaxed) > watch.most;
    if stalled && let Some(serial) = &serial {
        stall(serial);
    }
    tell();
    Ran {
        out,
        code,
        err: String::from_utf8_lossy(&errors.join().unwrap_or_default()).into_owned(),
        stalled,
        started: true,
    }
}

/// The first wait between two looks at a running command. Most adb commands end within
/// milliseconds: it is looked at often at first, then less often, so a long pull does not keep
/// a core busy.
const FIRST_NAP: Duration = Duration::from_millis(1);

/// The longest wait between two looks at a running command.
const LONGEST_NAP: Duration = Duration::from_millis(50);

/// What a thread reading a command's output holds until that output closes, as it does when the
/// command ends, and what [`wait`] hears that on.
fn closing() -> (mpsc::Sender<()>, Option<mpsc::Receiver<()>>) {
    let (closed, ending) = mpsc::channel();
    (closed, Some(ending))
}

/// Waits `nap` before a command is looked at again, or less: until its output closes, so its end
/// is seen at once instead of up to [`LONGEST_NAP`] late. Returns the next wait: twice as long,
/// up to the longest, or the first again once the output closed, as the command is then
/// ending. After that it waits on the timer alone, for a command that goes on with its output
/// closed, or whose output a program it started still holds.
fn wait(ending: &mut Option<mpsc::Receiver<()>>, nap: Duration) -> Duration {
    let Some(closes) = ending else {
        std::thread::sleep(nap);
        return (nap * 2).min(LONGEST_NAP);
    };
    match closes.recv_timeout(nap) {
        Err(mpsc::RecvTimeoutError::Timeout) => (nap * 2).min(LONGEST_NAP),
        _ => {
            *ending = None;
            FIRST_NAP
        }
    }
}

/// The phone a command names with `-s`, if any.
fn serial_of(c: &Command) -> Option<String> {
    let mut args = c.get_args();
    args.by_ref().find(|a| *a == "-s")?;
    args.next().map(|s| s.to_string_lossy().into_owned())
}

/// Phones that stopped answering during the running job.
static STALLED: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

pub(super) fn stall(serial: &str) {
    STALLED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(serial.to_string());
}

pub(super) fn stalled(serial: &str) -> bool {
    STALLED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(serial)
}

/// Forgets which phones stopped answering: each job starts by asking them again.
pub fn forget_stalled() {
    STALLED.lock().unwrap_or_else(|e| e.into_inner()).clear();
}

/// Reads `pipe` to its end in a thread, keeping only its last `keep` bytes.
fn tail(pipe: Option<impl Read + Send + 'static>, keep: usize) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut kept = Vec::new();
        let mut buf = [0; 8192];
        if let Some(mut pipe) = pipe {
            while let Ok(n @ 1..) = pipe.read(&mut buf) {
                kept.extend_from_slice(&buf[..n]);
                if kept.len() > keep {
                    kept.drain(..kept.len() - keep);
                }
            }
        }
        kept
    })
}

/// How long a quick question to adb may take, such as whether the phone is still there. A phone
/// that hangs mid-unplug must not freeze the phone list or a backup.
pub(crate) const QUICK: Duration = Duration::from_secs(15);

/// `Command::output`, with the command in the debug log, given up after a minute.
pub fn logged(c: &mut Command) -> std::io::Result<Output> {
    logged_for(c, Duration::from_secs(60))
}

/// `logged`, given up after `limit`: the command is ended and the error is `TimedOut`.
pub(crate) fn logged_for(c: &mut Command, limit: Duration) -> std::io::Result<Output> {
    logged_up_to(c, limit, MAX_QUICK_OUTPUT)
}

/// `logged_for`, ended once it prints more than `most` bytes to one output.
pub(super) fn logged_up_to(
    c: &mut Command,
    limit: Duration,
    most: usize,
) -> std::io::Result<Output> {
    let started = Instant::now();
    let out = output_within(c, limit, most);
    let code = out.as_ref().ok().and_then(|o| o.status.code());
    let err = out
        .as_ref()
        .map(|o| {
            let from = o.stderr.len().saturating_sub(ERR_TAIL);
            String::from_utf8_lossy(&o.stderr[from..]).into_owned()
        })
        .unwrap_or_default();
    log_adb(c, code, &err, started);
    out
}

/// The most a quick adb command may print to each of its outputs. Quick commands answer in a few
/// lines; a phone that floods one must not fill this computer's memory.
pub(crate) const MAX_QUICK_OUTPUT: usize = 16 << 20;

/// Runs `c` and collects what it printed, ending it when it takes longer than `limit` or prints
/// more than `most` bytes to one output (then the error is `InvalidData`).
fn output_within(c: &mut Command, limit: Duration, most: usize) -> std::io::Result<Output> {
    let started = Instant::now();
    let mut child = c
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    count_start(c);
    // Read in threads so a long answer cannot fill a pipe and stall the command.
    let too_long = Arc::new(AtomicBool::new(false));
    // Both outputs closed: the command is ending.
    let (closed, mut ending) = closing();
    let read_all = |pipe: Option<Box<dyn Read + Send>>| {
        let (too_long, closed) = (too_long.clone(), closed.clone());
        std::thread::spawn(move || -> std::io::Result<Vec<u8>> {
            let _closed = closed;
            let mut out = Vec::new();
            if let Some(pipe) = pipe {
                read_output(pipe, most, &too_long, &mut out)?;
            }
            Ok(out)
        })
    };
    let stdout = read_all(
        child
            .stdout
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
    );
    let stderr = read_all(
        child
            .stderr
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
    );
    drop(closed);
    let mut nap = FIRST_NAP;
    let status = loop {
        let waited = child.try_wait();
        match waited {
            Ok(Some(status)) => break status,
            Ok(None) if too_long.load(Ordering::Relaxed) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "the answer was too long",
                ));
            }
            Ok(None) if started.elapsed() < limit => nap = wait(&mut ending, nap),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                // The reading threads end once the pipes close; nothing waits for them.
                return Err(waited.err().unwrap_or_else(|| {
                    std::io::Error::new(std::io::ErrorKind::TimedOut, "no answer in time")
                }));
            }
        }
    };
    // A child the command started may still hold its output open: wait for both readers only
    // while the time limit allows.
    while ending.is_some() {
        if too_long.load(Ordering::Relaxed) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "the answer was too long",
            ));
        }
        if started.elapsed() >= limit {
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "no answer in time",
            ));
        }
        let left = limit.saturating_sub(started.elapsed());
        nap = wait(&mut ending, nap.min(left));
    }
    let (stdout, stderr) = (joined(stdout), joined(stderr));
    if started.elapsed() >= limit {
        return Err(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "no answer in time",
        ));
    }
    if too_long.load(Ordering::Relaxed) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "the answer was too long",
        ));
    }
    Ok(Output {
        status,
        stdout: stdout?,
        stderr: stderr?,
    })
}

/// Reads one output up to one past `most` bytes, marking `too_long` when it passes.
fn read_output(
    pipe: impl Read,
    most: usize,
    too_long: &AtomicBool,
    out: &mut Vec<u8>,
) -> std::io::Result<()> {
    // One past the most marks the answer as too long.
    pipe.take(most as u64 + 1).read_to_end(out)?;
    if out.len() > most {
        too_long.store(true, Ordering::Relaxed);
    }
    Ok(())
}

/// The bytes a reader thread read, or the error it hit: a thread that panicked is an error too,
/// never empty output.
fn joined(handle: std::thread::JoinHandle<std::io::Result<Vec<u8>>>) -> std::io::Result<Vec<u8>> {
    handle
        .join()
        .map_err(|_| std::io::Error::other("the output reader stopped unexpectedly"))?
}

/// With PB_LOG set, adds the command, its exit code, its time and the end of its error output
/// to a file in the temp folder.
fn log_adb(c: &Command, code: Option<i32>, err: &str, started: Instant) {
    use std::io::Write;
    if std::env::var_os("PB_LOG").is_some()
        && let Ok(mut log) =
            crate::disk::open_own_log(&std::env::temp_dir().join("phone-backup-adb.log"))
    {
        let ms = started.elapsed().as_millis();
        let err = err.trim();
        let c = for_log(c);
        let _ = match err.is_empty() {
            true => writeln!(log, "{code:?} {ms} ms {c}"),
            false => writeln!(log, "{code:?} {ms} ms {c} said: {err:?}"),
        };
    }
}

/// [`log_adb`] for a command sent the direct way, or handed from there to adb.exe: the log
/// names its program `adb-server`.
pub(super) fn log_direct(args: &[String], code: Option<i32>, said: &str, started: Instant) {
    if std::env::var_os("PB_LOG").is_some() {
        let mut c = Command::new("adb-server");
        c.args(args);
        log_adb(&c, code, said, started);
    }
}

/// [`log_adb`] for a request to the helper app, named by `words`, with what it `said`: the log
/// names its program `helper`.
pub(super) fn log_helper(words: &[&str], said: &str, started: Instant) {
    if std::env::var_os("PB_LOG").is_some() {
        let mut c = Command::new("helper");
        c.args(words);
        log_adb(&c, Some(0), said, started);
    }
}

/// adb.exe processes started for each phone, for tests that count them.
#[cfg(test)]
static STARTED: Mutex<BTreeMap<String, usize>> = Mutex::new(BTreeMap::new());

/// Counts a start of `c`, by the phone it names.
fn count_start(c: &Command) {
    #[cfg(test)]
    if let Some(serial) = serial_of(c) {
        *STARTED
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(serial)
            .or_default() += 1;
    }
    let _ = c;
}

/// How many adb.exe processes were started for the phone `serial` so far. Tests only.
#[cfg(test)]
pub(crate) fn adb_started(serial: &str) -> usize {
    STARTED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(serial)
        .copied()
        .unwrap_or(0)
}

/// Stands in the log for a secret.
const HIDDEN: &str = "***";

/// `c` as the log shows it: the helper's token, proof and key and a Wi-Fi pairing code are hidden,
/// since the log is a plain file anyone on this computer may read.
fn for_log(c: &Command) -> String {
    let args: Vec<String> = c
        .get_args()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let pair = args.iter().position(|a| a == "pair");
    let shown: Vec<String> = args
        .iter()
        .enumerate()
        .map(|(i, a)| match pair {
            // adb pair <address> <code>
            Some(p) if i == p + 2 => HIDDEN.to_string(),
            _ => hide_extras(a),
        })
        .collect();
    format!("{:?} {shown:?}", c.get_program())
}

/// `arg` with the value after each `--es token`, `--es proof` and `--es key` hidden.
fn hide_extras(arg: &str) -> String {
    let words: Vec<&str> = arg.split(' ').collect();
    let mut out = Vec::with_capacity(words.len());
    for (i, w) in words.iter().enumerate() {
        let secret =
            i >= 2 && words[i - 2] == "--es" && matches!(words[i - 1], "token" | "proof" | "key");
        out.push(if secret { HIDDEN } else { w });
    }
    out.join(" ")
}

/// True while adb still sees the phone. Listing commands just return nothing when it is gone.
pub fn connected(serial: &str) -> bool {
    Link::local().connected(serial)
}

/// Why the running job must end now: Stop was pressed, the phone stopped answering or it is
/// gone. Output read from the phone just before this answered Some is cut short and must not
/// be saved.
pub fn interrupted(serial: &str) -> Option<JobError> {
    if stopped() {
        Some(JobError::Stopped)
    } else if stalled(serial) {
        Some(JobError::Stalled)
    } else if !connected(serial) {
        Some(JobError::Disconnected)
    } else {
        None
    }
}

/// Lists the phone's storages, then an end line with the exit code, so a check that failed or
/// was cut short is never read as "no SD card".
pub const STORAGES: &str = "ls /storage; echo __pb_end=$?";

/// The names in the phone's `/storage` from what [`STORAGES`] printed, or None when the phone
/// did not answer in full. Every phone lists its own storage there as `emulated`, so an answer
/// without it is no answer.
pub fn storage_names(out: &str) -> Option<Vec<String>> {
    let mut lines: Vec<&str> = out.lines().map(|l| l.trim_end_matches('\r')).collect();
    if lines.pop() != Some("__pb_end=0") {
        return None;
    }
    let names: Vec<String> = lines
        .iter()
        .flat_map(|l| l.split_whitespace())
        .map(String::from)
        .collect();
    names.iter().any(|n| n == "emulated").then_some(names)
}

/// ro.serialno is the same over USB and Wi-Fi, unlike the adb serial.
/// Not stoppable like `shell`: the phone list calls it too, and Stop stays set after a job ends.
pub fn phone_id(serial: &str) -> String {
    id_in(serial, &Link::local())
}

/// `ro.serialno` of the phone `serial`, asked the way `link` goes; `serial` when it gives none.
pub(super) fn id_in(serial: &str, link: &Link) -> String {
    let out = link
        .quick(
            serial,
            Line::Shell("getprop ro.serialno"),
            QUICK,
            MAX_QUICK_OUTPUT,
        )
        .unwrap_or_default();
    match String::from_utf8_lossy(&out).trim() {
        "" => serial.to_string(),
        s => s.to_string(),
    }
}

/// `phone_id` for the phone list, kept for a minute; a Wi-Fi address can later belong to another
/// phone. A backup asks `phone_id` itself, since its folder is named after the answer.
pub(crate) fn listed_id(serial: &str) -> String {
    static IDS: Mutex<BTreeMap<String, Kept<String>>> = Mutex::new(BTreeMap::new());
    kept(&IDS, &serial.to_string(), 60, || phone_id(serial))
}

/// Wraps a path in single quotes for the phone's shell.
pub fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// Longest shell line sent to the phone at once: Android 6 and older refuse lines over 4 KB.
pub const LINE: usize = 3000;

/// Shell steps joined with `; ` into as few lines as fit in [`LINE`] bytes, each line ending
/// with `echo <end>` so that an answer cut short shows. Each line comes with the numbers of
/// the steps in it. A step longer than a line goes alone.
pub fn step_lines(steps: &[String], end: &str) -> Vec<(std::ops::Range<usize>, String)> {
    let tail = format!("echo {end}");
    let mut lines = Vec::new();
    let mut first = 0;
    let mut line = String::new();
    for (i, step) in steps.iter().enumerate() {
        if !line.is_empty() && line.len() + step.len() + tail.len() + 4 > LINE {
            lines.push((first..i, std::mem::take(&mut line) + &tail));
            first = i;
        }
        line += step;
        line += "; ";
    }
    if !line.is_empty() {
        lines.push((first..steps.len(), line + &tail));
    }
    lines
}

/// The most paths one batched command names.
const BATCH_PATHS: usize = 100;

/// `paths` in batches of at most 100 whose quoted paths, each with a space, fit in one shell
/// line of at most `max` bytes beside `cmd`, the rest of that line. A path too long for any
/// line goes alone.
pub fn batches<'p, 'a>(cmd: &str, paths: &'p [&'a str], max: usize) -> Vec<&'p [&'a str]> {
    let mut out = Vec::new();
    let (mut first, mut len) = (0, cmd.len());
    for (i, path) in paths.iter().enumerate() {
        let add = sh_quote(path).len() + 1;
        if i > first && (i - first == BATCH_PATHS || len + add > max) {
            out.push(&paths[first..i]);
            (first, len) = (i, cmd.len());
        }
        len += add;
    }
    if first < paths.len() {
        out.push(&paths[first..]);
    }
    out
}

/// `<cmd> 'path' 'path'...` lines, as few as fit in [`LINE`] bytes each.
fn command_lines(cmd: &str, paths: &[&str]) -> Vec<String> {
    let words: Vec<String> = paths.iter().map(|p| sh_quote(p)).collect();
    let mut lines = Vec::new();
    let mut line = String::new();
    for word in words {
        if !line.is_empty() && line.len() + word.len() + 1 > LINE {
            lines.push(std::mem::take(&mut line));
        }
        if line.is_empty() {
            line = cmd.to_string();
        }
        line.push(' ');
        line += &word;
    }
    lines.extend((!line.is_empty()).then_some(line));
    lines
}

/// What the phone printed for `<cmd> 'path'...` over all paths, each line sent with `run`. A
/// line that did not run adds nothing, so a caller must treat a path missing from the answer
/// as not checked.
pub fn each(cmd: &str, paths: &[&str], run: impl Fn(&str) -> Option<String>) -> String {
    command_lines(cmd, paths)
        .iter()
        .filter_map(|line| run(line))
        .collect()
}

/// Runs `<cmd> 'path' 'path' ...` on the phone in batches that fit one command line, to the
/// end even after Stop (cleanup must finish), and returns everything it printed.
pub fn shell_each(serial: &str, cmd: &str, paths: &[&str]) -> String {
    AdbDevice::new(serial).shell_each(cmd, paths).out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn a_command_that_prints_too_much_is_ended() {
        let out = output_within(&mut endless(), Duration::from_secs(30), 64 << 10);

        assert_eq!(out.unwrap_err().kind(), std::io::ErrorKind::InvalidData);
    }

    struct FailingRead;

    impl Read for FailingRead {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("read broke"))
        }
    }

    #[test]
    fn a_failed_or_lost_output_reader_is_an_error_not_empty_output() {
        let too_long = AtomicBool::new(false);
        let mut out = Vec::new();
        let err = read_output(FailingRead, 64, &too_long, &mut out).unwrap_err();
        assert_eq!(err.to_string(), "read broke");
        assert!(out.is_empty() && !too_long.load(Ordering::Relaxed));

        let panicked =
            std::thread::spawn(|| -> std::io::Result<Vec<u8>> { panic!("reader broke") });
        let err = joined(panicked).unwrap_err();
        assert!(err.to_string().contains("output reader"), "{err}");
    }

    use crate::phone::device::answered;

    #[test]
    fn an_install_succeeds_only_on_adbs_own_success_line() {
        assert!(said_success("Performing Streamed Install\r\nSuccess\r\n"));
        assert!(!said_success(
            "adb: failed to install C:\\Success\\app.apk: Failure [INSTALL_FAILED_INSUFFICIENT_STORAGE]\n"
        ));
        assert!(!said_success(
            "Failure [INSTALL_FAILED_VERSION_DOWNGRADE: Success]\n"
        ));
    }

    /// Writes adb in `dir`, and on Windows the DLLs beside it, as a made-up adb folder.
    fn fake_adb_in(dir: &Path) -> PathBuf {
        let name = if cfg!(windows) { "adb.exe" } else { "adb" };
        let adb = dir.join(name);
        fs::create_dir_all(dir).unwrap();
        fs::write(&adb, "MZ").unwrap();
        if cfg!(windows) {
            for dll in crate::phone::setup::ADB_DLLS {
                fs::write(dir.join(dll), "MZ").unwrap();
            }
        }
        adb
    }

    #[test]
    fn adb_is_found_in_the_tools_folder() {
        let app = tempfile::tempdir().unwrap();
        let tools = tempfile::tempdir().unwrap();
        let adb_exe = fake_adb_in(&tools.path().join("platform-tools"));

        let dirs = [app.path().into(), tools.path().into()];
        assert_eq!(candidates_in(&dirs, vec![], vec![], &|_| true), [adb_exe]);
    }

    #[test]
    fn candidates_are_the_newest_own_adb_first_then_path_then_sdk() {
        let tmp = tempfile::tempdir().unwrap();
        let tools = tmp.path().join("tools");
        let other = tmp.path().join("other");
        let path = tmp.path().join("path");
        let sdk = tmp.path().join("sdk/platform-tools");
        let in_tools = fake_adb_in(&tools);
        let in_9 = fake_adb_in(&tools.join("platform-tools-9"));
        let in_8 = fake_adb_in(&tools.join("platform-tools-8"));
        let in_2 = fake_adb_in(&tools.join("platform-tools-2"));
        let in_oldest = fake_adb_in(&tools.join("platform-tools"));
        let in_path = fake_adb_in(&path);
        let in_sdk = fake_adb_in(&sdk);

        let found = candidates_in(&[tools, other], vec![path], vec![sdk], &|_| true);

        assert_eq!(
            found,
            [in_tools, in_9, in_8, in_2, in_oldest, in_path, in_sdk]
        );
    }

    #[test]
    fn adb_state_is_missing_when_no_candidate_is_found() {
        let kept = Mutex::new(None);
        let asked = std::cell::Cell::new(0);

        let state = adb_state_from(&kept, std::iter::empty(), &|_| true, |_| {
            asked.set(asked.get() + 1);
            AdbState::Ready
        });

        assert_eq!(state, AdbState::Missing);
        assert_eq!(asked.get(), 0);
        assert!(kept.lock().unwrap().is_none());
    }

    #[test]
    fn adb_state_is_ready_when_version_prints_adbs_words() {
        let cmd = saying("Android Debug Bridge version 1.0.41");

        assert_eq!(version_state(cmd, Duration::from_secs(10)), AdbState::Ready);
    }

    #[test]
    fn a_nonzero_exit_is_cannot_start_with_its_error() {
        let state = version_state(failing(), Duration::from_secs(10));

        let AdbState::CannotStart(why) = state else {
            panic!("{state:?}");
        };
        assert!(why.contains("oops"), "{why}");
    }

    #[test]
    fn words_that_are_not_adbs_are_cannot_start() {
        let cmd = saying("hello");

        let state = version_state(cmd, Duration::from_secs(10));

        assert!(matches!(state, AdbState::CannotStart(_)), "{state:?}");
    }

    #[test]
    fn a_program_that_does_not_start_is_cannot_start() {
        let cmd = Command::new("no-adb-here-for-tests");

        let state = version_state(cmd, Duration::from_secs(10));

        assert!(matches!(state, AdbState::CannotStart(_)), "{state:?}");
    }

    #[test]
    fn an_adb_that_does_not_answer_in_time_is_too_slow() {
        let started = Instant::now();

        let state = version_state(slow(), Duration::from_millis(300));

        assert_eq!(state, AdbState::TooSlow);
        assert!(started.elapsed() < Duration::from_secs(4));
    }

    /// Every candidate of these folders, all looked for.
    fn candidates_in(
        tools: &[PathBuf],
        on_path: Vec<PathBuf>,
        sdk: Vec<PathBuf>,
        trusted: &dyn Fn(&Path) -> bool,
    ) -> Vec<PathBuf> {
        adb_candidates(tools.to_vec(), on_path, sdk, trusted).collect()
    }

    /// True for a path that is a file named adb, so a stand-in for it starting may answer ready.
    fn named_adb(adb: &Path) -> bool {
        let name = if cfg!(windows) { "adb.exe" } else { "adb" };
        adb.is_file() && adb.file_name().is_some_and(|n| n == name)
    }

    #[test]
    fn an_adb_blocked_after_it_worked_is_passed_over_though_its_files_are_unchanged() {
        let tmp = tempfile::tempdir().unwrap();
        let first = fake_adb_in(&tmp.path().join("first"));
        let second = fake_adb_in(&tmp.path().join("second"));
        let kept = Mutex::new(None);
        let list = || vec![first.clone(), second.clone()].into_iter();
        let only = |good: &Path, p: &Path| match p == good && named_adb(p) {
            true => AdbState::Ready,
            false => AdbState::CannotStart("blocked".into()),
        };
        let state = |good: &Path| adb_state_from(&kept, list(), &|_| true, |p| only(good, p));
        assert_eq!(state(&first), AdbState::Ready);

        assert_eq!(state(&second), AdbState::Ready);

        assert_eq!(cached_adb(&kept, || panic!("searched")), Some(second));
    }

    #[test]
    fn a_kept_adb_that_still_starts_is_asked_alone_and_stays() {
        let tmp = tempfile::tempdir().unwrap();
        let newer = fake_adb_in(&tmp.path().join("newer"));
        let used = fake_adb_in(&tmp.path().join("used"));
        let kept = Mutex::new(None);
        cached_adb(&kept, || Some(used.clone()));
        let asked = std::cell::RefCell::new(Vec::new());

        let state = adb_state_from(&kept, [newer, used.clone()].into_iter(), &|_| true, |p| {
            asked.borrow_mut().push(p.to_path_buf());
            AdbState::Ready
        });

        assert_eq!(state, AdbState::Ready);
        assert_eq!(asked.into_inner(), [used]);
    }

    #[test]
    fn an_adb_that_is_no_longer_trusted_is_neither_asked_nor_kept() {
        let tmp = tempfile::tempdir().unwrap();
        let swapped = fake_adb_in(&tmp.path().join("swapped"));
        let good = fake_adb_in(&tmp.path().join("good"));
        let kept = Mutex::new(None);
        cached_adb(&kept, || Some(swapped.clone()));
        let trusted = |p: &Path| p.parent() != swapped.parent();

        let state = adb_state_from(
            &kept,
            [swapped.clone(), good.clone()].into_iter(),
            &trusted,
            |p| {
                assert_ne!(p, swapped, "not started");
                AdbState::TooSlow
            },
        );

        assert_eq!(state, AdbState::TooSlow);
        assert_eq!(cached_adb(&kept, || panic!("searched")), Some(good));
    }

    #[test]
    fn a_file_changed_while_adb_was_asked_is_looked_at_anew() {
        let dir = tempfile::tempdir().unwrap();
        let adb = fake_adb_in(dir.path());
        let kept = Mutex::new(None);

        adb_state_from(&kept, std::iter::once(adb.clone()), &|_| true, |p| {
            let file = fs::File::options().write(true).open(p).unwrap();
            file.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(946_684_800))
                .unwrap();
            AdbState::Ready
        });

        assert_eq!(cached_adb(&kept, || None), None, "searched again");
    }

    #[test]
    fn candidates_after_the_first_good_one_are_not_looked_at() {
        let tmp = tempfile::tempdir().unwrap();
        let first = fake_adb_in(&tmp.path().join("platform-tools"));
        let later = tmp.path().join("later");
        fake_adb_in(&later);
        let trusted = |p: &Path| {
            assert!(!p.starts_with(&later), "looked at {}", p.display());
            true
        };

        let mut found = adb_candidates(
            vec![tmp.path().into()],
            vec![later.clone()],
            vec![],
            trusted,
        );

        assert_eq!(found.next(), Some(first));
    }

    #[test]
    fn a_bad_answer_is_asked_again() {
        let dir = tempfile::tempdir().unwrap();
        let adb = fake_adb_in(dir.path());
        let kept = Mutex::new(None);
        let asked = std::cell::Cell::new(0);
        let ask = |_: &Path| {
            asked.set(asked.get() + 1);
            AdbState::CannotStart("blocked".into())
        };
        let list = || std::iter::once(adb.clone());

        assert_eq!(
            adb_state_from(&kept, list(), &|_| true, ask),
            AdbState::CannotStart("blocked".into())
        );
        assert_eq!(
            adb_state_from(&kept, list(), &|_| true, ask),
            AdbState::CannotStart("blocked".into())
        );
        assert_eq!(asked.get(), 2);
    }

    #[test]
    fn a_blocked_first_adb_is_passed_over_and_adb_path_then_gives_the_working_one() {
        let tmp = tempfile::tempdir().unwrap();
        let blocked = fake_adb_in(&tmp.path().join("blocked"));
        let working = fake_adb_in(&tmp.path().join("working"));
        let kept = Mutex::new(None);
        let list = || vec![blocked.clone(), working.clone()].into_iter();
        let ask = |p: &Path| {
            if p == working.as_path() && named_adb(p) {
                AdbState::Ready
            } else {
                AdbState::CannotStart("blocked".into())
            }
        };
        assert_eq!(cached_adb(&kept, || list().next()), Some(blocked.clone()));

        assert_eq!(
            adb_state_from(&kept, list(), &|_| true, ask),
            AdbState::Ready
        );

        assert_eq!(cached_adb(&kept, || list().next()), Some(working));
    }

    #[test]
    fn when_none_is_ready_the_first_candidates_reason_is_answered() {
        let tmp = tempfile::tempdir().unwrap();
        let first = fake_adb_in(&tmp.path().join("first"));
        let second = fake_adb_in(&tmp.path().join("second"));
        let kept = Mutex::new(None);
        let asked = std::cell::RefCell::new(Vec::new());
        let ask = |p: &Path| {
            asked.borrow_mut().push(p.to_path_buf());
            if p == first.as_path() {
                AdbState::CannotStart("first says no".into())
            } else {
                AdbState::TooSlow
            }
        };
        let list = || vec![first.clone(), second.clone()].into_iter();

        let state = adb_state_from(&kept, list(), &|_| true, ask);

        assert_eq!(state, AdbState::CannotStart("first says no".into()));
        assert_eq!(asked.into_inner(), [first.clone(), second]);
        assert_eq!(cached_adb(&kept, || panic!("searched")), Some(first));
    }

    #[test]
    fn an_adb_not_signed_by_google_beside_the_app_is_skipped() {
        let app = tempfile::tempdir().unwrap();
        let tools = tempfile::tempdir().unwrap();
        fake_adb_in(app.path());
        let good = fake_adb_in(&tools.path().join("platform-tools"));

        let dirs = [app.path().into(), tools.path().into()];
        let good_dir = good.parent().unwrap();
        let only_good = |p: &Path| p.parent() == Some(good_dir);
        assert_eq!(
            candidates_in(&dirs, vec![], vec![], &only_good),
            vec![good.clone()]
        );
        assert!(candidates_in(&dirs[..1], vec![], vec![], &only_good).is_empty());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn never_finds_adb_through_a_relative_path_entry() {
        // The tests run in the crate folder; an adb planted in a folder of it is ignored.
        let here = tempfile::tempdir_in(".").unwrap();
        fake_adb_in(here.path());
        let relative = here.path().file_name().unwrap().to_os_string();
        let mut path = relative.clone();
        path.push("::");
        let on_path = std::env::split_paths(&path).collect();

        assert!(Path::new(&relative).join("adb").is_file());
        assert!(candidates_in(&[], on_path, vec![], &|_| true).is_empty());
    }

    /// The settings `set`, as `std::env::var_os` would give them.
    fn settings(set: &'static [(&str, &str)]) -> impl Fn(&str) -> Option<std::ffi::OsString> {
        move |key| {
            set.iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| std::ffi::OsString::from(v))
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_looks_for_adb_in_the_sdk_the_settings_name_then_android_studios() {
        let tools = |sdk: &str| PathBuf::from(sdk).join("platform-tools");
        let all = settings(&[
            ("ANDROID_HOME", "/opt/android-sdk"),
            ("ANDROID_SDK_ROOT", "/usr/lib/android-sdk"),
            ("HOME", "/home/ann"),
        ]);
        assert_eq!(
            sdk_dirs(all),
            [
                tools("/opt/android-sdk"),
                tools("/usr/lib/android-sdk"),
                tools("/home/ann/Android/Sdk")
            ]
        );
        // A relative setting depends on where the app was started from.
        let relative = settings(&[("ANDROID_HOME", "sdk"), ("HOME", "/home/ann")]);
        assert_eq!(sdk_dirs(relative), [tools("/home/ann/Android/Sdk")]);
        assert!(sdk_dirs(settings(&[])).is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn an_adb_beside_a_dll_not_signed_by_google_is_skipped() {
        let app = tempfile::tempdir().unwrap();
        let tools = tempfile::tempdir().unwrap();
        fake_adb_in(app.path());
        let good = fake_adb_in(&tools.path().join("platform-tools"));
        let bad_dll = app.path().join("AdbWinApi.dll");

        let only_bad_dll_untrusted = |p: &Path| p != bad_dll;
        let dirs = [app.path().into(), tools.path().into()];
        assert_eq!(
            candidates_in(&dirs, vec![], vec![], &only_bad_dll_untrusted),
            [good]
        );
        assert!(candidates_in(&dirs[..1], vec![], vec![], &only_bad_dll_untrusted).is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn an_adb_folder_without_a_dll_is_skipped() {
        let app = tempfile::tempdir().unwrap();
        let tools = tempfile::tempdir().unwrap();
        fake_adb_in(app.path());
        fs::remove_file(app.path().join("AdbWinApi.dll")).unwrap();
        let good = fake_adb_in(&tools.path().join("platform-tools"));

        let dirs = [app.path().into(), tools.path().into()];
        let all = |_: &Path| true;
        assert_eq!(candidates_in(&dirs, vec![], vec![], &all), [good]);
        assert!(candidates_in(&dirs[..1], vec![], vec![], &all).is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn a_dll_missing_after_adb_was_found_makes_it_look_again() {
        let dir = tempfile::tempdir().unwrap();
        let adb = fake_adb_in(dir.path());
        let cache = Mutex::new(None);
        let looks = std::cell::Cell::new(0);
        let find = || {
            looks.set(looks.get() + 1);
            Some(adb.clone())
        };
        assert_eq!(cached_adb(&cache, find), Some(adb.clone()));
        assert_eq!(cached_adb(&cache, find), Some(adb.clone()));
        assert_eq!(looks.get(), 1);

        fs::remove_file(dir.path().join("AdbWinApi.dll")).unwrap();
        assert_eq!(cached_adb(&cache, find), None);
        assert_eq!(looks.get(), 2);
    }

    #[cfg(windows)]
    #[test]
    fn an_unsigned_adb_is_not_trusted() {
        let app = tempfile::tempdir().unwrap();
        let planted = app.path().join("adb.exe");
        fs::write(&planted, "MZ").unwrap();
        assert!(!trusted_once(&planted));
    }

    #[cfg(windows)]
    #[test]
    fn windows_looks_for_adb_only_where_android_studio_puts_it() {
        let all = settings(&[
            ("ANDROID_HOME", r"D:\Sdk"),
            ("LOCALAPPDATA", r"C:\Users\Ann\AppData\Local"),
        ]);
        let studio = PathBuf::from(r"C:\Users\Ann\AppData\Local\Android\Sdk\platform-tools");
        assert_eq!(sdk_dirs(all), [studio]);
    }

    /// adb's own words when it starts its server, and words that only look like it.
    #[cfg(target_os = "linux")]
    #[test]
    fn an_adb_server_is_told_by_its_command_line() {
        let server = b"/opt/android-sdk/platform-tools/adb\0-L\0tcp:5037\0fork-server\0server\0--reply-fd\x004\0";
        assert!(is_adb_server(server, "5037"));
        assert!(!is_adb_server(server, "5038"));
        assert!(is_adb_server(b"adb\0fork-server\0server\0", "5037"));
        assert!(!is_adb_server(b"adb\0devices\0", "5037"));
        assert!(!is_adb_server(
            b"/usr/bin/vim\0fork-server\0server\0",
            "5037"
        ));
        assert!(!is_adb_server(
            b"/usr/bin/notadb\0fork-server\0server\0",
            "5037"
        ));
        assert!(!is_adb_server(b"", "5037"));
    }

    /// A made-up `/proc` with a shell, a client and a server: the server's program is used.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_adb_that_runs_the_server_is_used() {
        let proc = tempfile::tempdir().unwrap();
        let sdk = tempfile::tempdir().unwrap();
        let theirs = sdk.path().join("adb");
        fs::write(&theirs, "").unwrap();
        let process = |pid: &str, cmdline: &[u8], exe: &std::path::Path| {
            let dir = proc.path().join(pid);
            fs::create_dir(&dir).unwrap();
            fs::write(dir.join("cmdline"), cmdline).unwrap();
            std::os::unix::fs::symlink(exe, dir.join("exe")).unwrap();
        };
        process("12", b"/bin/sh\0", std::path::Path::new("/bin/sh"));
        process("40", b"adb\0devices\0", &theirs);
        process("41", b"adb\0-L\0tcp:5037\0fork-server\0server\0", &theirs);
        fs::create_dir(proc.path().join("self")).unwrap();

        assert_eq!(running_server_adb(proc.path(), "5037"), Some(theirs));
        assert_eq!(running_server_adb(proc.path(), "6000"), None);
    }

    /// A server whose program cannot be read (another user's) is not taken.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_server_whose_program_cannot_be_read_is_left_alone() {
        let proc = tempfile::tempdir().unwrap();
        let dir = proc.path().join("77");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("cmdline"), b"adb\0fork-server\0server\0").unwrap();

        assert_eq!(running_server_adb(proc.path(), "5037"), None);
    }

    #[test]
    fn long_lists_go_in_lines_the_phone_accepts() {
        let long = format!("/sdcard/{}", "x".repeat(1000));
        let paths = vec![long.as_str(); 7];
        let lines = command_lines("stat", &paths);
        assert!(lines.len() > 1);
        assert!(
            lines
                .iter()
                .all(|l| l.len() <= LINE && l.starts_with("stat '"))
        );
        assert_eq!(
            lines.iter().map(|l| l.matches(" '").count()).sum::<usize>(),
            7
        );
        assert!(command_lines("stat", &[]).is_empty());
    }

    #[test]
    fn quotes_shell_paths() {
        assert_eq!(sh_quote("/sdcard/a b.jpg"), "'/sdcard/a b.jpg'");
        assert_eq!(sh_quote("/sdcard/it's $x.jpg"), r"'/sdcard/it'\''s $x.jpg'");
    }

    #[test]
    fn steps_are_joined_into_lines_that_fit_and_end_with_their_mark() {
        let steps: Vec<String> = (0..300).map(|i| format!("echo {i:020}")).collect();

        let lines = step_lines(&steps, "END");

        assert!(lines.len() > 1);
        assert!(
            lines
                .iter()
                .all(|(_, l)| l.len() <= LINE && l.ends_with("; echo END"))
        );
        let covered: Vec<usize> = lines.iter().flat_map(|(r, _)| r.clone()).collect();
        assert_eq!(covered, (0..300).collect::<Vec<_>>());
        assert_eq!(lines[0].1.matches("; ").count(), lines[0].0.len());
    }

    #[test]
    fn long_paths_are_split_to_fit_one_phone_command() {
        let paths: Vec<String> = (0..100)
            .map(|i| format!("/sdcard/{}/{i}.jpg", "folder".repeat(10)))
            .collect();
        let paths: Vec<&str> = paths.iter().map(String::as_str).collect();

        let parts = batches("rm -f; echo end", &paths, LINE);

        assert!(parts.len() > 1);
        assert_eq!(parts.concat(), paths);
        for part in parts {
            let line: Vec<String> = part.iter().map(|p| sh_quote(p)).collect();
            assert!("rm -f; echo end".len() + line.join(" ").len() < LINE);
        }
    }

    #[test]
    fn one_path_longer_than_the_limit_goes_alone() {
        let long = format!("/sdcard/{}", "x".repeat(LINE));
        let paths = ["/sdcard/a", long.as_str(), "/sdcard/b"];

        let parts = batches("rm -f", &paths, LINE);

        assert_eq!(parts, [&paths[..1], &paths[1..2], &paths[2..]]);
    }

    #[test]
    fn at_most_a_hundred_short_paths_go_in_one_batch() {
        let paths = ["/a"; 150];

        let parts = batches("rm -f", &paths, LINE);

        assert_eq!(parts.iter().map(|p| p.len()).collect::<Vec<_>>(), [100, 50]);
    }

    #[test]
    fn a_batch_without_its_end_line_counts_as_unanswered() {
        assert_eq!(answered("a\nb\nphone-backup-done\n"), Some("a\nb\n"));
        assert_eq!(answered("phone-backup-done\r\n"), Some(""));
        assert_eq!(answered("a\nb\n"), None);
        assert_eq!(answered(""), None);
        assert_eq!(answered("not phone-backup-done\n"), None);
    }

    /// A command that waits about five seconds.
    fn slow() -> Command {
        if cfg!(windows) {
            let mut c = Command::new("ping");
            c.args(["-n", "6", "127.0.0.1"]);
            c
        } else {
            let mut c = Command::new("sleep");
            c.arg("5");
            c
        }
    }

    /// A command that prints "hi" at once.
    fn quick() -> Command {
        if cfg!(windows) {
            let mut c = Command::new("cmd");
            c.args(["/c", "echo hi"]);
            c
        } else {
            let mut c = Command::new("echo");
            c.arg("hi");
            c
        }
    }

    /// A command that prints `text` and exits at once.
    fn saying(text: &str) -> Command {
        if cfg!(windows) {
            let mut c = Command::new("cmd");
            let line = format!("echo {text}");
            c.args(["/c", line.as_str()]);
            c
        } else {
            let mut c = Command::new("echo");
            c.arg(text);
            c
        }
    }

    #[test]
    fn a_command_tells_how_many_lines_it_printed() {
        let told = std::cell::Cell::new(0);

        let ran = run_counted(&mut quick(), COPY, &|n| told.set(n));

        assert!(String::from_utf8_lossy(&ran.out).contains("hi"));
        assert_eq!(told.get(), 1);
    }

    /// A command that says "oops" on its error output and exits with code 3.
    fn failing() -> Command {
        if cfg!(windows) {
            let mut c = Command::new("cmd");
            c.args(["/c", "echo oops 1>&2 & exit 3"]);
            c
        } else {
            let mut c = Command::new("sh");
            c.args(["-c", "echo oops >&2; exit 3"]);
            c
        }
    }

    #[test]
    fn a_failed_command_keeps_its_exit_code_and_error_text() {
        let ran = run_with(&mut failing(), COPY);

        assert_eq!(ran.code, Some(3));
        assert_eq!(ran.err.trim(), "oops");
    }

    #[test]
    fn storage_list_without_emulated_counts_as_no_answer() {
        assert_eq!(storage_names("self\n__pb_end=0\n"), None);
        assert_eq!(storage_names("__pb_end=0\n"), None);
    }

    #[test]
    fn a_storage_list_without_its_end_line_counts_as_no_answer() {
        assert_eq!(storage_names("emulated\nself\n1234-AB\n"), None);
        assert_eq!(storage_names("emulated\n__pb_end=1\n"), None);
    }

    #[test]
    fn a_whole_storage_list_names_every_storage() {
        assert_eq!(
            storage_names("emulated\r\nself\r\n1234-AB\r\n__pb_end=0\r\n"),
            Some(vec!["emulated".into(), "self".into(), "1234-AB".into()])
        );
    }

    /// A command that prints a line about every `tick` for about four ticks.
    fn ticking() -> (Command, Duration) {
        if cfg!(windows) {
            let mut c = Command::new("ping");
            c.args(["-n", "4", "127.0.0.1"]);
            (c, Duration::from_secs(1))
        } else {
            let mut c = Command::new("sh");
            c.args(["-c", "for i in 1 2 3 4; do echo $i; sleep 0.3; done"]);
            (c, Duration::from_millis(300))
        }
    }

    #[test]
    fn a_command_silent_for_too_long_is_ended() {
        let started = Instant::now();
        let watch = Watch {
            idle: Some(Duration::from_millis(300)),
            ..COPY
        };

        let ran = run_with(&mut slow(), watch);

        assert!(ran.stalled);
        assert_eq!(ran.code, None);
        assert!(started.elapsed() < Duration::from_secs(4));
    }

    #[test]
    fn stop_ends_a_command_at_once() {
        let (mut c, _) = ticking();
        let started = Instant::now();

        let ran = run_with(
            &mut c,
            Watch {
                stop: || true,
                ..TEXT
            },
        );

        assert_eq!(ran.code, None);
        assert!(started.elapsed() < Duration::from_secs(4));
    }

    #[test]
    fn a_step_run_through_goes_on_to_its_end() {
        let (mut c, _) = ticking();

        let ran = run_with(&mut c, THROUGH);

        assert_eq!(ran.code, Some(0));
        assert!(!(THROUGH.stop)());
        assert!(!ran.stalled);
    }

    /// A command for the phone `serial` that prints nothing for a while, then "done".
    fn silent_on(serial: &str) -> Command {
        let mut c = if cfg!(windows) {
            let mut c = Command::new("cmd");
            c.args(["/c", "ping -n 3 127.0.0.1 >nul & echo done & rem"]);
            c
        } else {
            let mut c = Command::new("sh");
            c.args(["-c", "sleep 1; echo done"]);
            c
        };
        c.args(["-s", serial]);
        c
    }

    #[test]
    fn a_silent_command_on_a_phone_that_still_answers_runs_to_its_end() {
        let watch = Watch {
            idle: Some(Duration::from_millis(100)),
            answers: |_| true,
            ..TEXT
        };

        let ran = run_with(&mut silent_on("busy-test-phone"), watch);

        assert!(!ran.stalled);
        assert_eq!(ran.code, Some(0));
        assert_eq!(String::from_utf8_lossy(&ran.out).trim(), "done");
    }

    #[test]
    fn a_silent_command_on_a_phone_that_does_not_answer_is_ended() {
        let watch = Watch {
            idle: Some(Duration::from_millis(100)),
            answers: |_| false,
            ..TEXT
        };

        let ran = run_with(&mut silent_on("lost-test-phone"), watch);

        assert!(ran.stalled);
        assert_eq!(ran.code, None);
    }

    #[test]
    fn a_command_that_keeps_printing_is_not_ended() {
        let (mut c, tick) = ticking();
        let watch = Watch {
            idle: Some(tick * 2),
            ..COPY
        };

        let ran = run_with(&mut c, watch);

        assert!(!ran.stalled);
        assert_eq!(ran.code, Some(0));
    }

    /// A command that prints for ever.
    fn endless() -> Command {
        if cfg!(windows) {
            // One letter a time can take over 30 seconds on a busy computer: echo 1,000 a line.
            let line = format!("for /l %i in (0,0,1) do @echo {}", "y".repeat(1000));
            let mut c = Command::new("cmd");
            c.args(["/c", &line]);
            c
        } else {
            Command::new("yes")
        }
    }

    #[test]
    fn output_past_the_limit_ends_the_command_and_counts_as_cut() {
        let watch = Watch {
            most: 10_000,
            ..TEXT
        };

        let ran = run_with(&mut endless(), watch);

        assert!(ran.stalled);
        assert_eq!(ran.out.len(), 10_000);
    }

    /// A command that exits at once, while a child it started prints "hello" later.
    #[cfg(windows)]
    fn printing_after_exit() -> Command {
        use std::os::windows::process::CommandExt;
        let mut c = Command::new("cmd");
        c.raw_arg("/c start /b cmd /c \"ping -n 2 127.0.0.1 >nul & echo hello\"");
        c
    }

    /// A command that exits at once, while a child it started prints "hello" later.
    #[cfg(not(windows))]
    fn printing_after_exit() -> Command {
        let mut c = Command::new("sh");
        c.args(["-c", "(sleep 0.2; echo hello) &"]);
        c
    }

    #[test]
    fn output_printed_after_a_quick_command_exits_still_counts_as_cut() {
        let ran = run_with(&mut printing_after_exit(), Watch { most: 3, ..COPY });

        assert_eq!(ran.code, Some(0));
        assert!(ran.stalled);
        assert_eq!(ran.out.as_slice(), b"hel");
    }

    /// A command that exits at once while a child keeps its output open for about a second.
    #[cfg(windows)]
    fn holding_output_after_exit() -> Command {
        use std::os::windows::process::CommandExt;
        let mut c = Command::new("cmd");
        c.raw_arg("/c start /b cmd /c \"ping -n 2 127.0.0.1\"");
        c
    }

    /// A command that exits at once while a child keeps its output open for about a second.
    #[cfg(not(windows))]
    fn holding_output_after_exit() -> Command {
        let mut c = Command::new("sh");
        c.args(["-c", "(sleep 1) &"]);
        c
    }

    #[test]
    fn a_child_still_holding_the_output_past_the_limit_times_out() {
        let out = output_within(
            &mut holding_output_after_exit(),
            Duration::from_millis(150),
            64 << 10,
        );

        assert_eq!(out.unwrap_err().kind(), std::io::ErrorKind::TimedOut);
    }

    #[test]
    fn a_stalled_phone_is_reported_by_interrupted() {
        stall("stalled-test-phone");

        let why = interrupted("stalled-test-phone");

        forget_stalled();
        assert_eq!(why, Some(JobError::Stalled));
    }

    #[test]
    fn the_phone_of_a_command_is_its_serial() {
        let mut c = Command::new("adb");
        c.args(["-s", "emulator-5554", "pull", "-a"]);

        assert_eq!(serial_of(&c).as_deref(), Some("emulator-5554"));
        assert_eq!(serial_of(&Command::new("adb")), None);
    }

    #[test]
    fn a_command_that_hangs_is_ended_at_its_time_limit() {
        let started = Instant::now();
        let out = logged_for(&mut slow(), Duration::from_millis(300));
        assert_eq!(
            out.err().map(|e| e.kind()),
            Some(std::io::ErrorKind::TimedOut)
        );
        assert!(started.elapsed() < Duration::from_secs(4));
    }

    #[test]
    fn the_wait_for_a_command_ends_as_soon_as_its_output_closes() {
        let (closed, mut ending) = closing();
        std::thread::spawn(move || drop(closed)).join().unwrap();

        // Without the close this would wait an hour.
        let next = wait(&mut ending, Duration::from_secs(3600));

        assert_eq!(next, FIRST_NAP);
        assert!(ending.is_none());
    }

    #[test]
    fn the_wait_for_a_command_grows_while_its_output_is_open() {
        let (_closed, mut ending) = closing();

        let next = wait(&mut ending, FIRST_NAP);

        assert_eq!(next, FIRST_NAP * 2);
        assert!(ending.is_some());
    }

    #[test]
    fn printed_text_keeps_utf8_where_it_is_and_mends_the_rest() {
        let utf8 = "5 1700000000 /sdcard/café.jpg\n".as_bytes().to_vec();
        let at = utf8.as_ptr();

        let text = printed_text(utf8);

        assert_eq!(text.as_ptr(), at);
        assert_eq!(printed_text(vec![b'a', 0xff]), "a\u{fffd}");
    }

    #[test]
    fn a_quick_command_gives_its_output() {
        let out = logged_for(&mut quick(), Duration::from_secs(30)).unwrap();
        assert!(out.status.success());
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "hi");
    }

    #[test]
    fn with_no_adb_found_nothing_else_is_started() {
        assert_eq!(program(None), PathBuf::new());
        assert!(Command::new(program(None)).output().is_err());
        let found = PathBuf::from("tools").join("adb");
        assert_eq!(program(Some(found.clone())), found);
    }

    #[test]
    fn the_log_hides_the_helper_secrets_and_the_pairing_code() {
        let mut start = Command::new("adb");
        start.args([
            "-s",
            "R5CT",
            "shell",
            "am start-foreground-service -n x/.S --es token abc123 --es proof def456",
        ]);
        let line = for_log(&start);
        assert!(
            !line.contains("abc123") && !line.contains("def456"),
            "{line}"
        );
        assert!(line.contains("--es token *** --es proof ***"), "{line}");

        // The key the helper's screens are opened with.
        let mut screen = Command::new("adb");
        screen.args([
            "-s",
            "R5CT",
            "shell",
            "am start -n x/.N --es key k3y9 --ez done true",
        ]);
        let line = for_log(&screen);
        assert!(!line.contains("k3y9"), "{line}");
        assert!(line.contains("--es key *** --ez done true"), "{line}");
        assert!(line.contains("R5CT"), "{line}");

        let mut pair = Command::new("adb");
        pair.args(["pair", "192.168.1.5:37111", "482913"]);
        let line = for_log(&pair);
        assert!(
            !line.contains("482913") && line.contains("192.168.1.5:37111"),
            "{line}"
        );

        let mut plain = Command::new("adb");
        plain.args(["-s", "R5CT", "shell", "getprop ro.build.version.sdk"]);
        assert!(for_log(&plain).contains("getprop ro.build.version.sdk"));
    }

    /// Timing runs: `cargo speed`.
    mod speed {
        use super::*;

        /// `args` as a command.
        fn command(args: &[&str]) -> Command {
            let mut c = Command::new(args[0]);
            c.args(&args[1..]);
            c
        }

        /// The middle time of `times` runs of `job`, in milliseconds.
        fn median_ms(times: usize, job: impl Fn()) -> f64 {
            let mut took: Vec<f64> = (0..times)
                .map(|_| {
                    let started = Instant::now();
                    job();
                    started.elapsed().as_secs_f64() * 1000.0
                })
                .collect();
            took.sort_by(f64::total_cmp);
            took[times / 2]
        }

        /// How much later than `Command::output` the app's runners notice a command has ended:
        /// on a quick command, run 30 times, and on one of about a second, run 5 times.
        #[test]
        #[ignore = "timing run"]
        fn the_command_runners_wait_against_output() {
            let (quick, second): (&[&str], &[&str]) = if cfg!(windows) {
                (&["cmd", "/c", "exit"], &["ping", "-n", "2", "127.0.0.1"])
            } else {
                (&["true"], &["sleep", "1"])
            };
            for (what, args, times) in [("quick", quick, 30), ("1 s", second, 5)] {
                let plain = median_ms(times, || {
                    command(args).output().unwrap();
                });
                let ran = median_ms(times, || {
                    run(command(args));
                });
                let log = median_ms(times, || {
                    logged(&mut command(args)).unwrap();
                });

                println!(
                    "poll: {what} command (median of {times}): output {plain:.1} ms; run {ran:.1} ms ({:+.1}); logged {log:.1} ms ({:+.1})",
                    ran - plain,
                    log - plain
                );
            }
        }
    }
}
