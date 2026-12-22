//! Fitting a saved home screen to another phone: its grid may be smaller or larger, its dock
//! shorter, and some apps may not be on it. Every item gets a place or is named as left out;
//! none is lost on the way and no two share a cell.

use super::layout::{Grid, Item, Kind, Layout, Place};
use std::collections::BTreeSet;

/// Why an item was not given a place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeftOut {
    /// Its app is not on the phone.
    NotInstalled,
    /// It is in the work profile, which a restore leaves alone.
    Work,
    /// A folder none of whose icons is on the phone.
    EmptyFolder,
}

/// The saved home screen fitted to a phone.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Fitted {
    /// The items with their places on the phone; folders keep their ids, so their icons still
    /// name them.
    pub layout: Layout,
    /// What has no place, and why.
    pub left_out: Vec<(Item, LeftOut)>,
    /// Items that could not keep their own cell: their names, for the guide to mention.
    pub moved: Vec<String>,
}

/// Fits `saved` to a phone with `grid` and a dock of `dock` places (None: as saved).
/// `installed` says whether an app is on the phone; widgets and shortcuts follow their app.
pub fn fit(
    saved: &Layout,
    grid: Grid,
    dock: Option<u32>,
    installed: &dyn Fn(&str) -> bool,
) -> Fitted {
    let mut out = Fitted::default();
    let mut kept: Vec<Item> = Vec::new();
    for item in &saved.items {
        if item.work {
            out.left_out.push((item.clone(), LeftOut::Work));
        } else if item.package.as_deref().is_some_and(|p| !installed(p)) {
            out.left_out.push((item.clone(), LeftOut::NotInstalled));
        } else {
            kept.push(item.clone());
        }
    }
    // A folder (or app pair) with nothing left in it has no reason to be on the home screen.
    let filled: BTreeSet<u32> = kept
        .iter()
        .filter_map(|i| match i.place {
            Place::Folder { folder, .. } => Some(folder),
            _ => None,
        })
        .collect();
    let any_some_folder = kept
        .iter()
        .any(|i| matches!(i.place, Place::SomeFolder { .. }));
    let (holders, mut kept): (Vec<Item>, Vec<Item>) = kept
        .into_iter()
        .partition(|i| i.kind.holds_icons() && !filled.contains(&i.id) && !any_some_folder);
    for h in holders {
        out.left_out.push((h, LeftOut::EmptyFolder));
    }

    // The dock first: what does not fit there goes to the first page, ahead of the rest.
    let mut extra_from_dock: Vec<Item> = Vec::new();
    for item in &mut kept {
        if let Place::Dock { slot } = item.place
            && dock.is_some_and(|d| slot >= d)
        {
            extra_from_dock.push(item.clone());
        }
    }
    kept.retain(|i| !extra_from_dock.iter().any(|e| e.id == i.id));
    let mut placed: Vec<Item> = kept
        .iter()
        .filter(|i| !matches!(i.place, Place::Page { .. }))
        .cloned()
        .collect();

    let pages = saved.pages();
    let mut carry: Vec<Item> = extra_from_dock;
    for name in carry.iter().map(Item::name) {
        out.moved.push(name);
    }
    let mut page = 0u32;
    loop {
        let mut cells = Cells::new(grid);
        let mut own: Vec<Item> = kept
            .iter()
            .filter(|i| i.page() == Some(page))
            .cloned()
            .collect();
        own.sort_by_key(|i| match i.place {
            Place::Page { x, y, .. } => (y, x),
            _ => (0, 0),
        });
        let mut later: Vec<Item> = Vec::new();
        // What keeps its own cell is placed first, so it is never pushed out by a newcomer.
        for mut item in own {
            item.width = item.width.min(grid.columns).max(1);
            item.height = item.height.min(grid.rows).max(1);
            let Place::Page { x, y, .. } = item.place else {
                continue;
            };
            if cells.free(x, y, item.width, item.height) {
                cells.take(x, y, item.width, item.height);
                item.place = Place::Page { page, x, y };
                placed.push(item);
            } else {
                later.push(item);
            }
        }
        // Then what came from before (the dock's extras, an earlier page's overflow), then this
        // page's own that did not keep its cell, each in the first free cell in reading order.
        let mut waiting: Vec<Item> = std::mem::take(&mut carry);
        for item in &later {
            out.moved.push(item.name());
        }
        waiting.extend(later);
        for mut item in waiting {
            match cells.first_free(item.width, item.height) {
                Some((x, y)) => {
                    cells.take(x, y, item.width, item.height);
                    item.place = Place::Page { page, x, y };
                    placed.push(item);
                }
                None => carry.push(item),
            }
        }
        page += 1;
        if page >= pages && carry.is_empty() {
            break;
        }
        if page > pages + saved.items.len() as u32 {
            // Each new page takes at least one item, so this is never reached; it keeps a
            // mistake from looping for ever.
            break;
        }
    }
    placed.sort_by_key(|i| order_key(&i.place));
    out.layout = Layout {
        home_app: saved.home_app.clone(),
        grid: Some(grid),
        dock: dock.or(saved.dock),
        items: placed,
        own_backups: saved.own_backups.clone(),
    };
    out
}

