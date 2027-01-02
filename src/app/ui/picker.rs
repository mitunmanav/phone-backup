use super::previews::{Queue, Room};
use super::thumbs::{large, tile_picture, video_picture};
use crate::*;

/// What the file picker's worker sends back.
pub(crate) enum Found {
    List(Result<Box<FoundList>, String>),
    Thumb(PathBuf, Option<egui::ColorImage>),
}

/// A backup's files, with the work that needs no window done on the worker as it reads them.
pub(crate) struct FoundList {
    pub(crate) listing: restore::Listing,
    pub(crate) made: Made,
}

/// What is worked out from a list of files once: a backup of 100,000 files would otherwise
/// freeze the window as the list arrives.
pub(crate) struct Made {
    /// `restore::flags` of each file.
    pub(crate) flags: Vec<u8>,
    /// Each file's real name on the phone, in the same order as the list.
    pub(crate) names: Vec<String>,
    /// Each file's real folder on the phone, in the same order as the list.
    pub(crate) folders: Vec<String>,
    /// Each folder of the list with how many files it holds.
    pub(crate) dirs: Vec<(String, usize)>,
    /// The places of the files shown, in the order `by`.
    pub(crate) rows: Vec<usize>,
    /// The order `rows` is in.
    pub(crate) by: Sort,
    /// Every file of the list, ticked when nothing else was.
    pub(crate) every: HashSet<PathBuf>,
}

impl Made {
    fn of(
        list: &[(PathBuf, u64, i64)],
        remotes: &[String],
        root: &Path,
        by: Sort,
        now: i64,
    ) -> Self {
        let (names, folders) = places(list, remotes, root);
        let mut rows = files_in(&folders, None);
        sort_rows(&mut rows, list, &names, by);
        Self {
            flags: restore::flags(list, now),
            dirs: folders_of(&folders),
            names,
            folders,
            rows,
            by,
            every: list.iter().map(|(f, ..)| f.clone()).collect(),
        }
    }
}

/// The open "Choose files" dialog. Dropping it ends its worker thread.
pub(crate) struct Picker {
    pub(crate) folder: PathBuf,
    /// None while the worker reads the backup.
    pub(crate) files: Option<Listed>,
    /// What the list leaves out because it could not be read.
    pub(crate) note: Option<String>,
    /// Each file's real name on the phone, in the same order as the list.
    pub(crate) names: Vec<String>,
    /// Each file's real folder on the phone, in the same order as the list.
    pub(crate) folders: Vec<String>,
    /// `restore::flags` of each file.
    pub(crate) flags: Vec<u8>,
    pub(crate) chosen: Ticked,
    /// How many ticked files have each of `FLAGS`, and the count of tick changes and of flags
    /// it was worked out at.
    pub(crate) flagged: Option<((u64, usize), [usize; 4])>,
    /// None: not a picture this app can show.
    pub(crate) thumbs: HashMap<PathBuf, Option<egui::TextureHandle>>,
    /// The rows last asked for, so the worker hears only of changes.
    pub(crate) asked: Vec<PathBuf>,
    pub(crate) ask: mpsc::Sender<Vec<PathBuf>>,
    pub(crate) rx: mpsc::Receiver<Found>,
    /// Choosing files to delete from the phone, not to restore.
    pub(crate) delete: bool,
    /// Each folder of the list with how many files it holds, worked out once.
    pub(crate) dirs: Vec<(String, usize)>,
    /// The folder whose files are shown; None shows them all.
    pub(crate) dir: Option<String>,
    /// The files shown, as places in the list.
    pub(crate) rows: Vec<usize>,
    /// The picture shown large: None while it is read, Some(None) when it cannot be shown.
    pub(crate) big: Option<(PathBuf, Option<Option<egui::TextureHandle>>)>,
    /// Choosing single files on the phone to back up: the list is the phone's, as its sizes were
    /// read, with paths inside its storage and no previews.
    pub(crate) phone: bool,
    /// Why the last file asked to open did not: shown under the top bar.
    pub(crate) said: Option<String>,
    /// The phone file being copied to this computer to be opened.
    pub(crate) fetch: Option<Fetch>,
    /// Phone files already copied here, by their place on the phone.
    pub(crate) fetched: HashMap<PathBuf, PathBuf>,
    /// Folders of copies made for opening, deleted when the picker closes.
    pub(crate) copies: Vec<PathBuf>,
    /// The place in `rows` of the file last ticked or unticked by a click: Shift+click ticks from
    /// there.
    pub(crate) anchor: Option<usize>,
    /// While a drag across tiles goes on: whether it ticks or unticks them.
    pub(crate) paint: Option<bool>,
    /// The order the files are shown in.
    pub(crate) sort: Sort,
}

/// The files ticked in the picker. Every change is counted, so what is worked out from the
/// ticks is worked out again only after one.
#[derive(Default)]
pub(crate) struct Ticked {
    set: HashSet<PathBuf>,
    changes: u64,
}

impl std::ops::Deref for Ticked {
    type Target = HashSet<PathBuf>;
    fn deref(&self) -> &HashSet<PathBuf> {
        &self.set
    }
}

impl From<HashSet<PathBuf>> for Ticked {
    fn from(set: HashSet<PathBuf>) -> Self {
        Self { set, changes: 0 }
    }
}

impl Ticked {
    pub(crate) fn insert(&mut self, path: PathBuf) {
        self.changes += u64::from(self.set.insert(path));
    }

    pub(crate) fn remove(&mut self, path: &Path) {
        self.changes += u64::from(self.set.remove(path));
    }

    pub(crate) fn extend(&mut self, paths: impl IntoIterator<Item = PathBuf>) {
        for path in paths {
            self.insert(path);
        }
    }

    /// Ticks exactly `set`.
    pub(crate) fn replace(&mut self, set: HashSet<PathBuf>) {
        self.set = set;
        self.changes += 1;
    }

    pub(crate) fn into_set(self) -> HashSet<PathBuf> {
        self.set
    }
}

/// How many ticked files of `list` have each of `FLAGS`. Worked out again only when the ticks
/// or the flags change, not on every frame: a list can hold 100,000 files.
fn flag_counts(p: &mut Picker, list: &[(PathBuf, u64, i64)]) -> [usize; 4] {
    let now = (p.chosen.changes, p.flags.len());
    if let Some((at, counts)) = p.flagged
        && at == now
    {
        return counts;
    }
    let mut counts = [0; 4];
    for ((path, ..), f) in list.iter().zip(&p.flags) {
        if p.chosen.contains(path) {
            for (n, (bit, _)) in FLAGS.iter().enumerate() {
                counts[n] += usize::from(f & bit != 0);
            }
        }
    }
    p.flagged = Some((now, counts));
    counts
}

/// Thumbnails kept loaded at most, beyond those on screen: scrolling through 100,000 photos
/// must not keep them all in memory.
const THUMBS_KEPT: usize = 400;

/// A tile of the picker's grid, and the room for its name under it.
const TILE: f32 = 112.0;
const TILE_NAME: f32 = 20.0;

/// The real phone name and phone folder of each file of `list`, using `remotes` where known.
fn places(
    list: &[(PathBuf, u64, i64)],
    remotes: &[String],
    root: &Path,
) -> (Vec<String>, Vec<String>) {
    list.iter()
        .enumerate()
        .map(|(i, (local, ..))| {
            let remote = remotes.get(i).map(String::as_str).filter(|r| !r.is_empty());
            place_of(local, remote, root)
        })
        .unzip()
}

fn path_parts(path: &Path) -> Vec<String> {
    path.components()
        .filter_map(|c| match c {
            std::path::Component::Normal(part) => Some(part.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect()
}

/// The storage folder of a backup a local path lies in, without `history/<run>/`, and the
/// parts inside it.
fn storage_place(local: &Path, root: &Path) -> Option<(String, Vec<String>)> {
    let root = restore::backup_root(root);
    let ours = |s: &str| s == "files" || s.starts_with("sdcard_") || s.starts_with("storage_");
    let mut parts = match local.strip_prefix(root) {
        Ok(rel) => path_parts(rel),
        Err(_) => path_parts(local),
    };
    if parts.first().map(String::as_str) == Some(crate::library::HISTORY) && parts.len() >= 3 {
        parts.drain(..2);
    }
    if !parts.first().is_some_and(|s| ours(s)) {
        let at = parts.iter().position(|s| ours(s))?;
        parts.drain(..at);
    }
    let (top, rest) = parts.split_first()?;
    Some((top.clone(), rest.to_vec()))
}

fn local_shown_name(file: &str) -> String {
    store::plain_path(Path::new(file))
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| file.to_string())
}

/// The real name and folder inside its storage of `remote`, for the storage folder `top`.
fn remote_place(top: &str, remote: &str) -> (String, String) {
    let (folder, name) = remote.rsplit_once('/').unwrap_or(("", remote));
    let base = match top {
        "files" => Some("/sdcard".to_string()),
        top if top.starts_with("sdcard_") => Some(format!("/storage/{}", &top[7..])),
        top if top.starts_with("storage_") => Some(format!("/storage/{}", &top[8..])),
        _ => None,
    };
    let inner = match base {
        Some(base) if folder == base => String::new(),
        Some(base) => folder
            .strip_prefix(&format!("{base}/"))
            .unwrap_or(folder)
            .to_string(),
        None => folder.to_string(),
    };
    (name.to_string(), inner)
}

fn place_of(local: &Path, remote: Option<&str>, root: &Path) -> (String, String) {
    let Some((top, rest)) = storage_place(local, root) else {
        let folder = local
            .parent()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let name = local
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        return (name, folder);
    };
    let (local_file, local_folder) = match rest.split_last() {
        Some((file, folder)) => (file.as_str(), folder.join("/")),
        None => ("", String::new()),
    };
    let (name, inner) = match remote {
        Some(remote) => remote_place(&top, remote),
        None => (local_shown_name(local_file), local_folder),
    };
    let key = if inner.is_empty() {
        top
    } else {
        format!("{top}/{inner}")
    };
    (name, key)
}

/// Each folder holding files, in order, with how many files it holds itself.
fn folders_of(folders: &[String]) -> Vec<(String, usize)> {
    let mut held = std::collections::BTreeMap::<String, usize>::new();
    for folder in folders {
        *held.entry(folder.clone()).or_default() += 1;
    }
    held.into_iter().collect()
}

/// The places in `list` of the files right in `dir`, or of every file.
fn files_in(folders: &[String], dir: Option<&str>) -> Vec<usize> {
    (0..folders.len())
        .filter(|&i| dir.is_none_or(|d| folders[i] == d))
        .collect()
}

/// A folder of the list as the user knows it from the phone: its storage, but for the phone's own,
/// and the folder in it. One outside those is shown as it is.
fn dir_name(folder: &str) -> String {
    let (top, inner) = folder.split_once('/').unwrap_or((folder, ""));
    // The colon tells a card from a folder of the phone called "SD card".
    let storage = if top == "files" {
        String::new()
    } else if let Some(card) = top.strip_prefix("sdcard_") {
        format!("SD card {card}")
    } else if let Some(name) = top.strip_prefix("storage_") {
        name.to_string()
    } else {
        return folder.to_string();
    };
    let shown = match (storage.is_empty(), inner.is_empty()) {
        (true, true) => return "Not in a folder".into(),
        (true, false) => inner.to_string(),
        (false, true) => format!("{storage}: not in a folder"),
        (false, false) => format!("{storage}: {inner}"),
    };
    shown.replace('/', std::path::MAIN_SEPARATOR_STR)
}

/// The file name's extension without its leading dot, as `Path::extension` reads it.
fn extension(name: &str) -> Option<&str> {
    let (stem, ext) = name.rsplit_once('.')?;
    (!stem.is_empty()).then_some(ext)
}

/// What a file holds, by its name, for the button on its tile.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Media {
    Photo,
    Video,
    Music,
}

const PHOTOS: &[&str] = &[
    "jpg", "jpeg", "png", "webp", "gif", "bmp", "heic", "heif", "avif", "dng", "tif", "tiff",
];
const VIDEOS: &[&str] = &[
    "mp4", "m4v", "mov", "3gp", "3g2", "mkv", "webm", "avi", "wmv",
];
const MUSIC: &[&str] = &[
    "mp3", "m4a", "aac", "wav", "ogg", "oga", "opus", "flac", "amr", "wma", "mid", "midi",
];

/// A photo, video or music file by its own name's type (a protected file's name without its
/// added ending); None for anything else, which is never opened: "photo.bat" would run.
pub(super) fn media(path: &Path) -> Option<Media> {
    let ext = store::plain_path(path)
        .extension()?
        .to_string_lossy()
        .to_lowercase();
    let is = |list: &[&str]| list.contains(&ext.as_str());
    if is(PHOTOS) {
        Some(Media::Photo)
    } else if is(VIDEOS) {
        Some(Media::Video)
    } else if is(MUSIC) {
        Some(Media::Music)
    } else {
        None
    }
}

/// One file of the grid: its picture or its type, a tick in the corner, its name under it.
/// A click ticks it. A photo, video or music file has a button in the other corner that returns
/// it with what it is, to be opened.
fn tile(
    ui: &mut egui::Ui,
    t: &Tokens,
    p: &mut Picker,
    (path, bytes, _): &(PathBuf, u64, i64),
    i: usize,
    wanted: &mut Vec<PathBuf>,
    at: usize,
) -> Option<Act> {
    let (rect, resp) =
        ui.allocate_exact_size(vec2(TILE, TILE + TILE_NAME), egui::Sense::click_and_drag());
    let img = Rect::from_min_size(rect.min, vec2(TILE, TILE));
    if let Some(Some(tex)) = p.thumbs.get(path) {
        egui::Image::new(tex).corner_radius(6).paint_at(ui, img);
    } else {
        if !p.thumbs.contains_key(path) && !p.phone {
            wanted.push(path.clone());
        }
        // Not a picture, or not ready yet: its type instead.
        ui.painter()
            .rect(img, 6, t.bg, Stroke::new(1.0, t.line), StrokeKind::Inside);
        let name = p.names.get(i).map(String::as_str).unwrap_or_default();
        let ext: String = extension(name)
            .map(str::to_uppercase)
            .unwrap_or_default()
            .chars()
            .take(4)
            .collect();
        ui.painter().text(
            img.center(),
            Align2::CENTER_CENTER,
            ext,
            FontId::proportional(16.0),
            t.muted,
        );
    }
    let on = p.chosen.contains(path);
    let name = p.names.get(i).cloned().unwrap_or_default();
    // Read out as a tick box with its file name; Tab shows where it is.
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, on, &name));
    ring(ui, &resp, img, 6, t);
    let tick = img.min + vec2(16.0, 16.0);
    if on {
        ui.painter()
            .rect_stroke(img, 6, Stroke::new(2.5, t.accent), StrokeKind::Inside);
        badge(ui, t, tick, 1.0);
    } else {
        ui.painter()
            .circle_filled(tick, 10.0, t.bg.gamma_multiply(0.85));
        ui.painter()
            .circle_stroke(tick, 10.0, Stroke::new(1.5, t.muted));
    }
    // Added after the tile, so it is on top: a click on it opens and does not tick.
    let kind = media(path);
    let open = kind
        .map(|kind| {
            let (glyph, hint) = match kind {
                Media::Photo => (EXPAND, "Look closer"),
                Media::Video => (EXPAND, "Play it"),
                Media::Music => (PLAY, "Play it"),
            };
            let c = img.max - vec2(18.0, 18.0);
            let open = open_button(ui, t, resp.id, c, glyph, hint);
            // Every file has this button: a screen reader says whose it is.
            let said = format!("{hint}: {name}");
            open.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &said));
            open
        })
        .is_some_and(|r| r.clicked());
    put(
        ui,
        egui::pos2(img.left() + 2.0, img.bottom() + 3.0),
        Align2::LEFT_TOP,
        txt(&name, 12.0, 400.0, t.ink),
        TILE - 4.0,
    );
    // Why it may not be worth restoring, its size and where it is, on pointing.
    let why: Vec<_> = FLAGS
        .iter()
        .filter(|(bit, _)| p.flags.get(i).is_some_and(|f| f & bit != 0))
        .map(|(_, word)| *word)
        .collect();
    let mut about = format!(
        "{name}\n{} in {}",
        size(*bytes),
        dir_name(p.folders.get(i).map(String::as_str).unwrap_or_default())
    );
    if !why.is_empty() {
        let why = why.join(", ");
        about += &format!("\n{}{}.", why[..1].to_uppercase(), &why[1..]);
    }
    if open && let Some(kind) = kind {
        return Some(Act::Open(path.clone(), kind));
    }
    let resp = resp.on_hover_text(about);
    let tick = |p: &mut Picker, on: bool| {
        if on {
            p.chosen.insert(path.clone());
        } else {
            p.chosen.remove(path);
        }
    };
    // A drag ticks, or unticks, each tile it passes, as it did the one it began on.
    if resp.drag_started() {
        p.paint = Some(!on);
        tick(p, !on);
    }
    let over = ui
        .ctx()
        .pointer_interact_pos()
        .is_some_and(|at| rect.contains(at));
    if let Some(paint) = p.paint
        && over
    {
        tick(p, paint);
    }
    if resp.clicked() {
        if ui.input(|i| i.modifiers.shift) && p.anchor.is_some() {
            return Some(Act::Range(at));
        }
        tick(p, !on);
        p.anchor = Some(at);
    }
    None
}

