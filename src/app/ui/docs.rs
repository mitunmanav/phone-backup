use super::device::{BRANDS, GET_ADB, checking_adb};
use crate::*;

impl App {
    /// A way back. The page's own title says where you are.
    fn trail(&mut self, ui: &mut egui::Ui, t: &Tokens, back: &str, to: Tab) {
        if link(ui, t, &format!("‹ {back}")) {
            self.go(to);
        }
    }

    /// Big picture and one plain line, for pages you read.
    fn doc_head(&self, ui: &mut egui::Ui, t: &Tokens, glyph: &str, title: &str, lede: &str) {
        ui.horizontal_top(|ui| {
            let (r, _) = ui.allocate_exact_size(egui::Vec2::splat(56.0), egui::Sense::hover());
            icon(ui, r.center(), glyph, 44.0, t.accent);
            ui.vertical(|ui| {
                ui.label(txt(title, 20.0, 600.0, t.ink));
                ui.add(egui::Label::new(txt(lede, 13.0, 400.0, t.muted)).wrap());
            });
        });
        ui.add_space(14.0);
    }

    /// How to turn on USB debugging for each phone maker, and what to try when no phone shows up.
    pub(crate) fn help_page(&mut self, ui: &mut egui::Ui, t: &Tokens) {
        const USB: &str = "\u{E88E}";
        let back = self.help_from;
        let word = match back {
            Tab::Settings => "Settings",
            Tab::Restore => "Restore",
            Tab::Transfer => "Transfer",
            _ => "Back up",
        };
        self.trail(ui, t, word, back);
        self.doc_head(
            ui,
            t,
            USB,
            "Turn on USB debugging",
            concat!(
                "A switch on the phone that lets ",
                phone_backup::this_pc!(),
                " read apps, contacts and messages. Pick your phone's brand."
            ),
        );
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
            for (i, (name, _)) in BRANDS.iter().enumerate() {
                if chip(ui, t, "", name, self.brand == i, 0.0) {
                    self.brand = i;
                }
            }
        });
        ui.add_space(12.0);
        let steps = BRANDS[self.brand].1;
        info_cards(
            ui,
            t,
            &[
                ("\u{E8EA}", "Step 1", steps[0]),
                ("\u{E713}", "Step 2", steps[1]),
                (
                    USB,
                    "Step 3",
                    "Plug the phone in and tap Allow when it asks.",
                ),
            ],
        );
        ui.add_space(10.0);
        ui.label(txt("Phone not showing up?", 15.0, 600.0, t.ink));
        ui.add_space(8.0);
        info_cards(
            ui,
            t,
            &[
                (
                    USB,
                    "Try another cable",
                    "Some only charge. Plug it straight into the computer, not a hub.",
                ),
                (
                    "\u{E72E}",
                    "Unlock the phone",
                    "Newer phones block USB while they are locked. Unlock it, then unplug it and plug it in again.",
                ),
                (
                    "\u{E8B7}",
                    "Choose File transfer",
                    "Tap the USB notification on the phone and choose File transfer.",
                ),
                (
                    "\u{E897}",
                    "No question on the phone?",
                    "In Developer options, tap Revoke USB debugging authorizations, then plug it in again.",
                ),
                (
                    "\u{EA18}",
                    "Samsung with Auto Blocker?",
                    "It stops commands over USB, so USB debugging does not work. Turn it off in Settings, Security and privacy, Auto Blocker, and on again after the backup.",
                ),
                (
                    "\u{E896}",
                    phone_backup::by_system!("USB driver", "USB access"),
                    phone_backup::by_system!(
                        "Some phones need one on Windows. Get it from the phone maker's website.",
                        "Linux needs a rule to let you use a phone's USB debugging. Phone Backup's package adds it."
                    ),
                ),
            ],
        );
        ui.add_space(10.0);
        ui.label(txt("Android calls the helper harmful?", 15.0, 600.0, t.ink));
        ui.add_space(8.0);
        info_cards(
            ui,
            t,
            &[(
                "\u{E7BA}",
                "Why, and what to tap",
                "Play Protect may warn about Phone Backup Helper because it does not come from the Play Store and reads contacts, calls, messages and the calendar, which is its whole job. It sends them only to this app, over the USB debugging connection. To go on, tap More details, then Install anyway. To go without it, leave Contacts, Call history, Messages and Calendar unticked.",
            )],
        );
        ui.add_space(10.0);
        ui.label(txt("While a job runs", 15.0, 600.0, t.ink));
        ui.add_space(8.0);
        info_cards(
            ui,
            t,
            &[(
                "\u{E706}",
                "The phone stays awake",
                "With USB debugging, the phone's screen stays on while it charges, and its own setting is put back after. In File transfer mode the app cannot do this: keep the phone unlocked.",
            )],
        );
    }

    /// Privacy or License, opened from Settings: a trail back, a heading, then short cards.
    pub(crate) fn doc_page(&mut self, ui: &mut egui::Ui, t: &Tokens) {
        let (glyph, title, lede, parts): (&str, &str, &str, &[(&str, &str, &str)]) = if self.tab
            == Tab::Privacy
        {
            (
                "\u{EA18}",
                "Privacy",
                "Phone Backup keeps everything on your computer.",
                &[
                    (
                        "\u{E8EA}",
                        "What it reads",
                        "The phone you connect, to show what is on it. It copies only what you choose, when you start a backup, restore or tool. A phone that you let back itself up also copies when you plug it in, while the app is open.",
                    ),
                    (
                        "\u{E88E}",
                        "The helper on your phone",
                        "When a backup includes contacts, call history, messages and the calendar, the app puts a small helper app on the phone to read them, and removes it when the backup ends, or on the next backup if the phone was unplugged first, unless Settings keeps it between backups. It sends data only to your computer, over the USB debugging connection.",
                    ),
                    (
                        "\u{E8B7}",
                        "Where your backups go",
                        "Into the backup folder you choose, as ordinary files that anyone who can open that folder can read. To protect a backup, choose Password on it in Restore: contacts, calls, messages and calendar, or everything, are then encrypted with your password (AES-256). The password is never saved. If you lose it, only the recovery key you were given opens the backup. File names stay visible.",
                    ),
                    (
                        "\u{E774}",
                        "The internet",
                        "No account, ads or tracking. The app goes online only when you click Get adb, to download it from Google, or Check for updates, to ask GitHub for the newest version. It sends none of your data; those sites see your internet address, as any website does. Wi-Fi pairing talks only to your phone, on your own network. Links open in your browser, and only when you click them.",
                    ),
                    (
                        "\u{E9D9}",
                        "Diagnostics",
                        "Save diagnostics writes a text file where you choose. Nothing is sent. Read it before you share it.",
                    ),
                    ("\u{E74D}", "Removing your data", REMOVING_YOUR_DATA),
                ],
            )
        } else {
            (
                "\u{E8A5}",
                "License",
                "Phone Backup is free software under the GNU General Public License, version 3 or later. These are its only terms.",
                &[
                    (
                        "\u{E73E}",
                        "You may",
                        "Use it for anything, at home or at work. Read and change its source code. Share copies, changed or not.",
                    ),
                    (
                        "\u{E72D}",
                        "If you share it",
                        "Include the source code or say where to get it, keep the same license, and mark what you changed.",
                    ),
                    (
                        "\u{E7BA}",
                        "No warranty",
                        "It comes as is, without any warranty, and the authors are not liable for lost data or other damage. Keep a second copy of anything you cannot lose.",
                    ),
                    (
                        "\u{E90F}",
                        "Other tools",
                        phone_backup::by_system!(
                            "adb comes from Google under its own terms, which you accept before it downloads. The Microsoft Store version keeps adb in its own app data folder, and removing the app removes it. Screen mirroring uses scrcpy, under the Apache License 2.0.",
                            "adb comes from Google under its own terms, which you accept before it downloads. Screen mirroring uses scrcpy, under the Apache License 2.0. The text is set in Inter, under the SIL Open Font License 1.1, and the icons are Microsoft's Fluent UI System Icons, under the MIT License."
                        ),
                    ),
                ],
            )
        };
        self.trail(ui, t, "Settings", Tab::Settings);
        self.doc_head(ui, t, glyph, title, lede);
        info_cards(ui, t, parts);
        if self.tab == Tab::License {
            ui.hyperlink_to(
                "Read the full license text",
                "https://www.gnu.org/licenses/gpl-3.0.html",
            );
        }
    }

    /// The first-run steps: what the app does, adb, USB debugging and the backup folder. Each
    /// step fades in; the first one's shelf of backups rises once.
    pub(crate) fn intro_page(&mut self, ui: &mut egui::Ui, t: &Tokens, step: usize) {
        // In the middle of the window, each step starting at the same height.
        let (seen, from) = (ui.available_width(), ui.cursor().top());
        let wide = seen.min(560.0);
        let above = ((self.room_below(ui, from) - INTRO_TALL) / 2.0).max(0.0);
        ui.add_space(above);
        let column = Rect::from_min_size(
            ui.cursor().min + vec2((seen - wide) / 2.0, 0.0),
            vec2(wide, ui.available_height()),
        );
        ui.scope_builder(egui::UiBuilder::new().max_rect(column), |ui| {
            self.intro_step(ui, t, step);
        });
    }

    fn intro_step(&mut self, ui: &mut egui::Ui, t: &Tokens, step: usize) {
        const LAST: usize = 3;
        let muted = |s: &str| RichText::new(s).color(t.muted);
        let big = |s: &str| {
            RichText::new(s)
                .font(semibold(28.0))
                .extra_letter_spacing(-0.5)
        };
        ui.horizontal(|ui| {
            for i in 0..=LAST {
                let w = if i == step { 32.0 } else { 16.0 };
                let (r, _) = ui.allocate_exact_size(vec2(w, 4.0), egui::Sense::hover());
                let fill = if i <= step { t.accent } else { t.line };
                ui.painter().rect_filled(r, 2, fill);
            }
            ui.add_space(8.0);
            ui.label(muted(&format!("Step {} of {}", step + 1, LAST + 1)));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.link("Skip intro").clicked() {
                    self.intro = None;
                    self.go(Tab::Backup);
                }
            });
        });
        ui.add_space(24.0);
        match step {
            0 => {
                // Five spines on a shelf, rising one after another; the newest is accent.
                let (shelf, _) = ui.allocate_exact_size(vec2(160.0, 96.0), egui::Sense::hover());
                let spent = if self.motion {
                    self.tab_at.elapsed().as_secs_f32()
                } else {
                    9.0
                };
                for (i, h) in [56.0, 74.0, 66.0, 84.0, 90.0].into_iter().enumerate() {
                    let p = ((spent - 0.12 - i as f32 * 0.07) / 0.5).clamp(0.0, 1.0);
                    if p < 1.0 {
                        ui.ctx().request_repaint();
                    }
                    let e = egui::emath::easing::cubic_out(p);
                    let x = shelf.min.x + 4.0 + i as f32 * 26.0;
                    let r = Rect::from_min_max(
                        egui::pos2(x, shelf.max.y - 3.0 - h + 32.0 * (1.0 - e)),
                        egui::pos2(x + 22.0, shelf.max.y - 3.0),
                    );
                    let (fill, edge) = if i == 4 {
                        (t.accent, t.accent)
                    } else {
                        (t.surface, t.border)
                    };
                    let p = ui.painter().with_clip_rect(shelf);
                    p.rect(
                        r,
                        egui::CornerRadius {
                            nw: 3,
                            ne: 3,
                            ..Default::default()
                        },
                        fill.gamma_multiply(e),
                        Stroke::new(1.0, edge.gamma_multiply(e)),
                        StrokeKind::Inside,
                    );
                }
                ui.painter().hline(
                    shelf.x_range(),
                    shelf.max.y - 1.5,
                    Stroke::new(3.0, t.border),
                );
                ui.add_space(20.0);
                ui.add(
                    egui::Label::new(big(concat!(
                        "Back up your Android phone to ",
                        phone_backup::this_pc!()
                    )))
                    .wrap(),
                );
                ui.add(egui::Label::new("Photos, videos and files, and with USB debugging also apps, contacts (with small photos), messages and the calendar. Next time, only what changed is copied.").wrap());
                ui.add(
                    egui::Label::new(muted(
                        "No account and no cloud. Your backups stay on this computer.",
                    ))
                    .wrap(),
                );
            }
            1 => {
                ui.add(egui::Label::new(big("Apps and messages need adb")).wrap());
                ui.add(egui::Label::new("Photos, videos and files back up without it. For apps, contacts, messages and the calendar, the app uses adb, Google's free tool for Android phones.").wrap());
                ui.add_space(4.0);
                if self.adb_ok() && self.adb_checking {
                    checking_adb(ui);
                } else if self.adb_ok() {
                    result_box(t).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label("adb is ready on this computer.");
                    });
                } else {
                    if let Some(words) = self.adb_trouble() {
                        ui.add(egui::Label::new(words).wrap());
                    }
                    self.adb_missing(ui);
                    if !self.adb_working && !self.adb_agreed {
                        ui.add(egui::Label::new(muted(AGREE_FIRST)).wrap());
                    }
                    self.adb_failed(ui, t);
                    if !self.adb_working {
                        self.check_adb_button(ui, t);
                    }
                }
            }
            2 => {
                ui.add(egui::Label::new(big("Connect your phone")).wrap());
                steps(
                    ui,
                    t,
                    &[
                        "Plug it into this computer with a USB cable.",
                        "Unlock it, tap the USB notification and choose File transfer.",
                        "For apps, contacts and messages, also turn on USB debugging:",
                    ],
                );
                ui.add_space(4.0);
                self.brand_steps(ui, t);
                ui.add(
                    egui::Label::new(muted(
                        "Rather not use a cable? Connect over Wi-Fi from the Back up or Settings page later.",
                    ))
                    .wrap(),
                );
            }
            _ => {
                ui.add(egui::Label::new(big("Where should backups go?")).wrap());
                row(
                    ui,
                    t,
                    "Backup folder",
                    "A first backup is about as big as what is on the phone.",
                    |ui| self.folder_row(ui, t),
                );
                ui.add(egui::Label::new(muted("Backups are ordinary files unless you give one a password in Restore. Privacy and the license are in Settings.")).wrap());
            }
        }
        ui.add_space(24.0);
        ui.horizontal(|ui| {
            if step > 0 && quiet(ui, t, "Back", true).clicked() {
                self.intro = Some(step - 1);
                self.tab_at = Instant::now();
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                // Without adb most of what people expect is missing, so getting it is the main
                // button here, and leaving it for later the small one.
                if step == 1 && !self.adb_ok() && !self.adb_working {
                    if primary(ui, t, GET_ADB, self.can_get_adb()) {
                        self.get_adb();
                    }
                    ui.add_space(8.0);
                    if link(ui, t, "Set up adb later") {
                        self.intro = Some(step + 1);
                        self.tab_at = Instant::now();
                    }
                    return;
                }
                let label = match step {
                    0 => "Get started",
                    LAST => "Start using Phone Backup",
                    _ => "Next",
                };
                if primary(ui, t, label, true) {
                    if step == LAST {
                        self.intro = None;
                        self.go(Tab::Backup);
                    } else {
                        self.intro = Some(step + 1);
                        self.tab_at = Instant::now();
                    }
                }
            });
        });
    }
}

