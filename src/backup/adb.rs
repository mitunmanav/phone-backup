//! Backing up a phone over adb: listing, measuring and pulling its files and apps.

use crate::backup::checksums::{
    Hasher, read_sums, rel, save_renamed, update_sums, update_sums_with,
};
use crate::backup::data::{keep_data, mms_attachments, sums_lost, vcard};
use crate::backup::report::write_report;
use crate::backup::{Pick, Summary, is_junk, kind};
use crate::disk::{free_space, safe_name};
use crate::job::{LOCKED, Msg, STOPPED, hold, stopped};
use crate::library::{Recorder, gone_from};
use crate::password::{crypt, locked};
use crate::phone::{
    DISCONNECTED, adb, connected, helper, interrupted, phone_id, run, sh_quote, shell,
};
use crate::store::{is_sealed, plain_path, plain_size, seal_beside};
use crate::words::size;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

/// One file to copy: remote path, its size and mtime (Unix seconds), and where it goes locally.
#[derive(Clone)]
pub struct Job {
    pub(crate) remote: String,
    pub(crate) size: u64,
    pub(crate) mtime: i64,
    pub(crate) local: PathBuf,
}

/// Parses a `stat -c '%s %Y %n'` line into (size, mtime, rest).
fn parse_stat(line: &str) -> Option<(u64, i64, &str)> {
    let mut it = line.splitn(3, ' ');
    Some((
        it.next()?.parse().ok()?,
        it.next()?.parse().ok()?,
        it.next()?,
    ))
}

/// Lists every installed app's installer files as `size mtime package path`.
const APPS: &str = r#"for p in $(pm list packages -3 | cut -d: -f2); do for a in $(pm path $p | cut -d: -f2); do stat -c "%s %Y $p %n" $a; done; done"#;

/// The phone's shared storage and any SD cards: (folder on the phone, folder in the backup).
fn storages(serial: &str) -> Vec<(String, String)> {
    let mut all = vec![("/sdcard".to_string(), "files".to_string())];
    for vol in shell(serial, "ls /storage").split_whitespace() {
        if !["emulated", "self"].contains(&vol) {
            all.push((
                format!("/storage/{vol}"),
                format!("sdcard_{}", safe_name(vol)),
            ));
        }
    }
    all
}

/// Every file under `remote_root` that is not junk: (size, mtime, path on the phone).
fn listing(serial: &str, remote_root: &str) -> Vec<(u64, i64, String)> {
    let out = shell(
        serial,
        &format!(
            "find {}/ -type f -exec stat -c '%s %Y %n' {{}} +",
            sh_quote(remote_root)
        ),
    );
    // shortcut: file names containing a newline are skipped; rare, would need find -print0.
    out.lines()
        .filter_map(parse_stat)
        .filter(|(.., path)| !is_junk(path))
        .map(|(size, mtime, path)| (size, mtime, path.to_string()))
        .collect()
}

/// What the phone holds, to show the size of each choice before a backup: every file as
/// (path inside its storage, size), and the total size of the installed apps.
pub fn measure(serial: &str) -> (Vec<(String, u64)>, u64) {
    let mut files = Vec::new();
    for (remote_root, _) in storages(serial) {
        let prefix = format!("{remote_root}/");
        files.extend(
            listing(serial, &remote_root)
                .into_iter()
                .filter_map(|(size, _, path)| {
                    Some((path.strip_prefix(&prefix)?.to_string(), size))
                }),
        );
    }
    let apps = shell(serial, APPS)
        .lines()
        .filter_map(parse_stat)
        .map(|(size, ..)| size)
        .sum();
    (files, apps)
}

pub fn adb_backup(
    serial: &str,
    model: &str,
    dest: &Path,
    pick: Pick,
    report: &dyn Fn(Msg),
) -> Result<Summary, String> {
    adb_backup_run(serial, model, dest, pick, report).map(|(s, _)| s)
}

