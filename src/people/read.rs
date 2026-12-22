//! The phone's contacts as the helper's `people` list gives them, one row a detail, put together
//! into people.

use crate::phone::maker;
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// What every kind of contact detail starts with on Android.
pub(super) const MIME: &str = "vnd.android.cursor.item/";

/// A contact photo's thumbnail, as the helper lists it: Base64 text of its bytes.
pub(super) const PHOTO_BYTES: &str = "data15_base64";

/// The title of a group a contact is in.
pub(super) const GROUP_TITLE: &str = "group_title";

/// Where a contact is kept: an account such as Google's, which has it on every device of the
/// user's. A contact in none is on the phone only.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Account {
    /// Android's name for the kind of account, such as "com.google".
    pub kind: String,
    /// Which one it is, such as an email address.
    pub name: String,
}

impl Account {
    /// "Google (ann@gmail.com)".
    pub fn label(&self) -> String {
        let maker = maker(&self.kind);
        match self.name.is_empty() || self.name == maker {
            true => maker.to_string(),
            false => format!("{maker} ({})", self.name),
        }
    }
}

/// One detail of a contact, such as a number.
#[derive(Clone, Debug, PartialEq)]
pub struct Detail {
    /// Its own id on the phone.
    pub id: String,
    /// "phone_v2", "email_v2" and so on: Android's kind without what every kind starts with.
    pub kind: String,
    /// Its columns: `data1` to `data14`, `is_primary`, a photo's bytes or a group's title.
    pub fields: Map<String, Value>,
}

impl Detail {
    /// A field's text, "" when it has none.
    pub fn get(&self, key: &str) -> &str {
        self.fields
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
    }

    /// The detail as the helper adds it.
    pub(super) fn row(&self) -> Value {
        let mut row = self.fields.clone();
        row.insert("mimetype".into(), format!("{MIME}{}", self.kind).into());
        Value::Object(row)
    }
}

/// A person as one account keeps them. The phone shows cards it takes for one person as one.
#[derive(Clone, Debug, PartialEq)]
pub struct Card {
    /// Its own id on the phone.
    pub raw: String,
    pub account: Option<Account>,
    /// The account's app takes no changes from others, as WhatsApp's.
    pub read_only: bool,
    pub details: Vec<Detail>,
}

impl Card {
    /// Where it is kept, in words.
    pub fn kept_in(&self) -> String {
        match &self.account {
            Some(account) => account.label(),
            None => "On the phone only".into(),
        }
    }

    pub(super) fn of_kind<'a>(&'a self, kind: &str) -> impl Iterator<Item = &'a Detail> {
        self.details.iter().filter(move |d| d.kind == kind)
    }
}

/// One contact as the phone shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct Person {
    /// Its id on the phone; joining and splitting contacts changes it.
    pub id: String,
    /// The name the phone shows, "" for a contact with no name.
    pub name: String,
    pub cards: Vec<Card>,
}

impl Person {
    /// The first value of each detail of `kind`, each once, as the user wrote it.
    pub fn values(&self, kind: &str) -> Vec<&str> {
        let mut out: Vec<&str> = Vec::new();
        for detail in self.cards.iter().flat_map(|c| c.of_kind(kind)) {
            let value = detail.get("data1");
            let same = |a: &str| match kind {
                "phone_v2" => crate::export::number_key(a) == crate::export::number_key(value),
                _ => a.eq_ignore_ascii_case(value),
            };
            if !value.is_empty() && !out.iter().any(|a| same(a)) {
                out.push(value);
            }
        }
        out
    }

    /// The name, or what stands in for one: the first number, email or company.
    pub fn title(&self) -> &str {
        if !self.name.is_empty() {
            return &self.name;
        }
        ["phone_v2", "email_v2", "organization"]
            .iter()
            .find_map(|kind| self.values(kind).first().copied())
            .unwrap_or_default()
    }

    /// Whether any of its cards can be changed from here.
    pub fn can_change(&self) -> bool {
        self.cards.iter().any(|c| !c.read_only)
    }

    /// Where its cards are kept, each place once.
    pub fn places(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for place in self.cards.iter().map(Card::kept_in) {
            if !out.contains(&place) {
                out.push(place);
            }
        }
        out
    }

    /// Its small picture's file, when it has a photo.
    pub fn photo(&self) -> Option<Vec<u8>> {
        self.cards
            .iter()
            .flat_map(|c| c.of_kind("photo"))
            .map(|d| d.get(PHOTO_BYTES))
            .find(|b| !b.is_empty())
            .and_then(crate::import::decoded)
    }
}

/// Where a new contact can go: every place `people` are kept in that takes changes, the one with
/// the most first. None, on the phone only, is always one of them.
pub fn homes(people: &[Person]) -> Vec<Option<Account>> {
    let mut found: BTreeMap<Option<&Account>, usize> = BTreeMap::from([(None, 0)]);
    for card in people.iter().flat_map(|p| &p.cards) {
        if !card.read_only {
            let n = found.entry(card.account.as_ref()).or_default();
            *n = n.saturating_add(1);
        }
    }
    let mut homes: Vec<_> = found.into_iter().collect();
    homes.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    homes.into_iter().map(|(a, _)| a.cloned()).collect()
}

/// The titles of the groups `people` are in, by name.
pub fn groups(people: &[Person]) -> Vec<String> {
    let cards = people.iter().flat_map(|p| &p.cards);
    let titles: BTreeSet<&str> = cards
        .filter(|c| !c.read_only)
        .flat_map(|c| c.of_kind("group_membership"))
        .map(|d| d.get(GROUP_TITLE))
        .filter(|t| !t.is_empty())
        .collect();
    titles.into_iter().map(str::to_string).collect()
}

