//! The Phone page's Contacts tab: the phone's contacts, edited, deleted, joined and added from
//! this computer. What changes or goes is first copied into the phone's backup.

use super::phone_page::tick_row;
use super::read_page::ROW;
use crate::*;
use phone_backup::people::{
    self, Account, Draft, Entry, Halt, Layout as FileLayout, MOST_JOINED, News, Opened, Person,
    Phone, Photo, Sort,
};

/// Where contacts are kept in the app's words, for the choice of a place.
const PHONE_ONLY: &str = msg!("On the phone only");

/// How many names a line gives before it says how many more there are.
const NAMED: usize = 5;

/// What the tab shows in place of the list, or over it.
#[derive(Default)]
enum Show {
    #[default]
    List,
    Edit(Box<Editing>),
    /// Contacts waiting for the second click that deletes them.
    Delete(Vec<Person>),
    /// Which kind of file to save the contacts in.
    Save,
    /// Contacts read from files, and where they go.
    Import(Opened, Option<Account>),
    /// Contacts that look like one person, each group with its tick.
    Twins(Vec<(Vec<Person>, bool)>),
    Copies(Vec<people::Copy>),
}

/// The contact being edited, or a new one.
struct Editing {
    person: Option<Person>,
    draft: Draft,
    /// Where a new one goes.
    account: Option<Account>,
    /// The group being typed.
    group: String,
    picture: Option<egui::TextureHandle>,
    /// The picture is to be read again.
    look: bool,
    /// Why it was not saved, or its picture not taken.
    problem: Option<String>,
}

impl Editing {
    fn of(person: Option<Person>, account: Option<Account>) -> Show {
        let draft = person.as_ref().map_or_else(Draft::new, Draft::of);
        Show::Edit(Box::new(Editing {
            person,
            draft,
            account,
            group: String::new(),
            picture: None,
            look: true,
            problem: None,
        }))
    }
}

/// The contacts as the list shows them.
struct Listed {
    people: Vec<Person>,
    /// Each one's second line, and all its words in lower case for the search.
    lines: Vec<(String, String)>,
}

/// The Contacts tab's state.
#[derive(Default)]
pub(crate) struct PeopleTab {
    listed: Option<Listed>,
    filter: String,
    /// The ids of those ticked.
    chosen: BTreeSet<String>,
    show: Show,
}

impl PeopleTab {
    /// Takes the contacts the phone has now.
    pub(crate) fn hold(&mut self, people: Vec<Person>) {
        let lines = people
            .iter()
            .map(|p| {
                let mut said = p.values("phone_v2");
                said.extend(p.values("email_v2"));
                let find = [vec![p.title()], said.clone(), p.values("organization")].concat();
                let places: Vec<String> = p.places().iter().map(|a| translate(a)).collect();
                let mut line = said.join(", ");
                if !line.is_empty() {
                    line += " · ";
                }
                (line + &places.join(", "), find.join("\n").to_lowercase())
            })
            .collect();
        self.chosen.retain(|id| people.iter().any(|p| p.id == *id));
        self.listed = Some(Listed { people, lines });
    }

    /// The contacts are read, so the page has a search box.
    pub(crate) fn searchable(&self) -> bool {
        self.listed.is_some() && matches!(self.show, Show::List)
    }

    fn people(&self) -> &[Person] {
        self.listed.as_ref().map_or(&[], |l| &l.people)
    }

    /// Those ticked.
    fn picked(&self) -> Vec<Person> {
        let ticked = self.people().iter().filter(|p| self.chosen.contains(&p.id));
        ticked.cloned().collect()
    }

    #[cfg(any(debug_assertions, test))]
    pub(crate) fn show(&mut self, what: &str) {
        self.show = match what {
            "edit" => Editing::of(self.people().first().cloned(), None),
            "new" => Editing::of(None, None),
            "delete" => Show::Delete(self.people().to_vec()),
            "save" => Show::Save,
            "twins" => Show::Twins(vec![(self.people().to_vec(), true)]),
            "copies" => Show::Copies(Vec::new()),
            _ => Show::List,
        };
    }
}

