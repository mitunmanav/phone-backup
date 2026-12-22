//! Getting a phone ready to sell or give away: what is still on it that would lock its next owner
//! out or go with it, and where its own reset is. The app only looks and opens Settings; it never
//! resets, signs out or deletes anything on the phone.

#![cfg_attr(
    not(test),
    warn(
        clippy::arithmetic_side_effects,
        clippy::indexing_slicing,
        clippy::cast_possible_truncation
    )
)]

use crate::backup::next_folder;
use crate::library;
use crate::phone::{Account, Device, STORAGES, accounts, storage_names};
use std::path::{Path, PathBuf};

/// The oldest a backup may be, in days, to be the last one before a sale.
pub const RECENT_DAYS: u64 = 7;

/// What no backup of this app holds, to be moved or written down before the phone is reset.
pub const NOT_IN_A_BACKUP: [(&str, &str); 4] = [
    (
        "2-step sign-in codes",
        "Authenticator apps (Google Authenticator, Authy and others) keep their codes in the app. Move them to the new phone with the app's own transfer, or you may be locked out of your accounts.",
    ),
    (
        "Bank and payment apps",
        "Set them up on the new phone while this one still works. Many ask the old phone to confirm.",
    ),
    (
        "App logins and app data",
        "Apps can be put back, but you sign in again, and games and notes kept only in an app start empty.",
    ),
    (
        "WhatsApp's history",
        "Move it with WhatsApp's own Transfer chats, or its chat backup, before the reset.",
    ),
];

/// The backup this phone has, and what it holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Backup {
    pub root: PathBuf,
    /// Days since the last run into it.
    pub age_days: Option<u64>,
    /// What a backup can hold that this one does not, in words.
    pub lacks: Vec<&'static str>,
}

impl Backup {
    /// The backup in the folder `root`; None when it is not one yet.
    fn at(root: &Path) -> Option<Backup> {
        let saved = library::saved_backups(root).into_iter().next()?;
        let [contacts, calls, calendar, messages] = saved.personal;
        let kinds = [
            ("files", saved.files),
            ("apps", saved.apps),
            ("contacts", contacts),
            ("call history", calls),
            ("messages", messages),
            ("calendar", calendar),
        ];
        Some(Backup {
            root: root.to_path_buf(),
            age_days: saved.age_days,
            lacks: kinds
                .iter()
                .filter(|(_, has)| !has)
                .map(|(k, _)| *k)
                .collect(),
        })
    }

    /// True when it was made in the last [`RECENT_DAYS`] days.
    pub fn recent(&self) -> bool {
        self.age_days.is_some_and(|days| days <= RECENT_DAYS)
    }
}

/// What the phone says about itself before a sale. What it does not say is None, and is the
/// user's to check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Facts {
    pub backup: Option<Backup>,
    pub accounts: Option<Vec<Account>>,
    /// Whether a SIM or an eSIM is in use.
    pub sim: Option<bool>,
    /// Whether a memory card is in it.
    pub card: Option<bool>,
    /// Where its own reset is.
    pub reset: &'static str,
}

impl Facts {
    /// The accounts that would lock the next owner out; None when the phone did not say.
    pub fn locking(&self) -> Option<Vec<&Account>> {
        let all = self.accounts.as_ref()?;
        Some(all.iter().filter(|a| a.locks).collect())
    }
}

/// Looks at the phone, of model `model`, whose backups are in `dest`. Only reads.
pub fn look(phone: &dyn Device, model: &str, dest: &Path) -> Result<Facts, String> {
    let ask = |line: &str| phone.shell(line).unwrap_or_default();
    let backup = next_folder(phone, model, dest)?.and_then(|root| Backup::at(&root));
    let facts = Facts {
        backup,
        accounts: accounts(phone),
        sim: sim_in_use(&ask("getprop gsm.sim.state")),
        card: storage_names(&ask(STORAGES))
            .map(|names| names.iter().any(|n| n != "emulated" && n != "self")),
        reset: reset_path(&ask("getprop ro.product.manufacturer")),
    };
    if !phone.connected() {
        return Err("The phone was disconnected. Plug it back in, then check again.".into());
    }
    Ok(facts)
}