/// `adb_backup`, plus the files and app installers this run covered. The backup folder keeps
/// everything from earlier runs too, so a transfer restores only this list.
pub fn adb_backup_run(
    serial: &str,
    model: &str,
    dest: &Path,
    pick: Pick,
    report: &dyn Fn(Msg),
) -> Result<(Summary, HashSet<PathBuf>), String> {
    if !connected(serial) {
        return Err(DISCONNECTED.into());
    }
    let status = |s: String| report(Msg::Status(s));
    let id = phone_id(serial);
    let root = dest.join(safe_name(&format!("{model}_{id}")));
    if locked(&root) {
        report(Msg::Locked(root.clone()));
        return Err(LOCKED.into());
    }
    // Copies this run replaces go to history/<run>; dropped on any early return, it still
    // saves what it moved.
    let rec = Recorder::start(&root, "USB or Wi-Fi");

    let mut jobs = Vec::new();

    // Shared storage (photos, videos, downloads, documents, app media) plus any SD cards.
    let storages: Vec<(String, PathBuf)> = if pick.files {
        storages(serial)
            .into_iter()
            .map(|(remote, name)| (remote, root.join(name)))
            .collect()
    } else {
        Vec::new()
    };
    for (remote_root, local_root) in &storages {
        status(format!("Reading the file list on {model}…"));
        for (size, mtime, path) in listing(serial, remote_root) {
            let Some(rel) = path.strip_prefix(&format!("{remote_root}/")) else {
                continue;
            };
            if !pick.wants(rel, size) {
                continue;
            }
            let local = rel
                .split('/')
                .fold(local_root.clone(), |p, part| p.join(safe_name(part)));
            jobs.push(Job {
                remote: path,
                size,
                mtime,
                local,
            });
        }
    }

    // Installers of apps the user installed (base + split APKs). App private data is not
    // readable without root on Android 12+, so this restores the apps, not their logins/settings.
    let apps = if pick.apps {
        status("Reading the list of installed apps…".into());
        shell(serial, APPS)
    } else {
        String::new()
    };
    for (size, mtime, rest) in apps.lines().filter_map(parse_stat) {
        let Some((pkg, path)) = rest.trim().split_once(' ') else {
            continue;
        };
        let name = path.rsplit('/').next().unwrap_or(path);
        let local = root.join("apps").join(safe_name(pkg)).join(safe_name(name));
        jobs.push(Job {
            remote: path.to_string(),
            size,
            mtime,
            local,
        });
    }

    if stopped() {
        return Err(STOPPED.into());
    }
    if !connected(serial) {
        return Err(DISCONNECTED.into());
    }
    unclash(&mut jobs);
    if pick.files {
        // Names changed for Windows go back to the phone under their real names; see saved_files.
        save_renamed(
            &root,
            jobs.iter().filter_map(|j| {
                let (rel, local_rel) = storages.iter().find_map(|(r, l)| {
                    Some((
                        j.remote.strip_prefix(&format!("{r}/"))?,
                        j.local.strip_prefix(l).ok()?,
                    ))
                })?;
                let local = j
                    .local
                    .strip_prefix(&root)
                    .ok()?
                    .to_string_lossy()
                    .replace('\\', "/");
                (local_rel != Path::new(rel)).then(|| (local, j.remote.clone()))
            }),
        )
        .map_err(|e| format!("Cannot write in {}: {e}", root.display()))?;
    }
    // With scope "all", files are kept sealed as X.pbenc; the names above stay the plain ones.
    for j in &mut jobs {
        if rec.seal_for(&j.local).is_some() {
            j.local = crypt::sealed_path(&j.local);
        }
    }
    let seal = rec.seal_for(&root.join("files").join("x")).cloned();
    let files = jobs.len();
    let mut listed: Vec<PathBuf> = jobs.iter().map(|j| j.local.clone()).collect();
    // The transfer scope is assembled only after failed copies have been excluded.
    let known = stamps(&root);
    jobs.retain(|j| needs_copy_in(j, &known));
    drop(known);
    let to_copy = jobs.len();
    let needed: u64 = jobs.iter().map(|j| j.size).sum();
    if let Some(free) = free_space(dest) {
        // 200 MB spare so Windows itself is not left with a full disk.
        if needed + 200_000_000 > free {
            return Err(format!(
                "Not enough space on this computer: the backup needs {} more, but only {} is free. Free up space or choose another folder.",
                size(needed),
                size(free)
            ));
        }
    }
    let tried = jobs.clone();
    // Old sums of files about to be replaced go first, so a stopped backup leaves no wrong sum.
    let replaced: Vec<PathBuf> = jobs.iter().map(|j| j.local.clone()).collect();
    update_sums(&root, &replaced, &[], report)
        .map_err(|e| format!("Cannot write in {}: {e}", root.display()))?;
    // Bytes to copy for each tile (KINDS, then apps), so each tile shows its own progress.
    let apps_dir = root.join("apps");
    let tile = |j: &Job| {
        if j.local.starts_with(&apps_dir) {
            5
        } else {
            kind(&j.remote)
        }
    };
    let mut total = [0; 6];
    for j in &jobs {
        total[tile(j)] += j.size;
    }
    report(Msg::Tiles([0; 6], total));
    let copied = std::cell::Cell::new([0; 6]);
    let hasher = Hasher::new();
    let each = |batch: &[Job]| {
        let mut done = copied.get();
        for j in batch {
            done[tile(j)] += j.size;
            // Hashed now, while the file is fresh in memory; one cut short is left for next time.
            if !needs_copy(j) {
                hasher.add(j.local.clone());
            }
        }
        copied.set(done);
        report(Msg::Tiles(done, total));
    };
    let existed: HashSet<PathBuf> = jobs
        .iter()
        .filter(|j| j.local.exists())
        .map(|j| j.local.clone())
        .collect();
    let keep = |old: &Path| rec.keep_old(old).is_ok();
    let errors = pull(serial, jobs, &root, report, &each, &keep, seal.as_ref());
    for j in &tried {
        if !existed.contains(&j.local) && !needs_copy(j) {
            rec.added(&j.local, j.size);
        }
    }
    if stopped() {
        return Err(STOPPED.into());
    }
    if !connected(serial) {
        return Err(DISCONNECTED.into());
    }
    // A file that did not arrive whole (a full disk, say) must not get a checksum: Verify would
    // then call the broken copy good. It is copied again next time.
    let (copied, failed): (Vec<Job>, Vec<Job>) = tried.into_iter().partition(|j| !needs_copy(j));
    let failed: HashSet<PathBuf> = failed.into_iter().map(|j| j.local).collect();
    listed.retain(|p| !failed.contains(p));
    let ran: HashSet<PathBuf> = listed.iter().cloned().collect();

    let helper = pick.data.then(|| {
        status("Starting the helper on the phone. Allow it if the phone asks…".into());
        helper::start(serial)
    });
    // shortcut: a helper that starts and then fails a list gives no reason; show one when a test phone does this.
    let (helper, why) = match helper {
        Some(Ok(helper)) => (Some(helper), None),
        Some(Err(why)) => (None, Some(why)),
        None => (None, None),
    };

    // Contacts, call log and SMS as text. Many phones refuse these to ADB; the summary says so.
    status("Saving contacts, calls, messages and calendar…".into());
    let data_dir = root.join("data");
    let _ = fs::create_dir_all(if pick.data { &data_dir } else { &root });
    let mut data = Vec::new();
    let mut written = Vec::new();
    let mut notes = Vec::new();
    let mut cut = None;
    for (label, file, query) in [
        ("Contacts", "contacts.txt", "content query --uri content://com.android.contacts/data --projection contact_id:mimetype:display_name:data1"),
        ("Call history", "call_log.txt", "content query --uri content://call_log/calls --projection number:name:date:duration:type"),
        ("Messages", "sms.txt", "content query --uri content://sms --projection address:date:type:body"),
        ("Calendar", "calendar.txt", "content query --uri content://com.android.calendar/events --projection title:dtstart:dtend:allDay:eventLocation:description:rrule"),
        // Senders live under each message (mms/<id>/addr), so one loop on the phone reads them all.
        ("Picture messages", "mms.txt", "content query --uri content://mms --projection _id:date:msg_box:sub; echo; echo Parts:; content query --uri content://mms/part --projection _id:mid:ct:cl:text; echo; echo Addresses:; for id in $(content query --uri content://mms --projection _id | grep _id= | sed 's/.*_id=//'); do content query --uri content://mms/$id/addr --projection msg_id:address:type; done"),
    ]
    .into_iter()
    .filter(|_| pick.data)
    {
        let old = shell(serial, query);
        let (out, json) = helper::fuller(
            old.clone(),
            helper.as_ref().and_then(|h| h.read(file)),
        );
        // A cut-off answer still starts with "Row:" and would replace the last full copy.
        if let Some(e) = interrupted(serial) {
            cut = Some(e);
            break;
        }
        let ok = out.starts_with("Row:") || out.starts_with("No result");
        if let Some(note) = helper::note(file, &old, &out, ok, why.as_deref())
            && !notes.contains(&note)
        {
            notes.push(note);
        }
        // Read from the phone and every file of it saved.
        let (mut saved, mut parts_saved) = (ok, true);
        if ok {
            let mut save = |path: PathBuf, text: String| match keep_data(&rec, &path, &text) {
                Ok(at) => written.push(at),
                Err(_) => saved = false,
            };
            if file == "contacts.txt" {
                save(data_dir.join("contacts.vcf"), vcard(&out));
            }
            if let Some(json) = json {
                save(data_dir.join(file).with_extension("json"), json);
            }
            if file == "mms.txt" {
                let dir = data_dir.join("mms");
                parts_saved = mms_attachments(serial, &dir, rec.seal_for(&dir.join("x")));
                cut = interrupted(serial);
            }
            save(data_dir.join(file), out);
        }
        data.push((label, saved && parts_saved));
    }
    drop(helper);
    if let Some(e) = cut {
        // Their old sums no longer match what was just written.
        let _ = update_sums(&root, &written, &[], report);
        return Err(e.into());
    }
    listed.extend(written.iter().cloned());
    status("Saving checksums…".into());
    let ready = hasher.finish();
    if let Err(e) = update_sums_with(&root, &written, &listed, ready, report) {
        notes.push(sums_lost(&e));
    }
    // Only a run that looked at everything can tell what the phone no longer has.
    let mut tops: Vec<String> = Vec::new();
    if pick.files && pick.limits().is_empty() {
        tops.extend(storages.iter().map(|(_, l)| rel(&root, l)));
    }
    if pick.apps {
        tops.push("apps".into());
    }
    rec.gone(gone_from(&root, &read_sums(&root), &tops, &ran));
    rec.finish();

    let copied: Vec<PathBuf> = copied.into_iter().map(|j| j.local).collect();
    let s = Summary {
        name: model.to_string(),
        root,
        files,
        copied: to_copy.saturating_sub(errors.len()),
        errors,
        data,
        notes,
        full: true,
        pick,
    };
    write_report(&s, &copied);
    Ok((s, ran))
}

