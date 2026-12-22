//! Putting the phone's setup back after a restore: the safe settings, dark mode, the sounds whose
//! files are on the phone and the permissions of apps that are installed. Default apps and
//! Wi-Fi networks cannot be set from a computer, so they are listed for the user instead.

use super::{ROLES, SAFE_SETTINGS, SOUNDS, Setup, saved};
use crate::phone::{Device, sh_quote, step_lines};
use std::path::Path;

/// Puts back the setup saved in the backup at `root`: the phone's own part when `phone_part`,
/// the apps' permissions when `apps`. With `check`, changes nothing and says what it would do.
/// The lines for the restore's result, and how many changes the phone refused.
pub fn put_back(
    phone: &dyn Device,
    root: &Path,
    (phone_part, apps): (bool, bool),
    check: bool,
) -> (String, usize) {
    let Some(setup) = saved(root) else {
        return (String::new(), 0);
    };
    let mut lines = Vec::new();
    let mut refused = 0;
    if phone_part {
        let (line, n) = settings_and_sounds(phone, &setup, check);
        lines.extend(line);
        refused += n;
        lines.extend(defaults_line(&setup));
        lines.extend(wifi_line(&setup));
    }
    if apps {
        let (line, n) = permissions(phone, &setup, check);
        lines.extend(line);
        refused += n;
    }
    if phone_part && !lines.is_empty() {
        lines.push(super::NOT_POSSIBLE.into());
    }
    (lines.join("\n"), refused)
}

fn settings_and_sounds(phone: &dyn Device, setup: &Setup, check: bool) -> (Option<String>, usize) {
    let settings: Vec<_> = setup
        .settings
        .iter()
        .filter(|s| {
            SAFE_SETTINGS
                .iter()
                .any(|(space, key)| *space == s.space && *key == s.key)
                && super::read::plain_value(&s.value)
        })
        .collect();
    let night = setup
        .night
        .as_deref()
        .filter(|m| matches!(*m, "yes" | "no" | "auto"));
    let sounds: Vec<_> = setup.sounds.iter().filter(|s| s.path.is_some()).collect();
    let mut parts = Vec::new();
    if !settings.is_empty() {
        parts.push(match settings.len() {
            1 => "1 setting".to_string(),
            n => format!("{n} settings"),
        });
    }
    if night.is_some() {
        parts.push("dark mode".into());
    }
    for s in &sounds {
        let name = SOUNDS
            .iter()
            .find(|(k, _)| *k == s.kind)
            .map_or("sound", |(_, n)| n);
        parts.push(format!("the {} ({})", name.to_lowercase(), s.title));
    }
    if parts.is_empty() {
        return (None, 0);
    }
    if check {
        return (
            Some(format!(
                "Phone setup to put back: {}.",
                crate::words::and_list(&parts)
            )),
            0,
        );
    }
    let mut steps: Vec<String> = settings
        .iter()
        .map(|s| {
            format!(
                "settings put {} {} {} || echo __pb_no",
                s.space, s.key, s.value
            )
        })
        .collect();
    if let Some(mode) = night {
        steps.push(format!(
            "cmd uimode night {mode} >/dev/null || echo __pb_no"
        ));
    }
    let mut refused = 0;
    for (_, line) in step_lines(&steps, "__pb_end") {
        match phone.shell(&line) {
            Ok(said) => refused += said.matches("__pb_no").count(),
            Err(_) => refused += 1,
        }
    }
    for s in &sounds {
        if !put_sound(phone, &s.kind, s.path.as_deref().unwrap_or("")) {
            refused += 1;
        }
    }
    let line = match refused {
        0 => format!("Phone setup put back: {}.", crate::words::and_list(&parts)),
        n => format!(
            "Phone setup put back: {}. The phone refused {n} of these; set them in its Settings.",
            crate::words::and_list(&parts)
        ),
    };
    (Some(line), refused)
}

/// Sets the sound `kind` to the file at `path` on the phone, found in its media store. False
/// when the file is not there, as a sound of another phone's own system is not.
fn put_sound(phone: &dyn Device, kind: &str, path: &str) -> bool {
    if path.is_empty() || path.contains(['\n', '\r', '\0']) {
        return false;
    }
    let volume = if path.starts_with("/system/") || path.starts_with("/product/") {
        "internal"
    } else {
        "external"
    };
    let place = format!("_data='{}'", path.replace('\'', "''"));
    let find = format!(
        "content query --uri content://media/{volume}/audio/media --projection _id --where {}",
        sh_quote(&place)
    );
    let Some(id) = phone.shell(&find).ok().and_then(|said| media_id(&said)) else {
        return false;
    };
    let set = format!(
        "settings put system {kind} content://media/{volume}/audio/media/{id} && echo __pb_done"
    );
    phone
        .shell(&set)
        .is_ok_and(|said| said.contains("__pb_done"))
}

