//! An Apple backup turned into this app's backup folder: contacts, messages, calls and calendar
//! in `data/` in the forms an Android backup saves, attachments in `data/mms`, notes and voice
//! memos as files. Every file goes through the run's history record, and is sealed when the
//! backup has a password.

use super::manifest::Opened;
use super::{calendar, calls, contacts, media, messages, notes};
use crate::backup::keep_bytes;
use crate::disk::{BackupRel, BackupRoot, safe_name};
use crate::job::{JobError, Msg, stopped};
use crate::library::Recorder;
use crate::password::crypt;
use crate::store;
use crate::words::{and_list, count};
use std::collections::BTreeSet;
use std::io::Read;
use std::path::{Path, PathBuf};

/// What saving an Apple backup's personal data did.
#[derive(Debug, Default)]
pub struct Saved {
    /// Files written this time, for the checksums.
    pub written: Vec<PathBuf>,
    /// Every file the run looked at, new or unchanged.
    pub held: Vec<PathBuf>,
    /// One line on what was saved, for the report.
    pub saved: String,
    /// What could not be read or saved, each as a sentence saying what to do.
    pub problems: Vec<String>,
    /// How many of each kind, for the summary.
    pub contacts: usize,
    pub texts: usize,
    pub pictures: usize,
    pub calls: usize,
    pub events: usize,
    pub notes: usize,
    pub voice_memos: usize,
}

fn rel(text: &str) -> Option<BackupRel> {
    BackupRel::new(text)
}

/// What `from` reads, saved at `path` through `rec`, sealed when the backup protects it. A copy
/// there already holding `size` plain bytes is left as it is. Says where the file is and
/// whether it was written.
pub(crate) fn keep_stream(
    rec: &Recorder,
    path: &Path,
    from: &mut dyn Read,
    size: Option<u64>,
) -> std::io::Result<(PathBuf, bool)> {
    let key = rec.seal_for(path);
    let target = match key {
        Some(_) => crypt::sealed_path(path),
        None => path.to_path_buf(),
    };
    if let (Some(size), Ok(meta)) = (size, std::fs::metadata(&target))
        && store::plain_size(&target, meta.len()) == Some(size)
    {
        return Ok((target, false));
    }
    let existed = target.exists();
    let (staged, target, _) = store::stage_stream(from, path, key)?;
    // A plain copy left from before the password moves aside too, so only one copy is latest.
    let aside = key.is_some().then_some(path);
    rec.replace(&target, aside, || staged.commit())?;
    if !existed {
        rec.added(&target, std::fs::metadata(&target).map_or(0, |m| m.len()));
    }
    Ok((target, true))
}

struct Saving<'a> {
    root: &'a Path,
    rec: &'a Recorder,
    out: Saved,
}

impl Saving<'_> {
    fn text(&mut self, rel_text: &str, text: &str) {
        let Some(at) = rel(rel_text) else { return };
        let path = self.root.at(&at);
        match keep_bytes(self.rec, &path, text.as_bytes()) {
            Ok((saved, written)) => {
                if written {
                    self.out.written.push(saved.clone());
                }
                self.out.held.push(saved);
            }
            Err(e) => self.out.problems.push(format!(
                "{} could not be saved ({e}). Free up space or close any program using the backup, then back up again.",
                path.display()
            )),
        }
    }

    fn stream(&mut self, at: &BackupRel, from: &mut dyn Read, size: Option<u64>) -> bool {
        let path = self.root.at(at);
        match keep_stream(self.rec, &path, from, size) {
            Ok((saved, written)) => {
                if written {
                    self.out.written.push(saved.clone());
                }
                self.out.held.push(saved);
                true
            }
            Err(e) => {
                self.out
                    .problems
                    .push(format!("{} could not be saved ({e}).", path.display()));
                false
            }
        }
    }
}

