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

/// The line under a finished backup's title. A report that could not be saved is never claimed.
pub(super) fn done_note(problems: usize, report_saved: bool) -> &'static str {
    match (problems, report_saved) {
        (0, true) => "No errors. Report saved.",
        (0, false) => "No errors.",
        _ => "The top of the page says which.",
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
        phone_backup::words::part_of(done, total)
    } else if stopped {
        "Not copied".into()
    } else {
        "Waiting".into()
    }
}

/// What a tile of files or apps says once its backup ended, and whether all of it is in the
/// backup. `moved` is the bytes copied and to copy, when the backup told them; `on_phone` what the
/// phone holds, when known; `failed`, whether any file failed; `copied`, whether any was copied.
pub(super) fn file_outcome(
    moved: Option<(u64, u64)>,
    on_phone: Option<u64>,
    failed: bool,
    copied: bool,
) -> (String, bool) {
    let nothing_new = match on_phone {
        Some(0) => "None found",
        Some(_) => "Up to date",
        None => "Nothing new",
    };
    match moved {
        Some((_, 0)) => (nothing_new.into(), true),
        Some((done, total)) => (tile_progress(done, total, true), done >= total),
        None if failed => ("Some not copied".into(), false),
        None if !copied => (nothing_new.into(), true),
        None => ("Copied".into(), true),
    }
}

/// What a tile of personal data says once the backup is done with it, and whether all of it is
/// in the backup.
pub(super) fn settled_outcome(settled: backup::Settled) -> (&'static str, bool) {
    match settled.kept {
        Kept::Saved if settled.gap => ("May miss some", false),
        // Read whole each time, so it is saved also when nothing in it is new.
        Kept::Saved => ("Saved", true),
        Kept::Partly => ("Partly saved", false),
        Kept::Refused | Kept::NotSaved => ("Not saved", false),
    }
}

/// True when something may be missing from a backup in which nothing failed.
pub(super) fn has_gaps(done: &[Summary]) -> bool {
    done.iter().any(|s| !s.gaps.is_empty())
}

/// Whether the share of a job is counted in bytes or in files.
#[derive(Clone, Copy, PartialEq, Eq)]
enum By {
    Bytes,
    Files,
}

/// The time left of a running job, learned only from progress seen to move. A move is the share
/// growing; a big file holding the share still never makes the time left grow. Between moves it
/// counts down, and after a wait much longer than the moves before it hides until the next move.
#[derive(Default)]
pub(crate) struct Pace {
    by: Option<By>,
    started: Option<Instant>,
    start_share: f64,
    /// The share at the last move, or at the start before any move. As f64: in a backup of
    /// hundreds of GB, small files are less than an f32 can tell apart.
    share: f64,
    moved_at: Option<Instant>,
    moves: u32,
    longest_wait: Duration,
    paused_at: Option<Instant>,
    paused: Duration,
}

impl Pace {
    /// Starts the record anew for the next phase, keeping any pause under way.
    pub(crate) fn reset(&mut self) {
        self.by = None;
        self.started = None;
        self.start_share = 0.0;
        self.share = 0.0;
        self.moved_at = None;
        self.moves = 0;
        self.longest_wait = Duration::ZERO;
    }

    /// A new job: no record and no pause.
    pub(crate) fn clear(&mut self) {
        *self = Pace::default();
    }

    pub(crate) fn pause(&mut self, now: Instant) {
        if self.paused_at.is_none() {
            self.paused_at = Some(now);
        }
    }

    pub(crate) fn resume(&mut self, now: Instant) {
        if let Some(at) = self.paused_at.take() {
            self.paused = self
                .paused
                .saturating_add(now.saturating_duration_since(at));
        }
    }

    fn clock(&self, now: Instant) -> Instant {
        let now = self.paused_at.map_or(now, |at| at.min(now));
        now.checked_sub(self.paused).unwrap_or(now)
    }

    fn share(tiles: Option<([u64; 6], [u64; 6])>, fraction: Option<f32>) -> Option<(By, f64)> {
        let bytes = tiles.and_then(|(done, total)| {
            let sum = |t: &[u64]| t.iter().copied().sum::<phone_backup::disk::Bytes>().0;
            let (done, total) = (sum(&done[..]), sum(&total[..]));
            (total > 0).then(|| done as f64 / total as f64)
        });
        // More done than counted at the start (files that grew) is all done, not a negative wait.
        bytes
            .map(|f| (By::Bytes, f.min(1.0)))
            .or_else(|| fraction.map(|f| (By::Files, f64::from(f).min(1.0))))
    }

