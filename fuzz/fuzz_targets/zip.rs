//! Any bytes opened as a backup saved to a zip archive.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| phone_backup::library::fuzz_zip(data));
