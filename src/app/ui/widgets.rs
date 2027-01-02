use crate::*;
use egui::{Pos2, pos2};

/// What a finished job says, kept together in one quiet tinted box.
pub(crate) fn result_box(t: &Tokens) -> egui::Frame {
    egui::Frame::new()
        .fill(t.info)
        .corner_radius(6)
        .inner_margin(egui::Margin::symmetric(16, 12))
}

/// A settings row: its name, and a note under it, on the left; its control on the right; a
/// hairline under it.
pub(crate) fn row(
    ui: &mut egui::Ui,
    t: &Tokens,
    name: &str,
    note: &str,
    control: impl FnOnce(&mut egui::Ui),
) {
    ui.add_space(4.0);
    let text = |ui: &mut egui::Ui| {
        ui.with_layout(Layout::top_down(Align::Min), |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.add(egui::Label::new(name).wrap());
            if !note.is_empty() {
                ui.add(egui::Label::new(RichText::new(note).color(t.muted).size(12.0)).wrap());
            }
        });
    };
    // Starts 0 tall and grows to its content; with_layout would take the whole page height.
    let size = vec2(ui.available_width(), 0.0);
    let controls = Layout::right_to_left(Align::Min);
    if size.x < 480.0 {
        // Narrow: the text gets the full width, the control goes under it.
        ui.allocate_ui_with_layout(size, Layout::top_down(Align::Min), text);
        ui.allocate_ui_with_layout(size, controls, control);
    } else {
        ui.allocate_ui_with_layout(size, controls, |ui| {
            control(ui);
            ui.add_space(8.0);
            text(ui);
        });
    }
    ui.add_space(4.0);
    let x = ui.max_rect().x_range();
    ui.painter()
        .hline(x, ui.cursor().top(), Stroke::new(1.0, t.line));
    ui.add_space(1.0);
}

/// A part of the page that scrolls by itself. Reaches 10 points out on both sides, so the edges of
/// chosen cards are not cut.
pub(crate) fn own_scroll(
    ui: &mut egui::Ui,
    salt: &str,
    height: f32,
    add: impl FnOnce(&mut egui::Ui),
) {
    let r = Rect::from_min_size(
        ui.cursor().min - vec2(10.0, 0.0),
        vec2(ui.available_width() + 20.0, height),
    );
    ui.scope_builder(egui::UiBuilder::new().max_rect(r), |ui| {
        egui::ScrollArea::vertical()
            .id_salt(salt)
            .auto_shrink(false)
            .max_height(height)
            .show(ui, |ui| {
                egui::Frame::new()
                    .inner_margin(egui::Margin::symmetric(10, 0))
                    .show(ui, add);
                follow_focus(ui);
            });
    });
}

/// Scrolls the list or page `ui` is in to what Tab just moved to: egui leaves it out of sight.
/// Called after all of it was drawn.
pub(crate) fn follow_focus(ui: &egui::Ui) {
    let Some(id) = ui.memory(|m| m.focused()) else {
        return;
    };
    // What a press gave the focus to is under the pointer, and must stay there.
    if ui.input(|i| i.pointer.any_down() || i.pointer.any_released()) {
        return;
    }
    if let Some(r) = ui.ctx().read_response(id)
        && r.gained_focus()
        && r.layer_id == ui.layer_id()
        // Shown whole, it is in sight here or beside this page.
        && r.interact_rect != r.rect
    {
        ui.scroll_to_rect(r.rect.expand(8.0), None);
    }
}

/// Cuts the middle out of a long name, so both of its ends still show.
pub(crate) fn cut_middle(ui: &egui::Ui, s: &str, size: f32, wght: f32, max_w: f32) -> String {
    let width = |x: &str| {
        let text = txt(x, size, wght, Color32::PLACEHOLDER);
        galley(ui, text, egui::TextWrapMode::Extend, f32::INFINITY)
            .size()
            .x
    };
    cut_to(s, max_w, width)
}

/// `s` with letters taken from its middle until `width` says it fits in `max_w`. When even four
/// letters do not fit, the shortest cut, never the whole name.
fn cut_to(s: &str, max_w: f32, width: impl Fn(&str) -> f32) -> String {
    if width(s) <= max_w {
        return s.to_owned();
    }
    let chars: Vec<char> = s.chars().collect();
    let mut shortest = s.to_owned();
    for keep in (4..chars.len()).rev() {
        let tail = keep * 2 / 5;
        let short: String = chars[..keep - tail]
            .iter()
            .chain(['…'].iter())
            .chain(chars[chars.len() - tail..].iter())
            .collect();
        if width(&short) <= max_w {
            return short;
        }
        shortest = short;
    }
    shortest
}

/// A list of choices under a control; returns the one picked.
pub(crate) fn choices(
    r: &egui::Response,
    t: &Tokens,
    width: f32,
    options: &[String],
) -> Option<usize> {
    let frame = egui::Frame::new()
        .fill(t.surface)
        .stroke(Stroke::new(1.0, t.line))
        .corner_radius(8)
        .inner_margin(4);
    egui::Popup::menu(r)
        .width(width)
        .frame(frame)
        .show(|ui| {
            ui.set_min_width(width);
            // A long list scrolls inside the window instead of running off it.
            let most = (ui.ctx().content_rect().height() * 0.6).max(36.0 * 4.0);
            egui::ScrollArea::vertical()
                .max_height(most)
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    let mut hit = None;
                    for (i, o) in options.iter().enumerate() {
                        let (rect, r) = ui.allocate_exact_size(
                            vec2(ui.available_width(), 36.0),
                            egui::Sense::click(),
                        );
                        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, o));
                        if r.hovered() || r.has_focus() {
                            ui.painter().rect_filled(rect, 4, t.hover);
                        }
                        let shown = cut_middle(ui, o, 13.0, 400.0, rect.width() - 20.0);
                        put(
                            ui,
                            pos2(rect.left() + 10.0, rect.center().y),
                            Align2::LEFT_CENTER,
                            txt(&shown, 13.0, 400.0, t.ink),
                            rect.width() - 20.0,
                        );
                        let r = if shown == *o { r } else { r.on_hover_text(o) };
                        if r.clicked() {
                            hit = Some(i);
                        }
                    }
                    hit
                })
                .inner
        })?
        .inner
}

