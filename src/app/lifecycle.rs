//! Closing the window while a job runs, and cleaning up after an earlier run that crashed.

use crate::*;

/// How long a stopping job may take before the window offers to close anyway.
const STOP_WAIT: Duration = Duration::from_secs(10);

/// Closing must ask first while any job runs: closing cuts it off part way.
pub(crate) fn close_needs_asking(busy: bool, tool_busy: Option<&str>) -> bool {
    busy || tool_busy.is_some()
}

/// Closing must also ask while a new recovery key is on screen or waiting its turn to be shown
/// and not yet ticked as kept, or while a password is being set or checked: the key is shown
/// only once.
pub(crate) fn key_at_risk(ask: Option<&Ask>, waiting: &[Ask], ask_busy: bool) -> bool {
    let unkept = |a: &Ask| matches!(a, Ask::Recovery(_, _, false));
    ask_busy || ask.is_some_and(unkept) || waiting.iter().any(unkept)
}

/// The title and words of the dialog shown when a job asked to end has not, after a while.
/// `stoppable` is false for a job that cannot stop part way and was left to finish: a tool that
/// cannot stop, or a delete. `messages_app` is true while a restore may have made the helper the
/// phone's messages app: closing now leaves it so.
pub(crate) fn still_stopping_words(stoppable: bool, messages_app: bool) -> (&'static str, String) {
    if !stoppable {
        return (
            tr("Still working"),
            tr("It has not finished yet. It cannot stop part way, so closing now may leave it half done.")
                .into(),
        );
    }
    let mut words = tr("The job has not stopped yet. Closing now may leave its last file half done; the next run can repeat it.").to_string();
    if messages_app {
        words += tr(
            " Phone Backup Helper is still the messages app on the phone: choose your messages app again in Settings, under Default apps.",
        );
    }
    (tr("Still stopping"), words)
}

/// Tools that look at their Stop button and so can stop early; the others always run to the end.
pub(crate) fn tool_can_stop(tool: &str) -> bool {
    matches!(
        tool,
        "photos"
            | "search"
            | "import"
            | "dupes"
            | "heic"
            | "small"
            | "phone"
            | "zip"
            | "manage"
            | "home"
    )
}

/// The name that lets only one Phone Backup window run at a time.
pub(crate) const ONE_WINDOW: &str = "PhoneBackup-one-window";

/// The app's name on Linux desktops, reversed from its website's address: the window's app id
/// and the name of its desktop file and icon, so the dock shows the app's own icon.
#[cfg(target_os = "linux")]
pub(crate) const APP_ID: &str = "in.oddlybuilt.phonebackup";

/// What a second window says before it closes.
pub(crate) const ALREADY_OPEN: &str = msg!(
    "Phone Backup is already open. Only one window can run at a time, so two never change the same backup at once: use the window that is open."
);

/// Held while this window runs. Two windows on one backup would undo each other's work: each
/// removes the other's half-copied files and rewrites its checksum list. The operating system
/// lets go of it when the process ends however it ends, so a crash never leaves it held.
pub(crate) struct OneWindow {
    #[cfg(windows)]
    held: Option<windows_sys::Win32::Foundation::HANDLE>,
    /// Kept open only to hold its lock.
    #[cfg(not(windows))]
    #[allow(dead_code)]
    held: Option<fs::File>,
}

