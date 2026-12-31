//! The contacts, calls, events and messages a backup holds, in the shape the helper adds them,
//! and which of them a phone already has. Nothing here talks to a phone.

// Numbers and places in this module come from a phone or a backup, which can hold anything:
// arithmetic that could overflow and indexing that could panic are refused here.
#![cfg_attr(
    not(test),
    warn(
        clippy::arithmetic_side_effects,
        clippy::indexing_slicing,
        clippy::cast_possible_truncation
    )
)]

use crate::backup::{SavedFile, saved_attachments_inside};
use crate::disk::{BackupRel, BackupRoot, Inside};
use crate::export::{EVENT_KEYS, duration_ms, mms_tables, number_key, records};
use crate::library::{AsOf, file_in};
use crate::phone::helper::text_rows;
use crate::store::{plain_path, read_text_inside, stored};
use serde_json::{Map, Value, json};
use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

/// The text keys of each data file, as the backup's `.txt` holds them.
const CONTACT_KEYS: [&str; 4] = ["contact_id", "mimetype", "display_name", "data1"];
const CALL_KEYS: [&str; 5] = ["number", "name", "date", "duration", "type"];
const SMS_KEYS: [&str; 4] = ["address", "date", "type", "body"];

/// The data file of each helper kind.
pub(super) fn data_file(kind: &str) -> &'static str {
    match kind {
        "contacts" => "contacts.txt",
        "calllog" => "call_log.txt",
        "calendar" => "calendar.txt",
        "sms" => "sms.txt",
        _ => "mms.txt",
    }
}

/// Where data file `name` of the backup in `root` is, as of run `version` (None: the latest):
/// its own copy or its sealed copy. None when that version did not have it.
pub(super) fn data_path(root: &Path, version: Option<&AsOf>, name: &str) -> Option<PathBuf> {
    file_in(root, version, &format!("data/{name}"))
}

/// The saved items of one helper kind as of run `version`, in the shape the helper adds them,
/// and whether the helper's full copy (JSON) was there but not used, so only the plain text's
/// fields come back. Empty when the backup does not hold that kind; None when it does but its
/// copy could not be read (a damaged or still locked sealed copy).
pub(super) fn saved_items(
    root: &Path,
    version: Option<&AsOf>,
    kind: &str,
) -> Option<(Vec<Value>, bool)> {
    saved_items_inside(&Inside::new(root), version, kind)
}

/// [`saved_items`], opening the backup's files through `inside`: never through a link.
pub(super) fn saved_items_inside(
    inside: &Inside<'_>,
    version: Option<&AsOf>,
    kind: &str,
) -> Option<(Vec<Value>, bool)> {
    let root = inside.root();
    let read = |name: &str| -> Option<Option<zeroize::Zeroizing<String>>> {
        match data_path(root, version, name) {
            None => Some(None),
            Some(at) => read_text_inside(inside, &at).map(Some),
        }
    };
    let text = read(data_file(kind))?.unwrap_or_default();
    // The helper's JSON holds every field; backups from before it, or from phones that refused
    // it, only have the text. A JSON left by an earlier backup is stale once the text differs:
    // the text of a run that wrote a JSON is that JSON's own rows.
    let mut json_unused = false;
    let mut items = |keys: &[&str]| -> Vec<Value> {
        let json_name = data_file(kind).replace(".txt", ".json");
        let json = read(&json_name);
        if let Some(Some(json)) = &json
            && let Ok(items) = serde_json::from_str::<Vec<Value>>(json)
            && (crate::phone::helper::text_rows_equal(&items, keys, &text)
                || records(&text_rows(&items, keys), keys) == records(&text, keys))
        {
            return items;
        }
        // Unreadable, damaged or stale: the user hears that details may be missing.
        json_unused = json != Some(None);
        records(&text, keys)
            .into_iter()
            .map(|row| {
                let fields = keys.iter().zip(row).filter(|(_, v)| !v.is_empty());
                Value::Object(fields.map(|(k, v)| (k.to_string(), v.into())).collect())
            })
            .collect()
    };
    let items = match kind {
        "contacts" => contacts(&items(&CONTACT_KEYS)),
        "calllog" => items(&CALL_KEYS),
        "calendar" => live_events(items(&EVENT_KEYS)),
        "sms" => items(&SMS_KEYS),
        "mms" => mms_items(&attachments_inside(inside, version), &text),
        _ => Vec::new(),
    };
    Some((items, json_unused))
}

/// True when the saved text of data file `name` has rows. Reads only the start of the file; a
/// sealed copy whose backup is still locked counts, since its password opens it.
pub(super) fn has_rows(root: &Path, name: &str) -> bool {
    let Some(at) = BackupRel::new(name)
        .and_then(|name| stored(&root.at(&BackupRel::fixed("data").child(&name))))
    else {
        return false;
    };
    if crate::store::first_locked([at.as_path()]).is_some() {
        return true;
    }
    let mut start = [0u8; 4];
    crate::store::open(&at)
        .and_then(|mut r| std::io::Read::read_exact(&mut r, &mut start))
        .is_ok_and(|()| &start == b"Row:")
}

/// The attachments saved in data/mms as of run `version`, by part id (see `saved_attachments`).
pub(super) fn attachments(root: &Path, version: Option<&AsOf>) -> HashMap<String, SavedFile> {
    attachments_inside(&Inside::new(root), version)
}

/// [`attachments`], opening the backup's files through `inside`: never through a link.
fn attachments_inside(inside: &Inside<'_>, version: Option<&AsOf>) -> HashMap<String, SavedFile> {
    saved_attachments_inside(inside, version).0
}

/// Leaves out events the phone deleted or cancelled, a cancelled single occurrence of a
/// repeating event included. A moved or changed single occurrence comes back as an event of
/// its own: the backup does not say which time of the series it replaces, and leaving it out
/// would lose the meeting. The series also comes back whole, at its usual times.
pub(super) fn live_events(events: Vec<Value>) -> Vec<Value> {
    let set = |e: &Value, k| !matches!(str_of(e, k), "" | "0" | "NULL");
    events
        .into_iter()
        .filter(|e| !set(e, "deleted") && str_of(e, "eventStatus") != "2")
        .collect()
}

/// The phone's own items in the shape `saved_items` gives, so their keys can match.
pub(super) fn as_saved(kind: &str, on_phone: Vec<Value>) -> Vec<Value> {
    match kind {
        "contacts" => contacts(&on_phone),
        "calendar" => live_events(on_phone),
        _ => on_phone,
    }
}

/// The kinds of contact detail put back. Others belong to apps such as WhatsApp, which add
/// their own again.
const CONTACT_KINDS: [&str; 14] = [
    "name",
    "phone_v2",
    "email_v2",
    "postal-address_v2",
    "organization",
    "im",
    "nickname",
    "note",
    "website",
    "contact_event",
    "relation",
    "sip_address",
    "photo",
    "group_membership",
];

const MIME: &str = "vnd.android.cursor.item/";

/// A contact photo's thumbnail, as the helper lists it: Base64 text of its bytes.
const PHOTO_BYTES: &str = "data15_base64";

/// A contact group's title, which the helper adds to a group row: the group's own id is the old
/// phone's, so the new phone finds or makes the group by its title.
const GROUP_TITLE: &str = "group_title";

/// Past this many bytes a contact no longer fits one request to the helper, so it comes back
/// without its photo rather than not at all.
const CONTACT_ROOM: usize = 50_000;

/// The fields of a photo or group row that come back; the others hold the old phone's ids.
/// None for any other detail, which keeps all its own.
fn kept_fields(kind: &str) -> Option<&'static [&'static str]> {
    match kind {
        "photo" => Some(&["mimetype", PHOTO_BYTES, "is_primary", "is_super_primary"]),
        "group_membership" => Some(&["mimetype", GROUP_TITLE]),
        _ => None,
    }
}