/// A name that opens a list of the others when pressed.
#[allow(clippy::too_many_arguments)]
pub(crate) fn chooser(
    ui: &mut egui::Ui,
    t: &Tokens,
    at: Pos2,
    label: &str,
    (size, max_w): (f32, f32),
    enabled: bool,
    salt: &str,
    options: &[String],
) -> Option<usize> {
    let chev = if enabled { 16.0 } else { 0.0 };
    let shown = cut_middle(ui, label, size, 600.0, max_w - chev);
    let rect = put(
        ui,
        at,
        Align2::LEFT_TOP,
        txt(&shown, size, 600.0, t.ink),
        max_w - chev,
    );
    let hit = rect.expand2(vec2(if enabled { 18.0 } else { 0.0 }, 12.0));
    let sense = if enabled {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let r = ui.interact(hit, ui.scope_id().with(salt), sense);
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, enabled, label));
    let r = if shown == label {
        r
    } else {
        r.on_hover_text(label)
    };
    ring(ui, &r, hit, 6, t);
    if !enabled {
        return None;
    }
    let ink = if r.hovered() { t.ink } else { t.muted };
    icon(
        ui,
        pos2(rect.right() + 10.0, rect.center().y + 1.0),
        "\u{E70D}",
        10.0,
        ink,
    );
    choices(
        &r.on_hover_cursor(egui::CursorIcon::PointingHand),
        t,
        280.0,
        options,
    )
}

/// On or off. Paints 20 tall, answers across 44.
pub(crate) fn switch(ui: &mut egui::Ui, t: &Tokens, on: bool, label: &str) -> bool {
    switch_if(ui, t, on, label, true)
}

/// Like `switch`, but while not `enabled` it only shows how it stands, and says why it waits.
pub(crate) fn switch_if(
    ui: &mut egui::Ui,
    t: &Tokens,
    on: bool,
    label: &str,
    enabled: bool,
) -> bool {
    let (track, _) = ui.allocate_exact_size(vec2(36.0, 20.0), egui::Sense::hover());
    let r = ui.interact(
        track.expand(12.0),
        ui.scope_id().with(label),
        if enabled {
            egui::Sense::click()
        } else {
            egui::Sense::hover()
        },
    );
    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, enabled, on, label));
    let v = ui
        .ctx()
        .animate_bool_with_easing(r.id, on, egui::emath::easing::cubic_out);
    let p = ui.painter();
    let lit = if enabled { t.accent } else { t.muted };
    p.rect(
        track,
        10,
        mix(t.surface, lit, v),
        Stroke::new(1.0, mix(t.border, lit, v)),
        StrokeKind::Inside,
    );
    let x = track.left() + 10.0 + (track.width() - 20.0) * v;
    p.circle_filled(pos2(x, track.center().y), 6.0, mix(t.muted, t.on_accent, v));
    ring(ui, &r, track, 10, t);
    let clicked = r.clicked();
    if enabled {
        r.on_hover_cursor(egui::CursorIcon::PointingHand);
    } else {
        r.on_hover_text(WAIT_FOR_JOB);
    }
    clicked
}

/// A plate's quiet frame.
pub(crate) fn plate_frame(t: &Tokens) -> egui::Frame {
    egui::Frame::new()
        .fill(t.surface)
        .stroke(Stroke::new(1.0, t.line))
        .corner_radius(RADIUS)
        .inner_margin(egui::Margin::symmetric(14, 10))
}

/// A setting: a picture and its words, with the control beside them, or under them when narrow.
pub(crate) fn plate(
    ui: &mut egui::Ui,
    t: &Tokens,
    glyph: &str,
    title: &str,
    note: &str,
    add: impl FnOnce(&mut egui::Ui),
) {
    let words = |ui: &mut egui::Ui, wrap: bool| {
        let (r, _) = ui.allocate_exact_size(egui::Vec2::splat(32.0), egui::Sense::hover());
        icon(ui, pos2(r.left() + 10.0, r.center().y), glyph, 20.0, t.ink);
        ui.with_layout(Layout::top_down(Align::Min), |ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            let line = |text: RichText| {
                let label = egui::Label::new(text).selectable(false);
                if wrap { label.wrap() } else { label.truncate() }
            };
            ui.add(line(txt(title, 13.0, 400.0, t.ink)));
            if !note.is_empty() {
                ui.add(line(txt(note, 12.0, 400.0, t.muted)));
            }
        });
    };
    plate_frame(t).show(ui, |ui| {
        ui.set_width(ui.available_width());
        // Side by side down to the width where the words would get too squeezed to read.
        if ui.available_width() < 300.0 {
            ui.horizontal_top(|ui| words(ui, true));
            ui.add_space(6.0);
            add(ui);
        } else {
            ui.horizontal(|ui| {
                ui.set_min_height(44.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    add(ui);
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| words(ui, true));
                });
            });
        }
    });
    ui.add_space(6.0);
}

/// Numbered steps, each wrapped line lined up under its first.
pub(crate) fn steps(ui: &mut egui::Ui, t: &Tokens, list: &[&str]) {
    let gap = std::mem::replace(&mut ui.spacing_mut().item_spacing.y, 9.0);
    for (n, step) in list.iter().enumerate() {
        ui.horizontal_top(|ui| {
            // Fixed-width number column so every line of a step starts at the same x.
            let (r, _) = ui.allocate_exact_size(vec2(22.0, 20.0), egui::Sense::hover());
            put(
                ui,
                r.min,
                Align2::LEFT_TOP,
                txt(&format!("{}.", n + 1), 13.0, 600.0, t.accent),
                22.0,
            );
            ui.add(egui::Label::new(txt(step, 13.0, 400.0, t.ink)).wrap());
        });
    }
    ui.spacing_mut().item_spacing.y = gap;
}

// Controls paint at BUTTON height but answer clicks across HIT, so rows stay light and targets large.
pub(crate) const HIT: f32 = 44.0;
const BUTTON: f32 = 38.0;
pub(crate) const RADIUS: u8 = 6;
pub(crate) const TILE_GAP: f32 = 10.0;

pub(crate) fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let m = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t.clamp(0.0, 1.0)) as u8;
    Color32::from_rgba_premultiplied(
        m(a.r(), b.r()),
        m(a.g(), b.g()),
        m(a.b(), b.b()),
        m(a.a(), b.a()),
    )
}

