//! The calendar as an ICS file that Google Calendar, Outlook and phones can import.

use super::time::utc;
use std::time::UNIX_EPOCH;

/// A calendar file Google Calendar, Outlook and phones can import.
pub(crate) fn ics(events: &[Vec<String>]) -> String {
    let mut out = String::from("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Phone Backup//EN\r\n");
    let stamp = utc(std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64));
    for (i, e) in events.iter().enumerate() {
        let [title, start, end, all_day, place, about, rrule] = &e[..] else {
            continue;
        };
        let Ok(start_ms) = start.parse::<i64>() else {
            continue;
        };
        // Repeating events have no end time on Android; a duration of zero is close enough.
        let end_ms = end.parse::<i64>().unwrap_or(start_ms);
        let all_day = all_day == "1";
        let end_ms = if all_day {
            end_ms.max(start_ms.saturating_add(86_400_000))
        } else {
            end_ms
        };
        let (from, to) = (utc(start_ms), utc(end_ms));
        // A time Windows cannot convert: skip the event rather than write a broken date.
        if from.is_empty() || to.is_empty() {
            continue;
        }
        let mut lines = vec![
            "BEGIN:VEVENT".to_string(),
            format!("UID:{start_ms}-{i}@phone-backup"),
            format!("DTSTAMP:{stamp}"),
        ];
        // All-day events are stored as UTC midnights.
        if all_day {
            lines.push(format!("DTSTART;VALUE=DATE:{}", &from[..8]));
            lines.push(format!("DTEND;VALUE=DATE:{}", &to[..8]));
        } else {
            lines.push(format!("DTSTART:{from}"));
            lines.push(format!("DTEND:{to}"));
        }
        lines.push(format!("SUMMARY:{}", ics_text(title)));
        if !place.is_empty() {
            lines.push(format!("LOCATION:{}", ics_text(place)));
        }
        if !about.is_empty() {
            lines.push(format!("DESCRIPTION:{}", ics_text(about)));
        }
        if !rrule.is_empty() {
            lines.push(format!("RRULE:{rrule}"));
        }
        lines.push("END:VEVENT".into());
        for line in lines {
            out += &fold(&line);
        }
    }
    out + "END:VCALENDAR\r\n"
}

pub(crate) fn ics_text(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace(';', "\\;")
        .replace(',', "\\,")
        .replace("\r\n", "\\n")
        .replace('\n', "\\n")
}

/// ICS lines longer than 75 bytes continue on the next line after a space, never mid-letter.
pub(crate) fn fold(line: &str) -> String {
    let mut out = String::new();
    let mut len = 0;
    for c in line.chars() {
        if len + c.len_utf8() > 75 {
            out += "\r\n ";
            len = 1;
        }
        out.push(c);
        len += c.len_utf8();
    }
    out + "\r\n"
}

#[cfg(test)]
mod tests {
    use super::super::text::rows;
    use super::*;

    #[test]
    fn writes_calendar() {
        let events = rows(
            "Row: 0 title=Dentist, Dr. Lee; room 2, dtstart=1767225600000, dtend=1767229200000, allDay=0, eventLocation=NULL, description=Bring 😀 card\nand form, rrule=NULL\n\
             Row: 1 title=Holiday, dtstart=1767225600000, dtend=NULL, allDay=1, eventLocation=Home, description=NULL, rrule=FREQ=YEARLY",
            &[
                "title",
                "dtstart",
                "dtend",
                "allDay",
                "eventLocation",
                "description",
                "rrule",
            ],
        );
        let ics = ics(&events);
        assert!(ics.contains("DTSTART:20260101T000000Z\r\nDTEND:20260101T010000Z\r\n"));
        assert!(ics.contains("SUMMARY:Dentist\\, Dr. Lee\\; room 2\r\n"));
        assert!(ics.contains("DESCRIPTION:Bring 😀 card\\nand form\r\n"));
        assert!(ics.contains("DTSTART;VALUE=DATE:20260101\r\nDTEND;VALUE=DATE:20260102\r\n"));
        assert!(ics.contains("RRULE:FREQ=YEARLY\r\n"));
        assert_eq!(ics.matches("BEGIN:VEVENT").count(), 2);
        // A time too far out to convert is skipped, not written with a broken date.
        let far = vec![
            "Far".into(),
            i64::MAX.to_string(),
            String::new(),
            "1".into(),
            String::new(),
            String::new(),
            String::new(),
        ];
        assert!(!super::ics(&[far]).contains("BEGIN:VEVENT"));
        let long = fold(&"é".repeat(60));
        assert!(long.split("\r\n").all(|l| l.len() <= 75));
        assert_eq!(long.replace("\r\n ", ""), format!("{}\r\n", "é".repeat(60)));
    }
}
