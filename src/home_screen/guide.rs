//! The step-by-step guide for putting a home screen back by hand: page by page, where each icon
//! goes, in words a person can follow, and which steps the phone already shows done.

use super::fit::{Fitted, LeftOut};
use super::layout::{Item, Kind, Layout, Place};

/// One line of the guide.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    /// The heading it falls under, such as "Page 1" or "Dock".
    pub group: String,
    pub text: String,
    /// True once the phone shows it done; None when it cannot be checked (a widget, a note).
    pub done: Option<bool>,
}

/// The guide for `fitted`, each step checked against `now`, the phone's home screen as it is,
/// when it could be read.
pub fn guide(fitted: &Fitted, now: Option<&Layout>) -> Vec<Step> {
    let layout = &fitted.layout;
    let mut steps = Vec::new();
    let check = |item: &Item| now.map(|n| is_in_place(layout, item, n));
    for page in 0..layout.pages() {
        let group = format!("Page {}", page + 1);
        for item in layout.on_page(page) {
            let Place::Page { x, y, .. } = item.place else {
                continue;
            };
            let at = format!("row {}, column {}", y + 1, x + 1);
            let (text, done) = match item.kind {
                Kind::Widget => (
                    format!(
                        "{} widget, {} wide and {} tall: {at}. Add it from the phone's widget list.",
                        item.name(),
                        item.width,
                        item.height
                    ),
                    None,
                ),
                Kind::Folder | Kind::AppPair => {
                    let inside: Vec<String> =
                        layout.in_folder(item.id).iter().map(|i| i.name()).collect();
                    let what = if item.kind == Kind::Folder {
                        "Folder"
                    } else {
                        "App pair"
                    };
                    let holds = if inside.is_empty() {
                        String::new()
                    } else {
                        format!(", holding {}", list(&inside))
                    };
                    (
                        format!("{what} \"{}\": {at}{holds}.", item.name()),
                        check(item),
                    )
                }
                Kind::App | Kind::Shortcut => (format!("{}: {at}.", item.name()), check(item)),
            };
            steps.push(Step {
                group: group.clone(),
                text,
                done,
            });
        }
    }
    let dock = layout.in_dock();
    if !dock.is_empty() {
        for item in dock {
            let Place::Dock { slot } = item.place else {
                continue;
            };
            steps.push(Step {
                group: "Dock".into(),
                text: format!("{}: place {} from the left.", item.name(), slot + 1),
                done: check(item),
            });
        }
    }
    let unnamed: Vec<String> = layout.in_some_folder().iter().map(|i| i.name()).collect();
    if !unnamed.is_empty() {
        steps.push(Step {
            group: "In folders".into(),
            text: format!(
                "These were in folders, but the old home screen did not say which: {}.",
                list(&unnamed)
            ),
            done: None,
        });
    }
    let named = |why: LeftOut| -> Vec<String> {
        fitted
            .left_out
            .iter()
            .filter(|(_, w)| *w == why)
            .map(|(i, _)| i.name())
            .collect()
    };
    let missing = named(LeftOut::NotInstalled);
    if !missing.is_empty() {
        steps.push(Step {
            group: "Not on this phone".into(),
            text: format!(
                "Install these first, then they go where the guide said: {}.",
                list(&missing)
            ),
            done: None,
        });
    }
    let work = named(LeftOut::Work);
    if !work.is_empty() {
        steps.push(Step {
            group: "Work apps".into(),
            text: format!(
                "Your work profile's apps are left as they are: {}.",
                list(&work)
            ),
            done: None,
        });
    }
    if !fitted.moved.is_empty() {
        steps.push(Step {
            group: "Moved".into(),
            text: format!(
                "This phone's home screen is smaller, so these have new places: {}.",
                list(&fitted.moved)
            ),
            done: None,
        });
    }
    steps
}

/// How many checkable steps are done, of how many.
pub fn progress(steps: &[Step]) -> (usize, usize) {
    let checkable = steps.iter().filter(|s| s.done.is_some()).count();
    let done = steps.iter().filter(|s| s.done == Some(true)).count();
    (done, checkable)
}

/// True when `now` shows `item` where `wanted` puts it: the same app (or a folder of the same
/// name) on the same page and cell, or in the same dock place.
fn is_in_place(wanted: &Layout, item: &Item, now: &Layout) -> bool {
    let same_thing = |other: &Item| match item.kind {
        Kind::Folder | Kind::AppPair => {
            other.kind == item.kind
                && other.title.trim() == item.title.trim()
                && wanted.in_folder(item.id).iter().all(|inside| {
                    now.in_folder(other.id)
                        .iter()
                        .any(|o| o.package == inside.package)
                })
        }
        _ => {
            other.kind == item.kind
                && other.package == item.package
                && (item.kind == Kind::App || other.title == item.title)
        }
    };
    now.items
        .iter()
        .any(|other| same_thing(other) && other.place == item.place)
}

