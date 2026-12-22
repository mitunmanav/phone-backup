//! The Phone page's Space tab: what fills the phone, its biggest files and folders, folders with
//! nothing in them and the caches apps leave, each chosen by the user before anything goes.

use super::phone_page::PhoneTab;
use crate::*;
use phone_backup::backup::PhoneFile;
use phone_backup::manage::{self, Cache, Filled};

/// How many of the biggest files and folders are listed.
const MOST: usize = 100;

/// What the list below the bar holds.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub(crate) enum List {
    #[default]
    Files,
    Folders,
    Empty,
    Caches,
}

/// Everything the tab shows of one state of the phone, worked out once.
struct Shown {
    root: String,
    changes: u64,
    filled: Filled,
    files: Vec<(PhoneFile, String)>,
    folders: Vec<(String, usize, u64)>,
    empty: Vec<String>,
    caches: Vec<Cache>,
}

/// The Space tab's state.
#[derive(Default)]
pub(crate) struct SpaceTab {
    pub(crate) list: List,
    /// The storage shown: "" for the phone's own.
    root: String,
    shown: Option<Shown>,
    pub(super) chosen: BTreeSet<String>,
}

/// The colors of the shares, in the order they are named. Each share is also in words.
const COLORS: [(&str, Color32); 7] = [
    (msg!("Photos"), Color32::from_rgb(0x2F, 0x7F, 0xD1)),
    (msg!("Videos"), Color32::from_rgb(0xE0, 0x8A, 0x2B)),
    (msg!("Music"), Color32::from_rgb(0xC9, 0x5B, 0x9A)),
    (msg!("Documents"), Color32::from_rgb(0x2E, 0x9E, 0x86)),
    (msg!("Other files"), Color32::from_rgb(0x8E, 0x6B, 0xD0)),
    (
        msg!("Apps and their data"),
        Color32::from_rgb(0xC2, 0xA5, 0x2E),
    ),
    (
        msg!("The system and the rest"),
        Color32::from_rgb(0x7A, 0x84, 0x8F),
    ),
];

fn color_of(share: &str) -> Color32 {
    COLORS
        .iter()
        .find(|(name, _)| *name == share)
        .map_or(Color32::GRAY, |(_, c)| *c)
}

/// `path` as shown: without the storage it starts with, which the tab already names.
fn below<'a>(path: &'a str, root: &str) -> &'a str {
    path.strip_prefix(root)
        .map_or(path, |p| p.trim_start_matches('/'))
}

/// One line of the list: what it stands for on the phone, its words and what goes at its end.
struct Line {
    path: String,
    label: String,
    end: String,
}

impl App {
    /// The Space tab.
    pub(super) fn phone_space(&mut self, ui: &mut egui::Ui, t: &Tokens, busy: bool) {
        let roots: Vec<String> = match self.manage.tree().as_ref() {
            Some(tree) => tree.roots().to_vec(),
            None => return,
        };
        let can = !busy && !self.running();
        if !roots.contains(&self.manage.space.root) {
            self.manage.space.root = roots.first().cloned().unwrap_or_default();
        }
        ui.horizontal_wrapped(|ui| {
            if quiet(ui, t, tr("Refresh"), can).clicked() {
                self.read_phone();
            }
            for (i, root) in roots.iter().enumerate().filter(|_| roots.len() > 1) {
                let name = match i {
                    0 => tr("Phone").to_string(),
                    i => tf!("SD card {}", i),
                };
                let on = self.manage.space.root == *root;
                if ui.selectable_label(on, name).clicked() {
                    self.manage.space.root = root.clone();
                    self.manage.space.chosen.clear();
                }
            }
        });
        self.work_out_space();
        let Some(shown) = self.manage.space.shown.take() else {
            return;
        };
        share_bar(ui, t, &shown.filled);
        ui.add_space(8.0);
        if !self.delete_question(ui, t, can) {
            self.space_lists(ui, &shown);
            self.space_actions(ui, t, can, &shown);
        }
        self.space_list(ui, t, can, &shown);
        self.manage.space.shown = Some(shown);
    }

