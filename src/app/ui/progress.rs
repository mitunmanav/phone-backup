//! What a running or finished job says: its two lines, the tiles' words, problems counted and
//! the time left.

use crate::*;

/// The two lines a running job shows: its step, and under it the step's own second line (one
/// after a line break, such as what to tap on the phone), else the file being copied, else a
/// reminder.
pub(crate) fn running_words(status: &str, now: &str) -> (String, String) {
    if let Some((title, note)) = status.split_once('\n') {
        return (title.to_string(), note.to_string());
    }
    let note = match now.rsplit(['/', '\\']).next() {
        Some(file) if !file.is_empty() => file.to_string(),
        _ => "Keep the phone plugged in and unlocked.".into(),
    };
    (status.to_string(), note)
}

/// Files that could not be copied, what the phone refused to give, and what else went wrong.
pub(crate) fn problems(done: &[Summary]) -> usize {
    done.iter()
        .map(|s| {
            s.errors.len() + s.data.iter().filter(|d| d.1 != Kept::Saved).count() + s.problems.len()
        })
        .sum()
}

fn plural(n: usize, word: &str) -> String {
    if n == 1 {
        word.into()
    } else {
        format!("{word}s")
    }
}

/// A finished job's title when `n` things went wrong.
pub(crate) fn finished_with(n: usize) -> String {
    format!("Finished with {n} {}", plural(n, "problem"))
}

/// The line under a finished backup's title: where its `problems` are listed. A report that
/// could not be saved is never pointed to: the one there is from an earlier backup.
pub(super) fn done_note(problems: usize, report_saved: bool) -> &'static str {
    match (problems, report_saved) {
        (0, true) => "No errors. Report saved.",
        (0, false) => "No errors.",
        (_, true) => "The list is in the report.",
        (_, false) => "The list is below.",
    }
}

/// What a reading of the phone's sizes leaves: the sizes, or why there are none. A reading
/// beside a job (its Stop cuts the phone's listing short) is dropped without a word; both are
/// read again a little later.
pub(super) fn sizes_reading(
    undisturbed: bool,
    r: Result<Measured, String>,
) -> Result<Measured, Option<String>> {
    match r {
        _ if !undisturbed => Err(None),
        Ok(sizes) => Ok(sizes),
        Err(why) => Err(Some(why)),
    }
}

/// A tile's word while its backup runs, or after it stopped: bytes copied of bytes to copy.
pub(super) fn tile_progress(done: u64, total: u64, stopped: bool) -> String {
    // None on the phone, or all of it already in the backup.
    if total == 0 {
        "Nothing new".into()
    } else if done >= total {
        "Copied".into()
    } else if done > 0 {
        format!("{} of {}", size(done), size(total))
    } else if stopped {
        "Not copied".into()
    } else {
        "Waiting".into()
    }
}

/// The time left: by bytes when a backup reports them, else by the share of files done. None
/// while a step that counts nothing runs (the helper, contacts and messages): the bytes of the
/// files before it would say "less than a minute left" for as long as that step takes.
pub(super) fn time_left_guess(
    tiles: Option<([u64; 6], [u64; 6])>,
    file_fraction: Option<f32>,
    spent: f32,
) -> Option<String> {
    file_fraction?;
    let bytes = tiles.and_then(|(done, total)| {
        let sum = |t: &[u64]| t.iter().copied().sum::<phone_backup::disk::Bytes>().0;
        let (done, total) = (sum(&done[..]), sum(&total[..]));
        (total > 0).then(|| done as f32 / total as f32)
    });
    bytes
        .or(file_fraction)
        // More done than counted at the start (files that grew) is all done, not a negative wait.
        .map(|f| f.min(1.0))
        .filter(|f| *f > 0.0 && spent > 5.0)
        .map(|f| time_left((spent * (1.0 - f) / f) as u64))
}

/// How long [`Speed`] looks back.
const SPEED_WINDOW: Duration = Duration::from_secs(20);

/// How fast a backup copies, from what it copied in the last seconds: steadier than the whole
/// run's average, which the phone's slow first listing would pull down.
#[derive(Default)]
pub(crate) struct Speed(std::collections::VecDeque<(Instant, u64)>);

impl Speed {
    pub(crate) fn clear(&mut self) {
        self.0.clear();
    }

    /// Notes that `bytes` in all were copied by `at`. Fewer than before is a count that started
    /// over, as for the next phone, so the earlier ones are dropped.
    pub(crate) fn note(&mut self, at: Instant, bytes: u64) {
        if self.0.back().is_some_and(|&(_, before)| bytes < before) {
            self.0.clear();
        }
        self.0.push_back((at, bytes));
        while self
            .0
            .front()
            .is_some_and(|&(t, _)| at.duration_since(t) > SPEED_WINDOW)
        {
            self.0.pop_front();
        }
    }

    /// Bytes a second over the notes kept, once they cover three seconds; None before, and
    /// while nothing is copied.
    pub(crate) fn per_second(&self) -> Option<u64> {
        let (&(from, first), &(to, last)) = (self.0.front()?, self.0.back()?);
        let secs = to.duration_since(from).as_secs_f64();
        (secs >= 3.0 && last > first).then(|| ((last - first) as f64 / secs) as u64)
    }
}

