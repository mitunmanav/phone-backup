//! Contacts on the live phone, changed from this computer: what each step does to the phone, and
//! the copy kept in its backup before anything is changed or deleted.

use crate::common::{FakePhone, folder};
use phone_backup::backup::{Pick, adb_backup};
use phone_backup::people::{
    Account, Changed, Draft, Entry, Halt, Person, Phone, Sort, add, copies, delete, join,
    open_files, put_back, read, save, split, twins,
};
use std::path::{Path, PathBuf};

const MODEL: &str = "Pixel 8";
const GOOGLE: &str = "com.google ann@x.com";

fn quiet(_: String) {}

fn at<'a>(phone: &'a FakePhone, dest: &'a Path) -> Phone<'a> {
    Phone {
        device: phone,
        model: MODEL,
        dest,
    }
}

/// A phone with three contacts, backed up in `dest`. Gives its backup folder.
fn backed_up(dest: &Path) -> (FakePhone, PathBuf) {
    let phone = FakePhone::with_helper();
    phone.add_contact_in(GOOGLE, "Ann", &[("phone_v2", "+1 555 0100")]);
    phone.add_contact("Bo", &[("phone_v2", "77")]);
    phone.add_contact("Cy", &[("email_v2", "cy@x.com")]);
    let saved = adb_backup(&phone, MODEL, dest, Pick::default(), &|_| {}).unwrap();
    (phone, saved.root)
}

fn names(people: &[Person]) -> Vec<&str> {
    people.iter().map(Person::title).collect()
}

fn named<'a>(people: &'a [Person], name: &str) -> &'a Person {
    people.iter().find(|p| p.title() == name).unwrap()
}

fn said(changed: &Changed) -> &str {
    match &changed.said {
        Ok(said) | Err(said) => said,
    }
}

#[test]
fn an_edited_contact_is_changed_on_the_phone_and_its_old_self_can_come_back() {
    let dest = folder();
    let (phone, root) = backed_up(dest.path());
    let to = at(&phone, dest.path());
    let list = read(&to, &quiet).unwrap();
    let ann = named(&list, "Ann");
    let mut draft = Draft::of(ann);
    draft.last = "Lee".into();
    draft.entries[0].value = "+1 555 0199".into();
    let mut email = Entry::new(Sort::Email);
    email.value = "ann@x.com".into();
    draft.entries.push(email);

    let changed = save(&to, Some(ann), &draft, None, &quiet).unwrap();

    assert!(changed.said.is_ok(), "{changed:?}");
    let ann = named(&changed.people, "Ann Lee");
    assert_eq!(ann.values("phone_v2"), ["+1 555 0199"]);
    assert_eq!(ann.values("email_v2"), ["ann@x.com"]);
    assert_eq!(ann.places(), ["Google (ann@x.com)"]);
    let kept = copies(&root).unwrap();
    assert_eq!((kept.len(), kept[0].deleted), (1, false));
    assert_eq!(kept[0].names, ["Ann"]);

    let back = put_back(&to, &kept[0], &quiet).unwrap();

    assert_eq!(said(&back), "Put 1 of 1 contact back.");
    let ann = named(&back.people, "Ann");
    assert_eq!(ann.values("phone_v2"), ["+1 555 0100"]);
    assert!(ann.values("email_v2").is_empty());
    // What it was in between is kept too.
    assert_eq!(copies(&root).unwrap().len(), 2);
}

#[test]
fn deleted_contacts_are_kept_in_the_backup_first_and_can_be_put_back() {
    let dest = folder();
    let (phone, root) = backed_up(dest.path());
    phone.add_contact_in("com.whatsapp WhatsApp", "Di", &[("phone_v2", "88")]);
    phone.only_reads("com.whatsapp");
    let to = at(&phone, dest.path());
    let list = read(&to, &quiet).unwrap();

    let chosen: Vec<Person> = list.iter().filter(|p| p.title() != "Cy").cloned().collect();
    let gone = delete(&to, &chosen, &quiet).unwrap();

    assert_eq!(
        said(&gone),
        "Deleted 2 contacts. A copy is in the phone's backup. 1 contact was left: the app it is in takes no changes from others."
    );
    assert_eq!(names(&gone.people), ["Cy", "Di"]);

    let back = put_back(&to, &copies(&root).unwrap()[0], &quiet).unwrap();

    assert_eq!(names(&back.people), ["Ann", "Bo", "Cy", "Di"]);
    // No contact of Ann's account is left on the phone, so she comes back on the phone alone.
    assert_eq!(named(&back.people, "Ann").places(), ["On the phone only"]);
}

