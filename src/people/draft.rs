//! A contact while it is being written on this computer, and what saving it changes on the phone.

use super::read::{Account, Card, Detail, GROUP_TITLE, MIME, PHOTO_BYTES, Person};
use serde_json::{Map, Value, json};

/// The details a contact can have several of, each with a type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sort {
    Number,
    Email,
    Address,
    Website,
}

impl Sort {
    pub const ALL: [Sort; 4] = [Sort::Number, Sort::Email, Sort::Address, Sort::Website];

    fn kind(self) -> &'static str {
        match self {
            Sort::Number => "phone_v2",
            Sort::Email => "email_v2",
            Sort::Address => "postal-address_v2",
            Sort::Website => "website",
        }
    }

    /// The types to choose from, as Android numbers them, the usual one first.
    pub fn types(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Sort::Number => &[
                ("2", "Mobile"),
                ("1", "Home"),
                ("3", "Work"),
                ("12", "Main"),
                ("4", "Work fax"),
                ("5", "Home fax"),
                ("6", "Pager"),
                ("7", "Other"),
            ],
            Sort::Email | Sort::Address => &[("1", "Home"), ("2", "Work"), ("3", "Other")],
            Sort::Website => &[],
        }
    }
}

/// One number, email, address or website in the editor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub sort: Sort,
    pub value: String,
    /// Its type as Android numbers it (see [`Sort::types`]); "0" is one the user named, `label`.
    pub kind: String,
    pub label: String,
    /// The ids of the details it stands for: one in each card that has it, none for a new one.
    from: Vec<String>,
}

impl Entry {
    /// An empty one to fill in.
    pub fn new(sort: Sort) -> Entry {
        Entry {
            sort,
            value: String::new(),
            kind: sort.types().first().map_or("", |t| t.0).into(),
            label: String::new(),
            from: Vec::new(),
        }
    }
}

/// A contact's photo in the editor.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Photo {
    /// As it is on the phone.
    #[default]
    Kept,
    Removed,
    /// A new one: a small JPEG as Base64 text (see [`Draft::take_photo`]).
    New(String),
}

/// A contact in the editor.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Draft {
    pub first: String,
    pub last: String,
    pub company: String,
    pub title: String,
    pub entries: Vec<Entry>,
    /// "1990-05-12", or "--05-12" for one without a year.
    pub birthday: String,
    pub note: String,
    /// The titles of its groups.
    pub groups: Vec<String>,
    pub photo: Photo,
}

/// Android's number for a birthday among a contact's dates.
const BIRTHDAY: &str = "3";

/// The longest side of a contact's photo, in pixels: what a phone shows, and small enough to be
/// sent with the contact.
const PHOTO: u32 = 256;

impl Draft {
    /// An empty contact, with a number and an email to fill in.
    pub fn new() -> Draft {
        Draft {
            entries: vec![Entry::new(Sort::Number), Entry::new(Sort::Email)],
            ..Draft::default()
        }
    }

    /// `person` as the editor shows it: what the cards that can be changed hold, each once.
    pub fn of(person: &Person) -> Draft {
        let cards = || person.cards.iter().filter(|c| !c.read_only);
        let first_of = |kind: &str, key: &str| -> String {
            let mut found = cards().flat_map(|c| c.of_kind(kind)).map(|d| d.get(key));
            found.find(|v| !v.is_empty()).unwrap_or("").to_string()
        };
        let (mut first, last) = (first_of("name", "data2"), first_of("name", "data3"));
        if first.is_empty() && last.is_empty() {
            first = first_of("name", "data1");
        }
        let mut draft = Draft {
            first,
            last,
            company: first_of("organization", "data1"),
            title: first_of("organization", "data4"),
            birthday: birthdays(person)
                .next()
                .map_or("", |d| d.get("data1"))
                .into(),
            note: first_of("note", "data1"),
            ..Draft::default()
        };
        for sort in Sort::ALL {
            for detail in cards().flat_map(|c| c.of_kind(sort.kind())) {
                draft.take(sort, detail);
            }
        }
        for group in cards().flat_map(|c| c.of_kind("group_membership")) {
            let title = group.get(GROUP_TITLE);
            if !title.is_empty() && !draft.groups.iter().any(|g| g == title) {
                draft.groups.push(title.into());
            }
        }
        draft
    }

