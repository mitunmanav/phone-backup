//! Phone times as dates: in this computer's time zone, or in UTC.

/// Phone time in ms as "2026-10-31 14:05" in this computer's time zone; the raw text if it is not a time.
pub(crate) fn when(ms: &str) -> String {
    ms.parse()
        .ok()
        .and_then(|ms| time(ms, true))
        .map_or(ms.to_string(), |[y, mo, d, h, mi, _]| {
            format!("{y}-{mo:02}-{d:02} {h:02}:{mi:02}")
        })
}

/// Phone time in ms as "20260131T140500Z".
pub(crate) fn utc(ms: i64) -> String {
    time(ms, false).map_or(String::new(), |[y, mo, d, h, mi, s]| {
        format!("{y}{mo:02}{d:02}T{h:02}{mi:02}{s:02}Z")
    })
}

/// [year, month, day, hour, minute, second] of a Unix time in ms, in local time or UTC.
#[cfg(windows)]
pub(crate) fn time(ms: i64, local: bool) -> Option<[u16; 6]> {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
    // FILETIME counts 100 ns steps from 1601.
    let t = u64::try_from(ms.checked_add(11_644_473_600_000)?.checked_mul(10_000)?).ok()?;
    let ft = FILETIME {
        dwLowDateTime: t as u32,
        dwHighDateTime: (t >> 32) as u32,
    };
    // SAFETY: both calls only read and fill the structs they are given; null means the current time zone.
    let s = unsafe {
        let mut utc = std::mem::zeroed();
        if FileTimeToSystemTime(&ft, &mut utc) == 0 {
            return None;
        }
        let mut s = utc;
        if local && SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut s) == 0 {
            return None;
        }
        s
    };
    Some([s.wYear, s.wMonth, s.wDay, s.wHour, s.wMinute, s.wSecond])
}

#[cfg(not(windows))]
pub(crate) fn time(_: i64, _: bool) -> Option<[u16; 6]> {
    None
}
