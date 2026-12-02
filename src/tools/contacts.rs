//! Merging duplicate contacts into a second contacts file, and undoing it.

use crate::{password, store, words};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Writes `data/contacts-merged.vcf` with contacts of the same name, phone number or email
/// merged into one. `contacts.vcf` is left as it is, so deleting the merged file undoes it.
pub fn merge_contacts(folder: &Path) -> Result<String, String> {
    let src = folder.join("data").join("contacts.vcf");
    let text = match store::read_file(&src) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => return Err(e.to_string()),
        Err(_) => {
            return Err(
                "This backup has no contacts.vcf. Back up with contacts ticked first.".into(),
            );
        }
    };
    let (merged, before, after) = merge_vcards(&text);
    let out = folder.join("data").join(MERGED);
    // A copy left from before the backup had a password goes, so only one is there.
    let _ = fs::remove_file(crypt_or_plain_other(&out));
    store::write_file(folder, &out, merged.as_bytes())
        .map_err(|e| format!("Cannot save {MERGED}: {e}"))?;
    Ok(if before == after {
        format!(
            "No duplicates among {} contacts. {MERGED} is a plain copy.",
            words::count(before)
        )
    } else {
        format!(
            "Merged {} contacts into {}, saved as {MERGED} next to contacts.vcf. The original is unchanged.",
            words::count(before),
            words::count(after)
        )
    })
}

pub const MERGED: &str = "contacts-merged.vcf";

/// The merged contacts file of the other kind: the sealed copy if the backup now writes plain
/// files, else the plain one. Both are removed by Undo.
fn crypt_or_plain_other(out: &Path) -> PathBuf {
    match store::stored(out) {
        Some(p) if store::is_sealed(&p) => out.to_path_buf(),
        _ => password::crypt::sealed_path(out),
    }
}

/// Removes the merged contacts file, plain or sealed.
pub fn unmerge_contacts(folder: &Path) -> Result<String, String> {
    let out = folder.join("data").join(MERGED);
    let at = store::stored(&out).ok_or_else(|| format!("{MERGED} is already gone."))?;
    fs::remove_file(&at).map_err(|e| format!("Cannot remove {MERGED}: {e}"))?;
    Ok(format!("Removed {MERGED}. contacts.vcf was never changed."))
}

/// Merges vCards that share a name, a phone number (last 10 digits) or an email. Returns the
/// merged file and the number of cards before and after.
fn merge_vcards(text: &str) -> (String, usize, usize) {
    // Unfold continuation lines, then split into cards of property lines.
    let mut cards: Vec<Vec<String>> = Vec::new();
    let mut lines: Vec<String> = Vec::new();
    for raw in text.lines() {
        match raw.strip_prefix([' ', '\t']) {
            Some(more) if !lines.is_empty() => lines.last_mut().unwrap().push_str(more),
            _ => lines.push(raw.to_string()),
        }
    }
    for line in lines {
        let upper = line.to_ascii_uppercase();
        if upper == "BEGIN:VCARD" {
            cards.push(Vec::new());
        } else if upper != "END:VCARD"
            && !upper.starts_with("VERSION:")
            && let Some(card) = cards.last_mut()
        {
            card.push(line);
        }
    }
    // What makes two lines the same: phone numbers by their digits, emails and names in any case.
    let key = |line: &str| -> Option<String> {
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
    };
    // Union-find over cards that share any key.
    let mut parent: Vec<usize> = (0..cards.len()).collect();
    fn root(p: &mut [usize], mut i: usize) -> usize {
        while p[i] != i {
            p[i] = p[p[i]];
            i = p[i];
        }
        i
    }
    let mut owner: HashMap<String, usize> = HashMap::new();
    for (i, card) in cards.iter().enumerate() {
        for k in card.iter().filter_map(|l| key(l)) {
            let j = *owner.entry(k).or_insert(i);
            let (a, b) = (root(&mut parent, i), root(&mut parent, j));
            parent[a.max(b)] = a.min(b);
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
    let mut out = String::new();
    for group in &groups {
        let mut seen = std::collections::HashSet::new();
        let mut has = |prop: &str| !seen.insert(prop.to_string());
        out += "BEGIN:VCARD\r\nVERSION:3.0\r\n";
        for line in group.iter().flat_map(|&i| &cards[i]) {
            let prop = line
                .split([':', ';'])
                .next()
                .unwrap_or("")
                .to_ascii_uppercase();
            // One name per card: the first card's.
            let dup = match prop.as_str() {
                "FN" | "N" => has(&prop),
                _ => has(&key(line).unwrap_or_else(|| line.clone())),
            };
            if !dup {
                out += line;
                out += "\r\n";
            }
        }
        out += "END:VCARD\r\n";
    }
    (out, cards.len(), groups.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_contacts_of_a_protected_backup_sealed() {
        let f = std::env::temp_dir().join(format!("pb-merge-vcf-{}", std::process::id()));
        let _ = fs::remove_dir_all(&f);
        fs::create_dir_all(f.join("data")).unwrap();
        password::set_password(&f, "pw", password::Scope::Data).unwrap();
        let card = "BEGIN:VCARD\nVERSION:3.0\nFN:Ann\nTEL:+15550100\nEND:VCARD\n";
        store::write_file(&f, &f.join("data/contacts.vcf"), card.repeat(2).as_bytes()).unwrap();
        let said = merge_contacts(&f).unwrap();
        assert!(said.starts_with("Merged 2 contacts into 1"), "{said}");
        let out = f.join("data").join(MERGED);
        assert!(!out.exists());
        assert!(store::read_text(&out).unwrap().contains("FN:Ann"));
        assert!(unmerge_contacts(&f).unwrap().starts_with("Removed"));
        assert!(store::stored(&out).is_none());
        password::forget(&f);
        assert!(merge_contacts(&f).unwrap_err().contains("password"));
        let _ = fs::remove_dir_all(&f);
    }

    #[test]
    fn merges_contacts_by_name_number_or_email() {
        let vcf = "BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Ann Lee\r\nN:;Ann Lee;;;\r\nTEL:+1 555 010 0100\r\nEND:VCARD\r\n\
BEGIN:VCARD\r\nVERSION:3.0\r\nFN:ann lee\r\nTEL:5550100100\r\nEMAIL:ann@x.com\r\nEND:VCARD\r\n\
BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Annie\r\nEMAIL:ANN@x.com\r\nTEL:911\r\nEND:VCARD\r\n\
BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Bob\r\nTEL:911\r\nEND:VCARD\r\n\
BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Cat\r\nEMAIL:\r\nEND:VCARD\r\n\
BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Dan\r\nEMAIL: \r\nEND:VCARD\r\n";
        let (out, before, after) = merge_vcards(vcf);
        // An empty email joins nobody.
        assert_eq!((before, after), (6, 4));
        assert_eq!(out.matches("BEGIN:VCARD").count(), 4);
        // One name and one copy of each number and email in the merged card.
        let ann = out.split("END:VCARD").next().unwrap();
        assert_eq!(ann.matches("FN:").count(), 1);
        assert!(ann.contains("FN:Ann Lee"));
        assert_eq!(ann.matches("TEL:").count(), 2, "{ann}"); // the long number once, 911 once
        assert_eq!(ann.matches("EMAIL:").count(), 1);
    }
}
