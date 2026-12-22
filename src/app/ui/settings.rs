use crate::*;

/// Above Settings opened while a job runs.
pub(crate) const SETTINGS_WAIT: &str =
    msg!("A job is running. Settings can be looked at now and changed when it ends.");

/// The switch that keeps Phone Backup Helper on the phone between backups, and its line.
const KEEP_HELPER: &str = msg!("Keep the helper app on the phone between backups");
const KEEP_HELPER_NOTE: &str = msg!(
    "Phone Backup Helper stays on the phone after a backup of contacts, calls, messages or calendar, so the next one needs no new install. Off: it is removed after each backup."
);

/// The text sizes Settings offers, in percent of the usual size.
const TEXT_SIZES: [u16; 5] = [100, 125, 150, 175, 200];

impl App {
    fn change_folder(&mut self) {
        let start = self.dest.clone();
        self.choose_path(
            move || rfd::FileDialog::new().set_directory(start).pick_folder(),
            |app, dir| {
                app.dest = dir.clone();
                app.scan(&dir);
            },
        );
    }

    /// Writes the diagnostics to `path`, off the window's thread: asking adb about phones can
    /// take seconds, or hang.
    fn save_diagnostics(&mut self, path: PathBuf) {
        self.diag_working = true;
        self.diag_err = None;
        let dest = self.dest.clone();
        let file = path.clone();
        self.later(
            move || disk::write_whole(&file, backup::diagnostics(&dest).as_bytes()),
            move |app, r| {
                app.diag_working = false;
                match r.and_then(|r| r.map_err(|e| e.to_string())) {
                    Ok(()) => {
                        let _ = phone::start_alone(phone::explorer().arg(&path));
                    }
                    Err(e) => app.diag_err = Some(tf!("Could not save it: {}", e)),
                }
            },
        );
    }

    /// The backup folder in a read-only box, with Change… beside it.
    pub(crate) fn folder_row(&mut self, ui: &mut egui::Ui, t: &Tokens) {
        let busy = self.running();
        if ui
            .add_enabled(!busy, egui::Button::new(tr("Change…")))
            .on_disabled_hover_text(tr("Wait for the job to finish"))
            .clicked()
        {
            self.change_folder();
        }
        egui::Frame::new()
            .fill(t.field)
            .stroke(Stroke::new(1.0, t.line))
            .corner_radius(4)
            .inner_margin(egui::Margin::symmetric(10, 6))
            .show(ui, |ui| {
                ui.set_max_width(ui.available_width().min(280.0));
                let full = self.dest.display().to_string();
                ui.add(egui::Label::new(short_path(ui, &full)).truncate())
                    .on_hover_text(&full);
            });
    }