/// Windows ignores letter case, and safe_name can turn two names into one, so IMG.jpg and
/// img.jpg would overwrite each other on every run. Later ones get " (2)", " (3)"...
fn unclash(jobs: &mut [Job]) {
    jobs.sort_by(|a, b| a.remote.cmp(&b.remote));
    let mut seen = HashSet::new();
    for job in jobs {
        job.local = unclashed(&mut seen, &job.local);
    }
}

/// `path`, or `path` with " (2)", " (3)"... when `seen` already holds it in any letter case.
pub(crate) fn unclashed(seen: &mut HashSet<String>, path: &Path) -> PathBuf {
    let mut local = path.to_path_buf();
    let mut n = 1;
    while !seen.insert(local.to_string_lossy().to_lowercase()) {
        n += 1;
        let stem = path.file_stem().unwrap_or_default().to_string_lossy();
        let name = match path.extension() {
            Some(ext) => format!("{stem} ({n}).{}", ext.to_string_lossy()),
            None => format!("{stem} ({n})"),
        };
        local = path.with_file_name(name);
    }
    local
}

/// True when the local copy is missing or differs in size or time. A sealed copy is
/// compared by the size of the file inside it.
fn needs_copy(job: &Job) -> bool {
    fs::metadata(&job.local).map_or(true, |meta| differs(job, &stamp(&meta)))
}

/// Size and modified time (Unix seconds) of a file on this computer.
type Stamp = (u64, i64);

fn stamp(meta: &fs::Metadata) -> Stamp {
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs() as i64);
    (meta.len(), mtime)
}

fn differs(job: &Job, (len, mtime): &Stamp) -> bool {
    // 2 s slack: exFAT/FAT drives store times in 2-second steps.
    plain_size(&job.local, *len) != Some(job.size) || (mtime - job.mtime).abs() > 2
}

/// Every file under `dir` with its size and time, read from the folder listings. On Windows a
/// listing already holds both, so this is many times faster than asking for each file.
pub(crate) fn stamps(dir: &Path) -> HashMap<PathBuf, Stamp> {
    let mut found = HashMap::new();
    let mut todo = vec![dir.to_path_buf()];
    while let Some(dir) = todo.pop() {
        for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
            match entry.file_type() {
                Ok(t) if t.is_dir() => todo.push(entry.path()),
                Ok(t) if t.is_file() => {
                    if let Ok(meta) = entry.metadata() {
                        found.insert(entry.path(), stamp(&meta));
                    }
                }
                _ => {}
            }
        }
    }
    found
}

/// `needs_copy`, answered from `stamps` when it lists the file. A file it does not list is
/// asked about directly: its name may differ from the listing only in letter case.
fn needs_copy_in(job: &Job, known: &HashMap<PathBuf, Stamp>) -> bool {
    known
        .get(&job.local)
        .map_or_else(|| needs_copy(job), |s| differs(job, s))
}

