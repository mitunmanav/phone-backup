//! The settings kept between runs, in a file of their own beside the one eframe keeps the
//! window's size in.

use crate::*;
use std::collections::BTreeMap;
use std::io;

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
    /// How big everything is drawn, set by hand or by `auto_zoom`.
    pub(crate) zoom: f32,
    pub(crate) theme: egui::ThemePreference,
}

/// The theme as it is saved.
fn theme_word(theme: egui::ThemePreference) -> &'static str {
    match theme {
        egui::ThemePreference::System => "system",
        egui::ThemePreference::Light => "light",
        egui::ThemePreference::Dark => "dark",
    }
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
            // As far as egui itself zooms with Ctrl and plus or minus.
            zoom: text("zoom")
                .parse()
                .ok()
                .filter(|z| (0.2..=5.0).contains(z))
                .unwrap_or(1.0),
            theme: match text("theme").as_str() {
                "light" => egui::ThemePreference::Light,
                "dark" => egui::ThemePreference::Dark,
                _ => egui::ThemePreference::System,
            },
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
            ("zoom", self.zoom.to_string()),
            ("theme", theme_word(self.theme).into()),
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
            ("keep_helper", bit(p.keep_helper).to_string()),
        ];
        // A folder name that is not Unicode cannot be stored as text without changing it, so the
        // last one that could be stays.
        if let Some(dest) = self.dest.to_str() {
            kv.push(("dest", dest.to_string()));
        }
        kv
    }
}

/// The file the settings are kept in, in the folder eframe keeps the window's size in.
const FILE: &str = "settings.json";

/// The file eframe saves by itself. Up to 2.1.2 the settings were in it too, among all egui
/// remembers of each page; now it holds the window's size and place.
const OLD_FILE: &str = "app.ron";

/// Marks an [`OLD_FILE`] whose settings are in [`FILE`] now. What it still says of them is as old
/// as that move, so it is never read again: it could name an earlier backup folder.
const MOVED: &str = "settings_moved";

/// The key of the window's size and place in [`OLD_FILE`], which eframe reads itself.
const WINDOW: &str = "window";

/// The key egui's memory had in [`OLD_FILE`]: read once for the theme and the zoom.
const EGUI: &str = "egui";

/// How long after a look for changed settings the next one is, so a slider being dragged or a
/// name being typed is saved once. A new backup folder does not wait.
const LOOK_EVERY: Duration = Duration::from_secs(1);

/// How long after a save that failed the next try is.
const TRY_AGAIN: Duration = Duration::from_secs(30);

/// The settings by name, as they are saved.
type Values = BTreeMap<String, String>;

/// What was found of the settings at the start.
pub(crate) enum Loaded {
    Ready(Box<Prefs>, Keeper),
    /// They are there and cannot be read: the user is asked, and nothing is saved meanwhile.
    Lost(Lost),
}

/// A settings file that cannot be read.
pub(crate) struct Lost {
    /// The folder it is in.
    dir: PathBuf,
    pub(crate) file: PathBuf,
    /// Why it cannot be read, or be given another name.
    pub(crate) why: String,
}

/// Saves the settings when they changed, off the window's thread.
pub(crate) struct Keeper {
    /// None: nothing is saved, as in a test run or when the system names no folder for it.
    path: Option<PathBuf>,
    /// What the file holds; what the window started with while there is no file.
    held: Values,
    /// The file is there and holds `held`.
    on_disk: bool,
    /// The backup folder at the last look.
    dest: PathBuf,
    next_look: Option<Instant>,
    /// The save under way, and where its end is told.
    saving: Option<(Values, mpsc::Receiver<io::Result<()>>)>,
    /// Why the last save failed.
    pub(crate) problem: Option<String>,
    /// The settings of older versions in [`OLD_FILE`] that nothing reads any more.
    unread: Vec<String>,
}

/// One text as eframe's storage, whatever the key: eframe's own reader then takes it apart.
struct Text<'a>(&'a str);

