//! The helper's line protocol: one JSON request per line out, one JSON answer per line back,
//! matched by id, with a bound on line length and a wait that heeds Stop.

// Numbers in this module come from a phone, which can send anything: arithmetic that could
// overflow and indexing that could panic are refused here.
#![cfg_attr(
    not(test),
    warn(
        clippy::arithmetic_side_effects,
        clippy::indexing_slicing,
        clippy::cast_possible_truncation
    )
)]

use crate::job::stopped;
use crate::phone::helper::{deadline, field};
use serde_json::Value;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

/// The protocol version this app speaks; the helper says its own in its hello answer.
pub(super) const PROTO: u64 = 1;

/// Why the helper did not give what was asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// Stop was pressed while waiting.
    Stopped,
    /// The phone did not let the helper read or write this kind.
    Denied,
    /// The helper is no longer the phone's messages app, so Android would drop the messages.
    NotDefaultSms,
    /// The helper answered with another error, such as `query_failed`.
    Failed(String),
    /// No whole answer: the connection ended, the wait ran out or the answer was cut.
    Lost,
}

impl Failure {
    /// The helper's error code in an answer, as a `Failure`.
    pub(super) fn from_code(code: &str) -> Self {
        match code {
            "permission_denied" => Self::Denied,
            "not_default_sms" => Self::NotDefaultSms,
            other => Self::Failed(other.to_string()),
        }
    }
}

/// Where answers are read from: the phone's socket, or bytes in memory for the fuzz target.
pub(super) trait Wire: Read {
    /// Lets the next read wait no longer than `most` for the phone.
    fn wait_at_most(&self, most: Duration);
}

impl Wire for TcpStream {
    fn wait_at_most(&self, most: Duration) {
        let _ = self.set_read_timeout(Some(most));
    }
}

/// Bytes in memory never keep a read waiting.
#[cfg(any(test, feature = "fuzzing"))]
impl Wire for std::io::Cursor<Vec<u8>> {
    fn wait_at_most(&self, _: Duration) {}
}

/// One open connection: lines are written to `writer` and read through one `reader` that lives
/// as long as the connection, so nothing read ahead is ever thrown away.
pub(super) struct Conn<W = TcpStream, R = TcpStream> {
    pub(super) writer: W,
    pub(super) reader: BufReader<R>,
    /// The longest answer line taken, in bytes.
    pub(super) most: u64,
    /// How long a request may wait for its own answer, however many other lines come.
    pub(super) wait: Duration,
    /// The start of a line that had not ended when a read paused to look at Stop.
    pub(super) partial: Vec<u8>,
    /// A line ran past `most`, the connection ended or a request was not sent whole: whatever
    /// comes next is not a whole line.
    pub(super) broken: bool,
    /// Whether Stop was pressed: `job::stopped`, but a test can give its own.
    pub(super) stopped: fn() -> bool,
}

/// The longest answer line taken from the helper. One item is a few KB; a line that never ends
/// must not fill this computer's memory.
const MAX_LINE: u64 = 16 << 20;

/// How often a read that is waiting for the phone looks at Stop.
pub(super) const LOOK: Duration = Duration::from_millis(250);

/// The most items one list may hold: far more contacts, messages or events than a phone keeps,
/// and still a bound on memory if the helper never sends the end line.
pub(super) const MAX_ITEMS: usize = 5_000_000;

impl Conn {
    pub(super) fn new(socket: TcpStream) -> std::io::Result<Self> {
        // A helper that stops reading must not hold a request, such as a big insert, forever.
        socket.set_write_timeout(Some(Duration::from_secs(60)))?;
        // A request goes out at once: it is one write, so nothing waits for the phone to
        // acknowledge an earlier packet.
        socket.set_nodelay(true)?;
        let reader = socket.try_clone()?;
        Ok(Self::over(socket, reader))
    }
}

impl<W: Write, R: Wire> Conn<W, R> {
    /// A connection that writes requests to `writer` and reads answers from `reader`.
    pub(super) fn over(writer: W, reader: R) -> Self {
        Self {
            reader: BufReader::new(reader),
            writer,
            most: MAX_LINE,
            wait: Duration::from_secs(60),
            partial: Vec::new(),
            broken: false,
            stopped,
        }
    }

    pub(super) fn timeout(&mut self, secs: u64) {
        self.wait = Duration::from_secs(secs);
    }

    /// Sends `line` and its end in one write, as one packet where it fits. A write that failed may
    /// have sent part of the line, so the connection is broken from then on: a next request would
    /// follow half a line.
    pub(super) fn send(&mut self, line: &str) -> Result<(), Failure> {
        if self.broken {
            return Err(Failure::Lost);
        }
        let mut whole = Vec::with_capacity(line.len().saturating_add(1));
        whole.extend_from_slice(line.as_bytes());
        whole.push(b'\n');
        self.writer.write_all(&whole).map_err(|_| {
            self.broken = true;
            Failure::Lost
        })
    }

