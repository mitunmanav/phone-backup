//! `cloud.json`, the record a cloud copy keeps beside the backup's files: every file sent, its
//! size and SHA-256, the company's own fingerprint of it, and the time the file had on the
//! computer that sent it. A send reads it to know what the cloud already holds without
//! downloading anything; nothing else in the cloud is trusted to say so.

use crate::cloud::error::CloudError;
use crate::password::{self, crypt};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::path::Path;

/// The record's file name, at the top of the backup's folder in the cloud.
pub const MANIFEST: &str = "cloud.json";
/// Beside it on a backup with a password: its signature, made with the backup's key, so a
/// record changed in the cloud is found out.
pub const MANIFEST_SIG: &str = "cloud.sig";

/// What reading the cloud's record against the backup on this computer found.
#[derive(Debug, PartialEq, Eq)]
pub enum Checked {
    /// The record, trusted.
    Trusted(Manifest),
    /// No record: nothing was sent yet.
    None,
    /// A record that cannot be trusted: damaged, unsigned on a backup with a password, or
    /// changed since it was signed. A send then sends everything again and moves or trashes
    /// nothing, and the user is told why.
    Untrusted(String),
}

/// The signature to save beside the record `bytes` of the backup `root`: None when the backup
/// has no password. A backup with a password that was not entered this session cannot sign.
pub fn sign_manifest(root: &Path, bytes: &[u8]) -> Result<Option<String>, CloudError> {
    if !password::has_password(root) {
        return Ok(None);
    }
    let key = password::key(root).ok_or(CloudError::Locked)?;
    Ok(Some(password::hex(&crypt::sign_list(
        &key, MANIFEST, bytes,
    ))))
}

/// Reads the record `bytes` (None when the cloud has none) and its signature `sig` for the
/// backup `root`. On a backup with a password a missing or wrong signature is never read as
/// "no record" or "nothing sent": it is a record not to trust.
pub fn check_manifest(
    root: &Path,
    bytes: Option<&[u8]>,
    sig: Option<&[u8]>,
) -> Result<Checked, CloudError> {
    let Some(bytes) = bytes else {
        return Ok(match sig {
            // The signature of a record that is gone: the record was removed, not never made.
            Some(_) => Checked::Untrusted(format!(
                "The cloud's record of what was sent ({MANIFEST}) is missing."
            )),
            None => Checked::None,
        });
    };
    if password::has_password(root) {
        let key = password::key(root).ok_or(CloudError::Locked)?;
        let signed = sig
            .and_then(|s| std::str::from_utf8(s).ok())
            .and_then(|s| password::unhex(s.trim()))
            .is_some_and(|s| crypt::signed_list(&key, MANIFEST, bytes, &s));
        if !signed {
            return Ok(Checked::Untrusted(format!(
                "The cloud's record of what was sent ({MANIFEST}) does not match its signature."
            )));
        }
    }
    Ok(match Manifest::from_bytes(bytes) {
        Ok(m) => Checked::Trusted(m),
        Err(why) => Checked::Untrusted(why),
    })
}

/// One file as it was sent.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Record {
    pub len: u64,
    /// SHA-256 of the file as stored in the backup (sealed or plain), in lowercase hex.
    pub sha256: String,
    /// The file's time on the computer that sent it, in seconds since 1970: while size and time
    /// match, the file is taken as unchanged without reading it again.
    pub mtime: i64,
    /// The company's fingerprint of what it received.
    pub print: Option<String>,
}

/// Everything sent, by path from the backup's folder.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Manifest {
    pub files: BTreeMap<String, Record>,
}

impl Manifest {
    /// The record as saved: one JSON object, files in path order, so the same record always
    /// saves as the same bytes.
    pub fn to_bytes(&self) -> Vec<u8> {
        let files: Map<String, Value> = self
            .files
            .iter()
            .map(|(rel, r)| {
                let mut o = json!({"len": r.len, "sha256": r.sha256, "mtime": r.mtime});
                if let Some(p) = &r.print {
                    o["print"] = json!(p);
                }
                (rel.clone(), o)
            })
            .collect();
        let mut text = json!({"made_by": "Phone Backup", "version": 1, "files": files}).to_string();
        text.push('\n');
        text.into_bytes()
    }

