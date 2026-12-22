//! The app's words in other languages. English is the source: the words stand in the code, inside
//! `tr`, `tf!` or `msg!`, and are the key a translation is found by. A language is one file in
//! assets/lang, in the gettext format that translation tools read. Words a file does not have
//! stay in English, so a new sentence never shows as an empty one.

#[cfg(test)]
mod extract;
#[cfg(test)]
mod library;

use phone_backup::words;
use std::collections::HashMap;
use std::fmt::Display;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

/// `format!` for words the app shows: each `{}` is filled after the sentence is translated.
macro_rules! tf {
    ($en:expr $(, $arg:expr)* $(,)?) => {{
        const _: () = assert!(
            $crate::lang::holes($en) == <[&str]>::len(&[$(stringify!($arg)),*]),
            "as many values as holes"
        );
        $crate::lang::fill($crate::lang::tr($en), &[$(&$arg as &dyn std::fmt::Display),*])
    }};
}

/// Marks words in a `const`, where nothing can be translated yet: `tr` is called where they are
/// shown.
macro_rules! msg {
    ($en:expr) => {
        $en
    };
}

/// One language the app can speak.
pub(crate) struct Lang {
    /// Its code, as systems name it: "es", "pt-BR".
    pub(crate) code: &'static str,
    /// Its own name for itself.
    pub(crate) name: &'static str,
    /// Its file; empty for English.
    file: &'static str,
    /// What stands between thousands, and before tenths.
    marks: [&'static str; 2],
    /// The smallest size its letters stay clear at, on a screen at 100%.
    smallest: f32,
}

/// English first; the others in the order Settings lists them.
pub(crate) const LANGS: [Lang; 7] = [
    Lang {
        code: "en",
        name: "English",
        file: "",
        marks: [",", "."],
        smallest: 0.0,
    },
    Lang {
        code: "es",
        name: "Español",
        file: include_str!("../../assets/lang/es.po"),
        marks: [".", ","],
        smallest: 0.0,
    },
    Lang {
        code: "pt-BR",
        name: "Português (Brasil)",
        file: include_str!("../../assets/lang/pt-BR.po"),
        marks: [".", ","],
        smallest: 0.0,
    },
    Lang {
        code: "fr",
        name: "Français",
        file: include_str!("../../assets/lang/fr.po"),
        marks: ["\u{202f}", ","],
        smallest: 0.0,
    },
    Lang {
        code: "de",
        name: "Deutsch",
        file: include_str!("../../assets/lang/de.po"),
        marks: [".", ","],
        smallest: 0.0,
    },
    Lang {
        code: "id",
        name: "Bahasa Indonesia",
        file: include_str!("../../assets/lang/id.po"),
        marks: [".", ","],
        smallest: 0.0,
    },
    Lang {
        code: "hi",
        name: "हिन्दी",
        file: include_str!("../../assets/lang/hi.po"),
        marks: [",", "."],
        // The dots and hooks above the line run into it in smaller text.
        smallest: 13.0,
    },
];

/// Single words that are translated inside a sentence too. No others are: a hole may hold the
/// name of a person or a file, and "May" is both a name and a month.
const NAMED: [&str; 5] = ["Contacts", "Messages", "Calendar", "Apps", "Blocked"];

/// Which of `LANGS` the window speaks.
#[cfg(not(test))]
static NOW: AtomicUsize = AtomicUsize::new(0);

// Tests run side by side: each speaks its own language, on its own thread.
#[cfg(test)]
thread_local! {
    static NOW: AtomicUsize = const { AtomicUsize::new(0) };
}

/// A made-up language for tests: it puts every sentence between marks, so words that were never
/// given to `tr` stand out.
#[cfg(test)]
pub(crate) const MARKED: usize = usize::MAX;

/// A translation file, read.
#[derive(Default)]
pub(crate) struct Book {
    /// English words as they stand in the code, and their translation.
    pub(crate) words: HashMap<&'static str, &'static str>,
    /// The ones with holes for a name or a number, the longest first: they are tried on
    /// sentences that come ready-made from the library.
    patterns: Vec<(Vec<&'static str>, &'static str)>,
}

static BOOKS: [OnceLock<Book>; LANGS.len()] = [const { OnceLock::new() }; LANGS.len()];

/// The words of a language, read once.
pub(crate) fn book(lang: usize) -> &'static Book {
    BOOKS[lang].get_or_init(|| Book::read(LANGS[lang].file))
}

