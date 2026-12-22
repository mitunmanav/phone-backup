//! The map of a saved home screen as pictures: one PNG per page, the dock along its bottom and
//! each folder's icons listed under it, so a person can rebuild it with the picture beside them.
//! Apps show as coloured tiles with their names; the phone's own icons are not in a backup.

use super::layout::{Item, Kind, Layout, Place};
use ab_glyph::{Font, FontRef, PxScale, ScaleFont, point};
use image::{ImageFormat, Rgba, RgbaImage};
use std::io::Cursor;

/// The font the pictures are written in: Inter, which the Linux app also carries.
const FONT: &[u8] = include_bytes!("../../assets/fonts/InterVariable.ttf");

const WIDTH: u32 = 900;
const PAD: u32 = 36;
const HEADER: u32 = 110;
const BACKGROUND: Rgba<u8> = Rgba([244, 245, 247, 255]);
const SCREEN: Rgba<u8> = Rgba([226, 230, 236, 255]);
const INK: Rgba<u8> = Rgba([28, 32, 40, 255]);
const MUTED: Rgba<u8> = Rgba([92, 100, 114, 255]);
const LINE: Rgba<u8> = Rgba([196, 202, 212, 255]);

/// One picture of the map: its file name and its PNG bytes.
pub struct Picture {
    pub name: String,
    pub png: Vec<u8>,
}

/// One picture per page of `layout`, named `home-screen-page-1.png` and on. Err when a picture
/// could not be made, which only a bug causes.
pub fn pictures(layout: &Layout) -> Result<Vec<Picture>, String> {
    let font = FontRef::try_from_slice(FONT).map_err(|e| format!("The map's font: {e}"))?;
    let pages = layout.pages().max(1);
    (0..pages)
        .map(|page| {
            let img = draw_page(layout, page, pages, &font);
            let mut png = Vec::new();
            img.write_to(&mut Cursor::new(&mut png), ImageFormat::Png)
                .map_err(|e| format!("The map of page {}: {e}", page + 1))?;
            Ok(Picture {
                name: format!("home-screen-page-{}.png", page + 1),
                png,
            })
        })
        .collect()
}

/// Writes the pictures of `layout` into `folder`, made if needed. What it did, in words for
/// the user, or Err saying what went wrong.
pub fn save_pictures(layout: &Layout, folder: &std::path::Path) -> Result<String, String> {
    let pics = pictures(layout)?;
    std::fs::create_dir_all(folder)
        .map_err(|e| format!("Cannot make {}: {e}", folder.display()))?;
    for pic in &pics {
        let path = folder.join(&pic.name);
        crate::disk::write_whole(&path, &pic.png)
            .map_err(|e| format!("Cannot save {}: {e}", path.display()))?;
    }
    Ok(match pics.len() {
        1 => format!("Saved 1 picture in {}.", folder.display()),
        n => format!("Saved {n} pictures in {}.", folder.display()),
    })
}

