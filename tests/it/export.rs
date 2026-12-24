//! Exports and the Read page on whole backups: data files, sealed files and photos together.

use crate::common::{folder, put};
use phone_backup::export::{EXPORTS, book_as_of, export};
use phone_backup::job::JobError;
use phone_backup::{password, store};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

const NASTY: &str = "Hi, \"you\"\nline two 😀 <script>alert(1)</script> & done";

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// A backup with one contact, one call and two texts with that contact.
fn small_backup(root: &Path) {
    put(
        root,
        &[
            (
                "data/contacts.txt",
                "Row: 0 contact_id=1, mimetype=vnd.android.cursor.item/phone_v2, display_name=Ann \"A\" Lee, data1=+1 555 0100\n",
            ),
            (
                "data/call_log.txt",
                "Row: 0 number=+15550100, name=NULL, date=1767225600000, duration=61, type=1\n",
            ),
            (
                "data/sms.txt",
                &format!(
                    "Row: 0 address=+15550100, date=1767225600000, type=1, body={NASTY}\n\
                     Row: 1 address=+15550100, date=1767225660000, type=2, body=Ok 👍\n"
                ),
            ),
            // The phone answers "No result found." for an empty calendar.
            ("data/calendar.txt", "No result found.\n"),
        ],
    );
}

#[test]
fn exports_a_whole_backup() {
    let root = folder();
    small_backup(root.path());

    let said = export(root.path(), &|_| {}).unwrap();

    assert!(
        said.starts_with("Exported contacts, call history, messages to "),
        "{said}"
    );
    let out = root.path().join(EXPORTS);
    for name in [
        "contacts.csv",
        "contacts.html",
        "calls.csv",
        "calls.html",
        "messages.csv",
        "messages.html",
        "messages.txt",
    ] {
        assert!(out.join(name).is_file(), "{name}");
    }
    // An empty calendar makes no calendar file.
    assert!(!out.join("calendar.ics").exists());
    assert!(read(&out.join("messages.txt")).contains("== Ann \"A\" Lee (+15550100) =="));
    assert!(
        read(&out.join("calls.csv")).contains(",'+15550100,\"Ann \"\"A\"\" Lee\",Incoming,1:01")
    );
}

#[test]
fn the_messages_page_shows_each_text_safely_under_its_contact() {
    let root = folder();
    small_backup(root.path());

    export(root.path(), &|_| {}).unwrap();

    let html = read(&root.path().join(EXPORTS).join("messages.html"));
    assert!(html.starts_with("<!doctype html>"), "{html}");
    assert!(html.contains("<meta charset=\"utf-8\">"));
    // One conversation, headed by the contact's name and number.
    assert_eq!(html.matches("<section>").count(), 1, "{html}");
    assert_eq!(html.matches("</section>").count(), 1, "{html}");
    assert!(html.contains("Ann &quot;A&quot; Lee"), "{html}");
    // The text arrives as words, never as markup the browser would run.
    assert!(!html.contains("<script>alert(1)"), "{html}");
    assert!(
        html.contains(
            "Hi, &quot;you&quot;\nline two 😀 &lt;script&gt;alert(1)&lt;/script&gt; &amp; done"
        ),
        "{html}"
    );
    // The reply is drawn as the phone owner's own message.
    assert!(html.contains("<div class=\"msg me\">"), "{html}");
    assert!(html.contains("Ok 👍"), "{html}");
    assert_eq!(html.matches("<div class=\"msg").count(), 2, "{html}");
}

#[test]
fn an_export_removes_files_left_from_an_earlier_one() {
    let root = folder();
    small_backup(root.path());
    put(
        root.path(),
        &[("exports/calendar.ics", "BEGIN:VCALENDAR old")],
    );

    export(root.path(), &|_| {}).unwrap();

    assert!(!root.path().join(EXPORTS).join("calendar.ics").exists());
}

