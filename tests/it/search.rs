//! Searching every backup at once: plain, locked, and in earlier versions.

use crate::common::{folder, put};
use phone_backup::password;
use phone_backup::search::{Kind, MOST, Words, search};
use std::path::{Path, PathBuf};

fn named(backups: &[(&Path, &str)]) -> Vec<(PathBuf, String)> {
    backups
        .iter()
        .map(|(path, name)| (path.to_path_buf(), name.to_string()))
        .collect()
}

fn sms(texts: &[&str]) -> String {
    texts
        .iter()
        .enumerate()
        .map(|(i, text)| {
            format!("Row: {i} address=+919876543210, date=17672256{i:05}, type=1, body={text}\n")
        })
        .collect()
}

#[test]
fn one_search_looks_in_every_backup() {
    let dir = folder();
    let (old, new) = (dir.path().join("Old_1"), dir.path().join("New_2"));
    put(
        &old,
        &[
            ("data/sms.txt", &sms(&["The invoice is paid", "Hello"])),
            ("files/Documents/Invoice March.pdf", "x"),
        ],
    );
    put(
        &new,
        &[(
            "data/contacts.txt",
            "Row: 0 contact_id=1, mimetype=vnd.android.cursor.item/phone_v2, display_name=Invoice Desk, data1=+91 98765 43210\n",
        )],
    );
    let backups = named(&[(&old, "Old"), (&new, "New")]);

    let found = search(&backups, &Words::of("INVOICE"), &|_| {});

    let kinds = |n: usize| -> Vec<Kind> { found.places[n].hits.iter().map(|h| h.kind).collect() };
    assert_eq!(found.places.len(), 2);
    assert_eq!(kinds(0), [Kind::Message, Kind::File]);
    assert_eq!(kinds(1), [Kind::Contact]);
    let file = &found.places[0].hits[1];
    assert_eq!(file.details, "files/Documents");
    assert!(file.file.as_ref().unwrap().is_file());
    assert!(found.locked.is_empty() && found.unread.is_empty());

    // The number is found as it is typed, not only as it is kept.
    let found = search(&backups, &Words::of("98765-43210"), &|_| {});
    assert_eq!(found.places.len(), 2);
}

#[test]
fn what_only_an_earlier_version_had_is_found_there_once() {
    let dir = folder();
    let root = dir.path().join("Phone_1");
    let run = |body: &str| format!(r#"{{"when":{body},"finished":true,"how":"USB"}}"#);
    put(
        &root,
        &[
            ("data/sms.txt", &sms(&["Still here: beach"])),
            // Two later runs: the first replaced the messages, the second changed nothing.
            ("history/2026-01-01_100000/run.json", &run("1,\"seq\":1")),
            (
                "history/2026-01-02_100000/data/sms.txt",
                &sms(&["Still here: beach", "Deleted since: beach house"]),
            ),
            (
                "history/2026-01-02_100000/run.json",
                &run("2,\"seq\":2,\"replaced\":[{\"path\":\"data/sms.txt\",\"size\":1}]"),
            ),
            ("history/2026-01-03_100000/run.json", &run("3,\"seq\":3")),
        ],
    );

    let found = search(&named(&[(&root, "Phone")]), &Words::of("beach"), &|_| {});

    let hits = &found.places[0].hits;
    assert_eq!(hits.len(), 2, "{hits:?}");
    assert_eq!(hits[0].version, None);
    assert!(hits[1].details.contains("beach house"));
    assert_eq!(hits[1].version.as_deref(), Some("2026-01-01_100000"));
}

#[test]
fn a_locked_backup_is_named_and_the_others_are_searched() {
    let dir = folder();
    let (locked, open) = (dir.path().join("Locked_1"), dir.path().join("Open_2"));
    put(&open, &[("data/sms.txt", &sms(&["Secret plan"]))]);
    std::fs::create_dir_all(locked.join("data")).unwrap();
    password::set_password(&locked, "pw", password::Scope::Data).unwrap();
    let texts = sms(&["Secret plan"]);
    phone_backup::store::write_file(&locked, &locked.join("data/sms.txt"), texts.as_bytes())
        .unwrap();
    let backups = named(&[(&locked, "Mum"), (&open, "Dad")]);
    assert_eq!(
        search(&backups, &Words::of("secret"), &|_| {}).places.len(),
        2
    );

    password::forget(&locked);
    let found = search(&backups, &Words::of("secret"), &|_| {});

    assert_eq!(found.locked, ["Mum"]);
    assert_eq!(found.places.len(), 1);
    assert_eq!(found.places[0].name, "Dad");
}

#[test]
fn a_common_word_lists_the_newest_and_says_how_many_more() {
    let dir = folder();
    let texts: Vec<String> = (0..MOST + 5).map(|n| format!("ok {n}")).collect();
    let texts: Vec<&str> = texts.iter().map(String::as_str).collect();
    let root = dir.path().join("Phone_1");
    put(&root, &[("data/sms.txt", &sms(&texts))]);

    let found = search(&named(&[(&root, "Phone")]), &Words::of("ok"), &|_| {});

    let place = &found.places[0];
    assert_eq!((place.hits.len(), place.more), (MOST, 5));
    assert!(place.hits[0].details.ends_with(&format!("ok {}", MOST + 4)));
}