impl eframe::Storage for Text<'_> {
    fn get_string(&self, _: &str) -> Option<String> {
        Some(self.0.to_string())
    }
    fn set_string(&mut self, _: &str, _: String) {}
    fn remove_string(&mut self, _: &str) {}
    fn flush(&mut self) {}
}

/// The settings in the text of an [`OLD_FILE`], with the theme and the zoom egui kept.
fn parse_old(text: &str) -> Result<Values, String> {
    let mut kv: Values = eframe::get_value(&Text(text), "").ok_or("it is damaged")?;
    let memory = kv
        .remove(EGUI)
        .and_then(|m| eframe::get_value::<egui::Memory>(&Text(&m), ""));
    if let Some(memory) = memory {
        let options = &memory.options;
        kv.insert("theme".into(), theme_word(options.theme_preference).into());
        kv.insert("zoom".into(), options.zoom_factor.to_string());
    }
    Ok(kv)
}

/// The settings kept in the folder `dir`, and what saves them there from now on; `save` is false
/// for a test run, which reads them and never saves. Settings an older version kept in eframe's
/// file are moved into their own file here, before anything else is saved.
pub(crate) fn load(dir: Option<PathBuf>, save: bool) -> Loaded {
    let Some(dir) = dir else {
        return first_start(None);
    };
    let path = dir.join(FILE);
    let kept = save.then(|| path.clone());
    let lost = |file: PathBuf, why: String| {
        Loaded::Lost(Lost {
            dir: dir.clone(),
            file,
            why,
        })
    };
    let old = dir.join(OLD_FILE);
    let in_old = disk::read_settings(&old, parse_old);
    let names: Vec<String> = match &in_old {
        disk::SettingsFile::Read(kv) => kv.keys().cloned().collect(),
        _ => Vec::new(),
    };
    let mut loaded = match disk::read_settings(&path, disk::parse_settings) {
        disk::SettingsFile::Read(kv) => ready(kept, kv, true),
        disk::SettingsFile::Unreadable(why) => lost(path, why),
        disk::SettingsFile::Missing => {
            // Settings of their own were here and could not be read: the old ones are older.
            let set_aside = dir.join(format!("{FILE}.unreadable")).exists();
            match in_old {
                disk::SettingsFile::Unreadable(why) => lost(old, why),
                disk::SettingsFile::Read(kv)
                    if kv.contains_key("dest") && !kv.contains_key(MOVED) && !set_aside =>
                {
                    let mut loaded = ready(kept, kv, false);
                    if let Loaded::Ready(prefs, keeper) = &mut loaded {
                        keeper.finish(prefs);
                    }
                    loaded
                }
                _ => first_start(kept),
            }
        }
    };
    if let Loaded::Ready(_, keeper) = &mut loaded {
        let read = |name: &str| keeper.held.contains_key(name) || [WINDOW, MOVED].contains(&name);
        keeper.unread = names.into_iter().filter(|name| !read(name)).collect();
    }
    loaded
}

fn first_start(path: Option<PathBuf>) -> Loaded {
    ready(path, BTreeMap::new(), false)
}

fn ready(path: Option<PathBuf>, kv: Values, on_disk: bool) -> Loaded {
    let prefs = Prefs::from_kv(|key| kv.get(key).cloned(), default_dest());
    let mut keeper = Keeper {
        path,
        // A backup folder that cannot be written as text keeps the last one that could.
        held: kv,
        on_disk,
        dest: prefs.dest.clone(),
        next_look: None,
        saving: None,
        problem: None,
        unread: Vec::new(),
    };
    keeper.held = keeper.to_save(&prefs);
    Loaded::Ready(Box::new(prefs), keeper)
}

impl Lost {
    /// Reads the settings again.
    pub(crate) fn try_again(&self) -> Loaded {
        load(Some(self.dir.clone()), true)
    }

