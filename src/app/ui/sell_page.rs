//! The Ready to sell page, opened from Tools: four steps before a phone gets a new owner. The app
//! looks at the phone and opens its Settings; the user does every step there and says so here.

use crate::*;
use phone_backup::sell::{self, Backup, Facts};

/// The page's state: the phone it is about, what the phone said, and what the user ticked. It
/// stays when the phone is unplugged, since a reset phone no longer answers.
pub(crate) struct Sell {
    /// The phone's serial and model.
    phone: (String, String),
    facts: Option<Facts>,
    /// Why the phone could not be looked at.
    error: Option<String>,
    /// Something changed since it was looked at: it is looked at again once it can be.
    pub(crate) look_again: bool,
    no_backup: bool,
    signed_out: bool,
    cards_out: bool,
    reset: bool,
}

/// Which of the four steps are done.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Steps {
    backup: bool,
    accounts: bool,
    cards: bool,
    reset: bool,
}

impl Steps {
    /// Everything that must come before the reset is done.
    fn may_reset(self) -> bool {
        self.backup && self.accounts && self.cards
    }

    fn all(self) -> bool {
        self.may_reset() && self.reset
    }
}

impl Sell {
    fn of(phone: (String, String)) -> Self {
        Sell {
            phone,
            facts: None,
            error: None,
            look_again: true,
            no_backup: false,
            signed_out: false,
            cards_out: false,
            reset: false,
        }
    }

    pub(crate) fn show(&mut self, looked: Result<Facts, String>) {
        match looked {
            Ok(facts) => (self.facts, self.error) = (Some(facts), None),
            Err(why) => self.error = Some(why),
        }
    }

    /// The steps done, when `checked` is the backup last checked whole and well.
    fn steps(&self, checked: Option<&Path>) -> Steps {
        let facts = self.facts.as_ref();
        let backup = facts.and_then(|f| f.backup.as_ref());
        let accounts = match facts.and_then(Facts::locking) {
            Some(locking) => locking.is_empty(),
            None => self.signed_out,
        };
        Steps {
            backup: self.no_backup
                || backup.is_some_and(|b| b.recent() && Some(b.root.as_path()) == checked),
            accounts,
            cards: self.cards_out,
            reset: self.reset,
        }
    }
}

/// What the page's buttons ask for, done once it is drawn.
enum Ask {
    Back,
    Look,
    Backup,
    Verify(PathBuf),
    Accounts,
    Settings,
}

impl App {
    /// Opens the page for the connected phone, or for the one it was about when none is.
    pub(crate) fn open_sell_page(&mut self) {
        self.open_sell_page_for(self.adb_phone());
    }

    /// Opens the page for `phone`, its serial and model.
    pub(crate) fn open_sell_page_for(&mut self, phone: Option<(String, String)>) {
        match phone {
            Some(phone) if self.sell.as_ref().is_none_or(|s| s.phone.0 != phone.0) => {
                self.sell = Some(Sell::of(phone));
            }
            None if self.sell.is_none() => return,
            _ => {}
        }
        self.go(Tab::Sell);
    }

    /// Looks at the phone as a Tools job.
    fn look_at_sold(&mut self) {
        let dest = self.dest.clone();
        let Some(sell) = &mut self.sell else {
            return;
        };
        sell.look_again = false;
        let (serial, model) = sell.phone.clone();
        self.run_tool("sell", move |say| {
            say(tr("Looking at the phone…").into());
            let phone = phone::AdbDevice::new(serial);
            tools::Done::Sell(sell::look(&phone, &model, &dest))
        });
    }

    /// Opens a page of the phone's own Settings as a Tools job.
    fn open_on_sold(&mut self, open: fn(&dyn phone::Device) -> Result<(), String>) {
        let Some(serial) = self.sell.as_ref().map(|s| s.phone.0.clone()) else {
            return;
        };
        self.run_tool("sell", move |_| {
            let opened = open(&phone::AdbDevice::new(serial));
            tools::Done::Text(
                opened
                    .map(|()| tr("Look at the phone: its Settings are open.").to_string())
                    .map_err(Into::into),
            )
        });
    }

