//! The one way the library talks to a phone. `AdbDevice` is a real phone through adb; scenario
//! tests drive the same code with a phone made of files in memory.

use crate::backup::tag;
use crate::job::{JobError, stopped};
use crate::password::crypt;
use crate::phone::adb::{
    COPY, LINE, MAX_QUICK_OUTPUT, NO_ADB, TEXT, THROUGH, adb, batches, id_in, printed_text, run,
    run_said, said_success, sh_quote, stalled,
};
use crate::phone::helper::{self, Helper, Notice, Put};
use crate::phone::link::{Line, Link};
use crate::store::ListedSum;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// How long `shell_to_end` waits for an answer.
const MINUTE: Duration = Duration::from_secs(60);

/// Why a backup ends when the phone did not say whether it holds Phone Backup's ID.
const NO_TAG_ANSWER: &str = "The phone did not answer when asked for Phone Backup's ID file. Unlock the phone, then press Try again.";

/// The SHA-256 of an empty file, as `sha256sum /dev/null` prints it.
const EMPTY_SUM: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

/// A connected phone, as backup, restore and the Tools page use it.
pub trait Device: Send + Sync {
    /// The adb serial: a USB serial number, or an address for a phone on Wi-Fi.
    fn serial(&self) -> &str;

    /// The phone's own serial number (`ro.serialno`), the same over USB and Wi-Fi; the adb
    /// serial when the phone does not give it. A backup folder is named after it.
    fn id(&self) -> String;

    /// Android's own ID for the phone (`android_id`). It tells apart two phones that give the same
    /// serial number, and changes only when the phone is reset to its factory settings. None when
    /// the phone does not give it.
    fn android_id(&self) -> Option<String> {
        let said = self.shell("settings get secure android_id").ok()?;
        let id = said.trim();
        let real = !id.is_empty() && id != "null" && id.chars().all(|c| c.is_ascii_alphanumeric());
        real.then(|| id.to_string())
    }

    /// The ID Phone Backup saved on the phone (see `backup::tag`), or None when it holds none.
    /// Err, in words for the user, when the phone did not answer.
    fn tag(&self) -> Result<Option<String>, String> {
        let said = self.shell_to_end(tag::READ)?;
        tag::answer(&said).ok_or_else(|| NO_TAG_ANSWER.into())
    }

    /// Saves the ID `id` on the phone. Ok only when the phone gives it back.
    fn put_tag(&self, id: &str) -> Result<(), String> {
        let said = self.shell_to_end(&tag::write_line(id))?;
        match tag::answer(&said) {
            Some(Some(held)) if held == id => Ok(()),
            _ => Err(tag::NOT_ON_PHONE.into()),
        }
    }

    /// True when the phone has `sha256sum`. Older Android versions do not, and there a copy can
    /// only be checked by its size.
    fn can_hash(&self) -> bool {
        self.shell_to_end("sha256sum /dev/null")
            .is_ok_and(|out| out.trim_start().starts_with(EMPTY_SUM))
    }

    /// Runs one shell line and returns what it printed. Stop ends it early with what it printed
    /// so far. Err when it could not run or the phone is gone.
    fn shell(&self, line: &str) -> Result<String, String>;

    /// `shell`, telling `on_lines` how many lines it has printed so far, as they come where the
    /// phone allows, else once at the end: for a listing long enough to count out loud.
    fn shell_counted(&self, line: &str, on_lines: &dyn Fn(usize)) -> Result<String, String> {
        let out = self.shell(line);
        if let Ok(said) = &out {
            on_lines(said.lines().count());
        }
        out
    }

    /// `shell`, run to the end even after Stop (a delete or a clean-up must report what it did),
    /// given up after a minute. Err when it could not run or the phone is gone.
    fn shell_to_end(&self, line: &str) -> Result<String, String>;

    /// `shell_to_end`, with no time limit while the phone still answers: for a step that must
    /// report what it did and can take the phone more than a minute, such as checking and
    /// deleting a batch of big videos.
    fn shell_through(&self, line: &str) -> Result<String, String> {
        self.shell_to_end(line)
    }

    /// Runs `<cmd> 'path' 'path' ...` in batches that fit one command line, each to the end
    /// even after Stop, and returns everything it printed, with the paths of every batch whose
    /// answer did not come back whole: those may or may not have been acted on.
    fn shell_each(&self, cmd: &str, paths: &[&str]) -> Each {
        each_by(cmd, paths, |line| self.shell_to_end(line))
    }

