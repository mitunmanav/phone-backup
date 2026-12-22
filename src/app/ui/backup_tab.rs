use super::progress::{
    done_note, finished_with, running_words, sizes_reading, tile_progress, time_left_guess,
    with_speed,
};
use crate::*;
use egui::{Pos2, pos2};

const ICON_FOLDER: &str = "\u{E8B7}";
/// Glyph, name and a note, for `KINDS` in order, then Apps, then each kind of personal data in
/// the order of [`PERSONAL_TILES`].
const TILES: [(&str, &str, &str); 10] = [
    ("\u{E91B}", KINDS[0], msg!("All pictures")),
    ("\u{E714}", KINDS[1], msg!("Clips")),
    ("\u{E8D6}", KINDS[2], msg!("Music, voice")),
    ("\u{E8A5}", KINDS[3], msg!("PDFs, Office files")),
    ("\u{E8B7}", KINDS[4], msg!("Everything else")),
    ("\u{E71D}", msg!("Apps"), msg!("Without logins")),
    ("\u{E77B}", msg!("Contacts"), msg!("People, numbers")),
    ("\u{E717}", msg!("Call history"), msg!("Calls in and out")),
    ("\u{E8BD}", msg!("Messages"), msg!("Texts, pictures")),
    ("\u{E787}", msg!("Calendar"), msg!("Events")),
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
    msg!("Installing the helper app"),
    msg!(
        "Most phones show nothing. If yours asks, tap Install. Android may call the helper harmful, because it is not from the Play Store and reads contacts, calls, messages and the calendar: tap More details, then Install anyway. It is removed again at the end, unless Settings keeps it between backups."
    ),
);

/// After the line about WhatsApp's chat backups on the phone.
const WA_FRESH: &str = msg!(
    "The backup copies the chat backup as it is: for today's chats, tap Back up in WhatsApp first (Settings, Chats, Chat backup)."
);

/// What the phone's WhatsApp chat backups are, in one line; None when there are none.
fn whatsapp_line(found: &[whatsapp::Chats]) -> Option<String> {
    if found.is_empty() {
        return None;
    }
    let each: Vec<String> = found.iter().map(whatsapp::Chats::words).collect();
    Some(format!("{} {}", each.join(" "), tr(WA_FRESH)))
}

/// Under "Ready to back up" while contacts and messages are picked.
/// Under the backup button while two phones are in File transfer mode.
const TWO_PHONES: &str =
    msg!("Two phones are in File transfer mode. Unplug one, or turn on USB debugging on it.");
const HELPER_NOTE: &str = msg!(
    "To save personal data, a helper app goes on the phone and is removed after. Android may warn about it, as it is not from the Play Store."
);

/// Above the tiles when the drive the backups go to says it is failing.
const DRIVE_FAILING: &str = msg!(
    "The drive your backups go to says it may fail soon. Choose a folder on another drive in Settings, and copy your older backups there too."
);

/// Under the steps while no phone shows up. Phones with Android 16's Advanced Protection, and
/// many others, take no new USB connection while they are locked.
const NOTHING_SHOWS: &str = msg!(
    "Plugged in and still nothing? Newer phones block USB while they are locked: unlock it, unplug it and plug it in again. Some cables only charge: try another one."
);

/// Under a Samsung phone that is in File transfer mode alone: its Auto Blocker stops USB
/// debugging without a word on the computer.
const AUTO_BLOCKER: &str = msg!(
    "Is USB debugging on already, or greyed out? Samsung's Auto Blocker stops it: turn it off in Settings, Security and privacy, and on again after the backup."
);

/// True for the name a Samsung phone in File transfer mode gives itself.
fn is_samsung(name: &str) -> bool {
    let name = name.to_lowercase();
    ["samsung", "galaxy", "sm-"]
        .iter()
        .any(|own| name.starts_with(own))
}

/// The bottom bar with nothing picked, and with nothing to copy.
const NOTHING_PICKED: &str = msg!("Tick at least one tile above.");
const NOTHING_TO_COPY: &str =
    msg!("The folders picked hold no files of the types picked. Choose other folders or tiles.");

/// The window that picks folders, single files, a size limit and checking, and its button.
const CHOOSE_TITLE: &str = msg!("Choose folders and files");
const CHOOSE_BUTTON: &str = msg!("Choose folders and files…");

/// Under the tiles while "Check file contents" is on, as it makes a backup slower.
const CHECKING_EVERY_FILE: &str = msg!("Checking every file: slower.");

/// In the choose window when no folder is ticked.
const NO_FOLDERS: &str = msg!(
    "No folder is ticked, so no photos, videos or other files are backed up. Tick a folder, or All folders, to back them up."
);

/// How many files that could not be copied are named on screen when the report was not saved.
const SHOWN_ERRORS: usize = 20;

/// How long after a reading of the phone's sizes that was cut short or failed it is read again.
const MEASURE_AGAIN: Duration = Duration::from_secs(30);
/// How often the room left on the backup folder's drive is read again.
const FREE_AGAIN: Duration = Duration::from_secs(30);

/// The switch that lets the connected phone back itself up when plugged in.
const AUTO_SWITCH: &str = msg!("Back up this phone by itself when it is plugged in");

/// What the switch does, on hover.
const AUTO_HOW: &str = msg!(
    "Once a day, while Phone Backup is open, into the same backup folder and with the same choices as its last backup made here. It waits when another job is running, the phone's battery is low and not charging, or the backup drive has no room."
);

/// What "Check file contents" costs: over File transfer every file comes from the phone again.
fn check_contents_note(file_transfer: bool) -> &'static str {
    if file_transfer {
        tr(
            "Also copies a file that changed without a new size or date. Slower: every file is downloaded again.",
        )
    } else {
        tr(
            "Also copies a file that changed without a new size or date. Slower: every file is read again.",
        )
    }
}

/// True when nothing can keep the phone awake during a backup: in File transfer mode, or when no
/// charger powers a phone, so "stay awake while charging" does nothing.
fn may_lock(phones: &[Phone], mtp_only: bool) -> bool {
    mtp_only
        || phones.iter().any(|p| {
            matches!(
                p,
                Phone::Adb {
                    charging: Some(false),
                    ..
                }
            )
        })
}

/// The line under the tiles: which folders the photos and files come from, and the size limit,
/// in plain words. The types are on the tiles themselves. Empty with no files picked.
fn folders_line(pick: &Pick) -> String {
    match pick.only.len() {
        0 => {}
        1 => return tr("Only 1 picked file.").into(),
        n => return tf!("Only {} picked files.", n),
    }
    if !pick.files || !pick.kinds.contains(&true) {
        return String::new();
    }
    let folders = if pick.folders.is_empty() {
        tr("All folders").to_string()
    } else {
        let mut names: Vec<String> = pick
            .folders
            .iter()
            .filter(|f| !f.is_empty())
            .cloned()
            .collect();
        if pick.folders.contains("") {
            names.push(tr("files not in any folder").into());
        }
        tf!("Only {}", and_list(&names))
    };
    let line = match pick.max_size {
        Some(most) => tf!("{}, skipping files over {}", folders, size(most)),
        None => folders,
    };
    match backup::skip::words(&pick.skip) {
        Some(left_out) => format!("{line}. {left_out}"),
        None => line,
    }
}

/// A choice's row: a tick, its words and its size; true when the tick changed.
type Row<'a> = &'a dyn Fn(&mut egui::Ui, &mut bool, bool, String, Option<u64>) -> bool;

/// The phone's apps for the choose dialog: None while they are read.
pub(crate) type AppList = Option<Result<Vec<phone_backup::manage::AppInfo>, String>>;

const SETUP_NOTE: &str = msg!(
    "Saved with personal data: display, sound and accessibility settings, dark mode, ringtones, the wallpaper (Android 12 and older), default apps and Wi-Fi network names. Saved with apps: each app's version, where it came from and its permissions."
);

/// Where Messages is in `restore::PERSONAL` and so in `Pick::personal`.
const MESSAGES_TILE: usize = 3;
const MESSAGES_OFF: &str =
    msg!("Messages are not backed up. Turn on Messages on the page to choose conversations.");
const BLOCKED_NOTE: &str = msg!(
    "With personal data. The phone asks to make Phone Backup Helper the messages app for a moment, then to switch back, as only the messages app may read and add blocked numbers."
);

const APPS_OFF: &str = msg!("Apps are not backed up: Apps is turned off on the Backup page.");
const APPS_NEED_DEBUGGING: &str = msg!("Turn on USB debugging to choose apps.");

/// The user's apps, each with a tick and its size, found by the words typed above them. Only
/// the apps the user installed: the system's come with the phone and are never saved.
fn app_choice(
    ui: &mut egui::Ui,
    t: &Tokens,
    chosen: &mut BTreeSet<String>,
    list: &[phone_backup::manage::AppInfo],
    filter: &mut String,
    row: Row,
) {
    let own: Vec<&phone_backup::manage::AppInfo> = list.iter().filter(|a| !a.system).collect();
    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(filter)
                .hint_text(tr("Find an app"))
                .desired_width(180.0),
        );
        if ui.small_button(tr("All")).clicked() {
            chosen.extend(own.iter().map(|a| a.package.clone()));
        }
        if ui.small_button(tr("None")).clicked() {
            chosen.clear();
        }
    });
    let words = filter.trim().to_lowercase();
    egui::ScrollArea::vertical()
        .id_salt("choose_apps")
        .max_height(180.0)
        .show(ui, |ui| {
            for app in own
                .iter()
                .filter(|a| a.package.to_lowercase().contains(&words))
            {
                let mut on = chosen.contains(&app.package);
                let size = (app.size > 0).then_some(app.size);
                if row(ui, &mut on, true, app.package.clone(), size) {
                    if on {
                        chosen.insert(app.package.clone());
                    } else {
                        chosen.remove(&app.package);
                    }
                }
            }
        });
    ui.label(RichText::new(tf!("{} of {} apps chosen.", chosen.len(), own.len())).color(t.muted));
}