/// About as tall as the intro's tallest step.
const INTRO_TALL: f32 = 470.0;

const AGREE_FIRST: &str = "Tick the box, then press Get adb. Later works too: it is in Settings.";

/// What removing the app leaves behind. On Linux, besides the backups, the hidden folders in the
/// home folder that uninstalling does not touch: the window's settings (eframe names their
/// folder after the app id), adb and scrcpy (`disk::tools_dir`) and the notes on what a job
/// changed on a phone (`disk::state_dir`).
const REMOVING_YOUR_DATA: &str = phone_backup::by_system!(
    "Deleting the app does not delete your backups: delete the backup folder to remove them. The app's settings are kept in your Windows user folder (AppData).",
    "Deleting the app does not delete your backups: delete the backup folder to remove them. It also leaves three hidden folders in your home folder: its settings in ~/.local/share/in.oddlybuilt.phonebackup, adb and scrcpy in ~/.local/share/Phone Backup, and its notes on phones in ~/.local/state/Phone Backup. Delete them to remove those too."
);

#[cfg(test)]
mod tests {
    use crate::on_screen::{NORMAL, SMALLEST, Window};
    use crate::*;

    fn without_adb() -> App {
        let mut app = App::with(
            egui::Context::default(),
            crate::prefs::Prefs::from_kv(|_| None, std::env::temp_dir()),
        );
        app.adb = phone::AdbState::Missing;
        app
    }

