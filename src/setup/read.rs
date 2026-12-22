//! Reading the phone's setup over adb, in two shell calls: the phone's own settings, sounds,
//! default apps and Wi-Fi names, then each app's details when apps are backed up.

use super::{AppSetup, ROLES, SAFE_SETTINGS, SOUNDS, Setting, Setup, Sound};
use crate::phone::{Device, sh_quote};

/// The end mark both calls print, so a cut-off answer is not taken as all of it.
const END: &str = "__pb_end";

/// Reads the phone's setup: the settings, dark mode, sounds, default apps and Wi-Fi names when
/// `phone_part`, each app's details when `apps`. A part the phone does not answer is left out;
/// Err only when the phone answered neither call.
pub fn read_setup(phone: &dyn Device, phone_part: bool, apps: bool) -> Result<Setup, String> {
    let mut setup = Setup::default();
    let mut answered = false;
    if phone_part
        && let Ok(said) = phone.shell(&phone_command())
        && said.contains(END)
    {
        answered = true;
        parse_phone(&said, &mut setup);
        setup.sounds = setup
            .sounds
            .into_iter()
            .map(|s| with_file(phone, s))
            .collect();
    }
    if apps
        && let Ok(said) = phone.shell(APPS_COMMAND)
        && said.contains(END)
    {
        answered = true;
        setup.apps = parse_apps(&said);
    }
    if answered || (!phone_part && !apps) {
        Ok(setup)
    } else {
        Err(
            "The phone did not say how it is set up, so its settings were not saved this time."
                .into(),
        )
    }
}

/// One call for the phone's own part, each answer on a line of its own with a mark in front.
fn phone_command() -> String {
    let mut c = String::new();
    for (space, key) in SAFE_SETTINGS {
        c += &format!("echo \"__pb_set {space} {key} $(settings get {space} {key})\"; ");
    }
    c += "echo \"__pb_night $(cmd uimode night 2>/dev/null)\"; ";
    for (key, _) in SOUNDS {
        c += &format!("echo \"__pb_sound {key} $(settings get system {key})\"; ");
    }
    for (role, _) in ROLES {
        c += &format!(
            "echo \"__pb_role {role} $(cmd role get-role-holders android.app.role.{role} 2>/dev/null | tr '\\n' ' ')\"; "
        );
    }
    c += "cmd wifi list-networks 2>/dev/null | sed 's/^/__pb_wifi /'; ";
    c += &format!("echo {END}");
    c
}

