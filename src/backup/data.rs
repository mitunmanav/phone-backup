//! Saving personal data during a backup: messages, MMS attachments and contacts.

use crate::backup::adb::{complete, ended, listed};
use crate::disk::{Staged, safe_name, write_whole};
use crate::library::Recorder;
use crate::password::crypt;
use crate::phone::{adb, interrupted, run, shell};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

/// Saves one of the personal data files, sealed when the backup's password protects it.
/// Unchanged text is left as it is; changed text first moves the older copy into the run's
/// history. Written whole to a staging file first, so a full disk never leaves half a file in
/// its place. Returns where the file is.
pub fn keep_data(rec: &Recorder, path: &Path, text: &str) -> std::io::Result<PathBuf> {
    let key = rec.seal_for(path);
    let target = match key {
        Some(_) => crypt::sealed_path(path),
        None => path.to_path_buf(),
    };
    let old = fs::read(&target).ok();
    // A sealed copy differs on every write, so the text inside it is compared.
    let same = match (key, &old) {
        (_, None) => false,
        (None, Some(old)) => old == text.as_bytes(),
        (Some(k), Some(old)) => {
            crypt::decrypt_bytes(k, old).is_ok_and(|o| o.as_slice() == text.as_bytes())
        }
    };
    if same {
        return Ok(target);
    }
    let bytes = match key {
        Some(k) => crypt::encrypt_bytes(k, text.as_bytes()),
        None => text.as_bytes().to_vec(),
    };
    if let Some(dir) = target.parent() {
        fs::create_dir_all(dir)?;
    }
    // Dropped on any error below, which removes it and leaves the older copy in place.
    let mut staged = Staged::new(&target)?;
    staged.file()?.write_all(&bytes)?;
    rec.keep_old(&target)?;
    // A plain copy left from before the password moves aside too, so only one copy is latest.
    if key.is_some() && path.exists() {
        rec.move_old(path)?;
    }
    staged.commit()?;
    if old.is_none() {
        rec.added(&target, bytes.len() as u64);
    }
    Ok(target)
}

/// What saving the picture message attachments did.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Attachments {
    /// Files written this time.
    pub(crate) written: Vec<PathBuf>,
    /// Every attachment file the backup holds, new or from earlier runs.
    pub(crate) held: Vec<PathBuf>,
    /// False when one could not be read from the phone or written here.
    pub(crate) all_saved: bool,
    /// Set when Stop or an unplug ended the reading.
    pub(crate) stop: Option<&'static str>,
}

/// Saves the pictures, videos and other files sent in picture messages as `<part id>_<name>`.
pub(crate) fn mms_attachments(serial: &str, dir: &Path, seal: Option<&crypt::Key>) -> Attachments {
    let parts = shell(
        serial,
        &ended("content query --uri content://mms/part --projection _id:ct:cl"),
    );
    let read = |id: u64| {
        let mut c = adb();
        c.args(["-s", serial, "exec-out", &read_part(id)]);
        let bytes = run(c);
        // Stop or an unplug cuts the read short; a short file would be kept for good.
        match interrupted(serial) {
            Some(why) => Err(why),
            None => Ok(bytes),
        }
    };
    save_attachments(&parts, dir, seal, &read)
}

/// What follows an attachment's bytes when [`read_part`] read it to the end and the phone printed
/// no error.
const READ_END: &[u8] = b"\n__pb_read=0\n";

/// The shell line that prints the bytes of picture message part `id`, then a line saying
/// whether the phone printed an error. `content read` says nothing when it fails partway, and
/// `exec-out` mixes its error text into the bytes, so the phone looks at that text itself.
fn read_part(id: u64) -> String {
    format!(
        "{{ e=$(content read --uri content://mms/part/{id} 2>&1 >&3); }} 3>&1; case \"$e\" in *Exception*|*Error*) r=1;; *) r=0;; esac; printf '\\n__pb_read=%s\\n' $r"
    )
}

/// The attachment's own bytes from what [`read_part`] printed; None when the end line is
/// missing (the read was cut short) or says the phone printed an error.
fn split_trailer(said: &[u8]) -> Option<&[u8]> {
    said.strip_suffix(READ_END)
}

/// Words `content read` prints instead of the file when it fails. `exec-out` passes them on as
/// if they were the file.
const READ_FAILED: [&[u8]; 3] = [
    b"Error while accessing provider",
    b"java.lang.",
    b"Exception in thread",
];

