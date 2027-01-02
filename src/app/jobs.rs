use crate::*;

/// What a worker tells the window.
pub(crate) enum Event {
    /// A library message. The number is the job it comes from (`App::job_id`), or 0 when it is
    /// about no job, such as the phones plugged in.
    Msg(u64, Msg),
    /// A job's last word. The window counts the job as finished only when this arrives, so a
    /// new job cannot start in between and take this result for its own.
    End(u64, End),
    /// Work done off the window's thread, finished on it.
    Then(Box<dyn FnOnce(&mut App) + Send>),
}

/// How a job ended.
pub(crate) enum End {
    Msg(Msg),
    /// A backup ended: the phones backed up, and for each phone that failed, why.
    Backup(Vec<Summary>, Vec<String>),
}

/// What the window shows for a backup that ended: the result, and the phones that failed while
/// others were backed up. With nothing backed up, the failures are the result.
pub(crate) fn backup_outcome(
    done: Vec<Summary>,
    failed: Vec<String>,
) -> (Result<Vec<Summary>, String>, Vec<String>) {
    if done.is_empty() && !failed.is_empty() {
        (Err(failed.join("\n")), Vec::new())
    } else {
        (Ok(done), failed)
    }
}

/// What `plugged_in`'s look found: the look itself, the chosen folders that were not there when
/// it found none, and the sizes it read when it got that far.
pub(crate) struct LookAnswer {
    look: Result<Option<auto::Look>, String>,
    missing: Vec<PathBuf>,
    sizes: Option<Result<Measured, String>>,
}

/// Jobs that read or write a phone; phone detection waits while one runs.
fn uses_phone(job: Job) -> bool {
    matches!(job, Job::Backup | Job::Restore)
}

/// How long an adb answer stands before adb is asked again on its own.
const ASK_ADB_AGAIN: Duration = Duration::from_secs(60);

/// What the phone watch knows of adb: the last answer, when it was asked, what `adb_now()`
/// gave before asking, and the state last sent to the window. One rule decides when to ask.
#[derive(Default)]
pub(crate) struct AdbAsk {
    state: Option<phone::AdbState>,
    at: Option<Instant>,
    /// What `adb_now()` gave just before adb was last asked, with its files' times.
    before: Option<(PathBuf, Vec<std::time::SystemTime>)>,
    sent: Option<phone::AdbState>,
}

impl AdbAsk {
    /// The state to send for a look at `now`, if any. `moved` says a device came or went, and
    /// `forced` that the window asked for an answer in any case. `adb_now` gives the adb
    /// `adb_path()` gives now and the times of its files; `ask` asks how adb is. An answer
    /// stands for a minute, except when forced, when `adb_now()` differs from what it gave just
    /// before the last asking, or when a device came or went while the answer is not Ready. The
    /// first TooSlow is asked a second time before it is believed.
    pub(crate) fn look(
        &mut self,
        now: Instant,
        moved: bool,
        forced: bool,
        adb_now: impl Fn() -> Option<(PathBuf, Vec<std::time::SystemTime>)>,
        mut ask: impl FnMut() -> phone::AdbState,
    ) -> Option<phone::AdbState> {
        let current = adb_now();
        let due = forced
            || self.state.is_none()
            || self.before != current
            || moved && self.state.as_ref() != Some(&phone::AdbState::Ready)
            || self
                .at
                .is_none_or(|at| now.saturating_duration_since(at) >= ASK_ADB_AGAIN);
        if !due {
            return None;
        }
        let mut answer = || caught(&mut ask).unwrap_or_else(phone::AdbState::CannotStart);
        let mut state = answer();
        if state == phone::AdbState::TooSlow {
            state = answer();
        }
        self.before = current;
        self.state = Some(state.clone());
        self.at = Some(now);
        self.say(state, forced)
    }

    /// What a look that found no phone over adb says of adb, for how soon to look again.
    fn found(&self) -> phone::Found {
        match self.state {
            Some(phone::AdbState::Missing | phone::AdbState::CannotStart(_)) => phone::Found::NoAdb,
            Some(phone::AdbState::TooSlow) => phone::Found::SlowAdb,
            Some(phone::AdbState::Ready) | None => phone::Found::Nothing,
        }
    }

    fn say(&mut self, state: phone::AdbState, forced: bool) -> Option<phone::AdbState> {
        let changed = self.sent.as_ref() != Some(&state);
        if !changed && !forced {
            return None;
        }
        self.sent = Some(state.clone());
        Some(state)
    }
}

/// The phone watch's memory across looks: the phones last sent and the rule for adb. Kept apart from `watch_phones` so tests can feed it answers without adb.
#[derive(Default)]
pub(crate) struct Looker {
    /// None after a look that was not made or failed: the next is sent whatever it finds.
    phones: Option<Vec<Phone>>,
    adb: AdbAsk,
}

/// What tells the devices in `phones` apart for one coming or going: not a battery level.
fn device_ids(phones: &[Phone]) -> Vec<(u8, String, Option<String>)> {
    let mut ids: Vec<_> = phones
        .iter()
        .map(|p| match p {
            Phone::Adb { serial, .. } => (0, serial.clone(), None),
            Phone::Unauthorized => (1, String::new(), None),
            Phone::Stuck => (2, String::new(), None),
            Phone::NoPermission => (3, String::new(), None),
            Phone::Mtp { name, serial } => (4, name.clone(), serial.clone()),
            Phone::UsbFailed => (5, String::new(), None),
        })
        .collect();
    ids.sort();
    ids
}

impl Looker {
    /// One look for phones: sends the phones as soon as they are found, then decides about adb.
    /// `forced` asks for an adb answer in any case, also when the look for phones fails: the
    /// window waits for it. While `busy` a job uses the phone, and may change what the list
    /// shows, such as the battery, so nothing is looked at. Answers what it found, for how soon
    /// to look again with no news; a look that was not made or failed answers as nothing special.
    pub(crate) fn look(
        &mut self,
        busy: bool,
        forced: bool,
        find: impl FnOnce() -> Vec<Phone>,
        adb_now: impl Fn() -> Option<(PathBuf, Vec<std::time::SystemTime>)>,
        ask: impl FnMut() -> phone::AdbState,
        send: &mut dyn FnMut(Msg),
    ) -> phone::Found {
        let found = if busy { None } else { caught(find).ok() };
        let moved = self.phones.as_deref().map(device_ids) != found.as_deref().map(device_ids);
        if let Some(phones) = &found
            && self.phones != found
        {
            send(Msg::Phones(phones.clone()));
        }
        let adb_phone = found
            .iter()
            .flatten()
            .any(|p| matches!(p, Phone::Adb { .. }));
        if (found.is_some() || forced)
            && let Some(state) = self.adb.look(Instant::now(), moved, forced, adb_now, ask)
        {
            send(Msg::Adb(state, forced));
        }
        self.phones = found;
        if adb_phone {
            phone::Found::AdbPhone
        } else if self.phones.is_some() {
            self.adb.found()
        } else {
            phone::Found::Nothing
        }
    }
}

impl App {
    /// Pause, or Resume: the job waits between batches while paused.
    pub(crate) fn pause_or_resume(&mut self) {
        let now = Instant::now();
        match self.paused_at.take() {
            // Time paused does not count towards the time left, but a clock that started during
            // the pause starts no later than now.
            Some(at) => {
                self.progress_from = (self.progress_from + at.elapsed()).min(now);
                self.pace.resume(now);
            }
            None => {
                self.paused_at = Some(now);
                self.pace.pause(now);
            }
        }
        self.cancel.pause(self.paused_at.is_some());
    }

    /// A backup, a restore or another job of the command bar, or a Tools job, is running. Only
    /// one runs at a time: two could change the same backup or phone at once.
    pub(crate) fn running(&self) -> bool {
        self.busy.load(Ordering::Relaxed) || self.tool_busy.is_some()
    }

    /// Backs up into the backup folder and with the choices on the Backup page, as Back up now
    /// does.
    pub(crate) fn start(&mut self) {
        self.start_with_answers(self.dest.clone(), self.pick.clone(), Vec::new());
    }

    /// [`start`] with the answers already given about folders in this job.
    pub(crate) fn start_with_answers(
        &mut self,
        dest: PathBuf,
        pick: Pick,
        answers: Vec<backup::FolderAnswer>,
    ) {
        let folder = self.auto_folder();
        self.start_into(dest, pick, answers);
        // A phone that backs itself up does so next time with the choices of this backup.
        if self.running()
            && let Some(folder) = folder.filter(|f| self.auto.contains_key(f))
        {
            self.auto_picks.insert(folder, self.pick.clone());
        }
    }

    /// Backs up the connected phones into `dest` with the choices `pick`.
    fn start_with(&mut self, dest: PathBuf, pick: Pick) {
        self.start_into(dest, pick, Vec::new());
    }

    fn start_into(&mut self, dest: PathBuf, pick: Pick, answers: Vec<backup::FolderAnswer>) {
        let phones = self.phones.clone().unwrap_or_default();
        // File transfer mode can save only files. A backup of nothing would end well and let
        // older versions go.
        let only_mtp = phones.iter().any(|p| matches!(p, Phone::Mtp { .. }))
            && !phones.iter().any(|p| matches!(p, Phone::Adb { .. }));
        if pick.saves_nothing() || only_mtp && !pick.saves_files() {
            return;
        }
        let (_, keep, months) = KEEP[self.keep];
        if !self.begin(Job::Backup) {
            return;
        }
        self.backup_answers = answers.clone();
        self.backup_id = self.job_id;
        self.ran = Some(pick.clone());
        self.forget_transfer_check();
        self.result = None;
        self.phones_failed.clear();
        self.auto_said = None;
        self.auto_running = None;
        let fail = |e| End::Backup(Vec::new(), vec![e]);
        self.spawn_job(fail, move |report| {
            let adb: Vec<_> = phones
                .iter()
                .filter_map(|p| match p {
                    Phone::Adb { serial, model, .. } => Some((serial, model)),
                    _ => None,
                })
                .collect();
            let prune = |s: &mut backup::Summary| prune_older(s, keep, months, report);
            let (mut done, mut failed) = (Vec::new(), Vec::new());
            if let Err(e) = fs::create_dir_all(&dest) {
                failed.push(format!(
                    "Cannot use the folder {}: {e}. Choose another folder.",
                    dest.display()
                ));
            } else if adb.is_empty() {
                // Over File transfer nothing can keep the phone awake.
                report(Msg::Warning(job::Warning {
                    serial: None,
                    words: Some(phone::MAY_LOCK.into()),
                }));
                match backup::mtp_backup_answers(&dest, &pick, &answers, report) {
                    Ok(mut s) => {
                        prune(&mut s);
                        done.push(s);
                    }
                    Err(e) => failed.push(e),
                }
            } else {
                // One phone failing (say, unplugged) must not skip the others.
                let models: Vec<&str> = adb.iter().map(|(_, model)| model.as_str()).collect();
                for (serial, model) in &adb {
                    // The next phone's start takes the warning of the phone before away.
                    report(Msg::Warning(job::Warning {
                        serial: Some(serial.to_string()),
                        words: None,
                    }));
                    let device = phone::AdbDevice::new(serial.as_str());
                    let backed_up = back_up_phone(
                        &device,
                        (serial, model, &models),
                        &dest,
                        &pick,
                        &answers,
                        &phone::awake_marks(),
                        report,
                    );
                    match backed_up {
                        Ok(mut s) => {
                            prune(&mut s);
                            done.push(s)
                        }
                        Err(e) if adb.len() > 1 => failed.push(format!("{model}: {e}")),
                        Err(e) => failed.push(e),
                    }
                    // Stop ends the whole backup, not just this phone's.
                    if job::stopped() {
                        break;
                    }
                }
            }
            End::Backup(done, failed)
        });
    }

    /// Starts a backup by itself when the one USB-debugging phone was just plugged in (its
    /// serial among `plugged`) and its backup folder is one chosen to back itself up. The folder
    /// and the room on the backup drive are read off the window's thread first.
    pub(crate) fn plugged_in(&mut self, plugged: &[String]) {
        if self.auto.is_empty() || self.fixture != Fixture::Real {
            return;
        }
        // With two phones, which one backs up is the user's choice.
        let adb: Vec<_> = self
            .phones
            .iter()
            .flatten()
            .filter_map(|p| match p {
                Phone::Adb {
                    serial,
                    model,
                    battery,
                    ..
                } => Some((serial.clone(), model.clone(), *battery)),
                _ => None,
            })
            .collect();
        if adb.len() > 1 {
            if let Some((_, model, _)) = adb.iter().find(|(serial, ..)| plugged.contains(serial)) {
                self.said_more_phones(model);
            }
            return;
        }
        let [(serial, model, battery)] = adb.as_slice() else {
            return;
        };
        if !plugged.contains(serial) {
            return;
        }
        let (serial, model, battery) = (serial.clone(), model.clone(), *battery);
        // The folder is looked for on the page's backup drive first, then on each drive a chosen
        // folder is on: the backup drive may have changed since the phone was chosen.
        let mut dests = vec![self.dest.clone()];
        for folder in self.auto.keys() {
            if let Some(dest) = folder.parent()
                && !dests.iter().any(|d| d == dest)
            {
                dests.push(dest.to_path_buf());
            }
        }
        // A folder chosen before its choices were kept backs up with the page's choices.
        let picks: BTreeMap<PathBuf, Pick> = self
            .auto
            .keys()
            .map(|folder| {
                let pick = self.auto_picks.get(folder).unwrap_or(&self.pick);
                (folder.clone(), pick.clone())
            })
            .collect();
        let plugged_at = self.job_id;
        self.look_again = false;
        let (reading, cancel) = self.begin_sizes_reading(&serial);
        let (asked, named) = (serial.clone(), model.clone());
        self.later(
            move || {
                let phone = phone::AdbDevice::new(asked.as_str());
                let pick_for = |root: &Path| picks.get(root).cloned();
                let mut sizes = None;
                let look = auto::look(&phone, &named, &dests, pick_for, |files| {
                    let answer = {
                        let _reading = cancel.enter();
                        backup::read_sizes(&phone, files)
                    };
                    sizes = Some(answer.clone().map(|(list, apps)| Measured {
                        files: files.then(|| list.into()),
                        apps,
                    }));
                    answer
                });
                let missing = match &look {
                    Ok(None) => auto::missing_folders(&named, picks.keys()),
                    _ => Vec::new(),
                };
                LookAnswer {
                    look,
                    missing,
                    sizes,
                }
            },
            move |app, r| {
                app.looked(&serial, &model, battery, plugged_at, reading, r);
            },
        );
    }

    /// Says of `model` why a backup by itself did not start with more than one phone: busy while
    /// another job or rename runs, else that only one phone backs up by itself.
    fn said_more_phones(&mut self, model: &str) {
        let wait = if self.running() || self.renaming {
            auto::Wait::Busy
        } else {
            auto::Wait::MorePhones
        };
        self.auto_said = Some(wait.words(model));
    }

    /// Takes what the look at a plugged-in phone found: keeps the sizes it read, and starts the
    /// backup by itself if it still may; a look that found no folder chosen for this phone, or
    /// could not tell, says why nothing started. When a backup was started since the plug-in,
    /// nothing starts and nothing is said: it backed up this phone too, or the user stopped it.
    pub(crate) fn looked(
        &mut self,
        serial: &str,
        model: &str,
        battery: Option<u8>,
        plugged_at: u64,
        reading: u64,
        r: Result<LookAnswer, String>,
    ) {
        let answer = match r {
            Ok(answer) => answer,
            Err(why) => LookAnswer {
                look: Err(why),
                missing: Vec::new(),
                sizes: None,
            },
        };
        self.take_sizes_answer(reading, serial, plugged_at, answer.sizes);
        // A look overtaken by a newer one, after the phone went and came back, must not decide
        // or say anything: the newest look does. The sizes answer already ignores it too.
        if self.backup_id > plugged_at || reading != self.sizes_asked {
            return;
        }
        if self.look_again {
            self.look_again = false;
            self.plugged_in(&[serial.to_string()]);
            return;
        }
        // A phone unplugged while it was looked at is gone: nothing is said to it. With a second
        // phone connected meanwhile, what was said about more than one phone stays.
        let only_phone = self.connected().0.len() == 1 && self.has_adb_phone(serial);
        match answer.look {
            Ok(Some(look)) => self.back_up_by_itself(serial, model, battery, &look),
            Ok(None) if !answer.missing.is_empty() && only_phone => {
                let wait = if self.renaming {
                    auto::Wait::Busy
                } else {
                    auto::Wait::NotThere(answer.missing)
                };
                self.auto_said = Some(wait.words(model));
            }
            Ok(None) => {}
            Err(why) if only_phone => {
                self.auto_said = Some(auto::Wait::NotRead(why).words(model));
            }
            Err(_) => {}
        }
    }

