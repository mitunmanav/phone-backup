//! Any bytes converted from HEIC to JPG, as the Tools page does, and rewritten as its Exif.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(
    // The app turns a panic in the HEIC decoder into a photo it could not read. libfuzzer's own
    // panic hook would end the run before that; a panic nothing catches still ends it.
    init: std::panic::set_hook(Box::new(|_| {})),
    |data: &[u8]| phone_backup::tools::fuzz_heic(data)
);
