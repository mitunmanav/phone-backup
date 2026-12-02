//! Moving one phone onto another through a backup.

use crate::backup::{Pick, adb_backup, adb_backup_run};
use crate::job::Msg;
use crate::phone::shell;
use crate::restore::files::restore_in;
use crate::words::{count, files};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// A backup folder and the files and app installers one run put or kept in it.
type RunFiles = (PathBuf, HashSet<PathBuf>);

/// Phone to phone, first step: backs up `from` (serial, model), then checks what restoring that
/// backup to `to` would do. Returns the new backup's folder and the files and apps of this run, once
/// made, and what was found. Only that run moves: the folder holds earlier backups of the phone too.
pub fn transfer_check(
    from: (&str, &str),
    to: (&str, &str),
    dest: &Path,
    pick: Pick,
    report: &dyn Fn(Msg),
) -> (Option<RunFiles>, Result<String, String>) {
    let (s, ran) = match adb_backup_run(from.0, from.1, dest, pick.clone(), report) {
        Ok(s) => s,
        Err(e) => return (None, Err(format!("Backing up {}: {e}", from.1))),
    };
    let mut said = format!("{} is backed up.", from.1);
    if !s.errors.is_empty() {
        said += &format!(
            " {} could not be copied from it, so they will not move.",
            files(s.errors.len())
        );
    }
    let found = restore_in(to, &s.root, pick, Some(&ran), None, true, true, report);
    // On screen only: the check is not saved, and names of accounts stay off disk.
    let accounts = accounts(&shell(from.0, "dumpsys account"));
    let sign_in = match accounts.is_empty() {
        true => String::new(),
        false => format!("\nSign in again on {}: {}.", to.1, accounts.join(", ")),
    };
    let said = match found.map(|(m, _)| as_transfer(m)).map_err(as_transfer) {
        Ok(m) => Ok(format!("{said}\n{m}{sign_in}")),
        Err(e) => Err(format!("{said}\n{e}")),
    };
    (Some((s.root, ran)), said)
}

/// The accounts in `dumpsys account`, as "Google (a…@gmail.com)": each once, names masked.
fn accounts(dumpsys: &str) -> Vec<String> {
    const NAMES: [(&str, &str); 8] = [
        ("com.google", "Google"),
        ("com.whatsapp", "WhatsApp"),
        ("com.whatsapp.w4b", "WhatsApp Business"),
        ("org.telegram.messenger", "Telegram"),
        ("com.facebook.auth.login", "Facebook"),
        ("com.osp.app.signin", "Samsung account"),
        ("com.xiaomi", "Xiaomi account"),
        ("com.microsoft.workaccount", "Microsoft"),
    ];
    let mut out: Vec<String> = Vec::new();
    for line in dumpsys.lines() {
        let Some(rest) = line.trim().strip_prefix("Account {name=") else {
            continue;
        };
        let Some((name, kind)) = rest
            .strip_suffix('}')
            .and_then(|r| r.rsplit_once(", type="))
        else {
            continue;
        };
        let kind = NAMES
            .iter()
            .find(|(t, _)| *t == kind)
            .map_or(kind, |(_, n)| *n);
        let first: String = name.chars().take(1).collect();
        let masked = match name.split_once('@') {
            Some((_, domain)) => format!("{first}…@{domain}"),
            None => format!("{first}…"),
        };
        let said = format!("{kind} ({masked})");
        if !out.contains(&said) {
            out.push(said);
        }
    }
    out
}

/// The restore's words as the Transfer page says them: a transfer ends in a restore.
fn as_transfer(said: String) -> String {
    said.replace("stopped the restore", "stopped the transfer")
        .replace("the restore needs", "the transfer needs")
        .replace("restore again", "transfer again")
        .replace("Restore again", "Transfer again")
}

