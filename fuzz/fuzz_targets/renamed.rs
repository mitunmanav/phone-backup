//! Any text read as a backup's list of renamed files.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|text: &str| phone_backup::backup::fuzz_renamed(text));
