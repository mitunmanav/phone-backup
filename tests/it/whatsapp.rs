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

const OLD_WHATSAPP: &str = "/sdcard/WhatsApp";
const OLD_BUSINESS: &str = "/sdcard/WhatsApp Business";

/// A phone with a chat backup in the folder WhatsApp used before Android 11, and a photo in
/// that old folder when `media_in_new` is false, or in the Android 11 folder when it is true.
fn phone_with_old_folder_chat(media_in_new: bool) -> FakePhone {
    let db = make_for_test(&[(
        "919800000001@s.whatsapp.net",
        None,
        &[(
            1_765_000_000_000,
            false,
            None,
            "",
            Some("Media/WhatsApp Images/IMG-1.jpg"),
            Some("image/jpeg"),
        )],
    )])
    .unwrap();
    let phone = FakePhone::new();
    phone.put(
        &format!("{OLD_WHATSAPP}/Databases/msgstore.db.crypt15"),
        lock_for_test(&db, &Key::parse(KEY).unwrap(), [3; 16], true).unwrap(),
    );
    let photo = if media_in_new {
        "/sdcard/Android/media/com.whatsapp/WhatsApp/Media/WhatsApp Images/IMG-1.jpg"
    } else {
        "/sdcard/WhatsApp/Media/WhatsApp Images/IMG-1.jpg"
    };
    phone.put(photo, "jpeg");
    phone
}

#[test]
fn the_old_whatsapp_folder_of_android_10_and_older_is_found_on_the_phone() {
    let phone = FakePhone::new();
    phone.put_at(
        &format!("{OLD_WHATSAPP}/Databases/msgstore.db.crypt15"),
        "old chats",
        1_765_900_000,
    );
    phone.put_at(
        &format!("{OLD_BUSINESS}/Databases/msgstore.db.crypt14"),
        "old shop",
        1_765_700_000,
    );

    let found = on_phone(&phone).unwrap();

    assert_eq!(found.len(), 2);
    assert_eq!(found[0].app, App::WhatsApp);
    assert_eq!(found[0].size, "old chats".len() as u64);
    assert_eq!(found[1].app, App::Business);
    assert_eq!(found[1].lock, Lock::Crypt14);
}

#[test]
fn the_newest_current_chat_backup_on_the_phone_wins_across_the_two_places() {
    let phone = FakePhone::new();
    phone.put_at(
        &format!("{CHATS}/msgstore.db.crypt15"),
        "new chats",
        1_765_700_000,
    );
    phone.put_at(
        &format!("{OLD_WHATSAPP}/Databases/msgstore.db.crypt15"),
        "old and newer",
        1_765_900_000,
    );

    let found = on_phone(&phone).unwrap();

    assert_eq!(found.len(), 1);
    assert_eq!(found[0].when, Some(1_765_900_000));
    assert_eq!(found[0].size, "old and newer".len() as u64);
}

#[test]
fn a_chat_backup_in_the_old_place_is_found_in_a_backup() {
    let dest = folder();
    let phone = FakePhone::new();
    phone.put(
        &format!("{OLD_WHATSAPP}/Databases/msgstore.db.crypt15"),
        "old chats",
    );

    let root = back_up(&phone, dest.path());

    let found = in_backup(&root);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].0.app, App::WhatsApp);
    assert_eq!(found[0].0.name, "msgstore.db.crypt15");
    assert!(found[0].1.starts_with(root.join("files").join("WhatsApp")));
}

#[test]
fn the_android_11_folder_wins_when_a_backup_holds_both_places() {
    let dest = folder();
    let phone = FakePhone::new();
    phone.put(
        &format!("{OLD_WHATSAPP}/Databases/msgstore.db.crypt15"),
        "old chats",
    );
    phone.put(&format!("{CHATS}/msgstore.db.crypt14"), "new chats");

    let root = back_up(&phone, dest.path());

    let found = in_backup(&root);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].0.lock, Lock::Crypt14);
    assert!(
        found[0].1.starts_with(
            root.join("files")
                .join("Android/media/com.whatsapp/WhatsApp")
        )
    );
}

#[test]
fn a_sent_file_in_the_other_whatsapp_folder_is_found_on_the_read_page() {
    for media_in_new in [false, true] {
        let dest = folder();
        let root = back_up(&phone_with_old_folder_chat(media_in_new), dest.path());

        let book = chats_book(&root, App::WhatsApp, &Key::parse(KEY).unwrap()).unwrap();

        let (name, at) = &book.threads[0].messages[0].files[0];
        assert_eq!(name, "IMG-1.jpg");
        assert_eq!(std::fs::read(at.as_ref().unwrap()).unwrap(), b"jpeg");
    }
}

#[test]
fn a_sent_file_in_the_other_whatsapp_folder_is_linked_where_it_is_in_web_pages() {
    for media_in_new in [false, true] {
        let dest = folder();
        let root = back_up(&phone_with_old_folder_chat(media_in_new), dest.path());

        save_chats(&root, App::WhatsApp, &Key::parse(KEY).unwrap()).unwrap();

        let page = std::fs::read_to_string(root.join("exports/whatsapp/chat-0001.html")).unwrap();
        let folder = if media_in_new {
            "Android/media/com.whatsapp/WhatsApp"
        } else {
            "WhatsApp"
        };
        let href = format!("../../files/{folder}/Media/WhatsApp%20Images/IMG-1.jpg");
        assert!(page.contains(&format!("href=\"{href}\"")), "{page}");
        assert!(page.contains(&format!("src=\"{href}\"")), "{page}");
    }
}