    /// `sha256sum` of `paths`, as [`Device::shell_each`] runs it, but each batch runs as long as
    /// the phone still answers, as [`Device::shell`] does: hashing a batch of big videos can take
    /// the phone far longer than a minute. Stop ends it; the batches cut short are unanswered.
    fn hash_each(&self, paths: &[&str]) -> Each {
        each_by("sha256sum", paths, |line| self.shell(line))
    }

    /// Runs one shell line and returns its output as bytes, untouched: for files, such as picture
    /// message attachments, that a text answer would damage. Stop or an unplug cuts it short;
    /// check `interrupted` before keeping it.
    fn exec_out(&self, line: &str) -> Vec<u8> {
        let mut c = adb();
        c.args(["-s", self.serial(), "exec-out", line]);
        run(c)
    }

    /// Puts the helper on the phone as `put` says (see `helper_put`, `restore_put`), starts it and
    /// connects to it, for contacts, calls, calendar and messages. Dropping the returned `Helper`
    /// removes the app again, unless told to keep or stay. Err says why it did not start, in words
    /// for the user. `say` hears each step, in words for the user.
    fn helper(&self, put: Put, say: &dyn Fn(&str)) -> Result<Helper, String> {
        helper::start(self.serial(), put, say)
    }

    /// Whether the user keeps the helper on the phone between jobs (`pick.keep_helper`).
    fn keeps_helper(&self) -> bool {
        false
    }

    /// How the helper goes on the phone for a job: fresh, unless the user `keep`s it between
    /// backups; then the copy already there is used when it is this app's version with its
    /// permissions, and installed over otherwise.
    fn helper_put(&self, keep: bool) -> Put {
        if !keep {
            return Put::Fresh;
        }
        helper::put_for(self.shell_to_end(helper::DUMPSYS).ok().as_deref())
    }

    /// How the helper goes on the phone for a restore: fresh unless the user keeps it and the
    /// copy on the phone is surely this app's own and can work (`put_for_restore`).
    fn restore_put(&self) -> Put {
        if !self.keeps_helper() {
            return Put::Fresh;
        }
        helper::put_for_restore(self.shell_to_end(helper::RESTORE_LOOK).ok().as_deref())
    }

    /// Installs the helper app and opens its full-screen notice asking the user to leave the phone
    /// alone while a restore (or, with `transfer`, a transfer) changes it. Dropping the returned
    /// `Notice` closes it and removes the app again, unless the helper stays. Err, in words for
    /// the user, when the phone would not take the helper: the restore goes on without the notice.
    fn notice(&self, transfer: bool, say: &dyn Fn(&str)) -> Result<Notice, String> {
        helper::notice(self.serial(), self.restore_put(), transfer, say)
    }

    /// Copies the phone files `remotes` with their times: one file to the path `to`, or several
    /// into the folder `to` under their own names. A file that fails is simply not there.
    fn pull(&self, remotes: &[&str], to: &Path);

