//! Any bytes read as a sealed file or a wrapped key.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| phone_backup::password::crypt::fuzz_sealed(data));
