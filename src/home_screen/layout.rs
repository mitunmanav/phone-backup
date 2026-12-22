//! A saved home screen: each app, shortcut, folder and widget, and where it sat, as the phone's
//! home screen app told it during a backup. Kept in `data/home-screen.json`.

use crate::disk::{BackupRel, BackupRoot};
use serde_json::{Value, json};
use std::path::Path;

/// Where a backup keeps the home screen, inside its folder.
pub const FILE: &str = "data/home-screen.json";

/// What one thing on the home screen is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    /// An app's own icon.
    App,
    /// A shortcut an app made, such as a contact or a page in a browser.
    Shortcut,
    /// A folder of icons.
    Folder,
    /// A widget, such as a clock or the weather.
    Widget,
    /// Two apps that open side by side with one tap.
    AppPair,
}

impl Kind {
    fn word(self) -> &'static str {
        match self {
            Kind::App => "app",
            Kind::Shortcut => "shortcut",
            Kind::Folder => "folder",
            Kind::Widget => "widget",
            Kind::AppPair => "app pair",
        }
    }

    fn from_word(word: &str) -> Option<Kind> {
        [
            Kind::App,
            Kind::Shortcut,
            Kind::Folder,
            Kind::Widget,
            Kind::AppPair,
        ]
        .into_iter()
        .find(|k| k.word() == word)
    }

    /// True for what can hold other icons.
    pub fn holds_icons(self) -> bool {
        matches!(self, Kind::Folder | Kind::AppPair)
    }
}

/// Where one thing sits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Place {
    /// On a home screen page, `page` counted from 0, its top left corner at column `x` and row
    /// `y`, both counted from 0 at the top left.
    Page { page: u32, x: u32, y: u32 },
    /// In the dock along the bottom, `slot` counted from 0 at the left.
    Dock { slot: u32 },
    /// Inside the folder with the id `folder`, `rank` counted from 0 in the folder's own order.
    Folder { folder: u32, rank: u32 },
    /// Inside a folder the home screen app did not name: some home screen apps say an icon is
    /// in a folder without saying which.
    SomeFolder { rank: u32 },
}

/// One thing on the home screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    /// The home screen app's own number for it; a folder's icons name their folder by it.
    pub id: u32,
    pub kind: Kind,
    pub place: Place,
    /// The app it opens or comes from; None for a folder.
    pub package: Option<String>,
    /// The app's screen it opens, or the widget's own name in its app.
    pub activity: Option<String>,
    /// Its name under the icon; a folder's name; empty when it shows none.
    pub title: String,
    /// How many columns and rows it covers; 1 by 1 for an icon.
    pub width: u32,
    pub height: u32,
    /// True when it is in the work profile, which a restore leaves alone.
    pub work: bool,
}

impl Item {
    /// Its name as the user knows it: the title, else the app's package name, else its kind.
    pub fn name(&self) -> String {
        if !self.title.trim().is_empty() {
            return self.title.trim().to_string();
        }
        match (&self.package, self.kind) {
            (Some(p), _) => p.clone(),
            (None, Kind::Folder) => "Unnamed folder".into(),
            (None, kind) => kind.word().into(),
        }
    }

    /// The page it is on, when it sits straight on a page.
    pub fn page(&self) -> Option<u32> {
        match self.place {
            Place::Page { page, .. } => Some(page),
            _ => None,
        }
    }
}

/// How many columns and rows a home screen page has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Grid {
    pub columns: u32,
    pub rows: u32,
}

/// A whole home screen.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Layout {
    /// The home screen app's package name, such as com.google.android.apps.nexuslauncher.
    pub home_app: String,
    /// The page grid, when the home screen app said it.
    pub grid: Option<Grid>,
    /// How many places the dock has, when the home screen app said it.
    pub dock: Option<u32>,
    pub items: Vec<Item>,
    /// Where the home screen app's own backup files are on the phone, newest first, for an app
    /// that keeps one (see `own_backup`).
    pub own_backups: Vec<String>,
}