/// "3 contacts".
fn contacts(n: usize) -> String {
    match n {
        1 => tr("1 contact").into(),
        n => tf!("{} contacts", count(n)),
    }
}

/// "Ann, Bo and 3 more".
pub(super) fn names_of<'a>(names: impl ExactSizeIterator<Item = &'a str>) -> String {
    let more = names.len().saturating_sub(NAMED);
    let named = names.take(NAMED).collect::<Vec<_>>().join(", ");
    match more {
        0 => named,
        n => tf!("{} and {} more", named, count(n)),
    }
}

/// Where a contact is kept, in words.
fn place(account: Option<&Account>) -> String {
    account.map_or_else(|| tr(PHONE_ONLY).into(), Account::label)
}

/// What a change to a contact of an account also does.
fn reaches(places: &[String]) -> String {
    tf!(
        "A change here also reaches {}, and every device that uses it.",
        and_list(places)
    )
}

impl App {
    /// What a job on the phone's contacts brought back.
    pub(crate) fn people_news(&mut self, which: &'static str, news: Result<News, Halt>) {
        let tab = &mut self.manage.people;
        match news {
            Ok(News::Read(people)) => tab.hold(people),
            Ok(News::Copies(copies)) => tab.show = Show::Copies(copies),
            Ok(News::Changed(changed)) => {
                tab.hold(changed.people);
                match (&changed.said, &mut tab.show) {
                    // What was typed stays until it is saved.
                    (Err(why), Show::Edit(editing)) => editing.problem = Some(why.clone()),
                    _ => {
                        tab.show = Show::List;
                        tab.chosen.clear();
                    }
                }
                self.tool_msg = Some((which, changed.said));
            }
            Err(Halt::Locked(root)) => self.offer_ask(Ask::unlock(root, None)),
            Err(Halt::Said(why)) => self.tool_msg = Some((which, Err(why))),
        }
    }

    /// Runs `work` on the phone's contacts as a Tools job.
    fn on_people(
        &mut self,
        work: impl FnOnce(&Phone, &dyn Fn(String)) -> Result<News, Halt> + Send + 'static,
    ) {
        let Some((serial, model)) = self.manage.phone.clone() else {
            return;
        };
        let dest = self.dest.clone();
        self.run_tool("manage", move |say| {
            let device = phone::AdbDevice::new(serial.as_str());
            let phone = Phone {
                device: &device,
                model: &model,
                dest: &dest,
            };
            tools::Done::People(work(&phone, say))
        });
    }

    /// Reads the phone's contacts.
    pub(super) fn read_people(&mut self) {
        self.on_people(|phone, say| people::read(phone, say).map(News::Read));
    }

    /// The Contacts tab.
    pub(super) fn phone_people(&mut self, ui: &mut egui::Ui, t: &Tokens, busy: bool) {
        let can = !busy && !self.running();
        // Contact files dropped on the window are read as Import… reads them.
        let dropped: Vec<PathBuf> = ui.ctx().input(|i| {
            let files = i.raw.dropped_files.iter();
            files.map(|f| f.path().to_path_buf()).collect()
        });
        if !dropped.is_empty() && can && self.manage.people.searchable() {
            self.look_at_contacts(dropped);
        }
        if self.manage.people.listed.is_none() {
            if !busy {
                ui.add(egui::Label::new(txt(tr("Your contacts are read through Phone Backup Helper, which is put on the phone for it and removed after."), 13.0, 400.0, t.muted)).wrap());
                if primary(ui, t, tr("Read the contacts"), can) {
                    self.read_people();
                }
            }
            return;
        }
        // Taken out while it is drawn, and put back unless something else took its place.
        let mut show = std::mem::take(&mut self.manage.people.show);
        let next = match &mut show {
            Show::List => {
                self.people_actions(ui, t, can);
                None
            }
            Show::Edit(editing) => self.edit_contact(ui, t, can, editing),
            Show::Delete(gone) => self.delete_contacts(ui, t, can, gone),
            Show::Save => self.save_contacts(ui, t, can),
            Show::Import(opened, to) => self.import_contacts(ui, t, can, opened, to),
            Show::Twins(groups) => self.join_contacts(ui, t, can, groups),
            Show::Copies(copies) => self.earlier_contacts(ui, t, can, copies),
        };
        let list = matches!(
            show,
            Show::List | Show::Delete(_) | Show::Save | Show::Import(..)
        );
        if matches!(self.manage.people.show, Show::List) {
            self.manage.people.show = next.unwrap_or(show);
        }
        if list {
            self.people_list(ui, t, can);
        }
    }