#[test]
fn a_file_that_cannot_be_written_does_not_stop_the_others() {
    let root = folder();
    small_backup(root.path());
    // A folder where messages.csv goes: like a file another program holds open, it can not
    // be replaced.
    fs::create_dir_all(root.path().join(EXPORTS).join("messages.csv")).unwrap();

    let said = export(root.path(), &|_| {}).unwrap_err().to_string();

    assert!(said.contains("Cannot write messages.csv"), "{said}");
    assert!(
        said.starts_with("Exported contacts, call history to "),
        "{said}"
    );
    let out = root.path().join(EXPORTS);
    assert!(out.join("messages.txt").is_file());
    assert!(out.join("calls.csv").is_file());
}

#[test]
fn an_export_never_leaves_side_files() {
    let root = folder();
    small_backup(root.path());
    put(root.path(), &[("files/DCIM/a.jpg", "photo")]);

    export(root.path(), &|_| {}).unwrap();

    let mut names: Vec<String> = fs::read_dir(root.path().join(EXPORTS))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            "calls.csv",
            "calls.html",
            "contacts.csv",
            "contacts.html",
            "messages.csv",
            "messages.html",
            "messages.txt",
            "photos"
        ]
    );
}

/// Two events, as rows of calendar.txt.
const EVENTS: &str = "Row: 0 title=Gym, dtstart=1767225600000, dtend=1767229200000, allDay=0, eventLocation=NULL, description=NULL, rrule=NULL\nRow: 1 title=Bank, dtstart=1767312000000, dtend=1767315600000, allDay=0, eventLocation=NULL, description=NULL, rrule=NULL\n";

#[test]
fn an_export_with_nothing_new_leaves_its_files_as_they_are() {
    let root = folder();
    small_backup(root.path());
    put(root.path(), &[("data/calendar.txt", EVENTS)]);
    let first = export(root.path(), &|_| {}).unwrap();
    let files: Vec<PathBuf> = fs::read_dir(root.path().join(EXPORTS))
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(files.len(), 8, "{files:?}");
    // Not 1970: FAT and exFAT drives keep no time before 1980.
    let long_ago = UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    for file in &files {
        let file = fs::File::options().write(true).open(file).unwrap();
        file.set_modified(long_ago).unwrap();
    }

    let again = export(root.path(), &|_| {}).unwrap();

    assert_eq!(again, first);
    for file in &files {
        let when = fs::metadata(file).unwrap().modified().unwrap();
        assert_eq!(when, long_ago, "saved again: {}", file.display());
    }
}

#[test]
fn an_export_that_is_not_byte_for_byte_the_same_is_written_again() {
    let root = folder();
    small_backup(root.path());
    export(root.path(), &|_| {}).unwrap();
    let page = root.path().join(EXPORTS).join("messages.html");
    let whole = fs::read(&page).unwrap();
    let mut damaged = whole.clone();
    *damaged.last_mut().unwrap() ^= 1;
    let cut = whole[..whole.len() - 1].to_vec();
    let longer = [whole.as_slice(), b"\n"].concat();

    for changed in [damaged, cut, longer] {
        fs::write(&page, changed).unwrap();

        export(root.path(), &|_| {}).unwrap();

        assert_eq!(fs::read(&page).unwrap(), whole);
    }
}

/// Exports [`EVENTS`], gives the two events in calendar.ics the stamps `stamps`, and exports
/// again. Returns the calendar's text before and after the second export.
fn exported_over_stamps(stamps: [&str; 2]) -> (String, String) {
    let root = folder();
    put(root.path(), &[("data/calendar.txt", EVENTS)]);
    export(root.path(), &|_| {}).unwrap();
    let ics = root.path().join(EXPORTS).join("calendar.ics");
    let mut stamps = stamps.into_iter();
    let before: String = read(&ics)
        .split_inclusive("\r\n")
        .map(|line| match line.starts_with("DTSTAMP:") {
            true => format!("DTSTAMP:{}\r\n", stamps.next().unwrap()),
            false => line.to_string(),
        })
        .collect();
    assert_eq!(stamps.next(), None);
    fs::write(&ics, &before).unwrap();

    export(root.path(), &|_| {}).unwrap();

    (before, read(&ics))
}

#[test]
fn a_calendar_export_that_differs_only_in_when_it_was_made_is_kept() {
    let (before, after) = exported_over_stamps(["20260102T030405Z"; 2]);

    assert_eq!(after, before);
}

