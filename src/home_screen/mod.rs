//! Home screen: where each app, folder and widget sat on the phone's home screen, saved with a
//! backup, shown as a map, and put back after a restore by a step-by-step guide or, on phones
//! that allow it, by the app arranging the icons itself while the user watches.

mod arrange;
mod fit;
mod guide;
mod layout;
mod own_backup;
mod picture;
mod profile;
mod put_back;
mod read;
mod screen;

pub use arrange::{Arranged, Stopped, arrange};
pub use fit::{Fitted, LeftOut, fit, placed_by_touch};
pub use guide::{Step, guide, progress};
pub use layout::{FILE, Grid, Item, Kind, Layout, Place, home_app_name, saved};
pub use own_backup::{find_own_backups, own_backup_line, saved_note};
pub use picture::{Picture, pictures, save_pictures};
pub use put_back::{PHONE_FOLDER, put_back, put_pictures};
pub use read::{NO_HOME_APP, Read, read_home_screen};

/// A package name as Android writes one: letters, digits, dots and underscores, with a dot in
/// it. Anything else from the phone is not used in a shell line.
fn plain_package(p: &str) -> bool {
    p.contains('.')
        && p.len() <= 200
        && p.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_')
}
