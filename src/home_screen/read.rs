//! Reading the home screen over adb. Home screen apps built on Google's open Launcher3 (Pixel,
//! Nothing, Motorola and many more) print every item they hold, with its page, column and row,
//! when `dumpsys` asks their data store; the grid comes from the same app's screen. Others print
//! nothing useful, and the backup says so.

use super::layout::{Grid, Item, Kind, Layout, Place, home_app_name};
use crate::phone::Device;
use std::collections::{BTreeSet, HashMap};

/// The end mark the read prints, so a cut-off answer is not taken as all of it.
const END: &str = "__pb_end";

/// Why nothing was saved, in words for the user, when the phone named no home screen app.
pub const NO_HOME_APP: &str =
    "The phone did not say which home screen app it uses, so the home screen layout was not saved.";

/// What a read found.
#[derive(Debug, PartialEq, Eq)]
pub enum Read {
    /// The layout, as the home screen app gave it.
    Saved(Layout),
    /// The phone uses `home_app` (its package name), which does not share its layout.
    NotShared { home_app: String },
}

impl Read {
    /// The home screen app's package name.
    pub fn home_app(&self) -> &str {
        match self {
            Read::Saved(layout) => &layout.home_app,
            Read::NotShared { home_app } => home_app,
        }
    }

    /// The line a backup's result shows for it.
    pub fn line(&self) -> String {
        match self {
            Read::Saved(layout) => format!("Home screen layout saved: {}.", layout.summary()),
            Read::NotShared { home_app } => format!(
                "The home screen layout was not saved: {} does not share it.",
                home_app_name(home_app)
            ),
        }
    }
}

/// Reads the home screen of `phone`. A Launcher3 home screen that prints its screen's sizes but
/// no item has not shown since the phone started, so the read presses Home once and tries
/// again. Err, in words for the user, when the phone did not answer or named no home screen app.
pub fn read_home_screen(phone: &dyn Device) -> Result<Read, String> {
    let first = ask(phone)?;
    let read = parse_answer(&first)?;
    if let Read::NotShared { home_app } = &read
        && first.contains("inv.numRows")
        && phone.shell(SHOW_HOME).is_ok()
    {
        // The data store is there but empty: shown once, it loads.
        let again = parse_answer(&ask(phone)?)?;
        if let Read::Saved(_) = again {
            return Ok(again);
        }
        return Ok(Read::NotShared {
            home_app: home_app.clone(),
        });
    }
    Ok(read)
}

/// Shows the home screen, as the Home button does, and waits for it to load.
pub(super) const SHOW_HOME: &str = "am start -W -a android.intent.action.MAIN -c android.intent.category.HOME >/dev/null 2>&1; sleep 2";

fn ask(phone: &dyn Device) -> Result<String, String> {
    let said = phone
        .shell(&command())
        .map_err(|_| "The phone did not answer when asked for its home screen, so the home screen layout was not saved.".to_string())?;
    if said.contains(END) {
        Ok(said)
    } else {
        Err("The phone's answer about its home screen was cut off, so the home screen layout was not saved.".into())
    }
}

/// The one shell line that asks for the home screen app and its screen's own report, which holds
/// its data model (every item) and its grid. Android 9 and older have no `cmd role`, so the app
/// that opens on Home is asked for instead.
pub(super) fn command() -> String {
    [
        "p=$(cmd role get-role-holders android.app.role.HOME 2>/dev/null | head -n 1)",
        "[ -z \"$p\" ] && p=$(cmd package resolve-activity --brief -a android.intent.action.MAIN -c android.intent.category.HOME 2>/dev/null | tail -n 1 | cut -d/ -f1)",
        "echo \"__pb_home $p\"",
        "case \"$p\" in *[!A-Za-z0-9._]*|'') ;; *) dumpsys activity \"$p\" --all 2>/dev/null ;; esac",
        &format!("echo {END}"),
    ]
    .join("; ")
}

