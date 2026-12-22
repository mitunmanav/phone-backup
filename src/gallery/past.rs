//! On this day: the photos taken on one day of the year, in the years before.

use super::Photo;
use crate::export::Taken;

/// The photos of one day of the year.
#[derive(Debug, Default, PartialEq)]
pub struct Past {
    /// Each earlier year with photos of that day, newest first, and which photos they are, by
    /// their place in the gallery, earliest in the day first.
    pub years: Vec<(u16, Vec<usize>)>,
    /// Photos left out because only their file time gives a date, which may be the day they were
    /// copied.
    pub unsure: usize,
}

/// The photos of `photos` taken on `today`'s day and month in an earlier year. Videos and
/// screenshots are left out: this is for looking back at photos. In a year without 29 February,
/// the photos of that day come on the 28th, so they are not shown once in four years only.
pub fn on_this_day(photos: &[Photo], today: Taken) -> Past {
    let leap = chrono::NaiveDate::from_ymd_opt(today.year.into(), 2, 29).is_some();
    let same_day = |t: &Taken| {
        (t.month, t.day) == (today.month, today.day)
            || (!leap && (today.month, today.day) == (2, 28) && (t.month, t.day) == (2, 29))
    };
    let mut past = Past::default();
    let mut found: Vec<(u16, u16, usize)> = Vec::new();
    for (i, photo) in photos.iter().enumerate() {
        if photo.video || is_screenshot(photo) {
            continue;
        }
        match photo.taken {
            Some(t) if photo.sure => {
                if same_day(&t) && t.year < today.year {
                    found.push((t.year, t.minute, i));
                }
            }
            _ => past.unsure = past.unsure.saturating_add(1),
        }
    }
    found.sort_by_key(|&(year, minute, i)| (std::cmp::Reverse(year), minute, i));
    past.years = found
        .chunk_by(|a, b| a.0 == b.0)
        .filter_map(|same| Some((same.first()?.0, same.iter().map(|f| f.2).collect())))
        .collect();
    past
}

/// A picture of the phone's own screen, by its name or its folder.
fn is_screenshot(photo: &Photo) -> bool {
    let starts = |s: Option<&std::ffi::OsStr>| {
        s.is_some_and(|s| s.to_string_lossy().to_lowercase().starts_with("screenshot"))
    };
    starts(photo.path.file_name())
        || starts(photo.path.parent().and_then(std::path::Path::file_name))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(year: u16, month: u16, day: u16) -> Taken {
        Taken::new([year, month, day], 600).unwrap()
    }

    fn photo(name: &str, taken: Taken) -> Photo {
        Photo {
            path: name.into(),
            bytes: 1,
            taken: Some(taken),
            sure: true,
            video: false,
        }
    }

    #[test]
    fn earlier_years_come_newest_first() {
        let photos = [
            photo("a.jpg", day(2020, 12, 22)),
            photo("b.jpg", day(2025, 12, 22)),
            photo("c.jpg", day(2025, 12, 21)),
            // Today's own photos are not looking back.
            photo("d.jpg", day(2026, 12, 22)),
        ];
        let past = on_this_day(&photos, day(2026, 12, 22));
        assert_eq!(past.years, [(2025, vec![1]), (2020, vec![0])]);
        assert_eq!(past.unsure, 0);
    }

    #[test]
    fn a_leap_day_is_shown_on_the_28th_in_other_years() {
        let photos = [
            photo("a.jpg", day(2024, 2, 29)),
            photo("b.jpg", day(2023, 2, 28)),
        ];
        let on = |year, m, d| on_this_day(&photos, day(year, m, d)).years;
        assert_eq!(on(2026, 2, 28), [(2024, vec![0]), (2023, vec![1])]);
        assert_eq!(on(2028, 2, 28), [(2023, vec![1])]);
        assert_eq!(on(2028, 2, 29), [(2024, vec![0])]);
    }

    #[test]
    fn what_is_not_a_dated_photo_is_left_out() {
        let taken = day(2024, 12, 22);
        let mut copied = photo("copied.jpg", taken);
        copied.sure = false;
        let mut video = photo("clip.mp4", taken);
        video.video = true;
        let photos = [
            copied,
            video,
            photo("Screenshot_20241222.png", taken),
            photo("Pictures/Screenshots/one.png", taken),
        ];
        let past = on_this_day(&photos, day(2026, 12, 22));
        assert_eq!(past.years, []);
        assert_eq!(past.unsure, 1, "the copied one, and it is said");
    }
}