/// Pages first, then the dock, then folders' icons: the order a person rebuilds in.
fn order_key(p: &Place) -> (u32, u32, u32, u32) {
    match *p {
        Place::Page { page, x, y } => (0, page, y, x),
        Place::Dock { slot } => (1, 0, 0, slot),
        Place::Folder { folder, rank } => (2, folder, rank, 0),
        Place::SomeFolder { rank } => (3, 0, rank, 0),
    }
}

/// Which cells of one page are taken.
struct Cells {
    grid: Grid,
    taken: Vec<bool>,
}

impl Cells {
    fn new(grid: Grid) -> Cells {
        Cells {
            grid,
            taken: vec![false; (grid.columns * grid.rows) as usize],
        }
    }

    fn free(&self, x: u32, y: u32, w: u32, h: u32) -> bool {
        if x + w > self.grid.columns || y + h > self.grid.rows {
            return false;
        }
        (y..y + h)
            .all(|row| (x..x + w).all(|col| !self.taken[(row * self.grid.columns + col) as usize]))
    }

    fn take(&mut self, x: u32, y: u32, w: u32, h: u32) {
        for row in y..y + h {
            for col in x..x + w {
                self.taken[(row * self.grid.columns + col) as usize] = true;
            }
        }
    }

    fn first_free(&self, w: u32, h: u32) -> Option<(u32, u32)> {
        (0..self.grid.rows)
            .flat_map(|y| (0..self.grid.columns).map(move |x| (x, y)))
            .find(|&(x, y)| self.free(x, y, w, h))
    }
}

