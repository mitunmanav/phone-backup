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

/// Under "Ready to back up" while contacts and messages are picked.
/// Under the backup button while two phones are in File transfer mode.
const TWO_PHONES: &str =
    "Two phones are in File transfer mode. Unplug one, or turn on USB debugging on it.";
const HELPER_NOTE: &str =
    "For contacts and messages, a helper app goes on the phone and is removed after";

/// The two lines a running job shows: its step, and under it the step's own second line (one
/// after a line break, such as what to tap on the phone), else the file being copied, else a
/// reminder.
pub(crate) fn running_words(status: &str, now: &str) -> (String, String) {
    if let Some((title, note)) = status.split_once('\n') {
        return (title.to_string(), note.to_string());
    }
    let note = match now.rsplit(['/', '\\']).next() {
        Some(file) if !file.is_empty() => file.to_string(),
        _ => "Keep the phone plugged in and unlocked.".into(),
    };
    (status.to_string(), note)
}

/// Files that could not be copied, what the phone refused to give, and what else went wrong.
pub(crate) fn problems(done: &[Summary]) -> usize {
    done.iter()
        .map(|s| {
            s.errors.len() + s.data.iter().filter(|d| d.1 != Kept::Saved).count() + s.problems.len()
        })
        .sum()
}

fn plural(n: usize, word: &str) -> String {
    if n == 1 {
        word.into()
    } else {
        format!("{word}s")
    }
}

/// A finished job's title when `n` things went wrong.
pub(crate) fn finished_with(n: usize) -> String {
    format!("Finished with {n} {}", plural(n, "problem"))
}

/// How many files that could not be copied are named on screen when the report was not saved.
const SHOWN_ERRORS: usize = 20;

/// The line under a finished backup's title: where its `problems` are listed. A report that
/// could not be saved is never pointed to: the one there is from an earlier backup.
fn done_note(problems: usize, report_saved: bool) -> &'static str {
    match (problems, report_saved) {
        (0, true) => "No errors. Report saved.",
        (0, false) => "No errors.",
        (_, true) => "The list is in the report.",
        (_, false) => "The list is below.",
    }
}

/// How long after a reading of the phone's sizes that was cut short or failed it is read again.
const MEASURE_AGAIN: Duration = Duration::from_secs(30);
/// How often the room left on the backup folder's drive is read again.
const FREE_AGAIN: Duration = Duration::from_secs(30);

/// What a reading of the phone's sizes leaves: the sizes, or why there are none. A reading
/// beside a job (its Stop cuts the phone's listing short) is dropped without a word; both are
/// read again a little later.
fn sizes_reading(
    undisturbed: bool,
    r: Result<Measured, String>,
) -> Result<Measured, Option<String>> {
    match r {
        _ if !undisturbed => Err(None),
        Ok(sizes) => Ok(sizes),
        Err(why) => Err(Some(why)),
    }
}

/// A tile's word while its backup runs, or after it stopped: bytes copied of bytes to copy.
fn tile_progress(done: u64, total: u64, stopped: bool) -> String {
    // None on the phone, or all of it already in the backup.
    if total == 0 {
        "Nothing new".into()
    } else if done >= total {
        "Copied".into()
    } else if done > 0 {
        format!("{} of {}", size(done), size(total))
    } else if stopped {
        "Not copied".into()
    } else {
        "Waiting".into()
    }
}

