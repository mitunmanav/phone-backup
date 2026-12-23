//! The file the window keeps its settings in: names and values, saved whole. A file that is there
//! and cannot be read is told apart from none at all, so its settings are never taken for a first
//! start's and saved over.

use super::staging::{patiently, remove_if_stale, rename_patiently, write_whole};
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// What a settings file holds.
#[derive(Debug, PartialEq)]
pub enum SettingsFile {
    /// There is no such file.
    Missing,
    Read(BTreeMap<String, String>),
    /// It is there, and this is why it could not be read.
    Unreadable(String),
}

/// Reads the settings file at `path`, whose text `parse` understands ([`parse_settings`] for one
/// [`write_settings`] saved).
pub fn read_settings(
    path: &Path,
    parse: impl FnOnce(&str) -> Result<BTreeMap<String, String>, String>,
) -> SettingsFile {
    match patiently(std::time::Duration::from_millis(50), || {
        fs::read_to_string(path)
    }) {
        Ok(text) => parse(&text).map_or_else(SettingsFile::Unreadable, SettingsFile::Read),
        Err(e) if e.kind() == io::ErrorKind::NotFound => SettingsFile::Missing,
        Err(e) => SettingsFile::Unreadable(e.to_string()),
    }
}

/// The settings in `text`, as [`write_settings`] saves them.
pub fn parse_settings(text: &str) -> Result<BTreeMap<String, String>, String> {
    serde_json::from_str(text).map_err(|e| format!("it is damaged ({e})"))
}

/// Saves `settings` to `path`, making its folder when it is not there yet. After a crash or on a
/// full drive the file holds the settings from before or these, never a mix.
pub fn write_settings(path: &Path, settings: &BTreeMap<String, String>) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
        // Copies a run that crashed left beside the file.
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            if entry.file_type().is_ok_and(|t| t.is_file()) {
                let _ = remove_if_stale(&entry, &entry.file_name().to_string_lossy());
            }
        }
    }
    let mut text = serde_json::to_string_pretty(settings).map_err(io::Error::other)?;
    text.push('\n');
    write_whole(path, text.as_bytes())
}

/// Gives a settings file that cannot be read another name beside it, so new settings can be
/// saved and the old file is still there to look at. Returns its new path.
pub fn set_settings_aside(path: &Path) -> io::Result<PathBuf> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let free = (1..1000)
        .map(|n| match n {
            1 => path.with_file_name(format!("{name}.unreadable")),
            n => path.with_file_name(format!("{name}.unreadable-{n}")),
        })
        .find(|p| fs::symlink_metadata(p).is_err_and(|e| e.kind() == io::ErrorKind::NotFound))
        .ok_or_else(|| io::Error::from(io::ErrorKind::AlreadyExists))?;
    rename_patiently(path, &free)?;
    Ok(free)
}

#[cfg(test)]
mod tests {
    use super::super::staging::{After, Killable, cut_off};
    use super::*;

    fn settings(dest: &str) -> BTreeMap<String, String> {
        [("dest", dest), ("folders", "DCIM\n\n"), ("sound", "1")]
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .into()
    }

    #[test]
    fn settings_read_back_as_they_were_saved() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("made for it").join("settings.json");

        write_settings(&path, &settings(r"E:\Fotos é")).unwrap();

        assert_eq!(
            read_settings(&path, parse_settings),
            SettingsFile::Read(settings(r"E:\Fotos é"))
        );
    }

    #[test]
    fn a_file_that_cannot_be_read_is_not_a_missing_one() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        assert_eq!(read_settings(&path, parse_settings), SettingsFile::Missing);

        write_settings(&path, &settings("E:")).unwrap();
        let whole = fs::read(&path).unwrap();
        for cut in [
            &whole[..0],
            &whole[..20],
            &whole[..whole.len() - 2],
            b"\xff",
        ] {
            fs::write(&path, cut).unwrap();
            let read = read_settings(&path, parse_settings);
            assert!(matches!(read, SettingsFile::Unreadable(_)), "{read:?}");
        }
        // In its place a folder, which no program reads as a file.
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        let read = read_settings(&path, parse_settings);
        assert!(matches!(read, SettingsFile::Unreadable(_)), "{read:?}");
    }

    #[test]
    fn a_save_cut_off_at_any_step_leaves_the_old_or_the_new_settings() {
        for after in [After::Works, After::Fails] {
            for n in 0.. {
                let dir = tempfile::tempdir().unwrap();
                let path = dir.path().join("settings.json");
                write_settings(&path, &settings("old")).unwrap();

                let (saved, cut) = cut_off(n, after, || write_settings(&path, &settings("new")));

                let want = if saved.is_ok() { "new" } else { "old" };
                let at = format!("step {n}, {after:?}");
                assert_eq!(
                    read_settings(&path, parse_settings),
                    SettingsFile::Read(settings(want)),
                    "{at}"
                );
                assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1, "{at}");
                if !cut {
                    assert!(n >= 4, "made, written, flushed and renamed, but only {n}");
                    break;
                }
            }
        }
    }

    #[test]
    fn an_app_killed_at_any_step_of_a_save_starts_again_with_the_old_or_the_new_settings() {
        let job = Killable::new(
            "disk::settings::tests::an_app_killed_at_any_step_of_a_save_starts_again_with_the_old_or_the_new_settings",
            |dir| write_settings(&dir.join("settings.json"), &settings("new")).unwrap(),
        );
        for n in 0.. {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("settings.json");
            write_settings(&path, &settings("old")).unwrap();

            let killed = job.run(n, dir.path());

            let read = read_settings(&path, parse_settings);
            if !killed {
                assert_eq!(read, SettingsFile::Read(settings("new")));
                assert!(n >= 4, "made, written, flushed and renamed, but only {n}");
                break;
            }
            assert_eq!(read, SettingsFile::Read(settings("old")), "step {n}");
            // The next save works, and clears away what the killed one left.
            write_settings(&path, &settings("next")).unwrap();
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1, "step {n}");
        }
    }

    #[test]
    fn a_file_set_aside_keeps_its_bytes_and_takes_no_other_ones_place() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let mut kept = Vec::new();
        for text in ["first", "second"] {
            fs::write(&path, text).unwrap();
            kept.push(set_settings_aside(&path).unwrap());
            assert!(!path.exists());
        }

        let read = |p: &PathBuf| fs::read_to_string(p).unwrap();
        assert_eq!(
            kept.iter().map(read).collect::<Vec<_>>(),
            ["first", "second"]
        );
    }
}