fn draw_page(layout: &Layout, page: u32, pages: u32, font: &FontRef) -> RgbaImage {
    let grid = layout.grid_or_least();
    let cell_w = (WIDTH - 2 * PAD) / grid.columns.max(1);
    let cell_h = cell_w * 115 / 100;
    let screen_h = cell_h * grid.rows + 2 * 12;
    let dock = layout.in_dock();
    let dock_h = if dock.is_empty() { 0 } else { cell_h + 40 };
    let notes = notes_for(layout, page);
    let line_h = 34;
    let notes_h = if notes.is_empty() {
        0
    } else {
        40 + line_h * notes.len() as u32
    };
    let height = HEADER + screen_h + dock_h + notes_h + PAD;
    let mut img = RgbaImage::from_pixel(WIDTH, height, BACKGROUND);

    text(
        &mut img,
        font,
        30.0,
        (PAD, 28),
        &format!("Page {} of {pages}", page + 1),
        INK,
        WIDTH - 2 * PAD,
    );
    text(
        &mut img,
        font,
        20.0,
        (PAD, 70),
        &format!(
            "{}, {} columns by {} rows",
            layout.home_app_name(),
            grid.columns,
            grid.rows
        ),
        MUTED,
        WIDTH - 2 * PAD,
    );

    let top = HEADER;
    fill(
        &mut img,
        (PAD - 12, top),
        (WIDTH - 2 * PAD + 24, screen_h),
        SCREEN,
    );
    let origin = (PAD, top + 12);
    for item in layout.on_page(page) {
        let Place::Page { x, y, .. } = item.place else {
            continue;
        };
        let at = (origin.0 + x * cell_w, origin.1 + y * cell_h);
        let size = (cell_w * item.width.max(1), cell_h * item.height.max(1));
        tile(&mut img, font, item, layout, at, size);
    }

    let mut y = top + screen_h;
    if !dock.is_empty() {
        y += 20;
        fill(&mut img, (PAD, y), (WIDTH - 2 * PAD, 2), LINE);
        y += 16;
        let slots = layout.dock.unwrap_or(0).max(
            dock.iter()
                .filter_map(|i| match i.place {
                    Place::Dock { slot } => Some(slot + 1),
                    _ => None,
                })
                .max()
                .unwrap_or(1),
        );
        let slot_w = (WIDTH - 2 * PAD) / slots.max(1);
        for item in dock {
            let Place::Dock { slot } = item.place else {
                continue;
            };
            tile(
                &mut img,
                font,
                item,
                layout,
                (PAD + slot * slot_w, y),
                (slot_w, cell_h),
            );
        }
        y += cell_h;
    }
    if !notes.is_empty() {
        y += 24;
        for note in notes {
            text(&mut img, font, 20.0, (PAD, y), &note, INK, WIDTH - 2 * PAD);
            y += line_h;
        }
    }
    img
}

/// The lines under a page: what each of its folders holds, and on the first page, the icons
/// whose folder was not named.
fn notes_for(layout: &Layout, page: u32) -> Vec<String> {
    let mut notes = Vec::new();
    let holders = layout
        .on_page(page)
        .into_iter()
        .chain(if page == 0 {
            layout.in_dock()
        } else {
            Vec::new()
        })
        .filter(|i| i.kind.holds_icons())
        .collect::<Vec<_>>();
    for folder in holders {
        let inside: Vec<String> = layout
            .in_folder(folder.id)
            .iter()
            .map(|i| i.name())
            .collect();
        if !inside.is_empty() {
            notes.push(format!("{}: {}", folder.name(), inside.join(", ")));
        }
    }
    if page == 0 {
        let unnamed: Vec<String> = layout.in_some_folder().iter().map(|i| i.name()).collect();
        if !unnamed.is_empty() {
            notes.push(format!("In folders: {}", unnamed.join(", ")));
        }
    }
    notes
}

/// One item's tile: an app a coloured square with its first letter, a folder a light square, a
/// widget a box of its size; its name under or inside.
fn tile(
    img: &mut RgbaImage,
    font: &FontRef,
    item: &Item,
    layout: &Layout,
    at: (u32, u32),
    size: (u32, u32),
) {
    let name = item.name();
    let label_h = 30;
    match item.kind {
        Kind::Widget => {
            let inset = 10;
            fill(
                img,
                (at.0 + inset, at.1 + inset),
                (size.0 - 2 * inset, size.1 - 2 * inset),
                colour_for(&name, 0.25, 0.93),
            );
            text(
                img,
                font,
                22.0,
                (at.0 + 2 * inset, at.1 + 2 * inset),
                &format!("{name} widget"),
                INK,
                size.0 - 4 * inset,
            );
        }
        Kind::App | Kind::Shortcut | Kind::Folder | Kind::AppPair => {
            let side = (size.0.min(size.1.saturating_sub(label_h)) * 62 / 100).max(20);
            let sx = at.0 + (size.0 - side) / 2;
            let sy = at.1 + (size.1.saturating_sub(label_h) - side) / 2;
            let colour = if item.kind.holds_icons() {
                Rgba([250, 251, 252, 255])
            } else {
                colour_for(item.package.as_deref().unwrap_or(&name), 0.55, 0.62)
            };
            fill(img, (sx, sy), (side, side), colour);
            let mark = if item.kind.holds_icons() {
                layout.in_folder(item.id).len().to_string()
            } else {
                name.chars()
                    .next()
                    .map(|c| c.to_uppercase().to_string())
                    .unwrap_or_default()
            };
            let mark_ink = if item.kind.holds_icons() {
                INK
            } else {
                Rgba([255, 255, 255, 255])
            };
            centred(
                img,
                font,
                side as f32 * 0.45,
                (sx, sy + side * 25 / 100),
                side,
                &mark,
                mark_ink,
            );
            centred(img, font, 19.0, (at.0, sy + side + 6), size.0, &name, INK);
        }
    }
}