/// Which of `LANGS` fits what the system calls its language, such as "es-MX" or "pt_BR.UTF-8":
/// the same code, or one of the same language. English when none does.
pub(crate) fn fitting(system: &str) -> usize {
    let plain = |s: &str| s.replace('_', "-").to_lowercase();
    let wanted = plain(system.split('.').next().unwrap_or_default());
    let same = |l: &Lang| plain(l.code) == wanted;
    let first = |s: &str| s.split('-').next().unwrap_or_default().to_string();
    let close = |l: &Lang| first(&plain(l.code)) == first(&wanted);
    LANGS
        .iter()
        .position(same)
        .or_else(|| LANGS.iter().position(close))
        .unwrap_or(0)
}

/// Speaks the language with this code, or, for None, the system's own.
pub(crate) fn speak(code: Option<&str>) {
    let lang = match code {
        Some(code) => LANGS.iter().position(|l| l.code == code).unwrap_or(0),
        None => fitting(&sys_locale::get_locale().unwrap_or_default()),
    };
    speak_nth(lang);
}

/// Speaks this one of `LANGS`.
pub(crate) fn speak_nth(lang: usize) {
    #[cfg(not(test))]
    NOW.store(lang, Ordering::Relaxed);
    #[cfg(test)]
    NOW.with(|now| now.store(lang, Ordering::Relaxed));
}

thread_local! {
    /// What `translate` found so far, by language and text.
    static SAID: std::cell::RefCell<HashMap<(usize, String), String>> = std::cell::RefCell::default();
}

/// The language spoken now.
pub(crate) fn spoken() -> usize {
    #[cfg(not(test))]
    return NOW.load(Ordering::Relaxed);
    #[cfg(test)]
    NOW.with(|now| now.load(Ordering::Relaxed))
}

/// The smallest text that is clear in the language spoken now.
pub(crate) fn smallest() -> f32 {
    LANGS.get(spoken()).map_or(0.0, |l| l.smallest)
}

/// "82%", or "82 %" where that is how it is written.
pub(crate) fn percent(n: impl Display) -> String {
    tf!("{}%", n)
}

/// Words of the app in the language spoken now.
pub(crate) fn tr(en: &'static str) -> &'static str {
    match spoken() {
        0 => en,
        #[cfg(test)]
        MARKED => format!("⟦{en}⟧").leak(),
        lang => book(lang).words.get(en).copied().unwrap_or(en),
    }
}

/// A sentence the library made, in the language spoken now. It comes with names and numbers
/// already in place, so its pattern is looked for; a text of several sentences is taken apart.
/// Whatever is not found stays as it is.
pub(crate) fn translate(text: &str) -> String {
    match spoken() {
        0 => text.to_string(),
        #[cfg(test)]
        MARKED => format!("⟦{text}⟧"),
        lang => SAID.with_borrow_mut(|said| {
            // A text on screen is asked for in every frame.
            if said.len() > 500 {
                said.clear();
            }
            let key = (lang, text.to_string());
            said.entry(key)
                .or_insert_with(|| book(lang).said(text))
                .clone()
        }),
    }
}

/// Puts `args` in the holes of `text`: `{}` takes the next one, `{1}` the second, so that a
/// translation can put them in another order.
pub(crate) fn fill(text: &str, args: &[&dyn Display]) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(text.len() + 16);
    let (mut rest, mut next) = (text, 0);
    while let Some(at) = rest.find('{') {
        let (before, hole) = rest.split_at(at);
        out.push_str(before);
        let Some(end) = hole.find('}') else {
            rest = hole;
            break;
        };
        let n = match hole[1..end].parse() {
            Ok(n) => n,
            Err(_) => {
                next += 1;
                next - 1
            }
        };
        if let Some(arg) = args.get(n) {
            let _ = write!(out, "{arg}");
        }
        rest = &hole[end + 1..];
    }
    out.push_str(rest);
    out
}

