//! Puts a backup's contacts, call history, calendar and messages back on a phone through the
//! helper app. Nothing on the phone is changed or removed; only what it lacks is added.
//! See docs/plans/01-personal-data-restore.md. What the backup holds and what the phone lacks
//! is worked out in `items`; this is the talking to the phone.

use super::stat_sizes;
use crate::job::{JobError, Msg, Waited, hold_phone, hold_phone_while, poll_until, stopped};
use crate::library::AsOf;
use crate::phone::Device;
use crate::phone::conn::Failure;
use crate::phone::helper::{self, Helper, Put};
use crate::restore::items::{
    as_saved, attachments, contacts_by_name, data_file, data_path, has_rows, missing,
    missing_contacts, more_details_in, saved_items, saved_items_inside, unsendable,
};
use crate::restore::preview::{self, Part, Row};
use crate::restore::scratch::Scratch;
use crate::store::{first_locked, plain_path};
use crate::words::{count, were};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

/// What can come back, in the order the Restore page shows it.
pub const PERSONAL: [&str; 4] = ["Contacts", "Call history", "Calendar", "Messages"];

/// What a messages restore warns of first: while the helper is the phone's messages app, Android
/// hands it the picture messages that arrive, and it cannot keep them.
pub const PICTURE_MESSAGES: &str = "Picture messages sent to you while messages are put back may not arrive: if one is missing, ask the sender to send it again.";

/// The helper's kinds, each with its line's name and which of `PERSONAL` it belongs to.
const KINDS: [(&str, &str, usize); 5] = [
    ("contacts", "Contacts", 0),
    ("calllog", "Call history", 1),
    ("calendar", "Calendar", 2),
    ("sms", "Messages", 3),
    ("mms", "Picture messages", 3),
];

/// The place in `PERSONAL` of the helper's `kind`.
fn part_of(kind: &str) -> usize {
    let found = KINDS.iter().find(|(k, ..)| *k == kind);
    found.map_or(0, |(.., part)| *part)
}

/// Which of `PERSONAL` the backup in `folder` holds. A sealed copy counts while the backup is
/// locked: the password opens it.
pub fn has_personal(folder: &Path) -> [bool; 4] {
    let rows = |name: &str| has_rows(folder, name);
    [
        rows("contacts.txt"),
        rows("call_log.txt"),
        rows("calendar.txt"),
        rows("sms.txt") || rows("mms.txt"),
    ]
}

/// How many items each kind of personal data in the backup at `root` holds, read the way a
/// restore reads them: (name, count), or None for a kind whose copy could not be read. Kinds
/// the backup does not hold are left out.
pub(crate) fn saved_counts_inside(
    inside: &crate::disk::Inside<'_>,
) -> Vec<(&'static str, Option<usize>)> {
    KINDS
        .iter()
        .filter_map(
            |(kind, name, _)| match saved_items_inside(inside, None, kind) {
                None => Some((*name, None)),
                Some((items, _)) if items.is_empty() => None,
                Some((items, _)) => Some((*name, Some(items.len()))),
            },
        )
        .collect()
}

/// Which line `line` gives.
#[derive(Clone, Copy, PartialEq)]
enum Said {
    /// What a restore would do.
    Check,
    /// What a restore did, as the phone showed afterwards.
    Done,
    /// What a restore did, as the helper counted it: the phone could not be asked afterwards.
    Unconfirmed,
}

/// One kind's line in the check or the report: of `saved` different items, `new` were not on the
/// phone; of those, `added` were added and `failed` could not be. The rest of `new` was not
/// reached, after a Stop or a lost connection.
fn line(
    name: &str,
    saved: usize,
    new: usize,
    added: usize,
    failed: usize,
    said_how: Said,
) -> String {
    let already = saved.saturating_sub(new);
    let are = if already == 1 { "is" } else { "are" };
    if said_how == Said::Check {
        return match new {
            0 => format!("{name}: all {} are already on the phone.", count(saved)),
            n if n == saved => format!("{name}: will add all {}.", count(n)),
            n => format!(
                "{name}: will add {} of {}. The other {} {are} already on the phone.",
                count(n),
                count(saved),
                count(already),
            ),
        };
    }
    let mut said = format!("{name}: added {} of {}.", count(added), count(saved));
    if already > 0 {
        said += &format!(
            " {} {} already on the phone.",
            count(already),
            were(already)
        );
    }
    if failed > 0 {
        said += &format!(" {} could not be added.", count(failed));
    }
    let left = new.saturating_sub(added + failed);
    if left > 0 {
        said += &format!(" {} {} not added yet.", count(left), were(left));
    }
    if said_how == Said::Unconfirmed {
        said += " The phone could not be asked afterwards, so this count is not confirmed; check on the phone.";
    }
    said
}

const DISCONNECTED_DATA: &str = "The phone was disconnected. What was added so far stays on the phone; plug it back in and restore again to add the rest.";

const STOPPED_DATA: &str = "You stopped the restore. What was added so far stays on the phone; restore again to add the rest.";

const LOST_DATA: &str = "The phone stopped answering. What was added so far stays on the phone; unlock it and restore again to add the rest.";

/// The error for a helper that stopped answering: Stop, an unplugged phone or a silent one.
fn gone(device: &dyn Device) -> String {
    if stopped() {
        STOPPED_DATA.into()
    } else if !device.connected() {
        DISCONNECTED_DATA.into()
    } else {
        LOST_DATA.into()
    }
}

/// A line for a kind the helper could not list or add, or None when the restore must end
/// (see `gone`).
fn refused(name: &str, why: &Failure) -> Option<String> {
    let name_lc = name.to_lowercase();
    match why {
        Failure::Denied => Some(format!(
            "{name}: the phone did not let Phone Backup Helper reach your {name_lc}. Allow its permissions on the phone, then restore again."
        )),
        Failure::Failed(code) => Some(format!(
            "{name}: the phone could not show its {name_lc} to Phone Backup Helper ({code}), so they were left out."
        )),
        Failure::NotDefaultSms => Some(format!(
            "{name}: Phone Backup Helper stopped being the messages app, so the rest were not added. Restore again and keep it as the messages app until the computer says to switch back."
        )),
        Failure::Stopped | Failure::Lost => None,
    }
}

/// What one kind of `PERSONAL` holds in the backup: items by helper kind, kinds whose copy
/// could not be read, and kinds read from the plain copy as the full one could not be used.
struct Saved {
    items: Vec<(&'static str, &'static str, Vec<Value>)>,
    unreadable: Vec<&'static str>,
    plain_only: Vec<&'static str>,
}

fn read_saved(folder: &Path, which: [bool; 4], version: Option<&AsOf>) -> Saved {
    let mut saved = Saved {
        items: Vec::new(),
        unreadable: Vec::new(),
        plain_only: Vec::new(),
    };
    for (kind, name, _) in KINDS.iter().filter(|(.., k)| which[*k]) {
        match saved_items(folder, version, kind) {
            None => saved.unreadable.push(name),
            Some((items, _)) if items.is_empty() => {}
            Some((items, json_unused)) => {
                if json_unused {
                    saved.plain_only.push(name);
                }
                saved.items.push((kind, name, items));
            }
        }
    }
    saved
}