impl Layout {
    /// The home screen app's name as people know it, or its package name.
    pub fn home_app_name(&self) -> String {
        home_app_name(&self.home_app)
    }

    /// How many pages hold something, counting an empty page between two full ones.
    pub fn pages(&self) -> u32 {
        self.items
            .iter()
            .filter_map(Item::page)
            .max()
            .map_or(0, |p| p + 1)
    }

    /// The grid as saved, else the smallest one that holds every item.
    pub fn grid_or_least(&self) -> Grid {
        if let Some(grid) = self.grid {
            return grid;
        }
        let mut grid = Grid {
            columns: 1,
            rows: 1,
        };
        for item in &self.items {
            if let Place::Page { x, y, .. } = item.place {
                grid.columns = grid.columns.max(x + item.width.max(1));
                grid.rows = grid.rows.max(y + item.height.max(1));
            }
        }
        grid
    }

    /// What sits straight on page `page`, top row first, left to right.
    pub fn on_page(&self, page: u32) -> Vec<&Item> {
        let mut on: Vec<&Item> = self
            .items
            .iter()
            .filter(|i| i.page() == Some(page))
            .collect();
        on.sort_by_key(|i| match i.place {
            Place::Page { x, y, .. } => (y, x),
            _ => (0, 0),
        });
        on
    }

    /// The dock, left to right.
    pub fn in_dock(&self) -> Vec<&Item> {
        let mut on: Vec<&Item> = self
            .items
            .iter()
            .filter(|i| matches!(i.place, Place::Dock { .. }))
            .collect();
        on.sort_by_key(|i| match i.place {
            Place::Dock { slot } => slot,
            _ => 0,
        });
        on
    }

    /// The icons inside the folder `folder`, in the folder's order.
    pub fn in_folder(&self, folder: u32) -> Vec<&Item> {
        let mut on: Vec<&Item> = self
            .items
            .iter()
            .filter(|i| matches!(i.place, Place::Folder { folder: f, .. } if f == folder))
            .collect();
        on.sort_by_key(|i| match i.place {
            Place::Folder { rank, .. } => rank,
            _ => 0,
        });
        on
    }

    /// Icons the home screen app put in a folder without saying which one.
    pub fn in_some_folder(&self) -> Vec<&Item> {
        let mut on: Vec<&Item> = self
            .items
            .iter()
            .filter(|i| matches!(i.place, Place::SomeFolder { .. }))
            .collect();
        on.sort_by_key(|a| a.name().to_lowercase());
        on
    }

    /// How many apps, folders and widgets it holds, in words, such as
    /// "3 pages, 24 apps, 2 folders and 1 widget".
    pub fn summary(&self) -> String {
        let count = |n: usize, one: &str, many: &str| match n {
            1 => format!("1 {one}"),
            n => format!("{n} {many}"),
        };
        let of = |k: Kind| self.items.iter().filter(|i| i.kind == k).count();
        let mut parts = vec![count(self.pages() as usize, "page", "pages")];
        let icons = of(Kind::App) + of(Kind::Shortcut);
        parts.push(count(icons, "icon", "icons"));
        if of(Kind::Folder) > 0 {
            parts.push(count(of(Kind::Folder), "folder", "folders"));
        }
        if of(Kind::Widget) > 0 {
            parts.push(count(of(Kind::Widget), "widget", "widgets"));
        }
        match parts.split_last() {
            Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
            _ => parts.join(""),
        }
    }

    pub fn to_json(&self) -> String {
        let place = |p: &Place| match *p {
            Place::Page { page, x, y } => json!({ "page": page, "x": x, "y": y }),
            Place::Dock { slot } => json!({ "dock": slot }),
            Place::Folder { folder, rank } => json!({ "folder": folder, "rank": rank }),
            Place::SomeFolder { rank } => json!({ "some_folder": true, "rank": rank }),
        };
        let v = json!({
            "home_app": self.home_app,
            "grid": self.grid.map(|g| json!({ "columns": g.columns, "rows": g.rows })),
            "dock": self.dock,
            "own_backups": self.own_backups,
            "items": self.items.iter().map(|i| json!({
                "id": i.id,
                "kind": i.kind.word(),
                "place": place(&i.place),
                "package": i.package,
                "activity": i.activity,
                "title": i.title,
                "width": i.width,
                "height": i.height,
                "work": i.work,
            })).collect::<Vec<_>>(),
        });
        format!("{v:#}\n")
    }

