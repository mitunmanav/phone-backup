use crate::export::Book;
use crate::*;

/// How many messages of a conversation are drawn at first, and how many more each click adds.
const PAGE: usize = 200;
const ROW: f32 = 48.0;
/// Past this many previews, those of messages no longer on screen are freed.
const PREVIEWS_KEPT: usize = 200;
/// Messages this far above and below the view are drawn and get previews too, so a short
/// scroll finds them ready.
const VIEW_MARGIN: f32 = 400.0;
/// Before a conversation is first drawn, its newest this many messages are taken as on screen:
/// it opens at the bottom.
const FIRST_VIEW: usize = 30;

/// Paths to make previews of, each asked under its request's number.
type PreviewAsk = (u64, Vec<PathBuf>);

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Part {
    Messages,
    Contacts,
    Calls,
    Calendar,
}

/// The backup open on the Read page.
pub(crate) struct Reading {
    name: String,
    /// Shared with the worker that makes `lower`.
    book: Arc<Book>,
    pub(crate) part: Part,
    query: String,
    /// What the search leaves of the current part: rows, or conversations on Messages.
    shown: Vec<usize>,
    /// The open conversation, and what the search leaves of its messages.
    open: Option<usize>,
    open_shown: Vec<usize>,
    /// How many of the open conversation's newest messages are drawn.
    limit: usize,
    /// Previews of the open conversation's attachments on screen, made on a worker. None: not
    /// a picture. Another conversation drops them.
    previews: HashMap<PathBuf, Option<egui::TextureHandle>>,
    /// The conversation, messages drawn, search words and messages in view that previews were
    /// asked for.
    previews_for: Option<(usize, usize, String, Vec<usize>)>,
    /// The messages of the open conversation in view (and near it) when it was last drawn.
    /// None until it is drawn.
    in_view: Option<Vec<usize>>,
    /// The height of each message of the open conversation once drawn, for the width it was
    /// drawn at: only the messages in view are drawn, so the others' places come from these.
    heights: HashMap<usize, f32>,
    heights_width: f32,
    /// The newest preview request; a worker making older ones stops, and what it made is dropped.
    preview_gen: Arc<AtomicU64>,
    preview_tx: mpsc::Sender<(u64, PathBuf, Option<egui::ColorImage>)>,
    preview_rx: mpsc::Receiver<(u64, PathBuf, Option<egui::ColorImage>)>,
    /// The one worker that makes previews, started at the first request.
    preview_ask: Option<mpsc::Sender<PreviewAsk>>,
    /// Everything search looks in, in lower case, made once instead of on every key press.
    lower: Option<Lower>,
    /// Where `lower` comes from: a worker starts making it when the backup opens, so the first
    /// key press of a search finds it made instead of freezing the window on a big backup.
    lower_made: Option<mpsc::Receiver<Lower>>,
}

/// Lower-case copies of what search compares, in the same order as the book.
struct Lower {
    who: Vec<String>,
    texts: Vec<Vec<String>>,
    /// Contacts, calls and calendar: both columns of each row.
    rows: [Vec<[String; 2]>; 3],
}

impl Lower {
    fn of(book: &Book) -> Self {
        let pairs = |rows: &[[String; 2]]| {
            rows.iter()
                .map(|r| [r[0].to_lowercase(), r[1].to_lowercase()])
                .collect()
        };
        Lower {
            who: book.threads.iter().map(|t| t.who.to_lowercase()).collect(),
            texts: book
                .threads
                .iter()
                .map(|t| t.messages.iter().map(|m| m.text.to_lowercase()).collect())
                .collect(),
            rows: [
                pairs(&book.contacts),
                pairs(&book.calls),
                pairs(&book.events),
            ],
        }
    }
}

impl Reading {
    pub(crate) fn new(name: String, book: Book) -> Self {
        let (preview_tx, preview_rx) = mpsc::channel();
        let book = Arc::new(book);
        let (made, lower_made) = mpsc::channel();
        let of = book.clone();
        thread::spawn(move || made.send(Lower::of(&of)));
        let mut r = Self {
            name,
            book,
            part: Part::Messages,
            query: String::new(),
            shown: Vec::new(),
            open: None,
            open_shown: Vec::new(),
            limit: PAGE,
            previews: HashMap::new(),
            previews_for: None,
            in_view: None,
            heights: HashMap::new(),
            heights_width: 0.0,
            preview_gen: Arc::new(AtomicU64::new(0)),
            preview_tx,
            preview_rx,
            preview_ask: None,
            lower: None,
            lower_made: Some(lower_made),
        };
        r.refilter();
        r
    }