    /// Stronger colours for eyes that need them: as the system asks, or as chosen here.
    fn high_contrast(&mut self, ui: &mut egui::Ui, t: &Tokens) {
        ui.label(txt(tr("High contrast"), 13.0, 400.0, t.muted));
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 2.0);
            for (choice, name) in [
                (
                    None,
                    tr(phone_backup::by_system!(
                        "As Windows says",
                        "As the system says"
                    )),
                ),
                (Some(true), tr("On")),
                (Some(false), tr("Off")),
            ] {
                if chip(ui, t, "", name, self.contrast == choice, 0.0) {
                    self.contrast = choice;
                    apply_look(ui.ctx(), choice, system_contrast());
                }
            }
        });
    }

    /// The words of the app: the system's language when the app has it, or one chosen here.
    fn language(&mut self, ui: &mut egui::Ui, t: &Tokens) {
        ui.label(txt(tr("Language"), 13.0, 400.0, t.muted));
        let system = tr(phone_backup::by_system!(
            "As Windows says",
            "As the system says"
        ));
        let name = |code: Option<&str>| {
            let own = lang::LANGS.iter().find(|l| Some(l.code) == code);
            own.map_or(system, |l| l.name)
        };
        let was = self.language;
        let list = egui::ComboBox::from_id_salt("language")
            .selected_text(name(was))
            .width(200.0)
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut self.language, None, system);
                for l in &lang::LANGS {
                    ui.selectable_value(&mut self.language, Some(l.code), l.name);
                }
            });
        named(&list.response, tr("Language"));
        if self.language != was {
            lang::speak(self.language);
        }
        if lang::spoken() != 0 {
            let note = tr(
                "This translation is new, and no native speaker has read all of it yet. The details of some problems are still in English.",
            );
            ui.add(egui::Label::new(txt(note, 12.0, 400.0, t.muted)).wrap());
            ui.hyperlink_to(tr("Suggest a better word"), super::shell::BUG_FORM);
        }
    }

    /// How big the words and everything beside them are: as the window's size asks, or the size
    /// chosen here, which stays whatever the window's size.
    fn text_size(&mut self, ui: &mut egui::Ui, t: &Tokens) {
        ui.label(txt(tr("Text size"), 13.0, 400.0, t.muted));
        let now = (ui.ctx().zoom_factor() * 100.0).round() as u16;
        let auto = self.auto_zoom.is_some();
        let mut pick = None;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 2.0);
            if chip(ui, t, "", tr("Automatic"), auto, 0.0) {
                pick = Some(None);
            }
            for size in TEXT_SIZES {
                if chip(ui, t, "", &lang::percent(size), !auto && now == size, 0.0) {
                    pick = Some(Some(size));
                }
            }
        });
        let note = if auto {
            tr("Grows a little with a big window. Ctrl and + or - work too.").to_string()
        } else {
            tf!("{} % in every window. Ctrl and + or - work too.", now)
        };
        ui.add(egui::Label::new(txt(&note, 12.0, 400.0, t.muted)).wrap());
        if let Some(size) = pick {
            self.set_text_size(ui.ctx(), size);
        }
    }

    /// Things you set on the left; facts and links, which are not settings, on the right.
    /// Settings are read-only while a job runs: a change of folder or tools mid-job could pull
    /// the job's ground away, so they wait for it to end. Help, Privacy and License still open.
    pub(crate) fn settings_page(&mut self, ui: &mut egui::Ui, t: &Tokens) {
        let busy = self.running();
        if busy {
            ui.add(egui::Label::new(txt(tr(SETTINGS_WAIT), 13.0, 600.0, t.ink)).wrap());
            ui.add_space(10.0);
        }
        self.settings_body(ui, t, busy);
    }

    fn settings_body(&mut self, ui: &mut egui::Ui, t: &Tokens, busy: bool) {
        let w = ui.available_width();
        if w >= 640.0 {
            let side = (w * 0.3).clamp(240.0, 380.0);
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 28.0;
                ui.allocate_ui(vec2(w - side - 28.0, 0.0), |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    ui.vertical(|ui| ui.add_enabled_ui(!busy, |ui| self.settings_rows(ui, t)));
                });
                ui.allocate_ui(vec2(side, 0.0), |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    ui.vertical(|ui| self.settings_side(ui, t, busy));
                });
            });
        } else {
            ui.add_enabled_ui(!busy, |ui| self.settings_rows(ui, t));
            ui.add_space(12.0);
            self.settings_side(ui, t, busy);
        }
    }

    fn settings_rows(&mut self, ui: &mut egui::Ui, t: &Tokens) {
        let busy = self.running();
        let free = self.free_space();
        let free = free.map_or(String::new(), |f| {
            tf!(concat!("{} free on ", phone_backup::this_pc!()), size(f))
        });
        let full = self.dest.display().to_string();
        // Under 400 inside its frame a plate wraps its words, so only the wide one needs a cut.
        let room = ui.available_width() - 150.0;
        let title = if room < 278.0 {
            tf!("Backups go to {}", short_path(ui, &full))
        } else {
            cut_middle(ui, &tf!("Backups go to {}", full), 13.0, 400.0, room)
        };
        let mut change = false;
        plate(ui, t, "\u{E8B7}", &title, &free, |ui| {
            change = quiet(ui, t, tr("Change…"), !busy)
                .on_disabled_hover_text(tr("Wait for the job to finish."))
                .clicked();
        });
        if change {
            self.change_folder();
        }

        plate_frame(t).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(txt(tr("Look"), 13.0, 600.0, t.ink));
            ui.add_space(10.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(12.0, 12.0);
                let now = ui.ctx().options(|o| o.theme_preference);
                for (value, name, kinds) in [
                    (
                        egui::ThemePreference::System,
                        tr(phone_backup::by_system!(
                            "Follow Windows",
                            "Follow the system"
                        )),
                        &[false, true][..],
                    ),
                    (egui::ThemePreference::Light, tr("Light"), &[false][..]),
                    (egui::ThemePreference::Dark, tr("Dark"), &[true][..]),
                ] {
                    if theme_card(ui, t, name, kinds, now == value) {
                        // egui saves this with the window size, so it is remembered.
                        ui.ctx().set_theme(value);
                        apply_look(ui.ctx(), self.contrast, system_contrast());
                    }
                }
            });
            ui.add_space(10.0);
            self.high_contrast(ui, t);
            if ui.visuals().dark_mode && !contrast_on() {
                ui.add_space(10.0);
                let mut grey = GREY.load(Ordering::Relaxed);
                ui.horizontal(|ui| {
                    ui.label(txt(tr("Darkness"), 13.0, 400.0, t.muted));
                    ui.spacing_mut().slider_width = (ui.available_width() - 110.0).max(80.0);
                    let slider = egui::Slider::new(&mut grey, 0..=GREY_MAX)
                        .show_value(false)
                        .trailing_fill(true);
                    if ui.add(slider).changed() {
                        GREY.store(grey, Ordering::Relaxed);
                        apply_look(ui.ctx(), self.contrast, system_contrast());
                    }
                    let word = if grey == 0 {
                        tr("Pure black")
                    } else {
                        tr("Dark grey")
                    };
                    ui.label(txt(word, 13.0, 400.0, t.ink));
                });
            }
            ui.add_space(10.0);
            self.text_size(ui, t);
            ui.add_space(10.0);
            self.language(ui, t);
        });
        ui.add_space(6.0);

        plate_frame(t).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.set_min_height(36.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let r = egui::ComboBox::from_id_salt("keep")
                        .selected_text(tr(KEEP[self.keep].0))
                        .show_ui(ui, |ui| {
                            for (i, (name, ..)) in KEEP.iter().enumerate() {
                                ui.selectable_value(&mut self.keep, i, tr(name));
                            }
                        });
                    named(&r.response, tr("Older versions to keep"));
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.label(txt(tr("Older versions to keep"), 13.0, 600.0, t.ink));
                    });
                });
            });
            ui.add(
                egui::Label::new(txt(
                    tr("Each backup keeps the copies it replaces, so you can go back to an earlier backup. Fewer versions use less space. The latest copy of every file always stays."),
                    12.0,
                    400.0,
                    t.muted,
                ))
                .wrap(),
            );
        });
        ui.add_space(6.0);

        self.cloud_plate(ui, t);

        plate_frame(t).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.set_min_height(36.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let label = tr("Sound when a job ends");
                    if switch(ui, t, self.sound, label) {
                        self.sound = !self.sound;
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.label(txt(label, 13.0, 600.0, t.ink));
                    });
                });
            });
            if self.sound {
                // Even columns, so the choices line up. A click plays it.
                let w = ui.available_width();
                let cols: usize = if w >= 736.0 {
                    6
                } else if w >= 364.0 {
                    3
                } else {
                    2
                };
                let cell = (w - 8.0 * (cols as f32 - 1.0)) / cols as f32;
                for (row, names) in sound::SOUNDS.chunks(cols).enumerate() {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        for (k, (name, _)) in names.iter().enumerate() {
                            let i = row * cols + k;
                            if chip(ui, t, "\u{E768}", tr(name), self.sound_pick == i, cell) {
                                self.sound_pick = i;
                                sound::play_sound(sound::SOUNDS[i].1);
                            }
                        }
                    });
                }
            }
        });
        ui.add_space(6.0);

        plate_frame(t).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.set_min_height(36.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if switch(ui, t, self.pick.keep_helper, tr(KEEP_HELPER)) {
                        self.pick.keep_helper = !self.pick.keep_helper;
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.add(egui::Label::new(txt(tr(KEEP_HELPER), 13.0, 600.0, t.ink)).wrap());
                    });
                });
            });
            ui.add(egui::Label::new(txt(tr(KEEP_HELPER_NOTE), 12.0, 400.0, t.muted)).wrap());
        });
        ui.add_space(6.0);

        plate_frame(t).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(txt(tr("Phone connection tool (adb)"), 13.0, 600.0, t.ink));
            let note = if self.adb_ok {
                tr("Found. Apps, contacts and messages can be backed up over USB debugging.")
            } else {
                tr("Not found. Photos and files still back up in File transfer mode. Apps, contacts and messages need it.")
            };
            ui.add(egui::Label::new(txt(note, 12.0, 400.0, t.muted)).wrap());
            ui.add_space(8.0);
            if !self.adb_ok {
                self.adb_missing(ui, t);
                ui.add_space(4.0);
            }
            self.phone_actions(ui, t);
        });
    }

    /// The app itself, then where to get help.
    fn settings_side(&mut self, ui: &mut egui::Ui, t: &Tokens, busy: bool) {
        ui.spacing_mut().item_spacing.y = 0.0;
        let muted = |ui: &mut egui::Ui, s: &str| {
            ui.add(egui::Label::new(txt(s, 12.0, 400.0, t.muted)).wrap());
        };
        let logo = self.logo_id(ui.ctx());
        plate_frame(t).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(egui::Vec2::splat(48.0), egui::Sense::hover());
                ui.painter().image(
                    logo,
                    r,
                    Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
                    Color32::WHITE,
                );
                ui.vertical(|ui| {
                    ui.label(txt("Phone Backup", 15.0, 600.0, t.ink));
                    let version = tf!("Version {}", env!("CARGO_PKG_VERSION"));
                    ui.label(txt(&version, 12.0, 400.0, t.muted));
                    if super::shell::TEST_VERSION {
                        ui.label(txt(tr("Test version for Linux"), 12.0, 600.0, t.accent));
                    }
                });
            });
            ui.add_space(8.0);
            muted(
                ui,
                tr("Free software. No account, no ads, and none of your data comes to us."),
            );
            ui.add_space(6.0);
            if let Some(note) = store_updates_note(disk::is_packaged()) {
                muted(ui, note);
                ui.add_space(6.0);
            } else if ui
                .add_enabled_ui(!busy, |ui| {
                    side_row(ui, t, "\u{E895}", tr("Check for updates"))
                })
                .inner
                && !self.update_working
            {
                self.update_working = true;
                self.update = None;
                let (tx, ctx) = (self.tx.clone(), ui.ctx().clone());
                thread::spawn(move || {
                    let found = crate::jobs::caught(phone::check_update).and_then(|r| r);
                    let _ = tx.send(Event::Msg(0, Msg::Update(found)));
                    ctx.request_repaint();
                });
            }
            if self.update_working {
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new().size(16.0));
                    muted(ui, tr("Asking GitHub…"));
                });
            }
            match &self.update {
                Some(Ok(None)) => muted(ui, tr("You have the newest version.")),
                Some(Ok(Some(v))) => muted(ui, &tf!("Version {} is out.", v)),
                Some(Err(e)) => {
                    ui.add(egui::Label::new(txt(&translate(e), 12.0, 400.0, t.error)).wrap());
                }
                None => {}
            }
            if matches!(self.update, Some(Ok(Some(_)) | Err(_))) {
                ui.hyperlink_to(
                    tr("Go to the download page"),
                    concat!(env!("CARGO_PKG_REPOSITORY"), "/releases/latest"),
                );
            }
            if side_row(ui, t, "\u{E72E}", tr("What it never does")) {
                self.go(Tab::Never);
            }
            if side_row(ui, t, "\u{EA18}", tr("Privacy")) {
                self.go(Tab::Privacy);
            }
            if side_row(ui, t, "\u{E8A5}", tr("License")) {
                self.go(Tab::License);
            }
            if side_row(ui, t, "\u{E943}", tr("Source code")) {
                ui.ctx()
                    .open_url(egui::OpenUrl::new_tab(env!("CARGO_PKG_REPOSITORY")));
            }
        });
        ui.add_space(12.0);
        plate_frame(t).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(txt(tr("Need help?"), 13.0, 600.0, t.ink));
            ui.add_space(6.0);
            if side_row(ui, t, "\u{E88E}", tr("Turn on USB debugging")) {
                self.help_from = Tab::Settings;
                self.go(Tab::Help);
            }
            if side_row(ui, t, "\u{E713}", tr("Keyboard shortcuts")) {
                self.go(Tab::Keys);
            }
            if ui
                .add_enabled_ui(!busy, |ui| side_row(ui, t, "\u{E897}", tr("Show the intro")))
                .inner
            {
                self.intro = Some(0);
                self.tab_at = Instant::now();
            }
            // Asking adb about phones can take seconds, or hang: off the window's thread.
            if self.diag_working {
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new().size(16.0));
                    ui.label(tr("Saving diagnostics…"));
                });
            } else if self.running() {
                // It asks adb about the phones, which a job may be using.
                muted(ui, tr("Save diagnostics is ready when the job ends."));
            } else if side_row(ui, t, "\u{E9D9}", tr("Save diagnostics…")) {
                self.choose_path(
                    || {
                        rfd::FileDialog::new()
                            .set_file_name("phone-backup-diagnostics.txt")
                            .save_file()
                    },
                    |app, path| app.save_diagnostics(path),
                );
            }
            if let Some(e) = &self.diag_err {
                ui.add(egui::Label::new(RichText::new(translate(e)).color(t.error)).wrap());
            }
            muted(
                ui,
                tr("Diagnostics are a text file of versions and connected phones. Read it before you share it."),
            );
        });
    }
}