/// The people of the helper's `people` rows, by name; those with no name last.
pub(super) fn people(rows: &[Value]) -> Vec<Person> {
    let mut out: Vec<Person> = Vec::new();
    let mut at: HashMap<&str, usize> = HashMap::new();
    let text = |row: &'_ Value, key: &str| -> String {
        row.get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    for row in rows {
        let id = row
            .get("contact_id")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let raw = text(row, "raw_contact_id");
        let Some(columns) = row
            .as_object()
            .filter(|_| !id.is_empty() && !raw.is_empty())
        else {
            continue;
        };
        let place = *at.entry(id).or_insert_with(|| {
            out.push(Person {
                id: id.to_string(),
                name: text(row, "display_name").trim().to_string(),
                cards: Vec::new(),
            });
            out.len().saturating_sub(1)
        });
        let Some(person) = out.get_mut(place) else {
            continue;
        };
        if !person.cards.iter().any(|c| c.raw == raw) {
            let kind = text(row, "account_type");
            person.cards.push(Card {
                raw: raw.clone(),
                account: (!kind.is_empty()).then(|| Account {
                    kind,
                    name: text(row, "account_name"),
                }),
                read_only: text(row, "read_only") == "1",
                details: Vec::new(),
            });
        }
        let mimetype = text(row, "mimetype");
        let detail = Detail {
            id: text(row, "_id"),
            kind: mimetype.strip_prefix(MIME).unwrap_or(&mimetype).to_string(),
            fields: columns
                .iter()
                .filter(|(k, v)| {
                    v.is_string()
                        && (k.starts_with("data")
                            || k.as_str() == GROUP_TITLE
                            || k.starts_with("is_") && v.as_str() != Some("0"))
                })
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        };
        if let Some(card) = person.cards.iter_mut().find(|c| c.raw == raw) {
            card.details.push(detail);
        }
    }
    for person in &mut out {
        // Android shows a contact with no name by its number, email or company.
        let named = person.cards.iter().any(|c| c.of_kind("name").count() > 0);
        if !named {
            person.name.clear();
        }
    }
    out.sort_by_cached_key(|p| (p.name.is_empty(), p.title().to_lowercase()));
    out
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use serde_json::json;

    /// A row of the helper's `people` list: its detail's id, the contact and raw contact, the
    /// account's type and name joined by a space ("" for the phone's own), the kind and its value.
    pub(in crate::people) fn row(
        id: u32,
        contact: u32,
        raw: u32,
        account: &str,
        kind: &str,
        value: &str,
    ) -> Value {
        let mut row = json!({
            "_id": id.to_string(),
            "contact_id": contact.to_string(),
            "raw_contact_id": raw.to_string(),
            "display_name": if kind == "name" { value } else { "" },
            "mimetype": format!("{MIME}{kind}"),
            "data1": value,
        });
        if let Some((kind, name)) = account.split_once(' ') {
            row["account_type"] = kind.into();
            row["account_name"] = name.into();
            if kind == "com.whatsapp" {
                row["read_only"] = "1".into();
            }
        }
        row
    }

    #[test]
    fn rows_become_people_with_a_card_for_each_account() {
        let mut rows = vec![
            row(1, 7, 1, "com.google ann@x.com", "name", "Zoe"),
            row(2, 7, 1, "com.google ann@x.com", "phone_v2", "+1 555 0100"),
            row(3, 7, 2, "com.whatsapp WhatsApp", "phone_v2", "15550100"),
            row(4, 8, 3, "", "phone_v2", "15550111"),
            row(5, 9, 4, "", "name", "ann"),
        ];
        rows[3]["display_name"] = "15550111".into();

        let people = people(&rows);

        let titles: Vec<&str> = people.iter().map(Person::title).collect();
        assert_eq!(titles, ["ann", "Zoe", "15550111"]);
        let zoe = &people[1];
        assert_eq!(zoe.values("phone_v2"), ["+1 555 0100"]);
        assert_eq!(zoe.places(), ["Google (ann@x.com)", "WhatsApp"]);
        assert!(zoe.can_change() && zoe.cards[1].read_only);
        assert_eq!(people[2].name, "");
        assert_eq!(people[0].places(), ["On the phone only"]);
    }

    #[test]
    fn a_new_contact_can_go_where_most_are_or_on_the_phone_only() {
        let rows = [
            row(1, 1, 1, "com.google ann@x.com", "name", "Ann"),
            row(2, 2, 2, "com.google ann@x.com", "name", "Bo"),
            row(3, 3, 3, "com.whatsapp WhatsApp", "name", "Cy"),
        ];

        let homes = homes(&people(&rows));

        let labels: Vec<_> = homes
            .iter()
            .map(|h| h.as_ref().map(Account::label))
            .collect();
        assert_eq!(labels, [Some("Google (ann@x.com)".to_string()), None]);
    }

    #[test]
    fn groups_are_named_once_each() {
        let mut rows = [1, 2, 3].map(|n| row(n, n, n, "", "group_membership", "9"));
        for (row, title) in rows.iter_mut().zip(["Work", "Family", "Work"]) {
            row[GROUP_TITLE] = title.into();
        }
        assert_eq!(groups(&people(&rows)), ["Family", "Work"]);
    }

    #[test]
    fn a_row_that_names_no_contact_is_left_out() {
        let mut lost = row(1, 1, 1, "", "name", "Ann");
        lost["contact_id"] = Value::Null;
        assert!(people(&[lost, json!("not a row")]).is_empty());
    }
}