    /// Records the share now reported, if any. A change of source starts the record anew; a
    /// share that grew counts as a move.
    pub(crate) fn see(
        &mut self,
        tiles: Option<([u64; 6], [u64; 6])>,
        fraction: Option<f32>,
        now: Instant,
    ) {
        let Some((by, share)) = Self::share(tiles, fraction) else {
            return;
        };
        let now = self.clock(now);
        if self.by != Some(by) {
            self.reset();
            self.by = Some(by);
            self.started = Some(now);
            self.start_share = share;
            self.share = share;
            return;
        }
        if share > self.share {
            if let Some(at) = self.moved_at {
                let wait = now.saturating_duration_since(at);
                self.longest_wait = self.longest_wait.max(wait);
            }
            self.share = share;
            self.moved_at = Some(now);
            self.moves = self.moves.saturating_add(1);
        }
    }

    fn seconds(&self, now: Instant) -> Option<u64> {
        let started = self.started?;
        if self.moves < 2 {
            return None;
        }
        let moved = self.moved_at?;
        if moved.saturating_duration_since(started) <= Duration::from_secs(5) {
            return None;
        }
        let now = self.clock(now);
        let idle = now.saturating_duration_since(moved);
        if idle > self.longest_wait.saturating_mul(3) && idle >= Duration::from_secs(20) {
            return None;
        }
        let done = self.share - self.start_share;
        if done <= 0.0 {
            return None;
        }
        let elapsed = moved.saturating_duration_since(started).as_secs_f64();
        let at_move = elapsed * (1.0 - self.share) / done;
        Some((at_move - idle.as_secs_f64()).max(0.0).round() as u64)
    }

    /// The time left, or None until the share has moved twice more than five seconds on, or
    /// after a stall much longer than the waits between moves before it.
    pub(crate) fn left(&self, now: Instant) -> Option<String> {
        self.seconds(now).map(time_left)
    }

    #[cfg(test)]
    pub(crate) fn is_paused(&self) -> bool {
        self.paused_at.is_some()
    }

