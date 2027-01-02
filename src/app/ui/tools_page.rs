use crate::*;
use egui::pos2;

struct Tool {
    /// What the tool's jobs and results are filed under.
    id: &'static str,
    /// On its box, above its page and on the button that starts it.
    name: &'static str,
    note: &'static str,
    glyph: &'static str,
    safe: &'static str,
    input: (&'static str, &'static str),
    output: (&'static str, &'static str),
}

const ICON_PHONE: &str = "\u{E8EA}";

/// How many tools there are; the test data can open any of them.
#[cfg(any(debug_assertions, test))]
pub(crate) const TOOL_COUNT: usize = TOOLS.len();

const TOOLS: [Tool; 7] = [
    Tool {
        id: "read",
        name: "Read backup",
        note: "See its messages, contacts, call history and calendar here, without a phone.",
        glyph: "\u{E736}",
        safe: "",
        input: ("\u{E8B7}", "Your backup"),
        output: ("\u{E736}", "On this screen"),
    },
    Tool {
        id: "dupes",
        name: "Find copies",
        note: "Finds photos and files saved more than once in a backup, such as pictures shared in several chats.",
        glyph: "\u{E8C8}",
        safe: "Nothing is deleted until you confirm.",
        input: ("\u{E8C8}", "Files in your backup"),
        output: ("\u{E9D5}", "A list of the copies"),
    },
    Tool {
        id: "heic",
        name: "HEIC to JPG",
        note: phone_backup::by_system!(
            "Makes a JPG copy of each photo, with its date and location, for Windows apps that cannot open HEIC.",
            "Makes a JPG copy of each photo, with its date and location, for apps that cannot open HEIC."
        ),
        glyph: "\u{E8B9}",
        safe: "Your HEIC photos stay as they are.",
        input: ("\u{E8B9}", "HEIC photos"),
        output: ("\u{EB9F}", "JPG copies"),
    },
    Tool {
        id: "contacts",
        name: "Fix contacts",
        note: "Merges contacts with the same name that share a number or email into a new file.",
        glyph: "\u{E77B}",
        safe: "contacts.vcf stays as it is.",
        input: ("\u{E77B}", "contacts.vcf"),
        output: ("\u{E716}", "One card per person"),
    },
    Tool {
        id: "phone",
        name: "Free up space",
        note: "Deletes files from the phone that are safe in a backup: only those whose backup copy has exactly the same contents.",
        glyph: ICON_PHONE,
        safe: "This changes the phone. Nothing goes until you confirm.",
        input: (ICON_PHONE, "Files on the phone"),
        output: ("\u{E74D}", "Space back"),
    },
    Tool {
        id: "zip",
        name: "Save as .zip",
        note: "Puts the whole backup in one .zip file, to move it to another drive or give it to someone. Open such a file here to make it a backup again.",
        glyph: "\u{E7B8}",
        safe: "The backup itself is not changed.",
        input: ("\u{E8B7}", "Your backup"),
        output: ("\u{E7B8}", "One .zip file"),
    },
    Tool {
        id: "scrcpy",
        name: "See screen",
        note: concat!(
            "Shows and controls the phone from ",
            phone_backup::this_pc!(),
            ", using scrcpy, a free app by Genymobile."
        ),
        glyph: "\u{E7F4}",
        safe: "",
        input: (ICON_PHONE, "The phone's screen"),
        output: ("\u{E7F4}", "A window here"),
    },
];

/// Tools are separate small jobs, not a copy, so no cable: picture buttons across the top, then
/// what goes in and what comes out.
impl App {
    /// Deleting or restoring must never pick one of several phones by guesswork.
    pub(crate) fn many_phones(&self) -> bool {
        self.phones
            .iter()
            .flatten()
            .filter(|p| matches!(p, Phone::Adb { .. }))
            .count()
            > 1
    }

    /// The phones in with USB debugging on: each one's serial and its name, told apart by the
    /// serial where two go by the same one.
    pub(crate) fn adb_phones(&self) -> Vec<(String, String)> {
        let adb: Vec<(&String, &String)> = self
            .phones
            .iter()
            .flatten()
            .filter_map(|p| match p {
                Phone::Adb { serial, model, .. } => Some((serial, model)),
                _ => None,
            })
            .collect();
        adb.iter()
            .map(|(serial, model)| {
                let twin = adb.iter().filter(|p| p.1 == *model).count() > 1;
                let name = match twin {
                    true => format!("{model} ({serial})"),
                    false => (*model).clone(),
                };
                ((*serial).clone(), name)
            })
            .collect()
    }

    /// Runs a tool on a worker thread and keeps the computer awake until it ends; `which` is
    /// the panel that shows its progress and result. Nothing runs while another job does, or on
    /// test data, where it would act on made-up folders.
    pub(crate) fn run_tool(
        &mut self,
        which: &'static str,
        work: impl FnOnce(&dyn Fn(String)) -> tools::Done + Send + 'static,
    ) {
        if self.running() || self.fixture != Fixture::Real {
            return;
        }
        self.tool_cancel = job::Cancel::new();
        self.end_sizes_reading();
        self.end_adb_folders_reading();
        self.tool_busy = Some(which);
        // Looking for phones asks adb too, which must wait while a tool works on the phone.
        self.sync_lookout();
        self.tool_status = "Working…".into();
        self.tool_msg = None;
        let (tx, ctx) = (self.tool_tx.clone(), self.ctx.clone());
        let cancel = self.tool_cancel.clone();
        thread::spawn(move || {
            let _tool = cancel.enter();
            job::keep_awake(true);
            let say = |s: String| {
                let _ = tx.send(tools::Done::Status(s));
                ctx.request_repaint();
            };
            let done = crate::jobs::caught(|| work(&say))
                .unwrap_or_else(|e| tools::Done::Text(Err(e.into())));
            job::keep_awake(false);
            let _ = tx.send(done);
            ctx.request_repaint();
        });
    }

    /// Undoes the contacts merge of the backup `folder`, as a Tools job: deleting its files may
    /// wait on a slow drive.
    pub(crate) fn unmerge(&mut self, folder: PathBuf) {
        self.run_tool("contacts", move |_| {
            tools::Done::Text(tools::unmerge_contacts(&folder).map_err(Into::into))
        });
    }

    /// Lists the groups found; every copy but the first of each group starts ticked.
    pub(crate) fn show_dupes(&mut self, groups: tools::Groups, unread: Option<String>) {
        self.ticked = groups
            .iter()
            .flat_map(|g| g.iter().skip(1).map(|(p, _)| p.clone()))
            .collect();
        self.ticked_sum = dupes_ticked(&groups, &self.ticked);
        let rows = groups
            .iter()
            .enumerate()
            .flat_map(|(i, g)| {
                std::iter::once((i, None)).chain((0..g.len()).map(move |f| (i, Some(f))))
            })
            .collect();
        self.dupes = Some((groups, rows, unread));
    }

    /// What this tool's last job said, while it stands for the chosen backup.
    fn tool_result(&self, id: &str) -> Option<&Result<String, String>> {
        self.tool_msg
            .as_ref()
            .filter(|(w, _)| *w == id)
            .map(|(_, r)| r)
    }