    /// The buttons over the list, and the search box.
    fn people_actions(&mut self, ui: &mut egui::Ui, t: &Tokens, can: bool) {
        let n = self.manage.people.chosen.len();
        ui.horizontal_wrapped(|ui| {
            if quiet(ui, t, tr("New contact"), can).clicked() {
                let homes = people::homes(self.manage.people.people());
                self.manage.people.show = Editing::of(None, homes.into_iter().next().flatten());
            }
            if quiet(ui, t, tr("Import…"), can).clicked() {
                self.open_contacts();
            }
            let label = match n {
                0 => tr("Save to a file…").to_string(),
                n => tf!("Save {} to a file…", contacts(n)),
            };
            if quiet(ui, t, &label, can).clicked() {
                self.manage.people.show = Show::Save;
            }
            if quiet(ui, t, tr("Find duplicates"), can).clicked() {
                let people = self.manage.people.people();
                let groups = people::twins(people)
                    .iter()
                    .map(|g| (g.iter().map(|&i| people[i].clone()).collect(), true))
                    .collect();
                self.manage.people.show = Show::Twins(groups);
            }
            let some = can && n > 0;
            if quiet(ui, t, tr("Join"), some && (2..=MOST_JOINED).contains(&n)).clicked() {
                let group = self.manage.people.picked();
                self.on_people(move |phone, say| {
                    people::join(phone, &[group], say).map(News::Changed)
                });
            }
            if quiet(ui, t, tr("Delete…"), some).clicked() {
                self.manage.people.show = Show::Delete(self.manage.people.picked());
            }
            if quiet(ui, t, tr("Put back…"), can).clicked() {
                self.on_people(|phone, _| {
                    people::copies(&phone.backup_folder()?).map(News::Copies)
                });
            }
            if quiet(ui, t, tr("Refresh"), can).clicked() {
                self.read_people();
            }
        });
        ui.add(
            egui::TextEdit::singleline(&mut self.manage.people.filter)
                .id(egui::Id::unique(FIND_BOX))
                .hint_text(tr("Search by name, number or email"))
                .desired_width(f32::INFINITY),
        );
    }

