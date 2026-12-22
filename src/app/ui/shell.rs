use crate::*;

/// Pages still in beta: each shows a "Beta" tag in the page list and a line under its heading.
/// A page leaves beta by leaving this list.
pub(crate) const BETA_PAGES: [Tab; 2] = [Tab::Transfer, Tab::Tools];

/// The line under a beta page's heading, followed by the link to the bug form.
const BETA_LINE: &str = msg!("Beta: works in our tests, tried on fewer phones so far.");

/// The bug form on GitHub, which asks which part of the app went wrong.
pub(super) const BUG_FORM: &str = concat!(
    env!("CARGO_PKG_REPOSITORY"),
    "/issues/new?template=bug_report.yml"
);

impl App {
    pub(crate) fn logo_id(&mut self, ctx: &egui::Context) -> egui::TextureId {
        self.logo
            .get_or_insert_with(|| {
                let (rgba, n) = logo_pixels(false);
                ctx.load_texture(
                    "logo",
                    egui::ColorImage::from_rgba_unmultiplied([n, n], &rgba),
                    egui::TextureOptions::LINEAR,
                )
            })
            .id()
    }

    /// The page's body. Returns what the command bar offers; Settings has none.
    pub(crate) fn content(&mut self, ui: &mut egui::Ui, t: &Tokens) -> Option<Cmd> {
        if self.tab == Tab::Settings {
            self.settings_page(ui, t);
            return None;
        }
        if self.tab == Tab::Tools {
            self.tools_page(ui, t);
            return None;
        }
        if settings_page(self.tab) {
            self.doc_page(ui, t);
            return None;
        }
        if self.tab == Tab::Help {
            self.help_page(ui, t);
            return None;
        }
        let cmd = match self.tab {
            Tab::Backup => {
                let cmd = self.backup_tab(ui, t);
                self.backup_result(ui, t);
                self.old_texts_offer(ui, t);
                cmd
            }
            Tab::Restore => self.restore_tab(ui, t),
            _ => self.transfer_tab(ui, t),
        };
        // Restore and transfer install the helper too, for their notice on the phone.
        self.install_card(ui, t);
        Some(cmd)
    }

    /// 0 to 1 over `secs` since the page changed, eased out; 1 at once with animations off.
    pub(crate) fn since_switch(&self, ctx: &egui::Context, secs: f32) -> f32 {
        let p = if self.motion {
            self.tab_at.elapsed().as_secs_f32() / secs
        } else {
            1.0
        };
        if p < 1.0 {
            ctx.request_repaint();
        }
        egui::emath::easing::cubic_out(p.min(1.0))
    }

    /// Opens a page, reading the backup folder for the pages that list its backups. While a job
    /// runs, only Help, Settings and its pages open (and lead back): the job's Stop is on its
    /// own page.
    pub(crate) fn go(&mut self, tab: Tab) {
        if self.running() {
            // Help, Settings and its pages are the only ways off the job's page, so it is the
            // page left.
            if !side_page(self.tab) {
                self.job_page = self.tab;
            }
            if !open_while_running(self.tab, tab, self.job_page) {
                return;
            }
        }
        // Messages stay in memory only while they are on screen.
        self.reading = None;
        self.photos = None;
        // The results stay while one of them is being read.
        if !matches!(tab, Tab::Search | Tab::Read) {
            self.search = None;
        }
        if matches!(tab, Tab::Restore | Tab::Tools) {
            // The folder last looked in, which "Find another…" may have changed: going to another
            // page and back must not lose it.
            let folder = if self.scanned.as_os_str().is_empty() {
                self.dest.clone()
            } else {
                self.scanned.clone()
            };
            self.scan(&folder);
        }
        if tab == Tab::Tools {
            self.scrcpy = tools::scrcpy_path();
        }
        // These two pages share one result: it must not show up as the other's, and a visit to
        // Help or Settings in between must not lose it.
        let from = if side_page(self.tab) {
            self.side_from
        } else {
            self.tab
        };
        if tab != from && !side_page(tab) && matches!(from, Tab::Restore | Tab::Transfer) {
            self.restore_msg = None;
        }
        self.side_from = from;
        self.tab = tab;
        self.tab_at = Instant::now();
    }

