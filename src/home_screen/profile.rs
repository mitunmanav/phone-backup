//! The home screen app's own report of its sizes (Launcher3's "DeviceProfile"): where its grid
//! of cells starts and how big a cell is, and how far its pages shrink and move down while an
//! icon is held, which is where a drag must let go. It is read when no icon on the page shows
//! where the cells are, and for every drop.

use crate::phone::{Device, sh_quote};

/// One pixel position on the screen.
type At = (i32, i32);

/// The home screen's sizes, in pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Profile {
    /// The top left corner of cell (0, 0) at rest, and a cell's width and height with the gap
    /// after it.
    pub origin: At,
    pub cell: At,
    /// While an icon is held: where the top of the pages moves to, from where it is at rest,
    /// and how much they shrink, in thousandths.
    pub held_top: i32,
    pub rest_top: i32,
    pub held_scale: i32,
}

/// Reads the sizes from the home screen app `package`. None when it prints none, as home
/// screens that are not Launcher3 do.
pub fn read_profile(phone: &dyn Device, package: &str) -> Option<Profile> {
    let said = phone
        .shell(&format!(
            "dumpsys activity {} 2>/dev/null | grep -E 'mInsets\\.|workspacePadding\\.|cellLayoutPaddingPx\\.|getCellSize\\(\\)|cellLayoutBorderSpacePx|SpringLoad'",
            sh_quote(package)
        ))
        .ok()?;
    parse_profile(&said)
}

/// The sizes in the lines Launcher3 prints, such as `\tgetCellSize().x: 58.0px (58.0dp)`.
pub(super) fn parse_profile(said: &str) -> Option<Profile> {
    let value = |name: &str| -> Option<f32> {
        said.lines().find_map(|l| {
            let rest = l.trim().strip_prefix(name)?.strip_prefix(':')?;
            let n = rest.trim().split("px").next()?.trim().parse::<f32>().ok()?;
            (n.is_finite() && (0.0..100_000.0).contains(&n)).then_some(n)
        })
    };
    let px = |name: &str| value(name).map(|v| v.round() as i32);
    let inset = (px("mInsets.left")?, px("mInsets.top")?);
    let workspace = (px("workspacePadding.left")?, px("workspacePadding.top")?);
    let padding = (
        px("cellLayoutPaddingPx.left")?,
        px("cellLayoutPaddingPx.top")?,
    );
    let cell = (px("getCellSize().x")?, px("getCellSize().y")?);
    let gap = (
        px("cellLayoutBorderSpacePx Horizontal").unwrap_or(0),
        px("cellLayoutBorderSpacePx Vertical").unwrap_or(0),
    );
    if cell.0 <= 0 || cell.1 <= 0 {
        return None;
    }
    let rest_top = inset.1 + workspace.1;
    let held_scale = value("getWorkspaceSpringLoadScale()")
        .filter(|s| *s > 0.2 && *s <= 1.0)
        .map_or(1000, |s| (s * 1000.0).round() as i32);
    Some(Profile {
        origin: (inset.0 + workspace.0 + padding.0, rest_top + padding.1),
        cell: (cell.0 + gap.0, cell.1 + gap.1),
        held_top: px("getCellLayoutSpringLoadShrunkTop()").unwrap_or(rest_top),
        rest_top,
        held_scale,
    })
}

impl Profile {
    /// Where a point on a page at rest is while an icon is held: the pages shrink about the
    /// screen's middle and their top moves to `held_top`.
    pub fn held(&self, at: At, screen_width: i32) -> At {
        let middle = screen_width / 2;
        (
            middle + (at.0 - middle) * self.held_scale / 1000,
            self.held_top + (at.1 - self.rest_top) * self.held_scale / 1000,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Pixel Launcher's sizes on a 320 by 640 test phone.
    const PIXEL: &str = "\
\tmInsets.left: 0.0px (0.0dp)
\tmInsets.top: 24.0px (24.0dp)
\tgetCellSize().x: 58.0px (58.0dp)
\tgetCellSize().y: 74.0px (74.0dp)
\tcellLayoutBorderSpacePx Horizontal: 0.0px (0.0dp)
\tcellLayoutBorderSpacePx Vertical: 0.0px (0.0dp)
\tcellLayoutPaddingPx.left: 7.0px (7.0dp)
\tcellLayoutPaddingPx.top: 0.0px (0.0dp)
\tworkspacePadding.left: 8.0px (8.0dp)
\tworkspacePadding.top: 0.0px (0.0dp)
\tgetCellLayoutSpringLoadShrunkTop(): 120.0px (120.0dp)
\tgetWorkspaceSpringLoadScale(): 0.8px (0.8dp)
";

    #[test]
    fn the_cells_start_after_the_bars_and_the_paddings() {
        let p = parse_profile(PIXEL).unwrap();

        assert_eq!(p.origin, (15, 24));
        assert_eq!(p.cell, (58, 74));
        assert_eq!((p.held_top, p.rest_top, p.held_scale), (120, 24, 800));
    }

    #[test]
    fn a_held_icon_lets_go_where_the_shrunk_page_shows_the_cell() {
        let p = parse_profile(PIXEL).unwrap();

        // The top of the pages moves down to 120; the middle of the screen stays put.
        assert_eq!(p.held((160, 24), 320), (160, 120));
        assert_eq!(p.held((15, 98), 320), (44, 179));
    }

    #[test]
    fn a_home_screen_that_prints_no_sizes_has_none() {
        assert_eq!(parse_profile("Provider com.x/.P\n"), None);
        assert_eq!(parse_profile(&PIXEL.replace("74.0px", "NaNpx")), None);
    }

    #[test]
    fn a_shrink_out_of_reason_is_taken_as_none() {
        let p = parse_profile(&PIXEL.replace("0.8px", "7.5px")).unwrap();

        assert_eq!(p.held_scale, 1000);
    }
}