    fn rows(&self) -> &[[String; 2]] {
        match self.part {
            Part::Contacts => &self.book.contacts,
            Part::Calls => &self.book.calls,
            Part::Calendar => &self.book.events,
            Part::Messages => &[],
        }
    }

    /// A search is typed, but the lower-case copy it looks in is still being made.
    pub(crate) fn searching(&self) -> bool {
        self.lower.is_none() && !self.query.trim().is_empty()
    }

    /// Worked out when the part, search or conversation changes, not on every frame.
    pub(crate) fn refilter(&mut self) {
        let words: Vec<String> = self
            .query
            .split_whitespace()
            .map(str::to_lowercase)
            .collect();
        if !words.is_empty() && self.lower.is_none() {
            // Never waits for the worker on the window's thread: until its copy comes, nothing
            // shows, and the page asks again. Made here only if the worker failed.
            match self.lower_made.as_ref().map(mpsc::Receiver::try_recv) {
                Some(Err(mpsc::TryRecvError::Empty)) => {
                    self.shown.clear();
                    self.open_shown.clear();
                    self.in_view = None;
                    return;
                }
                Some(Ok(made)) => self.lower = Some(made),
                None | Some(Err(mpsc::TryRecvError::Disconnected)) => {
                    self.lower = Some(Lower::of(&self.book));
                }
            }
            self.lower_made = None;
        }
        // Every word is in one of the two texts.
        let hit = |a: &str, b: &str| words.iter().all(|w| a.contains(w) || b.contains(w));
        let lower = self.lower.as_ref().filter(|_| !words.is_empty());
        self.shown = match (self.part, lower) {
            (Part::Messages, None) => (0..self.book.threads.len())
                .filter(|&i| !self.book.threads[i].messages.is_empty())
                .collect(),
            (Part::Messages, Some(l)) => (0..self.book.threads.len())
                .filter(|&i| l.texts[i].iter().any(|text| hit(&l.who[i], text)))
                .collect(),
            (_, None) => (0..self.rows().len()).collect(),
            (part, Some(l)) => {
                let rows = match part {
                    Part::Contacts => &l.rows[0],
                    Part::Calls => &l.rows[1],
                    _ => &l.rows[2],
                };
                (0..rows.len())
                    .filter(|&i| hit(&rows[i][0], &rows[i][1]))
                    .collect()
            }
        };
        // On the other parts `shown` holds rows, not conversations.
        if self.part == Part::Messages && self.open.is_some_and(|i| !self.shown.contains(&i)) {
            self.open = None;
        }
        self.in_view = None;
        self.open_shown = self.open.map_or(Vec::new(), |i| match lower {
            None => (0..self.book.threads[i].messages.len()).collect(),
            Some(l) => (0..l.texts[i].len())
                .filter(|&m| hit(&l.who[i], &l.texts[i][m]))
                .collect(),
        });
    }

    fn open(&mut self, thread: usize) {
        self.open = Some(thread);
        self.limit = PAGE;
        self.heights.clear();
        self.refilter();
    }

