//! Small pictures of files: picture previews made here, video previews Windows makes, and
//! freeing the ones off screen.

use super::picker::{Media, media};
use super::previews::{Room, Turn};
use crate::*;
use image::imageops::FilterType;

/// Frees the thumbnails not on screen once more than `keep` are loaded. They are made again
/// when scrolled back to.
pub(crate) fn forget_thumbs<T>(thumbs: &mut HashMap<PathBuf, T>, shown: &[PathBuf], keep: usize) {
    if thumbs.len() > keep {
        thumbs.retain(|path, _| shown.contains(path));
    }
}

/// An 80 px square preview of a picture, turned the way the camera held it.
pub(crate) fn thumbnail(path: &Path) -> Option<egui::ColorImage> {
    picture(path, |img| square(&img, 80), Some(80), None)
}

/// A video tile's picture: the one Windows makes, as File Explorer shows it, 128 px square.
/// None for a protected video, which Windows cannot read, and for anything but a video. Windows is
/// asked for one at a time and takes all of the `room`, as it does not say how much it needs.
pub(super) fn video_picture(path: &Path, room: &Room) -> Option<egui::ColorImage> {
    // Sealed or not, asked here and not in store: Windows makes the picture from the file on
    // disk itself, so it has none for a sealed one.
    if store::is_sealed(path) || media(path) != Some(Media::Video) {
        return None;
    }
    let _place = room.turn()?.place(MAX_PREVIEW_PIXELS)?;
    Some(color_image(square(&windows_preview(path, 256)?, 128)))
}

/// `img` filling a square `side` px wide, with what sticks out cut off evenly: the picture
/// `DynamicImage::resize_to_fill` makes.
fn square(img: &image::DynamicImage, side: u32) -> image::DynamicImage {
    let (w, h) = resized(img, side, f64::max);
    resize(img, (w, h), ((w - side) / 2, (h - side) / 2), (side, side))
}

/// The whole of `img`, its long side `side` px: the picture `DynamicImage::resize` makes.
fn within(img: &image::DynamicImage, side: u32) -> image::DynamicImage {
    let size = resized(img, side, f64::min);
    resize(img, size, (0, 0), size)
}

/// The size `img` gets when the side that `pick` chooses becomes `side` px, its shape kept.
fn resized(img: &image::DynamicImage, side: u32, pick: fn(f64, f64) -> f64) -> (u32, u32) {
    let (w, h) = (f64::from(img.width()), f64::from(img.height()));
    let ratio = pick(f64::from(side) / w, f64::from(side) / h);
    let px = |long: f64| ((long * ratio).round() as u32).max(1);
    (px(w), px(h))
}

/// The part of `img` from `at`, `size` pixels, once the whole of it is made `whole` pixels: to the
/// last bit what the image crate's own triangle filter gives. That one works a pixel and a column
/// at a time, which on a photo takes several times as long as reading the photo itself, and makes
/// the parts that are cut off too. Kinds of pixel photos and screenshots do not have go to it.
fn resize(
    img: &image::DynamicImage,
    whole: (u32, u32),
    at: (u32, u32),
    size: (u32, u32),
) -> image::DynamicImage {
    use image::DynamicImage::{ImageLuma8, ImageLumaA8, ImageRgb8, ImageRgba8};
    use image::ImageBuffer;
    let (w, h) = size;
    let (old, line) = (img.as_bytes(), img.width() as usize);
    let columns = shares(img.width(), whole.0, at.0..at.0 + w);
    let rows = shares(img.height(), whole.1, at.1..at.1 + h);
    let ours = match img {
        ImageRgb8(_) => {
            ImageBuffer::from_raw(w, h, mixed::<3>(old, line, &columns, &rows)).map(ImageRgb8)
        }
        ImageRgba8(_) => {
            ImageBuffer::from_raw(w, h, mixed::<4>(old, line, &columns, &rows)).map(ImageRgba8)
        }
        ImageLuma8(_) => {
            ImageBuffer::from_raw(w, h, mixed::<1>(old, line, &columns, &rows)).map(ImageLuma8)
        }
        ImageLumaA8(_) => {
            ImageBuffer::from_raw(w, h, mixed::<2>(old, line, &columns, &rows)).map(ImageLumaA8)
        }
        _ => None,
    };
    ours.unwrap_or_else(|| {
        img.resize_exact(whole.0, whole.1, FilterType::Triangle)
            .crop_imm(at.0, at.1, w, h)
    })
}

