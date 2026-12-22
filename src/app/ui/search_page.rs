//! The Search page, opened from Tools: one box that looks in every backup and in the earlier
//! versions each one keeps.

use super::bubbles::{row_tops, rows_in_view};
use super::picker::{Media, media};
use super::read_page::pick_row;
use super::viewer::{Viewer, ViewerAct, show_in_folder};
use crate::*;
use phone_backup::search::{Found, Hit, Kind, Words};

const HEADING: f32 = 40.0;
const HIT_ROW: f32 = 48.0;

/// One line of the results.
enum Line {
    /// A backup's name and how much was found in it.
    Backup(String),
    /// A find, by its backup and its place in it.
    Hit(usize, usize),
}

impl Line {
    fn height(&self) -> f32 {
        match self {
            Line::Backup(_) => HEADING,
            Line::Hit(..) => HIT_ROW,
        }
    }
}

/// The Search page's words and what they found.
#[derive(Default)]
pub(crate) struct Search {
    typed: String,
    /// The words the results are for.
    words: Words,
    found: Option<Found>,
    lines: Vec<Line>,
    tops: Vec<f32>,
    viewer: Option<Viewer>,
    /// Why the file last clicked did not open.
    said: Option<String>,
    focused: bool,
}

impl Search {
    pub(crate) fn show(&mut self, found: Found) {
        self.lines = found
            .places
            .iter()
            .enumerate()
            .flat_map(|(i, place)| {
                let mut words = format!("{}  ·  {}", place.name, count(place.hits.len()));
                if place.more > 0 {
                    words += &tf!(
                        " shown, {} more: add a word to narrow it",
                        count(place.more)
                    );
                }
                std::iter::once(Line::Backup(words))
                    .chain((0..place.hits.len()).map(move |hit| Line::Hit(i, hit)))
            })
            .collect();
        self.tops = row_tops(self.lines.iter().map(Line::height));
        self.found = Some(found);
    }

    /// The page as it is after a search, for test data.
    #[cfg(debug_assertions)]
    pub(crate) fn found(typed: String, words: Words, found: Found) -> Self {
        let mut s = Search {
            typed,
            words,
            ..Search::default()
        };
        s.show(found);
        s
    }

    /// What is said over the results: that there are none, and which backups were not searched.
    fn about(&self) -> Vec<String> {
        let Some(found) = &self.found else {
            return vec![
                tr("Looks in messages, contacts, calls, the calendar and file names, in every backup and its earlier versions.")
                    .into(),
            ];
        };
        let mut said = Vec::new();
        if found.places.is_empty() {
            said.push(tr("Nothing found.").to_string());
        }
        if !found.locked.is_empty() {
            said.push(match found.locked.len() {
                1 => tf!("Not searched, because its password was not entered: {}. Open it once from Read, then search again.", found.locked[0]),
                _ => tf!("Not searched, because their passwords were not entered: {}. Open them once from Read, then search again.", found.locked.join(", ")),
            });
        }
        for (name, why) in &found.unread {
            said.push(format!("{name}: {why}"));
        }
        said
    }

    fn results(&self, ui: &mut egui::Ui, t: &Tokens) -> Option<(PathBuf, Hit)> {
        let found = self.found.as_ref()?;
        let mut clicked = None;
        egui::ScrollArea::vertical()
            .id_salt("search results")
            .auto_shrink(false)
            .show_viewport(ui, |ui, view| {
                ui.set_width(ui.available_width());
                ui.set_height(self.tops.last().copied().unwrap_or(0.0));
                let area = ui.max_rect();
                for i in rows_in_view(&self.tops, view.y_range()) {
                    let top = egui::pos2(area.left(), area.top() + self.tops[i]);
                    match &self.lines[i] {
                        Line::Backup(words) => {
                            let at = top + vec2(0.0, HEADING * 0.6);
                            let words = txt(words, 14.0, 600.0, t.ink);
                            put(ui, at, Align2::LEFT_CENTER, words, area.width());
                        }
                        Line::Hit(place, hit) => {
                            let place = &found.places[*place];
                            let hit = &place.hits[*hit];
                            let row = Rect::from_min_size(top, vec2(area.width(), HIT_ROW));
                            let title = match &hit.version {
                                Some(run) => {
                                    tf!(
                                        "{}  ·  only in an earlier version, {}",
                                        hit.title,
                                        version_words(run)
                                    )
                                }
                                None => hit.title.clone(),
                            };
                            let note = format!(
                                "{}, {}",
                                kind_words(hit.kind),
                                excerpt(&hit.details, &self.words)
                            );
                            let r = ui.scope_builder(
                                egui::UiBuilder::new().max_rect(row).id_salt(("hit", i)),
                                |ui| pick_row(ui, t, &title, &note, false),
                            );
                            if r.inner.clicked() {
                                clicked = Some((place.root.clone(), hit.clone()));
                            }
                        }
                    }
                }
            });
        clicked
    }
}

