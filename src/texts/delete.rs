//! Messages deleted from the phone, each only once a copy of it is in the phone's backup, and put
//! back from there. Android lets only the messages app delete them, so the user makes Phone Backup
//! Helper that for a moment, as for a restore of messages.

use super::kept::{self, Kept};
use super::read::{Chat, Message, Texts, list, text, why};
use crate::job::{Msg, stopped};
use crate::people::{Halt, Phone};
use crate::phone::helper::{Change, Helper, batches};
use crate::restore::{Previous, RoleFor, give_back_sms_role, restore_personal, take_sms_role_for};
use crate::words::count;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

/// What deleting or putting back did, and the phone's messages after it.
#[derive(Debug, PartialEq)]
pub struct Deleted {
    /// In words for the user: Err when it did not do what was asked.
    pub said: Result<String, String>,
    pub texts: Texts,
}

/// Said when the phone has no backup yet.
const NO_BACKUP: &str = "Back up this phone first: a copy of each message is kept in the phone's backup before it is deleted.";

/// The messages of `chats` from before `ms`, milliseconds since 1970.
pub fn older_than<'a>(chats: impl IntoIterator<Item = &'a Chat>, ms: i64) -> Vec<Message> {
    let all = chats.into_iter().flat_map(|c| &c.messages);
    // One with no time of its own is not known to be old.
    all.filter(|m| m.ms > 0 && m.ms < ms).cloned().collect()
}

/// Checks the phone's backup, then gives the phone's messages and those from before `ms`,
/// milliseconds since 1970. A backup that does not pass offers none.
pub fn old_ones(
    phone: &Phone,
    ms: i64,
    say: &dyn Fn(String),
) -> Result<(Texts, Vec<Message>), Halt> {
    let backup = phone.backup(NO_BACKUP)?;
    say("Checking the backup…".into());
    crate::backup::verify(&backup, &|m| {
        if let Msg::Progress { done, total, .. } = m {
            say(format!("Checking {} of {}…", count(done), count(total)));
        }
    })
    .map_err(|e| format!("The backup did not pass its check, so nothing is deleted. {e}"))?;
    let texts = super::read(phone, say)?;
    let old = older_than(&texts.chats, ms);
    Ok((texts, old))
}

/// The time `months` months ago, in milliseconds since 1970. A month counts as 30.4 days.
pub fn months_ago(months: u32) -> i64 {
    const MONTH: u64 = 2_629_800_000;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let now = now.map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(0));
    let ago = u64::from(months).saturating_mul(MONTH);
    now.saturating_sub(i64::try_from(ago).unwrap_or(i64::MAX))
}

/// What tells one message of the phone from every other: its kind, id and date.
fn own(message: &Message) -> (bool, &str, &str) {
    let item = &message.item;
    (message.picture, text(item, "_id"), text(item, "date"))
}

/// "3 messages".
fn messages(n: usize) -> String {
    match n {
        1 => "1 message".into(),
        n => format!("{} messages", count(n)),
    }
}