    fn thread_list(&mut self, ui: &mut egui::Ui, t: &Tokens) {
        let mut clicked = None;
        egui::ScrollArea::vertical()
            .id_salt("threads")
            .auto_shrink(false)
            .show_rows(ui, ROW, self.shown.len(), |ui, range| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for &i in &self.shown[range] {
                    let th = &self.book.threads[i];
                    let preview = th.messages.last().map_or(String::new(), |m| {
                        let day = m.when.get(..10).unwrap_or(&m.when);
                        let first = m.text.lines().next().unwrap_or("Picture message");
                        format!("{day}  {first}")
                    });
                    if pick_row(ui, t, &th.who, &preview, self.open == Some(i)).clicked() {
                        clicked = Some(i);
                    }
                }
            });
        if let Some(i) = clicked {
            self.open(i);
        }
    }

    /// One conversation, newest at the bottom. Only the messages in view are drawn; the
    /// others take the height they had when last drawn, or a guess until then.
    fn thread(&mut self, ui: &mut egui::Ui, t: &Tokens, index: usize) {
        self.load_previews(ui.ctx(), index);
        let th = &self.book.threads[index];
        ui.add(egui::Label::new(RichText::new(&th.who).font(semibold(14.0))).truncate());
        let from = self.open_shown.len().saturating_sub(self.limit);
        if from > 0
            && ui
                .button(format!("Show earlier ({})", count(from)))
                .clicked()
        {
            self.limit += PAGE;
        }
        let rows = &self.open_shown[from..];
        let gap = ui.spacing().item_spacing.y;
        let (heights, in_view) = (&mut self.heights, &mut self.in_view);
        egui::ScrollArea::vertical()
            .id_salt(("thread", index))
            .auto_shrink(false)
            .stick_to_bottom(true)
            .show_viewport(ui, |ui, view| {
                ui.set_width(ui.available_width());
                let width = ui.available_width();
                if (self.heights_width - width).abs() > 0.5 {
                    heights.clear();
                    self.heights_width = width;
                }
                let bubble = (width * 0.8 - 24.0).max(120.0);
                let tops = row_tops(rows.iter().map(|&i| {
                    heights
                        .get(&i)
                        .copied()
                        .unwrap_or_else(|| guess_height(&th.messages[i], bubble))
                        + gap
                }));
                ui.set_height(tops.last().copied().unwrap_or(0.0));
                let near = egui::Rangef::new(view.min.y - VIEW_MARGIN, view.max.y + VIEW_MARGIN);
                let drawn = rows_in_view(&tops, near);
                *in_view = Some(rows[drawn.clone()].to_vec());
                let top = ui.max_rect().top();
                for at in drawn {
                    let i = rows[at];
                    let said = &th.messages[i];
                    let place = egui::Rect::from_min_size(
                        egui::pos2(ui.max_rect().left(), top + tops[at]),
                        vec2(width, f32::INFINITY),
                    );
                    let side = if said.me { Align::Max } else { Align::Min };
                    let fill = if said.me { t.info } else { t.surface };
                    let drew = ui.scope_builder(
                        egui::UiBuilder::new()
                            .max_rect(place)
                            .layout(Layout::top_down(side))
                            .id_salt(("message", i)),
                        |ui| {
                            egui::Frame::new()
                                .fill(fill)
                                .stroke(Stroke::new(1.0, t.line))
                                .corner_radius(8)
                                .inner_margin(egui::Margin::symmetric(12, 6))
                                .show(ui, |ui| {
                                    // Stays on its side's layout: the bubble then hugs what is
                                    // inside.
                                    ui.set_max_width(bubble);
                                    ui.spacing_mut().item_spacing.y = 2.0;
                                    let from = if said.me { "Me" } else { "Them" };
                                    ui.label(
                                        RichText::new(format!("{from}, {}", said.when))
                                            .color(t.muted)
                                            .size(12.0),
                                    );
                                    if !said.text.is_empty() {
                                        let text = egui::Label::new(&said.text);
                                        ui.add(text.wrap().halign(Align::Min));
                                    }
                                    for (name, path) in &said.files {
                                        attachment(ui, t, &self.previews, name, path.as_deref());
                                    }
                                });
                        },
                    );
                    heights.insert(i, drew.response.rect.height());
                }
            });
    }

    /// Takes in finished previews, and asks for those of the messages on screen whenever they
    /// change: another conversation, Show earlier, or a search.
    fn load_previews(&mut self, ctx: &egui::Context, index: usize) {
        let newest = self.preview_gen.load(Ordering::Relaxed);
        while let Ok((asked, path, image)) = self.preview_rx.try_recv() {
            if asked != newest {
                continue;
            }
            let texture = image.map(|img| {
                ctx.load_texture(path.to_string_lossy(), img, egui::TextureOptions::LINEAR)
            });
            self.previews.insert(path, texture);
        }
        let from = self.open_shown.len().saturating_sub(self.limit);
        let on_screen: Vec<usize> = match &self.in_view {
            Some(rows) => rows.clone(),
            None => {
                let drawn = &self.open_shown[from..];
                drawn[drawn.len().saturating_sub(FIRST_VIEW)..].to_vec()
            }
        };
        // The search words, not how many messages they find: two searches can find as many.
        let want = (index, self.limit, self.query.clone(), on_screen);
        if self.previews_for.as_ref() == Some(&want) {
            return;
        }
        if self.previews_for.as_ref().is_none_or(|(i, ..)| *i != index) {
            self.previews.clear();
        }
        let messages = &self.book.threads[index].messages;
        let rows = &want.3;
        let on_screen = preview_paths(messages, rows, &HashMap::<_, ()>::new());
        forget_thumbs(&mut self.previews, &on_screen, PREVIEWS_KEPT);
        let paths = preview_paths(messages, rows, &self.previews);
        self.previews_for = Some(want);
        let asked = self.preview_gen.fetch_add(1, Ordering::Relaxed) + 1;
        let ask = self.preview_ask.get_or_insert_with(|| {
            let (ask, asks) = mpsc::channel();
            let (tx, ctx, newest) = (
                self.preview_tx.clone(),
                ctx.clone(),
                self.preview_gen.clone(),
            );
            thread::spawn(move || make_previews(&asks, &tx, &ctx, &newest));
            ask
        });
        let _ = ask.send((asked, paths));
    }

    fn messages(&mut self, ui: &mut egui::Ui, t: &Tokens) {
        let wide = ui.available_width() >= 640.0;
        if wide
            && self.open.is_none()
            && let Some(&first) = self.shown.first()
        {
            self.open(first);
        }
        let area = ui.available_rect_before_wrap();
        if wide {
            let split = area.min.x + 280.0;
            ui.scope_builder(
                egui::UiBuilder::new().max_rect(area.with_max_x(split - 8.0)),
                |ui| self.thread_list(ui, t),
            );
            if let Some(i) = self.open {
                ui.scope_builder(
                    egui::UiBuilder::new().max_rect(area.with_min_x(split + 8.0)),
                    |ui| self.thread(ui, t, i),
                );
            }
        } else if let Some(i) = self.open {
            ui.scope_builder(egui::UiBuilder::new().max_rect(area), |ui| {
                if ui.link("All conversations").clicked() {
                    self.open = None;
                    self.refilter();
                    return;
                }
                self.thread(ui, t, i);
            });
        } else {
            ui.scope_builder(egui::UiBuilder::new().max_rect(area), |ui| {
                self.thread_list(ui, t)
            });
        }
        ui.advance_cursor_after_rect(area);
    }

    fn list(&mut self, ui: &mut egui::Ui, t: &Tokens) {
        let (rows, shown) = (self.rows(), &self.shown);
        egui::ScrollArea::vertical()
            .id_salt(self.part as u8)
            .auto_shrink(false)
            .show_rows(ui, ROW, shown.len(), |ui, range| {
                ui.spacing_mut().item_spacing.y = 0.0;
                let width = ui.available_width();
                for &i in &shown[range] {
                    let [title, details] = &rows[i];
                    let inner = ui.allocate_ui_with_layout(
                        vec2(width, ROW),
                        Layout::top_down(Align::Min),
                        |ui| {
                            ui.set_min_size(vec2(width, ROW));
                            ui.spacing_mut().interact_size.y = 20.0;
                            ui.add_space(6.0);
                            ui.add(egui::Label::new(title.as_str()).truncate());
                            ui.add(
                                egui::Label::new(
                                    RichText::new(details.as_str()).color(t.muted).size(12.0),
                                )
                                .truncate(),
                            );
                        },
                    );
                    ui.painter().hline(
                        inner.response.rect.x_range(),
                        inner.response.rect.bottom() - 0.5,
                        Stroke::new(1.0, t.line),
                    );
                }
            });
    }
}

