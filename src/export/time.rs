//! Phone times as dates: in this computer's time zone, or in UTC.
//!
//! UTC is worked out here, the same on every system. The local time asks Windows, which knows the
//! computer's time zone and its daylight saving rules; on Linux the zone's name comes from the
//! system and its rules from chrono-tz. Elsewhere, or when Linux names no zone, local time is UTC.

/// [year, month, day, hour, minute, second].
pub(crate) type Parts = [u16; 6];

/// Phone time in ms as "2026-10-31 14:05" in this computer's time zone; the raw text if it is not a time.
pub(crate) fn when(ms: &str) -> String {
    ms.parse().map_or(ms.to_string(), when_ms)
}

/// [`when`] for a time already read as a number; the number itself if it is not a date.
pub(crate) fn when_ms(ms: i64) -> String {
    local(ms).map_or(ms.to_string(), |[y, mo, d, h, mi, _]| {
        format!("{y}-{mo:02}-{d:02} {h:02}:{mi:02}")
    })
}

/// This computer's time zone as Windows gives it, None when it could not be read.
#[cfg(windows)]
type Zone = Option<windows_sys::Win32::System::Time::DYNAMIC_TIME_ZONE_INFORMATION>;

/// This computer's time zone as Linux names it, with chrono-tz's rules for it; None when the
/// system names none that chrono-tz knows.
#[cfg(target_os = "linux")]
type Zone = Option<chrono_tz::Tz>;

#[cfg(any(windows, target_os = "linux"))]
thread_local! {
    /// The zone [`hold_zone`] read for this thread, while it is held.
    static HELD: std::cell::RefCell<Option<Zone>> = const { std::cell::RefCell::new(None) };
}