/// True for the items a person places on a page by hand or the arranging places by touch:
/// apps, shortcuts and folders. Widgets are placed by hand only.
pub fn placed_by_touch(item: &Item) -> bool {
    matches!(item.kind, Kind::App | Kind::Shortcut | Kind::Folder)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn item(id: u32, kind: Kind, place: Place, w: u32, h: u32) -> Item {
        Item {
            id,
            kind,
            place,
            package: (kind != Kind::Folder).then(|| format!("com.example.a{id}")),
            activity: None,
            title: format!("Item {id}"),
            width: w,
            height: h,
            work: false,
        }
    }

    fn app(id: u32, page: u32, x: u32, y: u32) -> Item {
        item(id, Kind::App, Place::Page { page, x, y }, 1, 1)
    }

    fn layout(items: Vec<Item>) -> Layout {
        Layout {
            home_app: "com.android.launcher3".into(),
            grid: Some(Grid {
                columns: 5,
                rows: 6,
            }),
            dock: Some(5),
            items,
            own_backups: Vec::new(),
        }
    }

    const FOUR_BY_FIVE: Grid = Grid {
        columns: 4,
        rows: 5,
    };

    fn place_of(f: &Fitted, id: u32) -> Place {
        f.layout.items.iter().find(|i| i.id == id).unwrap().place
    }

    #[test]
    fn on_the_same_grid_everything_keeps_its_cell() {
        let saved = layout(vec![app(1, 0, 4, 5), app(2, 1, 0, 0)]);

        let f = fit(&saved, saved.grid.unwrap(), Some(5), &|_| true);

        assert_eq!(
            place_of(&f, 1),
            Place::Page {
                page: 0,
                x: 4,
                y: 5
            }
        );
        assert_eq!(
            place_of(&f, 2),
            Place::Page {
                page: 1,
                x: 0,
                y: 0
            }
        );
        assert!(f.moved.is_empty() && f.left_out.is_empty());
    }

    #[test]
    fn an_app_outside_a_smaller_grid_takes_the_first_free_cell_and_is_named() {
        let saved = layout(vec![app(1, 0, 0, 0), app(2, 0, 4, 5)]);

        let f = fit(&saved, FOUR_BY_FIVE, Some(5), &|_| true);

        assert_eq!(
            place_of(&f, 2),
            Place::Page {
                page: 0,
                x: 1,
                y: 0
            }
        );
        assert_eq!(f.moved, ["Item 2"]);
    }

    #[test]
    fn a_full_page_spills_onto_the_next() {
        let mut items: Vec<Item> = (0..30).map(|n| app(n, 0, n % 5, n / 5)).collect();
        items.push(app(99, 1, 0, 0));
        let saved = layout(items);

        let f = fit(&saved, FOUR_BY_FIVE, Some(5), &|_| true);

        assert_eq!(f.layout.on_page(0).len(), 20);
        // Page 2's own app keeps its cell; the spill fills around it.
        assert_eq!(
            place_of(&f, 99),
            Place::Page {
                page: 1,
                x: 0,
                y: 0
            }
        );
        assert_eq!(f.layout.on_page(1).len(), 11);
    }

    #[test]
    fn dock_apps_past_a_shorter_dock_go_to_the_first_page() {
        let saved = layout(vec![
            item(1, Kind::App, Place::Dock { slot: 0 }, 1, 1),
            item(2, Kind::App, Place::Dock { slot: 4 }, 1, 1),
        ]);

        let f = fit(&saved, FOUR_BY_FIVE, Some(4), &|_| true);

        assert_eq!(place_of(&f, 1), Place::Dock { slot: 0 });
        assert_eq!(
            place_of(&f, 2),
            Place::Page {
                page: 0,
                x: 0,
                y: 0
            }
        );
    }

    #[test]
    fn a_missing_app_and_a_work_app_are_left_out_with_their_reasons() {
        let mut work = app(2, 0, 1, 0);
        work.work = true;
        let saved = layout(vec![app(1, 0, 0, 0), work]);

        let f = fit(&saved, FOUR_BY_FIVE, None, &|p| p != "com.example.a1");

        assert!(f.layout.items.is_empty());
        let why: Vec<LeftOut> = f.left_out.iter().map(|(_, w)| *w).collect();
        assert_eq!(why, [LeftOut::NotInstalled, LeftOut::Work]);
    }

    #[test]
    fn a_folder_whose_icons_are_all_missing_is_left_out() {
        let saved = layout(vec![
            item(
                5,
                Kind::Folder,
                Place::Page {
                    page: 0,
                    x: 0,
                    y: 0,
                },
                1,
                1,
            ),
            item(6, Kind::App, Place::Folder { folder: 5, rank: 0 }, 1, 1),
        ]);

        let f = fit(&saved, FOUR_BY_FIVE, None, &|_| false);

        assert!(
            f.left_out
                .iter()
                .any(|(i, w)| i.id == 5 && *w == LeftOut::EmptyFolder)
        );
    }

    #[test]
    fn a_widget_wider_than_the_grid_is_narrowed_to_fit() {
        let saved = layout(vec![item(
            1,
            Kind::Widget,
            Place::Page {
                page: 0,
                x: 0,
                y: 0,
            },
            5,
            2,
        )]);

        let f = fit(&saved, FOUR_BY_FIVE, None, &|_| true);

        assert_eq!(f.layout.items[0].width, 4);
        assert_eq!(
            place_of(&f, 1),
            Place::Page {
                page: 0,
                x: 0,
                y: 0
            }
        );
    }

    fn any_layout() -> impl Strategy<Value = Layout> {
        prop::collection::vec(
            (0u32..3, 0u32..7, 0u32..8, 1u32..3, 1u32..3, 0u32..6),
            0..40,
        )
        .prop_map(|raw| {
            let items = raw
                .into_iter()
                .enumerate()
                .map(|(n, (page, x, y, w, h, kind))| {
                    let id = n as u32 + 1;
                    match kind {
                        0 => item(id, Kind::Widget, Place::Page { page, x, y }, w, h),
                        1 => item(id, Kind::App, Place::Dock { slot: x }, 1, 1),
                        _ => app(id, page, x, y),
                    }
                })
                .collect();
            layout(items)
        })
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1000))]

        /// Whatever the grid, every item is placed or named as left out, each placed item is
        /// inside the grid, and no two cover the same cell.
        #[test]
        fn nothing_is_lost_and_no_two_share_a_cell(
            saved in any_layout(),
            columns in 3u32..7,
            rows in 3u32..8,
            dock in 2u32..7,
        ) {
            let grid = Grid { columns, rows };
            let f = fit(&saved, grid, Some(dock), &|_| true);

            let mut ids: Vec<u32> = f.layout.items.iter().map(|i| i.id).collect();
            ids.extend(f.left_out.iter().map(|(i, _)| i.id));
            ids.sort_unstable();
            let mut want: Vec<u32> = saved.items.iter().map(|i| i.id).collect();
            want.sort_unstable();
            prop_assert_eq!(ids, want);

            let mut seen = std::collections::HashSet::new();
            for i in &f.layout.items {
                match i.place {
                    Place::Page { page, x, y } => {
                        prop_assert!(x + i.width <= columns && y + i.height <= rows, "{i:?}");
                        for cy in y..y + i.height {
                            for cx in x..x + i.width {
                                prop_assert!(seen.insert((page, cx, cy)), "two in {page} {cx} {cy}");
                            }
                        }
                    }
                    Place::Dock { slot } => prop_assert!(slot < dock),
                    _ => {}
                }
            }
        }
    }
}