    #[cfg(test)]
    pub(crate) fn age(&mut self, by: Duration) {
        if let Some(started) = &mut self.started {
            *started = started.checked_sub(by).unwrap_or(*started);
        }
        if let Some(at) = &mut self.moved_at {
            *at = at.checked_sub(by).unwrap_or(*at);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finished_backup_does_not_claim_the_report_was_saved_when_it_was_not() {
        let notes = [done_note(0, false), done_note(2, false)];

        assert_eq!(notes, ["No errors.", "The top of the page says which."]);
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
            gaps: vec![],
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
        let sizes = Measured {
            files: Some(vec![("DCIM/a.jpg".to_string(), 10)].into()),
            apps: 5,
        };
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
        let empty = Measured {
            files: Some(Arc::default()),
            apps: 0,
        };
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
        assert_eq!(
            tile_progress(270_000_000, 331_000_000, false),
            "270 of 331 MB"
        );
        assert_eq!(
            tile_progress(900_000_000, 12_000_000_000, true),
            "0.9 of 12.0 GB"
        );
    }

    fn at(base: Instant, secs: f64) -> Instant {
        base + Duration::from_secs_f64(secs)
    }

    fn files(pace: &mut Pace, t: Instant, share: f32) {
        pace.see(None, Some(share), t);
    }

    #[test]
    fn time_left_goes_by_bytes_when_known() {
        let base = Instant::now();
        let mut pace = Pace::default();
        let total = [100, 0, 0, 0, 0, 0];
        pace.see(Some(([0; 6], total)), Some(0.98), at(base, 0.0));
        pace.see(
            Some(([10, 0, 0, 0, 0, 0], total)),
            Some(0.985),
            at(base, 10.0),
        );
        pace.see(
            Some(([20, 0, 0, 0, 0, 0], total)),
            Some(0.99),
            at(base, 20.0),
        );

        assert_eq!(pace.seconds(at(base, 20.0)), Some(80));
        assert_eq!(
            pace.left(at(base, 20.0)).as_deref(),
            Some("about 2 min left")
        );
    }

    #[test]
    fn time_left_falls_back_to_file_count() {
        for tiles in [None, Some(([0; 6], [0; 6]))] {
            let base = Instant::now();
            let mut pace = Pace::default();
            pace.see(tiles, Some(0.0), at(base, 0.0));
            pace.see(tiles, Some(0.1), at(base, 10.0));
            pace.see(tiles, Some(0.2), at(base, 20.0));
            assert_eq!(pace.seconds(at(base, 20.0)), Some(80));
        }
    }

    #[test]
    fn more_done_than_counted_is_all_done_not_negative() {
        let base = Instant::now();
        let mut pace = Pace::default();
        let total = [100, 0, 0, 0, 0, 0];
        pace.see(Some(([0; 6], total)), None, at(base, 0.0));
        pace.see(Some(([50, 0, 0, 0, 0, 0], total)), None, at(base, 10.0));
        pace.see(Some(([300, 0, 0, 0, 0, 0], total)), None, at(base, 20.0));
        assert_eq!(pace.seconds(at(base, 20.0)), Some(0));
        assert_eq!(
            pace.left(at(base, 20.0)).as_deref(),
            Some("less than a minute left")
        );

        let mut grew = Pace::default();
        files(&mut grew, at(base, 0.0), 0.5);
        files(&mut grew, at(base, 10.0), 0.7);
        files(&mut grew, at(base, 20.0), 1.2);
        assert_eq!(grew.seconds(at(base, 20.0)), Some(0));
        assert_eq!(
            grew.left(at(base, 20.0)).as_deref(),
            Some("less than a minute left")
        );
    }

    #[test]
    fn small_files_count_as_moves_in_a_backup_of_hundreds_of_gigabytes() {
        let base = Instant::now();
        let mut pace = Pace::default();
        let half = 128 << 30;
        for n in 0..3 {
            let done = [half + n * 4096, 0, 0, 0, 0, 0];
            let total = [2 * half, 0, 0, 0, 0, 0];
            pace.see(Some((done, total)), None, at(base, n as f64 * 10.0));
        }

        assert_eq!(pace.moves, 2);
    }

    #[test]
    fn nothing_shows_at_share_zero() {
        let base = Instant::now();
        let mut pace = Pace::default();
        files(&mut pace, at(base, 0.0), 0.0);
        files(&mut pace, at(base, 30.0), 0.0);

        assert_eq!(pace.seconds(at(base, 60.0)), None);
    }

    #[test]
    fn one_move_alone_shows_nothing() {
        let base = Instant::now();
        let mut pace = Pace::default();
        files(&mut pace, at(base, 0.0), 0.0);
        files(&mut pace, at(base, 10.0), 0.1);

        assert_eq!(pace.seconds(at(base, 20.0)), None);
    }

    #[test]
    fn two_moves_within_five_seconds_show_nothing() {
        let base = Instant::now();
        let mut pace = Pace::default();
        files(&mut pace, at(base, 0.0), 0.0);
        files(&mut pace, at(base, 2.0), 0.05);
        files(&mut pace, at(base, 4.0), 0.1);

        assert_eq!(pace.seconds(at(base, 20.0)), None);
    }

    #[test]
    fn steady_progress_is_right_within_a_tenth_and_falls_between_moves() {
        let base = Instant::now();
        let mut pace = Pace::default();
        files(&mut pace, at(base, 0.0), 0.0);
        files(&mut pace, at(base, 10.0), 0.1);
        files(&mut pace, at(base, 20.0), 0.2);

        let s = pace.seconds(at(base, 20.0)).unwrap() as f64;
        assert!((s - 80.0).abs() <= 8.0, "{s}");
        let later = pace.seconds(at(base, 30.0)).unwrap();
        let later2 = pace.seconds(at(base, 40.0)).unwrap();
        assert!(later < 80 && later2 < later, "{later} {later2}");
    }

    #[test]
    fn a_phase_that_starts_at_forty_percent_does_not_count_it_as_speed() {
        let base = Instant::now();
        let mut pace = Pace::default();
        files(&mut pace, at(base, 0.0), 0.4);
        files(&mut pace, at(base, 30.0), 0.45);
        files(&mut pace, at(base, 60.0), 0.5);

        let s = pace.seconds(at(base, 60.0)).unwrap() as f64;
        assert!((s - 300.0).abs() <= 30.0, "{s}");
    }

    #[test]
    fn a_big_file_after_small_ones_never_grows_then_hides_and_returns() {
        let base = Instant::now();
        let mut pace = Pace::default();
        files(&mut pace, at(base, 0.0), 0.0);
        files(&mut pace, at(base, 10.0), 0.1);
        files(&mut pace, at(base, 20.0), 0.2);

        let mut prev = pace.seconds(at(base, 20.0)).unwrap();
        assert_eq!(prev, 80);
        for secs in [21.0, 30.0, 40.0, 50.0] {
            let now = pace.seconds(at(base, secs)).unwrap();
            assert!(now <= prev, "grows at {secs}: {now} > {prev}");
            prev = now;
        }
        assert_eq!(pace.seconds(at(base, 51.0)), None);

        files(&mut pace, at(base, 60.0), 0.25);
        assert_eq!(pace.seconds(at(base, 60.0)), Some(180));
    }

    #[test]
    fn a_slow_phone_keeps_its_time_left_between_moves() {
        let base = Instant::now();
        let mut pace = Pace::default();
        files(&mut pace, at(base, 0.0), 0.0);
        files(&mut pace, at(base, 30.0), 0.1);
        files(&mut pace, at(base, 90.0), 0.2);

        assert_eq!(pace.seconds(at(base, 90.0)), Some(360));
        assert_eq!(pace.seconds(at(base, 190.0)), Some(260));
        assert_eq!(pace.seconds(at(base, 270.0)), Some(180));
        assert_eq!(pace.seconds(at(base, 271.0)), None);
    }

    #[test]
    fn a_pause_in_the_middle_changes_neither_the_time_left_nor_the_wait() {
        let base = Instant::now();
        let mut plain = Pace::default();
        files(&mut plain, at(base, 0.0), 0.0);
        files(&mut plain, at(base, 10.0), 0.1);
        files(&mut plain, at(base, 20.0), 0.2);

        let mut paused = Pace::default();
        files(&mut paused, at(base, 0.0), 0.0);
        files(&mut paused, at(base, 10.0), 0.1);
        paused.pause(at(base, 15.0));
        paused.resume(at(base, 115.0));
        files(&mut paused, at(base, 120.0), 0.2);

        assert_eq!(
            paused.seconds(at(base, 120.0)),
            plain.seconds(at(base, 20.0))
        );
        assert_eq!(paused.seconds(at(base, 120.0)), Some(80));
        assert_eq!(paused.seconds(at(base, 151.0)), None);
    }

    #[test]
    fn a_move_during_a_pause_does_not_count_the_pause_as_work() {
        let base = Instant::now();
        let mut pace = Pace::default();
        files(&mut pace, at(base, 0.0), 0.0);
        files(&mut pace, at(base, 10.0), 0.1);
        pace.pause(at(base, 15.0));
        files(&mut pace, at(base, 50.0), 0.2);
        pace.resume(at(base, 115.0));

        assert_eq!(pace.seconds(at(base, 115.0)), Some(60));
        assert_eq!(
            pace.left(at(base, 115.0)).as_deref(),
            Some("less than a minute left")
        );
        assert_eq!(pace.seconds(at(base, 134.0)), Some(41));
        assert_eq!(pace.seconds(at(base, 136.0)), None);
    }

    #[test]
    fn two_pauses_between_moves_are_left_out_of_the_wait() {
        let base = Instant::now();
        let mut pace = Pace::default();
        files(&mut pace, at(base, 0.0), 0.0);
        files(&mut pace, at(base, 10.0), 0.1);
        pace.pause(at(base, 12.0));
        pace.resume(at(base, 112.0));
        pace.pause(at(base, 115.0));
        pace.resume(at(base, 215.0));
        files(&mut pace, at(base, 220.0), 0.2);

        assert_eq!(pace.seconds(at(base, 220.0)), Some(80));
        assert_eq!(pace.seconds(at(base, 251.0)), None);
    }

    #[test]
    fn a_switch_from_files_to_bytes_starts_the_record_anew() {
        let base = Instant::now();
        let mut pace = Pace::default();
        let total = [100, 0, 0, 0, 0, 0];
        files(&mut pace, at(base, 0.0), 0.0);
        files(&mut pace, at(base, 10.0), 0.1);
        files(&mut pace, at(base, 20.0), 0.2);
        assert_eq!(pace.seconds(at(base, 20.0)), Some(80));

        pace.see(
            Some(([10, 0, 0, 0, 0, 0], total)),
            Some(0.2),
            at(base, 25.0),
        );
        assert_eq!(pace.seconds(at(base, 25.0)), None);
        pace.see(
            Some(([20, 0, 0, 0, 0, 0], total)),
            Some(0.3),
            at(base, 30.0),
        );
        assert_eq!(pace.seconds(at(base, 30.0)), None);
        pace.see(
            Some(([30, 0, 0, 0, 0, 0], total)),
            Some(0.4),
            at(base, 45.0),
        );
        assert_eq!(pace.seconds(at(base, 45.0)), Some(70));
    }
}