    /// [`Device::pull`], with what this app wrote itself of each of `files`, in order: the new
    /// copy, still open and not yet flushed, with the SHA-256 of its bytes made as they were
    /// written, so it is never opened again to be hashed. A file to be sealed may come sealed
    /// already: [`Landed::sealed`] says so. None for a file that came another way (adb.exe wrote
    /// it, always plain) or not at all.
    fn pull_landed(&self, files: &[Listed<'_>], to: &Path) -> Vec<Option<Landed>> {
        let remotes: Vec<&str> = files.iter().map(|f| f.remote).collect();
        self.pull(&remotes, to);
        files.iter().map(|_| None).collect()
    }

    /// [`Device::pull_landed`] into the folder `to`. A phone that can sends its small files in
    /// one stream; each is still checked against the listing, and any that did not come as
    /// listed is copied alone.
    fn pull_listed(&self, files: &[Listed<'_>], to: &Path) -> Vec<Option<Landed>> {
        self.pull_landed(files, to)
    }

    /// Copies files from this computer to the phone: one file to the phone path `to`, or several
    /// into the phone folder `to` (ending in `/`) under their own names. Ok says only that the
    /// copy ran; what arrived is checked on the phone afterwards.
    fn push(&self, locals: &[PathBuf], to: &str) -> Result<(), String>;

    /// Sends `files` into the phone folder `dir` (ending in `/`), each read from the start with
    /// its `open` as it goes, so a file kept sealed, or under a path too long for adb.exe, needs
    /// no plain copy first. What arrived is checked on the phone afterwards, as after a push.
    /// None when this phone has no such way: then every file goes by [`Device::push`].
    fn send(&self, files: &mut [Outgoing<'_>], dir: &str) -> Option<Vec<Sent>> {
        let _ = (files, dir);
        None
    }

    /// Installs one app from its installer files (base and splits). Never replaces an app that
    /// is already there. Err with what the phone said when it did not install (see
    /// `helper::refused_why` for it in words for the user).
    fn install(&self, apks: &[PathBuf]) -> Result<(), String>;

    /// [`Device::install`] with each installer read and sent as it goes, so none needs a plain
    /// copy on this computer. Each is hashed on the way, and the app is committed only once
    /// every one matched its sum. [`StreamedInstall::Without`] when this phone, or the way to
    /// it, cannot: then nothing was sent, and the app goes by [`Device::install`].
    fn install_streamed(&self, pieces: &mut [Piece<'_>]) -> StreamedInstall {
        let _ = pieces;
        StreamedInstall::Without
    }

    /// True while the phone is still there.
    fn connected(&self) -> bool;

    /// Why the job must end now: Stop was pressed or the phone is gone. Output read from the
    /// phone just before this answered Some is cut short and must not be saved.
    fn interrupted(&self) -> Option<JobError> {
        if stopped() {
            Some(JobError::Stopped)
        } else if !self.connected() {
            Some(JobError::Disconnected)
        } else {
            None
        }
    }
}

/// One file for [`Device::send`].
pub struct Outgoing<'a> {
    /// Its name in the phone folder it goes to.
    pub name: &'a str,
    /// Its time on the phone, in seconds since 1970.
    pub mtime: i64,
    /// Opens its bytes from the start. Asked again when a copy is tried once more.
    pub open: Box<dyn FnMut() -> std::io::Result<Box<dyn Read + Send>> + 'a>,
}

/// How [`Device::send`] ended for one file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sent {
    /// The phone took all of it.
    Done,
    /// It did not go this way, so it goes by [`Device::push`].
    Push,
    /// Stop or an unplug ended the copies with this one: what arrived of it, if anything, is
    /// cut short, and the files after it were not sent.
    Halted,
}

/// One installer of an app for [`Device::install_streamed`].
pub struct Piece<'a> {
    /// The size of its own bytes.
    pub size: u64,
    /// What `checksums.sha256` lists for the file.
    pub sum: &'a str,
    /// Opens its own bytes from the start, with the sum the file is listed by.
    pub open: Box<OpenPiece<'a>>,
}

/// Opens an installer's bytes, with the sum its file is listed by.
pub type OpenPiece<'a> = dyn FnMut() -> std::io::Result<(Box<dyn Read + Send>, ListedSum)> + 'a;

/// How [`Device::install_streamed`] ended.
#[derive(Debug, PartialEq, Eq)]
pub enum StreamedInstall {
    /// Nothing was sent: the app goes by [`Device::install`].
    Without,
    /// The phone installed it.
    Done,
    /// The phone did not install it, with what it said (nothing when it said nothing).
    Refused(String),
    /// An installer did not match its sum; nothing was committed.
    Damaged,
    /// The installer with this place could not be read whole; nothing was committed.
    Unreadable(usize),
    /// Stop or an unplug ended it.
    Halted,
}

/// A file this app wrote itself as it came from the phone: still open and not yet flushed, with
/// the SHA-256 of its bytes as written.
#[derive(Debug)]
pub struct Landed {
    pub file: std::fs::File,
    pub sum: String,
    /// It was sealed as it came, for the place [`Listed::seal`] gave. False: it is the phone's
    /// own bytes, whatever its place in the backup is.
    pub sealed: bool,
}

/// A phone file as the phone's listing gave it: its path, size and time (seconds since 1970).
#[derive(Clone, Copy, Debug)]
pub struct Listed<'a> {
    pub remote: &'a str,
    pub size: u64,
    pub mtime: i64,
    /// For a file the backup keeps sealed: how to seal it as it arrives.
    pub seal: Option<Seal<'a>>,
}

/// The key a file is sealed with, and the path its sealed copy will have in the backup, which
/// it is bound to.
pub type Seal<'a> = (&'a crypt::Key, &'a Path);