/// The attachments of the messages on screen (`shown`) that have no preview yet, newest
/// first: those are at the bottom, where the conversation opens.
/// The preview worker: makes the pictures of the newest request, one at a time, until a newer
/// request comes or the page closes, which ends it.
fn make_previews(
    asks: &mpsc::Receiver<PreviewAsk>,
    tx: &mpsc::Sender<(u64, PathBuf, Option<egui::ColorImage>)>,
    ctx: &egui::Context,
    newest: &AtomicU64,
) {
    while let Ok(mut ask) = asks.recv() {
        // Requests that came while it worked: only the newest matters.
        while let Ok(newer) = asks.try_recv() {
            ask = newer;
        }
        let (asked, paths) = ask;
        for path in paths {
            if newest.load(Ordering::Relaxed) != asked {
                break;
            }
            // A picture that makes the decoder fail inside has no preview, and the rest do.
            let image = crate::jobs::caught(|| thumbnail(&path)).ok().flatten();
            if tx.send((asked, path, image)).is_err() {
                return;
            }
            ctx.request_repaint();
        }
    }
}

/// Where each row starts, from the rows' heights, and where the last ends.
fn row_tops(heights: impl Iterator<Item = f32>) -> Vec<f32> {
    let mut tops = vec![0.0];
    let mut y = 0.0;
    for h in heights {
        y += h;
        tops.push(y);
    }
    tops
}

/// The rows that reach into `view`, given where each starts (`tops`, as `row_tops` makes it).
fn rows_in_view(tops: &[f32], view: egui::Rangef) -> std::ops::Range<usize> {
    let rows = tops.len().saturating_sub(1);
    let first = tops[1..].partition_point(|&end| end <= view.min);
    let last = tops[..rows].partition_point(|&start| start < view.max);
    first.min(last)..last
}

/// A message's height before it is first drawn: its lines of text at about 7 points a letter,
/// and a preview and a name for each attachment.
fn guess_height(said: &crate::export::Said, width: f32) -> f32 {
    let per_line = ((width - 24.0) / 7.0).max(10.0) as usize;
    let lines: usize = said
        .text
        .lines()
        .map(|l| l.chars().count().div_ceil(per_line).max(1))
        .sum();
    12.0 + 16.0 + 18.0 * lines as f32 + 104.0 * said.files.len() as f32
}