    /// The page's scrolling body, fading in when the page changes, and on Back up, Restore and
    /// Transfer the command bar.
    pub(crate) fn page(&mut self, ui: &mut egui::Ui, t: &Tokens, pad: i8) {
        let rest = ui.max_rect();
        let bar = if self.intro.is_some()
            || matches!(
                self.tab,
                Tab::Settings
                    | Tab::Tools
                    | Tab::Read
                    | Tab::Phone
                    | Tab::Photos
                    | Tab::Search
                    | Tab::Sell
                    | Tab::Help
            )
            || settings_page(self.tab)
        {
            0.0
        } else {
            self.bar_h
        };
        let body = rest.with_max_y(rest.bottom() - bar);
        let fade = self.since_switch(ui.ctx(), 0.15);
        let cmd = ui
            .scope_builder(egui::UiBuilder::new().max_rect(body), |ui| {
                ui.multiply_opacity(fade);
                // Its lists scroll by themselves, inside the height of the window.
                if matches!(
                    self.tab,
                    Tab::Read | Tab::Phone | Tab::Photos | Tab::Search | Tab::Sell
                ) {
                    egui::Frame::new()
                        .inner_margin(egui::Margin::symmetric(pad, 14))
                        .show(ui, |ui| {
                            ui.set_max_width(ui.available_width().min(1040.0));
                            match self.tab {
                                Tab::Read => self.read_page(ui, t),
                                Tab::Photos => self.photos_page(ui, t),
                                Tab::Search => self.search_page(ui, t),
                                Tab::Sell => self.sell_page(ui, t),
                                _ => self.phone_page(ui, t),
                            }
                        });
                    return None;
                }
                let mut area = egui::ScrollArea::vertical()
                    .auto_shrink(false)
                    .id_salt((self.tab as u8, self.intro.is_some()));
                // Held every frame: the first frames do not know the content height yet.
                if let Some(y) = self.scroll {
                    area = area.vertical_scroll_offset(y);
                }
                area.show(ui, |ui| {
                    egui::Frame::new()
                        .inner_margin(egui::Margin::symmetric(pad, 14))
                        .show(ui, |ui| {
                            // Says the job in plain words, so nobody has to guess the page.
                            let head = match self.tab {
                                Tab::Backup => {
                                    tr(concat!("Copy this phone to ", phone_backup::your_pc!()))
                                }
                                Tab::Restore => tr("Put a backup back on a phone"),
                                Tab::Transfer => tr("Copy one phone straight to another"),
                                Tab::Tools => tr("Small jobs for your backups"),
                                Tab::Settings => tr("Settings"),
                                _ => "",
                            };
                            if self.intro.is_none() && !head.is_empty() {
                                let size = if ui.available_width() < 560.0 {
                                    17.0
                                } else {
                                    20.0
                                };
                                ui.add(egui::Label::new(txt(head, size, 600.0, t.ink)).truncate());
                                if BETA_PAGES.contains(&self.tab) {
                                    beta_line(ui, t);
                                }
                            }
                            match self.intro {
                                Some(step) => {
                                    self.intro_page(ui, t, step);
                                    None
                                }
                                None => self.content(ui, t),
                            }
                        })
                        .inner
                })
                .inner
            })
            .inner;
        if let Some(cmd) = cmd {
            let bar = rest.with_min_y(rest.bottom() - self.bar_h);
            ui.scope_builder(egui::UiBuilder::new().max_rect(bar), |ui| {
                self.command_bar(ui, t, cmd, pad)
            });
        }
    }

