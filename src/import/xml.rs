//! Reads the tags of an XML file one at a time, so a file of any size takes the memory of its
//! largest tag only. Just what message backups need: tags and their attributes, no text between.

use std::io::{self, BufRead};

/// The most bytes one tag may take. A picture message's file is written inside its tag.
const MOST: usize = 256 << 20;

/// One tag: `<name a="1">`, `<name/>` or `</name>`.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Tag {
    pub name: String,
    /// `</name>`.
    pub closes: bool,
    attributes: Vec<(String, String)>,
}

impl Tag {
    /// The value of `name`; None when the tag does not have it, or it is the word "null", which
    /// message backups write for nothing.
    pub fn get(&self, name: &str) -> Option<&str> {
        self.raw(name).filter(|v| *v != "null" && !v.is_empty())
    }

    /// [`Tag::get`], with "null" as the word it is: a message may say just that.
    pub fn raw(&self, name: &str) -> Option<&str> {
        let found = self.attributes.iter().find(|(n, _)| n == name)?;
        Some(&found.1)
    }

    /// Takes the value of `name` out, for one too big to copy.
    pub fn take(&mut self, name: &str) -> Option<String> {
        let found = self.attributes.iter_mut().find(|(n, _)| n == name)?;
        Some(std::mem::take(&mut found.1)).filter(|v| v != "null")
    }
}

/// The tags of `from`, in order.
pub(super) struct Tags<R> {
    from: R,
}

impl<R: BufRead> Tags<R> {
    pub fn new(from: R) -> Self {
        Tags { from }
    }

    /// The next tag, or None at the end of the file. A tag cut off by the end is an error: the
    /// file is not whole.
    pub fn next(&mut self) -> io::Result<Option<Tag>> {
        loop {
            let mut skipped = Vec::new();
            let n = (&mut self.from).take_until(b'<', &mut skipped, false)?;
            if n == 0 || skipped.last() != Some(&b'<') {
                return Ok(None);
            }
            let mut tag = Vec::new();
            self.from.take_until(b'>', &mut tag, true)?;
            if tag.last() != Some(&b'>') {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "the file ends in the middle",
                ));
            }
            tag.pop();
            if tag.starts_with(b"!--") {
                // A comment ends at "-->" only, whatever it holds.
                while !tag.ends_with(b"--") || tag.len() < 5 {
                    tag.push(b'>');
                    if self.from.take_until(b'>', &mut tag, false)? == 0 {
                        return Ok(None);
                    }
                    tag.pop();
                }
                continue;
            }
            if tag.starts_with(b"!") || tag.starts_with(b"?") {
                continue;
            }
            return Ok(Some(parse(&String::from_utf8_lossy(&tag))));
        }
    }
}

trait TakeUntil {
    /// Reads up to and with `end` into `into`; with `quotes`, not one between quotation marks.
    /// Returns how many bytes were read.
    fn take_until(self, end: u8, into: &mut Vec<u8>, quotes: bool) -> io::Result<usize>;
}

impl<R: BufRead> TakeUntil for &mut R {
    fn take_until(self, end: u8, into: &mut Vec<u8>, quotes: bool) -> io::Result<usize> {
        let mut quote: Option<u8> = None;
        let mut read: usize = 0;
        loop {
            let buffer = self.fill_buf()?;
            if buffer.is_empty() {
                return Ok(read);
            }
            let found = buffer.iter().position(|&b| match quote {
                Some(q) => {
                    if b == q {
                        quote = None;
                    }
                    false
                }
                None if quotes && (b == b'"' || b == b'\'') => {
                    quote = Some(b);
                    false
                }
                None => b == end,
            });
            let n = found.map_or(buffer.len(), |at| at.saturating_add(1));
            into.extend_from_slice(buffer.get(..n).unwrap_or_default());
            self.consume(n);
            read = read.saturating_add(n);
            if found.is_some() {
                return Ok(read);
            }
            if into.len() > MOST {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "one message in it is too large",
                ));
            }
        }
    }
}

