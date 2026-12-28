//! Backup on plug-in: a phone the user chose backs itself up when it is plugged in while the
//! app is open, at most once a day. This part decides whether one may start and why not; the
//! window hears the plug-in and runs the backup like a press of Back up now.

mod look;
mod rules;

pub use look::{Look, in_doubt, look};
pub use rules::{
    BATTERY_LEAST, TRIES_A_DAY, Wait, arrived, check, missing_folders, same_day, tries_left,
};
