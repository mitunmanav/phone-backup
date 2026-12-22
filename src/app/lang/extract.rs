//! Finds the words the app shows in its own source, for the test that keeps the files in
//! assets/lang complete: whatever stands in `tr(...)`, `tf!(...)` or `msg!(...)`.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

/// One piece of Rust source that matters here; spaces and comments are left out.
#[derive(Clone, Debug, PartialEq)]
enum Piece {
    Text(String),
    Word(String),
    Mark(char),
}

/// Text as Windows and as Linux show it.
type Both = (String, String);

/// Every sentence marked in `folder`, in the order it stands there, with the files it is in.
pub(super) fn marked_words(folder: &Path, macros: &str) -> Vec<(String, Vec<String>)> {
    let macros = system_words(macros);
    let mut order: Vec<String> = Vec::new();
    let mut files: HashMap<String, Vec<String>> = HashMap::new();
    for path in sources(folder) {
        let source = read(&path);
        let name = path.strip_prefix(folder).unwrap().to_string_lossy();
        let name = format!("src/app/{}", name.replace('\\', "/"));
        for (windows, linux) in marked(&pieces(without_tests(&source)), &macros) {
            for words in [windows, linux] {
                let at = files.entry(words.clone()).or_insert_with(|| {
                    order.push(words);
                    Vec::new()
                });
                if at.last() != Some(&name) {
                    at.push(name.clone());
                }
            }
        }
    }
    order
        .into_iter()
        .map(|words| {
            let at = files.remove(&words).unwrap_or_default();
            (words, at)
        })
        .collect()
}

/// Every text in the source of the library in `folder`, with `{}` for each hole whatever its
/// name, to check that a listed sentence is still said there.
pub(super) fn library_texts(folder: &Path) -> Vec<String> {
    let mut found = Vec::new();
    for path in sources(folder) {
        if path.starts_with(folder.join("app")) {
            continue;
        }
        let source = read(&path);
        let macros = HashMap::new();
        let all = pieces(without_tests(&source));
        for at in 0..all.len() {
            // `concat!` is read whole, and its parts are then passed over by no one's harm.
            if let Some(((windows, linux), _)) = value(&all, at, &macros) {
                found.extend([windows, linux].map(|s| plain_holes(&s)));
            }
        }
    }
    found
}

/// The file at `path`, with the line ends every system but Windows gives a checked out file.
pub(super) fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap().replace("\r\n", "\n")
}

/// The Rust files below `folder`, in order.
fn sources(folder: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut all: Vec<PathBuf> = std::fs::read_dir(folder)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    all.sort();
    for path in all {
        if path.is_dir() {
            found.extend(sources(&path));
        } else if path.extension().is_some_and(|e| e == "rs")
            && !path.ends_with("reader_tests.rs")
            && !path.ends_with("fixture.rs")
            && !path.ends_with("extract.rs")
        {
            found.push(path);
        }
    }
    found
}

/// The source up to its tests.
fn without_tests(source: &str) -> &str {
    source
        .find("#[cfg(test)]\nmod tests {")
        .map_or(source, |at| &source[..at])
}

fn pieces(source: &str) -> Vec<Piece> {
    let chars: Vec<char> = source.chars().collect();
    let mut found = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied().unwrap_or(' ');
        if c == '/' && next == '/' {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
        } else if c == '"' {
            let (text, end) = quoted(&chars, i + 1);
            found.push(Piece::Text(text));
            i = end;
        } else if c == 'r' && (next == '"' || next == '#') && !in_a_word(&chars, i) {
            let hashes = chars[i + 1..].iter().take_while(|c| **c == '#').count();
            let start = i + 1 + hashes;
            if chars.get(start) != Some(&'"') {
                i += 1;
                continue;
            }
            let close: Vec<char> = std::iter::once('"')
                .chain(std::iter::repeat_n('#', hashes))
                .collect();
            let len = chars[start + 1..]
                .windows(close.len())
                .position(|w| w == close)
                .unwrap();
            found.push(Piece::Text(
                chars[start + 1..start + 1 + len].iter().collect(),
            ));
            i = start + 1 + len + close.len();
        } else if c == '\'' && next == '\\' {
            i += 3;
            while chars[i - 1] != '\'' || chars[i - 2] == '\\' && chars[i - 3] != '\\' {
                i += 1;
            }
        } else if c == '\'' && chars.get(i + 2) == Some(&'\'') {
            i += 3;
        } else if c.is_alphabetic() || c == '_' {
            let end = (i..chars.len())
                .find(|&n| !chars[n].is_alphanumeric() && chars[n] != '_')
                .unwrap_or(chars.len());
            found.push(Piece::Word(chars[i..end].iter().collect()));
            i = end;
        } else {
            if !c.is_whitespace() {
                found.push(Piece::Mark(c));
            }
            i += 1;
        }
    }
    found
}

fn in_a_word(chars: &[char], i: usize) -> bool {
    i > 0 && (chars[i - 1].is_alphanumeric() || chars[i - 1] == '_')
}

