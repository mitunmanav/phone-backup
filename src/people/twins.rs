//! Contacts that are one person twice.

use super::Person;
use crate::tools::same_people;

/// The most contacts the phone is asked to join at once, as the helper takes them.
pub const MOST_JOINED: usize = 30;

/// The groups of `people` that are one person, as places in the list: those that share a number or
/// an email and whose names agree (see `tools::same_people`), two or more each.
pub fn twins(people: &[Person]) -> Vec<Vec<usize>> {
    let lines: Vec<Vec<String>> = people.iter().map(lines).collect();
    let mut groups = same_people(&lines);
    groups.retain(|g| g.len() > 1);
    groups
}

/// What tells one person from another, as vCard lines.
fn lines(person: &Person) -> Vec<String> {
    let mut lines = vec![format!("FN:{}", person.name)];
    for (kind, prop) in [("phone_v2", "TEL"), ("email_v2", "EMAIL")] {
        let values = person.values(kind);
        lines.extend(values.iter().map(|v| format!("{prop}:{v}")));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::super::read::{people, tests::row};
    use super::*;

    #[test]
    fn one_person_kept_twice_is_found_and_two_who_share_a_number_are_not() {
        let list = people(&[
            row(1, 1, 1, "", "name", "Ann Lee"),
            row(2, 1, 1, "", "phone_v2", "+91 98450 12345"),
            row(3, 2, 2, "com.google a@x.com", "name", "ann lee"),
            row(4, 2, 2, "com.google a@x.com", "phone_v2", "098450 12345"),
            row(5, 3, 3, "", "name", "Bob Lee"),
            row(6, 3, 3, "", "phone_v2", "9845012345"),
            row(7, 4, 4, "", "name", "Ann Lee"),
        ]);

        let groups = twins(&list);

        assert_eq!(groups.len(), 1);
        let ids: Vec<&str> = groups[0].iter().map(|&i| list[i].id.as_str()).collect();
        assert_eq!(ids, ["1", "2"]);
    }
}
