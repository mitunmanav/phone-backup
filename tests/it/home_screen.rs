//! The home screen on a phone backed up and restored: its layout is saved beside the backup
//! when the home screen app shares it, and put back by the guide or by arranging.

use crate::common::{FakeHome, FakePhone, folder};
use phone_backup::backup::{Pick, adb_backup};
use phone_backup::home_screen::{Grid, Item, Kind, Layout, Place, saved};

fn quiet(_: phone_backup::job::Msg) {}

/// What the home screen goes with: apps, and the call history for personal data.
fn pick() -> Pick {
    Pick {
        files: false,
        personal: [false, true, false, false],
        ..Pick::default()
    }
}

fn icon(id: u32, kind: Kind, title: &str, place: Place) -> Item {
    let package = (!kind.holds_icons()).then(|| format!("com.example.{}", title.to_lowercase()));
    Item {
        id,
        kind,
        place,
        activity: package.as_ref().map(|p| format!("{p}.Main")),
        package,
        title: title.into(),
        width: if kind == Kind::Widget { 4 } else { 1 },
        height: if kind == Kind::Widget { 2 } else { 1 },
        work: false,
    }
}

/// A Pixel home screen: a clock widget and two apps on page 1, a folder on page 2, two apps in
/// the dock.
pub fn pixel_home() -> Layout {
    Layout {
        home_app: "com.google.android.apps.nexuslauncher".into(),
        grid: Some(Grid {
            columns: 4,
            rows: 5,
        }),
        dock: Some(5),
        items: vec![
            icon(
                1,
                Kind::Widget,
                "Clock",
                Place::Page {
                    page: 0,
                    x: 0,
                    y: 0,
                },
            ),
            icon(
                2,
                Kind::App,
                "Maps",
                Place::Page {
                    page: 0,
                    x: 1,
                    y: 3,
                },
            ),
            icon(
                3,
                Kind::App,
                "Camera",
                Place::Page {
                    page: 0,
                    x: 3,
                    y: 4,
                },
            ),
            icon(
                4,
                Kind::Folder,
                "Social",
                Place::Page {
                    page: 1,
                    x: 0,
                    y: 0,
                },
            ),
            icon(5, Kind::App, "Chat", Place::Folder { folder: 4, rank: 0 }),
            icon(6, Kind::App, "Photos", Place::Folder { folder: 4, rank: 1 }),
            icon(7, Kind::App, "Phone", Place::Dock { slot: 0 }),
            icon(8, Kind::App, "Messages", Place::Dock { slot: 1 }),
        ],
    }
}

#[test]
fn a_backup_saves_where_every_app_folder_and_widget_sat() {
    let phone = FakePhone::new();
    phone.home_screen(FakeHome::launcher3(pixel_home()));
    let dest = folder();

    let s = adb_backup(&phone, "Pixel", dest.path(), pick(), &quiet).unwrap();

    assert_eq!(saved(&s.root), Some(pixel_home()));
    assert!(
        s.notes.contains(
            &"Home screen layout saved: 2 pages, 6 icons, 1 folder and 1 widget.".to_string()
        ),
        "{:?}",
        s.notes
    );
}

#[test]
fn a_home_screen_app_that_keeps_its_layout_is_named_and_nothing_is_saved() {
    let phone = FakePhone::new();
    let mut home = FakeHome::launcher3(pixel_home());
    home.package = "com.sec.android.app.launcher".into();
    home.shares = false;
    phone.home_screen(home);
    let dest = folder();

    let s = adb_backup(&phone, "Galaxy", dest.path(), pick(), &quiet).unwrap();

    assert_eq!(saved(&s.root), None);
    assert!(
        s.notes.contains(
            &"The home screen layout was not saved: One UI Home does not share it.".to_string()
        ),
        "{:?}",
        s.notes
    );
}

#[test]
fn a_backup_of_files_alone_leaves_the_home_screen_out() {
    let phone = FakePhone::new();
    phone.home_screen(FakeHome::launcher3(pixel_home()));
    let dest = folder();

    let s = adb_backup(
        &phone,
        "Pixel",
        dest.path(),
        crate::common::files_only(),
        &quiet,
    )
    .unwrap();

    assert_eq!(saved(&s.root), None);
    assert!(!phone.shell_lines().iter().any(|l| l.contains("__pb_home")));
}
