//! The reports a backup and a restore leave beside the files, and facts for fixing problems.

use crate::backup::adb::is_piece_list;
use crate::backup::checksums::holds_phone_files;
use crate::backup::{Kept, Summary};
use crate::disk::{BackupRel, BackupRoot, Bytes, write_whole};
use crate::phone::{QUICK, adb, adb_path, logged_for, windows_tool};
use crate::restore::PERSONAL;
use crate::words::{count, files, size};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Output;

/// Rewritten by every backup; also tells the Restore tab when the last backup ran.
pub const REPORT: &str = "report.txt";

/// What the report says of a kind of personal data the phone kept to itself.
const REFUSED: &str = "the phone did not allow reading it";

/// Which of `restore::PERSONAL` the last backup into `root` was refused by the phone, as its
/// report says: a backup without them is then not the same as a phone without them.
pub(crate) fn refused_last(root: &Path) -> [bool; 4] {
    let report = std::fs::read_to_string(root.at(&BackupRel::fixed(REPORT))).unwrap_or_default();
    PERSONAL.map(|kind| report.lines().any(|l| l == format!("{kind}: {REFUSED}")))
}

/// Written by every restore, next to the backup's own report.
pub const RESTORE_REPORT: &str = "restore-report.txt";

/// Saves a plain-text report the user can open, keep or share.
pub fn save_report(path: &Path, title: &str, body: &str) -> std::io::Result<()> {
    let text = format!(
        "Phone Backup {}\n{title}, {}\n\n{body}\n",
        env!("CARGO_PKG_VERSION"),
        now_text()
    );
    write_whole(path, text.as_bytes())
}

/// Saves a page of what the phone says about itself, to print or show a buyer. The serial number
/// and IMEI stay out, since this page is meant to be handed over.
pub fn phone_report(serial: &str, path: &Path) -> Result<(), String> {
    // Not stoppable like `shell`, for the same reason as phone_id.
    let ask = |cmd: &str| {
        logged_for(adb().args(["-s", serial, "shell", cmd]), QUICK)
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default()
    };
    let body = phone_report_body(
        &ask("getprop"),
        &ask("dumpsys battery"),
        &ask("df -k /data"),
    );
    if body.is_empty() {
        return Err(
            "The phone did not answer. Check that it is still connected, then try again.".into(),
        );
    }
    save_report(path, "Phone report", &body)
        .map_err(|e| format!("Cannot save the report: {e}. Choose another folder, then try again."))
}

/// The report's lines from `getprop`, `dumpsys battery` and `df -k`. A value the phone does not
/// give is left out, never guessed.
fn phone_report_body(getprop: &str, battery: &str, df: &str) -> String {
    let prop = |key: &str| {
        getprop.lines().find_map(|l| {
            let value = l.strip_prefix(&format!("[{key}]: ["))?.strip_suffix(']')?;
            (!value.is_empty()).then(|| value.to_string())
        })
    };
    let reading = |key: &str| {
        battery
            .lines()
            .find_map(|l| l.trim().strip_prefix(key)?.strip_prefix(": "))
    };
    // The last line ends in total, used, free, percent, mount; a long disk name can take its own
    // line before it.
    let storage = df.lines().last().and_then(|l| {
        let kb = |word: &str| word.parse().ok().map(|n| size(Bytes::kib(n).into()));
        // From the end: mount, percent, free, then used.
        let mut back = l.split_whitespace().rev().skip(2);
        let free = kb(back.next()?)?;
        let used = kb(back.next()?)?;
        Some(format!("{used} used, {free} free"))
    });
    // The numbers are Android's BatteryManager.BATTERY_HEALTH_* values; 1 means unknown.
    let condition = reading("health").and_then(|h| match h {
        "2" => Some("Good"),
        "3" => Some("Overheating"),
        "4" => Some("Dead"),
        "5" => Some("Over voltage"),
        "6" => Some("Faulty"),
        "7" => Some("Too cold"),
        _ => None,
    });
    let lines = [
        ("Model", prop("ro.product.model")),
        ("Maker", prop("ro.product.manufacturer")),
        ("Android version", prop("ro.build.version.release")),
        ("Security patch", prop("ro.build.version.security_patch")),
        ("Storage", storage),
        ("Battery level", reading("level").map(|l| format!("{l}%"))),
        (
            "Battery condition, as the phone reports it",
            condition.map(|c| format!("{c}. This does not measure how worn the battery is.")),
        ),
    ];
    lines
        .into_iter()
        .filter_map(|(what, value)| Some(format!("{what}: {}", value?)))
        .collect::<Vec<_>>()
        .join("\n")
}

