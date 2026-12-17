//! Test restore: proves a backup comes back by restoring a sample of it to a temporary folder
//! on this computer and checking every copy, without touching a phone.

mod check;
mod sample;

pub use check::drill;
pub use sample::{SAMPLE, Sample, pick};
