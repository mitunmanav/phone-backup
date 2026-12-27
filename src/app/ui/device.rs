use crate::*;

/// Public steps to turn on USB debugging, per phone maker.
pub(crate) const BRANDS: [(&str, &[&str]); 5] = [
    (
        "Samsung",
        &[
            "Settings, About phone, Software information: tap Build number 7 times.",
            "Settings, Developer options: turn on USB debugging. Greyed out? Settings, Security and privacy, Auto Blocker: turn it off, and on again after the backup.",
        ],
    ),
    (
        "Xiaomi, Redmi, POCO",
        &[
            "Settings, About phone: tap OS version (or MIUI version) 7 times.",
            "Settings, Additional settings, Developer options: turn on USB debugging. To restore apps, also turn on Install via USB.",
        ],
    ),
    (
        "OnePlus, OPPO, realme",
        &[
            "Settings, About device (or About phone), Version: tap Build number 7 times.",
            "Settings, System settings (or Additional settings), Developer options: turn on USB debugging.",
        ],
    ),
    (
        "Vivo",
        &[
            "Settings, About phone: tap Software version 7 times.",
            "Settings, System management (or More settings), Developer options: turn on USB debugging.",
        ],
    ),
    (
        "Pixel and others",
        &[
            "Settings, About phone: tap Build number 7 times.",
            "Settings, System, Developer options: turn on USB debugging.",
        ],
    ),
];

/// After "Check again" with no usable adb in the folders looked in.
const NOT_FOUND_YET: &str = "adb is not there yet. Copy the whole platform-tools folder, not only the adb program: adb needs the files beside it.";

/// Says a check of adb is under way, in place of "Check again".
pub(crate) const CHECKING_ADB: &str = "Checking adb…";

pub(crate) fn checking_adb(ui: &mut egui::Ui) {
    ui.add(egui::Spinner::new().size(16.0));
    ui.label(CHECKING_ADB);
}

/// What to say when adb is there but does not start. None when it is ready or missing.
fn adb_trouble(state: &phone::AdbState) -> Option<String> {
    match state {
        phone::AdbState::CannotStart(why) => Some(format!(
            "adb is on this computer, but it could not start: {}. An antivirus or a company rule may block it. Allow it there, or get a new copy.",
            why.trim_end_matches('.')
        )),
        phone::AdbState::TooSlow => Some(
            "adb is on this computer, but it did not answer. Press Check again, or restart the computer."
                .into(),
        ),
        phone::AdbState::Missing | phone::AdbState::Ready => None,
    }
}

/// How to add adb by hand once it is downloaded: `beside` this app, or in the folder shown.
fn by_hand(beside: bool) -> [&'static str; 2] {
    [
        "Open the downloaded zip.",
        if beside {
            "Copy the whole platform-tools folder from it next to this app, then press Check again."
        } else {
            "Copy the whole platform-tools folder from it into the folder below, then press Check again."
        },
    ]
}

impl App {
    /// True when adb is there and starts: the places that only ask that.
    pub(crate) fn adb_ok(&self) -> bool {
        self.adb == phone::AdbState::Ready
    }

    /// What to say when adb is there but does not start. None when it is ready or missing.
    pub(crate) fn adb_trouble(&self) -> Option<String> {
        adb_trouble(&self.adb)
    }

    /// Takes adb's state from a worker. Why a download failed stays until adb is ready: with one
    /// there that does not start, nothing else would say it.
    pub(crate) fn set_adb(&mut self, adb: phone::AdbState) {
        let missing = adb == phone::AdbState::Missing;
        let not_there = self.adb_err.as_deref() == Some(NOT_FOUND_YET);
        self.adb = adb;
        self.adb_gen += 1;
        if self.adb_ok() || not_there && !missing {
            self.adb_err = None;
        }
    }

    /// "Check again": asks adb off the window's thread, then looks for phones again.
    pub(crate) fn check_adb_again(&mut self) {
        self.check_adb_with(phone::adb_state);
    }

    /// [`App::check_adb_again`] with `look` standing in for [`phone::adb_state`]. One check runs
    /// at a time; its answer is dropped if a newer state arrived meanwhile.
    pub(crate) fn check_adb_with(
        &mut self,
        look: impl FnOnce() -> phone::AdbState + Send + 'static,
    ) {
        if self.adb_checking || self.adb_working {
            return;
        }
        self.adb_checking = true;
        self.adb_check += 1;
        let (asked, version) = (self.adb_check, self.adb_gen);
        self.later(look, move |app, r| app.adb_checked(asked, version, r));
        self.lookout.look_again();
    }

