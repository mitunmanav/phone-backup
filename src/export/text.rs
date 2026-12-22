//! Reading the text the phone's `content query` gives: rows, contacts, calls and messages.

use std::collections::BTreeMap;

/// mms.txt as its three lists: messages (_id, date, msg_box, sub), parts (_id, mid, ct, cl,
/// text; _id is "" in backups from before it was saved) and addresses (msg_id, address, type).
pub(crate) type MmsTables = (Vec<[String; 4]>, Vec<[String; 5]>, Vec<[String; 3]>);

/// mms.txt cut where the parts list starts. A subject can hold a line "Parts:" too, so the cut
/// is at the first "Parts:" line that the parts list follows: its first row, the phone's "No
/// result found." or no parts at all.
fn parts_split(text: &str) -> Option<(&str, &str)> {
    const MARK: &str = "\nParts:\n";
    let starts_parts = |rest: &str| {
        let row = rest.strip_prefix("Row: 0 ").unwrap_or_default();
        row.starts_with("_id=")
            || row.starts_with("mid=")
            || rest.starts_with("No result found.")
            || rest.trim_start_matches('\n').starts_with("Addresses:\n")
    };
    let cuts = || {
        text.match_indices(MARK).filter_map(|(at, _)| {
            let (before, rest) = text.split_at_checked(at)?;
            Some((before, rest.strip_prefix(MARK)?))
        })
    };
    cuts()
        .find(|(_, rest)| starts_parts(rest))
        .or_else(|| cuts().next())
}

pub(crate) fn mms_tables(text: &str) -> Option<MmsTables> {
    // adb on Windows ends each line with \r\n.
    let text = text.replace("\r\n", "\n");
    let (list, rest) = parts_split(&text)?;
    let (parts, addresses) = rest.rsplit_once("\nAddresses:\n")?;
    let mut part_rows = rows(parts.trim_end(), &["_id", "mid", "ct", "cl", "text"]);
    if part_rows.is_empty() {
        part_rows = rows(parts.trim_end(), &["mid", "ct", "cl", "text"])
            .into_iter()
            .map(|[mid, ct, cl, text]| [String::new(), mid, ct, cl, text])
            .collect();
    }
    // One query for each message, each numbering its rows from 0.
    let address_rows: Vec<[String; 3]> = queries(addresses)
        .into_iter()
        .flat_map(|q| rows(q, &["msg_id", "address", "type"]))
        .collect();
    Some((
        rows(list.trim_end(), &["_id", "date", "msg_box", "sub"]),
        part_rows,
        address_rows,
    ))
}

/// `content query` output as one list of values per row, in `keys` order. "Row: 0 a=1, b=x, y"
/// with keys a, b gives ["1", "x, y"]. The last value may run over several lines. NULL is "".
/// Rows are numbered 0, 1, 2...: a message whose text has a line like "Row: 1 a=..." in it is
/// still one message, not a second, made-up one. The phone writes each row after the text of
/// the one before, so when two lines could start the same row, the later one does. Each row
/// holds exactly one value per key, so reading a column that is not there does not compile:
///
/// ```compile_fail
/// for [number, name, date] in phone_backup::export::rows("", &["number", "name"]) {}
/// ```
pub fn rows<const N: usize>(text: &str, keys: &[&str; N]) -> Vec<[String; N]> {
    records(text, keys)
        .into_iter()
        .filter_map(|row| row.try_into().ok())
        .collect()
}

