//! "Arrange it for me": putting a saved home screen back on a phone by touch, as a person would,
//! while the user watches. Android lets no app write another app's home screen, so the app
//! presses and drags the icons over adb instead, page by page, reading the home screen again
//! after every move to see it landed. It never removes or uninstalls anything: an icon in the
//! way goes to a page at the end. It stops at once when something it does not expect shows.

use super::fit::{Fitted, fit};
use super::layout::{Grid, Item, Kind, Layout, Place};
use super::profile::{Profile, read_profile};
use super::read::{Read, read_home_screen};
use super::screen::{Node, home_is_showing, parse_view, shown_page};
use crate::phone::{Device, sh_quote};
use std::collections::BTreeSet;

/// What the arranging did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Arranged {
    /// How many icons and folders are now where the saved home screen had them.
    pub placed: usize,
    /// What it left for the user, with why, in words.
    pub left: Vec<String>,
    /// The phone's home screen as it was before the first move, to put back on request.
    pub before: Layout,
}

/// Why the arranging stopped before the end, in words for the user.
#[derive(Debug, PartialEq, Eq)]
pub struct Stopped {
    pub why: String,
    /// What it had done by then.
    pub done: Box<Arranged>,
}

/// One pixel position on the screen.
type At = (i32, i32);

/// Where the cells and dock places are on the screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Geometry {
    /// The top left corner of cell (0, 0), and a cell's width and height.
    pub origin: At,
    pub cell: At,
    /// The dock: the left edge of place 0, a place's width, and the row's middle.
    pub dock: Option<(i32, i32, i32)>,
    /// The screen's width and height.
    pub screen: At,
    /// The home screen's own sizes, where it prints them: where a held icon lets go.
    pub profile: Option<Profile>,
}

impl Geometry {
    fn centre(&self, place: Place) -> Option<At> {
        match place {
            Place::Page { x, y, .. } => Some((
                self.origin.0 + self.cell.0 * x as i32 + self.cell.0 / 2,
                self.origin.1 + self.cell.1 * y as i32 + self.cell.1 / 2,
            )),
            Place::Dock { slot } => self
                .dock
                .map(|(left, w, y)| (left + w * slot as i32 + w / 2, y)),
            _ => None,
        }
    }

    /// Where to let go of a held icon to drop it at `place`: on a page, where the cell is
    /// while the pages are shrunk for the drag. The dock does not move.
    fn drop_at(&self, place: Place) -> Option<At> {
        let c = self.centre(place)?;
        Some(match (place, self.profile) {
            (Place::Page { .. }, Some(p)) => p.held(c, self.screen.0),
            _ => c,
        })
    }
}

/// Works out where cells and dock places are from the icons the screen shows, each matched by
/// name to its cell in `now`, the home screen as read, with `page` showing. None when the page
/// shows no icon it can match and the screen gives no page to measure.
pub fn measure(
    nodes: &[Node],
    now: &Layout,
    page: u32,
    grid: Grid,
    screen: At,
    profile: Option<Profile>,
) -> Option<Geometry> {
    let icon_nodes: Vec<&Node> = nodes
        .iter()
        .filter(|n| n.package == now.home_app && !n.desc.is_empty())
        .collect();
    let matching = |item: &Item| -> Option<&Node> {
        let name = item.name();
        icon_nodes.iter().copied().find(|n| {
            n.desc == name
                || n.text == name
                // An icon with a notification dot: "Gmail (3 notifications)".
                || n.desc.starts_with(&format!("{name} ("))
                || (item.kind == Kind::Folder && n.desc.contains(&format!(": {name},")))
                || (item.kind == Kind::Folder && n.desc.starts_with(&format!("{name},")))
        })
    };
    let mut origins: Vec<(At, At)> = Vec::new();
    for item in now.on_page(page) {
        let Place::Page { x, y, .. } = item.place else {
            continue;
        };
        if item.kind == Kind::Widget || item.width != 1 || item.height != 1 {
            continue;
        }
        if let Some(n) = matching(item) {
            let cell = (n.width(), n.height());
            origins.push((
                (
                    n.bounds.0 - cell.0 * x as i32,
                    n.bounds.1 - cell.1 * y as i32,
                ),
                cell,
            ));
        }
    }
    let dock: Vec<(i32, i32, i32)> = now
        .in_dock()
        .into_iter()
        .filter_map(|item| {
            let Place::Dock { slot } = item.place else {
                return None;
            };
            let n = matching(item)?;
            Some((
                n.bounds.0 - n.width() * slot as i32,
                n.width(),
                n.centre().1,
            ))
        })
        .collect();
    let (origin, cell) = if let (true, Some(p)) = (origins.is_empty(), profile) {
        // No icon to measure by: the home screen's own sizes.
        (p.origin, p.cell)
    } else if origins.is_empty() {
        // Nor sizes: the page's own frame, split by the grid.
        let page_view = nodes.iter().find(|n| n.short_id() == "workspace")?;
        let cell = (
            page_view.width() / grid.columns.max(1) as i32,
            page_view.height() / grid.rows.max(1) as i32,
        );
        ((page_view.bounds.0, page_view.bounds.1), cell)
    } else {
        median(&origins)
    };
    Some(Geometry {
        origin,
        cell,
        dock: dock.get(dock.len() / 2).copied(),
        screen,
        profile,
    })
}

fn median(found: &[(At, At)]) -> (At, At) {
    let mid = |mut v: Vec<i32>| {
        v.sort_unstable();
        v[v.len() / 2]
    };
    (
        (
            mid(found.iter().map(|f| f.0.0).collect()),
            mid(found.iter().map(|f| f.0.1).collect()),
        ),
        (
            mid(found.iter().map(|f| f.1.0).collect()),
            mid(found.iter().map(|f| f.1.1).collect()),
        ),
    )
}

