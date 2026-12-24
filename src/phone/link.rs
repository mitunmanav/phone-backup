//! Every adb command the app sends goes the direct way first (`wire`: the adb server's own
//! protocol on its local port) and to adb.exe when that fails in any way: a refused connection,
//! an unknown reply, an old server, a sync error. One command at a time: the next one tries the
//! direct way again, except for a few seconds after the server could not be reached at all.
//! adb.exe still starts the server, pairs, and installs the apps whose installers it can read from
//! disk. Each direct command and each takeover is in the `PB_LOG=1` log, and nowhere else.
//!
//! A shell command goes to adb.exe only when it failed before the phone took it. Once the phone
//! runs it, it is never sent a second time: what it printed is its answer, cut short or not, as
//! adb.exe's would be. A copy is safe to make again, so a file whose copy failed at any point
//! is copied again by adb.exe. One from the phone whose connection broke is first tried once
//! more, whole, on a new connection.

use crate::disk::{BackupRel, BackupRoot};
use crate::job::stopped;
use crate::phone::adb::{
    COPY, LINE, MAX_QUICK_OUTPUT, QUICK, Watch, adb, log_direct, logged_up_to, run_logged_counted,
    said_success, sh_quote, stall,
};
use crate::phone::tar;
use crate::phone::wire::{DATA_MAX, Got, LOOK, Miss, Server, SyncConn, Unpack};
use crate::phone::{Landed, Listed, Outgoing, Piece, Seal, Sent, StreamedInstall};
use crate::store::Incoming;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, ErrorKind, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, UNIX_EPOCH};

/// The way to the phones: the adb server, and adb.exe behind it.
pub(crate) struct Link {
    server: Arc<Server>,
    exe: Exe,
    /// Whether each phone has shell protocol v2, and when that was asked.
    v2: Mutex<BTreeMap<String, (Instant, bool)>>,
    /// Commands adb.exe took over.
    took_over: AtomicUsize,
    /// Sync connections kept open between the commands of a job, with their phone: one is
    /// opened for the job's first copy and used for every later one, until a request fails.
    kept: Mutex<Vec<(String, SyncConn)>>,
    /// How many sync connections one pull uses at once: 1 unless `PB_SYNC_LANES` asks for up
    /// to [`MOST_LANES`]. Off by default until a run on a real phone shows more is faster.
    lanes: usize,
    /// Phones whose `tar` test ([`tar::probe_line`]) gave no result to keep: each of their files
    /// is copied alone for the rest of this job. A result to keep is in [`Server::kept_tar`].
    alone: Mutex<BTreeSet<String>>,
}

/// How a command adb.exe takes over is run.
enum Exe {
    Real,
    /// Tests: a stand-in that gets adb.exe's arguments and gives what adb.exe would print.
    #[cfg(test)]
    Fake(Arc<FakeExe>),
}

/// A stand-in for adb.exe in tests.
#[cfg(test)]
pub(crate) type FakeExe = dyn Fn(&[String]) -> Vec<u8> + Send + Sync;

/// A command for the phone's shell.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Line<'a> {
    /// `adb shell`: what it prints on standard output, as text.
    Shell(&'a str),
    /// `adb exec-out`: what it prints, byte for byte.
    Exec(&'a str),
}

impl Line<'_> {
    /// adb.exe's arguments for it.
    fn args(self, serial: &str) -> Vec<String> {
        let (verb, line) = match self {
            Line::Shell(line) => ("shell", line),
            Line::Exec(line) => ("exec-out", line),
        };
        words(&["-s", serial, verb, line])
    }
}

fn words(args: &[&str]) -> Vec<String> {
    args.iter().map(|a| a.to_string()).collect()
}

/// How a direct command ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum End {
    /// It ended by itself.
    Done,
    /// Stop was pressed.
    Stopped,
    /// It printed nothing for too long and the phone did not answer.
    Stalled,
    /// The phone is gone.
    Gone,
    /// It printed more than allowed.
    TooLong,
    /// It ran past its time limit.
    Late,
    /// The connection broke or sent what no phone sends.
    Cut,
}

/// True when a phone's `tar` test ended by itself with an answer, right or wrong: one that holds
/// for as long as the phone stays connected. An empty answer does not count, as the phone's
/// storage may only be full for now.
fn answered(stream: &[u8], end: End) -> bool {
    end == End::Done && !stream.is_empty()
}

/// How long a phone's answer about shell protocol v2 is kept.
const KEEP_V2: Duration = Duration::from_secs(60);

/// The mode a pushed file gets on the phone: a plain file the user may read and write. Storage
/// shared with apps keeps its own modes whatever is asked.
const PUSHED_MODE: u32 = 0o100_644;

impl Link {
    fn with(server: Arc<Server>, exe: Exe) -> Self {
        Link {
            server,
            exe,
            v2: Mutex::new(BTreeMap::new()),
            took_over: AtomicUsize::new(0),
            kept: Mutex::new(Vec::new()),
            lanes: lanes_from(std::env::var("PB_SYNC_LANES").ok().as_deref()),
            alone: Mutex::new(BTreeSet::new()),
        }
    }

    /// A new way to the adb server adb.exe uses, for one job.
    pub(crate) fn new() -> Self {
        Self::with(Server::local(), Exe::Real)
    }

    /// The way the app's other parts share, outside a job's phone.
    pub(crate) fn local() -> Arc<Link> {
        static LOCAL: OnceLock<Arc<Link>> = OnceLock::new();
        LOCAL.get_or_init(|| Arc::new(Link::new())).clone()
    }

    /// A way to the fake server `server`, with `exe` standing in for adb.exe.
    #[cfg(test)]
    pub(crate) fn faked(server: Server, exe: Arc<FakeExe>) -> Self {
        Self::with(Arc::new(server), Exe::Fake(exe))
    }

    /// The same, pulling on `lanes` sync connections at once.
    #[cfg(test)]
    pub(crate) fn in_lanes(mut self, lanes: usize) -> Self {
        self.lanes = lanes;
        self
    }

    /// Closes every sync connection kept, as a restarted server would. Tests only.
    #[cfg(test)]
    pub(crate) fn cut_kept(&self) {
        for (_, conn) in self.kept.lock().unwrap().iter() {
            conn.cut();
        }
    }

    /// How many commands adb.exe took over so far.
    #[cfg(test)]
    pub(crate) fn took_over(&self) -> usize {
        self.took_over.load(Ordering::Relaxed)
    }

    /// Notes that the direct way failed for `args`, so adb.exe takes over.
    fn hand_over(&self, args: &[String], miss: &Miss, started: Instant) {
        self.took_over.fetch_add(1, Ordering::Relaxed);
        let why = match miss {
            Miss::Failed(why) => why.as_str(),
            Miss::Halted => "halted",
        };
        log_direct(
            args,
            None,
            &format!("the direct way failed ({why}); adb.exe takes over"),
            started,
        );
    }

    /// adb.exe with `args`, read as `watch` says.
    fn exe_run(&self, args: &[String], watch: Watch) -> Vec<u8> {
        self.exe_run_counted(args, watch, &|_| {})
    }

    /// `exe_run`, telling `on_lines` how many lines it has printed so far as they come.
    fn exe_run_counted(&self, args: &[String], watch: Watch, on_lines: &dyn Fn(usize)) -> Vec<u8> {
        match &self.exe {
            Exe::Real => {
                let mut c = adb();
                c.args(args);
                run_logged_counted(c, watch, on_lines)
            }
            #[cfg(test)]
            Exe::Fake(exe) => exe(args),
        }
    }

    /// adb.exe with `args`, given up after `limit` or past `most` bytes.
    fn exe_quick(&self, args: &[String], limit: Duration, most: usize) -> io::Result<Vec<u8>> {
        match &self.exe {
            Exe::Real => logged_up_to(adb().args(args), limit, most).map(|o| o.stdout),
            #[cfg(test)]
            Exe::Fake(exe) => Ok(exe(args)),
        }
    }

    /// Whether the phone `serial` has shell protocol v2, which keeps its error output apart.
    fn speaks_v2(&self, serial: &str) -> Got<bool> {
        let known = self
            .v2
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(serial)
            .filter(|(asked, _)| asked.elapsed() < KEEP_V2)
            .map(|&(_, v2)| v2);
        if let Some(v2) = known {
            return Ok(v2);
        }
        let v2 = self
            .server
            .features(serial)?
            .iter()
            .any(|f| f == "shell_v2");
        self.v2
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(serial.to_string(), (Instant::now(), v2));
        Ok(v2)
    }

    /// `line` run the direct way: what it printed, how it ended and its exit code, read as
    /// `watch` says and given up after `limit`. Err only when the phone never took it.
    fn direct(
        &self,
        serial: &str,
        line: Line,
        watch: Watch,
        limit: Option<Duration>,
        on_lines: &dyn Fn(usize),
    ) -> Got<(Vec<u8>, End, Option<i32>)> {
        let mut lines = 0;
        let started = Instant::now();
        // As adb.exe asks for them: with no terminal, and on a phone with protocol v2 with
        // the error output kept apart.
        let (service, v2) = match line {
            Line::Shell(text) => match self.speaks_v2(serial)? {
                true => (format!("shell,v2,raw:{text}"), true),
                false => (format!("shell:{text}"), false),
            },
            Line::Exec(text) => (format!("exec:{text}"), false),
        };
        let mut socket = self.server.open(serial, &service)?;
        // The phone runs the command from here: whatever happens next, it is not sent again.
        let _ = socket.set_read_timeout(Some(LOOK));
        let mut unpack = Unpack::new(v2);
        let mut out = Vec::new();
        let mut buf = vec![0; DATA_MAX];
        let (mut heard, mut asked) = (Instant::now(), Instant::now());
        let end = loop {
            if (watch.stop)() {
                break End::Stopped;
            }
            if limit.is_some_and(|limit| started.elapsed() > limit) {
                break End::Late;
            }
            match socket.read(&mut buf) {
                // Protocol v2 ends with the exit code; a connection that closes before it
                // was cut.
                Ok(0) if v2 && unpack.exit.is_none() => break End::Cut,
                Ok(0) => break End::Done,
                Ok(n) => {
                    heard = Instant::now();
                    let came = buf.get(..n).unwrap_or_default();
                    let before = out.len();
                    if unpack.feed(came, &mut out).is_err() {
                        break End::Cut;
                    }
                    let more = out.get(before..).unwrap_or_default();
                    let more = more.iter().filter(|b| **b == b'\n').count();
                    if more > 0 {
                        lines += more;
                        on_lines(lines);
                    }
                    if out.len() > watch.most {
                        out.truncate(watch.most);
                        break End::TooLong;
                    }
                }
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                    // A slow command on a healthy phone is silent too: it goes on while the
                    // phone still answers, as `run_with` lets adb.exe go on.
                    if watch.idle.is_some_and(|idle| heard.elapsed() > idle) {
                        if !(watch.answers)(serial) {
                            break End::Stalled;
                        }
                        heard = Instant::now();
                    }
                    if asked.elapsed() > watch.every {
                        asked = Instant::now();
                        if !self.connected(serial) {
                            break End::Gone;
                        }
                    }
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(_) => break End::Cut,
            }
        };
        Ok((out, end, unpack.exit))
    }

    /// What `line` printed, read as `watch` says, as `run_logged` gives it for adb.exe: cut
    /// short on Stop, on a phone that is gone or stalled, or past the most it may print.
    pub(crate) fn run(&self, serial: &str, line: Line, watch: Watch) -> Vec<u8> {
        self.run_counted(serial, line, watch, &|_| {})
    }

    /// `run`, telling `on_lines` how many lines `line` has printed so far as they come.
    pub(crate) fn run_counted(
        &self,
        serial: &str,
        line: Line,
        watch: Watch,
        on_lines: &dyn Fn(usize),
    ) -> Vec<u8> {
        let started = Instant::now();
        let args = line.args(serial);
        match self.direct(serial, line, watch, None, on_lines) {
            Ok((out, end, code)) => {
                if matches!(end, End::Stalled | End::TooLong) {
                    stall(serial);
                }
                log_direct(&args, code, &said(end), started);
                out
            }
            Err(miss) => {
                self.hand_over(&args, &miss, started);
                self.exe_run_counted(&args, watch, on_lines)
            }
        }
    }

    /// What `line` printed, as `logged_up_to` gives it for adb.exe: `TimedOut` past `limit`,
    /// `InvalidData` past `most` bytes, `UnexpectedEof` when it was cut off. Stop
    /// does not end it.
    pub(crate) fn quick(
        &self,
        serial: &str,
        line: Line,
        limit: Duration,
        most: usize,
    ) -> io::Result<Vec<u8>> {
        let started = Instant::now();
        let args = line.args(serial);
        let watch = Watch {
            idle: None,
            answers: |_| true,
            every: Duration::MAX,
            most,
            stop: || false,
        };
        match self.direct(serial, line, watch, Some(limit), &|_| {}) {
            Ok((out, end, code)) => {
                log_direct(&args, code, &said(end), started);
                match end {
                    End::Late => Err(io::Error::new(ErrorKind::TimedOut, "no answer in time")),
                    End::TooLong => Err(io::Error::new(
                        ErrorKind::InvalidData,
                        "the answer was too long",
                    )),
                    // Part of an answer must not pass for all of it.
                    End::Cut => Err(io::Error::new(
                        ErrorKind::UnexpectedEof,
                        "the answer was cut off",
                    )),
                    _ => Ok(out),
                }
            }
            Err(miss) => {
                self.hand_over(&args, &miss, started);
                self.exe_quick(&args, limit, most)
            }
        }
    }

    /// True while the server sees the phone `serial` ready (`adb get-state` says `device`).
    pub(crate) fn connected(&self, serial: &str) -> bool {
        let started = Instant::now();
        let args = words(&["-s", serial, "get-state"]);
        match self
            .server
            .query(&format!("host-serial:{serial}:get-state"))
        {
            Ok(state) => {
                log_direct(&args, Some(0), "", started);
                state.trim() == "device"
            }
            Err(miss) => {
                self.hand_over(&args, &miss, started);
                self.exe_quick(&args, QUICK, MAX_QUICK_OUTPUT)
                    .is_ok_and(|o| String::from_utf8_lossy(&o).trim() == "device")
            }
        }
    }

    /// The list of devices, as `adb devices -l` prints it (the direct way without its first
    /// line). None when neither way answered.
    pub(crate) fn devices(&self) -> Option<String> {
        let started = Instant::now();
        let args = words(&["devices", "-l"]);
        match self.server.query("host:devices-l") {
            Ok(list) => {
                log_direct(&args, Some(0), "", started);
                Some(list)
            }
            Err(miss) => {
                self.hand_over(&args, &miss, started);
                self.exe_quick(&args, QUICK, MAX_QUICK_OUTPUT)
                    .ok()
                    .map(|o| String::from_utf8_lossy(&o).into_owned())
            }
        }
    }