/// Adds the chosen `which` of `PERSONAL` from the backup in `folder`, as of the older version
/// `version` (None: the latest), to the phone. With `check`, changes nothing and says what a restore would add.
/// Also returns how many items failed.
pub(crate) fn restore_personal(
    (device, phone): (&dyn Device, &str),
    folder: &Path,
    which: [bool; 4],
    version: Option<&AsOf>,
    check: bool,
    report: &dyn Fn(Msg),
) -> Result<(String, usize), String> {
    if !which.contains(&true) {
        return Ok((String::new(), 0));
    }
    crate::job::watch_phone(device);
    // Sealed copies need the backup's password before anything else.
    let saved: Vec<PathBuf> = KINDS
        .iter()
        .filter(|(.., k)| which[*k])
        .filter_map(|(kind, ..)| data_path(folder, version, data_file(kind)))
        .collect();
    if let Some(root) = first_locked(saved.iter().map(PathBuf::as_path)) {
        report(Msg::Locked(root));
        return Err(JobError::Locked.into());
    }
    let Saved {
        items,
        unreadable,
        plain_only,
    } = read_saved(folder, which, version);
    let mut said: Vec<String> = unreadable
        .iter()
        .map(|name| format!("{name}: the backup's copy could not be read, so they were left out."))
        .chain(plain_only.iter().map(|name| format!(
            "{name}: the backup's full copy could not be used, so its plain copy was used instead; some details, such as a contact's address, may not come back."
        )))
        .collect();
    let mut failed_all = if check { 0 } else { unreadable.len() };
    for (k, name) in PERSONAL.iter().enumerate() {
        let any = |list: &[&str]| KINDS.iter().any(|(_, n, i)| *i == k && list.contains(n));
        let held: Vec<&str> = items.iter().map(|(_, n, _)| *n).collect();
        if which[k] && !any(&held) && !any(&unreadable) {
            said.push(format!("{name}: none saved in this backup."));
        }
    }
    // Which kinds did not come back whole. Messages are two lists, told as one.
    let mut broken = [false; PERSONAL.len()];
    for (k, name) in PERSONAL.iter().enumerate() {
        broken[k] = unreadable.contains(name);
    }
    broken[3] |= unreadable.contains(&"Picture messages");
    let held = |k: usize| items.iter().any(|(kind, ..)| part_of(kind) == k);
    let told = |broken: &[bool; 4], of: &dyn Fn(usize) -> bool| {
        for k in (0..broken.len()).filter(|k| which[*k] && of(*k) && !check) {
            report(Msg::Back(Part::Personal(k), !broken[k]));
        }
    };
    told(&broken, &|k| broken[k] && !held(k));
    if items.is_empty() {
        return Ok((said.join("\n"), failed_all));
    }
    let say = |s: &str| report(Msg::Status(s.into()));
    if let Some(why) = hold_phone(device) {
        return Err(match why {
            JobError::Stopped => STOPPED_DATA.into(),
            JobError::AnotherPhone => why.to_string(),
            JobError::Disconnected => DISCONNECTED_DATA.into(),
            _ => LOST_DATA.to_string(),
        });
    }
    let helper = match device.helper(Put::Fresh, &say) {
        Ok(helper) => helper,
        Err(_) if stopped() => return Err(STOPPED_DATA.into()),
        Err(_) if !device.connected() => return Err(DISCONNECTED_DATA.into()),
        // Files and apps may still come back; the line says why these did not.
        Err(e) if check => {
            said.push(format!(
                "Contacts, calls, calendar and messages cannot be restored: {e}"
            ));
            return Ok((said.join("\n"), failed_all));
        }
        Err(e) => {
            said.push(format!(
                "Contacts, calls, calendar and messages were not restored: {e}"
            ));
            told(&[true; 4], &held);
            return Ok((said.join("\n"), failed_all + 1));
        }
    };
    let _refresh = crate::job::RefreshPhone(device);
    let mut todo = Vec::new();
    let mut asked_permissions = false;
    // Contacts the phone has with fewer details than the backup; they are not changed.
    let mut fewer = 0;
    for (kind, name, saved) in &items {
        report(Msg::Status(format!(
            "Checking {} on the phone…",
            name.to_lowercase()
        )));
        let on_phone = match helper.items(kind) {
            Ok(list) => as_saved(kind, list),
            Err(why) => {
                let line = refused(name, &why).ok_or_else(|| gone(device))?;
                if why == Failure::Denied && !asked_permissions {
                    helper.ask_permissions();
                    asked_permissions = true;
                }
                said.push(line);
                failed_all += usize::from(!check);
                broken[part_of(kind)] = true;
                continue;
            }
        };
        let (count, new) = if *kind == "contacts" {
            let by_name = contacts_by_name(&on_phone);
            fewer = more_details_in(saved, &by_name);
            missing_contacts(saved, &by_name)
        } else {
            missing(kind, saved, &on_phone)
        };
        // Picture messages whose pictures were not saved cannot come back.
        let (lost, new): (Vec<&Value>, Vec<&Value>) =
            new.into_iter().partition(|i| i["lost"] == true);
        todo.push((*kind, *name, count, new, lost.len()));
    }
    if check {
        for (kind, name, saved, new, lost) in &todo {
            report(Msg::Preview(Row {
                kind: name,
                part: Part::Personal(part_of(kind)),
                in_backup: *saved,
                already: saved.saturating_sub(new.len() + lost),
                add: new.len(),
                bytes: None,
                examples: preview::examples(kind, new.iter().copied()),
            }));
            let mut l = line(name, *saved, new.len() + lost, 0, 0, Said::Check);
            if *lost > 0 {
                l += &format!(
                    " {} cannot be added: their pictures were not saved.",
                    count(*lost)
                );
            }
            said.push(l);
            if *kind == "contacts" {
                said.extend(fewer_details(fewer, true));
            }
        }
        let adds = |kinds: &[&str]| {
            todo.iter()
                .any(|(k, _, _, new, _)| kinds.contains(k) && !new.is_empty())
        };
        said.extend(check_notes(&adds));
        return Ok((said.join("\n"), 0));
    }

    let asked = |k: usize| todo.iter().any(|(kind, ..)| part_of(kind) == k);
    told(&broken, &|k| held(k) && !asked(k));
    let total: usize = todo.iter().map(|(.., new, _)| new.len()).sum();
    let mut done = 0;
    let mut loan = SmsRoleLoan {
        helper,
        device,
        phone,
        report,
        previous: None,
    };
    let mut result = Ok(());
    for (at, (kind, name, saved, new, lost)) in todo.iter().enumerate() {
        let part = part_of(kind);
        let last = !todo.iter().skip(at + 1).any(|(k, ..)| part_of(k) == part);
        if new.is_empty() {
            said.push(line(name, *saved, *lost, 0, *lost, Said::Done));
            if *kind == "contacts" {
                said.extend(fewer_details(fewer, false));
            }
            failed_all += lost;
            broken[part] |= *lost > 0;
            told(&broken, &|k| last && k == part);
            continue;
        }
        if matches!(*kind, "sms" | "mms")
            && let Err(e) = loan.take()
        {
            result = Err(e);
            break;
        }
        report(Msg::Status(format!("Adding {}…", name.to_lowercase())));
        let mut adding = Adding {
            device,
            folder,
            version,
            helper: &loan.helper,
            kind,
            name,
            report,
            total,
            done: &mut done,
        };
        let all_saved = items.iter().find(|(k, ..)| *k == *kind);
        let all_saved = all_saved.map_or(&[][..], |(.., list)| list.as_slice());
        let (added, failed, confirmed, end) = adding.all(new, all_saved, new.len() + lost);
        failed_all += failed + lost;
        said.push(line(
            name,
            *saved,
            new.len() + lost,
            added,
            failed + lost,
            if confirmed {
                Said::Done
            } else {
                Said::Unconfirmed
            },
        ));
        if *kind == "contacts" {
            said.extend(fewer_details(fewer, false));
        }
        broken[part] |= added < new.len() || failed + lost > 0;
        match end {
            Some(Ok(note)) => said.push(note),
            Some(Err(e)) => {
                result = Err(e);
                break;
            }
            None => {}
        }
        told(&broken, &|k| last && k == part);
    }
    report(Msg::Progress {
        done,
        total,
        now: String::new(),
    });
    // Also after a Stop or a failed switch: the user may have said yes on the phone anyway.
    // Refresh the cached answer first: the helper only has a serial.
    let _ = crate::job::same_phone_now(device);
    said.extend(loan.give_back());
    match result {
        Ok(()) => Ok((said.join("\n"), failed_all)),
        Err(e) => Err(said.into_iter().chain([e]).collect::<Vec<_>>().join("\n")),
    }
}