/// Which rows (or columns) of a picture each of the new ones in `part` is made of when `from` of
/// them become `to`: the first one, and the share of that one and of each after it. The sums are
/// the image crate's, in its order, so they round the same way.
fn shares(from: u32, to: u32, part: std::ops::Range<u32>) -> Vec<(usize, Vec<f32>)> {
    let ratio = from as f32 / to as f32;
    let reach = ratio.max(1.0);
    part.map(|new| {
        let middle = (new as f32 + 0.5) * ratio;
        let first = ((middle - reach).floor() as i64).clamp(0, i64::from(from) - 1);
        let end = ((middle + reach).ceil() as i64).clamp(first + 1, i64::from(from));
        let middle = middle - 0.5;
        let mut shares: Vec<f32> = (first..end)
            .map(|old| (1.0 - ((old as f32 - middle) / reach).abs()).max(0.0))
            .collect();
        let sum: f32 = shares.iter().sum();
        shares.iter_mut().for_each(|share| *share /= sum);
        (first as usize, shares)
    })
    .collect()
}

/// The pixels that `columns` and `rows` (see [`shares`]) make of `old`, whose rows are `line`
/// pixels of `CH` bytes. Each new row is mixed from whole old rows, then its pixels from that one.
fn mixed<const CH: usize>(
    old: &[u8],
    line: usize,
    columns: &[(usize, Vec<f32>)],
    rows: &[(usize, Vec<f32>)],
) -> Vec<u8> {
    let line = line * CH;
    let mut out = Vec::with_capacity(columns.len() * rows.len() * CH);
    let mut row = vec![0f32; line];
    for (first, shares) in rows {
        row.fill(0.0);
        for (bytes, &share) in old[first * line..].chunks_exact(line).zip(shares) {
            for (sum, &byte) in row.iter_mut().zip(bytes) {
                *sum += f32::from(byte) * share;
            }
        }
        let row = row.as_chunks::<CH>().0;
        for (first, shares) in columns {
            let mut sums = [0f32; CH];
            for (pixel, &share) in row[*first..].iter().zip(shares) {
                for (sum, &colour) in sums.iter_mut().zip(pixel) {
                    *sum += colour * share;
                }
            }
            out.extend(sums.map(|sum| sum.clamp(0.0, 255.0).round() as u8));
        }
    }
    out
}

