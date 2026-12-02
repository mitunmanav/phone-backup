//! Finding adb and running its commands on a phone.

use crate::job::{STOPPED, stopped};
use crate::phone::devices::{Kept, kept};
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

/// `Command::output`, with the command in the debug log.
pub fn logged(c: &mut Command) -> std::io::Result<Output> {
    let started = Instant::now();
    let out = c.output();
    let code = out.as_ref().ok().and_then(|o| o.status.code());
    log_adb(c, code, started);
    out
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
    logged(adb().args(["-s", serial, "get-state"]))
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
    let out = logged(adb().args(["-s", serial, "shell", "getprop ro.serialno"]))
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

/// Runs `<cmd> 'path' 'path' ...` on the phone in batches that fit one command line, to the
/// end even after Stop (cleanup must finish), and returns everything it printed.
pub fn shell_each(serial: &str, cmd: &str, paths: &[&str]) -> String {
    let mut out = String::new();
    for batch in paths.chunks(100) {
        let line = std::iter::once(cmd.to_string())
            .chain(batch.iter().map(|p| sh_quote(p)))
            .collect::<Vec<_>>()
            .join(" ");
        if let Ok(o) = logged(adb().args(["-s", serial, "shell", &line])) {
            out += &String::from_utf8_lossy(&o.stdout);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_shell_paths() {
        assert_eq!(sh_quote("/sdcard/a b.jpg"), "'/sdcard/a b.jpg'");
        assert_eq!(sh_quote("/sdcard/it's $x.jpg"), r"'/sdcard/it'\''s $x.jpg'");
    }
}
