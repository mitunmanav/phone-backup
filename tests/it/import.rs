//! Imports of other apps' files, read back as the Read page and a restore read a backup.

use crate::common::{folder, put};
use phone_backup::export::book_as_of;
use phone_backup::gallery::gallery;
use phone_backup::import::import;
use phone_backup::library::saved_backups;
use phone_backup::{backup, disk};
use std::fs;
use std::path::Path;

const TEXTS: &str = r#"<?xml version='1.0' encoding='UTF-8' standalone='yes' ?>
<!--File Created By SMS Backup & Restore-->
<smses count="3" backup_set="a" type="full">
  <sms protocol="0" address="+15550100" date="1767225600000" type="1" subject="null" body="Hi &#55357;&#56832;&#10;Row: 7 address=x, date=1, type=1, body=no" read="1" contact_name="Ann" />
  <sms protocol="0" address="+15550100" date="1767225660000" type="2" subject="null" body="null" read="1" contact_name="Ann" />
  <mms date="1767225700000" msg_box="1" address="+15550100" sub="Trip" text_only="0">
    <parts>
      <part seq="-1" ct="application/smil" name="null" cl="smil.xml" text="&lt;smil/&gt;" />
      <part seq="0" ct="image/jpeg" name="null" cl="beach.jpg" text="null" data="anBlZyBieXRlcw==" />
      <part seq="0" ct="text/plain" name="null" cl="t.txt" text="Look, sea" />
    </parts>
    <addrs><addr address="+15550100" type="137" charset="106" /></addrs>
  </mms>
</smses>"#;

const CALLS: &str = r#"<calls count="1"><call number="+15550100" duration="61" date="1767225600000" type="3" contact_name="(Unknown)" /></calls>"#;

const ANN: &str =
    "BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Ann Lee\r\nTEL;TYPE=CELL:+1 555 0100\r\nEND:VCARD\r\n";

#[test]
fn texts_pictures_and_calls_come_as_a_backup_of_their_own() {
    let (from, dest) = (folder(), folder());
    put(
        from.path(),
        &[
            ("sms-20260101.xml", TEXTS),
            // A later file of the same app holds the same messages again.
            ("sms-20260201.xml", TEXTS),
            ("calls-20260101.xml", CALLS),
            ("ann.vcf", ANN),
        ],
    );
    let files: Vec<_> = fs::read_dir(from.path())
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();

    let made = import(&files, dest.path(), &|_| {}).unwrap();

    assert!(
        made.said
            .starts_with("Imported 1 contact, 2 text messages, 1 picture message, 1 call into "),
        "{}",
        made.said
    );
    let book = book_as_of(&made.folder, None).unwrap();
    assert_eq!(book.threads.len(), 1);
    // The contact's name is found for the number, as in any backup.
    assert_eq!(book.threads[0].who, "Ann Lee (+15550100)");
    let said = &book.threads[0].messages;
    assert_eq!(said.len(), 3);
    assert_eq!(
        said[0].text,
        "Hi 😀\nRow: 7 address=x, date=1, type=1, body=no"
    );
    assert_eq!((said[1].text.as_str(), said[1].me), ("null", true));
    assert_eq!(said[2].text, "Look, sea");
    let (name, at) = &said[2].files[0];
    assert_eq!(name, "beach.jpg");
    assert_eq!(fs::read(at.as_ref().unwrap()).unwrap(), b"jpeg bytes");
    assert!(book.calls[0][1].contains("Missed"), "{:?}", book.calls);

    // It is a whole backup: listed, checked and marked as an import.
    assert_eq!(saved_backups(dest.path()).len(), 1);
    assert!(backup::verify(&made.folder, &|_| {}).is_ok());
    let report = fs::read_to_string(made.folder.join("report.txt")).unwrap();
    assert!(report.contains("not from a phone"), "{report}");
}

