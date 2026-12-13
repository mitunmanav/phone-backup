//! Small pictures of files: picture previews made here, video previews Windows makes, and
//! freeing the ones off screen.

use super::picker::{Media, media};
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
    picture(path, |img| img.resize_to_fill(80, 80, FilterType::Triangle))
}

/// A video tile's picture: the one Windows makes, as File Explorer shows it, 128 px square.
/// None for a protected video, which Windows cannot read, and for anything but a video.
pub(super) fn video_picture(path: &Path) -> Option<egui::ColorImage> {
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
pub(super) fn tile_picture(path: &Path) -> Option<egui::ColorImage> {
    picture(path, |img| {
        img.resize_to_fill(128, 128, FilterType::Triangle)
    })
}

/// A picture to look at, at most 1600 px on its long side.
pub(super) fn large(path: &Path) -> Option<egui::ColorImage> {
    picture(path, |img| {
        if img.width() > 1600 || img.height() > 1600 {
            img.resize(1600, 1600, FilterType::Triangle)
        } else {
            img
        }
    })
}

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
}