/// The RGBA pixels of `img`, as egui shows them: unmultiplied.
fn color_image(img: image::DynamicImage) -> egui::ColorImage {
    let rgba = img.into_rgba8();
    egui::ColorImage::from_rgba_unmultiplied([rgba.width() as usize, rgba.height() as usize], &rgba)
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

/// A picker tile's picture: 128 px square, so it stays sharp on the 112 px tile. Waits for its place
/// in `room`, which the tiles made side by side share.
pub(super) fn tile_picture(path: &Path, room: &Room) -> Option<egui::ColorImage> {
    picture(path, |img| square(&img, 128), Some(112), Some(room))
}

/// A picture to look at, at most 1600 px on its long side.
pub(super) fn large(path: &Path) -> Option<egui::ColorImage> {
    picture(
        path,
        |img| {
            if img.width() > 1600 || img.height() > 1600 {
                within(&img, 1600)
            } else {
                img
            }
        },
        None,
        None,
    )
}

/// The picture at `path`, sealed or not, made smaller by `shape` and turned upright, in its place
/// in `room` if there is one.
fn picture(
    path: &Path,
    shape: impl FnOnce(image::DynamicImage) -> image::DynamicImage,
    preview_min_side: Option<u32>,
    room: Option<&Room>,
) -> Option<egui::ColorImage> {
    // Only pictures are opened: a video would be read whole for nothing. A picture is read
    // whole, opened when sealed, so one past 64 MiB has no preview.
    let named = |kinds: &[&str]| {
        store::plain_path(path)
            .extension()
            .is_some_and(|e| kinds.iter().any(|k| e.eq_ignore_ascii_case(k)))
    };
    let heic = named(&["heic", "heif"]);
    if !(heic || named(&["jpg", "jpeg", "png", "webp", "gif"]))
        || !fs::metadata(path).is_ok_and(|m| m.len() < 64 << 20)
    {
        return None;
    }
    let turn = match room {
        Some(room) => Some(room.turn()?),
        None => None,
    };
    let bytes = store::read_file(path).ok()?;
    if heic {
        // Read as the HEIC to JPG tool reads it, which turns it upright.
        let (w, h) = tools::heic_size(&bytes)?;
        let pixels = w.saturating_mul(h);
        if pixels > MAX_PREVIEW_PIXELS {
            return None;
        }
        let _place = match turn {
            Some(turn) => Some(turn.place(pixels)?),
            None => None,
        };
        return Some(color_image(shape(tools::heic_picture(&bytes).ok()?)));
    }
    let reader = image::ImageReader::new(std::io::Cursor::new(bytes));
    small_pictured(reader, shape, MAX_PREVIEW_PIXELS, preview_min_side, turn)
}

/// Most pixels a preview decodes: a 100-megapixel photo is about 400 MB in memory, sealed or
/// not, so a larger one is shown without a preview.
pub(super) const MAX_PREVIEW_PIXELS: u64 = 100_000_000;

/// The picture `reader` holds, made smaller by `shape` and turned upright. `most` is the most
/// pixels its header may give before any are made; the photo's own small preview is used first
/// when one is there for a thumbnail at least `preview_min_side` px on its short side and shaped
/// like the photo. The picture is made in the place that `reading` gets it, if there is one.
fn small_pictured<R: std::io::BufRead + std::io::Seek>(
    reader: image::ImageReader<R>,
    shape: impl FnOnce(image::DynamicImage) -> image::DynamicImage,
    most: u64,
    preview_min_side: Option<u32>,
    reading: Option<Turn>,
) -> Option<egui::ColorImage> {
    use image::ImageDecoder;
    let reader = reader.with_guessed_format().ok()?;
    let jpeg = reader.format() == Some(image::ImageFormat::Jpeg);
    let mut decoder = reader.into_decoder().ok()?;
    let (w, h) = decoder.dimensions();
    let exif = if jpeg {
        decoder.exif_metadata().ok().flatten()
    } else {
        None
    };
    let turn = decoder.orientation().ok()?;
    let preview = match (preview_min_side, exif.as_deref()) {
        (Some(min_side), Some(exif)) => {
            exif_preview(exif).and_then(|jpeg| embedded_picture(jpeg, (w, h), min_side))
        }
        _ => None,
    };
    let (before, _place) = match preview {
        Some(img) => (img, None),
        None => {
            let pixels = u64::from(w) * u64::from(h);
            if pixels > most {
                return None;
            }
            let place = match reading {
                Some(turn) => Some(turn.place(pixels)?),
                None => None,
            };
            (image::DynamicImage::from_decoder(decoder).ok()?, place)
        }
    };
    let mut img = shape(before);
    img.apply_orientation(turn);
    Some(color_image(img))
}

/// Most pixels an embedded preview may have before it is left alone.
const MAX_EMBEDDED_PREVIEW_PIXELS: u64 = 4_000_000;

/// The photo's embedded preview, if it is a JPEG shaped like the photo and at least
/// `min_side` px on its short side.
fn embedded_picture(jpeg: &[u8], main: (u32, u32), min_side: u32) -> Option<image::DynamicImage> {
    use image::ImageDecoder;
    let reader = image::ImageReader::new(std::io::Cursor::new(jpeg))
        .with_guessed_format()
        .ok()?;
    if reader.format() != Some(image::ImageFormat::Jpeg) {
        return None;
    }
    let decoder = reader.into_decoder().ok()?;
    let (w, h) = decoder.dimensions();
    if w.min(h) < min_side || !same_shape(main, (w, h)) {
        return None;
    }
    if u64::from(w) * u64::from(h) > MAX_EMBEDDED_PREVIEW_PIXELS {
        return None;
    }
    image::DynamicImage::from_decoder(decoder).ok()
}

/// True when two picture sizes have the same width-to-height ratio within a small tolerance.
/// A 16:9 photo with a 4:3 preview padded with black bars does not match.
fn same_shape((aw, ah): (u32, u32), (bw, bh): (u32, u32)) -> bool {
    if aw == 0 || ah == 0 || bw == 0 || bh == 0 {
        return false;
    }
    let a = u64::from(aw) * u64::from(bh);
    let b = u64::from(bw) * u64::from(ah);
    a.abs_diff(b).saturating_mul(100) <= a.max(b).saturating_mul(2)
}

/// The bytes of a JPEG's Exif preview (the first IFD's JPEGInterchangeFormat at
/// 0x0201 and its length at 0x0202), if both are in bounds of `exif`.
fn exif_preview(exif: &[u8]) -> Option<&[u8]> {
    let little = if exif.starts_with(&[0x49, 0x49, 42, 0]) {
        true
    } else if exif.starts_with(&[0x4d, 0x4d, 0, 42]) {
        false
    } else {
        return None;
    };
    let read16 = |at: usize| read_u16(exif, at, little);
    let read32 = |at: usize| read_u32(exif, at, little);
    let ifd0 = usize::try_from(read32(4)?).ok()?;
    if ifd0 < 8 {
        return None;
    }
    let (_, _, next) = ifd_header(exif, ifd0, little)?;
    let next = usize::try_from(next).ok()?;
    if next < 8 {
        return None;
    }
    let (start, entries, _) = ifd_header(exif, next, little)?;
    let (mut offset, mut length) = (None, None);
    for k in 0..entries {
        let entry = start + 12 * k;
        let tag = read16(entry)?;
        let format = read16(entry + 2)?;
        let count = read32(entry + 4)?;
        if format == 4 && count == 1 {
            let value = read32(entry + 8)?;
            if tag == 0x0201 {
                offset = Some(value);
            } else if tag == 0x0202 {
                length = Some(value);
            }
        }
    }
    let offset = usize::try_from(offset?).ok()?;
    let length = usize::try_from(length?).ok()?;
    if offset < 8 || length == 0 {
        return None;
    }
    let end = offset.checked_add(length)?;
    exif.get(offset..end)
}

/// An IFD's entries start, entry count and next IFD offset, all within `exif`.
fn ifd_header(exif: &[u8], offset: usize, little: bool) -> Option<(usize, usize, u32)> {
    let entries = usize::from(read_u16(exif, offset, little)?);
    let start = offset.checked_add(2)?;
    let end = start.checked_add(entries.checked_mul(12)?)?;
    let next = read_u32(exif, end, little)?;
    Some((start, entries, next))
}

fn read_u16(bytes: &[u8], at: usize, little: bool) -> Option<u16> {
    let raw: [u8; 2] = bytes.get(at..at.checked_add(2)?)?.try_into().ok()?;
    Some(if little {
        u16::from_le_bytes(raw)
    } else {
        u16::from_be_bytes(raw)
    })
}

fn read_u32(bytes: &[u8], at: usize, little: bool) -> Option<u32> {
    let raw: [u8; 4] = bytes.get(at..at.checked_add(4)?)?.try_into().ok()?;
    Some(if little {
        u32::from_le_bytes(raw)
    } else {
        u32::from_be_bytes(raw)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_heic_photo_has_a_tile_and_can_be_looked_at_closer() {
        let photo = Path::new("tests/it/data/two-colors.heic");

        let tile = tile_picture(photo, &Room::default()).expect("a tile");
        assert_eq!(tile.size, [128, 128]);
        assert!(large(photo).is_some());
        assert!(large(Path::new("tests/it/data/damaged-rows.heic")).is_none());
    }

    /// A picture of made-up colours, the same ones every time.
    fn made_up(w: u32, h: u32) -> image::RgbaImage {
        let mut seed = w * 31 + h;
        image::RgbaImage::from_fn(w, h, |_, _| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            image::Rgba((seed ^ seed >> 15).to_le_bytes())
        })
    }

    #[test]
    fn a_smaller_picture_has_the_very_pixels_the_image_crate_gives_it() {
        use image::DynamicImage;
        // Photos both ways up, long strips, one pixel wide or high, squares, the size asked for
        // and one pixel either side of it, and pictures that are made larger.
        let sizes = [
            (640, 480),
            (479, 853),
            (300, 3),
            (2, 300),
            (1, 1),
            (1, 40),
            (300, 1),
            (7, 5),
            (31, 32),
            (32, 32),
            (33, 32),
            (64, 64),
            (97, 61),
            (128, 128),
            (129, 600),
        ];
        for (w, h) in sizes {
            let rgba = DynamicImage::ImageRgba8(made_up(w, h));
            let kinds = [
                DynamicImage::ImageRgb8(rgba.to_rgb8()),
                DynamicImage::ImageLuma8(rgba.to_luma8()),
                DynamicImage::ImageLumaA8(rgba.to_luma_alpha8()),
                DynamicImage::ImageRgb16(rgba.to_rgb16()),
                rgba,
            ];
            for img in &kinds {
                for side in [1, 32, 128] {
                    let about = format!("{w} x {h}, {:?}, to {side}", img.color());

                    let (ours, theirs) = (
                        [square(img, side), within(img, side)],
                        [
                            img.resize_to_fill(side, side, FilterType::Triangle),
                            img.resize(side, side, FilterType::Triangle),
                        ],
                    );

                    assert!(ours == theirs, "{about}");
                }
            }
        }
    }

    #[test]
    fn a_very_long_thin_picture_gets_a_preview_of_its_middle() {
        let dir = tempfile::tempdir().unwrap();
        let pic = dir.path().join("line.png");
        // 128 px wide, the whole of it would be 25 million px high.
        image::GrayImage::from_fn(1, 200_000, |_, y| {
            image::Luma([if y.abs_diff(100_000) < 10 { 200 } else { 0 }])
        })
        .save(&pic)
        .unwrap();

        let tile = tile_picture(&pic, &Room::default()).unwrap();

        assert_eq!(tile.size, [128, 128]);
        assert!(tile.pixels.iter().all(|px| px.r() == 200));
    }

    #[test]
    fn a_photo_is_not_decoded_once_the_picker_has_closed() {
        let dir = tempfile::tempdir().unwrap();
        let pic = save(&dir, "photo.jpg", &solid_jpeg(640, 480, [20, 20, 220]));
        let room = Room::default();
        assert!(tile_picture(&pic, &room).is_some());

        room.close();

        assert!(tile_picture(&pic, &room).is_none());
    }

    #[test]
    fn a_picture_over_the_pixel_limit_gets_no_preview() {
        let dir = tempfile::tempdir().unwrap();
        let pic = dir.path().join("wide.png");
        image::RgbImage::new(120, 60).save(&pic).unwrap();
        let open = || image::ImageReader::open(&pic).unwrap();

        assert!(small_pictured(open(), |i| i, 120 * 60, None, None).is_some());
        assert!(small_pictured(open(), |i| i, 120 * 60 - 1, None, None).is_none());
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

    fn encode_jpeg(img: &image::RgbImage) -> Vec<u8> {
        use image::ImageEncoder;
        let mut out = Vec::new();
        let enc = image::codecs::jpeg::JpegEncoder::new(&mut out);
        enc.write_image(
            img,
            img.width(),
            img.height(),
            image::ExtendedColorType::Rgb8,
        )
        .unwrap();
        out
    }

    fn solid_jpeg(w: u32, h: u32, color: [u8; 3]) -> Vec<u8> {
        encode_jpeg(&image::RgbImage::from_pixel(w, h, image::Rgb(color)))
    }

    fn halves_jpeg(w: u32, h: u32, vertical: bool, first: [u8; 3], second: [u8; 3]) -> Vec<u8> {
        encode_jpeg(&image::RgbImage::from_fn(w, h, |x, y| {
            let first_half = if vertical { y < h / 2 } else { x < w / 2 };
            image::Rgb(if first_half { first } else { second })
        }))
    }

    /// TIFF bytes with IFD0 holding optional orientation and IFD1 holding a preview JPEG.
    fn exif_with_preview(preview: &[u8], orientation: Option<u8>, big_endian: bool) -> Vec<u8> {
        let u16b = |v: u16| {
            if big_endian {
                v.to_be_bytes()
            } else {
                v.to_le_bytes()
            }
        };
        let u32b = |v: u32| {
            if big_endian {
                v.to_be_bytes()
            } else {
                v.to_le_bytes()
            }
        };
        let entries0 = usize::from(orientation.is_some());
        let ifd1 = 8 + 2 + entries0 * 12 + 4;
        let data_at = ifd1 + 2 + 2 * 12 + 4;
        let mut exif = Vec::new();
        exif.extend_from_slice(if big_endian { b"MM\0*" } else { b"II*\0" });
        exif.extend_from_slice(&u32b(8));
        exif.extend_from_slice(&u16b(entries0 as u16));
        if let Some(o) = orientation {
            exif.extend_from_slice(&u16b(0x0112));
            exif.extend_from_slice(&u16b(3));
            exif.extend_from_slice(&u32b(1));
            let mut value = [0u8; 4];
            value[..2].copy_from_slice(&u16b(u16::from(o)));
            exif.extend_from_slice(&value);
        }
        exif.extend_from_slice(&u32b(ifd1 as u32));
        exif.extend_from_slice(&u16b(2));
        for (tag, value) in [
            (0x0201u16, data_at as u32),
            (0x0202u16, preview.len() as u32),
        ] {
            exif.extend_from_slice(&u16b(tag));
            exif.extend_from_slice(&u16b(4));
            exif.extend_from_slice(&u32b(1));
            exif.extend_from_slice(&u32b(value));
        }
        exif.extend_from_slice(&u32b(0));
        assert_eq!(exif.len(), data_at);
        exif.extend_from_slice(preview);
        exif
    }

    fn with_exif(main: &[u8], exif: &[u8]) -> Vec<u8> {
        assert_eq!(&main[..2], &[0xff, 0xd8]);
        let payload = 2 + 6 + exif.len();
        assert!(payload <= usize::from(u16::MAX));
        let mut out = main[..2].to_vec();
        out.extend_from_slice(&[0xff, 0xe1]);
        out.extend_from_slice(&(payload as u16).to_be_bytes());
        out.extend_from_slice(b"Exif\0\0");
        out.extend_from_slice(exif);
        out.extend_from_slice(&main[2..]);
        out
    }

    /// Rewrites the width and height in a JPEG's frame header; its pixel data is untouched.
    fn set_jpeg_size(jpeg: &mut [u8], w: u16, h: u16) {
        let mut i = 2;
        while i + 9 < jpeg.len() {
            if jpeg[i] == 0xff
                && matches!(
                    jpeg[i + 1],
                    0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf
                )
            {
                jpeg[i + 5..i + 7].copy_from_slice(&h.to_be_bytes());
                jpeg[i + 7..i + 9].copy_from_slice(&w.to_be_bytes());
                return;
            }
            i += 1;
        }
        panic!("no frame header");
    }

    fn save(dir: &tempfile::TempDir, name: &str, bytes: &[u8]) -> PathBuf {
        let pic = dir.path().join(name);
        fs::write(&pic, bytes).unwrap();
        pic
    }

    #[test]
    fn a_big_photo_is_thumbnailed_from_its_embedded_preview() {
        let dir = tempfile::tempdir().unwrap();
        let preview = solid_jpeg(320, 240, [220, 20, 20]);
        let exif = exif_with_preview(&preview, None, false);
        let mut main = solid_jpeg(400, 300, [20, 20, 220]);
        // Header claims 300 megapixels: too large to decode whole, like a big phone photo.
        set_jpeg_size(&mut main, 20000, 15000);
        let pic = save(&dir, "big.jpg", &with_exif(&main, &exif));

        let thumb = thumbnail(&pic).expect("thumbnail from the embedded preview");
        assert_eq!(thumb.size, [80, 80]);
        let px = thumb.pixels[40 * 80 + 40].to_array();
        assert!(px[0] > 150 && px[2] < 100, "preview colour: {px:?}");

        let tile = tile_picture(&pic, &Room::default()).expect("tile from the embedded preview");
        assert_eq!(tile.size, [128, 128]);
    }

    #[test]
    fn a_padded_preview_with_another_shape_is_not_used() {
        let dir = tempfile::tempdir().unwrap();
        // Main photo 16:9 in blue; its 4:3 preview in red is padded with bars.
        let main = solid_jpeg(640, 360, [20, 20, 220]);
        let preview = solid_jpeg(320, 240, [220, 20, 20]);
        let exif = exif_with_preview(&preview, None, false);
        let pic = save(&dir, "padded.jpg", &with_exif(&main, &exif));

        let thumb = thumbnail(&pic).unwrap();
        let px = thumb.pixels[40 * 80 + 40].to_array();
        assert!(px[2] > 150 && px[0] < 100, "full photo colour: {px:?}");
    }

    #[test]
    fn a_preview_smaller_than_the_tile_is_not_used() {
        let dir = tempfile::tempdir().unwrap();
        let main = solid_jpeg(640, 480, [20, 20, 220]);
        let preview = solid_jpeg(120, 90, [220, 20, 20]);
        let exif = exif_with_preview(&preview, None, false);
        let pic = save(&dir, "small.jpg", &with_exif(&main, &exif));

        // 90 px short side: enough for the 80 px thumbnail, too small for the 112 px tile.
        let thumb = thumbnail(&pic).unwrap();
        let red = thumb.pixels[40 * 80 + 40].to_array();
        assert!(red[0] > 150 && red[2] < 100, "{red:?}");
        let tile = tile_picture(&pic, &Room::default()).unwrap();
        let blue = tile.pixels[64 * 128 + 64].to_array();
        assert!(blue[2] > 150 && blue[0] < 100, "{blue:?}");
    }

    #[test]
    fn the_photo_orientation_turns_its_embedded_preview_too() {
        let dir = tempfile::tempdir().unwrap();
        // Red top half, blue bottom half; orientation 6 turns it 90 degrees clockwise.
        let preview = halves_jpeg(160, 160, true, [220, 20, 20], [20, 20, 220]);
        let exif = exif_with_preview(&preview, Some(6), false);
        let mut main = solid_jpeg(400, 400, [20, 120, 20]);
        set_jpeg_size(&mut main, 20000, 20000);
        let pic = save(&dir, "turned.jpg", &with_exif(&main, &exif));

        let thumb = thumbnail(&pic).unwrap();
        let left = thumb.pixels[40 * 80 + 20].to_array();
        let right = thumb.pixels[40 * 80 + 60].to_array();
        assert!(left[2] > 150 && left[0] < 100, "left {left:?}");
        assert!(right[0] > 150 && right[2] < 100, "right {right:?}");
    }

    #[test]
    fn broken_or_looping_exif_falls_back_to_the_photo() {
        let dir = tempfile::tempdir().unwrap();
        let main = solid_jpeg(640, 480, [20, 20, 220]);
        let preview = solid_jpeg(320, 240, [220, 20, 20]);
        let good = exif_with_preview(&preview, None, false);
        for cut in [0, 1, 4, 8, 12, 20, 30, 40, good.len() - 1] {
            let pic = save(&dir, "cut.jpg", &with_exif(&main, &good[..cut]));
            let thumb = thumbnail(&pic).unwrap();
            let px = thumb.pixels[40 * 80 + 40].to_array();
            assert!(px[2] > 150 && px[0] < 100, "cut {cut}: {px:?}");
        }
        let looping = b"II*\0\x08\0\0\0\0\0\x08\0\0\0";
        let pic = save(&dir, "loop.jpg", &with_exif(&main, looping));
        let thumb = thumbnail(&pic).unwrap();
        assert!(thumb.pixels[40 * 80 + 40].to_array()[2] > 150);
    }

    #[test]
    fn exif_preview_parser_handles_both_orders_and_bad_ranges() {
        let preview = solid_jpeg(160, 120, [220, 20, 20]);
        for big in [false, true] {
            let exif = exif_with_preview(&preview, Some(6), big);
            assert_eq!(exif_preview(&exif).unwrap(), preview.as_slice());
            for n in 0..=exif.len() {
                let _ = exif_preview(&exif[..n]);
            }
        }
        assert!(exif_preview(b"").is_none());
        assert!(exif_preview(b"junk").is_none());
        assert!(exif_preview(b"II*\0\x08\0\0\0\0\0\x08\0\0\0").is_none());
        for (offset, length) in [(u32::MAX - 3, 4), (44, 1000), (0, 10), (40, 0), (40, 10)] {
            let mut exif = b"II*\0\x08\0\0\0\0\0\x0e\0\0\0\x02\0".to_vec();
            for (tag, value) in [(0x0201u16, offset), (0x0202u16, length)] {
                exif.extend_from_slice(&tag.to_le_bytes());
                exif.extend_from_slice(&4u16.to_le_bytes());
                exif.extend_from_slice(&1u32.to_le_bytes());
                exif.extend_from_slice(&value.to_le_bytes());
            }
            exif.extend_from_slice(&0u32.to_le_bytes());
            assert!(exif_preview(&exif).is_none());
        }
    }
}