    /// Works out what the tab shows, when the storage or what is on the phone changed.
    fn work_out_space(&mut self) {
        let changes = self.manage.changes.load(Ordering::Relaxed);
        let root = self.manage.space.root.clone();
        let old = self.manage.space.shown.as_ref();
        if old.is_some_and(|s| s.root == root && s.changes == changes) {
            return;
        }
        let room = self.manage.room();
        let shown = self.manage.tree().as_ref().map(|tree| {
            let on_it = |path: &str| path.starts_with(&format!("{root}/"));
            let files = tree.biggest_files(&root, MOST);
            let times: Vec<i64> = files.iter().map(|f| f.mtime).collect();
            Shown {
                changes,
                filled: room.filled(tree, &root),
                files: files.into_iter().zip(manage::dates(&times)).collect(),
                folders: tree.biggest_folders(&root, MOST),
                empty: tree
                    .empty_folders()
                    .into_iter()
                    .filter(|p| on_it(p))
                    .collect(),
                caches: tree
                    .caches()
                    .into_iter()
                    .filter(|c| on_it(&c.path))
                    .collect(),
                root: root.clone(),
            }
        });
        self.manage.space.shown = shown;
    }

    /// The four lists to choose from.
    fn space_lists(&mut self, ui: &mut egui::Ui, shown: &Shown) {
        let cached = shown
            .caches
            .iter()
            .fold(0_u64, |sum, c| sum.saturating_add(c.size));
        ui.horizontal_wrapped(|ui| {
            for (list, label) in [
                (List::Files, tr("Biggest files").to_string()),
                (List::Folders, tr("Biggest folders").to_string()),
                (List::Empty, tf!("Empty folders ({})", shown.empty.len())),
                (List::Caches, tf!("Caches ({})", size(cached))),
            ] {
                let on = self.manage.space.list == list;
                if ui.selectable_label(on, label).clicked() && !on {
                    self.manage.space.list = list;
                    self.manage.space.chosen.clear();
                }
            }
        });
    }

    /// What can be done with what is chosen, and one line on what the list is.
    fn space_actions(&mut self, ui: &mut egui::Ui, t: &Tokens, can: bool, shown: &Shown) {
        let chosen: Vec<String> = self.manage.space.chosen.iter().cloned().collect();
        let some = can && !chosen.is_empty();
        let say = |ui: &mut egui::Ui, words: &str| {
            ui.add(egui::Label::new(txt(words, 13.0, 400.0, t.muted)).wrap());
        };
        match self.manage.space.list {
            List::Files => {
                say(
                    ui,
                    tr(
                        "A moved file is deleted from the phone only once its copy here has been checked to be the same.",
                    ),
                );
                ui.horizontal_wrapped(|ui| {
                    let label = tf!("Move to {}…", phone_backup::this_pc!());
                    if quiet(ui, t, &label, some).clicked() {
                        self.move_off_phone(shown, &chosen);
                    }
                    if quiet(ui, t, tr("Delete…"), some).clicked() {
                        self.manage.deleting = Some(chosen);
                    }
                });
            }
            List::Folders => say(
                ui,
                tr("Each folder counts the files right in it. Click one to open it under Files."),
            ),
            List::Empty => {
                say(
                    ui,
                    tr("Nothing is in these folders. An app may make its own again."),
                );
                self.all_and_go(
                    ui,
                    t,
                    can,
                    &shown.empty,
                    tr("Delete"),
                    |phone, tree, chosen| {
                        manage::delete_empty(phone, tree, &chosen)
                            .map(|n| tf!("Deleted {}.", folders(n)))
                    },
                );
            }
            List::Caches => {
                say(
                    ui,
                    tr(
                        "Apps keep these to be quicker and make them again when they need them. A backup never holds them.",
                    ),
                );
                let all: Vec<String> = shown.caches.iter().map(|c| c.path.clone()).collect();
                self.all_and_go(ui, t, can, &all, tr("Clear"), |phone, tree, chosen| {
                    manage::clear_caches(phone, tree, &chosen).map(|(n, bytes)| {
                        tf!(
                            "Deleted {} from the caches, freeing {}.",
                            files(n),
                            size(bytes)
                        )
                    })
                });
            }
        }
    }

