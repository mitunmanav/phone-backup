//! Whether a backup on plug-in may start: each rule on its own, so a skipped backup says why.

use crate::estimate::Room;
use crate::export::time::local;

/// Below this battery level, on a phone that is not charging, a backup waits: a long copy could
/// empty it.
pub const BATTERY_LEAST: u8 = 15;

/// The most backups by itself one folder may start in a day. A phone that keeps dropping off
/// and coming back must not start a backup at every plug-in all day, nor queue a password
/// dialog each time.
pub const TRIES_A_DAY: u8 = 3;

/// Why a backup on plug-in did not start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Wait {
    /// Another job is running.
    Busy,
    /// The phone already backed itself up today.
    DoneToday,
    /// The phone already tried to back itself up the most times today.
    TriedToday,
    /// The battery is this low and the phone is not charging.
    LowBattery(u8),
    /// The backup drive has no room for what is new.
    NoRoom(String),
}

impl Wait {
    /// What the Backup page says about `model`'s skipped backup.
    pub fn words(&self, model: &str) -> String {
        match self {
            Wait::Busy => format!(
                "{model} was plugged in during another job, so it did not back up by itself. Press Back up now when the job ends."
            ),
            Wait::DoneToday => {
                format!(
                    "{model} already backed up by itself today. Press Back up now for another backup."
                )
            }
            Wait::TriedToday => format!(
                "{model} did not back up by itself: it tried {TRIES_A_DAY} times today and none finished. Press Back up now to try again."
            ),
            Wait::LowBattery(level) => format!(
                "{model} did not back up by itself: its battery is at {level}%. Charge it, or press Back up now."
            ),
            Wait::NoRoom(why) => format!("{model} did not back up by itself. {why}"),
        }
    }
}

/// The USB-debugging phones in `now` that `before` did not list, by serial. With no earlier
/// list (the app has just opened) nothing counts as plugged in: phones already there wait for
/// the user.
pub fn arrived(before: Option<&[String]>, now: &[String]) -> Vec<String> {
    let Some(before) = before else {
        return Vec::new();
    };
    now.iter()
        .filter(|serial| !before.contains(serial))
        .cloned()
        .collect()
}

/// Whether a backup on plug-in may start now (`now` in Unix seconds). `busy`: another job runs.
/// `last`: when this phone last backed itself up. `battery`: the level of a phone that is low
/// and not charging. `room`: what the backup drive will have left, when it was found.
pub fn check(
    busy: bool,
    last: Option<u64>,
    now: u64,
    battery: Option<u8>,
    room: &Room,
) -> Result<(), Wait> {
    check_with(busy, last, now, battery, room, &local_day)
}

/// Whether a backup by itself may start again today, once `tried` started for one folder.
pub fn tries_left(tried: u8) -> Result<(), Wait> {
    if tried >= TRIES_A_DAY {
        Err(Wait::TriedToday)
    } else {
        Ok(())
    }
}

fn check_with(
    busy: bool,
    last: Option<u64>,
    now: u64,
    battery: Option<u8>,
    room: &Room,
    day: &dyn Fn(u64) -> Option<[u16; 3]>,
) -> Result<(), Wait> {
    if busy {
        return Err(Wait::Busy);
    }
    if last.is_some_and(|last| same_day_with(last, now, day)) {
        return Err(Wait::DoneToday);
    }
    if let Some(level) = battery.filter(|&level| level < BATTERY_LEAST) {
        return Err(Wait::LowBattery(level));
    }
    if let (Room::Short { .. }, Some(why)) = (room, room.warning()) {
        return Err(Wait::NoRoom(why));
    }
    Ok(())
}

/// Whether two Unix times fall on the same day on this computer's clock.
pub fn same_day(a: u64, b: u64) -> bool {
    same_day_with(a, b, &local_day)
}

