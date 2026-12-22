use crate::*;
use egui::pos2;

struct Tool {
    /// What the tool's jobs and results are filed under.
    id: &'static str,
    short: &'static str,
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

const TOOLS: [Tool; 15] = [
    Tool {
        id: "read",
        short: msg!("Read"),
        name: msg!("Read this backup"),
        note: msg!("See its messages, contacts, call history and calendar here, without a phone."),
        glyph: "\u{E736}",
        safe: "",
        input: ("\u{E8B7}", msg!("Your backup")),
        output: ("\u{E736}", msg!("Read it here")),
    },
    Tool {
        id: "photos",
        short: msg!("Photos"),
        name: msg!("Look at its photos"),
        note: msg!(
            "Shows the backup's photos and videos by month, and the photos taken on this day in earlier years."
        ),
        glyph: "\u{E91B}",
        safe: msg!("Photos a password protects are opened only here. No copy of them is written."),
        input: ("\u{E8B7}", msg!("Your backup")),
        output: ("\u{E91B}", msg!("Its photos by month")),
    },
    Tool {
        id: "search",
        short: msg!("Search"),
        name: msg!("Search every backup"),
        note: msg!(
            "One search box over all your backups and the earlier versions they keep: messages, contacts, calls, the calendar and file names."
        ),
        glyph: "\u{E9D5}",
        safe: msg!("Only reads. No list of what your backups hold is kept."),
        input: ("\u{E8B7}", msg!("All your backups")),
        output: ("\u{E9D5}", msg!("What you look for")),
    },
    Tool {
        id: "manage",
        short: msg!("Phone"),
        name: msg!("Manage the phone"),
        note: msg!(
            "See the phone's files and apps from here, and what fills it up: copy files both ways, move or delete the biggest ones, and install, remove or save apps."
        ),
        glyph: ICON_PHONE,
        safe: msg!(
            "Only the phone's own storage and SD card change, never an app's own data, and a delete is listed first and asked again."
        ),
        input: (ICON_PHONE, msg!("Your phone")),
        output: ("\u{E8B7}", msg!("Files and apps")),
    },
    Tool {
        id: "sell",
        short: msg!("Ready to sell"),
        name: msg!("Get a phone ready to sell"),
        note: msg!(
            "Four steps before a phone gets a new owner: a backup you can trust, your accounts off it, the cards out, and the phone's own reset. It also says what no backup holds."
        ),
        glyph: "\u{E73E}",
        safe: msg!(
            "This app only looks and opens the phone's Settings. It never resets, signs out or deletes anything."
        ),
        input: (ICON_PHONE, msg!("Your old phone")),
        output: ("\u{E73E}", msg!("Safe to hand over")),
    },
    Tool {
        id: "whatsapp",
        short: msg!("WhatsApp"),
        name: msg!("Read WhatsApp chats"),
        note: msg!(
            "Opens the chats in the backup's copy of WhatsApp's own chat backup to read here, or saves them as web pages you can open in any browser. It needs the 64-digit key WhatsApp gave you when you turned on end-to-end encrypted backup."
        ),
        glyph: "\u{E8BD}",
        safe: msg!("The key is used only here and never saved. WhatsApp's backup stays as it is."),
        input: ("\u{E8BD}", msg!("WhatsApp's chat backup")),
        output: ("\u{E736}", msg!("Read here or web pages")),
    },
    Tool {
        id: "home",
        short: msg!("Home screen"),
        name: msg!("Home screen layout"),
        note: msg!(
            "Shows where each app, folder and widget sat on the backed-up phone's home screen, page by page, with the steps to put it back. On phones that allow it, the app can arrange the icons for you while you watch."
        ),
        glyph: "\u{E71D}",
        safe: msg!(
            "Arranging only moves icons. It never removes or uninstalls an app, and it keeps the phone's own layout first, to put back."
        ),
        input: ("\u{E8B7}", msg!("Your backup")),
        output: ("\u{E71D}", msg!("Your home screen")),
    },
    Tool {
        id: "dupes",
        short: msg!("Find copies"),
        name: msg!("Duplicate files"),
        note: msg!(
            "Finds photos and files saved more than once in a backup, such as pictures shared in several chats."
        ),
        glyph: "\u{E8C8}",
        safe: msg!("Nothing is deleted until you confirm."),
        input: ("\u{E8C8}", msg!("Files in your backup")),
        output: ("\u{E9D5}", msg!("A list of the copies")),
    },
    Tool {
        id: "heic",
        short: msg!("HEIC to JPG"),
        name: msg!("HEIC photos to JPG"),
        note: msg!(phone_backup::by_system!(
            "Makes a JPG copy of each photo, with its date and location, for Windows apps that cannot open HEIC.",
            "Makes a JPG copy of each photo, with its date and location, for apps that cannot open HEIC."
        )),
        glyph: "\u{E8B9}",
        safe: msg!("Your HEIC photos stay as they are."),
        input: ("\u{E8B9}", msg!("HEIC photos")),
        output: ("\u{EB9F}", msg!("JPG copies")),
    },
    Tool {
        id: "small",
        short: msg!("Small copies"),
        name: msg!("Small copies of photos"),
        note: msg!(
            "Saves small JPG copies of the photos you choose, at most 2048 pixels long, for sending or sharing. They go in the backup's exports folder."
        ),
        glyph: "\u{EB9F}",
        safe: msg!(
            "Your photos stay as they are. A copy keeps its date and leaves out the place it was taken."
        ),
        input: ("\u{E91B}", msg!("Photos you choose")),
        output: ("\u{EB9F}", msg!("Small copies to share")),
    },
    Tool {
        id: "contacts",
        short: msg!("Fix contacts"),
        name: msg!("Duplicate contacts"),
        note: msg!(
            "Merges contacts with the same name that share a number or email into a new file."
        ),
        glyph: "\u{E77B}",
        safe: msg!("contacts.vcf stays as it is."),
        input: ("\u{E77B}", "contacts.vcf"),
        output: ("\u{E716}", msg!("One card per person")),
    },
    Tool {
        id: "phone",
        short: msg!("Free up space"),
        name: msg!("Free up space on the phone"),
        note: msg!(
            "Deletes files from the phone that are safe in a backup: only those whose backup copy has exactly the same contents."
        ),
        glyph: ICON_PHONE,
        safe: msg!("This changes the phone. Nothing goes until you confirm."),
        input: (ICON_PHONE, msg!("Files on the phone")),
        output: ("\u{E74D}", msg!("Space back")),
    },
    Tool {
        id: "import",
        short: msg!("Import"),
        name: msg!("Import from other apps"),
        note: msg!(
            "Makes a backup out of what other apps saved: the .xml files of SMS Backup & Restore, contacts (.vcf or .csv), calendars (.ics), or an unpacked Google Takeout with its photos. Then you can read, search and restore it like any other."
        ),
        glyph: "\u{E896}",
        safe: msg!(
            "It always makes a new backup. Your files and your other backups stay as they are."
        ),
        input: ("\u{E8A5}", msg!("Other apps' files")),
        output: ("\u{E8B7}", msg!("A new backup")),
    },
    Tool {
        id: "zip",
        short: msg!("One file"),
        name: msg!("Save as one file"),
        note: msg!(
            "Puts the whole backup in one .zip file, to move it to another drive or give it to someone. Open such a file here to make it a backup again."
        ),
        glyph: "\u{E7B8}",
        safe: msg!("The backup itself is not changed."),
        input: ("\u{E8B7}", msg!("Your backup")),
        output: ("\u{E7B8}", msg!("One .zip file")),
    },
    Tool {
        id: "scrcpy",
        short: msg!("See screen"),
        name: msg!("See the phone's screen"),
        note: msg!(concat!(
            "Shows and controls the phone from ",
            phone_backup::this_pc!(),
            ", using scrcpy, a free app by Genymobile."
        )),
        glyph: "\u{E7F4}",
        safe: "",
        input: (ICON_PHONE, msg!("The phone's screen")),
        output: (
            "\u{E7F4}",
            msg!(concat!("A window on ", phone_backup::this_pc!())),
        ),
    },
];

/// Tools are separate small jobs, not a copy, so no cable: picture buttons across the top, then
/// what goes in and what comes out.
impl App {
    pub(crate) fn adb_serial(&self) -> Option<String> {
        self.phones.iter().flatten().find_map(|p| match p {
            Phone::Adb { serial, .. } => Some(serial.clone()),
            _ => None,
        })
    }

