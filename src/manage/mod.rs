//! Phone manager: the phone's files and apps from this computer, on a live phone over USB
//! debugging or Wi-Fi. Only shared storage and SD cards are changed, never an app's own data.

mod apps;
mod files;

pub use apps::{
    AppInfo, INSTALLABLE, NO_CACHE_CLEARING, install, list_apps, never_touch, open_settings,
    save_apk, set_on, uninstall,
};
pub use files::{
    Copied, Item, Tree, check_name, copy_to_pc, copy_to_phone, dates, delete, move_into,
    new_folder, rename,
};
