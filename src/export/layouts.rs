//! Contacts as the tables Google Contacts and Outlook import: their own column names, one line a
//! contact. A contact is the helper's item: {"name", "rows": [{"mimetype", "data1"…}]}.

use serde_json::Value;
use std::collections::BTreeMap;

/// What every kind of contact detail starts with on Android.
const MIME: &str = "vnd.android.cursor.item/";

/// One contact's details by kind.
struct Details<'a>(BTreeMap<&'a str, Vec<&'a Value>>);

impl<'a> Details<'a> {
    fn of(item: &'a Value) -> Self {
        let mut kinds: BTreeMap<&str, Vec<&Value>> = BTreeMap::new();
        for row in item["rows"].as_array().into_iter().flatten() {
            let kind = text(row, "mimetype");
            let kind = kind.strip_prefix(MIME).unwrap_or(kind);
            kinds.entry(kind).or_default().push(row);
        }
        Details(kinds)
    }

    fn all(&self, kind: &str) -> &[&'a Value] {
        self.0.get(kind).map_or(&[], Vec::as_slice)
    }

    /// The `key` of the first detail of `kind`.
    fn first(&self, kind: &str, key: &str) -> &'a str {
        self.all(kind).first().map_or("", |row| text(row, key))
    }

    /// The date of the event of this type: 3 is a birthday, 1 an anniversary.
    fn date(&self, kind: &str) -> &'a str {
        let mut events = self.all("contact_event").iter();
        events
            .find(|e| text(e, "data2") == kind)
            .map_or("", |e| text(e, "data1"))
    }

    /// The first and last name; all of it as the first name when the phone does not split it.
    fn names(&self, item: &'a Value) -> (&'a str, &'a str) {
        let (first, last) = (self.first("name", "data2"), self.first("name", "data3"));
        match (first, last) {
            ("", "") => match self.first("name", "data1") {
                "" => (text(item, "name"), ""),
                whole => (whole, ""),
            },
            both => both,
        }
    }
}

fn text<'a>(row: &'a Value, key: &str) -> &'a str {
    row[key].as_str().unwrap_or("").trim()
}

/// A field as both read it. A leading "+" stays, or a phone number would not import; a value a
/// spreadsheet would run as a formula gets a ' before it.
fn field(value: &str) -> String {
    let number = value
        .chars()
        .all(|c| c.is_ascii_digit() || "+-() .,;*#/".contains(c));
    let formula =
        value.starts_with(['=', '@', '\t', '\r']) || value.starts_with(['+', '-']) && !number;
    let value = match formula {
        true => format!("'{value}"),
        false => value.to_string(),
    };
    match value.contains([',', '"', '\n', '\r']) {
        true => format!("\"{}\"", value.replace('"', "\"\"")),
        false => value,
    }
}

fn line(fields: impl Iterator<Item = String>) -> String {
    let fields: Vec<String> = fields.map(|f| field(&f)).collect();
    format!("{}\r\n", fields.join(","))
}

/// Android's types of a number, an email and an address, as Google names them.
fn google_type(kind: &str, row: &Value) -> String {
    let named = match (kind, text(row, "data2")) {
        (_, "0") => text(row, "data3"),
        ("phone_v2", "1") | ("email_v2" | "postal-address_v2", "1") => "Home",
        ("phone_v2", "2") | ("email_v2", "4") => "Mobile",
        ("phone_v2", "3") | ("email_v2" | "postal-address_v2", "2") => "Work",
        ("phone_v2", "4") => "Work Fax",
        ("phone_v2", "5") => "Home Fax",
        ("phone_v2", "6") => "Pager",
        ("phone_v2", "12") => "Main",
        _ => "Other",
    };
    named.to_string()
}

/// The columns Google has for each kind of detail a contact can have several of.
const GOOGLE_SETS: [(&str, &str, &str); 4] = [
    ("email_v2", "E-mail", "Value"),
    ("phone_v2", "Phone", "Value"),
    ("postal-address_v2", "Address", "Formatted"),
    ("website", "Website", "Value"),
];

