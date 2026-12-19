//! Any text read as the helper's answer to a request for a list.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|text: &str| phone_backup::phone::fuzz_helper(text));
