//! Merging duplicate contacts into a second contacts file, and undoing it.

use crate::{password, store, words};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

/// Writes `data/contacts-merged.vcf` with contacts of the same name that share a phone number
/// or email merged into one. `contacts.vcf` is left as it is, so deleting the merged file undoes it.
pub fn merge_contacts(folder: &Path) -> Result<String, String> {
    let _only_run = crate::disk::lock_backup(folder)?;
    let src = folder.join("data").join("contacts.vcf");
    let text = match store::read_file(&src) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(e) if e.kind() == ErrorKind::PermissionDenied => return Err(e.to_string()),
        Err(e) if e.kind() == ErrorKind::NotFound => {
            return Err(
                "This backup has no contacts.vcf. Back up with contacts ticked first.".into(),
            );
        }
        Err(e) => {
            return Err(format!(
                "Cannot read contacts.vcf: {e}. Verify tells whether it is damaged."
            ));
        }
    };
    let (merged, before, after) = merge_vcards(&text);
    if before == after {
        return Ok("No double contacts found. Nothing was changed.".into());
    }
    let out = folder.join("data").join(MERGED);
    // Writing it also removes a copy of the other kind, left from before the backup's password
    // changed, so the file just written is the only one: a plain copy left in a protected
    // backup would be a leak.
    store::write_file(folder, &out, merged.as_bytes())
        .map_err(|e| format!("Cannot save {MERGED}: {e}"))?;
    Ok(format!(
        "Merged {} contacts into {}, saved as {MERGED} next to contacts.vcf. The original is unchanged.",
        words::count(before),
        words::count(after)
    ))
}

pub const MERGED: &str = "contacts-merged.vcf";

/// Removes the merged contacts file, plain and sealed.
pub fn unmerge_contacts(folder: &Path) -> Result<String, String> {
    let _only_run = crate::disk::lock_backup(folder)?;
    let out = folder.join("data").join(MERGED);
    let mut removed = false;
    for at in [out.clone(), password::crypt::sealed_path(&out)] {
        match fs::remove_file(&at) {
            Ok(()) => removed = true,
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(format!("Cannot remove {MERGED}: {e}")),
        }
    }
    if !removed {
        return Err(format!("{MERGED} is already gone."));
    }
    Ok(format!("Removed {MERGED}. contacts.vcf was never changed."))
}

/// What makes two contact lines the same: phone numbers by their last 10 digits, emails and
/// names in any case.
fn key(line: &str) -> Option<String> {
    let (prop, value) = line.split_once(':')?;
    let prop = prop.split(';').next()?.to_ascii_uppercase();
    let value = value.trim();
    match prop.as_str() {
        "TEL" => {
            let d: String = value.chars().filter(char::is_ascii_digit).collect();
            // Short codes like 911 are shared by unrelated contacts.
            (d.len() >= 7).then(|| format!("TEL:{}", &d[d.len().saturating_sub(10)..]))
        }
        "EMAIL" if !value.is_empty() => Some(format!("EMAIL:{}", value.to_lowercase())),
        "FN" if !value.is_empty() => Some(format!("FN:{}", value.to_lowercase())),
        _ => None,
    }
}

