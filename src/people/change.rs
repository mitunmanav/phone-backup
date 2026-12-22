//! What the Phone page does to the phone's contacts. Each step reads them again first, so it acts
//! on what is there now, and gives back the list as it is afterwards.

use super::draft::put_account;
use super::earlier::{self, Copy};
use super::read::{Account, Card, Person, people};
use super::{Draft, Halt, MOST_JOINED};
use crate::backup::next_folder;
use crate::job::stopped;
use crate::phone::Device;
use crate::phone::conn::Failure;
use crate::phone::helper::{Change, Helper, Put, batches};
use crate::restore::missing;
use crate::words::count;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// The phone being changed, and where its backups are.
#[derive(Clone, Copy)]
pub struct Phone<'a> {
    pub device: &'a dyn Device,
    pub model: &'a str,
    /// The folder of backups.
    pub dest: &'a Path,
}

/// What a step did, and the phone's contacts after it.
#[derive(Debug, PartialEq)]
pub struct Changed {
    /// In words for the user: Err when it did not do what was asked.
    pub said: Result<String, String>,
    pub people: Vec<Person>,
}

/// Said when a step needs a copy kept first and the phone has no backup yet.
const NO_BACKUP: &str = "Back up this phone first: a copy of each contact is kept in the phone's backup before it is changed or deleted.";

/// Said when the phone shows a contact otherwise than the list on this computer did.
const CHANGED_MEANWHILE: &str =
    "This contact changed on the phone meanwhile, so nothing was changed. Look at it again first.";

impl Phone<'_> {
    pub(crate) fn helper(&self, say: &dyn Fn(String)) -> Result<Helper, Halt> {
        Ok(self.device.helper(Put::Fresh, &|s| say(s.to_string()))?)
    }

    /// The phone's own backup folder, whose copies can be put back.
    pub fn backup_folder(&self) -> Result<PathBuf, Halt> {
        self.backup("This phone has no backup yet, so there is no copy to put back.")
    }

    /// The phone's own backup folder, for the copy kept first.
    pub(crate) fn backup(&self, none: &str) -> Result<PathBuf, Halt> {
        next_folder(self.device, self.model, self.dest)?.ok_or_else(|| none.into())
    }
}

/// Why a step on the phone's contacts ended, in words for the user.
fn why(failure: &Failure) -> String {
    match failure {
        Failure::Denied => "The phone did not let Phone Backup Helper use your contacts. Allow its permissions on the phone, then try again.".into(),
        Failure::Stopped => "Stopped.".into(),
        Failure::Lost => "The phone stopped answering, so it is not known whether everything was changed. Plug it back in and press Refresh.".into(),
        Failure::NotDefaultSms => "The phone refused.".into(),
        Failure::Failed(code) => format!("The phone could not do it ({code})."),
    }
}

fn list(helper: &Helper) -> Result<Vec<Person>, Halt> {
    Ok(people(&helper.items("people").map_err(|e| why(&e))?))
}

/// The list after a change that ended with `said`. A phone gone by then leaves only the words.
fn after(helper: &Helper, said: Result<String, String>) -> Result<Changed, Halt> {
    match list(helper) {
        Ok(people) => Ok(Changed { said, people }),
        Err(lost) => match said {
            Ok(said) => Err(format!("{said} {}", lost.words()).into()),
            Err(said) => Err(said.into()),
        },
    }
}

/// The phone's contacts now.
pub fn read(phone: &Phone, say: &dyn Fn(String)) -> Result<Vec<Person>, Halt> {
    let helper = phone.helper(say)?;
    say("Reading the phone's contacts…".into());
    list(&helper)
}

/// `person` as the phone has it now, when it is still what the list showed.
fn unchanged<'a>(now: &'a [Person], person: &Person) -> Option<&'a Person> {
    now.iter().find(|p| p.id == person.id && *p == person)
}

