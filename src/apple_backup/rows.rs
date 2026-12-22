//! Writing what the iPhone holds in the forms an Android backup saves: `content query` rows
//! (with the helper's keys) for the Read page, exports and restore, and a vCard file.

use rusqlite::Connection;
use std::collections::HashSet;
use std::fmt::Write as _;

/// `items` as `content query` prints them: "Row: 0 key=value, key=value". An empty value is
/// written as NULL, as the phone writes it. Only the last value may run over several lines, as
/// the reader expects, so line breaks in the others become spaces.
pub(crate) fn rows(keys: &[&str], items: &[Vec<String>]) -> String {
    let mut out = String::new();
    for (n, item) in items.iter().enumerate() {
        let _ = write!(out, "Row: {n} ");
        for (i, key) in keys.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            let value = item.get(i).map(String::as_str).unwrap_or_default();
            let last = i.saturating_add(1) == keys.len();
            let value = if last {
                value.to_string()
            } else {
                value.replace(['\r', '\n'], " ")
            };
            if value.is_empty() {
                let _ = write!(out, "{key}=NULL");
            } else {
                let _ = write!(out, "{key}={value}");
            }
        }
        out.push('\n');
    }
    out
}

/// The columns `table` has in `db`, or none when it has no such table. Apple adds and drops
/// columns between iOS versions, so queries ask only for those there.
pub(crate) fn columns(db: &Connection, table: &str) -> HashSet<String> {
    let Ok(mut q) = db.prepare("SELECT name FROM pragma_table_info(?1)") else {
        return HashSet::new();
    };
    q.query_map([table], |r| r.get::<_, String>(0))
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default()
}

/// `column` for a SELECT when `table` has it, else NULL in its place.
pub(crate) fn or_null(cols: &HashSet<String>, column: &str) -> String {
    if cols.contains(column) {
        format!("\"{column}\"")
    } else {
        "NULL".into()
    }
}

/// `text` safe inside one vCard value: backslashes, commas, semicolons and line breaks escaped.
pub(crate) fn vcard_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            ',' => out.push_str("\\,"),
            ';' => out.push_str("\\;"),
            '\n' => out.push_str("\\n"),
            '\r' => {}
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_read_back_with_the_reader() {
        let text = rows(
            &["address", "date", "type", "body"],
            &[
                vec!["+911".into(), "5".into(), "1".into(), "two\nlines".into()],
                vec!["+912".into(), "6".into(), "2".into(), String::new()],
            ],
        );

        let read = crate::export::rows(&text, &["address", "date", "type", "body"]);

        assert_eq!(read[0], ["+911", "5", "1", "two\nlines"]);
        assert_eq!(read[1], ["+912", "6", "2", ""]);
    }

    #[test]
    fn line_breaks_before_the_last_value_become_spaces() {
        let text = rows(&["a", "b"], &[vec!["x\ny".into(), "z".into()]]);

        assert_eq!(text, "Row: 0 a=x y, b=z\n");
    }

    #[test]
    fn vcard_values_are_escaped() {
        assert_eq!(vcard_text("a,b;c\\d\ne"), "a\\,b\\;c\\\\d\\ne");
    }

    #[test]
    fn only_columns_that_exist_are_asked_for() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE t (a, b);").unwrap();
        let cols = columns(&db, "t");

        assert_eq!(or_null(&cols, "a"), "\"a\"");
        assert_eq!(or_null(&cols, "c"), "NULL");
        assert!(columns(&db, "none").is_empty());
    }
}
