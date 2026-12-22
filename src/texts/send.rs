//! Texts written on this computer and sent by the phone, to one person or to several one by one.

use super::read::{Texts, list, text, why};
use crate::job::{Waited, poll_until, stopped};
use crate::people::{Halt, Phone};
use crate::phone::conn::Failure;
use crate::phone::helper::Helper;
use std::time::Duration;

/// The most people one text goes to. Past 30 texts in half an hour Android asks on the phone
/// about each one.
pub const MOST: usize = 30;

/// How long after one text the next goes out, so the network does not take them for spam.
const PACE: Duration = Duration::from_secs(1);

/// One SIM of the phone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sim {
    /// The phone's id for it.
    pub id: String,
    /// What the user called it, or its network's name.
    pub name: String,
    /// The one the phone sends texts from unless told otherwise.
    pub usual: bool,
}

/// What became of one text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Sent,
    /// Only the first parts of a long text went out.
    Part,
    /// Not sent, and why, in words for the user.
    Not(&'static str),
    /// The phone did not say: it may have gone out, so it is not sent again.
    Unknown,
}

/// What sending did, and the phone's messages after it.
#[derive(Debug, PartialEq)]
pub struct Sent {
    /// Each number and what became of its text. Those Stop kept from going out are not listed.
    pub outcomes: Vec<(String, Outcome)>,
    /// None when the phone could not be read again afterwards.
    pub texts: Option<Texts>,
}

impl Sent {
    /// Every text went out whole.
    pub fn all(&self) -> bool {
        self.outcomes.iter().all(|(_, o)| *o == Outcome::Sent)
    }
}

/// `text` as a number the phone can send to: its digits, with a leading "+"; None when it is not
/// one.
pub(super) fn number(text: &str) -> Option<String> {
    let text = text.trim();
    let plain = text
        .chars()
        .all(|c| c.is_ascii_digit() || "+-(). \u{a0}".contains(c));
    let digits: String = text.chars().filter(char::is_ascii_digit).collect();
    if !plain || !(3..=15).contains(&digits.len()) {
        return None;
    }
    Some(match text.starts_with('+') {
        true => format!("+{digits}"),
        false => digits,
    })
}

/// Whether two numbers are one, whatever spaces or country code they are written with.
pub fn same_number(a: &str, b: &str) -> bool {
    crate::export::number_key(a) == crate::export::number_key(b)
}

/// Whether the digits typed are in `number`. False for words with letters in them.
pub fn number_has(number: &str, typed: &str) -> bool {
    let digits = |s: &str| -> String { s.chars().filter(char::is_ascii_digit).collect() };
    let typed_digits = digits(typed);
    !typed_digits.is_empty()
        && !typed.chars().any(char::is_alphabetic)
        && digits(number).contains(&typed_digits)
}

/// The numbers in what the user typed, split by commas, semicolons or lines, each once. Err names
/// the first that is not one.
pub fn numbers_in(typed: &str) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = Vec::new();
    for piece in typed.split([',', ';', '\n']).map(str::trim) {
        if piece.is_empty() {
            continue;
        }
        let number = number(piece).ok_or_else(|| format!("{piece} is not a phone number."))?;
        let key = crate::export::number_key(&number);
        if !out.iter().any(|n| crate::export::number_key(n) == key) {
            out.push(number);
        }
    }
    match out.len() {
        0 => Err("Write a phone number first.".into()),
        n if n > MOST => Err(format!("A text goes to at most {MOST} people at once.")),
        _ => Ok(out),
    }
}

/// The letters every phone network sends one byte each; the second row counts twice.
const PLAIN: &str = "@£$¥èéùìòÇ\nØø\rÅåΔ_ΦΓΛΩΠΨΣΘΞÆæßÉ !\"#¤%&'()*+,-./0123456789:;<=>?¡ABCDEFGHIJKLMNOPQRSTUVWXYZÄÖÑÜ§¿abcdefghijklmnopqrstuvwxyzäöñüà";
const DOUBLE: &str = "^{}\\[~]|€\u{c}";

/// How many texts `body` goes out as, which is what the network charges for: 160 letters each, or
/// 70 when one letter is not in the networks' own alphabet; a little less each when they are put
/// together again. 0 for an empty one.
pub fn parts(body: &str) -> usize {
    let size = |c: char| match (PLAIN.contains(c), DOUBLE.contains(c)) {
        (true, _) => Some(1usize),
        (_, true) => Some(2),
        _ => None,
    };
    let plain: Option<usize> = body.chars().map(size).sum();
    let (len, one, many) = match plain {
        Some(len) => (len, 160, 153),
        None => (body.encode_utf16().count(), 70, 67),
    };
    match len {
        0 => 0,
        n if n <= one => 1,
        n => n.div_ceil(many),
    }
}

/// Lets the phone send texts, for the box the user just opened, and gives its SIMs. None for a
/// phone that does not name them: its texts go out from its usual one.
pub fn sims(phone: &Phone, say: &dyn Fn(String)) -> Result<Vec<Sim>, Halt> {
    let helper = phone.helper(say)?;
    helper.allow_sending();
    Ok(helper.items("sims").map_or_else(
        |_| Vec::new(),
        |sims| {
            let sims = sims.iter().map(|s| Sim {
                id: text(s, "sub_id").to_string(),
                name: match (text(s, "name"), text(s, "carrier")) {
                    ("", carrier) => carrier.to_string(),
                    (name, _) => name.to_string(),
                },
                usual: text(s, "default") == "1",
            });
            sims.filter(|s| !s.id.is_empty()).collect()
        },
    ))
}

