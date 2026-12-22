//! The Phone page, opened from Tools: the connected phone's files, apps and storage, managed from
//! this computer. Every change runs as a Tools job, so nothing else uses the phone meanwhile.

use super::people_tab::PeopleTab;
use super::read_page::{ROW, pick_row};
use super::space_tab::SpaceTab;
use super::texts_tab::TextsTab;
use crate::*;
use phone_backup::manage::{self, AppInfo, Item, Room, Tree};
use std::sync::Mutex;

/// What the Phone page shows.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum PhoneTab {
    #[default]
    Files,
    Space,
    Apps,
    Contacts,
    Messages,
}

/// A folder's items with their dates, kept with the folder and the change they were made for.
struct Shown {
    dir: String,
    changes: u64,
    items: Vec<(Item, String)>,
}

/// The Phone page's state: what was read of the phone, and what is chosen or being typed.
#[derive(Default)]
pub(crate) struct Manage {
    /// The phone it is about: its serial and model.
    pub(crate) phone: Option<(String, String)>,
    pub(crate) tab: PhoneTab,
    /// The listing, shared with the job that changes it. None until read.
    tree: Arc<Mutex<Option<Tree>>>,
    /// The room the phone says it has, read with the listing.
    room: Arc<Mutex<Option<Room>>>,
    /// What the Space tab shows and what is chosen there.
    pub(crate) space: SpaceTab,
    pub(crate) people: PeopleTab,
    pub(crate) texts: TextsTab,
    /// The folder shown.
    pub(super) dir: String,
    /// The folder's items with their dates, made when the folder or the tree changes.
    shown: Option<Shown>,
    /// Bumped by each change to the tree, so `shown` is made again.
    pub(super) changes: Arc<AtomicU64>,
    pub(super) picked: BTreeSet<String>,
    /// Items chosen to move, picked up in their folder and put down in another.
    moving: Vec<String>,
    /// The name being typed: for a rename (the item's path) or a new folder (None).
    naming: Option<(Option<String>, String)>,
    /// Chosen items waiting for the second click that deletes them.
    pub(super) deleting: Option<Vec<String>>,
    pub(crate) apps: Option<Vec<AppInfo>>,
    /// Show the system's apps too.
    system: bool,
    /// An app waiting for the second click that removes it, and whether its data stays.
    removing: Option<(String, bool)>,
    filter: String,
}

impl Manage {
    /// Starts over for the phone `serial` of `model`: nothing read yet.
    fn for_phone(serial: String, model: String) -> Self {
        Manage {
            phone: Some((serial, model)),
            ..Manage::default()
        }
    }

    pub(super) fn tree(&self) -> std::sync::MutexGuard<'_, Option<Tree>> {
        self.tree.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(super) fn room(&self) -> Room {
        let room = self.room.lock().unwrap_or_else(|e| e.into_inner());
        room.clone().unwrap_or_default()
    }

    /// Shows `tree` and `room` as if they had just been read.
    #[cfg(any(debug_assertions, test))]
    pub(crate) fn hold(&mut self, tree: Tree, room: Room) {
        *self.tree() = Some(tree);
        *self.room.lock().unwrap_or_else(|e| e.into_inner()) = Some(room);
        self.changes.fetch_add(1, Ordering::Relaxed);
    }
}

/// A count of bytes in words, empty for nothing.
fn size_or_none(bytes: u64) -> String {
    match bytes {
        0 => String::new(),
        b => size(b),
    }
}

impl App {
    /// Opens the Phone page for the connected phone, reading its files when it is a new one.
    pub(crate) fn open_phone_page(&mut self) {
        let tab = self.manage.tab;
        if self.show_phone(tab) {
            self.read_unread_files();
        }
    }

