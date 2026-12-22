//! A photo shown whole in the window, with the ones before and after it. A photo a password
//! protects is opened in memory only, so looking at it never leaves an unprotected copy behind.

use super::picker::{AFTER, BEFORE, round_button};
use super::thumbs::large;
use crate::*;

/// A photo made ready to show: its place in the list, and its picture if it can be drawn.
type Made = (usize, Option<egui::ColorImage>);

/// What the user asked for on the viewer.
pub(crate) enum ViewerAct {
    /// Back to the page the photo was opened from.
    Close,
    /// Save an opened copy of this protected file where the user says.
    Save(PathBuf),
}

pub(crate) struct Viewer {
    photos: Vec<PathBuf>,
    at: usize,
    /// None while the picture is being opened; Some(None) when it cannot be drawn.
    picture: Option<Option<egui::TextureHandle>>,
    /// The place of the photo wanted now: a worker opening an older one gives up.
    wanted: Arc<AtomicUsize>,
    tx: mpsc::Sender<Made>,
    rx: mpsc::Receiver<Made>,
    /// What the last Save or Show in folder came to.
    pub(crate) said: Option<Result<String, String>>,
}

impl Viewer {
    /// Opens the photo at place `at` of `photos`.
    pub(crate) fn open(ctx: &egui::Context, photos: Vec<PathBuf>, at: usize) -> Self {
        let (tx, rx) = mpsc::channel();
        let mut v = Viewer {
            at: at.min(photos.len().saturating_sub(1)),
            photos,
            picture: None,
            wanted: Arc::new(AtomicUsize::new(0)),
            tx,
            rx,
            said: None,
        };
        v.read(ctx);
        v
    }

    /// The photo shown.
    pub(crate) fn shown(&self) -> Option<&PathBuf> {
        self.photos.get(self.at)
    }

    /// Opens the picture shown now, off the window's thread.
    fn read(&mut self, ctx: &egui::Context) {
        (self.picture, self.said) = (None, None);
        let Some(path) = self.shown().cloned() else {
            return;
        };
        let (at, tx, ctx) = (self.at, self.tx.clone(), ctx.clone());
        self.wanted.store(at, Ordering::Relaxed);
        let wanted = self.wanted.clone();
        thread::spawn(move || {
            // An arrow held down passes many photos: only the one it stops on is opened.
            if wanted.load(Ordering::Relaxed) == at {
                let image = crate::jobs::caught(|| large(&path)).ok().flatten();
                let _ = tx.send((at, image));
                ctx.request_repaint();
            }
        });
    }

    fn step(&mut self, ctx: &egui::Context, forward: bool) {
        let to = if forward {
            self.at + 1
        } else {
            self.at.wrapping_sub(1)
        };
        if to < self.photos.len() {
            self.at = to;
            self.read(ctx);
        }
    }