    /// The pages: a side rail when `rail`, a strip across the top when not. The page marker is the
    /// app's own cable, which swings across and plugs into the page you chose.
    pub(crate) fn nav(&mut self, ui: &mut egui::Ui, t: &Tokens, area: Rect, rail: bool) {
        const PHONE: &str = "\u{E8EA}";
        const FOLDER: &str = "\u{E8B7}";
        const NAV: [(&str, Tab, &str, &str); 5] = [
            (msg!("Back up"), Tab::Backup, PHONE, FOLDER),
            (msg!("Restore"), Tab::Restore, FOLDER, PHONE),
            (msg!("Transfer"), Tab::Transfer, PHONE, PHONE),
            (msg!("Tools"), Tab::Tools, "\u{E90F}", ""),
            (msg!("Settings"), Tab::Settings, "\u{E713}", ""),
        ];
        ui.painter().rect_filled(area, 0, t.surface);
        if rail {
            ui.painter()
                .vline(area.right(), area.y_range(), Stroke::new(1.0, t.line));
            let logo = self.logo_id(ui.ctx());
            let at = Rect::from_min_size(area.min + vec2(18.0, 16.0), egui::Vec2::splat(28.0));
            ui.painter().image(
                logo,
                at,
                Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
                Color32::WHITE,
            );
            let (said, tag) = app_name(TEST_VERSION);
            let left = at.right() + 10.0;
            // The tag does not fit beside the name in the rail, so it takes a line under it,
            // both within the logo's height: nothing else in the rail moves.
            let name_y = if tag.is_some() {
                at.top() + 6.0
            } else {
                at.center().y
            };
            let name = put(
                ui,
                egui::pos2(left, name_y),
                Align2::LEFT_CENTER,
                txt("Phone Backup", 13.0, 600.0, t.ink),
                area.width() - 66.0,
            );
            let tag =
                tag.map(|tag| test_version_tag(ui, t, egui::pos2(left, at.bottom() - 6.0), tag));
            read_out(ui, tag.map_or(name, |tag| name.union(tag)), said);
        } else {
            ui.painter()
                .hline(area.x_range(), area.bottom(), Stroke::new(1.0, t.line));
        }
        // The page cannot change while a job runs: its progress and Stop are on it.
        let locked = self.running();
        let busy = self.busy.load(Ordering::Relaxed);
        let mut lit = area;
        let mut focused = false;
        for (i, (name, tab, a, b)) in NAV.iter().enumerate() {
            let name = tr(name);
            let rect = if rail {
                let h = 50.0;
                // Settings sits apart at the foot: it is not a job.
                let top = if i == 4 {
                    area.bottom() - h - 10.0
                } else {
                    area.top() + 56.0 + i as f32 * (h + 2.0)
                };
                Rect::from_min_size(
                    egui::pos2(area.left() + 6.0, top),
                    vec2(area.width() - 22.0, h),
                )
            } else {
                let w = area.width() / 5.0;
                Rect::from_min_size(area.min + vec2(i as f32 * w, 0.0), vec2(w, area.height()))
            };
            let on = self.tab == *tab
                || (*tab == Tab::Settings && settings_page(self.tab))
                || (*tab == Tab::Tools
                    && matches!(
                        self.tab,
                        Tab::Read | Tab::Phone | Tab::Photos | Tab::Search | Tab::Sell
                    ))
                || (*tab == self.help_from && self.tab == Tab::Help);
            // While a job runs, only Help, Settings and the job's own page open.
            let shut = locked && !nav_open(self.tab, *tab, self.job_page);
            let sense = if shut {
                egui::Sense::hover()
            } else {
                egui::Sense::click()
            };
            let r = ui.interact(rect, egui::Id::unique(("nav", i)), sense);
            let beta = BETA_PAGES.contains(tab);
            let said = if beta {
                tf!("{}, beta", name)
            } else {
                name.to_string()
            };
            r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Tab, !shut, on, &said));
            focused |= r.has_focus();
            let hover = if shut {
                0.0
            } else {
                ui.ctx()
                    .animate_bool_with_time(r.id.with("h"), r.hovered(), 0.1)
            };
            if on {
                lit = rect;
            }
            if hover > 0.0 {
                ui.painter()
                    .rect_filled(rect, 6, t.hover.gamma_multiply(hover));
            }
            ring(ui, &r, rect, 6, t);
            let ink = if on {
                t.accent
            } else {
                mix(t.muted, t.ink, hover)
            };
            let (size, y, first, second) = if rail {
                (
                    17.0,
                    rect.top() + 17.0,
                    rect.left() + 18.0,
                    rect.left() + 52.0,
                )
            } else {
                let off = if b.is_empty() { 0.0 } else { 12.0 };
                (
                    15.0,
                    rect.top() + 16.0,
                    rect.center().x - off,
                    rect.center().x + 12.0,
                )
            };
            icon(ui, egui::pos2(first, y), a, size, ink);
            if !b.is_empty() {
                icon(ui, egui::pos2(second, y), b, size, ink);
                let mid = (first + second) / 2.0;
                // While this page's job runs, a file crosses between its two pictures.
                if on && busy && self.motion && self.paused_at.is_none() {
                    let reach = (second - first) * 0.3;
                    let x = ((ui.input(|i| i.time) as f32 * 0.9).fract() * 2.0 - 1.0) * reach;
                    ui.painter().rect_filled(
                        Rect::from_center_size(egui::pos2(mid + x, y), vec2(5.0, 6.0)),
                        1,
                        t.accent,
                    );
                    ui.ctx().request_repaint_after(Duration::from_millis(33));
                } else {
                    icon(ui, egui::pos2(mid, y), "\u{E76C}", 8.0, ink);
                }
            }
            let weight = if on { 600.0 } else { 400.0 };
            if rail {
                let text = if on {
                    t.ink
                } else {
                    mix(t.muted, t.ink, hover)
                };
                let room = rect.width() - 34.0;
                // A long name keeps its line; its tag then stands beside the pictures.
                let named = text_width(ui, txt(name, 13.0, 600.0, text));
                let beside = named <= room - TAG_W - 6.0;
                let shown = put(
                    ui,
                    egui::pos2(rect.left() + 10.0, rect.top() + 29.0),
                    Align2::LEFT_TOP,
                    txt(name, 13.0, weight, text),
                    room,
                );
                if beta && beside {
                    beta_tag(ui, t, egui::pos2(shown.right() + 6.0, shown.center().y));
                } else if beta {
                    beta_tag(ui, t, egui::pos2(rect.left() + 68.0, y));
                }
                // Every page has a socket the cable can plug into.
                ui.painter().circle_stroke(
                    egui::pos2(rect.right() - 10.0, rect.center().y),
                    4.0,
                    Stroke::new(1.0, t.border),
                );
            } else {
                let text = if on { t.ink } else { t.muted };
                // The name and its tag, centred together.
                let tag = if beta { TAG_W + 4.0 } else { 0.0 };
                let shown = put(
                    ui,
                    egui::pos2(rect.center().x - tag / 2.0, rect.top() + 27.0),
                    Align2::CENTER_TOP,
                    txt(name, 12.0, weight, text),
                    rect.width() - 2.0 - tag,
                );
                if beta {
                    beta_tag(ui, t, egui::pos2(shown.right() + 4.0, shown.center().y));
                }
            }
            if r.clicked() && self.tab != *tab {
                self.go(*tab);
            }
            if !shut {
                r.on_hover_cursor(egui::CursorIcon::PointingHand);
            }
        }
        let ctx = ui.ctx().clone();
        // Moving by keyboard, the marker goes straight there.
        let still = !self.motion || focused;
        let glide = |id: &str, v: f32| {
            if still {
                v
            } else {
                spring(&ctx, egui::Id::unique(id), v, 0.4)
            }
        };
        let wire = Stroke::new(2.0, t.accent);
        let p = ui.painter();
        if rail {
            let target = lit.center().y;
            let y = glide("nav-y", target);
            let pull = ((y - target).abs() / 18.0).min(1.0) * 7.0;
            let socket = lit.right() - 10.0;
            let gutter = area.right() - 7.0;
            let start = egui::pos2(gutter, area.top() + 44.0);
            let end = egui::pos2(gutter, y - 7.0);
            // Straight: a loose rope here bowed over the sockets and never pulled tight again.
            let mut line = vec![start, end];
            let head = egui::pos2(socket + 13.0 + pull, y);
            // A short rounded bend from the rail's edge into the plug.
            for k in 1..=6 {
                let s = k as f32 / 6.0;
                line.push(
                    end + (egui::pos2(gutter, y) - end) * 2.0 * s * (1.0 - s)
                        + (head - end) * s * s,
                );
            }
            p.add(egui::Shape::line(line, wire));
            p.line_segment([head, head - vec2(7.0, 0.0)], Stroke::new(7.0, t.accent));
            p.line_segment(
                [head - vec2(7.0, 0.0), head - vec2(11.0, 0.0)],
                Stroke::new(3.0, t.border),
            );
            if pull < 0.5 {
                p.circle_filled(egui::pos2(socket, y), 3.0, t.accent);
            }
        } else {
            let target = lit.center().x;
            let x = glide("nav-x", target);
            let pull = ((x - target).abs() / 18.0).min(1.0) * 4.0;
            let base = area.bottom() - 1.5;
            let (start, end) = (egui::pos2(area.left(), base), egui::pos2(x, base));
            // Straight along the strip's foot: a loose rope here floated up over the page names.
            p.line_segment([start, end], wire);
            let tip = egui::pos2(x, base - 7.0 + pull);
            p.line_segment([egui::pos2(x, base), tip], Stroke::new(6.0, t.accent));
            p.line_segment([tip, tip - vec2(0.0, 3.0)], Stroke::new(3.0, t.border));
        }
    }

    /// The foot of the page: what will happen on the left, the main button (Stop while a job
    /// runs) on the right.
    pub(crate) fn command_bar(&mut self, ui: &mut egui::Ui, t: &Tokens, cmd: Cmd, pad: i8) {
        let shown = egui::Frame::new()
            .fill(t.bg)
            .inner_margin(egui::Margin::symmetric(pad, 12))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let busy = self.busy.load(Ordering::Relaxed);
                    if busy {
                        let stopping = self.cancel.stopped();
                        let label = if stopping {
                            tr("Stopping…")
                        } else {
                            tr("Stop")
                        };
                        if quiet(ui, t, label, !stopping && self.job != Job::Delete).clicked() {
                            // A stray click must not end a long job: ask first.
                            self.confirm_close = true;
                            self.stop_only = true;
                        }
                        // Only copying to or from a phone waits between batches.
                        if matches!(self.job, Job::Backup | Job::Restore) && !stopping {
                            let label = if self.paused_at.is_some() {
                                tr("Resume")
                            } else {
                                tr("Pause")
                            };
                            if quiet(ui, t, label, true).clicked() {
                                self.pause_or_resume();
                            }
                        }
                    } else if primary(ui, t, cmd.label, cmd.enabled && !self.running())
                        || (self.press_main && cmd.enabled && !self.running())
                    {
                        match (cmd.open, cmd.plan) {
                            (Some(path), _) => {
                                let _ = phone::start_alone(phone::explorer().arg(path));
                            }
                            (_, plan) if self.tab == Tab::Transfer => self.transfer(plan),
                            (_, Some((plan, check))) => self.restore(plan, check),
                            _ => self.start(),
                        }
                    }
                    // A finished or stopped job must not be the end of the road.
                    if cmd.again && !busy {
                        ui.add_space(4.0);
                        if link(ui, t, tr("Start again")) {
                            if self.tab == Tab::Backup {
                                self.result = None;
                                self.phones_failed.clear();
                            } else {
                                self.restore_msg = None;
                                self.preview = None;
                            }
                        }
                    }
                    ui.add_space(4.0);
                    ui.with_layout(Layout::top_down(Align::Min), |ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        // Level with the button's centre, with or without a note.
                        ui.add_space(if cmd.note.is_empty() { 13.0 } else { 5.0 });
                        // One line each while a job runs: its words change with every file, and
                        // the bar must not jump as they do.
                        let line = |text: RichText| {
                            let label = egui::Label::new(text);
                            if busy { label.truncate() } else { label.wrap() }
                        };
                        ui.add(line(txt(&translate(&cmd.title), 13.0, 600.0, t.ink)));
                        if !cmd.note.is_empty() {
                            ui.add(line(txt(&translate(&cmd.note), 12.0, 400.0, t.muted)));
                        }
                    });
                });
            });
        ui.painter().hline(
            shown.response.rect.x_range(),
            shown.response.rect.top(),
            Stroke::new(1.0, t.line),
        );
        // The page saves room for this height; one more frame settles a change.
        let h = shown.response.rect.height();
        if (h - self.bar_h).abs() > 0.5 {
            self.bar_h = h;
            ui.ctx().request_repaint();
        }
    }
}

