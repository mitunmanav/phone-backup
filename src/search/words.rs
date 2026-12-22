//! The words looked for.

/// What was typed, as separate words in lower case.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Words(Vec<String>);

impl Words {
    pub fn of(typed: &str) -> Words {
        Words(
            typed
                .split_whitespace()
                .map(|word| {
                    let lower = word.to_lowercase();
                    digits(&lower).unwrap_or(lower)
                })
                .collect(),
        )
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Where in `text` the first of the words is, as a byte place; None when none is there.
    pub fn first_in(&self, text: &str) -> Option<usize> {
        let lower = text.to_lowercase();
        // A letter whose small form is longer would move the places: then none is given.
        let same = lower.len() == text.len();
        self.0
            .iter()
            .filter_map(|w| lower.find(w.as_str()))
            .min()
            .filter(|_| same)
    }

    /// True when every word is in `text` or `about`, in any letter case. A phone number is found
    /// however it is written: "98765 43210" in "+91-9876543210".
    pub fn are_in(&self, text: &str, about: &str) -> bool {
        let (text, about) = (text.to_lowercase(), about.to_lowercase());
        let numbers = || joined(&text) + " " + &joined(&about);
        !self.0.is_empty()
            && self.0.iter().all(|w| {
                text.contains(w.as_str())
                    || about.contains(w.as_str())
                    || (is_number(w) && numbers().contains(w.as_str()))
            })
    }
}

fn is_number(word: &str) -> bool {
    word.len() >= 4 && word.bytes().all(|b| b.is_ascii_digit())
}

/// A typed phone number without its marks; None for a word that is not one.
fn digits(word: &str) -> Option<String> {
    let mark = |c: char| "+-().".contains(c);
    let bare: String = word.chars().filter(|c| !mark(*c)).collect();
    (word.contains(mark) && is_number(&bare)).then_some(bare)
}

/// `text` with the marks and spaces inside its numbers taken out: "+91 98765-43210" becomes
/// "+919876543210".
fn joined(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut held = String::new();
    for c in text.chars() {
        let in_number = out.ends_with(|c: char| c.is_ascii_digit());
        if c.is_ascii_digit() {
            // Marks between two digits: one number goes on.
            held.clear();
            out.push(c);
        } else if in_number && " -().".contains(c) {
            held.push(c);
        } else {
            out.push_str(&held);
            held.clear();
            out.push(c);
        }
    }
    out + &held
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_word_must_be_there_in_any_case_and_order() {
        let words = Words::of("  LUNCH  ann ");
        assert!(words.are_in("Lunch today?", "Ann Lee"));
        assert!(words.are_in("Ann had lunch", ""));
        assert!(!words.are_in("Lunch today?", "Bob"));
        assert!(!Words::of("  ").are_in("anything", ""));
    }

    #[test]
    fn a_phone_number_is_found_however_it_is_written() {
        for typed in ["9876543210", "98765-43210", "+919876543210", "43210"] {
            let words = Words::of(typed);
            for kept in ["+91 98765-43210", "+919876543210", "(+91) 98765 43210"] {
                assert!(words.are_in(kept, ""), "{typed} in {kept}");
            }
        }
        // Two numbers beside each other are still told from words.
        assert!(!Words::of("1234").are_in("12:34", ""));
        assert!(!Words::of("5555").are_in("room 55, bus 55", ""));
    }
}