/// `sms address="1" body="Hi"` as a tag.
fn parse(text: &str) -> Tag {
    let closes = text.starts_with('/');
    let text = text.trim_matches('/').trim();
    let end = text.find(char::is_whitespace).unwrap_or(text.len());
    let (name, mut rest) = text.split_at(end);
    let mut attributes = Vec::new();
    while let Some((key, after)) = rest.split_once('=') {
        let after = after.trim_start();
        let Some(quote) = after.chars().next().filter(|c| matches!(c, '"' | '\'')) else {
            break;
        };
        let inside = after.get(1..).unwrap_or_default();
        let Some((value, more)) = inside.split_once(quote) else {
            break;
        };
        attributes.push((key.trim().to_string(), unescaped(value)));
        rest = more;
    }
    Tag {
        name: name.to_string(),
        closes,
        attributes,
    }
}

/// Text with its `&amp;`, `&#10;` and the like as the characters they stand for. Message backups
/// write an emoji as the two halves Java keeps it in, `&#55357;&#56832;`, which no XML allows:
/// the halves are put together again.
fn unescaped(text: &str) -> String {
    if !text.contains('&') {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut half: Option<u16> = None;
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        let (before, from) = rest.split_at(at);
        if !before.is_empty() {
            half = None;
        }
        out.push_str(before);
        let Some((name, after)) = from
            .get(1..)
            .and_then(|f| f.split_once(';'))
            .filter(|(name, _)| name.len() <= 8 && !name.contains('&'))
        else {
            out.push('&');
            rest = from.get(1..).unwrap_or_default();
            continue;
        };
        rest = after;
        let number = name
            .strip_prefix('#')
            .and_then(|n| match n.strip_prefix(['x', 'X']) {
                Some(hex) => u32::from_str_radix(hex, 16).ok(),
                None => n.parse().ok(),
            });
        let c = match (name, number) {
            ("amp", _) => Some('&'),
            ("lt", _) => Some('<'),
            ("gt", _) => Some('>'),
            ("quot", _) => Some('"'),
            ("apos", _) => Some('\''),
            (_, Some(n)) => {
                let unit = u16::try_from(n).ok();
                match unit.filter(|u| (0xd800..=0xdfff).contains(u)) {
                    Some(unit) => {
                        let whole = half
                            .take()
                            .and_then(|first| char::decode_utf16([first, unit]).next()?.ok());
                        if whole.is_none() {
                            half = Some(unit);
                        }
                        whole
                    }
                    None => char::from_u32(n),
                }
            }
            _ => {
                out.push_str(&format!("&{name};"));
                None
            }
        };
        if let Some(c) = c {
            out.push(c);
            half = None;
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tags(text: &str) -> Vec<Tag> {
        let mut tags = Tags::new(io::BufReader::with_capacity(7, text.as_bytes()));
        std::iter::from_fn(|| tags.next().unwrap()).collect()
    }

    #[test]
    fn tags_come_with_their_attributes_whatever_is_between() {
        let all = tags(
            "\u{feff}<?xml version='1.0'?>\n<!-- made <by> an app -->\n<smses count=\"1\">\
             <sms body=\"a > b &amp; &quot;c&quot;&#10;d\" address='+1' subject=\"null\" /></smses>",
        );
        let names: Vec<&str> = all.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["smses", "sms", "smses"]);
        assert!(all[2].closes);
        assert_eq!(all[1].get("body"), Some("a > b & \"c\"\nd"));
        assert_eq!(all[1].get("address"), Some("+1"));
        assert_eq!(all[1].get("subject"), None, "null is nothing");
        assert_eq!(all[1].raw("subject"), Some("null"));
    }

    #[test]
    fn an_emoji_in_two_halves_is_one_character() {
        assert_eq!(unescaped("Hi &#55357;&#56832;!"), "Hi 😀!");
        assert_eq!(unescaped("&#x1F600;"), "😀");
        // Half of one alone is dropped, and what is no entity stays as it is.
        assert_eq!(unescaped("a&#55357;b"), "ab");
        assert_eq!(
            unescaped("Tom & Jerry; R&D &nope;"),
            "Tom & Jerry; R&D &nope;"
        );
    }

    #[test]
    fn a_file_cut_short_is_an_error() {
        let mut tags = Tags::new("<smses><sms body=\"Hi".as_bytes());
        assert!(tags.next().unwrap().is_some());
        assert!(tags.next().is_err());
    }
}
