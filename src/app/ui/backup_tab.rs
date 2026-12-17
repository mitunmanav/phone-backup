use super::progress::{
    done_note, finished_with, running_words, sizes_reading, tile_progress, time_left_guess,
};
use crate::*;
use egui::{Pos2, pos2};

const ICON_FOLDER: &str = "\u{E8B7}";
/// Glyph, name and a note, for `KINDS` in order and then Apps and Contacts. The phone holds its
/// contacts, texts, calls and calendar behind one switch, so they share a tile.
const TILES: [(&str, &str, &str); 7] = [
    ("\u{E91B}", KINDS[0], "All pictures"),
    ("\u{E714}", KINDS[1], "Clips"),
    ("\u{E8D6}", KINDS[2], "Music, voice"),
    ("\u{E8A5}", KINDS[3], "PDFs, Office files"),
    ("\u{E8B7}", KINDS[4], "Everything else"),
    ("\u{E71D}", "Apps", "Without logins"),
    ("\u{E77B}", "Contacts", "Texts, calls, more"),
];

/// How the running or last backup stands; `Done` holds how many things went wrong.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Phase {
    Idle,
    Running,
    Done(usize),
    Stopped,
}

/// One job's cable: what it joins and how that job stands.
pub(crate) struct Cord<'a> {
    pub(crate) id: &'a str,
    pub(crate) a: Pos2,
    pub(crate) b: Pos2,
    /// Where the phone's end hangs with no phone.
    pub(crate) loose: Pos2,
    pub(crate) sag: f32,
    pub(crate) phase: Phase,
    pub(crate) connected: bool,
    /// The phone is at `b`, for a copy onto a phone.
    pub(crate) phone_at_b: bool,
    /// Stands upright as a coiled cord that can be pulled around inside this box.
    pub(crate) coil: Option<Rect>,
}

/// The card in the middle of the page while the helper installs: the phone may wait for a tap.
const INSTALL_CARD: (&str, &str) = (
    "Tap Install on your phone",
    "Only if the phone asks. On some phones the button says Install anyway. Phone Backup Helper is removed again at the end.",
);

/// After the line about WhatsApp's chat backups on the phone.
const WA_FRESH: &str = "The backup copies the chat backup as it is: for today's chats, tap Back up in WhatsApp first (Settings, Chats, Chat backup).";

/// What the phone's WhatsApp chat backups are, in one line; None when there are none.
fn whatsapp_line(found: &[whatsapp::Chats]) -> Option<String> {
    if found.is_empty() {
        return None;
    }
    let each: Vec<String> = found.iter().map(whatsapp::Chats::words).collect();
    Some(format!("{} {WA_FRESH}", each.join(" ")))
}

/// Under "Ready to back up" while contacts and messages are picked.
/// Under the backup button while two phones are in File transfer mode.
const TWO_PHONES: &str =
    "Two phones are in File transfer mode. Unplug one, or turn on USB debugging on it.";
const HELPER_NOTE: &str =
    "For contacts and messages, a helper app goes on the phone and is removed after";

/// How many files that could not be copied are named on screen when the report was not saved.
const SHOWN_ERRORS: usize = 20;

/// How long after a reading of the phone's sizes that was cut short or failed it is read again.
const MEASURE_AGAIN: Duration = Duration::from_secs(30);
/// How often the room left on the backup folder's drive is read again.
const FREE_AGAIN: Duration = Duration::from_secs(30);

/// The switch that lets the connected phone back itself up when plugged in.
const AUTO_SWITCH: &str = "Back up this phone by itself when it is plugged in";

/// What the switch does, on hover.
const AUTO_HOW: &str = "Once a day, while Phone Backup is open, with the choices on this page. It waits when another job is running, the phone's battery is low and not charging, or the backup drive has no room.";

/// What "Check file contents" costs: over File transfer every file comes from the phone again.
fn check_contents_note(file_transfer: bool) -> &'static str {
    if file_transfer {
        "Also copies a file that changed without a new size or date. Slower: every file is downloaded again."
    } else {
        "Also copies a file that changed without a new size or date. Slower: every file is read again."
    }
}

/// Switches one type of file. With files off altogether, turning one on means only that one.
fn toggle_kind(pick: &mut Pick, k: usize) {
    if !pick.files {
        pick.files = true;
        pick.kinds = [false; 5];
    }
    pick.kinds[k] = !pick.kinds[k];
}

impl App {
    /// A few seconds in, so the first batch does not give a wild guess.
    pub(crate) fn time_left_now(&self) -> Option<String> {
        if self.paused_at.is_some() {
            return Some("Paused".into());
        }
        let spent = self.progress_from.elapsed().as_secs_f32();
        time_left_guess(self.tiles, self.fraction, spent)
    }

    /// How the running or last backup stands.
    fn phase(&self) -> Phase {
        match &self.result {
            _ if self.busy.load(Ordering::Relaxed) => Phase::Running,
            None => Phase::Idle,
            // A phone that could not be backed up beside one that was is a problem too.
            Some(Ok(done)) => Phase::Done(problems(done) + self.phones_failed.len()),
            Some(Err(_)) => Phase::Stopped,
        }
    }