/// Saves `draft` as `person`, or as a new contact in `account` (None: on the phone only).
pub fn save(
    phone: &Phone,
    person: Option<&Person>,
    draft: &Draft,
    account: Option<&Account>,
    say: &dyn Fn(String),
) -> Result<Changed, Halt> {
    if let Some(problem) = draft.problem() {
        return Err(problem.into());
    }
    let backup = person.map(|_| phone.backup(NO_BACKUP)).transpose()?;
    let helper = phone.helper(say)?;
    say("Saving the contact…".into());
    let (Some(person), Some(backup)) = (person, backup) else {
        let item = draft.item(account);
        let said = match helper.insert("contacts", &[&item]) {
            Ok((1, 0)) => Ok("Added the contact.".to_string()),
            Ok(_) => Err("The phone did not take the contact.".to_string()),
            Err(e) => Err(why(&e)),
        };
        return after(&helper, said);
    };
    let now = list(&helper)?;
    let Some(person) = unchanged(&now, person) else {
        return Ok(Changed {
            said: Err(CHANGED_MEANWHILE.into()),
            people: now,
        });
    };
    let items = draft.changes(person);
    if items.is_empty() {
        return Ok(Changed {
            said: Ok("Nothing was changed.".into()),
            people: now,
        });
    }
    let cards: Vec<(&Person, &Card)> = changeable(&[person]);
    earlier::keep(&backup, false, &cards)?;
    let said = match send(&helper, Change::Update, &items) {
        (done, None) if done == items.len() => {
            Ok("Saved the contact. A copy of the old one is in the phone's backup.".to_string())
        }
        (_, Some(e)) => Err(e),
        _ => Err("The phone did not take every change to this contact. Look at it again.".into()),
    };
    after(&helper, said)
}

/// The cards of `people` that can be changed, each with its person.
fn changeable<'a>(people: &[&'a Person]) -> Vec<(&'a Person, &'a Card)> {
    people
        .iter()
        .flat_map(|p| p.cards.iter().map(move |c| (*p, c)))
        .filter(|(_, c)| !c.read_only)
        .collect()
}

/// Sends `items` in as many requests as they need. How many the phone did, and why it ended early.
fn send(helper: &Helper, what: Change, items: &[Value]) -> (usize, Option<String>) {
    let refs: Vec<&Value> = items.iter().collect();
    let (sets, _) = batches("contacts", &refs);
    let mut done: usize = 0;
    for set in sets {
        match helper.change(what, "contacts", &set) {
            Ok((n, _)) => done = done.saturating_add(n),
            Err(e) => return (done, Some(why(&e))),
        }
    }
    (done, None)
}