/// The Linux app is a test version: it passes the same tests, but has run on few real computers
/// and phones so far. Decided here alone, when the app is built.
pub(crate) const TEST_VERSION: bool = cfg!(target_os = "linux");

/// The app's name as screen readers say it, and the tag shown under it, for a test version or
/// not.
pub(crate) fn app_name(test_version: bool) -> (&'static str, Option<&'static str>) {
    if test_version {
        (tr("Phone Backup, test version"), Some(tr("Test version")))
    } else {
        ("Phone Backup", None)
    }
}

/// The "Test version" tag, drawn as the "Beta" tag is, its left edge at `left` and centred on
/// its height. Returns where it was drawn.
fn test_version_tag(ui: &egui::Ui, t: &Tokens, left: egui::Pos2, tag: &str) -> Rect {
    let text = put(
        ui,
        egui::pos2(left.x + 5.0, left.y),
        Align2::LEFT_CENTER,
        txt(tag, 10.0, 600.0, t.accent),
        f32::INFINITY,
    );
    let rect = Rect::from_min_max(
        egui::pos2(left.x, left.y - 7.5),
        egui::pos2(text.right() + 5.0, left.y + 7.5),
    );
    ui.painter().rect_stroke(
        rect,
        4,
        Stroke::new(1.0, t.accent),
        egui::StrokeKind::Inside,
    );
    rect
}