    /// The services the adb server sees on the Wi-Fi, as `adb mdns services` lists them, or None
    /// when it could not be asked. Asked the direct way, so waiting for a phone to show up does
    /// not start adb.exe once a second.
    pub(crate) fn mdns_services(&self) -> Option<String> {
        let started = Instant::now();
        let args = words(&["mdns", "services"]);
        match self.server.query("host:mdns:services") {
            Ok(list) => {
                log_direct(&args, Some(0), "", started);
                Some(list)
            }
            Err(miss) => {
                self.hand_over(&args, &miss, started);
                self.exe_quick(&args, QUICK, MAX_QUICK_OUTPUT)
                    .ok()
                    .map(|o| String::from_utf8_lossy(&o).into_owned())
            }
        }
    }

    /// A connection on which the adb server tells of each change to its list of devices, or
    /// None when it cannot be followed. adb.exe has no such thing to take over: until the server
    /// can be followed again, the list is asked for with [`Link::devices`].
    pub(crate) fn follow(&self) -> Option<TcpStream> {
        let started = Instant::now();
        let args = words(&["track-devices"]);
        match self.server.follow() {
            Ok(socket) => {
                log_direct(&args, Some(0), "", started);
                Some(socket)
            }
            Err(Miss::Failed(why)) => {
                let said = format!("the direct way failed ({why}); the list is asked for instead");
                log_direct(&args, None, &said, started);
                None
            }
            Err(Miss::Halted) => None,
        }
    }

    /// Asked while a copy waits for the phone and between its chunks: false once Stop is
    /// pressed, or once the phone is gone, which is asked every 15 seconds at most, as a copy
    /// by adb.exe is watched.
    fn go_on<'a>(&'a self, serial: &'a str) -> impl FnMut() -> bool + 'a {
        let mut asked = Instant::now();
        move || {
            if stopped() {
                return false;
            }
            if asked.elapsed() > COPY.every {
                asked = Instant::now();
                return self.connected(serial);
            }
            true
        }
    }

    /// True when the phone `serial` has a `tar` that answers its test as one to trust does (see
    /// `phone::tar`): then folders of small files can come in one stream. Asked the direct way
    /// once for as long as the phone stays connected ([`Server::kept_tar`]). A phone that cannot
    /// be asked that way, that left during the test, or whose leaving would not be heard of does
    /// not stream for the rest of the job.
    pub(crate) fn streams(&self, serial: &str) -> bool {
        // Asked before each `tar` line, not once a job: the phone may have been away since
        // the last one.
        if let Some(known) = self.server.kept_tar(serial) {
            return known;
        }
        let alone = || self.alone.lock().unwrap_or_else(|e| e.into_inner());
        if alone().contains(serial) {
            return false;
        }
        let started = Instant::now();
        let line = tar::probe_line();
        let watch = Watch {
            idle: None,
            answers: |_| true,
            every: Duration::MAX,
            most: PROBE_MOST,
            stop: stopped,
        };
        // Opened before the test, so a list telling of a change during it is read later.
        let news = self.server.follow().ok();
        let answer = self.direct(
            serial,
            Line::Exec(&line),
            watch,
            Some(PROBE_WITHIN),
            &|_| {},
        );
        let ok = matches!(&answer, Ok((stream, End::Done, _)) if tar::probe_passed(stream));
        let kept = match (news, &answer) {
            (Some(news), Ok((stream, end, _))) if answered(stream, *end) => {
                self.server.keep_tar(serial, ok, news);
                // Asked back, so a phone that left during the test counts as gone at once.
                self.server.kept_tar(serial)
            }
            _ => None,
        };
        let args = Line::Exec(&line).args(serial);
        let note = match &answer {
            _ if kept == Some(true) => {
                "tar passed its test: folders of small files come in one stream"
            }
            _ if ok => {
                "tar passed its test, but the phone may have left: each file is copied alone"
            }
            Ok(_) => "tar failed its test: each file is copied alone",
            Err(_) => "tar could not be asked: each file is copied alone",
        };
        log_direct(&args, None, note, started);
        if kept.is_none() {
            alone().insert(serial.to_string());
        }
        kept == Some(true)
    }

    /// `adb pull -a`: copies each of `remotes` to the path `to` (one file that is not a folder
    /// here) or into the folder `to` under its own name, with its time on the phone. Gives, for
    /// each in order, the copy written here, still open, with the SHA-256 of its bytes: None
    /// for one adb.exe brought instead, or that did not come. A file that fails is not there.
    /// A copy whose connection broke is tried once more, whole, on a new connection before
    /// adb.exe takes over. Stop or an unplug ends it. With more than one lane (`PB_SYNC_LANES`),
    /// the files are shared out over that many sync connections, each on a thread of its own.
    pub(crate) fn pull(&self, serial: &str, remotes: &[&str], to: &Path) -> Vec<Option<Landed>> {
        let all = remotes.iter().enumerate();
        self.pull_all(serial, all.map(|(i, r)| (i, *r, None)).collect(), to)
    }