/// Copies jobs with one `adb pull` per folder (one per file is far slower), then checks each
/// file. Returns the files that did not arrive. `each` hears of every batch once it is pulled.
/// `keep` moves an older copy aside before a new one replaces it; false leaves the old one.
fn pull(
    serial: &str,
    jobs: Vec<Job>,
    root: &Path,
    report: &dyn Fn(Msg),
    each: &dyn Fn(&[Job]),
    keep: &dyn Fn(&Path) -> bool,
    seal: Option<&crypt::Key>,
) -> Vec<String> {
    let total = jobs.len();
    let mut done = 0;
    let mut errors = Vec::new();
    let mut by_dir: BTreeMap<PathBuf, Vec<Job>> = BTreeMap::new();
    let mut sealed_by_dir: BTreeMap<PathBuf, Vec<Job>> = BTreeMap::new();
    let mut single = Vec::new();
    let tmp = root.join(".pulling");
    for job in jobs {
        // Sealed files are pulled into a temporary folder a folder at a time, then sealed.
        if is_sealed(&job.local) {
            let plain = plain_path(&job.local);
            let same_name =
                plain.file_name().and_then(|n| n.to_str()) == job.remote.rsplit('/').next();
            match (same_name && seal.is_some(), job.local.parent()) {
                (true, Some(dir)) => sealed_by_dir
                    .entry(dir.to_path_buf())
                    .or_default()
                    .push(job),
                _ => single.push(job),
            }
            continue;
        }
        // adb pull into a folder keeps the phone's file name, so renamed files go one by one.
        let same_name =
            job.local.file_name().and_then(|n| n.to_str()) == job.remote.rsplit('/').next();
        // A file that is already there goes one by one through a temp file: pulling over it
        // would leave it cut short when Stop or an unplug ends the pull.
        // shortcut: changed files copy one by one, slow only when thousands changed at once.
        let fresh = same_name && !too_long(&job.local) && !job.local.exists();
        match (fresh, job.local.parent()) {
            (true, Some(dir)) => by_dir.entry(dir.to_path_buf()).or_default().push(job),
            _ => single.push(job),
        }
    }

    for (dir, jobs) in by_dir {
        let now = dir.strip_prefix(root).unwrap_or(&dir).display().to_string();
        if let Err(e) = fs::create_dir_all(&dir) {
            errors.extend(jobs.iter().map(|j| format!("{}: {e}", j.remote)));
            done += jobs.len();
            continue;
        }
        // Keep each command line well under Windows' 32,767-character limit, and batches small
        // enough that progress moves inside a big Camera folder.
        let mut start = 0;
        while start < jobs.len() {
            report(Msg::Progress {
                done: done + start,
                total,
                now: now.clone(),
            });
            let mut end = start;
            let mut len = 0;
            while end < jobs.len()
                && end - start < 200
                && (end == start || len + jobs[end].remote.len() < 20_000)
            {
                len += jobs[end].remote.len() + 3;
                end += 1;
            }
            if hold() {
                return errors;
            }
            let mut c = adb();
            c.args(["-s", serial, "pull", "-a"])
                .args(jobs[start..end].iter().map(|j| &j.remote))
                .arg(&dir);
            run(c);
            each(&jobs[start..end]);
            start = end;
        }
        record_failures(&jobs, &mut errors);
        done += jobs.len();
    }

    let batch_dir = tmp.join("batch");
    for (dir, jobs) in sealed_by_dir {
        let now = dir.strip_prefix(root).unwrap_or(&dir).display().to_string();
        let Some(key) = seal else { continue };
        for (n, batch) in jobs.chunks(100).enumerate() {
            report(Msg::Progress {
                done: done + n * 100,
                total,
                now: now.clone(),
            });
            if hold() {
                let _ = fs::remove_dir_all(&tmp);
                return errors;
            }
            let _ = fs::remove_dir_all(&batch_dir);
            if fs::create_dir_all(&batch_dir)
                .and_then(|()| fs::create_dir_all(&dir))
                .is_err()
            {
                continue;
            }
            let mut c = adb();
            c.args(["-s", serial, "pull", "-a"])
                .args(batch.iter().map(|j| &j.remote))
                .arg(&batch_dir);
            run(c);
            for job in batch {
                let name = job.remote.rsplit('/').next().unwrap_or_default();
                seal_pulled(&batch_dir.join(name), job, key, keep);
            }
            each(batch);
        }
        record_failures(&jobs, &mut errors);
        done += jobs.len();
    }

    for job in &single {
        if hold() {
            break;
        }
        report(Msg::Progress {
            done,
            total,
            now: job.remote.clone(),
        });
        if let Some(dir) = job.local.parent() {
            let _ = fs::create_dir_all(dir);
        }
        if let (true, Some(key)) = (is_sealed(&job.local), seal) {
            let short = tmp.join("file");
            let _ = fs::create_dir_all(&tmp);
            let _ = fs::remove_file(&short);
            let mut c = adb();
            c.args(["-s", serial, "pull", "-a", &job.remote])
                .arg(&short);
            run(c);
            seal_pulled(&short, job, key, keep);
        } else if too_long(&job.local) || job.local.exists() {
            // adb.exe cannot write past 260 characters; Rust's fs can, so pull short and move.
            let short = tmp.join("file");
            let _ = fs::create_dir_all(&tmp);
            let _ = fs::remove_file(&short);
            let mut c = adb();
            c.args(["-s", serial, "pull", "-a", &job.remote])
                .arg(&short);
            run(c);
            // Only a whole file replaces the one in the backup, and only once the old one is kept.
            if fs::metadata(&short).is_ok_and(|m| m.len() == job.size) && keep(&job.local) {
                let _ = fs::rename(&short, &job.local);
            }
        } else {
            let mut c = adb();
            c.args(["-s", serial, "pull", "-a", &job.remote])
                .arg(&job.local);
            run(c);
        }
        each(std::slice::from_ref(job));
        done += 1;
    }
    let _ = fs::remove_dir_all(&tmp);
    record_failures(&single, &mut errors);
    report(Msg::Progress {
        done,
        total,
        now: String::new(),
    });
    errors
}

/// Seals a whole pulled file into the job's place, once the older copy is kept. A cut-short
/// file is dropped and counts as not copied.
fn seal_pulled(pulled: &Path, job: &Job, key: &crypt::Key, keep: &dyn Fn(&Path) -> bool) {
    if !fs::metadata(pulled).is_ok_and(|m| m.len() == job.size) {
        let _ = fs::remove_file(pulled);
        return;
    }
    if let Ok(part) = seal_beside(pulled, &job.local, key, Some(job.mtime)) {
        if keep(&job.local) {
            let _ = fs::rename(&part, &job.local);
        } else {
            let _ = fs::remove_file(&part);
        }
    }
}

/// Paths near Windows' 260-character limit, which adb.exe cannot write to.
pub fn too_long(path: &Path) -> bool {
    path.as_os_str().len() > 240
}

