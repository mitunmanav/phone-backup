//! Calendar files (.ics) of any app.

use super::Gathered;
use super::vcard::unfolded;
use crate::export::{duration_ms, time, zone};
use chrono::{NaiveDate, NaiveDateTime, NaiveTime};
use serde_json::json;
use std::collections::HashMap;

const DAY_MS: i64 = 86_400_000;

/// A moment an event names.
#[derive(Clone, PartialEq)]
struct Moment {
    /// Phone time in ms; an all-day event's is UTC midnight.
    ms: i64,
    all_day: bool,
    /// The time zone it was written in, such as "Europe/Berlin".
    zone: String,
}

/// One event's properties: name, parameters in upper case, value.
type Event = Vec<(String, String, String)>;

/// Reads every event of `text` into `gathered`, one time each. Returns how many there were.
pub(super) fn read(text: &str, gathered: &mut Gathered) -> usize {
    let events = events(text);
    // Single times of a repeating event that were moved or cancelled: the series leaves them out,
    // and a moved one comes as an event of its own.
    let mut moved: HashMap<String, Vec<Moment>> = HashMap::new();
    for event in &events {
        if let (Some(uid), Some(at)) = (value(event, "UID"), moment(event, "RECURRENCE-ID")) {
            moved.entry(uid).or_default().push(at);
        }
    }
    for event in &events {
        add(event, &moved, gathered);
    }
    events.len()
}

/// The events of a calendar file, without what is inside them, such as reminders.
fn events(text: &str) -> Vec<Event> {
    let mut all = Vec::new();
    let mut event: Option<Event> = None;
    let mut inside: usize = 0;
    for line in unfolded(text) {
        let upper = line.trim().to_uppercase();
        match (&mut event, upper.as_str()) {
            (None, "BEGIN:VEVENT") => (event, inside) = (Some(Vec::new()), 0),
            (Some(_), "END:VEVENT") if inside == 0 => all.extend(event.take()),
            (Some(_), u) if u.starts_with("BEGIN:") => inside = inside.saturating_add(1),
            (Some(_), u) if u.starts_with("END:") => inside = inside.saturating_sub(1),
            (Some(event), _) if inside == 0 => {
                if let Some((head, value)) = split(&line) {
                    let (name, about) = head.split_once(';').unwrap_or((head, ""));
                    event.push((name.to_uppercase(), about.to_string(), value.to_string()));
                }
            }
            _ => {}
        }
    }
    all
}

/// A line at the colon that ends its name and parameters, not one inside quotation marks, as in
/// `DTSTART;TZID="GMT+01:00":2026...`.
fn split(line: &str) -> Option<(&str, &str)> {
    let mut quoted = false;
    let at = line.find(|c| {
        if c == '"' {
            quoted = !quoted;
        }
        c == ':' && !quoted
    })?;
    let (head, value) = line.split_at(at);
    Some((head, value.get(1..)?))
}

fn value(event: &Event, name: &str) -> Option<String> {
    event
        .iter()
        .find(|(n, ..)| n == name)
        .map(|(.., v)| v.trim().to_string())
}

/// Text with its `\n`, `\,` and the like as the characters they stand for.
fn text(event: &Event, name: &str) -> String {
    let raw = value(event, name).unwrap_or_default();
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some('n' | 'N') => out.push('\n'),
                Some(c) => out.push(c),
                None => {}
            },
            c => out.push(c),
        }
    }
    out
}

fn moment(event: &Event, name: &str) -> Option<Moment> {
    let (_, about, value) = event.iter().find(|(n, ..)| n == name)?;
    read_moment(about, value.trim())
}

