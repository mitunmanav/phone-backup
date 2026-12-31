//! Every adb command the app sends goes the direct way first (`wire`: the adb server's own
//! protocol on its local port) and to adb.exe when that fails in any way: a refused connection,
//! an unknown reply, an old server, a sync error. One command at a time: the next one tries the
//! direct way again, except for a few seconds after the server could not be reached at all.
//! adb.exe stays the only way to start the server, pair and install apps. Each direct command
//! and each takeover is in the `PB_LOG=1` log, and nowhere else.
//!
//! A shell command goes to adb.exe only when it failed before the phone took it. Once the phone
//! runs it, it is never sent a second time: what it printed is its answer, cut short or not, as
//! adb.exe's would be. A copy is safe to make again, so a file whose copy failed at any point
//! is copied again by adb.exe.

use crate::disk::{BackupRel, BackupRoot};
use crate::job::stopped;
use crate::phone::adb::{
    COPY, LINE, MAX_QUICK_OUTPUT, QUICK, Watch, adb, log_direct, logged_up_to, run_logged_counted,
    sh_quote, stall,
};
use crate::phone::tar;
use crate::phone::wire::{AHEAD, DATA_MAX, Got, LOOK, Miss, Server, SyncConn, Unpack};
use crate::phone::{Landed, Listed, Outgoing, Sent};
use crate::store::Tee;
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, ErrorKind, Read};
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
    /// Whether each phone's `tar` passed the test of [`tar::probe_line`]: asked once a job.
    tar: Mutex<BTreeMap<String, bool>>,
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
            tar: Mutex::new(BTreeMap::new()),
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
                // Protocol v2 ends with the exit code; a connection that closes before it,
                // or in the middle of a packet or header, was cut.
                Ok(0) if !unpack.complete() || (v2 && unpack.exit.is_none()) => break End::Cut,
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

    /// What `line` printed, read as `watch` says, as `run` gives it for adb.exe: cut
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

    /// Asks the server `service`, or adb.exe with `exe_args`, for a short text answer. None when
    /// neither answered.
    fn query(&self, service: &str, exe_args: &[&str]) -> Option<String> {
        let started = Instant::now();
        let args = words(exe_args);
        match self.server.query(service) {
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

    /// The list of devices, as `adb devices -l` prints it (the direct way without its first
    /// line). None when neither way answered.
    pub(crate) fn devices(&self) -> Option<String> {
        self.query("host:devices-l", &["devices", "-l"])
    }

    /// The services the adb server sees on the Wi-Fi, as `adb mdns services` lists them, or None
    /// when it could not be asked. Asked the direct way, so waiting for a phone to show up does
    /// not start adb.exe once a second.
    pub(crate) fn mdns_services(&self) -> Option<String> {
        self.query("host:mdns:services", &["mdns", "services"])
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
    /// once a job; a phone that cannot be asked that way does not stream.
    pub(crate) fn streams(&self, serial: &str) -> bool {
        let known = self
            .tar
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(serial)
            .copied();
        if let Some(known) = known {
            return known;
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
        let answer = self.direct(
            serial,
            Line::Exec(&line),
            watch,
            Some(PROBE_WITHIN),
            &|_| {},
        );
        let ok = matches!(&answer, Ok((stream, End::Done, _)) if tar::probe_passed(stream));
        let args = Line::Exec(&line).args(serial);
        let note = match &answer {
            _ if ok => "tar passed its test: folders of small files come in one stream",
            Ok(_) => "tar failed its test: each file is copied alone",
            Err(_) => "tar could not be asked: each file is copied alone",
        };
        log_direct(&args, None, note, started);
        self.tar
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(serial.to_string(), ok);
        ok
    }

    /// `adb pull -a`: copies each of `remotes` to the path `to` (one file that is not a folder
    /// here) or into the folder `to` under its own name, with its time on the phone. Gives, for
    /// each in order, the copy written here, still open, with the SHA-256 of its bytes: None
    /// for one adb.exe brought instead, or that did not come. A file that fails is not there.
    /// Stop or an unplug ends it. With more than one lane (`PB_SYNC_LANES`), the files are
    /// shared out over that many sync connections, each on a thread of its own.
    pub(crate) fn pull(&self, serial: &str, remotes: &[&str], to: &Path) -> Vec<Option<Landed>> {
        let count = remotes.len();
        let all: Vec<Alone<'_>> = remotes
            .iter()
            .enumerate()
            .map(|(i, remote)| (i, *remote, destination(count, remote, to)))
            .collect();
        let mut landed: Vec<Option<Landed>> = Vec::with_capacity(count);
        landed.resize_with(count, || None);
        self.pull_some(serial, &all, to, &mut landed);
        landed
    }

    /// Pulls each file of `all` as [`Link::pull`] says, and puts its copy at its place in
    /// `landed`. adb.exe is given the folder `to` for a file whose name is none a file here can
    /// have.
    fn pull_some(&self, serial: &str, all: &[Alone<'_>], to: &Path, landed: &mut [Option<Landed>]) {
        for (i, copy) in self.pull_in_lanes(serial, all, to) {
            if let Some(slot) = landed.get_mut(i) {
                *slot = copy;
            }
        }
    }

    /// Pulls `all` as [`Link::pull_some`] says, and gives each one's copy with its place, in any
    /// order. One Stop or an unplug ended leaves out.
    fn pull_in_lanes(
        &self,
        serial: &str,
        all: &[Alone<'_>],
        to: &Path,
    ) -> Vec<(usize, Option<Landed>)> {
        let lanes = self.lanes.min(all.len()).max(1);
        if lanes == 1 {
            self.pull_lane(serial, all, to)
        } else {
            // Each thread works for the same job, so it sees its Stop.
            let cancel = crate::job::Cancel::current();
            std::thread::scope(|s| {
                let lanes: Vec<_> = (0..lanes)
                    .map(|lane| {
                        let mine: Vec<Alone<'_>> =
                            all.iter().skip(lane).step_by(lanes).cloned().collect();
                        let cancel = cancel.clone();
                        s.spawn(move || {
                            let _job = cancel.enter();
                            self.pull_lane(serial, &mine, to)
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
    /// `tar` passed its test ([`Link::streams`]), the small files of each phone folder come in
    /// one `tar` stream (or a few, as long command lines need) instead of one request each, and
    /// are split into their files as they arrive: each written, hashed and timed as a copy is.
    /// A file the stream did not bring as listed (missing, cut short, another size or time, a
    /// link) is then copied alone, as [`Link::pull`] copies it. Big files, and every file on a
    /// phone whose `tar` is not to be trusted, are copied alone too.
    pub(crate) fn pull_listed(
        &self,
        serial: &str,
        files: &[Listed<'_>],
        to: &Path,
    ) -> Vec<Option<Landed>> {
        let places = destinations(files, to);
        let folders = stream_folders(files, &places);
        self.pull_streamed(serial, files, &places, &folders, to)
    }

    /// [`Link::pull_listed`] for files of any folders, few of each: each to its own path of
    /// `places`. The small ones come in one `tar` stream (or a few) of the folder all of them are
    /// below, so a folder of one or two files costs the phone no program of its own.
    pub(crate) fn pull_apart(
        &self,
        serial: &str,
        files: &[Listed<'_>],
        places: &[PathBuf],
    ) -> Vec<Option<Landed>> {
        let to = places.first().and_then(|p| p.parent());
        let places: Vec<Option<PathBuf>> = places.iter().cloned().map(Some).collect();
        let folders = stream_shared_folder(files, &places);
        self.pull_streamed(
            serial,
            files,
            &places,
            &folders,
            to.unwrap_or(Path::new("")),
        )
    }

    /// Pulls each of `files` to its path of `places`: those of `folders` in `tar` streams on a phone
    /// whose `tar` is to be trusted, and what a stream did not bring, with all the others, alone.
    fn pull_streamed(
        &self,
        serial: &str,
        files: &[Listed<'_>],
        places: &[Option<PathBuf>],
        folders: &BTreeMap<&str, Vec<usize>>,
        to: &Path,
    ) -> Vec<Option<Landed>> {
        let mut landed: Vec<Option<Landed>> = Vec::with_capacity(files.len());
        landed.resize_with(files.len(), || None);
        if !folders.is_empty() && self.streams(serial) {
            let mut go_on = self.go_on(serial);
            let went_on = for_each_stream_part(folders, files, |dir, part| {
                let streamed = self.stream(serial, dir, part, files, places, &mut go_on);
                place_copies(&mut landed, streamed.at, streamed.copies);
                !streamed.halted
            });
            if !went_on {
                return landed;
            }
        }
        let rest: Vec<Alone<'_>> = files
            .iter()
            .zip(places)
            .enumerate()
            .filter(|(i, _)| landed.get(*i).is_some_and(Option::is_none))
            .map(|(i, (file, place))| (i, file.remote, place.clone()))
            .collect();
        self.pull_some(serial, &rest, to, &mut landed);
        landed
    }

    /// One `tar` stream of the files `part` of `files` (below the phone folder `dir`), each to its
    /// path of `places`, split as it arrives (see [`tar::split`]). Gives each copy that came as listed, with its place;
    /// the others are for [`Link::pull_listed`] to copy alone. Never handed to adb.exe: copying
    /// each file alone is how a stream that failed is made good.
    fn stream(
        &self,
        serial: &str,
        dir: &str,
        part: &[usize],
        files: &[Listed<'_>],
        places: &[Option<PathBuf>],
        go_on: &mut dyn FnMut() -> bool,
    ) -> Streamed {
        let started = Instant::now();
        let (wants, at) = tar_wants(dir, part, files, places);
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
            at,
            copies,
            halted: halted || matches!(ended, Err(Miss::Halted)),
        }
    }

    /// Pulls `all` one after another on one sync connection, as [`Link::pull_some`] says. The next
    /// files are asked for while one comes, so the phone sends them with no wait between.
    fn pull_lane(
        &self,
        serial: &str,
        all: &[Alone<'_>],
        to: &Path,
    ) -> Vec<(usize, Option<Landed>)> {
        let mut conn = self.take_kept(serial);
        let mut go_on = self.go_on(serial);
        let mut landed = Vec::with_capacity(all.len());
        // Files up to here are asked for one at a time.
        let mut one_by_one = 0;
        for (at, &(i, remote, ref dest)) in all.iter().enumerate() {
            let started = Instant::now();
            let shown = dest.as_deref().unwrap_or(to).to_string_lossy();
            let args = words(&["-s", serial, "pull", "-a", remote, &shown]);
            let got = match dest {
                Some(dest) => {
                    let mut fetch = |ahead: usize| {
                        // With the files after it, up to one this connection does not copy.
                        let asked = all
                            .iter()
                            .skip(at)
                            .take(ahead)
                            .map_while(|(_, remote, dest)| dest.as_ref().map(|_| *remote));
                        self.on_sync(&mut conn, serial, |sync| {
                            sync.ask(asked.clone())?;
                            fetch_on(sync, remote, dest, &mut go_on)
                        })
                    };
                    match at >= one_by_one && at.saturating_add(1) < all.len() {
                        true => match fetch(AHEAD) {
                            // A later file the phone refuses ends the connection, and can take
                            // this one's bytes with it.
                            Err(Miss::Failed(_)) => {
                                one_by_one = at.saturating_add(AHEAD);
                                fetch(1)
                            }
                            got => got,
                        },
                        false => fetch(1),
                    }
                }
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
    /// answer from the phone is tried once more on a new connection. One the phone answered (no
    /// such file, not a plain file) would fail the same way again, and is not. After any error `conn` is dropped: the phone ends
    /// sync mode after a failure.
    fn on_sync<T>(
        &self,
        conn: &mut Option<SyncConn>,
        serial: &str,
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
        if kept && !answered && matches!(done, Err(Miss::Failed(_))) {
            *conn = None;
            done = job(conn.insert(SyncConn::open(&self.server, serial)?));
        }
        if done.is_err() {
            *conn = None;
        }
        done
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
            let sent = self.on_sync(&mut conn, serial, |sync| {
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
            let done = self.on_sync(&mut conn, serial, |sync| {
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

/// A file to pull alone: its place in the whole pull, its phone path and where it goes, None when
/// its name cannot be a file name here.
type Alone<'a> = (usize, &'a str, Option<PathBuf>);

/// Where each of `files` goes in the folder `to`, as [`destination`] says.
fn destinations(files: &[Listed<'_>], to: &Path) -> Vec<Option<PathBuf>> {
    files
        .iter()
        .map(|f| destination(files.len(), f.remote, to))
        .collect()
}

/// The name `tar` gets for the phone file `remote` when it runs in the phone folder `dir`: None
/// when the file is not below it, or `tar` could take the name for one of its options.
fn name_below<'a>(dir: &str, remote: &'a str) -> Option<&'a str> {
    let name = remote.strip_prefix(dir)?.strip_prefix('/')?;
    (!name.starts_with('-') && tar::safe_name(name.as_bytes())).then_some(name)
}

/// The files of `files` a stream may carry, by their phone folder: small, with a path of `places`
/// to go to and a name `tar` can be given, in a folder with enough of them to be worth a stream of
/// its own.
fn stream_folders<'a>(
    files: &[Listed<'a>],
    places: &[Option<PathBuf>],
) -> BTreeMap<&'a str, Vec<usize>> {
    let mut folders: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (i, (file, place)) in files.iter().zip(places).enumerate() {
        if let Some((dir, _)) = file.remote.rsplit_once('/')
            && file.size <= STREAM_MOST
            && !dir.is_empty()
            && name_below(dir, file.remote).is_some()
            && place.is_some()
        {
            folders.entry(dir).or_default().push(i);
        }
    }
    // Each folder is a stream of its own, so one with fewer small files than a stream is
    // worth has them copied alone.
    folders.retain(|_, all| all.len() >= STREAM_LEAST);
    folders
}

/// The files of `files` one stream may carry together, as [`stream_folders`] says, under the phone
/// folder all of them are below. None when they are too few, or in no one folder.
fn stream_shared_folder<'a>(
    files: &[Listed<'a>],
    places: &[Option<PathBuf>],
) -> BTreeMap<&'a str, Vec<usize>> {
    let small: Vec<(usize, &str)> = files
        .iter()
        .zip(places)
        .enumerate()
        .filter(|(_, (file, place))| file.size <= STREAM_MOST && place.is_some())
        .map(|(i, (file, _))| (i, file.remote))
        .collect();
    let folder = |remote: &'a str| remote.rsplit_once('/').map_or("", |(dir, _)| dir);
    let mut dirs = small.iter().map(|&(_, remote)| folder(remote));
    let Some(first) = dirs.next() else {
        return BTreeMap::new();
    };
    let shared = dirs.fold(first, |shared, dir| {
        let mut shared = shared;
        while !(dir == shared || dir.strip_prefix(shared).is_some_and(|r| r.starts_with('/'))) {
            shared = folder(shared);
        }
        shared
    });
    let all: Vec<usize> = small
        .into_iter()
        .filter(|(_, remote)| name_below(shared, remote).is_some())
        .map(|(i, _)| i)
        .collect();
    if shared.is_empty() || all.len() < STREAM_LEAST {
        return BTreeMap::new();
    }
    BTreeMap::from([(shared, all)])
}

/// Visits each `tar` stream `files` into `to` needs, as its phone folder and the files (their
/// places in `files`) its part carries, until `visit` returns false. True when every part was
/// visited.
fn for_each_stream_part<'a>(
    folders: &BTreeMap<&'a str, Vec<usize>>,
    files: &[Listed<'a>],
    mut visit: impl FnMut(&'a str, &[usize]) -> bool,
) -> bool {
    for (&dir, all) in folders {
        for part in stream_parts(dir, all, files) {
            if !visit(dir, part) {
                return false;
            }
        }
    }
    true
}

/// Puts the copies a stream brought in `landed` at the places `at` gives, in the same order.
fn place_copies(
    landed: &mut [Option<Landed>],
    at: impl IntoIterator<Item = usize>,
    copies: impl IntoIterator<Item = Option<Landed>>,
) {
    for (i, copy) in at.into_iter().zip(copies) {
        if let Some(slot) = landed.get_mut(i) {
            *slot = copy;
        }
    }
}

/// What a stream of the files `part` of `files`, below the phone folder `dir`, asks for, each with
/// its path of `places`, and each one's place in `files`.
fn tar_wants(
    dir: &str,
    part: &[usize],
    files: &[Listed<'_>],
    places: &[Option<PathBuf>],
) -> (Vec<tar::Want>, Vec<usize>) {
    let mut wants = Vec::with_capacity(part.len());
    let mut at = Vec::with_capacity(part.len());
    for &i in part {
        let Some(file) = files.get(i) else { continue };
        let (Some(Some(dest)), Some(name)) = (places.get(i), name_below(dir, file.remote)) else {
            continue;
        };
        wants.push(tar::Want {
            name: name.as_bytes().to_vec(),
            size: file.size,
            mtime: file.mtime,
            dest: dest.clone(),
        });
        at.push(i);
    }
    (wants, at)
}

/// Gives what a phone's `tar` sends for some names below a phone folder, or None.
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
    let places = destinations(files, to);
    split_streams(files, &places, &stream_folders(files, &places), open)
}

/// The same for the streams of [`Link::pull_apart`], each file to its own path of `to`.
#[doc(hidden)]
pub fn pull_apart_by_streams(
    files: &[Listed<'_>],
    to: &[PathBuf],
    open: &mut OpenTar<'_>,
) -> Vec<Option<Landed>> {
    let places: Vec<Option<PathBuf>> = to.iter().cloned().map(Some).collect();
    split_streams(files, &places, &stream_shared_folder(files, &places), open)
}

fn split_streams(
    files: &[Listed<'_>],
    places: &[Option<PathBuf>],
    folders: &BTreeMap<&str, Vec<usize>>,
    open: &mut OpenTar<'_>,
) -> Vec<Option<Landed>> {
    let mut landed: Vec<Option<Landed>> = Vec::with_capacity(files.len());
    landed.resize_with(files.len(), || None);
    let _ = for_each_stream_part(folders, files, |dir, part| {
        let (wants, at) = tar_wants(dir, part, files, places);
        let names: Vec<String> = wants
            .iter()
            .map(|w| String::from_utf8_lossy(&w.name).into_owned())
            .collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let Some(stream) = open(dir, &names) else {
            return true;
        };
        let mut copies: Vec<Option<Landed>> = Vec::with_capacity(wants.len());
        copies.resize_with(wants.len(), || None);
        // A stream that breaks keeps what came whole before the break, as on a phone.
        let _ = tar::split(stream, &wants, &mut copies);
        place_copies(&mut landed, at, copies);
        true
    });
    landed
}

/// What one `tar` stream brought: the copies, where they go in the pull, and whether Stop or an
/// unplug ended it.
struct Streamed {
    at: Vec<usize>,
    copies: Vec<Option<Landed>>,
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

/// The `tar` line that sends the files `names` below the phone folder `dir`, its error output
/// thrown away as it would come in the stream.
fn tar_line<S: AsRef<str>>(dir: &str, names: impl Iterator<Item = S>) -> String {
    let mut line = format!("tar -cf - -C {}", sh_quote(dir));
    for name in names {
        line.push(' ');
        line += &sh_quote(name.as_ref());
    }
    line + " 2>/dev/null"
}

/// The files `all` of `files`, all below the phone folder `dir`, cut into parts whose `tar` line
/// fits in [`LINE`] bytes (Android 6 refuses longer ones). A part holds at least one file.
fn stream_parts<'a>(dir: &str, all: &'a [usize], files: &[Listed<'_>]) -> Vec<&'a [usize]> {
    let head = tar_line::<&str>(dir, std::iter::empty()).len();
    let mut parts = Vec::new();
    let (mut first, mut len) = (0usize, head);
    for (at, &i) in all.iter().enumerate() {
        let name = files
            .get(i)
            .and_then(|f| name_below(dir, f.remote))
            .unwrap_or_default();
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

/// Copies the phone file `remote` to `dest` on `sync`, hashing its bytes as they are written.
/// On any error nothing is left at `dest`.
fn fetch_on(
    sync: &mut SyncConn,
    remote: &str,
    dest: &Path,
    go_on: &mut dyn FnMut() -> bool,
) -> Got<Landed> {
    let mut copy = Tee::new(crate::disk::create_copy(dest)?, true);
    let got = sync.recv(remote, &mut copy, go_on);
    let (file, sum) = copy.finish();
    let got = got.and_then(|stat| {
        let time = UNIX_EPOCH + Duration::from_secs(stat.mtime.into());
        file.set_modified(time)?;
        Ok(Landed {
            file,
            sum: sum.unwrap_or_default(),
        })
    });
    if got.is_err() {
        let _ = fs::remove_file(dest);
    }
    got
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
    use crate::phone::wire::fake::{FakeServer, Fault, SERIAL, TIME};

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
    fn a_quick_answer_with_a_truncated_exit_packet_is_cut_off() {
        let fake = FakeServer::start(&[], true);
        fake.fail_with(Fault::CutExit);
        let link = link(&fake);

        let quick = link.quick(
            SERIAL,
            Line::Shell("echo 0123456789"),
            QUICK,
            MAX_QUICK_OUTPUT,
        );

        assert_eq!(quick.unwrap_err().kind(), ErrorKind::UnexpectedEof);
        assert_eq!(link.took_over(), 0);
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

    /// The phone sends each file only once it was asked for the next, so the test would hang if a
    /// request waited for the file before it.
    #[test]
    fn the_next_files_are_asked_for_while_one_comes() {
        let files: Vec<(String, Vec<u8>)> = (0..100)
            .map(|i| format!("{i}.jpg"))
            .chain(["last".into()])
            .enumerate()
            .map(|(i, name)| (format!("/sdcard/D/{name}"), vec![i as u8; 1000 + i]))
            .collect();
        let on_phone: Vec<(&str, &[u8])> = files
            .iter()
            .map(|(p, b)| (p.as_str(), b.as_slice()))
            .collect();
        let fake = FakeServer::start(&on_phone, true);
        fake.fail_with(Fault::WaitsForNext);
        let link = link(&fake);
        let dir = tempfile::tempdir().unwrap();
        let remotes: Vec<&str> = files.iter().map(|(p, _)| p.as_str()).collect();

        let landed = link.pull(SERIAL, &remotes, dir.path());

        for ((remote, bytes), copy) in files.iter().zip(&landed) {
            let at = dir.path().join(remote.rsplit_once('/').unwrap().1);
            assert_eq!(&fs::read(&at).unwrap(), bytes, "{remote}");
            let sum = crate::backup::sha256(&at).unwrap();
            assert_eq!(copy.as_ref().unwrap().sum, sum, "{remote}");
        }
        assert_eq!(fake.syncs.load(Ordering::Relaxed), 1);
        assert_eq!(fake.recvs.load(Ordering::Relaxed), files.len());
        assert_eq!(link.took_over(), 0);
    }

    /// The files asked for ahead are asked for again on a new connection, and none gets the bytes
    /// of another.
    #[test]
    fn files_after_one_the_phone_refuses_still_come_each_with_its_own_bytes() {
        let files: Vec<(String, Vec<u8>)> = (0..40)
            .map(|i| (format!("/sdcard/D/{i}.jpg"), vec![i as u8; 10 + i]))
            .collect();
        let gone = [0, 7, 8, 39];
        let on_phone: Vec<(&str, &[u8])> = files
            .iter()
            .enumerate()
            .filter(|(i, _)| !gone.contains(i))
            .map(|(_, (p, b))| (p.as_str(), b.as_slice()))
            .collect();
        let fake = FakeServer::start(&on_phone, true);
        let link = link(&fake);
        let dir = tempfile::tempdir().unwrap();
        let remotes: Vec<&str> = files.iter().map(|(p, _)| p.as_str()).collect();

        let landed = link.pull(SERIAL, &remotes, dir.path());

        for (i, (_, bytes)) in files.iter().enumerate() {
            let got = fs::read(dir.path().join(format!("{i}.jpg"))).ok();
            assert_eq!(got.as_ref(), (!gone.contains(&i)).then_some(bytes), "{i}");
            assert_eq!(landed[i].is_some(), !gone.contains(&i), "{i}");
        }
        // Only the files that are not there went to adb.exe.
        assert_eq!(link.took_over(), gone.len());
    }

    #[test]
    fn stop_while_files_were_asked_for_ahead_keeps_no_half_file() {
        let big = vec![1u8; 3 * DATA_MAX];
        let names: Vec<String> = (0..20).map(|i| format!("/sdcard/D/{i}.jpg")).collect();
        let on_phone: Vec<(&str, &[u8])> =
            names.iter().map(|n| (n.as_str(), big.as_slice())).collect();
        let fake = FakeServer::start(&on_phone, true);
        let link = link(&fake);
        let dir = tempfile::tempdir().unwrap();
        let remotes: Vec<&str> = names.iter().map(String::as_str).collect();
        let cancel = crate::job::Cancel::new();
        let job = cancel.enter();
        cancel.stop();

        let landed = link.pull(SERIAL, &remotes, dir.path());

        assert!(landed.iter().all(Option::is_none));
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
        assert_eq!(link.took_over(), 0);
        // The connection, with files still to come on it, is not used again.
        drop(job);
        link.pull(SERIAL, &remotes[..1], &dir.path().join("one"));
        assert_eq!(fs::read(dir.path().join("one")).unwrap(), big);
        assert_eq!(fake.syncs.load(Ordering::Relaxed), 2);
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

    /// Files of three folders, a name the same in each, one too big for a stream and one `tar` would
    /// take for an option, and a place for each in `dir`.
    fn apart(dir: &Path) -> (Vec<(String, Vec<u8>)>, Vec<PathBuf>) {
        let files: Vec<(String, Vec<u8>)> = [
            "Music/A/cover.jpg",
            "Music/B/cover.jpg",
            "Music/B/it's é.txt",
            "Music/-C/cover.jpg",
            "Notes/n.txt",
        ]
        .iter()
        .enumerate()
        .map(|(i, name)| (format!("/sdcard/{name}"), vec![i as u8 + 1; 10 + i]))
        .chain([(
            "/sdcard/Music/A/big.bin".into(),
            vec![9; STREAM_MOST as usize + 1],
        )])
        .collect();
        let to = (0..files.len())
            .map(|i| dir.join(format!("one-{i}")))
            .collect();
        (files, to)
    }

    #[test]
    fn small_files_of_many_folders_come_in_one_stream_each_to_its_own_place() {
        use crate::phone::wire::fake::Tar;
        let dir = tempfile::tempdir().unwrap();
        let (files, to) = apart(dir.path());
        let fake = fake_with(&files, Tar::Good);
        let link = link(&fake);

        let landed = link.pull_apart(SERIAL, &listed(&files), &to);

        for (((remote, bytes), at), copy) in files.iter().zip(&to).zip(&landed) {
            assert_eq!(&fs::read(at).unwrap(), bytes, "{remote}");
            let sum = crate::backup::sha256(at).unwrap();
            assert_eq!(copy.as_ref().unwrap().sum, sum, "{remote}");
        }
        assert_eq!(names_in(dir.path()).len(), files.len());
        let lines = fake.lines.lock().unwrap();
        let streams: Vec<&String> = lines.iter().filter(|l| l.starts_with("tar")).collect();
        assert_eq!(
            streams,
            [
                "tar -cf - -C '/sdcard' 'Music/A/cover.jpg' 'Music/B/cover.jpg' \
                 'Music/B/it'\\''s é.txt' 'Music/-C/cover.jpg' 'Notes/n.txt' 2>/dev/null"
            ]
        );
        assert_eq!(fake.recvs.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn a_stream_of_many_folders_that_is_wrong_in_any_way_still_brings_each_file_whole() {
        use crate::phone::wire::fake::Tar;
        for tar in [
            Tar::Missing,
            Tar::Old,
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
            let top = tempfile::tempdir().unwrap();
            let dir = top.path().join("in");
            fs::create_dir(&dir).unwrap();
            let (files, to) = apart(&dir);
            let fake = fake_with(&files, tar);
            let link = link(&fake);

            link.pull_apart(SERIAL, &listed(&files), &to);

            for ((remote, bytes), at) in files.iter().zip(&to) {
                assert_eq!(&fs::read(at).unwrap(), bytes, "{tar:?}: {remote}");
            }
            assert_eq!(names_in(top.path()), ["in"], "{tar:?}");
            assert_eq!(names_in(&dir).len(), files.len(), "{tar:?}");
        }
    }

    #[test]
    fn files_that_share_no_folder_or_are_few_are_not_streamed() {
        let shared = |remotes: &[&str]| {
            let files: Vec<Listed> = remotes
                .iter()
                .map(|remote| Listed {
                    remote,
                    size: 1,
                    mtime: 0,
                })
                .collect();
            let places = vec![Some(PathBuf::new()); files.len()];
            stream_shared_folder(&files, &places)
                .into_iter()
                .map(|(dir, all)| (dir.to_string(), all))
                .collect::<Vec<_>>()
        };
        assert!(shared(&[]).is_empty());
        assert!(shared(&["/s/a/1", "/s/a/2", "/s/a/3"]).is_empty());
        assert!(shared(&["/s/a/1", "/s/a/2", "/s/a/3", "/t/a/4"]).is_empty());
        assert_eq!(
            shared(&["/s/a/1", "/s/a/2", "/s/ab/3", "/s/a/c/4"]),
            [("/s".to_string(), vec![0, 1, 2, 3])]
        );
        // The third would be an option to tar.
        assert!(shared(&["/s/1", "/s/2", "/s/-x/3", "/s/4"]).is_empty());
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
    }
}