/// [`rows`] for keys known only when the program runs, such as a data file's. Each row holds
/// one value per key, but nothing checks it at compile time, so only code that pairs each value
/// with its key uses this; code that reads a column by its place uses [`rows`].
pub(crate) fn records(text: &str, keys: &[&str]) -> Vec<Vec<String>> {
    let Some(first) = keys.first() else {
        return Vec::new();
    };
    let lines: Vec<&str> = text.lines().collect();
    // (line, row number) of each line that looks like the start of a row.
    let candidates: Vec<(usize, usize)> = lines
        .iter()
        .enumerate()
        .filter_map(|(i, line)| {
            let (n, rest) = line.strip_prefix("Row: ")?.split_once(' ')?;
            rest.strip_prefix(first)?.strip_prefix('=')?;
            let n = n
                .parse()
                .ok()
                .filter(|_| n.bytes().all(|b| b.is_ascii_digit()))?;
            Some((i, n))
        })
        .collect();
    // As many rows as numbers 0, 1, 2... follow each other, then each row's start is the last
    // line numbered for it before the next row's start.
    let mut count = 0;
    for &(_, n) in &candidates {
        if n == count {
            count = usize::saturating_add(count, 1);
        }
    }
    // A line counts as a row's start only when the row it starts holds every key: a line in a
    // message's text that merely looks like one does not.
    let record = |start: usize, end: usize| {
        let head = lines.get(start)?.split_once(' ')?.1.split_once(' ')?.1;
        let more = lines.get(start.saturating_add(1)..end).unwrap_or_default();
        let text = std::iter::once(head)
            .chain(more.iter().copied())
            .collect::<Vec<_>>()
            .join("\n");
        values(&text, keys)
    };
    // The lines numbered for each row, in order, so each step looks only at its own row's lines:
    // looking through every candidate for each row slowed a 100,000-message phone to minutes.
    let mut by_row: Vec<Vec<usize>> = vec![Vec::new(); count];
    for &(i, n) in &candidates {
        if let Some(lines_for) = by_row.get_mut(n) {
            lines_for.push(i);
        }
    }
    let mut starts = vec![0; count];
    let mut before = lines.len();
    for want in (0..count).rev() {
        let all = by_row.get(want).map_or(&[][..], Vec::as_slice);
        let (numbered, _) = all.split_at(all.partition_point(|&i| i < before));
        let Some(&last) = numbered.last() else {
            break;
        };
        let start = numbered
            .iter()
            .rev()
            .copied()
            .find(|&i| record(i, before).is_some())
            .unwrap_or(last);
        if let Some(at) = starts.get_mut(want) {
            *at = start;
        }
        before = start;
    }
    starts
        .iter()
        .enumerate()
        .filter_map(|(k, &start)| {
            let end = starts.get(k.saturating_add(1)).copied();
            record(start, end.unwrap_or(lines.len()))
        })
        .collect()
}

/// Keys whose values are never free text, so they are found from the record's end: text before
/// them (a calendar event's description, say) may hold ", rrule=" itself.
const FROM_END: [&str; 1] = ["rrule"];

/// One record, "a=1, b=x, y" without its "Row: n ", as its values in `keys` order. NULL is "".
fn values(record: &str, keys: &[&str]) -> Option<Vec<String>> {
    let (first, mut middle) = keys.split_first()?;
    let mut rest = record.strip_prefix(*first)?.strip_prefix('=')?;
    let mut tail = None;
    if let Some((last, before)) = middle.split_last()
        && FROM_END.contains(last)
    {
        let (r, t) = rest.rsplit_once(&format!(", {last}="))?;
        (rest, tail, middle) = (r, Some(t), before);
    }
    let mut values = Vec::new();
    for key in middle {
        let (value, next) = rest.split_once(&format!(", {key}="))?;
        values.push(value);
        rest = next;
    }
    values.push(rest);
    values.extend(tail);
    Some(
        values
            .into_iter()
            .map(|v| if v == "NULL" { "" } else { v }.to_string())
            .collect(),
    )
}

/// Output of several `content query` runs one after another, split into one text per run. Each
/// starts at its "Row: 0" line, or at "No result found." for a run that found nothing.
pub(crate) fn queries(text: &str) -> Vec<&str> {
    let mut starts: Vec<usize> = text
        .match_indices('\n')
        .map(|(i, _)| i.saturating_add(1))
        .filter(|&i| {
            let rest = text.get(i..).unwrap_or_default();
            rest.starts_with("Row: 0 ") || rest.starts_with("No result")
        })
        .collect();
    starts.insert(0, 0);
    starts.push(text.len());
    starts
        .windows(2)
        .filter_map(|w| match w {
            [from, to] => text.get(*from..*to),
            _ => None,
        })
        .collect()
}

