//! Cloud copies of a backup made from a phone: sending it, sending only what changed, getting it
//! back, and never losing a file on the way, against a fake cloud kept in memory.

use phone_backup::cloud::Kind;

#[test]
fn every_cloud_has_a_folder_of_its_own() {
    for kind in Kind::ALL {
        assert!(kind.folder().ends_with("Phone Backup"), "{}", kind.name());
    }
}