/// The Store version is updated by the Microsoft Store, so it offers no update check or download
/// link: this note instead. None for the GitHub exe, which checks GitHub itself.
fn store_updates_note(packaged: bool) -> Option<&'static str> {
    packaged.then_some(tr("Updates come from the Microsoft Store."))
}

/// A row in the side panel: picture, words, arrow, the whole width clickable.
fn side_row(ui: &mut egui::Ui, t: &Tokens, glyph: &str, label: &str) -> bool {
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), HIT), egui::Sense::click());
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Link, true, label));
    if r.hovered() {
        ui.painter().rect_filled(rect, RADIUS, t.hover);
    }
    ring(ui, &r, rect, RADIUS, t);
    let y = rect.center().y;
    icon(ui, egui::pos2(rect.left() + 16.0, y), glyph, 16.0, t.accent);
    put(
        ui,
        egui::pos2(rect.left() + 36.0, y),
        Align2::LEFT_CENTER,
        txt(label, 13.0, 400.0, t.ink),
        rect.width() - 62.0,
    );
    icon(
        ui,
        egui::pos2(rect.right() - 14.0, y),
        "\u{E76C}",
        10.0,
        t.muted,
    );
    let clicked = r.clicked();
    r.on_hover_cursor(egui::CursorIcon::PointingHand);
    clicked
}

