//! The adb server's own protocol, spoken over its local port the way adb.exe speaks it, so a
//! command costs a message instead of a new adb.exe. Nothing here falls back to adb.exe: every
//! failure is a [`Miss`], and `phone::link` hands that command to adb.exe.
//!
//! The protocol is AOSP's, as adb's own notes give it:
//! - OVERVIEW.TXT: a request is its length in four hex digits, then its text. The server answers
//!   `OKAY`, or `FAIL` and a reason in the same hex-length form. After `host:transport:<serial>`
//!   is answered `OKAY`, every later request on that connection goes to the phone.
//! - SERVICES.TXT: `host:devices-l` and `host-serial:<serial>:get-state` answer `OKAY`, then their
//!   text in hex-length form, and the server closes the connection. `host:track-devices` answers
//!   `OKAY` and the list of devices in the same form, then keeps the connection open and sends
//!   the list again each time it changes. `shell:<command>` runs a
//!   command and gives what it prints until the connection closes. `sync:` starts the file
//!   service.
//! - SYNC.TXT: in sync mode a request is a 4-byte id, a 4-byte little-endian length, then that
//!   many bytes. `STAT` answers mode, size and time. `RECV` answers `DATA` chunks of at most 64 KB
//!   and ends with `DONE`. `SEND` takes `<path>,<mode>`, then `DATA` chunks, then `DONE` whose
//!   length is the file's time, and answers `OKAY` or `FAIL`.
//!
//! Those notes are at <https://android.googlesource.com/platform/system/core/+/refs/tags/android-10.0.0_r1/adb/OVERVIEW.TXT>
//! (and `SERVICES.TXT`, `SYNC.TXT` beside it); the adb code now lives in
//! <https://android.googlesource.com/platform/packages/modules/adb/>. What the notes leave out
//! comes from the headers there: `shell_protocol.h` (shell protocol v2: a 1-byte id, a 4-byte
//! length, then the bytes; ids 1 stdout, 2 stderr, 3 exit) and `file_sync_protocol.h`
//! (`SYNC_DATA_MAX` 64 KB, paths of at most 1024 bytes, `QUIT`). `host-serial:<serial>:features`
//! and `exec:` are newer than those notes; a server or phone without them answers `FAIL`, and
//! adb.exe takes over.

// Numbers in this module come from the adb server or a phone, which can send anything:
// arithmetic that could overflow and indexing that could panic are refused here.
#![cfg_attr(
    not(test),
    warn(
        clippy::arithmetic_side_effects,
        clippy::indexing_slicing,
        clippy::cast_possible_truncation
    )
)]