    /// The next answer line, read by `until`. Lost at the end of the connection, when the time
    /// runs out, on a cut line or one longer than `most`. With `heed_stop`, Stopped as soon as
    /// Stop is pressed, even while the phone is silent; what was read of a line so far is kept
    /// for the next call.
    pub(super) fn next(&mut self, until: Instant, heed_stop: bool) -> Result<Value, Failure> {
        if self.broken {
            return Err(Failure::Lost);
        }
        loop {
            if heed_stop && (self.stopped)() {
                return Err(Failure::Stopped);
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(Failure::Lost);
            }
            // On the socket that reads: on Windows a cloned socket may not share it.
            self.reader.get_ref().wait_at_most(left.min(LOOK));
            let (take, newline) = {
                let chunk = match self.reader.fill_buf() {
                    Err(e)
                        if matches!(
                            e.kind(),
                            ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                        ) =>
                    {
                        continue;
                    }
                    Err(_) | Ok([]) => {
                        self.broken = true;
                        self.partial.clear();
                        return Err(Failure::Lost);
                    }
                    Ok(chunk) => chunk,
                };
                let room = self
                    .most
                    .saturating_add(1)
                    .saturating_sub(self.partial.len() as u64);
                let room = usize::try_from(room).unwrap_or(usize::MAX);
                let limit = chunk.len().min(room);
                let found = chunk
                    .get(..limit)
                    .and_then(|bytes| bytes.iter().position(|&b| b == b'\n'));
                let take = found.map_or(limit, |at| at.saturating_add(1));
                self.partial
                    .extend_from_slice(chunk.get(..take).unwrap_or_default());
                (take, found.is_some())
            };
            self.reader.consume(take);
            if newline && (self.partial.len() as u64) <= self.most {
                let line = std::mem::take(&mut self.partial);
                return serde_json::from_slice(&line).map_err(|_| Failure::Lost);
            }
            if (self.partial.len() as u64) > self.most {
                self.broken = true;
                self.partial.clear();
                return Err(Failure::Lost);
            }
        }
    }

    /// Sends `request` and returns the answer whose id is `id`. Answers to earlier requests
    /// that came too late are skipped, for no longer than `wait` in all. An error answer becomes
    /// its `Failure`. With `heed_stop`, nothing is sent once Stop is pressed, and the wait ends
    /// as soon as it is.
    pub(super) fn reply(
        &mut self,
        request: &str,
        id: &str,
        heed_stop: bool,
    ) -> Result<Value, Failure> {
        if heed_stop && (self.stopped)() {
            return Err(Failure::Stopped);
        }
        self.send(request)?;
        let until = deadline(self.wait);
        loop {
            let answer = self.next(until, heed_stop)?;
            if field(&answer, "id") != id {
                continue;
            }
            if field(&answer, "ok") == false {
                return Err(Failure::from_code(
                    field(&answer, "error").as_str().unwrap_or(""),
                ));
            }
            return Ok(answer);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn a_request_goes_out_whole_without_waiting_for_an_earlier_ack() {
        let server = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let ours = TcpStream::connect(server.local_addr().unwrap()).unwrap();
        let (phone, _) = server.accept().unwrap();
        let mut conn = Conn::new(ours).unwrap();

        conn.send(r#"{"id":"list-1","op":"list"}"#).unwrap();

        assert!(conn.writer.nodelay().unwrap());
        let mut line = String::new();
        BufReader::new(phone).read_line(&mut line).unwrap();
        assert_eq!(line, "{\"id\":\"list-1\",\"op\":\"list\"}\n");
    }

    #[test]
    fn the_protocol_runs_over_bytes_in_memory() {
        let answers = b"{\"id\":\"old\",\"ok\":true}\n{\"id\":\"a\",\"ok\":true,\"n\":1}\n";
        let mut conn = Conn::over(Vec::new(), std::io::Cursor::new(answers.to_vec()));

        let answer = conn.reply("{}", "a", false).unwrap();

        assert_eq!(answer["n"], 1);
        assert_eq!(conn.writer, b"{}\n");
        assert!(matches!(
            conn.next(deadline(Duration::from_secs(5)), false),
            Err(Failure::Lost)
        ));
    }

    #[test]
    fn a_failed_send_breaks_the_connection() {
        let server = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let ours = TcpStream::connect(server.local_addr().unwrap()).unwrap();
        let (phone, _) = server.accept().unwrap();
        let mut conn = Conn::new(ours).unwrap();
        // A write that cannot go out, as when the helper stopped reading half way through a line.
        conn.writer.shutdown(std::net::Shutdown::Write).unwrap();

        assert!(conn.send("{}").is_err());

        assert!(conn.broken, "the next request would follow half a line");
        assert!(matches!(
            conn.next(deadline(Duration::from_secs(5)), false),
            Err(Failure::Lost)
        ));
        drop(phone);
    }

    static LOOPBACK_BYTES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    fn loopback_trickled() -> bool {
        LOOPBACK_BYTES.load(std::sync::atomic::Ordering::Relaxed) > 0
    }

    /// A loopback stream that counts the bytes read from its peer.
    struct Counted(TcpStream);

    impl Read for Counted {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = self.0.read(buf)?;
            LOOPBACK_BYTES.fetch_add(n, std::sync::atomic::Ordering::Relaxed);
            Ok(n)
        }
    }

    impl Wire for Counted {
        fn wait_at_most(&self, most: Duration) {
            let _ = self.0.set_read_timeout(Some(most));
        }
    }

    #[test]
    fn stop_ends_a_read_in_the_middle_of_a_trickling_loopback_line() {
        LOOPBACK_BYTES.store(0, std::sync::atomic::Ordering::Relaxed);
        let server = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let ours = TcpStream::connect(server.local_addr().unwrap()).unwrap();
        let (mut phone, _) = server.accept().unwrap();
        let peer = std::thread::spawn(move || {
            phone.write_all(b"x").unwrap();
        });
        let mut conn = Conn::over(Vec::new(), Counted(ours));
        conn.most = 4096;
        conn.stopped = loopback_trickled;

        let result = conn.next(deadline(Duration::from_secs(5)), true);
        peer.join().unwrap();

        assert_eq!(result, Err(Failure::Stopped));
        assert!(!conn.broken);
        assert_eq!(conn.partial, b"x");
    }
}
