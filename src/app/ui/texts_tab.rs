//! The Phone page's Messages tab: the phone's conversations, texts written here and sent by the
//! phone, and messages deleted once a copy of each is in the phone's backup.

use super::bubbles::{Bubbles, Talk, guess_height};
use super::people_tab::names_of;
use super::phone_page::{PhoneTab, copy_row, tick_row};
use super::read_page::ROW;
use crate::*;
use phone_backup::people::{Halt, Phone};
use phone_backup::texts::{self, Chat, Kept, MOST, Message, News, Outcome, Sent, Sim, Texts};

/// How many people the box for who gets a text suggests at once.
const SUGGESTED: usize = 6;

/// The ages to delete messages by, in months.
pub(crate) const AGES: [(u32, &str); 4] = [
    (6, msg!("6 months")),
    (12, msg!("1 year")),
    (24, msg!("2 years")),
    (60, msg!("5 years")),
];

/// "1 year", for an age in [`AGES`].
pub(crate) fn age_words(months: u32) -> &'static str {
    AGES.iter()
        .find(|(age, _)| *age == months)
        .map_or("", |(_, words)| tr(words))
}

/// Messages waiting for the second click that deletes them.
struct Going {
    messages: Vec<Message>,
    /// Whose they are, or which.
    what: String,
}

/// What stands over the list or the conversation.
#[derive(Default)]
enum Show {
    #[default]
    Nothing,
    /// The ages to choose from: messages older than that go.
    Older,
    Delete(Going),
    Kept(Vec<Kept>),
}

/// The text being written.
#[derive(Default)]
struct Writing {
    /// The phone was asked whether it may send, and named its SIMs.
    ready: bool,
    /// The names, empty when not known, and numbers it goes to.
    to: Vec<(String, String)>,
    /// The name or number being typed.
    typed: String,
    body: String,
    sims: Vec<Sim>,
    /// The id of the SIM it goes out from; None for the phone's usual one.
    sim: Option<String>,
    /// Why it cannot go yet.
    problem: Option<String>,
}

/// The conversations as the list shows them.
struct Listed {
    texts: Texts,
    /// Each conversation's second line, and its words in lower case for the search.
    lines: Vec<(String, String)>,
}

/// The Messages tab's state.
#[derive(Default)]
pub(crate) struct TextsTab {
    listed: Option<Listed>,
    filter: String,
    /// The keys of the conversations ticked.
    chosen: BTreeSet<String>,
    /// The key of the conversation open.
    open: Option<String>,
    /// The messages of the open conversation being ticked, by number; None while none can be.
    picking: Option<BTreeSet<usize>>,
    show: Show,
    writing: Option<Writing>,
    bubbles: Bubbles,
    /// When each message of the open conversation was, in words.
    times: Vec<String>,
    /// How much room the box below the conversation took when last drawn.
    below: f32,
}

impl TextsTab {
    /// Takes the messages the phone has now.
    pub(crate) fn hold(&mut self, texts: Texts) {
        let lines = texts
            .chats
            .iter()
            .map(|chat| {
                let last = chat.messages.last();
                let said = last.and_then(|m| m.body.lines().next()).unwrap_or_default();
                let said = match said {
                    "" if last.is_some_and(|m| m.picture) => tr("Picture message"),
                    said => said,
                };
                let line = format!("{} · {said}", texts::when(chat.newest()));
                (
                    line,
                    format!("{}\n{}", chat.name, chat.number).to_lowercase(),
                )
            })
            .collect();
        self.chosen
            .retain(|key| texts.chats.iter().any(|c| c.key == *key));
        let open = self.open.take();
        self.listed = Some(Listed { texts, lines });
        if let Some(key) = open {
            self.open_chat(key);
        }
    }

    /// Opens the conversation `key`, or none when the phone has it no more.
    fn open_chat(&mut self, key: String) {
        self.picking = None;
        self.bubbles.forget();
        self.times = match self.chats().iter().find(|c| c.key == key) {
            Some(chat) => chat.messages.iter().map(|m| texts::when(m.ms)).collect(),
            None => {
                self.open = None;
                return;
            }
        };
        self.open = Some(key);
    }

    fn chats(&self) -> &[Chat] {
        self.listed.as_ref().map_or(&[], |l| &l.texts.chats)
    }

    fn book(&self) -> &[(String, String)] {
        self.listed.as_ref().map_or(&[], |l| &l.texts.book)
    }

