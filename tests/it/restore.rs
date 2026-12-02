//! What a restore finds in a backup on disk, before anything goes to a phone: protected
//! backups, unfinished copies and links together.

use crate::common::folder;
use phone_backup::disk::Staged;
use phone_backup::password::{Scope, forget, set_password};
use phone_backup::restore::{backup_files, has_personal};
use phone_backup::store::{is_sealed, plain_path, write_file};
use std::fs;

#[test]
fn a_protected_backup_still_shows_its_personal_data() {
    let root = folder();
    let r = root.path();
    set_password(r, "pw", Scope::Data).unwrap();
    fs::create_dir_all(r.join("data")).unwrap();
    let contacts = b"Row: 0 contact_id=1, mimetype=vnd.android.cursor.item/name, display_name=Ann, data1=Ann\n";
    let at = write_file(r, &r.join("data/contacts.txt"), contacts).unwrap();
    write_file(r, &r.join("data/sms.txt"), b"No result found.\n").unwrap();
    assert!(is_sealed(&at));

    // Unlocked, the sealed copies are opened: contacts are there, messages are not.
    assert_eq!(has_personal(r), [true, false, false, false]);
    // Locked, a sealed copy counts: the password opens it.
    forget(r);
    assert_eq!(has_personal(r), [true, false, false, true]);
}

#[test]
fn a_protected_photo_is_offered_once_and_its_unfinished_copy_never() {
    let root = folder();
    let r = root.path();
    set_password(r, "pw", Scope::All).unwrap();
    fs::create_dir_all(r.join("files/DCIM")).unwrap();
    write_file(r, &r.join("files/DCIM/a.jpg"), b"photo").unwrap();
    // A backup stopped while copying the next photo.
    let staged = Staged::new(&r.join("files/DCIM/b.jpg")).unwrap();
    fs::write(staged.path(), "ph").unwrap();

    let files = backup_files(r, None).unwrap();
    let names: Vec<_> = files.iter().map(|f| plain_path(&f.0)).collect();
    assert_eq!(names, [r.join("files/DCIM/a.jpg")]);
    assert!(is_sealed(&files[0].0));
}

#[cfg(unix)]
#[test]
fn nothing_outside_the_backup_is_offered_through_a_link() {
    use crate::common::put;
    use phone_backup::restore::saved_apps;

    let root = folder();
    let outside = folder();
    put(
        outside.path(),
        &[("secret.txt", "x"), ("pkg/base.apk", "x")],
    );
    put(
        root.path(),
        &[
            ("files/DCIM/a.jpg", "photo"),
            ("apps/com.real/base.apk", "apk"),
        ],
    );
    let link = |to: &str, at: &str| {
        std::os::unix::fs::symlink(outside.path().join(to), root.path().join(at)).unwrap()
    };
    link("secret.txt", "files/DCIM/secret.txt");
    link("", "files/Elsewhere");
    link("pkg", "apps/com.linked");

    let files = backup_files(root.path(), None).unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].0, root.path().join("files/DCIM/a.jpg"));
    let apps = saved_apps(root.path()).unwrap();
    let packages: Vec<_> = apps.iter().map(|a| a.0.as_str()).collect();
    assert_eq!(packages, ["com.real"]);
}
