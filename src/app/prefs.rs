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
    /// High contrast on or off; None: as the system asks.
    pub(crate) contrast: Option<bool>,
    /// After a backup, messages older than this many months are offered to be deleted from the
    /// phone. 0: not offered.
    pub(crate) old_texts: u32,
    /// The code of the language chosen in Settings; None: the system's own.
    pub(crate) language: Option<&'static str>,
    /// Bytes a second that earlier backups reached, by connection and phone model.
    pub(crate) speeds: BTreeMap<String, u64>,
    /// The last test restore of each backup folder: when (Unix seconds) and whether it passed.
    pub(crate) drills: BTreeMap<PathBuf, (u64, bool)>,
    /// Backup folders whose phone backs itself up when plugged in, each with when (Unix
    /// seconds) it last did, 0 for never. None are chosen at first.
    pub(crate) auto: BTreeMap<PathBuf, u64>,
    /// What the last backup made by hand of each folder in `auto` copied: its phone backs itself
    /// up with the same choices.
    pub(crate) auto_picks: BTreeMap<PathBuf, Pick>,
    /// Choices the user saved under a name of their own, such as "Photos only".
    pub(crate) saved_picks: BTreeMap<String, Pick>,
    /// Connected clouds and what was sent to them.
    pub(crate) cloud: CloudPrefs,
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

/// A backup's choices as JSON: what it copies, never the restore-only choices.
pub(crate) fn pick_json(p: &Pick) -> serde_json::Value {
    serde_json::json!({
        "files": p.files,
        "apps": p.apps,
        "data": p.data,
        "folders": p.folders,
        "kinds": p.kinds,
        "max_size": p.max_size,
        "only": p.only,
        "check_contents": p.check_contents,
        "personal": p.personal,
        "keep_helper": p.keep_helper,
        "skip": p.skip,
        "only_apps": p.only_apps,
        "blocked": p.blocked,
        "conversations": p.conversations,
    })
}

/// The choices [`pick_json`] wrote; None when `v` is not such a choice. A choice missing from
/// `v`, as from an older app, takes its default.
fn pick_from_json(v: &serde_json::Value) -> Option<Pick> {
    let base = Pick::default();
    let flag = |key: &str, or: bool| match v.get(key) {
        None => Some(or),
        Some(b) => b.as_bool(),
    };
    let names = |key: &str| -> Option<BTreeSet<String>> {
        match v.get(key) {
            None => Some(BTreeSet::new()),
            Some(list) => list
                .as_array()?
                .iter()
                .map(|n| n.as_str().map(str::to_string))
                .collect(),
        }
    };
    fn flags<const N: usize>(v: Option<&serde_json::Value>, or: [bool; N]) -> Option<[bool; N]> {
        let Some(list) = v else {
            return Some(or);
        };
        let read: Vec<bool> = list
            .as_array()?
            .iter()
            .map(serde_json::Value::as_bool)
            .collect::<Option<_>>()?;
        read.try_into().ok()
    }
    v.as_object()?;
    Some(Pick {
        files: flag("files", base.files)?,
        apps: flag("apps", base.apps)?,
        data: flag("data", base.data)?,
        folders: names("folders")?,
        kinds: flags(v.get("kinds"), base.kinds)?,
        max_size: match v.get("max_size") {
            None | Some(serde_json::Value::Null) => None,
            Some(m) => Some(m.as_u64()?),
        },
        only: names("only")?,
        check_contents: flag("check_contents", base.check_contents)?,
        personal: flags(v.get("personal"), base.personal)?,
        keep_helper: flag("keep_helper", base.keep_helper)?,
        skip: names("skip")?,
        blocked: flag("blocked", base.blocked)?,
        only_apps: match v.get("only_apps") {
            None | Some(serde_json::Value::Null) => None,
            Some(_) => Some(names("only_apps")?),
        },
        conversations: match v.get("conversations") {
            None | Some(serde_json::Value::Null) => None,
            Some(_) => Some(names("conversations")?),
        },
        ..base
    })
}