/// The choices a saved set holds: what to back up and how, not the restore's own settings.
fn same_choices(a: &Pick, b: &Pick) -> bool {
    crate::prefs::pick_json(a) == crate::prefs::pick_json(b)
}

/// Takes the choices of `saved` into `pick`, keeping the restore's own settings.
fn use_choices(pick: &mut Pick, saved: &Pick) {
    *pick = Pick {
        space_unknown_ok: pick.space_unknown_ok,
        check_before_restore: pick.check_before_restore,
        check_after_restore: pick.check_after_restore,
        ..saved.clone()
    };
}

/// The choices saved under names of the user's own: one to use, deleting it, and saving the
/// current ones under a new name.
fn saved_choices(
    ui: &mut egui::Ui,
    pick: &mut Pick,
    saved: &mut BTreeMap<String, Pick>,
    naming: &mut String,
) {
    let current = saved
        .iter()
        .find(|(_, p)| same_choices(p, pick))
        .map(|(name, _)| name.clone());
    ui.horizontal_wrapped(|ui| {
        ui.label(tr("Saved choices"));
        let shown = match (&current, saved.is_empty()) {
            (Some(name), _) => name.clone(),
            (None, true) => tr("None saved yet").into(),
            (None, false) => tr("Pick saved choices").into(),
        };
        ui.add_enabled_ui(!saved.is_empty(), |ui| {
            let r = egui::ComboBox::from_id_salt("saved_picks")
                .selected_text(shown)
                .show_ui(ui, |ui| {
                    for (name, p) in saved.iter() {
                        if ui
                            .selectable_label(current.as_ref() == Some(name), name)
                            .clicked()
                        {
                            use_choices(pick, p);
                        }
                    }
                });
            named(&r.response, tr("Saved choices"));
        });
        if let Some(name) = &current
            && ui.small_button(tr("Delete")).clicked()
        {
            saved.remove(name);
        }
    });
    if current.is_none() {
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(naming)
                    .hint_text(tr("A name for these choices"))
                    .desired_width(200.0),
            );
            let name = naming.trim().to_string();
            if ui
                .add_enabled(
                    !name.is_empty(),
                    egui::Button::new(tr("Save these choices")),
                )
                .clicked()
            {
                saved.insert(name, pick.clone());
                naming.clear();
            }
        });
    }
}

/// What a backup takes, for the bottom bar: the size of its files and apps when known (`bytes`),
/// then the kinds of personal data picked, `kinds`. None when there is nothing to say.
fn what_goes(bytes: Option<String>, kinds: &[String]) -> Option<String> {
    let parts: Vec<String> = bytes.into_iter().chain(kinds.iter().cloned()).collect();
    let said = and_list(&parts);
    let mut letters = said.chars();
    let first = letters.next()?;
    Some(first.to_uppercase().chain(letters).collect())
}

/// Where a backup keeps its contacts, written with this system's folder sign, and what the file
/// holds of their photos.
fn contacts_note() -> String {
    let file = Path::new("data").join("contacts.vcf");
    tf!(
        "Contacts are in {}, which Google Contacts or any phone can import. {}",
        file.display(),
        phone_backup::backup::CONTACT_PHOTOS
    )
}

