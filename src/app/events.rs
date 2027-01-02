//! What the window does with the news workers send it. Kept apart from drawing, so it can be
//! tested without a window.

use crate::jobs::{End, Event, backup_outcome};
use crate::*;

/// The progress line and how full the bar is, for `done` of `total` items of `job`.
/// The bar never passes the end, even when files appear while the job runs.
pub(crate) fn progress_words(job: Job, done: usize, total: usize) -> (String, Option<f32>) {
    let (verb, past) = match job {
        Job::Verify | Job::Drill => ("Checking", "checked"),
        Job::Protect => ("Changing", "changed"),
        _ => ("Copying", "copied"),
    };
    if total > 0 {
        let line = format!("{verb} {} of {}…", count(done.min(total)), files(total));
        (line, Some((done as f32 / total as f32).min(1.0)))
    } else {
        (format!("{} {past} so far", files(done)), None)
    }
}

/// True when a test restore looked at the backup: every pass, and every failure whose words
/// start "Test restore failed.". A test that was stopped, had no room or could not start says
/// nothing about the backup.
pub(crate) fn test_ran(r: &Result<String, String>) -> bool {
    r.as_ref()
        .map_or_else(|e| e.starts_with("Test restore failed"), |_| true)
}

/// The serials of the USB-debugging phones in `phones`.
fn adb_serials(phones: &[Phone]) -> Vec<String> {
    phones
        .iter()
        .filter_map(|p| match p {
            Phone::Adb { serial, .. } => Some(serial.clone()),
            _ => None,
        })
        .collect()
}

/// The File transfer phones in `phones` (name and serial), sorted to compare across looks.
fn mtp_phones(phones: &[Phone]) -> Vec<(String, Option<String>)> {
    let mut out: Vec<_> = phones
        .iter()
        .filter_map(|p| match p {
            Phone::Mtp { name, serial } => Some((name.clone(), serial.clone())),
            _ => None,
        })
        .collect();
    out.sort();
    out
}

/// Whether a password question runs a backup once unlocked: a backup by hand or by itself does;
/// questions that only unlock a backup for something else do not.
fn runs_a_backup(rerun: &Option<Rerun>) -> bool {
    rerun.as_ref().is_some_and(backs_up)
}

/// Whether `rerun` is a backup, by hand or by itself.
pub(crate) fn backs_up(rerun: &Rerun) -> bool {
    matches!(
        rerun,
        Rerun::Job(Job::Backup) | Rerun::Backup(_) | Rerun::ByItself(_)
    )
}

impl App {
    /// Takes in one piece of news from a worker. Messages of a job other than the one running
    /// (or last run) are dropped: they would land on the wrong job's page.
    pub(crate) fn on_event(&mut self, ev: Event) {
        match ev {
            Event::Then(apply) => apply(self),
            Event::Msg(job, _) if job != 0 && job != self.job_id => {}
            Event::Msg(_, msg) => self.on_msg(msg),
            Event::End(job, _) if job != self.job_id => {}
            Event::End(_, end) => {
                self.busy.store(false, Ordering::Relaxed);
                self.to_result = true;
                self.sync_lookout();
                // A job that wrote, or a failed check, may mean the folder sizes shown changed;
                // a passing Verify or test restore only read the backup.
                if !matches!(
                    &end,
                    End::Msg(Msg::Verified(_, Ok(_)) | Msg::Drilled(_, Ok(_)))
                ) {
                    self.sizes_changed();
                }
                match end {
                    End::Msg(msg) => self.on_msg(msg),
                    End::Backup(done, failed) => self.backup_ended(done, failed),
                }
                self.keep_settings_with_warning();
                // A phone that already finished only copies what changed, so this is quick.
                if let Some(rerun) = self.again.take() {
                    self.unlocked(Some(rerun));
                }
            }
        }
    }

    fn backup_ended(&mut self, done: Vec<Summary>, failed: Vec<String>) {
        // The backup may have removed the older version picked for its folder: from now on
        // the latest is shown, never a version that is gone.
        if let Some((folder, name)) = self.version.clone()
            && done.iter().any(|s| s.root == folder)
            && !library::keeps_run(&folder, &name)
        {
            self.use_version(folder, None);
        }
        self.learn_speed(&done);
        // The backup added to the phone's folder: what it holds is read again.
        self.held = None;
        self.merged_seen = None;
        // A backup by itself counts as done only when it gained a Summary of its folder whose
        // report was saved: Stop, an unplugged phone or a missing password ends with no Summary,
        // and a drive pulled out part way can end with a Summary but no saved report. A Summary
        // with files it could not read (`errors` or `problems`) still counts, or one unreadable
        // file would start a backup at every plug-in. The time kept is when it started.
        if let Some((by_itself, started)) = self.auto_running.take()
            && done
                .iter()
                .any(|s| s.root == by_itself.look.root && s.report_saved)
            && let Some(last) = self.auto.get_mut(&by_itself.look.root)
        {
            *last = started;
        }
        let (result, failed) = backup_outcome(done, failed);
        let clean = failed.is_empty() && result.as_ref().is_ok_and(|d| ui::problems(d) == 0);
        self.finished(clean);
        self.result = Some(result);
        self.phones_failed = failed;
        self.stopped_at = self.fraction;
        self.free = None;
        // A reading of the phone cut short by the backup's Stop would otherwise stay.
        self.sizes = None;
        self.tally = None;
    }