use std::collections::BTreeMap;
use std::io::{self, ErrorKind, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Why the direct way did not do what was asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Miss {
    /// It failed, for the reason given: adb.exe may take over.
    Failed(String),
    /// Stop was pressed or the phone is gone: nothing should take over.
    Halted,
}

/// What the direct way gives, or why it did not.
pub(crate) type Got<T> = Result<T, Miss>;

fn failed(why: impl Into<String>) -> Miss {
    Miss::Failed(why.into())
}

impl From<io::Error> for Miss {
    fn from(e: io::Error) -> Self {
        failed(e.to_string())
    }
}

/// adb's own port for its server (OVERVIEW.TXT).
const PORT: u16 = 5037;

/// How long connecting to the server may take. A running server on this computer answers in
/// well under a millisecond; Windows takes two seconds to give up on a port nobody listens on.
const CONNECT_WITHIN: Duration = Duration::from_millis(500);

/// After the server could not be reached, how long every command goes straight to adb.exe
/// instead of trying again. adb.exe starts the server when it is not running.
const DOWN_FOR: Duration = Duration::from_secs(5);

/// How long one step of a request may wait for the server's answer.
const ANSWER_WITHIN: Duration = Duration::from_secs(15);

/// How long a write to the server may wait. A phone that stops reading must not hold a copy for
/// ever.
const WRITE_WITHIN: Duration = Duration::from_secs(60);

/// How long the last word on a sync connection (`QUIT`) may wait.
const QUIT_WITHIN: Duration = Duration::from_secs(2);

/// How long each read of a list of devices may wait once the list's first byte is there.
const TAR_NEWS_WITHIN: Duration = Duration::from_secs(2);

/// The longest text a host request may answer: the hex length allows no more.
const MOST_TEXT: usize = 0xFFFF;

/// A phone's `tar` test result and the connection that hears of any list since it was made.
#[derive(Debug)]
struct TarTest {
    passed: bool,
    news: TcpStream,
}

impl TarTest {
    /// True when no list read on `news` has left `serial` out or changed its state.
    fn still_holds(&mut self, serial: &str) -> bool {
        let wanted = format!("{serial}\tdevice");
        loop {
            if self.news.set_nonblocking(true).is_err() {
                return false;
            }
            let mut byte = [0; 1];
            match self.news.peek(&mut byte) {
                Ok(0) => return false,
                Ok(_) => {}
                Err(e) if e.kind() == ErrorKind::WouldBlock => return true,
                Err(_) => return false,
            }
            if self.news.set_nonblocking(false).is_err()
                || self.news.set_read_timeout(Some(TAR_NEWS_WITHIN)).is_err()
            {
                return false;
            }
            let Ok(list) = next_list(&mut self.news) else {
                return false;
            };
            if !list.lines().any(|line| line == wanted) {
                return false;
            }
        }
    }
}

/// The adb server on this computer.
#[derive(Debug)]
pub(crate) struct Server {
    /// Where it listens; None when adb.exe is set to reach some other server
    /// (`ADB_SERVER_SOCKET`), which the direct way does not follow.
    addr: Option<SocketAddr>,
    /// Until when it counts as not running, after a connection to it failed.
    down_until: Mutex<Option<Instant>>,
    /// Whether each phone's `tar` passed its test, with a connection opened before the test
    /// that hears of each later change to the list of devices.
    tar: Mutex<BTreeMap<String, TarTest>>,
}

impl Server {
    /// The server adb.exe uses: its port is 5037 unless `ANDROID_ADB_SERVER_PORT` says another,
    /// as adb.exe reads it too.
    pub(crate) fn local() -> Arc<Server> {
        static LOCAL: OnceLock<Arc<Server>> = OnceLock::new();
        LOCAL
            .get_or_init(|| {
                let port = std::env::var("ANDROID_ADB_SERVER_PORT")
                    .ok()
                    .and_then(|p| p.trim().parse().ok())
                    .unwrap_or(PORT);
                let elsewhere = std::env::var_os("ADB_SERVER_SOCKET").is_some();
                Arc::new(Server {
                    addr: (!elsewhere).then(|| SocketAddr::from((Ipv4Addr::LOCALHOST, port))),
                    down_until: Mutex::new(None),
                    tar: Mutex::new(BTreeMap::new()),
                })
            })
            .clone()
    }

    /// A server at `addr`, for tests.
    #[cfg(test)]
    pub(crate) fn at(addr: SocketAddr) -> Server {
        Server {
            addr: Some(addr),
            down_until: Mutex::new(None),
            tar: Mutex::new(BTreeMap::new()),
        }
    }

    /// Whether the phone `serial`'s `tar` passed its test, if the kept answer is still sure:
    /// no list read since left the phone out or changed its state. Also drops the answers of
    /// phones that are gone.
    pub(crate) fn kept_tar(&self, serial: &str) -> Option<bool> {
        let mut kept = self.tar.lock().unwrap_or_else(|e| e.into_inner());
        kept.retain(|serial, test| test.still_holds(serial));
        kept.get(serial).map(|test| test.passed)
    }

    /// Keeps whether the phone `serial`'s `tar` passed its test, with `news`, a connection
    /// following the list of devices that was opened before the test.
    pub(crate) fn keep_tar(&self, serial: &str, passed: bool, news: TcpStream) {
        self.tar
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(serial.to_string(), TarTest { passed, news });
    }

    /// Waits until a list, or its end, came on the connection kept for the phone `serial`.
    #[cfg(test)]
    pub(crate) fn tar_news_came(&self, serial: &str) {
        let kept = self.tar.lock().unwrap();
        let news = &kept[serial].news;
        news.set_nonblocking(false).unwrap();
        news.set_read_timeout(Some(ANSWER_WITHIN)).unwrap();
        let came = news.peek(&mut [0]).map_err(|e| e.kind());
        assert!(!matches!(
            came,
            Err(ErrorKind::WouldBlock | ErrorKind::TimedOut)
        ));
    }

    fn connect(&self) -> Got<TcpStream> {
        let addr = self
            .addr
            .ok_or_else(|| failed("adb is set to use another server"))?;
        let down = |until: Option<Instant>| {
            *self.down_until.lock().unwrap_or_else(|e| e.into_inner()) = until;
        };
        let was_down = *self.down_until.lock().unwrap_or_else(|e| e.into_inner());
        if was_down.is_some_and(|until| Instant::now() < until) {
            return Err(failed("the adb server was not running a moment ago"));
        }
        let socket = TcpStream::connect_timeout(&addr, CONNECT_WITHIN).inspect_err(|_| {
            down(Instant::now().checked_add(DOWN_FOR));
        })?;
        down(None);
        socket.set_nodelay(true)?;
        socket.set_read_timeout(Some(ANSWER_WITHIN))?;
        socket.set_write_timeout(Some(WRITE_WITHIN))?;
        Ok(socket)
    }

    /// The text the server answers to the host request `request`, such as `host:devices-l`.
    pub(crate) fn query(&self, request: &str) -> Got<String> {
        let mut socket = self.connect()?;
        ask(&mut socket, request)?;
        let bytes = read_block(&mut socket, MOST_TEXT)?;
        String::from_utf8(bytes).map_err(|_| failed("the answer was not text"))
    }

    /// A connection to the service `service` (`shell:...`, `exec:...`, `sync:`) on the phone
    /// `serial`, once the phone has taken it: what comes next is the service's own.
    pub(crate) fn open(&self, serial: &str, service: &str) -> Got<TcpStream> {
        let mut socket = self.connect()?;
        ask(&mut socket, &format!("host:transport:{serial}"))?;
        ask(&mut socket, service)?;
        Ok(socket)
    }

    /// A connection on which the server tells of each change to its list of devices
    /// (`host:track-devices`), once it has sent the list as it is now. Read each later list
    /// with [`next_list`]; the connection stays silent while nothing changes.
    pub(crate) fn follow(&self) -> Got<TcpStream> {
        let mut socket = self.connect()?;
        ask(&mut socket, "host:track-devices")?;
        next_list(&mut socket)?;
        socket.set_read_timeout(None)?;
        Ok(socket)
    }

    /// The features the phone `serial` and this server both have, such as `shell_v2`.
    pub(crate) fn features(&self, serial: &str) -> Got<Vec<String>> {
        let said = self.query(&format!("host-serial:{serial}:features"))?;
        Ok(said
            .trim()
            .split(',')
            .map(|f| f.trim().to_string())
            .collect())
    }
}

/// The next list of devices on a connection from [`Server::follow`]: Err once it closes.
pub(crate) fn next_list(socket: &mut TcpStream) -> Got<String> {
    let bytes = read_block(socket, MOST_TEXT)?;
    String::from_utf8(bytes).map_err(|_| failed("the answer was not text"))
}

/// Sends `request` in hex-length form and reads its `OKAY`.
fn ask(socket: &mut TcpStream, request: &str) -> Got<()> {
    if request.len() > MOST_TEXT {
        return Err(failed("the request is too long for the adb server"));
    }
    // One write, so the request goes in one packet.
    socket.write_all(format!("{:04x}{request}", request.len()).as_bytes())?;
    status(socket)
}

/// Reads `OKAY`, or `FAIL` and its reason.
fn status(socket: &mut impl Read) -> Got<()> {
    let mut word = [0; 4];
    socket.read_exact(&mut word)?;
    match &word {
        b"OKAY" => Ok(()),
        b"FAIL" => {
            let why = read_block(socket, MOST_TEXT)?;
            Err(failed(format!(
                "the adb server said: {}",
                String::from_utf8_lossy(&why)
            )))
        }
        _ => Err(failed(format!("unknown reply {word:?}"))),
    }
}

/// Reads a length in four hex digits, then that many bytes, at most `most`.
fn read_block(socket: &mut impl Read, most: usize) -> Got<Vec<u8>> {
    let mut hex = [0; 4];
    socket.read_exact(&mut hex)?;
    let len = std::str::from_utf8(&hex)
        .ok()
        .filter(|h| h.bytes().all(|b| b.is_ascii_hexdigit()))
        .and_then(|h| usize::from_str_radix(h, 16).ok())
        .ok_or_else(|| failed(format!("wrong length {hex:?}")))?;
    if len > most {
        return Err(failed(format!("wrong length {len}")));
    }
    let mut bytes = vec![0; len];
    socket.read_exact(&mut bytes)?;
    Ok(bytes)
}

/// Shell protocol v2's packet ids that a phone sends (`shell_protocol.h`).
const STDOUT: u8 = 1;
const STDERR: u8 = 2;
const EXIT: u8 = 3;

/// A packet header: the id, then the length in 4 little-endian bytes.
const HEADER: usize = 5;

/// Takes what a shell command prints out of its stream: as it comes on an old phone, or out of
/// shell protocol v2's packets on a phone that has it. Only standard output is kept, as the
/// app keeps only adb.exe's; an old phone mixes its errors in, and so does adb.exe there.
#[derive(Debug)]
pub(crate) struct Unpack {
    v2: bool,
    /// The header being read, and how much of it came.
    head: [u8; HEADER],
    have: usize,
    /// The packet being read, and how many of its bytes are still to come.
    id: u8,
    left: usize,
    /// The exit code, once the phone sent it.
    pub(crate) exit: Option<i32>,
}

impl Unpack {
    pub(crate) fn new(v2: bool) -> Self {
        Unpack {
            v2,
            head: [0; HEADER],
            have: 0,
            id: 0,
            left: 0,
            exit: None,
        }
    }

    /// Adds the command's own output in `bytes` to `out`. Err on a packet no phone sends.
    pub(crate) fn feed(&mut self, mut bytes: &[u8], out: &mut Vec<u8>) -> Got<()> {
        if !self.v2 {
            out.extend_from_slice(bytes);
            return Ok(());
        }
        while !bytes.is_empty() {
            if self.left > 0 {
                let (body, rest) = bytes.split_at(self.left.min(bytes.len()));
                match self.id {
                    STDOUT => out.extend_from_slice(body),
                    EXIT if self.exit.is_none() => self.exit = body.first().map(|&c| c.into()),
                    _ => {}
                }
                self.left = self.left.saturating_sub(body.len());
                bytes = rest;
                continue;
            }
            let room = HEADER.saturating_sub(self.have);
            let (part, rest) = bytes.split_at(room.min(bytes.len()));
            if let Some(slot) = self
                .head
                .get_mut(self.have..self.have.saturating_add(part.len()))
            {
                slot.copy_from_slice(part);
            }
            self.have = self.have.saturating_add(part.len());
            bytes = rest;
            if self.have == HEADER {
                let [id, a, b, c, d] = self.head;
                if !matches!(id, STDOUT | STDERR | EXIT) {
                    return Err(failed(format!("unknown packet {id}")));
                }
                self.id = id;
                self.left = usize::try_from(u32::from_le_bytes([a, b, c, d]))
                    .map_err(|_| failed("wrong length"))?;
                self.have = 0;
            }
        }
        Ok(())
    }
}

/// The most bytes in one sync `DATA` chunk (`SYNC_DATA_MAX`).
pub(crate) const DATA_MAX: usize = 64 * 1024;

/// The longest path a sync request takes, in bytes.
const PATH_MAX: usize = 1024;

/// A file's mode, size and time, as `STAT` gives them. A file the phone could not look at has
/// all three 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Stat {
    pub(crate) mode: u32,
    pub(crate) size: u32,
    pub(crate) mtime: u32,
}

/// The file-type bits of a mode, and the type of a plain file.
const TYPE: u32 = 0o170_000;
const FILE: u32 = 0o100_000;
const DIR: u32 = 0o040_000;

impl Stat {
    pub(crate) fn is_file(&self) -> bool {
        self.mode & TYPE == FILE
    }

    pub(crate) fn is_dir(&self) -> bool {
        self.mode & TYPE == DIR
    }
}

/// A connection in sync mode to one phone: one file request after another, until it is
/// dropped or a request fails. After a `FAIL` the phone ends sync mode, so a connection that
/// gave any error is never used again.
#[derive(Debug)]
pub(crate) struct SyncConn {
    socket: TcpStream,
    /// Bytes the phone has sent on this connection.
    heard: u64,
    /// See [`SyncConn::broke`].
    broke: bool,
}

/// How often a copy waiting for the phone looks at Stop and whether the phone is still there.
pub(crate) const LOOK: Duration = Duration::from_millis(250);

impl SyncConn {
    pub(crate) fn open(server: &Server, serial: &str) -> Got<SyncConn> {
        let socket = server.open(serial, "sync:")?;
        socket.set_read_timeout(Some(LOOK))?;
        Ok(SyncConn {
            socket,
            heard: 0,
            broke: false,
        })
    }

