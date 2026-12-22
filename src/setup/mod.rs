//! The phone's own setup, beside its files: settings from a safe list, dark mode, its ringtone,
//! notification and alarm sounds, its default apps, the Wi-Fi networks it knows by name, and
//! each app's version, installer, install date and permissions. Read over adb during a backup
//! and kept in `data/setup.json`; a restore puts back what Android lets it and lists the rest.

mod helper_parts;
mod put_back;
mod read;

pub use helper_parts::{BLOCKED_FILE, WALLPAPERS, check_lines, saved_blocked, saved_wallpapers};
pub(crate) use helper_parts::{put_back_blocked, put_back_wallpaper, save_blocked, save_wallpaper};

pub use put_back::put_back;
pub use read::read_setup;

use serde_json::{Value, json};

/// Where a backup keeps the setup, inside its folder.
pub const FILE: &str = "data/setup.json";

/// Settings that are safe to read and put back on another phone: how the screen, sound and
/// accessibility are set, never an ID, a developer or a carrier setting. Each is its namespace
/// and key, as `settings get` takes them.
pub const SAFE_SETTINGS: [(&str, &str); 16] = [
    ("system", "screen_off_timeout"),
    ("system", "screen_brightness_mode"),
    ("system", "font_scale"),
    ("system", "accelerometer_rotation"),
    ("system", "haptic_feedback_enabled"),
    ("system", "sound_effects_enabled"),
    ("system", "dtmf_tone"),
    ("system", "vibrate_when_ringing"),
    ("system", "lockscreen_sounds_enabled"),
    ("system", "time_12_24"),
    ("secure", "accessibility_display_magnification_enabled"),
    ("secure", "high_text_contrast_enabled"),
    ("secure", "accessibility_display_inversion_enabled"),
    ("secure", "accessibility_captioning_enabled"),
    ("global", "auto_time"),
    ("global", "auto_time_zone"),
];

/// The sounds a phone sets, as `settings` names them, with their name for the user.
pub const SOUNDS: [(&str, &str); 3] = [
    ("ringtone", "Ringtone"),
    ("notification_sound", "Notification sound"),
    ("alarm_alert", "Alarm sound"),
];

/// The default apps Android asks the user to pick themselves, by role, with their name.
pub const ROLES: [(&str, &str); 4] = [
    ("BROWSER", "Browser"),
    ("SMS", "Messages"),
    ("DIALER", "Phone"),
    ("HOME", "Home screen"),
];

/// What Android keeps from every app and every computer without root: listed in the app so the
/// user knows before they move phones.
pub const NOT_POSSIBLE: &str = "Not possible without root, so not in any backup: alarms you set, browser bookmarks, Samsung Notes, voicemail, the keyboard's own dictionary and Wi-Fi passwords.";

/// One setting: its namespace, key and value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Setting {
    pub space: String,
    pub key: String,
    pub value: String,
}

/// One of `SOUNDS`: its title as the phone shows it, and its file on the phone when known.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sound {
    pub kind: String,
    pub title: String,
    pub path: Option<String>,
}

/// One app the user installed: its version, who installed it, when, and the permissions the
/// user gave it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AppSetup {
    pub package: String,
    pub version: Option<String>,
    pub installer: Option<String>,
    /// As the phone says it, such as "2024-03-01 10:22:11".
    pub installed: Option<String>,
    pub granted: Vec<String>,
}

/// The phone's setup, as one backup read it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Setup {
    pub settings: Vec<Setting>,
    /// Dark mode: "yes", "no" or "auto".
    pub night: Option<String>,
    pub sounds: Vec<Sound>,
    /// Each of `ROLES` and the app that held it.
    pub defaults: Vec<(String, String)>,
    pub wifi: Vec<String>,
    pub apps: Vec<AppSetup>,
}

impl Setup {
    pub fn is_empty(&self) -> bool {
        *self == Setup::default()
    }

    pub fn to_json(&self) -> String {
        let v = json!({
            "settings": self.settings.iter().map(|s| json!({
                "space": s.space, "key": s.key, "value": s.value,
            })).collect::<Vec<_>>(),
            "night": self.night,
            "sounds": self.sounds.iter().map(|s| json!({
                "kind": s.kind, "title": s.title, "path": s.path,
            })).collect::<Vec<_>>(),
            "defaults": self.defaults.iter().map(|(role, app)| json!({
                "role": role, "app": app,
            })).collect::<Vec<_>>(),
            "wifi": self.wifi,
            "apps": self.apps.iter().map(|a| json!({
                "package": a.package, "version": a.version, "installer": a.installer,
                "installed": a.installed, "granted": a.granted,
            })).collect::<Vec<_>>(),
        });
        format!("{v:#}\n")
    }

