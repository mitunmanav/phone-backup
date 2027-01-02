use super::backup_tab::{Cord, Phase};
use super::progress::{finished_with, running_words};
use super::recovery_key::recovery_dialog;
use crate::events::test_ran;

/// The line under a finished restore's or transfer's title: where its `problems` are said. A
/// report that could not be saved is never pointed to: the one there is an earlier one.
pub(crate) fn restore_done_note(problems: usize, report_saved: bool) -> &'static str {
    match (problems, report_saved) {
        (0, true) => "No errors. Report saved.",
        (0, false) => "No errors.",
        (_, true) => "The report says what failed.",
        (_, false) => "The top of the page says what failed.",
    }
}
use crate::*;

/// The title above a test restore's result, and whether it is bad news. A test that had no room, was stopped or
/// could not start found nothing out about the backup.
fn test_title(r: &Result<String, String>) -> (&'static str, bool) {
    match (test_ran(r), r.is_ok()) {
        (true, true) => ("Test restore passed", false),
        (true, false) => ("Test restore did not pass", true),
        (false, _) => ("Test restore not finished", false),
    }
}

/// What a job on a backup found, as the Restore page says it.
struct Answer<'a> {
    title: &'static str,
    text: &'a str,
    bad: bool,
    /// What the job made, to open.
    open: Option<&'a PathBuf>,
}

impl<'a> Answer<'a> {
    fn new(title: &'static str, text: &'a str, bad: bool) -> Self {
        Answer {
            title,
            text,
            bad,
            open: None,
        }
    }
}

/// A result's words, and whether they are bad news.
fn said(r: &Result<String, String>) -> (&str, bool) {
    match r {
        Ok(m) => (m, false),
        Err(e) => (e, true),
    }
}

/// One paragraph for each sentence of `lines`.
fn said_lines(ui: &mut egui::Ui, lines: &[String], ink: Color32) {
    for line in lines {
        ui.add(egui::Label::new(RichText::new(line).color(ink)).wrap());
    }
}

/// Where the command bar sends the user for the rest of a job's result.
pub(crate) fn answer_note(bad: bool) -> &'static str {
    if bad {
        "The top of the page says why."
    } else {
        "The top of the page says more."
    }
}

/// "Today", "3 days ago": when a backup was made, to start a line.
fn saved_when(days: Option<u64>) -> String {
    let when = days_ago(days);
    let mut letters = when.chars();
    letters.next().map_or(String::new(), |first| {
        first.to_uppercase().chain(letters).collect()
    })
}

/// The folder question for the phone `model` backed up in `folder`.
const FOLDER_YES: &str = "Yes, it is this phone";
const FOLDER_NO: &str = "No, another phone";
const FOLDER_CANCEL: &str = "Cancel";
const FOLDER_WHY: &str = "It has no phone ID, and many phones share this serial number, so it could be another phone's backup.";

fn folder_question_title(folder: &Path) -> String {
    format!("Is this the phone backed up in {}?", folder.display())
}

fn folder_question_model(model: &str, last_backup: Option<&str>) -> String {
    match last_backup {
        Some(date) => format!("{model}, last backed up {date}."),
        None => format!("{model}, last backed up at an unknown date."),
    }
}

/// What a backup holds, in the line under its name.
fn holds_words(b: &library::Saved) -> &'static str {
    match (b.files, b.older_files, b.apps) {
        (true, _, true) => "Photos, files and apps",
        (true, _, false) => "Photos and files",
        (false, true, true) => "Photos and files in older versions, and apps",
        (false, true, false) => "Photos and files in older versions",
        _ => "Apps",
    }
}

/// Why Choose files is off, or what to do first when it is.
fn files_why(locked: bool, has_files: bool, older_only: bool) -> &'static str {
    if locked {
        WAIT_FOR_JOB
    } else if !has_files {
        if older_only {
            "This backup's files are in its older versions. Open Version to see them."
        } else {
            "This backup has no files to choose from."
        }
    } else {
        "Turn on Photos, files above first."
    }
}

/// One saved backup, drawn as a folder. The chosen one opens to show what you can do with it, so
/// nothing hides in a menu. Returns if it was pressed, the action pressed, and where its middle is.
#[allow(clippy::too_many_arguments)]
fn backup_card(
    ui: &mut egui::Ui,
    t: &Tokens,
    b: &library::Saved,
    label: &str,
    on: bool,
    locked: bool,
    many: bool,
    motion: bool,
    tested: Option<(u64, bool)>,
) -> (bool, Option<usize>, f32) {
    const ACTIONS: [(&str, &str, &str); 8] = [
        ("\u{E838}", "Open", "Opens the backup's folder."),
        (
            "\u{E8AC}",
            "Rename",
            "Gives the backup's folder a new name.",
        ),
        (
            "\u{E9D5}",
            "Verify",
            "Are the files still the same? Reads every file of this backup and looks for damage. Nothing changes.",
        ),
        (
            "\u{E777}",
            "Test",
            concat!(
                "Does it come back? Puts a sample of this backup in a temporary folder on ",
                phone_backup::this_pc!(),
                " and looks if it came back whole. Nothing goes to the phone, and the backup is not changed."
            ),
        ),
        (
            "\u{EDE1}",
            "Export",
            "Saves contacts, calls and messages as files you can open, print or import, and sorts photos into year and month folders. The backup itself is not changed.",
        ),
        (
            "\u{E8C8}",
            "Combine",
            "Adds this backup's files to another backup. This one stays as it is.",
        ),
        (
            "\u{E72E}",
            "Password",
            "Protects the backup with a password, or changes or removes its password.",
        ),
        (
            "\u{E74D}",
            "Delete",
            concat!("Moves the backup to ", phone_backup::the_trash!(), "."),
        ),
    ];
    let w = ui.available_width();
    let id = egui::Id::unique(("backup", &b.path));
    let open = if motion {
        ui.ctx()
            .animate_bool_with_easing(id.with("open"), on, egui::emath::easing::cubic_out)
    } else {
        on as u8 as f32
    };
    // Two rows where one would cut their names.
    let across = if (w - 12.0) / ACTIONS.len() as f32 >= 64.0 {
        ACTIONS.len()
    } else {
        ACTIONS.len() / 2
    };
    let rows = ACTIONS.len().div_ceil(across) as f32;
    let (rect, _) =
        ui.allocate_exact_size(vec2(w, 56.0 + 46.0 * rows * open), egui::Sense::hover());
    let top = Rect::from_min_size(rect.min, vec2(w, 56.0));
    let sense = if locked {
        egui::Sense::hover()
    } else {
        egui::Sense::click()
    };
    let r = ui.interact(top, id, sense);
    let edge = if on {
        Stroke::new(2.0, t.accent)
    } else if r.hovered() && !locked {
        Stroke::new(1.0, t.border)
    } else {
        Stroke::new(1.0, t.line)
    };
    ui.painter()
        .rect(rect, 6, t.surface, edge, StrokeKind::Inside);
    ring(ui, &r, rect, 6, t);
    let folder_ink = if on { t.accent } else { t.muted };
    icon(
        ui,
        egui::pos2(rect.left() + 26.0, top.center().y),
        ICON_FOLDER,
        24.0,
        folder_ink,
    );
    let size_at = egui::pos2(rect.right() - 14.0, top.top() + 11.0);
    let bytes = b.bytes.map_or(String::new(), size);
    let shown = put(
        ui,
        size_at,
        Align2::RIGHT_TOP,
        txt(&bytes, 13.0, 400.0, t.ink),
        80.0,
    );
    let tx = rect.left() + 50.0;
    let name_at = egui::pos2(tx, top.top() + 11.0);
    put(
        ui,
        name_at,
        Align2::LEFT_TOP,
        txt(label, 13.0, 600.0, t.ink),
        shown.left() - tx - 10.0,
    );
    let holds = holds_words(b);
    let lock = match (b.password, b.unfinished, b.open) {
        (true, true, _) => " · Password, not finished",
        (true, false, true) => " · Unlocked",
        (true, false, false) => " · Locked",
        (false, ..) => "",
    };
    if b.password {
        let at = egui::pos2(rect.left() + 35.0, top.center().y + 8.0);
        ui.painter().circle_filled(at, 9.0, t.surface);
        padlock(ui.painter(), at, b.open, t.ink);
    }
    let test = tested.map_or(String::new(), |(when, passed)| {
        let ago = days_since(when);
        match (passed, ago) {
            (true, Some(0)) => " · Tested today".into(),
            (true, Some(1)) => " · Tested yesterday".into(),
            (true, Some(d)) => format!(" · Tested {d} days ago"),
            (true, None) => " · Tested".into(),
            (false, _) => " · Test restore failed".into(),
        }
    });
    let line = format!("{}: {holds}{lock}{test}", saved_when(b.age_days));
    let said = with_line(&with_line(label, &bytes), &line);
    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, !locked, on, &said));
    let line_at = egui::pos2(tx, top.top() + 30.0);
    let mut line_room = rect.right() - tx - 14.0;
    let mut action = None;
    if b.unfinished {
        let corner = Rect::from_min_max(
            egui::pos2(tx, top.center().y),
            egui::pos2(rect.right() - 14.0, top.bottom()),
        );
        let finish = finish_link(ui, t, corner, id.with("finish"), !locked);
        line_room -= finish.rect.width() + 10.0;
        if finish.clicked() {
            action = Some(FINISH);
        }
    }
    put(
        ui,
        line_at,
        Align2::LEFT_TOP,
        txt(&line, 12.0, 400.0, t.muted),
        line_room,
    );
    if open > 0.5 {
        let fade = (open - 0.5) * 2.0;
        let cell_w = (w - 12.0) / across as f32;
        for (k, (glyph, name, hint)) in ACTIONS.iter().enumerate() {
            // Copying needs another backup to copy into.
            let live = !locked && (k != 5 || many);
            let cell = Rect::from_min_size(
                rect.min
                    + vec2(
                        6.0 + (k % across) as f32 * cell_w,
                        54.0 + 46.0 * (k / across) as f32,
                    ),
                vec2(cell_w, 46.0),
            );
            let sense = if live {
                egui::Sense::click()
            } else {
                egui::Sense::hover()
            };
            let a = ui.interact(cell, id.with(k), sense).on_hover_text(*hint);
            a.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, live, *name));
            if a.hovered() && live {
                ui.painter().rect_filled(cell, 6, t.hover);
            }
            ring(ui, &a, cell, 6, t);
            let ink = if live { t.ink } else { t.muted }.gamma_multiply(fade);
            icon(ui, cell.center_top() + vec2(0.0, 15.0), glyph, 14.0, ink);
            put(
                ui,
                cell.center_top() + vec2(0.0, 25.0),
                Align2::CENTER_TOP,
                txt(name, 12.0, 400.0, ink),
                cell_w - 2.0,
            );
            if a.clicked() {
                action = Some(k);
            }
        }
    }
    (r.clicked(), action, top.center().y)
}

const ICON_FOLDER: &str = "\u{E8B7}";

/// Under the list: which of the buttons of a backup answers what.
const IS_IT_GOOD: &str =
    "Is this backup good? Verify: are its files still the same? Test: does it come back?";

/// A small padlock with its middle at `at`. Open, its bow is swung out to the side.
fn padlock(p: &egui::Painter, at: egui::Pos2, open: bool, ink: Color32) {
    let body = Rect::from_center_size(at + vec2(0.0, 2.5), vec2(10.0, 7.0));
    p.rect_filled(body, 1.5, ink);
    let left = body.left() + if open { 5.0 } else { 2.0 };
    let (top, foot) = (body.top() - 2.5, body.top());
    let arc = (0..=8).map(|i| {
        let turn = std::f32::consts::PI * (1.0 + i as f32 / 8.0);
        egui::pos2(left + 3.0 + 3.0 * turn.cos(), top + 3.0 * turn.sin())
    });
    let mut bow = vec![egui::pos2(left, foot)];
    bow.extend(arc);
    // The free end of an open bow hangs in the air.
    bow.push(egui::pos2(left + 6.0, if open { top + 1.0 } else { foot }));
    p.add(egui::Shape::line(bow, Stroke::new(1.5, ink)));
}

/// What [`backup_card`] answers when "Finish now" was pressed: no place in its row of actions.
const FINISH: usize = usize::MAX;

/// "Finish now" at the right of `corner`, for a backup whose password change was stopped.
fn finish_link(
    ui: &mut egui::Ui,
    t: &Tokens,
    corner: Rect,
    id: egui::Id,
    live: bool,
) -> egui::Response {
    let ink = if live { t.accent } else { t.muted };
    let g = galley(
        ui,
        txt("Finish now", 12.0, 600.0, ink),
        egui::TextWrapMode::Extend,
        f32::INFINITY,
    );
    let rect = Rect::from_min_max(
        egui::pos2(corner.right() - g.size().x, corner.top()),
        corner.right_bottom(),
    );
    let sense = if live {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let r = ui
        .interact(rect, id, sense)
        .on_hover_text("Some files do not match the password yet. This changes the rest.");
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, live, "Finish now"));
    let at = egui::pos2(rect.left(), corner.top() + 2.0);
    if r.hovered() && live {
        let under = at.y + g.size().y;
        ui.painter()
            .hline(rect.x_range(), under, Stroke::new(1.0, ink));
    }
    ui.painter().galley(at, g, ink);
    ring(ui, &r, rect, 2, t);
    r
}

/// Said when a change to what a password protects cannot change the files now: another job
/// is running. The password file says the change is not finished, so the menu offers it.
const PROTECT_WAITS: &str = "Another job is running, so the backup's files were not changed to match its password yet. When it ends, press Finish now on the backup.";

/// Said when what a password protects is to change while another job runs: nothing changed.
const SCOPE_WAITS: &str = "Another job is running, so what the password protects was not changed. Change it again once the job ends.";

/// A backup not given a test restore for this many days is offered one.
const TEST_EVERY_DAYS: u64 = 30;

const TEST_DUE: &str = "This backup has not had a test restore in the last 30 days. Choose Test on it to check that it comes back whole; nothing goes to the phone.";

/// Whole days since `when` (Unix seconds); None when the clock reads earlier than it.
fn days_since(when: u64) -> Option<u64> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs();
    now.checked_sub(when).map(|s| s / 86_400)
}

/// True when a backup last tested as `last` (when, passed) is offered a test restore: never
/// tested, failed, or not tested in `TEST_EVERY_DAYS`.
fn test_due(last: Option<(u64, bool)>) -> bool {
    match last {
        Some((when, true)) => days_since(when).is_none_or(|d| d >= TEST_EVERY_DAYS),
        _ => true,
    }
}

/// The Versions dialog: the latest and every older run, newest first, each with what it changed.
/// A run that kept replaced copies offers to show them.
fn history_list(
    ui: &mut egui::Ui,
    t: &Tokens,
    root: &Path,
    runs: &[library::Run],
    pick: &mut Option<String>,
) {
    let muted = |s: &str| RichText::new(s).color(t.muted);
    ui.add(
        egui::Label::new(muted(
            "Each backup keeps the copies it replaced, so you can restore or read the backup as it was then. Files the phone already has are still never replaced.",
        ))
        .wrap(),
    );
    ui.add_space(6.0);
    if ui
        .radio(pick.is_none(), "Latest: everything in the backup now")
        .clicked()
    {
        *pick = None;
    }
    if runs.is_empty() {
        ui.label(muted(
            "No older versions yet. Each backup from now on adds one.",
        ));
    }
    // The newest run is the latest itself, so it is listed for what it did but not picked. One
    // that changed nothing left the backup as the one before it did.
    let same = |k: usize, run: &library::Run| {
        k > 0 && run.changed_nothing() && pick.as_deref() != Some(run.name.as_str())
    };
    let left_out = runs
        .iter()
        .rev()
        .enumerate()
        .filter(|(k, r)| same(*k, r))
        .count();
    let shown: Vec<_> = runs
        .iter()
        .rev()
        .enumerate()
        .filter(|(k, r)| !same(*k, r))
        .collect();
    for (k, run) in shown {
        ui.add_space(4.0);
        // Backups made by older versions of the app name it "MTP".
        let how = match run.how.as_str() {
            "MTP" => "File transfer",
            how => how,
        };
        let label = format!("{}, {how}", run.day_and_time());
        if k == 0 {
            ui.label(RichText::new(format!("{label} (latest)")).font(semibold(14.0)));
        } else if ui
            .radio(pick.as_deref() == Some(run.name.as_str()), label)
            .clicked()
        {
            *pick = Some(run.name.clone());
        }
        ui.horizontal_wrapped(|ui| {
            ui.add_space(24.0);
            ui.label(muted(&run.said()));
            if !run.replaced.is_empty() && ui.link("Show replaced copies").clicked() {
                let dir = root.join(library::HISTORY).join(&run.name);
                let _ = phone::start_alone(phone::explorer().arg(dir));
            }
        });
    }
    if left_out > 0 {
        ui.add_space(4.0);
        let said = match left_out {
            1 => "1 backup that changed nothing is not listed.".to_string(),
            n => format!("{} backups that changed nothing are not listed.", count(n)),
        };
        ui.label(muted(&said));
    }
}