    /// [`Link::pull`] for `files`, each sealed as it arrives when its [`Listed::seal`] says how.
    /// adb.exe's own copies are plain all the same.
    pub(crate) fn pull_landed(
        &self,
        serial: &str,
        files: &[Listed<'_>],
        to: &Path,
    ) -> Vec<Option<Landed>> {
        self.pull_all(serial, files.iter().enumerate().map(asked).collect(), to)
    }

    fn pull_all(&self, serial: &str, all: Vec<Asked<'_>>, to: &Path) -> Vec<Option<Landed>> {
        let mut landed: Vec<Option<Landed>> = Vec::with_capacity(all.len());
        landed.resize_with(all.len(), || None);
        for (i, copy) in self.pull_some(serial, &all, all.len(), to) {
            if let Some(slot) = landed.get_mut(i) {
                *slot = copy;
            }
        }
        landed
    }

    /// Pulls `all`, some of a pull of `count` files, as [`Link::pull_landed`] says, and
    /// gives each one's copy with its place, in any order. One Stop or an unplug ended leaves
    /// out.
    fn pull_some(
        &self,
        serial: &str,
        all: &[Asked<'_>],
        count: usize,
        to: &Path,
    ) -> Vec<(usize, Option<Landed>)> {
        let lanes = self.lanes.min(all.len()).max(1);
        if lanes == 1 {
            self.pull_lane(serial, all, count, to)
        } else {
            // Each thread works for the same job, so it sees its Stop.
            let cancel = crate::job::Cancel::current();
            std::thread::scope(|s| {
                let lanes: Vec<_> = (0..lanes)
                    .map(|lane| {
                        let mine: Vec<Asked<'_>> =
                            all.iter().skip(lane).step_by(lanes).copied().collect();
                        let cancel = cancel.clone();
                        s.spawn(move || {
                            let _job = cancel.enter();
                            self.pull_lane(serial, &mine, count, to)
                        })
                    })
                    .collect();
                lanes
                    .into_iter()
                    .flat_map(|lane| lane.join().unwrap_or_else(|e| std::panic::resume_unwind(e)))
                    .collect()
            })
        }
    }

    /// [`Link::pull`] for files whose size and time the phone's listing gave. On a phone whose
    /// `tar` passes its test ([`Link::streams`]), asked before each `tar` line, the small files
    /// of each phone folder come in one `tar` stream (or a few, as long command lines need)
    /// instead of one request each, and are split into their files as they arrive: each written,
    /// hashed and timed as a copy is. A file the stream did not bring as listed (missing, cut
    /// short, another size or time, a link) is then copied alone, as [`Link::pull`] copies it.
    /// Big files, and every file on a phone whose `tar` is not to be trusted, are copied alone
    /// too; once a test says no, the rest of the pull is copied alone too.
    pub(crate) fn pull_listed(
        &self,
        serial: &str,
        files: &[Listed<'_>],
        to: &Path,
    ) -> Vec<Option<Landed>> {
        let count = files.len();
        let mut landed: Vec<Option<Landed>> = Vec::with_capacity(count);
        landed.resize_with(count, || None);
        let folders = stream_folders(files, to);
        if !folders.is_empty() {
            let mut go_on = self.go_on(serial);
            'folders: for (dir, all) in &folders {
                for part in stream_parts(dir, all, files) {
                    if !self.streams(serial) {
                        break 'folders;
                    }
                    let streamed = self.stream(serial, dir, part, files, count, to, &mut go_on);
                    for (i, copy) in streamed.copies {
                        if let Some(slot) = landed.get_mut(i) {
                            *slot = copy;
                        }
                    }
                    if streamed.halted {
                        return landed;
                    }
                }
            }
        }
        let rest: Vec<Asked<'_>> = files
            .iter()
            .enumerate()
            .filter(|(i, _)| landed.get(*i).is_some_and(Option::is_none))
            .map(asked)
            .collect();
        for (i, copy) in self.pull_some(serial, &rest, count, to) {
            if let Some(slot) = landed.get_mut(i) {
                *slot = copy;
            }
        }
        landed
    }

    /// One `tar` stream of the files `part` of `files` (one of `count`, in the phone folder
    /// `dir`) into `to`, split as it arrives (see [`tar::split`]). Gives each copy that came as
    /// listed, with its place; the others are for [`Link::pull_listed`] to copy alone. Never
    /// handed to adb.exe: copying each file alone is how a stream that failed is made good.
    #[allow(clippy::too_many_arguments)]
    fn stream(
        &self,
        serial: &str,
        dir: &str,
        part: &[usize],
        files: &[Listed<'_>],
        count: usize,
        to: &Path,
        go_on: &mut dyn FnMut() -> bool,
    ) -> Streamed {
        let started = Instant::now();
        let (wants, at) = tar_wants(part, files, count, to);
        let line = tar_line(dir, wants.iter().map(|w| String::from_utf8_lossy(&w.name)));
        let mut copies: Vec<Option<Landed>> = Vec::with_capacity(wants.len());
        copies.resize_with(wants.len(), || None);
        let mut halted = false;
        let ended = self
            .server
            .open(serial, &format!("exec:{line}"))
            .and_then(|socket| {
                socket.set_read_timeout(Some(LOOK))?;
                let mut patient = Patient {
                    socket,
                    go_on: &mut *go_on,
                    halted: false,
                };
                let split = tar::split(
                    io::BufReader::with_capacity(DATA_MAX, &mut patient),
                    &wants,
                    &mut copies,
                );
                halted = patient.halted;
                split.map_err(Miss::Failed)
            });
        let came = copies.iter().filter(|c| c.is_some()).count();
        let note = match &ended {
            _ if halted => "ended: stopped or the phone is gone".to_string(),
            Ok(()) => format!("{came} of {} files came as listed", wants.len()),
            Err(Miss::Failed(why)) => format!(
                "the stream failed ({why}) after {came} of {} files; the rest are copied alone",
                wants.len()
            ),
            Err(Miss::Halted) => "ended: stopped or the phone is gone".to_string(),
        };
        log_direct(&Line::Exec(&line).args(serial), None, &note, started);
        Streamed {
            copies: at.into_iter().zip(copies).collect(),
            halted: halted || matches!(ended, Err(Miss::Halted)),
        }
    }

    /// Pulls `files`, some of a pull of `count` files, one after another on one sync
    /// connection, as [`Link::pull_landed`] says. A file whose connection broke is tried once
    /// more, whole, on a new connection before adb.exe takes over.
    fn pull_lane(
        &self,
        serial: &str,
        files: &[Asked<'_>],
        count: usize,
        to: &Path,
    ) -> Vec<(usize, Option<Landed>)> {
        let mut conn = self.take_kept(serial);
        let mut go_on = self.go_on(serial);
        let mut landed = Vec::with_capacity(files.len());
        for &(i, remote, seal) in files {
            let started = Instant::now();
            let dest = destination(count, remote, to);
            let shown = dest.as_deref().unwrap_or(to).to_string_lossy();
            let args = words(&["-s", serial, "pull", "-a", remote, &shown]);
            let got = match &dest {
                Some(dest) => self.on_sync(&mut conn, serial, true, |sync| {
                    fetch_on(sync, remote, dest, seal, &mut go_on)
                }),
                None => Err(Miss::Failed(
                    "its name is not one a file here can have".into(),
                )),
            };
            match got {
                Ok(copy) => {
                    log_direct(&args, Some(0), "", started);
                    landed.push((i, Some(copy)));
                }
                Err(Miss::Halted) => {
                    log_direct(&args, None, "ended: stopped or the phone is gone", started);
                    break;
                }
                Err(miss) => {
                    self.hand_over(&args, &miss, started);
                    self.exe_run(&args, COPY);
                    landed.push((i, None));
                }
            }
        }
        self.keep(serial, conn);
        landed
    }

    /// A sync connection to `serial` kept from an earlier command of this job, if there is one.
    fn take_kept(&self, serial: &str) -> Option<SyncConn> {
        let mut kept = self.kept.lock().unwrap_or_else(|e| e.into_inner());
        let at = kept.iter().position(|(s, _)| s == serial)?;
        Some(kept.swap_remove(at).1)
    }

    /// Keeps `conn`, whose last request went well, for the job's next command.
    fn keep(&self, serial: &str, conn: Option<SyncConn>) {
        if let Some(conn) = conn {
            self.kept
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push((serial.to_string(), conn));
        }
    }

    /// Runs `job` on the sync connection `conn`, opened when there is none. A connection kept
    /// from before may have closed since, as when the server restarted: a failure on one with no
    /// answer from the phone is tried once more on a new connection. With `again_broke`, so is one
    /// whose connection broke at any point: `job` then starts again from nothing. One the phone
    /// answered (no such file, not a plain file) would fail the same way again, and is not; nor
    /// is one this computer could not write, so a full drive is not filled a second time. After
    /// Stop nothing is tried again. After any error `conn` is dropped: the phone ends sync mode
    /// after a failure.
    fn on_sync<T>(
        &self,
        conn: &mut Option<SyncConn>,
        serial: &str,
        again_broke: bool,
        mut job: impl FnMut(&mut SyncConn) -> Got<T>,
    ) -> Got<T> {
        let kept = conn.is_some();
        let sync = match conn {
            Some(sync) => sync,
            None => conn.insert(SyncConn::open(&self.server, serial)?),
        };
        let heard = sync.heard();
        let mut done = job(sync);
        let answered = conn.as_ref().is_some_and(|sync| sync.heard() > heard);
        let broke = conn.as_ref().is_some_and(SyncConn::broke);
        let try_again = (again_broke && broke) || (kept && !answered);
        if try_again && matches!(done, Err(Miss::Failed(_))) {
            *conn = None;
            if stopped() {
                return Err(Miss::Halted);
            }
            done = job(conn.insert(SyncConn::open(&self.server, serial)?));
        }
        if done.is_err() {
            *conn = None;
        }
        done
    }

    /// [`crate::phone::Device::install_streamed`], as `adb install-multiple` does it: one
    /// session (`install-create`), each installer streamed into it (`install-write`), then
    /// `install-commit`. Committed only once every installer was sent whole, the phone said it
    /// took it, and it matched its sum; anything else drops the session (`install-abandon`).
    /// Only for a phone with `cmd` (Android 7), reached the direct way.
    pub(crate) fn install(&self, serial: &str, pieces: &mut [Piece<'_>]) -> StreamedInstall {
        let total = pieces.iter().try_fold(0u64, |total, piece| {
            (piece.size <= MOST_PIECE).then(|| total.saturating_add(piece.size))
        });
        let Some(total) = total.filter(|_| self.takes_streams(serial)) else {
            return StreamedInstall::Without;
        };
        // Stop does not end this wait: a session made and not known of would be left open.
        let create = format!("install-create -S {total}");
        let Ok(said) = self.package(serial, &create, &mut || true, Some(AT_ONCE)) else {
            return StreamedInstall::Without;
        };
        let Some(session) = said.as_deref().and_then(session_in) else {
            return self.not_installed(serial, said.unwrap_or_default());
        };
        for (at, piece) in pieces.iter_mut().enumerate() {
            if let Err(end) = self.write_piece(serial, session, at, piece) {
                self.abandon(serial, session);
                return end;
            }
        }
        if stopped() {
            self.abandon(serial, session);
            return StreamedInstall::Halted;
        }
        // No time limit: the phone may wait for the user, or look the app over first. Once it
        // has the line, nothing else is sent: the session is the phone's to finish or drop.
        let commit = format!("install-commit {session}");
        let mut go_on = self.go_on(serial);
        match self.package(serial, &commit, &mut go_on, None) {
            Ok(Some(said)) if said_success(&said) => StreamedInstall::Done,
            Ok(Some(said)) => self.not_installed(serial, said),
            Ok(None) => StreamedInstall::Halted,
            Err(_) => {
                self.abandon(serial, session);
                self.not_installed(serial, String::new())
            }
        }
    }

    /// Installs one app from memory, as `adb install -r -g` does on a phone with `cmd`: one
    /// command, then its bytes, then the phone makes, commits or abandons the session itself.
    /// [`StreamedInstall::Without`] when the phone has no `cmd`, or the command's connection
    /// cannot be opened: nothing was sent then.
    pub(crate) fn install_from_memory(
        &self,
        serial: &str,
        options: &str,
        apk: &[u8],
    ) -> StreamedInstall {
        if !self.takes_streams(serial) {
            return StreamedInstall::Without;
        }
        let size = apk.len() as u64;
        let line = format!("cmd package install {options} -S {size}");
        let started = Instant::now();
        let Ok(mut socket) = self.server.open(serial, &format!("exec:{line}")) else {
            return StreamedInstall::Without;
        };
        let mut go_on = self.go_on(serial);
        let mut from = apk;
        let fed = feed(&mut socket, &mut from, size, &mut go_on);
        let said = answer_fed(&mut socket, &fed, &mut go_on);
        log_install(serial, &line, said.as_deref(), started);
        match fed {
            Fed::Halted => StreamedInstall::Halted,
            // A slice read for its own size cannot fail or run long.
            Fed::Unreadable | Fed::Longer => StreamedInstall::Damaged,
            Fed::Broken => self.not_installed(serial, said.unwrap_or_default()),
            Fed::Whole(_) => match said {
                Some(said) if said_success(&said) => StreamedInstall::Done,
                Some(said) => self.not_installed(serial, said),
                None => StreamedInstall::Halted,
            },
        }
    }

    /// True when the phone `serial` takes an installer as a stream, asked the direct way.
    fn takes_streams(&self, serial: &str) -> bool {
        self.server
            .features(serial)
            .is_ok_and(|all| all.iter().any(|f| f == "cmd"))
    }

    /// [`StreamedInstall::Halted`] when Stop or an unplug is why the phone did not install, or
    /// its refusal in the words it said.
    fn not_installed(&self, serial: &str, said: String) -> StreamedInstall {
        match stopped() || !self.connected(serial) {
            true => StreamedInstall::Halted,
            false => StreamedInstall::Refused(said),
        }
    }

    /// `cmd package <args>` on the phone, and what it printed: None when `go_on` or `limit`
    /// ended the wait for it. Err when the phone never took it.
    fn package(
        &self,
        serial: &str,
        args: &str,
        go_on: &mut dyn FnMut() -> bool,
        limit: Option<Duration>,
    ) -> Got<Option<String>> {
        let started = Instant::now();
        let line = format!("cmd package {args}");
        let mut socket = self.server.open(serial, &format!("exec:{line}"))?;
        let said = answer(&mut socket, go_on, limit);
        log_install(serial, &line, said.as_deref(), started);
        Ok(said)
    }

    /// Writes one installer into the session, and Err with how the install ends when it cannot
    /// be committed.
    fn write_piece(
        &self,
        serial: &str,
        session: u32,
        at: usize,
        piece: &mut Piece<'_>,
    ) -> Result<(), StreamedInstall> {
        let size = piece.size;
        let (mut from, listed) = (piece.open)().map_err(|_| StreamedInstall::Unreadable(at))?;
        let started = Instant::now();
        // A name of our own: the phone renames each piece by what is in it.
        let line = format!("cmd package install-write -S {size} {session} {at}.apk -");
        let Ok(mut socket) = self.server.open(serial, &format!("exec:{line}")) else {
            return Err(self.not_installed(serial, String::new()));
        };
        let mut go_on = self.go_on(serial);
        let fed = feed(&mut socket, &mut from, size, &mut go_on);
        let said = answer_fed(&mut socket, &fed, &mut go_on);
        log_install(serial, &line, said.as_deref(), started);
        match fed {
            Fed::Halted => Err(StreamedInstall::Halted),
            Fed::Unreadable => Err(StreamedInstall::Unreadable(at)),
            Fed::Longer => Err(StreamedInstall::Damaged),
            Fed::Broken => Err(self.not_installed(serial, said.unwrap_or_default())),
            Fed::Whole(own) => match said {
                None => Err(StreamedInstall::Halted),
                Some(_) if !listed.of(&own).eq_ignore_ascii_case(piece.sum) => {
                    Err(StreamedInstall::Damaged)
                }
                Some(said) if !wrote_whole(&said, size) => Err(self.not_installed(serial, said)),
                Some(_) => Ok(()),
            },
        }
    }

    /// Drops the session, so nothing of it stays on the phone. Sent after Stop too; on a phone
    /// that is gone it fails, and the phone drops the session by itself in time.
    fn abandon(&self, serial: &str, session: u32) {
        let args = format!("install-abandon {session}");
        let _ = self.package(serial, &args, &mut || true, Some(AT_ONCE));
    }

    /// `adb push`: copies each of `locals` to the phone path `to` (one file), or into the phone
    /// folder `to` (one ending in `/`, or several files) under its own name, with its time
    /// here. Stop or an unplug ends it.
    pub(crate) fn push(&self, serial: &str, locals: &[PathBuf], to: &str) {
        let mut conn = self.take_kept(serial);
        let mut go_on = self.go_on(serial);
        for local in locals {
            let started = Instant::now();
            let args = words(&["-s", serial, "push", &local.to_string_lossy(), to]);
            let sent = self.on_sync(&mut conn, serial, false, |sync| {
                send_on(sync, locals.len(), local, to, &mut go_on)
            });
            match sent {
                Ok(()) => log_direct(&args, Some(0), "", started),
                Err(Miss::Halted) => {
                    log_direct(&args, None, "ended: stopped or the phone is gone", started);
                    return;
                }
                Err(miss) => {
                    self.hand_over(&args, &miss, started);
                    self.exe_run(&args, COPY);
                }
            }
        }
        self.keep(serial, conn);
    }

    /// [`crate::phone::Device::send`]: each of `files` into the phone folder `dir` (ending in
    /// `/`) on the job's sync connection, read with its `open` as it goes. A file the direct way
    /// fails for is left to `push`; Stop or an unplug ends the copies.
    pub(crate) fn send(&self, serial: &str, files: &mut [Outgoing<'_>], dir: &str) -> Vec<Sent> {
        let mut conn = self.take_kept(serial);
        let mut go_on = self.go_on(serial);
        let mut sent = Vec::with_capacity(files.len());
        for file in files.iter_mut() {
            if sent.last() == Some(&Sent::Halted) {
                sent.push(Sent::Halted);
                continue;
            }
            let started = Instant::now();
            let target = format!("{dir}{}", file.name);
            let args = words(&["-s", serial, "push", file.name, &target]);
            let mtime = u32::try_from(file.mtime.max(0)).unwrap_or(u32::MAX);
            let done = self.on_sync(&mut conn, serial, false, |sync| {
                let mut from = (file.open)()?;
                sync.send(&target, PUSHED_MODE, mtime, &mut from, &mut go_on)
            });
            sent.push(match done {
                Ok(()) => {
                    log_direct(&args, Some(0), "", started);
                    Sent::Done
                }
                Err(Miss::Halted) => {
                    log_direct(&args, None, "ended: stopped or the phone is gone", started);
                    Sent::Halted
                }
                Err(Miss::Failed(why)) => {
                    let said = format!("the direct way failed ({why}); it goes by push");
                    log_direct(&args, None, &said, started);
                    Sent::Push
                }
            });
        }
        self.keep(serial, conn);
        sent
    }
}

/// The longest the phone may take to answer a step that does not wait for anyone.
const AT_ONCE: Duration = Duration::from_secs(60);

/// The largest installer streamed: Android 7's count of the bytes it took holds no more.
const MOST_PIECE: u64 = i32::MAX as u64;

/// The most of an install's answer kept, in bytes: a refusal is a few lines.
const MOST_SAID: usize = 64 * 1024;

/// How sending an installer's bytes ended.
enum Fed {
    /// All of them went, with the SHA-256 of what was sent.
    Whole(String),
    /// The file on this computer could not be read to its size.
    Unreadable,
    /// The file holds more than its size.
    Longer,
    /// The phone stopped taking them.
    Broken,
    /// Stop or an unplug.
    Halted,
}

/// Sends the `size` bytes of `from` to `to`, hashing them.
fn feed(
    to: &mut impl Write,
    from: &mut impl Read,
    size: u64,
    go_on: &mut dyn FnMut() -> bool,
) -> Fed {
    let mut sum = Sha256::new();
    let mut buf = vec![0; DATA_MAX];
    let mut left = size;
    loop {
        if !go_on() {
            return Fed::Halted;
        }
        // Once all went, one byte more is asked for: the file must end here.
        let most = usize::try_from(left).map_or(DATA_MAX, |left| left.clamp(1, DATA_MAX));
        let room = buf.get_mut(..most).unwrap_or_default();
        let read = match from.read(room) {
            Ok(n) => n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(_) => return Fed::Unreadable,
        };
        match (left, read) {
            (0, 0) => break,
            (0, _) => return Fed::Longer,
            (_, 0) => return Fed::Unreadable,
            _ => {}
        }
        let bytes = buf.get(..read).unwrap_or_default();
        if to.write_all(bytes).is_err() {
            return Fed::Broken;
        }
        sum.update(bytes);
        left = left.saturating_sub(read as u64);
    }
    Fed::Whole(sum.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// The phone's answer after an installer was fed: with no time limit once all bytes went, and
/// only [`AT_ONCE`] when the phone stopped taking them first (a phone that does often says why).
fn answer_fed(
    socket: &mut TcpStream,
    fed: &Fed,
    go_on: &mut dyn FnMut() -> bool,
) -> Option<String> {
    match fed {
        Fed::Whole(_) => answer(socket, go_on, None),
        Fed::Broken => answer(socket, go_on, Some(AT_ONCE)),
        _ => None,
    }
}

/// All the phone prints on `socket` until it closes it: None when `go_on` or `limit` ended the
/// wait first. A connection that broke gives what came before.
fn answer(
    socket: &mut TcpStream,
    go_on: &mut dyn FnMut() -> bool,
    limit: Option<Duration>,
) -> Option<String> {
    let started = Instant::now();
    let _ = socket.set_read_timeout(Some(LOOK));
    let mut said = Vec::new();
    let mut buf = [0; 4096];
    loop {
        if !go_on() || limit.is_some_and(|limit| started.elapsed() > limit) {
            return None;
        }
        match socket.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                let room = MOST_SAID.saturating_sub(said.len());
                said.extend_from_slice(buf.get(..n.min(room)).unwrap_or_default());
            }
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    Some(String::from_utf8_lossy(&said).into_owned())
}

/// The number of the session `install-create` made: digits only, from its line
/// `Success: created install session [1234]`.
fn session_in(said: &str) -> Option<u32> {
    let line = said.lines().next()?.trim_end();
    let (_, number) = line
        .strip_prefix("Success")?
        .strip_suffix(']')?
        .rsplit_once('[')?;
    number
        .bytes()
        .all(|b| b.is_ascii_digit())
        .then(|| number.parse().ok())?
}

/// The number of open install sessions in what `dumpsys package installs` printed: its lines
/// that start with `Session ` between `Active install sessions:` and the next line ending in
/// `install sessions:`. Android 6 ends shell lines with `\r\n`, so every line is trimmed.
#[cfg(test)]
fn active_sessions(said: &str) -> usize {
    let mut active = false;
    let mut count = 0;
    for line in said.lines() {
        let line = line.trim();
        if active {
            if line.ends_with("install sessions:") {
                break;
            }
            if line.starts_with("Session ") {
                count += 1;
            }
        } else if line == "Active install sessions:" {
            active = true;
        }
    }
    count
}

/// True when `install-write` said it took all `size` bytes.
fn wrote_whole(said: &str, size: u64) -> bool {
    said.lines()
        .next()
        .and_then(|line| line.trim_end().strip_prefix("Success: streamed "))
        .is_some_and(|rest| rest == format!("{size} bytes"))
}

/// One step of a streamed install in the debug log.
fn log_install(serial: &str, line: &str, said: Option<&str>, started: Instant) {
    let args = words(&["-s", serial, "exec-out", line]);
    let note = match said {
        Some(said) => said.trim(),
        None => "no answer",
    };
    log_direct(&args, None, note, started);
}

/// The files of `files` (all bound for the folder `to`) a stream may carry, by their phone
/// folder: small, with a name that is a file name here and that `tar` cannot take for one of
/// its options, in a folder with enough of them to be worth a stream of its own.
fn stream_folders<'a>(files: &[Listed<'a>], to: &Path) -> BTreeMap<&'a str, Vec<usize>> {
    let count = files.len();
    let mut folders: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (i, file) in files.iter().enumerate() {
        if let Some((dir, name)) = file.remote.rsplit_once('/')
            && file.size <= STREAM_MOST
            && !dir.is_empty()
            && !name.starts_with('-')
            && destination(count, file.remote, to).is_some()
        {
            folders.entry(dir).or_default().push(i);
        }
    }
    // Each folder is a stream of its own, so one with fewer small files than a stream is
    // worth has them copied alone.
    folders.retain(|_, all| all.len() >= STREAM_LEAST);
    folders
}

/// What a stream of the files `part` of `files` (one of `count`) asks for, each with where its
/// copy goes in `to`, and each one's place in `files`.
fn tar_wants<'a>(
    part: &[usize],
    files: &[Listed<'a>],
    count: usize,
    to: &Path,
) -> (Vec<tar::Want<'a>>, Vec<usize>) {
    let mut wants = Vec::with_capacity(part.len());
    let mut at = Vec::with_capacity(part.len());
    for &i in part {
        let Some(file) = files.get(i) else { continue };
        let (Some(dest), Some((_, name))) = (
            destination(count, file.remote, to),
            file.remote.rsplit_once('/'),
        ) else {
            continue;
        };
        wants.push(tar::Want {
            name: name.as_bytes().to_vec(),
            size: file.size,
            mtime: file.mtime,
            dest,
            seal: file.seal,
        });
        at.push(i);
    }
    (wants, at)
}

/// Gives what a phone's `tar` sends for some names of a phone folder, or None.
type OpenTar<'a> = dyn FnMut(&str, &[&str]) -> Option<Box<dyn Read>> + 'a;

/// For made-up phones in tests: the streams of [`Link::pull_listed`], with `open` standing in
/// for the phone's `tar`. It is given a phone folder and the names asked for, and gives what
/// `tar` would send, or None for a stream that could not start. The same files go in the same
/// streams, and each is split, checked against the listing and landed by the same code as on a
/// phone. Gives each file's copy, in order; None for one the caller is to copy alone.
#[doc(hidden)]
pub fn pull_listed_by_streams(
    files: &[Listed<'_>],
    to: &Path,
    open: &mut OpenTar<'_>,
) -> Vec<Option<Landed>> {
    let count = files.len();
    let mut landed: Vec<Option<Landed>> = Vec::with_capacity(count);
    landed.resize_with(count, || None);
    for (dir, all) in &stream_folders(files, to) {
        for part in stream_parts(dir, all, files) {
            let (wants, at) = tar_wants(part, files, count, to);
            let names: Vec<String> = wants
                .iter()
                .map(|w| String::from_utf8_lossy(&w.name).into_owned())
                .collect();
            let names: Vec<&str> = names.iter().map(String::as_str).collect();
            let Some(stream) = open(dir, &names) else {
                continue;
            };
            let mut copies: Vec<Option<Landed>> = Vec::with_capacity(wants.len());
            copies.resize_with(wants.len(), || None);
            // A stream that breaks keeps what came whole before the break, as on a phone.
            let _ = tar::split(stream, &wants, &mut copies);
            for (i, copy) in at.into_iter().zip(copies) {
                if let Some(slot) = landed.get_mut(i) {
                    *slot = copy;
                }
            }
        }
    }
    landed
}

/// What one `tar` stream brought: each copy with its place in the pull, and whether Stop or an
/// unplug ended it.
struct Streamed {
    copies: Vec<(usize, Option<Landed>)>,
    halted: bool,
}

/// The largest file a `tar` stream carries. A request costs a round trip over the cable, a few
/// milliseconds on USB: worth saving while a file takes about as long to send, as files under a
/// few hundred kilobytes do at USB 2's 30 to 40 MB/s, and worth little past that. A stream that
/// breaks costs the files after the break a second copy, so it carries only files that cost
/// little to send again. A run on a real phone (checklist) is where this is tuned.
pub(crate) const STREAM_MOST: u64 = 256 * 1024;

/// The fewest small files of one phone folder worth a stream: starting `tar` on an old phone costs
/// about as much as a few requests, and each folder starts its own.
pub(crate) const STREAM_LEAST: usize = 4;

/// The `tar` line that sends the files `names` of the phone folder `dir`, its error output
/// thrown away as it would come in the stream.
fn tar_line<S: AsRef<str>>(dir: &str, names: impl Iterator<Item = S>) -> String {
    let mut line = format!("tar -cf - -C {}", sh_quote(dir));
    for name in names {
        line.push(' ');
        line += &sh_quote(name.as_ref());
    }
    line + " 2>/dev/null"
}

/// The files `all` of `files`, all in the phone folder `dir`, cut into parts whose `tar` line
/// fits in [`LINE`] bytes (Android 6 refuses longer ones). A part holds at least one file.
fn stream_parts<'a>(dir: &str, all: &'a [usize], files: &[Listed<'_>]) -> Vec<&'a [usize]> {
    let head = tar_line::<&str>(dir, std::iter::empty()).len();
    let mut parts = Vec::new();
    let (mut first, mut len) = (0usize, head);
    for (at, &i) in all.iter().enumerate() {
        let name = files
            .get(i)
            .and_then(|f| f.remote.rsplit_once('/'))
            .map_or("", |(_, n)| n);
        let add = sh_quote(name).len().saturating_add(1);
        if at > first && len.saturating_add(add) > LINE {
            parts.extend(all.get(first..at));
            (first, len) = (at, head);
        }
        len = len.saturating_add(add);
    }
    parts.extend(all.get(first..).filter(|rest| !rest.is_empty()));
    parts
}

/// A `tar` stream's connection, read as the phone sends it: `go_on` is asked before each read
/// and while the phone is silent, and false ends the read with `halted` set.
struct Patient<'a> {
    socket: std::net::TcpStream,
    go_on: &'a mut dyn FnMut() -> bool,
    halted: bool,
}

impl Read for Patient<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            if !(self.go_on)() {
                self.halted = true;
                return Err(io::Error::other("stopped or the phone is gone"));
            }
            match self.socket.read(buf) {
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                done => return done,
            }
        }
    }
}

/// A file of a pull: its place in the whole pull, its path on the phone, and how it is sealed as
/// it arrives, if it is.
type Asked<'a> = (usize, &'a str, Option<Seal<'a>>);

fn asked<'a>((i, file): (usize, &Listed<'a>)) -> Asked<'a> {
    (i, file.remote, file.seal)
}

