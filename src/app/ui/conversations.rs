//! Single conversations: the list to tick in Choose what to back up and in the restore's own
//! dialog, read from a backup on this computer.

use crate::*;
use phone_backup::conversations::Conversation;

/// The conversations of a backup folder, by folder: None inside while they are read.
pub(crate) type ConversationList = Option<(PathBuf, Option<Result<Vec<Conversation>, String>>)>;

const RESTORE_TITLE: &str = msg!("Conversations to restore");
pub(crate) const NEEDS_A_BACKUP: &str =
    msg!("Back this phone up once with Messages on, then choose its conversations here.");
const NONE_SAVED: &str = msg!("This backup holds no text or picture messages.");
/// Under the list: what a choice does and does not cover.
const CHOICE_NOTE: &str = msg!(
    "A picture message sent to several people goes with the first of them, as on the Read page. Conversations that start after this backup are left out until you tick them."
);

/// Ticks for each conversation in `list`, with a box to find one by name or number.
pub(crate) fn conversation_choice(
    ui: &mut egui::Ui,
    t: &Tokens,
    chosen: &mut BTreeSet<String>,
    list: &[Conversation],
    filter: &mut String,
) {
    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(filter)
                .hint_text(tr("Find a name or number"))
                .desired_width(180.0),
        );
        if ui.small_button(tr("All")).clicked() {
            chosen.extend(list.iter().map(|c| c.key.clone()));
        }
        if ui.small_button(tr("None")).clicked() {
            chosen.clear();
        }
    });
    let words = filter.trim().to_lowercase();
    egui::ScrollArea::vertical()
        .id_salt("choose_conversations")
        .max_height(200.0)
        .show(ui, |ui| {
            for c in list
                .iter()
                .filter(|c| c.who.to_lowercase().contains(&words))
            {
                let mut on = chosen.contains(&c.key);
                ui.horizontal(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(
                            RichText::new(format!("{}, {}", messages(c.messages), c.when))
                                .color(t.muted),
                        );
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                            if ui.checkbox(&mut on, c.who.as_str()).changed() {
                                if on {
                                    chosen.insert(c.key.clone());
                                } else {
                                    chosen.remove(&c.key);
                                }
                            }
                        });
                    });
                });
            }
        });
    let picked = list.iter().filter(|c| chosen.contains(&c.key)).count();
    ui.label(
        RichText::new(tf!(
            "{} of {} conversations chosen.",
            picked,
            count(list.len())
        ))
        .color(t.muted),
    );
    ui.add(egui::Label::new(RichText::new(tr(CHOICE_NOTE)).color(t.muted)).wrap());
}

/// "1 message", "1,280 messages".
fn messages(n: usize) -> String {
    match n {
        1 => tr("1 message").into(),
        n => tf!("{} messages", count(n)),
    }
}

/// The choice in a line under a button: all, or how many.
pub(crate) fn conversations_line(chosen: Option<&BTreeSet<String>>) -> String {
    match chosen.map(BTreeSet::len) {
        None => tr("Conversations: all…").into(),
        Some(1) => tr("Conversations: 1 chosen…").into(),
        Some(n) => tf!("Conversations: {} chosen…", n),
    }
}

impl App {
    /// Reads the conversations of the backup at `root`, unless they are read or being read.
    pub(crate) fn read_conversations(&mut self, root: &Path) {
        if self
            .conversation_list
            .as_ref()
            .is_some_and(|(at, _)| at == root)
        {
            return;
        }
        self.conversation_list = Some((root.to_path_buf(), None));
        let at = root.to_path_buf();
        self.later(
            move || phone_backup::conversations::in_backup(&at).map_err(|e| e.to_string()),
            |app, r| {
                let list = r.and_then(|r| r);
                if let Some((_, slot @ None)) = &mut app.conversation_list {
                    *slot = Some(list);
                }
            },
        );
    }

    /// The list read for `root`: None while it is not read yet.
    pub(crate) fn conversations_of(
        &self,
        root: &Path,
    ) -> Option<&Option<Result<Vec<Conversation>, String>>> {
        self.conversation_list
            .as_ref()
            .filter(|(at, _)| at == root)
            .map(|(_, list)| list)
    }

    /// The restore's own choice of conversations for the backup at `root`, while it is open.
    pub(crate) fn restore_conversations_dialog(&mut self, ctx: &egui::Context, t: &Tokens) {
        let Some(root) = self.choosing_conversations.clone() else {
            return;
        };
        self.read_conversations(&root);
        let list = self.conversations_of(&root).cloned().flatten();
        let mut chosen = self
            .restore_conversations
            .as_ref()
            .filter(|(at, _)| *at == root)
            .map(|(_, c)| c.clone());
        let filter = &mut self.conversation_filter;
        let close = dialog(
            ctx,
            "restore_conversations",
            tr(RESTORE_TITLE),
            460.0,
            tr("Done"),
            |ui| {
                let mut some = chosen.is_some();
                if ui
                    .checkbox(&mut some, tr("Only the conversations I choose"))
                    .changed()
                {
                    chosen = some.then(|| match &list {
                        // Every conversation ticked at first, so one can be left out.
                        Some(Ok(list)) => list.iter().map(|c| c.key.clone()).collect(),
                        _ => BTreeSet::new(),
                    });
                }
                if let Some(chosen) = &mut chosen {
                    conversation_rows(ui, t, chosen, list.as_ref(), filter);
                }
            },
        );
        self.restore_conversations = chosen.map(|c| (root, c));
        if close {
            self.choosing_conversations = None;
        }
    }
}

/// The list in a dialog: read, being read, failed or empty.
pub(crate) fn conversation_rows(
    ui: &mut egui::Ui,
    t: &Tokens,
    chosen: &mut BTreeSet<String>,
    list: Option<&Result<Vec<Conversation>, String>>,
    filter: &mut String,
) {
    match list {
        None => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(tr("Reading the backup's messages…"));
            });
        }
        Some(Err(e)) => {
            ui.label(RichText::new(translate(e)).color(t.warning));
        }
        Some(Ok(list)) if list.is_empty() => {
            ui.label(RichText::new(tr(NONE_SAVED)).color(t.muted));
        }
        Some(Ok(list)) => conversation_choice(ui, t, chosen, list, filter),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_button_says_how_many_conversations_are_chosen() {
        assert_eq!(conversations_line(None), "Conversations: all…");
        assert_eq!(
            conversations_line(Some(&["7700900123".to_string()].into())),
            "Conversations: 1 chosen…"
        );
        assert_eq!(
            conversations_line(Some(&BTreeSet::new())),
            "Conversations: 0 chosen…"
        );
    }

    #[test]
    fn counts_of_messages_read_as_words() {
        assert_eq!(messages(1), "1 message");
        assert_eq!(messages(1280), "1,280 messages");
    }
}
