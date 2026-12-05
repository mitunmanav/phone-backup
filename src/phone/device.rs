//! The one way the library talks to a phone. `AdbDevice` is a real phone through adb; scenario
//! tests drive the same code with a phone made of files in memory.

use crate::job::{STOPPED, stopped};
use crate::phone::adb::{
    DISCONNECTED, adb, connected, interrupted, logged, phone_id, run, sh_quote, shell,
};
use std::path::{Path, PathBuf};

/// A connected phone, as backup, restore and the Tools page use it.
pub trait Device: Send + Sync {
    /// The adb serial: a USB serial number, or an address for a phone on Wi-Fi.
    fn serial(&self) -> &str;

    /// The phone's own serial number (`ro.serialno`), the same over USB and Wi-Fi; the adb
    /// serial when the phone does not give it. A backup folder is named after it.
    fn id(&self) -> String;

    /// Runs one shell line and returns what it printed. Stop ends it early with what it printed
    /// so far. Err when it could not run or the phone is gone.
    fn shell(&self, line: &str) -> Result<String, String>;

    /// `shell`, run to the end even after Stop (a delete or a clean-up must report what it did),
    /// given up after a minute. Err when it could not run or the phone is gone.
    fn shell_to_end(&self, line: &str) -> Result<String, String>;

    /// Runs `<cmd> 'path' 'path' ...` in batches that fit one command line, each to the end
    /// even after Stop, and returns everything it printed. A batch that did not run adds nothing.
    fn shell_each(&self, cmd: &str, paths: &[&str]) -> String {
        let mut out = String::new();
        for batch in paths.chunks(100) {
            let line = std::iter::once(cmd.to_string())
                .chain(batch.iter().map(|p| sh_quote(p)))
                .collect::<Vec<_>>()
                .join(" ");
            if let Ok(o) = self.shell_to_end(&line) {
                out += &o;
            }
        }
        out
    }

    /// Copies the phone files `remotes` with their times: one file to the path `to`, or several
    /// into the folder `to` under their own names. A file that fails is simply not there.
    fn pull(&self, remotes: &[&str], to: &Path);

    /// Copies files from this computer to the phone: one file to the phone path `to`, or several
    /// into the phone folder `to` (ending in `/`) under their own names. Ok says only that the
    /// copy ran; what arrived is checked on the phone afterwards.
    fn push(&self, locals: &[PathBuf], to: &str) -> Result<(), String>;

    /// Installs one app from its installer files (base and splits). Never replaces an app that
    /// is already there. Err with what the phone said when it did not install.
    fn install(&self, apks: &[PathBuf]) -> Result<(), String>;

    /// True while the phone is still there.
    fn connected(&self) -> bool;

    /// Why the job must end now: Stop was pressed or the phone is gone. Output read from the
    /// phone just before this answered Some is cut short and must not be saved.
    fn interrupted(&self) -> Option<&'static str> {
        if stopped() {
            Some(STOPPED)
        } else if !self.connected() {
            Some(DISCONNECTED)
        } else {
            None
        }
    }
}

/// A phone reached through adb.
#[derive(Clone, Debug, PartialEq)]
pub struct AdbDevice {
    pub serial: String,
}

impl AdbDevice {
    pub fn new(serial: impl Into<String>) -> Self {
        AdbDevice {
            serial: serial.into(),
        }
    }
}

impl Device for AdbDevice {
    fn serial(&self) -> &str {
        &self.serial
    }

    fn id(&self) -> String {
        phone_id(&self.serial)
    }

    /// adb does not say when a shell line failed to run: an empty answer is how a gone phone
    /// shows, so this is always Ok.
    fn shell(&self, line: &str) -> Result<String, String> {
        Ok(shell(&self.serial, line))
    }

    fn shell_to_end(&self, line: &str) -> Result<String, String> {
        logged(adb().args(["-s", &self.serial, "shell", line]))
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .map_err(|e| e.to_string())
    }

    fn pull(&self, remotes: &[&str], to: &Path) {
        let mut c = adb();
        c.args(["-s", &self.serial, "pull", "-a"])
            .args(remotes)
            .arg(to);
        run(c);
    }

    fn push(&self, locals: &[PathBuf], to: &str) -> Result<(), String> {
        let mut c = adb();
        c.args(["-s", &self.serial, "push"]).args(locals).arg(to);
        run(c);
        Ok(())
    }

    fn install(&self, apks: &[PathBuf]) -> Result<(), String> {
        // Without -r an app that is already there fails instead of being replaced.
        let mut c = adb();
        c.args(["-s", &self.serial, "install-multiple"]).args(apks);
        let said = String::from_utf8_lossy(&run(c)).into_owned();
        if said.contains("Success") {
            Ok(())
        } else {
            Err(said)
        }
    }

    fn connected(&self) -> bool {
        connected(&self.serial)
    }

    fn interrupted(&self) -> Option<&'static str> {
        interrupted(&self.serial)
    }
}