/// Contact data rows, one per detail, as one item per contact: {"name", "rows": [{"mimetype",
/// "data1"…}]}. Linked copies of a contact become one, each detail once.
pub(super) fn contacts(data_rows: &[Value]) -> Vec<Value> {
    type Details = Vec<Map<String, Value>>;
    let mut order = Vec::new();
    let mut by_id: HashMap<&str, (String, Details)> = HashMap::new();
    for row in data_rows {
        let id = row["contact_id"].as_str().unwrap_or("");
        let entry = by_id.entry(id).or_insert_with(|| {
            order.push(id);
            (str_of(row, "display_name").to_string(), Vec::new())
        });
        let Some(kind) = str_of(row, "mimetype")
            .strip_prefix(MIME)
            .filter(|k| CONTACT_KINDS.contains(k))
        else {
            continue;
        };
        // A photo or group the backup holds nothing of (one from before they were saved) has
        // nothing to put back.
        let needs = match kind {
            "photo" => PHOTO_BYTES,
            "group_membership" => GROUP_TITLE,
            _ => "mimetype",
        };
        if str_of(row, needs).trim().is_empty() {
            continue;
        }
        let detail: Map<String, Value> = row
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(k, v)| {
                v.is_string() && (k.as_str() == "mimetype" || k.starts_with("data"))
                    || k.starts_with("is_") && v.as_str() != Some("0")
                    || k.as_str() == GROUP_TITLE && v.is_string()
            })
            .filter(|(k, _)| kept_fields(kind).is_none_or(|kept| kept.contains(&k.as_str())))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        // Linked copies of a contact may each have a photo; a contact shows one.
        let second_photo = kind == "photo"
            && entry
                .1
                .iter()
                .any(|d| d["mimetype"] == format!("{MIME}photo"));
        if !second_photo && !entry.1.contains(&detail) {
            entry.1.push(detail);
        }
    }
    order
        .into_iter()
        .filter_map(|id| {
            let (name, mut details) = by_id.remove(id)?;
            let named = details
                .iter()
                .any(|d| d["mimetype"] == format!("{MIME}name"));
            if !named && !name.is_empty() && !names_a_detail(&name, &details) {
                details.insert(
                    0,
                    Map::from_iter([
                        ("mimetype".into(), format!("{MIME}name").into()),
                        ("data1".into(), name.clone().into()),
                    ]),
                );
            }
            let mut item = json!({"name": name, "rows": details});
            if serde_json::to_string(&item).map_or(0, |t| t.len()) > CONTACT_ROOM
                && let Some(rows) = item.get_mut("rows").and_then(Value::as_array_mut)
            {
                rows.retain(|d| d["mimetype"] != format!("{MIME}photo"));
            }
            (!details_empty(&item)).then_some(item)
        })
        .collect()
}

fn details_empty(item: &Value) -> bool {
    item["rows"].as_array().is_none_or(Vec::is_empty)
}

/// Picture messages from mms.txt: {"date", "msg_box", "sub", "addresses": [{"address",
/// "type"}], "parts": [{"ct", "cl", "text", "file"}]}. "file" names the attachment in data/mms
/// by its own (unsealed) name; a part whose file was not saved, or was saved for another message,
/// is left out and named in "unsaved" ({"ct", "cl"}), so the message still matches itself on
/// the phone. A message whose pictures, videos or other files were all left unsaved gets
/// "lost": it cannot come back. `saved` are the attachments by part id (see `attachments`).
pub(super) fn mms_items(saved: &HashMap<String, SavedFile>, text: &str) -> Vec<Value> {
    let Some((list, parts, addresses)) = mms_tables(text) else {
        return Vec::new();
    };
    // Each message's parts and people at once, not a scan of every row per message.
    let mut parts_of: HashMap<&str, Vec<&[String; 5]>> = HashMap::new();
    for p in &parts {
        parts_of.entry(p[1].as_str()).or_default().push(p);
    }
    let mut people_of: HashMap<&str, Vec<&[String; 3]>> = HashMap::new();
    for a in &addresses {
        people_of.entry(a[0].as_str()).or_default().push(a);
    }
    list.iter()
        .map(|m| {
            let addresses: Vec<Value> = people_of
                .get(m[0].as_str())
                .into_iter()
                .flatten()
                .filter(|a| !a[1].is_empty())
                .map(|a| json!({"address": a[1], "type": a[2].trim()}))
                .collect();
            let (mut media, mut kept_media) = (0usize, 0usize);
            let mut unsaved = Vec::new();
            let parts: Vec<Value> = parts_of
                .get(m[0].as_str())
                .into_iter()
                .flatten()
                .filter(|p| !p[2].is_empty())
                .filter_map(|p| {
                    let mut part = json!({"ct": p[2], "cl": p[3], "text": p[4]});
                    if !["text/plain", "application/smil"].contains(&p[2].as_str()) {
                        media = media.saturating_add(1);
                        let name = saved
                            .get(&p[0])
                            .filter(|a| a.fits(&p[0], &p[1], &m[1], &p[3]))
                            .and_then(|a| Some(plain_path(&a.at).file_name()?.to_owned()));
                        let Some(name) = name else {
                            unsaved.push(json!({"ct": p[2], "cl": p[3]}));
                            return None;
                        };
                        put(&mut part, "file", name.to_string_lossy().into_owned().into());
                        kept_media = kept_media.saturating_add(1);
                    }
                    Some(part)
                })
                .collect();
            let mut item = json!({"date": m[1], "msg_box": m[2], "sub": m[3], "addresses": addresses, "parts": parts});
            if media > 0 && kept_media == 0 {
                put(&mut item, "lost", true.into());
            }
            if !unsaved.is_empty() {
                put(&mut item, "unsaved", unsaved.into());
            }
            item
        })
        .collect()
}

/// A phone shows a contact with no name by its number or email; that is not a name to save.
fn names_a_detail<'a>(
    name: &str,
    details: impl IntoIterator<Item = &'a Map<String, Value>>,
) -> bool {
    details.into_iter().any(|d| {
        let value = d.get("data1").and_then(Value::as_str).unwrap_or("");
        match d.get("mimetype").and_then(Value::as_str) {
            Some(m) if m == format!("{MIME}phone_v2") => number_key(value) == number_key(name),
            Some(m) if m == format!("{MIME}email_v2") => value.eq_ignore_ascii_case(name),
            _ => false,
        }
    })
}

fn str_of<'a>(item: &'a Value, key: &str) -> &'a str {
    item[key].as_str().unwrap_or("").trim()
}

/// `str_of`, with the text backups' "NULL" read as empty, as the helper gives it.
fn text_of<'a>(item: &'a Value, key: &str) -> &'a str {
    match str_of(item, key) {
        "NULL" => "",
        t => t,
    }
}

/// How long an event lasts, as the helper puts it back: from its end, or else its length; in
/// whole days for an all-day event, in seconds for any other. None when the item gives neither,
/// as older text backups of repeating events do.
fn event_length(item: &Value) -> Option<String> {
    let start: i64 = str_of(item, "dtstart").parse().ok()?;
    let ms = str_of(item, "dtend")
        .parse::<i64>()
        .ok()
        .and_then(|end| end.checked_sub(start).filter(|ms| *ms >= 0))
        .or_else(|| duration_ms(str_of(item, "duration")))?;
    Some(if str_of(item, "allDay") == "1" {
        format!("{}d", (ms / 86_400_000).max(1))
    } else {
        format!("{}s", ms / 1000)
    })
}

/// An event's key without its length: the title, start, repeat, all-day, place and notes, each
/// with its length so a `|` in a field cannot look like the next field's start.
fn event_key(item: &Value) -> String {
    let fields = [
        "title",
        "dtstart",
        "rrule",
        "allDay",
        "eventLocation",
        "description",
    ];
    fields
        .iter()
        .map(|k| {
            let v = text_of(item, k);
            format!("{}:{v}", v.len())
        })
        .collect::<Vec<_>>()
        .join("|")
}

/// A message box or type that a messages app could send again (outbox 4, queued 6) as failed
/// (5): a restored message must never go out a second time.
pub(super) fn unsendable<'a>(kind: &str, item: &'a Value) -> Cow<'a, Value> {
    let key = if kind == "mms" { "msg_box" } else { "type" };
    let change = kind == "sms" && matches!(str_of(item, key), "4" | "6")
        || kind == "mms" && str_of(item, key) == "4";
    if !change {
        return Cow::Borrowed(item);
    }
    let mut item = item.clone();
    put(&mut item, key, "5".into());
    Cow::Owned(item)
}

/// Sets `key` in an item; an item that is not a list of fields stays as it is.
fn put(item: &mut Value, key: &str, value: Value) {
    if let Some(fields) = item.as_object_mut() {
        fields.insert(key.to_string(), value);
    }
}

/// What tells contacts apart: the name, and the numbers, emails and other details, each
/// normalised and sorted.
#[derive(Debug, PartialEq, Eq, Hash, Clone)]
pub(super) struct Contact {
    name: String,
    numbers: BTreeSet<String>,
    emails: BTreeSet<String>,
    others: BTreeSet<String>,
}

impl Contact {
    fn of(item: &Value) -> Self {
        let details: Vec<&Map<String, Value>> = item["rows"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_object)
            .collect();
        let name = match str_of(item, "name") {
            n if names_a_detail(n, details.iter().copied()) => String::new(),
            n => n.to_lowercase(),
        };
        let mut c = Contact {
            name: name.split_whitespace().collect::<Vec<_>>().join(" "),
            numbers: BTreeSet::new(),
            emails: BTreeSet::new(),
            others: BTreeSet::new(),
        };
        for d in details {
            let kind = d
                .get("mimetype")
                .and_then(Value::as_str)
                .and_then(|m| m.strip_prefix(MIME))
                .unwrap_or("");
            let value = d.get("data1").and_then(Value::as_str).unwrap_or("").trim();
            if value.is_empty() {
                continue;
            }
            let words = value
                .to_lowercase()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            match kind {
                // A photo or a group does not tell one person from another, and a group row's
                // id differs from phone to phone.
                "name" | "photo" | "group_membership" => {}
                "phone_v2" => {
                    c.numbers.insert(number_key(value));
                }
                "email_v2" => {
                    c.emails.insert(words);
                }
                other => {
                    c.others.insert(format!("{other}:{words}"));
                }
            }
        }
        c
    }