    /// The contacts: a tick, the name and what it holds. A click on one opens it.
    fn people_list(&mut self, ui: &mut egui::Ui, t: &Tokens, can: bool) {
        let tab = &mut self.manage.people;
        let Some(listed) = &tab.listed else {
            return;
        };
        let words = tab.filter.trim().to_lowercase();
        let hit = |i: &usize| listed.lines[*i].1.contains(&words);
        let shown: Vec<usize> = (0..listed.people.len()).filter(hit).collect();
        if shown.is_empty() {
            ui.label(match words.is_empty() {
                true => tr("There are no contacts on this phone."),
                false => tr("No contact matches."),
            });
            return;
        }
        let mut open = None;
        egui::ScrollArea::vertical()
            .id_salt("people")
            .auto_shrink(false)
            .show_rows(ui, ROW, shown.len(), |ui, range| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for &i in &shown[range] {
                    let person = &listed.people[i];
                    let mut on = tab.chosen.contains(&person.id);
                    let title = match person.title() {
                        "" => tr("No name"),
                        name => name,
                    };
                    let (ticked, opened) = tick_row(ui, t, can, &mut on, title, &listed.lines[i].0);
                    if ticked && on {
                        tab.chosen.insert(person.id.clone());
                    } else if ticked {
                        tab.chosen.remove(&person.id);
                    }
                    if opened && can {
                        open = Some(person.clone());
                    }
                }
            });
        if let Some(person) = open {
            tab.show = Editing::of(Some(person), None);
        }
    }

    /// The question before contacts are deleted.
    fn delete_contacts(
        &mut self,
        ui: &mut egui::Ui,
        t: &Tokens,
        can: bool,
        gone: &[Person],
    ) -> Option<Show> {
        let named = names_of(gone.iter().map(Person::title));
        let said = tf!("Delete {} from the phone: {}?", contacts(gone.len()), named);
        ui.add(egui::Label::new(txt(&said, 13.0, 600.0, t.error)).wrap());
        let mut note =
            tr("A copy goes into the phone's backup first, so they can be put back.").to_string();
        let accounts: Vec<String> = accounts_of(gone.iter());
        if !accounts.is_empty() {
            let also = tf!("They also go from {}.", and_list(&accounts));
            note = format!("{also} {note}");
        }
        ui.add(egui::Label::new(txt(&note, 13.0, 400.0, t.ink)).wrap());
        let mut next = None;
        ui.horizontal(|ui| {
            if primary(ui, t, tr("Delete from the phone"), can) {
                let gone = gone.to_vec();
                self.on_people(move |phone, say| {
                    people::delete(phone, &gone, say).map(News::Changed)
                });
            }
            if quiet(ui, t, tr("Cancel"), can).clicked() {
                next = Some(Show::List);
            }
        });
        next
    }

    /// The kinds of file contacts are saved in.
    fn save_contacts(&mut self, ui: &mut egui::Ui, t: &Tokens, can: bool) -> Option<Show> {
        // Those ticked, or all when none is.
        let tab = &self.manage.people;
        let n = match tab.chosen.len() {
            0 => tab.people().len(),
            n => n,
        };
        ui.label(txt(&tf!("Save {} as:", contacts(n)), 13.0, 600.0, t.ink));
        let mut next = None;
        ui.horizontal_wrapped(|ui| {
            for (layout, label) in [
                (FileLayout::Cards, tr("Contact cards (.vcf)")),
                (FileLayout::Google, tr("Table for Google Contacts (.csv)")),
                (FileLayout::Outlook, tr("Table for Outlook (.csv)")),
            ] {
                if quiet(ui, t, label, can && n > 0).clicked() {
                    let tab = &self.manage.people;
                    let people = match tab.chosen.is_empty() {
                        true => tab.people().to_vec(),
                        false => tab.picked(),
                    };
                    next = Some(Show::List);
                    self.choose_path(
                        move || {
                            rfd::FileDialog::new()
                                .set_file_name(layout.file_name())
                                .save_file()
                        },
                        move |app, to| {
                            app.run_tool("manage", move |_| {
                                let people: Vec<&Person> = people.iter().collect();
                                tools::Done::Text(
                                    people::save_file(&people, layout, &to).map_err(Into::into),
                                )
                            });
                        },
                    );
                }
            }
            if quiet(ui, t, tr("Cancel"), true).clicked() {
                next = Some(Show::List);
            }
        });
        next
    }

    /// Asks for files with contacts and reads them.
    fn open_contacts(&mut self) {
        let chosen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let keep = chosen.clone();
        self.choose_path(
            move || {
                // The dialog gives many files; the first stands for them all below.
                let files = rfd::FileDialog::new()
                    .add_filter(tr("Contacts"), &crate::jobs::endings(&people::READS))
                    .pick_files()?;
                let first = files.first().cloned();
                *keep.lock().unwrap_or_else(|e| e.into_inner()) = files;
                first
            },
            move |app, _| {
                let files = std::mem::take(&mut *chosen.lock().unwrap_or_else(|e| e.into_inner()));
                app.look_at_contacts(files);
            },
        );
    }

    /// Reads the contacts in `files`, then asks where they go. A file may be big or on a slow
    /// drive.
    pub(super) fn look_at_contacts(&mut self, files: Vec<PathBuf>) {
        self.later(
            move || people::open_files(&files),
            |app, read| {
                let tab = &mut app.manage.people;
                match read.and_then(|r| r) {
                    Ok(opened) => {
                        let homes = people::homes(tab.people());
                        tab.show = Show::Import(opened, homes.into_iter().next().flatten());
                    }
                    Err(why) => app.tool_msg = Some(("manage", Err(why))),
                }
            },
        );
    }

    /// The contacts read from files, and where they go.
    fn import_contacts(
        &mut self,
        ui: &mut egui::Ui,
        t: &Tokens,
        can: bool,
        opened: &Opened,
        to: &mut Option<Account>,
    ) -> Option<Show> {
        ui.add(egui::Label::new(txt(&translate(&opened.said()), 13.0, 600.0, t.ink)).wrap());
        let mut next = None;
        ui.horizontal_wrapped(|ui| {
            self.where_to(ui, to);
            if primary(ui, t, tr("Add to the phone"), can) {
                let (items, to) = (opened.items.clone(), to.clone());
                self.on_people(move |phone, say| {
                    people::add(phone, &items, to.as_ref(), say).map(News::Changed)
                });
            }
            if quiet(ui, t, tr("Cancel"), can).clicked() {
                next = Some(Show::List);
            }
        });
        next
    }

    /// The choice of where new contacts go.
    fn where_to(&self, ui: &mut egui::Ui, to: &mut Option<Account>) {
        let homes = people::homes(self.manage.people.people());
        ui.label(tr("Keep in"));
        let r = egui::ComboBox::from_id_salt("contact place")
            .selected_text(place(to.as_ref()))
            .show_ui(ui, |ui| {
                for home in homes {
                    let label = place(home.as_ref());
                    ui.selectable_value(to, home, label);
                }
            });
        named(&r.response, tr("Keep in"));
    }

    /// Contacts that look like one person, to be joined on the phone.
    fn join_contacts(
        &mut self,
        ui: &mut egui::Ui,
        t: &Tokens,
        can: bool,
        groups: &mut [(Vec<Person>, bool)],
    ) -> Option<Show> {
        let mut next = None;
        let note = if groups.is_empty() {
            tr("No duplicates found.")
        } else {
            tr(
                "Each line looks like one person: the names agree, and a number or email is the same. Joined, the phone shows them as one contact, and nothing is lost. Untick what is not the same person.",
            )
        };
        ui.add(egui::Label::new(txt(note, 13.0, 400.0, t.ink)).wrap());
        ui.horizontal(|ui| {
            let ticked = groups.iter().filter(|(_, on)| *on).count();
            if !groups.is_empty()
                && primary(
                    ui,
                    t,
                    &tf!("Join the ones ticked ({})", count(ticked)),
                    can && ticked > 0,
                )
            {
                let on = groups.iter().filter(|(_, on)| *on);
                let groups: Vec<Vec<Person>> = on.map(|(g, _)| g.clone()).collect();
                self.on_people(move |phone, say| {
                    people::join(phone, &groups, say).map(News::Changed)
                });
            }
            if quiet(ui, t, tr("Back"), can).clicked() {
                next = Some(Show::List);
            }
        });
        egui::ScrollArea::vertical()
            .id_salt("twins")
            .auto_shrink(false)
            .show_rows(ui, ROW, groups.len(), |ui, range| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for (group, on) in &mut groups[range] {
                    let title = names_of(group.iter().map(Person::title));
                    let mut said: Vec<&str> = Vec::new();
                    for value in group
                        .iter()
                        .flat_map(|p| [p.values("phone_v2"), p.values("email_v2")].concat())
                    {
                        if !said.contains(&value) {
                            said.push(value);
                        }
                    }
                    let (_, pressed) = tick_row(ui, t, can, on, &title, &said.join(", "));
                    if pressed && can {
                        *on = !*on;
                    }
                }
            });
        next
    }

    /// The copies kept before contacts were changed or deleted, each to be put back.
    fn earlier_contacts(
        &mut self,
        ui: &mut egui::Ui,
        t: &Tokens,
        can: bool,
        copies: &[people::Copy],
    ) -> Option<Show> {
        let mut next = None;
        ui.horizontal(|ui| {
            if quiet(ui, t, tr("Back"), can).clicked() {
                next = Some(Show::List);
            }
        });
        let note = if copies.is_empty() {
            tr("Nothing was changed or deleted from here yet.")
        } else {
            tr(
                "Contacts as they were before each change made here. Those deleted are added again; those changed get their old details back.",
            )
        };
        ui.add(egui::Label::new(txt(note, 13.0, 400.0, t.ink)).wrap());
        egui::ScrollArea::vertical()
            .id_salt("copies")
            .auto_shrink(false)
            .show(ui, |ui| {
                for copy in copies {
                    let what = match copy.deleted {
                        true => tf!("{}, before a delete", copy.when),
                        false => tf!("{}, before a change", copy.when),
                    };
                    let who = names_of(copy.names.iter().map(String::as_str));
                    if super::phone_page::copy_row(ui, t, can, &what, &who) {
                        let copy = copy.clone();
                        self.on_people(move |phone, say| {
                            people::put_back(phone, &copy, say).map(News::Changed)
                        });
                    }
                }
            });
        next
    }

    /// The editor.
    fn edit_contact(
        &mut self,
        ui: &mut egui::Ui,
        t: &Tokens,
        can: bool,
        editing: &mut Editing,
    ) -> Option<Show> {
        let mut next = None;
        let change = editing.person.as_ref().is_none_or(Person::can_change);
        ui.horizontal_wrapped(|ui| {
            if primary(ui, t, tr("Save on the phone"), can && change) {
                editing.problem = editing.draft.problem().map(str::to_string);
                if editing.problem.is_none() {
                    let (person, draft) = (editing.person.clone(), editing.draft.clone());
                    let account = editing.account.clone();
                    self.on_people(move |phone, say| {
                        people::save(phone, person.as_ref(), &draft, account.as_ref(), say)
                            .map(News::Changed)
                    });
                }
            }
            if quiet(ui, t, tr("Cancel"), can).clicked() {
                next = Some(Show::List);
            }
            let Some(person) = &editing.person else {
                self.where_to(ui, &mut editing.account);
                return;
            };
            if person.cards.len() > 1 && quiet(ui, t, tr("Split into its parts"), can).clicked() {
                let person = person.clone();
                self.on_people(move |phone, say| {
                    people::split(phone, &person, say).map(News::Changed)
                });
            }
            if quiet(ui, t, tr("Delete…"), can && change).clicked() {
                next = Some(Show::Delete(vec![person.clone()]));
            }
        });
        if let Some(problem) = &editing.problem {
            ui.add(egui::Label::new(txt(&translate(problem), 13.0, 400.0, t.error)).wrap());
        }
        if let Some(person) = &editing.person {
            let accounts = accounts_of(std::iter::once(person));
            if !change {
                let said = tr("The app this contact belongs to takes no changes from others.");
                ui.add(egui::Label::new(txt(said, 13.0, 400.0, t.muted)).wrap());
            } else if !accounts.is_empty() {
                ui.add(egui::Label::new(txt(&reaches(&accounts), 13.0, 400.0, t.muted)).wrap());
            }
        }
        egui::ScrollArea::vertical()
            .id_salt("contact")
            .auto_shrink(false)
            .show(ui, |ui| {
                ui.add_enabled_ui(can && change, |ui| {
                    self.contact_photo(ui, t, can && change, editing);
                    contact_fields(ui, t, can && change, &mut editing.draft);
                    self.contact_groups(ui, t, can && change, editing);
                });
            });
        next
    }

    /// The contact's picture, with a button to choose another.
    fn contact_photo(&mut self, ui: &mut egui::Ui, t: &Tokens, can: bool, editing: &mut Editing) {
        if std::mem::take(&mut editing.look) {
            let file = editing.draft.picture(editing.person.as_ref());
            editing.picture = file.and_then(|bytes| {
                let picture = image::load_from_memory(&bytes).ok()?.thumbnail(256, 256);
                let rgba = picture.to_rgba8();
                let size = [rgba.width() as usize, rgba.height() as usize];
                let pixels = egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
                let ctx = ui.ctx();
                Some(ctx.load_texture("contact", pixels, egui::TextureOptions::LINEAR))
            });
        }
        ui.horizontal(|ui| {
            if let Some(picture) = &editing.picture {
                let photo = egui::Image::new(picture)
                    .fit_to_exact_size(vec2(72.0, 72.0))
                    .corner_radius(36)
                    .alt_text(tr("The contact's photo"));
                ui.add(photo);
            }
            if quiet(ui, t, tr("Choose a photo…"), can).clicked() {
                self.choose_path(
                    || {
                        rfd::FileDialog::new()
                            .add_filter(
                                tr("Pictures"),
                                &crate::jobs::endings(&["jpg", "jpeg", "png", "webp"]),
                            )
                            .pick_file()
                    },
                    |app, file| {
                        app.later(
                            move || {
                                let mut draft = Draft::default();
                                draft.take_photo(&file).map(|()| draft.photo)
                            },
                            |app, taken| {
                                if let Show::Edit(editing) = &mut app.manage.people.show {
                                    match taken.and_then(|r| r) {
                                        Ok(photo) => {
                                            editing.draft.photo = photo;
                                            editing.look = true;
                                            editing.problem = None;
                                        }
                                        Err(why) => editing.problem = Some(why),
                                    }
                                }
                            },
                        );
                    },
                );
            }
            if editing.picture.is_some() && quiet(ui, t, tr("Remove the photo"), can).clicked() {
                editing.draft.photo = Photo::Removed;
                editing.look = true;
            }
        });
    }

    /// The groups the contact is in, and a box for a new one.
    fn contact_groups(&self, ui: &mut egui::Ui, t: &Tokens, can: bool, editing: &mut Editing) {
        ui.add_space(8.0);
        ui.label(txt(tr("Groups"), 13.0, 600.0, t.ink));
        let mut all = people::groups(self.manage.people.people());
        for group in &editing.draft.groups {
            if !all.contains(group) {
                all.push(group.clone());
            }
        }
        ui.horizontal_wrapped(|ui| {
            for group in all {
                let mut on = editing.draft.groups.contains(&group);
                if ui.checkbox(&mut on, group.as_str()).changed() {
                    match on {
                        true => editing.draft.groups.push(group),
                        false => editing.draft.groups.retain(|g| *g != group),
                    }
                }
            }
        });
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut editing.group)
                    .hint_text(tr("New group"))
                    .desired_width(200.0),
            );
            let name = editing.group.trim().to_string();
            if quiet(ui, t, tr("Add"), can && !name.is_empty()).clicked() {
                editing.group.clear();
                if !editing.draft.groups.contains(&name) {
                    editing.draft.groups.push(name);
                }
            }
        });
    }
}

