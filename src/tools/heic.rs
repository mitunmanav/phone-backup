//! HEIC photos to JPG, kept inside the backup.

use super::STOP;
use crate::words::files;
use crate::{restore, store, words};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

/// Saves a JPG of every HEIC photo in the backup under its `jpg` folder, keeping the photo's
/// date and location (its Exif) and the file's time. JPGs already there are kept.
pub fn heic_to_jpg(folder: &Path, say: &dyn Fn(String)) -> Result<String, String> {
    let heic: Vec<PathBuf> = restore::backup_files(folder, None)?
        .into_iter()
        .map(|(p, ..)| p)
        .filter(|p| {
            store::plain_path(p)
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("heic") || e.eq_ignore_ascii_case("heif"))
        })
        .collect();
    if heic.is_empty() {
        return Ok("This backup has no HEIC photos.".into());
    }
    let out_root = folder.join("jpg");
    let (mut made, mut had, mut failed) = (0, 0, Vec::new());
    for (i, src) in heic.iter().enumerate() {
        if STOP.load(Ordering::Relaxed) {
            break;
        }
        say(format!(
            "Converting {} of {}…",
            words::count(i + 1),
            files(heic.len())
        ));
        let plain = store::plain_path(src);
        let dst = out_root
            .join(plain.strip_prefix(folder).unwrap_or(&plain))
            .with_extension("jpg");
        if store::stored(&dst).is_some() {
            had += 1;
            continue;
        }
        let _ = fs::create_dir_all(dst.parent().unwrap_or(&out_root));
        // With scope "all" the JPG is sealed like the photo it came from.
        let made_one = to_jpg(src, &dst).and_then(|()| match store::seal_in(folder, &dst) {
            Ok(None) => Ok(()),
            Ok(Some(k)) => store::copy_plain(&dst, &dst, Some(&k))
                .and_then(|_| fs::remove_file(&dst))
                .map_err(|e| e.to_string()),
            Err(e) => Err(e.to_string()),
        });
        match made_one {
            Ok(()) => made += 1,
            Err(_) => {
                let _ = fs::remove_file(&dst);
                failed.push(
                    src.file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned(),
                );
            }
        }
    }
    let mut msg = format!("Saved {} as JPG in the backup's jpg folder.", files(made));
    if had > 0 {
        msg += &format!(" {} {} converted before.", files(had), words::were(had));
    }
    if !failed.is_empty() {
        msg += &format!(
            " {} could not be read, for example {}. This converter reads 8-bit HEIC photos only.",
            files(failed.len()),
            failed[..failed.len().min(3)].join(", ")
        );
    }
    if STOP.load(Ordering::Relaxed) {
        msg = format!("You stopped converting. {msg}");
    }
    Ok(msg)
}

fn to_jpg(src: &Path, dst: &Path) -> Result<(), String> {
    use image::ImageEncoder;
    use zune_heic::zune_core::bytestream::ZCursor;
    let data = store::read_file(src).map_err(|e| e.to_string())?;
    let mut d = zune_heic::HeifDecoder::new(ZCursor::new(&data));
    let pixels = d.decode().map_err(|e| format!("{e:?}"))?;
    let (Some(w), Some(h), Some(cs)) = (d.width(), d.height(), d.colorspace()) else {
        return Err("no size".into());
    };
    let (w, h) = (w as u32, h as u32);
    let img: Option<image::DynamicImage> = match cs.num_components() {
        1 => image::GrayImage::from_raw(w, h, pixels).map(Into::into),
        2 => image::GrayAlphaImage::from_raw(w, h, pixels).map(Into::into),
        3 => image::RgbImage::from_raw(w, h, pixels).map(Into::into),
        4 => image::RgbaImage::from_raw(w, h, pixels).map(Into::into),
        _ => None,
    };
    let rgb = img.ok_or("unexpected pixel layout")?.to_rgb8();
    let out = fs::File::create(dst).map_err(|e| e.to_string())?;
    let mut enc =
        image::codecs::jpeg::JpegEncoder::new_with_quality(std::io::BufWriter::new(&out), 90);
    if let Some(exif) = d.exif_data() {
        // The decoder has already turned the picture upright.
        let _ = enc.set_exif_metadata(upright(exif.clone()));
    }
    enc.write_image(&rgb, w, h, image::ExtendedColorType::Rgb8)
        .map_err(|e| e.to_string())?;
    if let Ok(t) = fs::metadata(src).and_then(|m| m.modified()) {
        let _ = out.set_modified(t);
    }
    Ok(())
}

/// Sets the Exif orientation (tag 0x0112 in the first IFD) to 1, "as stored", so viewers do not
/// turn an already upright picture a second time.
fn upright(mut exif: Vec<u8>) -> Vec<u8> {
    let le = exif.starts_with(b"II");
    let u16_at = |b: &[u8], i: usize| {
        let x = [*b.get(i)?, *b.get(i + 1)?];
        Some(if le {
            u16::from_le_bytes(x)
        } else {
            u16::from_be_bytes(x)
        })
    };
    let u32_at = |b: &[u8], i: usize| {
        let x = [*b.get(i)?, *b.get(i + 1)?, *b.get(i + 2)?, *b.get(i + 3)?];
        Some(if le {
            u32::from_le_bytes(x)
        } else {
            u32::from_be_bytes(x)
        })
    };
    let Some(ifd) = u32_at(&exif, 4).map(|o| o as usize) else {
        return exif;
    };
    for k in 0..u16_at(&exif, ifd).unwrap_or(0) as usize {
        let entry = ifd + 2 + 12 * k;
        if u16_at(&exif, entry) == Some(0x0112) && entry + 10 <= exif.len() {
            let one = if le {
                1u16.to_le_bytes()
            } else {
                1u16.to_be_bytes()
            };
            exif[entry + 8..entry + 10].copy_from_slice(&one);
        }
    }
    exif
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exif_orientation_becomes_upright() {
        // Little-endian TIFF, IFD0 at 8 with one entry: orientation (SHORT) = 6.
        let mut le = b"II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x06\0\0\0".to_vec();
        le.extend([0, 0, 0, 0]);
        assert_eq!(upright(le)[18..20], [1, 0]);
        let be = b"MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0".to_vec();
        assert_eq!(upright(be)[18..20], [0, 1]);
        assert_eq!(upright(b"junk".to_vec()), b"junk");
    }
}