/// Deletes `chosen` from the phone, and from the account each is kept in. One that belongs to an
/// app which takes no changes, or that changed on the phone meanwhile, is left.
pub fn delete(phone: &Phone, chosen: &[Person], say: &dyn Fn(String)) -> Result<Changed, Halt> {
    let backup = phone.backup(NO_BACKUP)?;
    let helper = phone.helper(say)?;
    say("Reading the phone's contacts…".into());
    let now = list(&helper)?;
    let found: Vec<&Person> = chosen.iter().filter_map(|p| unchanged(&now, p)).collect();
    let theirs = found.iter().filter(|p| !p.can_change()).count();
    let meanwhile = chosen.len().saturating_sub(found.len());
    let gone: Vec<&Person> = found.into_iter().filter(|p| p.can_change()).collect();
    if stopped() {
        return Err(why(&Failure::Stopped).into());
    }
    let mut left = String::new();
    if theirs > 0 {
        left += &match theirs {
            1 => " 1 contact was left: its app takes no changes from others.".into(),
            n => format!(
                " {} contacts were left: their app takes no changes from others.",
                count(n)
            ),
        };
    }
    if meanwhile > 0 {
        left += &match meanwhile {
            1 => " 1 contact was left: it changed on the phone meanwhile.".into(),
            n => format!(
                " {} contacts were left: they changed on the phone meanwhile.",
                count(n)
            ),
        };
    }
    let cards = changeable(&gone);
    if cards.is_empty() {
        return Ok(Changed {
            said: Err(format!("Nothing was deleted.{left}")),
            people: now,
        });
    }
    earlier::keep(&backup, true, &cards)?;
    say("Deleting…".into());
    let items: Vec<Value> = cards
        .iter()
        .map(|(_, c)| json!({"raw_contact_id": c.raw}))
        .collect();
    let (_, ended) = send(&helper, Change::Delete, &items);
    let mut changed = after(&helper, Ok(String::new()))?;
    // What the phone shows afterwards counts, not what it said.
    let still = |p: &&&Person| {
        let raws = || p.cards.iter().filter(|c| !c.read_only).map(|c| &c.raw);
        let there = |raw: &String| {
            changed
                .people
                .iter()
                .any(|q| q.cards.iter().any(|c| c.raw == *raw))
        };
        raws().any(there)
    };
    let kept = gone.iter().filter(still).count();
    let deleted = gone.len().saturating_sub(kept);
    let mut said = format!(
        "Deleted {}. A copy is in the phone's backup.{left}",
        contacts(deleted)
    );
    if kept > 0 {
        said += &format!(" The phone did not delete {}.", contacts(kept));
    }
    changed.said = match ended {
        Some(e) => Err(format!("{said} {e}")),
        None if deleted == 0 => Err(said),
        None => Ok(said),
    };
    Ok(changed)
}

/// "3 contacts".
pub(super) fn contacts(n: usize) -> String {
    match n {
        1 => "1 contact".into(),
        n => format!("{} contacts", count(n)),
    }
}

/// Shows each group of contacts as one person. Nothing is deleted: every contact stays in its
/// account, and [`split`] shows them apart again.
pub fn join(phone: &Phone, groups: &[Vec<Person>], say: &dyn Fn(String)) -> Result<Changed, Halt> {
    let raws = |group: &Vec<Person>| -> Vec<String> {
        let cards = group.iter().flat_map(|p| &p.cards);
        cards.map(|c| c.raw.clone()).collect()
    };
    let raws: Vec<Vec<String>> = groups.iter().map(raws).collect();
    let items: Vec<Value> = raws
        .iter()
        .filter(|r| (2..=MOST_JOINED).contains(&r.len()))
        .map(|r| json!({"raw_contact_ids": r}))
        .collect();
    let helper = phone.helper(say)?;
    say("Joining contacts…".into());
    let (_, ended) = send(&helper, Change::Join, &items);
    let mut changed = after(&helper, Ok(String::new()))?;
    let one = |group: &&Vec<String>| {
        let holds = |p: &Person| group.iter().all(|r| p.cards.iter().any(|c| c.raw == *r));
        changed.people.iter().any(holds)
    };
    let done = raws.iter().filter(one).count();
    let from: usize = raws
        .iter()
        .zip(groups)
        .filter(|(r, _)| one(r))
        .map(|(_, g)| g.len())
        .sum();
    let not = groups.len().saturating_sub(done);
    let mut said = format!("Joined {} into {}.", contacts(from), count(done));
    if not > 0 {
        said += &format!(" The phone did not join {}.", count(not));
    }
    changed.said = match ended {
        Some(e) => Err(format!("{said} {e}")),
        None if done == 0 => Err(said),
        None => Ok(said),
    };
    Ok(changed)
}