#[cfg(all(any(windows, target_os = "linux"), test))]
thread_local! {
    static ZONE_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Keeps the time zone read by [`hold_zone`] until it is dropped.
#[must_use]
pub(crate) struct ZoneHeld {
    #[cfg(any(windows, target_os = "linux"))]
    before: Option<Zone>,
}

/// Reads this computer's time zone once for every local time this thread works out until the
/// answer is dropped, so a long list of times does not ask the system for each one.
pub(crate) fn hold_zone() -> ZoneHeld {
    #[cfg(any(windows, target_os = "linux"))]
    {
        hold(read_zone())
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    ZoneHeld {}
}

/// Uses `zone` for every local time this thread works out until the answer is dropped.
#[cfg(any(windows, target_os = "linux"))]
fn hold(zone: Zone) -> ZoneHeld {
    ZoneHeld {
        before: HELD.with(|h| h.borrow_mut().replace(zone)),
    }
}

#[cfg(any(windows, target_os = "linux"))]
impl Drop for ZoneHeld {
    fn drop(&mut self) {
        HELD.with(|h| *h.borrow_mut() = self.before.take());
    }
}

/// The zone with its rules for every year: an old time gets the daylight saving rules of its
/// own year, not this year's, which could put it an hour off.
#[cfg(windows)]
fn read_zone() -> Zone {
    use windows_sys::Win32::System::Time::GetDynamicTimeZoneInformation;
    #[cfg(test)]
    ZONE_READS.with(|n| n.set(n.get().saturating_add(1)));
    // SAFETY: the call only fills the struct it is given.
    unsafe {
        let mut zone = std::mem::zeroed();
        let answer = GetDynamicTimeZoneInformation(&mut zone);
        zone_found(answer, &zone).copied()
    }
}

/// For tests elsewhere: local times on this thread are in the zone `name` (such as
/// "Asia/Kolkata"; UTC for a name chrono-tz does not know) until the answer is dropped.
#[cfg(all(target_os = "linux", test))]
pub(crate) fn hold_zone_named(name: &str) -> ZoneHeld {
    hold(name.parse().ok())
}

/// The zone named by `TZ`, else by the file `/etc/localtime` links to, else by `/etc/timezone`
/// (Debian and Ubuntu keep one), as the C library reads them. An `/etc/localtime` that is a
/// copy, not a link, names no zone: the zone files are searched for it ([`zone_of_file`]).
#[cfg(target_os = "linux")]
fn read_zone() -> Zone {
    #[cfg(test)]
    ZONE_READS.with(|n| n.set(n.get().saturating_add(1)));
    zone_named(
        std::env::var("TZ").ok().as_deref(),
        std::fs::read_link("/etc/localtime").ok().as_deref(),
        std::fs::read_to_string("/etc/timezone").ok().as_deref(),
    )
    .or_else(|| {
        let local = std::fs::read("/etc/localtime").ok()?;
        let dir = std::env::var_os("TZDIR")
            .map(std::path::PathBuf::from)
            .filter(|d| d.is_absolute())
            .unwrap_or_else(|| "/usr/share/zoneinfo".into());
        copied_zone(local, &dir)
    })
}

/// [`zone_of_file`] for the copy `local`, kept while the copy stays the same: times are worked
/// out by the thousand, and a search reads the zone files.
#[cfg(target_os = "linux")]
fn copied_zone(local: Vec<u8>, dir: &std::path::Path) -> Zone {
    static FOUND: std::sync::Mutex<Option<(Vec<u8>, Zone)>> = std::sync::Mutex::new(None);
    let mut found = FOUND.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((was, zone)) = found.as_ref()
        && *was == local
    {
        return *zone;
    }
    let zone = zone_of_file(&local, dir);
    *found = Some((local, zone));
    zone
}

/// The zone whose file in `dir` (the system's zone files) is the very same as `local`, a copy
/// of one; else one whose file ends in the same rules for today's clocks (the last line of a
/// zone file), as a copy made before the zone files were updated does. None when `local` is no
/// zone file or nothing matches.
#[cfg(target_os = "linux")]
fn zone_of_file(local: &[u8], dir: &std::path::Path) -> Zone {
    let rules = rules_line(local)?;
    let mut files = Vec::new();
    zone_files(dir, "", &mut files);
    files.sort();
    let read = |name: &String| std::fs::read(dir.join(name)).ok();
    let same = files.iter().find(|name| {
        named_zone(name).is_some()
            && std::fs::metadata(dir.join(name.as_str()))
                .is_ok_and(|m| m.len() == local.len() as u64)
            && read(name).is_some_and(|b| b == local)
    });
    let ruled = || {
        files.iter().find(|name| {
            named_zone(name).is_some() && read(name).is_some_and(|b| rules_line(&b) == Some(rules))
        })
    };
    same.or_else(ruled).and_then(|name| named_zone(name))
}

/// Paths, from `dir`, of the files in the folder `dir/below` and the folders in it, links left
/// out; at most a few levels down and a few thousand files, as zone files are.
#[cfg(target_os = "linux")]
fn zone_files(dir: &std::path::Path, below: &str, out: &mut Vec<String>) {
    const FILES_MOST: usize = 10_000;
    if below.matches('/').count() > 3 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir.join(below)) else {
        return;
    };
    for entry in entries.flatten() {
        let (Ok(kind), Some(name)) = (
            entry.file_type(),
            entry.file_name().to_str().map(String::from),
        ) else {
            continue;
        };
        let path = match below {
            "" => name,
            below => format!("{below}/{name}"),
        };
        if out.len() >= FILES_MOST {
            return;
        } else if kind.is_dir() {
            zone_files(dir, &path, out);
        } else if kind.is_file() {
            out.push(path);
        }
    }
}

/// The last line of a zone file of version 2 or later: the rules for clocks after its last
/// listed change, such as `IST-5:30` or `CET-1CEST,M3.5.0,M10.5.0/3`. None for any other file,
/// or one whose line is empty.
#[cfg(target_os = "linux")]
fn rules_line(file: &[u8]) -> Option<&[u8]> {
    let version = *file.get(4)?;
    if !file.starts_with(b"TZif") || version < b'2' {
        return None;
    }
    let body = file.strip_suffix(b"\n")?;
    let start = body.iter().rposition(|&b| b == b'\n')?.checked_add(1)?;
    body.get(start..).filter(|line| !line.is_empty())
}

/// The zone chrono-tz knows by `name`, a zone file's path from the zone files' folder. Files in
/// `posix/` are the same zones, and those in `right/` too, with leap seconds counted, which a
/// phone's times leave out.
#[cfg(target_os = "linux")]
fn named_zone(name: &str) -> Zone {
    let name = name
        .strip_prefix("posix/")
        .or_else(|| name.strip_prefix("right/"))
        .unwrap_or(name);
    name.parse().ok()
}

/// The zone the first of `tz`, `link` and `file` names that chrono-tz knows. An empty `TZ`
/// means UTC. A `TZ` written as rules ("IST-5:30") names no zone, so the next is tried.
#[cfg(target_os = "linux")]
fn zone_named(tz: Option<&str>, link: Option<&std::path::Path>, file: Option<&str>) -> Zone {
    let named = |s: &str| {
        s.trim()
            .trim_start_matches(':')
            .parse::<chrono_tz::Tz>()
            .ok()
    };
    if tz.is_some_and(|t| t.trim().is_empty()) {
        return Some(chrono_tz::UTC);
    }
    let linked = || {
        // "/usr/share/zoneinfo/Asia/Kolkata", "../usr/share/zoneinfo/posix/Asia/Kolkata" or
        // ".../zoneinfo/right/Asia/Kolkata".
        let (_, name) = link?.to_str()?.split_once("zoneinfo/")?;
        named_zone(name)
    };
    tz.and_then(named)
        .or_else(linked)
        .or_else(|| file.and_then(named))
}

/// Phone time in ms as "20260131T140500Z"; None for a year outside 1 to 9999.
pub(crate) fn utc_stamp(ms: i64) -> Option<String> {
    utc(ms).map(|[y, mo, d, h, mi, s]| format!("{y:04}{mo:02}{d:02}T{h:02}{mi:02}{s:02}Z"))
}

/// The UTC date of a phone time in ms as "20260131"; None for a year outside 1 to 9999.
pub(crate) fn utc_date(ms: i64) -> Option<String> {
    utc(ms).map(|[y, mo, d, ..]| format!("{y:04}{mo:02}{d:02}"))
}

/// A Unix time in ms in UTC; None for a year outside 1 to 9999.
pub(crate) fn utc(ms: i64) -> Option<Parts> {
    let secs = ms.div_euclid(1000);
    let (y, mo, d) = civil(secs.div_euclid(86_400))?;
    let day = secs.rem_euclid(86_400);
    let year = u16::try_from(y).ok().filter(|y| (1..=9999).contains(y))?;
    // Each part is under 86,400, so it fits.
    let part = |n: i64| u16::try_from(n).ok();
    Some([
        year,
        mo,
        d,
        part(day / 3600)?,
        part(day % 3600 / 60)?,
        part(day % 60)?,
    ])
}

/// Year, month and day of a count of days from 1970-01-01, in the calendar used today
/// (H. Hinnant's "days from civil" turned around). None only for a count of days so far off
/// that the year does not fit.
fn civil(days: i64) -> Option<(i64, u16, u16)> {
    let z = days.checked_add(719_468)?;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = doe
        .checked_sub(doe / 1460)?
        .checked_add(doe / 36_524)?
        .checked_sub(doe / 146_096)?
        / 365;
    let doy = doe.checked_sub(
        yoe.checked_mul(365)?
            .checked_add(yoe / 4)?
            .checked_sub(yoe / 100)?,
    )?;
    let mp = doy.checked_mul(5)?.checked_add(2)? / 153;
    let day = doy
        .checked_sub(mp.checked_mul(153)?.checked_add(2)? / 5)?
        .checked_add(1)?;
    let month = if mp < 10 {
        mp.checked_add(3)?
    } else {
        mp.checked_sub(9)?
    };
    let month = u16::try_from(month).ok()?;
    let year = yoe
        .checked_add(era.checked_mul(400)?)?
        .checked_add(i64::from(month <= 2))?;
    Some((year, month, u16::try_from(day).ok()?))
}

/// A Unix time in ms in this computer's time zone.
#[cfg(windows)]
pub(crate) fn local(ms: i64) -> Option<Parts> {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Time::{
        FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime, SystemTimeToTzSpecificLocalTimeEx,
    };
    // FILETIME counts 100 ns steps from 1601.
    let t = u64::try_from(ms.checked_add(11_644_473_600_000)?.checked_mul(10_000)?).ok()?;
    let ft = FILETIME {
        dwLowDateTime: u32::try_from(t & u64::from(u32::MAX)).ok()?,
        dwHighDateTime: u32::try_from(t >> 32).ok()?,
    };
    // SAFETY: each call only reads and fills the structs it is given.
    let s = unsafe {
        let mut utc = std::mem::zeroed();
        if FileTimeToSystemTime(&ft, &mut utc) == 0 {
            return None;
        }
        let zone = HELD.with(|h| *h.borrow()).unwrap_or_else(read_zone);
        let mut s = utc;
        let done = match &zone {
            Some(zone) => SystemTimeToTzSpecificLocalTimeEx(zone, &utc, &mut s),
            // The zone could not be read: the current zone as Windows keeps it, not UTC.
            None => SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut s),
        };
        if done == 0 {
            return None;
        }
        s
    };
    Some([s.wYear, s.wMonth, s.wDay, s.wHour, s.wMinute, s.wSecond]).filter(|p| p[0] <= 9999)
}