impl OneWindow {
    /// Claims `name` for this process. None when another running window holds it. When the
    /// system cannot tell, the window runs anyway: refusing to start would help no one.
    #[cfg(windows)]
    pub(crate) fn claim(name: &str) -> Option<OneWindow> {
        use windows_sys::Win32::Foundation::{
            CloseHandle, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, GetLastError,
        };
        use windows_sys::Win32::System::Threading::CreateMutexW;
        // Per signed-in user: another user's window cannot be reached to switch to.
        let wide: Vec<u16> = format!("Local\\{name}").encode_utf16().chain([0]).collect();
        // SAFETY: `wide` ends with a NUL and outlives the call; no attributes are passed.
        let (handle, error) = unsafe {
            let handle = CreateMutexW(std::ptr::null(), 0, wide.as_ptr());
            (handle, GetLastError())
        };
        if handle.is_null() {
            // Made by a window running with other rights: it is there all the same.
            return (error != ERROR_ACCESS_DENIED).then_some(OneWindow { held: None });
        }
        if error == ERROR_ALREADY_EXISTS {
            // SAFETY: the handle was just opened here and is closed once.
            unsafe { CloseHandle(handle) };
            return None;
        }
        Some(OneWindow { held: Some(handle) })
    }

    /// Claims `name` for this process. None when another running window holds it. When the
    /// system cannot tell, the window runs anyway: refusing to start would help no one.
    #[cfg(not(windows))]
    pub(crate) fn claim(name: &str) -> Option<OneWindow> {
        let path = lock_file(|key| env::var_os(key), &env::temp_dir(), user_id(), name);
        let Ok(file) = fs::File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
        else {
            return Some(OneWindow { held: None });
        };
        match file.try_lock() {
            Ok(()) => Some(OneWindow { held: Some(file) }),
            Err(fs::TryLockError::WouldBlock) => None,
            Err(fs::TryLockError::Error(_)) => Some(OneWindow { held: None }),
        }
    }

    /// True when this window holds the claim, not only runs because the system could not tell.
    #[cfg(test)]
    fn holds(&self) -> bool {
        self.held.is_some()
    }
}

#[cfg(windows)]
impl Drop for OneWindow {
    fn drop(&mut self) {
        if let Some(handle) = self.held.take() {
            // SAFETY: the handle was opened by `claim` and is closed once.
            unsafe { windows_sys::Win32::Foundation::CloseHandle(handle) };
        }
    }
}

/// The file the one-window lock `name` is kept in off Windows: in the user's own runtime folder
/// (`XDG_RUNTIME_DIR`), which no other user can reach and which the system empties at sign-out.
/// When that is not set, as after `su` or `startx`, in the temporary folder every user shares,
/// under a name with the user's number (`user`): one user's lock never stands in another's way,
/// and no user can take another's.
#[cfg(not(windows))]
fn lock_file(
    env: impl Fn(&str) -> Option<std::ffi::OsString>,
    temp: &Path,
    user: Option<u32>,
    name: &str,
) -> std::path::PathBuf {
    match env("XDG_RUNTIME_DIR")
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_absolute())
    {
        Some(own) => own.join(format!("{name}.lock")),
        None => match user {
            Some(user) => temp.join(format!("{name}-{user}.lock")),
            None => temp.join(format!("{name}.lock")),
        },
    }
}

/// The number of the user this app runs as: the owner of its own entry in /proc. None where
/// the system does not say.
#[cfg(not(windows))]
fn user_id() -> Option<u32> {
    #[cfg(unix)]
    return fs::metadata("/proc/self")
        .ok()
        .map(|m| std::os::unix::fs::MetadataExt::uid(&m));
    #[cfg(not(unix))]
    None
}

/// Tells the user a window is already open, for a second window that will not start.
pub(crate) fn say_already_open() {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONINFORMATION, MB_OK, MessageBoxW};
        let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
        let (text, title) = (wide(tr(ALREADY_OPEN)), wide("Phone Backup"));
        // SAFETY: both strings end with a NUL and outlive the call; no owner window.
        unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                text.as_ptr(),
                title.as_ptr(),
                MB_OK | MB_ICONINFORMATION,
            )
        };
    }
    #[cfg(not(windows))]
    eprintln!("{ALREADY_OPEN}");
    // Started from the app menu there is no terminal to read: the desktop shows a notification.
    #[cfg(target_os = "linux")]
    let _ = std::process::Command::new("/usr/bin/notify-send")
        .args(["--app-name=Phone Backup", &format!("--icon={APP_ID}")])
        .args(["Phone Backup", tr(ALREADY_OPEN)])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
}