    pub(crate) fn on_msg(&mut self, msg: Msg) {
        match msg {
            Msg::Phones(..) | Msg::Adb(..) if self.fixture != Fixture::Real => {}
            Msg::Phones(p) => {
                let before = self.phones.as_deref().map(adb_serials);
                let before_mtp = self.phones.as_deref().map(mtp_phones);
                let now = adb_serials(&p);
                self.airplane_tried.retain(|serial| now.contains(serial));
                self.awake_tried.retain(|serial| now.contains(serial));
                let now_mtp = mtp_phones(&p);
                if before.is_none() {
                    self.there_at_open.clone_from(&now);
                }
                let plugged = auto::arrived(before.as_deref(), &now);
                // Words go once none of the phones listed before is still here; "More than one
                // phone" also goes once at most one is left. This runs before `plugged_in`, so
                // words about a new plug-in are not cleared.
                let more_phones = auto::Wait::MorePhones.words("");
                let none_left = before
                    .as_deref()
                    .is_none_or(|before| !before.iter().any(|serial| now.contains(serial)));
                if none_left
                    || (now.len() <= 1 && self.auto_said.as_deref() == Some(more_phones.as_str()))
                {
                    self.auto_said = None;
                }
                self.phones = Some(p);
                self.keep_settings_with_warning();
                // A list sent again after a job or a failed look may be another phone of the same
                // name with no serial.
                self.mtp_folders = None;
                if let Some((serial, _)) = &self.adb_folders
                    && !now.contains(serial)
                {
                    self.adb_folders = None;
                }
                let gone = |q: &job::FolderQuestion| {
                    if q.mtp {
                        now_mtp.is_empty()
                            || !now.is_empty()
                            || before_mtp
                                .as_deref()
                                .is_some_and(|b| b != now_mtp.as_slice())
                    } else {
                        !now.contains(&q.phone)
                    }
                };
                self.asks_waiting
                    .retain(|a| !matches!(a, Ask::Folder(f, _) if gone(&f.question)));
                if self
                    .ask
                    .as_ref()
                    .is_some_and(|a| matches!(a, Ask::Folder(f, _) if gone(&f.question)))
                {
                    self.ask = None;
                    if !self.asks_waiting.is_empty() {
                        self.ask = Some(self.asks_waiting.remove(0));
                    }
                }
                // Unplugged: the next cable is looked at afresh.
                if self.adb_phone().is_none() {
                    self.cable = None;
                }
                self.airplane_left_on();
                self.awake_left_on();
                self.plugged_in(&plugged);
            }
            Msg::Adb(adb, asked) => {
                let missing = adb == phone::AdbState::Missing;
                self.set_adb(adb);
                if asked {
                    self.adb_checking = false;
                    if std::mem::take(&mut self.adb_check_pressed) {
                        self.adb_err = missing.then(|| ui::NOT_FOUND_YET.into());
                    }
                }
            }
            // Rows only come from the check now running; a restore check collects them.
            Msg::Preview(row) => {
                if let (Some(checking), Some((checked, rows))) = (&self.checking, &mut self.rows)
                    && checking == checked
                {
                    rows.push(row);
                }
            }
            Msg::Status(s) => {
                self.status = s;
                self.now.clear();
                self.fraction = None;
            }
            Msg::Tiles(done, total) => {
                self.tiles = Some((done, total));
                self.moved = self.tiles;
                if self.timed {
                    self.pace.see(self.tiles, self.fraction, Instant::now());
                }
            }
            // A transfer backs up its first phone too; its page shows no such tiles.
            Msg::Settled(s) if self.job == Job::Backup => {
                match self.settled.iter_mut().find(|old| old.kind == s.kind) {
                    Some(old) => *old = old.with(s),
                    None => self.settled.push(s),
                }
            }
            Msg::Settled(_) => {}
            Msg::Onto => {
                self.onto = true;
                // How far a safety backup or a check got says nothing about this copy.
                self.fraction = None;
                self.counted = (0, 0);
            }
            Msg::Back(part, whole) => self.back.push((part, whole)),
            Msg::Warning(w) => self.take_warning(w),
            // Not a copy: no time left shows, and the copy's clock starts with its own first count.
            Msg::Checking { done, total, now } => {
                self.timed = false;
                self.pace.reset();
                self.now = now;
                self.status = format!("Checking {} of {}…", count(done.min(total)), files(total));
                self.fraction = (total > 0).then(|| (done as f32 / total as f32).min(1.0));
            }
            // Not a copy: no time left shows, as for a check of file contents.
            Msg::Step { done, total, line } => {
                self.timed = false;
                self.pace.reset();
                self.now.clear();
                self.status = line;
                self.fraction = (total > 0).then(|| (done as f32 / total as f32).min(1.0));
            }
            Msg::Progress { done, total, now } => {
                let at = Instant::now();
                self.now = now;
                let (line, fraction) = progress_words(self.job, done, total);
                self.status = line;
                // A count that starts over, as the next phone or the next phase of a transfer
                // does, starts the time left over too. Bytes copied belong to the phase before,
                // also when a file failed; a next phone's own, none copied yet, came just before
                // its count.
                let (was_done, was_total) = std::mem::replace(&mut self.counted, (done, total));
                if fraction.is_some() && (total != was_total || done < was_done) {
                    self.timed = false;
                    self.pace.reset();
                    if self.tiles.is_some_and(|(d, _)| d != [0; 6]) {
                        self.tiles = None;
                    }
                }
                // The clock starts at the phase's first counted progress, once: a status line
                // between two counts must not start the time left over.
                if fraction.is_some() && !self.timed {
                    self.progress_from = at;
                    self.timed = true;
                }
                self.fraction = fraction;
                if self.timed {
                    self.pace.see(self.tiles, self.fraction, at);
                }
            }
            Msg::Wifi(r) => {
                self.wifi_working = false;
                self.wifi_msg = Some(r);
            }
            Msg::GotAdb(r) => {
                self.adb_working = false;
                self.adb_err = r.err();
                self.adb_checking = true;
                self.adb_check_pressed = false;
                self.sync_lookout();
                self.lookout.ask_adb();
            }
            Msg::Update(r) => {
                self.update_working = false;
                self.update = Some(r);
            }
            Msg::PhoneReport(r) => {
                self.report_working = false;
                self.report_err = r.err();
            }
            Msg::Transferred(Some((from, folder, ran)), r) => {
                let ran = Arc::new(ran);
                if let Some(plan) = &mut self.checking {
                    plan.1 = folder.clone();
                    plan.4 = Some(ran.clone());
                }
                self.source = Some((from, folder, ran));
                if let Some(plan) = self.checking.take() {
                    self.preview = Some((plan, r));
                }
            }
            // The first phone's backup did not get far enough to check anything: there is no
            // plan to hang the error on, so it shows as the transfer having stopped.
            Msg::Transferred(None, r) => {
                self.checking = None;
                self.finished(false);
                self.restore_msg = Some(Err(match r {
                    Ok(m) | Err(m) => m,
                }));
                self.stopped_at = self.copied_back();
            }
            Msg::Tidied(r) => {
                self.finished(r.is_ok());
                if r.is_ok() {
                    self.tidied();
                }
                // A backup whose drive has no Trash: the user is asked before it is deleted for
                // good, as Windows asks when its Recycle Bin cannot take a folder.
                if let (Job::Delete, Err(e), Some((from, None))) = (self.job, &r, &self.tidying)
                    && library::has_no_trash(e)
                {
                    let from = from.clone();
                    self.offer_ask(Ask::DeleteForGood(from));
                }
                self.tidy_msg = Some(r);
                let dir = self.scanned.clone();
                self.rescan(&dir);
            }
            Msg::Locked(root) => {
                let by_itself = match &self.auto_running {
                    Some((by, _)) if by.look.root == root => Some(by.clone()),
                    _ => None,
                };
                if let Some(by) = by_itself {
                    // A backup by itself asks once while its question is open or waiting. A
                    // question that already runs a backup stays; otherwise only the first one
                    // takes the backup by itself over.
                    let (mut asked, mut runs_backup) = (false, false);
                    for ask in self.ask.iter().chain(&self.asks_waiting) {
                        if let Ask::Unlock(path, _, _, rerun, ..) = ask
                            && *path == root
                        {
                            asked = true;
                            if runs_a_backup(rerun) {
                                runs_backup = true;
                            }
                        }
                    }
                    if !asked {
                        self.offer_ask(Ask::unlock(root, Some(Rerun::ByItself(Box::new(by)))));
                    } else if !runs_backup {
                        let first = self
                            .ask
                            .iter_mut()
                            .chain(self.asks_waiting.iter_mut())
                            .find_map(|ask| match ask {
                                Ask::Unlock(path, _, _, rerun, ..) if *path == root => Some(rerun),
                                _ => None,
                            });
                        if let Some(rerun) = first {
                            *rerun = Some(Rerun::ByItself(Box::new(by)));
                        }
                    }
                } else if self.job == Job::Backup && !self.backup_answers.is_empty() {
                    let answers = self.backup_answers.clone();
                    self.offer_ask(Ask::unlock(
                        root,
                        Some(Rerun::Backup(Box::new(BackupRerun { answers }))),
                    ));
                } else if self.job == Job::Restore
                    && let Some(run) = self.transfer_run.clone()
                {
                    self.offer_ask(Ask::unlock(root, Some(Rerun::Transfer(Box::new(run)))));
                } else {
                    self.offer_ask(Ask::unlock(root, Some(Rerun::Job(self.job))));
                }
            }
            Msg::AskFolder(question) => {
                if let Some((by, _)) = &self.auto_running {
                    if by.serial == question.phone {
                        let why = auto::in_doubt(&question.folder);
                        self.auto_said = Some(auto::Wait::NotRead(why).words(&question.model));
                    }
                } else if self.job == Job::Backup {
                    let answers = self.backup_answers.clone();
                    let retry = FolderRetry::Backup;
                    self.offer_ask(Ask::Folder(
                        FolderAsk {
                            question,
                            answers,
                            retry,
                        },
                        false,
                    ));
                } else if self.job == Job::Restore
                    && let Some(run) = self.transfer_run.clone()
                {
                    let answers = run.answers.clone();
                    self.offer_ask(Ask::Folder(
                        FolderAsk {
                            question,
                            answers,
                            retry: FolderRetry::Transfer(Box::new(run)),
                        },
                        false,
                    ));
                }
            }
            Msg::FolderSizes(sizes) => self.got_sizes(sizes),
            Msg::Restored(r) => match self.checking.take() {
                Some(plan) => self.preview = Some((plan, r.map(|(m, _)| m))),
                None => {
                    // A report that could not be saved is never offered: it is an earlier one.
                    if let Ok((said, _)) | Err(said) = &r
                        && backup::names_lost_report(said)
                    {
                        self.restore_report = None;
                    }
                    // Some files or apps not restored is a problem too.
                    self.finished(matches!(r, Ok((_, 0))));
                    self.restore_msg = Some(r);
                    self.stopped_at = self.copied_back();
                }
            },
            // Sizes for a phone that was swapped for another while they were read are dropped.
            Msg::Sizes(serial, list, apps)
                if self.sizes.as_ref().is_some_and(|(s, _)| *s == serial) =>
            {
                self.sizes = Some((
                    serial,
                    Some(Measured {
                        files: Some(list.into()),
                        apps,
                    }),
                ));
                self.tally = None;
            }
            Msg::Sizes(..) => {}
            Msg::Exported(folder, r) => {
                self.finished(r.is_ok());
                // The backup was locked after the export started: its password is asked for.
                match (&r, folder.parent()) {
                    (Err(job::JobError::Locked), Some(backup)) => {
                        self.offer_ask(Ask::unlock(backup.to_path_buf(), None));
                    }
                    _ => self.export_msg = Some((folder, r.map_err(String::from))),
                }
            }
            Msg::Done(r) => match r {
                Ok(done) => self.backup_ended(done, Vec::new()),
                Err(e) => self.backup_ended(Vec::new(), vec![e]),
            },
            Msg::Verified(folder, r) => {
                self.finished(r.is_ok());
                self.verified = Some((folder, r));
            }
            Msg::Drilled(folder, r) => {
                self.finished(r.is_ok());
                if test_ran(&r) {
                    let now = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map_or(0, |d| d.as_secs());
                    self.drills.insert(folder.clone(), (now, r.is_ok()));
                }
                self.drilled = Some((folder, r));
            }
        }
    }

    /// Takes a warning from a backup. Words are for the phone the backup is on now: a warning
    /// without words starts the next phone and takes the warning of the phone before away, and
    /// a warning about another phone than the current one is late and dropped. A new warning
    /// also ends what the display settings button said.
    fn take_warning(&mut self, w: job::Warning) {
        if w.words.is_none() {
            self.job_warning = Some(w);
            self.settings_press.clear();
            return;
        }
        if let Some(serial) = &w.serial {
            let current = self
                .job_warning
                .as_ref()
                .and_then(|old| old.serial.as_deref());
            if current != Some(serial.as_str()) {
                return;
            }
        }
        let same = self
            .job_warning
            .as_ref()
            .is_some_and(|old| old.serial == w.serial && old.words == w.words);
        self.job_warning = Some(w);
        if !same {
            self.settings_press.clear();
        }
    }

    /// A copy or delete finished well: what was chosen for a backup now gone or changed must
    /// not carry over to another under the same name.
    fn tidied(&mut self) {
        let Some((from, into)) = self.tidying.take() else {
            return;
        };
        match (self.job, into) {
            (Job::Delete, _) => self.forget_backup(&from),
            // The backup copied into holds more now: an earlier check or verify no longer fits.
            (Job::Copy, Some(into)) => {
                self.verified.take_if(|(f, _)| *f == into);
                self.drilled.take_if(|(f, _)| *f == into);
                self.preview.take_if(|(p, _)| p.1 == into);
            }
            _ => {}
        }
    }

    /// Forgets everything chosen for or found about the deleted backup at `path`: folder names
    /// repeat, and a new backup there must start clean.
    pub(crate) fn forget_backup(&mut self, path: &Path) {
        self.only.take_if(|(f, ..)| f == path);
        self.version.take_if(|(f, _)| f == path);
        self.verified.take_if(|(f, _)| f == path);
        self.drilled.take_if(|(f, _)| f == path);
        self.drills.remove(path);
        self.auto.remove(path);
        self.auto_picks.remove(path);
        self.auto_tries.remove(path);
        self.held = None;
        self.preview.take_if(|(p, _)| p.1 == path);
        self.source.take_if(|(_, f, _)| f == path);
        self.free_pick.take_if(|(f, _)| f == path);
        self.export_msg.take_if(|(f, _)| f.starts_with(path));
        self.size_cache.remove(path);
    }

    /// The backup at `from` is now at `to`: it still backs itself up as before, and its last
    /// test restore still counts. What the page shows about the old name is forgotten, and so is
    /// what an earlier backup left under the new one. A password question that waits behind
    /// another dialog asks about the new folder.
    pub(crate) fn renamed_backup(&mut self, from: &Path, to: &Path) {
        if from == to {
            return;
        }
        self.look_again = true;
        fn moved<T>(map: &mut BTreeMap<PathBuf, T>, from: &Path, to: &Path) {
            map.remove(to);
            if let Some(kept) = map.remove(from) {
                map.insert(to.to_path_buf(), kept);
            }
        }
        moved(&mut self.auto, from, to);
        moved(&mut self.auto_picks, from, to);
        moved(&mut self.auto_tries, from, to);
        moved(&mut self.drills, from, to);
        self.forget_backup(from);
        for ask in &mut self.asks_waiting {
            if let Ask::Unlock(path, _, _, rerun, ..) = ask
                && path == from
            {
                *path = to.to_path_buf();
                if let Some(Rerun::ByItself(by)) = rerun {
                    by.look.root = to.to_path_buf();
                }
            }
        }
    }

    /// A backup or a password change is starting: it may add to or seal the backup a transfer
    /// was checked against, so that check no longer says what would move.
    pub(crate) fn forget_transfer_check(&mut self) {
        self.source = None;
        self.preview.take_if(|(p, _)| p.4.is_some());
    }