    /// How many bytes the phone has sent on this connection: a request that failed with none
    /// more heard failed on the connection, not on an answer from the phone.
    pub(crate) fn heard(&self) -> u64 {
        self.heard
    }

    /// True when the connection itself failed: it closed, or a read from it or a request of
    /// `stat` or `recv` on it gave an error. False when the phone only answered wrongly or this
    /// computer could not write the file. A `send` that could not write to it does not say so,
    /// as nothing sent is tried again for that.
    pub(crate) fn broke(&self) -> bool {
        self.broke
    }

    /// A sync request: its id, its length in 4 little-endian bytes, then `text`.
    fn request(id: &[u8; 4], text: &[u8]) -> Got<Vec<u8>> {
        if text.len() > PATH_MAX {
            return Err(failed("the path is too long for adb"));
        }
        let len = u32::try_from(text.len()).map_err(|_| failed("the path is too long"))?;
        let mut out = Vec::with_capacity(text.len().saturating_add(8));
        out.extend_from_slice(id);
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(text);
        Ok(out)
    }

    /// Fills `buf` from the phone. While the phone is silent `go_on` is asked: false halts.
    fn read_full(&mut self, buf: &mut [u8], go_on: &mut dyn FnMut() -> bool) -> Got<()> {
        let mut at = 0;
        while let Some(rest) = buf.get_mut(at..).filter(|r| !r.is_empty()) {
            match self.socket.read(rest) {
                Ok(0) => {
                    self.broke = true;
                    return Err(failed("the connection closed"));
                }
                Ok(n) => {
                    at = at.saturating_add(n);
                    self.heard = self.heard.saturating_add(n as u64);
                }
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                    if !go_on() {
                        return Err(Miss::Halted);
                    }
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => {
                    self.broke = true;
                    return Err(e.into());
                }
            }
        }
        Ok(())
    }

    /// The id and length of the phone's next answer.
    fn header(&mut self, go_on: &mut dyn FnMut() -> bool) -> Got<([u8; 4], u32)> {
        let mut head = [0; 8];
        self.read_full(&mut head, go_on)?;
        let [a, b, c, d, e, f, g, h] = head;
        Ok(([a, b, c, d], u32::from_le_bytes([e, f, g, h])))
    }

    /// The reason after a `FAIL` of `len` bytes, as the error it is.
    fn fail(&mut self, len: u32, go_on: &mut dyn FnMut() -> bool) -> Miss {
        let Some(len) = usize::try_from(len).ok().filter(|&l| l <= DATA_MAX) else {
            return failed("wrong length");
        };
        let mut why = vec![0; len];
        match self.read_full(&mut why, go_on) {
            Ok(()) => failed(format!("the phone said: {}", String::from_utf8_lossy(&why))),
            Err(miss) => miss,
        }
    }

    fn stat_answer(&mut self, go_on: &mut dyn FnMut() -> bool) -> Got<Stat> {
        let mut answer = [0; 16];
        self.read_full(&mut answer, go_on)?;
        let [
            i0,
            i1,
            i2,
            i3,
            m0,
            m1,
            m2,
            m3,
            s0,
            s1,
            s2,
            s3,
            t0,
            t1,
            t2,
            t3,
        ] = answer;
        if [i0, i1, i2, i3] != *b"STAT" {
            return Err(failed(format!("unknown reply {:?}", [i0, i1, i2, i3])));
        }
        Ok(Stat {
            mode: u32::from_le_bytes([m0, m1, m2, m3]),
            size: u32::from_le_bytes([s0, s1, s2, s3]),
            mtime: u32::from_le_bytes([t0, t1, t2, t3]),
        })
    }

    /// The mode, size and time of `path` on the phone.
    pub(crate) fn stat(&mut self, path: &str, go_on: &mut dyn FnMut() -> bool) -> Got<Stat> {
        let request = Self::request(b"STAT", path.as_bytes())?;
        if let Err(e) = self.socket.write_all(&request) {
            self.broke = true;
            return Err(e.into());
        }
        self.stat_answer(go_on)
    }

    /// Copies the phone file `path` into `out` and gives what `STAT` said of it. Both requests go
    /// at once, so the phone answers them in one round trip. `go_on` is asked while the phone
    /// is silent and after each chunk: false halts. Err when the copy did not end with the phone's `DONE`: what
    /// `out` got is then not the whole file. Err before any byte, too, when it is not a plain file.
    pub(crate) fn recv(
        &mut self,
        path: &str,
        out: &mut dyn Write,
        go_on: &mut dyn FnMut() -> bool,
    ) -> Got<Stat> {
        let mut both = Self::request(b"STAT", path.as_bytes())?;
        both.extend(Self::request(b"RECV", path.as_bytes())?);
        if let Err(e) = self.socket.write_all(&both) {
            self.broke = true;
            return Err(e.into());
        }
        let stat = self.stat_answer(go_on)?;
        // A link or a folder is left to adb.exe, which knows what to do with each, and so is a
        // file an old phone cannot describe (mode 0 for one of 4 GB or more): its bytes are not
        // read first. The connection is then out of step and must not be used again.
        if !stat.is_file() {
            return Err(failed("it is not a plain file"));
        }
        let mut chunk = vec![0; DATA_MAX];
        loop {
            let (id, len) = self.header(go_on)?;
            match &id {
                b"DATA" => {
                    let body = usize::try_from(len)
                        .ok()
                        .and_then(|len| chunk.get_mut(..len))
                        .ok_or_else(|| failed(format!("wrong length {len}")))?;
                    self.read_full(body, go_on)?;
                    out.write_all(body)?;
                    // Stop is seen between chunks too, not only while the phone is silent.
                    if !go_on() {
                        return Err(Miss::Halted);
                    }
                }
                b"DONE" => return Ok(stat),
                b"FAIL" => return Err(self.fail(len, go_on)),
                _ => return Err(failed(format!("unknown reply {id:?}"))),
            }
        }
    }

    /// Copies all of `from` to the phone file `path` with the mode `mode` and the time `mtime`.
    /// The phone makes the folders it needs. `go_on` is asked between chunks and while the
    /// phone is silent: false halts.
    pub(crate) fn send(
        &mut self,
        path: &str,
        mode: u32,
        mtime: u32,
        from: &mut dyn Read,
        go_on: &mut dyn FnMut() -> bool,
    ) -> Got<()> {
        let head = format!("{path},{mode}");
        self.socket
            .write_all(&Self::request(b"SEND", head.as_bytes())?)?;
        // One message for every chunk: its 8-byte head, then the file's bytes read in after it.
        let mut data = vec![0; DATA_MAX + 8];
        loop {
            let (header, body) = data
                .split_first_chunk_mut::<8>()
                .ok_or_else(|| failed("wrong length"))?;
            let n = match from.read(body) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => return Err(e.into()),
            };
            if !go_on() {
                return Err(Miss::Halted);
            }
            let [a, b, c, d] = u32::try_from(n)
                .map_err(|_| failed("wrong length"))?
                .to_le_bytes();
            *header = [b'D', b'A', b'T', b'A', a, b, c, d];
            let message = data
                .get(..n.saturating_add(8))
                .ok_or_else(|| failed("wrong length"))?;
            self.socket.write_all(message)?;
        }
        let mut done = b"DONE".to_vec();
        done.extend_from_slice(&mtime.to_le_bytes());
        self.socket.write_all(&done)?;
        let (id, len) = self.header(go_on)?;
        match &id {
            b"OKAY" => Ok(()),
            b"FAIL" => Err(self.fail(len, go_on)),
            _ => Err(failed(format!("unknown reply {id:?}"))),
        }
    }
}

impl SyncConn {
    /// How long a send waits for a phone that takes no data. Tests only.
    #[cfg(test)]
    pub(crate) fn limit_sends(&self, limit: Duration) {
        let _ = self.socket.set_write_timeout(Some(limit));
    }

    /// Closes the connection under it, as a restarted server would. Tests only.
    #[cfg(test)]
    pub(crate) fn cut(&self) {
        let _ = self.socket.shutdown(std::net::Shutdown::Both);
    }
}

impl Drop for SyncConn {
    /// Ends sync mode politely, as adb.exe does; the phone also copes with a connection that
    /// just closes. Not waited on for long: a phone that stopped reading, which ended a send,
    /// would hold Stop for another [`WRITE_WITHIN`].
    fn drop(&mut self) {
        let _ = self.socket.set_write_timeout(Some(QUIT_WITHIN));
        let _ = self.socket.write_all(b"QUIT\0\0\0\0");
    }
}

