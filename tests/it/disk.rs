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

/// The lock another computer's run leaves in the backup folder `root`, taken a minute ago.
fn locked_elsewhere(root: &std::path::Path) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    fs::write(
        root.join(".phone-backup-lock.part"),
        format!(
            "Phone Backup is using this backup folder.\npid 4242\ncomputer OTHER-PC-7\nsince {}\n",
            now - 60
        ),
    )
    .unwrap();
}

/// Every job that changes a backup waits while another computer's run holds its folder.
#[test]
fn a_job_that_changes_a_backup_waits_while_another_computer_holds_it() {
    use phone_backup::{export, library, password, tools};
    let refused = |what: &str, said: Result<String, String>| {
        let err = said.expect_err(what);
        assert!(err.contains("OTHER-PC-7"), "{what}: {err}");
    };
    let dir = folder();
    let root = dir.path().join("Pixel");
    put(
        &root,
        &[
            ("files/DCIM/a.jpg", "photo"),
            ("data/contacts.vcf", "BEGIN:VCARD\nFN:A\nTEL:1\nEND:VCARD\n"),
        ],
    );
    phone_backup::backup::update_sums(&root, &[], &[root.join("files/DCIM/a.jpg")], &|_| {})
        .unwrap();
    locked_elsewhere(&root);

    refused(
        "set a password",
        password::set_password(&root, "pw", password::Scope::Data).map(|()| String::new()),
    );
    refused(
        "export",
        export::export(&root, &|_| {}).map_err(String::from),
    );
    refused(
        "rename",
        library::rename_backup(&root, "Mum").map(|_| String::new()),
    );
    refused("merge contacts", tools::merge_contacts(&root));
    refused("unmerge contacts", tools::unmerge_contacts(&root));
    refused(
        "delete copies",
        tools::delete_copies(&root, &[]).map_err(String::from),
    );
    refused(
        "HEIC to JPG",
        tools::heic_to_jpg(&root, &|_| {}).map_err(String::from),
    );
    assert!(root.exists());
    assert!(!root.join("exports").exists());

    // Free again, a rename takes the lock along and leaves none behind.
    fs::remove_file(root.join(".phone-backup-lock.part")).unwrap();
    let renamed = library::rename_backup(&root, "Mum").unwrap();
    assert!(!renamed.join(".phone-backup-lock.part").exists());
}
