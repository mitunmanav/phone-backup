//! The calendar: the backup's events, and an ICS file that Google Calendar, Outlook and phones
//! can import.

use super::text::{EVENT_KEYS, records, rows};
use super::time::{utc_date, utc_stamp};
use super::zone;
use crate::phone::helper::{text_rows, text_rows_equal};
use chrono::{Datelike, NaiveDate, NaiveDateTime};
use chrono_tz::Tz;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::time::UNIX_EPOCH;

const DAY_MS: i64 = 86_400_000;

/// One calendar event of the backup.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Event {
    pub title: String,
    /// Start, phone time in ms, as saved.
    pub start: String,
    /// End, phone time in ms; empty for a repeating event, which has `duration` instead.
    pub end: String,
    pub all_day: bool,
    pub place: String,
    pub about: String,
    pub rrule: String,
    /// Length of each time a repeating event happens, as Android saves it ("P3600S", "P1D").
    pub duration: String,
    /// Times a repeating event was left out, as Android saves them.
    pub exdate: String,
    /// The event's own time zone, such as "Europe/Berlin", when calendar.json gives it.
    pub zone: String,
    /// Deleted or cancelled, a cancelled single time of a repeating event included. A moved or
    /// changed single time is not hidden: it is written as an event of its own, since the
    /// backup does not say which time of the series it replaces.
    pub hidden: bool,
}

/// The events of calendar.txt, each file read once. The helper app's calendar.json adds what
/// the text does not have: lengths, left-out times, and which are cancelled. It fits when its
/// items, written as text rows, are the very rows of calendar.txt, as the restore checks it:
/// the text of a run that wrote a JSON is that JSON's own rows. One that is damaged or left
/// from another backup cannot tell which events were deleted or cancelled, so then there are
/// none: None. Without calendar.json (None or empty), the text alone.
pub(crate) fn checked_events(text: &str, json: Option<&str>) -> Option<Vec<Event>> {
    match json.filter(|j| !j.is_empty()) {
        Some(json) => items(json, text).map(|items| items.iter().map(from_item).collect()),
        None => Some(rows(text, &EVENT_KEYS).into_iter().map(from_row).collect()),
    }
}

fn items(json: &str, text: &str) -> Option<Vec<Value>> {
    serde_json::from_str::<Vec<Value>>(json)
        .ok()
        .filter(|items| {
            text_rows_equal(items, &EVENT_KEYS, text)
                || records(&text_rows(items, &EVENT_KEYS), &EVENT_KEYS)
                    == records(text, &EVENT_KEYS)
        })
}

fn from_row([title, start, end, all_day, place, about, rrule]: [String; 7]) -> Event {
    Event {
        title,
        start,
        end,
        all_day: all_day == "1",
        place,
        about,
        rrule,
        ..Event::default()
    }
}

fn from_item(item: &Value) -> Event {
    let s = |key: &str| match &item[key] {
        Value::String(s) if s != "NULL" => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    };
    let set = |key: &str| !matches!(s(key).as_str(), "" | "0");
    Event {
        title: s("title"),
        start: s("dtstart"),
        end: s("dtend"),
        all_day: s("allDay") == "1",
        place: s("eventLocation"),
        about: s("description"),
        rrule: s("rrule"),
        duration: s("duration"),
        exdate: s("exdate"),
        zone: s("eventTimezone"),
        hidden: set("deleted") || s("eventStatus") == "2",
    }
}

/// For the fuzz targets in fuzz/: any text read as calendar.txt, with a calendar.json after a
/// NUL if there is one, and written as an ICS file.
#[cfg(feature = "fuzzing")]
pub fn fuzz_calendar(input: &str) {
    let (text, json) = match input.split_once('\0') {
        Some((text, json)) => (text, Some(json)),
        None => (input, None),
    };
    // The text alone too, as a backup without calendar.json reads it, so the fuzzer reaches
    // those inputs; the export keeps its earlier calendar when a JSON does not fit.
    let events = checked_events(text, json)
        .or_else(|| checked_events(text, None))
        .unwrap_or_default();
    let _ = ics(&events);
}