/// A contact: (name, [("TEL" or "EMAIL", value)]), each value once.
pub type Person = (String, Vec<(&'static str, String)>);

/// Contacts from contacts.txt.
pub fn people(text: &str) -> Vec<Person> {
    let mut by_id: BTreeMap<u64, Person> = BTreeMap::new();
    for [id, mime, name, value] in rows(text, &["contact_id", "mimetype", "display_name", "data1"])
    {
        let kind = match mime.as_str() {
            "vnd.android.cursor.item/phone_v2" => "TEL",
            "vnd.android.cursor.item/email_v2" => "EMAIL",
            _ => continue,
        };
        let Ok(id) = id.parse() else { continue };
        if value.is_empty() {
            continue;
        }
        let entry = by_id
            .entry(id)
            .or_insert_with(|| (name.clone(), Vec::new()));
        let field = (kind, value.clone());
        if !entry.1.contains(&field) {
            entry.1.push(field);
        }
    }
    by_id.into_values().collect()
}

/// A phone number's last ten digits, so "+91 98765-43210" and "09876543210" match. Any other
/// sender, such as "VM-HDFCBK" or "BX-ABC123", is its own name in any letter case: each stays a
/// separate conversation.
pub(crate) fn number_key(number: &str) -> String {
    let phone = number
        .chars()
        .all(|c| c.is_ascii_digit() || "+-(). ".contains(c));
    let digits: Vec<char> = number.chars().filter(char::is_ascii_digit).collect();
    if !phone || digits.is_empty() {
        return number.to_lowercase();
    }
    digits
        .iter()
        .skip(digits.len().saturating_sub(10))
        .collect()
}

/// The person a picture message is filed under, of its people as (address, type) pairs: the
/// sender (type 137) of one received, the first recipient (type 151) of one the owner sent, else
/// the first person at all. A message to several people files under that one person, on the Read
/// page and when single conversations are chosen alike. "" when it lists nobody.
pub(crate) fn filed_under<'a>(received: bool, people: &[(&'a str, &'a str)]) -> &'a str {
    let want = if received { "137" } else { "151" };
    let real = || {
        people
            .iter()
            .filter(|(address, _)| !address.is_empty() && *address != "insert-address-token")
    };
    real()
        .find(|(_, kind)| kind.trim().starts_with(want))
        .or_else(|| real().next())
        .map_or("", |(address, _)| address)
}

/// Sorts by conversation, then oldest first; `message` gives an item's message, and each
/// conversation's key is worked out once.
pub(crate) fn number_key_sorted<T>(items: &mut [T], message: impl Fn(&T) -> &Message) {
    items.sort_by_cached_key(|item| {
        let m = message(item);
        (number_key(&m.1), m.0)
    });
}

/// Contact names by number: messages and calls show the name where the number matches one.
pub(crate) fn names(contacts: &[Person]) -> BTreeMap<String, String> {
    let mut names = BTreeMap::new();
    for (name, fields) in contacts {
        for (kind, value) in fields {
            if *kind == "TEL" && !name.is_empty() {
                names.entry(number_key(value)).or_insert(name.clone());
            }
        }
    }
    names
}

/// Calls from call_log.txt: number, name (from contacts if the phone gave none), date, duration, type.
pub(crate) fn calls(text: &str, names: &BTreeMap<String, String>) -> Vec<[String; 5]> {
    let mut calls = rows(text, &["number", "name", "date", "duration", "type"]);
    for [number, name, ..] in calls.iter_mut().filter(|[_, name, ..]| name.is_empty()) {
        *name = names.get(&number_key(number)).cloned().unwrap_or_default();
    }
    calls
}

pub(crate) const EVENT_KEYS: [&str; 7] = [
    "title",
    "dtstart",
    "dtend",
    "allDay",
    "eventLocation",
    "description",
    "rrule",
];

/// One text message: (phone time in ms, number, contact name, sent by the phone's owner, text).
pub(crate) type Message = (i64, String, String, bool, String);

/// Messages from sms.txt, in the file's order; see [`number_key_sorted`].
pub(crate) fn messages(text: &str, names: &BTreeMap<String, String>) -> Vec<Message> {
    rows(text, &["address", "date", "type", "body"])
        .into_iter()
        .map(|[address, date, kind, body]| {
            let name = names
                .get(&number_key(&address))
                .cloned()
                .unwrap_or_default();
            // type 1 is received; 2 sent, 3 draft, 4 outbox, 5 failed, 6 queued are all from the owner.
            (date.parse().unwrap_or(0), address, name, kind != "1", body)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SMS: [&str; 4] = ["address", "date", "type", "body"];

    #[test]
    fn reads_content_query_rows() {
        let text = "Row: 0 address=+1 555, date=1700000000000, type=1, body=Hi, date=soon\nsecond line\n\
                    Row: 1 address=NULL, date=1, type=2, body=x";
        assert_eq!(
            rows(text, &SMS),
            [
                ["+1 555", "1700000000000", "1", "Hi, date=soon\nsecond line"],
                ["", "1", "2", "x"],
            ]
        );
    }

    #[test]
    fn a_big_message_history_is_read_row_by_row() {
        // Each row's lines are found from its own number. Looking through every row for each one
        // made this take minutes, and the quick tests would never finish.
        let text: String = (0..100_000)
            .map(|n| format!("Row: {n} address=+1555{n}, date={n}, type=1, body=Hi {n}\n"))
            .collect();

        let read = rows(&text, &SMS);

        assert_eq!(read.len(), 100_000);
        assert_eq!(read[99_999], ["+155599999", "99999", "1", "Hi 99999"]);
    }

    #[test]
    fn no_result_gives_no_rows() {
        assert!(rows("No result found.", &["a"]).is_empty());
        assert!(rows("", &SMS).is_empty());
    }

    #[test]
    fn a_line_with_a_later_row_number_stays_in_the_message() {
        let sneaky = "Row: 0 address=+1, date=5, type=1, body=Hi\nRow: 7 address=+2, date=6, type=1, body=fake\n\
                      Row: 1 address=+3, date=7, type=2, body=ok";
        let found = rows(sneaky, &SMS);
        assert_eq!(found.len(), 2);
        assert_eq!(
            found[0][3],
            "Hi\nRow: 7 address=+2, date=6, type=1, body=fake"
        );
        assert_eq!(found[1][0], "+3");
    }

    #[test]
    fn a_line_with_the_next_row_number_stays_in_the_message() {
        let sneaky = "Row: 0 address=+1, date=5, type=1, body=Hi\nRow: 1 address=+2, date=6, type=1, body=fake\n\
                      Row: 1 address=+3, date=7, type=2, body=ok";
        let found = rows(sneaky, &SMS);
        assert_eq!(found.len(), 2);
        assert_eq!(
            found[0][3],
            "Hi\nRow: 1 address=+2, date=6, type=1, body=fake"
        );
        assert_eq!(found[1], ["+3", "7", "2", "ok"]);
    }

    #[test]
    fn a_line_in_the_last_message_that_looks_like_its_own_row_stays_in_it() {
        let text = "Row: 0 address=1, date=5, type=1, body=hi\n\
                    Row: 1 address=2, date=6, type=1, body=look\n\
                    Row: 1 address=evil";
        let r = rows(text, &["address", "date", "type", "body"]);
        assert_eq!(r.len(), 2);
        assert_eq!(r[0][3], "hi");
        assert_eq!(r[1][3], "look\nRow: 1 address=evil");
    }

    #[test]
    fn a_repeat_rule_is_read_from_the_end_of_its_event() {
        let text = "Row: 0 title=Club, dtstart=1, dtend=NULL, allDay=0, eventLocation=NULL, \
                    description=Notes, rrule=FREQ=DAILY in the old plan, rrule=NULL";
        let r = rows(text, &EVENT_KEYS);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0][5], "Notes, rrule=FREQ=DAILY in the old plan");
        assert_eq!(r[0][6], "");
    }

    #[test]
    fn row_numbers_must_be_plain_digits() {
        let text = "Row: 0 address=+1, date=5, type=1, body=Hi\nRow: +1 address=+2, date=6, type=1, body=no";
        assert_eq!(rows(text, &SMS).len(), 1);
    }

    #[test]
    fn senders_with_letters_stay_apart() {
        assert_ne!(number_key("BX-ABC123"), number_key("VM-XYZ123"));
        assert_eq!(number_key("VM-HDFCBK"), number_key("vm-hdfcbk"));
        assert_eq!(number_key("+91 98765-43210"), number_key("09876543210"));
        assert_eq!(number_key("(555) 010.0100"), "5550100100");
    }

    #[test]
    fn sorts_messages_by_conversation_then_time() {
        let message =
            |ms: i64, number: &str| (ms, number.to_string(), String::new(), false, String::new());
        let mut all = vec![
            message(3, "+1 555 010 0100"),
            message(1, "VM-BANK"),
            message(2, "5550100100"),
        ];
        number_key_sorted(&mut all, |m| m);
        let order: Vec<i64> = all.iter().map(|m| m.0).collect();
        assert_eq!(order, [2, 3, 1]);
    }

    #[test]
    fn reads_picture_message_lists() {
        let text = "Row: 0 _id=1, date=10, msg_box=1, sub=NULL\n\nParts:\n\
                    Row: 0 _id=8, mid=1, ct=text/plain, cl=NULL, text=Hi\n\nAddresses:\n\
                    Row: 0 msg_id=1, address=+1, type=137\n";
        let (list, parts, addresses) = mms_tables(text).unwrap();
        assert_eq!(list, [["1", "10", "1", ""]]);
        assert_eq!(parts, [["8", "1", "text/plain", "", "Hi"]]);
        assert_eq!(addresses, [["1", "+1", "137"]]);
    }

    #[test]
    fn a_subject_with_a_parts_line_does_not_cut_the_message_list() {
        let text = "Row: 0 _id=1, date=10, msg_box=1, sub=Trip\nParts:\nday one\n\
                    Row: 1 _id=2, date=20, msg_box=1, sub=NULL\n\nParts:\n\
                    Row: 0 _id=8, mid=1, ct=text/plain, cl=NULL, text=Hi\n\
                    Row: 1 _id=9, mid=2, ct=text/plain, cl=NULL, text=Yes\n\nAddresses:\n\
                    Row: 0 msg_id=1, address=+1, type=137\n";
        let (list, parts, _) = mms_tables(text).unwrap();
        assert_eq!(list.len(), 2, "{list:?}");
        assert_eq!(list[0][3], "Trip\nParts:\nday one");
        assert_eq!(list[1][0], "2");
        assert_eq!(parts.len(), 2);
    }

    #[test]
    fn a_phone_with_no_picture_messages_has_empty_lists() {
        let text = "No result found.\n\nParts:\nNo result found.\n\nAddresses:\nNo result found.\n";
        let (list, parts, addresses) = mms_tables(text).unwrap();
        assert!(list.is_empty() && parts.is_empty() && addresses.is_empty());
    }

    #[test]
    fn picture_messages_without_the_parts_list_are_not_read() {
        assert!(mms_tables("Row: 0 _id=1, date=10, msg_box=1, sub=NULL\n\nAddresses:\n").is_none());
    }
}