#[cfg(test)]
pub(crate) mod fake {
    //! A made-up adb server for tests: a local port that speaks the protocol above for phones
    //! made of files in memory, and can be told to misbehave in each way a real one might.

    use super::*;
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// What the fake server does wrong.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) enum Fault {
        None,
        /// Answers every request with four bytes that mean nothing.
        Nonsense,
        /// An old server: refuses requests it does not know (`features`).
        Old,
        /// Closes the connection as soon as a request comes.
        Hangs,
        /// Closes the connection half way through a file's bytes.
        CutMidFile,
        /// Closes the connection half way through a file's first bytes, once: the next
        /// connection is fine.
        CutMidFileOnce,
        /// Closes the connection half way through a file's bytes on the second `RECV`, once:
        /// the next connection is fine.
        CutMidFileSecondOnce,
        /// Closes the connection as soon as a `SEND` request comes.
        CutSend,
        /// Says a `DATA` chunk is longer than any may be.
        LongChunk,
        /// Sends a file without its last byte, then `DONE`.
        Short,
        /// Fails every `RECV` and `SEND`, as for a file the phone may not read.
        SyncFail,
        /// Sends a shell packet with an id no phone sends.
        BadPacket,
        /// Cuts a shell answer off half way.
        CutShell,
        /// Takes a `SEND` and then reads no more of it, as a phone that stalled.
        Stalls,
        /// Ends a connection following the list of devices as soon as it has sent the list.
        FollowEnds,
        /// Refuses to tell of changes to the list of devices.
        NoFollow,
        /// `STAT` gives mode 0 for a file it has, as an old phone does for one of 4 GB or more.
        NoMode,
    }

    /// What the fake phone's `tar` does.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) enum Tar {
        /// Sends what it is asked for, and leaves out a file it may not read, as Android 14's.
        Good,
        /// Reads every file: adb runs as root.
        Root,
        /// There is no `tar`: it sends nothing.
        Missing,
        /// Writes a header for a file it may not read and no data, as Android 9's.
        Old,
        /// Passes its test, but in a backup's stream writes the first file's header and no
        /// data, as Android 9's does for a file deleted after it was listed.
        Vanished,
        /// Closes the stream half way through the second file's data.
        CutMidFile,
        /// Leaves out the two blocks of zeros that end the archive.
        NoEnd,
        /// Sends a file nobody asked for after the first one.
        Extra,
        /// Leaves out the first file.
        Drop,
        /// Sends the first file under another name.
        Renamed,
        /// Sends the first file one byte short, its header saying so.
        WrongSize,
        /// Sends the first file with a time a second later than the phone lists.
        WrongTime,
        /// Sends the first file under a name that climbs out of its folder.
        Escape,
        /// Sends the first file's header with a wrong checksum.
        Garbage,
        /// Sends the first file twice.
        Twice,
        /// Sends the first file as a link.
        Link,
        /// Passes its test, but the phone is gone from the list of devices while it runs.
        LeavesInTest,
        /// Passes its test, but sends the list without the phone and then with it before
        /// each real `tar` line's answer, as a phone that left and came back.
        LeavesEachLine,
        /// Like `LeavesEachLine`, but its test fails once a real `tar` line ran.
        LeavesThenUntrusted,
        /// Passes its test, but closes every connection following the list of devices while
        /// it runs.
        EndsFollowInTest,
    }

    /// What the fake phone's package manager does.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub(crate) enum Pm {
        /// Takes and installs what it is sent.
        #[default]
        Good,
        /// An Android too old for `cmd`: it does not offer the feature.
        NoCmd,
        /// Says the session was made but gives no number.
        NoSession,
        /// Refuses to make a session.
        RefuseCreate,
        /// Refuses each installer as it is written.
        RefuseWrite,
        /// Says it took fewer bytes than it was sent.
        ShortCount,
        /// Reads half of an installer, then closes the connection.
        BreakMidFile,
        /// Refuses to install what was written.
        RefuseCommit,
        /// Refuses each installer, and cannot drop the session either.
        AbandonFails,
        /// Installs, but says nothing about it, as Android 7.0 does.
        SilentCommit,
        /// Waits for someone to answer on the phone before it commits, and Stop is pressed.
        CommitWaits,
        /// The cable is pulled in the middle of an installer.
        Unplugged,
    }

    /// The fake package manager and what it was asked.
    #[derive(Default)]
    pub(crate) struct Packages {
        pub(crate) pm: Pm,
        /// Each `cmd package` line, without those words.
        pub(crate) asked: Vec<String>,
        /// The installers written to the open session: name and bytes.
        pub(crate) written: Vec<(String, Vec<u8>)>,
        /// Whether a session is open.
        pub(crate) open: bool,
        /// The apps installed, each as its installers.
        pub(crate) installed: Vec<Vec<Vec<u8>>>,
        /// The job whose Stop is pressed while a commit waits.
        pub(crate) job: crate::job::Cancel,
        /// The phone is gone.
        pub(crate) gone: bool,
    }

    /// Answers `cmd package <line>`, reading an installer's bytes from `socket`.
    fn package(socket: &mut TcpStream, line: &str, packages: &Mutex<Packages>) -> io::Result<()> {
        let pm = packages.lock().unwrap().pm;
        packages.lock().unwrap().asked.push(line.to_string());
        let words: Vec<&str> = line.split(' ').collect();
        let say =
            |socket: &mut TcpStream, text: &str| socket.write_all(format!("{text}\n").as_bytes());
        let size = words
            .windows(2)
            .find(|w| w[0] == "-S")
            .and_then(|w| w[1].parse::<usize>().ok())
            .unwrap_or(0);
        let take = |socket: &mut TcpStream| -> io::Result<Vec<u8>> {
            let mut bytes = vec![0; size];
            socket.read_exact(&mut bytes)?;
            Ok(bytes)
        };
        match words[0] {
            "install-create" => match pm {
                Pm::RefuseCreate => say(socket, "Failure [INSTALL_FAILED_USER_RESTRICTED]"),
                Pm::NoSession => say(socket, "Success: created install session []"),
                _ => {
                    packages.lock().unwrap().open = true;
                    say(socket, "Success: created install session [1234]")
                }
            },
            "install-write" => {
                if matches!(pm, Pm::BreakMidFile | Pm::Unplugged) {
                    let mut half = vec![0; size / 2];
                    socket.read_exact(&mut half)?;
                    packages.lock().unwrap().gone = pm == Pm::Unplugged;
                    return Ok(());
                }
                let bytes = take(socket)?;
                match pm {
                    Pm::RefuseWrite | Pm::AbandonFails => {
                        say(socket, "Error: INSTALL_FAILED_INSUFFICIENT_STORAGE")
                    }
                    Pm::ShortCount => say(socket, &format!("Success: streamed {} bytes", size - 1)),
                    _ => {
                        let name = words[words.len() - 2].to_string();
                        packages.lock().unwrap().written.push((name, bytes));
                        say(socket, &format!("Success: streamed {size} bytes"))
                    }
                }
            }
            "install-commit" => match pm {
                Pm::RefuseCommit => say(socket, "Failure [INSTALL_FAILED_OLDER_SDK]"),
                Pm::CommitWaits => {
                    packages.lock().unwrap().job.stop();
                    // Nothing to say until someone answers: the app closes the connection.
                    socket.read(&mut [0]).map(drop)
                }
                _ => {
                    let mut p = packages.lock().unwrap();
                    let app = std::mem::take(&mut p.written);
                    p.installed.push(app.into_iter().map(|(_, b)| b).collect());
                    p.open = false;
                    drop(p);
                    match pm {
                        Pm::SilentCommit => Ok(()),
                        _ => say(socket, "Success"),
                    }
                }
            },
            "install-abandon" => match pm {
                Pm::AbandonFails => say(socket, "Exception occurred while dumping"),
                _ => {
                    let mut p = packages.lock().unwrap();
                    p.written.clear();
                    p.open = false;
                    drop(p);
                    say(socket, "Success")
                }
            },
            "install" => {
                if matches!(pm, Pm::BreakMidFile | Pm::Unplugged) {
                    let mut half = vec![0; size / 2];
                    socket.read_exact(&mut half)?;
                    packages.lock().unwrap().gone = pm == Pm::Unplugged;
                    return Ok(());
                }
                let bytes = take(socket)?;
                match pm {
                    Pm::RefuseCommit => say(socket, "Failure [INSTALL_FAILED_USER_RESTRICTED]"),
                    Pm::RefuseWrite => say(socket, "Failure [INSTALL_FAILED_INSUFFICIENT_STORAGE]"),
                    Pm::CommitWaits => {
                        packages.lock().unwrap().job.stop();
                        // Nothing to say until someone answers: the app closes the connection.
                        socket.read(&mut [0]).map(drop)
                    }
                    _ => {
                        packages.lock().unwrap().installed.push(vec![bytes]);
                        say(socket, "Success")
                    }
                }
            }
            _ => say(socket, "Unknown command"),
        }
    }

    /// How a fake phone answers a shell line: what it prints.
    pub(crate) type Answer = dyn Fn(&str, &Phone) -> Vec<u8> + Send + Sync;

    /// A phone the fake server serves.
    pub(crate) struct Phone {
        pub(crate) files: Mutex<BTreeMap<String, (Vec<u8>, u32)>>,
        /// Whether the phone has shell protocol v2.
        pub(crate) v2: bool,
        /// Answers a shell line: what it prints.
        pub(crate) shell: Box<Answer>,
    }

    /// The fake server: its port, and counts of what it was asked.
    pub(crate) struct FakeServer {
        pub(crate) addr: SocketAddr,
        pub(crate) phone: Arc<Phone>,
        /// Connections taken.
        pub(crate) connections: Arc<AtomicUsize>,
        /// Shell lines run, in order.
        pub(crate) lines: Arc<Mutex<Vec<String>>>,
        /// `RECV` requests answered.
        pub(crate) recvs: Arc<AtomicUsize>,
        /// Sync connections opened.
        pub(crate) syncs: Arc<AtomicUsize>,
        /// Connections following the list of devices, kept open.
        followers: Arc<Mutex<Vec<TcpStream>>>,
        fault: Arc<Mutex<Fault>>,
        tar: Arc<Mutex<Tar>>,
        /// The package manager, for installs sent as streams.
        pub(crate) packages: Arc<Mutex<Packages>>,
    }

    /// The serial the fake phone has.
    pub(crate) const SERIAL: &str = "fake-direct";

    /// The time the fake phone gives a file unless told another.
    pub(crate) const TIME: u32 = 1_700_000_000;

    impl FakeServer {
        /// A fake server for a phone holding `files`, each with the bytes given and [`TIME`],
        /// that answers `stat -c '%s %Y %n' '<path>'...` and `echo` lines.
        pub(crate) fn start(files: &[(&str, &[u8])], v2: bool) -> FakeServer {
            let phone = Phone {
                files: Mutex::new(
                    files
                        .iter()
                        .map(|(p, b)| (p.to_string(), (b.to_vec(), TIME)))
                        .collect(),
                ),
                v2,
                shell: Box::new(answer),
            };
            Self::serve(phone)
        }

        pub(crate) fn serve(phone: Phone) -> FakeServer {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let server = FakeServer {
                addr: listener.local_addr().unwrap(),
                phone: Arc::new(phone),
                connections: Arc::default(),
                lines: Arc::default(),
                recvs: Arc::default(),
                syncs: Arc::default(),
                followers: Arc::default(),
                fault: Arc::new(Mutex::new(Fault::None)),
                tar: Arc::new(Mutex::new(Tar::Good)),
                packages: Arc::default(),
            };
            let packages = server.packages.clone();
            let (phone, count, lines, recvs, syncs, followers, fault, tar) = (
                server.phone.clone(),
                server.connections.clone(),
                server.lines.clone(),
                server.recvs.clone(),
                server.syncs.clone(),
                server.followers.clone(),
                server.fault.clone(),
                server.tar.clone(),
            );
            std::thread::spawn(move || {
                for socket in listener.incoming() {
                    let Ok(socket) = socket else { return };
                    count.fetch_add(1, Ordering::Relaxed);
                    let (phone, lines, recvs, syncs, followers) = (
                        phone.clone(),
                        lines.clone(),
                        recvs.clone(),
                        syncs.clone(),
                        followers.clone(),
                    );
                    let fault = {
                        let mut fault = fault.lock().unwrap();
                        let now = *fault;
                        if matches!(now, Fault::CutMidFileOnce | Fault::CutMidFileSecondOnce) {
                            *fault = Fault::None;
                        }
                        now
                    };
                    let tar = *tar.lock().unwrap();
                    let packages = packages.clone();
                    std::thread::spawn(move || {
                        let kept = Kept {
                            packages: &packages,
                            lines: &lines,
                            recvs: &recvs,
                            syncs: &syncs,
                            followers: &followers,
                        };
                        let _ = serve_one(socket, &phone, fault, tar, kept);
                    });
                }
            });
            server
        }

        pub(crate) fn fail_with(&self, fault: Fault) {
            *self.fault.lock().unwrap() = fault;
        }

        /// Makes the phone's `tar` do as `tar` says from the next connection on.
        pub(crate) fn tar_is(&self, tar: Tar) {
            *self.tar.lock().unwrap() = tar;
        }

        pub(crate) fn server(&self) -> Server {
            Server::at(self.addr)
        }

        /// Sends the list of devices again on every connection following it, as a server does
        /// when a phone comes, goes or changes state.
        pub(crate) fn list_changed(&self) {
            self.list_is(&format!("{SERIAL}\tdevice\n"));
        }

        /// Sends `list` on every connection following the list of devices, in hex-length form.
        pub(crate) fn list_is(&self, list: &str) {
            let block = format!("{:04x}{list}", list.len());
            for socket in self.followers.lock().unwrap().iter_mut() {
                let _ = socket.write_all(block.as_bytes());
            }
        }

        /// Closes every connection following the list of devices, as a server that stops does.
        pub(crate) fn drop_followers(&self) {
            for socket in self.followers.lock().unwrap().drain(..) {
                let _ = socket.shutdown(std::net::Shutdown::Both);
            }
        }

        /// The file at `path` on the phone and its time.
        pub(crate) fn file(&self, path: &str) -> Option<(Vec<u8>, u32)> {
            self.phone.files.lock().unwrap().get(path).cloned()
        }
    }

    /// The fake phone's answer to `stat -c '%s %Y %n' '<path>'...; echo <end>` and to `echo`.
    pub(crate) fn answer(line: &str, phone: &Phone) -> Vec<u8> {
        let (cmd, end) = line.rsplit_once("; echo ").unwrap_or((line, ""));
        let mut out = String::new();
        if let Some(paths) = cmd.strip_prefix("stat -c '%s %Y %n' ") {
            let files = phone.files.lock().unwrap();
            for p in paths.split('\'').skip(1).step_by(2) {
                if let Some((bytes, time)) = files.get(p) {
                    out += &format!("{} {time} {p}\n", bytes.len());
                }
            }
        } else if let Some(said) = cmd.strip_prefix("echo ") {
            out += said;
            out += "\n";
        }
        if !end.is_empty() {
            out += end;
            out += "\n";
        }
        out.into_bytes()
    }

    fn read_request(socket: &mut TcpStream) -> io::Result<String> {
        let mut hex = [0; 4];
        socket.read_exact(&mut hex)?;
        let len = usize::from_str_radix(std::str::from_utf8(&hex).unwrap(), 16).unwrap();
        let mut text = vec![0; len];
        socket.read_exact(&mut text)?;
        Ok(String::from_utf8(text).unwrap())
    }

    fn okay_with(socket: &mut TcpStream, text: &str) -> io::Result<()> {
        socket.write_all(format!("OKAY{:04x}{text}", text.len()).as_bytes())
    }

    fn fail_with(socket: &mut TcpStream, why: &str) -> io::Result<()> {
        socket.write_all(format!("FAIL{:04x}{why}", why.len()).as_bytes())
    }

    /// What the fake server counts and keeps, shared by its connections.
    struct Kept<'a> {
        lines: &'a Mutex<Vec<String>>,
        recvs: &'a AtomicUsize,
        syncs: &'a AtomicUsize,
        followers: &'a Mutex<Vec<TcpStream>>,
        packages: &'a Mutex<Packages>,
    }

    /// The fake phone's line in `host:devices-l`.
    pub(crate) fn listed() -> String {
        format!(
            "{SERIAL}             device product:fake model:Fake_Phone device:fake transport_id:1\n"
        )
    }

    /// What the server answers `host:mdns:services`: one phone waiting to pair.
    pub(crate) const MDNS: &str = "adb-R58M-x\t_adb-tls-pairing._tcp\t192.168.1.5:37145\n";

    /// The list `host:track-devices` sends, serial and state only, in hex-length form.
    fn list_block() -> String {
        let list = format!("{SERIAL}\tdevice\n");
        format!("{:04x}{list}", list.len())
    }

    fn serve_one(
        mut socket: TcpStream,
        phone: &Phone,
        fault: Fault,
        tar: Tar,
        kept: Kept,
    ) -> io::Result<()> {
        let Kept {
            lines,
            recvs,
            syncs,
            followers,
            packages,
        } = kept;
        let request = read_request(&mut socket)?;
        match fault {
            Fault::Nonsense => return socket.write_all(b"WHAT"),
            Fault::Hangs => return Ok(()),
            _ => {}
        }
        if request == "host:devices-l" {
            return okay_with(&mut socket, &listed());
        }
        if request == "host:mdns:services" {
            return okay_with(&mut socket, MDNS);
        }
        if request == "host:track-devices" {
            if fault == Fault::NoFollow {
                return fail_with(&mut socket, "unknown host service");
            }
            if fault == Fault::FollowEnds {
                return socket.write_all(format!("OKAY{}", list_block()).as_bytes());
            }
            // Kept before the first list is read, so a change told after it reaches this one.
            let mut all = followers.lock().unwrap();
            socket.write_all(format!("OKAY{}", list_block()).as_bytes())?;
            all.push(socket);
            return Ok(());
        }
        if let Some(rest) = request.strip_prefix(&format!("host-serial:{SERIAL}:")) {
            return match rest {
                "get-state" if packages.lock().unwrap().gone => okay_with(&mut socket, "offline"),
                "get-state" => okay_with(&mut socket, "device"),
                "features" if fault == Fault::Old => fail_with(&mut socket, "unknown host service"),
                "features" if packages.lock().unwrap().pm == Pm::NoCmd => {
                    okay_with(&mut socket, "stat_v2")
                }
                "features" => okay_with(
                    &mut socket,
                    if phone.v2 {
                        "cmd,shell_v2,stat_v2"
                    } else {
                        "cmd"
                    },
                ),
                _ => fail_with(&mut socket, "unknown host service"),
            };
        }
        if request != format!("host:transport:{SERIAL}") {
            return fail_with(&mut socket, &format!("device '{request}' not found"));
        }
        socket.write_all(b"OKAY")?;
        let service = read_request(&mut socket)?;
        if service == "sync:" {
            syncs.fetch_add(1, Ordering::Relaxed);
            socket.write_all(b"OKAY")?;
            return sync(socket, phone, fault, recvs);
        }
        let (line, v2) = match (
            service.strip_prefix("shell,v2,raw:"),
            service.strip_prefix("shell:"),
            service.strip_prefix("exec:"),
        ) {
            (Some(line), _, _) if phone.v2 => (line, true),
            (None, Some(line), _) | (None, None, Some(line)) => (line, false),
            _ => return fail_with(&mut socket, "closed"),
        };
        lines.lock().unwrap().push(line.to_string());
        socket.write_all(b"OKAY")?;
        if let Some(rest) = line.strip_prefix("cmd package ") {
            return package(&mut socket, rest, packages);
        }
        let probe = line == crate::phone::tar::probe_line();
        if tar == Tar::LeavesInTest && probe {
            for follower in followers.lock().unwrap().iter_mut() {
                follower.write_all(b"0000")?;
            }
        }
        if tar == Tar::EndsFollowInTest && probe {
            for follower in followers.lock().unwrap().drain(..) {
                let _ = follower.shutdown(std::net::Shutdown::Both);
            }
        }
        let real_tar = !probe && line.starts_with("tar -cf - -C ");
        if matches!(tar, Tar::LeavesEachLine | Tar::LeavesThenUntrusted) && real_tar {
            let block = list_block();
            for follower in followers.lock().unwrap().iter_mut() {
                let _ = follower.write_all(b"0000");
                let _ = follower.write_all(block.as_bytes());
            }
        }
        let failed_before = tar == Tar::LeavesThenUntrusted
            && probe
            && lines
                .lock()
                .unwrap()
                .iter()
                .any(|l| l.starts_with("tar -cf - -C "));
        let mut out = if failed_before {
            crate::phone::tar::write::probe_answer(crate::phone::tar::write::Unreadable::HeaderOnly)
        } else {
            tar_answer(line, phone, tar).unwrap_or_else(|| (phone.shell)(line, phone))
        };
        if fault == Fault::CutShell {
            out.truncate(out.len() / 2);
            if !v2 {
                return socket.write_all(&out);
            }
        }
        if !v2 {
            return socket.write_all(&out);
        }
        let packet = |id: u8, bytes: &[u8]| {
            let mut p = vec![id];
            p.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
            p.extend_from_slice(bytes);
            p
        };
        // In two packets, with an error line between them that the app must not see.
        let (a, b) = out.split_at(out.len() / 2);
        socket.write_all(&packet(STDOUT, a))?;
        socket.write_all(&packet(STDERR, b"warning: on stderr\n"))?;
        if fault == Fault::BadPacket {
            return socket.write_all(&packet(9, b"?"));
        }
        socket.write_all(&packet(STDOUT, b))?;
        if fault == Fault::CutShell {
            return Ok(());
        }
        socket.write_all(&packet(EXIT, &[0]))
    }

    /// What the phone's `tar` sends for `line`, when `line` runs it.
    fn tar_answer(line: &str, phone: &Phone, tar: Tar) -> Option<Vec<u8>> {
        use crate::phone::tar::write::{Unreadable, end, file, header};
        if line == crate::phone::tar::probe_line() {
            return Some(match tar {
                Tar::Missing => Vec::new(),
                Tar::Old => crate::phone::tar::write::probe_answer(Unreadable::HeaderOnly),
                Tar::Root => crate::phone::tar::write::probe_answer(Unreadable::Read),
                _ => crate::phone::tar::write::probe_answer(Unreadable::Skipped),
            });
        }
        let words = line
            .strip_prefix("tar -cf - -C ")?
            .strip_suffix(" 2>/dev/null")?;
        if tar == Tar::Missing {
            return Some(Vec::new());
        }
        let words = unquote(words);
        let (dir, names) = words.split_first()?;
        let files = phone.files.lock().unwrap();
        let mut out = Vec::new();
        for (i, name) in names.iter().enumerate() {
            // A file the phone does not have is left out, as tar leaves out one it cannot read.
            let Some((bytes, time)) = files.get(&format!("{dir}/{name}")) else {
                continue;
            };
            let time = u64::from(*time);
            let first = i == 0;
            match tar {
                Tar::Vanished if first => {
                    out.extend(header(name.as_bytes(), b'0', bytes.len() as u64, time))
                }
                Tar::CutMidFile if i == 1.min(names.len() - 1) => {
                    out.extend(header(name.as_bytes(), b'0', bytes.len() as u64, time));
                    out.extend(&bytes[..bytes.len() / 2]);
                    return Some(out);
                }
                Tar::Drop if first => {}
                Tar::Renamed if first => out.extend(file(&format!("{name}.old"), bytes, time)),
                Tar::WrongSize if first => {
                    out.extend(file(name, &bytes[..bytes.len().saturating_sub(1)], time))
                }
                Tar::WrongTime if first => out.extend(file(name, bytes, time + 1)),
                Tar::Escape if first => out.extend(file(&format!("../{name}"), bytes, time)),
                Tar::Garbage if first => {
                    let mut entry = file(name, bytes, time);
                    entry[148] ^= 1;
                    out.extend(entry);
                }
                Tar::Twice if first => {
                    out.extend(file(name, bytes, time));
                    out.extend(file(name, bytes, time));
                }
                Tar::Link if first => out.extend(header(name.as_bytes(), b'2', 0, time)),
                Tar::Extra if first => {
                    out.extend(file(name, bytes, time));
                    out.extend(file("extra.jpg", b"not asked for", time));
                }
                _ => out.extend(file(name, bytes, time)),
            }
        }
        if tar != Tar::NoEnd {
            out.extend(end());
        }
        Some(out)
    }

    /// The words of a shell line made with `sh_quote`, unquoted.
    fn unquote(line: &str) -> Vec<String> {
        let mut words = Vec::new();
        let mut word = String::new();
        let mut chars = line.chars();
        let mut inside = false;
        let mut any = false;
        while let Some(c) = chars.next() {
            match c {
                '\'' => {
                    inside = !inside;
                    any = true;
                }
                '\\' if !inside => {
                    word.extend(chars.next());
                }
                ' ' if !inside => {
                    if any {
                        words.push(std::mem::take(&mut word));
                        any = false;
                    }
                }
                c => {
                    word.push(c);
                    any = true;
                }
            }
        }
        if any {
            words.push(word);
        }
        words
    }

    fn sync(
        mut socket: TcpStream,
        phone: &Phone,
        fault: Fault,
        recvs: &AtomicUsize,
    ) -> io::Result<()> {
        loop {
            let mut head = [0; 8];
            socket.read_exact(&mut head)?;
            let len = u32::from_le_bytes(head[4..].try_into().unwrap()) as usize;
            let mut text = vec![0; len];
            socket.read_exact(&mut text)?;
            let text = String::from_utf8(text).unwrap();
            let status = |socket: &mut TcpStream, id: &[u8; 4], why: &str| {
                let mut s = id.to_vec();
                s.extend_from_slice(&(why.len() as u32).to_le_bytes());
                s.extend_from_slice(why.as_bytes());
                socket.write_all(&s)
            };
            match &head[..4] {
                b"STAT" => {
                    let (mode, size, mtime) = match phone.files.lock().unwrap().get(&text) {
                        Some(_) if fault == Fault::NoMode => (0, 0, 0),
                        Some((bytes, time)) => (FILE | 0o660, bytes.len() as u32, *time),
                        None => (0, 0, 0),
                    };
                    let mut s = b"STAT".to_vec();
                    for n in [mode, size, mtime] {
                        s.extend_from_slice(&n.to_le_bytes());
                    }
                    socket.write_all(&s)?;
                }
                b"RECV" => {
                    recvs.fetch_add(1, Ordering::Relaxed);
                    let file = phone.files.lock().unwrap().get(&text).cloned();
                    let Some((mut bytes, _)) = file.filter(|_| fault != Fault::SyncFail) else {
                        // adbd ends sync mode after a failure.
                        return status(&mut socket, b"FAIL", "open failed: No such file");
                    };
                    match fault {
                        Fault::Short => {
                            bytes.pop();
                        }
                        Fault::LongChunk => {
                            return status(&mut socket, b"DATA", &"x".repeat(DATA_MAX + 1));
                        }
                        _ => {}
                    }
                    let cut = match fault {
                        Fault::CutMidFile | Fault::CutMidFileOnce => true,
                        Fault::CutMidFileSecondOnce => recvs.load(Ordering::Relaxed) == 2,
                        _ => false,
                    };
                    for (i, chunk) in bytes.chunks(DATA_MAX).enumerate() {
                        let mut d = b"DATA".to_vec();
                        d.extend_from_slice(&(chunk.len() as u32).to_le_bytes());
                        if cut && i == 0 {
                            d.extend_from_slice(&chunk[..chunk.len() / 2]);
                            return socket.write_all(&d);
                        }
                        d.extend_from_slice(chunk);
                        socket.write_all(&d)?;
                    }
                    status(&mut socket, b"DONE", "")?;
                }
                b"SEND" => {
                    if fault == Fault::CutSend {
                        return Ok(());
                    }
                    if fault == Fault::Stalls {
                        std::thread::park();
                    }
                    let (path, _mode) = text.rsplit_once(',').unwrap();
                    let mut bytes = Vec::new();
                    let mtime = loop {
                        let mut h = [0; 8];
                        socket.read_exact(&mut h)?;
                        let n = u32::from_le_bytes(h[4..].try_into().unwrap());
                        if &h[..4] == b"DONE" {
                            break n;
                        }
                        let mut d = vec![0; n as usize];
                        socket.read_exact(&mut d)?;
                        bytes.extend(d);
                    };
                    if fault == Fault::SyncFail {
                        return status(&mut socket, b"FAIL", "couldn't create file");
                    }
                    phone
                        .files
                        .lock()
                        .unwrap()
                        .insert(path.to_string(), (bytes, mtime));
                    status(&mut socket, b"OKAY", "")?;
                }
                b"QUIT" => return Ok(()),
                _ => return status(&mut socket, b"FAIL", "unknown command"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::{FakeServer, Fault, SERIAL, TIME};
    use super::*;

    fn go_on() -> impl FnMut() -> bool {
        || true
    }

    #[test]
    fn the_device_list_and_a_phones_state_come_from_the_server() {
        let fake = FakeServer::start(&[], true);
        let server = fake.server();

        let list = server.query("host:devices-l").unwrap();
        let state = server
            .query(&format!("host-serial:{SERIAL}:get-state"))
            .unwrap();

        assert!(
            list.starts_with(SERIAL) && list.contains("model:Fake_Phone"),
            "{list}"
        );
        assert_eq!(state, "device");
        assert!(
            server
                .features(SERIAL)
                .unwrap()
                .contains(&"shell_v2".into())
        );
    }

    #[test]
    fn a_shell_answer_keeps_standard_output_only_and_its_exit_code() {
        let fake = FakeServer::start(&[], true);
        let mut socket = fake
            .server()
            .open(SERIAL, "shell,v2,raw:echo hello")
            .unwrap();
        let (mut raw, mut out) = (Vec::new(), Vec::new());
        socket.read_to_end(&mut raw).unwrap();
        let mut unpack = Unpack::new(true);

        // A byte at a time: a packet's header and body may come in any pieces.
        for b in &raw {
            unpack.feed(std::slice::from_ref(b), &mut out).unwrap();
        }

        assert_eq!(String::from_utf8(out).unwrap(), "hello\n");
        assert_eq!(unpack.exit, Some(0));
    }

    #[test]
    fn a_shell_packet_no_phone_sends_is_an_error() {
        let mut out = Vec::new();
        let packet = [9, 1, 0, 0, 0, b'?'];

        assert!(Unpack::new(true).feed(&packet, &mut out).is_err());
        assert!(Unpack::new(false).feed(&packet, &mut out).is_ok());
    }

    #[test]
    fn a_file_comes_whole_with_its_time() {
        let big: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        let fake = FakeServer::start(&[("/sdcard/big.bin", &big)], true);
        let mut sync = SyncConn::open(&fake.server(), SERIAL).unwrap();
        let mut got = Vec::new();

        let stat = sync
            .recv("/sdcard/big.bin", &mut got, &mut go_on())
            .unwrap();

        assert_eq!(got, big);
        assert!(stat.is_file());
        assert_eq!((stat.size, stat.mtime), (big.len() as u32, TIME));
        // The same connection takes the next request.
        assert!(
            sync.stat("/sdcard/big.bin", &mut go_on())
                .unwrap()
                .is_file()
        );
        assert_eq!(
            fake.connections.load(std::sync::atomic::Ordering::Relaxed),
            1
        );
    }

    #[test]
    fn a_missing_file_stats_as_nothing() {
        let fake = FakeServer::start(&[], true);
        let mut sync = SyncConn::open(&fake.server(), SERIAL).unwrap();

        let stat = sync.stat("/sdcard/gone.jpg", &mut go_on()).unwrap();

        assert!(!stat.is_file() && !stat.is_dir());
        assert_eq!(stat.mode, 0);
    }

    #[test]
    fn a_file_sent_arrives_with_its_mode_and_time() {
        let fake = FakeServer::start(&[], true);
        let mut sync = SyncConn::open(&fake.server(), SERIAL).unwrap();
        let bytes = vec![7u8; 150_000];

        sync.send(
            "/sdcard/Music/a.mp3",
            FILE | 0o644,
            1_600_000_000,
            &mut &bytes[..],
            &mut go_on(),
        )
        .unwrap();

        assert_eq!(
            fake.file("/sdcard/Music/a.mp3"),
            Some((bytes, 1_600_000_000))
        );
    }

    #[test]
    fn every_way_the_server_can_fail_is_an_error_not_a_file() {
        let data = vec![1u8; 100_000];
        for fault in [
            Fault::Nonsense,
            Fault::Hangs,
            Fault::CutMidFile,
            Fault::LongChunk,
            Fault::SyncFail,
        ] {
            let fake = FakeServer::start(&[("/sdcard/a.bin", &data)], true);
            fake.fail_with(fault);
            let mut got = Vec::new();

            let done = SyncConn::open(&fake.server(), SERIAL)
                .and_then(|mut s| s.recv("/sdcard/a.bin", &mut got, &mut go_on()));

            assert!(matches!(done, Err(Miss::Failed(_))), "{fault:?}: {done:?}");
        }
    }

    #[test]
    fn a_file_that_is_not_plain_is_refused_before_its_bytes_are_read() {
        let fake = FakeServer::start(&[("/sdcard/huge.mp4", &[5u8; 100_000])], true);
        fake.fail_with(Fault::NoMode);
        let mut got = Vec::new();

        let done = SyncConn::open(&fake.server(), SERIAL)
            .and_then(|mut s| s.recv("/sdcard/huge.mp4", &mut got, &mut go_on()));

        assert!(matches!(done, Err(Miss::Failed(_))), "{done:?}");
        assert!(got.is_empty(), "{} bytes read", got.len());
    }

    #[test]
    fn closing_a_connection_the_phone_stopped_reading_does_not_wait_long() {
        let fake = FakeServer::start(&[], true);
        fake.fail_with(Fault::Stalls);
        let mut sync = SyncConn::open(&fake.server(), SERIAL).unwrap();
        // A send the phone stopped taking, which filled the connection.
        sync.limit_sends(Duration::from_millis(200));
        let bytes = vec![0u8; 256 << 20];
        let said = sync.send(
            "/sdcard/a.bin",
            FILE | 0o644,
            0,
            &mut &bytes[..],
            &mut go_on(),
        );
        assert!(matches!(said, Err(Miss::Failed(_))), "{said:?}");
        sync.limit_sends(WRITE_WITHIN);
        let (tx, rx) = std::sync::mpsc::channel();

        std::thread::spawn(move || {
            drop(sync);
            let _ = tx.send(());
        });

        rx.recv_timeout(Duration::from_secs(10))
            .expect("closing waited for the phone");
    }

    #[test]
    fn a_file_sent_short_comes_short_for_the_size_check_to_see() {
        let fake = FakeServer::start(&[("/sdcard/a.bin", b"abcdef")], true);
        fake.fail_with(Fault::Short);
        let mut got = Vec::new();

        let stat = SyncConn::open(&fake.server(), SERIAL)
            .and_then(|mut s| s.recv("/sdcard/a.bin", &mut got, &mut go_on()))
            .unwrap();

        assert_eq!(got, b"abcde");
        assert_eq!(stat.size, 6);
    }

    #[test]
    fn an_old_server_refuses_what_it_does_not_know() {
        let fake = FakeServer::start(&[], true);
        fake.fail_with(Fault::Old);

        let said = fake.server().features(SERIAL);

        assert!(matches!(said, Err(Miss::Failed(why)) if why.contains("unknown host service")));
    }

    #[test]
    fn a_server_that_is_not_running_is_not_tried_again_at_once() {
        // A port that was free a moment ago: nothing listens there.
        let addr = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        let server = Server::at(addr);

        assert!(server.query("host:version").is_err());
        let started = Instant::now();
        let again = server.query("host:version");

        assert!(matches!(again, Err(Miss::Failed(why)) if why.contains("a moment ago")));
        assert!(started.elapsed() < Duration::from_millis(100));
    }

    #[test]
    fn a_kept_tar_for_a_phone_that_is_gone_is_dropped_when_another_is_asked_for() {
        let fake = FakeServer::start(&[], true);
        let server = fake.server();
        let gone = server.follow().unwrap();
        let here = server.follow().unwrap();
        server.keep_tar("gone-phone", true, gone);
        server.keep_tar(SERIAL, false, here);
        fake.list_is(&format!("{SERIAL}\tdevice\n"));
        server.tar_news_came("gone-phone");

        assert_eq!(server.kept_tar(SERIAL), Some(false));

        assert_eq!(server.tar.lock().unwrap().len(), 1);
        assert!(server.kept_tar("gone-phone").is_none());
    }

    #[test]
    fn a_silent_phone_halts_a_copy_when_told() {
        // A server that takes the request and never answers.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        // Held until the test ends: the connection stays open and silent until then.
        let (end, ended) = std::sync::mpsc::channel::<()>();
        std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut buf = [0; 64];
            let _ = s.read(&mut buf);
            s.write_all(b"OKAY").unwrap();
            let _ = s.read(&mut buf);
            s.write_all(b"OKAY").unwrap();
            let _ = ended.recv();
        });
        let mut sync = SyncConn::open(&Server::at(addr), "any").unwrap();
        let mut asked = 0;

        let done = sync.recv("/sdcard/a", &mut Vec::new(), &mut || {
            asked += 1;
            asked < 2
        });

        assert_eq!(done, Err(Miss::Halted));
        drop(end);
    }

    /// A phone that takes sync messages on one connection and keeps every byte it is sent
    /// (or none, when `keep` is false), answering `OKAY` to each `DONE`. Its thread gives the
    /// bytes back once the connection closes.
    fn sync_sink(keep: bool) -> (SyncConn, std::thread::JoinHandle<Vec<u8>>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let kept = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let (mut kept, mut body) = (Vec::new(), vec![0; DATA_MAX]);
            let mut head = [0; 8];
            while s.read_exact(&mut head).is_ok() {
                kept.extend_from_slice(&head);
                let len = u32::from_le_bytes(head[4..].try_into().unwrap()) as usize;
                match &head[..4] {
                    b"DONE" => s.write_all(b"OKAY\0\0\0\0").unwrap(),
                    _ => {
                        let body = &mut body[..len];
                        s.read_exact(body).unwrap();
                        if keep {
                            kept.extend_from_slice(body);
                        }
                    }
                }
            }
            kept
        });
        let socket = TcpStream::connect(addr).unwrap();
        socket.set_read_timeout(Some(LOOK)).unwrap();
        (
            SyncConn {
                socket,
                heard: 0,
                broke: false,
            },
            kept,
        )
    }

    /// A file that comes in reads of the sizes given; `None` is a read that was interrupted.
    struct Pieces(std::collections::VecDeque<Option<usize>>, u8);

    impl Read for Pieces {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            match self.0.pop_front() {
                None => Ok(0),
                Some(None) => Err(ErrorKind::Interrupted.into()),
                Some(Some(n)) => {
                    for b in &mut buf[..n] {
                        *b = self.1;
                        self.1 = self.1.wrapping_add(1);
                    }
                    Ok(n)
                }
            }
        }
    }

    /// The bytes adb's sync protocol says a `send` of reads `sizes` makes.
    fn sent_as_adb_says(path: &str, mode: u32, mtime: u32, sizes: &[usize]) -> Vec<u8> {
        let head = format!("{path},{mode}");
        let mut out = b"SEND".to_vec();
        out.extend_from_slice(&(head.len() as u32).to_le_bytes());
        out.extend_from_slice(head.as_bytes());
        let mut next = 0u8;
        for &n in sizes {
            out.extend_from_slice(b"DATA");
            out.extend_from_slice(&(n as u32).to_le_bytes());
            for _ in 0..n {
                out.push(next);
                next = next.wrapping_add(1);
            }
        }
        out.extend_from_slice(b"DONE");
        out.extend_from_slice(&mtime.to_le_bytes());
        out
    }

    #[test]
    fn a_file_sent_is_the_bytes_adb_says_for_every_size_of_read() {
        let (path, mode, mtime) = ("/sdcard/a.bin", FILE | 0o644, 1_600_000_000);
        for reads in [
            vec![],
            vec![Some(1)],
            vec![Some(100), None, Some(DATA_MAX), Some(1)],
            vec![Some(DATA_MAX), Some(DATA_MAX), Some(7)],
        ] {
            let sizes: Vec<usize> = reads.iter().flatten().copied().collect();
            let (mut sync, kept) = sync_sink(true);

            sync.send(
                path,
                mode,
                mtime,
                &mut Pieces(reads.into(), 0),
                &mut go_on(),
            )
            .unwrap();
            drop(sync);

            let mut want = sent_as_adb_says(path, mode, mtime, &sizes);
            // Said when the connection is dropped.
            want.extend_from_slice(b"QUIT\0\0\0\0");
            assert!(kept.join().unwrap() == want, "reads of {sizes:?}");
        }
    }

    #[test]
    fn a_send_halted_before_its_first_chunk_sends_no_data() {
        let (mut sync, kept) = sync_sink(true);

        let done = sync.send(
            "/sdcard/a.bin",
            FILE | 0o644,
            1,
            &mut Pieces([Some(10)].into(), 0),
            &mut || false,
        );
        drop(sync);

        assert_eq!(done, Err(Miss::Halted));
        let mut want = sent_as_adb_says("/sdcard/a.bin", FILE | 0o644, 1, &[]);
        // No `DONE`, and `QUIT` when the connection is dropped.
        want.truncate(want.len() - 8);
        want.extend_from_slice(b"QUIT\0\0\0\0");
        assert_eq!(kept.join().unwrap(), want);
    }

    /// Timing runs: `cargo speed`.
    mod speed {
        use super::*;

        /// Sending 1 GiB over a sync connection to a phone that takes it at once, so what is
        /// timed is this side's work per chunk.
        #[test]
        #[ignore = "timing run"]
        fn send_a_gib() {
            let gib: u64 = 1 << 30;
            let (mut sync, kept) = sync_sink(false);

            let started = Instant::now();
            sync.send(
                "/sdcard/big.bin",
                FILE | 0o644,
                1,
                &mut io::repeat(7).take(gib),
                &mut go_on(),
            )
            .unwrap();
            let took = started.elapsed();
            drop(sync);
            kept.join().unwrap();

            println!(
                "send: 1 GiB over a sync connection in {:.0} ms, {:.0} MiB/s",
                took.as_secs_f64() * 1e3,
                1024.0 / took.as_secs_f64()
            );
        }
    }
}