/// True when `now` holds `item` (from the saved layout) as the same thing: the same app, the
/// same shortcut of the same name, or a folder of the same name.
fn same(item: &Item, other: &Item) -> bool {
    if item.kind != other.kind {
        return false;
    }
    match item.kind {
        Kind::App => {
            item.package == other.package
                && (item.activity.is_none()
                    || other.activity.is_none()
                    || item.activity == other.activity)
        }
        Kind::Shortcut => item.package == other.package && item.title == other.title,
        Kind::Folder | Kind::AppPair => item.title.trim() == other.title.trim(),
        Kind::Widget => item.package == other.package && item.activity == other.activity,
    }
}

/// One move by touch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Move {
    /// Drag the icon at `from` to the empty `to`.
    Drag {
        name: String,
        from: Place,
        to: Place,
    },
    /// Drag the icon at `from` onto the icon at `onto`, making or filling a folder.
    Into {
        name: String,
        from: Place,
        onto: Place,
    },
    /// Give the folder at `at` the name `name`.
    Rename { at: Place, name: String },
}

/// How often one icon or folder is moved before it is left to the user: a move that does not
/// take on a home screen that behaves unlike Launcher3 must not run on and on.
const MOST_TRIES: u32 = 3;

impl Move {
    fn name(&self) -> &str {
        match self {
            Move::Drag { name, .. } | Move::Into { name, .. } | Move::Rename { name, .. } => name,
        }
    }
}

/// The next move that brings `now` closer to `want`, both on the same phone, or None when
/// nothing more can be done by touch. `skip` holds the names already given up on. Every move
/// either puts something where `want` has it for good, or clears its cell by moving what is in
/// the way to the end, so the moves always come to an end.
pub fn next_move(now: &Layout, want: &Layout, skip: &BTreeSet<String>) -> Option<Move> {
    let grid = now.grid_or_least();
    let in_place = |w: &Item| {
        now.items.iter().any(|n| {
            same(w, n)
                && n.place == w.place
                && !(w.kind == Kind::Folder && folder_short(now, want, w, n))
        })
    };
    let wanted: Vec<&Item> = want
        .items
        .iter()
        .filter(|w| matches!(w.place, Place::Page { .. } | Place::Dock { .. }))
        .filter(|w| matches!(w.kind, Kind::App | Kind::Shortcut | Kind::Folder))
        .filter(|w| !skip.contains(&w.name()))
        .collect();
    for w in wanted {
        if in_place(w) && w.kind != Kind::Folder {
            continue;
        }
        // Whatever covers the wanted cell and is not meant to be there goes to the end first.
        if let Some(blocker) = now
            .items
            .iter()
            .find(|n| covers(n, w.place) && !(same(w, n) && n.place == w.place))
        {
            let blocker_meant_there = w.kind == Kind::Folder
                && (folder_member(want, w, blocker)
                    || (blocker.kind == Kind::Folder
                        && now
                            .in_folder(blocker.id)
                            .iter()
                            .all(|inside| folder_member(want, w, inside))));
            if !blocker_meant_there {
                if blocker.kind == Kind::Widget || blocker.width != 1 || blocker.height != 1 {
                    // A widget in the way is not moved: what wants its cell is left to the user.
                    if skip.contains(&w.name()) {
                        continue;
                    }
                    return None.or_else(|| next_move(now, want, &with(skip, w.name())));
                }
                let to = end_cell(now, grid)?;
                return Some(Move::Drag {
                    name: blocker.name(),
                    from: blocker.place,
                    to,
                });
            }
        }
        match w.kind {
            Kind::Folder => {
                if let Some(m) = folder_move(now, want, w) {
                    return Some(m);
                }
            }
            _ => {
                let Some(cur) = now.items.iter().find(|n| {
                    same(w, n)
                        && matches!(n.place, Place::Page { .. } | Place::Dock { .. })
                        && !placed_for(want, n)
                }) else {
                    continue;
                };
                return Some(Move::Drag {
                    name: w.name(),
                    from: cur.place,
                    to: w.place,
                });
            }
        }
    }
    None
}

fn with(skip: &BTreeSet<String>, name: String) -> BTreeSet<String> {
    let mut s = skip.clone();
    s.insert(name);
    s
}

/// True when `n` in `now` already sits where `want` has its match: it must not be moved again.
fn placed_for(want: &Layout, n: &Item) -> bool {
    want.items.iter().any(|w| same(w, n) && w.place == n.place)
}

/// True when `item` covers the cell or dock place `place`.
fn covers(item: &Item, place: Place) -> bool {
    match (item.place, place) {
        (
            Place::Page { page, x, y },
            Place::Page {
                page: p,
                x: px,
                y: py,
            },
        ) => page == p && px >= x && px < x + item.width && py >= y && py < y + item.height,
        (Place::Dock { slot }, Place::Dock { slot: s }) => slot == s,
        _ => false,
    }
}

/// A free cell on the last page, or the first cell of a new page after it.
fn end_cell(now: &Layout, grid: Grid) -> Option<Place> {
    let last = now.pages().saturating_sub(1);
    for y in 0..grid.rows {
        for x in 0..grid.columns {
            let place = Place::Page { page: last, x, y };
            if !now.items.iter().any(|n| covers(n, place)) {
                return Some(place);
            }
        }
    }
    Some(Place::Page {
        page: now.pages(),
        x: 0,
        y: 0,
    })
}

/// True when `n` is one of the icons the folder `w` should hold.
fn folder_member(want: &Layout, w: &Item, n: &Item) -> bool {
    want.in_folder(w.id).iter().any(|inside| same(inside, n))
}

/// True when the folder `n` at `w`'s place still lacks icons `w` should hold.
fn folder_short(now: &Layout, want: &Layout, w: &Item, n: &Item) -> bool {
    let has = now.in_folder(n.id);
    want.in_folder(w.id).iter().any(|inside| {
        now.items.iter().any(|o| {
            same(inside, o)
                && matches!(o.place, Place::Page { .. } | Place::Dock { .. })
                && !placed_for(want, o)
        }) && !has.iter().any(|h| same(inside, h))
    })
}