    /// Backs up the phone `serial` of `model` into `look.root`, as Back up now would, when that
    /// folder backs itself up and the rules allow it now; otherwise says why it did not.
    pub(crate) fn back_up_by_itself(
        &mut self,
        serial: &str,
        model: &str,
        battery: Option<u8>,
        look: &auto::Look,
    ) {
        let Some(&last) = self.auto.get(&look.root) else {
            return;
        };
        if self.connected().0.len() > 1 {
            self.said_more_phones(model);
            return;
        }
        // Unplugged or swapped for another phone while the folder was read.
        if self.connected().0.len() != 1 || self.adb_phone().is_none_or(|(s, _)| s != serial) {
            return;
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let last = (last > 0).then_some(last);
        let tries = self.auto_tries.get(&look.root).map_or(0, |&(when, count)| {
            if auto::same_day(when, now) { count } else { 0 }
        });
        match auto::check(
            self.running() || self.renaming,
            last,
            now,
            battery,
            &look.room,
        )
        .and_then(|()| auto::tries_left(tries))
        .and_then(|()| match look.pick.saves_nothing() {
            true => Err(auto::Wait::NothingPicked),
            false => Ok(()),
        }) {
            Ok(()) => {
                self.go(Tab::Backup);
                self.start_with(look.dest().to_path_buf(), look.pick.clone());
                if self.running() {
                    self.auto_running = Some((
                        ByItself {
                            serial: serial.to_string(),
                            model: model.to_string(),
                            look: look.clone(),
                        },
                        now,
                    ));
                    self.auto_tries
                        .insert(look.root.clone(), (now, tries.saturating_add(1)));
                    self.auto_said = Some(format!("{model} started a backup by itself."));
                }
            }
            // Opening the app again on the same day is no news.
            Err(auto::Wait::DoneToday) if self.there_at_open.iter().any(|s| s == serial) => {}
            Err(wait) => self.auto_said = Some(wait.words(model)),
        }
    }

    /// Seals or opens a backup's files to match its password; `remove` opens them all and
    /// then removes the password.
    pub(crate) fn protect(&mut self, folder: PathBuf, remove: bool) {
        if !self.begin(Job::Protect) {
            return;
        }
        self.forget_transfer_check();
        self.protect_title = if remove {
            "Password removed"
        } else {
            "Password set"
        };
        let fail = |e| End::Msg(Msg::Tidied(Err(e)));
        self.spawn_job(fail, move |report| {
            let _only_run = match disk::lock_backup(&folder) {
                Ok(lock) => lock,
                Err(e) => return End::Msg(Msg::Tidied(Err(e))),
            };
            End::Msg(Msg::Tidied(if remove {
                password::unprotect(&folder, report)
            } else {
                password::protect(&folder, report)
            }))
        });
    }

    /// The last backup's result goes: a choice was changed, or the user is done with it.
    pub(crate) fn clear_backup_result(&mut self) {
        self.result = None;
        self.phones_failed.clear();
        self.settled.clear();
        self.moved = None;
        self.ran = None;
    }

    /// The last restore's or transfer's result goes: a choice was changed, another job began, or
    /// the user is done with it.
    pub(crate) fn clear_restore_result(&mut self) {
        self.restore_msg = None;
        self.back.clear();
        self.asked_back.clear();
        self.onto = false;
    }

    /// Marks a job as running, before its worker starts. False when another job is running, or
    /// on test data, where a job would act on made-up folders and phones.
    pub(crate) fn begin(&mut self, job: Job) -> bool {
        if self.running() || self.fixture != Fixture::Real {
            return false;
        }
        self.job_id += 1;
        self.busy.store(true, Ordering::Relaxed);
        self.end_sizes_reading();
        self.end_adb_folders_reading();
        self.cancel = job::Cancel::new();
        phone::forget_stalled();
        self.paused_at = None;
        self.job = job;
        self.sync_lookout();
        if job == Job::Backup {
            self.ask_drive_again();
        }
        self.status = "Starting…".into();
        self.now.clear();
        self.fraction = None;
        self.progress_from = Instant::now();
        self.timed = false;
        self.counted = (0, 0);
        self.pace.clear();
        self.tiles = None;
        self.moved = None;
        self.ran = None;
        // The job may set or remove a password.
        self.auto_password = None;
        self.settled.clear();
        self.clear_restore_result();
        self.tidying = None;
        self.transfer_run = None;
        // An older job's result would otherwise read as this job's.
        self.tidy_msg = None;
        self.verified = None;
        self.drilled = None;
        self.export_msg = None;
        self.job_warning = None;
        self.settings_press.clear();
        true
    }

    /// Runs a job on a worker and keeps the computer awake until it ends. Its messages carry
    /// the job's number, so the window can tell them from an older job's. If the job panics,
    /// `fail` turns the panic into that job's result, so the window never stays stuck on "busy".
    fn spawn_job(
        &self,
        fail: impl FnOnce(String) -> End + Send + 'static,
        work: impl FnOnce(&dyn Fn(Msg)) -> End + Send + 'static,
    ) {
        let (tx, ctx, id) = (self.tx.clone(), self.ctx.clone(), self.job_id);
        let cancel = self.cancel.clone();
        thread::spawn(move || {
            let _job = cancel.enter();
            job::keep_awake(true);
            let paced = std::sync::Mutex::new(Paced::default());
            let send = |m: Msg| {
                let _ = tx.send(Event::Msg(id, m));
                ctx.request_repaint();
            };
            let report = |m: Msg| {
                let out = paced.lock().map(|mut p| p.pass(m, Instant::now()));
                out.into_iter().flatten().for_each(send);
            };
            let end = caught(|| work(&report)).unwrap_or_else(fail);
            if let Some(held) = paced.lock().ok().and_then(|mut p| p.held.take()) {
                send(held);
            }
            job::keep_awake(false);
            let _ = tx.send(Event::End(id, end));
            ctx.request_repaint();
        });
    }

    /// Runs `work` on a worker thread, so the window does not freeze, and hands its result (or
    /// its panic, as an error) to `then` on the window's thread.
    pub(crate) fn later<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> T + Send + 'static,
        then: impl FnOnce(&mut App, Result<T, String>) + Send + 'static,
    ) {
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        thread::spawn(move || {
            let r = caught(work);
            let _ = tx.send(Event::Then(Box::new(move |app: &mut App| then(app, r))));
            ctx.request_repaint();
        });
    }

    /// Opens a file or folder dialog with `dialog` and hands what was chosen to `then`, never
    /// when nothing was. On Linux the dialog opens off the window's thread (see [`ask_path`]);
    /// Windows keeps it on the window's thread, where it belongs to the window.
    pub(crate) fn choose_path(
        &mut self,
        dialog: impl FnOnce() -> Option<PathBuf> + Send + 'static,
        then: impl FnOnce(&mut App, PathBuf) + Send + 'static,
    ) {
        #[cfg(target_os = "linux")]
        {
            let tx = self.tx.clone();
            ask_path(&self.ctx, dialog, move |picked| {
                let _ = tx.send(Event::Then(Box::new(move |app: &mut App| {
                    app.picked(picked, then)
                })));
            });
        }
        #[cfg(not(target_os = "linux"))]
        if let Some(path) = dialog() {
            then(self, path);
        }
    }

    /// What a file or folder dialog of [`App::choose_path`] gave: the path chosen goes to `then`;
    /// a dialog that could not open is said.
    #[cfg(any(target_os = "linux", test))]
    fn picked(&mut self, picked: Picked, then: impl FnOnce(&mut App, PathBuf)) {
        match picked {
            Picked::Chosen(path) => then(self, path),
            Picked::Nothing => {}
            Picked::NoDialog => {
                self.offer_ask(Ask::Note("No file dialog".into(), NO_FILE_DIALOG.into()))
            }
        }
    }

    /// Tells the phone watcher whether a job, a tool or "Get adb" is using adb now, so it does
    /// not start another adb in between and looks again once all have let go.
    pub(crate) fn sync_lookout(&self) {
        let job = self.busy.load(Ordering::Relaxed) && uses_phone(self.job);
        let tool = self.tool_busy == Some("phone");
        self.lookout.set_busy(job || tool || self.adb_working);
    }

    /// The model of the ADB phone with this serial, or the serial when it is gone.
    pub(crate) fn model_of(&self, serial: &str) -> String {
        self.phones
            .iter()
            .flatten()
            .find_map(|p| match p {
                Phone::Adb {
                    serial: s, model, ..
                } if s == serial => Some(model.clone()),
                _ => None,
            })
            .unwrap_or_else(|| serial.to_string())
    }

    /// Whether the ADB phone with this serial is connected.
    pub(crate) fn has_adb_phone(&self, serial: &str) -> bool {
        self.phones
            .iter()
            .flatten()
            .any(|p| matches!(p, Phone::Adb { serial: s, .. } if s == serial))
    }

    /// Restores photos and files first, then apps, then contacts, calls, calendar and messages,
    /// from one backup folder.
    /// With `check`, changes nothing on the phone and reports what a restore would do. A restore
    /// whose check or last try found the phone's free space unknown asks first.
    /// A restore that changes the phone first says it takes the phone over.
    pub(crate) fn restore(&mut self, plan: Plan, check: bool) {
        match self.space_unknown(&plan) {
            _ if check => self.run_restore(plan, true, false),
            Some(said) => self.show_ask(Ask::SpaceUnknown(plan, said, false)),
            None => self.show_ask(Ask::TakeOver(plan, false, false)),
        }
    }

    /// The restore (or, with `transfer`, the transfer) of `plan`, which the user agreed may take
    /// over the phone, and may run without knowing its free space when `space_unknown_ok`.
    pub(crate) fn run_agreed(&mut self, plan: Plan, transfer: bool, space_unknown_ok: bool) {
        match transfer {
            true => self.run_transfer(Some((plan, false)), space_unknown_ok),
            false => self.run_restore(plan, false, space_unknown_ok),
        }
    }

    /// What the check of `plan`, or its restore that stopped, said about storages whose free
    /// space the phone did not say, and about lists of the backup changed since they were
    /// signed, or None. The user is asked before a restore goes on despite either.
    fn space_unknown(&self, plan: &Plan) -> Option<Vec<String>> {
        let checked = match self.preview_for(Some(plan)) {
            Some(Ok(said)) => said.as_str(),
            _ => "",
        };
        let stopped = match &self.restore_msg {
            Some(Err(e)) => e.as_str(),
            _ => "",
        };
        let both = format!("{checked}\n{stopped}");
        let mut said = restore::changed_list_lines(&both);
        said.extend(space_unknown_lines(&both));
        (!said.is_empty()).then_some(said)
    }

    fn run_restore(&mut self, plan: Plan, check: bool, space_unknown_ok: bool) {
        if !self.begin(Job::Restore) {
            return;
        }
        self.restore_msg = None;
        self.preview = None;
        self.checking = check.then(|| plan.clone());
        if check {
            self.rows = Some((plan.clone(), Vec::new()));
        }
        if !check {
            self.asked_back = parts_of(&plan);
        }
        let (serial, folder, files, apps, only, personal) = plan;
        let phone = self.model_of(&serial);
        let version = self.version_of(&folder);
        let check_before_restore = self.pick.check_before_restore;
        let check_after_restore = self.pick.check_after_restore;
        self.restore_report = (!check).then(|| folder.join(backup::RESTORE_REPORT));
        let fail = |e| End::Msg(Msg::Restored(Err(e)));
        self.spawn_job(fail, move |report| {
            let pick = Pick {
                files,
                apps,
                data: personal.contains(&true),
                personal,
                space_unknown_ok,
                check_before_restore,
                check_after_restore,
                ..Pick::default()
            };
            // The backup folder itself, also when the `files` folder inside it was chosen.
            let _only_run = match disk::lock_backup(restore::backup_root(&folder)) {
                Ok(lock) => lock,
                Err(e) => return End::Msg(Msg::Restored(Err(e))),
            };
            let device = phone::AdbDevice::new(serial);
            let _awake = phone::stay_awake(&device, &phone::awake_marks());
            let run = || {
                restore::restore_version(
                    &device,
                    &phone,
                    &folder,
                    pick,
                    only.as_deref(),
                    version.as_deref(),
                    check,
                    report,
                )
            };
            let result = match check {
                true => run(),
                false => restore::take_over(&device, &restore::marks_dir(), false, report, run),
            };
            End::Msg(Msg::Restored(result))
        });
    }

    /// The older version chosen for `folder`, or None for the latest.
    pub(crate) fn version_of(&self, folder: &Path) -> Option<String> {
        self.version
            .as_ref()
            .filter(|(f, _)| f == folder)
            .map(|(_, name)| name.clone())
    }

    /// Restores and reads `folder` as of run `name` from now on (None: the latest). Files picked
    /// and a check made for another version no longer apply.
    pub(crate) fn use_version(&mut self, folder: PathBuf, name: Option<String>) {
        if self.version_of(&folder) == name {
            return;
        }
        if self.only.as_ref().is_some_and(|(f, ..)| *f == folder) {
            self.only = None;
        }
        self.preview = None;
        self.clear_restore_result();
        self.version = name.map(|n| (folder, n));
    }

    /// Re-hashes a backup's files in a worker and compares them with its checksums.
    pub(crate) fn verify(&mut self, folder: PathBuf) {
        if !self.begin(Job::Verify) {
            return;
        }
        let failed = folder.clone();
        let fail = |e| End::Msg(Msg::Verified(failed, Err(e)));
        self.spawn_job(fail, move |report| {
            let result = backup::verify(&folder, report);
            End::Msg(Msg::Verified(folder, result))
        });
    }

    /// Gives a backup a test restore in a worker: a sample read back to a temporary folder on
    /// this computer and checked. A backup with a password is unlocked first.
    pub(crate) fn drill(&mut self, folder: PathBuf) {
        if self.ask_password(&folder, true) || !self.begin(Job::Drill) {
            return;
        }
        let failed = folder.clone();
        let fail = |e| End::Msg(Msg::Drilled(failed, Err(e)));
        // A new sample each time, so test after test covers more of the backup.
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos() as u64);
        self.spawn_job(fail, move |report| {
            let result = phone_backup::drill::drill(&folder, seed, report);
            End::Msg(Msg::Drilled(folder, result))
        });
    }

    /// Exports the backup's contacts, calls, messages, calendar and photos to its exports folder,
    /// then opens that folder.
    pub(crate) fn export(&mut self, folder: PathBuf) {
        // Contacts, calls, messages and calendar are sealed under any password, so a locked
        // backup is always unlocked first: unread, they would be left out without a word.
        if self.ask_password(&folder, false) || !self.begin(Job::Export) {
            return;
        }
        let out = folder.join(export::EXPORTS);
        let failed = out.clone();
        let fail = |e: String| End::Msg(Msg::Exported(failed, Err(e.into())));
        self.spawn_job(fail, move |report| {
            let result = export::export(&folder, report);
            if result.is_ok() {
                let _ = phone::start_alone(phone::explorer().arg(&out));
            }
            End::Msg(Msg::Exported(out, result))
        });
    }

    /// Phone to phone. Without a checked plan: backs up the first phone and checks what
    /// restoring it to the second would do. With one: the safety backup, then the restore. A
    /// transfer whose check or last try found the phone's free space unknown asks first.
    pub(crate) fn transfer(&mut self, plan: Option<(Plan, bool)>) {
        match plan {
            Some((plan, false)) => match self.space_unknown(&plan) {
                Some(said) => self.show_ask(Ask::SpaceUnknown(plan, said, true)),
                // Only a checked plan changes the second phone.
                None if plan.4.is_some() => self.show_ask(Ask::TakeOver(plan, true, false)),
                None => self.run_transfer(Some((plan, false)), false),
            },
            plan => self.run_transfer(plan, false),
        }
    }

    fn run_transfer(&mut self, plan: Option<(Plan, bool)>, space_unknown_ok: bool) {
        self.run_transfer_answers(plan, space_unknown_ok, Vec::new());
    }

    /// [`run_transfer`] carrying the folder answers already given for it.
    pub(crate) fn run_transfer_answers(
        &mut self,
        plan: Option<(Plan, bool)>,
        space_unknown_ok: bool,
        answers: Vec<backup::FolderAnswer>,
    ) {
        // A checked plan goes to the phone, with the choices, that the check looked at: while a
        // question was open, the user may have picked others.
        let (to, files, apps, personal) = match &plan {
            Some(((to, _, files, apps, Some(_), personal), false)) => {
                if !self.has_adb_phone(to) {
                    self.to_result = true;
                    self.preview = None;
                    self.restore_msg = Some(Err(format!(
                        "The phone this transfer was checked for ({to}) is no longer connected. Nothing was copied. Connect it, then check the transfer again."
                    )));
                    return;
                }
                (to.clone(), *files, *apps, *personal)
            }
            _ => match (&self.from, &self.to) {
                (Some(_), Some(to)) => (
                    to.clone(),
                    self.restore_files,
                    self.restore_apps,
                    self.restore_personal,
                ),
                _ => return,
            },
        };
        let from = self.from.clone().unwrap_or_default();
        let (from_model, to_model) = (self.model_of(&from), self.model_of(&to));
        let pick = Pick {
            files,
            apps,
            data: personal.contains(&true),
            personal,
            space_unknown_ok,
            check_before_restore: self.pick.check_before_restore,
            check_after_restore: self.pick.check_after_restore,
            ..Pick::default()
        };
        if !self.begin(Job::Restore) {
            return;
        }
        self.restore_msg = None;
        self.preview = None;
        self.transfer_run = Some(TransferRerun {
            plan: plan.clone(),
            space_unknown_ok,
            answers: answers.clone(),
        });
        let (dest, safety) = (self.dest.clone(), self.safety);
        match plan {
            Some(((_, folder, _, _, Some(ran), _), false)) => {
                // Files chosen in the picker narrow what the check backed up. Apps are not in
                // the picker, so they stay.
                let ran = match self.only.as_ref().filter(|(f, ..)| *f == folder) {
                    Some((_, picked, _)) => {
                        let apps = folder.join("apps");
                        Arc::new(
                            ran.iter()
                                .filter(|f| picked.contains(*f) || f.starts_with(&apps))
                                .cloned()
                                .collect(),
                        )
                    }
                    None => ran,
                };
                self.checking = None;
                self.asked_back = parts_of(&(
                    to.clone(),
                    PathBuf::new(),
                    pick.files,
                    pick.apps,
                    None,
                    personal,
                ));
                self.restore_report = Some(folder.join(backup::RESTORE_REPORT));
                let fail = |e| End::Msg(Msg::Restored(Err(e)));
                let answers = answers.clone();
                self.spawn_job(fail, move |report| {
                    let device = phone::AdbDevice::new(to);
                    let r = restore::transfer_now_taken_over(
                        (&device, &to_model),
                        &dest,
                        (&folder, &ran),
                        pick,
                        safety,
                        &answers,
                        &phone::awake_marks(),
                        &restore::marks_dir(),
                        report,
                    );
                    End::Msg(Msg::Restored(r))
                });
            }
            _ => {
                // The folder is filled in when the backup of the first phone has made it.
                self.checking = Some((
                    to.clone(),
                    PathBuf::new(),
                    pick.files,
                    pick.apps,
                    None,
                    pick.personal,
                ));
                self.restore_report = None;
                let fail = |e| End::Msg(Msg::Transferred(None, Err(e)));
                let answers = answers.clone();
                self.spawn_job(fail, move |report| {
                    let (from_phone, to_phone) = (
                        phone::AdbDevice::new(from.as_str()),
                        phone::AdbDevice::new(to),
                    );
                    let marks = phone::awake_marks();
                    let _awake = (
                        phone::stay_awake(&from_phone, &marks),
                        phone::stay_awake(&to_phone, &marks),
                    );
                    let (folder, r) = restore::transfer_check_answers(
                        (&from_phone, &from_model),
                        (&to_phone, &to_model),
                        &dest,
                        pick,
                        &answers,
                        report,
                    );
                    End::Msg(Msg::Transferred(folder.map(|(f, ran)| (from, f, ran)), r))
                });
            }
        }
    }

    /// Turns off airplane mode on a connected phone that a restore left it on (see
    /// `restore::take_over`), and tells the user. Each phone is tried once a run, so one that
    /// cannot switch it is not asked again at every check for phones.
    pub(crate) fn airplane_left_on(&mut self) {
        if self.running() {
            return;
        }
        let marks = restore::marks_dir();
        let left: Vec<(String, String)> = self
            .phones
            .iter()
            .flatten()
            .filter_map(|p| match p {
                Phone::Adb { serial, model, .. } if restore::marked(&marks, serial) => {
                    Some((serial.clone(), model.clone()))
                }
                _ => None,
            })
            .collect();
        for (serial, model) in left {
            if !self.airplane_tried.insert(serial.clone()) {
                continue;
            }
            let marks = marks.clone();
            self.later(
                move || restore::airplane_left_on(&phone::AdbDevice::new(serial), &marks),
                move |app, r| {
                    if let Ok(Some(true)) = r {
                        app.airplane_turned_off(&model);
                    }
                },
            );
        }
    }

    /// Says airplane mode was turned off on the phone `model`. It comes from a worker, so it
    /// waits behind a dialog open then: a password or a name being typed is not lost.
    fn airplane_turned_off(&mut self, model: &str) {
        self.offer_ask(Ask::Note(
            "Airplane mode is off again".into(),
            format!("A restore on {model} ended before it could turn airplane mode off. Phone Backup has turned it off now."),
        ));
    }

    /// Puts back "stay awake while charging" on a connected phone that a job left changed (see
    /// `phone::stay_awake`), without a word: it changes nothing the user relies on. Each phone
    /// is tried once a run, as in `airplane_left_on`.
    pub(crate) fn awake_left_on(&mut self) {
        if self.running() {
            return;
        }
        let marks = phone::awake_marks();
        if !phone::awake_marked(&marks) {
            return;
        }
        // A mark is named after the phone's own serial number, which only the phone can say, so
        // each phone is asked: one that was on Wi-Fi then may be on USB now.
        let left: Vec<String> = self
            .phones
            .iter()
            .flatten()
            .filter_map(|p| match p {
                Phone::Adb { serial, .. } => Some(serial.clone()),
                _ => None,
            })
            .collect();
        for serial in left {
            if !self.awake_tried.insert(serial.clone()) {
                continue;
            }
            let marks = marks.clone();
            self.later(
                move || phone::awake_left_on(&phone::AdbDevice::new(serial), &marks),
                |_, _| {},
            );
        }
    }

    /// Copies one backup into another, or deletes one, on a worker.
    pub(crate) fn tidy(&mut self, job: Job, from: PathBuf, into: Option<PathBuf>) {
        if !self.begin(job) {
            return;
        }
        self.tidying = Some((from.clone(), into.clone()));
        if job == Job::Delete {
            self.status = concat!("Moving the backup to ", phone_backup::the_trash!(), "…").into();
        }
        let fail = |e| End::Msg(Msg::Tidied(Err(e)));
        self.spawn_job(fail, move |report| {
            let r = match into {
                Some(into) => disk::lock_backup(&from).and_then(|_from| {
                    let _into = disk::lock_backup(&into)?;
                    library::merge_backups(&from, &into, report)
                }),
                None => {
                    disk::lock_backup(&from).and_then(|_only_run| library::delete_backup(&from))
                }
            };
            End::Msg(Msg::Tidied(r))
        });
    }

    /// Deletes a backup for good, on a worker, once the user said so because its drive has no
    /// Trash.
    pub(crate) fn delete_for_good(&mut self, from: PathBuf) {
        if !self.begin(Job::Delete) {
            return;
        }
        self.tidying = Some((from.clone(), None));
        self.status = "Deleting the backup for good…".into();
        let fail = |e| End::Msg(Msg::Tidied(Err(e)));
        self.spawn_job(fail, move |_| {
            let r = disk::lock_backup(&from).and_then(|_only_run| library::delete_for_good(&from));
            End::Msg(Msg::Tidied(r))
        });
    }
}

