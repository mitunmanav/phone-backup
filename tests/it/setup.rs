//! Phone setup: the safe settings, dark mode, sounds, default apps, Wi-Fi names and each app's
//! details and permissions are saved beside a backup, and put back or listed after a restore.

use crate::common::{FakePhone, folder};
use phone_backup::backup::{Pick, adb_backup};
use phone_backup::restore::restore_version;
use phone_backup::setup::{FILE, saved};
use std::fs;

fn quiet(_: phone_backup::job::Msg) {}

/// What the setup goes with: apps, and personal data, here the call history alone.
fn setup_pick() -> Pick {
    Pick {
        files: false,
        personal: [false, true, false, false],
        ..Pick::default()
    }
}

/// A phone set up the way its user likes: big text, dark mode, a ringtone of their own, Brave
/// as its browser, two Wi-Fi networks and WhatsApp with the camera allowed.
fn set_up_phone() -> FakePhone {
    let phone = FakePhone::new();
    phone.set_setting("system", "font_scale", "1.15");
    phone.set_setting("global", "auto_time", "1");
    phone.set_setting("secure", "android_id", "9774d56d682e549c");
    phone.set_night("yes");
    phone.put("/storage/emulated/0/Ringtones/walk.mp3", "tune");
    let ringtone = phone.add_sound(42, "/storage/emulated/0/Ringtones/walk.mp3", "Morning walk");
    phone.set_setting(
        "system",
        "ringtone",
        &format!("{ringtone}?title=Morning%20walk"),
    );
    phone.set_default_app("BROWSER", "com.brave.browser");
    phone.know_wifi(&["Home 5G", "Office"]);
    phone.add_app("com.whatsapp", &[("base.apk", "chats")]);
    phone.grant("com.whatsapp", &["android.permission.CAMERA"]);
    phone
}

#[test]
fn a_backup_saves_how_the_phone_is_set_up_and_never_its_ids() {
    let phone = set_up_phone();
    let dest = folder();

    let s = adb_backup(&phone, "Pixel", dest.path(), setup_pick(), &quiet).unwrap();

    let setup = saved(&s.root).expect("setup saved");
    let keys: Vec<&str> = setup.settings.iter().map(|k| k.key.as_str()).collect();
    assert_eq!(keys, ["font_scale", "auto_time"]);
    assert_eq!(setup.night.as_deref(), Some("yes"));
    assert_eq!(setup.sounds.len(), 1);
    assert_eq!(setup.sounds[0].title, "Morning walk");
    assert_eq!(
        setup.defaults,
        [("BROWSER".to_string(), "com.brave.browser".to_string())]
    );
    assert_eq!(setup.wifi, ["Home 5G", "Office"]);
    assert_eq!(setup.apps[0].granted, ["android.permission.CAMERA"]);
    assert!(
        !fs::read_to_string(s.root.join(FILE))
            .unwrap()
            .contains("9774d56d")
    );
    assert!(
        s.notes
            .iter()
            .any(|n| n.starts_with("Phone setup saved: 3 settings, 1 sound"))
    );
    let report = fs::read_to_string(s.root.join("report.txt")).unwrap();
    assert!(
        report.contains("com.whatsapp 1.0, from Play Store, installed 2024-03-01"),
        "{report}"
    );
}

#[test]
fn a_restore_puts_the_setup_back_and_lists_what_the_user_must_set() {
    let old = set_up_phone();
    let dest = folder();
    let root = adb_backup(&old, "Pixel", dest.path(), setup_pick(), &quiet)
        .unwrap()
        .root;
    // The new phone's media store gives the restored ringtone another id.
    let new = FakePhone::new();
    new.add_sound(7, "/storage/emulated/0/Ringtones/walk.mp3", "Morning walk");
    new.add_app("com.whatsapp", &[("base.apk", "chats")]);

    let (said, _) = restore_version(
        &new,
        "Pixel",
        &root,
        setup_pick(),
        None,
        None,
        false,
        &quiet,
    )
    .unwrap();

    assert_eq!(new.setting("system", "font_scale").as_deref(), Some("1.15"));
    assert_eq!(new.setting("global", "auto_time").as_deref(), Some("1"));
    assert_eq!(new.night().as_deref(), Some("yes"));
    assert_eq!(
        new.setting("system", "ringtone").as_deref(),
        Some("content://media/external/audio/media/7")
    );
    assert_eq!(new.granted("com.whatsapp"), ["android.permission.CAMERA"]);
    assert!(said.contains("Browser: com.brave.browser"), "{said}");
    assert!(said.contains("Home 5G, Office"), "{said}");
    assert!(said.contains("Not possible without root"), "{said}");
}