    /// Deleting or restoring must never pick one of several phones by guesswork.
    pub(crate) fn many_phones(&self) -> bool {
        self.phones
            .iter()
            .flatten()
            .filter(|p| matches!(p, Phone::Adb { .. }))
            .count()
            > 1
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
        self.tool_busy = Some(which);
        // Looking for phones asks adb too, which must wait while a tool works on the phone.
        self.lookout
            .set_busy(matches!(which, "phone" | "manage" | "home" | "sell"));
        self.tool_status = tr("Working…").into();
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
    pub(crate) fn tool_result(&self, id: &str) -> Option<&Result<String, String>> {
        self.tool_msg
            .as_ref()
            .filter(|(w, _)| *w == id)
            .map(|(_, r)| r)
    }

    pub(crate) fn tools_page(&mut self, ui: &mut egui::Ui, t: &Tokens) {
        let width = ui.available_width();
        let locked = self.running();
        // Two rows when they fit, else three; narrow windows get rows of four or three.
        let cols: f32 = match width {
            w if w >= 760.0 => TOOLS.len().div_ceil(2).max(8) as f32,
            w if w >= 560.0 => TOOLS.len().div_ceil(3).max(5) as f32,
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
        let height = (ui.clip_rect().bottom() - top.y - 14.0).max(240.0);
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
        for (x, word) in [(lx, tr(k.input.1)), (rx, tr(k.output.1))] {
            put_said(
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
        wrapped(ui, txt(tr(k.name), 18.0, 600.0, t.ink));
        ui.add_space(4.0);
        wrapped(ui, txt(tr(k.note), 13.0, 400.0, t.ink));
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
                ui.scope(|ui| wrapped(ui, txt(tr(k.safe), 12.0, 400.0, t.muted)));
            });
        }
        ui.add_space(14.0);

        let serial = self.adb_serial();
        let (row, _) = ui.allocate_exact_size(vec2(full, HIT), egui::Sense::hover());
        let y = row.center().y;
        let word = match k.id {
            "scrcpy" | "manage" | "sell" => tr("Phone"),
            "search" => tr("Backups"),
            "import" => tr("Goes to"),
            _ => tr("Backup"),
        };
        put_said(
            ui,
            pos2(row.left(), y),
            Align2::LEFT_CENTER,
            txt(word, 12.0, 400.0, t.muted),
            f32::INFINITY,
        );
        // What it names starts at the same place for each tool, further in only for a long word.
        let label = text_width(ui, txt(word, 12.0, 400.0, t.muted)) + 10.0;
        let label = label.max(64.0);
        let at = pos2(row.left() + label, y - 10.0);
        if matches!(k.id, "scrcpy" | "manage" | "sell") {
            let name = self.adb_phone().map_or(tr("No phone yet").into(), |p| p.1);
            put_said(
                ui,
                at,
                Align2::LEFT_TOP,
                txt(&name, 13.0, 600.0, t.ink),
                full - label,
            );
        } else if matches!(k.id, "search" | "import") {
            let folder = short_path_in(
                ui,
                &self.scanned.display().to_string(),
                13.0,
                600.0,
                full - label,
            );
            put_said(
                ui,
                at,
                Align2::LEFT_TOP,
                txt(&folder, 13.0, 600.0, t.ink),
                full - label,
            );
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
                .map_or(tr("Choose a backup").to_string(), |i| options[i].clone());
            // A narrow page gives the name the whole row, with Find another under it.
            let beside = full >= 480.0;
            let find_w = text_width(ui, txt(tr("Find another…"), 13.0, 600.0, t.ink)) + 32.0;
            let find_w = find_w.max(124.0);
            let name_w = full - label - if beside { find_w + 8.0 } else { 0.0 };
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
            let end = Rect::from_min_max(pos2(row.right() - find_w, row.top()), row.max);
            let find = if beside {
                ui.scope_builder(
                    egui::UiBuilder::new()
                        .max_rect(end)
                        .layout(Layout::right_to_left(Align::Center)),
                    |ui| {
                        quiet(ui, t, tr("Find another…"), !running)
                            .on_disabled_hover_text(tr("Wait for the job to finish."))
                    },
                )
                .inner
            } else {
                quiet(ui, t, tr("Find another…"), !running)
                    .on_disabled_hover_text(tr("Wait for the job to finish."))
            };
            if find.clicked() {
                self.find_another();
            }
            if self.backups.is_empty() {
                wrapped(
                    ui,
                    txt(
                        &tf!("No backups in {} yet.", self.scanned.display()),
                        12.0,
                        400.0,
                        t.muted,
                    ),
                );
            }
        }
        ui.add_space(10.0);

        let folder = self.chosen.clone().filter(|_| !self.backups.is_empty());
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
        let picked_for = match k.id {
            "small" => &self.small_pick,
            _ => &self.free_pick,
        };
        let chosen = picked_for
            .as_ref()
            .filter(|(f, _)| Some(f) == folder.as_ref())
            .map(|(_, c)| c.clone())
            .unwrap_or_default();
        if self.tool_busy == Some(k.id) {
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(16.0));
                ui.add(
                    egui::Label::new(txt(&translate(&self.tool_status), 13.0, 600.0, t.ink)).wrap(),
                );
            });
        } else if let Some(r) = self.tool_result(k.id) {
            match r {
                Ok(m) => {
                    let m = translate(m);
                    let (head, rest) = news(&m);
                    wrapped(ui, txt(head, 18.0, 600.0, t.accent));
                    wrapped(ui, txt(rest, 13.0, 400.0, t.ink));
                }
                Err(e) => wrapped(ui, txt(&translate(e), 13.0, 400.0, t.error)),
            }
        } else {
            match k.id {
                "scrcpy" if self.scrcpy.is_none() => hint(
                    ui,
                    tr("scrcpy is not on this computer"),
                    tr(phone_backup::by_system!(
                        "Unzip it next to this app to use it from here.",
                        "Install the scrcpy package from your system's software store to use it from here."
                    )),
                ),
                "scrcpy" if serial.is_none() => {
                    hint(ui, tr("Connect the phone with USB debugging on"), "")
                }
                "scrcpy" => hint(ui, tr("Opens in its own window"), ""),
                "sell" if self.sell.is_some() => hint(ui, tr("Opens on its own page"), ""),
                "manage" | "sell" if serial.is_none() => {
                    hint(ui, tr("Connect the phone with USB debugging on"), "")
                }
                "manage" | "sell" if many => hint(
                    ui,
                    tr("More than one phone is connected"),
                    tr("Unplug the others, so only this phone is connected."),
                ),
                "manage" | "sell" => hint(ui, tr("Opens on its own page"), ""),
                "search" if self.backups.is_empty() => hint(ui, tr("There are no backups yet"), ""),
                "search" => hint(ui, tr("Opens on its own page"), ""),
                "import" => hint(
                    ui,
                    tr("Choose files, or a folder"),
                    tr("For Google Takeout, unpack the .zip first, then choose the folder."),
                ),
                _ if folder.is_none() => hint(ui, tr("Choose a backup first"), ""),
                "small" if chosen.is_empty() => hint(ui, tr("Choose the photos"), ""),
                "small" => hint(ui, &tf!("{} chosen", files(chosen.len())), ""),
                "phone" if chosen.is_empty() => hint(ui, tr("Choose what to delete"), ""),
                "phone" if serial.is_none() => hint(
                    ui,
                    &tf!("{} chosen", files(chosen.len())),
                    tr("Connect the phone with USB debugging on."),
                ),
                "phone" if many => hint(
                    ui,
                    &tf!("{} chosen", files(chosen.len())),
                    tr("Unplug the other phones first, so only the phone to free is connected."),
                ),
                "phone" => hint(
                    ui,
                    &tf!("{} chosen", files(chosen.len())),
                    tr("Their copies stay in the backup."),
                ),
                _ => {}
            }
        }
        // Worked out once a frame, for the list and its buttons.
        let mut ticked = DupesTicked::default();
        if k.id == "dupes" {
            ticked = self.dupes_list(ui, t, folder.as_deref(), running);
        }
        if k.id == "whatsapp"
            && self.tool_busy != Some(k.id)
            && let Some(f) = folder.as_deref()
        {
            self.whatsapp_form(ui, t, f, running);
        }
        if k.id == "home" {
            self.home_body(ui, t, folder.as_deref());
        }
        ui.add_space(12.0);