#[test]
fn a_calendar_export_with_a_broken_stamp_is_written_again() {
    for stamps in [
        ["20261302T030405Z"; 2],
        ["20260102T250405Z"; 2],
        ["20260102 030405Z"; 2],
        ["20260102T0304050"; 2],
        ["00000102T030405Z"; 2],
        // Still to come: the computer's clock was wrong.
        ["99990102T030405Z"; 2],
        // All events of one export have the same stamp.
        ["20260102T030405Z", "20260102T030406Z"],
        ["20260102T030405Z", "20261302T030405Z"],
    ] {
        let (_, after) = exported_over_stamps(stamps);

        for stamp in stamps {
            assert!(!after.contains(stamp), "{stamps:?}: {after}");
        }
    }
}

/// A link to a file that holds just what the export would write is replaced by a file, as before:
/// the export would otherwise be gone with a file outside the backup.
#[test]
fn an_export_file_that_is_a_link_is_replaced_by_a_file() {
    let (root, outside) = (folder(), folder());
    small_backup(root.path());
    export(root.path(), &|_| {}).unwrap();
    let csv = root.path().join(EXPORTS).join("contacts.csv");
    let same = outside.path().join("same.csv");
    fs::rename(&csv, &same).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&same, &csv).unwrap();
    // Windows makes such links only in its developer mode or for an administrator.
    #[cfg(windows)]
    if std::os::windows::fs::symlink_file(&same, &csv).is_err() {
        return;
    }

    export(root.path(), &|_| {}).unwrap();

    assert!(fs::symlink_metadata(&csv).unwrap().is_file());
    assert_eq!(read(&csv), read(&same));
}

#[test]
fn a_locked_backup_asks_for_its_password_before_exporting() {
    let root = folder();
    let root = root.path();
    fs::create_dir_all(root.join("data")).unwrap();
    password::set_password(root, "pw", password::Scope::Data).unwrap();
    let sms = "Row: 0 address=+15550100, date=1767225600000, type=1, body=Secret\n";
    store::write_file(root, &root.join("data/sms.txt"), sms.as_bytes()).unwrap();
    put(root, &[("files/DCIM/a.jpg", "photo")]);
    password::forget(root);

    let said = export(root, &|_| {});

    assert_eq!(said, Err(JobError::Locked));
    assert!(!root.join(EXPORTS).join("photos").exists());
}

#[test]
fn a_damaged_sealed_data_file_is_an_error_not_missing_data() {
    let root = folder();
    let root = root.path();
    small_backup(root);
    password::set_password(root, "pw", password::Scope::Data).unwrap();
    let sms = "Row: 0 address=+15550100, date=1767225600000, type=1, body=Hi\n";
    let sealed = store::write_file(root, &root.join("data/sms.txt"), sms.as_bytes()).unwrap();
    // Sealing the new copy took out the plain one that small_backup made.
    assert!(!root.join("data/sms.txt").exists());
    let mut bytes = fs::read(&sealed).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 1;
    fs::write(&sealed, bytes).unwrap();

    let said = export(root, &|_| {});
    password::forget(root);

    let said = said.unwrap_err().to_string();
    assert!(said.contains("Cannot read"), "{said}");
    assert!(said.contains("sms.txt"), "{said}");
    assert!(!root.join(EXPORTS).join("messages.csv").exists());
}