    /// True when `self`, on the phone, already holds everything `saved` would add: the same
    /// name and every number and email, or, for a contact with neither, every other detail.
    /// A contact the user gave a new number since the backup is still the same contact.
    fn covers(&self, saved: &Contact) -> bool {
        self.name == saved.name
            && self.numbers.is_superset(&saved.numbers)
            && self.emails.is_superset(&saved.emails)
            && (!saved.numbers.is_empty()
                || !saved.emails.is_empty()
                || self.others.is_superset(&saved.others))
    }
}

/// What makes an item the same as one already on the phone. The phone's own items give the same
/// key, so restoring twice adds nothing twice.
pub(super) fn record_key(kind: &str, item: &Value) -> String {
    let s = |k| str_of(item, k);
    match kind {
        "contacts" => {
            let c = Contact::of(item);
            let join = |set: &BTreeSet<String>| {
                set.iter().map(String::as_str).collect::<Vec<_>>().join(",")
            };
            format!(
                "{}|{}|{}|{}",
                c.name,
                join(&c.numbers),
                join(&c.emails),
                join(&c.others)
            )
        }
        "calllog" => format!(
            "{}|{}|{}",
            number_key(s("number")),
            s("date"),
            s("duration")
        ),
        "calendar" => format!(
            "{}|{}",
            event_key(item),
            event_length(item).unwrap_or_default()
        ),
        // A restored outbox or queued text is filed as failed; it is still the same text.
        "sms" => {
            let type_ = match s("type") {
                "4" | "6" => "5",
                t => t,
            };
            format!(
                "{}|{}|{type_}|{}",
                number_key(s("address")),
                s("date"),
                s("body")
            )
        }
        // Attachments go by their type and name, not their bytes.
        "mms" => format!("{}|{}", message_key(item), media_key(item, true)),
        _ => String::new(),
    }
}

/// Same-name groups at least this large are indexed by each number, email and other detail.
const INDEX_FROM: usize = 16;

/// The phone contacts of one name, indexed by each detail once the group is large.
#[derive(Default)]
pub(super) struct Group {
    contacts: Vec<Contact>,
    index: Option<Box<Index>>,
}

#[derive(Default)]
struct Index {
    numbers: HashMap<String, Vec<usize>>,
    emails: HashMap<String, Vec<usize>>,
    others: HashMap<String, Vec<usize>>,
}

impl Group {
    fn candidates<'a>(
        &'a self,
        c: &Contact,
        with_details: bool,
    ) -> impl Iterator<Item = &'a Contact> + 'a {
        let positions = self.index.as_ref().and_then(|index| {
            let empty: &'a [usize] = &[];
            let with_others = with_details || (c.numbers.is_empty() && c.emails.is_empty());
            c.numbers
                .iter()
                .map(|n| index.numbers.get(n))
                .chain(c.emails.iter().map(|e| index.emails.get(e)))
                .chain(
                    c.others
                        .iter()
                        .filter(|_| with_others)
                        .map(|o| index.others.get(o)),
                )
                .map(|list| list.map_or(empty, Vec::as_slice))
                .min_by_key(|list| list.len())
        });
        let full = positions.is_none().then_some(self.contacts.as_slice());
        let indexed = positions
            .into_iter()
            .flatten()
            .filter_map(move |&i| self.contacts.get(i));
        full.into_iter().flatten().chain(indexed)
    }
}

/// The phone's contacts, normalized and grouped by name, for matching saved contacts against.
pub(super) fn contacts_by_name(on_phone: &[Value]) -> HashMap<String, Group> {
    let mut by_name: HashMap<String, Group> = HashMap::new();
    for c in on_phone.iter().map(Contact::of) {
        by_name.entry(c.name.clone()).or_default().contacts.push(c);
    }
    for group in by_name
        .values_mut()
        .filter(|g| g.contacts.len() >= INDEX_FROM)
    {
        let mut index = Index::default();
        for (i, c) in group.contacts.iter().enumerate() {
            for n in &c.numbers {
                index.numbers.entry(n.clone()).or_default().push(i);
            }
            for e in &c.emails {
                index.emails.entry(e.clone()).or_default().push(i);
            }
            for o in &c.others {
                index.others.entry(o.clone()).or_default().push(i);
            }
        }
        group.index = Some(Box::new(index));
    }
    by_name
}

/// How many saved contacts the phone already has, but with fewer details: a phone contact
/// covers each (see `missing`), yet none that does holds all its other details, such as an
/// address, a company, a note or a birthday. Restore leaves those contacts as they are.
#[cfg(any(test, feature = "fuzzing"))]
pub(super) fn more_details(saved: &[Value], on_phone: &[Value]) -> usize {
    more_details_in(saved, &contacts_by_name(on_phone))
}

/// `more_details`, matching against the phone contacts already normalized in `by_name`.
pub(super) fn more_details_in(saved: &[Value], by_name: &HashMap<String, Group>) -> usize {
    let mut seen = HashSet::new();
    saved
        .iter()
        .map(Contact::of)
        .filter(|c| seen.insert(c.clone()))
        .filter(|c| {
            if c.others.is_empty() {
                return false;
            }
            let Some(group) = by_name.get(&c.name) else {
                return false;
            };
            let full = group
                .candidates(c, true)
                .any(|p| p.covers(c) && p.others.is_superset(&c.others));
            !full && group.candidates(c, false).any(|p| p.covers(c))
        })
        .count()
}

/// `missing` for contacts, matching against the phone contacts already normalized in `by_name`.
pub(super) fn missing_contacts<'a>(
    saved: &'a [Value],
    by_name: &HashMap<String, Group>,
) -> (usize, Vec<&'a Value>) {
    let mut seen = HashSet::new();
    let mut new = Vec::new();
    for item in saved {
        let c = Contact::of(item);
        let present = by_name
            .get(&c.name)
            .is_some_and(|group| group.candidates(&c, false).any(|p| p.covers(&c)));
        if seen.insert(record_key("contacts", item)) && !present {
            new.push(item);
        }
    }
    (seen.len(), new)
}

/// The keys a phone item can be matched by: its own, and for an event also the key without its
/// length, which a saved event that lacks its length goes by.
fn phone_keys(kind: &str, item: &Value) -> Vec<String> {
    let mut keys = vec![record_key(kind, item)];
    if kind == "calendar" {
        keys.push(event_key(item));
    }
    keys
}

/// A picture message's date, box, people and text.
fn message_key(item: &Value) -> String {
    let s = |k| str_of(item, k);
    let list = |k: &str| item[k].as_array().map_or(&[][..], Vec::as_slice);
    let mut people: Vec<String> = list("addresses")
        .iter()
        .map(|a| str_of(a, "address"))
        .filter(|a| !a.is_empty() && *a != "insert-address-token")
        .map(number_key)
        .collect();
    people.sort();
    people.dedup();
    let text: Vec<&str> = list("parts")
        .iter()
        .filter(|p| p["ct"] == "text/plain")
        .map(|p| match str_of(p, "text") {
            "NULL" => "",
            t => t,
        })
        .collect();
    // A restored outbox message is filed as failed; it is still the same message.
    let box_ = match s("msg_box") {
        "4" => "5",
        b => b,
    };
    format!(
        "{}|{box_}|{}|{}",
        s("date"),
        people.join(","),
        text.join("\n")
    )
}

/// A picture message's pictures, videos and other files, each by its type and name, sorted;
/// `with_unsaved` also counts those the backup could not save.
fn media_key(item: &Value, with_unsaved: bool) -> String {
    let list = |k: &str| item[k].as_array().map_or(&[][..], Vec::as_slice);
    let unsaved = if with_unsaved { list("unsaved") } else { &[] };
    let mut media: Vec<String> = list("parts")
        .iter()
        .chain(unsaved)
        .filter(|p| !matches!(text_of(p, "ct"), "" | "text/plain" | "application/smil"))
        .map(|p| format!("{}:{}", text_of(p, "ct"), text_of(p, "cl")))
        .collect();
    media.sort();
    media.join(",")
}

/// The keys a saved item is matched by, the first that a phone item still free has wins, and
/// whether they are looser ones, tried after every exact key: of an event saved without its
/// length, or of a picture message whose files were not all saved (its own media or a copy
/// restored without them).
fn saved_keys(kind: &str, item: &Value) -> (Vec<String>, bool) {
    if kind == "calendar" && event_length(item).is_none() {
        return (vec![event_key(item)], true);
    }
    let own = record_key(kind, item);
    if kind == "mms" && item.get("unsaved").is_some() {
        let restored = format!("{}|{}", message_key(item), media_key(item, false));
        return (vec![own, restored], true);
    }
    (vec![own], false)
}

