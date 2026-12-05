//! <Name> on a backup made from a phone: what these scenarios prove, in one line.

use crate::common::{FakePhone, back_up, folder};
use phone_backup::name::do_it;

#[test]
fn works_on_a_backed_up_phone() {
    let phone = FakePhone::new();
    phone.put("/sdcard/DCIM/a.jpg", "photo");
    let dest = folder();
    let root = back_up(&phone, dest.path());

    let said = do_it(&root).unwrap();

    assert!(said.starts_with("Found"), "{said}");
}