/// Copies the phone file `remote` to `dest` on `sync`, sealed on the way when `seal` says how,
/// hashing its bytes as they are written. On any error nothing is left at `dest`.
fn fetch_on(
    sync: &mut SyncConn,
    remote: &str,
    dest: &Path,
    seal: Option<Seal<'_>>,
    go_on: &mut dyn FnMut() -> bool,
) -> Got<Landed> {
    land(dest, seal, |copy| {
        sync.recv(remote, copy, go_on).map(|stat| stat.mtime)
    })
}

/// Lands one file at `dest`: `receive` writes its bytes and gives its time on the phone once
/// the phone said it sent all of them. Only then does a sealed copy get its end.
fn land(
    dest: &Path,
    seal: Option<Seal<'_>>,
    receive: impl FnOnce(&mut dyn Write) -> Got<u32>,
) -> Got<Landed> {
    let file = crate::disk::create_copy(dest)?;
    let write = || {
        let mut copy = Incoming::new(file, seal, false)?;
        let mtime = receive(&mut copy)?;
        let (file, sums) = copy.finish()?;
        file.set_modified(UNIX_EPOCH + Duration::from_secs(mtime.into()))?;
        Ok(Landed {
            file,
            sum: sums.sum,
            sealed: seal.is_some(),
        })
    };
    let got = write();
    if got.is_err() {
        let _ = fs::remove_file(dest);
    }
    got
}

/// For made-up phones in tests: a file of `bytes` changed at `mtime`, copied alone to `dest` and
/// landed by the same code as one the adb server sends. None when it could not be written.
#[doc(hidden)]
pub fn pull_alone(bytes: &[u8], mtime: u32, dest: &Path, seal: Option<Seal<'_>>) -> Option<Landed> {
    land(dest, seal, |copy| {
        copy.write_all(bytes)?;
        Ok(mtime)
    })
    .ok()
}

/// Copies `local`, one of `count`, to `to` on the phone on `sync`, as [`Link::push`] says.
fn send_on(
    sync: &mut SyncConn,
    count: usize,
    local: &Path,
    to: &str,
    go_on: &mut dyn FnMut() -> bool,
) -> Got<()> {
    let name = local
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| Miss::Failed("its name is not text".into()))?;
    // As adb.exe decides: into the folder `to` when it is one.
    let target = if to.ends_with('/') {
        format!("{to}{name}")
    } else if count > 1 || sync.stat(to, go_on)?.is_dir() {
        format!("{to}/{name}")
    } else {
        to.to_string()
    };
    let mut file = fs::File::open(local)?;
    let mtime = file
        .metadata()?
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| u32::try_from(d.as_secs()).unwrap_or(u32::MAX));
    sync.send(&target, PUSHED_MODE, mtime, &mut file, go_on)
}

/// Where `adb pull` puts the phone file `remote`, one of `count`: at `to` when it is the only
/// one and `to` is not a folder, else in the folder `to` under its own name. None when that
/// name cannot be a file name here.
fn destination(count: usize, remote: &str, to: &Path) -> Option<PathBuf> {
    if count == 1 && !to.is_dir() {
        return Some(to.to_path_buf());
    }
    let name = remote.rsplit('/').next()?;
    BackupRel::new(name).map(|name| to.at(&name))
}

/// The most the test of a phone's `tar` may send: its archive is a few kilobytes.
const PROBE_MOST: usize = 64 * 1024;

/// How long the test of a phone's `tar` may take: it makes four tiny files and archives them.
const PROBE_WITHIN: Duration = Duration::from_secs(15);

/// The most sync connections one pull may use at once.
const MOST_LANES: usize = 4;

/// The lanes `PB_SYNC_LANES` asks for: a number from 1 to [`MOST_LANES`], else 1.
fn lanes_from(asked: Option<&str>) -> usize {
    asked
        .and_then(|a| a.trim().parse().ok())
        .filter(|n| (1..=MOST_LANES).contains(n))
        .unwrap_or(1)
}

/// What the log says of how a direct command ended.
fn said(end: End) -> String {
    match end {
        End::Done => String::new(),
        other => format!("ended: {other:?}"),
    }
}