    /// A button that chooses all of `all` or none, and one that does `work` with the chosen.
    fn all_and_go(
        &mut self,
        ui: &mut egui::Ui,
        t: &Tokens,
        can: bool,
        all: &[String],
        word: &'static str,
        work: impl FnOnce(&dyn phone::Device, &mut manage::Tree, Vec<String>) -> Result<String, String>
        + Send
        + 'static,
    ) {
        ui.horizontal_wrapped(|ui| {
            let every = !all.is_empty() && self.manage.space.chosen.len() == all.len();
            let label = if every {
                tr("Choose none")
            } else {
                tr("Choose all")
            };
            if quiet(ui, t, label, can && !all.is_empty()).clicked() {
                self.manage.space.chosen = match every {
                    true => BTreeSet::new(),
                    false => all.iter().cloned().collect(),
                };
            }
            let n = self.manage.space.chosen.len();
            let label = match n {
                0 => tr(word).to_string(),
                n => format!("{} {}", tr(word), folders(n)),
            };
            if quiet(ui, t, &label, can && n > 0).clicked() {
                let chosen = self.manage.space.chosen.iter().cloned().collect();
                self.change_phone(move |phone, tree, _| work(phone, tree, chosen));
            }
        });
    }

    /// The list itself: a tick, the place on the phone and the size of each.
    fn space_list(&mut self, ui: &mut egui::Ui, t: &Tokens, can: bool, shown: &Shown) {
        let list = self.manage.space.list;
        let line = |path: &str, end: String| Line {
            path: path.to_string(),
            label: below(path, &shown.root).to_string(),
            end,
        };
        let lines: Vec<Line> = match list {
            List::Files => shown
                .files
                .iter()
                .map(|(f, date)| line(&f.path, format!("{} · {date}", size(f.size))))
                .collect(),
            List::Folders => shown
                .folders
                .iter()
                .map(|(path, n, bytes)| line(path, format!("{} · {}", files(*n), size(*bytes))))
                .collect(),
            List::Empty => shown.empty.iter().map(|p| line(p, String::new())).collect(),
            List::Caches => shown
                .caches
                .iter()
                .map(|c| line(&c.path, format!("{} · {}", files(c.files), size(c.size))))
                .collect(),
        };
        ui.add_space(4.0);
        if lines.is_empty() {
            ui.label(match list {
                List::Files | List::Folders => tr("There are no files here."),
                List::Empty => tr("There are no empty folders."),
                List::Caches => tr("There are no caches here."),
            });
            return;
        }
        let row = 32.0;
        let mut clicked = None;
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .id_salt(list as u8)
            .show_rows(ui, row, lines.len(), |ui, range| {
                for line in &lines[range] {
                    let ticked = (list != List::Folders)
                        .then(|| self.manage.space.chosen.contains(&line.path));
                    if line_row(ui, t, row, line, ticked, can) {
                        clicked = Some(line.path.clone());
                    }
                }
            });
        let Some(path) = clicked else {
            return;
        };
        if list == List::Folders {
            self.manage.dir = path;
            self.manage.picked.clear();
            self.manage.tab = PhoneTab::Files;
        } else if !self.manage.space.chosen.remove(&path) {
            self.manage.space.chosen.insert(path);
        }
    }

    /// Asks for a folder, then moves the `chosen` files there: copied, checked, then deleted from
    /// the phone.
    fn move_off_phone(&mut self, shown: &Shown, chosen: &[String]) {
        let list: Vec<PhoneFile> = shown
            .files
            .iter()
            .filter(|(f, _)| chosen.contains(&f.path))
            .map(|(f, _)| f.clone())
            .collect();
        self.choose_path(
            || rfd::FileDialog::new().pick_folder(),
            move |app, to| {
                app.change_phone(move |phone, tree, say| {
                    let report = |m: job::Msg| match m {
                        job::Msg::Progress { done, total, now } => {
                            say(tf!("Copying {} of {}: {}", done + 1, total, now));
                        }
                        job::Msg::Status(s) => say(s),
                        _ => {}
                    };
                    manage::move_to_pc(phone, tree, &list, &to, &report)
                });
            },
        );
    }
}

/// `n` folders in words.
fn folders(n: usize) -> String {
    match n {
        1 => tr("1 folder").into(),
        n => tf!("{} folders", count(n)),
    }
}

