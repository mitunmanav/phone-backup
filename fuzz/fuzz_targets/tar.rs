//! Any bytes read as the tar stream a phone sends for a folder of small files.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|bytes: &[u8]| phone_backup::phone::fuzz_tar(bytes));
