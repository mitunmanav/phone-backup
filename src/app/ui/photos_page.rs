//! The Photos page, opened from Tools: a backup's photos and videos by month, and the photos of
//! one day of the year in the years before.

use super::read_page::{row_tops, rows_in_view};
use super::thumbs::{Previews, tile_picture, video_picture};
use super::viewer::{Viewer, ViewerAct, show_in_folder};
use crate::*;
use phone_backup::gallery::{Gallery, Month, Past, Photo, Taken, on_this_day};

/// A photo's square on the page, and the room between two.
const TILE: f32 = 112.0;
const GAP: f32 = 6.0;
const HEADING: f32 = 40.0;
/// Rows this far above and below the view get their pictures too, so a short scroll finds
/// them ready.
const MARGIN: f32 = 300.0;

const MONTHS: [&str; 12] = [
    msg!("January"),
    msg!("February"),
    msg!("March"),
    msg!("April"),
    msg!("May"),
    msg!("June"),
    msg!("July"),
    msg!("August"),
    msg!("September"),
    msg!("October"),
    msg!("November"),
    msg!("December"),
];

fn month_name(month: u16) -> &'static str {
    MONTHS
        .get(usize::from(month).wrapping_sub(1))
        .map_or("", |name| tr(name))
}

/// "August 2024", or "No date".
fn month_words(month: &Month) -> String {
    match month.of {
        Some((y, m)) => format!("{} {y}", month_name(m)),
        None => tr("No date").into(),
    }
}

/// "1 year ago, 2025".
fn years_ago(year: u16, today: u16) -> String {
    match today.saturating_sub(year) {
        1 => tf!("1 year ago, {}", year),
        n => tf!("{} years ago, {}", n, year),
    }
}

/// One line of the page: words over a group of photos, or a row of them.
enum Line {
    Heading(String),
    /// Places in the gallery's photos.
    Tiles(Vec<usize>),
}

impl Line {
    fn height(&self) -> f32 {
        match self {
            Line::Heading(_) => HEADING,
            Line::Tiles(_) => TILE + GAP,
        }
    }
}

/// The lines for `groups` of photos, `across` in a row.
fn lines(groups: impl Iterator<Item = (String, Vec<usize>)>, across: usize) -> Vec<Line> {
    groups
        .flat_map(|(words, photos)| {
            let rows: Vec<Line> = photos
                .chunks(across.max(1))
                .map(|row| Line::Tiles(row.to_vec()))
                .collect();
            std::iter::once(Line::Heading(words)).chain(rows)
        })
        .collect()
}

/// The backup open on the Photos page.
pub(crate) struct Photos {
    name: String,
    gallery: Gallery,
    months: Vec<Month>,
    today: Taken,
    /// The day looked back at, on "On this day"; None shows every month.
    pub(crate) day: Option<Taken>,
    past: Past,
    /// The lines on the page, for this many photos across, and where each starts.
    laid: Option<(usize, Vec<Line>, Vec<f32>)>,
    /// The month to scroll to on the next frame.
    go_to: Option<usize>,
    previews: Previews,
    viewer: Option<Viewer>,
    /// Why a video could not be shown in its folder.
    said: Option<String>,
}

impl Photos {
    pub(crate) fn new(
        ctx: &egui::Context,
        name: String,
        gallery: Gallery,
        today: Taken,
        on_this_day: bool,
    ) -> Self {
        let mut p = Photos {
            name,
            months: gallery.months(),
            gallery,
            today,
            day: None,
            past: Past::default(),
            laid: None,
            go_to: None,
            previews: Previews::new(ctx, |path| {
                tile_picture(path).or_else(|| video_picture(path))
            }),
            viewer: None,
            said: None,
        };
        if on_this_day {
            p.look_back(Some(today));
        }
        p
    }

    /// Shows the photos of `day` in earlier years, or every month.
    pub(crate) fn look_back(&mut self, day: Option<Taken>) {
        self.past = day.map_or_else(Past::default, |day| on_this_day(&self.gallery.photos, day));
        self.day = day;
        self.laid = None;
    }