fn kind_words(kind: Kind) -> &'static str {
    match kind {
        Kind::Message => tr("Message"),
        Kind::Contact => tr("Contact"),
        Kind::Call => tr("Call"),
        Kind::Event => tr("Calendar"),
        Kind::File => tr("File"),
    }
}

/// A run's folder name as its date: "2026-11-10 14:32".
pub(crate) fn version_words(run: &str) -> String {
    library::Run {
        name: run.to_string(),
        ..library::Run::default()
    }
    .title()
}

/// `text` on one line, from a little before the first word found when that is far into it, so
/// a long message shows why it is listed.
fn excerpt(text: &str, words: &Words) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let start = words.first_in(&line).unwrap_or(0);
    let before = line.get(..start).map_or(0, |b| b.chars().count());
    if before <= 60 {
        return line;
    }
    let rest: String = line.chars().skip(before - 20).collect();
    format!("…{rest}")
}

impl App {
    /// Opens the Search page with an empty box.
    pub(crate) fn open_search(&mut self) {
        self.go(Tab::Search);
        self.search = Some(Search::default());
    }

    /// Searches every backup of the folder looked in, as a Tools job.
    fn run_search(&mut self) {
        let backups: Vec<(PathBuf, String)> = self
            .backups
            .iter()
            .map(|b| (b.path.clone(), Self::label(&self.backups, b)))
            .collect();
        let Some(s) = &mut self.search else { return };
        s.words = Words::of(&s.typed);
        if s.words.is_empty() {
            return;
        }
        s.said = None;
        let words = s.words.clone();
        self.run_tool("search", move |say| {
            tools::Done::Searched(phone_backup::search::search(&backups, &words, say))
        });
    }