/// The next move to build the folder `w`: its first icon to its cell, then each other icon onto
/// it, then its name.
fn folder_move(now: &Layout, want: &Layout, w: &Item) -> Option<Move> {
    let loose = |inside: &Item| {
        now.items.iter().find(|o| {
            same(inside, o)
                && matches!(o.place, Place::Page { .. } | Place::Dock { .. })
                && !placed_for(want, o)
        })
    };
    let at_cell = now.items.iter().find(|n| covers(n, w.place));
    let members = want.in_folder(w.id);
    match at_cell {
        None => {
            // An empty cell: the first icon on hand goes there.
            let first = members
                .iter()
                .find_map(|m| loose(m).filter(|o| o.place != w.place))?;
            Some(Move::Drag {
                name: first.name(),
                from: first.place,
                to: w.place,
            })
        }
        Some(cell) => {
            if let Some(next) = members.iter().find_map(|m| {
                loose(m).filter(|o| {
                    o.place != w.place
                        && !(cell.kind == Kind::Folder
                            && now.in_folder(cell.id).iter().any(|h| same(m, h)))
                })
            }) {
                return Some(Move::Into {
                    name: next.name(),
                    from: next.place,
                    onto: w.place,
                });
            }
            let named = w.title.trim();
            (cell.kind == Kind::Folder
                && !named.is_empty()
                && cell.title.trim() != named
                && typable(named))
            .then(|| Move::Rename {
                at: w.place,
                name: named.to_string(),
            })
        }
    }
}

/// A name `input text` can type: letters, digits, spaces and a few marks.
fn typable(name: &str) -> bool {
    name.len() <= 40
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || " .,-_&+!".contains(c))
}

/// The shell line that drags from `a` to `b`, crossing `pages` pages on the way (positive to the
/// right). A long press first, so the icon lifts; slow steps; a rest over the target so the home
/// screen settles where it goes.
/// The rest over the next page's edge, for the page to turn and settle.
const PAGE_TURN_REST: &str = "sleep 3.2";

fn drag_line(geo: &Geometry, a: At, b: At, pages: i32) -> String {
    let mut steps: Vec<String> = vec![
        format!("input motionevent DOWN {} {}", a.0, a.1),
        "sleep 0.9".into(),
        format!("input motionevent MOVE {} {}", a.0 + 6, a.1 + 6),
        "sleep 0.2".into(),
    ];
    // Halfway down the screen, over the pages: the dock does not turn the page.
    let (w, h) = geo.screen;
    let edge_y = if pages == 0 { a.1 } else { h / 2 };
    if pages != 0 {
        steps.push(format!("input motionevent MOVE {} {edge_y}", a.0));
        steps.push("sleep 0.2".into());
    }
    // Held over the next page's edge, the shrunk pages turn after half a second (three
    // seconds on a phone in test mode). A few small moves there make sure the home screen sees
    // the finger over that page, then it rests.
    let side = |part: i32| if pages > 0 { w - w / part } else { w / part };
    for _ in 0..pages.unsigned_abs() {
        for part in [30, 16, 30] {
            steps.push(format!("input motionevent MOVE {} {edge_y}", side(part)));
            steps.push("sleep 0.3".into());
        }
        steps.push(PAGE_TURN_REST.into());
    }
    let from = if pages == 0 { a } else { (side(30), edge_y) };
    for i in 1..=4 {
        let x = from.0 + (b.0 - from.0) * i / 4;
        let y = from.1 + (b.1 - from.1) * i / 4;
        steps.push(format!("input motionevent MOVE {x} {y}"));
        steps.push("sleep 0.15".into());
    }
    steps.push("sleep 0.8".into());
    steps.push(format!("input motionevent UP {} {}", b.0, b.1));
    steps.push("sleep 0.8".into());
    steps.join("; ")
}

