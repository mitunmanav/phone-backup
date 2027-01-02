use super::progress::{
    done_note, file_outcome, finished_with, has_gaps, running_words, settled_outcome,
    sizes_reading, tile_progress,
};
use crate::*;
use egui::{Pos2, pos2};
use std::sync::Weak;

const ICON_FOLDER: &str = "\u{E8B7}";
/// Glyph, name and a note, for `KINDS` in order, then Apps, then each kind of personal data in
/// the order of [`PERSONAL_TILES`].
const TILES: [(&str, &str, &str); 10] = [
    ("\u{E91B}", KINDS[0], "All pictures"),
    ("\u{E714}", KINDS[1], "Clips"),
    ("\u{E8D6}", KINDS[2], "Music, voice"),
    ("\u{E8A5}", KINDS[3], "PDFs, Office"),
    ("\u{E8B7}", KINDS[4], "Everything else"),
    ("\u{E71D}", "Apps", "Without logins"),
    ("\u{E77B}", "Contacts", "Phone book"),
    ("\u{E717}", "Call history", "Calls in and out"),
    ("\u{E8BD}", "Messages", "Texts, pictures"),
    ("\u{E787}", "Calendar", "Events"),
];

/// Where the personal data tiles start in [`TILES`].
const FIRST_PERSONAL: usize = 6;

/// Which of `restore::PERSONAL` (Contacts, Call history, Calendar, Messages) each personal data
/// tile stands for, in the order of the tiles.
const PERSONAL_TILES: [usize; 4] = [0, 1, 3, 2];

/// The most tiles in a row: the five types of file, then apps and the four kinds of personal
/// data below them.
const TILES_ACROSS: usize = 5;

/// How the running or last backup stands; `Done` holds how many things went wrong.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Phase {
    Idle,
    Running,
    Done(usize),
    Stopped,
}

/// One job's cable: what it joins and how that job stands.
pub(crate) struct Cord<'a> {
    pub(crate) id: &'a str,
    pub(crate) a: Pos2,
    pub(crate) b: Pos2,
    /// Where the phone's end hangs with no phone.
    pub(crate) loose: Pos2,
    pub(crate) sag: f32,
    pub(crate) phase: Phase,
    pub(crate) connected: bool,
    /// The phone is at `b`, for a copy onto a phone.
    pub(crate) phone_at_b: bool,
    /// Stands upright as a coiled cord that can be pulled around inside this box.
    pub(crate) coil: Option<Rect>,
}

/// The card in the middle of the page while the helper installs. Most phones install it without a
/// word; some ask first, and wait for a tap.
const INSTALL_CARD: (&str, &str) = (
    "Installing the helper app",
    "Most phones show nothing. If yours asks, tap Install. Android may call the helper harmful, because it is not from the Play Store and reads contacts, calls, messages and the calendar: tap More details, then Install anyway. It is removed again at the end, unless Settings keeps it between backups.",
);

/// Under the backup button while two phones are in File transfer mode.
const TWO_PHONES: &str =
    "Two phones are in File transfer mode. Unplug one, or turn on USB debugging on it.";

/// Under "Ready to back up" while contacts and messages are picked.
const HELPER_NOTE: &str = "To save personal data, a helper app goes on the phone and is removed after. Android may warn about it, as it is not from the Play Store.";

/// Takes HELPER_NOTE's place while Settings keeps the helper on the phone.
const HELPER_KEPT_NOTE: &str = "To save personal data, the phone needs a helper app. It stays there between backups, as you chose in Settings. Android may warn about it when it is installed, as it is not from the Play Store.";

/// Above the tiles when the drive the backups go to says it is failing.
const DRIVE_FAILING: &str = "The drive your backups go to says it may fail soon. Choose a folder on another drive in Settings, and copy your older backups there too.";

/// Under the steps while no phone shows up. Phones with Android 16's Advanced Protection, and
/// many others, take no new USB connection while they are locked.
const NOTHING_SHOWS: &str = "Plugged in and still nothing? Newer phones block USB while they are locked: unlock it, unplug it and plug it in again. Some cables only charge: try another one.";

/// Under a Samsung phone that is in File transfer mode alone: its Auto Blocker stops USB
/// debugging without a word on the computer.
const AUTO_BLOCKER: &str = "Is USB debugging on already, or greyed out? Samsung's Auto Blocker stops it: turn it off in Settings, Security and privacy, and on again after the backup.";

/// True for the name a Samsung phone in File transfer mode gives itself.
fn is_samsung(name: &str) -> bool {
    let name = name.to_lowercase();
    ["samsung", "galaxy", "sm-"]
        .iter()
        .any(|own| name.starts_with(own))
}

/// The bottom bar with nothing picked, and with nothing to copy.
const NOTHING_PICKED: &str = "Tick at least one tile above.";
const NOTHING_TO_COPY: &str =
    "The folders picked hold no files of the types picked. Choose other folders or tiles.";

/// The window that picks folders, single files, a size limit and checking, and its button.
const CHOOSE_TITLE: &str = "Choose folders and files";
const CHOOSE_BUTTON: &str = "Choose folders and files…";
/// The same where that does not fit beside the heading.
const CHOOSE_SHORT: &str = "Choose files…";

/// Under the tiles while "Check file contents" is on, as it makes a backup slower.
const CHECKING_EVERY_FILE: &str = "Checking every file: slower.";

/// In the choose window when no folder is ticked.
const NO_FOLDERS: &str = "No folder is ticked, so no photos, videos or other files are backed up. Tick a folder, or All folders, to back them up.";

/// How many files that could not be copied are named on screen when the report was not saved.
const SHOWN_ERRORS: usize = 20;

/// How long after a reading of the phone's sizes that was cut short or failed it is read again.
const MEASURE_AGAIN: Duration = Duration::from_secs(30);
/// How often the room left on the backup folder's drive is read again.
const FREE_AGAIN: Duration = Duration::from_secs(30);

/// The backup folder's drive last asked about: what it said (None while the drive was absent
/// or had not answered yet), when it was asked or last answered, whether a question is still
/// under way, and whether it must be asked again as a backup starts.
pub(crate) struct DriveFailing {
    pub(crate) dest: PathBuf,
    pub(crate) answer: Option<bool>,
    pub(crate) at: Instant,
    pub(crate) asking: bool,
    pub(crate) again: bool,
}

/// Whether `dest`'s drive says it may fail: None while the drive is not there, else what it
/// says. Presence is asked before and after, so a drive unplugged between the two questions is
/// not believed to be fine.
fn drive_says(dest: &Path) -> Option<bool> {
    disk::free_on(dest)?;
    if disk::drive_failing(dest) {
        return Some(true);
    }
    disk::free_on(dest).map(|_| false)
}

/// The picked files on the phone that its backup folder does not hold, and what they were worked
/// out from: with 200,000 files that takes a tenth of a second, far too long to do again each time
/// the window is drawn.
pub(crate) struct Fresh {
    /// The phone's files and the backup folder's (None before the first backup there). Only
    /// pointed at, not kept in memory; the place of a list that is gone is not given to another
    /// meanwhile.
    on_phone: Weak<Vec<(String, u64)>>,
    held: Option<Weak<estimate::Held>>,
    pick: Pick,
    new: estimate::New,
}

impl Fresh {
    fn of(
        on_phone: &Arc<Vec<(String, u64)>>,
        held: Option<&Arc<estimate::Held>>,
        pick: &Pick,
    ) -> Fresh {
        let none = estimate::Held::new();
        Fresh {
            on_phone: Arc::downgrade(on_phone),
            held: held.map(Arc::downgrade),
            pick: pick.clone(),
            new: estimate::new_since(on_phone, held.map_or(&none, |h| h), pick),
        }
    }

    /// True when this was worked out from these very lists and choices.
    fn is_of(
        &self,
        on_phone: &Arc<Vec<(String, u64)>>,
        held: Option<&Arc<estimate::Held>>,
        pick: &Pick,
    ) -> bool {
        let same_held = match (&self.held, held) {
            (None, None) => true,
            (Some(known), Some(held)) => std::ptr::eq(known.as_ptr(), Arc::as_ptr(held)),
            _ => false,
        };
        std::ptr::eq(self.on_phone.as_ptr(), Arc::as_ptr(on_phone))
            && same_held
            && self.pick == *pick
    }
}

/// A phone is plugged in, but the page cannot use it.
const NOT_READY: &str = "Your phone is not ready yet";

/// The switch that lets the connected phone back itself up when plugged in.
const AUTO_SWITCH: &str = "Back up this phone by itself when it is plugged in";

/// Under the switch: when it works.
const AUTO_WHEN: &str = "Only while Phone Backup is open, once a day.";

/// Added to it for a backup with a password.
const AUTO_PASSWORD: &str =
    "This backup has a password: type it once each time you open the app, or the backup waits.";

/// What else the switch does, on hover.
const AUTO_HOW: &str = "It goes into the same backup folder, with the same choices as the last backup made here. It waits when another job is running, the phone's battery is low and not charging, or the backup drive has no room.";

/// What "Check file contents" costs: over File transfer every file comes from the phone again.
fn check_contents_note(file_transfer: bool) -> &'static str {
    if file_transfer {
        "Also copies a file that changed without a new size or date. Slower: every file is downloaded again."
    } else {
        "Also copies a file that changed without a new size or date. Slower: every file is read again."
    }
}

/// The button beside the lock warning: opens the phone's display settings.
const OPEN_DISPLAY_SETTINGS: &str = "Open display settings on the phone";

/// What the page says after the phone opened its display settings.
const SETTINGS_OPEN: &str = "Settings are open on the phone. Set the screen timeout to its longest, then go back: Phone Backup's notice keeps the phone awake only while it shows.";

/// What the page says when the phone did not open its display settings.
const SETTINGS_NOT_OPEN: &str = "Phone Backup could not open the display settings. On the phone, open Settings, Display, Screen timeout and set it to its longest.";

/// The phone that may lock during a backup: the first phone that holds for, with its adb serial
/// (None in File transfer mode) and its warning, named when more than one phone is connected.
fn may_lock(phones: &[Phone], mtp_only: bool) -> Option<job::Warning> {
    if mtp_only {
        return Some(job::Warning {
            serial: None,
            words: Some(phone::MAY_LOCK.into()),
        });
    }
    let models: Vec<&str> = phones
        .iter()
        .filter_map(|p| match p {
            Phone::Adb { model, .. } => Some(model.as_str()),
            _ => None,
        })
        .collect();
    let (serial, model) = phones.iter().find_map(|p| match p {
        Phone::Adb {
            serial,
            model,
            charging: Some(false),
            ..
        } => Some((serial, model)),
        _ => None,
    })?;
    Some(job::Warning {
        serial: Some(serial.clone()),
        words: Some(crate::jobs::named_warning(
            phone::MAY_LOCK,
            serial,
            model,
            &models,
        )),
    })
}

/// The line under the tiles: which folders the photos and files come from, and the size limit,
/// in plain words. The types are on the tiles themselves. Empty with no files picked.
fn folders_line(pick: &Pick) -> String {
    match pick.only.len() {
        0 => {}
        1 => return "Only 1 picked file.".into(),
        n => return format!("Only {n} picked files."),
    }
    if !pick.files || !pick.kinds.contains(&true) {
        return String::new();
    }
    let folders = if pick.folders.is_empty() {
        "All folders".to_string()
    } else {
        let mut names: Vec<String> = pick
            .folders
            .iter()
            .filter(|f| !f.is_empty())
            .cloned()
            .collect();
        if pick.folders.contains("") {
            names.push("files not in any folder".into());
        }
        format!("Only {}", words::and_list(&names))
    };
    match pick.max_size {
        Some(most) => format!("{folders}, skipping files over {}", size(most)),
        None => folders,
    }
}

/// What a backup takes, for the bottom bar: the size of its files and apps when known (`bytes`),
/// then the kinds of personal data picked, `kinds`. None when there is nothing to say.
fn what_goes(bytes: Option<String>, kinds: &[String]) -> Option<String> {
    let parts: Vec<String> = bytes.into_iter().chain(kinds.iter().cloned()).collect();
    let said = words::and_list(&parts);
    let mut letters = said.chars();
    let first = letters.next()?;
    Some(first.to_uppercase().chain(letters).collect())
}

/// What a backup of personal data alone saved, such as "Contacts saved", or "Nothing saved" when
/// every picked kind was refused. None when files or apps were also asked for.
fn personal_saved_note(done: &[Summary]) -> Option<String> {
    if done.is_empty()
        || !done
            .iter()
            .all(|s| !s.pick.files && !s.pick.apps && s.pick.saves_personal())
    {
        return None;
    }
    let mut saved: Vec<String> = Vec::new();
    for (what, kept) in done.iter().flat_map(|s| &s.data) {
        let label = what.to_lowercase();
        if matches!(kept, Kept::Saved | Kept::Partly) && !saved.contains(&label) {
            saved.push(label);
        }
    }
    if saved.is_empty() {
        return Some("Nothing saved".into());
    }
    let list = words::and_list(&saved);
    let mut letters = list.chars();
    let first = letters.next()?;
    let list: String = first.to_uppercase().chain(letters).collect();
    Some(format!("{list} saved"))
}

/// Where a backup keeps its contacts, written with this system's folder sign, and what the file
/// holds of their photos.
fn contacts_note() -> String {
    let file = Path::new("data").join("contacts.vcf");
    format!(
        "Contacts are in {}, which Google Contacts or any phone can import. {}",
        file.display(),
        phone_backup::backup::CONTACT_PHOTOS
    )
}

/// Ticks or unticks "All folders": ticking picks all, unticking means no folders.
fn set_all_folders(pick: &mut Pick, on: bool) {
    pick.files = on;
    pick.folders.clear();
}

/// Ticks or unticks the listed folder row `name`. `listed` is what the phone listed; with
/// `holes` a row never leaves or becomes "All folders", whose list could be missing folders.
/// Unticking the last one leaves files out altogether, as no folder ticked means no files.
fn click_folder(pick: &mut Pick, name: &str, on: bool, listed: &[String], holes: bool) {
    let all = pick.files && pick.folders.is_empty();
    if all {
        if on || holes {
            return;
        }
        let mut folders: BTreeSet<String> = listed.iter().cloned().collect();
        folders.remove(name);
        if folders.is_empty() {
            pick.files = false;
            pick.folders.clear();
        } else {
            pick.files = true;
            pick.folders = folders;
        }
        return;
    }
    if on {
        if !pick.files {
            pick.files = true;
            pick.folders.clear();
        }
        pick.folders.insert(name.to_string());
        if !holes && !listed.is_empty() && listed.iter().all(|n| pick.folders.contains(n)) {
            pick.folders.clear();
        }
    } else {
        pick.folders.remove(name);
        if pick.folders.is_empty() {
            pick.files = false;
        }
    }
}

/// Switches one kind of personal data, `p` of `restore::PERSONAL`. With personal data off
/// altogether, turning one on means only that one.
fn toggle_personal(pick: &mut Pick, p: usize) {
    if !pick.saves_personal() {
        pick.personal = [false; 4];
    }
    pick.personal[p] = !pick.personal[p];
    pick.data = pick.personal.contains(&true);
}

/// Switches one type of file. With files off altogether, turning one on means only that one.
fn toggle_kind(pick: &mut Pick, k: usize) {
    // A kind chosen takes the place of single files picked, as none was ticked beside them.
    if !pick.files || !pick.only.is_empty() {
        pick.only = Arc::default();
        pick.files = true;
        pick.kinds = [false; 5];
    }
    pick.kinds[k] = !pick.kinds[k];
}

/// The state of the folder list in the choose window.
#[derive(Debug, PartialEq, Eq)]
enum FolderState {
    Reading,
    Whole,
    Empty,
    Failed(String),
    Partial,
    NoPhone,
}

/// What a click on "Try again" decides to read.
#[derive(Debug, PartialEq, Eq)]
enum RetryPlan {
    Nothing,
    AdbFolders(String),
    AdbFoldersAndSizes(String),
    MtpFolders(String, Option<String>),
}

/// What the choose window shows for the folder list: its state, the folders with their sizes
/// when known, whether the list may miss folders, and why the sizes failed.
struct FolderView {
    state: FolderState,
    folders: BTreeMap<String, Option<u64>>,
    holes: bool,
    sizes_reading: bool,
    sizes_error: Option<String>,
}

impl App {
    /// A few seconds in, so the first batch does not give a wild guess.
    pub(crate) fn time_left_now(&self) -> Option<String> {
        if self.paused_at.is_some() {
            return Some("Paused".into());
        }
        // No clock yet, or a check of file contents before the copy: no time left to guess.
        if !self.timed {
            return None;
        }
        // None while a step that counts nothing runs (the helper, checksums): it can take minutes.
        self.fraction?;
        self.pace.left(Instant::now())
    }

    /// How the running or last backup stands.
    fn phase(&self) -> Phase {
        match &self.result {
            _ if self.busy.load(Ordering::Relaxed) => Phase::Running,
            None => Phase::Idle,
            // A phone that could not be backed up beside one that was is a problem too.
            Some(Ok(done)) => Phase::Done(problems(done) + self.phones_failed.len()),
            Some(Err(_)) => Phase::Stopped,
        }
    }

    /// Draws a cable; the copy travels a to b. Returns how plugged in and how sealed it looks.
    pub(crate) fn cable(&self, ui: &egui::Ui, t: &Tokens, cord: Cord) -> (f32, f32) {
        let Cord {
            id,
            a,
            b,
            loose,
            sag,
            phase,
            connected,
            phone_at_b,
            coil,
        } = cord;
        let vertical = coil.is_some();
        let ctx = ui.ctx().clone();
        let key = |word: &str| egui::Id::unique((word, id));
        // The coil can be pulled over the tiles, so it paints above them.
        // Kept in its frame, and out of what the page scrolls under.
        let inside = coil.map_or(Rect::EVERYTHING, |frame| frame.intersect(ui.clip_rect()));
        let layer = egui::LayerId::new(egui::Order::Middle, key("layer"));
        let above = ctx.layer_painter(layer).with_clip_rect(inside);
        let p = if vertical { &above } else { ui.painter() };
        let secs = |s: f32| if self.motion { s } else { 0.0 };
        let running = phase == Phase::Running;
        let connected = (connected || running) as u8 as f32;
        let plug = if self.motion {
            spring(&ctx, key("plug"), connected, 0.45)
        } else {
            connected
        };
        let axis = if vertical {
            vec2(0.0, 1.0)
        } else {
            vec2(1.0, 0.0)
        };
        let side = vec2(axis.y, axis.x) * sag;
        let (p0, p3) = if phone_at_b {
            (a, loose + (b - loose) * plug)
        } else {
            (loose + (a - loose) * plug, b)
        };
        let span = (p3 - p0).dot(axis);
        let slack = 0.35 + 0.65 * plug;
        let c1 = p0 + axis * span * 0.33 + side * if phone_at_b { 1.0 } else { slack };
        let c2 = p3 - axis * span * 0.33 + side * if phone_at_b { slack } else { 1.0 };
        let measure = |pts: &[Pos2]| {
            let mut len = vec![0.0f32];
            for w in pts.windows(2) {
                len.push(len[len.len() - 1] + w[0].distance(w[1]));
            }
            len
        };
        let walk = |pts: &[Pos2], len: &[f32], d: f32| {
            let i = len.partition_point(|l| *l < d).clamp(1, pts.len() - 1);
            let s = (d - len[i - 1]) / (len[i] - len[i - 1]).max(1e-3);
            pts[i - 1] + (pts[i] - pts[i - 1]) * s.clamp(0.0, 1.0)
        };
        let mut pts = egui::epaint::CubicBezierShape::from_points_stroke(
            [p0, c1, c2, p3],
            false,
            Color32::TRANSPARENT,
            Stroke::NONE,
        )
        .flatten(Some(0.15));
        let mut len = measure(&pts);
        // How far the copy has really gone.
        let (target, known) = match phase {
            Phase::Running => (self.fraction.unwrap_or(0.0), self.fraction.is_some()),
            // Stopped past its files, a restore got as far as the parts it finished.
            Phase::Stopped => (
                self.stopped_at.unwrap_or_else(|| {
                    self.back.len() as f32 / self.asked_back.len().max(1) as f32
                }),
                false,
            ),
            Phase::Done(_) => (1.0, false),
            Phase::Idle => (0.0, false),
        };
        let fill = ctx.animate_value_with_time(key("fill"), target, secs(0.35));
        // Along a coil, where its straightened part ends: the lit part ends there too.
        let mut unrolled = None;
        // A coiled phone cord you can pull: drag it anywhere, let go and it springs back.
        if let Some(bounds) = coil {
            let rope_id = key("coil");
            let was: Option<Vec<Pos2>> = ctx
                .data(|d| d.get_temp::<(Vec<Pos2>, Vec<Pos2>)>(rope_id))
                .map(|r| r.0);
            let mut zone = Rect::from_two_pos(p0, p3).expand2(vec2(30.0, 0.0));
            if let Some(w) = &was {
                zone = zone.union(Rect::from_points(w).expand(14.0));
            }
            let mut grab = None;
            if self.motion {
                let r = ui.interact(zone, rope_id.with("drag"), egui::Sense::drag());
                let near = |q: Pos2| {
                    was.as_ref()
                        .and_then(|w| {
                            w.iter()
                                .enumerate()
                                .map(|(i, c)| (i, c.distance(q)))
                                .min_by(|a, b| a.1.total_cmp(&b.1))
                        })
                        .filter(|m| m.1 < 18.0)
                };
                let held_id = rope_id.with("held");
                if r.drag_started()
                    && let Some(m) = r.interact_pointer_pos().and_then(near)
                {
                    ctx.data_mut(|d| d.insert_temp(held_id, m.0));
                }
                if !r.dragged() {
                    ctx.data_mut(|d| d.remove::<usize>(held_id));
                }
                let held = ctx.data(|d| d.get_temp::<usize>(held_id));
                if let (Some(i), Some(q)) = (held, r.interact_pointer_pos()) {
                    grab = Some((i, bounds.shrink(10.0).clamp(q)));
                    ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
                } else if r.hover_pos().and_then(near).is_some() {
                    ctx.set_cursor_icon(egui::CursorIcon::Grab);
                }
            }
            let line = if self.motion {
                rope(&ctx, rope_id, 28, p0, p3, 1.01, vec2(0.03, 0.0), grab)
            } else {
                pts.clone()
            };
            let line_len = measure(&line);
            let reach = line_len[line_len.len() - 1];
            // A fixed number of turns: pulling spreads the coils and thins them.
            let rest = p0.distance(p3).max(1.0);
            let turns = rest * 0.3;
            let thin = (rest / reach.max(1.0)).clamp(0.35, 1.0);
            let dots = ((reach / 1.2) as usize).max(2);
            // The copy unrolls the cord as it goes: the copied part hangs straight, the rest stays
            // coiled. Still, as Windows asks, it stays coiled throughout.
            let open = if self.motion { reach * fill } else { 0.0 };
            pts = (0..=dots)
                .map(|i| {
                    let d = reach * i as f32 / dots as f32;
                    let turn = d / reach.max(1.0) * turns;
                    let fade = (d.min(reach - d) / 20.0).min(1.0);
                    let coiled = ((d - open) / 24.0).clamp(0.0, 1.0);
                    walk(&line, &line_len, d)
                        + vec2(turn.sin() * 7.0, turn.cos() * 3.5) * fade * thin * coiled
                })
                .collect();
            len = measure(&pts);
            if self.motion {
                let i = (open / reach.max(1.0) * dots as f32).round() as usize;
                unrolled = Some(len[i.min(dots)]);
            }
        }
        let total = len[len.len() - 1];
        let at = |d: f32| walk(&pts, &len, d);
        let wire = if vertical { 2.0 } else { 3.0 };
        p.add(egui::Shape::line(pts.clone(), Stroke::new(wire, t.border)));

        // The copied part, lit as far as the copy has really gone.
        let reach = unrolled.unwrap_or(total * fill);
        let done = matches!(phase, Phase::Done(_));
        let sweep = ctx.animate_bool_with_time(key("sweep"), done, secs(0.9));
        let along = move |q: Pos2| if vertical { q.y } else { q.x };
        if fill > 0.001 {
            let sweep_x = if done && self.motion && sweep < 1.0 {
                along(p0) - 80.0 + (span + 160.0) * sweep
            } else {
                f32::MIN
            };
            let (accent, glint) = (t.accent, t.glint);
            let width = if vertical { 3.0 } else { 4.0 };
            let lit = egui::epaint::PathStroke::new_uv(width, move |_, pos| {
                let d = along(pos) - sweep_x + 40.0;
                let w = if (0.0..80.0).contains(&d) {
                    (std::f32::consts::PI * d / 80.0).sin().powi(2)
                } else {
                    0.0
                };
                mix(accent, glint, w)
            });
            let step = if vertical { 1.2 } else { 3.0 };
            let steps = ((reach / step) as usize).max(2);
            let dense: Vec<Pos2> = (0..=steps)
                .map(|i| at(reach * i as f32 / steps as f32))
                .collect();
            p.add(egui::Shape::line(dense, lit));
        }
        if running && self.motion {
            // Files riding the cable; across all of it while the amount is not known yet.
            let reach = if known { reach } else { total };
            let gap = 64.0;
            // Paused, they stand still where they were.
            let paused_for = self.paused_at.map_or(0.0, |at| at.elapsed().as_secs_f64());
            let now = ctx.input(|i| i.time) - paused_for;
            let mut d = (now as f32 * 120.0).rem_euclid(gap);
            while d < reach {
                let fade = (d / 24.0).min(1.0) * ((reach - d) / 24.0).min(1.0);
                p.rect(
                    Rect::from_center_size(at(d), vec2(8.0, 10.0)),
                    2,
                    t.glint.gamma_multiply(fade),
                    Stroke::new(1.5, t.bg.gamma_multiply(fade)),
                    StrokeKind::Outside,
                );
                d += gap;
            }
        }
        if known {
            let head = at(reach);
            p.add(
                egui::Shadow {
                    offset: [0, 0],
                    blur: 14,
                    spread: 1,
                    color: t.accent.gamma_multiply(0.5),
                }
                .as_shape(
                    Rect::from_center_size(head, egui::Vec2::splat(10.0)),
                    egui::CornerRadius::same(5),
                ),
            );
            p.circle_filled(head, 5.0, t.accent);
            p.circle_stroke(head, 5.0, Stroke::new(1.5, t.bg));
        }
        if running {
            let still = !self.motion || self.paused_at.is_some();
            ctx.request_repaint_after(Duration::from_millis(if still { 500 } else { 16 }));
        }

        // The tick lands only when nothing went wrong.
        let seal = ctx.animate_bool_with_easing(
            key("seal"),
            phase == Phase::Done(0),
            egui::emath::easing::cubic_out,
        );
        let body = mix(t.border, t.ink, 0.55);
        let settle = |d: egui::Vec2| (d + (axis - d) * plug).normalized();
        let (d0, d3) = if phone_at_b {
            (axis, settle((p3 - c2).normalized()))
        } else {
            (settle((c1 - p0).normalized()), axis)
        };
        connector(p, p0, -d0, body, t.border);
        connector(p, p3, d3, mix(body, t.accent, seal), t.border);
        (plug, seal)
    }

