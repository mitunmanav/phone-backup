//! Any text read as a backup's checksum file.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|text: &str| phone_backup::backup::fuzz_sums(text));
