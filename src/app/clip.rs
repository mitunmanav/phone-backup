//! Putting a secret on the clipboard without Windows, or a Linux clipboard manager, keeping a
//! copy of it.

use std::time::Duration;

/// Copies `text`, a recovery key, to the clipboard. On Windows it is marked so the clipboard
/// history (Win+V) and the cloud clipboard leave it out, as password managers do; on Linux it
/// carries the mark KDE's Klipper and GNOME's clipboard tools read for the same
/// (`x-kde-passwordManagerHint`). False when it could not be copied so: the key is then not
/// copied the ordinary way, where a clipboard history would keep it, and the caller says the copy
/// failed. Elsewhere it is copied the ordinary way.
pub(crate) fn copy_secret(ctx: &eframe::egui::Context, text: &str) -> bool {
    #[cfg(windows)]
    {
        let _ = ctx;
        windows::copy_unkept(text)
    }
    #[cfg(target_os = "linux")]
    {
        let _ = ctx;
        linux::copy_unkept(text)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        ctx.copy_text(text.to_string());
        true
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use arboard::{Clipboard, SetExtLinux};
    use std::sync::{Mutex, OnceLock};

    /// Kept for as long as the app runs: on Linux the copy is served by the program that made
    /// it, for as long as it holds the clipboard.
    static CLIPBOARD: OnceLock<Option<Mutex<Clipboard>>> = OnceLock::new();

    /// True once `text` is on the clipboard with the mark that keeps it out of histories.
    pub(super) fn copy_unkept(text: &str) -> bool {
        let Some(clipboard) = CLIPBOARD.get_or_init(|| Clipboard::new().ok().map(Mutex::new))
        else {
            return false;
        };
        let mut clipboard = clipboard.lock().unwrap_or_else(|e| e.into_inner());
        clipboard
            .set()
            .exclude_from_history()
            .text(text.to_string())
            .is_ok()
    }
}

/// The clipboard formats that ask Windows and clipboard tools not to keep a copy.
#[cfg_attr(not(windows), allow(dead_code))]
const UNKEPT: [(&str, u32); 3] = [
    ("ExcludeClipboardContentFromMonitorProcessing", 0),
    ("CanIncludeInClipboardHistory", 0),
    ("CanUploadToCloudClipboard", 0),
];

/// How many times the clipboard is asked for, and the wait between: another program holding it
/// a moment, as clipboard tools do, is waited for, about a tenth of a second in all.
#[cfg_attr(not(windows), allow(dead_code))]
const OPEN_TRIES: u32 = 5;
#[cfg_attr(not(windows), allow(dead_code))]
const OPEN_WAIT: Duration = Duration::from_millis(25);

/// Opens the clipboard with `open`, trying up to `tries` times `wait` apart, then runs `put` on
/// it and closes it with `close`. False when it never opened, or `put` failed.
#[cfg_attr(not(windows), allow(dead_code))]
fn on_clipboard(
    tries: u32,
    wait: Duration,
    mut open: impl FnMut() -> bool,
    put: impl FnOnce() -> bool,
    close: impl FnOnce(),
) -> bool {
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
    false
}

#[cfg(windows)]
mod windows {
    use super::{OPEN_TRIES, OPEN_WAIT, UNKEPT, on_clipboard};
    use windows_sys::Win32::Foundation::GlobalFree;
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
    };
    use windows_sys::Win32::System::Memory::{
        GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock,
    };
    use zeroize::Zeroizing;

    pub(super) const CF_UNICODETEXT: u32 = 13;

    /// True once `text` is on the clipboard with every mark in `UNKEPT`. Its copies made here
    /// are wiped when dropped.
    pub(super) fn copy_unkept(text: &str) -> bool {
        let wide = Zeroizing::new(text.encode_utf16().chain([0]).collect::<Vec<u16>>());
        let bytes = Zeroizing::new(
            wide.iter()
                .flat_map(|u| u.to_le_bytes())
                .collect::<Vec<u8>>(),
        );
        on_clipboard(
            OPEN_TRIES,
            OPEN_WAIT,
            // SAFETY: the clipboard is opened for this window-less thread, and `on_clipboard`
            // always closes it again; nothing else is touched while it is open.
            || unsafe { OpenClipboard(std::ptr::null_mut()) } != 0,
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
                }
                put
            },
            // SAFETY: opened above.
            || unsafe {
                CloseClipboard();
            },
        )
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
                true
            },
            || closed.set(true),
        );

        assert!(copied);
        assert_eq!(asked.get(), 3);
        assert!(put.get() && closed.get());
    }

    #[test]
    fn a_clipboard_that_never_opens_is_a_failed_copy() {
        let asked = Cell::new(0);

        let copied = on_clipboard(
            OPEN_TRIES,
            Duration::ZERO,
            || {
                asked.set(asked.get() + 1);
                false
            },
            || panic!("nothing is put on a clipboard that is not open"),
            || panic!("a clipboard that is not open is not closed"),
        );

        assert!(!copied);
        assert_eq!(asked.get(), OPEN_TRIES);
    }

    #[cfg(windows)]
    #[test]
    fn a_recovery_key_goes_on_the_clipboard_with_every_mark() {
        use windows_sys::Win32::System::DataExchange::{
            CloseClipboard, EmptyClipboard, IsClipboardFormatAvailable, OpenClipboard,
        };

        let copied = windows::copy_unkept("ABCD-EFGH");

        assert!(copied);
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