/// A critically damped spring held in egui's memory; repaints only while moving.
pub(crate) fn spring(ctx: &egui::Context, id: egui::Id, target: f32, response: f32) -> f32 {
    let dt = ctx.input(|i| i.stable_dt).min(1.0 / 30.0);
    let (mut v, mut vel) =
        ctx.data_mut(|d| *d.get_temp_mut_or_insert_with(id, || (target, 0.0f32)));
    let w = std::f32::consts::TAU / response;
    vel += (w * w * (target - v) - 2.0 * w * vel) * dt;
    v += vel * dt;
    if (target - v).abs() > 1e-3 || vel.abs() > 1e-3 {
        ctx.request_repaint();
    } else {
        v = target;
        vel = 0.0;
    }
    ctx.data_mut(|d| d.insert_temp(id, (v, vel)));
    v
}

/// `secs`, or 0 with Windows' animation effects off.
fn quick(ui: &egui::Ui, secs: f32) -> f32 {
    if ui.style().animation_time > 0.0 {
        secs
    } else {
        0.0
    }
}

/// Text at an exact weight and optical size. The family keeps the weight on Windows 10, whose
/// Segoe UI files ignore both settings.
pub(crate) fn txt(s: &str, size: f32, wght: f32, c: Color32) -> RichText {
    let family = if wght >= 600.0 {
        FontFamily::Name("semibold".into())
    } else {
        FontFamily::Proportional
    };
    RichText::new(s)
        .font(FontId::new(size, family))
        .color(c)
        .variation("wght", wght)
        .variation("opsz", size.clamp(8.0, 36.0))
}

pub(crate) fn galley(
    ui: &egui::Ui,
    text: RichText,
    wrap: egui::TextWrapMode,
    max: f32,
) -> std::sync::Arc<egui::Galley> {
    egui::WidgetText::from(text).into_galley(ui, Some(wrap), max, TextStyle::Body)
}

/// Paints one line of text, cut with an ellipsis at `max_w`. Anything cut can still be read in
/// full by pointing at it.
pub(crate) fn put(ui: &egui::Ui, at: Pos2, align: Align2, text: RichText, max_w: f32) -> Rect {
    let g = galley(ui, text, egui::TextWrapMode::Truncate, max_w);
    let r = align.anchor_size(at, g.size());
    if g.elided {
        let full = g.job.text.clone();
        ui.interact(r, ui.scope_id().with(("cut", &full)), egui::Sense::hover())
            .on_hover_text(full);
    }
    ui.painter().galley(r.min, g, Color32::PLACEHOLDER);
    r
}

/// One line whose digits each take the same width, so a live number does not shiver as it
/// counts: Segoe UI's "1" is narrower than its other digits, and egui has no tabular figures.
pub(crate) fn tabular(
    ui: &egui::Ui,
    at: Pos2,
    align: Align2,
    s: &str,
    text: impl Fn(&str) -> RichText,
) {
    let run = |run: &str| galley(ui, text(run), egui::TextWrapMode::Extend, f32::INFINITY);
    let slot = run("4").size().x;
    // Letters stay together, or they would lose their kerning.
    let mut runs: Vec<(bool, String)> = Vec::new();
    for c in s.chars() {
        match runs.last_mut() {
            Some((false, letters)) if !c.is_ascii_digit() => letters.push(c),
            _ => runs.push((c.is_ascii_digit(), c.to_string())),
        }
    }
    let cells: Vec<_> = runs.iter().map(|(d, s)| (*d, run(s))).collect();
    let width: f32 = cells
        .iter()
        .map(|(digit, g)| if *digit { slot } else { g.size().x })
        .sum();
    let r = align.anchor_size(at, vec2(width, run("0").size().y));
    let mut x = r.left();
    for (digit, g) in cells {
        let w = if digit { slot } else { g.size().x };
        ui.painter().galley(
            pos2(x + (w - g.size().x) / 2.0, r.top()),
            g,
            Color32::PLACEHOLDER,
        );
        x += w;
    }
}

pub(crate) fn icon(ui: &egui::Ui, center: Pos2, glyph: &str, size: f32, c: Color32) {
    ui.painter().text(
        center,
        Align2::CENTER_CENTER,
        glyph,
        FontId::new(size, FontFamily::Name("icons".into())),
        c,
    );
}

/// A connector on the cable's end: neck, square body, metal tip, pointing along `out`.
pub(crate) fn connector(p: &egui::Painter, at: Pos2, out: egui::Vec2, body: Color32, tip: Color32) {
    p.line_segment([at, at + out * 2.0], Stroke::new(4.0, body));
    p.line_segment([at + out * 2.0, at + out * 10.0], Stroke::new(8.0, body));
    p.line_segment([at + out * 10.0, at + out * 14.0], Stroke::new(4.0, tip));
}

/// The tick that lands on the end that received the files.
pub(crate) fn badge(ui: &egui::Ui, t: &Tokens, c: Pos2, seal: f32) {
    if seal > 0.01 {
        let r = 10.0 * (0.8 + 0.2 * seal);
        ui.painter()
            .circle_filled(c, r + 2.5, t.bg.gamma_multiply(seal));
        ui.painter()
            .circle_filled(c, r, t.accent.gamma_multiply(seal));
        icon(ui, c, "\u{E73E}", 11.0, t.on_accent.gamma_multiply(seal));
    }
}

/// A loose cable: `n` points on a string held at `a` and `b`, pushed by `push`, with `grab` holding
/// one point somewhere else. Repaints only while it moves.
#[allow(clippy::too_many_arguments)]
pub(crate) fn rope(
    ctx: &egui::Context,
    id: egui::Id,
    n: usize,
    a: Pos2,
    b: Pos2,
    slack: f32,
    push: egui::Vec2,
    grab: Option<(usize, Pos2)>,
) -> Vec<Pos2> {
    let (mut pts, mut prev) = ctx
        .data(|d| d.get_temp::<(Vec<Pos2>, Vec<Pos2>)>(id))
        .filter(|r| r.0.len() == n)
        .unwrap_or_else(|| {
            let line: Vec<Pos2> = (0..n)
                .map(|i| a + (b - a) * (i as f32 / (n - 1) as f32))
                .collect();
            (line.clone(), line)
        });
    let seg = a.distance(b) * slack / (n - 1) as f32;
    let steps = ((ctx.input(|i| i.stable_dt) * 120.0).ceil() as usize).clamp(1, 4);
    let mut moved = 0.0f32;
    for _ in 0..steps {
        for i in 0..n {
            let v = (pts[i] - prev[i]) * 0.975;
            prev[i] = pts[i];
            pts[i] += v + push;
            moved = moved.max(v.length());
        }
        for _ in 0..14 {
            pts[0] = a;
            pts[n - 1] = b;
            if let Some((i, at)) = grab {
                pts[i] = at;
            }
            for i in 0..n - 1 {
                let d = pts[i + 1] - pts[i];
                let len = d.length().max(1e-3);
                if len > seg {
                    let fix = d * ((len - seg) / len * 0.5);
                    pts[i] += fix;
                    pts[i + 1] -= fix;
                }
            }
        }
        pts[0] = a;
        pts[n - 1] = b;
    }
    if moved > 0.03 || grab.is_some() {
        ctx.request_repaint();
    }
    ctx.data_mut(|d| d.insert_temp(id, (pts.clone(), prev)));
    pts
}