/// A name as it stands inside a sentence: "Contacts" -> "contacts", but German nouns keep their
/// capital.
pub(crate) fn inside(name: &str) -> String {
    match LANGS.get(spoken()).map(|l| l.code) {
        Some("de") => name.to_string(),
        _ => name.to_lowercase(),
    }
}

fn marks() -> [&'static str; 2] {
    LANGS.get(spoken()).map_or([",", "."], |l| l.marks)
}

/// 1280 -> "1,280", or "1.280" where that is how it is written.
pub(crate) fn count(n: usize) -> String {
    words::count(n).replace(',', marks()[0])
}

/// 1 -> "1 file", 1280 -> "1,280 files"
pub(crate) fn files(n: usize) -> String {
    match n {
        1 => tr("1 file").to_string(),
        _ => tf!("{} files", count(n)),
    }
}

/// 5_300_000_000 -> "5.3 GB"
pub(crate) fn size(bytes: u64) -> String {
    local_size(&words::size(bytes)).unwrap_or_default()
}

/// A size as the library writes it, "5.3 GB", as the language does. None when it is not one.
fn local_size(text: &str) -> Option<String> {
    let (n, unit) = text.split_once(' ')?;
    if n.is_empty() || !n.chars().all(|c| c.is_ascii_digit() || c == '.') {
        return None;
    }
    let n = n.replace('.', marks()[1]);
    Some(match unit {
        "KB" => tf!("{} KB", n),
        "MB" => tf!("{} MB", n),
        "GB" => tf!("{} GB", n),
        _ => return None,
    })
}

/// A number, a count of files or a size from the library, as the language writes it.
fn local_number(text: &str) -> Option<String> {
    let grouped = |s: &str| s.contains(',') && s.chars().all(|c| c.is_ascii_digit() || c == ',');
    if grouped(text) {
        return Some(text.replace(',', marks()[0]));
    }
    local_size(text)
}

/// ["a", "b", "c"] -> "a, b or c"
pub(crate) fn or_list(items: &[String]) -> String {
    list(items, |a, b| tf!("{} or {}", a, b))
}

/// ["a", "b", "c"] -> "a, b and c"
pub(crate) fn and_list(items: &[String]) -> String {
    list(items, |a, b| tf!("{} and {}", a, b))
}

fn list(items: &[String], join: impl Fn(&str, &str) -> String) -> String {
    match items.split_last() {
        Some((last, [])) => last.clone(),
        Some((last, rest)) => join(&rest.join(", "), last),
        None => String::new(),
    }
}

/// How many holes a sentence has, counted when the app is built.
pub(crate) const fn holes(text: &str) -> usize {
    let bytes = text.as_bytes();
    let (mut i, mut n) = (0, 0);
    while i < bytes.len() {
        if bytes[i] == b'{' {
            n += 1;
        }
        i += 1;
    }
    n
}

impl Book {
    /// Reads a gettext file: `msgid` and `msgstr` lines, each followed by more quoted lines. An
    /// entry marked `#, fuzzy` is one whose English changed since, so it is left out.
    fn read(file: &'static str) -> Book {
        let mut book = Book::default();
        for (en, to) in entries(file) {
            if en.is_empty() || to.is_empty() {
                continue;
            }
            let (en, to): (&'static str, &'static str) = (en.leak(), to.leak());
            book.words.insert(en, to);
            let parts: Vec<&'static str> = split_holes(en);
            // A pattern of mere punctuation would fit everything.
            if parts.len() > 1 && letters(&parts) >= 3 {
                book.patterns.push((parts, to));
            }
        }
        // The most telling pattern first, whatever the file's order.
        book.patterns.sort_by_key(|(parts, _)| {
            let len: usize = parts.iter().map(|p| p.len()).sum();
            (std::cmp::Reverse(len), parts.concat())
        });
        book
    }

