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

/// Jobs that read or write a phone; phone detection waits while one runs.
fn uses_phone(job: Job) -> bool {
    matches!(job, Job::Backup | Job::Restore)
}

impl App {
    /// A backup, a restore or another job of the command bar, or a Tools job, is running. Only
    /// one runs at a time: two could change the same backup or phone at once.
    pub(crate) fn running(&self) -> bool {
        self.busy.load(Ordering::Relaxed) || self.tool_busy.is_some()
    }

    pub(crate) fn start(&mut self) {
        let phones = self.phones.clone().unwrap_or_default();
        let (dest, pick) = (self.dest.clone(), self.pick.clone());
        let (_, keep, months) = KEEP[self.keep];
        if !self.begin(Job::Backup) {
            return;
        }
        self.forget_transfer_check();
        self.result = None;
        self.phones_failed.clear();
        self.auto_said = None;
        let fail = |e| End::Backup(Vec::new(), vec![e]);
        self.spawn_job(fail, move |report| {
            let adb: Vec<_> = phones
                .iter()
                .filter_map(|p| match p {
                    Phone::Adb { serial, model, .. } => Some((serial, model)),
                    _ => None,
                })
                .collect();
            let prune = |s: &mut backup::Summary| {
                if may_prune(s)
                    && let Err(e) = disk::lock_backup(&s.root)
                        .and_then(|_only_run| library::prune(&s.root, keep, months))
                {
                    s.notes
                        .push(format!("Older versions could not all be removed: {e}"));
                }
            };
            let (mut done, mut failed) = (Vec::new(), Vec::new());
            if let Err(e) = fs::create_dir_all(&dest) {
                failed.push(format!(
                    "Cannot use the folder {}: {e}. Choose another folder.",
                    dest.display()
                ));
            } else if adb.is_empty() {
                match backup::mtp_backup(&dest, &pick, report) {
                    Ok(mut s) => {
                        prune(&mut s);
                        done.push(s);
                    }
                    Err(e) => failed.push(e),
                }
            } else {
                // One phone failing (say, unplugged) must not skip the others.
                for (serial, model) in &adb {
                    let device = phone::AdbDevice::new(serial.as_str());
                    let _awake = phone::stay_awake(&device, &phone::awake_marks());
                    match backup::adb_backup(&device, model, &dest, pick.clone(), report) {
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
        let [(serial, model, battery)] = adb.as_slice() else {
            return;
        };
        if !plugged.contains(serial) {
            return;
        }
        let (serial, model, battery) = (serial.clone(), model.clone(), *battery);
        let (dest, pick, asked, named) = (
            self.dest.clone(),
            self.pick.clone(),
            serial.clone(),
            model.clone(),
        );
        self.later(
            move || {
                let phone = phone::AdbDevice::new(asked.as_str());
                auto::look(&phone, &named, &dest, &pick, || {
                    backup::read_sizes(&asked).map(|(list, _)| list)
                })
            },
            move |app, r| {
                if let Ok(Ok(Some(look))) = r {
                    app.back_up_by_itself(&serial, &model, battery, &look);
                }
            },
        );
    }

    /// Backs up the phone `serial` of `model` into `look.root`, as Back up now would, when that
    /// folder backs itself up and the rules allow it now; otherwise says why it did not.
    fn back_up_by_itself(
        &mut self,
        serial: &str,
        model: &str,
        battery: Option<u8>,
        look: &auto::Look,
    ) {
        let Some(&last) = self.auto.get(&look.root) else {
            return;
        };
        // Unplugged, or another phone plugged in, while the folder was read.
        if self.adb_phone().is_none_or(|(s, _)| s != serial) {
            return;
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let last = (last > 0).then_some(last);
        match auto::check(self.running(), last, now, battery, &look.room) {
            Ok(()) => {
                self.go(Tab::Backup);
                self.start();
                if self.running() {
                    self.auto.insert(look.root.clone(), now);
                    self.auto_said = Some(format!(
                        "{model} started a backup by itself when it was plugged in."
                    ));
                }
            }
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

    /// Marks a job as running, before its worker starts. False when another job is running, or
    /// on test data, where a job would act on made-up folders and phones.
    pub(crate) fn begin(&mut self, job: Job) -> bool {
        if self.running() || self.fixture != Fixture::Real {
            return false;
        }
        self.job_id += 1;
        self.busy.store(true, Ordering::Relaxed);
        self.lookout.set_busy(uses_phone(job));
        self.cancel = job::Cancel::new();
        phone::forget_stalled();
        self.paused_at = None;
        self.job = job;
        self.status = "Starting…".into();
        self.now.clear();
        self.fraction = None;
        self.progress_from = Instant::now();
        self.timed = false;
        self.tiles = None;
        self.tidying = None;
        // An old copy or delete result would otherwise read as this job's.
        self.tidy_msg = None;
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
    fn has_adb_phone(&self, serial: &str) -> bool {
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
    /// space the phone did not say, or None.
    fn space_unknown(&self, plan: &Plan) -> Option<Vec<String>> {
        let checked = match self.preview_for(Some(plan)) {
            Some(Ok(said)) => said.as_str(),
            _ => "",
        };
        let stopped = match &self.restore_msg {
            Some(Err(e)) => e.as_str(),
            _ => "",
        };
        let said = space_unknown_lines(&format!("{checked}\n{stopped}"));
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
            let _only_run = match disk::lock_backup(&folder) {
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
        self.restore_msg = None;
        self.version = name.map(|n| (folder, n));
    }

    /// Re-hashes a backup's files in a worker and compares them with its checksums.
    pub(crate) fn verify(&mut self, folder: PathBuf) {
        if !self.begin(Job::Verify) {
            return;
        }
        self.verified = None;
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
        self.drilled = None;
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
        self.export_msg = None;
        let out = folder.join(export::EXPORTS);
        let failed = out.clone();
        let fail = |e: String| End::Msg(Msg::Exported(failed, Err(e.into())));
        self.spawn_job(fail, move |report| {
            let result = export::export(&folder, report);
            if result.is_ok() {
                let _ = phone::explorer().arg(&out).spawn();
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
        // A checked plan goes to the phone, with the choices, that the check looked at: while a
        // question was open, the user may have picked others.
        let (to, files, apps, personal) = match &plan {
            Some(((to, _, files, apps, Some(_), personal), false)) => {
                if !self.has_adb_phone(to) {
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
                self.restore_report = Some(folder.join(backup::RESTORE_REPORT));
                let fail = |e| End::Msg(Msg::Restored(Err(e)));
                self.spawn_job(fail, move |report| {
                    let device = phone::AdbDevice::new(to);
                    let _awake = phone::stay_awake(&device, &phone::awake_marks());
                    let r =
                        restore::take_over(&device, &restore::marks_dir(), true, report, || {
                            restore::transfer_now(
                                (&device, &to_model),
                                &dest,
                                &folder,
                                &ran,
                                pick,
                                safety,
                                report,
                            )
                        });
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
                    let (folder, r) = restore::transfer_check(
                        (&from_phone, &from_model),
                        (&to_phone, &to_model),
                        &dest,
                        pick,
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
                        app.show_ask(Ask::Note(
                            "Airplane mode is off again".into(),
                            format!("A restore on {model} ended before it could turn airplane mode off. Phone Backup has turned it off now."),
                        ));
                    }
                },
            );
        }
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
            self.status = "Moving the backup to the Recycle Bin…".into();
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

/// The shortest time between two counts of files passed on to the window.
const PROGRESS_GAP: Duration = Duration::from_millis(100);

/// Passes on at most one count of files every `PROGRESS_GAP`: a backup of small files can count
/// thousands a second, and each count would wake the window. The newest count held back goes
/// out before the next other message, so the window never sees them out of order.
#[derive(Default)]
struct Paced {
    sent: Option<Instant>,
    held: Option<Msg>,
}

impl Paced {
    /// The messages to send now for `m`, which came at `now`.
    fn pass(&mut self, m: Msg, now: Instant) -> Vec<Msg> {
        let (Msg::Progress { done, total, .. } | Msg::Checking { done, total, .. }) = &m else {
            return self.held.take().into_iter().chain([m]).collect();
        };
        // A count with no total yet (0) is never the last.
        let last = *total > 0 && done >= total;
        if !last && self.sent.is_some_and(|t| now < t + PROGRESS_GAP) {
            self.held = Some(m);
            return Vec::new();
        }
        self.sent = Some(now);
        self.held = None;
        vec![m]
    }
}

/// One look for phones, by `look`, each time something may have changed: what it found when
/// that differs from `last`.
/// While `busy` a job uses the phone, and may change what the list shows, such as the battery,
/// so nothing is looked at and the next look is sent whatever it finds. A look that fails inside
/// counts the same, so a bad answer from one phone never ends the looking.
pub(crate) fn new_look<T: PartialEq + Clone>(
    busy: bool,
    last: &mut Option<T>,
    look: impl FnOnce() -> T,
) -> Option<T> {
    let seen = if busy { None } else { caught(look).ok() };
    match seen {
        Some(seen) if last.as_ref() != Some(&seen) => {
            *last = Some(seen.clone());
            Some(seen)
        }
        Some(_) => None,
        None => {
            *last = None;
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
            form: phone::Form::Phone,
        }]);
        app.auto.insert(root.to_path_buf(), last);
        app
    }

    fn look(root: &Path) -> auto::Look {
        auto::Look {
            root: root.to_path_buf(),
            room: estimate::Room::Unknown,
        }
    }

    fn now() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs())
    }

    #[test]
    fn a_phone_plugged_in_during_another_job_says_it_waited() {
        let root = env::temp_dir().join("Galaxy A14_R58M");
        let mut app = plugged(None, &root, 0);
        app.busy.store(true, Ordering::Relaxed);

        app.back_up_by_itself("R58M", "Galaxy A14", None, &look(&root));

        let said = app.auto_said.clone().unwrap_or_default();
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
    fn a_phone_that_backed_itself_up_today_waits_for_tomorrow() {
        let root = env::temp_dir().join("Galaxy A14_R58M");
        let mut app = plugged(None, &root, now());

        app.back_up_by_itself("R58M", "Galaxy A14", None, &look(&root));

        assert!(!app.running());
        let said = app.auto_said.clone().unwrap_or_default();
        assert!(said.contains("already backed up by itself today"), "{said}");
    }

    #[test]
    fn a_phone_low_on_battery_waits() {
        let root = env::temp_dir().join("Galaxy A14_R58M");
        let mut app = plugged(Some(8), &root, 0);

        app.back_up_by_itself("R58M", "Galaxy A14", Some(8), &look(&root));

        assert!(!app.running());
        let said = app.auto_said.clone().unwrap_or_default();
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
    fn unplugging_the_phone_clears_what_its_plug_in_said() {
        let root = env::temp_dir().join("Galaxy A14_R58M");
        let mut app = plugged(None, &root, 0);
        app.auto_said = Some("Galaxy A14 already backed up by itself today.".into());

        app.on_msg(Msg::Phones(Vec::new()));

        assert_eq!(app.auto_said, None);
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

    #[test]
    fn looking_for_phones_goes_on_after_a_look_fails() {
        let mut last = None;

        assert_eq!(new_look(false, &mut last, || 1), Some(1));
        assert_eq!(new_look(false, &mut last, || 1), None);
        assert_eq!(
            new_look(false, &mut last, || -> u8 { panic!("bad answer") }),
            None
        );
        assert_eq!(new_look(false, &mut last, || 1), Some(1));
        assert_eq!(new_look(true, &mut last, || 2), None);
        assert_eq!(new_look(false, &mut last, || 1), Some(1));
    }

    fn summary(name: &str) -> Summary {
        Summary {
            name: name.into(),
            root: PathBuf::from(name),
            files: 1,
            copied: 1,
            errors: Vec::new(),
            data: Vec::new(),
            notes: Vec::new(),
            problems: Vec::new(),
            full: true,
            pick: Pick::default(),
            report_saved: true,
        }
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
        let mut s = summary("One");
        s.problems
            .push(backup::sums_lost(&std::io::Error::other("disk full")));

        assert!(!may_prune(&s));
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
    fn a_phone_that_failed_beside_one_backed_up_is_kept_beside_it() {
        let (result, failed) = backup_outcome(vec![summary("One")], vec!["Two: unplugged".into()]);
        assert_eq!(result.map(|d| d.len()), Ok(1));
        assert_eq!(failed, ["Two: unplugged"]);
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
