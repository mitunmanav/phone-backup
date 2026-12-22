//! Files left out of a backup by their name or folder: ready choices such as screenshots, and
//! patterns the user types, such as `*.tmp`. Matched on a file's path inside the phone's
//! storage, without regard to case.

/// Ready choices, each a label and the pattern it adds.
pub const READY: [(&str, &str); 4] = [
    ("Screenshots", "**/Screenshots/**"),
    ("Screen recordings", "**/Screen recordings/**"),
    (
        "WhatsApp Status pictures and videos",
        "**/WhatsApp/Media/.Statuses/**",
    ),
    ("Telegram's downloaded media", "**/Telegram/**"),
];

/// What every backup leaves out, whatever is chosen: apps make these again by themselves.
pub const ALWAYS_SKIPPED: &str = "Always left out, as apps make them again: picture previews (.thumbnails), app caches, files still being saved and WhatsApp stickers.";

/// True when the file at `rel` (its path inside the phone's storage, with `/`) matches
/// `pattern`. A pattern with no `/` is matched on the file's name alone, so `*.tmp` finds such
/// files in every folder; one with a `/` is matched on the whole path, where `*` stops at a `/`
/// and `**` does not.
pub fn matches(pattern: &str, rel: &str) -> bool {
    let pattern = pattern.to_lowercase();
    let rel = rel.to_lowercase();
    let target = if pattern.contains('/') {
        rel.as_str()
    } else {
        rel.rsplit('/').next().unwrap_or(&rel)
    };
    glob(pattern.as_bytes(), target.as_bytes())
}

fn glob(p: &[u8], s: &[u8]) -> bool {
    match p {
        [] => s.is_empty(),
        [b'*', b'*', rest @ ..] => {
            // `**/` also stands for no folder at all.
            if let [b'/', after @ ..] = rest
                && glob(after, s)
            {
                return true;
            }
            tails(s).any(|tail| glob(rest, tail))
        }
        // One `*` takes characters up to the next `/` at most.
        [b'*', rest @ ..] => {
            let folder = s.iter().position(|&c| c == b'/').unwrap_or(s.len());
            tails(s)
                .take(folder.saturating_add(1))
                .any(|tail| glob(rest, tail))
        }
        [b'?', rest @ ..] => matches!(s, [c, tail @ ..] if *c != b'/' && glob(rest, tail)),
        [c, rest @ ..] => matches!(s, [d, tail @ ..] if d == c && glob(rest, tail)),
    }
}

/// `s` and every shorter end of it, down to the empty one.
fn tails(s: &[u8]) -> impl Iterator<Item = &[u8]> {
    (0..=s.len()).filter_map(|i| s.get(i..))
}

/// `typed` as a pattern to keep: trimmed, with `\` read as `/`, a leading `/` dropped. Err for
/// an empty one, or one that would leave out every file.
pub fn check_pattern(typed: &str) -> Result<String, &'static str> {
    let p = typed.trim().replace('\\', "/");
    let p = p.trim_start_matches('/').to_string();
    if p.is_empty() {
        return Err("Type a name or a pattern, such as *.tmp or Movies/Old/**.");
    }
    if p.chars().all(|c| matches!(c, '*' | '/' | '?')) {
        return Err("That pattern would leave out every file.");
    }
    Ok(p)
}

/// The patterns in `skip` in words, for the backup's choices line: the ready ones by their
/// label, the rest counted.
pub fn words(skip: &std::collections::BTreeSet<String>) -> Option<String> {
    if skip.is_empty() {
        return None;
    }
    let mut named: Vec<String> = READY
        .iter()
        .filter(|(_, p)| skip.contains(*p))
        .map(|(label, _)| label.to_lowercase())
        .collect();
    let own = skip
        .iter()
        .filter(|p| !READY.iter().any(|(_, r)| r == p))
        .count();
    match own {
        0 => {}
        1 => named.push("1 pattern of yours".into()),
        n => named.push(format!("{n} patterns of yours")),
    }
    Some(format!("Leaves out {}.", crate::words::and_list(&named)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pattern_without_a_folder_matches_the_name_in_every_folder() {
        assert!(matches("*.tmp", "Download/a.tmp"));
        assert!(matches("*.TMP", "a.tmp"));
        assert!(matches("IMG_????.jpg", "DCIM/Camera/IMG_0001.JPG"));
        assert!(!matches("*.tmp", "Download/a.tmp.jpg"));
        assert!(!matches("IMG_????.jpg", "DCIM/IMG_01.jpg"));
    }

    #[test]
    fn a_pattern_with_a_folder_matches_the_whole_path() {
        assert!(matches("Movies/Old/**", "Movies/Old/a.mp4"));
        assert!(matches("Movies/Old/**", "movies/old/2019/b.mp4"));
        assert!(!matches("Movies/Old/**", "Movies/Older/a.mp4"));
        // One * stays inside one folder.
        assert!(matches("DCIM/*/a.jpg", "DCIM/Camera/a.jpg"));
        assert!(!matches("DCIM/*/a.jpg", "DCIM/Camera/2020/a.jpg"));
    }

    #[test]
    fn ready_choices_find_their_folders_at_any_depth() {
        let screenshots = READY[0].1;
        assert!(matches(screenshots, "DCIM/Screenshots/s.png"));
        assert!(matches(screenshots, "Pictures/Screenshots/s.png"));
        assert!(matches(screenshots, "Screenshots/s.png"));
        assert!(!matches(screenshots, "DCIM/Camera/s.png"));
        let status = READY[2].1;
        assert!(matches(
            status,
            "Android/media/com.whatsapp/WhatsApp/Media/.Statuses/x.mp4"
        ));
        assert!(!matches(
            status,
            "Android/media/com.whatsapp/WhatsApp/Media/WhatsApp Images/x.jpg"
        ));
    }

    #[test]
    fn a_typed_pattern_is_cleaned_and_one_for_every_file_is_refused() {
        assert_eq!(
            check_pattern(" \\Movies\\Old\\** ").unwrap(),
            "Movies/Old/**"
        );
        assert!(check_pattern("  ").is_err());
        assert!(check_pattern("**").is_err());
        assert!(check_pattern("*/*").is_err());
    }

    #[test]
    fn the_choices_line_names_ready_ones_and_counts_the_rest() {
        let skip = [READY[0].1, "*.tmp", "Old/**"]
            .map(String::from)
            .into_iter()
            .collect();
        assert_eq!(
            words(&skip).unwrap(),
            "Leaves out screenshots and 2 patterns of yours."
        );
        assert_eq!(words(&Default::default()), None);
    }
}
