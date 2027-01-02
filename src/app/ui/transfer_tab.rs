use super::backup_tab::{Cord, Phase};
use super::progress::{finished_with, running_words};
use super::restore_tab::{answer_note, restore_done_note};
use crate::*;
use egui::Pos2;

const ICON_FOLDER: &str = "\u{E8B7}";

impl App {
    /// How the running or last transfer stands. Its check is a real backup, so it counts as running.
    fn transfer_phase(&self) -> Phase {
        if self.busy.load(Ordering::Relaxed) && self.job == Job::Restore {
            Phase::Running
        } else {
            self.restore_phase()
        }
    }

    /// How far a running transfer got: its step or count of files, and the time left.
    fn transfer_progress(&self) -> String {
        if self.fraction.is_none() && !self.timed {
            return format!("{} Keep both phones plugged in and unlocked.", self.status);
        }
        match self.time_left_now() {
            Some(left) => {
                let step = self.status.trim_end_matches('…');
                format!("{step}, {}", left.to_lowercase())
            }
            None => self.status.clone(),
        }
    }

    /// The name the Transfer page gives the phone with this serial, plugged in or not.
    pub(crate) fn pair_name(&self, serial: &Option<String>) -> String {
        serial
            .as_ref()
            .and_then(|s| self.pair_names.get(s))
            .cloned()
            .unwrap_or_default()
    }