    /// What [`Setup::to_json`] wrote. A part that does not read is left empty, never guessed.
    pub fn from_json(text: &str) -> Option<Setup> {
        let v: Value = serde_json::from_str(text).ok()?;
        let s = |v: &Value, key: &str| v.get(key)?.as_str().map(String::from);
        let list = |key: &str| {
            v.get(key)
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
        };
        Some(Setup {
            settings: list("settings")
                .iter()
                .filter_map(|e| {
                    Some(Setting {
                        space: s(e, "space")?,
                        key: s(e, "key")?,
                        value: s(e, "value")?,
                    })
                })
                .collect(),
            night: s(&v, "night"),
            sounds: list("sounds")
                .iter()
                .filter_map(|e| {
                    Some(Sound {
                        kind: s(e, "kind")?,
                        title: s(e, "title")?,
                        path: s(e, "path"),
                    })
                })
                .collect(),
            defaults: list("defaults")
                .iter()
                .filter_map(|e| Some((s(e, "role")?, s(e, "app")?)))
                .collect(),
            wifi: list("wifi")
                .iter()
                .filter_map(|n| n.as_str().map(String::from))
                .collect(),
            apps: list("apps")
                .iter()
                .filter_map(|e| {
                    Some(AppSetup {
                        package: s(e, "package")?,
                        version: s(e, "version"),
                        installer: s(e, "installer"),
                        installed: s(e, "installed"),
                        granted: e
                            .get("granted")
                            .and_then(Value::as_array)
                            .map(|g| {
                                g.iter()
                                    .filter_map(|p| p.as_str().map(String::from))
                                    .collect()
                            })
                            .unwrap_or_default(),
                    })
                })
                .collect(),
        })
    }

    /// What was read, in a line for the backup's result: None when nothing was.
    pub fn saved_line(&self) -> Option<String> {
        let mut parts = Vec::new();
        let count = |n: usize, one: &str, many: &str| match n {
            1 => format!("1 {one}"),
            n => format!("{n} {many}"),
        };
        if !self.settings.is_empty() || self.night.is_some() {
            parts.push(count(
                self.settings.len() + usize::from(self.night.is_some()),
                "setting",
                "settings",
            ));
        }
        if !self.sounds.is_empty() {
            parts.push(count(self.sounds.len(), "sound", "sounds"));
        }
        if !self.defaults.is_empty() {
            parts.push(count(self.defaults.len(), "default app", "default apps"));
        }
        if !self.wifi.is_empty() {
            parts.push(count(self.wifi.len(), "Wi-Fi name", "Wi-Fi names"));
        }
        if !self.apps.is_empty() {
            parts.push(format!(
                "the details of {}",
                count(self.apps.len(), "app", "apps")
            ));
        }
        (!parts.is_empty())
            .then(|| format!("Phone setup saved: {}.", crate::words::and_list(&parts)))
    }

    /// Each app's line for the report: its version, where it came from and when.
    pub fn app_lines(&self) -> Vec<String> {
        self.apps
            .iter()
            .map(|a| {
                let mut line = a.package.clone();
                if let Some(v) = &a.version {
                    line += &format!(" {v}");
                }
                if let Some(from) = &a.installer {
                    line += &format!(", from {}", installer_name(from));
                }
                if let Some(when) = &a.installed {
                    line += &format!(", installed {when}");
                }
                line
            })
            .collect()
    }
}

/// The app that installed another, by the name its user knows.
pub fn installer_name(package: &str) -> String {
    match package {
        "com.android.vending" => "Play Store".into(),
        "com.sec.android.app.samsungapps" => "Galaxy Store".into(),
        "com.amazon.venezia" => "Amazon Appstore".into(),
        "org.fdroid.fdroid" => "F-Droid".into(),
        "com.huawei.appmarket" => "AppGallery".into(),
        "com.xiaomi.mipicks" | "com.xiaomi.market" => "GetApps".into(),
        "com.google.android.packageinstaller"
        | "com.android.packageinstaller"
        | "com.android.shell" => "an installer file".into(),
        other => other.into(),
    }
}

/// The setup saved in the backup at `root`, sealed or not; None when there is none or it does
/// not read.
pub fn saved(root: &std::path::Path) -> Option<Setup> {
    use crate::disk::{BackupRel, BackupRoot};
    let path = root.at(&BackupRel::fixed(FILE));
    let text = crate::store::read_text(&crate::store::stored(&path)?)?;
    Setup::from_json(&text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Setup {
        Setup {
            settings: vec![Setting {
                space: "system".into(),
                key: "font_scale".into(),
                value: "1.15".into(),
            }],
            night: Some("yes".into()),
            sounds: vec![Sound {
                kind: "ringtone".into(),
                title: "Morning walk".into(),
                path: Some("/storage/emulated/0/Ringtones/walk.mp3".into()),
            }],
            defaults: vec![("BROWSER".into(), "com.brave.browser".into())],
            wifi: vec!["Home 5G".into(), "Office".into()],
            apps: vec![AppSetup {
                package: "com.whatsapp".into(),
                version: Some("2.24.25.78".into()),
                installer: Some("com.android.vending".into()),
                installed: Some("2024-03-01 10:22:11".into()),
                granted: vec!["android.permission.CAMERA".into()],
            }],
        }
    }

    #[test]
    fn a_saved_setup_reads_back_whole() {
        let setup = sample();

        assert_eq!(Setup::from_json(&setup.to_json()), Some(setup));
        assert_eq!(Setup::from_json("not json"), None);
        assert!(Setup::from_json("{}").unwrap().is_empty());
    }

    #[test]
    fn the_result_line_and_the_report_name_what_was_saved() {
        let setup = sample();

        assert_eq!(
            setup.saved_line().unwrap(),
            "Phone setup saved: 2 settings, 1 sound, 1 default app, 2 Wi-Fi names and the details of 1 app."
        );
        assert_eq!(
            setup.app_lines(),
            ["com.whatsapp 2.24.25.78, from Play Store, installed 2024-03-01 10:22:11"]
        );
        assert_eq!(Setup::default().saved_line(), None);
    }
}
