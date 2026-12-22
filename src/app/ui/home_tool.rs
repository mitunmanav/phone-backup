//! The Home screen tool on the Tools page: a backup's saved home screen page by page, the steps
//! to put it back, and the buttons that check the connected phone, arrange it by touch, or put
//! it back as it was.

use crate::*;
use phone_backup::home_screen::{self as hs, Layout, Step};

/// A backup's home screen as the tool shows it.
pub(crate) struct HomeView {
    pub(crate) folder: PathBuf,
    layout: Layout,
    /// One picture per page, and its texture once drawn.
    pngs: Vec<Vec<u8>>,
    textures: Vec<Option<egui::TextureHandle>>,
    page: usize,
    /// The connected phone's home screen, read by Check the phone.
    phone: Option<Layout>,
    /// The phone's home screen before "Arrange it for me" moved anything.
    before: Option<Layout>,
    /// What the arranging left to do by hand.
    left: Vec<String>,
    /// Arrange was pressed once: the confirm shows.
    asking: bool,
}

impl HomeView {
    pub(crate) fn new(folder: PathBuf, shown: tools::HomeShown) -> Self {
        let pages = shown.pictures.len();
        HomeView {
            folder,
            layout: shown.layout,
            pngs: shown.pictures.into_iter().map(|p| p.png).collect(),
            textures: vec![None; pages],
            page: 0,
            phone: None,
            before: None,
            left: Vec::new(),
            asking: false,
        }
    }

    pub(crate) fn phone_read(&mut self, phone: Layout) {
        self.phone = Some(phone);
    }

    pub(crate) fn arranged(&mut self, before: Layout, left: Vec<String>) {
        // The first arranging's "before" is the one to go back to.
        if self.before.is_none() {
            self.before = Some(before);
        }
        self.left = left;
    }

    /// The guide, fitted to the phone when it was read, else to the saved grid.
    fn steps(&self) -> Vec<Step> {
        let (grid, dock) = match &self.phone {
            Some(p) => (p.grid_or_least(), p.dock),
            None => (self.layout.grid_or_least(), self.layout.dock),
        };
        let fitted = hs::fit(&self.layout, grid, dock, &|_| true);
        hs::guide(&fitted, self.phone.as_ref())
    }
}