    /// The Ready to sell page.
    pub(crate) fn sell_page(&mut self, ui: &mut egui::Ui, t: &Tokens) {
        let here: Vec<String> = self
            .phones
            .iter()
            .flatten()
            .filter_map(|p| match p {
                Phone::Adb { serial, .. } => Some(serial.clone()),
                _ => None,
            })
            .collect();
        let busy = self.running();
        let checked = self
            .verified
            .as_ref()
            .and_then(|(folder, r)| r.is_ok().then_some(folder.clone()));
        let said = self.tool_result("sell").cloned();
        let Some(sell) = &mut self.sell else {
            self.go(Tab::Tools);
            return;
        };
        let connected = here.contains(&sell.phone.0);
        let look = sell.look_again && connected && !busy;
        let can = connected && !busy;
        let done = sell.steps(checked.as_deref());
        let mut ask = None;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if ui.link(tr("Tools")).clicked() {
                ask = Some(Ask::Back);
            }
            ui.label(RichText::new("›").color(t.muted));
            let title = tf!("Get {} ready to sell", sell.phone.1);
            ui.add(egui::Label::new(title).truncate());
        });
        ui.horizontal_wrapped(|ui| {
            if quiet(ui, t, tr("Check the phone again"), can).clicked() {
                ask = Some(Ask::Look);
            }
            if busy {
                ui.add(egui::Spinner::new().size(16.0));
            }
        });
        let note = |ui: &mut egui::Ui, words: &str, color: Color32| {
            ui.add(egui::Label::new(txt(&translate(words), 13.0, 400.0, color)).wrap());
        };
        match (&sell.error, &said) {
            (Some(why), _) | (None, Some(Err(why))) => note(ui, why, t.error),
            (None, Some(Ok(words))) => note(ui, words, t.accent),
            _ if !connected && !done.all() => note(
                ui,
                tr(
                    "The phone is not connected. After its reset that is as it should be; before it, plug the phone in with USB debugging on.",
                ),
                t.muted,
            ),
            _ => {}
        }
        ui.add_space(8.0);
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show(ui, |ui| {
                if done.all() {
                    result_box(t).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(txt(tr("Safe to hand over"), 18.0, 600.0, t.accent));
                        note(
                            ui,
                            tr("Its backup stays on this computer. Take off the case and wipe the screen."),
                            t.ink,
                        );
                    });
                    ui.add_space(8.0);
                }
                step(ui, t, 1, tr("A backup you can trust"), done.backup, |ui| {
                    ask = backup_step(ui, t, sell, checked.as_deref(), busy, connected).or(ask.take());
                });
                step(ui, t, 2, tr("Accounts removed"), done.accounts, |ui| {
                    ask = accounts_step(ui, t, sell, can).or(ask.take());
                });
                step(ui, t, 3, tr("SIM, eSIM and memory card out"), done.cards, |ui| {
                    cards_step(ui, t, sell);
                });
                step(ui, t, 4, tr("Reset by the phone itself"), done.reset, |ui| {
                    ask = reset_step(ui, t, sell, can, done.may_reset()).or(ask.take());
                });
                ui.add_space(6.0);
                ui.label(txt(tr("What no backup here holds"), 15.0, 600.0, t.ink));
                for (what, how) in sell::NOT_IN_A_BACKUP {
                    ui.add_space(4.0);
                    ui.label(txt(&translate(what), 13.0, 600.0, t.ink));
                    note(ui, how, t.muted);
                }
            });
        match ask {
            Some(Ask::Back) => self.go(Tab::Tools),
            Some(Ask::Look) => self.look_at_sold(),
            Some(Ask::Backup) => self.go(Tab::Backup),
            Some(Ask::Verify(folder)) => {
                self.go(Tab::Restore);
                self.chosen = Some(folder.clone());
                self.verify(folder);
            }
            Some(Ask::Accounts) => self.open_on_sold(sell::open_accounts),
            Some(Ask::Settings) => self.open_on_sold(sell::open_phone_settings),
            None if look => self.look_at_sold(),
            None => {}
        }
    }
}

