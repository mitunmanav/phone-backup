//! Time zones for the calendar export: a phone's zone name read as its rules, local times in
//! it, and the VTIMEZONE block an ICS file gives for each zone it names.

use chrono::{DateTime, Datelike, NaiveDate, NaiveDateTime, Offset, TimeZone, Timelike, Utc};
use chrono_tz::{OffsetComponents, OffsetName, Tz};

/// The zone Android saved for an event, such as "Europe/Berlin". None for an empty or unknown
/// name, and for UTC itself, whose times are written with a Z.
pub(crate) fn named(name: &str) -> Option<Tz> {
    let tz: Tz = name.parse().ok()?;
    (tz.name() != "UTC" && tz.name() != "Etc/UTC").then_some(tz)
}

/// A phone time in ms as a local time in `tz`, such as "20260105T090000". None outside the
/// years 1 to 9999.
pub(crate) fn local_stamp(tz: Tz, ms: i64) -> Option<String> {
    let at = tz.timestamp_millis_opt(ms).single()?;
    let local = at.naive_local();
    in_years(local).then(|| stamp(local))
}

/// The phone time in ms of the local time `local` in `tz`. A time a clock change skips is
/// None; a time it repeats is the first of the two.
pub(crate) fn local_ms(tz: Tz, local: NaiveDateTime) -> Option<i64> {
    tz.from_local_datetime(&local)
        .earliest()
        .map(|at| at.timestamp_millis())
}

/// A local time as an ICS writes it, "20260105T090000". The year must be 1 to 9999.
pub(crate) fn stamp(t: NaiveDateTime) -> String {
    format!(
        "{:04}{:02}{:02}T{:02}{:02}{:02}",
        t.year(),
        t.month(),
        t.day(),
        t.hour(),
        t.minute(),
        t.second()
    )
}

fn in_years(t: NaiveDateTime) -> bool {
    (1..=9999).contains(&t.year())
}

/// The VTIMEZONE block for `tz`, as unfolded lines: each change of its clock from the start of
/// the year `from` to the end of the year `to`, and the offset it starts with. Calendars use it
/// to place the local times of the zone's events.
pub(crate) fn vtimezone(tz: Tz, from: i32, to: i32) -> Vec<String> {
    let start = year_start(from);
    let end = year_start(to.saturating_add(1));
    let mut lines = vec!["BEGIN:VTIMEZONE".to_string(), format!("TZID:{}", tz.name())];
    let first = offset_at(tz, start);
    lines.extend(component(tz, start, first, first));
    let mut before = first;
    for at in changes(tz, start, end) {
        let after = offset_at(tz, at);
        lines.extend(component(tz, at, before, after));
        before = after;
    }
    lines.push("END:VTIMEZONE".into());
    lines
}

/// Seconds east of UTC at the UTC second `at`.
fn offset_at(tz: Tz, at: i64) -> i32 {
    tz.offset_from_utc_datetime(&utc(at).naive_utc())
        .fix()
        .local_minus_utc()
}

fn utc(at: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(at, 0).unwrap_or_default()
}

fn year_start(year: i32) -> i64 {
    NaiveDate::from_ymd_opt(year.clamp(1900, 9998), 1, 1)
        .and_then(|d| d.and_hms_opt(0, 0, 0))
        .map_or(0, |t| t.and_utc().timestamp())
}