/// Contacts as Google Contacts writes and imports them.
pub(crate) fn google(items: &[Value]) -> String {
    let people: Vec<(&Value, Details)> = items.iter().map(|i| (i, Details::of(i))).collect();
    // As many columns of a kind as the contact with the most of them needs.
    let most = |kind: &str| people.iter().map(|(_, d)| d.all(kind).len()).max();
    let sets = GOOGLE_SETS.map(|(kind, head, value)| (kind, head, value, most(kind).unwrap_or(0)));
    let heads = [
        "First Name",
        "Middle Name",
        "Last Name",
        "Name Prefix",
        "Name Suffix",
        "Nickname",
        "Organization Name",
        "Organization Title",
        "Organization Department",
        "Birthday",
        "Notes",
        "Labels",
    ];
    let mut out = line(
        heads
            .iter()
            .map(|h| h.to_string())
            .chain(sets.iter().flat_map(|(_, head, value, n)| {
                (1..=*n).flat_map(move |i| {
                    [
                        format!("{head} {i} - Label"),
                        format!("{head} {i} - {value}"),
                    ]
                })
            })),
    );
    for (item, d) in &people {
        let (first, last) = d.names(item);
        let mut labels: Vec<&str> = vec!["* myContacts"];
        labels.extend(
            d.all("group_membership")
                .iter()
                .map(|g| text(g, "group_title"))
                .filter(|g| !g.is_empty()),
        );
        let labels = labels.join(" ::: ");
        let fixed = [
            first,
            d.first("name", "data5"),
            last,
            d.first("name", "data4"),
            d.first("name", "data6"),
            d.first("nickname", "data1"),
            d.first("organization", "data1"),
            d.first("organization", "data4"),
            d.first("organization", "data5"),
            d.date("3"),
            d.first("note", "data1"),
            &labels,
        ]
        .map(str::to_string);
        let several = sets.iter().flat_map(|(kind, _, _, n)| {
            let rows = d.all(kind);
            (0..*n).flat_map(move |i| match rows.get(i) {
                Some(row) => [google_type(kind, row), text(row, "data1").to_string()],
                None => [String::new(), String::new()],
            })
        });
        out += &line(fixed.into_iter().chain(several));
    }
    out
}

/// Contacts as Outlook writes and imports them, with a byte order mark so it reads names in any
/// language correctly. It has a fixed number of columns for each type: what does not fit in one is
/// added to the notes, so nothing is lost without a word.
pub(crate) fn outlook(items: &[Value]) -> String {
    const HEADS: [&str; 38] = [
        "First Name",
        "Middle Name",
        "Last Name",
        "Title",
        "Suffix",
        "Nickname",
        "E-mail Address",
        "E-mail 2 Address",
        "E-mail 3 Address",
        "Home Phone",
        "Home Phone 2",
        "Business Phone",
        "Business Phone 2",
        "Mobile Phone",
        "Other Phone",
        "Pager",
        "Business Fax",
        "Home Fax",
        "Company Main Phone",
        "Job Title",
        "Department",
        "Company",
        "Business Street",
        "Business City",
        "Business State",
        "Business Postal Code",
        "Business Country/Region",
        "Home Street",
        "Home City",
        "Home State",
        "Home Postal Code",
        "Home Country/Region",
        "Other Street",
        "Web Page",
        "Birthday",
        "Anniversary",
        "Notes",
        "Categories",
    ];
    let mut out = format!("\u{feff}{}", line(HEADS.iter().map(|h| h.to_string())));
    for item in items {
        let d = Details::of(item);
        let mut cells: BTreeMap<&str, String> = BTreeMap::new();
        let mut spare: Vec<String> = Vec::new();
        let (first, last) = d.names(item);
        for (head, value) in [
            ("First Name", first),
            ("Middle Name", d.first("name", "data5")),
            ("Last Name", last),
            ("Title", d.first("name", "data4")),
            ("Suffix", d.first("name", "data6")),
            ("Nickname", d.first("nickname", "data1")),
            ("Job Title", d.first("organization", "data4")),
            ("Department", d.first("organization", "data5")),
            ("Company", d.first("organization", "data1")),
            ("Web Page", d.first("website", "data1")),
        ] {
            cells.insert(head, value.to_string());
        }
        cells.insert("Birthday", outlook_date(d.date("3")));
        cells.insert("Anniversary", outlook_date(d.date("1")));
        let mut put = |heads: &[&'static str], value: &str| {
            if value.is_empty() {
                return;
            }
            match heads
                .iter()
                .find(|h| cells.get(*h).is_none_or(String::is_empty))
            {
                Some(head) => drop(cells.insert(head, value.to_string())),
                None => spare.push(value.to_string()),
            }
        };
        for row in d.all("email_v2") {
            put(
                &["E-mail Address", "E-mail 2 Address", "E-mail 3 Address"],
                text(row, "data1"),
            );
        }
        for row in d.all("phone_v2") {
            let heads: &[&str] = match text(row, "data2") {
                "1" => &["Home Phone", "Home Phone 2", "Other Phone"],
                "2" => &["Mobile Phone", "Other Phone"],
                "3" => &["Business Phone", "Business Phone 2", "Other Phone"],
                "4" => &["Business Fax", "Other Phone"],
                "5" => &["Home Fax", "Other Phone"],
                "6" => &["Pager", "Other Phone"],
                "12" => &["Company Main Phone", "Other Phone"],
                _ => &["Other Phone"],
            };
            put(heads, text(row, "data1"));
        }
        for row in d.all("postal-address_v2") {
            let heads = match text(row, "data2") {
                "1" => [
                    "Home Street",
                    "Home City",
                    "Home State",
                    "Home Postal Code",
                    "Home Country/Region",
                ],
                "2" => [
                    "Business Street",
                    "Business City",
                    "Business State",
                    "Business Postal Code",
                    "Business Country/Region",
                ],
                _ => ["Other Street"; 5],
            };
            let parts = ["data4", "data7", "data8", "data9", "data10"].map(|k| text(row, k));
            let whole = parts.iter().skip(1).all(|p| p.is_empty()) || heads[1] == heads[0];
            match whole {
                true => put(&heads[..1], text(row, "data1")),
                false => {
                    for (head, part) in heads.iter().zip(parts) {
                        put(&[head], part);
                    }
                }
            }
        }
        let mut notes: Vec<String> = d
            .all("note")
            .iter()
            .map(|n| text(n, "data1").to_string())
            .collect();
        notes.extend(spare);
        cells.insert("Notes", notes.join("\n"));
        let groups: Vec<&str> = d
            .all("group_membership")
            .iter()
            .map(|g| text(g, "group_title"))
            .filter(|g| !g.is_empty())
            .collect();
        cells.insert("Categories", groups.join(";"));
        out += &line(HEADS.iter().map(|h| cells.remove(h).unwrap_or_default()));
    }
    out
}