/// The zone `GetDynamicTimeZoneInformation` filled in, or None when it answered
/// TIME_ZONE_ID_INVALID: the zone is then left all zeros, which reads every time as UTC.
#[cfg(windows)]
fn zone_found<T>(answer: u32, zone: &T) -> Option<&T> {
    use windows_sys::Win32::System::Time::TIME_ZONE_ID_INVALID;
    (answer != TIME_ZONE_ID_INVALID).then_some(zone)
}

/// A Unix time in ms in this computer's time zone; UTC when Linux names no zone.
#[cfg(target_os = "linux")]
pub(crate) fn local(ms: i64) -> Option<Parts> {
    use chrono::{Datelike, Timelike};
    let Some(zone) = HELD.with(|h| *h.borrow()).unwrap_or_else(read_zone) else {
        return utc(ms);
    };
    let t = chrono::DateTime::from_timestamp_millis(ms)?.with_timezone(&zone);
    let year = u16::try_from(t.year())
        .ok()
        .filter(|y| (1..=9999).contains(y))?;
    let part = |n: u32| u16::try_from(n).ok();
    Some([
        year,
        part(t.month())?,
        part(t.day())?,
        part(t.hour())?,
        part(t.minute())?,
        part(t.second())?,
    ])
}

/// A Unix time in ms in UTC, on systems where the app does not read the time zone.
#[cfg(not(any(windows, target_os = "linux")))]
pub(crate) fn local(ms: i64) -> Option<Parts> {
    utc(ms)
}