/// How many phone files and app installers the backup holds, from its checksums: every run's
/// files, not only this run's choice. Personal data is told apart in the report, and the list
/// of each app's pieces is the app's own note, not a file from the phone.
pub(crate) fn held_files(sums: &BTreeMap<BackupRel, String>) -> usize {
    sums.keys()
        .filter(|k| holds_phone_files(k) && !k.starts_with("data/") && !is_piece_list(k))
        .count()
}

/// Said wherever saved contacts are named: their photos are saved small, for a restore only.
pub const CONTACT_PHOTOS: &str = "Contact photos are saved small and come back with a restore. The contacts.vcf file has no photos.";

/// The backup's report: what it holds (`held` files, None when its checksums could not be
/// saved or read, so the total is not known), what went wrong besides the copies, every file
/// copied this time and every file that failed. When it cannot be saved, `s` says so instead:
/// the report.txt there, if any, is an earlier one.
pub(crate) fn write_report(s: &mut Summary, copied: &[PathBuf], held: Option<usize>) {
    let mut body = format!("Copied {} this time.", files(copied.len()));
    if let Some(held) = held {
        body += &format!(" The backup holds {}.", files(held));
    }
    body += "\n";
    for (what, kept) in &s.data {
        let state = match kept {
            Kept::Saved => "saved",
            Kept::Partly => {
                "saved, but some of their pictures could not be; back up again to try them again"
            }
            Kept::Refused => REFUSED,
            Kept::NotSaved => "could not be saved on this computer",
        };
        body += &format!("{what}: {state}\n");
        if *what == "Contacts" && *kept == Kept::Saved {
            body += &format!("{CONTACT_PHOTOS}\n");
        }
    }
    for note in s.gaps.iter().chain(&s.notes) {
        body += &format!("{note}\n");
    }
    let limits = s.pick.limits();
    if s.pick.files && !limits.is_empty() {
        body += &format!("Files chosen: {limits}\n");
    }
    let list = |head: &str, items: Vec<String>| match items.len() {
        0 => String::new(),
        n => format!("\n{head} ({}):\n{}\n", count(n), items.join("\n")),
    };
    body += &list("Problems", s.problems.clone());
    body += &list("Could not copy", s.errors.clone());
    body += &list(
        "Copied",
        copied
            .iter()
            .map(|p| p.strip_prefix(&s.root).unwrap_or(p).display().to_string())
            .collect(),
    );
    if let Err(e) = save_report(
        &s.root.at(&BackupRel::fixed(REPORT)),
        &format!("Backup of {}", s.name),
        &body,
    ) {
        s.problems.push(report_lost(REPORT, "backup", &e));
        s.report_saved = false;
    }
}

/// How the line of [`report_lost`] starts.
const LOST: &str = "The report could not be saved (";

/// The line for a report `file` that could not be saved after a `what` ("backup", "restore").
pub fn report_lost(file: &str, what: &str, e: &std::io::Error) -> String {
    format!("{LOST}{e}), so {file} does not describe this {what}.")
}

/// True when a restore's message says its report could not be saved: the report there, if
/// any, is an earlier one.
pub fn names_lost_report(said: &str) -> bool {
    said.lines().any(|l| l.starts_with(LOST))
}

/// The local date and time as "2026-10-31 14:05".
#[cfg(windows)]
fn now_text() -> String {
    // SAFETY: GetLocalTime only fills the struct it is given.
    let t = unsafe {
        let mut t = std::mem::zeroed();
        windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut t);
        t
    };
    format!(
        "{}-{:02}-{:02} {:02}:{:02}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute
    )
}

/// The local date and time as "2026-10-31 14:05", in the zone Linux names; UTC when it names none.
#[cfg(target_os = "linux")]
fn now_text() -> String {
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX));
    crate::export::time::when_ms(ms)
}

#[cfg(not(any(windows, target_os = "linux")))]
fn now_text() -> String {
    String::new()
}