/// [`mms_attachments`] for a `content query` listing of parts made by [`ended`], with `read`
/// getting a part's bytes from the phone, or why the job must end. A listing that did not end
/// well, or a row in it that does not read as a part, keeps `all_saved` false.
fn save_attachments(
    parts: &str,
    dir: &Path,
    seal: Option<&crypt::Key>,
    read: &dyn Fn(u64) -> Result<Vec<u8>, &'static str>,
) -> Attachments {
    let mut out = Attachments {
        all_saved: true,
        ..Attachments::default()
    };
    let Some(parts) = complete(parts).filter(|p| listed(p)) else {
        out.all_saved = false;
        return out;
    };
    for row in parts.lines() {
        let (id, name) = match mms_part(row) {
            PartRow::File(id, name) => (id, name),
            PartRow::Skipped => continue,
            PartRow::Unreadable => {
                out.all_saved = false;
                continue;
            }
        };
        let plain = dir.join(safe_name(&format!("{id}_{name}")));
        let sealed = crypt::sealed_path(&plain);
        let file = if seal.is_some() { &sealed } else { &plain };
        // A part never changes once saved, so only new ones are read, sealed or not. An empty
        // file is read again: it may have been a failed read from an older version.
        if let Some(there) = [&plain, &sealed]
            .into_iter()
            .find(|f| fs::metadata(f).is_ok_and(|m| m.len() > 0))
        {
            out.held.push(there.clone());
            continue;
        }
        let said = match read(id) {
            Ok(said) => said,
            Err(why) => {
                out.stop = Some(why);
                return out;
            }
        };
        let Some(bytes) =
            split_trailer(&said).filter(|b| !READ_FAILED.iter().any(|e| b.starts_with(e)))
        else {
            out.all_saved = false;
            continue;
        };
        let bytes = match seal {
            Some(k) => crypt::encrypt_bytes(k, bytes),
            None => bytes.to_vec(),
        };
        // An empty part is saved too: picture messages can hold an empty file.
        let same = fs::read(file).is_ok_and(|old| old == bytes);
        let saved = same || (fs::create_dir_all(dir).is_ok() && write_whole(file, &bytes).is_ok());
        if !saved {
            out.all_saved = false;
            continue;
        }
        if !same {
            out.written.push(file.clone());
        }
        out.held.push(file.clone());
    }
    out
}

/// The note when checksums.sha256 could not be updated.
pub fn sums_lost(e: &std::io::Error) -> String {
    format!(
        "The checksum file could not be saved ({e}), so Verify may report this backup's new files as problems."
    )
}

/// One line of the listing of picture message parts.
#[derive(Debug, PartialEq)]
enum PartRow<'a> {
    /// A picture, video or other file: its part id and name.
    File(u64, &'a str),
    /// Message text or layout, whose text is already in mms.txt, an empty line, or "No result".
    Skipped,
    /// A line that does not read as a part.
    Unreadable,
}

/// Reads `Row: 2 _id=3, ct=image/jpeg, cl=pic.jpg` as the file (3, "pic.jpg").
fn mms_part(row: &str) -> PartRow<'_> {
    if row.trim().is_empty() || row.starts_with("No result") {
        return PartRow::Skipped;
    }
    let read = || {
        let rest = row.strip_prefix("Row: ")?.split_once(' ')?.1;
        let (id, rest) = rest.strip_prefix("_id=")?.split_once(", ct=")?;
        let (ct, cl) = rest.split_once(", cl=")?;
        Some((id.parse::<u64>().ok()?, ct, cl))
    };
    match read() {
        None => PartRow::Unreadable,
        Some((_, "NULL" | "text/plain" | "application/smil", _)) => PartRow::Skipped,
        Some((id, _, "NULL")) => PartRow::File(id, "part"),
        Some((id, _, cl)) => PartRow::File(id, cl.trim()),
    }
}

/// Turns `content query` rows of contact_id, mimetype, display_name, data1 into a vCard 3.0
/// file that Google Contacts and phones can import. Only names, phone numbers and emails.
pub(crate) fn vcard(rows: &str) -> String {
    let mut out = String::new();
    for (name, fields) in crate::export::people(rows) {
        let name = vcard_escape(&name);
        out += &format!("BEGIN:VCARD\r\nVERSION:3.0\r\nFN:{name}\r\nN:;{name};;;\r\n");
        for (field, value) in fields {
            out += &format!("{field}:{}\r\n", vcard_escape(&value));
        }
        out += "END:VCARD\r\n";
    }
    out
}