/// What a check or a restore says of `n` contacts already on the phone that lack details the
/// backup has: they are left as they are, not changed.
fn fewer_details(n: usize, check: bool) -> Option<String> {
    let left = match (n == 1, check) {
        (true, true) => "a restore leaves it as it is",
        (true, false) => "it was left as it is",
        (false, true) => "a restore leaves them as they are",
        (false, false) => "they were left as they are",
    };
    let (contacts, have) = if n == 1 {
        ("contact", "has")
    } else {
        ("contacts", "have")
    };
    (n > 0).then(|| format!(
        "{} {contacts} already on the phone {have} details in the backup that the phone lacks, such as an address or company; {left}.",
        count(n)
    ))
}

/// What a check says after its lines, given which of the helper's kinds it would add items to.
fn check_notes(adds: &dyn Fn(&[&str]) -> bool) -> Vec<String> {
    let mut notes = Vec::new();
    if adds(&["calendar"]) {
        notes.push(
            "Events go into a new calendar on the phone, \"Restored by Phone Backup\".".into(),
        );
    }
    if adds(&["sms", "mms"]) {
        notes.push(format!("For messages, the phone asks to make Phone Backup Helper its messages app for a few minutes. You switch back at the end. {PICTURE_MESSAGES}"));
    }
    notes
}

/// Adding the new items of one kind, in batches.
struct Adding<'a> {
    device: &'a dyn Device,
    folder: &'a Path,
    version: Option<&'a AsOf>,
    helper: &'a Helper,
    kind: &'a str,
    name: &'a str,
    report: &'a dyn Fn(Msg),
    total: usize,
    done: &'a mut usize,
}

impl Adding<'_> {
    /// Adds `new` and returns how many the phone now shows, how many failed, whether the phone
    /// confirmed those counts (false when it could not be asked afterwards: they are then the
    /// helper's own; and when a batch got no answer), and a line to add or how it ended early:
    /// Ok with a line when only this kind stopped or a note is due, Err when the restore must
    /// end. `saved` is every saved item of the kind, `lacking` how many of them the phone
    /// lacked before.
    fn all(
        &mut self,
        new: &[&Value],
        saved: &[Value],
        lacking: usize,
    ) -> (usize, usize, bool, Option<Result<String, String>>) {
        let kind = self.kind;
        // A restored message is never one a messages app would send again. Items that need no
        // change are borrowed, not copied.
        let sendable: Vec<std::borrow::Cow<'_, Value>> =
            new.iter().map(|i| unsendable(kind, i)).collect();
        let refs: Vec<&Value> = sendable.iter().map(std::borrow::Cow::as_ref).collect();
        let (batches, too_big) = helper::batches(kind, &refs);
        let (mut added, mut failed) = (0, too_big);
        let mut sent_any = false;
        let mut end = None;
        // A batch with no answer may have been added in part: no count can then say.
        let mut lost = false;
        let mut files = (kind == "mms").then(|| Attachments::new(self.folder, self.version));
        for batch in batches {
            (self.report)(Msg::Progress {
                done: *self.done,
                total: self.total,
                now: self.name.to_string(),
            });
            if let Some(why) = wait_if_paused(self.device, self.helper) {
                end = Some(Err(match why {
                    JobError::Stopped => STOPPED_DATA.to_string(),
                    JobError::AnotherPhone => why.to_string(),
                    JobError::Disconnected => DISCONNECTED_DATA.to_string(),
                    _ => LOST_DATA.to_string(),
                }));
                break;
            }
            let pushed = match &mut files {
                Some(files) => {
                    (self.report)(Msg::Status("Copying picture message attachments…".into()));
                    files.push(self.device, &self.helper.inbox(), &batch)
                }
                None => Vec::new(),
            };
            // A picture cut short that the phone would not remove would be added as half a
            // picture: its message is left out.
            let whole = batch.len();
            let batch: Vec<&Value> = match &files {
                Some(files) => batch.into_iter().filter(|m| !files.cut(m)).collect(),
                None => batch,
            };
            failed += whole - batch.len();
            *self.done += whole - batch.len();
            let answer = match batch.is_empty() {
                true => Ok((0, 0)),
                false => self.helper.insert(kind, &batch),
            };
            // The helper has read them; they need not wait on the phone. A batch the phone
            // did not answer leaves its copies in the helper's own folder, which goes when the
            // helper is removed, so nothing is said.
            let pushed: Vec<&str> = pushed.iter().map(String::as_str).collect();
            if crate::job::same_phone_now(self.device) {
                self.device.shell_each("rm -f", &pushed);
            }
            match answer {
                Ok((a, f)) => {
                    added += a;
                    failed += f;
                    sent_any = sent_any || !batch.is_empty();
                }
                Err(why) => {
                    lost = matches!(why, Failure::Lost);
                    end = Some(refused(self.name, &why).ok_or_else(|| match why {
                        Failure::Lost if self.device.connected() && !stopped() => format!(
                            "The phone took too long to add {}. What was added so far stays on the phone; restore again to add the rest.",
                            self.name.to_lowercase()
                        ),
                        _ => gone(self.device),
                    }));
                    break;
                }
            }
            *self.done += batch.len();
        }
        // Android drops some writes without an error, such as messages from an app that is not
        // the messages app: what the phone shows now is what counts.
        let mut confirmed = !sent_any;
        if sent_any && let Ok(after) = self.helper.items(kind) {
            let still = missing(kind, saved, &as_saved(kind, after)).1.len();
            let shown = shown_added(lacking, still, added);
            failed += added - shown;
            added = shown;
            confirmed = true;
        }
        // The helper counts a message whose picture never arrived as failed; this says why.
        if let Some(note) = files.as_ref().and_then(Attachments::unsent_note) {
            end = Some(match end {
                None => Ok(note),
                Some(Ok(line)) => Ok(format!("{note}\n{line}")),
                Some(Err(e)) => Err(format!("{note}\n{e}")),
            });
        }
        (added, failed, confirmed && !lost, end)
    }
}

/// How many of the `added` items the phone shows: as many fewer saved items as it now lacks
/// than the `before` it lacked. Matched against all saved items, a copy dropped by the phone
/// is not hidden by one alike that was already there.
fn shown_added(before: usize, still: usize, added: usize) -> usize {
    before.saturating_sub(still).min(added)
}

/// The picture message attachments of a backup, pushed to the phone a batch at a time.
struct Attachments {
    /// Each attachment's copy in the backup, sealed or not, by its own name.
    by_name: HashMap<String, PathBuf>,
    /// Plain copies of sealed attachments; None when no temporary folder could be made.
    scratch: Option<Scratch>,
    /// How many attachments could not be opened or did not reach the phone whole.
    unsent: usize,
    /// Attachments that reached the phone cut short and could not be removed from it.
    cut_short: HashSet<String>,
}

