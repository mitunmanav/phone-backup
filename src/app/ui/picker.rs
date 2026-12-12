use crate::*;

/// What the file picker's worker sends back.
pub(crate) enum Found {
    List(Result<restore::Listing, String>),
    Thumb(PathBuf, Option<egui::ColorImage>),
}

/// The open "Choose files" dialog. Dropping it ends its worker thread.
pub(crate) struct Picker {
    pub(crate) folder: PathBuf,
    /// None while the worker reads the backup.
    pub(crate) files: Option<Listed>,
    /// What the list leaves out because it could not be read.
    pub(crate) note: Option<String>,
    /// `restore::flags` of each file.
    pub(crate) flags: Vec<u8>,
    pub(crate) chosen: HashSet<PathBuf>,
    /// None: not a picture this app can show.
    pub(crate) thumbs: HashMap<PathBuf, Option<egui::TextureHandle>>,
    /// The rows last asked for, so the worker hears only of changes.
    pub(crate) asked: Vec<PathBuf>,
    pub(crate) ask: mpsc::Sender<Vec<PathBuf>>,
    pub(crate) rx: mpsc::Receiver<Found>,
    /// Choosing files to delete from the phone, not to restore.
    pub(crate) delete: bool,
    /// Each folder of the list with how many files it holds, worked out once.
    pub(crate) dirs: Vec<(PathBuf, usize)>,
    /// The folder whose files are shown; None shows them all.
    pub(crate) dir: Option<PathBuf>,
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

/// Thumbnails kept loaded at most, beyond those on screen: scrolling through 100,000 photos
/// must not keep them all in memory.
const THUMBS_KEPT: usize = 400;

/// A tile of the picker's grid, and the room for its name under it.
const TILE: f32 = 112.0;
const TILE_NAME: f32 = 20.0;

/// Each folder holding files in `list`, in order, with how many files it holds itself.
fn folders_of(list: &[(PathBuf, u64, i64)]) -> Vec<(PathBuf, usize)> {
    let mut held = std::collections::BTreeMap::<PathBuf, usize>::new();
    for (path, ..) in list {
        *held
            .entry(path.parent().map(Path::to_path_buf).unwrap_or_default())
            .or_default() += 1;
    }
    held.into_iter().collect()
}

/// The places in `list` of the files right in `dir`, or of every file.
fn files_in(list: &[(PathBuf, u64, i64)], dir: Option<&Path>) -> Vec<usize> {
    (0..list.len())
        .filter(|&i| dir.is_none_or(|d| list[i].0.parent() == Some(d)))
        .collect()
}

/// A folder of the list as the user knows it: inside the backup's files, or as it is.
fn dir_name(dir: &Path, folder: &Path) -> String {
    let inside = dir
        .strip_prefix(folder.join("files"))
        .or_else(|_| dir.strip_prefix(folder))
        .unwrap_or(dir);
    if inside.as_os_str().is_empty() {
        "Not in a folder".into()
    } else {
        inside.display().to_string()
    }
}

/// Frees the thumbnails not on screen once more than `keep` are loaded. They are made again
/// when scrolled back to.
pub(crate) fn forget_thumbs<T>(thumbs: &mut HashMap<PathBuf, T>, shown: &[PathBuf], keep: usize) {
    if thumbs.len() > keep {
        thumbs.retain(|path, _| shown.contains(path));
    }
}

/// What a file holds, by its name, for the button on its tile.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Media {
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
fn media(path: &Path) -> Option<Media> {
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
        let ext: String = store::plain_path(path)
            .extension()
            .map(|e| e.to_string_lossy().to_uppercase())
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
            open_button(ui, t, resp.id, c, glyph, hint)
        })
        .is_some_and(|r| r.clicked());
    let name = store::plain_path(path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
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
        dir_name(path.parent().unwrap_or(path), &p.folder)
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
    chosen: &mut HashSet<PathBuf>,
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
    at: &Path,
    forward: bool,
) -> Option<PathBuf> {
    let here = rows.iter().position(|&i| list[i].0 == at)?;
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
    let mut back = false;
    let unshown = matches!(read, Some(None));
    let bar = vec2(ui.available_width(), HIT);
    ui.allocate_ui_with_layout(bar, Layout::left_to_right(Align::Center), |ui| {
        back = ui.button("Back to the files").clicked();
        ui.add_space(8.0);
        let mut on = p.chosen.contains(&path);
        let name = store::plain_path(&path)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if ui.checkbox(&mut on, name).changed() {
            if on {
                p.chosen.insert(path.clone());
            } else {
                p.chosen.remove(&path);
            }
        }
        if unshown && ui.button("Open in Photos").clicked() {
            seen.outside = Some(path.clone());
        }
    });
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
        let to = neighbour(&p.rows, list, &path, forward)?;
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

/// An 80 px square preview of a picture, turned the way the camera held it.
pub(crate) fn thumbnail(path: &Path) -> Option<egui::ColorImage> {
    picture(path, |img| img.resize_to_fill(80, 80, FilterType::Triangle))
}

/// A video tile's picture: the one Windows makes, as File Explorer shows it, 128 px square.
/// None for a protected video, which Windows cannot read, and for anything but a video.
fn video_picture(path: &Path) -> Option<egui::ColorImage> {
    // Sealed or not, asked here and not in store: Windows makes the picture from the file on
    // disk itself, so it has none for a sealed one.
    if store::is_sealed(path) || media(path) != Some(Media::Video) {
        return None;
    }
    let img = windows_preview(path, 256)?.resize_to_fill(128, 128, FilterType::Triangle);
    let rgba = img.to_rgba8();
    Some(egui::ColorImage::from_rgba_unmultiplied(
        [rgba.width() as usize, rgba.height() as usize],
        &rgba,
    ))
}

/// The preview picture Windows itself makes of `path`, at least `px` on its short side where it
/// can: None when Windows has none for that type of file.
#[cfg(windows)]
fn windows_preview(path: &Path, px: i32) -> Option<image::DynamicImage> {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::SIZE;
    use windows_sys::Win32::Graphics::Gdi::{DeleteObject, HBITMAP};
    use windows_sys::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
    use windows_sys::Win32::UI::Shell::{
        SHCreateItemFromParsingName, SIIGBF_BIGGERSIZEOK, SIIGBF_THUMBNAILONLY,
    };
    use windows_sys::core::{GUID, HRESULT};

    /// IShellItemImageFactory: IUnknown's three methods, then GetImage.
    #[repr(C)]
    struct Factory {
        _query_interface: usize,
        _add_ref: usize,
        release: unsafe extern "system" fn(*mut c_void) -> u32,
        get_image: unsafe extern "system" fn(*mut c_void, SIZE, i32, *mut HBITMAP) -> HRESULT,
    }
    const IID_FACTORY: GUID = GUID::from_u128(0xbcc18b79_ba16_442f_80c4_8a59c30c463b);

    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: COM is started and ended on this thread around the calls; the factory is
    // released once, and the bitmap it made is deleted once, after its pixels are copied.
    unsafe {
        let started = CoInitializeEx(std::ptr::null(), COINIT_MULTITHREADED as u32) >= 0;
        let mut item: *mut c_void = std::ptr::null_mut();
        let mut bitmap: HBITMAP = std::ptr::null_mut();
        if SHCreateItemFromParsingName(wide.as_ptr(), std::ptr::null_mut(), &IID_FACTORY, &mut item)
            >= 0
            && !item.is_null()
        {
            let methods = &**(item as *const *const Factory);
            // Only a real preview: never the type's icon, which says nothing about the video.
            let flags = SIIGBF_THUMBNAILONLY | SIIGBF_BIGGERSIZEOK;
            if (methods.get_image)(item, SIZE { cx: px, cy: px }, flags, &mut bitmap) < 0 {
                bitmap = std::ptr::null_mut();
            }
            (methods.release)(item);
        }
        let picture = (!bitmap.is_null())
            .then(|| bitmap_picture(bitmap))
            .flatten();
        if !bitmap.is_null() {
            DeleteObject(bitmap);
        }
        if started {
            CoUninitialize();
        }
        picture
    }
}

#[cfg(not(windows))]
fn windows_preview(_: &Path, _: i32) -> Option<image::DynamicImage> {
    None
}

/// The pixels of a Windows bitmap, top row first.
#[cfg(windows)]
unsafe fn bitmap_picture(
    bitmap: windows_sys::Win32::Graphics::Gdi::HBITMAP,
) -> Option<image::DynamicImage> {
    use windows_sys::Win32::Graphics::Gdi::{
        BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC,
        GetDIBits, GetObjectW,
    };
    // SAFETY: the caller passes a live bitmap; every buffer handed to Windows is the size it
    // is told.
    unsafe {
        let mut about: BITMAP = std::mem::zeroed();
        let asked = size_of::<BITMAP>() as i32;
        if GetObjectW(bitmap, asked, (&raw mut about).cast()) == 0 {
            return None;
        }
        let (w, h) = (about.bmWidth, about.bmHeight.abs());
        if w <= 0 || h <= 0 || w > 4096 || h > 4096 {
            return None;
        }
        let mut info: BITMAPINFO = std::mem::zeroed();
        info.bmiHeader = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            // Negative: top row first.
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..std::mem::zeroed()
        };
        let mut px = vec![0u8; w as usize * h as usize * 4];
        let dc = CreateCompatibleDC(std::ptr::null_mut());
        // Out of GDI handles: no picture, rather than reading through a null handle.
        if dc.is_null() {
            return None;
        }
        let rows = GetDIBits(
            dc,
            bitmap,
            0,
            h as u32,
            px.as_mut_ptr().cast(),
            &mut info,
            DIB_RGB_COLORS,
        );
        DeleteDC(dc);
        if rows != h {
            return None;
        }
        // Blue, green, red, alpha: to red, green, blue, alpha. A video's picture has no alpha
        // at all, which means it is solid.
        let solid = px.as_chunks::<4>().0.iter().all(|p| p[3] == 0);
        for p in px.as_chunks_mut::<4>().0 {
            p.swap(0, 2);
            if solid {
                p[3] = 255;
            }
        }
        image::RgbaImage::from_raw(w as u32, h as u32, px).map(image::DynamicImage::ImageRgba8)
    }
}