/// A day that cannot be read counts as another day, so a backup is not held back by it.
fn same_day_with(a: u64, b: u64, day: &dyn Fn(u64) -> Option<[u16; 3]>) -> bool {
    match (day(a), day(b)) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

fn local_day(secs: u64) -> Option<[u16; 3]> {
    let ms = i64::try_from(secs).ok()?.checked_mul(1000)?;
    let [year, month, day, ..] = local(ms)?;
    Some([year, month, day])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-12-17 08:00 UTC.
    const MORNING: u64 = 1_797_494_400;
    const HOUR: u64 = 3600;

    fn utc_day(secs: u64) -> Option<[u16; 3]> {
        let days = secs / 86_400;
        Some([0, 0, u16::try_from(days).ok()?])
    }

    fn ready(busy: bool, last: Option<u64>, battery: Option<u8>, room: Room) -> Result<(), Wait> {
        check_with(busy, last, MORNING, battery, &room, &utc_day)
    }

    const ROOMY: Room = Room::Fits {
        left: 500_000_000_000,
    };

    fn serials(names: &[&str]) -> Vec<String> {
        names.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn a_phone_with_nothing_against_it_starts() {
        assert_eq!(ready(false, None, None, ROOMY), Ok(()));
        assert_eq!(ready(false, Some(MORNING - 24 * HOUR), None, ROOMY), Ok(()));
    }

    #[test]
    fn another_job_holds_it_back() {
        assert_eq!(ready(true, None, None, ROOMY), Err(Wait::Busy));
    }

    #[test]
    fn it_runs_once_a_day() {
        assert_eq!(
            ready(false, Some(MORNING - 2 * HOUR), None, ROOMY),
            Err(Wait::DoneToday)
        );
        assert_eq!(ready(false, Some(MORNING - 9 * HOUR), None, ROOMY), Ok(()));
    }

    #[test]
    fn a_low_battery_holds_it_back_until_charged() {
        assert_eq!(
            ready(false, None, Some(BATTERY_LEAST - 1), ROOMY),
            Err(Wait::LowBattery(BATTERY_LEAST - 1))
        );
        assert_eq!(ready(false, None, Some(BATTERY_LEAST), ROOMY), Ok(()));
    }

    #[test]
    fn a_drive_without_room_holds_it_back_but_a_tight_one_does_not() {
        let short = Room::Short {
            needs: 9_000_000_000,
            free: 1_000_000_000,
        };
        assert!(matches!(
            ready(false, None, None, short),
            Err(Wait::NoRoom(why)) if why.starts_with("Not enough room")
        ));
        let tight = Room::Tight {
            left: 1_000_000_000,
        };
        assert_eq!(ready(false, None, None, tight), Ok(()));
        assert_eq!(ready(false, None, None, Room::Unknown), Ok(()));
    }

    #[test]
    fn tries_by_itself_are_limited_to_three_a_day() {
        assert_eq!(tries_left(0), Ok(()));
        assert_eq!(tries_left(2), Ok(()));
        assert_eq!(tries_left(3), Err(Wait::TriedToday));
        assert_eq!(
            Wait::TriedToday.words("Galaxy A14"),
            "Galaxy A14 did not back up by itself: it tried 3 times today and none finished. Press Back up now to try again."
        );
    }

    #[test]
    fn a_day_that_cannot_be_read_does_not_hold_it_back() {
        let unknown = |_: u64| None;
        assert!(!same_day_with(MORNING, MORNING, &unknown));
    }

    #[test]
    fn only_phones_new_to_the_list_count_as_plugged_in() {
        let before = serials(&["R58M", "192.168.1.5:5555"]);
        let now = serials(&["R58M", "emulator-5554", "192.168.1.5:5555"]);
        assert_eq!(arrived(Some(&before), &now), ["emulator-5554"]);
        assert!(arrived(Some(&now), &before).is_empty());
    }

    #[test]
    fn phones_there_when_the_app_opens_wait_for_the_user() {
        assert!(arrived(None, &serials(&["R58M"])).is_empty());
    }

    #[test]
    fn each_reason_names_the_phone_and_what_to_do() {
        let reasons = [
            Wait::Busy,
            Wait::DoneToday,
            Wait::LowBattery(9),
            Wait::NoRoom("Not enough room.".into()),
        ];
        for wait in reasons {
            let words = wait.words("Pixel 8");
            assert!(words.starts_with("Pixel 8 "), "{words}");
            assert!(
                words.contains("Back up now") || words.contains("room"),
                "{words}"
            );
        }
    }
}