impl Attachments {
    fn new(folder: &Path, version: Option<&AsOf>) -> Self {
        let by_name = attachments(folder, version)
            .into_values()
            .filter_map(|a| {
                let name = plain_path(&a.at)
                    .file_name()?
                    .to_string_lossy()
                    .into_owned();
                Some((name, a.at))
            })
            .collect();
        Self {
            by_name,
            scratch: Scratch::new().ok(),
            unsent: 0,
            cut_short: HashSet::new(),
        }
    }

    /// True when a part of the picture message `m` reached the phone cut short and is still
    /// there.
    fn cut(&self, m: &Value) -> bool {
        m["parts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|p| p["file"].as_str())
            .any(|name| self.cut_short.contains(name))
    }

    /// Why some picture messages were not added, when an attachment did not reach the phone.
    fn unsent_note(&self) -> Option<String> {
        Some(match self.unsent {
            0 => return None,
            1 => "1 picture message attachment could not be copied to the phone, so its message was not added. Restore again to retry.".to_string(),
            n => format!("{} picture message attachments could not be copied to the phone, so their messages were not added. Restore again to retry.", count(n)),
        })
    }

    /// Pushes the attachments of `batch` (picture messages) to `inbox`, where the helper reads
    /// them, opening sealed ones first. Returns the phone paths sent, to remove once added. A
    /// file that does not arrive whole is removed, so the helper counts its message failed.
    fn push(&mut self, device: &dyn Device, inbox: &str, batch: &[&Value]) -> Vec<String> {
        let names: Vec<&str> = batch
            .iter()
            .flat_map(|m| m["parts"].as_array().into_iter().flatten())
            .filter_map(|p| p["file"].as_str())
            .collect();
        if names.is_empty() {
            return Vec::new();
        }
        let into = self.scratch.as_mut().and_then(|s| s.batch().ok());
        let mut sending: Vec<(&str, PathBuf)> = Vec::new();
        for name in &names {
            let Some(local) = self.by_name.get(*name) else {
                continue;
            };
            // Pictures in messages are small: each is copied to its end, also after Stop.
            match Scratch::pushable(local, name, 0, into.as_deref(), false, &|| false) {
                Ok((file, _)) => sending.push((name, file)),
                Err(_) => self.unsent += 1,
            }
        }
        let (sent_names, files): (Vec<&str>, Vec<PathBuf>) = sending.into_iter().unzip();
        device.shell_each("mkdir -p", &[inbox]);
        for chunk in files.chunks(100) {
            let _ = device.push(chunk, &format!("{inbox}/"));
        }
        // adb says nothing when a push fails (a full phone): what is in the inbox whole counts.
        let at: Vec<String> = sent_names.iter().map(|n| format!("{inbox}/{n}")).collect();
        let paths: Vec<&str> = at.iter().map(String::as_str).collect();
        let said = device.shell_each("stat -c '%s %n'", &paths).out;
        let arrived = stat_sizes(&said);
        let short: Vec<(&str, &str)> = sent_names
            .iter()
            .copied()
            .zip(&files)
            .zip(&paths)
            .filter(|((_, file), at)| {
                arrived.get(**at).copied() != std::fs::metadata(file).ok().map(|m| m.len())
            })
            .map(|((name, _), at)| (name, *at))
            .collect();
        self.unsent += short.len();
        // A part that arrived cut short goes before the helper reads it: the helper then counts
        // its message failed instead of adding it with half a picture.
        let short_at: Vec<&str> = short.iter().map(|(_, at)| *at).collect();
        if crate::job::same_phone_now(device) {
            device.shell_each("rm -f", &short_at);
        }
        // Any still there, or not known to be gone, keep their message from the helper.
        let left = device.shell_each("stat -c '%s %n'", &short_at);
        let still = stat_sizes(&left.out);
        self.cut_short.extend(
            short
                .iter()
                .filter(|(_, at)| still.contains_key(at) || left.unanswered.iter().any(|u| u == at))
                .map(|(name, _)| name.to_string()),
        );
        // The plain copies are on the phone now: gone before the next batch's are made.
        if let Some(dir) = into {
            let _ = std::fs::remove_dir_all(dir);
        }
        names.iter().map(|n| format!("{inbox}/{n}")).collect()
    }
}

/// Waits while the job is paused, keeping the helper's connection alive: it closes one that is
/// quiet for ten minutes. Some says why the job ended before it goes on.
fn wait_if_paused(device: &dyn Device, helper: &Helper) -> Option<JobError> {
    let mut last = Instant::now();
    hold_phone_while(device, &mut || {
        if last.elapsed() > Duration::from_secs(60) {
            let _ = helper.sms_role();
            last = Instant::now();
        }
    })
}

/// The phone's messages app before the helper asked to take over.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Previous {
    /// The helper already was: an earlier restore was cut short (the app closed, the phone
    /// was unplugged) before the user switched back. It has no inbox of its own, so the user
    /// is still asked to switch back at the end, to "your messages app" as its name is lost.
    Helper,
    /// The phone had none.
    None,
    /// The app with this name.
    App(String),
}

/// The phone's messages app, lent to the helper for one restore: Android lets only the messages
/// app add messages. The loan is taken when the first messages are about to be added and given
/// back when the restore ends, however it ends. A Stop, a failed switch and an unplug end the
/// restore through [`SmsRoleLoan::give_back`]; a panic drops the loan, which gives it back too.
struct SmsRoleLoan<'a> {
    helper: Helper,
    device: &'a dyn Device,
    phone: &'a str,
    report: &'a dyn Fn(Msg),
    /// The messages app before the helper was asked to take over, once it was asked.
    previous: Option<Previous>,
}

impl SmsRoleLoan<'_> {
    /// Makes the helper the messages app, asking the user once per restore.
    fn take(&mut self) -> Result<(), String> {
        if self.previous.is_some() {
            return Ok(());
        }
        take_sms_role(&self.helper, self.phone, self.report, &mut self.previous)
    }

    /// Gives the messages app back now, then removes the helper. The notes say so when the
    /// helper had to stay, or could not be removed.
    fn give_back(mut self) -> Vec<String> {
        if self.helper.other_phone() {
            return Vec::new();
        }
        let back = self.hand_back();
        // The wait for the user can take minutes: check again before removing the helper.
        if !crate::job::same_phone_now(self.device) {
            // Unconfirmed is not proven another: Drop would still uninstall. Keep it, as when
            // it is still the messages app. One a notice lent is the notice's to remove or name.
            let owned = !self.helper.kept();
            self.helper.keep();
            let mut notes: Vec<String> = back.into_iter().collect();
            if notes.is_empty() && owned {
                notes.push(helper::NOT_REMOVED.to_string());
            }
            return notes;
        }
        back.into_iter().chain(self.helper.remove()).collect()
    }

    /// Gives the messages app back, if it was asked for and not given back yet.
    fn hand_back(&mut self) -> Option<String> {
        let previous = self.previous.take()?;
        if self.helper.other_phone() {
            return None;
        }
        give_back_sms_role(&mut self.helper, self.phone, &previous, self.report)
    }
}

impl Drop for SmsRoleLoan<'_> {
    fn drop(&mut self) {
        // Only a panic gets here with the role still lent. Its note is lost with the restore's
        // words, but `HOLDS_MESSAGES_ROLE` stays set, so closing the window still says it.
        self.hand_back();
    }
}

