//! What a send does, worked out before anything is sent: which files go up, which are moved in
//! the cloud, which go to the company's bin. It compares the backup on this computer with the
//! cloud's record (`cloud.json`) and the cloud's own listing. Every rule that keeps a cloud copy
//! from losing a file lives here, as plain functions the tests try on thousands of made-up
//! backups.

use crate::cloud::error::CloudError;
use crate::cloud::manifest::{Manifest, Record};
use crate::cloud::remote::Entry;
use crate::library::HISTORY;
use std::collections::BTreeMap;
use std::io;

/// A file of the backup on this computer, as `disk::walk` found it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Local {
    /// Its path from the backup's folder.
    pub rel: String,
    pub len: u64,
    pub mtime: i64,
}

/// One file to send.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Upload {
    pub rel: String,
    pub len: u64,
    pub mtime: i64,
    pub sha256: String,
    /// A file is already in the cloud under this name: the new one goes up under a temporary
    /// name and replaces it only once the company's fingerprint matches.
    pub replaces: bool,
}

/// What a send does, in the order it does it: moves, then uploads, then trash.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    /// Files to move in the cloud, `(from, to)`.
    pub moves: Vec<(String, String)>,
    /// Files to send, in path order.
    pub uploads: Vec<Upload>,
    /// Files to move to the company's bin.
    pub trash: Vec<String>,
    /// The record as it stands once the moves are done, with the files already in the cloud.
    /// Each upload adds its own record when it is done.
    pub record: Manifest,
    /// Files already in the cloud as they are here.
    pub same: usize,
}

impl Plan {
    /// The bytes the uploads send.
    pub fn bytes(&self) -> u64 {
        self.uploads.iter().map(|u| u.len).sum()
    }

    /// True when the send has nothing to do.
    pub fn nothing(&self) -> bool {
        self.moves.is_empty() && self.uploads.is_empty() && self.trash.is_empty()
    }
}

/// Works out the send of the backup whose files are `local` to a cloud that lists `cloud` (paths
/// from the backup's folder there) and whose record is `record`. `sha` gives the SHA-256 of a
/// local file, asked only when its size and time do not settle it.
pub fn plan(
    local: &[Local],
    record: &Manifest,
    cloud: &[Entry],
    sha: &dyn Fn(&str) -> io::Result<String>,
) -> Result<Plan, CloudError> {
    looks_whole(local, record)?;
    let in_cloud: BTreeMap<&str, &Entry> = cloud.iter().map(|e| (e.rel.as_str(), e)).collect();
    let mut out = Plan::default();
    // A record counts only while the cloud still lists its file at its size: one removed or
    // changed in the company's own app is sent again.
    let held = |rel: &str| {
        record
            .files
            .get(rel)
            .filter(|r| in_cloud.get(rel).is_some_and(|e| e.len == r.len))
    };
    for file in local {
        let kept = held(&file.rel);
        if let Some(r) = kept
            && r.len == file.len
            && r.mtime == file.mtime
        {
            out.record.files.insert(file.rel.clone(), r.clone());
            out.same += 1;
            continue;
        }
        let sha256 = sha(&file.rel).map_err(|e| cannot_read(&file.rel, &e))?;
        if let Some(r) = kept
            && r.len == file.len
            && r.sha256 == sha256
        {
            // The same contents with another time, as after a copy to another computer.
            let r = Record {
                mtime: file.mtime,
                ..r.clone()
            };
            out.record.files.insert(file.rel.clone(), r);
            out.same += 1;
            continue;
        }
        out.uploads.push(Upload {
            rel: file.rel.clone(),
            len: file.len,
            mtime: file.mtime,
            sha256,
            replaces: in_cloud.contains_key(file.rel.as_str()),
        });
    }
    // Files the cloud holds that this computer's backup no longer has keep their records.
    let here: std::collections::BTreeSet<&str> = local.iter().map(|f| f.rel.as_str()).collect();
    for (rel, r) in &record.files {
        if !here.contains(rel.as_str()) && held(rel).is_some() {
            out.record.files.insert(rel.clone(), r.clone());
        }
    }
    move_replaced_into_history(&mut out, record, &held);
    trash_pruned_runs(&mut out, local);
    // What a send cut off between its two steps left: never a file of the backup.
    for e in cloud {
        if e.rel.ends_with(crate::cloud::send::SENDING) && !here.contains(e.rel.as_str()) {
            out.trash.push(e.rel.clone());
        }
    }
    Ok(out)
}