fn preview_paths<T>(
    messages: &[crate::export::Said],
    shown: &[usize],
    known: &HashMap<PathBuf, T>,
) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = Vec::new();
    for &m in shown.iter().rev() {
        for path in messages[m].files.iter().filter_map(|f| f.1.as_ref()) {
            if !known.contains_key(path) && !paths.contains(path) {
                paths.push(path.clone());
            }
        }
    }
    paths
}

/// A picture message's attachment: a preview if it is a picture, and its name. Clicking the name
/// shows the file in its folder rather than opening it: the sender chose its type and name. Only
/// a picture this app could draw, named as one, opens.
fn attachment(
    ui: &mut egui::Ui,
    t: &Tokens,
    previews: &HashMap<PathBuf, Option<egui::TextureHandle>>,
    name: &str,
    path: Option<&Path>,
) {
    let Some(path) = path else {
        ui.add(egui::Label::new(name).wrap());
        return;
    };
    let mut clicked: Option<Show> = None;
    if let Some(Some(texture)) = previews.get(path) {
        let image = egui::Image::new(texture)
            .corner_radius(4)
            .sense(egui::Sense::click());
        let r = ui.add(image);
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
        ring(ui, &r, r.rect, 4, t);
        let (hint, act) = on_picture(path);
        let r = r.on_hover_cursor(egui::CursorIcon::PointingHand);
        if r.on_hover_text(hint).clicked() {
            clicked = Some(act);
        }
    }
    if ui.link(name).on_hover_text(IN_FOLDER).clicked() {
        clicked = Some(show_copy);
    }
    let failed = NOT_SHOWN.lock().ok().and_then(|n| match n.as_ref() {
        Some((p, why)) if p == path => Some(why.clone()),
        _ => None,
    });
    if let Some(why) = failed {
        ui.add(egui::Label::new(RichText::new(why).color(ui.visuals().error_fg_color)).wrap());
    }
    // A sealed file means nothing in Explorer, so a plain copy is made and shown instead.
    // Making it reads the whole file, maybe a long video: off the window's thread, one at a time.
    if let Some(act) = clicked {
        static OPENING: AtomicBool = AtomicBool::new(false);
        if !OPENING.swap(true, Ordering::Relaxed) {
            let path = path.to_path_buf();
            let ctx = ui.ctx().clone();
            thread::spawn(move || {
                // Cleared however the thread ends, so a failure never blocks the next click.
                struct Opened;
                impl Drop for Opened {
                    fn drop(&mut self) {
                        OPENING.store(false, Ordering::Relaxed);
                    }
                }
                let _opened = Opened;
                let shown = act(&path);
                if let Ok(mut n) = NOT_SHOWN.lock() {
                    *n = shown.err().map(|why| (path, why));
                }
                ctx.request_repaint();
            });
        }
    }
}

/// Shows an attachment in one way or another; Err says why not, in words for the user.
type Show = fn(&Path) -> Result<(), String>;

const IN_FOLDER: &str = "Show in folder";

/// What a click on a picture's preview does, and its hint: opens it when its name says it is a
/// picture. Any other is only shown in its folder: opening a file named "photo.bat" would run it.
fn on_picture(path: &Path) -> (&'static str, Show) {
    match super::picker::media(path) {
        Some(super::picker::Media::Photo) => ("Open the picture", open_picture),
        _ => (IN_FOLDER, show_copy),
    }
}

fn open_picture(path: &Path) -> Result<(), String> {
    super::picker::open_plain(path).map(|_| ())
}

/// The attachment last clicked that could not be shown, and why: said under it until a click on
/// any attachment works.
static NOT_SHOWN: std::sync::Mutex<Option<(PathBuf, String)>> = std::sync::Mutex::new(None);

/// Shows the file at `path` in its folder: a plain copy of it when it is sealed.
fn show_copy(path: &Path) -> Result<(), String> {
    let copy = store::open_copy(path, |_| Ok(())).map_err(|e| not_shown(&e))?;
    show_in_folder(&copy.path).map_err(|e| not_shown(&e))
}

/// Why an attachment could not be shown, in the words under it.
fn not_shown(e: &std::io::Error) -> String {
    match e.kind() {
        std::io::ErrorKind::NotFound => "This file is missing from the backup.".into(),
        _ => format!("This file could not be shown: {e}"),
    }
}