    /// Goes to the Phone page's `tab` for the connected phone, starting over when it is a new
    /// one. False with no phone.
    pub(super) fn show_phone(&mut self, tab: PhoneTab) -> bool {
        let Some((serial, model)) = self.adb_phone() else {
            return false;
        };
        if self.manage.phone.as_ref().map(|p| &p.0) != Some(&serial) {
            self.manage = Manage::for_phone(serial, model);
        }
        self.manage.tab = tab;
        self.go(Tab::Phone);
        true
    }

    /// Reads the phone's files for the tabs that show them, unless they were read.
    fn read_unread_files(&mut self) {
        let shown = matches!(self.manage.tab, PhoneTab::Files | PhoneTab::Space);
        if shown && self.manage.tree().is_none() && !self.running() {
            self.read_phone();
        }
    }

    /// Reads the phone's files, and its apps, as a Tools job.
    pub(super) fn read_phone(&mut self) {
        let Some((serial, _)) = self.manage.phone.clone() else {
            return;
        };
        let (tree, changes) = (self.manage.tree.clone(), self.manage.changes.clone());
        let room = self.manage.room.clone();
        let apps_tab = self.manage.tab == PhoneTab::Apps;
        self.manage.apps = None;
        self.run_tool("manage", move |say| {
            let phone = phone::AdbDevice::new(serial.as_str());
            say(tr("Reading the phone's files…").into());
            let read = Tree::read(&phone);
            let r = read.map(|t| {
                *room.lock().unwrap_or_else(|e| e.into_inner()) = Some(Room::read(&phone, &t));
                *tree.lock().unwrap_or_else(|e| e.into_inner()) = Some(t);
                changes.fetch_add(1, Ordering::Relaxed);
            });
            match (r, apps_tab) {
                (Err(e), _) => tools::Done::Text(Err(e.into())),
                (Ok(()), true) => {
                    say(tr("Reading the phone's apps…").into());
                    tools::Done::Apps(manage::list_apps(&phone))
                }
                (Ok(()), false) => tools::Done::Listed,
            }
        });
    }

    /// Runs `work` on the phone's tree as a Tools job; what it says is shown after.
    pub(super) fn change_phone(
        &mut self,
        work: impl FnOnce(&dyn phone::Device, &mut Tree, &dyn Fn(String)) -> Result<String, String>
        + Send
        + 'static,
    ) {
        let Some((serial, _)) = self.manage.phone.clone() else {
            return;
        };
        let (tree, changes) = (self.manage.tree.clone(), self.manage.changes.clone());
        let room = self.manage.room.clone();
        self.manage.picked.clear();
        self.manage.space.chosen.clear();
        self.run_tool("manage", move |say| {
            let phone = phone::AdbDevice::new(serial.as_str());
            let mut held = tree.lock().unwrap_or_else(|e| e.into_inner());
            let Some(t) = held.as_mut() else {
                return tools::Done::Text(Err(tr("The phone's files were not read yet.")
                    .to_string()
                    .into()));
            };
            let r = work(&phone, t, say);
            let now = Room::read(&phone, t);
            drop(held);
            *room.lock().unwrap_or_else(|e| e.into_inner()) = Some(now);
            changes.fetch_add(1, Ordering::Relaxed);
            tools::Done::Text(r.map_err(Into::into))
        });
    }