/// A time as a calendar file writes it: "20260105" (a whole day), "20260105T090000Z" (UTC), or
/// "20260105T090000" in the zone `about` names, or else this computer's.
fn read_moment(about: &str, value: &str) -> Option<Moment> {
    let date = |s: &str| NaiveDate::parse_from_str(s, "%Y%m%d").ok();
    let Some((day, clock)) = value.split_once('T') else {
        let ms = date(value)?.and_time(NaiveTime::MIN).and_utc();
        return Some(Moment {
            ms: ms.timestamp_millis(),
            all_day: true,
            zone: "UTC".into(),
        });
    };
    let utc = clock.strip_suffix('Z');
    let clock = NaiveTime::parse_from_str(utc.unwrap_or(clock), "%H%M%S").ok()?;
    let local: NaiveDateTime = date(day)?.and_time(clock);
    let as_utc = local.and_utc().timestamp_millis();
    let timed = |ms: i64, zone: &str| {
        Some(Moment {
            ms,
            all_day: false,
            zone: zone.to_string(),
        })
    };
    if utc.is_some() {
        return timed(as_utc, "UTC");
    }
    let named = about
        .split(';')
        .find_map(|p| p.strip_prefix("TZID=").or_else(|| p.strip_prefix("tzid=")))
        .unwrap_or_default()
        .trim_matches('"');
    if matches!(named, "UTC" | "Etc/UTC" | "GMT") {
        return timed(as_utc, "UTC");
    }
    // Some apps put their own name before the zone's: "/example.org/Europe/Berlin".
    let mut tail = named.rsplitn(3, '/');
    let short = match (tail.next(), tail.next()) {
        (Some(city), Some(region)) => format!("{region}/{city}"),
        _ => named.to_string(),
    };
    if let Some(zone) = zone::named(named).or_else(|| zone::named(&short)) {
        return timed(zone::local_ms(zone, local)?, zone.name());
    }
    let seconds = as_utc.div_euclid(1000);
    let here = time::utc_of_local(seconds, time::pc_utc_offset_minutes_at).unwrap_or(seconds);
    timed(here.checked_mul(1000)?, "")
}

fn add(event: &Event, moved: &HashMap<String, Vec<Moment>>, gathered: &mut Gathered) {
    if value(event, "STATUS").is_some_and(|s| s.eq_ignore_ascii_case("CANCELLED")) {
        return;
    }
    let Some(start) = moment(event, "DTSTART") else {
        gathered.unread = gathered.unread.saturating_add(1);
        return;
    };
    let uid = value(event, "UID").unwrap_or_default();
    let one_of = value(event, "RECURRENCE-ID").unwrap_or_default();
    let title = text(event, "SUMMARY");
    if !gathered.first_time(&["event", &uid, &one_of, &start.ms.to_string(), &title]) {
        return;
    }
    let length = match (moment(event, "DTEND"), value(event, "DURATION")) {
        (Some(end), _) => end.ms.saturating_sub(start.ms).max(0),
        (None, Some(length)) => duration_ms(&length).unwrap_or(0),
        // A whole day by itself; a moment by itself.
        (None, None) if start.all_day => DAY_MS,
        (None, None) => 0,
    };
    let mut item = json!({
        "title": title,
        "dtstart": start.ms.to_string(),
        "allDay": if start.all_day { "1" } else { "0" },
        "eventLocation": text(event, "LOCATION"),
        "description": text(event, "DESCRIPTION"),
        "eventTimezone": start.zone,
    });
    let mut put = |key: &str, value: String| {
        if let Some(fields) = item.as_object_mut() {
            fields.insert(key.into(), value.into());
        }
    };
    // A phone keeps a repeating event's length, and any other's end.
    match value(event, "RRULE") {
        Some(rule) => {
            put("rrule", rule);
            put(
                "duration",
                match start.all_day {
                    true => format!("P{}D", (length / DAY_MS).max(1)),
                    false => format!("P{}S", length / 1000),
                },
            );
            let left_out = left_out(event, moved.get(&uid));
            if !left_out.is_empty() {
                put("exdate", left_out);
            }
        }
        None => put("dtend", start.ms.saturating_add(length).to_string()),
    }
    gathered.events.push(item);
}

