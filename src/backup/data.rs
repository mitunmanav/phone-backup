//! Saving personal data during a backup: messages, MMS attachments and contacts.

use crate::disk::{safe_name, write_whole};
use crate::library::Recorder;
use crate::password::crypt;
use crate::phone::{adb, interrupted, run, shell};
use std::fs;
use std::path::{Path, PathBuf};

/// Saves one of the personal data files, sealed when the backup's password protects it.
/// Unchanged text is left as it is; changed text first moves the older copy into the run's
/// history. Written to a side file first, so a full disk never leaves half a file in its place.
/// Returns where the file is.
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
    let mut part = target.as_os_str().to_owned();
    part.push(".part");
    let part = PathBuf::from(part);
    // Written and synced in full before it can replace anything.
    let written = fs::File::create(&part).and_then(|mut f| {
        use std::io::Write;
        f.write_all(&bytes)?;
        f.sync_all()
    });
    if let Err(e) = written {
        let _ = fs::remove_file(&part);
        return Err(e);
    }
    // A plain copy left from before the password moves aside too, so only one copy is latest.
    let other = (key.is_some() && path.exists()).then_some(path);
    for old in [Some(target.as_path()), other].into_iter().flatten() {
        if let Err(e) = rec.keep_old(old) {
            let _ = fs::remove_file(&part);
            return Err(e);
        }
    }
    fs::rename(&part, &target)?;
    if old.is_none() {
        rec.added(&target, bytes.len() as u64);
    }
    Ok(target)
}

/// Saves the pictures, videos and other files sent in picture messages as `<part id>_<name>`.
/// False when one could not be written to this computer.
pub(crate) fn mms_attachments(serial: &str, dir: &Path, seal: Option<&crypt::Key>) -> bool {
    let mut all = true;
    let parts = shell(
        serial,
        "content query --uri content://mms/part --projection _id:ct:cl",
    );
    for (id, name) in parts.lines().filter_map(mms_part) {
        let plain = dir.join(safe_name(&format!("{id}_{name}")));
        // A part never changes once saved, so only new ones are read, sealed or not.
        let sealed = crypt::sealed_path(&plain);
        if [&plain, &sealed]
            .iter()
            .any(|f| fs::metadata(f).is_ok_and(|m| m.len() > 0))
        {
            continue;
        }
        let file = if seal.is_some() { sealed } else { plain };
        let _ = fs::create_dir_all(dir);
        let mut c = adb();
        c.args([
            "-s",
            serial,
            "exec-out",
            &format!("content read --uri content://mms/part/{id}"),
        ]);
        let bytes = run(c);
        // Stop or an unplug cuts the read short; a short file would be kept for good.
        if interrupted(serial).is_some() {
            return all;
        }
        // A part cut short by a full disk would also be kept for good.
        let bytes = match seal {
            Some(k) if !bytes.is_empty() => crypt::encrypt_bytes(k, &bytes),
            _ => bytes,
        };
        if bytes.is_empty() || write_whole(&file, &bytes).is_err() {
            all = false;
        }
    }
    all
}

/// The note when checksums.sha256 could not be updated.
pub fn sums_lost(e: &std::io::Error) -> String {
    format!(
        "The checksum file could not be saved ({e}), so Verify may report this backup's new files as problems."
    )
}

/// Reads `Row: 2 _id=3, ct=image/jpeg, cl=pic.jpg` into (3, "pic.jpg"). Message text and
/// layout parts are skipped: their text is already in mms.txt.
fn mms_part(row: &str) -> Option<(u64, &str)> {
    let (id, rest) = row.split_once("_id=")?.1.split_once(", ct=")?;
    let (ct, cl) = rest.split_once(", cl=")?;
    if ["NULL", "text/plain", "application/smil"].contains(&ct) {
        return None;
    }
    Some((
        id.parse().ok()?,
        if cl == "NULL" { "part" } else { cl.trim() },
    ))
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
        assert_eq!(
            mms_part("Row: 2 _id=3, ct=image/jpeg, cl=pic.jpg"),
            Some((3, "pic.jpg"))
        );
        assert_eq!(
            mms_part("Row: 3 _id=4, ct=video/mp4, cl=NULL"),
            Some((4, "part"))
        );
        assert_eq!(mms_part("Row: 1 _id=2, ct=text/plain, cl=NULL"), None);
        assert_eq!(mms_part("Row: 0 _id=1, ct=NULL, cl=NULL"), None);
    }
}
