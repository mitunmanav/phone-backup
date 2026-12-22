//! The calendars kept on the iPhone (`Calendar.sqlitedb`) as the rows of `calendar.txt`.

use super::rows::{columns, or_null, rows};
use super::time::unix_ms;
use crate::export::EVENT_KEYS;
use rusqlite::Connection;
use std::collections::BTreeMap;

pub(crate) const DOMAIN: &str = "HomeDomain";
pub(crate) const DATABASE: &str = "Library/Calendar/Calendar.sqlitedb";

/// `Recurrence.frequency` as an RRULE's FREQ.
fn frequency(n: i64) -> Option<&'static str> {
    Some(match n {
        1 => "DAILY",
        2 => "WEEKLY",
        3 => "MONTHLY",
        4 => "YEARLY",
        _ => return None,
    })
}

/// Each event's repeat rule, by event, written the way Android saves one.
fn repeats(db: &Connection) -> BTreeMap<i64, String> {
    let cols = columns(db, "Recurrence");
    if cols.is_empty() {
        return BTreeMap::new();
    }
    let sql = format!(
        "SELECT owner_id, {}, {}, {}, {} FROM Recurrence",
        or_null(&cols, "frequency"),
        or_null(&cols, "interval"),
        or_null(&cols, "count"),
        or_null(&cols, "end_date"),
    );
    let Ok(mut q) = db.prepare(&sql) else {
        return BTreeMap::new();
    };
    let found = q.query_map([], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, Option<i64>>(1).ok().flatten(),
            r.get::<_, Option<i64>>(2).ok().flatten(),
            r.get::<_, Option<i64>>(3).ok().flatten(),
            r.get::<_, Option<f64>>(4).ok().flatten(),
        ))
    });
    let mut out = BTreeMap::new();
    for (owner, freq, interval, count, end) in found.into_iter().flatten().flatten() {
        let Some(freq) = freq.and_then(frequency) else {
            continue;
        };
        let mut rule = format!("FREQ={freq}");
        if let Some(n) = interval.filter(|&n| n > 1) {
            rule.push_str(&format!(";INTERVAL={n}"));
        }
        if let Some(n) = count.filter(|&n| n > 0) {
            rule.push_str(&format!(";COUNT={n}"));
        } else if let Some(until) = end
            .and_then(unix_ms)
            .and_then(chrono::DateTime::from_timestamp_millis)
        {
            use chrono::{Datelike, Timelike};
            rule.push_str(&format!(
                ";UNTIL={:04}{:02}{:02}T{:02}{:02}{:02}Z",
                until.year(),
                until.month(),
                until.day(),
                until.hour(),
                until.minute(),
                until.second()
            ));
        }
        out.insert(owner, rule);
    }
    out
}

/// The events in `db` as `calendar.txt` rows (title, start, end, all day, place, notes, repeat
/// rule), and how many.
pub(crate) fn read(db: &Connection) -> Result<(String, usize), String> {
    let cols = columns(db, "CalendarItem");
    if cols.is_empty() {
        return Err("the calendar has no events table".into());
    }
    let places: BTreeMap<i64, String> = db
        .prepare("SELECT ROWID, title FROM Location")
        .and_then(|mut q| {
            q.query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                ))
            })
            .map(|rows| rows.flatten().collect())
        })
        .unwrap_or_default();
    let rules = repeats(db);
    // Older iOS kept reminders in the same table, as kind 3.
    let only_events = if cols.contains("entity_type") {
        " WHERE entity_type IS NULL OR entity_type = 2"
    } else {
        ""
    };
    let sql = format!(
        "SELECT ROWID, {}, {}, {}, {}, {}, {} FROM CalendarItem{only_events} ORDER BY {}",
        or_null(&cols, "summary"),
        or_null(&cols, "start_date"),
        or_null(&cols, "end_date"),
        or_null(&cols, "all_day"),
        or_null(&cols, "location_id"),
        or_null(&cols, "description"),
        or_null(&cols, "start_date"),
    );
    let mut q = db.prepare(&sql).map_err(|e| e.to_string())?;
    let ms = |v: Option<f64>| {
        v.and_then(unix_ms)
            .map(|t| t.to_string())
            .unwrap_or_default()
    };
    let items: Vec<Vec<String>> = q
        .query_map([], |r| {
            let id: i64 = r.get(0)?;
            let place = r
                .get::<_, Option<i64>>(5)
                .ok()
                .flatten()
                .and_then(|p| places.get(&p).cloned())
                .unwrap_or_default();
            Ok(vec![
                r.get::<_, Option<String>>(1)
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
                ms(r.get(2).ok().flatten()),
                ms(r.get(3).ok().flatten()),
                if r.get::<_, Option<i64>>(4).ok().flatten().unwrap_or(0) != 0 {
                    "1"
                } else {
                    "0"
                }
                .into(),
                place,
                r.get::<_, Option<String>>(6)
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
                rules.get(&id).cloned().unwrap_or_default(),
            ])
        })
        .map_err(|e| e.to_string())?
        .flatten()
        .collect();
    Ok((rows(&EVENT_KEYS, &items), items.len()))
}

#[cfg(test)]
pub(crate) mod make {
    pub(crate) const CALENDAR_SQL: &str = "
        CREATE TABLE CalendarItem (ROWID INTEGER PRIMARY KEY, summary TEXT, start_date REAL,
            end_date REAL, all_day INTEGER, location_id INTEGER, description TEXT, start_tz TEXT);
        CREATE TABLE Location (ROWID INTEGER PRIMARY KEY, title TEXT);
        CREATE TABLE Recurrence (ROWID INTEGER PRIMARY KEY, owner_id INTEGER, frequency INTEGER,
            interval INTEGER, count INTEGER, end_date REAL);
        INSERT INTO Location VALUES (1, 'Clinic');
        INSERT INTO CalendarItem VALUES (1, 'Dentist', 788918400, 788922000, 0, 1, 'Bring card
and form', 'Asia/Kolkata');
        INSERT INTO CalendarItem VALUES (2, 'Yoga', 788918400, 788922000, 0, NULL, NULL, NULL);
        INSERT INTO Recurrence VALUES (1, 2, 2, 2, 0, NULL);
    ";
}

#[cfg(test)]
mod tests {
    use super::make::CALENDAR_SQL;
    use super::*;

    #[test]
    fn events_become_calendar_rows() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(CALENDAR_SQL).unwrap();

        let (text, n) = read(&db).unwrap();
        let events = crate::export::rows(&text, &EVENT_KEYS);

        assert_eq!(n, 2);
        assert_eq!(
            events[0],
            [
                "Dentist",
                "1767225600000",
                "1767229200000",
                "0",
                "Clinic",
                "Bring card and form",
                ""
            ]
        );
        assert_eq!(events[1][6], "FREQ=WEEKLY;INTERVAL=2");
    }

    #[test]
    fn a_database_without_events_is_an_error() {
        let db = Connection::open_in_memory().unwrap();

        assert!(read(&db).is_err());
    }
}
