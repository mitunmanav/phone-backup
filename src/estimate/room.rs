//! Whether the backup drive has room for what a backup will copy.

use crate::disk::fits;

/// A drive left with less than this share of its size free gets a warning: Windows slows down
/// and the next backup may not fit.
pub const LOW_SHARE: u64 = 10;

/// What the drive will have left after the backup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Room {
    /// Room to spare: `left` bytes free after it.
    Fits { left: u64 },
    /// It fits, but leaves under a tenth of the drive free.
    Tight { left: u64 },
    /// It does not fit: it `needs` more than the `free` room, with the spare the backup keeps.
    Short { needs: u64, free: u64 },
    /// The drive did not say how much room it has.
    Unknown,
}

/// The room left after copying `needs` bytes to a drive with `space`: (free, whole size).
pub fn room(needs: u64, space: Option<(u64, u64)>) -> Room {
    let Some((free, total)) = space else {
        return Room::Unknown;
    };
    if !fits(needs, Some(free)) {
        return Room::Short { needs, free };
    }
    let left = free.saturating_sub(needs);
    if left < total / LOW_SHARE {
        Room::Tight { left }
    } else {
        Room::Fits { left }
    }
}

impl Room {
    /// The warning to show before the backup, or None when there is room to spare.
    pub fn warning(&self) -> Option<String> {
        use crate::words::size;
        match *self {
            Room::Short { needs, free } => Some(format!(
                "Not enough room: the backup needs about {}, but only {} is free on the backup drive. Free up space there, pick less, or choose another backup folder in Settings.",
                size(needs),
                size(free)
            )),
            Room::Tight { left } => Some(format!(
                "The backup drive will have only {} free after this backup, under a tenth of it. Free up space there soon, or the next backup may not fit.",
                size(left)
            )),
            Room::Fits { .. } | Room::Unknown => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1_000_000_000;

    #[test]
    fn plenty_of_room_says_what_is_left() {
        assert_eq!(
            room(5 * GB, Some((100 * GB, 500 * GB))),
            Room::Fits { left: 95 * GB }
        );
        assert_eq!(room(5 * GB, Some((100 * GB, 500 * GB))).warning(), None);
    }

    #[test]
    fn leaving_under_a_tenth_of_the_drive_free_is_a_warning() {
        let r = room(30 * GB, Some((70 * GB, 500 * GB)));

        assert_eq!(r, Room::Tight { left: 40 * GB });
        assert!(r.warning().unwrap().contains("40.0 GB free"));
    }

    #[test]
    fn a_backup_bigger_than_the_free_room_is_a_warning() {
        let r = room(80 * GB, Some((70 * GB, 500 * GB)));

        assert_eq!(
            r,
            Room::Short {
                needs: 80 * GB,
                free: 70 * GB
            }
        );
        assert!(r.warning().unwrap().starts_with("Not enough room"));
    }

    #[test]
    fn the_backups_spare_room_counts_against_it() {
        // 100 MB short of the free room, but the backup keeps 200 MB spare.
        let r = room(GB - 100_000_000, Some((GB, 100 * GB)));

        assert!(matches!(r, Room::Short { .. }));
    }

    #[test]
    fn a_drive_that_does_not_say_gets_no_warning() {
        assert_eq!(room(GB, None), Room::Unknown);
        assert_eq!(Room::Unknown.warning(), None);
    }
}