/// One step: its number, or a check once it is done, its name, and what `inside` adds.
fn step(
    ui: &mut egui::Ui,
    t: &Tokens,
    n: usize,
    name: &str,
    done: bool,
    inside: impl FnOnce(&mut egui::Ui),
) {
    egui::Frame::new()
        .fill(t.surface)
        .stroke(Stroke::new(1.0, t.line))
        .corner_radius(RADIUS)
        .inner_margin(egui::Margin::symmetric(16, 12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                let (r, mark) = ui.allocate_exact_size(vec2(26.0, 26.0), egui::Sense::hover());
                let state = if done { tr("done") } else { tr("not done yet") };
                mark.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::Role::Label, true, tf!("Step {}, {}", n, state))
                });
                if done {
                    badge(ui, t, r.center(), 1.0);
                } else {
                    ui.painter()
                        .circle_stroke(r.center(), 11.0, Stroke::new(1.5, t.muted));
                    let number = txt(&n.to_string(), 13.0, 600.0, t.ink);
                    put(ui, r.center(), Align2::CENTER_CENTER, number, 20.0);
                }
                ui.label(txt(name, 15.0, 600.0, t.ink));
            });
            inside(ui);
        });
    ui.add_space(8.0);
}

fn words(ui: &mut egui::Ui, t: &Tokens, said: &str) {
    ui.add(egui::Label::new(txt(&translate(said), 13.0, 400.0, t.ink)).wrap());
}

/// What the page says about the phone's backup.
fn backup_words(backup: Option<&Backup>, checked: bool) -> String {
    let Some(b) = backup else {
        return tr("This phone has no backup in the folder this app uses. Back it up first.")
            .into();
    };
    let mut said = tf!(
        "The last backup of this phone was {}.",
        days_ago(b.age_days)
    );
    if !b.recent() {
        said += tr(" Back it up once more, so nothing new is lost.");
    } else if checked {
        said += tr(" Every file in it was checked and is as it was saved.");
    } else {
        said += tr(" Now verify it: every file in it is read and checked.");
    }
    if !b.lacks.is_empty() {
        let lacks: Vec<String> = b.lacks.iter().map(|k| k.to_string()).collect();
        said += &tf!(" It holds no {}.", or_list(&lacks));
    }
    said
}

fn backup_step(
    ui: &mut egui::Ui,
    t: &Tokens,
    sell: &mut Sell,
    checked: Option<&Path>,
    busy: bool,
    connected: bool,
) -> Option<Ask> {
    let Some(facts) = &sell.facts else {
        words(ui, t, tr("The app looks for this phone's last backup."));
        return None;
    };
    let backup = facts.backup.as_ref();
    let whole = backup.is_some_and(|b| Some(b.root.as_path()) == checked);
    words(ui, t, &backup_words(backup, whole));
    let mut ask = None;
    ui.horizontal_wrapped(|ui| {
        if quiet(ui, t, tr("Back up this phone"), !busy && connected).clicked() {
            ask = Some(Ask::Backup);
        }
        if let Some(b) = backup
            && !whole
            && quiet(ui, t, tr("Verify the backup"), !busy).clicked()
        {
            ask = Some(Ask::Verify(b.root.clone()));
        }
    });
    ui.checkbox(
        &mut sell.no_backup,
        tr("I have what I need from this phone without a backup here"),
    );
    ask
}

fn accounts_step(ui: &mut egui::Ui, t: &Tokens, sell: &mut Sell, can: bool) -> Option<Ask> {
    let locking = sell.facts.as_ref().and_then(Facts::locking);
    match &locking {
        Some(list) if list.is_empty() => words(
            ui,
            t,
            tr(
                "No Google, Samsung or Xiaomi account is left on the phone, so its next owner is not locked out.",
            ),
        ),
        Some(list) => {
            let names: Vec<String> = list.iter().map(ToString::to_string).collect();
            words(
                ui,
                t,
                &tf!(
                    "Remove {} on the phone. An account left on it locks the phone after the reset, and only you could open it.",
                    and_list(&names)
                ),
            );
        }
        None => words(
            ui,
            t,
            tr(
                "Remove every Google, Samsung and Xiaomi account on the phone. One left on it locks the phone after the reset, and only you could open it.",
            ),
        ),
    }
    let mut ask = None;
    if locking.as_ref().is_none_or(|l| !l.is_empty()) {
        if quiet(ui, t, tr("Open Accounts on the phone"), can).clicked() {
            ask = Some(Ask::Accounts);
        }
        match locking {
            Some(_) => words(ui, t, tr("Then press Check the phone again.")),
            None => {
                words(
                    ui,
                    t,
                    tr("This phone does not tell the app which accounts it has."),
                );
                ui.checkbox(&mut sell.signed_out, tr("I removed them all"));
            }
        }
    }
    ask
}