/// The app's mark as RGBA pixels and the side length. `small` is the simpler drawing for the
/// window icon, which Windows shows at 16 to 24 px.
pub(crate) fn logo_pixels(small: bool) -> (Vec<u8>, usize) {
    let png: &[u8] = if small {
        include_bytes!("../../../assets/logo-small.png")
    } else {
        include_bytes!("../../../assets/logo.png")
    };
    #[expect(
        clippy::expect_used,
        reason = "the logo is built into the exe from assets/, the same valid PNG on every run"
    )]
    let img = image::load_from_memory_with_format(png, image::ImageFormat::Png)
        .expect("the bundled logo is a valid PNG")
        .into_rgba8();
    let n = img.width() as usize;
    (img.into_raw(), n)
}

/// A name as a screen reader says it, with the small line drawn under it.
pub(crate) fn with_line(name: &str, line: &str) -> String {
    match line {
        "" => name.into(),
        line => format!("{name}. {line}"),
    }
}

/// Has a screen reader say these words when they come up, without moving to them.
pub(crate) fn read_out(words: &egui::Response) {
    words.ctx.accesskit_node_builder(words.id, |node| {
        node.set_live(egui::accesskit::Live::Polite);
    });
}

/// egui draws no focus for a hand-made widget.
pub(crate) fn ring(ui: &egui::Ui, r: &egui::Response, rect: Rect, radius: u8, t: &Tokens) {
    if r.has_focus() {
        ui.painter().rect_stroke(
            rect.expand(3.0),
            radius + 3,
            Stroke::new(2.0, t.accent),
            StrokeKind::Outside,
        );
    }
}

/// Allocates a button for `g`, says it is a button, and gives its response, its face (smaller
/// while pressed) and press amount.
fn button_geometry(
    ui: &mut egui::Ui,
    g: &egui::Galley,
    label: &str,
    enabled: bool,
) -> (egui::Response, Rect, f32) {
    let sense = if enabled {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let (rect, mut r) = ui.allocate_exact_size(vec2(g.size().x + 32.0, HIT), sense);
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
    if !enabled {
        // Only a response that says it is disabled shows its `on_disabled_hover_text`.
        r.flags.remove(egui::response::Flags::ENABLED);
    }
    let press =
        ui.ctx()
            .animate_bool_with_time(r.id, r.is_pointer_button_down_on(), quick(ui, 0.1));
    let face = Rect::from_center_size(
        rect.center(),
        vec2(rect.width(), BUTTON) * (1.0 - 0.03 * press),
    );
    (r, face, press)
}

/// The main action of a page: accent when it can run, a quiet fill otherwise.
pub(crate) fn primary(ui: &mut egui::Ui, t: &Tokens, label: &str, enabled: bool) -> bool {
    let g = galley(
        ui,
        txt(label, 13.0, 600.0, t.on_accent),
        egui::TextWrapMode::Extend,
        f32::INFINITY,
    );
    let (r, face, press) = button_geometry(ui, &g, label, enabled);
    let ctx = ui.ctx();
    let hover = ctx.animate_bool_with_time(r.id.with("h"), r.hovered(), quick(ui, 0.12));
    let (fill, ink) = if enabled {
        (
            mix(t.accent, t.ink, 0.12 * hover + 0.16 * press),
            t.on_accent,
        )
    } else {
        (t.line, t.muted)
    };
    ui.painter().rect_filled(face, RADIUS, fill);
    ui.painter()
        .galley_with_override_text_color(face.center() - g.size() / 2.0, g, ink);
    ring(ui, &r, face, RADIUS, t);
    r.clicked()
}

/// An outlined button for everything but the main action. A long label is cut, not overflowed.
pub(crate) fn quiet(ui: &mut egui::Ui, t: &Tokens, label: &str, enabled: bool) -> egui::Response {
    let ink = if enabled { t.ink } else { t.muted };
    let g = galley(
        ui,
        txt(label, 13.0, 400.0, ink),
        egui::TextWrapMode::Truncate,
        ui.max_rect().width() - 32.0,
    );
    let (r, face, _) = button_geometry(ui, &g, label, enabled);
    let ctx = ui.ctx();
    let hover = ctx.animate_bool_with_time(r.id.with("h"), r.hovered() && enabled, quick(ui, 0.12));
    let edge = if enabled {
        mix(t.line, t.border, 0.35)
    } else {
        t.line
    };
    ui.painter().rect(
        face,
        RADIUS,
        mix(t.surface, t.hover, hover),
        Stroke::new(1.0, edge),
        StrokeKind::Inside,
    );
    ui.painter()
        .galley_with_override_text_color(face.center() - g.size() / 2.0, g, ink);
    ring(ui, &r, face, RADIUS, t);
    r
}

/// A button that copies. Copying shows nothing by itself, so for two seconds after `copy` worked
/// the button says so.
pub(crate) fn copy_button(
    ui: &mut egui::Ui,
    t: &Tokens,
    label: &str,
    copy: impl FnOnce(&egui::Context) -> bool,
) {
    let id = ui.scope_id().with(("copied", label));
    let now = ui.input(|i| i.time);
    let at = ui.data(|d| d.get_temp::<f64>(id));
    let copied = at.is_some_and(|at| now - at < 2.0);
    let shown = if copied { "Copied" } else { label };
    if quiet(ui, t, shown, true).clicked() {
        let worked = copy(ui.ctx());
        if worked {
            ui.data_mut(|d| d.insert_temp(id, now));
        }
        ui.ctx().request_repaint_after(Duration::from_secs(2));
    }
}

/// Words that act: for ways back and ways out, where a button would shout.
pub(crate) fn link(ui: &mut egui::Ui, t: &Tokens, label: &str) -> bool {
    let g = galley(
        ui,
        txt(label, 13.0, 500.0, t.accent),
        egui::TextWrapMode::Extend,
        f32::INFINITY,
    );
    let (rect, r) = ui.allocate_exact_size(vec2(g.size().x, HIT), egui::Sense::click());
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Link, true, label));
    let top = rect.center() - g.size() / 2.0;
    let under = top.y + g.size().y;
    ui.painter()
        .galley_with_override_text_color(top, g, t.accent);
    if r.hovered() {
        ui.painter()
            .hline(rect.x_range(), under, Stroke::new(1.0, t.accent));
    }
    ring(ui, &r, rect.shrink2(vec2(0.0, 8.0)), 2, t);
    let clicked = r.clicked();
    r.on_hover_cursor(egui::CursorIcon::PointingHand);
    clicked
}