/// What the read's answer says. Err when no home screen app was named.
pub(super) fn parse_answer(said: &str) -> Result<Read, String> {
    let home_app = said
        .lines()
        .find_map(|l| l.strip_prefix("__pb_home "))
        .map(str::trim)
        .filter(|p| super::plain_package(p) && *p != "android")
        .ok_or_else(|| NO_HOME_APP.to_string())?
        .to_string();
    let items = parse_items(said);
    if !items
        .iter()
        .any(|i| matches!(i.place, Place::Page { .. } | Place::Dock { .. }))
    {
        return Ok(Read::NotShared { home_app });
    }
    let (grid, dock) = parse_grid(said);
    Ok(Read::Saved(Layout {
        home_app,
        grid,
        dock,
        items,
        own_backups: Vec::new(),
    }))
}

/// The grid and the dock's size from the home screen app's own lines, such as
/// `inv.numRows: 5`; each None when not said.
fn parse_grid(said: &str) -> (Option<Grid>, Option<u32>) {
    let number = |key: &str| {
        said.lines().find_map(|l| {
            let (_, rest) = l.split_once(key)?;
            let n: u32 = rest
                .trim_start_matches([':', ' ', '='])
                .trim()
                .parse()
                .ok()?;
            (1..=20).contains(&n).then_some(n)
        })
    };
    let grid = match (number("inv.numColumns"), number("inv.numRows")) {
        (Some(columns), Some(rows)) => Some(Grid { columns, rows }),
        _ => None,
    };
    (grid, number("numShownHotseatIcons"))
}

/// One item as the home screen app printed it, before its folder and page are worked out.
#[derive(Debug)]
struct Printed {
    id: u32,
    kind: Kind,
    container: Container,
    screen: i64,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
    rank: u32,
    package: Option<String>,
    activity: Option<String>,
    title: String,
    work: bool,
}

/// Where the home screen app said an item is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Container {
    Desktop,
    /// On this page, counted from 0, as the screen's own list of its pages says.
    Page(u32),
    Dock,
    Folder(u32),
    /// In a folder, but which one was not printed.
    SomeFolder,
    /// Somewhere the home screen does not show it, such as a suggestion.
    Elsewhere,
}

/// Every item in a Launcher3 data dump. Each starts on its own line with `ItemInfo(id=` (or, on
/// older Android, `WorkspaceItemInfo(id=`, `FolderInfo(id=` and the like) and can run over
/// several lines, as the container is printed as a block on some versions. The same item can be
/// listed in two sections; it is kept once. Suggested apps and the search bar are left out.
fn parse_items(said: &str) -> Vec<Item> {
    // Each record with the place the screen's own list of its pages puts it in, if it is in
    // that list: Launcher3 prints it, before its data, when asked with `--all`.
    let mut records: Vec<(String, Option<Container>)> = Vec::new();
    let mut shown: Option<Container> = None;
    for line in said.lines() {
        let t = line.trim();
        if let Some(page) = t.strip_prefix("Homescreen ") {
            shown = page.trim().parse().ok().map(Container::Page);
            records.push((String::new(), None));
        } else if t == "Hotseat" {
            shown = Some(Container::Dock);
            records.push((String::new(), None));
        } else if t == "Misc:" || t == "Workspace Items" {
            shown = None;
            records.push((String::new(), None));
        } else if starts_record(t) {
            records.push((t.to_string(), shown));
        } else if t.starts_with("----") || t.starts_with("Data Model") || t.is_empty() {
            // A section's start ends the record before it.
            records.push((String::new(), None));
        } else if let Some((last, _)) = records.last_mut()
            && !last.is_empty()
        {
            last.push(' ');
            last.push_str(t);
        }
        // A record ends with its title's line. The rest of the home screen's report after it
        // (its grid, its other parts) is not part of the record.
        if records
            .last()
            .is_some_and(|(r, _)| r.contains(" title=") && r.ends_with(')'))
        {
            records.push((String::new(), None));
        }
    }
    // The list of pages comes first, so an item in it keeps the place it gives.
    let mut seen = BTreeSet::new();
    let printed: Vec<Printed> = records
        .iter()
        .filter_map(|(r, shown)| {
            let mut p = parse_record(r)?;
            if let Some(shown) = shown
                && p.container != Container::Elsewhere
            {
                p.container = *shown;
            }
            Some(p)
        })
        .filter(|p| seen.insert(p.id))
        .collect();
    place_items(printed)
}

fn starts_record(t: &str) -> bool {
    t.split_once("(id=").is_some_and(|(name, _)| {
        name.ends_with("Info") && name.chars().all(|c| c.is_ascii_alphanumeric())
    })
}