/// What a click on a tile asks for beyond ticking it.
enum Act {
    /// Open this file, which is this.
    Open(PathBuf, Media),
    /// Shift+click: tick or untick every file from the last one clicked to this place in the
    /// rows.
    Range(usize),
}

/// Ticks (or with `on` false, unticks) the files from place `from` to place `to` of `rows`,
/// either way round.
fn tick_range(
    chosen: &mut Ticked,
    rows: &[usize],
    list: &[(PathBuf, u64, i64)],
    (from, to): (usize, usize),
    on: bool,
) {
    let (a, b) = (from.min(to), from.max(to).min(rows.len().saturating_sub(1)));
    for &i in rows.get(a..=b).unwrap_or_default() {
        if on {
            chosen.insert(list[i].0.clone());
        } else {
            chosen.remove(&list[i].0);
        }
    }
}

/// Segoe Fluent's "full screen" and "play" icons.
const EXPAND: &str = "\u{E740}";
const PLAY: &str = "\u{E768}";

/// A round button centred on `c`, `r` points across its middle, drawn over whatever is there.
fn round_button(
    ui: &mut egui::Ui,
    t: &Tokens,
    id: egui::Id,
    (c, r): (egui::Pos2, f32),
    glyph: &str,
    hint: &str,
) -> egui::Response {
    // The hit area is a little larger than the circle drawn.
    let resp = ui.interact(
        Rect::from_center_size(c, vec2(2.0 * r + 4.0, 2.0 * r + 4.0)),
        id,
        egui::Sense::click(),
    );
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, hint));
    let fill = if resp.hovered() {
        t.accent
    } else {
        t.bg.gamma_multiply(0.85)
    };
    let ink = if resp.hovered() { t.on_accent } else { t.ink };
    ring(
        ui,
        &resp,
        Rect::from_center_size(c, vec2(2.0 * r, 2.0 * r)),
        r as u8,
        t,
    );
    ui.painter().circle_filled(c, r, fill);
    icon(ui, c, glyph, r, ink);
    resp.on_hover_text(hint)
}

/// The button on a tile that opens its file.
fn open_button(
    ui: &mut egui::Ui,
    t: &Tokens,
    tile: egui::Id,
    c: egui::Pos2,
    glyph: &str,
    hint: &str,
) -> egui::Response {
    round_button(ui, t, tile.with("open"), (c, 14.0), glyph, hint)
}

/// Segoe Fluent's arrows.
const BEFORE: &str = "\u{E76B}";
const AFTER: &str = "\u{E76C}";

/// The photo before (or with `forward`, after) `at` among the files shown, skipping the files
/// that are not photos.
fn neighbour(
    rows: &[usize],
    list: &[(PathBuf, u64, i64)],
    here: usize,
    forward: bool,
) -> Option<PathBuf> {
    let photo = |i: &&usize| media(&list[**i].0) == Some(Media::Photo);
    let found = if forward {
        rows[here + 1..].iter().find(photo)
    } else {
        rows[..here].iter().rev().find(photo)
    };
    found.map(|&i| list[i].0.clone())
}

/// The photo chosen in the grid as large as the window allows, with its tick, the way back, and
/// arrows to the photos before and after it. A photo this app cannot draw can open in Photos.
fn big_view(
    ui: &mut egui::Ui,
    t: &Tokens,
    p: &mut Picker,
    list: &[(PathBuf, u64, i64)],
    seen: &mut Seen,
) {
    let Some((path, read)) = &p.big else { return };
    let path = path.clone();
    // Its place among the files shown, looked for once a frame.
    let here = p.rows.iter().position(|&i| list[i].0 == path);
    let mut back = false;
    let unshown = matches!(read, Some(None));
    let bar = vec2(ui.available_width(), HIT);
    let row = Layout::left_to_right(Align::Center);
    let name = here.and_then(|at| p.names.get(p.rows[at]));
    let name = name.cloned().unwrap_or_default();
    let mut tick = |ui: &mut egui::Ui| {
        let mut on = p.chosen.contains(&path);
        if ui.checkbox(&mut on, name.as_str()).changed() {
            if on {
                p.chosen.insert(path.clone());
            } else {
                p.chosen.remove(&path);
            }
        }
    };
    // A narrow window gives the photo's name a line of its own.
    let narrow = bar.x < 560.0;
    ui.allocate_ui_with_layout(bar, row, |ui| {
        back = quiet(ui, t, "Back to the files", true).clicked();
        if !narrow {
            ui.add_space(8.0);
            tick(ui);
        }
        if unshown && quiet(ui, t, "Open in Photos", true).clicked() {
            seen.outside = Some(path.clone());
        }
    });
    if narrow {
        ui.allocate_ui_with_layout(vec2(bar.x, 24.0), row, tick);
    }
    ui.add_space(8.0);
    let room = ui.available_rect_before_wrap();
    ui.allocate_rect(room, egui::Sense::hover());
    // Room on each side for the arrows.
    let frame = room.shrink2(vec2(64.0, 0.0));
    match read {
        None => {
            ui.put(
                Rect::from_center_size(frame.center(), vec2(220.0, 24.0)),
                |ui: &mut egui::Ui| {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Opening the picture…");
                    })
                    .response
                },
            );
        }
        Some(None) => {
            ui.painter().text(
                frame.center(),
                Align2::CENTER_CENTER,
                "This picture cannot be shown here.",
                FontId::proportional(14.0),
                t.muted,
            );
        }
        Some(Some(tex)) => {
            let fit = tex.size_vec2()
                * (frame.width() / tex.size_vec2().x)
                    .min(frame.height() / tex.size_vec2().y)
                    .min(1.0);
            let at = Rect::from_center_size(frame.center(), fit);
            egui::Image::new(tex).corner_radius(6).paint_at(ui, at);
        }
    }
    let id = ui.scope_id().with("picker steps");
    let mut go = |forward: bool, key: egui::Key, c: egui::Pos2, glyph: &str, hint: &str| {
        let to = neighbour(&p.rows, list, here?, forward)?;
        let pressed = ui
            .ctx()
            .input_mut(|i| i.consume_key(egui::Modifiers::NONE, key));
        let clicked = round_button(ui, t, id.with(forward), (c, 22.0), glyph, hint).clicked();
        (pressed || clicked).then_some(to)
    };
    let mid = room.center().y;
    let before = go(
        false,
        egui::Key::ArrowLeft,
        egui::pos2(room.left() + 26.0, mid),
        BEFORE,
        "The photo before",
    );
    let after = go(
        true,
        egui::Key::ArrowRight,
        egui::pos2(room.right() - 26.0, mid),
        AFTER,
        "The photo after",
    );
    if let Some(to) = before.or(after) {
        seen.want_big = Some(to);
    }
    if back {
        p.big = None;
    }
}

/// Room between the window's edge and the picker's contents.
const EDGE: f32 = 16.0;
/// Narrower than this, the choosing tools go on a row under the title instead of beside it.
const ONE_BAR: f32 = 900.0;
/// Narrower than this, the folders are a drop-down above the grid instead of a list beside it.
const NARROW: f32 = 560.0;
/// The shortest the grid gets, on the smallest window.
const MIN_GRID: f32 = 120.0;
/// Room between tiles.
const GAP: f32 = 8.0;

/// What a frame of the grid saw: the files in view, the previews still wanted for them, and a
/// file clicked to be shown large.
#[derive(Default)]
struct Seen {
    shown: Vec<PathBuf>,
    wanted: Vec<PathBuf>,
    want_big: Option<PathBuf>,
    /// A file to open in the program Windows has for it.
    outside: Option<PathBuf>,
    /// Cancel was clicked on the copy from the phone.
    cancel: bool,
}

/// The folder list's width, or None when it is a drop-down instead, and the grid's width, for a
/// picker `full` points wide.
fn sides(full: f32) -> (Option<f32>, f32) {
    if full < NARROW {
        (None, full)
    } else {
        let side = (full * 0.22).clamp(150.0, 240.0);
        // The line between them and the room on each side of it.
        (Some(side), full - side - 20.0)
    }
}

/// How many tiles fit side by side in a grid `width` points wide: at least one.
fn columns(width: f32) -> usize {
    ((width + GAP) / (TILE + GAP)).floor().max(1.0) as usize
}

/// Select all, Select none and how many are chosen. Both buttons act on the files shown: all of
/// them, or one folder's. `rtl`: laid out from the right, as beside the title.
fn select_tools(
    ui: &mut egui::Ui,
    t: &Tokens,
    p: &mut Picker,
    list: &[(PathBuf, u64, i64)],
    rtl: bool,
) {
    let chosen = egui::Label::new(
        RichText::new(format!(
            "{} of {} chosen",
            count(p.chosen.len()),
            files(list.len())
        ))
        .color(t.muted),
    )
    // Kept whole: on a narrow window it moves under the buttons instead.
    .wrap_mode(egui::TextWrapMode::Extend);
    let (all, none) = if rtl {
        ui.add(chosen);
        ui.add_space(8.0);
        let none = quiet(ui, t, "Select none", true).clicked();
        (quiet(ui, t, "Select all", true).clicked(), none)
    } else {
        let all = quiet(ui, t, "Select all", true).clicked();
        let none = quiet(ui, t, "Select none", true).clicked();
        ui.add(chosen);
        (all, none)
    };
    if all {
        p.chosen.extend(p.rows.iter().map(|&i| list[i].0.clone()));
    }
    if none {
        for &i in &p.rows {
            p.chosen.remove(&list[i].0);
        }
    }
}

/// Why the last file asked to open did not, under the top bar.
fn said(ui: &mut egui::Ui, t: &Tokens, p: &Picker, seen: &mut Seen) {
    if let Some(why) = &p.said {
        ui.add(egui::Label::new(RichText::new(why).color(t.error)).wrap());
    }
    if let Some(f) = &p.fetch {
        seen.cancel |= fetching(ui, t, f);
    }
}