    pub(crate) fn tools_page(&mut self, ui: &mut egui::Ui, t: &Tokens) {
        let width = ui.available_width();
        let locked = self.running();
        // One row when it fits, else rows of four and three; very narrow windows get three.
        let cols: f32 = match width {
            w if w >= 760.0 => TOOLS.len() as f32,
            w if w >= 440.0 => 4.0,
            _ => 3.0,
        };
        let each = (width - 8.0 * (cols - 1.0)) / cols - 0.5;
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
            for (i, k) in TOOLS.iter().enumerate() {
                if tool_tile(ui, t, k, self.tool == i, each, locked) {
                    self.tool = i;
                }
            }
        });
        ui.add_space(16.0);
        let top = ui.cursor().min;
        let height = (self.room_below(ui, top.y) - 14.0).max(240.0);
        let area = Rect::from_min_size(top, vec2(width, height));
        ui.allocate_rect(area, egui::Sense::hover());
        let (stage, detail) = if width >= 640.0 {
            let w = (width * 0.42).clamp(300.0, 640.0);
            (
                Rect::from_min_size(area.min, vec2(w, height.min(w * 0.72))),
                Rect::from_min_max(pos2(area.left() + w + 36.0, area.top()), area.max),
            )
        } else {
            // In a short window the words and the button matter more than the picture.
            let h = if height < 320.0 { 0.0 } else { 150.0 };
            (
                Rect::from_min_size(area.min, vec2(width, (h - 14.0f32).max(0.0))),
                Rect::from_min_max(pos2(area.left(), area.top() + h), area.max),
            )
        };
        if stage.height() > 0.0 {
            self.tool_stage(ui, t, stage);
        }
        ui.scope_builder(egui::UiBuilder::new().max_rect(detail), |ui| {
            own_scroll(ui, "tool-detail", detail.height(), |ui| {
                self.tool_detail(ui, t)
            });
        });
    }

    /// What goes in and what comes out, in pictures, with work moving between them while it runs.
    fn tool_stage(&self, ui: &egui::Ui, t: &Tokens, r: Rect) {
        let k = &TOOLS[self.tool];
        let ctx = ui.ctx();
        // Fades in when you pick another tool, so the change shows.
        let secs = if self.motion { 0.25 } else { 0.0 };
        let shown = ctx.animate_value_with_time(egui::Id::unique("stage"), self.tool as f32, secs);
        let a = 1.0 - (shown - self.tool as f32).abs().min(1.0);
        let p = ui.painter();
        p.rect(
            r,
            RADIUS,
            t.surface,
            Stroke::new(1.0, t.line),
            StrokeKind::Inside,
        );
        let size = (r.height() * 0.3).clamp(28.0, 60.0);
        let y = r.center().y - 12.0;
        let (lx, rx) = (r.left() + r.width() * 0.24, r.right() - r.width() * 0.24);
        let done = matches!(self.tool_result(k.id), Some(Ok(_)))
            || (k.id == "dupes" && self.dupes.as_ref().is_some_and(|d| !d.0.is_empty()));
        let seal = ctx.animate_bool_with_easing(
            egui::Id::unique("stage-seal"),
            done,
            egui::emath::easing::cubic_out,
        );
        icon(ui, pos2(lx, y), k.input.0, size, t.ink.gamma_multiply(a));
        let out = mix(t.muted, t.accent, seal).gamma_multiply(a);
        icon(ui, pos2(rx, y), k.output.0, size, out);
        let label_w = r.width() * 0.44;
        for (x, word) in [(lx, k.input.1), (rx, k.output.1)] {
            put(
                ui,
                pos2(x, y + size * 0.5 + 12.0),
                Align2::CENTER_TOP,
                txt(word, 12.0, 400.0, t.ink.gamma_multiply(a)),
                label_w,
            );
        }
        let (x0, x1) = (lx + size * 0.62, rx - size * 0.62);
        p.hline(x0..=x1, y, Stroke::new(2.0, t.line));
        if self.tool_busy == Some(k.id) && self.motion && x1 > x0 {
            let time = ctx.input(|i| i.time) as f32;
            let gap = (x1 - x0) / 3.0;
            for n in 0..3 {
                let x = (time * 70.0 + n as f32 * gap).rem_euclid(x1 - x0);
                p.rect_filled(
                    Rect::from_center_size(pos2(x0 + x, y), vec2(8.0, 10.0)),
                    2,
                    t.accent,
                );
            }
            // About 60 frames a second, however fast the screen: a search can run for minutes.
            ctx.request_repaint_after(Duration::from_millis(16));
        } else {
            icon(ui, pos2((x0 + x1) / 2.0, y), "\u{E76C}", 14.0, out);
        }
        badge(ui, t, pos2(rx + size * 0.45, y + size * 0.4), seal);
    }

    fn tool_detail(&mut self, ui: &mut egui::Ui, t: &Tokens) {
        let k = &TOOLS[self.tool];
        let wrapped = |ui: &mut egui::Ui, text: RichText| {
            ui.add(egui::Label::new(text).wrap());
        };
        let running = self.running();
        let full = ui.available_width().min(680.0);
        ui.set_max_width(full);
        wrapped(ui, txt(k.name, 18.0, 600.0, t.ink));
        ui.add_space(4.0);
        wrapped(ui, txt(k.note, 13.0, 400.0, t.ink));
        if !k.safe.is_empty() {
            ui.add_space(8.0);
            ui.horizontal_top(|ui| {
                let (r, _) = ui.allocate_exact_size(vec2(22.0, 20.0), egui::Sense::hover());
                icon(
                    ui,
                    r.left_center() + vec2(8.0, 0.0),
                    "\u{EA18}",
                    15.0,
                    t.accent,
                );
                ui.scope(|ui| wrapped(ui, txt(k.safe, 12.0, 400.0, t.muted)));
            });
        }
        ui.add_space(14.0);

        let serial = self.adb_phone().map(|p| p.0.to_string());
        // The phone to see: the only one in, or the one chosen of several.
        let screen = match self.adb_phones().as_slice() {
            [(only, _)] => Some(only.clone()),
            several => several
                .iter()
                .find(|p| Some(&p.0) == self.screen_phone.as_ref())
                .map(|p| p.0.clone()),
        };
        let (row, _) = ui.allocate_exact_size(vec2(full, HIT), egui::Sense::hover());
        let y = row.center().y;
        let word = if k.id == "scrcpy" { "Phone" } else { "Backup" };
        put(
            ui,
            pos2(row.left(), y),
            Align2::LEFT_CENTER,
            txt(word, 12.0, 400.0, t.muted),
            64.0,
        );
        let at = pos2(row.left() + 64.0, y - 10.0);
        if k.id == "scrcpy" {
            let phones = self.adb_phones();
            // One of several is never picked by guesswork.
            let name = match &screen {
                Some(serial) => phones.iter().find(|p| &p.0 == serial).map(|p| p.1.clone()),
                None if phones.is_empty() => Some("No phone yet".to_string()),
                None => None,
            };
            let name = name.unwrap_or_else(|| "Choose a phone".to_string());
            let names: Vec<String> = phones.iter().map(|p| p.1.clone()).collect();
            let size = (14.0, full - 64.0);
            if let Some(n) = chooser(
                ui,
                t,
                at,
                &name,
                size,
                phones.len() > 1,
                "screen-phone",
                &names,
            ) {
                self.screen_phone = Some(phones[n].0.clone());
            }
        } else {
            let options: Vec<String> = self
                .backups
                .iter()
                .map(|b| {
                    format!(
                        "{}, {}",
                        Self::label(&self.backups, b),
                        days_ago(b.age_days)
                    )
                })
                .collect();
            let name = self
                .backups
                .iter()
                .position(|b| Some(&b.path) == self.chosen.as_ref())
                .map_or("Choose a backup".to_string(), |i| options[i].clone());
            // A narrow page gives the name the whole row, with Find another under it.
            let beside = full >= 480.0;
            let name_w = full - 64.0 - if beside { 132.0 } else { 0.0 };
            let room = (name_w, !running && !options.is_empty());
            if let Some(n) = chooser(
                ui,
                t,
                at,
                &name,
                (14.0, room.0),
                room.1,
                "tool-backup",
                &options,
            ) {
                self.choose(Some(self.backups[n].path.clone()));
            }
            let end = Rect::from_min_max(pos2(row.right() - 124.0, row.top()), row.max);
            let find = if beside {
                ui.scope_builder(
                    egui::UiBuilder::new()
                        .max_rect(end)
                        .layout(Layout::right_to_left(Align::Center)),
                    |ui| {
                        quiet(ui, t, "Find another…", !running).on_disabled_hover_text(WAIT_FOR_JOB)
                    },
                )
                .inner
            } else {
                quiet(ui, t, "Find another…", !running).on_disabled_hover_text(WAIT_FOR_JOB)
            };
            if find.clicked() {
                self.find_another();
            }
            if self.backups.is_empty() && !self.scanning && self.scan_err.is_none() {
                wrapped(
                    ui,
                    txt(
                        &format!("No backups in {} yet.", self.scanned.display()),
                        12.0,
                        400.0,
                        t.muted,
                    ),
                );
            }
            if let Some(e) = &self.scan_err {
                wrapped(ui, txt(e, 12.0, 400.0, t.error));
            }
        }
        ui.add_space(10.0);

        let folder = self
            .chosen
            .clone()
            .filter(|c| self.backups.iter().any(|b| &b.path == c));
        let can = folder.is_some() && !running;
        let many = self.many_phones();
        let hint = |ui: &mut egui::Ui, title: &str, note: &str| {
            if !title.is_empty() {
                wrapped(ui, txt(title, 13.0, 600.0, t.ink));
            }
            if !note.is_empty() {
                wrapped(ui, txt(note, 12.0, 400.0, t.muted));
            }
        };
        let chosen = self
            .free_pick
            .as_ref()
            .filter(|(f, _)| Some(f) == folder.as_ref())
            .map(|(_, c)| c.clone())
            .unwrap_or_default();
        if self.tool_busy == Some(k.id) {
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(16.0));
                ui.add(egui::Label::new(txt(&self.tool_status, 13.0, 600.0, t.ink)).wrap());
            });
        } else if let Some(r) = self.tool_result(k.id) {
            match r {
                Ok(m) => {
                    let (head, rest) = news(m);
                    for words in [
                        txt(head, 18.0, 600.0, t.accent),
                        txt(rest, 13.0, 400.0, t.ink),
                    ] {
                        read_out(&ui.add(egui::Label::new(words).wrap()));
                    }
                }
                Err(e) => {
                    let words = txt(e, 13.0, 400.0, t.error);
                    read_out(&ui.add(egui::Label::new(words).wrap()));
                }
            }
        } else {
            match k.id {
                "scrcpy" if self.scrcpy.is_none() => hint(
                    ui,
                    "scrcpy is not on this computer",
                    phone_backup::by_system!(
                        "Unzip it next to this app to use it from here.",
                        "Install the scrcpy package from your system's software store to use it from here."
                    ),
                ),
                "scrcpy" if serial.is_none() => {
                    hint(ui, "Connect the phone with USB debugging on", "")
                }
                "scrcpy" if screen.is_none() => hint(ui, "Choose which phone to see", ""),
                "scrcpy" => hint(ui, "Opens in its own window", ""),
                _ if folder.is_none() => hint(ui, "Choose a backup first", ""),
                "phone" if chosen.is_empty() && serial.is_none() => hint(
                    ui,
                    "Connect one phone",
                    "With USB debugging on. Then choose what to delete.",
                ),
                "phone" if chosen.is_empty() => hint(ui, "Choose what to delete", ""),
                "phone" if serial.is_none() => hint(
                    ui,
                    &format!("{} chosen", files(chosen.len())),
                    "Connect one phone, with USB debugging on.",
                ),
                "phone" if many => hint(
                    ui,
                    &format!("{} chosen", files(chosen.len())),
                    "Connect one phone: unplug the others first.",
                ),
                "phone" => hint(
                    ui,
                    &format!("{} chosen", files(chosen.len())),
                    "Their copies stay in the backup.",
                ),
                _ => {}
            }
        }
        let mut ticked = DupesTicked::default();
        if k.id == "dupes" {
            ticked = self.dupes_list(ui, t, folder.as_deref(), running);
        }
        ui.add_space(12.0);

        ui.horizontal_wrapped(|ui| {
            if self.tool_busy == Some(k.id) {
                let stopping = self.tool_cancel.stopped();
                let label = if stopping { "Stopping…" } else { "Stop" };
                // Only these look at Stop; the others end on their own, so get no button.
                if crate::lifecycle::tool_can_stop(k.id) && quiet(ui, t, label, !stopping).clicked()
                {
                    self.stop_tool = true;
                }
                return;
            }
            match k.id {
                "read" => {
                    if primary(ui, t, k.name, can)
                        && let Some(f) = folder.clone()
                        && !self.ask_password(&f, false)
                    {
                        let version = self.version_of(&f);
                        self.run_tool("read", move |say| {
                            say("Reading the backup…".into());
                            tools::Done::Book(export::book_as_of(&f, version.as_deref()))
                        });
                    }
                }
                "dupes" => self.dupes_buttons(ui, t, folder.clone(), can, ticked),
                "zip" => {
                    if primary(ui, t, "Save as .zip…", can)
                        && let Some(f) = folder.clone()
                        && !self.ask_password(&f, false)
                    {
                        let (pw, again) = (Default::default(), Default::default());
                        let must = password::has_password(&f);
                        self.show_ask(Ask::Archive(f, pw, again, None, must));
                    }
                    if quiet(ui, t, "Open a .zip…", !running).clicked() {
                        self.choose_path(
                            || {
                                rfd::FileDialog::new()
                                    .add_filter("Zip archive", &["zip"])
                                    .pick_file()
                            },
                            |app, zip| app.open_zip_picked(zip),
                        );
                    }
                }
                "heic" => {
                    let done = matches!(self.tool_result("heic"), Some(Ok(_)));
                    if done
                        && let Some(jpg) = folder.as_deref().and_then(|f| self.jpg_folder(f))
                        && primary(ui, t, "Open jpg folder", true)
                    {
                        let _ = phone::start_alone(phone::explorer().arg(jpg));
                    }
                    let start = if done {
                        quiet(ui, t, k.name, can).clicked()
                    } else {
                        primary(ui, t, k.name, can)
                    };
                    if start
                        && let Some(f) = folder.clone()
                        && !self.ask_password(&f, true)
                    {
                        self.jpg_seen = None;
                        self.run_tool("heic", move |say| {
                            tools::Done::Text(tools::heic_to_jpg(&f, say))
                        });
                    }
                }
                "contacts" => {
                    // Right after a merge the buttons stay as today; a merged file from before
                    // also offers Fix contacts, quieter, as the contacts may be newer.
                    let just_merged = matches!(
                        self.tool_result("contacts"),
                        Some(Ok(m)) if m.starts_with("Merged")
                    );
                    let seen = folder.as_deref().and_then(|f| self.merged_file(f));
                    let holds_merged = seen.unwrap_or(just_merged);
                    // Off until it is known: a press begun on one button must not end on the
                    // other, drawn in its place when the answer comes.
                    let can = can && seen.is_some();
                    let mut merge = false;
                    if holds_merged && let Some(f) = &folder {
                        let data = f.join("data");
                        if primary(ui, t, "Undo", can) {
                            self.unmerge(f.clone());
                        }
                        if quiet(ui, t, "Open folder", true).clicked() {
                            let _ = phone::start_alone(phone::explorer().arg(&data));
                        }
                        if !just_merged {
                            merge = quiet(ui, t, k.name, can).clicked();
                        }
                    } else {
                        merge = primary(ui, t, k.name, can);
                    }
                    if merge
                        && let Some(f) = folder.clone()
                        && !self.ask_password(&f, false)
                    {
                        self.run_tool("contacts", move |_| {
                            tools::Done::Text(tools::merge_contacts(&f).map_err(Into::into))
                        });
                    }
                }
                "phone" => {
                    let ready = can && serial.is_some() && !many && !chosen.is_empty();
                    if primary(ui, t, "Delete from phone…", ready)
                        && let (Some(f), Some(serial)) = (folder.clone(), serial.clone())
                        && !self.ask_password(&f, true)
                    {
                        self.run_tool("phone", move |say| {
                            say("Checking the files on the phone…".into());
                            tools::Done::Matched(
                                serial.clone(),
                                f.clone(),
                                tools::chosen_on_phone(&f, &chosen)
                                    .and_then(|wanted| {
                                        let device = phone::AdbDevice::new(serial.as_str());
                                        tools::match_on_phone(&device, &f, &wanted)
                                    })
                                    .map_err(Into::into),
                            )
                        });
                    }
                    if quiet(ui, t, "Choose files…", can).clicked()
                        && let Some(f) = folder.clone()
                    {
                        self.open_picker(ui.ctx(), f, true);
                    }
                }
                _ => match &self.scrcpy {
                    Some(exe) => {
                        if primary(ui, t, k.name, screen.is_some()) {
                            let mut c = Command::new(exe);
                            c.args(["-s", screen.as_deref().unwrap_or_default()]);
                            // One adb for both apps: two different versions stop each other's server.
                            if let Some(adb) = phone::adb_path() {
                                c.env("ADB", adb);
                            }
                            #[cfg(windows)]
                            std::os::windows::process::CommandExt::creation_flags(
                                &mut c,
                                0x0800_0000,
                            );
                            self.tool_msg = phone::start_alone(&mut c)
                                .err()
                                .map(|e| ("scrcpy", Err(format!("scrcpy did not start: {e}"))));
                        }
                    }
                    None => {
                        ui.hyperlink_to(
                            "Get scrcpy on GitHub",
                            "https://github.com/Genymobile/scrcpy",
                        );
                    }
                },
            }
        });
    }

    /// The copies found, with a tick on each one to delete. What the ticks come to, as they
    /// stand after this frame.
    fn dupes_list(
        &mut self,
        ui: &mut egui::Ui,
        t: &Tokens,
        folder: Option<&Path>,
        running: bool,
    ) -> DupesTicked {
        let Some((groups, rows, unread)) = &self.dupes else {
            return DupesTicked::default();
        };
        let mut sum = self.ticked_sum;
        let wrapped = |ui: &mut egui::Ui, text: RichText| {
            ui.add(egui::Label::new(text).wrap());
        };
        if let Some(unread) = unread {
            wrapped(ui, txt(unread, 12.0, 400.0, t.error));
        }
        if groups.is_empty() {
            wrapped(ui, txt("No copies found", 18.0, 600.0, t.accent));
            return sum;
        }
        wrapped(
            ui,
            txt(
                &format!("{} saved more than once", files(groups.len())),
                18.0,
                600.0,
                t.accent,
            ),
        );
        wrapped(
            ui,
            txt(
                &format!(
                    "{} ticked to delete ({}); one copy of each stays.",
                    count(sum.n),
                    size(sum.bytes)
                ),
                13.0,
                400.0,
                t.ink,
            ),
        );
        // Rows of 22 px with 4 px between; show_rows takes the height without the gap.
        const ROW: f32 = 26.0;
        let height = (rows.len() as f32 * ROW - 4.0).min(320.0);
        let mut toggled = false;
        egui::ScrollArea::vertical()
            .id_salt("dupes")
            .max_height(height)
            .min_scrolled_height(height)
            .auto_shrink([false, true])
            .show_rows(ui, ROW - 4.0, rows.len(), |ui, range| {
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                ui.spacing_mut().interact_size.y = ROW - 4.0;
                ui.spacing_mut().item_spacing.y = 4.0;
                for &(g, f) in &rows[range] {
                    let group = &groups[g];
                    match f {
                        None => {
                            ui.label(
                                RichText::new(format!(
                                    "{} copies, {} each",
                                    group.len(),
                                    size(group[0].1)
                                ))
                                .font(semibold(14.0)),
                            );
                        }
                        Some(f) => {
                            let path = &group[f].0;
                            let shown = path.strip_prefix(folder.unwrap_or(path)).unwrap_or(path);
                            let mut on = self.ticked.contains(path);
                            if ui
                                .add_enabled(
                                    !running,
                                    egui::Checkbox::new(&mut on, shown.display().to_string()),
                                )
                                .on_hover_text(path.display().to_string())
                                .changed()
                            {
                                if on {
                                    self.ticked.insert(path.clone());
                                } else {
                                    self.ticked.remove(path);
                                }
                                toggled = true;
                            }
                        }
                    }
                }
            });
        if toggled {
            sum = dupes_ticked(groups, &self.ticked);
            self.ticked_sum = sum;
        }
        // Every copy of a file ticked would delete it from the backup altogether.
        if sum.all_gone {
            wrapped(
                ui,
                txt(
                    "Leave at least one copy of each file unticked.",
                    12.0,
                    400.0,
                    t.error,
                ),
            );
        }
        sum
    }

    /// Each ticked copy with a copy of the same file that stays, checked again before delete.
    fn ticked_copies(&self) -> Vec<(PathBuf, u64, PathBuf)> {
        self.dupes
            .iter()
            .flat_map(|(groups, ..)| groups)
            .flat_map(|g| {
                let keep = g.iter().find(|(p, _)| !self.ticked.contains(p));
                g.iter()
                    .filter(|(p, _)| self.ticked.contains(p))
                    .filter_map(move |(p, n)| Some((p.clone(), *n, keep?.0.clone())))
            })
            .collect()
    }

    fn dupes_buttons(
        &mut self,
        ui: &mut egui::Ui,
        t: &Tokens,
        folder: Option<PathBuf>,
        can: bool,
        ticked: DupesTicked,
    ) {
        let any = self.dupes.as_ref().is_some_and(|d| !d.0.is_empty());
        let start = if any {
            if primary(ui, t, "Delete ticked copies…", can && ticked.may_delete())
                && let Some(f) = &folder
            {
                // The backup they were found in, whatever is chosen when the answer comes.
                self.confirm = Some(Confirm::Copies(f.clone(), self.ticked_copies()));
            }
            quiet(ui, t, "Find again", can).clicked()
        } else {
            primary(ui, t, "Find copies", can)
        };
        if start
            && let Some(f) = folder
            && !self.ask_password(&f, true)
        {
            self.dupes = None;
            self.run_tool("dupes", move |say| {
                tools::Done::Dupes(tools::duplicates(&f, say).map_err(Into::into))
            });
        }
    }

    /// Saves backup `folder` as a zip the user names, encrypted when `password` is given.
    pub(crate) fn save_zip(
        &mut self,
        folder: PathBuf,
        password: Option<zeroize::Zeroizing<String>>,
    ) {
        let name = folder
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Phone backup".into());
        self.choose_path(
            move || {
                rfd::FileDialog::new()
                    .set_file_name(format!("{name}.zip"))
                    .add_filter("Zip archive", &["zip"])
                    .save_file()
            },
            move |app, to| app.save_zip_to(folder, password, to),
        );
    }

    /// Saves backup `folder` as the zip `to`, encrypted when `password` is given.
    fn save_zip_to(
        &mut self,
        folder: PathBuf,
        password: Option<zeroize::Zeroizing<String>>,
        to: PathBuf,
    ) {
        if inside(&folder, &to) {
            self.tool_msg = Some((
                "zip",
                Err("Save the archive outside the backup's own folder.".into()),
            ));
            return;
        }
        self.run_tool("zip", move |say| {
            let stop = job::stopped;
            tools::Done::Text(library::save_archive(
                &folder,
                &to,
                password.as_deref().map(|p| p.as_str()),
                say,
                &stop,
            ))
        });
    }

    /// Opens the zip file chosen: first looks, off the window's thread, whether it needs a
    /// password, which reads the file.
    fn open_zip_picked(&mut self, zip: PathBuf) {
        let asked = zip.clone();
        self.later(
            move || library::archive_has_password(&asked),
            move |app, r| match r.and_then(|r| r) {
                Ok(true) => app.show_ask(Ask::OpenArchive(zip, Default::default(), None)),
                Ok(false) => app.open_zip(zip, None),
                Err(e) => app.tool_msg = Some(("zip", Err(e))),
            },
        );
    }

    /// The "jpg" folder HEIC to JPG made in the backup `folder`, if it is there. Looked for
    /// once after the tool ended, off the window's thread, not on every frame: the drive may be
    /// slow. None while it is looked for.
    fn jpg_folder(&mut self, folder: &Path) -> Option<PathBuf> {
        let jpg = folder.join("jpg");
        match &self.jpg_seen {
            Some((f, seen)) if f == folder => return seen.unwrap_or(false).then_some(jpg),
            _ => {}
        }
        self.jpg_seen = Some((folder.to_path_buf(), None));
        let (looked, dir) = (folder.to_path_buf(), jpg);
        self.later(
            move || dir.is_dir(),
            move |app, r| {
                if let Some((f, seen)) = &mut app.jpg_seen
                    && *f == looked
                {
                    *seen = Some(r.unwrap_or(false));
                }
            },
        );
        None
    }

    /// Whether the backup `folder` holds the merged contacts file, plain or sealed. Looked for
    /// once, off the window's thread, not on every frame: the drive may be slow. None while it
    /// is looked for.
    fn merged_file(&mut self, folder: &Path) -> Option<bool> {
        match &self.merged_seen {
            Some((f, seen)) if f == folder => return *seen,
            _ => {}
        }
        self.merged_seen = Some((folder.to_path_buf(), None));
        self.merged_asked += 1;
        let asked = self.merged_asked;
        let merged = folder.join("data").join(tools::MERGED);
        self.later(
            move || store::stored(&merged).is_some(),
            move |app, r| {
                if asked == app.merged_asked
                    && let Some((_, seen)) = &mut app.merged_seen
                {
                    *seen = Some(r.unwrap_or(false));
                }
            },
        );
        None
    }

    /// Tries the password typed for a zip, off the window's thread, while its dialog waits. A
    /// wrong one is said there, so the file need not be chosen again.
    pub(crate) fn check_zip_password(&mut self, zip: PathBuf, pw: zeroize::Zeroizing<String>) {
        let (file, typed) = (zip.clone(), pw.clone());
        self.show_ask(Ask::OpenArchive(zip, pw, None));
        self.ask_busy = true;
        self.later(
            move || library::archive_password_fits(&file, &typed),
            move |app, r| {
                app.ask_busy = false;
                let why = match r.and_then(|r| r) {
                    Ok(true) => {
                        if let Some(Ask::OpenArchive(zip, pw, _)) = app.ask.take() {
                            app.open_zip(zip, Some(pw));
                        }
                        return;
                    }
                    Ok(false) => "That password does not open this file.".to_string(),
                    Err(e) => e,
                };
                if let Some(Ask::OpenArchive(_, _, err)) = &mut app.ask {
                    *err = Some(why);
                }
            },
        );
    }

    /// Unpacks a zip into the backup folder as a new backup.
    pub(crate) fn open_zip(&mut self, zip: PathBuf, password: Option<zeroize::Zeroizing<String>>) {
        let dest = self.dest.clone();
        self.run_tool("zip", move |say| {
            let stop = job::stopped;
            if let Err(e) = fs::create_dir_all(&dest) {
                return tools::Done::Opened(Err(format!(
                    "Cannot use the folder {}: {e}. Choose another folder.",
                    dest.display()
                )));
            }
            tools::Done::Opened(library::open_archive(
                &zip,
                &dest,
                password.as_deref().map(|p| p.as_str()),
                say,
                &stop,
            ))
        });
    }

    /// Asks before a stray click on Stop ends a running tool.
    pub(crate) fn stop_tool_dialog(&mut self, ctx: &egui::Context) {
        let (title, body) = match self.tool_busy {
            _ if !self.stop_tool => return,
            Some("dupes") => (
                "Stop looking for copies?",
                "Nothing in the backup has changed.",
            ),
            Some("heic") => (
                "Stop making JPG copies?",
                "Copies made so far are kept. The HEIC photos are not changed.",
            ),
            Some("phone") => (
                "Stop freeing up space?",
                "Nothing more is deleted. Files already deleted from the phone stay deleted, and the rest stay on the phone.",
            ),
            Some("zip") => (
                "Stop?",
                "Nothing is kept from the part done so far. The backup is not changed.",
            ),
            // The tool ended while this was being asked: nothing is left to stop.
            _ => {
                self.stop_tool = false;
                return;
            }
        };
        if let Some(yes) = confirm(ctx, title, "Stop", "Keep going", true, |ui| {
            ui.add(egui::Label::new(body).wrap());
        }) {
            if yes {
                self.tool_cancel.stop();
            }
            self.stop_tool = false;
        }
    }

    pub(crate) fn confirm_dialog(&mut self, ctx: &egui::Context) {
        let Some(c) = &self.confirm else { return };
        let (title, body, yes) = match c {
            Confirm::Copies(_, list) => (
                format!("Delete {} from the backup?", files(list.len())),
                format!(
                    "This frees {} on this computer. One copy of each file stays in the backup. While the phone still has these files, the next backup copies them again.",
                    size(
                        list.iter()
                            .map(|(_, n, _)| *n)
                            .sum::<phone_backup::disk::Bytes>()
                            .0
                    )
                ),
                format!("Delete {}", files(list.len())),
            ),
            Confirm::Phone(_, _, list, left) => {
                let mut body = format!(
                    "This frees {} on the phone. Their copies in the backup are exactly the same and stay on this computer. Deleted files cannot be brought back on the phone except by restoring them.",
                    size(
                        list.iter()
                            .map(|(_, n, _, _)| *n)
                            .sum::<phone_backup::disk::Bytes>()
                            .0
                    )
                );
                if *left > 0 {
                    body += &format!(" {}", left_alone(*left));
                }
                (
                    format!("Delete {} from the phone?", files(list.len())),
                    body,
                    format!("Delete {}", files(list.len())),
                )
            }
        };
        let Some(yes) = confirm(ctx, &title, &yes, "Keep them", true, |ui| {
            ui.add(egui::Label::new(body).wrap());
        }) else {
            return;
        };
        if let Some(c) = self.confirm.take() {
            self.confirmed(c, yes);
        }
    }

    /// Does what a delete question asked, when the answer was `yes`.
    fn confirmed(&mut self, c: Confirm, yes: bool) {
        match c {
            Confirm::Copies(folder, list) if yes => {
                self.dupes = None;
                self.run_tool("dupes", move |_| {
                    tools::Done::Text(tools::delete_copies(&folder, &list))
                });
            }
            Confirm::Phone(..) if yes && self.many_phones() => {
                self.tool_msg = Some((
                    "phone",
                    Err("Another phone was connected, so nothing was deleted. Unplug the other phones and try again.".into()),
                ));
            }
            Confirm::Phone(serial, folder, list, _) if yes => {
                self.free_pick = None;
                self.run_tool("phone", move |say| {
                    say("Deleting from the phone…".into());
                    let device = phone::AdbDevice::new(serial);
                    tools::Done::Text(
                        tools::delete_from_phone(&device, &folder, &list).map_err(Into::into),
                    )
                });
            }
            _ => {}
        }
    }
}

