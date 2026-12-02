//! A backup folder as the other features read it: checksums and Verify, a password that seals
//! the files, and the lists restore and the tools take from it.

use crate::common::{folder, put};
use phone_backup::backup::{CHECKSUMS, load_sums, update_sums, verify};
use phone_backup::password::{Scope, forget, set_password};
use phone_backup::restore::saved_apps;
use phone_backup::store::{needs_password, write_file};
use std::fs;
use std::path::{Path, PathBuf};

fn quiet(_: phone_backup::job::Msg) {}

/// Every file of a backup at `root`, as full paths, for `update_sums`.
fn every(root: &Path, rels: &[&str]) -> Vec<PathBuf> {
    rels.iter().map(|r| root.join(r)).collect()
}

#[test]
fn verify_finds_a_copy_changed_after_the_backup() {
    let dir = folder();
    let root = dir.path();
    let files = ["files/DCIM/a.jpg", "files/Docs/b.txt"];
    put(root, &[(files[0], "photo"), (files[1], "text")]);
    update_sums(root, &[], &every(root, &files), &quiet).unwrap();
    assert!(verify(root, &quiet).unwrap().starts_with("All "));

    fs::write(root.join(files[1]), "changed").unwrap();
    let said = verify(root, &quiet).unwrap_err();
    assert!(said.starts_with("1 file is changed"), "{said}");
    assert!(said.contains("files/Docs/b.txt"), "{said}");
}

#[test]
fn a_checksum_file_written_on_another_computer_is_read() {
    let dir = folder();
    let root = dir.path();
    put(root, &[("files/a.txt", "abc")]);
    // sha256sum in binary mode, with Windows line ends.
    let sum = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    fs::write(root.join(CHECKSUMS), format!("{sum} *files/a.txt\r\n")).unwrap();
    assert_eq!(load_sums(root).unwrap()["files/a.txt"], sum);
    assert!(verify(root, &quiet).unwrap().starts_with("All "));
}

#[test]
fn sealed_copies_of_one_photo_are_found_as_duplicates() {
    let dir = folder();
    let root = dir.path();
    fs::create_dir_all(root.join("files/DCIM")).unwrap();
    set_password(root, "pw", Scope::All).unwrap();
    write_file(root, &root.join("files/DCIM/a.jpg"), b"photo bytes").unwrap();
    write_file(root, &root.join("files/DCIM/b.jpg"), b"photo bytes").unwrap();
    write_file(root, &root.join("files/DCIM/c.jpg"), b"other bytes").unwrap();
    // Each sealed copy has its own bytes; the photos inside are what match.
    let dupes = phone_backup::tools::duplicates(root, &|_| {}).unwrap();
    assert_eq!(dupes.len(), 1);
    assert_eq!(dupes[0].len(), 2);
    forget(root);
}

#[test]
fn a_sealed_app_is_listed_for_restore() {
    let dir = folder();
    let root = dir.path();
    fs::create_dir_all(root.join("apps/com.x")).unwrap();
    set_password(root, "pw", Scope::All).unwrap();
    write_file(root, &root.join("apps/com.x/base.apk"), b"apk").unwrap();
    let apps = saved_apps(root).unwrap();
    assert_eq!(apps.len(), 1);
    assert_eq!(apps[0].1, [root.join("apps/com.x/base.apk.pbenc")]);
    forget(root);
}

#[test]
fn a_forgotten_password_is_asked_for_again_only_where_it_seals() {
    let all = folder();
    set_password(all.path(), "pw", Scope::All).unwrap();
    assert!(!needs_password(all.path(), true));
    forget(all.path());
    assert!(needs_password(all.path(), true));
    assert!(needs_password(all.path(), false));

    // A password for personal data only leaves the files open.
    let data = folder();
    set_password(data.path(), "pw", Scope::Data).unwrap();
    forget(data.path());
    assert!(!needs_password(data.path(), true));
    assert!(needs_password(data.path(), false));
}
