//! Before a backup starts: how much it will copy that the last backup does not hold, about how
//! long that takes over the way the phone is connected, and whether the backup drive has room.

mod room;
mod size;
mod time;

pub use room::{LOW_SHARE, Room, room};
pub use size::{Held, New, held_apps, held_files, new_apps, new_since};
pub use time::{Way, learned, mixed, speed_or_guess, took};

use crate::words::size as in_words;

/// The line shown before a backup: what is new, how long it may take (`time`, from [`took`])
/// and the room left after it. `first` is true when the phone has no backup there yet; `files`
/// and `apps` say which of those are ticked.
pub fn line(new: &New, first: bool, files: bool, apps: bool, time: &str, room: &Room) -> String {
    let what = if first {
        format!("About {} to copy", in_words(new.bytes))
    } else if new.bytes == 0 {
        if !apps {
            return "Nothing new since the last backup.".into();
        }
        let said = if files {
            "No new photos or files since the last backup. Any new or updated apps will be copied."
        } else {
            "Any apps new or updated since the last backup will be copied."
        };
        return said.into();
    } else {
        format!("About {} new since the last backup", in_words(new.bytes))
    };
    let after = match room {
        Room::Fits { left } => format!(" {} free on the backup drive after it.", in_words(*left)),
        Room::Tight { .. } | Room::Short { .. } | Room::Unknown => String::new(),
    };
    format!("{what}, {time}.{after}")
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1_000_000_000;

    #[test]
    fn says_what_is_new_how_long_and_what_is_left() {
        let new = New {
            bytes: 18_400_000_000,
            files: 900,
        };

        assert_eq!(
            line(
                &new,
                false,
                true,
                false,
                "about 12 minutes over this cable",
                &Room::Fits { left: 41 * GB }
            ),
            "About 18.4 GB new since the last backup, about 12 minutes over this cable. 41.0 GB free on the backup drive after it."
        );
    }

    #[test]
    fn a_first_backup_copies_everything_picked() {
        let new = New {
            bytes: 3 * GB,
            files: 10,
        };

        assert_eq!(
            line(
                &new,
                true,
                true,
                true,
                "about 3 minutes over this cable",
                &Room::Unknown
            ),
            "About 3.0 GB to copy, about 3 minutes over this cable."
        );
    }

    #[test]
    fn nothing_new_says_so() {
        assert_eq!(
            line(
                &New::default(),
                false,
                true,
                false,
                "under a minute over this cable",
                &Room::Unknown
            ),
            "Nothing new since the last backup."
        );
    }

    #[test]
    fn no_new_files_with_apps_ticked_says_new_or_updated_apps_are_copied() {
        let new = New::default();
        assert_eq!(
            line(
                &new,
                false,
                true,
                true,
                "under a minute over this cable",
                &Room::Unknown
            ),
            "No new photos or files since the last backup. Any new or updated apps will be copied."
        );
        assert_eq!(
            line(
                &new,
                false,
                false,
                true,
                "under a minute over this cable",
                &Room::Unknown
            ),
            "Any apps new or updated since the last backup will be copied."
        );
    }
}