    #[test]
    fn the_intro_stands_in_the_middle_of_the_window() {
        let mut app = without_adb();
        for size in [NORMAL, vec2(1900.0, 1000.0), SMALLEST] {
            let window = Window::intro(&mut app, 2, size);
            let back = window.control("Back").unwrap().at;
            let next = window.control("Next").unwrap().at;

            assert!((back.center().y - next.center().y).abs() < 1.0);
            let (left, right) = (back.left(), size.x - next.right());
            assert!((left - right).abs() < 24.0, "{left} and {right}");
        }
    }

    #[test]
    fn the_intro_makes_getting_adb_the_main_button_and_later_a_small_one() {
        let mut app = without_adb();
        for size in [NORMAL, SMALLEST] {
            let mut window = Window::intro(&mut app, 1, size);
            let t = tokens(app.ctx.global_style().visuals.dark_mode);

            assert!(window.control(super::GET_ADB).is_some_and(|b| b.off));
            assert!(window.find("Tick the box").is_some());
            let later = window.find("Set up adb later").unwrap();
            assert_eq!(later.color, t.accent, "words alone, not a filled button");

            app.adb_agreed = true;
            window.settle(&mut app);
            assert!(window.control(super::GET_ADB).is_some_and(|b| !b.off));
            app.adb_agreed = false;
        }
    }

