//! Any text read as other apps' files are: message backups, contacts and calendars.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|text: &str| phone_backup::import::fuzz_import(text));
