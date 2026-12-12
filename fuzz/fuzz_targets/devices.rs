//! Any text read as adb's list of connected phones.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|text: &str| phone_backup::phone::fuzz_devices(text));