#[test]
fn a_google_takeout_comes_with_its_albums_and_dates() {
    let (from, dest) = (folder(), folder());
    let when = |secs: &str| format!(r#"{{"photoTakenTime":{{"timestamp":"{secs}"}}}}"#);
    put(
        from.path(),
        &[
            ("Takeout/Google Photos/Photos from 2020/beach.jpg", "beach"),
            (
                "Takeout/Google Photos/Photos from 2020/beach.jpg.supplemental-metadata.json",
                &when("1590000000"),
            ),
            ("Takeout/Google Photos/Goa/beach.jpg", "beach"),
            (
                "Takeout/Google Photos/Goa/beach.jpg.json",
                &when("1590000000"),
            ),
            ("Takeout/Google Photos/Photos from 2021/dog.jpg", "a dog"),
            ("Takeout/Contacts/All Contacts/All Contacts.vcf", ANN),
            ("Takeout/Contacts/My Contacts/My Contacts.vcf", ANN),
            (
                "Takeout/Calendar/me.ics",
                "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:1\r\nSUMMARY:Dentist\r\nDTSTART:20260105T090000Z\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
            ),
            ("Takeout/archive_browser.html", "<html>"),
        ],
    );

    let made = import(&[from.path().join("Takeout")], dest.path(), &|_| {}).unwrap();

    assert!(
        made.said
            .starts_with("Imported 1 contact, 1 calendar event, 2 photos and videos into "),
        "{}",
        made.said
    );
    assert!(made.said.contains("1 file left out"), "{}", made.said);
    // The copy in the album with a name is the one kept, dated when it was taken.
    let photos = gallery(&made.folder, None, &|_| {}).unwrap().photos;
    let beach = photos
        .iter()
        .find(|p| p.path.ends_with("Goa/beach.jpg"))
        .unwrap();
    assert_eq!(beach.taken.unwrap().year, 2020);
    let book = book_as_of(&made.folder, None).unwrap();
    assert_eq!(book.events[0][0], "Dentist");
    assert!(backup::verify(&made.folder, &|_| {}).is_ok());
}

#[test]
fn an_import_never_changes_a_backup_that_is_there() {
    let (from, dest) = (folder(), folder());
    put(from.path(), &[("ann.vcf", ANN)]);
    let file = [from.path().join("ann.vcf")];
    let first = import(&file, dest.path(), &|_| {}).unwrap();
    let was = files(&first.folder);

    let second = import(&file, dest.path(), &|_| {}).unwrap();

    assert_ne!(first.folder, second.folder);
    assert_eq!(files(&first.folder), was);
    // A backup is not something to import.
    let e = import(std::slice::from_ref(&first.folder), dest.path(), &|_| {}).unwrap_err();
    assert!(e.contains("is a phone backup already"), "{e}");
}

#[test]
fn nothing_to_import_says_so_and_leaves_nothing() {
    let (from, dest) = (folder(), folder());
    put(
        from.path(),
        &[
            ("page.xml", "<note a=\"1\"/>"),
            ("cut.xml", "<smses><sms body=\"a"),
        ],
    );
    for (name, says) in [
        ("page.xml", "There is nothing to import there"),
        ("cut.xml", "Nothing could be read. cut.xml"),
        ("takeout.zip", "Unpack the .zip first"),
        ("photo.txt", "There is nothing to import there"),
    ] {
        let e = import(&[from.path().join(name)], dest.path(), &|_| {}).unwrap_err();
        assert!(e.starts_with(says), "{name}: {e}");
    }
    assert_eq!(fs::read_dir(dest.path()).unwrap().count(), 0);
}

/// Every file below `root` with what it holds.
fn files(root: &Path) -> Vec<(String, Vec<u8>)> {
    let mut all: Vec<_> = disk::walk(root, |_| false)
        .files
        .into_iter()
        .map(|f| (f.rel, fs::read(f.path).unwrap()))
        .collect();
    all.sort();
    all
}