/// The moment of the clock time `local` (written as if it were UTC), with `offset_at` giving
/// this computer's offset from UTC in minutes at a moment. The offset is the one at the moment
/// itself: the one at `local` read as UTC can be the other side of a clock change, an hour off.
pub(crate) fn utc_of_local(local: i64, offset_at: impl Fn(i64) -> Option<i16>) -> Option<i64> {
    let near = local.checked_sub(i64::from(offset_at(local)?).checked_mul(60)?)?;
    local.checked_sub(i64::from(offset_at(near)?).checked_mul(60)?)
}

/// This computer's offset from UTC in minutes at the UTC second `utc_seconds`, with the clock
/// rules of that moment's own year, as [`local`] reads them.
#[cfg(windows)]
pub(crate) fn pc_utc_offset_minutes_at(utc_seconds: i64) -> Option<i16> {
    use mtp_rs::mtp::{DateTime, UtcOffset};
    let [y, mo, d, h, mi, s] = local(utc_seconds.checked_mul(1000)?)?;
    let part = |n: u16| u8::try_from(n).ok();
    let local_as_utc = DateTime::new(y, part(mo)?, part(d)?, part(h)?, part(mi)?, part(s)?)?
        .to_unix_seconds_with_fallback(UtcOffset::UTC)?;
    let offset_seconds = local_as_utc.checked_sub(utc_seconds)?;
    i16::try_from(offset_seconds / 60).ok()
}

/// This computer's offset from UTC in minutes at a moment; None when Linux names no zone.
#[cfg(target_os = "linux")]
pub(crate) fn pc_utc_offset_minutes_at(utc_seconds: i64) -> Option<i16> {
    use chrono::{Offset, TimeZone};
    let zone = HELD.with(|h| *h.borrow()).unwrap_or_else(read_zone)?;
    let at = chrono::DateTime::from_timestamp(utc_seconds, 0)?.naive_utc();
    let seconds = zone.offset_from_utc_datetime(&at).fix().local_minus_utc();
    i16::try_from(seconds / 60).ok()
}