/// The accounts the contacts are kept in, each once.
fn accounts_of<'a>(people: impl Iterator<Item = &'a Person>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let cards = people.flat_map(|p| &p.cards).filter(|c| !c.read_only);
    for label in cards.filter_map(|c| Some(c.account.as_ref()?.label())) {
        if !out.contains(&label) {
            out.push(label);
        }
    }
    out
}

/// One line of the editor: the field's name, then its box.
fn field(ui: &mut egui::Ui, t: &Tokens, name: &str, value: &mut String) {
    ui.horizontal(|ui| {
        name_of_field(ui, t, name);
        let width = (ui.available_width() - 8.0).min(420.0);
        let r = ui.add(egui::TextEdit::singleline(value).desired_width(width));
        named(&r, name);
    });
}

fn name_of_field(ui: &mut egui::Ui, t: &Tokens, name: &str) {
    let label = egui::Label::new(txt(name, 13.0, 400.0, t.muted)).truncate();
    let size = vec2(110.0, ui.spacing().interact_size.y);
    let left = Layout::left_to_right(Align::Center);
    ui.allocate_ui_with_layout(size, left, |ui| {
        ui.set_min_width(size.x);
        ui.add(label);
    });
}

/// The kinds of detail a contact can have several of: the name of each, and the button that adds
/// one.
const SORTS: [(Sort, &str, &str); 4] = [
    (Sort::Number, msg!("Number"), msg!("Add a number")),
    (Sort::Email, msg!("Email"), msg!("Add an email")),
    (Sort::Address, msg!("Address"), msg!("Add an address")),
    (Sort::Website, msg!("Website"), msg!("Add a website")),
];

