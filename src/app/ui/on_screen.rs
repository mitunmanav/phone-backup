//! The whole window drawn for a test, as a person meets it: the words painted, where they stand
//! and whether they can be seen, what a screen reader is told, and presses on both.

use crate::*;
use egui::accesskit::Role;

/// The window the app opens with, and the smallest one it allows.
pub(crate) const NORMAL: egui::Vec2 = vec2(960.0, 700.0);
pub(crate) const SMALLEST: egui::Vec2 = vec2(360.0, 540.0);

/// Words painted in one piece.
pub(crate) struct Words {
    pub(crate) text: String,
    pub(crate) at: Rect,
    pub(crate) color: Color32,
    /// Shortened with "…" because they did not fit.
    pub(crate) cut: bool,
    /// The part of the window they may be painted in.
    clip: Rect,
}

impl Words {
    pub(crate) fn in_sight(&self) -> bool {
        self.clip.contains_rect(self.at.shrink(1.0))
    }
}

/// One thing a screen reader is told of.
pub(crate) struct Heard {
    pub(crate) label: String,
    pub(crate) value: String,
    pub(crate) role: Role,
    /// Said as soon as it comes up.
    pub(crate) read_out: bool,
    pub(crate) focused: bool,
    pub(crate) ticked: bool,
    pub(crate) off: bool,
    pub(crate) at: Rect,
}

pub(crate) struct Window {
    size: egui::Vec2,
    time: f64,
    pub(crate) words: Vec<Words>,
    pub(crate) heard: Vec<Heard>,
}

impl Window {
    /// The page `app` is on, in a window of `size`, once its measured sizes have settled.
    pub(crate) fn of(app: &mut App, size: egui::Vec2) -> Window {
        app.intro = None;
        Window::opened(app, size)
    }

    /// [`Window::of`] in the fonts people see, whose words are wider than the test ones: for what
    /// must fit. Slower, as the fonts are large.
    pub(crate) fn in_own_fonts(app: &mut App, size: egui::Vec2) -> Window {
        load_fonts(&app.ctx);
        // The fonts stand once a frame was drawn in them.
        let mut out = app.ctx.run_ui(Default::default(), |_| {});
        out.textures_delta.clear();
        Window::of(app, size)
    }

    /// Step `step` of the intro, as [`Window::of`] shows a page.
    pub(crate) fn intro(app: &mut App, step: usize, size: egui::Vec2) -> Window {
        app.intro = Some(step);
        Window::opened(app, size)
    }

    fn opened(app: &mut App, size: egui::Vec2) -> Window {
        let ctx = app.ctx.clone();
        if ctx.cumulative_pass_nr() == 0 {
            crate::ui::test_fonts(&ctx);
        }
        dress(&ctx);
        ctx.enable_accesskit();
        app.motion = false;
        let mut window = Window {
            size,
            time: 0.0,
            words: Vec::new(),
            heard: Vec::new(),
        };
        window.settle(app);
        window
    }

    /// Draws a second of frames, so what the last press changed is on screen and at rest.
    pub(crate) fn settle(&mut self, app: &mut App) {
        for _ in 0..10 {
            self.frame(app, Vec::new());
        }
    }