/// Facts that help someone fix a problem: app, Windows and adb versions and the phones adb sees.
pub fn diagnostics(dest: &Path) -> String {
    let windows = if cfg!(windows) {
        said(windows_tool("cmd.exe").args(["/c", "ver"]).output())
    } else if cfg!(target_os = "linux") {
        linux_line(
            &std::fs::read_to_string("/etc/os-release").unwrap_or_default(),
            &std::fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default(),
        )
    } else {
        String::new()
    };
    let adb_at = adb_path().map_or("not found".into(), |p| p.display().to_string());
    // A hung adb must not freeze the Save: these are what people save when something is wrong.
    format!(
        "Phone Backup {}\n{windows}\nBackup folder: {}\n\nadb: {adb_at}\n{}\n\n{}\n",
        env!("CARGO_PKG_VERSION"),
        dest.display(),
        said(logged_for(adb().arg("version"), QUICK)),
        said(logged_for(adb().args(["devices", "-l"]), QUICK)),
    )
}

/// The Linux system's line in the diagnostics, as Windows' version is in it: the system's own
/// name for itself (`PRETTY_NAME` in `os_release`, /etc/os-release) and the kernel's version
/// (`kernel`, /proc/sys/kernel/osrelease).
fn linux_line(os_release: &str, kernel: &str) -> String {
    let name = os_release
        .lines()
        .find_map(|l| l.strip_prefix("PRETTY_NAME="))
        .map(|v| v.trim().trim_matches(['"', '\'']))
        .filter(|v| !v.is_empty())
        .unwrap_or("Linux");
    match kernel.trim() {
        "" => name.to_string(),
        kernel => format!("{name}, kernel {kernel}"),
    }
}

