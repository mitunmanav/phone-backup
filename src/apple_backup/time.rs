//! Apple's clock: times counted from the start of 2001, as Apple's databases keep them.

/// Milliseconds from 1970-01-01 to Apple's 2001-01-01, both UTC.
const FROM_2001_MS: f64 = 978_307_200_000.0;

/// Above this, a time is in nanoseconds: iOS 11 and later keep message times that way. In
/// seconds it would be more than 3,000 years after 2001.
const NANOSECONDS_FROM: f64 = 1e11;

/// The latest time a backup can hold, in ms since 1970: the year 9999. Later is damage.
const LATEST_MS: f64 = 253_402_300_799_000.0;

/// An Apple time (seconds since 2001, with fractions, or nanoseconds since 2001) as
/// milliseconds since 1970, UTC. None for no time (0, as Apple writes for "never"), and for a
/// value that cannot be a date.
pub(crate) fn unix_ms(apple: f64) -> Option<i64> {
    if !apple.is_finite() || apple == 0.0 {
        return None;
    }
    let seconds = if apple.abs() > NANOSECONDS_FROM {
        apple / 1e9
    } else {
        apple
    };
    let ms = (seconds * 1000.0 + FROM_2001_MS).round();
    if !(0.0..=LATEST_MS).contains(&ms) {
        return None;
    }
    // In range just above, so it fits an i64 whole.
    ms.to_string().parse().ok()
}

/// A plain count of seconds, such as a call's length, as whole seconds: rounded, never below 0.
pub(crate) fn whole_seconds(seconds: f64) -> u64 {
    if !seconds.is_finite() || seconds <= 0.0 {
        return 0;
    }
    format!("{:.0}", seconds.min(1e12)).parse().unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seconds_since_2001_become_ms_since_1970() {
        assert_eq!(unix_ms(0.5), Some(978_307_200_500));
        assert_eq!(unix_ms(788_918_400.0), Some(1_767_225_600_000));
    }

    #[test]
    fn message_times_in_nanoseconds_are_read_as_such() {
        assert_eq!(unix_ms(788_918_400_000_000_000.0), Some(1_767_225_600_000));
    }

    #[test]
    fn no_time_and_impossible_times_give_none() {
        assert_eq!(unix_ms(0.0), None);
        assert_eq!(unix_ms(f64::NAN), None);
        assert_eq!(unix_ms(-1e10), None);
        assert_eq!(unix_ms(1e300), None);
    }

    #[test]
    fn lengths_are_whole_seconds() {
        assert_eq!(whole_seconds(61.6), 62);
        assert_eq!(whole_seconds(-3.0), 0);
        assert_eq!(whole_seconds(f64::INFINITY), 0);
    }
}