/// How many items `saved` holds, and those the phone does not have yet. Contacts go by what
/// the phone's contacts already hold, each saved contact once. Every other item needs a phone
/// item of its own: two alike in the backup and one on the phone add one, so items that are
/// truly alike all come back and a second restore adds nothing.
pub(super) fn missing<'a>(
    kind: &str,
    saved: &'a [Value],
    on_phone: &[Value],
) -> (usize, Vec<&'a Value>) {
    if kind == "contacts" {
        return missing_contacts(saved, &contacts_by_name(on_phone));
    }
    let mut free: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, item) in on_phone.iter().enumerate().rev() {
        for key in phone_keys(kind, item) {
            free.entry(key).or_default().push(i);
        }
    }
    let mut taken = vec![false; on_phone.len()];
    let keys: Vec<(Vec<String>, bool)> = saved.iter().map(|i| saved_keys(kind, i)).collect();
    let mut found = vec![false; saved.len()];
    // Exact keys first, so a looser one never takes the phone item an exact one needs.
    {
        let mut take = |key: &str| {
            let list = free.get_mut(key)?;
            while let Some(i) = list.pop() {
                if taken
                    .get_mut(i)
                    .is_some_and(|t| !std::mem::replace(t, true))
                {
                    return Some(i);
                }
            }
            None
        };
        for ((keys, is_loose), found) in keys.iter().zip(found.iter_mut()) {
            if !*is_loose {
                *found = keys.iter().any(|key| take(key).is_some());
            }
        }
    }
    // Phones still free, grouped by the keys they match: phones that match the same keys are
    // interchangeable, so a class holds a capacity rather than one by one candidates.
    let mut class_of: HashMap<Vec<String>, usize> = HashMap::new();
    let mut capacity: Vec<usize> = Vec::new();
    let mut key_classes: HashMap<String, Vec<usize>> = HashMap::new();
    for (phone, item) in on_phone.iter().enumerate() {
        if taken.get(phone).is_some_and(|t| *t) {
            continue;
        }
        let mut sig = phone_keys(kind, item);
        sig.sort_unstable();
        sig.dedup();
        let class = match class_of.get(&sig) {
            Some(&class) => class,
            None => {
                let class = capacity.len();
                for key in &sig {
                    key_classes.entry(key.clone()).or_default().push(class);
                }
                class_of.insert(sig, class);
                capacity.push(0);
                class
            }
        };
        if let Some(n) = capacity.get_mut(class) {
            *n = n.saturating_add(1);
        }
    }
    let loose_saved: Vec<usize> = keys
        .iter()
        .enumerate()
        .filter(|(_, (_, is_loose))| *is_loose)
        .map(|(i, _)| i)
        .collect();
    let candidates: Vec<Vec<usize>> = loose_saved
        .iter()
        .map(|&i| {
            let mut classes: Vec<usize> = keys
                .get(i)
                .map_or(&[][..], |(saved, _)| saved.as_slice())
                .iter()
                .filter_map(|key| key_classes.get(key))
                .flatten()
                .copied()
                .collect();
            classes.sort_unstable();
            classes.dedup();
            classes
        })
        .collect();
    // Which loose items each class currently holds, and where each item came from on a path.
    let mut occupants: Vec<Vec<usize>> = vec![Vec::new(); capacity.len()];
    let mut left_seen = vec![0u32; loose_saved.len()];
    let mut right_seen = vec![0u32; capacity.len()];
    let mut from_left = vec![0usize; capacity.len()];
    let mut from_class = vec![0usize; loose_saved.len()];
    let mut generation = 0u32;
    for local in 0..loose_saved.len() {
        let Some(classes) = candidates.get(local) else {
            continue;
        };
        // A free phone item for this one is taken at once.
        if let Some(&class) = classes.iter().find(|&&class| {
            occupants
                .get(class)
                .zip(capacity.get(class))
                .is_some_and(|(held, cap)| held.len() < *cap)
        }) {
            if let Some(held) = occupants.get_mut(class) {
                held.push(local);
            }
            if let Some(found) = loose_saved.get(local).and_then(|&i| found.get_mut(i)) {
                *found = true;
            }
            continue;
        }
        // None is free: look for an augmenting path to one, without recursion.
        generation = generation.wrapping_add(1);
        let mut queue: Vec<usize> = vec![local];
        if let Some(seen) = left_seen.get_mut(local) {
            *seen = generation;
        }
        let mut end: Option<usize> = None;
        let mut next = 0usize;
        while next < queue.len() && end.is_none() {
            let Some(&left) = queue.get(next) else {
                break;
            };
            next = next.saturating_add(1);
            let Some(classes) = candidates.get(left) else {
                continue;
            };
            for &class in classes {
                if right_seen.get(class).copied() == Some(generation) {
                    continue;
                }
                if let Some(seen) = right_seen.get_mut(class) {
                    *seen = generation;
                }
                if let Some(entry) = from_left.get_mut(class) {
                    *entry = left;
                }
                let full = occupants
                    .get(class)
                    .zip(capacity.get(class))
                    .is_some_and(|(held, cap)| held.len() >= *cap);
                if !full {
                    end = Some(class);
                    break;
                }
                let Some(held) = occupants.get(class) else {
                    continue;
                };
                for &other in held {
                    if left_seen.get(other).copied() != Some(generation) {
                        if let Some(seen) = left_seen.get_mut(other) {
                            *seen = generation;
                        }
                        if let Some(entry) = from_class.get_mut(other) {
                            *entry = class;
                        }
                        queue.push(other);
                    }
                }
            }
        }
        let Some(mut class) = end else {
            continue;
        };
        // Move each item on the path to the class that was free before it, freeing its own.
        while let Some(&item) = from_left.get(class) {
            if let Some(held) = occupants.get_mut(class) {
                held.push(item);
            }
            if item == local {
                break;
            }
            let old = from_class.get(item).copied().unwrap_or(class);
            if let Some(held) = occupants.get_mut(old)
                && let Some(at) = held.iter().position(|&x| x == item)
            {
                held.swap_remove(at);
            }
            class = old;
        }
        if let Some(found) = loose_saved.get(local).and_then(|&i| found.get_mut(i)) {
            *found = true;
        }
    }
    let new = saved.iter().zip(found).filter(|(_, f)| !f).map(|(i, _)| i);
    (saved.len(), new.collect())
}