/// A phone file being copied to this computer, to be opened once it is here.
pub(crate) struct Fetch {
    /// Its place on the phone, as the picker lists it.
    key: PathBuf,
    /// Where it is copied to.
    to: PathBuf,
    total: u64,
    /// A photo to show large, not a file to open in another program.
    large: bool,
    /// Set to end the copy.
    stop: Arc<std::sync::atomic::AtomicBool>,
}

/// How far the copy of a phone file has come, with Cancel; true when Cancel was clicked.
fn fetching(ui: &mut egui::Ui, t: &Tokens, f: &Fetch) -> bool {
    let came = fs::metadata(&f.to).map_or(0, |m| m.len());
    let name = f
        .key
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    // Read again often: the copy runs on its own, and its file grows as it comes.
    ui.ctx()
        .request_repaint_after(std::time::Duration::from_millis(100));
    ui.horizontal(|ui| {
        let cancel = quiet(ui, t, "Cancel", true).clicked();
        ui.add(
            egui::ProgressBar::new(came as f32 / f.total.max(1) as f32)
                .desired_width(160.0)
                .fill(t.accent),
        );
        ui.add(
            egui::Label::new(
                RichText::new(format!("Copying {name} from the phone…")).color(t.muted),
            )
            .truncate(),
        );
        cancel
    })
    .inner
}

/// Free room kept on the drive beyond a copy made for opening.
const ROOM: u64 = 64 << 20;

/// Why a copy of `need` bytes cannot be made in the temporary folder, or None when it can.
fn no_room(need: u64) -> Option<String> {
    disk::free_on(&std::env::temp_dir())
        .is_some_and(|free| free < need + ROOM)
        .then(|| {
            format!(
                "There is not enough free space to open it: it needs {} free.",
                size(need + ROOM)
            )
        })
}

/// Opens a photo, video or music file in the program Windows has for it; never any other file.
/// A protected file is opened from a plain copy, when its drive has room for one: the folder of
/// that copy is returned, to be deleted later. Err in words for the user.
pub(super) fn open_plain(path: &Path) -> Result<Option<PathBuf>, String> {
    if media(path).is_none() {
        return Err("Only photos, videos and music open from here.".into());
    }
    let room = |len| match no_room(len) {
        Some(why) => Err(std::io::Error::new(std::io::ErrorKind::StorageFull, why)),
        None => Ok(()),
    };
    let opened = store::open_copy(path, room).map_err(|e| match e.kind() {
        std::io::ErrorKind::StorageFull => e.to_string(),
        _ => format!("It could not be opened: {e}"),
    })?;
    phone::start_alone(phone::explorer().arg(&opened.path))
        .map_err(|e| format!("It could not be opened: {e}"))?;
    Ok(opened.folder)
}

/// The order the picker shows its files in.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) enum Sort {
    /// By file name, A to Z.
    #[default]
    Name,
    /// Newest first.
    Date,
    /// Largest first.
    Size,
    /// By type, then name.
    Type,
}

impl Sort {
    fn words(self) -> &'static str {
        match self {
            Sort::Name => "Name",
            Sort::Date => "Newest first",
            Sort::Size => "Largest first",
            Sort::Type => "Type",
        }
    }
}

/// A file's name for sorting: in any case, and with its numbers by their size, so "2" comes
/// before "10".
fn by_number(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 8);
    let mut digits = String::new();
    for c in name.to_lowercase().chars().chain([' ']) {
        if c.is_ascii_digit() {
            digits.push(c);
            continue;
        }
        if !digits.is_empty() {
            // A longer number is a larger one, so its length goes first.
            let number = digits.trim_start_matches('0');
            out += &format!("{:03}{number}", number.len());
            digits.clear();
        }
        out.push(c);
    }
    out
}

/// Puts `rows`, places in `list`, in the order `by`, by the names shown. Files that tie keep the
/// list's order.
fn sort_rows(rows: &mut [usize], list: &[(PathBuf, u64, i64)], names: &[String], by: Sort) {
    use std::cmp::Reverse;
    let name = |i: usize| names.get(i).map(|n| by_number(n)).unwrap_or_default();
    let kind = |i: usize| {
        names
            .get(i)
            .and_then(|n| extension(n))
            .map(str::to_lowercase)
            .unwrap_or_default()
    };
    match by {
        Sort::Name => rows.sort_by_cached_key(|&i| (name(i), i)),
        Sort::Date => rows.sort_by_key(|&i| (Reverse(list[i].2), i)),
        Sort::Size => rows.sort_by_key(|&i| (Reverse(list[i].1), i)),
        Sort::Type => rows.sort_by_cached_key(|&i| (kind(i), name(i), i)),
    }
}

/// The drop-down that puts the files in another order. A phone's files have no dates here, so
/// they cannot go by date.
fn sort_menu(ui: &mut egui::Ui, p: &mut Picker, list: &[(PathBuf, u64, i64)]) {
    let before = p.sort;
    egui::ComboBox::from_id_salt("picker sort")
        .selected_text(format!("Sort: {}", p.sort.words()))
        .show_ui(ui, |ui| {
            for by in [Sort::Name, Sort::Date, Sort::Size, Sort::Type] {
                if !(p.phone && by == Sort::Date) {
                    ui.selectable_value(&mut p.sort, by, by.words());
                }
            }
        });
    if p.sort != before {
        sort_rows(&mut p.rows, list, &p.names, p.sort);
        p.anchor = None;
    }
}

/// The folder rows `range`: row 0 is every file, then each folder of the list with how many
/// files it holds. Returns the folder clicked, Some(None) for every file.
fn folder_rows(
    ui: &mut egui::Ui,
    p: &Picker,
    list: &[(PathBuf, u64, i64)],
    range: std::ops::Range<usize>,
) -> Option<Option<String>> {
    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
    let mut to = None;
    for row in range {
        if row == 0 {
            let all = format!("All files ({})", count(list.len()));
            if ui.selectable_label(p.dir.is_none(), all).clicked() {
                to = Some(None);
            }
        } else if let Some((dir, n)) = p.dirs.get(row - 1) {
            let name = dir_name(dir);
            let on = p.dir.as_ref() == Some(dir);
            if ui
                .selectable_label(on, format!("{name} ({})", count(*n)))
                .on_hover_text(name)
                .clicked()
            {
                to = Some(Some(dir.clone()));
            }
        }
    }
    to
}

/// The files of the folder clicked, if any: only its own, in the order chosen.
fn show_folder(p: &mut Picker, list: &[(PathBuf, u64, i64)], to: Option<Option<String>>) {
    let Some(dir) = to else { return };
    let folders = &p.folders;
    p.rows = files_in(folders, dir.as_deref());
    sort_rows(&mut p.rows, list, &p.names, p.sort);
    p.dir = dir;
    p.big = None;
    p.anchor = None;
}

/// The folders, each with how many files it holds: one shows only its own files. Only the rows
/// in view are built, so a backup with thousands of folders stays quick.
fn folder_list(ui: &mut egui::Ui, p: &mut Picker, list: &[(PathBuf, u64, i64)], height: f32) {
    // A row is a button, as tall as a control: show_rows needs that to know which rows show.
    let row = ui.spacing().interact_size.y;
    let mut to = None;
    egui::ScrollArea::vertical()
        .id_salt("picker folders")
        .max_height(height)
        .auto_shrink([false, false])
        .show_rows(ui, row, 1 + p.dirs.len(), |ui, range| {
            to = folder_rows(ui, p, list, range);
        });
    show_folder(p, list, to);
}

/// The folder list as a drop-down `width` points wide, for a narrow window.
fn folder_menu(ui: &mut egui::Ui, p: &mut Picker, list: &[(PathBuf, u64, i64)], width: f32) {
    let shown = match &p.dir {
        Some(dir) => dir_name(dir),
        None => format!("All files ({})", count(list.len())),
    };
    egui::ComboBox::from_id_salt("picker folder")
        .selected_text(shown)
        .width(width)
        .truncate()
        .show_ui(ui, |ui| {
            // The drop-down scrolls by itself: every row is built here.
            let to = folder_rows(ui, p, list, 0..1 + p.dirs.len());
            show_folder(p, list, to);
        });
}

/// The files shown, as tiles in rows, in a box `size` large; or the one chosen to be shown large.
fn grid(
    ui: &mut egui::Ui,
    t: &Tokens,
    p: &mut Picker,
    list: &[(PathBuf, u64, i64)],
    size: egui::Vec2,
    seen: &mut Seen,
) {
    ui.allocate_ui_with_layout(size, Layout::top_down(Align::Min), |ui| {
        ui.set_max_width(size.x);
        let cols = columns(size.x);
        let lines = p.rows.len().div_ceil(cols);
        ui.spacing_mut().item_spacing = vec2(GAP, GAP);
        // Only the lines in view are built, so 100,000 files stay quick.
        egui::ScrollArea::vertical()
            .id_salt(("picker grid", &p.dir))
            .max_height(size.y)
            .auto_shrink([false, false])
            .show_rows(ui, TILE + TILE_NAME, lines, |ui, range| {
                for line in range {
                    ui.horizontal(|ui| {
                        let first = line * cols;
                        let these: Vec<usize> =
                            p.rows.iter().skip(first).take(cols).copied().collect();
                        for (n, i) in these.into_iter().enumerate() {
                            seen.shown.push(list[i].0.clone());
                            match tile(ui, t, p, &list[i], i, &mut seen.wanted, first + n) {
                                Some(Act::Open(open, Media::Photo)) => seen.want_big = Some(open),
                                Some(Act::Open(open, _)) => seen.outside = Some(open),
                                Some(Act::Range(to)) => {
                                    if let Some(from) = p.anchor
                                        && let Some(&f) = p.rows.get(from)
                                    {
                                        let on = p.chosen.contains(&list[f].0);
                                        tick_range(&mut p.chosen, &p.rows, list, (from, to), on);
                                    }
                                }
                                None => {}
                            }
                        }
                    });
                }
            });
    });
}

/// The picker's worker: lists the backup, then makes previews of the rows asked for, `lanes` side
/// by side, until the picker closes. A listing that fails inside is sent as an error, and a
/// picture that makes the decoder fail inside has no preview, so the dialog never waits forever.
fn picker_worker(
    lanes: usize,
    listing: impl FnOnce() -> Result<FoundList, String>,
    picture: impl Fn(&Path, &Room) -> Option<egui::ColorImage> + Sync,
    asks: &mpsc::Receiver<Vec<PathBuf>>,
    send: impl Fn(Found) -> bool + Sync,
) {
    if !send(Found::List(
        crate::jobs::caught(listing).and_then(|l| l).map(Box::new),
    )) {
        return;
    }
    let (queue, room) = (Queue::default(), Room::default());
    thread::scope(|s| {
        for _ in 0..lanes {
            s.spawn(|| {
                while let Some(path) = queue.next() {
                    let img = crate::jobs::caught(|| picture(&path, &room)).ok().flatten();
                    queue.made(&path);
                    if !send(Found::Thumb(path, img)) {
                        return;
                    }
                }
            });
        }
        while let Ok(rows) = asks.recv() {
            queue.ask(rows);
        }
        queue.close();
        room.close();
    });
}

impl App {
    /// Opens the file picker; a worker lists the backup, then makes previews of the rows in view.
    pub(crate) fn open_picker(&mut self, ctx: &egui::Context, folder: PathBuf, delete: bool) {
        let (ask, asks) = mpsc::channel::<Vec<PathBuf>>();
        let (tx, rx) = mpsc::channel();
        let (ctx, dir) = (ctx.clone(), folder.clone());
        // Only the latest copies are compared with the phone before a delete.
        let version = self.version_of(&folder).filter(|_| !delete);
        // The list's flags, folders and order are worked out here, off the window's thread.
        let sort = Sort::Name;
        // As many as `job::par_map` works on at once.
        let lanes = thread::available_parallelism()
            .map_or(2, |n| n.get())
            .clamp(1, 4);
        thread::spawn(move || {
            picker_worker(
                lanes,
                || {
                    let listing = restore::backup_listing(&dir, version.as_deref())?;
                    let now = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map_or(0, |d| d.as_secs() as i64);
                    let made = Made::of(&listing.files, &listing.remotes, &dir, sort, now);
                    Ok(FoundList { listing, made })
                },
                |path, room| tile_picture(path, room).or_else(|| video_picture(path, room)),
                &asks,
                |f| {
                    // Sent first: a frame drawn between the two would leave it waiting.
                    let sent = tx.send(f).is_ok();
                    ctx.request_repaint();
                    sent
                },
            );
        });
        self.picker = Some(Picker {
            folder,
            files: None,
            note: None,
            names: Vec::new(),
            folders: Vec::new(),
            flags: Vec::new(),
            chosen: Ticked::default(),
            flagged: None,
            thumbs: HashMap::new(),
            asked: Vec::new(),
            ask,
            rx,
            delete,
            dirs: Vec::new(),
            dir: None,
            rows: Vec::new(),
            big: None,
            phone: false,
            said: None,
            fetch: None,
            fetched: HashMap::new(),
            copies: Vec::new(),
            anchor: None,
            paint: None,
            sort,
        });
    }

