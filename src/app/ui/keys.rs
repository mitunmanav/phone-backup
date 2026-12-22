//! The keyboard shortcuts: what each does, and the page that lists them.

use crate::*;
use egui::{Key, KeyboardShortcut, Modifiers};

/// The search box of the page on screen, so that Ctrl+F finds it whatever the page. A page has
/// at most one.
pub(crate) const FIND_BOX: &str = "find-box";

#[derive(Clone, Copy, PartialEq, Debug)]
enum Act {
    Backup,
    Restore,
    Press,
    Find,
    Again,
    Help,
}

const fn ctrl(key: Key) -> KeyboardShortcut {
    KeyboardShortcut::new(Modifiers::COMMAND, key)
}

const fn plain(key: Key) -> KeyboardShortcut {
    KeyboardShortcut::new(Modifiers::NONE, key)
}

const SHORTCUTS: [(KeyboardShortcut, Act); 6] = [
    (ctrl(Key::B), Act::Backup),
    (ctrl(Key::R), Act::Restore),
    (ctrl(Key::Enter), Act::Press),
    (ctrl(Key::F), Act::Find),
    (plain(Key::F5), Act::Again),
    (plain(Key::F1), Act::Help),
];

/// The keys as their page lists them. The last ones are egui's own or handled where they are used.
const LIST: [(&str, &str); 11] = [
    (msg!("Ctrl + B"), msg!("Open Back up")),
    (msg!("Ctrl + R"), msg!("Open Restore")),
    (msg!("Ctrl + Enter"), msg!("Press the page's main button")),
    (
        msg!("Ctrl + F"),
        msg!("Search on this page, or in every backup"),
    ),
    ("F5", msg!("Look again for phones, backups and files")),
    ("F1", msg!("Open the help on connecting a phone")),
    (
        msg!("Esc"),
        msg!("Close a dialog or go back. While a job runs, ask whether to stop it"),
    ),
    (
        msg!("Tab, Shift + Tab"),
        msg!("Go to the next or the last control"),
    ),
    (
        msg!("Space or Enter"),
        msg!("Press the control with the ring around it"),
    ),
    (
        msg!("Ctrl + plus or minus"),
        msg!("Make everything bigger or smaller"),
    ),
    (msg!("Ctrl + 0"), msg!("Back to the usual size")),
];

impl App {
    /// Runs the shortcut pressed in this frame, if any. A dialog and the intro keep the keys to
    /// themselves.
    pub(crate) fn shortcuts(&mut self, ctx: &egui::Context) {
        self.press_main = false;
        if self.dialog_open() || self.intro.is_some() {
            return;
        }
        let pressed = ctx.input_mut(|i| {
            // AltGr is Ctrl and Alt together: on many keyboards it types a letter.
            if i.modifiers.alt {
                return None;
            }
            SHORTCUTS
                .iter()
                .find(|(keys, _)| i.consume_shortcut(keys))
                .map(|(_, act)| *act)
        });
        match pressed {
            Some(Act::Backup) => self.go(Tab::Backup),
            Some(Act::Restore) => self.go(Tab::Restore),
            Some(Act::Press) => self.press_main = true,
            Some(Act::Find) => self.find(ctx),
            Some(Act::Again) => self.look_again(),
            Some(Act::Help) if self.tab != Tab::Help => {
                self.help_from = match self.tab {
                    Tab::Backup | Tab::Restore | Tab::Transfer => self.tab,
                    _ => Tab::Settings,
                };
                self.go(Tab::Help);
            }
            Some(Act::Help) | None => {}
        }
    }

    /// Puts the cursor in the page's search box, or opens the search over every backup on a page
    /// without one.
    fn find(&mut self, ctx: &egui::Context) {
        let has_box = match self.tab {
            Tab::Read | Tab::Search => true,
            Tab::Phone => self.phone_searchable(),
            _ => false,
        };
        if has_box {
            ctx.memory_mut(|m| m.request_focus(egui::Id::unique(FIND_BOX)));
        } else if !self.running() {
            self.go(Tab::Tools);
            self.open_search();
        }
    }

    /// Looks again at what the page shows. Phones are followed all the time, so this is for when
    /// something seems missed. A running job's page is left alone.
    fn look_again(&mut self) {
        if self.running() {
            return;
        }
        self.lookout.look_again();
        match self.tab {
            Tab::Restore | Tab::Tools => self.go(self.tab),
            Tab::Phone => self.refresh_phone(),
            _ => {}
        }
    }

