//! What a restore says when WhatsApp's chat backup goes back onto a phone. Copying the file is
//! only half of it: WhatsApp itself puts the chats back, the first time it is set up there.

use super::find::App;

/// The apps whose chat backup is among `remotes`, the phone paths a restore copies, in the
/// order of `App::ALL`.
pub fn apps_among<'a>(remotes: impl IntoIterator<Item = &'a str>) -> Vec<App> {
    let remotes: Vec<&str> = remotes.into_iter().collect();
    App::ALL
        .into_iter()
        .filter(|app| {
            let databases = format!("/{}/Databases/msgstore", app.folder());
            remotes.iter().any(|r| r.contains(&databases))
        })
        .collect()
}

/// The words for a restore check, when `apps` is not empty.
pub fn before_restore(apps: &[App]) -> Option<String> {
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
         deletes the chats {it_has} now.",
        backups(&names, one)
    ))
}

/// The words for a finished restore, when `apps` is not empty.
pub fn after_restore(apps: &[App]) -> Option<String> {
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
         again, then install {them}; removing deletes the chats {it_has} now.",
        backups(&names, one),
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
    fn the_steps_name_the_app_and_warn_before_a_reinstall() {
        let before = before_restore(&[App::WhatsApp]).unwrap();
        assert!(before.starts_with("The WhatsApp chat backup is among these files."));
        assert!(before.contains("restore first, then install WhatsApp"));
        assert!(
            before.ends_with("remove it before the restore, which deletes the chats it has now.")
        );

        let after = after_restore(&[App::WhatsApp, App::Business]).unwrap();
        assert!(
            after.starts_with(
                "The WhatsApp and WhatsApp Business chat backups are on the phone now."
            )
        );
        assert!(after.contains("64-digit key"));
        assert!(after.contains("If WhatsApp and WhatsApp Business were set up"));
    }

    #[test]
    fn nothing_is_said_without_a_chat_backup() {
        assert_eq!(before_restore(&[]), None);
        assert_eq!(after_restore(&[]), None);
    }
}