    /// The record read back. One that does not read, is from a newer version of the app, or
    /// names a file in a way no backup can hold is refused whole, never read as half a list.
    pub fn from_bytes(bytes: &[u8]) -> Result<Manifest, String> {
        let bad = |why: &str| format!("The cloud's record of what was sent ({MANIFEST}) {why}.");
        let json: Value = serde_json::from_slice(bytes).map_err(|_| bad("does not read"))?;
        if json["version"].as_u64() != Some(1) {
            return Err(bad(
                "is from a newer version of Phone Backup; update the app",
            ));
        }
        let files = json["files"]
            .as_object()
            .ok_or_else(|| bad("lists no files"))?;
        let mut out = Manifest::default();
        for (rel, r) in files {
            if crate::disk::BackupRel::new(rel).is_none() {
                return Err(bad("names a file no backup can hold"));
            }
            let record = Record {
                len: r["len"].as_u64().ok_or_else(|| bad("is damaged"))?,
                sha256: r["sha256"]
                    .as_str()
                    .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
                    .ok_or_else(|| bad("is damaged"))?
                    .to_ascii_lowercase(),
                mtime: r["mtime"].as_i64().unwrap_or(0),
                print: r["print"].as_str().map(str::to_string),
            };
            out.files.insert(rel.clone(), record);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(n: u64) -> Record {
        Record {
            len: n,
            sha256: format!("{n:064x}"),
            mtime: 1_700_000_000 + n as i64,
            print: n.is_multiple_of(2).then(|| format!("print{n}")),
        }
    }

    #[test]
    fn a_saved_record_reads_back_the_same() {
        let mut m = Manifest::default();
        m.files.insert("files/DCIM/a.jpg".into(), record(1));
        m.files
            .insert("history/2026-11-10_143205/files/b.txt".into(), record(2));
        m.files.insert("checksums.sha256".into(), record(3));

        let bytes = m.to_bytes();

        assert_eq!(Manifest::from_bytes(&bytes).unwrap(), m);
        assert_eq!(
            m.to_bytes(),
            bytes,
            "the same record saves as the same bytes"
        );
    }

    #[test]
    fn a_record_on_a_backup_without_a_password_needs_no_signature() {
        let dir = tempfile::tempdir().unwrap();
        let bytes = Manifest::default().to_bytes();

        assert_eq!(sign_manifest(dir.path(), &bytes).unwrap(), None);
        assert_eq!(
            check_manifest(dir.path(), Some(&bytes), None).unwrap(),
            Checked::Trusted(Manifest::default())
        );
        assert_eq!(
            check_manifest(dir.path(), None, None).unwrap(),
            Checked::None
        );
    }

    #[test]
    fn on_a_backup_with_a_password_only_a_signed_record_is_trusted() {
        let dir = tempfile::tempdir().unwrap();
        password::set_password(dir.path(), "pw", password::Scope::All).unwrap();
        let mut m = Manifest::default();
        m.files.insert("files/a.jpg".into(), record(1));
        let bytes = m.to_bytes();
        let sig = sign_manifest(dir.path(), &bytes).unwrap().unwrap();

        assert_eq!(
            check_manifest(dir.path(), Some(&bytes), Some(sig.as_bytes())).unwrap(),
            Checked::Trusted(m.clone())
        );
        let changed = String::from_utf8(bytes.clone())
            .unwrap()
            .replace("\"len\":1", "\"len\":9");
        for (bytes, sig) in [
            (Some(bytes.as_slice()), None),
            (Some(changed.as_bytes()), Some(sig.as_bytes())),
            (Some(bytes.as_slice()), Some(b"00".as_slice())),
            (None, Some(sig.as_bytes())),
        ] {
            assert!(
                matches!(
                    check_manifest(dir.path(), bytes, sig).unwrap(),
                    Checked::Untrusted(_)
                ),
                "{sig:?}"
            );
        }

        password::forget(dir.path());
        assert_eq!(
            sign_manifest(dir.path(), &bytes).unwrap_err(),
            CloudError::Locked
        );
        assert_eq!(
            check_manifest(dir.path(), Some(&bytes), Some(sig.as_bytes())).unwrap_err(),
            CloudError::Locked
        );
    }

    #[test]
    fn a_damaged_or_newer_record_is_refused_whole() {
        let mut m = Manifest::default();
        m.files.insert("files/a.jpg".into(), record(1));
        let good = String::from_utf8(m.to_bytes()).unwrap();

        for bad in [
            good[..good.len() / 2].to_string(),
            good.replace("\"version\":1", "\"version\":2"),
            good.replace(&format!("{:064x}", 1), "nothex"),
            good.replace("files/a.jpg", "../outside.jpg"),
            "{}".to_string(),
        ] {
            assert!(Manifest::from_bytes(bad.as_bytes()).is_err(), "{bad}");
        }
    }
}