    /// The lines of the page for photos `across` in a row.
    fn lay(&self, across: usize) -> Vec<Line> {
        if self.day.is_some() {
            let years = self.past.years.iter();
            return lines(
                years.map(|(year, photos)| (years_ago(*year, self.today.year), photos.clone())),
                across,
            );
        }
        let months = self.months.iter();
        lines(
            months.map(|m| {
                let words = format!("{}  ·  {}", month_words(m), count(m.photos.len()));
                (words, m.photos.clone().collect())
            }),
            across,
        )
    }

    /// The month choice, or the day and the way to another one.
    fn bar(&mut self, ui: &mut egui::Ui, t: &Tokens) {
        ui.horizontal_wrapped(|ui| {
            if ui
                .selectable_label(self.day.is_none(), tr("All photos"))
                .clicked()
            {
                self.look_back(None);
            }
            if ui
                .selectable_label(self.day.is_some(), tr("On this day"))
                .clicked()
            {
                self.look_back(Some(self.today));
            }
            ui.add_space(12.0);
            match self.day {
                None => {
                    let r = egui::ComboBox::from_id_salt("photo month")
                        .selected_text(tr("Go to a month"))
                        .show_ui(ui, |ui| {
                            for (i, m) in self.months.iter().enumerate() {
                                if ui.selectable_label(false, month_words(m)).clicked() {
                                    self.go_to = Some(i);
                                }
                            }
                        });
                    named(&r.response, tr("Go to a month"));
                }
                Some(day) => {
                    let mut to = None;
                    if quiet(ui, t, tr("Day before"), true).clicked() {
                        to = Some(neighbour(day, false));
                    }
                    ui.label(txt(
                        &format!("{} {}", day.day, month_name(day.month)),
                        14.0,
                        600.0,
                        t.ink,
                    ));
                    if quiet(ui, t, tr("Day after"), true).clicked() {
                        to = Some(neighbour(day, true));
                    }
                    let r = egui::ComboBox::from_id_salt("photo day month")
                        .selected_text(tr("Another month"))
                        .show_ui(ui, |ui| {
                            for (name, month) in MONTHS.iter().zip(1..) {
                                if ui.selectable_label(day.month == month, tr(name)).clicked() {
                                    // The 31st of a shorter month is its last day.
                                    let last = (1..=day.day)
                                        .rev()
                                        .find(|&d| real(day.year, month, d))
                                        .unwrap_or(1);
                                    to = Some(Taken {
                                        month,
                                        day: last,
                                        ..day
                                    });
                                }
                            }
                        });
                    named(&r.response, tr("Another month"));
                    if (day.month, day.day) != (self.today.month, self.today.day)
                        && quiet(ui, t, tr("Today"), true).clicked()
                    {
                        to = Some(self.today);
                    }
                    if to.is_some() {
                        self.look_back(to);
                    }
                }
            }
        });
    }

    /// What is under the bar: how much there is, and what is left out.
    fn about(&self) -> String {
        let mut said = match self.day {
            None if self.gallery.photos.is_empty() => {
                tr("This backup has no photos or videos.").to_string()
            }
            None => {
                let videos = self.gallery.photos.iter().filter(|p| p.video).count();
                let photos = self.gallery.photos.len() - videos;
                let photos = match photos {
                    1 => tr("1 photo").to_string(),
                    n => tf!("{} photos", count(n)),
                };
                match videos {
                    0 => photos,
                    1 => tf!("{} and 1 video", photos),
                    n => tf!("{} and {} videos", photos, count(n)),
                }
            }
            Some(_) if self.past.years.is_empty() => {
                tr("No photos from this day in earlier years.").to_string()
            }
            Some(_) => tr("Photos only: videos and screenshots are left out.").to_string(),
        };
        if self.day.is_some() && self.past.unsure > 0 {
            said += " ";
            said += &match self.past.unsure {
                1 => tr("1 photo is left out too, because only its file date is known, which may be the day of a copy.").to_string(),
                n => tf!("{} photos are left out too, because only their file date is known, which may be the day of a copy.", count(n)),
            };
        }
        if let Some(note) = &self.gallery.note {
            said += " ";
            said += &translate(note);
        }
        said
    }