/// Opens the folder of `path` in Explorer with the file selected, without opening the file.
#[cfg(not(target_os = "linux"))]
fn show_in_folder(path: &Path) -> std::io::Result<()> {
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
fn show_in_folder(path: &Path) -> std::io::Result<()> {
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

/// A conversation in the list: its name and last message, and a bar and fill when open.
fn pick_row(ui: &mut egui::Ui, t: &Tokens, title: &str, note: &str, on: bool) -> egui::Response {
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), egui::Sense::click());
    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, title));
    if !ui.is_rect_visible(rect) {
        return r;
    }
    if on || r.hovered() {
        ui.painter().rect_filled(rect, 4, t.hover);
    }
    if on {
        let bar = Rect::from_min_size(rect.min + vec2(0.0, 12.0), vec2(3.0, ROW - 24.0));
        ui.painter().rect_filled(bar, 2, t.accent);
    }
    let text = |text: RichText| {
        egui::WidgetText::from(text).into_galley(
            ui,
            Some(egui::TextWrapMode::Truncate),
            rect.width() - 24.0,
            TextStyle::Body,
        )
    };
    let title = text(RichText::new(title).color(t.ink));
    let note = text(RichText::new(note).color(t.muted).size(12.0));
    ui.painter()
        .galley(rect.min + vec2(12.0, 6.0), title, t.ink);
    ui.painter()
        .galley(rect.min + vec2(12.0, 26.0), note, t.muted);
    if r.has_focus() {
        ui.painter()
            .rect_stroke(rect, 4, Stroke::new(2.0, t.ink), StrokeKind::Inside);
    }
    r
}