    /// The layout `to_json` wrote, or None when the text is not one. An item this version does
    /// not know is skipped, so a newer backup still reads.
    pub fn from_json(text: &str) -> Option<Layout> {
        let v: Value = serde_json::from_str(text).ok()?;
        let num = |v: &Value, key: &str| {
            v.get(key)
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok())
        };
        let text = |v: &Value, key: &str| v.get(key).and_then(Value::as_str).map(String::from);
        let place = |p: &Value| -> Option<Place> {
            if let Some(slot) = num(p, "dock") {
                return Some(Place::Dock { slot });
            }
            if let Some(folder) = num(p, "folder") {
                return Some(Place::Folder {
                    folder,
                    rank: num(p, "rank")?,
                });
            }
            if p.get("some_folder").is_some() {
                return Some(Place::SomeFolder {
                    rank: num(p, "rank")?,
                });
            }
            Some(Place::Page {
                page: num(p, "page")?,
                x: num(p, "x")?,
                y: num(p, "y")?,
            })
        };
        let grid = v.get("grid").and_then(|g| {
            Some(Grid {
                columns: num(g, "columns")?,
                rows: num(g, "rows")?,
            })
        });
        let items = v
            .get("items")
            .and_then(Value::as_array)?
            .iter()
            .filter_map(|i| {
                Some(Item {
                    id: num(i, "id")?,
                    kind: Kind::from_word(i.get("kind")?.as_str()?)?,
                    place: place(i.get("place")?)?,
                    package: text(i, "package"),
                    activity: text(i, "activity"),
                    title: text(i, "title").unwrap_or_default(),
                    width: num(i, "width").unwrap_or(1).max(1),
                    height: num(i, "height").unwrap_or(1).max(1),
                    work: i.get("work").and_then(Value::as_bool).unwrap_or(false),
                })
            })
            .collect();
        Some(Layout {
            home_app: text(&v, "home_app")?,
            grid,
            dock: num(&v, "dock"),
            items,
            own_backups: v
                .get("own_backups")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|p| p.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default(),
        })
    }
}

/// The home screen saved in the backup at `root`, or None when it holds none.
pub fn saved(root: &Path) -> Option<Layout> {
    let path = root.at(&BackupRel::fixed(FILE));
    let text = crate::store::read_text(&crate::store::stored(&path)?)?;
    Layout::from_json(&text)
}