    fn adb_checked(&mut self, asked: u64, version: u64, r: Result<phone::AdbState, String>) {
        if asked != self.adb_check {
            return;
        }
        self.adb_checking = false;
        if version != self.adb_gen {
            return;
        }
        match r {
            Ok(adb) => {
                self.set_adb(adb);
                if self.adb_err.is_some() {
                    let missing = self.adb == phone::AdbState::Missing;
                    self.adb_err = missing.then(|| NOT_FOUND_YET.into());
                }
            }
            Err(e) => self.adb_err = Some(e),
        }
    }

    /// "Get adb": downloads it off the window's thread, then asks how adb is now.
    fn get_adb(&mut self) {
        self.get_adb_with(phone::get_adb, phone::adb_state);
    }

    /// [`App::get_adb`] with stand-ins for the download and for asking how adb is afterwards.
    pub(crate) fn get_adb_with(
        &mut self,
        download: impl FnOnce() -> Result<(), String> + Send + 'static,
        state: impl FnOnce() -> phone::AdbState + Send + 'static,
    ) {
        if self.adb_working {
            return;
        }
        self.adb_working = true;
        self.adb_err = None;
        self.sync_lookout();
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        thread::spawn(move || {
            let got = crate::jobs::caught(download).and_then(|r| r);
            let adb = crate::jobs::caught(state).unwrap_or_else(phone::AdbState::CannotStart);
            let _ = tx.send(Event::Msg(0, Msg::GotAdb(got, adb)));
            ctx.request_repaint();
        });
    }

    /// (model, Wi-Fi?) of each ADB phone, and the name of a phone in File transfer mode.
    pub(crate) fn connected(&self) -> (Vec<(String, bool)>, Option<String>) {
        let phones = self.phones.iter().flatten();
        let adb = phones
            .clone()
            .filter_map(|p| match p {
                Phone::Adb { model, wifi, .. } => Some((model.clone(), *wifi)),
                _ => None,
            })
            .collect();
        let mtp = phones.clone().find_map(|p| match p {
            Phone::Mtp { name } => Some(name.clone()),
            _ => None,
        });
        (adb, mtp)
    }

    /// True when more than one phone is in File transfer mode: a backup refuses to guess one.
    pub(crate) fn two_in_file_transfer(&self) -> bool {
        let mtp = self.phones.iter().flatten();
        mtp.filter(|p| matches!(p, Phone::Mtp { .. })).count() > 1
    }

    /// The icon for the ADB device with this serial (a phone unless it is a TV or a watch) and its
    /// size at a phone's `size`: wider glyphs shrink to the phone's width, which layouts assume.
    pub(crate) fn device_icon(&self, serial: Option<&str>, size: f32) -> (&'static str, f32) {
        let form = self.phones.iter().flatten().find_map(|p| match p {
            Phone::Adb {
                serial: s, form, ..
            } if Some(s.as_str()) == serial => Some(*form),
            _ => None,
        });
        match form {
            Some(phone::Form::Tv) => ("\u{E7F4}", size * 0.63),
            Some(phone::Form::Watch) => ("\u{E917}", size * 0.67),
            _ => ("\u{E8EA}", size),
        }
    }

    /// How the phone with this serial stands, in a few words.
    pub(crate) fn phone_note(&self, serial: &str) -> String {
        let found = self.phones.iter().flatten().find_map(|p| match p {
            Phone::Adb {
                serial: s,
                wifi,
                level,
                ..
            } if s == serial => Some((*wifi, *level)),
            _ => None,
        });
        match found {
            Some((false, Some(l))) => format!("{l}% charged"),
            Some((true, Some(l))) => format!("{l}% charged, over Wi-Fi"),
            Some((true, None)) => "Connected over Wi-Fi".into(),
            _ => "Connected by USB cable".into(),
        }
    }

    /// One line for each phone low on battery and not charging.
    pub(crate) fn battery_warnings(&self, ui: &mut egui::Ui, t: &Tokens) {
        let many = self.connected().0.len() > 1;
        let low: Vec<(String, u8)> = self
            .phones
            .iter()
            .flatten()
            .filter_map(|p| match p {
                Phone::Adb {
                    model,
                    battery: Some(b),
                    ..
                } => Some((model.clone(), *b)),
                _ => None,
            })
            .collect();
        for (model, level) in &low {
            let who = if many {
                format!("{model}: battery")
            } else {
                "Battery".into()
            };
            ui.add(
                egui::Label::new(
                    RichText::new(format!(
                        "{who} at {level}% and not charging. Charge the phone so it does not switch off mid-backup."
                    ))
                    .color(t.warning),
                )
                .wrap(),
            );
        }
    }

