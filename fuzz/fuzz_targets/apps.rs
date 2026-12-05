//! Any text read as the phone's app list (pm and stat output).
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|text: &str| phone_backup::backup::fuzz_apps(text));
