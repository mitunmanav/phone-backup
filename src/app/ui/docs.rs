use super::device::BRANDS;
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
            Tab::Settings => tr("Settings"),
            Tab::Restore => tr("Restore"),
            Tab::Transfer => tr("Transfer"),
            _ => tr("Back up"),
        };
        self.trail(ui, t, word, back);
        self.doc_head(
            ui,
            t,
            USB,
            tr("Turn on USB debugging"),
            tr(concat!(
                "A switch on the phone that lets ",
                phone_backup::this_pc!(),
                " read apps, contacts and messages. Pick your phone's brand."
            )),
        );
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
            for (i, (name, _)) in BRANDS.iter().enumerate() {
                if chip(ui, t, "", tr(name), self.brand == i, 0.0) {
                    self.brand = i;
                }
            }
        });
        ui.add_space(12.0);
        let steps: Vec<&str> = BRANDS[self.brand].1.iter().map(|s| tr(s)).collect();
        info_cards(
            ui,
            t,
            &[
                ("\u{E8EA}", tr("Step 1"), steps[0]),
                ("\u{E713}", tr("Step 2"), steps[1]),
                (
                    USB,
                    tr("Step 3"),
                    tr("Plug the phone in and tap Allow when it asks."),
                ),
            ],
        );
        ui.add_space(10.0);
        ui.label(txt(tr("Phone not showing up?"), 15.0, 600.0, t.ink));
        ui.add_space(8.0);
        info_cards(
            ui,
            t,
            &[
                (
                    USB,
                    tr("Try another cable"),
                    tr("Some only charge. Plug it straight into the computer, not a hub."),
                ),
                (
                    "\u{E72E}",
                    tr("Unlock the phone"),
                    tr(
                        "Newer phones block USB while they are locked. Unlock it, then unplug it and plug it in again.",
                    ),
                ),
                (
                    "\u{E8B7}",
                    tr("Choose File transfer"),
                    tr("Tap the USB notification on the phone and choose File transfer."),
                ),
                (
                    "\u{E897}",
                    tr("No question on the phone?"),
                    tr(
                        "In Developer options, tap Revoke USB debugging authorizations, then plug it in again.",
                    ),
                ),
                (
                    "\u{EA18}",
                    tr("Samsung with Auto Blocker?"),
                    tr(
                        "It stops commands over USB, so USB debugging does not work. Turn it off in Settings, Security and privacy, Auto Blocker, and on again after the backup.",
                    ),
                ),
                (
                    "\u{E896}",
                    tr(phone_backup::by_system!("USB driver", "USB access")),
                    tr(phone_backup::by_system!(
                        "Some phones need one on Windows. Get it from the phone maker's website.",
                        "Linux needs a rule to let you use a phone's USB debugging. Phone Backup's package adds it."
                    )),
                ),
            ],
        );
        ui.add_space(10.0);
        ui.label(txt(
            tr("Android calls the helper harmful?"),
            15.0,
            600.0,
            t.ink,
        ));
        ui.add_space(8.0);
        info_cards(
            ui,
            t,
            &[(
                "\u{E7BA}",
                tr("Why, and what to tap"),
                tr(
                    "Play Protect may warn about Phone Backup Helper because it does not come from the Play Store and reads contacts, calls, messages and the calendar, which is its whole job. It sends them only to this app, over the USB debugging connection. To go on, tap More details, then Install anyway. To go without it, leave Contacts, Call history, Messages and Calendar unticked.",
                ),
            )],
        );
        ui.add_space(10.0);
        ui.label(txt(tr("While a job runs"), 15.0, 600.0, t.ink));
        ui.add_space(8.0);
        info_cards(
            ui,
            t,
            &[(
                "\u{E706}",
                tr("The phone stays awake"),
                tr(
                    "With USB debugging, the phone's screen stays on while it charges, and its own setting is put back after. In File transfer mode the app cannot do this: keep the phone unlocked.",
                ),
            )],
        );
    }

    /// Privacy, License and the other pages to read, opened from Settings: a trail back, a heading, then short cards.
    pub(crate) fn doc_page(&mut self, ui: &mut egui::Ui, t: &Tokens) {
        if self.tab == Tab::Keys {
            self.trail(ui, t, tr("Settings"), Tab::Settings);
            self.doc_head(
                ui,
                t,
                "\u{E713}",
                tr("Keyboard shortcuts"),
                tr("Everything in the app works without a mouse."),
            );
            keys_list(ui, t);
            return;
        }
        let (glyph, title, lede, parts): (&str, &str, &str, &[(&str, &str, &str)]) = if self.tab
            == Tab::Never
        {
            NEVER
        } else if self.tab == Tab::Privacy {
            (
                "\u{EA18}",
                tr("Privacy"),
                tr(
                    "Your phone's data stays on your computer, and in your own cloud only if you connect one.",
                ),
                &[
                    (
                        "\u{E8EA}",
                        tr("What it reads"),
                        tr(
                            "The phone you connect, to show what is on it. It copies only what you choose, and only when you start a backup, restore or tool.",
                        ),
                    ),
                    (
                        "\u{E88E}",
                        tr("The helper on your phone"),
                        tr(
                            "When a backup includes contacts, call history, messages and the calendar, the app puts a small helper app on the phone to read them, and removes it when the backup ends. If the phone is unplugged first, the next backup removes it. It sends data only to your computer, over the USB debugging connection. On the Phone page it also changes contacts and sends or deletes texts, each only when you press the button for it.",
                        ),
                    ),
                    (
                        "\u{E8B7}",
                        tr("Where your backups go"),
                        tr(
                            "Into the backup folder you choose, as ordinary files that anyone who can open that folder can read. To protect a backup, choose Lock on it in Restore: contacts, calls, messages and calendar, or everything, are then encrypted with your password (AES-256). The password is never saved, and a lost password cannot be recovered. File names stay visible.",
                        ),
                    ),
                    (
                        "\u{E774}",
                        tr("The internet"),
                        tr(
                            "No account, ads or tracking. The app goes online only when you click Get adb, to download it from Google, or Check for updates, to ask GitHub for the newest version. Those two send none of your data; the sites see your internet address, as any website does. If you connect your own cloud in Settings, it also talks to that company, to send and fetch your backups. Wi-Fi pairing talks only to your phone, on your own network. Links open in your browser, and only when you click them.",
                        ),
                    ),
                    (
                        "\u{E9D9}",
                        tr("Diagnostics"),
                        tr(
                            "Save diagnostics writes a text file where you choose. Nothing is sent. Read it before you share it.",
                        ),
                    ),
                    ("\u{E74D}", tr("Removing your data"), tr(REMOVING_YOUR_DATA)),
                ],
            )
        } else {
            (
                "\u{E8A5}",
                tr("License"),
                tr(
                    "Phone Backup is free software under the GNU General Public License, version 3 or later. These are its only terms.",
                ),
                &[
                    (
                        "\u{E73E}",
                        tr("You may"),
                        tr(
                            "Use it for anything, at home or at work. Read and change its source code. Share copies, changed or not.",
                        ),
                    ),
                    (
                        "\u{E72D}",
                        tr("If you share it"),
                        tr(
                            "Include the source code or say where to get it, keep the same license, and mark what you changed.",
                        ),
                    ),
                    (
                        "\u{E7BA}",
                        tr("No warranty"),
                        tr(
                            "It comes as is, without any warranty, and the authors are not liable for lost data or other damage. Keep a second copy of anything you cannot lose.",
                        ),
                    ),
                    (
                        "\u{E90F}",
                        tr("Other tools"),
                        tr(phone_backup::by_system!(
                            "adb comes from Google under its own terms, which you accept before it downloads. The Microsoft Store version keeps adb in its own app data folder, and removing the app removes it. Screen mirroring uses scrcpy, under the Apache License 2.0.",
                            "adb comes from Google under its own terms, which you accept before it downloads. Screen mirroring uses scrcpy, under the Apache License 2.0. The text is set in Inter, under the SIL Open Font License 1.1, and the icons are Microsoft's Fluent UI System Icons, under the MIT License."
                        )),
                    ),
                ],
            )
        };
        self.trail(ui, t, tr("Settings"), Tab::Settings);
        self.doc_head(ui, t, glyph, tr(title), tr(lede));
        let parts: Vec<_> = parts.iter().map(|p| (p.0, tr(p.1), tr(p.2))).collect();
        info_cards(ui, t, &parts);
        if self.tab == Tab::Privacy {
            helper_sum(ui, t);
        }
        if self.tab == Tab::License {
            ui.hyperlink_to(
                tr("Read the full license text"),
                "https://www.gnu.org/licenses/gpl-3.0.html",
            );
        }
    }

    /// The first-run steps: what the app does, adb, USB debugging and the backup folder. Each
    /// step fades in; the first one's shelf of backups rises once.
    pub(crate) fn intro_page(&mut self, ui: &mut egui::Ui, t: &Tokens, step: usize) {
        const LAST: usize = 3;
        let muted = |s: &str| RichText::new(s).color(t.muted);
        let big = |s: &str| {
            RichText::new(s)
                .font(semibold(28.0))
                .extra_letter_spacing(-0.5)
        };
        ui.set_max_width(ui.available_width().min(560.0));
        ui.horizontal(|ui| {
            for i in 0..=LAST {
                let w = if i == step { 32.0 } else { 16.0 };
                let (r, _) = ui.allocate_exact_size(vec2(w, 4.0), egui::Sense::hover());
                let fill = if i <= step { t.accent } else { t.line };
                ui.painter().rect_filled(r, 2, fill);
            }
            ui.add_space(8.0);
            ui.label(muted(&tf!("Step {} of {}", step + 1, LAST + 1)));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.link(tr("Skip intro")).clicked() {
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
                    egui::Label::new(big(tr(concat!(
                        "Back up your Android phone to ",
                        phone_backup::this_pc!()
                    ))))
                    .wrap(),
                );
                ui.add(egui::Label::new(tr("Photos, videos and files, and with USB debugging also apps, contacts (without their photos), messages and the calendar. Next time, only what changed is copied.")).wrap());
                ui.add(
                    egui::Label::new(muted(
                        tr("No account with us. Backups stay on this computer unless you send them to your own cloud."),
                    ))
                    .wrap(),
                );
            }
            1 => {
                ui.add(egui::Label::new(big(tr("Apps and messages need adb"))).wrap());
                ui.add(egui::Label::new(tr("Photos, videos and files back up without it. For apps, contacts, messages and the calendar, the app uses adb, Google's free tool for Android phones.")).wrap());
                ui.add_space(4.0);
                if self.adb_ok {
                    result_box(t).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(tr("adb is ready on this computer."));
                    });
                } else {
                    self.adb_missing(ui, t);
                    if ui.button(tr("Check again")).clicked() {
                        self.adb_ok = phone::adb_installed();
                        self.lookout.look_again();
                    }
                }
            }
            2 => {
                ui.add(egui::Label::new(big(tr("Connect your phone"))).wrap());
                steps(
                    ui,
                    t,
                    &[
                        tr("Plug it into this computer with a USB cable."),
                        tr("Unlock it, tap the USB notification and choose File transfer."),
                        tr("For apps, contacts and messages, also turn on USB debugging:"),
                    ],
                );
                ui.add_space(4.0);
                self.brand_steps(ui, t);
                ui.add(
                    egui::Label::new(muted(
                        tr("Rather not use a cable? Connect over Wi-Fi from the Back up or Settings page later."),
                    ))
                    .wrap(),
                );
            }
            _ => {
                ui.add(egui::Label::new(big(tr("Where should backups go?"))).wrap());
                row(
                    ui,
                    t,
                    tr("Backup folder"),
                    tr("A first backup is about as big as what is on the phone."),
                    |ui| self.folder_row(ui, t),
                );
                ui.add(egui::Label::new(muted(tr("Backups are ordinary files unless you give one a password with Lock in Restore. Privacy and the license are in Settings."))).wrap());
            }
        }
        ui.add_space(24.0);
        ui.horizontal(|ui| {
            if step > 0 && ui.button(tr("Back")).clicked() {
                self.intro = Some(step - 1);
                self.tab_at = Instant::now();
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let label = match step {
                    0 => tr("Get started"),
                    1 if !self.adb_ok => tr("Set up adb later"),
                    LAST => tr("Start using Phone Backup"),
                    _ => tr("Next"),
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

/// The helper app's checksum, for anyone who wants to be sure that what goes on their phone is
/// the file each release publishes.
fn helper_sum(ui: &mut egui::Ui, t: &Tokens) {
    static SUM: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    let Some(sum) = SUM.get_or_init(phone::helper_sum) else {
        return;
    };
    ui.label(txt(
        tr("The helper's checksum (SHA-256)"),
        13.0,
        600.0,
        t.ink,
    ));
    ui.add(
        egui::Label::new(txt(
            tr("The same as in the SHA256SUMS file of this version on GitHub."),
            12.0,
            400.0,
            t.muted,
        ))
        .wrap(),
    );
    ui.add(egui::Label::new(RichText::new(sum).monospace().color(t.ink)).wrap());
}

/// What the app promises never to do. The website's questions say the same.
const NEVER: (&str, &str, &str, &[(&str, &str, &str)]) = (
    "\u{E72E}",
    msg!("What this app never does"),
    msg!("Plain promises. The source code is open, so anyone can check them."),
    &[
        (
            "\u{E77B}",
            msg!("Never asks for an account"),
            msg!("There is nothing to sign up for, no ads, and nobody counts what you do."),
        ),
        (
            "\u{E774}",
            msg!("Never sends us your data"),
            msg!(
                "We have no server. Your backups leave this computer only when you connect your own cloud, or carry them away yourself."
            ),
        ),
        (
            "\u{E895}",
            msg!("Never goes online by itself"),
            msg!(
                "Only Get adb, Check for updates, a link you click and a cloud you connected use the internet."
            ),
        ),
        (
            "\u{E74D}",
            msg!("Never deletes without asking"),
            msg!(
                "A delete shows what goes and waits for your yes. Only older copies past the number you chose to keep go by themselves. A restore skips what the phone already has."
            ),
        ),
        (
            "\u{E72E}",
            msg!("Never breaks into the phone"),
            msg!(
                "It uses only what Android offers over the cable: no root and no unlocking. What an app keeps to itself, such as a bank app, stays closed."
            ),
        ),
        (
            "\u{E8EA}",
            msg!("Never stays behind on the phone"),
            msg!(
                "The small helper app is removed when the job ends, unless you chose in Settings to keep it."
            ),
        ),
        (
            "\u{E768}",
            msg!(phone_backup::by_system!(
                "Never starts with Windows",
                "Never starts with the computer"
            )),
            msg!("It runs only while its window is open, and adds nothing that starts by itself."),
        ),
        (
            "\u{E72E}",
            msg!("Never keeps your password"),
            msg!(
                "The password of a locked backup is not saved anywhere, so nobody can get it from this app."
            ),
        ),
        (
            "\u{E8B7}",
            msg!("Never keeps your files to itself"),
            msg!(
                "A backup is ordinary files in ordinary folders. Unless you locked it, everything opens without this app."
            ),
        ),
    ],
);

/// What removing the app leaves behind. On Linux, besides the backups, the hidden folders in the
/// home folder that uninstalling does not touch: the window's settings (eframe names their
/// folder after the app id), adb and scrcpy (`disk::tools_dir`) and the notes on what a job
/// changed on a phone (`disk::state_dir`).
const REMOVING_YOUR_DATA: &str = msg!(phone_backup::by_system!(
    "Deleting the app does not delete your backups: delete the backup folder to remove them. The app's settings are kept in your Windows user folder (AppData).",
    "Deleting the app does not delete your backups: delete the backup folder to remove them. It also leaves three hidden folders in your home folder: its settings in ~/.local/share/in.oddlybuilt.phonebackup, adb and scrcpy in ~/.local/share/Phone Backup, and its notes on phones in ~/.local/state/Phone Backup. Delete them to remove those too."
));

#[cfg(test)]
mod tests {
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
