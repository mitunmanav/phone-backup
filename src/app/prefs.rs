//! The settings kept between runs, read from and written to eframe's key-value storage.

use crate::*;

/// Everything the window remembers between runs.
#[derive(Clone, PartialEq)]
pub(crate) struct Prefs {
    /// Where backups go. Always absolute.
    pub(crate) dest: PathBuf,
    /// No backup folder was saved yet: the intro is shown.
    pub(crate) first_run: bool,
    pub(crate) pick: Pick,
    pub(crate) pair_addr: String,
    pub(crate) connect_addr: String,
    pub(crate) sound: bool,
    /// Which of `sound::SOUNDS`.
    pub(crate) sound_pick: usize,
    /// Which of `KEEP`.
    pub(crate) keep: usize,
    /// How far dark mode's greys sit above black, at most `GREY_MAX`.
    pub(crate) grey: u8,
    pub(crate) auto_zoom: bool,
}

/// Home folder, not Documents: Documents is often synced to OneDrive, and this stays offline.
pub(crate) fn default_dest() -> PathBuf {
    let home = ["USERPROFILE", "HOME"]
        .iter()
        .filter_map(env::var_os)
        .map(PathBuf::from)
        .find(|p| p.is_absolute());
    // Without a home folder, the folder the app runs in, made absolute: a relative path would
    // follow whatever folder the process happens to be in.
    let base = home
        .or_else(|| env::current_dir().ok())
        .unwrap_or_else(env::temp_dir);
    base.join("Phone backups")
}

impl Prefs {
    /// Reads the settings through `get`; anything missing or not usable gets its default.
    pub(crate) fn from_kv(get: impl Fn(&str) -> Option<String>, default_dest: PathBuf) -> Prefs {
        let text = |key: &str| get(key).unwrap_or_default();
        let index = |key: &str, len: usize| {
            get(key)
                .and_then(|s| s.parse::<usize>().ok())
                .filter(|&i| i < len)
                .unwrap_or(0)
        };
        let saved_dest = get("dest");
        // Only a full path counts: an empty or relative one would put backups wherever the
        // process happens to run.
        let dest = saved_dest
            .as_deref()
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or(default_dest);
        // Stored as 0/1 digits: files, apps, data, then the five types. Everything is on by default.
        let bits: Vec<bool> = text("pick").chars().map(|c| c != '0').collect();
        let on = |i: usize| bits.get(i).copied().unwrap_or(true);
        let pick = Pick {
            files: on(0),
            apps: on(1),
            data: on(2),
            // One per line; none: all folders. A blank line is "files in no folder".
            folders: text("folders").lines().map(str::to_string).collect(),
            kinds: std::array::from_fn(|k| on(3 + k)),
            max_size: text("max_size").parse().ok(),
            check_contents: text("check_contents") == "1",
            // On unless the user turned it off.
            check_before_restore: text("check_before_restore") != "0",
            check_after_restore: text("check_after_restore") != "0",
            ..Pick::default()
        };
        Prefs {
            dest,
            first_run: saved_dest.is_none(),
            pick,
            pair_addr: text("pair_addr"),
            connect_addr: text("connect_addr"),
            sound: text("sound") == "1",
            sound_pick: index("sound_pick", sound::SOUNDS.len()),
            keep: index("keep", KEEP.len()),
            grey: text("grey").parse::<u8>().map_or(0, |g| g.min(GREY_MAX)),
            auto_zoom: text("auto_zoom") != "off",
        }
    }

    /// The settings as key-value pairs to store.
    pub(crate) fn to_kv(&self) -> Vec<(&'static str, String)> {
        let bit = |b: bool| if b { '1' } else { '0' };
        let p = &self.pick;
        let mut kv = vec![
            ("pair_addr", self.pair_addr.clone()),
            ("connect_addr", self.connect_addr.clone()),
            ("sound", bit(self.sound).to_string()),
            ("sound_pick", self.sound_pick.to_string()),
            ("keep", self.keep.to_string()),
            ("grey", self.grey.to_string()),
            (
                "auto_zoom",
                if self.auto_zoom { "on" } else { "off" }.into(),
            ),
            (
                "pick",
                [p.files, p.apps, p.data]
                    .iter()
                    .chain(&p.kinds)
                    .map(|&b| bit(b))
                    .collect(),
            ),
            // Each folder ends its line, so {""} (top-level files only) saves as a blank line,
            // not as nothing, which would load back as all folders.
            (
                "folders",
                p.folders.iter().map(|f| format!("{f}\n")).collect(),
            ),
            (
                "max_size",
                p.max_size.map(|m| m.to_string()).unwrap_or_default(),
            ),
            ("check_contents", bit(p.check_contents).to_string()),
            (
                "check_before_restore",
                bit(p.check_before_restore).to_string(),
            ),
            (
                "check_after_restore",
                bit(p.check_after_restore).to_string(),
            ),
        ];
        // A folder name that is not Unicode cannot be stored as text without changing it, so the
        // last one that could be stays.
        if let Some(dest) = self.dest.to_str() {
            kv.push(("dest", dest.to_string()));
        }
        kv
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(pairs: &[(&str, &str)]) -> Prefs {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        Prefs::from_kv(|k| map.get(k).cloned(), env::temp_dir().join("default"))
    }

    #[test]
    fn every_setting_survives_a_save_and_load() {
        let saved = Prefs {
            dest: env::temp_dir().join("Backups here"),
            first_run: false,
            pick: Pick {
                files: true,
                apps: false,
                data: true,
                folders: [String::new(), "DCIM".into()].into(),
                kinds: [true, false, true, false, true],
                max_size: Some(4_000_000_000),
                check_contents: true,
                check_before_restore: false,
                check_after_restore: false,
                ..Pick::default()
            },
            pair_addr: "192.168.1.5:37145".into(),
            connect_addr: "phone.local:5555".into(),
            sound: true,
            sound_pick: sound::SOUNDS.len() - 1,
            keep: KEEP.len() - 1,
            grey: GREY_MAX,
            auto_zoom: false,
        };
        let kv = saved.to_kv();
        let pairs: Vec<(&str, &str)> = kv.iter().map(|(k, v)| (*k, v.as_str())).collect();
        assert!(read(&pairs) == saved);
    }

    #[test]
    fn a_first_run_gets_the_defaults() {
        let p = read(&[]);
        assert!(p.first_run);
        assert_eq!(p.dest, env::temp_dir().join("default"));
        assert!(p.pick == Pick::default());
        assert!(p.auto_zoom);
        assert_eq!((p.sound, p.sound_pick, p.keep, p.grey), (false, 0, 0, 0));
    }

    #[test]
    fn an_empty_or_relative_backup_folder_falls_back_to_the_default() {
        for bad in ["", "abc", "Phone backups"] {
            let p = read(&[("dest", bad)]);
            assert_eq!(p.dest, env::temp_dir().join("default"), "{bad:?}");
            assert!(
                !p.first_run,
                "{bad:?} was saved, so this is not a first run"
            );
        }
    }

    #[test]
    fn numbers_out_of_range_are_reset_or_capped() {
        let p = read(&[
            ("keep", "99"),
            ("sound_pick", "-1"),
            ("grey", "250"),
            ("max_size", "lots"),
        ]);
        assert_eq!((p.keep, p.sound_pick, p.grey), (0, 0, GREY_MAX));
        assert_eq!(p.pick.max_size, None);
    }

    #[test]
    fn the_default_folder_is_absolute() {
        assert!(default_dest().is_absolute());
    }
}