    /// The Phone page.
    pub(crate) fn phone_page(&mut self, ui: &mut egui::Ui, t: &Tokens) {
        let (mut back, mut sell) = (false, false);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            back = ui.link(tr("Tools")).clicked();
            ui.label(RichText::new("›").color(t.muted));
            let model = self
                .manage
                .phone
                .as_ref()
                .map_or(tr("Phone"), |p| p.1.as_str());
            ui.add(egui::Label::new(model).truncate());
        });
        if back {
            self.go(Tab::Tools);
            return;
        }
        // The phone it was opened for is gone, or another took its place.
        let here = self.adb_phone().map(|p| p.0);
        if here.as_ref() != self.manage.phone.as_ref().map(|p| &p.0) {
            ui.add_space(12.0);
            ui.label(txt(
                tr("The phone was unplugged. Plug it in with USB debugging on, then open it again from Tools."),
                13.0,
                400.0,
                t.error,
            ));
            return;
        }
        ui.horizontal(|ui| {
            if !self.running() {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    sell = ui.link(tr("Selling this phone?")).clicked();
                });
            }
        });
        if sell {
            self.open_sell_page();
            return;
        }
        ui.horizontal(|ui| {
            for (tab, label) in [
                (PhoneTab::Files, tr("Files")),
                (PhoneTab::Space, tr("Space")),
                (PhoneTab::Apps, tr("Apps")),
                (PhoneTab::Contacts, tr("Contacts")),
                (PhoneTab::Messages, tr("Messages")),
            ] {
                if ui.selectable_label(self.manage.tab == tab, label).clicked() {
                    self.manage.tab = tab;
                    self.manage.deleting = None;
                    if tab == PhoneTab::Apps && self.manage.apps.is_none() && !self.running() {
                        self.read_apps();
                    }
                    self.read_unread_files();
                }
            }
        });
        let busy = self.tool_busy == Some("manage");
        if busy {
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(16.0));
                ui.add(
                    egui::Label::new(txt(&translate(&self.tool_status), 13.0, 600.0, t.ink)).wrap(),
                );
                let stopping = self.tool_cancel.stopped();
                let label = if stopping {
                    tr("Stopping…")
                } else {
                    tr("Stop")
                };
                if quiet(ui, t, label, !stopping).clicked() {
                    self.stop_tool = true;
                }
            });
        } else if let Some(r) = self.tool_result("manage") {
            let (said, color) = match r {
                Ok(m) => (m.clone(), t.accent),
                Err(e) => (e.clone(), t.error),
            };
            ui.add(egui::Label::new(txt(&translate(&said), 13.0, 400.0, color)).wrap());
        }
        ui.add_space(6.0);
        match self.manage.tab {
            PhoneTab::Files => self.phone_files(ui, t, busy),
            PhoneTab::Space => self.phone_space(ui, t, busy),
            PhoneTab::Apps => self.phone_apps(ui, t, busy),
            PhoneTab::Contacts => self.phone_people(ui, t, busy),
            PhoneTab::Messages => self.phone_texts(ui, t, busy),
        }
    }

    /// The Files tab.
    fn phone_files(&mut self, ui: &mut egui::Ui, t: &Tokens, busy: bool) {
        let roots: Vec<String> = match self.manage.tree().as_ref() {
            Some(tree) => tree.roots().to_vec(),
            None => return,
        };
        if self.manage.dir.is_empty() {
            self.manage.dir = roots[0].clone();
        }
        let can = !busy && !self.running();
        // Where it is: the storage, then each folder down, each one click back up.
        ui.horizontal_wrapped(|ui| {
            for (i, root) in roots.iter().enumerate() {
                let name = if i == 0 {
                    tr("Phone").to_string()
                } else {
                    tf!("SD card {}", i)
                };
                if ui
                    .selectable_label(self.manage.dir.starts_with(root.as_str()), name)
                    .clicked()
                {
                    self.manage.dir = root.clone();
                    self.manage.picked.clear();
                }
            }
            ui.label(RichText::new("·").color(t.muted));
            let root = roots
                .iter()
                .find(|r| self.manage.dir.starts_with(r.as_str()))
                .cloned()
                .unwrap_or_default();
            let mut at = root.clone();
            let rest = self.manage.dir[root.len()..].to_string();
            for part in rest.split('/').filter(|p| !p.is_empty()) {
                at = format!("{at}/{part}");
                ui.label(RichText::new("›").color(t.muted));
                if ui.link(part).clicked() {
                    self.manage.dir = at.clone();
                    self.manage.picked.clear();
                }
            }
            if quiet(ui, t, tr("Refresh"), can).clicked() {
                self.read_phone();
            }
        });
        self.file_actions(ui, t, can);
        // Files dropped on the window go into the folder shown.
        let dropped: Vec<PathBuf> = ui.ctx().input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .collect()
        });
        if !dropped.is_empty() && can {
            self.add_to_phone(dropped);
        }
        self.file_list(ui, t, can);
    }

    /// The buttons over the list, and the name or delete waiting for an answer.
    fn file_actions(&mut self, ui: &mut egui::Ui, t: &Tokens, can: bool) {
        let dir = self.manage.dir.clone();
        let picked: Vec<String> = self.manage.picked.iter().cloned().collect();
        let refused = self
            .manage
            .tree()
            .as_ref()
            .and_then(|tree| tree.refused(&format!("{dir}/x")));
        if let Some(why) = refused {
            ui.label(RichText::new(translate(why)).color(t.muted));
        }
        let writable = refused.is_none();
        if let Some((path, mut name)) = self.manage.naming.clone() {
            let mut done = None;
            ui.horizontal(|ui| {
                let field = ui.add(egui::TextEdit::singleline(&mut name).desired_width(260.0));
                let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                let word = if path.is_some() {
                    tr("Rename")
                } else {
                    tr("Make folder")
                };
                if primary(ui, t, word, can && manage::check_name(&name).is_ok()) || (enter && can)
                {
                    done = Some(true);
                }
                if quiet(ui, t, tr("Cancel"), true).clicked() {
                    done = Some(false);
                }
            });
            self.manage.naming = Some((path.clone(), name.clone()));
            match done {
                Some(true) => {
                    self.manage.naming = None;
                    match path {
                        Some(p) => self.change_phone(move |phone, tree, _| {
                            manage::rename(phone, tree, &p, &name).map(|to| {
                                tf!("Renamed to {}.", to.rsplit('/').next().unwrap_or(&to))
                            })
                        }),
                        None => self.change_phone(move |phone, tree, _| {
                            manage::new_folder(phone, tree, &dir, &name)
                                .map(|_| tf!("Made the folder {}.", name))
                        }),
                    }
                }
                Some(false) => self.manage.naming = None,
                None => {}
            }
            return;
        }
        if self.delete_question(ui, t, can) {
            return;
        }
        ui.horizontal_wrapped(|ui| {
            if quiet(
                ui,
                t,
                &tf!(
                    "Copy {} to {}…",
                    count(picked.len()),
                    phone_backup::this_pc!()
                ),
                can && !picked.is_empty(),
            )
            .clicked()
            {
                self.copy_to_computer(picked.clone());
            }
            if quiet(ui, t, tr("Add files…"), can && writable).clicked() {
                let chosen = Arc::new(Mutex::new(Vec::new()));
                let keep = chosen.clone();
                self.choose_path(
                    move || {
                        // The dialog gives many files; the first stands for them all below.
                        let files = rfd::FileDialog::new().pick_files()?;
                        let first = files.first().cloned();
                        *keep.lock().unwrap_or_else(|e| e.into_inner()) = files;
                        first
                    },
                    move |app, _| {
                        let files =
                            std::mem::take(&mut *chosen.lock().unwrap_or_else(|e| e.into_inner()));
                        app.add_to_phone(files);
                    },
                );
            }
            if quiet(ui, t, tr("Add folder…"), can && writable).clicked() {
                self.choose_path(
                    || rfd::FileDialog::new().pick_folder(),
                    |app, folder| app.add_to_phone(vec![folder]),
                );
            }
            if quiet(ui, t, tr("New folder"), can && writable).clicked() {
                self.manage.naming = Some((None, String::new()));
            }
            if quiet(ui, t, tr("Rename"), can && picked.len() == 1).clicked() {
                let name = picked[0].rsplit('/').next().unwrap_or_default().to_string();
                self.manage.naming = Some((Some(picked[0].clone()), name));
            }
            if self.manage.moving.is_empty() {
                if quiet(ui, t, tr("Move…"), can && !picked.is_empty()).clicked() {
                    self.manage.moving = picked.clone();
                    self.manage.picked.clear();
                }
            } else {
                let what = count(self.manage.moving.len());
                if primary(ui, t, &tf!("Move {} here", what), can && writable) {
                    let (moving, to) = (std::mem::take(&mut self.manage.moving), dir.clone());
                    self.change_phone(move |phone, tree, _| {
                        manage::move_into(phone, tree, &moving, &to)
                            .map(|n| tf!("Moved {}.", count(n)))
                    });
                }
                if quiet(ui, t, tr("Cancel move"), true).clicked() {
                    self.manage.moving.clear();
                }
            }
            if quiet(ui, t, tr("Delete…"), can && !picked.is_empty()).clicked() {
                self.manage.deleting = Some(picked.clone());
            }
        });
        if !self.manage.moving.is_empty() {
            ui.label(
                RichText::new(tr("Open the folder to move them to, then press Move here."))
                    .color(t.muted),
            );
        }
    }

    /// The chosen items waiting for the second click that deletes them, with its buttons. False
    /// when none are.
    pub(super) fn delete_question(&mut self, ui: &mut egui::Ui, t: &Tokens, can: bool) -> bool {
        let Some(gone) = self.manage.deleting.clone() else {
            return false;
        };
        let in_all: usize = self
            .manage
            .tree()
            .as_ref()
            .map_or(0, |tree| tree.files_of(&gone).len());
        let names: Vec<&str> = gone
            .iter()
            .map(|p| p.rsplit('/').next().unwrap_or(p))
            .collect();
        let shown = names.iter().take(8).copied().collect::<Vec<_>>().join(", ");
        let more = names.len().saturating_sub(8);
        let mut said = tf!("Delete {}", shown);
        if more > 0 {
            said += &tf!(" and {} more", more);
        }
        said += &tf!(
            " from the phone: {} in all. They do not go to a bin.",
            files(in_all)
        );
        ui.add(egui::Label::new(txt(&said, 13.0, 600.0, t.error)).wrap());
        ui.horizontal(|ui| {
            if primary(ui, t, tr("Delete from the phone"), can) {
                self.manage.deleting = None;
                self.change_phone(move |phone, tree, _| {
                    manage::delete(phone, tree, &gone).map(|n| tf!("Deleted {}.", count(n)))
                });
            }
            if quiet(ui, t, tr("Cancel"), true).clicked() {
                self.manage.deleting = None;
            }
        });
        true
    }

    /// The folder's items: a tick, the name (a folder opens on a click), size and date.
    fn file_list(&mut self, ui: &mut egui::Ui, t: &Tokens, can: bool) {
        let changes = self.manage.changes.load(Ordering::Relaxed);
        let stale = self
            .manage
            .shown
            .as_ref()
            .is_none_or(|s| s.dir != self.manage.dir || s.changes != changes);
        if stale {
            let items = self
                .manage
                .tree()
                .as_ref()
                .map_or_else(Vec::new, |tree| tree.items(&self.manage.dir));
            let times: Vec<i64> = items.iter().map(|i| i.mtime).collect();
            self.manage.shown = Some(Shown {
                dir: self.manage.dir.clone(),
                changes,
                items: items.into_iter().zip(manage::dates(&times)).collect(),
            });
        }
        let Some(Shown { items: shown, .. }) = &self.manage.shown else {
            return;
        };
        if shown.is_empty() {
            ui.label(tr("This folder is empty."));
            return;
        }
        let mut open = None;
        let mut flip = Vec::new();
        let row = ui.spacing().interact_size.y;
        egui::ScrollArea::vertical().auto_shrink(false).show_rows(
            ui,
            row,
            shown.len(),
            |ui, range| {
                for (item, date) in &shown[range] {
                    ui.horizontal(|ui| {
                        ui.set_height(row);
                        let mut on = self.manage.picked.contains(&item.path);
                        if ui
                            .add_enabled(can, egui::Checkbox::without_text(&mut on))
                            .changed()
                        {
                            flip.push(item.path.clone());
                        }
                        let icon = if item.folder { "\u{E8B7}" } else { "\u{E8A5}" };
                        ui.label(
                            RichText::new(icon)
                                .family(egui::FontFamily::Name("icons".into()))
                                .color(t.muted),
                        );
                        let name = ui.add(
                            egui::Label::new(&item.name)
                                .truncate()
                                .sense(egui::Sense::click()),
                        );
                        if item.folder && name.clicked() {
                            open = Some(item.path.clone());
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(RichText::new(date).color(t.muted));
                            let what = match item.folder {
                                true => {
                                    format!("{} · {}", files(item.files), size_or_none(item.size))
                                }
                                false => size_or_none(item.size),
                            };
                            ui.label(RichText::new(what).color(t.muted));
                        });
                    });
                }
            },
        );
        for path in flip {
            if !self.manage.picked.remove(&path) {
                self.manage.picked.insert(path);
            }
        }
        if let Some(dir) = open {
            self.manage.dir = dir;
            self.manage.picked.clear();
        }
    }

    /// Asks for a folder on this computer, then copies `picked` (files and folders of the folder
    /// shown) there.
    fn copy_to_computer(&mut self, picked: Vec<String>) {
        let base = self.manage.dir.clone();
        self.choose_path(
            || rfd::FileDialog::new().pick_folder(),
            move |app, to| {
                let files = app
                    .manage
                    .tree()
                    .as_ref()
                    .map_or_else(Vec::new, |tree| tree.files_of(&picked));
                let shown = to.display().to_string();
                app.change_phone(move |phone, _, say| {
                    let report = |m: job::Msg| {
                        if let job::Msg::Progress { done, total, now } = m {
                            say(tf!("Copying {} of {}: {}", done + 1, total, now));
                        }
                    };
                    let done = manage::copy_to_pc(phone, &files, &base, &to, &report);
                    match done.copied {
                        0 if !done.failed.is_empty() => Err(done.words(&shown)),
                        _ => Ok(done.words(&shown)),
                    }
                });
            },
        );
    }

    /// Copies `locals` from this computer into the folder shown.
    fn add_to_phone(&mut self, locals: Vec<PathBuf>) {
        if locals.is_empty() {
            return;
        }
        let dir = self.manage.dir.clone();
        self.change_phone(move |phone, tree, say| {
            let report = |m: job::Msg| {
                if let job::Msg::Progress { done, total, now } = m {
                    say(tf!("Copying {} of {}: {}", done + 1, total, now));
                }
            };
            let done = manage::copy_to_phone(phone, tree, &locals, &dir, &report)?;
            match done.copied {
                0 if !done.failed.is_empty() => Err(done.words(tr("the phone"))),
                _ => Ok(done.words(tr("the phone"))),
            }
        });
    }

    /// The part of the Phone page on screen has a search box.
    pub(crate) fn phone_searchable(&self) -> bool {
        match self.manage.tab {
            PhoneTab::Files | PhoneTab::Space => false,
            PhoneTab::Apps => self.manage.apps.is_some(),
            PhoneTab::Contacts => self.manage.people.searchable(),
            PhoneTab::Messages => self.manage.texts.searchable(),
        }
    }

    /// Reads again what the Phone page shows, as its Refresh does.
    pub(crate) fn refresh_phone(&mut self) {
        match self.manage.tab {
            PhoneTab::Files | PhoneTab::Space => self.read_phone(),
            PhoneTab::Apps => self.read_apps(),
            PhoneTab::Contacts => self.read_people(),
            PhoneTab::Messages => self.read_texts(),
        }
    }

    /// Reads the phone's apps as a Tools job.
    fn read_apps(&mut self) {
        let Some((serial, _)) = self.manage.phone.clone() else {
            return;
        };
        self.run_tool("manage", move |say| {
            say(tr("Reading the phone's apps…").into());
            tools::Done::Apps(manage::list_apps(&phone::AdbDevice::new(serial.as_str())))
        });
    }

    /// Runs `work` on one app as a Tools job, then reads the apps again.
    fn change_app(
        &mut self,
        work: impl FnOnce(&dyn phone::Device, &dyn Fn(String)) -> Result<String, String>
        + Send
        + 'static,
    ) {
        let Some((serial, _)) = self.manage.phone.clone() else {
            return;
        };
        self.run_tool("manage", move |say| {
            let phone = phone::AdbDevice::new(serial.as_str());
            match work(&phone, say) {
                Err(e) => tools::Done::Text(Err(e.into())),
                Ok(said) => {
                    say(said.clone());
                    tools::Done::AppsSaid(said, manage::list_apps(&phone))
                }
            }
        });
    }

    /// The Apps tab.
    fn phone_apps(&mut self, ui: &mut egui::Ui, t: &Tokens, busy: bool) {
        let can = !busy && !self.running();
        ui.horizontal_wrapped(|ui| {
            if quiet(ui, t, tr("Install…"), can).clicked() {
                self.choose_path(
                    || {
                        rfd::FileDialog::new()
                            .add_filter(
                                tr("App installers"),
                                &crate::jobs::endings(manage::INSTALLABLE),
                            )
                            .pick_file()
                    },
                    |app, file| {
                        app.change_app(move |phone, say| {
                            manage::install(phone, &file, &|m| {
                                if let job::Msg::Status(s) = m {
                                    say(s);
                                }
                            })
                        });
                    },
                );
            }
            if quiet(ui, t, tr("Install a folder of split installers…"), can).clicked() {
                self.choose_path(
                    || rfd::FileDialog::new().pick_folder(),
                    |app, folder| {
                        app.change_app(move |phone, _| manage::install(phone, &folder, &|_| {}))
                    },
                );
            }
            ui.checkbox(&mut self.manage.system, tr("Show the system's apps"));
            if quiet(ui, t, tr("Refresh"), can).clicked() {
                self.read_apps();
            }
        });
        ui.label(
            RichText::new(tr(manage::NO_CACHE_CLEARING))
                .color(t.muted)
                .small(),
        );
        ui.add(
            egui::TextEdit::singleline(&mut self.manage.filter)
                .id(egui::Id::unique(FIND_BOX))
                .hint_text(tr("Search apps"))
                .desired_width(f32::INFINITY),
        );
        if let Some((pkg, keep)) = self.manage.removing.clone() {
            ui.add(
                egui::Label::new(txt(
                    &tf!("Remove {} from the phone?", pkg),
                    13.0,
                    600.0,
                    t.error,
                ))
                .wrap(),
            );
            let mut keep_now = keep;
            ui.checkbox(
                &mut keep_now,
                tr("Keep its data on the phone, so installing it again brings it back"),
            );
            ui.horizontal(|ui| {
                if primary(ui, t, tr("Remove"), can) {
                    self.manage.removing = None;
                    let p = pkg.clone();
                    self.change_app(move |phone, _| {
                        manage::uninstall(phone, &p, keep_now).map(|()| tf!("Removed {}.", p))
                    });
                }
                if quiet(ui, t, tr("Cancel"), true).clicked() {
                    self.manage.removing = None;
                }
            });
            if self.manage.removing.is_some() {
                self.manage.removing = Some((pkg, keep_now));
            }
            return;
        }
        let Some(apps) = self.manage.apps.clone() else {
            return;
        };
        let words = self.manage.filter.to_lowercase();
        let shown: Vec<&AppInfo> = apps
            .iter()
            .filter(|a| {
                (self.manage.system || !a.system) && a.package.to_lowercase().contains(&words)
            })
            .collect();
        if shown.is_empty() {
            ui.label(tr("No app matches."));
            return;
        }
        let row = ui.spacing().interact_size.y;
        egui::ScrollArea::vertical().auto_shrink(false).show_rows(
            ui,
            row,
            shown.len(),
            |ui, range| {
                for app in &shown[range] {
                    ui.horizontal(|ui| {
                        ui.set_height(row);
                        let mut name = app.package.clone();
                        if let Some(v) = &app.version {
                            name += &format!("  {v}");
                        }
                        let tag = match (app.system, app.off) {
                            (_, true) => tr("(off)"),
                            (true, false) => tr("(system)"),
                            _ => "",
                        };
                        ui.add(egui::Label::new(format!("{name}  {tag}").trim_end()).truncate());
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let pkg = app.package.clone();
                            let touchable = !app.needed;
                            if !app.system
                                && quiet(ui, t, tr("Remove…"), can && touchable).clicked()
                            {
                                self.manage.removing = Some((pkg.clone(), false));
                            }
                            let (word, on) = if app.off {
                                (tr("Turn on"), true)
                            } else {
                                (tr("Turn off"), false)
                            };
                            if quiet(ui, t, word, can && (on || touchable)).clicked() {
                                let p = pkg.clone();
                                self.change_app(move |phone, _| {
                                    manage::set_on(phone, &p, on).map(|()| match on {
                                        true => tf!("Turned {} on.", p),
                                        false => tf!("Turned {} off.", p),
                                    })
                                });
                            }
                            if quiet(ui, t, tr("Settings on the phone"), can).clicked() {
                                let p = pkg.clone();
                                self.change_app(move |phone, _| {
                                    manage::open_settings(phone, &p)
                                        .map(|()| tf!("Opened the settings of {} on the phone.", p))
                                });
                            }
                            if !app.system && quiet(ui, t, tr("Save…"), can).clicked() {
                                let p = pkg.clone();
                                self.choose_path(
                                    || rfd::FileDialog::new().pick_folder(),
                                    move |a, to| {
                                        a.change_app(move |phone, _| {
                                            manage::save_apk(phone, &p, &to)
                                                .map(|at| tf!("Saved {} to {}.", p, at.display()))
                                        })
                                    },
                                );
                            }
                            ui.label(RichText::new(size_or_none(app.size)).color(t.muted));
                        });
                    });
                }
            },
        );
    }
}