    /// Connect over Wi-Fi and a report button per phone, drawn by `button`, with how the report
    /// is going.
    pub(crate) fn phone_actions(&mut self, ui: &mut egui::Ui, t: &Tokens) {
        let busy = self.running();
        ui.horizontal_wrapped(|ui| {
            // Only while adb is not ready: once found, checking again would show no change.
            if !self.adb_ok() && !self.adb_working {
                if self.adb_checking {
                    checking_adb(ui);
                } else if quiet(ui, t, "Check again", true).clicked() {
                    self.check_adb_again();
                }
            }
            if quiet(ui, t, "Connect over Wi-Fi…", !busy)
                .on_disabled_hover_text("Wait for the job to finish.")
                .clicked()
            {
                self.wifi_open = true;
            }
            self.report_buttons(ui, t, busy);
        });
        if self.report_working {
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(16.0));
                ui.label("Reading the phone…");
            });
        }
        if let Some(e) = &self.report_err {
            ui.add(egui::Label::new(RichText::new(e).color(t.error)).wrap());
        }
    }

    /// A button per ADB phone to save a page about it, for printing or showing a buyer.
    fn report_buttons(&mut self, ui: &mut egui::Ui, t: &Tokens, busy: bool) {
        let phones: Vec<(String, String)> = self
            .phones
            .iter()
            .flatten()
            .filter_map(|p| match p {
                Phone::Adb { serial, model, .. } => Some((serial.clone(), model.clone())),
                _ => None,
            })
            .collect();
        for (serial, model) in &phones {
            let label = if phones.len() > 1 {
                format!("Save report for {model}…")
            } else {
                "Save phone report…".into()
            };
            if quiet(ui, t, &label, !busy && !self.report_working)
                .on_disabled_hover_text(if busy {
                    "Wait for the job to finish."
                } else {
                    "Reading the phone…"
                })
                .clicked()
            {
                let (start, serial) = (self.dest.clone(), serial.clone());
                self.choose_path(
                    move || {
                        rfd::FileDialog::new()
                            .set_directory(start)
                            .set_file_name("phone-report.txt")
                            .save_file()
                    },
                    move |app, path| app.save_phone_report(serial, path),
                );
            }
        }
    }

    /// Reads the phone with this serial and saves its report at `path`, off the window's thread.
    fn save_phone_report(&mut self, serial: String, path: PathBuf) {
        self.report_working = true;
        self.report_err = None;
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        thread::spawn(move || {
            let r = crate::jobs::caught(|| backup::phone_report(&serial, &path)).and_then(|r| r);
            if r.is_ok() {
                let _ = phone::start_alone(phone::explorer().arg(&path));
            }
            let _ = tx.send(Event::Msg(0, Msg::PhoneReport(r)));
            ctx.request_repaint();
        });
    }

    /// USB debugging only helps once adb is on this computer. Google's terms come before its
    /// download, and the manual route stays for when the download does not work.
    pub(crate) fn adb_missing(&mut self, ui: &mut egui::Ui, t: &Tokens) {
        if self.adb_working {
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(16.0));
                ui.label("Getting adb from Google…");
            });
            return;
        }
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut self.adb_agreed, "I agree to Google's terms");
            ui.hyperlink_to(
                "Read the terms",
                "https://developer.android.com/studio/terms",
            );
        });
        let get = ui
            .add_enabled(
                self.adb_agreed,
                egui::Button::new(phone_backup::by_system!(
                    "Get adb (8 MB)",
                    "Get adb (10 MB)"
                )),
            )
            .on_disabled_hover_text("Agree to Google's terms first");
        if get.clicked() {
            self.get_adb();
        }
        if let Some(e) = &self.adb_err {
            ui.add(egui::Label::new(RichText::new(e).color(t.error)).wrap());
            ui.label("Or add it yourself, with no installer:");
            ui.hyperlink_to(
                "Download Platform Tools",
                "https://developer.android.com/tools/releases/platform-tools",
            );
            // The Store version cannot change its own folder, and Linux never looks beside the
            // program: both are told the folder that is looked in.
            let beside = !disk::is_packaged() && !cfg!(target_os = "linux");
            steps(ui, t, &by_hand(beside));
            if !beside && let Some(dir) = disk::tools_dir() {
                ui.add(egui::Label::new(dir.display().to_string()).selectable(true));
            }
            if self.adb_checking {
                checking_adb(ui);
            } else if quiet(ui, t, "Check again", true).clicked() {
                self.check_adb_again();
            }
        }
    }

    /// The phone maker picker and its steps to turn on USB debugging.
    pub(crate) fn brand_steps(&mut self, ui: &mut egui::Ui, t: &Tokens) {
        egui::ComboBox::from_label("Phone brand")
            .selected_text(BRANDS[self.brand].0)
            .show_ui(ui, |ui| {
                for (i, (name, _)) in BRANDS.iter().enumerate() {
                    ui.selectable_value(&mut self.brand, i, *name);
                }
            });
        steps(ui, t, BRANDS[self.brand].1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jobs::End;
    use std::time::Duration;

    fn app_with(phones: Vec<Phone>) -> App {
        let mut app = App::with(
            egui::Context::default(),
            crate::prefs::Prefs::from_kv(|_| None, std::env::temp_dir()),
        );
        app.phones = Some(phones);
        app
    }

    fn apply_next(app: &mut App) {
        let ev = app
            .rx
            .recv_timeout(Duration::from_secs(30))
            .expect("the worker ends");
        app.on_event(ev);
    }

    #[test]
    fn two_phones_in_file_transfer_mode_are_seen_as_two() {
        let mtp = |name: &str| Phone::Mtp { name: name.into() };

        let two = app_with(vec![mtp("A"), mtp("B")]);
        let one = app_with(vec![mtp("A")]);

        assert!(two.two_in_file_transfer());
        assert!(!one.two_in_file_transfer());
    }

    #[test]
    fn adding_adb_by_hand_asks_for_the_whole_folder() {
        for beside in [true, false] {
            assert!(by_hand(beside)[1].contains("whole platform-tools folder"));
        }
        assert!(by_hand(true)[1].contains("next to this app"));
    }

    #[test]
    fn check_again_answers_even_when_adb_is_still_missing() {
        let mut app = app_with(vec![]);
        app.adb = phone::AdbState::Missing;
        app.adb_err = Some("Cannot save".into());

        app.check_adb_with(|| phone::AdbState::Missing);
        assert!(app.adb_checking, "it shows that it is checking");
        apply_next(&mut app);

        assert!(!app.adb_checking);
        assert_eq!(app.adb, phone::AdbState::Missing);
        assert_eq!(app.adb_err.as_deref(), Some(NOT_FOUND_YET));
    }

    #[test]
    fn check_again_runs_one_at_a_time() {
        let mut app = app_with(vec![]);
        app.adb = phone::AdbState::Missing;
        let (started_tx, started_rx) = mpsc::channel();
        let (go_tx, go_rx) = mpsc::channel::<()>();
        app.check_adb_with(move || {
            started_tx.send(()).unwrap();
            go_rx.recv().unwrap();
            phone::AdbState::Ready
        });
        started_rx.recv_timeout(Duration::from_secs(30)).unwrap();
        let asked = app.adb_check;

        app.check_adb_with(|| panic!("a second check must not run"));
        assert_eq!(app.adb_check, asked);
        assert!(app.adb_checking);

        go_tx.send(()).unwrap();
        apply_next(&mut app);
        assert!(!app.adb_checking);
        assert_eq!(app.adb, phone::AdbState::Ready);
    }

    #[test]
    fn a_late_check_answer_does_not_undo_a_newer_state() {
        let mut app = app_with(vec![]);
        app.adb = phone::AdbState::Missing;
        let (started_tx, started_rx) = mpsc::channel();
        let (go_tx, go_rx) = mpsc::channel::<()>();
        app.check_adb_with(move || {
            started_tx.send(()).unwrap();
            go_rx.recv().unwrap();
            phone::AdbState::Missing
        });
        started_rx.recv_timeout(Duration::from_secs(30)).unwrap();

        app.on_msg(Msg::Phones(Vec::new(), phone::AdbState::TooSlow));
        go_tx.send(()).unwrap();
        apply_next(&mut app);

        assert_eq!(app.adb, phone::AdbState::TooSlow);
        assert!(!app.adb_checking);
    }

    #[test]
    fn getting_adb_succeeded_says_adb_is_ready_and_frees_the_lookout() {
        let mut app = app_with(vec![]);
        app.adb = phone::AdbState::Missing;
        let order = Arc::new(std::sync::Mutex::new(Vec::<&str>::new()));
        let (a, b) = (order.clone(), order.clone());

        app.get_adb_with(
            move || {
                a.lock().unwrap().push("get");
                Ok(())
            },
            move || {
                b.lock().unwrap().push("state");
                phone::AdbState::Ready
            },
        );
        assert!(app.adb_working);
        assert!(app.lookout.is_busy(), "phones wait while adb is got");
        apply_next(&mut app);

        assert!(!app.adb_working);
        assert!(!app.lookout.is_busy(), "looking for phones goes on");
        assert_eq!(app.adb, phone::AdbState::Ready);
        assert!(app.adb_err.is_none());
        assert_eq!(*order.lock().unwrap(), ["get", "state"]);
    }

    #[test]
    fn getting_adb_that_failed_or_panicked_frees_the_lookout_and_says_why() {
        for panicked in [false, true] {
            let mut app = app_with(vec![]);
            app.adb = phone::AdbState::Missing;
            app.get_adb_with(
                move || {
                    if panicked {
                        panic!("download boom");
                    }
                    Err("Cannot save".into())
                },
                || phone::AdbState::Missing,
            );
            assert!(app.lookout.is_busy());
            apply_next(&mut app);

            assert!(!app.adb_working);
            assert!(!app.lookout.is_busy());
            assert_eq!(app.adb, phone::AdbState::Missing);
            let err = app.adb_err.expect("the failure is said");
            assert!(
                err.contains("Cannot save") || err.contains("download boom"),
                "{err}"
            );
        }
    }

    #[test]
    fn a_failed_download_beside_an_adb_that_does_not_start_stays_said() {
        let blocked = || phone::AdbState::CannotStart("Access is denied.".into());
        let mut app = app_with(vec![]);
        app.adb = blocked();
        app.get_adb_with(|| Err("Could not download adb".into()), blocked);
        apply_next(&mut app);
        assert_eq!(app.adb_err.as_deref(), Some("Could not download adb"));

        // The look for phones that follows brings the same state.
        app.set_adb(blocked());
        assert!(app.adb_err.is_some());
        app.check_adb_with(blocked);
        apply_next(&mut app);
        assert!(app.adb_err.is_none(), "asked again, its state is the news");
        assert!(!app.adb_trouble().unwrap().contains(".."));
    }

    #[test]
    fn getting_adb_that_worked_but_does_not_start_shows_its_state_not_an_old_error() {
        let mut app = app_with(vec![]);
        app.adb = phone::AdbState::Missing;
        app.adb_err = Some("old error".into());
        app.get_adb_with(
            || Ok(()),
            || phone::AdbState::CannotStart("Access is denied. (os error 5)".into()),
        );
        apply_next(&mut app);

        assert!(!app.adb_working);
        assert!(!app.lookout.is_busy());
        assert_eq!(
            app.adb,
            phone::AdbState::CannotStart("Access is denied. (os error 5)".into())
        );
        assert!(app.adb_err.is_none(), "the old error is gone");
    }

    #[test]
    fn a_job_ending_while_adb_downloads_keeps_the_lookout_busy_until_it_ends() {
        let mut app = app_with(vec![]);
        assert!(app.begin(Job::Backup));
        let id = app.job_id;
        let (started_tx, started_rx) = mpsc::channel();
        let (go_tx, go_rx) = mpsc::channel::<()>();
        app.get_adb_with(
            move || {
                started_tx.send(()).unwrap();
                go_rx.recv().unwrap();
                Ok(())
            },
            || phone::AdbState::Ready,
        );
        started_rx.recv_timeout(Duration::from_secs(30)).unwrap();

        app.on_event(Event::End(id, End::Backup(Vec::new(), Vec::new())));
        assert!(!app.running());
        assert!(app.lookout.is_busy(), "adb still downloads");

        go_tx.send(()).unwrap();
        apply_next(&mut app);
        assert!(!app.adb_working);
        assert!(!app.lookout.is_busy());
    }

    #[test]
    fn a_backup_can_start_while_adb_downloads_and_keeps_the_lookout_busy() {
        let mut app = app_with(vec![]);
        let (started_tx, started_rx) = mpsc::channel();
        let (go_tx, go_rx) = mpsc::channel::<()>();
        app.get_adb_with(
            move || {
                started_tx.send(()).unwrap();
                go_rx.recv().unwrap();
                Ok(())
            },
            || phone::AdbState::Ready,
        );
        started_rx.recv_timeout(Duration::from_secs(30)).unwrap();
        assert!(app.lookout.is_busy());

        assert!(app.begin(Job::Backup), "Get adb does not block a backup");
        let id = app.job_id;

        go_tx.send(()).unwrap();
        apply_next(&mut app);
        assert_eq!(app.adb, phone::AdbState::Ready);
        assert!(!app.adb_working);
        assert!(app.lookout.is_busy(), "the backup still uses the phone");

        app.on_event(Event::End(id, End::Backup(Vec::new(), Vec::new())));
        assert!(!app.lookout.is_busy());
    }
}
