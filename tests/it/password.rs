//! A password on a backup made from a phone: sealing every file and opening them again.

use crate::common::{FakePhone, back_up, folder};
use phone_backup::backup::verify;
use phone_backup::disk::walk;
use phone_backup::password::{Scope, forget, protect, set_password, unprotect};
use phone_backup::store::{is_sealed, plain_path, read_file};
use std::path::Path;

fn quiet(_: phone_backup::job::Msg) {}

/// Every file under `root/files`, as (path without `.pbenc`, contents).
fn contents(root: &Path) -> Vec<(String, Vec<u8>)> {
    let mut all: Vec<_> = walk(&root.join("files"), |_| false)
        .files
        .into_iter()
        .map(|f| {
            let plain = plain_path(&f.path).to_string_lossy().into_owned();
            (plain, read_file(&f.path).unwrap().to_vec())
        })
        .collect();
    all.sort();
    all
}

#[test]
fn turning_protection_on_and_off_keeps_every_file_readable() {
    let phone = FakePhone::new();
    phone.put("/sdcard/DCIM/a.jpg", "photo");
    phone.put("/sdcard/Documents/it's $x.txt", "awkward name");
    phone.put("/sdcard/Documents/empty.txt", "");
    let dest = folder();
    let root = back_up(&phone, dest.path());
    let before = contents(&root);

    set_password(&root, "pw", Scope::All).unwrap();
    protect(&root, &quiet).unwrap();
    let sealed = walk(&root.join("files"), |_| false).files;
    assert!(sealed.iter().all(|f| is_sealed(&f.path)), "{sealed:?}");
    assert_eq!(contents(&root), before);
    assert!(verify(&root, &quiet).unwrap().starts_with("All "));

    unprotect(&root, &quiet).unwrap();
    let open = walk(&root.join("files"), |_| false).files;
    assert!(open.iter().all(|f| !is_sealed(&f.path)), "{open:?}");
    assert_eq!(contents(&root), before);
    assert!(verify(&root, &quiet).unwrap().starts_with("All "));
    forget(&root);
}