    /// The photos of the page, in the order it shows them, videos left out: what the viewer's
    /// arrows step through.
    fn in_order(&self) -> Vec<PathBuf> {
        let photo = |i: &usize| self.gallery.photos.get(*i);
        let of_day = self.past.years.iter().flat_map(|(_, photos)| photos);
        let shown: Vec<&Photo> = match self.day {
            Some(_) => of_day.filter_map(photo).collect(),
            None => self.gallery.photos.iter().collect(),
        };
        shown
            .into_iter()
            .filter(|p| !p.video)
            .map(|p| p.path.clone())
            .collect()
    }

    fn grid(&mut self, ui: &mut egui::Ui, t: &Tokens) {
        let across = ((ui.available_width() + GAP) / (TILE + GAP))
            .floor()
            .max(1.0) as usize;
        if self.laid.as_ref().is_none_or(|(n, ..)| *n != across) {
            let lines = self.lay(across);
            let tops = row_tops(lines.iter().map(Line::height));
            self.laid = Some((across, lines, tops));
        }
        let Some((_, lines, tops)) = &self.laid else {
            return;
        };
        let mut area = egui::ScrollArea::vertical()
            .id_salt(("photos", self.day.map(|d| (d.month, d.day))))
            .auto_shrink(false);
        if let Some(month) = self.go_to.take() {
            let heading = lines
                .iter()
                .enumerate()
                .filter(|(_, l)| matches!(l, Line::Heading(_)))
                .nth(month);
            if let Some(&top) = heading.and_then(|(i, _)| tops.get(i)) {
                area = area.vertical_scroll_offset(top);
            }
        }
        let photos = &self.gallery.photos;
        let previews = &self.previews;
        let mut clicked = None;
        let mut near = Vec::new();
        area.show_viewport(ui, |ui, view| {
            ui.set_width(ui.available_width());
            ui.set_height(tops.last().copied().unwrap_or(0.0));
            let origin = ui.max_rect().min;
            let wide = egui::Rangef::new(view.min.y - MARGIN, view.max.y + MARGIN);
            // Those in view first: their pictures are made first.
            let drawn = rows_in_view(tops, view.y_range());
            let all = rows_in_view(tops, wide);
            let around = all.clone().filter(|i| !drawn.contains(i));
            for i in drawn.clone().chain(around) {
                if let Line::Tiles(row) = &lines[i] {
                    near.extend(row.iter().map(|&p| photos[p].path.clone()));
                }
            }
            for i in drawn {
                let at = origin + vec2(0.0, tops[i]);
                match &lines[i] {
                    Line::Heading(words) => {
                        let text = txt(words, 14.0, 600.0, t.ink);
                        let mid = at + vec2(0.0, HEADING * 0.6);
                        put(ui, mid, Align2::LEFT_CENTER, text, ui.available_width());
                    }
                    Line::Tiles(row) => {
                        for (n, &p) in row.iter().enumerate() {
                            let left = at + vec2(n as f32 * (TILE + GAP), 0.0);
                            let rect = Rect::from_min_size(left, egui::Vec2::splat(TILE));
                            if photo_tile(ui, t, &photos[p], rect, p, previews).clicked() {
                                clicked = Some(p);
                            }
                        }
                    }
                }
            }
        });
        self.previews.show(ui.ctx(), near);
        if let Some(photo) = clicked.and_then(|p| self.gallery.photos.get(p)) {
            self.said = None;
            if photo.video {
                // The window plays no video: a plain one is shown in its folder.
                self.said = match store::openable(&photo.path) {
                    Some(at) => show_in_folder(&at)
                        .err()
                        .map(|e| tf!("The folder could not be opened: {}", e)),
                    None => Some(
                        tr("This video is protected by the backup's password. Restore, Choose files opens it.")
                            .into(),
                    ),
                };
            } else {
                let order = self.in_order();
                let at = order.iter().position(|p| *p == photo.path).unwrap_or(0);
                self.viewer = Some(Viewer::open(ui.ctx(), order, at));
            }
        }
    }
}