/// The times a repeating event leaves out, in UTC, as a phone keeps them.
fn left_out(event: &Event, moved: Option<&Vec<Moment>>) -> String {
    let named = event
        .iter()
        .filter(|(n, ..)| n == "EXDATE")
        .flat_map(|(_, about, list)| {
            list.split(',')
                .filter_map(|v| read_moment(about, v.trim()))
                .collect::<Vec<_>>()
        });
    named
        .chain(moved.into_iter().flatten().cloned())
        .filter_map(|m| time::utc_stamp(m.ms))
        .collect::<Vec<_>>()
        .join(",")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn items(events: &str) -> Vec<Value> {
        let mut gathered = Gathered::default();
        read(
            &format!("BEGIN:VCALENDAR\r\n{events}END:VCALENDAR\r\n"),
            &mut gathered,
        );
        gathered.events
    }

    #[test]
    fn an_event_keeps_its_time_zone_place_and_words() {
        let all = items(
            "BEGIN:VEVENT\r\nUID:1\r\nSUMMARY:Lunch\\, late\r\nDTSTART;TZID=Europe/Berlin:20260105T130000\r\n\
             DTEND;TZID=Europe/Berlin:20260105T140000\r\nLOCATION:Caf\r\n é\r\nDESCRIPTION:a\\nb\r\n\
             BEGIN:VALARM\r\nDESCRIPTION:Reminder\r\nEND:VALARM\r\nEND:VEVENT\r\n",
        );
        assert_eq!(all.len(), 1);
        let e = &all[0];
        assert_eq!(e["title"], "Lunch, late");
        // 13:00 in Berlin in winter is 12:00 UTC.
        assert_eq!(e["dtstart"], "1767614400000");
        assert_eq!(e["dtend"], "1767618000000");
        assert_eq!(e["eventTimezone"], "Europe/Berlin");
        assert_eq!(e["eventLocation"], "Café");
        assert_eq!(e["description"], "a\nb");
    }

    #[test]
    fn a_birthday_is_a_whole_day_every_year() {
        let all = items(
            "BEGIN:VEVENT\r\nUID:2\r\nSUMMARY:Mum\r\nDTSTART;VALUE=DATE:20260105\r\nRRULE:FREQ=YEARLY\r\nEND:VEVENT\r\n",
        );
        let e = &all[0];
        assert_eq!((&e["allDay"], &e["duration"]), (&"1".into(), &"P1D".into()));
        assert_eq!(e["dtstart"], "1767571200000");
        assert!(e.get("dtend").is_none());
    }

    #[test]
    fn a_moved_meeting_is_on_its_new_day_only() {
        let all = items(
            "BEGIN:VEVENT\r\nUID:3\r\nSUMMARY:Team\r\nDTSTART:20260105T090000Z\r\nDTEND:20260105T100000Z\r\n\
             RRULE:FREQ=WEEKLY\r\nEXDATE:20260112T090000Z\r\nEND:VEVENT\r\n\
             BEGIN:VEVENT\r\nUID:3\r\nSUMMARY:Team\r\nRECURRENCE-ID:20260119T090000Z\r\nDTSTART:20260120T090000Z\r\nEND:VEVENT\r\n\
             BEGIN:VEVENT\r\nUID:3\r\nSTATUS:CANCELLED\r\nRECURRENCE-ID:20260126T090000Z\r\nDTSTART:20260126T090000Z\r\nEND:VEVENT\r\n",
        );
        assert_eq!(all.len(), 2);
        assert_eq!(all[0]["duration"], "P3600S");
        assert_eq!(
            all[0]["exdate"],
            "20260112T090000Z,20260119T090000Z,20260126T090000Z"
        );
    }

    #[test]
    fn the_zone_is_found_behind_an_apps_own_name() {
        let at = |zone: &str| read_moment(&format!("TZID={zone}"), "20260105T130000").unwrap();
        assert_eq!(at("/example.org/Europe/Berlin").zone, "Europe/Berlin");
        assert_eq!(at("\"Asia/Kolkata\"").zone, "Asia/Kolkata");
        assert_eq!(at("UTC").zone, "UTC");
        // One nobody knows is taken as this computer's own.
        assert_eq!(at("Mars/Olympus").zone, "");
        assert!(read_moment("", "20261399").is_none());
    }
}