/// The storage as one bar, each share as wide as the room it takes, with its name and size below.
fn share_bar(ui: &mut egui::Ui, t: &Tokens, filled: &Filled) {
    let taken: u64 = filled
        .shares
        .iter()
        .fold(0, |sum, (_, bytes)| sum.saturating_add(*bytes));
    let said = match filled.total {
        Some((used, free)) => tf!("{} used, {} free", size(used), size(free)),
        None => tf!(
            "{} of files. This phone does not say how much room it has.",
            size(taken)
        ),
    };
    ui.label(txt(&said, 15.0, 600.0, t.ink));
    ui.add_space(4.0);
    let whole = filled
        .total
        .map_or(taken, |(used, free)| used.saturating_add(free))
        .max(taken)
        .max(1);
    let (rect, bar) =
        ui.allocate_exact_size(vec2(ui.available_width(), 14.0), egui::Sense::hover());
    bar.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &said));
    ui.painter().rect_filled(rect, 4, t.line);
    let mut x = rect.left();
    for (name, bytes) in &filled.shares {
        let w = (*bytes as f64 / whole as f64) as f32 * rect.width();
        let part = Rect::from_min_size(egui::pos2(x, rect.top()), vec2(w, rect.height()));
        ui.painter()
            .rect_filled(part.intersect(rect), 0, color_of(name));
        x += w;
    }
    ui.add_space(6.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.spacing_mut().interact_size.y = 20.0;
        for (name, bytes) in &filled.shares {
            // The dot and its words in one piece, so a line never ends between them.
            let words = egui::WidgetText::from(txt(
                &format!("{name} {}", size(*bytes)),
                13.0,
                400.0,
                t.ink,
            ))
            .into_galley(
                ui,
                Some(egui::TextWrapMode::Extend),
                f32::INFINITY,
                egui::TextStyle::Body,
            );
            let (at, share) =
                ui.allocate_exact_size(words.size() + vec2(24.0, 4.0), egui::Sense::hover());
            share.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, words.text()));
            ui.painter()
                .circle_filled(at.left_center() + vec2(5.0, 0.0), 4.5, color_of(name));
            let words_at = egui::pos2(at.left() + 14.0, at.center().y - words.size().y / 2.0);
            ui.painter().galley(words_at, words, t.ink);
        }
    });
}

/// One line of the list, `height` high: a tick when `ticked` is not None, the place, and its size
/// at the end. True when it was clicked.
fn line_row(
    ui: &mut egui::Ui,
    t: &Tokens,
    height: f32,
    line: &Line,
    ticked: Option<bool>,
    can: bool,
) -> bool {
    let (at, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), egui::Sense::hover());
    let row = |to: egui::Layout| egui::UiBuilder::new().max_rect(at).layout(to);
    let end = ui
        .scope_builder(
            row(egui::Layout::right_to_left(egui::Align::Center)),
            |ui| ui.label(RichText::new(&line.end).color(t.muted)),
        )
        .inner
        .rect;
    let start = at.with_max_x(end.left() - 12.0);
    let left = egui::Layout::left_to_right(egui::Align::Center);
    ui.scope_builder(egui::UiBuilder::new().max_rect(start).layout(left), |ui| {
        let Some(mut on) = ticked else {
            return ui.add(egui::Link::new(&line.label)).clicked();
        };
        let tick = ui.add_enabled(can, egui::Checkbox::without_text(&mut on));
        tick.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, can, on, &line.label));
        let name = egui::Label::new(&line.label)
            .truncate()
            .sense(egui::Sense::click());
        tick.changed() || (ui.add(name).clicked() && can)
    })
    .inner
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_place_is_named_below_its_storage() {
        assert_eq!(below("/sdcard/DCIM/a.jpg", "/sdcard"), "DCIM/a.jpg");
        assert_eq!(
            below("/storage/1A2B-3C4D/a.jpg", "/sdcard"),
            "/storage/1A2B-3C4D/a.jpg"
        );
    }

    #[test]
    fn every_share_has_its_own_color() {
        let colors: HashSet<[u8; 4]> = COLORS.iter().map(|(_, c)| c.to_array()).collect();

        assert_eq!(colors.len(), COLORS.len());
        assert_ne!(color_of("Photos"), Color32::GRAY);
    }
}