    /// A text line by line, and each line in the longest runs of sentences the files know.
    fn said(&self, text: &str) -> String {
        let lines: Vec<String> = text.split('\n').map(|l| self.said_line(l)).collect();
        // A sentence may hold a line break itself.
        self.whole(text).unwrap_or_else(|| lines.join("\n"))
    }

    fn said_line(&self, line: &str) -> String {
        let sentences: Vec<&str> = line.split_inclusive(". ").collect();
        let mut out = String::new();
        let mut at = 0;
        while at < sentences.len() {
            let runs = (at + 1..=sentences.len()).rev();
            let known = runs.clone().find_map(|end| {
                let run = sentences[at..end].concat();
                let inside = run.trim();
                let to = self.whole(inside)?;
                Some((run.replacen(inside, &to, 1), end))
            });
            let (said, end) = known.unwrap_or_else(|| (sentences[at].to_string(), at + 1));
            out += &said;
            at = end;
        }
        out
    }

    /// `text` found whole: its own entry, or the first pattern it fits. What stood in a hole is
    /// looked up too, as it may be a sentence of its own.
    fn whole(&self, text: &str) -> Option<String> {
        if let Some(to) = self.words.get(text) {
            return Some(to.to_string());
        }
        let (parts, to) = self
            .patterns
            .iter()
            .find_map(|(parts, to)| Some((fits(parts, text)?, to)))?;
        let parts: Vec<String> = parts
            .iter()
            .map(|p| {
                let sentence = || {
                    self.whole(p)
                        .filter(|_| p.contains(' ') || NAMED.contains(p))
                };
                local_number(p).or_else(sentence)
            })
            .zip(&parts)
            .map(|(known, p)| known.unwrap_or_else(|| p.to_string()))
            .collect();
        let args: Vec<&dyn Display> = parts.iter().map(|p| p as &dyn Display).collect();
        Some(fill(to, &args))
    }
}

/// The text between the holes of a sentence.
fn split_holes(text: &'static str) -> Vec<&'static str> {
    let mut parts = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find('{') {
        parts.push(&rest[..at]);
        rest = rest[at..].split_once('}').map_or("", |(_, after)| after);
    }
    parts.push(rest);
    parts
}

fn letters(parts: &[&str]) -> usize {
    let in_part = |s: &&str| s.chars().filter(|c| c.is_alphabetic()).count();
    parts.iter().map(in_part).sum()
}

/// What stands in the holes between `parts` when `text` is made of them; None when it is not.
fn fits<'a>(parts: &[&str], text: &'a str) -> Option<Vec<&'a str>> {
    let (first, rest) = parts.split_first()?;
    let (last, middle) = rest.split_last()?;
    let mut text = text.strip_prefix(first)?;
    let mut found = Vec::new();
    for part in middle {
        let (hole, after) = text.split_once(part)?;
        found.push(hole);
        text = after;
    }
    found.push(text.strip_suffix(last)?);
    // A short pattern such as "{} new" ends many a sentence: it stands for a single word only,
    // unless it says enough before its hole, as "Reading {}…" does.
    let single = found.iter().all(|hole| !hole.contains(' '));
    (single || letters(parts) >= 8 || letters(&[first]) >= 5).then_some(found)
}

/// Every entry of a gettext file that is not marked fuzzy: the English and the translation.
pub(crate) fn entries(file: &str) -> Vec<(String, String)> {
    let mut found: Vec<(String, String)> = Vec::new();
    let (mut fuzzy, mut in_translation) = (false, false);
    for line in file.lines().map(str::trim) {
        if let Some(flags) = line.strip_prefix("#,") {
            fuzzy = flags.contains("fuzzy");
        } else if let Some(en) = line.strip_prefix("msgid ") {
            if fuzzy {
                // Read past it, into an entry that is dropped below.
                found.push((String::new(), String::new()));
            } else {
                found.push((unquote(en), String::new()));
            }
            (fuzzy, in_translation) = (false, false);
        } else if let Some(to) = line.strip_prefix("msgstr ") {
            in_translation = true;
            if let Some(entry) = found.last_mut() {
                entry.1 = unquote(to);
            }
        } else if line.starts_with('"')
            && let Some((en, to)) = found.last_mut()
        {
            let part = if in_translation { to } else { en };
            part.push_str(&unquote(line));
        }
    }
    found.retain(|(en, _)| !en.is_empty());
    found
}

