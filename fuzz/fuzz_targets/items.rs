//! Any text read as the helper's list of the phone's items, or as picture messages.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|text: &str| phone_backup::restore::fuzz_items(text));
