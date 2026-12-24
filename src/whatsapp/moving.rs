//! What a restore says when WhatsApp's chat backup goes back onto a phone. Copying the file is
//! only half of it: WhatsApp itself puts the chats back, the first time it is set up there.

use super::find::{App, Lock};

/// True when `remote`, a phone path a restore copies, is a chat backup in `folder`.
fn in_folder(remote: &str, folder: &str) -> bool {
    remote
        .strip_prefix("/sdcard/")
        .or_else(|| remote.strip_prefix("/storage/emulated/0/"))
        .and_then(|path| path.strip_prefix(folder))
        .and_then(|rest| rest.strip_prefix("/Databases/"))
        .is_some_and(|name| Lock::of(name).is_some())
}

/// Each app whose chat backup is among `remotes`, and whether it is in the folder used before
/// Android 11, in the order of `App::ALL`.
fn places_among<'a>(remotes: impl IntoIterator<Item = &'a str>) -> Vec<(App, bool)> {
    let remotes: Vec<&str> = remotes.into_iter().collect();
    App::ALL
        .into_iter()
        .filter_map(|app| {
            let mut new = false;
            let mut old = false;
            for remote in &remotes {
                if in_folder(remote, app.folder()) {
                    new = true;
                }
                if in_folder(remote, app.old_folder()) {
                    old = true;
                }
            }
            (new || old).then_some((app, old && !new))
        })
        .collect()
}

/// The apps whose chat backup is among `remotes`, the phone paths a restore copies, in the
/// order of `App::ALL`.
pub fn apps_among<'a>(remotes: impl IntoIterator<Item = &'a str>) -> Vec<App> {
    places_among(remotes)
        .into_iter()
        .map(|(app, _)| app)
        .collect()
}

/// The apps whose chat backup among `remotes` is in the folder used before Android 11.
pub fn old_place_among<'a>(remotes: impl IntoIterator<Item = &'a str>) -> Vec<App> {
    places_among(remotes)
        .into_iter()
        .filter_map(|(app, old)| old.then_some(app))
        .collect()
}

/// One sentence for each app whose backup goes back to the folder used before Android 11.
fn move_old(old: &[App]) -> String {
    let lines: Vec<String> = old
        .iter()
        .map(|app| {
            let into = app
                .folder()
                .rsplit_once('/')
                .map_or(app.folder(), |(parent, _)| parent);
            format!(
                "On a phone with Android 11 or newer, before installing {}, move the {} folder \
                 into {into}, making that folder if it is not there.",
                app.name(),
                app.old_folder(),
            )
        })
        .collect();
    if lines.is_empty() {
        String::new()
    } else {
        format!(" {}", lines.join(" "))
    }
}

/// The words for a restore check, when `apps` is not empty. `old` are the apps whose backup
/// goes back to the folder used before Android 11.
pub fn before_restore(apps: &[App], old: &[App]) -> Option<String> {
    let (names, one) = said(apps)?;
    let (it_is, it, it_has) = if one {
        ("it is", "it", "it has")
    } else {
        ("they are", "them", "they have")
    };
    Some(format!(
        "{} among these files. WhatsApp puts the chats back itself the first time it is set up \
         on the phone, so restore first, then install {names}, verify your number and tap \
         Restore. If {it_is} set up on the phone already, remove {it} before the restore, which \
         deletes the chats {it_has} now.{}",
        backups(&names, one),
        move_old(old)
    ))
}

/// The words for a finished restore, when `apps` is not empty. `old` are the apps whose
/// backup goes back to the folder used before Android 11.
pub fn after_restore(apps: &[App], old: &[App]) -> Option<String> {
    let (names, one) = said(apps)?;
    let (it, them, it_has) = if one {
        ("it", "it", "it has")
    } else {
        ("each", "them", "they have")
    };
    Some(format!(
        "{} on the phone now. To get the chats back, install {names}, verify your number and \
         tap Restore when {it} offers the backup; an end-to-end encrypted backup asks for your \
         64-digit key. If {names} {was} set up on the phone already, remove {them}, restore \
         again, then install {them}; removing deletes the chats {it_has} now.{}",
        backups(&names, one),
        move_old(old),
        was = if one { "was" } else { "were" }
    ))
}

fn said(apps: &[App]) -> Option<(String, bool)> {
    if apps.is_empty() {
        return None;
    }
    let names: Vec<&str> = apps.iter().map(|a| a.name()).collect();
    Some((names.join(" and "), apps.len() == 1))
}

