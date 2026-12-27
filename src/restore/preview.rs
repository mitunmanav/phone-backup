//! The restore preview: for each kind of thing a backup holds, how many items are in it, how
//! many the phone has already, and how many a restore will add, with a few examples. A check
//! sends one row per kind as it goes, and changes nothing on the phone.

use serde_json::Value;

/// Which restore choice a row belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Files,
    Apps,
    /// One of `PERSONAL`, by its place in it.
    Personal(usize),
}

/// One kind of thing in the preview.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    /// What the row is called on the page: "Files", "Apps", "Contacts" and so on.
    pub kind: &'static str,
    pub part: Part,
    pub in_backup: usize,
    pub already: usize,
    pub add: usize,
    /// The bytes the restore copies, for files.
    pub bytes: Option<u64>,
    /// A few of the items it adds, to show what they are.
    pub examples: Vec<String>,
}

/// How many examples a row shows.
pub const EXAMPLES: usize = 3;

/// The name an item of the helper's `kind` goes by in a preview: a contact's name, the other
/// side of a call or a message, an event's title. None when it has none.
pub(crate) fn example(kind: &str, item: &Value) -> Option<String> {
    let text = |key: &str| {
        item.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    match kind {
        "contacts" => text("name"),
        "calllog" => text("name").or_else(|| text("number")),
        "calendar" => text("title"),
        "sms" => text("address"),
        "mms" => text("sub").or_else(|| {
            item.get("addresses")?
                .as_array()?
                .iter()
                .find_map(|a| a.get("address")?.as_str().map(str::to_string))
        }),
        _ => None,
    }
}

/// The first `EXAMPLES` names of `items` of the helper's `kind`, each once.
pub(crate) fn examples<'a>(kind: &str, items: impl IntoIterator<Item = &'a Value>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for name in items.into_iter().filter_map(|i| example(kind, i)) {
        if !out.contains(&name) {
            out.push(name);
        }
        if out.len() == EXAMPLES {
            break;
        }
    }
    out
}

/// The name a phone file goes by in a preview: the last part of its path.
pub(crate) fn file_name(remote: &str) -> String {
    remote.rsplit('/').next().unwrap_or(remote).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn each_kind_is_shown_by_the_name_people_know_it_by() {
        assert_eq!(
            example("contacts", &json!({"name": "Asha Rao"})).as_deref(),
            Some("Asha Rao")
        );
        assert_eq!(
            example("calllog", &json!({"number": "+91 98400 12345"})).as_deref(),
            Some("+91 98400 12345")
        );
        assert_eq!(
            example("calendar", &json!({"title": "Dentist"})).as_deref(),
            Some("Dentist")
        );
        assert_eq!(
            example(
                "mms",
                &json!({"addresses": [{"address": "+44 7700 900123"}]})
            )
            .as_deref(),
            Some("+44 7700 900123")
        );
        assert_eq!(example("contacts", &json!({"name": "  "})), None);
    }

    #[test]
    fn examples_are_few_and_never_repeat() {
        let items = [
            json!({"address": "111"}),
            json!({"address": "111"}),
            json!({"address": "222"}),
            json!({}),
            json!({"address": "333"}),
            json!({"address": "444"}),
        ];

        assert_eq!(examples("sms", &items), ["111", "222", "333"]);
    }

    #[test]
    fn a_file_goes_by_its_own_name() {
        assert_eq!(
            file_name("/sdcard/DCIM/Camera/IMG_0042.jpg"),
            "IMG_0042.jpg"
        );
    }
}