/// Merges vCards of one person: cards that share a phone number (last 10 digits) or an email
/// and whose names agree, in any case. A card with no name joins by number or email alone. Two
/// people with one name, or two people who share a home number or an email, stay apart.
/// Returns the merged file and the number of cards before and after.
fn merge_vcards(text: &str) -> (String, usize, usize) {
    let cards = cards(text);
    let mut parent: Vec<usize> = (0..cards.len()).collect();
    fn root(p: &mut [usize], mut i: usize) -> usize {
        while p[i] != i {
            p[i] = p[p[i]];
            i = p[i];
        }
        i
    }
    // The names in each group, kept at its root.
    let mut names: Vec<HashSet<String>> = cards
        .iter()
        .map(|c| {
            c.iter()
                .filter_map(|l| key(l))
                .filter(|k| k.starts_with("FN:"))
                .collect()
        })
        .collect();
    let named: Vec<bool> = names.iter().map(|n| !n.is_empty()).collect();
    // Joins the groups of `i` and `j` unless their names disagree. A group with no name has none
    // to disagree, but it joins no one through a key that people of different names share: it
    // cannot tell which of them it belongs to.
    fn join(
        parent: &mut [usize],
        names: &mut [HashSet<String>],
        shared_by_many: bool,
        i: usize,
        j: usize,
    ) {
        let (a, b) = (root(parent, i), root(parent, j));
        if a == b {
            return;
        }
        if names[a].union(&names[b]).count() > 1 {
            return;
        }
        if shared_by_many && (names[a].is_empty() || names[b].is_empty()) {
            return;
        }
        let (keep, gone) = (a.min(b), a.max(b));
        parent[gone] = keep;
        let moved = std::mem::take(&mut names[gone]);
        names[keep].extend(moved);
    }
    // Every card that holds each key, in a fixed order so the result does not vary.
    let mut holders: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (i, card) in cards.iter().enumerate() {
        for k in card.iter().filter_map(|l| key(l)) {
            let h = holders.entry(k).or_default();
            if h.last() != Some(&i) {
                h.push(i);
            }
        }
    }
    // A name alone joins no one. A number or email only two cards have first, then the widely
    // shared.
    for pass in 0..2 {
        for (k, h) in &holders {
            let wanted = match pass {
                0 => !k.starts_with("FN:") && h.len() == 2,
                _ => !k.starts_with("FN:") && h.len() > 2,
            };
            if wanted {
                let mut held_by: HashSet<&String> = HashSet::new();
                for &i in h {
                    let r = root(&mut parent, i);
                    held_by.extend(names[r].iter());
                }
                if held_by.len() <= 1 {
                    // At most one name: every card of this key belongs together.
                    for &j in &h[1..] {
                        join(&mut parent, &mut names, false, h[0], j);
                    }
                } else {
                    // Several names share this key: only copies of one name join, each to the
                    // first holder of that name. Blank and multi-name cards join no one.
                    let mut first: HashMap<String, usize> = HashMap::new();
                    for &j in h {
                        let r = root(&mut parent, j);
                        if names[r].len() != 1 {
                            continue;
                        }
                        let Some(name) = names[r].iter().next() else {
                            continue;
                        };
                        if let Some(&i) = first.get(name) {
                            join(&mut parent, &mut names, true, i, j);
                        } else {
                            first.insert(name.clone(), j);
                        }
                    }
                }
            }
        }
    }
    let mut groups: Vec<Vec<usize>> = Vec::new();
    let mut slot: HashMap<usize, usize> = HashMap::new();
    for i in 0..cards.len() {
        let r = root(&mut parent, i);
        let g = *slot.entry(r).or_insert_with(|| {
            groups.push(Vec::new());
            groups.len() - 1
        });
        groups[g].push(i);
    }
    // The first card gives the merged card its name: a card with no name (saved as "FN:" and
    // "N:;;;;") goes after the named ones, so it never blanks the name.
    for group in &mut groups {
        group.sort_by_key(|&i| !named[i]);
    }
    let mut out = String::new();
    for group in &groups {
        out += "BEGIN:VCARD\r\nVERSION:3.0\r\n";
        for line in card_lines(group.iter().map(|&i| cards[i].as_slice())) {
            out += &folded(&line);
            out += "\r\n";
        }
        out += "END:VCARD\r\n";
    }
    (out, cards.len(), groups.len())
}

/// For the fuzz targets in fuzz/: merges the cards in any text. There are never more after.
#[cfg(feature = "fuzzing")]
pub fn fuzz_vcards(text: &str) {
    let (_, before, after) = merge_vcards(text);
    assert!(after <= before, "{before} cards became {after}");
}

/// The property lines of each card in a vCard file, unfolded, without BEGIN, END and VERSION,
/// and without lines outside a card.
fn cards(text: &str) -> Vec<Vec<String>> {
    let mut lines: Vec<String> = Vec::new();
    for raw in text.lines() {
        match (raw.strip_prefix([' ', '\t']), lines.last_mut()) {
            (Some(more), Some(last)) => last.push_str(more),
            _ => lines.push(raw.to_string()),
        }
    }
    let mut cards: Vec<Vec<String>> = Vec::new();
    // END:VCARD closes the card: blank or stray lines before the next BEGIN belong to none.
    let mut open = false;
    for line in lines {
        let upper = line.to_ascii_uppercase();
        if upper == "BEGIN:VCARD" {
            cards.push(Vec::new());
            open = true;
        } else if upper == "END:VCARD" {
            open = false;
        } else if open
            && !upper.starts_with("VERSION:")
            && let Some(card) = cards.last_mut()
        {
            card.push(line);
        }
    }
    cards
}