/// Makes the helper the phone's messages app, which Android requires to add messages. Sets
/// `previous` to the app that was, to switch back to, before asking the user.
fn take_sms_role(
    helper: &Helper,
    phone: &str,
    report: &dyn Fn(Msg),
    previous: &mut Option<Previous>,
) -> Result<(), String> {
    let lost = "The phone stopped answering. Messages were not restored; plug it back in and restore again.";
    let role = helper.sms_role().ok_or(lost)?;
    if role.default {
        *previous = Some(Previous::Helper);
        helper::HOLDS_MESSAGES_ROLE.store(true, Ordering::Relaxed);
        return Ok(());
    }
    *previous = Some(match role.name.as_str() {
        "" => Previous::None,
        name => Previous::App(name.to_string()),
    });
    report(Msg::Status(format!(
        "On {phone}, choose Phone Backup Helper as the messages app for now. You switch back at the end."
    )));
    // The phone may switch from here on, whatever this job does next.
    helper::HOLDS_MESSAGES_ROLE.store(true, Ordering::Relaxed);
    let ask = helper.ask_sms_role();
    let waited = poll_until(
        helper.clock(),
        Duration::from_secs(180),
        Duration::from_secs(1),
        stopped,
        || {
            let Some(role) = helper.sms_role() else {
                return Some(Err(lost.to_string()));
            };
            if role.default {
                return Some(Ok(()));
            }
            // Android also answers no by itself once the user has said no twice.
            (role.answer == format!("{ask}:denied")).then(|| Err(format!(
                "Messages were not restored: on {phone}, Phone Backup Helper was not chosen as the messages app. Restore again and choose it when the phone asks. If the phone does not ask, choose it in Settings, under Default apps."
            )))
        },
    );
    match waited {
        Waited::Done(taken) => taken,
        Waited::Cancelled => Err(STOPPED_DATA.into()),
        Waited::TimedOut => Err("Messages were not restored: the phone did not make Phone Backup Helper its messages app. Restore again and choose it when the phone asks.".into()),
    }
}

/// If the helper is the phone's messages app (this job made it so, or an earlier restore that
/// was cut short left it so), opens the phone's default apps screen and waits for the user to
/// choose another one again, even after a Stop. If they do not, the helper stays on the phone,
/// since removing the messages app leaves some phones with none, and the returned note says so;
/// `HOLDS_MESSAGES_ROLE` then stays set, so closing the window still says it.
fn give_back_sms_role(
    helper: &mut Helper,
    phone: &str,
    previous: &Previous,
    report: &dyn Fn(Msg),
) -> Option<String> {
    let note = hand_back_sms_role(helper, phone, previous, report);
    helper::HOLDS_MESSAGES_ROLE.store(note.is_some(), Ordering::Relaxed);
    note
}

/// The work of [`give_back_sms_role`].
fn hand_back_sms_role(
    helper: &mut Helper,
    phone: &str,
    previous: &Previous,
    report: &dyn Fn(Msg),
) -> Option<String> {
    let choose = switch_back_to(
        previous,
        helper.sms_role().as_ref(),
        helper.holds_sms_role(),
    )?;
    report(Msg::Status(format!(
        "On {phone}, choose {choose} as the messages app again."
    )));
    helper.open_default_apps();
    // Not cut short by Stop: the user still has to switch back. A helper still busy with a
    // batch that Stop cut short does not answer, but the phone's settings do.
    let waited = poll_until(
        helper.clock(),
        Duration::from_secs(180),
        Duration::from_secs(1),
        || false,
        || match helper.holds_sms_role() {
            Some(true) => None,
            Some(false) => Some(true),
            // The phone stopped answering, so the helper may still hold the role.
            None => Some(false),
        },
    );
    if waited == Waited::Done(true) {
        return None;
    }
    helper.keep();
    Some(format!(
        "Phone Backup Helper is still the messages app on {phone}, so it stays there. In Settings, under Default apps, choose {choose} again; then you can uninstall Phone Backup Helper."
    ))
}

/// The messages app the user must choose again at the end of a restore, or None when the
/// helper is not the messages app any more: its own answer (`now`) says no and the phone's
/// list (`holds`) also says no. Also when it already was before this restore: a restore cut
/// short left it so, and it must not stay. A phone that did not answer (`now` or `holds` None)
/// may still have the helper, so the user is asked all the same.
fn switch_back_to<'a>(
    previous: &'a Previous,
    now: Option<&helper::SmsRole>,
    holds: Option<bool>,
) -> Option<&'a str> {
    if now.is_some_and(|r| !r.default) && holds == Some(false) {
        return None;
    }
    Some(match previous {
        Previous::App(name) => name.as_str(),
        Previous::Helper | Previous::None => "your messages app",
    })
}

#[cfg(test)]
mod tests {
    use super::super::SwapIdentity;
    use super::*;
    use crate::phone::AdbDevice;
    use std::fs;
    use std::io::{BufRead, BufReader, Write};
    use std::path::PathBuf;

    /// A phone whose identity a test can swap, and which records helper installs.
    struct SwapRestore {
        identity: SwapIdentity,
        tag_fails: std::sync::atomic::AtomicBool,
        helper_calls: std::sync::atomic::AtomicUsize,
    }

    impl SwapRestore {
        fn new() -> Self {
            Self {
                identity: SwapIdentity::new(),
                tag_fails: std::sync::atomic::AtomicBool::new(false),
                helper_calls: std::sync::atomic::AtomicUsize::new(0),
            }
        }
    }

    impl Device for SwapRestore {
        fn serial(&self) -> &str {
            &self.identity.serial
        }
        fn id(&self) -> String {
            self.identity.id.lock().unwrap().clone()
        }
        fn android_id(&self) -> Option<String> {
            self.identity.android_id.lock().unwrap().clone()
        }
        fn tag(&self) -> Result<Option<String>, String> {
            if self.tag_fails.load(std::sync::atomic::Ordering::Relaxed) {
                return Err("no answer".into());
            }
            Ok(self.identity.tag.lock().unwrap().clone())
        }
        fn shell(&self, _: &str) -> Result<String, String> {
            Ok(String::new())
        }
        fn shell_to_end(&self, _: &str) -> Result<String, String> {
            Ok(String::new())
        }
        fn pull(&self, _: &[&str], _: &Path) {}
        fn push(&self, _: &[PathBuf], _: &str) -> Result<(), String> {
            Err("not in this test".into())
        }
        fn install(&self, _: &[PathBuf]) -> Result<(), String> {
            Err("not in this test".into())
        }
        fn connected(&self) -> bool {
            true
        }
        fn helper(&self, _: Put, _: &dyn Fn(&str)) -> Result<Helper, String> {
            self.helper_calls
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Err("no helper in this test".into())
        }
    }

