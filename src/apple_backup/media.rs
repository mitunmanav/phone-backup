//! Voice memos in an Apple backup: where the Voice Memos app keeps them, and the names the owner
//! gave them.

use super::manifest::{Entry, Opened};
use std::collections::{BTreeMap, BTreeSet};

/// iOS 14 and later.
const SHARED: &str = "AppDomainGroup-group.com.apple.VoiceMemos.shared";
/// Older iOS.
const OLD: &str = "MediaDomain";

/// Each voice memo in the backup, with the file name it is saved under in `files/Voice memos`:
/// the name given in the app when there is one, else the recording's own name. Names are made
/// safe and never repeat.
pub(crate) fn voice_memos(backup: &Opened) -> Vec<(Entry, String)> {
    let mut titles: BTreeMap<String, String> = BTreeMap::new();
    if let Ok(Some(db)) = backup.database(SHARED, "Recordings/CloudRecordings.db")
        && let Ok(mut q) = db.prepare("SELECT ZPATH, ZCUSTOMLABEL FROM ZCLOUDRECORDING")
    {
        let found = q.query_map([], |r| {
            Ok((
                r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                r.get::<_, Option<String>>(1)?.unwrap_or_default(),
            ))
        });
        for (path, label) in found.into_iter().flatten().flatten() {
            let file = path.rsplit('/').next().unwrap_or_default().to_string();
            if !file.is_empty() && !label.trim().is_empty() {
                titles.insert(file, label.trim().to_string());
            }
        }
    }
    let mut found = backup.find_under(SHARED, "Recordings/");
    found.extend(backup.find_under(OLD, "Media/Recordings/"));
    let mut used = BTreeSet::new();
    found
        .into_iter()
        .filter(|e| {
            let lower = e.path.to_ascii_lowercase();
            lower.ends_with(".m4a") || lower.ends_with(".qta") || lower.ends_with(".caf")
        })
        .map(|e| {
            let own = e.path.rsplit('/').next().unwrap_or("memo.m4a").to_string();
            let ext = own.rsplit_once('.').map_or("m4a", |(_, x)| x).to_string();
            let base = titles.get(&own).map_or_else(
                || own.trim_end_matches(&format!(".{ext}")).to_string(),
                Clone::clone,
            );
            let mut name = crate::disk::safe_name(&format!("{base}.{ext}"));
            let mut n = 2;
            while !used.insert(name.to_lowercase()) {
                name = crate::disk::safe_name(&format!("{base} ({n}).{ext}"));
                n += 1;
            }
            (e, name)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apple_backup::manifest::make::Built;

    #[test]
    fn memos_keep_the_names_given_in_the_app() {
        let dir = tempfile::tempdir().unwrap();
        let folder = Built::new(dir.path(), None)
            .file(SHARED, "Recordings/20260101 101010.m4a", b"a")
            .file(SHARED, "Recordings/20260102 101010.m4a", b"b")
            .file(OLD, "Media/Recordings/old.m4a", b"c")
            .file(SHARED, "Recordings/notes.txt", b"d")
            .database(
                SHARED,
                "Recordings/CloudRecordings.db",
                "CREATE TABLE ZCLOUDRECORDING (ZPATH TEXT, ZCUSTOMLABEL TEXT);
                 INSERT INTO ZCLOUDRECORDING VALUES ('/x/20260101 101010.m4a', 'Lecture: week 1');",
            )
            .write();
        let backup = Opened::open(&folder, None).unwrap();

        let names: Vec<String> = voice_memos(&backup).into_iter().map(|(_, n)| n).collect();

        assert_eq!(
            names,
            ["Lecture_ week 1.m4a", "20260102 101010.m4a", "old.m4a"]
        );
    }
}