    /// Adds a detail, or its id to the entry that shows the same one from another card.
    fn take(&mut self, sort: Sort, detail: &Detail) {
        let value = detail.get("data1");
        if value.is_empty() {
            return;
        }
        let key = |v: &str| match sort {
            Sort::Number => crate::export::number_key(v),
            _ => v.to_lowercase(),
        };
        let same = |e: &&mut Entry| e.sort == sort && key(&e.value) == key(value);
        if let Some(entry) = self.entries.iter_mut().find(same) {
            entry.from.push(detail.id.clone());
            return;
        }
        self.entries.push(Entry {
            sort,
            value: value.into(),
            kind: detail.get("data2").into(),
            label: detail.get("data3").into(),
            from: vec![detail.id.clone()],
        });
    }

    /// Why it cannot be saved yet, in words for the user.
    pub fn problem(&self) -> Option<&'static str> {
        let filled = |s: &String| !s.trim().is_empty();
        if ![&self.first, &self.last, &self.company]
            .into_iter()
            .any(filled)
            && !self.entries.iter().any(|e| filled(&e.value))
        {
            return Some("Write a name, a number or an email first.");
        }
        if !is_day(self.birthday.trim()) {
            return Some(
                "Write the birthday as year, month and day, such as 1990-05-12, or --05-12 without the year.",
            );
        }
        None
    }

    /// The picture file to show for it, a contact's own or the one chosen for it.
    pub fn picture(&self, person: Option<&Person>) -> Option<Vec<u8>> {
        match &self.photo {
            Photo::Kept => person?.photo(),
            Photo::Removed => None,
            Photo::New(bytes) => crate::import::decoded(bytes),
        }
    }

    /// Takes a picture file as the new photo: made small, in the middle when it is not square.
    pub fn take_photo(&mut self, picture: &std::path::Path) -> Result<(), String> {
        let cannot = "This picture could not be read. Choose a JPG or PNG.";
        let bytes = std::fs::read(picture).map_err(|e| format!("Cannot open the picture: {e}"))?;
        self.photo = Photo::New(
            crate::import::small_photo(&bytes, PHOTO).ok_or_else(|| cannot.to_string())?,
        );
        Ok(())
    }

    /// The contact as a new one: what the helper adds, in `account` or on the phone only.
    pub(super) fn item(&self, account: Option<&Account>) -> Value {
        let empty = Card {
            raw: String::new(),
            account: account.cloned(),
            read_only: false,
            details: Vec::new(),
        };
        let rows = self.rows_for(&empty, true).1;
        let mut item = json!({"name": self.name(), "rows": rows});
        put_account(&mut item, account);
        item
    }

    /// "Ann Lee".
    pub fn name(&self) -> String {
        [self.first.trim(), self.last.trim()]
            .into_iter()
            .filter(|p| !p.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// What saving it as `person` changes, one item for each card that changes. A detail that is
    /// new goes to the first card that can be changed.
    pub(super) fn changes(&self, person: &Person) -> Vec<Value> {
        let was = Draft::of(person);
        let mut home = true;
        let mut out = Vec::new();
        for card in person.cards.iter().filter(|c| !c.read_only) {
            let (remove, rows) = self.rows_changed(&was, card, home);
            home = false;
            if remove.is_empty() && rows.is_empty() {
                continue;
            }
            let mut item = json!({"raw_contact_id": card.raw, "remove": remove, "rows": rows});
            put_account(&mut item, card.account.as_ref());
            out.push(item);
        }
        out
    }

    /// The details of `card` to take away, by id, and those to add. Only what differs from `was`,
    /// what the editor first showed, changes: a middle name or a second note stays as it is.
    fn rows_changed(&self, was: &Draft, card: &Card, home: bool) -> (Vec<String>, Vec<Value>) {
        let (mut remove, mut rows) = (Vec::new(), Vec::new());
        let mut swap = |old: Option<&Detail>, new: Option<Value>| {
            remove.extend(old.map(|d| d.id.clone()));
            rows.extend(new);
        };
        if (&self.first, &self.last) != (&was.first, &was.last) {
            let old = card.of_kind("name").next();
            if old.is_some() || home {
                swap(old, self.name_row(old));
            }
        }
        if (&self.company, &self.title) != (&was.company, &was.title) {
            let old = card.of_kind("organization").next();
            if old.is_some() || home {
                swap(
                    old,
                    changed(
                        old,
                        "organization",
                        &[("data1", &self.company), ("data4", &self.title)],
                    ),
                );
            }
        }
        if self.birthday != was.birthday {
            let old = card
                .of_kind("contact_event")
                .find(|d| d.get("data2") == BIRTHDAY);
            if old.is_some() || home {
                let fields = [("data1", self.birthday.as_str()), ("data2", BIRTHDAY)];
                let new = match self.birthday.trim() {
                    "" => None,
                    _ => changed(old, "contact_event", &fields),
                };
                swap(old, new);
            }
        }
        if self.note != was.note {
            let old = card.of_kind("note").find(|d| d.get("data1") == was.note);
            if old.is_some() || home {
                swap(old, changed(old, "note", &[("data1", &self.note)]));
            }
        }
        for entry in &was.entries {
            // The same entry now, or none when the user took it away.
            let now = self.entries.iter().find(|e| e.from == entry.from);
            if now == Some(entry) {
                continue;
            }
            for old in card.of_kind(entry.sort.kind()) {
                if entry.from.contains(&old.id) {
                    swap(Some(old), now.and_then(|e| e.row(Some(old))));
                }
            }
        }
        if home {
            for entry in self.entries.iter().filter(|e| e.from.is_empty()) {
                swap(None, entry.row(None));
            }
        }
        for old in card.of_kind("group_membership") {
            let title = old.get(GROUP_TITLE);
            if !title.is_empty() && !self.groups.iter().any(|g| g.trim() == title) {
                swap(Some(old), None);
            }
        }
        if home {
            for title in self.groups.iter().map(|g| g.trim()) {
                if !title.is_empty() && !was.groups.iter().any(|g| g == title) {
                    swap(None, Some(group_row(title)));
                }
            }
        }
        let old: Vec<&Detail> = card.of_kind("photo").collect();
        match &self.photo {
            Photo::Kept => {}
            Photo::Removed => old.into_iter().for_each(|d| swap(Some(d), None)),
            Photo::New(bytes) if home || !old.is_empty() => {
                old.into_iter().for_each(|d| swap(Some(d), None));
                swap(None, Some(photo_row(bytes)));
            }
            Photo::New(_) => {}
        }
        (remove, rows)
    }

    /// [`Draft::rows_changed`] from an empty contact.
    fn rows_for(&self, card: &Card, home: bool) -> (Vec<String>, Vec<Value>) {
        self.rows_changed(&Draft::default(), card, home)
    }

    /// The name's detail, with the middle name, title and suffix of the `old` one; None for a
    /// contact with no name left.
    fn name_row(&self, old: Option<&Detail>) -> Option<Value> {
        let (first, last) = (self.first.trim(), self.last.trim());
        if first.is_empty() && last.is_empty() {
            return None;
        }
        let part = |key: &str| old.map_or("", |d| d.get(key));
        let whole = [part("data4"), first, part("data5"), last, part("data6")]
            .into_iter()
            .filter(|p| !p.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        changed(
            old,
            "name",
            &[("data1", &whole), ("data2", first), ("data3", last)],
        )
    }
}

impl Entry {
    /// The entry as a detail, in place of `old`; None when it is empty.
    fn row(&self, old: Option<&Detail>) -> Option<Value> {
        let value = self.value.trim();
        if value.is_empty() {
            return None;
        }
        let same = old.is_some_and(|d| d.get("data1") == value);
        let label = if self.kind == "0" {
            self.label.as_str()
        } else {
            ""
        };
        let mut row = changed(
            old,
            self.sort.kind(),
            &[("data1", value), ("data2", &self.kind), ("data3", label)],
        )?;
        // The parts of an old address, or an old number in international form, would contradict
        // the new one; Android works them out again.
        if !same && let Some(row) = row.as_object_mut() {
            row.retain(|k, _| {
                !k.starts_with("data") || matches!(k.as_str(), "data1" | "data2" | "data3")
            });
        }
        Some(row)
    }
}

/// `old` (or a new detail of `kind`) with these fields; None when all of them are empty.
fn changed(old: Option<&Detail>, kind: &str, fields: &[(&str, &str)]) -> Option<Value> {
    if fields.iter().all(|(_, v)| v.trim().is_empty()) {
        return None;
    }
    let mut row: Map<String, Value> = old.map(|d| d.fields.clone()).unwrap_or_default();
    row.insert("mimetype".into(), format!("{MIME}{kind}").into());
    for (key, value) in fields {
        match value.trim() {
            "" => row.remove(*key),
            value => row.insert(key.to_string(), value.into()),
        };
    }
    Some(Value::Object(row))
}

fn group_row(title: &str) -> Value {
    json!({"mimetype": format!("{MIME}group_membership"), GROUP_TITLE: title})
}

fn photo_row(bytes: &str) -> Value {
    json!({"mimetype": format!("{MIME}photo"), PHOTO_BYTES: bytes})
}

/// Says in `item` which account its contact is kept in.
pub(super) fn put_account(item: &mut Value, account: Option<&Account>) {
    if let (Some(item), Some(account)) = (item.as_object_mut(), account) {
        item.insert("account_type".into(), account.kind.clone().into());
        item.insert("account_name".into(), account.name.clone().into());
    }
}

fn birthdays(person: &Person) -> impl Iterator<Item = &Detail> {
    person
        .cards
        .iter()
        .filter(|c| !c.read_only)
        .flat_map(|c| c.of_kind("contact_event"))
        .filter(|d| d.get("data2") == BIRTHDAY)
}

/// Whether `text` is empty or a day as Android keeps one: "1990-05-12", or "--05-12".
fn is_day(text: &str) -> bool {
    let Some(date) = text.strip_prefix("--").map(|md| format!("2000-{md}")) else {
        return text.is_empty() || real_day(text);
    };
    real_day(&date)
}

fn real_day(text: &str) -> bool {
    let parts: Vec<&str> = text.split('-').collect();
    let [year, month, day] = parts.as_slice() else {
        return false;
    };
    let number = |s: &str, len: usize| (s.len() == len).then(|| s.parse::<u32>().ok()).flatten();
    let (Some(year), Some(month), Some(day)) = (number(year, 4), number(month, 2), number(day, 2))
    else {
        return false;
    };
    i32::try_from(year)
        .ok()
        .and_then(|y| chrono::NaiveDate::from_ymd_opt(y, month, day))
        .is_some()
}

#[cfg(test)]
mod tests {
    use super::super::read::{people, tests::row};
    use super::*;

    const GOOGLE: &str = "com.google ann@x.com";

    fn ann() -> Person {
        let mut rows = vec![
            row(1, 7, 1, GOOGLE, "name", "Dr. Ann May Lee"),
            row(2, 7, 1, GOOGLE, "phone_v2", "+1 555 0100"),
            row(3, 7, 1, GOOGLE, "note", "met in Pune"),
            row(4, 7, 2, "", "phone_v2", "15550100"),
            row(5, 7, 2, "", "name", "Ann Lee"),
            row(6, 7, 3, "com.whatsapp WhatsApp", "phone_v2", "15550100"),
        ];
        for (i, key, value) in [
            (0, "data2", "Ann"),
            (0, "data3", "Lee"),
            (0, "data4", "Dr."),
            (0, "data5", "May"),
            (1, "data2", "2"),
            (1, "data4", "+15550100"),
            (3, "data2", "1"),
        ] {
            rows[i][key] = value.into();
        }
        people(&rows).remove(0)
    }

    #[test]
    fn an_untouched_draft_changes_nothing() {
        let ann = ann();
        let draft = Draft::of(&ann);
        assert_eq!((&*draft.first, &*draft.last), ("Ann", "Lee"));
        assert_eq!(draft.entries.len(), 1);
        assert_eq!(draft.changes(&ann), Vec::<Value>::new());
        assert_eq!(draft.problem(), None);
    }

    #[test]
    fn a_new_number_replaces_the_old_one_in_every_card_that_can_change() {
        let ann = ann();
        let mut draft = Draft::of(&ann);
        draft.entries[0].value = "+1 555 0199".into();

        let items = draft.changes(&ann);

        assert_eq!(items.len(), 2);
        assert_eq!(items[0]["remove"], json!(["2"]));
        // The old international form is not kept beside the new number.
        assert_eq!(
            items[0]["rows"],
            json!([{"mimetype": "vnd.android.cursor.item/phone_v2", "data1": "+1 555 0199", "data2": "2"}])
        );
        assert_eq!(items[0]["account_name"], "ann@x.com");
        assert_eq!(items[1]["raw_contact_id"], "2");
        assert_eq!(items[1]["remove"], json!(["4"]));
        assert_eq!(items[1]["account_type"], Value::Null);
    }

    #[test]
    fn a_new_last_name_keeps_the_middle_name_and_title() {
        let ann = ann();
        let mut draft = Draft::of(&ann);
        draft.last = "Rao".into();

        let items = draft.changes(&ann);

        assert_eq!(items[0]["rows"][0]["data1"], "Dr. Ann May Rao");
        assert_eq!(items[0]["rows"][0]["data5"], "May");
        assert_eq!(items[1]["rows"][0]["data1"], "Ann Rao");
    }

    #[test]
    fn what_is_added_goes_in_one_card_and_what_is_taken_away_leaves_all() {
        let ann = ann();
        let mut draft = Draft::of(&ann);
        draft.entries.clear();
        let mut email = Entry::new(Sort::Email);
        email.value = "ann@x.com".into();
        draft.entries.push(email);
        draft.entries.push(Entry::new(Sort::Number));
        draft.groups.push("Family".into());
        draft.birthday = "--05-12".into();
        draft.note.clear();
        draft.photo = Photo::New("anBn".into());

        let items = draft.changes(&ann);

        assert_eq!(items[0]["remove"], json!(["3", "2"]));
        let kinds: Vec<&str> = items[0]["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["mimetype"].as_str().unwrap().trim_start_matches(MIME))
            .collect();
        assert_eq!(
            kinds,
            ["contact_event", "email_v2", "group_membership", "photo"]
        );
        assert_eq!(items[1]["remove"], json!(["4"]));
        assert_eq!(items[1]["rows"], json!([]));
    }

    #[test]
    fn a_new_contact_is_written_whole() {
        let mut draft = Draft::new();
        draft.first = " Bo ".into();
        draft.entries[0].value = "123".into();
        draft.company = "Acme".into();
        let google = Account {
            kind: "com.google".into(),
            name: "ann@x.com".into(),
        };

        let item = draft.item(Some(&google));

        assert_eq!(item["name"], "Bo");
        assert_eq!(item["account_type"], "com.google");
        assert_eq!(item["rows"].as_array().unwrap().len(), 3);
        assert_eq!(item["rows"][2]["data2"], "2");
    }

    #[test]
    fn a_contact_needs_something_in_it_and_a_real_birthday() {
        let mut draft = Draft::new();
        assert!(draft.problem().unwrap().starts_with("Write a name"));
        draft.first = "Ann".into();
        for (day, ok) in [
            ("", true),
            ("1990-05-12", true),
            ("--02-29", true),
            ("1990-02-30", false),
            ("12/5/1990", false),
            ("--5-12", false),
        ] {
            draft.birthday = day.into();
            assert_eq!(draft.problem().is_none(), ok, "{day}");
        }
    }
}
