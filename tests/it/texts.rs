//! Messages on the live phone from this computer: texts sent one by one, and messages deleted only
//! once the phone's backup has a copy of each, which a restore puts back.

use crate::common::{Asked, FakePhone, folder};
use phone_backup::backup::{Pick, adb_backup, verify};
use phone_backup::people::{Halt, Phone};
use phone_backup::texts::{
    Chat, Message, Outcome, delete, kept, months_ago, old_ones, older_than, put_back, read, send,
    sims,
};
use std::path::{Path, PathBuf};

const MODEL: &str = "Pixel 8";
const ANN: &str = "+91 98450 12345";
const DAY: i64 = 86_400_000;
const START: i64 = 1_700_000_000_000;

fn quiet(_: String) {}

fn at<'a>(phone: &'a FakePhone, dest: &'a Path) -> Phone<'a> {
    Phone {
        device: phone,
        model: MODEL,
        dest,
    }
}

/// A phone with two texts and a picture message from Ann and a text from a bank, backed up in
/// `dest`. Gives its backup folder.
fn backed_up(dest: &Path) -> (FakePhone, PathBuf) {
    let phone = FakePhone::with_helper();
    phone.add_contact("Ann", &[("phone_v2", ANN)]);
    phone.add_text(ANN, START, 1, "hi");
    phone.add_text(ANN, START + DAY, 2, "hello");
    phone.add_text("HDFCBK", START + 2 * DAY, 1, "code 1");
    phone.add_picture_message(ANN, START / 1000 + 60, "look", "a.jpg", b"jpeg bytes");
    phone.messages_app_lent();
    let saved = adb_backup(&phone, MODEL, dest, Pick::default(), &|_| {}).unwrap();
    (phone, saved.root)
}

fn bodies(chats: &[Chat]) -> Vec<&str> {
    let all = chats.iter().flat_map(|c| &c.messages);
    all.map(|m| m.body.as_str()).collect()
}

fn from_ann(chats: &[Chat]) -> Vec<Message> {
    let ann = chats.iter().find(|c| c.who() == "Ann").unwrap();
    ann.messages.clone()
}

#[test]
fn a_deleted_conversation_is_kept_first_and_comes_back_with_its_picture() {
    let dest = folder();
    let (phone, root) = backed_up(dest.path());
    let to = at(&phone, dest.path());
    let chats = read(&to, &quiet).unwrap().chats;
    assert_eq!(bodies(&chats), ["code 1", "hi", "look", "hello"]);

    let gone = delete(&to, &from_ann(&chats), &quiet).unwrap();

    assert_eq!(
        gone.said.as_deref(),
        Ok("Deleted 3 messages from the phone. A copy is in the phone's backup.")
    );
    assert_eq!(bodies(&gone.texts.chats), ["code 1"]);
    let copies = kept(&root).unwrap();
    assert_eq!((copies.len(), copies[0].messages), (1, 3));
    assert_eq!(copies[0].who, ["Ann"]);
    // The copy is checked with the rest of the backup.
    assert!(verify(&root, &|_| {}).is_ok());

    let back = put_back(&to, &copies[0], &quiet).unwrap();

    assert!(back.said.is_ok(), "{back:?}");
    assert_eq!(bodies(&back.texts.chats), ["code 1", "hi", "look", "hello"]);
    let pictures = phone.picture_messages();
    assert_eq!(
        (pictures.len(), &*pictures[0].1[0].1),
        (1, &b"jpeg bytes"[..])
    );
    let again = put_back(&to, &copies[0], &quiet).unwrap();
    assert_eq!(bodies(&again.texts.chats).len(), 4);
}

#[test]
fn a_picture_message_newer_than_the_backup_stays_on_the_phone() {
    let dest = folder();
    let (phone, _) = backed_up(dest.path());
    phone.add_picture_message(ANN, START / 1000 + 90, "new", "b.jpg", b"new bytes");
    phone.add_text(ANN, START + 3 * DAY, 1, "new text");
    let to = at(&phone, dest.path());
    let chats = read(&to, &quiet).unwrap().chats;

    let gone = delete(&to, &from_ann(&chats), &quiet).unwrap();

    // A text is kept whole as the phone has it; a picture needs its file in the backup.
    assert!(
        gone.said.unwrap().ends_with(
            "1 message with pictures left on the phone: back up again first, so their pictures are saved."
        )
    );
    assert_eq!(bodies(&gone.texts.chats), ["code 1", "new"]);
}

