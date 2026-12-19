//! Any text read as a data file of rows from the phone.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|text: &str| phone_backup::export::fuzz_rows(text));