/// The text of a plain string from `i`, and where the source goes on after it.
fn quoted(chars: &[char], mut i: usize) -> (String, usize) {
    let mut text = String::new();
    while chars[i] != '"' {
        if chars[i] != '\\' {
            text.push(chars[i]);
            i += 1;
            continue;
        }
        i += 2;
        match chars[i - 1] {
            'n' => text.push('\n'),
            't' => text.push('\t'),
            'r' => text.push('\r'),
            '0' => text.push('\0'),
            'x' => i += 2,
            'u' => {
                let end = i + chars[i..].iter().position(|c| *c == '}').unwrap();
                let code: String = chars[i + 1..end].iter().collect();
                text.extend(u32::from_str_radix(&code, 16).ok().and_then(char::from_u32));
                i = end + 1;
            }
            // A line that goes on in the next one, without the spaces before it.
            '\n' => i += chars[i..].iter().take_while(|c| c.is_whitespace()).count(),
            other => text.push(other),
        }
    }
    (text, i + 1)
}

/// The macros of src/words.rs that each name one part of the computer.
fn system_words(source: &str) -> HashMap<String, Both> {
    let all = pieces(source);
    let mut found = HashMap::new();
    for i in 0..all.len() {
        if all[i] == Piece::Word("macro_rules".into())
            && let Some(Piece::Word(name)) = all.get(i + 2)
            && let Some(at) = (i..(i + 20).min(all.len()))
                .find(|&n| all[n] == Piece::Word("by_system".into()) && n > i + 2)
            && let Some((both, _)) = value(&all, at, &HashMap::new())
        {
            found.insert(name.clone(), both);
        }
    }
    found
}

/// What `tr(`, `tf!(` and `msg!(` hold, where it is text and not a name for it.
fn marked(all: &[Piece], macros: &HashMap<String, Both>) -> Vec<Both> {
    let mut found = Vec::new();
    for i in 0..all.len() {
        let Piece::Word(word) = &all[i] else { continue };
        let start = match word.as_str() {
            "tr" if all.get(i + 1) == Some(&Piece::Mark('(')) => i + 2,
            "tf" | "msg" if all.get(i + 1) == Some(&Piece::Mark('!')) => i + 3,
            _ => continue,
        };
        if let Some((both, _)) = value(all, start, macros) {
            found.push(both);
        }
    }
    found
}

/// The text an expression at `i` makes, and where the source goes on after it: a string,
/// `concat!`, `by_system!`, or one of the `macros`.
fn value(all: &[Piece], i: usize, macros: &HashMap<String, Both>) -> Option<(Both, usize)> {
    match all.get(i)? {
        Piece::Text(text) => Some(((text.clone(), text.clone()), i + 1)),
        Piece::Mark(_) => None,
        Piece::Word(name) => {
            let open = [Piece::Mark('!'), Piece::Mark('(')];
            if all.get(i + 1..i + 3) != Some(&open) {
                // The path before a macro's name.
                let path = [Piece::Mark(':'), Piece::Mark(':')];
                return (all.get(i + 1..i + 3) == Some(&path))
                    .then(|| value(all, i + 3, macros))
                    .flatten();
            }
            let mut at = i + 3;
            let mut parts = Vec::new();
            while all.get(at)? != &Piece::Mark(')') {
                let (both, after) = value(all, at, macros)?;
                parts.push(both);
                at = after + usize::from(all.get(after) == Some(&Piece::Mark(',')));
            }
            let both = match (name.as_str(), parts.as_slice()) {
                ("concat", parts) => parts
                    .iter()
                    .fold(Both::default(), |to, part| (to.0 + &part.0, to.1 + &part.1)),
                ("by_system", [windows, linux]) => (windows.0.clone(), linux.1.clone()),
                (name, []) => macros.get(name)?.clone(),
                _ => return None,
            };
            Some((both, at + 1))
        }
    }
}

/// "{name} of {}" -> "{} of {}"
fn plain_holes(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some((before, hole)) = rest.split_once('{') {
        out += before;
        out += "{}";
        rest = hole.split_once('}').map_or("", |(_, after)| after);
    }
    out + rest
}

/// Writes a gettext file: every sentence of `words` with where it stands, and its translation
/// from `known`, or nothing where there is none yet.
pub(super) fn po(
    head: &str,
    words: &[(String, Vec<String>)],
    known: &BTreeMap<String, String>,
) -> String {
    let mut out = head.trim_end().to_string() + "\n";
    for (en, files) in words {
        let to = known.get(en).map_or("", String::as_str);
        out += &format!(
            "\n#: {}\nmsgid {}\nmsgstr {}\n",
            files.join(" "),
            quote(en),
            quote(to)
        );
    }
    out
}

fn quote(text: &str) -> String {
    let inside = text
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n");
    format!("\"{inside}\"")
}

#[test]
fn text_is_read_out_of_rust_source() {
    let source = r##"
        // tr("not this")
        ui.label(tr("Plain \"words\"")); let c = '"'; let q = '\'';
        tf!(concat!("{} on ", phone_backup::this_pc!(), "."), n);
        const A: &str = msg!(r#"raw "one""#);
        tr(phone_backup::by_system!("Follow Windows", "Follow the system")); tr(NAMED);
    "##;
    let macros =
        "macro_rules! this_pc { () => { $crate::by_system!(\"this PC\", \"this computer\") }; }";
    let same = |s: &str| (s.to_string(), s.to_string());

    assert_eq!(
        marked(&pieces(source), &system_words(macros)),
        [
            same("Plain \"words\""),
            ("{} on this PC.".into(), "{} on this computer.".into()),
            same("raw \"one\""),
            ("Follow Windows".into(), "Follow the system".into()),
        ]
    );
}
