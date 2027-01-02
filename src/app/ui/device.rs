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
pub(crate) const NOT_FOUND_YET: &str = "adb is not there yet. Copy the whole platform-tools folder, not only the adb program: adb needs the files beside it.";

pub(crate) const GET_ADB: &str = phone_backup::by_system!("Get adb (8 MB)", "Get adb (10 MB)");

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

    /// Takes adb's state from the look. Why a download failed stays until adb is ready: with one
    /// there that does not start, nothing else would say it.
    pub(crate) fn set_adb(&mut self, adb: phone::AdbState) {
        let missing = adb == phone::AdbState::Missing;
        let not_there = self.adb_err.as_deref() == Some(NOT_FOUND_YET);
        self.adb = adb;
        if self.adb_ok() || not_there && !missing {
            self.adb_err = None;
        }
    }

    /// "Check again": tells the look to look now and answer about adb in any case. Never while
    /// a job, a tool or "Get adb" holds the look, so the answer cannot wait for ever.
    pub(crate) fn check_adb_again(&mut self) {
        if self.adb_checking || self.lookout.is_busy() {
            return;
        }
        self.adb_checking = true;
        self.adb_check_pressed = true;
        self.lookout.ask_adb();
    }

    /// "Get adb": downloads it off the window's thread. The look then answers about adb.
    pub(crate) fn get_adb(&mut self) {
        self.get_adb_with(phone::get_adb);
    }

    /// [`App::get_adb`] with a stand-in for the download.
    pub(crate) fn get_adb_with(
        &mut self,
        download: impl FnOnce() -> Result<(), String> + Send + 'static,
    ) {
        if self.adb_working || self.adb_checking {
            return;
        }
        self.adb_working = true;
        self.adb_err = None;
        self.sync_lookout();
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        thread::spawn(move || {
            let got = crate::jobs::caught(download).and_then(|r| r);
            let _ = tx.send(Event::Msg(0, Msg::GotAdb(got)));
            ctx.request_repaint();
        });
    }

    /// "Check again", or "Checking adb…" while the look answers. Off, with what the other
    /// buttons say, while a job, a tool or "Get adb" holds the look.
    pub(crate) fn check_adb_button(&mut self, ui: &mut egui::Ui, t: &Tokens) {
        if self.adb_checking {
            checking_adb(ui);
        } else if quiet(ui, t, "Check again", !self.lookout.is_busy())
            .on_disabled_hover_text(WAIT_FOR_JOB)
            .clicked()
        {
            self.check_adb_again();
        }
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
            Phone::Mtp { name, .. } => Some(name.clone()),
            _ => None,
        });
        (adb, mtp)
    }

    /// The phone in File transfer mode, by its name and the serial that tells two of that name
    /// apart.
    pub(crate) fn mtp_phone(&self) -> Option<(String, Option<String>)> {
        self.phones.iter().flatten().find_map(|p| match p {
            Phone::Mtp { name, serial } => Some((name.clone(), serial.clone())),
            _ => None,
        })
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
        // Once the page's job is done, a low battery can no longer cut it short.
        if self.page_done() {
            return;
        }
        let during = match self.tab {
            Tab::Restore => "the restore",
            Tab::Transfer => "the transfer",
            _ => "the backup",
        };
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
                        "{who} at {level}% and not charging. Charge the phone so it does not switch off during {during}."
                    ))
                    .color(t.warning),
                )
                .wrap(),
            );
        }
    }

    /// Whether the job of the page shown has finished.
    fn page_done(&self) -> bool {
        let finished = match self.tab {
            Tab::Backup => matches!(self.result, Some(Ok(_))),
            _ => matches!(self.restore_msg, Some(Ok(_))),
        };
        finished && !self.busy.load(Ordering::Relaxed)
    }

    /// Connect over Wi-Fi and a report button per phone, drawn by `button`, with how the report
    /// is going.
    pub(crate) fn phone_actions(&mut self, ui: &mut egui::Ui, t: &Tokens) {
        let busy = self.running();
        ui.horizontal_wrapped(|ui| {
            // Only while adb is not ready: once found, checking again would show no change.
            if !self.adb_ok() && !self.adb_working {
                self.check_adb_button(ui, t);
            }
            if quiet(ui, t, "Connect over Wi-Fi…", !busy)
                .on_disabled_hover_text(WAIT_FOR_JOB)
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
                    WAIT_FOR_JOB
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
    pub(crate) fn adb_missing(&mut self, ui: &mut egui::Ui) {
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
    }

    /// The button that gets adb, once Google's terms are agreed to.
    pub(crate) fn get_adb_button(&mut self, ui: &mut egui::Ui, t: &Tokens) {
        if self.adb_working {
            return;
        }
        let why = if self.adb_checking {
            CHECKING_ADB
        } else {
            "Agree to Google's terms first"
        };
        if quiet(ui, t, GET_ADB, self.can_get_adb())
            .on_disabled_hover_text(why)
            .clicked()
        {
            self.get_adb();
        }
    }

    pub(crate) fn can_get_adb(&self) -> bool {
        self.adb_agreed && !self.adb_checking && !self.adb_working
    }

    /// Why getting adb failed, and how to add it by hand.
    pub(crate) fn adb_failed(&mut self, ui: &mut egui::Ui, t: &Tokens) {
        if self.adb_working {
            return;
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
    use crate::on_screen::Window;
    use std::time::Duration;

    fn app_with(phones: Vec<Phone>) -> App {
        let mut app = App::with(
            egui::Context::default(),
            crate::prefs::Prefs::from_kv(|_| None, std::env::temp_dir()),
        );
        app.phones = Some(phones);
        app
    }

    #[test]
    fn the_battery_warning_names_the_job_and_goes_when_it_is_done() {
        let warned = |tab, done: bool| {
            let mut app = app_with(Vec::new());
            let ctx = app.ctx.clone();
            assert!(app.apply_fixture(&ctx, "worst").is_empty());
            app.tab = tab;
            app.result = done.then(|| Ok(Vec::new()));
            app.restore_msg = done.then(|| Ok(("Copied 3 files.".into(), 0)));
            let window = Window::of(&mut app, vec2(960.0, 1600.0));
            let warning = window.find("not charging").map(|w| w.text.clone());
            warning
        };

        for (tab, job) in [
            (Tab::Backup, "switch off during the backup."),
            (Tab::Restore, "switch off during the restore."),
            (Tab::Transfer, "switch off during the transfer."),
        ] {
            assert!(warned(tab, false).is_some_and(|w| w.ends_with(job)));
            assert_eq!(warned(tab, true), None);
        }
    }

    fn apply_next(app: &mut App) {
        let ev = app
            .rx
            .recv_timeout(Duration::from_secs(30))
            .expect("the worker ends");
        app.on_event(ev);
    }

    /// Starts a download that blocks until the returned sender sends, and waits until it began.
    fn downloading(app: &mut App) -> mpsc::Sender<()> {
        let (started_tx, started_rx) = mpsc::channel();
        let (go_tx, go_rx) = mpsc::channel::<()>();
        app.get_adb_with(move || {
            started_tx.send(()).unwrap();
            go_rx.recv().unwrap();
            Ok(())
        });
        started_rx.recv_timeout(Duration::from_secs(30)).unwrap();
        go_tx
    }

    #[test]
    fn two_phones_in_file_transfer_mode_are_seen_as_two() {
        let mtp = |name: &str| Phone::Mtp {
            name: name.into(),
            serial: None,
        };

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
    fn check_again_asks_the_look_to_answer_in_any_case_twice() {
        let mut app = app_with(vec![]);
        app.adb = phone::AdbState::Missing;
        app.adb_err = Some("Cannot save".into());

        for _ in 0..2 {
            app.check_adb_again();
            assert!(app.adb_checking, "it shows that it is checking");
            assert!(app.lookout.take_ask_adb(), "the look is told to answer");
            app.on_msg(Msg::Adb(phone::AdbState::Missing, true));

            assert!(!app.adb_checking);
            assert_eq!(app.adb, phone::AdbState::Missing);
            assert_eq!(app.adb_err.as_deref(), Some(NOT_FOUND_YET));
        }
    }

    #[test]
    fn check_again_while_the_look_is_answering_asks_no_second_time() {
        let mut app = app_with(vec![]);
        app.adb = phone::AdbState::Missing;

        app.check_adb_again();
        assert!(app.lookout.take_ask_adb());
        app.check_adb_again();

        assert!(app.adb_checking);
        assert!(
            !app.lookout.take_ask_adb(),
            "one check waits for one answer"
        );
        app.on_msg(Msg::Adb(phone::AdbState::TooSlow, true));
        assert!(!app.adb_checking);
        assert_eq!(app.adb, phone::AdbState::TooSlow);
    }

    #[test]
    fn an_answer_of_a_look_begun_before_does_not_end_a_check() {
        let mut app = app_with(vec![]);
        app.adb = phone::AdbState::TooSlow;
        app.get_adb_with(|| Ok(()));
        apply_next(&mut app);

        app.on_msg(Msg::Adb(phone::AdbState::Missing, false));
        assert!(app.adb_checking, "the look has not told of the new adb yet");

        app.on_msg(Msg::Adb(phone::AdbState::Ready, true));
        assert!(!app.adb_checking && app.adb_ok());
    }

    #[test]
    fn check_again_does_nothing_while_a_job_a_tool_or_get_adb_holds_the_look() {
        for busy in 0..3 {
            let mut app = app_with(vec![]);
            app.adb = phone::AdbState::Missing;
            match busy {
                0 => {
                    assert!(app.begin(Job::Backup));
                }
                1 => {
                    app.tool_busy = Some("phone");
                    app.sync_lookout();
                }
                _ => {
                    app.adb_working = true;
                    app.sync_lookout();
                }
            }
            assert!(app.lookout.is_busy());

            app.check_adb_again();

            assert!(!app.adb_checking, "{busy}");
            assert!(!app.lookout.take_ask_adb(), "{busy}");
            match busy {
                0 => app.busy.store(false, Ordering::Relaxed),
                1 => app.tool_busy = None,
                _ => app.adb_working = false,
            }
        }
    }

    #[test]
    fn get_adb_refuses_while_adb_is_being_checked() {
        let mut app = app_with(vec![]);
        app.adb = phone::AdbState::Missing;
        app.check_adb_again();

        app.get_adb_with(|| panic!("must not download while adb is being checked"));

        assert!(!app.adb_working);
        assert!(app.rx.try_recv().is_err());
        app.on_msg(Msg::Adb(phone::AdbState::Missing, true));
        app.get_adb_with(|| Ok(()));
        assert!(app.adb_working);
        apply_next(&mut app);
        assert!(!app.adb_working);
    }

    #[test]
    fn getting_adb_succeeded_asks_the_look_to_answer_and_frees_it() {
        let mut app = app_with(vec![]);
        app.adb = phone::AdbState::Missing;
        app.get_adb_with(|| Ok(()));
        assert!(app.adb_working);
        assert!(app.lookout.is_busy(), "phones wait while adb is got");
        apply_next(&mut app);

        assert!(!app.adb_working);
        assert!(!app.lookout.is_busy(), "looking for phones goes on");
        assert_eq!(
            app.adb,
            phone::AdbState::Missing,
            "the look has not answered"
        );
        assert!(app.adb_checking);
        assert!(app.lookout.take_ask_adb(), "the look answers about adb");
        app.on_msg(Msg::Adb(phone::AdbState::Ready, true));
        assert_eq!(app.adb, phone::AdbState::Ready);
        assert!(app.adb_err.is_none());
        assert!(!app.adb_checking);
    }

    #[test]
    fn getting_adb_that_failed_or_panicked_frees_the_lookout_and_says_why() {
        for panicked in [false, true] {
            let mut app = app_with(vec![]);
            app.adb = phone::AdbState::Missing;
            app.get_adb_with(move || {
                if panicked {
                    panic!("download boom");
                }
                Err("Cannot save".into())
            });
            assert!(app.lookout.is_busy());
            apply_next(&mut app);

            assert!(!app.adb_working);
            assert!(!app.lookout.is_busy());
            assert!(app.adb_checking, "the look answers for adb");
            assert!(app.lookout.take_ask_adb());
            let err = app.adb_err.clone().expect("the failure is said");
            assert!(
                err.contains("Cannot save") || err.contains("download boom"),
                "{err}"
            );
            app.on_msg(Msg::Adb(phone::AdbState::Missing, true));
            assert!(!app.adb_checking);
            assert_eq!(app.adb_err.as_deref(), Some(err.as_str()));
        }
    }

    #[test]
    fn a_failed_download_beside_an_adb_that_does_not_start_stays_said() {
        let blocked = || phone::AdbState::CannotStart("Access is denied.".into());
        let mut app = app_with(vec![]);
        app.adb = blocked();
        app.get_adb_with(|| Err("Could not download adb".into()));
        apply_next(&mut app);
        assert_eq!(app.adb_err.as_deref(), Some("Could not download adb"));

        // The look for phones that follows brings the same state.
        app.on_msg(Msg::Adb(blocked(), true));
        assert_eq!(
            app.adb_err.as_deref(),
            Some("Could not download adb"),
            "the download error stays"
        );
        app.check_adb_again();
        app.on_msg(Msg::Adb(blocked(), true));
        assert!(app.adb_err.is_none(), "asked again, its state is the news");
        assert!(!app.adb_trouble().unwrap().contains(".."));
    }

    #[test]
    fn getting_adb_that_worked_but_does_not_start_shows_its_state_not_an_old_error() {
        let mut app = app_with(vec![]);
        app.adb = phone::AdbState::Missing;
        app.adb_err = Some("old error".into());
        app.get_adb_with(|| Ok(()));
        apply_next(&mut app);
        app.on_msg(Msg::Adb(
            phone::AdbState::CannotStart("Access is denied. (os error 5)".into()),
            true,
        ));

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
        let go_tx = downloading(&mut app);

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
        let go_tx = downloading(&mut app);
        assert!(app.lookout.is_busy());

        assert!(app.begin(Job::Backup), "Get adb does not block a backup");
        let id = app.job_id;

        go_tx.send(()).unwrap();
        apply_next(&mut app);
        assert!(!app.adb_working);
        assert!(app.lookout.is_busy(), "the backup still uses the phone");
        app.on_msg(Msg::Adb(phone::AdbState::Ready, true));
        assert_eq!(app.adb, phone::AdbState::Ready);

        app.on_event(Event::End(id, End::Backup(Vec::new(), Vec::new())));
        assert!(!app.lookout.is_busy());
    }

    #[test]
    fn a_tool_and_a_download_that_overlap_keep_the_lookout_busy_until_both_end() {
        for download_first in [true, false] {
            let mut app = app_with(vec![]);
            let go_tx = downloading(&mut app);
            let (tool_started_tx, tool_started_rx) = mpsc::channel();
            let (tool_go_tx, tool_go_rx) = mpsc::channel::<()>();
            app.run_tool("phone", move |_| {
                tool_started_tx.send(()).unwrap();
                tool_go_rx.recv().unwrap();
                tools::Done::Text(Ok("done".into()))
            });
            tool_started_rx
                .recv_timeout(Duration::from_secs(30))
                .unwrap();
            assert!(app.lookout.is_busy());

            if download_first {
                go_tx.send(()).unwrap();
                apply_next(&mut app);
                assert!(app.lookout.is_busy(), "the tool still works on the phone");
                tool_go_tx.send(()).unwrap();
                let done = app.tool_rx.recv_timeout(Duration::from_secs(30)).unwrap();
                app.on_tool(done);
                assert!(!app.lookout.is_busy());
            } else {
                tool_go_tx.send(()).unwrap();
                let done = app.tool_rx.recv_timeout(Duration::from_secs(30)).unwrap();
                app.on_tool(done);
                assert!(app.lookout.is_busy(), "adb still downloads");
                go_tx.send(()).unwrap();
                apply_next(&mut app);
                assert!(!app.lookout.is_busy());
            }
        }
    }
}