/// Width of the "Beta" tag in the page list.
const TAG_W: f32 = 30.0;

/// The small "Beta" tag, its left edge at `left` and centred on its height.
fn beta_tag(ui: &egui::Ui, t: &Tokens, left: egui::Pos2) {
    let rect = Rect::from_min_size(egui::pos2(left.x, left.y - 7.5), vec2(TAG_W, 15.0));
    ui.painter().rect_stroke(
        rect,
        4,
        Stroke::new(1.0, t.accent),
        egui::StrokeKind::Inside,
    );
    put(
        ui,
        rect.center(),
        Align2::CENTER_CENTER,
        txt(tr("Beta"), 10.0, 600.0, t.accent),
        TAG_W,
    );
}

/// What beta means, with the way to report a problem, under a beta page's heading.
fn beta_line(ui: &mut egui::Ui, t: &Tokens) {
    ui.add_space(2.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        ui.label(txt(tr(BETA_LINE), 12.0, 400.0, t.muted));
        ui.hyperlink_to(txt(tr("Report a problem"), 12.0, 400.0, t.accent), BUG_FORM);
    });
}

/// Help, Settings and the pages opened from Settings: they hold no result of their own.
pub(crate) fn side_page(tab: Tab) -> bool {
    matches!(tab, Tab::Help | Tab::Settings) || settings_page(tab)
}

