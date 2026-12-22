//! After a restore, the old home screen goes on the phone as pictures, one per page, in its
//! Pictures folder, so the user can look at it while moving icons; the guide and the arranging
//! are on the Tools page.

use super::layout::{Layout, saved};
use super::picture::pictures;
use crate::disk::write_whole;
use crate::phone::{Device, sh_quote};
use crate::restore::Scratch;
use std::path::{Path, PathBuf};

/// Where the pictures go on the phone.
pub const PHONE_FOLDER: &str = "/sdcard/Pictures/Phone Backup/Home screen";

/// The restore's line about the home screen, and 0 settings refused (the shape the restore's
/// other parts give). Nothing when the backup holds no home screen. With `check`, only says
/// what would happen.
pub fn put_back(phone: &dyn Device, root: &Path, check: bool) -> (String, usize) {
    let Some(layout) = saved(root) else {
        return (String::new(), 0);
    };
    let own = super::own_backup_line(&layout.home_app, &layout.own_backups);
    if layout.items.is_empty() {
        return (own.unwrap_or_default(), 0);
    }
    if check {
        return (
            format!(
                "The old home screen ({}) goes on the phone as pictures, one per page.",
                layout.summary()
            ),
            0,
        );
    }
    let line = match put_pictures(phone, &layout) {
        Ok(n) => format!(
            "Pictures of the old home screen ({}) are on the phone in Pictures > Phone Backup > Home screen, {}. Tools, Home screen shows the steps to put it back, or arranges it for you on phones that allow it.",
            layout.summary(),
            if n == 1 {
                "1 page".to_string()
            } else {
                format!("{n} pages")
            }
        ),
        Err(e) => format!(
            "The pictures of the old home screen could not be put on the phone ({e}). Tools, Home screen still shows them, with the steps to put it back."
        ),
    };
    let lines: Vec<String> = std::iter::once(line).chain(own).collect();
    (lines.join("\n"), 0)
}

/// Puts one picture per page of `layout` in [`PHONE_FOLDER`] and asks the phone to show them in
/// its gallery. How many it put, or Err in words for the user.
pub fn put_pictures(phone: &dyn Device, layout: &Layout) -> Result<usize, String> {
    let pics = pictures(layout)?;
    let mut scratch =
        Scratch::new().map_err(|e| format!("no temporary folder on this computer: {e}"))?;
    let dir = scratch
        .batch()
        .map_err(|e| format!("no temporary folder on this computer: {e}"))?;
    let mut locals: Vec<PathBuf> = Vec::new();
    for pic in &pics {
        let path = dir.join(&pic.name);
        write_whole(&path, &pic.png).map_err(|e| format!("{}: {e}", path.display()))?;
        locals.push(path);
    }
    phone.shell_to_end(&format!("mkdir -p {}", sh_quote(PHONE_FOLDER)))?;
    phone.push(&locals, &format!("{PHONE_FOLDER}/"))?;
    // Android 10 and older index a pushed picture only when told to.
    let scan: Vec<String> = pics
        .iter()
        .map(|p| {
            format!(
                "am broadcast -a android.intent.action.MEDIA_SCANNER_SCAN_FILE -d {} >/dev/null 2>&1",
                sh_quote(&format!("file://{PHONE_FOLDER}/{}", p.name))
            )
        })
        .collect();
    let _ = phone.shell_to_end(&scan.join("; "));
    Ok(pics.len())
}