impl App {
    /// How the running or last restore stands. A check is not a restore.
    pub(crate) fn restore_phase(&self) -> Phase {
        match &self.restore_msg {
            _ if self.busy.load(Ordering::Relaxed) => {
                if self.job == Job::Restore && self.checking.is_none() {
                    Phase::Running
                } else {
                    Phase::Idle
                }
            }
            None => Phase::Idle,
            Some(Ok((_, failed))) => Phase::Done(*failed),
            Some(Err(_)) => Phase::Stopped,
        }
    }

    /// Whether a restore or transfer that finished without a failure still says something the
    /// user must see, such as airplane mode left on.
    pub(crate) fn read_this(&self) -> bool {
        matches!(&self.restore_msg, Some(Ok((m, 0))) if !sorted(m).0.is_empty())
    }

    /// How far a restore that stopped got with its files. None when it stopped before them or
    /// after: a percent would then claim more or less than is there.
    pub(crate) fn copied_back(&self) -> Option<f32> {
        let files = restore::Part::Files;
        let among_files = self.onto
            && self.counted.1 > 0
            && self.asked_back.contains(&files)
            && !self.back.iter().any(|(part, _)| *part == files);
        self.fraction.filter(|_| among_files)
    }

    /// What a restore or transfer to `phone` that stopped left to do.
    pub(crate) fn stopped_note(&self, phone: &str) -> String {
        if !self.onto {
            return format!("Nothing was sent to {phone}.");
        }
        let left: Vec<String> = self
            .asked_back
            .iter()
            .filter(|part| !self.back.contains(&(**part, true)))
            .map(|part| match part {
                restore::Part::Files => "photos and files".into(),
                restore::Part::Apps => "apps".into(),
                restore::Part::Personal(k) => restore::PERSONAL[*k].to_lowercase(),
            })
            .collect();
        if left.is_empty() {
            return "Copied files are safe.".into();
        }
        format!("Not copied yet: {}.", words::and_list(&left))
    }

    /// What the main button would restore, while there is something to restore.
    fn restore_plan(&self) -> Option<Plan> {
        // Never one of several phones by guesswork.
        if self.many_phones() {
            return None;
        }
        let serial = self.adb_phone()?.0.to_string();
        let chosen = self
            .backups
            .iter()
            .find(|b| Some(&b.path) == self.chosen.as_ref())?;
        let only = self
            .only
            .as_ref()
            .filter(|(folder, ..)| *folder == chosen.path)
            .map(|(_, picked, _)| picked.clone());
        let has_files =
            chosen.files || (self.version_of(&chosen.path).is_some() && chosen.older_files);
        // A choice the chosen backup has nothing for is ignored, not run.
        let files = self.restore_files && has_files && only.as_ref().is_none_or(|o| !o.is_empty());
        let apps = self.restore_apps && chosen.apps;
        let personal: [bool; 4] =
            std::array::from_fn(|k| self.restore_personal[k] && chosen.personal[k]);
        (files || apps || personal.contains(&true)).then(|| {
            (
                serial,
                chosen.path.clone(),
                files,
                apps,
                only.filter(|_| files),
                personal,
            )
        })
    }

    /// The page: the backups beside the phone when there is room, the cable across the top when not.
    pub(crate) fn restore_tab(&mut self, ui: &mut egui::Ui, t: &Tokens) -> Cmd {
        let plan = self.restore_plan();
        // What the last check or job found comes first, in sight without scrolling.
        let answered = self.restore_result(ui, t, plan.as_ref());
        // Room for the page's scroll bar, which a result brings: the page keeps its shape.
        if ui.available_width() >= 715.0 {
            // Under a result the page scrolls, so the columns need not squeeze into what is left.
            self.restore_columns(ui, t, if answered { 420.0 } else { 240.0 });
        } else {
            self.restore_band(ui, t);
        }
        self.restore_cmd(plan)
    }

    fn restore_columns(&mut self, ui: &mut egui::Ui, t: &Tokens, least: f32) {
        let top = ui.cursor().min;
        let height = (self.room_below(ui, top.y) - 14.0).max(least);
        let area = Rect::from_min_size(top, vec2(ui.available_width(), height));
        ui.allocate_rect(area, egui::Sense::hover());
        let gutter = (area.width() * 0.16).clamp(100.0, 280.0);
        let col = (area.width() - gutter) / 2.0;
        let list = Rect::from_min_size(area.min, vec2(col, height));
        let right = Rect::from_min_max(egui::pos2(area.right() - col, area.top()), area.max);
        let mut row = None;
        ui.scope_builder(egui::UiBuilder::new().max_rect(list), |ui| {
            own_scroll(ui, "backups", height, |ui| row = self.backup_list(ui, t));
        });

        let phase = self.restore_phase();
        let phone = egui::pos2(right.left() + 11.0, area.top() + 22.0);
        let b = egui::pos2(right.left() - 16.0, phone.y);
        let connected = self.adb_phone().is_some();
        let (mut plug, mut seal) = (connected as u8 as f32, 0.0);
        if let Some(y) = row {
            let target = y.clamp(list.top() + 20.0, list.bottom() - 20.0);
            // The plug glides to the new folder, and the cable swings slack while it travels.
            let now = if self.motion {
                spring(ui.ctx(), egui::Id::unique("restore-plug"), target, 0.35)
            } else {
                target
            };
            let a = egui::pos2(list.right() + 16.0, now);
            let loose = egui::pos2(a.x + (b.x - a.x) * 0.58, b.y + 44.0);
            (plug, seal) = self.cable(
                ui,
                t,
                Cord {
                    id: "restore",
                    a,
                    b,
                    loose,
                    sag: 12.0 + (target - now).abs() * 0.5,
                    phase,
                    connected,
                    phone_at_b: true,
                    coil: None,
                },
            );
        }
        let ink = mix(mix(t.muted, t.ink, plug), t.accent, seal);
        let (glyph, size) = self.device_icon(self.adb_phone().map(|p| p.0), 36.0);
        icon(ui, phone, glyph, size, ink);
        badge(ui, t, phone + vec2(12.0, 17.0), seal);
        let tx = right.left() + 36.0;
        // Leaves room for the percent or outcome at the right edge, when there is one.
        let max = right.width() - if phase == Phase::Idle { 36.0 } else { 136.0 };
        // Without a phone its note says what to do, which needs the whole line.
        let note_max = if connected { max } else { right.width() - 36.0 };
        let (name, note) = self.restore_phone_words();
        let at = |dy: f32| egui::pos2(tx, area.top() + dy);
        put(
            ui,
            at(4.0),
            Align2::LEFT_TOP,
            txt(&name, 15.0, 600.0, t.ink),
            max,
        );
        put(
            ui,
            at(25.0),
            Align2::LEFT_TOP,
            txt(&note, 12.0, 400.0, t.muted),
            note_max,
        );
        let words = (
            egui::pos2(right.right(), area.top() + 2.0),
            connected.then(|| egui::pos2(right.right(), area.top() + 25.0)),
            Align2::RIGHT_TOP,
        );
        self.mid_words(ui, t, words, 18.0, phase, "Restored", !connected);

        let rows = Rect::from_min_max(egui::pos2(right.left(), area.top() + 54.0), right.max);
        let room = rows.height() - 2.0 * HIT - 16.0;
        ui.scope_builder(egui::UiBuilder::new().max_rect(rows), |ui| {
            own_scroll(ui, "restore-rows", rows.height(), |ui| {
                self.restore_rows(ui, t, room);
                self.test_due_line(ui, t);
            });
        });
    }

    fn restore_band(&mut self, ui: &mut egui::Ui, t: &Tokens) {
        let w = ui.available_width();
        let narrow = w < 560.0;
        let (cols, each) = tile_grid(w, 0.0, 4);
        let block = 6usize.div_ceil(cols) as f32 * (each.y + TILE_GAP);
        let rest = self.room_below(ui, ui.cursor().top()) - 14.0 - 8.0 - HIT;
        let hero = picture_height(rest - block, narrow);
        let (rect, _) = ui.allocate_exact_size(vec2(w, hero), egui::Sense::hover());
        let (lx, rx) = (rect.left(), rect.right());
        let by = rect.bottom() - if narrow { 42.0 } else { 46.0 };
        let y = rect.top() + (by - rect.top() - 4.0) * 0.5;
        let (folder, phone) = (egui::pos2(lx + 18.0, y), egui::pos2(rx - 11.0, y));
        let a = egui::pos2(folder.x + 34.0, y);
        let b = egui::pos2(phone.x - 27.0, y);
        let loose = egui::pos2(a.x + (b.x - a.x) * 0.42, y + (by - y - 22.0).max(16.0));
        let phase = self.restore_phase();
        let connected = self.adb_phone().is_some();
        let sag = if narrow { 16.0 } else { 30.0 };
        if hero > WORDS_ONLY {
            let (plug, seal) = self.cable(
                ui,
                t,
                Cord {
                    id: "restore",
                    a,
                    b,
                    loose,
                    sag,
                    phase,
                    connected,
                    phone_at_b: true,
                    coil: None,
                },
            );
            icon(ui, folder, ICON_FOLDER, 36.0, t.ink);
            let ink = mix(mix(t.muted, t.ink, plug), t.accent, seal);
            let (glyph, size) = self.device_icon(self.adb_phone().map(|p| p.0), 36.0);
            icon(ui, phone, glyph, size, ink);
            badge(ui, t, phone + vec2(8.0, 17.0), seal);
        }

        let chosen = self
            .backups
            .iter()
            .find(|b| Some(&b.path) == self.chosen.as_ref());
        let name = chosen.map_or("No backup chosen".to_string(), |b| {
            Self::label(&self.backups, b)
        });
        let when = chosen.map_or(String::new(), |b| saved_when(b.age_days));
        let (phone_name, note) = self.restore_phone_words();
        let sub_y = by + if narrow { 22.0 } else { 26.0 };
        let (full, left) = (rx - lx, (rx - lx) / 2.0 - 80.0);
        let title = |s: &str| txt(s, 15.0, 600.0, t.ink);
        let sub = |s: &str| txt(s, 12.0, 400.0, t.muted);
        if narrow {
            let max = full - 118.0;
            put(
                ui,
                egui::pos2(lx, by + 2.0),
                Align2::LEFT_TOP,
                title(&name),
                max,
            );
            let to = if phase == Phase::Stopped && !connected {
                "Phone unplugged".to_string()
            } else {
                format!("To {phone_name}")
            };
            put(ui, egui::pos2(lx, sub_y), Align2::LEFT_TOP, sub(&to), full);
            let words = (egui::pos2(rx, by), None, Align2::RIGHT_TOP);
            self.mid_words(ui, t, words, 15.0, phase, "Restored", !connected);
        } else {
            put(
                ui,
                egui::pos2(lx, by + 2.0),
                Align2::LEFT_TOP,
                title(&name),
                left,
            );
            put(
                ui,
                egui::pos2(lx, sub_y),
                Align2::LEFT_TOP,
                sub(&when),
                left,
            );
            put(
                ui,
                egui::pos2(rx, by + 2.0),
                Align2::RIGHT_TOP,
                title(&phone_name),
                left,
            );
            put(
                ui,
                egui::pos2(rx, sub_y),
                Align2::RIGHT_TOP,
                sub(&note),
                left,
            );
            let x = rect.center().x;
            let words = (
                egui::pos2(x, by),
                Some(egui::pos2(x, sub_y)),
                Align2::CENTER_TOP,
            );
            self.mid_words(ui, t, words, 18.0, phase, "Restored", !connected);
        }
        ui.add_space(8.0);
        // As beside each other in a wide window: which backup, then what of it.
        self.backup_list(ui, t);
        ui.add_space(18.0);
        self.restore_rows(ui, t, 0.0);
        self.test_due_line(ui, t);
    }

    /// The phone's name and state, or what to do without one.
    fn restore_phone_words(&self) -> (String, String) {
        match self.adb_phone() {
            Some((serial, model)) => (model.to_string(), self.phone_note(serial)),
            None => self.no_phone_words("Plug it in with USB debugging on"),
        }
    }

    /// What can come back from the chosen backup.
    fn restore_rows(&mut self, ui: &mut egui::Ui, t: &Tokens, room: f32) {
        let phase = self.restore_phase();
        let locked = self.running();
        self.battery_warnings(ui, t);
        if phase == Phase::Idle && self.adb_phone().is_none() {
            self.connect_help(ui, t, true);
        }
        let chosen = self
            .backups
            .iter()
            .find(|b| Some(&b.path) == self.chosen.as_ref());
        let version = chosen.and_then(|b| self.version_of(&b.path));
        let has_files = chosen.is_some_and(|b| b.files || (version.is_some() && b.older_files));
        let older_only = version.is_none() && chosen.is_some_and(|b| b.older_files);
        let has_apps = chosen.is_some_and(|b| b.apps);
        let has_personal = chosen.map_or([false; 4], |b| b.personal);
        let path = chosen.map(|b| b.path.clone());
        let folder = path.clone();
        let (files_line, label) = self.picked_words(path.as_ref());

        let w = ui.available_width();
        let (r, _) = ui.allocate_exact_size(vec2(w, HIT), egui::Sense::hover());
        let at = egui::pos2(r.left(), r.center().y);
        put(
            ui,
            at,
            Align2::LEFT_CENTER,
            txt("What to restore", 13.0, 600.0, t.ink),
            w,
        );

        let has = (has_files, has_apps);
        let personal = Some(has_personal);
        self.onto_tiles(ui, t, room, &files_line, has, personal, locked, phase);
        ui.add_space(6.0);
        let can = !locked && has_files && self.restore_files;
        let why = files_why(locked, has_files, older_only);
        if quiet(ui, t, &label, can)
            .on_disabled_hover_text(why)
            .clicked()
            && let Some(path) = path
        {
            self.open_picker(ui.ctx(), path, false);
        }
        if let Some(b) = folder {
            let words = match &version {
                Some(name) => format!(
                    "Version: {}…",
                    library::Run {
                        name: name.clone(),
                        ..Default::default()
                    }
                    .day_and_time()
                ),
                None => "Version: latest…".to_string(),
            };
            if quiet(ui, t, &words, !locked)
                .on_hover_text("Restore or read the backup as it was after an earlier backup.")
                .on_disabled_hover_text(WAIT_FOR_JOB)
                .clicked()
            {
                self.ask_version(b.clone(), version);
            }
        }
        ui.add_enabled(
            !locked,
            egui::Checkbox::new(
                &mut self.pick.check_before_restore,
                "Check files before restoring",
            ),
        )
        .on_hover_text(
            "Are they still as they were saved? Leaves out any file that changed on this computer since the backup. Also used when moving to a new phone. Slower on a slow drive.",
        );
        ui.add_enabled(
            !locked,
            egui::Checkbox::new(
                &mut self.pick.check_after_restore,
                "Check restored files on the phone",
            ),
        )
        .on_hover_text(
            "Did they arrive whole? The phone reads back each copy and removes any that arrived damaged. Also used when moving to a new phone. Slower.",
        );
        ui.add(
            egui::Label::new(txt(
                "Anything the phone already has is skipped, never replaced. Apps come back without their logins and data.",
                12.0,
                400.0,
                t.muted,
            ))
            .wrap(),
        );
    }

    /// The files tile's line and the Choose button's words, with any files picked in `folder`.
    pub(crate) fn picked_words(&self, folder: Option<&PathBuf>) -> (String, String) {
        match self.only.as_ref().filter(|(f, ..)| Some(f) == folder) {
            Some((_, picked, total)) => (
                format!("{} of {}", count(picked.len()), files(*total)),
                format!(
                    "Choose files ({} of {})…",
                    count(picked.len()),
                    count(*total)
                ),
            ),
            None => ("All files".into(), "Choose files…".into()),
        }
    }

    /// What the tile of `part` says while a restore or transfer runs or after it, and whether all
    /// of it is on the phone. None while it is not known yet.
    fn back_outcome(&self, part: restore::Part, phase: Phase) -> Option<(&'static str, bool)> {
        let done = self.back.iter().find(|(p, _)| *p == part);
        match (phase, done) {
            (Phase::Idle, _) | (Phase::Running, None) => None,
            (_, Some((_, true))) | (Phase::Done(0), None) => Some(("Copied", true)),
            (_, Some((_, false))) => Some(("Not all copied", false)),
            (_, None) => Some(("Not copied", false)),
        }
    }

