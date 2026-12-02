//! Plain-English sizes, counts and lists for messages shown to the user.

/// 1_500_000_000 -> "1.5 GB", 350_000_000 -> "350 MB", 1_500 -> "2 KB"
pub fn size(bytes: u64) -> String {
    if bytes <= 999_000 {
        format!("{} KB", bytes.div_ceil(1_000))
    } else if bytes >= 1_000_000_000 {
        format!("{:.1} GB", bytes as f64 / 1e9)
    } else {
        format!("{} MB", bytes.div_ceil(1_000_000))
    }
}

/// 1280 -> "1,280"
pub fn count(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// 1 -> "1 file", 1280 -> "1,280 files"
pub fn files(n: usize) -> String {
    format!("{} {}", count(n), if n == 1 { "file" } else { "files" })
}

/// The verb for a count: "1 file was", "2 files were".
pub fn were(n: usize) -> &'static str {
    if n == 1 { "was" } else { "were" }
}

/// ["a"] -> "a", ["a", "b"] -> "a or b", ["a", "b", "c"] -> "a, b or c"
pub fn or_list(items: &[String]) -> String {
    match items.split_last() {
        Some((last, [])) => last.clone(),
        Some((last, rest)) => format!("{} or {last}", rest.join(", ")),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    use crate::disk::free_space;
    #[cfg(windows)]
    use std::path::Path;

    #[test]
    fn formats_sizes_and_reads_free_space() {
        assert_eq!(size(1_500_000_000), "1.5 GB");
        assert_eq!(size(350_000_000), "350 MB");
        assert_eq!(size(1), "1 KB");
        assert_eq!(size(999_001), "1 MB");
        #[cfg(windows)]
        assert!(free_space(Path::new(".")).is_some_and(|f| f > 0));
    }
}