/// Puts `saved` back on `phone` by touch. `say` hears each step in words; `stop` is asked
/// before each move. Err when it could not start or stopped early, with what it had done.
pub fn arrange(
    phone: &dyn Device,
    saved: &Layout,
    say: &dyn Fn(&str),
    stop: &dyn Fn() -> bool,
) -> Result<Arranged, Stopped> {
    let early = |why: &str| Stopped {
        why: why.into(),
        done: Box::default(),
    };
    let Ok(Read::Saved(before)) = read_home_screen(phone) else {
        return Err(early(
            "This phone's home screen app does not share its layout, so the app cannot see where icons are. Follow the guide instead.",
        ));
    };
    let installed = installed(phone);
    let grid = before.grid_or_least();
    let screen =
        screen_size(phone).ok_or_else(|| early("The phone did not say how big its screen is."))?;
    let first = show_page(phone, &before, 0).map_err(|why| early(&why))?;
    let profile = read_profile(phone, &before.home_app);
    let mut geo = measure(&first, &before, 0, grid, screen, profile);
    let kept = geo.map_or(0, |g| kept_rows(&first, &before, &g, grid));
    let fitted = fit(
        &with_kept_rows(saved, kept, grid),
        grid,
        before.dock,
        &|p| installed.contains(p),
    );
    let mut want = without_empty_pages(&fitted.layout);
    want.items.retain(|i| i.id < KEPT_ID);
    let mut done = Arranged {
        before: before.clone(),
        ..Arranged::default()
    };
    done.left.extend(left_for_user(&fitted));
    let mut skip: BTreeSet<String> = BTreeSet::new();
    // How often each icon was moved: one that keeps coming back is left to the user.
    let mut tries: std::collections::HashMap<String, u32> = std::collections::HashMap::new();
    let mut now = before;
    let limit = 4 * want.items.len() + 20;
    for _ in 0..limit {
        if stop() {
            return Err(Stopped {
                why: "Stopped. The icons moved so far stay where they are.".into(),
                done: Box::new(done),
            });
        }
        let Some(step) = next_move(&now, &want, &skip) else {
            break;
        };
        let moved = tries.entry(step.name().to_string()).or_default();
        *moved += 1;
        if *moved > MOST_TRIES {
            skip.insert(step.name().to_string());
            continue;
        }
        let page = match &step {
            Move::Drag {
                from: Place::Page { page, .. },
                ..
            }
            | Move::Into {
                from: Place::Page { page, .. },
                ..
            } => *page,
            Move::Drag {
                to: Place::Page { page, .. },
                ..
            }
            | Move::Into {
                onto: Place::Page { page, .. },
                ..
            }
            | Move::Rename {
                at: Place::Page { page, .. },
                ..
            } => *page,
            _ => 0,
        };
        let nodes = show_page(phone, &now, page).map_err(|why| Stopped {
            why,
            done: Box::new(take(&mut done)),
        })?;
        if let Some(g) = measure(&nodes, &now, page, grid, screen, profile) {
            geo = Some(g);
        }
        let Some(g) = geo else {
            return Err(Stopped {
                why: "The app could not find the home screen's cells on the screen.".into(),
                done: Box::new(done),
            });
        };
        let (line, said, name) = match &step {
            Move::Drag { name, from, to } => {
                let pages = page_of(*to)
                    .zip(page_of(*from).or(Some(page)))
                    .map_or(0, |(t, f)| t as i32 - f as i32);
                let (Some(a), Some(b)) = (g.centre(*from), g.drop_at(*to)) else {
                    skip.insert(name.clone());
                    continue;
                };
                (
                    drag_line(&g, a, b, pages),
                    format!("Moving {name}…"),
                    name.clone(),
                )
            }
            Move::Into { name, from, onto } => {
                let pages = page_of(*onto)
                    .zip(page_of(*from).or(Some(page)))
                    .map_or(0, |(t, f)| t as i32 - f as i32);
                let (Some(a), Some(b)) = (g.centre(*from), g.drop_at(*onto)) else {
                    skip.insert(name.clone());
                    continue;
                };
                (
                    drag_line(&g, a, b, pages),
                    format!("Putting {name} in its folder…"),
                    name.clone(),
                )
            }
            Move::Rename { at, name } => {
                let Some(c) = g.centre(*at) else {
                    skip.insert(name.clone());
                    continue;
                };
                (
                    rename_line(c, name),
                    format!("Naming the folder {name}…"),
                    name.clone(),
                )
            }
        };
        say(&said);
        // Run to its end even after Stop: a drag cut off with the finger still down would drop
        // the icon wherever the cut left it.
        phone.shell_to_end(&line).map_err(|e| Stopped {
            why: format!("The phone stopped answering ({e})."),
            done: Box::new(take(&mut done)),
        })?;
        let after = match read_home_screen(phone) {
            Ok(Read::Saved(l)) => l,
            _ => {
                return Err(Stopped {
                    why: "The home screen could not be read after a move.".into(),
                    done: Box::new(done),
                });
            }
        };
        if !landed(&step, &after, &want) && tries.get(&name).is_some_and(|t| *t >= MOST_TRIES) {
            // The move did not take three times, as on a cell the home screen keeps for itself:
            // left to the user. A first miss is tried again from where the icon now is, as a
            // drag out of the dock can miss the page turn.
            skip.insert(name);
        }
        now = after;
    }
    done.placed = want
        .items
        .iter()
        .filter(|w| now.items.iter().any(|n| same(w, n) && n.place == w.place))
        .count();
    for w in want
        .items
        .iter()
        .filter(|w| matches!(w.place, Place::Page { .. } | Place::Dock { .. }))
    {
        if !now.items.iter().any(|n| same(w, n) && n.place == w.place) {
            done.left
                .push(format!("{}: still to place by hand.", w.name()));
        }
    }
    let _ = phone.shell("input keyevent KEYCODE_HOME");
    Ok(done)
}

/// True when `after` shows what `step` meant to do.
fn landed(step: &Move, after: &Layout, want: &Layout) -> bool {
    match step {
        Move::Drag { name, to, .. } => after
            .items
            .iter()
            .any(|n| n.place == *to && n.name() == *name),
        Move::Into { name, onto, .. } => after.items.iter().any(|f| {
            f.kind == Kind::Folder
                && f.place == *onto
                && after.in_folder(f.id).iter().any(|i| i.name() == *name)
        }),
        Move::Rename { at, name } => {
            let _ = want;
            after
                .items
                .iter()
                .any(|f| f.place == *at && f.title.trim() == name.as_str())
        }
    }
}

/// How many top rows of the first page the home screen keeps for itself, such as Pixel's "At a
/// glance": a wide view of its own there that is no icon of the layout.
fn kept_rows(nodes: &[Node], now: &Layout, geo: &Geometry, grid: Grid) -> u32 {
    let names: BTreeSet<String> = now.items.iter().map(Item::name).collect();
    let bottom = nodes
        .iter()
        .filter(|n| n.package == now.home_app)
        .filter(|n| n.width() > geo.cell.0 * 3 / 2 && n.height() < geo.cell.1 * 3)
        .filter(|n| {
            n.bounds.1 < geo.origin.1 + geo.cell.1 / 2 && n.bounds.3 > geo.origin.1 + geo.cell.1 / 3
        })
        .filter(|n| !names.contains(&n.desc) && n.short_id() != "workspace")
        .map(|n| n.bounds.3)
        .max();
    bottom.map_or(0, |b| {
        let rows = (b - geo.origin.1 + geo.cell.1 / 3) / geo.cell.1.max(1);
        (rows.max(0) as u32).min(grid.rows.saturating_sub(1))
    })
}

fn take(done: &mut Arranged) -> Arranged {
    std::mem::take(done)
}

fn page_of(p: Place) -> Option<u32> {
    match p {
        Place::Page { page, .. } => Some(page),
        _ => None,
    }
}

/// What the user still does by hand, in words: widgets, icons in folders the guide names, apps
/// not installed.
fn left_for_user(fitted: &Fitted) -> Vec<String> {
    let mut left = Vec::new();
    for w in fitted
        .layout
        .items
        .iter()
        .filter(|i| i.kind == Kind::Widget && i.id < KEPT_ID)
    {
        left.push(format!(
            "{} widget: add it from the phone's widget list.",
            w.name()
        ));
    }
    for (item, why) in &fitted.left_out {
        if let super::fit::LeftOut::NotInstalled = why {
            left.push(format!("{}: not on this phone.", item.name()));
        }
    }
    left
}