/// Android's event length ("P3600S", "PT1H", "P1D", "P1W") in ms. Android writes seconds
/// without the "T" the standard asks for, so "M" after either is minutes.
pub(crate) fn duration_ms(text: &str) -> Option<i64> {
    let trimmed = text.trim();
    let rest = trimmed.strip_prefix('+').unwrap_or(trimmed);
    let rest = rest.strip_prefix('P')?;
    let (mut total, mut number, mut any) = (0i64, String::new(), false);
    for c in rest.chars() {
        match c {
            '0'..='9' => number.push(c),
            'T' if number.is_empty() => {}
            'W' | 'D' | 'H' | 'M' | 'S' => {
                let n: i64 = number.parse().ok()?;
                let unit = match c {
                    'W' => 7 * DAY_MS,
                    'D' => DAY_MS,
                    'H' => 3_600_000,
                    'M' => 60_000,
                    _ => 1000,
                };
                total = total.checked_add(n.checked_mul(unit)?)?;
                number.clear();
                any = true;
            }
            _ => return None,
        }
    }
    (any && number.is_empty()).then_some(total)
}

/// When an event ends, in ms: its end, or its start plus its length. Never before it starts,
/// and an all-day event lasts at least one day.
fn end_ms(e: &Event, start: i64) -> i64 {
    let end = e
        .end
        .parse::<i64>()
        .ok()
        .or_else(|| duration_ms(&e.duration).and_then(|d| start.checked_add(d)))
        .unwrap_or(start)
        .max(start);
    if e.all_day {
        end.max(start.saturating_add(DAY_MS))
    } else {
        end
    }
}

/// A calendar file Google Calendar, Outlook and phones can import. Deleted and cancelled
/// events are left out.
pub(crate) fn ics(events: &[Event]) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(0));
    let stamp = utc_stamp(now).unwrap_or_else(|| "19700101T000000Z".into());
    let mut uids = HashMap::new();
    let mut body = String::new();
    // The first year each zone's events start in, for the zone's VTIMEZONE block.
    let mut zones: BTreeMap<&'static str, (Tz, i32)> = BTreeMap::new();
    for e in events.iter().filter(|e| !e.hidden) {
        let Ok(start) = e.start.parse::<i64>() else {
            continue;
        };
        let end = end_ms(e, start);
        let rrule = repeat_rule(&plain(&e.rrule), e.all_day);
        // A repeating timed event is written in its own zone, so it keeps its hour on both
        // sides of a clock change. A single time is the same moment in UTC.
        let zone = (!e.all_day && !rrule.is_empty())
            .then(|| zone::named(&e.zone))
            .flatten();
        // All-day events are stored as UTC midnights.
        let dates = if e.all_day {
            utc_date(start)
                .zip(utc_date(end))
                .map(|(from, to)| (format!(";VALUE=DATE:{from}"), format!(";VALUE=DATE:{to}")))
        } else if let Some(tz) = zone {
            zone::local_stamp(tz, start)
                .zip(zone::local_stamp(tz, end))
                .map(|(from, to)| {
                    let id = tz.name();
                    (format!(";TZID={id}:{from}"), format!(";TZID={id}:{to}"))
                })
        } else {
            utc_stamp(start)
                .zip(utc_stamp(end))
                .map(|(from, to)| (format!(":{from}"), format!(":{to}")))
        };
        // A date outside the years 1 to 9999: skip the event rather than write a broken date.
        let Some((from, to)) = dates else {
            continue;
        };
        let mut lines = vec![
            "BEGIN:VEVENT".to_string(),
            format!("UID:{}", unique(&mut uids, uid(e))),
            format!("DTSTAMP:{stamp}"),
            format!("DTSTART{from}"),
            format!("DTEND{to}"),
            format!("SUMMARY:{}", ics_text(&e.title)),
        ];
        if !e.place.is_empty() {
            lines.push(format!("LOCATION:{}", ics_text(&e.place)));
        }
        if !e.about.is_empty() {
            lines.push(format!("DESCRIPTION:{}", ics_text(&e.about)));
        }
        if !rrule.is_empty() {
            lines.push(format!("RRULE:{rrule}"));
            lines.extend(exdate(&e.exdate, e.all_day, zone));
        }
        lines.push("END:VEVENT".into());
        for line in lines {
            body += &fold(&line);
        }
        if let Some(tz) = zone {
            let year = start_year(start);
            let first = zones.entry(tz.name()).or_insert((tz, year));
            first.1 = first.1.min(year);
        }
    }
    let mut out = String::from("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Phone Backup//EN\r\n");
    // Each zone's clock changes from its first event's year until 20 years after today, whatever
    // the events say: a series with no end goes on, and so must its rules, but a date far ahead
    // would make a block of thousands of years. Calendars carry the last rule on past the block.
    // Zone rules before 1900 are local sun times, so an older first year starts there.
    let to = start_year(now).saturating_add(20).min(9999);
    for (tz, from) in zones.into_values() {
        for line in zone::vtimezone(tz, from.clamp(1900, to), to) {
            out += &fold(&line);
        }
    }
    out + &body + "END:VCALENDAR\r\n"
}