/// That `n` of the files chosen to delete from the phone stay there, and why.
fn left_alone(n: usize) -> String {
    let (are, they) = match n {
        1 => ("is", "it is not on the phone or differs"),
        _ => ("are", "they are not on the phone or differ"),
    };
    format!(
        "{} chosen {are} left alone: {they} from the backup.",
        files(n)
    )
}

/// What the ticks on the duplicate list come to.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct DupesTicked {
    /// Copies ticked, and their bytes.
    n: usize,
    bytes: u64,
    /// Every copy of some file is ticked, which would delete it from the backup altogether.
    all_gone: bool,
}

impl DupesTicked {
    fn may_delete(self) -> bool {
        self.n > 0 && !self.all_gone
    }
}

/// Goes through the groups once for all three answers.
fn dupes_ticked(groups: &tools::Groups, ticked: &HashSet<PathBuf>) -> DupesTicked {
    let mut sum = DupesTicked::default();
    for group in groups {
        let mut all = !group.is_empty();
        for (path, bytes) in group {
            if ticked.contains(path) {
                sum.n += 1;
                sum.bytes = sum.bytes.saturating_add(*bytes);
            } else {
                all = false;
            }
        }
        sum.all_gone |= all;
    }
    sum
}

/// A tool's message as its news, the first sentence without its full stop, and the rest,
/// which explains.
fn news(m: &str) -> (&str, &str) {
    let (head, rest) = m.split_once(". ").unwrap_or((m, ""));
    (head.trim_end_matches('.'), rest)
}