/// A steady colour for a name, so the same app looks the same on every page.
fn colour_for(name: &str, saturation: f32, value: f32) -> Rgba<u8> {
    let hash = name.bytes().fold(2166136261u32, |h, b| {
        (h ^ u32::from(b)).wrapping_mul(16777619)
    });
    let hue = (hash % 360) as f32;
    let c = value * saturation;
    let x = c * (1.0 - ((hue / 60.0) % 2.0 - 1.0).abs());
    let m = value - c;
    let (r, g, b) = match (hue / 60.0) as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let byte = |v: f32| ((v + m) * 255.0).round().clamp(0.0, 255.0) as u8;
    Rgba([byte(r), byte(g), byte(b), 255])
}

fn fill(img: &mut RgbaImage, at: (u32, u32), size: (u32, u32), colour: Rgba<u8>) {
    for y in at.1..(at.1 + size.1).min(img.height()) {
        for x in at.0..(at.0 + size.0).min(img.width()) {
            img.put_pixel(x, y, colour);
        }
    }
}

/// The width `s` takes at `px`.
fn width_of(font: &FontRef, px: f32, s: &str) -> f32 {
    let scaled = font.as_scaled(PxScale::from(px));
    s.chars()
        .map(|c| scaled.h_advance(scaled.glyph_id(c)))
        .sum()
}

/// `s`, cut with an ellipsis to fit `max` pixels.
fn fitting(font: &FontRef, px: f32, s: &str, max: u32) -> String {
    if width_of(font, px, s) <= max as f32 {
        return s.to_string();
    }
    let mut cut: String = s.to_string();
    while !cut.is_empty() && width_of(font, px, &format!("{cut}…")) > max as f32 {
        cut.pop();
    }
    format!("{}…", cut.trim_end())
}

fn centred(
    img: &mut RgbaImage,
    font: &FontRef,
    px: f32,
    at: (u32, u32),
    width: u32,
    s: &str,
    colour: Rgba<u8>,
) {
    let s = fitting(font, px, s, width.saturating_sub(8));
    let w = width_of(font, px, &s) as u32;
    text(
        img,
        font,
        px,
        (at.0 + width.saturating_sub(w) / 2, at.1),
        &s,
        colour,
        width,
    );
}

