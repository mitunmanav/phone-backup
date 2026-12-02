//! Running a long job off the window thread: progress messages, stop and pause, and parallel work.

use crate::backup::Summary;
use crate::phone::Phone;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

/// Set by the Stop button; the running adb command is killed and the backup ends.
pub static STOP: AtomicBool = AtomicBool::new(false);

pub fn stopped() -> bool {
    STOP.load(Ordering::Relaxed)
}

/// Set by the Pause button: copying waits before its next batch until this is cleared.
pub static PAUSE: AtomicBool = AtomicBool::new(false);

/// Waits while paused; true when the job was stopped, before or during the wait.
pub fn hold() -> bool {
    while PAUSE.load(Ordering::Relaxed) && !stopped() {
        std::thread::sleep(Duration::from_millis(200));
    }
    stopped()
}

/// Runs `work` on every item across a few threads and returns the results in item order.
/// `tick` runs on the calling thread about 20 times a second with how many items are done, so
/// progress can be shown by code that is not thread-safe. Four threads at most: more gain little
/// on one disk, and a spinning disk slows down when many files are read at once.
pub fn par_map<T: Sync, R: Send>(
    items: &[T],
    work: impl Fn(&T) -> R + Sync,
    tick: &mut dyn FnMut(usize),
) -> Vec<R> {
    let threads = std::thread::available_parallelism()
        .map_or(2, |n| n.get())
        .clamp(1, 4)
        .min(items.len().max(1));
    let (next, done) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let mut out: Vec<Option<R>> = std::iter::repeat_with(|| None).take(items.len()).collect();
    std::thread::scope(|s| {
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                s.spawn(|| {
                    let mut mine = Vec::new();
                    loop {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        let Some(item) = items.get(i) else { break };
                        mine.push((i, work(item)));
                        done.fetch_add(1, Ordering::Relaxed);
                    }
                    mine
                })
            })
            .collect();
        let mut nap = Duration::from_millis(1);
        while !workers.iter().all(|w| w.is_finished()) {
            tick(done.load(Ordering::Relaxed));
            std::thread::sleep(nap);
            nap = (nap * 2).min(Duration::from_millis(50));
        }
        for w in workers {
            // A panic in `work` is passed on, as it would be without threads.
            for (i, r) in w.join().unwrap_or_else(|e| std::panic::resume_unwind(e)) {
                out[i] = Some(r);
            }
        }
    });
    tick(items.len());
    out.into_iter().flatten().collect()
}

pub const STOPPED: &str =
    "You stopped the backup. Files copied so far are kept; press Try again to continue.";

/// The error of a job that stopped to ask for the backup's password (`Msg::Locked`).
pub const LOCKED: &str = "This backup has a password. Enter it to continue.";

/// What the backup reports back to the window while it runs.
pub enum Msg {
    Status(String),
    Progress {
        done: usize,
        total: usize,
        now: String,
    },
    /// A backup's bytes copied and to copy, for each of `KINDS` and then apps.
    Tiles([u64; 6], [u64; 6]),
    Phones(Vec<Phone>),
    Wifi(Result<String, String>),
    /// The download of adb ended.
    GotAdb(Result<(), String>),
    /// What the update check found: a newer version, or None for up to date.
    Update(Result<Option<String>, String>),
    /// The phone report was saved and opened, or why it was not.
    PhoneReport(Result<(), String>),
    Done(Result<Vec<Summary>, String>),
    /// What `backup::read_sizes` found on the phone with this serial.
    Sizes(String, Vec<(String, u64)>, u64),
    /// A restore or transfer ended: what it did and how many files and apps failed, or why it stopped.
    Restored(Result<(String, usize), String>),
    /// The backup folder checked and what the check found.
    Verified(PathBuf, Result<String, String>),
    /// An export ended: its folder, and what it made or why it stopped.
    Exported(PathBuf, Result<String, String>),
    /// A phone-to-phone check: the source phone's serial, its backup folder and the files and
    /// apps of this run, once backed up.
    Transferred(
        Option<(String, PathBuf, HashSet<PathBuf>)>,
        Result<String, String>,
    ),
    /// A copy between backups, or a delete, ended.
    Tidied(Result<String, String>),
    /// Sizes of backup folders, in bytes.
    FolderSizes(Vec<(PathBuf, u64)>),
    /// The job needs this backup's password first.
    Locked(PathBuf),
}

/// Keeps Windows from sleeping while this thread runs a job; `false` lets it sleep again.
#[cfg_attr(not(windows), allow(unused_variables))]
pub fn keep_awake(on: bool) {
    // SAFETY: only sets a flag for the calling thread; no pointers involved.
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Power::*;
        SetThreadExecutionState(if on {
            ES_CONTINUOUS | ES_SYSTEM_REQUIRED
        } else {
            ES_CONTINUOUS
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn par_map_keeps_order_and_counts_to_the_end() {
        let items: Vec<u32> = (0..1000).collect();
        let mut last = 0;
        let out = par_map(&items, |n| n * 2, &mut |done| last = done);
        assert_eq!(out, items.iter().map(|n| n * 2).collect::<Vec<_>>());
        assert_eq!(last, 1000);
        assert!(par_map(&[] as &[u32], |n| *n, &mut |_| {}).is_empty());
    }

    #[test]
    #[should_panic(expected = "item 7 is bad")]
    fn par_map_passes_on_a_panic_in_the_work() {
        let items: Vec<u32> = (0..20).collect();
        par_map(
            &items,
            |n| {
                assert!(*n != 7, "item 7 is bad");
                *n
            },
            &mut |_| {},
        );
    }
}