/// Deletes `chosen` from the phone once the phone's backup has a copy of each. A picture message
/// whose files the backup does not hold is left.
pub fn delete(phone: &Phone, chosen: &[Message], say: &dyn Fn(String)) -> Result<Deleted, Halt> {
    let backup = phone.backup(NO_BACKUP)?;
    if let Some(root) = locked(&backup) {
        return Err(Halt::Locked(root));
    }
    let mut helper = phone.helper(say)?;
    say("Reading the phone's messages…".into());
    let now = list(&helper)?;
    let mut there: HashMap<_, (&Chat, &Message)> = HashMap::new();
    for chat in &now.chats {
        for message in &chat.messages {
            there.insert(own(message), (chat, message));
        }
    }
    let found: Vec<(&Chat, &Message)> = chosen
        .iter()
        .filter_map(|m| there.get(&own(m)).filter(|(_, now)| *now == m))
        .copied()
        .collect();
    let (pictures, texts): (Vec<_>, Vec<_>) = found.into_iter().partition(|(_, m)| m.picture);
    let shown: Vec<&Message> = pictures.iter().map(|(_, m)| *m).collect();
    let in_backup = kept::pictures_in_backup(&backup, &shown);
    let not_saved = pictures.len().saturating_sub(in_backup.len());
    let mut going: Vec<(&Chat, &Message)> = texts.clone();
    let saved = pictures.iter().enumerate();
    going.extend(
        saved
            .filter(|(i, _)| in_backup.contains_key(i))
            .map(|(_, m)| *m),
    );
    let left = match not_saved {
        0 => String::new(),
        n => format!(
            " {} with pictures left on the phone: back up again first, so their pictures are saved.",
            messages(n)
        ),
    };
    if going.is_empty() {
        let said = match not_saved {
            0 => "These messages are not on the phone any more.".to_string(),
            _ => format!("Nothing was deleted.{left}"),
        };
        return Ok(Deleted {
            said: Err(said),
            texts: now,
        });
    }
    if stopped() {
        return Err("Stopped. Nothing was deleted.".into());
    }
    say("Keeping a copy in the phone's backup…".into());
    let mut who: Vec<&str> = Vec::new();
    for (chat, _) in &going {
        if !who.contains(&chat.who()) {
            who.push(chat.who());
        }
    }
    let texts: Vec<&Message> = texts.iter().map(|(_, m)| *m).collect();
    let ids: HashSet<String> = in_backup.into_values().collect();
    kept::keep(&backup, &texts, &ids, &who)?;

    let report = |m: Msg| {
        if let Msg::Status(line) = m {
            say(line);
        }
    };
    let mut previous: Option<Previous> = None;
    let taken = take_sms_role_for(
        RoleFor::Delete,
        &helper,
        phone.model,
        &report,
        &mut previous,
    );
    let going: Vec<&Message> = going.iter().map(|(_, m)| *m).collect();
    let ended = match taken {
        Ok(()) => {
            say("Deleting…".into());
            send(&helper, &going)
        }
        Err(e) => Some(e),
    };
    // Also after a refusal: the user may have said yes on the phone anyway.
    let note = previous.and_then(|p| give_back_sms_role(&mut helper, phone.model, &p, &report));
    let after = list(&helper);
    let mut said = String::new();
    let texts = match after {
        Ok(texts) => {
            let still: HashSet<_> = texts
                .chats
                .iter()
                .flat_map(|c| &c.messages)
                .map(own)
                .collect();
            let gone = going.iter().filter(|m| !still.contains(&own(m))).count();
            let kept = going.len().saturating_sub(gone);
            if gone > 0 {
                said = format!(
                    "Deleted {} from the phone. A copy is in the phone's backup.{left}",
                    messages(gone)
                );
            }
            if kept > 0 && ended.is_none() {
                said += &format!(" The phone did not delete {}.", messages(kept));
            }
            texts
        }
        Err(e) => return Err(join([ended, Some(e.words()), note]).into()),
    };
    let ok = !said.is_empty() && ended.is_none();
    let said = join([Some(said), ended, note]);
    Ok(Deleted {
        said: if ok { Ok(said) } else { Err(said) },
        texts,
    })
}

fn join<const N: usize>(parts: [Option<String>; N]) -> String {
    let parts: Vec<String> = parts.into_iter().flatten().collect();
    let parts = parts.iter().map(|p| p.trim()).filter(|p| !p.is_empty());
    parts.collect::<Vec<_>>().join(" ")
}

/// The backup when its messages are sealed and its password was not entered.
fn locked(backup: &std::path::Path) -> Option<std::path::PathBuf> {
    crate::store::needs_password(backup, false).then(|| backup.to_path_buf())
}

/// Deletes `going` in as many requests as they need. Why it ended early, if it did.
fn send(helper: &Helper, going: &[&Message]) -> Option<String> {
    for (picture, kind) in [(false, "sms"), (true, "mms")] {
        let items: Vec<Value> = going
            .iter()
            .filter(|m| m.picture == picture)
            .map(|m| json!({"_id": text(&m.item, "_id"), "date": text(&m.item, "date")}))
            .collect();
        let refs: Vec<&Value> = items.iter().collect();
        for set in batches(kind, &refs).0 {
            if let Err(e) = helper.change(Change::Delete, kind, &set) {
                return Some(why(&e));
            }
        }
    }
    None
}

/// Puts the messages of `copy` back on the phone, as a restore of messages does: those it has
/// already are not added twice.
pub fn put_back(phone: &Phone, copy: &Kept, say: &dyn Fn(String)) -> Result<Deleted, Halt> {
    let report = |m: Msg| {
        if let Msg::Status(line) = m {
            say(line);
        }
    };
    let which = crate::restore::PERSONAL.map(|name| name == "Messages");
    let said = restore_personal(
        (phone.device, phone.model),
        &copy.folder,
        which,
        (false, None),
        None,
        false,
        &report,
    );
    let said = match said {
        Ok((said, 0)) => Ok(said),
        Ok((said, _)) | Err(said) => Err(said),
    };
    match super::read(phone, say) {
        Ok(texts) => Ok(Deleted { said, texts }),
        Err(e) => match said {
            Ok(said) => Err(format!("{said} {}", e.words()).into()),
            Err(said) => Err(said.into()),
        },
    }
}
