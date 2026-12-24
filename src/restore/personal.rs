//! Puts a backup's contacts, call history, calendar and messages back on a phone through the
//! helper app. Nothing on the phone is changed or removed; only what it lacks is added.
//! See docs/plans/01-personal-data-restore.md. What the backup holds and what the phone lacks
//! is worked out in `items`; this is the talking to the phone.

use crate::disk::{Inside, no_link_below};
use crate::job::{Cancel, JobError, Msg, Waited, poll_until, stopped};
use crate::library::AsOf;
use crate::phone::conn::Failure;
use crate::phone::helper::{self, Helper, Put};
use crate::phone::{Device, Outgoing, Sent};
use crate::restore::files::{backup_root, mtime_of};
use crate::restore::items::{
    as_saved, attachments, data_file, data_path, has_rows, missing, more_details, saved_items,
    unsendable,
};
use crate::restore::scratch::{Scratch, needs_copy};
use crate::store::{first_locked, locate, plain_path, plain_size};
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
pub const PICTURE_MESSAGES: &str = "Picture messages sent to you in those minutes may not arrive: if one is missing, ask the sender to send it again.";

/// The helper's kinds, each with its line's name and which of `PERSONAL` it belongs to.
const KINDS: [(&str, &str, usize); 5] = [
    ("contacts", "Contacts", 0),
    ("calllog", "Call history", 1),
    ("calendar", "Calendar", 2),
    ("sms", "Messages", 3),
    ("mms", "Picture messages", 3),
];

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
    if items.is_empty() {
        return Ok((said.join("\n"), failed_all));
    }
    let say = |s: &str| report(Msg::Status(s.into()));
    let mut put = device.restore_put();
    let helper = loop {
        match device.helper(put, &say) {
            Ok(mut helper) => {
                if put == Put::Ready {
                    helper.stay();
                }
                break helper;
            }
            Err(_) if stopped() => return Err(STOPPED_DATA.into()),
            Err(_) if !device.connected() => return Err(DISCONNECTED_DATA.into()),
            Err(_) if put == Put::Ready => put = Put::Fresh,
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
                return Ok((said.join("\n"), failed_all + 1));
            }
        }
    };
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
                continue;
            }
        };
        let (count, new) = missing(kind, saved, &on_phone);
        if *kind == "contacts" {
            fewer = more_details(saved, &on_phone);
        }
        // Picture messages whose pictures were not saved cannot come back.
        let (lost, new): (Vec<&Value>, Vec<&Value>) =
            new.into_iter().partition(|i| i["lost"] == true);
        todo.push((*kind, *name, count, new, lost.len()));
    }
    if check {
        for (kind, name, saved, new, lost) in &todo {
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

    let total: usize = todo.iter().map(|(.., new, _)| new.len()).sum();
    let mut done = 0;
    let mut loan = SmsRoleLoan {
        helper,
        phone,
        report,
        previous: None,
    };
    let mut result = Ok(());
    for (kind, name, saved, new, lost) in &todo {
        if new.is_empty() {
            said.push(line(name, *saved, *lost, 0, *lost, Said::Done));
            if *kind == "contacts" {
                said.extend(fewer_details(fewer, false));
            }
            failed_all += lost;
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
        match end {
            Some(Ok(note)) => said.push(note),
            Some(Err(e)) => {
                result = Err(e);
                break;
            }
            None => {}
        }
    }
    report(Msg::Progress {
        done,
        total,
        now: String::new(),
    });
    // Also after a Stop or a failed switch: the user may have said yes on the phone anyway.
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
        // A restored message is never one a messages app would send again.
        let sendable: Vec<Value> = new.iter().map(|i| unsendable(kind, i)).collect();
        let refs: Vec<&Value> = sendable.iter().collect();
        let (batches, too_big) = helper::batches(kind, &refs);
        let (mut added, mut failed) = (0, too_big);
        let mut sent: Vec<Value> = Vec::new();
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
            if wait_if_paused(self.helper) {
                end = Some(Err(STOPPED_DATA.to_string()));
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
            self.device.shell_each("rm -f", &pushed);
            match answer {
                Ok((a, f)) => {
                    added += a;
                    failed += f;
                    sent.extend(batch.iter().map(|v| (*v).clone()));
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
        let mut confirmed = sent.is_empty();
        if !sent.is_empty()
            && let Ok(after) = self.helper.items(kind)
        {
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

/// One attachment of a batch on its way to the phone.
struct Tried {
    /// Its own name in the backup and in the inbox.
    name: String,
    /// Its copy in the backup, sealed or not.
    local: PathBuf,
    /// The size of its own bytes, from the backup file; None when it cannot be known.
    expected: Option<u64>,
    /// True when its send ended `Sent::Done`, or the push fallback had a file to push for it.
    sent: bool,
}

/// The picture message attachments of a backup, pushed to the phone a batch at a time.
struct Attachments<'a> {
    /// Each attachment's copy in the backup, sealed or not, by its own name.
    by_name: HashMap<String, PathBuf>,
    /// Opens the attachments for the direct way, never through a link.
    inside: Inside<'a>,
    /// Plain copies of attachments the direct way did not take, in a temporary folder made
    /// when one is needed.
    scratch: Scratch,
    /// True while the inbox was made and the last batch had no attachment missing.
    inbox_ready: bool,
    /// How many attachments could not be opened or did not reach the phone whole.
    unsent: usize,
    /// Attachments that reached the phone cut short and could not be removed from it.
    cut_short: HashSet<String>,
}

impl<'a> Attachments<'a> {
    fn new(folder: &'a Path, version: Option<&AsOf>) -> Self {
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
            inside: Inside::new(backup_root(folder)),
            scratch: Scratch::new(),
            inbox_ready: false,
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
    /// them: sealed ones are opened as they are read straight from the backup, and only what the
    /// direct way does not take goes by push through plain copies. Every attachment tried is
    /// checked on the phone; one that did not arrive whole is removed and counted once, and one
    /// still there keeps its message from the helper. Returns the phone paths to remove once the
    /// messages were added. `mkdir -p` is sent before the first batch and again only after a
    /// batch in which an attachment did not arrive.
    fn push(&mut self, device: &dyn Device, inbox: &str, batch: &[&Value]) -> Vec<String> {
        let names: Vec<&str> = batch
            .iter()
            .flat_map(|m| m["parts"].as_array().into_iter().flatten())
            .filter_map(|p| p["file"].as_str())
            .collect();
        if names.is_empty() {
            return Vec::new();
        }
        if !self.inbox_ready {
            device.shell_each("mkdir -p", &[inbox]);
        }
        let mut tried: Vec<Tried> = names
            .iter()
            .filter_map(|name| {
                let local = self.by_name.get(*name)?.clone();
                let expected = std::fs::metadata(&local)
                    .ok()
                    .and_then(|m| plain_size(&local, m.len()));
                Some(Tried {
                    name: (*name).to_string(),
                    local,
                    expected,
                    sent: false,
                })
            })
            .collect();
        let how = match tried.is_empty() {
            true => Vec::new(),
            false => send_direct(device, &self.inside, &tried, inbox).unwrap_or_default(),
        };
        let mut fallback = Vec::new();
        for (i, t) in tried.iter_mut().enumerate() {
            match how.get(i) {
                Some(Sent::Done) => t.sent = true,
                Some(Sent::Halted) => {}
                Some(Sent::Push) | None => fallback.push(i),
            }
        }
        push_fallback(
            device,
            &self.inside,
            &mut self.scratch,
            inbox,
            &mut tried,
            &fallback,
        );
        // adb says nothing when a push fails (a full phone), and a direct send can fail after
        // part went: what is in the inbox at its own size counts.
        let at: Vec<String> = tried
            .iter()
            .map(|t| format!("{inbox}/{}", t.name))
            .collect();
        let paths: Vec<&str> = at.iter().map(String::as_str).collect();
        let said = device.shell_each("stat -c '%s %n'", &paths).out;
        let arrived = sizes(&said);
        let missing: Vec<usize> = tried
            .iter()
            .enumerate()
            .filter(|(i, t)| {
                let size = arrived.get(paths[*i]).copied();
                !(t.sent && t.expected.is_some_and(|n| size == Some(n)))
            })
            .map(|(i, _)| i)
            .collect();
        self.unsent += missing.len();
        self.inbox_ready = missing.is_empty();
        // Anything that did not arrive whole goes before the helper reads it: the helper then
        // counts its message failed instead of adding it with half a picture.
        let missing_at: Vec<&str> = missing.iter().map(|&i| paths[i]).collect();
        device.shell_each("rm -f", &missing_at);
        // Any still there, or not known to be gone, keep their message from the helper.
        let left = device.shell_each("stat -c '%s %n'", &missing_at);
        let still = sizes(&left.out);
        for &i in &missing {
            let at = paths[i];
            if still.contains_key(at) || left.unanswered.iter().any(|u| u == at) {
                self.cut_short.insert(tried[i].name.clone());
            }
        }
        names.iter().map(|n| format!("{inbox}/{n}")).collect()
    }
}

/// Pushes the `fallback` attachments by `device.push`, through plain copies in `scratch`
/// where a file needs one. A file reached through a link is skipped and stays unsent. The batch
/// folder is removed right after the push.
fn push_fallback(
    device: &dyn Device,
    inside: &Inside,
    scratch: &mut Scratch,
    inbox: &str,
    tried: &mut [Tried],
    fallback: &[usize],
) {
    let fallback: Vec<usize> = fallback
        .iter()
        .copied()
        .filter(|&i| no_link_below(inside.root(), &tried[i].local))
        .collect();
    let into = if fallback.iter().any(|&i| needs_copy(&tried[i].local)) {
        scratch.batch().ok()
    } else {
        None
    };
    let mut files: Vec<PathBuf> = Vec::new();
    for &i in &fallback {
        let t = &mut tried[i];
        if let Ok((file, _)) = Scratch::pushable(&t.local, &t.name, 0, into.as_deref(), false) {
            t.sent = true;
            files.push(file);
        }
    }
    for chunk in files.chunks(100) {
        let _ = device.push(chunk, &format!("{inbox}/"));
    }
    if let Some(dir) = into {
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// Sends `tried` into `inbox` the direct way, each read from the backup through `inside` and
/// opened as it is read if sealed. None when this phone has no direct way.
fn send_direct(
    device: &dyn Device,
    inside: &Inside,
    tried: &[Tried],
    inbox: &str,
) -> Option<Vec<Sent>> {
    let mut files: Vec<Outgoing> = tried
        .iter()
        .map(|t| {
            let local = t.local.clone();
            Outgoing {
                name: &t.name,
                mtime: mtime_of(&t.local),
                open: Box::new(move || {
                    let stored = locate(&local).ok_or(std::io::ErrorKind::NotFound)?;
                    stored.open_inside(inside)
                }),
            }
        })
        .collect();
    device.send(&mut files, &format!("{inbox}/"))
}

/// The sizes `stat -c '%s %n'` printed, by path.
fn sizes(stat: &str) -> HashMap<&str, u64> {
    stat.lines()
        .filter_map(|l| {
            let (size, path) = l.trim_end_matches('\r').split_once(' ')?;
            Some((path, size.parse().ok()?))
        })
        .collect()
}

/// Waits while the job is paused, keeping the helper's connection alive: it closes one that is
/// quiet for ten minutes. True when the job was stopped.
fn wait_if_paused(helper: &Helper) -> bool {
    let mut last = Instant::now();
    let cancel = Cancel::current();
    while cancel.paused() && !stopped() {
        std::thread::sleep(Duration::from_millis(200));
        if last.elapsed() > Duration::from_secs(60) {
            let _ = helper.sms_role();
            last = Instant::now();
        }
    }
    stopped()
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
        let back = self.hand_back();
        back.into_iter().chain(self.helper.remove()).collect()
    }

    /// Gives the messages app back, if it was asked for and not given back yet.
    fn hand_back(&mut self) -> Option<String> {
        let previous = self.previous.take()?;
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
    let choose = switch_back_to(previous, helper.sms_role().as_ref())?;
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
/// helper (`now`) is not the messages app any more. Also when it already was before this
/// restore: a restore cut short left it so, and it must not stay. A phone that did not answer
/// (`now` None) may still have the helper, so the user is asked all the same.
fn switch_back_to<'a>(previous: &'a Previous, now: Option<&helper::SmsRole>) -> Option<&'a str> {
    if now.is_some_and(|r| !r.default) {
        return None;
    }
    Some(match previous {
        Previous::App(name) => name.as_str(),
        Previous::Helper | Previous::None => "your messages app",
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::phone::AdbDevice;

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
        use std::io::{BufRead, BufReader, Write};
        let server = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = server.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (phone, _) = server.accept().unwrap();
            let mut lines = BufReader::new(phone.try_clone().unwrap());
            let mut phone = phone;
            let mut line = String::new();
            lines.read_line(&mut line).unwrap();
            writeln!(phone, r#"{{"id":1,"ok":true,"proto":1,"proof":"p"}}"#).unwrap();
            line.clear();
            lines.read_line(&mut line).unwrap();
            let id = serde_json::from_str::<serde_json::Value>(&line).unwrap()["id"].clone();
            writeln!(phone, r#"{{"id":{id},"ok":true,"default":true,"name":""}}"#).unwrap();
        });
        Helper::connect(port, "t", "p").unwrap()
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
            switch_back_to(&Previous::Helper, Some(&role(true))),
            Some("your messages app")
        );
        assert_eq!(switch_back_to(&app, Some(&role(true))), Some("Messages"));
        assert_eq!(
            switch_back_to(&Previous::None, None),
            Some("your messages app")
        );
        // Already switched back: nothing to ask.
        assert_eq!(switch_back_to(&Previous::Helper, Some(&role(false))), None);
        assert_eq!(switch_back_to(&app, Some(&role(false))), None);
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

        /// Checklist step 158: a plain and a sealed picture attachment go straight from the
        /// backup to a folder of the test's own and arrive as their own bytes on the phone.
        #[test]
        #[ignore = "needs a phone or emulator: set PB_E2E_SERIAL"]
        fn picture_attachments_are_sent_straight_from_the_backup() {
            use crate::password::{Scope, protect, set_password};
            struct Gone(String);
            impl Drop for Gone {
                fn drop(&mut self) {
                    let device =
                        AdbDevice::new(std::env::var("PB_E2E_SERIAL").expect("PB_E2E_SERIAL"));
                    let _ = device.shell(&format!("rm -rf {}", crate::phone::sh_quote(&self.0)));
                }
            }
            let device = AdbDevice::new(std::env::var("PB_E2E_SERIAL").expect("PB_E2E_SERIAL"));
            let phone_dir = "/sdcard/E2E-pictures";
            device.shell(&format!("rm -rf {phone_dir}")).unwrap();
            let _gone = Gone(phone_dir.to_string());
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let data = root.join("data/mms");
            fs::create_dir_all(&data).unwrap();
            let plain: &[u8] = b"plain picture bytes";
            let sealed: &[u8] = b"sealed picture bytes";
            fs::write(data.join("2_sealed.jpg"), sealed).unwrap();
            set_password(root, "e2e password", Scope::All).unwrap();
            protect(root, &|_| {}).unwrap();
            assert!(data.join("2_sealed.jpg.pbenc").is_file());
            assert!(!data.join("2_sealed.jpg").exists());
            fs::write(data.join("1_plain.jpg"), plain).unwrap();
            let messages = [
                serde_json::json!({"parts": [{"file": "1_plain.jpg"}]}),
                serde_json::json!({"parts": [{"file": "2_sealed.jpg"}]}),
            ];
            let batch: Vec<&Value> = messages.iter().collect();
            let mut attachments = Attachments::new(root, None);
            assert_eq!(
                attachments.by_name.len(),
                2,
                "{:?}",
                attachments.by_name.keys()
            );
            assert!(attachments.by_name.contains_key("1_plain.jpg"));
            assert!(attachments.by_name.contains_key("2_sealed.jpg"));
            let _ = attachments.push(&device, phone_dir, &batch);
            let plain_on_phone = device.exec_out(&format!(
                "cat {}",
                crate::phone::sh_quote(&format!("{phone_dir}/1_plain.jpg"))
            ));
            let sealed_on_phone = device.exec_out(&format!(
                "cat {}",
                crate::phone::sh_quote(&format!("{phone_dir}/2_sealed.jpg"))
            ));
            assert_eq!(plain_on_phone, plain);
            assert_eq!(sealed_on_phone, sealed);
        }
    }
}