    /// Percent or outcome for a copy onto a phone, at `mid`, with its note at `sub` when given.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn mid_words(
        &self,
        ui: &egui::Ui,
        t: &Tokens,
        (mid, sub, align): (Pos2, Option<Pos2>, Align2),
        size: f32,
        phase: Phase,
        done_word: &str,
        unplugged: bool,
    ) {
        let note = |text: &str| {
            if let Some(at) = sub {
                put(ui, at, align, txt(text, 12.0, 400.0, t.muted), 160.0);
            }
        };
        match phase {
            Phase::Idle => {}
            Phase::Running => {
                let percent = format!("{:.0}%", (self.fraction.unwrap_or(0.0) * 100.0).floor());
                tabular(ui, mid, align, &percent, |s| txt(s, size, 600.0, t.ink));
                note(&self.time_left_now().unwrap_or_default());
            }
            Phase::Stopped => {
                put(ui, mid, align, txt("Stopped", size, 600.0, t.ink), 150.0);
                if unplugged {
                    note("Phone unplugged");
                }
            }
            Phase::Done(0) => {
                put(ui, mid, align, txt(done_word, size, 600.0, t.accent), 150.0);
            }
            Phase::Done(_) => {
                put(
                    ui,
                    mid,
                    align,
                    txt("Finished", size, 600.0, t.warning),
                    150.0,
                );
            }
        }
    }

    /// The cable across the top of the page and the words under its ends, all from real state.
    fn hero(&mut self, ui: &mut egui::Ui, t: &Tokens, height: f32) {
        // Half widths of the two glyphs at 36 points, so they line up with the words under them.
        const PHONE: f32 = 11.0;
        const FOLDER: f32 = 18.0;
        let w = ui.available_width();
        let narrow = w < 560.0;
        let (rect, response) = ui.allocate_exact_size(vec2(w, height), egui::Sense::hover());
        let (lx, rx) = (rect.left(), rect.right());
        let by = rect.bottom() - if narrow { 42.0 } else { 46.0 };
        let y = rect.top() + (by - rect.top() - 4.0) * 0.5;
        let phone = pos2(lx + PHONE, y);
        let folder = pos2(rx - FOLDER, y);
        let a = pos2(phone.x + PHONE + 16.0, y);
        let b = pos2(folder.x - FOLDER - 16.0, y);
        let loose = pos2(b.x - (b.x - a.x) * 0.42, y + (by - y - 22.0).max(16.0));
        let sag = if narrow { 16.0 } else { 30.0 };
        let (adb, mtp) = self.connected();
        let phase = self.phase();
        let connected = !adb.is_empty() || mtp.is_some();
        // The courier waits by a plugged-in phone and carries the backup; with no phone, the
        // cable's loose plug asks for one.
        if height <= WORDS_ONLY {
            // No room for the picture: the words below say it all.
        } else if (self.job == Job::Backup && phase != Phase::Idle)
            || (phase == Phase::Idle && connected)
        {
            let area = Rect::from_min_max(rect.min, pos2(rx, by - 8.0));
            self.courier(ui, t, area, phase);
        } else {
            let (plug, seal) = self.cable(
                ui,
                t,
                Cord {
                    id: "backup",
                    a,
                    b,
                    loose,
                    sag,
                    phase,
                    connected,
                    phone_at_b: false,
                    coil: None,
                },
            );
            let (glyph, size) = self.device_icon(self.adb_phone().map(|p| p.0), 36.0);
            icon(ui, phone, glyph, size, mix(t.muted, t.ink, plug));
            icon(ui, folder, ICON_FOLDER, 36.0, mix(t.ink, t.accent, seal));
            badge(ui, t, folder + vec2(FOLDER - 3.0, 17.0), seal);
        }

        // What each end says.
        let free = self.free_space();
        let free_words = free.map_or(String::new(), |f| {
            format!(concat!("{} free on ", phone_backup::this_pc!()), size(f))
        });
        let dest_name = self.dest.file_name().map_or_else(
            || self.dest.display().to_string(),
            |n| n.to_string_lossy().into(),
        );
        let (name, how) = match (adb.as_slice(), mtp) {
            ([(model, _)], _) => (
                model.clone(),
                self.adb_phone()
                    .map_or(String::new(), |p| self.phone_note(p.0)),
            ),
            ([_, ..], _) => (
                format!("{} phones", adb.len()),
                adb.iter()
                    .map(|(m, _)| m.as_str())
                    .collect::<Vec<_>>()
                    .join(", "),
            ),
            (_, Some(_)) if self.two_in_file_transfer() => (
                "Two phones in File transfer mode".to_string(),
                "Unplug one, or turn on USB debugging on it".to_string(),
            ),
            (_, Some(name)) => (name, "File transfer mode".to_string()),
            _ if phase == Phase::Running => ("Your phone".to_string(), String::new()),
            _ => self.no_phone_words("Plug it in with a USB cable and unlock it"),
        };
        let percent = self
            .fraction
            .map(|f| format!("{:.0}%", (f * 100.0).floor()));
        let (word, word_ink, word_note) = match phase {
            Phase::Idle => (None, t.ink, String::new()),
            Phase::Running => (percent, t.ink, self.time_left_now().unwrap_or_default()),
            Phase::Stopped => (Some("Stopped".to_string()), t.ink, String::new()),
            Phase::Done(n) => {
                let (copied, gaps) = match &self.result {
                    Some(Ok(done)) => (done.iter().map(|s| s.copied).sum(), has_gaps(done)),
                    _ => (0, false),
                };
                let personal = match &self.result {
                    Some(Ok(done)) => personal_saved_note(done),
                    _ => None,
                };
                let note = match personal {
                    Some(note) => note,
                    None if copied == 0 && n == 0 => "Nothing new to copy".to_string(),
                    None => format!("{} copied", files(copied)),
                };
                if n == 0 && !gaps {
                    (Some("Backed up".to_string()), t.accent, note)
                } else {
                    (Some("Finished".to_string()), t.warning, note)
                }
            }
        };
        response.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::Role::Image,
                true,
                format!(
                    "{name}. {how}. {}. {word_note}. Saves to {dest_name}. {free_words}.",
                    word.as_deref().unwrap_or_default()
                ),
            )
        });

        let (title_size, sub_y) = if narrow {
            (15.0, by + 22.0)
        } else {
            (18.0, by + 26.0)
        };
        let title = |s: &str| txt(s, title_size, 600.0, t.ink);
        let sub = |s: &str| txt(s, 12.0, 400.0, t.muted);
        let left_top = Align2::LEFT_TOP;
        let full = rx - lx;
        if narrow {
            // Room for one end only: the folder's words join the phone's while idle.
            let line = match phase {
                Phase::Idle if adb.is_empty() && !how.is_empty() => how.clone(),
                Phase::Idle if free_words.is_empty() => format!("To {dest_name}"),
                Phase::Idle => format!("To {dest_name}, {free_words}"),
                _ => word_note.clone(),
            };
            let name_max = if word.is_some() { full - 118.0 } else { full };
            put(ui, pos2(lx, by), left_top, title(&name), name_max);
            put(ui, pos2(lx, sub_y), left_top, sub(&line), full);
        } else {
            let right_max = full / 2.0 - 80.0;
            let left_max = if word.is_some() {
                right_max
            } else {
                full * 0.6
            };
            put(ui, pos2(lx, by), left_top, title(&name), left_max);
            put(ui, pos2(lx, sub_y), left_top, sub(&how), left_max);
            // The whole path, so where backups go is plain without opening Settings; cut in the
            // middle when long. Dropped 4 points so its baseline meets the larger name.
            let path = self.dest.display().to_string();
            let path = short_path_in(ui, &path, 13.0, 600.0, right_max);
            let shown = put(
                ui,
                pos2(rx, by + 4.0),
                Align2::RIGHT_TOP,
                txt(&path, 13.0, 600.0, t.ink),
                right_max,
            );
            ui.interact(shown, ui.scope_id().with("dest"), egui::Sense::hover())
                .on_hover_text(self.dest.display().to_string());
            put(
                ui,
                pos2(rx, sub_y),
                Align2::RIGHT_TOP,
                sub(&free_words),
                right_max,
            );
        }
        // Percent or outcome: in the middle, or at the right when narrow.
        let (mid, mid_align) = if narrow {
            (rx, Align2::RIGHT_TOP)
        } else {
            (rect.center().x, Align2::CENTER_TOP)
        };
        if let Some(word) = &word {
            tabular(ui, pos2(mid, by), mid_align, word, |s| {
                txt(s, title_size, 600.0, word_ink)
            });
        }
        if !narrow {
            put(ui, pos2(mid, sub_y), mid_align, sub(&word_note), 160.0);
        }
    }

    /// Over the middle of the page while the helper installs, so a phone waiting for a tap is
    /// not missed. Draws nothing at any other time.
    pub(crate) fn install_card(&self, ui: &mut egui::Ui, t: &Tokens) {
        if !self.running() || self.status != phone::HELPER_INSTALLING {
            return;
        }
        // Centred by the height it had last frame, so it fits its words at any width.
        let id = ui.scope_id().with("install card");
        let height = ui.data(|d| d.get_temp(id)).unwrap_or(180.0);
        let page = ui.clip_rect();
        let width = (page.width() - 32.0).min(440.0);
        let card = Rect::from_center_size(page.center(), vec2(width, height));
        let (glyph, size) = self.device_icon(self.adb_phone().map(|p| p.0), 44.0);
        let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(card));
        let drawn = egui::Frame::new()
            .fill(t.surface)
            .stroke(Stroke::new(1.0, t.border))
            .corner_radius(12)
            .inner_margin(24)
            .show(&mut ui, |ui| {
                ui.set_width(width - 48.0);
                ui.vertical_centered(|ui| {
                    ui.label(
                        RichText::new(glyph)
                            .font(FontId::new(size, FontFamily::Name("icons".into())))
                            .color(t.accent),
                    );
                    ui.add_space(8.0);
                    ui.label(txt(INSTALL_CARD.0, 22.0, 600.0, t.ink));
                    ui.add_space(6.0);
                    ui.add(egui::Label::new(txt(INSTALL_CARD.1, 13.0, 400.0, t.muted)).wrap());
                });
            });
        let height = drawn.response.rect.height();
        ui.data_mut(|d| d.insert_temp(id, height));
    }

    pub(crate) fn backup_tab(&mut self, ui: &mut egui::Ui, t: &Tokens) -> Cmd {
        let busy = self.busy.load(Ordering::Relaxed);
        let muted = |s: &str| RichText::new(s).color(t.muted);
        let (adb, mtp) = self.connected();
        let ready = !adb.is_empty() || mtp.is_some();
        // File transfer mode can only reach files.
        let mtp_only = adb.is_empty() && mtp.is_some();
        // Two phones in File transfer mode cannot be told apart, so neither is backed up.
        let two_mtp = mtp_only && self.two_in_file_transfer();
        if !adb.is_empty() && !busy {
            self.measure();
        }
        let slow_cable = if adb.len() == 1 && !busy {
            self.slow_cable()
        } else {
            None
        };
        let files_on = self.pick.saves_files();
        let apps_wanted = self.pick.apps;
        // Sizes are of the first phone: with more, they would say the wrong thing.
        let (measured, file_count) = if adb.len() == 1 {
            match self.measured() {
                Some((apps, t)) => (
                    Some((
                        apps,
                        t.map(|t| t.kinds.map(u64::from)),
                        t.map_or(0, |t| u64::from(t.total)),
                    )),
                    t.map(|t| t.count),
                ),
                None => (None, None),
            }
        } else {
            (None, None)
        };
        let drive_failing = self.drive_failing();
        let sizes_known = measured
            .as_ref()
            .is_some_and(|(_, kinds, _)| !files_on || kinds.is_some());
        let sizes_err = self.sizes_problem(adb.len(), sizes_known);
        let lock_warning = self.lock_warning(busy);
        // What the next backup copies, how long that takes and the room after it, for one phone.
        let estimate = if adb.len() == 1 && !busy {
            self.read_held();
            if files_on || apps_wanted {
                self.estimate(files_on, apps_wanted)
            } else {
                None
            }
        } else {
            None
        };
        let room_warning = estimate.as_ref().and_then(|e| e.1.clone());

        // The cable takes what the tiles leave, so it grows with the window. The same height with
        // or without a phone, so plugging one in moves nothing.
        let width = ui.available_width();
        let (cols, small) = tile_grid_most(width, 0.0, TILES.len(), TILES_ACROSS);
        let block = TILES.len().div_ceil(cols) as f32 * (small.y + TILE_GAP);
        // Everything else the first screen must show: page margin, gap, the row above the tiles,
        // and any battery warnings and limits.
        let low = self
            .phones
            .iter()
            .flatten()
            .filter(|p| {
                matches!(
                    p,
                    Phone::Adb {
                        battery: Some(_),
                        ..
                    }
                )
            })
            .count() as f32
            + f32::from(u8::from(sizes_err.is_some()))
            + f32::from(u8::from(lock_warning.is_some()))
            // Its button and what that said wrap onto lines of their own in a narrow window.
            + lock_warning.as_ref().map_or(0.0, |w| {
                f32::from(u8::from(self.settings_target(w).is_some()))
                    + 2.0 * f32::from(u8::from(self.settings_said(w).is_some()))
            })
            + f32::from(u8::from(slow_cable.is_some()))
            + 2.0 * f32::from(u8::from(drive_failing))
            + f32::from(u8::from(room_warning.is_some()));
        let limits_row = 24.0
            * f32::from(
                u8::from(!folders_line(&self.pick).is_empty()) + u8::from(self.pick.check_contents),
            );
        // The switch for a phone that backs itself up, and what became of the last plug-in.
        let auto_folder = if busy { None } else { self.auto_folder() };
        let auto_password = match &auto_folder {
            Some(folder) => self.auto_password(folder),
            None => false,
        };
        let auto_rows = 2.0 * f32::from(u8::from(auto_folder.is_some()))
            + f32::from(u8::from(auto_password))
            + f32::from(u8::from(self.auto_said.is_some()));
        // The body starts below the page heading, which this leaves out.
        let rest = self.room_below(ui, ui.cursor().top())
            - 14.0
            - 8.0
            - HIT
            - 3.0 * ui.spacing().item_spacing.y
            - low * 28.0
            - limits_row
            - auto_rows * 32.0;
        let hero = picture_height(rest - block, width < 560.0);
        self.hero(ui, t, hero);
        ui.add_space(8.0);
        self.battery_warnings(ui, t);
        if let Some(w) = &lock_warning {
            let words = RichText::new(w.words.as_deref().unwrap_or_default()).color(t.warning);
            let words = egui::Label::new(words).wrap();
            let target = self.settings_target(w).is_some();
            let button = |ui: &mut egui::Ui| {
                quiet(ui, t, OPEN_DISPLAY_SETTINGS, !self.settings_press.running).clicked()
            };
            let pressed = if target && width >= 560.0 {
                // Beside the words, which wrap in what is left.
                let line = vec2(width, HIT);
                let row = Layout::right_to_left(Align::Center);
                ui.allocate_ui_with_layout(line, row, |ui| {
                    let pressed = button(ui);
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| ui.add(words));
                    pressed
                })
                .inner
            } else {
                ui.add(words);
                target && button(ui)
            };
            if pressed && self.fixture == Fixture::Real {
                self.open_settings_on(w, phone::open_display_settings);
            }
            if let Some(said) = self.settings_said(w) {
                ui.add(egui::Label::new(RichText::new(said).color(t.warning)).wrap());
            }
        }
        if let Some(why) = sizes_err {
            ui.add(egui::Label::new(RichText::new(why).color(t.warning)).wrap());
        }
        if drive_failing {
            ui.add(egui::Label::new(RichText::new(DRIVE_FAILING).color(t.error)).wrap());
        }
        if let Some(slow) = slow_cable {
            let ink = match slow {
                phone::SlowCable::Crawls => t.warning,
                phone::SlowCable::CouldBeFaster => t.muted,
            };
            ui.add(egui::Label::new(RichText::new(slow.advice()).color(ink)).wrap());
        }
        if let Some(warning) = &room_warning {
            ui.add(egui::Label::new(RichText::new(warning).color(t.warning)).wrap());
        }
        if let Some(said) = &self.auto_said {
            ui.add(egui::Label::new(muted(said)).wrap());
        }

        // What went wrong comes before the tiles, in sight without scrolling.
        self.backup_result(ui, t);

        let phase = self.phase();
        if ready {
            ui.horizontal(|ui| {
                ui.set_min_height(HIT);
                let heading = match phase {
                    Phase::Running => "Backing up",
                    Phase::Done(_) => "What was backed up",
                    Phase::Stopped => "What was copied",
                    Phase::Idle => "Click what to back up",
                };
                ui.label(txt(heading, 13.0, 600.0, t.ink));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let choose = if width < 400.0 {
                        CHOOSE_SHORT
                    } else {
                        CHOOSE_BUTTON
                    };
                    if phase != Phase::Running && quiet(ui, t, choose, true).clicked() {
                        self.clear_backup_result();
                        self.choosing = true;
                    }
                });
            });
            self.tiles(ui, t, rest - hero, phase, mtp_only, measured);
            let line = folders_line(&self.pick);
            if !line.is_empty() {
                ui.add(egui::Label::new(txt(&line, 12.0, 400.0, t.muted)).wrap());
            }
            if self.pick.check_contents {
                ui.label(txt(CHECKING_EVERY_FILE, 12.0, 400.0, t.muted));
            }
            if let Some(folder) = auto_folder {
                let mut on = self.auto.contains_key(&folder);
                let switch = ui.checkbox(&mut on, AUTO_SWITCH).on_hover_text(AUTO_HOW);
                let when = if auto_password {
                    format!("{AUTO_WHEN} {AUTO_PASSWORD}")
                } else {
                    AUTO_WHEN.to_string()
                };
                ui.add(egui::Label::new(txt(&when, 12.0, 400.0, t.muted)).wrap());
                if switch.changed() {
                    if on {
                        self.auto_picks.insert(folder.clone(), self.pick.clone());
                        self.auto.insert(folder, 0);
                    } else {
                        self.auto_picks.remove(&folder);
                        self.auto_tries.remove(&folder);
                        self.auto.remove(&folder);
                    }
                }
            }
            if adb.len() > 1 {
                ui.label(muted("Each phone gets its own backup folder."));
            }
            if mtp_only {
                // USB debugging is already on when Linux keeps the phone from this user.
                let refused = self
                    .phones
                    .iter()
                    .flatten()
                    .any(|p| p == &Phone::NoPermission);
                if refused {
                    no_usb_access(ui, t);
                } else {
                    let words = if self.adb_ok() {
                        "Turn on USB debugging to include apps, contacts and messages.".to_string()
                    } else if let Some(words) = self.adb_trouble() {
                        words
                    } else {
                        "USB debugging also needs adb, Google's free tool.".to_string()
                    };
                    ui.label(muted(&words));
                    if mtp.as_deref().is_some_and(is_samsung) {
                        ui.add(egui::Label::new(muted(AUTO_BLOCKER)).wrap());
                    }
                }
                self.connect_help(ui, t, false);
            }
        } else if let Some(phones) = &self.phones {
            let (allow, bad_usb, stuck, refused) = (
                phones.contains(&Phone::Unauthorized),
                phones.contains(&Phone::UsbFailed),
                phones.contains(&Phone::Stuck),
                phones.contains(&Phone::NoPermission),
            );
            if allow {
                ui.add(
                    egui::Label::new(
                        "Unlock the phone. It asks whether to allow USB debugging from this computer.",
                    )
                    .wrap(),
                );
            } else {
                ui.horizontal(|ui| {
                    ui.set_min_height(HIT - 14.0);
                    ui.label(txt("Connect your phone", 13.0, 600.0, t.ink));
                });
                if bad_usb {
                    ui.add(
                        egui::Label::new(
                            RichText::new(
                                "Windows found a USB device it cannot use. If that is your phone, unplug it, unlock it and plug it in again. Still nothing? Try another cable and USB port: some cables only charge.",
                            )
                            .color(t.error),
                        )
                        .wrap(),
                    );
                }
                if stuck {
                    ui.add(
                        egui::Label::new(
                            RichText::new(
                                "A phone is plugged in, but USB debugging is not answering. Unplug it, unlock it and plug it in again. Still nothing? Turn USB debugging off and on again in Developer options.",
                            )
                            .color(t.error),
                        )
                        .wrap(),
                    );
                }
                if refused {
                    no_usb_access(ui, t);
                }
                steps(
                    ui,
                    t,
                    &[
                        "Unlock the phone, then plug it into this computer with a USB cable.",
                        "Tap the USB notification on it and choose File transfer.",
                        "For apps, contacts and messages, also turn on USB debugging.",
                    ],
                );
                ui.add(egui::Label::new(muted(NOTHING_SHOWS)).wrap());
                if !self.adb_ok() {
                    let words = self.adb_trouble().unwrap_or_else(|| {
                        "USB debugging also needs adb, Google's free tool.".into()
                    });
                    ui.add(egui::Label::new(muted(&words)).wrap());
                }
            }
            ui.add_space(10.0);
            self.connect_help(ui, t, true);
        }

        let apps_on = !mtp_only && apps_wanted;
        let picked = files_on || apps_on || (!mtp_only && self.pick.saves_personal());
        let name = match (adb.as_slice(), mtp) {
            ([(model, _)], _) => model.clone(),
            ([_, ..], _) => format!("{} phones", adb.len()),
            (_, Some(name)) => name,
            _ => String::new(),
        };
        let personal_on = !mtp_only && self.pick.saves_personal();
        // Picked, but the folders and types picked hold no file and nothing else is picked.
        let nothing_to_copy = files_on && file_count == Some(0) && !apps_on && !personal_on;
        // Words only, never a block: a repeat backup copies just what changed, and the backup
        // itself checks the exact room it needs. Nothing is said of no bytes at all. The estimate,
        // once the phone's backup folder is read, says what is new instead of the whole size.
        let estimated = estimate.map(|e| e.0);
        let bytes = measured
            .filter(|_| estimated.is_none())
            .and_then(|(apps, kinds, total)| {
                if files_on && kinds.is_none() {
                    return None;
                }
                let bytes = if files_on { total } else { 0 } + if apps_on { apps } else { 0 };
                (bytes > 0).then(|| match self.free.as_ref().and_then(|f| f.1) {
                    Some(free) if bytes > free => {
                        format!("needs up to {}, only {} free", size(bytes), size(free))
                    }
                    _ => format!("about {}", size(bytes)),
                })
            });
        let kinds: Vec<String> = if personal_on {
            PERSONAL_TILES
                .iter()
                .zip(&TILES[FIRST_PERSONAL..])
                .filter(|(p, _)| self.pick.personal[**p])
                .map(|(_, tile)| tile.1.to_lowercase())
                .collect()
        } else {
            Vec::new()
        };
        // The helper is said before the phone shows its install screen, so the user expects it.
        let what = match estimated {
            Some(line) if kinds.is_empty() => Some(line.trim_end_matches('.').to_string()),
            Some(line) => Some(format!("{line} Also {}", words::and_list(&kinds))),
            None => what_goes(bytes, &kinds),
        };
        let helper = if self.pick.keep_helper {
            HELPER_KEPT_NOTE
        } else {
            HELPER_NOTE
        };
        // In a narrow window so many words at the foot would leave no room for the page.
        let on_page = width < 560.0;
        if personal_on && on_page && phase == Phase::Idle {
            ui.add(egui::Label::new(txt(helper, 12.0, 400.0, t.muted)).wrap());
        }
        let needs = what.map(|what| match personal_on && !on_page {
            true => format!("{what}. {helper}"),
            false if what.contains(". ") => format!("{what}."),
            false => what,
        });
        // A phone that failed has no report: its reason is on screen.
        let report_saved = self.phones_failed.is_empty()
            && matches!(&self.result, Some(Ok(done)) if done.iter().all(|s| s.report_saved));
        let (title, note) = match phase {
            Phase::Running if self.again.is_some() => (
                running_words(&self.status, &self.now).0,
                "The unlocked backup runs when this one ends.".into(),
            ),
            Phase::Running => running_words(&self.status, &self.now),
            Phase::Done(0) if matches!(&self.result, Some(Ok(done)) if has_gaps(done)) => (
                "Finished, but read this".into(),
                "Something may be missing. The top of the page says what.".into(),
            ),
            Phase::Done(0) => ("Backup finished".into(), done_note(0, report_saved).into()),
            Phase::Done(n) => (finished_with(n), done_note(n, report_saved).into()),
            Phase::Stopped if self.backup_waits_for_password() => {
                (WAITS_FOR_PASSWORD.into(), GOES_ON.into())
            }
            Phase::Stopped => (
                self.stopped_at.map_or("Backup stopped".into(), |f| {
                    format!("Stopped at {:.0}%", (f * 100.0).floor())
                }),
                "Copied files are safe.".into(),
            ),
            Phase::Idle if !ready => (
                match self.no_phone_words("") {
                    (name, _) if name == NOT_READY => name,
                    _ => "Connect a phone to start".into(),
                },
                String::new(),
            ),
            Phase::Idle if two_mtp => ("Connect one phone at a time".into(), TWO_PHONES.into()),
            Phase::Idle if !picked => ("Pick something to back up".into(), NOTHING_PICKED.into()),
            Phase::Idle if nothing_to_copy => ("Nothing to back up".into(), NOTHING_TO_COPY.into()),
            Phase::Idle if adb.len() > 1 => (
                format!("Ready to back up {name}"),
                needs.unwrap_or_default(),
            ),
            Phase::Idle => ("Ready to back up".into(), needs.unwrap_or_default()),
        };
        let note = if !ready && phase == Phase::Stopped {
            "Connect a phone to try again.".into()
        } else {
            note
        };
        let open = match (phase, &self.result) {
            (Phase::Done(0), Some(Ok(done))) => Some(match done.as_slice() {
                [one] => one.root.clone(),
                _ => self.dest.clone(),
            }),
            _ => None,
        };
        Cmd {
            title,
            note,
            label: match phase {
                Phase::Done(0) => "Open folder",
                Phase::Done(_) | Phase::Stopped => "Try again",
                _ => "Back up now",
            },
            // The phone takes one File transfer session: the folder list's ends in a moment.
            enabled: open.is_some()
                || ready
                    && picked
                    && !nothing_to_copy
                    && !two_mtp
                    && !(mtp_only && self.mtp_reading),
            plan: None,
            open,
            again: matches!(phase, Phase::Done(_) | Phase::Stopped),
        }
    }

    /// What a page says in place of the phone's name while none can be used: that one is plugged
    /// in but not ready, when it is, or `plug_in` when there is none.
    pub(crate) fn no_phone_words(&self, plug_in: &str) -> (String, String) {
        let Some(phones) = &self.phones else {
            return ("Looking for your phone".into(), String::new());
        };
        let (name, how) = if phones.contains(&Phone::Unauthorized) {
            ("Tap Allow on your phone", "Unlock it to see the question")
        } else if phones.contains(&Phone::Stuck) {
            (NOT_READY, "Unplug it, unlock it and plug it in again")
        } else if phones.contains(&Phone::NoPermission) {
            (NOT_READY, "This computer may not use it yet")
        } else if phones.iter().any(|p| matches!(p, Phone::Mtp { .. })) {
            (NOT_READY, "Turn on USB debugging on it")
        } else {
            ("No phone yet", plug_in)
        };
        (name.into(), how.into())
    }

    /// How to get a phone connected: the help page, and Wi-Fi when `wifi`. Without adb, the way
    /// to get it comes first.
    pub(crate) fn connect_help(&mut self, ui: &mut egui::Ui, t: &Tokens, wifi: bool) {
        // While a job runs, Wi-Fi waits; Settings and Help open, as from the bar.
        let free = !self.running();
        ui.horizontal_wrapped(|ui| {
            // What is said about adb that does not start ends in "Press Check again".
            if self.adb_trouble().is_some() && !self.adb_working {
                self.check_adb_button(ui, t);
            }
            if !self.adb_ok() && quiet(ui, t, "Get adb in Settings", true).clicked() {
                self.go(Tab::Settings);
                self.to_adb = self.tab == Tab::Settings;
            }
            if quiet(ui, t, "How to turn on USB debugging", true).clicked() {
                self.help_from = self.tab;
                self.go(Tab::Help);
            }
            if wifi && quiet(ui, t, "Connect over Wi-Fi", free).clicked() {
                self.wifi_open = true;
            }
        });
    }

    /// What a backup can hold, as tiles filling the width and any spare height.
    fn tiles(
        &mut self,
        ui: &mut egui::Ui,
        t: &Tokens,
        room: f32,
        phase: Phase,
        mtp_only: bool,
        measured: Option<(u64, Option<[u64; 5]>, u64)>,
    ) {
        let (cols, each) = tile_grid_most(ui.available_width(), room, TILES.len(), TILES_ACROSS);
        let full = ui.available_width();
        let sized = |bytes: u64| match bytes {
            0 => "None found".to_string(),
            n => size(n),
        };
        // A backup that ran shows what it was asked for, which a backup by itself chose earlier.
        let pick = match (phase, &self.ran) {
            (Phase::Idle, _) | (_, None) => self.pick.clone(),
            (_, Some(ran)) => ran.clone(),
        };
        // Nothing went wrong yet: it goes on once the password is typed.
        let waits = self.backup_waits_for_password();
        for (row, chunk) in TILES.chunks(cols).enumerate() {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = TILE_GAP;
                for (k, (glyph, name, note)) in chunk.iter().enumerate() {
                    let i = row * cols + k;
                    let dim = i >= KINDS.len() && mtp_only;
                    let on = match i {
                        5 => !dim && pick.apps,
                        FIRST_PERSONAL.. => {
                            !dim && pick.data && pick.personal[PERSONAL_TILES[i - FIRST_PERSONAL]]
                        }
                        // Single files picked decide alone, whatever their kind.
                        k => pick.files && pick.kinds[k] && pick.only.is_empty(),
                    };
                    let on_phone = match (i, measured) {
                        (0..5, Some((_, Some(kinds), _))) => Some(kinds[i]),
                        (5, Some((apps, ..))) => Some(apps),
                        _ => None,
                    };
                    let outcome = if on && phase != Phase::Idle && !waits {
                        self.tile_outcome(i, &pick, phase, on_phone)
                    } else {
                        None
                    };
                    let (line, mark) = match outcome {
                        _ if dim => ("Not in this mode".to_string(), Mark::Off),
                        Some((line, whole)) => (line, if whole { Mark::Tick } else { Mark::Warn }),
                        None => (
                            on_phone.map_or_else(|| (*note).to_string(), sized),
                            Mark::of(on),
                        ),
                    };
                    // A lone tile on the last row takes the whole row.
                    let this = if chunk.len() == 1 {
                        vec2(full, each.y)
                    } else {
                        each
                    };
                    let item = (*glyph, *name, line.as_str());
                    if tile(ui, t, item, mark, phase == Phase::Running, dim, this) {
                        // What was backed up is over once other things are chosen.
                        self.clear_backup_result();
                        match i {
                            5 => self.pick.apps = !self.pick.apps,
                            FIRST_PERSONAL.. => {
                                toggle_personal(&mut self.pick, PERSONAL_TILES[i - FIRST_PERSONAL])
                            }
                            k => toggle_kind(&mut self.pick, k),
                        }
                    }
                }
            });
            if (row + 1) * cols < TILES.len() {
                ui.add_space(TILE_GAP - ui.spacing().item_spacing.y);
            }
        }
    }

    /// Whether the backup `folder` has a password. Looked for once, off the window's thread, as
    /// the drive may be slow.
    fn auto_password(&mut self, folder: &Path) -> bool {
        match &self.auto_password {
            Some((of, known)) if of == folder => return known.unwrap_or(false),
            _ => self.auto_password = Some((folder.to_path_buf(), None)),
        }
        let (asked, root) = (folder.to_path_buf(), folder.to_path_buf());
        self.later(
            move || password::has_password(&root),
            move |app, r| {
                if let Some((of, known)) = &mut app.auto_password
                    && *of == asked
                {
                    *known = r.ok();
                }
            },
        );
        false
    }

    /// What tile `i` of what was asked for says while a backup runs or after it, and whether it
    /// keeps its tick: only what is in the backup, or may still get there, does. None when there
    /// is nothing to say of it yet.
    fn tile_outcome(
        &self,
        i: usize,
        pick: &Pick,
        phase: Phase,
        on_phone: Option<u64>,
    ) -> Option<(String, bool)> {
        let running = phase == Phase::Running;
        if let Some(p) = i.checked_sub(FIRST_PERSONAL) {
            let kind = PERSONAL_TILES[p];
            let settled = |k: usize| self.settled.iter().find(|s| s.kind == k);
            if let Some(s) = settled(kind) {
                let (line, whole) = settled_outcome(*s);
                return Some((line.into(), whole));
            }
            if !running {
                return Some(("Not saved".into(), false));
            }
            // They are saved one after the other, before the files.
            let next = (0..4).find(|&k| pick.personal[k] && settled(k).is_none());
            let words = if next == Some(kind) {
                "Saving"
            } else {
                "Waiting"
            };
            return Some((words.into(), true));
        }
        let moved = self.moved.map(|(done, total)| (done[i], total[i]));
        match (phase, &self.result) {
            (Phase::Done(_), Some(Ok(done))) => {
                let failed = done.iter().any(|s| !s.errors.is_empty());
                let copied = done.iter().any(|s| s.copied > 0);
                // Only the last of several phones told its bytes.
                let moved = moved.filter(|_| done.len() == 1);
                Some(file_outcome(moved, on_phone, failed, copied))
            }
            _ => match moved {
                Some((done, total)) => Some((
                    tile_progress(done, total, !running),
                    running || done >= total,
                )),
                None if running => None,
                None => Some(("Not copied".into(), false)),
            },
        }
    }

    /// The backup folder of the one USB-debugging phone, once read: only a phone backed up
    /// here before can back itself up.
    pub(crate) fn auto_folder(&self) -> Option<PathBuf> {
        let (serial, _) = self.adb_phone()?;
        if self.connected().0.len() != 1 {
            return None;
        }
        match &self.held {
            Some((s, d, Some(Ok(Some((root, _, _))))))
                if s.as_str() == serial && *d == self.dest =>
            {
                Some(root.clone())
            }
            _ => None,
        }
    }

    /// The first USB-debugging phone's serial and model.
    pub(crate) fn adb_phone(&self) -> Option<(&str, &str)> {
        self.phones.iter().flatten().find_map(|p| match p {
            Phone::Adb { serial, model, .. } => Some((serial.as_str(), model.as_str())),
            _ => None,
        })
    }

    /// Which sizes the page needs for `serial` now: None when nothing ticked needs them; else
    /// whether files are wanted, so apps alone are read without listing any storage.
    fn sizes_to_read(&self, serial: &str) -> Option<bool> {
        let files = self.pick.saves_files() || self.choosing;
        let apps = self.pick.apps;
        if !files && !apps {
            return None;
        }
        if self.measure_after.is_some_and(|t| Instant::now() < t) {
            return None;
        }
        match &self.sizes {
            Some((s, None)) if s == serial => None,
            Some((s, Some(m))) if s == serial && (!files || m.files.is_some()) => None,
            _ => Some(files),
        }
    }

    /// Reads the sizes on the phone in the background, unless what is wanted is known or being
    /// read. A reading cut short (a job ran meanwhile, or the phone did not finish it) is not
    /// kept as the phone's sizes: it is read again a little later, and a phone that did not
    /// finish says why above the tiles when what it measured is wanted.
    pub(crate) fn measure(&mut self) {
        let Some((serial, _)) = self.adb_phone() else {
            return;
        };
        let serial = serial.to_string();
        if self.fixture != Fixture::Real || self.running() {
            return;
        }
        let Some(files) = self.sizes_to_read(&serial) else {
            return;
        };
        let started = self.job_id;
        let (reading, cancel) = self.begin_sizes_reading(&serial);
        let asked = serial.clone();
        self.later(
            move || {
                let _reading = cancel.enter();
                backup::read_sizes(&phone::AdbDevice::new(asked), files)
            },
            move |app, r| {
                let answer = r.and_then(|r| r).map(|(list, apps)| Measured {
                    files: files.then(|| list.into()),
                    apps,
                });
                app.take_sizes_answer(reading, &serial, started, Some(answer));
            },
        );
    }

    /// What slows the cable to the USB-debugging phone, read in the background each time a phone
    /// is plugged in; None until it is known, and on test data unless the data says one.
    fn slow_cable(&mut self) -> Option<phone::SlowCable> {
        let (serial, _) = self.adb_phone()?;
        let serial = serial.to_string();
        match &self.cable {
            Some((of, slow)) if *of == serial => return *slow,
            _ => self.cable = Some((serial.clone(), None)),
        }
        if self.fixture == Fixture::Real && !phone::is_wifi(&serial) {
            let asked = serial.clone();
            self.later(
                move || phone::slow_cable(&asked),
                move |app, slow| {
                    if let Some((of, now)) = &mut app.cable
                        && *of == serial
                    {
                        *now = slow.ok().flatten();
                    }
                },
            );
        }
        None
    }

    /// Whether the drive the backups go to says it may fail: read in the background, and asked
    /// again once the drive was absent for a while or when a backup starts. Only the newest
    /// question's answer counts.
    fn drive_failing(&mut self) -> bool {
        let dest = self.dest.clone();
        let stale = match &self.drive_failing {
            Some(d) if d.dest == dest => {
                d.again || (d.answer.is_none() && !d.asking && d.at.elapsed() > FREE_AGAIN)
            }
            _ => true,
        };
        if self.fixture != Fixture::Real {
            return self
                .drive_failing
                .as_ref()
                .is_some_and(|d| d.dest == dest && d.answer == Some(true));
        }
        if stale {
            // The last answer stays shown for the same folder while it is asked again.
            let answer = self
                .drive_failing
                .take()
                .filter(|d| d.dest == dest)
                .and_then(|d| d.answer);
            self.drive_failing = Some(DriveFailing {
                dest: dest.clone(),
                answer,
                at: Instant::now(),
                asking: true,
                again: false,
            });
            self.drive_asked += 1;
            let n = self.drive_asked;
            self.later(
                move || drive_says(&dest),
                move |app, r| app.drive_answer(n, r.ok().flatten()),
            );
        }
        self.drive_failing
            .as_ref()
            .is_some_and(|d| d.dest == self.dest && d.answer == Some(true))
    }

    /// The answer to drive question number `n`. Only the newest question's answer counts, so
    /// an old slow answer never replaces a newer one.
    fn drive_answer(&mut self, n: u64, answer: Option<bool>) {
        if n != self.drive_asked {
            return;
        }
        if let Some(d) = &mut self.drive_failing {
            d.answer = answer;
            d.at = Instant::now();
            d.asking = false;
        }
    }

    /// Marks the backup folder's drive to be asked again, keeping the last answer meanwhile, as
    /// a backup may start on another drive with the same letter.
    pub(crate) fn ask_drive_again(&mut self) {
        if let Some(d) = &mut self.drive_failing {
            d.again = true;
        }
    }

    /// Begins a reading of `serial`'s sizes: ends the one under way, and gives back the
    /// reading's number and its Stop. Sizes already known for the phone stay shown until the new
    /// ones come; those of apps alone go, or the page would take the files for not being read yet
    /// and end this reading for one of its own.
    pub(crate) fn begin_sizes_reading(&mut self, serial: &str) -> (u64, job::Cancel) {
        self.end_sizes_reading();
        self.sizes_cancel = job::Cancel::new();
        self.sizes_asked += 1;
        if !self.sizes.as_ref().is_some_and(|(s, m)| {
            s.as_str() == serial && m.as_ref().is_some_and(|m| m.files.is_some())
        }) {
            self.sizes = Some((serial.to_string(), None));
        }
        // Never beside a running job: such a reading ends before it asks the phone anything.
        if self.running() {
            self.sizes_cancel.stop();
        }
        (self.sizes_asked, self.sizes_cancel.clone())
    }

    /// Takes the answer of reading number `n` for `serial`, started as job `started`; an older
    /// reading's answer is ignored. None when the look never read the sizes: its mark is taken
    /// away without a word so the page reads them at once, and known sizes stay.
    pub(crate) fn take_sizes_answer(
        &mut self,
        n: u64,
        serial: &str,
        started: u64,
        answer: Option<Result<Measured, String>>,
    ) {
        if n != self.sizes_asked {
            return;
        }
        // A reading the app itself stopped, for a job, says nothing about the phone either.
        let Some(r) = answer.filter(|_| !self.sizes_cancel.stopped()) else {
            self.sizes
                .take_if(|(s, m)| s.as_str() == serial && m.is_none());
            return;
        };
        let undisturbed = started == self.job_id && !self.running();
        match sizes_reading(undisturbed, r) {
            // Sizes for a phone that was swapped for another while they were read are
            // dropped.
            Ok(sizes)
                if self
                    .sizes
                    .as_ref()
                    .is_some_and(|(s, _)| s.as_str() == serial) =>
            {
                // An apps-only reading keeps the files already known for the phone.
                let files = match sizes.files {
                    Some(files) => Some(files),
                    None => self
                        .sizes
                        .as_ref()
                        .and_then(|(_, m)| m.as_ref())
                        .and_then(|m| m.files.clone()),
                };
                self.sizes = Some((
                    serial.to_string(),
                    Some(Measured {
                        files,
                        apps: sizes.apps,
                    }),
                ));
                self.tally = None;
                self.measure_after = None;
                self.sizes_err = None;
            }
            Ok(_) => {}
            Err(why) => {
                // Sizes already known stay shown, so there is nothing to explain.
                let unknown = self
                    .sizes
                    .take_if(|(s, m)| s.as_str() == serial && m.is_none());
                if let (Some(why), Some(_)) = (why, unknown) {
                    self.sizes_err = Some((serial.to_string(), why));
                }
                self.measure_after = Some(Instant::now() + MEASURE_AGAIN);
                self.ctx.request_repaint_after(MEASURE_AGAIN);
            }
        }
    }

    /// The warning that the phone may lock during the backup: while a backup runs, what it said
    /// about the phone it is on now; before one, the first phone no charger powers or a phone in
    /// File transfer mode.
    fn lock_warning(&self, busy: bool) -> Option<job::Warning> {
        if busy {
            return self
                .job_warning
                .clone()
                .filter(|w| self.job == Job::Backup && w.words.is_some());
        }
        if self.result.is_some() {
            return None;
        }
        let (adb, mtp) = self.connected();
        if adb.is_empty() && mtp.is_none() {
            return None;
        }
        let mtp_only = adb.is_empty() && mtp.is_some();
        may_lock(self.phones.as_deref().unwrap_or_default(), mtp_only)
    }

    /// The warning shown now, as the Backup page draws it.
    fn current_lock_warning(&self) -> Option<job::Warning> {
        self.lock_warning(self.busy.load(Ordering::Relaxed))
    }

    /// The serial of the connected USB-debugging phone the warning's button opens display
    /// settings on. None in File transfer mode or when that phone is gone, and while the backup is paused:
    /// nobody looks for phones then, so another with the same serial could be in its place.
    fn settings_target(&self, w: &job::Warning) -> Option<String> {
        if self.paused_at.is_some() {
            return None;
        }
        let serial = w.serial.as_deref()?;
        self.has_adb_phone(serial).then(|| serial.to_string())
    }

    /// What the display settings button last said, when it belongs to this warning and that
    /// phone is still connected.
    fn settings_said(&self, w: &job::Warning) -> Option<&str> {
        let serial = w.serial.as_deref()?;
        let words = w.words.as_deref()?;
        let press = &self.settings_press;
        (press.matches(serial, words) && self.has_adb_phone(serial))
            .then_some(press.said.as_deref())
            .flatten()
    }

    /// Opens the display settings of the phone `w` is about, off the window's thread, with
    /// `open`. One press at a time; what comes of it shows below the same warning while that
    /// phone is still here.
    fn open_settings_on(
        &mut self,
        w: &job::Warning,
        open: impl FnOnce(&str) -> bool + Send + 'static,
    ) {
        if self.settings_press.running || self.settings_target(w).is_none() {
            return;
        }
        let (Some(serial), Some(words)) = (&w.serial, &w.words) else {
            return;
        };
        let (serial, words) = (serial.clone(), words.clone());
        self.settings_press.about = Some((serial.clone(), words.clone()));
        self.settings_press.running = true;
        self.settings_press.said = None;
        let for_work = serial.clone();
        self.later(
            move || open(&for_work),
            move |app, answer| app.settings_answered(&serial, &words, answer.unwrap_or(false)),
        );
    }

    fn settings_answered(&mut self, serial: &str, words: &str, ok: bool) {
        self.settings_press.running = false;
        self.keep_settings_with_warning();
        if self.settings_press.matches(serial, words) {
            self.settings_press.said =
                Some(if ok { SETTINGS_OPEN } else { SETTINGS_NOT_OPEN }.into());
        }
    }

    /// Drops what the display settings button said once its warning is no longer shown or that
    /// phone is gone.
    pub(crate) fn keep_settings_with_warning(&mut self) {
        let Some((serial, words)) = self.settings_press.about.clone() else {
            return;
        };
        let still = self.current_lock_warning().is_some_and(|w| {
            w.serial.as_deref() == Some(serial.as_str())
                && w.words.as_deref() == Some(words.as_str())
        }) && self.has_adb_phone(&serial);
        if !still {
            self.settings_press.clear();
        }
    }

    /// Ends a reading of the phone's sizes under way, as a job starts: its phone command is
    /// killed, so the job is the only one reading the phone. The sizes are read again after.
    pub(crate) fn end_sizes_reading(&self) {
        self.sizes_cancel.stop();
    }

    /// Ends a quick reading of the USB-debugging phone's folders under way, as a job starts: its
    /// phone command is killed, so the job is the only one reading the phone.
    pub(crate) fn end_adb_folders_reading(&self) {
        self.adb_folders_cancel.stop();
    }

    /// Which parts of the connected phone's backup folder `read_held` should read now: None when
    /// the folder and every wanted part are known (or being read, or could not be read); else
    /// whether files and apps should be read. The folder itself is always found.
    fn held_to_read(&self, serial: &str) -> Option<(bool, bool)> {
        let files = self.pick.saves_files();
        let apps = self.pick.apps;
        let same = self
            .held
            .as_ref()
            .filter(|(s, d, _)| s == serial && *d == self.dest);
        let (known_files, known_apps) = match same.map(|(_, _, state)| state) {
            None => (false, false),
            Some(None) => return None,
            Some(Some(Ok(Some((_, f, a))))) if !self.held_more => (f.is_some(), a.is_some()),
            Some(Some(_)) => return None,
        };
        let read_files = files && !known_files;
        let read_apps = apps && !known_apps;
        if same.is_some() && !read_files && !read_apps {
            return None;
        }
        Some((read_files, read_apps))
    }

    /// Reads what the connected phone's backup folder holds in the background: always finds the
    /// folder, and reads files only when they are wanted and apps only when ticked, unless they
    /// are already known, being read or could not be read.
    pub(crate) fn read_held(&mut self) {
        let Some((serial, model)) = self.adb_phone() else {
            return;
        };
        let (serial, model) = (serial.to_string(), model.to_string());
        if self.fixture != Fixture::Real || self.running() {
            return;
        }
        let Some((read_files, read_apps)) = self.held_to_read(&serial) else {
            return;
        };
        // The folder and the parts already read, when only a missing part is read now.
        let known = match &self.held {
            Some((s, d, Some(Ok(Some(known))))) if *s == serial && *d == self.dest => {
                Some(known.clone())
            }
            _ => None,
        };
        let dest = self.dest.clone();
        self.held_asked += 1;
        let n = self.held_asked;
        // A known folder stays known: a backup started meanwhile, and the switch of the backup by
        // itself, go by it.
        self.held_more = known.is_some();
        if known.is_none() {
            self.held = Some((serial.clone(), dest.clone(), None));
        }
        let (asked, at) = (serial.clone(), dest.clone());
        self.later(
            move || {
                let known = match known {
                    Some(known) => Some(known),
                    None => {
                        let phone = phone::AdbDevice::new(asked.as_str());
                        backup::next_folder(&phone, &model, &at)?.map(|root| (root, None, None))
                    }
                };
                match known {
                    Some((root, kept_files, kept_apps)) => {
                        let files = if read_files {
                            Some(estimate::held_files(&root).ok().map(Arc::new))
                        } else {
                            kept_files
                        };
                        let apps = if read_apps {
                            Some(estimate::held_apps(&root).ok())
                        } else {
                            kept_apps
                        };
                        Ok(Some((root, files, apps)))
                    }
                    None => Ok(None),
                }
            },
            move |app, r| {
                app.take_held_answer(n, &serial, &dest, r.and_then(|r| r));
            },
        );
    }

    /// Takes the answer of held-files reading number `n` for `serial` in `dest`; an answer from
    /// before a rename or delete is dropped.
    pub(crate) fn take_held_answer(&mut self, n: u64, serial: &str, dest: &Path, r: HeldReading) {
        if n != self.held_asked {
            return;
        }
        self.held_more = false;
        if let Some((s, d, state)) = &mut self.held
            && s == serial
            && d == dest
        {
            *state = Some(r);
        }
    }

    /// The estimate before a backup of the one USB-debugging phone: its line, and a warning when
    /// the backup drive is short of room. None until the phone's sizes and its backup folder are
    /// read, when either could not be read, or with files picked when the backup's files could
    /// not be read, or with apps picked when the backup's apps folder could not be read.
    fn estimate(&mut self, files_on: bool, apps_on: bool) -> Option<(String, Option<String>)> {
        if !files_on && !apps_on {
            return None;
        }
        let (serial, model, wifi) = self.phones.iter().flatten().find_map(|p| match p {
            Phone::Adb {
                serial,
                model,
                wifi,
                ..
            } => Some((serial, model, *wifi)),
            _ => None,
        })?;
        let Some((s, Some(measured))) = &self.sizes else {
            return None;
        };
        if files_on && measured.files.is_none() {
            return None;
        }
        let Some((h, d, Some(Ok(reading)))) = &self.held else {
            return None;
        };
        if s != serial || h != serial || *d != self.dest {
            return None;
        }
        let first = reading.is_none();
        let (held, held_apps) = match reading {
            Some((_, files, apps)) => {
                let held = if files_on {
                    match files {
                        Some(Some(held)) => Some(held),
                        _ => return None,
                    }
                } else {
                    None
                };
                let held_apps = if apps_on {
                    match apps {
                        Some(Some(apps)) => *apps,
                        _ => return None,
                    }
                } else {
                    0
                };
                (held, held_apps)
            }
            None => (None, 0),
        };
        let mut new = if files_on {
            let on_phone = measured.files.as_ref()?;
            match &self.fresh {
                Some(known) if known.is_of(on_phone, held, &self.pick) => known.new,
                _ => {
                    let known = Fresh::of(on_phone, held, &self.pick);
                    self.fresh.insert(known).new
                }
            }
        } else {
            estimate::New::default()
        };
        if apps_on {
            new.bytes = new
                .bytes
                .saturating_add(estimate::new_apps(measured.apps, held_apps));
        }
        let way = if wifi {
            estimate::Way::Wifi
        } else {
            estimate::Way::Usb
        };
        let saved = self.speeds.get(&speed_key(way, model)).copied();
        let speed = estimate::speed_or_guess(saved, way);
        let time = estimate::took(new.bytes, new.files, speed, way);
        let free = self
            .free
            .as_ref()
            .filter(|f| f.0 == self.dest)
            .and_then(|f| f.1);
        let total = self
            .drive_size
            .as_ref()
            .filter(|(d, _)| *d == self.dest)
            .map(|(_, total)| *total);
        let room = estimate::room(new.bytes, free.zip(total));
        Some((
            estimate::line(&new, first, files_on, apps_on, &time, &room),
            room.warning(),
        ))
    }

    /// Keeps the speed the backup that just ended reached, for the next estimate of the same
    /// phone over the same connection. Only a backup of one phone over USB debugging teaches
    /// anything: with two, the bytes are shared between them.
    pub(crate) fn learn_speed(&mut self, done: &[Summary]) {
        let ([one], Some((copied, _))) = (done, self.tiles) else {
            return;
        };
        if !self.timed {
            return;
        }
        let Some(way) = self.phones.iter().flatten().find_map(|p| match p {
            Phone::Adb { model, wifi, .. } if *model == one.name => Some(if *wifi {
                estimate::Way::Wifi
            } else {
                estimate::Way::Usb
            }),
            _ => None,
        }) else {
            return;
        };
        let bytes = copied.iter().fold(0u64, |a, b| a.saturating_add(*b));
        if let Some(speed) = estimate::learned(bytes, self.progress_from.elapsed()) {
            let key = speed_key(way, &one.name);
            let old = self.speeds.get(&key).copied();
            self.speeds.insert(key, estimate::mixed(old, speed));
        }
    }

    /// Why the sizes of the one USB-debugging phone could not be read, while none the page
    /// needs are known. Nothing is shown when neither files nor apps are wanted.
    fn sizes_problem(&self, adb_phones: usize, measured: bool) -> Option<String> {
        if !(self.pick.saves_files() || self.choosing || self.pick.apps) {
            return None;
        }
        let (serial, why) = self.sizes_err.as_ref()?;
        let current = self.adb_phone().is_some_and(|(s, _)| s == serial.as_str());
        (adb_phones == 1 && current && !measured).then(|| why.clone())
    }

    /// The room left on the backup folder's drive, read in the background and again a while
    /// after the last reading came; None until it is known. A drive slow to answer is asked
    /// once at a time, so readings never pile up.
    pub(crate) fn free_space(&mut self) -> Option<u64> {
        let stale = match &self.free {
            Some((dest, _, at, asking)) => {
                *dest != self.dest || (!asking && at.elapsed() > FREE_AGAIN)
            }
            None => true,
        };
        if stale {
            let dest = self.dest.clone();
            // The last reading stays shown for the same folder while it is read again.
            let old = self.free.take().filter(|f| f.0 == dest).and_then(|f| f.1);
            self.free = Some((dest.clone(), old, Instant::now(), true));
            self.free_asked += 1;
            let n = self.free_asked;
            self.later(
                move || disk::space_on(&dest),
                move |app, r| {
                    let space = r.ok().flatten();
                    if n == app.free_asked
                        && let (Some((_, total)), Some(f)) = (space, &app.free)
                    {
                        app.drive_size = Some((f.0.clone(), total));
                    }
                    app.free_answer(n, space.map(|(free, _)| free));
                },
            );
        }
        self.free.as_ref().and_then(|f| f.1)
    }

    /// The answer to free-space question number `n`. Only the newest question's answer counts:
    /// going from A to B and back to A asks about A twice, and the first answer may come last.
    fn free_answer(&mut self, n: u64, room: Option<u64>) {
        if n != self.free_asked {
            return;
        }
        if let Some((_, free, at, asking)) = &mut self.free {
            *free = room;
            *at = Instant::now();
            *asking = false;
        }
    }

    /// The connected phone's apps size and, when files were measured, the sizes for the current
    /// choices.
    pub(crate) fn measured(&mut self) -> Option<(u64, Option<&Tally>)> {
        let serial = self.adb_phone().map(|p| p.0);
        let Some((s, Some(measured))) = &self.sizes else {
            return None;
        };
        if serial != Some(s.as_str()) {
            return None;
        }
        let Some(files) = &measured.files else {
            return Some((measured.apps, None));
        };
        if self.tally.as_ref().is_none_or(|(p, _)| *p != self.pick) {
            self.tally = Some((self.pick.clone(), backup::tally(files, &self.pick)));
        }
        Some((measured.apps, Some(&self.tally.as_ref()?.1)))
    }

    /// The folder list for the choose window, from the quick read, the sizes and the old pick.
    fn folder_view(
        &self,
        serial: Option<&str>,
        mtp: Option<(&str, Option<&str>)>,
        tally: Option<&BTreeMap<String, u64>>,
    ) -> FolderView {
        // Beside a phone with USB debugging, one in File transfer mode is not backed up: it can be
        // the same phone, over Wi-Fi.
        let many_phones = self.connected().0.len() > 1;
        let mut folders: BTreeMap<String, Option<u64>> = tally
            .map(|t| {
                t.iter()
                    .map(|(name, bytes)| (name.clone(), Some(*bytes)))
                    .collect()
            })
            .unwrap_or_default();
        if let Some(serial) = serial {
            let sizes_reading = matches!(&self.sizes, Some((s, None)) if s == serial);
            let sizes_error = self
                .sizes_err
                .as_ref()
                .filter(|(s, _)| s == serial)
                .map(|(_, why)| why.clone());
            let quick = match &self.adb_folders {
                Some((s, slot)) if s == serial => Some(slot),
                _ => None,
            };
            let mut sizes_only = false;
            let (state, partial) = match quick {
                // The sizes know only folders that hold files: enough to choose from meanwhile.
                None | Some(None) if tally.is_some() => {
                    sizes_only = true;
                    (FolderState::Whole, false)
                }
                Some(None) => (FolderState::Reading, false),
                None => {
                    if sizes_reading {
                        (FolderState::Reading, false)
                    } else if let Some(reason) = &sizes_error {
                        (FolderState::Failed(reason.clone()), false)
                    } else {
                        (FolderState::Reading, false)
                    }
                }
                Some(Some(Ok(list))) => {
                    for name in &list.names {
                        folders.entry(name.clone()).or_insert(None);
                    }
                    if list.partial {
                        (FolderState::Partial, true)
                    } else if folders.is_empty() {
                        (FolderState::Empty, false)
                    } else {
                        (FolderState::Whole, false)
                    }
                }
                Some(Some(Err(why))) => {
                    if tally.is_some() {
                        (FolderState::Partial, true)
                    } else if sizes_reading {
                        (FolderState::Reading, true)
                    } else if let Some(reason) = &sizes_error {
                        (FolderState::Failed(reason.clone()), true)
                    } else {
                        (FolderState::Failed(why.clone()), true)
                    }
                }
            };
            let holes = partial || many_phones || sizes_only;
            let sizes_error = match state {
                FolderState::Failed(_) => None,
                _ => sizes_error.filter(|_| !sizes_reading),
            };
            return FolderView {
                state,
                folders,
                holes,
                sizes_reading,
                sizes_error,
            };
        }
        if let Some((name, serial)) = mtp {
            let entry = match &self.mtp_folders {
                Some((n, s, slot)) if n == name && s.as_deref() == serial => Some(slot),
                _ => None,
            };
            let (state, partial) = match entry {
                None | Some(None) => (FolderState::Reading, false),
                Some(Some(Err(why))) => (
                    FolderState::Failed(format!("Could not read the phone's folders: {why}")),
                    true,
                ),
                Some(Some(Ok(list))) => {
                    for name in &list.names {
                        folders.insert(name.clone(), None);
                    }
                    if list.partial {
                        (FolderState::Partial, true)
                    } else if list.names.is_empty() {
                        (FolderState::Empty, false)
                    } else {
                        (FolderState::Whole, false)
                    }
                }
            };
            return FolderView {
                state,
                folders,
                holes: partial,
                sizes_reading: false,
                sizes_error: None,
            };
        }
        FolderView {
            state: FolderState::NoPhone,
            folders,
            holes: false,
            sizes_reading: false,
            sizes_error: None,
        }
    }

    /// What a click on "Try again" decides to read: nothing, the USB-debugging folders, its
    /// folders and failed sizes, or the File transfer folders.
    fn retry_plan(&self) -> RetryPlan {
        if self.running() {
            return RetryPlan::Nothing;
        }
        if let Some((serial, _)) = self.adb_phone() {
            let busy = matches!(&self.adb_folders, Some((s, None)) if s.as_str() == serial)
                || matches!(&self.sizes, Some((s, None)) if s.as_str() == serial);
            if busy {
                return RetryPlan::Nothing;
            }
            let sizes_failed = self
                .sizes_err
                .as_ref()
                .is_some_and(|(s, _)| s.as_str() == serial);
            let serial = serial.to_string();
            return if sizes_failed {
                RetryPlan::AdbFoldersAndSizes(serial)
            } else {
                RetryPlan::AdbFolders(serial)
            };
        }
        let Some((name, serial)) = self.mtp_phone() else {
            return RetryPlan::Nothing;
        };
        let busy = self.mtp_reading || matches!(&self.mtp_folders, Some((_, _, None)));
        if busy {
            return RetryPlan::Nothing;
        }
        RetryPlan::MtpFolders(name, serial)
    }

    /// Reads the phone's folders again after a failure, and over USB debugging the sizes too
    /// when they failed, without waiting for the usual pause. Starts nothing while a job or a
    /// read runs.
    pub(crate) fn retry_folders(&mut self) {
        match self.retry_plan() {
            RetryPlan::Nothing => {}
            RetryPlan::AdbFolders(serial) => {
                self.adb_folders = None;
                self.read_adb_folders(&serial);
            }
            RetryPlan::AdbFoldersAndSizes(serial) => {
                self.adb_folders = None;
                self.measure_after = None;
                self.sizes_err = None;
                self.measure();
                self.read_adb_folders(&serial);
            }
            RetryPlan::MtpFolders(name, serial) => {
                self.mtp_folders = None;
                self.read_mtp_folders(&name, serial.as_deref());
            }
        }
    }

    /// Folders, types and the size limit for photos, videos and files, with the size of each.
    pub(crate) fn choose_dialog(&mut self, ctx: &egui::Context, t: &Tokens) {
        let serial = self.adb_phone().map(|p| p.0.to_string());
        let mtp = match self.connected() {
            (adb, Some(_)) if adb.is_empty() => self.mtp_phone(),
            _ => None,
        };
        if let Some((name, serial)) = &mtp {
            self.read_mtp_folders(name, serial.as_deref());
        }
        let tally = self.measured().and_then(|(_, t)| {
            t.map(|t| {
                (
                    t.folders.clone(),
                    t.kinds.map(u64::from),
                    u64::from(t.total),
                    t.count,
                )
            })
        });
        if let Some(serial) = serial.as_ref() {
            self.read_adb_folders(serial);
        }
        let tally_folders: Option<BTreeMap<String, u64>> = tally.as_ref().map(|(folders, ..)| {
            folders
                .iter()
                .map(|(name, bytes)| (name.clone(), bytes.0))
                .collect()
        });
        let view = self.folder_view(
            serial.as_deref(),
            mtp.as_ref()
                .map(|(name, serial)| (name.as_str(), serial.as_deref())),
            tally_folders.as_ref(),
        );
        let read_busy = match (&serial, &mtp) {
            (Some(serial), _) => {
                matches!(&self.adb_folders, Some((s, None)) if s == serial)
                    || matches!(&self.sizes, Some((s, None)) if s == serial)
            }
            (None, Some((name, serial))) => {
                self.mtp_reading
                    || matches!(&self.mtp_folders, Some((n, s, None)) if n == name && s == serial)
            }
            _ => false,
        };
        let can_retry = !self.running() && !read_busy;
        let pick = &mut self.pick;
        // A tick box on the left and the size of that choice on the right; long names are cut.
        let row =
            |ui: &mut egui::Ui, on: &mut bool, enabled: bool, label: String, bytes: Option<u64>| {
                ui.horizontal(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if let Some(b) = bytes {
                            ui.label(RichText::new(size(b)).color(t.muted));
                        }
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                            ui.add_enabled(enabled, egui::Checkbox::new(on, label))
                                .changed()
                        })
                        .inner
                    })
                    .inner
                })
                .inner
            };
        let heading = |ui: &mut egui::Ui, s: &str| {
            ui.add_space(4.0);
            ui.label(RichText::new(s).font(semibold(14.0)));
        };
        // Single files need the phone's list, which only USB debugging reads.
        let listed = tally.is_some();
        let mut open_files = false;
        let mut retry = false;
        let close = dialog(ctx, "choose", CHOOSE_TITLE, 480.0, "Done", |ui| {
            let picked = pick.only.len();
            if picked > 0 {
                ui.label(format!(
                    "Only the {} you picked {} backed up. Types, folders and size do not apply.",
                    files(picked),
                    if picked == 1 { "is" } else { "are" }
                ));
                ui.horizontal(|ui| {
                    if listed && quiet(ui, t, "Change…", true).clicked() {
                        open_files = true;
                    }
                    if quiet(ui, t, "Back up by type and folder", true).clicked() {
                        pick.only = Arc::default();
                    }
                });
            } else if listed && quiet(ui, t, "Pick single files…", true).clicked() {
                open_files = true;
            }
            // Greyed out while single files are picked: they decide alone.
            ui.add_enabled_ui(pick.only.is_empty(), |ui| {
                heading(ui, "Folders");
                match &view.state {
                    FolderState::Reading => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label("Reading the phone…");
                        });
                    }
                    FolderState::NoPhone => {
                        ui.add(
                            egui::Label::new(
                                RichText::new(
                                    "Turn on USB debugging to choose folders and see sizes.",
                                )
                                .color(t.muted),
                            )
                            .wrap(),
                        );
                    }
                    FolderState::Failed(why) => {
                        ui.add(egui::Label::new(RichText::new(why).color(t.muted)).wrap());
                        if quiet(ui, t, "Try again", can_retry).clicked() {
                            retry = true;
                        }
                    }
                    FolderState::Whole | FolderState::Empty | FolderState::Partial => {
                        let mut all = pick.files && pick.folders.is_empty();
                        if ui.checkbox(&mut all, "All folders").changed() {
                            set_all_folders(pick, all);
                        }
                        // With many folders and only one wanted, unticking each is slow.
                        if pick.files
                            && !pick.folders.is_empty()
                            && quiet(ui, t, "Untick all", true).clicked()
                        {
                            set_all_folders(pick, false);
                        }
                        if view.sizes_reading {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label(RichText::new("Adding up the sizes…").color(t.muted));
                            });
                        }
                        if !pick.files && pick.only.is_empty() {
                            ui.add(
                                egui::Label::new(RichText::new(NO_FOLDERS).color(t.warning)).wrap(),
                            );
                        }
                        let known_names: Vec<String> = view.folders.keys().cloned().collect();
                        // Folders chosen on an earlier run stay listed even when this phone lacks them.
                        let mut names: Vec<String> = view
                            .folders
                            .keys()
                            .chain(&pick.folders)
                            .cloned()
                            .collect::<BTreeSet<_>>()
                            .into_iter()
                            .collect();
                        // Files not in a folder go last, after the folders.
                        names.sort_by_key(|n| n.is_empty());
                        for name in names {
                            let mut on = all || pick.files && pick.folders.contains(&name);
                            let enabled = !(all && view.holes);
                            let bytes = view.folders.get(&name).copied().flatten();
                            let label = match name.as_str() {
                                "" => "Files not in a folder".into(),
                                n => n.into(),
                            };
                            if row(ui, &mut on, enabled, label, bytes) {
                                click_folder(pick, &name, on, &known_names, view.holes);
                            }
                        }
                        if matches!(&view.state, FolderState::Empty) {
                            ui.add(
                                egui::Label::new(
                                    RichText::new("No folders were found on the phone.")
                                        .color(t.muted),
                                )
                                .wrap(),
                            );
                        }
                        if matches!(&view.state, FolderState::Partial) {
                            ui.add(
                                egui::Label::new(
                                    RichText::new("Some folders could not be read.").color(t.muted),
                                )
                                .wrap(),
                            );
                            if quiet(ui, t, "Try again", can_retry).clicked() {
                                retry = true;
                            }
                        }
                        if let Some(why) = &view.sizes_error {
                            ui.add(egui::Label::new(RichText::new(why).color(t.muted)).wrap());
                            if quiet(ui, t, "Try again", can_retry).clicked() {
                                retry = true;
                            }
                        }
                    }
                }
                heading(ui, "Size");
                ui.horizontal_wrapped(|ui| {
                    ui.label("Skip files over");
                    let label = |m: Option<u64>| m.map_or("No limit".into(), size);
                    egui::ComboBox::from_id_salt("max_size")
                        .selected_text(label(pick.max_size))
                        .show_ui(ui, |ui| {
                            for m in [
                                None,
                                Some(100_000_000),
                                Some(500_000_000),
                                Some(1_000_000_000),
                                Some(4_000_000_000),
                            ] {
                                ui.selectable_value(&mut pick.max_size, m, label(m));
                            }
                        });
                });
            });
            heading(ui, "Checking");
            ui.checkbox(&mut pick.check_contents, "Check file contents");
            ui.label(RichText::new(check_contents_note(mtp.is_some())).color(t.muted));
            if let Some((.., total, n)) = tally
                && pick.saves_files()
            {
                ui.add_space(8.0);
                ui.label(format!(
                    "About {} in {} will be backed up.",
                    size(total),
                    files(n)
                ));
            }
        });
        self.choosing = !close;
        if retry {
            self.retry_folders();
        }
        if open_files {
            self.open_phone_picker();
        }
        if close && self.fixture == Fixture::Real {
            // Read again at the next open: the phone's folders may have changed.
            self.mtp_folders = None;
            self.adb_folders = None;
        }
    }

    /// Begins a quick reading of `serial`'s folders: ends the one under way, and gives back the
    /// reading's number and its Stop.
    pub(crate) fn begin_adb_folders_reading(&mut self, serial: &str) -> (u64, job::Cancel) {
        self.adb_folders_cancel.stop();
        self.adb_folders_cancel = job::Cancel::new();
        self.adb_asked += 1;
        self.adb_folders = Some((serial.to_string(), None));
        (self.adb_asked, self.adb_folders_cancel.clone())
    }

    /// Reads the top folders of the USB-debugging phone, unless they are read or being read. Not
    /// on test data, and not while a job reads the phone.
    fn read_adb_folders(&mut self, serial: &str) {
        let have = self.adb_folders.as_ref().is_some_and(|(s, _)| s == serial);
        if have || self.running() || self.fixture != Fixture::Real {
            return;
        }
        let (n, cancel) = self.begin_adb_folders_reading(serial);
        let asked = serial.to_string();
        let wanted = serial.to_string();
        self.later(
            move || {
                let _reading = cancel.enter();
                backup::read_folders(&phone::AdbDevice::new(asked))
            },
            move |app, r| app.take_adb_folders_answer(n, &wanted, r),
        );
    }

    /// Takes the answer of quick folder reading number `n` for `serial`; an older answer is
    /// dropped, and one stopped for a job leaves its slot empty so the list is read again.
    pub(crate) fn take_adb_folders_answer(
        &mut self,
        n: u64,
        serial: &str,
        r: Result<TopFolders, String>,
    ) {
        if n != self.adb_asked {
            return;
        }
        if self.adb_folders_cancel.stopped() {
            self.adb_folders
                .take_if(|(s, list)| s == serial && list.is_none());
            return;
        }
        if let Some((s, list @ None)) = &mut self.adb_folders
            && s == serial
        {
            *list = Some(r.and_then(|r| r));
        }
    }

    /// Reads the top folders of the phone `name` in File transfer mode with `serial`, unless
    /// they are read or being read. Not on test data, and not while a job runs: the phone takes
    /// one session.
    fn read_mtp_folders(&mut self, name: &str, serial: Option<&str>) {
        let serial = serial.map(str::to_string);
        let have = self
            .mtp_folders
            .as_ref()
            .is_some_and(|(n, s, _)| n == name && *s == serial);
        if have || self.mtp_reading || self.running() || self.fixture != Fixture::Real {
            return;
        }
        self.mtp_folders = Some((name.to_string(), serial.clone(), None));
        self.mtp_reading = true;
        let name = name.to_string();
        self.later(backup::mtp_folders, move |app, r| {
            app.take_mtp_folders_answer(&name, serial.as_deref(), r);
        });
    }

    /// Takes the answer of a File transfer folder reading for `name` and `serial`. The phone
    /// being open ends either way; a dropped list has no slot, and a late answer of another
    /// phone is not taken.
    pub(crate) fn take_mtp_folders_answer(
        &mut self,
        name: &str,
        serial: Option<&str>,
        r: Result<TopFolders, String>,
    ) {
        self.mtp_reading = false;
        if let Some((stored, stored_serial, list @ None)) = &mut self.mtp_folders
            && stored == name
            && stored_serial.as_deref() == serial
        {
            *list = Some(r.and_then(|r| r));
        }
    }

    /// What the last backup did.
    /// What the backup `s` could not save, and what may be missing from it, one line each.
    fn backup_troubles(&self, ui: &mut egui::Ui, t: &Tokens, s: &Summary) {
        let said = |ui: &mut egui::Ui, text: &str, ink: Color32| {
            ui.add(egui::Label::new(RichText::new(text).color(ink)).wrap());
        };
        if !s.errors.is_empty() {
            let them = if s.errors.len() == 1 { "it" } else { "them" };
            let list = if s.report_saved {
                " The list is in report.txt."
            } else {
                ""
            };
            let n = files(s.errors.len());
            said(
                ui,
                &format!("{n} could not be copied. Back up again to try {them} again.{list}"),
                t.error,
            );
        }
        // With no report saved, the screen is the only list of what failed.
        if !s.report_saved {
            for e in s.errors.iter().take(SHOWN_ERRORS) {
                said(ui, e, t.error);
            }
            if let Some(more) = s.errors.len().checked_sub(SHOWN_ERRORS + 1) {
                let more = count(more + 1);
                said(
                    ui,
                    &format!("…and {more} more. Copy problem list copies them all."),
                    t.muted,
                );
            }
        }
        let of = |kept: Kept| {
            let data = s.data.iter().filter(move |d| d.1 == kept);
            data.map(|d| d.0.to_lowercase()).collect::<Vec<_>>()
        };
        let refused = of(Kept::Refused);
        if !refused.is_empty() {
            said(
                ui,
                &format!("Your phone did not allow reading {}.", or_list(&refused)),
                t.error,
            );
        }
        // Data this computer could not save has its own line among the gaps.
        if !of(Kept::Partly).is_empty() {
            said(
                ui,
                "Some pictures in picture messages could not be saved. Back up again to try them again.",
                t.warning,
            );
        }
        for line in s.problems.iter().chain(&s.gaps) {
            said(ui, line, t.warning);
        }
    }

    /// Whether the backup that stopped has its password question up.
    fn backup_waits_for_password(&self) -> bool {
        self.asks_password_for(crate::events::backs_up)
    }

    /// What the last backup left to say, if anything: a clean one says it all in the bar below.
    fn backup_result(&self, ui: &mut egui::Ui, t: &Tokens) {
        let muted = |s: &str| RichText::new(s).color(t.muted);
        match &self.result {
            Some(Err(_)) if self.backup_waits_for_password() => {
                ui.add_space(16.0);
                waits_for_password(ui, t);
            }
            Some(Err(e)) => {
                ui.add_space(16.0);
                result_box(t).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        RichText::new("Backup stopped")
                            .font(semibold(16.0))
                            .color(t.error),
                    );
                    // Each error says what to do; not every one is the phone's fault.
                    ui.label(e);
                });
            }
            Some(Ok(summaries)) => {
                if !self.phones_failed.is_empty() {
                    ui.add_space(16.0);
                    result_box(t).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        // The others were backed up: this is not the whole backup stopping.
                        let title = match self.phones_failed.len() {
                            1 => "1 phone was not backed up".to_string(),
                            n => format!("{n} phones were not backed up"),
                        };
                        ui.label(RichText::new(title).font(semibold(16.0)).color(t.error));
                        for e in &self.phones_failed {
                            ui.label(e);
                        }
                    });
                }
                for s in summaries {
                    // A clean backup has said all it needs in the command bar.
                    let clean = s.errors.is_empty()
                        && s.data.iter().all(|d| d.1 == Kept::Saved)
                        && s.gaps.is_empty()
                        && s.notes.is_empty()
                        && s.problems.is_empty()
                        && s.full
                        && s.files > 0;
                    if clean {
                        continue;
                    }
                    ui.add_space(16.0);
                    result_box(t).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        let clean = problems(std::slice::from_ref(s)) == 0;
                        let how = match (clean, s.gaps.is_empty()) {
                            (true, true) => "",
                            (true, false) => ", but read this",
                            (false, _) => " with problems",
                        };
                        let title = if summaries.len() > 1 {
                            format!("{}: backup finished{how}", s.name)
                        } else {
                            format!("Backup finished{how}")
                        };
                        let ink = if how.is_empty() { t.ink } else { t.warning };
                        ui.label(RichText::new(title).font(semibold(16.0)).color(ink));
                        // What may be lost comes first; what went well, after it.
                        self.backup_troubles(ui, t, s);
                        let in_backup = files(s.files - s.errors.len().min(s.files));
                        if s.pick.files || s.pick.apps {
                            ui.label(if s.files == 0 {
                                if s.pick.files {
                                    "No files were found on the phone.".to_string()
                                } else {
                                    "No apps were found on the phone to back up.".to_string()
                                }
                            } else if s.copied == 0 && s.errors.is_empty() {
                                format!("Nothing new to copy. The backup already holds {in_backup}.")
                            } else {
                                format!("Copied {} that {} new or changed. The backup now holds {in_backup}.", files(s.copied), words::were(s.copied))
                            });
                        }
                        if s.full {
                            let mut saved: Vec<_> = s.pick.apps.then(|| "installed apps".to_string()).into_iter().collect();
                            saved.extend(s.data.iter().filter(|d| matches!(d.1, Kept::Saved | Kept::Partly)).map(|d| d.0.to_lowercase()));
                            if !saved.is_empty() {
                                ui.label(format!("Also saved: {}.", saved.join(", ")));
                                if saved.iter().any(|d| d == "contacts") {
                                    ui.label(muted(&contacts_note()));
                                }
                            }
                        } else {
                            ui.label("Apps, contacts and messages were not saved. Turn on USB debugging to include them.");
                        }
                        for note in &s.notes {
                            ui.label(note);
                        }
                        ui.add_space(4.0);
                        ui.horizontal_wrapped(|ui| {
                            // With one phone and nothing wrong, the main button opens it.
                            let main = summaries.len() == 1 && self.phase() == Phase::Done(0);
                            if !main && quiet(ui, t, "Open backup folder", true).clicked() {
                                let _ = phone::start_alone(phone::explorer().arg(&s.root));
                            }
                            if s.report_saved && quiet(ui, t, "Open report", true).clicked() {
                                let _ = phone::start_alone(phone::explorer().arg(s.root.join(backup::REPORT)));
                            }
                            if !s.errors.is_empty() {
                                copy_button(ui, t, "Copy problem list", |ctx| {
                                    ctx.copy_text(s.errors.join("\n"));
                                    true
                                });
                            }
                        });
                    });
                }
            }
            None => {}
        }
    }
}