/// Everything of the contact but its picture and groups.
fn contact_fields(ui: &mut egui::Ui, t: &Tokens, can: bool, draft: &mut Draft) {
    field(ui, t, tr("First name"), &mut draft.first);
    field(ui, t, tr("Last name"), &mut draft.last);
    let mut gone = None;
    for (sort, name, _) in SORTS {
        for (i, entry) in draft.entries.iter_mut().enumerate() {
            if entry.sort == sort && entry_line(ui, t, can, tr(name), entry) {
                gone = Some(i);
            }
        }
    }
    if let Some(i) = gone {
        draft.entries.remove(i);
    }
    ui.horizontal_wrapped(|ui| {
        for (sort, _, add) in SORTS {
            if quiet(ui, t, tr(add), can).clicked() {
                draft.entries.push(Entry::new(sort));
            }
        }
    });
    field(ui, t, tr("Company"), &mut draft.company);
    field(ui, t, tr("Job title"), &mut draft.title);
    field(ui, t, tr("Birthday"), &mut draft.birthday);
    ui.horizontal(|ui| {
        name_of_field(ui, t, tr("Note"));
        let width = (ui.available_width() - 8.0).min(420.0);
        let note = egui::TextEdit::multiline(&mut draft.note)
            .desired_rows(2)
            .desired_width(width);
        named(&ui.add(note), tr("Note"));
    });
}