/// The text after `key` up to the first of `ends`, or to the end.
fn field<'a>(record: &'a str, key: &str, ends: &[&str]) -> Option<&'a str> {
    let start = record.find(key)? + key.len();
    let rest = &record[start..];
    let end = ends
        .iter()
        .filter_map(|e| rest.find(e))
        .min()
        .unwrap_or(rest.len());
    Some(&rest[..end])
}

fn number<T: std::str::FromStr>(record: &str, key: &str) -> Option<T> {
    let text = field(record, key, &[" ", ")", ";", ","])?;
    text.trim().parse().ok()
}

/// Two numbers printed as `key(a,b)`.
fn pair(record: &str, key: &str) -> Option<(u32, u32)> {
    let inside = field(record, key, &[")"])?;
    let (a, b) = inside.split_once(',')?;
    Some((a.trim().parse().ok()?, b.trim().parse().ok()?))
}

/// The package and class in `ComponentInfo{package/class}`.
fn component(text: &str) -> Option<(String, String)> {
    let inside = text.split_once("ComponentInfo{")?.1.split('}').next()?;
    let (package, class) = inside.split_once('/')?;
    let class = match class.strip_prefix('.') {
        Some(rest) => format!("{package}.{rest}"),
        None => class.to_string(),
    };
    super::plain_package(package).then(|| (package.to_string(), class))
}

fn kind_of(word: &str) -> Option<Kind> {
    // Launcher3's names, then its numbers, which older versions print.
    Some(match word {
        "APP" | "0" => Kind::App,
        "SHORTCUT" | "DEEPSHORTCUT" | "1" | "6" => Kind::Shortcut,
        "FOLDER" | "2" => Kind::Folder,
        "WIDGET" | "CUSTOMWIDGET" | "4" | "5" => Kind::Widget,
        "APP_PAIR" | "10" => Kind::AppPair,
        _ => return None,
    })
}

fn container_of(text: &str) -> Container {
    let t = text.trim();
    if let Ok(n) = t.parse::<i64>() {
        // Older versions print Launcher3's numbers: a folder's own id for an icon in it.
        return match n {
            -100 => Container::Desktop,
            -101 => Container::Dock,
            n if n > 0 => u32::try_from(n).map_or(Container::Elsewhere, Container::Folder),
            _ => Container::Elsewhere,
        };
    }
    let lower = t.to_ascii_lowercase();
    if lower.contains("predict") || lower.contains("all_apps") || lower.contains("widgets_tray") {
        Container::Elsewhere
    } else if lower.contains("hotseat") {
        Container::Dock
    } else if lower == "desktop" || lower.contains("workspace") || lower.contains("page_index") {
        Container::Desktop
    } else if lower.contains("folder") {
        // Some versions print a folder block with no id in it.
        Container::SomeFolder
    } else {
        // A block with nothing in it: Launcher3 prints that for an icon inside a folder.
        Container::SomeFolder
    }
}

fn parse_record(record: &str) -> Option<Printed> {
    let id = number(record, "(id=")?;
    let kind = kind_of(field(record, " type=", &[" "])?.trim())?;
    let container = container_of(field(
        record,
        " container=",
        &[" targetComponent=", " ResolvedTargetInfo=", " screen="],
    )?);
    let target = field(
        record,
        " targetComponent=",
        &[" ResolvedTargetInfo=", " screen="],
    )
    .and_then(component);
    let provider = field(record, " providerName=", &[" appWidgetId=", ")"]).and_then(component);
    let (package, activity) = match (kind, provider, target) {
        (Kind::Widget, Some(p), _) => (Some(p.0), Some(p.1)),
        (Kind::Folder | Kind::AppPair, _, _) => (None, None),
        (_, _, Some(t)) => (Some(t.0), Some(t.1)),
        (_, _, None) => (None, None),
    };
    let (x, y) = pair(record, " cell(").unwrap_or((0, 0));
    let (width, height) = pair(record, " span(").unwrap_or((1, 1));
    let user = field(record, " user=", &[" title="]).unwrap_or("");
    let work = user
        .split(|c: char| !c.is_ascii_digit())
        .find(|n| !n.is_empty())
        .is_some_and(|n| n != "0");
    let title = field(
        record,
        " title=",
        &[" providerName=", "; labelState=", " appWidgetId="],
    )
    .map(|t| {
        let t = t.trim();
        t.strip_suffix(')').unwrap_or(t).trim()
    })
    .filter(|t| *t != "null")
    .unwrap_or("")
    .to_string();
    Some(Printed {
        id,
        kind,
        container,
        screen: number(record, " screen=").unwrap_or(0),
        x,
        y,
        width: width.max(1),
        height: height.max(1),
        rank: number(record, " rank=").unwrap_or(0),
        package,
        activity,
        title,
        work,
    })
}