/// The UTC year of a phone time in ms.
fn start_year(ms: i64) -> i32 {
    chrono::DateTime::from_timestamp_millis(ms).map_or(1970, |t| t.year())
}

/// The same event gets the same id in every export, so importing a newer export again
/// updates the events instead of adding them twice.
fn uid(e: &Event) -> String {
    let mut h = Sha256::new();
    for part in [&e.title, &e.start, &e.rrule] {
        h.update(part.as_bytes());
        h.update([0]);
    }
    let digest: [u8; 32] = h.finalize().into();
    let hex = crate::password::hex(digest.get(..12).unwrap_or(&digest));
    format!("{hex}@phone-backup")
}

/// `uid`, or "2-uid", "3-uid"... when another event in this file already has it. `seen` holds
/// each id given, with the last number tried for it: every lower one is taken, so events that
/// repeat an id never try those again.
fn unique(seen: &mut HashMap<String, usize>, uid: String) -> String {
    let Some(&last) = seen.get(&uid) else {
        seen.insert(uid.clone(), 1);
        return uid;
    };
    let mut n = last;
    let given = loop {
        n = n.saturating_add(1);
        let candidate = format!("{n}-{uid}");
        if !seen.contains_key(&candidate) {
            break candidate;
        }
    };
    seen.insert(given.clone(), 1);
    seen.insert(uid, n);
    given
}

/// Android's left-out times ("20260105T090000Z,…", "Europe/Berlin;20260105T090000,…" or
/// "20260105,…") as the EXDATE line of an event: dates for an all-day event; for a timed one
/// local times in `zone`, the zone its start is written in, or UTC times without one. Each
/// time must be a whole date or date and time, all of one kind, and a local time needs a zone
/// this app knows. Anything else is left out, as an EXDATE a calendar misreads would hide or
/// keep the wrong meetings.
fn exdate(text: &str, all_day: bool, zone: Option<Tz>) -> Option<String> {
    let (given, list) = match text.split_once(';') {
        Some((name, list)) => (Some(name), list),
        None => (None, text),
    };
    // The zone local times in the list are in; UTC itself counts.
    let given = match given {
        None => None,
        Some("UTC" | "Etc/UTC") => Some(chrono_tz::UTC),
        Some(name) => Some(zone::named(name)?),
    };
    let times: Vec<Left> = list
        .split(',')
        .filter(|t| !t.is_empty())
        .map(left_out)
        .collect::<Option<_>>()?;
    let first = times.first()?;
    if !times
        .iter()
        .all(|t| std::mem::discriminant(t) == std::mem::discriminant(first))
    {
        return None;
    }
    if all_day {
        let dates: Vec<String> = times
            .iter()
            .map(|t| zone::stamp(t.date().and_time(chrono::NaiveTime::MIN))[..8].to_string())
            .collect();
        return Some(format!("EXDATE;VALUE=DATE:{}", dates.join(",")));
    }
    let moments: Vec<i64> = times
        .iter()
        .map(|t| match *t {
            Left::Utc(at) => Some(at.and_utc().timestamp_millis()),
            Left::Local(at) => zone::local_ms(given?, at),
            Left::Date(_) => None,
        })
        .collect::<Option<_>>()?;
    Some(match zone {
        Some(tz) => {
            let local: Vec<String> = moments
                .iter()
                .map(|&ms| zone::local_stamp(tz, ms))
                .collect::<Option<_>>()?;
            format!("EXDATE;TZID={}:{}", tz.name(), local.join(","))
        }
        None => {
            let utc: Vec<String> = moments
                .iter()
                .map(|&ms| utc_stamp(ms))
                .collect::<Option<_>>()?;
            format!("EXDATE:{}", utc.join(","))
        }
    })
}