/// "1990-05-12" as Outlook reads a date in every country's version: it stays as it is. One without
/// a year has no place there.
fn outlook_date(day: &str) -> String {
    match day.starts_with("--") {
        true => String::new(),
        false => day.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn row(kind: &str, fields: &[(&str, &str)]) -> Value {
        let mut row = json!({"mimetype": format!("{MIME}{kind}")});
        for (key, value) in fields {
            row[*key] = (*value).into();
        }
        row
    }

    fn ann() -> Value {
        json!({"name": "Ann Lee", "rows": [
            row("name", &[("data1", "Ann Lee"), ("data2", "Ann"), ("data3", "Lee")]),
            row("phone_v2", &[("data1", "+1 555 0100"), ("data2", "2")]),
            row("phone_v2", &[("data1", "88"), ("data2", "2")]),
            row("phone_v2", &[("data1", "99"), ("data2", "0"), ("data3", "Boat")]),
            row("email_v2", &[("data1", "ann@x.com"), ("data2", "2")]),
            row("organization", &[("data1", "Acme, Inc.")]),
            row("contact_event", &[("data1", "1990-05-12"), ("data2", "3")]),
            row("note", &[("data1", "=1+1")]),
            row("group_membership", &[("group_title", "Family")]),
            row("postal-address_v2", &[("data1", "1 High St\nTown"), ("data2", "1"), ("data4", "1 High St"), ("data7", "Town")]),
        ]})
    }

    /// Each table read back by this app's own import: the details that came through.
    fn read_back(table: &str) -> Vec<String> {
        let dir = tempfile::tempdir().unwrap();
        let at = dir.path().join("a.csv");
        std::fs::write(&at, table).unwrap();
        let (rows, none) = crate::import::contacts_in(&[at]);
        assert!(none.is_empty());
        rows.iter()
            .map(|r| {
                let kind = text(r, "mimetype").trim_start_matches(MIME);
                format!(
                    "{kind} {} {}{}",
                    text(r, "data2"),
                    text(r, "data1"),
                    text(r, "group_title")
                )
            })
            .collect()
    }

    #[test]
    fn googles_table_has_a_column_for_every_detail() {
        let table = google(&[ann(), json!({"name": "Bo", "rows": []})]);
        let mut lines = table.lines();
        let head = lines.next().unwrap();
        assert!(head.starts_with("First Name,Middle Name,Last Name,"));
        assert!(head.contains("Phone 3 - Label,Phone 3 - Value") && !head.contains("Phone 4"));
        assert!(table.contains(",Mobile,+1 555 0100,Mobile,88,Boat,99,"));
        assert!(table.contains("\"Acme, Inc.\"") && table.contains(",'=1+1,"));
        let width = head.split(',').count();
        assert_eq!(table.lines().last().unwrap().split(',').count(), width);

        let back = read_back(&table);
        for detail in [
            "name Ann Ann Lee",
            "phone_v2 2 +1 555 0100",
            "phone_v2 0 99",
            "group_membership  Family",
            "contact_event 3 1990-05-12",
            "note  =1+1",
        ] {
            assert!(back.iter().any(|b| b == detail), "{detail} in {back:?}");
        }
    }

    #[test]
    fn outlooks_table_keeps_what_has_no_column_in_the_notes() {
        let table = outlook(&[ann()]);
        assert!(table.starts_with("\u{feff}First Name,"));

        let back = read_back(&table);

        for detail in [
            "phone_v2 2 +1 555 0100",
            "phone_v2 7 88",
            "email_v2 3 ann@x.com",
            "organization  Acme, Inc.",
            "postal-address_v2 1 1 High St\nTown",
            "note  =1+1\n99",
        ] {
            assert!(back.iter().any(|b| b == detail), "{detail} in {back:?}");
        }
    }
}
