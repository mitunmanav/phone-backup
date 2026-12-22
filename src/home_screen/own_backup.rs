//! Home screen apps with a backup of their own: Nova Launcher, Lawnchair, and Samsung's Home Up
//! (Good Lock). They do not share their layout, but each saves it as a file the user can restore
//! in the app. A backup notes where those files are; the file backup copies them with the
//! phone's other files, and a restore puts them back where they were and says which buttons to
//! press.

use crate::phone::Device;

/// A home screen app with its own backup: its package, its name, where its files end, and how
/// to restore one in it.
struct Own {
    package: &'static str,
    name: &'static str,
    /// `find` tests that pick its backup files.
    find: &'static str,
    restore: &'static str,
}

const OWN: [Own; 3] = [
    Own {
        package: "com.teslacoilsw.launcher",
        name: "Nova Launcher",
        find: "-name '*.novabackup'",
        restore: "open Nova Settings, Backup & import, Restore or manage backups, and pick it",
    },
    Own {
        package: "app.lawnchair",
        name: "Lawnchair",
        find: "-name '*.lawnchairbackup'",
        restore: "open Home settings, More, Restore backup, and pick it",
    },
    Own {
        package: "com.sec.android.app.launcher",
        name: "Home Up (Good Lock)",
        find: "-path '*/.AutoBackup/*' -name '*.exml'",
        restore: "install Good Lock and Home Up, open Back up and Restore in Home Up, and pick it",
    },
];

/// The newest of the home screen app `home_app`'s own backup files on the phone, by their
/// paths, at most three. Empty for an app with none, or when the phone did not answer.
pub fn find_own_backups(phone: &dyn Device, home_app: &str) -> Vec<String> {
    let Some(own) = OWN.iter().find(|o| o.package == home_app) else {
        return Vec::new();
    };
    let line = format!(
        "find /sdcard/ -maxdepth 5 -type f \\( {} \\) -not -path '/sdcard/Android/*' -exec stat -c '%Y %n' {{}} + 2>/dev/null | sort -rn | head -n 3",
        own.find
    );
    phone
        .shell(&line)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.split_once(' ').map(|(_, p)| p.trim().to_string()))
        .filter(|p| p.starts_with("/sdcard/") && !p.contains('\n'))
        .collect()
}

/// The line a backup shows when the home screen app `home_app` keeps its own backup at
/// `paths`: it goes with the phone's files when `files` are backed up.
pub fn saved_note(home_app: &str, paths: &[String], files: bool) -> Option<String> {
    let own = OWN.iter().find(|o| o.package == home_app)?;
    let newest = paths.first()?;
    Some(if files {
        format!(
            "{}'s own home screen backup ({newest}) is saved with the phone's files.",
            own.name
        )
    } else {
        format!(
            "{} keeps its own home screen backup at {newest}. Back up the phone's files too to keep it.",
            own.name
        )
    })
}

/// The line a restore shows for the own backups at `paths` of `home_app`, or None when there
/// are none.
pub fn own_backup_line(home_app: &str, paths: &[String]) -> Option<String> {
    let own = OWN.iter().find(|o| o.package == home_app)?;
    let newest = paths.first()?;
    Some(format!(
        "{} keeps its own home screen backup, put back at {newest} when the phone's files are restored. To bring the layout back, {}.",
        own.name, own.restore
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_line_names_the_newest_file_and_the_buttons() {
        let line = own_backup_line(
            "app.lawnchair",
            &["/sdcard/Download/home.lawnchairbackup".into()],
        )
        .unwrap();

        assert_eq!(
            line,
            "Lawnchair keeps its own home screen backup, put back at /sdcard/Download/home.lawnchairbackup when the phone's files are restored. To bring the layout back, open Home settings, More, Restore backup, and pick it."
        );
    }

    #[test]
    fn an_app_without_its_own_backup_has_no_line() {
        assert_eq!(
            own_backup_line("com.android.launcher3", &["/sdcard/x".into()]),
            None
        );
        assert_eq!(own_backup_line("app.lawnchair", &[]), None);
    }
}