/// A picker tile's picture: 128 px square, so it stays sharp on the 112 px tile.
fn tile_picture(path: &Path) -> Option<egui::ColorImage> {
    picture(path, |img| {
        img.resize_to_fill(128, 128, FilterType::Triangle)
    })
}

/// A picture to look at, at most 1600 px on its long side.
fn large(path: &Path) -> Option<egui::ColorImage> {
    picture(path, |img| {
        if img.width() > 1600 || img.height() > 1600 {
            img.resize(1600, 1600, FilterType::Triangle)
        } else {
            img
        }
    })
}

use image::imageops::FilterType;

/// The picture at `path`, sealed or not, made smaller by `shape` and turned upright.
fn picture(
    path: &Path,
    shape: impl FnOnce(image::DynamicImage) -> image::DynamicImage,
) -> Option<egui::ColorImage> {
    // Only pictures are opened: a video would be read whole for nothing. A picture is read
    // whole, opened when sealed, so one past 64 MiB has no preview.
    let picture = store::plain_path(path).extension().is_some_and(|e| {
        ["jpg", "jpeg", "png", "webp", "gif"]
            .iter()
            .any(|p| e.eq_ignore_ascii_case(p))
    });
    if !picture || !fs::metadata(path).is_ok_and(|m| m.len() < 64 << 20) {
        return None;
    }
    let bytes = store::read_file(path).ok()?;
    small(image::ImageReader::new(std::io::Cursor::new(bytes)), shape)
}