    /// Phone to phone: which phone to copy from and to, and what to copy.
    pub(crate) fn transfer_tab(&mut self, ui: &mut egui::Ui, t: &Tokens) -> Cmd {
        let busy = self.running();
        let adb: Vec<(String, String)> = self
            .phones
            .iter()
            .flatten()
            .filter_map(|p| match p {
                Phone::Adb { serial, model, .. } => Some((serial.clone(), model.clone())),
                _ => None,
            })
            .collect();
        // Two phones of the same model: their serials tell them apart.
        let names: Vec<String> = adb
            .iter()
            .map(|(s, m)| match adb.iter().filter(|p| p.1 == *m).count() {
                1 => m.clone(),
                _ => format!("{m} ({s})"),
            })
            .collect();
        for ((serial, _), name) in adb.iter().zip(&names) {
            self.pair_names.insert(serial.clone(), name.clone());
        }
        let phase = self.transfer_phase();
        // Keep both choices on connected, different phones as phones come and go, except while
        // a transfer runs and after it ends: what it copied from and to stays named.
        let here = |s: &Option<String>| adb.iter().any(|p| Some(&p.0) == s.as_ref());
        let fixed = matches!(phase, Phase::Running | Phase::Done(_));
        // Never the "to" phone: an unplugged source must not come back as the destination.
        if !fixed && !here(&self.from) {
            self.from = adb
                .iter()
                .find(|p| Some(&p.0) != self.to.as_ref())
                .map(|p| p.0.clone());
        }
        if !fixed && (!here(&self.to) || self.to == self.from) {
            self.to = adb
                .iter()
                .find(|p| Some(&p.0) != self.from.as_ref())
                .map(|p| p.0.clone());
        }
        let ready = adb.len() >= 2;

        let picked =
            self.restore_files || self.restore_apps || self.restore_personal.contains(&true);
        let folder = self
            .source
            .as_ref()
            .filter(|(s, ..)| Some(s) == self.from.as_ref())
            .map(|(_, f, ran)| (f.clone(), ran.clone()));
        let plan: Option<Plan> = match (&self.to, folder) {
            (Some(to), Some((folder, ran))) if ready && picked => Some((
                to.clone(),
                folder,
                self.restore_files,
                self.restore_apps,
                Some(ran),
                self.restore_personal,
            )),
            _ => None,
        };

        // What the last check or transfer found comes first, in sight without scrolling.
        self.restore_result(ui, t, plan.as_ref());
        let top = ui.cursor().min;
        let height = (self.room_below(ui, top.y) - 14.0).max(300.0);
        let area = Rect::from_min_size(top, vec2(ui.available_width(), height));
        ui.allocate_rect(area, egui::Sense::hover());
        let (rail, list) = if area.width() >= 640.0 {
            let rail = Rect::from_min_size(
                area.min,
                // Capped so a tall window does not stretch the cable into a long empty card.
                vec2((area.width() * 0.34).clamp(282.0, 452.0), height.min(520.0)),
            );
            (
                rail,
                Rect::from_min_max(egui::pos2(rail.right() + 32.0, area.top()), area.max),
            )
        } else {
            // Short windows give the choices below more room.
            let rail = Rect::from_min_size(
                area.min,
                vec2(area.width(), (height * 0.55).clamp(182.0, 222.0)),
            );
            (
                rail,
                Rect::from_min_max(egui::pos2(area.left(), rail.bottom() + 8.0), area.max),
            )
        };
        self.transfer_rail(ui, t, rail, &adb, &names, phase);
        let room = list.height() - HIT - 130.0;
        ui.scope_builder(egui::UiBuilder::new().max_rect(list), |ui| {
            own_scroll(ui, "transfer", list.height(), |ui| {
                let folder = plan.as_ref().map(|p| p.1.clone());
                self.transfer_body(ui, t, room, phase, ready, folder);
            });
        });

        let (from_name, to_name) = (self.pair_name(&self.from), self.pair_name(&self.to));
        let checked = matches!(self.preview_for(plan.as_ref()), Some(Ok(_)));
        let cannot = matches!(self.preview_for(plan.as_ref()), Some(Err(_)));
        let (title, note): (String, String) = match phase {
            // A step that needs something on a phone has words of its own for both lines.
            Phase::Running if self.status.contains('\n') => running_words(&self.status, &self.now),
            Phase::Running if self.checking.is_some() => (
                format!("Backing up {from_name} and checking…"),
                self.transfer_progress(),
            ),
            Phase::Running => (format!("Copying to {to_name}…"), self.transfer_progress()),
            _ if busy => self.other_job_words(),
            Phase::Done(n) if n > 0 => (
                finished_with(n),
                restore_done_note(n, self.restore_report.is_some()).into(),
            ),
            Phase::Done(_) if self.read_this() => (
                "Finished, but read this".into(),
                "The top of the page says what.".into(),
            ),
            Phase::Done(_) => (
                "Transfer finished".into(),
                restore_done_note(0, self.restore_report.is_some()).into(),
            ),
            Phase::Stopped if self.restore_waits_for_password() => {
                (WAITS_FOR_PASSWORD.into(), GOES_ON.into())
            }
            Phase::Stopped => (
                self.stopped_at.map_or("Transfer stopped".into(), |f| {
                    format!("Stopped at {:.0}%", (f * 100.0).floor())
                }),
                match (self.stopped_note(to_or(&to_name)), ready) {
                    (left, true) => left,
                    (left, false) => format!("{left} Connect two phones to try again."),
                },
            ),
            Phase::Idle if !ready => ("Connect two phones to start".into(), String::new()),
            Phase::Idle if !picked => ("Pick something to copy".into(), String::new()),
            Phase::Idle if cannot => ("Cannot transfer".into(), answer_note(true).into()),
            Phase::Idle if checked => ("Ready to transfer".into(), "Nothing changes yet.".into()),
            Phase::Idle => (
                "Ready to check".into(),
                "Backs up the first phone. Changes nothing on either.".into(),
            ),
        };
        let open = match phase {
            Phase::Done(0) => self.restore_report.clone(),
            _ => None,
        };
        Cmd {
            title,
            note,
            label: match phase {
                Phase::Done(0) => "Open report",
                Phase::Done(_) | Phase::Stopped => "Try again",
                _ if checked => "Transfer now",
                _ => "Check transfer",
            },
            enabled: !busy && (open.is_some() || (ready && picked && phase != Phase::Done(0))),
            plan: plan.map(|p| (p, !checked)),
            open,
            again: matches!(phase, Phase::Done(_) | Phase::Stopped),
        }
    }

