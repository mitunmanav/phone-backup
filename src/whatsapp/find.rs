//! Finds WhatsApp's own local chat backup: on a phone, and in a backup made of one.
//!
//! WhatsApp writes its chats once a day, and whenever the user taps Back up in its settings, to
//! `Databases/msgstore.db.crypt15` in its folder of shared storage. Older days keep their copies
//! as `msgstore-2026-12-01.1.db.crypt15`. A files backup copies the whole folder.

use crate::phone::Device;
use crate::phone::sh_quote;
use crate::store;
use std::fs;
use std::path::{Path, PathBuf};

/// The two WhatsApp apps, each with its own folder and its own chats.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum App {
    WhatsApp,
    Business,
}

impl App {
    pub const ALL: [App; 2] = [App::WhatsApp, App::Business];

    /// The app's name as the user sees it.
    pub fn name(self) -> &'static str {
        match self {
            App::WhatsApp => "WhatsApp",
            App::Business => "WhatsApp Business",
        }
    }

    /// The app's package on the phone.
    pub fn package(self) -> &'static str {
        match self {
            App::WhatsApp => "com.whatsapp",
            App::Business => "com.whatsapp.w4b",
        }
    }

    /// The app's folder in shared storage, from the storage's top.
    pub fn folder(self) -> &'static str {
        match self {
            App::WhatsApp => "Android/media/com.whatsapp/WhatsApp",
            App::Business => "Android/media/com.whatsapp.w4b/WhatsApp Business",
        }
    }

    /// The folder WhatsApp used before Android 11, at the top of shared storage.
    pub fn old_folder(self) -> &'static str {
        match self {
            App::WhatsApp => "WhatsApp",
            App::Business => "WhatsApp Business",
        }
    }

    /// Both folders the app has used, the Android 11 one first.
    pub fn folders(self) -> [&'static str; 2] {
        [self.folder(), self.old_folder()]
    }

    /// A short name for folders the app makes: `whatsapp` or `whatsapp-business`.
    pub fn slug(self) -> &'static str {
        match self {
            App::WhatsApp => "whatsapp",
            App::Business => "whatsapp-business",
        }
    }
}

/// How WhatsApp locked a chat backup, from the end of its name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lock {
    /// End-to-end encrypted: the 64-digit key the user wrote down unlocks it.
    Crypt15,
    /// Locked with a key kept inside WhatsApp's own private storage.
    Crypt14,
    /// An older form of the same.
    Crypt12,
    /// Any other `crypt` number.
    Other(u16),
}

impl Lock {
    /// The lock of a chat backup named `name`, or None when `name` is not one.
    pub fn of(name: &str) -> Option<Lock> {
        if !name.starts_with("msgstore") || name.starts_with("msgstore-increment") {
            return None;
        }
        let (_, number) = name.rsplit_once(".crypt")?;
        Some(match number.parse::<u16>().ok()? {
            15 => Lock::Crypt15,
            14 => Lock::Crypt14,
            12 => Lock::Crypt12,
            n => Lock::Other(n),
        })
    }

    /// True when this computer can open the chats with the user's 64-digit key.
    pub fn readable(self) -> bool {
        self == Lock::Crypt15
    }

    /// The lock in words.
    pub fn words(self) -> &'static str {
        match self {
            Lock::Crypt15 => "end-to-end encrypted",
            _ => "not end-to-end encrypted",
        }
    }
}

/// The newest chat backup of one app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chats {
    pub app: App,
    /// The file's name, such as `msgstore.db.crypt15`.
    pub name: String,
    pub size: u64,
    /// When WhatsApp wrote it, in seconds since 1970, when the phone said.
    pub when: Option<i64>,
    pub lock: Lock,
    /// True when the app's folder also holds `msgstore-increment` files this app cannot read.
    pub increments: bool,
}

impl Chats {
    /// What the user needs to know about this backup, in one line.
    pub fn words(&self) -> String {
        let made = match self.when {
            Some(secs) => format!(
                "last chat backup {}",
                crate::export::time::when_ms(secs.saturating_mul(1000))
            ),
            None => "chat backup found".to_string(),
        };
        let mut line = format!(
            "{}: {made}, {}, {}.",
            self.app.name(),
            crate::words::size(self.size),
            self.lock.words()
        );
        if self.increments {
            line += " The newest messages may be missing here, because WhatsApp keeps them in \
                extra files this app cannot read yet.";
        }
        line
    }
}

