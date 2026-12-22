//! The accounts signed in on a phone, for the user to see on screen: names are masked, and no
//! account is ever written to a file or a log.

use super::Device;
use std::fmt;

/// One account signed in on the phone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Account {
    /// Whose account it is, such as "Google"; its type's own name when the app does not know it.
    pub maker: String,
    /// Its name, masked: "a…@gmail.com".
    pub masked: String,
    /// True for one that locks the phone to its owner after a reset, unless it is removed first.
    pub locks: bool,
}

impl fmt::Display for Account {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({})", self.maker, self.masked)
    }
}

/// Each account type the app knows, its name, and whether it locks a reset phone.
const KNOWN: [(&str, &str, bool); 8] = [
    ("com.google", "Google", true),
    ("com.osp.app.signin", "Samsung account", true),
    ("com.xiaomi", "Xiaomi account", true),
    ("com.whatsapp", "WhatsApp", false),
    ("com.whatsapp.w4b", "WhatsApp Business", false),
    ("org.telegram.messenger", "Telegram", false),
    ("com.facebook.auth.login", "Facebook", false),
    ("com.microsoft.workaccount", "Microsoft", false),
];

/// Whose accounts of the type `kind` are, such as "Google"; the type's own name when the app does
/// not know it.
pub(crate) fn maker(kind: &str) -> &str {
    let known = KNOWN.iter().find(|(k, ..)| *k == kind);
    known.map_or(kind, |k| k.1)
}

/// The accounts on the phone, each once; None when the phone does not say.
pub fn accounts(phone: &dyn Device) -> Option<Vec<Account>> {
    listed(&phone.shell("dumpsys account").unwrap_or_default())
}

/// The accounts in what `dumpsys account` printed; None when it holds no list of them.
fn listed(dumpsys: &str) -> Option<Vec<Account>> {
    let mut out: Vec<Account> = Vec::new();
    let mut said = false;
    for line in dumpsys.lines().map(str::trim) {
        said |= line.starts_with("Accounts:");
        let Some((name, kind)) = line
            .strip_prefix("Account {name=")
            .and_then(|rest| rest.strip_suffix('}'))
            .and_then(|rest| rest.rsplit_once(", type="))
        else {
            continue;
        };
        let known = KNOWN.iter().find(|(k, ..)| *k == kind);
        let first: String = name.chars().take(1).collect();
        let account = Account {
            maker: known.map_or(kind, |k| k.1).to_string(),
            masked: match name.split_once('@') {
                Some((_, domain)) => format!("{first}…@{domain}"),
                None => format!("{first}…"),
            },
            locks: known.is_some_and(|k| k.2),
        };
        if !out.contains(&account) {
            out.push(account);
        }
    }
    (said || !out.is_empty()).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAID: &str = "User UserInfo{0:Owner:c13}:\n  Accounts: 4\n    Account {name=ann.lee@gmail.com, type=com.google}\n    Account {name=+919876543210, type=com.whatsapp}\n    Account {name=x, type=org.example.sync}\n    Account {name=ann, type=com.xiaomi}\n\nAccount visibility:\n    Account {name=ann.lee@gmail.com, type=com.google}\n";

    #[test]
    fn accounts_are_listed_once_and_masked() {
        let words: Vec<String> = listed(SAID)
            .unwrap()
            .iter()
            .map(ToString::to_string)
            .collect();

        assert_eq!(
            words,
            [
                "Google (a…@gmail.com)",
                "WhatsApp (+…)",
                "org.example.sync (x…)",
                "Xiaomi account (a…)"
            ]
        );
    }

    #[test]
    fn the_ones_that_lock_a_reset_phone_are_known() {
        let locking: Vec<String> = listed(SAID)
            .unwrap()
            .into_iter()
            .filter(|a| a.locks)
            .map(|a| a.maker)
            .collect();

        assert_eq!(locking, ["Google", "Xiaomi account"]);
    }

    #[test]
    fn no_account_and_no_answer_are_told_apart() {
        assert_eq!(listed("  Accounts: 0\n"), Some(Vec::new()));
        assert_eq!(listed(""), None);
        assert_eq!(listed("Permission Denial: can't dump\n"), None);
    }
}