    /// Opens the picker on the USB-debugging phone's files, as its sizes were read, to choose
    /// single files to back up. The files picked before are ticked, or every file when none were.
    pub(crate) fn open_phone_picker(&mut self) {
        let Some((_, Some(measured))) = &self.sizes else {
            return;
        };
        let Some(files) = &measured.files else {
            return;
        };
        let mut list: Vec<(PathBuf, u64, i64)> = files
            .iter()
            .map(|(rel, n)| (PathBuf::from(rel), *n, 0))
            .collect();
        // A path on the phone and on its SD card is one choice, as `Pick::wants` sees it.
        list.sort();
        list.dedup_by(|a, b| a.0 == b.0);
        let chosen: HashSet<PathBuf> = list
            .iter()
            .map(|(f, ..)| f)
            .filter(|f| {
                self.pick.only.is_empty()
                    || f.to_str().is_some_and(|rel| self.pick.only.contains(rel))
            })
            .cloned()
            .collect();
        let names: Vec<String> = list
            .iter()
            .map(|(p, ..)| {
                p.file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default()
            })
            .collect();
        let folders: Vec<String> = list
            .iter()
            .map(|(p, ..)| match p.parent() {
                Some(dir) if !dir.as_os_str().is_empty() => {
                    format!("files/{}", path_parts(dir).join("/"))
                }
                _ => "files".into(),
            })
            .collect();
        let mut rows = files_in(&folders, None);
        sort_rows(&mut rows, &list, &names, Sort::Name);
        let dirs = folders_of(&folders);
        // No worker: there is no listing to read and no previews to make.
        let (ask, _) = mpsc::channel();
        let (_, rx) = mpsc::channel();
        self.picker = Some(Picker {
            folder: PathBuf::new(),
            note: None,
            names,
            folders,
            flags: Vec::new(),
            chosen: chosen.into(),
            flagged: None,
            thumbs: HashMap::new(),
            asked: Vec::new(),
            ask,
            rx,
            delete: false,
            dirs,
            dir: None,
            rows,
            big: None,
            phone: true,
            said: None,
            fetch: None,
            fetched: HashMap::new(),
            copies: Vec::new(),
            anchor: None,
            paint: None,
            sort: Sort::Name,
            files: Some(Ok(list)),
        });
    }

    pub(crate) fn picker_dialog(&mut self, ctx: &egui::Context, t: &Tokens) {
        let Some(p) = &mut self.picker else { return };
        while let Ok(found) = p.rx.try_recv() {
            match found {
                Found::List(listed) => {
                    let list = match listed {
                        Ok(listed) => {
                            let FoundList { listing, made } = *listed;
                            p.note = listing.note();
                            let files = listing.files;
                            let Made {
                                flags,
                                names,
                                folders,
                                dirs,
                                rows,
                                by,
                                every,
                            } = made;
                            // A file ticked earlier may be gone from the backup since.
                            let there = |ticked: &HashSet<PathBuf>| {
                                ticked.intersection(&every).cloned().collect()
                            };
                            p.chosen.replace(match (&self.only, &self.free_pick) {
                                // Nothing is chosen for deleting until the user ticks it.
                                (_, Some((folder, chosen))) if p.delete && *folder == p.folder => {
                                    there(chosen)
                                }
                                _ if p.delete => HashSet::new(),
                                (Some((folder, chosen, _)), _) if *folder == p.folder => {
                                    there(chosen)
                                }
                                _ => every,
                            });
                            p.flags = flags;
                            p.names = names;
                            p.folders = folders;
                            p.dirs = dirs;
                            p.rows = rows;
                            // A sort or a folder chosen before the files arrived still holds:
                            // the worker knew only the one it started with.
                            if by != p.sort || p.dir.is_some() {
                                if let Some(dir) = &p.dir {
                                    p.rows = files_in(&p.folders, Some(dir));
                                }
                                sort_rows(&mut p.rows, &files, &p.names, p.sort);
                            }
                            Ok(files)
                        }
                        Err(e) => Err(e),
                    };
                    p.files = Some(list);
                }
                Found::Thumb(path, img) => {
                    let tex = img.map(|img| {
                        ctx.load_texture(path.to_string_lossy(), img, egui::TextureOptions::LINEAR)
                    });
                    p.thumbs.insert(path, tex);
                }
            }
        }
        let mut seen = Seen::default();
        // A drag across tiles ends when the button is let go.
        if !ctx.input(|i| i.pointer.primary_down()) {
            p.paint = None;
        }
        // Ctrl+A ticks every file shown, as Select all does.
        if p.big.is_none()
            && let Some(Ok(list)) = &p.files
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::A))
        {
            p.chosen.extend(p.rows.iter().map(|&i| list[i].0.clone()));
        }
        // Esc leaves the large picture first, not the whole dialog.
        if p.big.is_some()
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            p.big = None;
        }
        // Held apart while drawn, so the rest of the picker can change beside it.
        let listed = p.files.take();
        let title = if p.delete {
            "Choose files to delete from the phone"
        } else if p.phone {
            "Choose single files to back up"
        } else if self.tab == Tab::Transfer {
            "Choose files to copy"
        } else {
            "Choose files to restore"
        };
        let room = ctx.content_rect();
        // The whole window: the more of the files show at once, the easier they are to choose.
        let modal = egui::Modal::new(egui::Id::unique("picker"))
            .frame(egui::Frame::new().fill(t.surface).inner_margin(EDGE))
            .show(ctx, |ui| {
                let size = room.size() - vec2(2.0 * EDGE, 2.0 * EDGE);
                ui.set_min_size(size);
                ui.set_max_size(size);
                let list = listed.as_ref().and_then(|l| l.as_ref().ok());
                if let Some(list) = list
                    && p.big.is_some()
                {
                    big_view(ui, t, p, list, &mut seen);
                    said(ui, t, p, &mut seen);
                    return false;
                }
                // One bar on a wide window; on a narrow one the choosing tools go under it.
                let one_bar = size.x >= ONE_BAR;
                let mut done = false;
                let bar = vec2(size.x, HIT);
                ui.allocate_ui_with_layout(bar, Layout::right_to_left(Align::Center), |ui| {
                    done = primary(ui, t, "Done", true);
                    if one_bar && let Some(list) = list {
                        ui.add_space(8.0);
                        sort_menu(ui, p, list);
                        ui.add_space(8.0);
                        select_tools(ui, t, p, list, true);
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.add(
                            egui::Label::new(RichText::new(title).font(semibold(20.0))).truncate(),
                        );
                    });
                });
                if !one_bar && let Some(list) = list {
                    ui.horizontal_wrapped(|ui| {
                        select_tools(ui, t, p, list, false);
                        sort_menu(ui, p, list);
                    });
                }
                said(ui, t, p, &mut seen);
                ui.add_space(8.0);
                match &listed {
                    None => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label("Reading the backup…");
                        });
                    }
                    Some(Err(e)) => {
                        ui.label(RichText::new(e).color(t.error));
                    }
                    Some(Ok(list)) => {
                        if let Some(note) = &p.note {
                            ui.add(egui::Label::new(RichText::new(note).color(t.error)).wrap());
                        }
                        // Files that may not be worth restoring, one button per reason. Only
                        // ticked ones: once unticked, the button goes away.
                        let flagged: Vec<_> = FLAGS
                            .iter()
                            .zip(flag_counts(p, list))
                            .map(|(&(bit, word), n)| (bit, word, n))
                            .filter(|f| f.2 > 0)
                            .collect();
                        if !flagged.is_empty() {
                            ui.horizontal_wrapped(|ui| {
                                for (bit, word, n) in flagged {
                                    let label = match (word, n) {
                                        ("large", _) => format!("Untick {} over 1 GB", files(n)),
                                        ("duplicate", 1) => "Untick 1 duplicate".into(),
                                        ("duplicate", _) => {
                                            format!("Untick {} duplicates", count(n))
                                        }
                                        ("empty", 1) => "Untick 1 empty file".into(),
                                        ("empty", _) => format!("Untick {} empty files", count(n)),
                                        (_, _) => format!("Untick {} {word}", files(n)),
                                    };
                                    if quiet(ui, t, &label, true).clicked() {
                                        for ((path, ..), f) in list.iter().zip(&p.flags) {
                                            if f & bit != 0 {
                                                p.chosen.remove(path);
                                            }
                                        }
                                    }
                                }
                            });
                        }
                        ui.add_space(4.0);
                        // Only the folders and the grid scroll, in the room left under the bar.
                        let full = ui.available_width();
                        match sides(full) {
                            (Some(side), grid_w) => {
                                let height = ui.available_height().max(MIN_GRID);
                                ui.horizontal_top(|ui| {
                                    ui.allocate_ui_with_layout(
                                        vec2(side, height),
                                        Layout::top_down(Align::Min),
                                        |ui| folder_list(ui, p, list, height),
                                    );
                                    ui.separator();
                                    grid(ui, t, p, list, vec2(grid_w, height), &mut seen);
                                });
                            }
                            (None, grid_w) => {
                                folder_menu(ui, p, list, grid_w);
                                ui.add_space(4.0);
                                let height = ui.available_height().max(MIN_GRID);
                                grid(ui, t, p, list, vec2(grid_w, height), &mut seen);
                            }
                        }
                    }
                }
                done
            });
        let close = modal.inner || modal.should_close();
        let Seen {
            shown,
            wanted,
            want_big,
            outside,
            cancel,
        } = seen;
        if outside.is_some() {
            p.said = None;
        }
        p.files = listed;
        forget_thumbs(&mut p.thumbs, &shown, THUMBS_KEPT);
        if wanted != p.asked {
            let _ = p.ask.send(wanted.clone());
            p.asked = wanted;
        }
        if cancel && let Some(f) = p.fetch.take() {
            f.stop.store(true, std::sync::atomic::Ordering::Relaxed);
            p.big.take_if(|(key, _)| *key == f.key);
        }
        if let Some(key) = want_big {
            self.open_file(key, true);
        }
        if let Some(key) = outside {
            self.open_file(key, false);
        }
        // The copies made to open files go, off the window's thread: a program may hold one
        // for a moment. Any still held open go when the app closes.
        if close && let Some(p) = &mut self.picker {
            if let Some(f) = p.fetch.take() {
                f.stop.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            let copies = std::mem::take(&mut p.copies);
            self.remove_copies(copies);
        }
        // Esc or a click outside keeps the choice too: nothing has changed on the phone yet.
        if close
            && let Some(p) = self.picker.take()
            && let Some(Ok(list)) = p.files
        {
            if p.delete {
                self.free_pick = Some((p.folder, Arc::new(p.chosen.into_set())));
                // The last result is about other files: the page shows this choice instead.
                self.tool_msg.take_if(|(tool, _)| *tool == "phone");
                return;
            }
            // All or none ticked: the backup goes by type, folder and size again.
            if p.phone {
                let only: BTreeSet<String> = if p.chosen.len() < list.len() {
                    p.chosen
                        .iter()
                        .filter_map(|f| f.to_str().map(str::to_string))
                        .collect()
                } else {
                    BTreeSet::new()
                };
                // The same files again stay the same shared set, which each redraw compares.
                if only != *self.pick.only {
                    self.pick.only = only.into();
                }
                return;
            }
            // The same files again stay the same shared set, which each redraw compares with what
            // the last check covered.
            let same = self.only.as_ref().is_some_and(|(folder, files, total)| {
                *folder == p.folder && *total == list.len() && **files == *p.chosen
            });
            if !same {
                self.only = (p.chosen.len() < list.len())
                    .then(|| (p.folder, Arc::new(p.chosen.into_set()), list.len()));
            }
        }
    }

    /// Opens a file of the picker by its place in the list: a photo large when `large`, anything
    /// else in the program Windows has for it. A file still on the phone is copied here first.
    fn open_file(&mut self, key: PathBuf, large: bool) {
        let Some(p) = &self.picker else { return };
        let here = if p.phone {
            match p.fetched.get(&key) {
                Some(here) => here.clone(),
                None => return self.fetch(key, large),
            }
        } else {
            key.clone()
        };
        if large {
            self.show_big(key, here);
        } else {
            self.play(here);
        }
    }

    /// Opens `file` in the program Windows has for it, off the window's thread.
    fn play(&mut self, file: PathBuf) {
        if let Some(p) = &mut self.picker {
            p.said = None;
        }
        self.later(
            move || open_plain(&file),
            |app, r| app.played(r.and_then(|r| r)),
        );
    }

    /// A file was opened, from a copy in the folder given if it is sealed. The copy goes with
    /// the picker's others; if the picker closed meanwhile, it goes now.
    fn played(&mut self, r: Result<Option<PathBuf>, String>) {
        match (&mut self.picker, r) {
            (Some(p), Ok(copy)) => p.copies.extend(copy),
            (Some(p), Err(why)) => p.said = Some(why),
            (None, Ok(copy)) => self.remove_copies(copy.into_iter().collect()),
            (None, Err(_)) => {}
        }
    }

    /// Deletes folders of copies made to open files, off the window's thread.
    fn remove_copies(&self, copies: Vec<PathBuf>) {
        if copies.is_empty() {
            return;
        }
        self.later(
            move || {
                for dir in copies {
                    store::remove_open_copy(&dir);
                }
            },
            |_, _| {},
        );
    }

    /// Copies a phone file to this computer, off the window's thread, then opens it. One copy
    /// runs at a time: a new one ends the last.
    fn fetch(&mut self, key: PathBuf, large: bool) {
        let Some((serial, _)) = &self.sizes else {
            return;
        };
        let serial = serial.clone();
        let Some(p) = &mut self.picker else { return };
        let total = p
            .files
            .as_ref()
            .and_then(|l| l.as_ref().ok())
            .and_then(|l| l.iter().find(|f| f.0 == key))
            .map_or(0, |f| f.1);
        p.said = no_room(total);
        if p.said.is_some() {
            return;
        }
        if let Some(old) = p.fetch.take() {
            old.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        let dir = match store::open_slot() {
            Ok(dir) => dir,
            Err(e) => {
                p.said = Some(format!("It could not be copied here: {e}"));
                return;
            }
        };
        // The folder joins the picker's copies when the copy ends, so closing the picker
        // meanwhile never deletes a folder the copy is still writing to.
        let to = copy_path(&dir, &key);
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        p.fetch = Some(Fetch {
            key: key.clone(),
            to: to.clone(),
            total,
            large,
            stop: stop.clone(),
        });
        if large {
            p.big = Some((key.clone(), None));
        }
        let rel = key.to_string_lossy().into_owned();
        let into = to.clone();
        self.later(
            move || backup::pull_one(&serial, &rel, &into, &stop),
            move |app, r| app.fetched(&to, r.and_then(|r| r)),
        );
    }

    /// A copy from the phone to `to` ended: its file is opened, or why not is said. A copy
    /// cancelled, or ended for a newer one, says nothing. Its folder goes with the picker's
    /// other copies, or now if the picker closed meanwhile.
    fn fetched(&mut self, to: &Path, r: Result<(), String>) {
        let dir = to.parent().map(Path::to_path_buf);
        let Some(p) = &mut self.picker else {
            self.remove_copies(dir.into_iter().collect());
            return;
        };
        p.copies.extend(dir);
        // By where it went, not which file: after A, B, A the first copy of A, ended by B,
        // is not the copy of A now running.
        let Some(f) = p.fetch.take_if(|f| f.to == to) else {
            return;
        };
        match r {
            Ok(()) => {
                p.fetched.insert(f.key.clone(), f.to.clone());
                if !f.large {
                    self.play(f.to);
                } else if p.big.as_ref().is_some_and(|(k, _)| *k == f.key) {
                    self.show_big(f.key, f.to);
                }
            }
            Err(why) => {
                p.said = Some(why);
                p.big.take_if(|(k, _)| *k == f.key);
            }
        }
    }

    /// Shows the photo `key` of the picker large, from the file `file`, read off the window's
    /// thread.
    pub(crate) fn show_big(&mut self, key: PathBuf, file: PathBuf) {
        let Some(p) = &mut self.picker else { return };
        p.big = Some((key.clone(), None));
        let path = key;
        self.later(
            move || large(&file),
            move |app, img| {
                if let Some(p) = &mut app.picker
                    && let Some((shown, read @ None)) = &mut p.big
                    && *shown == path
                {
                    *read = Some(img.ok().flatten().map(|img| {
                        app.ctx
                            .load_texture("picker large", img, egui::TextureOptions::LINEAR)
                    }));
                }
            },
        );
    }

    /// Chooses a backup. Results about the one chosen before must not show for, or act on, this one.
    pub(crate) fn choose(&mut self, path: Option<std::path::PathBuf>) {
        if self.chosen != path {
            self.chosen = path;
            self.dupes = None;
            self.tool_msg = None;
            self.merged_seen = None;
            self.export_msg = None;
            self.clear_restore_result();
        }
    }

    /// Re-reads the backups in `folder` off the window's thread (a network folder may be slow or
    /// gone) and keeps the choice when it is still there. A listing that arrives after a newer
    /// one was asked for is dropped.
    pub(crate) fn scan(&mut self, folder: &std::path::Path) {
        self.scan_for(folder, false, None, None);
    }

    /// Lists the folder picked with "Find another…": it becomes the folder shown only when it
    /// can be read, and is chosen when it is one of its backups.
    pub(crate) fn scan_another(&mut self, folder: &std::path::Path) {
        self.scan_for(folder, true, Some(folder.to_path_buf()), None);
    }

    /// Refreshes `dir`, or keeps an in-flight "Find another…" listing ahead of it.
    pub(crate) fn rescan(&mut self, dir: &std::path::Path) {
        if let Some(pending) = self.pending_scan.clone() {
            self.scanned = dir.to_path_buf();
            self.backups_dir = None;
            self.scan_another(&pending);
        } else {
            self.scan(dir);
        }
    }

    /// Lists `folder` off the window's thread. With `commit_on_ok`, the folder shown and its
    /// backups stay as they are until the listing works. `prefer` is chosen when it is listed.
    /// `keep_err` stays on screen through a rescan of the folder shown.
    fn scan_for(
        &mut self,
        folder: &std::path::Path,
        commit_on_ok: bool,
        prefer: Option<PathBuf>,
        keep_err: Option<String>,
    ) {
        if self.fixture != Fixture::Real {
            return;
        }
        if commit_on_ok {
            self.pending_scan = Some(folder.to_path_buf());
        } else {
            self.pending_scan = None;
            self.scanned = folder.to_path_buf();
            if self.backups_dir.as_deref() != Some(folder) {
                self.backups.clear();
                self.backups_dir = None;
                self.choose(None);
            }
        }
        self.scan_id += 1;
        self.scanning = true;
        self.scan_err = keep_err.clone();
        let (asked, dir) = (self.scan_id, folder.to_path_buf());
        let work = dir.clone();
        self.later(
            move || library::try_saved_backups(&work),
            move |app, r| app.scan_done(asked, &dir, commit_on_ok, prefer, keep_err, r),
        );
    }

    /// Takes the backups a listing found, or says why it failed and keeps the ones shown only
    /// when they came from the folder still shown.
    fn scan_done(
        &mut self,
        asked: u64,
        dir: &std::path::Path,
        commit_on_ok: bool,
        prefer: Option<PathBuf>,
        keep_err: Option<String>,
        r: Result<std::io::Result<Vec<library::Saved>>, String>,
    ) {
        if asked != self.scan_id {
            return;
        }
        self.scanning = false;
        self.pending_scan = None;
        let fresh_default = matches!(&r, Ok(Err(e))
            if e.kind() == std::io::ErrorKind::NotFound
                && !commit_on_ok
                && dir == self.default_dest
                && dir == self.dest
                && self.backups_dir.as_deref() != Some(dir)
                && dir.parent().is_some_and(|p| p.is_dir()));
        if fresh_default {
            // A brand-new user has no backup folder yet: nothing there is not an error, and it
            // stays quiet on later visits while the folder is still missing.
            self.scan_err = keep_err;
            self.backups_dir = None;
            self.backups.clear();
            self.choose(None);
            return;
        }
        let found = match r {
            Ok(Ok(backups)) => Ok(backups),
            Ok(Err(e)) => Err(format!("Cannot open {}: {e}", dir.display())),
            Err(e) => Err(e),
        };
        let backups = match found {
            Ok(backups) => backups,
            Err(err) => {
                let shown = match keep_err {
                    Some(k) if k != err => format!("{k}\n{err}"),
                    _ => err.clone(),
                };
                self.scan_err = Some(shown);
                if self.backups_dir.as_deref() != Some(self.scanned.as_path()) {
                    self.backups.clear();
                    self.choose(None);
                    if commit_on_ok && !self.scanned.as_os_str().is_empty() {
                        let prev = self.scanned.clone();
                        self.scan_for(&prev, false, None, Some(err));
                    }
                }
                return;
            }
        };
        if commit_on_ok {
            self.scanned = dir.to_path_buf();
        }
        self.backups_dir = Some(dir.to_path_buf());
        self.backups = backups;
        self.scan_err = keep_err;
        // The drive may have been pulled out and be back.
        self.merged_seen = None;
        self.show_sizes();
        let listed = |p: &PathBuf| self.backups.iter().any(|b| &b.path == p);
        let prefer = prefer.filter(|p| listed(p));
        let keep = if prefer.is_some() {
            prefer
        } else if let Some(chosen) = self.chosen.as_ref().filter(|p| listed(p)) {
            Some(chosen.clone())
        } else {
            self.backups.first().map(|b| b.path.clone())
        };
        if self.chosen != keep {
            self.choose(keep);
        }
        self.add_up_sizes();
    }

    /// Adds up the size of each listed backup not already known. Adding up 100,000 files takes
    /// seconds, so it runs off the window's thread, one walk at a time: a listing that comes
    /// meanwhile waits for it instead of starting another.
    fn add_up_sizes(&mut self) {
        if self.sizing {
            self.size_again = true;
            return;
        }
        let paths: Vec<PathBuf> = self
            .backups
            .iter()
            .map(|b| b.path.clone())
            .filter(|p| !self.size_cache.contains_key(p))
            .collect();
        if paths.is_empty() {
            return;
        }
        self.sizing = true;
        let generation = self.size_gen;
        self.later(
            move || {
                paths
                    .into_iter()
                    .map(|p| {
                        let n = library::backup_size(&p);
                        (p, n)
                    })
                    .collect::<Vec<_>>()
            },
            move |app, r| {
                app.sizing = false;
                // A job that changed the backups meanwhile makes these sizes old.
                if generation == app.size_gen
                    && let Ok(sizes) = r
                {
                    app.got_sizes(sizes);
                }
                if std::mem::take(&mut app.size_again) && !app.running() {
                    app.add_up_sizes();
                }
            },
        );
    }

    /// Keeps added-up folder sizes and shows them on the listed backups.
    pub(crate) fn got_sizes(&mut self, sizes: Vec<(PathBuf, u64)>) {
        self.size_cache.extend(sizes);
        self.show_sizes();
    }

    fn show_sizes(&mut self) {
        for b in &mut self.backups {
            if let Some(n) = self.size_cache.get(&b.path) {
                b.bytes = Some(*n);
            }
        }
    }
}

