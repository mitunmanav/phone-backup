//! Any text read as a backup's calendar (calendar.txt, then calendar.json after a NUL) and
//! written as an ICS file.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|text: &str| phone_backup::export::fuzz_calendar(text));