/// Saves the personal data of `backup` into the backup folder `root`, recorded by `rec`.
/// Err only when Stop was pressed; anything that could not be read is said in the problems.
pub fn save_into(
    backup: &Opened,
    root: &Path,
    rec: &Recorder,
    report: &dyn Fn(Msg),
) -> Result<Saved, JobError> {
    let mut s = Saving {
        root,
        rec,
        out: Saved::default(),
    };
    let step = |done: usize, line: &str| {
        report(Msg::Step {
            done,
            total: 6,
            line: line.into(),
        });
    };
    let read_problem = |what: &str, why: String| {
        format!("The iPhone's {what} could not be read ({why}), so they were not saved this time.")
    };

    step(0, "Saving contacts…");
    match backup.database(contacts::DOMAIN, contacts::BOOK) {
        Ok(Some(book)) => {
            let images = backup
                .database(contacts::DOMAIN, contacts::IMAGES)
                .ok()
                .flatten();
            match contacts::read(&book, images.as_ref()) {
                Ok(found) => {
                    s.out.contacts = found.len();
                    s.text("data/contacts.txt", &contacts::rows_text(&found));
                    s.text("data/contacts.vcf", &contacts::vcard(&found));
                }
                Err(e) => s.out.problems.push(read_problem("contacts", e)),
            }
        }
        Ok(None) => {}
        Err(e) => s.out.problems.push(read_problem("contacts", e)),
    }
    if stopped() {
        return Err(JobError::Stopped);
    }

    step(1, "Saving messages…");
    match backup.database(messages::DOMAIN, messages::DATABASE) {
        Ok(Some(db)) => match messages::read(&db) {
            Ok(found) => {
                s.out.texts = found.texts;
                s.out.pictures = found.pictures;
                s.text("data/sms.txt", &found.sms);
                s.text("data/mms.txt", &found.mms);
                let mut saved = Vec::new();
                let mut missing = 0usize;
                for a in &found.attachments {
                    if stopped() {
                        return Err(JobError::Stopped);
                    }
                    let entry = backup.find(messages::ATTACHMENTS_DOMAIN, &a.path);
                    let Some((entry, at)) =
                        entry.zip(rel(&format!("data/mms/{}", a.file)))
                    else {
                        missing = missing.saturating_add(1);
                        continue;
                    };
                    let size = entry.size;
                    let ok = backup
                        .reader(&entry)
                        .map(|mut r| s.stream(&at, &mut r, size))
                        .unwrap_or(false);
                    if ok {
                        saved.push((a, size.unwrap_or(0)));
                    } else {
                        missing = missing.saturating_add(1);
                    }
                }
                if !found.attachments.is_empty() {
                    s.text(
                        &format!("data/mms/{}", crate::backup::MMS_PARTS),
                        &messages::parts_list(&saved),
                    );
                }
                if missing > 0 {
                    s.out.problems.push(format!(
                        "{} message attachments were not in the iPhone backup or could not be read; their messages are saved without them. Attachments kept only in iCloud are not in a backup.",
                        count(missing)
                    ));
                }
            }
            Err(e) => s.out.problems.push(read_problem("messages", e)),
        },
        Ok(None) => s.out.problems.push(
            "The iPhone backup holds no messages. If Messages in iCloud is on, they are kept in iCloud, not in a backup: turn it off on the iPhone (Settings, your name, iCloud, Messages) and let it download them, then back up again.".into(),
        ),
        Err(e) => s.out.problems.push(read_problem("messages", e)),
    }
    if stopped() {
        return Err(JobError::Stopped);
    }

    step(2, "Saving call history…");
    match backup.database(calls::DOMAIN, calls::DATABASE) {
        Ok(Some(db)) => match calls::read(&db) {
            Ok((text, n)) => {
                s.out.calls = n;
                s.text("data/call_log.txt", &text);
            }
            Err(e) => s.out.problems.push(read_problem("call history", e)),
        },
        Ok(None) if !backup.info().encrypted => s.out.problems.push(
            "Call history is only in an encrypted iPhone backup. Turn on \"Include call history\" and back up again to save it.".into(),
        ),
        Ok(None) => {}
        Err(e) => s.out.problems.push(read_problem("call history", e)),
    }

    step(3, "Saving the calendar…");
    match backup.database(calendar::DOMAIN, calendar::DATABASE) {
        Ok(Some(db)) => match calendar::read(&db) {
            Ok((text, n)) => {
                s.out.events = n;
                s.text("data/calendar.txt", &text);
            }
            Err(e) => s.out.problems.push(read_problem("calendar", e)),
        },
        Ok(None) => {}
        Err(e) => s.out.problems.push(read_problem("calendar", e)),
    }
    if stopped() {
        return Err(JobError::Stopped);
    }

    step(4, "Saving notes…");
    match backup.database(notes::DOMAIN, notes::DATABASE) {
        Ok(Some(db)) => match notes::read(&db) {
            Ok(found) => {
                let mut used = BTreeSet::new();
                for note in &found.notes {
                    let base = safe_name(note.title.chars().take(80).collect::<String>().trim());
                    let mut name = format!("{base}.txt");
                    let mut n = 2;
                    while !used.insert(name.to_lowercase()) {
                        name = format!("{base} ({n}).txt");
                        n += 1;
                    }
                    s.text(&format!("files/Notes/{}", safe_name(&name)), &note.text);
                }
                s.out.notes = found.notes.len();
                if found.locked > 0 {
                    s.out.problems.push(format!(
                        "{} locked notes were left out: they open only with their own password, on the iPhone.",
                        count(found.locked)
                    ));
                }
            }
            Err(e) => s.out.problems.push(read_problem("notes", e)),
        },
        Ok(None) => {}
        Err(e) => s.out.problems.push(read_problem("notes", e)),
    }

    step(5, "Saving voice memos…");
    for (entry, name) in media::voice_memos(backup) {
        if stopped() {
            return Err(JobError::Stopped);
        }
        let Some(at) = rel(&format!("files/Voice memos/{name}")) else {
            continue;
        };
        let size = entry.size;
        match backup.reader(&entry) {
            Ok(mut r) => {
                if s.stream(&at, &mut r, size) {
                    s.out.voice_memos = s.out.voice_memos.saturating_add(1);
                }
            }
            Err(e) => s
                .out
                .problems
                .push(format!("A voice memo could not be read ({e}).")),
        }
    }
    step(6, "Saved.");

    let o = &s.out;
    let parts: Vec<String> = [
        (o.contacts, "contact", "contacts"),
        (o.texts, "text", "texts"),
        (o.pictures, "picture message", "picture messages"),
        (o.calls, "call", "calls"),
        (o.events, "calendar event", "calendar events"),
        (o.notes, "note", "notes"),
        (o.voice_memos, "voice memo", "voice memos"),
    ]
    .into_iter()
    .filter(|(n, ..)| *n > 0)
    .map(|(n, one, many)| format!("{} {}", count(n), if n == 1 { one } else { many }))
    .collect();
    s.out.saved = if parts.is_empty() {
        "No contacts, messages, calls, calendar, notes or voice memos were in the iPhone backup."
            .into()
    } else {
        format!("Saved from the iPhone: {}.", and_list(&parts))
    };
    Ok(s.out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apple_backup::contacts::make::BOOK_SQL;
    use crate::apple_backup::manifest::make::Built;
    use crate::apple_backup::messages::make::SMS_SQL;
    use crate::apple_backup::notes::make::{NOTES_SQL, stored};

    fn apple(dir: &Path, password: Option<&str>) -> PathBuf {
        let mut notes = rusqlite::Connection::open_in_memory().unwrap();
        notes.execute_batch(NOTES_SQL).unwrap();
        notes
            .execute(
                "INSERT INTO ZICNOTEDATA (ZNOTE, ZDATA) VALUES (1, ?1)",
                [stored("milk")],
            )
            .unwrap();
        let notes_db = notes.serialize("main").unwrap().to_vec();
        Built::new(dir, password)
            .database(contacts::DOMAIN, contacts::BOOK, BOOK_SQL)
            .database(messages::DOMAIN, messages::DATABASE, SMS_SQL)
            .file(
                messages::ATTACHMENTS_DOMAIN,
                "Library/SMS/Attachments/ab/12/G1/IMG_0001.HEIC",
                b"heic!",
            )
            .file(notes::DOMAIN, notes::DATABASE, &notes_db)
            .file(
                "AppDomainGroup-group.com.apple.VoiceMemos.shared",
                "Recordings/memo.m4a",
                b"audio",
            )
            .write()
    }

    fn save(apple_folder: &Path, password: Option<&str>, root: &Path) -> Saved {
        let backup = Opened::open(apple_folder, password).unwrap();
        let rec = Recorder::start(root, "test").unwrap();
        let saved = save_into(&backup, root, &rec, &|_| {}).unwrap();
        assert!(rec.finish().is_none());
        saved
    }

    #[test]
    fn everything_lands_where_the_read_page_finds_it() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("iPhone");
        std::fs::create_dir(&root).unwrap();

        let saved = save(&apple(dir.path(), None), None, &root);

        assert_eq!(saved.contacts, 2);
        assert_eq!((saved.texts, saved.pictures), (2, 1));
        assert_eq!((saved.notes, saved.voice_memos), (1, 1));
        assert_eq!(
            std::fs::read(root.join("data/mms/2_IMG_0001.HEIC")).unwrap(),
            b"heic!"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("files/Notes/Shopping.txt")).unwrap(),
            "milk"
        );
        assert!(root.join("files/Voice memos/memo.m4a").is_file());
        let book = crate::export::book_as_of(&root, None).unwrap();
        assert_eq!(book.contacts.len(), 2);
        assert_eq!(book.threads.len(), 2);
        let pictures: usize = book
            .threads
            .iter()
            .flat_map(|t| &t.messages)
            .filter(|m| !m.files.is_empty())
            .count();
        assert_eq!(pictures, 1, "the photo is shown with its message");
        assert!(
            saved
                .saved
                .starts_with("Saved from the iPhone: 2 contacts, 2 texts"),
            "{}",
            saved.saved
        );
        assert!(
            saved
                .problems
                .iter()
                .any(|p| p.contains("Call history is only in an encrypted"))
        );
    }

    #[test]
    fn an_encrypted_backup_saves_the_same() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("iPhone");
        std::fs::create_dir(&root).unwrap();

        let saved = save(&apple(dir.path(), Some("pw")), Some("pw"), &root);

        assert_eq!(saved.contacts, 2);
        assert_eq!(
            std::fs::read(root.join("files/Voice memos/memo.m4a")).unwrap(),
            b"audio"
        );
        assert!(!saved.problems.iter().any(|p| p.contains("Call history")));
    }

    #[test]
    fn a_second_run_writes_only_what_changed() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("iPhone");
        std::fs::create_dir(&root).unwrap();
        let folder = apple(dir.path(), None);
        save(&folder, None, &root);

        let again = save(&folder, None, &root);

        assert!(again.written.is_empty(), "{:?}", again.written);
        assert!(!again.held.is_empty());
    }
}