/// Sends `body` to each of `to`, one by one, from `sim` or the phone's usual one. Stop ends it
/// between two texts. A phone that does not allow it is asked to, and nothing is sent.
pub fn send(
    phone: &Phone,
    to: &[String],
    body: &str,
    sim: Option<&str>,
    say: &dyn Fn(String),
) -> Result<Sent, Halt> {
    if body.trim().is_empty() || to.is_empty() {
        return Err("Write a text and choose who gets it first.".into());
    }
    let helper = phone.helper(say)?;
    helper.allow_sending();
    let mut outcomes = Vec::new();
    for (n, number) in to.iter().take(MOST).enumerate() {
        if n > 0 && !paced(&helper) {
            break;
        }
        say(match to.len() {
            1 => "Sending…".into(),
            of => format!("Sending {} of {of}…", n.saturating_add(1)),
        });
        let outcome = match helper.send_text(number, body, sim) {
            Ok(sent) if sent.sent == sent.parts => Outcome::Sent,
            // A part that got no answer may have gone out too.
            Ok(sent) if sent.why == "no_answer" => Outcome::Unknown,
            Ok(sent) if sent.sent > 0 => Outcome::Part,
            Ok(sent) => Outcome::Not(not_sent(&sent.why)),
            Err(Failure::Stopped) => break,
            Err(Failure::Denied) if n == 0 => {
                helper.ask_sending();
                return Err("Nothing was sent: on the phone, allow Phone Backup Helper to send texts, then press Send again.".into());
            }
            Err(Failure::Lost) => {
                outcomes.push((number.clone(), Outcome::Unknown));
                break;
            }
            Err(Failure::Failed(code)) if code == "too_long" => {
                return Err("This text is too long to send.".into());
            }
            Err(e) if n == 0 => return Err(why(&e).into()),
            Err(_) => Outcome::Not(not_sent("")),
        };
        outcomes.push((number.clone(), outcome));
    }
    if outcomes.is_empty() {
        return Err("Stopped. Nothing was sent.".into());
    }
    Ok(Sent {
        outcomes,
        texts: list(&helper).ok(),
    })
}

/// Waits before the next text. False when Stop was pressed.
fn paced(helper: &Helper) -> bool {
    let waited = poll_until(helper.clock(), PACE, PACE, stopped, || None::<()>);
    waited != Waited::Cancelled
}

fn not_sent(why: &str) -> &'static str {
    match why {
        "radio_off" => "the phone is in flight mode",
        "no_service" => "the phone has no signal",
        "refused" => "the phone or its user refused it",
        _ => "the network did not take it",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_numbers_are_read_and_anything_else_is_named() {
        assert_eq!(
            numbers_in(" +91 98450-12345, 98450 12345;\n(022) 555 0100 ,"),
            Ok(vec!["+919845012345".into(), "0225550100".into()])
        );
        assert_eq!(
            numbers_in("Ann"),
            Err("Ann is not a phone number.".to_string())
        );
        assert!(numbers_in("+").is_err() && numbers_in("12").is_err());
        assert!(numbers_in(" , ").unwrap_err().starts_with("Write"));
        let many: Vec<String> = (1000..1031).map(|n| n.to_string()).collect();
        assert!(numbers_in(&many.join(",")).unwrap_err().contains("30"));
    }

    #[test]
    fn a_long_text_is_counted_as_the_network_counts_it() {
        for (body, n) in [
            (String::new(), 0),
            ("a".repeat(160), 1),
            ("a".repeat(161), 2),
            ("a".repeat(306), 2),
            ("a".repeat(307), 3),
            ("€".repeat(80), 1),
            ("€".repeat(81), 2),
            ("न".repeat(70), 1),
            ("न".repeat(71), 2),
            ("🙂".repeat(36), 2),
        ] {
            assert_eq!(parts(&body), n, "{} letters", body.chars().count());
        }
    }

    mod on_phone {
        use super::*;
        use crate::phone::AdbDevice;

        /// Emulator only: a real phone would send the text, to a number that is nobody's.
        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn a_text_goes_out_and_shows_in_its_conversation() {
            let serial = std::env::var("PB_E2E_SERIAL").expect("PB_E2E_SERIAL");
            if !serial.starts_with("emulator-") {
                return;
            }
            let device = AdbDevice::new(serial);
            let dest = tempfile::tempdir().unwrap();
            let phone = Phone {
                device: &device,
                model: "E2E phone",
                dest: dest.path(),
            };
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
            let body = format!("E2E sent {}", now.unwrap().as_secs());
            let to = ["+15550177".to_string()];

            assert!(!sims(&phone, &|_| {}).unwrap().is_empty());
            let sent = send(&phone, &to, &body, None, &|_| {}).unwrap();

            assert_eq!(sent.outcomes, [(to[0].clone(), Outcome::Sent)]);
            let chats = sent.texts.unwrap().chats;
            let chat = chats.iter().find(|c| same_number(&c.number, &to[0]));
            let last = chat.and_then(|c| c.messages.last()).unwrap();
            assert!(last.me && !last.failed && last.body == body, "{last:?}");
        }
    }
}
