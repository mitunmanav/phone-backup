//! A small pixel courier waits by a plugged-in phone, then carries boxes along the cable to
//! shelves in the PC while a backup runs, one shelf per tile. Drawn in whole pixels, scaled up
//! with no smoothing.
//!
//! He moves one step of 1/60 of a second each time the window is drawn, as egui's `stable_dt`
//! gave him when he was drawn 60 times a second. While he moves, the window is drawn again only
//! when one of his pixels changes, and the steps in between are made up: most steps show the same
//! picture.
use super::backup_tab::Phase;
use crate::*;

const HEAD: [&str; 5] = ["..CCCC..", "..CCCCCC", "..SSSS..", "..SSKS..", "..SSSS.."];
const FRONT: [&str; 5] = ["..CCCC..", ".CCCCCC.", "..SSSS..", "..KSSK..", "..SSSS.."];
const BODY: [&str; 3] = [".JJJJJJ.", "SJJJJJJS", "..JJJJ.."];
const ARMS_UP: [&str; 3] = [".JJJJJJ.", ".JJJJJJ.", "..JJJJ.."];
const ARM_OUT: [&str; 3] = [".JJJJJJ.", "SJJJJJJ.", "..JJJJ.."];
const LEGS: [[&str; 2]; 4] = [
    ["..P..P..", "..F..F.."],
    [".P....P.", "FF....FF"],
    ["...PP...", "...FF..."],
    ["..P..P..", "..F...F."],
];
/// Per tile: the carried load's width and height, then one box on the shelf. Videos are crates.
const LOAD: [[i32; 4]; 7] = [
    [5, 4, 3, 3],
    [8, 7, 6, 5],
    [5, 4, 3, 3],
    [5, 5, 3, 4],
    [6, 5, 4, 4],
    [6, 5, 4, 4],
    [6, 3, 4, 3],
];

/// One step of his walk, in seconds: about 60 a second, as pixel art gains nothing from more.
const STEP: f64 = 1.0 / 60.0;

/// The most steps looked ahead for the next change to his picture: the longest the window
/// sleeps while he moves.
const AHEAD: usize = 30;

/// The most steps made up for at once. Away longer (another page shown, a stalled computer), he
/// goes on from where he was, as before.
const CATCH_UP: usize = 2 * AHEAD;

/// How long after a step the window is woken to draw it: a timer may fire a little early.
const LATE: f64 = 0.002;

/// A rectangle in whole scene pixels: x, y, width, height and colour.
type Px = (i32, i32, i32, i32, Color32);

/// What the courier is doing, kept between frames.
#[derive(Clone, Default)]
struct Walk {
    started: bool,
    /// The window's time his walk has reached, in whole steps.
    clock: f64,
    /// The last frame asked to be woken for his next change: the steps since are made up.
    awake: bool,
    x: f32,
    carry: bool,
    /// The tile of the load he carries.
    k: usize,
    wait: f32,
    flip: bool,
    run: f32,
    /// Shelf fill when he picked up his load; the shelves show it once he drops it.
    load: [f32; 7],
    shelf: [f32; 7],
    /// Seconds since the backup finished.
    since: f32,
    /// A reaction to clicks: 0 wave, 1 jump, 2 dizzy, and its age.
    react: Option<(u8, f32)>,
    clicks: Vec<f64>,
    /// After a reaction he hurries for a moment.
    boost: f32,
}

/// What stays the same while he walks between two frames.
struct Stage {
    phase: Phase,
    motion: bool,
    running: bool,
    paused: bool,
    hover: bool,
    home: f32,
    shelf: f32,
    /// How full each tile's shelf is.
    f: [f32; 7],
    /// The tile being copied.
    active: usize,
}

/// How he stands at one moment.
#[derive(Default)]
struct Pose {
    frame: usize,
    hop: f32,
    front: bool,
    wave: bool,
    scratch: bool,
    flip: bool,
    stars: Option<f32>,
}