#[cfg(not(any(windows, target_os = "linux")))]
pub(crate) fn pc_utc_offset_minutes_at(_: i64) -> Option<i16> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Local time is Windows' own; this checks the call works for old and new years alike.
    #[cfg(windows)]
    #[test]
    fn local_time_is_found_for_old_and_new_years() {
        for ms in [0, 631_152_000_000, 1_767_225_600_000, 4_102_444_800_000] {
            let [y, mo, d, h, mi, _] = local(ms).unwrap();
            let [uy, ..] = utc(ms).unwrap();
            assert!(y.abs_diff(uy) <= 1 && (1..=12).contains(&mo) && (1..=31).contains(&d));
            assert!(h < 24 && mi < 60);
        }
    }

    /// The offset an MTP file time is read with follows the clock rules of the time's own year:
    /// the United States moved its spring change from April to March in 2007.
    #[cfg(windows)]
    #[test]
    fn a_utc_offset_follows_the_rules_of_its_own_year() {
        use windows_sys::Win32::System::Time::EnumDynamicTimeZoneInformation;
        let eastern = (0..)
            .map_while(|i| {
                // SAFETY: the call only fills the struct it is given.
                unsafe {
                    let mut zone = std::mem::zeroed();
                    (EnumDynamicTimeZoneInformation(i, &mut zone) == 0).then_some(zone)
                }
            })
            .find(|z| {
                String::from_utf16_lossy(&z.TimeZoneKeyName).starts_with("Eastern Standard Time\0")
            })
            .unwrap();
        let _held = ZoneHeld {
            before: HELD.with(|h| h.borrow_mut().replace(Some(eastern))),
        };

        // 15 March 2006, 12:00 UTC: New York was still on winter time, UTC-5.
        assert_eq!(pc_utc_offset_minutes_at(1_142_424_000), Some(-300));
        // 15 March 2026, 12:00 UTC: summer time, UTC-4.
        assert_eq!(pc_utc_offset_minutes_at(1_773_576_000), Some(-240));
    }

    #[cfg(windows)]
    #[test]
    fn a_zone_windows_could_not_read_is_not_used() {
        use windows_sys::Win32::System::Time::TIME_ZONE_ID_INVALID;
        let zone = [0u8; 4];
        assert_eq!(zone_found(TIME_ZONE_ID_INVALID, &zone), None);
        // Unknown, standard time and daylight saving time: the zone was read.
        for answer in [0, 1, 2] {
            assert_eq!(zone_found(answer, &zone), Some(&zone));
        }
    }

    #[cfg(target_os = "linux")]
    mod linux {
        use super::super::*;
        use chrono_tz::Tz;
        use std::path::Path;

        const INDIA: Option<Tz> = Some(chrono_tz::Asia::Kolkata);

        #[test]
        fn the_zone_is_read_where_the_c_library_reads_it() {
            let link = Path::new("../usr/share/zoneinfo/Asia/Kolkata");
            let debian = "Asia/Kolkata\n";
            assert_eq!(zone_named(Some(":Asia/Kolkata"), None, None), INDIA);
            assert_eq!(zone_named(Some("Asia/Kolkata"), None, None), INDIA);
            assert_eq!(zone_named(None, Some(link), None), INDIA);
            assert_eq!(zone_named(None, None, Some(debian)), INDIA);
            // TZ comes first, then the link, then the file.
            let berlin = Some(chrono_tz::Europe::Berlin);
            assert_eq!(zone_named(Some("Europe/Berlin"), Some(link), None), berlin);
            assert_eq!(zone_named(None, Some(link), Some("Europe/Berlin")), INDIA);
        }

        #[test]
        fn a_zone_the_system_names_oddly_is_still_found() {
            let posix = Path::new("/usr/share/zoneinfo/posix/Asia/Kolkata");
            assert_eq!(zone_named(None, Some(posix), None), INDIA);
            // Rules in place of a name: the link names the zone instead.
            let link = Path::new("/usr/share/zoneinfo/Asia/Kolkata");
            assert_eq!(zone_named(Some("IST-5:30"), Some(link), None), INDIA);
            // An empty TZ is UTC, as the C library reads it.
            assert_eq!(zone_named(Some(""), Some(link), None), Some(chrono_tz::UTC));
        }

        /// A link into the zone files with leap seconds names the same zone.
        #[test]
        fn a_link_to_a_zone_with_leap_seconds_names_the_zone() {
            let right = Path::new("/usr/share/zoneinfo/right/Asia/Kolkata");
            assert_eq!(zone_named(None, Some(right), None), INDIA);
        }

        /// A zone file of version 2 that ends in `rules`, with `body` before them.
        fn zone_file(body: &str, rules: &str) -> Vec<u8> {
            format!("TZif2{body}\n{rules}\n").into_bytes()
        }

        /// A small folder of zone files, as /usr/share/zoneinfo holds them.
        fn zone_files_in(files: &[(&str, Vec<u8>)]) -> tempfile::TempDir {
            let dir = tempfile::tempdir().unwrap();
            for (name, bytes) in files {
                let path = dir.path().join(name);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, bytes).unwrap();
            }
            dir
        }

        /// An /etc/localtime copied from the zone files, not linked, is known by its bytes,
        /// or, when the zone files were updated since, by its rules for today's clocks.
        #[test]
        fn a_copied_zone_file_is_found_among_the_zone_files() {
            let india = zone_file("india", "IST-5:30");
            let berlin = zone_file("berlin", "CET-1CEST,M3.5.0,M10.5.0/3");
            let dir = zone_files_in(&[
                ("Asia/Kolkata", india.clone()),
                ("Europe/Berlin", berlin.clone()),
                (
                    "right/Europe/Berlin",
                    zone_file("leap", "CET-1CEST,M3.5.0,M10.5.0/3"),
                ),
                ("zone.tab", b"# not a zone".to_vec()),
            ]);

            assert_eq!(zone_of_file(&india, dir.path()), INDIA);
            assert_eq!(
                zone_of_file(&zone_file("leap", "CET-1CEST,M3.5.0,M10.5.0/3"), dir.path()),
                Some(chrono_tz::Europe::Berlin)
            );
            let older = zone_file("older berlin", "CET-1CEST,M3.5.0,M10.5.0/3");
            assert_eq!(
                zone_of_file(&older, dir.path()),
                Some(chrono_tz::Europe::Berlin)
            );
            // Not a zone file, an old one with no rules line, or rules no zone file has.
            assert_eq!(zone_of_file(b"# not a zone", dir.path()), None);
            assert_eq!(zone_of_file(b"TZif\0india\nIST-5:30\n", dir.path()), None);
            assert_eq!(zone_of_file(&zone_file("x", "MARS-9"), dir.path()), None);
        }

        /// The system's own zone files, where the computer has them: a copy of one is found.
        #[test]
        fn a_copy_of_a_system_zone_file_is_found() {
            let dir = Path::new("/usr/share/zoneinfo");
            let Ok(kolkata) = std::fs::read(dir.join("Asia/Kolkata")) else {
                return;
            };
            assert_eq!(zone_of_file(&kolkata, dir), INDIA);
        }

        /// Nothing names a zone: times stay in UTC, and the offset is not guessed.
        #[test]
        fn without_a_zone_times_are_utc() {
            assert_eq!(
                zone_named(None, Some(Path::new("/etc/elsewhere")), None),
                None
            );
            assert_eq!(zone_named(Some("Mars/Base"), None, Some("\n")), None);
            let _utc = hold(None);
            assert_eq!(local(0), utc(0));
            assert_eq!(pc_utc_offset_minutes_at(0), None);
        }

        #[test]
        fn local_time_follows_the_zone() {
            let _india = hold(INDIA);
            assert_eq!(local(0), Some([1970, 1, 1, 5, 30, 0]));
            assert_eq!(when_ms(1_767_225_600_000), "2026-01-01 05:30");
            assert_eq!(pc_utc_offset_minutes_at(0), Some(330));
        }

        /// An old summer time gets that year's clock change, an hour on from winter.
        #[test]
        fn local_time_keeps_each_dates_daylight_saving() {
            let _berlin = hold(Some(chrono_tz::Europe::Berlin));
            // 2026-01-15 and 2026-07-15, both 12:00 UTC.
            assert_eq!(local(1_768_478_400_000), Some([2026, 1, 15, 13, 0, 0]));
            assert_eq!(local(1_784_116_800_000), Some([2026, 7, 15, 14, 0, 0]));
            assert_eq!(pc_utc_offset_minutes_at(1_784_116_800), Some(120));
        }

        /// The zone is asked for once while it is held, so an export does not ask for each time.
        #[test]
        fn the_zone_is_read_once_while_it_is_held() {
            let reads = || ZONE_READS.with(std::cell::Cell::get);
            let before = reads();
            let held = hold_zone();
            for ms in [0, 1_767_225_600_000] {
                local(ms);
            }
            assert_eq!(reads() - before, 1);
            drop(held);
            local(0);
            assert_eq!(reads() - before, 2);
        }
    }

    #[test]
    fn a_time_in_ms_reads_as_its_text_does() {
        for ms in [
            0,
            -1,
            1_767_225_600_000,
            951_782_400_000,
            i64::MAX,
            i64::MIN,
        ] {
            assert_eq!(when_ms(ms), when(&ms.to_string()));
        }
    }

    #[test]
    fn local_times_are_the_same_while_the_zone_is_held() {
        let times = [0, 631_152_000_000, 1_767_225_600_000, 1_782_864_000_000];
        let free: Vec<_> = times.iter().map(|&ms| local(ms)).collect();
        let outer = hold_zone();
        let inner = hold_zone();
        drop(inner);
        let held: Vec<_> = times.iter().map(|&ms| local(ms)).collect();
        drop(outer);
        assert_eq!(free, held);
    }

    /// The zone is asked for once while it is held, so an export does not ask for each time.
    #[cfg(windows)]
    #[test]
    fn the_zone_is_read_once_while_it_is_held() {
        let reads = || ZONE_READS.with(std::cell::Cell::get);
        let before = reads();
        let held = hold_zone();
        for ms in [0, 1_767_225_600_000, 1_782_864_000_000] {
            assert!(local(ms).is_some());
        }
        assert_eq!(reads() - before, 1);
        drop(held);
        local(0);
        assert_eq!(reads() - before, 2);
    }

    #[test]
    fn works_out_utc_dates_without_the_system() {
        assert_eq!(utc(0), Some([1970, 1, 1, 0, 0, 0]));
        assert_eq!(utc(1_767_225_600_000), Some([2026, 1, 1, 0, 0, 0]));
        assert_eq!(utc(951_782_400_000), Some([2000, 2, 29, 0, 0, 0]));
        assert_eq!(utc(4_107_542_400_000), Some([2100, 3, 1, 0, 0, 0]));
        assert_eq!(utc(1_767_229_261_999), Some([2026, 1, 1, 1, 1, 1]));
    }

    #[test]
    fn times_before_1970_count_back() {
        assert_eq!(utc(-1), Some([1969, 12, 31, 23, 59, 59]));
        assert_eq!(utc(-62_135_596_800_000), Some([1, 1, 1, 0, 0, 0]));
    }

    #[test]
    fn years_outside_1_to_9999_have_no_date() {
        assert_eq!(utc(253_402_300_800_000), None); // 10000-01-01
        assert_eq!(utc(-62_135_596_800_001), None); // the last second of year 0
        assert_eq!(utc(i64::MAX), None);
        assert_eq!(utc(i64::MIN), None);
        assert_eq!(utc_stamp(i64::MAX), None);
    }

    #[test]
    fn writes_ics_stamps_and_dates() {
        assert_eq!(
            utc_stamp(1_767_229_200_000).as_deref(),
            Some("20260101T010000Z")
        );
        assert_eq!(utc_date(1_767_225_600_000).as_deref(), Some("20260101"));
        assert_eq!(utc_date(-62_135_596_800_000).as_deref(), Some("00010101"));
    }

    #[test]
    fn text_that_is_not_a_time_shows_as_it_is() {
        assert_eq!(when("soon"), "soon");
        assert_eq!(when(&i64::MAX.to_string()), i64::MAX.to_string());
    }
}
