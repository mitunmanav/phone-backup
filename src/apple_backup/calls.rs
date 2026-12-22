//! The iPhone's call history (`CallHistory.storedata`, in encrypted backups only) as the rows of
//! `call_log.txt`.

use super::rows::{columns, or_null, rows};
use super::time::{unix_ms, whole_seconds};
use rusqlite::Connection;
use rusqlite::types::ValueRef;

pub(crate) const DOMAIN: &str = "HomeDomain";
pub(crate) const DATABASE: &str = "Library/CallHistoryDB/CallHistory.storedata";

/// Android's call types, which the Read page and exports read.
const INCOMING: &str = "1";
const OUTGOING: &str = "2";
const MISSED: &str = "3";

/// The calls in `db`, newest last, and how many: `call_log.txt` rows of number, name, date (ms),
/// length (seconds) and type.
pub(crate) fn read(db: &Connection) -> Result<(String, usize), String> {
    let cols = columns(db, "ZCALLRECORD");
    if cols.is_empty() {
        return Err("the call history has no calls table".into());
    }
    let sql = format!(
        "SELECT {}, {}, {}, {}, {}, {} FROM ZCALLRECORD ORDER BY {}",
        or_null(&cols, "ZADDRESS"),
        or_null(&cols, "ZNAME"),
        or_null(&cols, "ZDATE"),
        or_null(&cols, "ZDURATION"),
        or_null(&cols, "ZORIGINATED"),
        or_null(&cols, "ZANSWERED"),
        or_null(&cols, "ZDATE"),
    );
    let mut q = db.prepare(&sql).map_err(|e| e.to_string())?;
    // An address may be kept as text or as bytes.
    let text = |r: &rusqlite::Row, i: usize| match r.get_ref(i) {
        Ok(ValueRef::Text(t) | ValueRef::Blob(t)) => String::from_utf8_lossy(t).trim().to_string(),
        Ok(ValueRef::Integer(n)) => n.to_string(),
        _ => String::new(),
    };
    let items: Vec<Vec<String>> = q
        .query_map([], |r| {
            let date: Option<f64> = r.get(2).ok().flatten();
            let length: Option<f64> = r.get(3).ok().flatten();
            let out: i64 = r.get::<_, Option<i64>>(4).ok().flatten().unwrap_or(0);
            let answered: i64 = r.get::<_, Option<i64>>(5).ok().flatten().unwrap_or(0);
            let kind = match (out != 0, answered != 0) {
                (true, _) => OUTGOING,
                (false, true) => INCOMING,
                (false, false) => MISSED,
            };
            Ok(vec![
                text(r, 0),
                text(r, 1),
                date.and_then(unix_ms)
                    .map(|ms| ms.to_string())
                    .unwrap_or_default(),
                whole_seconds(length.unwrap_or(0.0)).to_string(),
                kind.to_string(),
            ])
        })
        .map_err(|e| e.to_string())?
        .flatten()
        .collect();
    Ok((
        rows(&["number", "name", "date", "duration", "type"], &items),
        items.len(),
    ))
}

#[cfg(test)]
pub(crate) mod make {
    pub(crate) const CALLS_SQL: &str = "
        CREATE TABLE ZCALLRECORD (Z_PK INTEGER PRIMARY KEY, ZADDRESS BLOB, ZNAME TEXT, ZDATE REAL,
            ZDURATION REAL, ZORIGINATED INTEGER, ZANSWERED INTEGER, ZCALLTYPE INTEGER);
        INSERT INTO ZCALLRECORD VALUES (1, CAST('+919876543210' AS BLOB), NULL, 788918400.0, 61.4, 0, 1, 1);
        INSERT INTO ZCALLRECORD VALUES (2, '+914412345678', 'Office', 788918500.0, 0, 0, 0, 1);
        INSERT INTO ZCALLRECORD VALUES (3, '+919876543210', NULL, 788918600.0, 5, 1, 0, 8);
    ";
}

#[cfg(test)]
mod tests {
    use super::make::CALLS_SQL;
    use super::*;

    #[test]
    fn calls_become_call_log_rows_the_read_page_reads() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(CALLS_SQL).unwrap();

        let (text, n) = read(&db).unwrap();
        let calls = crate::export::rows(&text, &["number", "name", "date", "duration", "type"]);

        assert_eq!(n, 3);
        assert_eq!(calls[0], ["+919876543210", "", "1767225600000", "61", "1"]);
        assert_eq!(calls[1][1], "Office");
        assert_eq!(calls[1][4], "3", "missed");
        assert_eq!(calls[2][4], "2", "outgoing");
    }

    #[test]
    fn a_database_without_calls_is_an_error() {
        let db = Connection::open_in_memory().unwrap();

        assert!(read(&db).is_err());
    }
}