#[test]
fn nothing_is_deleted_without_a_backup_its_password_or_the_users_yes() {
    let dest = folder();
    let bare = FakePhone::with_helper();
    bare.add_text(ANN, START, 1, "hi");
    let to = at(&bare, dest.path());
    let chats = read(&to, &quiet).unwrap().chats;
    let refused = delete(&to, &chats[0].messages, &quiet).unwrap_err();
    assert!(refused.words().starts_with("Back up this phone first"));
    assert_eq!(bodies(&read(&to, &quiet).unwrap().chats), ["hi"]);

    let dest = folder();
    let (phone, root) = backed_up(dest.path());
    phone.user_when_asked(Asked::Refuses);
    let to = at(&phone, dest.path());
    let chats = read(&to, &quiet).unwrap().chats;
    let refused = delete(&to, &from_ann(&chats), &quiet).unwrap();
    assert!(
        refused
            .said
            .unwrap_err()
            .starts_with("No message was deleted: on Pixel 8")
    );
    assert_eq!(bodies(&refused.texts.chats).len(), 4);

    phone_backup::password::set_password(&root, "pw", phone_backup::password::Scope::Data).unwrap();
    phone_backup::password::forget(&root);
    let locked = delete(&to, &from_ann(&chats), &quiet).unwrap_err();
    assert_eq!(locked, Halt::Locked(root));
}

#[test]
fn messages_older_than_a_day_chosen_are_the_only_ones_deleted() {
    let dest = folder();
    let (phone, _) = backed_up(dest.path());
    let to = at(&phone, dest.path());
    let chats = read(&to, &quiet).unwrap().chats;

    let old = older_than(&chats, START + DAY);
    let gone = delete(&to, &old, &quiet).unwrap();

    assert_eq!(old.len(), 2);
    assert_eq!(bodies(&gone.texts.chats), ["code 1", "hello"]);
}

#[test]
fn old_messages_are_offered_only_once_the_backup_passed_its_check() {
    let dest = folder();
    let (phone, root) = backed_up(dest.path());
    phone.add_text("HDFCBK", months_ago(1), 1, "code 2");
    let to = at(&phone, dest.path());

    let (now, old) = old_ones(&to, months_ago(6), &quiet).unwrap();

    assert_eq!(bodies(&now.chats).len(), 5);
    let mut said: Vec<&str> = old.iter().map(|m| m.body.as_str()).collect();
    said.sort_unstable();
    assert_eq!(said, ["code 1", "hello", "hi", "look"]);

    std::fs::write(root.join("data/sms.txt"), "damaged").unwrap();
    let refused = old_ones(&to, months_ago(6), &quiet).unwrap_err().words();
    assert!(refused.contains("did not pass its check"), "{refused}");
}

#[test]
fn a_text_goes_to_each_person_on_their_own_and_every_failure_is_named() {
    let phone = FakePhone::with_helper();
    phone.add_sim("1", "Home", true);
    phone.add_sim("4", "Work", false);
    phone.sending_ends("+15550102", &[4]);
    phone.sending_ends("+15550103", &[-1, 1]);
    let dest = folder();
    let to = at(&phone, dest.path());
    assert_eq!(sims(&to, &quiet).unwrap()[1].name, "Work");
    let people = ["+15550101", "+15550102", "+15550103"].map(String::from);

    let sent = send(&to, &people, "On my way", Some("4"), &quiet).unwrap();

    let outcomes: Vec<&Outcome> = sent.outcomes.iter().map(|(_, o)| o).collect();
    assert_eq!(
        outcomes,
        [
            &Outcome::Sent,
            &Outcome::Not("the phone has no signal"),
            &Outcome::Part
        ]
    );
    assert!(!sent.all());
    assert_eq!(phone.texts_sent()[0].2, "4");
}

#[test]
fn a_phone_that_does_not_allow_sending_is_asked_and_nothing_goes_out() {
    let phone = FakePhone::with_helper();
    phone.refuse_sending();
    let dest = folder();
    let to = at(&phone, dest.path());

    let refused = send(&to, &["+15550101".into()], "hi", None, &quiet).unwrap_err();

    assert!(refused.words().starts_with("Nothing was sent"));
    assert_eq!(phone.role_screens(), ["sending"]);
    assert!(phone.texts_sent().is_empty());
}