fn cards_step(ui: &mut egui::Ui, t: &Tokens, sell: &mut Sell) {
    let (sim, card) = sell
        .facts
        .as_ref()
        .map_or((None, None), |f| (f.sim, f.card));
    let seen = match (sim, card) {
        (Some(true), Some(true)) => {
            tr("A SIM or eSIM is in use, and a memory card is in the phone. ")
        }
        (Some(true), _) => tr("A SIM or eSIM is in use in the phone. "),
        (_, Some(true)) => tr("A memory card is in the phone. "),
        _ => "",
    };
    words(
        ui,
        t,
        &tf!(
            "{}Take out the SIM and the memory card. An eSIM cannot be taken out: move it to your new phone, or delete it in the phone's Settings, under SIMs.",
            seen
        ),
    );
    ui.checkbox(
        &mut sell.cards_out,
        tr("Both are out, and no eSIM of mine is left"),
    );
}

fn reset_step(
    ui: &mut egui::Ui,
    t: &Tokens,
    sell: &mut Sell,
    can: bool,
    ready: bool,
) -> Option<Ask> {
    if !ready {
        words(
            ui,
            t,
            tr("This comes last, once the three steps above are done."),
        );
        sell.reset = false;
        return None;
    }
    let path = sell
        .facts
        .as_ref()
        .map_or(tr("Settings, Reset"), |f| f.reset);
    words(
        ui,
        t,
        &tf!(
            "On the phone, go to {}. If it is not there, search the phone's Settings for \"reset\". The reset deletes everything on the phone for good. This app never starts it.",
            path
        ),
    );
    let mut ask = None;
    if quiet(ui, t, tr("Open Settings on the phone"), can).clicked() {
        ask = Some(Ask::Settings);
    }
    ui.checkbox(
        &mut sell.reset,
        tr("It is reset and shows its welcome screen, without asking for my account"),
    );
    ask
}

#[cfg(test)]
mod tests {
    use super::*;
    use phone_backup::phone::Account;

    fn facts(age: Option<u64>, accounts: Option<Vec<Account>>) -> Facts {
        Facts {
            backup: age.map(|age| Backup {
                root: "Pixel 8_1".into(),
                age_days: Some(age),
                lacks: vec!["messages"],
            }),
            accounts,
            sim: Some(true),
            card: Some(false),
            reset: "Settings, Reset",
        }
    }

    fn page(facts: Facts) -> Sell {
        let mut sell = Sell::of(("serial".into(), "Pixel 8".into()));
        sell.show(Ok(facts));
        sell
    }

    #[test]
    fn a_backup_counts_only_when_recent_and_checked() {
        let fresh = page(facts(Some(1), None));
        let old = page(facts(Some(30), None));
        let root = Path::new("Pixel 8_1");

        assert!(fresh.steps(Some(root)).backup);
        assert!(!fresh.steps(None).backup);
        assert!(!fresh.steps(Some(Path::new("Other_2"))).backup);
        assert!(!old.steps(Some(root)).backup);
        assert!(!page(facts(None, None)).steps(Some(root)).backup);
    }

    #[test]
    fn a_tick_cannot_stand_for_an_account_the_phone_still_lists() {
        let google = Account {
            maker: "Google".into(),
            masked: "a…@gmail.com".into(),
            locks: true,
        };
        let mut left = page(facts(None, Some(vec![google])));
        left.signed_out = true;
        assert!(!left.steps(None).accounts);

        assert!(page(facts(None, Some(Vec::new()))).steps(None).accounts);
        let mut unsaid = page(facts(None, None));
        assert!(!unsaid.steps(None).accounts);
        unsaid.signed_out = true;
        assert!(unsaid.steps(None).accounts);
    }

    #[test]
    fn it_is_safe_to_hand_over_only_after_every_step() {
        let mut sell = page(facts(None, Some(Vec::new())));
        sell.no_backup = true;
        sell.reset = true;
        assert!(!sell.steps(None).all());

        sell.cards_out = true;
        assert!(sell.steps(None).all());
    }

    #[test]
    fn what_the_backup_lacks_is_named() {
        let f = facts(Some(1), None);

        let said = backup_words(f.backup.as_ref(), false);

        assert!(said.contains("It holds no messages"), "{said}");
        assert!(said.contains("verify"), "{said}");
    }
}
