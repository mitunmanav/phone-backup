//! The phone, with the fake phone in place of adb. Most of `phone` talks to adb and a real device
//! and is tested by the `on_phone` tests; this file holds what works through `Device` alone.
//!
//! Keeping the phone awake during a job: "stay awake while charging" is turned on for the job and
//! put back after it, also after a crash or an unplug.

use crate::common::{FakePhone, folder};
use phone_backup::phone::{
    AWAKE_REFUSED, MAY_LOCK, awake_for_job, awake_left_on, awake_marked, charging, stay_awake,
};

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

// The helper's line protocol, replayed from tests/it/data/helper-protocol against the PC's
// stand-in for the helper. The helper's own JVM tests replay the same files against its
// protocol code, so the stand-in and the helper cannot drift apart unnoticed.
mod helper_protocol {
    use crate::common::{Personal, serve};
    use serde_json::Value;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpStream;
    use std::path::Path;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    /// One transcript line, with the line number it is on.
    type Line = (usize, Value);

    fn transcripts() -> Vec<(String, Vec<Line>)> {
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/it/data/helper-protocol");
        let mut files: Vec<_> = std::fs::read_dir(&folder)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|e| e == "jsonl"))
            .collect();
        files.sort();
        files
            .into_iter()
            .map(|path| {
                let name = path.file_name().unwrap().to_string_lossy().into_owned();
                let lines = std::fs::read_to_string(&path)
                    .unwrap()
                    .lines()
                    .enumerate()
                    .filter(|(_, text)| !text.trim().is_empty())
                    .map(|(n, text)| {
                        let line = serde_json::from_str(text)
                            .unwrap_or_else(|e| panic!("{name} line {}: {e}", n + 1));
                        (n + 1, line)
                    })
                    .collect();
                (name, lines)
            })
            .collect()
    }

    /// Plays one transcript against the stand-in. Err names the line it differs at.
    fn replay(name: &str, lines: &[Line]) -> Result<(), String> {
        let (header, rest) = lines.split_first().ok_or(format!("{name} is empty"))?;
        let phone = header
            .1
            .get("phone")
            .ok_or(format!("{name}: no phone first"))?;
        let (personal, token, proof) = Personal::from_transcript(phone);
        let port = serve(
            Arc::new(Mutex::new(personal)),
            Box::new(|_| None),
            &token,
            &proof,
        );
        let socket = TcpStream::connect(("127.0.0.1", port)).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let mut answers = BufReader::new(socket.try_clone().unwrap());
        let mut out = socket;
        for (n, line) in rest {
            let at = format!("{name} line {n}");
            if let Some(sent) = line.get("send") {
                let text = sent
                    .as_str()
                    .map_or_else(|| sent.to_string(), str::to_string);
                // A helper that has closed may refuse the write; the next read says so.
                let _ = out.write_all(format!("{text}\n").as_bytes());
            } else if let Some(want) = line.get("get") {
                let mut got = String::new();
                answers
                    .read_line(&mut got)
                    .map_err(|e| format!("{at}: no answer, wanted {want}: {e}"))?;
                if got.is_empty() {
                    return Err(format!("{at}: closed, wanted {want}"));
                }
                let got: Value =
                    serde_json::from_str(&got).map_err(|e| format!("{at}: {e} in {got:?}"))?;
                if &got != want {
                    return Err(format!("{at}: wanted {want}, got {got}"));
                }
            } else if line.get("closed").is_some() {
                let mut more = String::new();
                match answers.read_line(&mut more) {
                    Ok(0) => {}
                    Ok(_) => return Err(format!("{at}: wanted it closed, got {more}")),
                    Err(e) => return Err(format!("{at}: still open: {e}")),
                }
            } else {
                return Err(format!("{at}: not a transcript line"));
            }
        }
        Ok(())
    }

    #[test]
    fn the_stand_in_answers_every_transcript_as_written() {
        let all = transcripts();
        assert!(all.len() >= 5, "only {} transcripts found", all.len());
        for (name, lines) in all {
            replay(&name, &lines).unwrap_or_else(|why| panic!("{why}"));
        }
    }

    #[test]
    fn a_changed_answer_fails_the_replay() {
        let (name, mut lines) = transcripts()
            .into_iter()
            .find(|(name, _)| name == "hello.jsonl")
            .unwrap();
        let at = lines
            .iter()
            .position(|(_, l)| l.get("get").is_some())
            .unwrap();
        lines[at].1["get"]["proto"] = 2.into();
        let why = replay(&name, &lines).unwrap_err();
        assert!(why.starts_with("hello.jsonl line 3:"), "{why}");
    }
}

#[test]
fn whether_a_charger_powers_the_phone_is_read_from_its_battery() {
    let phone = FakePhone::new();
    assert_eq!(charging(&phone), None);

    phone.set_charging(true);
    assert_eq!(charging(&phone), Some(true));
    phone.set_charging(false);
    assert_eq!(charging(&phone), Some(false));
}

#[test]
fn a_phone_on_a_charger_is_kept_awake_with_nothing_to_warn_of() {
    let marks = folder();
    let phone = FakePhone::new();
    phone.set_stay_on(Some(0));
    phone.set_charging(true);

    let (awake, warning) = awake_for_job(&phone, marks.path());

    assert!(awake.is_some());
    assert_eq!(warning, None);
    assert_eq!(phone.stay_on(), Some(7));
}

#[test]
fn a_phone_not_charging_is_warned_that_it_may_lock() {
    let marks = folder();
    let phone = FakePhone::new();
    phone.set_stay_on(Some(0));
    phone.set_charging(false);

    let (awake, warning) = awake_for_job(&phone, marks.path());

    assert!(awake.is_some());
    assert_eq!(warning, Some(MAY_LOCK));
}

#[test]
fn a_keep_awake_setting_the_phone_refused_is_said_not_dropped() {
    let marks = folder();
    let phone = FakePhone::new();
    phone.set_stay_on(Some(0));
    phone.set_charging(true);
    phone.refuse_stay_on();

    let (awake, warning) = awake_for_job(&phone, marks.path());

    assert_eq!(warning, Some(AWAKE_REFUSED));
    drop(awake);
    assert_eq!(phone.stay_on(), Some(0));
    assert!(!awake_marked(marks.path()));
}
