//! Made-up names for the property tests: the kind that has gone wrong before.

use proptest::prelude::*;

/// Pieces of names: letters that differ only in case, marks Windows refuses, names it keeps for
/// devices, and this app's own endings and markers.
const PIECES: [&str; 48] = [
    "a",
    "A",
    "b",
    "IMG",
    "img",
    "é",
    "É",
    "σ",
    "Σ",
    "ς",
    "ß",
    "ẞ",
    "k",
    "\u{212a}",
    "i",
    "İ",
    "名",
    "😀",
    ".",
    "..",
    " ",
    ":",
    "?",
    "_",
    "\\",
    "\t",
    "|",
    "\u{7f}",
    "(2)",
    " (2)",
    "-2",
    ".jpg",
    ".JPG",
    ".txt",
    "CON",
    "con",
    "nul",
    "COM1",
    "LPT¹",
    "CONIN$",
    ".phone-backup-",
    ".PHONE-BACKUP-",
    "1-0",
    ".part",
    ".pbenc",
    ".PBENC",
    "run.json",
    "e\u{301}",
];

/// One name as a phone may hold it: anything but empty, `.` and `..`, with no `/` and no line
/// break (a file with one is reported, not backed up).
pub(crate) fn name() -> impl Strategy<Value = String> {
    let piece = prop_oneof![
        30 => proptest::sample::select(PIECES.as_slice()).prop_map(String::from),
        2 => "[^/\r\n\0]{1,4}",
        1 => ("[a中]", 200usize..250).prop_map(|(c, n)| c.repeat(n)),
    ];
    proptest::collection::vec(piece, 1..5).prop_map(|parts| match parts.concat() {
        dots if dots == "." || dots == ".." => dots + "a",
        name => name,
    })
}

/// One to three names with `/` between them: a path as a phone may hold it.
pub(crate) fn path() -> impl Strategy<Value = String> {
    proptest::collection::vec(name(), 1..4).prop_map(|parts| parts.join("/"))
}

/// Any text with `/` in it that could be read from a damaged or a doctored backup: odd names,
/// empty parts, `.` and `..`, a drive letter, line breaks.
pub(crate) fn any_path() -> impl Strategy<Value = String> {
    let part = prop_oneof![
        8 => name(),
        1 => proptest::sample::select(["", ".", "..", "C:", "...", "a\nb", "a\r"].as_slice())
            .prop_map(String::from),
    ];
    prop_oneof![
        8 => proptest::collection::vec(part, 1..5).prop_map(|parts| parts.join("/")),
        1 => any::<String>(),
    ]
}