/// Most pixels a preview decodes: a 100-megapixel photo is about 400 MB in memory, sealed or
/// not, so a larger one is shown without a preview.
const MAX_PREVIEW_PIXELS: u64 = 100_000_000;

/// The picture `reader` holds, made smaller by `shape` and turned upright.
fn small<R: std::io::BufRead + std::io::Seek>(
    reader: image::ImageReader<R>,
    shape: impl FnOnce(image::DynamicImage) -> image::DynamicImage,
) -> Option<egui::ColorImage> {
    small_within(reader, shape, MAX_PREVIEW_PIXELS)
}

/// `small`, for a picture of at most `most` pixels, which its header gives before any are made.
fn small_within<R: std::io::BufRead + std::io::Seek>(
    reader: image::ImageReader<R>,
    shape: impl FnOnce(image::DynamicImage) -> image::DynamicImage,
    most: u64,
) -> Option<egui::ColorImage> {
    use image::ImageDecoder;
    let mut decoder = reader.with_guessed_format().ok()?.into_decoder().ok()?;
    let (w, h) = decoder.dimensions();
    if u64::from(w) * u64::from(h) > most {
        return None;
    }
    let turn = decoder.orientation().ok()?;
    let mut img = shape(image::DynamicImage::from_decoder(decoder).ok()?);
    img.apply_orientation(turn);
    let rgba = img.to_rgba8();
    Some(egui::ColorImage::from_rgba_unmultiplied(
        [rgba.width() as usize, rgba.height() as usize],
        &rgba,
    ))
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
        let none = ui.button("Select none").clicked();
        (ui.button("Select all").clicked(), none)
    } else {
        let all = ui.button("Select all").clicked();
        let none = ui.button("Select none").clicked();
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
        let cancel = ui.button("Cancel").clicked();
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
fn open_plain(path: &Path) -> Result<Option<PathBuf>, String> {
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
    phone::explorer()
        .arg(&opened.path)
        .spawn()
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

/// Puts `rows`, places in `list`, in the order `by`. Files that tie keep the list's order.
fn sort_rows(rows: &mut [usize], list: &[(PathBuf, u64, i64)], by: Sort) {
    use std::cmp::Reverse;
    let name = |i: usize| {
        store::plain_path(&list[i].0)
            .file_name()
            .map(|n| n.to_string_lossy().to_lowercase())
            .unwrap_or_default()
    };
    let kind = |i: usize| {
        store::plain_path(&list[i].0)
            .extension()
            .map(|e| e.to_string_lossy().to_lowercase())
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
        sort_rows(&mut p.rows, list, p.sort);
        p.anchor = None;
    }
}

/// The folders, each with how many files it holds: one shows only its own files.
fn folder_list(ui: &mut egui::Ui, p: &mut Picker, list: &[(PathBuf, u64, i64)]) {
    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
    let mut to = None;
    let all = format!("All files ({})", count(list.len()));
    if ui.selectable_label(p.dir.is_none(), all).clicked() {
        to = Some(None);
    }
    for (dir, n) in &p.dirs {
        let name = dir_name(dir, &p.folder);
        let on = p.dir.as_ref() == Some(dir);
        if ui
            .selectable_label(on, format!("{name} ({})", count(*n)))
            .on_hover_text(name)
            .clicked()
        {
            to = Some(Some(dir.clone()));
        }
    }
    if let Some(dir) = to {
        p.rows = files_in(list, dir.as_deref());
        sort_rows(&mut p.rows, list, p.sort);
        p.dir = dir;
        p.big = None;
        p.anchor = None;
    }
}

/// The folder list as a drop-down `width` points wide, for a narrow window.
fn folder_menu(ui: &mut egui::Ui, p: &mut Picker, list: &[(PathBuf, u64, i64)], width: f32) {
    let shown = match &p.dir {
        Some(dir) => dir_name(dir, &p.folder),
        None => format!("All files ({})", count(list.len())),
    };
    egui::ComboBox::from_id_salt("picker folder")
        .selected_text(shown)
        .width(width)
        .truncate()
        .show_ui(ui, |ui| folder_list(ui, p, list));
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

impl App {
    /// Opens the file picker; a worker lists the backup, then makes previews of the rows in view.
    pub(crate) fn open_picker(&mut self, ctx: &egui::Context, folder: PathBuf, delete: bool) {
        let (ask, asks) = mpsc::channel::<Vec<PathBuf>>();
        let (tx, rx) = mpsc::channel();
        let (ctx, dir) = (ctx.clone(), folder.clone());
        let version = self.version_of(&folder);
        thread::spawn(move || {
            let send = |f: Found| {
                ctx.request_repaint();
                tx.send(f).is_ok()
            };
            if !send(Found::List(restore::backup_listing(
                &dir,
                version.as_deref(),
            ))) {
                return;
            }
            let mut todo = Vec::new();
            loop {
                // Only the rows in view now: rows scrolled past are never decoded.
                while let Ok(rows) = asks.try_recv() {
                    todo = rows;
                }
                if todo.is_empty() {
                    match asks.recv() {
                        Ok(rows) => todo = rows,
                        Err(_) => return,
                    }
                    continue;
                }
                let path = todo.remove(0);
                let img = tile_picture(&path).or_else(|| video_picture(&path));
                if !send(Found::Thumb(path, img)) {
                    return;
                }
            }
        });
        self.picker = Some(Picker {
            folder,
            files: None,
            note: None,
            flags: Vec::new(),
            chosen: HashSet::new(),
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
            sort: Sort::Name,
        });
    }

    /// Opens the picker on the USB-debugging phone's files, as its sizes were read, to choose
    /// single files to back up. The files picked before are ticked, or every file when none were.
    pub(crate) fn open_phone_picker(&mut self) {
        let Some((_, Some((files, _)))) = &self.sizes else {
            return;
        };
        let mut list: Vec<(PathBuf, u64, i64)> = files
            .iter()
            .map(|(rel, n)| (PathBuf::from(rel), *n, 0))
            .collect();
        // A path on the phone and on its SD card is one choice, as `Pick::wants` sees it.
        list.sort();
        list.dedup_by(|a, b| a.0 == b.0);
        let chosen = list
            .iter()
            .map(|(f, ..)| f)
            .filter(|f| {
                self.pick.only.is_empty()
                    || f.to_str().is_some_and(|rel| self.pick.only.contains(rel))
            })
            .cloned()
            .collect();
        // No worker: there is no listing to read and no previews to make.
        let (ask, _) = mpsc::channel();
        let (_, rx) = mpsc::channel();
        self.picker = Some(Picker {
            folder: PathBuf::new(),
            note: None,
            flags: Vec::new(),
            chosen,
            thumbs: HashMap::new(),
            asked: Vec::new(),
            ask,
            rx,
            delete: false,
            dirs: folders_of(&list),
            dir: None,
            rows: {
                let mut rows = files_in(&list, None);
                sort_rows(&mut rows, &list, Sort::Name);
                rows
            },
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
                Found::List(listing) => {
                    let list = listing.map(|l| {
                        p.note = l.note();
                        l.files
                    });
                    if let Ok(list) = &list {
                        p.chosen = match (&self.only, &self.free_pick) {
                            // Nothing is chosen for deleting until the user ticks it.
                            (_, Some((folder, chosen))) if p.delete && *folder == p.folder => {
                                chosen.clone()
                            }
                            _ if p.delete => HashSet::new(),
                            (Some((folder, chosen, _)), _) if *folder == p.folder => {
                                (**chosen).clone()
                            }
                            _ => list.iter().map(|(f, ..)| f.clone()).collect(),
                        };
                        let now = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map_or(0, |d| d.as_secs() as i64);
                        p.flags = restore::flags(list, now);
                        p.dirs = folders_of(list);
                        p.rows = files_in(list, None);
                        sort_rows(&mut p.rows, list, p.sort);
                    }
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
                        // Files that may not be worth restoring, one button per reason.
                        let flagged: Vec<_> = FLAGS
                            .iter()
                            .map(|&(bit, word)| {
                                // Only ticked ones: once unticked, the button goes away.
                                let n = list
                                    .iter()
                                    .zip(&p.flags)
                                    .filter(|((path, ..), f)| {
                                        *f & bit != 0 && p.chosen.contains(path)
                                    })
                                    .count();
                                (bit, word, n)
                            })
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
                                    if ui.button(label).clicked() {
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
                                        |ui| {
                                            egui::ScrollArea::vertical()
                                                .id_salt("picker folders")
                                                .max_height(height)
                                                .auto_shrink([false, false])
                                                .show(ui, |ui| folder_list(ui, p, list));
                                        },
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
        // The copies made to open files go: any still held open go when the app closes.
        if close && let Some(p) = &mut self.picker {
            if let Some(f) = p.fetch.take() {
                f.stop.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            for dir in p.copies.drain(..) {
                let _ = fs::remove_dir_all(dir);
            }
        }
        // Esc or a click outside keeps the choice too: nothing has changed on the phone yet.
        if close
            && let Some(p) = self.picker.take()
            && let Some(Ok(list)) = p.files
        {
            if p.delete {
                self.free_pick = Some((p.folder, p.chosen));
                return;
            }
            // All or none ticked: the backup goes by type, folder and size again.
            if p.phone {
                self.pick.only = if p.chosen.len() < list.len() {
                    p.chosen
                        .iter()
                        .filter_map(|f| f.to_str().map(str::to_string))
                        .collect()
                } else {
                    BTreeSet::new()
                };
                return;
            }
            self.only =
                (p.chosen.len() < list.len()).then(|| (p.folder, Arc::new(p.chosen), list.len()));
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
            |app, r| {
                if let Some(p) = &mut app.picker {
                    match r.and_then(|r| r) {
                        Ok(copy) => p.copies.extend(copy),
                        Err(why) => p.said = Some(why),
                    }
                }
            },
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
        p.copies.push(dir.clone());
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
        self.later(
            move || backup::pull_one(&serial, &rel, &to, &stop),
            move |app, r| app.fetched(&key, r.and_then(|r| r)),
        );
    }

    /// A copy from the phone ended: its file is opened, or why not is said. A copy cancelled,
    /// or ended for a newer one, says nothing.
    fn fetched(&mut self, key: &Path, r: Result<(), String>) {
        let Some(p) = &mut self.picker else { return };
        let Some(f) = p.fetch.take_if(|f| f.key == key) else {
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
            self.export_msg = None;
            self.restore_msg = None;
        }
    }

    /// Re-reads the backups in `folder` off the window's thread (a network folder may be slow or
    /// gone) and keeps the choice when it is still there. A listing that arrives after a newer
    /// one was asked for is dropped.
    pub(crate) fn scan(&mut self, folder: &std::path::Path) {
        if self.fixture != Fixture::Real {
            return;
        }
        self.scanned = folder.to_path_buf();
        self.scan_id += 1;
        self.scanning = true;
        let (asked, dir) = (self.scan_id, folder.to_path_buf());
        self.later(
            move || library::saved_backups(&dir),
            move |app, r| {
                if asked != app.scan_id {
                    return;
                }
                app.scanning = false;
                app.backups = r.unwrap_or_default();
                app.show_sizes();
                if !app
                    .backups
                    .iter()
                    .any(|b| Some(&b.path) == app.chosen.as_ref())
                {
                    app.choose(app.backups.first().map(|b| b.path.clone()));
                }
                app.add_up_sizes();
            },
        );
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
                        let n = disk::folder_size(&p);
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

    #[test]
    fn a_picture_over_the_pixel_limit_gets_no_preview() {
        let dir = tempfile::tempdir().unwrap();
        let pic = dir.path().join("wide.png");
        image::RgbImage::new(120, 60).save(&pic).unwrap();
        let open = || image::ImageReader::open(&pic).unwrap();

        assert!(small_within(open(), |i| i, 120 * 60).is_some());
        assert!(small_within(open(), |i| i, 120 * 60 - 1).is_none());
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
    fn previews_pictures_only() {
        let dir = tempfile::tempdir().unwrap();
        let (pic, text) = (dir.path().join("wide.png"), dir.path().join("note.jpg"));
        image::RgbImage::new(120, 60).save(&pic).unwrap();
        // A wrong extension does not fool it: the contents decide.
        fs::write(&text, "not a picture").unwrap();
        assert_eq!(thumbnail(&pic).unwrap().size, [80, 80]);
        assert!(thumbnail(&text).is_none());
    }

    #[test]
    fn thumbnails_off_screen_are_freed_once_too_many_are_loaded() {
        let path = |n: usize| PathBuf::from(format!("{n}.jpg"));
        let mut thumbs: HashMap<PathBuf, ()> = (0..5).map(|n| (path(n), ())).collect();
        forget_thumbs(&mut thumbs, &[path(3)], 10);
        assert_eq!(thumbs.len(), 5, "few enough to keep");
        forget_thumbs(&mut thumbs, &[path(3), path(4)], 4);
        assert_eq!(thumbs.len(), 2);
        assert!(thumbs.contains_key(&path(3)) && thumbs.contains_key(&path(4)));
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

    #[cfg(windows)]
    #[test]
    fn windows_makes_previews_of_what_it_can_and_keeps_their_colours() {
        let dir = tempfile::tempdir().unwrap();
        // Red on the left half, blue on the right.
        let pic = dir.path().join("halves.png");
        image::RgbImage::from_fn(200, 100, |x, _| {
            if x < 100 {
                image::Rgb([220, 20, 20])
            } else {
                image::Rgb([20, 20, 220])
            }
        })
        .save(&pic)
        .unwrap();
        let text = dir.path().join("note.txt");
        fs::write(&text, "words").unwrap();

        let shown = windows_preview(&pic, 64)
            .expect("Windows previews a PNG")
            .to_rgba8();

        let (w, h) = shown.dimensions();
        let left = shown.get_pixel(w / 4, h / 2);
        let right = shown.get_pixel(3 * w / 4, h / 2);
        assert!(left[0] > 150 && left[2] < 100, "{left:?}");
        assert!(right[2] > 150 && right[0] < 100, "{right:?}");
        assert_eq!(left[3], 255);
        // Never the type's icon: a text file has no preview.
        assert!(windows_preview(&text, 64).is_none());
    }

    #[test]
    fn files_sort_by_name_date_size_and_type() {
        let list = [
            (PathBuf::from(r"b\Zed.jpg"), 300, 10),
            (PathBuf::from(r"a\apple.mp4"), 900, 30),
            (PathBuf::from(r"a\Mango.jpg.pbenc"), 100, 20),
            (PathBuf::from(r"c\kiwi.pdf"), 300, 30),
        ];
        let order = |by| {
            let mut rows = vec![0, 1, 2, 3];
            sort_rows(&mut rows, &list, by);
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
        let mut chosen = HashSet::new();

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
        let step = |at: &str, forward| neighbour(&rows, &list, Path::new(at), forward);

        assert_eq!(step("a.jpg", true), Some("c.png".into()));
        assert_eq!(step("c.png", true), Some("e.heic".into()));
        assert_eq!(step("c.png", false), Some("a.jpg".into()));
        assert_eq!(step("e.heic", true), None);
        assert_eq!(step("a.jpg", false), None);
        // Only among the files shown: one folder's, say.
        assert_eq!(
            neighbour(&[0, 4], &list, Path::new("a.jpg"), true),
            Some("e.heic".into())
        );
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
        let backup = PathBuf::from(r"E:\b");
        let file = |p: &str| (backup.join("files").join(p), 1, 0);
        let list = [
            file(r"DCIM\Camera\a.jpg"),
            file(r"Download\x.pdf"),
            file(r"DCIM\Camera\b.jpg"),
            file(r"DCIM\c.jpg"),
            file("loose.txt"),
        ];

        let dirs = folders_of(&list);
        let names: Vec<_> = dirs
            .iter()
            .map(|(d, n)| (dir_name(d, &backup), *n))
            .collect();
        assert_eq!(
            names,
            [
                ("Not in a folder".to_string(), 1),
                (r"DCIM".into(), 1),
                (r"DCIM\Camera".into(), 2),
                (r"Download".into(), 1),
            ]
        );
        let camera = backup.join(r"files\DCIM\Camera");
        assert_eq!(files_in(&list, Some(&camera)), [0, 2]);
        assert_eq!(files_in(&list, None), [0, 1, 2, 3, 4]);
    }
}