/// What a command printed, or why it printed nothing.
fn said(out: std::io::Result<Output>) -> String {
    match out {
        Ok(o) => String::from_utf8_lossy(&o.stdout).trim().to_string(),
        Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {
            format!("No answer within {} seconds.", QUICK.as_secs())
        }
        Err(e) => e.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backup::Pick;
    use std::collections::BTreeSet;
    use std::fs;

    /// The report says when it was written, as Windows does, so two reports can be told apart.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_report_says_when_it_was_written() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(REPORT);
        save_report(&path, "Backup finished", "All good.").unwrap();
        let text = fs::read_to_string(&path).unwrap();
        let line = text.lines().nth(1).unwrap();
        let when = line.strip_prefix("Backup finished, ").unwrap_or_default();
        let shape: String = when
            .chars()
            .map(|c| if c.is_ascii_digit() { '9' } else { c })
            .collect();
        assert_eq!(shape, "9999-99-99 99:99", "{line}");
    }

    #[test]
    fn diagnostics_name_the_linux_system_and_its_kernel() {
        let os = "NAME=\"Ubuntu\"\nPRETTY_NAME=\"Ubuntu 24.04.1 LTS\"\nID=ubuntu\n";
        assert_eq!(
            linux_line(os, "6.8.0-45-generic\n"),
            "Ubuntu 24.04.1 LTS, kernel 6.8.0-45-generic"
        );
        assert_eq!(linux_line("ID=arch\n", ""), "Linux");
        assert_eq!(
            linux_line("PRETTY_NAME='Fedora Linux 41'", "6.11.4"),
            "Fedora Linux 41, kernel 6.11.4"
        );
    }

    #[test]
    fn diagnostics_say_when_adb_did_not_answer_in_time() {
        let hung = Err(std::io::ErrorKind::TimedOut.into());
        assert_eq!(said(hung), "No answer within 15 seconds.");
    }

    #[test]
    fn phone_report_shows_only_what_the_phone_gives() {
        let getprop = "[ro.product.model]: [Pixel 8]\n[ro.serialno]: [SECRET]\n[ro.product.manufacturer]: []\n[ro.build.version.release]: [15]\n";
        let battery =
            "Current Battery Service state:\n  Capacity level: 3\n  health: 2\n  level: 85\n";
        let df = "Filesystem 1K-blocks Used Available Use% Mounted on\n/dev/block/dm-48\n 100000000 40000000 60000000 40% /data\n";
        assert_eq!(
            phone_report_body(getprop, battery, df),
            "Model: Pixel 8\nAndroid version: 15\nStorage: 41.0 GB used, 61.4 GB free\nBattery level: 85%\nBattery condition, as the phone reports it: Good. This does not measure how worn the battery is."
        );
        // Unknown health, an unreadable df and a phone that says nothing at all.
        assert_eq!(phone_report_body("", "health: 1", "df: /data: denied"), "");
        assert_eq!(phone_report_body("", "", ""), "");
    }

    #[test]
    fn writes_backup_report() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let mut s = Summary {
            name: "Pixel 8".into(),
            root: root.clone(),
            files: 3,
            copied: 1,
            errors: vec![r"/sdcard/b.jpg -> C:\b.jpg".into()],
            data: vec![("Contacts", Kept::Saved), ("Messages", Kept::Refused)],
            gaps: vec!["Some messages may be missing.".into()],
            notes: vec![],
            problems: vec![],
            full: true,
            pick: Pick {
                apps: false,
                folders: BTreeSet::from(["DCIM".to_string()]),
                max_size: Some(1_000_000_000),
                ..Pick::default()
            },
            report_saved: true,
        };
        write_report(&mut s, &[root.join("files").join("a.jpg")], Some(1_280));
        let text = fs::read_to_string(root.join(REPORT)).unwrap();
        assert!(text.contains("Backup of Pixel 8, "));
        assert!(
            text.contains("Files chosen: Only DCIM. Skips files over 1.0 GB."),
            "{text}"
        );
        assert!(text.contains("Copied 1 file this time. The backup holds 1,280 files."));
        assert!(text.contains(
            "Messages: the phone did not allow reading it\nSome messages may be missing.\n"
        ));
        assert!(text.contains("Could not copy (1):\n/sdcard/b.jpg"));
        assert!(text.contains(&format!(
            "Copied (1):\n{}",
            Path::new("files").join("a.jpg").display()
        )));
    }

    #[test]
    fn the_report_tells_which_personal_data_the_phone_refused() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = blank_report(dir.path());
        s.data = vec![("Contacts", Kept::Saved), ("Calendar", Kept::Refused)];

        write_report(&mut s, &[], None);

        assert_eq!(refused_last(dir.path()), [false, false, true, false]);
        assert_eq!(refused_last(&dir.path().join("none")), [false; 4]);
    }

    /// A backup report for the tests, with one file already held and nothing wrong yet.
    fn blank_report(root: &Path) -> Summary {
        Summary {
            name: "Pixel 8".into(),
            root: root.to_path_buf(),
            files: 1,
            copied: 0,
            errors: vec![],
            data: vec![],
            gaps: vec![],
            notes: vec![],
            problems: vec![],
            full: false,
            pick: Pick::default(),
            report_saved: true,
        }
    }

    #[test]
    fn contacts_result_says_photos_are_not_included() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = blank_report(dir.path());
        s.files = 0;
        s.full = true;
        s.data = vec![("Contacts", Kept::Saved)];

        write_report(&mut s, &[], Some(0));

        let text = fs::read_to_string(dir.path().join(REPORT)).unwrap();
        assert!(text.contains("Contacts: saved\n"), "{text}");
        assert!(
            text.contains("Contact photos are saved small and come back with a restore"),
            "{text}"
        );
        assert!(
            text.contains("The contacts.vcf file has no photos"),
            "{text}"
        );
    }

    #[test]
    fn the_report_lists_problems_under_their_own_heading() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = blank_report(dir.path());
        s.problems = vec!["The checksum file could not be saved.".into()];

        write_report(&mut s, &[], Some(1));

        let text = fs::read_to_string(dir.path().join(REPORT)).unwrap();
        assert!(
            text.contains("Problems (1):\nThe checksum file could not be saved.\n"),
            "{text}"
        );
    }

    #[test]
    fn report_leaves_out_the_total_when_checksums_could_not_be_read() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = blank_report(dir.path());

        write_report(&mut s, &[], None);

        let text = fs::read_to_string(dir.path().join(REPORT)).unwrap();
        assert!(text.contains("\nCopied 0 files this time.\n"), "{text}");
    }

    #[test]
    fn a_report_that_cannot_be_saved_says_so() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join(REPORT).join("x")).unwrap();
        let mut s = blank_report(dir.path());

        write_report(&mut s, &[], Some(1));

        assert!(!s.report_saved);
        assert!(
            s.problems[0].starts_with("The report could not be saved ("),
            "{:?}",
            s.problems
        );
    }

    #[test]
    fn counts_held_files_from_every_run_without_personal_data() {
        let sums: BTreeMap<BackupRel, String> = [
            "files/DCIM/a.jpg",
            "sdcard_1234/b.mp4",
            "storage_1/c.txt",
            "apps/com.x/base.apk",
            "data/sms.txt",
            "data/mms/1_a.jpg",
            "report.txt",
        ]
        .into_iter()
        .map(|k| (BackupRel::new(k).unwrap(), "0".repeat(64)))
        .collect();
        assert_eq!(held_files(&sums), 4);
    }
}
