//! The home screen on a phone backed up and restored: its layout is saved beside the backup
//! when the home screen app shares it, and put back by the guide or by arranging.

use crate::common::{FakeHome, FakePhone, folder};
use phone_backup::backup::{Pick, adb_backup};
use phone_backup::home_screen::{Grid, Item, Kind, Layout, PHONE_FOLDER, Place, saved};
use phone_backup::restore::restore_version;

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
        own_backups: Vec::new(),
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

#[test]
fn a_restore_puts_one_picture_per_page_on_the_phone_and_says_where() {
    let old = FakePhone::new();
    old.home_screen(FakeHome::launcher3(pixel_home()));
    let dest = folder();
    let root = adb_backup(&old, "Pixel", dest.path(), pick(), &quiet)
        .unwrap()
        .root;
    let new = FakePhone::new();

    let (said, _) =
        restore_version(&new, "Pixel", &root, pick(), None, None, false, &quiet).unwrap();

    let pushed: Vec<String> = new
        .pushed()
        .into_iter()
        .filter(|p| p.starts_with(PHONE_FOLDER))
        .collect();
    assert_eq!(
        pushed,
        [
            format!("{PHONE_FOLDER}/home-screen-page-1.png"),
            format!("{PHONE_FOLDER}/home-screen-page-2.png")
        ]
    );
    assert!(
        said.contains("Pictures of the old home screen (2 pages, 6 icons, 1 folder and 1 widget) are on the phone in Pictures > Phone Backup > Home screen, 2 pages."),
        "{said}"
    );
}

#[test]
fn a_restore_check_puts_nothing_on_the_phone() {
    let old = FakePhone::new();
    old.home_screen(FakeHome::launcher3(pixel_home()));
    let dest = folder();
    let root = adb_backup(&old, "Pixel", dest.path(), pick(), &quiet)
        .unwrap()
        .root;
    let new = FakePhone::new();

    let (said, _) =
        restore_version(&new, "Pixel", &root, pick(), None, None, true, &quiet).unwrap();

    assert!(new.pushed().iter().all(|p| !p.starts_with(PHONE_FOLDER)));
    assert!(
        said.contains("The old home screen (2 pages, 6 icons, 1 folder and 1 widget) goes on the phone as pictures, one per page."),
        "{said}"
    );
}

#[test]
fn nova_launchers_own_backup_is_noted_and_named_after_a_restore() {
    let old = FakePhone::new();
    let mut home = FakeHome::launcher3(pixel_home());
    home.package = "com.teslacoilsw.launcher".into();
    home.shares = false;
    old.home_screen(home);
    old.put("/sdcard/Download/2026-12-20.novabackup", "nova layout");
    let dest = folder();
    let both = Pick {
        files: true,
        ..pick()
    };

    let s = adb_backup(&old, "Pixel", dest.path(), both.clone(), &quiet).unwrap();

    assert!(
        s.notes.contains(
            &"Nova Launcher's own home screen backup (/sdcard/Download/2026-12-20.novabackup) is saved with the phone's files."
                .to_string()
        ),
        "{:?}",
        s.notes
    );
    let new = FakePhone::new();
    let (said, _) =
        restore_version(&new, "Pixel", &s.root, both, None, None, false, &quiet).unwrap();
    assert!(
        said.contains("Nova Launcher keeps its own home screen backup, put back at /sdcard/Download/2026-12-20.novabackup when the phone's files are restored. To bring the layout back, open Nova Settings, Backup & import, Restore or manage backups, and pick it."),
        "{said}"
    );
    assert!(new.pushed().iter().any(|p| p.ends_with(".novabackup")));
}
