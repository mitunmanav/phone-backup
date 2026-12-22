use crate::*;

/// Public steps to turn on USB debugging, per phone maker.
pub(crate) const BRANDS: [(&str, &[&str]); 5] = [
    (
        msg!("Samsung"),
        &[
            msg!("Settings, About phone, Software information: tap Build number 7 times."),
            msg!(
                "Settings, Developer options: turn on USB debugging. Greyed out? Settings, Security and privacy, Auto Blocker: turn it off, and on again after the backup."
            ),
        ],
    ),
    (
        msg!("Xiaomi, Redmi, POCO"),
        &[
            msg!("Settings, About phone: tap OS version (or MIUI version) 7 times."),
            msg!(
                "Settings, Additional settings, Developer options: turn on USB debugging. To restore apps, also turn on Install via USB."
            ),
        ],
    ),
    (
        msg!("OnePlus, OPPO, realme"),
        &[
            msg!("Settings, About device (or About phone), Version: tap Build number 7 times."),
            msg!(
                "Settings, System settings (or Additional settings), Developer options: turn on USB debugging."
            ),
        ],
    ),
    (
        msg!("Vivo"),
        &[
            msg!("Settings, About phone: tap Software version 7 times."),
            msg!(
                "Settings, System management (or More settings), Developer options: turn on USB debugging."
            ),
        ],
    ),
    (
        msg!("Pixel and others"),
        &[
            msg!("Settings, About phone: tap Build number 7 times."),
            msg!("Settings, System, Developer options: turn on USB debugging."),
        ],
    ),
];

/// After "Check again" with no usable adb in the folders looked in.
const NOT_FOUND_YET: &str = msg!(
    "adb is not there yet. Copy the whole platform-tools folder, not only the adb program: adb needs the files beside it."
);

/// How to add adb by hand once it is downloaded: `beside` this app, or in the folder shown.
fn by_hand(beside: bool) -> [&'static str; 2] {
    [
        tr("Open the downloaded zip."),
        if beside {
            tr(
                "Copy the whole platform-tools folder from it next to this app, then press Check again.",
            )
        } else {
            tr(
                "Copy the whole platform-tools folder from it into the folder below, then press Check again.",
            )
        },
    ]
}

impl App {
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
            Some((false, Some(l))) => tf!("{}% charged", l),
            Some((true, Some(l))) => tf!("{}% charged, over Wi-Fi", l),
            Some((true, None)) => tr("Connected over Wi-Fi").into(),
            _ => tr("Connected by USB cable").into(),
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
            let said = if many {
                tf!(
                    "{}: battery at {}% and not charging. Charge the phone so it does not switch off mid-backup.",
                    model,
                    level
                )
            } else {
                tf!(
                    "Battery at {}% and not charging. Charge the phone so it does not switch off mid-backup.",
                    level
                )
            };
            ui.add(egui::Label::new(RichText::new(said).color(t.warning)).wrap());
        }
    }

    /// Connect over Wi-Fi and a report button per phone, drawn by `button`, with how the report
    /// is going.
    pub(crate) fn phone_actions(&mut self, ui: &mut egui::Ui, t: &Tokens) {
        let busy = self.running();
        ui.horizontal_wrapped(|ui| {
            // Only while adb is missing: once found, checking again would show no change.
            if !self.adb_ok && quiet(ui, t, tr("Check again"), true).clicked() {
                self.adb_ok = phone::adb_installed();
                self.lookout.look_again();
            }
            if quiet(ui, t, tr("Connect over Wi-Fi…"), !busy)
                .on_disabled_hover_text(tr("Wait for the job to finish."))
                .clicked()
            {
                self.wifi_open = true;
            }
            self.report_buttons(ui, t, busy);
        });
        if self.report_working {
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(16.0));
                ui.label(tr("Reading the phone…"));
            });
        }
        if let Some(e) = &self.report_err {
            ui.add(egui::Label::new(RichText::new(translate(e)).color(t.error)).wrap());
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
                tf!("Save report for {}…", model)
            } else {
                tr("Save phone report…").into()
            };
            if quiet(ui, t, &label, !busy && !self.report_working)
                .on_disabled_hover_text(if busy {
                    tr("Wait for the job to finish.")
                } else {
                    tr("Reading the phone…")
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
                ui.label(tr("Getting adb from Google…"));
            });
            return;
        }
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut self.adb_agreed, tr("I agree to Google's terms"));
            ui.hyperlink_to(
                tr("Read the terms"),
                "https://developer.android.com/studio/terms",
            );
        });
        let get = ui
            .add_enabled(
                self.adb_agreed,
                egui::Button::new(tr(phone_backup::by_system!(
                    "Get adb (8 MB)",
                    "Get adb (10 MB)"
                ))),
            )
            .on_disabled_hover_text(tr("Agree to Google's terms first"));
        if get.clicked() {
            self.adb_working = true;
            self.adb_err = None;
            let (tx, ctx) = (self.tx.clone(), ui.ctx().clone());
            thread::spawn(move || {
                let got = crate::jobs::caught(phone::get_adb).and_then(|r| r);
                let _ = tx.send(Event::Msg(0, Msg::GotAdb(got)));
                ctx.request_repaint();
            });
        }
        if let Some(e) = &self.adb_err {
            ui.add(egui::Label::new(RichText::new(translate(e)).color(t.error)).wrap());
            ui.label(tr("Or add it yourself, with no installer:"));
            ui.hyperlink_to(
                tr("Download Platform Tools"),
                "https://developer.android.com/tools/releases/platform-tools",
            );
            // The Store version cannot change its own folder, and Linux never looks beside the
            // program: both are told the folder that is looked in.
            let beside = !disk::is_packaged() && !cfg!(target_os = "linux");
            steps(ui, t, &by_hand(beside));
            if !beside && let Some(dir) = disk::tools_dir() {
                ui.add(egui::Label::new(dir.display().to_string()).selectable(true));
            }
            if quiet(ui, t, tr("Check again"), true).clicked() {
                self.adb_ok = phone::adb_installed();
                if self.adb_ok {
                    self.adb_err = None;
                } else {
                    self.adb_err = Some(tr(NOT_FOUND_YET).into());
                }
                self.lookout.look_again();
            }
        }
    }

    /// The phone maker picker and its steps to turn on USB debugging.
    pub(crate) fn brand_steps(&mut self, ui: &mut egui::Ui, t: &Tokens) {
        egui::ComboBox::from_label(tr("Phone brand"))
            .selected_text(tr(BRANDS[self.brand].0))
            .show_ui(ui, |ui| {
                for (i, (name, _)) in BRANDS.iter().enumerate() {
                    ui.selectable_value(&mut self.brand, i, tr(name));
                }
            });
        let list: Vec<&str> = BRANDS[self.brand].1.iter().map(|s| tr(s)).collect();
        steps(ui, t, &list);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app_with(phones: Vec<Phone>) -> App {
        let mut app = App::with(
            egui::Context::default(),
            crate::prefs::Prefs::from_kv(|_| None, std::env::temp_dir()),
        );
        app.phones = Some(phones);
        app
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
}