/// Phone to phone, second step: with `safety`, first backs up all of `to` (serial, model) into
/// its own folder; then restores `ran`, the files and apps of the check's backup in `folder`, to it.
/// The failed count includes what the safety backup could not save.
pub fn transfer_now(
    to: (&str, &str),
    dest: &Path,
    folder: &Path,
    ran: &HashSet<PathBuf>,
    pick: Pick,
    safety: bool,
    report: &dyn Fn(Msg),
) -> Result<(String, usize), String> {
    let (mut said, mut missed) = (String::new(), 0);
    if safety {
        let all = Pick::default();
        let s = adb_backup(to.0, to.1, dest, all, report)
            .map_err(|e| format!("Safety backup of {}: {e} Nothing was restored.", to.1))?;
        missed = s.errors.len() + s.data.iter().filter(|d| !d.1).count();
        if missed != 0 || !s.notes.is_empty() {
            return Err(format!(
                "Safety backup of {} is incomplete or has warnings. Nothing was restored. Review its report and retry.",
                to.1
            ));
        }
        said = format!("Safety backup of {} saved in {}", to.1, s.root.display());
        said += &match missed {
            0 => ".\n".into(),
            1 => ", but 1 thing could not be saved; see report.txt there.\n".into(),
            n => format!(
                ", but {} things could not be saved; see report.txt there.\n",
                count(n)
            ),
        };
    }
    match restore_in(to, folder, pick, Some(ran), None, true, false, report)
        .map(|(m, n)| (as_transfer(m), n))
        .map_err(as_transfer)
    {
        Ok((m, n)) => Ok((said + &m, n + missed)),
        Err(e) => Err(said + &e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backup::RESTORE_REPORT;
    use crate::library::saved_backups;
    use std::fs;

    /// Phone to phone with the same emulator on USB (PB_E2E_SERIAL) and on TCP
    /// (`adb connect 127.0.0.1:5555`) as the two ends. It is one phone, so this tests the flow,
    /// not files really moving between two phones: every file is already "on the other phone".
    #[test]
    #[ignore]
    fn e2e_phone_to_phone() {
        let serial = std::env::var("PB_E2E_SERIAL").expect("PB_E2E_SERIAL");
        let tcp = "127.0.0.1:5555";
        let dest = std::env::temp_dir().join(format!("pb-e2e-p2p-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dest);
        let pick = Pick {
            files: true,
            apps: false,
            data: false,
            ..Pick::default()
        };
        let quiet = |_: Msg| {};
        let (run, found) =
            transfer_check((&serial, "From"), (tcp, "To"), &dest, pick.clone(), &quiet);
        let (folder, ran) = run.expect("the first phone was backed up");
        let found = found.unwrap();
        assert!(
            found.starts_with("From is backed up.\nFiles: will copy 0 files"),
            "{found}"
        );
        assert!(
            !folder.join(RESTORE_REPORT).exists(),
            "a check writes no report"
        );
        // A file from an earlier backup of the first phone is in the folder but not in this run.
        let stale = folder.join("files/E2E/stale-from-earlier-run.txt");
        fs::write(&stale, "old").unwrap();
        let (done, _) =
            transfer_now((tcp, "To"), &dest, &folder, &ran, pick, true, &quiet).unwrap();
        println!("{done}");
        assert!(done.starts_with("Safety backup of To saved in"), "{done}");
        // The safety backup has its own folder beside the source's.
        let backups = saved_backups(&dest);
        assert_eq!(backups.len(), 2);
        assert!(folder.join(RESTORE_REPORT).exists());
        assert!(
            !shell(tcp, "ls /sdcard/E2E").contains("stale-from-earlier-run"),
            "a file outside this run must not be restored"
        );
        fs::remove_dir_all(&dest).unwrap();
    }

    #[test]
    fn accounts_are_listed_once_and_masked() {
        let dumpsys = "Accounts: 3\n    Account {name=ann.lee@gmail.com, type=com.google}\n    Account {name=+919876543210, type=com.whatsapp}\n    Account {name=x, type=org.example.sync}\n\nAccount visibility:\n    Account {name=ann.lee@gmail.com, type=com.google}\n";
        assert_eq!(
            super::accounts(dumpsys),
            [
                "Google (a…@gmail.com)",
                "WhatsApp (+…)",
                "org.example.sync (x…)"
            ]
        );
        assert!(super::accounts("Accounts: 0\n").is_empty());
    }

    #[test]
    fn transfer_words() {
        let said = super::as_transfer(
            "You stopped the restore. Restart the phone so the Gallery shows the restored photos. Restore again to retry.".into(),
        );
        assert_eq!(
            said,
            "You stopped the transfer. Restart the phone so the Gallery shows the restored photos. Transfer again to retry."
        );
    }
}