/// Deletes the folders of plain copies that earlier runs left behind in `temp`: a run that
/// crashed or was killed never deleted its own. This run's folder (`pid`) is kept, and so is
/// that of a run still going, unless nothing was added to it for [`OPEN_COPIES_KEPT`]: one
/// window runs per user session, but a second session of the same user shares this temp
/// folder, and a window runs anyway when the system cannot say whether another is open.
pub(crate) fn remove_old_open_copies(temp: &Path, pid: u32) {
    remove_open_copies_older_than(temp, pid, OPEN_COPIES_KEPT);
}

/// How long the folder of a run that still seems to go keeps its plain copies with nothing
/// added. After a crash Windows may give the run's number to another program, which would
/// otherwise keep them for as long as it runs.
const OPEN_COPIES_KEPT: Duration = Duration::from_secs(24 * 60 * 60);

fn remove_open_copies_older_than(temp: &Path, pid: u32, kept: Duration) {
    let Ok(entries) = fs::read_dir(temp) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let untouched = || {
            entry
                .metadata()
                .and_then(|m| m.modified())
                .is_ok_and(|t| t.elapsed().is_ok_and(|age| age >= kept))
        };
        let other_run = name
            .to_str()
            .and_then(|n| n.strip_prefix("phone-backup-open-"))
            .and_then(|n| n.parse::<u32>().ok())
            .is_some_and(|n| n != pid && (!disk::process_alive(n) || untouched()));
        // Never a link: only a real folder of this app's is removed.
        if other_run && entry.file_type().is_ok_and(|t| t.is_dir()) {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

impl App {
    /// Closing while a job runs asks first, then stops it cleanly instead of cutting it off;
    /// the window closes once the job has ended.
    pub(crate) fn closing_window(&mut self, ctx: &egui::Context) {
        let running = self.running();
        let key = key_at_risk(self.ask.as_ref(), &self.asks_waiting, self.ask_busy);
        if ctx.input(|i| i.viewport().close_requested()) && !self.force_close {
            if key && !self.key_close_ok {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.confirm_key_close = true;
            } else if close_needs_asking(self.busy.load(Ordering::Relaxed), self.tool_busy) {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                if !self.closing {
                    self.confirm_close = true;
                    self.stop_only = false;
                }
            }
        }
        // A send to the cloud asks before the window closes, once nothing else asks: it carries
        // on next time.
        if ctx.input(|i| i.viewport().close_requested())
            && !self.force_close
            && !self.confirm_close
            && !self.confirm_key_close
            && self.cloud.busy.is_some()
            && !self.cloud.close_anyway
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.cloud.close_ask = true;
        }
        // The key was kept, or the password step ended with no key, while this was being asked.
        if self.confirm_key_close && !key {
            self.confirm_key_close = false;
        }
        if self.closing && !running {
            if key && !self.key_close_ok {
                // The job ended with a recovery key on screen: ask once, as for a close, and
                // keep the window open if the answer is to keep it.
                self.closing = false;
                self.confirm_key_close = true;
            } else {
                // The key was already asked about: the close it sends is not asked again.
                self.force_close = self.key_close_ok;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
        // The job ended while this was being asked: nothing is left to stop.
        if self.confirm_close && !running {
            self.confirm_close = false;
        }
        // The close was given up: a later one asks about the key again.
        if !self.closing && !self.confirm_close && !self.force_close {
            self.key_close_ok = false;
        }
        if self.confirm_close {
            self.close_question(ctx);
        }
        if self.closing && running {
            self.still_stopping(ctx);
        }
    }

    /// Asks whether to close while a recovery key is on screen or a password is being set.
    /// Closing anyway goes on to the job's own question when a job runs.
    pub(crate) fn key_close_question(&mut self, ctx: &egui::Context) {
        if !self.confirm_key_close {
            return;
        }
        let body = if self.ask_busy {
            tr(
                "The password is still being set or checked. Closing now may lose its new recovery key before you see it.",
            )
        } else if !matches!(self.ask, Some(Ask::Recovery(_, _, false))) {
            tr(
                "A new recovery key is waiting to be shown. It is shown only once: without it, a forgotten password locks you out of this backup for good.",
            )
        } else {
            tr(
                "Your recovery key is still on screen. It is shown only once: without it, a forgotten password locks you out of this backup for good.",
            )
        };
        // Esc or a click outside means keep open, the safe answer.
        if let Some(yes) = confirm(
            ctx,
            tr("Close anyway?"),
            tr("Close anyway"),
            tr("Keep open"),
            true,
            |ui| {
                ui.add(egui::Label::new(body).wrap());
            },
        ) {
            self.confirm_key_close = false;
            if !yes {
                return;
            }
            self.key_close_ok = true;
            if self.running() {
                if !self.closing {
                    self.confirm_close = true;
                    self.stop_only = false;
                }
            } else {
                self.force_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
    }

    /// Asks whether to stop the running job (and close, unless Stop was pressed).
    fn close_question(&mut self, ctx: &egui::Context) {
        let tool = self
            .tool_busy
            .filter(|_| !self.busy.load(Ordering::Relaxed));
        let (title, body, go, stay) = match tool {
            Some(tool) if tool_can_stop(tool) => (
                tr("Stop and close?"),
                tr(
                    "The tool stops first. What it has finished is kept; the backup itself is not left half changed.",
                ),
                tr("Stop and close"),
                tr("Keep going"),
            ),
            Some(_) => (
                tr("Close when the tool ends?"),
                tr("This tool cannot stop part way. The window closes when it has finished."),
                tr("Close when done"),
                tr("Keep open"),
            ),
            None => self.job_close_words(),
        };
        let go = if self.stop_only { tr("Stop") } else { go };
        // Esc or a click outside means keep going, the safe answer.
        if let Some(yes) = confirm(ctx, title, go, stay, true, |ui| {
            ui.add(egui::Label::new(body).wrap());
        }) {
            if yes {
                self.cancel.stop();
                // Stop also drops a backup that was waiting for this one to end.
                self.again = false;
                if tool.is_some() {
                    self.tool_cancel.stop();
                }
                self.closing = !self.stop_only;
                self.closing_since = self.closing.then(Instant::now);
            }
            self.confirm_close = false;
        }
    }

    /// The close question for a job of the command bar: title, what is kept, and the buttons.
    fn job_close_words(&self) -> (&'static str, &'static str, &'static str, &'static str) {
        // In Help, Settings or its pages, the words are those of the page the job runs on.
        let page = if side_page(self.tab) {
            self.job_page
        } else {
            self.tab
        };
        let transfer = page == Tab::Transfer && self.job == Job::Restore;
        let stop = tr("Stop and close");
        match self.job {
            _ if transfer => (
                tr("Stop the transfer?"),
                tr("Files copied so far are kept."),
                stop,
                tr("Keep transferring"),
            ),
            Job::Restore => (
                tr("Stop restoring?"),
                tr("Everything restored so far stays on the phone."),
                stop,
                tr("Keep restoring"),
            ),
            Job::Backup => (
                tr("Stop the backup?"),
                tr(
                    "Files copied so far are kept. The next backup continues where this one stopped.",
                ),
                stop,
                tr("Keep backing up"),
            ),
            Job::Copy => (
                tr("Stop copying?"),
                tr("Files copied so far stay in the backup."),
                stop,
                tr("Keep copying"),
            ),
            Job::Verify => (
                tr("Stop checking the backup?"),
                tr("The backup is not changed. You can check it again later."),
                stop,
                tr("Keep checking"),
            ),
            Job::Drill => (
                tr("Stop the test restore?"),
                tr("The backup is not changed, and the test copies made so far are deleted."),
                stop,
                tr("Keep testing"),
            ),
            Job::Export => (
                tr("Stop exporting?"),
                tr("Files exported so far are kept. The backup itself is not changed."),
                stop,
                tr("Keep exporting"),
            ),
            Job::Protect => (
                tr("Stop changing the backup?"),
                tr("Files changed so far are kept. Choose Lock on the backup again to finish."),
                stop,
                tr("Keep going"),
            ),
            Job::Delete => (
                tr("Close when the delete ends?"),
                tr(phone_backup::by_system!(
                    "Windows is moving the backup to the Recycle Bin. The window closes when it has finished.",
                    "The backup is being moved to the Trash. The window closes when it has finished."
                )),
                tr("Close when done"),
                tr("Keep open"),
            ),
        }
    }

    /// A job that does not stop (a phone or drive that stopped answering) must not keep the
    /// window open for ever: after a while, closing anyway is offered.
    fn still_stopping(&mut self, ctx: &egui::Context) {
        let since = *self.closing_since.get_or_insert_with(Instant::now);
        if since.elapsed() < STOP_WAIT {
            ctx.request_repaint_after(Duration::from_millis(500));
            return;
        }
        let stoppable = match self.tool_busy {
            Some(tool) if !self.busy.load(Ordering::Relaxed) => tool_can_stop(tool),
            _ => self.job != Job::Delete,
        };
        let (title, words) = still_stopping_words(
            stoppable,
            phone::HOLDS_MESSAGES_ROLE.load(Ordering::Relaxed),
        );
        let answer = confirm(
            ctx,
            title,
            tr("Close anyway"),
            tr("Keep waiting"),
            true,
            |ui| {
                ui.add(egui::Label::new(words).wrap());
            },
        );
        match answer {
            Some(true) => {
                self.force_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Some(false) => self.closing_since = Some(Instant::now()),
            None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(windows))]
    #[test]
    fn the_one_window_lock_is_kept_in_the_users_own_runtime_folder() {
        let temp = Path::new("/tmp");
        let runtime =
            |set: &'static str| move |key: &str| (key == "XDG_RUNTIME_DIR").then(|| set.into());
        let lock = |env: &dyn Fn(&str) -> Option<std::ffi::OsString>, user| {
            lock_file(env, temp, user, "PhoneBackup-one-window")
        };
        assert_eq!(
            lock(&runtime("/run/user/1000"), Some(1000)),
            Path::new("/run/user/1000/PhoneBackup-one-window.lock")
        );
        // A relative folder would depend on where the app was started from. In the shared
        // temporary folder each user has a lock of their own.
        assert_eq!(
            lock(&runtime("run"), Some(1000)),
            temp.join("PhoneBackup-one-window-1000.lock")
        );
        assert_eq!(
            lock(&|_: &str| None, Some(1001)),
            temp.join("PhoneBackup-one-window-1001.lock")
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_user_this_app_runs_as_is_known_on_linux() {
        use std::os::unix::fs::MetadataExt;
        let mine = tempfile::tempfile().unwrap().metadata().unwrap().uid();
        assert_eq!(user_id(), Some(mine));
    }

    /// A name no real window and no other test uses.
    fn test_name(what: &str) -> String {
        format!("PhoneBackup-test-{what}-{}", std::process::id())
    }

    #[test]
    fn a_second_window_is_refused() {
        let name = test_name("second");
        let first = OneWindow::claim(&name).unwrap();

        let second = OneWindow::claim(&name);

        assert!(first.holds());
        assert!(second.is_none());
    }

    #[test]
    fn a_window_can_open_again_once_the_first_has_closed() {
        let name = test_name("again");
        drop(OneWindow::claim(&name).unwrap());

        let again = OneWindow::claim(&name);

        assert!(again.is_some_and(|w| w.holds()));
    }

    #[test]
    fn a_job_left_to_finish_is_not_said_to_be_stopping() {
        let (title, words) = still_stopping_words(false, false);

        assert_eq!(title, "Still working");
        assert!(words.contains("cannot stop part way"), "{words}");
        assert_eq!(still_stopping_words(true, false).0, "Still stopping");
    }

    #[test]
    fn a_recovery_key_shown_as_the_job_ends_is_asked_about_once_and_can_stay() {
        let ctx = egui::Context::default();
        let mut app = App::with(
            ctx.clone(),
            crate::prefs::Prefs::from_kv(|_| None, std::env::temp_dir()),
        );
        // Close was chosen while the job ran; it ended by showing a new recovery key.
        app.closing = true;
        app.ask = Some(Ask::Recovery(
            PathBuf::from("C:/backup"),
            String::from("ABCD").into(),
            false,
        ));

        app.closing_window(&ctx);
        assert!(app.confirm_key_close && !app.closing);
        // Keep open: the question does not come back.
        app.confirm_key_close = false;
        app.closing_window(&ctx);
        assert!(!app.confirm_key_close && !app.closing);
    }

    #[test]
    fn closing_anyway_during_a_messages_restore_says_to_switch_back() {
        let (_, during) = still_stopping_words(true, true);
        let (_, other) = still_stopping_words(true, false);

        assert!(
            during.contains("choose your messages app again in Settings, under Default apps"),
            "{during}"
        );
        assert!(!other.contains("messages app"), "{other}");
    }

    #[test]
    fn closing_asks_while_a_tool_runs() {
        assert!(close_needs_asking(false, Some("zip")));
        assert!(close_needs_asking(true, None));
        assert!(!close_needs_asking(false, None));
    }

    #[test]
    fn closing_asks_while_a_recovery_key_is_on_screen() {
        let key = |kept| {
            Ask::Recovery(
                PathBuf::from("C:/backup"),
                String::from("ABCD").into(),
                kept,
            )
        };

        assert!(key_at_risk(Some(&key(false)), &[], false));
        // Ticked as kept: the user has it.
        assert!(!key_at_risk(Some(&key(true)), &[], false));
        // A password being set may end in a key.
        assert!(key_at_risk(None, &[], true));
        assert!(!key_at_risk(None, &[], false));
        assert!(!key_at_risk(
            Some(&Ask::Note("a".into(), "b".into())),
            &[],
            false
        ));
    }

    #[test]
    fn closing_asks_while_a_recovery_key_waits_behind_another_question() {
        let key = Ask::Recovery(
            PathBuf::from("C:/backup"),
            String::from("ABCD").into(),
            false,
        );
        let note = Ask::Note("a".into(), "b".into());

        assert!(key_at_risk(Some(&note), &[key], false));
        assert!(!key_at_risk(
            Some(&note),
            &[Ask::Note("c".into(), "d".into())],
            false
        ));
    }

    #[test]
    fn closing_anyway_with_a_key_during_a_job_asks_about_the_key_once() {
        let ctx = egui::Context::default();
        let mut app = App::with(
            ctx.clone(),
            crate::prefs::Prefs::from_kv(|_| None, std::env::temp_dir()),
        );
        app.ask = Some(Ask::Recovery(
            PathBuf::from("C:/backup"),
            String::from("ABCD").into(),
            false,
        ));
        // "Close anyway" was chosen for the key, then "Stop and close" for the job, which has
        // now ended.
        app.key_close_ok = true;
        app.closing = true;

        app.closing_window(&ctx);

        assert!(!app.confirm_key_close);
        assert!(app.force_close);
    }

    #[test]
    fn keeping_the_job_going_asks_about_the_key_again_next_time() {
        let ctx = egui::Context::default();
        let mut app = App::with(
            ctx.clone(),
            crate::prefs::Prefs::from_kv(|_| None, std::env::temp_dir()),
        );
        // "Close anyway" for the key, then "Keep going" for the job.
        app.key_close_ok = true;

        app.closing_window(&ctx);

        assert!(!app.key_close_ok);
    }

    #[test]
    fn closing_from_settings_during_a_transfer_asks_to_stop_the_transfer() {
        let mut app = App::with(
            egui::Context::default(),
            crate::prefs::Prefs::from_kv(|_| None, std::env::temp_dir()),
        );
        app.job = Job::Restore;
        app.tab = Tab::Transfer;
        app.busy.store(true, Ordering::Relaxed);

        app.go(Tab::Settings);

        assert_eq!(app.job_close_words().0, "Stop the transfer?");
        // Privacy and License open from Settings during a job too.
        app.go(Tab::Privacy);
        assert_eq!(app.job_close_words().0, "Stop the transfer?");
        app.tab = Tab::Restore;
        assert_eq!(app.job_close_words().0, "Stop restoring?");
    }

    #[test]
    fn a_new_key_that_arrives_after_closing_anyway_is_asked_about_again() {
        let ctx = egui::Context::default();
        let mut app = App::with(
            ctx.clone(),
            crate::prefs::Prefs::from_kv(|_| None, std::env::temp_dir()),
        );
        // "Close anyway" was chosen while a password was being set, then "Stop and close" for
        // the job. A second backup's key arrives before the job ends.
        app.key_close_ok = true;
        app.closing = true;
        app.offer_ask(Ask::Recovery(
            PathBuf::from("C:/other"),
            String::from("EFGH").into(),
            false,
        ));

        app.closing_window(&ctx);

        assert!(app.confirm_key_close);
        assert!(!app.force_close);
    }

    /// A process that runs until its input is closed.
    fn waiting_process() -> std::process::Child {
        let mut command = if cfg!(windows) {
            let mut c = Command::new("findstr");
            c.arg("x");
            c
        } else {
            Command::new("cat")
        };
        command
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap()
    }

    /// A folder of opened copies made by run `pid`, holding one copy.
    fn opened_by(temp: &Path, pid: u32) -> PathBuf {
        let dir = temp.join(format!("phone-backup-open-{pid}"));
        fs::create_dir_all(dir.join("ab12")).unwrap();
        fs::write(dir.join("ab12/photo.jpg"), "photo").unwrap();
        dir
    }

    #[test]
    fn opened_copies_of_an_ended_run_are_removed() {
        let temp = tempfile::tempdir().unwrap();
        let mut ended = waiting_process();
        drop(ended.stdin.take());
        ended.wait().unwrap();
        let old = opened_by(temp.path(), ended.id());

        remove_old_open_copies(temp.path(), std::process::id());

        assert!(!old.exists());
    }

    #[test]
    fn opened_copies_of_a_running_app_are_kept() {
        let temp = tempfile::tempdir().unwrap();
        let mut running = waiting_process();
        let theirs = opened_by(temp.path(), running.id());

        remove_old_open_copies(temp.path(), std::process::id());

        let kept = theirs.exists();
        drop(running.stdin.take());
        running.wait().unwrap();
        assert!(kept);
    }

    /// Windows may give an ended run's number to another program, which then looks like it.
    #[test]
    fn opened_copies_untouched_for_too_long_are_removed_even_if_their_number_runs() {
        let temp = tempfile::tempdir().unwrap();
        let mut running = waiting_process();
        let theirs = opened_by(temp.path(), running.id());

        remove_open_copies_older_than(temp.path(), std::process::id(), Duration::ZERO);

        let kept = theirs.exists();
        drop(running.stdin.take());
        running.wait().unwrap();
        assert!(!kept);
    }

    #[test]
    fn this_runs_opened_copies_and_other_folders_are_kept() {
        let temp = tempfile::tempdir().unwrap();
        let mine = opened_by(temp.path(), std::process::id());
        let other = temp.path().join("phone-backup-opener");
        fs::create_dir_all(&other).unwrap();

        remove_old_open_copies(temp.path(), std::process::id());

        assert!(mine.exists() && other.exists());
    }
}