fn record_failures(jobs: &[Job], errors: &mut Vec<String>) {
    errors.extend(
        jobs.iter()
            .filter(|j| needs_copy(j))
            .map(|j| format!("{} -> {}", j.remote, j.local.display())),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backup::checksums::{CHECKSUMS, verify};
    use crate::backup::report::REPORT;
    use crate::job::STOP;
    use crate::library::{file_as_of, runs};
    use crate::password::{Scope, forget, key, protect, set_password, unlock, unprotect};
    use crate::phone::{Phone, detect, shell_each};
    use crate::restore::{
        backup_files, restore_apps, restore_files, restore_version, saved_apps, saved_files,
    };
    use crate::store::{needs_password, read_text, write_file};
    use crate::words::files;
    use std::collections::BTreeSet;
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    #[test]
    fn parses_stat_lines() {
        assert_eq!(
            parse_stat("1234 1700000000 /sdcard/DCIM/a b.jpg"),
            Some((1234, 1700000000, "/sdcard/DCIM/a b.jpg"))
        );
        assert_eq!(parse_stat("find: /sdcard/x: Permission denied"), None);
        assert_eq!(parse_stat(""), None);
    }

    #[test]
    fn protected_files_are_listed_and_compared_by_their_own_name_and_size() {
        let root = std::env::temp_dir().join(format!("pb-all-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("files/DCIM")).unwrap();
        fs::create_dir_all(root.join("apps/com.x")).unwrap();
        set_password(&root, "pw", Scope::All).unwrap();
        assert!(!needs_password(&root, true));
        let k = key(&root).unwrap();

        // A photo pulled to a temporary file, sealed in place with the phone's time.
        let tmp = root.join("pulled.jpg");
        fs::write(&tmp, "photo bytes").unwrap();
        let photo = crypt::sealed_path(&root.join("files/DCIM/a.jpg"));
        let part = seal_beside(&tmp, &photo, &k, Some(1_700_000_000)).unwrap();
        assert!(!tmp.exists());
        fs::rename(&part, &photo).unwrap();
        let job = |size, mtime| Job {
            remote: "/sdcard/DCIM/a.jpg".into(),
            size,
            mtime,
            local: photo.clone(),
        };
        assert!(!needs_copy(&job(11, 1_700_000_000)));
        assert!(needs_copy(&job(12, 1_700_000_000)));
        assert!(needs_copy(&job(11, 1_700_000_100)));

        write_file(&root, &root.join("apps/com.x/base.apk"), b"apk").unwrap();
        let (jobs, _) = saved_files(&root, None).unwrap();
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].remote, "/sdcard/DCIM/a.jpg");
        assert_eq!(jobs[0].size, 11);
        assert_eq!(jobs[0].local, photo);
        let apps = saved_apps(&root).unwrap();
        assert_eq!(apps[0].1, [root.join("apps/com.x/base.apk.pbenc")]);

        // Two identical sealed photos are found as copies, though their sealed bytes differ.
        write_file(&root, &root.join("files/DCIM/b.jpg"), b"photo bytes").unwrap();
        let dupes = crate::tools::duplicates(&root, &|_| {}).unwrap();
        assert_eq!(dupes.len(), 1);
        assert_eq!(dupes[0].len(), 2);

        // Photos export opened, under their own names.
        let out = root.join("exports/photos");
        crate::export::sort_photos_for_test(&root, &out);
        let mut exported = Vec::new();
        let mut stack = vec![out.clone()];
        while let Some(d) = stack.pop() {
            for e in fs::read_dir(&d).unwrap().flatten() {
                match e.path() {
                    p if p.is_dir() => stack.push(p),
                    p => exported.push(p.to_string_lossy().into_owned()),
                }
            }
        }
        assert!(
            exported.iter().any(|p| p.ends_with("a.jpg")),
            "{exported:?}"
        );
        assert!(exported.iter().all(|p| !p.ends_with(".pbenc")));

        forget(&root);
        assert!(needs_password(&root, true) && needs_password(&root, false));
        let _ = fs::remove_dir_all(&root);
        let data_only = std::env::temp_dir().join(format!("pb-data-only-{}", std::process::id()));
        set_password(&data_only, "pw", Scope::Data).unwrap();
        forget(&data_only);
        assert!(!needs_password(&data_only, true) && needs_password(&data_only, false));
        let _ = fs::remove_dir_all(&data_only);
    }

    #[test]
    fn renames_clashing_names() {
        let job = |remote: &str, local: &str| Job {
            remote: remote.into(),
            size: 0,
            mtime: 0,
            local: PathBuf::from(local),
        };
        let mut jobs = vec![
            job("/sdcard/b", "x/IMG.jpg"),
            job("/sdcard/a", "x/img.jpg"),
            job("/sdcard/c", "x/img.JPG"),
            job("/sdcard/d", "x/notes"),
        ];
        unclash(&mut jobs);
        let locals: Vec<_> = jobs
            .iter()
            .map(|j| j.local.to_string_lossy().replace('\\', "/"))
            .collect();
        assert_eq!(
            locals,
            ["x/img.jpg", "x/IMG (2).jpg", "x/img (3).JPG", "x/notes"]
        );
    }

    /// Backs up and restores a real phone or emulator. Run with
    /// `PB_E2E_SERIAL=emulator-5554 cargo test e2e -- --ignored --nocapture`.
    /// Expects the files that docs/e2e-seed.sh puts in /sdcard/E2E.
    #[test]
    #[ignore]
    fn e2e_backup_and_restore() {
        let serial = std::env::var("PB_E2E_SERIAL").expect("PB_E2E_SERIAL");
        let dest = std::env::temp_dir().join(format!("pb-e2e-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dest);
        let all = Pick {
            files: true,
            apps: true,
            data: true,
            ..Pick::default()
        };
        let quiet = |_: Msg| {};
        let first = adb_backup(&serial, "E2E", &dest, all.clone(), &quiet).unwrap();
        println!(
            "first: files {} copied {} errors {:?} data {:?}",
            first.files, first.copied, first.errors, first.data
        );
        assert!(first.notes.is_empty(), "{:?}", first.notes);
        let report = fs::read_to_string(first.root.join(REPORT)).unwrap();
        assert!(
            report.contains(
                &["files", "E2E", "Camera", "IMG.jpg"]
                    .iter()
                    .collect::<PathBuf>()
                    .display()
                    .to_string()
            ),
            "{report}"
        );
        assert!(first.errors.is_empty(), "{:?}", first.errors);
        let e2e = first.root.join("files").join("E2E");
        for (name, body) in [
            // Shared storage ignores case, so img.jpg replaced IMG.jpg on the phone itself.
            ("Camera/IMG.jpg", "two2\n"),
            ("Docs/it's $x.txt", "q\n"),
            ("Docs/trailing dot_", "d\n"),
            ("Docs/_CON.txt", "e\n"),
            ("Docs/ünïcødé 日本.txt", "u\n"),
            ("Docs/empty.bin", ""),
            ("Docs/ leading space.txt", "lead\n"),
            ("Docs/-dash.txt", "dash\n"),
            ("sp ace dir/x y.txt", "s\n"),
            ("many/f450.txt", "450\n"),
        ] {
            assert_eq!(
                fs::read_to_string(e2e.join(name)).unwrap_or_else(|e| panic!("{name}: {e}")),
                body,
                "{name}"
            );
        }
        assert!(!e2e.join(".thumbnails").exists());
        assert_eq!(
            fs::metadata(e2e.join("Camera/big.bin")).unwrap().len(),
            20 << 20
        );
        let deep: PathBuf = (1..=12)
            .fold(e2e.join("deep"), |p, i| {
                p.join(format!("folder_with_a_fairly_long_name_{i}"))
            })
            .join("deepfile.txt");
        assert_eq!(fs::read_to_string(&deep).unwrap(), "deep\n");
        assert!(first.root.join("apps").read_dir().unwrap().count() > 0);
        let vcf = fs::read_to_string(first.root.join("data").join("contacts.vcf")).unwrap();
        println!("{vcf}");
        assert!(vcf.contains("TEL:+1 555 0100"));
        let data = first.root.join("data");
        let read = |name: &str| fs::read_to_string(data.join(name)).unwrap_or_default();
        assert!(read("calendar.txt").contains("title=E2E dentist"));
        let mms = read("mms.txt");
        assert!(
            mms.contains("text=Hello from MMS") && mms.contains("address=+15550100"),
            "{mms}"
        );
        let pic = fs::read_dir(data.join("mms"))
            .unwrap()
            .flatten()
            .find(|e| e.file_name().to_string_lossy().ends_with("_e2e.jpg"))
            .expect("the picture of the picture message");
        assert_eq!(fs::read_to_string(pic.path()).unwrap(), "JPEGDATA\n");
        // The Read page finds the message and its saved attachment.
        let book = crate::export::book_as_of(&first.root, None).unwrap();
        let said = book
            .threads
            .iter()
            .flat_map(|t| &t.messages)
            .find(|m| m.text == "Hello from MMS")
            .expect("the picture message in a conversation");
        assert_eq!(said.files.len(), 1);
        assert_eq!(said.files[0].1.as_deref(), Some(pic.path().as_path()));
        let wa = e2e.join("WhatsApp/Media/WhatsApp Images");
        assert!(wa.join("IMG-received.jpg").exists());
        assert!(!wa.join("Sent").exists() && !e2e.join(".cache").exists());
        assert!(!e2e.join("WhatsApp/Media/WhatsApp Stickers").exists());

        let sums = fs::read_to_string(first.root.join(CHECKSUMS)).unwrap();
        assert!(sums.contains("  files/E2E/Docs/_CON.txt\n"), "{sums}");
        assert!(sums.contains("  data/contacts.vcf\n"), "{sums}");
        assert!(!sums.contains(&format!("  {REPORT}\n")), "{sums}");

        // Sizes before a backup see the same files, without the junk.
        let (sizes, apps) = measure(&serial);
        assert!(apps > 0);
        assert!(sizes.contains(&("E2E/Camera/big.bin".into(), 20 << 20)));
        assert!(!sizes.iter().any(|(p, _)| p.starts_with("E2E/.cache/")));

        // Only one folder, only documents, nothing over 1 MB.
        let some = Pick {
            apps: false,
            data: false,
            folders: BTreeSet::from(["E2E".to_string()]),
            kinds: [false, false, false, true, false],
            max_size: Some(1_000_000),
            ..Pick::default()
        };
        let dest2 = dest.join("some");
        let part = adb_backup(&serial, "E2E", &dest2, some, &quiet).unwrap();
        let held = backup_files(&part.root, None).unwrap();
        assert!(held.iter().all(|(p, ..)| {
            p.starts_with(part.root.join("files").join("E2E"))
                && p.extension().is_some_and(|e| e == "txt")
        }));
        assert_eq!(held.len(), part.files);
        assert!(part.root.join("files/E2E/Docs/a_b.txt").exists());
        let _ = fs::remove_dir_all(&dest2);

        let again = adb_backup(&serial, "E2E", &dest, all.clone(), &quiet).unwrap();
        assert_eq!(
            (again.copied, again.files, again.errors.len()),
            (0, first.files, 0)
        );
        assert_eq!(
            fs::read_to_string(first.root.join(CHECKSUMS)).unwrap(),
            sums
        );
        let msg = verify(&first.root, &quiet).unwrap();
        assert!(msg.starts_with("All "), "{msg}");

        // A file that changed on the phone replaces the old copy whole, through the temp folder.
        shell(&serial, "echo changed > /sdcard/E2E/Docs/-dash.txt");
        let changed = adb_backup(&serial, "E2E", &dest, all.clone(), &quiet).unwrap();
        assert_eq!((changed.copied, changed.errors.len()), (1, 0));
        assert_eq!(
            fs::read_to_string(e2e.join("Docs/-dash.txt")).unwrap(),
            "changed\n"
        );
        assert!(!first.root.join(".pulling").exists());
        let msg = verify(&first.root, &quiet).unwrap();
        assert!(msg.starts_with("All "), "{msg}");

        // Restore: delete some files on the phone, then bring them back.
        let deep_remote = (1..=12).fold("/sdcard/E2E/deep".to_string(), |p, i| {
            format!("{p}/folder_with_a_fairly_long_name_{i}")
        }) + "/deepfile.txt";
        let gone = [
            "/sdcard/E2E/Docs/it's $x.txt",
            "/sdcard/E2E/Docs/ünïcødé 日本.txt",
            "/sdcard/E2E/Docs/empty.bin",
            "/sdcard/E2E/many/f7.txt",
            "/sdcard/E2E/Docs/CON.txt",
            "/sdcard/E2E/Docs/trailing dot.",
            &deep_remote,
        ];
        shell_each(&serial, "rm -f", &gone);
        // adb shell on Windows turns LF into CRLF.
        let sh = |cmd: &str| shell(&serial, cmd).replace("\r\n", "\n");
        // Choosing files restores only those.
        let one = HashSet::from([first.root.join("files/E2E/many/f7.txt")]);
        let (msg, _) = restore_files(&serial, &first.root, Some(&one), None, true, &quiet).unwrap();
        assert!(msg.starts_with("Files: will copy 1 file ("), "{msg}");
        let (msg, _) = restore_files(&serial, &first.root, None, None, true, &quiet).unwrap();
        assert!(
            msg.starts_with(&format!("Files: will copy {} (", files(gone.len()))),
            "{msg}"
        );
        let (msg, failed) = restore_files(&serial, &first.root, None, None, false, &quiet).unwrap();
        println!("restore: {msg}");
        assert_eq!(failed, 0, "{msg}");
        assert!(
            msg.starts_with(&format!("Copied {} back", files(gone.len()))),
            "{msg}"
        );
        assert_eq!(sh("cat '/sdcard/E2E/Docs/it'\\''s $x.txt'"), "q\n");
        assert_eq!(
            sh("cat '/sdcard/E2E/Docs/CON.txt' '/sdcard/E2E/Docs/trailing dot.'"),
            "e\nd\n"
        );
        assert_eq!(sh(&format!("cat {}", sh_quote(&deep_remote))), "deep\n");
        // Windows-safe names stay on the computer, never copied back as extra files.
        assert_eq!(sh("ls /sdcard/E2E/Docs | grep -c -e _CON -e 'dot_'"), "0\n");
        let (msg, _) = restore_files(&serial, &first.root, None, None, false, &quiet).unwrap();
        assert!(msg.starts_with("Copied 0 files back"), "{msg}");
        // Every saved app is still installed, so nothing is reinstalled.
        let (msg, _) = restore_apps(&serial, &first.root, None, true, &quiet).unwrap();
        assert_eq!(msg, "Apps: every saved app is already on the phone.");
        let (msg, _) = restore_apps(&serial, &first.root, None, false, &quiet).unwrap();
        assert!(msg.starts_with("Installed 0 of"), "{msg}");
        fs::remove_dir_all(&dest).unwrap();
    }

    /// Needs the same emulator on USB (PB_E2E_SERIAL) and on TCP (`adb connect 127.0.0.1:5555`).
    #[test]
    #[ignore]
    fn e2e_stop_disconnect_and_duplicate() {
        let serial = std::env::var("PB_E2E_SERIAL").expect("PB_E2E_SERIAL");
        let tcp = "127.0.0.1:5555";
        let adb_count = || {
            detect()
                .iter()
                .filter(|p| matches!(p, Phone::Adb { .. }))
                .count()
        };
        assert_eq!(adb_count(), 1, "one phone on USB and TCP is listed once");

        let dest = std::env::temp_dir().join(format!("pb-e2e-stop-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dest);
        let pick = Pick {
            files: true,
            apps: false,
            data: false,
            ..Pick::default()
        };
        let quiet = |_: Msg| {};
        // Interrupt after the first folder is copied, not after a fixed time: a fast phone
        // finishes the whole seed before any timer fires.
        fn after_first_folder(act: impl Fn()) -> impl Fn(Msg) {
            let seen = std::cell::Cell::new(0);
            move |m| {
                if matches!(m, Msg::Progress { .. }) {
                    seen.set(seen.get() + 1);
                    if seen.get() == 2 {
                        act();
                    }
                }
            }
        }
        let stop = || STOP.store(true, Ordering::Relaxed);
        let r = adb_backup(
            &serial,
            "E2E",
            &dest,
            pick.clone(),
            &after_first_folder(stop),
        );
        assert_eq!(r.err().as_deref(), Some(STOPPED));
        // The phone list keeps working after a stopped job.
        assert_eq!(adb_count(), 1, "still listed once after Stop");
        STOP.store(false, Ordering::Relaxed);

        let unplug = || {
            let _ = adb().args(["disconnect", tcp]).output();
        };
        let _ = fs::remove_dir_all(&dest);
        let r = adb_backup(tcp, "E2E", &dest, pick.clone(), &after_first_folder(unplug));
        assert_eq!(r.err().as_deref(), Some(DISCONNECTED));
        // Interrupted copies are never mistaken for finished ones.
        let again = adb_backup(&serial, "E2E", &dest, pick.clone(), &quiet).unwrap();
        assert!(
            again.errors.is_empty() && again.copied > 0,
            "{:?}",
            again.errors
        );
        let _ = fs::remove_dir_all(&dest);
    }

    /// Backs up three times with a file changed on the phone in between, then restores the
    /// first version: its copy of the file comes back, and history holds each replaced copy.
    #[test]
    #[ignore]
    fn e2e_history_keeps_every_version() {
        let serial = std::env::var("PB_E2E_SERIAL").expect("PB_E2E_SERIAL");
        let dest = std::env::temp_dir().join(format!("pb-e2e-history-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dest);
        let pick = Pick {
            apps: false,
            data: false,
            folders: ["E2E".to_string()].into(),
            ..Pick::default()
        };
        let quiet = |_: Msg| {};
        let put = |text: &str| {
            shell(
                &serial,
                &format!("echo {text} > /sdcard/E2E/Docs/history.txt"),
            );
            // Two seconds apart, so the phone's file time moves past the 2 s slack.
            std::thread::sleep(Duration::from_secs(3));
        };
        put("first");
        let one = adb_backup(&serial, "E2E", &dest, pick.clone(), &quiet).unwrap();
        put("second");
        adb_backup(&serial, "E2E", &dest, pick.clone(), &quiet).unwrap();
        put("third");
        adb_backup(&serial, "E2E", &dest, pick.clone(), &quiet).unwrap();
        let root = one.root;
        let runs = runs(&root);
        assert_eq!(runs.len(), 3, "{runs:?}");
        let path = "files/E2E/Docs/history.txt";
        let text =
            |v: Option<&str>| fs::read_to_string(file_as_of(&root, v, path).unwrap()).unwrap();
        assert_eq!(text(Some(&runs[0].name)), "first\n");
        assert_eq!(text(Some(&runs[1].name)), "second\n");
        assert_eq!(text(None), "third\n");
        // Unchanged files are not copied into history.
        let sizes: u64 = runs.iter().flat_map(|r| &r.replaced).map(|r| r.size).sum();
        assert_eq!(sizes, 13);

        shell(&serial, "rm /sdcard/E2E/Docs/history.txt");
        let only: HashSet<PathBuf> = backup_files(&root, Some(&runs[0].name))
            .unwrap()
            .into_iter()
            .map(|f| f.0)
            .filter(|f| f.ends_with("history.txt"))
            .collect();
        assert_eq!(only.len(), 1);
        let files_only = Pick {
            apps: false,
            ..Pick::default()
        };
        let (said, failed) = restore_version(
            &serial,
            "E2E",
            &root,
            files_only,
            Some(&only),
            Some(&runs[0].name),
            false,
            &quiet,
        )
        .unwrap();
        assert_eq!(failed, 0, "{said}");
        assert_eq!(
            shell(&serial, "cat /sdcard/E2E/Docs/history.txt"),
            "first\n"
        );
        let _ = fs::remove_dir_all(&dest);
    }

    /// Needs a phone or emulator (PB_E2E_SERIAL). A backup protected with scope "all" keeps its
    /// files and data sealed, skips unchanged files, passes Verify without the key, restores an
    /// older sealed version to the phone, and comes back plain when the password goes.
    #[test]
    #[ignore]
    fn e2e_password_protected_backup() {
        let serial = std::env::var("PB_E2E_SERIAL").expect("PB_E2E_SERIAL");
        let dest = std::env::temp_dir().join(format!("pb-e2e-password-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dest);
        let pick = Pick {
            apps: false,
            folders: ["E2E".to_string()].into(),
            ..Pick::default()
        };
        let quiet = |_: Msg| {};
        let put = |text: &str| {
            shell(
                &serial,
                &format!("mkdir -p /sdcard/E2E/Docs; echo {text} > /sdcard/E2E/Docs/secret.txt"),
            );
            std::thread::sleep(Duration::from_secs(3));
        };
        put("first");
        let one = adb_backup(&serial, "E2E", &dest, pick.clone(), &quiet).unwrap();
        let root = one.root;
        set_password(&root, "e2e password", Scope::All).unwrap();
        protect(&root, &quiet).unwrap();
        let sealed = root.join("files/E2E/Docs/secret.txt.pbenc");
        assert!(sealed.exists() && !root.join("files/E2E/Docs/secret.txt").exists());

        put("second");
        let two = adb_backup(&serial, "E2E", &dest, pick.clone(), &quiet).unwrap();
        // Only the changed file was copied again, though every file is sealed.
        assert_eq!(two.copied, 1, "{:?}", two.errors);
        assert_eq!(read_text(&sealed).unwrap(), "second\n");
        if root.join("data").is_dir() {
            let plain_data = walk_files(&root.join("data"));
            assert!(plain_data.iter().all(|p| is_sealed(p)), "{plain_data:?}");
        }
        forget(&root);
        assert!(verify(&root, &quiet).is_ok());
        unlock(&root, "e2e password").unwrap();

        let runs = runs(&root);
        let first = runs.first().unwrap().name.clone();
        shell(&serial, "rm /sdcard/E2E/Docs/secret.txt");
        let only: HashSet<PathBuf> = backup_files(&root, Some(&first))
            .unwrap()
            .into_iter()
            .map(|f| f.0)
            .filter(|f| f.to_string_lossy().contains("secret.txt"))
            .collect();
        let files_only = Pick {
            apps: false,
            ..Pick::default()
        };
        let (said, failed) = restore_version(
            &serial,
            "E2E",
            &root,
            files_only,
            Some(&only),
            Some(&first),
            false,
            &quiet,
        )
        .unwrap();
        assert_eq!(failed, 0, "{said}");
        assert_eq!(shell(&serial, "cat /sdcard/E2E/Docs/secret.txt"), "first\n");

        unprotect(&root, &quiet).unwrap();
        assert_eq!(
            fs::read_to_string(root.join("files/E2E/Docs/secret.txt")).unwrap(),
            "second\n"
        );
        assert!(verify(&root, &quiet).is_ok());
        let _ = fs::remove_dir_all(&dest);
    }

    /// Every file under `dir`.
    fn walk_files(dir: &Path) -> Vec<PathBuf> {
        let (mut out, mut stack) = (Vec::new(), vec![dir.to_path_buf()]);
        while let Some(d) = stack.pop() {
            for e in fs::read_dir(&d).into_iter().flatten().flatten() {
                match e.path() {
                    p if p.is_dir() => stack.push(p),
                    p => out.push(p),
                }
            }
        }
        out
    }

    /// Needs the emulator (PB_E2E_SERIAL). Stop during the contacts, calls and messages step ends
    /// the backup and leaves the last full copy of that data as it was.
    #[test]
    #[ignore]
    fn e2e_stop_in_data_step_keeps_old_data() {
        let serial = std::env::var("PB_E2E_SERIAL").expect("PB_E2E_SERIAL");
        let dest = std::env::temp_dir().join(format!("pb-e2e-data-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dest);
        let pick = Pick {
            files: false,
            apps: false,
            data: true,
            ..Pick::default()
        };
        let first = adb_backup(&serial, "E2E", &dest, pick.clone(), &|_| {}).unwrap();
        let sms = first.root.join("data").join("sms.txt");
        let before = fs::read_to_string(&sms).unwrap();
        assert!(!before.is_empty());
        // The helper read the contacts and is gone again.
        assert!(first.root.join("data").join("contacts.json").exists());
        assert!(first.root.join("data").join("calendar.json").exists());
        assert_eq!(
            shell(&serial, "pm list packages org.phonebackup.companion"),
            ""
        );
        let stop_when_saving = |m: Msg| {
            if matches!(&m, Msg::Status(s) if s.starts_with("Saving contacts")) {
                STOP.store(true, Ordering::Relaxed);
            }
        };
        let r = adb_backup(&serial, "E2E", &dest, pick, &stop_when_saving);
        STOP.store(false, Ordering::Relaxed);
        assert_eq!(r.err().as_deref(), Some(STOPPED));
        assert_eq!(fs::read_to_string(&sms).unwrap(), before);
        let _ = fs::remove_dir_all(&dest);
    }

    #[test]
    fn folder_listing_answers_like_asking_each_file() {
        let root = std::env::temp_dir().join(format!("pb-stamps-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("a/b")).unwrap();
        fs::write(root.join("a/b/x.jpg"), "12345").unwrap();
        fs::write(root.join("top.txt"), "").unwrap();
        let known = stamps(&root);
        let job = |local: &str, size: u64| {
            let local = root.join(local);
            let mtime = fs::metadata(&local)
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_secs() as i64);
            Job {
                remote: String::new(),
                size,
                mtime,
                local,
            }
        };
        let checks = [
            job("a/b/x.jpg", 5),
            job("a/b/x.jpg", 6),
            job("top.txt", 0),
            job("gone.txt", 0),
        ];
        let answers: Vec<_> = checks.iter().map(|j| needs_copy_in(j, &known)).collect();
        let direct: Vec<_> = checks.iter().map(needs_copy).collect();
        fs::remove_dir_all(&root).unwrap();
        assert_eq!(known.len(), 2);
        assert_eq!(answers, [false, true, false, true]);
        assert_eq!(answers, direct);
    }

    #[test]
    fn missing_local_file_needs_copy() {
        let job = Job {
            remote: "/sdcard/x".into(),
            size: 1,
            mtime: 0,
            local: PathBuf::from("does/not/exist"),
        };
        assert!(needs_copy(&job));
    }
}