fn vcard_escape(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace(',', "\\,")
        .replace(';', "\\;")
        .replace('\r', "")
        .replace('\n', "\\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::job::STOPPED;

    #[test]
    fn writes_vcards() {
        let rows = "Row: 0 contact_id=7, mimetype=vnd.android.cursor.item/phone_v2, display_name=Ann; Lee, data1=+1 555\n\
            Row: 1 contact_id=7, mimetype=vnd.android.cursor.item/phone_v2, display_name=Ann; Lee, data1=+1 555\n\
            Row: 2 contact_id=7, mimetype=vnd.android.cursor.item/email_v2, display_name=Ann; Lee, data1=ann@x.com\n\
            Row: 3 contact_id=7, mimetype=vnd.android.cursor.item/name, display_name=Ann; Lee, data1=Ann\n\
            Row: 4 contact_id=9, mimetype=vnd.android.cursor.item/phone_v2, display_name=NULL, data1=112\n\
            Row: 5 contact_id=10, mimetype=vnd.android.cursor.item/note, display_name=Bo, data1=line one\n\
            line two";
        assert_eq!(
            vcard(rows),
            "BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Ann\\; Lee\r\nN:;Ann\\; Lee;;;\r\nTEL:+1 555\r\nEMAIL:ann@x.com\r\nEND:VCARD\r\n\
             BEGIN:VCARD\r\nVERSION:3.0\r\nFN:\r\nN:;;;;\r\nTEL:112\r\nEND:VCARD\r\n"
        );
        assert_eq!(vcard_escape("a\r\nb"), "a\\nb");
    }

    #[test]
    fn reads_mms_parts() {
        let cases = [
            (
                "Row: 2 _id=3, ct=image/jpeg, cl=pic.jpg",
                PartRow::File(3, "pic.jpg"),
            ),
            (
                "Row: 3 _id=4, ct=video/mp4, cl=NULL",
                PartRow::File(4, "part"),
            ),
            (
                "Row: 5 _id=6, ct=image/png, cl=a, b.png",
                PartRow::File(6, "a, b.png"),
            ),
            ("Row: 1 _id=2, ct=text/plain, cl=NULL", PartRow::Skipped),
            ("Row: 0 _id=1, ct=NULL, cl=NULL", PartRow::Skipped),
            ("No result found.", PartRow::Skipped),
            ("Row: 4 _id=x, ct=image/png, cl=a.png", PartRow::Unreadable),
            ("second line of a name.png", PartRow::Unreadable),
        ];
        for (row, want) in cases {
            assert_eq!(mms_part(row), want, "{row}");
        }
    }

    const PARTS: &str = "Row: 0 _id=1, ct=image/jpeg, cl=a.jpg\nRow: 1 _id=2, ct=image/png, cl=b.png\n\n__pb_end=0\n";

    /// What the phone prints for an attachment `bytes` read to the end with no error.
    fn whole(bytes: &[u8]) -> Vec<u8> {
        [bytes, READ_END].concat()
    }

    #[test]
    fn saves_new_attachments_and_lists_the_ones_held() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("1_a.jpg"), "saved before").unwrap();
        let read = |id: u64| Ok(whole(format!("part {id}").as_bytes()));
        let got = save_attachments(PARTS, dir.path(), None, &read);
        assert!(got.all_saved && got.stop.is_none());
        assert_eq!(got.written, [dir.path().join("2_b.png")]);
        assert_eq!(
            got.held,
            [dir.path().join("1_a.jpg"), dir.path().join("2_b.png")]
        );
        assert_eq!(
            fs::read_to_string(dir.path().join("2_b.png")).unwrap(),
            "part 2"
        );
    }

    #[test]
    fn an_empty_attachment_that_read_cleanly_is_saved() {
        let dir = tempfile::tempdir().unwrap();

        let got = save_attachments(PARTS, dir.path(), None, &|_| Ok(whole(b"")));

        assert!(got.all_saved);
        assert_eq!(got.held.len(), 2);
        assert_eq!(fs::metadata(dir.path().join("1_a.jpg")).unwrap().len(), 0);
    }

    #[test]
    fn a_read_without_its_end_line_is_not_saved() {
        let dir = tempfile::tempdir().unwrap();

        let got = save_attachments(PARTS, dir.path(), None, &|_| Ok(b"half a pho".to_vec()));

        assert!(!got.all_saved);
        assert!(got.held.is_empty());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn a_read_that_reports_an_error_is_not_saved() {
        let dir = tempfile::tempdir().unwrap();
        let read = |_| Ok(b"half a pho\n__pb_read=1\n".to_vec());

        let got = save_attachments(PARTS, dir.path(), None, &read);

        assert!(!got.all_saved);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn an_error_printed_by_the_phone_is_not_saved_as_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let read = |_| Ok(whole(b"Error while accessing provider:mms"));
        let got = save_attachments(PARTS, dir.path(), None, &read);
        assert!(!got.all_saved);
        assert!(got.held.is_empty());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn a_failed_parts_listing_is_not_all_saved() {
        let dir = tempfile::tempdir().unwrap();
        let failed = "Row: 0 _id=1, ct=image/jpeg, cl=a.jpg\n\n__pb_end=1\n";

        let got = save_attachments(failed, dir.path(), None, &|_| panic!("nothing to read"));

        assert!(!got.all_saved);
    }

    #[test]
    fn an_unreadable_part_row_is_not_all_saved() {
        let dir = tempfile::tempdir().unwrap();
        let parts = "Row: 0 _id=?, ct=image/jpeg, cl=a.jpg\nRow: 1 _id=2, ct=image/png, cl=b.png\n\n__pb_end=0\n";

        let got = save_attachments(parts, dir.path(), None, &|_| Ok(whole(b"b")));

        assert!(!got.all_saved);
        assert_eq!(got.held, [dir.path().join("2_b.png")]);
    }

    #[test]
    fn text_and_layout_parts_are_still_skipped_quietly() {
        let dir = tempfile::tempdir().unwrap();
        let parts = "Row: 0 _id=1, ct=application/smil, cl=smil.xml\nRow: 1 _id=2, ct=text/plain, cl=text_0.txt\n\n__pb_end=0\n";

        let got = save_attachments(parts, dir.path(), None, &|_| panic!("nothing to read"));

        assert!(got.all_saved);
        assert!(got.held.is_empty());
    }

    #[test]
    fn stop_while_reading_saves_nothing_more() {
        let dir = tempfile::tempdir().unwrap();
        let read = |id: u64| {
            if id == 1 {
                Ok(whole(b"one"))
            } else {
                Err(STOPPED)
            }
        };
        let got = save_attachments(PARTS, dir.path(), None, &read);
        assert_eq!(got.stop, Some(STOPPED));
        assert_eq!(got.written, [dir.path().join("1_a.jpg")]);
        assert!(!dir.path().join("2_b.png").exists());
    }

    #[test]
    fn keep_data_moves_changed_text_into_history_and_leaves_same_text() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let sms = root.join("data/sms.txt");
        let rec = Recorder::start(root, "test").unwrap();
        keep_data(&rec, &sms, "one").unwrap();
        keep_data(&rec, &sms, "one").unwrap();
        keep_data(&rec, &sms, "two").unwrap();
        rec.finish();
        assert_eq!(fs::read_to_string(&sms).unwrap(), "two");
        let runs = crate::library::runs(root);
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].replaced.len(), 1);
        // Only the file itself is in the data folder: no staging file is left.
        assert_eq!(fs::read_dir(root.join("data")).unwrap().count(), 1);
    }

    /// Against a real phone or emulator with the seeded picture message (docs/e2e-seed.sh). It
    /// only reads.
    mod on_phone {
        use super::*;

        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn attachment_bytes_match_the_phones_file() {
            let serial = std::env::var("PB_E2E_SERIAL").expect("PB_E2E_SERIAL");
            let dir = tempfile::tempdir().unwrap();

            let got = mms_attachments(&serial, dir.path(), None);

            assert!(got.all_saved && got.stop.is_none(), "{got:?}");
            let seed = got
                .held
                .iter()
                .find(|f| f.to_string_lossy().ends_with("_e2e.jpg"))
                .expect("the seeded picture");
            let name = seed.file_name().unwrap().to_string_lossy();
            let id = name.split('_').next().unwrap();
            let mut c = adb();
            c.args([
                "-s",
                &serial,
                "exec-out",
                &format!("content read --uri content://mms/part/{id}"),
            ]);
            assert_eq!(fs::read(seed).unwrap(), run(c));
        }
    }
}
