//! Single conversations: a backup or a restore can keep the text and picture messages of only the
//! conversations ticked, matched by number however it is written.

use crate::common::{FakePhone, TIME, folder, personal_only};
use phone_backup::backup::{Pick, adb_backup};
use phone_backup::conversations::{in_backup, key};
use phone_backup::restore::restore_version;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

fn quiet(_: phone_backup::job::Msg) {}

/// Messages alone.
fn messages() -> Pick {
    Pick {
        personal: [false, false, false, true],
        ..personal_only()
    }
}

/// The keys of the conversations with these numbers, as the choose dialog keeps them.
fn chosen(numbers: &[&str]) -> BTreeSet<String> {
    numbers.iter().map(|n| key(n)).collect()
}

/// A phone that talks with Asha (texts and a photo), Dev (a text) and the bank (a text).
fn chatty_phone() -> FakePhone {
    let ms = TIME * 1000;
    let phone = FakePhone::with_helper();
    phone.add_contact("Asha Rao", &[("phone_v2", "+91 98450 12345")]);
    phone.add_text("+919845012345", ms, 1, "Running late,\nstart without me");
    phone.add_text("09845012345", ms + 5_000, 2, "No problem");
    phone.add_text("+919900054321", ms + 10_000, 1, "Lunch on Friday?");
    phone.add_text("VM-HDFCBK", ms + 20_000, 1, "Your card was used");
    phone.add_picture_message(
        "+919845012345",
        TIME + 30,
        "The view",
        "IMG_0001.jpg",
        b"asha's photo",
    );
    phone.add_picture_message(
        "+919900054321",
        TIME + 40,
        "My new desk",
        "IMG_0002.jpg",
        b"dev's photo",
    );
    phone
}

fn backed_up(phone: &FakePhone, dest: &Path, pick: Pick) -> (PathBuf, Vec<String>) {
    let s = adb_backup(phone, "Pixel", dest, pick, &quiet).unwrap();
    assert!(s.errors.is_empty(), "{:?}", s.errors);
    (s.root, s.notes)
}

/// Every picture saved under data/mms; not the list of them.
fn pictures(root: &Path) -> Vec<Vec<u8>> {
    let Ok(dir) = fs::read_dir(root.join("data/mms")) else {
        return Vec::new();
    };
    dir.map(|e| e.unwrap().path())
        .filter(|p| p.file_name().is_some_and(|n| n != "parts.txt"))
        .map(|p| fs::read(p).unwrap())
        .collect()
}

#[test]
fn the_list_to_choose_from_names_each_conversation_newest_first() {
    let dest = folder();
    let pick = Pick {
        personal: [true, false, false, true],
        ..messages()
    };
    let (root, _) = backed_up(&chatty_phone(), dest.path(), pick);

    let list = in_backup(&root).unwrap();

    let rows: Vec<(&str, usize)> = list.iter().map(|c| (c.who.as_str(), c.messages)).collect();
    assert_eq!(
        rows,
        [
            ("+919900054321", 2),
            ("Asha Rao (+919845012345)", 3),
            ("VM-HDFCBK", 1),
        ]
    );
    assert!(list.iter().all(|c| !c.when.is_empty()));
}

#[test]
fn a_backup_of_chosen_conversations_keeps_only_their_messages_and_pictures() {
    let phone = chatty_phone();
    let dest = folder();
    let pick = Pick {
        conversations: Some(chosen(&["+91 98450 12345"])),
        ..messages()
    };

    let (root, notes) = backed_up(&phone, dest.path(), pick);

    let list = in_backup(&root).unwrap();
    assert_eq!(list.len(), 1, "{list:?}");
    assert_eq!(list[0].messages, 3);
    let texts = fs::read_to_string(root.join("data/sms.txt")).unwrap();
    assert!(texts.contains("start without me"), "{texts}");
    assert!(!texts.contains("Lunch"), "{texts}");
    assert!(!texts.contains("card was used"), "{texts}");
    assert_eq!(pictures(&root), [b"asha's photo".to_vec()]);
    assert!(
        notes.contains(
            &"Messages: saved only the 1 chosen conversation (3 of 6 messages).".to_string()
        ),
        "{notes:?}"
    );
}

#[test]
fn a_sender_name_is_chosen_as_written_in_any_letter_case() {
    let dest = folder();
    let pick = Pick {
        conversations: Some(chosen(&["vm-hdfcbk"])),
        ..messages()
    };

    let (root, _) = backed_up(&chatty_phone(), dest.path(), pick);

    let list = in_backup(&root).unwrap();
    let who: Vec<&str> = list.iter().map(|c| c.who.as_str()).collect();
    assert_eq!(who, ["VM-HDFCBK"]);
    assert!(pictures(&root).is_empty());
}

#[test]
fn a_restore_of_chosen_conversations_adds_only_their_messages() {
    let old = chatty_phone();
    let dest = folder();
    let (root, _) = backed_up(&old, dest.path(), messages());
    let new = FakePhone::with_helper();
    let pick = Pick {
        conversations: Some(chosen(&["+919900054321"])),
        ..messages()
    };

    let (said, failed) =
        restore_version(&new, "Pixel", &root, pick, None, None, false, &quiet).unwrap();

    assert_eq!(failed, 0, "{said}");
    assert!(said.contains("Messages: added 1 of 1."), "{said}");
    assert!(said.contains("Picture messages: added 1 of 1."), "{said}");
    assert!(
        said.contains("Messages: only those in the chosen conversations."),
        "{said}"
    );
    assert_eq!(new.texts().len(), 1);
    assert!(new.texts()[0].contains("Lunch on Friday?"));
    let photos = new.picture_messages();
    assert_eq!(photos.len(), 1);
    assert!(photos[0].0.contains("My new desk"), "{photos:?}");
}

#[test]
fn a_restore_whose_chosen_conversations_are_not_in_the_backup_adds_no_messages() {
    let dest = folder();
    let (root, _) = backed_up(&chatty_phone(), dest.path(), messages());
    let new = FakePhone::with_helper();
    let pick = Pick {
        conversations: Some(chosen(&["+44 7700 900123"])),
        ..messages()
    };

    let (said, _) = restore_version(&new, "Pixel", &root, pick, None, None, false, &quiet).unwrap();

    assert!(
        said.contains("Messages: none in the chosen conversations."),
        "{said}"
    );
    assert!(new.texts().is_empty());
    assert!(new.picture_messages().is_empty());
}