impl App {
    /// The tool's body under the backup chooser: the pictures and the steps.
    pub(crate) fn home_body(&mut self, ui: &mut egui::Ui, t: &Tokens, folder: Option<&Path>) {
        let Some(view) = self
            .home_view
            .as_mut()
            .filter(|v| Some(v.folder.as_path()) == folder)
        else {
            return;
        };
        ui.add(
            egui::Label::new(txt(
                &tf!(
                    "{} on {}",
                    view.layout.summary(),
                    view.layout.home_app_name()
                ),
                13.0,
                600.0,
                t.ink,
            ))
            .wrap(),
        );
        ui.add_space(8.0);
        let pages = view.pngs.len();
        if pages > 0 {
            view.page = view.page.min(pages - 1);
            ui.horizontal(|ui| {
                if quiet(ui, t, "\u{E76B}", view.page > 0)
                    .on_hover_text(tr("Page before"))
                    .clicked()
                {
                    view.page -= 1;
                }
                ui.label(txt(
                    &tf!("Page {} of {}", view.page + 1, pages),
                    12.0,
                    400.0,
                    t.muted,
                ));
                if quiet(ui, t, "\u{E76C}", view.page + 1 < pages)
                    .on_hover_text(tr("Next page"))
                    .clicked()
                {
                    view.page += 1;
                }
            });
            let page = view.page;
            if view.textures[page].is_none() {
                view.textures[page] = image::load_from_memory(&view.pngs[page]).ok().map(|img| {
                    let rgba = img.to_rgba8();
                    let size = [rgba.width() as usize, rgba.height() as usize];
                    ui.ctx().load_texture(
                        format!("home-screen-{page}"),
                        egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw()),
                        egui::TextureOptions::LINEAR,
                    )
                });
            }
            if let Some(tex) = &view.textures[page] {
                let w = ui.available_width().min(320.0);
                let size = tex.size_vec2();
                ui.add(egui::Image::new(tex).fit_to_exact_size(vec2(w, w * size.y / size.x)));
            }
        }
        ui.add_space(10.0);
        let steps = view.steps();
        let (done, of) = hs::progress(&steps);
        if view.phone.is_some() {
            ui.add(
                egui::Label::new(txt(
                    &tf!("{} of {} already in place on the phone.", done, of),
                    13.0,
                    600.0,
                    t.accent,
                ))
                .wrap(),
            );
        }
        let mut group = String::new();
        for step in &steps {
            if step.group != group {
                group = step.group.clone();
                ui.add_space(6.0);
                ui.label(txt(&translate(&group), 13.0, 600.0, t.ink));
            }
            ui.horizontal_top(|ui| {
                let mark = match step.done {
                    Some(true) => "\u{E73E}",
                    _ => "",
                };
                let (r, _) = ui.allocate_exact_size(vec2(18.0, 16.0), egui::Sense::hover());
                if !mark.is_empty() {
                    icon(ui, r.center(), mark, 12.0, t.accent);
                }
                ui.add(egui::Label::new(txt(&translate(&step.text), 12.0, 400.0, t.ink)).wrap());
            });
        }
        if !view.left.is_empty() {
            ui.add_space(8.0);
            ui.label(txt(tr("Left for you to do"), 13.0, 600.0, t.ink));
            for line in &view.left {
                ui.add(egui::Label::new(txt(&translate(line), 12.0, 400.0, t.ink)).wrap());
            }
        }
        if view.asking {
            ui.add_space(10.0);
            ui.add(
                egui::Label::new(txt(
                    tr("The app will move icons on the phone's home screen by touch, one at a time, and check each one. Keep the phone unlocked on the table and do not touch it until it ends; press Stop here at any time. Nothing is removed or uninstalled: an icon in the way goes to a page at the end. Widgets are left for you to add."),
                    12.0,
                    400.0,
                    t.ink,
                ))
                .wrap(),
            );
        }
    }

    /// The tool's buttons.
    pub(crate) fn home_buttons(
        &mut self,
        ui: &mut egui::Ui,
        t: &Tokens,
        folder: Option<PathBuf>,
        can: bool,
        phone_ready: Option<String>,
    ) {
        let shown = self
            .home_view
            .as_ref()
            .is_some_and(|v| Some(&v.folder) == folder.as_ref());
        if !shown {
            if primary(ui, t, tr("Show"), can)
                && let Some(f) = folder
                && !self.ask_password(&f, false)
            {
                self.run_tool("home", move |say| {
                    say(tr("Reading the home screen in the backup…").into());
                    tools::Done::HomeShown(home_shown(&f))
                });
            }
            return;
        }
        let Some((layout, before, asking)) = self
            .home_view
            .as_ref()
            .map(|v| (v.layout.clone(), v.before.clone(), v.asking))
        else {
            return;
        };
        let set_asking = |app: &mut App, on: bool| {
            if let Some(v) = app.home_view.as_mut() {
                v.asking = on;
            }
        };
        if asking {
            if primary(ui, t, tr("Start arranging"), can && phone_ready.is_some())
                && let Some(serial) = phone_ready.clone()
            {
                set_asking(self, false);
                self.run_tool("home", move |say| {
                    let device = phone::AdbDevice::new(serial.as_str());
                    tools::Done::HomeArranged(
                        hs::arrange(&device, &layout, &|s| say(s.into()), &job::stopped)
                            .map(Box::new)
                            .map_err(Box::new),
                    )
                });
            }
            if quiet(ui, t, tr("Cancel"), true).clicked() {
                set_asking(self, false);
            }
            return;
        }
        if primary(
            ui,
            t,
            tr("Arrange it for me (beta)"),
            can && phone_ready.is_some(),
        ) {
            set_asking(self, true);
        }
        if quiet(ui, t, tr("Check the phone"), can && phone_ready.is_some()).clicked()
            && let Some(serial) = phone_ready.clone()
        {
            self.run_tool("home", move |say| {
                say(tr("Reading the phone's home screen…").into());
                let device = phone::AdbDevice::new(serial.as_str());
                tools::Done::HomePhone(match hs::read_home_screen(&device) {
                    Ok(hs::Read::Saved(l)) => Ok(l),
                    Ok(read) => Err(read.line()),
                    Err(e) => Err(e),
                })
            });
        }
        if let Some(before) = before
            && quiet(
                ui,
                t,
                tr("Put it back as it was"),
                can && phone_ready.is_some(),
            )
            .clicked()
            && let Some(serial) = phone_ready.clone()
        {
            self.run_tool("home", move |say| {
                let device = phone::AdbDevice::new(serial.as_str());
                tools::Done::HomeArranged(
                    hs::arrange(&device, &before, &|s| say(s.into()), &job::stopped)
                        .map(Box::new)
                        .map_err(Box::new),
                )
            });
        }
        if quiet(ui, t, tr("Save pictures…"), can).clicked() {
            self.choose_path(
                || rfd::FileDialog::new().pick_folder(),
                move |app, dir| {
                    let into = dir.join("Home screen");
                    app.run_tool("home", move |_| {
                        tools::Done::Text(hs::save_pictures(&layout, &into).map_err(Into::into))
                    });
                },
            );
        }
    }

    /// A Home screen job's news.
    pub(crate) fn on_home(&mut self, done: tools::Done) {
        match done {
            tools::Done::HomeShown(Ok(shown)) => {
                if let Some(folder) = self.chosen.clone() {
                    self.home_view = Some(HomeView::new(folder, shown));
                }
            }
            tools::Done::HomeShown(Err(e)) | tools::Done::HomePhone(Err(e)) => {
                self.tool_msg = Some(("home", Err(e)));
            }
            tools::Done::HomePhone(Ok(l)) => {
                if let Some(v) = self.home_view.as_mut() {
                    v.phone_read(l);
                }
            }
            tools::Done::HomeArranged(Ok(done)) => {
                let said = tf!(
                    "Arranged: {} in place.{}",
                    files_or_icons(done.placed),
                    if done.left.is_empty() {
                        String::new()
                    } else {
                        tr(" The rest is listed below for you to do.").into()
                    }
                );
                if let Some(v) = self.home_view.as_mut() {
                    v.arranged(done.before, done.left);
                    v.phone = None;
                }
                self.tool_msg = Some(("home", Ok(said)));
            }
            tools::Done::HomeArranged(Err(stopped)) => {
                let stopped = *stopped;
                if let Some(v) = self.home_view.as_mut()
                    && !stopped.done.before.items.is_empty()
                {
                    v.arranged(stopped.done.before.clone(), stopped.done.left.clone());
                }
                self.tool_msg = Some(("home", Err(stopped.why)));
            }
            _ => {}
        }
    }
}