/// One number, email, address or website: its value, its type and a button that takes it away.
/// True when that was pressed.
fn entry_line(ui: &mut egui::Ui, t: &Tokens, can: bool, name: &str, entry: &mut Entry) -> bool {
    ui.horizontal(|ui| {
        // As high as its button from the start, so all of the line sits at one height.
        ui.set_min_height(HIT);
        name_of_field(ui, t, name);
        let types = entry.sort.types();
        let taken = if types.is_empty() { 100.0 } else { 220.0 };
        let width = (ui.available_width() - taken).clamp(80.0, 420.0);
        // An address can have several lines.
        let r = match entry.sort {
            Sort::Address => ui.add(
                egui::TextEdit::multiline(&mut entry.value)
                    .desired_rows(1)
                    .desired_width(width),
            ),
            _ => ui.add(egui::TextEdit::singleline(&mut entry.value).desired_width(width)),
        };
        named(&r, name);
        if !types.is_empty() {
            let now = types.iter().find(|(kind, _)| *kind == entry.kind);
            let shown = match now {
                Some((_, label)) => translate(label),
                None if !entry.label.is_empty() => entry.label.clone(),
                None => tr("Other").into(),
            };
            let r = egui::ComboBox::from_id_salt(ui.next_auto_id())
                .width(96.0)
                .selected_text(shown)
                .show_ui(ui, |ui| {
                    for (kind, label) in types {
                        let on = entry.kind == *kind;
                        if ui.selectable_label(on, translate(label)).clicked() {
                            entry.kind = (*kind).to_string();
                            entry.label.clear();
                        }
                    }
                });
            named(&r.response, &tf!("Type of {}", name));
        }
        quiet(ui, t, tr("Remove"), can).clicked()
    })
    .inner
}
