//! Finding adb and running its commands on a phone.

use crate::job::{STOPPED, stopped};
use crate::phone::devices::{Kept, kept};
use crate::phone::{AdbDevice, Device};
use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// adb.exe next to this app, then on PATH, then in the default Android SDK folder.
/// Most people never install the SDK, so shipping adb.exe beside the app is the normal case.
pub fn adb_path() -> Option<PathBuf> {
    // Every adb command asks, so the last answer is kept while that file is still there.
    static FOUND: Mutex<Option<PathBuf>> = Mutex::new(None);
    let mut found = FOUND.lock().unwrap_or_else(|e| e.into_inner());
    if found.as_ref().is_none_or(|p| !p.is_file()) {
        *found = find_adb();
    }
    found.clone()
}

fn find_adb() -> Option<PathBuf> {
    let beside = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(Path::to_path_buf));
    let on_path = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
        .unwrap_or_default();
    let sdk = std::env::var_os("LOCALAPPDATA")
        .map(|d| PathBuf::from(d).join(r"Android\Sdk\platform-tools"));
    beside
        .iter()
        .flat_map(|d| [d.clone(), d.join("platform-tools")])
        .chain(on_path)
        .chain(sdk)
        .map(|d| d.join(if cfg!(windows) { "adb.exe" } else { "adb" }))
        .find(|p| p.is_file())
}

pub fn adb_installed() -> bool {
    adb_path().is_some()
}

/// adb without a console window flashing up on every call.
pub fn adb() -> Command {
    #[cfg_attr(not(windows), allow(unused_mut))]
    let mut c = Command::new(adb_path().unwrap_or_else(|| "adb".into()));
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut c, 0x0800_0000); // CREATE_NO_WINDOW
    c
}

pub(crate) const NO_ADB: &str =
    "This computer does not have adb yet. Get it in Settings, under Phone connection.";

/// Runs a shell command on the phone and returns its stdout. Stderr (e.g. "Permission denied"
/// for unreadable folders) is ignored on purpose: we keep whatever could be read.
pub fn shell(serial: &str, cmd: &str) -> String {
    let mut c = adb();
    c.args(["-s", serial, "shell", cmd]);
    String::from_utf8_lossy(&run(c)).into_owned()
}

/// Runs a command and returns its stdout, or what it printed so far if Stop is pressed.
/// Unlike `output()`, this kills the command on Stop: a long `find` or `adb pull` would
/// otherwise keep running after the window closes.
pub fn run(mut c: Command) -> Vec<u8> {
    let Ok(mut child) = c.stdout(Stdio::piped()).stderr(Stdio::null()).spawn() else {
        return Vec::new();
    };
    // Read in a thread so a big listing cannot fill the pipe and stall the command.
    let mut stdout = child.stdout.take();
    let reader = std::thread::spawn(move || {
        let mut out = Vec::new();
        if let Some(s) = stdout.as_mut() {
            let _ = s.read_to_end(&mut out);
        }
        out
    });
    let started = Instant::now();
    let mut code = None;
    // Most adb commands end within milliseconds: check often at first, then less often, so a
    // quick command is not held up and a long pull does not keep a core busy.
    let mut nap = Duration::from_millis(1);
    loop {
        match child.try_wait() {
            Ok(None) if stopped() => {
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
            Ok(None) => {
                std::thread::sleep(nap);
                nap = (nap * 2).min(Duration::from_millis(50));
            }
            Ok(Some(status)) => {
                code = status.code();
                break;
            }
            Err(_) => break,
        }
    }
    log_adb(&c, code, started);
    reader.join().unwrap_or_default()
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
    let started = Instant::now();
    let out = output_within(c, limit);
    let code = out.as_ref().ok().and_then(|o| o.status.code());
    log_adb(c, code, started);
    out
}

/// Runs `c` and collects what it printed, ending it when it takes longer than `limit`.
fn output_within(c: &mut Command, limit: Duration) -> std::io::Result<Output> {
    let started = Instant::now();
    let mut child = c
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    // Read in threads so a long answer cannot fill a pipe and stall the command.
    fn read_all(pipe: Option<impl Read + Send + 'static>) -> std::thread::JoinHandle<Vec<u8>> {
        std::thread::spawn(move || {
            let mut out = Vec::new();
            if let Some(mut pipe) = pipe {
                let _ = pipe.read_to_end(&mut out);
            }
            out
        })
    }
    let stdout = read_all(child.stdout.take());
    let stderr = read_all(child.stderr.take());
    let mut nap = Duration::from_millis(1);
    let status = loop {
        let waited = child.try_wait();
        match waited {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() < limit => {
                std::thread::sleep(nap);
                nap = (nap * 2).min(Duration::from_millis(50));
            }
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
    Ok(Output {
        status,
        stdout: stdout.join().unwrap_or_default(),
        stderr: stderr.join().unwrap_or_default(),
    })
}

/// With PB_LOG set, adds the command, its exit code and its time to a file in the temp folder.
fn log_adb(c: &Command, code: Option<i32>, started: Instant) {
    use std::io::Write;
    if std::env::var_os("PB_LOG").is_some()
        && let Ok(mut log) = fs::File::options()
            .create(true)
            .append(true)
            .open(std::env::temp_dir().join("phone-backup-adb.log"))
    {
        let ms = started.elapsed().as_millis();
        let _ = writeln!(log, "{code:?} {ms} ms {c:?}");
    }
}

/// True while adb still sees the phone. Listing commands just return nothing when it is gone.
pub fn connected(serial: &str) -> bool {
    logged_for(adb().args(["-s", serial, "get-state"]), QUICK)
        .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).trim() == "device")
}

pub const DISCONNECTED: &str = "The phone was disconnected. Files copied so far are kept; plug it back in and press Try again to continue.";

/// Why the running job must end now: Stop was pressed or the phone is gone. Output read from the
/// phone just before this answered Some is cut short and must not be saved.
pub fn interrupted(serial: &str) -> Option<&'static str> {
    if stopped() {
        Some(STOPPED)
    } else if !connected(serial) {
        Some(DISCONNECTED)
    } else {
        None
    }
}

/// ro.serialno is the same over USB and Wi-Fi, unlike the adb serial.
/// Not stoppable like `shell`: the phone list calls it too, and Stop stays set after a job ends.
pub fn phone_id(serial: &str) -> String {
    let out = logged_for(
        adb().args(["-s", serial, "shell", "getprop ro.serialno"]),
        QUICK,
    )
    .map(|o| o.stdout)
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

/// Runs `<cmd> 'path' 'path' ...` on the phone in batches that fit one command line, to the
/// end even after Stop (cleanup must finish), and returns everything it printed.
pub fn shell_each(serial: &str, cmd: &str, paths: &[&str]) -> String {
    AdbDevice::new(serial).shell_each(cmd, paths).out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::phone::device::answered;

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
    fn a_quick_command_gives_its_output() {
        let out = logged_for(&mut quick(), Duration::from_secs(30)).unwrap();
        assert!(out.status.success());
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "hi");
    }
}