/// True when `name` is one of WhatsApp's extra files of changes since the last backup.
fn is_increment(name: &str) -> bool {
    name.starts_with("msgstore-increment")
        && name
            .rsplit_once(".crypt")
            .is_some_and(|(_, number)| number.parse::<u16>().is_ok())
}

/// The date in a dated copy's name (`msgstore-2026-12-01.1.db.crypt15`), as written.
fn dated(name: &str) -> &str {
    name.strip_prefix("msgstore-")
        .and_then(|rest| rest.get(..10))
        .unwrap_or("")
}

/// The newest chat backup among `files` (name, size, time), or None when there is none.
/// WhatsApp's current backup is always `msgstore.db.crypt*`; dated copies are older days.
pub fn newest(
    app: App,
    files: impl IntoIterator<Item = (String, u64, Option<i64>)>,
) -> Option<Chats> {
    files
        .into_iter()
        .filter_map(|(name, size, when)| {
            let lock = Lock::of(&name)?;
            Some(Chats {
                app,
                name,
                size,
                when,
                lock,
                increments: false,
            })
        })
        .max_by(|a, b| {
            let current = |c: &Chats| c.name.starts_with("msgstore.db.");
            (current(a), a.when, dated(&a.name), a.lock == Lock::Crypt15).cmp(&(
                current(b),
                b.when,
                dated(&b.name),
                b.lock == Lock::Crypt15,
            ))
        })
}

/// The newest chat backup of each WhatsApp app on `phone`. An app that is not on the phone, or
/// has made no backup, is left out.
pub fn on_phone(phone: &dyn Device) -> Result<Vec<Chats>, String> {
    let mut found = Vec::new();
    for app in App::ALL {
        let mut files = Vec::new();
        let mut increments = false;
        for folder in [app.old_folder(), app.folder()] {
            let dir = format!("/sdcard/{folder}/Databases");
            let listed = phone.shell(&format!("find {}", sh_quote(&dir)))?;
            let names: Vec<(&str, &str)> = listed
                .lines()
                .filter_map(|p| {
                    let name = p
                        .strip_prefix(dir.as_str())?
                        .strip_prefix('/')
                        .filter(|name| !name.contains('/'))?;
                    Some((p, name))
                })
                .collect();
            increments |= names.iter().any(|(_, name)| is_increment(name));
            let paths: Vec<&str> = names
                .iter()
                .filter(|(_, name)| Lock::of(name).is_some())
                .map(|(path, _)| *path)
                .collect();
            if paths.is_empty() {
                continue;
            }
            let quoted: Vec<String> = paths.iter().map(|p| sh_quote(p)).collect();
            let stats = phone.shell(&format!("stat -c '%s %Y %n' {}", quoted.join(" ")))?;
            files.extend(stats.lines().filter_map(|line| {
                let mut parts = line.splitn(3, ' ');
                let size = parts.next()?.parse().ok()?;
                let when = parts.next()?.parse().ok();
                let (_, name) = parts.next()?.rsplit_once('/')?;
                Some((name.to_string(), size, when))
            }));
        }
        if let Some(mut chats) = newest(app, files) {
            chats.increments = increments;
            found.push(chats);
        }
    }
    Ok(found)
}

/// A folder of the app inside the backup at `root`, by its name in shared storage.
pub(super) fn folder_path(root: &Path, folder: &str) -> PathBuf {
    folder
        .split('/')
        .fold(root.join("files"), |at, part| at.join(part))
}

/// The app's folder inside the backup at `root`.
pub fn folder_in(root: &Path, app: App) -> PathBuf {
    folder_path(root, app.folder())
}