/// "a", "a and b", "a, b and c".
fn list(names: &[String]) -> String {
    match names.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        Some((last, _)) => last.clone(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::super::fit::fit;
    use super::super::layout::Grid;
    use super::*;

    fn item(id: u32, kind: Kind, title: &str, place: Place) -> Item {
        Item {
            id,
            kind,
            place,
            package: (kind != Kind::Folder)
                .then(|| format!("com.example.{}", title.to_lowercase())),
            activity: None,
            title: title.into(),
            width: if kind == Kind::Widget { 4 } else { 1 },
            height: if kind == Kind::Widget { 2 } else { 1 },
            work: false,
        }
    }

    fn saved() -> Layout {
        Layout {
            home_app: "com.android.launcher3".into(),
            grid: Some(Grid {
                columns: 4,
                rows: 5,
            }),
            dock: Some(4),
            items: vec![
                item(
                    1,
                    Kind::Widget,
                    "Clock",
                    Place::Page {
                        page: 0,
                        x: 0,
                        y: 0,
                    },
                ),
                item(
                    2,
                    Kind::App,
                    "Maps",
                    Place::Page {
                        page: 0,
                        x: 1,
                        y: 3,
                    },
                ),
                item(
                    3,
                    Kind::Folder,
                    "Social",
                    Place::Page {
                        page: 1,
                        x: 0,
                        y: 0,
                    },
                ),
                item(4, Kind::App, "Chat", Place::Folder { folder: 3, rank: 0 }),
                item(5, Kind::App, "Phone", Place::Dock { slot: 0 }),
                item(
                    6,
                    Kind::App,
                    "Bank",
                    Place::Page {
                        page: 1,
                        x: 2,
                        y: 2,
                    },
                ),
            ],
            own_backups: Vec::new(),
        }
    }

    fn fitted() -> Fitted {
        let s = saved();
        fit(&s, s.grid.unwrap(), Some(4), &|p| p != "com.example.bank")
    }

    #[test]
    fn the_guide_says_each_place_from_one_and_names_what_a_folder_holds() {
        let texts: Vec<String> = guide(&fitted(), None).into_iter().map(|s| s.text).collect();

        assert!(
            texts.contains(&"Maps: row 4, column 2.".to_string()),
            "{texts:?}"
        );
        assert!(texts.contains(&"Folder \"Social\": row 1, column 1, holding Chat.".to_string()));
        assert!(texts.contains(&"Phone: place 1 from the left.".to_string()));
        assert!(texts.contains(&"Clock widget, 4 wide and 2 tall: row 1, column 1. Add it from the phone's widget list.".to_string()));
    }

    #[test]
    fn a_missing_app_is_named_to_install_first() {
        let steps = guide(&fitted(), None);

        let last = steps.last().unwrap();
        assert_eq!(last.group, "Not on this phone");
        assert!(last.text.ends_with(": Bank."), "{}", last.text);
    }

    #[test]
    fn steps_the_phone_already_shows_are_ticked() {
        let f = fitted();
        let mut now = f.layout.clone();
        now.items.retain(|i| i.title != "Maps");

        let steps = guide(&f, Some(&now));

        assert_eq!(progress(&steps), (2, 3));
        let maps = steps.iter().find(|s| s.text.starts_with("Maps")).unwrap();
        assert_eq!(maps.done, Some(false));
    }

    #[test]
    fn a_folder_counts_as_done_only_with_its_icons_in_it() {
        let f = fitted();
        let mut now = f.layout.clone();
        now.items.retain(|i| i.title != "Chat");

        let steps = guide(&f, Some(&now));

        let folder = steps.iter().find(|s| s.text.starts_with("Folder")).unwrap();
        assert_eq!(folder.done, Some(false));
    }

    #[test]
    fn without_the_phone_read_nothing_is_ticked() {
        let steps = guide(&fitted(), None);

        assert_eq!(progress(&steps), (0, 0));
    }

    #[test]
    fn lists_read_as_a_person_writes_them() {
        let names = |n: &[&str]| n.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();

        assert_eq!(list(&names(&["a"])), "a");
        assert_eq!(list(&names(&["a", "b"])), "a and b");
        assert_eq!(list(&names(&["a", "b", "c"])), "a, b and c");
    }
}
