//! Staged writes and folder walks together, as a backup uses them.

use crate::common::{folder, put};
use phone_backup::disk::{Staged, walk};
use std::fs;

#[test]
fn an_unfinished_copy_is_never_listed_and_the_old_file_survives() {
    let root = folder();
    put(root.path(), &[("files/DCIM/a.jpg", "old")]);
    let dest = root.path().join("files/DCIM/a.jpg");

    let staged = Staged::new(&dest).unwrap();
    fs::write(staged.path(), "ne").unwrap(); // stopped halfway
    let during = walk(root.path(), |_| false);
    drop(staged);

    let rels: Vec<_> = during.files.iter().map(|f| f.rel.as_str()).collect();
    assert_eq!(rels, ["files/DCIM/a.jpg"]);
    assert_eq!(fs::read_to_string(&dest).unwrap(), "old");
    assert_eq!(walk(root.path(), |_| false).files.len(), 1);
}

#[cfg(windows)]
#[test]
fn an_unpackaged_test_run_is_not_the_store_version() {
    assert!(!phone_backup::disk::is_packaged());
}

#[test]
fn two_names_of_one_file_have_one_identity_and_a_copy_has_its_own() {
    let root = folder();
    put(
        root.path(),
        &[("files/a.jpg", "same"), ("files/c.jpg", "same")],
    );
    let (a, b, c) = (
        root.path().join("files/a.jpg"),
        root.path().join("files/b.jpg"),
        root.path().join("files/c.jpg"),
    );
    phone_backup::disk::link(&a, &b).unwrap();

    let id = phone_backup::disk::file_id;
    assert_eq!(id(&a).unwrap(), id(&b).unwrap());
    assert_ne!(id(&a).unwrap(), id(&c).unwrap());
    assert!(id(&root.path().join("files/gone.jpg")).is_err());
}