/// A small labelled button that stays lit when chosen.
pub(crate) fn chip(
    ui: &mut egui::Ui,
    t: &Tokens,
    glyph: &str,
    label: &str,
    on: bool,
    min_w: f32,
) -> bool {
    let weight = if on { 600.0 } else { 400.0 };
    let g = galley(
        ui,
        txt(label, 13.0, weight, t.ink),
        egui::TextWrapMode::Extend,
        f32::INFINITY,
    );
    let pad = if glyph.is_empty() { 28.0 } else { 54.0 };
    let width = (g.size().x + pad).max(min_w);
    let (rect, r) = ui.allocate_exact_size(vec2(width, HIT), egui::Sense::click());
    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, on, label));
    let face = rect.shrink2(vec2(0.0, 3.0));
    let edge = if on {
        Stroke::new(2.0, t.accent)
    } else if r.hovered() {
        Stroke::new(1.0, t.border)
    } else {
        Stroke::new(1.0, t.line)
    };
    ui.painter()
        .rect(face, RADIUS, t.surface, edge, StrokeKind::Inside);
    if !glyph.is_empty() {
        let ink = if on { t.accent } else { t.muted };
        let at = pos2(rect.left() + 22.0, rect.center().y);
        icon(ui, at, glyph, 16.0, ink);
    }
    ui.painter().galley(
        pos2(rect.left() + pad - 14.0, rect.center().y - g.size().y / 2.0),
        g,
        Color32::PLACEHOLDER,
    );
    ring(ui, &r, face, RADIUS, t);
    let clicked = r.clicked();
    r.on_hover_cursor(egui::CursorIcon::PointingHand);
    clicked
}

/// Picture, heading and text in cards of equal height per row, as many across as fit.
pub(crate) fn info_cards(ui: &mut egui::Ui, t: &Tokens, parts: &[(&str, &str, &str)]) {
    const GAP: f32 = 12.0;
    let w = ui.available_width();
    let cols = (((w + GAP) / (300.0 + GAP)) as usize).clamp(1, 3);
    let card = (w - GAP * (cols as f32 - 1.0)) / cols as f32;
    for row in parts.chunks(cols) {
        let bodies: Vec<_> = row
            .iter()
            .map(|p| {
                let body = txt(p.2, 13.0, 400.0, t.ink);
                galley(ui, body, egui::TextWrapMode::Wrap, card - 32.0)
            })
            .collect();
        let h = bodies.iter().map(|g| g.size().y).fold(0.0, f32::max) + 66.0;
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = GAP;
            for (p, g) in row.iter().zip(bodies) {
                let (r, _) = ui.allocate_exact_size(vec2(card, h), egui::Sense::hover());
                let edge = Stroke::new(1.0, t.line);
                ui.painter()
                    .rect(r, RADIUS, t.surface, edge, StrokeKind::Inside);
                icon(ui, r.min + vec2(28.0, 28.0), p.0, 22.0, t.accent);
                put(
                    ui,
                    pos2(r.left() + 48.0, r.top() + 28.0),
                    Align2::LEFT_CENTER,
                    txt(p.1, 13.0, 600.0, t.ink),
                    card - 60.0,
                );
                ui.painter()
                    .galley(r.min + vec2(16.0, 50.0), g, Color32::PLACEHOLDER);
            }
        });
        ui.add_space(GAP - 3.0);
    }
}

/// The height of the two lines of words under a page's picture, which stay when the picture goes.
pub(crate) const WORDS_ONLY: f32 = 50.0;

/// How tall a page's picture is where `spare` is left beside what must be in sight: gone, its
/// words alone kept, where it would push that down.
pub(crate) fn picture_height(spare: f32, narrow: bool) -> f32 {
    if spare < if narrow { 136.0 } else { 148.0 } {
        WORDS_ONLY
    } else {
        spare.min(300.0)
    }
}

/// How many tiles fit across, and how big each is. Three or more across never leave one tile
/// alone on the last row.
pub(crate) fn tile_grid(width: f32, room: f32, n: usize) -> (usize, egui::Vec2) {
    tile_grid_most(width, room, n, n)
}

/// [`tile_grid`] with at most `most` tiles across.
pub(crate) fn tile_grid_most(width: f32, room: f32, n: usize, most: usize) -> (usize, egui::Vec2) {
    // Room for every tile's words.
    const LEAST: f32 = 138.0;
    let fit = ((width + TILE_GAP) / (LEAST + TILE_GAP)) as usize;
    let mut cols = fit.clamp(1, n.min(most).max(1));
    if cols > 2 && n % cols == 1 {
        cols -= 1;
    }
    let rows = n.div_ceil(cols) as f32;
    let w = (width - TILE_GAP * (cols as f32 - 1.0)) / cols as f32;
    (
        cols,
        vec2(
            w,
            ((room - TILE_GAP * (rows - 1.0)) / rows).clamp(52.0, 68.0),
        ),
    )
}

/// How a tile is marked in its corner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mark {
    Off,
    /// Chosen, or done.
    Tick,
    /// Chosen, but not all of it was done.
    Warn,
}

impl Mark {
    pub(crate) fn of(on: bool) -> Mark {
        if on { Mark::Tick } else { Mark::Off }
    }
}