/// True for a real day of the calendar.
fn real(year: u16, month: u16, day: u16) -> bool {
    let length = match month {
        2 if year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400)) => {
            29
        }
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        1..=12 => 31,
        _ => 0,
    };
    (1..=length).contains(&day)
}

/// The day before or after `day` in the same year, round from one end of it to the other.
fn neighbour(day: Taken, forward: bool) -> Taken {
    let (mut month, mut date) = (day.month, day.day);
    if forward {
        date += 1;
        if !real(day.year, month, date) {
            (month, date) = (month % 12 + 1, 1);
        }
    } else if date > 1 {
        date -= 1;
    } else {
        month = if month == 1 { 12 } else { month - 1 };
        date = (28..=31)
            .rev()
            .find(|&d| real(day.year, month, d))
            .unwrap_or(28);
    }
    Taken {
        month,
        day: date,
        ..day
    }
}

/// One photo or video of the grid: its picture, or its type until there is one.
fn photo_tile(
    ui: &mut egui::Ui,
    t: &Tokens,
    photo: &Photo,
    rect: Rect,
    id: usize,
    previews: &Previews,
) -> egui::Response {
    let r = ui.interact(
        rect,
        ui.scope_id().with(("photo", id)),
        egui::Sense::click(),
    );
    let name = store::plain_path(&photo.path)
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &name));
    match previews.get(&photo.path) {
        Some(Some(texture)) => {
            egui::Image::new(texture)
                .corner_radius(6)
                .paint_at(ui, rect);
        }
        _ => {
            ui.painter().rect(
                rect,
                6,
                t.surface,
                Stroke::new(1.0, t.line),
                StrokeKind::Inside,
            );
            let kind = name
                .rsplit_once('.')
                .map_or(String::new(), |(_, e)| e.to_uppercase());
            ui.painter().text(
                rect.center(),
                Align2::CENTER_CENTER,
                kind,
                FontId::proportional(14.0),
                t.muted,
            );
        }
    }
    if photo.video {
        let c = rect.max - vec2(18.0, 18.0);
        ui.painter()
            .circle_filled(c, 12.0, t.bg.gamma_multiply(0.85));
        icon(ui, c, "\u{E768}", 12.0, t.ink);
    }
    ring(ui, &r, rect, 6, t);
    let when = match photo.taken {
        Some(d) if photo.sure => format!("{} {} {}", d.day, month_name(d.month), d.year),
        Some(d) => tf!(
            "{} {} {}, from the file's date",
            d.day,
            month_name(d.month),
            d.year
        ),
        None => tr("No date").into(),
    };
    r.on_hover_text(format!("{name}\n{when}, {}", size(photo.bytes)))
        .on_hover_cursor(egui::CursorIcon::PointingHand)
}

impl App {
    /// Reads the photos of backup `folder` as a Tools job, then opens the Photos page.
    pub(crate) fn open_photos(&mut self, folder: PathBuf, on_this_day: bool) {
        let version = self.version_of(&folder);
        self.run_tool("photos", move |say| {
            say(tr("Reading the backup's photos…").into());
            let photos = phone_backup::gallery::gallery(&folder, version.as_deref(), say);
            tools::Done::Photos(on_this_day, photos)
        });
    }