/// What `Device::shell_each` got back.
#[derive(Debug, Default, PartialEq)]
pub struct Each {
    /// Everything the batches that answered printed.
    pub out: String,
    /// The paths of batches whose answer was cut short or never came.
    pub unanswered: Vec<String>,
}

/// The last line of each `shell_each` batch: without it the answer was cut short.
const EACH_END: &str = "phone-backup-done";

/// Runs `<cmd> 'path' 'path' ...` with `run`, in batches that fit one command line; see
/// [`Device::shell_each`].
fn each_by(cmd: &str, paths: &[&str], run: impl Fn(&str) -> Result<String, String>) -> Each {
    let mut each = Each::default();
    let end = format!("; echo {EACH_END}");
    for batch in batches(&format!("{cmd}{end}"), paths, LINE) {
        let line = std::iter::once(cmd.to_string())
            .chain(batch.iter().map(|p| sh_quote(p)))
            .collect::<Vec<_>>()
            .join(" ");
        let said = run(&format!("{line}{end}"));
        match said.ok().as_deref().and_then(answered) {
            Some(o) => each.out += o,
            None => each.unanswered.extend(batch.iter().map(|p| p.to_string())),
        }
    }
    each
}

/// What a batch printed before its end line, or None when the end line is missing.
pub(crate) fn answered(out: &str) -> Option<&str> {
    let body = out.trim_end_matches(['\r', '\n']);
    let body = body.strip_suffix(EACH_END)?;
    (body.is_empty() || body.ends_with('\n')).then_some(body)
}

/// A phone reached through adb: the adb server's own protocol first, adb.exe when that fails
/// (see `phone::link`). Copies of one job share their sync connection.
#[derive(Clone)]
pub struct AdbDevice {
    pub serial: String,
    link: Arc<Link>,
    keep_helper: bool,
}

impl std::fmt::Debug for AdbDevice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AdbDevice")
            .field("serial", &self.serial)
            .finish()
    }
}

impl PartialEq for AdbDevice {
    fn eq(&self, other: &Self) -> bool {
        self.serial == other.serial
    }
}

impl AdbDevice {
    pub fn new(serial: impl Into<String>) -> Self {
        AdbDevice {
            serial: serial.into(),
            link: Arc::new(Link::new()),
            keep_helper: false,
        }
    }

    /// Whether the user keeps the helper on the phone between jobs.
    pub fn keeping_helper(mut self, keep: bool) -> Self {
        self.keep_helper = keep;
        self
    }

    /// The way this phone is reached, for tests.
    #[cfg(test)]
    pub(crate) fn link(&self) -> &Link {
        &self.link
    }

    /// The phone `serial` reached through `link`, for tests.
    #[cfg(test)]
    pub(crate) fn through(serial: impl Into<String>, link: Link) -> Self {
        AdbDevice {
            serial: serial.into(),
            link: Arc::new(link),
            keep_helper: false,
        }
    }
}

impl Device for AdbDevice {
    fn serial(&self) -> &str {
        &self.serial
    }

    fn keeps_helper(&self) -> bool {
        self.keep_helper
    }

    fn id(&self) -> String {
        id_in(&self.serial, &self.link)
    }

    /// adb does not say when a shell line failed to run: an empty answer is how a gone phone
    /// shows, so this is always Ok.
    fn shell(&self, line: &str) -> Result<String, String> {
        let out = self.link.run(&self.serial, Line::Shell(line), TEXT);
        Ok(printed_text(out))
    }

    fn shell_counted(&self, line: &str, on_lines: &dyn Fn(usize)) -> Result<String, String> {
        let out = self
            .link
            .run_counted(&self.serial, Line::Shell(line), TEXT, on_lines);
        Ok(printed_text(out))
    }

    fn shell_to_end(&self, line: &str) -> Result<String, String> {
        self.link
            .quick(&self.serial, Line::Shell(line), MINUTE, MAX_QUICK_OUTPUT)
            .map(|o| String::from_utf8_lossy(&o).into_owned())
            .map_err(|e| e.to_string())
    }

    fn shell_through(&self, line: &str) -> Result<String, String> {
        let out = self.link.run(&self.serial, Line::Shell(line), THROUGH);
        Ok(printed_text(out))
    }

    fn exec_out(&self, line: &str) -> Vec<u8> {
        self.link.run(&self.serial, Line::Exec(line), COPY)
    }

    fn pull(&self, remotes: &[&str], to: &Path) {
        self.link.pull(&self.serial, remotes, to);
    }

