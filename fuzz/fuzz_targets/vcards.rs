//! Any text read as a contacts file whose duplicates are merged.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|text: &str| phone_backup::tools::fuzz_vcards(text));