/// The id given to the stand-in for the rows the home screen keeps for itself.
const KEPT_ID: u32 = u32::MAX - 1;

/// `saved` with its first page's top `rows` held by a stand-in, so fitting moves what sat there
/// to free cells.
fn with_kept_rows(saved: &Layout, rows: u32, grid: Grid) -> Layout {
    let mut out = saved.clone();
    if rows > 0 && saved.pages() > 0 {
        out.items.insert(
            0,
            Item {
                id: KEPT_ID,
                kind: Kind::Widget,
                place: Place::Page {
                    page: 0,
                    x: 0,
                    y: 0,
                },
                package: None,
                activity: None,
                title: String::new(),
                width: grid.columns,
                height: rows,
                work: false,
            },
        );
    }
    out
}

/// `layout` with pages that hold nothing taken out: the home screen removes an empty page.
fn without_empty_pages(layout: &Layout) -> Layout {
    let used: Vec<u32> = layout
        .items
        .iter()
        .filter_map(Item::page)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let mut out = layout.clone();
    for item in &mut out.items {
        if let Place::Page { page, x, y } = item.place {
            let new = used.iter().position(|p| *p == page).unwrap_or(0) as u32;
            item.place = Place::Page { page: new, x, y };
        }
    }
    out
}

/// The phone's installed packages, as `pm list packages` gives them.
fn installed(phone: &dyn Device) -> BTreeSet<String> {
    phone
        .shell("pm list packages")
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.trim().strip_prefix("package:"))
        .map(String::from)
        .collect()
}

/// The screen's size in pixels, from `wm size` (an override, when set, wins).
fn screen_size(phone: &dyn Device) -> Option<At> {
    let said = phone.shell("wm size").ok()?;
    let line = said
        .lines()
        .find(|l| l.starts_with("Override size"))
        .or_else(|| said.lines().find(|l| l.starts_with("Physical size")))?;
    let (w, h) = line.split(':').nth(1)?.trim().split_once('x')?;
    Some((w.trim().parse().ok()?, h.trim().parse().ok()?))
}

/// Shows the home screen at `page`: Home twice goes to the first page, then a swipe per page.
/// What the screen then shows, or Err when it is not the home screen.
fn show_page(phone: &dyn Device, now: &Layout, page: u32) -> Result<Vec<Node>, String> {
    let screen = screen_size(phone).unwrap_or((1080, 2400));
    let y = screen.1 / 2;
    let mut line = vec![
        "input keyevent KEYCODE_HOME".to_string(),
        "sleep 0.6".into(),
        "input keyevent KEYCODE_HOME".into(),
        "sleep 0.8".into(),
    ];
    for _ in 0..page {
        line.push(format!(
            "input swipe {} {y} {} {y} 300",
            screen.0 * 85 / 100,
            screen.0 * 15 / 100
        ));
        line.push("sleep 0.7".into());
    }
    line.push("uiautomator dump /sdcard/.pb-home.xml >/dev/null 2>&1".into());
    line.push("cat /sdcard/.pb-home.xml".into());
    line.push("rm -f /sdcard/.pb-home.xml".into());
    let said = phone
        .shell(&line.join("; "))
        .map_err(|e| format!("The phone stopped answering ({e})."))?;
    let mut nodes = parse_view(&said);
    if nodes.is_empty() {
        // uiautomator gives up while the screen is still moving: once more, after a rest.
        let again = phone
            .shell("sleep 1; uiautomator dump /sdcard/.pb-home.xml >/dev/null 2>&1; cat /sdcard/.pb-home.xml; rm -f /sdcard/.pb-home.xml")
            .map_err(|e| format!("The phone stopped answering ({e})."))?;
        nodes = parse_view(&again);
    }
    if !home_is_showing(&nodes, &now.home_app) {
        return Err("Something other than the home screen is showing on the phone, so the app stopped. Unlock the phone and leave it on the home screen, then start again.".into());
    }
    if let Some((shown, _)) = shown_page(&nodes, &now.home_app)
        && shown != page
    {
        return Err(format!(
            "The phone shows page {} instead of page {}, so the app stopped.",
            shown + 1,
            page + 1
        ));
    }
    Ok(nodes)
}

