//! What a backup on plug-in needs to know before it starts: the phone's backup folder, the
//! choices it backs up with, and whether the backup drive has room for what is new since that
//! folder's last backup.

use crate::backup::{NextFolder, Pick, next_folder_state};
use crate::disk::space_on;
use crate::estimate::{Held, Room, held_apps, held_files, new_apps, new_since, room};
use crate::phone::Device;
use std::path::{Path, PathBuf};

/// Why a backup by itself waits for the user: `folder` may be another phone's.
pub fn in_doubt(folder: &Path) -> String {
    format!(
        "The backup in {} may be another phone's: this phone's serial number is shared by many phones, and the folder shows no phone ID that settles it.",
        folder.display()
    )
}

/// The phone's backup folder, the choices its backup uses and the room left after it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Look {
    pub root: PathBuf,
    pub pick: Pick,
    pub room: Room,
}

impl Look {
    /// The backup drive's folder that holds the phone's backup folder.
    pub fn dest(&self) -> &Path {
        self.root.parent().unwrap_or(&self.root)
    }
}

/// Looks at `phone` (of model `model`) before a backup on plug-in. Its backup folder is looked
/// for in each of `dests` in turn, and the first one that `pick_for` gives choices for wins:
/// only a phone chosen to back itself up, so backed up once already, has them. None when no
/// folder is chosen. `sizes` reads the phone's files (path in its storage, size) and apps size,
/// as `backup::read_sizes` gives them, told whether files are wanted; it is asked only when
/// files or apps are wanted, and when they cannot be read the room is not known, and the backup
/// itself still checks the room for each file. Nothing is written.
pub fn look(
    phone: &dyn Device,
    model: &str,
    dests: &[PathBuf],
    pick_for: impl Fn(&Path) -> Option<Pick>,
    sizes: impl FnOnce(bool) -> Result<(Vec<(String, u64)>, u64), String>,
) -> Result<Option<Look>, String> {
    let mut chosen = None;
    for dest in dests {
        match next_folder_state(phone, model, dest)? {
            NextFolder::Found(root) => {
                if let Some(pick) = pick_for(&root) {
                    chosen = Some((dest, root, pick));
                    break;
                }
            }
            NextFolder::Unsure(folder) if pick_for(&folder).is_some() => {
                return Err(in_doubt(&folder));
            }
            NextFolder::None | NextFolder::Unsure(_) => {}
        }
    }
    let Some((dest, root, pick)) = chosen else {
        return Ok(None);
    };
    let files_on = pick.saves_files();
    let apps_on = pick.apps;
    let files_held = if files_on {
        held_files(&root)
    } else {
        Ok(Held::new())
    };
    let apps_held = if apps_on { held_apps(&root) } else { Ok(0) };
    let read = if files_on || apps_on {
        sizes(files_on)
    } else {
        Ok((Vec::new(), 0))
    };
    let room = match (read, files_held, apps_held) {
        (Ok((list, apps)), Ok(held), Ok(apps_held)) => {
            let files = if files_on {
                new_since(&list, &held, &pick).bytes
            } else {
                0
            };
            let apps = if apps_on {
                new_apps(apps, apps_held)
            } else {
                0
            };
            room(files.saturating_add(apps), space_on(dest))
        }
        _ => Room::Unknown,
    };
    Ok(Some(Look { root, pick, room }))
}
