//! Putting a secret on the clipboard without Windows, or a Linux clipboard manager, keeping a
//! copy of it, and taking it off again.

use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

/// Copies `text`, a recovery key, to the clipboard. On Windows it is marked so the clipboard
/// history (Win+V) and the cloud clipboard leave it out, as password managers do, and taken off
/// again after [`KEEP_FOR`] or when the app closes (see [`clear_secret_when_due`]). On Linux it
/// carries the mark KDE's Klipper and GNOME's clipboard tools read for the same
/// (`x-kde-passwordManagerHint`), and is taken off in the same way. False when it could not be copied so: the key is then not
/// copied the ordinary way, where a clipboard history would keep it, and the caller says the copy
/// failed. Elsewhere it is copied the ordinary way.
pub(crate) fn copy_secret(ctx: &eframe::egui::Context, text: &str) -> bool {
    #[cfg(windows)]
    {
        let _ = ctx;
        let (copied, sequence) = windows::copy_unkept(text);
        if let Some(sequence) = sequence {
            *COPIED.lock().unwrap_or_else(PoisonError::into_inner) =
                Some((sequence, Instant::now()));
        }
        copied
    }
    #[cfg(target_os = "linux")]
    {
        let _ = ctx;
        let copied = linux::copy_unkept(text);
        if copied {
            // Linux has no sequence number: `linux` keeps a hash of the key to compare instead.
            *COPIED.lock().unwrap_or_else(PoisonError::into_inner) = Some((0, Instant::now()));
        }
        copied
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        ctx.copy_text(text.to_string());
        true
    }
}

/// How long a copied recovery key stays on the clipboard.
const KEEP_FOR: Duration = Duration::from_secs(60);

/// How long to wait before trying again to take a copied key off the clipboard.
const CLEAR_RETRY: Duration = Duration::from_secs(1);

/// The clipboard's sequence number just after a recovery key was copied, and when. Windows
/// counts every change of the clipboard, so the same number means it still holds the key. On
/// Linux the number is unused: what the clipboard holds is compared with the key instead.
static COPIED: Mutex<Option<(u32, Instant)>> = Mutex::new(None);

/// What to do with a key copied at `at`, now: take it off, or look again after the time left.
#[derive(Debug, PartialEq)]
enum Next {
    Clear(u32),
    Wait(Duration),
}

fn next((sequence, at): (u32, Instant), now: Instant) -> Next {
    match KEEP_FOR.checked_sub(now.saturating_duration_since(at)) {
        Some(left) if !left.is_zero() => Next::Wait(left),
        _ => Next::Clear(sequence),
    }
}

/// Takes a copied recovery key off the clipboard once [`KEEP_FOR`] has passed, and otherwise
/// asks for a frame then. Called from `logic`, which runs before every frame and, while the
/// window is minimized, when that frame is due.
pub(crate) fn clear_secret_when_due(ctx: &eframe::egui::Context) {
    let mut copied = COPIED.lock().unwrap_or_else(PoisonError::into_inner);
    match copied.map(|c| next(c, Instant::now())) {
        None => {}
        Some(Next::Wait(left)) => ctx.request_repaint_after(left),
        Some(Next::Clear(_)) => {
            if let Some(wait) = clear_due(&mut copied, clear_if_still) {
                ctx.request_repaint_after(wait);
            }
        }
    }
}

/// Clears the copied key now that its time is up. A clear that failed leaves the key noted, to
/// try again; returns how long to wait before then, or None when there is nothing left to clear.
fn clear_due(
    copied: &mut Option<(u32, Instant)>,
    clear: impl FnOnce(u32) -> bool,
) -> Option<Duration> {
    let (sequence, _) = (*copied)?;
    if clear(sequence) {
        *copied = None;
        None
    } else {
        Some(CLEAR_RETRY)
    }
}

/// A recovery key copied at `at`, as `copy_secret` notes it, for tests: with a sequence number
/// no clipboard reaches, so taking it off leaves the real clipboard alone.
#[cfg(test)]
pub(crate) fn copied_at(at: Instant) {
    *COPIED.lock().unwrap_or_else(PoisonError::into_inner) = Some((u32::MAX, at));
}

/// Whether a copied recovery key is still to be taken off the clipboard.
#[cfg(test)]
pub(crate) fn secret_waiting() -> bool {
    COPIED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .is_some()
}