/// Ticks or unticks the folder `name`. Unticking the last one leaves files out of the backup
/// altogether, as no folder means no files; ticking one then backs up that folder alone.
fn tick_folder(pick: &mut Pick, name: &str, on: bool) {
    if on {
        if !pick.files {
            pick.files = true;
            pick.folders.clear();
        }
        pick.folders.insert(name.to_string());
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
    if !pick.files {
        pick.files = true;
        pick.kinds = [false; 5];
    }
    pick.kinds[k] = !pick.kinds[k];
}

impl App {
    /// A few seconds in, so the first batch does not give a wild guess.
    pub(crate) fn time_left_now(&self) -> Option<String> {
        if self.paused_at.is_some() {
            return Some(tr("Paused").into());
        }
        // No clock yet, or a check of file contents before the copy: no time left to guess.
        if !self.timed {
            return None;
        }
        let spent = self.progress_from.elapsed().as_secs_f32();
        time_left_guess(self.tiles, self.fraction, spent)
            .map(|left| with_speed(left, self.speed.per_second()))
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
        let above = ctx.layer_painter(egui::LayerId::new(egui::Order::Middle, key("layer")));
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
            Phase::Stopped => (self.stopped_at.unwrap_or(0.0), false),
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
                put_said(ui, at, align, txt(text, 12.0, 400.0, t.muted), 160.0);
            }
        };
        match phase {
            Phase::Idle => {}
            Phase::Running => {
                let percent = lang::percent((self.fraction.unwrap_or(0.0) * 100.0).floor());
                tabular(ui, mid, align, &percent, |s| txt(s, size, 600.0, t.ink));
                note(&self.time_left_now().unwrap_or_default());
            }
            Phase::Stopped => {
                put_said(
                    ui,
                    mid,
                    align,
                    txt(tr("Stopped"), size, 600.0, t.ink),
                    150.0,
                );
                if unplugged {
                    note(tr("Phone unplugged"));
                }
            }
            Phase::Done(_) => {
                put_said(ui, mid, align, txt(done_word, size, 600.0, t.accent), 150.0);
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
        if (self.job == Job::Backup && phase != Phase::Idle) || (phase == Phase::Idle && connected)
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
            let shown = self.adb_phone().map(|p| p.0);
            let (glyph, size) = self.device_icon(shown.as_deref(), 36.0);
            icon(ui, phone, glyph, size, mix(t.muted, t.ink, plug));
            icon(ui, folder, ICON_FOLDER, 36.0, mix(t.ink, t.accent, seal));
            badge(ui, t, folder + vec2(FOLDER - 3.0, 17.0), seal);
        }

        // What each end says.
        let free = self.free_space();
        let free_words = free.map_or(String::new(), |f| {
            tf!(concat!("{} free on ", phone_backup::this_pc!()), size(f))
        });
        let dest_name = self.dest.file_name().map_or_else(
            || self.dest.display().to_string(),
            |n| n.to_string_lossy().into(),
        );
        let allow = self
            .phones
            .as_ref()
            .is_some_and(|p| p.contains(&Phone::Unauthorized));
        let (name, how) = match (adb.as_slice(), mtp) {
            ([(model, _)], _) => (
                model.clone(),
                self.adb_phone()
                    .map_or(String::new(), |p| self.phone_note(&p.0)),
            ),
            ([_, ..], _) => (
                tf!("{} phones", adb.len()),
                adb.iter()
                    .map(|(m, _)| m.as_str())
                    .collect::<Vec<_>>()
                    .join(", "),
            ),
            (_, Some(_)) if self.two_in_file_transfer() => (
                tr("Two phones in File transfer mode").to_string(),
                tr("Unplug one, or turn on USB debugging on it").to_string(),
            ),
            (_, Some(name)) => (name, tr("File transfer mode").to_string()),
            _ if phase == Phase::Running => (tr("Your phone").to_string(), String::new()),
            _ if self.phones.is_none() => (tr("Looking for your phone").to_string(), String::new()),
            _ if allow => (
                tr("Tap Allow on your phone").to_string(),
                tr("Unlock it to see the question").to_string(),
            ),
            _ => (
                tr("No phone yet").to_string(),
                tr("Plug it in with a USB cable and unlock it").to_string(),
            ),
        };
        let percent = self.fraction.map(|f| lang::percent((f * 100.0).floor()));
        let (word, word_ink, word_note) = match phase {
            Phase::Idle => (None, t.ink, String::new()),
            Phase::Running => (percent, t.ink, self.time_left_now().unwrap_or_default()),
            Phase::Stopped => (Some(tr("Stopped").to_string()), t.ink, String::new()),
            Phase::Done(n) => {
                let copied: usize = match &self.result {
                    Some(Ok(done)) => done.iter().map(|s| s.copied).sum(),
                    _ => 0,
                };
                let note = if copied == 0 && n == 0 {
                    tr("Nothing new to copy").to_string()
                } else {
                    tf!("{} copied", files(copied))
                };
                if n == 0 {
                    (Some(tr("Backed up").to_string()), t.accent, note)
                } else {
                    (Some(tr("Finished").to_string()), t.warning, note)
                }
            }
        };
        response.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::Role::Image,
                true,
                tf!(
                    "{}. {}. {}. {}. Saves to {}. {}.",
                    name,
                    how,
                    word.as_deref().unwrap_or_default(),
                    word_note,
                    dest_name,
                    free_words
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
                Phase::Idle if free_words.is_empty() => tf!("To {}", dest_name),
                Phase::Idle => tf!("To {}, {}", dest_name, free_words),
                _ => word_note.clone(),
            };
            let name_max = word.as_ref().map_or(full, |word| {
                full - outcome_room(ui, word, title_size) - 18.0
            });
            put_said(ui, pos2(lx, by), left_top, title(&name), name_max);
            put_said(ui, pos2(lx, sub_y), left_top, sub(&line), full);
        } else {
            let right_max = full / 2.0 - 80.0;
            let left_max = if word.is_some() {
                right_max
            } else {
                full * 0.6
            };
            put_said(ui, pos2(lx, by), left_top, title(&name), left_max);
            put_said(ui, pos2(lx, sub_y), left_top, sub(&how), left_max);
            // The whole path, so where backups go is plain without opening Settings; cut in the
            // middle when long. Dropped 4 points so its baseline meets the larger name.
            let path = self.dest.display().to_string();
            let path = short_path_in(ui, &path, 13.0, 600.0, right_max);
            let shown = put_said(
                ui,
                pos2(rx, by + 4.0),
                Align2::RIGHT_TOP,
                txt(&path, 13.0, 600.0, t.ink),
                right_max,
            );
            ui.interact(shown, ui.scope_id().with("dest"), egui::Sense::hover())
                .on_hover_text(self.dest.display().to_string());
            put_said(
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
            put_said(ui, pos2(mid, sub_y), mid_align, sub(&word_note), 160.0);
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
        let (glyph, size) = self.device_icon(self.adb_phone().map(|p| p.0).as_deref(), 44.0);
        let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(card));
        let drawn = egui::Frame::new()
            .fill(t.surface)
            .stroke(Stroke::new(1.0, t.border))
            .corner_radius(12)
            .inner_margin(24)
            .show(&mut ui, |ui| {
                ui.set_width(width - 48.0);
                ui.vertical_centered(|ui| {
                    let (r, _) =
                        ui.allocate_exact_size(egui::Vec2::splat(size), egui::Sense::hover());
                    icon(ui, r.center(), glyph, size, t.accent);
                    ui.add_space(8.0);
                    ui.label(txt(tr(INSTALL_CARD.0), 22.0, 600.0, t.ink));
                    ui.add_space(6.0);
                    ui.add(egui::Label::new(txt(tr(INSTALL_CARD.1), 13.0, 400.0, t.muted)).wrap());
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
        // Sizes are of the first phone: with more, they would say the wrong thing.
        let measured = if adb.len() == 1 {
            self.measured()
                .map(|(apps, t)| (apps, t.kinds.map(u64::from), t.total.into()))
        } else {
            None
        };
        let file_count = if adb.len() == 1 {
            self.measured().map(|(_, t)| t.count)
        } else {
            None
        };
        let drive_failing = self.drive_failing();
        let sizes_err = self.sizes_problem(adb.len(), measured.is_some());
        let lock_warning = self.lock_warning(ready, mtp_only, busy);
        // What the next backup copies, how long that takes and the room after it, for one phone.
        let estimate = if adb.len() == 1 && !busy {
            self.read_held();
            let files_on = self.pick.files && self.pick.kinds.contains(&true);
            self.estimate(files_on, self.pick.apps)
        } else {
            None
        };
        let room_warning = estimate.as_ref().and_then(|e| e.1.clone());
        // WhatsApp's own chat backup goes with the files: when it was made, for one phone.
        let whatsapp = if adb.len() == 1 && !busy && self.pick.files {
            self.wa_on_phone()
        } else {
            None
        };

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
            + f32::from(u8::from(room_warning.is_some()))
            + f32::from(u8::from(whatsapp.is_some()))
            + f32::from(u8::from(slow_cable.is_some()))
            + 2.0 * f32::from(u8::from(drive_failing));
        let limits_row = 24.0
            * f32::from(
                u8::from(!folders_line(&self.pick).is_empty())
                    + u8::from(self.pick.check_contents)
                    + u8::from(self.cloud_row_shown()),
            );
        // The switch for a phone that backs itself up, and what became of the last plug-in.
        let auto_folder = if busy { None } else { self.auto_folder() };
        let auto_rows = f32::from(u8::from(auto_folder.is_some()))
            + f32::from(u8::from(self.auto_said.is_some()));
        // The body starts below the page heading, which this leaves out.
        let rest = ui.clip_rect().bottom()
            - ui.cursor().top()
            - 14.0
            - 8.0
            - HIT
            - 3.0 * ui.spacing().item_spacing.y
            - low * 28.0
            - limits_row
            - auto_rows * 24.0;
        let min = if width < 560.0 { 136.0 } else { 148.0 };
        let hero = (rest - block).clamp(min, 300.0);
        self.hero(ui, t, hero);
        ui.add_space(8.0);
        self.battery_warnings(ui, t);
        if let Some(w) = &lock_warning {
            ui.add(egui::Label::new(RichText::new(translate(w)).color(t.warning)).wrap());
        }
        if let Some(why) = sizes_err {
            ui.add(egui::Label::new(RichText::new(translate(&why)).color(t.warning)).wrap());
        }
        if let Some(warning) = &room_warning {
            ui.add(egui::Label::new(RichText::new(translate(warning)).color(t.warning)).wrap());
        }
        if let Some(chats) = &whatsapp {
            ui.add(egui::Label::new(muted(&translate(chats))).wrap());
        }
        if let Some(said) = &self.auto_said {
            ui.add(egui::Label::new(muted(&translate(said))).wrap());
        }
        if drive_failing {
            ui.add(egui::Label::new(RichText::new(tr(DRIVE_FAILING)).color(t.error)).wrap());
        }
        if let Some(slow) = slow_cable {
            let ink = match slow {
                phone::SlowCable::Crawls => t.warning,
                phone::SlowCable::CouldBeFaster => t.muted,
            };
            ui.add(egui::Label::new(RichText::new(translate(slow.advice())).color(ink)).wrap());
        }

        let phase = self.phase();
        if ready {
            ui.horizontal(|ui| {
                ui.set_min_height(HIT);
                let heading = match phase {
                    Phase::Running => tr("Backing up"),
                    Phase::Done(_) => tr("What was backed up"),
                    Phase::Stopped => tr("What was copied"),
                    Phase::Idle => tr("Click what to back up"),
                };
                ui.label(txt(heading, 13.0, 600.0, t.ink));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if phase == Phase::Idle && quiet(ui, t, tr(CHOOSE_BUTTON), true).clicked() {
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
                ui.label(txt(tr(CHECKING_EVERY_FILE), 12.0, 400.0, t.muted));
            }
            if let Some(folder) = auto_folder {
                let mut on = self.auto.contains_key(&folder);
                let switch = ui
                    .checkbox(&mut on, tr(AUTO_SWITCH))
                    .on_hover_text(tr(AUTO_HOW));
                if switch.changed() {
                    if on {
                        self.auto_picks.insert(folder.clone(), self.pick.clone());
                        self.auto.insert(folder, 0);
                    } else {
                        self.auto_picks.remove(&folder);
                        self.auto.remove(&folder);
                    }
                }
            }
            if self.cloud_row_shown() {
                self.cloud_backup_row(ui, t, phase == Phase::Idle);
            }
            if adb.len() > 1 {
                ui.label(muted(tr("Each phone gets its own backup folder.")));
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
                    ui.label(muted(if self.adb_ok {
                        tr("Turn on USB debugging to include apps, contacts and messages.")
                    } else {
                        tr("USB debugging also needs adb, Google's free tool.")
                    }));
                    if mtp.as_deref().is_some_and(is_samsung) {
                        ui.add(egui::Label::new(muted(tr(AUTO_BLOCKER))).wrap());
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
                        tr("Unlock the phone. It asks whether to allow USB debugging from this computer."),
                    )
                    .wrap(),
                );
            } else {
                ui.horizontal(|ui| {
                    ui.set_min_height(HIT - 14.0);
                    ui.label(txt(tr("Connect your phone"), 13.0, 600.0, t.ink));
                });
                if bad_usb {
                    ui.add(
                        egui::Label::new(
                            RichText::new(
                                tr("Windows found a USB device it cannot use. If that is your phone, unplug it, unlock it and plug it in again. Still nothing? Try another cable and USB port: some cables only charge."),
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
                                tr("A phone is plugged in, but USB debugging is not answering. Unplug it, unlock it and plug it in again. Still nothing? Turn USB debugging off and on again in Developer options."),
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
                        tr("Unlock the phone, then plug it into this computer with a USB cable."),
                        tr("Tap the USB notification on it and choose File transfer."),
                        tr("For apps, contacts and messages, also turn on USB debugging."),
                    ],
                );
                ui.add(egui::Label::new(muted(tr(NOTHING_SHOWS))).wrap());
                if !self.adb_ok {
                    ui.label(muted(tr(
                        "USB debugging also needs adb, Google's free tool.",
                    )));
                }
            }
            ui.add_space(10.0);
            self.connect_help(ui, t, true);
        }

        let files_on = self.pick.files && self.pick.kinds.contains(&true);
        let apps_on = !mtp_only && self.pick.apps;
        let picked = files_on || apps_on || (!mtp_only && self.pick.saves_personal());
        let name = match (adb.as_slice(), mtp) {
            ([(model, _)], _) => model.clone(),
            ([_, ..], _) => tf!("{} phones", adb.len()),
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
            .and_then(|(apps, _, total)| {
                let bytes = if files_on { total } else { 0 } + if apps_on { apps } else { 0 };
                (bytes > 0).then(|| match self.free.as_ref().and_then(|f| f.1) {
                    Some(free) if bytes > free => {
                        tf!("needs up to {}, only {} free", size(bytes), size(free))
                    }
                    _ => tf!("about {}", size(bytes)),
                })
            });
        let kinds: Vec<String> = if personal_on {
            PERSONAL_TILES
                .iter()
                .zip(&TILES[FIRST_PERSONAL..])
                .filter(|(p, _)| self.pick.personal[**p])
                .map(|(_, tile)| lang::inside(tr(tile.1)))
                .collect()
        } else {
            Vec::new()
        };
        // The helper is said before the phone shows its install screen, so the user expects it.
        let what = match estimated {
            Some(line) if kinds.is_empty() => Some(line.trim_end_matches('.').to_string()),
            Some(line) => Some(tf!("{} Also {}", line, and_list(&kinds))),
            None => what_goes(bytes, &kinds),
        };
        let needs = what.map(|what| match personal_on {
            true => format!("{what}. {}", tr(HELPER_NOTE)),
            false => what,
        });
        // A phone that failed has no report: its reason is on screen.
        let report_saved = self.phones_failed.is_empty()
            && matches!(&self.result, Some(Ok(done)) if done.iter().all(|s| s.report_saved));
        let (title, note) = match phase {
            Phase::Running if self.again => (
                running_words(&self.status, &self.now).0,
                tr("The unlocked backup runs when this one ends.").into(),
            ),
            Phase::Running => running_words(&self.status, &self.now),
            Phase::Done(0) => (
                tr("Backup finished").into(),
                done_note(0, report_saved).into(),
            ),
            Phase::Done(n) => (finished_with(n), done_note(n, report_saved).into()),
            Phase::Stopped => (
                self.stopped_at.map_or(tr("Backup stopped").into(), |f| {
                    tf!("Stopped at {}%", (f * 100.0).floor())
                }),
                tr("Copied files are safe.").into(),
            ),
            Phase::Idle if !ready => (tr("Connect a phone to start").into(), String::new()),
            Phase::Idle if two_mtp => (
                tr("Connect one phone at a time").into(),
                tr(TWO_PHONES).into(),
            ),
            Phase::Idle if !picked => (
                tr("Pick something to back up").into(),
                tr(NOTHING_PICKED).into(),
            ),
            Phase::Idle if nothing_to_copy => {
                (tr("Nothing to back up").into(), tr(NOTHING_TO_COPY).into())
            }
            Phase::Idle if adb.len() > 1 => {
                (tf!("Ready to back up {}", name), needs.unwrap_or_default())
            }
            Phase::Idle => (tr("Ready to back up").into(), needs.unwrap_or_default()),
        };
        let note = if !ready && phase == Phase::Stopped {
            tr("Connect a phone to try again.").into()
        } else {
            note
        };
        let open = match (phase, &self.result) {
            (Phase::Done(_), Some(Ok(done))) => Some(match done.as_slice() {
                [one] => one.root.clone(),
                _ => self.dest.clone(),
            }),
            _ => None,
        };
        Cmd {
            title,
            note,
            label: match phase {
                Phase::Done(_) => tr("Open folder"),
                Phase::Stopped => tr("Try again"),
                _ => tr("Back up now"),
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

    /// How to get a phone connected: the help page, and Wi-Fi when `wifi`. Without adb, the way
    /// to get it comes first.
    pub(crate) fn connect_help(&mut self, ui: &mut egui::Ui, t: &Tokens, wifi: bool) {
        // While a job runs, Wi-Fi waits; Settings and Help open, as from the bar.
        let free = !self.running();
        ui.horizontal_wrapped(|ui| {
            if !self.adb_ok && quiet(ui, t, tr("Get adb in Settings"), true).clicked() {
                self.go(Tab::Settings);
            }
            if quiet(ui, t, tr("How to turn on USB debugging"), true).clicked() {
                self.help_from = self.tab;
                self.go(Tab::Help);
            }
            if wifi && quiet(ui, t, tr("Connect over Wi-Fi"), free).clicked() {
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
        measured: Option<(u64, [u64; 5], u64)>,
    ) {
        let (cols, each) = tile_grid_most(ui.available_width(), room, TILES.len(), TILES_ACROSS);
        let full = ui.available_width();
        let sized = |bytes: u64| match bytes {
            0 => tr("None found").to_string(),
            n => size(n),
        };
        let stopped = phase == Phase::Stopped;
        let progress = self
            .tiles
            .filter(|_| self.job == Job::Backup && (phase == Phase::Running || stopped));
        for (row, chunk) in TILES.chunks(cols).enumerate() {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = TILE_GAP;
                for (k, (glyph, name, note)) in chunk.iter().enumerate() {
                    let i = row * cols + k;
                    let dim = i >= KINDS.len() && mtp_only;
                    let on = match i {
                        5 => !dim && self.pick.apps,
                        FIRST_PERSONAL.. => {
                            !dim && self.pick.data
                                && self.pick.personal[PERSONAL_TILES[i - FIRST_PERSONAL]]
                        }
                        k => self.pick.files && self.pick.kinds[k],
                    };
                    let line = match (i, measured, progress) {
                        _ if dim => tr("Not in this mode").to_string(),
                        _ if on && phase == Phase::Done(0) => tr("Copied").to_string(),
                        (0..6, _, Some((done, total))) if on => {
                            tile_progress(done[i], total[i], stopped)
                        }
                        // Personal data is saved once the files are in.
                        (FIRST_PERSONAL.., _, Some((done, total))) if on => match stopped {
                            true => tr("Not copied").to_string(),
                            false if done == total => tr("Saving").to_string(),
                            false => tr("Waiting").to_string(),
                        },
                        (0..5, Some((_, kinds, _)), _) => sized(kinds[i]),
                        (5, Some((apps, ..)), _) => sized(apps),
                        _ => tr(note).to_string(),
                    };
                    // A lone tile on the last row takes the whole row.
                    let this = if chunk.len() == 1 {
                        vec2(full, each.y)
                    } else {
                        each
                    };
                    let item = (*glyph, tr(name), line.as_str());
                    if tile(ui, t, item, on, phase != Phase::Idle, dim, this) {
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

    /// The backup folder of the one USB-debugging phone, once read: only a phone backed up
    /// here before can back itself up.
    pub(crate) fn auto_folder(&self) -> Option<PathBuf> {
        let (serial, _) = self.adb_phone()?;
        if self.connected().0.len() != 1 {
            return None;
        }
        match &self.held {
            Some((s, d, Some(Ok(Some((root, _)))))) if *s == serial && *d == self.dest => {
                Some(root.clone())
            }
            _ => None,
        }
    }

    /// The first USB-debugging phone's serial and model.
    pub(crate) fn adb_phone(&self) -> Option<(String, String)> {
        self.phones.iter().flatten().find_map(|p| match p {
            Phone::Adb { serial, model, .. } => Some((serial.clone(), model.clone())),
            _ => None,
        })
    }

    /// Reads the sizes on the phone in the background, unless they are known or being read.
    /// A reading cut short (a job ran meanwhile, or the phone did not finish it) is not kept as
    /// the phone's sizes: it is read again a little later, and a phone that did not finish says
    /// why above the tiles.
    pub(crate) fn measure(&mut self) {
        let Some((serial, _)) = self.adb_phone() else {
            return;
        };
        if self.fixture != Fixture::Real
            || self.running()
            || !self.pick.files && !self.pick.apps
            || self.sizes.as_ref().is_some_and(|(s, _)| *s == serial)
            || self.measure_after.is_some_and(|t| Instant::now() < t)
        {
            return;
        }
        self.sizes = Some((serial.clone(), None));
        self.sizes_cancel = job::Cancel::new();
        let (started, asked, cancel) = (self.job_id, serial.clone(), self.sizes_cancel.clone());
        self.later(
            move || {
                let _reading = cancel.enter();
                backup::read_sizes(&phone::AdbDevice::new(asked))
            },
            move |app, r| {
                let undisturbed = started == app.job_id && !app.running();
                match sizes_reading(undisturbed, r.and_then(|r| r)) {
                    // Sizes for a phone that was swapped for another while they were read are
                    // dropped.
                    Ok(sizes) if app.sizes.as_ref().is_some_and(|(s, _)| *s == serial) => {
                        app.sizes = Some((serial, Some(sizes)));
                        app.tally = None;
                        app.measure_after = None;
                        app.sizes_err = None;
                    }
                    Ok(_) => {}
                    Err(why) => {
                        if let Some(why) = why {
                            app.sizes_err = Some((serial.clone(), why));
                        }
                        app.sizes.take_if(|(s, m)| *s == serial && m.is_none());
                        app.measure_after = Some(Instant::now() + MEASURE_AGAIN);
                        app.ctx.request_repaint_after(MEASURE_AGAIN);
                    }
                }
            },
        );
    }

    /// What slows the cable to the USB-debugging phone, read in the background each time a phone
    /// is plugged in; None until it is known, and on test data unless the data says one.
    fn slow_cable(&mut self) -> Option<phone::SlowCable> {
        let (serial, _) = self.adb_phone()?;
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

    /// Whether the drive the backups go to says it may fail, asked in the background once for
    /// each backup folder.
    fn drive_failing(&mut self) -> bool {
        match &self.drive_failing {
            Some((of, failing)) if *of == self.dest => return *failing,
            _ => self.drive_failing = Some((self.dest.clone(), false)),
        }
        if self.fixture == Fixture::Real {
            let dest = self.dest.clone();
            self.later(
                {
                    let dest = dest.clone();
                    move || disk::drive_failing(&dest)
                },
                move |app, failing| {
                    if let Some((of, now)) = &mut app.drive_failing
                        && *of == dest
                    {
                        *now = failing.unwrap_or(false);
                    }
                },
            );
        }
        false
    }

    /// The warning that the phone may lock during the backup: while a backup runs, what it said;
    /// before one, when nothing can keep the phone awake (File transfer mode, or a phone no
    /// charger powers, where "stay awake while charging" does nothing).
    fn lock_warning(&self, ready: bool, mtp_only: bool, busy: bool) -> Option<String> {
        if busy {
            return self.job_warning.clone().filter(|_| self.job == Job::Backup);
        }
        let phones = self.phones.as_deref().unwrap_or_default();
        (ready && self.result.is_none() && may_lock(phones, mtp_only))
            .then(|| phone::MAY_LOCK.to_string())
    }

    /// Ends a reading of the phone's sizes under way, as a job starts: its phone command is
    /// killed, so the job is the only one reading the phone. The sizes are read again after.
    pub(crate) fn end_sizes_reading(&self) {
        self.sizes_cancel.stop();
    }

    /// The line about WhatsApp's chat backups on the one USB-debugging phone, once they were
    /// looked for; None when the phone has none. Looked for once per phone, in the background.
    pub(crate) fn wa_on_phone(&mut self) -> Option<String> {
        let (serial, _) = self.adb_phone()?;
        if let Some((s, found)) = &self.wa_phone
            && *s == serial
        {
            return found.as_deref().and_then(whatsapp_line);
        }
        if self.fixture != Fixture::Real || self.running() {
            return None;
        }
        self.wa_phone = Some((serial.clone(), None));
        let asked = serial.clone();
        self.later(
            move || whatsapp::on_phone(&phone::AdbDevice::new(asked.as_str())),
            move |app, r| {
                if let Some((s, found)) = &mut app.wa_phone
                    && *s == serial
                {
                    *found = Some(r.and_then(|r| r).unwrap_or_default());
                }
            },
        );
        None
    }

    /// Reads the files the connected phone's backup folder holds in the background, unless they
    /// are known or being read for this phone and backup folder.
    pub(crate) fn read_held(&mut self) {
        let Some((serial, model)) = self.adb_phone() else {
            return;
        };
        if self.fixture != Fixture::Real
            || self.running()
            || self
                .held
                .as_ref()
                .is_some_and(|(s, d, _)| *s == serial && *d == self.dest)
        {
            return;
        }
        let dest = self.dest.clone();
        self.held = Some((serial.clone(), dest.clone(), None));
        let (asked, at) = (serial.clone(), dest.clone());
        self.later(
            move || {
                let phone = phone::AdbDevice::new(asked.as_str());
                match backup::next_folder(&phone, &model, &at)? {
                    Some(root) => estimate::held_files(&root).map(|held| Some((root, held))),
                    None => Ok(None),
                }
            },
            move |app, r| {
                if let Some((s, d, state)) = &mut app.held
                    && *s == serial
                    && *d == dest
                {
                    *state = Some(r.and_then(|r| r));
                }
            },
        );
    }

    /// The estimate before a backup of the one USB-debugging phone: its line, and a warning when
    /// the backup drive is short of room. None until the phone's sizes and its backup folder are
    /// read, or when either could not be.
    fn estimate(&self, files_on: bool, apps_on: bool) -> Option<(String, Option<String>)> {
        let (serial, model, wifi) = self.phones.iter().flatten().find_map(|p| match p {
            Phone::Adb {
                serial,
                model,
                wifi,
                ..
            } => Some((serial, model, *wifi)),
            _ => None,
        })?;
        let Some((s, Some((list, apps)))) = &self.sizes else {
            return None;
        };
        let Some((h, d, Some(Ok(held)))) = &self.held else {
            return None;
        };
        if s != serial || h != serial || *d != self.dest {
            return None;
        }
        let none = estimate::Held::new();
        let mut new = if files_on {
            estimate::new_since(list, held.as_ref().map_or(&none, |(_, h)| h), &self.pick)
        } else {
            estimate::New::default()
        };
        // An app's installer is copied again only when the app was updated, which the phone's
        // sizes do not show: only a first backup counts them all.
        if apps_on && held.is_none() {
            new.bytes = new.bytes.saturating_add(*apps);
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
            estimate::line(&new, held.is_none(), &time, &room),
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

    /// Why the sizes of the one USB-debugging phone could not be read, while none are known.
    fn sizes_problem(&self, adb_phones: usize, measured: bool) -> Option<String> {
        let (serial, why) = self.sizes_err.as_ref()?;
        let current = self.adb_phone().is_some_and(|(s, _)| s == *serial);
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

    /// The connected phone's apps size and the sizes for the current choices, once measured.
    pub(crate) fn measured(&mut self) -> Option<(u64, &Tally)> {
        let serial = self.adb_phone().map(|p| p.0);
        let Some((s, Some((list, apps)))) = &self.sizes else {
            return None;
        };
        if Some(s) != serial.as_ref() {
            return None;
        }
        if self.tally.as_ref().is_none_or(|(p, _)| *p != self.pick) {
            self.tally = Some((self.pick.clone(), backup::tally(list, &self.pick)));
        }
        // Only some apps chosen: their own sizes, once the app list is read.
        let apps = match (&self.pick.only_apps, &self.app_list) {
            (Some(chosen), Some((listed, Some(Ok(list))))) if Some(listed) == serial.as_ref() => {
                list.iter()
                    .filter(|a| chosen.contains(&a.package))
                    .map(|a| a.size)
                    .sum()
            }
            _ => *apps,
        };
        Some((apps, &self.tally.as_ref()?.1))
    }

    /// Folders, types and the size limit for photos, videos and files, with the size of each.
    pub(crate) fn choose_dialog(&mut self, ctx: &egui::Context, t: &Tokens) {
        let serial = self.adb_phone().map(|p| p.0);
        let mtp = match self.connected() {
            (adb, Some(name)) if adb.is_empty() => Some(name),
            _ => None,
        };
        if let Some(name) = &mtp {
            self.read_mtp_folders(name);
        }
        let tally = self.measured().map(|(_, t)| {
            (
                t.folders.clone(),
                t.kinds.map(u64::from),
                u64::from(t.total),
                t.count,
            )
        });
        if let Some(serial) = serial.as_ref().filter(|_| tally.is_none()) {
            self.read_adb_folders(serial);
        }
        let adb_list = self
            .adb_folders
            .as_ref()
            .filter(|(s, _)| Some(s) == serial.as_ref())
            .and_then(|(_, list)| list.as_ref());
        let mtp_list = self
            .mtp_folders
            .as_ref()
            .filter(|(n, _)| Some(n) == mtp.as_ref())
            .map(|(_, list)| list);
        let reading = matches!(&self.sizes, Some((s, None)) if Some(s) == serial.as_ref())
            || matches!(mtp_list, Some(None));
        // Each folder the choice can name, with its size when it is known.
        let known: Option<std::collections::BTreeMap<String, Option<u64>>> =
            match (&tally, adb_list, mtp_list) {
                (Some((sizes, ..)), ..) => {
                    Some(sizes.iter().map(|(n, b)| (n.clone(), Some(b.0))).collect())
                }
                (None, Some(names), _) | (None, None, Some(Some(Ok(names)))) => {
                    Some(names.iter().map(|n| (n.clone(), None)).collect())
                }
                _ => None,
            };
        let mtp_err = match mtp_list {
            Some(Some(Err(e))) => Some(tf!("Could not read the phone's folders: {}", e)),
            _ => None,
        };
        // Conversations come from this phone's last backup on this computer.
        let convs_root = self.auto_folder();
        let convs = convs_root
            .as_ref()
            .and_then(|root| self.conversations_of(root))
            .cloned();
        let mut read_convs = false;
        let pick = &mut self.pick;
        let typed = &mut self.skip_typed;
        let conv_filter = &mut self.conversation_filter;
        let old_texts = &mut self.old_texts;
        let (saved, naming) = (&mut self.saved_picks, &mut self.naming_pick);
        let apps_read = self
            .app_list
            .as_ref()
            .filter(|(s, _)| Some(s) == serial.as_ref())
            .map(|(_, list)| list.as_ref());
        let app_filter = &mut self.app_filter;
        let mut read_apps = false;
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
        let close = dialog(ctx, "choose", tr(CHOOSE_TITLE), 480.0, tr("Done"), |ui| {
            saved_choices(ui, pick, saved, naming);
            let picked = pick.only.len();
            if picked > 0 {
                ui.label(match picked {
                    1 => tr("Only the 1 file you picked is backed up. Types, folders and size do not apply.").to_string(),
                    n => tf!("Only the {} files you picked are backed up. Types, folders and size do not apply.", count(n)),
                });
                ui.horizontal(|ui| {
                    if listed && ui.button(tr("Change…")).clicked() {
                        open_files = true;
                    }
                    if ui.button(tr("Back up by type and folder")).clicked() {
                        pick.only.clear();
                    }
                });
            } else if listed && ui.button(tr("Pick single files…")).clicked() {
                open_files = true;
            }
            // Greyed out while single files are picked: they decide alone.
            ui.add_enabled_ui(pick.only.is_empty(), |ui| {
                heading(ui, tr("Folders"));
                match &known {
                    Some(sizes) => {
                        let mut all = pick.files && pick.folders.is_empty();
                        if ui.checkbox(&mut all, tr("All folders")).changed() {
                            // Unticking starts with every folder ticked, so one can be left out.
                            pick.files = true;
                            pick.folders = if all {
                                BTreeSet::new()
                            } else {
                                sizes.keys().cloned().collect()
                            };
                        }
                        // With many folders and only one wanted, unticking each is slow.
                        if !all && pick.files && quiet(ui, t, tr("Untick all"), true).clicked() {
                            pick.files = false;
                            pick.folders.clear();
                        }
                        if reading {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label(RichText::new(tr("Adding up the sizes…")).color(t.muted));
                            });
                        }
                        if !pick.files {
                            ui.add(
                                egui::Label::new(RichText::new(tr(NO_FOLDERS)).color(t.warning))
                                    .wrap(),
                            );
                        }
                        // Folders chosen on an earlier run stay listed even when this phone lacks them.
                        let mut names: Vec<String> = sizes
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
                            let enabled = !all;
                            let bytes = sizes.get(&name).copied().flatten();
                            let label = match name.as_str() {
                                "" => tr("Files not in a folder").into(),
                                n => n.into(),
                            };
                            if row(ui, &mut on, enabled, label, bytes) {
                                tick_folder(pick, &name, on);
                            }
                        }
                    }
                    None if reading => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(tr("Reading the phone…"));
                        });
                    }
                    None => {
                        let why = mtp_err.as_deref().unwrap_or(tr(
                            "Turn on USB debugging to choose folders and see sizes.",
                        ));
                        ui.add(
                            egui::Label::new(RichText::new(translate(why)).color(t.muted)).wrap(),
                        );
                    }
                }
                heading(ui, tr("Size"));
                ui.horizontal_wrapped(|ui| {
                    ui.label(tr("Skip files over"));
                    let label = |m: Option<u64>| m.map_or(tr("No limit").into(), size);
                    let r = egui::ComboBox::from_id_salt("max_size")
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
                    named(&r.response, tr("Skip files over"));
                });
                heading(ui, tr("Leave out"));
                for (label, pattern) in backup::skip::READY {
                    let label = tr(label);
                    let mut on = pick.skip.contains(pattern);
                    if ui.checkbox(&mut on, label).changed() {
                        if on {
                            pick.skip.insert(pattern.to_string());
                        } else {
                            pick.skip.remove(pattern);
                        }
                    }
                }
                let own: Vec<String> = pick
                    .skip
                    .iter()
                    .filter(|p| !backup::skip::READY.iter().any(|(_, r)| r == p))
                    .cloned()
                    .collect();
                for pattern in own {
                    ui.horizontal(|ui| {
                        ui.label(&pattern);
                        if ui.small_button(tr("Remove")).clicked() {
                            pick.skip.remove(&pattern);
                        }
                    });
                }
                ui.horizontal(|ui| {
                    let field = ui.add(
                        egui::TextEdit::singleline(&mut typed.0)
                            .hint_text(tr("*.tmp or Movies/Old/**"))
                            .desired_width(200.0),
                    );
                    let entered =
                        field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if ui.button(tr("Add")).clicked() || entered {
                        match backup::skip::check_pattern(&typed.0) {
                            Ok(p) => {
                                pick.skip.insert(p);
                                *typed = Default::default();
                            }
                            Err(why) => typed.1 = Some(why),
                        }
                    }
                });
                if let Some(why) = typed.1 {
                    ui.label(RichText::new(translate(why)).color(t.warning));
                }
                ui.add(
                    egui::Label::new(
                        RichText::new(tr(backup::skip::ALWAYS_SKIPPED)).color(t.muted),
                    )
                    .wrap(),
                );
            });
            heading(ui, tr("Apps"));
            if !pick.apps {
                ui.label(RichText::new(tr(APPS_OFF)).color(t.muted));
            } else {
                let mut some = pick.only_apps.is_some();
                if ui
                    .checkbox(&mut some, tr("Only the apps I choose"))
                    .changed()
                {
                    pick.only_apps = some.then(BTreeSet::new);
                    // Every app ticked at first, so one can be left out.
                    if let (Some(chosen), Some(Some(Ok(list)))) = (&mut pick.only_apps, apps_read) {
                        chosen.extend(list.iter().filter(|a| !a.system).map(|a| a.package.clone()));
                    }
                    read_apps = some && apps_read.is_none();
                }
                if let Some(chosen) = &mut pick.only_apps {
                    match apps_read {
                        _ if serial.is_none() => {
                            ui.label(RichText::new(tr(APPS_NEED_DEBUGGING)).color(t.muted));
                        }
                        None => read_apps = true,
                        Some(None) => {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label(tr("Reading the phone's apps…"));
                            });
                        }
                        Some(Some(Err(e))) => {
                            ui.label(RichText::new(translate(e)).color(t.warning));
                        }
                        Some(Some(Ok(list))) => {
                            app_choice(ui, t, chosen, list, app_filter, &row);
                        }
                    }
                }
            }
            heading(ui, tr("Messages"));
            if !pick.saves_personal() || !pick.personal[MESSAGES_TILE] {
                ui.label(RichText::new(tr(MESSAGES_OFF)).color(t.muted));
            } else {
                let mut some = pick.conversations.is_some();
                if ui
                    .checkbox(&mut some, tr("Only the conversations I choose"))
                    .changed()
                {
                    pick.conversations = some.then(|| match &convs {
                        // Every conversation ticked at first, so one can be left out.
                        Some(Some(Ok(list))) => list.iter().map(|c| c.key.clone()).collect(),
                        _ => BTreeSet::new(),
                    });
                }
                if let Some(chosen) = &mut pick.conversations {
                    match &convs {
                        _ if convs_root.is_none() => {
                            ui.add(
                                egui::Label::new(RichText::new(tr(NEEDS_A_BACKUP)).color(t.muted))
                                    .wrap(),
                            );
                        }
                        None => read_convs = true,
                        Some(list) => conversation_rows(ui, t, chosen, list.as_ref(), conv_filter),
                    }
                }
                old_texts_choice(ui, t, old_texts);
            }
            heading(ui, tr("Checking"));
            ui.checkbox(&mut pick.check_contents, tr("Check file contents"));
            ui.label(RichText::new(check_contents_note(mtp.is_some())).color(t.muted));
            heading(ui, tr("Phone setup"));
            ui.add(egui::Label::new(RichText::new(tr(SETUP_NOTE)).color(t.muted)).wrap());
            ui.add_enabled(
                pick.saves_personal(),
                egui::Checkbox::new(&mut pick.blocked, tr("Blocked numbers")),
            );
            ui.add(egui::Label::new(RichText::new(tr(BLOCKED_NOTE)).color(t.muted)).wrap());
            ui.add(
                egui::Label::new(
                    RichText::new(tr(phone_backup::setup::NOT_POSSIBLE)).color(t.muted),
                )
                .wrap(),
            );
            if let Some((.., total, n)) = tally {
                ui.add_space(8.0);
                ui.label(tf!(
                    "About {} in {} will be backed up.",
                    size(total),
                    files(n)
                ));
            }
        });
        if open_files {
            self.open_phone_picker();
        }
        if read_apps && let Some(serial) = serial {
            self.read_app_list(serial);
        }
        if read_convs && let Some(root) = convs_root {
            self.read_conversations(&root);
        }
        self.choosing = !close;
        if close {
            // Read again at the next open: the phone's folders may have changed.
            self.mtp_folders = None;
            self.adb_folders = None;
        }
    }

    /// Reads the apps of the phone `serial` for the choose dialog, unless a job uses the phone.
    fn read_app_list(&mut self, serial: String) {
        if self.busy.load(Ordering::Relaxed) || self.tool_busy.is_some() {
            return;
        }
        self.app_list = Some((serial.clone(), None));
        self.later(
            move || {
                phone_backup::manage::list_apps(&phone::AdbDevice::new(serial.as_str()))
                    .map(|apps| (serial, apps))
            },
            |app, r| {
                let (serial, list) = match r.and_then(|r| r) {
                    Ok((serial, apps)) => (serial, Ok(apps)),
                    Err(e) => match &app.app_list {
                        Some((serial, _)) => (serial.clone(), Err(e)),
                        None => return,
                    },
                };
                app.app_list = Some((serial, Some(list)));
            },
        );
    }

    /// Reads the top folders of the USB-debugging phone, unless they are read or being read. Not
    /// on test data, and not while a job reads the phone.
    fn read_adb_folders(&mut self, serial: &str) {
        let have = self.adb_folders.as_ref().is_some_and(|(s, _)| s == serial);
        if have || self.running() || self.fixture != Fixture::Real {
            return;
        }
        self.adb_folders = Some((serial.to_string(), None));
        let serial = serial.to_string();
        let asked = serial.clone();
        self.later(
            move || backup::read_folders(&phone::AdbDevice::new(asked)),
            move |app, r| {
                // On a phone that did not answer, the folders come with the sizes.
                if let Some((s, list @ None)) = &mut app.adb_folders
                    && *s == serial
                {
                    *list = r.ok().and_then(Result::ok);
                }
            },
        );
    }

    /// Reads the top folders of the phone `name` in File transfer mode, unless they are read or
    /// being read. Not on test data, and not while a job runs: the phone takes one session.
    fn read_mtp_folders(&mut self, name: &str) {
        let have = self.mtp_folders.as_ref().is_some_and(|(n, _)| n == name);
        if have || self.mtp_reading || self.running() || self.fixture != Fixture::Real {
            return;
        }
        self.mtp_folders = Some((name.to_string(), None));
        self.mtp_reading = true;
        let name = name.to_string();
        self.later(backup::mtp_folders, move |app, r| {
            app.mtp_reading = false;
            if let Some((n, list @ None)) = &mut app.mtp_folders
                && *n == name
            {
                *list = Some(r.and_then(|r| r));
            }
        });
    }

    /// The phone's old messages, offered to be deleted now that a backup has them, when the user
    /// asked for that in the choices.
    pub(super) fn old_texts_offer(&mut self, ui: &mut egui::Ui, t: &Tokens) {
        let saved = |s: &Summary| {
            let kept = s.data.iter().find(|d| d.0 == "Messages");
            kept.is_some_and(|d| d.1 == Kept::Saved)
        };
        let offered = matches!(&self.result, Some(Ok(done)) if done.len() == 1 && saved(&done[0]));
        if self.old_texts == 0 || !offered || self.adb_phone().is_none() || self.running() {
            return;
        }
        ui.add_space(16.0);
        let mut go = false;
        result_box(t).show(ui, |ui| {
            ui.set_width(ui.available_width());
            let title = tf!("Messages older than {}", age_words(self.old_texts));
            ui.label(RichText::new(title).font(semibold(16.0)));
            ui.add(egui::Label::new(tr("They can go from the phone now. The backup is checked first, then you see how many there are, and nothing goes without your yes.")).wrap());
            go = quiet(ui, t, tr("Check the backup and show them…"), true).clicked();
        });
        if go {
            self.offer_old_texts(self.old_texts);
        }
    }

    /// What the last backup did.
    pub(crate) fn backup_result(&mut self, ui: &mut egui::Ui, t: &Tokens) {
        let muted = |s: &str| RichText::new(s).color(t.muted);
        match &self.result {
            Some(Err(e)) => {
                ui.add_space(16.0);
                result_box(t).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        RichText::new(tr("Backup stopped"))
                            .font(semibold(16.0))
                            .color(t.error),
                    );
                    // Each error says what to do; not every one is the phone's fault.
                    ui.label(translate(e));
                });
            }
            Some(Ok(summaries)) => {
                if !self.phones_failed.is_empty() {
                    ui.add_space(16.0);
                    result_box(t).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        // The others were backed up: this is not the whole backup stopping.
                        let title = match self.phones_failed.len() {
                            1 => tr("1 phone was not backed up").to_string(),
                            n => tf!("{} phones were not backed up", n),
                        };
                        ui.label(RichText::new(title).font(semibold(16.0)).color(t.error));
                        for e in &self.phones_failed {
                            ui.label(translate(e));
                        }
                    });
                }
                for s in summaries {
                    // A clean backup has said all it needs in the command bar.
                    let clean = s.errors.is_empty()
                        && s.data.iter().all(|d| d.1 == Kept::Saved)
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
                        let title = match (clean, summaries.len() > 1) {
                            (true, false) => tr("Backup finished").to_string(),
                            (false, false) => tr("Backup finished with problems").to_string(),
                            (true, true) => tf!("{}: backup finished", s.name),
                            (false, true) => tf!("{}: backup finished with problems", s.name),
                        };
                        let ink = if clean { t.ink } else { t.warning };
                        ui.label(RichText::new(title).font(semibold(16.0)).color(ink));
                        let in_backup = files(s.files - s.errors.len().min(s.files));
                        if s.pick.files || s.pick.apps {
                            ui.label(if s.files == 0 {
                                tr("No files were found on the phone.").to_string()
                            } else if s.copied == 0 && s.errors.is_empty() {
                                tf!("Nothing new to copy. The backup already holds {}.", in_backup)
                            } else {
                                match s.copied {
                                    1 => tf!("Copied 1 file that was new or changed. The backup now holds {}.", in_backup),
                                    n => tf!("Copied {} files that were new or changed. The backup now holds {}.", count(n), in_backup),
                                }
                            });
                        }
                        if !s.errors.is_empty() {
                            let list = if s.report_saved { tr(" The list is in report.txt.") } else { "" };
                            ui.label(
                                RichText::new(tf!("{} could not be copied. Back up again to retry them.{}", files(s.errors.len()), list))
                                    .color(t.error),
                            );
                        }
                        // With no report saved, the screen is the only list of what failed.
                        if !s.report_saved {
                            for e in s.errors.iter().take(SHOWN_ERRORS) {
                                ui.label(RichText::new(translate(e)).color(t.error));
                            }
                            if s.errors.len() > SHOWN_ERRORS {
                                ui.label(muted(&tf!("…and {} more. Copy problem list copies them all.", count(s.errors.len() - SHOWN_ERRORS))));
                            }
                        }
                        for problem in &s.problems {
                            ui.label(RichText::new(translate(problem)).color(t.warning));
                        }
                        if s.full {
                            let mut saved: Vec<_> = s.pick.apps.then(|| tr("installed apps").to_string()).into_iter().collect();
                            saved.extend(s.data.iter().filter(|d| matches!(d.1, Kept::Saved | Kept::Partly)).map(|d| lang::inside(tr(d.0))));
                            let refused: Vec<_> = s.data.iter().filter(|d| d.1 == Kept::Refused).map(|d| lang::inside(tr(d.0))).collect();
                            if !saved.is_empty() {
                                ui.label(tf!("Also saved: {}.", saved.join(", ")));
                                if s.data.iter().any(|d| d.0 == "Contacts" && matches!(d.1, Kept::Saved | Kept::Partly)) {
                                    ui.label(muted(&contacts_note()));
                                }
                            }
                            if !refused.is_empty() {
                                ui.label(tf!("Your phone did not allow reading {}.", or_list(&refused)));
                            }
                            // Data this computer could not save has its own note, below.
                            if s.data.iter().any(|d| d.1 == Kept::Partly) {
                                ui.label(tr("Some pictures in picture messages could not be saved. Back up again to try them again."));
                            }
                        } else {
                            ui.label(tr("Apps, contacts and messages were not saved. Turn on USB debugging to include them."));
                        }
                        for note in &s.notes {
                            ui.label(translate(note));
                        }
                        ui.add_space(4.0);
                        ui.horizontal_wrapped(|ui| {
                            if quiet(ui, t, tr("Open backup folder"), true).clicked() {
                                let _ = phone::start_alone(phone::explorer().arg(&s.root));
                            }
                            if s.report_saved && quiet(ui, t, tr("Open report"), true).clicked() {
                                let _ = phone::start_alone(phone::explorer().arg(s.root.join(backup::REPORT)));
                            }
                            // Copying shows nothing by itself, so the button says it worked for 2 s.
                            let id = egui::Id::unique("copied").with(&s.root);
                            let now = ui.input(|i| i.time);
                            let copied = ui.ctx().data(|d| d.get_temp::<f64>(id)).is_some_and(|at| now - at < 2.0);
                            let label = if copied { tr("Copied") } else { tr("Copy problem list") };
                            if !s.errors.is_empty() && quiet(ui, t, label, true).clicked() {
                                ui.ctx().copy_text(s.errors.join("\n"));
                                ui.ctx().data_mut(|d| d.insert_temp(id, now));
                                ui.ctx().request_repaint_after(Duration::from_secs(2));
                            }
                        });
                    });
                }
            }
            None => {}
        }
    }
}

/// The age from which messages are offered to be deleted from the phone after a backup.
fn old_texts_choice(ui: &mut egui::Ui, t: &Tokens, old_texts: &mut u32) {
    let label = tr("After a backup, offer to delete from the phone messages older than");
    let words = |months: u32| match months {
        0 => tr("Never"),
        months => age_words(months),
    };
    ui.horizontal_wrapped(|ui| {
        ui.label(label);
        let r = egui::ComboBox::from_id_salt("old_texts")
            .selected_text(words(*old_texts))
            .show_ui(ui, |ui| {
                for months in std::iter::once(0).chain(AGES.map(|(months, _)| months)) {
                    ui.selectable_value(old_texts, months, words(months));
                }
            });
        named(&r.response, label);
    });
    let note = tr("The backup is checked first, and nothing goes without your yes.");
    ui.add(egui::Label::new(RichText::new(note).color(t.muted)).wrap());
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
            tr(
                "A phone is plugged in with USB debugging on, but this computer does not let you use it yet. Unplug the phone and plug it in again. Still nothing? Sign in at the computer itself: the rule that lets you use it works only for the person sitting at it, not for one signed in from afar.",
            ),
        );
    } else {
        said(
            ui,
            tr(
                "A phone is plugged in with USB debugging on, but this computer does not let you use it yet. To allow it, run this in a terminal, then unplug the phone and plug it in again:",
            ),
        );
        let command = usb_rule_command();
        ui.add(
            egui::Label::new(RichText::new(&command).monospace())
                .selectable(true)
                .wrap(),
        );
        if quiet(ui, t, tr("Copy command"), true).clicked() {
            ui.ctx().copy_text(command);
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        said(
            ui,
            tr(
                "A phone is plugged in with USB debugging on, but this computer does not let you use it yet. Install Phone Backup from its package, which adds the rule for that, then unplug the phone and plug it in again.",
            ),
        );
        ui.hyperlink_to(
            tr("Add the rule by hand"),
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

    #[test]
    fn saved_choices_are_taken_whole_but_keep_the_restores_own_settings() {
        let saved = Pick {
            apps: false,
            kinds: [true, false, false, false, false],
            skip: ["*.tmp".into()].into(),
            ..Pick::default()
        };
        let mut pick = Pick {
            check_after_restore: false,
            ..Pick::default()
        };

        use_choices(&mut pick, &saved);

        assert!(same_choices(&pick, &saved));
        assert!(!pick.apps);
        assert_eq!(pick.skip, saved.skip);
        assert!(!pick.check_after_restore, "a restore setting, not a choice");
        assert!(!same_choices(&Pick::default(), &saved));
    }

    #[test]
    fn the_choices_line_says_what_is_left_out() {
        let pick = Pick {
            max_size: Some(1_000_000_000),
            skip: [backup::skip::READY[0].1.to_string()].into(),
            ..Pick::default()
        };

        assert_eq!(
            folders_line(&pick),
            "All folders, skipping files over 1.0 GB. Leaves out screenshots."
        );
    }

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

    /// A backup of 9 files that went well.
    fn backed_up(full: bool) -> Summary {
        Summary {
            name: "Phone".into(),
            root: PathBuf::new(),
            files: 9,
            copied: 9,
            errors: vec![],
            data: vec![],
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

    /// The window with one phone plugged in by USB, its sizes read, and its backup folder read:
    /// `held` lists what that folder holds, None for a phone never backed up there.
    fn estimating(on_phone: &[(&str, u64)], held: Option<&[(&str, u64)]>) -> App {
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
        let list = on_phone.iter().map(|(r, b)| (r.to_string(), *b)).collect();
        app.sizes = Some(("R58M".into(), Some((list, 0))));
        let held = held.map(|files| {
            let mut h = estimate::Held::new();
            for (rel, size) in files {
                h.entry(rel.to_string()).or_default().insert(*size);
            }
            (app.dest.join("Galaxy A14_R58M"), h)
        });
        app.held = Some(("R58M".into(), app.dest.clone(), Some(Ok(held))));
        app
    }

    #[test]
    fn the_phones_whatsapp_chat_backup_is_named_with_its_date_before_a_backup() {
        let mut app = estimating(&[], None);
        let chats = whatsapp::Chats {
            app: whatsapp::App::Business,
            name: "msgstore.db.crypt15".into(),
            size: 3_000_000,
            when: None,
            lock: whatsapp::Lock::Crypt15,
        };
        app.wa_phone = Some(("R58M".into(), Some(vec![chats])));

        let line = app.wa_on_phone().unwrap();

        assert!(
            line.starts_with("WhatsApp Business: chat backup found, 3 MB, end-to-end encrypted."),
            "{line}"
        );
        assert!(line.ends_with(WA_FRESH));
        assert!(
            app.rx.try_recv().is_err(),
            "known for this phone, not looked for again"
        );
    }

    #[test]
    fn a_phone_without_whatsapp_gets_no_line() {
        let mut app = estimating(&[], None);
        app.wa_phone = Some(("R58M".into(), Some(Vec::new())));

        assert_eq!(app.wa_on_phone(), None);
        assert!(app.rx.try_recv().is_err());
    }

    const GB: u64 = 1_000_000_000;

    #[test]
    fn the_estimate_counts_what_is_new_and_the_time_over_the_cable() {
        let app = estimating(
            &[("DCIM/old.jpg", 5 * GB), ("DCIM/new.mp4", 12 * GB)],
            Some(&[("DCIM/old.jpg", 5 * GB)]),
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
    fn the_estimate_uses_the_speed_this_phone_reached_before() {
        let mut app = estimating(&[("DCIM/new.mp4", 12 * GB)], None);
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
        let mut app = estimating(&[("DCIM/new.mp4", 40 * GB)], None);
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
    fn only_a_phone_backed_up_here_before_offers_to_back_itself_up() {
        let page = |app: &mut App| drawn_text(app, |app, ui, t| _ = app.backup_tab(ui, t));
        let mut before = estimating(&[("DCIM/a.jpg", GB)], Some(&[]));
        let mut never = estimating(&[("DCIM/a.jpg", GB)], None);

        assert!(page(&mut before).contains(AUTO_SWITCH));
        assert!(!page(&mut never).contains(AUTO_SWITCH));
    }

    #[test]
    fn what_became_of_a_plug_in_shows_on_the_page() {
        let mut app = estimating(&[("DCIM/a.jpg", GB)], Some(&[]));
        let said =
            "Galaxy A14 already backed up by itself today. Press Back up now for another backup.";
        app.auto_said = Some(said.into());

        let text = drawn_text(&mut app, |app, ui, t| _ = app.backup_tab(ui, t));

        assert!(text.contains(said), "{text}");
    }

    #[test]
    fn no_estimate_while_the_backup_folder_is_still_being_read() {
        let mut app = estimating(&[("DCIM/new.mp4", GB)], None);
        app.held = Some(("R58M".into(), app.dest.clone(), None));

        assert_eq!(app.estimate(true, false), None);
    }

    #[test]
    fn a_long_backup_of_one_phone_teaches_its_speed() {
        let mut app = estimating(&[], None);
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

    /// Every line of text `draw` puts on the screen.
    fn drawn_text(app: &mut App, mut draw: impl FnMut(&mut App, &mut egui::Ui, &Tokens)) -> String {
        let mut fonts = egui::FontDefinitions::default();
        let plain = fonts.families[&egui::FontFamily::Proportional].clone();
        for name in ["semibold", "icons"] {
            fonts
                .families
                .insert(egui::FontFamily::Name(name.into()), plain.clone());
        }
        let ctx = app.ctx.clone();
        ctx.set_fonts(fonts);
        let t = tokens(false);
        // A dialog is only measured in its first frame, and drawn from the second.
        let mut first = ctx.run_ui(egui::RawInput::default(), |ui| draw(app, ui, &t));
        first.textures_delta.clear();
        let mut drawn = ctx.run_ui(egui::RawInput::default(), |ui| draw(app, ui, &t));
        drawn.textures_delta.clear();
        let mut text = String::new();
        for clipped in &drawn.shapes {
            add_text(&clipped.shape, &mut text);
        }
        text
    }

    fn add_text(shape: &egui::Shape, text: &mut String) {
        match shape {
            egui::Shape::Text(t) => {
                text.push_str(t.galley.text());
                text.push('\n');
            }
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| add_text(s, text)),
            _ => {}
        }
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

    #[test]
    fn types_are_picked_on_the_tiles_alone() {
        let text = choose_text("pixel choose");

        assert!(!text.contains("Types"), "{text}");
        assert!(!text.contains("Photos"), "{text}");
    }

    /// The phone in File transfer mode is most likely the one Linux keeps from this user over
    /// USB debugging, which is on already.
    #[test]
    fn a_phone_without_usb_access_also_in_file_transfer_mode_gets_the_access_help() {
        let mut app = after(backed_up(true));
        app.result = None;
        app.adb_ok = true;
        app.phones = Some(vec![Phone::Mtp { name: "Jo".into() }, Phone::NoPermission]);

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
            app.drive_failing = Some((of, true));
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
        let (serial, _) = app.adb_phone().expect("the test data has a phone");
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
        samsung.adb_ok = true;
        let mut with_phone = |name: &str| {
            samsung.phones = Some(vec![Phone::Mtp { name: name.into() }]);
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
        let mtp = |name: &str| Phone::Mtp { name: name.into() };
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

        tick_folder(&mut pick, "DCIM", false);

        assert!(!pick.files && pick.folders.is_empty());
        tick_folder(&mut pick, "Music", true);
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
        let (serial, _) = app.adb_phone().expect("the test data has a phone");
        app.sizes = Some((serial.clone(), None));
        app.adb_folders = Some((serial, Some(vec!["".into(), "Voice memos".into()])));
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
    fn a_failed_checksum_save_counts_as_a_problem() {
        let mut s = backed_up(true);
        s.problems
            .push(backup::sums_lost(&std::io::Error::other("disk full")));

        assert_eq!(problems(&[s]), 1);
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
        assert_eq!(note, "The list is below.");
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

    fn phone(charging: Option<bool>) -> Phone {
        Phone::Adb {
            serial: "S1".into(),
            model: "Pixel".into(),
            wifi: false,
            battery: None,
            level: Some(80),
            charging,
            form: Default::default(),
        }
    }

    #[test]
    fn a_phone_may_lock_without_a_charger_or_in_file_transfer_mode() {
        assert!(!may_lock(&[phone(Some(true))], false));
        assert!(may_lock(&[phone(Some(false))], false));
        // A phone that does not say is not warned of: a wrong warning is worse than none.
        assert!(!may_lock(&[phone(None)], false));
        assert!(may_lock(&[], true));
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
}