/// The fewest files a record must list before a backup that lost most of them stops a send.
const FEW: usize = 20;

/// Stops the send when the backup on this computer looks emptied or damaged next to what was
/// sent: its checksums gone, or most of its files. A send never removes files from the cloud
/// for being missing here, so this only keeps a wrong folder from being taken for the backup;
/// the user is asked to look first.
fn looks_whole(local: &[Local], record: &Manifest) -> Result<(), CloudError> {
    let current = |rel: &&str| !in_history(rel);
    let sent = record
        .files
        .keys()
        .map(String::as_str)
        .filter(current)
        .count();
    let here = local.iter().map(|f| f.rel.as_str()).filter(current).count();
    let sums = crate::backup::CHECKSUMS;
    let lost_sums = record.files.contains_key(sums) && !local.iter().any(|f| f.rel == sums);
    if lost_sums || sent >= FEW && here * 2 < sent {
        return Err(CloudError::Other(format!(
            "The backup on this computer holds far fewer files than its copy in the cloud{}, so nothing was sent. Check that the right backup folder is chosen and nothing was deleted from it.",
            if lost_sums {
                " and has lost its checksums"
            } else {
                ""
            }
        )));
    }
    Ok(())
}

/// The cloud's copies of older versions the cleanup rule removed on this computer go to the
/// company's bin. Nothing else is ever trashed for being missing here: a file the phone no
/// longer has stays in the backup and in the cloud.
fn trash_pruned_runs(out: &mut Plan, local: &[Local]) {
    let runs_here: std::collections::BTreeSet<&str> =
        local.iter().filter_map(|f| run_of(&f.rel)).collect();
    let pruned: Vec<String> = out
        .record
        .files
        .keys()
        .filter(|rel| run_of(rel).is_some_and(|run| !runs_here.contains(run)))
        .cloned()
        .collect();
    for rel in pruned {
        out.record.files.remove(&rel);
        out.trash.push(rel);
    }
}

/// The run a path in `history/<run>/` belongs to.
fn run_of(rel: &str) -> Option<&str> {
    rel.strip_prefix(&format!("{HISTORY}/"))?
        .split('/')
        .next()
        .filter(|run| !run.is_empty())
}

/// When a backup replaces a file, its older copy moves into `history/<run>/` on this computer.
/// The cloud already holds that copy under the file's own name, so it is moved there too
/// instead of being sent again: one quick call in place of the whole file.
fn move_replaced_into_history<'a>(
    out: &mut Plan,
    record: &'a Manifest,
    held: &dyn Fn(&str) -> Option<&'a Record>,
) {
    let changing: std::collections::BTreeSet<String> =
        out.uploads.iter().map(|u| u.rel.clone()).collect();
    let mut moved = std::collections::BTreeSet::new();
    let mut uploads = Vec::new();
    for upload in std::mem::take(&mut out.uploads) {
        // `history/<run>/<path>` holds the copy that was at `<path>`. Only a copy whose own
        // path now gets new contents moves: one the phone no longer has stays where it is.
        let from = run_of(&upload.rel)
            .and_then(|run| upload.rel.strip_prefix(&format!("{HISTORY}/{run}/")))
            .filter(|from| changing.contains(*from) && !moved.contains(*from))
            .filter(|from| {
                held(from).is_some_and(|r| r.sha256 == upload.sha256 && r.len == upload.len)
            })
            .map(str::to_string);
        match from {
            Some(from) => {
                let r = Record {
                    mtime: upload.mtime,
                    ..record.files[&from].clone()
                };
                out.record.files.remove(&from);
                out.record.files.insert(upload.rel.clone(), r);
                out.moves.push((from.clone(), upload.rel));
                moved.insert(from);
            }
            None => uploads.push(upload),
        }
    }
    // A file whose old copy moved away no longer replaces anything in the cloud.
    for upload in &mut uploads {
        if moved.contains(&upload.rel) {
            upload.replaces = false;
        }
    }
    out.uploads = uploads;
}