/// The time left: by bytes when a backup reports them, else by the share of files done.
fn time_left_guess(
    tiles: Option<([u64; 6], [u64; 6])>,
    file_fraction: Option<f32>,
    spent: f32,
) -> Option<String> {
    let bytes = tiles.and_then(|(done, total)| {
        let (done, total): (u64, u64) = (done.iter().sum(), total.iter().sum());
        (total > 0).then(|| done as f32 / total as f32)
    });
    bytes
        .or(file_fraction)
        // More done than counted at the start (files that grew) is all done, not a negative wait.
        .map(|f| f.min(1.0))
        .filter(|f| *f > 0.0 && spent > 5.0)
        .map(|f| time_left((spent * (1.0 - f) / f) as u64))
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
            + f32::from(u8::from(sizes_err.is_some()));
        let limits_row = if self.pick.limits().is_empty() {
            0.0
        } else {
            24.0
        };
        // The body starts below the page heading, which this leaves out.
        let rest = ui.clip_rect().bottom()
            - ui.cursor().top()
            - 14.0
            - 8.0
            - HIT
            - 3.0 * ui.spacing().item_spacing.y
            - low * 28.0
            - limits_row;
        let min = if width < 560.0 { 136.0 } else { 148.0 };
        let hero = (rest - block).clamp(min, 300.0);
        self.hero(ui, t, hero);
        ui.add_space(8.0);
        self.battery_warnings(ui, t);
        if let Some(why) = sizes_err {
            ui.add(egui::Label::new(RichText::new(why).color(t.warning)).wrap());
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
        let needs = measured.map(|(apps, _, total)| {
            let bytes = if files_on { total } else { 0 } + if apps_on { apps } else { 0 };
            match self.free.as_ref().and_then(|f| f.1) {
                Some(free) if bytes > free => {
                    format!("Needs up to {}, only {} free", size(bytes), size(free))
                }
                _ => format!("About {}", size(bytes)),
            }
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
            let asked = dest.clone();
            self.later(
                move || disk::free_on(&asked),
                move |app, r| {
                    if let Some((d, free, at, asking)) = &mut app.free
                        && *d == dest
                    {
                        *free = r.ok().flatten();
                        *at = Instant::now();
                        *asking = false;
                    }
                },
            );
        }
        self.free.as_ref().and_then(|f| f.1)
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
                ui.label(
                    RichText::new(
                        "Also copies a file that changed without a new size or date. Slower: every file is read again.",
                    )
                    .color(t.muted),
                );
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
                                    ui.label(muted(&format!("Contacts are in data\\contacts.vcf, which Google Contacts or any phone can import. {}", phone_backup::backup::NO_CONTACT_PHOTOS)));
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

#[cfg(test)]
mod tests {
    use super::*;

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
    fn finished_backup_does_not_claim_the_report_was_saved_when_it_was_not() {
        let notes = [done_note(0, false), done_note(2, false)];

        assert_eq!(notes, ["No errors.", "The list is below."]);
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
    fn counts_copy_errors_and_refused_data_as_problems() {
        let summary = |errors: usize, data| Summary {
            name: "Phone".into(),
            root: PathBuf::new(),
            files: 9,
            copied: 9,
            errors: vec!["x".into(); errors],
            data,
            notes: vec![],
            problems: vec![],
            full: true,
            pick: Pick::default(),
            report_saved: true,
        };
        assert_eq!(problems(&[summary(0, vec![("Contacts", Kept::Saved)])]), 0);
        assert_eq!(
            problems(&[
                summary(
                    2,
                    vec![("Contacts", Kept::Saved), ("Messages", Kept::Refused)]
                ),
                summary(1, vec![]),
            ]),
            4
        );
    }

    #[test]
    fn a_reading_beside_a_job_is_dropped_without_a_word() {
        let sizes = (vec![("DCIM/a.jpg".to_string(), 10)], 5);
        assert_eq!(sizes_reading(false, Ok(sizes)), Err(None));
        assert_eq!(sizes_reading(false, Err("locked".into())), Err(None));
    }

    #[test]
    fn a_reading_the_phone_did_not_finish_keeps_its_reason() {
        assert_eq!(
            sizes_reading(true, Err("locked".into())),
            Err(Some("locked".to_string()))
        );
    }

    #[test]
    fn a_finished_reading_is_kept_even_when_the_phone_is_empty() {
        let empty = (Vec::new(), 0);
        assert_eq!(sizes_reading(true, Ok(empty.clone())), Ok(empty));
    }

    #[test]
    fn a_step_with_a_second_line_shows_it_under_the_first() {
        let (title, note) = running_words(phone_backup::phone::HELPER_INSTALLING, "x/a.jpg");
        assert!(
            title.starts_with("Installing Phone Backup Helper"),
            "{title}"
        );
        assert!(note.contains("tap Install"), "{note}");
        let (title, note) = running_words("Copying 3 of 9 files…", "DCIM/a.jpg");
        assert_eq!(
            (title.as_str(), note.as_str()),
            ("Copying 3 of 9 files…", "a.jpg")
        );
    }

    #[test]
    fn tile_progress_follows_the_backup() {
        assert_eq!(tile_progress(0, 0, false), "Nothing new");
        assert_eq!(tile_progress(0, 5, false), "Waiting");
        assert_eq!(tile_progress(0, 5, true), "Not copied");
        assert_eq!(tile_progress(5, 5, true), "Copied");
        assert!(tile_progress(2_000_000_000, 5_000_000_000, false).contains(" of "));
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

    #[test]
    fn time_left_goes_by_bytes_when_known() {
        // 99 small photos done, one 4 GB video left: 99% of files but about 7% of bytes.
        let done = 99 * 3_000_000;
        let tiles = Some(([done, 0, 0, 0, 0, 0], [done + 4_000_000_000, 0, 0, 0, 0, 0]));
        // The file count alone would say the backup is nearly there.
        assert_eq!(
            time_left_guess(None, Some(0.99), 60.0).as_deref(),
            Some("less than a minute left")
        );
        assert_eq!(
            time_left_guess(tiles, Some(0.99), 60.0).as_deref(),
            Some("about 14 min left")
        );
    }

    #[test]
    fn time_left_falls_back_to_file_count() {
        // MTP backups, restore and verify send no tiles; a zero total means none are known yet.
        for tiles in [None, Some(([0; 6], [0; 6]))] {
            assert_eq!(
                time_left_guess(tiles, Some(0.5), 300.0).as_deref(),
                Some("about 5 min left")
            );
        }
    }

    #[test]
    fn time_left_waits_for_a_real_guess() {
        // No guess at fraction 0, by files or by bytes, and none in the first five seconds.
        assert_eq!(time_left_guess(None, Some(0.0), 60.0), None);
        // Files that grew while copied can count past the total: that is done, not negative.
        assert_eq!(
            time_left_guess(Some(([3_000; 6], [2_000; 6])), None, 60.0).as_deref(),
            Some("less than a minute left")
        );
        assert_eq!(
            time_left_guess(Some(([0; 6], [2_000; 6])), None, 60.0),
            None
        );
        assert_eq!(time_left_guess(None, Some(0.5), 5.0), None);
        assert_eq!(
            time_left_guess(Some(([1_000; 6], [2_000; 6])), None, 5.0),
            None
        );
    }
}
