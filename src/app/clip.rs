//! Putting a secret on the clipboard without Windows keeping a copy of it.

/// Copies `text`, a recovery key, to the clipboard. On Windows it is marked so the clipboard
/// history (Win+V) and the cloud clipboard leave it out, as password managers do; elsewhere, or
/// if that fails, it is copied the ordinary way.
pub(crate) fn copy_secret(ctx: &eframe::egui::Context, text: &str) {
    #[cfg(windows)]
    if windows::copy_unkept(text) {
        return;
    }
    ctx.copy_text(text.to_string());
}

/// The clipboard formats that ask Windows and clipboard tools not to keep a copy.
#[cfg_attr(not(windows), allow(dead_code))]
const UNKEPT: [(&str, u32); 3] = [
    ("ExcludeClipboardContentFromMonitorProcessing", 0),
    ("CanIncludeInClipboardHistory", 0),
    ("CanUploadToCloudClipboard", 0),
];

#[cfg(windows)]
mod windows {
    use super::UNKEPT;
    use windows_sys::Win32::Foundation::GlobalFree;
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
    };
    use windows_sys::Win32::System::Memory::{
        GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock,
    };

    const CF_UNICODETEXT: u32 = 13;

    /// True once `text` is on the clipboard with every mark in `UNKEPT`.
    pub(super) fn copy_unkept(text: &str) -> bool {
        let wide: Vec<u16> = text.encode_utf16().chain([0]).collect();
        let bytes: Vec<u8> = wide.iter().flat_map(|u| u.to_le_bytes()).collect();
        // SAFETY: the clipboard is opened for this window-less thread and always closed again
        // below; nothing else is touched while it is open.
        if unsafe { OpenClipboard(std::ptr::null_mut()) } == 0 {
            return false;
        }
        // SAFETY: the clipboard is open.
        let put = unsafe { EmptyClipboard() } != 0
            && put(CF_UNICODETEXT, &bytes)
            && UNKEPT.iter().all(|(name, value)| {
                let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
                // SAFETY: `name` is a NUL-ended UTF-16 string that outlives the call.
                let format = unsafe { RegisterClipboardFormatW(name.as_ptr()) };
                format != 0 && put(format, &value.to_le_bytes())
            });
        if !put {
            // SAFETY: the clipboard is still open; half a copy is not left on it.
            unsafe { EmptyClipboard() };
        }
        // SAFETY: opened above.
        unsafe { CloseClipboard() };
        put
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

    #[test]
    fn the_secret_is_marked_for_history_and_the_cloud_clipboard() {
        let names: Vec<&str> = UNKEPT.iter().map(|(n, _)| *n).collect();
        assert!(names.contains(&"CanIncludeInClipboardHistory"));
        assert!(names.contains(&"CanUploadToCloudClipboard"));
        assert!(names.contains(&"ExcludeClipboardContentFromMonitorProcessing"));
        assert!(UNKEPT.iter().all(|(_, v)| *v == 0));
    }
}