/// Turns printed items into places: page numbers from the home screen app's own page ids, in
/// order; icons in a folder that is not on the home screen are left out with it.
fn place_items(printed: Vec<Printed>) -> Vec<Item> {
    let pages: Vec<i64> = printed
        .iter()
        .filter(|p| p.container == Container::Desktop)
        .map(|p| p.screen)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let page_of: HashMap<i64, u32> = pages
        .iter()
        .zip(0u32..)
        .map(|(&screen, page)| (screen, page))
        .collect();
    let shown: BTreeSet<u32> = printed
        .iter()
        .filter(|p| {
            p.kind.holds_icons()
                && matches!(
                    p.container,
                    Container::Desktop | Container::Page(_) | Container::Dock
                )
        })
        .map(|p| p.id)
        .collect();
    let mut items = Vec::new();
    for p in printed {
        let place = match p.container {
            Container::Desktop => Place::Page {
                page: page_of.get(&p.screen).copied().unwrap_or(0),
                x: p.x,
                y: p.y,
            },
            Container::Page(page) => Place::Page {
                page,
                x: p.x,
                y: p.y,
            },
            Container::Dock => Place::Dock {
                slot: u32::try_from(p.screen.max(0)).unwrap_or(0),
            },
            Container::Folder(folder) if shown.contains(&folder) => Place::Folder {
                folder,
                rank: p.rank,
            },
            Container::SomeFolder if !shown.is_empty() && !p.kind.holds_icons() => {
                Place::SomeFolder { rank: p.rank }
            }
            _ => continue,
        };
        let (width, height) = match place {
            Place::Page { .. } => (p.width, p.height),
            _ => (1, 1),
        };
        items.push(Item {
            id: p.id,
            kind: p.kind,
            place,
            package: p.package,
            activity: p.activity,
            title: p.title,
            width,
            height,
            work: p.work,
        });
    }
    settle_single_folder(&mut items);
    items
}

