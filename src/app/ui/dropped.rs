//! A backup folder dropped on the window opens on the Restore page, as if found there.

use super::backup_tab::Phase;
use crate::*;

impl App {
    /// Opens the folder dropped on the window in this frame, and says so while one hangs over it.
    pub(crate) fn dropped_folder(&mut self, ctx: &egui::Context, t: &Tokens) {
        // The Phone page copies what is dropped on it to the phone.
        if self.tab == Tab::Phone
            || self.running()
            || self.intro.is_some()
            || self.dialog_open()
            || self.restore_phase() != Phase::Idle
        {
            return;
        }
        let (over, dropped) = ctx.input(|i| {
            (
                !i.raw.hovered_files.is_empty(),
                i.raw.dropped_files.first().map(|f| f.path().to_path_buf()),
            )
        });
        if over {
            drop_here(ctx, t);
        }
        if let Some(path) = dropped {
            self.open_dropped(path);
        }
    }

    /// Looks for backups in `path`, or in the folder around it when it is a file: the drive may
    /// be slow, so off the window's thread.
    fn open_dropped(&mut self, path: PathBuf) {
        self.later(
            move || match path.is_dir() {
                true => path,
                false => path.parent().unwrap_or(&path).to_path_buf(),
            },
            |app, folder| {
                let Ok(folder) = folder else { return };
                if app.running() {
                    return;
                }
                if !matches!(app.tab, Tab::Restore | Tab::Tools) {
                    app.go(Tab::Restore);
                }
                app.look_in(&folder);
            },
        );
    }
}

/// Over the page while something is about to be dropped.
fn drop_here(ctx: &egui::Context, t: &Tokens) {
    let layer = egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("drop-here"));
    let p = ctx.layer_painter(layer);
    let page = ctx.content_rect();
    p.rect_filled(page, 0, t.bg.gamma_multiply(0.85));
    p.rect_stroke(
        page.shrink(16.0),
        RADIUS,
        Stroke::new(2.0, t.accent),
        StrokeKind::Inside,
    );
    p.text(
        page.center(),
        Align2::CENTER_CENTER,
        tr("Drop a backup folder to open it"),
        semibold(20.0),
        t.ink,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lets the work off the window's thread end, and shows its news to the window.
    fn settle(app: &mut App, done: impl Fn(&App) -> bool) {
        let end = Instant::now() + Duration::from_secs(20);
        while !done(app) && Instant::now() < end {
            if let Ok(ev) = app.rx.recv_timeout(Duration::from_millis(50)) {
                app.on_event(ev);
            }
        }
        assert!(done(app));
    }

    #[test]
    fn a_dropped_folder_opens_on_restore_and_a_file_in_it_does_the_same() {
        let dir = env::temp_dir().join(format!("phone-backup-dropped-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("note.txt"), "x").unwrap();
        for dropped in [dir.clone(), dir.join("note.txt")] {
            let mut app = App::with(
                egui::Context::default(),
                crate::prefs::Prefs::from_kv(|_| None, env::temp_dir()),
            );
            app.open_dropped(dropped);
            settle(&mut app, |app| app.scanned == dir && !app.scanning);
            assert!(app.tab == Tab::Restore);
        }
        fs::remove_dir_all(&dir).unwrap();
    }
}