    /// A job may have changed what the backups hold: their sizes are added up again, and a walk
    /// running now is not kept.
    pub(crate) fn sizes_changed(&mut self) {
        self.size_cache.clear();
        self.size_gen += 1;
    }

    /// Shows a dialog that comes from a worker. An open dialog is never replaced: a recovery
    /// key on screen would be lost for good. The new one waits until that one closes.
    pub(crate) fn offer_ask(&mut self, ask: Ask) {
        self.new_key_asks_again(&ask);
        if self.ask.is_none() {
            self.ask = Some(ask);
        } else {
            self.asks_waiting.push(ask);
        }
    }

    /// Shows a dialog the user asked for, in place of the open one. A recovery key on screen
    /// is never replaced, even by a click in the frame it arrived: the new dialog waits until
    /// the key dialog closes.
    pub(crate) fn show_ask(&mut self, ask: Ask) {
        self.new_key_asks_again(&ask);
        if matches!(self.ask, Some(Ask::Recovery(..))) {
            self.asks_waiting.push(ask);
        } else {
            self.ask = Some(ask);
        }
    }

    /// "Close anyway" was about the keys on screen then: a new key that comes later is asked
    /// about again before the window closes.
    fn new_key_asks_again(&mut self, ask: &Ask) {
        if matches!(ask, Ask::Recovery(_, _, false)) {
            self.key_close_ok = false;
        }
    }

    /// A Tools job's news.
    pub(crate) fn on_tool(&mut self, done: tools::Done) {
        let which = if matches!(done, tools::Done::Status(_)) {
            self.tool_busy
        } else {
            // These tools only read the backup: its folder sizes stay as they were.
            if !matches!(
                done,
                tools::Done::Dupes(_) | tools::Done::Matched(..) | tools::Done::Book(_)
            ) {
                self.sizes_changed();
            }
            let which = self.tool_busy.take();
            self.sync_lookout();
            if which == Some("contacts") {
                self.merged_seen = None;
            }
            which
        }
        .unwrap_or("");
        // A tool that found the backup locked asks for its password, as starting it does.
        if locked_out(&done)
            && let Some(folder) = self.chosen.clone()
        {
            self.offer_ask(Ask::unlock(folder, None));
            return;
        }
        if let Some(ok) = tool_ended(&done) {
            self.finished(ok);
        }
        match done {
            tools::Done::Status(s) => self.tool_status = s,
            tools::Done::Dupes(Ok((groups, unread))) => self.show_dupes(groups, unread),
            tools::Done::Dupes(Err(e))
            | tools::Done::Matched(_, _, Err(e))
            | tools::Done::Book(Err(e)) => self.tool_msg = Some((which, Err(e.into()))),
            tools::Done::Book(Ok(book)) => {
                let name = self
                    .backups
                    .iter()
                    .find(|b| Some(&b.path) == self.chosen.as_ref())
                    .map_or(String::new(), |b| b.name.clone());
                self.go(Tab::Read);
                self.reading = Some(Reading::new(name, book));
            }
            tools::Done::Matched(_, _, Ok((list, left))) if list.is_empty() => {
                self.tool_msg = Some((
                    which,
                    Err(format!(
                        "None of the {} chosen match their backup copy on the phone, so nothing was deleted.",
                        files(left)
                    )),
                ))
            }
            tools::Done::Matched(serial, folder, Ok((list, left))) => {
                self.confirm = Some(Confirm::Phone(serial, folder, list, left));
            }
            tools::Done::Text(r) => self.tool_msg = Some((which, r.map_err(String::from))),
            tools::Done::Opened(r) => {
                let said = r.as_ref().map(|o| o.said.clone()).map_err(Clone::clone);
                self.tool_msg = Some((which, said));
                if let Ok(o) = r {
                    let dir = self.scanned.clone();
                    self.rescan(&dir);
                    if let Some(key) = o.recovery {
                        self.offer_ask(Ask::Recovery(o.folder, key, false));
                    }
                }
            }
        }
    }

    /// A job ended: the chosen sound, or the problem sound if it did not end well, and a taskbar
    /// flash if the window is in the background. Tools end the same way.
    pub(crate) fn finished(&self, ok: bool) {
        if self.sound {
            sound::play_sound(if ok {
                sound::SOUNDS[self.sound_pick].1
            } else {
                sound::PROBLEM
            });
        }
        if !self.ctx.input(|i| i.focused) {
            self.ctx
                .send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(
                    egui::UserAttentionType::Informational,
                ));
        }
    }
}

/// True when a Tools job ended because its backup's password was not entered.
fn locked_out(done: &tools::Done) -> bool {
    match done {
        tools::Done::Text(Err(e))
        | tools::Done::Book(Err(e))
        | tools::Done::Dupes(Err(e))
        | tools::Done::Matched(_, _, Err(e)) => *e == job::JobError::Locked,
        _ => false,
    }
}

