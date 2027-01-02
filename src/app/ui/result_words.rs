//! A restore's own words, sorted for reading: what went wrong or needs the user first, then what
//! went well, one sentence to a line. And what a job that only waits says in their place.

use crate::*;

/// What a sentence that says something went wrong holds. One that slips through is still shown,
/// among the rest.
const TROUBLE: [&str; 27] = [
    "could not",
    "cannot",
    "did not",
    "will not",
    "would not",
    "may not",
    "not put back",
    "not added",
    "not copied",
    "not restored",
    "not connected",
    "not confirmed",
    "not enough",
    "nothing was",
    "no app was",
    "left out",
    "left alone",
    "still on",
    "still the messages app",
    "disconnected",
    "stopped answering",
    "stopped being",
    "took too long",
    "you stopped",
    "changed on this computer",
    "changed since",
    "no longer there",
];

/// Said with one of those words, yet nothing to worry about.
const FINE: [&str; 1] = ["checked by size only"];

/// How a sentence begins that says what to do about the one before it.
const ADVICE: [&str; 16] = [
    "Restore again",
    "Transfer again",
    "Back up",
    "Run Verify",
    "Check ",
    "Allow ",
    "Turn ",
    "Unlock ",
    "Free up",
    "Make sure",
    "In Settings",
    "If the phone",
    "Review ",
    "Nothing was",
    "Files copied so far",
    "What was added so far",
];

/// The sentences of a result: those that say something went wrong, each with its advice, and the
/// rest. Every word of `said` is in one of the two.
pub(crate) fn sorted(said: &str) -> (Vec<String>, Vec<String>) {
    let (mut wrong, mut rest) = (Vec::new(), Vec::new());
    for line in said.lines() {
        let mut after_wrong = false;
        for sentence in sentences(line) {
            let low = sentence.to_lowercase();
            let is_wrong =
                TROUBLE.iter().any(|t| low.contains(t)) && !FINE.iter().any(|f| low.contains(f));
            let advice = ADVICE.iter().any(|a| sentence.starts_with(a));
            match wrong.last_mut() {
                Some(before) if after_wrong && advice => {
                    *before = format!("{before} {sentence}");
                }
                _ if is_wrong => {
                    wrong.push(sentence.to_string());
                    after_wrong = true;
                }
                _ => {
                    rest.push(sentence.to_string());
                    after_wrong = false;
                }
            }
        }
    }
    (wrong, rest)
}

/// Splits a line where a sentence ends: a full stop, a space, then a capital or a digit. Not
/// inside a file's name, such as "/sdcard/Mr. Bean.jpg".
fn sentences(line: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut from = 0;
    for (at, _) in line.match_indices(". ") {
        let next = line[at + 2..].chars().next();
        let word = line[from..at].rsplit(' ').next().unwrap_or_default();
        let half_a_name = word
            .rsplit_once(['/', '\\'])
            .is_some_and(|(_, name)| !name.contains('.'));
        if next.is_some_and(|c| c.is_uppercase() || c.is_ascii_digit()) && !half_a_name {
            out.push(line[from..=at].trim());
            from = at + 2;
        }
    }
    out.push(line[from..].trim());
    out.retain(|s| !s.is_empty());
    out
}

/// What a job that asked for its backup's password says until it is typed: it has not failed,
/// and goes on by itself.
pub(crate) const WAITS_FOR_PASSWORD: &str = "Waiting for the password";
pub(crate) const GOES_ON: &str = "It goes on once you type it.";

/// That a job waits for the password, in the place of its result.
pub(crate) fn waits_for_password(ui: &mut egui::Ui, t: &Tokens) {
    result_box(t).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new(WAITS_FOR_PASSWORD).font(semibold(16.0)));
        ui.label(GOES_ON);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_went_wrong_comes_apart_from_what_went_well() {
        let said = "Copied 1,093 files back to the phone. 47,120 files were already there. 3 files could not be copied, for example /sdcard/DCIM/a.jpg. Restore again to retry. Restart the phone so the Gallery shows the restored photos.\nApps: every saved app is already on the phone.\nAirplane mode is still on: the phone did not answer when Phone Backup turned it off. Turn it off in the phone's quick settings.";

        let (wrong, rest) = sorted(said);

        assert_eq!(
            wrong,
            [
                "3 files could not be copied, for example /sdcard/DCIM/a.jpg. Restore again to retry.",
                "Airplane mode is still on: the phone did not answer when Phone Backup turned it off. Turn it off in the phone's quick settings.",
            ]
        );
        assert_eq!(
            rest,
            [
                "Copied 1,093 files back to the phone.",
                "47,120 files were already there.",
                "Restart the phone so the Gallery shows the restored photos.",
                "Apps: every saved app is already on the phone.",
            ]
        );
    }

    #[test]
    fn a_restore_that_went_well_has_nothing_wrong_in_it() {
        let said = "Copied 12 files back to the phone. 3 files were already there. This phone cannot make checksums, so the copies were checked by size only.\nInstalled 4 of 6 apps. 2 apps were already on the phone.\nContacts: added 10 of 12. 2 were already on the phone.\nSign in again on Pixel 9: Google (m…@gmail.com).";

        assert!(sorted(said).0.is_empty(), "{said}");
    }

    #[test]
    fn a_name_with_a_full_stop_and_a_space_stays_whole() {
        let said = "1 file could not be copied, for example /sdcard/Mr. Bean.jpg.";

        assert_eq!(sorted(said).0, [said]);
    }

    #[test]
    fn no_word_of_a_result_is_lost() {
        let said = "You stopped the restore. 5 files copied back and stay on the phone.\nMessages were not restored: the phone did not make Phone Backup Helper its messages app. Restore again and choose it when the phone asks.";

        let (wrong, rest) = sorted(said);

        let shown = [wrong, rest].concat().join(" ");
        for word in said.split_whitespace() {
            assert!(shown.contains(word), "{word}");
        }
    }
}