/// A value a phone can be given back as it is: a number or a plain word, nothing a shell reads.
pub(super) fn plain_value(v: &str) -> bool {
    !v.is_empty()
        && v != "null"
        && v.len() <= 32
        && v.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

pub(super) fn plain_package(p: &str) -> bool {
    p.contains('.')
        && p.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_')
}

fn parse_phone(said: &str, setup: &mut Setup) {
    for line in said.lines().map(str::trim_end) {
        if let Some(rest) = line.strip_prefix("__pb_set ") {
            let mut w = rest.splitn(3, ' ');
            let (Some(space), Some(key), Some(value)) = (w.next(), w.next(), w.next()) else {
                continue;
            };
            let known = SAFE_SETTINGS.iter().any(|(s, k)| *s == space && *k == key);
            if known && plain_value(value.trim()) {
                setup.settings.push(Setting {
                    space: space.into(),
                    key: key.into(),
                    value: value.trim().into(),
                });
            }
        } else if let Some(rest) = line.strip_prefix("__pb_night ") {
            // "Night mode: yes", or "no" or "auto".
            let mode = rest.rsplit(' ').next().unwrap_or("").to_lowercase();
            if matches!(mode.as_str(), "yes" | "no" | "auto") {
                setup.night = Some(mode);
            }
        } else if let Some(rest) = line.strip_prefix("__pb_sound ") {
            let Some((key, uri)) = rest.split_once(' ') else {
                continue;
            };
            if SOUNDS.iter().any(|(k, _)| *k == key)
                && let Some(title) = sound_uri(uri.trim())
            {
                setup.sounds.push(Sound {
                    kind: key.into(),
                    title,
                    path: None,
                });
            }
        } else if let Some(rest) = line.strip_prefix("__pb_role ") {
            let Some((role, apps)) = rest.split_once(' ') else {
                continue;
            };
            let app = apps.split([' ', ';']).find(|a| plain_package(a));
            if ROLES.iter().any(|(r, _)| *r == role)
                && let Some(app) = app
            {
                setup.defaults.push((role.into(), app.into()));
            }
        } else if let Some(rest) = line.strip_prefix("__pb_wifi ")
            && let Some(name) = wifi_name(rest)
            && !setup.wifi.contains(&name)
        {
            setup.wifi.push(name);
        }
    }
}

/// The address of a sound as `settings` keeps it, without its query, when it is one of the
/// phone's media: `content://media/internal/audio/media/42?title=Ring` gives
/// `content://media/internal/audio/media/42`. Kept in the title for now, replaced by the real
/// title once the media is asked.
fn sound_uri(uri: &str) -> Option<String> {
    let bare = uri.split('?').next()?;
    let id = bare
        .strip_prefix("content://media/internal/audio/media/")
        .or_else(|| bare.strip_prefix("content://media/external/audio/media/"))
        .or_else(|| bare.strip_prefix("content://media/external_primary/audio/media/"))?;
    (!id.is_empty() && id.chars().all(|c| c.is_ascii_digit())).then(|| bare.to_string())
}

/// `sound` with its real title and file, asked of the phone's media store. A sound the store
/// does not know keeps its address as its title, and no file.
fn with_file(phone: &dyn Device, mut sound: Sound) -> Sound {
    let line = format!(
        "content query --uri {} --projection _data:title",
        sh_quote(&sound.title)
    );
    let Ok(said) = phone.shell(&line) else {
        return sound;
    };
    if let Some((path, title)) = media_row(&said) {
        sound.title = title;
        sound.path = Some(path);
    }
    sound
}

/// The file and title in `content query`'s answer: `Row: 0 _data=/x/Ring.ogg, title=Ring`.
fn media_row(said: &str) -> Option<(String, String)> {
    let row = said.lines().find(|l| l.starts_with("Row: "))?;
    let data = row.split_once("_data=")?.1;
    let (path, title) = data.split_once(", title=")?;
    let title = title.trim();
    (!path.is_empty() && !title.is_empty() && !title.eq_ignore_ascii_case("NULL"))
        .then(|| (path.to_string(), title.to_string()))
}

/// The network's name in a line of `cmd wifi list-networks`: `0   Home 5G   wpa2-psk`. Its
/// heading line, and a line that is not a network, give None.
fn wifi_name(line: &str) -> Option<String> {
    let line = line.trim();
    let (id, rest) = line.split_once(char::is_whitespace)?;
    if !id.chars().all(|c| c.is_ascii_digit()) || id.is_empty() {
        return None;
    }
    let rest = rest.trim();
    let name = match rest.rsplit_once(char::is_whitespace) {
        Some((name, _security)) => name.trim(),
        None => rest,
    };
    (!name.is_empty()).then(|| name.to_string())
}

/// Each app the user installed, with the lines of its `dumpsys` that say its version, installer,
/// install date and permissions.
const APPS_COMMAND: &str = r#"for p in $(pm list packages -3 | cut -d: -f2); do echo "__pb_app $p"; dumpsys package "$p" | grep -E "versionName=|firstInstallTime=|installerPackageName=|runtime permissions:|install permissions:|granted=(true|false)"; done; echo __pb_end"#;

fn parse_apps(said: &str) -> Vec<AppSetup> {
    let mut apps: Vec<AppSetup> = Vec::new();
    let mut runtime = false;
    for line in said.lines().map(str::trim) {
        if let Some(p) = line.strip_prefix("__pb_app ") {
            runtime = false;
            if plain_package(p) && !crate::phone::helper::is_helper(p) {
                apps.push(AppSetup {
                    package: p.into(),
                    ..AppSetup::default()
                });
            }
            continue;
        }
        let Some(app) = apps.last_mut() else {
            continue;
        };
        if line.starts_with("runtime permissions:") {
            runtime = true;
        } else if line.starts_with("install permissions:") {
            runtime = false;
        } else if let Some(v) = line.strip_prefix("versionName=") {
            app.version.get_or_insert_with(|| v.to_string());
        } else if let Some(v) = line.strip_prefix("firstInstallTime=") {
            app.installed.get_or_insert_with(|| v.to_string());
        } else if let Some(at) = line.find("installerPackageName=") {
            let v = line[at + "installerPackageName=".len()..]
                .split([' ', ','])
                .next()
                .unwrap_or("");
            if plain_package(v) {
                app.installer.get_or_insert_with(|| v.to_string());
            }
        } else if runtime
            && let Some((perm, state)) = line.split_once(": granted=")
            && state.starts_with("true")
            && plain_package(perm)
            && !app.granted.iter().any(|g| g == perm)
        {
            app.granted.push(perm.to_string());
        }
    }
    apps
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_settings_are_read_and_anything_else_is_not() {
        let said = "__pb_set system font_scale 1.15\n__pb_set system screen_off_timeout null\n__pb_set system android_id abc\n__pb_set global auto_time 1\n__pb_set secure high_text_contrast_enabled $(id)\n__pb_night Night mode: yes\n__pb_end\n";
        let mut setup = Setup::default();

        parse_phone(said, &mut setup);

        let keys: Vec<&str> = setup.settings.iter().map(|s| s.key.as_str()).collect();
        assert_eq!(keys, ["font_scale", "auto_time"]);
        assert_eq!(setup.night.as_deref(), Some("yes"));
    }

    #[test]
    fn sounds_default_apps_and_wifi_names_are_read() {
        let said = concat!(
            "__pb_sound ringtone content://media/external/audio/media/42?title=Walk&canonical=1\n",
            "__pb_sound alarm_alert null\n",
            "__pb_role BROWSER com.brave.browser \n",
            "__pb_role SMS \n",
            "__pb_role HOME Unknown command: role\n",
            "__pb_wifi Network Id      SSID                         Security type\n",
            "__pb_wifi 0               Home 5G                      wpa2-psk\n",
            "__pb_wifi 1               Office                       open\n",
            "__pb_end\n",
        );
        let mut setup = Setup::default();

        parse_phone(said, &mut setup);

        assert_eq!(setup.sounds.len(), 1);
        assert_eq!(
            setup.sounds[0].title,
            "content://media/external/audio/media/42"
        );
        assert_eq!(
            setup.defaults,
            [("BROWSER".to_string(), "com.brave.browser".to_string())]
        );
        assert_eq!(setup.wifi, ["Home 5G", "Office"]);
    }

    #[test]
    fn a_sounds_file_and_title_come_from_the_media_store() {
        assert_eq!(
            media_row("Row: 0 _data=/storage/emulated/0/Ringtones/walk.mp3, title=Morning walk\n"),
            Some((
                "/storage/emulated/0/Ringtones/walk.mp3".into(),
                "Morning walk".into()
            ))
        );
        assert_eq!(media_row("No result found.\n"), None);
    }

    #[test]
    fn each_apps_version_installer_date_and_runtime_permissions_are_read() {
        let said = concat!(
            "__pb_app com.whatsapp\n",
            "    versionName=2.24.25.78\n",
            "    firstInstallTime=2024-03-01 10:22:11\n",
            "    installerPackageName=com.android.vending\n",
            "    install permissions:\n",
            "      android.permission.INTERNET: granted=true\n",
            "    runtime permissions:\n",
            "      android.permission.CAMERA: granted=true, flags=[ USER_SET ]\n",
            "      android.permission.READ_CONTACTS: granted=false, flags=[ USER_SET ]\n",
            "__pb_app org.example.notes\n",
            "    versionName=1.0\n",
            "__pb_end\n",
        );

        let apps = parse_apps(said);

        assert_eq!(apps.len(), 2);
        let wa = &apps[0];
        assert_eq!(wa.version.as_deref(), Some("2.24.25.78"));
        assert_eq!(wa.installer.as_deref(), Some("com.android.vending"));
        assert_eq!(wa.installed.as_deref(), Some("2024-03-01 10:22:11"));
        assert_eq!(wa.granted, ["android.permission.CAMERA"]);
        assert!(apps[1].granted.is_empty());
    }
}