    #[test]
    fn get_adb_in_settings_brings_its_box_into_sight() {
        for size in [NORMAL, SMALLEST] {
            let mut app = without_adb();
            app.tab = Tab::Backup;
            app.phones = Some(Vec::new());
            let mut window = Window::of(&mut app, size);
            for _ in 0..10 {
                if window.sees("Get adb in Settings") {
                    break;
                }
                window.scroll(&mut app, 60.0);
            }

            window.press(&mut app, "Get adb in Settings");

            assert!(app.tab == Tab::Settings);
            assert!(window.sees("Phone connection tool (adb)"), "{size:?}");
            assert!(window.sees(super::GET_ADB), "{size:?}");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn removing_your_data_names_every_folder_the_app_leaves_on_linux() {
        let home = std::env::home_dir().unwrap();
        let named = |folder: &std::path::Path| {
            let shown = format!("~/{}", folder.strip_prefix(&home).unwrap().display());
            assert!(super::REMOVING_YOUR_DATA.contains(&shown), "{shown}");
        };
        // Where the desktop's own defaults put them, as the page names them.
        let set = |key| std::env::var_os(key).is_some();
        if !set("XDG_DATA_HOME") {
            named(&eframe::storage_dir(crate::lifecycle::APP_ID).unwrap());
            named(phone_backup::disk::tools_dir().unwrap().parent().unwrap());
        }
        if !set("XDG_STATE_HOME") && !set("LOCALAPPDATA") {
            named(&phone_backup::disk::state_dir());
        }
    }
}