/// Takes a copied recovery key off the clipboard now, as the app closes.
pub(crate) fn clear_secret_now() {
    let mut copied = COPIED.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((sequence, _)) = *copied
        && clear_if_still(sequence)
    {
        *copied = None;
    }
}

/// Empties the clipboard when it still holds what it held at `sequence` (on Linux: the copied
/// key itself): anything copied since is kept. True when the key is gone or was already
/// replaced; false when it still holds it and could not be emptied, so it needs trying again.
#[cfg(windows)]
fn clear_if_still(sequence: u32) -> bool {
    windows::clear_if_still(sequence)
}

#[cfg(target_os = "linux")]
fn clear_if_still(_sequence: u32) -> bool {
    linux::clear_if_still()
}

#[cfg(not(any(windows, target_os = "linux")))]
fn clear_if_still(_sequence: u32) -> bool {
    true
}

/// The sequence number to track for a key just copied, from what was read on reopening the
/// clipboard: only when it still holds the key.
#[cfg_attr(not(windows), allow(dead_code))]
fn copied_sequence(still: Option<(u32, bool)>) -> Option<u32> {
    match still {
        Some((sequence, true)) => Some(sequence),
        _ => None,
    }
}

/// True when `now`, the text on the clipboard, is the key whose SHA-256 is `kept`. Only the hash
/// is kept, so the key itself is not held in memory for the minute it waits.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn still_the_key(kept: &[u8], now: Option<&str>) -> bool {
    use sha2::{Digest, Sha256};
    now.is_some_and(|text| Sha256::digest(text.as_bytes()).as_slice() == kept)
}

/// On the open clipboard: empties it with `empty` when `now`, its sequence number, is still
/// `kept`. True when it was emptied, or already changed by something copied since.
#[cfg_attr(not(windows), allow(dead_code))]
fn empty_if_still(kept: u32, now: u32, empty: impl FnOnce() -> bool) -> bool {
    now != kept || empty()
}

#[cfg(target_os = "linux")]
mod linux {
    use arboard::{Clipboard, SetExtLinux};
    use std::sync::Mutex;

    /// Kept for as long as the app runs: on Linux the copy is served by the program that made
    /// it, for as long as it holds the clipboard. None until it is reached.
    static CLIPBOARD: Mutex<Option<Clipboard>> = Mutex::new(None);

    /// The SHA-256 of the key last copied, until it is taken off the clipboard.
    static KEPT: Mutex<Option<Vec<u8>>> = Mutex::new(None);

    /// True once `text` is on the clipboard with the mark that keeps it out of histories.
    pub(super) fn copy_unkept(text: &str) -> bool {
        let mut slot = CLIPBOARD.lock().unwrap_or_else(|e| e.into_inner());
        let Some(clipboard) = super::held(&mut slot, || Clipboard::new().ok()) else {
            return false;
        };
        let copied = clipboard
            .set()
            .exclude_from_history()
            .text(text.to_string())
            .is_ok();
        if !copied {
            // Its link to the desktop may be broken: the next Copy reaches it afresh.
            *slot = None;
        }
        if copied {
            use sha2::{Digest, Sha256};
            *KEPT.lock().unwrap_or_else(|e| e.into_inner()) =
                Some(Sha256::digest(text.as_bytes()).to_vec());
        }
        copied
    }

    /// Empties the clipboard when it still holds the key last copied; anything copied since is
    /// kept. Touches no clipboard when no key was copied. True when the key is gone or was
    /// already replaced; false when it still holds it and could not be emptied.
    pub(super) fn clear_if_still() -> bool {
        let Some(kept) = KEPT.lock().unwrap_or_else(|e| e.into_inner()).clone() else {
            return true;
        };
        let mut slot = CLIPBOARD.lock().unwrap_or_else(|e| e.into_inner());
        let Some(clipboard) = super::held(&mut slot, || Clipboard::new().ok()) else {
            return false;
        };
        let now = match clipboard.get_text() {
            Ok(text) => Some(text),
            Err(arboard::Error::ContentNotAvailable | arboard::Error::ConversionFailure) => None,
            Err(_) => {
                *slot = None;
                return false;
            }
        };
        if super::still_the_key(&kept, now.as_deref()) && clipboard.clear().is_err() {
            *slot = None;
            return false;
        }
        *KEPT.lock().unwrap_or_else(|e| e.into_inner()) = None;
        true
    }
}