/// The UTC seconds in `[start, end)` at which the clock of `tz` changes. Looked for a day at a
/// time, then to the second: no zone changes its clock twice in one day.
fn changes(tz: Tz, start: i64, end: i64) -> Vec<i64> {
    const DAY: i64 = 86_400;
    let mut found = Vec::new();
    let mut at = start;
    while at < end {
        let next = at.saturating_add(DAY).min(end);
        if offset_at(tz, at) != offset_at(tz, next) {
            // The first second with the new offset.
            let (mut lo, mut hi) = (at, next);
            while hi.saturating_sub(lo) > 1 {
                let mid = lo.saturating_add(hi.saturating_sub(lo) / 2);
                if offset_at(tz, mid) == offset_at(tz, at) {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            found.push(hi);
        }
        at = next;
    }
    found
}

/// A STANDARD or DAYLIGHT part of a VTIMEZONE: from the UTC second `at`, the clock reads
/// `after` seconds east of UTC instead of `before`.
fn component(tz: Tz, at: i64, before: i32, after: i32) -> Vec<String> {
    let offset = tz.offset_from_utc_datetime(&utc(at).naive_utc());
    let kind = if offset.dst_offset().is_zero() {
        "STANDARD"
    } else {
        "DAYLIGHT"
    };
    // The start is the local time on the clock as it was just before the change.
    let local = utc(at.saturating_add(i64::from(before))).naive_utc();
    let mut lines = vec![
        format!("BEGIN:{kind}"),
        format!("DTSTART:{}", stamp(local)),
        format!("TZOFFSETFROM:{}", offset_text(before)),
        format!("TZOFFSETTO:{}", offset_text(after)),
    ];
    if let Some(name) = offset.abbreviation().filter(|n| is_name(n)) {
        lines.push(format!("TZNAME:{name}"));
    }
    lines.push(format!("END:{kind}"));
    lines
}

/// A short zone name such as "CEST". Some zones have only a number, such as "+0530", which
/// TZOFFSETTO already says.
fn is_name(n: &str) -> bool {
    !n.is_empty() && n.bytes().all(|b| b.is_ascii_alphabetic())
}

/// Seconds east of UTC as "+0530" or "-0800", with seconds when there are any.
fn offset_text(seconds: i32) -> String {
    let sign = if seconds < 0 { '-' } else { '+' };
    let s = seconds.unsigned_abs();
    let (h, m, sec) = (s / 3600, s % 3600 / 60, s % 60);
    if sec == 0 {
        format!("{sign}{h:02}{m:02}")
    } else {
        format!("{sign}{h:02}{m:02}{sec:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn berlin() -> Tz {
        named("Europe/Berlin").unwrap()
    }

    #[test]
    fn reads_zone_names_and_leaves_utc_and_unknown_ones_out() {
        assert_eq!(named("Europe/Berlin"), Some(Tz::Europe__Berlin));
        assert_eq!(named("Asia/Kolkata"), Some(Tz::Asia__Kolkata));
        assert_eq!(named("UTC"), None);
        assert_eq!(named("Etc/UTC"), None);
        assert_eq!(named(""), None);
        assert_eq!(named("Mars/Olympus"), None);
    }

    #[test]
    fn the_same_local_hour_is_a_different_utc_hour_after_the_clock_change() {
        let winter = NaiveDate::from_ymd_opt(2026, 3, 23)
            .unwrap()
            .and_hms_opt(9, 0, 0)
            .unwrap();
        let summer = NaiveDate::from_ymd_opt(2026, 3, 30)
            .unwrap()
            .and_hms_opt(9, 0, 0)
            .unwrap();
        let (w, s) = (
            local_ms(berlin(), winter).unwrap(),
            local_ms(berlin(), summer).unwrap(),
        );
        assert_eq!(s - w, 7 * 86_400_000 - 3_600_000);
        assert_eq!(local_stamp(berlin(), w).as_deref(), Some("20260323T090000"));
        assert_eq!(local_stamp(berlin(), s).as_deref(), Some("20260330T090000"));
    }

    #[test]
    fn a_skipped_local_time_has_no_moment_and_a_repeated_one_takes_the_first() {
        let skipped = NaiveDate::from_ymd_opt(2026, 3, 29)
            .unwrap()
            .and_hms_opt(2, 30, 0)
            .unwrap();
        assert_eq!(local_ms(berlin(), skipped), None);
        let twice = NaiveDate::from_ymd_opt(2026, 10, 25)
            .unwrap()
            .and_hms_opt(2, 30, 0)
            .unwrap();
        // 02:30 summer time, 00:30 UTC.
        assert_eq!(local_ms(berlin(), twice), Some(utc_ms(2026, 10, 25, 0, 30)));
    }

    fn utc_ms(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> i64 {
        NaiveDate::from_ymd_opt(y, mo, d)
            .unwrap()
            .and_hms_opt(h, mi, 0)
            .unwrap()
            .and_utc()
            .timestamp_millis()
    }

    #[test]
    fn a_vtimezone_gives_each_clock_change_of_the_years_asked() {
        let lines = vtimezone(berlin(), 2026, 2026);
        let text = lines.join("\n");
        assert!(text.starts_with("BEGIN:VTIMEZONE\nTZID:Europe/Berlin\n"));
        assert!(text.ends_with("END:VTIMEZONE"));
        assert!(text.contains(
            "BEGIN:DAYLIGHT\nDTSTART:20260329T020000\nTZOFFSETFROM:+0100\nTZOFFSETTO:+0200\nTZNAME:CEST\nEND:DAYLIGHT"
        ));
        assert!(text.contains(
            "BEGIN:STANDARD\nDTSTART:20261025T030000\nTZOFFSETFROM:+0200\nTZOFFSETTO:+0100\nTZNAME:CET\nEND:STANDARD"
        ));
        // The offset at the start of the year, and the two changes.
        assert_eq!(lines.iter().filter(|l| l.starts_with("DTSTART")).count(), 3);
    }

    #[test]
    fn a_zone_without_clock_changes_has_one_part() {
        let text = vtimezone(Tz::Asia__Kolkata, 2020, 2030).join("\n");
        assert_eq!(text.matches("BEGIN:STANDARD").count(), 1);
        assert!(text.contains("TZOFFSETFROM:+0530\nTZOFFSETTO:+0530"));
        assert!(!text.contains("DAYLIGHT"));
        assert!(text.contains("TZNAME:IST\n"));
    }

    #[test]
    fn offsets_west_of_utc_and_with_seconds_are_written_in_full() {
        assert_eq!(offset_text(-8 * 3600), "-0800");
        assert_eq!(offset_text(5 * 3600 + 30 * 60), "+0530");
        assert_eq!(offset_text(3600 + 1), "+010001");
        assert_eq!(offset_text(0), "+0000");
    }
}