    /// What can go onto a phone, as tiles. `has` says if there are (files, apps) to copy at all;
    /// `personal`, which of `restore::PERSONAL` there are, or None where they cannot go yet.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn onto_tiles(
        &mut self,
        ui: &mut egui::Ui,
        t: &Tokens,
        room: f32,
        files_line: &str,
        (has_files, has_apps): (bool, bool),
        personal: Option<[bool; 4]>,
        locked: bool,
        phase: Phase,
    ) {
        // Nothing is known of a backup not chosen yet.
        let not_in = match (self.tab, &self.chosen) {
            (Tab::Restore, None) if self.backups.is_empty() => "No backup yet",
            (Tab::Restore, None) => "Choose a backup",
            _ => "Not in backup",
        };
        const NOT_YET: &str = "Not yet";
        let item = |part: restore::Part, glyph, name, has: bool, chosen: bool, line| {
            let on = chosen && has;
            match self.back_outcome(part, phase).filter(|_| on) {
                _ if !has => (glyph, name, not_in, Mark::Off, true),
                Some((said, true)) => (glyph, name, said, Mark::Tick, false),
                Some((said, false)) => (glyph, name, said, Mark::Warn, false),
                None => (glyph, name, line, Mark::of(on), false),
            }
        };
        let mut items = vec![
            item(
                restore::Part::Files,
                "\u{E91B}",
                "Photos, files",
                has_files,
                self.restore_files,
                files_line,
            ),
            item(
                restore::Part::Apps,
                "\u{E71D}",
                "Apps",
                has_apps,
                self.restore_apps,
                "Without logins",
            ),
        ];
        match personal {
            None => items.extend([
                ("\u{E77B}", "Contacts", NOT_YET, Mark::Off, true),
                ("\u{E8BD}", "Messages", NOT_YET, Mark::Off, true),
            ]),
            Some(has) => {
                const GLYPHS: [&str; 4] = ["\u{E77B}", "\u{E717}", "\u{E787}", "\u{E8BD}"];
                const LINES: [&str; 4] = [
                    "Only new ones",
                    "Only new ones",
                    "New calendar",
                    "Phone will ask",
                ];
                for k in 0..4 {
                    items.push(item(
                        restore::Part::Personal(k),
                        GLYPHS[k],
                        restore::PERSONAL[k],
                        has[k],
                        self.restore_personal[k],
                        LINES[k],
                    ));
                }
            }
        }
        let (cols, each) = tile_grid(ui.available_width(), room, items.len());
        for (row, chunk) in items.chunks(cols).enumerate() {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = TILE_GAP;
                for (k, (glyph, name, line, mark, dim)) in chunk.iter().enumerate() {
                    if tile(ui, t, (glyph, name, line), *mark, locked, *dim, each) {
                        // What the last restore did is over once other things are chosen.
                        self.clear_restore_result();
                        match row * cols + k {
                            0 => self.restore_files = !self.restore_files,
                            1 => self.restore_apps = !self.restore_apps,
                            n => self.restore_personal[n - 2] ^= true,
                        }
                    }
                }
            });
            ui.add_space(TILE_GAP - ui.spacing().item_spacing.y);
        }
    }

    /// Asks for another folder of backups, and lists it once one is chosen.
    pub(crate) fn find_another(&mut self) {
        let start = self.dest.clone();
        self.choose_path(
            move || {
                rfd::FileDialog::new()
                    .set_directory(jobs::dialog_folder(&start))
                    .pick_folder()
            },
            |app, dir| app.scan_another(&dir),
        );
    }

    /// The backups in the folder. Returns where the chosen one sits, so the cable can leave from it.
    fn backup_list(&mut self, ui: &mut egui::Ui, t: &Tokens) -> Option<f32> {
        let locked = self.running();
        let w = ui.available_width();
        let mut find = false;
        // A folder opened with "Find another…" is not where this app keeps its backups.
        let elsewhere = !self.scanned.as_os_str().is_empty() && self.scanned != self.dest;
        let heading = if elsewhere {
            "Backups in this folder"
        } else {
            "Your backups"
        };
        ui.allocate_ui_with_layout(vec2(w, HIT), Layout::left_to_right(Align::Center), |ui| {
            ui.label(txt(heading, 13.0, 600.0, t.ink));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                find = quiet(ui, t, "Find another…", !locked)
                    .on_disabled_hover_text(WAIT_FOR_JOB)
                    .clicked();
            });
        });
        if find {
            self.find_another();
        }
        let (line, _) = ui.allocate_exact_size(vec2(w, 22.0), egui::Sense::hover());
        let y = line.center().y;
        icon(
            ui,
            egui::pos2(line.left() + 9.0, y),
            ICON_FOLDER,
            14.0,
            t.muted,
        );
        let full = self.scanned.display().to_string();
        let shown = put(
            ui,
            egui::pos2(line.left() + 24.0, y),
            Align2::LEFT_CENTER,
            txt(&short_path(ui, &full), 12.0, 400.0, t.muted),
            w - 24.0,
        );
        ui.interact(shown, ui.scope_id().with("scanned"), egui::Sense::hover())
            .on_hover_text(&full);
        if elsewhere && !locked && link(ui, t, "Back to my backups") {
            let mine = self.dest.clone();
            self.scan(&mine);
        }
        ui.add_space(4.0);
        if let Some(e) = &self.scan_err {
            ui.add(egui::Label::new(RichText::new(e).color(t.error)).wrap());
        }
        if self.backups.is_empty() && self.scanning {
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(16.0));
                ui.label(txt("Looking for backups…", 12.0, 400.0, t.muted));
            });
        } else if self.backups.is_empty() && self.scan_err.is_none() {
            ui.add(
                egui::Label::new(txt(
                    "No backups in this folder yet. Back up a phone first, or find the folder that holds your backups.",
                    12.0,
                    400.0,
                    t.muted,
                ))
                .wrap(),
            );
        }
        let gap = std::mem::replace(&mut ui.spacing_mut().item_spacing.y, 4.0);
        let mut row = None;
        let mut action = None;
        let mut pressed = None;
        for b in &self.backups {
            let on = self.chosen.as_ref() == Some(&b.path);
            let label = Self::label(&self.backups, b);
            let many = self.backups.len() > 1;
            let tested = self.drills.get(&b.path).copied();
            let (press, act, y) =
                backup_card(ui, t, b, &label, on, locked, many, self.motion, tested);
            if press {
                pressed = Some(b.path.clone());
            }
            if on {
                row = Some(y);
            }
            if let Some(a) = act {
                action = Some((a, b.path.clone()));
            }
        }
        ui.spacing_mut().item_spacing.y = gap;
        if row.is_some() {
            ui.add_space(6.0);
            ui.add(egui::Label::new(txt(IS_IT_GOOD, 12.0, 400.0, t.muted)).wrap());
        }
        if pressed.is_some() {
            self.choose(pressed);
        }
        match action {
            Some((0, path)) => {
                let _ = phone::start_alone(phone::explorer().arg(path));
            }
            Some((1, path)) => {
                let name = shown_name(&self.backups, &path);
                self.show_ask(Ask::Rename(path, name, None));
            }
            Some((2, path)) => self.verify(path),
            Some((3, path)) => self.drill(path),
            Some((4, path)) => self.export(path),
            Some((5, path)) => self.show_ask(Ask::Copy(path, None)),
            Some((6, path)) => {
                if !password::has_password(&path) {
                    self.show_ask(Ask::Password(path, PwStep::new()));
                } else if !self.ask_password(&path, false) {
                    self.open_password_menu(&path);
                }
            }
            Some((FINISH, path)) => self.finish_protecting(path),
            Some((_, path)) => self.ask_delete(path),
            None => {}
        }
        row
    }

    /// What a command bar says while a job of another page runs: that job, not this page's
    /// "Ready to…".
    pub(crate) fn other_job_words(&self) -> (String, String) {
        let percent = self
            .fraction
            .map_or(String::new(), |f| format!(" {:.0}%", (f * 100.0).floor()));
        let title = match self.job {
            Job::Backup => format!("Backing up…{percent}"),
            Job::Verify => format!("Checking the backup…{percent}"),
            Job::Drill => format!("Testing a restore…{percent}"),
            Job::Copy => format!("Combining backups…{percent}"),
            Job::Delete => "Deleting the backup…".into(),
            Job::Export => format!("Exporting…{percent}"),
            Job::Protect => format!("Changing the backup's protection…{percent}"),
            Job::Restore => "Checking…".into(),
        };
        (title, self.status.clone())
    }

    /// What the command bar says and offers.
    fn restore_cmd(&self, plan: Option<Plan>) -> Cmd {
        let busy = self.busy.load(Ordering::Relaxed);
        let phase = self.restore_phase();
        let checked = matches!(self.preview_for(plan.as_ref()), Some(Ok(_)));
        let phone = self.adb_phone().is_some();
        let cannot = matches!(self.preview_for(plan.as_ref()), Some(Err(_)));
        let answer = self.job_answer();
        let (title, note): (String, String) = match phase {
            Phase::Running => running_words(&self.status, &self.now),
            _ if busy => self.other_job_words(),
            Phase::Idle if answer.is_some() => answer.map_or(Default::default(), |a| {
                (a.title.into(), answer_note(a.bad).into())
            }),
            Phase::Idle if cannot => ("Cannot restore".into(), answer_note(true).into()),
            Phase::Done(0) if self.read_this() => (
                "Finished, but read this".into(),
                "The top of the page says what.".into(),
            ),
            Phase::Done(0) => (
                "Restore finished".into(),
                restore_done_note(0, self.restore_report.is_some()).into(),
            ),
            Phase::Done(n) => (
                finished_with(n),
                restore_done_note(n, self.restore_report.is_some()).into(),
            ),
            Phase::Stopped if self.restore_waits_for_password() => {
                (WAITS_FOR_PASSWORD.into(), GOES_ON.into())
            }
            Phase::Stopped => (
                self.stopped_at.map_or("Restore stopped".into(), |f| {
                    format!("Stopped at {:.0}%", (f * 100.0).floor())
                }),
                match phone {
                    true => self.stopped_note("the phone"),
                    false => {
                        let left = self.stopped_note("the phone");
                        format!("{left} Connect a phone to try again.")
                    }
                },
            ),
            Phase::Idle if !phone => (
                "Connect a phone to restore".into(),
                "With USB debugging on.".into(),
            ),
            Phase::Idle if self.many_phones() => (
                "Unplug the other phones".into(),
                "Only the phone to restore to may be connected.".into(),
            ),
            Phase::Idle if self.backups.is_empty() => {
                ("No backups to restore yet".into(), String::new())
            }
            Phase::Idle if self.chosen.is_none() => {
                ("Choose a backup to restore".into(), String::new())
            }
            Phase::Idle if plan.is_none() => ("Pick something to restore".into(), String::new()),
            Phase::Idle if checked => (
                "Ready to restore".into(),
                match self.preview_for(plan.as_ref()) {
                    Some(Ok(said)) if said.contains(restore::PICTURE_MESSAGES) => {
                        "Picture messages sent to you during it may not arrive.".into()
                    }
                    _ => "Nothing changes yet.".into(),
                },
            ),
            Phase::Idle => (
                "Ready to check".into(),
                "Shows what would come back. Changes nothing on the phone.".into(),
            ),
        };
        let open = match phase {
            Phase::Done(0) => self.restore_report.clone(),
            _ => None,
        };
        Cmd {
            title,
            note,
            label: match phase {
                Phase::Done(0) => "Open report",
                Phase::Done(_) | Phase::Stopped => "Try again",
                _ if checked => "Restore now",
                _ => "Check restore",
            },
            enabled: open.is_some() || (plan.is_some() && phase != Phase::Done(0)),
            plan: plan.map(|p| (p, !checked)),
            open,
            again: matches!(phase, Phase::Done(_) | Phase::Stopped),
        }
    }

    /// What the last check found, while the choices still match it.
    /// A plan that only leaves out kinds the check covered still has its check: the preview
    /// table's ticks do that.
    pub(crate) fn preview_for(&self, plan: Option<&Plan>) -> Option<&Result<String, String>> {
        self.preview
            .as_ref()
            .filter(|(p, _)| {
                Some(p) == plan
                    || plan.is_some_and(|plan| {
                        narrows(p, plan) && self.rows.as_ref().is_some_and(|(c, _)| c == p)
                    })
            })
            .map(|(_, r)| r)
    }

    /// What the last job on a backup itself found: Verify, Test, Export, Copy, Delete or its
    /// password. Restore's own: it never shows on Transfer.
    fn job_answer(&self) -> Option<Answer<'_>> {
        if self.tab != Tab::Restore || self.busy.load(Ordering::Relaxed) {
            return None;
        }
        let of_chosen =
            |(folder, _): &&(PathBuf, Result<String, String>)| Some(folder) == self.chosen.as_ref();
        if let Some(r) = &self.tidy_msg {
            let (text, bad) = said(r);
            let title = match (bad, self.job) {
                (false, Job::Protect) => self.protect_title,
                (true, Job::Protect) => "Not finished",
                (false, Job::Delete) => "Backup deleted",
                (true, Job::Delete) => "Backup not deleted",
                (false, _) => "Backups combined",
                (true, _) => "Combining stopped",
            };
            return Some(Answer::new(title, text, bad));
        }
        if let Some((_, r)) = self.verified.as_ref().filter(of_chosen) {
            let (text, bad) = said(r);
            let title = if bad {
                "Backup not verified"
            } else {
                "Backup verified"
            };
            return Some(Answer::new(title, text, bad));
        }
        if let Some((_, r)) = self.drilled.as_ref().filter(of_chosen) {
            let (title, bad) = test_title(r);
            return Some(Answer::new(title, said(r).0, bad));
        }
        self.export_msg.as_ref().map(|(folder, r)| {
            let (text, bad) = said(r);
            let title = if bad {
                "Export stopped"
            } else {
                "Export finished"
            };
            Answer {
                open: Some(folder),
                ..Answer::new(title, text, bad)
            }
        })
    }

    /// Whether the restore or transfer that stopped has its password question up.
    pub(crate) fn restore_waits_for_password(&self) -> bool {
        self.asks_password_for(|rerun| {
            matches!(rerun, Rerun::Job(Job::Restore) | Rerun::Transfer(_))
        })
    }

    /// Whether a password question is up, or waiting its turn, whose answer runs `job` again.
    pub(crate) fn asks_password_for(&self, job: impl Fn(&Rerun) -> bool) -> bool {
        let asks = self.ask.iter().chain(&self.asks_waiting);
        asks.into_iter()
            .any(|a| matches!(a, Ask::Unlock(_, _, _, Some(rerun), ..) if job(rerun)))
    }

    /// Shows `said` as the answer to what was just pressed, in sight at the top of the page.
    fn answer_with(&mut self, said: Result<String, String>) {
        self.tidy_msg = Some(said);
        self.to_result = true;
    }

    /// Says when the chosen backup has not had a test restore for long.
    fn test_due_line(&self, ui: &mut egui::Ui, t: &Tokens) {
        if !self.busy.load(Ordering::Relaxed)
            && let Some(chosen) = &self.chosen
            && test_due(self.drills.get(chosen).copied())
        {
            ui.add_space(12.0);
            ui.add(egui::Label::new(txt(TEST_DUE, 12.0, 400.0, t.muted)).wrap());
        }
    }

    /// What the last check, restore or other job found, above everything else on the page. True
    /// when there is anything to show.
    pub(crate) fn restore_result(
        &mut self,
        ui: &mut egui::Ui,
        t: &Tokens,
        plan: Option<&Plan>,
    ) -> bool {
        let restore = self.tab == Tab::Restore;
        let top = ui.cursor().top();
        if let Some(answer) = self.job_answer() {
            ui.add_space(8.0);
            result_box(t).show(ui, |ui| {
                ui.set_width(ui.available_width());
                let ink = if answer.bad { t.error } else { t.ink };
                let title = RichText::new(answer.title).font(semibold(16.0)).color(ink);
                read_out(&ui.label(title));
                read_out(&ui.label(answer.text));
                if let Some(folder) = answer.open {
                    ui.add_space(4.0);
                    if quiet(ui, t, "Open folder", true).clicked() {
                        let _ = phone::start_alone(phone::explorer().arg(folder));
                    }
                }
            });
        }
        if let Some(r) = self
            .preview_for(plan)
            .filter(|_| !self.busy.load(Ordering::Relaxed))
            .cloned()
        {
            let rows = match (&r, plan) {
                (Ok(_), Some(plan)) if restore => self
                    .rows_for(Some(plan))
                    .map(|rows| (rows.to_vec(), plan.clone())),
                _ => None,
            };
            ui.add_space(8.0);
            result_box(t).show(ui, |ui| {
                ui.set_width(ui.available_width());
                let (title, color, text) = match &r {
                    Ok(m) => ("What will happen", t.ink, m.clone()),
                    Err(e) if self.tab == Tab::Transfer => ("Cannot transfer", t.error, e.clone()),
                    Err(e) => ("Cannot restore", t.error, e.clone()),
                };
                ui.label(RichText::new(title).font(semibold(16.0)).color(color));
                match rows {
                    Some((rows, plan)) if !rows.is_empty() => {
                        let (wrong, rest) = sorted(&lines_kept(&text, &rows, &plan));
                        said_lines(ui, &wrong, t.warning);
                        self.preview_table(ui, t, &rows, &plan);
                        said_lines(ui, &rest, t.ink);
                    }
                    _ if r.is_ok() => {
                        let (wrong, rest) = sorted(&text);
                        said_lines(ui, &wrong, t.warning);
                        said_lines(ui, &rest, t.ink);
                    }
                    _ => {
                        ui.label(text.as_str());
                    }
                }
            });
        }
        match &self.restore_msg {
            Some(Ok((m, failed))) => {
                ui.add_space(8.0);
                result_box(t).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let what = if self.tab == Tab::Transfer {
                        "Transfer"
                    } else {
                        "Restore"
                    };
                    let (wrong, rest) = sorted(m);
                    let (how, ink) = match (*failed, wrong.is_empty()) {
                        (0, true) => ("finished", t.ink),
                        (0, false) => ("finished, but read this", t.warning),
                        _ => ("finished with problems", t.warning),
                    };
                    let title = RichText::new(format!("{what} {how}"));
                    ui.label(title.font(semibold(16.0)).color(ink));
                    said_lines(ui, &wrong, t.error);
                    said_lines(ui, &rest, t.ink);
                    // A clean one has the report on the main button.
                    if *failed > 0 {
                        self.open_restore_report(ui, t);
                    }
                });
            }
            Some(Err(_)) if self.restore_waits_for_password() => {
                ui.add_space(8.0);
                waits_for_password(ui, t);
            }
            Some(Err(e)) => {
                ui.add_space(8.0);
                result_box(t).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        RichText::new(if self.tab == Tab::Transfer {
                            "Transfer stopped"
                        } else {
                            "Restore stopped"
                        })
                        .font(semibold(16.0))
                        .color(t.error),
                    );
                    let (wrong, rest) = sorted(e);
                    said_lines(ui, &wrong, t.error);
                    said_lines(ui, &rest, t.ink);
                    self.open_restore_report(ui, t);
                });
            }
            None => {}
        }
        let shown = ui.cursor().top() > top;
        if shown {
            ui.add_space(8.0);
        }
        shown
    }

    /// A backup's name in lists. Two phones of the same model: told apart by the end of the ID
    /// in "<model>_<id>".
    pub(crate) fn label(all: &[library::Saved], b: &library::Saved) -> String {
        let twin = all.iter().filter(|o| o.name == b.name).count() > 1;
        let id = b
            .path
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.rsplit_once('_'))
            .map(|(_, id)| id)
            .filter(|_| twin);
        match id {
            Some(id) => format!(
                "{} (ID {})",
                b.name,
                id.char_indices().rev().nth(3).map_or(id, |(i, _)| &id[i..])
            ),
            None => b.name.clone(),
        }
    }

    /// Renames the backup `path` to `name` on a worker, as a slow or sleeping drive may take a
    /// while. The Rename dialog stays, waiting, until the answer: then it closes, or says why not.
    pub(crate) fn rename(&mut self, path: PathBuf, name: String) {
        if self.running() {
            self.show_ask(Ask::Rename(
                path,
                name,
                Some("A job is running. Press Rename again when it ends.".into()),
            ));
            return;
        }
        self.show_ask(Ask::Rename(path.clone(), name.clone(), None));
        self.renaming = true;
        let (from, to) = (path.clone(), name.clone());
        self.later(
            move || library::rename_backup(&from, &to),
            move |app, r| {
                app.renaming = false;
                app.ask.take_if(|a| matches!(a, Ask::Rename(..)));
                match r.and_then(|r| r) {
                    Ok(new) => {
                        app.renamed_backup(&path, &new);
                        app.choose(Some(new.clone()));
                        // A backup folder chosen on its own is listed under its new name.
                        let dir = if app.scanned == path {
                            new
                        } else {
                            app.scanned.clone()
                        };
                        app.rescan(&dir);
                    }
                    Err(e) => app.show_ask(Ask::Rename(path, name, Some(e))),
                }
            },
        );
    }

    /// The dialog about the chosen backup: delete, rename or copy into another.
    pub(crate) fn ask_dialog(&mut self, ctx: &egui::Context, t: &Tokens) {
        let busy = self.ask_busy || self.renaming;
        let Some(ask) = &mut self.ask else {
            if std::mem::take(&mut self.typed_secret) {
                forget_typing(ctx);
            }
            return;
        };
        self.typed_secret |= holds_secret(ask);
        let label_of = |path: &Path| backup_label(&self.backups, path);
        let muted = |s: &str| RichText::new(s).color(t.muted);
        let answer = match ask {
            Ask::Delete(path, older) => {
                let older = *older;
                let (name, bytes) = label_of(path);
                let full = match bytes {
                    Some(n) => format!("{} ({})", path.display(), size(n)),
                    None => path.display().to_string(),
                };
                confirm(
                    ctx,
                    &format!("Delete the backup of {name}?"),
                    "Delete",
                    "Cancel",
                    true,
                    |ui| {
                        ui.label(concat!(
                            "This moves the whole folder to ",
                            phone_backup::the_trash!(),
                            ":"
                        ));
                        ui.label(RichText::new(full).font(semibold(14.0)));
                        if older > 0 {
                            ui.label(match older {
                                1 => "Its older version goes with it.".to_string(),
                                n => format!("Its {} older versions go with it.", count(n)),
                            });
                        }
                        ui.label(muted(phone_backup::by_system!(
                            "You can bring it back from the Recycle Bin. If the folder is too big for it, Windows asks before deleting it for good.",
                            "You can bring it back from the Trash. If its drive has no Trash, you are asked before it is deleted for good."
                        )));
                    },
                )
            }
            Ask::DeleteForGood(path) => {
                let (name, _) = label_of(path);
                let full = path.display().to_string();
                confirm(
                    ctx,
                    &format!("Delete the backup of {name} for good?"),
                    "Delete for good",
                    "Keep it",
                    true,
                    |ui| {
                        ui.label("Its drive has no Trash, so it cannot be moved there:");
                        ui.label(RichText::new(full).font(semibold(14.0)));
                        ui.label(muted("Deleted for good, it cannot be brought back."));
                    },
                )
            }
            Ask::Rename(_, name, err) => {
                let mut entered = false;
                confirm(ctx, "Rename backup", "Rename", "Cancel", true, |ui| {
                    let r = ui
                        .add(egui::TextEdit::singleline(name).desired_width(f32::INFINITY))
                        .accessible_name("New name");
                    entered = typed_in(ui, &r);
                    if let Some(e) = err {
                        ui.label(RichText::new(e.as_str()).color(t.error));
                    }
                    ui.label(muted(
                        "The next backup of this phone usually goes on in the renamed folder. If the phone cannot be matched to it, the backup goes to a folder with the usual name.",
                    ));
                })
                .or(entered.then_some(true))
            }
            Ask::Unlock(path, password, err, _, recovery, can_recover) => {
                let (name, _) = label_of(path);
                let ready = !password.is_empty() && !busy;
                let title = if *recovery {
                    format!("Recovery key for {name}")
                } else {
                    format!("Password for {name}")
                };
                let can_recover = *can_recover;
                let mut entered = false;
                confirm(ctx, &title, "Unlock", "Cancel", ready, |ui| {
                    ui.label(if *recovery {
                        "Type the recovery key you kept when the password was set."
                    } else {
                        "This backup is protected with a password."
                    });
                    let edit = egui::TextEdit::singleline(&mut **password)
                        .password(!*recovery)
                        .desired_width(f32::INFINITY);
                    let what = if *recovery {
                        "Recovery key"
                    } else {
                        "Password"
                    };
                    let r = ui.add_enabled(!busy, edit).accessible_name(what);
                    entered = typed_in(ui, &r);
                    if let Some(e) = err {
                        ui.label(RichText::new(e.as_str()).color(t.error));
                    }
                    checking(ui, t, busy);
                    let other = match (*recovery, can_recover) {
                        (true, _) => Some("Use the password instead"),
                        (false, true) => Some("Forgot the password? Use the recovery key"),
                        (false, false) => None,
                    };
                    if let Some(other) = other
                        && !busy
                        && ui.link(other).clicked()
                    {
                        *recovery = !*recovery;
                        password.clear();
                        *err = None;
                    }
                    ui.label(muted("It stays unlocked until you close Phone Backup."));
                })
                .or((entered && ready).then_some(true))
            }
            Ask::Password(path, step) => {
                let (name, _) = label_of(path);
                password_dialog(ctx, t, &name, step, busy)
            }
            Ask::Recovery(path, key, kept) => {
                let (name, _) = label_of(path);
                let done = recovery_dialog(ctx, t, &name, key, kept);
                recovery_closes(*kept, done).then_some(false)
            }
            Ask::Archive(path, pw, again, err, must) => {
                let (name, _) = label_of(path);
                archive_dialog(ctx, t, &name, (pw, again), err.as_deref(), *must)
            }
            Ask::OpenArchive(_, pw, err) => {
                let ready = !pw.is_empty() && !busy;
                let mut entered = false;
                confirm(
                    ctx,
                    "Password for this archive",
                    "Open",
                    "Cancel",
                    ready,
                    |ui| {
                        let edit = egui::TextEdit::singleline(&mut **pw)
                            .password(true)
                            .desired_width(f32::INFINITY);
                        let r = ui.add_enabled(!busy, edit).accessible_name("Password");
                        entered = typed_in(ui, &r);
                        if let Some(e) = err {
                            ui.label(RichText::new(e.as_str()).color(t.error));
                        }
                        checking(ui, t, busy);
                        ui.label(muted("It is unpacked into your backup folder as a new backup. If it came from a backup with a password, it gets this password."));
                    },
                )
                .or((entered && ready).then_some(true))
            }
            Ask::History(path, runs, pick) => {
                let (name, _) = label_of(path);
                confirm(
                    ctx,
                    &format!("Versions of {name}"),
                    "Use this version",
                    "Cancel",
                    true,
                    |ui| history_list(ui, t, path, runs, pick),
                )
            }
            Ask::Copy(from, into) => {
                let (name, _) = label_of(from);
                let others: Vec<_> = self
                    .backups
                    .iter()
                    .filter(|b| b.path != *from)
                    .map(|b| {
                        (
                            b.path.clone(),
                            Self::label(&self.backups, b),
                            days_ago(b.age_days),
                        )
                    })
                    .collect();
                confirm(
                    ctx,
                    "Combine with another backup",
                    "Combine",
                    "Cancel",
                    into.is_some(),
                    |ui| {
                        ui.label(format!(
                            "Adds every file of {name} to the backup you choose. This one stays as it is."
                        ));
                        ui.label(muted("Files already there are kept. A file with the same name but different contents is saved as name (2)."));
                        ui.add_space(4.0);
                        for (path, other, age) in others {
                            let on = into.as_ref() == Some(&path);
                            if ui.radio(on, format!("{other}, backed up {age}")).clicked() {
                                *into = Some(path);
                            }
                        }
                    },
                )
            }
            Ask::SpaceUnknown(_, said, transfer) => {
                let space = said.iter().any(|l| l.starts_with(restore::SPACE_UNKNOWN));
                let (title, go, what) = match (transfer, space) {
                    (_, false) => (
                        "Restore from a backup that was changed?",
                        "Restore anyway",
                        "restore",
                    ),
                    (true, true) => (
                        "Transfer without knowing the free space?",
                        "Transfer anyway",
                        "transfer",
                    ),
                    (false, true) => (
                        "Restore without knowing the free space?",
                        "Restore anyway",
                        "restore",
                    ),
                };
                confirm(ctx, title, go, "Cancel", true, |ui| {
                    for line in said.iter() {
                        ui.add(egui::Label::new(line.as_str()).wrap());
                    }
                    if space {
                        ui.label(muted(&format!("If it fills up, the {what} stops part way: the files copied by then stay on the phone, and nothing already there is replaced.")));
                        ui.label(muted(
                            "The phone shows its free space in Settings, under Storage.",
                        ));
                    }
                })
            }
            Ask::TakeOver(plan, transfer, _) => {
                let wifi = phone::is_wifi(&plan.0);
                let (go, what) = match transfer {
                    true => ("Transfer", "transfer"),
                    false => ("Restore", "restore"),
                };
                // Of a transfer's two phones, the one copied to is taken over.
                let named = self.pair_names.get(&plan.0).filter(|_| *transfer);
                let phone = named.map_or("the phone", |name| name.as_str());
                let title = format!("Leave {phone} alone during the {what}");
                confirm(ctx, &title, go, "Cancel", true, |ui| {
                    ui.add(egui::Label::new(take_over_words(what, phone, wifi)).wrap());
                    let phone = named.map_or("The phone", |name| name.as_str());
                    ui.label(muted(&if wifi {
                        format!("{phone} shows a notice until the {what} ends.")
                    } else {
                        format!("{phone} shows a notice until the {what} ends, then airplane mode goes off again.")
                    }));
                })
            }
            Ask::Note(title, text) => {
                let text = text.clone();
                dialog(ctx, "note", title, 440.0, "OK", |ui| {
                    ui.add(egui::Label::new(text).wrap());
                })
                .then_some(false)
            }
            Ask::Folder(folder, yes) => confirm_three(
                ctx,
                &folder_question_title(&folder.question.folder),
                FOLDER_YES,
                FOLDER_NO,
                FOLDER_CANCEL,
                |ui| {
                    ui.label(folder_question_model(
                        &folder.question.model,
                        folder.question.last_backup.as_deref(),
                    ));
                    ui.add(egui::Label::new(FOLDER_WHY).wrap());
                },
            )
            .map(|said| {
                *yes = said == Some(true);
                said.is_some()
            }),
        };
        // While a password is checked, nothing closes its dialog. On test data, nothing acts on
        // the made-up backups.
        let answer = match answer {
            _ if busy => None,
            Some(true) if self.fixture != Fixture::Real => Some(false),
            a => a,
        };
        match answer {
            Some(false) => self.ask = None,
            Some(true) => match self.ask.take() {
                Some(Ask::Delete(path, _)) => self.tidy(Job::Delete, path, None),
                Some(Ask::DeleteForGood(path)) => self.delete_for_good(path),
                Some(Ask::History(path, _, pick)) => self.use_version(path, pick),
                Some(Ask::Copy(from, into)) => self.tidy(Job::Copy, from, into),
                Some(Ask::Password(path, step)) => self.password_step(path, step),
                Some(ask @ Ask::Unlock(..)) => self.check_password(ask),
                Some(Ask::Recovery(..) | Ask::Note(..)) => {}
                Some(Ask::SpaceUnknown(plan, _, transfer)) => {
                    self.show_ask(Ask::TakeOver(plan, transfer, true))
                }
                Some(Ask::TakeOver(plan, transfer, ok)) => self.run_agreed(plan, transfer, ok),
                Some(Ask::Archive(path, pw, again, _, must)) => {
                    if pw.is_empty() && again.is_empty() {
                        self.save_zip(path, None);
                    } else if pw.chars().count() < 8 || *pw != *again {
                        let why = if *pw != *again {
                            "The two passwords are not the same."
                        } else {
                            "Use at least 8 characters."
                        };
                        self.show_ask(Ask::Archive(path, pw, again, Some(why.into()), must));
                    } else {
                        self.save_zip(path, Some(pw));
                    }
                }
                Some(Ask::OpenArchive(zip, pw, _)) => self.check_zip_password(zip, pw),
                // The name it already goes by: nothing to change.
                Some(Ask::Rename(path, name, _)) if name == shown_name(&self.backups, &path) => {}
                Some(Ask::Rename(path, name, _)) => self.rename(path, name),
                Some(Ask::Folder(folder, yes)) => self.answer_folder(folder, yes),
                None => {}
            },
            None => {}
        }
        // A dialog from a worker waited for this one to close.
        if self.ask.is_none() && !self.asks_waiting.is_empty() {
            self.ask = Some(self.asks_waiting.remove(0));
        }
    }

    /// Notes on the listed backup in `path` whether it is unlocked now.
    fn opened(&mut self, path: &Path, open: bool) {
        for b in self.backups.iter_mut().filter(|b| b.path == path) {
            b.open = open;
        }
    }

    /// Checks a typed password or recovery key off the window's thread (it takes a second on
    /// purpose) while the dialog waits, then runs what the question on screen holds to run.
    fn check_password(&mut self, ask: Ask) {
        let Ask::Unlock(path, typed, _, job, recovery, can) = ask else {
            return;
        };
        let (root, key) = (path.clone(), typed.clone());
        self.show_ask(Ask::Unlock(path, typed, None, job, recovery, can));
        self.ask_busy = true;
        self.later(
            move || {
                if recovery {
                    password::unlock_with_recovery(&root, &key)
                } else {
                    password::unlock(&root, &key)
                }
            },
            move |app, r| {
                app.ask_busy = false;
                match r.and_then(|r| r) {
                    Ok(()) => {
                        let Some(Ask::Unlock(root, _, _, rerun, ..)) = app.ask.take() else {
                            return;
                        };
                        app.opened(&root, true);
                        app.unlocked(rerun);
                        // The password was forgotten, so a new one is asked for.
                        if recovery {
                            let step = PwStep::Change {
                                pw: Default::default(),
                                again: Default::default(),
                                err: None,
                            };
                            app.offer_ask(Ask::Password(root, step));
                        }
                    }
                    Err(e) => {
                        if let Some(Ask::Unlock(_, _, err, ..)) = &mut app.ask {
                            *err = Some(e);
                        }
                    }
                }
            },
        );
    }

    /// Acts on the password dialog's main button. Making a key from a password takes a second
    /// on purpose, so that runs off the window's thread while the dialog waits.
    fn password_step(&mut self, path: PathBuf, step: PwStep) {
        let check = |pw: &str, again: &str| match missing_password(pw, again) {
            "" => Ok(()),
            missing => Err(missing.to_string()),
        };
        match step {
            PwStep::New {
                pw,
                again,
                all,
                sure,
                ..
            } => {
                let err = check(&pw, &again).err();
                let typed = pw.clone();
                let failed = err.is_some();
                let step = PwStep::New {
                    pw,
                    again,
                    all,
                    sure,
                    err,
                };
                self.show_ask(Ask::Password(path.clone(), step));
                if failed {
                    return;
                }
                let scope = if all {
                    password::Scope::All
                } else {
                    password::Scope::Data
                };
                self.ask_busy = true;
                let root = path;
                self.later(
                    move || {
                        password::set_password(&root, &typed, scope)
                            .map(|()| password::make_recovery(&root))
                    },
                    |app, r| {
                        app.ask_busy = false;
                        let Some(Ask::Password(path, mut step)) = app.ask.take() else {
                            return;
                        };
                        match r.and_then(|r| r) {
                            Ok(key) => {
                                app.protect(path.clone(), false);
                                app.show_ask(match key {
                                    Ok(key) => Ask::Recovery(path, key, false),
                                    Err(e) => no_recovery_key(&e),
                                });
                            }
                            Err(e) => {
                                if let PwStep::New { err, .. } = &mut step {
                                    *err = Some(e);
                                }
                                app.show_ask(Ask::Password(path, step));
                            }
                        }
                    },
                );
            }
            PwStep::Change { pw, again, .. } => {
                let err = check(&pw, &again).err();
                let typed = pw.clone();
                let failed = err.is_some();
                let step = PwStep::Change { pw, again, err };
                self.show_ask(Ask::Password(path.clone(), step));
                if failed {
                    return;
                }
                self.ask_busy = true;
                self.later(
                    move || password::change_password(&path, &typed),
                    |app, r| {
                        app.ask_busy = false;
                        match r.and_then(|r| r) {
                            Ok(()) => {
                                app.ask = None;
                                app.job = Job::Protect;
                                app.protect_title = "Password changed";
                                app.answer_with(Ok(
                                    "The password is changed. Use the new one from now on.".into(),
                                ));
                            }
                            Err(e) => {
                                if let Some(Ask::Password(_, PwStep::Change { err, .. })) =
                                    &mut app.ask
                                {
                                    *err = Some(e);
                                }
                            }
                        }
                    },
                );
            }
            PwStep::Remove => self.protect(path, true),
            PwStep::Menu { .. } => {
                let step = PwStep::Change {
                    pw: Default::default(),
                    again: Default::default(),
                    err: None,
                };
                self.show_ask(Ask::Password(path, step));
            }
            // Both read or write the backup's password file: off the window's thread, with the
            // dialog held, so no job can start before the files are changed to match.
            PwStep::Finish if self.running() => {
                self.job = Job::Protect;
                self.answer_with(Err(PROTECT_WAITS.into()));
            }
            PwStep::Scope(_) if self.running() => {
                self.job = Job::Protect;
                self.answer_with(Err(SCOPE_WAITS.into()));
            }
            PwStep::Finish => {
                let root = path.clone();
                if !self.hold_password_dialog(&path) {
                    return;
                }
                self.later(
                    move || -> Result<Option<password::Pending>, String> {
                        password::lock_of(&root).map(|l| l.and_then(|l| l.pending))
                    },
                    move |app, r| {
                        app.release_password_dialog();
                        match r.and_then(|r| r) {
                            Ok(Some(password::Pending::Remove)) => app.protect_now(path, true),
                            Ok(Some(password::Pending::Protect)) => app.protect_now(path, false),
                            Ok(None) => {
                                app.job = Job::Protect;
                                app.answer_with(Err("No unfinished password change was found for this backup. Check that its drive is connected, then try again.".into()));
                            }
                            Err(e) => {
                                app.job = Job::Protect;
                                app.answer_with(Err(e));
                            }
                        }
                    },
                );
            }
            PwStep::Scope(scope) => {
                let root = path.clone();
                if !self.hold_password_dialog(&path) {
                    return;
                }
                self.later(
                    move || password::set_scope(&root, scope),
                    move |app, r| {
                        app.release_password_dialog();
                        match r.and_then(|r| r) {
                            Ok(()) => app.protect_now(path, false),
                            Err(e) => {
                                app.job = Job::Protect;
                                app.answer_with(Err(e));
                            }
                        }
                    },
                );
            }
            PwStep::Narrow => self.password_step(path, PwStep::Scope(password::Scope::Data)),
            PwStep::Lock => {
                password::forget(&path);
                self.opened(&path, false);
                self.job = Job::Protect;
                self.protect_title = "Backup locked";
                self.answer_with(Ok(
                    "Its password is asked for again before it is read or added to.".into(),
                ));
            }
            PwStep::Rekey | PwStep::NewRecovery => {
                let root = path.clone();
                // Until the key is made, the password dialog stays with its buttons waiting: a
                // second click would make a second key and the first shown would stop working,
                // and the window must not look free while the key is on its way.
                if !self.hold_password_dialog(&path) {
                    return;
                }
                self.later(
                    move || password::make_recovery(&root),
                    |app, r| {
                        app.release_password_dialog();
                        match r.and_then(|r| r) {
                            Ok(key) => app.offer_ask(Ask::Recovery(path, key, false)),
                            Err(e) => {
                                app.job = Job::Protect;
                                app.answer_with(Err(e));
                            }
                        }
                    },
                );
            }
        }
    }

    /// Goes on with the stopped password change of `path`, asking for its password first when it
    /// was not typed yet.
    fn finish_protecting(&mut self, path: PathBuf) {
        if password::locked(&path) {
            self.show_ask(Ask::unlock(path.clone(), Some(Rerun::Finish(path))));
        } else {
            self.password_step(path, PwStep::Finish);
        }
    }

    /// Shows the password menu of `path`, or why its lock file could not be read.
    fn open_password_menu(&mut self, path: &Path) {
        match PwStep::menu(path) {
            Ok(step) => self.show_ask(Ask::Password(path.to_path_buf(), step)),
            Err(e) => self.show_ask(Ask::Note(
                "The password settings could not be read".into(),
                e,
            )),
        }
    }

    /// Keeps the password menu of `path` on screen with its buttons waiting while a change to
    /// its password file is made off the window's thread. False when the menu could not be read.
    fn hold_password_dialog(&mut self, path: &Path) -> bool {
        match PwStep::menu(path) {
            Ok(step) => {
                self.show_ask(Ask::Password(path.to_path_buf(), step));
                self.ask_busy = true;
                true
            }
            Err(e) => {
                self.ask_busy = false;
                self.job = Job::Protect;
                self.answer_with(Err(e));
                false
            }
        }
    }

    /// Closes the password menu [`Self::hold_password_dialog`] held, once the change is made.
    fn release_password_dialog(&mut self) {
        self.ask_busy = false;
        if matches!(self.ask, Some(Ask::Password(..))) {
            self.ask = None;
        }
    }

    /// Changes the files of `folder` to match its password file, or says why it waits: a job
    /// that started meanwhile would otherwise leave them unchanged without a word.
    fn protect_now(&mut self, folder: PathBuf, remove: bool) {
        if self.running() {
            self.job = Job::Protect;
            self.answer_with(Err(PROTECT_WAITS.into()));
        } else {
            self.protect(folder, remove);
        }
    }

    /// Runs the job that stopped to ask for a password again, or the backup by itself with the
    /// folder and choices it started with. While another command-bar job runs it waits in
    /// `again` for that job to end.
    pub(crate) fn unlocked(&mut self, job: Option<Rerun>) {
        let Some(job) = job else { return };
        if let Rerun::Finish(path) = job {
            return self.finish_protecting(path);
        }
        match &job {
            Rerun::Job(Job::Backup) | Rerun::Backup(_) | Rerun::Transfer(_) => {}
            Rerun::ByItself(by) => {
                // The user is here now: the folder's used-up tries do not hold this backup back.
                self.auto_tries.remove(&by.look.root);
            }
            Rerun::Job(_) | Rerun::Finish(_) => return,
        }
        if self.busy.load(Ordering::Relaxed) {
            match (self.again.as_mut(), job) {
                (Some(Rerun::Backup(waiting)), Rerun::Backup(by)) => {
                    for a in by.answers {
                        if !waiting.answers.contains(&a) {
                            waiting.answers.push(a);
                        }
                    }
                }
                (Some(Rerun::Job(Job::Backup)), job @ Rerun::Backup(_)) => self.again = Some(job),
                (None, job) => self.again = Some(job),
                _ => {}
            }
        } else {
            self.run_unlocked(job);
        }
    }

    /// Runs what an unlocked question asked for: a backup by hand, or a backup by itself with
    /// the folder and choices its phone started with.
    fn run_unlocked(&mut self, job: Rerun) {
        match job {
            Rerun::Job(Job::Backup) => self.start(),
            Rerun::Backup(by) => {
                self.start_with_answers(self.dest.clone(), self.pick.clone(), by.answers.clone())
            }
            Rerun::Transfer(by) => {
                self.run_transfer_answers(by.plan, by.space_unknown_ok, by.answers)
            }
            Rerun::ByItself(by) => {
                if !self.has_adb_phone(&by.serial) {
                    self.auto_said = Some(auto::Wait::Gone.words(&by.model));
                } else {
                    self.back_up_by_itself(&by.serial, &by.model, None, &by.look);
                }
            }
            Rerun::Job(_) | Rerun::Finish(_) => {}
        }
    }

    /// Takes the user's yes or no about `folder` and starts the backup or transfer again with it.
    pub(crate) fn answer_folder(&mut self, folder: FolderAsk, yes: bool) {
        // The backup starts again, and asks again about another phone's folder.
        self.asks_waiting.retain(|a| !matches!(a, Ask::Folder(..)));
        let mut answers = folder.answers;
        let q = folder.question;
        answers.push(backup::FolderAnswer {
            phone: q.phone,
            model: q.model,
            android_id: q.android_id,
            phone_id: q.phone_id,
            folder: q.folder,
            yes,
        });
        match folder.retry {
            FolderRetry::Backup => {
                self.unlocked(Some(Rerun::Backup(Box::new(BackupRerun { answers }))));
            }
            FolderRetry::Transfer(mut run) => {
                run.answers = answers;
                self.unlocked(Some(Rerun::Transfer(run)));
            }
        }
    }

    /// Asks for the backup's password when reading what the job needs takes one not yet
    /// entered: personal data, or with `files` files and apps too. True when it asked: the
    /// caller then waits for the next click.
    pub(crate) fn ask_password(&mut self, folder: &Path, files: bool) -> bool {
        let ask = store::needs_password(folder, files);
        if ask {
            self.show_ask(Ask::unlock(folder.to_path_buf(), None));
        }
        ask
    }

    pub(crate) fn open_restore_report(&self, ui: &mut egui::Ui, t: &Tokens) {
        if let Some(path) = &self.restore_report {
            ui.add_space(4.0);
            if quiet(ui, t, "Open report", true).clicked() {
                let _ = phone::start_alone(phone::explorer().arg(path));
            }
        }
    }
}