/// Whether a tool's run ended, and well, for its end sound: None while it goes on, or when
/// what comes next is a question or a page of its own rather than a result.
fn tool_ended(done: &tools::Done) -> Option<bool> {
    match done {
        tools::Done::Status(_) | tools::Done::Book(Ok(_)) => None,
        tools::Done::Matched(_, _, Ok((list, _))) if !list.is_empty() => None,
        tools::Done::Matched(_, _, Ok(_)) => Some(false),
        tools::Done::Dupes(r) => Some(r.is_ok()),
        tools::Done::Matched(_, _, Err(_)) | tools::Done::Book(Err(_)) => Some(false),
        tools::Done::Text(r) => Some(r.is_ok()),
        tools::Done::Opened(r) => Some(r.is_ok()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app() -> App {
        App::with(
            egui::Context::default(),
            prefs::Prefs::from_kv(|_| None, env::temp_dir()),
        )
    }

    /// As `begin` does, without its checks: a job numbered `id` is running.
    fn running(app: &mut App, job: Job, id: u64) {
        app.job_id = id;
        app.job = job;
        app.busy.store(true, Ordering::Relaxed);
    }

    fn age_time(app: &mut App, by: Duration) {
        app.pace.age(by);
    }

    fn progress(done: usize, total: usize) -> Msg {
        Msg::Progress {
            done,
            total,
            now: String::new(),
        }
    }

    /// A window with `job` begun and three moves of 10 files counted ten seconds apart, so the
    /// time left is known.
    fn three_moves(job: Job) -> (App, u64) {
        let mut app = app();
        assert!(app.begin(job));
        let id = app.job_id;
        app.on_event(Event::Msg(id, progress(0, 10)));
        age_time(&mut app, Duration::from_secs(10));
        app.on_event(Event::Msg(id, progress(1, 10)));
        age_time(&mut app, Duration::from_secs(10));
        app.on_event(Event::Msg(id, progress(2, 10)));
        (app, id)
    }

    /// After a reset, moves 3 to 5 of 10 ten seconds apart: the time left shows only after the
    /// third, so the reset started its record anew.
    fn time_left_after_reset(app: &mut App, id: u64) {
        assert_eq!(app.time_left_now(), None);
        app.on_event(Event::Msg(id, progress(3, 10)));
        age_time(app, Duration::from_secs(10));
        app.on_event(Event::Msg(id, progress(4, 10)));

        assert_eq!(app.time_left_now(), None);
        age_time(app, Duration::from_secs(10));
        app.on_event(Event::Msg(id, progress(5, 10)));
        assert!(app.time_left_now().is_some());
    }

    /// A successful backup summary of a folder `root`.
    fn summary(root: PathBuf) -> Summary {
        Summary {
            name: "One".into(),
            root,
            files: 3,
            copied: 3,
            errors: Vec::new(),
            data: Vec::new(),
            gaps: Vec::new(),
            notes: Vec::new(),
            problems: Vec::new(),
            full: true,
            pick: Pick::default(),
            report_saved: true,
        }
    }

    #[test]
    fn a_test_restore_that_ran_is_remembered_and_a_stopped_one_is_not() {
        let mut app = app();
        let (good, bad, stopped) = (
            PathBuf::from("good"),
            PathBuf::from("bad"),
            PathBuf::from("stopped"),
        );
        let results = [
            (good.clone(), Ok("Test restore passed.".to_string())),
            (
                bad.clone(),
                Err("Test restore failed. 1 of the 50...".to_string()),
            ),
            (
                stopped.clone(),
                Err("You stopped the test restore.".to_string()),
            ),
        ];
        for (id, (folder, result)) in (1..).zip(results) {
            running(&mut app, Job::Drill, id);
            app.on_event(Event::End(id, End::Msg(Msg::Drilled(folder, result))));
        }

        assert!(!app.running());
        assert_eq!(app.drills.get(&good).map(|d| d.1), Some(true));
        assert_eq!(app.drills.get(&bad).map(|d| d.1), Some(false));
        assert!(!app.drills.contains_key(&stopped));
        assert_eq!(app.drilled.as_ref().map(|d| &d.0), Some(&stopped));

        // A test that had no room on this computer says nothing about the backup and is not
        // remembered; an earlier pass or failure of the same backup stays.
        let no_room = || {
            Err::<String, String>(
                "The test restore could not finish: this computer has no room for a test copy of files/DCIM/film.mp4."
                    .to_string(),
            )
        };
        let fresh = PathBuf::from("no-room");
        for (id, folder) in [(4, fresh.clone()), (5, good.clone()), (6, bad.clone())] {
            running(&mut app, Job::Drill, id);
            app.on_event(Event::End(id, End::Msg(Msg::Drilled(folder, no_room()))));
        }
        assert!(!app.drills.contains_key(&fresh));
        assert_eq!(app.drills.get(&good).map(|d| d.1), Some(true));
        assert_eq!(app.drills.get(&bad).map(|d| d.1), Some(false));
        assert_eq!(app.drilled.as_ref().map(|d| &d.0), Some(&bad));
    }

    #[test]
    fn only_a_test_restore_that_looked_at_the_backup_counts() {
        let ran = |r: Result<String, String>| test_ran(&r);
        assert!(ran(Ok(
            "Test restore passed. 50 files and 2 apps came back exactly as they were backed up. The test copies were deleted.".into()
        )));
        assert!(ran(Err(
            "Test restore failed. 1 of the 50 read back could not be read, for example files/a.jpg. Verify the backup to find every damaged file, then back up the phone again to copy them while it still has them.".into()
        )));
        assert!(!ran(Err(
            "You stopped the test restore. The backup was not changed.".into()
        )));
        assert!(!ran(Err(
            "The test restore could not finish: this computer has no room for a test copy of files/DCIM/film.mp4.".into()
        )));
        assert!(!ran(Err(
            "This backup has a password. Enter it first: a test restore opens the backup the way a restore does.".into()
        )));
    }

    #[test]
    fn an_older_jobs_result_does_not_land_on_the_new_job() {
        let mut app = app();
        running(&mut app, Job::Restore, 2);
        let plan: Plan = ("serial".into(), "b".into(), true, true, None, [true; 4]);
        app.checking = Some(plan);
        app.on_event(Event::End(
            1,
            End::Msg(Msg::Restored(Ok(("old".into(), 0)))),
        ));
        assert!(app.running(), "the new job is still running");
        assert!(app.preview.is_none() && app.restore_msg.is_none());
        assert!(app.checking.is_some());
    }

    #[test]
    fn a_backup_unlocked_while_another_phone_copies_runs_when_the_job_ends() {
        let mut app = app();
        // A folder that cannot be made: the backup started at the end fails at once, with no
        // phone touched.
        let file = tempfile::NamedTempFile::new().unwrap();
        app.dest = file.path().join("backups");
        running(&mut app, Job::Backup, 1);

        app.unlocked(Some(Rerun::Job(Job::Backup)));

        assert!(app.again.is_some());
        assert_eq!(app.job_id, 1, "nothing starts while the job runs");
        app.on_event(Event::End(
            1,
            End::Backup(Vec::new(), vec!["One: locked".into()]),
        ));
        assert!(app.again.is_none());
        assert!(app.running() && app.job == Job::Backup);
        assert_eq!(app.job_id, 2);

        // The started backup runs on a worker of its own: wait for it to end, or it outlives
        // this test and leaves a temporary folder behind.
        let ended = loop {
            let ev = app
                .rx
                .recv_timeout(Duration::from_secs(30))
                .expect("the started backup ends");
            if matches!(&ev, Event::End(2, _)) {
                break ev;
            }
        };
        app.on_event(ended);
        assert!(!app.running());
    }

    #[test]
    fn an_older_jobs_progress_is_dropped() {
        let mut app = app();
        running(&mut app, Job::Backup, 5);
        app.on_event(Event::Msg(4, Msg::Status("old job".into())));
        assert_eq!(app.status, "");
        app.on_event(Event::Msg(5, Msg::Status("this job".into())));
        assert_eq!(app.status, "this job");
    }

    #[test]
    fn a_failed_transfer_check_shows_its_error() {
        let mut app = app();
        running(&mut app, Job::Restore, 1);
        app.checking = Some(("to".into(), PathBuf::new(), true, true, None, [true; 4]));
        app.fraction = Some(0.25);
        app.on_event(Event::End(
            1,
            End::Msg(Msg::Transferred(None, Err("unplugged".into()))),
        ));
        assert_eq!(app.restore_msg, Some(Err("unplugged".into())));
        assert_eq!(app.stopped_at, None, "nothing went to the other phone");
        assert!(app.checking.is_none());
    }

    /// A restore of files, messages and calls that copied `done` of 100 files.
    fn restoring(app: &mut App, done: usize) {
        running(app, Job::Restore, 1);
        let kinds = [restore::Part::Files, restore::Part::Personal(1)];
        app.asked_back = [&kinds[..], &[restore::Part::Personal(3)]].concat();
        app.on_event(Event::Msg(1, Msg::Onto));
        let now = String::new();
        let total = 100;
        app.on_event(Event::Msg(1, Msg::Progress { done, total, now }));
    }

    fn stopped(app: &mut App) {
        let said = Err("You stopped the restore.".into());
        app.on_event(Event::End(1, End::Msg(Msg::Restored(said))));
    }

    #[test]
    fn a_restore_stopped_after_its_files_gives_no_percent_and_names_what_is_left() {
        let mut app = app();
        restoring(&mut app, 100);
        app.on_event(Event::Msg(1, Msg::Back(restore::Part::Files, true)));

        stopped(&mut app);

        assert_eq!(app.stopped_at, None);
        assert_eq!(
            app.stopped_note("the phone"),
            "Not copied yet: call history and messages."
        );
    }

    #[test]
    fn a_restore_stopped_among_its_files_says_how_far_they_got() {
        let mut app = app();
        restoring(&mut app, 62);

        stopped(&mut app);

        assert_eq!(app.stopped_at, Some(0.62));
    }

    #[test]
    fn a_transfer_stopped_in_its_safety_backup_says_nothing_was_sent() {
        let mut app = app();
        running(&mut app, Job::Restore, 1);
        app.asked_back = vec![restore::Part::Files];
        let (done, total, now) = (93, 100, String::new());
        app.on_event(Event::Msg(1, Msg::Progress { done, total, now }));

        stopped(&mut app);

        assert_eq!(app.stopped_at, None);
        assert_eq!(
            app.stopped_note("Galaxy S25"),
            "Nothing was sent to Galaxy S25."
        );
    }

    #[test]
    fn a_backup_started_after_a_transfer_check_drops_the_check() {
        let mut app = app();
        let ran = Arc::new(HashSet::from([PathBuf::from("Old_1/files/a.jpg")]));
        let plan: Plan = (
            "to".into(),
            "Old_1".into(),
            true,
            true,
            Some(ran.clone()),
            [true; 4],
        );
        app.source = Some(("from".into(), "Old_1".into(), ran));
        app.preview = Some((plan, Ok("checked".into())));

        app.forget_transfer_check();

        assert!(app.source.is_none() && app.preview.is_none());
    }

    #[test]
    fn a_locked_backup_does_not_replace_a_recovery_key_on_screen() {
        let mut app = app();
        let key = "KEY".to_string().into();
        app.ask = Some(Ask::Recovery("a".into(), key, false));
        app.on_msg(Msg::Locked("b".into()));
        assert!(matches!(app.ask, Some(Ask::Recovery(..))));
        assert!(matches!(app.asks_waiting[..], [Ask::Unlock(..)]));
    }

    #[test]
    fn a_folder_question_goes_to_the_window_and_a_backup_by_itself_only_waits() {
        let folder = PathBuf::from("Backups").join("Pixel_8_shared");
        let question = job::FolderQuestion {
            phone: "R58M".into(),
            model: "Pixel 8".into(),
            mtp: false,
            android_id: Some("a1".into()),
            phone_id: None,
            folder: folder.clone(),
            last_backup: Some("2026-12-27".into()),
        };
        let mut manual = app();
        running(&mut manual, Job::Backup, 1);

        manual.on_msg(Msg::AskFolder(question.clone()));

        assert!(matches!(
            &manual.ask,
            Some(Ask::Folder(f, _)) if f.question == question && f.answers.is_empty()
        ));

        let mut auto = app();
        running(&mut auto, Job::Backup, 1);
        auto.auto_running = Some((
            ByItself {
                serial: "R58M".into(),
                model: "Pixel 8".into(),
                look: auto::Look {
                    root: folder.clone(),
                    pick: Pick::default(),
                    room: estimate::Room::Unknown,
                },
            },
            0,
        ));
        auto.on_msg(Msg::AskFolder(question));
        assert!(auto.ask.is_none(), "a backup by itself does not ask");
        let said = auto.auto_said.clone().unwrap_or_default();
        assert!(said.contains("Back up now"), "{said}");
        assert!(said.contains(&folder.display().to_string()), "{said}");
    }

    #[test]
    fn an_answer_to_a_folder_question_runs_again_with_the_answers_so_far() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("Pixel_8_shared");
        let question = job::FolderQuestion {
            phone: "R58M".into(),
            model: "Pixel 8".into(),
            mtp: false,
            android_id: Some("a1".into()),
            phone_id: None,
            folder: folder.clone(),
            last_backup: None,
        };
        let earlier = backup::FolderAnswer {
            phone: "R58M".into(),
            model: "Pixel 8".into(),
            android_id: Some("a1".into()),
            phone_id: None,
            folder: dir.path().join("Pixel_8_shared_2"),
            yes: false,
        };
        let mut app = app();
        app.job_id = 1;
        app.job = Job::Backup;
        app.busy.store(true, Ordering::Relaxed);
        let ask = FolderAsk {
            question,
            answers: vec![earlier.clone()],
            retry: FolderRetry::Backup,
        };

        app.answer_folder(ask, true);

        let Some(Rerun::Backup(by)) = &app.again else {
            panic!("the backup starts again with the answer");
        };
        assert_eq!(
            by.answers,
            [
                earlier,
                backup::FolderAnswer {
                    phone: "R58M".into(),
                    model: "Pixel 8".into(),
                    android_id: Some("a1".into()),
                    phone_id: None,
                    folder,
                    yes: true,
                }
            ]
        );
    }

    #[test]
    fn a_folder_question_closes_when_its_phone_leaves_the_phone_list() {
        let folder = PathBuf::from("Backups").join("Pixel_8_shared");
        let question = job::FolderQuestion {
            phone: "R58M".into(),
            model: "Pixel 8".into(),
            mtp: false,
            android_id: Some("a1".into()),
            phone_id: None,
            folder: folder.clone(),
            last_backup: None,
        };
        let mut app = app();
        app.phones = Some(vec![Phone::Adb {
            serial: "R58M".into(),
            model: "Pixel 8".into(),
            wifi: false,
            battery: None,
            level: None,
            charging: None,
            form: phone::Form::Phone,
        }]);
        app.ask = Some(Ask::Folder(
            FolderAsk {
                question: question.clone(),
                answers: Vec::new(),
                retry: FolderRetry::Backup,
            },
            false,
        ));
        app.asks_waiting.push(Ask::Folder(
            FolderAsk {
                question,
                answers: Vec::new(),
                retry: FolderRetry::Backup,
            },
            false,
        ));

        app.on_msg(Msg::Phones(Vec::new()));

        assert!(app.ask.is_none(), "the question closes");
        assert!(app.asks_waiting.is_empty(), "and any waiting one too");
    }

    #[test]
    fn a_file_transfer_folder_question_closes_on_unplug_swap_or_usb_debugging_but_not_same_list() {
        let folder = PathBuf::from("Backups").join("Pixel_shared");
        let make_ask = || {
            Ask::Folder(
                FolderAsk {
                    question: job::FolderQuestion {
                        phone: "101".into(),
                        model: "Pixel".into(),
                        mtp: true,
                        android_id: None,
                        phone_id: None,
                        folder: folder.clone(),
                        last_backup: None,
                    },
                    answers: Vec::new(),
                    retry: FolderRetry::Backup,
                },
                false,
            )
        };
        let mtp = Phone::Mtp {
            name: "Pixel".into(),
            serial: Some("0123456789ABCDEF".into()),
        };
        // The same list arriving right after the job ends leaves the question open.
        let mut app = app();
        app.phones = Some(vec![mtp.clone()]);
        app.ask = Some(make_ask());
        app.on_msg(Msg::Phones(vec![mtp.clone()]));
        assert!(app.ask.is_some(), "same File transfer phone stays open");

        // Unplugging closes it.
        app.on_msg(Msg::Phones(Vec::new()));
        assert!(app.ask.is_none(), "unplugged File transfer phone closes it");

        // Swapping for another File transfer phone closes it.
        app.phones = Some(vec![mtp.clone()]);
        app.ask = Some(make_ask());
        app.on_msg(Msg::Phones(vec![Phone::Mtp {
            name: "Other".into(),
            serial: Some("0123456789ABCDEF".into()),
        }]));
        assert!(app.ask.is_none(), "swapped File transfer phone closes it");

        // A USB-debugging phone arriving closes it.
        app.phones = Some(vec![mtp]);
        app.ask = Some(make_ask());
        app.on_msg(Msg::Phones(vec![Phone::Adb {
            serial: "R58M".into(),
            model: "Pixel".into(),
            wifi: false,
            battery: None,
            level: None,
            charging: None,
            form: phone::Form::Phone,
        }]));
        assert!(app.ask.is_none(), "USB-debugging phone arriving closes it");
    }

    #[test]
    fn a_folder_answer_replaces_a_plain_backup_waiting_to_start() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("Pixel_8_shared");
        let mut app = app();
        running(&mut app, Job::Backup, 1);
        app.again = Some(Rerun::Job(Job::Backup));
        let ask = FolderAsk {
            question: job::FolderQuestion {
                phone: "R58M".into(),
                model: "Pixel 8".into(),
                mtp: false,
                android_id: Some("a1".into()),
                phone_id: None,
                folder: folder.clone(),
                last_backup: None,
            },
            answers: Vec::new(),
            retry: FolderRetry::Backup,
        };

        app.answer_folder(ask, true);

        let Some(Rerun::Backup(by)) = &app.again else {
            panic!("the answer is kept instead of being dropped");
        };
        assert_eq!(by.answers.len(), 1);
        assert_eq!(by.answers[0].folder, folder);
    }

    #[test]
    fn a_locked_folder_in_a_transfer_with_folder_answers_restarts_with_them() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Pixel_shared");
        let answer = backup::FolderAnswer {
            phone: "adb-old".into(),
            model: "Old".into(),
            android_id: None,
            phone_id: None,
            folder: root.clone(),
            yes: true,
        };
        let mut app = app();
        running(&mut app, Job::Restore, 1);
        app.transfer_run = Some(TransferRerun {
            plan: None,
            space_unknown_ok: false,
            answers: vec![answer.clone()],
        });

        app.on_msg(Msg::Locked(root.clone()));

        let Some(Ask::Unlock(path, _, _, Some(Rerun::Transfer(run)), ..)) = &app.ask else {
            panic!("the unlock question keeps the transfer and its folder answer");
        };
        assert_eq!(path, &root);
        assert_eq!(run.answers, vec![answer]);
    }

    #[test]
    fn a_locked_folder_in_a_transfer_without_folder_answers_restarts_the_transfer() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Pixel_shared");
        let mut app = app();
        running(&mut app, Job::Restore, 1);
        app.transfer_run = Some(TransferRerun {
            plan: None,
            space_unknown_ok: false,
            answers: Vec::new(),
        });

        app.on_msg(Msg::Locked(root.clone()));

        let Some(Ask::Unlock(path, _, _, Some(Rerun::Transfer(run)), ..)) = &app.ask else {
            panic!("the unlock question keeps the transfer");
        };
        assert_eq!(path, &root);
        assert!(run.answers.is_empty());
        assert!(run.plan.is_none());
    }

    #[test]
    fn a_plain_restore_does_not_rerun_a_transfer_left_from_before() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Pixel_1");
        let mut app = app();
        app.transfer_run = Some(TransferRerun {
            plan: None,
            space_unknown_ok: false,
            answers: Vec::new(),
        });
        assert!(app.begin(Job::Restore));

        app.on_msg(Msg::Locked(root.clone()));

        assert!(app.transfer_run.is_none());
        let Some(Ask::Unlock(path, _, _, Some(Rerun::Job(Job::Restore)), ..)) = &app.ask else {
            panic!("a plain restore asks to unlock without restarting a transfer");
        };
        assert_eq!(path, &root);
        app.busy.store(false, Ordering::Relaxed);
    }

    #[test]
    fn a_second_folder_answer_joins_a_backup_waiting_to_start() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("Pixel_8_shared");
        let second = dir.path().join("Pixel_8_shared_2");
        let question = |folder: PathBuf| job::FolderQuestion {
            phone: "R58M".into(),
            model: "Pixel 8".into(),
            mtp: false,
            android_id: Some("a1".into()),
            phone_id: None,
            folder,
            last_backup: None,
        };
        let mut app = app();
        running(&mut app, Job::Backup, 1);
        app.on_msg(Msg::AskFolder(question(first.clone())));
        let Some(Ask::Folder(one, _)) = app.ask.take() else {
            panic!("the first question is shown");
        };
        app.answer_folder(one, true);
        app.on_msg(Msg::AskFolder(question(second.clone())));
        let Some(Ask::Folder(two, _)) = app.ask.take() else {
            panic!("the second question is shown");
        };

        app.answer_folder(two, true);

        let Some(Rerun::Backup(by)) = &app.again else {
            panic!("the backup waits to start with both answers");
        };
        assert_eq!(by.answers.len(), 2, "{:?}", by.answers);
        assert_eq!(by.answers[0].folder, first);
        assert_eq!(by.answers[1].folder, second);
    }

    #[test]
    fn a_folder_question_in_a_transfer_is_shown_and_starts_it_again() {
        let folder = PathBuf::from("Backups").join("Pixel_8_shared");
        let question = job::FolderQuestion {
            phone: "R58M".into(),
            model: "Pixel 8".into(),
            mtp: false,
            android_id: Some("a1".into()),
            phone_id: None,
            folder: folder.clone(),
            last_backup: None,
        };
        let mut app = app();
        running(&mut app, Job::Restore, 1);
        app.checking = Some(("to".into(), PathBuf::new(), true, true, None, [true; 4]));
        app.transfer_run = Some(TransferRerun {
            plan: None,
            space_unknown_ok: false,
            answers: Vec::new(),
        });

        app.on_msg(Msg::AskFolder(question.clone()));

        let Some(Ask::Folder(asked, _)) = app.ask.take() else {
            panic!("the transfer shows the folder question");
        };
        assert_eq!(asked.question, question);
        app.answer_folder(asked, true);
        let Some(Rerun::Transfer(run)) = &app.again else {
            panic!("the transfer starts again");
        };
        assert!(run.plan.is_none());
        assert_eq!(run.answers.len(), 1);
        assert_eq!(run.answers[0].folder, folder);
    }

    #[test]
    fn a_folder_question_in_a_safety_backup_is_shown_and_starts_the_transfer_again() {
        let folder = PathBuf::from("Backups").join("Pixel_8_shared");
        let source = PathBuf::from("Backups").join("From_1");
        let plan = (
            (
                "to".into(),
                source.clone(),
                true,
                false,
                Some(Arc::new(HashSet::new())),
                [false; 4],
            ),
            false,
        );
        let question = job::FolderQuestion {
            phone: "R58M".into(),
            model: "Pixel 8".into(),
            mtp: false,
            android_id: Some("a1".into()),
            phone_id: None,
            folder: folder.clone(),
            last_backup: None,
        };
        let mut app = app();
        running(&mut app, Job::Restore, 1);
        app.transfer_run = Some(TransferRerun {
            plan: Some(plan.clone()),
            space_unknown_ok: true,
            answers: Vec::new(),
        });

        app.on_msg(Msg::AskFolder(question.clone()));

        let Some(Ask::Folder(asked, _)) = app.ask.take() else {
            panic!("the safety backup shows the folder question");
        };
        assert_eq!(asked.question, question);
        app.answer_folder(asked, true);
        let Some(Rerun::Transfer(run)) = &app.again else {
            panic!("the transfer starts again");
        };
        assert_eq!(run.plan, Some(plan));
        assert!(run.space_unknown_ok);
        assert_eq!(run.answers.len(), 1);
        assert_eq!(run.answers[0].folder, folder);
    }

    #[test]
    fn a_click_does_not_replace_a_recovery_key_on_screen() {
        let mut app = app();
        let key = "KEY".to_string().into();
        app.ask = Some(Ask::Recovery("a".into(), key, false));

        app.show_ask(Ask::Copy("b".into(), None));

        assert!(matches!(app.ask, Some(Ask::Recovery(..))));
        assert!(matches!(app.asks_waiting[..], [Ask::Copy(..)]));
    }

    #[test]
    fn a_click_replaces_any_other_dialog() {
        let mut app = app();
        app.ask = Some(Ask::Note("a".into(), "b".into()));

        app.show_ask(Ask::Copy("b".into(), None));

        assert!(matches!(app.ask, Some(Ask::Copy(..))));
        assert!(app.asks_waiting.is_empty());
    }

    #[test]
    fn an_export_that_finds_the_backup_locked_asks_for_its_password() {
        let mut app = app();
        running(&mut app, Job::Export, 1);
        let out = PathBuf::from("Pixel_1").join(export::EXPORTS);
        app.on_event(Event::End(
            1,
            End::Msg(Msg::Exported(out, Err(job::JobError::Locked))),
        ));
        assert!(matches!(&app.ask, Some(Ask::Unlock(root, ..)) if *root == Path::new("Pixel_1")));
        assert!(app.export_msg.is_none());
    }

    #[test]
    fn checking_file_contents_shows_its_own_count_and_leaves_the_copy_clock_alone() {
        let mut app = app();
        assert!(app.begin(Job::Backup));
        let id = app.job_id;

        app.on_event(Event::Msg(
            id,
            Msg::Checking {
                done: 2,
                total: 10,
                now: "files/DCIM/a.jpg".into(),
            },
        ));

        assert_eq!(app.status, "Checking 2 of 10 files…");
        assert_eq!(app.now, "files/DCIM/a.jpg");
        assert_eq!(app.fraction, Some(0.2));
        assert!(!app.timed);
        app.busy.store(false, Ordering::Relaxed);
    }

    #[test]
    fn a_status_line_mid_job_does_not_start_the_time_left_over() {
        let mut app = app();
        assert!(app.begin(Job::Backup));
        let progress = |done| Msg::Progress {
            done,
            total: 10,
            now: String::new(),
        };
        let id = app.job_id;
        app.on_event(Event::Msg(id, progress(1)));
        app.progress_from -= Duration::from_secs(60);

        app.on_event(Event::Msg(
            id,
            Msg::Status("Reading the phone's list…".into()),
        ));
        app.on_event(Event::Msg(id, progress(2)));

        assert!(app.progress_from.elapsed() >= Duration::from_secs(60));
        app.busy.store(false, Ordering::Relaxed);
    }

    #[test]
    fn a_rename_runs_on_a_worker_and_its_dialog_waits_for_it() {
        let mut app = app();
        let dir = tempfile::tempdir().unwrap();
        // Not a backup, so the rename is refused: what matters is where it ran.
        let folder = dir.path().join("Holiday");
        fs::create_dir(&folder).unwrap();

        app.rename(folder.clone(), "Trip".into());

        // The window's thread went on at once, with the dialog held until the answer.
        assert!(app.renaming);
        assert!(matches!(&app.ask, Some(Ask::Rename(_, name, None)) if name == "Trip"));
        let answer = app.rx.recv_timeout(Duration::from_secs(30)).unwrap();
        app.on_event(answer);
        assert!(!app.renaming);
        assert!(matches!(&app.ask, Some(Ask::Rename(_, _, Some(_)))));
    }

    #[test]
    fn a_rename_waits_for_a_running_job_and_changes_nothing() {
        let mut app = app();
        let dir = tempfile::tempdir().unwrap();
        app.scanned = dir.path().to_path_buf();
        let old = real_backup(dir.path(), "Pixel 8");
        let new = dir.path().join("Trip");
        let pick = Pick {
            apps: false,
            ..Pick::default()
        };
        choose_settings(&mut app, &old, &pick, 1_700_000_000);
        running(&mut app, Job::Backup, 1);

        app.rename(old.clone(), "Trip".into());

        assert!(old.exists() && !new.exists());
        assert!(!app.renaming);
        assert!(matches!(
            &app.ask,
            Some(Ask::Rename(path, name, Some(why)))
                if *path == old
                    && name == "Trip"
                    && why == "A job is running. Press Rename again when it ends."
        ));
        assert_eq!(app.auto.get(&old), Some(&1_700_000_000));
        assert_eq!(app.auto_picks.get(&old), Some(&pick));
        assert_eq!(app.auto_tries.get(&old), Some(&(1_700_000_000, 2)));
        assert_eq!(app.drills.get(&old), Some(&(1_700_000_000, true)));
        assert!(!app.auto.contains_key(&new));
        assert!(!app.auto_picks.contains_key(&new));
        assert!(!app.auto_tries.contains_key(&new));
        assert!(!app.drills.contains_key(&new));

        app.busy.store(false, Ordering::Relaxed);
        rename_through_window(&mut app, &old, "Trip");

        assert!(!old.exists() && new.exists());
        assert_eq!(app.auto.get(&new), Some(&1_700_000_000));
        assert_eq!(app.auto_picks.get(&new), Some(&pick));
        assert_eq!(app.auto_tries.get(&new), Some(&(1_700_000_000, 2)));
        assert_eq!(app.drills.get(&new), Some(&(1_700_000_000, true)));
    }

    #[test]
    fn a_rename_clears_held_and_drops_its_old_answer() {
        let mut app = app();
        let dir = tempfile::tempdir().unwrap();
        app.scanned = dir.path().to_path_buf();
        let old = real_backup(dir.path(), "Pixel 8");
        let dest = app.dest.clone();
        // A held-files reading was begun before the rename.
        app.held = Some(("R58M".into(), dest.clone(), None));
        app.held_asked += 1;
        let before = app.held_asked;

        rename_through_window(&mut app, &old, "Trip");

        assert!(app.held.is_none());
        // A reading begun after the rename is not filled by the old reading's answer.
        app.held = Some(("R58M".into(), dest.clone(), None));
        app.held_asked += 1;
        let after = app.held_asked;
        app.take_held_answer(
            before,
            "R58M",
            &dest,
            Ok(Some((
                dir.path().join("Trip"),
                Some(Some(Arc::default())),
                Some(Some(0)),
            ))),
        );
        assert!(matches!(
            &app.held,
            Some((s, d, None)) if s == "R58M" && *d == dest
        ));
        app.take_held_answer(after, "R58M", &dest, Ok(None));
        assert!(matches!(&app.held, Some((_, _, Some(Ok(None))))));
    }

    #[test]
    fn a_finished_delete_clears_held() {
        let mut app = app();
        let gone = PathBuf::from("Pixel_1");
        app.held = Some(("R58M".into(), app.dest.clone(), None));
        running(&mut app, Job::Delete, 1);
        app.tidying = Some((gone, None));

        app.on_event(Event::End(1, End::Msg(Msg::Tidied(Ok("Deleted.".into())))));

        assert!(app.held.is_none());
    }

    /// A real backup folder in `root` named `name`, with a report and an empty files folder.
    fn real_backup(root: &Path, name: &str) -> PathBuf {
        let folder = root.join(name);
        fs::create_dir_all(folder.join("files")).unwrap();
        fs::write(folder.join(backup::REPORT), "").unwrap();
        folder
    }

    /// Puts all four of a backup folder's own settings under `path`.
    fn choose_settings(app: &mut App, path: &Path, pick: &Pick, when: u64) {
        app.auto.insert(path.to_path_buf(), when);
        app.auto_picks.insert(path.to_path_buf(), pick.clone());
        app.auto_tries.insert(path.to_path_buf(), (when, 2));
        app.drills.insert(path.to_path_buf(), (when, true));
    }

    /// Renames `from` to `name` through the window, waiting for the worker's answer.
    fn rename_through_window(app: &mut App, from: &Path, name: &str) {
        app.rename(from.to_path_buf(), name.into());
        while app.renaming {
            let ev = app
                .rx
                .recv_timeout(Duration::from_secs(30))
                .expect("the rename ends");
            app.on_event(ev);
        }
    }

    #[test]
    fn a_rename_keeps_all_four_settings_under_the_new_path() {
        let mut app = app();
        let dir = tempfile::tempdir().unwrap();
        app.scanned = dir.path().to_path_buf();
        let old = real_backup(dir.path(), "Pixel 8");
        let new = dir.path().join("Trip");
        let pick = Pick {
            apps: false,
            ..Pick::default()
        };
        choose_settings(&mut app, &old, &pick, 1_700_000_000);
        app.only = Some((old.clone(), Arc::new(HashSet::new()), 3));
        app.size_cache.insert(old.clone(), 42);

        rename_through_window(&mut app, &old, "Trip");

        assert_eq!(app.auto.get(&new), Some(&1_700_000_000));
        assert_eq!(app.auto_picks.get(&new), Some(&pick));
        assert_eq!(app.auto_tries.get(&new), Some(&(1_700_000_000, 2)));
        assert_eq!(app.drills.get(&new), Some(&(1_700_000_000, true)));
        assert!(!app.auto.contains_key(&old));
        assert!(!app.auto_picks.contains_key(&old));
        assert!(!app.auto_tries.contains_key(&old));
        assert!(!app.drills.contains_key(&old));
        assert!(app.only.is_none());
        assert!(!app.size_cache.contains_key(&old));
    }

    #[test]
    fn a_rename_does_not_take_over_settings_left_under_the_new_path() {
        // Nothing was kept under the old path: nothing may be there under the new one either.
        let mut first = app();
        let dir = tempfile::tempdir().unwrap();
        first.scanned = dir.path().to_path_buf();
        let old = real_backup(dir.path(), "One");
        let new = dir.path().join("Two");
        let stale = Pick {
            apps: false,
            ..Pick::default()
        };
        choose_settings(&mut first, &new, &stale, 1_600_000_000);

        rename_through_window(&mut first, &old, "Two");

        assert!(!first.auto.contains_key(&new));
        assert!(!first.auto_picks.contains_key(&new));
        assert!(!first.auto_tries.contains_key(&new));
        assert!(!first.drills.contains_key(&new));

        // The renamed backup's own settings win over an earlier folder's under the new name.
        let mut second = app();
        second.scanned = dir.path().to_path_buf();
        let old = real_backup(dir.path(), "Three");
        let new = dir.path().join("Four");
        let own = Pick {
            apps: false,
            ..Pick::default()
        };
        choose_settings(&mut second, &old, &own, 1_700_000_000);
        choose_settings(&mut second, &new, &stale, 1_600_000_000);

        rename_through_window(&mut second, &old, "Four");

        assert_eq!(second.auto.get(&new), Some(&1_700_000_000));
        assert_eq!(second.auto_picks.get(&new), Some(&own));
        assert_eq!(second.auto_tries.get(&new), Some(&(1_700_000_000, 2)));
        assert_eq!(second.drills.get(&new), Some(&(1_700_000_000, true)));
        assert!(!second.auto.contains_key(&old));
        assert!(!second.auto_picks.contains_key(&old));
        assert!(!second.auto_tries.contains_key(&old));
        assert!(!second.drills.contains_key(&old));
    }

    #[test]
    fn a_rename_to_the_same_name_or_other_capitals_loses_nothing() {
        let mut app = app();
        let dir = tempfile::tempdir().unwrap();
        app.scanned = dir.path().to_path_buf();
        let old = real_backup(dir.path(), "pixel 8");
        let pick = Pick {
            apps: false,
            ..Pick::default()
        };
        choose_settings(&mut app, &old, &pick, 1_700_000_000);

        rename_through_window(&mut app, &old, "pixel 8");

        assert_eq!(app.auto.get(&old), Some(&1_700_000_000));
        assert_eq!(app.auto_picks.get(&old), Some(&pick));
        assert_eq!(app.auto_tries.get(&old), Some(&(1_700_000_000, 2)));
        assert_eq!(app.drills.get(&old), Some(&(1_700_000_000, true)));

        rename_through_window(&mut app, &old, "Pixel 8");
        let new = dir.path().join("Pixel 8");

        assert_eq!(app.auto.get(&new), Some(&1_700_000_000));
        assert_eq!(app.auto_picks.get(&new), Some(&pick));
        assert_eq!(app.auto_tries.get(&new), Some(&(1_700_000_000, 2)));
        assert_eq!(app.drills.get(&new), Some(&(1_700_000_000, true)));
        assert!(!app.auto.contains_key(&old));
        assert!(!app.auto_picks.contains_key(&old));
        assert!(!app.auto_tries.contains_key(&old));
        assert!(!app.drills.contains_key(&old));
    }

    #[test]
    fn a_failed_rename_changes_no_settings() {
        let mut app = app();
        let dir = tempfile::tempdir().unwrap();
        app.scanned = dir.path().to_path_buf();
        let old = real_backup(dir.path(), "Pixel 8");
        let taken = real_backup(dir.path(), "Taken");
        let pick = Pick {
            apps: false,
            ..Pick::default()
        };
        choose_settings(&mut app, &old, &pick, 1_700_000_000);

        rename_through_window(&mut app, &old, "Taken");

        assert_eq!(app.auto.get(&old), Some(&1_700_000_000));
        assert_eq!(app.auto_picks.get(&old), Some(&pick));
        assert_eq!(app.auto_tries.get(&old), Some(&(1_700_000_000, 2)));
        assert_eq!(app.drills.get(&old), Some(&(1_700_000_000, true)));
        assert!(!app.auto.contains_key(&taken));
        assert!(!app.auto_picks.contains_key(&taken));
        assert!(!app.auto_tries.contains_key(&taken));
        assert!(!app.drills.contains_key(&taken));
        assert!(old.exists());
    }

    #[test]
    fn a_waiting_password_question_follows_a_renamed_backup() {
        let mut app = app();
        let dir = tempfile::tempdir().unwrap();
        app.scanned = dir.path().to_path_buf();
        let old = real_backup(dir.path(), "Pixel 8");
        let new = dir.path().join("Trip");
        let by = ByItself {
            serial: "R58M".into(),
            model: "Pixel 8".into(),
            look: auto::Look {
                root: old.clone(),
                pick: Pick::default(),
                room: estimate::Room::Unknown,
            },
        };
        app.asks_waiting.push(Ask::unlock(
            old.clone(),
            Some(Rerun::ByItself(Box::new(by))),
        ));

        rename_through_window(&mut app, &old, "Trip");

        assert!(matches!(
            &app.asks_waiting[..],
            [Ask::Unlock(path, _, _, Some(Rerun::ByItself(by)), ..)]
                if *path == new && by.look.root == new
        ));
    }

    #[test]
    fn deleting_a_backup_still_forgets_all_four_settings() {
        let mut app = app();
        let gone = PathBuf::from("Pixel_1");
        let pick = Pick {
            apps: false,
            ..Pick::default()
        };
        choose_settings(&mut app, &gone, &pick, 1_700_000_000);
        running(&mut app, Job::Delete, 1);
        app.tidying = Some((gone.clone(), None));

        app.on_event(Event::End(1, End::Msg(Msg::Tidied(Ok("Deleted.".into())))));

        assert!(!app.auto.contains_key(&gone));
        assert!(!app.auto_picks.contains_key(&gone));
        assert!(!app.auto_tries.contains_key(&gone));
        assert!(!app.drills.contains_key(&gone));
    }

    #[test]
    fn undoing_a_contacts_merge_runs_on_a_worker() {
        let mut app = app();
        let dir = tempfile::tempdir().unwrap();

        app.unmerge(dir.path().to_path_buf());

        assert_eq!(app.tool_busy, Some("contacts"));
        let done = app.tool_rx.recv_timeout(Duration::from_secs(30)).unwrap();
        app.on_tool(done);
        assert!(app.tool_busy.is_none());
        assert!(matches!(app.tool_msg, Some(("contacts", _))));
    }

    #[test]
    fn a_second_phone_or_phase_starts_the_time_left_over() {
        let mut app = app();
        assert!(app.begin(Job::Backup));
        let id = app.job_id;
        let progress = |done, total| Msg::Progress {
            done,
            total,
            now: String::new(),
        };
        // The first phone: an hour for all its files and bytes.
        let all = [1_000, 0, 0, 0, 0, 0];
        app.on_event(Event::Msg(id, Msg::Tiles(all, all)));
        app.on_event(Event::Msg(id, progress(10, 10)));
        app.progress_from -= Duration::from_secs(3600);

        // The second phone starts from none of its own files.
        app.on_event(Event::Msg(id, progress(0, 40)));
        app.on_event(Event::Msg(id, progress(20, 40)));

        assert!(app.progress_from.elapsed() < Duration::from_secs(60));
        // The first phone's bytes, all copied, no longer stand for the second's.
        assert_eq!(app.tiles, None);
        app.busy.store(false, Ordering::Relaxed);
    }

    #[test]
    fn checking_file_contents_shows_no_time_left() {
        let mut app = app();
        assert!(app.begin(Job::Backup));
        let id = app.job_id;
        app.on_event(Event::Msg(
            id,
            Msg::Progress {
                done: 5,
                total: 10,
                now: String::new(),
            },
        ));
        app.progress_from -= Duration::from_secs(600);

        app.on_event(Event::Msg(
            id,
            Msg::Checking {
                done: 1,
                total: 10,
                now: String::new(),
            },
        ));

        assert_eq!(app.time_left_now(), None);
        app.busy.store(false, Ordering::Relaxed);
    }

    #[test]
    fn a_pause_before_the_first_count_never_moves_the_clock_past_now() {
        let mut app = app();
        assert!(app.begin(Job::Backup));
        let id = app.job_id;
        app.pause_or_resume();
        app.paused_at = app.paused_at.map(|at| at - Duration::from_secs(600));
        // The batch under way when Pause was pressed still ends, and starts the clock.
        app.on_event(Event::Msg(
            id,
            Msg::Progress {
                done: 1,
                total: 10,
                now: String::new(),
            },
        ));

        app.pause_or_resume();

        assert!(app.progress_from <= Instant::now());
        app.busy.store(false, Ordering::Relaxed);
    }

    #[test]
    fn a_step_that_counts_nothing_shows_no_time_left() {
        let mut app = app();
        assert!(app.begin(Job::Backup));
        let id = app.job_id;
        // Every file copied, then contacts, calls and messages, counted by kind, not by time.
        let all = [1_000, 0, 0, 0, 0, 0];
        app.on_event(Event::Msg(id, Msg::Tiles(all, all)));
        app.on_event(Event::Msg(
            id,
            Msg::Progress {
                done: 10,
                total: 10,
                now: String::new(),
            },
        ));
        app.progress_from -= Duration::from_secs(3600);
        app.on_event(Event::Msg(
            id,
            Msg::Step {
                done: 0,
                total: 4,
                line: "Saving contacts (1 of 4)…".into(),
            },
        ));

        assert_eq!(app.time_left_now(), None);
        app.busy.store(false, Ordering::Relaxed);
    }

    #[test]
    fn a_stall_after_two_moves_lowers_the_time_left_then_hides_it() {
        let (mut app, id) = three_moves(Job::Backup);

        assert_eq!(app.time_left_now().as_deref(), Some("about 2 min left"));
        age_time(&mut app, Duration::from_secs(25));
        assert_eq!(
            app.time_left_now().as_deref(),
            Some("less than a minute left")
        );
        // Longer than three times the ten-second wait between moves.
        age_time(&mut app, Duration::from_secs(8));
        assert_eq!(app.time_left_now(), None);
        app.on_event(Event::Msg(id, progress(3, 10)));
        assert!(app.time_left_now().is_some());
        app.busy.store(false, Ordering::Relaxed);
    }

    #[test]
    fn one_move_alone_shows_no_time_left() {
        let mut app = app();
        assert!(app.begin(Job::Backup));
        let id = app.job_id;
        app.on_event(Event::Msg(id, progress(0, 10)));
        age_time(&mut app, Duration::from_secs(10));
        app.on_event(Event::Msg(id, progress(1, 10)));
        age_time(&mut app, Duration::from_secs(10));

        assert_eq!(app.time_left_now(), None);
        app.busy.store(false, Ordering::Relaxed);
    }

    #[test]
    fn two_moves_within_five_seconds_show_no_time_left() {
        let mut app = app();
        assert!(app.begin(Job::Backup));
        let id = app.job_id;
        app.on_event(Event::Msg(id, progress(0, 10)));
        age_time(&mut app, Duration::from_secs(1));
        app.on_event(Event::Msg(id, progress(1, 10)));
        age_time(&mut app, Duration::from_secs(1));
        app.on_event(Event::Msg(id, progress(2, 10)));
        age_time(&mut app, Duration::from_secs(8));

        assert_eq!(app.time_left_now(), None);
        app.busy.store(false, Ordering::Relaxed);
    }

    #[test]
    fn a_phase_that_starts_at_forty_percent_does_not_count_it_as_speed() {
        let mut app = app();
        assert!(app.begin(Job::Backup));
        let id = app.job_id;
        app.on_event(Event::Msg(id, progress(40, 100)));
        age_time(&mut app, Duration::from_secs(27));
        app.on_event(Event::Msg(id, progress(45, 100)));
        age_time(&mut app, Duration::from_secs(27));
        app.on_event(Event::Msg(id, progress(50, 100)));

        assert_eq!(app.time_left_now().as_deref(), Some("about 5 min left"));
        app.busy.store(false, Ordering::Relaxed);
    }

    #[test]
    fn a_slow_phone_keeps_its_time_left_between_moves() {
        let mut app = app();
        assert!(app.begin(Job::Backup));
        let id = app.job_id;
        app.on_event(Event::Msg(id, progress(0, 10)));
        age_time(&mut app, Duration::from_secs(30));
        app.on_event(Event::Msg(id, progress(1, 10)));
        age_time(&mut app, Duration::from_secs(58));
        app.on_event(Event::Msg(id, progress(2, 10)));

        assert_eq!(app.time_left_now().as_deref(), Some("about 6 min left"));
        age_time(&mut app, Duration::from_secs(100));
        assert_eq!(app.time_left_now().as_deref(), Some("about 5 min left"));
        age_time(&mut app, Duration::from_secs(100));
        assert_eq!(app.time_left_now(), None);
        app.busy.store(false, Ordering::Relaxed);
    }

    #[test]
    fn a_second_phone_starts_the_time_left_record_anew() {
        let (mut app, id) = three_moves(Job::Backup);
        assert!(app.time_left_now().is_some());

        app.on_event(Event::Msg(id, progress(0, 40)));
        age_time(&mut app, Duration::from_secs(10));
        app.on_event(Event::Msg(id, progress(10, 40)));

        assert_eq!(app.time_left_now(), None);
        age_time(&mut app, Duration::from_secs(10));
        app.on_event(Event::Msg(id, progress(20, 40)));
        assert!(app.time_left_now().is_some());
        app.busy.store(false, Ordering::Relaxed);
    }

    #[test]
    fn checking_file_contents_starts_the_time_left_record_anew() {
        let (mut app, id) = three_moves(Job::Backup);
        assert!(app.time_left_now().is_some());

        app.on_event(Event::Msg(
            id,
            Msg::Checking {
                done: 1,
                total: 10,
                now: String::new(),
            },
        ));
        time_left_after_reset(&mut app, id);
        app.busy.store(false, Ordering::Relaxed);
    }

    #[test]
    fn a_step_starts_the_time_left_record_anew() {
        let (mut app, id) = three_moves(Job::Backup);
        assert!(app.time_left_now().is_some());

        app.on_event(Event::Msg(
            id,
            Msg::Step {
                done: 0,
                total: 4,
                line: "Saving contacts (1 of 4)…".into(),
            },
        ));
        // The count goes on, so only the step itself can have started the record anew.
        time_left_after_reset(&mut app, id);
        app.busy.store(false, Ordering::Relaxed);
    }

    #[test]
    fn bytes_of_a_backup_that_missed_a_file_do_not_stand_for_the_next_phase() {
        let mut app = app();
        assert!(app.begin(Job::Backup));
        let id = app.job_id;
        app.on_event(Event::Msg(id, progress(9, 10)));
        app.on_event(Event::Msg(
            id,
            Msg::Tiles([900, 0, 0, 0, 0, 0], [1_000, 0, 0, 0, 0, 0]),
        ));

        // The check of a transfer counts the apps, by files alone.
        for done in 0..3 {
            app.on_event(Event::Msg(id, progress(done, 40)));
            age_time(&mut app, Duration::from_secs(10));
        }

        assert!(app.time_left_now().is_some());
        app.busy.store(false, Ordering::Relaxed);
    }

    #[test]
    fn a_status_line_keeps_the_time_left_record() {
        let (mut app, id) = three_moves(Job::Backup);
        age_time(&mut app, Duration::from_secs(10));

        app.on_event(Event::Msg(id, Msg::Status("Saving checksums…".into())));
        assert_eq!(app.time_left_now(), None, "nothing is counted meanwhile");
        age_time(&mut app, Duration::from_secs(15));
        app.on_event(Event::Msg(id, progress(2, 10)));

        assert_eq!(
            app.time_left_now().as_deref(),
            Some("less than a minute left")
        );
        app.busy.store(false, Ordering::Relaxed);
    }

    #[test]
    fn bytes_arriving_after_files_start_the_time_left_record_anew() {
        let (mut app, id) = three_moves(Job::Backup);
        assert!(app.time_left_now().is_some());

        app.on_event(Event::Msg(
            id,
            Msg::Tiles([100, 0, 0, 0, 0, 0], [1_000, 0, 0, 0, 0, 0]),
        ));

        assert_eq!(app.time_left_now(), None);
        age_time(&mut app, Duration::from_secs(5));
        app.on_event(Event::Msg(
            id,
            Msg::Tiles([200, 0, 0, 0, 0, 0], [1_000, 0, 0, 0, 0, 0]),
        ));
        assert_eq!(app.time_left_now(), None);
        age_time(&mut app, Duration::from_secs(10));
        app.on_event(Event::Msg(
            id,
            Msg::Tiles([300, 0, 0, 0, 0, 0], [1_000, 0, 0, 0, 0, 0]),
        ));
        assert!(app.time_left_now().is_some());
        app.busy.store(false, Ordering::Relaxed);
    }

    #[test]
    fn restore_and_transfer_share_the_time_left() {
        let (app, _) = three_moves(Job::Restore);

        assert_eq!(app.time_left_now().as_deref(), Some("about 2 min left"));
        app.busy.store(false, Ordering::Relaxed);
    }

    #[test]
    fn a_tool_that_finds_the_backup_locked_asks_for_its_password() {
        let mut app = app();
        app.chosen = Some("Pixel_1".into());
        app.tool_busy = Some("heic");
        app.on_tool(tools::Done::Text(Err(job::JobError::Locked)));
        assert!(matches!(&app.ask, Some(Ask::Unlock(root, ..)) if *root == Path::new("Pixel_1")));
        assert!(app.tool_msg.is_none());
    }

    #[test]
    fn a_tools_other_error_is_shown() {
        let mut app = app();
        app.chosen = Some("Pixel_1".into());
        app.tool_busy = Some("contacts");
        app.on_tool(tools::Done::Text(Err("Cannot read".into())));
        assert!(app.ask.is_none());
        assert_eq!(app.tool_msg, Some(("contacts", Err("Cannot read".into()))));
    }

    #[test]
    fn a_backup_of_two_phones_keeps_the_one_that_worked() {
        let mut app = app();
        running(&mut app, Job::Backup, 1);
        let one = summary("One_1".into());
        let failed = vec!["Two: The phone was disconnected.".to_string()];
        app.on_event(Event::End(1, End::Backup(vec![one], failed.clone())));
        assert_eq!(
            app.result.as_ref().map(|r| r.as_ref().map(|d| d.len())),
            Some(Ok(1))
        );
        assert_eq!(app.phones_failed, failed);
    }

    #[test]
    fn a_tool_that_ends_gives_its_end_sound() {
        use tools::Done;
        assert_eq!(tool_ended(&Done::Text(Ok("Saved".into()))), Some(true));
        assert_eq!(tool_ended(&Done::Text(Err("No".into()))), Some(false));
        assert_eq!(tool_ended(&Done::Book(Err("No".into()))), Some(false));
        let nothing_matched = Done::Matched("s".into(), PathBuf::new(), Ok((Vec::new(), 2)));
        assert_eq!(tool_ended(&nothing_matched), Some(false));
        // Still going.
        assert_eq!(tool_ended(&Done::Status("1 of 3".into())), None);
    }

    #[test]
    fn a_finished_backup_reads_the_phone_sizes_again() {
        let mut app = app();
        running(&mut app, Job::Backup, 1);
        app.sizes = Some((
            "serial".into(),
            Some(Measured {
                files: Some(Arc::default()),
                apps: 0,
            }),
        ));
        app.on_event(Event::End(
            1,
            End::Backup(Vec::new(), vec!["stopped".into()]),
        ));
        assert!(app.sizes.is_none());
    }

    #[test]
    fn deleting_a_backup_forgets_what_was_chosen_for_it() {
        let mut app = app();
        let gone = PathBuf::from("Pixel_1");
        running(&mut app, Job::Delete, 1);
        app.tidying = Some((gone.clone(), None));
        app.only = Some((gone.clone(), Arc::new(HashSet::new()), 3));
        app.version = Some((gone.clone(), "2026-01-01_000000".into()));
        app.free_pick = Some((gone.clone(), Arc::default()));
        app.on_event(Event::End(1, End::Msg(Msg::Tidied(Ok("Deleted.".into())))));
        assert!(app.only.is_none() && app.free_pick.is_none());
        assert_eq!(app.version_of(&gone), None);
    }

    #[test]
    fn a_backup_whose_drive_has_no_trash_is_deleted_for_good_only_when_asked() {
        let mut app = app();
        let kept = PathBuf::from("Pixel_1");
        running(&mut app, Job::Delete, 1);
        app.tidying = Some((kept.clone(), None));
        let busy = "Could not move Pixel_1 to the Trash: busy. Nothing was deleted.";

        app.on_event(Event::End(1, End::Msg(Msg::Tidied(Err(busy.into())))));
        assert!(app.ask.is_none());

        #[cfg(target_os = "linux")]
        {
            running(&mut app, Job::Delete, 2);
            app.tidying = Some((kept.clone(), None));
            let none = format!("{}, so Pixel_1 could not be moved there.", disk::NO_TRASH);
            app.on_event(Event::End(2, End::Msg(Msg::Tidied(Err(none)))));
            assert!(matches!(&app.ask, Some(Ask::DeleteForGood(p)) if *p == kept));
        }
    }

    #[test]
    fn a_restore_whose_report_was_not_saved_offers_no_report() {
        let mut app = app();
        running(&mut app, Job::Restore, 1);
        app.restore_report = Some(PathBuf::from("Pixel_1").join(backup::RESTORE_REPORT));
        let said = "The report could not be saved (disk full), so restore-report.txt does not describe this restore.";

        app.on_event(Event::End(1, End::Msg(Msg::Restored(Ok((said.into(), 0))))));

        assert_eq!(app.restore_report, None);
    }

    #[test]
    fn a_pruned_version_is_forgotten_after_a_backup() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().to_path_buf();
        let mut app = app();
        running(&mut app, Job::Backup, 1);
        app.version = Some((folder.clone(), "2026-01-01_000000".into()));
        let done = summary(folder.clone());

        app.on_event(Event::End(1, End::Backup(vec![done], Vec::new())));

        assert_eq!(app.version_of(&folder), None);
    }

    #[test]
    fn a_version_still_kept_stays_chosen_after_a_backup() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().to_path_buf();
        let name = "2026-01-01_000000";
        std::fs::create_dir_all(folder.join(library::HISTORY).join(name)).unwrap();
        let mut app = app();
        running(&mut app, Job::Backup, 1);
        app.version = Some((folder.clone(), name.into()));
        let done = summary(folder.clone());

        app.on_event(Event::End(1, End::Backup(vec![done], Vec::new())));

        assert_eq!(app.version_of(&folder), Some(name.to_string()));
    }

    #[test]
    fn jobs_and_tools_that_only_read_keep_the_folder_sizes() {
        let mut app = app();
        let folder = PathBuf::from("Pixel_1");
        app.size_cache.insert(folder.clone(), 123);
        let generation = app.size_gen;

        running(&mut app, Job::Verify, 1);
        app.on_event(Event::End(
            1,
            End::Msg(Msg::Verified(folder.clone(), Ok("ok".into()))),
        ));
        assert_eq!(app.size_cache.get(&folder), Some(&123));
        assert_eq!(app.size_gen, generation);

        running(&mut app, Job::Drill, 2);
        app.on_event(Event::End(
            2,
            End::Msg(Msg::Drilled(folder.clone(), Ok("ok".into()))),
        ));
        assert_eq!(app.size_cache.get(&folder), Some(&123));
        assert_eq!(app.size_gen, generation);

        for done in [
            tools::Done::Dupes(Err(job::JobError::Stopped)),
            tools::Done::Matched("serial".into(), folder.clone(), Err(job::JobError::Stopped)),
            tools::Done::Book(Err(job::JobError::Stopped)),
        ] {
            app.tool_busy = Some("tool");
            app.on_tool(done);
            assert_eq!(app.size_cache.get(&folder), Some(&123));
            assert_eq!(app.size_gen, generation);
        }

        for (id, job, end) in [
            (
                3,
                Job::Verify,
                End::Msg(Msg::Verified(folder.clone(), Err("missing file".into()))),
            ),
            (
                4,
                Job::Drill,
                End::Msg(Msg::Drilled(folder.clone(), Err("damaged file".into()))),
            ),
            (
                5,
                Job::Backup,
                End::Backup(Vec::new(), vec!["stopped".into()]),
            ),
        ] {
            let before = app.size_gen;
            app.size_cache.insert(folder.clone(), 123);
            running(&mut app, job, id);
            app.on_event(Event::End(id, end));
            assert!(app.size_cache.is_empty());
            assert!(app.size_gen > before);
        }

        let generation = app.size_gen;
        app.size_cache.insert(folder.clone(), 123);
        app.tool_busy = Some("tool");
        app.on_tool(tools::Done::Text(Err(job::JobError::Stopped)));
        assert!(app.size_cache.is_empty());
        assert!(app.size_gen > generation);
    }

    #[test]
    fn progress_never_passes_the_end() {
        let (line, fraction) = progress_words(Job::Backup, 11, 10);
        assert_eq!(fraction, Some(1.0));
        assert_eq!(line, "Copying 10 of 10 files…");
    }

    #[test]
    fn progress_without_a_total_names_the_jobs_own_work() {
        assert_eq!(
            progress_words(Job::Verify, 3, 0).0,
            "3 files checked so far"
        );
        assert_eq!(progress_words(Job::Backup, 1, 0).0, "1 file copied so far");
    }
}
