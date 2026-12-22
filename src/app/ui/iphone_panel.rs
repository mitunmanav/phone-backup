//! The Backup page for an iPhone: what to back up, its backup password and what to do when it is
//! not ready yet.

use crate::*;
use phone_backup::phone::IphoneState;

/// Apple's own page with the Apple Devices app for Windows, which brings the iPhone's driver.
const APPLE_DEVICES_PAGE: &str = "https://support.apple.com/118290";

/// What the iPhone part of a backup copies, under the switches.
const IPHONE_PHOTOS: &str = "Photos and videos";
const IPHONE_PERSONAL: &str = "Contacts, messages, calendar, notes and voice memos";
const IPHONE_CALLS: &str = "Include call history";
const IPHONE_CALLS_HOW: &str = "Apple puts call history only in a backup with a password. This gives the iPhone a backup password: you need it again for every backup and for any restore, and Apple cannot get it back for you. It is not saved anywhere by this app.";
const IPHONE_PASSWORD_HOW: &str = "Only if this iPhone already has a backup password (set in the Apple Devices app or iTunes). Leave it empty otherwise.";
const IPHONE_ICLOUD: &str = "Photos kept only in iCloud and Messages in iCloud are not on the iPhone itself, so they are not in its backup.";
pub(crate) const PASSWORDS_DIFFER: &str = "The two passwords are not the same.";
pub(crate) const PASSWORD_EMPTY: &str = "Type a backup password twice to include call history.";

impl App {
    /// (name, how it stands) of each iPhone plugged in.
    pub(crate) fn iphones(&self) -> Vec<(String, IphoneState)> {
        self.phones
            .iter()
            .flatten()
            .filter_map(|p| match p {
                Phone::Iphone { name, state, .. } => Some((name.clone(), *state)),
                _ => None,
            })
            .collect()
    }

    /// Why the iPhone backup cannot start with the passwords as typed, if it cannot.
    pub(crate) fn iphone_password_problem(&self) -> Option<&'static str> {
        let c = &self.iphone_pick;
        if !c.call_history {
            None
        } else if c.new_password.is_empty() {
            Some(PASSWORD_EMPTY)
        } else if c.new_password != c.new_password_again {
            Some(PASSWORDS_DIFFER)
        } else {
            None
        }
    }

    /// The iPhone part of the Backup page: its switches when it is ready, what to do otherwise.
    pub(crate) fn iphone_panel(
        &mut self,
        ui: &mut egui::Ui,
        t: &Tokens,
        iphones: &[(String, IphoneState)],
        idle: bool,
    ) {
        let muted = |s: &str| RichText::new(s).color(t.muted);
        let waiting: Vec<IphoneState> = iphones
            .iter()
            .map(|(_, s)| *s)
            .filter(|s| *s != IphoneState::Ready)
            .collect();
        if let Some(state) = waiting.first() {
            ui.horizontal(|ui| {
                ui.set_min_height(HIT - 14.0);
                ui.label(txt(iphone_title(*state), 13.0, 600.0, t.ink));
            });
            ui.add(egui::Label::new(state.said()).wrap());
            if *state == IphoneState::NoAppleService
                && quiet(ui, t, "Get the Apple Devices app", true).clicked()
            {
                ui.ctx()
                    .open_url(egui::OpenUrl::new_tab(APPLE_DEVICES_PAGE));
            }
            if iphones.len() == waiting.len() {
                return;
            }
            ui.add_space(8.0);
        }
        ui.horizontal(|ui| {
            ui.set_min_height(HIT);
            ui.label(txt("What to back up from the iPhone", 13.0, 600.0, t.ink));
        });
        ui.add_enabled_ui(idle, |ui| {
            let c = &mut self.iphone_pick;
            ui.checkbox(&mut c.photos, IPHONE_PHOTOS);
            ui.checkbox(&mut c.personal, IPHONE_PERSONAL);
            ui.add_enabled_ui(c.personal, |ui| {
                ui.checkbox(&mut c.call_history, IPHONE_CALLS)
                    .on_hover_text(IPHONE_CALLS_HOW);
                if c.call_history {
                    ui.add(egui::Label::new(muted(IPHONE_CALLS_HOW)).wrap());
                    password_row(ui, "New backup password", &mut c.new_password);
                    password_row(ui, "Type it again", &mut c.new_password_again);
                } else {
                    password_row(ui, "iPhone backup password", &mut c.password)
                        .on_hover_text(IPHONE_PASSWORD_HOW);
                    ui.label(muted("Only if you set one in Apple Devices or iTunes."));
                }
            });
        });
        if let Some(why) = self.iphone_password_problem() {
            ui.label(RichText::new(why).color(t.warning));
        }
        ui.add(egui::Label::new(txt(IPHONE_ICLOUD, 12.0, 400.0, t.muted)).wrap());
    }
}

/// One masked password box with its label in front.
fn password_row(ui: &mut egui::Ui, label: &str, text: &mut String) -> egui::Response {
    ui.horizontal(|ui| {
        ui.label(label);
        ui.add(
            egui::TextEdit::singleline(text)
                .password(true)
                .desired_width(200.0),
        )
    })
    .inner
}

/// The heading over an iPhone that is not ready, and the Backup button's title for it.
pub(crate) fn iphone_title(state: IphoneState) -> &'static str {
    match state {
        IphoneState::Ready => "Ready to back up",
        IphoneState::NotTrusted => "Trust this computer on the iPhone",
        IphoneState::Locked => "Unlock the iPhone",
        IphoneState::NoAppleService => "The Apple Devices app is needed",
    }
}

/// The short words under the phone at the top of the page.
pub(crate) fn iphone_hero_words(iphones: &[(String, IphoneState)]) -> Option<(String, String)> {
    match iphones {
        [] => None,
        [(name, state)] => Some((
            name.clone(),
            match state {
                IphoneState::Ready => "iPhone, through Apple's service",
                IphoneState::NotTrusted => "Unlock it and tap Trust",
                IphoneState::Locked => "Unlock it",
                IphoneState::NoAppleService => "Needs the Apple Devices app",
            }
            .to_string(),
        )),
        many => Some((
            format!("{} iPhones", many.len()),
            many.iter()
                .map(|(n, _)| n.as_str())
                .collect::<Vec<_>>()
                .join(", "),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_words_under_an_iphone_say_what_to_do_next() {
        let one = [("Asha's iPhone".to_string(), IphoneState::Locked)];
        assert_eq!(
            iphone_hero_words(&one),
            Some(("Asha's iPhone".into(), "Unlock it".into()))
        );
        let two = [
            ("Asha's iPhone".to_string(), IphoneState::Ready),
            ("Work iPhone".to_string(), IphoneState::NotTrusted),
        ];
        assert_eq!(
            iphone_hero_words(&two),
            Some(("2 iPhones".into(), "Asha's iPhone, Work iPhone".into()))
        );
        assert_eq!(iphone_hero_words(&[]), None);
    }
}