#[test]
fn a_damaged_calendar_json_keeps_the_last_calendar_export() {
    let root = folder();
    let root = root.path();
    small_backup(root);
    let row = "Row: 0 title=Gym off, dtstart=1767225600000, dtend=NULL, allDay=0, eventLocation=NULL, description=NULL, rrule=NULL\n";
    put(
        root,
        &[
            ("data/calendar.txt", row),
            // Cut off part way: it reads, but its cancelled mark cannot be trusted.
            ("data/calendar.json", r#"[{"title":"Gym off","deleted":"1""#),
            ("exports/calendar.ics", "BEGIN:VCALENDAR old"),
        ],
    );

    let said = export(root, &|_| {}).unwrap_err().to_string();

    assert!(said.contains("calendar.json is damaged"), "{said}");
    assert!(said.contains("contacts"), "{said}");
    assert_eq!(
        read(&root.join(EXPORTS).join("calendar.ics")),
        "BEGIN:VCALENDAR old"
    );
}

#[test]
fn an_unreadable_calendar_json_keeps_the_last_calendar_export() {
    let root = folder();
    let root = root.path();
    small_backup(root);
    let row = "Row: 0 title=Gym off, dtstart=1767225600000, dtend=NULL, allDay=0, eventLocation=NULL, description=NULL, rrule=NULL\n";
    put(
        root,
        &[
            ("data/calendar.txt", row),
            ("exports/calendar.ics", "BEGIN:VCALENDAR old"),
        ],
    );
    // A folder where calendar.json goes: it is there but cannot be read, so the deleted and
    // cancelled marks it holds are unknown.
    fs::create_dir_all(root.join("data/calendar.json")).unwrap();

    let said = export(root, &|_| {}).unwrap_err().to_string();

    assert!(said.contains("Cannot read"), "{said}");
    assert!(said.contains("calendar.json"), "{said}");
    assert_eq!(
        read(&root.join(EXPORTS).join("calendar.ics")),
        "BEGIN:VCALENDAR old"
    );
}

#[test]
fn an_unreadable_mms_txt_keeps_the_last_messages_export() {
    let root = folder();
    let root = root.path();
    small_backup(root);
    put(
        root,
        &[("exports/messages.txt", "old, with picture messages")],
    );
    // A folder where mms.txt goes: it is there but cannot be read.
    fs::create_dir_all(root.join("data/mms.txt")).unwrap();

    let said = export(root, &|_| {}).unwrap_err().to_string();

    assert!(said.contains("Cannot read"), "{said}");
    assert!(said.contains("mms.txt"), "{said}");
    assert_eq!(
        read(&root.join(EXPORTS).join("messages.txt")),
        "old, with picture messages"
    );
}

#[test]
fn reads_and_exports_a_protected_backup() {
    let root = folder();
    let root = root.path();
    let data = root.join("data");
    fs::create_dir_all(data.join("mms")).unwrap();
    password::set_password(root, "pw", password::Scope::Data).unwrap();
    let sms = "Row: 0 address=+15550100, date=1767225600000, type=1, body=Secret hello\n";
    store::write_file(root, &data.join("sms.txt"), sms.as_bytes()).unwrap();
    let mms = "Row: 0 _id=7, date=1767225600, msg_box=1, sub=NULL\n\nParts:\nRow: 0 _id=9, mid=7, ct=image/jpeg, cl=pic.jpg, text=NULL\n\nAddresses:\nRow: 0 msg_id=7, address=+15550100, type=137\n";
    store::write_file(root, &data.join("mms.txt"), mms.as_bytes()).unwrap();
    store::write_file(root, &data.join("mms").join("9_pic.jpg"), b"jpeg bytes").unwrap();
    assert!(!data.join("sms.txt").exists());

    let book = book_as_of(root, None).unwrap();
    let said: Vec<&str> = book.threads[0]
        .messages
        .iter()
        .map(|m| m.text.as_str())
        .collect();
    assert!(said.contains(&"Secret hello"), "{said:?}");
    // The attachment is found sealed, and opens as a plain copy outside the backup.
    let file = book.threads[0]
        .messages
        .iter()
        .flat_map(|m| m.files.iter())
        .find_map(|f| f.1.clone())
        .unwrap();
    assert!(store::is_sealed(&file));
    let opened = store::open_copy(&file, |_| Ok(())).unwrap();
    let copy = opened.path;
    assert!(!copy.starts_with(root));
    assert_eq!(opened.folder.as_deref(), copy.parent());
    assert_eq!(fs::read(&copy).unwrap(), b"jpeg bytes");
    assert_eq!(copy.file_name().unwrap(), "9_pic.jpg");

    let said = export(root, &|_| {}).unwrap();
    assert!(said.contains("password does not protect them"), "{said}");
    assert!(read(&root.join(EXPORTS).join("messages.txt")).contains("Secret hello"));

    password::forget(root);
    assert_eq!(book_as_of(root, None).err(), Some(JobError::Locked));
}

#[test]
fn changing_an_exported_photo_leaves_the_backup_as_it_was() {
    let root = folder();
    put(root.path(), &[("files/DCIM/a.jpg", "photo")]);
    export(root.path(), &|_| {}).unwrap();
    let exported = phone_backup::disk::walk(&root.path().join(EXPORTS), |_| false).files;
    assert_eq!(exported.len(), 1);

    let mut file = fs::File::options()
        .append(true)
        .open(&exported[0].path)
        .unwrap();
    file.write_all(b" edited in Paint").unwrap();

    assert_eq!(read(&root.path().join("files/DCIM/a.jpg")), "photo");
}

#[test]
fn reads_a_backup_for_the_read_page() {
    let root = folder();
    let root = root.path();
    fs::create_dir_all(root.join("data")).unwrap();
    assert!(book_as_of(root, None).is_err());
    let start = 1_767_225_600_000i64;
    let calendar = format!(
        "Row: 0 title=Old, dtstart=1000, dtend=NULL, allDay=0, eventLocation=NULL, description=NULL, rrule=NULL\n\
         Row: 1 title=NULL, dtstart={start}, dtend=NULL, allDay=1, eventLocation=Home, description=Line\nmore, rrule=FREQ=YEARLY\n"
    );
    put(
        root,
        &[
            (
                "data/contacts.txt",
                "Row: 0 contact_id=1, mimetype=vnd.android.cursor.item/phone_v2, display_name=zed, data1=+91 98765 43210\n\
                 Row: 1 contact_id=2, mimetype=vnd.android.cursor.item/email_v2, display_name=Ann, data1=a@b.c\n",
            ),
            (
                "data/sms.txt",
                "Row: 0 address=VM-HDFCBK, date=3000, type=1, body=Paid\n\
                 Row: 1 address=AX-AMAZON, date=1000, type=1, body=Sale\n\
                 Row: 2 address=+919876543210, date=2000, type=2, body=Hi\n\
                 Row: 3 address=09876543210, date=1500, type=1, body=Hello\nthere\n",
            ),
            (
                "data/call_log.txt",
                "Row: 0 number=NULL, name=NULL, date=1000, duration=0, type=3\n\
                 Row: 1 number=+919876543210, name=NULL, date=2000, duration=61, type=1\n",
            ),
            ("data/calendar.txt", &calendar),
        ],
    );

    let b = book_as_of(root, None).unwrap();

    // Senders with no digits stay apart, and the newest conversation comes first.
    let who: Vec<_> = b.threads.iter().map(|t| t.who.as_str()).collect();
    assert_eq!(who, ["VM-HDFCBK", "zed (+919876543210)", "AX-AMAZON"]);
    // The same number written two ways is one conversation, oldest message first.
    let chat = &b.threads[1].messages;
    assert_eq!((chat[0].me, chat[0].text.as_str()), (false, "Hello\nthere"));
    assert_eq!((chat[1].me, chat[1].text.as_str()), (true, "Hi"));
    assert_eq!(b.contacts[0], ["Ann", "a@b.c"]);
    assert_eq!(b.contacts[1], ["zed", "+91 98765 43210"]);
    assert!(b.calls[0][0].starts_with("zed"));
    assert!(b.calls[0][1].ends_with(", Incoming, 1:01"));
    assert_eq!(b.calls[1][0], "Private number");
    assert_eq!(
        b.events[0],
        ["No title", "2026-01-01, all day, Home, Repeats, Line more"]
    );
    assert_eq!(b.events[1][0], "Old");
}

#[test]
fn the_read_page_leaves_out_cancelled_events() {
    let root = folder();
    let row = |i: usize, title: &str| {
        format!(
            "Row: {i} title={title}, dtstart=1767225600000, dtend=NULL, allDay=0, eventLocation=NULL, description=NULL, rrule=NULL\n"
        )
    };
    put(
        root.path(),
        &[
            ("data/calendar.txt", &(row(0, "Gym") + &row(1, "Gym off"))),
            (
                "data/calendar.json",
                r#"[{"title":"Gym","dtstart":"1767225600000","allDay":"0"},{"title":"Gym off","dtstart":"1767225600000","allDay":"0","eventStatus":"2"}]"#,
            ),
        ],
    );

    let b = book_as_of(root.path(), None).unwrap();

    let titles: Vec<_> = b.events.iter().map(|e| e[0].as_str()).collect();
    assert_eq!(titles, ["Gym"]);
}

#[test]
fn reads_and_exports_picture_messages() {
    let root = folder();
    let root = root.path();
    let mms = "Row: 0 _id=1, date=1000, msg_box=1, sub=NULL\n\
               Row: 1 _id=2, date=3000, msg_box=2, sub=Trip\n\
               \nParts:\n\
               Row: 0 _id=8, mid=1, ct=application/smil, cl=NULL, text=<smil/>\n\
               Row: 1 _id=9, mid=1, ct=image/jpeg, cl=pic.jpg, text=NULL\n\
               Row: 2 _id=10, mid=1, ct=text/plain, cl=NULL, text=Two\nlines\n\
               Row: 3 _id=11, mid=2, ct=video/mp4, cl=NULL, text=NULL\n\
               \nAddresses:\n\
               Row: 0 msg_id=1, address=+919876543210, type=137\n\
               Row: 1 msg_id=1, address=+1000, type=151\n\
               No result found.\n\
               Row: 0 msg_id=2, address=insert-address-token, type=137\n\
               Row: 1 msg_id=2, address=+919876543210, type=151\n";
    put(
        root,
        &[
            ("data/mms/9_pic.jpg", "x"),
            (
                "data/sms.txt",
                "Row: 0 address=+919876543210, date=2000000, type=1, body=Later\n",
            ),
            // adb on Windows ends each line with \r\n.
            ("data/mms.txt", &mms.replace('\n', "\r\n")),
        ],
    );

    let b = book_as_of(root, None).unwrap();

    // Dates in seconds sort among text messages in ms, in one conversation with the texts.
    assert_eq!(b.threads.len(), 1);
    let chat = &b.threads[0].messages;
    assert_eq!(chat.len(), 3);
    assert_eq!(chat[0].text, "Two\nlines");
    assert!(!chat[0].me);
    assert_eq!(chat[0].files.len(), 1);
    assert_eq!(chat[0].files[0].0, "pic.jpg");
    assert!(chat[0].files[0].1.as_ref().unwrap().ends_with("9_pic.jpg"));
    assert_eq!(chat[1].text, "Later");
    // No text: the subject shows. Not saved: the name shows without a file.
    assert_eq!(chat[2].text, "Trip");
    assert!(chat[2].me);
    assert_eq!(chat[2].files, [("Attachment".to_string(), None)]);
    // The export lists picture messages too, naming each attachment.
    export(root, &|_| {}).unwrap();
    let txt = read(&root.join(EXPORTS).join("messages.txt"));
    assert!(
        txt.contains("Them: Two\r\n    lines\r\n    [pic.jpg]\r\n"),
        "{txt}"
    );
    assert!(txt.contains("Me: Trip\r\n    [Attachment]\r\n"), "{txt}");
    assert_eq!(
        txt.matches(" Them: ").count() + txt.matches(" Me: ").count(),
        3
    );
}

#[test]
fn picture_messages_from_before_part_ids_were_saved_still_read() {
    let root = folder();
    let mms = "Row: 0 _id=1, date=1000, msg_box=1, sub=NULL\n\
               \nParts:\n\
               Row: 0 mid=1, ct=image/jpeg, cl=pic.jpg, text=NULL\n\
               \nAddresses:\n\
               Row: 0 msg_id=1, address=+919876543210, type=137\n";
    put(
        root.path(),
        &[("data/mms/9_pic.jpg", "x"), ("data/mms.txt", mms)],
    );

    let b = book_as_of(root.path(), None).unwrap();

    assert_eq!(
        b.threads[0].messages[0].files,
        [("pic.jpg".to_string(), None)]
    );
}

const ONE_PICTURE: &str = "Row: 0 _id=1, date=1000, msg_box=1, sub=NULL\n\
                           \nParts:\n\
                           Row: 0 _id=9, mid=1, ct=image/jpeg, cl=pic.jpg, text=NULL\n\
                           \nAddresses:\n\
                           Row: 0 msg_id=1, address=+919876543210, type=137\n";

#[test]
fn an_attachment_listed_for_its_message_is_shown() {
    let root = folder();
    put(
        root.path(),
        &[
            ("data/mms/9_pic.jpg", "x"),
            ("data/mms/parts.txt", "9\t1\t1000\t1\t9_pic.jpg\n"),
            ("data/mms.txt", ONE_PICTURE),
        ],
    );

    let b = book_as_of(root.path(), None).unwrap();

    let file = &b.threads[0].messages[0].files[0];
    assert!(file.1.as_ref().unwrap().ends_with("9_pic.jpg"), "{file:?}");
}

#[test]
fn an_attachment_saved_for_another_message_is_named_as_not_saved() {
    let root = folder();
    put(
        root.path(),
        &[
            ("data/mms/9_pic.jpg", "x"),
            ("data/mms/parts.txt", "9\t5\t500\t1\t9_pic.jpg\n"),
            ("data/mms.txt", ONE_PICTURE),
        ],
    );

    let b = book_as_of(root.path(), None).unwrap();
    export(root.path(), &|_| {}).unwrap();

    assert_eq!(
        b.threads[0].messages[0].files,
        [("pic.jpg (not saved)".to_string(), None)]
    );
    let txt = read(&root.path().join(EXPORTS).join("messages.txt"));
    assert!(txt.contains("[pic.jpg (not saved)]"), "{txt}");
}

#[test]
fn a_damaged_renamed_list_is_an_export_problem_not_no_photos() {
    let root = folder();
    put(root.path(), &[("files/DCIM/a.jpg", "photo")]);
    // A folder where the renamed list goes: it is there but cannot be read.
    fs::create_dir_all(root.path().join("renamed.txt")).unwrap();

    let said = export(root.path(), &|_| {}).unwrap_err().to_string();

    assert!(said.contains("Photos and videos were not sorted"), "{said}");
    assert!(said.contains("renamed.txt"), "{said}");
}

#[test]
fn a_photo_that_cannot_be_read_is_reported_by_the_export() {
    let root = folder();
    let root = root.path();
    fs::create_dir_all(root.join("files/DCIM")).unwrap();
    password::set_password(root, "pw", password::Scope::All).unwrap();
    store::write_file(root, &root.join("files/DCIM/a.jpg"), b"photo one").unwrap();
    let sealed = store::write_file(root, &root.join("files/DCIM/b.jpg"), b"photo two").unwrap();
    let bytes = fs::read(&sealed).unwrap();
    fs::write(&sealed, &bytes[..bytes.len() - 3]).unwrap();

    let said = export(root, &|_| {});
    password::forget(root);

    let said = said.unwrap_err().to_string();
    // The good photo is exported; the damaged one is named, never dropped without a word.
    assert!(said.contains("1 file could not be copied"), "{said}");
    assert!(said.contains("b.jpg"), "{said}");
    assert!(root.join(EXPORTS).join("photos").is_dir());
}

#[test]
fn the_read_page_leaves_out_the_calendar_and_says_so_when_calendar_json_is_damaged() {
    let root = folder();
    let root = root.path();
    small_backup(root);
    let row = "Row: 0 title=Gym off, dtstart=1767225600000, dtend=NULL, allDay=0, eventLocation=NULL, description=NULL, rrule=NULL\n";
    put(
        root,
        &[
            ("data/calendar.txt", row),
            // Two items for one row: its deleted mark cannot be trusted.
            (
                "data/calendar.json",
                r#"[{"title":"Gym off","deleted":"1"},{"title":"Other"}]"#,
            ),
        ],
    );

    let b = book_as_of(root, None).unwrap();

    assert!(b.events.is_empty());
    let note = b.note.expect("a note about the calendar");
    assert!(note.contains("calendar.json is damaged"), "{note}");
    assert_eq!(b.threads.len(), 1);
}

#[test]
fn a_backup_with_only_a_damaged_calendar_says_why_it_shows_nothing() {
    let root = folder();
    let root = root.path();
    let row = "Row: 0 title=Gym off, dtstart=1767225600000, dtend=NULL, allDay=0, eventLocation=NULL, description=NULL, rrule=NULL\n";
    put(
        root,
        &[("data/calendar.txt", row), ("data/calendar.json", "[]")],
    );

    let said = book_as_of(root, None).err().unwrap().to_string();

    assert!(said.contains("calendar.json is damaged"), "{said}");
}