    pub(crate) fn frame(&mut self, app: &mut App, events: Vec<egui::Event>) {
        self.time += 0.1;
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, self.size)),
            time: Some(self.time),
            events,
            ..Default::default()
        };
        let ctx = app.ctx.clone();
        let mut out = ctx.run_ui(input, |ui| {
            eframe::App::ui(app, ui, &mut eframe::Frame::_new_kittest());
        });
        out.textures_delta.clear();
        self.words.clear();
        for clipped in &out.shapes {
            self.add_words(&clipped.shape, clipped.clip_rect);
        }
        if let Some(update) = out.platform_output.accesskit_update {
            self.heard = update
                .nodes
                .iter()
                .filter_map(|(id, n)| heard(n, *id == update.focus))
                .collect();
        }
    }

    fn add_words(&mut self, shape: &egui::Shape, clip: Rect) {
        match shape {
            egui::Shape::Text(t) => {
                let painted = t.galley.job.sections.first().map(|s| s.format.color);
                self.words.push(Words {
                    text: t.galley.text().to_string(),
                    at: t.visual_bounding_rect(),
                    cut: t.galley.elided,
                    color: t
                        .override_text_color
                        .or(painted)
                        .unwrap_or(t.fallback_color),
                    clip,
                });
            }
            egui::Shape::Vec(all) => all.iter().for_each(|s| self.add_words(s, clip)),
            _ => {}
        }
    }

    /// The first words holding `text`, in sight or not.
    pub(crate) fn find(&self, text: &str) -> Option<&Words> {
        self.words.iter().find(|w| w.text.contains(text))
    }

    /// Whether words holding `text` can be seen without scrolling.
    pub(crate) fn sees(&self, text: &str) -> bool {
        self.words
            .iter()
            .any(|w| w.text.contains(text) && w.in_sight())
    }

    /// What can be pressed or typed in under the name `label`, alone or with its small line.
    pub(crate) fn control(&self, label: &str) -> Option<&Heard> {
        let named = |h: &Heard| match h.label.strip_prefix(label) {
            Some(rest) => rest.is_empty() || rest.starts_with(". "),
            None => false,
        };
        self.heard
            .iter()
            .find(|h| h.role != Role::Label && named(h))
    }

    /// The names of the boxes to type in.
    pub(crate) fn boxes(&self) -> Vec<&str> {
        let typed = [Role::TextInput, Role::PasswordInput];
        let boxes = self.heard.iter().filter(|h| typed.contains(&h.role));
        boxes.map(|h| h.label.as_str()).collect()
    }

    /// Whether a screen reader says `text` by itself when it comes up.
    pub(crate) fn reads_out(&self, text: &str) -> bool {
        self.heard
            .iter()
            .any(|h| h.read_out && h.value.contains(text))
    }

    fn middle_of(&self, label: &str) -> egui::Pos2 {
        match self.control(label) {
            Some(h) => h.at.center(),
            None => panic!("nothing named {label:?} among {:?}", self.names()),
        }
    }

    /// Turns the wheel over the middle of the window, to move the page up by `points`.
    pub(crate) fn scroll(&mut self, app: &mut App, points: f32) {
        let wheel = egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(0.0, -points),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: egui::Modifiers::NONE,
        };
        let middle = egui::pos2(self.size.x / 2.0, self.size.y / 2.0);
        self.frame(app, vec![egui::Event::PointerMoved(middle), wheel]);
        self.settle(app);
    }

    /// Presses Tab, which moves the keyboard's place on.
    pub(crate) fn tab(&mut self, app: &mut App) {
        let key = |pressed| egui::Event::Key {
            key: egui::Key::Tab,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        self.frame(app, vec![key(true)]);
        self.frame(app, vec![key(false)]);
        self.settle(app);
    }

    /// What the keyboard acts on, if anything.
    pub(crate) fn focused(&self) -> Option<&Heard> {
        self.heard
            .iter()
            .find(|h| h.focused && h.role != Role::Window)
    }

    /// Whether all of `at` is inside the window.
    pub(crate) fn whole(&self, at: Rect) -> bool {
        Rect::from_min_size(egui::Pos2::ZERO, self.size).contains_rect(at)
    }

    /// Rests the pointer on what is named `label` until its hint would show.
    pub(crate) fn rest_on(&mut self, app: &mut App, label: &str) {
        let at = self.middle_of(label);
        self.frame(app, vec![egui::Event::PointerMoved(at)]);
        self.settle(app);
    }

    /// Presses the middle of what is named `label`, then draws what came of it.
    pub(crate) fn press(&mut self, app: &mut App, label: &str) {
        let at = self.middle_of(label);
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        for event in [egui::Event::PointerMoved(at), button(true), button(false)] {
            self.frame(app, vec![event]);
        }
        self.settle(app);
    }

    /// The names of everything that can be pressed or typed in, for a failed test's words.
    fn names(&self) -> Vec<&str> {
        let named = |h: &&Heard| h.role != Role::Label && !h.label.is_empty();
        let all = self.heard.iter().filter(named);
        all.map(|h| h.label.as_str()).collect()
    }
}

fn heard(n: &egui::accesskit::Node, focused: bool) -> Option<Heard> {
    let b = n.bounds()?;
    let at = |x: f64, y: f64| egui::pos2(x as f32, y as f32);
    Some(Heard {
        label: n.label().unwrap_or_default().to_string(),
        value: n.value().unwrap_or_default().to_string(),
        role: n.role(),
        focused,
        ticked: n.toggled() == Some(egui::accesskit::Toggled::True),
        read_out: n.live() == Some(egui::accesskit::Live::Polite),
        off: n.is_disabled(),
        at: Rect::from_min_max(at(b.x0, b.y0), at(b.x1, b.y1)),
    })
}