        ui.horizontal_wrapped(|ui| {
            if self.tool_busy == Some(k.id) {
                let stopping = self.tool_cancel.stopped();
                let label = if stopping {
                    tr("Stopping…")
                } else {
                    tr("Stop")
                };
                // Only these look at Stop; the others end on their own, so get no button.
                if crate::lifecycle::tool_can_stop(k.id) && quiet(ui, t, label, !stopping).clicked()
                {
                    self.stop_tool = true;
                }
                return;
            }
            match k.id {
                "read" => {
                    if primary(ui, t, tr("Open"), can)
                        && let Some(f) = folder.clone()
                        && !self.ask_password(&f, false)
                    {
                        let version = self.version_of(&f);
                        self.run_tool("read", move |say| {
                            say(tr("Reading the backup…").into());
                            tools::Done::Book(export::book_as_of(&f, version.as_deref()))
                        });
                    }
                }
                "photos" => {
                    let open = primary(ui, t, tr("Open"), can);
                    let today = quiet(ui, t, tr("On this day"), can).clicked();
                    if (open || today)
                        && let Some(f) = folder.clone()
                        && !self.ask_password(&f, true)
                    {
                        self.open_photos(f, today);
                    }
                }
                "search" => {
                    if primary(ui, t, tr("Open"), !running && !self.backups.is_empty()) {
                        self.open_search();
                    }
                }
                "import" => self.import_buttons(ui, t, !running),
                "dupes" => self.dupes_buttons(ui, t, folder.clone(), can, ticked),
                "home" => {
                    let ready = serial.clone().filter(|_| !many);
                    self.home_buttons(ui, t, folder.clone(), can, ready);
                }
                "manage" => {
                    if primary(ui, t, tr("Open"), !running && serial.is_some() && !many) {
                        self.open_phone_page();
                    }
                }
                "sell" => {
                    let ready = self.sell.is_some() || serial.is_some();
                    if primary(ui, t, tr("Open"), !running && ready && !many) {
                        self.open_sell_page();
                    }
                }
                "whatsapp" => self.whatsapp_buttons(ui, t, folder.clone(), can),
                "zip" => {
                    if primary(ui, t, tr("Save as .zip…"), can)
                        && let Some(f) = folder.clone()
                        && !self.ask_password(&f, false)
                    {
                        let (pw, again) = (Default::default(), Default::default());
                        let must = password::has_password(&f);
                        self.show_ask(Ask::Archive(f, pw, again, None, must));
                    }
                    if quiet(ui, t, tr("Open a .zip…"), !running).clicked() {
                        self.choose_path(
                            || {
                                rfd::FileDialog::new()
                                    .add_filter(tr("Zip archive"), &crate::jobs::endings(&["zip"]))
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
                        && primary(ui, t, tr("Open jpg folder"), true)
                    {
                        let _ = phone::start_alone(phone::explorer().arg(jpg));
                    }
                    let start = if done {
                        quiet(ui, t, tr("Convert to JPG"), can).clicked()
                    } else {
                        primary(ui, t, tr("Convert to JPG"), can)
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
                "small" => {
                    let done = matches!(self.tool_result("small"), Some(Ok(_)));
                    let made = folder.as_ref().map(|f| f.join("exports").join("small"));
                    if done
                        && let Some(small) = made.filter(|d| d.is_dir())
                        && primary(ui, t, tr("Open the folder"), true)
                    {
                        let _ = phone::start_alone(phone::explorer().arg(small));
                    }
                    if !done
                        && primary(ui, t, tr("Make small copies"), can && !chosen.is_empty())
                        && let Some(f) = folder.clone()
                        && !self.ask_password(&f, true)
                    {
                        let chosen: Vec<PathBuf> = chosen.iter().cloned().collect();
                        self.run_tool("small", move |say| {
                            tools::Done::Text(tools::small_copies(&f, &chosen, say))
                        });
                    }
                    if quiet(ui, t, tr("Choose photos…"), can).clicked()
                        && let Some(f) = folder.clone()
                    {
                        self.tool_msg.take_if(|(tool, _)| *tool == "small");
                        self.open_picker(ui.ctx(), f, PickFor::Small);
                    }
                }
                "contacts" => {
                    // Undoing leaves a message too, and there is then nothing to undo.
                    let merged = matches!(
                        self.tool_result("contacts"),
                        Some(Ok(m)) if !m.starts_with("Removed")
                    );
                    if merged && let Some(f) = &folder {
                        let data = f.join("data");
                        if primary(ui, t, tr("Undo"), can) {
                            self.unmerge(f.clone());
                        }
                        if quiet(ui, t, tr("Open folder"), true).clicked() {
                            let _ = phone::start_alone(phone::explorer().arg(&data));
                        }
                    } else if primary(ui, t, tr("Merge duplicates"), can)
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
                    if primary(ui, t, tr("Delete from phone…"), ready)
                        && let (Some(f), Some(serial)) = (folder.clone(), serial.clone())
                        && !self.ask_password(&f, true)
                    {
                        self.run_tool("phone", move |say| {
                            say(tr("Checking the files on the phone…").into());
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
                    if quiet(ui, t, tr("Choose files…"), can).clicked()
                        && let Some(f) = folder.clone()
                    {
                        self.open_picker(ui.ctx(), f, PickFor::Delete);
                    }
                }
                _ => match &self.scrcpy {
                    Some(exe) => {
                        if primary(ui, t, tr("Open scrcpy"), serial.is_some()) {
                            let mut c = Command::new(exe);
                            c.args(["-s", serial.as_deref().unwrap_or_default()]);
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
                                .map(|e| ("scrcpy", Err(tf!("scrcpy did not start: {}", e))));
                        }
                    }
                    None => {
                        ui.hyperlink_to(
                            tr("Get scrcpy on GitHub"),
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
        let mut sum = dupes_ticked(groups, &self.ticked);
        let wrapped = |ui: &mut egui::Ui, text: RichText| {
            ui.add(egui::Label::new(text).wrap());
        };
        if let Some(unread) = unread {
            wrapped(ui, txt(&translate(unread), 12.0, 400.0, t.error));
        }
        if groups.is_empty() {
            wrapped(ui, txt(tr("No duplicates found"), 18.0, 600.0, t.accent));
            return sum;
        }
        wrapped(
            ui,
            txt(
                &tf!("{} files saved more than once", count(groups.len())),
                18.0,
                600.0,
                t.accent,
            ),
        );
        wrapped(
            ui,
            txt(
                &tf!(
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
                                RichText::new(tf!(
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
        }
        // Every copy of a file ticked would delete it from the backup altogether.
        if sum.all_gone {
            wrapped(
                ui,
                txt(
                    tr("Leave at least one copy of each file unticked."),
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
            if primary(
                ui,
                t,
                tr("Delete ticked copies…"),
                can && ticked.may_delete(),
            ) && let Some(f) = &folder
            {
                // The backup they were found in, whatever is chosen when the answer comes.
                self.confirm = Some(Confirm::Copies(f.clone(), self.ticked_copies()));
            }
            quiet(ui, t, tr("Find again"), can).clicked()
        } else {
            primary(ui, t, tr("Find duplicates"), can)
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

    fn import_buttons(&mut self, ui: &mut egui::Ui, t: &Tokens, can: bool) {
        if primary(ui, t, tr("Choose files…"), can) {
            // The dialog gives many files; the first stands for them all below.
            let chosen = Arc::new(std::sync::Mutex::new(Vec::new()));
            let keep = chosen.clone();
            self.choose_path(
                move || {
                    let files = rfd::FileDialog::new()
                        .add_filter(
                            tr("Texts, calls, contacts and calendars"),
                            &crate::jobs::endings(&phone_backup::import::TAKES),
                        )
                        .pick_files()?;
                    let first = files.first().cloned();
                    *keep.lock().unwrap_or_else(|e| e.into_inner()) = files;
                    first
                },
                move |app, _| {
                    let files =
                        std::mem::take(&mut *chosen.lock().unwrap_or_else(|e| e.into_inner()));
                    app.import(files);
                },
            );
        }
        if quiet(ui, t, tr("Choose a folder…"), can).clicked() {
            self.choose_path(
                || rfd::FileDialog::new().pick_folder(),
                |app, folder| app.import(vec![folder]),
            );
        }
    }

    /// Makes a new backup of `chosen`, other apps' files or a folder of them, as a Tools job.
    fn import(&mut self, chosen: Vec<PathBuf>) {
        let into = self.scanned.clone();
        self.run_tool("import", move |say| {
            tools::Done::Imported(phone_backup::import::import(&chosen, &into, say))
        });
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
            .unwrap_or_else(|| tr("Phone backup").into());
        self.choose_path(
            move || {
                rfd::FileDialog::new()
                    .set_file_name(format!("{name}.zip"))
                    .add_filter(tr("Zip archive"), &["zip"])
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
                Err(tr("Save the archive outside the backup's own folder.").into()),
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

    /// Unpacks a zip into the backup folder as a new backup.
    /// Opens the zip file chosen: first looks, off the window's thread, whether it needs a
    /// password, which reads the file.
    fn open_zip_picked(&mut self, zip: PathBuf) {
        let asked = zip.clone();
        self.later(
            move || library::archive_has_password(&asked),
            move |app, r| match r.and_then(|r| r) {
                Ok(true) => app.show_ask(Ask::OpenArchive(zip, Default::default())),
                Ok(false) => app.open_zip(zip, None),
                Err(e) => app.tool_msg = Some(("zip", Err(e))),
            },
        );
    }

    /// The "jpg" folder Convert to JPG made in the backup `folder`, if it is there. Looked for
    /// once after the tool ended, off the window's thread, not on every frame: the drive may be
    /// slow. None while it is looked for.
    /// The WhatsApp chat backups in `folder`, looked for once, off the window's thread. None
    /// while they are looked for.
    fn wa_found(&mut self, folder: &Path) -> Option<Vec<whatsapp::Chats>> {
        match &self.wa_found {
            Some((f, found)) if f == folder => return found.clone(),
            _ => {}
        }
        self.wa_found = Some((folder.to_path_buf(), None));
        let looked = folder.to_path_buf();
        let root = looked.clone();
        self.later(
            move || {
                whatsapp::in_backup(&root)
                    .into_iter()
                    .map(|(c, _)| c)
                    .collect::<Vec<_>>()
            },
            move |app, r| {
                if let Some((f, found)) = &mut app.wa_found
                    && *f == looked
                {
                    *found = Some(r.unwrap_or_default());
                }
            },
        );
        None
    }

    /// What WhatsApp kept in the backup, and the field for the key.
    fn whatsapp_form(&mut self, ui: &mut egui::Ui, t: &Tokens, folder: &Path, running: bool) {
        let wrapped = |ui: &mut egui::Ui, text: RichText| {
            ui.add(egui::Label::new(text).wrap());
        };
        let Some(found) = self.wa_found(folder) else {
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(14.0));
                ui.label(txt(
                    tr("Looking for WhatsApp's chat backup…"),
                    12.0,
                    400.0,
                    t.muted,
                ));
            });
            return;
        };
        if found.is_empty() {
            wrapped(ui, txt(tr(WA_NONE), 13.0, 600.0, t.ink));
            wrapped(ui, txt(tr(WA_HOW), 12.0, 400.0, t.muted));
            return;
        }
        if !found.iter().any(|c| c.app == self.wa_app)
            && let Some(first) = found.first()
        {
            self.wa_app = first.app;
        }
        for chats in &found {
            if found.len() > 1 {
                ui.radio_value(&mut self.wa_app, chats.app, chats.app.name());
            }
            wrapped(ui, txt(&translate(&chats.words()), 12.0, 400.0, t.muted));
        }
        let chosen = found.iter().find(|c| c.app == self.wa_app);
        if chosen.is_some_and(|c| !c.lock.readable()) {
            ui.add_space(6.0);
            wrapped(ui, txt(tr(WA_TURN_ON), 12.0, 400.0, t.ink));
            return;
        }
        ui.add_space(8.0);
        ui.label(txt(tr("64-digit key"), 12.0, 400.0, t.muted));
        ui.add_enabled(
            !running,
            egui::TextEdit::singleline(&mut *self.wa_key)
                .password(true)
                .hint_text(tr("Spaces between groups are fine"))
                .desired_width(ui.available_width().min(520.0)),
        );
    }

    /// Save chats as web pages, and once saved, open them.
    fn whatsapp_buttons(
        &mut self,
        ui: &mut egui::Ui,
        t: &Tokens,
        folder: Option<PathBuf>,
        can: bool,
    ) {
        let app = self.wa_app;
        let readable = self
            .wa_found
            .as_ref()
            .filter(|(f, _)| Some(f) == folder.as_ref())
            .and_then(|(_, found)| found.as_ref())
            .is_some_and(|found| found.iter().any(|c| c.app == app && c.lock.readable()));
        if matches!(self.tool_result("whatsapp"), Some(Ok(_)))
            && let Some(f) = &folder
            && primary(ui, t, tr("Open chats"), true)
        {
            let index = f.join(export::EXPORTS).join(app.slug()).join("index.html");
            let _ = phone::start_alone(phone::explorer().arg(index));
        }
        let ready = can && readable && !self.wa_key.trim().is_empty();
        let saved = matches!(self.tool_result("whatsapp"), Some(Ok(_)));
        let read = if saved {
            quiet(ui, t, tr("Read here"), ready).clicked()
        } else {
            primary(ui, t, tr("Read here"), ready)
        };
        let save = quiet(ui, t, tr("Save as web pages"), ready).clicked();
        if (read || save)
            && let Some(f) = folder
            && !self.ask_password(&f, true)
        {
            match whatsapp::Key::parse(&self.wa_key) {
                Err(e) => self.tool_msg = Some(("whatsapp", Err(e))),
                Ok(key) => {
                    self.wa_key = Default::default();
                    self.run_tool("whatsapp", move |say| {
                        say(tr("Opening the chat backup…").into());
                        if read {
                            tools::Done::Book(whatsapp::chats_book(&f, app, &key))
                        } else {
                            tools::Done::Text(whatsapp::save_chats(&f, app, &key))
                        }
                    });
                }
            }
        }
    }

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

    pub(crate) fn open_zip(&mut self, zip: PathBuf, password: Option<zeroize::Zeroizing<String>>) {
        let dest = self.dest.clone();
        self.run_tool("zip", move |say| {
            let stop = job::stopped;
            let _ = fs::create_dir_all(&dest);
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
        if !self.stop_tool {
            return;
        }
        // The tool may end while this is being asked: nothing is left to stop.
        let Some((title, body)) = self.tool_busy.and_then(stop_words) else {
            self.stop_tool = false;
            return;
        };
        if let Some(yes) = confirm(ctx, title, tr("Stop"), tr("Keep going"), true, |ui| {
            ui.add(egui::Label::new(body).wrap());
        }) {
            if yes {
                self.tool_cancel.stop();
            }
            self.stop_tool = false;
        }
    }

    /// Asks before a tool deletes anything; Esc or a click outside keeps the files.
    pub(crate) fn confirm_dialog(&mut self, ctx: &egui::Context) {
        let Some(c) = &self.confirm else { return };
        let (title, body, yes) = match c {
            Confirm::Copies(_, list) => (
                tf!("Delete {} from the backup?", files(list.len())),
                tf!(
                    "This frees {} on this computer. One copy of each file stays in the backup. While the phone still has these files, the next backup copies them again.",
                    size(
                        list.iter()
                            .map(|(_, n, _)| *n)
                            .sum::<phone_backup::disk::Bytes>()
                            .0
                    )
                ),
                tf!("Delete {}", files(list.len())),
            ),
            Confirm::Phone(_, _, list, left) => {
                let mut body = tf!(
                    "This frees {} on the phone. Their copies in the backup are exactly the same and stay on this computer. Deleted files cannot be brought back on the phone except by restoring them.",
                    size(
                        list.iter()
                            .map(|(_, n, _, _)| *n)
                            .sum::<phone_backup::disk::Bytes>()
                            .0
                    )
                );
                if *left > 0 {
                    body += &tf!(
                        " {} chosen are left alone: they are not on the phone or differ from the backup.",
                        files(*left)
                    );
                }
                (
                    tf!("Delete {} from the phone?", files(list.len())),
                    body,
                    tf!("Delete {}", files(list.len())),
                )
            }
        };
        let Some(yes) = confirm(ctx, &title, &yes, tr("Keep them"), true, |ui| {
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
                    Err(tr("Another phone was connected, so nothing was deleted. Unplug the other phones and try again.").into()),
                ));
            }
            Confirm::Phone(serial, folder, list, _) if yes => {
                self.free_pick = None;
                self.run_tool("phone", move |say| {
                    say(tr("Deleting from the phone…").into());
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

/// What Stop asks while `tool` runs: the question, and what stopping leaves. None for a tool that
/// has no Stop.
fn stop_words(tool: &str) -> Option<(&'static str, &'static str)> {
    Some(match tool {
        "dupes" => (
            tr("Stop looking for copies?"),
            tr("Nothing in the backup has changed."),
        ),
        "photos" => (
            tr("Stop looking for photos?"),
            tr("The backup is only read, so nothing changes."),
        ),
        "search" => (tr("Stop searching?"), tr("What was found so far is shown.")),
        "import" => (
            tr("Stop the import?"),
            tr("The backup it was making is removed. Your files stay as they are."),
        ),
        "heic" => (
            tr("Stop making JPG copies?"),
            tr("Copies made so far are kept. The HEIC photos are not changed."),
        ),
        "small" => (
            tr("Stop making small copies?"),
            tr("Copies made so far are kept. Your photos are not changed."),
        ),
        "phone" => (
            tr("Stop freeing up space?"),
            tr(
                "Nothing more is deleted. Files already deleted from the phone stay deleted, and the rest stay on the phone.",
            ),
        ),
        "manage" => (
            tr("Stop?"),
            tr(
                "What was already copied, moved or deleted stays that way. The rest is left as it is.",
            ),
        ),
        "home" => (
            tr("Stop?"),
            tr(
                "Icons already moved stay where they are now. The phone's own layout from before is kept, to put back.",
            ),
        ),
        "zip" => (
            tr("Stop?"),
            tr("Nothing is kept from the part done so far. The backup is not changed."),
        ),
        _ => return None,
    })
}

/// What the ticks on the duplicate list come to.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct DupesTicked {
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

/// What the WhatsApp tool says about a backup without WhatsApp's chat backup.
const WA_NONE: &str = msg!("No WhatsApp chat backup in this backup");
const WA_HOW: &str = msg!(
    "In WhatsApp on the phone, open Settings, Chats, Chat backup and tap Back up. Then back up the phone here again."
);
/// For a chat backup whose key stays inside WhatsApp.
const WA_TURN_ON: &str = msg!(
    "This chat backup is not end-to-end encrypted, so its key stays inside WhatsApp on the phone. In WhatsApp, open Settings, Chats, Chat backup and turn on End-to-end encrypted backup with a 64-digit key. Back up, then back up the phone here again."
);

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
    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, !locked, on, tr(k.name)));
    described(&r, tr(k.short));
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
        txt(tr(k.short), 12.0, weight, t.ink),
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
    fn whatsapp_chat_backups_are_looked_for_once_per_backup() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir
            .path()
            .join("files/Android/media/com.whatsapp.w4b/WhatsApp Business/Databases");
        fs::create_dir_all(&db).unwrap();
        fs::write(db.join("msgstore.db.crypt15"), "sealed").unwrap();
        let mut app = crate::App::with(
            egui::Context::default(),
            crate::prefs::Prefs::from_kv(|_| None, std::env::temp_dir()),
        );

        assert!(app.wa_found(dir.path()).is_none(), "still looking");
        let done = app.rx.recv_timeout(Duration::from_secs(30)).unwrap();
        app.on_event(done);
        let found = app.wa_found(dir.path()).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].app, whatsapp::App::Business);
        assert!(found[0].lock.readable());

        fs::remove_file(db.join("msgstore.db.crypt15")).unwrap();
        assert_eq!(app.wa_found(dir.path()).map(|f| f.len()), Some(1));
        assert!(app.rx.try_recv().is_err());
    }

    #[test]
    fn the_whatsapp_key_is_forgotten_when_another_backup_is_chosen() {
        let mut app = crate::App::with(
            egui::Context::default(),
            crate::prefs::Prefs::from_kv(|_| None, std::env::temp_dir()),
        );
        app.choose(Some(PathBuf::from("Pixel_1")));
        app.wa_key.push_str("0123 4567");

        app.choose(Some(PathBuf::from("Pixel_1")));
        assert_eq!(app.wa_key.as_str(), "0123 4567", "same backup, key kept");

        app.choose(Some(PathBuf::from("Pixel_2")));
        assert!(app.wa_key.is_empty());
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

    #[test]
    fn stop_asks_about_every_tool_that_can_stop() {
        for k in &TOOLS {
            let can = crate::lifecycle::tool_can_stop(k.id);
            assert_eq!(stop_words(k.id).is_some(), can, "{}", k.id);
        }
    }

    #[test]
    fn a_message_of_one_sentence_is_all_news() {
        assert_eq!(news("Converted 2 photos."), ("Converted 2 photos", ""));
    }
}