/// Backs up one USB-debugging phone, keeping it awake while it writes.
fn back_up_phone(
    device: &dyn phone::Device,
    about: (&str, &str, &[&str]),
    dest: &Path,
    pick: &Pick,
    answers: &[backup::FolderAnswer],
    marks: &Path,
    report: &dyn Fn(Msg),
) -> Result<Summary, String> {
    let (serial, model, models) = about;
    let prepared = backup::prepare_backup(device, model, dest, answers, report)?;
    let (_awake, warning) =
        phone::awake_for_job_known(device, marks, prepared.id(), prepared.android_id());
    if let Some(w) = warning {
        report(Msg::Warning(job::Warning {
            serial: Some(serial.to_string()),
            words: Some(named_warning(w, serial, model, models)),
        }));
    }
    // The charger is read again every few minutes while the backup runs; what it finds goes out
    // with the backup's next message.
    let (stop_watch, watched) = watch_charging(serial.to_string());
    let with_charger = |m: Msg| {
        if let Ok(w) = watched.try_recv() {
            report(Msg::Warning(job::Warning {
                serial: Some(serial.to_string()),
                words: Some(named_warning(w, serial, model, models)),
            }));
        }
        report(m);
    };
    let (mut s, _) =
        backup::adb_backup_prepared(device, model, dest, pick.clone(), prepared, &with_charger)?;
    drop(stop_watch);
    add_awake_note(&mut s, warning);
    Ok(s)
}

/// The sentences of `said` that name a storage whose free space the phone did not say, each once.
pub(crate) fn space_unknown_lines(said: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for (at, _) in said.match_indices(restore::SPACE_UNKNOWN) {
        let rest = &said[at..];
        let end = rest.find(". ").map_or(rest.len(), |e| e + 1);
        let line = rest[..end].trim_end().to_string();
        if !out.contains(&line) {
            out.push(line);
        }
    }
    out
}

/// A warning about the ADB phone `serial` of `model`: with more than one phone its model goes
/// first, and its whole serial when another of `models` is the same, so the user knows which
/// phone it is about (Wi-Fi serials end in the port, the same for both).
pub(crate) fn named_warning(words: &str, serial: &str, model: &str, models: &[&str]) -> String {
    if models.len() < 2 {
        return words.to_string();
    }
    if models.iter().filter(|m| **m == model).count() < 2 {
        return format!("{model}: {words}");
    }
    format!("{model} ({serial}): {words}")
}

/// Adds the note a finished backup keeps when the phone refused to stay awake: as before,
/// without the phone's name or any warning shown on screen.
fn add_awake_note(s: &mut Summary, warning: Option<&str>) {
    if warning == Some(phone::AWAKE_REFUSED) {
        s.notes.push(phone::AWAKE_REFUSED.into());
    }
}

/// How often the phone's charger is read again while a backup runs.
const CHARGING_EVERY: Duration = Duration::from_secs(180);

/// Reads every [`CHARGING_EVERY`] whether a charger still powers the phone `serial`, until the
/// returned sender is dropped. The receiver hears [`phone::MAY_LOCK`] each time none does.
fn watch_charging(
    serial: String,
) -> (
    std::sync::mpsc::Sender<()>,
    std::sync::mpsc::Receiver<&'static str>,
) {
    use std::sync::mpsc::{RecvTimeoutError, channel};
    let (stop, stopped) = channel::<()>();
    let (tell, told) = channel();
    thread::spawn(move || {
        while let Err(RecvTimeoutError::Timeout) = stopped.recv_timeout(CHARGING_EVERY) {
            if phone::charging(&phone::AdbDevice::new(serial.as_str())) == Some(false)
                && tell.send(phone::MAY_LOCK).is_err()
            {
                break;
            }
        }
    });
    (stop, told)
}

/// What a backup says while it removes older versions.
const REMOVING_OLDER: &str = "Removing older versions…";

/// Removes the older versions of the backup `s` beyond `keep` or `months`, when it may, saying
/// so first; a removal that fails is noted in `s`.
fn prune_older(s: &mut Summary, keep: Option<usize>, months: Option<u32>, report: &dyn Fn(Msg)) {
    if !may_prune(s) {
        return;
    }
    report(Msg::Status(REMOVING_OLDER.into()));
    if let Err(e) =
        disk::lock_backup(&s.root).and_then(|_only_run| library::prune(&s.root, keep, months))
    {
        s.notes
            .push(format!("Older versions could not all be removed: {e}"));
    }
}

/// Older versions go only after a backup that copied everything it was asked to, with nothing
/// else gone wrong: a backup with a problem may be the only place an older version is whole.
fn may_prune(s: &Summary) -> bool {
    s.errors.is_empty() && s.problems.is_empty()
}

/// Runs `f`, turning a panic into a plain error line for the window.
pub(crate) fn caught<T>(f: impl FnOnce() -> T) -> Result<T, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).map_err(|e| {
        let why = e
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| e.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "unknown error".into());
        format!("Stopped because of an internal error ({why}). Please report it.")
    })
}

/// A file or folder dialog opened by [`ask_path`] is open on a thread of its own.
static FILE_DIALOG: AtomicBool = AtomicBool::new(false);

/// Held by each test that opens a file dialog or needs none open: [`FILE_DIALOG`] is one for all.
#[cfg(test)]
pub(crate) static FILE_DIALOG_TESTS: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// True while a file or folder dialog opened by [`ask_path`] is open: the window waits for it.
pub(crate) fn file_dialog_open() -> bool {
    FILE_DIALOG.load(Ordering::Acquire)
}

/// What a file or folder dialog gave.
pub(crate) enum Picked {
    Chosen(PathBuf),
    /// It was closed with nothing chosen.
    Nothing,
    /// Linux only: it gave nothing at once, so no dialog could open. Linux has none of its own:
    /// the desktop's portal shows one, or zenity, and a computer may have neither.
    #[cfg(any(target_os = "linux", test))]
    NoDialog,
}

/// A dialog that gives nothing sooner than this never opened: nobody closes one that fast.
#[cfg(any(target_os = "linux", test))]
const NO_DIALOG_WITHIN: Duration = Duration::from_millis(500);

/// Where a dialog asking for a path opens: `folder`, or the nearest folder above it that exists.
/// A Linux dialog does not open at all in one that does not, as the backup folder before the
/// first backup.
pub(crate) fn dialog_folder(folder: &Path) -> &Path {
    folder
        .ancestors()
        .find(|above| above.is_dir())
        .unwrap_or(folder)
}

/// What the user is told when no file dialog could open (Linux).
#[cfg(any(target_os = "linux", test))]
pub(crate) const NO_FILE_DIALOG: &str = "No file dialog could open on this computer. Install zenity, or your desktop's file dialog service (xdg-desktop-portal-gtk on most desktops), then try again.";

/// What a dialog gave: `chosen` after it was open for `took`.
#[cfg(any(target_os = "linux", test))]
fn picked(chosen: Option<PathBuf>, took: Duration) -> Picked {
    match chosen {
        Some(path) => Picked::Chosen(path),
        None if took < NO_DIALOG_WITHIN => Picked::NoDialog,
        None => Picked::Nothing,
    }
}

/// Opens a file or folder dialog with `dialog` and hands what it gave to `then`. On Linux the
/// dialog runs on a thread of its own, `then` there too, and the window is woken when it
/// closes: the desktop's dialog may stay open for minutes, and a window that draws nothing
/// meanwhile is offered to be force quit. A second dialog does not open while one is.
/// Elsewhere it runs at once, on the calling thread.
pub(crate) fn ask_path(
    ctx: &egui::Context,
    dialog: impl FnOnce() -> Option<PathBuf> + Send + 'static,
    then: impl FnOnce(Picked) + Send + 'static,
) {
    #[cfg(target_os = "linux")]
    {
        if FILE_DIALOG.swap(true, Ordering::AcqRel) {
            return;
        }
        let ctx = ctx.clone();
        thread::spawn(move || {
            let asked = Instant::now();
            let chosen = caught(dialog).ok().flatten();
            FILE_DIALOG.store(false, Ordering::Release);
            then(picked(chosen, asked.elapsed()));
            ctx.request_repaint();
        });
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = ctx;
        then(dialog().map_or(Picked::Nothing, Picked::Chosen));
    }
}

/// The shortest time between two counts of files passed on to the window.
const PROGRESS_GAP: Duration = Duration::from_millis(100);

/// Passes on at most one count of files every `PROGRESS_GAP`: a backup of small files can count
/// thousands a second, and each count would wake the window. The newest count held back goes
/// out before the next other message, so the window never sees them out of order.
#[derive(Default)]
struct Paced {
    sent: Option<Instant>,
    held: Option<Msg>,
    /// What the last count, when a step's, counted up to.
    step: Option<usize>,
}