/// The newest chat backup of each WhatsApp app in the backup at `root`, with the file that
/// holds it (sealed or plain). Its time is not known: a backup's copies carry the day they
/// were copied, not the day WhatsApp wrote them.
pub fn in_backup(root: &Path) -> Vec<(Chats, PathBuf)> {
    let mut found = Vec::new();
    for app in App::ALL {
        let mut best = None;
        let mut increments = false;
        for folder in app.folders() {
            let dir = folder_path(root, folder).join("Databases");
            let Ok(entries) = fs::read_dir(&dir) else {
                continue;
            };
            let files: Vec<(String, u64, PathBuf)> = entries
                .flatten()
                .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
                .filter_map(|e| {
                    let path = e.path();
                    let name = store::plain_path(&path).file_name()?.to_str()?.to_string();
                    let stored = e.metadata().ok()?.len();
                    let size = store::plain_size(&path, stored).unwrap_or(stored);
                    Some((name, size, path))
                })
                .collect();
            increments |= files.iter().any(|(name, ..)| is_increment(name));
            if best.is_some() {
                continue;
            }
            let chats = newest(
                app,
                files
                    .iter()
                    .map(|(name, size, _)| (name.clone(), *size, None)),
            );
            if let Some(chats) = chats
                && let Some(path) = files
                    .iter()
                    .find(|(name, ..)| *name == chats.name)
                    .map(|(.., path)| path.clone())
            {
                best = Some((chats, path));
            }
        }
        if let Some((mut chats, path)) = best {
            chats.increments = increments;
            found.push((chats, path));
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str, when: Option<i64>) -> (String, u64, Option<i64>) {
        (name.to_string(), 1000, when)
    }

    #[test]
    fn a_chat_backup_is_known_by_its_name_and_lock() {
        assert_eq!(Lock::of("msgstore.db.crypt15"), Some(Lock::Crypt15));
        assert_eq!(
            Lock::of("msgstore-2026-12-01.1.db.crypt14"),
            Some(Lock::Crypt14)
        );
        assert_eq!(Lock::of("msgstore.db.crypt12"), Some(Lock::Crypt12));
        assert_eq!(Lock::of("msgstore.db.crypt8"), Some(Lock::Other(8)));
        assert_eq!(Lock::of("wa.db.crypt15"), None);
        assert_eq!(Lock::of("msgstore.db"), None);
        assert_eq!(Lock::of("msgstore.db.cryptX"), None);
        assert!(Lock::Crypt15.readable());
        assert!(!Lock::Crypt14.readable());
    }

    #[test]
    fn the_current_backup_wins_over_dated_copies_of_older_days() {
        let found = newest(
            App::WhatsApp,
            [
                file("msgstore-2026-12-10.1.db.crypt15", Some(300)),
                file("msgstore.db.crypt15", Some(200)),
                file("msgstore-2026-12-09.1.db.crypt15", Some(100)),
            ],
        )
        .unwrap();
        assert_eq!(found.name, "msgstore.db.crypt15");
    }

    #[test]
    fn without_a_current_backup_the_latest_dated_copy_is_used() {
        let found = newest(
            App::Business,
            [
                file("msgstore-2026-12-09.1.db.crypt15", None),
                file("msgstore-2026-12-11.1.db.crypt15", None),
                file("msgstore-2026-12-10.1.db.crypt15", None),
            ],
        )
        .unwrap();
        assert_eq!(found.name, "msgstore-2026-12-11.1.db.crypt15");
        assert_eq!(found.app, App::Business);
    }

    #[test]
    fn a_newer_end_to_end_backup_wins_over_an_older_kind_left_beside_it() {
        let found = newest(
            App::WhatsApp,
            [
                file("msgstore.db.crypt14", Some(100)),
                file("msgstore.db.crypt15", Some(200)),
            ],
        )
        .unwrap();
        assert_eq!(found.lock, Lock::Crypt15);
    }

    #[test]
    fn increment_files_are_not_chat_backups() {
        assert_eq!(Lock::of("msgstore-increment-1.db.crypt15"), None);
        assert_eq!(
            newest(
                App::WhatsApp,
                [file("msgstore-increment-1.db.crypt15", Some(100))]
            ),
            None
        );
    }

    #[test]
    fn other_files_in_the_databases_folder_are_not_chat_backups() {
        assert_eq!(
            newest(
                App::WhatsApp,
                [file("wa.db.crypt15", None), file("chatsettings.db", None)]
            ),
            None
        );
    }

    #[test]
    fn the_line_for_a_backup_names_the_app_its_size_and_its_lock() {
        let chats = Chats {
            app: App::Business,
            name: "msgstore.db.crypt14".into(),
            size: 2 * 1024 * 1024,
            when: None,
            lock: Lock::Crypt14,
            increments: false,
        };
        let line = chats.words();
        assert!(
            line.starts_with("WhatsApp Business: chat backup found, "),
            "{line}"
        );
        assert!(line.ends_with("not end-to-end encrypted."), "{line}");
    }

    #[test]
    fn each_app_has_its_own_folder_in_a_backup() {
        let root = Path::new("backup");
        assert_eq!(
            folder_in(root, App::WhatsApp),
            root.join("files/Android/media/com.whatsapp/WhatsApp")
                .components()
                .collect::<PathBuf>()
        );
        assert!(folder_in(root, App::Business).ends_with("WhatsApp Business"));
    }
}