/// The time `t` as whole seconds since 1970, for tests.
#[cfg(test)]
fn secs(t: std::time::SystemTime) -> u64 {
    t.duration_since(UNIX_EPOCH).unwrap().as_secs()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::phone::adb::{TEXT, adb_started};
    use crate::phone::wire::fake::{FakeServer, Fault, Pm, SERIAL, TIME};
    use crate::store::StoredFile;

    /// A stand-in for adb.exe that answers as the fake server's phone would: it copies the
    /// file a pull names from that phone and prints what the phone prints for a shell line.
    pub(crate) fn exe_for(fake: &FakeServer) -> Arc<FakeExe> {
        let phone = fake.phone.clone();
        Arc::new(move |args: &[String]| {
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            match args.as_slice() {
                ["-s", _, "pull", "-a", remote, to] => {
                    if let Some((bytes, _)) = phone.files.lock().unwrap().get(*remote) {
                        fs::write(to, bytes).unwrap();
                    }
                    Vec::new()
                }
                ["-s", _, "shell" | "exec-out", line] => (phone.shell)(line, &phone),
                ["-s", _, "get-state"] => b"device\n".to_vec(),
                _ => Vec::new(),
            }
        })
    }

    fn link(fake: &FakeServer) -> Link {
        Link::faked(fake.server(), exe_for(fake))
    }

    /// Installs `files` the streamed way, each listed by the sum of the bytes it holds, except
    /// that `listed` stands in for the sum of the file at that place.
    fn install_of(link: &Link, files: &[&[u8]], listed: Option<usize>) -> StreamedInstall {
        let dir = tempfile::tempdir().unwrap();
        let paths: Vec<PathBuf> = (0..files.len())
            .map(|i| dir.path().join(format!("{i}.apk")))
            .collect();
        let sums: Vec<String> = paths
            .iter()
            .zip(files)
            .enumerate()
            .map(|(i, (path, bytes))| {
                fs::write(path, bytes).unwrap();
                match listed == Some(i) {
                    true => "00".repeat(32),
                    false => crate::backup::sha256(path).unwrap(),
                }
            })
            .collect();
        let mut pieces: Vec<Piece> = paths
            .iter()
            .zip(files)
            .zip(&sums)
            .map(|((path, bytes), sum)| Piece {
                size: bytes.len() as u64,
                sum,
                open: Box::new(move || StoredFile::at(path).open_listed()),
            })
            .collect();
        link.install(SERIAL, &mut pieces)
    }

    /// A fake server whose package manager does as `pm` says.
    fn with_pm(pm: Pm) -> FakeServer {
        let fake = FakeServer::start(&[], true);
        fake.packages.lock().unwrap().pm = pm;
        fake
    }

    fn asked(fake: &FakeServer) -> Vec<String> {
        fake.packages.lock().unwrap().asked.clone()
    }

    /// The bytes of two installers, the first longer than one chunk, with every byte value.
    fn two() -> (Vec<u8>, Vec<u8>) {
        (
            (0..=255u8).cycle().take(200_000).collect(),
            b"split\r\n\0".to_vec(),
        )
    }

    #[test]
    fn a_streamed_install_puts_every_piece_byte_for_byte_in_one_session() {
        let fake = with_pm(Pm::Good);
        let (base, split) = two();

        let done = install_of(&link(&fake), &[&base, &split], None);

        assert_eq!(done, StreamedInstall::Done);
        assert_eq!(
            asked(&fake),
            [
                "install-create -S 200008",
                "install-write -S 200000 1234 0.apk -",
                "install-write -S 8 1234 1.apk -",
                "install-commit 1234",
            ]
        );
        assert_eq!(fake.packages.lock().unwrap().installed, [[base, split]]);
    }

    #[test]
    fn a_refusal_at_any_step_reaches_the_caller_and_leaves_no_session() {
        for (pm, words, abandoned) in [
            (Pm::RefuseCreate, "USER_RESTRICTED", false),
            (Pm::NoSession, "created install session []", false),
            (Pm::RefuseWrite, "INSUFFICIENT_STORAGE", true),
            (Pm::ShortCount, "streamed 3 bytes", true),
            (Pm::RefuseCommit, "OLDER_SDK", false),
            (Pm::AbandonFails, "INSUFFICIENT_STORAGE", true),
        ] {
            let fake = with_pm(pm);

            let done = install_of(&link(&fake), &[b"base"], None);

            let StreamedInstall::Refused(said) = done else {
                panic!("{pm:?}: {done:?}");
            };
            assert!(said.contains(words), "{pm:?}: {said}");
            let asked = asked(&fake);
            let commits = asked.iter().filter(|l| l.starts_with("install-commit"));
            let commit = pm == Pm::RefuseCommit;
            assert_eq!(commits.count(), usize::from(commit), "{pm:?}: {asked:?}");
            assert_eq!(
                asked.last().unwrap() == "install-abandon 1234",
                abandoned,
                "{pm:?}: {asked:?}"
            );
            assert!(fake.packages.lock().unwrap().installed.is_empty());
        }
    }

    #[test]
    fn a_connection_that_breaks_in_the_middle_of_a_piece_abandons_the_session() {
        let fake = with_pm(Pm::BreakMidFile);
        let (base, split) = two();

        let done = install_of(&link(&fake), &[&base, &split], None);

        assert!(matches!(done, StreamedInstall::Refused(_)), "{done:?}");
        assert_eq!(asked(&fake).last().unwrap(), "install-abandon 1234");
        assert!(!fake.packages.lock().unwrap().open);
    }

    #[test]
    fn an_installer_that_does_not_match_its_sum_is_never_committed() {
        let fake = with_pm(Pm::Good);

        let done = install_of(&link(&fake), &[b"base", b"split"], Some(1));

        assert_eq!(done, StreamedInstall::Damaged);
        assert_eq!(asked(&fake).last().unwrap(), "install-abandon 1234");
        assert!(fake.packages.lock().unwrap().installed.is_empty());
    }

    #[test]
    fn a_piece_that_does_not_open_or_is_cut_short_abandons_the_session() {
        for (size, there) in [(4, false), (9, true), (2, true)] {
            let fake = with_pm(Pm::Good);
            let dir = tempfile::tempdir().unwrap();
            let base = dir.path().join("base.apk");
            fs::write(&base, "base").unwrap();
            let sum = crate::backup::sha256(&base).unwrap();
            let split = match there {
                true => base.clone(),
                false => dir.path().join("gone.apk"),
            };
            let piece = |path: PathBuf, size| Piece {
                size,
                sum: &sum,
                open: Box::new(move || StoredFile::at(&path).open_listed()),
            };

            let done = link(&fake).install(SERIAL, &mut [piece(base, 4), piece(split, size)]);

            // A file longer than its size says is damaged; a shorter one cannot be read whole.
            let expected = match size {
                2 => StreamedInstall::Damaged,
                _ => StreamedInstall::Unreadable(1),
            };
            assert_eq!(done, expected);
            assert_eq!(asked(&fake).last().unwrap(), "install-abandon 1234");
            assert!(fake.packages.lock().unwrap().installed.is_empty());
        }
    }

    #[test]
    fn stop_while_a_piece_is_sent_abandons_the_session() {
        let fake = with_pm(Pm::Good);
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("base.apk");
        fs::write(&base, two().0).unwrap();
        let sum = crate::backup::sha256(&base).unwrap();
        let job = crate::job::Cancel::new();
        let _entered = job.enter();
        let mut pieces = [Piece {
            size: 200_000,
            sum: &sum,
            open: Box::new(|| {
                job.stop();
                StoredFile::at(&base).open_listed()
            }),
        }];

        let done = link(&fake).install(SERIAL, &mut pieces);

        assert_eq!(done, StreamedInstall::Halted);
        assert_eq!(asked(&fake).last().unwrap(), "install-abandon 1234");
        assert!(fake.packages.lock().unwrap().installed.is_empty());
    }

    #[test]
    fn an_install_the_phone_says_nothing_about_counts_as_refused_and_is_not_sent_again() {
        let fake = with_pm(Pm::SilentCommit);

        let done = install_of(&link(&fake), &[b"base"], None);

        assert_eq!(done, StreamedInstall::Refused(String::new()));
        assert_eq!(asked(&fake).last().unwrap(), "install-commit 1234");
    }

    #[test]
    fn stop_while_the_phone_waits_ends_the_install_and_sends_nothing_more() {
        let fake = with_pm(Pm::CommitWaits);
        let job = crate::job::Cancel::new();
        fake.packages.lock().unwrap().job = job.clone();
        let _entered = job.enter();

        let done = install_of(&link(&fake), &[b"base"], None);

        assert_eq!(done, StreamedInstall::Halted);
        assert_eq!(asked(&fake).last().unwrap(), "install-commit 1234");
    }

    #[test]
    fn an_unplug_in_the_middle_of_a_piece_halts_the_install() {
        let fake = with_pm(Pm::Unplugged);

        let done = install_of(&link(&fake), &[&two().0], None);

        assert_eq!(done, StreamedInstall::Halted);
        assert!(fake.packages.lock().unwrap().installed.is_empty());
    }

    #[test]
    fn a_phone_or_a_way_without_streaming_is_sent_nothing() {
        let old = with_pm(Pm::NoCmd);
        let gone = FakeServer::start(&[], true);
        gone.fail_with(Fault::Hangs);
        for fake in [&old, &gone] {
            let done = install_of(&link(fake), &[b"base"], None);

            assert_eq!(done, StreamedInstall::Without);
            assert!(asked(fake).is_empty());
        }
    }

    #[test]
    fn an_install_from_memory_sends_the_bytes_whole_in_one_command() {
        let fake = with_pm(Pm::Good);
        let apk = two().0;

        let done = link(&fake).install_from_memory(SERIAL, "-r -g", &apk);

        assert_eq!(done, StreamedInstall::Done);
        assert_eq!(asked(&fake), [format!("install -r -g -S {}", apk.len())]);
        assert_eq!(
            fake.packages.lock().unwrap().installed,
            vec![vec![apk.clone()]]
        );
    }

    #[test]
    fn a_refusal_of_an_install_from_memory_gives_the_phones_words() {
        let fake = with_pm(Pm::RefuseCommit);

        let done = link(&fake).install_from_memory(SERIAL, "-r -g", b"base");

        let StreamedInstall::Refused(said) = done else {
            panic!("{done:?}");
        };
        assert_eq!(said.trim(), "Failure [INSTALL_FAILED_USER_RESTRICTED]");
        assert_eq!(asked(&fake), ["install -r -g -S 4"]);
        assert!(fake.packages.lock().unwrap().installed.is_empty());
    }

    #[test]
    fn stop_while_an_install_from_memory_waits_for_the_user_gives_halted() {
        let fake = with_pm(Pm::CommitWaits);
        let job = crate::job::Cancel::new();
        fake.packages.lock().unwrap().job = job.clone();
        let _entered = job.enter();

        let done = link(&fake).install_from_memory(SERIAL, "-r -g", b"base");

        assert_eq!(done, StreamedInstall::Halted);
        assert_eq!(asked(&fake), ["install -r -g -S 4"]);
        assert!(fake.packages.lock().unwrap().installed.is_empty());
    }

    #[test]
    fn an_unplug_during_an_install_from_memory_gives_halted() {
        let fake = with_pm(Pm::Unplugged);
        let apk = two().0;

        let done = link(&fake).install_from_memory(SERIAL, "-r -g", &apk);

        assert_eq!(done, StreamedInstall::Halted);
        assert!(fake.packages.lock().unwrap().installed.is_empty());
    }

    #[test]
    fn a_phone_without_cmd_is_sent_nothing_for_an_install_from_memory() {
        let fake = with_pm(Pm::NoCmd);

        let done = link(&fake).install_from_memory(SERIAL, "-r -g", b"base");

        assert_eq!(done, StreamedInstall::Without);
        assert!(asked(&fake).is_empty());
        assert!(fake.packages.lock().unwrap().installed.is_empty());
    }

    #[test]
    fn only_the_sessions_of_the_active_install_list_are_counted() {
        let said = "Active install sessions:\r\n  Session 1234: base.apk\r\n\
                    Historical install sessions:\r\n  Session 5678: old.apk\r\n\
                    \x20 Session 9012: older.apk\r\n";

        assert_eq!(active_sessions(said), 1);
    }

    #[test]
    fn a_shell_line_goes_the_direct_way_and_gives_standard_output_only() {
        for v2 in [true, false] {
            let fake = FakeServer::start(&[], v2);
            let link = link(&fake);

            let out = link.run(SERIAL, Line::Shell("echo hi; echo end"), TEXT);

            assert_eq!(String::from_utf8(out).unwrap(), "hi\nend\n");
            assert_eq!(link.took_over(), 0);
            assert!(link.connected(SERIAL));
            assert_eq!(*fake.lines.lock().unwrap(), ["echo hi; echo end"]);
        }
    }

    #[test]
    fn a_shell_line_the_direct_way_tells_how_many_lines_came() {
        for v2 in [true, false] {
            let fake = FakeServer::start(&[], v2);
            let link = link(&fake);
            let told = std::cell::Cell::new(0);

            link.run_counted(SERIAL, Line::Shell("echo hi; echo end"), TEXT, &|n| {
                told.set(n)
            });

            assert_eq!(told.get(), 2);
        }
    }

    #[test]
    fn a_failure_before_the_phone_takes_a_line_hands_it_to_adb_exe() {
        for fault in [Fault::Nonsense, Fault::Hangs, Fault::Old] {
            let fake = FakeServer::start(&[], true);
            fake.fail_with(fault);
            let link = link(&fake);

            let out = link.run(SERIAL, Line::Shell("echo hi"), TEXT);
            let quick = link.quick(SERIAL, Line::Shell("echo hi"), QUICK, MAX_QUICK_OUTPUT);

            assert_eq!(out, b"hi\n", "{fault:?}");
            assert_eq!(quick.unwrap(), b"hi\n", "{fault:?}");
            assert_eq!(link.took_over(), 2, "{fault:?}");
        }
    }

    #[test]
    fn a_line_the_phone_took_is_never_sent_again() {
        for fault in [Fault::CutShell, Fault::BadPacket] {
            let fake = FakeServer::start(&[], true);
            fake.fail_with(fault);
            let link = link(&fake);

            let out = link.run(SERIAL, Line::Shell("echo 0123456789"), TEXT);

            assert!(out.len() < 11, "{fault:?}: {out:?}");
            assert_eq!(link.took_over(), 0, "{fault:?}");
            assert_eq!(fake.lines.lock().unwrap().len(), 1, "{fault:?}");
        }
    }

    #[test]
    fn a_quick_answer_cut_off_before_its_end_is_an_error() {
        for fault in [Fault::CutShell, Fault::BadPacket] {
            let fake = FakeServer::start(&[], true);
            fake.fail_with(fault);
            let link = link(&fake);

            let quick = link.quick(
                SERIAL,
                Line::Shell("echo 0123456789"),
                QUICK,
                MAX_QUICK_OUTPUT,
            );

            assert!(quick.is_err(), "{fault:?}: {quick:?}");
            assert_eq!(link.took_over(), 0, "{fault:?}");
        }
    }

    #[test]
    fn a_server_that_is_not_running_hands_every_command_to_adb_exe() {
        let addr = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        let fake = FakeServer::start(&[("/sdcard/a.jpg", b"abc")], true);
        let link = Link::faked(Server::at(addr), exe_for(&fake));
        let dir = tempfile::tempdir().unwrap();

        assert_eq!(link.run(SERIAL, Line::Shell("echo hi"), TEXT), b"hi\n");
        assert!(link.connected(SERIAL));
        link.pull(SERIAL, &["/sdcard/a.jpg"], &dir.path().join("a.jpg"));

        assert_eq!(fs::read(dir.path().join("a.jpg")).unwrap(), b"abc");
        assert_eq!(link.took_over(), 3);
    }

    #[test]
    fn a_pull_brings_each_file_whole_with_its_phone_time() {
        let fake = FakeServer::start(
            &[
                ("/sdcard/DCIM/a.jpg", b"aaaa"),
                ("/sdcard/DCIM/b.jpg", &[7; 70_000]),
            ],
            true,
        );
        let link = link(&fake);
        let dir = tempfile::tempdir().unwrap();

        link.pull(
            SERIAL,
            &["/sdcard/DCIM/a.jpg", "/sdcard/DCIM/b.jpg"],
            dir.path(),
        );

        for (name, bytes) in [("a.jpg", &b"aaaa"[..]), ("b.jpg", &[7; 70_000])] {
            let at = dir.path().join(name);
            assert_eq!(fs::read(&at).unwrap(), bytes);
            let time = fs::metadata(&at).unwrap().modified().unwrap();
            assert_eq!(secs(time), u64::from(TIME));
        }
        assert_eq!(link.took_over(), 0);
        assert_eq!(adb_started(SERIAL), 0);
    }

    #[test]
    fn every_failure_in_a_pull_ends_with_adb_exe_or_no_file_never_a_wrong_one() {
        let data: Vec<u8> = (0..100_000u32).map(|i| (i % 253) as u8).collect();
        for fault in [
            Fault::Nonsense,
            Fault::Hangs,
            Fault::CutMidFile,
            Fault::LongChunk,
            Fault::SyncFail,
        ] {
            let fake = FakeServer::start(&[("/sdcard/a.bin", &data)], true);
            fake.fail_with(fault);
            let dir = tempfile::tempdir().unwrap();
            let to = dir.path().join("a.bin");

            // With adb.exe there, it brings the file.
            let link = link(&fake);
            link.pull(SERIAL, &["/sdcard/a.bin"], &to);
            assert_eq!(fs::read(&to).unwrap(), data, "{fault:?}");
            assert_eq!(link.took_over(), 1, "{fault:?}");

            // Without it, nothing is left, not even part of the file.
            fs::remove_file(&to).unwrap();
            let none = Link::faked(fake.server(), Arc::new(|_: &[String]| Vec::new()));
            none.pull(SERIAL, &["/sdcard/a.bin"], &to);
            assert!(!to.exists(), "{fault:?}");
        }
    }

    #[test]
    fn a_pull_cut_mid_file_once_is_tried_again_whole() {
        let data: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();
        let fake = FakeServer::start(&[("/sdcard/a.bin", &data)], true);
        fake.fail_with(Fault::CutMidFileOnce);
        let link = link(&fake);
        let dir = tempfile::tempdir().unwrap();
        let to = dir.path().join("a.bin");

        let landed = link.pull(SERIAL, &["/sdcard/a.bin"], &to);

        assert_eq!(fs::read(&to).unwrap(), data);
        let copy = landed[0].as_ref().unwrap();
        assert_eq!(copy.sum, crate::backup::sha256(&to).unwrap());
        assert_eq!(link.took_over(), 0);
        assert_eq!(fake.recvs.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn a_sealed_pull_cut_mid_file_once_is_tried_again_whole() {
        let data: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();
        let fake = FakeServer::start(&[("/sdcard/a.bin", &data)], true);
        fake.fail_with(Fault::CutMidFileOnce);
        let link = link(&fake);
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("encryption.json"), b"{}").unwrap();
        let at = dir.path().join("a.bin.pbenc");
        let key = crate::password::crypt::Key::random();
        let listed = [Listed {
            remote: "/sdcard/a.bin",
            size: data.len() as u64,
            mtime: TIME.into(),
            seal: Some((&key, &at)),
        }];

        let landed = link.pull_landed(SERIAL, &listed, &at);

        let copy = landed[0].as_ref().unwrap();
        assert!(copy.sealed);
        let stored = fs::read(&at).unwrap();
        assert_eq!(copy.sum, crate::backup::sha256(&at).unwrap());
        assert_eq!(*crate::store::open_bytes(&key, &at, &stored).unwrap(), data);
        assert_eq!(link.took_over(), 0);
        assert_eq!(fake.recvs.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn a_pull_cut_mid_file_once_on_its_second_file_brings_all_three_and_keeps_the_new_connection() {
        let files = [
            ("/sdcard/a.bin", vec![1u8; 100_000]),
            ("/sdcard/b.bin", vec![2u8; 100_000]),
            ("/sdcard/c.bin", vec![3u8; 100_000]),
        ];
        let on_phone: Vec<(&str, &[u8])> = files.iter().map(|(p, b)| (*p, b.as_slice())).collect();
        let fake = FakeServer::start(&on_phone, true);
        fake.fail_with(Fault::CutMidFileSecondOnce);
        let link = link(&fake);
        let dir = tempfile::tempdir().unwrap();
        let remotes: Vec<&str> = files.iter().map(|(p, _)| *p).collect();

        let landed = link.pull(SERIAL, &remotes, dir.path());

        for ((remote, bytes), copy) in files.iter().zip(&landed) {
            let at = dir.path().join(remote.rsplit_once('/').unwrap().1);
            assert_eq!(fs::read(&at).unwrap(), *bytes);
            assert_eq!(
                copy.as_ref().unwrap().sum,
                crate::backup::sha256(&at).unwrap()
            );
        }
        assert_eq!(link.took_over(), 0);
        assert_eq!(fake.recvs.load(Ordering::Relaxed), 4);
        assert_eq!(fake.syncs.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn a_pull_cut_every_time_is_tried_once_more_then_adb_exe_brings_it_or_leaves_nothing() {
        let data: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();
        let fake = FakeServer::start(&[("/sdcard/a.bin", &data)], true);
        fake.fail_with(Fault::CutMidFile);
        let link = link(&fake);
        let dir = tempfile::tempdir().unwrap();
        let to = dir.path().join("a.bin");

        link.pull(SERIAL, &["/sdcard/a.bin"], &to);

        assert_eq!(fs::read(&to).unwrap(), data);
        assert_eq!(link.took_over(), 1);
        assert_eq!(fake.recvs.load(Ordering::Relaxed), 2);

        fs::remove_file(&to).unwrap();
        let none = Link::faked(fake.server(), Arc::new(|_: &[String]| Vec::new()));
        none.pull(SERIAL, &["/sdcard/a.bin"], &to);
        assert!(!to.exists());
    }

    #[test]
    fn a_pull_the_phone_refuses_or_answers_with_a_bad_chunk_is_not_tried_again() {
        let data = b"whole";
        for fault in [Fault::SyncFail, Fault::LongChunk] {
            let fake = FakeServer::start(&[("/sdcard/a.bin", data)], true);
            fake.fail_with(fault);
            let link = link(&fake);
            let dir = tempfile::tempdir().unwrap();
            let to = dir.path().join("a.bin");

            link.pull(SERIAL, &["/sdcard/a.bin"], &to);

            assert_eq!(fs::read(&to).unwrap(), data, "{fault:?}");
            assert_eq!(link.took_over(), 1, "{fault:?}");
            assert_eq!(fake.recvs.load(Ordering::Relaxed), 1, "{fault:?}");
        }
    }

    #[test]
    fn a_write_failure_on_this_computer_is_not_tried_again() {
        struct FailsToWrite;
        impl Write for FailsToWrite {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(io::Error::other("the drive is full"))
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let data: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();
        let fake = FakeServer::start(&[("/sdcard/a.bin", &data)], true);
        let link = link(&fake);
        let mut conn = Some(SyncConn::open(&fake.server(), SERIAL).unwrap());
        let mut out = FailsToWrite;
        let mut tries = 0;
        let mut go_on = || true;

        let got = link.on_sync(&mut conn, SERIAL, true, |sync| {
            tries += 1;
            sync.recv("/sdcard/a.bin", &mut out, &mut go_on)
        });

        assert!(matches!(got, Err(Miss::Failed(_))));
        assert_eq!(tries, 1);
        assert_eq!(fake.recvs.load(Ordering::Relaxed), 1);
        assert!(conn.is_none());
    }

    #[test]
    fn a_copy_whose_connection_breaks_as_stop_is_pressed_ends_there() {
        let fake = FakeServer::start(&[("/sdcard/a.bin", b"a")], true);
        let link = link(&fake);
        let cancel = crate::job::Cancel::new();
        let _job = cancel.enter();
        let mut conn = None;
        let mut tries = 0;

        let got = link.on_sync(&mut conn, SERIAL, true, |sync| {
            tries += 1;
            cancel.stop();
            sync.cut();
            sync.recv("/sdcard/a.bin", &mut Vec::new(), &mut || true)
        });

        assert!(matches!(got, Err(Miss::Halted)), "{got:?}");
        assert_eq!(tries, 1);
        assert_eq!(fake.syncs.load(Ordering::Relaxed), 1);
        assert!(conn.is_none());
    }

    #[test]
    fn a_push_whose_connection_breaks_is_not_sent_again() {
        let fake = FakeServer::start(&[], true);
        fake.fail_with(Fault::CutSend);
        let link = link(&fake);
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.txt");
        fs::write(&a, "aaa").unwrap();

        link.push(SERIAL, &[a], "/sdcard/a.txt");

        assert_eq!(link.took_over(), 1);
        assert_eq!(fake.syncs.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn a_push_sends_each_file_with_its_time_into_the_folder_named() {
        let fake = FakeServer::start(&[], true);
        let link = link(&fake);
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a.txt"), dir.path().join("b.txt"));
        fs::write(&a, "aaa").unwrap();
        fs::write(&b, "bbb").unwrap();
        let time = UNIX_EPOCH + Duration::from_secs(1_500_000_000);
        fs::File::options()
            .write(true)
            .open(&a)
            .unwrap()
            .set_modified(time)
            .unwrap();

        link.push(SERIAL, &[a.clone(), b], "/data/local/tmp/pb/");
        link.push(SERIAL, &[a], "/data/local/tmp/one.txt");

        assert_eq!(
            fake.file("/data/local/tmp/pb/a.txt"),
            Some((b"aaa".to_vec(), 1_500_000_000))
        );
        assert_eq!(fake.file("/data/local/tmp/pb/b.txt").unwrap().0, b"bbb");
        assert_eq!(fake.file("/data/local/tmp/one.txt").unwrap().0, b"aaa");
        assert_eq!(link.took_over(), 0);
    }

    #[test]
    fn a_push_the_phone_refuses_is_handed_to_adb_exe() {
        let fake = FakeServer::start(&[], true);
        fake.fail_with(Fault::SyncFail);
        let link = link(&fake);
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.txt");
        fs::write(&a, "aaa").unwrap();

        link.push(SERIAL, &[a], "/sdcard/a.txt");

        assert_eq!(link.took_over(), 1);
    }

    /// Files for `Link::send`, each made of `bytes` and dated `mtime`; each open is counted
    /// in `opens`.
    fn outgoing<'a>(
        files: &'a [(&'a str, Option<&'a [u8]>)],
        opens: &'a AtomicUsize,
    ) -> Vec<Outgoing<'a>> {
        files
            .iter()
            .map(|(name, bytes)| Outgoing {
                name,
                mtime: 1_500_000_000,
                open: Box::new(move || {
                    opens.fetch_add(1, Ordering::Relaxed);
                    match bytes {
                        Some(b) => {
                            Ok(Box::new(io::Cursor::new(b.to_vec())) as Box<dyn Read + Send>)
                        }
                        None => Err(io::ErrorKind::PermissionDenied.into()),
                    }
                }),
            })
            .collect()
    }

    #[test]
    fn a_send_reads_each_file_once_as_it_goes_with_its_time() {
        let fake = FakeServer::start(&[], true);
        let link = link(&fake);
        let opens = AtomicUsize::new(0);
        let big = vec![9u8; 200_000];
        let files = [("a.txt", Some(&b"aaa"[..])), ("b.bin", Some(&big[..]))];

        let sent = link.send(SERIAL, &mut outgoing(&files, &opens), "/sdcard/pb/");

        assert_eq!(sent, [Sent::Done, Sent::Done]);
        assert_eq!(
            fake.file("/sdcard/pb/a.txt"),
            Some((b"aaa".to_vec(), 1_500_000_000))
        );
        assert_eq!(fake.file("/sdcard/pb/b.bin").unwrap().0, big);
        assert_eq!(opens.load(Ordering::Relaxed), 2);
        assert_eq!(link.took_over(), 0);
    }

    #[test]
    fn a_send_the_phone_refuses_is_left_to_push_not_to_adb_exe() {
        let fake = FakeServer::start(&[], true);
        fake.fail_with(Fault::SyncFail);
        let link = link(&fake);
        let opens = AtomicUsize::new(0);
        let files = [("a.txt", Some(&b"aaa"[..]))];

        let sent = link.send(SERIAL, &mut outgoing(&files, &opens), "/sdcard/");

        assert_eq!(sent, [Sent::Push]);
        assert_eq!(link.took_over(), 0);
    }

    #[test]
    fn a_file_this_computer_cannot_read_is_left_to_push_and_the_next_still_goes() {
        let fake = FakeServer::start(&[], true);
        let link = link(&fake);
        let opens = AtomicUsize::new(0);
        let files = [("a.txt", None), ("b.txt", Some(&b"bbb"[..]))];

        let sent = link.send(SERIAL, &mut outgoing(&files, &opens), "/sdcard/");

        assert_eq!(sent, [Sent::Push, Sent::Done]);
        assert_eq!(fake.file("/sdcard/a.txt"), None);
        assert_eq!(fake.file("/sdcard/b.txt").unwrap().0, b"bbb");
    }

    #[test]
    fn the_device_list_comes_the_direct_way() {
        let fake = FakeServer::start(&[], true);

        let list = link(&fake).devices().unwrap();

        assert!(list.contains("model:Fake_Phone"), "{list}");
    }

    #[test]
    fn the_phones_on_the_wifi_come_the_direct_way() {
        let fake = FakeServer::start(&[], true);
        let link = link(&fake);

        let list = link.mdns_services().unwrap();

        assert_eq!(list, crate::phone::wire::fake::MDNS);
        assert_eq!(link.took_over(), 0);
    }

    #[test]
    fn an_answer_past_its_time_limit_is_given_up() {
        // A phone that takes the command and says nothing.
        let fake = FakeServer::serve(crate::phone::wire::fake::Phone {
            files: Mutex::default(),
            v2: true,
            shell: Box::new(|_, _| {
                std::thread::park();
                Vec::new()
            }),
        });
        let link = link(&fake);

        let out = link.quick(SERIAL, Line::Shell("sleep"), LOOK, MAX_QUICK_OUTPUT);

        assert_eq!(out.unwrap_err().kind(), ErrorKind::TimedOut);
        assert_eq!(link.took_over(), 0);
    }

    #[test]
    fn one_sync_connection_serves_every_copy_of_a_job() {
        let fake = FakeServer::start(&[("/sdcard/a.jpg", b"a"), ("/sdcard/b.jpg", b"b")], true);
        let link = link(&fake);
        let dir = tempfile::tempdir().unwrap();
        let sent = dir.path().join("c.txt");
        fs::write(&sent, "c").unwrap();

        for _ in 0..3 {
            link.pull(SERIAL, &["/sdcard/a.jpg", "/sdcard/b.jpg"], dir.path());
            fs::remove_file(dir.path().join("a.jpg")).unwrap();
            fs::remove_file(dir.path().join("b.jpg")).unwrap();
            link.push(SERIAL, std::slice::from_ref(&sent), "/sdcard/c.txt");
        }

        assert_eq!(fake.syncs.load(std::sync::atomic::Ordering::Relaxed), 1);
        assert_eq!(fake.recvs.load(std::sync::atomic::Ordering::Relaxed), 6);
        assert_eq!(link.took_over(), 0);
    }

    #[test]
    fn a_kept_connection_that_closed_is_replaced_without_adb_exe() {
        let fake = FakeServer::start(&[("/sdcard/a.jpg", b"a")], true);
        let link = link(&fake);
        let dir = tempfile::tempdir().unwrap();
        link.pull(SERIAL, &["/sdcard/a.jpg"], &dir.path().join("1.jpg"));

        link.cut_kept();
        let landed = link.pull(SERIAL, &["/sdcard/a.jpg"], &dir.path().join("2.jpg"));

        assert!(landed[0].is_some());
        assert_eq!(fs::read(dir.path().join("2.jpg")).unwrap(), b"a");
        assert_eq!(fake.syncs.load(std::sync::atomic::Ordering::Relaxed), 2);
        assert_eq!(link.took_over(), 0);
    }

    #[test]
    fn a_file_the_phone_refuses_is_not_asked_for_again_on_a_new_connection() {
        let fake = FakeServer::start(&[("/sdcard/a.jpg", b"a")], true);
        let link = link(&fake);
        let dir = tempfile::tempdir().unwrap();
        link.pull(SERIAL, &["/sdcard/a.jpg"], &dir.path().join("1.jpg"));

        // The phone answers on the kept connection, but no: asking again cannot help.
        link.pull(SERIAL, &["/sdcard/gone.jpg"], &dir.path().join("2.jpg"));

        assert_eq!(fake.syncs.load(std::sync::atomic::Ordering::Relaxed), 1);
        assert_eq!(link.took_over(), 1);
    }

    #[test]
    fn several_lanes_bring_every_file_in_its_order_on_a_connection_each() {
        let files: Vec<(String, Vec<u8>)> = (0..10)
            .map(|i| (format!("/sdcard/D/{i}.jpg"), vec![i as u8; 1000 + i]))
            .collect();
        let on_phone: Vec<(&str, &[u8])> = files
            .iter()
            .map(|(p, b)| (p.as_str(), b.as_slice()))
            .collect();
        let fake = FakeServer::start(&on_phone, true);
        let link = link(&fake).in_lanes(3);
        let dir = tempfile::tempdir().unwrap();
        let remotes: Vec<&str> = files.iter().map(|(p, _)| p.as_str()).collect();

        let landed = link.pull(SERIAL, &remotes, dir.path());

        for (i, (_, bytes)) in files.iter().enumerate() {
            assert_eq!(
                fs::read(dir.path().join(format!("{i}.jpg"))).unwrap(),
                *bytes
            );
            let copy = landed[i].as_ref().unwrap();
            assert_eq!(
                copy.sum,
                crate::backup::sha256(&dir.path().join(format!("{i}.jpg"))).unwrap()
            );
        }
        assert_eq!(fake.syncs.load(std::sync::atomic::Ordering::Relaxed), 3);
        assert_eq!(link.took_over(), 0);
    }

    #[test]
    fn a_phones_tar_is_tested_once_a_job_and_trusted_only_when_it_answers_right() {
        use crate::phone::wire::fake::Tar;
        for (tar, trusted) in [
            (Tar::Good, true),
            (Tar::Root, true),
            (Tar::Missing, false),
            (Tar::Old, false),
        ] {
            let fake = FakeServer::start(&[], true);
            fake.tar_is(tar);
            let link = link(&fake);

            assert_eq!(link.streams(SERIAL), trusted, "{tar:?}");
            assert_eq!(link.streams(SERIAL), trusted, "{tar:?}");

            assert_eq!(fake.lines.lock().unwrap().len(), 1, "{tar:?}");
            assert_eq!(link.took_over(), 0, "{tar:?}");
        }
    }

    /// How often the fake phone ran the `tar` test ([`tar::probe_line`]).
    fn probes(fake: &FakeServer) -> usize {
        let line = tar::probe_line();
        fake.lines
            .lock()
            .unwrap()
            .iter()
            .filter(|l| **l == line)
            .count()
    }

    /// A job using `server` and the fake phone's stand-in adb.exe.
    fn job(fake: &FakeServer, server: &Arc<Server>) -> Link {
        Link::with(server.clone(), Exe::Fake(exe_for(fake)))
    }

    #[test]
    fn two_jobs_of_one_server_test_a_phones_tar_once() {
        use crate::phone::wire::fake::Tar;
        for (tar, trusted) in [(Tar::Good, true), (Tar::Old, false)] {
            let fake = FakeServer::start(&[], true);
            fake.tar_is(tar);
            let server = Arc::new(fake.server());

            assert_eq!(job(&fake, &server).streams(SERIAL), trusted, "{tar:?}");
            assert_eq!(job(&fake, &server).streams(SERIAL), trusted, "{tar:?}");

            assert_eq!(probes(&fake), 1, "{tar:?}");
        }
    }

    #[test]
    fn a_phones_tar_test_is_kept_when_another_phone_changes() {
        use crate::phone::wire::fake::Tar;
        let fake = FakeServer::start(&[], true);
        fake.tar_is(Tar::Good);
        let server = Arc::new(fake.server());
        assert!(job(&fake, &server).streams(SERIAL));
        assert_eq!(probes(&fake), 1);

        for list in [
            format!("{SERIAL}\tdevice\nother\tdevice\n"),
            format!("{SERIAL}\tdevice\n"),
        ] {
            fake.list_is(&list);
            server.tar_news_came(SERIAL);
            assert!(job(&fake, &server).streams(SERIAL), "{list:?}");
            assert_eq!(probes(&fake), 1, "{list:?}");
        }
    }

    #[test]
    fn a_phones_tar_is_tested_again_after_a_list_takes_it_away_or_changes_its_state() {
        use crate::phone::wire::fake::Tar;
        for (what, lists) in [
            (
                "without then with the phone",
                vec!["other\tdevice\n".to_string(), format!("{SERIAL}\tdevice\n")],
            ),
            (
                "offline then device",
                vec![
                    format!("{SERIAL}\toffline\n"),
                    format!("{SERIAL}\tdevice\n"),
                ],
            ),
        ] {
            let fake = FakeServer::start(&[], true);
            fake.tar_is(Tar::Good);
            let server = Arc::new(fake.server());
            assert!(job(&fake, &server).streams(SERIAL), "{what}");
            assert_eq!(probes(&fake), 1, "{what}");

            for list in &lists {
                fake.list_is(list);
            }
            server.tar_news_came(SERIAL);
            assert!(job(&fake, &server).streams(SERIAL), "{what}");
            assert_eq!(probes(&fake), 2, "{what}");
        }
    }

    #[test]
    fn a_list_with_a_similar_name_or_another_state_tests_the_phones_tar_again() {
        use crate::phone::wire::fake::Tar;
        for bad in [
            format!("{SERIAL}2\tdevice\n"),
            format!("{SERIAL}\toffline\n"),
        ] {
            let fake = FakeServer::start(&[], true);
            fake.tar_is(Tar::Good);
            let server = Arc::new(fake.server());
            assert!(job(&fake, &server).streams(SERIAL));
            assert_eq!(probes(&fake), 1);

            fake.list_is(&bad);
            server.tar_news_came(SERIAL);
            assert!(job(&fake, &server).streams(SERIAL), "{bad:?}");
            assert_eq!(probes(&fake), 2, "{bad:?}");
        }
    }

    #[test]
    fn a_phones_tar_is_tested_again_when_its_list_connection_ends() {
        use crate::phone::wire::fake::Tar;
        let fake = FakeServer::start(&[], true);
        fake.tar_is(Tar::Good);
        let server = Arc::new(fake.server());
        assert!(job(&fake, &server).streams(SERIAL));
        assert_eq!(probes(&fake), 1);

        fake.drop_followers();
        server.tar_news_came(SERIAL);
        assert!(job(&fake, &server).streams(SERIAL));
        assert_eq!(probes(&fake), 2);
    }

    #[test]
    fn an_empty_tar_answer_is_not_kept_for_the_next_job() {
        use crate::phone::wire::fake::Tar;
        let fake = FakeServer::start(&[], true);
        fake.tar_is(Tar::Missing);
        let server = Arc::new(fake.server());

        assert!(!job(&fake, &server).streams(SERIAL));
        assert!(!job(&fake, &server).streams(SERIAL));

        assert_eq!(probes(&fake), 2);
    }

    #[test]
    fn a_phone_whose_leaving_would_not_be_heard_of_does_not_stream_and_is_tested_once_a_job() {
        use crate::phone::wire::fake::Tar;
        for (fault, tar) in [
            (Fault::NoFollow, Tar::Good),
            (Fault::None, Tar::EndsFollowInTest),
        ] {
            let fake = FakeServer::start(&[], true);
            fake.fail_with(fault);
            fake.tar_is(tar);
            let server = Arc::new(fake.server());

            for jobs in 1..=2 {
                let job = job(&fake, &server);
                assert!(!job.streams(SERIAL), "{fault:?} {tar:?}");
                assert!(!job.streams(SERIAL), "{fault:?} {tar:?}");
                assert_eq!(probes(&fake), jobs, "{fault:?} {tar:?}");
            }

            fake.fail_with(Fault::None);
            fake.tar_is(Tar::Good);
            assert!(job(&fake, &server).streams(SERIAL), "{fault:?} {tar:?}");
        }
    }

    #[test]
    fn a_stopped_tar_test_is_not_kept_for_the_next_job() {
        use crate::phone::wire::fake::Tar;
        let fake = FakeServer::start(&[], true);
        fake.tar_is(Tar::Good);
        let server = Arc::new(fake.server());
        let cancel = crate::job::Cancel::new();
        cancel.stop();
        let first = {
            let _entered = cancel.enter();
            job(&fake, &server).streams(SERIAL)
        };

        assert!(!first);
        assert!(job(&fake, &server).streams(SERIAL));
        assert_eq!(probes(&fake), 2);
    }

    #[test]
    fn a_phone_that_left_during_its_tar_test_is_tested_again() {
        use crate::phone::wire::fake::Tar;
        let fake = FakeServer::start(&[], true);
        fake.tar_is(Tar::LeavesInTest);
        let server = Arc::new(fake.server());

        // Not even the job that tested it streams: the phone may be another one by now.
        assert!(!job(&fake, &server).streams(SERIAL));

        fake.tar_is(Tar::Good);
        assert!(job(&fake, &server).streams(SERIAL));
        assert_eq!(probes(&fake), 2);
    }

    #[test]
    fn a_phone_that_left_between_two_folders_of_a_job_is_tested_again() {
        let fake = FakeServer::start(&[], true);
        let server = Arc::new(fake.server());
        let job = job(&fake, &server);
        assert!(job.streams(SERIAL));

        fake.list_is("");
        fake.list_changed();
        server.tar_news_came(SERIAL);

        assert!(job.streams(SERIAL));
        assert_eq!(probes(&fake), 2);
    }

    #[test]
    fn only_a_tar_test_that_ended_by_itself_with_an_answer_is_kept() {
        assert!(answered(b"any", End::Done));
        assert!(!answered(b"", End::Done));
        for end in [
            End::Stopped,
            End::Stalled,
            End::Gone,
            End::TooLong,
            End::Late,
            End::Cut,
        ] {
            assert!(!answered(b"any", end), "{end:?}");
        }
    }

    #[test]
    fn a_phone_whose_tar_cannot_be_asked_the_direct_way_does_not_stream() {
        for fault in [Fault::Nonsense, Fault::Hangs] {
            let fake = FakeServer::start(&[], true);
            fake.fail_with(fault);
            let link = link(&fake);

            assert!(!link.streams(SERIAL), "{fault:?}");
            assert_eq!(link.took_over(), 0, "{fault:?}");
        }
    }

    /// Two phone folders worth a stream, one long enough to need more than one `tar` line.
    fn two_stream_folders() -> Vec<(String, Vec<u8>)> {
        let long: Vec<(String, Vec<u8>)> = (0..30)
            .map(|i| {
                (
                    format!("/sdcard/A/IMG_{i:02}_{}.jpg", "n".repeat(100)),
                    vec![i as u8 + 1; 100 + i],
                )
            })
            .collect();
        long.into_iter()
            .chain((0..4).map(|i| (format!("/sdcard/B/{i}.jpg"), vec![b'a' + i as u8; 50 + i])))
            .collect()
    }

    /// A phone folder of small files with names a stream must keep (a space, an accent, a
    /// quote, one over 100 bytes) and one file too big for a stream.
    fn folder() -> Vec<(String, Vec<u8>)> {
        let mut files: Vec<(String, Vec<u8>)> = (0..6)
            .map(|i| {
                (
                    format!("/sdcard/D/{i}.jpg"),
                    vec![i as u8 + 1; 100 + i * 700],
                )
            })
            .collect();
        files.push(("/sdcard/D/é and space.txt".into(), b"accent".to_vec()));
        files.push(("/sdcard/D/it's.txt".into(), b"quote".to_vec()));
        files.push((
            format!("/sdcard/D/{}.txt", "n".repeat(120)),
            b"long".to_vec(),
        ));
        files.push((
            "/sdcard/D/big.bin".into(),
            vec![9; STREAM_MOST as usize + 1],
        ));
        files
    }

    fn fake_with(files: &[(String, Vec<u8>)], tar: crate::phone::wire::fake::Tar) -> FakeServer {
        let on_phone: Vec<(&str, &[u8])> = files
            .iter()
            .map(|(p, b)| (p.as_str(), b.as_slice()))
            .collect();
        let fake = FakeServer::start(&on_phone, true);
        fake.tar_is(tar);
        fake
    }

    /// `files` as the listing gives them: their sizes and the fake phone's time.
    fn listed(files: &[(String, Vec<u8>)]) -> Vec<Listed<'_>> {
        files
            .iter()
            .map(|(p, b)| Listed {
                remote: p,
                size: b.len() as u64,
                mtime: TIME.into(),
                seal: None,
            })
            .collect()
    }

    /// The names in the folder `dir`, sorted.
    fn names_in(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    /// The `tar` lines the fake phone ran for a backup (not its test).
    fn streams_run(fake: &FakeServer) -> usize {
        let lines = fake.lines.lock().unwrap();
        lines.iter().filter(|l| l.starts_with("tar -cf -")).count()
    }

    #[test]
    fn small_files_of_a_folder_come_in_one_stream_and_big_ones_alone() {
        use crate::phone::wire::fake::Tar;
        let files = folder();
        let fake = fake_with(&files, Tar::Good);
        let link = link(&fake);
        let dir = tempfile::tempdir().unwrap();

        let landed = link.pull_listed(SERIAL, &listed(&files), dir.path());

        for ((remote, bytes), copy) in files.iter().zip(&landed) {
            let at = dir.path().join(remote.rsplit_once('/').unwrap().1);
            assert_eq!(&fs::read(&at).unwrap(), bytes, "{remote}");
            assert_eq!(
                secs(fs::metadata(&at).unwrap().modified().unwrap()),
                u64::from(TIME)
            );
            assert_eq!(
                copy.as_ref().unwrap().sum,
                crate::backup::sha256(&at).unwrap()
            );
        }
        assert_eq!(streams_run(&fake), 1);
        // Only the big file came by its own request.
        assert_eq!(fake.recvs.load(Ordering::Relaxed), 1);
        assert_eq!(link.took_over(), 0);
    }

    #[test]
    fn a_phone_that_leaves_between_lines_of_a_job_is_tested_before_each_line() {
        use crate::phone::wire::fake::Tar;
        let files = two_stream_folders();
        let fake = fake_with(&files, Tar::LeavesEachLine);
        let link = link(&fake);
        let dir = tempfile::tempdir().unwrap();

        let landed = link.pull_listed(SERIAL, &listed(&files), dir.path());

        for ((remote, bytes), copy) in files.iter().zip(&landed) {
            let at = dir.path().join(remote.rsplit_once('/').unwrap().1);
            assert_eq!(&fs::read(&at).unwrap(), bytes, "{remote}");
            assert_eq!(
                copy.as_ref().unwrap().sum,
                crate::backup::sha256(&at).unwrap(),
                "{remote}"
            );
        }
        let lines = streams_run(&fake);
        assert!(lines >= 3, "{lines}");
        assert_eq!(probes(&fake), lines);
        assert_eq!(fake.recvs.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn a_phone_that_leaves_between_lines_and_comes_back_with_a_bad_tar_copies_the_rest_alone() {
        use crate::phone::wire::fake::Tar;
        let files = two_stream_folders();
        let fake = fake_with(&files, Tar::LeavesThenUntrusted);
        let link = link(&fake);
        let dir = tempfile::tempdir().unwrap();

        let landed = link.pull_listed(SERIAL, &listed(&files), dir.path());

        for ((remote, bytes), copy) in files.iter().zip(&landed) {
            let at = dir.path().join(remote.rsplit_once('/').unwrap().1);
            assert_eq!(&fs::read(&at).unwrap(), bytes, "{remote}");
            assert_eq!(
                copy.as_ref().unwrap().sum,
                crate::backup::sha256(&at).unwrap(),
                "{remote}"
            );
        }
        assert_eq!(streams_run(&fake), 1);
        assert_eq!(probes(&fake), 2);
        assert!(fake.recvs.load(Ordering::Relaxed) > 0);
        assert_eq!(link.took_over(), 0);
    }

    #[test]
    fn a_stream_that_is_wrong_in_any_way_leaves_each_file_whole_or_copied_alone() {
        use crate::phone::wire::fake::Tar;
        let files = folder();
        for tar in [
            Tar::Missing,
            Tar::Old,
            Tar::Root,
            Tar::Vanished,
            Tar::CutMidFile,
            Tar::NoEnd,
            Tar::Extra,
            Tar::Drop,
            Tar::Renamed,
            Tar::WrongSize,
            Tar::WrongTime,
            Tar::Escape,
            Tar::Garbage,
            Tar::Twice,
            Tar::Link,
        ] {
            let fake = fake_with(&files, tar);
            let link = link(&fake);
            let top = tempfile::tempdir().unwrap();
            let dir = top.path().join("in");
            fs::create_dir(&dir).unwrap();

            let landed = link.pull_listed(SERIAL, &listed(&files), &dir);

            for ((remote, bytes), copy) in files.iter().zip(&landed) {
                let at = dir.join(remote.rsplit_once('/').unwrap().1);
                assert_eq!(&fs::read(&at).unwrap(), bytes, "{tar:?}: {remote}");
                assert_eq!(
                    copy.as_ref().unwrap().sum,
                    crate::backup::sha256(&at).unwrap(),
                    "{tar:?}: {remote}"
                );
            }
            // Nothing that was not asked for, inside the folder or beside it.
            assert_eq!(names_in(top.path()), ["in"], "{tar:?}");
            assert_eq!(names_in(&dir).len(), files.len(), "{tar:?}");
            assert_eq!(link.took_over(), 0, "{tar:?}");
            let trusted = !matches!(tar, Tar::Missing | Tar::Old);
            assert_eq!(streams_run(&fake), usize::from(trusted), "{tar:?}");
        }
    }

    #[test]
    fn a_file_a_stream_spoils_is_never_left_when_it_cannot_be_copied_alone() {
        use crate::phone::wire::fake::Tar;
        let files = folder();
        for tar in [
            Tar::Vanished,
            Tar::CutMidFile,
            Tar::NoEnd,
            Tar::Extra,
            Tar::Renamed,
            Tar::WrongSize,
            Tar::WrongTime,
            Tar::Escape,
            Tar::Garbage,
            Tar::Twice,
        ] {
            let fake = fake_with(&files, tar);
            fake.fail_with(Fault::SyncFail);
            let no_adb_exe = Link::faked(fake.server(), Arc::new(|_: &[String]| Vec::new()));
            let dir = tempfile::tempdir().unwrap();

            let landed = no_adb_exe.pull_listed(SERIAL, &listed(&files), dir.path());

            let mut came = 0;
            for ((remote, bytes), copy) in files.iter().zip(&landed) {
                let at = dir.path().join(remote.rsplit_once('/').unwrap().1);
                match fs::read(&at) {
                    Ok(got) => {
                        assert_eq!(&got, bytes, "{tar:?}: {remote}");
                        assert!(copy.is_some(), "{tar:?}: {remote}");
                        came += 1;
                    }
                    Err(_) => assert!(copy.is_none(), "{tar:?}: {remote}"),
                }
            }
            // The big file never streams; past that, only a stream with no end brings every
            // file whole, and the others spoil at least one.
            let most = files.len() - 1 - usize::from(tar != Tar::NoEnd);
            assert!(came <= most, "{tar:?}");
        }
    }

    #[test]
    fn a_few_small_files_or_names_tar_could_misread_are_copied_alone() {
        use crate::phone::wire::fake::Tar;
        let files: Vec<(String, Vec<u8>)> = ["a", "b", "-c", "-d", "e"]
            .iter()
            .map(|n| (format!("/sdcard/D/{n}.jpg"), n.as_bytes().to_vec()))
            .collect();
        let fake = fake_with(&files, Tar::Good);
        let link = link(&fake);
        let dir = tempfile::tempdir().unwrap();

        link.pull_listed(SERIAL, &listed(&files), dir.path());

        assert_eq!(names_in(dir.path()).len(), 5);
        // Three names tar could take, fewer than a stream is worth.
        assert_eq!(streams_run(&fake), 0);
        assert!(fake.lines.lock().unwrap().is_empty());
        assert_eq!(fake.recvs.load(Ordering::Relaxed), 5);
    }

    #[test]
    fn a_folder_with_fewer_small_files_than_a_stream_is_worth_copies_them_alone() {
        use crate::phone::wire::fake::Tar;
        // Five folders of one small file each, and one of four.
        let mut files: Vec<(String, Vec<u8>)> = (0..5)
            .map(|f| (format!("/sdcard/F{f}/one{f}.jpg"), vec![b'a' + f as u8; 10]))
            .collect();
        files.extend((0..4).map(|n| (format!("/sdcard/G/four{n}.jpg"), vec![b'k' + n as u8; 20])));
        let fake = fake_with(&files, Tar::Good);
        let link = link(&fake);
        let dir = tempfile::tempdir().unwrap();

        let landed = link.pull_listed(SERIAL, &listed(&files), dir.path());

        for ((remote, bytes), copy) in files.iter().zip(&landed) {
            let at = dir.path().join(remote.rsplit_once('/').unwrap().1);
            assert_eq!(&fs::read(&at).unwrap(), bytes, "{remote}");
            assert_eq!(
                copy.as_ref().unwrap().sum,
                crate::backup::sha256(&at).unwrap()
            );
        }
        // Only the folder of four is worth a stream; each lone file is one request.
        assert_eq!(streams_run(&fake), 1);
        assert_eq!(fake.recvs.load(Ordering::Relaxed), 5);
    }

    #[test]
    fn a_long_folder_of_small_files_is_streamed_in_lines_that_fit() {
        let names: Vec<String> = (0..300)
            .map(|i| format!("/sdcard/DCIM/Camera/IMG_2024_{i:05}.jpg"))
            .collect();
        let files: Vec<Listed> = names
            .iter()
            .map(|n| Listed {
                remote: n,
                size: 1,
                mtime: 0,
                seal: None,
            })
            .collect();
        let all: Vec<usize> = (0..300).collect();

        let parts = stream_parts("/sdcard/DCIM/Camera", &all, &files);

        assert!(parts.len() > 1);
        assert_eq!(parts.concat(), all);
        for part in parts {
            let line = tar_line(
                "/sdcard/DCIM/Camera",
                part.iter().map(|&i| names[i].rsplit_once('/').unwrap().1),
            );
            assert!(line.len() <= LINE, "{}", line.len());
        }
    }

    #[test]
    fn more_lanes_are_only_used_when_asked_for_and_at_most_four() {
        assert_eq!(lanes_from(None), 1);
        assert_eq!(lanes_from(Some("3")), 3);
        assert_eq!(lanes_from(Some(" 4 ")), 4);
        for wrong in ["0", "5", "many", ""] {
            assert_eq!(lanes_from(Some(wrong)), 1, "{wrong}");
        }
    }

    mod on_phone {
        use super::*;
        use crate::phone::{adb, run};

        fn serial() -> String {
            std::env::var("PB_E2E_SERIAL").expect("PB_E2E_SERIAL")
        }

        fn mtime(path: &Path) -> u64 {
            secs(fs::metadata(path).unwrap().modified().unwrap())
        }

        /// On a real phone or emulator, the direct way gives what adb.exe gives: shell output,
        /// raw output, copies both ways with their times, the phone's state and the device
        /// list, and hands nothing to adb.exe.
        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn the_direct_way_gives_what_adb_exe_gives() {
            let serial = serial();
            let link = Link::new();
            let dir = tempfile::tempdir().unwrap();
            let on_phone = "/sdcard/E2E-direct";
            let exe = |args: &[&str]| {
                let mut c = adb();
                c.args(["-s", serial.as_str()]).args(args);
                run(c)
            };
            exe(&["shell", &format!("rm -rf {on_phone}; mkdir -p {on_phone}")]);
            // Empty, small, longer than one sync chunk, and a name with a space and an accent.
            let names = ["empty.bin", "small.txt", "big.bin", "a b é.txt"];
            let locals: Vec<PathBuf> = names
                .iter()
                .zip([0usize, 5, 300_000, 17])
                .map(|(name, size)| {
                    let at = dir.path().join(name);
                    fs::write(&at, (0..size).map(|i| (i % 251) as u8).collect::<Vec<_>>()).unwrap();
                    at
                })
                .collect();

            link.push(&serial, &locals, &format!("{on_phone}/"));

            for (name, local) in names.iter().zip(&locals) {
                let remote = format!("{on_phone}/{name}");
                let direct = dir.path().join(format!("direct-{name}"));
                let by_exe = dir.path().join(format!("exe-{name}"));
                let landed = link.pull(&serial, &[remote.as_str()], &direct);
                exe(&["pull", "-a", &remote, &by_exe.to_string_lossy()]);
                assert_eq!(
                    fs::read(&direct).unwrap(),
                    fs::read(local).unwrap(),
                    "{name}"
                );
                assert_eq!(
                    fs::read(&direct).unwrap(),
                    fs::read(&by_exe).unwrap(),
                    "{name}"
                );
                assert_eq!(mtime(&direct), mtime(&by_exe), "{name}");
                assert_eq!(mtime(&direct), mtime(local), "{name}");
                let sum = crate::backup::sha256(local).unwrap();
                assert_eq!(
                    landed[0].as_ref().map(|l| l.sum.clone()),
                    Some(sum),
                    "{name}"
                );
            }
            let list = format!("ls {on_phone}");
            for line in [
                "getprop ro.build.version.sdk",
                "ls /e2e-not-there; echo out",
                list.as_str(),
            ] {
                let direct = link.run(&serial, Line::Shell(line), TEXT);
                assert_eq!(direct, exe(&["shell", line]), "{line}");
            }
            let cat = format!("cat '{on_phone}/big.bin'");
            assert_eq!(
                link.run(&serial, Line::Exec(&cat), COPY),
                fs::read(&locals[2]).unwrap()
            );
            assert!(link.connected(&serial));
            assert!(link.devices().unwrap().contains(&serial));
            assert_eq!(link.took_over(), 0);
            exe(&["shell", &format!("rm -rf {on_phone}")]);
        }

        /// On a real phone or emulator, a folder of small files pulled as a backup pulls it
        /// gives each file as adb.exe gives it, with its time and the SHA-256 of its bytes: in
        /// one `tar` stream where the phone's `tar` passes its test, alone where it does not.
        /// A file deleted after it was listed is not there, not even in part. Says which way
        /// the phone went, for the checklist.
        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn a_folder_of_small_files_comes_in_one_stream_as_listed() {
            let serial = serial();
            let link = Link::new();
            let dir = tempfile::tempdir().unwrap();
            let on_phone = "/sdcard/E2E-tar";
            let exe = |args: &[&str]| {
                let mut c = adb();
                c.args(["-s", serial.as_str()]).args(args);
                run(c)
            };
            exe(&["shell", &format!("rm -rf {on_phone}; mkdir -p {on_phone}")]);
            // Empty, small, a quote, a space and an accent, a name over 100 bytes, and the one
            // to be deleted after the listing.
            let long = format!("{}.txt", "n".repeat(120));
            let names = [
                "empty.bin",
                "small.txt",
                "it's.txt",
                "a b é.txt",
                long.as_str(),
                "a.jpg",
                "b.jpg",
                "gone.jpg",
            ];
            let locals: Vec<PathBuf> = names
                .iter()
                .enumerate()
                .map(|(i, name)| {
                    let at = dir.path().join(name);
                    let bytes: Vec<u8> = (0..i * 3000).map(|b| (b % 251) as u8 + 1).collect();
                    fs::write(&at, bytes).unwrap();
                    at
                })
                .collect();
            link.push(&serial, &locals, &format!("{on_phone}/"));
            let listing = link.run(
                &serial,
                Line::Shell(&format!("stat -c '%s %Y %n' {on_phone}/*")),
                TEXT,
            );
            let listing = String::from_utf8(listing).unwrap();
            let listed: Vec<Listed> = listing
                .lines()
                .filter_map(|l| {
                    let mut it = l.trim_end_matches('\r').splitn(3, ' ');
                    Some(Listed {
                        size: it.next()?.parse().ok()?,
                        mtime: it.next()?.parse().ok()?,
                        remote: it.next()?,
                        seal: None,
                    })
                })
                .collect();
            assert_eq!(listed.len(), names.len(), "{listing}");
            exe(&["shell", &format!("rm {on_phone}/gone.jpg")]);
            let into = dir.path().join("pulled");
            fs::create_dir(&into).unwrap();

            let streams = link.streams(&serial);
            let landed = link.pull_listed(&serial, &listed, &into);

            eprintln!("tar passed its test on this phone: {streams}");
            for (file, copy) in listed.iter().zip(&landed) {
                let name = file.remote.rsplit_once('/').unwrap().1;
                let at = into.join(name);
                if name == "gone.jpg" {
                    assert!(copy.is_none() && !at.exists(), "{name}");
                    continue;
                }
                assert_eq!(
                    fs::read(&at).unwrap(),
                    fs::read(dir.path().join(name)).unwrap(),
                    "{name}"
                );
                assert_eq!(mtime(&at), file.mtime as u64, "{name}");
                let sum = crate::backup::sha256(&at).unwrap();
                assert_eq!(copy.as_ref().map(|l| l.sum.clone()), Some(sum), "{name}");
            }
            exe(&["shell", &format!("rm -rf {on_phone}")]);
        }

        /// On a real phone or emulator, a phone whose `tar` passed its test in one job is not
        /// tested again in the next, and the test removes what older tests left in
        /// /data/local/tmp and its own folder, but no file that only has a similar name.
        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn two_jobs_test_the_phones_tar_once_and_leave_no_folder() {
            let serial = serial();
            let passes = Link::new().streams(&serial);
            let kept = Server::local().kept_tar(&serial);
            if passes {
                assert_eq!(kept, Some(true));
            }
            let second = Link::new();
            assert_eq!(second.streams(&serial), passes);

            let tmp = "/data/local/tmp";
            let shell = |line: &str| {
                let said = second.run(&serial, Line::Shell(line), TEXT);
                String::from_utf8_lossy(&said).into_owned()
            };
            shell(&format!(
                "cd {tmp}; mkdir -p pb-tar-probe pb-tar-probe.999999999; echo x > pb-tar-probe/a; echo x > pb-tar-probe.999999998; mkdir -p pb-tar-probe.1-notes; echo x > pb-tar-probe.notes"
            ));
            second.run(&serial, Line::Exec(&tar::probe_line()), COPY);
            let left = shell(&format!("ls {tmp}"));
            shell(&format!(
                "rm -rf {tmp}/pb-tar-probe.notes {tmp}/pb-tar-probe.1-notes {tmp}/pb-tar-probe.999999998"
            ));
            let left: Vec<&str> = left
                .lines()
                .map(str::trim)
                .filter(|l| l.starts_with("pb-tar-probe"))
                .collect();
            assert_eq!(
                left,
                [
                    "pb-tar-probe.1-notes",
                    "pb-tar-probe.999999998",
                    "pb-tar-probe.notes"
                ]
            );
        }

        /// On a real phone or emulator, the helper app streamed to the phone installs only
        /// when its bytes match the sum listed: a wrong sum is damaged and leaves no package
        /// or open install session, and the right sum installs it. Android 6 cannot take a
        /// stream: it is sent nothing.
        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn an_app_streamed_to_the_phone_is_installed_only_when_it_matches_its_sum() {
            let serial = serial();
            let link = Link::new();
            let package = crate::phone::helper::PACKAGE;
            let apk = crate::phone::helper::APK;
            assert!(
                !apk.is_empty(),
                "Build the helper app first (step 3 of docs/PHONE-CHECKLIST.md): this build has no helper APK."
            );
            let sdk: u32 = crate::phone::shell(&serial, "getprop ro.build.version.sdk")
                .trim()
                .parse()
                .expect("the phone's SDK version");
            let streaming = sdk >= 24;
            let uninstall = || {
                let mut c = adb();
                c.args(["-s", serial.as_str(), "uninstall", package]);
                let _ = run(c);
            };
            let package_path = || crate::phone::shell(&serial, &format!("pm path {package}"));
            let sessions = || {
                let said = crate::phone::shell(&serial, "dumpsys package installs");
                (active_sessions(&said), said)
            };
            let dir = tempfile::tempdir().unwrap();
            let file = dir.path().join("base.apk");
            fs::write(&file, apk).unwrap();
            let right = crate::backup::sha256(&file).unwrap();
            let wrong = "00".repeat(32);
            let install = |sum: &str| {
                let mut pieces = [Piece {
                    size: apk.len() as u64,
                    sum,
                    open: Box::new(|| crate::store::StoredFile::at(&file).open_listed()),
                }];
                link.install(&serial, &mut pieces)
            };

            uninstall();
            let before = if streaming { Some(sessions()) } else { None };
            let damaged = install(&wrong);
            let wanted = match streaming {
                true => StreamedInstall::Damaged,
                false => StreamedInstall::Without,
            };
            assert_eq!(damaged, wanted, "wrong sum on API {sdk}: {damaged:?}");
            let listed = package_path();
            assert!(
                !listed
                    .lines()
                    .any(|line| line.trim().starts_with("package:")),
                "wrong sum left {package} on the phone (API {sdk}): {listed}"
            );
            let done = install(&right);
            let wanted = match streaming {
                true => StreamedInstall::Done,
                false => StreamedInstall::Without,
            };
            assert_eq!(done, wanted, "right sum on API {sdk}: {done:?}");
            let listed = package_path();
            let has = listed
                .lines()
                .any(|line| line.trim().starts_with("package:"));
            assert_eq!(
                has, streaming,
                "right sum on API {sdk} and pm path said: {listed}"
            );
            if let Some((before, before_said)) = before {
                let (after, after_said) = sessions();
                assert_eq!(
                    after, before,
                    "open install sessions on API {sdk}\nbefore:\n{before_said}\nafter:\n{after_said}"
                );
            }
            uninstall();
        }
    }
}