impl Paced {
    /// The messages to send now for `m`, which came at `now`.
    fn pass(&mut self, m: Msg, now: Instant) -> Vec<Msg> {
        let (Msg::Progress { done, total, .. }
        | Msg::Checking { done, total, .. }
        | Msg::Step { done, total, .. }) = &m
        else {
            return self.held.take().into_iter().chain([m]).collect();
        };
        // A count with no total yet (0) is never the last.
        let last = *total > 0 && done >= total;
        // The first count of a step goes out at once: the next may be a minute away.
        let step = matches!(m, Msg::Step { .. }).then_some(*total);
        let new = step.is_some() && step != self.step;
        self.step = step;
        if !last && !new && self.sent.is_some_and(|t| now < t + PROGRESS_GAP) {
            self.held = Some(m);
            return Vec::new();
        }
        self.sent = Some(now);
        self.held = None;
        vec![m]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dialog_opens_in_the_nearest_folder_that_exists() {
        let home = tempfile::tempdir().unwrap();
        let backups = home.path().join("Documents/Phone backups");
        assert_eq!(dialog_folder(&backups), home.path());

        fs::create_dir_all(&backups).unwrap();
        assert_eq!(dialog_folder(&backups), backups);
    }

    /// The window with one phone plugged in by USB, whose backup folder is `root`, chosen to
    /// back itself up and last backed up by itself at `last` (0 for never).
    fn plugged(battery: Option<u8>, root: &Path, last: u64) -> App {
        let mut app = App::with(
            egui::Context::default(),
            prefs::Prefs::from_kv(|_| None, env::temp_dir()),
        );
        app.phones = Some(vec![Phone::Adb {
            serial: "R58M".into(),
            model: "Galaxy A14".into(),
            wifi: false,
            battery,
            level: battery,
            charging: Some(false),
            form: phone::Form::Phone,
        }]);
        app.auto.insert(root.to_path_buf(), last);
        app
    }

    fn adb_phone(serial: &str, model: &str) -> Phone {
        Phone::Adb {
            serial: serial.into(),
            model: model.into(),
            wifi: false,
            battery: None,
            level: None,
            charging: None,
            form: phone::Form::Phone,
        }
    }

    fn answer(
        look: Result<Option<auto::Look>, String>,
        sizes: Option<Result<Measured, String>>,
    ) -> Result<LookAnswer, String> {
        Ok(LookAnswer {
            look,
            missing: Vec::new(),
            sizes,
        })
    }

    fn look(root: &Path) -> auto::Look {
        auto::Look {
            root: root.to_path_buf(),
            pick: Pick::default(),
            room: estimate::Room::Unknown,
        }
    }

    fn by_itself(root: &Path) -> ByItself {
        ByItself {
            serial: "R58M".into(),
            model: "Galaxy A14".into(),
            look: look(root),
        }
    }

    fn now() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs())
    }

    /// A phone with a shared serial number and no Android ID, whose setting commands it records.
    struct AwakePhone {
        lines: std::sync::Mutex<Vec<String>>,
        value: std::sync::Mutex<Option<u8>>,
    }

    impl phone::Device for AwakePhone {
        fn serial(&self) -> &str {
            "adb-a"
        }
        fn id(&self) -> String {
            "0123456789ABCDEF".into()
        }
        fn android_id(&self) -> Option<String> {
            None
        }
        fn tag(&self) -> Result<Option<String>, String> {
            Ok(None)
        }
        fn put_tag(&self, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn shell(&self, line: &str) -> Result<String, String> {
            self.lines.lock().unwrap().push(line.into());
            let mut value = self.value.lock().unwrap();
            if let Some(rest) = line.strip_prefix("settings put global stay_on_while_plugged_in ") {
                *value = rest.parse().ok();
            } else if line == "settings delete global stay_on_while_plugged_in" {
                *value = None;
            } else if line == "settings get global stay_on_while_plugged_in" {
                return Ok(value.map_or("null".into(), |v| v.to_string()));
            }
            Ok(match line {
                "dumpsys battery" => "AC powered: false\n".into(),
                _ => String::new(),
            })
        }
        fn shell_to_end(&self, line: &str) -> Result<String, String> {
            self.shell(line)
        }
        fn pull(&self, _: &[&str], _: &Path) {}
        fn push(&self, _: &[PathBuf], _: &str) -> Result<(), String> {
            Err("not in this test".into())
        }
        fn install(&self, _: &[PathBuf]) -> Result<(), String> {
            Err("not in this test".into())
        }
        fn connected(&self) -> bool {
            true
        }
    }

    #[test]
    fn a_backup_asks_whose_folder_it_is_before_keeping_the_phone_awake() {
        let dest = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dest.path().join("Pixel_0123456789ABCDEF")).unwrap();
        let marks = tempfile::tempdir().unwrap();
        let phone = AwakePhone {
            lines: Vec::new().into(),
            value: Some(2).into(),
        };
        let asked = std::cell::Cell::new(false);
        let report = |m: Msg| {
            if matches!(m, Msg::AskFolder(_)) {
                asked.set(true);
            }
        };

        let r = back_up_phone(
            &phone,
            ("adb-a", "Pixel", &["Pixel"]),
            dest.path(),
            &Pick::default(),
            &[],
            marks.path(),
            &report,
        );

        assert!(r.is_err());
        assert!(asked.get());
        let lines = phone.lines.lock().unwrap();
        assert!(
            !lines.iter().any(|l| l.starts_with("settings")),
            "{lines:?}"
        );
    }

    /// Lets the job `id` finish on its worker and hands its end to `app`.
    fn wait_for_end(app: &mut App, id: u64) {
        let ended = loop {
            let ev = app
                .rx
                .recv_timeout(Duration::from_secs(30))
                .expect("the job ends");
            if matches!(&ev, Event::End(job, _) if *job == id) {
                break ev;
            }
        };
        app.on_event(ended);
    }

    #[test]
    fn a_phone_in_both_modes_with_only_contacts_ticked_starts() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let dest = file.path().join("backups");
        let root = dest.join("Galaxy A14_R58M");
        let mut app = plugged(None, &root, 0);
        app.phones.as_mut().unwrap().push(Phone::Mtp {
            name: "Pixel".into(),
            serial: None,
        });
        let pick = Pick {
            files: false,
            apps: false,
            data: true,
            kinds: [false; 5],
            personal: [true, false, false, false],
            ..Pick::default()
        };

        app.start_with(dest, pick);

        let started = app.running();
        if started {
            let id = app.job_id;
            wait_for_end(&mut app, id);
        }
        assert!(
            started,
            "the USB-debugging phone can save contacts even with File transfer connected"
        );
    }

    #[test]
    fn a_backup_that_saves_nothing_never_starts() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let dest = file.path().join("backups");
        let root = dest.join("Galaxy A14_R58M");
        for pick in [
            Pick {
                files: false,
                apps: false,
                data: false,
                ..Pick::default()
            },
            Pick {
                files: true,
                apps: false,
                data: false,
                kinds: [false; 5],
                ..Pick::default()
            },
        ] {
            let mut app = plugged(None, &root, 0);
            let before = app.job_id;

            app.start_with(dest.clone(), pick);

            let started = app.running();
            if started {
                let id = app.job_id;
                wait_for_end(&mut app, id);
            }
            assert!(!started, "nothing chosen starts no job");
            assert_eq!(app.job_id, before, "no job is numbered");
        }

        let mut app = plugged(None, &root, 0);
        app.phones = Some(vec![Phone::Mtp {
            name: "Pixel".into(),
            serial: None,
        }]);
        let before = app.job_id;
        let pick = Pick {
            files: false,
            apps: true,
            data: true,
            ..Pick::default()
        };

        app.start_with(dest, pick);

        let started = app.running();
        if started {
            let id = app.job_id;
            wait_for_end(&mut app, id);
        }
        assert!(
            !started,
            "File transfer mode saves no apps or personal data"
        );
        assert_eq!(app.job_id, before, "no job is numbered");
        assert_eq!(app.auto_said, None, "it was not a backup by itself");
    }

    #[test]
    fn a_backup_by_itself_that_saves_nothing_changes_nothing_and_says_why() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Galaxy A14_R58M");
        let history = root.join("history");
        for i in 1..=6 {
            let run = history.join(format!("r{i}"));
            fs::create_dir_all(&run).unwrap();
            fs::write(
                run.join("run.json"),
                format!(r#"{{"seq":{i},"started":{i},"finished":true}}"#),
            )
            .unwrap();
        }
        assert_eq!(library::runs(&root).len(), 6);
        let mut app = plugged(None, &root, 0);
        app.keep = 1;
        let plugged_at = app.job_id;
        let mut own = look(&root);
        own.pick = Pick {
            files: true,
            apps: false,
            data: false,
            kinds: [false; 5],
            ..Pick::default()
        };

        app.back_up_by_itself("R58M", "Galaxy A14", None, &own);

        let started = app.running();
        if started {
            let id = app.job_id;
            wait_for_end(&mut app, id);
        }
        assert!(!started, "nothing starts");
        assert_eq!(app.job_id, plugged_at, "no job is numbered");
        assert_eq!(app.auto[&root], 0, "not counted as today's backup");
        assert!(app.auto_tries.is_empty(), "no try is used");
        assert!(app.auto_running.is_none());
        assert_eq!(library::runs(&root).len(), 6, "no older version is removed");
        let said = app.auto_said.as_deref().unwrap_or_default();
        assert!(
            said.to_lowercase().contains("nothing") && said.contains("ticked"),
            "{said}"
        );
    }

    #[test]
    fn a_folder_tries_at_most_three_backups_by_itself_a_day() {
        // A folder that cannot be made: each backup by itself fails at once, with no phone
        // touched.
        let file = tempfile::NamedTempFile::new().unwrap();
        let root = file.path().join("backups").join("Galaxy A14_R58M");
        let mut app = plugged(None, &root, 0);

        for _ in 0..3 {
            app.back_up_by_itself("R58M", "Galaxy A14", None, &look(&root));
            assert!(
                app.running(),
                "each of the first three plug-ins starts a backup"
            );
            let id = app.job_id;
            wait_for_end(&mut app, id);
        }
        app.back_up_by_itself("R58M", "Galaxy A14", None, &look(&root));
        let started = app.running();
        if started {
            let id = app.job_id;
            wait_for_end(&mut app, id);
        }
        assert!(!started, "the fourth plug-in starts nothing");
        let said = app.auto_said.as_deref().unwrap_or_default();
        assert!(
            said.contains("tried 3 times today and none finished"),
            "{said}"
        );

        // Tries of an earlier day do not hold a backup back.
        app.auto_tries.insert(root.clone(), (now() - 2 * 86_400, 3));
        app.back_up_by_itself("R58M", "Galaxy A14", None, &look(&root));
        assert!(app.running(), "a new day starts a backup again");
        let id = app.job_id;
        wait_for_end(&mut app, id);
    }

    #[test]
    fn a_phone_plugged_in_during_another_job_says_it_waited() {
        let root = env::temp_dir().join("Galaxy A14_R58M");
        let mut app = plugged(None, &root, 0);
        app.busy.store(true, Ordering::Relaxed);

        app.back_up_by_itself("R58M", "Galaxy A14", None, &look(&root));

        let said = app.auto_said.as_deref().unwrap_or_default();
        assert!(
            said.starts_with("Galaxy A14 was plugged in during another job"),
            "{said}"
        );
        assert_eq!(
            app.auto[&root], 0,
            "a skipped backup is not counted as done"
        );
    }

    #[test]
    fn a_phone_already_there_when_the_app_opens_is_looked_at_as_if_plugged_in() {
        let root = env::temp_dir().join("Galaxy A14_R58M");
        let mut app = plugged(None, &root, 0);
        let phones = app.phones.take().unwrap();
        let asked = app.sizes_asked;

        app.on_msg(Msg::Phones(phones));

        assert_eq!(app.there_at_open, ["R58M"]);
        assert!(app.sizes_asked > asked, "its look has begun");
    }

    #[test]
    fn opening_the_app_again_after_todays_backup_says_nothing() {
        let root = env::temp_dir().join("Galaxy A14_R58M");
        let mut app = plugged(None, &root, now());
        app.there_at_open = vec!["R58M".into()];

        app.back_up_by_itself("R58M", "Galaxy A14", None, &look(&root));

        assert_eq!(app.auto_said, None);
        assert!(!app.running());
    }

    #[test]
    fn a_backup_by_hand_started_after_the_plug_in_is_not_started_again_by_the_look() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let root = file.path().join("backups").join("Galaxy A14_R58M");
        let folder = file.path().join("backups");
        for state in ["running", "ended", "stopped"] {
            let mut app = plugged(None, &root, 0);
            let plugged_at = app.job_id;
            let (reading, _) = app.begin_sizes_reading("R58M");
            app.start_with(folder.clone(), Pick::default());
            let backup = app.job_id;
            assert!(backup > plugged_at, "{state}: the backup by hand starts");
            match state {
                "running" => {}
                "ended" => wait_for_end(&mut app, backup),
                "stopped" => {
                    app.cancel.stop();
                    wait_for_end(&mut app, backup);
                }
                _ => unreachable!(),
            }

            app.looked(
                "R58M",
                "Galaxy A14",
                None,
                plugged_at,
                reading,
                answer(Ok(Some(look(&root))), None),
            );

            assert_eq!(app.auto_said, None, "{state}: nothing is said");
            assert_eq!(app.job_id, backup, "{state}: no second backup starts");
            assert!(app.auto_tries.is_empty(), "{state}: no try is counted");
            assert_eq!(
                app.running(),
                state == "running",
                "{state}: only the backup by hand"
            );
            if app.running() {
                wait_for_end(&mut app, backup);
            }
        }
    }

    #[test]
    fn another_job_running_when_the_look_returns_still_says_it_waited() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let root = file.path().join("backups").join("Galaxy A14_R58M");
        let mut app = plugged(None, &root, 0);
        let plugged_at = app.job_id;
        let (reading, _) = app.begin_sizes_reading("R58M");
        assert!(app.begin(Job::Verify));

        app.looked(
            "R58M",
            "Galaxy A14",
            None,
            plugged_at,
            reading,
            answer(Ok(Some(look(&root))), None),
        );

        let said = app.auto_said.as_deref().unwrap_or_default();
        assert!(
            said.starts_with("Galaxy A14 was plugged in during another job"),
            "{said}"
        );
        assert_eq!(
            app.auto[&root], 0,
            "a skipped backup is not counted as done"
        );
        assert!(
            app.auto_tries.is_empty(),
            "no try is counted while another job runs"
        );
        app.busy.store(false, Ordering::Relaxed);

        // Another job that started and ended meanwhile changes nothing.
        let mut app = plugged(None, &root, 0);
        let plugged_at = app.job_id;
        let (reading, _) = app.begin_sizes_reading("R58M");
        assert!(app.begin(Job::Verify));
        app.busy.store(false, Ordering::Relaxed);

        app.looked(
            "R58M",
            "Galaxy A14",
            None,
            plugged_at,
            reading,
            answer(Ok(Some(look(&root))), None),
        );

        assert!(
            app.running(),
            "a job that came and went does not stop the backup"
        );
        let backup = app.job_id;
        assert!(backup > plugged_at);
        wait_for_end(&mut app, backup);
    }

    #[test]
    fn a_look_with_no_job_meanwhile_starts_the_backup_by_itself() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let root = file.path().join("backups").join("Galaxy A14_R58M");
        let mut app = plugged(None, &root, 0);
        let plugged_at = app.job_id;
        let (reading, _) = app.begin_sizes_reading("R58M");
        let sizes = Measured {
            files: Some(vec![("DCIM/a.jpg".to_string(), 10)].into()),
            apps: 5,
        };

        app.looked(
            "R58M",
            "Galaxy A14",
            None,
            plugged_at,
            reading,
            answer(Ok(Some(look(&root))), Some(Ok(sizes.clone()))),
        );

        assert!(app.running(), "the look starts the backup");
        assert_eq!(app.backup_id, app.job_id);
        assert_eq!(app.sizes, Some(("R58M".into(), Some(sizes))));
        assert!(app.job_id > plugged_at);
        let backup = app.job_id;
        wait_for_end(&mut app, backup);
    }

    #[test]
    fn a_phone_that_backed_itself_up_today_waits_for_tomorrow() {
        let root = env::temp_dir().join("Galaxy A14_R58M");
        let mut app = plugged(None, &root, now());

        app.back_up_by_itself("R58M", "Galaxy A14", None, &look(&root));

        assert!(!app.running());
        let said = app.auto_said.as_deref().unwrap_or_default();
        assert!(said.contains("already backed up by itself today"), "{said}");
    }

    #[test]
    fn a_backup_by_itself_that_ends_with_an_error_is_not_counted() {
        // A folder that cannot be made: the backup started by itself fails at once, with no
        // phone touched.
        let file = tempfile::NamedTempFile::new().unwrap();
        let root = file.path().join("backups").join("Galaxy A14_R58M");
        let mut app = plugged(None, &root, 0);

        app.back_up_by_itself("R58M", "Galaxy A14", None, &look(&root));
        let id = app.job_id;
        wait_for_end(&mut app, id);

        assert!(!app.running());
        assert!(app.auto_running.is_none());
        assert_eq!(
            app.auto[&root], 0,
            "a backup by itself that failed is not counted as done"
        );
        app.back_up_by_itself("R58M", "Galaxy A14", Some(8), &look(&root));
        let said = app.auto_said.as_deref().unwrap_or_default();
        assert!(
            !said.contains("already backed up by itself today"),
            "{said}"
        );
    }

    /// A window with a backup by itself of `root` running since ten seconds ago, and a clean
    /// summary to end it with.
    fn running_by_itself(root: &Path) -> (App, u64, Summary) {
        let mut app = plugged(None, root, 0);
        let started = now() - 10;
        assert!(app.begin(Job::Backup));
        app.auto_running = Some((by_itself(root), started));
        (app, started, summary("Galaxy A14"))
    }

    #[test]
    fn a_backup_by_itself_that_saved_a_summary_is_counted() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("backups").join("Galaxy A14_R58M");
        let (mut app, started, mut done) = running_by_itself(&root);
        done.root = root.clone();
        done.errors
            .push("files/DCIM/a.jpg could not be read.".into());
        done.problems.push("A list could not be saved.".into());

        app.on_event(Event::End(app.job_id, End::Backup(vec![done], Vec::new())));

        assert_eq!(app.auto[&root], started);
        assert!(app.auto_running.is_none());
    }

    #[test]
    fn a_backup_by_itself_counts_no_summary_of_another_folder() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("backups").join("Galaxy A14_R58M");
        let other = dir.path().join("backups").join("Pixel 8_X1");
        let (mut app, _, mut done) = running_by_itself(&root);
        done.root = other;

        app.on_event(Event::End(app.job_id, End::Backup(vec![done], Vec::new())));

        assert_eq!(app.auto[&root], 0);
        assert!(app.auto_running.is_none());
    }

    #[test]
    fn a_backup_by_itself_with_an_unsaved_report_is_not_counted() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("backups").join("Galaxy A14_R58M");
        let (mut app, _, mut done) = running_by_itself(&root);
        done.root = root.clone();
        done.report_saved = false;

        app.on_event(Event::End(app.job_id, End::Backup(vec![done], Vec::new())));

        assert_eq!(app.auto[&root], 0);
        assert!(app.auto_running.is_none());
    }

    #[test]
    fn a_backup_started_by_hand_after_one_by_itself_writes_nothing() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let root = file.path().join("backups").join("Galaxy A14_R58M");
        let mut app = plugged(None, &root, 0);
        app.auto_running = Some((by_itself(&root), now() - 10));

        app.start_with(file.path().join("backups"), Pick::default());

        assert!(app.auto_running.is_none());
        let id = app.job_id;
        wait_for_end(&mut app, id);
        assert_eq!(app.auto[&root], 0);
        let mut done = summary("Galaxy A14");
        done.root = root.clone();
        app.on_event(Event::End(id, End::Backup(vec![done], Vec::new())));
        assert_eq!(app.auto[&root], 0);
    }

    #[test]
    fn a_folder_no_longer_chosen_is_not_counted_by_itself() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Galaxy A14_R58M");
        let mut app = app();
        assert!(app.begin(Job::Backup));
        app.auto_running = Some((by_itself(&root), now() - 10));
        let mut done = summary("Galaxy A14");
        done.root = root.clone();

        app.on_event(Event::End(app.job_id, End::Backup(vec![done], Vec::new())));

        assert!(!app.auto.contains_key(&root));
        assert!(app.auto_running.is_none());
    }

    #[test]
    fn a_phone_low_on_battery_waits() {
        let root = env::temp_dir().join("Galaxy A14_R58M");
        let mut app = plugged(Some(8), &root, 0);

        app.back_up_by_itself("R58M", "Galaxy A14", Some(8), &look(&root));

        assert!(!app.running());
        let said = app.auto_said.as_deref().unwrap_or_default();
        assert!(said.contains("battery is at 8%"), "{said}");
    }

    #[test]
    fn a_folder_not_chosen_or_a_phone_unplugged_meanwhile_does_nothing() {
        let root = env::temp_dir().join("Galaxy A14_R58M");
        let other = env::temp_dir().join("Pixel 8_X1");
        let mut app = plugged(Some(8), &root, 0);

        app.back_up_by_itself("R58M", "Galaxy A14", Some(8), &look(&other));
        app.back_up_by_itself("X1", "Pixel 8", Some(8), &look(&root));

        assert!(!app.running());
        assert_eq!(app.auto_said, None);
    }

    #[test]
    fn a_backup_by_itself_unlocked_runs_with_its_own_folder_and_choices() {
        // A folder that cannot be made: each backup fails at once, with no phone touched.
        let file = tempfile::NamedTempFile::new().unwrap();
        let backups = file.path().join("backups");
        let root = backups.join("Galaxy A14_R58M");
        let mut app = plugged(None, &root, 0);
        let mut own = look(&root);
        own.pick.apps = false;
        own.pick.data = false;
        app.dest = backups;
        app.pick.apps = true;
        app.pick.data = true;
        app.auto_picks.insert(root.clone(), own.pick.clone());
        app.back_up_by_itself("R58M", "Galaxy A14", None, &own);
        let id = app.job_id;
        assert!(app.running(), "the backup by itself starts");
        let picks_before = app.auto_picks.clone();

        app.on_msg(Msg::Locked(root.clone()));
        wait_for_end(&mut app, id);
        let Some(Ask::Unlock(path, _, _, rerun, ..)) = app.ask.take() else {
            panic!("the locked backup asks for its password");
        };
        assert_eq!(path, root);
        assert!(
            matches!(
                &rerun,
                Some(Rerun::ByItself(by))
                    if by.serial == "R58M" && by.model == "Galaxy A14" && by.look == own
            ),
            "the question carries the backup by itself"
        );
        // The page's own Start would use this folder and choices if it ran instead.
        app.held = Some((
            "R58M".into(),
            app.dest.clone(),
            Some(Ok(Some((
                root.clone(),
                Some(Some(Arc::default())),
                Some(Some(0)),
            )))),
        ));
        assert_eq!(app.auto_folder(), Some(root.clone()));

        app.unlocked(rerun);
        assert!(app.running(), "the backup by itself starts again");
        assert_eq!(
            app.auto_picks, picks_before,
            "the phone keeps its own choices"
        );
        assert_eq!(app.auto_picks[&root], own.pick);
        let Some((by, _)) = &app.auto_running else {
            panic!("the backup by itself is marked running");
        };
        assert_eq!(by.serial, "R58M");
        assert_eq!(by.model, "Galaxy A14");
        assert_eq!(by.look, own, "it backs up into its own folder");

        let id = app.job_id;
        let mut done = summary("Galaxy A14");
        done.root = root.clone();
        app.on_event(Event::End(id, End::Backup(vec![done], Vec::new())));
        assert_ne!(app.auto[&root], 0, "the backup day is written");
        wait_for_end(&mut app, id);

        // A different folder chosen on the page is not where it backs up.
        let mut app = plugged(None, &root, 0);
        app.dest = file.path().join("elsewhere");
        app.pick.apps = true;
        app.pick.data = true;
        app.back_up_by_itself("R58M", "Galaxy A14", None, &own);
        let id = app.job_id;
        app.on_msg(Msg::Locked(root.clone()));
        wait_for_end(&mut app, id);
        let Some(Ask::Unlock(_, _, _, rerun, ..)) = app.ask.take() else {
            panic!("the locked backup asks for its password");
        };
        app.unlocked(rerun);
        let Some((by, _)) = &app.auto_running else {
            panic!("the backup by itself is marked running");
        };
        assert_eq!(
            by.look.root, root,
            "it does not back up into the page's folder"
        );
        assert_eq!(by.look.pick, own.pick, "nor with the page's choices");
        let id = app.job_id;
        wait_for_end(&mut app, id);
    }

    #[test]
    fn an_unlocked_backup_by_itself_waits_for_another_job_to_end() {
        // A folder that cannot be made: the backup fails at once, with no phone touched.
        let file = tempfile::NamedTempFile::new().unwrap();
        let root = file.path().join("backups").join("Galaxy A14_R58M");
        let mut app = plugged(None, &root, 0);
        let own = look(&root);
        let by = ByItself {
            serial: "R58M".into(),
            model: "Galaxy A14".into(),
            look: own.clone(),
        };
        app.auto_tries.insert(root.clone(), (now(), 3));
        app.job_id = 1;
        app.job = Job::Restore;
        app.busy.store(true, Ordering::Relaxed);

        app.unlocked(Some(Rerun::ByItself(Box::new(by))));
        // One that already waits is not replaced.
        app.unlocked(Some(Rerun::Job(Job::Backup)));

        assert_eq!(app.job_id, 1, "nothing starts while another job runs");
        assert!(
            app.auto_running.is_none(),
            "the backup by itself is not marked running yet"
        );
        assert_eq!(
            app.auto_said, None,
            "the backup by itself waits without a word"
        );
        assert_eq!(
            app.auto_tries.get(&root),
            None,
            "the used-up tries are forgotten when the password is typed"
        );
        app.on_event(Event::End(
            1,
            End::Msg(Msg::Restored(Ok(("R58M".into(), 0)))),
        ));
        assert!(
            app.running(),
            "the backup by itself starts when the job ends"
        );
        let Some((by, _)) = &app.auto_running else {
            panic!("the backup by itself is marked running");
        };
        assert_eq!(by.serial, "R58M");
        assert_eq!(by.model, "Galaxy A14");
        assert_eq!(by.look, own, "it backs up with its own folder and choices");
        assert_eq!(app.auto_tries[&root].1, 1, "a fresh try is counted");
        let id = app.job_id;
        wait_for_end(&mut app, id);

        // A waiting backup by hand is not replaced by a backup by itself.
        let mut app = plugged(None, &root, 0);
        app.dest = file.path().join("backups");
        let by = ByItself {
            serial: "R58M".into(),
            model: "Galaxy A14".into(),
            look: own.clone(),
        };
        app.job_id = 1;
        app.job = Job::Restore;
        app.busy.store(true, Ordering::Relaxed);
        app.unlocked(Some(Rerun::Job(Job::Backup)));
        app.unlocked(Some(Rerun::ByItself(Box::new(by))));
        app.on_event(Event::End(
            1,
            End::Msg(Msg::Restored(Ok(("R58M".into(), 0)))),
        ));
        assert!(app.running(), "the waiting backup by hand starts");
        assert!(
            app.auto_running.is_none(),
            "the waiting backup by hand was not replaced by a backup by itself"
        );
        let id = app.job_id;
        wait_for_end(&mut app, id);

        // Stop drops a waiting backup: the job's end starts nothing, and the tries stay gone.
        let mut app = plugged(None, &root, 0);
        app.auto_tries.insert(root.clone(), (now(), 3));
        app.job_id = 1;
        app.job = Job::Restore;
        app.busy.store(true, Ordering::Relaxed);
        app.unlocked(Some(Rerun::ByItself(Box::new(ByItself {
            serial: "R58M".into(),
            model: "Galaxy A14".into(),
            look: own.clone(),
        }))));
        app.again = None;
        app.on_event(Event::End(
            1,
            End::Msg(Msg::Restored(Ok(("R58M".into(), 0)))),
        ));
        assert!(!app.running(), "Stop drops the waiting backup");
        assert!(app.auto_running.is_none());
        assert_eq!(
            app.auto_tries.get(&root),
            None,
            "the tries stay forgotten after Stop"
        );
    }

    #[test]
    fn a_backup_by_itself_takes_over_a_question_that_runs_no_backup() {
        let root = env::temp_dir().join("Galaxy A14_R58M");
        let own = look(&root);
        let by = ByItself {
            serial: "R58M".into(),
            model: "Galaxy A14".into(),
            look: own.clone(),
        };

        // An open question that runs nothing takes over the backup by itself.
        for rerun in [None, Some(Rerun::Job(Job::Restore))] {
            let mut app = plugged(None, &root, 0);
            app.auto_running = Some((by.clone(), now()));
            app.ask = Some(Ask::unlock(root.clone(), rerun));
            app.on_msg(Msg::Locked(root.clone()));
            assert!(app.asks_waiting.is_empty(), "no second question is added");
            assert!(matches!(
                &app.ask,
                Some(Ask::Unlock(path, _, _, Some(Rerun::ByItself(by)), ..))
                    if *path == root && by.look == own
            ));
        }

        // A question waiting behind another dialog takes over the backup by itself too.
        let mut app = plugged(None, &root, 0);
        app.auto_running = Some((by.clone(), now()));
        app.ask = Some(Ask::Note("A title".into(), "A note".into()));
        app.asks_waiting.push(Ask::unlock(root.clone(), None));
        app.on_msg(Msg::Locked(root.clone()));
        assert!(matches!(
            &app.asks_waiting[..],
            [Ask::Unlock(path, _, _, Some(Rerun::ByItself(by)), ..)]
                if *path == root && by.look == own
        ));

        // If any question for the folder runs a backup, none of them changes.
        let mut app = plugged(None, &root, 0);
        app.auto_running = Some((by.clone(), now()));
        app.ask = Some(Ask::unlock(root.clone(), None));
        app.asks_waiting
            .push(Ask::unlock(root.clone(), Some(Rerun::Job(Job::Backup))));
        app.on_msg(Msg::Locked(root.clone()));
        assert!(matches!(
            &app.ask,
            Some(Ask::Unlock(path, _, _, None, ..)) if *path == root
        ));
        assert!(matches!(
            &app.asks_waiting[..],
            [Ask::Unlock(path, _, _, Some(Rerun::Job(Job::Backup)), ..)] if *path == root
        ));

        // With two questions that run nothing, only the first takes the backup over.
        let mut app = plugged(None, &root, 0);
        app.auto_running = Some((by.clone(), now()));
        app.ask = Some(Ask::unlock(root.clone(), None));
        app.asks_waiting.push(Ask::unlock(root.clone(), None));
        app.on_msg(Msg::Locked(root.clone()));
        assert!(matches!(
            &app.ask,
            Some(Ask::Unlock(path, _, _, Some(Rerun::ByItself(by)), ..))
                if *path == root && by.look == own
        ));
        assert!(matches!(
            &app.asks_waiting[..],
            [Ask::Unlock(path, _, _, None, ..)] if *path == root
        ));

        // A question that already runs a backup stays as it is.
        let old = look(&root.join("old"));
        for (rerun, expect_by_itself) in [
            (Rerun::Job(Job::Backup), false),
            (
                Rerun::ByItself(Box::new(ByItself {
                    serial: "OLD".into(),
                    model: "Old phone".into(),
                    look: old.clone(),
                })),
                true,
            ),
        ] {
            let mut app = plugged(None, &root, 0);
            app.auto_running = Some((by.clone(), now()));
            app.ask = Some(Ask::unlock(root.clone(), Some(rerun)));
            app.on_msg(Msg::Locked(root.clone()));
            assert!(app.asks_waiting.is_empty(), "no second question is added");
            let Some(Ask::Unlock(_, _, _, Some(rerun), ..)) = &app.ask else {
                panic!("the question stays open");
            };
            match rerun {
                Rerun::Job(Job::Backup) => assert!(
                    !expect_by_itself,
                    "the question keeps exactly the variant it started with"
                ),
                Rerun::ByItself(by) => assert!(
                    expect_by_itself && by.serial == "OLD" && by.look == old,
                    "the question keeps exactly the variant it started with"
                ),
                Rerun::Job(_) | Rerun::Backup(_) | Rerun::Transfer(_) | Rerun::Finish(_) => {
                    panic!("the question keeps exactly the variant it started with")
                }
            }
        }
    }

    #[test]
    fn an_unlocked_backup_by_itself_does_not_start_without_that_one_phone() {
        // A folder that cannot be made: the backup fails at once, with no phone touched.
        let file = tempfile::NamedTempFile::new().unwrap();
        let root = file.path().join("backups").join("Galaxy A14_R58M");
        let mut app = plugged(None, &root, 0);
        let own = look(&root);
        app.back_up_by_itself("R58M", "Galaxy A14", None, &own);
        let id = app.job_id;
        app.on_msg(Msg::Locked(root.clone()));
        wait_for_end(&mut app, id);
        let Some(Ask::Unlock(_, _, _, rerun, ..)) = app.ask.take() else {
            panic!("the locked backup asks for its password");
        };
        assert!(
            matches!(&rerun, Some(Rerun::ByItself(by)) if by.serial == "R58M"),
            "the question carries the backup by itself"
        );
        let first = app.phones.as_ref().unwrap()[0].clone();
        let other = Phone::Adb {
            serial: "X1".into(),
            model: "Pixel 8".into(),
            wifi: false,
            battery: None,
            level: None,
            charging: None,
            form: phone::Form::Phone,
        };

        for (why, phones) in [
            ("the phone is gone", Vec::new()),
            ("another phone is the only one", vec![other.clone()]),
            ("a second phone is connected", vec![first, other]),
        ] {
            app.phones = Some(phones);
            app.unlocked(rerun.clone());
            assert!(!app.running(), "{why}: nothing starts");
            assert!(
                app.auto_running.is_none(),
                "{why}: no backup by itself is marked running"
            );
            assert_eq!(app.auto[&root], 0, "{why}: no backup is counted as done");
        }
    }

    #[test]
    fn a_backup_by_itself_asks_once_for_a_locked_folder() {
        // A folder that cannot be made: each backup fails at once, with no phone touched.
        let file = tempfile::NamedTempFile::new().unwrap();
        let root = file.path().join("backups").join("Galaxy A14_R58M");

        // A second plug-in while the question is open adds no second question.
        let mut app = plugged(None, &root, 0);
        app.back_up_by_itself("R58M", "Galaxy A14", None, &look(&root));
        let id = app.job_id;
        app.on_msg(Msg::Locked(root.clone()));
        assert!(matches!(
            &app.ask,
            Some(Ask::Unlock(path, _, _, Some(Rerun::ByItself(_)), ..)) if *path == root
        ));
        wait_for_end(&mut app, id);
        app.back_up_by_itself("R58M", "Galaxy A14", None, &look(&root));
        let id = app.job_id;
        app.on_msg(Msg::Locked(root.clone()));
        assert!(
            app.asks_waiting.is_empty(),
            "a second plug-in while the question is open adds no second question"
        );
        assert!(matches!(
            &app.ask,
            Some(Ask::Unlock(path, _, _, Some(Rerun::ByItself(_)), ..)) if *path == root
        ));
        wait_for_end(&mut app, id);

        // A second plug-in while the question waits behind another dialog adds none either.
        let mut app = plugged(None, &root, 0);
        app.back_up_by_itself("R58M", "Galaxy A14", None, &look(&root));
        let id = app.job_id;
        app.ask = Some(Ask::Note("A title".into(), "A note".into()));
        app.on_msg(Msg::Locked(root.clone()));
        wait_for_end(&mut app, id);
        app.back_up_by_itself("R58M", "Galaxy A14", None, &look(&root));
        let id = app.job_id;
        app.on_msg(Msg::Locked(root.clone()));
        assert!(matches!(
            &app.asks_waiting[..],
            [Ask::Unlock(path, _, _, Some(Rerun::ByItself(_)), ..)] if *path == root
        ));
        wait_for_end(&mut app, id);

        // A backup by hand that finds the folder locked still asks as today.
        let mut app = plugged(None, &root, 0);
        app.job = Job::Backup;
        app.ask = Some(Ask::unlock(root.clone(), None));
        app.on_msg(Msg::Locked(root.clone()));
        assert!(matches!(
            &app.asks_waiting[..],
            [Ask::Unlock(path, _, _, Some(Rerun::Job(Job::Backup)), ..)] if *path == root
        ));
    }

    #[test]
    fn three_used_up_tries_do_not_hold_back_an_unlocked_backup_by_itself() {
        // A folder that cannot be made: each backup fails at once, with no phone touched.
        let file = tempfile::NamedTempFile::new().unwrap();
        let root = file.path().join("backups").join("Galaxy A14_R58M");
        let mut app = plugged(None, &root, 0);
        let own = look(&root);
        app.back_up_by_itself("R58M", "Galaxy A14", None, &own);
        let id = app.job_id;
        app.on_msg(Msg::Locked(root.clone()));
        wait_for_end(&mut app, id);
        let Some(Ask::Unlock(_, _, _, rerun, ..)) = app.ask.take() else {
            panic!("the locked backup asks for its password");
        };
        app.auto_tries.insert(root.clone(), (now(), 3));

        app.unlocked(rerun);

        assert!(
            app.running(),
            "the typed password starts the backup despite the used-up tries"
        );
        let Some((by, _)) = &app.auto_running else {
            panic!("the backup by itself is marked running");
        };
        assert_eq!(by.look, own);
        assert_eq!(app.auto_tries[&root].1, 1, "a fresh try is counted");
        let id = app.job_id;
        wait_for_end(&mut app, id);
    }

    #[test]
    fn a_second_phone_plugged_in_meanwhile_stops_a_backup_by_itself() {
        // A folder that cannot be made: when a backup starts it fails at once, with no phone
        // touched.
        let file = tempfile::NamedTempFile::new().unwrap();
        let root = file.path().join("backups").join("Galaxy A14_R58M");
        let pixel = Phone::Adb {
            serial: "X1".into(),
            model: "Pixel 8".into(),
            wifi: false,
            battery: Some(8),
            level: Some(8),
            charging: Some(false),
            form: phone::Form::Phone,
        };

        // A second phone before or after the chosen phone stops the backup.
        let mut app = plugged(None, &root, 0);
        for at in [0, 1] {
            app.phones.as_mut().unwrap().insert(at, pixel.clone());
            app.back_up_by_itself("R58M", "Galaxy A14", None, &look(&root));
            let started = app.running();
            if started {
                let id = app.job_id;
                wait_for_end(&mut app, id);
            }
            assert!(!started, "a second phone stops the backup");
            assert_eq!(app.auto[&root], 0, "nothing was counted");
            assert!(app.auto_tries.is_empty(), "no try was counted");
            app.phones.as_mut().unwrap().remove(at);
        }

        // With the second phone gone again, the backup starts.
        app.back_up_by_itself("R58M", "Galaxy A14", None, &look(&root));
        assert!(app.running(), "the one phone backs up by itself");
        let id = app.job_id;
        wait_for_end(&mut app, id);
    }

    #[test]
    fn unplugging_the_phone_clears_what_its_plug_in_said() {
        let root = env::temp_dir().join("Galaxy A14_R58M");
        let mut app = plugged(None, &root, 0);
        app.auto_said = Some("Galaxy A14 already backed up by itself today.".into());

        app.on_msg(Msg::Phones(Vec::new()));

        assert_eq!(app.auto_said, None);
    }

    #[test]
    fn a_look_that_found_no_folder_says_which_is_not_there_or_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Backups").join("Galaxy A14_R58M");
        let mut app = plugged(None, &root, 0);
        let plugged_at = app.job_id;
        let (reading, _) = app.begin_sizes_reading("R58M");
        let tab = app.tab;
        let missing = vec![root.clone()];

        app.looked(
            "R58M",
            "Galaxy A14",
            None,
            plugged_at,
            reading,
            Ok(LookAnswer {
                look: Ok(None),
                missing: missing.clone(),
                sizes: None,
            }),
        );

        assert_eq!(
            app.auto_said,
            Some(auto::Wait::NotThere(missing).words("Galaxy A14"))
        );
        assert!(!app.running());
        assert_eq!(app.job_id, plugged_at);
        assert_eq!(app.auto[&root], 0);
        assert!(app.auto_tries.is_empty());
        assert!(app.tab == tab, "the tab stays");

        // With no missing folder nothing is said: the phone was never chosen.
        let mut app = plugged(None, &root, 0);
        let plugged_at = app.job_id;
        let (reading, _) = app.begin_sizes_reading("R58M");
        app.looked(
            "R58M",
            "Galaxy A14",
            None,
            plugged_at,
            reading,
            Ok(LookAnswer {
                look: Ok(None),
                missing: Vec::new(),
                sizes: None,
            }),
        );
        assert_eq!(app.auto_said, None);
        assert!(!app.running());
        assert_eq!(app.job_id, plugged_at);
        assert_eq!(app.auto[&root], 0);
        assert!(app.auto_tries.is_empty());
    }

    #[test]
    fn a_look_that_could_not_tell_says_so_for_an_error_or_a_crash() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Backups").join("Galaxy A14_R58M");
        let why = "The folder could not be read, then press Try again.";
        let crashed = "Stopped because of an internal error (boom). Please report it.";
        let cases = [
            (
                Ok(LookAnswer {
                    look: Err(why.into()),
                    missing: Vec::new(),
                    sizes: None,
                }),
                why,
            ),
            (Err(crashed.into()), crashed),
        ];
        for (r, why) in cases {
            let mut app = plugged(None, &root, 0);
            let plugged_at = app.job_id;
            let (reading, _) = app.begin_sizes_reading("R58M");
            let tab = app.tab;

            app.looked("R58M", "Galaxy A14", None, plugged_at, reading, r);

            assert_eq!(
                app.auto_said,
                Some(auto::Wait::NotRead(why.into()).words("Galaxy A14"))
            );
            assert!(!app.running());
            assert_eq!(app.job_id, plugged_at);
            assert_eq!(app.auto[&root], 0);
            assert!(app.auto_tries.is_empty());
            assert!(app.tab == tab, "the tab stays");
        }
    }

    #[test]
    fn a_look_says_nothing_when_its_phone_is_gone_or_another_phone_is_the_only_one() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("backups").join("Galaxy A14_R58M");
        let why = "The folder could not be read, then press Try again.";
        let missing = vec![root.clone()];
        let cases = || -> Vec<Result<LookAnswer, String>> {
            vec![
                Ok(LookAnswer {
                    look: Ok(None),
                    missing: missing.clone(),
                    sizes: None,
                }),
                Ok(LookAnswer {
                    look: Err(why.into()),
                    missing: Vec::new(),
                    sizes: None,
                }),
                Err("Stopped because of an internal error (boom). Please report it.".into()),
            ]
        };
        for phones in [Vec::new(), vec![adb_phone("X1", "Pixel 8")]] {
            for r in cases() {
                let mut app = plugged(None, &root, 0);
                app.phones = Some(phones.clone());
                let plugged_at = app.job_id;
                let (reading, _) = app.begin_sizes_reading("R58M");
                let tab = app.tab;

                app.looked("R58M", "Galaxy A14", None, plugged_at, reading, r);

                assert_eq!(app.auto_said, None);
                assert!(!app.running());
                assert_eq!(app.job_id, plugged_at);
                assert_eq!(app.auto[&root], 0);
                assert!(app.auto_tries.is_empty());
                assert!(app.tab == tab, "the tab stays");
            }
        }
    }

    #[test]
    fn a_look_that_found_no_folder_keeps_the_words_about_more_than_one_phone() {
        let root = env::temp_dir().join("Galaxy A14_R58M");
        let not_there = LookAnswer {
            look: Ok(None),
            missing: vec![root.clone()],
            sizes: None,
        };
        for r in [Ok(not_there), Err("The folder could not be read.".into())] {
            let mut app = plugged(None, &root, 0);
            let plugged_at = app.job_id;
            let (reading, _) = app.begin_sizes_reading("R58M");
            app.phones
                .as_mut()
                .unwrap()
                .push(adb_phone("X1", "Pixel 8"));
            app.plugged_in(&["X1".into()]);

            app.looked("R58M", "Galaxy A14", None, plugged_at, reading, r);

            assert_eq!(app.auto_said, Some(auto::Wait::MorePhones.words("")));
            assert!(!app.running());
        }
    }

    #[test]
    fn an_older_look_says_and_starts_nothing_but_the_newest_still_works() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let root = file.path().join("backups").join("Galaxy A14_R58M");
        let why = "The folder could not be read, then press Try again.";
        let cases = || -> Vec<Result<LookAnswer, String>> {
            vec![
                Ok(LookAnswer {
                    look: Err(why.into()),
                    missing: Vec::new(),
                    sizes: None,
                }),
                Ok(LookAnswer {
                    look: Ok(None),
                    missing: vec![root.clone()],
                    sizes: None,
                }),
                answer(Ok(Some(look(&root))), None),
            ]
        };
        for older in cases() {
            let mut app = plugged(None, &root, 0);
            let plugged_at = app.job_id;
            let (old_reading, _) = app.begin_sizes_reading("R58M");
            let (new_reading, _) = app.begin_sizes_reading("R58M");
            let tab = app.tab;

            app.looked("R58M", "Galaxy A14", None, plugged_at, old_reading, older);

            assert_eq!(app.auto_said, None, "an older look says nothing");
            assert!(!app.running(), "an older look starts nothing");
            assert_eq!(app.job_id, plugged_at);
            assert_eq!(app.auto[&root], 0);
            assert!(app.auto_tries.is_empty());
            assert!(app.tab == tab, "the tab stays");

            app.looked(
                "R58M",
                "Galaxy A14",
                None,
                plugged_at,
                new_reading,
                Ok(LookAnswer {
                    look: Ok(None),
                    missing: vec![root.clone()],
                    sizes: None,
                }),
            );
            assert_eq!(
                app.auto_said,
                Some(auto::Wait::NotThere(vec![root.clone()]).words("Galaxy A14")),
                "the newest look still says why"
            );
            assert!(!app.running());
            assert_eq!(app.job_id, plugged_at);
        }
    }

    #[test]
    fn a_look_after_a_backup_started_says_nothing() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let root = file.path().join("backups").join("Galaxy A14_R58M");
        let why = "The folder could not be read, then press Try again.";
        let missing = vec![root.clone()];
        let answers: Vec<Result<LookAnswer, String>> = vec![
            Ok(LookAnswer {
                look: Ok(None),
                missing,
                sizes: None,
            }),
            Ok(LookAnswer {
                look: Ok(None),
                missing: Vec::new(),
                sizes: None,
            }),
            Ok(LookAnswer {
                look: Err(why.into()),
                missing: Vec::new(),
                sizes: None,
            }),
            Err("Stopped because of an internal error (boom). Please report it.".into()),
        ];
        for r in answers {
            let mut app = plugged(None, &root, 0);
            let plugged_at = app.job_id;
            let (reading, _) = app.begin_sizes_reading("R58M");
            let tab = app.tab;
            app.start_with(file.path().join("backups"), Pick::default());
            let backup = app.job_id;
            assert!(backup > plugged_at);

            app.looked("R58M", "Galaxy A14", None, plugged_at, reading, r);

            assert_eq!(app.auto_said, None);
            assert_eq!(app.job_id, backup, "no second backup starts");
            assert_eq!(app.auto[&root], 0, "no backup day is written");
            assert!(app.auto_tries.is_empty(), "no try is counted");
            assert!(app.tab == tab, "the tab stays");
            wait_for_end(&mut app, backup);
        }
    }

    #[test]
    fn more_than_one_phone_at_the_plug_in_says_none_back_up_by_itself() {
        let root = env::temp_dir().join("Galaxy A14_R58M");
        let mut app = plugged(None, &root, 0);
        app.phones
            .as_mut()
            .unwrap()
            .push(adb_phone("X1", "Pixel 8"));
        let job = app.job_id;
        let tab = app.tab;

        app.plugged_in(&["R58M".into()]);

        assert_eq!(app.auto_said, Some(auto::Wait::MorePhones.words("")));
        assert!(!app.running(), "no job starts with two phones");
        assert_eq!(app.job_id, job);
        assert!(app.tab == tab, "the tab stays");
        assert_eq!(app.auto[&root], 0);
        assert!(app.auto_tries.is_empty());

        // Neither of the two was just plugged in: nothing is said.
        app.auto_said = None;
        app.plugged_in(&[]);
        assert_eq!(app.auto_said, None);

        // While another job runs, that is said of the phone just plugged in.
        app.busy.store(true, Ordering::Relaxed);
        app.plugged_in(&["X1".into()]);
        assert_eq!(app.auto_said, Some(auto::Wait::Busy.words("Pixel 8")));
        assert_eq!(app.job_id, job);
        app.busy.store(false, Ordering::Relaxed);
    }

    #[test]
    fn a_second_phone_connected_meanwhile_says_none_back_up_by_itself() {
        let root = env::temp_dir().join("Galaxy A14_R58M");
        let mut app = plugged(None, &root, 0);
        let plugged_at = app.job_id;
        let (reading, _) = app.begin_sizes_reading("R58M");
        app.phones
            .as_mut()
            .unwrap()
            .push(adb_phone("X1", "Pixel 8"));
        let job = app.job_id;
        let tab = app.tab;

        app.looked(
            "R58M",
            "Galaxy A14",
            None,
            plugged_at,
            reading,
            answer(Ok(Some(look(&root))), None),
        );

        assert_eq!(app.auto_said, Some(auto::Wait::MorePhones.words("")));
        assert!(!app.running());
        assert_eq!(app.job_id, job);
        assert!(app.tab == tab, "the tab stays");
        assert_eq!(app.auto[&root], 0);
        assert!(app.auto_tries.is_empty());
    }

    #[test]
    fn two_phones_while_a_job_runs_say_busy_not_more_phones() {
        let root = env::temp_dir().join("Galaxy A14_R58M");
        let mut app = plugged(None, &root, 0);
        app.phones
            .as_mut()
            .unwrap()
            .push(adb_phone("X1", "Pixel 8"));
        let job = app.job_id;
        app.busy.store(true, Ordering::Relaxed);

        app.back_up_by_itself("R58M", "Galaxy A14", None, &look(&root));

        assert_eq!(app.auto_said, Some(auto::Wait::Busy.words("Galaxy A14")));
        assert_eq!(app.job_id, job);
        assert_eq!(app.auto[&root], 0);
        assert!(app.auto_tries.is_empty());
        app.busy.store(false, Ordering::Relaxed);

        app.auto_said = None;
        app.back_up_by_itself("R58M", "Galaxy A14", None, &look(&root));
        assert_eq!(app.auto_said, Some(auto::Wait::MorePhones.words("")));
        assert!(!app.running());
        assert_eq!(app.auto[&root], 0);
        assert!(app.auto_tries.is_empty());
    }

    #[test]
    fn a_backup_by_itself_waits_while_a_rename_runs() {
        // A folder whose parent cannot be made: would the backup start, it would fail at once
        // without touching a phone.
        let file = tempfile::NamedTempFile::new().unwrap();
        let root = file.path().join("backups").join("Galaxy A14_R58M");
        let mut app = plugged(None, &root, 0);
        let job = app.job_id;
        app.renaming = true;

        app.back_up_by_itself("R58M", "Galaxy A14", None, &look(&root));

        assert!(!app.running(), "no backup starts while a rename runs");
        assert_eq!(app.job_id, job);
        assert_eq!(app.auto_said, Some(auto::Wait::Busy.words("Galaxy A14")));
        assert_eq!(app.auto[&root], 0);
        assert!(app.auto_tries.is_empty());

        let mut two = plugged(None, &root, 0);
        two.phones
            .as_mut()
            .unwrap()
            .push(adb_phone("X1", "Pixel 8"));
        two.renaming = true;

        two.back_up_by_itself("R58M", "Galaxy A14", None, &look(&root));

        assert_eq!(two.auto_said, Some(auto::Wait::Busy.words("Galaxy A14")));
        assert!(!two.running());
        assert_eq!(two.auto[&root], 0);
        assert!(two.auto_tries.is_empty());
    }

    #[test]
    fn two_phones_plugged_in_while_renaming_say_busy() {
        let root = env::temp_dir().join("Galaxy A14_R58M");
        let mut app = plugged(None, &root, 0);
        app.phones
            .as_mut()
            .unwrap()
            .push(adb_phone("X1", "Pixel 8"));
        app.renaming = true;

        app.plugged_in(&["X1".into()]);

        assert_eq!(app.auto_said, Some(auto::Wait::Busy.words("Pixel 8")));
        assert!(!app.running());
    }

    #[test]
    fn a_look_overtaken_by_a_rename_is_made_again() {
        let root = env::temp_dir().join("Galaxy A14_R58M");
        let mut app = plugged(None, &root, 0);
        app.phones
            .as_mut()
            .unwrap()
            .push(adb_phone("X1", "Pixel 8"));
        let plugged_at = app.job_id;
        let (reading, _) = app.begin_sizes_reading("R58M");
        app.look_again = true;
        let tab = app.tab;

        app.looked(
            "R58M",
            "Galaxy A14",
            None,
            plugged_at,
            reading,
            Ok(LookAnswer {
                look: Ok(None),
                missing: vec![root.clone()],
                sizes: None,
            }),
        );

        assert_eq!(app.auto_said, Some(auto::Wait::MorePhones.words("")));
        assert!(!app.look_again);
        assert!(!app.running());
        assert_eq!(app.job_id, plugged_at);
        assert_eq!(app.auto[&root], 0);
        assert!(app.auto_tries.is_empty());
        assert!(app.tab == tab);

        // With the phone gone, the new look says nothing and starts nothing.
        let mut app = plugged(None, &root, 0);
        let plugged_at = app.job_id;
        let (reading, _) = app.begin_sizes_reading("R58M");
        app.phones = None;
        app.look_again = true;

        app.looked(
            "R58M",
            "Galaxy A14",
            None,
            plugged_at,
            reading,
            Ok(LookAnswer {
                look: Ok(None),
                missing: vec![root.clone()],
                sizes: None,
            }),
        );

        assert_eq!(app.auto_said, None);
        assert!(!app.look_again);
        assert!(!app.running());
        assert_eq!(app.job_id, plugged_at);
    }

    #[test]
    fn a_looked_missing_folder_while_renaming_says_busy() {
        let root = env::temp_dir().join("Galaxy A14_R58M");
        let mut app = plugged(None, &root, 0);
        app.renaming = true;
        let plugged_at = app.job_id;
        let (reading, _) = app.begin_sizes_reading("R58M");

        app.looked(
            "R58M",
            "Galaxy A14",
            None,
            plugged_at,
            reading,
            Ok(LookAnswer {
                look: Ok(None),
                missing: vec![root.clone()],
                sizes: None,
            }),
        );

        assert_eq!(app.auto_said, Some(auto::Wait::Busy.words("Galaxy A14")));
        assert!(!app.running());
        assert_eq!(app.auto[&root], 0);
        assert!(app.auto_tries.is_empty());
    }

    #[test]
    fn words_about_a_phone_go_when_it_is_swapped_but_stay_while_it_stays() {
        let root = env::temp_dir().join("Galaxy A14_R58M");
        let first = adb_phone("R58M", "Galaxy A14");
        let second = adb_phone("X1", "Pixel 8");

        // No folder is chosen, so the new phone starts no worker.
        let mut app = plugged(None, &root, 0);
        app.auto.clear();
        app.phones = Some(vec![first.clone()]);
        app.auto_said = Some(auto::Wait::Gone.words("Galaxy A14"));
        app.on_msg(Msg::Phones(vec![second.clone()]));
        assert_eq!(app.auto_said, None, "a swap clears the old phone's words");

        let mut app = plugged(None, &root, 0);
        app.phones = Some(vec![first.clone(), second.clone()]);
        app.auto_said = Some("Still about R58M.".into());
        app.on_msg(Msg::Phones(vec![first.clone()]));
        assert_eq!(
            app.auto_said.as_deref(),
            Some("Still about R58M."),
            "words stay while the phone they are about is still there"
        );

        let mut app = plugged(None, &root, 0);
        app.auto.clear();
        app.phones = Some(Vec::new());
        app.auto_said = Some(auto::Wait::Gone.words("Galaxy A14"));
        app.on_msg(Msg::Phones(vec![first]));
        assert_eq!(app.auto_said, None, "Gone goes once a phone is plugged in");
    }

    #[test]
    fn the_more_phones_word_goes_when_one_phone_is_left_but_other_words_stay() {
        let root = env::temp_dir().join("Galaxy A14_R58M");
        let first = adb_phone("R58M", "Galaxy A14");
        let second = adb_phone("X1", "Pixel 8");

        let mut app = plugged(None, &root, 0);
        app.phones = Some(vec![first.clone(), second.clone()]);
        app.auto_said = Some(auto::Wait::MorePhones.words(""));
        app.on_msg(Msg::Phones(vec![first.clone()]));
        assert_eq!(app.auto_said, None, "the more-phones word goes");

        let mut app = plugged(None, &root, 0);
        app.phones = Some(vec![first.clone(), second.clone()]);
        app.auto_said = Some("Another word.".into());
        app.on_msg(Msg::Phones(vec![first.clone()]));
        assert_eq!(app.auto_said.as_deref(), Some("Another word."));

        let mut app = plugged(None, &root, 0);
        app.phones = Some(vec![first.clone(), second.clone()]);
        app.auto_said = Some(auto::Wait::MorePhones.words(""));
        app.on_msg(Msg::Phones(vec![first, second]));
        assert_eq!(app.auto_said, Some(auto::Wait::MorePhones.words("")));
    }

    #[test]
    fn after_the_password_a_gone_or_swapped_phone_says_gone_and_a_second_says_more_phones() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("backups").join("Galaxy A14_R58M");
        let by = ByItself {
            serial: "R58M".into(),
            model: "Galaxy A14".into(),
            look: look(&root),
        };
        let first = adb_phone("R58M", "Galaxy A14");
        let other = adb_phone("X1", "Pixel 8");

        for phones in [Vec::new(), vec![other.clone()]] {
            let mut app = plugged(None, &root, 0);
            app.phones = Some(phones);
            let job = app.job_id;
            let tab = app.tab;

            app.unlocked(Some(Rerun::ByItself(Box::new(by.clone()))));

            assert_eq!(app.auto_said, Some(auto::Wait::Gone.words("Galaxy A14")));
            assert!(!app.running());
            assert_eq!(app.job_id, job);
            assert!(app.tab == tab, "the tab stays");
            assert!(app.auto_running.is_none());
            assert_eq!(app.auto[&root], 0);
            assert!(app.auto_tries.is_empty());
        }

        let mut app = plugged(None, &root, 0);
        app.phones = Some(vec![first, other]);
        let job = app.job_id;
        let tab = app.tab;

        app.unlocked(Some(Rerun::ByItself(Box::new(by))));

        assert_eq!(app.auto_said, Some(auto::Wait::MorePhones.words("")));
        assert!(!app.running());
        assert_eq!(app.job_id, job);
        assert!(app.tab == tab, "the tab stays");
        assert!(app.auto_running.is_none());
        assert_eq!(app.auto[&root], 0);
        assert!(app.auto_tries.is_empty());
    }

    /// The file counts among `out`.
    fn counts(out: &[Msg]) -> Vec<usize> {
        out.iter()
            .map(|m| match m {
                Msg::Progress { done, .. } => *done,
                _ => 0,
            })
            .collect()
    }

    #[test]
    fn counts_of_files_checked_are_paced_like_counts_copied() {
        let mut paced = Paced::default();
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let checked = |done| Msg::Checking {
            done,
            total: 100,
            now: String::new(),
        };

        assert_eq!(paced.pass(checked(1), at(0)).len(), 1);
        assert!(paced.pass(checked(2), at(30)).is_empty());
        assert_eq!(paced.pass(checked(100), at(40)).len(), 1);
    }

    #[test]
    fn the_first_count_of_a_slow_step_reaches_the_window_at_once() {
        let mut paced = Paced::default();
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let step = |done, total| Msg::Step {
            done,
            total,
            line: String::new(),
        };

        assert_eq!(paced.pass(step(3, 4), at(0)).len(), 1);
        assert_eq!(paced.pass(step(0, 60), at(20)).len(), 1);
        assert!(paced.pass(step(1, 60), at(40)).is_empty());
    }

    #[test]
    fn counts_of_files_reach_the_window_a_few_times_a_second() {
        let mut paced = Paced::default();
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let count = |done| Msg::Progress {
            done,
            total: 100,
            now: String::new(),
        };

        assert_eq!(counts(&paced.pass(count(1), at(0))), [1]);
        assert!(counts(&paced.pass(count(2), at(30))).is_empty());
        assert!(counts(&paced.pass(count(3), at(60))).is_empty());
        assert_eq!(counts(&paced.pass(count(4), at(110))), [4]);
        assert!(counts(&paced.pass(count(5), at(120))).is_empty());
        // A status line comes after the count held back, never before it.
        let out = paced.pass(Msg::Status("Checking…".into()), at(130));
        assert_eq!(counts(&out), [5, 0]);
        assert!(counts(&paced.pass(count(99), at(140))).is_empty());
        // The last count always goes, at once.
        assert_eq!(counts(&paced.pass(count(100), at(150))), [100]);
        assert!(paced.held.is_none());
    }

    #[test]
    fn counts_with_no_total_yet_are_paced_too() {
        let mut paced = Paced::default();
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let folder = |done| Msg::Progress {
            done,
            total: 0,
            now: String::new(),
        };

        assert_eq!(counts(&paced.pass(folder(1), at(0))), [1]);
        assert!(counts(&paced.pass(folder(2), at(30))).is_empty());
        assert!(counts(&paced.pass(folder(3), at(60))).is_empty());
        assert_eq!(counts(&paced.pass(folder(4), at(110))), [4]);
    }

    type Stamp = (PathBuf, Vec<std::time::SystemTime>);

    fn stamp(name: &str, secs: u64) -> Option<Stamp> {
        Some((
            PathBuf::from(name),
            vec![std::time::UNIX_EPOCH + Duration::from_secs(secs)],
        ))
    }

    fn tag(m: &Msg) -> &'static str {
        match m {
            Msg::Phones(..) => "phones",
            Msg::Adb(..) => "adb",
            _ => "other",
        }
    }

    #[test]
    fn the_phones_are_sent_before_adb_is_asked_and_answered() {
        let order = std::rc::Rc::new(std::cell::RefCell::new(Vec::<&'static str>::new()));
        let mut looker = Looker::default();
        let mut send = |m: Msg| order.borrow_mut().push(tag(&m));
        let seen = order.clone();

        let there = looker.look(
            false,
            false,
            || {
                vec![Phone::Mtp {
                    name: "Jo".into(),
                    serial: None,
                }]
            },
            || None,
            || {
                seen.borrow_mut().push("ask");
                phone::AdbState::Missing
            },
            &mut send,
        );

        assert_eq!(there, phone::Found::NoAdb);
        assert_eq!(*order.borrow(), ["phones", "ask", "adb"]);
    }

    #[test]
    fn a_look_says_what_it_found_for_the_wait() {
        let mtp = || {
            vec![Phone::Mtp {
                name: "Jo".into(),
                serial: None,
            }]
        };
        let adb = || vec![adb_phone("R58M", "Galaxy A14")];
        for (busy, found, state, want) in [
            (false, adb(), phone::AdbState::Ready, phone::Found::AdbPhone),
            (
                false,
                adb(),
                phone::AdbState::TooSlow,
                phone::Found::AdbPhone,
            ),
            (false, mtp(), phone::AdbState::Missing, phone::Found::NoAdb),
            (
                false,
                mtp(),
                phone::AdbState::CannotStart("blocked".into()),
                phone::Found::NoAdb,
            ),
            (false, mtp(), phone::AdbState::Ready, phone::Found::Nothing),
            (
                false,
                mtp(),
                phone::AdbState::TooSlow,
                phone::Found::SlowAdb,
            ),
            (true, mtp(), phone::AdbState::Ready, phone::Found::Nothing),
        ] {
            let mut looker = Looker::default();
            let got = looker.look(
                busy,
                false,
                || found.clone(),
                || None,
                || state.clone(),
                &mut |_| {},
            );
            assert_eq!(got, want, "busy={busy} state={state:?}");
        }

        let mut looker = Looker::default();
        let failed = looker.look(
            false,
            false,
            || -> Vec<Phone> { panic!("bad answer") },
            || None,
            || phone::AdbState::Missing,
            &mut |_| {},
        );
        assert_eq!(failed, phone::Found::Nothing);
    }

    #[test]
    fn a_forced_answer_is_sent_even_when_phones_and_adb_did_not_change() {
        let mut looker = Looker::default();
        let msgs = std::cell::RefCell::new(Vec::new());
        let mut send = |m: Msg| msgs.borrow_mut().push(tag(&m));
        let find = || {
            vec![Phone::Mtp {
                name: "Jo".into(),
                serial: None,
            }]
        };
        let asked = std::cell::Cell::new(0);
        let mut ask = || {
            asked.set(asked.get() + 1);
            phone::AdbState::Missing
        };
        looker.look(false, false, find, || None, &mut ask, &mut send);
        assert_eq!(*msgs.borrow(), ["phones", "adb"]);
        msgs.borrow_mut().clear();

        looker.look(false, false, find, || None, &mut ask, &mut send);
        assert!(msgs.borrow().is_empty());
        assert_eq!(asked.get(), 1, "a broken adb is not asked at every look");

        looker.look(false, true, find, || None, &mut ask, &mut send);
        assert_eq!(
            *msgs.borrow(),
            ["adb"],
            "an answer in any case, though nothing changed"
        );
        assert_eq!(asked.get(), 2);
    }

    #[test]
    fn a_forced_look_answers_for_adb_even_when_it_fails() {
        let mut looker = Looker::default();
        let mut said = Vec::new();

        looker.look(
            false,
            true,
            || panic!("bad list"),
            || None,
            || phone::AdbState::Missing,
            &mut |m| said.push(m),
        );
        looker.look(
            false,
            true,
            Vec::new,
            || None,
            || panic!("bad answer"),
            &mut |m| said.push(m),
        );

        assert!(
            matches!(
                &said[..],
                [
                    Msg::Adb(phone::AdbState::Missing, true),
                    Msg::Phones(_),
                    Msg::Adb(phone::AdbState::CannotStart(why), true)
                ] if why.contains("bad answer")
            ),
            "the window waits for an answer: {:?}",
            said.iter().map(tag).collect::<Vec<_>>()
        );
    }

    #[test]
    fn looking_for_phones_goes_on_after_a_look_fails() {
        let mut looker = Looker::default();
        let msgs = std::cell::RefCell::new(Vec::new());
        let mut send = |m: Msg| msgs.borrow_mut().push(tag(&m));
        let mtp = || {
            vec![Phone::Mtp {
                name: "Jo".into(),
                serial: None,
            }]
        };
        looker.look(
            false,
            false,
            mtp,
            || None,
            || phone::AdbState::Missing,
            &mut send,
        );
        assert_eq!(*msgs.borrow(), ["phones", "adb"]);
        msgs.borrow_mut().clear();
        looker.look(
            false,
            false,
            mtp,
            || None,
            || phone::AdbState::Missing,
            &mut send,
        );
        assert!(msgs.borrow().is_empty());

        looker.look(
            false,
            false,
            || -> Vec<Phone> { panic!("bad answer") },
            || None,
            || phone::AdbState::Missing,
            &mut send,
        );
        assert!(msgs.borrow().is_empty());
        looker.look(
            false,
            false,
            mtp,
            || None,
            || phone::AdbState::Missing,
            &mut send,
        );
        assert_eq!(
            *msgs.borrow(),
            ["phones"],
            "phones come again after a failed look"
        );
        msgs.borrow_mut().clear();

        looker.look(
            false,
            true,
            mtp,
            || None,
            || phone::AdbState::Missing,
            &mut send,
        );
        assert_eq!(*msgs.borrow(), ["adb"]);
        msgs.borrow_mut().clear();
        looker.look(
            true,
            false,
            mtp,
            || None,
            || phone::AdbState::Missing,
            &mut send,
        );
        assert!(msgs.borrow().is_empty());
        looker.look(
            false,
            false,
            mtp,
            || None,
            || phone::AdbState::Missing,
            &mut send,
        );
        assert_eq!(*msgs.borrow(), ["phones"], "phones come again after busy");
    }

    #[test]
    fn a_phone_over_adb_does_not_prove_our_adb_starts() {
        let mut adb = AdbAsk::default();
        let mut asked = 0;
        let state = adb.look(
            Instant::now(),
            true,
            false,
            || stamp("ours", 1),
            || {
                asked += 1;
                phone::AdbState::CannotStart("blocked".into())
            },
        );

        assert_eq!(asked, 1, "a phone listed by another server still asks ours");
        assert_eq!(state, Some(phone::AdbState::CannotStart("blocked".into())));
    }

    #[test]
    fn a_phone_over_adb_is_ready_without_asking_only_when_our_adb_was_found_ready_unchanged() {
        let mut adb = AdbAsk::default();
        let now = Instant::now();
        let mut asked = 0;
        let ready = adb.look(
            now,
            true,
            false,
            || stamp("ours", 1),
            || {
                asked += 1;
                phone::AdbState::Ready
            },
        );
        assert_eq!(ready, Some(phone::AdbState::Ready));
        assert_eq!(asked, 1);

        let same = adb.look(
            now + Duration::from_secs(2),
            false,
            false,
            || stamp("ours", 1),
            || panic!("known ready and unchanged, not asked"),
        );
        assert_eq!(same, None);
        assert_eq!(asked, 1);

        let changed = adb.look(
            now + Duration::from_secs(4),
            false,
            false,
            || stamp("ours", 2),
            || {
                asked += 1;
                phone::AdbState::CannotStart("blocked".into())
            },
        );
        assert_eq!(
            changed,
            Some(phone::AdbState::CannotStart("blocked".into()))
        );
        assert_eq!(asked, 2, "changed files are asked again");
    }

    #[test]
    fn a_too_slow_asked_again_can_turn_out_ready() {
        let mut adb = AdbAsk::default();
        let answers =
            std::cell::RefCell::new([phone::AdbState::TooSlow, phone::AdbState::Ready].into_iter());
        let mut asked = 0;
        let mut ask = || {
            asked += 1;
            answers.borrow_mut().next().unwrap()
        };

        let state = adb.look(Instant::now(), true, false, || stamp("ours", 1), &mut ask);

        assert_eq!(state, Some(phone::AdbState::Ready));
        assert_eq!(asked, 2, "the first TooSlow was asked a second time");
        assert_eq!(adb.state, Some(phone::AdbState::Ready));
    }

    #[test]
    fn a_too_slow_asked_twice_is_believed() {
        let mut adb = AdbAsk::default();
        let mut asked = 0;
        let state = adb.look(
            Instant::now(),
            true,
            false,
            || None,
            || {
                asked += 1;
                phone::AdbState::TooSlow
            },
        );

        assert_eq!(asked, 2);
        assert_eq!(state, Some(phone::AdbState::TooSlow));
    }

    #[test]
    fn a_broken_adb_is_asked_at_most_once_a_minute_without_a_reason() {
        let mut adb = AdbAsk::default();
        let start = Instant::now();
        let asked = std::cell::Cell::new(0);
        let mut ask = || {
            asked.set(asked.get() + 1);
            phone::AdbState::Missing
        };
        let mut look = |at: u64, moved: bool, forced: bool| {
            adb.look(
                start + Duration::from_secs(at),
                moved,
                forced,
                || None,
                &mut ask,
            )
        };

        assert_eq!(look(0, true, false), Some(phone::AdbState::Missing));
        assert_eq!(asked.get(), 1);
        for secs in [2, 4, 6, 8] {
            assert_eq!(look(secs, false, false), None);
        }
        assert_eq!(asked.get(), 1, "not asked again at every look");

        assert_eq!(look(10, true, false), None);
        assert_eq!(asked.get(), 2, "a device came or went");
        for secs in [12, 14, 16, 18] {
            assert_eq!(look(secs, false, false), None);
        }
        assert_eq!(look(20, false, true), Some(phone::AdbState::Missing));
        assert_eq!(asked.get(), 3, "Check again or Get adb asks in any case");
        assert_eq!(look(60, false, false), None);
        assert_eq!(asked.get(), 3, "less than a minute after it was asked");
        assert_eq!(look(80, false, false), None);
        assert_eq!(asked.get(), 4, "a minute later");
    }

    #[test]
    fn an_adb_replaced_while_it_is_asked_is_asked_again() {
        let mut adb = AdbAsk::default();
        let now = Instant::now();
        let mut asked = 0;
        let calls = std::cell::Cell::new(0);
        let adb_now = || {
            let n = calls.get();
            calls.set(n + 1);
            stamp("ours", if n == 0 { 1 } else { 2 })
        };
        let mut ask = || {
            asked += 1;
            phone::AdbState::Ready
        };

        let first = adb.look(now, false, false, adb_now, &mut ask);
        let again = adb.look(
            now + Duration::from_secs(2),
            false,
            false,
            adb_now,
            &mut ask,
        );

        assert_eq!(first, Some(phone::AdbState::Ready));
        assert_eq!(asked, 2, "the adb changed while it was checked");
        assert_eq!(again, None, "unchanged Ready sends nothing new");
    }

    #[test]
    fn an_adb_blocked_later_while_a_phone_stays_listed_is_asked_again_after_a_minute() {
        let mut adb = AdbAsk::default();
        let now = Instant::now();
        let mut asked = 0;
        let blocked = std::cell::Cell::new(false);
        let mut ask = || {
            asked += 1;
            if blocked.get() {
                phone::AdbState::CannotStart("Access is denied.".into())
            } else {
                phone::AdbState::Ready
            }
        };

        let first = adb.look(now, false, false, || stamp("ours", 1), &mut ask);
        blocked.set(true);
        let again = adb.look(
            now + Duration::from_secs(61),
            false,
            false,
            || stamp("ours", 1),
            &mut ask,
        );

        assert_eq!(first, Some(phone::AdbState::Ready));
        assert_eq!(
            asked, 2,
            "unchanged files do not mean the same adb still starts"
        );
        assert_eq!(
            again,
            Some(phone::AdbState::CannotStart("Access is denied.".into()))
        );
    }

    #[test]
    fn an_adb_copied_in_by_hand_is_asked_again_at_once() {
        let mut adb = AdbAsk::default();
        let now = Instant::now();
        let mut asked = 0;
        let mut ask = || {
            asked += 1;
            if asked == 1 {
                phone::AdbState::Missing
            } else {
                phone::AdbState::Ready
            }
        };

        let first = adb.look(now, false, false, || None, &mut ask);
        let again = adb.look(
            now + Duration::from_secs(2),
            false,
            false,
            || stamp("ours", 1),
            &mut ask,
        );

        assert_eq!(first, Some(phone::AdbState::Missing));
        assert_eq!(asked, 2);
        assert_eq!(again, Some(phone::AdbState::Ready));
    }

    #[test]
    fn a_phone_plugged_in_with_a_ready_adb_asks_nothing_within_the_minute() {
        let mut adb = AdbAsk::default();
        let now = Instant::now();
        let mut asked = 0;
        let mut ask = || {
            asked += 1;
            phone::AdbState::Ready
        };
        adb.look(now, true, false, || stamp("ours", 1), &mut ask);

        let again = adb.look(
            now + Duration::from_secs(10),
            true,
            false,
            || stamp("ours", 1),
            &mut ask,
        );

        assert_eq!(again, None);
        assert_eq!(asked, 1, "a Ready answer stands for a minute");
    }

    #[test]
    fn a_broken_adb_is_asked_again_when_a_device_comes_or_goes() {
        let mut adb = AdbAsk::default();
        let now = Instant::now();
        let mut asked = 0;
        let mut ask = || {
            asked += 1;
            phone::AdbState::Missing
        };
        adb.look(now, true, false, || None, &mut ask);

        let again = adb.look(
            now + Duration::from_secs(10),
            true,
            false,
            || None,
            &mut ask,
        );

        assert_eq!(again, None);
        assert_eq!(asked, 2, "a device came or went while adb is not Ready");
    }

    fn summary(name: &str) -> Summary {
        Summary {
            name: name.into(),
            root: PathBuf::from(name),
            files: 1,
            copied: 1,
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
    fn removing_older_versions_says_so_first() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = summary("One");
        s.root = dir.path().to_path_buf();
        let said = std::cell::RefCell::new(Vec::new());

        prune_older(&mut s, Some(1), None, &|m| said.borrow_mut().push(m));

        let said = said.into_inner();
        assert!(matches!(&said[..], [Msg::Status(s)] if s == REMOVING_OLDER));
        assert!(s.notes.is_empty(), "{:?}", s.notes);
    }

    #[test]
    fn nothing_is_said_of_older_versions_kept_after_a_problem() {
        let mut s = summary("One");
        s.problems.push("A list could not be saved.".into());
        let said = std::cell::RefCell::new(Vec::new());

        prune_older(&mut s, Some(1), None, &|m| said.borrow_mut().push(m));

        assert!(said.into_inner().is_empty());
    }

    #[test]
    fn older_versions_are_pruned_after_a_clean_backup() {
        assert!(may_prune(&summary("One")));
    }

    #[test]
    fn older_versions_are_kept_after_a_backup_with_gaps() {
        let mut s = summary("One");
        s.problems
            .push("The phone did not list its apps, so apps were not backed up this time.".into());

        assert!(!may_prune(&s));
    }

    #[test]
    fn old_versions_are_not_pruned_after_a_checksum_problem() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path();
        let root = dest.join("Pixel_0123456789ABCDEF");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join(backup::CHECKSUMS), "not a checksum line\n").unwrap();
        // The old checksum file cannot be kept aside, so saving the sums fails.
        fs::create_dir(root.join(backup::DAMAGED_SUMS)).unwrap();
        let marks = tempfile::tempdir().unwrap();
        let phone = AwakePhone {
            lines: Vec::new().into(),
            value: Some(2).into(),
        };
        let answers = [backup::FolderAnswer {
            phone: "adb-a".into(),
            model: "Pixel".into(),
            android_id: None,
            phone_id: None,
            folder: root.clone(),
            yes: true,
        }];
        let pick = Pick {
            files: false,
            apps: false,
            data: false,
            kinds: [false; 5],
            personal: [false; 4],
            ..Pick::default()
        };

        let s = back_up_phone(
            &phone,
            ("adb-a", "Pixel", &["Pixel"]),
            dest,
            &pick,
            &answers,
            marks.path(),
            &|_| {},
        )
        .unwrap();

        assert!(!may_prune(&s));
        assert!(
            s.problems
                .iter()
                .any(|p| p.contains("checksum file could not be saved")),
            "{:?}",
            s.problems
        );
    }

    #[test]
    fn caught_turns_a_panic_into_an_error() {
        assert_eq!(caught(|| 1), Ok(1));
        let e = caught(|| -> u8 { panic!("boom") }).unwrap_err();
        assert!(e.contains("boom") && e.contains("Please report it"), "{e}");
    }

    #[test]
    fn caught_names_a_panic_that_is_not_text() {
        let e = caught(|| std::panic::panic_any(5)).unwrap_err();
        assert!(e.contains("(unknown error)"), "{e}");
    }

    #[test]
    fn a_backup_with_no_phone_backed_up_is_an_error() {
        let failed = vec!["One: locked".to_string(), "Two: unplugged".to_string()];
        let (result, left) = backup_outcome(Vec::new(), failed);
        assert_eq!(result.err().as_deref(), Some("One: locked\nTwo: unplugged"));
        assert!(left.is_empty());
    }

    fn app() -> App {
        App::with(
            egui::Context::default(),
            prefs::Prefs::from_kv(|_| None, std::env::temp_dir()),
        )
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_file_dialog_on_linux_leaves_the_window_free_while_it_is_open() {
        let _alone = FILE_DIALOG_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let mut app = app();
        let (answer, asked) = mpsc::channel();

        app.choose_path(move || asked.recv().ok(), |app, dir| app.dest = dir);

        // Back on the window's thread with nothing chosen yet: the window waits for the dialog.
        assert!(file_dialog_open());
        answer.send(PathBuf::from("/media/jo/Backups")).unwrap();
        let chosen = app.rx.recv().unwrap();
        assert!(!file_dialog_open());
        app.on_event(chosen);
        assert_eq!(app.dest, Path::new("/media/jo/Backups"));
    }

    #[test]
    fn a_dialog_that_gives_nothing_at_once_never_opened() {
        let quick = Duration::from_millis(20);
        assert!(matches!(picked(None, quick), Picked::NoDialog));
        assert!(matches!(
            picked(None, Duration::from_secs(4)),
            Picked::Nothing
        ));
        assert!(matches!(
            picked(Some("/home/jo".into()), quick),
            Picked::Chosen(_)
        ));
    }

    #[test]
    fn a_file_dialog_that_could_not_open_says_what_to_install() {
        let mut app = app();

        app.picked(Picked::NoDialog, |_, _| panic!("nothing was chosen"));

        let Some(Ask::Note(_, said)) = &app.ask else {
            panic!("no note")
        };
        assert!(said.contains("zenity") && said.contains("xdg-desktop-portal-gtk"));
    }

    #[test]
    fn warnings_name_the_phone_only_when_more_than_one_is_connected() {
        let name = |models: &[&str]| named_warning("warn", "R58M1234", "Pixel 8", models);
        assert_eq!(name(&["Pixel 8"]), "warn");
        assert_eq!(name(&["Pixel 8", "Galaxy S23"]), "Pixel 8: warn");
        assert_eq!(name(&["Pixel 8", "Pixel 8"]), "Pixel 8 (R58M1234): warn");
    }

    #[test]
    fn two_phones_of_one_model_on_wifi_get_their_whole_serial_in_a_warning() {
        let a = named_warning(
            "warn",
            "192.168.1.5:5555",
            "Pixel 8",
            &["Pixel 8", "Pixel 8"],
        );
        let b = named_warning(
            "warn",
            "192.168.1.6:5555",
            "Pixel 8",
            &["Pixel 8", "Pixel 8"],
        );

        assert_ne!(a, b);
        assert!(a.contains("192.168.1.5:5555"), "{a}");
        assert!(b.contains("192.168.1.6:5555"), "{b}");
    }

    #[test]
    fn the_refused_awake_note_of_a_finished_backup_is_as_before() {
        let mut s = summary("Pixel 8");
        let shown = named_warning(
            phone::AWAKE_REFUSED,
            "S1",
            "Pixel 8",
            &["Pixel 8", "Galaxy"],
        );
        assert_ne!(shown, phone::AWAKE_REFUSED);

        add_awake_note(&mut s, Some(phone::AWAKE_REFUSED));

        assert_eq!(s.notes, vec![phone::AWAKE_REFUSED.to_string()]);
        let mut other = summary("Pixel 8");
        add_awake_note(&mut other, None);
        assert!(other.notes.is_empty());
    }

    #[test]
    fn a_warning_from_a_backup_shows_until_the_next_job_starts() {
        let mut app = app();
        assert!(app.begin(Job::Backup));
        let id = app.job_id;
        let warning = |words: &str| {
            Msg::Warning(job::Warning {
                serial: Some("S1".into()),
                words: Some(words.into()),
            })
        };
        app.on_event(Event::Msg(
            id,
            Msg::Warning(job::Warning {
                serial: Some("S1".into()),
                words: None,
            }),
        ));
        app.on_event(Event::Msg(id, warning(phone::MAY_LOCK)));

        assert_eq!(
            app.job_warning.as_ref().and_then(|w| w.words.as_deref()),
            Some(phone::MAY_LOCK)
        );
        app.busy.store(false, Ordering::Relaxed);
        assert!(app.begin(Job::Backup));
        assert_eq!(app.job_warning, None);
        app.busy.store(false, Ordering::Relaxed);
    }

    #[test]
    fn a_job_that_starts_ends_the_reading_of_the_phones_sizes() {
        let mut app = app();
        let reading = app.sizes_cancel.clone();

        assert!(app.begin(Job::Backup));

        assert!(reading.stopped());
        app.busy.store(false, Ordering::Relaxed);
    }

    #[test]
    fn starting_a_backup_marks_the_drive_to_be_asked_again_and_keeps_its_last_answer() {
        let mut app = app();
        let dest = app.dest.clone();
        let state = |again| {
            Some(DriveFailing {
                dest: dest.clone(),
                answer: Some(true),
                at: Instant::now(),
                asking: false,
                again,
            })
        };

        app.drive_failing = state(false);
        assert!(app.begin(Job::Backup));
        let d = app.drive_failing.as_ref().expect("the drive asked about");
        assert!(d.again);
        assert_eq!((&d.dest, d.answer), (&dest, Some(true)));
        app.busy.store(false, Ordering::Relaxed);

        app.drive_failing = state(false);
        assert!(app.begin(Job::Restore));
        let d = app.drive_failing.as_ref().expect("the drive asked about");
        assert!(!d.again);
        assert_eq!((&d.dest, d.answer), (&dest, Some(true)));
        app.busy.store(false, Ordering::Relaxed);
    }

    #[test]
    fn the_sizes_are_not_read_while_only_personal_data_is_picked() {
        let mut app = app();
        app.phones = Some(vec![Phone::Adb {
            serial: "S1".into(),
            model: "Pixel".into(),
            wifi: false,
            battery: None,
            level: None,
            charging: None,
            form: Default::default(),
        }]);
        app.pick.files = false;
        app.pick.apps = false;

        app.measure();

        assert!(app.sizes.is_none());
    }

    #[test]
    fn a_reading_for_the_look_is_the_one_the_page_uses_and_a_job_stops_it() {
        let mut app = app();
        app.phones = Some(vec![Phone::Adb {
            serial: "R58M".into(),
            model: "Galaxy A14".into(),
            wifi: false,
            battery: None,
            level: None,
            charging: None,
            form: Default::default(),
        }]);
        let (reading, _) = app.begin_sizes_reading("R58M");

        assert_eq!(app.sizes, Some(("R58M".into(), None)));
        app.measure();
        assert_eq!(
            app.sizes_asked, reading,
            "measure does not start a second reading"
        );

        let sizes = Measured {
            files: Some(vec![("DCIM/a.jpg".to_string(), 10)].into()),
            apps: 5,
        };
        app.take_sizes_answer(reading, "R58M", app.job_id, Some(Ok(sizes.clone())));
        assert_eq!(app.sizes, Some(("R58M".into(), Some(sizes))));

        let (_, cancel) = app.begin_sizes_reading("R58M");
        assert!(!cancel.stopped());
        assert!(app.begin(Job::Backup));
        assert!(cancel.stopped());
        let (_, cancel) = app.begin_sizes_reading("R58M");
        assert!(cancel.stopped(), "no reading starts beside a job");
        app.busy.store(false, Ordering::Relaxed);
    }

    #[test]
    fn an_older_reading_answer_is_ignored_and_leaves_the_newer_mark() {
        let mut app = app();
        let (old, _) = app.begin_sizes_reading("R58M");
        let (new, _) = app.begin_sizes_reading("R58M");
        assert!(new > old);

        app.take_sizes_answer(
            old,
            "R58M",
            app.job_id,
            Some(Ok(Measured {
                files: Some(vec![("DCIM/old.jpg".to_string(), 1)].into()),
                apps: 2,
            })),
        );
        assert_eq!(app.sizes, Some(("R58M".into(), None)));

        app.take_sizes_answer(old, "R58M", app.job_id, Some(Err("old error".into())));
        assert_eq!(app.sizes, Some(("R58M".into(), None)));
        assert!(app.sizes_err.is_none());
        assert!(app.measure_after.is_none());

        app.take_sizes_answer(old, "R58M", app.job_id, None);
        assert_eq!(app.sizes, Some(("R58M".into(), None)));

        let sizes = Measured {
            files: Some(vec![("DCIM/new.jpg".to_string(), 3)].into()),
            apps: 4,
        };
        app.take_sizes_answer(new, "R58M", app.job_id, Some(Ok(sizes.clone())));
        assert_eq!(app.sizes, Some(("R58M".into(), Some(sizes))));
    }

    #[test]
    fn known_sizes_stay_while_a_reading_runs_and_a_look_that_read_none_leaves_no_mark() {
        let sizes = Measured {
            files: Some(vec![("DCIM/a.jpg".to_string(), 10)].into()),
            apps: 5,
        };
        let mut known = app();
        known.sizes = Some(("R58M".into(), Some(sizes.clone())));
        let (n, _) = known.begin_sizes_reading("R58M");
        assert_eq!(
            known.sizes,
            Some(("R58M".into(), Some(sizes.clone()))),
            "known sizes stay while a new reading runs"
        );

        known.take_sizes_answer(n, "R58M", known.job_id, Some(Err("locked".into())));
        assert_eq!(
            known.sizes,
            Some(("R58M".into(), Some(sizes.clone()))),
            "known sizes stay after a reading that failed"
        );
        assert!(
            known.sizes_err.is_none(),
            "no error is left to show once those sizes are dropped"
        );

        let (n, _) = known.begin_sizes_reading("R58M");
        known.take_sizes_answer(n, "R58M", known.job_id, None);
        assert_eq!(
            known.sizes,
            Some(("R58M".into(), Some(sizes))),
            "a look that read nothing does not take known sizes away"
        );

        let mut fresh = app();
        let (n, _) = fresh.begin_sizes_reading("R58M");
        assert_eq!(fresh.sizes, Some(("R58M".into(), None)));
        fresh.take_sizes_answer(n, "R58M", fresh.job_id, None);
        assert_eq!(
            fresh.sizes, None,
            "a look that never read leaves no mark behind"
        );
        assert!(fresh.sizes_err.is_none());
        assert!(fresh.measure_after.is_none());

        let (n, _) = fresh.begin_sizes_reading("R58M");
        fresh.take_sizes_answer(n, "R58M", fresh.job_id, Some(Err("locked".into())));
        assert_eq!(fresh.sizes, None);
        assert!(fresh.sizes_err.is_some(), "a phone that failed says why");
        assert!(fresh.measure_after.is_some());
    }

    #[test]
    fn a_reading_the_app_stopped_leaves_no_error_and_no_wait() {
        let stopped = || Some(Err(job::JobError::Stopped.into()));

        // Begun beside a job that ended before the answer came.
        let mut app = app();
        app.busy.store(true, Ordering::Relaxed);
        let (n, _) = app.begin_sizes_reading("R58M");
        app.busy.store(false, Ordering::Relaxed);
        app.take_sizes_answer(n, "R58M", app.job_id, stopped());
        assert_eq!(app.sizes, None);
        assert!(app.sizes_err.is_none());
        assert!(app.measure_after.is_none());

        // Under way when a job started, which also ended before the answer came.
        let (n, _) = app.begin_sizes_reading("R58M");
        let plugged_at = app.job_id;
        assert!(app.begin(Job::Backup));
        app.busy.store(false, Ordering::Relaxed);
        app.take_sizes_answer(n, "R58M", plugged_at, stopped());
        assert_eq!(app.sizes, None);
        assert!(app.sizes_err.is_none());
        assert!(app.measure_after.is_none());
    }

    #[test]
    fn airplane_mode_turned_off_waits_behind_the_dialog_open_then() {
        let mut app = app();
        app.ask = Some(Ask::Rename("Pixel_1".into(), "Holiday".into(), None));

        app.airplane_turned_off("Pixel 9");

        assert!(matches!(&app.ask, Some(Ask::Rename(_, typed, _)) if typed == "Holiday"));
        assert!(matches!(&app.asks_waiting[..], [Ask::Note(..)]));
    }

    const UNKNOWN: &str = "Files: will copy 3 files (15 B) to the phone. The phone did not say how much space is free on the SD card, where the restore needs 5.2 GB. You will be asked before anything is copied.";

    #[test]
    fn the_free_space_question_names_each_storage_once() {
        let said = format!("{UNKNOWN}\n{UNKNOWN} Apps: none.");

        assert_eq!(
            space_unknown_lines(&said),
            [
                "The phone did not say how much space is free on the SD card, where the restore needs 5.2 GB."
            ]
        );
    }

    #[test]
    fn restore_now_asks_first_when_the_check_could_not_read_the_free_space() {
        let mut app = app();
        let plan: Plan = ("serial".into(), "b".into(), true, false, None, [false; 4]);
        app.preview = Some((plan.clone(), Ok(UNKNOWN.into())));

        app.restore(plan, false);

        assert!(matches!(app.ask, Some(Ask::SpaceUnknown(_, _, false))));
        assert!(!app.running());
    }

    #[test]
    fn restore_again_asks_first_when_the_last_one_stopped_for_a_changed_checksum_file() {
        let mut app = app();
        let plan: Plan = ("serial".into(), "b".into(), true, false, None, [false; 4]);
        app.restore_msg = Some(Err(format!(
            "{}\nNothing was copied.",
            crate::backup::SUMS_CHANGED
        )));

        app.restore(plan, false);

        let Some(Ask::SpaceUnknown(_, said, false)) = &app.ask else {
            panic!("{:?}", app.ask.is_some());
        };
        assert_eq!(said, &[crate::backup::SUMS_CHANGED.to_string()]);
        assert!(!app.running());
    }

    #[test]
    fn a_restore_whose_free_space_was_read_starts_without_asking() {
        let mut app = app();
        let plan: Plan = ("serial".into(), "b".into(), true, false, None, [false; 4]);
        app.preview = Some((plan.clone(), Ok("Files: will copy 3 files (15 B).".into())));

        assert_eq!(app.space_unknown(&plan), None);
    }

    #[test]
    fn a_restore_says_it_takes_over_the_phone_before_it_starts() {
        let mut app = app();
        let plan: Plan = ("serial".into(), "b".into(), true, false, None, [false; 4]);

        app.restore(plan, false);

        assert!(matches!(app.ask, Some(Ask::TakeOver(_, false, false))));
        assert!(!app.running());
    }

    #[test]
    fn a_checked_transfer_says_it_takes_over_the_phone_before_it_starts() {
        let mut app = app();
        let ran = Some(Arc::new(HashSet::new()));
        let plan: Plan = ("serial".into(), "b".into(), true, false, ran, [false; 4]);

        app.transfer(Some((plan, false)));

        assert!(matches!(app.ask, Some(Ask::TakeOver(_, true, false))));
        assert!(!app.running());
    }

    #[test]
    fn transfer_anyway_never_goes_to_another_phone_than_the_one_checked() {
        let mut app = app();
        app.phones = Some(vec![Phone::Adb {
            serial: "other".into(),
            model: "Other".into(),
            wifi: false,
            battery: None,
            level: None,
            charging: None,
            form: phone::Form::Phone,
        }]);
        app.from = Some("old".into());
        app.to = Some("other".into());
        let ran = Some(Arc::new(HashSet::new()));
        let plan: Plan = ("checked".into(), "b".into(), true, false, ran, [false; 4]);

        app.run_agreed(plan, true, true);

        assert!(!app.running());
        let said = app.restore_msg.clone().unwrap().unwrap_err();
        assert!(said.contains("(checked) is no longer connected"), "{said}");
    }
}