    /// One box over every backup, opened from Tools.
    pub(crate) fn search_page(&mut self, ui: &mut egui::Ui, t: &Tokens) {
        let running = self.running();
        let none = self.backups.is_empty();
        let busy = matches!(self.tool_busy, Some("search" | "read"));
        let failed = self.tool_result("read").and_then(|r| r.clone().err());
        let Some(s) = &mut self.search else { return };
        let mut back = false;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            back = ui.link(tr("Tools")).clicked();
            ui.label(RichText::new("›").color(t.muted));
            ui.label(tr("Search every backup"));
        });
        if back {
            self.go(Tab::Tools);
            return;
        }
        if let Some(viewer) = &mut s.viewer {
            match viewer.ui(ui, t) {
                Some(ViewerAct::Close) => s.viewer = None,
                Some(ViewerAct::Save(path)) => self.save_opened(path),
                None => {}
            }
            return;
        }
        let mut go = false;
        ui.horizontal(|ui| {
            let width = (ui.available_width() - 110.0).max(120.0);
            let field = ui.add(
                egui::TextEdit::singleline(&mut s.typed)
                    .id(egui::Id::unique(FIND_BOX))
                    .hint_text(tr("A word, a name, a number or a file name"))
                    .desired_width(width),
            );
            if !s.focused {
                field.request_focus();
                s.focused = true;
            }
            let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let ready = !running && !none && !s.typed.trim().is_empty();
            go = primary(ui, t, tr("Search"), ready) || (enter && ready);
        });
        let mut stop = false;
        if busy {
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(16.0));
                ui.label(txt(&translate(&self.tool_status), 13.0, 600.0, t.ink));
                if self.tool_busy == Some("search") {
                    stop = quiet(ui, t, tr("Stop"), !self.tool_cancel.stopped()).clicked();
                }
            });
        } else {
            let said = if none {
                vec![tr("There are no backups to search yet.").to_string()]
            } else {
                s.about()
            };
            for line in said {
                ui.add(egui::Label::new(txt(&line, 12.0, 400.0, t.muted)).wrap());
            }
        }
        for why in s.said.iter().chain(&failed) {
            ui.add(egui::Label::new(txt(&translate(why), 13.0, 400.0, t.error)).wrap());
        }
        let clicked = s.results(ui, t);
        if stop {
            // Nothing is changed by a search, so it needs no question first.
            self.tool_cancel.stop();
        }
        if go {
            self.run_search();
        } else if let Some((root, hit)) = clicked
            && !running
        {
            self.open_hit(ui.ctx(), root, hit);
        }
    }

    /// Opens what a search found: the Read page at the same words, or the file.
    fn open_hit(&mut self, ctx: &egui::Context, root: PathBuf, hit: Hit) {
        let part = match hit.kind {
            Kind::Message => Part::Messages,
            Kind::Contact => Part::Contacts,
            Kind::Call => Part::Calls,
            Kind::Event => Part::Calendar,
            Kind::File => {
                if let (Some(s), Some(file)) = (&mut self.search, hit.file) {
                    s.open_file(ctx, file);
                }
                return;
            }
        };
        let typed = self.search.as_ref().map(|s| s.typed.clone());
        self.choose(Some(root.clone()));
        // The version read is this find's alone: Restore keeps the one chosen there.
        self.read_at = typed.map(|typed| (part, typed, hit.version.clone()));
        self.run_tool("read", move |say| {
            say(tr("Reading the backup…").into());
            tools::Done::Book(export::book_as_of(&root, hit.version.as_deref()))
        });
    }
}

impl Search {
    /// Shows a file found: a photo here, any other file in its folder. Nothing is run.
    fn open_file(&mut self, ctx: &egui::Context, file: PathBuf) {
        self.said = None;
        if media(&file) == Some(Media::Photo) {
            self.viewer = Some(Viewer::open(ctx, vec![file], 0));
            return;
        }
        self.said = match store::openable(&file) {
            Some(at) => show_in_folder(&at)
                .err()
                .map(|e| tf!("The folder could not be opened: {}", e)),
            None => Some(
                tr("This file is protected by the backup's password. Restore, Choose files opens it.")
                    .into(),
            ),
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use phone_backup::search::Place;

    #[test]
    fn a_long_message_shows_the_words_found() {
        let words = Words::of("invoice");
        assert_eq!(
            excerpt("The invoice\nis paid", &words),
            "The invoice is paid"
        );
        let long = format!("{} the INVOICE is paid", "word ".repeat(40));
        let shown = excerpt(&long, &words);
        assert!(shown.starts_with('…'), "{shown}");
        assert!(shown.contains("INVOICE is paid"), "{shown}");
        assert!(shown.chars().count() < 60, "{shown}");
    }

    #[test]
    fn results_are_listed_under_their_backup() {
        let hit = |title: &str| Hit {
            kind: Kind::Contact,
            title: title.into(),
            details: String::new(),
            version: None,
            file: None,
        };
        let mut s = Search::default();
        s.show(Found {
            places: vec![Place {
                root: "a".into(),
                name: "Pixel 8".into(),
                hits: vec![hit("Ann"), hit("Anna")],
                more: 3,
            }],
            locked: vec!["Mum".into()],
            unread: Vec::new(),
        });
        let Line::Backup(words) = &s.lines[0] else {
            panic!("a backup comes first");
        };
        assert!(words.starts_with("Pixel 8  ·  2 shown, 3 more"), "{words}");
        assert_eq!(s.lines.len(), 3);
        assert_eq!(s.tops.last(), Some(&(HEADING + 2.0 * HIT_ROW)));
        assert!(s.about()[0].contains("Mum"));
    }
}
