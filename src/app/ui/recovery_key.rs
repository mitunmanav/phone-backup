//! The dialog that shows a new recovery key once, and the printable page it can save.

use crate::*;

/// Shows a new recovery key once, with Copy and a printable page. It has no Cancel: True only
/// once Done is pressed, which needs the "I have kept it" tick.
pub(super) fn recovery_dialog(
    ctx: &egui::Context,
    t: &Tokens,
    name: &str,
    key: &str,
    kept: &mut bool,
) -> bool {
    let muted = |s: &str| RichText::new(s).color(t.muted);
    // Why the key could not be copied or the printable page saved, kept while this dialog is
    // open.
    let failed = egui::Id::unique("recovery page not saved");
    let done = must_confirm(ctx, "Keep your recovery key", "Done", *kept, |ui| {
        ui.label("If the password is ever forgotten, this key opens the backup instead. It is shown only now.");
        ui.add_space(8.0);
        ui.label(RichText::new(key).monospace().size(18.0).color(t.ink));
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            copy_button(ui, t, "Copy", |ctx| {
                let copied = crate::clip::copy_secret(ctx, key);
                ctx.data_mut(|d| {
                    d.remove::<String>(failed);
                    if !copied {
                        // Never copied the ordinary way: Windows would keep it in its history.
                        d.insert_temp(failed, COPY_FAILED.to_string());
                    }
                });
                copied
            });
            if quiet(ui, t, "Save printable page…", true).clicked() {
                let file_name = format!("Phone Backup recovery key - {name}.html");
                let page = zeroize::Zeroizing::new(recovery_page(name, key));
                let ctx = ui.ctx().clone();
                crate::jobs::ask_path(
                    ui.ctx(),
                    move || {
                        rfd::FileDialog::new()
                            .set_file_name(file_name)
                            .add_filter("Web page", &["html"])
                            .save_file()
                    },
                    move |picked| {
                        let file = match picked {
                            crate::jobs::Picked::Chosen(file) => file,
                            crate::jobs::Picked::Nothing => return,
                            #[cfg(any(target_os = "linux", test))]
                            crate::jobs::Picked::NoDialog => {
                                let why = crate::jobs::NO_FILE_DIALOG.to_string();
                                ctx.data_mut(|d| d.insert_temp(failed, why));
                                return;
                            }
                        };
                        match disk::write_private(&file, page.as_bytes()) {
                            Ok(()) => {
                                ctx.data_mut(|d| d.remove::<String>(failed));
                                let _ = phone::start_alone(phone::explorer().arg(&file));
                            }
                            Err(e) => {
                                let why = format!(
                                    "Could not save {}: {e}. Choose another folder, or use Copy instead.",
                                    file.display()
                                );
                                ctx.data_mut(|d| d.insert_temp(failed, why));
                            }
                        }
                    },
                );
            }
        });
        if let Some(e) = ui.data(|d| d.get_temp::<String>(failed)) {
            ui.label(RichText::new(e).color(t.error));
        }
        ui.label(muted("Keep it away from this computer: printed, or in a password manager. Anyone with this key can open the backup."));
        ui.add_space(6.0);
        ui.checkbox(kept, "I have kept the recovery key somewhere safe.");
    });
    if done {
        ctx.data_mut(|d| d.remove::<String>(failed));
    }
    done
}

/// Why the recovery key could not be copied. On Windows another program holds the clipboard
/// open; on Linux the clipboard could not be reached, as on a desktop without one for this app.
const COPY_FAILED: &str = phone_backup::by_system!(
    "Could not copy the key: another program is using the clipboard. Try Copy again, or use Save printable page.",
    "Could not copy the key: the clipboard could not be reached. Try Copy again, or use Save printable page."
);

/// A page to print with the backup's name and its recovery key.
fn recovery_page(name: &str, key: &str) -> String {
    let esc = |s: &str| {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
    };
    format!(
        "<!doctype html>\n<html lang=\"en\"><head><meta charset=\"utf-8\"><title>Recovery key</title>\n<style>body{{font:16px/1.5 system-ui,sans-serif;max-width:40em;margin:3em auto;padding:0 1em;color:#111}}code{{display:block;font:24px/1.4 monospace;letter-spacing:.05em;margin:1em 0;padding:.6em;border:2px solid #111;text-align:center}}</style></head>\n<body><h1>Phone Backup recovery key</h1>\n<p>Backup: <strong>{}</strong></p>\n<code>{}</code>\n<p>If the password of this backup is forgotten, choose <em>Use the recovery key</em> when Phone Backup asks for it, and type this key. Then choose a new password.</p>\n<p>Anyone with this key can open the backup. Keep this page somewhere safe, away from the computer that holds the backup, and delete the file once it is printed.</p>\n</body></html>\n",
        esc(name),
        esc(key)
    )
}

#[cfg(test)]
mod tests {
    #[cfg(target_os = "linux")]
    #[test]
    fn linux_says_the_clipboard_could_not_be_reached_not_that_a_program_holds_it() {
        assert!(super::COPY_FAILED.contains("could not be reached"));
        assert!(super::COPY_FAILED.contains("Save printable page"));
    }

    #[test]
    fn recovery_page_holds_the_key_and_escapes_the_name() {
        let page = super::recovery_page("Mum's <phone>", "ABCD-EFGH");
        assert!(page.contains("<code>ABCD-EFGH</code>"));
        assert!(page.contains("Mum's &lt;phone&gt;"));
        assert!(page.starts_with("<!doctype html>\n"));
    }
}