    /// The list of conversations is on screen, with its search box.
    pub(crate) fn searchable(&self) -> bool {
        self.listed.is_some()
            && self.open.is_none()
            && self.writing.is_none()
            && !matches!(self.show, Show::Kept(_))
    }

    /// What the delete buttons work on: the messages ticked in the open conversation, or the
    /// conversations ticked in the list.
    fn picked(&self) -> Going {
        let open = self
            .chats()
            .iter()
            .find(|c| Some(&c.key) == self.open.as_ref());
        if let Some(chat) = open {
            let ticked = self.picking.iter().flatten();
            return Going {
                messages: ticked
                    .filter_map(|&i| chat.messages.get(i).cloned())
                    .collect(),
                what: chat.who().to_string(),
            };
        }
        let chats: Vec<&Chat> = self
            .chats()
            .iter()
            .filter(|c| self.chosen.contains(&c.key))
            .collect();
        Going {
            messages: chats.iter().flat_map(|c| c.messages.clone()).collect(),
            what: names_of(chats.iter().map(|c| c.who())),
        }
    }

    /// The conversations the choice of an age is about: the open one, those ticked, or all.
    fn in_question(&self) -> impl Iterator<Item = &Chat> {
        self.chats().iter().filter(|c| match &self.open {
            Some(open) => c.key == *open,
            None => self.chosen.is_empty() || self.chosen.contains(&c.key),
        })
    }

    #[cfg(any(debug_assertions, test))]
    pub(crate) fn show(&mut self, what: &str) {
        let first = self.chats().first().map(|c| c.key.clone());
        let writing = Writing {
            ready: true,
            sims: ["Airtel", "Jio"]
                .map(|name| Sim {
                    id: name.into(),
                    name: name.into(),
                    usual: name == "Jio",
                })
                .to_vec(),
            sim: Some("Jio".into()),
            body: "See you at seven, at the usual place.".into(),
            ..Writing::default()
        };
        match (what, first) {
            ("open", Some(key)) => self.open_chat(key),
            ("reply", Some(key)) => {
                self.open_chat(key);
                self.writing = Some(writing);
            }
            ("pick", Some(key)) => {
                self.open_chat(key);
                self.picking = Some(BTreeSet::from([0, 1]));
            }
            ("new", _) => {
                self.writing = Some(Writing {
                    to: self.book().iter().take(2).cloned().collect(),
                    typed: "98450".into(),
                    ..writing
                });
            }
            ("older", _) => self.show = Show::Older,
            ("delete", _) => {
                self.chosen = self.chats().iter().map(|c| c.key.clone()).collect();
                self.show = Show::Delete(self.picked());
            }
            ("kept", _) => {
                self.show = Show::Kept(vec![Kept {
                    folder: PathBuf::from("deleted"),
                    when: "2026-12-22 18:30".into(),
                    messages: 214,
                    who: vec!["Anna".into(), "HDFCBK".into()],
                }]);
            }
            _ => {}
        }
    }
}

/// "3 messages".
fn messages(n: usize) -> String {
    match n {
        1 => tr("1 message").into(),
        n => tf!("{} messages", count(n)),
    }
}

/// What became of each text, one line each, and whether all is well.
fn told(sent: &Sent, name: &dyn Fn(&str) -> String) -> Result<String, String> {
    if sent.all() {
        return Ok(match &sent.outcomes[..] {
            [(number, _)] => tf!("Sent to {}.", name(number)),
            all => tf!("Sent to {} people, one by one.", count(all.len())),
        });
    }
    let lines: Vec<String> = sent
        .outcomes
        .iter()
        .map(|(number, outcome)| {
            let who = name(number);
            match outcome {
                Outcome::Sent => tf!("Sent to {}.", who),
                Outcome::Part => tf!("Only the first part of the text went out to {}.", who),
                Outcome::Not(why) => tf!("Not sent to {}: {}.", who, translate(why)),
                Outcome::Unknown => tf!("The phone did not say whether the text to {} went out. Look on the phone before you send it again.", who),
            }
        })
        .collect();
    Err(lines.join("\n"))
}

