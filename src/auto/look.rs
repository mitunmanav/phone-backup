//! What a backup on plug-in needs to know before it starts: the phone's backup folder, and
//! whether the backup drive has room for what is new since that folder's last backup.

use crate::backup::{Pick, next_folder};
use crate::disk::space_on;
use crate::estimate::{Room, held_files, new_since, room};
use crate::phone::Device;
use std::path::{Path, PathBuf};

/// The phone's backup folder and the room left after a backup into it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Look {
    pub root: PathBuf,
    pub room: Room,
}

/// Looks at `phone` (of model `model`) before a backup on plug-in into `dest`: None before its
/// first backup there, as only a phone backed up once can be chosen. `sizes` reads the phone's
/// files (path in its storage, size); when they cannot be read the room is not known, and the
/// backup itself still checks the room for each file. Nothing is written.
pub fn look(
    phone: &dyn Device,
    model: &str,
    dest: &Path,
    pick: &Pick,
    sizes: impl FnOnce() -> Result<Vec<(String, u64)>, String>,
) -> Result<Option<Look>, String> {
    let Some(root) = next_folder(phone, model, dest)? else {
        return Ok(None);
    };
    let room = match (sizes(), held_files(&root)) {
        (Ok(list), Ok(held)) if pick.files => {
            room(new_since(&list, &held, pick).bytes, space_on(dest))
        }
        (Ok(_), Ok(_)) => room(0, space_on(dest)),
        _ => Room::Unknown,
    };
    Ok(Some(Look { root, room }))
}