impl Walk {
    /// Moves him on by `dt` seconds.
    fn step(&mut self, st: &Stage, dt: f32) {
        if let Some((kind, age)) = &mut self.react {
            *age += dt;
            if *age >= [1.0, 0.5, 1.4][*kind as usize] {
                self.react = None;
                self.boost = 2.0;
            }
        }
        self.boost = (self.boost - dt).max(0.0);
        self.since = if matches!(st.phase, Phase::Done(_)) {
            self.since + dt
        } else {
            0.0
        };

        let busy = self.react.is_some() && st.running;
        let (home, shelf) = (st.home, st.shelf);
        // A trip takes at most 2.5 seconds, so wide windows do not leave the shelves far behind.
        let v = (26.0f32).max((shelf - home) / 2.5)
            * if st.hover { 0.3 } else { 1.0 }
            * if self.boost > 0.0 { 1.6 } else { 1.0 };
        match st.phase {
            Phase::Running if st.paused => {
                // Waits at the phone, tapping a foot.
                self.carry = false;
                self.flip = true;
                self.x += (home - self.x) * (dt * 3.0).min(1.0);
            }
            Phase::Running if !st.motion => {
                self.x = shelf;
                self.carry = false;
            }
            Phase::Running if !busy => {
                if self.wait > 0.0 {
                    self.wait -= dt;
                } else if self.carry {
                    self.x += v * dt;
                    self.flip = false;
                    if self.x >= shelf {
                        (self.x, self.carry, self.wait, self.shelf) =
                            (shelf, false, 0.25, self.load);
                    }
                } else {
                    self.x -= v * 1.4 * dt;
                    self.flip = true;
                    if self.x <= home {
                        (self.x, self.carry, self.k, self.load, self.wait) =
                            (home, true, st.active, st.f, 0.25);
                    }
                }
                if self.wait <= 0.0 {
                    self.run += dt * v * 0.3;
                }
            }
            Phase::Done(_) => {
                self.carry = false;
                self.flip = false;
                self.x += (shelf - self.x) * (dt * 4.0).min(1.0);
            }
            Phase::Stopped => {
                self.carry = false;
            }
            _ => {}
        }
    }

    /// How he stands at the window's time `now`, after his last step.
    fn pose(&self, st: &Stage, now: f64) -> Pose {
        let mut pose = Pose {
            front: st.hover,
            flip: self.flip,
            ..Pose::default()
        };
        let busy = self.react.is_some() && st.running;
        match st.phase {
            Phase::Running if st.paused => {
                if st.motion {
                    pose.frame = if (now * 3.0) as i64 % 2 == 1 { 3 } else { 0 };
                }
            }
            Phase::Running if !st.motion => {}
            Phase::Running if !busy => {
                if self.wait <= 0.0 {
                    pose.frame = [1, 0, 2, 0][self.run as usize % 4];
                }
            }
            Phase::Done(n) => {
                pose.front = true;
                // Two hops and a wave, or a scratch of the head when something went wrong.
                if st.motion && n > 0 {
                    pose.scratch = self.since < 2.0 && (self.since * 6.0) as i32 % 2 == 0;
                } else if st.motion && self.since < 1.2 {
                    pose.hop = (self.since * std::f32::consts::PI / 0.6).sin().abs() * 4.0;
                    pose.wave = (self.since * 5.0) as i32 % 2 == 0;
                }
            }
            Phase::Stopped => pose.front = true,
            _ => {}
        }
        match self.react {
            Some((0, age)) => pose.wave = (age * 5.0) as i32 % 2 == 0,
            Some((1, age)) => pose.hop = (std::f32::consts::PI * age / 0.5).sin() * 7.0,
            Some((_, age)) => {
                pose.stars = (age < 1.0).then_some(age);
                pose.flip = (age * if age < 1.0 { 8.0 } else { 14.0 }) as i32 % 2 == 0;
                pose.front = age < 1.0;
            }
            None => {}
        }
        pose
    }
}