#[test]
fn a_restore_check_says_what_it_would_put_back_and_changes_nothing() {
    let old = set_up_phone();
    let dest = folder();
    let root = adb_backup(&old, "Pixel", dest.path(), setup_pick(), &quiet)
        .unwrap()
        .root;
    let new = FakePhone::new();

    let (said, _) =
        restore_version(&new, "Pixel", &root, setup_pick(), None, None, true, &quiet).unwrap();

    assert!(
        said.contains(
            "Phone setup to put back: 2 settings, dark mode and the ringtone (Morning walk)."
        ),
        "{said}"
    );
    assert_eq!(new.setting("system", "font_scale"), None);
    assert_eq!(new.night(), None);
}

/// Personal data with the blocked numbers, as a restore and a backup take them.
fn with_blocked() -> Pick {
    Pick {
        files: false,
        apps: false,
        personal: [false, true, false, false],
        blocked: true,
        ..Pick::default()
    }
}

/// A phone whose messages app is Google Messages, with two numbers blocked and a wallpaper.
fn phone_with_blocked_numbers() -> FakePhone {
    let phone = FakePhone::with_helper();
    phone.add_call("+919845012345", 1_765_000_000_000, 60, 1);
    phone.messages_app("Messages");
    phone.user_switches_back();
    phone.block(&["+44 7700 900123", "SPAMCO"]);
    phone.wallpaper("home", b"beach picture");
    phone
}

#[test]
fn blocked_numbers_and_the_wallpaper_are_saved_and_the_messages_app_is_given_back() {
    let phone = phone_with_blocked_numbers();
    let dest = folder();

    let s = adb_backup(&phone, "Pixel", dest.path(), with_blocked(), &quiet).unwrap();

    let blocked = phone_backup::setup::saved_blocked(&s.root).unwrap();
    assert_eq!(blocked, ["+44 7700 900123", "SPAMCO"]);
    assert_eq!(
        fs::read(s.root.join("data/wallpaper-home")).unwrap(),
        b"beach picture"
    );
    assert!(
        s.notes.contains(&"2 blocked numbers saved.".to_string()),
        "{:?}",
        s.notes
    );
    assert!(
        s.notes.contains(&"Wallpaper saved.".to_string()),
        "{:?}",
        s.notes
    );
    assert_eq!(phone.messages_app_now(), "Messages");
}

#[test]
fn without_the_tick_blocked_numbers_are_not_read_and_the_phone_asks_nothing() {
    let phone = phone_with_blocked_numbers();
    let dest = folder();
    let pick = Pick {
        blocked: false,
        ..with_blocked()
    };

    let s = adb_backup(&phone, "Pixel", dest.path(), pick, &quiet).unwrap();

    assert_eq!(phone_backup::setup::saved_blocked(&s.root), None);
    assert!(
        phone.role_screens().is_empty(),
        "{:?}",
        phone.role_screens()
    );
}

#[test]
fn a_phone_that_keeps_its_wallpaper_is_backed_up_without_it_and_without_a_word() {
    let phone = phone_with_blocked_numbers();
    phone.refuse_wallpaper();
    let dest = folder();

    let s = adb_backup(&phone, "Pixel", dest.path(), with_blocked(), &quiet).unwrap();

    assert!(!s.root.join("data/wallpaper-home").exists());
    assert!(
        !s.notes.iter().any(|n| n.contains("allpaper")),
        "{:?}",
        s.notes
    );
    assert!(
        s.notes.contains(&"2 blocked numbers saved.".to_string()),
        "{:?}",
        s.notes
    );
}

#[test]
fn a_restore_adds_the_blocked_numbers_the_phone_lacks_and_puts_the_wallpaper_back() {
    let old = phone_with_blocked_numbers();
    let dest = folder();
    let root = adb_backup(&old, "Pixel", dest.path(), with_blocked(), &quiet)
        .unwrap()
        .root;
    let new = FakePhone::with_helper();
    new.messages_app("Messages");
    new.user_switches_back();
    new.block(&["07700900123"]);

    let (said, _) = restore_version(
        &new,
        "Pixel",
        &root,
        with_blocked(),
        None,
        None,
        false,
        &quiet,
    )
    .unwrap();

    assert_eq!(new.blocked_numbers(), ["07700900123", "SPAMCO"]);
    assert_eq!(
        new.wallpapers_set(),
        [("home".to_string(), b"beach picture".to_vec())]
    );
    assert!(said.contains("Blocked numbers: 1 added."), "{said}");
    assert!(said.contains("Wallpaper put back."), "{said}");
    assert_eq!(new.messages_app_now(), "Messages");
}
