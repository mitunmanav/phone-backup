//! Contact tables (.csv) as Google Contacts, Outlook and this app's own export write them. Each
//! line is read as a contact card, so every detail is kept as one from a .vcf is.

use super::Gathered;
use super::vcard::{Line, add};

/// The rows of a table, each a list of fields. Fields may be quoted, with line breaks and doubled
/// quotes inside; they are split at what the first line uses: a comma, a semicolon or a tab.
fn table(text: &str) -> Vec<Vec<String>> {
    let head = text.lines().next().unwrap_or_default();
    let count = |c: char| head.matches(c).count();
    let split = [';', '\t']
        .into_iter()
        .fold(',', |best, c| if count(c) > count(best) { c } else { best });
    let mut rows = Vec::new();
    let (mut row, mut field, mut quoted) = (Vec::new(), String::new(), false);
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                chars.next();
                field.push('"');
            }
            '"' if quoted => quoted = false,
            '"' if field.is_empty() => quoted = true,
            c if quoted => field.push(c),
            c if c == split => row.push(std::mem::take(&mut field)),
            '\r' => {}
            '\n' => {
                row.push(std::mem::take(&mut field));
                rows.push(std::mem::take(&mut row));
            }
            c => field.push(c),
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    rows
}

/// What a column holds.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Holds {
    First,
    Middle,
    Last,
    Prefix,
    Suffix,
    Full,
    Company,
    Department,
    JobTitle,
    Birthday,
    /// A number, email, address or site whose type is said by its own column (Google).
    Typed(&'static str),
    /// The type of the column of the same number (Google).
    TypeOf(&'static str),
    /// A number or email with its type (Outlook), or several split by "; " (this app's export).
    One(&'static str, &'static str),
    /// A part of the address of this type (Outlook): its place in a card's ADR.
    Part(&'static str, usize),
    Text(&'static str),
}

/// What a column named `head` holds, with the number of the one it belongs to: "Phone 2 - Value"
/// is a number, the second.
fn holds(head: &str) -> Option<(Holds, usize)> {
    use Holds::{
        Birthday, Company, Department, First, Full, JobTitle, Last, Middle, One, Part, Prefix,
        Suffix, Text, TypeOf, Typed,
    };
    let head = head.trim().to_lowercase();
    let known = match head.as_str() {
        "first name" | "given name" => First,
        "middle name" | "additional name" => Middle,
        "last name" | "family name" => Last,
        "name prefix" | "title" => Prefix,
        "name suffix" | "suffix" => Suffix,
        "name" | "full name" | "display name" => Full,
        "company" | "organization name" | "organization 1 - name" => Company,
        "department" | "organization department" | "organization 1 - department" => Department,
        "job title" | "organization title" | "organization 1 - title" => JobTitle,
        "birthday" => Birthday,
        "anniversary" => Text("ANNIVERSARY"),
        "notes" | "note" => Text("NOTE"),
        "nickname" => Text("NICKNAME"),
        "labels" | "group membership" | "categories" => Text("CATEGORIES"),
        "web page" | "personal web page" => Text("URL"),
        "mobile phone" | "mobile" | "phone" | "phone number" | "phone numbers" => {
            One("TEL", "CELL")
        }
        "home phone" | "home phone 2" => One("TEL", "HOME"),
        "business phone" | "business phone 2" | "work phone" => One("TEL", "WORK"),
        "company main phone" | "primary phone" => One("TEL", "MAIN"),
        "pager" => One("TEL", "PAGER"),
        "business fax" => One("TEL", "WORK FAX"),
        "home fax" => One("TEL", "HOME FAX"),
        "other phone" | "car phone" | "other fax" => One("TEL", ""),
        "e-mail address" | "e-mail 2 address" | "e-mail 3 address" | "email" | "emails"
        | "email address" => One("EMAIL", ""),
        _ => {
            for (start, kind) in [("home ", "HOME"), ("business ", "WORK"), ("other ", "")] {
                let part = match head.strip_prefix(start) {
                    Some("street") => 2,
                    Some("city") => 3,
                    Some("state") => 4,
                    Some("postal code") => 5,
                    Some("country" | "country/region") => 6,
                    _ => continue,
                };
                return Some((Part(kind, part), 0));
            }
            let (thing, of) = head.split_once(" - ")?;
            let (thing, n) = thing.rsplit_once(' ')?;
            let n = n.parse().ok()?;
            let prop = match thing {
                "phone" => "TEL",
                "e-mail" | "email" => "EMAIL",
                "address" => "ADR",
                "website" => "URL",
                _ => return None,
            };
            return match (prop, of) {
                (_, "label" | "type") => Some((TypeOf(prop), n)),
                ("ADR", "formatted") | (_, "value") => Some((Typed(prop), n)),
                _ => None,
            };
        }
    };
    Some((known, 0))
}

/// Reads every line of the table `text` into `gathered`. Returns how many contacts there were, 0
/// for a table with no column that belongs to a contact.
pub(super) fn read(text: &str, gathered: &mut Gathered) -> usize {
    let mut rows = table(text).into_iter();
    let heads: Vec<Option<(Holds, usize)>> = rows
        .next()
        .unwrap_or_default()
        .iter()
        .map(|h| holds(h))
        .collect();
    let mut found: usize = 0;
    for row in rows {
        let card = card(&heads, &row);
        if !card.is_empty() {
            found = found.saturating_add(1);
            add(&card, gathered);
        }
    }
    found
}

/// A value as a card writes it.
fn escaped(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace(';', "\\;")
        .replace('\n', "\\n")
}

/// One line of the table as the lines of a card.
fn card(heads: &[Option<(Holds, usize)>], row: &[String]) -> Vec<Line> {
    // This app's own export puts a ' before what a spreadsheet would run as a formula.
    let plain = |v: &str| {
        let v = v.trim();
        match v.strip_prefix('\'') {
            Some(rest) if rest.starts_with(['+', '-', '=', '@', '|', '%']) => rest.to_string(),
            _ => v.to_string(),
        }
    };
    let cells: Vec<(Holds, usize, String)> = heads
        .iter()
        .zip(row)
        .filter_map(|(head, value)| {
            let (holds, n) = (*head)?;
            Some((holds, n, plain(value)))
        })
        .filter(|(.., value)| !value.is_empty())
        .collect();
    let one = |want: Holds| {
        let cell = cells.iter().find(|(h, ..)| *h == want);
        cell.map_or("", |(.., v)| v.as_str())
    };
    let mut lines = Vec::new();
    let names = [
        Holds::Last,
        Holds::First,
        Holds::Middle,
        Holds::Prefix,
        Holds::Suffix,
    ]
    .map(|h| escaped(one(h)));
    if names.iter().any(|n| !n.is_empty()) {
        lines.push(Line::made("N", "", names.join(";")));
    }
    if !one(Holds::Full).is_empty() {
        lines.push(Line::made("FN", "", escaped(one(Holds::Full))));
    }
    let work = [Holds::Company, Holds::Department].map(|h| escaped(one(h)));
    if work.iter().any(|n| !n.is_empty()) {
        lines.push(Line::made("ORG", "", work.join(";")));
    }
    if !one(Holds::JobTitle).is_empty() {
        lines.push(Line::made("TITLE", "", escaped(one(Holds::JobTitle))));
    }
    if !one(Holds::Birthday).is_empty() {
        lines.push(Line::made("BDAY", "", day(one(Holds::Birthday))));
    }
    for (holds, n, value) in &cells {
        match holds {
            Holds::Text("CATEGORIES") => {
                // "Family ::: * myContacts" (Google) or "Family;Work" (Outlook).
                let groups = value.split(":::").flat_map(|g| g.split(';'));
                let groups = groups.map(|g| g.trim().trim_start_matches("* ").replace(',', " "));
                let groups: Vec<String> = groups.filter(|g| !g.is_empty()).collect();
                lines.push(Line::made("CATEGORIES", "", escaped(&groups.join(","))));
            }
            Holds::Text("ANNIVERSARY") => lines.push(Line::made("ANNIVERSARY", "", day(value))),
            Holds::Text(prop) => lines.push(Line::made(prop, "", escaped(value))),
            Holds::One(prop, kind) => {
                for value in value.split("; ").map(str::trim).filter(|v| !v.is_empty()) {
                    lines.push(Line::made(prop, kind, escaped(value)));
                }
            }
            Holds::Typed(prop) => {
                let kind = cells
                    .iter()
                    .find(|(h, m, _)| *h == Holds::TypeOf(prop) && m == n);
                let kind = kind.map_or("", |(.., v)| v.trim_start_matches("* "));
                for value in value.split(":::").map(str::trim).filter(|v| !v.is_empty()) {
                    // A formatted address is one text: it goes in as the street.
                    let value = match *prop {
                        "ADR" => format!(";;{};;;;", escaped(value)),
                        _ => escaped(value),
                    };
                    lines.push(typed(prop, kind, value, lines.len()));
                }
            }
            _ => {}
        }
    }
    for kind in ["HOME", "WORK", ""] {
        let parts: Vec<String> = (0..7).map(|i| escaped(one(Holds::Part(kind, i)))).collect();
        if parts.iter().any(|p| !p.is_empty()) {
            lines.push(Line::made("ADR", kind, parts.join(";")));
        }
    }
    // Lines that say nothing of a person make no contact.
    if lines.iter().all(|l| l.is_named("CATEGORIES")) {
        lines.clear();
    }
    lines
}

/// A number, email, address or site with a type in words: one Android has, or the user's own.
fn typed(prop: &str, kind: &str, value: String, n: usize) -> Line {
    let known = match kind.to_lowercase().as_str() {
        "" | "other" => "",
        "home" => "HOME",
        "work" => "WORK",
        "mobile" | "cell" => "CELL",
        "main" => "MAIN",
        "pager" => "PAGER",
        "home fax" | "homefax" => "HOME FAX",
        "work fax" | "workfax" => "WORK FAX",
        _ => return Line::made(prop, "", value).called(kind, n),
    };
    Line::made(prop, known, value)
}

/// A date as a card writes it: "5/12/1990" (month first, as Outlook writes it) and "1990-05-12"
/// are both "1990-05-12". Outlook writes 0/0/00 for none.
fn day(text: &str) -> String {
    let parts: Vec<&str> = text.split('/').collect();
    let [month, day, year] = parts.as_slice() else {
        return escaped(text);
    };
    match (month.parse::<u8>(), day.parse::<u8>(), year.len()) {
        (Ok(0) | Err(_), ..) => String::new(),
        (Ok(month), Ok(day), 4) => format!("{year}-{month:02}-{day:02}"),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn contacts(text: &str) -> Vec<Value> {
        let mut gathered = Gathered::default();
        read(text, &mut gathered);
        gathered.contacts
    }

    /// Each detail as "kind type value", a user's own type by its name.
    fn details(text: &str) -> Vec<String> {
        contacts(text)
            .iter()
            .map(|r| {
                let s = |k: &str| r[k].as_str().unwrap_or_default();
                let kind = s("mimetype").trim_start_matches("vnd.android.cursor.item/");
                let of = if s("data2") == "0" {
                    s("data3")
                } else {
                    s("data2")
                };
                let value = format!("{}{}", s("data1"), s("group_title"));
                format!("{kind} {of} {value}")
            })
            .collect()
    }

    #[test]
    fn googles_table_keeps_types_groups_and_quoted_text() {
        let text = "\u{feff}First Name,Middle Name,Last Name,Organization Name,Birthday,Notes,Labels,E-mail 1 - Label,E-mail 1 - Value,Phone 1 - Label,Phone 1 - Value,Phone 2 - Label,Phone 2 - Value,Address 1 - Label,Address 1 - Formatted\r\n\
            Ann,,Lee,\"Acme, Inc.\",1990-05-12,\"one \"\"two\"\"\nthree\",Family ::: * myContacts,* Work,ann@x.com,Mobile,+1 555 0100 ::: +1 555 0101,Boat,123,Home,\"1 High St\nTown\"\r\n";
        let text = text.trim_start_matches('\u{feff}');

        assert_eq!(
            details(text),
            [
                "name Ann Ann Lee",
                "organization  Acme, Inc.",
                "contact_event 3 1990-05-12",
                "note  one \"two\"\nthree",
                "group_membership  Family",
                "email_v2 2 ann@x.com",
                "phone_v2 2 +1 555 0100",
                "phone_v2 2 +1 555 0101",
                "phone_v2 Boat 123",
                "postal-address_v2 1 1 High St\nTown",
            ]
        );
    }

    #[test]
    fn googles_older_table_and_outlooks_are_read_too() {
        let google = "Name,Given Name,Family Name,Group Membership,E-mail 1 - Type,E-mail 1 - Value,Phone 1 - Type,Phone 1 - Value\nBo Li,Bo,Li,* myContacts,* Home,bo@x.com,Work,77\n";
        assert_eq!(
            details(google),
            ["name Bo Bo Li", "email_v2 1 bo@x.com", "phone_v2 3 77"]
        );
        let outlook = "First Name;Last Name;E-mail Address;Mobile Phone;Business Fax;Job Title;Company;Home Street;Home City;Birthday\nCy;Fox;cy@x.com;88;99;Boss;Acme;2 Low St;Town;5/12/1990\nDi;;;;;;;;;0/0/00\n";
        assert_eq!(
            details(outlook),
            [
                "name Cy Cy Fox",
                "organization  Acme",
                "contact_event 3 1990-05-12",
                "email_v2 3 cy@x.com",
                "phone_v2 2 88",
                "phone_v2 4 99",
                "postal-address_v2 1 2 Low St\nTown",
                "name Di Di",
            ]
        );
    }

    #[test]
    fn this_apps_own_table_comes_back() {
        let text = "Name,Phone numbers,Emails\nAnn,\"'+1 555; 0177\",ann@x.com\n";
        assert_eq!(
            details(text),
            [
                "name  Ann",
                "phone_v2 2 +1 555",
                "phone_v2 2 0177",
                "email_v2 3 ann@x.com"
            ]
        );
    }

    #[test]
    fn a_table_of_something_else_has_no_contacts() {
        let mut gathered = Gathered::default();
        assert_eq!(read("Date,Amount\n2026-01-01,12\n", &mut gathered), 0);
        assert_eq!(read("", &mut gathered), 0);
        assert_eq!(read("Name\n\"never closed\nstill\n", &mut gathered), 1);
    }
}