/// Names one per line, each ending its line, so {""} saves as a blank line, not as nothing. A
/// line break or `\` in a name is written as `\n`, `\r` or `\\`, so a name cannot split in two.
fn as_lines(names: &BTreeSet<String>) -> String {
    let mut out = String::new();
    for name in names {
        for c in name.chars() {
            match c {
                '\\' => out.push_str(r"\\"),
                '\n' => out.push_str(r"\n"),
                '\r' => out.push_str(r"\r"),
                c => out.push(c),
            }
        }
        out.push('\n');
    }
    out
}

/// The names `as_lines` wrote. A `\` before any other letter is kept as it is, as names saved
/// before line breaks were written this way read back unchanged.
fn lines_of(text: &str) -> BTreeSet<String> {
    text.lines()
        .map(|line| {
            let mut name = String::new();
            let mut chars = line.chars().peekable();
            while let Some(c) = chars.next() {
                let escaped = match (c, chars.peek()) {
                    ('\\', Some('\\')) => Some('\\'),
                    ('\\', Some('n')) => Some('\n'),
                    ('\\', Some('r')) => Some('\r'),
                    _ => None,
                };
                match escaped {
                    Some(e) => {
                        chars.next();
                        name.push(e);
                    }
                    None => name.push(c),
                }
            }
            name
        })
        .collect()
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
            folders: lines_of(&text("folders")),
            // One per line; none: by folder, type and size.
            only: lines_of(&text("only")),
            kinds: std::array::from_fn(|k| on(3 + k)),
            // As 0/1 digits in the order of `restore::PERSONAL`. Settings saved before backups
            // picked each kind have none: all four are on, as personal data was then.
            personal: {
                let personal = text("personal");
                std::array::from_fn(|k| personal.chars().nth(k).is_none_or(|c| c != '0'))
            },
            max_size: text("max_size").parse().ok(),
            check_contents: text("check_contents") == "1",
            // On unless the user turned it off.
            check_before_restore: text("check_before_restore") != "0",
            check_after_restore: text("check_after_restore") != "0",
            keep_helper: text("keep_helper") == "1",
            // Patterns of files to leave out, one per line; none leaves nothing out.
            skip: lines_of(&text("skip")),
            // "1" when only some apps are saved, then those apps one per line.
            only_apps: (text("only_apps_on") == "1").then(|| lines_of(&text("only_apps"))),
            blocked: text("blocked") == "1",
            // "1" when only some conversations' messages are saved, then their keys one per line.
            conversations: (text("conversations_on") == "1")
                .then(|| lines_of(&text("conversations"))),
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
            contrast: match text("contrast").as_str() {
                "on" => Some(true),
                "off" => Some(false),
                _ => None,
            },
            // Only what the list offers: an age read wrong must not delete newer messages.
            old_texts: text("old_texts")
                .parse()
                .ok()
                .filter(|months| AGES.iter().any(|(age, _)| age == months))
                .unwrap_or(0),
            language: lang::LANGS
                .iter()
                .find(|l| l.code == text("language"))
                .map(|l| l.code),
            // "<bytes a second> <connection> <model>", one per line; a line that does not read
            // is dropped, and that phone gets the careful guess again.
            speeds: lines_of(&text("speeds"))
                .iter()
                .filter_map(|line| {
                    let (speed, key) = line.split_once(' ')?;
                    Some((key.to_string(), speed.parse().ok()?))
                })
                .collect(),
            // "<when> <1 passed or 0 failed> <backup folder>", one per line; a line that does
            // not read is dropped, and that backup reads as never tested.
            drills: lines_of(&text("drills"))
                .iter()
                .filter_map(|line| {
                    let (when, rest) = line.split_once(' ')?;
                    let (passed, folder) = rest.split_once(' ')?;
                    let passed = match passed {
                        "1" => true,
                        "0" => false,
                        _ => return None,
                    };
                    Some((PathBuf::from(folder), (when.parse().ok()?, passed)))
                })
                .collect(),
            // "<last> <backup folder>", one per line; a line that does not read is dropped, and
            // that phone no longer backs itself up.
            auto: lines_of(&text("auto"))
                .iter()
                .filter_map(|line| {
                    let (last, folder) = line.split_once(' ')?;
                    Some((PathBuf::from(folder), last.parse().ok()?))
                })
                .collect(),
            // One JSON object a line: the backup folder and its choices. A line that does not
            // read is dropped, and that phone backs itself up with the choices on the page.
            auto_picks: lines_of(&text("auto_picks"))
                .iter()
                .filter_map(|line| {
                    let v: serde_json::Value = serde_json::from_str(line).ok()?;
                    let folder = v.get("folder")?.as_str()?;
                    Some((PathBuf::from(folder), pick_from_json(v.get("pick")?)?))
                })
                .collect(),
            // One JSON object a line: the name and its choices. A line that does not read is
            // dropped, and those saved choices are gone.
            saved_picks: lines_of(&text("saved_picks"))
                .iter()
                .filter_map(|line| {
                    let v: serde_json::Value = serde_json::from_str(line).ok()?;
                    let name = v.get("name")?.as_str()?;
                    Some((name.to_string(), pick_from_json(v.get("pick")?)?))
                })
                .collect(),
            cloud: CloudPrefs::from_kv(&get),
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
            ("old_texts", self.old_texts.to_string()),
            (
                "contrast",
                match self.contrast {
                    Some(true) => "on",
                    Some(false) => "off",
                    None => "system",
                }
                .into(),
            ),
            ("language", self.language.unwrap_or("system").to_string()),
            (
                "pick",
                [p.files, p.apps, p.data]
                    .iter()
                    .chain(&p.kinds)
                    .map(|&b| bit(b))
                    .collect(),
            ),
            ("personal", p.personal.iter().map(|&b| bit(b)).collect()),
            // Each folder ends its line, so {""} (top-level files only) saves as a blank line,
            // not as nothing, which would load back as all folders.
            ("folders", as_lines(&p.folders)),
            ("only", as_lines(&p.only)),
            ("skip", as_lines(&p.skip)),
            ("only_apps_on", bit(p.only_apps.is_some()).to_string()),
            ("blocked", bit(p.blocked).to_string()),
            (
                "conversations_on",
                bit(p.conversations.is_some()).to_string(),
            ),
            (
                "conversations",
                as_lines(&p.conversations.clone().unwrap_or_default()),
            ),
            (
                "only_apps",
                as_lines(&p.only_apps.clone().unwrap_or_default()),
            ),
            (
                "max_size",
                p.max_size.map(|m| m.to_string()).unwrap_or_default(),
            ),
            ("check_contents", bit(p.check_contents).to_string()),
            (
                "speeds",
                as_lines(
                    &self
                        .speeds
                        .iter()
                        .map(|(key, speed)| format!("{speed} {key}"))
                        .collect(),
                ),
            ),
            (
                "drills",
                as_lines(
                    &self
                        .drills
                        .iter()
                        .filter_map(|(folder, (when, passed))| {
                            let folder = folder.to_str()?;
                            Some(format!("{when} {} {folder}", bit(*passed)))
                        })
                        .collect(),
                ),
            ),
            (
                "auto",
                as_lines(
                    &self
                        .auto
                        .iter()
                        .filter_map(|(folder, last)| Some(format!("{last} {}", folder.to_str()?)))
                        .collect(),
                ),
            ),
            (
                "auto_picks",
                as_lines(
                    &self
                        .auto_picks
                        .iter()
                        .filter_map(|(folder, pick)| {
                            let line = serde_json::json!({
                                "folder": folder.to_str()?,
                                "pick": pick_json(pick),
                            });
                            Some(line.to_string())
                        })
                        .collect(),
                ),
            ),
            (
                "saved_picks",
                as_lines(
                    &self
                        .saved_picks
                        .iter()
                        .map(|(name, pick)| {
                            serde_json::json!({ "name": name, "pick": pick_json(pick) }).to_string()
                        })
                        .collect(),
                ),
            ),
            (
                "check_before_restore",
                bit(p.check_before_restore).to_string(),
            ),
            (
                "check_after_restore",
                bit(p.check_after_restore).to_string(),
            ),
            ("keep_helper", bit(p.keep_helper).to_string()),
        ];
        // A folder name that is not Unicode cannot be stored as text without changing it, so the
        // last one that could be stays.
        kv.extend(self.cloud.to_kv());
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
                folders: [String::new(), "DCIM".into(), "Two\nlines".into()].into(),
                kinds: [true, false, true, false, true],
                personal: [true, false, false, true],
                max_size: Some(4_000_000_000),
                only: [
                    "DCIM/a.jpg".into(),
                    "Download/new\r\nline.txt".into(),
                    r"odd\name\n.txt".into(),
                ]
                .into(),
                check_contents: true,
                check_before_restore: false,
                check_after_restore: false,
                keep_helper: true,
                skip: ["**/Screenshots/**".into(), "*.tmp".into()].into(),
                only_apps: Some(["com.whatsapp".into()].into()),
                blocked: true,
                conversations: Some(["7700900123".into(), "vm-hdfcbk".into()].into()),
                ..Pick::default()
            },
            pair_addr: "192.168.1.5:37145".into(),
            connect_addr: "phone.local:5555".into(),
            sound: true,
            sound_pick: sound::SOUNDS.len() - 1,
            keep: KEEP.len() - 1,
            grey: GREY_MAX,
            auto_zoom: false,
            contrast: Some(true),
            old_texts: 24,
            language: Some("es"),
            speeds: [
                ("usb Pixel 8".into(), 31_000_000),
                ("wifi Galaxy\nA14".into(), 4_500_000),
            ]
            .into(),
            drills: [(env::temp_dir().join("Pixel 8"), (1_765_000_000, true))].into(),
            auto: [
                (env::temp_dir().join("Pixel 8"), 1_765_000_000),
                (env::temp_dir().join("Galaxy A14"), 0),
            ]
            .into(),
            saved_picks: [(
                "Photos only".into(),
                Pick {
                    apps: false,
                    data: false,
                    kinds: [true, false, false, false, false],
                    ..Pick::default()
                },
            )]
            .into(),
            auto_picks: [(
                env::temp_dir().join("Pixel 8"),
                Pick {
                    apps: false,
                    folders: ["DCIM".into(), "".into()].into(),
                    kinds: [true, true, false, false, false],
                    max_size: Some(4_000_000_000),
                    personal: [true, false, true, false],
                    ..Pick::default()
                },
            )]
            .into(),
            cloud: CloudPrefs {
                accounts: vec![Account {
                    kind: phone_backup::cloud::Kind::OneDrive,
                    email: "anna@example.com".into(),
                    auto: false,
                    lock: true,
                }],
                ..CloudPrefs::default()
            },
        };
        let kv = saved.to_kv();
        let pairs: Vec<(&str, &str)> = kv.iter().map(|(k, v)| (*k, v.as_str())).collect();
        assert!(read(&pairs) == saved);
    }

    #[test]
    fn settings_from_before_each_kind_of_personal_data_was_picked_turn_all_four_on() {
        let p = read(&[("pick", "11111111")]);

        assert!(p.pick.data);
        assert_eq!(p.pick.personal, [true; 4]);
    }

    #[test]
    fn an_age_of_messages_the_list_does_not_offer_deletes_none() {
        for damaged in ["1", "-12", "12 ", "a year"] {
            assert_eq!(read(&[("old_texts", damaged)]).old_texts, 0, "{damaged}");
        }
        assert_eq!(read(&[("old_texts", "12")]).old_texts, 12);
    }

    #[test]
    fn a_speed_that_does_not_read_is_dropped_and_the_rest_kept() {
        let p = read(&[(
            "speeds",
            "31000000 usb Pixel 8\nfast wifi Pixel 8\n9000000\n",
        )]);
        let want: BTreeMap<String, u64> = [("usb Pixel 8".to_string(), 31_000_000)].into();
        assert_eq!(p.speeds, want);
    }

    #[test]
    fn a_folder_saved_before_line_breaks_were_escaped_reads_back_the_same() {
        let p = read(&[("folders", "DCIM\nmy\\stuff\n\n")]);
        let want: BTreeSet<String> = ["DCIM".into(), r"my\stuff".into(), String::new()].into();
        assert_eq!(p.pick.folders, want);
    }

    #[test]
    fn a_first_run_gets_the_defaults() {
        let p = read(&[]);
        assert!(p.first_run);
        assert_eq!(p.dest, env::temp_dir().join("default"));
        assert!(p.pick == Pick::default());
        assert!(p.auto_zoom);
        assert_eq!(p.contrast, None);
        assert_eq!(p.old_texts, 0);
        assert_eq!(p.language, None);
        assert_eq!((p.sound, p.sound_pick, p.keep, p.grey), (false, 0, 0, 0));
        assert!(p.speeds.is_empty());
        assert!(p.drills.is_empty());
        assert!(p.auto.is_empty(), "no phone backs itself up until chosen");
        assert!(p.auto_picks.is_empty());
    }

    #[test]
    fn choices_kept_for_a_phone_that_backs_itself_up_read_back_and_bad_ones_are_dropped() {
        let p = read(&[(
            "auto_picks",
            concat!(
                r#"{"folder":"/home/asha/Backups/Pixel 8","pick":{"files":true,"apps":false,"folders":["DCIM"],"kinds":[true,false,false,false,false]}}"#,
                "\n",
                r#"{"folder":"/home/asha/Backups/A14","pick":{"kinds":[true,true]}}"#,
                "\n",
                "not json\n",
            ),
        )]);

        let pixel = &p.auto_picks[&PathBuf::from("/home/asha/Backups/Pixel 8")];
        assert!(pixel.files && !pixel.apps);
        assert_eq!(pixel.folders, ["DCIM".to_string()].into());
        assert_eq!(pixel.kinds, [true, false, false, false, false]);
        assert_eq!(
            pixel.personal,
            Pick::default().personal,
            "not saved: the default"
        );
        assert_eq!(p.auto_picks.len(), 1, "two kinds of five is not a choice");
    }

    #[test]
    fn a_phone_chosen_to_back_itself_up_that_does_not_read_is_dropped() {
        let p = read(&[(
            "auto",
            "1765000000 D:\\Backups\\Pixel 8\n0 D:\\Backups\\A14\nsoon D:\\Old\n",
        )]);
        let want: BTreeMap<PathBuf, u64> = [
            (PathBuf::from(r"D:\Backups\Pixel 8"), 1_765_000_000),
            (PathBuf::from(r"D:\Backups\A14"), 0),
        ]
        .into();
        assert_eq!(p.auto, want);
    }

    #[test]
    fn a_test_restore_that_does_not_read_is_dropped_and_the_rest_kept() {
        let p = read(&[(
            "drills",
            "1765000000 1 D:\\Backups\\Pixel 8\nyesterday 1 D:\\Old\n5 maybe D:\\A14\n",
        )]);
        let want: BTreeMap<PathBuf, (u64, bool)> =
            [(PathBuf::from(r"D:\Backups\Pixel 8"), (1_765_000_000, true))].into();
        assert_eq!(p.drills, want);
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