    fn pull_landed(&self, files: &[Listed<'_>], to: &Path) -> Vec<Option<Landed>> {
        self.link.pull_landed(&self.serial, files, to)
    }

    fn pull_listed(&self, files: &[Listed<'_>], to: &Path) -> Vec<Option<Landed>> {
        self.link.pull_listed(&self.serial, files, to)
    }

    fn push(&self, locals: &[PathBuf], to: &str) -> Result<(), String> {
        self.link.push(&self.serial, locals, to);
        Ok(())
    }

    fn send(&self, files: &mut [Outgoing<'_>], dir: &str) -> Option<Vec<Sent>> {
        Some(self.link.send(&self.serial, files, dir))
    }

    fn install_streamed(&self, pieces: &mut [Piece<'_>]) -> StreamedInstall {
        self.link.install(&self.serial, pieces)
    }

    fn install(&self, apks: &[PathBuf]) -> Result<(), String> {
        // Without -r an app that is already there fails instead of being replaced.
        let mut c = adb();
        c.args(["-s", &self.serial, "install-multiple"]).args(apks);
        // With the error output: adb says there why the phone refused the app.
        let said = run_said(c).ok_or_else(|| NO_ADB.to_string())?;
        if said_success(&said) {
            Ok(())
        } else {
            Err(said)
        }
    }

    fn connected(&self) -> bool {
        self.link.connected(&self.serial)
    }

    fn interrupted(&self) -> Option<JobError> {
        if stopped() {
            Some(JobError::Stopped)
        } else if stalled(&self.serial) {
            Some(JobError::Stalled)
        } else if !self.connected() {
            Some(JobError::Disconnected)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A phone whose answer to any line naming `cut` stops before its end line.
    struct CutShort {
        cut: &'static str,
    }

    impl Device for CutShort {
        fn serial(&self) -> &str {
            "cut"
        }

        fn id(&self) -> String {
            "cut".into()
        }

        fn shell(&self, line: &str) -> Result<String, String> {
            self.shell_to_end(line)
        }

        fn shell_to_end(&self, line: &str) -> Result<String, String> {
            let (cmd, end) = line.rsplit_once("; echo ").unwrap();
            if cmd.contains(self.cut) {
                Ok("half\n".into())
            } else {
                Ok(format!("{cmd}\n{end}\n"))
            }
        }

        fn pull(&self, _: &[&str], _: &Path) {}

        fn push(&self, _: &[PathBuf], _: &str) -> Result<(), String> {
            Ok(())
        }

        fn install(&self, _: &[PathBuf]) -> Result<(), String> {
            Ok(())
        }

        fn connected(&self) -> bool {
            true
        }
    }

    #[test]
    fn a_batch_that_did_not_answer_names_its_paths() {
        let paths: Vec<String> = (0..150).map(|i| format!("/sdcard/{i}")).collect();
        let paths: Vec<&str> = paths.iter().map(String::as_str).collect();

        let each = CutShort { cut: "/sdcard/120" }.shell_each("rm -f", &paths);

        assert_eq!(each.unanswered, paths[100..]);
        assert!(each.out.starts_with("rm -f '/sdcard/0'"));
        assert!(!each.out.contains("half"));
    }

    /// A phone that takes over a minute to hash: a command run to the end gives up on it, one
    /// run as long as the phone answers does not.
    struct SlowHash;

    impl Device for SlowHash {
        fn serial(&self) -> &str {
            "slow"
        }

        fn id(&self) -> String {
            "slow".into()
        }

        fn shell(&self, line: &str) -> Result<String, String> {
            let (cmd, end) = line.rsplit_once("; echo ").unwrap();
            Ok(format!("{cmd}\n{end}\n"))
        }

        fn shell_to_end(&self, _: &str) -> Result<String, String> {
            Err("no answer in time".into())
        }

        fn pull(&self, _: &[&str], _: &Path) {}

        fn push(&self, _: &[PathBuf], _: &str) -> Result<(), String> {
            Ok(())
        }

        fn install(&self, _: &[PathBuf]) -> Result<(), String> {
            Ok(())
        }

        fn connected(&self) -> bool {
            true
        }
    }

    #[test]
    fn hashing_waits_for_a_slow_phone() {
        let each = SlowHash.hash_each(&["/sdcard/big.mp4"]);

        assert!(each.unanswered.is_empty());
        assert!(each.out.starts_with("sha256sum '/sdcard/big.mp4'"));
    }
}