/// One line of a list: a tick, and a name with a line of details that opens it. Whether the tick
/// changed, and whether the name was pressed.
pub(super) fn tick_row(
    ui: &mut egui::Ui,
    t: &Tokens,
    can: bool,
    on: &mut bool,
    title: &str,
    note: &str,
) -> (bool, bool) {
    ui.horizontal(|ui| {
        ui.set_height(ROW);
        let tick = ui.add_enabled(can, egui::Checkbox::without_text(on));
        tick.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, can, *on, title));
        let pressed = pick_row(ui, t, title, note, false).clicked();
        (tick.changed(), pressed)
    })
    .inner
}

/// A copy that can be put back: when it was kept and what it holds, with its button. True when
/// that was pressed.
pub(super) fn copy_row(ui: &mut egui::Ui, t: &Tokens, can: bool, what: &str, who: &str) -> bool {
    ui.horizontal(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let pressed = quiet(ui, t, tr("Put back"), can).clicked();
            ui.with_layout(Layout::top_down(Align::Min), |ui| {
                ui.add(egui::Label::new(txt(what, 13.0, 600.0, t.ink)).truncate());
                ui.add(egui::Label::new(txt(who, 13.0, 400.0, t.muted)).truncate());
            });
            pressed
        })
        .inner
    })
    .inner
}