    /// Draws a cable; the copy travels a to b. Returns how plugged in and how sealed it looks.
    pub(crate) fn cable(&self, ui: &egui::Ui, t: &Tokens, cord: Cord) -> (f32, f32) {
        let Cord {
            id,
            a,
            b,
            loose,
            sag,
            phase,
            connected,
            phone_at_b,
            coil,
        } = cord;
        let vertical = coil.is_some();
        let ctx = ui.ctx().clone();
        let key = |word: &str| egui::Id::unique((word, id));
        // The coil can be pulled over the tiles, so it paints above them.
        let above = ctx.layer_painter(egui::LayerId::new(egui::Order::Middle, key("layer")));
        let p = if vertical { &above } else { ui.painter() };
        let secs = |s: f32| if self.motion { s } else { 0.0 };
        let running = phase == Phase::Running;
        let connected = (connected || running) as u8 as f32;
        let plug = if self.motion {
            spring(&ctx, key("plug"), connected, 0.45)
        } else {
            connected
        };
        let axis = if vertical {
            vec2(0.0, 1.0)
        } else {
            vec2(1.0, 0.0)
        };
        let side = vec2(axis.y, axis.x) * sag;
        let (p0, p3) = if phone_at_b {
            (a, loose + (b - loose) * plug)
        } else {
            (loose + (a - loose) * plug, b)
        };
        let span = (p3 - p0).dot(axis);
        let slack = 0.35 + 0.65 * plug;
        let c1 = p0 + axis * span * 0.33 + side * if phone_at_b { 1.0 } else { slack };
        let c2 = p3 - axis * span * 0.33 + side * if phone_at_b { slack } else { 1.0 };
        let measure = |pts: &[Pos2]| {
            let mut len = vec![0.0f32];
            for w in pts.windows(2) {
                len.push(len[len.len() - 1] + w[0].distance(w[1]));
            }
            len
        };
        let walk = |pts: &[Pos2], len: &[f32], d: f32| {
            let i = len.partition_point(|l| *l < d).clamp(1, pts.len() - 1);
            let s = (d - len[i - 1]) / (len[i] - len[i - 1]).max(1e-3);
            pts[i - 1] + (pts[i] - pts[i - 1]) * s.clamp(0.0, 1.0)
        };
        let mut pts = egui::epaint::CubicBezierShape::from_points_stroke(
            [p0, c1, c2, p3],
            false,
            Color32::TRANSPARENT,
            Stroke::NONE,
        )
        .flatten(Some(0.15));
        let mut len = measure(&pts);
        // How far the copy has really gone.
        let (target, known) = match phase {
            Phase::Running => (self.fraction.unwrap_or(0.0), self.fraction.is_some()),
            Phase::Stopped => (self.stopped_at.unwrap_or(0.0), false),
            Phase::Done(_) => (1.0, false),
            Phase::Idle => (0.0, false),
        };
        let fill = ctx.animate_value_with_time(key("fill"), target, secs(0.35));
        // Along a coil, where its straightened part ends: the lit part ends there too.
        let mut unrolled = None;
        // A coiled phone cord you can pull: drag it anywhere, let go and it springs back.
        if let Some(bounds) = coil {
            let rope_id = key("coil");
            let was: Option<Vec<Pos2>> = ctx
                .data(|d| d.get_temp::<(Vec<Pos2>, Vec<Pos2>)>(rope_id))
                .map(|r| r.0);
            let mut zone = Rect::from_two_pos(p0, p3).expand2(vec2(30.0, 0.0));
            if let Some(w) = &was {
                zone = zone.union(Rect::from_points(w).expand(14.0));
            }
            let mut grab = None;
            if self.motion {
                let r = ui.interact(zone, rope_id.with("drag"), egui::Sense::drag());
                let near = |q: Pos2| {
                    was.as_ref()
                        .and_then(|w| {
                            w.iter()
                                .enumerate()
                                .map(|(i, c)| (i, c.distance(q)))
                                .min_by(|a, b| a.1.total_cmp(&b.1))
                        })
                        .filter(|m| m.1 < 18.0)
                };
                let held_id = rope_id.with("held");
                if r.drag_started()
                    && let Some(m) = r.interact_pointer_pos().and_then(near)
                {
                    ctx.data_mut(|d| d.insert_temp(held_id, m.0));
                }
                if !r.dragged() {
                    ctx.data_mut(|d| d.remove::<usize>(held_id));
                }
                let held = ctx.data(|d| d.get_temp::<usize>(held_id));
                if let (Some(i), Some(q)) = (held, r.interact_pointer_pos()) {
                    grab = Some((i, bounds.shrink(10.0).clamp(q)));
                    ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
                } else if r.hover_pos().and_then(near).is_some() {
                    ctx.set_cursor_icon(egui::CursorIcon::Grab);
                }
            }
            let line = if self.motion {
                rope(&ctx, rope_id, 28, p0, p3, 1.01, vec2(0.03, 0.0), grab)
            } else {
                pts.clone()
            };
            let line_len = measure(&line);
            let reach = line_len[line_len.len() - 1];
            // A fixed number of turns: pulling spreads the coils and thins them.
            let rest = p0.distance(p3).max(1.0);
            let turns = rest * 0.3;
            let thin = (rest / reach.max(1.0)).clamp(0.35, 1.0);
            let dots = ((reach / 1.2) as usize).max(2);
            // The copy unrolls the cord as it goes: the copied part hangs straight, the rest stays
            // coiled. Still, as Windows asks, it stays coiled throughout.
            let open = if self.motion { reach * fill } else { 0.0 };
            pts = (0..=dots)
                .map(|i| {
                    let d = reach * i as f32 / dots as f32;
                    let turn = d / reach.max(1.0) * turns;
                    let fade = (d.min(reach - d) / 20.0).min(1.0);
                    let coiled = ((d - open) / 24.0).clamp(0.0, 1.0);
                    walk(&line, &line_len, d)
                        + vec2(turn.sin() * 7.0, turn.cos() * 3.5) * fade * thin * coiled
                })
                .collect();
            len = measure(&pts);
            if self.motion {
                let i = (open / reach.max(1.0) * dots as f32).round() as usize;
                unrolled = Some(len[i.min(dots)]);
            }
        }
        let total = len[len.len() - 1];
        let at = |d: f32| walk(&pts, &len, d);
        let wire = if vertical { 2.0 } else { 3.0 };
        p.add(egui::Shape::line(pts.clone(), Stroke::new(wire, t.border)));

        // The copied part, lit as far as the copy has really gone.
        let reach = unrolled.unwrap_or(total * fill);
        let done = matches!(phase, Phase::Done(_));
        let sweep = ctx.animate_bool_with_time(key("sweep"), done, secs(0.9));
        let along = move |q: Pos2| if vertical { q.y } else { q.x };
        if fill > 0.001 {
            let sweep_x = if done && self.motion && sweep < 1.0 {
                along(p0) - 80.0 + (span + 160.0) * sweep
            } else {
                f32::MIN
            };
            let (accent, glint) = (t.accent, t.glint);
            let width = if vertical { 3.0 } else { 4.0 };
            let lit = egui::epaint::PathStroke::new_uv(width, move |_, pos| {
                let d = along(pos) - sweep_x + 40.0;
                let w = if (0.0..80.0).contains(&d) {
                    (std::f32::consts::PI * d / 80.0).sin().powi(2)
                } else {
                    0.0
                };
                mix(accent, glint, w)
            });
            let step = if vertical { 1.2 } else { 3.0 };
            let steps = ((reach / step) as usize).max(2);
            let dense: Vec<Pos2> = (0..=steps)
                .map(|i| at(reach * i as f32 / steps as f32))
                .collect();
            p.add(egui::Shape::line(dense, lit));
        }
        if running && self.motion {
            // Files riding the cable; across all of it while the amount is not known yet.
            let reach = if known { reach } else { total };
            let gap = 64.0;
            // Paused, they stand still where they were.
            let paused_for = self.paused_at.map_or(0.0, |at| at.elapsed().as_secs_f64());
            let now = ctx.input(|i| i.time) - paused_for;
            let mut d = (now as f32 * 120.0).rem_euclid(gap);
            while d < reach {
                let fade = (d / 24.0).min(1.0) * ((reach - d) / 24.0).min(1.0);
                p.rect(
                    Rect::from_center_size(at(d), vec2(8.0, 10.0)),
                    2,
                    t.glint.gamma_multiply(fade),
                    Stroke::new(1.5, t.bg.gamma_multiply(fade)),
                    StrokeKind::Outside,
                );
                d += gap;
            }
        }
        if known {
            let head = at(reach);
            p.add(
                egui::Shadow {
                    offset: [0, 0],
                    blur: 14,
                    spread: 1,
                    color: t.accent.gamma_multiply(0.5),
                }
                .as_shape(
                    Rect::from_center_size(head, egui::Vec2::splat(10.0)),
                    egui::CornerRadius::same(5),
                ),
            );
            p.circle_filled(head, 5.0, t.accent);
            p.circle_stroke(head, 5.0, Stroke::new(1.5, t.bg));
        }
        if running {
            let still = !self.motion || self.paused_at.is_some();
            ctx.request_repaint_after(Duration::from_millis(if still { 500 } else { 16 }));
        }

        // The tick lands only when nothing went wrong.
        let seal = ctx.animate_bool_with_easing(
            key("seal"),
            phase == Phase::Done(0),
            egui::emath::easing::cubic_out,
        );
        let body = mix(t.border, t.ink, 0.55);
        let settle = |d: egui::Vec2| (d + (axis - d) * plug).normalized();
        let (d0, d3) = if phone_at_b {
            (axis, settle((p3 - c2).normalized()))
        } else {
            (settle((c1 - p0).normalized()), axis)
        };
        connector(p, p0, -d0, body, t.border);
        connector(p, p3, d3, mix(body, t.accent, seal), t.border);
        (plug, seal)
    }

