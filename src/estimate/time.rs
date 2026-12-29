//! How long a backup takes: from the speed this phone reached before over the same way, or a
//! careful guess for that way until it has been measured.

use std::time::Duration;

/// How the phone is connected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    Usb,
    Wifi,
    FileTransfer,
}

impl Way {
    /// The name a learned speed is saved under.
    pub fn key(self) -> &'static str {
        match self {
            Way::Usb => "usb",
            Way::Wifi => "wifi",
            Way::FileTransfer => "mtp",
        }
    }

    /// Bytes a second to expect before this phone was measured: on the slow side of what such a
    /// connection manages, so a first estimate runs long rather than short.
    fn guess(self) -> u64 {
        match self {
            Way::Usb => 20_000_000,
            Way::Wifi => 4_000_000,
            Way::FileTransfer => 8_000_000,
        }
    }

    fn over(self) -> &'static str {
        match self {
            Way::Usb => "over this cable",
            Way::Wifi => "over Wi-Fi",
            Way::FileTransfer => "in File transfer mode",
        }
    }
}

/// Each file costs a little on top of its bytes: the phone opens it and the backup records it.
const PER_FILE: Duration = Duration::from_millis(15);

/// A backup shorter than this, or smaller than `LEARN_BYTES`, says little about the speed.
const LEARN_AFTER: Duration = Duration::from_secs(20);
const LEARN_BYTES: u64 = 100_000_000;

/// The speed a finished backup reached, in bytes a second, when it was long enough to tell.
pub fn learned(bytes: u64, spent: Duration) -> Option<u64> {
    (bytes >= LEARN_BYTES && spent >= LEARN_AFTER)
        .then(|| (bytes as f64 / spent.as_secs_f64()) as u64)
        .filter(|&speed| speed > 0)
}

/// The speed to keep after a backup reached `new`: half the old one and half the new one, so
/// one slow run (a busy phone, a second program on the drive) does not undo the rest.
pub fn mixed(old: Option<u64>, new: u64) -> u64 {
    old.map_or(new, |old| old.midpoint(new))
}

/// The speed measured for this phone over `way`, or the guess for that way.
pub fn speed_or_guess(saved: Option<u64>, way: Way) -> u64 {
    saved.filter(|&s| s > 0).unwrap_or(way.guess())
}

/// "about 12 minutes over this cable" for `bytes` in `files` files at `speed` bytes a second.
pub fn took(bytes: u64, files: usize, speed: u64, way: Way) -> String {
    let secs = bytes / speed.max(1) + PER_FILE.as_millis() as u64 * files as u64 / 1_000;
    let min = secs.div_ceil(60);
    let long = match min {
        ..=1 => "under a minute".to_string(),
        2..=59 => format!("about {min} minutes"),
        60 => "about an hour".to_string(),
        _ if min.is_multiple_of(60) => format!("about {} hours", min / 60),
        _ => format!("about {} h {} min", min / 60, min % 60),
    };
    format!("{long} {}", way.over())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_backup_teaches_nothing_about_the_speed() {
        assert_eq!(learned(2_000_000_000, Duration::from_secs(5)), None);
        assert_eq!(learned(10_000_000, Duration::from_secs(60)), None);
        assert_eq!(
            learned(3_000_000_000, Duration::from_secs(100)),
            Some(30_000_000)
        );
    }

    #[test]
    fn one_slow_backup_only_halves_its_pull_on_the_speed() {
        assert_eq!(mixed(None, 30_000_000), 30_000_000);
        assert_eq!(mixed(Some(30_000_000), 10_000_000), 20_000_000);
    }

    #[test]
    fn mixing_equal_speeds_keeps_them_the_same() {
        assert_eq!(mixed(Some(101), 101), 101);
        assert_eq!(mixed(Some(u64::MAX), u64::MAX), u64::MAX);
    }

    #[test]
    fn an_unmeasured_phone_gets_a_careful_guess_for_its_connection() {
        assert_eq!(speed_or_guess(None, Way::Usb), 20_000_000);
        assert_eq!(speed_or_guess(Some(0), Way::Wifi), 4_000_000);
        assert_eq!(speed_or_guess(Some(35_000_000), Way::Usb), 35_000_000);
    }

    #[test]
    fn says_the_time_in_plain_words() {
        let usb = Way::Usb;
        assert_eq!(
            took(10_000_000, 1, 20_000_000, usb),
            "under a minute over this cable"
        );
        assert_eq!(
            took(18_000_000_000, 0, 25_000_000, usb),
            "about 12 minutes over this cable"
        );
        assert_eq!(
            took(4_000_000 * 3600, 0, 4_000_000, Way::Wifi),
            "about an hour over Wi-Fi"
        );
        assert_eq!(
            took(4_000_000 * 5400, 0, 4_000_000, Way::Wifi),
            "about 1 h 30 min over Wi-Fi"
        );
    }

    #[test]
    fn many_small_files_take_longer_than_their_bytes_alone() {
        assert_eq!(
            took(1_000_000_000, 0, 25_000_000, Way::Usb),
            "under a minute over this cable"
        );
        assert_eq!(
            took(1_000_000_000, 40_000, 25_000_000, Way::Usb),
            "about 11 minutes over this cable"
        );
    }
}