/// A vCard line folded so that no part is longer than 75 bytes, as the format asks: each part
/// after the first starts with a space. A character is never split.
pub(crate) fn folded(line: &str) -> String {
    let mut out = String::with_capacity(line.len() + line.len() / 70 * 3);
    let mut room = 75;
    let mut used = 0;
    for c in line.chars() {
        if used + c.len_utf8() > room {
            out += "\r\n ";
            // The space counts.
            room = 74;
            used = 0;
        }
        out.push(c);
        used += c.len_utf8();
    }
    out
}

/// Whether a line's value holds nothing but separators, as `N:;;;;` for a contact with no name.
fn is_blank(line: &str) -> bool {
    line.split_once(':')
        .is_none_or(|(_, v)| v.chars().all(|c| c == ';' || c.is_whitespace()))
}

/// The lines of one merged card: the first name, the other names as nicknames, and one copy
/// of everything else. A number written with its country code wins over the same number
/// without, and a filled-in structured name over a blank one.
fn card_lines<'a>(cards: impl Iterator<Item = &'a [String]>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut lines: Vec<String> = Vec::new();
    let mut nicknames = Vec::new();
    // Where the kept structured name and each kept number are in `lines`.
    let mut name_at: Option<usize> = None;
    let mut number_at: HashMap<String, usize> = HashMap::new();
    for line in cards.flatten() {
        let prop = line
            .split([':', ';'])
            .next()
            .unwrap_or("")
            .to_ascii_uppercase();
        let key = key(line);
        match prop.as_str() {
            "FN" if seen.contains("FN") => {
                // Another name for the same contact, kept so no one is lost.
                if let Some(k) = key
                    && seen.insert(k)
                {
                    nicknames.push(format!("NICKNAME{}", &line[2..]));
                }
            }
            "FN" => {
                seen.insert("FN".to_string());
                seen.extend(key);
                lines.push(line.clone());
            }
            "N" => match name_at {
                None => {
                    name_at = Some(lines.len());
                    lines.push(line.clone());
                }
                Some(at) if is_blank(&lines[at]) && !is_blank(line) => lines[at] = line.clone(),
                Some(_) => {}
            },
            "TEL" if key.is_some() => {
                let k = key.unwrap_or_default();
                let has_code = |l: &str| {
                    l.split_once(':')
                        .is_some_and(|(_, v)| v.trim().starts_with('+'))
                };
                let digits = |l: &str| -> String {
                    l.split_once(':')
                        .map(|(_, v)| v.chars().filter(char::is_ascii_digit).collect())
                        .unwrap_or_default()
                };
                match number_at.get(&k) {
                    None => {
                        number_at.insert(k, lines.len());
                        lines.push(line.clone());
                    }
                    Some(&at) if has_code(line) && !has_code(&lines[at]) => {
                        lines[at] = line.clone();
                    }
                    // Two numbers with country codes that differ are two numbers.
                    Some(&at) if has_code(line) && digits(line) != digits(&lines[at]) => {
                        if seen.insert(format!("TEL+{}", digits(line))) {
                            lines.push(line.clone());
                        }
                    }
                    Some(_) => {}
                }
            }
            _ => {
                if seen.insert(key.unwrap_or_else(|| line.clone())) {
                    lines.push(line.clone());
                }
            }
        }
    }
    for nick in nicknames {
        if seen.insert(nick.clone()) {
            lines.push(nick);
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(lines: &str) -> String {
        format!(
            "BEGIN:VCARD\r\nVERSION:3.0\r\n{}\r\nEND:VCARD\r\n",
            lines.replace('|', "\r\n")
        )
    }

    fn backup_with_contacts(scope: Option<password::Scope>) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("data")).unwrap();
        if let Some(scope) = scope {
            password::set_password(root, "pw", scope).unwrap();
        }
        let vcf = card("FN:Ann|TEL:+15550100").repeat(2);
        store::write_file(root, &root.join("data/contacts.vcf"), vcf.as_bytes()).unwrap();
        dir
    }

    #[test]
    fn merges_contacts_of_a_protected_backup_sealed() {
        let dir = backup_with_contacts(Some(password::Scope::Data));
        let root = dir.path();
        let out = root.join("data").join(MERGED);

        let said = merge_contacts(root).unwrap();
        let text = store::read_text(&out);
        let undone = unmerge_contacts(root);
        password::forget(root);

        assert!(said.starts_with("Merged 2 contacts into 1"), "{said}");
        assert!(!out.exists());
        assert!(text.unwrap().contains("FN:Ann"));
        assert!(undone.unwrap().starts_with("Removed"));
        assert!(store::stored(&out).is_none());
    }

    #[test]
    fn with_no_double_contacts_no_copy_is_made() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        fs::create_dir_all(&data).unwrap();
        fs::write(data.join("contacts.vcf"), card("FN:Ann|TEL:5550100100")).unwrap();

        let said = merge_contacts(dir.path()).unwrap();

        assert_eq!(said, "No double contacts found. Nothing was changed.");
        assert!(!data.join(MERGED).exists());
    }

    #[test]
    fn a_locked_backup_asks_for_its_password() {
        let dir = backup_with_contacts(Some(password::Scope::Data));
        password::forget(dir.path());

        assert!(merge_contacts(dir.path()).unwrap_err().contains("password"));
    }

    #[test]
    fn a_damaged_contacts_file_is_called_damaged_not_missing() {
        let dir = backup_with_contacts(Some(password::Scope::Data));
        let root = dir.path();
        let sealed = password::crypt::sealed_path(&root.join("data/contacts.vcf"));
        let mut bytes = fs::read(&sealed).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 0xff;
        fs::write(&sealed, bytes).unwrap();

        let said = merge_contacts(root).unwrap_err();
        password::forget(root);

        assert!(said.starts_with("Cannot read contacts.vcf"), "{said}");
        assert!(!said.contains("no contacts.vcf"), "{said}");
        assert!(store::stored(&root.join("data").join(MERGED)).is_none());
    }

    #[test]
    fn a_plain_copy_left_in_a_protected_backup_is_removed() {
        let dir = backup_with_contacts(None);
        let root = dir.path();
        let out = root.join("data").join(MERGED);
        merge_contacts(root).unwrap();
        assert!(out.exists());
        password::set_password(root, "pw", password::Scope::Data).unwrap();

        merge_contacts(root).unwrap();
        let sealed_only = !out.exists() && password::crypt::sealed_path(&out).exists();
        let undone = unmerge_contacts(root);
        password::forget(root);

        assert!(sealed_only);
        assert!(undone.is_ok());
        assert!(store::stored(&out).is_none());
    }

    #[test]
    fn undo_removes_both_kinds_and_says_when_nothing_is_there() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("data").join(MERGED);
        fs::create_dir_all(out.parent().unwrap()).unwrap();
        fs::write(&out, "plain").unwrap();
        fs::write(password::crypt::sealed_path(&out), "sealed").unwrap();

        assert!(unmerge_contacts(dir.path()).is_ok());
        assert!(!out.exists() && !password::crypt::sealed_path(&out).exists());
        assert_eq!(
            unmerge_contacts(dir.path()),
            Err(format!("{MERGED} is already gone."))
        );
    }

    #[test]
    fn merges_cards_of_one_name_that_share_a_number_or_email() {
        let vcf = [
            card("FN:Ann Lee|N:;Ann Lee;;;|TEL:+1 555 010 0100"),
            card("FN:ann lee|TEL:5550100100|EMAIL:ann@x.com"),
            card("FN:Annie|EMAIL:ANN@x.com|TEL:911"),
            card("FN:Bob|TEL:911"),
            card("FN:Cat|EMAIL:"),
            card("FN:Cat|EMAIL: "),
        ]
        .concat();
        let (out, before, after) = merge_vcards(&vcf);
        // Another name with the same email, an empty email and a short code join nobody.
        assert_eq!((before, after), (6, 5));
        assert_eq!(out.matches("BEGIN:VCARD").count(), 5);
        // One name and one copy of each number and email.
        let ann = out.split("END:VCARD").next().unwrap();
        assert_eq!(ann.matches("FN:").count(), 1);
        assert!(ann.contains("FN:Ann Lee"));
        assert!(!ann.contains("NICKNAME"), "{ann}");
        assert_eq!(ann.matches("N:;").count(), 1);
        assert_eq!(ann.matches("TEL:").count(), 1, "{ann}");
        assert_eq!(ann.matches("EMAIL:").count(), 1);
    }

    #[test]
    fn a_shared_landline_does_not_join_different_people() {
        let vcf = [
            card("FN:Ann|TEL:020 7946 0000"),
            card("FN:Bob|TEL:020 7946 0000"),
            card("FN:Cat|TEL:+44 20 7946 0000"),
        ]
        .concat();

        let (out, before, after) = merge_vcards(&vcf);

        assert_eq!((before, after), (3, 3));
        for name in ["FN:Ann", "FN:Bob", "FN:Cat"] {
            assert!(out.contains(name), "{out}");
        }
        assert!(!out.contains("NICKNAME"));
    }

    #[test]
    fn two_people_with_one_name_and_different_numbers_stay_apart() {
        let vcf = [
            card("FN:Alex|TEL:+1 555 010 0100"),
            card("FN:alex|TEL:+1 555 010 0200"),
        ]
        .concat();

        let (_, before, after) = merge_vcards(&vcf);

        assert_eq!((before, after), (2, 2));
    }

    #[test]
    fn two_people_sharing_one_number_stay_apart() {
        let vcf = [
            card("FN:Ann|TEL:020 7946 0000"),
            card("FN:Bob|TEL:020 7946 0000"),
        ]
        .concat();

        let (_, before, after) = merge_vcards(&vcf);

        assert_eq!((before, after), (2, 2));
    }

    #[test]
    fn two_cards_with_one_name_and_a_shared_number_merge() {
        let vcf = [
            card("FN:Alex|TEL:+1 555 010 0100"),
            card("FN:alex|TEL:5550100100|EMAIL:alex@x.com"),
        ]
        .concat();

        let (out, before, after) = merge_vcards(&vcf);

        assert_eq!((before, after), (2, 1));
        assert!(out.contains("EMAIL:alex@x.com"), "{out}");
    }

    #[test]
    fn a_card_with_no_name_first_does_not_take_the_merged_name() {
        // As the backup saves a contact with no name.
        let vcf = [
            card("FN:|N:;;;;|TEL:+1 555 010 0100"),
            card("FN:Ann|N:;Ann;;;|TEL:5550100100"),
        ]
        .concat();

        let (out, before, after) = merge_vcards(&vcf);

        assert_eq!((before, after), (2, 1));
        assert!(out.contains("\r\nFN:Ann\r\nN:;Ann;;;\r\n"), "{out}");
        assert!(!out.contains("FN:\r\n"), "{out}");
        assert!(!out.contains("NICKNAME"), "{out}");
    }

    #[test]
    fn a_shared_landline_joins_copies_of_one_person() {
        let vcf = [
            card("FN:Ann|TEL:020 7946 0000"),
            card("TEL:020 7946 0000|EMAIL:ann@x.com"),
            card("FN:ann|TEL:020 7946 0000"),
        ]
        .concat();

        let (_, before, after) = merge_vcards(&vcf);

        assert_eq!((before, after), (3, 1));
    }

    #[test]
    fn two_copies_of_one_person_merge_when_someone_else_shares_their_number() {
        let vcf = [
            card("FN:Ann|TEL:020 7946 0000"),
            card("FN:Bob|TEL:020 7946 0000|EMAIL:bob@x.com"),
            card("FN:Bob|TEL:020 7946 0000"),
        ]
        .concat();

        let (out, before, after) = merge_vcards(&vcf);

        assert_eq!((before, after), (3, 2), "{out}");
        assert_eq!(out.matches("FN:Bob").count(), 1, "{out}");
        assert!(out.contains("FN:Ann"), "{out}");
    }

    #[test]
    fn a_card_with_no_name_stays_apart_when_two_people_share_its_number() {
        let vcf = [
            card("FN:Ann|TEL:020 7946 0000"),
            card("FN:Bob|TEL:020 7946 0000"),
            card("TEL:020 7946 0000|EMAIL:someone@x.com"),
        ]
        .concat();

        let (out, before, after) = merge_vcards(&vcf);

        assert_eq!((before, after), (3, 3), "{out}");
    }

    #[test]
    fn a_card_with_no_name_still_joins_the_one_it_alone_shares_a_key_with() {
        let vcf = [
            card("FN:Ann|TEL:020 7946 0000|EMAIL:ann@x.com"),
            card("FN:Bob|TEL:020 7946 0000"),
            card("TEL:020 7946 0000|EMAIL:ann@x.com"),
        ]
        .concat();

        let (out, before, after) = merge_vcards(&vcf);

        assert_eq!((before, after), (3, 2), "{out}");
        assert_eq!(out.matches("FN:Ann").count(), 1, "{out}");
    }

    #[test]
    fn a_number_with_its_country_code_wins_over_the_same_number_without() {
        let vcf = [
            card("FN:Ann|TEL:555 010 0100"),
            card("FN:Ann|TEL:+1 555 010 0100"),
        ]
        .concat();

        let (out, before, after) = merge_vcards(&vcf);

        assert_eq!((before, after), (2, 1));
        assert!(out.contains("TEL:+1 555 010 0100\r\n"), "{out}");
        assert_eq!(out.matches("TEL:").count(), 1, "{out}");
    }

    #[test]
    fn numbers_in_two_countries_with_the_same_last_digits_are_both_kept() {
        let vcf = [
            card("FN:Ann|TEL:+1 555 010 0100"),
            card("FN:Ann|TEL:+44 555 010 0100"),
        ]
        .concat();

        let (out, ..) = merge_vcards(&vcf);

        assert!(out.contains("TEL:+1 555 010 0100\r\n"), "{out}");
        assert!(out.contains("TEL:+44 555 010 0100\r\n"), "{out}");
    }

    #[test]
    fn a_filled_in_structured_name_wins_over_a_blank_one() {
        let vcf = [
            card("FN:Ann Lee|N:;;;;|TEL:5550100100"),
            card("FN:Ann Lee|N:Lee;Ann;;;|TEL:5550100100"),
        ]
        .concat();

        let (out, before, after) = merge_vcards(&vcf);

        assert_eq!((before, after), (2, 1));
        assert!(out.contains("\r\nN:Lee;Ann;;;\r\n"), "{out}");
        assert!(!out.contains("N:;;;;"), "{out}");
    }

    #[test]
    fn an_ambiguous_key_joins_only_copies_of_one_name() {
        let vcf = [
            card("FN:Ann|TEL:020 7946 0000"),
            card("FN:Bob|TEL:020 7946 0000"),
            card("FN:ann|TEL:020 7946 0000"),
            card("TEL:020 7946 0000"),
            card("FN:Ann|FN:Alice|TEL:020 7946 0000"),
            card("FN:Bob|TEL:020 7946 0000"),
        ]
        .concat();

        let (out, before, after) = merge_vcards(&vcf);

        assert_eq!((before, after), (6, 4), "{out}");
        let groups: Vec<&str> = out
            .split("END:VCARD\r\n")
            .filter(|g| !g.is_empty())
            .collect();
        assert_eq!(groups.len(), 4, "{out}");
        assert!(groups[0].contains("FN:Ann") && !groups[0].contains("NICKNAME"));
        assert!(groups[1].contains("FN:Bob") && !groups[1].contains("NICKNAME"));
        assert!(groups[2].contains("TEL:020 7946 0000") && !groups[2].contains("FN:"));
        assert!(groups[3].contains("FN:Ann") && groups[3].contains("NICKNAME:Alice"));
    }

    #[test]
    fn a_blank_card_joins_a_key_only_one_name_uses() {
        let vcf = [
            card("FN:Ann|TEL:020 7946 0000"),
            card("TEL:020 7946 0000"),
            card("FN:ann|TEL:020 7946 0000"),
            card("TEL:020 7946 0001"),
            card("FN:Bob|TEL:020 7946 0001"),
            card("FN:Cat|TEL:020 7946 0001"),
        ]
        .concat();

        let (out, before, after) = merge_vcards(&vcf);

        assert_eq!((before, after), (6, 4), "{out}");
        let groups: Vec<&str> = out
            .split("END:VCARD\r\n")
            .filter(|g| !g.is_empty())
            .collect();
        assert!(groups[0].contains("FN:Ann") && groups[0].contains("TEL:020 7946 0000"));
        assert!(groups[1].contains("TEL:020 7946 0001") && !groups[1].contains("FN:"));
        assert!(groups[2].contains("FN:Bob"));
        assert!(groups[3].contains("FN:Cat"));
    }

    #[test]
    fn chained_matches_keep_prior_joins_and_the_lowest_root() {
        let vcf = [
            card("FN:Ann|EMAIL:chain@x.com"),
            card("FN:Ann|TEL:1111111"),
            card("FN:Ann|TEL:1111111|EMAIL:chain@x.com"),
            card("FN:ann|TEL:1111111"),
        ]
        .concat();

        let (out, before, after) = merge_vcards(&vcf);
        assert_eq!((before, after), (4, 1), "{out}");

        let vcf = [
            card("FN:Ann|EMAIL:a@x.com"),
            card("FN:Ann|EMAIL:a@x.com|TEL:2222222"),
            card("FN:Bob|TEL:2222222"),
            card("FN:ann|TEL:2222222"),
        ]
        .concat();

        let (out, before, after) = merge_vcards(&vcf);
        assert_eq!((before, after), (4, 2), "{out}");
        let groups: Vec<&str> = out
            .split("END:VCARD\r\n")
            .filter(|g| !g.is_empty())
            .collect();
        assert!(groups[0].contains("FN:Ann") && groups[0].contains("EMAIL:a@x.com"));
        assert!(groups[1].contains("FN:Bob"));
    }

    #[test]
    fn long_lines_are_folded_at_75_bytes_without_splitting_a_letter() {
        let note = format!("NOTE:{}", "é".repeat(60));
        let vcf = card(&format!("FN:Ann|{note}"));

        let (out, ..) = merge_vcards(&vcf);

        for line in out.split("\r\n") {
            assert!(line.len() <= 75, "{} bytes: {line}", line.len());
        }
        // Read back, the note is whole again.
        assert!(cards(&out)[0].contains(&note), "{out}");
    }

    #[test]
    fn keeps_folded_lines_whole() {
        let vcf = "BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Ann\r\nNOTE:a long\r\n  note\r\nEND:VCARD\r\n";
        let (out, ..) = merge_vcards(vcf);
        assert!(out.contains("NOTE:a long note\r\n"), "{out}");
    }

    #[test]
    fn lines_between_cards_join_no_card() {
        let vcf = format!(
            "{}\r\n\r\nNOTE:stray\r\n{}",
            card("FN:Ann|TEL:5551234567"),
            card("FN:Ann|EMAIL:ann@example.com")
        );
        assert_eq!(
            cards(&vcf),
            [
                vec!["FN:Ann".to_string(), "TEL:5551234567".into()],
                vec!["FN:Ann".to_string(), "EMAIL:ann@example.com".into()]
            ]
        );
        let (out, ..) = merge_vcards(&vcf);
        assert!(!out.contains("stray") && !out.contains("\r\n\r\n"), "{out}");
    }

    /// Timing runs: `cargo speed`.
    mod speed {
        use super::*;
        use std::time::Instant;

        /// 50,000 cards: ten office numbers shared by 5,000 cards each, with 250 names per
        /// office, and a control where every card has its own name and number.
        #[test]
        #[ignore = "timing run"]
        fn merge_vcards_of_50_000_cards() {
            let mut shared = String::new();
            let mut unique = String::new();
            for office in 0..10 {
                let number = format!("TEL:+1 555 010 {:04}", 100 + office);
                for n in 0..5_000 {
                    shared += &card(&format!("FN:Office {office} Person {}|{number}", n % 250));
                    unique += &card(&format!(
                        "FN:Unique {office} {n}|TEL:+1 555 020 {:05}",
                        office * 5_000 + n
                    ));
                }
            }

            let started = Instant::now();
            let (_, before, after) = merge_vcards(&shared);
            let shared_took = started.elapsed();
            assert_eq!((before, after), (50_000, 2_500));

            let started = Instant::now();
            let (_, before, after) = merge_vcards(&unique);
            let unique_took = started.elapsed();
            assert_eq!((before, after), (50_000, 50_000));

            println!("vcards: 50,000 shared in {shared_took:?}, 50,000 unique in {unique_took:?}");
        }
    }
}