/// One tool as a picture button.
fn tool_tile(ui: &mut egui::Ui, t: &Tokens, k: &Tool, on: bool, w: f32, locked: bool) -> bool {
    let sense = if locked {
        egui::Sense::hover()
    } else {
        egui::Sense::click()
    };
    let (rect, r) = ui.allocate_exact_size(vec2(w, 64.0), sense);
    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, !locked, on, k.name));
    let edge = if on {
        Stroke::new(2.0, t.accent)
    } else if r.hovered() && !locked {
        Stroke::new(1.0, t.border)
    } else {
        Stroke::new(1.0, t.line)
    };
    ui.painter()
        .rect(rect, RADIUS, t.surface, edge, StrokeKind::Inside);
    let ink = if on { t.accent } else { t.ink };
    icon(
        ui,
        pos2(rect.center().x, rect.top() + 23.0),
        k.glyph,
        20.0,
        ink,
    );
    let weight = if on { 600.0 } else { 400.0 };
    put(
        ui,
        pos2(rect.center().x, rect.top() + 40.0),
        Align2::CENTER_TOP,
        txt(k.name, 12.0, weight, t.ink),
        w - 8.0,
    );
    ring(ui, &r, rect, RADIUS, t);
    r.clicked()
}

/// Whether `path` is `folder` or inside it. Windows names are the same whatever their
/// capitals, so there they are compared with the case folded.
fn inside(folder: &Path, path: &Path) -> bool {
    let parts = |p: &Path| -> Vec<String> {
        p.components()
            .map(|c| {
                let s = c.as_os_str().to_string_lossy();
                if cfg!(windows) {
                    s.to_lowercase()
                } else {
                    s.into_owned()
                }
            })
            .collect()
    };
    parts(path).starts_with(&parts(folder)) || same_folder_above(folder, path)
}