/// A choice shown as a picture: glyph, name and a line of words, with a glowing edge and its
/// `mark` in the corner. `locked` cannot be changed for now; `dim` cannot be chosen at all.
pub(crate) fn tile(
    ui: &mut egui::Ui,
    t: &Tokens,
    (glyph, name, line): (&str, &str, &str),
    mark: Mark,
    locked: bool,
    dim: bool,
    size: egui::Vec2,
) -> bool {
    let locked = locked || dim;
    let on = mark != Mark::Off;
    let lit = if mark == Mark::Warn {
        t.warning
    } else {
        t.accent
    };
    let sense = if locked {
        egui::Sense::hover()
    } else {
        egui::Sense::click()
    };
    let (rect, r) = ui.allocate_exact_size(size, sense);
    let said = with_line(name, line);
    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, !locked, on, &said));
    let ctx = ui.ctx();
    let v = ctx.animate_bool_with_easing(r.id.with("on"), on, egui::emath::easing::cubic_out);
    let hover = ctx.animate_bool_with_time(r.id.with("h"), r.hovered() && !locked, quick(ui, 0.1));
    let p = ui.painter();
    let edge = if on {
        Stroke::new(2.0, lit)
    } else {
        Stroke::new(1.0, mix(t.line, t.border, hover))
    };
    p.rect(
        rect,
        RADIUS,
        mix(t.surface, t.hover, hover),
        edge,
        StrokeKind::Inside,
    );
    ring(ui, &r, rect, RADIUS, t);
    let tick = rect.right_top() + vec2(-14.0, 14.0);
    if !dim {
        p.circle_stroke(tick, 6.5, Stroke::new(1.0, mix(t.border, lit, v)));
    }
    if v > 0.01 {
        p.circle_filled(tick, 6.5 * v, lit);
        if mark == Mark::Warn {
            put(
                ui,
                tick,
                Align2::CENTER_CENTER,
                txt("!", 11.0, 600.0, t.surface),
                13.0,
            );
        } else {
            icon(ui, tick, "\u{E73E}", 8.0 * v, t.on_accent);
        }
    }
    let glyph_ink = if dim { t.border } else { mix(t.muted, lit, v) };
    icon(
        ui,
        pos2(rect.left() + 20.0, rect.center().y),
        glyph,
        20.0,
        glyph_ink,
    );
    let x = rect.left() + 37.0;
    let name_ink = if dim { t.muted } else { t.ink };
    let line_ink = if mark == Mark::Warn { lit } else { t.muted };
    put(
        ui,
        pos2(x, rect.center().y - 18.0),
        Align2::LEFT_TOP,
        txt(name, 13.0, 600.0, name_ink),
        rect.right() - x - 22.0,
    );
    put(
        ui,
        pos2(x, rect.center().y + 1.0),
        Align2::LEFT_TOP,
        txt(line, 12.0, 400.0, line_ink),
        rect.right() - x - 8.0,
    );
    let clicked = r.clicked();
    if !locked {
        r.on_hover_cursor(egui::CursorIcon::PointingHand);
    }
    clicked
}

/// A dialog with a title, a body that scrolls when the window is short, and one button that
/// closes it. Returns true when it should close.
pub(crate) fn dialog(
    ctx: &egui::Context,
    id: &'static str,
    title: &str,
    width: f32,
    button: &str,
    body: impl FnOnce(&mut egui::Ui),
) -> bool {
    let modal = egui::Modal::new(egui::Id::unique(id))
        .frame(dialog_frame(ctx))
        .show(ctx, |ui| {
            dialog_layout(ui, ctx.content_rect(), width, title, false, body, |ui| {
                let t = tokens(ui.visuals().dark_mode);
                quiet(ui, &t, button, true).clicked()
            })
        });
    modal.inner || modal.should_close()
}

/// A dialog's inner layout: its width, title, capped scrolling body and action row. Returns what
/// `actions` gave.
fn dialog_layout<T>(
    ui: &mut egui::Ui,
    room: Rect,
    width: f32,
    title: &str,
    wrap_title: bool,
    body: impl FnOnce(&mut egui::Ui),
    actions: impl FnOnce(&mut egui::Ui) -> T,
) -> T {
    // 16 px of window shows on each side of the narrowest window.
    ui.set_width(width.min(room.width() - 72.0).max(0.0));
    let heading = RichText::new(title).font(semibold(20.0));
    if wrap_title {
        ui.add(egui::Label::new(heading).wrap());
    } else {
        ui.label(heading);
    }
    ui.add_space(8.0);
    egui::ScrollArea::vertical()
        .max_height((room.height() - 160.0).max(0.0))
        .auto_shrink([false, true])
        .show(ui, |ui| {
            body(ui);
            follow_focus(ui);
        });
    ui.add_space(12.0);
    ui.with_layout(Layout::right_to_left(Align::Min), actions)
        .inner
}

/// Like `confirm`, with a third button `cancel` that is neither yes nor no, and Esc or a click
/// outside cancels. Some(Some(true)) for yes, Some(Some(false)) for no, Some(None) for cancel;
/// None while it stays open.
pub(crate) fn confirm_three(
    ctx: &egui::Context,
    title: &str,
    yes: &str,
    no: &str,
    cancel: &str,
    body: impl FnOnce(&mut egui::Ui),
) -> Option<Option<bool>> {
    let modal = egui::Modal::new(egui::Id::unique("confirm").with(title))
        .frame(dialog_frame(ctx))
        .show(ctx, |ui| {
            dialog_layout(ui, ctx.content_rect(), 440.0, title, true, body, |ui| {
                let t = tokens(ui.visuals().dark_mode);
                if primary(ui, &t, yes, true) {
                    return Some(Some(true));
                }
                if quiet(ui, &t, no, true).clicked() {
                    return Some(Some(false));
                }
                if quiet(ui, &t, cancel, true).clicked() {
                    return Some(None);
                }
                None
            })
        });
    let closed = modal.should_close();
    modal.inner.or(closed.then_some(None))
}

/// A dialog's text box `r`: the cursor starts in it while nothing else has focus, so Tab can
/// still move on to the buttons. True when Enter was pressed in it, which answers the dialog as
/// its main button does.
pub(crate) fn typed_in(ui: &egui::Ui, r: &egui::Response) -> bool {
    let entered = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
    if !entered && ui.memory(|m| m.focused().is_none()) {
        r.request_focus();
    }
    entered
}

/// A dialog that asks before doing something: a title, a body that scrolls when the window is
/// short, the button that does it (first, as on Windows) and the safe answer `no`. Some(true) for
/// the button, Some(false) for `no`, Esc or a click outside; None while it stays open.
pub(crate) fn confirm(
    ctx: &egui::Context,
    title: &str,
    yes: &str,
    no: &str,
    can: bool,
    body: impl FnOnce(&mut egui::Ui),
) -> Option<bool> {
    modal(ctx, title, yes, Some(no), can, "", body)
}