/// What `slot` holds, made with `make` when it holds nothing yet: a clipboard that could not be
/// reached before is asked for again, not given up on until the app closes.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn held<T>(slot: &mut Option<T>, make: impl FnOnce() -> Option<T>) -> Option<&mut T> {
    if slot.is_none() {
        *slot = make();
    }
    slot.as_mut()
}

/// The clipboard formats that ask Windows and clipboard tools not to keep a copy.
#[cfg_attr(not(windows), allow(dead_code))]
const UNKEPT: [(&str, u32); 3] = [
    ("ExcludeClipboardContentFromMonitorProcessing", 0),
    ("CanIncludeInClipboardHistory", 0),
    ("CanUploadToCloudClipboard", 0),
];

/// How many times the clipboard is asked for, and the wait between: another program holding it
/// a moment, as clipboard tools do, is waited for, 20 ms in all: it is asked on the window's
/// thread, which must not freeze.
#[cfg_attr(not(windows), allow(dead_code))]
const OPEN_TRIES: u32 = 3;
#[cfg_attr(not(windows), allow(dead_code))]
const OPEN_WAIT: Duration = Duration::from_millis(10);

/// Opens the clipboard with `open`, trying up to `tries` times `wait` apart, then runs `put` on
/// it and closes it with `close`. Returns what `put` gave, or None when it never opened.
#[cfg_attr(not(windows), allow(dead_code))]
fn on_clipboard<T>(
    tries: u32,
    wait: Duration,
    mut open: impl FnMut() -> bool,
    put: impl FnOnce() -> Option<T>,
    close: impl FnOnce(),
) -> Option<T> {
    for n in 1..=tries {
        if open() {
            let done = put();
            close();
            return done;
        }
        if n < tries {
            std::thread::sleep(wait);
        }
    }
    None
}