    #[test]
    fn pause_then_swap_does_not_install_the_helper_on_the_other_phone() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        fs::create_dir_all(&data).unwrap();
        fs::write(
            data.join("contacts.txt"),
            "Row: 0 contact_id=1, mimetype=vnd.android.cursor.item/phone_v2, display_name=Ann, data1=555\n",
        )
        .unwrap();
        let phone = SwapRestore::new();
        let cancel = crate::job::Cancel::new();
        let _job = cancel.enter();
        crate::job::watch_phone(&phone);
        cancel.pause(true);
        phone.identity.swap();
        cancel.pause(false);
        let _ = restore_personal(
            (&phone, "Pixel"),
            dir.path(),
            [true, false, false, false],
            None,
            false,
            &|_| {},
        );
        assert_eq!(
            phone
                .helper_calls
                .load(std::sync::atomic::Ordering::Relaxed),
            0
        );
    }

    /// A helper on this computer that proves itself, then hands the open connection to `after`.
    fn helper_after_greeting(
        after: impl FnOnce(&mut std::net::TcpStream, &mut BufReader<std::net::TcpStream>)
        + Send
        + 'static,
    ) -> Helper {
        let server = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = server.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (phone, _) = server.accept().unwrap();
            let mut lines = BufReader::new(phone.try_clone().unwrap());
            let mut phone = phone;
            let mut line = String::new();
            lines.read_line(&mut line).unwrap();
            writeln!(phone, r#"{{"id":1,"ok":true,"proto":1,"proof":"p"}}"#).unwrap();
            after(&mut phone, &mut lines);
        });
        Helper::connect(port, "t", "p").unwrap()
    }

    /// A helper on this computer that proves itself, then hears until the connection closes.
    fn helper_until_closed() -> Helper {
        helper_after_greeting(|_, lines| {
            let mut line = String::new();
            while lines.read_line(&mut line).unwrap_or(0) > 0 {
                line.clear();
            }
        })
    }

    #[test]
    fn give_back_when_the_phone_cannot_be_confirmed_does_not_remove_the_helper() {
        let phone = SwapRestore::new();
        let cancel = crate::job::Cancel::new();
        let _job = cancel.enter();
        crate::job::watch_phone(&phone);
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let heard = seen.clone();
        let helper = helper_until_closed().on_made_up_phone(Box::new(move |line| {
            heard.lock().unwrap().push(line.to_string());
            String::new()
        }));
        cancel.pause(true);
        phone
            .tag_fails
            .store(true, std::sync::atomic::Ordering::Relaxed);
        cancel.stop();
        let loan = SmsRoleLoan {
            helper,
            device: &phone,
            phone: "Pixel",
            report: &|_| {},
            previous: None,
        };

        let _ = loan.give_back();

        let lines = seen.lock().unwrap();
        assert!(
            !lines.iter().any(|line| line == helper::UNINSTALL),
            "{lines:?}"
        );
    }

    #[test]
    fn lines_say_what_was_added() {
        assert_eq!(
            line("Contacts", 812, 0, 0, 0, Said::Check),
            "Contacts: all 812 are already on the phone."
        );
        assert_eq!(
            line("Messages", 10_240, 1_204, 0, 0, Said::Check),
            "Messages: will add 1,204 of 10,240. The other 9,036 are already on the phone."
        );
        assert_eq!(
            line("Call history", 10, 7, 6, 1, Said::Done),
            "Call history: added 6 of 10. 3 were already on the phone. 1 could not be added."
        );
        assert_eq!(
            line("Contacts", 5, 0, 0, 0, Said::Done),
            "Contacts: added 0 of 5. 5 were already on the phone."
        );
    }

    /// A helper on this computer that proves itself, says it is still the messages app once,
    /// then closes, as a phone that stopped answering does.
    fn helper_that_stays_default() -> Helper {
        helper_after_greeting(|phone, lines| {
            let mut line = String::new();
            lines.read_line(&mut line).unwrap();
            let id = serde_json::from_str::<serde_json::Value>(&line).unwrap()["id"].clone();
            writeln!(phone, r#"{{"id":{id},"ok":true,"default":true,"name":""}}"#).unwrap();
        })
    }

    #[test]
    fn a_helper_left_as_the_messages_app_is_still_flagged() {
        let mut helper = helper_that_stays_default();
        let previous = Previous::App("Messages".into());

        let note = give_back_sms_role(&mut helper, "Pixel", &previous, &|_| {});

        assert!(note.is_some_and(|n| n.contains("still the messages app")));
        assert!(helper::HOLDS_MESSAGES_ROLE.load(Ordering::Relaxed));
    }

    #[test]
    fn the_user_switches_back_even_when_an_earlier_restore_left_the_helper() {
        let role = |default| helper::SmsRole {
            default,
            name: String::new(),
            answer: String::new(),
        };
        let app = Previous::App("Messages".into());
        // Left by a restore cut short: the helper must not stay the messages app.
        assert_eq!(
            switch_back_to(&Previous::Helper, Some(&role(true)), Some(true)),
            Some("your messages app")
        );
        assert_eq!(
            switch_back_to(&app, Some(&role(true)), Some(true)),
            Some("Messages")
        );
        assert_eq!(
            switch_back_to(&Previous::None, None, None),
            Some("your messages app")
        );
        // The helper says no, but the phone's list names it, or the list did not answer:
        // the user is still asked.
        assert_eq!(
            switch_back_to(&Previous::Helper, Some(&role(false)), Some(true)),
            Some("your messages app")
        );
        assert_eq!(
            switch_back_to(&Previous::Helper, Some(&role(false)), None),
            Some("your messages app")
        );
        // Already switched back: nothing to ask.
        assert_eq!(
            switch_back_to(&Previous::Helper, Some(&role(false)), Some(false)),
            None
        );
        assert_eq!(switch_back_to(&app, Some(&role(false)), Some(false)), None);
    }

    #[test]
    fn messages_restore_warns_about_picture_messages_first() {
        let messages = check_notes(&|kinds| kinds.contains(&"sms"));
        let contacts_only = check_notes(&|_| false);

        assert!(
            messages.iter().any(|n| n.contains(PICTURE_MESSAGES)),
            "{messages:?}"
        );
        assert!(contacts_only.is_empty());
    }

    #[test]
    fn an_unconfirmed_count_says_it_was_not_checked() {
        assert_eq!(
            line("Contacts", 10, 4, 4, 0, Said::Unconfirmed),
            "Contacts: added 4 of 10. 6 were already on the phone. The phone could not be asked afterwards, so this count is not confirmed; check on the phone."
        );
    }

    #[test]
    fn a_confirmed_count_reads_as_before() {
        assert_eq!(
            line("Contacts", 10, 4, 4, 0, Said::Done),
            "Contacts: added 4 of 10. 6 were already on the phone."
        );
    }

    #[test]
    fn a_stopped_restore_says_what_was_not_added_yet() {
        assert_eq!(
            line("Messages", 1_000, 1_000, 200, 0, Said::Done),
            "Messages: added 200 of 1,000. 800 were not added yet."
        );
    }

    #[test]
    fn a_refused_kind_is_left_out_with_a_reason() {
        let denied = refused("Contacts", &Failure::Denied).unwrap();
        assert!(denied.contains("Allow its permissions"), "{denied}");
        let failed = refused("Calendar", &Failure::Failed("query_failed".into())).unwrap();
        assert!(failed.contains("left out"), "{failed}");
        assert!(refused("Messages", &Failure::NotDefaultSms).is_some());
    }

    #[test]
    fn a_lost_or_stopped_helper_ends_the_restore() {
        assert_eq!(refused("Contacts", &Failure::Lost), None);
        assert_eq!(refused("Contacts", &Failure::Stopped), None);
    }

    #[test]
    fn the_restore_names_contacts_left_with_fewer_details() {
        let said = fewer_details(2, false);

        assert_eq!(
            said.as_deref(),
            Some(
                "2 contacts already on the phone have details in the backup that the phone lacks, such as an address or company; they were left as they are."
            )
        );
    }

    #[test]
    fn a_dropped_copy_of_an_item_already_on_the_phone_is_not_counted_as_added() {
        let (lacking_before, lacking_after, added_by_helper) = (1, 1, 1);

        let shown = shown_added(lacking_before, lacking_after, added_by_helper);

        assert_eq!(shown, 0);
    }

    #[test]
    fn kinds_not_in_the_backup_say_so() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("data")).unwrap();
        let (said, failed) = restore_personal(
            (&AdbDevice::new("no-phone"), "Phone"),
            dir.path(),
            [false, false, true, true],
            None,
            true,
            &|_| {},
        )
        .unwrap();
        assert_eq!(
            said,
            "Calendar: none saved in this backup.\nMessages: none saved in this backup."
        );
        assert_eq!(failed, 0);
    }

    /// Against a real phone or emulator. It adds one test contact, call, event and picture
    /// message, named with the time, and nothing else.
    mod on_phone {
        use super::*;
        use std::fs;
        use std::time::UNIX_EPOCH;

        const PHONE: &str = "vnd.android.cursor.item/phone_v2";

        /// Contacts, calls and an event go onto a phone once: the second restore adds nothing.
        /// Messages need a tap on the phone, so they are tried by hand.
        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn personal_restore_adds_nothing_twice() {
            let serial = std::env::var("PB_E2E_SERIAL").expect("PB_E2E_SERIAL");
            let stamp = std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_millis();
            let dir = tempfile::tempdir().unwrap();
            let data = dir.path().join("data");
            fs::create_dir_all(&data).unwrap();
            fs::write(
                data.join("contacts.txt"),
                format!(
                    "Row: 0 contact_id=1, mimetype={PHONE}, display_name=E2E restore {stamp}, data1=+1 555 {}\n",
                    stamp % 10_000
                ),
            )
            .unwrap();
            fs::write(
                data.join("call_log.txt"),
                format!(
                    "Row: 0 number=+1555{}, name=NULL, date={stamp}, duration=42, type=1\n",
                    stamp % 10_000
                ),
            )
            .unwrap();
            fs::write(
                data.join("calendar.txt"),
                format!(
                    "Row: 0 title=E2E restore {stamp}, dtstart={stamp}, dtend={}, allDay=0, eventLocation=NULL, description=NULL, rrule=FREQ=WEEKLY\n",
                    stamp + 3_600_000
                ),
            )
            .unwrap();
            let which = [true, true, true, false];
            let quiet = |_| {};
            let device = AdbDevice::new(serial);
            let phone = (&device as &dyn Device, "E2E phone");
            let (said, _) = restore_personal(phone, dir.path(), which, None, true, &quiet).unwrap();
            assert_eq!(said.matches("will add all 1.").count(), 3, "{said}");
            let (said, failed) =
                restore_personal(phone, dir.path(), which, None, false, &quiet).unwrap();
            assert_eq!(
                (said.matches("added 1 of 1").count(), failed),
                (3, 0),
                "{said}"
            );
            let (said, _) =
                restore_personal(phone, dir.path(), which, None, false, &quiet).unwrap();
            assert_eq!(said.matches("added 0 of 1").count(), 3, "{said}");
        }

        /// Tap to make Phone Backup Helper the messages app when the phone asks, and to choose
        /// the old one again at the end.
        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn a_message_left_pending_is_removed_before_the_next_restore() {
            let serial = std::env::var("PB_E2E_SERIAL").expect("PB_E2E_SERIAL");
            let device = AdbDevice::new(serial);
            let secs = std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_secs();
            let sub = format!("E2E-pending-{secs}");
            device
                .shell(&format!(
                    "content insert --uri content://mms --bind msg_box:i:1 --bind date:l:{secs} --bind sub:s:{sub} --bind m_type:i:132 --bind tr_id:s:phonebackup-pending"
                ))
                .unwrap();
            let dir = tempfile::tempdir().unwrap();
            let data = dir.path().join("data");
            fs::create_dir_all(&data).unwrap();
            fs::write(
                data.join("mms.txt"),
                format!(
                    "Row: 0 _id=1, date={secs}, msg_box=1, sub={sub}\n\nParts:\nRow: 0 _id=1, mid=1, ct=text/plain, cl=text_0.txt, text=Whole\n\nAddresses:\nRow: 0 msg_id=1, address=+15550199, type=137\n"
                ),
            )
            .unwrap();
            let phone = (&device as &dyn Device, "E2E phone");

            let (said, _) = restore_personal(
                phone,
                dir.path(),
                [false, false, false, true],
                None,
                false,
                &|_| {},
            )
            .unwrap();

            let left = device
                .shell(&format!(
                    "content query --uri content://mms --projection _id:tr_id --where \"sub='{sub}'\""
                ))
                .unwrap();
            device
                .shell(&format!(
                    "content delete --uri content://mms --where \"sub='{sub}'\""
                ))
                .unwrap();
            assert_eq!(left.matches("Row:").count(), 1, "{said}\n{left}");
            assert!(!left.contains("phonebackup-pending"), "{left}");
        }

        /// A backup holding only the calendar event `row` (a line of `content query`), in `dir`.
        fn calendar_backup(dir: &Path, row: &str) {
            let data = dir.join("data");
            fs::create_dir_all(&data).unwrap();
            fs::write(data.join("calendar.txt"), format!("Row: 0 {row}\n")).unwrap();
        }

        /// How many events titled `title` the phone's calendar holds.
        fn events_titled(device: &AdbDevice, title: &str) -> usize {
            device
                .shell(&format!(
                    "content query --uri content://com.android.calendar/events --projection _id --where \"title='{title}'\""
                ))
                .unwrap()
                .matches("Row:")
                .count()
        }

        const CALENDAR: [bool; 4] = [false, false, true, false];

        /// Checklist step 28.
        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn a_calendar_event_with_no_end_is_added_once() {
            let device = AdbDevice::new(std::env::var("PB_E2E_SERIAL").expect("PB_E2E_SERIAL"));
            let stamp = std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_millis();
            let title = format!("E2E no end {stamp}");
            let dir = tempfile::tempdir().unwrap();
            calendar_backup(
                dir.path(),
                &format!(
                    "title={title}, dtstart={stamp}, dtend=NULL, allDay=0, eventLocation=NULL, description=NULL, rrule=NULL"
                ),
            );
            let phone = (&device as &dyn Device, "E2E phone");

            let (first, _) =
                restore_personal(phone, dir.path(), CALENDAR, None, false, &|_| {}).unwrap();
            let (second, failed) =
                restore_personal(phone, dir.path(), CALENDAR, None, false, &|_| {}).unwrap();

            assert!(first.contains("added 1 of 1"), "{first}");
            assert_eq!(
                (second.matches("added 0 of 1").count(), failed),
                (1, 0),
                "{second}"
            );
            assert_eq!(events_titled(&device, &title), 1);
        }

        /// Turns the phone's calendar back on when dropped, even when the test fails.
        struct CalendarOn<'a>(&'a AdbDevice);

        impl Drop for CalendarOn<'_> {
            fn drop(&mut self) {
                let _ = self.0.shell("pm enable com.android.providers.calendar");
                // The calendar answers again only once it has started.
                std::thread::sleep(std::time::Duration::from_secs(3));
            }
        }

        /// Checklist step 29: with Calendar Storage turned off, the calendar is left out and
        /// nothing is added; turned on again, a restore adds the event once.
        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn a_turned_off_calendar_is_left_out_then_added_once() {
            let device = AdbDevice::new(std::env::var("PB_E2E_SERIAL").expect("PB_E2E_SERIAL"));
            let stamp = std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_millis();
            let title = format!("E2E off {stamp}");
            let dir = tempfile::tempdir().unwrap();
            calendar_backup(
                dir.path(),
                &format!(
                    "title={title}, dtstart={stamp}, dtend={}, allDay=0, eventLocation=NULL, description=NULL, rrule=NULL",
                    stamp + 3_600_000
                ),
            );
            let phone = (&device as &dyn Device, "E2E phone");
            let on = CalendarOn(&device);
            device
                .shell("pm disable-user --user 0 com.android.providers.calendar")
                .unwrap();

            let (off, _) =
                restore_personal(phone, dir.path(), CALENDAR, None, false, &|_| {}).unwrap();
            drop(on);
            let (first, _) =
                restore_personal(phone, dir.path(), CALENDAR, None, false, &|_| {}).unwrap();
            let (second, _) =
                restore_personal(phone, dir.path(), CALENDAR, None, false, &|_| {}).unwrap();

            assert!(
                off.contains("Calendar:") && off.contains("left out"),
                "{off}"
            );
            assert!(first.contains("added 1 of 1"), "{first}");
            assert!(second.contains("added 0 of 1"), "{second}");
            assert_eq!(events_titled(&device, &title), 1);
        }

        /// Records the phone's messages app now and puts it back, with the helper removed from
        /// the role and the test messages removed, when dropped.
        struct SmsRoleGuard {
            device: AdbDevice,
            before: String,
            /// The `content delete` commands that remove only this test's messages.
            cleanup: Vec<String>,
        }

        impl SmsRoleGuard {
            fn new(device: &AdbDevice, cleanup: Vec<String>) -> Self {
                let before = device
                    .shell("cmd role get-role-holders android.app.role.SMS")
                    .unwrap_or_default();
                Self {
                    device: device.clone(),
                    before,
                    cleanup,
                }
            }

            /// Puts the messages app back as it was before the test, and takes the helper out
            /// of the role.
            fn switch_back(&self) {
                for package in self
                    .before
                    .lines()
                    .map(str::trim)
                    .filter(|p| !p.is_empty() && !p.contains(char::is_whitespace))
                {
                    let _ = self.device.shell(&format!(
                        "cmd role add-role-holder android.app.role.SMS {package}"
                    ));
                }
                let _ = self.device.shell(
                    "cmd role remove-role-holder android.app.role.SMS org.phonebackup.companion",
                );
            }
        }

        impl Drop for SmsRoleGuard {
            fn drop(&mut self) {
                self.switch_back();
                for command in &self.cleanup {
                    let _ = self.device.shell(command);
                }
            }
        }

        /// The deletes for only the seeded old-release messages the restore tests add, leaving
        /// the phone's own messages and other seeded rows alone.
        fn seed_message_deletes() -> Vec<String> {
            vec![
                "content delete --uri content://sms --where \"address='+15550100' and date=1700000000 and body='Hello there'\"".into(),
                "content delete --uri content://mms --where \"date=1700000000 and sub IS NULL\"".into(),
            ]
        }

        /// Removes only the seeded old-release messages before the next release is tried.
        fn clear_test_messages(device: &AdbDevice) {
            for command in seed_message_deletes() {
                let _ = device.shell(&command);
            }
        }

        /// The phone's Android API level from `getprop`, or 0 when it did not say.
        fn sdk_level(device: &AdbDevice) -> u32 {
            device
                .shell("getprop ro.build.version.sdk")
                .unwrap_or_default()
                .trim()
                .parse()
                .unwrap_or(0)
        }

        /// When the restore asks for the messages app back, picks the app that held it before
        /// the test, so the restore does not wait three minutes.
        fn report_switching_back(guard: &SmsRoleGuard, m: Msg) {
            if let Msg::Status(s) = m
                && s.contains("as the messages app again")
            {
                guard.switch_back();
            }
        }

        /// Checklist step 4: on Android 10 and later, the helper with the messages permission
        /// is made the messages app by the phone's role command, and a restore adds texts. A
        /// helper already on the phone is installed over, keeps the role, and goes on.
        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn messages_restore_with_helper_as_messages_app_and_reinstall_over() {
            let device = AdbDevice::new(std::env::var("PB_E2E_SERIAL").expect("PB_E2E_SERIAL"));
            if sdk_level(&device) < 29 {
                // Android 6 to 9 choose the messages app the older way, with a tap. Starting
                // the helper once shows the extra permission does no harm there.
                let helper = device.helper(Put::Fresh, &|_| {}).unwrap();
                drop(helper);
                return;
            }
            let stamp = std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_millis();
            let guard = SmsRoleGuard::new(
                &device,
                vec![format!(
                    "content delete --uri content://sms --where \"address='+15550198' and body='E2E-191-{stamp}'\""
                )],
            );
            let mut first = device.helper(Put::Fresh, &|_| {}).unwrap();
            first.keep();
            drop(first);
            device
                .shell("cmd role add-role-holder android.app.role.SMS org.phonebackup.companion")
                .unwrap();
            let mut over = device.helper(Put::Over, &|_| {}).unwrap();
            assert!(
                over.sms_role().is_some_and(|role| role.default),
                "the helper lost the messages app role when installed over"
            );
            over.keep();
            drop(over);
            let dir = tempfile::tempdir().unwrap();
            let data = dir.path().join("data");
            fs::create_dir_all(&data).unwrap();
            fs::write(
                data.join("sms.txt"),
                format!("Row: 0 address=+15550198, date={stamp}, type=1, body=E2E-191-{stamp}\n"),
            )
            .unwrap();
            let phone = (&device as &dyn Device, "E2E phone");
            let report = |m: Msg| report_switching_back(&guard, m);

            let (said, failed) = restore_personal(
                phone,
                dir.path(),
                [false, false, false, true],
                None,
                false,
                &report,
            )
            .unwrap();

            let body = device
                .shell(
                    "content query --uri content://sms --projection body --where \"address='+15550198'\"",
                )
                .unwrap();
            assert_eq!(failed, 0, "{said}");
            assert!(said.contains("added 1 of 1"), "{said}");
            assert!(body.contains(&format!("E2E-191-{stamp}")), "{body}");
        }

        const OLD_RELEASES: [&str; 5] = ["v2.0.0", "v2.0.1", "v2.1.0", "v2.1.1", "v2.1.2"];

        /// Checklist step 4: the texts saved by each release from 2.0.0 to 2.1.2 come back on
        /// Android 10 and later with the helper as the messages app.
        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn old_backups_messages_restore_with_helper_as_messages_app() {
            let device = AdbDevice::new(std::env::var("PB_E2E_SERIAL").expect("PB_E2E_SERIAL"));
            if sdk_level(&device) < 29 {
                return;
            }
            let guard = SmsRoleGuard::new(&device, seed_message_deletes());
            let report = |m: Msg| report_switching_back(&guard, m);
            let phone = (&device as &dyn Device, "E2E phone");
            for release in OLD_RELEASES {
                clear_test_messages(&device);
                let before = device
                    .shell(
                        "content query --uri content://sms --projection body --where \"address='+15550100' and date=1700000000 and body='Hello there'\"",
                    )
                    .unwrap();
                assert!(!before.contains("Hello there"), "{release}: {before}");
                let mut helper = device.helper(Put::Fresh, &|_| {}).unwrap();
                helper.keep();
                drop(helper);
                device
                    .shell(
                        "cmd role add-role-holder android.app.role.SMS org.phonebackup.companion",
                    )
                    .unwrap();
                let root = Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("tests/it/data/old-releases")
                    .join(release)
                    .join("plain/Pixel_FAKE0001");
                let (said, failed) = restore_personal(
                    phone,
                    &root,
                    [false, false, false, true],
                    None,
                    false,
                    &report,
                )
                .unwrap_or_else(|e| panic!("{release}: {e}"));
                let body = device
                    .shell(
                        "content query --uri content://sms --projection address:body --where \"address='+15550100'\"",
                    )
                    .unwrap();
                assert_eq!(failed, 0, "{release}: {said}");
                assert!(
                    said.contains("added ") && !said.contains("added 0 of"),
                    "{release}: {said}"
                );
                assert!(body.contains("Hello there"), "{release}: {body}");
            }
        }
    }
}