#[test]
fn restoring_a_chat_backup_from_the_old_place_says_which_folder_to_move() {
    let dest = folder();
    let old = FakePhone::new();
    old.put(
        &format!("{OLD_WHATSAPP}/Databases/msgstore.db.crypt15"),
        "chats",
    );
    let root = back_up(&old, dest.path());
    let new = FakePhone::new();

    let (check, _) = restore_files(&new, &root, None, None, true, &quiet).unwrap();
    let (said, failed) = restore_files(&new, &root, None, None, false, &quiet).unwrap();

    assert_eq!(failed, 0, "{said}");
    for words in [&check, &said] {
        assert!(words.contains("Android 11 or newer"), "{words}");
        assert!(
            words.contains(
                "before installing WhatsApp, move the WhatsApp folder into Android/media/com.whatsapp, making that folder if it is not there"
            ),
            "{words}"
        );
    }
}

#[test]
fn restoring_both_places_does_not_say_to_move_the_old_folder() {
    let dest = folder();
    let old = FakePhone::new();
    old.put(
        &format!("{OLD_WHATSAPP}/Databases/msgstore.db.crypt15"),
        "old chats",
    );
    old.put(&format!("{CHATS}/msgstore.db.crypt15"), "new chats");
    let root = back_up(&old, dest.path());
    let new = FakePhone::new();

    let (check, _) = restore_files(&new, &root, None, None, true, &quiet).unwrap();
    let (said, failed) = restore_files(&new, &root, None, None, false, &quiet).unwrap();

    assert_eq!(failed, 0, "{said}");
    assert!(!check.contains("move the"), "{check}");
    assert!(!said.contains("move the"), "{said}");
}

#[test]
fn restoring_from_the_android_11_place_does_not_say_to_move_a_folder() {
    let dest = folder();
    let old = FakePhone::new();
    old.put(&format!("{CHATS}/msgstore.db.crypt15"), "chats");
    let root = back_up(&old, dest.path());
    let new = FakePhone::new();

    let (check, _) = restore_files(&new, &root, None, None, true, &quiet).unwrap();
    let (said, failed) = restore_files(&new, &root, None, None, false, &quiet).unwrap();

    assert_eq!(failed, 0, "{said}");
    assert!(!check.contains("move the"), "{check}");
    assert!(!said.contains("move the"), "{said}");
}

/// Makes `link` a link to the folder `to`: a junction on Windows, which needs no special right.
fn link_folder(to: &std::path::Path, link: &std::path::Path) {
    #[cfg(windows)]
    {
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(to)
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(to, link).unwrap();
}

#[test]
fn chat_pages_are_not_written_when_the_exports_folder_is_a_link() {
    let dest = folder();
    let root = back_up(&phone_with_chats(), dest.path());
    let outside = folder();
    link_folder(outside.path(), &root.join("exports"));

    let err = save_chats(&root, App::WhatsApp, &Key::parse(KEY).unwrap()).unwrap_err();

    let said = String::from(err);
    assert!(
        said.contains("in its way in the backup folder, so nothing was written"),
        "{said}"
    );
    assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 0);
}

#[test]
fn chat_pages_are_not_written_through_a_linked_app_folder() {
    let dest = folder();
    let root = back_up(&phone_with_chats(), dest.path());
    let outside = folder();
    std::fs::create_dir_all(root.join("exports")).unwrap();
    link_folder(outside.path(), &root.join("exports").join("whatsapp"));

    let err = save_chats(&root, App::WhatsApp, &Key::parse(KEY).unwrap()).unwrap_err();

    let said = String::from(err);
    assert!(
        said.contains("in its way in the backup folder, so nothing was written"),
        "{said}"
    );
    assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 0);
}

#[test]
fn an_increment_file_is_never_chosen_as_the_chat_backup() {
    let dest = folder();
    let phone = FakePhone::new();
    phone.put(
        &format!("{CHATS}/msgstore-increment-1.db.crypt15"),
        "changes",
    );

    assert_eq!(on_phone(&phone).unwrap(), Vec::new());
    let root = back_up(&phone, dest.path());
    assert_eq!(in_backup(&root), Vec::new());
    let err = save_chats(&root, App::WhatsApp, &Key::parse(KEY).unwrap()).unwrap_err();
    assert!(
        String::from(err).contains("has no WhatsApp chat backup"),
        "not the increment file"
    );
}

#[test]
fn a_backup_with_increment_files_says_the_newest_messages_may_be_missing() {
    let dest = folder();
    let phone = phone_with_chats();
    phone.put(
        &format!("{CHATS}/msgstore-increment-1.db.crypt15"),
        "changes",
    );

    let on_phone_found = on_phone(&phone).unwrap();
    assert!(on_phone_found[0].increments);
    let root = back_up(&phone, dest.path());
    let found = in_backup(&root);

    assert_eq!(found.len(), 1);
    assert_eq!(found[0].0.name, "msgstore.db.crypt15");
    assert!(found[0].0.increments);
    assert!(
        found[0].0.words().ends_with(
            "The newest messages may be missing here, because WhatsApp keeps them in extra files this app cannot read yet."
        ),
        "{}",
        found[0].0.words()
    );
}