    /// A backup's photos and videos, opened from Tools.
    pub(crate) fn photos_page(&mut self, ui: &mut egui::Ui, t: &Tokens) {
        let Some(p) = &mut self.photos else { return };
        let mut back = false;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            back = ui.link(tr("Tools")).clicked();
            ui.label(RichText::new("›").color(t.muted));
            ui.add(egui::Label::new(tf!("Photos of {}", p.name)).truncate());
        });
        if back {
            self.go(Tab::Tools);
            return;
        }
        if let Some(viewer) = &mut p.viewer {
            match viewer.ui(ui, t) {
                Some(ViewerAct::Close) => p.viewer = None,
                Some(ViewerAct::Save(path)) => self.save_opened(path),
                None => {}
            }
            return;
        }
        p.bar(ui, t);
        ui.add(egui::Label::new(txt(&p.about(), 12.0, 400.0, t.muted)).wrap());
        if let Some(why) = &p.said {
            ui.add(egui::Label::new(txt(&translate(why), 13.0, 400.0, t.error)).wrap());
        }
        p.grid(ui, t);
    }

    /// Asks where, then saves an opened copy of the protected file `path` there: the one way a
    /// protected photo leaves the backup unprotected, and only when the user asks.
    pub(crate) fn save_opened(&mut self, path: PathBuf) {
        let name = store::plain_path(&path)
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        self.choose_path(
            move || rfd::FileDialog::new().set_file_name(name).save_file(),
            move |app, to| {
                let from = path.clone();
                app.later(
                    move || {
                        store::copy_plain(&from, &to, None)
                            .map(|at| tf!("Saved to {}.", at.display()))
                            .map_err(|e| tf!("The copy could not be saved: {}", e))
                    },
                    move |app, said| {
                        let said = said.and_then(|s| s);
                        if let Some(v) = app.photos.as_mut().and_then(|p| p.viewer.as_mut()) {
                            v.said = Some(said);
                        } else if let Some(r) = &mut app.reading {
                            match &mut r.viewer {
                                Some(v) => v.said = Some(said),
                                None => r.said = Some((path, said)),
                            }
                        }
                    },
                );
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(year: u16, month: u16, day: u16) -> Taken {
        Taken {
            year,
            month,
            day,
            minute: 0,
        }
    }

    fn photo(name: &str, taken: Taken, video: bool) -> Photo {
        Photo {
            path: name.into(),
            bytes: 1,
            taken: Some(taken),
            sure: true,
            video,
        }
    }

    fn page(on_this_day: bool) -> Photos {
        let gallery = Gallery {
            photos: vec![
                photo("new.jpg", day(2026, 3, 2), false),
                photo("clip.mp4", day(2025, 12, 23), true),
                photo("a.jpg", day(2025, 12, 22), false),
                photo("b.jpg", day(2025, 12, 22), false),
                photo("old.jpg", day(2019, 12, 22), false),
            ],
            note: None,
        };
        Photos::new(
            &egui::Context::default(),
            "Pixel 8".into(),
            gallery,
            day(2026, 12, 22),
            on_this_day,
        )
    }

    fn headings(lines: &[Line]) -> Vec<&str> {
        lines
            .iter()
            .filter_map(|l| match l {
                Line::Heading(words) => Some(words.as_str()),
                Line::Tiles(_) => None,
            })
            .collect()
    }

    #[test]
    fn photos_are_laid_out_by_month_in_rows_that_fit() {
        let lines = page(false).lay(2);
        assert_eq!(
            headings(&lines),
            [
                "March 2026  ·  1",
                "December 2025  ·  3",
                "December 2019  ·  1"
            ]
        );
        let rows: Vec<usize> = lines
            .iter()
            .filter_map(|l| match l {
                Line::Tiles(row) => Some(row.len()),
                Line::Heading(_) => None,
            })
            .collect();
        assert_eq!(rows, [1, 2, 1, 1]);
    }

    #[test]
    fn on_this_day_says_how_long_ago_each_year_was() {
        let p = page(true);
        assert_eq!(
            headings(&p.lay(4)),
            ["1 year ago, 2025", "7 years ago, 2019"]
        );
        // The arrows of the viewer step through these photos only.
        assert_eq!(
            p.in_order(),
            ["a.jpg", "b.jpg", "old.jpg"].map(PathBuf::from)
        );
    }

    #[test]
    fn another_day_goes_round_the_year_and_over_a_leap_day() {
        let step = |d: Taken, forward| {
            let to = neighbour(d, forward);
            (to.month, to.day)
        };
        assert_eq!(step(day(2026, 12, 31), true), (1, 1));
        assert_eq!(step(day(2026, 1, 1), false), (12, 31));
        assert_eq!(step(day(2026, 2, 28), true), (3, 1));
        assert_eq!(step(day(2024, 2, 28), true), (2, 29));
        assert_eq!(step(day(2024, 3, 1), false), (2, 29));
    }

    #[test]
    fn the_viewer_steps_past_videos() {
        assert_eq!(
            page(false).in_order(),
            ["new.jpg", "a.jpg", "b.jpg", "old.jpg"].map(PathBuf::from)
        );
    }
}