impl App {
    /// What a job on the phone's messages brought back.
    pub(crate) fn texts_news(&mut self, which: &'static str, news: Result<News, Halt>) {
        let tab = &mut self.manage.texts;
        match news {
            Ok(News::Read(texts)) => tab.hold(texts),
            Ok(News::Old(texts, old)) => {
                tab.hold(texts);
                tab.show = Show::Delete(Going {
                    messages: old,
                    what: tr("checked in the backup, from every conversation").into(),
                });
            }
            Ok(News::Kept(kept)) => tab.show = Show::Kept(kept),
            Ok(News::Sims(sims)) => {
                let on = tab
                    .chats()
                    .iter()
                    .find(|c| Some(&c.key) == tab.open.as_ref());
                let on = on.and_then(|c| c.sim.clone());
                if let Some(writing) = &mut tab.writing {
                    let usual = sims.iter().find(|s| s.usual);
                    writing.sim = sims
                        .iter()
                        .find(|s| Some(&s.id) == on.as_ref())
                        .or(usual)
                        .map(|s| s.id.clone());
                    writing.sims = sims;
                    writing.ready = true;
                }
            }
            Ok(News::Deleted(deleted)) => {
                tab.show = Show::Nothing;
                tab.chosen.clear();
                tab.picking = None;
                tab.hold(deleted.texts);
                self.tool_msg = Some((which, deleted.said));
            }
            Ok(News::Sent(sent)) => self.texts_sent(which, sent),
            Err(halt) => {
                // Without the phone's yes there is nothing to write in.
                if tab.writing.as_ref().is_some_and(|w| !w.ready) {
                    tab.writing = None;
                }
                match halt {
                    Halt::Locked(root) => self.offer_ask(Ask::unlock(root, None)),
                    Halt::Said(why) => self.tool_msg = Some((which, Err(why))),
                }
            }
        }
    }

    /// Says what became of a text. One that did not reach everyone stays written, for those it
    /// is known not to have reached.
    fn texts_sent(&mut self, which: &'static str, sent: Sent) {
        let tab = &mut self.manage.texts;
        let mut names = tab.book().to_vec();
        if let Some(writing) = &tab.writing {
            names.extend(writing.to.iter().cloned());
        }
        let name = |number: &str| {
            let is = |n: &str| texts::same_number(n, number);
            let known = names.iter().find(|(name, n)| !name.is_empty() && is(n));
            known.map_or_else(|| number.to_string(), |(name, _)| name.clone())
        };
        self.tool_msg = Some((which, told(&sent, &name)));
        let done = |number: &str| {
            sent.outcomes.iter().any(|(n, outcome)| {
                texts::same_number(n, number) && !matches!(outcome, Outcome::Not(_))
            })
        };
        if let Some(mut writing) = tab.writing.take() {
            writing.to.retain(|(_, number)| !done(number));
            if !writing.to.is_empty() {
                tab.writing = Some(writing);
            }
        }
        if let Some(texts) = sent.texts {
            tab.hold(texts);
        }
    }

