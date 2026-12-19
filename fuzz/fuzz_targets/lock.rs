//! Any text read as a backup's password file (encryption.json).
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|text: &str| phone_backup::password::fuzz_lock(text));