/// Draws `rows` of a sprite at `x`, `y` through `put`, coloured by `ink`, mirrored when `flip`.
fn sprite(
    put: &mut dyn FnMut(Px),
    ink: &dyn Fn(char) -> Color32,
    rows: &[&str],
    (x, y): (i32, i32),
    flip: bool,
) {
    for (j, row) in rows.iter().enumerate() {
        for (i, c) in row.chars().enumerate() {
            let i = if flip { row.len() - 1 - i } else { i };
            if c != '.' {
                put((x + i as i32, y + j as i32, 1, 1, ink(c)));
            }
        }
    }
}

impl App {
    /// How full each tile's shelf is, from what the backup reports.
    fn shelves(&self, phase: Phase) -> [f32; 7] {
        // As the tiles: File transfer mode can only reach files.
        let (adb, mtp) = self.connected();
        let mtp_only = adb.is_empty() && mtp.is_some();
        std::array::from_fn(|k| {
            let on = match k {
                5 => !mtp_only && self.pick.apps,
                6 => !mtp_only && self.pick.saves_personal(),
                k => self.pick.files && self.pick.kinds[k],
            };
            match (phase, self.tiles) {
                // Counts left over from a restore or transfer are not this backup's.
                (Phase::Idle, _) => 0.0,
                (Phase::Done(_), _) => on as u8 as f32,
                (_, Some((done, total))) if k < 6 && total[k] > 0 => {
                    (done[k] as f32 / total[k] as f32).min(1.0)
                }
                _ => 0.0,
            }
        })
    }