/// A spinner while a typed password is being checked.
fn checking(ui: &mut egui::Ui, t: &Tokens, busy: bool) {
    if busy {
        ui.horizontal(|ui| {
            ui.add(egui::Spinner::new().size(16.0));
            ui.label(RichText::new("Checking the password…").color(t.muted));
        });
    }
}

impl App {
    /// Shows the versions of the backup `b` to choose from, `version` ticked. Reading them
    /// reads every run of the backup: off the window's thread, the dialog opening when done.
    fn ask_version(&mut self, b: PathBuf, version: Option<String>) {
        let root = b.clone();
        self.later(
            move || listed_runs(&root),
            move |app, r| {
                app.show_ask(match r {
                    Ok(runs) => Ask::History(b, runs, version),
                    Err(e) => Ask::Note("The versions could not be read".into(), e),
                })
            },
        );
    }

    /// Asks before the backup at `path` is deleted, saying how many older versions go with
    /// it: counting them reads its runs, off the window's thread.
    fn ask_delete(&mut self, path: PathBuf) {
        let root = path.clone();
        self.later(
            move || library::versions(&root).saturating_sub(1),
            move |app, r| match r {
                Ok(older) => app.show_ask(Ask::Delete(path, older)),
                Err(e) => app.show_ask(Ask::Note("The backup could not be read".into(), e)),
            },
        );
    }
}