/// Like `confirm`, off while `missing` says what is still to be done: shown beside the button.
pub(crate) fn confirm_once(
    ctx: &egui::Context,
    title: &str,
    yes: &str,
    no: &str,
    (busy, missing): (bool, &str),
    body: impl FnOnce(&mut egui::Ui),
) -> Option<bool> {
    let can = !busy && missing.is_empty();
    modal(ctx, title, yes, Some(no), can, missing, body)
}

/// Like `confirm`, but with no way out except `yes`: Esc and a click outside do nothing. For
/// what must not be lost by a slip, such as a recovery key shown once.
pub(crate) fn must_confirm(
    ctx: &egui::Context,
    title: &str,
    yes: &str,
    can: bool,
    body: impl FnOnce(&mut egui::Ui),
) -> bool {
    modal(ctx, title, yes, None, can, "", body) == Some(true)
}

fn modal(
    ctx: &egui::Context,
    title: &str,
    yes: &str,
    no: Option<&str>,
    can: bool,
    missing: &str,
    body: impl FnOnce(&mut egui::Ui),
) -> Option<bool> {
    let modal = egui::Modal::new(egui::Id::unique("confirm").with(title))
        .frame(dialog_frame(ctx))
        .show(ctx, |ui| {
            dialog_layout(ui, ctx.content_rect(), 440.0, title, true, body, |ui| {
                let t = tokens(ui.visuals().dark_mode);
                if let Some(no) = no
                    && quiet(ui, &t, no, true).clicked()
                {
                    return Some(false);
                }
                let pressed = primary(ui, &t, yes, can).then_some(true);
                if !missing.is_empty() {
                    ui.add_space(4.0);
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.add(egui::Label::new(txt(missing, 12.0, 400.0, t.muted)).wrap());
                    });
                }
                pressed
            })
        });
    let closed = no.is_some() && modal.should_close();
    modal.inner.or(closed.then_some(false))
}

/// Windows 11 dialogs: 24 px from the edge to the content; egui's popup margin is 6.
pub(crate) fn dialog_frame(ctx: &egui::Context) -> egui::Frame {
    egui::Frame::popup(&ctx.global_style()).inner_margin(20)
}

/// A folder path that fits the width, cut in the middle so the last folders stay readable:
/// "C:\Users\…\Documents\Phone backups".
pub(crate) fn short_path(ui: &egui::Ui, path: &str) -> String {
    let font = TextStyle::Body.resolve(ui.style());
    let fits = |s: &str| {
        ui.painter()
            .layout_no_wrap(s.into(), font.clone(), Color32::PLACEHOLDER)
            .size()
            .x
            <= ui.available_width()
    };
    short_path_fitting(path, fits)
}

/// `short_path` in a given text size and width.
pub(crate) fn short_path_in(ui: &egui::Ui, path: &str, size: f32, wght: f32, max_w: f32) -> String {
    let fits = |s: &str| {
        let text = txt(s, size, wght, Color32::PLACEHOLDER);
        galley(ui, text, egui::TextWrapMode::Extend, f32::INFINITY)
            .size()
            .x
            <= max_w
    };
    short_path_fitting(path, fits)
}

/// `short_path` with the test of what fits given: the longest cut of `path` that `fits`.
fn short_path_fitting(path: &str, fits: impl Fn(&str) -> bool) -> String {
    if cfg!(target_os = "linux") && path.starts_with('/') {
        return short_unix_path(path, fits);
    }
    let parts: Vec<&str> = path.split('\\').collect();
    // A network path keeps "\\server\share" whole, "\\?\C:" its drive and "\\?\UNC\server\share"
    // its share; a drive path keeps "C:".
    let root = if path.starts_with(r"\\?\UNC\") {
        6
    } else if path.starts_with(r"\\") {
        4
    } else {
        1
    };
    short_suffix(path, &parts, '\\', root, fits)
}

/// `short_path_fitting` for a Linux path: "/media/jo/My Passport/Phone backups/Pixel 8" becomes
/// "/…/Phone backups/Pixel 8", keeping the last folders, which say the most.
fn short_unix_path(path: &str, fits: impl Fn(&str) -> bool) -> String {
    let parts: Vec<&str> = path.split('/').collect();
    // The first part is the empty one before the leading slash.
    short_suffix(path, &parts, '/', 1, fits)
}

/// The longest cut of `parts` after `root` parts, joined with `sep`, that `fits`. Drop folders
/// after the root one at a time; if even the last folder alone is too wide, the label truncates it.
fn short_suffix(
    path: &str,
    parts: &[&str],
    sep: char,
    root: usize,
    fits: impl Fn(&str) -> bool,
) -> String {
    if fits(path) || parts.len() < root + 2 {
        return path.into();
    }
    let sep = sep.to_string();
    let head = parts[..root].join(&sep);
    let cut = |keep: usize| format!("{head}{sep}…{sep}{}", parts[keep..].join(&sep));
    (root + 1..parts.len())
        .map(cut)
        .find(|s| fits(s))
        .unwrap_or_else(|| cut(parts.len() - 1))
}

/// 0 -> "today", 1 -> "yesterday", 5 -> "5 days ago", 75 -> "2 months ago", 1284 -> "3 years ago"
pub(crate) fn days_ago(days: Option<u64>) -> String {
    let ago = |n: u64, unit: &str| format!("{n} {unit}{} ago", if n == 1 { "" } else { "s" });
    match days {
        Some(0) => "today".into(),
        Some(1) => "yesterday".into(),
        Some(n @ ..=44) => ago(n, "day"),
        // Up to 344 days rounds to at most 11 months; past that, "12 months" reads better as a year.
        Some(n @ ..=344) => ago((n + 15) / 30, "month"),
        Some(n) => ago((n / 365).max(1), "year"),
        None => "at an unknown date".into(),
    }
}