/// For the fuzz targets in fuzz/: reads any text as the helper's list of the phone's items, and
/// as a backup's picture messages, then matches every item as a restore does.
#[cfg(feature = "fuzzing")]
pub fn fuzz_items(text: &str) {
    let _ = mms_items(&HashMap::new(), text);
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(text) else {
        return;
    };
    for kind in ["contacts", "calendar", "sms", "mms", "calls"] {
        let saved = as_saved(kind, items.clone());
        for item in &saved {
            let _ = record_key(kind, item);
            let _ = unsendable(kind, item);
        }
        let _ = more_details(&saved, &items);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const PHONE: &str = "vnd.android.cursor.item/phone_v2";
    const EMAIL: &str = "vnd.android.cursor.item/email_v2";
    const NAME: &str = "vnd.android.cursor.item/name";
    const POSTAL: &str = "vnd.android.cursor.item/postal-address_v2";
    const NOTE: &str = "vnd.android.cursor.item/note";

    /// A backup folder holding `files` in its data folder.
    fn backup(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("data/mms")).unwrap();
        for (name, text) in files {
            fs::write(dir.path().join("data").join(name), text).unwrap();
        }
        dir
    }

    fn list(v: Value) -> Vec<Value> {
        v.as_array().unwrap().clone()
    }

    #[test]
    fn linked_contacts_become_one_with_each_detail_once() {
        let rows = json!([
            {"contact_id":"7","raw_contact_id":"1","mimetype":NAME,"display_name":"Ann Lee","data1":"Ann Lee","data2":"Ann","data3":"Lee"},
            {"contact_id":"7","raw_contact_id":"1","mimetype":PHONE,"display_name":"Ann Lee","data1":"+91 98765 43210","data2":"2","is_primary":"1"},
            {"contact_id":"7","raw_contact_id":"2","mimetype":PHONE,"display_name":"Ann Lee","data1":"+91 98765 43210","data2":"2","is_primary":"1"},
            {"contact_id":"7","raw_contact_id":"2","mimetype":"vnd.android.cursor.item/vnd.com.whatsapp.profile","data1":"x"},
            {"contact_id":"8","mimetype":EMAIL,"display_name":"bo@x.org","data1":"Bo@X.org"},
            {"contact_id":"9","mimetype":"vnd.android.cursor.item/group_membership","data1":"3"},
        ]);
        let people = contacts(&list(rows));
        assert_eq!(people.len(), 2, "{people:?}");
        let ann = people[0]["rows"].as_array().unwrap();
        assert_eq!(ann.len(), 2, "{ann:?}");
        assert_eq!(ann[0]["data2"], "Ann");
        assert!(ann[1].get("raw_contact_id").is_none());
        // The phone showed Bo by email; that is not a name to put back.
        assert_eq!(people[1]["rows"].as_array().unwrap().len(), 1);
        assert_eq!(people[1]["rows"][0]["mimetype"], EMAIL);
    }

    #[test]
    fn a_contact_keeps_one_photo_and_its_groups_by_title() {
        const PHOTO: &str = "vnd.android.cursor.item/photo";
        const GROUP: &str = "vnd.android.cursor.item/group_membership";
        let rows = json!([
            {"contact_id":"7","raw_contact_id":"1","mimetype":NAME,"display_name":"Ann Lee","data1":"Ann Lee"},
            {"contact_id":"7","raw_contact_id":"1","mimetype":PHOTO,"data14":"31","data15_base64":"/9j/4A==","is_super_primary":"1"},
            {"contact_id":"7","raw_contact_id":"2","mimetype":PHOTO,"data14":"32","data15_base64":"iVBORw=="},
            {"contact_id":"7","raw_contact_id":"1","mimetype":GROUP,"data1":"3","group_title":"Book club"},
            {"contact_id":"7","raw_contact_id":"2","mimetype":GROUP,"data1":"11","group_title":"Book club"},
            {"contact_id":"7","raw_contact_id":"2","mimetype":GROUP,"data1":"12"},
            {"contact_id":"7","raw_contact_id":"2","mimetype":PHOTO,"data14":"33"},
        ]);
        let ann = &contacts(&list(rows))[0]["rows"];
        assert_eq!(
            ann,
            &json!([
                {"mimetype":NAME,"data1":"Ann Lee"},
                {"mimetype":PHOTO,"data15_base64":"/9j/4A==","is_super_primary":"1"},
                {"mimetype":GROUP,"group_title":"Book club"},
            ])
        );
    }

    #[test]
    fn a_photo_or_group_does_not_make_a_contact_new() {
        let saved = contacts(&list(json!([
            {"contact_id":"1","mimetype":PHONE,"display_name":"Ann Lee","data1":"+91 98765 43210"},
            {"contact_id":"1","mimetype":"vnd.android.cursor.item/photo","data15_base64":"/9j/4A=="},
            {"contact_id":"1","mimetype":"vnd.android.cursor.item/group_membership","group_title":"Family"},
        ])));
        let phone = as_saved(
            "contacts",
            list(json!([
                {"contact_id":"40","mimetype":PHONE,"display_name":"Ann Lee","data1":"+91 98765 43210"},
            ])),
        );
        assert!(missing("contacts", &saved, &phone).1.is_empty());
        assert_eq!(more_details(&saved, &phone), 0);
    }

    #[test]
    fn a_contact_too_big_for_one_request_comes_back_without_its_photo() {
        let photo = "A".repeat(CONTACT_ROOM);
        let ann = contacts(&list(json!([
            {"contact_id":"1","mimetype":PHONE,"display_name":"Ann","data1":"1"},
            {"contact_id":"1","mimetype":"vnd.android.cursor.item/photo","data15_base64":photo},
        ])));
        let rows = ann[0]["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 2, "the name and the number: {rows:?}");
        assert!(rows.iter().all(|r| r.get(PHOTO_BYTES).is_none()));
    }

    #[test]
    fn a_contact_the_phone_formats_its_own_way_is_already_there() {
        let saved = contacts(&list(json!([
            {"contact_id":"1","mimetype":PHONE,"display_name":"Ann  Lee","data1":"098765 43210"},
            {"contact_id":"1","mimetype":EMAIL,"display_name":"Ann  Lee","data1":"A@B.c"},
            {"contact_id":"2","mimetype":PHONE,"display_name":"Bo","data1":"1"},
        ])));
        // The phone formats the number its own way and has its own ids. It lists data rows, as
        // the helper sends them.
        let phone = as_saved(
            "contacts",
            list(json!([
                {"contact_id":"40","mimetype":NAME,"display_name":"Ann Lee","data1":"Ann Lee"},
                {"contact_id":"40","mimetype":EMAIL,"display_name":"Ann Lee","data1":"a@b.c"},
                {"contact_id":"40","mimetype":PHONE,"display_name":"Ann Lee","data1":"+91 98765-43210"},
            ])),
        );
        let (_, new) = missing("contacts", &saved, &phone);
        assert_eq!(new.len(), 1);
        assert_eq!(new[0]["name"], "Bo");
    }

    #[test]
    fn a_contact_with_no_name_comes_back_once() {
        let no_name = contacts(&list(json!([
            {"contact_id":"3","mimetype":PHONE,"display_name":"+1 555 0100","data1":"+1 555 0100"},
        ])));
        assert_eq!(
            no_name[0]["rows"].as_array().unwrap().len(),
            1,
            "no name row"
        );
        let phone = as_saved(
            "contacts",
            list(json!([
                {"contact_id":"41","mimetype":PHONE,"display_name":"+1 555-0100","data1":"+1 555-0100"},
            ])),
        );
        assert!(missing("contacts", &no_name, &phone).1.is_empty());
    }

    #[test]
    fn contacts_with_the_same_name_and_no_number_stay_apart() {
        let saved = contacts(&list(json!([
            {"contact_id":"1","mimetype":POSTAL,"display_name":"Ann","data1":"1 High St"},
            {"contact_id":"2","mimetype":POSTAL,"display_name":"Ann","data1":"9 Low Rd"},
        ])));
        let phone = as_saved(
            "contacts",
            list(
                json!([{"contact_id":"5","mimetype":POSTAL,"display_name":"Ann","data1":"1 high st"}]),
            ),
        );
        let (count, new) = missing("contacts", &saved, &phone);
        assert_eq!(count, 2);
        assert_eq!(new, [&saved[1]]);
    }

    #[test]
    fn a_contact_with_only_a_note_does_not_hide_nameless_contacts() {
        let saved = contacts(&list(json!([
            {"contact_id":"1","mimetype":PHONE,"data1":"555"},
        ])));
        let phone = as_saved(
            "contacts",
            list(json!([{"contact_id":"5","mimetype":NOTE,"data1":"gate code"}])),
        );
        assert_eq!(missing("contacts", &saved, &phone).1.len(), 1);
    }

    #[test]
    fn a_covered_contact_with_more_details_is_counted() {
        let saved = contacts(&list(json!([
            {"contact_id":"1","mimetype":PHONE,"display_name":"Ann","data1":"555"},
            {"contact_id":"1","mimetype":POSTAL,"display_name":"Ann","data1":"1 High St"},
            {"contact_id":"2","mimetype":PHONE,"display_name":"Bo","data1":"777"},
        ])));
        let phone = as_saved(
            "contacts",
            list(json!([
                {"contact_id":"5","mimetype":PHONE,"display_name":"Ann","data1":"555"},
                {"contact_id":"6","mimetype":PHONE,"display_name":"Bo","data1":"777"},
            ])),
        );

        let fewer = more_details(&saved, &phone);

        assert_eq!(fewer, 1);
    }

    #[test]
    fn a_contact_given_a_new_number_since_is_still_there() {
        let saved = contacts(&list(json!([
            {"contact_id":"1","mimetype":PHONE,"display_name":"Ann","data1":"555 1"},
        ])));
        let phone = as_saved(
            "contacts",
            list(json!([
                {"contact_id":"5","mimetype":PHONE,"display_name":"Ann","data1":"5551"},
                {"contact_id":"5","mimetype":PHONE,"display_name":"Ann","data1":"5552"},
            ])),
        );
        assert!(missing("contacts", &saved, &phone).1.is_empty());
    }

    #[test]
    fn a_message_already_on_the_phone_is_not_added_again() {
        let sms = json!([
            {"address":"+91 1234567890","date":"5","body":"hi"},
            {"address":"1234567890","date":"6","body":"hi"},
        ]);
        let on_phone = json!([{"address":"01234567890","date":"5","body":"hi","read":"1"}]);

        let (saved, new) = missing("sms", sms.as_array().unwrap(), on_phone.as_array().unwrap());

        assert_eq!((saved, new), (2, vec![&sms[1]]));
    }

    #[test]
    fn a_sent_and_a_received_text_alike_both_come_back() {
        let text = |t: &str| json!({"address":"555","date":"5","type":t,"body":"hi"});
        let sms = [text("1"), text("2")];
        let on_phone = [text("1")];

        let (_, new) = missing("sms", &sms, &on_phone);

        assert_eq!(new, [&sms[1]]);
    }

    #[test]
    fn a_restored_outbox_text_matches_its_failed_copy() {
        let saved = [json!({"address":"555","date":"5","type":"4","body":"hi"})];
        let on_phone = [unsendable("sms", &saved[0]).into_owned()];

        let (_, new) = missing("sms", &saved, &on_phone);

        assert!(new.is_empty());
    }

    #[test]
    fn unsendable_borrows_an_item_it_does_not_change() {
        let sent = json!({"type": "1", "body": "hi"});
        assert!(matches!(unsendable("sms", &sent), Cow::Borrowed(_)));

        let outbox = json!({"type": "4", "body": "hi"});
        let changed = unsendable("sms", &outbox);
        assert!(matches!(changed, Cow::Owned(_)));
        assert_eq!(changed["type"], "5");
    }

    #[test]
    fn calls_differ_by_their_length() {
        let calls = json!([{"number":"1","date":"9","duration":"3"},{"number":"1","date":"9","duration":"4"}]);
        let on_phone = json!([{"number":"1","date":"9","duration":"3","type":"1"}]);
        let (_, new) = missing(
            "calllog",
            calls.as_array().unwrap(),
            on_phone.as_array().unwrap(),
        );
        assert_eq!(new, [&calls[1]]);
    }

    #[test]
    fn events_alike_but_for_place_both_come_back() {
        let event = |place: &str| json!({"title":"Lunch","dtstart":"100000","dtend":"3700000","eventLocation":place});
        let events = [event("Cafe"), event("Office")];
        let on_phone = [event("Cafe")];

        let (_, new) = missing("calendar", &events, &on_phone);

        assert_eq!(new, [&events[1]]);
    }

    #[test]
    fn events_differing_only_by_a_bar_in_their_fields_stay_apart() {
        let first = json!({"title":"Lunch","dtstart":"100000","dtend":"3700000","eventLocation":"A|B","description":"C"});
        let second = json!({"title":"Lunch","dtstart":"100000","dtend":"3700000","eventLocation":"A","description":"B|C"});
        let saved = [first.clone(), second.clone()];
        let on_phone = [first.clone()];
        let (_, new) = missing("calendar", &saved, &on_phone);
        assert_eq!(new, [&saved[1]]);
        // The phone holds the second event: the first is not already there under another split.
        let saved = [first];
        let on_phone = [second];
        let (_, new) = missing("calendar", &saved, &on_phone);
        assert_eq!(new, [&saved[0]]);
    }

    #[test]
    fn two_identical_saved_events_both_come_back_once() {
        let event = json!({"title":"Lunch","dtstart":"100000","dtend":"3700000"});
        let events = [event.clone(), event.clone()];
        let on_phone = [event];

        let (count, new) = missing("calendar", &events, &on_phone);

        assert_eq!((count, new), (2, vec![&events[1]]));
    }

    #[test]
    fn restoring_events_twice_adds_nothing_the_second_time() {
        let lunch = json!({"title":"Lunch","dtstart":"100000","dtend":"3700000","allDay":"0","description":"NULL"});
        let gym = json!({"title":"Gym","dtstart":"100000","dtend":"1900000","rrule":"FREQ=WEEKLY"});
        let events = [lunch.clone(), lunch, gym];
        // As the phone lists them once added: no "NULL", and a repeating one with a length.
        let added = json!([
            {"title":"Lunch","dtstart":"100000","dtend":"3700000","allDay":"0","description":""},
            {"title":"Lunch","dtstart":"100000","dtend":"3700000","allDay":"0","description":""},
            {"title":"Gym","dtstart":"100000","dtend":"","duration":"P1800S","rrule":"FREQ=WEEKLY"},
        ]);

        let (_, new) = missing("calendar", &events, added.as_array().unwrap());

        assert!(new.is_empty(), "{new:?}");
    }

    #[test]
    fn a_repeating_event_saved_without_its_length_still_matches() {
        let events =
            [json!({"title":"Gym","dtstart":"100000","dtend":"NULL","rrule":"FREQ=WEEKLY"})];
        let on_phone =
            [json!({"title":"Gym","dtstart":"100000","duration":"P1800S","rrule":"FREQ=WEEKLY"})];

        let (_, new) = missing("calendar", &events, &on_phone);

        assert!(new.is_empty());
    }

    #[test]
    fn deleted_and_cancelled_events_stay_out_and_a_moved_occurrence_comes_back() {
        let events = json!([
            {"title":"Gym","dtstart":"100","rrule":"FREQ=WEEKLY","deleted":"0","eventStatus":"1"},
            {"title":"Gym off","dtstart":"700","original_id":"5","eventStatus":"2"},
            {"title":"Gym moved","dtstart":"1400","original_sync_id":"abc"},
            {"title":"Old","dtstart":"9","deleted":"1"},
            {"title":"Called off","dtstart":"9","eventStatus":"2"},
            {"title":"Dentist","dtstart":"1"},
        ]);
        let kept = live_events(list(events));
        let titles: Vec<&str> = kept.iter().map(|e| str_of(e, "title")).collect();
        assert_eq!(titles, ["Gym", "Gym moved", "Dentist"]);
    }

    #[test]
    fn picture_messages_from_the_same_second_stay_apart() {
        let m = |from: &str, text: &str| {
            json!({"date":"100","msg_box":"1","addresses":[{"address":from,"type":"137"},{"address":"insert-address-token","type":"151"}],
                "parts":[{"ct":"application/smil","cl":"smil.xml","text":"<smil/>"},{"ct":"text/plain","cl":"t.txt","text":text},{"ct":"image/jpeg","cl":"a.jpg","file":"12_a.jpg"}]})
        };
        let saved = [m("+91 1", "Look"), m("+91 2", "Look"), m("+91 1", "Again")];
        assert_eq!(missing("mms", &saved, &[]).1.len(), 3);
        // The phone lists the same message without the file names the backup gave its parts.
        let on_phone = json!([{"date":"100","msg_box":"1","sub":"","addresses":[{"address":"+911","type":"137"}],
            "parts":[{"ct":"text/plain","cl":"t.txt","text":"Look"},{"ct":"image/jpeg","cl":"a.jpg","text":""}]}]);
        let (_, new) = missing("mms", &saved, on_phone.as_array().unwrap());
        assert_eq!(new, [&saved[1], &saved[2]]);
    }

    fn photo_message(file: &str) -> Value {
        json!({"date":"100","msg_box":"1","addresses":[{"address":"+911","type":"137"}],
            "parts":[{"ct":"text/plain","cl":"t.txt","text":"Look"},{"ct":"image/jpeg","cl":file,"text":""}]})
    }

    #[test]
    fn photo_messages_alike_but_for_the_file_both_come_back() {
        let saved = [photo_message("a.jpg"), photo_message("b.jpg")];
        let on_phone = [photo_message("a.jpg")];

        let (_, new) = missing("mms", &saved, &on_phone);

        assert_eq!(new, [&saved[1]]);
    }

    #[test]
    fn two_identical_photo_messages_both_come_back() {
        let saved = [photo_message("a.jpg"), photo_message("a.jpg")];

        let (count, new) = missing("mms", &saved, &[]);

        assert_eq!((count, new.len()), (2, 2));
    }

    #[test]
    fn a_restored_photo_message_matches_its_saved_copy() {
        let at = PathBuf::from("data/mms/12_a.jpg");
        let files = HashMap::from([("12".to_string(), SavedFile { at, of: None })]);
        let saved = mms_items(&files, MMS);
        // The phone lists it as the helper put it back: without b.jpg, which was not saved.
        let on_phone = json!([{"date":"100","msg_box":"1","sub":"","addresses":[{"address":"+911","type":"137"}],
            "parts":[{"ct":"application/smil","cl":"smil.xml","text":"<smil/>"},{"ct":"text/plain","cl":"text_0.txt","text":"Look"},{"ct":"image/jpeg","cl":"a.jpg","text":""}]}]);

        let (_, new) = missing("mms", &saved, on_phone.as_array().unwrap());

        assert!(new.is_empty(), "{new:?}");
    }

    /// A "Look" picture message with `media` pictures as (type, name); `unsaved` lists
    /// media a saved backup item could not save.
    fn look(media: &[(&str, &str)], unsaved: &[(&str, &str)]) -> Value {
        let mut item = json!({"date":"100","msg_box":"1","addresses":[{"address":"+911","type":"137"}],
            "parts":[{"ct":"text/plain","cl":"t.txt","text":"Look"}]});
        for (ct, cl) in media {
            let parts = item["parts"].as_array_mut().unwrap();
            parts.push(json!({"ct":ct,"cl":cl,"text":""}));
        }
        if !unsaved.is_empty() {
            item["unsaved"] = unsaved
                .iter()
                .map(|(ct, cl)| json!({"ct":ct,"cl":cl}))
                .collect::<Vec<_>>()
                .into();
        }
        item
    }

    #[test]
    fn a_partly_saved_picture_message_does_not_take_a_fully_saved_ones_phone_copy() {
        let saved = [
            look(&[("image/jpeg", "a.jpg")], &[("image/jpeg", "b.jpg")]),
            look(&[("image/jpeg", "a.jpg"), ("image/jpeg", "b.jpg")], &[]),
        ];
        // The phone holds both, the first without b.jpg, as an earlier restore left them.
        let on_phone = [
            look(&[("image/jpeg", "a.jpg")], &[]),
            look(&[("image/jpeg", "a.jpg"), ("image/jpeg", "b.jpg")], &[]),
        ];

        let (_, new) = missing("mms", &saved, &on_phone);

        assert!(new.is_empty(), "{new:?}");
    }

    #[test]
    fn many_identical_loose_items_are_matched_without_deep_recursion() {
        let event = json!({"title":"Gym","dtstart":"100000","dtend":"NULL","rrule":"FREQ=WEEKLY"});
        let saved = vec![event.clone(); 500];
        let on_phone = vec![event; 500];

        let (_, new) = missing("calendar", &saved, &on_phone);

        assert!(new.is_empty(), "{} left over", new.len());
    }

    #[test]
    fn two_partly_saved_picture_messages_can_take_the_phone_copies_they_fit() {
        let saved = [
            look(&[("image/jpeg", "a.jpg")], &[("image/jpeg", "b.jpg")]),
            look(&[("image/jpeg", "b.jpg")], &[("image/jpeg", "a.jpg")]),
        ];
        let on_phone = [
            look(&[("image/jpeg", "a.jpg"), ("image/jpeg", "b.jpg")], &[]),
            look(&[("image/jpeg", "a.jpg")], &[]),
        ];

        let (_, new) = missing("mms", &saved, &on_phone);

        assert!(new.is_empty(), "{new:?}");
    }

    #[test]
    fn a_fully_saved_picture_message_is_still_added_when_only_the_partly_saved_copy_is_on_the_phone()
     {
        let saved = [
            look(&[("image/jpeg", "a.jpg")], &[("image/jpeg", "b.jpg")]),
            look(&[("image/jpeg", "a.jpg"), ("image/jpeg", "b.jpg")], &[]),
        ];
        let on_phone = [look(&[("image/jpeg", "a.jpg")], &[])];

        let (_, new) = missing("mms", &saved, &on_phone);

        assert_eq!(new, [&saved[1]]);
    }

    #[test]
    fn a_partly_saved_picture_message_matches_a_full_phone_copy_when_it_is_the_only_saved_one() {
        let saved = [look(&[("image/jpeg", "a.jpg")], &[("image/jpeg", "b.jpg")])];
        let on_phone = [look(
            &[("image/jpeg", "a.jpg"), ("image/jpeg", "b.jpg")],
            &[],
        )];

        let (_, new) = missing("mms", &saved, &on_phone);

        assert!(new.is_empty(), "{new:?}");
    }

    #[test]
    fn outbox_and_queued_messages_go_back_as_failed() {
        let sms = |t: &str| json!({"address":"1","type":t});
        let types: Vec<Value> = ["1", "2", "4", "5", "6"]
            .iter()
            .map(|t| unsendable("sms", &sms(t)).into_owned()["type"].clone())
            .collect();
        assert_eq!(types, ["1", "2", "5", "5", "5"]);
        let mms = json!({"msg_box":"4"});
        assert_eq!(unsendable("mms", &mms)["msg_box"], "5");
        // Filed as failed, it is still the message the backup holds.
        assert_eq!(
            record_key("mms", &mms),
            record_key("mms", unsendable("mms", &mms).as_ref())
        );
    }

    #[test]
    fn older_backups_restore_from_their_text() {
        let dir = backup(&[
            (
                "contacts.txt",
                &format!(
                    "Row: 0 contact_id=3, mimetype={PHONE}, display_name=Ann, Jr, data1=12\nRow: 1 contact_id=3, mimetype={EMAIL}, display_name=Ann, Jr, data1=a@b.c\n"
                ),
            ),
            (
                "sms.txt",
                "Row: 0 address=12, date=5, type=1, body=two\nlines\n",
            ),
            (
                "call_log.txt",
                "Row: 0 number=12, name=NULL, date=5, duration=3, type=2\n",
            ),
            (
                "calendar.txt",
                "Row: 0 title=Dentist, dtstart=1, dtend=2, allDay=0, eventLocation=NULL, description=NULL, rrule=NULL\n",
            ),
        ]);
        let root = dir.path();
        let people = saved_items(root, None, "contacts").unwrap().0;
        assert_eq!(people.len(), 1);
        assert_eq!(people[0]["name"], "Ann, Jr");
        assert_eq!(people[0]["rows"].as_array().unwrap().len(), 3);
        assert_eq!(
            saved_items(root, None, "sms").unwrap().0,
            [json!({"address":"12","date":"5","type":"1","body":"two\nlines"})]
        );
        assert_eq!(
            saved_items(root, None, "calllog").unwrap().0,
            [json!({"number":"12","date":"5","duration":"3","type":"2"})]
        );
        assert_eq!(
            saved_items(root, None, "calendar").unwrap().0[0]["title"],
            "Dentist"
        );
        assert!(
            ["contacts.txt", "call_log.txt", "calendar.txt", "sms.txt"]
                .iter()
                .all(|f| has_rows(root, f))
        );
    }

    #[test]
    fn a_kind_the_backup_lacks_is_empty() {
        let dir = backup(&[]);
        assert_eq!(
            saved_items(dir.path(), None, "sms"),
            Some((Vec::new(), false))
        );
        assert!(!has_rows(dir.path(), "sms.txt"));
    }

    #[test]
    fn the_helpers_json_wins_while_it_matches_the_text() {
        let dir = backup(&[
            ("sms.txt", "Row: 0 address=12, date=5, type=1, body=hi\n"),
            (
                "sms.json",
                r#"[{"address":"12","date":"5","type":"1","body":"hi","read":"1"}]"#,
            ),
        ]);
        assert_eq!(
            saved_items(dir.path(), None, "sms").unwrap().0[0]["read"],
            "1"
        );
    }

    #[test]
    fn a_stale_json_with_the_same_count_loses_to_the_text() {
        // An earlier run wrote the JSON; the latest wrote only the text, with a newer number.
        let dir = backup(&[
            (
                "call_log.txt",
                "Row: 0 number=222, name=NULL, date=5, duration=3, type=2\n",
            ),
            (
                "call_log.json",
                r#"[{"number":"111","date":"5","duration":"3","type":"2","new":"0"}]"#,
            ),
        ]);
        let (calls, json_unused) = saved_items(dir.path(), None, "calllog").unwrap();
        assert_eq!(
            calls,
            [json!({"number":"222","date":"5","duration":"3","type":"2"})]
        );
        assert!(json_unused);
    }

    const MMS: &str = "Row: 0 _id=4, date=100, msg_box=1, sub=NULL\n\nParts:\nRow: 0 _id=10, mid=4, ct=application/smil, cl=smil.xml, text=<smil/>\nRow: 1 _id=11, mid=4, ct=text/plain, cl=text_0.txt, text=Look\nRow: 2 _id=12, mid=4, ct=image/jpeg, cl=a.jpg, text=NULL\nRow: 3 _id=13, mid=4, ct=image/jpeg, cl=b.jpg, text=NULL\n\nAddresses:\nRow: 0 msg_id=4, address=+911, type=137\nRow: 0 msg_id=4, address=insert-address-token, type=151\n";

    #[test]
    fn picture_messages_carry_their_people_and_saved_files() {
        let dir = backup(&[("mms.txt", MMS)]);
        fs::write(dir.path().join("data/mms/12_a.jpg"), "jpg").unwrap();
        let items = saved_items(dir.path(), None, "mms").unwrap().0;
        assert_eq!(items.len(), 1);
        let m = &items[0];
        assert_eq!(
            (m["date"].as_str(), m["msg_box"].as_str()),
            (Some("100"), Some("1"))
        );
        assert_eq!(m["addresses"].as_array().unwrap().len(), 2);
        let parts = m["parts"].as_array().unwrap();
        // b.jpg was not saved, so it cannot come back.
        assert_eq!(parts.len(), 3, "{parts:?}");
        assert_eq!(parts[2]["file"], "12_a.jpg");
        assert!(m.get("lost").is_none());
        assert_eq!(
            record_key("mms", m),
            "100|1|911|Look|image/jpeg:a.jpg,image/jpeg:b.jpg"
        );
    }

    #[test]
    fn a_picture_message_with_none_of_its_pictures_saved_is_lost() {
        let items = mms_items(&HashMap::new(), MMS);
        assert_eq!(items[0]["lost"], true);
    }

    #[test]
    fn a_sealed_attachment_goes_by_its_own_name() {
        let at = PathBuf::from("data/mms/12_a.jpg.pbenc");
        let saved = HashMap::from([("12".to_string(), SavedFile { at, of: None })]);

        let items = mms_items(&saved, MMS);

        assert_eq!(items[0]["parts"][2]["file"], "12_a.jpg");
    }

    #[test]
    fn restore_uses_the_attachment_of_the_current_message() {
        let dir = backup(&[
            ("mms.txt", MMS),
            ("mms/parts.txt", "12\t4\t100\t3\t12_a.jpg\n"),
        ]);
        fs::write(dir.path().join("data/mms/12_a.jpg"), "jpg").unwrap();
        fs::write(dir.path().join("data/mms/12_old.png"), "png").unwrap();

        let items = saved_items(dir.path(), None, "mms").unwrap().0;

        assert_eq!(items[0]["parts"][2]["file"], "12_a.jpg");
    }

    #[test]
    fn an_attachment_listed_for_another_message_is_left_out() {
        let dir = backup(&[
            ("mms.txt", MMS),
            ("mms/parts.txt", "12\t7\t50\t3\t12_old.png\n"),
        ]);
        fs::write(dir.path().join("data/mms/12_old.png"), "png").unwrap();

        let items = saved_items(dir.path(), None, "mms").unwrap().0;

        assert_eq!(items[0]["lost"], true);
    }

    fn contact_item(name: &str, numbers: &[&str], emails: &[&str], others: &[&str]) -> Value {
        let mut rows = Vec::new();
        if !name.is_empty() {
            rows.push(json!({"mimetype": NAME, "data1": name}));
        }
        for n in numbers {
            rows.push(json!({"mimetype": PHONE, "data1": n}));
        }
        for e in emails {
            rows.push(json!({"mimetype": EMAIL, "data1": e}));
        }
        for (i, o) in others.iter().enumerate() {
            let mimetype = if i % 2 == 0 { POSTAL } else { NOTE };
            rows.push(json!({"mimetype": mimetype, "data1": o}));
        }
        json!({"name": name, "rows": rows})
    }

    #[test]
    fn indexed_contact_matching_matches_scanning_every_phone_contact() {
        let mut phone = Vec::new();
        let mut saved = Vec::new();
        for i in 0..20 {
            let stored = format!("+1 555 {i:07}");
            let second = format!("5552{:06}", i % 3);
            let email = format!("same{i}@Example.org");
            let other = format!("{} Main St", i % 5);
            match i % 4 {
                0 => phone.push(contact_item("Same  Name", &[stored.as_str()], &[], &[])),
                1 => phone.push(contact_item(
                    "same name",
                    &[stored.as_str(), second.as_str()],
                    &[],
                    &[other.as_str()],
                )),
                2 => phone.push(contact_item(
                    "Same Name",
                    &[stored.as_str()],
                    &[email.as_str()],
                    &[other.as_str()],
                )),
                _ => phone.push(contact_item("Same Name", &[], &[], &[other.as_str()])),
            }
        }
        for i in 0..20 {
            let number = format!("555{i:07}");
            let other = format!("{} main st", i % 5);
            let email = format!("SAME{i}@example.org ");
            let unmatched = format!("5559{i:07}");
            match i % 5 {
                0 => saved.push(contact_item("Same Name", &[number.as_str()], &[], &[])),
                1 => saved.push(contact_item(
                    "Same Name",
                    &[number.as_str()],
                    &[],
                    &[other.as_str()],
                )),
                2 => saved.push(contact_item("Same Name", &[], &[email.as_str()], &[])),
                3 => saved.push(contact_item("Same Name", &[], &[], &[other.as_str()])),
                _ => saved.push(contact_item("Same Name", &[unmatched.as_str()], &[], &[])),
            }
        }
        saved.push(saved[0].clone());
        saved.push(contact_item(
            "Same Name",
            &["5550000001"],
            &["same1@example.org"],
            &[],
        ));
        saved.push(contact_item("Same Name", &["5552000001"], &[], &[]));
        phone.push(contact_item(
            "Extra",
            &["555 1", "555 2"],
            &["e@x.org"],
            &["Road"],
        ));
        saved.push(contact_item("Extra", &["5552"], &[], &[]));
        saved.push(contact_item(
            "Extra",
            &["5551"],
            &["e@x.org"],
            &["other road"],
        ));
        phone.push(contact_item(
            "Bo",
            &["+91 98765 43210"],
            &["bo@x.org"],
            &["1 High St"],
        ));
        saved.push(contact_item("Bo", &["098765 43210"], &["BO@x.org"], &[]));

        let mut by_name = contacts_by_name(&phone);
        assert!(
            by_name
                .get("same name")
                .is_some_and(|group| group.index.is_some())
        );
        assert!(
            by_name
                .get("extra")
                .is_some_and(|group| group.index.is_none())
        );
        let fewer = more_details_in(&saved, &by_name);
        let (count, new) = missing_contacts(&saved, &by_name);
        assert!(fewer > 0);
        assert!(!new.is_empty());
        for group in by_name.values_mut() {
            group.index = None;
        }
        assert_eq!(fewer, more_details_in(&saved, &by_name));
        let (scan_count, scan_new) = missing_contacts(&saved, &by_name);
        assert_eq!(count, scan_count);
        assert_eq!(new, scan_new);
    }

    #[test]
    fn candidates_use_the_shortest_required_detail_list() {
        let mut phone = Vec::new();
        for i in 0..17 {
            let number = format!("5551{i:06}");
            let email = format!("u{i}@x.org");
            let other = format!("Code {i}");
            phone.push(contact_item(
                "Office",
                &["5550000000", number.as_str()],
                &[email.as_str()],
                &[other.as_str()],
            ));
        }
        let by_name = contacts_by_name(&phone);
        let group = by_name.get("office").unwrap();
        let by_number = Contact::of(&contact_item(
            "Office",
            &["5550000000", "5551000005"],
            &[],
            &[],
        ));
        let found: Vec<_> = group.candidates(&by_number, false).collect();
        assert_eq!(found.len(), 1);
        assert!(found[0].numbers.contains("5551000005"));
        let by_email = Contact::of(&contact_item("Office", &["5550000000"], &["U7@X.ORG"], &[]));
        let found: Vec<_> = group.candidates(&by_email, false).collect();
        assert_eq!(found.len(), 1);
        assert!(found[0].emails.contains("u7@x.org"));
        let by_other = Contact::of(&contact_item("Office", &[], &[], &["code 9"]));
        let found: Vec<_> = group.candidates(&by_other, false).collect();
        assert_eq!(found.len(), 1);
        assert!(found[0].others.contains("postal-address_v2:code 9"));
        let address = contact_item("Office", &["5550000000"], &[], &["Code 5"]);
        let by_address = Contact::of(&address);
        assert_eq!(group.candidates(&by_address, true).count(), 1);
        assert_eq!(group.candidates(&by_address, false).count(), 17);
        assert_eq!(more_details_in(&[address], &by_name), 0);
        let missing = Contact::of(&contact_item("Office", &["5559999999"], &[], &[]));
        assert_eq!(group.candidates(&missing, false).count(), 0);
        let more = contact_item("Office", &["5550000000", "5551000003"], &[], &["9 Low Rd"]);
        let saved = Contact::of(&more);
        let found: Vec<_> = group.candidates(&saved, false).collect();
        assert_eq!(found.len(), 1);
        assert!(found[0].covers(&saved));
        assert_eq!(more_details_in(&[more], &by_name), 1);
    }
}

/// Timing runs: `cargo speed`.
#[cfg(test)]
mod speed {
    use super::*;

    const PHONE: &str = "vnd.android.cursor.item/phone_v2";

    #[test]
    #[ignore = "timing run"]
    fn twenty_thousand_picture_messages_are_read_fast() {
        let n = 20_000;
        let mut text = String::new();
        for i in 0..n {
            text += &format!("Row: {i} _id={i}, date={i}, msg_box=1, sub=NULL\n");
        }
        text += "\nParts:\n";
        for i in 0..n * 2 {
            text += &format!(
                "Row: {i} _id={i}, mid={}, ct=text/plain, cl=t.txt, text=hi\n",
                i / 2
            );
        }
        text += "\nAddresses:\n";
        for i in 0..n {
            text += &format!("Row: 0 msg_id={i}, address=+91{i}, type=137\n");
        }
        let started = std::time::Instant::now();
        let items = mms_items(&HashMap::new(), &text);
        assert_eq!(items.len(), n);
        assert!(started.elapsed().as_secs() < 5, "{:?}", started.elapsed());
    }

    /// Preparing 100,000 saved text messages to send back, none of which needs changing.
    #[test]
    #[ignore = "timing run"]
    fn unsendable_of_100_000_messages() {
        let items: Vec<Value> = (0..100_000)
            .map(|i| {
                json!({
                    "address": format!("+1555{i}"),
                    "date": i.to_string(),
                    "type": "1",
                    "body": format!("Message {i}: see you at the station at six")
                })
            })
            .collect();
        let started = std::time::Instant::now();
        let mut bytes = 0usize;
        for item in &items {
            let one = unsendable("sms", item);
            bytes += one["body"].as_str().unwrap_or_default().len();
        }
        let took = started.elapsed();
        assert!(bytes > 0);
        println!("unsendable: 100,000 messages in {took:?}");
    }

    #[test]
    #[ignore = "timing run"]
    fn fifty_thousand_number_only_contacts_match_fast() {
        let n = 50_000usize;
        let saved: Vec<Value> = (0..n)
            .map(|i| {
                let number = format!("555{i:07}");
                json!({"name": number.clone(), "rows": [{"mimetype": PHONE, "data1": number}]})
            })
            .collect();
        let on_phone: Vec<Value> = (0..n)
            .map(|i| {
                let number = format!("+1 555 {i:07}");
                json!({"name": number.clone(), "rows": [{"mimetype": PHONE, "data1": number}]})
            })
            .collect();
        let started = std::time::Instant::now();
        let by_name = contacts_by_name(&on_phone);
        let build = started.elapsed();
        let started = std::time::Instant::now();
        let fewer = more_details_in(&saved, &by_name);
        let first = started.elapsed();
        let started = std::time::Instant::now();
        let (count, new) = missing_contacts(&saved, &by_name);
        let second = started.elapsed();
        assert_eq!(fewer, 0);
        assert_eq!(count, n);
        assert!(new.is_empty());
        println!("build {build:?}, more_details_in {first:?}, missing_contacts {second:?}");
    }
}