/// The runs a backup lists as its versions: those that finished, and those stopped part way
/// that still kept copies of files they replaced (counted alone by `library::versions`).
fn listed_runs(root: &Path) -> Vec<library::Run> {
    listed(library::runs(root))
}

fn listed(mut runs: Vec<library::Run>) -> Vec<library::Run> {
    runs.retain(|r| r.finished || !r.replaced.is_empty());
    runs
}

/// The recovery key dialog closes only on Done, which needs the "I have kept it" tick: Esc or
/// a click outside would lose a key that is shown only once.
fn recovery_closes(kept: bool, done: bool) -> bool {
    kept && done
}

/// The password is set, but its recovery key could not be made: said, not left out silently.
fn no_recovery_key(why: &str) -> Ask {
    Ask::Note(
        "No recovery key yet".into(),
        format!(
            "The password is set, but its recovery key could not be made: {why} Choose Password on the backup, then Make a recovery key, to try again."
        ),
    )
}

/// The name the backup `path` goes by, without the phone's ID its folder's name ends with.
fn shown_name(backups: &[library::Saved], path: &Path) -> String {
    match backups.iter().find(|b| b.path == path) {
        Some(b) => b.name.clone(),
        None => path.file_name().map_or_else(
            || path.display().to_string(),
            |n| library::name_of(&n.to_string_lossy()),
        ),
    }
}

/// A backup's name for a dialog, and its size when known. A folder not in the list goes by its
/// own name, not its full path, which would also become the printable key page's file name.
fn backup_label(backups: &[library::Saved], path: &Path) -> (String, Option<u64>) {
    backups
        .iter()
        .find(|b| b.path == path)
        .map(|b| (App::label(backups, b), b.bytes))
        .unwrap_or_else(|| (shown_name(backups, path), None))
}

/// What the dialog before a restore or transfer (`what`) says. Airplane mode is left out for a
/// phone on Wi-Fi, which never gets it (see `restore::take_over`).
fn take_over_words(what: &str, phone: &str, wifi: bool) -> String {
    let lost = "Don't use it: files saved on it at the same time could be lost.";
    if wifi {
        format!("During the {what}, Phone Backup takes over {phone}. {lost}")
    } else {
        format!(
            "During the {what}, Phone Backup takes over {phone} and turns on airplane mode, if the phone allows it. Calls and texts won't arrive until it finishes. {lost}"
        )
    }
}

/// The menu's protect button: widening runs at once, narrowing asks first (`asks_first`).
fn scope_choice(all: bool) -> (PwStep, &'static str) {
    if all {
        (PwStep::Narrow, "Protect only personal data")
    } else {
        (PwStep::Scope(password::Scope::All), "Protect everything")
    }
}