/// "1 icon", "12 icons".
fn files_or_icons(n: usize) -> String {
    match n {
        1 => tr("1 icon").into(),
        n => tf!("{} icons", n),
    }
}

/// The saved home screen of the backup at `folder`, with its pictures.
fn home_shown(folder: &Path) -> Result<tools::HomeShown, String> {
    let layout = hs::saved(folder).filter(|l| !l.items.is_empty()).ok_or_else(|| {
        tr("This backup holds no home screen layout. Back up the phone again with apps ticked: phones whose home screen app shares its layout (Pixel, Nothing, Motorola and others) save it.")
            .to_string()
    })?;
    let pictures = hs::pictures(&layout)?;
    Ok(tools::HomeShown { layout, pictures })
}

#[cfg(test)]
mod tests {
    use super::*;
    use phone_backup::home_screen::{Grid, Item, Kind, Place};

    fn app() -> App {
        App::with(
            egui::Context::default(),
            crate::prefs::Prefs::from_kv(|_| None, std::env::temp_dir()),
        )
    }

    fn layout(page_x: u32) -> Layout {
        Layout {
            home_app: "com.android.launcher3".into(),
            grid: Some(Grid {
                columns: 4,
                rows: 5,
            }),
            dock: Some(4),
            items: vec![Item {
                id: 1,
                kind: Kind::App,
                place: Place::Page {
                    page: 0,
                    x: page_x,
                    y: 0,
                },
                package: Some("com.example.maps".into()),
                activity: None,
                title: "Maps".into(),
                width: 1,
                height: 1,
                work: false,
            }],
            own_backups: Vec::new(),
        }
    }

    fn shown(app: &mut App) {
        app.chosen = Some(PathBuf::from("Pixel_1"));
        let layout = layout(0);
        let pictures = hs::pictures(&layout).unwrap();
        app.on_home(tools::Done::HomeShown(Ok(tools::HomeShown {
            layout,
            pictures,
        })));
    }

    #[test]
    fn a_shown_backup_gets_its_pictures_and_steps() {
        let mut app = app();

        shown(&mut app);

        let view = app.home_view.as_ref().unwrap();
        assert_eq!(view.folder, PathBuf::from("Pixel_1"));
        assert_eq!(view.pngs.len(), 1);
        assert_eq!(view.steps()[0].text, "Maps: row 1, column 1.");
    }

    #[test]
    fn the_phone_read_ticks_the_steps_already_done() {
        let mut app = app();
        shown(&mut app);

        app.on_home(tools::Done::HomePhone(Ok(layout(0))));

        let steps = app.home_view.as_ref().unwrap().steps();
        assert_eq!(hs::progress(&steps), (1, 1));
    }

    #[test]
    fn the_layout_before_the_first_arranging_is_the_one_kept() {
        let mut app = app();
        shown(&mut app);
        let done = |x| {
            tools::Done::HomeArranged(Ok(Box::new(hs::Arranged {
                placed: 1,
                left: vec!["Clock widget: add it from the phone's widget list.".into()],
                before: layout(x),
            })))
        };

        app.on_home(done(2));
        app.on_home(done(3));

        let view = app.home_view.as_ref().unwrap();
        assert_eq!(view.before, Some(layout(2)));
        assert_eq!(view.left.len(), 1);
        assert!(
            matches!(&app.tool_msg, Some(("home", Ok(m))) if m.starts_with("Arranged: 1 icon in place."))
        );
    }

    #[test]
    fn a_stop_says_why_and_still_keeps_the_layout_found() {
        let mut app = app();
        shown(&mut app);

        app.on_home(tools::Done::HomeArranged(Err(Box::new(hs::Stopped {
            why: "Stopped.".into(),
            done: Box::new(hs::Arranged {
                placed: 0,
                left: Vec::new(),
                before: layout(1),
            }),
        }))));

        assert_eq!(app.home_view.as_ref().unwrap().before, Some(layout(1)));
        assert!(matches!(&app.tool_msg, Some(("home", Err(m))) if m == "Stopped."));
    }
}