    /// The courier scene in `area`: waiting by the phone, or a backup running, stopped or finished.
    pub(crate) fn courier(&self, ui: &egui::Ui, t: &Tokens, area: Rect, phase: Phase) {
        let ctx = ui.ctx().clone();
        let id = egui::Id::unique("courier");
        let dark = ui.visuals().dark_mode;
        let hex = |h: u32| Color32::from_rgb((h >> 16) as u8, (h >> 8) as u8, h as u8);
        let skin = hex(0xE8B996);
        let ink = |c: char| match c {
            'C' => t.accent,
            'S' => skin,
            'K' => hex(0x141414),
            'J' => hex(if dark { 0x5B6272 } else { 0x2F3440 }),
            'P' => hex(if dark { 0x3E424C } else { 0x4A4D55 }),
            _ => hex(if dark { 0x9A9A9A } else { 0x141414 }),
        };

        // About 40 pixels tall at any size, and at least 100 wide.
        let ps = (area.height() / 36.0)
            .min(area.width() / 100.0)
            .floor()
            .clamp(2.0, 6.0);
        let (w, h) = ((area.width() / ps) as i32, (area.height() / ps) as i32);
        let o = area.min.round();
        let p = ui.painter();
        let px = |x: i32, y: i32, ww: i32, hh: i32, c: Color32| {
            let at = o + vec2(x as f32, y as f32) * ps;
            p.rect_filled(
                Rect::from_min_size(at, vec2(ww as f32, hh as f32) * ps),
                0,
                c,
            );
        };

        // Ground, phone, cable and the PC with one shelf per tile.
        let gy = h - 2;
        let (ph_w, ph_h) = (12, (gy - 4).min(22));
        let py = gy - ph_h;
        let rw = 30;
        let rx = w - rw - 1;
        let rack_top = 4;
        let sh = ((gy - rack_top) / 7).max(3);
        let (c0, c1) = (ph_w, rx - 2);
        px(0, gy, w, 1, t.line);
        px(0, py, ph_w, ph_h, t.surface);
        px(0, py, ph_w, 1, t.border);
        px(0, py, 1, ph_h, t.border);
        px(ph_w - 1, py, 1, ph_h, t.border);
        px(c0, gy - 1, c1 - c0, 1, t.border);
        px(c0, gy - 2, 2, 2, t.accent);
        px(c1 - 2, gy - 2, 2, 2, t.accent);
        px(rx - 1, rack_top - 4, rw + 2, gy - rack_top + 4, t.line);
        px(rx - 1, rack_top - 4, rw + 2, 1, t.border);

        let f = self.shelves(phase);
        let mut s: Walk = ctx.data(|d| d.get_temp(id)).unwrap_or_default();
        let (home, shelf) = (c0 as f32 + 1.0, (rx - 10) as f32);
        let now = ctx.input(|i| i.time);
        // A new backup: shelves emptier than last shown.
        if !s.started || f.iter().zip(&s.shelf).any(|(a, b)| a + 0.01 < *b) {
            s = Walk {
                started: true,
                clock: now,
                x: home,
                load: f,
                shelf: f,
                ..Walk::default()
            };
        }
        let motion = self.motion;
        let running = phase == Phase::Running;
        let paused = running && self.paused_at.is_some();
        // The tile being copied: the first one not yet full, then contacts.
        let active = self
            .tiles
            .and_then(|(done, total)| (0..6).find(|&k| done[k] < total[k]))
            .unwrap_or(6);
        // One step a frame, and while he moves the steps the window slept through; after a
        // long time away, one.
        let mut due = ((now - s.clock) / STEP + 1e-6).floor().max(0.0) as usize;
        if !s.awake || due > CATCH_UP {
            (s.clock, due) = (now - STEP, 1);
        }

        // Click him: once he waves, twice he jumps, four times he gets dizzy.
        let hit = Rect::from_min_size(
            o + vec2((s.x - 1.0) * ps - 12.0, (gy - 18) as f32 * ps - 12.0),
            vec2(10.0 * ps + 24.0, 19.0 * ps + 24.0),
        );
        let mut hover = false;
        if motion {
            let r = ui
                .interact(hit, id.with("hit"), egui::Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            r.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::Button, true, "Wave to the courier")
            });
            hover = r.hovered();
            if r.clicked() {
                s.clicks.retain(|c| now - c < 1.2);
                s.clicks.push(now);
                s.react = match s.clicks.len() {
                    1 => Some((0, 0.0)),
                    2 => Some((1, 0.0)),
                    n if n >= 4 => {
                        s.clicks.clear();
                        Some((2, 0.0))
                    }
                    _ => s.react,
                };
            }
        }
        let st = Stage {
            phase,
            motion,
            running,
            paused,
            hover,
            home,
            shelf,
            f,
            active,
        };
        for _ in 0..due {
            s.step(&st, STEP as f32);
            s.clock += STEP;
        }

        // What moves: the shelves, the phone's screen and the courier, at the window's time `at`.
        let copying = running && !paused;
        let scene = |s: &Walk, at: f64, put: &mut dyn FnMut(Px)| {
            let pose = s.pose(&st, at);
            // The shelves show what he has delivered; with motion off, the true amounts.
            let shown = if motion && running { s.shelf } else { f };
            for (k, fill) in shown.iter().enumerate() {
                let sy = rack_top + k as i32 * sh;
                let [_, _, bw, bh] = LOAD[k];
                let bh = bh.min(sh - 1);
                put((rx, sy + sh - 1, rw, 1, mix(t.line, t.border, 0.5)));
                let slots = if k == 6 { 1 } else { (rw - 2) / (bw + 1) };
                for i in 0..slots {
                    let a = (fill * slots as f32 - i as f32).clamp(0.0, 1.0);
                    if a > 0.0 {
                        let (bx, by) = (rx + 1 + i * (bw + 1), sy + sh - 1 - bh);
                        put((bx, by, bw, bh, t.accent.gamma_multiply(0.4 + 0.6 * a)));
                        put((bx, by + 1, bw, 1, t.glint.gamma_multiply(0.6)));
                    }
                }
            }

            // The phone's screen: lines while copying, then a tick, or ! when something went wrong.
            let screen = if copying {
                t.accent.gamma_multiply(0.2)
            } else {
                t.bg
            };
            put((2, py + 3, ph_w - 4, ph_h - 6, screen));
            match phase {
                _ if copying => {
                    let tick = if motion { (at * 4.0) as i32 } else { 0 };
                    for r in 0..(ph_h - 8) / 3 {
                        let len = ((r * 3 + tick) % 4) + 3;
                        put((3, py + 5 + r * 3, len, 1, t.accent.gamma_multiply(0.7)));
                    }
                }
                Phase::Done(0) => {
                    let mid = py + ph_h / 2;
                    for (x, y) in [(2, 0), (3, 1), (4, 2), (5, 1), (6, 0), (7, -1), (8, -2)] {
                        put((x, mid + y, 1, 1, t.accent));
                    }
                }
                Phase::Done(_) => {
                    let mid = py + ph_h / 2;
                    put((5, mid - 4, 2, 5, t.error));
                    put((5, mid + 2, 2, 2, t.error));
                }
                _ => {}
            }

            // The courier himself.
            let cx = s.x.round() as i32;
            let top = (gy as f32 - pose.hop).round() as i32 - 10;
            let arms: &[&str] = if s.carry {
                &ARMS_UP
            } else if pose.wave || pose.scratch {
                &ARM_OUT
            } else {
                &BODY
            };
            let flip = pose.flip;
            let head: &[&str] = if pose.front { &FRONT } else { &HEAD };
            sprite(put, &ink, head, (cx, top), flip);
            sprite(put, &ink, arms, (cx, top + 5), flip);
            sprite(put, &ink, &LEGS[pose.frame], (cx, top + 8), flip);
            let side = if flip { cx - 1 } else { cx + 8 };
            if pose.wave {
                put((side, top + 3, 1, 2, skin));
            }
            if pose.scratch {
                put((side, top + 1, 1, 3, skin));
            }
            let mut lift = 0;
            if s.carry {
                let [lw, lh, ..] = LOAD[s.k];
                let bob = if pose.frame == 2 { -1 } else { 0 };
                let (bx, by) = (cx + 4 - lw / 2, top - 1 - lh + bob);
                put((cx, top - 1, 1, 1, skin));
                put((cx + 7, top - 1, 1, 1, skin));
                put((bx, by, lw, lh, t.accent));
                put((bx, by + lh / 2, lw, 1, t.glint.gamma_multiply(0.8)));
                lift = lh + 1;
            }
            if let Some(age) = pose.stars {
                for i in 0..3 {
                    let a = age * 9.0 + i as f32 * 2.1;
                    let (x, y) = (a.cos() * 5.0, a.sin() * 1.5);
                    put((
                        cx + 3 + x.round() as i32,
                        top - 3 - lift + y.round() as i32,
                        1,
                        1,
                        t.glint,
                    ));
                }
            }
        };
        // Worked out once: painted now, and compared below with the steps ahead.
        let picture = |s: &Walk, at: f64, all: &mut Vec<Px>| {
            all.clear();
            scene(s, at, &mut |r| all.push(r));
        };
        let mut shown = Vec::new();
        picture(&s, now, &mut shown);
        for &(x, y, ww, hh, c) in &shown {
            px(x, y, ww, hh, c);
        }

        // `since` counts only once a job is done; before that it stays 0, and an idle courier
        // standing by the phone must not keep the window drawing.
        let celebrating = matches!(phase, Phase::Done(_)) && s.since < 2.0;
        let moving = motion && (copying || s.react.is_some() || celebrating);
        if paused && motion && !moving {
            // The tapping foot changes three times a second: wake just for the next change.
            let next = (1.0 - (now * 3.0).fract()) / 3.0;
            ctx.request_repaint_after(Duration::from_secs_f64(next + 0.002));
        } else if moving {
            // Wake just for the next step that changes a pixel, as long as nothing else
            // changes meanwhile: a click, the mouse or the backup's news wake the window anyway.
            let mut ahead = s.clone();
            let mut later = Vec::with_capacity(shown.len());
            let mut at = s.clock + AHEAD as f64 * STEP + LATE;
            for n in 1..=AHEAD {
                ahead.step(&st, STEP as f32);
                let then = s.clock + n as f64 * STEP + LATE;
                picture(&ahead, then, &mut later);
                if later != shown {
                    at = then;
                    break;
                }
            }
            ctx.request_repaint_after(Duration::from_secs_f64((at - now).max(0.0)));
        } else if running {
            ctx.request_repaint_after(Duration::from_millis(500));
        }
        s.awake = moving;
        ctx.data_mut(|d| d.insert_temp(id, s));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A window with a backup running, half way through its photos.
    fn backing_up() -> App {
        let mut app = App::with(
            egui::Context::default(),
            crate::prefs::Prefs::from_kv(|_| None, std::env::temp_dir()),
        );
        app.motion = true;
        app.tiles = Some(([5, 0, 0, 0, 0, 0], [10, 4, 0, 0, 0, 0]));
        app
    }

    /// The courier drawn in a frame at `time`: what he looks like, and when he asks to be
    /// drawn again.
    fn frame(app: &App, time: f64) -> (Vec<egui::Shape>, Option<f64>) {
        let t = tokens(false);
        let input = egui::RawInput {
            time: Some(time),
            ..Default::default()
        };
        let mut out = app.ctx.clone().run_ui(input, |ui| {
            let area = Rect::from_min_size(egui::Pos2::ZERO, vec2(900.0, 220.0));
            app.courier(ui, &t, area, Phase::Running);
        });
        out.textures_delta.clear();
        let delay = out.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
        let shapes = out.shapes.into_iter().map(|c| c.shape).collect();
        (
            shapes,
            (delay < Duration::MAX).then_some(time + delay.as_secs_f64()),
        )
    }

    #[test]
    fn drawn_only_when_a_pixel_changes_he_looks_the_same_at_every_step() {
        // One window drawn at every step, as before; one drawn only when it asks. The first
        // frame, at `start`, sets his clock; each later step is drawn `LATE` after it comes.
        let (every, sparing) = (backing_up(), backing_up());
        let (start, seconds) = (0.5, 10.0);
        let mut next = Some(start);
        let mut shown = Vec::new();
        let (mut steps, mut drawn) = (0, 0);
        loop {
            let at = match steps {
                0 => start,
                n => start + n as f64 * STEP + LATE,
            };
            if at > seconds {
                break;
            }
            while let Some(time) = next.filter(|&time| time <= at + 1e-9) {
                (shown, next) = frame(&sparing, time);
                drawn += 1;
                assert!(drawn < 10_000, "it never stops asking to be drawn at once");
            }
            let (now, _) = frame(&every, at);
            assert!(now == shown, "the picture differs at {at:.3} s");
            steps += 1;
        }
        // He walks 40 to 60 of his pixels a second, so most steps change one; not all do.
        assert!(drawn < steps, "{drawn} frames for {steps} steps");
    }

    mod speed {
        use super::*;
        use std::time::Instant;

        /// The processor time of one frame of the courier walking, drawn when he asks.
        #[test]
        #[ignore = "timing run"]
        fn courier_frame() {
            let app = backing_up();
            let mut time = 0.5;
            for _ in 0..600 {
                time = frame(&app, time).1.unwrap_or(time + STEP);
            }
            let frames = 6_000;
            let started = Instant::now();
            for _ in 0..frames {
                time = frame(&app, time).1.unwrap_or(time + STEP);
            }
            let took = started.elapsed();
            println!(
                "courier: {:.1} µs a frame while he walks ({frames} frames)",
                took.as_secs_f64() * 1e6 / f64::from(frames)
            );
        }
    }
}