/// Where the copy of phone file `key` goes in `dir`: under its name made legal on Windows, since a
/// phone name may hold : ? * or be a device name, which Windows refuses or reads as something else.
/// The name is the text after the key's last slash: Windows path rules would read a name like
/// a:b.mp4 as b.mp4 on drive a.
fn copy_path(dir: &Path, key: &Path) -> PathBuf {
    let key = key.to_string_lossy();
    dir.join(disk::safe_name(
        key.rsplit(['/', '\\']).next().unwrap_or_default(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::on_screen::{NORMAL, SMALLEST, Window};

    /// A folder as this system writes it.
    fn on_screen(folder: &str) -> String {
        folder.replace('/', std::path::MAIN_SEPARATOR_STR)
    }

    /// A picker of `list` with nothing ticked and no worker.
    fn picker_of(list: Vec<(PathBuf, u64, i64)>) -> Picker {
        let (ask, _) = mpsc::channel();
        let (_, rx) = mpsc::channel();
        let (names, folders) = places(&list, &[], Path::new(""));
        Picker {
            folder: PathBuf::new(),
            note: None,
            names,
            folders: folders.clone(),
            flags: vec![0; list.len()],
            chosen: Ticked::default(),
            flagged: None,
            thumbs: HashMap::new(),
            asked: Vec::new(),
            ask,
            rx,
            delete: false,
            dirs: folders_of(&folders),
            dir: None,
            rows: (0..list.len()).collect(),
            big: None,
            phone: true,
            said: None,
            fetch: None,
            fetched: HashMap::new(),
            copies: Vec::new(),
            anchor: None,
            paint: None,
            sort: Sort::Name,
            files: Some(Ok(list)),
        }
    }

    #[test]
    fn flagged_files_are_counted_again_only_after_a_tick_changes() {
        let list: Vec<_> = ["big.mp4", "copy.jpg", "old.jpg", "empty.txt"]
            .map(|name| (PathBuf::from(name), 1, 0))
            .into();
        let mut p = picker_of(list.clone());
        p.flags = vec![1, 2 | 4, 4, 8];
        p.chosen.replace(list.iter().map(|f| f.0.clone()).collect());

        assert_eq!(flag_counts(&mut p, &list), [1, 1, 2, 1]);
        // Nothing changed: the counts are the ones kept, not worked out again.
        p.flagged = Some((p.flagged.unwrap().0, [9; 4]));
        assert_eq!(flag_counts(&mut p, &list), [9; 4]);

        p.chosen.remove(Path::new("old.jpg"));
        assert_eq!(flag_counts(&mut p, &list), [1, 1, 1, 1]);
        // Ticking what is already ticked changes nothing.
        let kept = p.flagged;
        p.chosen.insert(PathBuf::from("big.mp4"));
        assert_eq!(flag_counts(&mut p, &list), [1, 1, 1, 1]);
        assert_eq!(p.flagged, kept);
        p.chosen.replace(HashSet::new());
        assert_eq!(flag_counts(&mut p, &list), [0; 4]);
    }

    #[test]
    fn a_tile_is_read_out_as_a_tick_box_and_shows_where_tab_put_it() {
        let ctx = egui::Context::default();
        let t = tokens(false);
        let file = (PathBuf::from("notes.txt"), 10, 0);
        let mut p = picker_of(vec![file.clone()]);
        p.chosen.insert(file.0.clone());
        let mut frame = |keys: &[egui::Key]| {
            let input = crate::ui::key_input(keys);
            let mut out = ctx.run_ui(input, |ui| {
                let _ = tile(ui, &t, &mut p, &file, 0, &mut Vec::new(), 0);
            });
            out.textures_delta.clear();
            out
        };
        let plain = frame(&[]).shapes.len();

        let tabbed = frame(&[egui::Key::Tab]);

        let read = tabbed.platform_output.events.iter().find_map(|e| match e {
            egui::output::OutputEvent::FocusGained(info) => Some(info.clone()),
            _ => None,
        });
        let read = read.expect("Tab reaches the tile");
        assert_eq!(read.role, egui::Role::CheckBox);
        assert_eq!(read.label.as_deref(), Some("notes.txt"));
        assert_eq!(read.selected, Some(true));
        assert!(
            frame(&[]).shapes.len() > plain,
            "the focused tile has its outline"
        );
    }

    #[test]
    fn a_copy_opened_after_the_picker_closed_is_removed() {
        let mut app = App::with(
            egui::Context::default(),
            crate::prefs::Prefs::from_kv(|_| None, std::env::temp_dir()),
        );
        let dir = store::open_slot().unwrap();
        assert!(app.picker.is_none());

        app.played(Ok(Some(dir.clone())));
        // Removed on a worker, which answers when done.
        let done = app.rx.recv_timeout(Duration::from_secs(30));
        app.on_event(done.expect("the copy was never removed"));

        assert!(!dir.exists());
    }

    #[test]
    fn a_quick_a_b_a_shows_a_and_each_copy_goes_with_the_picker_once_it_ends() {
        let mut app = App::with(
            egui::Context::default(),
            crate::prefs::Prefs::from_kv(|_| None, std::env::temp_dir()),
        );
        let a = PathBuf::from("a.jpg");
        let mut p = picker_of(vec![(a.clone(), 1, 0), ("b.jpg".into(), 1, 0)]);
        // A was asked for, then B, then A again: the third copy runs into a folder of its own.
        let (first, third) = (
            Path::new("slot1").join("a.jpg"),
            Path::new("slot3").join("a.jpg"),
        );
        p.fetch = Some(Fetch {
            key: a.clone(),
            to: third.clone(),
            total: 1,
            large: true,
            stop: Arc::default(),
        });
        p.big = Some((a.clone(), None));
        app.picker = Some(p);

        // The first copy of A, stopped by B, ends now.
        app.fetched(&first, Err("Stopped".into()));

        let p = app.picker.as_ref().unwrap();
        assert!(
            p.big.as_ref().is_some_and(|(k, _)| *k == a),
            "A is still shown"
        );
        assert!(p.said.is_none());
        assert!(p.fetch.as_ref().is_some_and(|f| f.to == third));
        // Its folder was left alone while it ran, and goes when the picker closes.
        assert_eq!(p.copies, [PathBuf::from("slot1")]);
    }

    fn new_app() -> App {
        App::with(
            egui::Context::default(),
            crate::prefs::Prefs::from_kv(|_| None, std::env::temp_dir()),
        )
    }

    /// One saved backup named `name`, at a path of the same name, for scan tests.
    fn listed_backup(name: &str) -> library::Saved {
        library::Saved {
            path: PathBuf::from(name),
            name: name.into(),
            files: false,
            older_files: false,
            apps: false,
            personal: [false; 4],
            age_days: None,
            bytes: None,
            password: false,
            open: false,
            unfinished: false,
        }
    }

    #[test]
    fn a_same_folder_scan_error_keeps_the_shown_backups_and_says_why() {
        let mut app = new_app();
        let folder = PathBuf::from("backups");
        app.scanned = folder.clone();
        app.backups_dir = Some(folder.clone());
        let (first, second) = (listed_backup("phone-a"), listed_backup("phone-b"));
        app.backups = vec![first, second];
        app.chosen = Some(PathBuf::from("phone-b"));
        app.scan_id = 7;
        app.scanning = true;

        app.scan_done(
            7,
            &folder,
            false,
            None,
            None,
            Ok(Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "denied",
            ))),
        );

        assert!(!app.scanning);
        assert_eq!(
            app.backups
                .iter()
                .map(|b| b.path.clone())
                .collect::<Vec<_>>(),
            [PathBuf::from("phone-a"), PathBuf::from("phone-b")]
        );
        assert_eq!(app.chosen, Some(PathBuf::from("phone-b")));
        assert_eq!(
            app.scan_err,
            Some(format!("Cannot open {}: denied", folder.display()))
        );
    }

    #[test]
    fn a_different_folder_scan_error_clears_the_stale_backups() {
        let mut app = new_app();
        let old = PathBuf::from("old");
        let new = PathBuf::from("new");
        app.scanned = new.clone();
        app.backups_dir = Some(old);
        app.backups = vec![listed_backup("phone-a")];
        app.chosen = Some(PathBuf::from("phone-a"));
        app.scan_id = 8;
        app.scanning = true;

        app.scan_done(
            8,
            &new,
            false,
            None,
            None,
            Ok(Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "gone",
            ))),
        );

        assert!(app.backups.is_empty());
        assert!(app.chosen.is_none());
        assert_eq!(
            app.scan_err,
            Some(format!("Cannot open {}: gone", new.display()))
        );
    }

    #[test]
    fn find_another_that_fails_leaves_the_previous_folder_and_its_backups_shown() {
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("old");
        let missing = dir.path().join("missing");
        let mut app = new_app();
        app.scanned = old.clone();
        app.backups_dir = Some(old.clone());
        app.backups = vec![listed_backup("phone-a")];
        app.chosen = Some(PathBuf::from("phone-a"));

        app.scan_another(&missing);
        assert!(app.scanning);
        let ev = app.rx.recv_timeout(Duration::from_secs(30)).unwrap();
        app.on_event(ev);

        assert!(!app.scanning);
        assert_eq!(app.scanned, old);
        assert_eq!(app.backups_dir.as_deref(), Some(old.as_path()));
        assert_eq!(app.backups.len(), 1);
        assert_eq!(app.chosen, Some(PathBuf::from("phone-a")));
        let e = app.scan_err.unwrap_or_default();
        assert!(
            e.starts_with(&format!("Cannot open {}: ", missing.display())),
            "{e}"
        );
    }

    #[test]
    fn a_missing_default_folder_for_a_new_user_is_empty_not_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("Phone Backups");
        let mut app = new_app();
        app.dest = dest.clone();
        app.default_dest = dest.clone();

        for _ in 0..2 {
            app.scan(&dest);
            let ev = app.rx.recv_timeout(Duration::from_secs(30)).unwrap();
            app.on_event(ev);
            assert!(!app.scanning);
            assert_eq!(app.scan_err, None);
            assert!(app.backups.is_empty());
            assert_eq!(app.scanned, dest);
            assert_eq!(app.backups_dir, None);
        }
    }

    #[test]
    fn a_missing_custom_folder_is_an_error_not_a_new_user_folder() {
        let dir = tempfile::tempdir().unwrap();
        let custom = dir.path().join("My backups");
        let mut app = new_app();
        app.default_dest = dir.path().join("Phone Backups");
        app.dest = custom.clone();

        app.scan(&custom);
        let ev = app.rx.recv_timeout(Duration::from_secs(30)).unwrap();
        app.on_event(ev);

        assert!(!app.scanning);
        let e = app.scan_err.unwrap_or_default();
        assert!(
            e.starts_with(&format!("Cannot open {}: ", custom.display())),
            "{e}"
        );
        assert!(app.backups.is_empty());
        assert_eq!(app.scanned, custom);
    }

    #[test]
    fn switching_tabs_while_another_folder_is_pending_keeps_listing_that_folder() {
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("old");
        let new = dir.path().join("new");
        fs::create_dir_all(&old).unwrap();
        fs::create_dir_all(&new).unwrap();
        let mut app = new_app();
        app.tab = Tab::Restore;
        app.scanned = old.clone();
        app.backups_dir = Some(old);
        app.backups = vec![listed_backup("phone-a")];
        app.chosen = Some(PathBuf::from("phone-a"));

        app.scan_another(&new);
        assert_eq!(app.pending_scan.as_deref(), Some(new.as_path()));
        app.go(Tab::Tools);
        assert_eq!(app.pending_scan.as_deref(), Some(new.as_path()));

        while app.scanning {
            let ev = app.rx.recv_timeout(Duration::from_secs(30)).unwrap();
            app.on_event(ev);
        }
        assert_eq!(app.scanned, new);
        assert_eq!(app.backups_dir.as_deref(), Some(new.as_path()));
        assert!(app.backups.is_empty());
        assert_eq!(app.scan_err, None);
    }

    #[test]
    fn a_failed_find_another_after_a_cancelled_initial_scan_restores_the_shown_folder() {
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("old");
        let missing = dir.path().join("missing");
        fs::create_dir_all(&old).unwrap();
        let mut app = new_app();
        app.scanned = old.clone();
        app.backups_dir = None;

        app.scan_another(&missing);
        while app.scanning {
            let ev = app.rx.recv_timeout(Duration::from_secs(30)).unwrap();
            app.on_event(ev);
        }

        assert_eq!(app.scanned, old);
        assert_eq!(app.backups_dir.as_deref(), Some(old.as_path()));
        let e = app.scan_err.unwrap_or_default();
        assert!(
            e.starts_with(&format!("Cannot open {}: ", missing.display())),
            "{e}"
        );
    }

    #[test]
    fn scanning_another_folder_clears_the_old_backups_before_the_listing_arrives() {
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("old");
        let new = dir.path().join("new");
        fs::create_dir_all(&new).unwrap();
        let mut app = new_app();
        app.scanned = old.clone();
        app.backups_dir = Some(old);
        app.backups = vec![listed_backup("phone-a")];
        app.chosen = Some(PathBuf::from("phone-a"));

        app.scan(&new);

        assert!(app.scanning);
        assert_eq!(app.scanned, new);
        assert_eq!(app.backups_dir, None);
        assert!(app.backups.is_empty());
        assert!(app.chosen.is_none());
        let ev = app.rx.recv_timeout(Duration::from_secs(30)).unwrap();
        app.on_event(ev);
        assert!(!app.scanning);
        assert_eq!(app.backups_dir.as_deref(), Some(new.as_path()));
        assert_eq!(app.scan_err, None);
    }

    #[test]
    fn a_listing_that_fails_inside_arrives_as_an_error() {
        let (ask, asks) = mpsc::channel();
        drop(ask);
        let got = std::sync::Mutex::new(Vec::new());

        picker_worker(
            2,
            || panic!("bad backup"),
            |_, _| None,
            &asks,
            |f| {
                got.lock().unwrap().push(f);
                true
            },
        );

        let got = got.into_inner().unwrap();
        assert!(matches!(&got[..], [Found::List(Err(why))] if why.contains("bad backup")));
    }

    /// What the picker's worker sends for `rows`, made by `picture` on `lanes` lanes, until the
    /// picker closes with every preview there: the list, then the previews as they are made.
    fn previews_of(
        rows: &[&str],
        lanes: usize,
        picture: impl Fn(&Path) -> Option<egui::ColorImage> + Sync,
    ) -> Vec<Found> {
        let (ask, asks) = mpsc::channel();
        ask.send(rows.iter().map(PathBuf::from).collect()).unwrap();
        let state = std::sync::Mutex::new((Some(ask), Vec::new()));

        picker_worker(
            lanes,
            || Err("empty".into()),
            |path, _| picture(path),
            &asks,
            |f| {
                let (ask, got) = &mut *state.lock().unwrap();
                got.push(f);
                if got.len() > rows.len() {
                    *ask = None;
                }
                true
            },
        );

        state.into_inner().unwrap().1
    }

    #[test]
    fn a_picture_that_fails_inside_does_not_stop_the_next_previews() {
        let got = previews_of(&["bad.jpg", "good.jpg"], 1, |path| {
            assert_ne!(path, Path::new("bad.jpg"), "decoder broke");
            Some(egui::ColorImage::new([1, 1], vec![egui::Color32::RED]))
        });

        assert!(matches!(&got[1], Found::Thumb(p, None) if p == Path::new("bad.jpg")));
        assert!(matches!(&got[2], Found::Thumb(p, Some(_)) if p == Path::new("good.jpg")));
        assert_eq!(got.len(), 3);
    }

    #[test]
    fn previews_are_made_side_by_side() {
        let (began, both) = (std::sync::Mutex::new(0), std::sync::Condvar::new());

        let got = previews_of(&["a.jpg", "b.jpg"], 2, |_| {
            // Each is made only once the other has begun too.
            let mut began = began.lock().unwrap();
            *began += 1;
            both.notify_all();
            let limit = Duration::from_secs(30);
            let (_began, late) = both.wait_timeout_while(began, limit, |n| *n < 2).unwrap();
            assert!(!late.timed_out());
            Some(egui::ColorImage::new([1, 1], vec![egui::Color32::RED]))
        });

        assert!(matches!(
            &got[1..],
            [Found::Thumb(_, Some(_)), Found::Thumb(_, Some(_))]
        ));
    }

    #[test]
    fn a_preview_copy_gets_a_name_windows_takes() {
        let dir = Path::new("slot");
        let at = |name: &str| copy_path(dir, &Path::new("DCIM").join(name));
        assert_eq!(at("beach.jpg"), dir.join("beach.jpg"));
        assert_eq!(at("what?.jpg"), dir.join("what_.jpg"));
        assert_eq!(at("a:b.mp4"), dir.join("a_b.mp4"));
        assert_eq!(at("CON.jpg"), dir.join("_CON.jpg"));
    }

    #[test]
    fn only_photos_videos_and_music_can_be_opened() {
        assert_eq!(media(Path::new(r"C:\b\IMG_1.JPG")), Some(Media::Photo));
        assert_eq!(media(Path::new(r"C:\b\a.heic")), Some(Media::Photo));
        assert_eq!(media(Path::new(r"C:\b\clip.mp4")), Some(Media::Video));
        assert_eq!(media(Path::new(r"C:\b\song.mp3")), Some(Media::Music));
        // A protected file goes by its own name, not the ending the app adds.
        let sealed = r"C:\b\clip.mp4.pbenc";
        assert_eq!(media(Path::new(sealed)), Some(Media::Video));
        // Never a program, a script or an installer, whatever the folder.
        for name in [
            "setup.exe",
            "photo.bat",
            "app.apk",
            "x.lnk",
            "a.jpg.exe",
            "noext",
        ] {
            assert_eq!(media(&Path::new(r"C:\b\DCIM").join(name)), None, "{name}");
        }
    }

    #[test]
    fn files_sort_by_name_date_size_and_type() {
        let list = [
            (Path::new("b").join("Zed.jpg"), 300, 10),
            (Path::new("a").join("apple.mp4"), 900, 30),
            (Path::new("a").join("Mango.jpg.pbenc"), 100, 20),
            (Path::new("c").join("kiwi.pdf"), 300, 30),
        ];
        let shown: Vec<String> = list
            .iter()
            .map(|(p, ..)| {
                store::plain_path(p)
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default()
            })
            .collect();
        let order = |by| {
            let mut rows = vec![0, 1, 2, 3];
            sort_rows(&mut rows, &list, &shown, by);
            rows
        };

        // By the file's own name, whatever its case or folder.
        assert_eq!(order(Sort::Name), [1, 3, 2, 0]);
        // Newest first; a tie keeps the list's order.
        assert_eq!(order(Sort::Date), [1, 3, 2, 0]);
        assert_eq!(order(Sort::Size), [1, 0, 3, 2]);
        // A protected file goes by its own type, not the ending the app adds.
        assert_eq!(order(Sort::Type), [2, 0, 1, 3]);
    }

    #[test]
    fn shift_click_ticks_the_files_between_either_way_round() {
        let list: Vec<_> = (0..6)
            .map(|n| (PathBuf::from(format!("{n}.jpg")), 1, 0))
            .collect();
        // One folder's files shown: places 0 to 3 of the rows are files 1, 2, 4 and 5.
        let rows = [1, 2, 4, 5];
        let names = |chosen: &HashSet<PathBuf>| {
            let mut v: Vec<_> = chosen.iter().map(|p| p.display().to_string()).collect();
            v.sort();
            v
        };
        let mut chosen = Ticked::default();

        tick_range(&mut chosen, &rows, &list, (1, 3), true);
        assert_eq!(names(&chosen), ["2.jpg", "4.jpg", "5.jpg"]);

        // Backwards, unticking.
        tick_range(&mut chosen, &rows, &list, (3, 2), false);
        assert_eq!(names(&chosen), ["2.jpg"]);

        // A place past the end stops at the last file.
        tick_range(&mut chosen, &rows, &list, (0, 9), true);
        assert_eq!(names(&chosen), ["1.jpg", "2.jpg", "4.jpg", "5.jpg"]);
    }

    #[test]
    fn the_arrows_step_over_files_that_are_not_photos() {
        let file = |p: &str| (PathBuf::from(p), 1, 0);
        let list = [
            file("a.jpg"),
            file("b.pdf"),
            file("c.png"),
            file("d.mp4"),
            file("e.heic"),
        ];
        let rows = [0, 1, 2, 3, 4];
        let step = |at: &str, forward| {
            let here = list.iter().position(|(p, ..)| p == Path::new(at)).unwrap();
            neighbour(&rows, &list, here, forward)
        };

        assert_eq!(step("a.jpg", true), Some("c.png".into()));
        assert_eq!(step("c.png", true), Some("e.heic".into()));
        assert_eq!(step("c.png", false), Some("a.jpg".into()));
        assert_eq!(step("e.heic", true), None);
        assert_eq!(step("a.jpg", false), None);
        // Only among the files shown: one folder's, say.
        assert_eq!(neighbour(&[0, 4], &list, 0, true), Some("e.heic".into()));
    }

    #[test]
    fn only_media_is_opened_outside_the_app() {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("photo.bat");
        fs::write(&program, "echo hi").unwrap();

        let refused = open_plain(&program).unwrap_err();

        assert!(
            refused.contains("Only photos, videos and music"),
            "{refused}"
        );
    }

    #[test]
    fn the_folders_go_in_a_drop_down_on_a_narrow_window() {
        // The default 960 px window: a list beside a five-wide grid.
        let (side, grid) = sides(928.0);
        assert_eq!(side, Some(928.0 * 0.22));
        assert_eq!(columns(grid), 5);
        // The smallest 360 px window: a drop-down above a grid as wide as the picker.
        assert_eq!(sides(328.0), (None, 328.0));
        assert_eq!(columns(328.0), 2);
        // Never no columns, however narrow.
        assert_eq!(columns(40.0), 1);
    }

    #[test]
    fn the_folder_list_counts_each_folders_own_files_and_one_shows_only_those() {
        let folders: Vec<String> = [
            "files/DCIM/Camera",
            "files/Download",
            "files/DCIM/Camera",
            "files/DCIM",
            "files",
        ]
        .into_iter()
        .map(String::from)
        .collect();

        let dirs = folders_of(&folders);
        let names: Vec<_> = dirs.iter().map(|(d, n)| (dir_name(d), *n)).collect();
        assert_eq!(
            names,
            [
                ("Not in a folder".to_string(), 1),
                ("DCIM".into(), 1),
                (on_screen("DCIM/Camera"), 2),
                ("Download".into(), 1),
            ]
        );
        assert_eq!(files_in(&folders, Some("files/DCIM/Camera")), [0, 2]);
        assert_eq!(files_in(&folders, None), [0, 1, 2, 3, 4]);
    }

    /// The names of the files at places `rows` of `list`.
    fn names(list: &[(PathBuf, u64, i64)], rows: &[usize]) -> Vec<String> {
        rows.iter()
            .map(|&i| {
                list[i]
                    .0
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect()
    }

    #[test]
    fn the_files_arrive_with_their_folders_and_order_already_worked_out() {
        let backup = tempfile::tempdir().unwrap();
        let root = backup.path();
        for (rel, body) in [
            ("files/DCIM/Zed.jpg", "z"),
            ("files/DCIM/Apple.jpg", "aa"),
            ("files/Download/c.txt", ""),
        ] {
            fs::create_dir_all(root.join(rel).parent().unwrap()).unwrap();
            fs::write(root.join(rel), body).unwrap();
        }
        let ctx = egui::Context::default();
        let mut app = App::with(
            ctx.clone(),
            crate::prefs::Prefs::from_kv(|_| None, std::env::temp_dir()),
        );
        app.open_picker(&ctx, root.to_path_buf(), false);
        let p = app.picker.as_mut().unwrap();
        // The worker's message carries the folders, the rows in name order and every file.
        let found =
            p.rx.recv_timeout(Duration::from_secs(30))
                .expect("the list arrived");
        let Found::List(Ok(listed)) = &found else {
            panic!("the list did not arrive");
        };
        assert_eq!(
            names(&listed.listing.files, &listed.made.rows),
            ["Apple.jpg", "c.txt", "Zed.jpg"]
        );
        assert_eq!(
            listed.made.dirs,
            [
                ("files/DCIM".to_string(), 2),
                ("files/Download".to_string(), 1)
            ]
        );
        assert_eq!(listed.made.every.len(), 3);
        assert_eq!(listed.made.flags.iter().filter(|&&f| f == 8).count(), 1);

        // The same message reaches the open picker.
        let (tx, rx) = mpsc::channel();
        tx.send(found).unwrap();
        app.picker.as_mut().unwrap().rx = rx;
        let t = tokens(false);
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            app.picker_dialog(ui.ctx(), &t)
        });
        out.textures_delta.clear();
        let p = app.picker.as_ref().unwrap();
        let files = p.files.as_ref().unwrap().as_ref().unwrap();
        assert_eq!(names(files, &p.rows), ["Apple.jpg", "c.txt", "Zed.jpg"]);
        assert_eq!(p.dirs.len(), 2);
        assert_eq!(p.chosen.len(), 3);
    }

    #[test]
    fn a_sort_or_folder_chosen_before_the_files_arrive_is_kept() {
        let backup = PathBuf::from(if cfg!(windows) { r"E:\b" } else { "/media/b" });
        // A path inside the backup's files, one folder at a time, as each system writes it.
        let inside = |p: &str| {
            p.split('/')
                .fold(backup.join("files"), |at, part| at.join(part))
        };
        let list = vec![
            (inside("DCIM/small.jpg"), 1, 0),
            (inside("DCIM/big.jpg"), 900, 0),
            (inside("Download/x.pdf"), 50, 0),
        ];
        let mut p = picker_of(vec![]);
        p.files = None;
        p.phone = false;
        p.folder = backup.clone();
        p.sort = Sort::Size;
        p.dir = Some("files/DCIM".into());
        let (tx, rx) = mpsc::channel();
        p.rx = rx;
        let ctx = egui::Context::default();
        let mut app = App::with(
            ctx.clone(),
            crate::prefs::Prefs::from_kv(|_| None, std::env::temp_dir()),
        );
        app.picker = Some(p);
        // The worker worked the list out in name order, with every file shown.
        let made = Made::of(&list, &[], &backup, Sort::Name, 0);
        let listing = restore::Listing {
            files: list.clone(),
            ..Default::default()
        };
        tx.send(Found::List(Ok(Box::new(FoundList { listing, made }))))
            .unwrap();
        let t = tokens(false);
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            app.picker_dialog(ui.ctx(), &t)
        });
        out.textures_delta.clear();
        let p = app.picker.as_ref().unwrap();
        assert_eq!(names(&list, &p.rows), ["big.jpg", "small.jpg"]);
    }

    #[test]
    fn a_click_on_a_folder_row_shows_that_folders_files() {
        let backup = PathBuf::from(r"E:\b");
        let list: Vec<_> = (0..200)
            .map(|n| {
                (
                    backup.join("files").join(format!("d{n:03}")).join("f.jpg"),
                    1,
                    0,
                )
            })
            .collect();
        let mut p = picker_of(list.clone());
        p.folder = backup.clone();
        p.phone = false;
        let ctx = egui::Context::default();
        // The app's style: a control is 32 px tall, with 8 px between rows.
        ctx.all_styles_mut(|s| {
            s.spacing.interact_size.y = 32.0;
            s.spacing.item_spacing.y = 8.0;
        });
        // Row 5, the fifth folder, sits from 200 px down: only the rows in view are built.
        let at = egui::pos2(20.0, 5.0 * 40.0 + 16.0);
        let press = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        ctx.enable_accesskit();
        let mut nodes = 0;
        for (n, events) in [
            vec![egui::Event::PointerMoved(at)],
            vec![egui::Event::PointerMoved(at), press(true)],
            vec![egui::Event::PointerMoved(at), press(false)],
        ]
        .into_iter()
        .enumerate()
        {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(
                    egui::pos2(0.0, 0.0),
                    vec2(400.0, 400.0),
                )),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| folder_list(ui, &mut p, &list, 400.0));
            if n == 0 {
                nodes = out
                    .platform_output
                    .accesskit_update
                    .map_or(0, |u| u.nodes.len());
            }
            out.textures_delta.clear();
        }
        // Only the rows in view are built, not all 201.
        assert!(
            nodes > 0 && nodes < 100,
            "{nodes} rows built for 200 folders"
        );
        assert_eq!(p.dir, Some("files/d004".to_string()));
        assert_eq!(p.rows, [4]);
    }

    fn write_at(root: &Path, rel: &str, body: &str) {
        let at = root.join(rel);
        fs::create_dir_all(at.parent().unwrap()).unwrap();
        fs::write(at, body).unwrap();
    }

    #[test]
    fn folders_read_as_on_the_phone_for_every_kind_of_storage() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Pixel 8_A");
        write_at(&root, "files/DCIM/Camera/a.jpg", "a");
        write_at(&root, "files/root.txt", "r");
        write_at(&root, "sdcard_1234-ABCD/DCIM/card.jpg", "c");
        write_at(&root, "storage_SD card/Pictures/stored.jpg", "s");
        write_at(&root, "storage_SD card/loose.txt", "l");
        let listing = restore::backup_listing(&root, None).unwrap();
        let made = Made::of(&listing.files, &listing.remotes, &root, Sort::Name, 0);

        let names: Vec<_> = made.rows.iter().map(|&i| made.names[i].as_str()).collect();
        let dirs: Vec<_> = made.dirs.iter().map(|(k, n)| (dir_name(k), *n)).collect();

        assert_eq!(
            names,
            ["a.jpg", "card.jpg", "loose.txt", "root.txt", "stored.jpg"]
        );
        assert_eq!(
            dirs,
            [
                ("Not in a folder".to_string(), 1),
                (on_screen("DCIM/Camera"), 1),
                (on_screen("SD card 1234-ABCD: DCIM"), 1),
                ("SD card: not in a folder".to_string(), 1),
                (on_screen("SD card: Pictures"), 1),
            ]
        );
        assert_eq!(listing.files.len(), 5);
        assert_eq!(listing.remotes.len(), 5);
        assert_eq!(listing.remotes[0], "/sdcard/DCIM/Camera/a.jpg".to_string());
    }

    #[test]
    fn an_older_version_names_folders_as_the_phone_does_and_keeps_one_folder_once() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Pixel 8_A");
        write_at(&root, "files/DCIM/Camera/a.jpg", "new a");
        write_at(&root, "files/DCIM/Camera/b.jpg", "b");
        write_at(&root, "sdcard_1234-ABCD/Music/s.mp3", "new s");
        write_at(
            &root,
            "history/r1/run.json",
            r#"{"started":1,"seq":1,"finished":true}"#,
        );
        write_at(
            &root,
            "history/r2/run.json",
            r#"{"started":2,"seq":2,"finished":true,"replaced":[{"path":"files/DCIM/Camera/a.jpg","size":5},{"path":"sdcard_1234-ABCD/Music/s.mp3","size":5}]}"#,
        );
        write_at(&root, "history/r2/files/DCIM/Camera/a.jpg", "old a");
        write_at(&root, "history/r2/sdcard_1234-ABCD/Music/s.mp3", "old s");

        for (version, history) in [(None, false), (Some("r1"), true)] {
            let listing = restore::backup_listing(&root, version).unwrap();
            let made = Made::of(&listing.files, &listing.remotes, &root, Sort::Name, 0);
            let dirs: Vec<_> = made.dirs.iter().map(|(k, n)| (dir_name(k), *n)).collect();

            assert_eq!(
                dirs,
                [
                    (on_screen("DCIM/Camera"), 2),
                    (on_screen("SD card 1234-ABCD: Music"), 1),
                ],
                "{version:?}"
            );
            if history {
                let a = listing
                    .files
                    .iter()
                    .position(|(p, ..)| p.ends_with("a.jpg"))
                    .unwrap();
                let b = listing
                    .files
                    .iter()
                    .position(|(p, ..)| p.ends_with("b.jpg"))
                    .unwrap();
                assert!(listing.files[a].0.starts_with(root.join("history/r2")));
                assert!(listing.files[b].0.starts_with(root.join("files")));
                assert_eq!(made.folders[a], made.folders[b]);
                let mut in_folder = files_in(&made.folders, Some(&made.folders[a]));
                sort_rows(&mut in_folder, &listing.files, &made.names, Sort::Name);
                let shown: Vec<_> = in_folder.iter().map(|&i| made.names[i].as_str()).collect();
                assert_eq!(shown, ["a.jpg", "b.jpg"]);
            }
        }
    }

    #[test]
    fn files_and_folders_show_their_real_phone_names_and_sort_by_them() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Pixel 8_A");
        write_at(&root, "files/Docs/What_So/_CON.txt", "con");
        write_at(&root, "files/Docs/What_So/a_b.txt", "colon");
        write_at(&root, "files/Docs/What_So/Zed.txt", "z");
        write_at(&root, "storage_SD card/Card_Docs/_CON.txt", "card");
        fs::write(
            root.join("renamed.txt"),
            "files/Docs/What_So/_CON.txt\t/sdcard/Docs/What:So/CON.txt\n\
             files/Docs/What_So/a_b.txt\t/sdcard/Docs/What:So/a:b.txt\n\
             files/Docs/What_So/Zed.txt\t/sdcard/Docs/What:So/Zed.txt\n",
        )
        .unwrap();
        fs::write(
            root.join("card-names.txt"),
            "storage_SD card/Card_Docs/_CON.txt\tstorage_SD card/Card:Docs/CON.txt\n",
        )
        .unwrap();
        let listing = restore::backup_listing(&root, None).unwrap();
        let made = Made::of(&listing.files, &listing.remotes, &root, Sort::Name, 0);

        let shown: Vec<_> = made.rows.iter().map(|&i| made.names[i].as_str()).collect();
        let dirs: Vec<_> = made.dirs.iter().map(|(k, n)| (dir_name(k), *n)).collect();
        let mut in_folder = files_in(&made.folders, made.dirs.first().map(|(k, _)| k.as_str()));
        sort_rows(&mut in_folder, &listing.files, &made.names, Sort::Name);
        let folder_names: Vec<_> = in_folder.iter().map(|&i| made.names[i].as_str()).collect();

        assert_eq!(shown, ["a:b.txt", "CON.txt", "CON.txt", "Zed.txt"]);
        assert_eq!(
            dirs,
            [
                (on_screen("Docs/What:So"), 3),
                (on_screen("SD card: Card:Docs"), 1),
            ]
        );
        assert_eq!(folder_names, ["a:b.txt", "CON.txt", "Zed.txt"]);
        assert!(
            listing
                .files
                .iter()
                .any(|(p, ..)| *p == root.join("files/Docs/What_So/_CON.txt"))
        );
    }

    /// Draws the open picker, which Esc then closes.
    fn close_the_picker(app: &mut App) {
        let ctx = app.ctx.clone();
        let t = tokens(false);
        let esc = egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        for events in [Vec::new(), vec![esc]] {
            let input = egui::RawInput {
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| app.picker_dialog(ui.ctx(), &t));
            out.textures_delta.clear();
        }
        assert!(app.picker.is_none());
    }

    #[test]
    fn picking_the_same_phone_files_again_keeps_the_very_set_picked_before() {
        let ctx = egui::Context::default();
        let mut app = App::with(
            ctx.clone(),
            crate::prefs::Prefs::from_kv(|_| None, std::env::temp_dir()),
        );
        assert!(app.apply_fixture(&ctx, "pixel").is_empty());
        let [a, b] = ["Documents/a.pdf", "Download/a.zip"];
        let picked: Arc<BTreeSet<String>> = Arc::new([a.into()].into());
        app.pick.only = picked.clone();

        app.open_phone_picker();
        close_the_picker(&mut app);
        assert!(Arc::ptr_eq(&app.pick.only, &picked));

        app.open_phone_picker();
        let p = app.picker.as_mut().unwrap();
        p.chosen.remove(Path::new(a));
        p.chosen.insert(b.into());
        close_the_picker(&mut app);
        assert!(app.pick.only.iter().eq([b]));

        app.open_phone_picker();
        let p = app.picker.as_mut().unwrap();
        let every = p.files.iter().flatten().flatten().map(|f| f.0.clone());
        p.chosen.replace(every.collect());
        close_the_picker(&mut app);
        assert!(app.pick.only.is_empty(), "every file: by type and folder");
    }

    #[test]
    fn choosing_the_same_files_to_restore_again_keeps_the_very_set_chosen_before() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Pixel 8_A");
        write_at(&root, "files/a.jpg", "a");
        write_at(&root, "files/b.jpg", "b");
        let [a, b, c] = ["a", "b", "c"].map(|n| root.join(format!("files/{n}.jpg")));
        let mut app = App::with(
            egui::Context::default(),
            crate::prefs::Prefs::from_kv(|_| None, std::env::temp_dir()),
        );
        let chosen = Arc::new(HashSet::from([a.clone()]));
        app.only = Some((root.clone(), chosen.clone(), 2));
        let choose = |app: &mut App, tick: Option<&PathBuf>| {
            let ticked = ticked_once_listed(app, &root, false);
            let p = app.picker.as_mut().unwrap();
            p.chosen = ticked.into();
            p.chosen.extend(tick.cloned());
            close_the_picker(app);
            app.only.clone()
        };

        let (_, files, total) = choose(&mut app, None).unwrap();
        assert!(Arc::ptr_eq(&files, &chosen));
        assert_eq!(total, 2);

        // Another file came into the backup: the same choice, now one of three.
        write_at(&root, "files/c.jpg", "c");
        let (_, files, total) = choose(&mut app, None).unwrap();
        assert_eq!((&files, total), (&chosen, 3));

        let (_, files, total) = choose(&mut app, Some(&b)).unwrap();
        assert_eq!((&*files, total), (&HashSet::from([a, b]), 3));

        assert!(choose(&mut app, Some(&c)).is_none(), "every file");
    }

    /// What the picker holds ticked once the backup `root` is listed, opened as `delete` says.
    fn ticked_once_listed(app: &mut App, root: &Path, delete: bool) -> HashSet<PathBuf> {
        let ctx = app.ctx.clone();
        app.open_picker(&ctx, root.to_path_buf(), delete);
        let p = app.picker.as_mut().unwrap();
        let found = p.rx.recv_timeout(Duration::from_secs(30)).unwrap();
        let (tx, rx) = mpsc::channel();
        tx.send(found).unwrap();
        p.rx = rx;
        let t = tokens(false);
        let mut out = ctx.run_ui(Default::default(), |ui| app.picker_dialog(ui.ctx(), &t));
        out.textures_delta.clear();
        let p = app.picker.as_mut().unwrap();
        std::mem::take(&mut p.chosen).into_set()
    }

    #[test]
    fn a_photo_looked_at_closer_keeps_its_buttons_in_the_smallest_window() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Pixel 8_A");
        let photo = root.join("files/DCIM/Camera/PXL_20240817_183455123.NIGHT.jpg");
        write_at(
            &root,
            "files/DCIM/Camera/PXL_20240817_183455123.NIGHT.jpg",
            "no photo",
        );
        let mut app = App::with(
            egui::Context::default(),
            crate::prefs::Prefs::from_kv(|_| None, std::env::temp_dir()),
        );
        ticked_once_listed(&mut app, &root, false);
        app.picker.as_mut().unwrap().big = Some((photo, Some(None)));

        let window = Window::of(&mut app, SMALLEST);

        for name in ["Back to the files", "Open in Photos"] {
            assert!(window.whole(window.control(name).unwrap().at), "{name}");
            assert!(!window.find(name).unwrap().cut, "{name}");
        }
        assert!(window.sees("PXL_2024"));
    }

    #[test]
    fn numbers_in_names_go_by_their_size() {
        let mut names = [
            "IMG 10.jpg",
            "img 1.jpg",
            "IMG 2.jpg",
            "IMG 11.jpg",
            "Cat.jpg",
        ];

        names.sort_by_cached_key(|n| by_number(n));

        let sorted = [
            "Cat.jpg",
            "img 1.jpg",
            "IMG 2.jpg",
            "IMG 10.jpg",
            "IMG 11.jpg",
        ];
        assert_eq!(names, sorted);
    }

    #[test]
    fn choosing_files_to_delete_takes_away_the_last_results_words() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Pixel 8_A");
        write_at(&root, "files/b.jpg", "b");
        let mut app = App::with(
            egui::Context::default(),
            crate::prefs::Prefs::from_kv(|_| None, std::env::temp_dir()),
        );
        app.tab = Tab::Tools;
        app.tool_msg = Some(("phone", Ok("Deleted 108 files from the phone.".into())));
        ticked_once_listed(&mut app, &root, true);
        let mut window = Window::of(&mut app, NORMAL);

        window.press(&mut app, "Done");

        assert!(app.picker.is_none());
        assert!(app.tool_msg.is_none());
    }

    #[test]
    fn a_tick_of_a_file_no_longer_in_the_backup_is_forgotten() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Pixel 8_A");
        write_at(&root, "files/b.jpg", "b");
        let mut app = App::with(
            egui::Context::default(),
            crate::prefs::Prefs::from_kv(|_| None, std::env::temp_dir()),
        );
        // Counted with the files there, it would make "all ticked", and b.jpg would go back.
        let gone = HashSet::from([root.join("files/a.jpg")]);
        app.only = Some((root.clone(), Arc::new(gone.clone()), 2));
        assert!(ticked_once_listed(&mut app, &root, false).is_empty());

        app.free_pick = Some((root.clone(), Arc::new(gone)));
        assert!(ticked_once_listed(&mut app, &root, true).is_empty());
    }

    /// Only the latest copies are compared with the phone.
    #[test]
    fn choosing_files_to_delete_from_the_phone_lists_the_latest_whatever_version_is_chosen() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Pixel 8_A");
        write_at(&root, "files/a.jpg", "new");
        for (run, n) in [("r1", 1), ("r2", 2)] {
            let record = format!(r#"{{"started": {n}, "seq": {n}, "finished": true}}"#);
            write_at(&root, &format!("history/{run}/run.json"), &record);
        }
        write_at(&root, "history/r2/files/a.jpg", "old");
        let mut app = App::with(
            egui::Context::default(),
            crate::prefs::Prefs::from_kv(|_| None, std::env::temp_dir()),
        );
        app.use_version(root.clone(), Some("r1".into()));

        let ctx = app.ctx.clone();
        for (delete, want) in [(true, "files/a.jpg"), (false, "history/r2/files/a.jpg")] {
            app.open_picker(&ctx, root.clone(), delete);
            let p = app.picker.as_mut().unwrap();
            let Found::List(Ok(listed)) = p.rx.recv_timeout(Duration::from_secs(30)).unwrap()
            else {
                panic!("no list");
            };
            assert_eq!(listed.listing.files[0].0, root.join(want));
        }
    }

    #[test]
    fn the_picker_shows_phone_names_and_ticks_the_backup_paths() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Pixel 8_A");
        write_at(&root, "files/Docs/_CON.txt", "con");
        fs::write(
            root.join("renamed.txt"),
            "files/Docs/_CON.txt\t/sdcard/Docs/CON.txt\n",
        )
        .unwrap();
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut app = App::with(
            ctx.clone(),
            crate::prefs::Prefs::from_kv(|_| None, std::env::temp_dir()),
        );
        app.open_picker(&ctx, root.clone(), false);
        let p = app.picker.as_mut().unwrap();
        let found = p.rx.recv_timeout(Duration::from_secs(30)).unwrap();
        let Found::List(Ok(listed)) = &found else {
            panic!("the list did not arrive");
        };
        let local = root.join("files/Docs/_CON.txt");
        assert_eq!(listed.made.names, ["CON.txt"]);
        assert_eq!(dir_name(&listed.made.folders[0]), "Docs");
        assert_eq!(listed.listing.files[0].0, local);

        let (tx, rx) = mpsc::channel();
        tx.send(found).unwrap();
        app.picker.as_mut().unwrap().rx = rx;
        let t = tokens(false);
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                vec2(900.0, 700.0),
            )),
            ..Default::default()
        };
        let mut labels = Vec::new();
        for _ in 0..3 {
            let mut out = ctx.run_ui(input.clone(), |ui| {
                app.picker_dialog(ui.ctx(), &t);
            });
            out.textures_delta.clear();
            if let Some(update) = out.platform_output.accesskit_update {
                for (_, node) in update.nodes {
                    if let Some(label) = node.label() {
                        labels.push(label.to_string());
                    }
                }
            }
        }
        let p = app.picker.as_ref().unwrap();
        assert!(p.chosen.contains(&local));
        assert!(!p.chosen.contains(Path::new("/sdcard/Docs/CON.txt")));
        assert_eq!(p.files.as_ref().unwrap().as_ref().unwrap()[0].0, local);
        assert!(labels.iter().any(|l| l == "CON.txt"), "{labels:?}");
        assert!(labels.iter().any(|l| l == "Docs (1)"), "{labels:?}");
        assert!(!labels.iter().any(|l| l == "_CON.txt"), "{labels:?}");
    }
}