/// The id in `content query`'s answer: `Row: 0 _id=42`.
fn media_id(said: &str) -> Option<u64> {
    let row = said.lines().find(|l| l.starts_with("Row: "))?;
    row.split_once("_id=")?
        .1
        .split([',', ' '])
        .next()?
        .trim()
        .parse()
        .ok()
}

fn defaults_line(setup: &Setup) -> Option<String> {
    let picks: Vec<String> = setup
        .defaults
        .iter()
        .filter_map(|(role, app)| {
            let name = ROLES.iter().find(|(r, _)| r == role)?.1;
            Some(format!("{name}: {app}"))
        })
        .collect();
    (!picks.is_empty()).then(|| {
        format!(
            "Android asks you to pick default apps yourself. In Settings > Apps > Default apps, pick these again: {}.",
            picks.join("; ")
        )
    })
}

fn wifi_line(setup: &Setup) -> Option<String> {
    (!setup.wifi.is_empty()).then(|| {
        format!(
            "Join these Wi-Fi networks again; Android never shares their passwords: {}.",
            setup.wifi.join(", ")
        )
    })
}

/// Gives each app that is installed now the permissions the user gave it on the old phone.
fn permissions(phone: &dyn Device, setup: &Setup, check: bool) -> (Option<String>, usize) {
    let installed = phone
        .shell("pm list packages -3; echo __pb_end")
        .ok()
        .filter(|said| said.contains("__pb_end"))
        .map(|said| {
            said.lines()
                .filter_map(|l| l.trim().strip_prefix("package:"))
                .map(String::from)
                .collect::<std::collections::BTreeSet<_>>()
        })
        .unwrap_or_default();
    let grants: Vec<(&str, &str)> = setup
        .apps
        .iter()
        .filter(|a| installed.contains(&a.package))
        .flat_map(|a| a.granted.iter().map(|p| (a.package.as_str(), p.as_str())))
        .filter(|(pkg, perm)| super::read::plain_package(pkg) && super::read::plain_package(perm))
        .collect();
    if grants.is_empty() {
        return (None, 0);
    }
    let apps = grants
        .iter()
        .map(|g| g.0)
        .collect::<std::collections::BTreeSet<_>>()
        .len();
    let what = format!(
        "{} {} to {}",
        grants.len(),
        if grants.len() == 1 {
            "permission"
        } else {
            "permissions"
        },
        if apps == 1 {
            "1 app".to_string()
        } else {
            format!("{apps} apps")
        }
    );
    if check {
        return (Some(format!("Permissions to give back: {what}.")), 0);
    }
    let steps: Vec<String> = grants
        .iter()
        .map(|(pkg, perm)| format!("pm grant {pkg} {perm} 2>/dev/null || echo __pb_no"))
        .collect();
    let mut refused = 0;
    for (range, line) in step_lines(&steps, "__pb_end") {
        match phone.shell(&line) {
            Ok(said) => refused += said.matches("__pb_no").count(),
            Err(_) => refused += range.len(),
        }
    }
    // Some permissions, such as reading all files, cannot be given from a computer: a refusal
    // is said, not counted as a failed restore.
    let line = match refused {
        0 => format!("Permissions given back: {what}."),
        n => format!(
            "Permissions given back: {what}. {n} could not be given from this computer; the apps ask for them when needed."
        ),
    };
    (Some(line), 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_media_id_is_read_from_the_stores_answer() {
        assert_eq!(media_id("Row: 0 _id=42\n"), Some(42));
        assert_eq!(media_id("No result found.\n"), None);
    }

    #[test]
    fn default_apps_and_wifi_names_are_listed_for_the_user() {
        let setup = Setup {
            defaults: vec![
                ("BROWSER".into(), "com.brave.browser".into()),
                ("SMS".into(), "com.textra".into()),
            ],
            wifi: vec!["Home 5G".into()],
            ..Setup::default()
        };

        assert_eq!(
            defaults_line(&setup).unwrap(),
            "Android asks you to pick default apps yourself. In Settings > Apps > Default apps, pick these again: Browser: com.brave.browser; Messages: com.textra."
        );
        assert_eq!(
            wifi_line(&setup).unwrap(),
            "Join these Wi-Fi networks again; Android never shares their passwords: Home 5G."
        );
    }
}
