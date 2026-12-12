//! Any text read as a backup run's record (run.json).
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|text: &str| phone_backup::library::fuzz_run(text));