    /// Esc on the page of a running job asks whether to stop it, as its Stop button does. True
    /// when it asked.
    pub(crate) fn esc_asks_to_stop(&mut self) -> bool {
        if side_page(self.tab) {
            return false;
        }
        if self.busy.load(Ordering::Relaxed) {
            if self.job == Job::Delete || self.cancel.stopped() {
                return false;
            }
            (self.confirm_close, self.stop_only) = (true, true);
            return true;
        }
        let stops = self
            .tool_busy
            .is_some_and(|id| lifecycle::tool_can_stop(id) && !self.tool_cancel.stopped());
        self.stop_tool |= stops;
        stops
    }
}

/// The list on the Keyboard shortcuts page.
pub(crate) fn keys_list(ui: &mut egui::Ui, t: &Tokens) {
    for (keys, what) in LIST {
        ui.horizontal_top(|ui| {
            let (r, _) = ui.allocate_exact_size(vec2(160.0, 20.0), egui::Sense::hover());
            put_said(
                ui,
                r.min,
                Align2::LEFT_TOP,
                txt(tr(keys), 13.0, 600.0, t.ink),
                r.width(),
            );
            ui.add(egui::Label::new(txt(tr(what), 13.0, 400.0, t.ink)).wrap());
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app() -> App {
        App::with(
            egui::Context::default(),
            crate::prefs::Prefs::from_kv(|_| None, env::temp_dir()),
        )
    }

    /// One frame with `key` pressed, seen by the shortcuts and then by Esc's own rules.
    fn press(app: &mut App, modifiers: Modifiers, key: Key) {
        let _alone = crate::jobs::FILE_DIALOG_TESTS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let ctx = app.ctx.clone();
        let input = egui::RawInput {
            events: vec![
                egui::Event::ModifiersChanged(modifiers),
                egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers,
                },
            ],
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            let open = app.dialog_open();
            app.shortcuts(ui.ctx());
            app.esc_after_dialogs(ui.ctx(), open);
        });
        out.textures_delta.clear();
    }

    #[test]
    fn ctrl_and_a_letter_open_a_page_but_altgr_and_a_letter_do_not() {
        let mut app = app();
        app.intro = None;
        press(&mut app, Modifiers::CTRL | Modifiers::COMMAND, Key::R);
        assert!(app.tab == Tab::Restore);
        press(
            &mut app,
            Modifiers::CTRL | Modifiers::COMMAND | Modifiers::ALT,
            Key::B,
        );
        assert!(app.tab == Tab::Restore);
        press(&mut app, Modifiers::CTRL | Modifiers::COMMAND, Key::B);
        assert!(app.tab == Tab::Backup);
    }

    #[test]
    fn an_open_dialog_keeps_the_keys_from_the_page() {
        let mut app = app();
        app.intro = None;
        app.stop_tool = true;
        press(&mut app, Modifiers::CTRL | Modifiers::COMMAND, Key::R);
        assert!(app.tab == Tab::Backup);
    }

    #[test]
    fn f1_opens_help_and_esc_leads_back_to_the_page() {
        let mut app = app();
        app.intro = None;
        app.tab = Tab::Transfer;
        press(&mut app, Modifiers::NONE, Key::F1);
        assert!(app.tab == Tab::Help);
        press(&mut app, Modifiers::NONE, Key::Escape);
        assert!(app.tab == Tab::Transfer);
    }

    #[test]
    fn ctrl_f_opens_the_search_over_every_backup_where_the_page_has_no_box() {
        let mut app = app();
        app.intro = None;
        press(&mut app, Modifiers::CTRL | Modifiers::COMMAND, Key::F);
        assert!(app.tab == Tab::Search);
    }

    #[test]
    fn esc_asks_before_it_stops_a_job_and_never_stops_a_delete() {
        let mut app = app();
        app.intro = None;
        app.job = Job::Backup;
        app.busy.store(true, Ordering::Relaxed);
        press(&mut app, Modifiers::NONE, Key::Escape);
        assert!(app.confirm_close && app.stop_only);
        assert!(!app.cancel.stopped());

        app.confirm_close = false;
        app.job = Job::Delete;
        press(&mut app, Modifiers::NONE, Key::Escape);
        assert!(!app.confirm_close);

        // On Settings, opened meanwhile, Esc is not about the job.
        app.job = Job::Backup;
        app.tab = Tab::Settings;
        press(&mut app, Modifiers::NONE, Key::Escape);
        assert!(!app.confirm_close);
        app.busy.store(false, Ordering::Relaxed);
    }

    #[test]
    fn every_shortcut_stands_in_the_list_of_keys() {
        let ctx = egui::Context::default();
        for (keys, act) in SHORTCUTS {
            let name = ctx.format_shortcut(&keys).replace('+', " + ");
            assert!(
                LIST.iter().any(|(listed, _)| *listed == name),
                "{act:?}: {name}"
            );
        }
    }
}