/// Shows the cards of `person` as contacts of their own again.
pub fn split(phone: &Phone, person: &Person, say: &dyn Fn(String)) -> Result<Changed, Halt> {
    let raws: Vec<&str> = person.cards.iter().map(|c| c.raw.as_str()).collect();
    let item = json!({"raw_contact_ids": raws, "apart": true});
    let helper = phone.helper(say)?;
    say("Splitting the contact…".into());
    let said = match send(&helper, Change::Join, &[item]) {
        (1, None) => Ok(format!("Split it into {}.", contacts(raws.len()))),
        (_, Some(e)) => Err(e),
        _ => Err("The phone did not split the contact.".into()),
    };
    after(&helper, said)
}

/// Adds the contacts `items` (see `open_files`) that the phone does not have yet, in `account`.
pub fn add(
    phone: &Phone,
    items: &[Value],
    account: Option<&Account>,
    say: &dyn Fn(String),
) -> Result<Changed, Halt> {
    let helper = phone.helper(say)?;
    say("Checking the contacts on the phone…".into());
    let there = helper.items("contacts").map_err(|e| why(&e))?;
    let (of, new) = missing("contacts", items, &crate::restore::contacts(&there));
    let new: Vec<Value> = new
        .into_iter()
        .map(|item| {
            let mut item = item.clone();
            put_account(&mut item, account);
            item
        })
        .collect();
    let refs: Vec<&Value> = new.iter().collect();
    let (sets, _) = batches("contacts", &refs);
    let (mut added, mut ended) = (0usize, None);
    for set in sets {
        say(format!(
            "Adding contacts: {} of {}",
            count(added),
            count(new.len())
        ));
        match helper.insert("contacts", &set) {
            Ok((n, _)) => added = added.saturating_add(n),
            Err(e) => {
                ended = Some(why(&e));
                break;
            }
        }
    }
    let mut said = format!("Added {} of {}.", count(added), contacts(of));
    let already = of.saturating_sub(new.len());
    if already > 0 {
        said += &format!(" On the phone already: {}.", count(already));
    }
    let failed = new.len().saturating_sub(added);
    if failed > 0 && ended.is_none() {
        said += &format!(" {} could not be added.", count(failed));
    }
    let said = match ended {
        Some(e) => Err(format!("{said} {e}")),
        None if failed > 0 && added == 0 => Err(said),
        None => Ok(said),
    };
    after(&helper, said)
}

/// Puts the contacts of `copy` back as they were: a deleted one is added again, in its account, and
/// an edited one gets its old details. The contacts as they are now are kept first.
pub fn put_back(phone: &Phone, copy: &Copy, say: &dyn Fn(String)) -> Result<Changed, Halt> {
    let backup = phone.backup(NO_BACKUP)?;
    let helper = phone.helper(say)?;
    say("Reading the phone's contacts…".into());
    let now = list(&helper)?;
    let cards: Vec<&Card> = now.iter().flat_map(|p| &p.cards).collect();
    let (mut new, mut edited) = (Vec::new(), Vec::new());
    for contact in &copy.contacts {
        match earlier::put_back(contact, &cards) {
            Some((true, item)) => new.push(item),
            Some((false, item)) => edited.push(item),
            None => {}
        }
    }
    if new.is_empty() && edited.is_empty() {
        return Ok(Changed {
            said: Ok("The contacts are on the phone as they were already.".into()),
            people: now,
        });
    }
    let touched = |c: &Card| edited.iter().any(|i| i["raw_contact_id"] == c.raw.as_str());
    let before: Vec<(&Person, &Card)> = now
        .iter()
        .flat_map(|p| p.cards.iter().map(move |c| (p, c)))
        .filter(|(_, c)| touched(c))
        .collect();
    if !before.is_empty() {
        earlier::keep(&backup, false, &before)?;
    }
    say("Putting the contacts back…".into());
    let (mut done, mut ended) = send(&helper, Change::Update, &edited);
    let refs: Vec<&Value> = new.iter().collect();
    for set in batches("contacts", &refs).0 {
        if ended.is_some() {
            break;
        }
        match helper.insert("contacts", &set) {
            Ok((n, _)) => done = done.saturating_add(n),
            Err(e) => ended = Some(why(&e)),
        }
    }
    let of = new.len().saturating_add(edited.len());
    let said = format!("Put {} of {} back.", count(done), contacts(of));
    let said = match ended {
        Some(e) => Err(format!("{said} {e}")),
        None if done < of => Err(said),
        None => Ok(said),
    };
    after(&helper, said)
}