/// When the home screen holds one folder, an icon said to be in "a folder" is in that one.
fn settle_single_folder(items: &mut [Item]) {
    let folders: Vec<u32> = items
        .iter()
        .filter(|i| i.kind == Kind::Folder)
        .map(|i| i.id)
        .collect();
    if let [only] = folders[..] {
        for item in items.iter_mut() {
            if let Place::SomeFolder { rank } = item.place {
                item.place = Place::Folder { folder: only, rank };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What Launcher3 on Android 15 prints for a home screen with a widget, two apps, a folder of
    /// two and three apps in the dock, laid out as its `dump` writes it (one record can run over
    /// several lines; the container prints as a block).
    pub(crate) const ANDROID_15: &str = "Data Model:
 ---- workspace items 
\tItemInfo(id=3 type=APP container=# com.android.launcher3.logger.LauncherAtom$ContainerInfo@1a
hotseat {
}
 targetComponent=ComponentInfo{com.google.android.dialer/com.google.android.dialer.extensions.GoogleDialtactsActivity} screen=0 cell(0,0) span(1,1) minSpan(1,1) rank=0 user=UserHandle{0} title=Phone)
\tItemInfo(id=4 type=APP container=# com.android.launcher3.logger.LauncherAtom$ContainerInfo@1a
hotseat {
  index: 1
}
 targetComponent=ComponentInfo{com.google.android.apps.messaging/.ui.ConversationListActivity} screen=1 cell(1,0) span(1,1) minSpan(1,1) rank=0 user=UserHandle{0} title=Messages)
\tItemInfo(id=7 type=APP container=# com.android.launcher3.logger.LauncherAtom$ContainerInfo@2b
workspace {
  grid_x: 1
  grid_y: 3
  page_index: 0
}
 targetComponent=ComponentInfo{com.google.android.apps.maps/com.google.android.maps.MapsActivity} screen=0 cell(1,3) span(1,1) minSpan(1,1) rank=0 user=UserHandle{0} title=Maps)
\tItemInfo(id=8 type=FOLDER container=# com.android.launcher3.logger.LauncherAtom$ContainerInfo@2b
workspace {
  grid_x: 2
  grid_y: 3
  page_index: 0
}
 targetComponent=null screen=0 cell(2,3) span(1,1) minSpan(1,1) rank=0 user=UserHandle{0} title=Google; labelState=FOLDER_LABEL_STATE_UNLABELED)
\tItemInfo(id=20 type=APP container=# com.android.launcher3.logger.LauncherAtom$ContainerInfo@2b
workspace {
  page_index: 1
}
 targetComponent=ComponentInfo{com.whatsapp/com.whatsapp.Main} screen=6 cell(0,0) span(1,1) minSpan(1,1) rank=0 user=UserHandle{10} title=WhatsApp)
 ---- appwidget items 
\tItemInfo(id=12 type=WIDGET container=# com.android.launcher3.logger.LauncherAtom$ContainerInfo@2b
workspace {
  page_index: 0
}
 targetComponent=null screen=0 cell(0,0) span(4,2) minSpan(2,1) rank=0 user=UserHandle{0} title=null providerName=ComponentInfo{com.google.android.deskclock/com.android.alarmclock.DigitalAppWidgetProvider} appWidgetId=3)
 ---- collection items 
\tItemInfo(id=8 type=FOLDER container=# com.android.launcher3.logger.LauncherAtom$ContainerInfo@2b
workspace {
}
 targetComponent=null screen=0 cell(2,3) span(1,1) minSpan(1,1) rank=0 user=UserHandle{0} title=Google; labelState=FOLDER_LABEL_STATE_UNLABELED)
 ---- extra items 
 ---- items id map 
\tItemInfo(id=9 type=APP container=# com.android.launcher3.logger.LauncherAtom$ContainerInfo@3c
 targetComponent=ComponentInfo{com.google.android.gm/com.google.android.gm.ConversationListActivityGmail} screen=0 cell(1,0) span(1,1) minSpan(1,1) rank=1 user=UserHandle{0} title=Gmail)
\tItemInfo(id=10 type=APP container=# com.android.launcher3.logger.LauncherAtom$ContainerInfo@3c
 targetComponent=ComponentInfo{com.google.android.youtube/com.google.android.youtube.app.honeycomb.Shell$HomeActivity} screen=0 cell(0,0) span(1,1) minSpan(1,1) rank=0 user=UserHandle{0} title=YouTube (Home))
\tItemInfo(id=30 type=APP container=# com.android.launcher3.logger.LauncherAtom$ContainerInfo@4d
predicted_hotseat {
}
 targetComponent=ComponentInfo{com.android.chrome/com.google.android.apps.chrome.Main} screen=4 cell(4,0) span(1,1) minSpan(1,1) rank=0 user=UserHandle{0} title=Chrome)
";

    fn answer(home: &str, data: &str, grid: &str) -> String {
        format!("__pb_home {home}\n{data}\n{grid}\n{END}\n")
    }

    fn saved(said: &str) -> Layout {
        match parse_answer(said).unwrap() {
            Read::Saved(layout) => layout,
            other => panic!("not saved: {other:?}"),
        }
    }

    fn named<'a>(layout: &'a Layout, title: &str) -> &'a Item {
        layout
            .items
            .iter()
            .find(|i| i.title == title)
            .unwrap_or_else(|| panic!("no {title} in {layout:?}"))
    }

    #[test]
    fn a_launcher3_dump_gives_each_item_its_page_and_cell() {
        let layout = saved(&answer(
            "com.google.android.apps.nexuslauncher",
            ANDROID_15,
            "\tinv.numRows: 5\n\tinv.numColumns: 4\n\tnumShownHotseatIcons: 5",
        ));

        assert_eq!(
            named(&layout, "Maps").place,
            Place::Page {
                page: 0,
                x: 1,
                y: 3
            }
        );
        assert_eq!(named(&layout, "Messages").place, Place::Dock { slot: 1 });
        assert_eq!(
            layout.grid,
            Some(Grid {
                columns: 4,
                rows: 5
            })
        );
        assert_eq!(layout.dock, Some(5));
    }

    #[test]
    fn a_widget_keeps_its_app_and_size() {
        let layout = saved(&answer("com.android.launcher3", ANDROID_15, ""));

        let clock = layout
            .items
            .iter()
            .find(|i| i.kind == Kind::Widget)
            .unwrap();

        assert_eq!(
            clock.package.as_deref(),
            Some("com.google.android.deskclock")
        );
        assert_eq!((clock.width, clock.height), (4, 2));
        assert_eq!(clock.title, "");
    }

    #[test]
    fn with_one_folder_its_icons_are_in_it_in_order() {
        let layout = saved(&answer("com.android.launcher3", ANDROID_15, ""));

        let names: Vec<String> = layout.in_folder(8).iter().map(|i| i.name()).collect();

        assert_eq!(names, ["YouTube (Home)", "Gmail"]);
    }

    #[test]
    fn a_title_with_brackets_is_kept_whole() {
        let layout = saved(&answer("com.android.launcher3", ANDROID_15, ""));

        assert!(layout.items.iter().any(|i| i.title == "YouTube (Home)"));
    }

    #[test]
    fn suggested_apps_are_left_out_and_an_item_listed_twice_is_kept_once() {
        let layout = saved(&answer("com.android.launcher3", ANDROID_15, ""));

        assert!(layout.items.iter().all(|i| i.title != "Chrome"));
        assert_eq!(layout.items.iter().filter(|i| i.id == 8).count(), 1);
    }

    #[test]
    fn page_ids_become_pages_in_order_and_the_work_profile_is_marked() {
        let layout = saved(&answer("com.android.launcher3", ANDROID_15, ""));

        let whatsapp = named(&layout, "WhatsApp");

        assert_eq!(whatsapp.page(), Some(1));
        assert!(whatsapp.work);
        assert!(!named(&layout, "Maps").work);
    }

    #[test]
    fn older_android_prints_numbers_and_names_each_folder() {
        let data = "\tWorkspaceItemInfo(id=5 type=0 container=-100 targetComponent=ComponentInfo{com.a/.Main} screen=2 cell(3,4) span(1,1) minSpan(1,1) rank=0 user=UserHandle{0} title=A)
\tFolderInfo(id=6 type=2 container=-100 targetComponent=null screen=2 cell(0,0) span(1,1) minSpan(1,1) rank=0 user=UserHandle{0} title=One)
\tFolderInfo(id=7 type=2 container=-101 targetComponent=null screen=3 cell(3,0) span(1,1) minSpan(1,1) rank=0 user=UserHandle{0} title=Two)
\tWorkspaceItemInfo(id=8 type=0 container=6 targetComponent=ComponentInfo{com.b/.Main} screen=0 cell(0,0) span(1,1) minSpan(1,1) rank=0 user=UserHandle{0} title=B)
\tWorkspaceItemInfo(id=9 type=6 container=7 targetComponent=ComponentInfo{com.c/.Main} screen=0 cell(1,0) span(1,1) minSpan(1,1) rank=1 user=UserHandle{0} title=C)
";
        let layout = saved(&answer("com.android.launcher3", data, ""));

        assert_eq!(
            named(&layout, "A").place,
            Place::Page {
                page: 0,
                x: 3,
                y: 4
            }
        );
        assert_eq!(
            named(&layout, "B").place,
            Place::Folder { folder: 6, rank: 0 }
        );
        assert_eq!(
            named(&layout, "C").place,
            Place::Folder { folder: 7, rank: 1 }
        );
        assert_eq!(named(&layout, "C").kind, Kind::Shortcut);
        assert_eq!(named(&layout, "Two").place, Place::Dock { slot: 3 });
    }

    #[test]
    fn with_two_unnamed_folders_their_icons_stay_in_some_folder() {
        let data = ANDROID_15.replace(
            " ---- appwidget items ",
            "\tItemInfo(id=40 type=FOLDER container=# x
workspace {
}
 targetComponent=null screen=6 cell(1,1) span(1,1) minSpan(1,1) rank=0 user=UserHandle{0} title=Work; labelState=x)
 ---- appwidget items ",
        );
        let layout = saved(&answer("com.android.launcher3", &data, ""));

        assert_eq!(named(&layout, "Gmail").place, Place::SomeFolder { rank: 1 });
        assert_eq!(layout.in_some_folder().len(), 2);
    }

    #[test]
    fn a_home_screen_app_that_prints_no_items_does_not_share() {
        let said = answer(
            "com.sec.android.app.launcher",
            "Provider com.sec.android.app.launcher/com.android.launcher3.LauncherProvider\n  pid=1234",
            "",
        );

        assert_eq!(
            parse_answer(&said).unwrap(),
            Read::NotShared {
                home_app: "com.sec.android.app.launcher".into()
            }
        );
    }

    #[test]
    fn no_home_screen_app_named_is_an_error_for_the_user() {
        assert_eq!(parse_answer(&answer("", "", "")).unwrap_err(), NO_HOME_APP);
        assert_eq!(
            parse_answer(&answer("android", "", "")).unwrap_err(),
            NO_HOME_APP
        );
        assert_eq!(
            parse_answer(&answer("com.x; rm -rf /", "", "")).unwrap_err(),
            NO_HOME_APP
        );
    }

    #[test]
    fn the_report_after_the_last_item_is_not_read_as_its_title() {
        let data = ANDROID_15.replace(
            "title=Maps)",
            "title=Maps)\n\tinv.numRows: 5\nDeviceProfile:\n\tisTablet:false",
        );
        let layout = saved(&answer("com.android.launcher3", &data, ""));

        assert_eq!(named(&layout, "Maps").title, "Maps");
        assert_eq!(
            layout,
            saved(&answer("com.android.launcher3", ANDROID_15, ""))
        );
    }

    /// Pixel Launcher on Android 14, asked with `--all`: its container is printed only as a
    /// name and a number, so the list of pages before the data says where each item is.
    const PIXEL_14: &str = "\
Workspace Items
  Homescreen 0
    WorkspaceItemInfo(id=7 type=APP container=# com.android.launcher3.logger.LauncherAtom$ContainerInfo@1a1 targetComponent=ComponentInfo{com.google.android.apps.maps/com.google.android.maps.MapsActivity} screen=0 cell(1,2) span(1,1) minSpan(1,1) rank=0 user=UserHandle{0} title=Maps)
    FolderInfo(id=8 type=FOLDER container=# com.android.launcher3.logger.LauncherAtom$ContainerInfo@1a2 targetComponent=null screen=0 cell(2,2) span(1,1) minSpan(1,1) rank=0 user=UserHandle{0} title=Tools; labelState=FOLDER_LABEL_STATE_CUSTOMIZED)
  Homescreen 1
    WorkspaceItemInfo(id=11 type=APP container=# com.android.launcher3.logger.LauncherAtom$ContainerInfo@1a3 targetComponent=ComponentInfo{com.android.settings/com.android.settings.Settings} screen=7 cell(0,1) span(1,1) minSpan(1,1) rank=0 user=UserHandle{0} title=Settings)
  Hotseat
Hotseat:
\tmIconsAlphaChannels: [1.0]
    WorkspaceItemInfo(id=1 type=APP container=# com.android.launcher3.logger.LauncherAtom$ContainerInfo@1a4 targetComponent=ComponentInfo{com.google.android.dialer/com.google.android.dialer.extensions.GoogleDialtactsActivity} screen=0 cell(0,0) span(1,1) minSpan(1,1) rank=0 user=UserHandle{0} title=Phone)
    WorkspaceItemInfo(id=3 type=APP container=# com.android.launcher3.logger.LauncherAtom$ContainerInfo@1a5 targetComponent=ComponentInfo{com.android.chrome/com.google.android.apps.chrome.Main} screen=3 cell(3,0) span(1,1) minSpan(1,1) rank=0 user=UserHandle{0} title=Chrome)
Misc:
\tmWorkspaceLoading=false
\tinv.numRows: 5
\tinv.numColumns: 5
\tnumShownHotseatIcons: 5
Data Model:
 ---- workspace items 
\tWorkspaceItemInfo(id=1 type=APP container=# com.android.launcher3.logger.LauncherAtom$ContainerInfo@1a4 targetComponent=ComponentInfo{com.google.android.dialer/com.google.android.dialer.extensions.GoogleDialtactsActivity} screen=0 cell(0,0) span(1,1) minSpan(1,1) rank=0 user=UserHandle{0} title=Phone)
\tWorkspaceItemInfo(id=9 type=APP container=# com.android.launcher3.logger.LauncherAtom$ContainerInfo@1a6 targetComponent=ComponentInfo{com.google.android.gm/com.google.android.gm.ConversationListActivityGmail} screen=0 cell(0,0) span(1,1) minSpan(1,1) rank=1 user=UserHandle{0} title=Gmail)
\tWorkspaceItemInfo(id=7 type=APP container=# com.android.launcher3.logger.LauncherAtom$ContainerInfo@1a1 targetComponent=ComponentInfo{com.google.android.apps.maps/com.google.android.maps.MapsActivity} screen=0 cell(1,2) span(1,1) minSpan(1,1) rank=0 user=UserHandle{0} title=Maps)
 ---- folder items 
";

    #[test]
    fn pixel_launcher_s_list_of_pages_says_where_each_item_is() {
        let layout = saved(&answer(
            "com.google.android.apps.nexuslauncher",
            PIXEL_14,
            "",
        ));

        assert_eq!(
            named(&layout, "Maps").place,
            Place::Page {
                page: 0,
                x: 1,
                y: 2
            }
        );
        assert_eq!(
            named(&layout, "Settings").place,
            Place::Page {
                page: 1,
                x: 0,
                y: 1
            }
        );
        assert_eq!(named(&layout, "Chrome").place, Place::Dock { slot: 3 });
        assert_eq!(
            named(&layout, "Gmail").place,
            Place::Folder { folder: 8, rank: 1 }
        );
        assert_eq!(
            layout.grid,
            Some(Grid {
                columns: 5,
                rows: 5
            })
        );
        assert_eq!(layout.dock, Some(5));
    }

    #[test]
    fn a_home_screen_with_icons_only_in_the_dock_is_saved() {
        let data = PIXEL_14
            .lines()
            .filter(|l| !l.contains("Maps") && !l.contains("Tools") && !l.contains("Settings"))
            .collect::<Vec<_>>()
            .join("\n");
        let layout = saved(&answer("com.google.android.apps.nexuslauncher", &data, ""));

        assert_eq!(layout.pages(), 0);
        assert_eq!(layout.in_dock().len(), 2);
    }

    #[test]
    fn a_grid_number_out_of_reason_is_ignored() {
        let (grid, dock) =
            parse_grid("\tinv.numRows: 500\n\tinv.numColumns: 4\nnumShownHotseatIcons: x");

        assert_eq!((grid, dock), (None, None));
    }

    #[test]
    fn the_line_for_the_result_names_the_home_screen_app() {
        let line = Read::NotShared {
            home_app: "com.sec.android.app.launcher".into(),
        }
        .line();

        assert_eq!(
            line,
            "The home screen layout was not saved: One UI Home does not share it."
        );
    }

    /// Against a real phone or emulator. It only reads, and presses Home once if the home
    /// screen has not shown since the phone started.
    mod on_phone {
        use super::*;
        use crate::phone::AdbDevice;

        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn the_home_screen_is_read_with_its_pages_dock_and_grid() {
            let serial = std::env::var("PB_E2E_SERIAL").expect("PB_E2E_SERIAL");
            let phone = AdbDevice::new(serial.as_str());
            let sdk: u32 = phone
                .shell("getprop ro.build.version.sdk")
                .unwrap_or_default()
                .trim()
                .parse()
                .unwrap_or(0);
            let raw = phone.shell(&command()).unwrap_or_default();

            let read = read_home_screen(&phone);

            match read {
                Ok(Read::Saved(layout)) => {
                    assert!(
                        layout.pages() > 0 || !layout.in_dock().is_empty(),
                        "{layout:?}\n{raw}"
                    );
                    assert!(layout.grid.is_some(), "no grid in:\n{raw}");
                }
                // Android 9 and older name no home screen app to the shell, and older Launcher3
                // prints nothing: the backup goes on without a layout.
                Ok(Read::NotShared { .. }) | Err(_) if sdk < 29 => {}
                other => panic!("{other:?} on Android SDK {sdk}, from:\n{raw}"),
            }
        }
    }

    #[test]
    fn the_command_reads_only_a_plain_package_name() {
        let c = command();

        assert!(c.contains("*[!A-Za-z0-9._]*"), "{c}");
        assert!(c.ends_with(&format!("echo {END}")), "{c}");
    }
}