/// The text inside the quotes of a gettext line.
fn unquote(line: &str) -> String {
    let inside = line.strip_prefix('"').and_then(|l| l.strip_suffix('"'));
    let mut out = String::new();
    let mut chars = inside.unwrap_or_default().chars();
    while let Some(c) = chars.next() {
        out.push(match c {
            '\\' => match chars.next() {
                Some('n') => '\n',
                Some(c) => c,
                None => break,
            },
            c => c,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::extract::{library_texts, marked_words, po};
    use super::*;
    use std::collections::BTreeMap;
    use std::path::Path;

    /// Every sentence a language file holds: the window's, then the library's.
    fn all_words() -> Vec<(String, Vec<String>)> {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let macros = std::fs::read_to_string(src.join("words.rs")).unwrap();
        let mut words = marked_words(&src.join("app"), &macros);
        let of_the_library = vec!["src/app/lang/library.rs".to_string()];
        for said in library::SAID {
            if !words.iter().any(|(en, _)| en == said) {
                words.push((said.to_string(), of_the_library.clone()));
            }
        }
        words
    }

    /// The part of a language file before its first sentence.
    fn head(file: &str) -> &str {
        file.find("\n\n#:").map_or(file, |at| &file[..at])
    }

    /// Set PB_WORDS=1 to bring the files up to date instead: new sentences come in with no
    /// translation yet, and ones the app no longer says go.
    #[test]
    fn the_language_files_hold_every_sentence_of_the_app() {
        let words = all_words();
        let update = std::env::var_os("PB_WORDS").is_some();
        for lang in LANGS.iter().filter(|l| !l.file.is_empty()) {
            let known: BTreeMap<String, String> = entries(lang.file).into_iter().collect();
            let wanted = po(head(lang.file), &words, &known);
            if update {
                let path = format!("assets/lang/{}.po", lang.code);
                std::fs::write(Path::new(env!("CARGO_MANIFEST_DIR")).join(path), &wanted).unwrap();
            } else {
                assert!(
                    lang.file.replace("\r\n", "\n") == wanted,
                    "{}.po is not up to date: run PB_WORDS=1 cargo test language_files",
                    lang.code
                );
            }
        }
    }

    #[test]
    fn the_library_still_says_what_is_listed() {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let texts = library_texts(&src);
        let gone: Vec<_> = library::SAID
            .iter()
            .filter(|said| !texts.iter().any(|t| t.trim() == **said))
            .collect();
        assert!(gone.is_empty(), "{gone:#?}");
    }

    /// Tests speak the language with this code; each runs on its own thread.
    fn speaking(code: &str) {
        speak(Some(code));
        assert_eq!(LANGS[spoken()].code, code);
    }

    #[test]
    fn every_hole_of_a_translation_can_be_filled() {
        let ends = |s: &str| {
            let blank = |c: Option<char>| c.is_some_and(|c| c == ' ');
            (blank(s.chars().next()), blank(s.chars().last()))
        };
        let mut wrong = Vec::new();
        for lang in LANGS.iter().filter(|l| !l.file.is_empty()) {
            for (en, to) in entries(lang.file) {
                if to.is_empty() {
                    continue;
                }
                let mut next = 0;
                let unfilled = to.split('{').skip(1).any(|hole| {
                    let n = hole.split_once('}').map_or("x", |(n, _)| n);
                    let n = if n.is_empty() {
                        next += 1;
                        Ok(next - 1)
                    } else {
                        n.parse()
                    };
                    n.is_err() || n.is_ok_and(|n: usize| n >= holes(&en))
                });
                if unfilled || holes(&to) > holes(&en) || ends(&en) != ends(&to) {
                    wrong.push(format!("{} {en:?} -> {to:?}", lang.code));
                }
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    #[test]
    fn the_window_speaks_the_systems_language_when_it_can() {
        let code = |system| LANGS[fitting(system)].code;

        assert_eq!(code("es-ES"), "es");
        assert_eq!(code("es_MX.UTF-8"), "es");
        assert_eq!(code("pt-BR"), "pt-BR");
        // Portuguese from Portugal is closer to Brazil's than English is.
        assert_eq!(code("pt_PT"), "pt-BR");
        assert_eq!(code("HI-in"), "hi");
        assert_eq!(code("ja-JP"), "en");
        assert_eq!(code("C"), "en");
        assert_eq!(code(""), "en");
    }

    #[test]
    fn a_language_no_longer_offered_is_spoken_in_english() {
        speak(Some("xx"));

        assert_eq!(tr("Restore"), "Restore");
    }

    #[test]
    fn a_sentence_from_the_library_is_known_by_its_pattern() {
        speaking("es");

        assert_eq!(translate("Reading Pixel 8…"), "Leyendo Pixel 8…");
        // Two sentences in one text, each known on its own.
        assert_eq!(
            translate("You stopped the restore. Nothing was copied. Test restore failed."),
            "Detuviste la restauración. No se copió nada. La prueba de restauración falló."
        );
    }

    #[test]
    fn a_name_in_a_sentence_is_left_as_it_is() {
        speaking("es");

        // A person, not the month.
        assert_eq!(translate("Reading May…"), "Leyendo May…");
        assert_eq!(translate("Reading Contacts…"), "Leyendo Contactos…");
    }

    #[test]
    fn what_no_language_file_knows_stays_in_english() {
        speaking("de");

        assert_eq!(translate("adb: device offline"), "adb: device offline");
    }

    #[test]
    fn numbers_and_sizes_are_written_as_the_language_does() {
        assert_eq!(count(1280), "1,280");
        assert_eq!(size(5_300_000_000), "5.3 GB");
        speaking("de");
        assert_eq!(count(1280), "1.280");
        assert_eq!(files(1280), "1.280 Dateien");
        assert_eq!(size(5_300_000_000), "5,3 GB");
        // The space does not break over two lines.
        assert_eq!(percent(82), "82\u{a0}%");
        speaking("fr");
        assert_eq!(size(5_300_000_000), "5,3 Go");
    }

    #[test]
    fn lists_read_as_a_sentence_does() {
        let items = ["a", "b", "c"].map(String::from);
        assert_eq!(and_list(&items), "a, b and c");
        speaking("de");
        assert_eq!(or_list(&items), "a, b oder c");
        assert_eq!(and_list(&items[..1]), "a");
        assert_eq!(and_list(&[]), "");
    }

    #[test]
    fn a_translation_may_put_the_holes_in_another_order() {
        assert_eq!(fill("{} of {}", &[&3, &10]), "3 of 10");
        assert_eq!(fill("{1}: {0}", &[&3, &10]), "10: 3");
    }

    #[test]
    fn an_entry_whose_english_changed_is_passed_over() {
        let file = r#"
msgid ""
msgstr ""
"Language: es\n"

#: src/app/ui/shell.rs
msgid "Close"
msgstr "Cerrar"

#, fuzzy
msgid "Stop now"
msgstr "Parar"

msgid ""
"Two lines, "
"one \"sentence\""
msgstr "Dos \\ líneas\n"
"y otra"
"#;
        let found = entries(file);

        assert_eq!(
            found,
            [
                ("Close", "Cerrar"),
                ("Two lines, one \"sentence\"", "Dos \\ líneas\ny otra"),
            ]
            .map(|(en, to)| (en.to_string(), to.to_string()))
        );
    }
}
