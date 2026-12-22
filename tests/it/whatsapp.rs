//! WhatsApp's own chat backup: found on the phone, kept whole by a files backup, found again in
//! the backup, read with the user's key, and put back on a new phone with the steps to restore it.

use crate::common::{FakePhone, back_up, folder};
use phone_backup::restore::restore_files;
use phone_backup::whatsapp::{
    App, Key, Lock, chats_book, in_backup, lock_for_test, make_for_test, on_phone, save_chats,
};

fn quiet(_: phone_backup::job::Msg) {}

const CHATS: &str = "/sdcard/Android/media/com.whatsapp/WhatsApp/Databases";
const BUSINESS: &str = "/sdcard/Android/media/com.whatsapp.w4b/WhatsApp Business/Databases";

#[test]
fn both_apps_chat_backups_are_found_on_the_phone_with_their_dates() {
    let phone = FakePhone::new();
    phone.put_at(
        &format!("{CHATS}/msgstore.db.crypt15"),
        "today",
        1_765_900_000,
    );
    phone.put_at(
        &format!("{CHATS}/msgstore-2026-12-15.1.db.crypt15"),
        "older",
        1_765_800_000,
    );
    phone.put_at(&format!("{CHATS}/wa.db.crypt15"), "contacts", 1_765_900_000);
    phone.put_at(
        &format!("{BUSINESS}/msgstore.db.crypt14"),
        "shop",
        1_765_700_000,
    );

    let found = on_phone(&phone).unwrap();

    assert_eq!(found.len(), 2);
    assert_eq!(found[0].app, App::WhatsApp);
    assert_eq!(found[0].name, "msgstore.db.crypt15");
    assert_eq!(found[0].when, Some(1_765_900_000));
    assert_eq!(found[0].size, "today".len() as u64);
    assert_eq!(found[1].app, App::Business);
    assert_eq!(found[1].lock, Lock::Crypt14);
}

#[test]
fn a_phone_without_whatsapp_has_no_chat_backup() {
    let phone = FakePhone::new();
    phone.put("/sdcard/DCIM/a.jpg", "photo");

    assert_eq!(on_phone(&phone).unwrap(), Vec::new());
}

#[test]
fn a_files_backup_keeps_the_chat_backup_and_finds_it_again() {
    let dest = folder();
    let phone = FakePhone::new();
    let whatsapp = "/sdcard/Android/media/com.whatsapp/WhatsApp";
    phone.put(&format!("{CHATS}/msgstore.db.crypt15"), "chats");
    phone.put(
        &format!("{whatsapp}/Backups/settings.json.crypt15"),
        "settings",
    );
    phone.put(
        &format!("{whatsapp}/Media/WhatsApp Images/IMG-1.jpg"),
        "photo",
    );
    phone.put(
        &format!("{whatsapp}/Media/WhatsApp Stickers/s.webp"),
        "sticker",
    );
    phone.put(&format!("{BUSINESS}/msgstore.db.crypt15"), "shop chats");

    let root = back_up(&phone, dest.path());

    let saved = root.join("files/Android/media/com.whatsapp/WhatsApp");
    assert!(saved.join("Databases/msgstore.db.crypt15").is_file());
    assert!(saved.join("Backups/settings.json.crypt15").is_file());
    assert!(saved.join("Media/WhatsApp Images/IMG-1.jpg").is_file());
    assert!(!saved.join("Media/WhatsApp Stickers/s.webp").exists());
    let found = in_backup(&root);
    let apps: Vec<(App, &str, u64)> = found
        .iter()
        .map(|(c, _)| (c.app, c.name.as_str(), c.size))
        .collect();
    assert_eq!(
        apps,
        [
            (App::WhatsApp, "msgstore.db.crypt15", 5),
            (App::Business, "msgstore.db.crypt15", 10)
        ]
    );
    assert!(
        found
            .iter()
            .all(|(c, path)| c.when.is_none() && path.is_file())
    );
}

/// The 64-digit key the made-up backups below are locked with.
const KEY: &str = "0f1e2d3c4b5a69788796a5b4c3d2e1f00f1e2d3c4b5a69788796a5b4c3d2e1f0";

/// A phone whose WhatsApp holds a chat with Anu, a family group, and a photo Anu sent.
fn phone_with_chats() -> FakePhone {
    let db = make_for_test(&[
        (
            "919800000001@s.whatsapp.net",
            None,
            &[
                (
                    1_765_000_000_000,
                    false,
                    None,
                    "Photos from Sunday",
                    None,
                    None,
                ),
                (
                    1_765_000_060_000,
                    false,
                    None,
                    "",
                    Some("Media/WhatsApp Images/IMG-20261206-WA0001.jpg"),
                    Some("image/jpeg"),
                ),
                (1_765_000_120_000, true, None, "Lovely, thanks!", None, None),
            ],
        ),
        (
            "120363000000@g.us",
            Some("Family"),
            &[(
                1_765_100_000_000,
                false,
                Some("919800000002"),
                "Lunch at 1?",
                None,
                None,
            )],
        ),
    ])
    .unwrap();
    let key = Key::parse(KEY).unwrap();
    let phone = FakePhone::new();
    phone.put(
        &format!("{CHATS}/msgstore.db.crypt15"),
        lock_for_test(&db, &key, [3; 16], true).unwrap(),
    );
    phone.put(
        "/sdcard/Android/media/com.whatsapp/WhatsApp/Media/WhatsApp Images/IMG-20261206-WA0001.jpg",
        "jpeg",
    );
    phone
}