    /// The photo as large as the room allows, its name, and arrows at its sides.
    pub(crate) fn ui(&mut self, ui: &mut egui::Ui, t: &Tokens) -> Option<ViewerAct> {
        while let Ok((at, image)) = self.rx.try_recv() {
            if at == self.at && self.picture.is_none() {
                self.picture = Some(image.map(|image| {
                    ui.ctx()
                        .load_texture("viewer", image, egui::TextureOptions::LINEAR)
                }));
            }
        }
        let path = self.shown()?.clone();
        // Where another program can open it; None for a protected one.
        let openable = store::openable(&path);
        let mut act = None;
        ui.horizontal(|ui| {
            if quiet(ui, t, tr("Back"), true).clicked() {
                act = Some(ViewerAct::Close);
            }
            match &openable {
                Some(at) => {
                    if quiet(ui, t, tr("Show in folder"), true).clicked() {
                        self.said = show_in_folder(at)
                            .err()
                            .map(|e| Err(tf!("The folder could not be opened: {}", e)));
                    }
                }
                None => {
                    if quiet(ui, t, tr("Save an unprotected copy…"), true).clicked() {
                        act = Some(ViewerAct::Save(path.clone()));
                    }
                }
            }
            let name = store::plain_path(&path)
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            let of = tf!("{} of {}", count(self.at + 1), count(self.photos.len()));
            ui.add(egui::Label::new(txt(&format!("{name}, {of}"), 13.0, 400.0, t.ink)).truncate());
        });
        match &self.said {
            Some(Ok(m)) => {
                ui.add(egui::Label::new(txt(&translate(m), 13.0, 400.0, t.accent)).wrap())
            }
            Some(Err(e)) => {
                ui.add(egui::Label::new(txt(&translate(e), 13.0, 400.0, t.error)).wrap())
            }
            None if openable.is_none() => ui.add(
                egui::Label::new(txt(
                    tr("Opened with the backup's password, only here. No copy is written."),
                    12.0,
                    400.0,
                    t.muted,
                ))
                .wrap(),
            ),
            None => ui.allocate_response(vec2(0.0, 0.0), egui::Sense::hover()),
        };
        let room = ui.available_rect_before_wrap();
        ui.allocate_rect(room, egui::Sense::hover());
        // Room on each side for the arrows.
        let frame = room.shrink2(vec2(56.0, 0.0));
        let words = |words: &str| {
            ui.painter().text(
                frame.center(),
                Align2::CENTER_CENTER,
                words,
                FontId::proportional(14.0),
                t.muted,
            );
        };
        match &self.picture {
            None => words(tr("Opening the picture…")),
            Some(None) => words(tr("This picture cannot be shown here.")),
            Some(Some(texture)) => {
                let whole = texture.size_vec2();
                let fit = (frame.width() / whole.x)
                    .min(frame.height() / whole.y)
                    .min(1.0);
                let at = Rect::from_center_size(frame.center(), whole * fit);
                egui::Image::new(texture).corner_radius(6).paint_at(ui, at);
            }
        }
        let id = ui.scope_id().with("viewer steps");
        let y = room.center().y;
        for (forward, key, x, glyph, hint) in [
            (
                false,
                egui::Key::ArrowLeft,
                room.left() + 24.0,
                BEFORE,
                tr("The photo before"),
            ),
            (
                true,
                egui::Key::ArrowRight,
                room.right() - 24.0,
                AFTER,
                tr("The photo after"),
            ),
        ] {
            let more = if forward {
                self.at + 1 < self.photos.len()
            } else {
                self.at > 0
            };
            if !more {
                continue;
            }
            let pressed = ui
                .ctx()
                .input_mut(|i| i.consume_key(egui::Modifiers::NONE, key));
            let place = (egui::pos2(x, y), 20.0);
            if round_button(ui, t, id.with(forward), place, glyph, hint).clicked() || pressed {
                self.step(ui.ctx(), forward);
            }
        }
        if ui
            .ctx()
            .input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            act = Some(ViewerAct::Close);
        }
        act
    }
}

/// Opens the folder of `path` in Explorer with the file selected, without opening the file.
#[cfg(not(target_os = "linux"))]
pub(super) fn show_in_folder(path: &Path) -> std::io::Result<()> {
    let mut explorer = phone::explorer();
    // Explorer reads this argument itself and does not accept it quoted as a whole.
    #[cfg(windows)]
    std::os::windows::process::CommandExt::raw_arg(
        &mut explorer,
        format!("/select,\"{}\"", path.display()),
    );
    #[cfg(not(windows))]
    let _ = path;
    phone::start_alone(&mut explorer)
}

/// Opens the folder of `path` in the file manager with the file selected, without opening the
/// file: the desktop's standard request (`org.freedesktop.FileManager1.ShowItems`), which Files,
/// Dolphin, Nemo, Caja and Thunar answer. A desktop with no such file manager gets the folder
/// alone, through xdg-open.
#[cfg(target_os = "linux")]
pub(super) fn show_in_folder(path: &Path) -> std::io::Result<()> {
    let shown = std::process::Command::new("/usr/bin/dbus-send")
        .args(["--session", "--print-reply", "--reply-timeout=5000"])
        .arg("--dest=org.freedesktop.FileManager1")
        .args([
            "/org/freedesktop/FileManager1",
            "org.freedesktop.FileManager1.ShowItems",
        ])
        .arg(format!(
            "array:string:{}",
            phone_backup::disk::file_url(path)
        ))
        .arg("string:")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if shown {
        return Ok(());
    }
    let folder = path.parent().unwrap_or(path);
    phone::start_alone(phone::explorer().arg(folder))
}