/// True for a path inside the backup's `history/` folder.
pub(crate) fn in_history(rel: &str) -> bool {
    rel.starts_with(&format!("{HISTORY}/"))
}

fn cannot_read(rel: &str, e: &io::Error) -> CloudError {
    CloudError::Other(format!(
        "Could not read {rel} in the backup on this computer: {e}. Nothing was sent; press Try again."
    ))
}

/// The record an upload adds once the company has the file.
pub fn record_of(upload: &Upload, print: Option<String>) -> Record {
    Record {
        len: upload.len,
        sha256: upload.sha256.clone(),
        mtime: upload.mtime,
        print,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    /// A made-up backup: files with their contents, all with the time 100.
    pub(crate) fn backup(files: &[(&str, &str)]) -> (Vec<Local>, BTreeMap<String, String>) {
        let local = files
            .iter()
            .map(|(rel, text)| Local {
                rel: rel.to_string(),
                len: text.len() as u64,
                mtime: 100,
            })
            .collect();
        let shas = files
            .iter()
            .map(|(rel, text)| (rel.to_string(), crate::password::hex(&Sha256::digest(text))))
            .collect();
        (local, shas)
    }

    pub(crate) fn hasher(
        shas: &BTreeMap<String, String>,
    ) -> impl Fn(&str) -> io::Result<String> + '_ {
        move |rel: &str| {
            shas.get(rel)
                .cloned()
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, rel.to_string()))
        }
    }

    #[test]
    fn a_first_send_sends_every_file() {
        let (local, shas) = backup(&[
            ("checksums.sha256", "sums"),
            ("files/DCIM/a.jpg", "photo"),
            ("files/b.txt", "text"),
        ]);

        let plan = plan(&local, &Manifest::default(), &[], &hasher(&shas)).unwrap();

        let sent: Vec<&str> = plan.uploads.iter().map(|u| u.rel.as_str()).collect();
        assert_eq!(
            sent,
            ["checksums.sha256", "files/DCIM/a.jpg", "files/b.txt"]
        );
        assert_eq!(plan.bytes(), 4 + 5 + 4);
        assert!(plan.uploads.iter().all(|u| !u.replaces));
        assert!(plan.moves.is_empty() && plan.trash.is_empty());
    }

    /// The record and listing of a cloud that holds exactly `local`.
    pub(crate) fn sent(local: &[Local], shas: &BTreeMap<String, String>) -> (Manifest, Vec<Entry>) {
        let mut m = Manifest::default();
        let mut listed = Vec::new();
        for f in local {
            m.files.insert(
                f.rel.clone(),
                Record {
                    len: f.len,
                    sha256: shas[&f.rel].clone(),
                    mtime: f.mtime,
                    print: None,
                },
            );
            listed.push(Entry {
                rel: f.rel.clone(),
                len: f.len,
                print: None,
            });
        }
        (m, listed)
    }

    #[test]
    fn a_later_send_sends_only_new_and_changed_files() {
        let (before, shas) = backup(&[("files/a.jpg", "photo"), ("files/b.txt", "old")]);
        let (record, listed) = sent(&before, &shas);
        let (mut now, mut shas_now) = backup(&[
            ("files/a.jpg", "photo"),
            ("files/b.txt", "new"),
            ("files/c.mp4", "video"),
        ]);
        now[1].mtime = 200;
        shas_now.insert("files/z.txt".into(), "unused".into());

        let plan = plan(&now, &record, &listed, &hasher(&shas_now)).unwrap();

        let sent: Vec<(&str, bool)> = plan
            .uploads
            .iter()
            .map(|u| (u.rel.as_str(), u.replaces))
            .collect();
        assert_eq!(sent, [("files/b.txt", true), ("files/c.mp4", false)]);
        assert_eq!(plan.same, 1);
        assert_eq!(
            plan.record.files.len(),
            1,
            "only a.jpg is recorded until the rest is sent"
        );
    }

    #[test]
    fn a_file_with_a_new_time_but_the_same_contents_is_not_sent_again() {
        let (before, shas) = backup(&[("files/a.jpg", "photo")]);
        let (record, listed) = sent(&before, &shas);
        let mut now = before.clone();
        now[0].mtime = 999;

        let plan = plan(&now, &record, &listed, &hasher(&shas)).unwrap();

        assert!(plan.uploads.is_empty());
        assert_eq!(plan.record.files["files/a.jpg"].mtime, 999);
    }

    #[test]
    fn a_file_removed_from_the_cloud_in_the_companys_app_is_sent_again() {
        let (local, shas) = backup(&[("files/a.jpg", "photo"), ("files/b.jpg", "other")]);
        let (record, mut listed) = sent(&local, &shas);
        listed.retain(|e| e.rel != "files/a.jpg");
        listed[0].len = 1;

        let plan = plan(&local, &record, &listed, &hasher(&shas)).unwrap();

        let sent: Vec<(&str, bool)> = plan
            .uploads
            .iter()
            .map(|u| (u.rel.as_str(), u.replaces))
            .collect();
        assert_eq!(sent, [("files/a.jpg", false), ("files/b.jpg", true)]);
    }

    #[test]
    fn files_only_the_cloud_still_holds_keep_their_records() {
        let (before, shas) = backup(&[("files/a.jpg", "photo"), ("files/gone.jpg", "x")]);
        let (record, listed) = sent(&before, &shas);
        let now = vec![before[0].clone()];

        let plan = plan(&now, &record, &listed, &hasher(&shas)).unwrap();

        assert!(plan.nothing());
        assert!(plan.record.files.contains_key("files/gone.jpg"));
    }

    #[test]
    fn a_replaced_files_old_copy_is_moved_into_history_in_the_cloud_not_sent_again() {
        let (before, shas) = backup(&[("files/a.txt", "v1"), ("files/b.txt", "same")]);
        let (record, listed) = sent(&before, &shas);
        let (mut now, shas_now) = backup(&[
            ("files/a.txt", "v2"),
            ("files/b.txt", "same"),
            ("history/2026-12-01_100000/files/a.txt", "v1"),
            ("history/2026-12-01_100000/run.json", "{}"),
        ]);
        now[0].mtime = 200;

        let plan = plan(&now, &record, &listed, &hasher(&shas_now)).unwrap();

        assert_eq!(
            plan.moves,
            [(
                "files/a.txt".to_string(),
                "history/2026-12-01_100000/files/a.txt".to_string()
            )]
        );
        let sent: Vec<(&str, bool)> = plan
            .uploads
            .iter()
            .map(|u| (u.rel.as_str(), u.replaces))
            .collect();
        assert_eq!(
            sent,
            [
                ("files/a.txt", false),
                ("history/2026-12-01_100000/run.json", false)
            ]
        );
        assert_eq!(
            plan.record.files["history/2026-12-01_100000/files/a.txt"].sha256,
            shas["files/a.txt"]
        );
        assert!(!plan.record.files.contains_key("files/a.txt"));
    }

    #[test]
    fn a_copy_still_in_use_under_its_name_is_never_moved_away() {
        // The same contents saved twice: one copy stays current, so nothing is moved.
        let (before, shas) = backup(&[("files/a.txt", "same")]);
        let (record, listed) = sent(&before, &shas);
        let (now, shas_now) = backup(&[
            ("files/a.txt", "same"),
            ("history/2026-12-01_100000/files/copy.txt", "same"),
        ]);

        let plan = plan(&now, &record, &listed, &hasher(&shas_now)).unwrap();

        assert!(plan.moves.is_empty());
        assert_eq!(plan.uploads.len(), 1);
    }

    #[test]
    fn only_the_copies_of_older_versions_pruned_here_go_to_the_bin() {
        let (before, shas) = backup(&[
            ("files/a.txt", "v3"),
            ("files/gone_from_phone.txt", "kept"),
            ("history/2026-01-01_100000/files/a.txt", "v1"),
            ("history/2026-01-01_100000/run.json", "{1}"),
            ("history/2026-02-01_100000/files/a.txt", "v2"),
            ("history/2026-02-01_100000/run.json", "{2}"),
        ]);
        let (record, listed) = sent(&before, &shas);
        let now: Vec<Local> = before
            .iter()
            .filter(|f| !f.rel.starts_with("history/2026-01") && !f.rel.contains("gone"))
            .cloned()
            .collect();

        let plan = plan(&now, &record, &listed, &hasher(&shas)).unwrap();

        assert_eq!(
            plan.trash,
            [
                "history/2026-01-01_100000/files/a.txt",
                "history/2026-01-01_100000/run.json"
            ]
        );
        assert!(plan.uploads.is_empty() && plan.moves.is_empty());
        assert!(plan.record.files.contains_key("files/gone_from_phone.txt"));
    }

    #[test]
    fn a_backup_that_lost_most_of_its_files_or_its_checksums_stops_the_send() {
        let files: Vec<(String, String)> = (0..FEW)
            .map(|i| (format!("files/{i}.jpg"), format!("photo {i}")))
            .chain([("checksums.sha256".to_string(), "sums".to_string())])
            .collect();
        let named: Vec<(&str, &str)> = files
            .iter()
            .map(|(a, b)| (a.as_str(), b.as_str()))
            .collect();
        let (before, shas) = backup(&named);
        let (record, listed) = sent(&before, &shas);

        let emptied: Vec<Local> = before.iter().take(5).cloned().collect();
        let no_sums: Vec<Local> = before
            .iter()
            .filter(|f| f.rel != "checksums.sha256")
            .cloned()
            .collect();

        for local in [emptied, no_sums, Vec::new()] {
            let e = plan(&local, &record, &listed, &hasher(&shas)).unwrap_err();
            assert!(e.to_string().contains("far fewer files"), "{e}");
        }
        // A small backup that shrank is no sign of a wrong folder.
        let (small, small_shas) = backup(&[("files/a.jpg", "a"), ("files/b.jpg", "b")]);
        let (small_record, small_listed) = sent(&small, &small_shas);
        assert!(
            plan(
                &small[..1],
                &small_record,
                &small_listed,
                &hasher(&small_shas)
            )
            .is_ok()
        );
    }

    /// The cloud after `plan` is carried out on it: path to contents' SHA-256.
    fn carry_out(plan: &Plan, cloud: &mut BTreeMap<String, String>) {
        for (from, to) in &plan.moves {
            let sha = cloud.remove(from).expect("a move's file is in the cloud");
            cloud.insert(to.clone(), sha);
        }
        for upload in &plan.uploads {
            cloud.insert(upload.rel.clone(), upload.sha256.clone());
        }
        for rel in &plan.trash {
            cloud.remove(rel);
        }
    }

    fn record_after(plan: &Plan) -> Manifest {
        let mut m = plan.record.clone();
        for u in &plan.uploads {
            m.files.insert(u.rel.clone(), record_of(u, None));
        }
        m
    }

    fn listing(cloud: &BTreeMap<String, String>, record: &Manifest) -> Vec<Entry> {
        cloud
            .keys()
            .map(|rel| Entry {
                rel: rel.clone(),
                len: record.files.get(rel).map_or(0, |r| r.len),
                print: None,
            })
            .collect()
    }

    /// A made-up backup's next state: some files changed, some new, some replaced into a new
    /// history run, older runs pruned.
    /// A backup as paths and a number standing for each file's contents.
    type State = Vec<(String, u8)>;

    fn any_backups() -> impl Strategy<Value = (State, State)> {
        let name = "[ab]/[a-c]";
        let state = proptest::collection::btree_map(name, 0u8..3, 0..8);
        (state.clone(), state, 0u8..3).prop_map(|(before, mut after, prune)| {
            // What the backup moves into history when it replaces a file.
            for (rel, v) in &before {
                if after.get(rel).is_some_and(|w| w != v) {
                    after.insert(format!("history/r2/{rel}"), *v);
                }
            }
            let mut before: Vec<(String, u8)> = before
                .into_iter()
                .map(|(rel, v)| (format!("files/{rel}"), v))
                .collect();
            before.push(("history/r1/files/old".into(), 9));
            let mut after: Vec<(String, u8)> = after
                .into_iter()
                .map(|(rel, v)| match rel.strip_prefix("history/r2/") {
                    Some(r) => (format!("history/r2/files/{r}"), v),
                    None => (format!("files/{rel}"), v),
                })
                .collect();
            if prune == 0 {
                after.push(("history/r1/files/old".into(), 9));
            }
            (before, after)
        })
    }

    fn files_of(state: &[(String, u8)]) -> Vec<(String, String)> {
        state
            .iter()
            .map(|(rel, v)| (rel.clone(), format!("contents {v}")))
            .collect()
    }

    fn named(files: &[(String, String)]) -> Vec<(&str, &str)> {
        files
            .iter()
            .map(|(a, b)| (a.as_str(), b.as_str()))
            .collect()
    }

    fn send_holds_every_file_and_loses_none(
        before: &[(String, u8)],
        after: &[(String, u8)],
    ) -> Result<(), TestCaseError> {
        let first = files_of(before);
        let (local, shas) = backup(&named(&first));
        let mut cloud = BTreeMap::new();
        let p = plan(&local, &Manifest::default(), &[], &hasher(&shas)).unwrap();
        carry_out(&p, &mut cloud);
        let record = record_after(&p);

        let next = files_of(after);
        let (mut local2, shas2) = backup(&named(&next));
        for f in &mut local2 {
            f.mtime = 200;
        }
        let p2 = plan(&local2, &record, &listing(&cloud, &record), &hasher(&shas2)).unwrap();
        let before_cloud = cloud.clone();
        carry_out(&p2, &mut cloud);
        let record2 = record_after(&p2);

        // Every file of the backup is in the cloud as it is here.
        for f in &local2 {
            prop_assert_eq!(cloud.get(&f.rel), Some(&shas2[&f.rel]), "{}", f.rel);
        }
        // Nothing left the cloud but older versions pruned here.
        for rel in before_cloud.keys() {
            let pruned = rel.starts_with("history/") && !local2.iter().any(|f| &f.rel == rel);
            prop_assert!(cloud.contains_key(rel) || pruned, "{} was lost", rel);
        }
        prop_assert!(p2.trash.iter().all(|rel| rel.starts_with("history/")));
        // The record says what the cloud holds.
        for (rel, r) in &record2.files {
            prop_assert_eq!(cloud.get(rel), Some(&r.sha256), "{}", rel);
        }
        // A second send of the same backup does nothing.
        let p3 = plan(
            &local2,
            &record2,
            &listing(&cloud, &record2),
            &hasher(&shas2),
        )
        .unwrap();
        prop_assert!(p3.nothing(), "{:?}", p3);
        Ok(())
    }

    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1_000))]
        #[test]
        fn a_send_holds_every_file_loses_none_and_twice_changes_nothing((before, after) in any_backups()) {
            send_holds_every_file_and_loses_none(&before, &after)?;
        }
    }

    mod many {
        use super::*;

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(100_000))]
            #[test]
            #[ignore = "100,000 cases: run with cargo full"]
            fn a_send_holds_every_file_loses_none_and_twice_changes_nothing((before, after) in any_backups()) {
                send_holds_every_file_and_loses_none(&before, &after)?;
            }
        }
    }

    #[test]
    fn a_half_finished_replacement_left_by_a_cut_send_goes_to_the_bin() {
        let (local, shas) = backup(&[("files/a.txt", "v1")]);
        let (record, mut listed) = sent(&local, &shas);
        listed.push(Entry {
            rel: "files/a.txt.pbsend".into(),
            len: 2,
            print: None,
        });

        let plan = plan(&local, &record, &listed, &hasher(&shas)).unwrap();

        assert_eq!(plan.trash, ["files/a.txt.pbsend"]);
    }

    #[test]
    fn a_file_that_cannot_be_read_stops_the_plan() {
        let (local, _) = backup(&[("files/a.jpg", "photo")]);

        let e = plan(&local, &Manifest::default(), &[], &|_| {
            Err(io::Error::other("in use"))
        })
        .unwrap_err();

        assert!(e.to_string().contains("Could not read files/a.jpg"), "{e}");
    }
}