    /// Starts as on a first day. The file that cannot be read gets another name first, so it is
    /// never saved over.
    pub(crate) fn start_new(&self) -> Result<Loaded, String> {
        disk::set_settings_aside(&self.file)
            .map_err(|e| format!("it cannot be given another name ({e})"))?;
        Ok(first_start(Some(self.dir.join(FILE))))
    }
}

impl Keeper {
    /// Saves nothing.
    pub(crate) fn none() -> Keeper {
        Keeper {
            path: None,
            held: BTreeMap::new(),
            on_disk: false,
            dest: PathBuf::new(),
            next_look: None,
            saving: None,
            problem: None,
            unread: Vec::new(),
        }
    }

    /// eframe's file no longer needs to hold what it held of egui, nor settings nothing reads,
    /// and says that its settings moved. Its other lines stay, so an older version still starts with them. Only once the
    /// settings are safe in their own file.
    pub(crate) fn leave_old_file(&self, storage: &mut dyn eframe::Storage) {
        if self.path.is_none() || !self.on_disk {
            return;
        }
        if storage.get_string("dest").is_some() && storage.get_string(MOVED).is_none() {
            storage.set_string(MOVED, "1".into());
        }
        for name in self.unread.iter().map(String::as_str).chain([EGUI]) {
            if storage.get_string(name).is_some() {
                storage.remove_string(name);
            }
        }
    }

    fn to_save(&self, prefs: &Prefs) -> Values {
        let mut kv: Values = prefs
            .to_kv()
            .into_iter()
            .map(|(key, value)| (key.to_string(), value))
            .collect();
        if let Some(dest) = self.held.get("dest")
            && !kv.contains_key("dest")
        {
            kv.insert("dest".into(), dest.clone());
        }
        kv
    }

    /// Takes in how a save ended.
    fn ended(&mut self, kv: Values, saved: io::Result<()>) {
        match saved {
            Ok(()) => {
                self.held = kv;
                self.on_disk = true;
                self.problem = None;
            }
            Err(e) => {
                self.problem = Some(e.to_string());
                self.next_look = Some(Instant::now() + TRY_AGAIN);
            }
        }
    }

    /// Starts a save when `prefs` changed since the last one, with `dest` the backup folder now.
    /// Returns when to look again, if there is something to wait for; `wake` is called when a
    /// save ends. While `intro` shows on a first start, only a backup folder the user chose is
    /// saved: the intro then shows again after a crash.
    pub(crate) fn look(
        &mut self,
        dest: &Path,
        intro: bool,
        prefs: impl FnOnce() -> Prefs,
        wake: impl FnOnce() + Send + 'static,
    ) -> Option<Duration> {
        let path = self.path.clone()?;
        if let Some((kv, end)) = self.saving.take() {
            match end.try_recv() {
                Ok(saved) => self.ended(kv, saved),
                Err(mpsc::TryRecvError::Empty) => {
                    self.saving = Some((kv, end));
                    return None;
                }
                Err(mpsc::TryRecvError::Disconnected) => self.ended(kv, Err(stopped())),
            }
        }
        if dest == self.dest {
            if intro && !self.on_disk {
                return None;
            }
            let left = self
                .next_look
                .map(|at| at.saturating_duration_since(Instant::now()));
            if let Some(left) = left.filter(|left| !left.is_zero()) {
                return Some(left);
            }
        }
        self.dest = dest.to_path_buf();
        self.next_look = Some(Instant::now() + LOOK_EVERY);
        let kv = self.to_save(&prefs());
        if kv == self.held && self.on_disk {
            return None;
        }
        let (tx, rx) = mpsc::channel();
        let saved = kv.clone();
        let started = thread::Builder::new().spawn(move || {
            let _ = tx.send(disk::write_settings(&path, &saved));
            wake();
        });
        match started {
            Ok(_) => self.saving = Some((kv, rx)),
            Err(e) => self.ended(kv, Err(e)),
        }
        None
    }