/// The time left with the speed after it, as in "About 5 minutes left · 12 MB/s".
pub(super) fn with_speed(left: String, speed: Option<u64>) -> String {
    match speed {
        Some(speed) => format!("{left} · {}/s", size(speed)),
        None => left,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finished_backup_does_not_claim_the_report_was_saved_when_it_was_not() {
        let notes = [done_note(0, false), done_note(2, false)];

        assert_eq!(notes, ["No errors.", "The list is below."]);
    }

    #[test]
    fn counts_copy_errors_and_refused_data_as_problems() {
        let summary = |errors: usize, data| Summary {
            name: "Phone".into(),
            root: PathBuf::new(),
            files: 9,
            copied: 9,
            errors: vec!["x".into(); errors],
            data,
            notes: vec![],
            problems: vec![],
            full: true,
            pick: Pick::default(),
            report_saved: true,
        };
        assert_eq!(problems(&[summary(0, vec![("Contacts", Kept::Saved)])]), 0);
        assert_eq!(
            problems(&[
                summary(
                    2,
                    vec![("Contacts", Kept::Saved), ("Messages", Kept::Refused)]
                ),
                summary(1, vec![]),
            ]),
            4
        );
    }

    #[test]
    fn a_reading_beside_a_job_is_dropped_without_a_word() {
        let sizes = (vec![("DCIM/a.jpg".to_string(), 10)], 5);
        assert_eq!(sizes_reading(false, Ok(sizes)), Err(None));
        assert_eq!(sizes_reading(false, Err("locked".into())), Err(None));
    }

    #[test]
    fn a_reading_the_phone_did_not_finish_keeps_its_reason() {
        assert_eq!(
            sizes_reading(true, Err("locked".into())),
            Err(Some("locked".to_string()))
        );
    }

    #[test]
    fn a_finished_reading_is_kept_even_when_the_phone_is_empty() {
        let empty = (Vec::new(), 0);
        assert_eq!(sizes_reading(true, Ok(empty.clone())), Ok(empty));
    }

    #[test]
    fn a_step_with_a_second_line_shows_it_under_the_first() {
        let (title, note) = running_words(phone_backup::phone::HELPER_INSTALLING, "x/a.jpg");
        assert_eq!(title, "Installing the helper app…");
        assert!(
            note.starts_with("Most phones show nothing. If yours asks, tap Install."),
            "{note}"
        );
        let (title, note) = running_words("Copying 3 of 9 files…", "DCIM/a.jpg");
        assert_eq!(
            (title.as_str(), note.as_str()),
            ("Copying 3 of 9 files…", "a.jpg")
        );
    }

    #[test]
    fn tile_progress_follows_the_backup() {
        assert_eq!(tile_progress(0, 0, false), "Nothing new");
        assert_eq!(tile_progress(0, 5, false), "Waiting");
        assert_eq!(tile_progress(0, 5, true), "Not copied");
        assert_eq!(tile_progress(5, 5, true), "Copied");
        assert!(tile_progress(2_000_000_000, 5_000_000_000, false).contains(" of "));
    }

    #[test]
    fn speed_is_what_was_copied_in_the_last_seconds() {
        let start = Instant::now();
        let mut speed = Speed::default();
        speed.note(start, 0);
        speed.note(start + Duration::from_secs(2), 20_000_000);
        // Two seconds are too few to say.
        assert_eq!(speed.per_second(), None);

        speed.note(start + Duration::from_secs(4), 40_000_000);
        assert_eq!(speed.per_second(), Some(10_000_000));

        // Only the last 20 seconds count: a slow start is forgotten.
        speed.note(start + Duration::from_secs(30), 340_000_000);
        assert_eq!(speed.per_second(), None);
        speed.note(start + Duration::from_secs(34), 420_000_000);
        assert_eq!(speed.per_second(), Some(20_000_000));
    }

    #[test]
    fn a_count_that_starts_over_starts_the_speed_over() {
        let start = Instant::now();
        let mut speed = Speed::default();
        speed.note(start, 0);
        speed.note(start + Duration::from_secs(10), 100_000_000);
        speed.note(start + Duration::from_secs(11), 1_000);

        assert_eq!(speed.per_second(), None);
        assert_eq!(
            with_speed("About 5 minutes left".into(), Some(12_000_000)),
            "About 5 minutes left · 12 MB/s"
        );
        assert_eq!(with_speed("Paused".into(), None), "Paused");
    }

    #[test]
    fn time_left_goes_by_bytes_when_known() {
        // 99 small photos done, one 4 GB video left: 99% of files but about 7% of bytes.
        let done = 99 * 3_000_000;
        let tiles = Some(([done, 0, 0, 0, 0, 0], [done + 4_000_000_000, 0, 0, 0, 0, 0]));
        // The file count alone would say the backup is nearly there.
        assert_eq!(
            time_left_guess(None, Some(0.99), 60.0).as_deref(),
            Some("less than a minute left")
        );
        assert_eq!(
            time_left_guess(tiles, Some(0.99), 60.0).as_deref(),
            Some("about 14 min left")
        );
    }

    #[test]
    fn time_left_falls_back_to_file_count() {
        // MTP backups, restore and verify send no tiles; a zero total means none are known yet.
        for tiles in [None, Some(([0; 6], [0; 6]))] {
            assert_eq!(
                time_left_guess(tiles, Some(0.5), 300.0).as_deref(),
                Some("about 5 min left")
            );
        }
    }

    #[test]
    fn time_left_waits_for_a_real_guess() {
        // No guess at fraction 0, by files or by bytes, and none in the first five seconds.
        assert_eq!(time_left_guess(None, Some(0.0), 60.0), None);
        // Files that grew while copied can count past the total: that is done, not negative.
        assert_eq!(
            time_left_guess(Some(([3_000; 6], [2_000; 6])), Some(0.9), 60.0).as_deref(),
            Some("less than a minute left")
        );
        assert_eq!(
            time_left_guess(Some(([0; 6], [2_000; 6])), None, 60.0),
            None
        );
        assert_eq!(time_left_guess(None, Some(0.5), 5.0), None);
        assert_eq!(
            time_left_guess(Some(([1_000; 6], [2_000; 6])), None, 5.0),
            None
        );
    }
}