    /// Runs `work` on the phone's messages as a Tools job.
    fn on_texts(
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
            tools::Done::Texts(work(&phone, say))
        });
    }

    /// Reads the phone's messages.
    pub(super) fn read_texts(&mut self) {
        self.on_texts(|phone, say| texts::read(phone, say).map(News::Read));
    }

    /// Checks the connected phone's backup, then shows the messages older than `months` months to
    /// be deleted from the phone.
    pub(crate) fn offer_old_texts(&mut self, months: u32) {
        if self.show_phone(PhoneTab::Messages) {
            self.on_texts(move |phone, say| {
                let (texts, old) = texts::old_ones(phone, texts::months_ago(months), say)?;
                Ok(News::Old(texts, old))
            });
        }
    }

    /// Opens the box for a text to `to`, once the phone has said it may send.
    fn write_text(&mut self, to: Vec<(String, String)>) {
        self.manage.texts.writing = Some(Writing {
            to,
            ..Writing::default()
        });
        self.on_texts(|phone, say| texts::sims(phone, say).map(News::Sims));
    }

    /// The Messages tab.
    pub(super) fn phone_texts(&mut self, ui: &mut egui::Ui, t: &Tokens, busy: bool) {
        let can = !busy && !self.running();
        if self.manage.texts.listed.is_none() {
            if !busy {
                ui.add(egui::Label::new(txt(tr("Your messages are read through Phone Backup Helper, which is put on the phone for it and removed after."), 13.0, 400.0, t.muted)).wrap());
                if primary(ui, t, tr("Read the messages"), can) {
                    self.read_texts();
                }
            }
            return;
        }
        // A box the phone gave no answer for, as after a crash of the job, would stay empty.
        if can && self.manage.texts.writing.as_ref().is_some_and(|w| !w.ready) {
            self.manage.texts.writing = None;
        }
        let mut show = std::mem::take(&mut self.manage.texts.show);
        let asked = match &mut show {
            Show::Nothing => None,
            Show::Older => self.older_texts(ui, t, can),
            Show::Delete(going) => self.delete_texts(ui, t, can, going),
            Show::Kept(kept) => self.kept_texts(ui, t, can, kept),
        };
        let (kept, nothing) = (matches!(show, Show::Kept(_)), matches!(show, Show::Nothing));
        self.manage.texts.show = asked.unwrap_or(show);
        if kept {
            return;
        }
        if self.manage.texts.open.is_some() {
            self.open_text(ui, t, can, nothing);
        } else if self.manage.texts.writing.is_some() {
            self.write_box(ui, t, can);
        } else {
            if nothing {
                self.texts_actions(ui, t, can);
            }
            self.texts_list(ui, t, can);
        }
    }

    /// The buttons over the list, and the search box.
    fn texts_actions(&mut self, ui: &mut egui::Ui, t: &Tokens, can: bool) {
        ui.horizontal_wrapped(|ui| {
            if quiet(ui, t, tr("New message"), can).clicked() {
                self.write_text(Vec::new());
            }
            let some = can && !self.manage.texts.chosen.is_empty();
            if quiet(ui, t, tr("Delete…"), some).clicked() {
                self.manage.texts.show = Show::Delete(self.manage.texts.picked());
            }
            if quiet(ui, t, tr("Delete older ones…"), can).clicked() {
                self.manage.texts.show = Show::Older;
            }
            if quiet(ui, t, tr("Put back…"), can).clicked() {
                self.on_texts(|phone, _| texts::kept(&phone.backup_folder()?).map(News::Kept));
            }
            if quiet(ui, t, tr("Refresh"), can).clicked() {
                self.read_texts();
            }
        });
        ui.add(
            egui::TextEdit::singleline(&mut self.manage.texts.filter)
                .id(egui::Id::unique(FIND_BOX))
                .hint_text(tr("Find a name or number"))
                .desired_width(f32::INFINITY),
        );
    }

    /// The conversations: a tick, who it is with and the last message. A click opens one.
    fn texts_list(&mut self, ui: &mut egui::Ui, t: &Tokens, can: bool) {
        let tab = &mut self.manage.texts;
        let Some(listed) = &tab.listed else {
            return;
        };
        let words = tab.filter.trim().to_lowercase();
        let hit = |i: &usize| listed.lines[*i].1.contains(&words);
        let shown: Vec<usize> = (0..listed.texts.chats.len()).filter(hit).collect();
        if shown.is_empty() {
            ui.label(match words.is_empty() {
                true => tr("There are no messages on this phone."),
                false => tr("No conversation matches."),
            });
            return;
        }
        let mut open = None;
        egui::ScrollArea::vertical()
            .id_salt("texts")
            .auto_shrink(false)
            .show_rows(ui, ROW, shown.len(), |ui, range| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for &i in &shown[range] {
                    let chat = &listed.texts.chats[i];
                    let mut on = tab.chosen.contains(&chat.key);
                    let who = match chat.who() {
                        "" => tr("Unknown"),
                        who => who,
                    };
                    let (ticked, opened) = tick_row(ui, t, can, &mut on, who, &listed.lines[i].0);
                    if ticked && on {
                        tab.chosen.insert(chat.key.clone());
                    } else if ticked {
                        tab.chosen.remove(&chat.key);
                    }
                    if opened {
                        open = Some(chat.key.clone());
                    }
                }
            });
        if let Some(key) = open {
            tab.open_chat(key);
        }
    }

    /// One conversation, with the box to answer in below it.
    fn open_text(&mut self, ui: &mut egui::Ui, t: &Tokens, can: bool, buttons: bool) {
        let tab = &mut self.manage.texts;
        let open = tab
            .chats()
            .iter()
            .find(|c| Some(&c.key) == tab.open.as_ref());
        let Some(chat) = open else {
            tab.open = None;
            return;
        };
        let (who, number) = (chat.who().to_string(), chat.number.clone());
        let to = (chat.name.clone(), number.clone());
        let reply = chat.can_reply();
        let mut close = false;
        ui.horizontal_wrapped(|ui| {
            if quiet(ui, t, tr("Back"), can).clicked() {
                close = true;
            }
            let title = match who == number {
                true => who.clone(),
                false => format!("{who} · {number}"),
            };
            ui.add(egui::Label::new(RichText::new(title).font(semibold(14.0))).truncate());
            if !buttons {
                return;
            }
            match &self.manage.texts.picking {
                None => {
                    if quiet(ui, t, tr("Choose messages"), can).clicked() {
                        self.manage.texts.picking = Some(BTreeSet::new());
                    }
                }
                Some(picked) => {
                    let n = picked.len();
                    if quiet(ui, t, &tf!("Delete {}…", messages(n)), can && n > 0).clicked() {
                        self.manage.texts.show = Show::Delete(self.manage.texts.picked());
                    }
                    if quiet(ui, t, tr("Cancel"), true).clicked() {
                        self.manage.texts.picking = None;
                    }
                }
            }
            if quiet(ui, t, tr("Delete older ones…"), can).clicked() {
                self.manage.texts.show = Show::Older;
            }
        });
        if close {
            let tab = &mut self.manage.texts;
            (tab.open, tab.writing, tab.picking) = (None, None, None);
            tab.show = Show::Nothing;
            return;
        }
        self.text_bubbles(ui, t, can);
        let below = ui.scope(|ui| {
            ui.add_space(6.0);
            if self.manage.texts.writing.is_some() {
                self.write_box(ui, t, can);
            } else if !reply {
                let said = tr("This sender takes no answers.");
                ui.label(txt(said, 13.0, 400.0, t.muted));
            } else if primary(ui, t, tr("Write a text"), can) {
                self.write_text(vec![to]);
            }
        });
        let gap = ui.spacing().item_spacing.y;
        let height = below.response.rect.height() + gap;
        if (height - self.manage.texts.below).abs() > 0.5 {
            self.manage.texts.below = height;
            ui.ctx().request_repaint();
        }
    }

    /// The open conversation's messages.
    fn text_bubbles(&mut self, ui: &mut egui::Ui, t: &Tokens, can: bool) {
        let tab = &mut self.manage.texts;
        let chats = tab.listed.as_ref().map_or(&[][..], |l| &l.texts.chats);
        let open = chats.iter().find(|c| Some(&c.key) == tab.open.as_ref());
        let Some(chat) = open else {
            return;
        };
        let rows: Vec<usize> = (0..chat.messages.len()).collect();
        let talk = Talk {
            id: egui::Id::unique(("phone thread", &chat.key)),
            rows: &rows,
            below: tab.below,
            mine: &|i| chat.messages[i].me,
            guess: &|i, width| {
                let said = &chat.messages[i];
                guess_height(&said.body, said.files.len(), 18.0, width)
            },
        };
        let (picking, times) = (&mut tab.picking, &tab.times);
        tab.bubbles.show(ui, t, &talk, |ui, i| {
            let said = &chat.messages[i];
            let from = match (said.me, said.failed) {
                (true, true) => tr("Me, not sent"),
                (true, false) => tr("Me"),
                (false, _) => tr("Them"),
            };
            let when = times.get(i).map_or("", String::as_str);
            let head = RichText::new(format!("{from}, {when}")).size(12.0);
            match picking {
                Some(picked) => {
                    let mut on = picked.contains(&i);
                    let tick = ui.add_enabled(can, egui::Checkbox::new(&mut on, head));
                    if tick.changed() && !picked.remove(&i) {
                        picked.insert(i);
                    }
                }
                None => {
                    ui.label(head.color(t.muted));
                }
            }
            if !said.body.is_empty() {
                let text = egui::Label::new(&said.body);
                ui.add(text.wrap().halign(Align::Min));
            }
            for file in &said.files {
                ui.add(egui::Label::new(RichText::new(file).color(t.muted)).wrap());
            }
        });
    }

    /// The box for a new text: who gets it, what it says, and from which SIM.
    fn write_box(&mut self, ui: &mut egui::Ui, t: &Tokens, can: bool) {
        let tab = &mut self.manage.texts;
        let answer = tab.open.is_some();
        let book = tab.listed.as_ref().map_or(&[][..], |l| &l.texts.book);
        let Some(writing) = &mut tab.writing else {
            return;
        };
        if !writing.ready {
            return;
        }
        if !answer {
            recipients(ui, t, writing, book);
        }
        let box_ = egui::TextEdit::multiline(&mut writing.body)
            .hint_text(tr("Write a text"))
            .desired_rows(if answer { 2 } else { 5 })
            .desired_width(f32::INFINITY);
        named(&ui.add(box_), tr("Write a text"));
        let parts = texts::parts(&writing.body);
        let (mut send, mut cancel) = (false, false);
        ui.horizontal_wrapped(|ui| {
            let someone = !writing.to.is_empty() || !writing.typed.trim().is_empty();
            let label = match writing.to.len() {
                0 | 1 => tr("Send").to_string(),
                n => tf!("Send to {} people", count(n)),
            };
            send = primary(ui, t, &label, can && parts > 0 && someone);
            cancel = quiet(ui, t, tr("Cancel"), can).clicked();
            if writing.sims.len() > 1 {
                sim_choice(ui, writing);
            }
            // Each part is one text to the network, and may be charged as one.
            if parts > 1 {
                let said = tf!("Goes out as {} texts to each person.", count(parts));
                ui.label(txt(&said, 13.0, 400.0, t.muted));
            }
        });
        if let Some(problem) = &writing.problem {
            ui.add(egui::Label::new(txt(&translate(problem), 13.0, 400.0, t.error)).wrap());
        }
        if cancel {
            tab.writing = None;
            return;
        }
        if send {
            match take_typed(writing) {
                Err(problem) => writing.problem = Some(problem),
                Ok(()) => {
                    writing.problem = None;
                    let to: Vec<String> = writing.to.iter().map(|(_, n)| n.clone()).collect();
                    let (body, sim) = (writing.body.clone(), writing.sim.clone());
                    self.on_texts(move |phone, say| {
                        texts::send(phone, &to, &body, sim.as_deref(), say).map(News::Sent)
                    });
                }
            }
        }
    }

    /// The ages to choose from.
    fn older_texts(&mut self, ui: &mut egui::Ui, t: &Tokens, can: bool) -> Option<Show> {
        let tab = &self.manage.texts;
        let mut chats = tab.in_question();
        let about = match (chats.next(), chats.next(), tab.chosen.is_empty()) {
            (Some(chat), None, _) => tf!("Delete messages with {} older than:", chat.who()),
            (.., true) => tr("Delete messages of every conversation older than:").to_string(),
            _ => tr("Delete messages of the chosen conversations older than:").to_string(),
        };
        ui.add(egui::Label::new(txt(&about, 13.0, 600.0, t.ink)).wrap());
        let mut next = None;
        ui.horizontal_wrapped(|ui| {
            for (months, label) in AGES {
                if quiet(ui, t, tr(label), can).clicked() {
                    let chats: Vec<&Chat> = self.manage.texts.in_question().collect();
                    let before = texts::months_ago(months);
                    let messages = texts::older_than(chats.iter().copied(), before);
                    let what = names_of(chats.iter().map(|c| c.who()));
                    next = Some(Show::Delete(Going { messages, what }));
                }
            }
            if quiet(ui, t, tr("Cancel"), true).clicked() {
                next = Some(Show::Nothing);
            }
        });
        next
    }

    /// The question before messages are deleted.
    fn delete_texts(
        &mut self,
        ui: &mut egui::Ui,
        t: &Tokens,
        can: bool,
        going: &Going,
    ) -> Option<Show> {
        let n = going.messages.len();
        if n == 0 {
            ui.label(tr("There are no messages that old."));
        } else {
            let said = tf!("Delete {} from the phone: {}?", messages(n), going.what);
            ui.add(egui::Label::new(txt(&said, 13.0, 600.0, t.error)).wrap());
            let note = tr(
                "A copy goes into the phone's backup first, so they can be put back. The phone then asks to make Phone Backup Helper its messages app: say yes, and your own app is put back right after.",
            );
            ui.add(egui::Label::new(txt(note, 13.0, 400.0, t.ink)).wrap());
        }
        let mut next = None;
        ui.horizontal(|ui| {
            if n > 0 && primary(ui, t, tr("Delete from the phone"), can) {
                let gone = going.messages.clone();
                self.on_texts(move |phone, say| {
                    texts::delete(phone, &gone, say).map(News::Deleted)
                });
            }
            if quiet(ui, t, tr("Cancel"), can).clicked() {
                next = Some(Show::Nothing);
            }
        });
        next
    }

    /// The copies kept before messages were deleted, each to be put back.
    fn kept_texts(
        &mut self,
        ui: &mut egui::Ui,
        t: &Tokens,
        can: bool,
        kept: &[Kept],
    ) -> Option<Show> {
        let mut next = None;
        ui.horizontal(|ui| {
            if quiet(ui, t, tr("Back"), can).clicked() {
                next = Some(Show::Nothing);
            }
        });
        let note = if kept.is_empty() {
            tr("No messages were deleted from here yet.")
        } else {
            tr("Messages deleted from here. Those the phone still has are not added twice.")
        };
        ui.add(egui::Label::new(txt(note, 13.0, 400.0, t.ink)).wrap());
        egui::ScrollArea::vertical()
            .id_salt("kept")
            .auto_shrink(false)
            .show(ui, |ui| {
                for copy in kept {
                    let what = format!("{} · {}", copy.when, messages(copy.messages));
                    let who = names_of(copy.who.iter().map(String::as_str));
                    if copy_row(ui, t, can, &what, &who) {
                        let copy = copy.clone();
                        self.on_texts(move |phone, say| {
                            texts::put_back(phone, &copy, say).map(News::Deleted)
                        });
                    }
                }
            });
        next
    }
}