/// Opens the folder at `c`, types `name` as its name and closes it.
fn rename_line(c: At, name: &str) -> String {
    let typed = sh_quote(&name.replace(' ', "%s"));
    [
        format!("input tap {} {}", c.0, c.1),
        "sleep 1".into(),
        "uiautomator dump /sdcard/.pb-home.xml >/dev/null 2>&1".into(),
        // The folder's name field, found by its id; tapped to edit.
        "b=$(grep -o 'resource-id=\"[^\"]*:id/folder_name\"[^>]*bounds=\"[^\"]*\"' /sdcard/.pb-home.xml | grep -o 'bounds=\"[^\"]*\"' | tr -dc '0-9,[]' | tr '[],' '   ')".into(),
        "rm -f /sdcard/.pb-home.xml".into(),
        "set -- $b".into(),
        "[ $# -eq 4 ] && input tap $(( ($1 + $3) / 2 )) $(( ($2 + $4) / 2 ))".into(),
        "sleep 0.6".into(),
        "input keyevent KEYCODE_MOVE_END".into(),
        format!("input keyevent {}", vec!["67"; 40].join(" ")),
        format!("input text {typed}"),
        "input keyevent KEYCODE_ENTER".into(),
        "sleep 0.5".into(),
        "input keyevent KEYCODE_BACK".into(),
        "sleep 0.6".into(),
    ]
    .join("; ")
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
            activity: None,
            title: title.into(),
            width: 1,
            height: 1,
            work: false,
        }
    }

    fn folder(id: u32, title: &str, place: Place) -> Item {
        Item {
            kind: Kind::Folder,
            package: None,
            ..app(id, title, place)
        }
    }

    fn layout(items: Vec<Item>) -> Layout {
        Layout {
            home_app: "com.android.launcher3".into(),
            grid: Some(Grid {
                columns: 4,
                rows: 5,
            }),
            dock: Some(4),
            items,
            own_backups: Vec::new(),
        }
    }

    /// Plays the moves on `now` as a Launcher3 home screen would, and gives back the end.
    fn play(mut now: Layout, want: &Layout) -> (Layout, usize) {
        let mut moves = 0;
        let skip = BTreeSet::new();
        while let Some(m) = next_move(&now, want, &skip) {
            moves += 1;
            assert!(moves < 200, "no end: {m:?}");
            now = apply(now, &m);
        }
        (now, moves)
    }

    fn apply(mut now: Layout, m: &Move) -> Layout {
        let next_id = now.items.iter().map(|i| i.id).max().unwrap_or(0) + 1;
        match m {
            Move::Drag { from, to, .. } => {
                let i = now.items.iter().position(|i| i.place == *from).unwrap();
                now.items[i].place = *to;
            }
            Move::Into { from, onto, .. } => {
                let i = now.items.iter().position(|i| i.place == *from).unwrap();
                let target = now.items.iter().position(|i| i.place == *onto).unwrap();
                if now.items[target].kind == Kind::Folder {
                    let id = now.items[target].id;
                    let rank = now.in_folder(id).len() as u32;
                    now.items[i].place = Place::Folder { folder: id, rank };
                } else {
                    // Dropped on an icon: a new folder takes the icon's cell, both go in it.
                    let made = folder(next_id, "", *onto);
                    now.items[target].place = Place::Folder {
                        folder: next_id,
                        rank: 0,
                    };
                    now.items[i].place = Place::Folder {
                        folder: next_id,
                        rank: 1,
                    };
                    now.items.push(made);
                }
            }
            Move::Rename { at, name } => {
                let i = now.items.iter().position(|i| i.place == *at).unwrap();
                now.items[i].title = name.clone();
            }
        }
        now
    }

    #[test]
    fn icons_in_the_way_go_to_the_end_and_each_lands_where_it_was() {
        let want = layout(vec![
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
                "Chat",
                Place::Page {
                    page: 0,
                    x: 1,
                    y: 0,
                },
            ),
            app(3, "Phone", Place::Dock { slot: 0 }),
        ]);
        let now = layout(vec![
            app(
                10,
                "Chat",
                Place::Page {
                    page: 0,
                    x: 0,
                    y: 0,
                },
            ),
            app(
                11,
                "Clock",
                Place::Page {
                    page: 0,
                    x: 1,
                    y: 0,
                },
            ),
            app(
                12,
                "Maps",
                Place::Page {
                    page: 1,
                    x: 2,
                    y: 2,
                },
            ),
            app(
                13,
                "Phone",
                Place::Page {
                    page: 1,
                    x: 0,
                    y: 0,
                },
            ),
        ]);

        let (end, _) = play(now, &want);

        for w in &want.items {
            assert!(
                end.items.iter().any(|n| same(w, n) && n.place == w.place),
                "{w:?} not placed in {end:?}"
            );
        }
        // Clock was in the way, and is kept, not removed.
        assert!(end.items.iter().any(|n| n.title == "Clock"));
    }

    #[test]
    fn a_folder_is_made_from_its_icons_and_named() {
        let want = layout(vec![
            folder(
                5,
                "Social",
                Place::Page {
                    page: 0,
                    x: 2,
                    y: 1,
                },
            ),
            app(6, "Chat", Place::Folder { folder: 5, rank: 0 }),
            app(7, "Photos", Place::Folder { folder: 5, rank: 1 }),
        ]);
        let now = layout(vec![
            app(
                10,
                "Photos",
                Place::Page {
                    page: 0,
                    x: 0,
                    y: 0,
                },
            ),
            app(
                11,
                "Chat",
                Place::Page {
                    page: 0,
                    x: 1,
                    y: 0,
                },
            ),
        ]);

        let (end, moves) = play(now, &want);

        let made = end.items.iter().find(|i| i.kind == Kind::Folder).unwrap();
        assert_eq!(made.title, "Social");
        assert_eq!(
            made.place,
            Place::Page {
                page: 0,
                x: 2,
                y: 1
            }
        );
        assert_eq!(end.in_folder(made.id).len(), 2);
        assert_eq!(moves, 3);
    }

    /// `count` apps at distinct cells chosen by `cells` (indexes into 3 pages of 4 by 5).
    fn spread(count: usize, cells: &[usize], ids: u32) -> Vec<Item> {
        let mut used = BTreeSet::new();
        let mut items = Vec::new();
        for (n, &c) in cells.iter().enumerate().take(count) {
            let mut c = c % 60;
            while !used.insert(c) {
                c = (c + 1) % 60;
            }
            let (page, rest) = (c as u32 / 20, c as u32 % 20);
            items.push(app(
                ids + n as u32,
                &format!("App{n}"),
                Place::Page {
                    page,
                    x: rest % 4,
                    y: rest / 4,
                },
            ));
        }
        items
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(500))]

        /// Whatever the two home screens, the moves end, every app lands where it was saved,
        /// and nothing on the phone is lost on the way.
        #[test]
        fn every_app_lands_and_none_is_lost(
            count in 1usize..14,
            want_cells in proptest::collection::vec(0usize..60, 14),
            now_cells in proptest::collection::vec(0usize..60, 14),
            extra in 0usize..6,
        ) {
            let want = without_empty_pages(&layout(spread(count, &want_cells, 1)));
            let mut now_items = spread(count, &now_cells, 100);
            // Apps of the new phone's own, not in the saved home screen.
            for (n, item) in spread(count + extra, &now_cells.iter().rev().copied().collect::<Vec<_>>(), 200).into_iter().skip(count).enumerate() {
                if !now_items.iter().any(|i| i.place == item.place) {
                    now_items.push(Item { title: format!("Own{n}"), package: Some(format!("com.own.a{n}")), ..item });
                }
            }
            let now = without_empty_pages(&layout(now_items));
            let before = now.items.len();

            let (end, _) = play(now, &want);

            for w in &want.items {
                proptest::prop_assert!(end.items.iter().any(|n| same(w, n) && n.place == w.place), "{w:?} not placed");
            }
            proptest::prop_assert_eq!(end.items.len(), before);
        }
    }

    #[test]
    fn what_is_already_in_place_is_not_touched() {
        let want = layout(vec![app(
            1,
            "Maps",
            Place::Page {
                page: 0,
                x: 0,
                y: 0,
            },
        )]);
        let now = layout(vec![app(
            9,
            "Maps",
            Place::Page {
                page: 0,
                x: 0,
                y: 0,
            },
        )]);

        assert_eq!(next_move(&now, &want, &BTreeSet::new()), None);
    }

    #[test]
    fn an_app_not_on_the_home_screen_is_left_alone() {
        let want = layout(vec![app(
            1,
            "Maps",
            Place::Page {
                page: 0,
                x: 0,
                y: 0,
            },
        )]);
        let now = layout(vec![app(9, "Maps", Place::Folder { folder: 3, rank: 0 })]);

        assert_eq!(next_move(&now, &want, &BTreeSet::new()), None);
    }

    #[test]
    fn a_widget_in_the_way_is_never_moved() {
        let mut clock = app(
            9,
            "Clock",
            Place::Page {
                page: 0,
                x: 0,
                y: 0,
            },
        );
        clock.kind = Kind::Widget;
        clock.width = 4;
        clock.height = 2;
        let want = layout(vec![app(
            1,
            "Maps",
            Place::Page {
                page: 0,
                x: 1,
                y: 1,
            },
        )]);
        let now = layout(vec![
            clock,
            app(
                2,
                "Maps",
                Place::Page {
                    page: 1,
                    x: 0,
                    y: 0,
                },
            ),
        ]);

        assert_eq!(next_move(&now, &want, &BTreeSet::new()), None);
    }

    #[test]
    fn cells_are_measured_from_the_icons_the_screen_shows() {
        let nodes = parse_view(super::super::screen::tests::HOME);
        let now = layout(vec![
            app(
                1,
                "Maps",
                Place::Page {
                    page: 0,
                    x: 1,
                    y: 4,
                },
            ),
            app(2, "Phone", Place::Dock { slot: 0 }),
        ]);

        let g = measure(&nodes, &now, 0, now.grid.unwrap(), (1080, 2400), None).unwrap();

        assert_eq!(g.cell, (270, 315));
        assert_eq!(g.origin, (0, 133));
        assert_eq!(
            g.centre(Place::Page {
                page: 0,
                x: 3,
                y: 0
            }),
            Some((945, 290))
        );
        assert_eq!(g.centre(Place::Dock { slot: 2 }), Some((539, 2149)));
    }

    #[test]
    fn a_drag_presses_long_then_rests_over_its_target() {
        let g = Geometry {
            origin: (0, 100),
            cell: (270, 300),
            dock: None,
            screen: (1080, 2400),
            profile: None,
        };

        let line = drag_line(&g, (135, 250), (405, 550), 0);

        assert!(
            line.starts_with("input motionevent DOWN 135 250; sleep 0.9"),
            "{line}"
        );
        assert!(
            line.ends_with("input motionevent UP 405 550; sleep 0.8"),
            "{line}"
        );
        assert!(!line.contains(PAGE_TURN_REST), "{line}");
    }

    #[test]
    fn a_held_icon_lets_go_over_the_shrunk_page_but_the_dock_stays() {
        let g = Geometry {
            origin: (15, 24),
            cell: (58, 74),
            dock: Some((18, 58, 482)),
            screen: (320, 640),
            profile: super::super::profile::parse_profile(
                "mInsets.left: 0px\nmInsets.top: 24px\nworkspacePadding.left: 8px\nworkspacePadding.top: 0px\ncellLayoutPaddingPx.left: 7px\ncellLayoutPaddingPx.top: 0px\ngetCellSize().x: 58px\ngetCellSize().y: 74px\ngetCellLayoutSpringLoadShrunkTop(): 120px\ngetWorkspaceSpringLoadScale(): 0.8px",
            ),
        };
        let cell = Place::Page {
            page: 0,
            x: 0,
            y: 1,
        };

        assert_eq!(g.centre(cell), Some((44, 135)));
        assert_eq!(g.drop_at(cell), Some((68, 208)));
        assert_eq!(g.drop_at(Place::Dock { slot: 0 }), Some((47, 482)));
    }

    #[test]
    fn a_drag_to_another_page_waits_at_the_edge_once_per_page() {
        let g = Geometry {
            origin: (0, 100),
            cell: (270, 300),
            dock: None,
            screen: (1080, 2400),
            profile: None,
        };

        let line = drag_line(&g, (135, 250), (405, 550), 2);

        assert_eq!(line.matches(PAGE_TURN_REST).count(), 2);
        // At the right edge halfway down, where the pages turn and the dock is not.
        assert!(line.contains("MOVE 1044 1200"), "{line}");
    }

    #[test]
    fn a_wide_view_across_the_top_rows_keeps_them_from_the_layout() {
        let g = Geometry {
            origin: (0, 133),
            cell: (270, 315),
            dock: None,
            screen: (1080, 2400),
            profile: None,
        };
        let now = layout(vec![]);
        let glance = |bottom: i32| Node {
            id: "com.android.launcher3:id/search_container_workspace".into(),
            class: "android.widget.FrameLayout".into(),
            package: "com.android.launcher3".into(),
            desc: "At a glance".into(),
            text: String::new(),
            bounds: (30, 140, 1050, bottom),
        };

        assert_eq!(kept_rows(&[glance(440)], &now, &g, now.grid.unwrap()), 1);
        assert_eq!(kept_rows(&[glance(760)], &now, &g, now.grid.unwrap()), 2);
        assert_eq!(kept_rows(&[], &now, &g, now.grid.unwrap()), 0);
    }

    #[test]
    fn what_sat_in_kept_rows_moves_to_a_free_cell() {
        let saved = layout(vec![app(
            1,
            "Maps",
            Place::Page {
                page: 0,
                x: 2,
                y: 0,
            },
        )]);

        let f = fit(
            &with_kept_rows(&saved, 1, saved.grid.unwrap()),
            saved.grid.unwrap(),
            None,
            &|_| true,
        );

        let maps = f.layout.items.iter().find(|i| i.id == 1).unwrap();
        assert_eq!(
            maps.place,
            Place::Page {
                page: 0,
                x: 0,
                y: 1
            }
        );
    }

    /// Against an emulator or a phone you can rearrange: it moves icons on the home screen and
    /// puts them back.
    mod on_phone {
        use super::*;
        use crate::phone::AdbDevice;

        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn icons_are_moved_into_a_folder_on_another_page_and_put_back() {
            let serial = std::env::var("PB_E2E_SERIAL").expect("PB_E2E_SERIAL");
            let phone = AdbDevice::new(serial.as_str());
            let sdk: u32 = phone
                .shell("getprop ro.build.version.sdk")
                .unwrap_or_default()
                .trim()
                .parse()
                .unwrap_or(0);
            let before = match read_home_screen(&phone) {
                Ok(Read::Saved(l)) => l,
                // Android 9 and older do not share the layout: nothing to arrange by.
                other if sdk < 29 => return eprintln!("not arranged on SDK {sdk}: {other:?}"),
                other => panic!("{other:?}"),
            };
            let apps: Vec<Item> = before
                .items
                .iter()
                .filter(|i| {
                    i.kind == Kind::App
                        && matches!(i.place, Place::Page { .. } | Place::Dock { .. })
                })
                .take(3)
                .cloned()
                .collect();
            assert!(apps.len() == 3, "too few apps to move on {before:?}");
            // A page after the last one, so the drag crosses pages. A home screen with icons
            // only in its dock still has its first page, with the search bar on it.
            let page = before.pages().max(1);
            let mut want = before.clone();
            for item in &mut want.items {
                if item.id == apps[0].id {
                    item.place = Place::Page { page, x: 0, y: 1 };
                }
                if item.id == apps[1].id || item.id == apps[2].id {
                    let rank = u32::from(item.id == apps[2].id);
                    item.place = Place::Folder {
                        folder: KEPT_ID - 1,
                        rank,
                    };
                }
            }
            want.items.push(Item {
                id: KEPT_ID - 1,
                kind: Kind::Folder,
                place: Place::Page { page, x: 1, y: 1 },
                package: None,
                activity: None,
                title: "Test".into(),
                width: 1,
                height: 1,
                work: false,
            });
            let said = std::sync::Mutex::new(Vec::new());
            // A picture of the screen and its view before each move, which the phone tests
            // keep when this test fails.
            let shots = std::sync::atomic::AtomicUsize::new(0);
            let shoot = |tag: &str| {
                let n = shots.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let tag: String = tag.chars().filter(char::is_ascii_alphanumeric).collect();
                let _ = phone.shell(&format!(
                    "mkdir -p /sdcard/pb-shots; screencap -p /sdcard/pb-shots/{n:02}-{tag}.png; uiautomator dump /sdcard/pb-shots/{n:02}-{tag}.xml >/dev/null 2>&1"
                ));
            };
            let say = |s: &str| {
                said.lock().unwrap().push(s.to_string());
                shoot(s);
            };
            if let Ok(nodes) = show_page(&phone, &before, 0) {
                let grid = before.grid_or_least();
                let screen = screen_size(&phone).unwrap_or((1080, 2400));
                let profile = read_profile(&phone, &before.home_app);
                let geo = measure(&nodes, &before, 0, grid, screen, profile);
                eprintln!("measured: {geo:?}");
                // The screen while an icon is held up mid-drag, when the pages shrink.
                if let Some(first) = nodes.iter().find(|n| n.desc == apps[0].name()) {
                    let (x, y) = first.centre();
                    let _ = phone.shell(&format!(
                        "input motionevent DOWN {x} {y}; sleep 0.9; input motionevent MOVE {} {}; sleep 0.3; input motionevent MOVE {} {}; sleep 1",
                        x + 6,
                        y + 6,
                        screen.0 / 2,
                        screen.1 / 2
                    ));
                    shoot("held");
                    let _ = phone.shell(&format!(
                        "input motionevent MOVE {x} {y}; sleep 0.5; input motionevent UP {x} {y}; sleep 0.8"
                    ));
                }
            }

            let done = arrange(&phone, &want, &say, &|| false)
                .unwrap_or_else(|e| panic!("{e:?}\n{:?}", said.lock().unwrap()));

            shoot("arranged");
            let Ok(Read::Saved(now)) = read_home_screen(&phone) else {
                panic!("not read after arranging");
            };
            let moved = now.items.iter().find(|n| same(&apps[0], n)).unwrap();
            assert!(
                moved.page() == Some(page),
                "{moved:?} in {now:?}\n{:?}",
                said.lock().unwrap()
            );
            let folder = now
                .items
                .iter()
                .find(|n| n.kind == Kind::Folder && n.title == "Test");
            let folder = folder
                .unwrap_or_else(|| panic!("no folder in {now:?}\n{:?}", said.lock().unwrap()));
            assert_eq!(now.in_folder(folder.id).len(), 2, "{now:?}");
            assert_eq!(done.before, before);

            // Put back as it was, as the "Put it back as it was" button does.
            arrange(&phone, &done.before, &|_| {}, &|| false).unwrap();
            let Ok(Read::Saved(back)) = read_home_screen(&phone) else {
                panic!("not read after putting back");
            };
            let first = back.items.iter().find(|n| same(&apps[0], n)).unwrap();
            assert_eq!(first.place, apps[0].place, "{back:?}");
        }
    }

    #[test]
    fn a_folder_name_with_marks_a_shell_reads_is_not_typed() {
        assert!(typable("Work & Play"));
        assert!(!typable("Ünïcode"));
        assert!(!typable("a$(reboot)"));
    }

    #[test]
    fn empty_pages_are_closed_up_as_the_home_screen_does() {
        let l = layout(vec![app(
            1,
            "A",
            Place::Page {
                page: 2,
                x: 0,
                y: 0,
            },
        )]);

        assert_eq!(without_empty_pages(&l).items[0].page(), Some(0));
    }
}