#[test]
fn chats_in_a_backup_are_saved_as_web_pages_with_the_users_key() {
    let dest = folder();
    let root = back_up(&phone_with_chats(), dest.path());

    let said = save_chats(&root, App::WhatsApp, &Key::parse(KEY).unwrap()).unwrap();

    assert!(
        said.starts_with("Saved 2 WhatsApp chats as web pages"),
        "{said}"
    );
    let out = root.join("exports/whatsapp");
    let index = std::fs::read_to_string(out.join("index.html")).unwrap();
    // The group had the newest message, so it is first, as in WhatsApp.
    let family = index.find("Family").unwrap();
    let anu = index.find("+919800000001").unwrap();
    assert!(family < anu, "{index}");
    let anu_page = std::fs::read_to_string(out.join("chat-0002.html")).unwrap();
    assert!(anu_page.contains("Photos from Sunday"));
    assert!(anu_page.contains("<div class=\"msg me\">"));
    assert!(anu_page.contains(
        "<img src=\"../../files/Android/media/com.whatsapp/WhatsApp/Media/WhatsApp%20Images/IMG-20261206-WA0001.jpg\""
    ));
    let family_page = std::fs::read_to_string(out.join("chat-0001.html")).unwrap();
    assert!(family_page.contains("+919800000002"));
}

#[test]
fn chats_open_for_the_read_page_with_the_users_key_and_write_nothing() {
    let dest = folder();
    let root = back_up(&phone_with_chats(), dest.path());

    let book = chats_book(&root, App::WhatsApp, &Key::parse(KEY).unwrap()).unwrap();

    let who: Vec<&str> = book.threads.iter().map(|t| t.who.as_str()).collect();
    assert_eq!(who, ["Family", "+919800000001"]);
    assert_eq!(
        book.threads[0].messages[0].text,
        "+919800000002: Lunch at 1?"
    );
    let anu = &book.threads[1].messages;
    assert_eq!(anu.len(), 3);
    assert_eq!(anu[0].text, "Photos from Sunday");
    assert!(anu[2].me);
    let (name, at) = &anu[1].files[0];
    assert_eq!(name, "IMG-20261206-WA0001.jpg");
    assert_eq!(std::fs::read(at.as_ref().unwrap()).unwrap(), b"jpeg");
    assert!(book.contacts.is_empty() && book.calls.is_empty() && book.events.is_empty());
    assert!(!root.join("exports").exists(), "reading saves no pages");
}

#[test]
fn a_wrong_key_opens_no_chats_on_the_read_page() {
    let dest = folder();
    let root = back_up(&phone_with_chats(), dest.path());
    let wrong = Key::parse(&KEY.replace('0', "9")).unwrap();

    let err = chats_book(&root, App::WhatsApp, &wrong).err().unwrap();

    assert!(String::from(err).contains("Check the 64 digits"));
}

#[test]
fn a_wrong_key_saves_nothing_and_says_what_to_check() {
    let dest = folder();
    let root = back_up(&phone_with_chats(), dest.path());
    let wrong = Key::parse(&KEY.replace('0', "9")).unwrap();

    let err = save_chats(&root, App::WhatsApp, &wrong).unwrap_err();

    assert!(String::from(err).contains("Check the 64 digits"));
    assert!(!root.join("exports").exists());
}

#[test]
fn a_backup_not_encrypted_end_to_end_says_how_to_turn_it_on() {
    let dest = folder();
    let phone = FakePhone::new();
    phone.put(
        &format!("{BUSINESS}/msgstore.db.crypt14"),
        "locked by WhatsApp",
    );
    let root = back_up(&phone, dest.path());

    let err = save_chats(&root, App::Business, &Key::parse(KEY).unwrap()).unwrap_err();

    let said = String::from(err);
    assert!(
        said.contains("WhatsApp Business chat backup is not end-to-end encrypted"),
        "{said}"
    );
    assert!(said.contains("End-to-end encrypted backup"), "{said}");
    let none = save_chats(&root, App::WhatsApp, &Key::parse(KEY).unwrap()).unwrap_err();
    assert!(String::from(none).contains("has no WhatsApp chat backup"));
}

#[test]
fn moving_to_a_new_phone_puts_the_chat_backup_back_and_says_how_to_restore_it() {
    let dest = folder();
    let old = FakePhone::new();
    old.put(&format!("{CHATS}/msgstore.db.crypt15"), "chats");
    old.put("/sdcard/DCIM/Camera/a.jpg", "photo");
    let root = back_up(&old, dest.path());
    let new = FakePhone::new();

    let (check, _) = restore_files(&new, &root, None, None, true, &quiet).unwrap();
    assert!(
        check.contains("The WhatsApp chat backup is among these files."),
        "{check}"
    );
    assert!(
        check.contains("restore first, then install WhatsApp"),
        "{check}"
    );

    let (said, failed) = restore_files(&new, &root, None, None, false, &quiet).unwrap();
    assert_eq!(failed, 0, "{said}");
    assert_eq!(
        new.file(&format!("{CHATS}/msgstore.db.crypt15")),
        old.file(&format!("{CHATS}/msgstore.db.crypt15"))
    );
    assert!(
        said.contains("The WhatsApp chat backup is on the phone now."),
        "{said}"
    );
    assert!(said.contains("tap Restore"), "{said}");
}

#[test]
fn a_restore_without_a_chat_backup_says_nothing_about_whatsapp() {
    let dest = folder();
    let old = FakePhone::new();
    old.put(
        "/sdcard/Android/media/com.whatsapp/WhatsApp/Media/WhatsApp Images/IMG-1.jpg",
        "photo",
    );
    let root = back_up(&old, dest.path());

    let (said, _) = restore_files(&FakePhone::new(), &root, None, None, false, &quiet).unwrap();

    assert!(!said.contains("chat backup"), "{said}");
}