/// Writes `s` with its top left at `at`, cut to `max` pixels wide.
fn text(
    img: &mut RgbaImage,
    font: &FontRef,
    px: f32,
    at: (u32, u32),
    s: &str,
    colour: Rgba<u8>,
    max: u32,
) {
    let s = fitting(font, px, s, max);
    let scaled = font.as_scaled(PxScale::from(px));
    let mut x = at.0 as f32;
    let baseline = at.1 as f32 + scaled.ascent();
    for c in s.chars() {
        let id = scaled.glyph_id(c);
        let glyph = id.with_scale_and_position(PxScale::from(px), point(x, baseline));
        x += scaled.h_advance(id);
        let Some(outlined) = font.outline_glyph(glyph) else {
            continue;
        };
        let bounds = outlined.px_bounds();
        outlined.draw(|gx, gy, cover| {
            let px_x = bounds.min.x as i64 + i64::from(gx);
            let px_y = bounds.min.y as i64 + i64::from(gy);
            let (Ok(px_x), Ok(px_y)) = (u32::try_from(px_x), u32::try_from(px_y)) else {
                return;
            };
            if px_x >= img.width() || px_y >= img.height() {
                return;
            }
            let under = *img.get_pixel(px_x, px_y);
            let mix =
                |a: u8, b: u8| (f32::from(a) * (1.0 - cover) + f32::from(b) * cover).round() as u8;
            img.put_pixel(
                px_x,
                px_y,
                Rgba([
                    mix(under[0], colour[0]),
                    mix(under[1], colour[1]),
                    mix(under[2], colour[2]),
                    255,
                ]),
            );
        });
    }
}

#[cfg(test)]
mod tests {
    use super::super::layout::Grid;
    use super::*;

    fn sample() -> Layout {
        let app = |id: u32, title: &str, place: Place| Item {
            id,
            kind: Kind::App,
            place,
            package: Some(format!("com.example.{id}")),
            activity: None,
            title: title.into(),
            width: 1,
            height: 1,
            work: false,
        };
        Layout {
            home_app: "com.google.android.apps.nexuslauncher".into(),
            grid: Some(Grid {
                columns: 4,
                rows: 5,
            }),
            dock: Some(4),
            items: vec![
                app(
                    1,
                    "Maps",
                    Place::Page {
                        page: 0,
                        x: 0,
                        y: 0,
                    },
                ),
                app(
                    2,
                    "A very long app name that will not fit",
                    Place::Page {
                        page: 1,
                        x: 3,
                        y: 4,
                    },
                ),
                app(3, "Phone", Place::Dock { slot: 0 }),
                Item {
                    kind: Kind::Folder,
                    package: None,
                    ..app(
                        4,
                        "Tools",
                        Place::Page {
                            page: 0,
                            x: 1,
                            y: 0,
                        },
                    )
                },
                app(5, "Files", Place::Folder { folder: 4, rank: 0 }),
            ],
            own_backups: Vec::new(),
        }
    }

    #[test]
    fn each_page_gets_a_picture_that_opens_as_a_png() {
        let pics = pictures(&sample()).unwrap();

        let names: Vec<&str> = pics.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["home-screen-page-1.png", "home-screen-page-2.png"]);
        let img = image::load_from_memory(&pics[0].png).unwrap();
        assert_eq!(img.width(), WIDTH);
    }

    #[test]
    fn the_pictures_are_saved_in_the_folder_chosen() {
        let dir = tempfile::tempdir().unwrap();
        let into = dir.path().join("Home screen");

        let said = save_pictures(&sample(), &into).unwrap();

        assert!(said.starts_with("Saved 2 pictures in "), "{said}");
        assert!(into.join("home-screen-page-2.png").is_file());
    }

    #[test]
    fn a_page_lists_what_its_folders_hold() {
        assert_eq!(notes_for(&sample(), 0), ["Tools: Files"]);
        assert!(notes_for(&sample(), 1).is_empty());
    }

    #[test]
    fn text_too_long_ends_in_an_ellipsis_within_its_width() {
        let font = FontRef::try_from_slice(FONT).unwrap();

        let cut = fitting(&font, 19.0, "A very long app name that will not fit", 120);

        assert!(cut.ends_with('…'), "{cut}");
        assert!(width_of(&font, 19.0, &cut) <= 120.0);
    }

    #[test]
    fn an_app_has_the_same_colour_on_every_page() {
        assert_eq!(
            colour_for("com.whatsapp", 0.5, 0.6),
            colour_for("com.whatsapp", 0.5, 0.6)
        );
        assert_ne!(
            colour_for("com.whatsapp", 0.5, 0.6),
            colour_for("com.android.chrome", 0.5, 0.6)
        );
    }
}
