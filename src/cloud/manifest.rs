//! `cloud.json`, the record a cloud copy keeps beside the backup's files: every file sent, its
//! size and SHA-256, the company's own fingerprint of it, and the time the file had on the
//! computer that sent it. A send reads it to know what the cloud already holds without
//! downloading anything; nothing else in the cloud is trusted to say so.

use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

/// The record's file name, at the top of the backup's folder in the cloud.
pub const MANIFEST: &str = "cloud.json";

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
            print: (n % 2 == 0).then(|| format!("print{n}")),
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