    /// Saves what is not saved yet and waits for it: the window closes.
    pub(crate) fn finish(&mut self, prefs: &Prefs) {
        let Some(path) = self.path.clone() else {
            return;
        };
        if let Some((kv, end)) = self.saving.take() {
            let saved = end.recv().unwrap_or_else(|_| Err(stopped()));
            self.ended(kv, saved);
        }
        let kv = self.to_save(prefs);
        if kv != self.held || !self.on_disk {
            let saved = disk::write_settings(&path, &kv);
            self.ended(kv, saved);
        }
    }
}

fn stopped() -> io::Error {
    io::Error::other("the save stopped")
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
                ..Pick::default()
            },
            pair_addr: "192.168.1.5:37145".into(),
            connect_addr: "phone.local:5555".into(),
            sound: true,
            sound_pick: sound::SOUNDS.len() - 1,
            keep: KEEP.len() - 1,
            grey: GREY_MAX,
            auto_zoom: false,
            zoom: 1.35,
            theme: egui::ThemePreference::Dark,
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

    /// eframe's file as version 2.1.2 left it, saved by eframe's own writer.
    fn old_file(dir: &Path, dest: &str) -> PathBuf {
        let mut memory = egui::Memory::default();
        memory.options.theme_preference = egui::ThemePreference::Light;
        memory.options.zoom_factor = 1.25;
        let mut kv = Kv::default();
        eframe::set_value(&mut kv, EGUI, &memory);
        for (key, value) in [
            ("window", "(size:1)"),
            ("dest", dest),
            ("sound", "1"),
            ("auto_zoom", "off"),
            ("folders", "DCIM\n\n"),
            ("clouds", "one"),
            ("cloud_pending", ""),
        ] {
            eframe::Storage::set_string(&mut kv, key, value.into());
        }
        let mut whole = Kv::default();
        eframe::set_value(&mut whole, "file", &kv.0);
        let path = dir.join(OLD_FILE);
        fs::write(&path, &whole.0["file"]).unwrap();
        path
    }

    #[derive(Default)]
    struct Kv(BTreeMap<String, String>);

    impl eframe::Storage for Kv {
        fn get_string(&self, key: &str) -> Option<String> {
            self.0.get(key).cloned()
        }
        fn set_string(&mut self, key: &str, value: String) {
            self.0.insert(key.into(), value);
        }
        fn remove_string(&mut self, key: &str) {
            self.0.remove(key);
        }
        fn flush(&mut self) {}
    }

    /// What eframe reads from its file at the start.
    fn old_storage(old: &Path) -> Kv {
        Kv(eframe::get_value(&Text(&fs::read_to_string(old).unwrap()), "").unwrap())
    }

    fn ready_in(dir: &Path) -> (Box<Prefs>, Keeper) {
        match load(Some(dir.to_path_buf()), true) {
            Loaded::Ready(prefs, keeper) => (prefs, keeper),
            Loaded::Lost(lost) => panic!("{}: {}", lost.file.display(), lost.why),
        }
    }

    fn lost_in(dir: &Path) -> Lost {
        match load(Some(dir.to_path_buf()), true) {
            Loaded::Lost(lost) => lost,
            Loaded::Ready(prefs, _) => panic!("started with {}", prefs.dest.display()),
        }
    }

    /// A full path, as this system writes one.
    fn folder(name: &str) -> String {
        env::temp_dir().join(name).to_str().unwrap().to_string()
    }

    /// Looks, and waits for the save it started, if any. True when it started one.
    fn look(keeper: &mut Keeper, prefs: &Prefs) -> bool {
        let (tx, rx) = mpsc::channel();
        keeper.look(
            &prefs.dest,
            false,
            || prefs.clone(),
            move || tx.send(()).unwrap(),
        );
        let started = keeper.saving.is_some();
        if started {
            rx.recv().unwrap();
        }
        started
    }

    #[test]
    fn the_settings_of_an_older_version_are_carried_over_once() {
        let dir = tempfile::tempdir().unwrap();
        let old = old_file(dir.path(), &folder("Old backups"));
        let before = fs::read(&old).unwrap();

        let (prefs, keeper) = ready_in(dir.path());

        assert_eq!(prefs.dest, Path::new(&folder("Old backups")));
        assert!(prefs.sound && !prefs.first_run && !prefs.auto_zoom);
        assert_eq!(prefs.pick.folders, ["DCIM".into(), String::new()].into());
        assert_eq!(prefs.theme, egui::ThemePreference::Light);
        assert_eq!(prefs.zoom, 1.25);
        // Safe in their own file before the window is made; the old file is as it was.
        assert!(keeper.on_disk);
        assert!(dir.path().join(FILE).is_file());
        assert_eq!(fs::read(&old).unwrap(), before);
        // From now on the old file is not asked.
        old_file(dir.path(), &folder("Another folder"));
        assert!(ready_in(dir.path()).0 == prefs);
    }

    #[test]
    fn an_old_file_whose_settings_moved_never_gives_its_backup_folder_again() {
        let dir = tempfile::tempdir().unwrap();
        let old = old_file(dir.path(), &folder("Old backups"));
        let (_, keeper) = ready_in(dir.path());
        // What eframe saves after that.
        let mut storage = old_storage(&old);
        keeper.leave_old_file(&mut storage);
        let mut whole = Kv::default();
        eframe::set_value(&mut whole, "file", &storage.0);
        fs::write(&old, &whole.0["file"]).unwrap();

        assert!(!storage.0.contains_key(EGUI));
        assert_eq!(storage.0["window"], "(size:1)");
        // The settings' own file is deleted by hand: a first start, which asks for the folder.
        fs::remove_file(dir.path().join(FILE)).unwrap();
        let (prefs, _) = ready_in(dir.path());
        assert!(prefs.first_run);
        assert_eq!(prefs.dest, default_dest());
    }

    #[test]
    fn settings_of_older_versions_that_nothing_reads_are_saved_nowhere() {
        // Moved now, or in an earlier run that ended before eframe saved its file.
        for moved_before in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let old = old_file(dir.path(), &folder("Old backups"));
            if moved_before {
                ready_in(dir.path());
            }

            let (prefs, keeper) = ready_in(dir.path());
            let mut storage = old_storage(&old);
            assert!(storage.0.contains_key("clouds"));
            keeper.leave_old_file(&mut storage);

            assert_eq!(prefs.dest, Path::new(&folder("Old backups")));
            let disk::SettingsFile::Read(own) =
                disk::read_settings(&dir.path().join(FILE), disk::parse_settings)
            else {
                panic!("not saved")
            };
            for kept in [&own, &storage.0] {
                assert!(!kept.keys().any(|k| k.starts_with("cloud")), "{kept:?}");
                assert_eq!(kept["dest"], folder("Old backups"));
            }
            assert_eq!(storage.0["window"], "(size:1)");
        }
    }

    #[test]
    fn settings_that_cannot_be_read_are_neither_replaced_nor_saved_over() {
        for name in [FILE, OLD_FILE] {
            let dir = tempfile::tempdir().unwrap();
            // An older file with another backup folder must not be taken in its place.
            old_file(dir.path(), &folder("Old backups"));
            let file = dir.path().join(name);
            fs::write(&file, "{\"dest\": \"E:").unwrap();

            let lost = lost_in(dir.path());

            assert_eq!(lost.file, file);
            assert_eq!(fs::read(&file).unwrap(), b"{\"dest\": \"E:");
            // Read again once it is whole.
            assert!(matches!(lost.try_again(), Loaded::Lost(_)));

            let Ok(Loaded::Ready(prefs, mut keeper)) = lost.start_new() else {
                panic!("{name}: no new start");
            };
            assert!(prefs.first_run, "{name}: the intro asks for the folder");
            keeper.finish(&prefs);
            let kept = file.with_file_name(format!("{name}.unreadable"));
            assert_eq!(fs::read(kept).unwrap(), b"{\"dest\": \"E:");
            assert!(ready_in(dir.path()).0.dest == default_dest());
        }
    }

    #[test]
    fn a_new_backup_folder_is_saved_at_once_and_unchanged_settings_never() {
        let dir = tempfile::tempdir().unwrap();
        let (mut prefs, mut keeper) = ready_in(dir.path());
        keeper.finish(&prefs);
        let file = dir.path().join(FILE);
        let on_disk = |key: &str| {
            let disk::SettingsFile::Read(kv) = disk::read_settings(&file, disk::parse_settings)
            else {
                panic!("not whole")
            };
            kv[key].clone()
        };

        assert!(!look(&mut keeper, &prefs), "nothing changed");
        // Within a second of the last look: another setting waits, a backup folder does not.
        prefs.sound = true;
        assert!(!look(&mut keeper, &prefs));
        assert_eq!(on_disk("sound"), "0");
        prefs.dest = env::temp_dir().join("Chosen now");
        assert!(look(&mut keeper, &prefs));
        assert_eq!(on_disk("dest"), folder("Chosen now"));
        assert_eq!(on_disk("sound"), "1");

        keeper.next_look = None;
        assert!(!look(&mut keeper, &prefs), "saved already");
        prefs.keep = 1;
        keeper.next_look = None;
        assert!(look(&mut keeper, &prefs));
        assert_eq!(on_disk("keep"), "1");
    }

    #[test]
    fn a_first_start_saves_only_a_chosen_folder_until_the_intro_ends() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FILE);
        let (mut prefs, mut keeper) = ready_in(dir.path());
        prefs.zoom = 1.2;

        let mut intro = |prefs: &Prefs| {
            keeper.look(&prefs.dest, true, || prefs.clone(), || {});
            keeper.saving.is_some()
        };
        assert!(!intro(&prefs));
        prefs.dest = env::temp_dir().join("Chosen now");
        assert!(intro(&prefs));
        keeper.finish(&prefs);
        assert!(file.is_file());
    }

    #[test]
    fn a_save_that_fails_is_told_and_tried_again() {
        let dir = tempfile::tempdir().unwrap();
        let (prefs, mut keeper) = ready_in(dir.path());
        let file = dir.path().join(FILE);
        fs::create_dir(&file).unwrap();
        fs::write(file.join("in the way"), "").unwrap();

        assert!(look(&mut keeper, &prefs));
        assert!(!look(&mut keeper, &prefs), "not at once");
        assert!(keeper.problem.is_some() && !keeper.on_disk);

        fs::remove_dir_all(&file).unwrap();
        keeper.next_look = None;
        assert!(look(&mut keeper, &prefs));
        assert!(!look(&mut keeper, &prefs));
        assert!(keeper.problem.is_none() && keeper.on_disk);
    }

    #[test]
    fn a_test_run_reads_the_settings_and_never_saves_them() {
        let dir = tempfile::tempdir().unwrap();
        let old = old_file(dir.path(), &folder("Old backups"));
        let before = fs::read(&old).unwrap();

        let Loaded::Ready(mut prefs, mut keeper) = load(Some(dir.path().to_path_buf()), false)
        else {
            panic!("not read")
        };
        prefs.dest = env::temp_dir().join("Test data");
        assert!(!look(&mut keeper, &prefs));
        keeper.finish(&prefs);

        assert_eq!(fs::read(&old).unwrap(), before);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn a_zoom_that_cannot_be_shown_is_reset() {
        for (saved, zoom) in [("1.5", 1.5), ("0", 1.0), ("NaN", 1.0), ("900", 1.0)] {
            assert_eq!(read(&[("zoom", saved)]).zoom, zoom, "{saved}");
        }
    }
}
