//! A connection to the adb server that acknowledges what it receives at once.
//!
//! The adb server leaves Nagle's algorithm on for the connections it takes (AOSP's
//! `ss_listener_event_func` in `adb_listeners.cpp` sets only a buffer size): after one small
//! packet it holds the next back until the first is acknowledged. The system this app runs on
//! holds its acknowledgement back too, 40 ms on Linux and up to 200 ms on Windows, hoping to
//! send it along with data. Each side then waits for the other, once for every file copied on a
//! sync connection, whose `STAT`, `DATA` and `DONE` come in packets of their own. Against Google's
//! adb server 37.0.3 on Linux, a 4 KB file took 44 ms that way and 0.24 ms with this.

use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::ops::Deref;

/// See the module notes.
#[derive(Debug)]
pub(crate) struct Prompt(TcpStream);

impl Prompt {
    /// `socket`, acknowledging at once from now on. A system that cannot be told to still
    /// carries the connection, only slower.
    pub(crate) fn new(socket: TcpStream) -> Self {
        #[cfg(windows)]
        let _ = acknowledge_every_packet(&socket);
        Prompt(socket)
    }
}

impl Deref for Prompt {
    type Target = TcpStream;
    fn deref(&self) -> &TcpStream {
        &self.0
    }
}

impl Read for Prompt {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        // Linux goes back to holding acknowledgements by itself (tcp(7), TCP_QUICKACK), so it is
        // told before each read. This also sends the one still held for what was read last.
        #[cfg(target_os = "linux")]
        let _ = std::os::linux::net::TcpStreamExt::set_quickack(&self.0, true);
        self.0.read(buf)
    }
}

impl Write for Prompt {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

/// Tells Windows to acknowledge every packet of `socket` as it comes instead of every second one
/// or after a wait. It holds for as long as the socket is open.
#[cfg(windows)]
fn acknowledge_every_packet(socket: &TcpStream) -> io::Result<()> {
    use std::os::windows::io::AsRawSocket;
    use windows_sys::Win32::Networking::WinSock::{
        SIO_TCP_SET_ACK_FREQUENCY, TCP_ACK_FREQUENCY_PARAMETERS, WSAIoctl,
    };
    let every = TCP_ACK_FREQUENCY_PARAMETERS {
        TcpDelayedAckFrequency: 1,
    };
    let mut got = 0;
    // SAFETY: the socket is open while it is borrowed; `every` and `got` outlive the call, which
    // reads as many bytes as said from the first and writes one u32 to the second. With no
    // OVERLAPPED the call ends before it returns.
    let said = unsafe {
        WSAIoctl(
            socket.as_raw_socket() as _,
            SIO_TCP_SET_ACK_FREQUENCY,
            std::ptr::from_ref(&every).cast(),
            size_of_val(&every) as u32,
            std::ptr::null_mut(),
            0,
            &mut got,
            std::ptr::null_mut(),
            None,
        )
    };
    match said {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    /// Our end of a connection whose other end answers each byte with one byte.
    fn echoing() -> TcpStream {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let socket = TcpStream::connect(server.local_addr().unwrap()).unwrap();
        std::thread::spawn(move || {
            let (mut theirs, _) = server.accept().unwrap();
            let mut byte = [0];
            while theirs.read_exact(&mut byte).is_ok() && theirs.write_all(&byte).is_ok() {}
        });
        socket
    }

    /// Linux takes a connection that asks and is answered for one where acknowledgements can
    /// wait; a read through [`Prompt`] must undo that every time. No clock: the system says
    /// which of the two it does.
    #[cfg(target_os = "linux")]
    #[test]
    fn answers_are_acknowledged_at_once_however_long_the_connection_lives() {
        use std::os::linux::net::TcpStreamExt;
        let (mut plain, mut prompt) = (echoing(), Prompt::new(echoing()));
        let mut byte = [0];

        for _ in 0..50 {
            plain.write_all(&[1]).unwrap();
            plain.read_exact(&mut byte).unwrap();
            prompt.write_all(&[1]).unwrap();
            prompt.read_exact(&mut byte).unwrap();
            assert!(prompt.quickack().unwrap());
        }

        assert!(
            !plain.quickack().unwrap(),
            "Linux no longer waits by itself"
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_takes_the_request_to_acknowledge_every_packet() {
        acknowledge_every_packet(&echoing()).unwrap();
    }

    #[test]
    fn bytes_go_both_ways() {
        let mut prompt = Prompt::new(echoing());
        let mut got = [0; 3];

        prompt.write_all(b"abc").unwrap();
        prompt.read_exact(&mut got).unwrap();

        assert_eq!(&got, b"abc");
    }
}