/// The name people know a home screen app by, from its package name; the package name itself
/// for one this list does not know.
pub fn home_app_name(package: &str) -> String {
    const KNOWN: [(&str, &str); 14] = [
        ("com.google.android.apps.nexuslauncher", "Pixel Launcher"),
        ("com.android.launcher3", "Launcher3"),
        ("com.nothing.launcher", "Nothing Launcher"),
        ("com.motorola.launcher3", "Moto App Launcher"),
        ("com.sec.android.app.launcher", "One UI Home"),
        ("com.miui.home", "Xiaomi System Launcher"),
        ("com.mi.android.globallauncher", "POCO Launcher"),
        ("com.oppo.launcher", "System Launcher"),
        ("com.android.launcher", "System Launcher"),
        ("com.teslacoilsw.launcher", "Nova Launcher"),
        ("app.lawnchair", "Lawnchair"),
        ("bitpit.launcher", "Niagara Launcher"),
        ("ginlemon.flowerfree", "Smart Launcher"),
        ("com.microsoft.launcher", "Microsoft Launcher"),
    ];
    KNOWN
        .iter()
        .find(|(p, _)| *p == package)
        .map_or_else(|| package.to_string(), |(_, name)| (*name).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(id: u32, title: &str, place: Place) -> Item {
        Item {
            id,
            kind: Kind::App,
            place,
            package: Some(format!("com.example.{}", title.to_lowercase())),
            activity: Some(".Main".into()),
            title: title.into(),
            width: 1,
            height: 1,
            work: false,
        }
    }

    fn sample() -> Layout {
        let folder = Item {
            id: 9,
            kind: Kind::Folder,
            place: Place::Page {
                page: 1,
                x: 0,
                y: 0,
            },
            package: None,
            activity: None,
            title: "Tools".into(),
            width: 1,
            height: 1,
            work: false,
        };
        let clock = Item {
            id: 12,
            kind: Kind::Widget,
            place: Place::Page {
                page: 0,
                x: 0,
                y: 0,
            },
            package: Some("com.example.clock".into()),
            activity: Some("com.example.clock.Widget".into()),
            title: String::new(),
            width: 4,
            height: 2,
            work: false,
        };
        Layout {
            home_app: "com.google.android.apps.nexuslauncher".into(),
            grid: Some(Grid {
                columns: 4,
                rows: 5,
            }),
            dock: Some(5),
            items: vec![
                clock,
                app(
                    1,
                    "Maps",
                    Place::Page {
                        page: 0,
                        x: 3,
                        y: 2,
                    },
                ),
                app(
                    2,
                    "Camera",
                    Place::Page {
                        page: 0,
                        x: 0,
                        y: 2,
                    },
                ),
                app(3, "Phone", Place::Dock { slot: 0 }),
                folder,
                app(4, "Notes", Place::Folder { folder: 9, rank: 1 }),
                app(5, "Files", Place::Folder { folder: 9, rank: 0 }),
                app(6, "Clock", Place::SomeFolder { rank: 0 }),
            ],
            own_backups: Vec::new(),
        }
    }

    #[test]
    fn a_saved_home_screen_reads_back_the_same() {
        let layout = sample();

        let back = Layout::from_json(&layout.to_json()).unwrap();

        assert_eq!(back, layout);
    }

    #[test]
    fn an_item_of_a_kind_this_version_does_not_know_is_skipped() {
        let text = sample()
            .to_json()
            .replacen("\"kind\": \"widget\"", "\"kind\": \"hologram\"", 1);

        let back = Layout::from_json(&text).unwrap();

        assert_eq!(back.items.len(), sample().items.len() - 1);
        assert!(back.items.iter().all(|i| i.kind != Kind::Widget));
    }

    #[test]
    fn not_a_home_screen_reads_as_none() {
        assert_eq!(Layout::from_json("{\"items\": 3}"), None);
        assert_eq!(Layout::from_json("not json"), None);
    }

    #[test]
    fn a_page_lists_its_top_row_first_then_left_to_right() {
        let layout = sample();

        let names: Vec<String> = layout.on_page(0).iter().map(|i| i.name()).collect();

        assert_eq!(names, ["com.example.clock", "Camera", "Maps"]);
    }

    #[test]
    fn a_folder_lists_its_icons_in_its_own_order() {
        let layout = sample();

        let names: Vec<String> = layout.in_folder(9).iter().map(|i| i.name()).collect();

        assert_eq!(names, ["Files", "Notes"]);
    }

    #[test]
    fn the_summary_counts_pages_icons_folders_and_widgets() {
        assert_eq!(
            sample().summary(),
            "2 pages, 6 icons, 1 folder and 1 widget"
        );
    }

    #[test]
    fn with_no_grid_saved_the_least_grid_holds_every_item() {
        let mut layout = sample();
        layout.grid = None;

        assert_eq!(
            layout.grid_or_least(),
            Grid {
                columns: 4,
                rows: 3
            }
        );
    }

    #[test]
    fn a_known_home_screen_app_is_named_and_another_keeps_its_package_name() {
        assert_eq!(
            home_app_name("com.google.android.apps.nexuslauncher"),
            "Pixel Launcher"
        );
        assert_eq!(home_app_name("org.example.home"), "org.example.home");
    }
}