/// Where the Linux packages put the rule that lets the person at the computer use a phone's USB
/// debugging.
#[cfg(any(target_os = "linux", test))]
const USB_RULE_INSTALLED: &str = "/usr/lib/udev/rules.d/70-phone-backup.rules";

/// That rule, as packaging/linux/70-phone-backup.rules holds it.
#[cfg(any(target_os = "linux", test))]
const USB_RULE: &str = r#"SUBSYSTEM=="usb", ENV{DEVTYPE}=="usb_device", ENV{ID_USB_INTERFACES}=="*:ff4201:*", TAG+="uaccess""#;

/// One command that adds [`USB_RULE`] by hand, for a copy of the app not installed from its
/// package, and has the system read it.
#[cfg(any(target_os = "linux", test))]
fn usb_rule_command() -> String {
    format!(
        "echo '{USB_RULE}' | sudo tee /etc/udev/rules.d/70-phone-backup.rules > /dev/null && sudo udevadm control --reload-rules"
    )
}

/// What to do about a phone plugged in with USB debugging on that this user may not open
/// ("no permissions", Linux). With the package's rule in place, the phone was plugged in before
/// it, or the user is not the one at the computer; without it, the rule is added by hand.
fn no_usb_access(ui: &mut egui::Ui, t: &Tokens) {
    let said = |ui: &mut egui::Ui, text: &str| {
        ui.add(egui::Label::new(RichText::new(text).color(t.error)).wrap());
    };
    #[cfg(target_os = "linux")]
    if Path::new(USB_RULE_INSTALLED).exists() {
        said(
            ui,
            "A phone is plugged in with USB debugging on, but this computer does not let you use it yet. Unplug the phone and plug it in again. Still nothing? Sign in at the computer itself: the rule that lets you use it works only for the person sitting at it, not for one signed in from afar.",
        );
    } else {
        said(
            ui,
            "A phone is plugged in with USB debugging on, but this computer does not let you use it yet. To allow it, run this in a terminal, then unplug the phone and plug it in again:",
        );
        let command = usb_rule_command();
        ui.add(
            egui::Label::new(RichText::new(&command).monospace())
                .selectable(true)
                .wrap(),
        );
        copy_button(ui, t, "Copy command", |ctx| {
            ctx.copy_text(command);
            true
        });
    }
    #[cfg(not(target_os = "linux"))]
    {
        said(
            ui,
            "A phone is plugged in with USB debugging on, but this computer does not let you use it yet. Install Phone Backup from its package, which adds the rule for that, then unplug the phone and plug it in again.",
        );
        ui.hyperlink_to(
            "Add the rule by hand",
            concat!(
                env!("CARGO_PKG_REPOSITORY"),
                "/blob/main/packaging/linux/README.md"
            ),
        );
    }
}
/// The name a backup's speed is kept under: the connection, then the phone model.
fn speed_key(way: estimate::Way, model: &str) -> String {
    format!("{} {model}", way.key())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::on_screen::{NORMAL, SMALLEST, Window};

    #[test]
    fn the_usb_rule_shown_is_the_one_the_package_installs() {
        let file = include_str!("../../../packaging/linux/70-phone-backup.rules");
        let rules: Vec<&str> = file
            .lines()
            .filter(|l| !l.trim().is_empty() && !l.starts_with('#'))
            .collect();
        assert_eq!(rules, [USB_RULE]);
        assert!(USB_RULE_INSTALLED.ends_with("/70-phone-backup.rules"));
        // The packages' README gives the same command for adding it by hand.
        let readme = include_str!("../../../packaging/linux/README.md");
        assert!(readme.contains(&usb_rule_command()), "{readme}");
        assert!(!USB_RULE.contains('\''));
    }

    #[test]
    fn checking_contents_over_file_transfer_says_every_file_is_downloaded_again() {
        assert!(check_contents_note(true).ends_with("every file is downloaded again."));
        assert!(check_contents_note(false).ends_with("every file is read again."));
    }

    fn settled(kind: usize, kept: Kept, gap: bool) -> backup::Settled {
        backup::Settled { kind, kept, gap }
    }

    #[test]
    fn a_refused_kind_loses_its_tick_and_reads_not_saved() {
        let mut app = r58m_app();
        app.job = Job::Backup;
        app.settled = vec![
            settled(0, Kept::Saved, false),
            settled(3, Kept::Refused, false),
        ];
        app.result = Some(Ok(vec![backed_up(true)]));

        let said = |app: &App, kind| {
            let tile = PERSONAL_TILES.iter().position(|k| *k == kind).unwrap();
            app.tile_outcome(FIRST_PERSONAL + tile, &app.pick, app.phase(), None)
        };

        assert_eq!(said(&app, 0), Some(("Saved".into(), true)));
        assert_eq!(said(&app, 3), Some(("Not saved".into(), false)));
    }

    #[test]
    fn what_was_saved_before_stop_reads_copied_and_the_rest_loses_its_tick() {
        let mut app = r58m_app();
        app.job = Job::Backup;
        app.settled = (0..4).map(|k| settled(k, Kept::Saved, false)).collect();
        app.moved = Some(([5_000, 2_000, 0, 0, 0, 0], [5_000, 8_000, 0, 9_000, 0, 0]));
        app.result = Some(Err(job::JobError::Stopped.into()));

        let outcome = |i| {
            app.tile_outcome(i, &app.pick, Phase::Stopped, None)
                .unwrap()
        };

        assert_eq!(outcome(FIRST_PERSONAL), ("Saved".into(), true));
        assert_eq!(outcome(0), ("Copied".into(), true));
        assert_eq!(outcome(1), ("2 of 8 KB".into(), false));
        assert_eq!(outcome(3), ("Not copied".into(), false));
    }

    #[test]
    fn messages_the_phone_may_have_hidden_are_said_in_the_bar_and_first_on_the_page() {
        let mut app = r58m_app();
        app.job = Job::Backup;
        app.tab = Tab::Backup;
        app.settled = vec![settled(3, Kept::Saved, true)];
        let mut s = backed_up(true);
        s.gaps = vec!["Some messages may be missing.".into()];
        s.data = vec![("Messages", Kept::Saved)];
        app.result = Some(Ok(vec![s]));

        let window = Window::of(&mut app, NORMAL);

        assert!(window.sees("Finished, but read this"));
        assert!(window.sees("Some messages may be missing."));
        assert!(window.find("May miss some").is_some());
        for claim in ["Backed up", "No errors"] {
            assert!(window.find(claim).is_none(), "{claim}");
        }
    }

    #[test]
    fn after_a_backup_with_a_problem_one_press_tries_again() {
        let mut app = r58m_app();
        app.job = Job::Backup;
        app.tab = Tab::Backup;
        let mut s = backed_up(true);
        s.errors = vec!["DCIM/a.jpg".into()];
        app.result = Some(Ok(vec![s]));

        let window = Window::of(&mut app, NORMAL);

        assert!(window.control("Try again").is_some_and(|b| !b.off));
        assert!(window.control("Open backup folder").is_some());
    }

    #[test]
    fn choosing_other_things_after_a_backup_makes_the_page_ready_again() {
        let mut app = r58m_app();
        app.job = Job::Backup;
        app.tab = Tab::Backup;
        app.result = Some(Ok(vec![backed_up(true)]));
        let mut window = Window::of(&mut app, vec2(960.0, 1600.0));
        assert!(window.control("Open folder").is_some());
        let before = app.pick.kinds;

        window.press(&mut app, "Photos");

        assert_ne!(app.pick.kinds, before);
        assert!(app.result.is_none());
        assert!(window.control("Back up now").is_some());
    }

    #[test]
    fn a_phone_plugged_in_but_not_ready_never_reads_no_phone_yet() {
        for (phone, said) in [
            (Phone::Stuck, NOT_READY),
            (Phone::NoPermission, NOT_READY),
            (Phone::Unauthorized, "Tap Allow on your phone"),
        ] {
            for tab in [Tab::Backup, Tab::Restore] {
                let mut app = r58m_app();
                app.tab = tab;
                app.phones = Some(vec![phone.clone()]);

                let window = Window::of(&mut app, NORMAL);

                assert!(window.sees(said), "{said}");
                assert!(window.find("No phone yet").is_none(), "{said}");
            }
        }
    }

    #[test]
    fn press_check_again_has_its_button_beside_it() {
        let mut app = r58m_app();
        app.tab = Tab::Backup;
        app.phones = Some(Vec::new());
        app.adb = phone::AdbState::TooSlow;

        let window = Window::of(&mut app, vec2(960.0, 1600.0));

        assert!(window.find("Press Check again").is_some());
        assert!(window.control("Check again").is_some_and(|b| !b.off));
    }

    #[test]
    fn a_screen_reader_hears_each_choices_small_line_and_how_the_backup_ended() {
        let mut app = r58m_app();
        app.job = Job::Backup;
        app.tab = Tab::Backup;
        let window = Window::of(&mut app, NORMAL);
        let messages = window.control("Messages").unwrap();
        assert!(
            messages.label.len() > "Messages. ".len(),
            "{}",
            messages.label
        );
        assert!(!window.reads_out("Ready"));

        app.result = Some(Ok(vec![backed_up(true)]));
        let window = Window::of(&mut app, NORMAL);
        assert!(window.reads_out("Backup finished"));
    }

    #[test]
    fn a_short_window_shows_what_to_back_up_and_not_the_picture() {
        let mut app = r58m_app();
        app.tab = Tab::Backup;

        let window = Window::of(&mut app, SMALLEST);

        for name in ["Photos", "Videos", "Music", "Documents"] {
            assert!(window.sees(name), "{name}");
        }
        assert!(app.bar_h < SMALLEST.y / 5.0, "{}", app.bar_h);
    }

    #[test]
    fn the_transfer_cable_stays_in_its_frame_and_on_the_page() {
        let app = r58m_app();
        let frame = Rect::from_min_max(pos2(20.0, 20.0), pos2(200.0, 400.0));
        let page = Rect::from_min_max(pos2(0.0, 100.0), pos2(300.0, 300.0));
        let ctx = egui::Context::default();

        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.set_clip_rect(page);
            let cord = Cord {
                id: "transfer",
                a: pos2(40.0, 40.0),
                b: pos2(40.0, 380.0),
                loose: pos2(60.0, 200.0),
                sag: 14.0,
                phase: Phase::Idle,
                connected: true,
                phone_at_b: false,
                coil: Some(frame),
            };
            app.cable(ui, &tokens(false), cord);
        });
        out.textures_delta.clear();

        assert!(!out.shapes.is_empty());
        for drawn in &out.shapes {
            assert!(frame.intersect(page).contains_rect(drawn.clip_rect));
        }
    }

    #[test]
    fn the_ten_choices_stand_in_two_rows_of_five() {
        let mut app = r58m_app();
        app.tab = Tab::Backup;

        let window = Window::in_own_fonts(&mut app, NORMAL);

        let row = |name| window.control(name).unwrap().at.top();
        for name in ["Videos", "Music", "Documents", "Other files"] {
            assert_eq!(row(name), row("Photos"), "{name}");
        }
        for name in ["Contacts", "Call history", "Messages", "Calendar"] {
            assert_eq!(row(name), row("Apps"), "{name}");
        }
    }

    #[test]
    fn how_much_of_a_kind_is_copied_is_never_cut() {
        let mut app = r58m_app();
        app.tab = Tab::Backup;
        app.job = Job::Backup;
        app.moved = Some((
            [199_900_000_000, 0, 0, 0, 0, 0],
            [256_400_000_000, 0, 0, 0, 0, 0],
        ));
        app.result = Some(Err(job::JobError::Stopped.into()));

        let window = Window::in_own_fonts(&mut app, NORMAL);

        assert!(!window.find("199 of 256 GB").unwrap().cut);
    }

    #[test]
    fn with_single_files_picked_no_kind_looks_ticked() {
        let mut app = r58m_app();
        app.tab = Tab::Backup;
        app.pick.only = Arc::new(BTreeSet::from(["/sdcard/DCIM/a.jpg".to_string()]));
        let mut window = Window::of(&mut app, NORMAL);

        assert!(!window.control("Photos").unwrap().ticked);
        assert!(window.control("Contacts").unwrap().ticked);
        assert!(window.find("Only 1 picked file.").is_some());

        // A kind clicked is backed up in their place.
        window.press(&mut app, "Videos");
        assert!(app.pick.only.is_empty());
        assert!(window.control("Videos").unwrap().ticked);
        assert!(!window.control("Photos").unwrap().ticked);
    }

    #[test]
    fn the_backup_folder_has_one_button() {
        let mut app = r58m_app();
        app.job = Job::Backup;
        app.tab = Tab::Backup;
        app.result = Some(Ok(vec![backed_up(true)]));
        let window = Window::of(&mut app, NORMAL);

        assert!(window.control("Open folder").is_some());
        assert!(window.control("Open backup folder").is_none());
    }

    #[test]
    fn a_button_that_copies_says_copied() {
        let mut app = r58m_app();
        app.job = Job::Backup;
        app.tab = Tab::Backup;
        let mut s = backed_up(true);
        s.errors = vec!["DCIM/a.jpg".into()];
        app.result = Some(Ok(vec![s]));
        let mut window = Window::of(&mut app, NORMAL);

        window.press(&mut app, "Copy problem list");
        assert!(window.control("Copied").is_some());

        // Two seconds later it can be pressed again.
        window.settle(&mut app);
        window.settle(&mut app);
        assert!(window.control("Copy problem list").is_some());
    }

    #[test]
    fn a_backup_that_asks_for_the_password_waits_and_did_not_stop() {
        let mut app = r58m_app();
        app.job = Job::Backup;
        app.tab = Tab::Backup;
        app.result = Some(Err("The backup is locked.".into()));
        app.show_ask(Ask::unlock(
            "Galaxy_R58M".into(),
            Some(Rerun::Job(Job::Backup)),
        ));
        let window = Window::of(&mut app, NORMAL);

        assert!(window.sees(WAITS_FOR_PASSWORD));
        assert!(window.sees("Password for Galaxy"));
        assert!(!window.sees("Backup stopped"));
        assert!(!window.sees("Not copied") && !window.sees("Not saved"));
    }

    /// A backup of 9 files that went well.
    fn backed_up(full: bool) -> Summary {
        Summary {
            name: "Phone".into(),
            root: PathBuf::new(),
            files: 9,
            copied: 9,
            errors: vec![],
            data: vec![],
            gaps: vec![],
            notes: vec![],
            problems: vec![],
            full,
            pick: Pick::default(),
            report_saved: true,
        }
    }

    #[test]
    fn the_contacts_note_names_the_file_as_this_system_writes_paths() {
        let note = contacts_note();

        #[cfg(windows)]
        assert!(
            note.starts_with(r"Contacts are in data\contacts.vcf,"),
            "{note}"
        );
        #[cfg(not(windows))]
        assert!(
            note.starts_with("Contacts are in data/contacts.vcf,"),
            "{note}"
        );
    }

    /// The files and apps bytes a backup folder holds in `estimating`.
    type EstimateHeld<'a> = Option<(&'a [(&'a str, u64)], Option<u64>)>;

    /// A fresh window with the one USB-debugging phone `R58M`, a Galaxy A14.
    fn r58m_app() -> App {
        let mut app = App::with(
            egui::Context::default(),
            crate::prefs::Prefs::from_kv(|_| None, std::env::temp_dir()),
        );
        app.phones = Some(vec![Phone::Adb {
            serial: "R58M".into(),
            model: "Galaxy A14".into(),
            wifi: false,
            battery: None,
            level: None,
            charging: None,
            form: phone::Form::Phone,
        }]);
        app
    }

    /// The window with one phone plugged in by USB, its sizes (`on_phone` files and `apps`
    /// bytes) read, and its backup folder read: `held` lists what that folder holds (its files
    /// and apps bytes, None apps when the apps folder could not be read), None for a phone never
    /// backed up there.
    fn estimating(on_phone: &[(&str, u64)], apps: u64, held: EstimateHeld<'_>) -> App {
        let mut app = r58m_app();
        let list = on_phone.iter().map(|(r, b)| (r.to_string(), *b)).collect();
        app.sizes = Some((
            "R58M".into(),
            Some(Measured {
                files: Some(Arc::new(list)),
                apps,
            }),
        ));
        let held = held.map(|(files, apps)| {
            let mut h = estimate::Held::new();
            for (rel, size) in files {
                h.entry(rel.to_string()).or_default().insert(*size);
            }
            (
                app.dest.join("Galaxy A14_R58M"),
                Some(Some(Arc::new(h))),
                Some(apps),
            )
        });
        app.held = Some(("R58M".into(), app.dest.clone(), Some(Ok(held))));
        app
    }

    fn only_contacts_pick() -> Pick {
        Pick {
            files: false,
            apps: false,
            data: true,
            kinds: [false; 5],
            personal: [true, false, false, false],
            ..Pick::default()
        }
    }

    fn only_photos_pick() -> Pick {
        Pick {
            files: true,
            apps: false,
            data: false,
            kinds: [true, false, false, false, false],
            personal: [false; 4],
            ..Pick::default()
        }
    }

    const GB: u64 = 1_000_000_000;

    #[test]
    fn the_estimate_counts_what_is_new_and_the_time_over_the_cable() {
        let mut app = estimating(
            &[("DCIM/old.jpg", 5 * GB), ("DCIM/new.mp4", 12 * GB)],
            0,
            Some((&[("DCIM/old.jpg", 5 * GB)], Some(0))),
        );

        let (line, warning) = app.estimate(true, false).unwrap();

        // 12 GB at the careful USB guess of 20 MB a second.
        assert_eq!(
            line,
            "About 12.0 GB new since the last backup, about 10 minutes over this cable."
        );
        assert_eq!(warning, None);
    }

    #[test]
    fn what_is_new_is_worked_out_again_only_when_the_files_or_the_choices_change() {
        let on_phone = [("DCIM/old.jpg", 5 * GB), ("DCIM/new.mp4", 12 * GB)];
        let mut app = estimating(&on_phone, 0, Some((&[("DCIM/old.jpg", 5 * GB)], Some(0))));
        let new = |app: &mut App| {
            app.estimate(true, false).unwrap();
            app.fresh.as_ref().unwrap().new.bytes
        };
        assert_eq!(new(&mut app), 12 * GB);

        // Marked, so a sum worked out again shows.
        app.fresh.as_mut().unwrap().new.bytes = GB;
        assert_eq!(new(&mut app), GB, "nothing changed");

        app.pick.kinds[1] = false;
        assert_eq!(new(&mut app), 0, "videos are not picked any more");
        app.pick.kinds[1] = true;
        assert_eq!(new(&mut app), 12 * GB, "and picked again");

        // The same files, read from the phone once more: another list, looked through again.
        app.fresh.as_mut().unwrap().new.bytes = GB;
        let again = estimating(&on_phone, 0, None);
        app.sizes = again.sizes;
        assert_eq!(new(&mut app), 12 * GB, "the phone was read again");

        // What the backup holds is gone, as when another folder is chosen for the backups.
        app.held = again
            .held
            .map(|(serial, _, held)| (serial, app.dest.clone(), held));
        assert_eq!(new(&mut app), 17 * GB, "a first backup copies everything");
        app.fresh.as_mut().unwrap().new.bytes = GB;
        assert_eq!(
            new(&mut app),
            GB,
            "nothing changed before a first backup either"
        );
    }

    #[test]
    fn the_estimate_uses_the_speed_this_phone_reached_before() {
        let mut app = estimating(&[("DCIM/new.mp4", 12 * GB)], 0, None);
        app.speeds
            .insert(speed_key(estimate::Way::Usb, "Galaxy A14"), 40_000_000);

        let (line, _) = app.estimate(true, false).unwrap();

        assert_eq!(
            line,
            "About 12.0 GB to copy, about 5 minutes over this cable."
        );
    }

    #[test]
    fn a_backup_that_leaves_the_drive_nearly_full_is_warned_about() {
        let mut app = estimating(&[("DCIM/new.mp4", 40 * GB)], 0, None);
        let dest = app.dest.clone();
        app.free = Some((dest.clone(), Some(45 * GB), Instant::now(), false));
        app.drive_size = Some((dest, 500 * GB));

        let (_, warning) = app.estimate(true, false).unwrap();

        assert!(
            warning
                .unwrap()
                .contains("only 5.0 GB free after this backup")
        );
    }

    #[test]
    fn apps_ticked_for_the_first_time_are_counted_in_the_line_and_room_warning() {
        let mut app = estimating(
            &[("DCIM/old.jpg", 5 * GB)],
            10 * GB,
            Some((&[("DCIM/old.jpg", 5 * GB)], Some(0))),
        );
        let dest = app.dest.clone();
        app.free = Some((dest.clone(), Some(5 * GB), Instant::now(), false));
        app.drive_size = Some((dest, 500 * GB));

        let (line, warning) = app.estimate(true, true).unwrap();

        assert_eq!(
            line,
            "About 10.0 GB new since the last backup, about 9 minutes over this cable."
        );
        assert!(
            warning
                .unwrap()
                .contains("needs about 10.0 GB, but only 5.0 GB is free"),
            "the apps are part of the room warning"
        );
    }

    #[test]
    fn half_the_apps_in_the_backup_leaves_the_rest_to_copy() {
        let mut app = estimating(
            &[("DCIM/a.jpg", GB)],
            10 * GB,
            Some((&[("DCIM/a.jpg", GB)], Some(5 * GB))),
        );

        let (line, warning) = app.estimate(true, true).unwrap();

        assert_eq!(
            line,
            "About 5.0 GB new since the last backup, about 5 minutes over this cable."
        );
        assert_eq!(warning, None);
    }

    #[test]
    fn all_apps_in_the_backup_say_new_or_updated_ones_are_copied() {
        let files = [("DCIM/a.jpg", GB)];
        let mut app = estimating(&files, 10 * GB, Some((&files[..], Some(10 * GB))));

        assert_eq!(
            app.estimate(true, true).unwrap().0,
            "No new photos or files since the last backup. Any new or updated apps will be copied."
        );
        assert_eq!(
            app.estimate(false, true).unwrap().0,
            "Any apps new or updated since the last backup will be copied."
        );
        assert_eq!(
            app.estimate(true, false).unwrap().0,
            "Nothing new since the last backup."
        );
    }

    #[test]
    fn a_first_backup_counts_files_and_apps_as_before() {
        let mut app = estimating(&[("DCIM/a.jpg", 4 * GB)], 8 * GB, None);

        let (line, warning) = app.estimate(true, true).unwrap();

        assert_eq!(
            line,
            "About 12.0 GB to copy, about 10 minutes over this cable."
        );
        assert_eq!(warning, None);
    }

    #[test]
    fn only_a_phone_backed_up_here_before_offers_to_back_itself_up() {
        let page = |app: &mut App| drawn_text(app, |app, ui, t| _ = app.backup_tab(ui, t));
        let mut before = estimating(&[("DCIM/a.jpg", GB)], 0, Some((&[], Some(0))));
        let mut never = estimating(&[("DCIM/a.jpg", GB)], 0, None);

        let shown = page(&mut before);
        assert!(shown.contains(AUTO_SWITCH) && shown.contains(AUTO_WHEN));
        assert!(!page(&mut never).contains(AUTO_SWITCH));
    }

    #[test]
    fn the_ten_choices_stay_in_two_rows_once_a_phone_can_back_itself_up() {
        let mut app = estimating(&[("DCIM/a.jpg", GB)], 0, Some((&[], Some(0))));

        let window = Window::in_own_fonts(&mut app, NORMAL);

        assert!(window.sees(AUTO_SWITCH));
        let across = |label| window.control(label).unwrap().at.top();
        assert_eq!(across("Photos"), across("Other files"));
        assert!(window.find(AUTO_WHEN).unwrap().in_sight());
    }

    #[test]
    fn a_backup_by_itself_with_a_password_says_it_waits_for_it() {
        let dir = tempfile::tempdir().unwrap();
        password::set_password(dir.path(), "password", password::Scope::Data).unwrap();
        let mut app = r58m_app();

        assert!(!app.auto_password(dir.path()), "not looked at yet");
        let found = app.rx.recv_timeout(Duration::from_secs(30)).unwrap();
        app.on_event(found);

        assert!(app.auto_password(dir.path()));
        password::forget(dir.path());
    }

    #[test]
    fn what_became_of_a_plug_in_shows_on_the_page() {
        let mut app = estimating(&[("DCIM/a.jpg", GB)], 0, Some((&[], Some(0))));
        let said =
            "Galaxy A14 already backed up by itself today. Press Back up now for another backup.";
        app.auto_said = Some(said.into());

        let text = drawn_text(&mut app, |app, ui, t| _ = app.backup_tab(ui, t));

        assert!(text.contains(said), "{text}");
    }

    #[test]
    fn no_estimate_while_the_backup_folder_is_still_being_read() {
        let mut app = estimating(&[("DCIM/new.mp4", GB)], 0, None);
        app.held = Some(("R58M".into(), app.dest.clone(), None));

        assert_eq!(app.estimate(true, false), None);
    }

    #[test]
    fn no_estimate_with_apps_picked_when_the_apps_folder_cannot_be_read() {
        let mut app = estimating(&[("DCIM/a.jpg", GB)], 10 * GB, Some((&[], None)));

        assert_eq!(app.estimate(true, true), None);
        assert_eq!(
            app.estimate(true, false).unwrap().0,
            "About 1.0 GB new since the last backup, under a minute over this cable."
        );
        assert_eq!(app.auto_folder(), Some(app.dest.join("Galaxy A14_R58M")));
    }

    #[test]
    fn no_estimate_with_files_picked_when_the_backup_files_cannot_be_read() {
        let mut app = estimating(&[("DCIM/a.jpg", GB)], 10 * GB, Some((&[], Some(10 * GB))));
        if let Some((_, _, Some(Ok(Some((_, files, _)))))) = &mut app.held {
            *files = Some(None);
        }

        assert_eq!(app.estimate(true, false), None);
        assert_eq!(app.estimate(true, true), None);
        assert_eq!(
            app.estimate(false, true).unwrap().0,
            "Any apps new or updated since the last backup will be copied."
        );
        assert_eq!(app.auto_folder(), Some(app.dest.join("Galaxy A14_R58M")));
    }

    #[test]
    fn measure_asks_only_for_what_is_ticked_or_needed_by_the_choose_window() {
        let mut app = estimating(&[], 0, None);
        app.sizes = None;

        app.pick = only_contacts_pick();
        assert_eq!(app.sizes_to_read("R58M"), None, "contacts alone");

        app.pick.files = false;
        app.pick.kinds = [false; 5];
        app.pick.apps = true;
        app.pick.data = false;
        assert_eq!(app.sizes_to_read("R58M"), Some(false), "apps alone");

        app.pick = only_photos_pick();
        assert_eq!(app.sizes_to_read("R58M"), Some(true), "a type ticked");

        app.pick.files = false;
        app.pick.kinds = [false; 5];
        app.pick.only = Arc::new(["DCIM/a.jpg".into()].into());
        assert_eq!(
            app.sizes_to_read("R58M"),
            Some(true),
            "single files with files off"
        );

        app.pick.only = Arc::default();
        app.choosing = true;
        assert_eq!(
            app.sizes_to_read("R58M"),
            Some(true),
            "the choose window with everything off"
        );
    }

    #[test]
    fn the_sizes_are_kept_with_the_very_set_of_files_picked_by_hand() {
        let mut app = estimating(&[("DCIM/a.jpg", GB), ("DCIM/b.jpg", GB)], 0, None);
        app.pick.only = Arc::new(["DCIM/a.jpg".into()].into());

        app.measured().unwrap();

        let (kept, tally) = app.tally.as_ref().unwrap();
        assert!(Arc::ptr_eq(&kept.only, &app.pick.only));
        assert_eq!(tally.count, 1);
    }

    #[test]
    fn sizes_without_files_are_not_shown_as_zero_and_ticking_a_type_reads_files_once() {
        let mut app = estimating(&[], 0, None);
        app.sizes = None;
        app.pick = Pick {
            files: false,
            apps: true,
            data: false,
            kinds: [false; 5],
            ..Pick::default()
        };
        let (n, _) = app.begin_sizes_reading("R58M");
        let apps = 5 * GB;
        app.take_sizes_answer(
            n,
            "R58M",
            app.job_id,
            Some(Ok(Measured { files: None, apps })),
        );

        let (shown_apps, tally) = app.measured().unwrap();
        assert_eq!(shown_apps, apps, "the apps size is known");
        assert!(tally.is_none(), "no file sizes are pretended");
        app.held = Some(("R58M".into(), app.dest.clone(), Some(Ok(None))));
        app.cable = Some(("R58M".into(), None));
        let text = drawn_text(&mut app, |app, ui, t| _ = app.backup_tab(ui, t));
        assert!(!text.contains("None found"), "{text}");

        app.pick.files = true;
        app.pick.kinds[0] = true;
        assert_eq!(app.sizes_to_read("R58M"), Some(true));
        let (n, _) = app.begin_sizes_reading("R58M");
        assert_eq!(
            app.sizes_to_read("R58M"),
            None,
            "the reading is started once"
        );
        let text = drawn_text(&mut app, |app, ui, t| _ = app.backup_tab(ui, t));
        assert!(!text.contains("None found"), "{text}");

        app.take_sizes_answer(
            n,
            "R58M",
            app.job_id,
            Some(Ok(Measured {
                files: Some(vec![("DCIM/a.jpg".into(), 2 * GB)].into()),
                apps,
            })),
        );
        let (shown_apps, tally) = app.measured().unwrap();
        assert_eq!(shown_apps, apps);
        assert_eq!(tally.unwrap().kinds[0].0, 2 * GB);
    }

    #[test]
    fn the_error_of_a_measuring_is_hidden_with_only_contacts_and_shown_with_photos() {
        let mut app = estimating(&[], 0, None);
        app.sizes = None;
        app.sizes_err = Some((
            "R58M".into(),
            "The sizes on the phone could not be read.".into(),
        ));

        app.pick = only_contacts_pick();
        assert_eq!(app.sizes_problem(1, false), None);

        app.pick = only_photos_pick();
        assert!(
            app.sizes_problem(1, false)
                .unwrap()
                .contains("could not be read")
        );
    }

    #[test]
    fn with_only_contacts_the_folder_is_known_and_ticking_photos_brings_the_estimate() {
        let mut app = estimating(&[("DCIM/a.jpg", 2 * GB)], 0, None);
        let root = app.dest.join("Galaxy A14_R58M");
        app.held = Some((
            "R58M".into(),
            app.dest.clone(),
            Some(Ok(Some((root.clone(), None, None)))),
        ));
        app.pick = only_contacts_pick();

        assert_eq!(app.auto_folder(), Some(root.clone()));
        assert_eq!(app.estimate(false, false), None);
        assert_eq!(app.held_to_read("R58M"), None, "nothing to walk yet");

        app.pick = only_photos_pick();
        assert_eq!(app.held_to_read("R58M"), Some((true, false)));
        app.read_held();
        assert_eq!(app.held_to_read("R58M"), None, "read only once");
        assert_eq!(
            app.auto_folder(),
            Some(root.clone()),
            "the folder stays known while its files are read"
        );
        assert_eq!(app.estimate(true, false), None, "no estimate without them");
        let n = app.held_asked;
        app.take_held_answer(
            n,
            "R58M",
            &app.dest.clone(),
            Ok(Some((root.clone(), Some(None), None))),
        );
        assert_eq!(
            app.held_to_read("R58M"),
            None,
            "files that could not be read are not read again and again"
        );

        app.held = Some((
            "R58M".into(),
            app.dest.clone(),
            Some(Ok(Some((root, Some(Some(Arc::default())), None)))),
        ));
        let (line, _) = app.estimate(true, false).unwrap();
        assert!(line.contains("2.0 GB"), "{line}");
        app.pick.apps = true;
        assert_eq!(
            app.held_to_read("R58M"),
            Some((false, true)),
            "only the missing apps are read"
        );
    }

    #[test]
    fn ticking_a_type_during_the_look_at_a_plug_in_does_not_end_the_look() {
        let mut app = estimating(&[], 0, None);
        app.sizes = Some((
            "R58M".into(),
            Some(Measured {
                files: None,
                apps: GB,
            }),
        ));
        // The look reads the sizes for a backup by itself.
        let (look, cancel) = app.begin_sizes_reading("R58M");

        app.pick = only_photos_pick();
        app.measure();

        assert!(!cancel.stopped(), "the look goes on");
        assert_eq!(app.sizes_asked, look, "its answer still counts");
    }

    #[test]
    fn an_answer_without_files_after_a_type_was_ticked_reads_the_files_next() {
        let mut app = estimating(&[], 0, None);
        app.sizes = None;
        app.pick.apps = true;
        let (n, _) = app.begin_sizes_reading("R58M");
        app.pick = only_photos_pick();
        assert_eq!(app.sizes_to_read("R58M"), None, "one reading at a time");

        let answer = Measured {
            files: None,
            apps: GB,
        };
        app.take_sizes_answer(n, "R58M", app.job_id, Some(Ok(answer)));

        assert_eq!(app.sizes_to_read("R58M"), Some(true));
    }

    #[test]
    fn unticking_tiles_neither_cancels_nor_restarts_a_reading_under_way() {
        let mut app = estimating(&[], 0, None);
        app.sizes = None;
        app.pick = only_photos_pick();
        let (n, cancel) = app.begin_sizes_reading("R58M");

        app.pick = only_contacts_pick();
        app.measure();
        assert!(!cancel.stopped());
        assert_eq!(app.sizes_asked, n);

        app.pick = only_photos_pick();
        app.measure();
        assert!(!cancel.stopped());
        assert_eq!(app.sizes_asked, n, "ticking again does not read twice");
    }

    #[test]
    fn an_older_held_answer_does_not_replace_a_newer_one() {
        let mut app = estimating(&[], 0, None);
        app.held = Some(("R58M".into(), app.dest.clone(), None));
        app.held_asked += 1;
        let old = app.held_asked;
        app.held_asked += 1;
        let new = app.held_asked;
        let root = app.dest.join("Galaxy A14_R58M");

        app.take_held_answer(
            old,
            "R58M",
            &app.dest.clone(),
            Ok(Some((root.clone(), None, None))),
        );
        assert!(matches!(&app.held, Some((_, _, None))));

        app.take_held_answer(new, "R58M", &app.dest.clone(), Ok(Some((root, None, None))));
        assert!(matches!(
            &app.held,
            Some((_, _, Some(Ok(Some((_, None, None))))))
        ));
    }

    #[test]
    fn with_only_contacts_the_page_shows_no_estimate_but_keeps_the_drive_and_room_words() {
        let mut app = estimating(&[("DCIM/a.jpg", 2 * GB)], 0, None);
        let root = app.dest.join("Galaxy A14_R58M");
        app.held = Some((
            "R58M".into(),
            app.dest.clone(),
            Some(Ok(Some((root, Some(Some(Arc::default())), None)))),
        ));
        app.pick = only_contacts_pick();
        app.cable = Some(("R58M".into(), None));
        let dest = app.dest.clone();
        app.free = Some((dest.clone(), Some(5 * GB), Instant::now(), false));
        app.drive_failing = Some(DriveFailing {
            dest,
            answer: Some(true),
            at: Instant::now(),
            asking: false,
            again: false,
        });

        let text = drawn_text(&mut app, |app, ui, t| _ = app.backup_tab(ui, t));

        assert!(!text.contains("new since the last backup"), "{text}");
        assert!(!text.contains("to copy"), "{text}");
        assert!(text.contains(DRIVE_FAILING), "{text}");
        assert!(text.contains("5.0 GB free on "), "{text}");
    }

    #[test]
    fn a_long_backup_of_one_phone_teaches_its_speed() {
        let mut app = r58m_app();
        let mut done = backed_up(true);
        done.name = "Galaxy A14".into();
        app.tiles = Some(([3 * GB, 0, 0, 0, 0, GB], [3 * GB, 0, 0, 0, 0, GB]));
        app.timed = true;
        app.progress_from = Instant::now() - Duration::from_secs(100);

        app.learn_speed(&[done]);

        let speed = app.speeds[&speed_key(estimate::Way::Usb, "Galaxy A14")];
        // 4 GB in a little over 100 seconds.
        assert!((39_000_000..=40_000_000).contains(&speed), "{speed}");
    }

    #[test]
    fn a_long_backup_through_events_teaches_the_same_speed() {
        use crate::jobs::{End, Event};
        let mut app = r58m_app();
        assert!(app.begin(Job::Backup));
        let id = app.job_id;
        let all = [3 * GB, 0, 0, 0, 0, GB];
        let progress = |done| Msg::Progress {
            done,
            total: 9,
            now: String::new(),
        };
        app.on_event(Event::Msg(id, Msg::Tiles([0; 6], all)));
        app.on_event(Event::Msg(id, progress(0)));
        // Nothing after the first count may start this clock again.
        app.progress_from -= Duration::from_secs(100);
        app.on_event(Event::Msg(id, progress(5)));
        app.on_event(Event::Msg(id, Msg::Tiles(all, all)));
        app.on_event(Event::Msg(id, progress(9)));
        let mut done = backed_up(true);
        done.name = "Galaxy A14".into();

        app.on_event(Event::End(id, End::Backup(vec![done], vec![])));

        let speed = app.speeds[&speed_key(estimate::Way::Usb, "Galaxy A14")];
        assert!((39_000_000..=40_000_000).contains(&speed), "{speed}");
    }

    #[test]
    fn the_room_on_a_slow_drive_is_asked_once_at_a_time() {
        let mut app = App::with(
            egui::Context::default(),
            crate::prefs::Prefs::from_kv(|_| None, std::env::temp_dir()),
        );
        let long_ago = Instant::now() - FREE_AGAIN * 2;
        let dest = app.dest.clone();

        // Still waiting for the answer to the last question: no second one.
        app.free = Some((dest.clone(), Some(5), long_ago, true));
        assert_eq!(app.free_space(), Some(5));
        assert_eq!(
            app.free.as_ref().map(|f| (f.2, f.3)),
            Some((long_ago, true))
        );

        // Answered a while ago: asked again, the last reading shown meanwhile.
        app.free = Some((dest, Some(5), long_ago, false));
        assert_eq!(app.free_space(), Some(5));
        assert!(app.free.as_ref().is_some_and(|f| f.2 > long_ago && f.3));
    }

    #[test]
    fn an_absent_drive_is_asked_again_after_the_wait_and_not_while_a_question_is_under_way() {
        let mut app = App::with(
            egui::Context::default(),
            crate::prefs::Prefs::from_kv(|_| None, std::env::temp_dir()),
        );
        let dest = app.dest.clone();
        let state = |answer, at, asking| {
            Some(DriveFailing {
                dest: dest.clone(),
                answer,
                at,
                asking,
                again: false,
            })
        };

        // Answered absent just now: not asked again before the wait.
        let now = Instant::now();
        app.drive_failing = state(None, now, false);
        assert!(!app.drive_failing());
        assert_eq!(app.drive_asked, 0);
        assert_eq!(
            app.drive_failing.as_ref().map(|d| (d.at, d.asking)),
            Some((now, false))
        );

        // Long after, but a question is still under way: no second one.
        let long_ago = Instant::now() - FREE_AGAIN * 2;
        app.drive_failing = state(None, long_ago, true);
        assert!(!app.drive_failing());
        assert_eq!(app.drive_asked, 0);
        assert_eq!(
            app.drive_failing.as_ref().map(|d| (d.at, d.asking)),
            Some((long_ago, true))
        );

        // Long after with no question under way: asked again.
        app.drive_failing = state(None, long_ago, false);
        assert!(!app.drive_failing());
        assert_eq!(app.drive_asked, 1);
        assert!(
            app.drive_failing
                .as_ref()
                .is_some_and(|d| d.asking && d.at > long_ago)
        );

        // Its answer that the drive says it is failing shows.
        app.drive_answer(1, Some(true));
        assert!(app.drive_failing());
        assert_eq!(app.drive_asked, 1);
    }

    #[test]
    fn a_drive_marked_to_be_asked_again_is_asked_once_and_keeps_its_last_answer() {
        let mut app = App::with(
            egui::Context::default(),
            crate::prefs::Prefs::from_kv(|_| None, std::env::temp_dir()),
        );
        for asking in [false, true] {
            let dest = app.dest.clone();
            app.drive_failing = Some(DriveFailing {
                dest,
                answer: Some(true),
                at: Instant::now(),
                asking,
                again: true,
            });
            let before = app.drive_asked;

            assert!(app.drive_failing());
            assert_eq!(app.drive_asked, before + 1);
            assert!(
                app.drive_failing
                    .as_ref()
                    .is_some_and(|d| d.answer == Some(true) && d.asking && !d.again)
            );

            assert!(app.drive_failing());
            assert_eq!(app.drive_asked, before + 1);

            let n = app.drive_asked;
            app.drive_answer(n, Some(false));
            assert!(!app.drive_failing());
        }
    }

    #[test]
    fn a_drive_that_is_there_is_asked_once_and_kept() {
        let mut app = App::with(
            egui::Context::default(),
            crate::prefs::Prefs::from_kv(|_| None, std::env::temp_dir()),
        );
        let long_ago = Instant::now() - FREE_AGAIN * 2;
        app.drive_failing = Some(DriveFailing {
            dest: app.dest.clone(),
            answer: Some(false),
            at: long_ago,
            asking: false,
            again: false,
        });

        assert!(!app.drive_failing());
        assert_eq!(app.drive_asked, 0);
        assert_eq!(
            app.drive_failing.as_ref().map(|d| (d.at, d.asking)),
            Some((long_ago, false))
        );
    }

    #[test]
    fn an_old_answer_about_the_drive_is_not_taken_for_the_newest() {
        let mut app = App::with(
            egui::Context::default(),
            crate::prefs::Prefs::from_kv(|_| None, std::env::temp_dir()),
        );
        let (a, b) = (PathBuf::from("A"), PathBuf::from("B"));
        // A, then B, then A again: three questions, answered in any order.
        for dest in [&a, &b, &a] {
            app.dest = dest.clone();
            app.drive_failing();
        }
        assert_eq!(app.drive_asked, 3);

        app.drive_answer(1, Some(true));
        assert_eq!(
            app.drive_failing.as_ref().map(|d| (d.answer, d.asking)),
            Some((None, true))
        );

        app.drive_answer(3, Some(true));
        assert_eq!(
            app.drive_failing.as_ref().map(|d| (d.answer, d.asking)),
            Some((Some(true), false))
        );
        assert!(app.drive_failing());
        assert_eq!(app.drive_asked, 3);
    }

    #[cfg(windows)]
    #[test]
    fn drive_says_none_for_a_missing_drive_and_some_inside_a_temp_folder() {
        let Some(letter) = ('A'..='Z').find(|c| !PathBuf::from(format!("{c}:\\")).exists()) else {
            return;
        };
        let absent = PathBuf::from(format!("{letter}:\\backups"));
        assert_eq!(drive_says(&absent), None);

        let dir = tempfile::tempdir().unwrap();
        let future = dir.path().join("not made yet");
        assert!(drive_says(&future).is_some());
    }

    #[test]
    fn an_old_answer_about_the_same_folder_is_not_taken_for_the_newest() {
        let mut app = App::with(
            egui::Context::default(),
            crate::prefs::Prefs::from_kv(|_| None, std::env::temp_dir()),
        );
        let (a, b) = (PathBuf::from("A"), PathBuf::from("B"));
        // A, then B, then A again: three questions, answered in any order.
        for dest in [&a, &b, &a] {
            app.dest = dest.clone();
            app.free_space();
        }

        app.free_answer(1, Some(99));
        assert_eq!(app.free.as_ref().map(|f| (f.1, f.3)), Some((None, true)));

        app.free_answer(3, Some(7));
        assert_eq!(
            app.free.as_ref().map(|f| (f.1, f.3)),
            Some((Some(7), false))
        );
    }

    /// The window just after the backup `s` ended.
    fn after(s: Summary) -> App {
        let mut app = App::with(
            egui::Context::default(),
            crate::prefs::Prefs::from_kv(|_| None, std::env::temp_dir()),
        );
        app.result = Some(Ok(vec![s]));
        app
    }

    /// Every line of text the page draws under the backup for `s`.
    fn result_text(s: Summary) -> String {
        drawn_text(&mut after(s), |app, ui, t| app.backup_result(ui, t))
    }

    /// Every line of text the whole page draws for the test data `fixture`.
    fn page_text(fixture: &str) -> String {
        let mut app = after(backed_up(true));
        app.result = None;
        let ctx = app.ctx.clone();
        assert!(app.apply_fixture(&ctx, fixture).is_empty());
        drawn_text(&mut app, |app, ui, t| {
            app.content(ui, t);
        })
    }

    /// The Settings page, the Backup page and the first-run adb step for one adb state.
    fn state_pages(state: phone::AdbState, phones: Vec<Phone>) -> (String, String, String) {
        let mut app = after(backed_up(true));
        app.result = None;
        app.fixture = Fixture::Pixel;
        app.phones = Some(phones);
        app.adb = state;
        let settings = drawn_text(&mut app, |app, ui, t| app.settings_page(ui, t));
        let backup = drawn_text(&mut app, |app, ui, t| _ = app.backup_tab(ui, t));
        let intro = drawn_text(&mut app, |app, ui, t| app.intro_page(ui, t, 1));
        (settings, backup, intro)
    }

    #[test]
    fn each_adb_state_is_said_in_settings_backup_and_first_run() {
        let missing = state_pages(phone::AdbState::Missing, Vec::new());
        assert!(missing.0.contains("Not found."), "{}", missing.0);
        assert!(
            missing.0.contains("I agree to Google's terms"),
            "{}",
            missing.0
        );
        assert!(missing.0.contains("Get adb"), "{}", missing.0);
        assert!(missing.0.contains("Check again"), "{}", missing.0);
        assert!(
            missing
                .1
                .contains("USB debugging also needs adb, Google's free tool."),
            "{}",
            missing.1
        );
        assert!(missing.1.contains("Get adb in Settings"), "{}", missing.1);
        assert!(missing.2.contains("Set up adb later"), "{}", missing.2);
        assert!(missing.2.contains("Get adb"), "{}", missing.2);
        assert!(missing.2.contains("Check again"), "{}", missing.2);

        let reason = "Access is denied. (os error 5)";
        let blocked = state_pages(phone::AdbState::CannotStart(reason.into()), Vec::new());
        for text in [&blocked.0, &blocked.1, &blocked.2] {
            assert!(
                text.contains("adb is on this computer, but it could not start"),
                "{text}"
            );
            assert!(text.contains(reason), "{text}");
            assert!(text.contains("antivirus"), "{text}");
            assert!(text.contains("company rule"), "{text}");
            assert!(text.contains("Allow it there"), "{text}");
            assert!(text.contains("new copy"), "{text}");
        }
        assert!(
            blocked.0.contains("I agree to Google's terms"),
            "{}",
            blocked.0
        );
        assert!(blocked.0.contains("Get adb"), "{}", blocked.0);
        assert!(blocked.0.contains("Check again"), "{}", blocked.0);
        assert!(blocked.1.contains("Get adb in Settings"), "{}", blocked.1);
        assert!(
            !blocked.1.contains("USB debugging also needs adb"),
            "{}",
            blocked.1
        );
        assert!(
            blocked.2.contains("I agree to Google's terms"),
            "{}",
            blocked.2
        );
        assert!(blocked.2.contains("Get adb"), "{}", blocked.2);
        assert!(blocked.2.contains("Check again"), "{}", blocked.2);
        assert!(blocked.2.contains("Set up adb later"), "{}", blocked.2);

        let slow = state_pages(phone::AdbState::TooSlow, Vec::new());
        for text in [&slow.0, &slow.1, &slow.2] {
            assert!(
                text.contains("adb is on this computer, but it did not answer"),
                "{text}"
            );
            assert!(
                text.contains("Press Check again, or restart the computer."),
                "{text}"
            );
        }
        assert!(slow.0.contains("Get adb"), "{}", slow.0);
        assert!(slow.0.contains("Check again"), "{}", slow.0);
        assert!(slow.1.contains("Get adb in Settings"), "{}", slow.1);
        assert!(
            !slow.1.contains("USB debugging also needs adb"),
            "{}",
            slow.1
        );
        assert!(slow.2.contains("Set up adb later"), "{}", slow.2);

        let ready = state_pages(phone::AdbState::Ready, Vec::new());
        assert!(
            ready.0.contains(
                "Found. Apps, contacts and messages can be backed up over USB debugging."
            ),
            "{}",
            ready.0
        );
        assert!(
            !ready.0.contains("I agree to Google's terms"),
            "{}",
            ready.0
        );
        assert!(!ready.1.contains("Get adb in Settings"), "{}", ready.1);
        assert!(!ready.1.contains("adb is on this computer"), "{}", ready.1);
        assert!(
            ready.2.contains("adb is ready on this computer."),
            "{}",
            ready.2
        );
        assert!(!ready.2.contains("Set up adb later"), "{}", ready.2);
    }

    #[test]
    fn settings_draws_one_check_again_and_one_checking_adb_even_after_a_failed_download() {
        let mut app = after(backed_up(true));
        app.result = None;
        app.fixture = Fixture::Pixel;
        app.phones = Some(Vec::new());
        app.adb = phone::AdbState::Missing;
        app.adb_err = Some("Could not download adb".into());

        let text = drawn_text(&mut app, |app, ui, t| app.settings_page(ui, t));
        let buttons = text.lines().filter(|l| *l == "Check again").count();
        assert_eq!(buttons, 1, "{text}");

        app.adb_checking = true;
        let text = drawn_text(&mut app, |app, ui, t| app.settings_page(ui, t));
        let buttons = text.lines().filter(|l| *l == "Checking adb…").count();
        assert_eq!(buttons, 1, "{text}");
    }

    #[test]
    fn before_the_first_adb_answer_both_pages_say_adb_is_being_checked() {
        let mut app = after(backed_up(true));
        app.result = None;
        app.fixture = Fixture::Real;
        app.adb = phone::AdbState::Ready;
        app.adb_checking = true;

        let settings = drawn_text(&mut app, |app, ui, t| app.settings_page(ui, t));
        let guide = drawn_text(&mut app, |app, ui, t| app.intro_page(ui, t, 1));

        assert_eq!(
            settings.lines().filter(|l| *l == "Checking adb…").count(),
            1,
            "{settings}"
        );
        assert!(!settings.contains("Found. Apps, contacts"), "{settings}");
        assert_eq!(
            guide.lines().filter(|l| *l == "Checking adb…").count(),
            1,
            "{guide}"
        );
        assert!(!guide.contains("adb is ready on this computer."), "{guide}");
    }

    #[test]
    fn after_the_first_adb_answer_both_pages_say_what_it_found() {
        let mut app = after(backed_up(true));
        app.result = None;
        app.fixture = Fixture::Real;
        app.adb = phone::AdbState::Ready;
        app.adb_checking = true;
        app.on_msg(Msg::Adb(phone::AdbState::Ready, true));

        let settings = drawn_text(&mut app, |app, ui, t| app.settings_page(ui, t));
        let guide = drawn_text(&mut app, |app, ui, t| app.intro_page(ui, t, 1));

        assert!(
            settings.contains(
                "Found. Apps, contacts and messages can be backed up over USB debugging."
            ),
            "{settings}"
        );
        assert!(guide.contains("adb is ready on this computer."), "{guide}");
        assert!(!settings.contains("Checking adb…"), "{settings}");
        assert!(!guide.contains("Checking adb…"), "{guide}");
    }

    #[test]
    fn get_adb_is_off_while_adb_is_being_checked() {
        let mut app = after(backed_up(true));
        app.result = None;
        app.fixture = Fixture::Pixel;
        app.phones = Some(Vec::new());
        app.adb = phone::AdbState::Missing;
        app.adb_agreed = true;
        app.adb_checking = true;
        let ctx = app.ctx.clone();
        let t = tokens(false);
        let nodes = crate::ui::accesskit_nodes(&ctx, |ui| app.settings_page(ui, &t));
        let get = nodes
            .iter()
            .find(|(_, n)| n.label().is_some_and(|l| l.starts_with("Get adb")))
            .map(|(_, n)| n)
            .expect("Get adb is drawn");

        assert!(get.is_disabled());
    }

    #[test]
    fn a_phone_in_file_transfer_mode_says_adb_cannot_start_instead_of_usb_debugging() {
        let reason = "Access is denied. (os error 5)";
        let (_, page, _) = state_pages(
            phone::AdbState::CannotStart(reason.into()),
            vec![Phone::Mtp {
                name: "Jo".into(),
                serial: None,
            }],
        );

        assert!(
            page.contains("adb is on this computer, but it could not start"),
            "{page}"
        );
        assert!(page.contains("Get adb in Settings"), "{page}");
        assert!(
            !page.contains("Turn on USB debugging to include apps, contacts and messages."),
            "{page}"
        );
        assert!(!page.contains("USB debugging also needs adb"), "{page}");
    }

    /// Every line of text `draw` puts on the screen.
    fn drawn_text(app: &mut App, mut draw: impl FnMut(&mut App, &mut egui::Ui, &Tokens)) -> String {
        let ctx = app.ctx.clone();
        crate::ui::test_fonts(&ctx);
        let t = tokens(false);
        // A dialog is only measured in its first frame, and drawn from the second.
        let mut first = ctx.run_ui(egui::RawInput::default(), |ui| draw(app, ui, &t));
        first.textures_delta.clear();
        let mut drawn = ctx.run_ui(egui::RawInput::default(), |ui| draw(app, ui, &t));
        drawn.textures_delta.clear();
        let mut text = String::new();
        for clipped in &drawn.shapes {
            crate::ui::add_text(&clipped.shape, &mut text);
        }
        text
    }

    /// The bottom bar of the Backup page for the phone of the test data, with `set` changing
    /// what is picked, and the text of the page.
    fn bar(set: impl FnOnce(&mut Pick)) -> (Cmd, String) {
        let mut app = after(backed_up(true));
        app.result = None;
        let ctx = app.ctx.clone();
        assert!(app.apply_fixture(&ctx, "pixel").is_empty());
        set(&mut app.pick);
        let mut cmd = None;
        let text = drawn_text(&mut app, |app, ui, t| cmd = Some(app.backup_tab(ui, t)));
        (cmd.expect("the page was drawn"), text)
    }

    #[test]
    fn the_bottom_bar_names_the_personal_data_picked_alone() {
        let (cmd, _) = bar(|p| {
            (p.files, p.apps) = (false, false);
            p.personal = [true, false, true, false];
        });

        assert!(
            cmd.note.starts_with("Contacts and calendar."),
            "{}",
            cmd.note
        );
        assert!(cmd.enabled);
    }

    #[test]
    fn the_bottom_bar_names_the_size_and_the_personal_data() {
        let (cmd, _) = bar(|p| {
            p.apps = false;
            p.personal = [true, false, false, false];
        });

        assert!(cmd.note.starts_with("About "), "{}", cmd.note);
        assert!(cmd.note.contains(" and contacts."), "{}", cmd.note);
    }

    /// Every line of text the Backup page draws after the backup `s` ended.
    fn end_text(s: Summary) -> String {
        let mut app = after(s);
        drawn_text(&mut app, |app, ui, t| {
            let _ = app.backup_tab(ui, t);
            app.backup_result(ui, t);
        })
    }

    fn personal_only_summary(data: Vec<(&'static str, Kept)>) -> Summary {
        let mut s = backed_up(true);
        s.files = 0;
        s.copied = 0;
        s.data = data;
        s.pick = Pick {
            files: false,
            apps: false,
            data: true,
            ..Pick::default()
        };
        s
    }

    #[test]
    fn a_backup_of_contacts_alone_says_contacts_saved() {
        let text = end_text(personal_only_summary(vec![("Contacts", Kept::Saved)]));

        assert!(text.contains("Contacts saved"), "{text}");
        assert!(!text.contains("Nothing new to copy"), "{text}");
        assert!(!text.contains("No files were found on the phone"), "{text}");
    }

    #[test]
    fn a_backup_of_contacts_and_messages_says_both_saved() {
        let text = end_text(personal_only_summary(vec![
            ("Contacts", Kept::Saved),
            ("Messages", Kept::Saved),
        ]));

        assert!(text.contains("Contacts and messages saved"), "{text}");
        assert!(!text.contains("Nothing new to copy"), "{text}");
        assert!(!text.contains("No files were found on the phone"), "{text}");
    }

    #[test]
    fn a_backup_whose_contacts_were_refused_does_not_call_them_saved() {
        let text = end_text(personal_only_summary(vec![("Contacts", Kept::Refused)]));

        assert!(text.contains("Nothing saved"), "{text}");
        assert!(!text.contains("Contacts saved"), "{text}");
        assert!(!text.contains("Nothing new to copy"), "{text}");
        assert!(!text.contains("No files were found on the phone"), "{text}");
        assert!(
            text.contains("Your phone did not allow reading contacts."),
            "{text}"
        );
    }

    #[test]
    fn single_files_picked_keep_back_up_now_on_with_every_type_off_or_files_off() {
        for (files, kinds) in [(true, [false; 5]), (false, [true; 5])] {
            let (cmd, _) = bar(|p| {
                p.files = files;
                p.kinds = kinds;
                p.apps = false;
                p.data = false;
                p.only = Arc::new(["DCIM/Camera/a.jpg".into()].into());
            });

            assert!(cmd.enabled, "files {files}, kinds {kinds:?}");
            assert_eq!(cmd.title, "Ready to back up");
        }
    }

    #[test]
    fn a_backup_of_files_with_nothing_new_says_nothing_new_to_copy() {
        let mut s = backed_up(true);
        s.files = 3;
        s.copied = 0;
        let text = end_text(s);

        assert!(text.contains("Nothing new to copy"), "{text}");
        assert!(!text.contains("Nothing saved"), "{text}");
    }

    #[test]
    fn a_backup_whose_picture_messages_were_only_partly_saved_says_they_were_saved() {
        let text = end_text(personal_only_summary(vec![(
            "Picture messages",
            Kept::Partly,
        )]));

        assert!(text.contains("Picture messages saved"), "{text}");
        assert!(!text.contains("Nothing saved"), "{text}");
        assert!(
            text.contains("Some pictures in picture messages could not be saved"),
            "{text}"
        );
    }

    #[test]
    fn a_backup_whose_contacts_could_not_be_saved_on_this_computer_says_nothing_saved() {
        let text = end_text(personal_only_summary(vec![("Contacts", Kept::NotSaved)]));

        assert!(text.contains("Nothing saved"), "{text}");
        assert!(!text.contains("Contacts saved"), "{text}");
    }

    #[test]
    fn two_phones_that_saved_different_kinds_say_both_were_saved() {
        let mut app = after(personal_only_summary(vec![("Contacts", Kept::Saved)]));
        let messages = personal_only_summary(vec![("Messages", Kept::Saved)]);
        let Some(Ok(done)) = &mut app.result else {
            panic!("the test backup has a result");
        };
        done.push(messages);

        let text = drawn_text(&mut app, |app, ui, t| {
            let _ = app.backup_tab(ui, t);
            app.backup_result(ui, t);
        });

        assert!(text.contains("Contacts and messages saved"), "{text}");
        assert!(!text.contains("Nothing new to copy"), "{text}");
    }

    #[test]
    fn with_nothing_picked_back_up_now_is_off_and_says_why() {
        let (cmd, _) = bar(|p| (p.files, p.apps, p.data) = (false, false, false));

        assert!(!cmd.enabled);
        assert_eq!(cmd.title, "Pick something to back up");
        assert_eq!(cmd.note, NOTHING_PICKED);
    }

    #[test]
    fn with_nothing_to_copy_back_up_now_is_off_and_says_why() {
        let (cmd, _) = bar(|p| {
            (p.apps, p.data) = (false, false);
            p.folders = ["No such folder".to_string()].into();
        });

        assert!(!cmd.enabled);
        assert_eq!(cmd.note, NOTHING_TO_COPY);
    }

    #[test]
    fn the_line_under_the_tiles_names_the_folders_plainly() {
        let (_, all) = bar(|_| {});
        let (_, some) = bar(|p| p.folders = ["DCIM".to_string(), "Download".to_string()].into());

        assert!(all.contains("All folders"), "{all}");
        assert!(some.contains("Only DCIM and Download"), "{some}");
        assert!(!some.contains("No files."), "{some}");
    }

    /// The phone in File transfer mode is most likely the one Linux keeps from this user over
    /// USB debugging, which is on already.
    #[test]
    fn a_phone_without_usb_access_also_in_file_transfer_mode_gets_the_access_help() {
        let mut app = after(backed_up(true));
        app.result = None;
        app.adb = phone::AdbState::Ready;
        app.phones = Some(vec![
            Phone::Mtp {
                name: "Jo".into(),
                serial: None,
            },
            Phone::NoPermission,
        ]);

        let text = drawn_text(&mut app, |app, ui, t| {
            app.backup_tab(ui, t);
        });

        assert!(text.contains("does not let you use it yet"), "{text}");
        assert!(!text.contains("Turn on USB debugging"), "{text}");
    }

    #[test]
    fn a_failing_backup_drive_is_said_only_for_its_own_folder() {
        let mut app = after(backed_up(true));
        app.result = None;
        let ctx = app.ctx.clone();
        assert!(app.apply_fixture(&ctx, "pixel").is_empty());
        let mut page = |of: PathBuf| {
            app.drive_failing = Some(DriveFailing {
                dest: of,
                answer: Some(true),
                at: Instant::now(),
                asking: false,
                again: false,
            });
            drawn_text(&mut app, |app, ui, t| {
                app.backup_tab(ui, t);
            })
        };
        let dest = App::with(
            egui::Context::default(),
            crate::prefs::Prefs::from_kv(|_| None, std::env::temp_dir()),
        )
        .dest;

        assert!(!page(PathBuf::from("another folder")).contains("may fail soon"));
        assert!(page(dest).contains("may fail soon"));
    }

    #[test]
    fn a_slow_cable_is_said_beside_the_phone_it_belongs_to() {
        let mut app = after(backed_up(true));
        app.result = None;
        let ctx = app.ctx.clone();
        assert!(app.apply_fixture(&ctx, "pixel").is_empty());
        let serial = app
            .adb_phone()
            .expect("the test data has a phone")
            .0
            .to_string();
        let mut page = |of: &str| {
            app.cable = Some((of.to_string(), Some(phone::SlowCable::Crawls)));
            drawn_text(&mut app, |app, ui, t| {
                app.backup_tab(ui, t);
            })
        };

        assert!(page(&serial).contains("USB connection is very slow"));
        assert!(!page("another phone").contains("USB connection is very slow"));
    }

    #[test]
    fn a_phone_that_blocks_the_cable_is_explained() {
        let nothing = page_text("empty");
        let mut samsung = after(backed_up(true));
        samsung.result = None;
        samsung.adb = phone::AdbState::Ready;
        let mut with_phone = |name: &str| {
            samsung.phones = Some(vec![Phone::Mtp {
                name: name.into(),
                serial: None,
            }]);
            drawn_text(&mut samsung, |app, ui, t| {
                app.backup_tab(ui, t);
            })
        };

        assert!(
            nothing.contains("block USB while they are locked"),
            "{nothing}"
        );
        assert!(with_phone("SAMSUNG_Android").contains("Auto Blocker"));
        assert!(with_phone("Galaxy S24").contains("Auto Blocker"));
        assert!(!with_phone("Pixel 8").contains("Auto Blocker"));
    }

    #[test]
    fn two_phones_in_file_transfer_mode_keep_back_up_now_off() {
        let mut app = after(backed_up(true));
        app.result = None;
        app.pick.files = true;
        let mtp = |name: &str| Phone::Mtp {
            name: name.into(),
            serial: None,
        };
        let mut cmd = None;

        app.phones = Some(vec![mtp("Jo"), mtp("Sam")]);
        drawn_text(&mut app, |app, ui, t| cmd = Some(app.backup_tab(ui, t)));
        let two = cmd.take().expect("the page was drawn");
        app.phones = Some(vec![mtp("Jo")]);
        drawn_text(&mut app, |app, ui, t| cmd = Some(app.backup_tab(ui, t)));
        let one = cmd.expect("the page was drawn");

        assert!(!two.enabled);
        assert!(two.note.contains("Unplug one"), "{}", two.note);
        assert_eq!(two.title, "Connect one phone at a time");
        assert!(one.enabled);
    }

    #[test]
    fn while_the_helper_installs_a_card_says_most_phones_show_nothing() {
        let text = page_text("pixel busy install");

        assert!(text.contains("Installing the helper app"), "{text}");
        assert!(
            text.contains("Most phones show nothing. If yours asks, tap Install."),
            "{text}"
        );
        assert!(!text.contains("Tap Install on your phone"), "{text}");
    }

    #[test]
    fn androids_warning_about_the_helper_is_said_before_and_while_it_installs() {
        let (before, _) = bar(|pick| {
            pick.files = false;
            pick.apps = false;
        });
        let during = page_text("pixel busy install");

        assert!(
            before.note.contains("Android may warn about it"),
            "{}",
            before.note
        );
        assert!(during.contains("not from the Play Store"), "{during}");
        assert!(during.contains("Install anyway"), "{during}");
    }

    #[test]
    fn the_note_on_the_helper_says_whether_it_stays_on_the_phone() {
        let (removed, _) = bar(|pick| {
            pick.files = false;
            pick.apps = false;
            pick.keep_helper = false;
        });
        let (kept, _) = bar(|pick| {
            pick.files = false;
            pick.apps = false;
            pick.keep_helper = true;
        });

        assert!(
            removed.note.contains("is removed after"),
            "{}",
            removed.note
        );
        assert!(!removed.note.contains("stays there"), "{}", removed.note);
        assert!(
            kept.note.contains("stays there between backups"),
            "{}",
            kept.note
        );
        assert!(
            kept.note.contains("Android may warn about it"),
            "{}",
            kept.note
        );
        assert!(!kept.note.contains("is removed after"), "{}", kept.note);
    }

    #[test]
    fn the_install_card_goes_when_that_step_ends() {
        let text = page_text("pixel busy");

        assert!(!text.contains(INSTALL_CARD.0), "{text}");
    }

    /// Every line of text the "Choose folders and files" dialog draws for the test data `fixture`.
    fn choose_text(fixture: &str) -> String {
        let mut app = after(backed_up(true));
        let ctx = app.ctx.clone();
        assert!(app.apply_fixture(&ctx, fixture).is_empty());
        drawn_text(&mut app, |app, ui, t| {
            app.choose_dialog(&ui.ctx().clone(), t)
        })
    }

    #[test]
    fn the_button_and_its_window_share_one_name() {
        assert!(page_text("pixel").contains(CHOOSE_BUTTON));
        assert!(choose_text("pixel choose").contains(CHOOSE_TITLE));
        assert_eq!(CHOOSE_BUTTON, format!("{CHOOSE_TITLE}…"));
    }

    #[test]
    fn checking_every_file_shows_on_the_page_while_it_is_on() {
        let page = |on: bool| {
            let mut app = after(backed_up(true));
            app.result = None;
            let ctx = app.ctx.clone();
            assert!(app.apply_fixture(&ctx, "pixel").is_empty());
            app.pick.check_contents = on;
            drawn_text(&mut app, |app, ui, t| {
                app.content(ui, t);
            })
        };

        assert!(page(true).contains(CHECKING_EVERY_FILE));
        assert!(!page(false).contains(CHECKING_EVERY_FILE));
    }

    #[test]
    fn unticking_the_last_folder_leaves_files_out_and_says_so() {
        let mut pick = Pick {
            folders: ["DCIM".to_string()].into(),
            ..Pick::default()
        };

        click_folder(&mut pick, "DCIM", false, &[], false);

        assert!(!pick.files && pick.folders.is_empty());
        click_folder(&mut pick, "Music", true, &[], false);
        assert!(pick.files);
        assert_eq!(pick.folders, ["Music".to_string()].into());
    }

    #[test]
    fn with_no_folder_ticked_the_window_says_files_are_left_out() {
        let mut app = after(backed_up(true));
        let ctx = app.ctx.clone();
        assert!(app.apply_fixture(&ctx, "pixel choose").is_empty());
        app.pick.files = false;

        let text = drawn_text(&mut app, |app, ui, t| {
            app.choose_dialog(&ui.ctx().clone(), t)
        });

        assert!(text.contains(NO_FOLDERS), "{text}");
    }

    #[test]
    fn folders_can_be_chosen_while_their_sizes_are_still_added_up() {
        let mut app = after(backed_up(true));
        let ctx = app.ctx.clone();
        assert!(app.apply_fixture(&ctx, "pixel choose").is_empty());
        let serial = app
            .adb_phone()
            .expect("the test data has a phone")
            .0
            .to_string();
        app.sizes = Some((serial.clone(), None));
        app.adb_folders = Some((
            serial,
            Some(Ok(FolderList {
                names: vec!["".into(), "Voice memos".into()],
                partial: false,
            })),
        ));
        app.pick.folders = ["Voice memos".to_string()].into();

        let text = drawn_text(&mut app, |app, ui, t| {
            app.choose_dialog(&ui.ctx().clone(), t)
        });

        assert!(text.contains("Voice memos"), "{text}");
        assert!(text.contains("Files not in a folder"), "{text}");
        assert!(text.contains("Adding up the sizes"), "{text}");
        assert!(text.contains("Untick all"), "{text}");
    }

    #[test]
    fn in_file_transfer_mode_the_choose_dialog_lists_the_phones_folders() {
        let text = choose_text("one choose");

        assert!(text.contains("DCIM") && text.contains("Download"), "{text}");
        assert!(text.contains("Files not in a folder"), "{text}");
        assert!(!text.contains("Turn on USB debugging"), "{text}");
    }

    #[test]
    fn the_backup_page_shows_where_backups_go_in_full() {
        let mut app = after(backed_up(true));
        app.result = None;
        let ctx = app.ctx.clone();
        assert!(app.apply_fixture(&ctx, "pixel").is_empty());
        app.dest = PathBuf::from(r"E:\Family\Phone backups");

        let text = drawn_text(&mut app, |app, ui, t| {
            app.content(ui, t);
        });
        assert!(text.contains(r"E:\Family\Phone backups"), "{text}");
    }

    #[test]
    fn settings_opened_during_a_job_say_they_wait_for_it() {
        use super::super::settings::SETTINGS_WAIT;
        assert!(page_text("pixel busy settings").contains(SETTINGS_WAIT));
        assert!(!page_text("pixel settings").contains(SETTINGS_WAIT));
    }

    #[test]
    fn restore_and_transfer_show_the_install_card_too() {
        for page in ["restore", "transfer"] {
            let text = page_text(&format!("pixel {page} busy install"));

            assert!(text.contains(INSTALL_CARD.0), "{page}: {text}");
        }
    }

    #[test]
    fn a_backup_that_skipped_the_sd_card_is_not_called_error_free() {
        let mut s = backed_up(true);
        s.problems.push(
            "The SD card 1234-ABCD could not be read, so its files were not backed up this time."
                .into(),
        );

        let app = after(s);

        assert!(app.phase() == Phase::Done(1));
    }

    #[test]
    fn a_phone_that_failed_beside_one_backed_up_is_not_called_stopped_or_in_the_report() {
        let mut app = after(backed_up(true));
        app.phones_failed = vec!["Galaxy S25: the phone stopped answering.".into()];

        let text = drawn_text(&mut app, |app, ui, t| app.backup_result(ui, t));
        let mut note = String::new();
        drawn_text(&mut app, |app, ui, t| note = app.backup_tab(ui, t).note);

        assert!(!text.contains("Backup stopped"), "{text}");
        assert!(text.contains("1 phone was not backed up"), "{text}");
        // Its reason is on screen, in no report.
        assert_eq!(note, "The top of the page says which.");
    }

    #[test]
    fn mtp_problems_are_shown_on_screen() {
        let mut s = backed_up(false);
        s.problems
            .push(backup::sums_lost(&std::io::Error::other("disk full")));

        let text = result_text(s);

        assert!(text.contains("Backup finished with problems"), "{text}");
        assert!(
            text.contains("The checksum file could not be saved (disk full)"),
            "{text}"
        );
    }

    #[test]
    fn first_tile_after_files_off_means_only_that_kind() {
        let mut pick = Pick {
            files: false,
            kinds: [true; 5],
            ..Pick::default()
        };
        toggle_kind(&mut pick, 1);
        assert!(pick.files);
        assert_eq!(pick.kinds, [false, true, false, false, false]);
        toggle_kind(&mut pick, 1);
        assert!(pick.files && !pick.kinds.contains(&true));
    }

    #[test]
    fn a_phone_may_lock_without_a_charger_or_in_file_transfer_mode() {
        assert!(may_lock(&[adb_phone("S1", "Pixel", Some(true))], false).is_none());
        assert!(may_lock(&[adb_phone("S1", "Pixel", Some(false))], false).is_some());
        // A phone that does not say is not warned of: a wrong warning is worse than none.
        assert!(may_lock(&[adb_phone("S1", "Pixel", None)], false).is_none());
        assert!(may_lock(&[], true).is_some());
    }

    #[test]
    fn the_display_settings_button_is_beside_the_lock_warning_over_usb_debugging() {
        let mut app = estimating(&[], 0, None);
        app.fixture = Fixture::Pixel;
        if let Some(Phone::Adb { charging, .. }) = app.phones.as_mut().unwrap().first_mut() {
            *charging = Some(false);
        }

        let text = drawn_text(&mut app, |app, ui, t| _ = app.backup_tab(ui, t));

        assert!(text.contains(phone::MAY_LOCK), "{text}");
        assert!(
            text.contains("Open display settings on the phone"),
            "{text}"
        );
    }

    #[test]
    fn file_transfer_mode_says_where_to_look_without_a_display_settings_button() {
        let mut app = estimating(&[], 0, None);
        app.fixture = Fixture::Pixel;
        app.phones = Some(vec![Phone::Mtp {
            name: "Jo".into(),
            serial: None,
        }]);

        let text = drawn_text(&mut app, |app, ui, t| _ = app.backup_tab(ui, t));

        assert!(text.contains("Settings, Display, Screen timeout"), "{text}");
        assert!(
            !text.contains("Open display settings on the phone"),
            "{text}"
        );

        app.job = Job::Backup;
        app.busy.store(true, Ordering::Relaxed);
        app.job_warning = Some(job::Warning {
            serial: None,
            words: Some(phone::MAY_LOCK.into()),
        });
        let text = drawn_text(&mut app, |app, ui, t| _ = app.backup_tab(ui, t));
        assert!(text.contains("Settings, Display, Screen timeout"), "{text}");
        assert!(
            !text.contains("Open display settings on the phone"),
            "{text}"
        );
        app.busy.store(false, Ordering::Relaxed);
    }

    fn adb_phone(serial: &str, model: &str, charging: Option<bool>) -> Phone {
        Phone::Adb {
            serial: serial.into(),
            model: model.into(),
            wifi: false,
            battery: None,
            level: Some(80),
            charging,
            form: Default::default(),
        }
    }

    fn app_with_phones(phones: Vec<Phone>) -> App {
        let mut app = App::with(
            egui::Context::default(),
            crate::prefs::Prefs::from_kv(|_| None, std::env::temp_dir()),
        );
        app.fixture = Fixture::Pixel;
        app.phones = Some(phones);
        app
    }

    fn shown_page(app: &mut App) -> String {
        drawn_text(app, |app, ui, t| _ = app.backup_tab(ui, t))
    }

    fn press_display_settings(app: &mut App, ok: bool) {
        let w = app.current_lock_warning().expect("a lock warning");
        app.open_settings_on(&w, move |_| ok);
        let ev = app
            .rx
            .recv_timeout(Duration::from_secs(30))
            .expect("the settings command ends");
        app.on_event(ev);
    }

    #[test]
    fn with_two_phones_the_lock_warning_names_its_phone_and_the_button_is_for_that_one() {
        let mut app = app_with_phones(vec![
            adb_phone("S1", "Pixel 8", Some(false)),
            adb_phone("S2", "Galaxy S23", Some(false)),
        ]);
        let w = app.lock_warning(false).expect("a lock warning");

        let text = shown_page(&mut app);

        assert!(
            text.contains(&format!("Pixel 8: {}", phone::MAY_LOCK)),
            "{text}"
        );
        assert!(
            !text.contains(&format!("Galaxy S23: {}", phone::MAY_LOCK)),
            "{text}"
        );
        assert_eq!(app.settings_target(&w).as_deref(), Some("S1"));
    }

    #[test]
    fn the_warning_for_the_phone_being_backed_up_opens_that_phones_settings() {
        let mut app = app_with_phones(vec![
            adb_phone("S1", "Pixel 8", Some(false)),
            adb_phone("S2", "Galaxy S23", Some(false)),
        ]);
        app.job = Job::Backup;
        app.busy.store(true, Ordering::Relaxed);
        app.job_warning = Some(job::Warning {
            serial: Some("S2".into()),
            words: Some(format!("Galaxy S23: {}", phone::MAY_LOCK)),
        });
        let w = app.lock_warning(true).expect("a lock warning");
        let (tx, rx) = mpsc::channel();

        app.open_settings_on(&w, move |serial| {
            tx.send(serial.to_string()).unwrap();
            true
        });

        assert_eq!(rx.recv_timeout(Duration::from_secs(30)).unwrap(), "S2");
        let ev = app.rx.recv_timeout(Duration::from_secs(30)).unwrap();
        app.on_event(ev);
        assert!(shown_page(&mut app).contains(SETTINGS_OPEN));
        app.busy.store(false, Ordering::Relaxed);
    }

    #[test]
    fn the_display_settings_button_shows_while_a_backup_runs() {
        let mut app = app_with_phones(vec![adb_phone("S1", "Pixel 8", Some(false))]);
        app.job = Job::Backup;
        app.busy.store(true, Ordering::Relaxed);
        app.job_warning = Some(job::Warning {
            serial: Some("S1".into()),
            words: Some(phone::MAY_LOCK.into()),
        });

        let text = shown_page(&mut app);

        assert!(text.contains(phone::MAY_LOCK), "{text}");
        assert!(text.contains(OPEN_DISPLAY_SETTINGS), "{text}");

        // In a wide window it stands beside the words, not under them.
        app.tab = Tab::Backup;
        let window = Window::in_own_fonts(&mut app, NORMAL);
        let words = window.find(&phone::MAY_LOCK[..12]).unwrap().at;
        let button = window.control(OPEN_DISPLAY_SETTINGS).unwrap().at;
        assert!(words.right() <= button.left() && words.top() < button.bottom());

        // Paused, nobody would notice another phone in its place.
        app.paused_at = Some(Instant::now());
        assert!(!shown_page(&mut app).contains(OPEN_DISPLAY_SETTINGS));
        app.busy.store(false, Ordering::Relaxed);
    }

    #[test]
    fn pressing_open_display_settings_runs_off_the_window_thread_once_at_a_time() {
        let mut app = app_with_phones(vec![adb_phone("S1", "Pixel 8", Some(false))]);
        let w = app.lock_warning(false).expect("a lock warning");
        let main = std::thread::current().id();
        let (started, heard) = mpsc::channel();
        let (go, wait) = mpsc::channel::<()>();
        app.open_settings_on(&w, move |serial| {
            started
                .send((serial.to_string(), std::thread::current().id() != main))
                .unwrap();
            wait.recv().unwrap();
            true
        });
        let (serial, elsewhere) = heard.recv_timeout(Duration::from_secs(30)).unwrap();
        let second = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let ran = second.clone();

        app.open_settings_on(&w, move |_| {
            ran.fetch_add(1, Ordering::Relaxed);
            true
        });

        assert_eq!(serial, "S1");
        assert!(elsewhere, "the adb command runs off the window's thread");
        // Neither run nor waiting to run: the press was dropped at once.
        let waiting = Arc::strong_count(&second) - 1;
        assert_eq!((second.load(Ordering::Relaxed), waiting), (0, 0));
        go.send(()).unwrap();
        let ev = app.rx.recv_timeout(Duration::from_secs(30)).unwrap();
        app.on_event(ev);
        assert!(shown_page(&mut app).contains(SETTINGS_OPEN));
    }

    #[test]
    fn opening_display_settings_says_what_to_do_next_and_a_failure_says_where_to_look() {
        let mut opened = app_with_phones(vec![adb_phone("S1", "Pixel 8", Some(false))]);
        press_display_settings(&mut opened, true);
        let text = shown_page(&mut opened);
        assert!(text.contains(SETTINGS_OPEN), "{text}");
        assert!(text.contains("then go back"), "{text}");

        let mut failed = app_with_phones(vec![adb_phone("S1", "Pixel 8", Some(false))]);
        press_display_settings(&mut failed, false);
        let text = shown_page(&mut failed);
        assert!(text.contains(SETTINGS_NOT_OPEN), "{text}");
        assert!(text.contains("Settings, Display, Screen timeout"), "{text}");
    }

    #[test]
    fn the_display_settings_words_go_when_the_warning_changes() {
        let mut app = app_with_phones(vec![
            adb_phone("S1", "Pixel 8", Some(false)),
            adb_phone("S2", "Galaxy S23", Some(false)),
        ]);
        app.job = Job::Backup;
        app.busy.store(true, Ordering::Relaxed);
        app.job_warning = Some(job::Warning {
            serial: Some("S1".into()),
            words: Some(format!("Pixel 8: {}", phone::MAY_LOCK)),
        });
        press_display_settings(&mut app, true);
        assert!(shown_page(&mut app).contains(SETTINGS_OPEN));

        app.on_msg(Msg::Warning(job::Warning {
            serial: Some("S2".into()),
            words: None,
        }));

        let text = shown_page(&mut app);
        assert!(!text.contains(SETTINGS_OPEN), "{text}");
        assert!(app.settings_press.said.is_none());
        app.busy.store(false, Ordering::Relaxed);
    }

    #[test]
    fn the_display_settings_words_go_with_the_next_job_and_a_gone_phone() {
        let mut app = app_with_phones(vec![adb_phone("S1", "Pixel 8", Some(false))]);
        press_display_settings(&mut app, true);
        app.fixture = Fixture::Real;
        assert!(app.begin(Job::Backup));
        assert!(app.settings_press.said.is_none());
        assert!(!shown_page(&mut app).contains(SETTINGS_OPEN));
        app.busy.store(false, Ordering::Relaxed);

        let mut gone = app_with_phones(vec![adb_phone("S1", "Pixel 8", Some(false))]);
        press_display_settings(&mut gone, true);
        assert!(shown_page(&mut gone).contains(SETTINGS_OPEN));
        gone.fixture = Fixture::Real;
        gone.on_msg(Msg::Phones(Vec::new()));
        assert!(gone.settings_press.said.is_none());
        assert!(!shown_page(&mut gone).contains(SETTINGS_OPEN));
    }

    #[test]
    fn a_late_display_settings_answer_does_not_show_after_the_phone_is_gone() {
        let mut app = app_with_phones(vec![adb_phone("S1", "Pixel 8", Some(false))]);
        let w = app.lock_warning(false).expect("a lock warning");
        let (started, heard) = mpsc::channel();
        let (go, wait) = mpsc::channel::<()>();
        app.open_settings_on(&w, move |_| {
            started.send(()).unwrap();
            wait.recv().unwrap();
            true
        });
        heard.recv_timeout(Duration::from_secs(30)).unwrap();

        app.fixture = Fixture::Real;
        app.on_msg(Msg::Phones(Vec::new()));
        go.send(()).unwrap();
        let ev = app.rx.recv_timeout(Duration::from_secs(30)).unwrap();
        app.on_event(ev);

        assert!(app.settings_press.said.is_none());
        assert!(app.settings_press.about.is_none());
        assert!(!shown_page(&mut app).contains(SETTINGS_OPEN));
    }

    #[test]
    fn the_next_phones_start_takes_the_first_warning_away_and_a_late_charger_message_does_not_bring_it_back()
     {
        let mut app = app_with_phones(vec![
            adb_phone("S1", "Pixel 8", Some(false)),
            adb_phone("S2", "Galaxy S23", Some(true)),
        ]);
        app.job = Job::Backup;
        app.busy.store(true, Ordering::Relaxed);
        app.on_msg(Msg::Warning(job::Warning {
            serial: Some("S1".into()),
            words: None,
        }));
        app.on_msg(Msg::Warning(job::Warning {
            serial: Some("S1".into()),
            words: Some(format!("Pixel 8: {}", phone::MAY_LOCK)),
        }));
        assert_eq!(
            app.lock_warning(true)
                .as_ref()
                .and_then(|w| w.serial.as_deref()),
            Some("S1")
        );

        app.on_msg(Msg::Warning(job::Warning {
            serial: Some("S2".into()),
            words: None,
        }));
        assert!(app.lock_warning(true).is_none());

        app.on_msg(Msg::Warning(job::Warning {
            serial: Some("S1".into()),
            words: Some(format!("Pixel 8: {}", phone::MAY_LOCK)),
        }));
        assert!(
            app.lock_warning(true).is_none(),
            "a late charger message of the phone before stays away"
        );
        app.busy.store(false, Ordering::Relaxed);
    }

    #[test]
    fn the_display_settings_command_is_not_part_of_the_backups_stop() {
        let mut app = app_with_phones(vec![adb_phone("S1", "Pixel 8", Some(false))]);
        app.fixture = Fixture::Real;
        assert!(app.begin(Job::Backup));
        app.job_warning = Some(job::Warning {
            serial: Some("S1".into()),
            words: Some(phone::MAY_LOCK.into()),
        });
        let cancel = app.cancel.clone();
        let _held = cancel.enter();
        cancel.stop();
        let stopped = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let saw = stopped.clone();
        let w = app.lock_warning(true).expect("a lock warning");

        app.open_settings_on(&w, move |_| {
            saw.store(job::stopped(), Ordering::Relaxed);
            true
        });
        let ev = app.rx.recv_timeout(Duration::from_secs(30)).unwrap();
        app.on_event(ev);

        assert!(!stopped.load(Ordering::Relaxed));
        assert!(app.settings_press.said.is_some());
        app.busy.store(false, Ordering::Relaxed);
    }

    #[test]
    fn first_personal_tile_after_personal_data_off_means_only_that_kind() {
        let mut pick = Pick {
            data: false,
            ..Pick::default()
        };

        toggle_personal(&mut pick, 1);

        assert!(pick.saves_personal());
        assert_eq!(pick.personal, [false, true, false, false]);
        toggle_personal(&mut pick, 1);
        assert!(!pick.data && !pick.saves_personal());
    }

    #[test]
    fn each_personal_tile_stands_for_its_own_kind() {
        let names: Vec<&str> = PERSONAL_TILES
            .iter()
            .map(|p| restore::PERSONAL[*p])
            .collect();
        let tiles: Vec<&str> = TILES[FIRST_PERSONAL..].iter().map(|t| t.1).collect();

        assert_eq!(names, tiles);
    }

    fn drawn_choose(app: &mut App) -> String {
        drawn_text(app, |app, ui, t| app.choose_dialog(&ui.ctx().clone(), t))
    }

    fn one_adb() -> Phone {
        Phone::Adb {
            serial: "R58M".into(),
            model: "Pixel".into(),
            wifi: false,
            battery: None,
            level: None,
            charging: None,
            form: Default::default(),
        }
    }

    #[test]
    fn all_folders_untick_and_tick_again_leave_none_and_all() {
        let mut pick = Pick::default();

        set_all_folders(&mut pick, false);
        assert!(!pick.files && pick.folders.is_empty());
        assert!(!pick.saves_files());

        set_all_folders(&mut pick, true);
        assert!(pick.files && pick.folders.is_empty());
    }

    #[test]
    fn unticking_a_row_from_all_folders_keeps_the_others_and_ticking_it_back_returns_to_all() {
        let listed: Vec<String> = vec!["DCIM".into(), "Download".into()];
        let mut pick = Pick::default();

        click_folder(&mut pick, "DCIM", false, &listed, false);
        assert!(pick.files);
        assert_eq!(pick.folders, ["Download".to_string()].into());

        click_folder(&mut pick, "DCIM", true, &listed, false);
        assert!(pick.files && pick.folders.is_empty());
    }

    #[test]
    fn from_no_folders_ticking_one_keeps_only_that_folder() {
        let listed: Vec<String> = vec!["DCIM".into(), "Download".into()];
        let mut pick = Pick::default();
        set_all_folders(&mut pick, false);

        click_folder(&mut pick, "Download", true, &listed, false);

        assert!(pick.files);
        assert_eq!(pick.folders, ["Download".to_string()].into());
    }

    #[test]
    fn files_not_in_a_folder_are_a_row_like_the_others() {
        let listed: Vec<String> = vec![String::new(), "DCIM".into()];
        let mut pick = Pick::default();

        click_folder(&mut pick, "", false, &listed, false);
        assert_eq!(pick.folders, ["DCIM".to_string()].into());
        click_folder(&mut pick, "", true, &listed, false);
        assert!(pick.files && pick.folders.is_empty());

        set_all_folders(&mut pick, false);
        click_folder(&mut pick, "", true, &listed, false);
        assert_eq!(pick.folders, [String::new()].into());
    }

    #[test]
    fn a_folder_of_an_earlier_run_does_not_stop_ticking_the_last_back_to_all() {
        let listed: Vec<String> = vec!["DCIM".into(), "Download".into()];
        let mut pick = Pick {
            folders: ["Old phone folder".to_string()].into(),
            ..Pick::default()
        };

        click_folder(&mut pick, "DCIM", true, &listed, false);
        assert_eq!(
            pick.folders,
            ["Old phone folder".to_string(), "DCIM".to_string()].into(),
            "kept until all is back"
        );

        click_folder(&mut pick, "Download", true, &listed, false);
        assert!(pick.files && pick.folders.is_empty());
    }

    #[test]
    fn an_empty_list_never_leaves_files_on_with_no_folders() {
        let mut pick = Pick::default();
        set_all_folders(&mut pick, false);
        assert!(!pick.files && pick.folders.is_empty());

        let mut pick = Pick::default();
        click_folder(&mut pick, "DCIM", false, &[], false);
        assert!(!pick.files && pick.folders.is_empty());
    }

    #[test]
    fn a_list_with_holes_never_leaves_or_becomes_all_folders() {
        let listed: Vec<String> = vec!["DCIM".into(), "Download".into()];
        let mut pick = Pick::default();

        click_folder(&mut pick, "DCIM", false, &listed, true);
        assert!(pick.files && pick.folders.is_empty(), "cannot leave all");

        set_all_folders(&mut pick, false);
        click_folder(&mut pick, "DCIM", true, &listed, true);
        click_folder(&mut pick, "Download", true, &listed, true);
        assert_eq!(
            pick.folders,
            ["DCIM".to_string(), "Download".to_string()].into(),
            "never all while the list may have holes"
        );

        click_folder(&mut pick, "DCIM", false, &listed, true);
        assert_eq!(pick.folders, ["Download".to_string()].into());
        set_all_folders(&mut pick, false);
        assert!(!pick.files && pick.folders.is_empty());
        set_all_folders(&mut pick, true);
        assert!(pick.files && pick.folders.is_empty());
    }

    #[test]
    fn more_than_one_phone_or_a_partial_or_sizes_only_list_has_holes() {
        let mut app = after(backed_up(true));
        app.fixture = Fixture::Pixel;
        app.phones = Some(vec![one_adb()]);
        let tally = BTreeMap::from([("DCIM".to_string(), 10)]);
        let list = |partial| FolderList {
            names: vec!["DCIM".into()],
            partial,
        };
        let holes = |app: &App| app.folder_view(Some("R58M"), None, Some(&tally)).holes;

        app.adb_folders = Some(("R58M".into(), Some(Ok(list(false)))));
        assert!(!holes(&app), "a whole list of the one phone");
        app.phones = Some(vec![
            one_adb(),
            Phone::Mtp {
                name: "Jo".into(),
                serial: None,
            },
        ]);
        assert!(
            !holes(&app),
            "maybe the same phone, over Wi-Fi: not backed up"
        );
        app.phones = Some(vec![one_adb(), one_adb()]);
        assert!(holes(&app), "the list is the first phone's alone");
        app.phones = Some(vec![one_adb()]);
        app.adb_folders = Some(("R58M".into(), Some(Ok(list(true)))));
        assert!(holes(&app), "partly read");
        app.adb_folders = Some(("R58M".into(), None));
        let view = app.folder_view(Some("R58M"), None, Some(&tally));
        assert_eq!(view.state, FolderState::Whole, "known sizes can be used");
        assert!(view.holes, "until the quick list is read");
    }

    #[test]
    fn no_folders_stays_none_after_the_settings_are_saved_and_read_again() {
        let mut pick = Pick::default();
        set_all_folders(&mut pick, false);
        let mut prefs = crate::prefs::Prefs::from_kv(|_| None, env::temp_dir().join("default"));
        prefs.pick = pick;

        let kv = prefs.to_kv();
        let map: HashMap<String, String> =
            kv.into_iter().map(|(k, v)| (k.to_string(), v)).collect();
        let again =
            crate::prefs::Prefs::from_kv(|k| map.get(k).cloned(), env::temp_dir().join("default"));

        assert!(!again.pick.files);
        assert!(again.pick.folders.is_empty());
        assert!(!again.pick.saves_files());
    }

    /// Draws the choose window in each of the five folder-list states, checking what it says.
    fn five_folder_states(
        mut base: impl FnMut() -> App,
        mut set: impl FnMut(&mut App, Option<Result<FolderList, String>>),
    ) {
        let mut app = base();
        set(&mut app, None);
        let text = drawn_choose(&mut app);
        assert!(text.contains("Reading the phone…"), "{text}");
        assert!(!text.contains("Try again"), "{text}");

        let mut app = base();
        set(
            &mut app,
            Some(Ok(FolderList {
                names: vec!["DCIM".into()],
                partial: false,
            })),
        );
        let text = drawn_choose(&mut app);
        assert!(text.contains("DCIM"), "{text}");
        assert!(text.contains("All folders"), "{text}");
        assert!(!text.contains("Try again"), "{text}");

        let mut app = base();
        set(
            &mut app,
            Some(Ok(FolderList {
                names: Vec::new(),
                partial: false,
            })),
        );
        let text = drawn_choose(&mut app);
        assert!(
            text.contains("No folders were found on the phone."),
            "{text}"
        );
        assert!(text.contains("All folders"), "{text}");
        assert!(!text.contains("Try again"), "{text}");

        let mut app = base();
        set(&mut app, Some(Err("The phone is locked.".into())));
        let text = drawn_choose(&mut app);
        assert!(text.contains("The phone is locked."), "{text}");
        assert!(text.contains("Try again"), "{text}");
        assert!(!text.contains("Turn on USB debugging"), "{text}");

        let mut app = base();
        set(
            &mut app,
            Some(Ok(FolderList {
                names: vec!["DCIM".into()],
                partial: true,
            })),
        );
        let text = drawn_choose(&mut app);
        assert!(text.contains("DCIM"), "{text}");
        assert!(text.contains("Some folders could not be read."), "{text}");
        assert!(text.contains("Try again"), "{text}");
    }

    #[test]
    fn the_usb_debugging_folder_list_has_five_states() {
        five_folder_states(
            || {
                let mut app = after(backed_up(true));
                app.fixture = Fixture::Pixel;
                app.phones = Some(vec![one_adb()]);
                app
            },
            |app, slot| app.adb_folders = Some(("R58M".into(), slot)),
        );
    }

    #[test]
    fn the_file_transfer_folder_list_has_five_states() {
        five_folder_states(
            || {
                let mut app = after(backed_up(true));
                app.fixture = Fixture::Pixel;
                app.phones = Some(vec![Phone::Mtp {
                    name: "Jo".into(),
                    serial: None,
                }]);
                app
            },
            |app, slot| {
                app.mtp_reading = slot.is_none();
                app.mtp_folders = Some(("Jo".into(), None, slot));
            },
        );
    }

    #[test]
    fn an_empty_folder_stays_listed_after_the_sizes_come() {
        let mut app = after(backed_up(true));
        let ctx = app.ctx.clone();
        assert!(app.apply_fixture(&ctx, "pixel choose").is_empty());
        let serial = app
            .adb_phone()
            .expect("the test data has a phone")
            .0
            .to_string();
        app.adb_folders = Some((
            serial,
            Some(Ok(FolderList {
                names: vec!["DCIM".into(), "Empty".into()],
                partial: false,
            })),
        ));

        let text = drawn_choose(&mut app);

        assert!(text.contains("Empty"), "{text}");
        assert!(
            text.contains("Download"),
            "a folder only the sizes know: {text}"
        );
    }

    #[test]
    fn sizes_alone_after_a_failed_quick_read_are_a_partly_read_list() {
        let mut app = after(backed_up(true));
        app.fixture = Fixture::Pixel;
        app.phones = Some(vec![one_adb()]);
        app.adb_folders = Some(("R58M".into(), Some(Err("quick read failed".into()))));
        app.sizes = Some((
            "R58M".into(),
            Some(Measured {
                files: Some(vec![("DCIM/a.jpg".into(), 10)].into()),
                apps: 0,
            }),
        ));

        let text = drawn_choose(&mut app);

        assert!(text.contains("DCIM"), "{text}");
        assert!(text.contains("Some folders could not be read."), "{text}");
        assert!(text.contains("Try again"), "{text}");
        let view = app.folder_view(
            Some("R58M"),
            None,
            Some(&BTreeMap::from([("DCIM".to_string(), 10)])),
        );
        assert!(matches!(view.state, FolderState::Partial));
        assert!(view.holes);
    }

    #[test]
    fn a_failed_sizes_read_over_usb_debugging_shows_its_reason_not_the_usb_advice() {
        let mut app = after(backed_up(true));
        app.fixture = Fixture::Pixel;
        app.phones = Some(vec![one_adb()]);
        app.sizes = None;
        app.sizes_err = Some((
            "R58M".into(),
            "The sizes on the phone could not be read. Unlock the phone and keep it unlocked."
                .into(),
        ));

        let text = drawn_choose(&mut app);

        assert!(text.contains("could not be read"), "{text}");
        assert!(text.contains("Unlock the phone"), "{text}");
        assert!(text.contains("Try again"), "{text}");
        assert!(!text.contains("Turn on USB debugging"), "{text}");
    }

    #[test]
    fn a_file_transfer_folder_list_goes_when_another_set_of_phones_is_connected() {
        let jo = || Phone::Mtp {
            name: "Jo".into(),
            serial: Some("S1".into()),
        };
        let list = || {
            Some((
                "Jo".into(),
                Some("S1".into()),
                Some(Ok(FolderList {
                    names: vec!["DCIM".into()],
                    partial: false,
                })),
            ))
        };
        let mut app = after(backed_up(true));
        app.fixture = Fixture::Real;
        app.phones = Some(vec![jo()]);
        app.mtp_folders = list();

        app.on_msg(Msg::Phones(vec![jo()]));
        assert!(
            app.mtp_folders.is_none(),
            "the same list sent again after a job may be another phone of that name"
        );

        app.mtp_folders = list();
        app.on_msg(Msg::Phones(vec![jo(), jo()]));
        assert!(app.mtp_folders.is_none(), "two phones are not the one read");

        app.mtp_folders = list();
        app.on_msg(Msg::Phones(vec![jo()]));
        assert!(app.mtp_folders.is_none(), "one of two is not the same set");

        // A second phone of the same name, swapped in with no empty list in between.
        app.mtp_folders = list();
        app.on_msg(Msg::Phones(vec![Phone::Mtp {
            name: "Jo".into(),
            serial: Some("S2".into()),
        }]));
        assert!(
            app.mtp_folders.is_none(),
            "another phone is not the one read"
        );
    }

    #[test]
    fn a_file_transfer_folder_list_goes_when_the_phone_does_and_its_late_answer_is_dropped() {
        let mut app = after(backed_up(true));
        app.fixture = Fixture::Real;
        let first = Phone::Mtp {
            name: "Jo".into(),
            serial: Some("S1".into()),
        };
        let second = Phone::Mtp {
            name: "Jo".into(),
            serial: Some("S2".into()),
        };
        app.phones = Some(vec![first.clone()]);
        app.mtp_folders = Some(("Jo".into(), Some("S1".into()), None));
        app.mtp_reading = true;

        app.on_msg(Msg::Phones(Vec::new()));
        assert!(app.mtp_folders.is_none(), "gone with its phone");
        assert!(app.mtp_reading, "the old read is still under way");

        app.on_msg(Msg::Phones(vec![second.clone()]));
        assert!(app.mtp_folders.is_none(), "a same-name phone starts clean");

        app.take_mtp_folders_answer(
            "Jo",
            Some("S1"),
            Ok(Ok(FolderList {
                names: vec!["Old".into()],
                partial: false,
            })),
        );
        assert!(app.mtp_folders.is_none(), "the late answer is dropped");
        assert!(!app.mtp_reading, "the read is no longer under way");

        // Its answer is not taken for the second phone either.
        app.mtp_folders = Some(("Jo".into(), Some("S2".into()), None));
        app.mtp_reading = true;
        app.take_mtp_folders_answer(
            "Jo",
            Some("S1"),
            Ok(Ok(FolderList {
                names: vec!["Old".into()],
                partial: false,
            })),
        );
        assert!(
            matches!(&app.mtp_folders, Some((_, _, None))),
            "the first phone's late answer is not the second's list"
        );
        assert!(!app.mtp_reading, "the read is no longer under way");

        app.mtp_folders = None;
        app.fixture = Fixture::Pixel;
        let text = drawn_choose(&mut app);
        assert!(text.contains("Reading the phone…"), "{text}");
    }

    #[test]
    fn a_usb_debugging_folder_list_goes_when_its_serial_does() {
        let mut app = after(backed_up(true));
        app.fixture = Fixture::Real;
        app.phones = Some(vec![one_adb()]);
        app.adb_folders = Some((
            "R58M".into(),
            Some(Ok(FolderList {
                names: vec!["DCIM".into()],
                partial: false,
            })),
        ));

        app.on_msg(Msg::Phones(Vec::new()));

        assert!(app.adb_folders.is_none());
    }

    #[test]
    fn an_older_usb_debugging_folder_answer_does_not_fill_a_newer_read() {
        let mut app = after(backed_up(true));
        app.phones = Some(vec![one_adb()]);
        let (old, _) = app.begin_adb_folders_reading("R58M");
        app.adb_folders = None;
        let (new, _) = app.begin_adb_folders_reading("R58M");

        app.take_adb_folders_answer(
            old,
            "R58M",
            Ok(Ok(FolderList {
                names: vec!["Old".into()],
                partial: false,
            })),
        );
        assert!(
            matches!(&app.adb_folders, Some((s, None)) if s == "R58M"),
            "the newer read is still under way"
        );

        app.take_adb_folders_answer(
            new,
            "R58M",
            Ok(Ok(FolderList {
                names: vec!["New".into()],
                partial: false,
            })),
        );
        let Some((_, Some(Ok(list)))) = &app.adb_folders else {
            panic!("the newer answer is taken: {:?}", app.adb_folders);
        };
        assert_eq!(list.names, ["New"]);
    }

    #[test]
    fn a_tool_that_starts_ends_the_quick_folder_read() {
        let mut app = after(backed_up(true));
        app.phones = Some(vec![one_adb()]);
        let (_, reading) = app.begin_adb_folders_reading("R58M");

        app.run_tool("contacts", |_| {
            phone_backup::tools::Done::Text(Ok(String::new()))
        });

        assert!(reading.stopped());
    }

    #[test]
    fn the_test_data_keeps_its_folder_list_when_the_window_closes() {
        let mut app = after(backed_up(true));
        let ctx = app.ctx.clone();
        assert!(app.apply_fixture(&ctx, "many choose").is_empty());
        let closing = egui::RawInput {
            events: vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Default::default(),
            }],
            ..Default::default()
        };

        drawn_choose(&mut app);
        let t = tokens(false);
        let _ = ctx.run_ui(closing, |ui| app.choose_dialog(&ui.ctx().clone(), &t));

        assert!(!app.choosing, "Escape closes the window");
        assert!(app.adb_folders.is_some());
    }

    #[test]
    fn a_job_that_starts_ends_the_quick_folder_read() {
        let mut app = after(backed_up(true));
        app.phones = Some(vec![one_adb()]);
        let (n, reading) = app.begin_adb_folders_reading("R58M");
        assert!(!reading.stopped());

        assert!(app.begin(Job::Verify));
        assert!(reading.stopped(), "a job stops the quick read");

        app.take_adb_folders_answer(n, "R58M", Ok(Err("The phone was unplugged.".into())));
        assert!(
            app.adb_folders.is_none(),
            "a stopped read leaves no failure behind"
        );
        app.busy.store(false, Ordering::Relaxed);
        assert!(!app.running(), "no job runs because of the stopped read");
    }

    #[test]
    fn the_choose_window_names_no_total_after_all_folders_is_unticked() {
        let mut app = after(backed_up(true));
        let ctx = app.ctx.clone();
        assert!(app.apply_fixture(&ctx, "pixel choose").is_empty());
        app.pick.files = false;

        let text = drawn_choose(&mut app);
        assert!(!text.contains("will be backed up"), "{text}");

        app.pick.files = true;
        let text = drawn_choose(&mut app);
        assert!(text.contains("will be backed up"), "{text}");
    }

    #[test]
    fn picking_single_files_with_files_off_does_not_say_no_folder_is_ticked() {
        let mut app = after(backed_up(true));
        let ctx = app.ctx.clone();
        assert!(app.apply_fixture(&ctx, "pixel choose").is_empty());
        app.pick.files = false;
        app.pick.only = Arc::new(["DCIM/Camera/a.jpg".into()].into());

        let text = drawn_choose(&mut app);

        assert!(!text.contains(NO_FOLDERS), "{text}");
        assert!(text.contains("Only the 1 file"), "{text}");
    }

    #[test]
    fn a_backup_of_apps_alone_with_no_apps_says_no_apps_were_found() {
        let mut s = backed_up(true);
        s.files = 0;
        s.copied = 0;
        s.pick = Pick {
            files: false,
            apps: true,
            data: false,
            kinds: [false; 5],
            ..Pick::default()
        };

        let text = end_text(s);

        assert!(
            text.contains("No apps were found on the phone to back up."),
            "{text}"
        );
        assert!(
            !text.contains("No files were found on the phone."),
            "{text}"
        );
    }

    #[test]
    fn try_again_decides_which_folders_and_sizes_to_read() {
        let mut app = after(backed_up(true));
        app.fixture = Fixture::Pixel;
        app.phones = Some(vec![one_adb()]);
        app.adb_folders = Some(("R58M".into(), Some(Err("quick".into()))));
        app.sizes = None;
        app.sizes_err = Some(("R58M".into(), "sizes failed".into()));
        app.measure_after = Some(Instant::now() + MEASURE_AGAIN);
        assert_eq!(
            app.retry_plan(),
            RetryPlan::AdbFoldersAndSizes("R58M".into())
        );

        app.sizes_err = None;
        assert_eq!(app.retry_plan(), RetryPlan::AdbFolders("R58M".into()));

        app.busy.store(true, Ordering::Relaxed);
        assert_eq!(app.retry_plan(), RetryPlan::Nothing);
        app.busy.store(false, Ordering::Relaxed);

        app.adb_folders = Some(("R58M".into(), None));
        assert_eq!(app.retry_plan(), RetryPlan::Nothing);
        app.adb_folders = Some(("R58M".into(), Some(Err("quick".into()))));
        app.sizes = Some(("R58M".into(), None));
        assert_eq!(app.retry_plan(), RetryPlan::Nothing);

        app.sizes = None;
        app.phones = Some(Vec::new());
        assert_eq!(app.retry_plan(), RetryPlan::Nothing, "no phone");

        let mut mtp = after(backed_up(true));
        mtp.fixture = Fixture::Pixel;
        mtp.phones = Some(vec![Phone::Mtp {
            name: "Jo".into(),
            serial: None,
        }]);
        mtp.mtp_folders = Some(("Jo".into(), None, Some(Err("bad".into()))));
        assert_eq!(mtp.retry_plan(), RetryPlan::MtpFolders("Jo".into(), None));
        mtp.mtp_folders = Some(("Jo".into(), None, None));
        mtp.mtp_reading = true;
        assert_eq!(mtp.retry_plan(), RetryPlan::Nothing);
        mtp.mtp_reading = false;
        assert_eq!(
            mtp.retry_plan(),
            RetryPlan::Nothing,
            "a read in progress is still busy"
        );
    }

    #[test]
    fn try_again_starts_nothing_while_a_job_or_a_read_runs() {
        let mut app = after(backed_up(true));
        app.fixture = Fixture::Pixel;
        app.phones = Some(vec![one_adb()]);
        app.adb_folders = Some(("R58M".into(), Some(Err("quick".into()))));
        app.sizes_err = Some(("R58M".into(), "sizes failed".into()));
        app.measure_after = Some(Instant::now() + MEASURE_AGAIN);
        app.busy.store(true, Ordering::Relaxed);
        let asked = app.sizes_asked;

        app.retry_folders();

        assert_eq!(app.sizes_asked, asked);
        assert!(matches!(&app.adb_folders, Some((_, Some(Err(_))))));
        assert!(app.sizes_err.is_some());
        assert!(app.measure_after.is_some());
        app.busy.store(false, Ordering::Relaxed);

        app.adb_folders = Some(("R58M".into(), None));
        app.retry_folders();
        assert!(matches!(&app.adb_folders, Some((s, None)) if s == "R58M"));
        assert!(app.sizes_err.is_some());
        assert!(app.measure_after.is_some());

        let mut mtp = after(backed_up(true));
        mtp.fixture = Fixture::Pixel;
        mtp.phones = Some(vec![Phone::Mtp {
            name: "Jo".into(),
            serial: None,
        }]);
        mtp.mtp_folders = Some(("Jo".into(), None, None));
        mtp.mtp_reading = true;
        mtp.retry_folders();
        assert!(mtp.mtp_reading);
        assert!(matches!(&mtp.mtp_folders, Some((n, _, None)) if n == "Jo"));
    }
}