    /// Percent or outcome for a copy onto a phone, at `mid`, with its note at `sub` when given.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn mid_words(
        &self,
        ui: &egui::Ui,
        t: &Tokens,
        (mid, sub, align): (Pos2, Option<Pos2>, Align2),
        size: f32,
        phase: Phase,
        done_word: &str,
        unplugged: bool,
    ) {
        let note = |text: &str| {
            if let Some(at) = sub {
                put(ui, at, align, txt(text, 12.0, 400.0, t.muted), 160.0);
            }
        };
        match phase {
            Phase::Idle => {}
            Phase::Running => {
                let percent = format!("{:.0}%", (self.fraction.unwrap_or(0.0) * 100.0).floor());
                tabular(ui, mid, align, &percent, |s| txt(s, size, 600.0, t.ink));
                note(&self.time_left_now().unwrap_or_default());
            }
            Phase::Stopped => {
                put(ui, mid, align, txt("Stopped", size, 600.0, t.ink), 150.0);
                if unplugged {
                    note("Phone unplugged");
                }
            }
            Phase::Done(_) => {
                put(ui, mid, align, txt(done_word, size, 600.0, t.accent), 150.0);
            }
        }
    }

    /// The cable across the top of the page and the words under its ends, all from real state.
    fn hero(&mut self, ui: &mut egui::Ui, t: &Tokens, height: f32) {
        // Half widths of the two glyphs at 36 points, so they line up with the words under them.
        const PHONE: f32 = 11.0;
        const FOLDER: f32 = 18.0;
        let w = ui.available_width();
        let narrow = w < 560.0;
        let (rect, response) = ui.allocate_exact_size(vec2(w, height), egui::Sense::hover());
        let (lx, rx) = (rect.left(), rect.right());
        let by = rect.bottom() - if narrow { 42.0 } else { 46.0 };
        let y = rect.top() + (by - rect.top() - 4.0) * 0.5;
        let phone = pos2(lx + PHONE, y);
        let folder = pos2(rx - FOLDER, y);
        let a = pos2(phone.x + PHONE + 16.0, y);
        let b = pos2(folder.x - FOLDER - 16.0, y);
        let loose = pos2(b.x - (b.x - a.x) * 0.42, y + (by - y - 22.0).max(16.0));
        let sag = if narrow { 16.0 } else { 30.0 };
        let (adb, mtp) = self.connected();
        let phase = self.phase();
        let connected = !adb.is_empty() || mtp.is_some();
        // The courier waits by a plugged-in phone and carries the backup; with no phone, the
        // cable's loose plug asks for one.
        if (self.job == Job::Backup && phase != Phase::Idle) || (phase == Phase::Idle && connected)
        {
            let area = Rect::from_min_max(rect.min, pos2(rx, by - 8.0));
            self.courier(ui, t, area, phase);
        } else {
            let (plug, seal) = self.cable(
                ui,
                t,
                Cord {
                    id: "backup",
                    a,
                    b,
                    loose,
                    sag,
                    phase,
                    connected,
                    phone_at_b: false,
                    coil: None,
                },
            );
            let shown = self.adb_phone().map(|p| p.0);
            let (glyph, size) = self.device_icon(shown.as_deref(), 36.0);
            icon(ui, phone, glyph, size, mix(t.muted, t.ink, plug));
            icon(ui, folder, ICON_FOLDER, 36.0, mix(t.ink, t.accent, seal));
            badge(ui, t, folder + vec2(FOLDER - 3.0, 17.0), seal);
        }

        // What each end says.
        let free = self.free_space();
        let free_words = free.map_or(String::new(), |f| format!("{} free on this PC", size(f)));
        let dest_name = self.dest.file_name().map_or_else(
            || self.dest.display().to_string(),
            |n| n.to_string_lossy().into(),
        );
        let allow = self
            .phones
            .as_ref()
            .is_some_and(|p| p.contains(&Phone::Unauthorized));
        let (name, how) = match (adb.as_slice(), mtp) {
            ([(model, _)], _) => (
                model.clone(),
                self.adb_phone()
                    .map_or(String::new(), |p| self.phone_note(&p.0)),
            ),
            ([_, ..], _) => (
                format!("{} phones", adb.len()),
                adb.iter()
                    .map(|(m, _)| m.as_str())
                    .collect::<Vec<_>>()
                    .join(", "),
            ),
            (_, Some(_)) if self.two_in_file_transfer() => (
                "Two phones in File transfer mode".to_string(),
                "Unplug one, or turn on USB debugging on it".to_string(),
            ),
            (_, Some(name)) => (name, "File transfer mode".to_string()),
            _ if phase == Phase::Running => ("Your phone".to_string(), String::new()),
            _ if self.phones.is_none() => ("Looking for your phone".to_string(), String::new()),
            _ if allow => (
                "Tap Allow on your phone".to_string(),
                "Unlock it to see the question".to_string(),
            ),
            _ => (
                "No phone yet".to_string(),
                "Plug it in with a USB cable and unlock it".to_string(),
            ),
        };
        let percent = self
            .fraction
            .map(|f| format!("{:.0}%", (f * 100.0).floor()));
        let (word, word_ink, word_note) = match phase {
            Phase::Idle => (None, t.ink, String::new()),
            Phase::Running => (percent, t.ink, self.time_left_now().unwrap_or_default()),
            Phase::Stopped => (Some("Stopped".to_string()), t.ink, String::new()),
            Phase::Done(n) => {
                let copied: usize = match &self.result {
                    Some(Ok(done)) => done.iter().map(|s| s.copied).sum(),
                    _ => 0,
                };
                let note = if copied == 0 && n == 0 {
                    "Nothing new to copy".to_string()
                } else {
                    format!("{} copied", files(copied))
                };
                if n == 0 {
                    (Some("Backed up".to_string()), t.accent, note)
                } else {
                    (Some("Finished".to_string()), t.warning, note)
                }
            }
        };
        response.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::Role::Image,
                true,
                format!(
                    "{name}. {how}. {}. {word_note}. Saves to {dest_name}. {free_words}.",
                    word.as_deref().unwrap_or_default()
                ),
            )
        });

        let (title_size, sub_y) = if narrow {
            (15.0, by + 22.0)
        } else {
            (18.0, by + 26.0)
        };
        let title = |s: &str| txt(s, title_size, 600.0, t.ink);
        let sub = |s: &str| txt(s, 12.0, 400.0, t.muted);
        let left_top = Align2::LEFT_TOP;
        let full = rx - lx;
        if narrow {
            // Room for one end only: the folder's words join the phone's while idle.
            let line = match phase {
                Phase::Idle if adb.is_empty() && !how.is_empty() => how.clone(),
                Phase::Idle if free_words.is_empty() => format!("To {dest_name}"),
                Phase::Idle => format!("To {dest_name}, {free_words}"),
                _ => word_note.clone(),
            };
            let name_max = if word.is_some() { full - 118.0 } else { full };
            put(ui, pos2(lx, by), left_top, title(&name), name_max);
            put(ui, pos2(lx, sub_y), left_top, sub(&line), full);
        } else {
            let right_max = full / 2.0 - 80.0;
            let left_max = if word.is_some() {
                right_max
            } else {
                full * 0.6
            };
            put(ui, pos2(lx, by), left_top, title(&name), left_max);
            put(ui, pos2(lx, sub_y), left_top, sub(&how), left_max);
            // The whole path, so where backups go is plain without opening Settings; cut in the
            // middle when long. Dropped 4 points so its baseline meets the larger name.
            let path = self.dest.display().to_string();
            let path = short_path_in(ui, &path, 13.0, 600.0, right_max);
            let shown = put(
                ui,
                pos2(rx, by + 4.0),
                Align2::RIGHT_TOP,
                txt(&path, 13.0, 600.0, t.ink),
                right_max,
            );
            ui.interact(shown, ui.scope_id().with("dest"), egui::Sense::hover())
                .on_hover_text(self.dest.display().to_string());
            put(
                ui,
                pos2(rx, sub_y),
                Align2::RIGHT_TOP,
                sub(&free_words),
                right_max,
            );
        }
        // Percent or outcome: in the middle, or at the right when narrow.
        let (mid, mid_align) = if narrow {
            (rx, Align2::RIGHT_TOP)
        } else {
            (rect.center().x, Align2::CENTER_TOP)
        };
        if let Some(word) = &word {
            tabular(ui, pos2(mid, by), mid_align, word, |s| {
                txt(s, title_size, 600.0, word_ink)
            });
        }
        if !narrow {
            put(ui, pos2(mid, sub_y), mid_align, sub(&word_note), 160.0);
        }
    }

    /// Over the middle of the page while the helper installs, so a phone waiting for a tap is
    /// not missed. Draws nothing at any other time.
    pub(crate) fn install_card(&self, ui: &mut egui::Ui, t: &Tokens) {
        if !self.running() || self.status != phone::HELPER_INSTALLING {
            return;
        }
        // Centred by the height it had last frame, so it fits its words at any width.
        let id = ui.scope_id().with("install card");
        let height = ui.data(|d| d.get_temp(id)).unwrap_or(180.0);
        let page = ui.clip_rect();
        let width = (page.width() - 32.0).min(440.0);
        let card = Rect::from_center_size(page.center(), vec2(width, height));
        let (glyph, size) = self.device_icon(self.adb_phone().map(|p| p.0).as_deref(), 44.0);
        let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(card));
        let drawn = egui::Frame::new()
            .fill(t.surface)
            .stroke(Stroke::new(1.0, t.border))
            .corner_radius(12)
            .inner_margin(24)
            .show(&mut ui, |ui| {
                ui.set_width(width - 48.0);
                ui.vertical_centered(|ui| {
                    ui.label(
                        RichText::new(glyph)
                            .font(FontId::new(size, FontFamily::Name("icons".into())))
                            .color(t.accent),
                    );
                    ui.add_space(8.0);
                    ui.label(txt(INSTALL_CARD.0, 22.0, 600.0, t.ink));
                    ui.add_space(6.0);
                    ui.add(egui::Label::new(txt(INSTALL_CARD.1, 13.0, 400.0, t.muted)).wrap());
                });
            });
        let height = drawn.response.rect.height();
        ui.data_mut(|d| d.insert_temp(id, height));
    }

    pub(crate) fn backup_tab(&mut self, ui: &mut egui::Ui, t: &Tokens) -> Cmd {
        let busy = self.busy.load(Ordering::Relaxed);
        let muted = |s: &str| RichText::new(s).color(t.muted);
        let (adb, mtp) = self.connected();
        let ready = !adb.is_empty() || mtp.is_some();
        // File transfer mode can only reach files.
        let mtp_only = adb.is_empty() && mtp.is_some();
        // Two phones in File transfer mode cannot be told apart, so neither is backed up.
        let two_mtp = mtp_only && self.two_in_file_transfer();
        if !adb.is_empty() && !busy {
            self.measure();
        }
        // Sizes are of the first phone: with more, they would say the wrong thing.
        let measured = if adb.len() == 1 {
            self.measured()
                .map(|(apps, t)| (apps, t.kinds.map(u64::from), t.total.into()))
        } else {
            None
        };
        let sizes_err = self.sizes_problem(adb.len(), measured.is_some());
        // What the next backup copies, how long that takes and the room after it, for one phone.
        let estimate = if adb.len() == 1 && !busy {
            self.read_held();
            let files_on = self.pick.files && self.pick.kinds.contains(&true);
            self.estimate(files_on, self.pick.apps)
        } else {
            None
        };
        let room_warning = estimate.as_ref().and_then(|e| e.1.clone());
        // WhatsApp's own chat backup goes with the files: when it was made, for one phone.
        let whatsapp = if adb.len() == 1 && !busy && self.pick.files {
            self.wa_on_phone()
        } else {
            None
        };

        // The cable takes what the tiles leave, so it grows with the window. The same height with
        // or without a phone, so plugging one in moves nothing.
        let width = ui.available_width();
        let (cols, small) = tile_grid(width, 0.0, TILES.len());
        let block = TILES.len().div_ceil(cols) as f32 * (small.y + TILE_GAP);
        // Everything else the first screen must show: page margin, gap, the row above the tiles,
        // and any battery warnings and limits.
        let low = self
            .phones
            .iter()
            .flatten()
            .filter(|p| {
                matches!(
                    p,
                    Phone::Adb {
                        battery: Some(_),
                        ..
                    }
                )
            })
            .count() as f32
            + f32::from(u8::from(sizes_err.is_some()))
            + f32::from(u8::from(room_warning.is_some()))
            + f32::from(u8::from(whatsapp.is_some()));
        let limits_row = if self.pick.limits().is_empty() {
            0.0
        } else {
            24.0
        };
        // The switch for a phone that backs itself up, and what became of the last plug-in.
        let auto_folder = if busy { None } else { self.auto_folder() };
        let auto_rows = f32::from(u8::from(auto_folder.is_some()))
            + f32::from(u8::from(self.auto_said.is_some()));
        // The body starts below the page heading, which this leaves out.
        let rest = ui.clip_rect().bottom()
            - ui.cursor().top()
            - 14.0
            - 8.0
            - HIT
            - 3.0 * ui.spacing().item_spacing.y
            - low * 28.0
            - limits_row
            - auto_rows * 24.0;
        let min = if width < 560.0 { 136.0 } else { 148.0 };
        let hero = (rest - block).clamp(min, 300.0);
        self.hero(ui, t, hero);
        ui.add_space(8.0);
        self.battery_warnings(ui, t);
        if let Some(why) = sizes_err {
            ui.add(egui::Label::new(RichText::new(why).color(t.warning)).wrap());
        }
        if let Some(warning) = &room_warning {
            ui.add(egui::Label::new(RichText::new(warning).color(t.warning)).wrap());
        }
        if let Some(chats) = &whatsapp {
            ui.add(egui::Label::new(muted(chats)).wrap());
        }
        if let Some(said) = &self.auto_said {
            ui.add(egui::Label::new(muted(said)).wrap());
        }

        let phase = self.phase();
        if ready {
            ui.horizontal(|ui| {
                ui.set_min_height(HIT);
                let heading = match phase {
                    Phase::Running => "Backing up",
                    Phase::Done(_) => "What was backed up",
                    Phase::Stopped => "What was copied",
                    Phase::Idle => "What to back up",
                };
                ui.label(txt(heading, 13.0, 600.0, t.ink));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if phase == Phase::Idle && quiet(ui, t, "Choose folders…", true).clicked() {
                        self.choosing = true;
                    }
                });
            });
            self.tiles(ui, t, rest - hero, phase, mtp_only, measured);
            let limits = self.pick.limits();
            if !limits.is_empty() {
                ui.add(egui::Label::new(txt(&limits, 12.0, 400.0, t.muted)).wrap());
            }
            if let Some(folder) = auto_folder {
                let mut on = self.auto.contains_key(&folder);
                let switch = ui.checkbox(&mut on, AUTO_SWITCH).on_hover_text(AUTO_HOW);
                if switch.changed() {
                    if on {
                        self.auto.insert(folder, 0);
                    } else {
                        self.auto.remove(&folder);
                    }
                }
            }
            if adb.len() > 1 {
                ui.label(muted("Each phone gets its own backup folder."));
            }
            if mtp_only {
                ui.label(muted(if self.adb_ok {
                    "Turn on USB debugging to include apps, contacts and messages."
                } else {
                    "USB debugging also needs adb, Google's free tool."
                }));
                self.connect_help(ui, t, false);
            }
        } else if let Some(phones) = &self.phones {
            let (allow, bad_usb, stuck) = (
                phones.contains(&Phone::Unauthorized),
                phones.contains(&Phone::UsbFailed),
                phones.contains(&Phone::Stuck),
            );
            if allow {
                ui.add(
                    egui::Label::new(
                        "Unlock the phone. It asks whether to allow USB debugging from this computer.",
                    )
                    .wrap(),
                );
            } else {
                ui.horizontal(|ui| {
                    ui.set_min_height(HIT - 14.0);
                    ui.label(txt("Connect your phone", 13.0, 600.0, t.ink));
                });
                if bad_usb {
                    ui.add(
                        egui::Label::new(
                            RichText::new(
                                "Windows found a USB device it cannot use. If that is your phone, unplug it, unlock it and plug it in again. Still nothing? Try another cable and USB port: some cables only charge.",
                            )
                            .color(t.error),
                        )
                        .wrap(),
                    );
                }
                if stuck {
                    ui.add(
                        egui::Label::new(
                            RichText::new(
                                "A phone is plugged in, but USB debugging is not answering. Unplug it, unlock it and plug it in again. Still nothing? Turn USB debugging off and on again in Developer options.",
                            )
                            .color(t.error),
                        )
                        .wrap(),
                    );
                }
                steps(
                    ui,
                    t,
                    &[
                        "Plug it into this computer with a USB cable.",
                        "Unlock it, tap the USB notification and choose File transfer.",
                        "For apps, contacts and messages, also turn on USB debugging.",
                    ],
                );
                if !self.adb_ok {
                    ui.label(muted("USB debugging also needs adb, Google's free tool."));
                }
            }
            ui.add_space(10.0);
            self.connect_help(ui, t, true);
        }

        let files_on = self.pick.files && self.pick.kinds.contains(&true);
        let apps_on = !mtp_only && self.pick.apps;
        let picked = files_on || apps_on || (!mtp_only && self.pick.data);
        let name = match (adb.as_slice(), mtp) {
            ([(model, _)], _) => model.clone(),
            ([_, ..], _) => format!("{} phones", adb.len()),
            (_, Some(name)) => name,
            _ => String::new(),
        };
        // Words only, never a block: a repeat backup copies just what changed, and the backup
        // itself checks the exact room it needs.
        let estimated = estimate.map(|e| e.0);
        let needs = estimated.or_else(|| {
            measured.map(|(apps, _, total)| {
                let bytes = if files_on { total } else { 0 } + if apps_on { apps } else { 0 };
                match self.free.as_ref().and_then(|f| f.1) {
                    Some(free) if bytes > free => {
                        format!("Needs up to {}, only {} free", size(bytes), size(free))
                    }
                    _ => format!("About {}", size(bytes)),
                }
            })
        });
        // Said before the phone shows its install screen, so the user expects it.
        let needs = match (needs, !mtp_only && self.pick.data) {
            (needs, false) => needs,
            (None, true) => Some(HELPER_NOTE.into()),
            (Some(n), true) => Some(format!("{n}. {HELPER_NOTE}")),
        };
        let report_saved =
            matches!(&self.result, Some(Ok(done)) if done.iter().all(|s| s.report_saved));
        let (title, note) = match phase {
            Phase::Running if self.again => (
                running_words(&self.status, &self.now).0,
                "The unlocked backup runs when this one ends.".into(),
            ),
            Phase::Running => running_words(&self.status, &self.now),
            Phase::Done(0) => ("Backup finished".into(), done_note(0, report_saved).into()),
            Phase::Done(n) => (finished_with(n), done_note(n, report_saved).into()),
            Phase::Stopped => (
                self.stopped_at.map_or("Backup stopped".into(), |f| {
                    format!("Stopped at {:.0}%", (f * 100.0).floor())
                }),
                "Copied files are safe.".into(),
            ),
            Phase::Idle if !ready => ("Connect a phone to start".into(), String::new()),
            Phase::Idle if two_mtp => ("Connect one phone at a time".into(), TWO_PHONES.into()),
            Phase::Idle if !picked => ("Pick something to back up".into(), String::new()),
            Phase::Idle if adb.len() > 1 => (
                format!("Ready to back up {name}"),
                needs.unwrap_or_default(),
            ),
            Phase::Idle => ("Ready to back up".into(), needs.unwrap_or_default()),
        };
        let note = if !ready && phase == Phase::Stopped {
            "Connect a phone to try again.".into()
        } else {
            note
        };
        let open = match (phase, &self.result) {
            (Phase::Done(_), Some(Ok(done))) => Some(match done.as_slice() {
                [one] => one.root.clone(),
                _ => self.dest.clone(),
            }),
            _ => None,
        };
        Cmd {
            title,
            note,
            label: match phase {
                Phase::Done(_) => "Open folder",
                Phase::Stopped => "Try again",
                _ => "Back up now",
            },
            // The phone takes one File transfer session: the folder list's ends in a moment.
            enabled: open.is_some()
                || ready && picked && !two_mtp && !(mtp_only && self.mtp_reading),
            plan: None,
            open,
            again: matches!(phase, Phase::Done(_) | Phase::Stopped),
        }
    }

    /// How to get a phone connected: the help page, and Wi-Fi when `wifi`. Without adb, the way
    /// to get it comes first.
    pub(crate) fn connect_help(&mut self, ui: &mut egui::Ui, t: &Tokens, wifi: bool) {
        // While a job runs, Wi-Fi waits; Settings and Help open, as from the bar.
        let free = !self.running();
        ui.horizontal_wrapped(|ui| {
            if !self.adb_ok && quiet(ui, t, "Get adb in Settings", true).clicked() {
                self.go(Tab::Settings);
            }
            if quiet(ui, t, "How to turn on USB debugging", true).clicked() {
                self.help_from = self.tab;
                self.go(Tab::Help);
            }
            if wifi && quiet(ui, t, "Connect over Wi-Fi", free).clicked() {
                self.wifi_open = true;
            }
        });
    }

    /// What a backup can hold, as tiles filling the width and any spare height.
    fn tiles(
        &mut self,
        ui: &mut egui::Ui,
        t: &Tokens,
        room: f32,
        phase: Phase,
        mtp_only: bool,
        measured: Option<(u64, [u64; 5], u64)>,
    ) {
        let (cols, each) = tile_grid(ui.available_width(), room, TILES.len());
        let full = ui.available_width();
        let sized = |bytes: u64| match bytes {
            0 => "None found".to_string(),
            n => size(n),
        };
        let stopped = phase == Phase::Stopped;
        let progress = self
            .tiles
            .filter(|_| self.job == Job::Backup && (phase == Phase::Running || stopped));
        for (row, chunk) in TILES.chunks(cols).enumerate() {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = TILE_GAP;
                for (k, (glyph, name, note)) in chunk.iter().enumerate() {
                    let i = row * cols + k;
                    let dim = i >= KINDS.len() && mtp_only;
                    let on = match i {
                        5 => !dim && self.pick.apps,
                        6 => !dim && self.pick.data,
                        k => self.pick.files && self.pick.kinds[k],
                    };
                    let line = match (i, measured, progress) {
                        _ if dim => "Not in this mode".to_string(),
                        _ if on && phase == Phase::Done(0) => "Copied".to_string(),
                        (0..6, _, Some((done, total))) if on => {
                            tile_progress(done[i], total[i], stopped)
                        }
                        // Contacts and messages are saved once the files are in.
                        (6, _, Some((done, total))) if on => match stopped {
                            true => "Not copied".to_string(),
                            false if done == total => "Saving".to_string(),
                            false => "Waiting".to_string(),
                        },
                        (0..5, Some((_, kinds, _)), _) => sized(kinds[i]),
                        (5, Some((apps, ..)), _) => sized(apps),
                        _ => (*note).to_string(),
                    };
                    // A lone tile on the last row takes the whole row.
                    let this = if chunk.len() == 1 {
                        vec2(full, each.y)
                    } else {
                        each
                    };
                    let item = (*glyph, *name, line.as_str());
                    if tile(ui, t, item, on, phase != Phase::Idle, dim, this) {
                        match i {
                            5 => self.pick.apps = !self.pick.apps,
                            6 => self.pick.data = !self.pick.data,
                            k => toggle_kind(&mut self.pick, k),
                        }
                    }
                }
            });
            if (row + 1) * cols < TILES.len() {
                ui.add_space(TILE_GAP - ui.spacing().item_spacing.y);
            }
        }
    }

    /// The backup folder of the one USB-debugging phone, once read: only a phone backed up
    /// here before can back itself up.
    fn auto_folder(&self) -> Option<PathBuf> {
        let (serial, _) = self.adb_phone()?;
        if self.connected().0.len() != 1 {
            return None;
        }
        match &self.held {
            Some((s, d, Some(Ok(Some((root, _)))))) if *s == serial && *d == self.dest => {
                Some(root.clone())
            }
            _ => None,
        }
    }

    /// The first USB-debugging phone's serial and model.
    pub(crate) fn adb_phone(&self) -> Option<(String, String)> {
        self.phones.iter().flatten().find_map(|p| match p {
            Phone::Adb { serial, model, .. } => Some((serial.clone(), model.clone())),
            _ => None,
        })
    }

    /// Reads the sizes on the phone in the background, unless they are known or being read.
    /// A reading cut short (a job ran meanwhile, or the phone did not finish it) is not kept as
    /// the phone's sizes: it is read again a little later, and a phone that did not finish says
    /// why above the tiles.
    pub(crate) fn measure(&mut self) {
        let Some((serial, _)) = self.adb_phone() else {
            return;
        };
        if self.fixture != Fixture::Real
            || self.running()
            || self.sizes.as_ref().is_some_and(|(s, _)| *s == serial)
            || self.measure_after.is_some_and(|t| Instant::now() < t)
        {
            return;
        }
        self.sizes = Some((serial.clone(), None));
        let (started, asked) = (self.job_id, serial.clone());
        self.later(
            move || backup::read_sizes(&asked),
            move |app, r| {
                let undisturbed = started == app.job_id && !app.running();
                match sizes_reading(undisturbed, r.and_then(|r| r)) {
                    // Sizes for a phone that was swapped for another while they were read are
                    // dropped.
                    Ok(sizes) if app.sizes.as_ref().is_some_and(|(s, _)| *s == serial) => {
                        app.sizes = Some((serial, Some(sizes)));
                        app.tally = None;
                        app.measure_after = None;
                        app.sizes_err = None;
                    }
                    Ok(_) => {}
                    Err(why) => {
                        if let Some(why) = why {
                            app.sizes_err = Some((serial.clone(), why));
                        }
                        app.sizes.take_if(|(s, m)| *s == serial && m.is_none());
                        app.measure_after = Some(Instant::now() + MEASURE_AGAIN);
                        app.ctx.request_repaint_after(MEASURE_AGAIN);
                    }
                }
            },
        );
    }

    /// The line about WhatsApp's chat backups on the one USB-debugging phone, once they were
    /// looked for; None when the phone has none. Looked for once per phone, in the background.
    pub(crate) fn wa_on_phone(&mut self) -> Option<String> {
        let (serial, _) = self.adb_phone()?;
        if let Some((s, found)) = &self.wa_phone
            && *s == serial
        {
            return found.as_deref().and_then(whatsapp_line);
        }
        if self.fixture != Fixture::Real || self.running() {
            return None;
        }
        self.wa_phone = Some((serial.clone(), None));
        let asked = serial.clone();
        self.later(
            move || whatsapp::on_phone(&phone::AdbDevice::new(asked.as_str())),
            move |app, r| {
                if let Some((s, found)) = &mut app.wa_phone
                    && *s == serial
                {
                    *found = Some(r.and_then(|r| r).unwrap_or_default());
                }
            },
        );
        None
    }

    /// Reads the files the connected phone's backup folder holds in the background, unless they
    /// are known or being read for this phone and backup folder.
    pub(crate) fn read_held(&mut self) {
        let Some((serial, model)) = self.adb_phone() else {
            return;
        };
        if self.fixture != Fixture::Real
            || self.running()
            || self
                .held
                .as_ref()
                .is_some_and(|(s, d, _)| *s == serial && *d == self.dest)
        {
            return;
        }
        let dest = self.dest.clone();
        self.held = Some((serial.clone(), dest.clone(), None));
        let (asked, at) = (serial.clone(), dest.clone());
        self.later(
            move || {
                let phone = phone::AdbDevice::new(asked.as_str());
                match backup::next_folder(&phone, &model, &at)? {
                    Some(root) => estimate::held_files(&root).map(|held| Some((root, held))),
                    None => Ok(None),
                }
            },
            move |app, r| {
                if let Some((s, d, state)) = &mut app.held
                    && *s == serial
                    && *d == dest
                {
                    *state = Some(r.and_then(|r| r));
                }
            },
        );
    }

    /// The estimate before a backup of the one USB-debugging phone: its line, and a warning when
    /// the backup drive is short of room. None until the phone's sizes and its backup folder are
    /// read, or when either could not be.
    fn estimate(&self, files_on: bool, apps_on: bool) -> Option<(String, Option<String>)> {
        let (serial, model, wifi) = self.phones.iter().flatten().find_map(|p| match p {
            Phone::Adb {
                serial,
                model,
                wifi,
                ..
            } => Some((serial, model, *wifi)),
            _ => None,
        })?;
        let Some((s, Some((list, apps)))) = &self.sizes else {
            return None;
        };
        let Some((h, d, Some(Ok(held)))) = &self.held else {
            return None;
        };
        if s != serial || h != serial || *d != self.dest {
            return None;
        }
        let none = estimate::Held::new();
        let mut new = if files_on {
            estimate::new_since(list, held.as_ref().map_or(&none, |(_, h)| h), &self.pick)
        } else {
            estimate::New::default()
        };
        // An app's installer is copied again only when the app was updated, which the phone's
        // sizes do not show: only a first backup counts them all.
        if apps_on && held.is_none() {
            new.bytes = new.bytes.saturating_add(*apps);
        }
        let way = if wifi {
            estimate::Way::Wifi
        } else {
            estimate::Way::Usb
        };
        let saved = self.speeds.get(&speed_key(way, model)).copied();
        let speed = estimate::speed_or_guess(saved, way);
        let time = estimate::took(new.bytes, new.files, speed, way);
        let free = self
            .free
            .as_ref()
            .filter(|f| f.0 == self.dest)
            .and_then(|f| f.1);
        let total = self
            .drive_size
            .as_ref()
            .filter(|(d, _)| *d == self.dest)
            .map(|(_, total)| *total);
        let room = estimate::room(new.bytes, free.zip(total));
        Some((
            estimate::line(&new, held.is_none(), &time, &room),
            room.warning(),
        ))
    }

    /// Keeps the speed the backup that just ended reached, for the next estimate of the same
    /// phone over the same connection. Only a backup of one phone over USB debugging teaches
    /// anything: with two, the bytes are shared between them.
    pub(crate) fn learn_speed(&mut self, done: &[Summary]) {
        let ([one], Some((copied, _))) = (done, self.tiles) else {
            return;
        };
        if !self.timed {
            return;
        }
        let Some(way) = self.phones.iter().flatten().find_map(|p| match p {
            Phone::Adb { model, wifi, .. } if *model == one.name => Some(if *wifi {
                estimate::Way::Wifi
            } else {
                estimate::Way::Usb
            }),
            _ => None,
        }) else {
            return;
        };
        let bytes = copied.iter().fold(0u64, |a, b| a.saturating_add(*b));
        if let Some(speed) = estimate::learned(bytes, self.progress_from.elapsed()) {
            let key = speed_key(way, &one.name);
            let old = self.speeds.get(&key).copied();
            self.speeds.insert(key, estimate::mixed(old, speed));
        }
    }

    /// Why the sizes of the one USB-debugging phone could not be read, while none are known.
    fn sizes_problem(&self, adb_phones: usize, measured: bool) -> Option<String> {
        let (serial, why) = self.sizes_err.as_ref()?;
        let current = self.adb_phone().is_some_and(|(s, _)| s == *serial);
        (adb_phones == 1 && current && !measured).then(|| why.clone())
    }

    /// The room left on the backup folder's drive, read in the background and again a while
    /// after the last reading came; None until it is known. A drive slow to answer is asked
    /// once at a time, so readings never pile up.
    pub(crate) fn free_space(&mut self) -> Option<u64> {
        let stale = match &self.free {
            Some((dest, _, at, asking)) => {
                *dest != self.dest || (!asking && at.elapsed() > FREE_AGAIN)
            }
            None => true,
        };
        if stale {
            let dest = self.dest.clone();
            // The last reading stays shown for the same folder while it is read again.
            let old = self.free.take().filter(|f| f.0 == dest).and_then(|f| f.1);
            self.free = Some((dest.clone(), old, Instant::now(), true));
            self.free_asked += 1;
            let n = self.free_asked;
            self.later(
                move || disk::space_on(&dest),
                move |app, r| {
                    let space = r.ok().flatten();
                    if n == app.free_asked
                        && let (Some((_, total)), Some(f)) = (space, &app.free)
                    {
                        app.drive_size = Some((f.0.clone(), total));
                    }
                    app.free_answer(n, space.map(|(free, _)| free));
                },
            );
        }
        self.free.as_ref().and_then(|f| f.1)
    }

    /// The answer to free-space question number `n`. Only the newest question's answer counts:
    /// going from A to B and back to A asks about A twice, and the first answer may come last.
    fn free_answer(&mut self, n: u64, room: Option<u64>) {
        if n != self.free_asked {
            return;
        }
        if let Some((_, free, at, asking)) = &mut self.free {
            *free = room;
            *at = Instant::now();
            *asking = false;
        }
    }

    /// The connected phone's apps size and the sizes for the current choices, once measured.
    pub(crate) fn measured(&mut self) -> Option<(u64, &Tally)> {
        let serial = self.adb_phone().map(|p| p.0);
        let Some((s, Some((list, apps)))) = &self.sizes else {
            return None;
        };
        if Some(s) != serial.as_ref() {
            return None;
        }
        if self.tally.as_ref().is_none_or(|(p, _)| *p != self.pick) {
            self.tally = Some((self.pick.clone(), backup::tally(list, &self.pick)));
        }
        Some((*apps, &self.tally.as_ref()?.1))
    }

    /// Folders, types and the size limit for photos, videos and files, with the size of each.
    pub(crate) fn choose_dialog(&mut self, ctx: &egui::Context, t: &Tokens) {
        let serial = self.adb_phone().map(|p| p.0);
        let mtp = match self.connected() {
            (adb, Some(name)) if adb.is_empty() => Some(name),
            _ => None,
        };
        if let Some(name) = &mtp {
            self.read_mtp_folders(name);
        }
        let tally = self.measured().map(|(_, t)| {
            (
                t.folders.clone(),
                t.kinds.map(u64::from),
                u64::from(t.total),
                t.count,
            )
        });
        let mtp_list = self
            .mtp_folders
            .as_ref()
            .filter(|(n, _)| Some(n) == mtp.as_ref())
            .map(|(_, list)| list);
        let reading = matches!(&self.sizes, Some((s, None)) if Some(s) == serial.as_ref())
            || matches!(mtp_list, Some(None));
        // Each folder the choice can name, with its size when it is known.
        let known: Option<std::collections::BTreeMap<String, Option<u64>>> =
            match (&tally, mtp_list) {
                (Some((sizes, ..)), _) => {
                    Some(sizes.iter().map(|(n, b)| (n.clone(), Some(b.0))).collect())
                }
                (None, Some(Some(Ok(names)))) => {
                    Some(names.iter().map(|n| (n.clone(), None)).collect())
                }
                _ => None,
            };
        let mtp_err = match mtp_list {
            Some(Some(Err(e))) => Some(format!("Could not read the phone's folders: {e}")),
            _ => None,
        };
        let pick = &mut self.pick;
        // A tick box on the left and the size of that choice on the right; long names are cut.
        let row =
            |ui: &mut egui::Ui, on: &mut bool, enabled: bool, label: String, bytes: Option<u64>| {
                ui.horizontal(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if let Some(b) = bytes {
                            ui.label(RichText::new(size(b)).color(t.muted));
                        }
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                            ui.add_enabled(enabled, egui::Checkbox::new(on, label))
                                .changed()
                        })
                        .inner
                    })
                    .inner
                })
                .inner
            };
        let heading = |ui: &mut egui::Ui, s: &str| {
            ui.add_space(4.0);
            ui.label(RichText::new(s).font(semibold(14.0)));
        };
        // Single files need the phone's list, which only USB debugging reads.
        let listed = tally.is_some();
        let mut open_files = false;
        let close = dialog(
            ctx,
            "choose",
            "Choose files to back up",
            480.0,
            "Done",
            |ui| {
                let picked = pick.only.len();
                if picked > 0 {
                    ui.label(format!(
                        "Only the {} you picked {} backed up. Types, folders and size do not apply.",
                        files(picked),
                        if picked == 1 { "is" } else { "are" }
                    ));
                    ui.horizontal(|ui| {
                        if listed && ui.button("Change…").clicked() {
                            open_files = true;
                        }
                        if ui.button("Back up by type and folder").clicked() {
                            pick.only.clear();
                        }
                    });
                } else if listed && ui.button("Pick single files…").clicked() {
                    open_files = true;
                }
                // Greyed out while single files are picked: they decide alone.
                ui.add_enabled_ui(pick.only.is_empty(), |ui| {
                    heading(ui, "Types");
                    for (k, name) in KINDS.iter().enumerate() {
                        let bytes = tally.as_ref().map(|t| t.1[k]);
                        row(ui, &mut pick.kinds[k], true, (*name).into(), bytes);
                    }
                    heading(ui, "Folders");
                    match &known {
                        Some(sizes) => {
                            let mut all = pick.folders.is_empty();
                            if ui.checkbox(&mut all, "All folders").changed() {
                                // Unticking starts with every folder ticked, so one can be left out.
                                pick.folders = if all {
                                    BTreeSet::new()
                                } else {
                                    sizes.keys().cloned().collect()
                                };
                            }
                            // Folders chosen on an earlier run stay listed even when this phone lacks them.
                            let mut names: Vec<String> = sizes
                                .keys()
                                .chain(&pick.folders)
                                .cloned()
                                .collect::<BTreeSet<_>>()
                                .into_iter()
                                .collect();
                            // Files not in a folder go last, after the folders.
                            names.sort_by_key(|n| n.is_empty());
                            let last = pick.folders.len() == 1;
                            for name in names {
                                let mut on = all || pick.folders.contains(&name);
                                // The last ticked folder stays: none ticked would mean all again.
                                let enabled = !all && !(last && on);
                                let bytes = sizes.get(&name).copied().flatten();
                                let label = match name.as_str() {
                                    "" => "Files not in a folder".into(),
                                    n => n.into(),
                                };
                                if row(ui, &mut on, enabled, label, bytes) {
                                    if on {
                                        pick.folders.insert(name);
                                    } else {
                                        pick.folders.remove(&name);
                                    }
                                }
                            }
                        }
                        None if reading => {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label("Reading the phone…");
                            });
                        }
                        None => {
                            let why = mtp_err.as_deref().unwrap_or(
                                "Turn on USB debugging to choose folders and see sizes.",
                            );
                            ui.add(egui::Label::new(RichText::new(why).color(t.muted)).wrap());
                        }
                    }
                    heading(ui, "Size");
                    ui.horizontal_wrapped(|ui| {
                        ui.label("Skip files over");
                        let label = |m: Option<u64>| m.map_or("No limit".into(), size);
                        egui::ComboBox::from_id_salt("max_size")
                            .selected_text(label(pick.max_size))
                            .show_ui(ui, |ui| {
                                for m in [
                                    None,
                                    Some(100_000_000),
                                    Some(500_000_000),
                                    Some(1_000_000_000),
                                    Some(4_000_000_000),
                                ] {
                                    ui.selectable_value(&mut pick.max_size, m, label(m));
                                }
                            });
                    });
                });
                heading(ui, "Checking");
                ui.checkbox(&mut pick.check_contents, "Check file contents");
                ui.label(RichText::new(check_contents_note(mtp.is_some())).color(t.muted));
                if let Some((.., total, n)) = tally {
                    ui.add_space(8.0);
                    ui.label(format!(
                        "About {} in {} will be backed up.",
                        size(total),
                        files(n)
                    ));
                }
            },
        );
        if open_files {
            self.open_phone_picker();
        }
        self.choosing = !close;
        if close {
            // Read again at the next open: the phone's folders may have changed.
            self.mtp_folders = None;
        }
    }

    /// Reads the top folders of the phone `name` in File transfer mode, unless they are read or
    /// being read. Not on test data, and not while a job runs: the phone takes one session.
    fn read_mtp_folders(&mut self, name: &str) {
        let have = self.mtp_folders.as_ref().is_some_and(|(n, _)| n == name);
        if have || self.mtp_reading || self.running() || self.fixture != Fixture::Real {
            return;
        }
        self.mtp_folders = Some((name.to_string(), None));
        self.mtp_reading = true;
        let name = name.to_string();
        self.later(backup::mtp_folders, move |app, r| {
            app.mtp_reading = false;
            if let Some((n, list @ None)) = &mut app.mtp_folders
                && *n == name
            {
                *list = Some(r.and_then(|r| r));
            }
        });
    }

    /// What the last backup did.
    pub(crate) fn backup_result(&mut self, ui: &mut egui::Ui, t: &Tokens) {
        let muted = |s: &str| RichText::new(s).color(t.muted);
        match &self.result {
            Some(Err(e)) => {
                ui.add_space(16.0);
                result_box(t).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        RichText::new("Backup stopped")
                            .font(semibold(16.0))
                            .color(t.error),
                    );
                    // Each error says what to do; not every one is the phone's fault.
                    ui.label(e);
                });
            }
            Some(Ok(summaries)) => {
                if !self.phones_failed.is_empty() {
                    ui.add_space(16.0);
                    result_box(t).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(
                            RichText::new("Backup stopped")
                                .font(semibold(16.0))
                                .color(t.error),
                        );
                        for e in &self.phones_failed {
                            ui.label(e);
                        }
                    });
                }
                for s in summaries {
                    // A clean backup has said all it needs in the command bar.
                    let clean = s.errors.is_empty()
                        && s.data.iter().all(|d| d.1 == Kept::Saved)
                        && s.notes.is_empty()
                        && s.problems.is_empty()
                        && s.full
                        && s.files > 0;
                    if clean {
                        continue;
                    }
                    ui.add_space(16.0);
                    result_box(t).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        let clean = problems(std::slice::from_ref(s)) == 0;
                        let title = match (clean, summaries.len() > 1) {
                            (true, false) => "Backup finished".to_string(),
                            (false, false) => "Backup finished with problems".to_string(),
                            (true, true) => format!("{}: backup finished", s.name),
                            (false, true) => format!("{}: backup finished with problems", s.name),
                        };
                        let ink = if clean { t.ink } else { t.warning };
                        ui.label(RichText::new(title).font(semibold(16.0)).color(ink));
                        let in_backup = files(s.files - s.errors.len().min(s.files));
                        if s.pick.files || s.pick.apps {
                            ui.label(if s.files == 0 {
                                "No files were found on the phone.".to_string()
                            } else if s.copied == 0 && s.errors.is_empty() {
                                format!("Nothing new to copy. The backup already holds {in_backup}.")
                            } else {
                                format!("Copied {} that {} new or changed. The backup now holds {in_backup}.", files(s.copied), words::were(s.copied))
                            });
                        }
                        if !s.errors.is_empty() {
                            let list = if s.report_saved { " The list is in report.txt." } else { "" };
                            ui.label(
                                RichText::new(format!("{} could not be copied. Back up again to retry them.{list}", files(s.errors.len())))
                                    .color(t.error),
                            );
                        }
                        // With no report saved, the screen is the only list of what failed.
                        if !s.report_saved {
                            for e in s.errors.iter().take(SHOWN_ERRORS) {
                                ui.label(RichText::new(e).color(t.error));
                            }
                            if s.errors.len() > SHOWN_ERRORS {
                                ui.label(muted(&format!("…and {} more. Copy problem list copies them all.", count(s.errors.len() - SHOWN_ERRORS))));
                            }
                        }
                        for problem in &s.problems {
                            ui.label(RichText::new(problem).color(t.warning));
                        }
                        if s.full {
                            let mut saved: Vec<_> = s.pick.apps.then(|| "installed apps".to_string()).into_iter().collect();
                            saved.extend(s.data.iter().filter(|d| matches!(d.1, Kept::Saved | Kept::Partly)).map(|d| d.0.to_lowercase()));
                            let refused: Vec<_> = s.data.iter().filter(|d| d.1 == Kept::Refused).map(|d| d.0.to_lowercase()).collect();
                            if !saved.is_empty() {
                                ui.label(format!("Also saved: {}.", saved.join(", ")));
                                if saved.iter().any(|d| d == "contacts") {
                                    ui.label(muted(&format!("Contacts are in data\\contacts.vcf, which Google Contacts or any phone can import. {}", phone_backup::backup::CONTACT_PHOTOS)));
                                }
                            }
                            if !refused.is_empty() {
                                ui.label(format!("Your phone did not allow reading {}.", or_list(&refused)));
                            }
                            // Data this computer could not save has its own note, below.
                            if s.data.iter().any(|d| d.1 == Kept::Partly) {
                                ui.label("Some pictures in picture messages could not be saved. Back up again to try them again.");
                            }
                        } else {
                            ui.label("Apps, contacts and messages were not saved. Turn on USB debugging to include them.");
                        }
                        for note in &s.notes {
                            ui.label(note);
                        }
                        ui.add_space(4.0);
                        ui.horizontal_wrapped(|ui| {
                            if quiet(ui, t, "Open backup folder", true).clicked() {
                                let _ = phone::explorer().arg(&s.root).spawn();
                            }
                            if s.report_saved && quiet(ui, t, "Open report", true).clicked() {
                                let _ = phone::explorer().arg(s.root.join(backup::REPORT)).spawn();
                            }
                            // Copying shows nothing by itself, so the button says it worked for 2 s.
                            let id = egui::Id::unique("copied").with(&s.root);
                            let now = ui.input(|i| i.time);
                            let copied = ui.ctx().data(|d| d.get_temp::<f64>(id)).is_some_and(|at| now - at < 2.0);
                            let label = if copied { "Copied" } else { "Copy problem list" };
                            if !s.errors.is_empty() && quiet(ui, t, label, true).clicked() {
                                ui.ctx().copy_text(s.errors.join("\n"));
                                ui.ctx().data_mut(|d| d.insert_temp(id, now));
                                ui.ctx().request_repaint_after(Duration::from_secs(2));
                            }
                        });
                    });
                }
            }
            None => {}
        }
    }
}

