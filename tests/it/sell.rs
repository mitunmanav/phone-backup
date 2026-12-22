//! Ready to sell: what the phone still holds that a next owner must not get, read from the phone,
//! and nothing on it changed.

use crate::common::{FakePhone, folder};
use phone_backup::backup::{Pick, adb_backup};
use phone_backup::sell::{look, open_accounts, open_phone_settings};

fn quiet(_: phone_backup::job::Msg) {}

#[test]
fn an_old_phone_is_looked_at_from_its_backup_to_its_reset() {
    let phone = FakePhone::new();
    phone.put("/sdcard/DCIM/a.jpg", "photo");
    phone.put("/storage/1A2B-3C4D/b.jpg", "card photo");
    phone.sign_in(&[("ann@gmail.com", "com.google"), ("ann", "com.whatsapp")]);
    phone.say_prop("gsm.sim.state", "LOADED,ABSENT");
    phone.say_prop("ro.product.manufacturer", "samsung");
    let dest = folder();
    adb_backup(&phone, "Galaxy S9", dest.path(), Pick::default(), &quiet).unwrap();

    let facts = look(&phone, "Galaxy S9", dest.path()).unwrap();

    let backup = facts.backup.as_ref().unwrap();
    assert!(backup.recent());
    assert!(!backup.lacks.contains(&"files"));
    let locking = facts.locking().unwrap();
    assert_eq!(locking.len(), 1);
    assert_eq!(locking[0].to_string(), "Google (a…@gmail.com)");
    assert_eq!((facts.sim, facts.card), (Some(true), Some(true)));
    assert!(facts.reset.contains("General management"));
}

#[test]
fn a_phone_never_backed_up_that_says_little_is_not_called_ready() {
    let phone = FakePhone::new();
    let dest = folder();

    let facts = look(&phone, "Old phone", dest.path()).unwrap();

    assert_eq!(facts.backup, None);
    assert_eq!(facts.locking(), None);
    assert_eq!((facts.sim, facts.card), (None, Some(false)));
}

#[test]
fn looking_and_opening_settings_change_nothing_on_the_phone() {
    let phone = FakePhone::new();
    phone.put("/sdcard/DCIM/a.jpg", "photo");
    let before = phone.paths();
    let dest = folder();

    look(&phone, "Pixel 8", dest.path()).unwrap();
    open_accounts(&phone).unwrap();
    open_phone_settings(&phone).unwrap();

    assert_eq!(phone.paths(), before);
    let lines = phone.shell_lines();
    let changes = ["rm ", "wipe", "MASTER_CLEAR", "FACTORY_RESET", "recovery"];
    assert!(!lines.iter().any(|l| changes.iter().any(|c| l.contains(c))));
}