    /// The cable stands upright: one phone above, one below, with the copy falling from the first
    /// to the second.
    fn transfer_rail(
        &mut self,
        ui: &mut egui::Ui,
        t: &Tokens,
        r: Rect,
        adb: &[(String, String)],
        names: &[String],
        phase: Phase,
    ) {
        let ready = adb.len() >= 2;
        let free = ready && !self.running();
        // A faint frame makes the phones and cable one object; Swap sits across its edge, so it
        // belongs to both.
        let frame = Rect::from_min_max(r.min, egui::pos2(r.right() - 32.0, r.bottom()));
        ui.painter().rect(
            frame,
            RADIUS,
            mix(t.bg, t.surface, 0.4),
            Stroke::new(1.0, mix(t.bg, t.line, 0.7)),
            StrokeKind::Inside,
        );
        let r = frame.shrink2(vec2(10.0, 6.0));
        let x = r.left() + 11.0;
        // One phone in: it is the first, so the second's end of the cable hangs loose with a hint
        // under it, which needs a line of room inside the frame.
        let one = !ready && !adb.is_empty();
        let (top, bot) = (
            egui::pos2(x, r.top() + 24.0),
            egui::pos2(x, r.bottom() - if one { 38.0 } else { 22.0 }),
        );
        let (a, b) = (top + vec2(0.0, 34.0), bot - vec2(0.0, 34.0));
        // With one phone in, the free plug waits just above the second phone's socket, so it reads
        // as "plug the second phone in", not as a broken cable.
        let loose = if one {
            egui::pos2(x + 18.0, b.y - 30.0)
        } else {
            egui::pos2(x + 24.0, a.y + (b.y - a.y) * 0.42)
        };
        let (plug, seal) = self.cable(
            ui,
            t,
            Cord {
                id: "transfer",
                a,
                b,
                loose,
                sag: 14.0,
                phase,
                connected: ready,
                phone_at_b: one,
                coil: Some(frame),
            },
        );
        let ink = mix(t.muted, t.ink, plug);
        let (from, to) = (self.from.as_deref(), self.to.as_deref());
        let ((g1, s1), (g2, s2)) = (self.device_icon(from, 36.0), self.device_icon(to, 36.0));
        icon(ui, top, g1, s1, ink);
        icon(ui, bot, g2, s2, mix(ink, t.accent, seal));
        badge(ui, t, bot + vec2(12.0, 17.0), seal);
        let tx = r.left() + 38.0;
        let max = r.width() - 38.0;
        let small = |at: Pos2, s: &str| {
            put(ui, at, Align2::LEFT_TOP, txt(s, 12.0, 400.0, t.muted), max);
        };
        small(egui::pos2(tx, top.y - 19.0), "Copy from");
        small(egui::pos2(tx, bot.y - 19.0), "Copy to");
        let at = |y: f32| egui::pos2(tx, y - 3.0);
        // A running or finished transfer names its own two phones, plugged in or not.
        if !ready && !matches!(phase, Phase::Running | Phase::Done(_)) {
            let first = names.first().map_or("First phone", |n| n.as_str());
            let big = |y: f32, s: &str| {
                put(ui, at(y), Align2::LEFT_TOP, txt(s, 15.0, 600.0, t.ink), max);
            };
            big(top.y, first);
            big(bot.y, "Second phone");
            if !one {
                // "Allow" only makes sense once a phone is waiting for it.
                let asking = self
                    .phones
                    .as_ref()
                    .is_some_and(|p| p.contains(&Phone::Unauthorized));
                let hint = if asking {
                    ["Tap Allow on each phone", ""]
                } else {
                    ["Plug both in,", "with USB debugging on"]
                };
                small(egui::pos2(tx, top.y + 20.0), hint[0]);
                small(egui::pos2(tx, top.y + 36.0), hint[1]);
            } else {
                small(
                    egui::pos2(tx, bot.y + 20.0),
                    "Plug it in with USB debugging on",
                );
            }
            return;
        }
        let first = chooser(
            ui,
            t,
            at(top.y),
            &self.pair_name(&self.from),
            (15.0, max),
            free,
            "from",
            names,
        );
        let second = chooser(
            ui,
            t,
            at(bot.y),
            &self.pair_name(&self.to),
            (15.0, max),
            free,
            "to",
            names,
        );
        // Choosing the other phone on one side swaps the two.
        if first.is_some() || second.is_some() {
            self.clear_restore_result();
        }
        if let Some(n) = first {
            let new = Some(adb[n].0.clone());
            if new == self.to {
                std::mem::swap(&mut self.from, &mut self.to);
            } else {
                self.from = new;
            }
        }
        if let Some(n) = second {
            let new = Some(adb[n].0.clone());
            if new == self.from {
                std::mem::swap(&mut self.from, &mut self.to);
            } else {
                self.to = new;
            }
        }
        let midy = (a.y + b.y) / 2.0;
        if free {
            let swap = Rect::from_center_size(egui::pos2(frame.right(), midy), vec2(72.0, HIT));
            let hit = ui
                .scope_builder(
                    egui::UiBuilder::new()
                        .max_rect(swap)
                        .layout(Layout::top_down(Align::Center)),
                    |ui| quiet(ui, t, "Swap", true),
                )
                .inner;
            if hit.clicked() {
                self.clear_restore_result();
                std::mem::swap(&mut self.from, &mut self.to);
            }
        }
        // A fallen plug hangs further out, so the words move clear of it; so does a tall cable's
        // lean, plus its coil width and a gap.
        let lean = (b.y - a.y) * 0.07 + 4.0;
        let out = if phase == Phase::Stopped { 32.0 } else { 8.0 };
        let mid = (tx + out).max(x + lean + 15.0);
        let words = (
            egui::pos2(mid, midy - 28.0),
            Some(egui::pos2(mid, midy + 8.0)),
            Align2::LEFT_TOP,
        );
        self.mid_words(ui, t, words, 22.0, phase, "Copied", !ready);
    }