/// Opens the phone's own list of accounts, where each can be removed.
pub fn open_accounts(phone: &dyn Device) -> Result<(), String> {
    open(phone, "android.settings.SYNC_SETTINGS")
}

/// Opens the phone's Settings. No action opens the reset itself: Android keeps that to its own
/// menus, so the words from [`reset_path`] say where to go from there.
pub fn open_phone_settings(phone: &dyn Device) -> Result<(), String> {
    open(phone, "android.settings.SETTINGS")
}

fn open(phone: &dyn Device, action: &str) -> Result<(), String> {
    let said = phone.shell(&format!("am start -a {action}"))?;
    match said.contains("Error") || said.contains("Exception") {
        true => Err("The phone did not open its Settings. Open them on the phone.".into()),
        false => Ok(()),
    }
}

/// Whether a SIM or an eSIM is in use, from the state of each slot, such as "LOADED,ABSENT".
/// None when the phone gives no state.
fn sim_in_use(state: &str) -> Option<bool> {
    let slots: Vec<&str> = state
        .trim()
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "UNKNOWN")
        .collect();
    (!slots.is_empty()).then(|| slots.iter().any(|s| *s != "ABSENT" && *s != "NOT_READY"))
}

/// Where the reset is in the Settings of a phone made by `maker`.
fn reset_path(maker: &str) -> &'static str {
    match maker.trim().to_lowercase().as_str() {
        "samsung" => "Settings, General management, Reset, Factory data reset",
        "xiaomi" | "redmi" | "poco" => "Settings, About phone, Factory reset, Erase all data",
        "oneplus" | "oppo" | "realme" => {
            "Settings, System settings (or Additional settings), Back up and reset, Reset phone, Erase all data"
        }
        "vivo" | "iqoo" => {
            "Settings, System (or System management), Reset options (or Backup and reset), Erase all data"
        }
        "huawei" | "honor" => "Settings, System and updates, Reset, Reset phone",
        _ => "Settings, System, Reset options, Erase all data (factory reset)",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sim_in_either_slot_counts_and_no_answer_is_not_none() {
        assert_eq!(sim_in_use("LOADED,ABSENT\n"), Some(true));
        assert_eq!(sim_in_use("ABSENT,ABSENT\n"), Some(false));
        assert_eq!(sim_in_use("ABSENT,NOT_READY\n"), Some(false));
        assert_eq!(sim_in_use("UNKNOWN\n"), None);
        assert_eq!(sim_in_use("\n"), None);
    }

    #[test]
    fn each_maker_has_its_own_way_to_the_reset() {
        assert!(reset_path("samsung\n").contains("General management"));
        assert!(reset_path("Xiaomi").contains("About phone"));
        assert!(reset_path("Google").contains("Reset options"));
        assert_eq!(reset_path(""), reset_path("Google"));
    }

    #[test]
    fn only_accounts_that_lock_the_phone_stand_in_the_way() {
        let account = |maker: &str, locks| Account {
            maker: maker.into(),
            masked: "a…".into(),
            locks,
        };
        let mut facts = Facts {
            backup: None,
            accounts: Some(vec![account("WhatsApp", false), account("Google", true)]),
            sim: None,
            card: None,
            reset: reset_path(""),
        };

        let locking = facts.locking().unwrap();
        assert_eq!(locking.len(), 1);
        assert_eq!(locking[0].maker, "Google");
        facts.accounts = None;
        assert_eq!(facts.locking(), None);
    }

    /// Against a phone or emulator. Only reads.
    mod on_phone {
        use super::*;
        use crate::phone::AdbDevice;

        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn a_real_phone_says_what_a_sale_needs() {
            let phone = AdbDevice::new(std::env::var("PB_E2E_SERIAL").expect("PB_E2E_SERIAL"));
            let dest = tempfile::tempdir().unwrap();

            let facts = look(&phone, "Emulator", dest.path()).unwrap();

            assert_eq!(facts.backup, None);
            assert!(facts.accounts.is_some(), "the accounts were not read");
            assert!(facts.card.is_some());
            open_accounts(&phone).unwrap();
            open_phone_settings(&phone).unwrap();
            phone.shell("input keyevent KEYCODE_HOME").unwrap();
        }
    }
}