/// Menu choices that drop protection or cannot be undone ask first, on a page of their own.
fn asks_first(step: &PwStep) -> bool {
    matches!(step, PwStep::Remove | PwStep::Narrow | PwStep::Rekey)
}

/// The password dialog: give the backup a password, or change, widen, narrow, lock or remove
/// it. Some(true) runs the step it ends on (`password_step`).
/// True for a dialog with a field for a password or a recovery key.
fn holds_secret(ask: &Ask) -> bool {
    matches!(
        ask,
        Ask::Unlock(..) | Ask::Password(..) | Ask::Archive(..) | Ask::OpenArchive(..)
    )
}

/// Drops what egui keeps of every text field's typing: its undo steps hold the text itself,
/// so a password would otherwise stay in memory after its dialog closed.
pub(crate) fn forget_typing(ctx: &egui::Context) {
    ctx.data_mut(|d| d.remove_by_type::<egui::text_edit::TextEditState>());
}

/// Asks for the password of a new archive of the backup `name`: needed when the backup has one
/// (`must`), optional otherwise. Enter in either box answers as the button does.
fn archive_dialog(
    ctx: &egui::Context,
    t: &Tokens,
    name: &str,
    (pw, again): (
        &mut zeroize::Zeroizing<String>,
        &mut zeroize::Zeroizing<String>,
    ),
    err: Option<&str>,
    must: bool,
) -> Option<bool> {
    let ready = !must || (!pw.is_empty() && !again.is_empty());
    let mut entered = false;
    confirm(
        ctx,
        &format!("Save {name} as one file"),
        "Choose where…",
        "Cancel",
        ready,
        |ui| {
            ui.label(if must {
                "This backup has a password, so the archive gets one too. It can be the same password or another."
            } else {
                "A password is optional. Without one, anyone with the file can open it."
            });
            for (label, text) in [("Password", pw), ("Type it again", again)] {
                ui.label(label);
                let edit = egui::TextEdit::singleline(&mut **text)
                    .password(true)
                    .desired_width(f32::INFINITY);
                let r = ui.add(edit).accessible_name(label);
                entered |= typed_in(ui, &r);
            }
            if let Some(e) = err {
                ui.label(RichText::new(e).color(t.error));
            }
            ui.label(
                RichText::new("If you lose this password, nobody can open the file. It has no recovery key.")
                    .color(t.warning),
            );
            ui.label(RichText::new(concat!("With a password, 7-Zip opens the archive and asks for it; ", phone_backup::by_system!("Windows' own zip folders cannot", "some file managers cannot"), ". Photos and videos are stored as they are, so the file is about as big as the backup.")).color(t.muted));
        },
    )
    .or((entered && ready).then_some(true))
}

/// What a new password still needs, or "" when it will do.
fn missing_password(pw: &str, again: &str) -> &'static str {
    if pw.is_empty() {
        "Type a password first."
    } else if pw.chars().count() < 8 {
        "Use at least 8 characters."
    } else if again.is_empty() {
        "Type it again."
    } else if pw != again {
        "The two passwords are not the same."
    } else {
        ""
    }
}