/// Who gets the text: each with a button that takes them off, and a box to add more by name or
/// number.
fn recipients(ui: &mut egui::Ui, t: &Tokens, writing: &mut Writing, book: &[(String, String)]) {
    let shown = |(name, number): &(String, String)| match name.is_empty() {
        true => number.clone(),
        false => format!("{name} · {number}"),
    };
    let mut gone = None;
    ui.horizontal_wrapped(|ui| {
        for (i, to) in writing.to.iter().enumerate() {
            let label = format!("{}  ×", shown(to));
            let r = quiet(ui, t, &label, true);
            r.widget_info(|| {
                let name = format!("{label}, {}", tr("Remove"));
                egui::WidgetInfo::labeled(egui::Role::Button, true, name)
            });
            if r.clicked() {
                gone = Some(i);
            }
        }
    });
    if let Some(i) = gone {
        writing.to.remove(i);
    }
    if writing.to.len() >= MOST {
        ui.label(tf!("A text goes to at most {} people at once.", MOST));
        return;
    }
    let r = ui.add(
        egui::TextEdit::singleline(&mut writing.typed)
            .hint_text(tr("To: a name or number"))
            .desired_width(f32::INFINITY),
    );
    let entered = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
    let words = writing.typed.trim().to_lowercase();
    if words.is_empty() {
        return;
    }
    let found: Vec<&(String, String)> = book
        .iter()
        .filter(|(name, number)| {
            name.to_lowercase().contains(&words) || texts::number_has(number, &words)
        })
        .filter(|to| !writing.to.contains(to))
        .take(SUGGESTED)
        .collect();
    let mut add = None;
    ui.horizontal_wrapped(|ui| {
        for to in &found {
            if quiet(ui, t, &shown(to), true).clicked() {
                add = Some((*to).clone());
            }
        }
    });
    if let Some(to) = add {
        writing.to.push(to);
        writing.typed.clear();
        writing.problem = None;
        r.request_focus();
    } else if entered {
        writing.problem = take_typed(writing).err();
        r.request_focus();
    }
}

/// Moves the numbers typed to those the text goes to.
fn take_typed(writing: &mut Writing) -> Result<(), String> {
    if !writing.typed.trim().is_empty() {
        for number in texts::numbers_in(&writing.typed)? {
            let there = |(_, n): &(String, String)| texts::same_number(n, &number);
            if !writing.to.iter().any(there) {
                writing.to.push((String::new(), number));
            }
        }
        writing.typed.clear();
    }
    match writing.to.len() > MOST {
        true => Err(tf!("A text goes to at most {} people at once.", MOST)),
        false => Ok(()),
    }
}

/// The choice of the SIM a text goes out from.
fn sim_choice(ui: &mut egui::Ui, writing: &mut Writing) {
    let now = writing
        .sims
        .iter()
        .find(|s| Some(&s.id) == writing.sim.as_ref());
    let r = egui::ComboBox::from_id_salt("sim")
        .selected_text(now.map_or("", |s| s.name.as_str()))
        .show_ui(ui, |ui| {
            for sim in &writing.sims {
                ui.selectable_value(&mut writing.sim, Some(sim.id.clone()), &sim.name);
            }
        });
    named(&r.response, tr("SIM card to send from"));
}