fn backups(names: &str, one: bool) -> String {
    if one {
        format!("The {names} chat backup is")
    } else {
        format!("The {names} chat backups are")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_chat_database_counts_not_photos_or_voice_notes() {
        let remotes = [
            "/sdcard/Android/media/com.whatsapp/WhatsApp/Media/WhatsApp Images/IMG-1.jpg",
            "/storage/emulated/0/Android/media/com.whatsapp.w4b/WhatsApp Business/Databases/msgstore.db.crypt15",
            "/sdcard/DCIM/Camera/IMG_0042.jpg",
        ];

        assert_eq!(apps_among(remotes), [App::Business]);
        assert!(
            apps_among(["/sdcard/Android/media/com.whatsapp/WhatsApp/Media/a.opus"]).is_empty()
        );
    }

    #[test]
    fn the_old_whatsapp_folder_counts_and_another_folder_named_whatsapp_does_not() {
        assert_eq!(
            apps_among(["/sdcard/WhatsApp/Databases/msgstore.db.crypt15"]),
            [App::WhatsApp]
        );
        assert_eq!(
            apps_among(["/sdcard/WhatsApp Business/Databases/msgstore.db.crypt15"]),
            [App::Business]
        );
        assert_eq!(
            apps_among([
                "/sdcard/Android/media/com.whatsapp.w4b/WhatsApp Business/Databases/msgstore.db.crypt15"
            ]),
            [App::Business]
        );
        assert!(apps_among(["/sdcard/Other/WhatsApp/Databases/msgstore.db.crypt15"]).is_empty());
        assert!(
            apps_among([
                "/sdcard/Other/Android/media/com.whatsapp/WhatsApp/Databases/msgstore.db.crypt15"
            ])
            .is_empty()
        );
    }

    #[test]
    fn an_increment_file_is_not_a_chat_backup_for_restore() {
        assert!(
            apps_among(["/sdcard/WhatsApp/Databases/msgstore-increment-1.db.crypt15"]).is_empty()
        );
        assert!(
            old_place_among(["/sdcard/WhatsApp/Databases/msgstore-increment-1.db.crypt15"])
                .is_empty()
        );
    }

    #[test]
    fn moving_an_old_folder_is_not_said_when_the_android_11_place_also_has_the_backup() {
        let old = "/sdcard/WhatsApp/Databases/msgstore.db.crypt15";
        let new = "/sdcard/Android/media/com.whatsapp/WhatsApp/Databases/msgstore.db.crypt15";

        assert_eq!(apps_among([old, new]), [App::WhatsApp]);
        assert!(old_place_among([old, new]).is_empty());
        assert_eq!(old_place_among([old]), [App::WhatsApp]);
        let said = after_restore(&[App::WhatsApp], &old_place_among([old, new])).unwrap();
        assert!(!said.contains("move the"), "{said}");
    }

    #[test]
    fn the_steps_name_the_app_and_warn_before_a_reinstall() {
        let before = before_restore(&[App::WhatsApp], &[]).unwrap();
        assert!(before.starts_with("The WhatsApp chat backup is among these files."));
        assert!(before.contains("restore first, then install WhatsApp"));
        assert!(
            before.ends_with("remove it before the restore, which deletes the chats it has now.")
        );

        let after = after_restore(&[App::WhatsApp, App::Business], &[]).unwrap();
        assert!(
            after.starts_with(
                "The WhatsApp and WhatsApp Business chat backups are on the phone now."
            )
        );
        assert!(after.contains("64-digit key"));
        assert!(after.contains("If WhatsApp and WhatsApp Business were set up"));
    }

    #[test]
    fn a_backup_from_the_old_place_says_which_folder_to_move_before_installing() {
        let before = before_restore(
            &[App::WhatsApp, App::Business],
            &[App::WhatsApp, App::Business],
        )
        .unwrap();
        assert!(before.contains(
            "On a phone with Android 11 or newer, before installing WhatsApp, move the WhatsApp folder into Android/media/com.whatsapp, making that folder if it is not there."
        ));
        assert!(before.contains(
            "before installing WhatsApp Business, move the WhatsApp Business folder into Android/media/com.whatsapp.w4b, making that folder if it is not there."
        ));
        let after = after_restore(&[App::WhatsApp], &[App::WhatsApp]).unwrap();
        assert!(after.contains(
            "before installing WhatsApp, move the WhatsApp folder into Android/media/com.whatsapp, making that folder if it is not there."
        ));
        let new_place = after_restore(&[App::WhatsApp], &[]).unwrap();
        assert!(!new_place.contains("move the"), "{new_place}");
    }

    #[test]
    fn nothing_is_said_without_a_chat_backup() {
        assert_eq!(before_restore(&[], &[]), None);
        assert_eq!(after_restore(&[], &[]), None);
    }
}