/// The theme as one big shape in its own colours: a sun for light, a moon for dark, with "Aa" in
/// its ink. `kinds` lists the themes it shows, each `true` being dark; two share the card along a
/// slanted line, the sun on the left.
fn theme_card(ui: &mut egui::Ui, t: &Tokens, label: &str, kinds: &[bool], on: bool) -> bool {
    use egui::pos2;
    let (all, r) = ui.allocate_exact_size(vec2(148.0, 118.0), egui::Sense::click());
    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, on, label));
    let card = Rect::from_min_size(all.min, vec2(148.0, 92.0));
    let p = ui.painter();
    let at = |x: f32, y: f32| pos2(card.left() + x, card.top() + y);
    p.rect_filled(card, RADIUS, tokens(kinds[0]).bg);
    if let [first, second] = kinds {
        // The second theme from the slant rightwards; the slant runs inside the rounded corners.
        let (top, bottom) = (92.0, 56.0);
        let right = card.with_min_x(card.left() + bottom);
        p.with_clip_rect(right.intersect(ui.clip_rect()))
            .rect_filled(card, RADIUS, tokens(*second).bg);
        p.add(egui::Shape::convex_polygon(
            vec![at(bottom, 0.0), at(top, 0.0), at(bottom, card.height())],
            tokens(*first).bg,
            Stroke::NONE,
        ));
    }
    let n = kinds.len() as f32;
    for (i, dark) in kinds.iter().enumerate() {
        let k = tokens(*dark);
        // Shapes sit at a quarter and three quarters across when two share the card.
        let cx = card.width() * (0.5 + (i as f32 - (n - 1.0) / 2.0) * 0.46);
        let c = at(cx, 38.0);
        if *dark {
            p.circle_filled(c, 16.5, k.accent);
            p.circle_filled(c + vec2(8.2, -6.3), 14.0, k.bg);
            p.circle_filled(c + vec2(17.5, 8.7), 1.5, k.ink);
            p.circle_filled(c + vec2(10.7, 16.5), 1.0, k.muted);
        } else {
            p.circle_filled(c, 11.6, k.accent);
            for ray in 0..8 {
                let d = egui::Vec2::angled(ray as f32 * std::f32::consts::FRAC_PI_4);
                p.line_segment([c + d * 16.5, c + d * 22.3], Stroke::new(2.5, k.accent));
            }
        }
        put(
            ui,
            at(cx, card.height() - 13.0),
            Align2::CENTER_CENTER,
            txt(tr("Aa"), 15.0, 600.0, k.ink),
            60.0,
        );
    }
    if on {
        badge(ui, t, at(card.width() - 12.0, 12.0), 1.0);
    }
    let edge = if on {
        Stroke::new(2.0, t.accent)
    } else if r.hovered() {
        Stroke::new(1.0, t.border)
    } else {
        Stroke::new(1.0, t.line)
    };
    ui.painter()
        .rect_stroke(card, RADIUS, edge, StrokeKind::Outside);
    let weight = if on { 600.0 } else { 400.0 };
    put(
        ui,
        pos2(card.left(), card.bottom() + 6.0),
        Align2::LEFT_TOP,
        txt(label, 12.0, weight, t.ink),
        148.0,
    );
    ring(ui, &r, card, RADIUS, t);
    r.clicked()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn help_privacy_and_license_open_while_a_job_runs() {
        let mut app = App::with(
            egui::Context::default(),
            crate::prefs::Prefs::from_kv(|_| None, std::env::temp_dir()),
        );
        app.job = Job::Verify;
        app.busy.store(true, Ordering::Relaxed);
        let ctx = app.ctx.clone();
        ctx.enable_accesskit();
        let t = tokens(false);
        let mut nodes = Vec::new();
        for _ in 0..2 {
            let mut out = ctx.run_ui(Default::default(), |ui| app.settings_page(ui, &t));
            out.textures_delta.clear();
            if let Some(update) = out.platform_output.accesskit_update {
                nodes = update.nodes;
            }
        }
        let live = |name: &str| {
            nodes
                .iter()
                .any(|(_, n)| n.label() == Some(name) && !n.is_disabled())
        };

        for name in [
            "What it never does",
            "Privacy",
            "License",
            "Turn on USB debugging",
        ] {
            assert!(live(name), "{name}");
        }
        // A setting still waits for the job.
        assert!(!live("Show the intro"));
        // The pages open, and lead back to the job's page.
        app.tab = Tab::Backup;
        app.go(Tab::Settings);
        app.go(Tab::Privacy);
        assert!(app.tab == Tab::Privacy);
        app.go(Tab::Settings);
        app.go(Tab::License);
        assert!(app.tab == Tab::License);
        app.go(Tab::Backup);
        assert!(app.tab == Tab::Backup);
        assert!(app.job_page == Tab::Backup);
        app.busy.store(false, Ordering::Relaxed);
    }

    #[test]
    fn the_store_version_says_updates_come_from_the_store() {
        assert_eq!(
            store_updates_note(true),
            Some("Updates come from the Microsoft Store.")
        );
    }

    #[test]
    fn the_download_still_offers_check_for_updates() {
        assert_eq!(store_updates_note(false), None);
    }
}