fn password_dialog(
    ctx: &egui::Context,
    t: &Tokens,
    name: &str,
    step: &mut PwStep,
    busy: bool,
) -> Option<bool> {
    let muted = |s: &str| RichText::new(s).color(t.muted);
    // The first field starts with the cursor in it. Enter in a field answers as the button.
    let entered = std::cell::Cell::new(false);
    let typed = |ui: &mut egui::Ui, label: &str, text: &mut String| {
        ui.label(label);
        let r = ui
            .add_enabled(
                !busy,
                egui::TextEdit::singleline(text)
                    .password(true)
                    .desired_width(f32::INFINITY),
            )
            .accessible_name(label);
        if typed_in(ui, &r) {
            entered.set(true);
        }
    };
    let enter = |ready: bool| (entered.get() && ready).then_some(true);
    let error = |ui: &mut egui::Ui, err: &Option<String>| {
        if let Some(e) = err {
            ui.label(RichText::new(e.as_str()).color(t.error));
        }
    };
    match step {
        PwStep::New {
            pw,
            again,
            all,
            sure,
            err,
        } => {
            let missing = match missing_password(pw, again) {
                "" if !*sure => "Tick the box first.",
                missing => missing,
            };
            let ready = missing.is_empty() && !busy;
            let title = format!("Protect {name} with a password");
            confirm_once(ctx, &title, "Protect", "Cancel", (busy, missing), |ui| {
                typed(ui, "Password", pw);
                typed(ui, "Type it again", again);
                error(ui, err);
                checking(ui, t, busy);
                ui.add_space(6.0);
                ui.label("What it protects:");
                ui.radio_value(all, false, "Contacts, calls, messages and calendar");
                ui.label(muted(concat!(
                    "Photos, videos and files stay ordinary files that open in ",
                    phone_backup::file_manager!(),
                    "."
                )));
                ui.radio_value(all, true, "Everything copied from the phone");
                ui.label(muted(concat!("Photos, videos and files then open only through Phone Backup, not with a double-click in ", phone_backup::file_manager!(), ".")));
                ui.add_space(6.0);
                ui.checkbox(sure, "I understand that without the password or the recovery key shown next, nobody can open this backup, not even Phone Backup.");
                ui.label(muted("File names stay visible. Exports are ordinary files and are not protected. Changing a large backup takes a while; you can stop and finish later."));
                ui.label(muted(concat!("To open a protected file in another program, Phone Backup puts an unprotected copy of it in ", phone_backup::by_system!("Windows'", "the computer's"), " temporary folder until Phone Backup closes.")));
            })
            .or(enter(ready))
        }
        PwStep::Change { pw, again, err } => {
            let missing = missing_password(pw, again);
            let ready = missing.is_empty() && !busy;
            confirm_once(
                ctx,
                "New password",
                "Change password",
                "Cancel",
                (busy, missing),
                |ui| {
                    typed(ui, "New password", pw);
                    typed(ui, "Type it again", again);
                    error(ui, err);
                    checking(ui, t, busy);
                    ui.label(muted(
                        "The files stay sealed with the same key; only the password that opens it changes, so this is quick. A copy of this backup made earlier still opens with the old password.",
                    ));
                    ui.label(muted(
                        "If someone may know the old password, remove the password and set a new one instead: that makes a new key.",
                    ));
                },
            )
            .or(enter(ready))
        }
        PwStep::Remove => confirm(
            ctx,
            &format!("Remove the password of {name}?"),
            "Remove password",
            "Cancel",
            true,
            |ui| {
                ui.label("Every protected file is opened and saved as an ordinary file again.");
                ui.label(muted(
                    "Anyone who can open the backup folder can then read it.",
                ));
            },
        ),
        PwStep::Menu {
            all,
            pending,
            recovery,
            finish,
        } => {
            let (all, pending, recovery, finish) = (*all, *pending, *recovery, *finish);
            let mut next = None;
            let answer = confirm(
                ctx,
                &format!("Password of {name}"),
                "Change password…",
                "Close",
                !busy,
                |ui| {
                    ui.label(if all {
                        "The password protects everything copied from the phone."
                    } else {
                        "The password protects contacts, calls, messages and calendar."
                    });
                    if let Some(finish) = finish {
                        ui.add_space(4.0);
                        ui.label(RichText::new(finish).color(t.error));
                    }
                    if let Some(p) = pending {
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(match p {
                                password::Pending::Protect => {
                                    "Changing which files are protected was stopped part way."
                                }
                                password::Pending::Remove => {
                                    "Removing the password was stopped part way."
                                }
                            })
                            .color(t.error),
                        );
                        if primary(ui, t, "Finish now", !busy) {
                            next = Some(PwStep::Finish);
                        }
                    }
                    ui.add_space(8.0);
                    let (go, words) = scope_choice(all);
                    if quiet(ui, t, words, pending.is_none() && !busy).clicked() {
                        next = Some(go);
                    }
                    let (words, hint) = if recovery {
                        (
                            "New recovery key…",
                            "Makes a new recovery key. The old one stops working.",
                        )
                    } else {
                        (
                            "Make a recovery key…",
                            "A key that opens the backup if the password is forgotten.",
                        )
                    };
                    if quiet(ui, t, words, !busy).on_hover_text(hint).clicked() {
                        next = Some(if recovery {
                            PwStep::Rekey
                        } else {
                            PwStep::NewRecovery
                        });
                    }
                    if quiet(ui, t, "Lock now", !busy)
                        .on_hover_text("Asks for the password again before the backup is read.")
                        .clicked()
                    {
                        next = Some(PwStep::Lock);
                    }
                    if quiet(ui, t, "Remove password…", !busy).clicked() {
                        next = Some(PwStep::Remove);
                    }
                    // A change to the password file being saved keeps this page busy.
                    if busy {
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            ui.add(egui::Spinner::new().size(16.0));
                            ui.label(muted("Saving the change…"));
                        });
                    }
                },
            );
            match next {
                // Removing, narrowing and a new recovery key ask first, on the next page.
                Some(go) if asks_first(&go) => {
                    *step = go;
                    None
                }
                Some(go) => {
                    *step = go;
                    Some(true)
                }
                None => answer,
            }
        }
        PwStep::Narrow => confirm(
            ctx,
            &format!("Protect only personal data in {name}?"),
            "Protect only personal data",
            "Cancel",
            true,
            |ui| {
                ui.label(
                    "Photos, videos and other files are opened and saved without the password.",
                );
                ui.label(muted(
                    "Anyone who can open the backup folder can then see them. Contacts, calls, messages and calendar stay protected.",
                ));
            },
        ),
        PwStep::Rekey => confirm(
            ctx,
            &format!("New recovery key for {name}?"),
            "Make a new key",
            "Cancel",
            true,
            |ui| {
                ui.label("The old recovery key stops working.");
                ui.label(muted("The new one is shown once. Keep it somewhere safe."));
            },
        ),
        // Steps chosen in the menu run at once and show no page of their own.
        PwStep::Finish | PwStep::Scope(_) | PwStep::Lock | PwStep::NewRecovery => Some(true),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::on_screen::{NORMAL, SMALLEST, Window};

    #[test]
    fn a_grey_button_says_why_when_the_pointer_rests_on_it() {
        let mut app = App::with(
            egui::Context::default(),
            crate::prefs::Prefs::from_kv(|_| None, std::env::temp_dir()),
        );
        app.tab = Tab::Restore;
        app.job = Job::Verify;
        app.busy.store(true, Ordering::Relaxed);
        let mut window = Window::of(&mut app, NORMAL);

        window.rest_on(&mut app, "Find another…");

        assert!(window.control("Find another…").is_some_and(|b| b.off));
        assert!(window.sees("Wait for the job to finish."));
    }

    #[test]
    fn a_backup_is_offered_a_test_restore_when_never_tested_failed_or_tested_long_ago() {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let days = |d: u64| now - d * 86_400;

        assert!(test_due(None));
        assert!(test_due(Some((days(1), false))));
        assert!(test_due(Some((days(TEST_EVERY_DAYS), true))));
        assert!(!test_due(Some((days(TEST_EVERY_DAYS - 1), true))));
        assert!(!test_due(Some((now, true))));
    }

    #[test]
    fn a_test_restore_title_says_when_it_did_not_check_the_backup() {
        let title = |r: &Result<String, String>| test_title(r);
        assert_eq!(
            title(&Ok("Test restore passed.".into())),
            ("Test restore passed", false)
        );
        assert_eq!(
            title(&Err("Test restore failed. 1 of the 50...".into())),
            ("Test restore did not pass", true)
        );
        for r in [
            "The test restore could not finish: this computer has no room for a test copy of files/DCIM/film.mp4.".to_string(),
            "You stopped the test restore. The backup was not changed.".to_string(),
            "This backup has a password. Enter it first: a test restore opens the backup the way a restore does.".to_string(),
        ] {
            assert_eq!(title(&Err(r)), ("Test restore not finished", false));
        }
    }

    #[test]
    fn typing_kept_by_a_password_field_is_dropped() {
        let ctx = egui::Context::default();
        let id = egui::Id::unique("pw");
        let mut pw = String::from("hunter22");
        let mut out = ctx.run_ui(Default::default(), |ui| {
            ui.add(egui::TextEdit::singleline(&mut pw).password(true).id(id));
        });
        out.textures_delta.clear();
        assert!(egui::text_edit::TextEditState::load(&ctx, id).is_some());

        forget_typing(&ctx);

        assert!(egui::text_edit::TextEditState::load(&ctx, id).is_none());
    }

    /// Frames of a dialog: two to settle, then one in which `keys` are pressed. What the last
    /// frame answered.
    fn press(
        keys: &[egui::Key],
        mut dialog: impl FnMut(&egui::Context) -> Option<bool>,
    ) -> Option<bool> {
        let ctx = egui::Context::default();
        let mut answer = None;
        for keys in [&[][..], &[], keys] {
            let input = crate::ui::key_input(keys);
            let mut out = ctx.run_ui(input, |ui| answer = dialog(ui.ctx()));
            out.textures_delta.clear();
        }
        answer
    }

    #[test]
    fn enter_answers_the_archive_and_password_dialogs_once_they_are_filled_in() {
        let t = tokens(false);
        let typed = || zeroize::Zeroizing::new(String::from("hunter22"));
        let (mut pw, mut again, mut empty) = (typed(), typed(), Default::default());
        let filled =
            |ctx: &egui::Context| archive_dialog(ctx, &t, "P", (&mut pw, &mut again), None, true);
        assert_eq!(press(&[egui::Key::Enter], filled), Some(true));
        let half =
            |ctx: &egui::Context| archive_dialog(ctx, &t, "P", (&mut pw, &mut empty), None, true);
        assert_eq!(press(&[egui::Key::Enter], half), None);

        let mut step = PwStep::New {
            pw: typed(),
            again: typed(),
            all: false,
            sure: true,
            err: None,
        };
        let new = |ctx: &egui::Context| password_dialog(ctx, &t, "Pixel", &mut step, false);
        assert_eq!(press(&[egui::Key::Enter], new), Some(true));
        let mut step = PwStep::Change {
            pw: typed(),
            again: typed(),
            err: None,
        };
        let change = |ctx: &egui::Context| password_dialog(ctx, &t, "Pixel", &mut step, false);
        assert_eq!(press(&[egui::Key::Enter], change), Some(true));
        // Not sure yet: Enter does nothing.
        let mut step = PwStep::New {
            pw: typed(),
            again: typed(),
            all: false,
            sure: false,
            err: None,
        };
        let unsure = |ctx: &egui::Context| password_dialog(ctx, &t, "Pixel", &mut step, false);
        assert_eq!(press(&[egui::Key::Enter], unsure), None);
    }

    /// Hands the next worker result to the window, as a frame would.
    fn next_result(app: &mut App) {
        let done = app.rx.recv_timeout(Duration::from_secs(30)).unwrap();
        app.on_event(done);
    }

    #[test]
    fn the_backups_runs_are_read_off_the_windows_thread() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app();

        app.ask_delete(dir.path().to_path_buf());
        assert!(app.ask.is_none(), "not read yet");
        next_result(&mut app);
        assert!(matches!(app.ask, Some(Ask::Delete(_, 0))));

        app.ask = None;
        app.ask_version(dir.path().to_path_buf(), None);
        assert!(app.ask.is_none(), "not read yet");
        next_result(&mut app);
        assert!(matches!(&app.ask, Some(Ask::History(_, runs, None)) if runs.is_empty()));
    }

    #[test]
    fn a_password_file_that_cannot_be_read_is_said_and_starts_no_job() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(password::LOCK), "{not json").unwrap();
        let mut app = app();

        app.password_step(dir.path().to_path_buf(), PwStep::Finish);

        assert!(!app.ask_busy && app.ask.is_none());
        assert!(matches!(app.tidy_msg, Some(Err(_))));
        assert!(!app.running());
    }

    #[test]
    fn a_password_menu_that_cannot_be_read_says_why_instead_of_a_default_menu() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(password::LOCK), "{not json").unwrap();
        let mut app = app();

        app.open_password_menu(dir.path());

        assert!(matches!(app.ask, Some(Ask::Note(..))));
        assert!(!matches!(app.ask, Some(Ask::Password(..))));
    }

    #[test]
    fn a_finish_with_no_password_change_waiting_says_so_and_starts_no_job() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app();

        app.password_step(dir.path().to_path_buf(), PwStep::Finish);
        next_result(&mut app);

        assert!(!app.ask_busy && app.ask.is_none());
        assert_eq!(
            app.tidy_msg,
            Some(Err("No unfinished password change was found for this backup. Check that its drive is connected, then try again.".into()))
        );
        assert!(!app.running());
    }

    #[test]
    fn the_password_files_scope_is_written_off_the_windows_thread() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app();

        // No password here: the write fails, and says so when it comes back.
        app.password_step(
            dir.path().to_path_buf(),
            PwStep::Scope(password::Scope::Data),
        );
        assert!(app.tidy_msg.is_none(), "not written yet");
        next_result(&mut app);
        assert!(matches!(app.tidy_msg, Some(Err(_))));
    }

    fn app() -> App {
        App::with(
            egui::Context::default(),
            crate::prefs::Prefs::from_kv(|_| None, env::temp_dir()),
        )
    }

    fn phone(serial: &str) -> Phone {
        Phone::Adb {
            serial: serial.into(),
            model: "Pixel 8".into(),
            wifi: false,
            battery: None,
            level: None,
            charging: None,
            form: phone::Form::Phone,
        }
    }

    fn folder_ask_app(folder: &Path) -> App {
        let mut app = app();
        app.ask = Some(Ask::Folder(
            FolderAsk {
                question: job::FolderQuestion {
                    phone: "R58M".into(),
                    model: "Pixel 8".into(),
                    mtp: false,
                    android_id: Some("a1".into()),
                    phone_id: None,
                    folder: folder.to_path_buf(),
                    last_backup: Some("2026-12-27".into()),
                },
                answers: Vec::new(),
                retry: FolderRetry::Backup,
            },
            false,
        ));
        app
    }

    fn ask_drawn(app: &mut App) -> (String, Vec<String>) {
        let ctx = app.ctx.clone();
        crate::ui::test_fonts(&ctx);
        ctx.enable_accesskit();
        let t = tokens(false);
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                vec2(900.0, 700.0),
            )),
            ..Default::default()
        };
        let mut text = String::new();
        let mut buttons: Vec<String> = Vec::new();
        for _ in 0..3 {
            let mut out = ctx.run_ui(input.clone(), |ui| app.ask_dialog(ui.ctx(), &t));
            out.textures_delta.clear();
            text.clear();
            for clipped in &out.shapes {
                crate::ui::add_text(&clipped.shape, &mut text);
            }
            if let Some(update) = out.platform_output.accesskit_update {
                for (_, n) in update.nodes {
                    if n.role() == egui::accesskit::Role::Button
                        && let Some(label) = n.label()
                    {
                        let label = label.to_string();
                        if !buttons.contains(&label) {
                            buttons.push(label);
                        }
                    }
                }
            }
        }
        (text, buttons)
    }

    #[test]
    fn the_folder_question_shows_the_phone_folder_date_reason_and_three_buttons() {
        let folder = PathBuf::from("Backups").join("Pixel_8_shared");
        let mut app = folder_ask_app(&folder);

        let (text, buttons) = ask_drawn(&mut app);

        assert!(
            text.contains("Is this the phone backed up in")
                && text.contains("Backups")
                && text.contains("Pixel_8_shared"),
            "{text}"
        );
        assert!(
            text.contains("Pixel 8") && text.contains("2026-12-27"),
            "{text}"
        );
        assert!(text.contains(FOLDER_WHY), "{text}");
        for button in [FOLDER_YES, FOLDER_NO, FOLDER_CANCEL] {
            assert!(buttons.iter().any(|b| b == button), "{button}: {buttons:?}");
        }
    }

    #[test]
    fn saving_one_file_says_a_lost_password_cannot_be_helped() {
        let mut app = App::with(
            egui::Context::default(),
            crate::prefs::Prefs::from_kv(|_| None, std::env::temp_dir()),
        );
        app.ask = Some(Ask::Archive(
            PathBuf::from("Pixel"),
            Default::default(),
            Default::default(),
            None,
            false,
        ));

        let (text, _) = ask_drawn(&mut app);

        assert!(text.contains("nobody can open the file"), "{text}");
    }

    #[test]
    fn cancel_leaves_a_folder_question_and_starts_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("Pixel_8_shared");
        let mut app = folder_ask_app(&folder);
        let ctx = app.ctx.clone();
        let t = tokens(false);
        for keys in [&[][..], &[], &[egui::Key::Escape]] {
            let input = crate::ui::key_input(keys);
            let mut out = ctx.run_ui(input, |ui| app.ask_dialog(ui.ctx(), &t));
            out.textures_delta.clear();
        }

        assert!(app.ask.is_none(), "Cancel closes the question");
        assert!(app.again.is_none(), "Cancel starts nothing");
        assert!(!app.running());
        assert!(!folder.exists(), "Cancel writes nothing");
    }

    #[test]
    fn before_a_transfer_the_phone_to_leave_alone_is_named() {
        let mut app = app();
        app.pair_names.insert("B".into(), "Galaxy S25".into());
        let plan: Plan = ("B".into(), "b".into(), true, false, None, [false; 4]);
        app.show_ask(Ask::TakeOver(plan, true, false));

        let window = Window::of(&mut app, NORMAL);

        assert!(window.sees("Leave Galaxy S25 alone during the transfer"));
    }

    #[test]
    fn the_take_over_words_name_airplane_mode_only_over_usb() {
        let usb = take_over_words("restore", "the phone", false);
        assert!(usb.contains("turns on airplane mode"), "{usb}");
        assert!(
            usb.contains("files saved on it at the same time could be lost"),
            "{usb}"
        );
        let wifi = take_over_words("transfer", "Galaxy S25", true);
        assert!(wifi.contains("takes over Galaxy S25"), "{wifi}");
        assert!(!wifi.contains("airplane"), "{wifi}");
        assert!(wifi.starts_with("During the transfer,"), "{wifi}");
    }

    fn saved(path: &str, name: &str) -> library::Saved {
        library::Saved {
            path: PathBuf::from(path),
            name: name.into(),
            files: true,
            older_files: false,
            apps: false,
            personal: [true; 4],
            age_days: Some(1),
            bytes: None,
            password: false,
            open: false,
            unfinished: false,
        }
    }

    fn older_only(path: &str) -> library::Saved {
        library::Saved {
            files: false,
            older_files: true,
            personal: [false; 4],
            ..saved(path, "Pixel 8")
        }
    }

    #[test]
    fn a_half_protected_backup_says_so_in_the_list_and_offers_to_finish() {
        let mut app = app();
        app.tab = Tab::Restore;
        app.backups = vec![library::Saved {
            password: true,
            unfinished: true,
            ..saved("Pixel 8_abc", "Pixel 8")
        }];

        let window = Window::of(&mut app, NORMAL);

        assert!(window.find("Password, not finished").is_some());
        assert!(window.control("Finish now").is_some_and(|b| !b.off));
    }

    /// Waits for the listing of backups asked for.
    fn wait_for_list(app: &mut App) {
        while app.scanning {
            next_result(app);
        }
    }

    #[test]
    fn another_folder_is_not_called_yours_and_a_link_leads_back() {
        let dir = tempfile::tempdir().unwrap();
        let (mine, other) = (dir.path().join("mine"), dir.path().join("other"));
        fs::create_dir_all(mine.join("Pixel 8_abc/files")).unwrap();
        fs::create_dir_all(other.join("Jo_def/files")).unwrap();
        let mut app = app();
        app.tab = Tab::Restore;
        app.dest = mine.clone();
        app.scan(&mine);
        wait_for_list(&mut app);
        assert!(Window::of(&mut app, NORMAL).sees("Your backups"));

        app.scan_another(&other);
        wait_for_list(&mut app);
        let mut window = Window::of(&mut app, NORMAL);

        assert!(window.sees("Backups in this folder"));
        assert!(!window.sees("Your backups"));

        window.press(&mut app, "Back to my backups");
        wait_for_list(&mut app);
        window.settle(&mut app);

        assert_eq!(app.scanned, mine);
        assert!(window.sees("Your backups") && window.sees("Pixel 8"));
        assert!(window.control("Back to my backups").is_none());
    }

    #[test]
    fn a_restore_with_a_problem_never_reads_restored() {
        let mut app = app();
        app.tab = Tab::Restore;
        app.backups = vec![saved("Pixel 8_abc", "Pixel 8")];
        app.chosen = Some(app.backups[0].path.clone());
        app.back = vec![
            (restore::Part::Files, true),
            (restore::Part::Personal(3), false),
        ];
        app.restore_msg = Some(Ok(("Messages: added 2 of 3.".into(), 1)));

        let window = Window::of(&mut app, vec2(960.0, 1600.0));

        assert!(window.find("Restored").is_none());
        assert!(window.find("Finished").is_some());
        assert!(window.find("Restore finished with problems").is_some());
        assert!(window.find("Not all copied").is_some());
    }

    /// The Restore page with a phone and the backup of one chosen.
    fn ready_to_restore() -> App {
        let mut app = app();
        app.tab = Tab::Restore;
        app.phones = Some(vec![phone("R58M")]);
        app.backups = vec![saved("Pixel 8_abc", "Pixel 8")];
        app.chosen = Some(app.backups[0].path.clone());
        app
    }

    #[test]
    fn a_check_that_finds_no_room_is_said_in_sight_and_in_the_bar() {
        let mut app = ready_to_restore();
        let plan = app.restore_plan().unwrap();
        app.preview = Some((plan, Err("There is not enough room on the phone.".into())));

        for size in [NORMAL, SMALLEST] {
            let window = Window::of(&mut app, size);

            assert!(window.sees("There is not enough room on the phone."));
            let titles = window.words.iter().filter(|w| w.text == "Cannot restore");
            assert_eq!(titles.count(), 2, "the page and the bar");
        }
    }

    #[test]
    fn a_page_scrolled_down_comes_back_up_to_the_result_of_its_job() {
        let mut app = ready_to_restore();
        app.job = Job::Verify;
        app.busy.store(true, Ordering::Relaxed);
        let mut window = Window::of(&mut app, SMALLEST);
        window.scroll(&mut app, 400.0);
        assert!(!window.sees("Put a backup back"));

        let folder = app.chosen.clone().unwrap();
        let found = Msg::Verified(folder, Err("2 files are changed.".into()));
        app.on_event(Event::End(app.job_id, crate::jobs::End::Msg(found)));
        window.settle(&mut app);

        assert!(window.sees("2 files are changed."));
        assert!(window.control("Check restore").is_some());
        assert!(window.sees("The top of the page says why."));
    }

    #[test]
    fn the_result_of_an_older_job_makes_way_for_the_next() {
        let mut app = ready_to_restore();
        let folder = app.chosen.clone().unwrap();
        app.verified = Some((folder.clone(), Ok("All files are as they were.".into())));
        app.export_msg = Some((folder, Ok("Exported contacts.".into())));

        assert!(app.begin(Job::Drill));

        assert!(app.verified.is_none() && app.export_msg.is_none());
    }

    #[test]
    fn the_table_of_a_check_is_in_sight_and_nothing_of_it_is_cut_off() {
        let mut app = ready_to_restore();
        app.fixture_checked();

        for size in [NORMAL, SMALLEST] {
            let window = Window::of(&mut app, size);

            assert!(window.sees("What will happen"));
            assert!(window.sees("6,212 (2.1 GB)"));
            for w in window.words.iter().filter(|w| !w.text.is_empty()) {
                assert!(w.at.right() <= size.x, "{:?} is cut off", w.text);
            }
        }
    }

    #[test]
    fn another_backup_can_be_chosen_as_soon_as_a_restore_ends() {
        let mut app = app();
        app.tab = Tab::Restore;
        app.phones = Some(vec![phone("R58M")]);
        app.backups = vec![saved("Pixel 8_abc", "Pixel 8"), saved("Jo_def", "Jo")];
        app.chosen = Some(app.backups[0].path.clone());
        app.restore_msg = Some(Ok(("Copied 3 files.".into(), 0)));
        let mut window = Window::of(&mut app, vec2(960.0, 1600.0));
        assert!(window.control("Verify").is_some_and(|b| !b.off));

        window.press(&mut app, "Jo");

        assert_eq!(app.chosen, Some(app.backups[1].path.clone()));
        assert!(window.find("Restore finished").is_none());
        assert!(window.sees("Ready to check"));
    }

    #[test]
    fn changing_what_to_restore_after_a_restore_makes_the_page_ready_again() {
        let mut app = app();
        app.tab = Tab::Restore;
        app.phones = Some(vec![phone("R58M")]);
        app.backups = vec![saved("Pixel 8_abc", "Pixel 8")];
        app.chosen = Some(app.backups[0].path.clone());
        app.restore_msg = Some(Err("You stopped the restore.".into()));
        app.back = vec![(restore::Part::Files, true)];
        let mut window = Window::of(&mut app, vec2(960.0, 1600.0));
        assert!(window.control("Back to choosing").is_some());

        window.press(&mut app, "Contacts");

        assert!(!app.restore_personal[0]);
        assert!(app.restore_msg.is_none() && app.back.is_empty());
        assert!(window.control("Check restore").is_some_and(|b| !b.off));
    }

    #[test]
    fn airplane_mode_left_on_is_said_first_in_red_and_in_the_bar() {
        let mut app = ready_to_restore();
        app.restore_msg = Some(Ok((
            "Copied 3 files back to the phone.\nAirplane mode is still on: the phone did not answer.".into(),
            0,
        )));

        for size in [NORMAL, SMALLEST] {
            let window = Window::of(&mut app, size);
            let t = tokens(app.ctx.global_style().visuals.dark_mode);

            assert!(window.sees("Finished, but read this"));
            assert!(window.sees("Airplane mode is still on"));
            let airplane = window.find("Airplane mode is still on").unwrap();
            let copied = window.find("Copied 3 files").unwrap();
            assert_eq!(airplane.color, t.error);
            assert!(airplane.at.top() < copied.at.top());
        }
    }

    #[test]
    fn the_versions_list_plain_days_and_leaves_out_backups_that_changed_nothing() {
        let run = |name: &str, how: &str, new: usize| library::Run {
            name: name.into(),
            how: how.into(),
            added: vec![(disk::BackupRel::fixed("files/a.jpg"), 0); new],
            finished: true,
            ..Default::default()
        };
        let mut app = ready_to_restore();
        let root = app.chosen.clone().unwrap();
        let runs = vec![
            run("2026-10-14_082233", "MTP", 3),
            run("2026-10-15_090000", "USB or Wi-Fi", 0),
            run("2026-11-10_143205", "USB or Wi-Fi", 0),
        ];
        app.show_ask(Ask::History(root, runs, None));

        let window = Window::of(&mut app, NORMAL);

        assert!(window.sees("14 Oct 2026, 08:22, File transfer"));
        assert!(window.sees("10 Nov 2026, 14:32, USB or Wi-Fi (latest)"));
        assert!(window.find("15 Oct 2026").is_none());
        assert!(window.sees("1 backup that changed nothing is not listed."));
    }

    #[test]
    fn every_button_of_a_backup_shows_its_whole_name() {
        let mut app = ready_to_restore();
        for size in [vec2(NORMAL.x, 1600.0), vec2(SMALLEST.x, 2400.0)] {
            let window = Window::of(&mut app, size);

            for name in ["Rename", "Combine", "Password", "Delete"] {
                let words = window.words.iter().find(|w| w.text == name);
                assert!(words.is_some_and(|w| !w.cut), "{name}");
            }
        }
    }

    #[test]
    fn before_a_backup_is_chosen_no_box_says_what_is_in_it() {
        let mut app = ready_to_restore();
        app.chosen = None;

        let window = Window::of(&mut app, vec2(960.0, 1600.0));

        assert!(window.find("Not in backup").is_none());
        assert!(window.find("Choose a backup").is_some());
    }

    #[test]
    fn the_list_tells_a_locked_backup_from_an_open_one_and_lock_now_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Pixel 8_abc");
        fs::create_dir_all(root.join("files")).unwrap();
        password::set_password(&root, "password", password::Scope::Data).unwrap();
        password::protect(&root, &|_| {}).unwrap();
        let mut app = app();
        app.tab = Tab::Restore;
        app.backups = library::saved_backups(dir.path());
        app.chosen = Some(root.clone());
        let mut window = Window::of(&mut app, NORMAL);
        assert!(window.find("· Unlocked").is_some());

        app.password_step(root, PwStep::Lock);
        window.settle(&mut app);

        assert!(window.find("· Locked").is_some());
        assert!(window.find("· Unlocked").is_none());
        assert!(window.sees("Backup locked"));
    }

    #[test]
    fn beside_protect_stands_what_is_still_missing() {
        let typed = |s: &str| zeroize::Zeroizing::new(s.to_string());
        for (pw, again, sure, missing) in [
            ("", "", false, "Type a password first."),
            ("short", "", false, "Use at least 8 characters."),
            ("long enough", "", false, "Type it again."),
            (
                "long enough",
                "another one",
                true,
                "The two passwords are not the same.",
            ),
            ("long enough", "long enough", false, "Tick the box first."),
        ] {
            let mut app = ready_to_restore();
            let step = PwStep::New {
                pw: typed(pw),
                again: typed(again),
                all: false,
                sure,
                err: None,
            };
            let root = app.chosen.clone().unwrap();
            app.show_ask(Ask::Password(root, step));

            for size in [NORMAL, SMALLEST] {
                let window = Window::of(&mut app, size);

                assert!(window.sees(missing), "{missing}");
                assert!(window.control("Protect").is_some_and(|b| b.off));
            }
        }
    }

    #[test]
    fn finish_now_asks_for_the_password_then_finishes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Pixel 8_abc");
        fs::create_dir_all(root.join("files")).unwrap();
        fs::write(root.join("files/a.txt"), "a").unwrap();
        password::set_password(&root, "password", password::Scope::All).unwrap();
        assert!(library::saved_backups(dir.path())[0].unfinished);
        password::forget(&root);
        let mut app = app();

        app.finish_protecting(root.clone());
        let Some(ask @ Ask::Unlock(..)) = app.ask.take() else {
            panic!("the password is asked for");
        };
        let Ask::Unlock(path, _, err, rerun, recovery, can) = ask else {
            return;
        };
        app.check_password(Ask::Unlock(
            path,
            String::from("password").into(),
            err,
            rerun,
            recovery,
            can,
        ));
        while app.ask_busy || app.running() {
            next_result(&mut app);
        }

        assert!(matches!(&app.tidy_msg, Some(Ok(_))), "{:?}", app.tidy_msg);
        assert!(!library::saved_backups(dir.path())[0].unfinished);
        assert!(!root.join("files/a.txt").exists(), "sealed now");
        password::forget(&root);
    }

    fn restore_rows_nodes(app: &mut App) -> Vec<(String, bool)> {
        let ctx = app.ctx.clone();
        ctx.enable_accesskit();
        let t = tokens(false);
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                vec2(900.0, 700.0),
            )),
            ..Default::default()
        };
        let mut nodes = Vec::new();
        for _ in 0..3 {
            let mut out = ctx.run_ui(input.clone(), |ui| app.restore_rows(ui, &t, 0.0));
            out.textures_delta.clear();
            if let Some(update) = out.platform_output.accesskit_update {
                nodes = update
                    .nodes
                    .into_iter()
                    .filter_map(|(_, n)| Some((n.label()?.to_string(), n.is_disabled())))
                    .collect();
            }
        }
        nodes
    }

    #[test]
    fn files_only_in_older_versions_are_off_with_latest_and_on_with_an_older_version() {
        let mut app = app();
        let path = PathBuf::from("Pixel 8_abc");
        app.backups = vec![older_only("Pixel 8_abc")];
        app.chosen = Some(path.clone());
        app.phones = Some(vec![phone("one")]);
        app.restore_files = true;

        assert!(app.restore_plan().is_none());
        let nodes = restore_rows_nodes(&mut app);
        let choose = nodes
            .iter()
            .find(|(label, _)| label == "Choose files…")
            .expect("the Choose files button is drawn");
        assert!(choose.1, "Choose files is off with the latest chosen");
        assert_eq!(
            files_why(false, false, true),
            "This backup's files are in its older versions. Open Version to see them."
        );
        assert_eq!(
            files_why(false, false, false),
            "This backup has no files to choose from."
        );

        app.version = Some((path, "r1".into()));
        let plan = app
            .restore_plan()
            .expect("the older version holds files to restore");
        assert!(plan.2, "the plan restores files from the older version");
        let nodes = restore_rows_nodes(&mut app);
        let choose = nodes
            .iter()
            .find(|(label, _)| label == "Choose files…")
            .expect("the Choose files button is drawn");
        assert!(!choose.1, "Choose files is on with an older version chosen");
    }

    #[test]
    fn a_backup_with_latest_and_older_files_keeps_files_on_for_both() {
        let mut app = app();
        let path = PathBuf::from("Pixel 8_abc");
        let mut both = saved("Pixel 8_abc", "Pixel 8");
        both.personal = [false; 4];
        app.backups = vec![both];
        app.chosen = Some(path.clone());
        app.phones = Some(vec![phone("one")]);
        app.restore_files = true;

        let latest = app.restore_plan().expect("the latest holds files");
        assert!(latest.2);
        assert_eq!(holds_words(&app.backups[0]), "Photos and files");
        let nodes = restore_rows_nodes(&mut app);
        let choose = nodes
            .iter()
            .find(|(label, _)| label == "Choose files…")
            .expect("the Choose files button is drawn");
        assert!(!choose.1);

        app.version = Some((path, "r1".into()));
        let older = app.restore_plan().expect("the older version holds files");
        assert!(older.2);
    }

    #[test]
    fn the_backup_line_says_when_files_are_only_in_older_versions() {
        let mut b = older_only("Pixel 8_abc");
        let files_only = holds_words(&b);
        b.apps = true;
        let with_apps = holds_words(&b);

        assert_eq!(files_only, "Photos and files in older versions");
        assert_eq!(with_apps, "Photos and files in older versions, and apps");
    }

    #[test]
    fn a_finished_restore_does_not_claim_its_report_was_saved_when_it_was_not() {
        let notes = [restore_done_note(0, false), restore_done_note(3, false)];

        assert_eq!(
            notes,
            ["No errors.", "The top of the page says what failed."]
        );
    }

    #[test]
    fn restore_waits_while_two_phones_are_connected() {
        let mut app = app();
        app.backups = vec![saved("Pixel 8_abc", "Pixel 8")];
        app.chosen = Some(PathBuf::from("Pixel 8_abc"));
        app.phones = Some(vec![phone("one")]);
        assert!(app.restore_plan().is_some());
        app.phones = Some(vec![phone("one"), phone("two")]);
        assert!(app.restore_plan().is_none());
    }

    #[test]
    fn twin_backups_are_told_apart_by_the_end_of_their_id() {
        let all = [
            saved("Pixel 8_éé1234", "Pixel 8"),
            saved("Pixel 8_üü5678", "Pixel 8"),
            saved("Galaxy_ab", "Galaxy"),
        ];
        assert_eq!(App::label(&all, &all[0]), "Pixel 8 (ID 1234)");
        assert_eq!(App::label(&all, &all[1]), "Pixel 8 (ID 5678)");
        assert_eq!(App::label(&all, &all[2]), "Galaxy");
        // An ID shorter than four letters, in letters of more than one byte, is shown whole.
        let short = [saved("Moto_ñé", "Moto"), saved("Moto_üö", "Moto")];
        assert_eq!(App::label(&short, &short[0]), "Moto (ID ñé)");
    }

    #[test]
    fn a_backup_with_one_version_has_no_older_ones_to_delete() {
        let run = |finished, replaced: usize| library::Run {
            finished,
            replaced: vec![
                library::Replaced {
                    path: disk::BackupRel::fixed("DCIM/a.jpg"),
                    size: 1,
                    sum: None,
                };
                replaced
            ],
            ..Default::default()
        };
        assert_eq!(listed(vec![run(true, 0)]).len().saturating_sub(1), 0);
        // A run stopped part way that replaced nothing is not a version.
        assert_eq!(listed(vec![run(true, 0), run(false, 0)]).len(), 1);
        assert_eq!(listed(vec![run(true, 0), run(false, 2)]).len(), 2);
    }

    #[test]
    fn a_backup_not_in_the_list_goes_by_its_folder_name() {
        let (name, bytes) = backup_label(&[], Path::new("D:/Backups/Pixel_8_ab12"));

        assert_eq!(name, "Pixel_8");
        assert_eq!(bytes, None);
    }

    #[test]
    fn rename_starts_from_the_name_on_the_page_and_keeps_it_when_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Pixel 8_PIXEL8PRO0001");
        fs::create_dir_all(root.join("files")).unwrap();
        let mut app = ready_to_restore();
        app.fixture = Fixture::Real;
        app.backups = vec![saved(root.to_str().unwrap(), "Pixel 8")];
        app.chosen = Some(root.clone());
        let name = shown_name(&app.backups, &root);
        app.show_ask(Ask::Rename(root.clone(), name, None));
        let mut window = Window::of(&mut app, NORMAL);

        assert!(!window.sees("PIXEL8PRO0001"));
        window.press(&mut app, "Rename");

        assert!(app.ask.is_none());
        assert!(!app.renaming, "nothing to rename");
    }

    #[test]
    fn every_box_to_type_in_has_a_name() {
        let root = ready_to_restore().chosen.unwrap();
        let empty = zeroize::Zeroizing::<String>::default;
        for (ask, names) in [
            (
                Ask::Rename(root.clone(), "Mum".into(), None),
                vec!["New name"],
            ),
            (Ask::unlock(root.clone(), None), vec!["Password"]),
            (
                Ask::Password(root.clone(), PwStep::new()),
                vec!["Password", "Type it again"],
            ),
            (
                Ask::Archive(root.clone(), empty(), empty(), None, false),
                vec!["Password", "Type it again"],
            ),
            (
                Ask::OpenArchive(root.clone(), empty(), None),
                vec!["Password"],
            ),
        ] {
            let mut app = ready_to_restore();
            app.show_ask(ask);
            let window = Window::of(&mut app, NORMAL);

            let boxes = window.boxes();
            assert_eq!(boxes, names);
        }
    }

    #[test]
    fn a_short_window_shows_the_backups_first() {
        let mut app = ready_to_restore();

        let mut window = Window::of(&mut app, SMALLEST);
        assert!(window.sees("Your backups"));
        assert!(!window.sees("Apps"));

        // Scrolled, the page moves by as much and nothing on it grows.
        let apart = |w: &Window| {
            w.find("Apps").unwrap().at.top() - w.find("Your backups").unwrap().at.top()
        };
        let before = apart(&window);
        window.scroll(&mut app, 60.0);
        assert!((apart(&window) - before).abs() < 1.0);
    }

    #[test]
    fn a_long_hint_fits_in_the_smallest_window() {
        let mut app = ready_to_restore();
        let mut window = Window::of(&mut app, SMALLEST);

        window.rest_on(&mut app, "Export");

        let hint = window
            .find("Saves contacts, calls")
            .expect("the hint shows");
        assert!(window.whole(hint.at), "{:?}", hint.at);
    }

    #[test]
    fn with_the_phone_unplugged_its_note_has_the_line_to_itself() {
        let mut app = ready_to_restore();
        app.job = Job::Restore;
        app.restore_msg = Some(Err("You stopped the restore.".into()));
        app.phones = Some(Vec::new());

        let window = Window::in_own_fonts(&mut app, NORMAL);

        let note = window.find("Plug it in with USB debugging on").unwrap();
        assert!(!note.cut);
        assert!(window.find("Phone unplugged").is_none());
    }

    #[test]
    fn a_restore_that_asks_for_the_password_waits_and_did_not_stop() {
        let mut app = ready_to_restore();
        app.job = Job::Restore;
        app.restore_msg = Some(Err("The backup is locked.".into()));
        let root = app.chosen.clone().unwrap();
        app.show_ask(Ask::unlock(root, Some(Rerun::Job(Job::Restore))));
        let window = Window::of(&mut app, NORMAL);

        assert!(window.sees(WAITS_FOR_PASSWORD));
        assert!(!window.sees("Restore stopped"));

        app.ask = None;
        let window = Window::of(&mut app, NORMAL);
        assert!(window.sees("Restore stopped"));
    }

    #[test]
    fn narrowing_or_a_new_recovery_key_asks_first() {
        let (narrow, _) = scope_choice(true);
        assert!(matches!(narrow, PwStep::Narrow) && asks_first(&narrow));
        assert!(asks_first(&PwStep::Rekey));
        assert!(asks_first(&PwStep::Remove));
        // Widening and a first recovery key lose nothing, so they run at once.
        let (widen, _) = scope_choice(false);
        assert!(!asks_first(&widen));
        assert!(!asks_first(&PwStep::NewRecovery));
    }

    #[test]
    fn making_a_recovery_key_holds_the_password_buttons() {
        let mut app = app();
        let dir = tempfile::tempdir().unwrap();

        app.password_step(dir.path().to_path_buf(), PwStep::Rekey);

        assert!(app.ask_busy);
        // The dialog stays on screen while the key is made.
        assert!(matches!(
            app.ask,
            Some(Ask::Password(_, PwStep::Menu { .. }))
        ));
    }

    #[test]
    fn a_scope_change_holds_the_dialog_and_says_so_when_a_job_took_its_turn() {
        let mut app = app();
        let dir = tempfile::tempdir().unwrap();
        password::set_password(dir.path(), "pw", password::Scope::Data).unwrap();

        app.password_step(
            dir.path().to_path_buf(),
            PwStep::Scope(password::Scope::All),
        );
        assert!(app.ask_busy);
        assert!(matches!(
            app.ask,
            Some(Ask::Password(_, PwStep::Menu { .. }))
        ));
        // A job started before the new scope was saved: the files are not changed now.
        app.busy.store(true, Ordering::Relaxed);
        next_result(&mut app);

        assert!(!app.ask_busy && app.ask.is_none());
        assert_eq!(app.tidy_msg, Some(Err(PROTECT_WAITS.into())));
        // Asked again while the job runs, nothing is changed and the user is told.
        app.tidy_msg = None;
        app.password_step(dir.path().to_path_buf(), PwStep::Finish);
        assert!(!app.ask_busy);
        assert_eq!(app.tidy_msg, Some(Err(PROTECT_WAITS.into())));
        app.password_step(
            dir.path().to_path_buf(),
            PwStep::Scope(password::Scope::Data),
        );
        assert!(!app.ask_busy);
        assert_eq!(app.tidy_msg, Some(Err(SCOPE_WAITS.into())));
        let lock = password::lock_of(dir.path()).unwrap().unwrap();
        assert_eq!(lock.scope, password::Scope::All);
        password::forget(dir.path());
    }

    #[test]
    fn while_a_recovery_key_is_made_no_menu_button_can_be_pressed() {
        let t = tokens(false);
        // The buttons of the menu as a screen reader is told of them: label, and whether on.
        let buttons = |busy: bool| {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            let mut step = PwStep::Menu {
                all: false,
                pending: Some(password::Pending::Protect),
                recovery: true,
                finish: None,
            };
            let mut nodes = Vec::new();
            for _ in 0..3 {
                let mut out = ctx.run_ui(Default::default(), |ui| {
                    password_dialog(ui.ctx(), &t, "Pixel", &mut step, busy);
                });
                out.textures_delta.clear();
                if let Some(update) = out.platform_output.accesskit_update {
                    nodes = update.nodes;
                }
            }
            nodes
                .into_iter()
                .filter(|(_, n)| n.role() == egui::accesskit::Role::Button)
                .map(|(_, n)| (n.label().unwrap_or_default().to_string(), !n.is_disabled()))
                .collect::<Vec<_>>()
        };

        let idle = buttons(false);
        let busy = buttons(true);

        let on = |list: &[(String, bool)], name: &str| {
            list.iter().any(|(label, on)| label == name && *on)
        };
        let menu = [
            "Change password…",
            "Finish now",
            "Protect everything",
            "New recovery key…",
            "Lock now",
            "Remove password…",
        ];
        for name in menu {
            // A change stopped part way is finished before the scope can change.
            assert!(
                on(&idle, name) || name == "Protect everything",
                "{name}: {idle:?}"
            );
            assert!(!on(&busy, name), "{name}: {busy:?}");
        }
        assert!(busy.iter().any(|(label, _)| label == "Protect everything"));
    }

    #[test]
    fn the_recovery_key_closes_only_on_done_once_it_is_kept() {
        assert!(recovery_closes(true, true));
        assert!(!recovery_closes(false, true));
        assert!(!recovery_closes(true, false));
    }

    #[test]
    fn exporting_a_locked_backup_asks_for_its_password_whatever_it_protects() {
        let dir = tempfile::tempdir().unwrap();
        // A backup whose password protects personal data only, not yet unlocked.
        let lock = serde_json::json!({
            "version": 1,
            "id": format!("export-test-{}", dir.path().display()),
            "kdf": "argon2id",
            "m": 8,
            "t": 1,
            "p": 1,
            "salt": "00112233445566778899aabbccddeeff",
            "key": "00112233445566778899aabbccddeeff",
            "scope": "data",
        });
        fs::write(dir.path().join(password::LOCK), lock.to_string()).unwrap();
        let mut app = app();
        app.export(dir.path().to_path_buf());
        assert!(matches!(
            app.ask,
            Some(Ask::Unlock(_, _, _, None, false, false))
        ));
        assert!(!app.running());
    }
}