impl App {
    /// A saved backup's messages, contacts, calls and calendar, opened from Tools.
    pub(crate) fn read_page(&mut self, ui: &mut egui::Ui, t: &Tokens) {
        let Some(r) = &mut self.reading else { return };
        let mut back = false;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            back = ui.link("Tools").clicked();
            ui.label(RichText::new("›").color(t.muted));
            ui.add(egui::Label::new(&r.name).truncate());
        });
        ui.horizontal_wrapped(|ui| {
            let parts = [
                (
                    Part::Messages,
                    "Messages",
                    r.book.threads.iter().map(|t| t.messages.len()).sum(),
                ),
                (Part::Contacts, "Contacts", r.book.contacts.len()),
                (Part::Calls, "Calls", r.book.calls.len()),
                (Part::Calendar, "Calendar", r.book.events.len()),
            ];
            for (part, label, n) in parts {
                let text = format!("{label} {}", count(n));
                if ui.selectable_label(r.part == part, text).clicked() && r.part != part {
                    r.part = part;
                    r.refilter();
                }
            }
        });
        let search = egui::TextEdit::singleline(&mut r.query)
            .hint_text("Search")
            .desired_width(f32::INFINITY);
        if ui.add(search).changed() || r.searching() {
            r.refilter();
        }
        if r.searching() {
            // The worker making the lower-case copy cannot wake the window: look again soon.
            ui.ctx().request_repaint_after(Duration::from_millis(30));
        }
        let [contacts, calls, calendar, messages] = r.book.refused;
        let empty = match r.part {
            Part::Messages if r.book.threads.is_empty() && messages => {
                "The phone refused the messages, so this backup has none."
            }
            Part::Messages if r.book.threads.is_empty() => "This backup has no messages.",
            Part::Contacts if r.book.contacts.is_empty() && contacts => {
                "The phone refused the contacts, so this backup has none."
            }
            Part::Contacts if r.book.contacts.is_empty() => "This backup has no contacts.",
            Part::Calls if r.book.calls.is_empty() && calls => {
                "The phone refused the call history, so this backup has none."
            }
            Part::Calls if r.book.calls.is_empty() => "This backup has no call history.",
            Part::Calendar if r.book.events.is_empty() => match &r.book.note {
                Some(note) => note.as_str(),
                None if calendar => "The phone refused the calendar, so this backup has none.",
                None => "This backup has no calendar.",
            },
            _ if r.searching() => "Searching…",
            _ if r.shown.is_empty() => "Nothing matches your search.",
            _ => "",
        };
        if !empty.is_empty() {
            ui.label(empty);
        } else if r.part == Part::Messages {
            r.messages(ui, t);
        } else {
            r.list(ui, t);
        }
        if back {
            self.go(Tab::Tools);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::export::Thread;

    #[test]
    fn only_a_picture_named_as_one_opens() {
        let does = |name: &str| on_picture(Path::new(name)).0;

        assert_eq!(does("data/mms/PART_1.jpg"), "Open the picture");
        // Its first bytes may be a picture's, but Windows would run it.
        assert_eq!(does("data/mms/photo.bat"), IN_FOLDER);
        assert_eq!(does("data/mms/photo.jpg.exe"), IN_FOLDER);
    }

    /// Waits for the worker making the lower-case copy, and leaves the copy for `refilter` to
    /// take, as it would find it on a later frame.
    fn made(r: &mut Reading) {
        let copy = r.lower_made.take().unwrap().recv().unwrap();
        let (tx, rx) = mpsc::channel();
        tx.send(copy).unwrap();
        r.lower_made = Some(rx);
    }

    /// A fresh reading of one conversation with `Ann` holding `messages`, and a context.
    fn ann_reading(messages: Vec<crate::export::Said>) -> (Reading, egui::Context) {
        let book = Book {
            threads: vec![Thread {
                who: "Ann".into(),
                messages,
            }],
            contacts: Vec::new(),
            calls: Vec::new(),
            events: Vec::new(),
            refused: [false; 4],
            note: None,
        };
        let mut r = Reading::new(String::new(), book);
        made(&mut r);
        (r, egui::Context::default())
    }

    #[test]
    fn search_uses_the_lower_case_copy_made_when_the_backup_opened() {
        let row = |a: &str, b: &str| [a.to_string(), b.to_string()];
        let book = Book {
            threads: Vec::new(),
            contacts: vec![row("Ann Lee", "+1 555"), row("Bob", "bob@MAIL.example")],
            calls: Vec::new(),
            events: Vec::new(),
            refused: [false; 4],
            note: None,
        };
        let mut r = Reading::new(String::new(), book);
        assert!(r.lower.is_none() && r.lower_made.is_some());
        made(&mut r);

        r.part = Part::Contacts;
        r.query = "mail BOB".into();
        r.refilter();

        assert_eq!(r.shown, [1]);
        assert!(r.lower.is_some() && r.lower_made.is_none());
    }

    #[test]
    fn a_search_typed_before_the_lower_case_copy_is_made_waits_without_blocking() {
        let row = |a: &str, b: &str| [a.to_string(), b.to_string()];
        let book = Book {
            threads: Vec::new(),
            contacts: vec![row("Ann Lee", "+1 555"), row("Bob", "bob@MAIL.example")],
            calls: Vec::new(),
            events: Vec::new(),
            refused: [false; 4],
            note: None,
        };
        let mut r = Reading::new(String::new(), book);
        made(&mut r);
        // The copy is still being made: this test makes it, when it chooses.
        let (made, lower_made) = mpsc::channel();
        r.lower_made = Some(lower_made);

        r.part = Part::Contacts;
        r.query = "mail BOB".into();
        r.refilter();

        assert!(r.searching());
        assert!(r.shown.is_empty());

        made.send(Lower::of(&r.book)).unwrap();
        r.refilter();

        assert!(!r.searching());
        assert_eq!(r.shown, [1]);
    }

    #[test]
    fn previews_are_asked_again_for_new_search_words_and_old_ones_are_freed() {
        let said = |text: &str, file: &str| crate::export::Said {
            when: String::new(),
            me: false,
            text: text.into(),
            files: vec![(file.into(), Some(PathBuf::from(file)))],
        };
        let messages = vec![said("beach day", "a.jpg"), said("park day", "b.jpg")];
        let (mut r, ctx) = ann_reading(messages);
        let asked = |r: &Reading| r.preview_gen.load(Ordering::Relaxed);
        r.open(0);

        r.load_previews(&ctx, 0);
        r.load_previews(&ctx, 0);
        assert_eq!(asked(&r), 1);

        // Each search finds one message: a new count would not tell them apart.
        r.query = "beach".into();
        r.refilter();
        r.load_previews(&ctx, 0);
        r.query = "park".into();
        r.refilter();
        for n in 0..PREVIEWS_KEPT {
            r.previews
                .insert(PathBuf::from(format!("old{n}.jpg")), None);
        }
        r.previews.insert(PathBuf::from("b.jpg"), None);
        r.load_previews(&ctx, 0);

        assert_eq!(asked(&r), 3);
        assert_eq!(r.previews.len(), 1);
        assert!(r.previews.contains_key(Path::new("b.jpg")));
    }

    #[test]
    fn a_long_conversation_keeps_previews_only_near_the_view() {
        let messages = (0..PREVIEWS_KEPT + 100)
            .map(|n| crate::export::Said {
                when: String::new(),
                me: false,
                text: String::new(),
                files: vec![("p".into(), Some(PathBuf::from(format!("{n}.jpg"))))],
            })
            .collect();
        let (mut r, ctx) = ann_reading(messages);
        // The worker's requests come here instead.
        let (ask, asks) = mpsc::channel();
        r.preview_ask = Some(ask);
        r.open(0);
        r.load_previews(&ctx, 0);
        // Every message got its preview, then Show earlier was clicked.
        for n in 0..PREVIEWS_KEPT + 100 {
            r.previews.insert(PathBuf::from(format!("{n}.jpg")), None);
        }
        r.limit = PREVIEWS_KEPT + 100;

        r.load_previews(&ctx, 0);
        assert!(r.previews.len() <= PREVIEWS_KEPT);

        // Scrolled to the top: those are asked for, not the newest.
        r.in_view = Some(vec![0, 1, 2]);
        r.previews.clear();
        r.load_previews(&ctx, 0);
        let (_, paths) = asks.try_iter().last().unwrap();
        assert_eq!(paths, ["2.jpg", "1.jpg", "0.jpg"].map(PathBuf::from));
    }

    #[test]
    fn only_the_rows_that_reach_into_the_view_are_drawn() {
        let tops = row_tops([10.0; 5].into_iter());
        assert_eq!(tops, [0.0, 10.0, 20.0, 30.0, 40.0, 50.0]);
        assert_eq!(rows_in_view(&tops, egui::Rangef::new(25.0, 45.0)), 2..5);
        assert_eq!(rows_in_view(&tops, egui::Rangef::new(0.0, 10.0)), 0..1);
        assert_eq!(rows_in_view(&tops, egui::Rangef::new(-400.0, 1000.0)), 0..5);
        assert_eq!(rows_in_view(&tops, egui::Rangef::new(60.0, 90.0)), 5..5);
        assert_eq!(
            rows_in_view(&row_tops([].into_iter()), egui::Rangef::new(0.0, 9.0)),
            0..0
        );
    }

    #[test]
    fn an_attachment_that_cannot_be_copied_out_says_why() {
        let dir = std::env::temp_dir().join(format!("pb-attach-{}", std::process::id()));
        let gone = dir.join("photo.jpg.pbenc");

        assert_eq!(
            show_copy(&gone),
            Err("This file is missing from the backup.".to_string())
        );
        let other = std::io::Error::other("the disk is full");
        assert_eq!(
            not_shown(&other),
            "This file could not be shown: the disk is full"
        );
    }

    #[test]
    fn previews_are_made_only_for_messages_on_screen_newest_first() {
        let said = |file: &str| crate::export::Said {
            when: String::new(),
            me: false,
            text: String::new(),
            files: vec![(file.into(), Some(PathBuf::from(file)))],
        };
        let messages = [said("a.jpg"), said("b.jpg"), said("c.jpg"), said("d.jpg")];
        let mut known: HashMap<PathBuf, ()> = HashMap::new();
        known.insert(PathBuf::from("c.jpg"), ());
        // Messages 1 to 3 are drawn; c.jpg already has its preview.
        let paths = preview_paths(&messages, &[1, 2, 3], &known);
        assert_eq!(paths, [PathBuf::from("d.jpg"), PathBuf::from("b.jpg")]);
    }

    #[test]
    fn search_narrows_the_list_and_the_open_conversation() {
        let thread = |who: &str, texts: &[&str]| Thread {
            who: who.into(),
            messages: texts
                .iter()
                .map(|s| crate::export::Said {
                    when: String::new(),
                    me: false,
                    text: s.to_string(),
                    files: Vec::new(),
                })
                .collect(),
        };
        let mut r = Reading::new(
            String::new(),
            Book {
                threads: vec![
                    thread("Ann", &["Lunch today", "See you"]),
                    thread("Bob", &["Invoice"]),
                ],
                contacts: vec![["Ann".into(), "555".into()], ["Bob".into(), "777".into()]],
                calls: Vec::new(),
                events: Vec::new(),
                refused: [false; 4],
                note: None,
            },
        );
        made(&mut r);
        assert_eq!(r.shown, [0, 1]);
        r.open(0);
        assert_eq!(r.open_shown, [0, 1]);

        // Every word must match, in any letter case.
        r.query = "LUNCH today".into();
        r.refilter();
        assert_eq!(r.shown, [0]);
        assert_eq!(r.open_shown, [0]);

        // A conversation's name matches all its messages.
        r.query = "ann".into();
        r.refilter();
        assert_eq!(r.open_shown, [0, 1]);

        // The open conversation closes when the search leaves it out.
        r.query = "invoice".into();
        r.refilter();
        assert_eq!(r.shown, [1]);
        assert_eq!(r.open, None);
        assert!(r.open_shown.is_empty());

        // Searching another part leaves the open conversation alone.
        r.query.clear();
        r.refilter();
        r.open(0);
        r.part = Part::Contacts;
        r.query = "777".into();
        r.refilter();
        assert_eq!(r.shown, [1]);
        assert_eq!(r.open, Some(0));
    }
}