    fn transfer_body(
        &mut self,
        ui: &mut egui::Ui,
        t: &Tokens,
        room: f32,
        phase: Phase,
        ready: bool,
        folder: Option<PathBuf>,
    ) {
        let locked = self.running();
        self.battery_warnings(ui, t);
        if !ready && !locked {
            self.connect_help(ui, t, true);
        }
        let w = ui.available_width();
        let (r, _) = ui.allocate_exact_size(vec2(w, HIT), egui::Sense::hover());
        put(
            ui,
            egui::pos2(r.left(), r.center().y),
            Align2::LEFT_CENTER,
            txt("What to copy", 13.0, 600.0, t.ink),
            w,
        );
        let (files_line, label) = self.picked_words(folder.as_ref());
        // The first phone is backed up during the check, so every kind may be there.
        let personal = Some([true; 4]);
        self.onto_tiles(
            ui,
            t,
            room,
            &files_line,
            (true, true),
            personal,
            locked,
            phase,
        );
        ui.add_space(6.0);
        // The files to choose from exist once the check has backed up the first phone.
        let can = !locked && self.restore_files;
        if quiet(ui, t, &label, can && folder.is_some())
            .on_disabled_hover_text("Check the transfer first. It backs up the first phone, then its files can be chosen.")
            .clicked()
            && let Some(folder) = folder
        {
            self.open_picker(ui.ctx(), folder, false);
        }
        let label = match self.pair_name(&self.to).as_str() {
            "" => "Back up the second phone first".to_string(),
            to => format!("Back up {to} first"),
        };
        let label = label.as_str();
        plate(
            ui,
            t,
            ICON_FOLDER,
            label,
            "A safety copy, before anything changes on it.",
            |ui| {
                if switch_if(ui, t, self.safety, label, !locked) {
                    self.safety = !self.safety;
                }
            },
        );
        for fact in [
            "The first phone is backed up into its own folder, then copied to the second.",
            "Anything the second phone already has is skipped, never replaced. Apps come back without their logins and data.",
            "These do not move: app data and logins, alarms, settings, Wi-Fi passwords and the home screen. Move bank, authenticator and eSIM apps with their own transfer.",
        ] {
            ui.add(egui::Label::new(txt(fact, 12.0, 400.0, t.muted)).wrap());
        }
    }
}