/// One left-out time as Android saves it.
enum Left {
    /// "20260105": a whole day.
    Date(NaiveDate),
    /// "20260105T090000Z".
    Utc(NaiveDateTime),
    /// "20260105T090000", in the zone named before the list.
    Local(NaiveDateTime),
}

impl Left {
    fn date(&self) -> NaiveDate {
        match self {
            Left::Date(d) => *d,
            Left::Utc(t) | Left::Local(t) => t.date(),
        }
    }
}

fn left_out(token: &str) -> Option<Left> {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let date = |s: &str| {
        (s.len() == 8 && digits(s))
            .then(|| NaiveDate::parse_from_str(s, "%Y%m%d").ok())
            .flatten()
    };
    let time = |s: &str| -> Option<NaiveDateTime> {
        let (d, t) = s.split_once('T')?;
        (t.len() == 6 && digits(t))
            .then(|| {
                date(d)?
                    .and_time(chrono::NaiveTime::parse_from_str(t, "%H%M%S").ok()?)
                    .into()
            })
            .flatten()
    };
    match token.len() {
        8 => date(token).map(Left::Date),
        15 => time(token).map(Left::Local),
        16 => time(token.strip_suffix('Z')?).map(Left::Utc),
        _ => None,
    }
}

/// The repeat rule as an ICS writes it. An all-day event starts on a date, so its UNTIL must be
/// a date too: Android saves it with a time ("UNTIL=20260301T000000Z"), which strict calendars
/// refuse and others read as the wrong last day.
fn repeat_rule(rule: &str, all_day: bool) -> String {
    if !all_day {
        return rule.to_string();
    }
    rule.split(';')
        .map(|part| match part.strip_prefix("UNTIL=") {
            Some(until) if until.len() > 8 && until.is_char_boundary(8) => &part[..14],
            _ => part,
        })
        .collect::<Vec<_>>()
        .join(";")
}

/// Text without line breaks or other control characters, which would start a new line.
fn plain(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).collect()
}