/// The pages to read that open from Settings and lead back to it.
pub(crate) fn settings_page(tab: Tab) -> bool {
    matches!(tab, Tab::Privacy | Tab::License | Tab::Never | Tab::Keys)
}

/// Whether page `to` may open from page `from` while a job runs on `job_page`: only Help,
/// Settings (read-only) and its pages open, and lead back to the job's page with its Stop.
fn open_while_running(from: Tab, to: Tab, job_page: Tab) -> bool {
    to == from || side_page(to) || to == job_page
}

/// Whether the bar's item for `to` opens while a job runs, from page `from`; `job_page` is the
/// job's page as last left for Help or Settings.
fn nav_open(from: Tab, to: Tab, job_page: Tab) -> bool {
    let job_page = if side_page(from) { job_page } else { from };
    open_while_running(from, to, job_page)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_and_the_jobs_own_page_can_be_clicked_while_a_job_runs() {
        // On the backup page while it backs up: the bar's Settings opens, Restore does not.
        assert!(nav_open(Tab::Backup, Tab::Settings, Tab::Restore));
        assert!(!nav_open(Tab::Backup, Tab::Restore, Tab::Restore));
        // In Settings, the bar leads back to the job's page only.
        assert!(nav_open(Tab::Settings, Tab::Backup, Tab::Backup));
        assert!(!nav_open(Tab::Settings, Tab::Tools, Tab::Backup));
    }

    #[test]
    fn only_help_and_settings_open_while_a_job_runs_and_lead_back_to_its_page() {
        let open = |from, to| open_while_running(from, to, Tab::Backup);

        assert!(open(Tab::Backup, Tab::Help) && open(Tab::Backup, Tab::Settings));
        assert!(open(Tab::Help, Tab::Backup) && open(Tab::Settings, Tab::Backup));
        // Settings links to Help, and Help leads back to it.
        assert!(open(Tab::Settings, Tab::Help) && open(Tab::Help, Tab::Settings));
        assert!(!open(Tab::Backup, Tab::Tools) && !open(Tab::Settings, Tab::Restore));
    }

    #[test]
    fn only_the_linux_app_is_a_test_version() {
        let (said, tag) = app_name(TEST_VERSION);
        #[cfg(target_os = "linux")]
        {
            assert_eq!(said, "Phone Backup, test version");
            assert_eq!(tag, Some("Test version"));
        }
        #[cfg(windows)]
        {
            assert_eq!(said, "Phone Backup");
            assert_eq!(tag, None);
        }
    }

    #[test]
    fn transfer_and_tools_are_the_beta_pages() {
        let beta = |tab| BETA_PAGES.contains(&tab);

        assert!(beta(Tab::Transfer) && beta(Tab::Tools));
        assert!(!beta(Tab::Backup) && !beta(Tab::Restore) && !beta(Tab::Settings));
        let form = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(".github/ISSUE_TEMPLATE")
            .join(BUG_FORM.rsplit('=').next().unwrap());
        assert!(form.is_file(), "{}", form.display());
    }

    #[test]
    fn a_restore_result_stays_after_a_visit_to_settings_and_never_shows_on_transfer() {
        let mut app = App::with(
            egui::Context::default(),
            crate::prefs::Prefs::from_kv(|_| None, std::env::temp_dir()),
        );
        app.tab = Tab::Restore;
        app.restore_msg = Some(Ok(("Restored".into(), 0)));

        app.go(Tab::Settings);
        app.go(Tab::Privacy);
        app.go(Tab::Settings);
        app.go(Tab::Help);
        app.go(Tab::Restore);
        assert!(app.restore_msg.is_some());

        app.go(Tab::Settings);
        app.go(Tab::Transfer);
        assert!(app.restore_msg.is_none());
    }

    #[test]
    fn a_running_job_lets_settings_open_then_leads_back_to_its_page() {
        let mut app = App::with(
            egui::Context::default(),
            crate::prefs::Prefs::from_kv(|_| None, std::env::temp_dir()),
        );
        app.tab = Tab::Restore;
        app.busy.store(true, Ordering::Relaxed);

        app.go(Tab::Settings);
        assert!(app.tab == Tab::Settings);
        app.go(Tab::Backup);
        assert!(app.tab == Tab::Settings, "only the job's own page");
        app.go(Tab::Restore);
        assert!(app.tab == Tab::Restore);
    }
}
