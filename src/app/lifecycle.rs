//! Closing the window while a job runs, and cleaning up after an earlier run that crashed.

use crate::*;

/// How long a stopping job may take before the window offers to close anyway.
const STOP_WAIT: Duration = Duration::from_secs(10);

/// Closing must ask first while any job runs: closing cuts it off part way.
pub(crate) fn close_needs_asking(busy: bool, tool_busy: Option<&str>) -> bool {
    busy || tool_busy.is_some()
}

/// Tools that look at `tools::STOP` and so can stop early; the others always run to the end.
pub(crate) fn tool_can_stop(tool: &str) -> bool {
    matches!(tool, "dupes" | "heic" | "zip")
}

/// Deletes the folders of plain copies that earlier runs left behind in `temp`: a run that
/// crashed or was killed never deleted its own. This run's folder (`pid`) is kept.
pub(crate) fn remove_old_open_copies(temp: &Path, pid: u32) {
    let Ok(entries) = fs::read_dir(temp) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let other_run = name
            .to_str()
            .and_then(|n| n.strip_prefix("phone-backup-open-"))
            .and_then(|n| n.parse::<u32>().ok())
            .is_some_and(|n| n != pid);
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
        if ctx.input(|i| i.viewport().close_requested())
            && close_needs_asking(self.busy.load(Ordering::Relaxed), self.tool_busy)
            && !self.force_close
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            if !self.closing {
                self.confirm_close = true;
                self.stop_only = false;
            }
        }
        if self.closing && !running {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        // The job ended while this was being asked: nothing is left to stop.
        if self.confirm_close && !running {
            self.confirm_close = false;
        }
        if self.confirm_close {
            self.close_question(ctx);
        }
        if self.closing && running {
            self.still_stopping(ctx);
        }
    }

    /// Asks whether to stop the running job (and close, unless Stop was pressed).
    fn close_question(&mut self, ctx: &egui::Context) {
        let tool = self
            .tool_busy
            .filter(|_| !self.busy.load(Ordering::Relaxed));
        let (title, body, go, stay) = match tool {
            Some(tool) if tool_can_stop(tool) => (
                "Stop and close?",
                "The tool stops first. What it has finished is kept; the backup itself is not left half changed.",
                "Stop and close",
                "Keep going",
            ),
            Some(_) => (
                "Close when the tool ends?",
                "This tool cannot stop part way. The window closes when it has finished.",
                "Close when done",
                "Keep open",
            ),
            None => self.job_close_words(),
        };
        let go = if self.stop_only { "Stop" } else { go };
        // Esc or a click outside means keep going, the safe answer.
        if let Some(yes) = confirm(ctx, title, go, stay, true, |ui| {
            ui.add(egui::Label::new(body).wrap());
        }) {
            if yes {
                job::STOP.store(true, Ordering::Relaxed);
                if tool.is_some() {
                    tools::STOP.store(true, Ordering::Relaxed);
                }
                self.closing = !self.stop_only;
                self.closing_since = self.closing.then(Instant::now);
            }
            self.confirm_close = false;
        }
    }

    /// The close question for a job of the command bar: title, what is kept, and the buttons.
    fn job_close_words(&self) -> (&'static str, &'static str, &'static str, &'static str) {
        let transfer = self.tab == Tab::Transfer && self.job == Job::Restore;
        let stop = "Stop and close";
        match self.job {
            _ if transfer => (
                "Stop the transfer?",
                "Files copied so far are kept.",
                stop,
                "Keep transferring",
            ),
            Job::Restore => (
                "Stop restoring?",
                "Everything restored so far stays on the phone.",
                stop,
                "Keep restoring",
            ),
            Job::Backup => (
                "Stop the backup?",
                "Files copied so far are kept. The next backup continues where this one stopped.",
                stop,
                "Keep backing up",
            ),
            Job::Copy => (
                "Stop copying?",
                "Files copied so far stay in the backup.",
                stop,
                "Keep copying",
            ),
            Job::Verify => (
                "Stop checking the backup?",
                "The backup is not changed. You can check it again later.",
                stop,
                "Keep checking",
            ),
            Job::Export => (
                "Stop exporting?",
                "Files exported so far are kept. The backup itself is not changed.",
                stop,
                "Keep exporting",
            ),
            Job::Protect => (
                "Stop changing the backup?",
                "Files changed so far are kept. Choose Lock on the backup again to finish.",
                stop,
                "Keep going",
            ),
            Job::Delete => (
                "Close when the delete ends?",
                "Windows is moving the backup to the Recycle Bin. The window closes when it has finished.",
                "Close when done",
                "Keep open",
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
        let answer = confirm(
            ctx,
            "Still stopping",
            "Close anyway",
            "Keep waiting",
            true,
            |ui| {
                ui.add(
                    egui::Label::new(
                        "The job has not stopped yet. Closing now may leave its last file half done; the next run can repeat it.",
                    )
                    .wrap(),
                );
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

    #[test]
    fn closing_asks_while_a_tool_runs() {
        assert!(close_needs_asking(false, Some("zip")));
        assert!(close_needs_asking(true, None));
        assert!(!close_needs_asking(false, None));
    }

    #[test]
    fn old_runs_plain_copies_are_removed_and_this_runs_are_kept() {
        let temp = tempfile::tempdir().unwrap();
        let (old, mine, other) = (
            temp.path().join("phone-backup-open-999999"),
            temp.path().join("phone-backup-open-42"),
            temp.path().join("phone-backup-opener"),
        );
        for dir in [&old, &mine, &other] {
            fs::create_dir_all(dir.join("ab12")).unwrap();
        }
        remove_old_open_copies(temp.path(), 42);
        assert!(!old.exists());
        assert!(mine.exists() && other.exists());
    }
}