#[cfg(test)]
mod tests {
    mod on_phone {
        use crate::backup::{Pick, adb_backup};
        use crate::people::{
            Draft, Entry, Person, Phone, Sort, copies, delete, join, put_back, read, save, split,
        };
        use crate::phone::AdbDevice;
        use std::time::UNIX_EPOCH;

        const MODEL: &str = "E2E phone";

        fn quiet(_: String) {}

        /// The contacts whose name ends with `mark`, by name.
        fn ours(people: Vec<Person>, mark: &str) -> Vec<Person> {
            let mut ours = people;
            ours.retain(|p| p.name.ends_with(mark));
            ours
        }

        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn contacts_are_added_changed_joined_deleted_and_put_back() {
            let device = AdbDevice::new(std::env::var("PB_E2E_SERIAL").expect("PB_E2E_SERIAL"));
            let dest = tempfile::tempdir().unwrap();
            let contacts_only = Pick {
                files: false,
                apps: false,
                personal: [true, false, false, false],
                ..Pick::default()
            };
            let root = adb_backup(&device, MODEL, dest.path(), contacts_only, &|_| {})
                .unwrap()
                .root;
            let phone = Phone {
                device: &device,
                model: MODEL,
                dest: dest.path(),
            };
            let now = std::time::SystemTime::now().duration_since(UNIX_EPOCH);
            let mark = format!("E2E{}", now.unwrap().as_secs());

            for first in ["Ann", "Bo"] {
                let mut draft = Draft::new();
                draft.first = first.into();
                draft.last = mark.clone();
                draft.entries[0].value = "+1 555 0142".into();
                let added = save(&phone, None, &draft, None, &quiet).unwrap();
                assert!(added.said.is_ok(), "{:?}", added.said);
            }
            let two = ours(read(&phone, &quiet).unwrap(), &mark);
            assert_eq!(two.len(), 2, "{two:?}");

            let mut draft = Draft::of(&two[0]);
            draft.note = "changed from the computer".into();
            let mut email = Entry::new(Sort::Email);
            email.value = "ann@example.com".into();
            draft.entries.push(email);
            let changed = save(&phone, Some(&two[0]), &draft, None, &quiet).unwrap();
            assert!(changed.said.is_ok(), "{:?}", changed.said);
            let two = ours(changed.people, &mark);
            assert_eq!(two[0].values("email_v2"), ["ann@example.com"]);
            assert_eq!(two[0].values("note"), ["changed from the computer"]);

            let joined = join(&phone, &[two], &quiet).unwrap();
            assert!(joined.said.is_ok(), "{:?}", joined.said);
            let one = ours(joined.people, &mark);
            assert_eq!((one.len(), one[0].cards.len()), (1, 2), "{one:?}");
            let apart = split(&phone, &one[0], &quiet).unwrap();
            let two = ours(apart.people, &mark);
            assert_eq!(two.len(), 2, "{two:?}");

            let gone = delete(&phone, &two, &quiet).unwrap();
            assert!(gone.said.is_ok(), "{:?}", gone.said);
            assert!(ours(gone.people, &mark).is_empty());
            let kept = copies(&root).unwrap();
            let back = put_back(&phone, &kept[0], &quiet).unwrap();
            assert!(back.said.is_ok(), "{:?}", back.said);
            let two = ours(back.people, &mark);
            assert_eq!(two.len(), 2, "{two:?}");
            assert_eq!(two[0].values("email_v2"), ["ann@example.com"]);

            delete(&phone, &two, &quiet).unwrap();
        }
    }
}
