//! The phone, with the fake phone in place of adb. Most of `phone` talks to adb and a real device
//! and is tested by the `on_phone` tests; this file holds what works through `Device` alone.
//!
//! Keeping the phone awake during a job: "stay awake while charging" is turned on for the job and
//! put back after it, also after a crash or an unplug.

use crate::common::{FakePhone, folder};
use phone_backup::phone::{awake_left_on, awake_marked, stay_awake};

#[test]
fn a_job_keeps_the_phone_awake_and_puts_the_setting_back() {
    let marks = folder();
    let phone = FakePhone::new();
    phone.set_stay_on(Some(0));

    let awake = stay_awake(&phone, marks.path());
    assert!(awake.is_some());
    // Awake on every charger: a mains plug, USB and wireless.
    assert_eq!(phone.stay_on(), Some(7));
    drop(awake);

    assert_eq!(phone.stay_on(), Some(0));
    assert!(!awake_marked(marks.path()));
}

#[test]
fn chargers_the_user_already_picked_stay_picked() {
    let marks = folder();
    let phone = FakePhone::new();
    // The dock.
    phone.set_stay_on(Some(8));

    let awake = stay_awake(&phone, marks.path());
    assert_eq!(phone.stay_on(), Some(15));
    drop(awake);

    assert_eq!(phone.stay_on(), Some(8));
}

#[test]
fn a_setting_that_was_not_set_is_not_set_again_after() {
    let marks = folder();
    let phone = FakePhone::new();
    phone.set_stay_on(None);

    let awake = stay_awake(&phone, marks.path());
    assert_eq!(phone.stay_on(), Some(7));
    drop(awake);

    assert_eq!(phone.stay_on(), None);
}

#[test]
fn after_a_crash_the_next_connect_puts_the_setting_back() {
    let marks = folder();
    let phone = FakePhone::new();
    phone.set_stay_on(Some(0));

    // The app ends without the job's clean-up.
    std::mem::forget(stay_awake(&phone, marks.path()));
    assert_eq!(phone.stay_on(), Some(7));
    assert!(awake_marked(marks.path()));

    assert_eq!(awake_left_on(&phone, marks.path()), Some(true));
    assert_eq!(phone.stay_on(), Some(0));
    assert!(!awake_marked(marks.path()));
    // Put back once: the next connect has nothing to do.
    assert_eq!(awake_left_on(&phone, marks.path()), None);
}

#[test]
fn a_job_after_a_crash_puts_back_the_setting_from_before_the_crash() {
    let marks = folder();
    let phone = FakePhone::new();
    phone.set_stay_on(Some(2));
    std::mem::forget(stay_awake(&phone, marks.path()));

    // The next job finds the setting on, but the mark knows what it was.
    drop(stay_awake(&phone, marks.path()));

    assert_eq!(phone.stay_on(), Some(2));
    assert!(!awake_marked(marks.path()));
}

#[test]
fn after_an_unplug_the_next_connect_puts_the_setting_back() {
    let marks = folder();
    let phone = FakePhone::new();
    phone.set_stay_on(Some(0));
    let awake = stay_awake(&phone, marks.path());

    phone.unplug();
    drop(awake);
    assert!(awake_marked(marks.path()));

    phone.plug_in();
    assert_eq!(awake_left_on(&phone, marks.path()), Some(true));
    assert_eq!(phone.stay_on(), Some(0));
}

#[test]
fn a_phone_that_does_not_answer_is_left_alone_and_gets_no_mark() {
    let marks = folder();
    let phone = FakePhone::new();
    phone.set_stay_on(Some(0));
    phone.unplug();

    assert!(stay_awake(&phone, marks.path()).is_none());

    phone.plug_in();
    assert_eq!(phone.stay_on(), Some(0));
    assert!(!awake_marked(marks.path()));
}

#[test]
fn a_wifi_job_cut_short_is_put_back_when_the_phone_comes_back_by_usb() {
    let marks = folder();
    let on_wifi = FakePhone::on_wifi();
    on_wifi.set_stay_on(Some(0));
    std::mem::forget(stay_awake(&on_wifi, marks.path()));
    assert_eq!(on_wifi.stay_on(), Some(7));

    let by_usb = on_wifi.joined_as("R58M123ABC");
    assert_eq!(awake_left_on(&by_usb, marks.path()), Some(true));
    assert_eq!(by_usb.stay_on(), Some(0));
    assert!(!awake_marked(marks.path()));
}