/// The name a backup's speed is kept under: the connection, then the phone model.
fn speed_key(way: estimate::Way, model: &str) -> String {
    format!("{} {model}", way.key())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checking_contents_over_file_transfer_says_every_file_is_downloaded_again() {
        assert!(check_contents_note(true).ends_with("every file is downloaded again."));
        assert!(check_contents_note(false).ends_with("every file is read again."));
    }

    /// A backup of 9 files that went well.
    fn backed_up(full: bool) -> Summary {
        Summary {
            name: "Phone".into(),
            root: PathBuf::new(),
            files: 9,
            copied: 9,
            errors: vec![],
            data: vec![],
            notes: vec![],
            problems: vec![],
            full,
            pick: Pick::default(),
            report_saved: true,
        }
    }

    /// The window with one phone plugged in by USB, its sizes read, and its backup folder read:
    /// `held` lists what that folder holds, None for a phone never backed up there.
    fn estimating(on_phone: &[(&str, u64)], held: Option<&[(&str, u64)]>) -> App {
        let mut app = App::with(
            egui::Context::default(),
            crate::prefs::Prefs::from_kv(|_| None, std::env::temp_dir()),
        );
        app.phones = Some(vec![Phone::Adb {
            serial: "R58M".into(),
            model: "Galaxy A14".into(),
            wifi: false,
            battery: None,
            level: None,
            form: phone::Form::Phone,
        }]);
        let list = on_phone.iter().map(|(r, b)| (r.to_string(), *b)).collect();
        app.sizes = Some(("R58M".into(), Some((list, 0))));
        let held = held.map(|files| {
            let mut h = estimate::Held::new();
            for (rel, size) in files {
                h.entry(rel.to_string()).or_default().insert(*size);
            }
            (app.dest.join("Galaxy A14_R58M"), h)
        });
        app.held = Some(("R58M".into(), app.dest.clone(), Some(Ok(held))));
        app
    }

    #[test]
    fn the_phones_whatsapp_chat_backup_is_named_with_its_date_before_a_backup() {
        let mut app = estimating(&[], None);
        let chats = whatsapp::Chats {
            app: whatsapp::App::Business,
            name: "msgstore.db.crypt15".into(),
            size: 3_000_000,
            when: None,
            lock: whatsapp::Lock::Crypt15,
        };
        app.wa_phone = Some(("R58M".into(), Some(vec![chats])));

        let line = app.wa_on_phone().unwrap();

        assert!(
            line.starts_with("WhatsApp Business: chat backup found, 3 MB, end-to-end encrypted."),
            "{line}"
        );
        assert!(line.ends_with(WA_FRESH));
        assert!(
            app.rx.try_recv().is_err(),
            "known for this phone, not looked for again"
        );
    }

    #[test]
    fn a_phone_without_whatsapp_gets_no_line() {
        let mut app = estimating(&[], None);
        app.wa_phone = Some(("R58M".into(), Some(Vec::new())));

        assert_eq!(app.wa_on_phone(), None);
        assert!(app.rx.try_recv().is_err());
    }

    const GB: u64 = 1_000_000_000;

    #[test]
    fn the_estimate_counts_what_is_new_and_the_time_over_the_cable() {
        let app = estimating(
            &[("DCIM/old.jpg", 5 * GB), ("DCIM/new.mp4", 12 * GB)],
            Some(&[("DCIM/old.jpg", 5 * GB)]),
        );

        let (line, warning) = app.estimate(true, false).unwrap();

        // 12 GB at the careful USB guess of 20 MB a second.
        assert_eq!(
            line,
            "About 12.0 GB new since the last backup, about 10 minutes over this cable."
        );
        assert_eq!(warning, None);
    }

    #[test]
    fn the_estimate_uses_the_speed_this_phone_reached_before() {
        let mut app = estimating(&[("DCIM/new.mp4", 12 * GB)], None);
        app.speeds
            .insert(speed_key(estimate::Way::Usb, "Galaxy A14"), 40_000_000);

        let (line, _) = app.estimate(true, false).unwrap();

        assert_eq!(
            line,
            "About 12.0 GB to copy, about 5 minutes over this cable."
        );
    }

    #[test]
    fn a_backup_that_leaves_the_drive_nearly_full_is_warned_about() {
        let mut app = estimating(&[("DCIM/new.mp4", 40 * GB)], None);
        let dest = app.dest.clone();
        app.free = Some((dest.clone(), Some(45 * GB), Instant::now(), false));
        app.drive_size = Some((dest, 500 * GB));

        let (_, warning) = app.estimate(true, false).unwrap();

        assert!(
            warning
                .unwrap()
                .contains("only 5.0 GB free after this backup")
        );
    }

    #[test]
    fn only_a_phone_backed_up_here_before_offers_to_back_itself_up() {
        let page = |app: &mut App| drawn_text(app, |app, ui, t| _ = app.backup_tab(ui, t));
        let mut before = estimating(&[("DCIM/a.jpg", GB)], Some(&[]));
        let mut never = estimating(&[("DCIM/a.jpg", GB)], None);

        assert!(page(&mut before).contains(AUTO_SWITCH));
        assert!(!page(&mut never).contains(AUTO_SWITCH));
    }

    #[test]
    fn what_became_of_a_plug_in_shows_on_the_page() {
        let mut app = estimating(&[("DCIM/a.jpg", GB)], Some(&[]));
        let said =
            "Galaxy A14 already backed up by itself today. Press Back up now for another backup.";
        app.auto_said = Some(said.into());

        let text = drawn_text(&mut app, |app, ui, t| _ = app.backup_tab(ui, t));

        assert!(text.contains(said), "{text}");
    }

    #[test]
    fn no_estimate_while_the_backup_folder_is_still_being_read() {
        let mut app = estimating(&[("DCIM/new.mp4", GB)], None);
        app.held = Some(("R58M".into(), app.dest.clone(), None));

        assert_eq!(app.estimate(true, false), None);
    }

    #[test]
    fn a_long_backup_of_one_phone_teaches_its_speed() {
        let mut app = estimating(&[], None);
        let mut done = backed_up(true);
        done.name = "Galaxy A14".into();
        app.tiles = Some(([3 * GB, 0, 0, 0, 0, GB], [3 * GB, 0, 0, 0, 0, GB]));
        app.timed = true;
        app.progress_from = Instant::now() - Duration::from_secs(100);

        app.learn_speed(&[done]);

        let speed = app.speeds[&speed_key(estimate::Way::Usb, "Galaxy A14")];
        // 4 GB in a little over 100 seconds.
        assert!((39_000_000..=40_000_000).contains(&speed), "{speed}");
    }

    #[test]
    fn the_room_on_a_slow_drive_is_asked_once_at_a_time() {
        let mut app = App::with(
            egui::Context::default(),
            crate::prefs::Prefs::from_kv(|_| None, std::env::temp_dir()),
        );
        let long_ago = Instant::now() - FREE_AGAIN * 2;
        let dest = app.dest.clone();

        // Still waiting for the answer to the last question: no second one.
        app.free = Some((dest.clone(), Some(5), long_ago, true));
        assert_eq!(app.free_space(), Some(5));
        assert_eq!(
            app.free.as_ref().map(|f| (f.2, f.3)),
            Some((long_ago, true))
        );

        // Answered a while ago: asked again, the last reading shown meanwhile.
        app.free = Some((dest, Some(5), long_ago, false));
        assert_eq!(app.free_space(), Some(5));
        assert!(app.free.as_ref().is_some_and(|f| f.2 > long_ago && f.3));
    }

    #[test]
    fn an_old_answer_about_the_same_folder_is_not_taken_for_the_newest() {
        let mut app = App::with(
            egui::Context::default(),
            crate::prefs::Prefs::from_kv(|_| None, std::env::temp_dir()),
        );
        let (a, b) = (PathBuf::from("A"), PathBuf::from("B"));
        // A, then B, then A again: three questions, answered in any order.
        for dest in [&a, &b, &a] {
            app.dest = dest.clone();
            app.free_space();
        }

        app.free_answer(1, Some(99));
        assert_eq!(app.free.as_ref().map(|f| (f.1, f.3)), Some((None, true)));

        app.free_answer(3, Some(7));
        assert_eq!(
            app.free.as_ref().map(|f| (f.1, f.3)),
            Some((Some(7), false))
        );
    }

    /// The window just after the backup `s` ended.
    fn after(s: Summary) -> App {
        let mut app = App::with(
            egui::Context::default(),
            crate::prefs::Prefs::from_kv(|_| None, std::env::temp_dir()),
        );
        app.result = Some(Ok(vec![s]));
        app
    }

    /// Every line of text the page draws under the backup for `s`.
    fn result_text(s: Summary) -> String {
        drawn_text(&mut after(s), |app, ui, t| app.backup_result(ui, t))
    }

    /// Every line of text the whole page draws for the test data `fixture`.
    fn page_text(fixture: &str) -> String {
        let mut app = after(backed_up(true));
        app.result = None;
        let ctx = app.ctx.clone();
        assert!(app.apply_fixture(&ctx, fixture).is_empty());
        drawn_text(&mut app, |app, ui, t| {
            app.content(ui, t);
        })
    }

    /// Every line of text `draw` puts on the screen.
    fn drawn_text(app: &mut App, mut draw: impl FnMut(&mut App, &mut egui::Ui, &Tokens)) -> String {
        let mut fonts = egui::FontDefinitions::default();
        let plain = fonts.families[&egui::FontFamily::Proportional].clone();
        for name in ["semibold", "icons"] {
            fonts
                .families
                .insert(egui::FontFamily::Name(name.into()), plain.clone());
        }
        let ctx = app.ctx.clone();
        ctx.set_fonts(fonts);
        let t = tokens(false);
        // A dialog is only measured in its first frame, and drawn from the second.
        let mut first = ctx.run_ui(egui::RawInput::default(), |ui| draw(app, ui, &t));
        first.textures_delta.clear();
        let mut drawn = ctx.run_ui(egui::RawInput::default(), |ui| draw(app, ui, &t));
        drawn.textures_delta.clear();
        let mut text = String::new();
        for clipped in &drawn.shapes {
            add_text(&clipped.shape, &mut text);
        }
        text
    }

    fn add_text(shape: &egui::Shape, text: &mut String) {
        match shape {
            egui::Shape::Text(t) => {
                text.push_str(t.galley.text());
                text.push('\n');
            }
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| add_text(s, text)),
            _ => {}
        }
    }

    #[test]
    fn two_phones_in_file_transfer_mode_keep_back_up_now_off() {
        let mut app = after(backed_up(true));
        app.result = None;
        app.pick.files = true;
        let mtp = |name: &str| Phone::Mtp { name: name.into() };
        let mut cmd = None;

        app.phones = Some(vec![mtp("Jo"), mtp("Sam")]);
        drawn_text(&mut app, |app, ui, t| cmd = Some(app.backup_tab(ui, t)));
        let two = cmd.take().expect("the page was drawn");
        app.phones = Some(vec![mtp("Jo")]);
        drawn_text(&mut app, |app, ui, t| cmd = Some(app.backup_tab(ui, t)));
        let one = cmd.expect("the page was drawn");

        assert!(!two.enabled);
        assert!(two.note.contains("Unplug one"), "{}", two.note);
        assert_eq!(two.title, "Connect one phone at a time");
        assert!(one.enabled);
    }

    #[test]
    fn while_the_helper_installs_a_card_says_what_to_tap_on_the_phone() {
        let text = page_text("pixel busy install");

        assert!(text.contains(INSTALL_CARD.0), "{text}");
        assert!(text.contains(INSTALL_CARD.1), "{text}");
    }

    #[test]
    fn the_install_card_goes_when_that_step_ends() {
        let text = page_text("pixel busy");

        assert!(!text.contains(INSTALL_CARD.0), "{text}");
    }

    /// Every line of text the "Choose files to back up" dialog draws for the test data `fixture`.
    fn choose_text(fixture: &str) -> String {
        let mut app = after(backed_up(true));
        let ctx = app.ctx.clone();
        assert!(app.apply_fixture(&ctx, fixture).is_empty());
        drawn_text(&mut app, |app, ui, t| {
            app.choose_dialog(&ui.ctx().clone(), t)
        })
    }

    #[test]
    fn in_file_transfer_mode_the_choose_dialog_lists_the_phones_folders() {
        let text = choose_text("one choose");

        assert!(text.contains("DCIM") && text.contains("Download"), "{text}");
        assert!(text.contains("Files not in a folder"), "{text}");
        assert!(!text.contains("Turn on USB debugging"), "{text}");
    }

    #[test]
    fn the_backup_page_shows_where_backups_go_in_full() {
        let mut app = after(backed_up(true));
        app.result = None;
        let ctx = app.ctx.clone();
        assert!(app.apply_fixture(&ctx, "pixel").is_empty());
        app.dest = PathBuf::from(r"E:\Family\Phone backups");

        let text = drawn_text(&mut app, |app, ui, t| {
            app.content(ui, t);
        });
        assert!(text.contains(r"E:\Family\Phone backups"), "{text}");
    }

    #[test]
    fn settings_opened_during_a_job_say_they_wait_for_it() {
        use super::super::settings::SETTINGS_WAIT;
        assert!(page_text("pixel busy settings").contains(SETTINGS_WAIT));
        assert!(!page_text("pixel settings").contains(SETTINGS_WAIT));
    }

    #[test]
    fn restore_and_transfer_show_the_install_card_too() {
        for page in ["restore", "transfer"] {
            let text = page_text(&format!("pixel {page} busy install"));

            assert!(text.contains(INSTALL_CARD.0), "{page}: {text}");
        }
    }

    #[test]
    fn a_failed_checksum_save_counts_as_a_problem() {
        let mut s = backed_up(true);
        s.problems
            .push(backup::sums_lost(&std::io::Error::other("disk full")));

        assert_eq!(problems(&[s]), 1);
    }

    #[test]
    fn a_backup_that_skipped_the_sd_card_is_not_called_error_free() {
        let mut s = backed_up(true);
        s.problems.push(
            "The SD card 1234-ABCD could not be read, so its files were not backed up this time."
                .into(),
        );

        let app = after(s);

        assert!(app.phase() == Phase::Done(1));
    }

    #[test]
    fn mtp_problems_are_shown_on_screen() {
        let mut s = backed_up(false);
        s.problems
            .push(backup::sums_lost(&std::io::Error::other("disk full")));

        let text = result_text(s);

        assert!(text.contains("Backup finished with problems"), "{text}");
        assert!(
            text.contains("The checksum file could not be saved (disk full)"),
            "{text}"
        );
    }

    #[test]
    fn first_tile_after_files_off_means_only_that_kind() {
        let mut pick = Pick {
            files: false,
            kinds: [true; 5],
            ..Pick::default()
        };
        toggle_kind(&mut pick, 1);
        assert!(pick.files);
        assert_eq!(pick.kinds, [false, true, false, false, false]);
        toggle_kind(&mut pick, 1);
        assert!(pick.files && !pick.kinds.contains(&true));
    }
}