/// The second phone's name, or what it is while none is known.
fn to_or(name: &str) -> &str {
    if name.is_empty() {
        "the second phone"
    } else {
        name
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::on_screen::{NORMAL, SMALLEST, Window};

    fn adb(serial: &str, model: &str) -> Phone {
        Phone::Adb {
            serial: serial.into(),
            model: model.into(),
            wifi: false,
            battery: None,
            level: None,
            charging: None,
            form: Default::default(),
        }
    }

    fn frame(app: &mut App) -> Cmd {
        let t = tokens(false);
        let mut cmd = None;
        let mut out = app.ctx.clone().run_ui(Default::default(), |ui| {
            cmd = Some(app.transfer_tab(ui, &t));
        });
        out.textures_delta.clear();
        cmd.unwrap()
    }

    #[test]
    fn a_phone_unplugged_after_a_transfer_is_still_the_one_it_names() {
        let mut app = App::with(
            egui::Context::default(),
            crate::prefs::Prefs::from_kv(|_| None, std::env::temp_dir()),
        );
        app.phones = Some(vec![adb("1", "Pixel 9"), adb("2", "Galaxy S25")]);
        app.from = Some("1".into());
        app.to = Some("2".into());
        frame(&mut app);
        app.restore_msg = Some(Ok(("Done".into(), 0)));

        // The phone copied from is unplugged; a third is plugged in.
        app.phones = Some(vec![adb("2", "Galaxy S25"), adb("3", "Moto G")]);
        frame(&mut app);

        assert_eq!(app.from.as_deref(), Some("1"));
        assert_eq!(app.to.as_deref(), Some("2"));
        assert_eq!(app.pair_name(&app.from), "Pixel 9");
    }

    #[test]
    fn a_running_transfer_says_how_many_files_are_copied() {
        let mut app = App::with(
            egui::Context::default(),
            crate::prefs::Prefs::from_kv(|_| None, std::env::temp_dir()),
        );
        app.tab = Tab::Transfer;
        app.phones = Some(vec![adb("1", "Pixel 9"), adb("2", "Galaxy S25")]);
        (app.from, app.to) = (Some("1".into()), Some("2".into()));
        app.job = Job::Restore;
        app.busy.store(true, Ordering::Relaxed);
        let (done, total, now) = (1_093, 4_140, String::new());
        app.on_event(Event::Msg(0, Msg::Progress { done, total, now }));

        for size in [NORMAL, SMALLEST] {
            let window = Window::of(&mut app, size);

            assert!(window.sees("Copying to Galaxy S25…"));
            // The safety copy's switch stays, to show whether it was on.
            assert!(window.control("Back up Galaxy S25 first").unwrap().off);
            assert!(window.sees("Copying 1,093 of 4,140 files…"));
        }
    }

    #[test]
    fn while_another_job_runs_the_bar_says_what_it_is() {
        let mut app = App::with(
            egui::Context::default(),
            crate::prefs::Prefs::from_kv(|_| None, std::env::temp_dir()),
        );
        app.job = Job::Verify;
        app.busy.store(true, Ordering::Relaxed);
        let t = tokens(false);
        let mut title = String::new();
        let mut out = app.ctx.clone().run_ui(Default::default(), |ui| {
            title = app.transfer_tab(ui, &t).title;
        });
        out.textures_delta.clear();

        assert_eq!(title, "Checking the backup…");
        app.busy.store(false, Ordering::Relaxed);
    }
}