/// 30 -> "less than a minute left", 690 -> "about 12 min left", 7800 -> "about 2 h 10 min left"
pub(crate) fn time_left(secs: u64) -> String {
    let min = secs.div_ceil(60);
    match min {
        ..=1 => "less than a minute left".into(),
        2..=59 => format!("about {min} min left"),
        _ if min.is_multiple_of(60) => format!("about {} h left", min / 60),
        _ => format!("about {} h {} min left", min / 60, min % 60),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        cut_to, days_ago, logo_pixels, short_path_fitting, short_unix_path, tile_grid, time_left,
        typed_in,
    };
    use crate::egui;

    #[test]
    fn a_long_list_of_choices_fits_the_window_and_scrolls() {
        let ctx = egui::Context::default();
        let options: Vec<String> = (1..=60).map(|n| format!("Folder {n}")).collect();
        let t = crate::tokens(false);
        let input = || egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800.0, 600.0),
            )),
            ..Default::default()
        };
        let mut popup = None;
        for _ in 0..3 {
            let mut out = ctx.run_ui(input(), |ui| {
                let r = ui.button("Choose");
                let id = egui::Popup::default_response_id(&r);
                egui::Popup::open_id(ui.ctx(), id);
                let _ = super::choices(&r, &t, 200.0, &options);
                popup = Some(id);
            });
            out.textures_delta.clear();
        }

        let shown = ctx.memory(|m| m.area_rect(popup.unwrap())).unwrap();
        assert!(shown.height() < 600.0, "{shown:?}");
    }

    /// One frame of a dialog with a text box and a button, given `keys`: whether Enter was
    /// pressed in the box, and whether the box then has the cursor.
    fn dialog_frame(ctx: &egui::Context, keys: &[egui::Key]) -> (bool, bool) {
        let input = crate::ui::key_input(keys);
        let mut text = String::from("Pixel");
        let mut out = (false, false);
        let mut drawn = ctx.run_ui(input, |ui| {
            let r = ui.text_edit_singleline(&mut text);
            out = (typed_in(ui, &r), r.has_focus());
            let _ = ui.button("Rename");
        });
        drawn.textures_delta.clear();
        out
    }

    #[test]
    fn a_dialogs_text_box_takes_the_cursor_lets_tab_leave_and_takes_enter() {
        let ctx = egui::Context::default();
        let _ = dialog_frame(&ctx, &[]);
        assert_eq!(dialog_frame(&ctx, &[]), (false, true));
        // Tab moves on to the button, and the box does not take the cursor back.
        let _ = dialog_frame(&ctx, &[egui::Key::Tab]);
        assert_eq!(dialog_frame(&ctx, &[]), (false, false));

        let ctx = egui::Context::default();
        let _ = dialog_frame(&ctx, &[]);
        let _ = dialog_frame(&ctx, &[]);
        assert!(dialog_frame(&ctx, &[egui::Key::Enter]).0);
    }

    /// Ten units a letter, as a fixed-width font would measure it.
    fn letters(s: &str) -> f32 {
        s.chars().count() as f32 * 10.0
    }

    #[test]
    fn a_long_name_loses_its_middle_and_keeps_both_ends() {
        assert_eq!(cut_to("holiday-photos.zip", 100.0, letters), "holida…zip");
        assert_eq!(cut_to("short.zip", 100.0, letters), "short.zip");
    }

    #[test]
    fn a_name_too_long_for_four_letters_is_still_cut() {
        let shown = cut_to("holiday-photos.zip", 20.0, letters);

        assert_eq!(shown.chars().count(), 5, "{shown}");
        assert!(shown.contains('…'), "{shown}");
    }

    #[test]
    fn says_how_long_ago() {
        assert_eq!(days_ago(Some(1)), "yesterday");
        assert_eq!(days_ago(Some(44)), "44 days ago");
        assert_eq!(days_ago(Some(45)), "2 months ago");
        assert_eq!(days_ago(Some(344)), "11 months ago");
        assert_eq!(days_ago(Some(345)), "1 year ago");
        assert_eq!(days_ago(Some(1284)), "3 years ago");
        assert_eq!(days_ago(None), "at an unknown date");
    }

    #[test]
    fn says_time_left() {
        assert_eq!(time_left(30), "less than a minute left");
        assert_eq!(time_left(690), "about 12 min left");
        assert_eq!(time_left(3540), "about 59 min left");
        assert_eq!(time_left(3600), "about 1 h left");
        assert_eq!(time_left(7800), "about 2 h 10 min left");
    }

    #[test]
    fn a_long_path_keeps_its_root_and_last_folders() {
        let fits = |s: &str| s.chars().count() <= 24;
        let cut = |p: &str| short_path_fitting(p, fits);
        assert_eq!(
            cut(r"C:\Users\Jo\Documents\Phone backups"),
            r"C:\…\Phone backups"
        );
        assert_eq!(
            cut(r"\\server\share\a\b\Phone backups"),
            r"\\server\share\…\Phone backups"
        );
        assert_eq!(
            cut(r"\\?\C:\Users\Jo\Phone backups"),
            r"\\?\C:\…\Phone backups"
        );
        assert_eq!(
            cut(r"\\?\UNC\server\share\a\Phone backups"),
            r"\\?\UNC\server\share\…\Phone backups"
        );
        assert_eq!(cut(r"C:\Phone backups"), r"C:\Phone backups");
    }

    #[test]
    fn a_long_linux_path_keeps_its_last_folders() {
        let fits = |s: &str| s.chars().count() <= 26;
        let cut = |p: &str| short_unix_path(p, fits);
        assert_eq!(
            cut("/media/jo/My Passport/Phone backups/Pixel 8"),
            "/…/Phone backups/Pixel 8"
        );
        assert_eq!(cut("/home/jo/Phone backups"), "/home/jo/Phone backups");
        // Even the last folder alone too wide: the label cuts it.
        assert_eq!(
            cut("/media/jo/A folder with a very long name"),
            "/…/A folder with a very long name"
        );
        #[cfg(target_os = "linux")]
        assert_eq!(
            short_path_fitting("/media/jo/My Passport/Phone backups/Pixel 8", fits),
            "/…/Phone backups/Pixel 8"
        );
    }

    #[test]
    fn logo_is_opaque_inside_and_clear_at_the_corners() {
        for small in [false, true] {
            let (rgba, n) = logo_pixels(small);
            assert_eq!(rgba.len(), n * n * 4);
            assert_eq!(rgba[3], 0);
            assert_eq!(rgba[(n * n / 2 + n / 2) * 4 + 3], 255);
        }
    }

    #[test]
    fn three_or_more_across_leave_no_lone_tile() {
        for width in (120..1400).step_by(10) {
            let (cols, size) = tile_grid(width as f32, 0.0, 7);
            assert!(cols <= 2 || 7 % cols != 1, "{cols} across at {width}");
            assert!(size.x * cols as f32 <= width as f32);
        }
    }
}
