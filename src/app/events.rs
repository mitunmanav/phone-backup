//! What the window does with the news workers send it. Kept apart from drawing, so it can be
//! tested without a window.

use crate::jobs::{End, Event, backup_outcome};
use crate::*;
use phone_backup::{people, texts};

/// The progress line and how full the bar is, for `done` of `total` items of `job`.
/// The bar never passes the end, even when files appear while the job runs.
pub(crate) fn progress_words(job: Job, done: usize, total: usize) -> (String, Option<f32>) {
    if total > 0 {
        let (at, of) = (count(done.min(total)), files(total));
        let line = match job {
            Job::Verify | Job::Drill => tf!("Checking {} of {}…", at, of),
            Job::Protect => tf!("Changing {} of {}…", at, of),
            _ => tf!("Copying {} of {}…", at, of),
        };
        (line, Some((done as f32 / total as f32).min(1.0)))
    } else {
        let line = match job {
            Job::Verify | Job::Drill => tf!("{} checked so far", files(done)),
            Job::Protect => tf!("{} changed so far", files(done)),
            _ => tf!("{} copied so far", files(done)),
        };
        (line, None)
    }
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
                self.lookout.set_busy(false);
                // Whatever the job wrote, the folder sizes shown may have changed.
                self.sizes_changed();
                match end {
                    End::Msg(msg) => self.on_msg(msg),
                    End::Backup(done, failed) => self.backup_ended(done, failed),
                }
                // A phone that already finished only copies what changed, so this is quick.
                if std::mem::take(&mut self.again) {
                    self.start();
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
        // A check made before no longer speaks for what the folder holds now.
        self.verified
            .take_if(|(f, _)| done.iter().any(|s| s.root == *f));
        if let Some(sell) = &mut self.sell {
            sell.look_again = true;
        }
        // The backup added to the phone's folder: what it holds is read again.
        self.held = None;
        // WhatsApp may have made a fresh chat backup meanwhile.
        self.wa_phone = None;
        self.cloud_after_backup(&done);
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
            Msg::Phones(_) if self.fixture != Fixture::Real => {}
            Msg::Phones(p) => {
                let before = self.phones.as_deref().map(adb_serials);
                let now = adb_serials(&p);
                let plugged = auto::arrived(before.as_deref(), &now);
                // What became of a plug-in is about a phone that is gone.
                if now.is_empty() {
                    self.auto_said = None;
                }
                self.phones = Some(p);
                // Unplugged: the next cable is looked at afresh.
                if self.adb_phone().is_none() {
                    self.cable = None;
                }
                self.adb_ok = phone::adb_installed();
                self.airplane_left_on();
                self.awake_left_on();
                self.plugged_in(&plugged);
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
                self.speed.note(Instant::now(), done.iter().sum());
                self.tiles = Some((done, total));
            }
            Msg::Warning(w) => self.job_warning = Some(w),
            // Not a copy: no time left shows, and the copy's clock starts with its own first count.
            Msg::Checking { done, total, now } => {
                self.timed = false;
                self.now = now;
                self.status = tf!("Checking {} of {}…", count(done.min(total)), files(total));
                self.fraction = (total > 0).then(|| (done as f32 / total as f32).min(1.0));
            }
            // Not a copy: no time left shows, as for a check of file contents.
            Msg::Step { done, total, line } => {
                self.timed = false;
                self.now.clear();
                self.status = line;
                self.fraction = (total > 0).then(|| (done as f32 / total as f32).min(1.0));
            }
            Msg::Progress { done, total, now } => {
                self.now = now;
                let (line, fraction) = progress_words(self.job, done, total);
                self.status = line;
                // A count that starts over, as the next phone or the next phase of a transfer
                // does, starts the time left over too. Bytes all copied belong to the phase
                // before; a next phone's own bytes, none copied yet, came just before its count.
                let (was_done, was_total) = std::mem::replace(&mut self.counted, (done, total));
                if fraction.is_some() && (total != was_total || done < was_done) {
                    self.timed = false;
                    if self.tiles.is_some_and(|(d, t)| d == t) {
                        self.tiles = None;
                    }
                }
                // The clock starts at the phase's first counted progress, once: a status line
                // between two counts must not start the time left over.
                if fraction.is_some() && !self.timed {
                    self.progress_from = Instant::now();
                    self.timed = true;
                }
                self.fraction = fraction;
            }
            Msg::Wifi(r) => {
                self.wifi_working = false;
                self.wifi_msg = Some(r);
            }
            Msg::GotAdb(r) => {
                self.adb_working = false;
                self.adb_ok = phone::adb_installed();
                self.adb_err = r.err();
                self.lookout.look_again();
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
                self.stopped_at = self.fraction;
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
                self.scan(&dir);
            }
            Msg::Locked(root) => {
                let ask = Ask::unlock(root, Some(self.job));
                self.offer_ask(ask);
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
                    self.stopped_at = self.fraction;
                }
            },
            // Sizes for a phone that was swapped for another while they were read are dropped.
            Msg::Sizes(serial, list, apps)
                if self.sizes.as_ref().is_some_and(|(s, _)| *s == serial) =>
            {
                self.sizes = Some((serial, Some((list, apps))));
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
                // A test that was stopped or could not start says nothing about the backup.
                let tested = r
                    .as_ref()
                    .map_or_else(|e| e.starts_with("Test restore failed"), |_| true);
                if tested {
                    let now = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map_or(0, |d| d.as_secs());
                    self.drills.insert(folder.clone(), (now, r.is_ok()));
                }
                self.drilled = Some((folder, r));
            }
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

    /// Forgets everything chosen for or found about the backup at `path`, deleted or renamed:
    /// folder names repeat, and a new backup there must start clean.
    pub(crate) fn forget_backup(&mut self, path: &Path) {
        self.only.take_if(|(f, ..)| f == path);
        self.version.take_if(|(f, _)| f == path);
        self.verified.take_if(|(f, _)| f == path);
        self.drilled.take_if(|(f, _)| f == path);
        self.drills.remove(path);
        self.auto.remove(path);
        self.auto_picks.remove(path);
        self.preview.take_if(|(p, _)| p.1 == path);
        self.source.take_if(|(_, f, _)| f == path);
        self.free_pick.take_if(|(f, _)| f == path);
        self.small_pick.take_if(|(f, _)| f == path);
        self.export_msg.take_if(|(f, _)| f.starts_with(path));
        self.size_cache.remove(path);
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

    /// The name of the backup chosen on Restore and Tools.
    pub(crate) fn chosen_name(&self) -> String {
        self.backups
            .iter()
            .find(|b| Some(&b.path) == self.chosen.as_ref())
            .map_or(String::new(), |b| b.name.clone())
    }

    /// A Tools job's news.
    pub(crate) fn on_tool(&mut self, done: tools::Done) {
        let which = if matches!(done, tools::Done::Status(_)) {
            self.tool_busy
        } else {
            self.sizes_changed();
            self.lookout.set_busy(false);
            self.tool_busy.take()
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
            | tools::Done::Book(Err(e))
            | tools::Done::Photos(_, Err(e)) => self.tool_msg = Some((which, Err(e.into()))),
            tools::Done::Sell(looked) => {
                if let Some(sell) = &mut self.sell {
                    sell.show(looked);
                }
            }
            tools::Done::Searched(found) => {
                if let Some(search) = &mut self.search {
                    search.show(found);
                }
            }
            tools::Done::Photos(on_this_day, Ok(gallery)) => {
                let name = self.chosen_name();
                self.go(Tab::Photos);
                let ctx = self.ctx.clone();
                self.photos = phone_backup::gallery::today()
                    .map(|today| Photos::new(&ctx, name, gallery, today, on_this_day));
            }
            tools::Done::Book(Ok(book)) => {
                let name = self.chosen_name();
                self.go(Tab::Read);
                self.reading = Some(if which == "whatsapp" {
                    Reading::chats(tf!("{} chats in {}", self.wa_app.name(), name), book)
                } else {
                    match self.read_at.take() {
                        Some((part, words, version)) => {
                            let name = version.map_or(name.clone(), |run| {
                                tf!("{}, as of {}", name, version_words(&run))
                            });
                            let mut reading = Reading::new(name, book);
                            reading.look_for(part, words);
                            reading
                        }
                        None => Reading::new(name, book),
                    }
                });
            }
            tools::Done::Matched(_, _, Ok((list, left))) if list.is_empty() => {
                self.tool_msg = Some((
                    which,
                    Err(tf!(
                        "None of the {} chosen match their backup copy on the phone, so nothing was deleted.",
                        files(left)
                    )),
                ))
            }
            tools::Done::Matched(serial, folder, Ok((list, left))) => {
                self.confirm = Some(Confirm::Phone(serial, folder, list, left));
            }
            tools::Done::Text(r) => self.tool_msg = Some((which, r.map_err(String::from))),
            tools::Done::Listed => {}
            tools::Done::Apps(Ok(apps)) => self.manage.apps = Some(apps),
            tools::Done::Apps(Err(e)) => self.tool_msg = Some((which, Err(e))),
            done @ (tools::Done::HomeShown(_)
            | tools::Done::HomePhone(_)
            | tools::Done::HomeArranged(_)) => self.on_home(done),
            tools::Done::AppsSaid(said, apps) => {
                self.tool_msg = Some((which, Ok(said)));
                self.manage.apps = apps.ok();
            }
            tools::Done::People(news) => self.people_news(which, news),
            tools::Done::Texts(news) => self.texts_news(which, news),
            tools::Done::Imported(r) => {
                let made = r.as_ref().ok().map(|i| i.folder.clone());
                let dir = self.scanned.clone();
                self.scan(&dir);
                // The new backup is the one the other tools now work on.
                if made.is_some() {
                    self.choose(made);
                }
                self.tool_msg = Some((which, r.map(|i| i.said)));
            }
            tools::Done::Opened(r) => {
                let said = r.as_ref().map(|o| o.said.clone()).map_err(Clone::clone);
                self.tool_msg = Some((which, said));
                if let Ok(o) = r {
                    let dir = self.scanned.clone();
                    self.scan(&dir);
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
        | tools::Done::Photos(_, Err(e))
        | tools::Done::Dupes(Err(e))
        | tools::Done::Matched(_, _, Err(e)) => *e == job::JobError::Locked,
        _ => false,
    }
}

/// Whether a tool's run ended, and well, for its end sound: None while it goes on, or when
/// what comes next is a question or a page of its own rather than a result.
fn tool_ended(done: &tools::Done) -> Option<bool> {
    match done {
        // Reading for a page that shows what was read needs no sound.
        tools::Done::Status(_)
        | tools::Done::Book(Ok(_))
        | tools::Done::Photos(_, Ok(_))
        | tools::Done::Searched(_)
        | tools::Done::Sell(_)
        | tools::Done::Listed
        | tools::Done::Apps(Ok(_)) => None,
        tools::Done::Apps(Err(_)) => Some(false),
        tools::Done::AppsSaid(..) => Some(true),
        tools::Done::Matched(_, _, Ok((list, _))) if !list.is_empty() => None,
        tools::Done::Matched(_, _, Ok(_)) => Some(false),
        tools::Done::Dupes(r) => Some(r.is_ok()),
        tools::Done::Matched(_, _, Err(_))
        | tools::Done::Book(Err(_))
        | tools::Done::Photos(_, Err(_)) => Some(false),
        tools::Done::Text(r) => Some(r.is_ok()),
        tools::Done::Opened(r) => Some(r.is_ok()),
        tools::Done::Imported(r) => Some(r.is_ok()),
        // What was read shows on the page, and a password asked for is a question.
        tools::Done::People(Ok(people::News::Read(_) | people::News::Copies(_)))
        | tools::Done::Texts(Ok(
            texts::News::Read(_)
            | texts::News::Old(..)
            | texts::News::Kept(_)
            | texts::News::Sims(_),
        ))
        | tools::Done::People(Err(people::Halt::Locked(_)))
        | tools::Done::Texts(Err(people::Halt::Locked(_))) => None,
        tools::Done::People(Err(_)) | tools::Done::Texts(Err(_)) => Some(false),
        tools::Done::People(Ok(people::News::Changed(c))) => Some(c.said.is_ok()),
        tools::Done::Texts(Ok(texts::News::Deleted(d))) => Some(d.said.is_ok()),
        tools::Done::Texts(Ok(texts::News::Sent(s))) => Some(s.all()),
        // The map and the phone's read show on the tool itself.
        tools::Done::HomeShown(Ok(_)) | tools::Done::HomePhone(Ok(_)) => None,
        tools::Done::HomeShown(Err(_)) | tools::Done::HomePhone(Err(_)) => Some(false),
        tools::Done::HomeArranged(r) => Some(r.is_ok()),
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

    #[test]
    fn a_finished_job_is_marked_done_when_its_result_arrives() {
        let mut app = app();
        running(&mut app, Job::Verify, 3);
        let folder = PathBuf::from("backup");
        app.on_event(Event::End(
            3,
            End::Msg(Msg::Verified(folder, Ok("ok".into()))),
        ));
        assert!(!app.running());
        assert!(app.verified.is_some());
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

        app.unlocked(Some(Job::Backup));

        assert!(app.again);
        assert_eq!(app.job_id, 1, "nothing starts while the job runs");
        app.on_event(Event::End(
            1,
            End::Backup(Vec::new(), vec!["One: locked".into()]),
        ));
        assert!(!app.again);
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
        assert_eq!(app.stopped_at, Some(0.25));
        assert!(app.checking.is_none());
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
    fn a_tool_that_finds_the_backup_locked_asks_for_its_password() {
        let mut app = app();
        app.chosen = Some("Pixel_1".into());
        app.tool_busy = Some("heic");
        app.on_tool(tools::Done::Text(Err(job::JobError::Locked)));
        assert!(matches!(&app.ask, Some(Ask::Unlock(root, ..)) if *root == Path::new("Pixel_1")));
        assert!(app.tool_msg.is_none());
    }

    #[test]
    fn whatsapp_chats_opened_from_tools_show_as_chats_alone_on_the_read_page() {
        let mut app = app();
        app.backups = vec![library::Saved {
            path: "Pixel_1".into(),
            name: "Pixel 8".into(),
            files: true,
            apps: false,
            personal: [true; 4],
            age_days: Some(0),
            bytes: None,
            password: false,
        }];
        app.chosen = Some("Pixel_1".into());
        app.tool_busy = Some("whatsapp");
        let book = export::Book {
            threads: Vec::new(),
            contacts: Vec::new(),
            calls: Vec::new(),
            events: Vec::new(),
            note: None,
        };

        app.on_tool(tools::Done::Book(Ok(book)));

        let reading = app.reading.as_ref().unwrap();
        assert!(reading.chats_only);
        assert_eq!(reading.name, "WhatsApp chats in Pixel 8");
        assert!(app.tab == Tab::Read);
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
        let one = Summary {
            name: "One".into(),
            root: "One_1".into(),
            files: 3,
            copied: 3,
            errors: Vec::new(),
            data: Vec::new(),
            notes: Vec::new(),
            problems: Vec::new(),
            full: true,
            pick: Pick::default(),
            report_saved: true,
        };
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
    fn reading_the_phone_for_its_page_makes_no_sound_but_a_change_to_an_app_does() {
        use tools::Done;
        assert_eq!(tool_ended(&Done::Listed), None);
        assert_eq!(tool_ended(&Done::Apps(Ok(Vec::new()))), None);
        assert_eq!(tool_ended(&Done::Apps(Err("No".into()))), Some(false));
        let removed = Done::AppsSaid("Removed Maps.".into(), Ok(Vec::new()));
        assert_eq!(tool_ended(&removed), Some(true));
    }

    fn app_named(package: &str) -> phone_backup::manage::AppInfo {
        phone_backup::manage::AppInfo {
            package: package.into(),
            version: Some("1.0".into()),
            size: 1_000,
            updated: None,
            system: false,
            off: false,
            needed: false,
        }
    }

    #[test]
    fn the_phones_apps_fill_the_phone_page_and_a_change_says_what_it_did() {
        let mut app = app();
        app.tool_busy = Some("manage");

        app.on_tool(tools::Done::Apps(Ok(vec![app_named("com.maps")])));
        assert_eq!(app.manage.apps.as_ref().map(Vec::len), Some(1));
        assert!(app.tool_msg.is_none());

        app.tool_busy = Some("manage");
        app.on_tool(tools::Done::AppsSaid(
            "Removed com.maps.".into(),
            Ok(Vec::new()),
        ));
        assert_eq!(app.manage.apps.as_ref().map(Vec::len), Some(0));
        assert!(matches!(&app.tool_msg, Some(("manage", Ok(said))) if said == "Removed com.maps."));
    }

    #[test]
    fn apps_that_could_not_be_read_are_said_not_shown_as_none() {
        let mut app = app();
        app.tool_busy = Some("manage");

        app.on_tool(tools::Done::Apps(Err("The phone did not answer.".into())));

        assert!(app.manage.apps.is_none());
        assert!(matches!(&app.tool_msg, Some(("manage", Err(_)))));
    }

    #[test]
    fn a_contact_that_was_not_saved_stays_in_the_editor() {
        use people::{Changed, Halt, News};
        let mut app = app();
        let changed = |said| {
            let people = Vec::new();
            tools::Done::People(Ok(News::Changed(Changed { said, people })))
        };
        app.manage.people.hold(Vec::new());
        app.manage.people.show("new");

        for refused in [
            changed(Err("The phone did not take the contact.".into())),
            tools::Done::People(Err(Halt::Said("The phone stopped answering.".into()))),
            tools::Done::People(Err(Halt::Locked("Pixel 8".into()))),
        ] {
            app.on_tool(refused);
            assert!(!app.manage.people.searchable(), "the editor closed");
        }
        assert!(matches!(app.ask, Some(Ask::Unlock(..))));

        app.on_tool(changed(Ok("Added the contact.".into())));
        assert!(app.manage.people.searchable());
    }

    #[test]
    fn a_text_some_did_not_get_stays_written_for_them_alone() {
        use texts::{Chat, News, Outcome, Sent, Texts};
        let mut app = app();
        let chats = vec![Chat::of("+91 98450 12345", "Ann", &[(1, false, "hi")])];
        let book = vec![
            ("Ann".into(), "+91 98450 12345".into()),
            ("Bo".into(), "022 5550 0100".into()),
        ];
        app.manage.texts.hold(Texts { chats, book });
        app.manage.texts.show("new");
        let sent = |bo| {
            let outcomes = vec![
                ("+919845012345".into(), Outcome::Sent),
                ("02255500100".into(), bo),
            ];
            let texts = None;
            tools::Done::Texts(Ok(News::Sent(Sent { outcomes, texts })))
        };

        app.on_tool(sent(Outcome::Not("the phone has no signal")));

        let said = "Sent to Ann.\nNot sent to Bo: the phone has no signal.";
        assert!(matches!(&app.tool_msg, Some((_, Err(e))) if e == said));
        assert!(!app.manage.texts.searchable(), "the text was put away");

        app.on_tool(sent(Outcome::Sent));
        assert!(app.manage.texts.searchable());
        assert!(matches!(&app.tool_msg, Some((_, Ok(_)))));
    }

    #[test]
    fn a_finished_backup_reads_the_phone_sizes_again() {
        let mut app = app();
        running(&mut app, Job::Backup, 1);
        app.sizes = Some(("serial".into(), Some((Vec::new(), 0))));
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
        app.free_pick = Some((gone.clone(), HashSet::new()));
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
        let done = Summary {
            name: "One".into(),
            root: folder.clone(),
            files: 3,
            copied: 3,
            errors: Vec::new(),
            data: Vec::new(),
            notes: Vec::new(),
            problems: Vec::new(),
            full: true,
            pick: Pick::default(),
            report_saved: true,
        };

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
        let done = Summary {
            name: "One".into(),
            root: folder.clone(),
            files: 3,
            copied: 3,
            errors: Vec::new(),
            data: Vec::new(),
            notes: Vec::new(),
            problems: Vec::new(),
            full: true,
            pick: Pick::default(),
            report_saved: true,
        };

        app.on_event(Event::End(1, End::Backup(vec![done], Vec::new())));

        assert_eq!(app.version_of(&folder), Some(name.to_string()));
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