#[cfg(windows)]
mod windows {
    use super::{OPEN_TRIES, OPEN_WAIT, UNKEPT, copied_sequence, empty_if_still, on_clipboard};
    use windows_sys::Win32::Foundation::GlobalFree;
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
        OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
    };
    use windows_sys::Win32::System::Memory::{
        GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
    };
    use zeroize::Zeroizing;

    pub(super) const CF_UNICODETEXT: u32 = 13;

    /// True once `text` is on the clipboard with every mark in `UNKEPT`, and the sequence number
    /// read after closing while the clipboard still held `text` (None when it could not be read
    /// again, or another program already replaced it). Its copies made here are wiped when dropped.
    pub(super) fn copy_unkept(text: &str) -> (bool, Option<u32>) {
        let wide = Zeroizing::new(text.encode_utf16().chain([0]).collect::<Vec<u16>>());
        let bytes = Zeroizing::new(
            wide.iter()
                .flat_map(|u| u.to_le_bytes())
                .collect::<Vec<u8>>(),
        );
        let open = || {
            // SAFETY: the clipboard is opened for this window-less thread, and `on_clipboard`
            // always closes it again; nothing else is touched while it is open.
            (unsafe { OpenClipboard(std::ptr::null_mut()) }) != 0
        };
        let close = || {
            // SAFETY: opened above.
            unsafe {
                CloseClipboard();
            }
        };
        let copied = on_clipboard(
            OPEN_TRIES,
            OPEN_WAIT,
            open,
            || {
                // SAFETY: the clipboard is open.
                let put = unsafe { EmptyClipboard() } != 0
                    && put(CF_UNICODETEXT, &bytes)
                    && UNKEPT.iter().all(|(name, value)| {
                        let format = format_of(name);
                        format != 0 && put(format, &value.to_le_bytes())
                    });
                if !put {
                    // SAFETY: the clipboard is still open; half a copy is not left on it.
                    unsafe { EmptyClipboard() };
                    return None;
                }
                Some(())
            },
            close,
        )
        .is_some();
        if !copied {
            return (false, None);
        }
        // Closing the clipboard moves the sequence number on, so it is read once it is open
        // again; only reading it leaves it as it is on close.
        let still = on_clipboard(
            OPEN_TRIES,
            OPEN_WAIT,
            open,
            || Some((sequence(), current_text().is_some_and(|on| on == text))),
            close,
        );
        (true, copied_sequence(still))
    }

    /// The text on the open clipboard, or None when it holds none.
    fn current_text() -> Option<String> {
        // SAFETY: the clipboard is open; the handle belongs to it and is locked only to read.
        unsafe {
            let handle = GetClipboardData(CF_UNICODETEXT);
            if handle.is_null() {
                return None;
            }
            let ptr = GlobalLock(handle).cast::<u16>();
            if ptr.is_null() {
                return None;
            }
            let chars = GlobalSize(handle) / 2;
            let mut len = 0;
            while len < chars && *ptr.add(len) != 0 {
                len += 1;
            }
            let text = String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len));
            GlobalUnlock(handle);
            Some(text)
        }
    }

    /// The clipboard's sequence number: Windows adds one with every change of what it holds.
    pub(super) fn sequence() -> u32 {
        // SAFETY: takes nothing and only reads a counter.
        unsafe { GetClipboardSequenceNumber() }
    }

    /// Empties the clipboard when its sequence number is still `kept`. Checked with the
    /// clipboard open, so nothing can be copied in between.
    pub(super) fn clear_if_still(kept: u32) -> bool {
        if sequence() != kept {
            return true;
        }
        on_clipboard(
            OPEN_TRIES,
            OPEN_WAIT,
            // SAFETY: as in `copy_unkept`.
            || unsafe { OpenClipboard(std::ptr::null_mut()) } != 0,
            // SAFETY: the clipboard is open.
            || {
                Some(empty_if_still(
                    kept,
                    sequence(),
                    || unsafe { EmptyClipboard() } != 0,
                ))
            },
            // SAFETY: opened above.
            || unsafe {
                CloseClipboard();
            },
        )
        .is_some_and(|emptied| emptied)
    }

    /// The clipboard format registered under `name`, or 0 when it could not be.
    pub(super) fn format_of(name: &str) -> u32 {
        let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
        // SAFETY: `name` is a NUL-ended UTF-16 string that outlives the call.
        unsafe { RegisterClipboardFormatW(name.as_ptr()) }
    }

    /// Puts `bytes` on the open clipboard as `format`. The clipboard owns the memory once that
    /// worked; it is freed here when it did not.
    fn put(format: u32, bytes: &[u8]) -> bool {
        // SAFETY: a fresh block of `bytes.len()` bytes, locked only to copy `bytes` into it and
        // handed to the clipboard, or freed, after.
        unsafe {
            let block = GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1));
            if block.is_null() {
                return false;
            }
            let at = GlobalLock(block).cast::<u8>();
            if at.is_null() {
                GlobalFree(block);
                return false;
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), at, bytes.len());
            GlobalUnlock(block);
            if SetClipboardData(format, block).is_null() {
                GlobalFree(block);
                return false;
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn the_secret_is_marked_for_history_and_the_cloud_clipboard() {
        let names: Vec<&str> = UNKEPT.iter().map(|(n, _)| *n).collect();
        assert!(names.contains(&"CanIncludeInClipboardHistory"));
        assert!(names.contains(&"CanUploadToCloudClipboard"));
        assert!(names.contains(&"ExcludeClipboardContentFromMonitorProcessing"));
        assert!(UNKEPT.iter().all(|(_, v)| *v == 0));
    }

    #[test]
    fn only_the_copied_key_itself_is_taken_off_the_clipboard() {
        use sha2::{Digest, Sha256};
        let kept = Sha256::digest(b"ABCD-EFGH").to_vec();

        assert!(still_the_key(&kept, Some("ABCD-EFGH")));
        assert!(!still_the_key(&kept, Some("something copied since")));
        assert!(!still_the_key(&kept, Some("")));
        assert!(!still_the_key(&kept, None));
    }

    #[test]
    fn a_copied_key_is_taken_off_after_a_minute() {
        let at = Instant::now();

        assert_eq!(next((7, at), at), Next::Wait(KEEP_FOR));
        assert_eq!(
            next((7, at), at + Duration::from_secs(59)),
            Next::Wait(Duration::from_secs(1))
        );
        assert_eq!(next((7, at), at + KEEP_FOR), Next::Clear(7));
        assert_eq!(next((7, at), at + 2 * KEEP_FOR), Next::Clear(7));
        assert_eq!(KEEP_FOR, Duration::from_secs(60));
    }

    #[test]
    fn the_clipboard_is_emptied_only_while_it_still_holds_the_key() {
        let emptied = Cell::new(false);
        let empty = || {
            emptied.set(true);
            true
        };

        // Something copied since moved the sequence number on: it is kept, and counts as done.
        assert!(empty_if_still(7, 9, empty));
        assert!(!emptied.get());
        // Still the same copy, and emptying it failed: not done, so it is tried again.
        assert!(!empty_if_still(7, 7, || false));
        assert!(empty_if_still(7, 7, empty));
        assert!(emptied.get());
    }

    #[test]
    fn a_failed_clear_stays_pending_and_is_tried_again() {
        let mut copied = Some((7, Instant::now()));

        assert_eq!(
            clear_due(&mut copied, |sequence| {
                assert_eq!(sequence, 7);
                false
            }),
            Some(CLEAR_RETRY)
        );
        assert_eq!(copied.map(|(sequence, _)| sequence), Some(7));
        assert_eq!(clear_due(&mut copied, |_| true), None);
        assert!(copied.is_none());
        assert_eq!(
            clear_due(&mut copied, |_| panic!("nothing left to clear")),
            None
        );
    }

    #[test]
    fn the_window_waits_for_a_held_clipboard_no_more_than_a_frame() {
        // The clipboard is asked for on the window's thread: a long wait would freeze it.
        const { assert!(OPEN_TRIES >= 3 && OPEN_WAIT.as_millis() * (OPEN_TRIES as u128 - 1) <= 20) };
    }

    #[test]
    fn a_clipboard_held_for_a_moment_is_asked_for_again() {
        let (asked, put, closed) = (Cell::new(0), Cell::new(false), Cell::new(false));

        let copied = on_clipboard(
            OPEN_TRIES,
            Duration::ZERO,
            || {
                asked.set(asked.get() + 1);
                asked.get() > 2
            },
            || {
                put.set(true);
                Some(7)
            },
            || closed.set(true),
        );

        assert_eq!(copied, Some(7));
        assert_eq!(asked.get(), 3);
        assert!(put.get() && closed.get());
    }

    #[test]
    fn the_sequence_is_read_before_the_clipboard_closes() {
        let closed = Cell::new(false);

        let got = on_clipboard(
            1,
            Duration::ZERO,
            || true,
            || {
                assert!(!closed.get());
                Some(9)
            },
            || closed.set(true),
        );

        assert_eq!(got, Some(9));
        assert!(closed.get());
    }

    #[test]
    fn a_clipboard_not_reached_once_is_asked_for_again() {
        let mut slot: Option<&str> = None;

        assert!(held(&mut slot, || None).is_none());
        assert_eq!(
            held(&mut slot, || Some("clipboard")),
            Some(&mut "clipboard")
        );
        assert_eq!(
            held(&mut slot, || panic!("made twice")),
            Some(&mut "clipboard")
        );
    }

    #[test]
    fn a_clipboard_that_never_opens_is_a_failed_copy() {
        let asked = Cell::new(0);

        let copied: Option<bool> = on_clipboard(
            OPEN_TRIES,
            Duration::ZERO,
            || {
                asked.set(asked.get() + 1);
                false
            },
            || panic!("nothing is put on a clipboard that is not open"),
            || panic!("a clipboard that is not open is not closed"),
        );

        assert_eq!(copied, None);
        assert_eq!(asked.get(), OPEN_TRIES);
    }

    #[test]
    fn the_sequence_is_tracked_only_while_the_clipboard_still_holds_the_key() {
        assert_eq!(copied_sequence(Some((9, true))), Some(9));
        assert_eq!(copied_sequence(Some((9, false))), None);
        assert_eq!(copied_sequence(None), None);
    }

    #[cfg(windows)]
    #[test]
    fn a_recovery_key_goes_on_the_clipboard_with_every_mark() {
        use windows_sys::Win32::System::DataExchange::{
            CloseClipboard, EmptyClipboard, IsClipboardFormatAvailable, OpenClipboard,
        };
        // The computer's one real clipboard: another program or a locked screen can hold it, and
        // this test wipes what the user copied. GitHub's computers set CI and always run it.
        if std::env::var_os("CI").is_none() {
            eprintln!("CI is not set: the real clipboard was left alone");
            return;
        }

        let (copied, seq) = windows::copy_unkept("ABCD-EFGH");

        assert!(copied);
        assert_eq!(seq, Some(windows::sequence()));
        let mut formats = vec![windows::CF_UNICODETEXT];
        formats.extend(UNKEPT.iter().map(|(name, _)| windows::format_of(name)));
        // SAFETY: only asks whether each format is there.
        assert!(
            formats
                .iter()
                .all(|f| unsafe { IsClipboardFormatAvailable(*f) } != 0)
        );
        // SAFETY: the clipboard is opened, emptied of the test key and closed again.
        unsafe {
            if OpenClipboard(std::ptr::null_mut()) != 0 {
                EmptyClipboard();
                CloseClipboard();
            }
        }
    }
}