#[test]
fn a_contact_changed_on_the_phone_meanwhile_is_left_alone() {
    let dest = folder();
    let (phone, root) = backed_up(dest.path());
    let to = at(&phone, dest.path());
    let list = read(&to, &quiet).unwrap();
    phone.change_number("77", "78");
    let bo = named(&list, "Bo");
    let mut draft = Draft::of(bo);
    draft.last = "Li".into();

    let edited = save(&to, Some(bo), &draft, None, &quiet).unwrap();
    let deleted = delete(&to, std::slice::from_ref(bo), &quiet).unwrap();

    assert!(edited.said.unwrap_err().contains("changed on the phone"));
    assert_eq!(named(&edited.people, "Bo").values("phone_v2"), ["78"]);
    assert!(
        deleted
            .said
            .unwrap_err()
            .starts_with("Nothing was deleted.")
    );
    assert!(copies(&root).unwrap().is_empty());
}

#[test]
fn a_phone_with_no_backup_yet_loses_nothing_but_takes_new_contacts() {
    let phone = FakePhone::with_helper();
    phone.add_contact("Bo", &[("phone_v2", "77")]);
    let dest = folder();
    let to = at(&phone, dest.path());
    let list = read(&to, &quiet).unwrap();

    let refused = delete(&to, &list, &quiet).unwrap_err();
    assert!(refused.words().starts_with("Back up this phone first"));

    let mut draft = Draft::new();
    draft.first = "Ann".into();
    let account = Account {
        kind: "com.google".into(),
        name: "ann@x.com".into(),
    };
    let added = save(&to, None, &draft, Some(&account), &quiet).unwrap();
    assert_eq!(names(&added.people), ["Ann", "Bo"]);
    assert_eq!(added.people[0].places(), ["Google (ann@x.com)"]);
}

#[test]
fn a_locked_backup_asks_for_its_password_before_anything_changes() {
    let dest = folder();
    let (phone, root) = backed_up(dest.path());
    phone_backup::password::set_password(&root, "pw", phone_backup::password::Scope::Data).unwrap();
    phone_backup::password::forget(&root);
    let to = at(&phone, dest.path());
    let list = read(&to, &quiet).unwrap();

    let refused = delete(&to, &list, &quiet).unwrap_err();

    assert_eq!(refused, Halt::Locked(root));
    assert_eq!(read(&to, &quiet).unwrap().len(), 3);
}

#[test]
fn one_person_kept_twice_is_joined_and_split_again_and_nothing_is_deleted() {
    let phone = FakePhone::with_helper();
    phone.add_contact_in(GOOGLE, "Ann", &[("phone_v2", "+91 98450 12345")]);
    phone.add_contact(
        "ann",
        &[("phone_v2", "098450 12345"), ("email_v2", "a@x.com")],
    );
    phone.add_contact("Bo", &[("phone_v2", "098450 12345")]);
    let dest = folder();
    let to = at(&phone, dest.path());
    let list = read(&to, &quiet).unwrap();
    let groups: Vec<Vec<Person>> = twins(&list)
        .into_iter()
        .map(|g| g.into_iter().map(|i| list[i].clone()).collect())
        .collect();

    let joined = join(&to, &groups, &quiet).unwrap();

    assert_eq!(said(&joined), "Joined 2 contacts into 1.");
    assert_eq!(joined.people.len(), 2);
    let ann = &joined.people[0];
    assert_eq!(ann.values("email_v2"), ["a@x.com"]);
    assert_eq!(ann.places(), ["Google (ann@x.com)", "On the phone only"]);

    let apart = split(&to, ann, &quiet).unwrap();

    assert_eq!(said(&apart), "Split it into 2 contacts.");
    assert_eq!(apart.people.len(), 3);
}

#[test]
fn contacts_from_a_file_are_added_once() {
    let phone = FakePhone::with_helper();
    phone.add_contact("Bo", &[("phone_v2", "77")]);
    let dest = folder();
    let to = at(&phone, dest.path());
    let table = dest.path().join("contacts.csv");
    std::fs::write(
        &table,
        "First Name,Last Name,Mobile Phone\nBo,,77\nAnn,Lee,+1 555 0100\n",
    )
    .unwrap();
    let opened = open_files(&[table]).unwrap();
    assert_eq!(opened.said(), "Found 2 contacts.");

    let first = add(&to, &opened.items, None, &quiet).unwrap();
    let again = add(&to, &opened.items, None, &quiet).unwrap();

    assert_eq!(
        said(&first),
        "Added 1 of 2 contacts. 1 was on the phone already."
    );
    assert_eq!(names(&first.people), ["Ann Lee", "Bo"]);
    assert_eq!(
        said(&again),
        "Added 0 of 2 contacts. 2 were on the phone already."
    );
}