/// Linux: whether `folder` is one of the folders above `path`, compared as the drive keeps
/// them (device and file number), not by their names: on a FAT or exFAT drive two spellings in
/// other capitals are one folder, and a link leads into a folder under another name.
#[cfg(target_os = "linux")]
fn same_folder_above(folder: &Path, path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let Ok(target) = fs::metadata(folder) else {
        return false;
    };
    path.ancestors()
        .skip(1)
        .filter_map(|above| fs::metadata(above).ok())
        .any(|above| above.dev() == target.dev() && above.ino() == target.ino())
}

#[cfg(not(target_os = "linux"))]
fn same_folder_above(_: &Path, _: &Path) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::on_screen::{NORMAL, Window};

    #[test]
    fn a_zip_saved_in_the_backup_folder_spelled_with_other_capitals_is_refused() {
        let p = |parts: &[&str]| parts.iter().collect::<PathBuf>();
        let folder = p(&["Backups", "Pixel_1"]);
        assert!(inside(&folder, &p(&["Backups", "Pixel_1", "all.zip"])));
        // Windows names are the same whatever their capitals.
        assert_eq!(
            inside(&folder, &p(&["backups", "PIXEL_1", "all.zip"])),
            cfg!(windows)
        );
        assert!(!inside(&folder, &p(&["Backups", "Pixel_10.zip"])));
        assert!(!inside(&folder, &p(&["Backups", "all.zip"])));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_zip_saved_into_the_backup_through_a_link_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("Backups/Pixel_1");
        fs::create_dir_all(folder.join("files")).unwrap();
        std::os::unix::fs::symlink(dir.path().join("Backups"), dir.path().join("Shortcut"))
            .unwrap();

        assert!(inside(
            &folder,
            &dir.path().join("Shortcut/Pixel_1/all.zip")
        ));
        assert!(inside(
            &folder,
            &dir.path().join("Shortcut/Pixel_1/files/all.zip")
        ));
        assert!(!inside(&folder, &dir.path().join("Shortcut/all.zip")));
    }

    #[test]
    fn free_up_space_shows_what_was_deleted_and_both_reasons_files_stayed() {
        let m = "Deleted 3 files from the phone, freeing 4.5 MB. 1 file stayed on the phone because its copy in the backup changed or could not be read. 2 files stayed on the phone because they changed there or could not be deleted.";
        let (head, rest) = news(m);
        assert_eq!(head, "Deleted 3 files from the phone, freeing 4.5 MB");
        assert!(rest.starts_with("1 file stayed") && rest.ends_with("could not be deleted."));
    }

    #[test]
    fn one_file_left_alone_is_said_as_one() {
        assert!(left_alone(1).starts_with("1 file chosen is left alone: it is not"));
        assert!(left_alone(2).starts_with("2 files chosen are left alone: they are not"));
    }

    #[test]
    fn copies_are_deleted_from_the_backup_they_were_found_in() {
        let dir = tempfile::tempdir().unwrap();
        let found_in = dir.path().canonicalize().unwrap().join("Pixel_1");
        fs::create_dir_all(found_in.join("files")).unwrap();
        let (keep, copy) = (found_in.join("files/a.jpg"), found_in.join("files/b.jpg"));
        fs::write(&keep, "same").unwrap();
        fs::write(&copy, "same").unwrap();
        let mut app = crate::App::with(
            egui::Context::default(),
            crate::prefs::Prefs::from_kv(|_| None, std::env::temp_dir()),
        );
        // Another backup was chosen while the question was up.
        app.chosen = Some(dir.path().join("Pixel_2"));

        app.confirmed(
            Confirm::Copies(found_in, vec![(copy.clone(), 4, keep.clone())]),
            true,
        );
        let done = loop {
            match app.tool_rx.recv().unwrap() {
                tools::Done::Status(_) => continue,
                done => break done,
            }
        };

        assert!(matches!(done, tools::Done::Text(Ok(_))));
        assert!(!copy.exists() && keep.exists());
    }

    #[test]
    fn phones_are_not_looked_for_while_a_tool_works_on_the_phone() {
        let mut app = crate::App::with(
            egui::Context::default(),
            crate::prefs::Prefs::from_kv(|_| None, std::env::temp_dir()),
        );

        app.run_tool("phone", |_| {
            tools::Done::Text(Ok("Deleted 2 files.".into()))
        });
        let during = app.lookout.is_busy();
        let done = app.tool_rx.recv().unwrap();
        app.on_tool(done);

        assert!(during);
        assert!(!app.lookout.is_busy());
        assert!(!app.running());
    }

    #[test]
    fn a_chosen_zip_is_read_off_the_windows_thread() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = crate::App::with(
            egui::Context::default(),
            crate::prefs::Prefs::from_kv(|_| None, std::env::temp_dir()),
        );

        app.open_zip_picked(dir.path().join("gone.zip"));
        assert!(app.tool_msg.is_none(), "not read yet");
        let done = app.rx.recv_timeout(Duration::from_secs(30)).unwrap();
        app.on_event(done);

        assert!(matches!(app.tool_msg, Some(("zip", Err(_)))));
    }

    #[test]
    fn a_wrong_zip_password_keeps_its_question_open_and_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Pixel");
        fs::create_dir_all(root.join("files")).unwrap();
        fs::write(root.join("files/a.txt"), "a").unwrap();
        let zip = dir.path().join("Pixel.zip");
        library::save_archive(&root, &zip, Some("right one"), &|_| {}, &|| false).unwrap();
        let mut app = crate::App::with(
            egui::Context::default(),
            crate::prefs::Prefs::from_kv(|_| None, std::env::temp_dir()),
        );

        app.check_zip_password(zip.clone(), String::from("wrong one").into());
        let done = app.rx.recv_timeout(Duration::from_secs(30)).unwrap();
        app.on_event(done);

        assert!(!app.running(), "nothing is unpacked");
        assert!(!app.ask_busy);
        match &app.ask {
            Some(Ask::OpenArchive(asked, typed, Some(why))) => {
                assert_eq!((asked, typed.as_str()), (&zip, "wrong one"));
                assert_eq!(why, "That password does not open this file.");
            }
            _ => panic!("the question is gone"),
        }
    }

    #[test]
    fn the_jpg_folder_is_looked_for_once_not_on_every_frame() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("jpg")).unwrap();
        let mut app = crate::App::with(
            egui::Context::default(),
            crate::prefs::Prefs::from_kv(|_| None, std::env::temp_dir()),
        );

        assert_eq!(app.jpg_folder(dir.path()), None, "still looking");
        let done = app.rx.recv_timeout(Duration::from_secs(30)).unwrap();
        app.on_event(done);
        assert_eq!(app.jpg_folder(dir.path()), Some(dir.path().join("jpg")));

        // Known now: the drive is not asked again on the next frames.
        fs::remove_dir(dir.path().join("jpg")).unwrap();
        assert_eq!(app.jpg_folder(dir.path()), Some(dir.path().join("jpg")));
        assert!(app.rx.try_recv().is_err());
    }

    #[test]
    fn the_ticked_copies_are_added_up_in_one_go() {
        let groups: tools::Groups = vec![
            vec![("a1".into(), 5), ("a2".into(), 5)],
            vec![("b1".into(), 7), ("b2".into(), 7), ("b3".into(), 7)],
        ];
        let ticked = |names: &[&str]| names.iter().map(PathBuf::from).collect();

        let some = dupes_ticked(&groups, &ticked(&["a2", "b2", "b3"]));
        assert_eq!((some.n, some.bytes, some.all_gone), (3, 19, false));
        assert!(some.may_delete());

        let every_a = dupes_ticked(&groups, &ticked(&["a1", "a2", "b2"]));
        assert_eq!((every_a.n, every_a.bytes, every_a.all_gone), (3, 17, true));
        assert!(!every_a.may_delete());

        assert!(!dupes_ticked(&groups, &ticked(&[])).may_delete());
    }

    /// Each text the page draws in one frame given `events`, and where its middle is.
    fn texts(app: &mut crate::App, events: Vec<egui::Event>) -> Vec<(String, egui::Pos2)> {
        fn add(shape: &egui::Shape, out: &mut Vec<(String, egui::Pos2)>) {
            match shape {
                egui::Shape::Text(t) => out.push((
                    t.galley.text().to_string(),
                    t.visual_bounding_rect().center(),
                )),
                egui::Shape::Vec(all) => all.iter().for_each(|s| add(s, out)),
                _ => {}
            }
        }
        let ctx = app.ctx.clone();
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(900.0, 1400.0))),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| app.tools_page(ui, &tokens(false)));
        out.textures_delta.clear();
        let mut all = Vec::new();
        out.shapes.iter().for_each(|c| add(&c.shape, &mut all));
        all
    }

    #[test]
    fn a_tick_on_the_duplicate_list_is_added_up_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Pixel 8_A");
        let mut app = contacts_app(&root, &[&root]);
        app.tool = TOOLS.iter().position(|k| k.id == "dupes").unwrap();
        crate::ui::test_fonts(&app.ctx.clone());
        let copies = ["a1", "a2"].map(|name| (root.join(name), 5_000_000));
        app.show_dupes(vec![copies.to_vec()], None);
        let has = |all: &[(String, egui::Pos2)], start: &str| {
            all.iter().any(|(text, _)| text.starts_with(start))
        };
        texts(&mut app, Vec::new());
        let page = texts(&mut app, Vec::new());
        assert!(has(&page, "1 ticked to delete"), "{page:?}");
        assert!(!has(&page, "Leave at least one copy"), "{page:?}");

        // The first copy ticked too: none would stay.
        let pos = page.iter().find(|(text, _)| text.contains("a1")).unwrap().1;
        let press = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        for event in [egui::Event::PointerMoved(pos), press(true), press(false)] {
            texts(&mut app, vec![event]);
        }

        let page = texts(&mut app, Vec::new());
        assert!(has(&page, "2 ticked to delete"), "{page:?}");
        assert!(has(&page, "Leave at least one copy"), "{page:?}");
    }

    #[test]
    fn a_message_of_one_sentence_is_all_news() {
        assert_eq!(news("Converted 2 photos."), ("Converted 2 photos", ""));
    }

    /// An app with the Tools page on Fix contacts and one of `backups` chosen.
    fn contacts_app(chosen: &Path, backups: &[&Path]) -> crate::App {
        let mut app = crate::App::with(
            egui::Context::default(),
            crate::prefs::Prefs::from_kv(|_| None, std::env::temp_dir()),
        );
        app.backups = backups
            .iter()
            .map(|path| crate::library::Saved {
                path: path.to_path_buf(),
                name: "Pixel".into(),
                files: true,
                older_files: false,
                apps: false,
                personal: [true; 4],
                age_days: Some(0),
                bytes: Some(1),
                password: false,
                open: false,
                unfinished: false,
            })
            .collect();
        app.chosen = Some(chosen.to_path_buf());
        app.tool = TOOLS.iter().position(|k| k.id == "contacts").unwrap();
        app
    }

    /// Gives the backup `folder` contacts with duplicates to merge.
    fn contacts_backup(folder: &Path) {
        fs::create_dir_all(folder.join("data")).unwrap();
        let card = "BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Ann\r\nTEL:+1 555 010 0100\r\nEND:VCARD\r\n";
        fs::write(
            folder.join("data").join("contacts.vcf"),
            format!("{card}{card}"),
        )
        .unwrap();
    }

    /// Waits for the look of `folder` for a merged file to answer.
    fn merged_file(app: &mut crate::App, folder: &Path) -> bool {
        match app.merged_file(folder) {
            Some(there) => there,
            None => {
                let ev = app.rx.recv_timeout(Duration::from_secs(30)).unwrap();
                app.on_event(ev);
                app.merged_file(folder).expect("the look answered")
            }
        }
    }

    /// Waits for the tool on the worker to end.
    fn tool_done(app: &mut crate::App) {
        let done = loop {
            match app.tool_rx.recv_timeout(Duration::from_secs(30)).unwrap() {
                tools::Done::Status(_) => continue,
                done => break done,
            }
        };
        app.on_tool(done);
    }

    /// The labels of the buttons the Tools page draws for Fix contacts.
    fn contact_buttons(app: &mut crate::App) -> Vec<String> {
        let nodes = contact_nodes(app).into_iter();
        nodes.map(|(label, _)| label).collect()
    }

    /// All text the Tools page draws.
    fn page_text(app: &mut crate::App) -> String {
        let ctx = app.ctx.clone();
        crate::ui::test_fonts(&ctx);
        let t = tokens(false);
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(900.0, 700.0))),
            ..Default::default()
        };
        let mut text = String::new();
        for _ in 0..2 {
            let mut out = ctx.run_ui(input.clone(), |ui| app.tools_page(ui, &t));
            out.textures_delta.clear();
            text.clear();
            for clipped in &out.shapes {
                crate::ui::add_text(&clipped.shape, &mut text);
            }
        }
        text
    }

    #[test]
    fn a_stale_choice_is_not_used_and_a_listing_error_is_shown() {
        let dir = tempfile::tempdir().unwrap();
        let listed = dir.path().join("listed");
        let stale = dir.path().join("stale");
        contacts_backup(&listed);
        let mut app = contacts_app(&stale, &[&listed]);
        app.scan_err = Some("Cannot open the folder: the drive went away".into());

        let text = page_text(&mut app);

        assert!(text.contains("Choose a backup first"), "{text}");
        assert!(
            text.contains("Cannot open the folder: the drive went away"),
            "{text}"
        );
        assert_eq!(contact_merge_is_off(&mut app), Some(true));
    }

    #[test]
    fn the_words_of_a_tool_are_never_cut() {
        let dir = tempfile::tempdir().unwrap();
        for (i, tool) in TOOLS.iter().enumerate() {
            let mut app = contacts_app(dir.path(), &[dir.path()]);
            app.tab = Tab::Tools;
            app.tool = i;

            let window = Window::in_own_fonts(&mut app, NORMAL);

            let words = [tool.name, tool.input.1, tool.output.1];
            let cut = words.map(|w| window.find(w).is_none_or(|w| w.cut));
            assert_eq!(cut, [false; 3], "{words:?}");
        }
    }

    #[test]
    fn with_two_phones_see_screen_asks_which() {
        let backup = Path::new("Pixel_1");
        let mut app = contacts_app(backup, &[backup]);
        app.tab = Tab::Tools;
        app.tool = TOOLS.iter().position(|k| k.id == "scrcpy").unwrap();
        app.scrcpy = Some("scrcpy".into());
        let (a, b) = (adb_phone("A", "Pixel 8"), adb_phone("B", "Galaxy S25"));
        let button = |w: &Window| {
            let named = |h: &&crate::on_screen::Heard| {
                h.label == "See screen" && h.role == egui::accesskit::Role::Button
            };
            w.heard.iter().find(named).unwrap().off
        };

        app.phones = Some(vec![a.clone()]);
        let window = Window::of(&mut app, NORMAL);
        assert!(!button(&window), "the only phone needs no choice");

        app.phones = Some(vec![a, b]);
        let mut window = Window::of(&mut app, NORMAL);
        assert!(button(&window));
        window.press(&mut app, "Choose a phone");
        window.press(&mut app, "Galaxy S25");
        assert!(!button(&window));
        assert_eq!(app.screen_phone.as_deref(), Some("B"));
    }

    fn adb_phone(serial: &str, model: &str) -> Phone {
        Phone::Adb {
            serial: serial.into(),
            model: model.into(),
            wifi: false,
            battery: None,
            level: None,
            charging: None,
            form: Default::default(),
        }
    }

    #[test]
    fn free_up_space_asks_for_one_phone() {
        let backup = Path::new("Pixel_1");
        let mut app = contacts_app(backup, &[backup]);
        app.tab = Tab::Tools;
        app.tool = TOOLS.iter().position(|k| k.id == "phone").unwrap();
        let phone = |serial: &str| adb_phone(serial, "Pixel 8");
        let picked = HashSet::from([backup.join("files/a.jpg")]);

        for (phones, picked, asked) in [
            (vec![], HashSet::new(), "Connect one phone"),
            (vec![], picked.clone(), "Connect one phone, with"),
            (vec![phone("A"), phone("B")], picked, "Connect one phone:"),
        ] {
            app.phones = Some(phones);
            app.free_pick = Some((backup.to_path_buf(), Arc::new(picked)));
            let window = Window::of(&mut app, NORMAL);

            assert!(window.find(asked).is_some(), "{asked}");
            assert!(window.control("Delete from phone…").unwrap().off);
        }
    }

    /// Whether "Fix contacts" is off, or None when it is not drawn.
    fn contact_merge_is_off(app: &mut crate::App) -> Option<bool> {
        let mut nodes = contact_nodes(app).into_iter();
        nodes.find(|(l, _)| l == "Fix contacts").map(|n| n.1)
    }

    /// The buttons the Tools page draws for Fix contacts: each label, and whether it is off.
    fn contact_nodes(app: &mut crate::App) -> Vec<(String, bool)> {
        let ctx = app.ctx.clone();
        ctx.enable_accesskit();
        let t = tokens(false);
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(900.0, 700.0))),
            ..Default::default()
        };
        let mut nodes = Vec::new();
        for _ in 0..2 {
            let mut out = ctx.run_ui(input.clone(), |ui| app.tools_page(ui, &t));
            out.textures_delta.clear();
            if let Some(update) = out.platform_output.accesskit_update {
                nodes = update.nodes;
            }
        }
        nodes
            .into_iter()
            .filter(|(_, n)| n.role() == egui::accesskit::Role::Button)
            .filter_map(|(_, n)| Some((n.label()?.to_string(), n.is_disabled())))
            .collect()
    }

    #[test]
    fn a_merged_contacts_file_at_start_can_be_undone_plain_or_sealed() {
        for sealed in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let folder = dir.path();
            fs::create_dir_all(folder.join("data")).unwrap();
            let merged = folder.join("data").join(tools::MERGED);
            let at = match sealed {
                true => password::crypt::sealed_path(&merged),
                false => merged,
            };
            fs::write(&at, "merged").unwrap();
            let mut app = contacts_app(folder, &[folder]);

            assert_eq!(app.merged_file(folder), None, "still looking");
            let ev = app.rx.recv_timeout(Duration::from_secs(30)).unwrap();
            app.on_event(ev);
            assert_eq!(app.merged_file(folder), Some(true), "sealed: {sealed}");

            let buttons = contact_buttons(&mut app);
            assert!(buttons.iter().any(|b| b == "Undo"), "{sealed}: {buttons:?}");
            assert!(
                buttons.iter().any(|b| b == "Open folder"),
                "{sealed}: {buttons:?}"
            );
            assert!(
                buttons.iter().any(|b| b == "Fix contacts"),
                "{sealed}: {buttons:?}"
            );

            // Known now: the drive is not asked again on the next frames.
            fs::remove_file(&at).unwrap();
            assert_eq!(app.merged_file(folder), Some(true));
            assert!(app.rx.try_recv().is_err());
        }
    }

    #[test]
    fn no_merged_contacts_file_offers_only_merge_duplicates() {
        let dir = tempfile::tempdir().unwrap();
        contacts_backup(dir.path());
        let mut app = contacts_app(dir.path(), &[dir.path()]);

        assert!(!merged_file(&mut app, dir.path()));
        let buttons = contact_buttons(&mut app);
        assert!(buttons.iter().any(|b| b == "Fix contacts"), "{buttons:?}");
        assert!(!buttons.iter().any(|b| b == "Undo"), "{buttons:?}");
        assert!(!buttons.iter().any(|b| b == "Open folder"), "{buttons:?}");
    }

    #[test]
    fn another_chosen_backup_is_looked_at_again_for_merged_contacts() {
        let dir = tempfile::tempdir().unwrap();
        let with = dir.path().join("with");
        let without = dir.path().join("without");
        fs::create_dir_all(with.join("data")).unwrap();
        fs::create_dir_all(without.join("data")).unwrap();
        fs::write(with.join("data").join(tools::MERGED), "merged").unwrap();
        let mut app = contacts_app(&with, &[&with, &without]);

        assert!(merged_file(&mut app, &with));
        assert!(contact_buttons(&mut app).iter().any(|b| b == "Undo"));

        app.choose(Some(without.clone()));
        assert_eq!(app.merged_file(&without), None, "looked at again");
        let ev = app.rx.recv_timeout(Duration::from_secs(30)).unwrap();
        app.on_event(ev);
        assert_eq!(app.merged_file(&without), Some(false));
        let buttons = contact_buttons(&mut app);
        assert!(buttons.iter().any(|b| b == "Fix contacts"), "{buttons:?}");
        assert!(!buttons.iter().any(|b| b == "Undo"), "{buttons:?}");

        app.choose(Some(with.clone()));
        assert_eq!(app.merged_file(&with), None, "looked at again");
        let ev = app.rx.recv_timeout(Duration::from_secs(30)).unwrap();
        app.on_event(ev);
        assert_eq!(app.merged_file(&with), Some(true));
    }

    #[test]
    fn a_late_answer_to_an_earlier_look_is_not_taken() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path();
        contacts_backup(folder);
        let mut app = contacts_app(folder, &[folder]);
        assert_eq!(app.merged_file(folder), None);
        let early = app.rx.recv_timeout(Duration::from_secs(30)).unwrap();

        fs::write(folder.join("data").join(tools::MERGED), "merged").unwrap();
        app.merged_seen = None;
        assert_eq!(app.merged_file(folder), None, "looked at again");
        let late = app.rx.recv_timeout(Duration::from_secs(30)).unwrap();
        app.on_event(late);
        app.on_event(early);

        assert_eq!(app.merged_file(folder), Some(true));
    }

    #[test]
    fn the_merge_is_off_until_the_merged_file_was_looked_for() {
        let dir = tempfile::tempdir().unwrap();
        contacts_backup(dir.path());
        let mut app = contacts_app(dir.path(), &[dir.path()]);

        assert_eq!(contact_merge_is_off(&mut app), Some(true));
        assert!(!merged_file(&mut app, dir.path()));
        assert_eq!(contact_merge_is_off(&mut app), Some(false));
    }

    #[test]
    fn a_backup_ending_looks_at_the_merged_contacts_file_again() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path();
        contacts_backup(folder);
        let mut app = contacts_app(folder, &[folder]);
        app.sound = false;
        assert!(!merged_file(&mut app, folder));

        fs::write(folder.join("data").join(tools::MERGED), "merged").unwrap();
        app.on_event(crate::jobs::Event::End(
            app.job_id,
            crate::jobs::End::Backup(Vec::new(), Vec::new()),
        ));

        assert_eq!(app.merged_file(folder), None, "looked at again");
        let ev = app.rx.recv_timeout(Duration::from_secs(30)).unwrap();
        app.on_event(ev);
        assert_eq!(app.merged_file(folder), Some(true));
    }

    #[test]
    fn after_undo_the_page_is_as_before_the_merge() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path();
        contacts_backup(folder);
        tools::merge_contacts(folder).unwrap();
        let mut app = contacts_app(folder, &[folder]);

        assert!(merged_file(&mut app, folder));
        assert!(contact_buttons(&mut app).iter().any(|b| b == "Undo"));

        app.unmerge(folder.to_path_buf());
        tool_done(&mut app);
        assert!(
            matches!(&app.tool_msg, Some(("contacts", Ok(m))) if m.starts_with("Removed")),
            "{:?}",
            app.tool_msg
        );
        assert!(!merged_file(&mut app, folder));

        let buttons = contact_buttons(&mut app);
        assert!(buttons.iter().any(|b| b == "Fix contacts"), "{buttons:?}");
        assert!(!buttons.iter().any(|b| b == "Undo"), "{buttons:?}");
        assert!(!buttons.iter().any(|b| b == "Open folder"), "{buttons:?}");
    }

    #[test]
    fn when_the_merged_file_is_gone_meanwhile_undo_says_so_and_merge_is_offered_again() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path();
        contacts_backup(folder);
        let merged = folder.join("data").join(tools::MERGED);
        fs::write(&merged, "merged").unwrap();
        let mut app = contacts_app(folder, &[folder]);

        assert!(merged_file(&mut app, folder));
        assert!(contact_buttons(&mut app).iter().any(|b| b == "Undo"));
        fs::remove_file(&merged).unwrap();

        app.unmerge(folder.to_path_buf());
        tool_done(&mut app);
        assert_eq!(
            app.tool_msg,
            Some((
                "contacts",
                Err(format!("{} is already gone.", tools::MERGED))
            ))
        );
        assert!(!merged_file(&mut app, folder));
        let buttons = contact_buttons(&mut app);
        assert!(buttons.iter().any(|b| b == "Fix contacts"), "{buttons:?}");
        assert!(!buttons.iter().any(|b| b == "Undo"), "{buttons:?}");
    }

    #[test]
    fn after_a_merge_the_buttons_stay_as_they_are() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path();
        contacts_backup(folder);
        let mut app = contacts_app(folder, &[folder]);
        assert!(!merged_file(&mut app, folder));
        assert!(
            contact_buttons(&mut app)
                .iter()
                .any(|b| b == "Fix contacts")
        );

        let f = folder.to_path_buf();
        app.run_tool("contacts", move |_| {
            tools::Done::Text(tools::merge_contacts(&f).map_err(Into::into))
        });
        tool_done(&mut app);
        assert!(
            matches!(&app.tool_msg, Some(("contacts", Ok(m))) if m.starts_with("Merged")),
            "{:?}",
            app.tool_msg
        );

        assert!(merged_file(&mut app, folder));
        let buttons = contact_buttons(&mut app);
        assert!(buttons.iter().any(|b| b == "Undo"), "{buttons:?}");
        assert!(buttons.iter().any(|b| b == "Open folder"), "{buttons:?}");
        assert!(!buttons.iter().any(|b| b == "Fix contacts"), "{buttons:?}");
    }
}
