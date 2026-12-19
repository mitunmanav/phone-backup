//! Any bytes read as the start of a photo, for the month it was taken: its Exif date, and
//! where a HEIC keeps its Exif.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| phone_backup::export::fuzz_heif(data));