/// Text in an ICS value: \ ; , escaped, a line break as \n, and no other control
/// characters (tabs aside), which strict calendar programs refuse.
pub(crate) fn ics_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.replace("\r\n", "\n").chars() {
        match c {
            '\\' => out += "\\\\",
            ';' => out += "\\;",
            ',' => out += "\\,",
            '\n' => out += "\\n",
            '\t' => out.push(c),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// ICS lines longer than 75 bytes continue on the next line after a space, never mid-letter.
pub(crate) fn fold(line: &str) -> String {
    let mut out = String::new();
    let mut len: usize = 0;
    for c in line.chars() {
        if len.saturating_add(c.len_utf8()) > 75 {
            out += "\r\n ";
            len = 1;
        }
        out.push(c);
        len = len.saturating_add(c.len_utf8());
    }
    out + "\r\n"
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use std::collections::HashSet;

    /// The events, from the text alone when calendar.json does not fit.
    fn events(text: &str, json: Option<&str>) -> Vec<Event> {
        checked_events(text, json)
            .or_else(|| checked_events(text, None))
            .unwrap_or_default()
    }

    fn json_fits(text: &str, json: &str) -> bool {
        checked_events(text, Some(json)).is_some()
    }

    #[test]
    fn a_calendar_json_that_does_not_fit_gives_no_events() {
        let text = "Row: 0 title=Now, dtstart=5, dtend=NULL, allDay=0, eventLocation=NULL, description=NULL, rrule=NULL";
        let fits = r#"[{"title":"Now","dtstart":"5","allDay":"0","eventStatus":"2"}]"#;
        assert_eq!(checked_events(text, Some("[]")), None);
        assert_eq!(checked_events(text, Some("[{")), None);
        let from_json = checked_events(text, Some(fits)).unwrap();
        assert!(from_json[0].hidden);
        for no_json in [None, Some("")] {
            let from_text = checked_events(text, no_json).unwrap();
            assert_eq!(
                (from_text[0].title.as_str(), from_text[0].hidden),
                ("Now", false)
            );
        }
    }

    fn event(start: &str) -> Event {
        Event {
            title: "Gym".into(),
            start: start.into(),
            ..Event::default()
        }
    }

    #[test]
    fn writes_timed_and_all_day_events() {
        let text = "Row: 0 title=Dentist, Dr. Lee; room 2, dtstart=1767225600000, dtend=1767229200000, allDay=0, eventLocation=NULL, description=Bring 😀 card\nand form, rrule=NULL\n\
             Row: 1 title=Holiday, dtstart=1767225600000, dtend=NULL, allDay=1, eventLocation=Home, description=NULL, rrule=FREQ=YEARLY";
        let ics = ics(&events(text, None));
        assert!(ics.contains("DTSTART:20260101T000000Z\r\nDTEND:20260101T010000Z\r\n"));
        assert!(ics.contains("SUMMARY:Dentist\\, Dr. Lee\\; room 2\r\n"));
        assert!(ics.contains("DESCRIPTION:Bring 😀 card\\nand form\r\n"));
        assert!(ics.contains("DTSTART;VALUE=DATE:20260101\r\nDTEND;VALUE=DATE:20260102\r\n"));
        assert!(ics.contains("LOCATION:Home\r\nRRULE:FREQ=YEARLY\r\n"));
        assert_eq!(ics.matches("BEGIN:VEVENT").count(), 2);
    }

    #[test]
    fn a_repeating_event_lasts_its_saved_length() {
        let json = r#"[{"title":"Gym","dtstart":"1767225600000","dtend":null,"allDay":"0","rrule":"FREQ=WEEKLY","duration":"P3600S"}]"#;
        let text = "Row: 0 title=Gym, dtstart=1767225600000, dtend=NULL, allDay=0, eventLocation=NULL, description=NULL, rrule=FREQ=WEEKLY";
        let ics = ics(&events(text, Some(json)));
        assert!(
            ics.contains("DTSTART:20260101T000000Z\r\nDTEND:20260101T010000Z\r\n"),
            "{ics}"
        );
    }

    #[test]
    fn a_repeating_all_day_event_keeps_all_its_days() {
        let e = Event {
            all_day: true,
            rrule: "FREQ=YEARLY".into(),
            duration: "P3D".into(),
            ..event("1767225600000")
        };
        assert!(ics(&[e]).contains("DTSTART;VALUE=DATE:20260101\r\nDTEND;VALUE=DATE:20260104\r\n"));
    }

    #[test]
    fn reads_android_lengths() {
        assert_eq!(duration_ms("P3600S"), Some(3_600_000));
        assert_eq!(duration_ms("PT1H30M"), Some(5_400_000));
        assert_eq!(duration_ms("P1D"), Some(DAY_MS));
        assert_eq!(duration_ms("P2W"), Some(14 * DAY_MS));
        assert_eq!(duration_ms("P1DT1S"), Some(DAY_MS + 1000));
        assert_eq!(duration_ms(""), None);
        assert_eq!(duration_ms("P"), None);
        assert_eq!(duration_ms("P5"), None);
        assert_eq!(duration_ms("P1Y"), None);
    }

    #[test]
    fn leaves_out_cancelled_and_deleted_but_keeps_a_moved_time() {
        let json = r#"[
            {"title":"Gym","dtstart":"100","rrule":"FREQ=WEEKLY","deleted":"0","eventStatus":"1"},
            {"title":"Gym moved","dtstart":"700","original_id":"5","eventStatus":"1"},
            {"title":"Gym off","dtstart":"1400","original_sync_id":"abc","eventStatus":"2"},
            {"title":"Old","dtstart":"9","deleted":"1"},
            {"title":"Called off","dtstart":"9","eventStatus":"2"}
        ]"#;
        // The text the backup wrote from that JSON.
        let text = text_rows(
            &serde_json::from_str::<Vec<Value>>(json).unwrap(),
            &EVENT_KEYS,
        );
        let ics = ics(&events(&text, Some(json)));
        assert_eq!(ics.matches("BEGIN:VEVENT").count(), 2, "{ics}");
        assert!(ics.contains("SUMMARY:Gym\r\n"));
        assert!(ics.contains("SUMMARY:Gym moved\r\n"));
    }

    #[test]
    fn only_a_calendar_json_with_an_item_for_each_row_fits() {
        let text = "Row: 0 title=Now, dtstart=5, dtend=NULL, allDay=0, eventLocation=NULL, description=NULL, rrule=NULL";
        assert!(json_fits(
            text,
            r#"[{"title":"Now","dtstart":"5","allDay":"0"}]"#
        ));
        assert!(!json_fits(text, r#"[{"title":"Now","dtstart":"5"}"#));
        assert!(!json_fits(text, "[]"));
        assert!(!json_fits(text, "not json"));
        assert!(json_fits("", "[]"));
    }

    #[test]
    fn a_calendar_json_that_does_not_match_the_text_is_not_used() {
        let json = r#"[{"title":"Stale","dtstart":"1"},{"title":"Stale too","dtstart":"2"}]"#;
        let text = "Row: 0 title=Now, dtstart=5, dtend=NULL, allDay=0, eventLocation=NULL, description=NULL, rrule=NULL";
        let found = events(text, Some(json));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].title, "Now");
    }

    #[test]
    fn an_all_day_repeat_rule_ends_on_a_date() {
        let e = Event {
            all_day: true,
            rrule: "FREQ=WEEKLY;UNTIL=20260301T000000Z;BYDAY=TH".into(),
            ..event("1767225600000")
        };
        assert!(
            ics(&[e]).contains("\r\nRRULE:FREQ=WEEKLY;UNTIL=20260301;BYDAY=TH\r\n"),
            "an all-day event's UNTIL has no time"
        );
        // A timed event keeps its time.
        let timed = Event {
            rrule: "FREQ=WEEKLY;UNTIL=20260301T000000Z".into(),
            ..event("1767225600000")
        };
        assert!(ics(&[timed]).contains("\r\nRRULE:FREQ=WEEKLY;UNTIL=20260301T000000Z\r\n"));
    }

    #[test]
    fn a_calendar_json_with_as_many_rows_but_other_events_is_not_used() {
        let text = "Row: 0 title=Now, dtstart=5, dtend=NULL, allDay=0, eventLocation=NULL, description=NULL, rrule=NULL";
        let other = r#"[{"title":"Stale","dtstart":"1","allDay":"0","deleted":"1"}]"#;
        assert_eq!(checked_events(text, Some(other)), None);
        let found = events(text, Some(other));
        assert_eq!((found[0].title.as_str(), found[0].hidden), ("Now", false));
    }

    #[test]
    fn writes_left_out_times_of_a_repeating_event() {
        let e = Event {
            rrule: "FREQ=WEEKLY".into(),
            exdate: "20260108T000000Z,20260115T000000Z".into(),
            ..event("1767225600000")
        };
        assert!(ics(&[e]).contains("\r\nEXDATE:20260108T000000Z,20260115T000000Z\r\n"));
    }

    #[test]
    fn left_out_times_are_written_in_the_form_of_the_event_start() {
        let berlin = zone::named("Europe/Berlin");
        // A timed event written in UTC takes every left-out time in UTC.
        assert_eq!(
            exdate("Asia/Kolkata;20260108T053000", false, None).as_deref(),
            Some("EXDATE:20260108T000000Z")
        );
        assert_eq!(
            exdate("UTC;20260108T000000", false, None).as_deref(),
            Some("EXDATE:20260108T000000Z")
        );
        // A timed event written in its own zone takes them in that zone.
        assert_eq!(
            exdate("20260108T080000Z,20260708T070000Z", false, berlin).as_deref(),
            Some("EXDATE;TZID=Europe/Berlin:20260108T090000,20260708T090000")
        );
        // An all-day event takes plain dates.
        assert_eq!(
            exdate("20260108,20260115", true, None).as_deref(),
            Some("EXDATE;VALUE=DATE:20260108,20260115")
        );
        assert_eq!(
            exdate("20260108T000000Z", true, None).as_deref(),
            Some("EXDATE;VALUE=DATE:20260108")
        );
    }

    #[test]
    fn left_out_times_a_calendar_would_misread_are_left_out() {
        // A bare date cannot say which time of a timed event was left out.
        assert_eq!(exdate("20260108,20260115", false, None), None);
        // A local time needs a zone this app knows.
        assert_eq!(exdate("20260108T090000", false, None), None);
        assert_eq!(exdate("bad zone;20260108T090000", false, None), None);
        assert_eq!(exdate("Mars/Olympus;20260108T090000", false, None), None);
        // Times of different kinds, or not whole, are not guessed at.
        assert_eq!(exdate("20260108,20260115T000000Z", true, None), None);
        assert_eq!(exdate("20260108T000000Z,2026011", false, None), None);
        assert_eq!(exdate("2026010T000000Z", false, None), None);
        assert_eq!(exdate("20261308T000000Z", false, None), None);
        assert_eq!(exdate("20260108T250000Z", false, None), None);
        assert_eq!(exdate("+0260108T000000Z", false, None), None);
        assert_eq!(exdate("", false, None), None);
        assert_eq!(exdate("20260108\r\nX-EVIL:1", true, None), None);
    }

    #[test]
    fn a_weekly_meeting_keeps_its_local_hour_across_a_clock_change() {
        // Every Thursday at 09:00 in Berlin, from 1 January 2026 (08:00 UTC, winter time).
        let e = Event {
            rrule: "FREQ=WEEKLY".into(),
            end: "1767258000000".into(),
            zone: "Europe/Berlin".into(),
            exdate: "20260702T070000Z".into(),
            ..event("1767254400000")
        };
        let ics = ics(&[e]);
        assert!(ics.contains(
            "DTSTART;TZID=Europe/Berlin:20260101T090000\r\nDTEND;TZID=Europe/Berlin:20260101T100000\r\n"
        ));
        // The summer meeting left out is 09:00 local too, not 08:00.
        assert!(ics.contains("\r\nEXDATE;TZID=Europe/Berlin:20260702T090000\r\n"));
        assert!(ics.contains("BEGIN:VTIMEZONE\r\nTZID:Europe/Berlin\r\n"));
        assert!(ics.contains(
            "BEGIN:DAYLIGHT\r\nDTSTART:20260329T020000\r\nTZOFFSETFROM:+0100\r\nTZOFFSETTO:+0200\r\n"
        ));
        assert!(ics.find("END:VTIMEZONE") < ics.find("BEGIN:VEVENT"));
    }

    #[test]
    fn every_zone_named_in_the_file_is_described_once() {
        let weekly = |zone: &str, start: &str| Event {
            rrule: "FREQ=WEEKLY".into(),
            zone: zone.into(),
            ..event(start)
        };
        let ics = ics(&[
            weekly("Europe/Berlin", "1767254400000"),
            weekly("America/New_York", "1767254400000"),
            weekly("Europe/Berlin", "1735718400000"),
            // A single meeting and a zone this app does not know stay in UTC.
            Event {
                zone: "Asia/Tokyo".into(),
                ..event("1767254400000")
            },
            weekly("Not/AZone", "1767254400000"),
        ]);
        let named: std::collections::BTreeSet<&str> = ics
            .match_indices("TZID=")
            .map(|(at, _)| {
                let rest = &ics[at + 5..];
                &rest[..rest.find(':').unwrap()]
            })
            .collect();
        assert_eq!(
            named.into_iter().collect::<Vec<_>>(),
            ["America/New_York", "Europe/Berlin"]
        );
        for zone in ["America/New_York", "Europe/Berlin"] {
            assert_eq!(ics.matches(&format!("TZID:{zone}\r\n")).count(), 1);
        }
        assert!(!ics.contains("Asia/Tokyo"));
        // The Berlin rules reach back to the earlier series, which starts in 2025.
        assert!(ics.contains("DTSTART:20250330T020000"));
    }

    #[test]
    fn a_far_future_event_adds_no_clock_changes_past_20_years_from_today() {
        let weekly = |start: &str| Event {
            rrule: "FREQ=WEEKLY".into(),
            zone: "Europe/Berlin".into(),
            ..event(start)
        };
        let zone_block = |ics: String| ics[..ics.find("BEGIN:VEVENT").unwrap()].to_string();
        // A weekly meeting from 2026, then with another that starts on 1 January 9000.
        let near = zone_block(ics(&[weekly("1767254400000")]));
        let both = zone_block(ics(&[weekly("1767254400000"), weekly("221845392000000")]));
        assert!(near.contains("TZID:Europe/Berlin\r\n"));
        assert_eq!(both, near);
    }

    #[test]
    fn an_end_before_the_start_becomes_the_start() {
        let e = Event {
            end: "1767225000000".into(),
            ..event("1767225600000")
        };
        assert!(ics(&[e]).contains("DTSTART:20260101T000000Z\r\nDTEND:20260101T000000Z\r\n"));
    }

    #[test]
    fn a_date_outside_years_1_to_9999_skips_the_event() {
        let far = Event {
            all_day: true,
            ..event(&i64::MAX.to_string())
        };
        let late = event("253402300800000"); // 10000-01-01
        assert!(!ics(&[far, late]).contains("BEGIN:VEVENT"));
    }

    #[test]
    fn the_same_event_keeps_its_id_and_twins_get_their_own() {
        let id = |events: &[Event]| -> Vec<String> {
            ics(events)
                .lines()
                .filter_map(|l| l.strip_prefix("UID:").map(String::from))
                .collect()
        };
        let first = id(&[event("1767225600000")]);
        let again = id(&[
            Event {
                about: "now with notes".into(),
                ..event("1767225600000")
            },
            event("1767225600000"),
        ]);
        assert_eq!(again[0], first[0]);
        assert_ne!(again[1], again[0]);
    }

    /// [`unique`] by its rule alone: the first of `uid`, "2-uid", "3-uid"... not given yet.
    fn first_free(given: &HashSet<String>, uid: &str) -> String {
        (1..)
            .map(|n| match n {
                1 => uid.to_string(),
                n => format!("{n}-{uid}"),
            })
            .find(|id| !given.contains(id))
            .unwrap()
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1_000))]
        // Few ids, some of them another's with a number, so most events meet a taken one.
        #[test]
        fn every_event_gets_the_first_free_number_of_its_id(
            uids in proptest::collection::vec("([2-4]-){0,2}[ab]", 0..60),
        ) {
            let (mut seen, mut given) = (HashMap::new(), HashSet::new());
            for uid in uids {
                let id = unique(&mut seen, uid.clone());
                prop_assert_eq!(&id, &first_free(&given, &uid));
                prop_assert!(given.insert(id));
            }
        }
    }

    #[test]
    fn a_calendar_full_of_one_event_numbers_every_copy_in_order() {
        let copies = vec![event("1767225600000"); 20_000];
        let ics = ics(&copies);
        let mut ids = ics.lines().filter_map(|l| l.strip_prefix("UID:"));
        let first = ids.next().unwrap();
        let mut n = 1;
        for id in ids {
            n += 1;
            assert_eq!(id, format!("{n}-{first}"));
        }
        assert_eq!(n, copies.len());
    }

    #[test]
    fn control_characters_never_reach_the_file() {
        assert_eq!(ics_text("a\r\r\nb\u{7}c\td"), "a\\nbc\td");
        let e = Event {
            title: "x\rDTSTART:1".into(),
            rrule: "FREQ=DAILY\r\nX-EVIL:1".into(),
            ..event("1767225600000")
        };
        let ics = ics(&[e]);
        assert!(ics.contains("SUMMARY:xDTSTART:1\r\n"));
        assert!(ics.contains("RRULE:FREQ=DAILYX-EVIL:1\r\n"));
        assert!(!ics.contains('\u{7}'));
    }

    #[test]
    fn folds_long_lines_between_letters() {
        let long = fold(&"é".repeat(60));
        assert!(long.split("\r\n").all(|l| l.len() <= 75));
        assert_eq!(long.replace("\r\n ", ""), format!("{}\r\n", "é".repeat(60)));
        // A 4-byte letter that would cross byte 75 moves whole to the next line.
        let emoji = fold(&format!("{}😀", "a".repeat(73)));
        assert_eq!(emoji, format!("{}\r\n 😀\r\n", "a".repeat(73)));
        let exactly = "a".repeat(75);
        assert_eq!(fold(&exactly), format!("{exactly}\r\n"));
    }
}
