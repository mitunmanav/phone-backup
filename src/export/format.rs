//! The export files' formats: CSV for spreadsheets, HTML pages and plain text.

use super::text::{Message, Person, number_key};
use super::time::{when, when_ms};

pub(crate) fn csv_field(s: &str) -> String {
    // A leading ' stops spreadsheets running a phone's text as a formula; Excel hides it.
    // Spaces and line breaks before the formula do not stop a spreadsheet from running it.
    const FORMULA: [char; 8] = ['=', '+', '-', '@', '|', '%', '\t', '\r'];
    let s = &if s.starts_with(FORMULA) || s.starts_with('\n') || s.trim_start().starts_with(FORMULA)
    {
        format!("'{s}")
    } else {
        s.to_string()
    };
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

/// CSV with a byte order mark so Excel reads names in any language correctly.
/// A header and its rows, which have one field for each column of the header.
pub(crate) fn csv<const N: usize>(
    head: &[&str; N],
    rows: impl Iterator<Item = [String; N]>,
) -> String {
    let mut out = String::from("\u{feff}");
    out += &head.join(",");
    out += "\r\n";
    for row in rows {
        out += &row
            .iter()
            .map(|f| csv_field(f))
            .collect::<Vec<_>>()
            .join(",");
        out += "\r\n";
    }
    out
}

pub(crate) fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

/// A whole page that opens offline and prints cleanly. Its button opens the browser's Print,
/// which can save it as a PDF.
pub(crate) fn page(title: &str, body: &str) -> String {
    format!(
        r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<title>{title}</title>
<style>
body {{ font: 15px/1.45 "Segoe UI", system-ui, sans-serif; margin: 24px auto; max-width: 900px; padding: 0 16px; color: #1b1b1b; background: #fff; }}
h1 {{ font-size: 24px; }} h2 {{ font-size: 17px; margin: 28px 0 8px; }}
table {{ border-collapse: collapse; width: 100%; }}
th, td {{ text-align: left; vertical-align: top; padding: 6px 8px; border-bottom: 1px solid #ddd; overflow-wrap: anywhere; }}
th {{ background: #f3f3f3; }}
.msg {{ margin: 6px 0; padding: 8px 12px; border-radius: 8px; background: #f3f3f3; max-width: 75%; white-space: pre-wrap; overflow-wrap: anywhere; }}
.me {{ margin-left: auto; background: #dbeafe; }}
.when {{ display: block; font-size: 12px; color: #616161; }}
img {{ border-radius: 6px; }} .back {{ margin: 0 0 12px; }}
button {{ font: inherit; padding: 6px 14px; border: 1px solid #8a8a8a; border-radius: 6px; background: #fff; cursor: pointer; }}
input {{ font: inherit; width: 100%; box-sizing: border-box; padding: 8px 10px; margin-bottom: 8px; border: 1px solid #8a8a8a; border-radius: 6px; }}
@media print {{ input, button, .back {{ display: none; }} body {{ margin: 0; max-width: none; }} section, tr, .msg {{ break-inside: avoid; }} .msg {{ border: 1px solid #ccc; }} }}
</style></head><body>
<h1>{title}</h1>
<p><button type="button" onclick="window.print()">Print or save as PDF</button></p>
{body}
</body></html>
"#
    )
}

/// A header and its rows, which have one cell for each column of the header.
pub(crate) fn table<const N: usize>(
    head: &[&str; N],
    rows: impl Iterator<Item = [String; N]>,
) -> String {
    let mut out = String::from("<table><tr>");
    out += &head
        .iter()
        .map(|h| format!("<th>{}</th>", html_escape(h)))
        .collect::<String>();
    out += "</tr>\n";
    for row in rows {
        out += "<tr>";
        // dir="auto": Arabic or Hebrew text reads right to left, with its punctuation in place.
        out += &row
            .iter()
            .map(|f| format!("<td dir=\"auto\">{}</td>", html_escape(f)))
            .collect::<String>();
        out += "</tr>\n";
    }
    out + "</table>"
}

pub(crate) fn contact_rows(contacts: &[Person]) -> impl Iterator<Item = [String; 3]> {
    contacts.iter().map(|(name, fields)| {
        let all = |kind: &str| {
            fields
                .iter()
                .filter(|f| f.0 == kind)
                .map(|f| f.1.as_str())
                .collect::<Vec<_>>()
                .join("; ")
        };
        [name.clone(), all("TEL"), all("EMAIL")]
    })
}

pub(crate) const CONTACT_HEAD: [&str; 3] = ["Name", "Phone numbers", "Emails"];

pub(crate) fn contacts_csv(contacts: &[Person]) -> String {
    csv(&CONTACT_HEAD, contact_rows(contacts))
}

pub(crate) fn contacts_html(contacts: &[Person]) -> String {
    page("Contacts", &table(&CONTACT_HEAD, contact_rows(contacts)))
}

pub(crate) const CALL_HEAD: [&str; 5] = ["Date", "Number", "Name", "Type", "Duration"];

pub(crate) fn call_rows(calls: &[[String; 5]]) -> impl Iterator<Item = [String; 5]> {
    calls.iter().map(|[number, name, date, duration, kind]| {
        let kind = match kind.as_str() {
            "1" => "Incoming",
            "2" => "Outgoing",
            "3" => "Missed",
            "4" => "Voicemail",
            "5" => "Rejected",
            "6" => "Blocked",
            other => other,
        };
        let secs: u64 = duration.parse().unwrap_or(0);
        [
            when(date),
            number.clone(),
            name.clone(),
            kind.to_string(),
            format!("{}:{:02}", secs / 60, secs % 60),
        ]
    })
}

pub(crate) fn calls_csv(calls: &[[String; 5]]) -> String {
    csv(&CALL_HEAD, call_rows(calls))
}

pub(crate) fn calls_html(calls: &[[String; 5]]) -> String {
    page("Call history", &table(&CALL_HEAD, call_rows(calls)))
}

pub(crate) fn messages_csv<'a>(messages: impl IntoIterator<Item = &'a Message>) -> String {
    csv(
        &["Date", "Number", "Name", "Direction", "Text"],
        messages.into_iter().map(|(ms, number, name, me, text)| {
            [
                when_ms(*ms),
                number.clone(),
                name.clone(),
                if *me { "Sent" } else { "Received" }.into(),
                text.clone(),
            ]
        }),
    )
}

/// "Ann (+1 555)", or the number alone.
pub(crate) fn who(number: &str, name: &str) -> String {
    match name {
        "" => number.to_string(),
        _ => format!("{name} ({number})"),
    }
}

/// One section per conversation, with a search box that hides messages without the words.
pub(crate) fn messages_html<'a>(messages: impl IntoIterator<Item = &'a Message>) -> String {
    let mut body = String::from(
        r#"<input id="q" type="search" placeholder="Search messages" aria-label="Search messages">"#,
    );
    let mut last = None;
    for (ms, number, name, me, text) in messages {
        let key = Some(number_key(number));
        if last != key {
            if last.is_some() {
                body += "</section>\n";
            }
            body += &format!(
                "<section><h2 dir=\"auto\">{}</h2>\n",
                html_escape(&who(number, name))
            );
            last = key;
        }
        // dir="auto": Arabic or Hebrew text reads right to left, with its punctuation in place.
        body += &format!(
            "<div class=\"msg{}\"><span class=\"when\">{}</span><div dir=\"auto\">{}</div></div>\n",
            if *me { " me" } else { "" },
            html_escape(&when_ms(*ms)),
            html_escape(text)
        );
    }
    if last.is_some() {
        body += "</section>\n";
    }
    // Each message's text is lowercased once, at load; the list is searched once typing pauses.
    body += r#"<script>
var sections = Array.prototype.map.call(document.querySelectorAll("section"), function (s) {
  var name = s.querySelector("h2").textContent.toLowerCase();
  var msgs = Array.prototype.map.call(s.querySelectorAll(".msg"), function (m) {
    return { m: m, text: name + " " + m.textContent.toLowerCase() };
  });
  return { s: s, msgs: msgs };
});
var wait;
document.getElementById("q").addEventListener("input", function () {
  var box = this;
  clearTimeout(wait);
  wait = setTimeout(function () {
    var words = box.value.toLowerCase().split(/\s+/).filter(Boolean);
    sections.forEach(function (sec) {
      var any = false;
      sec.msgs.forEach(function (x) {
        var hit = words.every(function (w) { return x.text.indexOf(w) >= 0; });
        x.m.hidden = !hit;
        any = any || hit;
      });
      sec.s.hidden = !any;
    });
  }, 150);
});
</script>"#;
    page("Messages", &body)
}

pub(crate) fn messages_txt<'a>(messages: impl IntoIterator<Item = &'a Message>) -> String {
    let mut out = String::new();
    let mut last = None;
    for (ms, number, name, me, text) in messages {
        let key = Some(number_key(number));
        if last != key {
            out += &format!("\r\n== {} ==\r\n", who(number, name));
            last = key;
        }
        let from = if *me { "Me" } else { "Them" };
        // A message may already end its lines with \r\n; each becomes one line break.
        out += &format!(
            "{} {from}: {}\r\n",
            when_ms(*ms),
            text.replace("\r\n", "\n").replace('\n', "\r\n    ")
        );
    }
    out.trim_start().to_string()
}

#[cfg(test)]
mod tests {
    use super::super::text::{messages, number_key_sorted, people, rows};
    use super::*;
    use std::collections::BTreeMap;

    const NASTY: &str = "Hi, \"you\"\nline two 😀 <script>alert(1)</script> & done";

    #[test]
    fn escapes_csv_fields() {
        assert_eq!(
            csv(&["A", "B"], [["plain".into(), NASTY.into()]].into_iter()),
            "\u{feff}A,B\r\nplain,\"Hi, \"\"you\"\"\nline two 😀 <script>alert(1)</script> & done\"\r\n"
        );
        assert_eq!(csv_field("=1+1"), "'=1+1");
        assert_eq!(csv_field("+1 555"), "'+1 555");
        assert_eq!(csv_field("@a,b"), "\"'@a,b\"");
        assert_eq!(csv_field("a=b"), "a=b");
        // Older spreadsheets also start a command or a formula with these.
        assert_eq!(csv_field("|cmd"), "'|cmd");
        assert_eq!(csv_field("%x"), "'%x");
    }

    #[test]
    fn a_formula_after_a_leading_space_or_line_break_is_escaped_too() {
        assert_eq!(csv_field(" =1+1"), "' =1+1");
        assert_eq!(csv_field("\n=1+1"), "\"'\n=1+1\"");
        assert_eq!(csv_field("  +cmd"), "'  +cmd");
        assert_eq!(csv_field(" plain"), " plain");
    }

    #[test]
    fn no_field_starts_a_formula_unescaped_whatever_space_comes_first() {
        for space in ["", " ", "  ", "\t", "\r", "\n", " \r\n "] {
            for start in ["=", "+", "-", "@", "|", "%"] {
                let field = csv_field(&format!("{space}{start}A1"));
                let field = field.strip_prefix('"').unwrap_or(&field);
                assert!(field.starts_with('\''), "{field:?}");
            }
        }
    }

    #[test]
    fn escapes_html() {
        let names = BTreeMap::new();
        let text = format!("Row: 0 address=<b>, date=1700000000000, type=2, body={NASTY}");
        let html = messages_html(&messages(&text, &names));
        assert!(!html.contains("<script>alert"));
        assert!(!html.contains("<b>"));
        assert!(html.contains("&lt;script&gt;alert(1)&lt;/script&gt; &amp; done"));
        assert!(html.contains("😀"));
        assert!(html.contains("&quot;you&quot;"));
        // The page's own search script is the only one.
        assert_eq!(html.matches("<script>").count(), 1);
    }

    #[test]
    fn matches_names_and_groups_messages() {
        let contacts = people(
            "Row: 0 contact_id=1, mimetype=vnd.android.cursor.item/phone_v2, display_name=Ann, data1=+91 98765-43210",
        );
        let mut names = BTreeMap::new();
        names.insert(number_key(&contacts[0].1[0].1), contacts[0].0.clone());
        let text = "Row: 0 address=09876543210, date=2, type=1, body=b\n\
                    Row: 1 address=112, date=1, type=1, body=c\n\
                    Row: 2 address=+919876543210, date=1, type=2, body=a";
        let mut sorted = messages(text, &names);
        number_key_sorted(&mut sorted, |m| m);
        let txt = messages_txt(&sorted);
        assert_eq!(
            txt,
            format!(
                "== 112 ==\r\n{} Them: c\r\n\r\n== Ann (+919876543210) ==\r\n{} Me: a\r\n{} Them: b\r\n",
                when("1"),
                when("1"),
                when("2")
            )
        );
    }

    #[test]
    fn writes_calls_and_contacts() {
        let calls = rows(
            "Row: 0 number=+1 555, name=Lee, Ann, date=0, duration=75, type=3",
            &["number", "name", "date", "duration", "type"],
        );
        assert_eq!(
            calls_csv(&calls),
            format!(
                "\u{feff}Date,Number,Name,Type,Duration\r\n{},'+1 555,\"Lee, Ann\",Missed,1:15\r\n",
                when("0")
            )
        );
        let contacts = people(
            "Row: 0 contact_id=1, mimetype=vnd.android.cursor.item/phone_v2, display_name=<i>Ann</i>, data1=1\n\
             Row: 1 contact_id=1, mimetype=vnd.android.cursor.item/email_v2, display_name=<i>Ann</i>, data1=a@x.com",
        );
        assert!(contacts_html(&contacts).contains(
            "<td dir=\"auto\">&lt;i&gt;Ann&lt;/i&gt;</td><td dir=\"auto\">1</td><td dir=\"auto\">a@x.com</td>"
        ));
    }

    #[test]
    fn the_message_search_lowercases_each_message_once_and_waits_for_typing_to_pause() {
        let names = BTreeMap::new();
        let html = messages_html(&messages(
            "Row: 0 address=+1, date=1, type=1, body=Hi",
            &names,
        ));
        let script = html.split("<script>").nth(1).unwrap();
        let (at_load, on_typing) = script.split_once("addEventListener").unwrap();
        assert!(at_load.contains("toLowerCase"), "{script}");
        // Only the words typed are lowercased on each key.
        assert_eq!(on_typing.matches("toLowerCase").count(), 1, "{script}");
        assert!(on_typing.contains("clearTimeout"), "{script}");
        assert!(on_typing.contains("setTimeout"), "{script}");
    }

    #[test]
    fn message_text_reads_in_its_own_direction() {
        let names = BTreeMap::new();
        let html = messages_html(&messages(
            "Row: 0 address=+1, date=1, type=1, body=مرحبا!",
            &names,
        ));
        assert!(html.contains("<div dir=\"auto\">مرحبا!</div>"), "{html}");
    }

    #[test]
    fn a_line_break_stays_one_line_break_in_the_text_export() {
        let message = (
            1,
            "+1".to_string(),
            String::new(),
            true,
            "a\r\nb\nc".to_string(),
        );
        let txt = messages_txt(&[message]);
        assert!(txt.ends_with("Me: a\r\n    b\r\n    c\r\n"), "{txt:?}");
    }
}
