//! Saves WhatsApp chats as web pages that open offline in any browser: one page for each chat
//! and a list of them, inside the backup's exports folder. Pictures WhatsApp kept in the backup
//! show in place.

use super::crypt15::{self, Key};
use super::db::{self, Chat, Line};
use super::find::{App, folder_path, in_backup};
use crate::export::{
    Book, EXPORTS, Said, Thread, html_escape, names, number_key, page, people, read_data, time,
};
use crate::job::JobError;
use crate::{disk, password, store};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path};

/// The name of one chat's page, by its place in the list.
fn page_name(n: usize) -> String {
    format!("chat-{n:04}.html")
}

/// Both folders of the app, the one the chat backup was found in first.
fn folders_for(app: App, primary: &'static str) -> [&'static str; 2] {
    let [new, old] = app.folders();
    if primary == old {
        [old, new]
    } else {
        [new, old]
    }
}

/// What to call a chat: the group's name, the contact's name, or the number.
fn title(chat: &Chat, names: &BTreeMap<String, String>) -> String {
    if let Some(subject) = &chat.subject {
        return subject.clone();
    }
    match chat.number() {
        Some(number) => names
            .get(&number_key(number))
            .cloned()
            .unwrap_or_else(|| format!("+{number}")),
        None if chat.address.ends_with("@lid") => "Someone with a hidden number".into(),
        None if chat.address.is_empty() => "Unknown chat".into(),
        None => chat.address.clone(),
    }
}

/// Who sent a group message: a contact's name, or the phone number with a plus. Words and
/// addresses of other kinds are shown as they are.
fn who(from: &str, names: &BTreeMap<String, String>) -> String {
    if !from.is_empty() && from.bytes().all(|b| b.is_ascii_digit()) {
        names
            .get(&number_key(from))
            .cloned()
            .unwrap_or_else(|| format!("+{from}"))
    } else {
        from.to_string()
    }
}

/// True when `path`, a file's place as WhatsApp's database gives it, names a file below the
/// app's folder: not empty, not absolute and never going up.
fn stays_inside(path: &str) -> bool {
    !path.is_empty()
        && Path::new(path)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
}

/// `path`, from the app's folder, as a link from `exports/<app>/`; None when it would point
/// outside the backup.
fn link(folder: &str, path: &str) -> Option<String> {
    if !stays_inside(path) {
        return None;
    }
    let whole = format!("../../files/{folder}/{path}");
    Some(
        whole
            .bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => {
                    (b as char).to_string()
                }
                _ => format!("%{b:02X}"),
            })
            .collect(),
    )
}

/// One message as HTML. A file WhatsApp kept in the backup is linked, and a picture shown.
fn line_html(
    root: &Path,
    folders: &[&'static str; 2],
    line: &Line,
    group: bool,
    names: &BTreeMap<String, String>,
) -> String {
    let mut body = String::new();
    if group
        && !line.me
        && let Some(from) = &line.from
    {
        let who = who(from, names);
        body += &format!("<b dir=\"auto\">{}</b><br>", html_escape(&who));
    }
    if let Some(media) = &line.media {
        let mut kept = None;
        if let Some(p) = media.path.as_deref().filter(|p| stays_inside(p)) {
            for folder in folders {
                if folder_path(root, folder).join(p).is_file() {
                    kept = link(folder, p).map(|href| (p, href));
                    break;
                }
            }
        }
        body += &match kept {
            Some((_, href)) if matches!(media.kind, "photo" | "sticker") => format!(
                "<a href=\"{href}\"><img src=\"{href}\" alt=\"{}\" loading=\"lazy\" style=\"max-width:100%\"></a><br>",
                media.kind
            ),
            Some((path, href)) => {
                let name = path.rsplit('/').next().unwrap_or(path);
                format!(
                    "<a href=\"{href}\">[{}: {}]</a><br>",
                    media.kind,
                    html_escape(name)
                )
            }
            None => format!("[{}]<br>", media.kind),
        };
    }
    body += &html_escape(&line.text);
    format!(
        "<div class=\"msg{}\"><span class=\"when\">{}</span><div dir=\"auto\">{body}</div></div>\n",
        if line.me { " me" } else { "" },
        html_escape(&time::when_ms(line.ms)),
    )
}

/// The opened chats, the backup's contact names and the app folder they were found in.
struct Opened {
    chats: Vec<Chat>,
    names: BTreeMap<String, String>,
    primary: &'static str,
}

/// The chats of `app` in the backup at `root`, opened with `key` in memory only, newest chat
/// first, with the names the backup's contacts give phone numbers.
fn opened(root: &Path, app: App, key: &Key) -> Result<Opened, JobError> {
    let Some((found, file)) = in_backup(root).into_iter().find(|(c, _)| c.app == app) else {
        return Err(format!(
            "This backup has no {} chat backup. In WhatsApp, open Settings, Chats, Chat backup \
             and tap Back up, then back up the phone here again.",
            app.name()
        )
        .into());
    };
    let [new, old] = app.folders();
    let primary = if file.starts_with(folder_path(root, new)) {
        new
    } else if file.starts_with(folder_path(root, old)) {
        old
    } else {
        new
    };
    if !found.lock.readable() {
        return Err(format!(
            "This {} chat backup is not end-to-end encrypted, so its key stays inside WhatsApp \
             on the phone. In WhatsApp, open Settings, Chats, Chat backup, turn on End-to-end \
             encrypted backup with a 64-digit key, back up, then back up the phone here again.",
            app.name()
        )
        .into());
    }
    let locked = store::read_file(&file).map_err(|e| match JobError::of_io(&e) {
        Some(JobError::Locked) => JobError::Locked,
        _ => format!("Cannot read {}: {e}", file.display()).into(),
    })?;
    let opened = crypt15::open(&locked, key).map_err(|r| r.words())?;
    drop(locked);
    let mut chats = db::read_owned(opened)?;
    // Newest chat first, as WhatsApp lists them.
    chats.sort_by_key(|c| std::cmp::Reverse(c.lines.last().map_or(0, |l| l.ms)));
    let contacts = read_data(root, &root.join("data").join("contacts.txt"))?.unwrap_or_default();
    Ok(Opened {
        chats,
        names: names(&people(&contacts)),
        primary,
    })
}

/// The chats of `app` in the backup at `root`, opened with `key`, for the Read page: newest
/// chat first, each with its messages oldest first. A file WhatsApp kept in the backup opens from
/// its message, and in a group each message says who sent it. Only reads: nothing is written,
/// and the chats stay in memory.
pub fn chats_book(root: &Path, app: App, key: &Key) -> Result<Book, JobError> {
    let Opened {
        chats,
        names,
        primary,
    } = opened(root, app, key)?;
    let _zone = time::hold_zone();
    let folders = folders_for(app, primary);
    let threads = chats
        .iter()
        .filter(|chat| !chat.lines.is_empty())
        .map(|chat| Thread {
            who: title(chat, &names),
            messages: chat
                .lines
                .iter()
                .map(|line| said(root, &folders, line, chat.is_group(), &names))
                .collect(),
        })
        .collect();
    Ok(Book {
        threads,
        contacts: Vec::new(),
        calls: Vec::new(),
        events: Vec::new(),
        note: None,
    })
}

/// One message for the Read page. `folders` are the app's folders in the backup, the chat
/// backup's first.
fn said(
    root: &Path,
    folders: &[&'static str; 2],
    line: &Line,
    group: bool,
    names: &BTreeMap<String, String>,
) -> Said {
    let mut text = String::new();
    if group
        && !line.me
        && let Some(from) = &line.from
    {
        text += &format!("{}: ", who(from, names));
    }
    text += &line.text;
    let files = line
        .media
        .iter()
        .map(|media| {
            let kept = media
                .path
                .as_deref()
                .filter(|p| stays_inside(p))
                .and_then(|p| {
                    folders.iter().find_map(|folder| {
                        store::stored(&folder_path(root, folder).join(p)).map(|at| (p, at))
                    })
                });
            match kept {
                Some((p, at)) => (p.rsplit('/').next().unwrap_or(p).to_string(), Some(at)),
                None => (format!("{} (not in the backup)", media.kind), None),
            }
        })
        .collect();
    Said {
        when: time::when_ms(line.ms),
        me: line.me,
        text,
        files,
    }
}

/// Saves the chats of `app` in the backup at `root` as web pages in `exports/<app>/`, opened
/// with `key`, and says what it saved. Nothing is written unless the chats open.
pub fn save_chats(root: &Path, app: App, key: &Key) -> Result<String, JobError> {
    let out = root.join(EXPORTS).join(app.slug());
    if !disk::no_link_below(root, &out) {
        return Err(format!(
            concat!(
                "Cannot export to {}: ",
                crate::a_link!(),
                " is in its way in the backup folder, so nothing was written."
            ),
            out.display()
        )
        .into());
    }
    let Opened {
        chats,
        names,
        primary,
    } = opened(root, app, key)?;
    let _zone = time::hold_zone();
    let folders = folders_for(app, primary);

    fs::create_dir_all(&out).map_err(|e| format!("Cannot create {}: {e}", out.display()))?;
    let mut list =
        String::from("<table><tr><th>Chat</th><th>Messages</th><th>Last message</th></tr>\n");
    for (n, chat) in chats.iter().enumerate() {
        let name = title(chat, &names);
        let mut body = String::new();
        for line in &chat.lines {
            body += &line_html(root, &folders, line, chat.is_group(), &names);
        }
        let written = disk::write_whole(
            &out.join(page_name(n + 1)),
            page(&html_escape(&name), &body).as_bytes(),
        );
        written.map_err(|e| {
            format!(
                "Cannot write {}: {e}. Close it in other programs.",
                page_name(n + 1)
            )
        })?;
        list += &format!(
            "<tr><td dir=\"auto\"><a href=\"{}\">{}</a></td><td>{}</td><td>{}</td></tr>\n",
            page_name(n + 1),
            html_escape(&name),
            chat.lines.len(),
            html_escape(
                &chat
                    .lines
                    .last()
                    .map(|l| time::when_ms(l.ms))
                    .unwrap_or_default()
            )
        );
    }
    list += "</table>";
    let index = page(&format!("{} chats", app.name()), &list);
    disk::write_whole(&out.join("index.html"), index.as_bytes())
        .map_err(|e| format!("Cannot write index.html: {e}. Close it in other programs."))?;
    // Pages left from an earlier export with more chats would mix old and new.
    for n in chats.len() + 1.. {
        if fs::remove_file(out.join(page_name(n))).is_err() {
            break;
        }
    }
    let mut said = format!(
        "Saved {} {} chats as web pages in {}. Open index.html to read them.",
        chats.len(),
        app.name(),
        out.display()
    );
    if password::has_password(root) {
        said += " These pages are ordinary files: the backup's password does not protect them.";
    }
    Ok(said)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_to_a_sent_file_is_safe_in_a_page() {
        assert_eq!(
            link(App::WhatsApp.folder(), "Media/WhatsApp Images/IMG 1#2.jpg").unwrap(),
            "../../files/Android/media/com.whatsapp/WhatsApp/Media/WhatsApp%20Images/IMG%201%232.jpg"
        );
        assert_eq!(
            link(App::WhatsApp.old_folder(), "Media/a.jpg").unwrap(),
            "../../files/WhatsApp/Media/a.jpg"
        );
        assert_eq!(link(App::WhatsApp.folder(), "../../../secret.txt"), None);
        assert_eq!(link(App::WhatsApp.folder(), "/etc/passwd"), None);
        assert_eq!(link(App::WhatsApp.folder(), ""), None);
    }

    #[test]
    fn a_chat_is_called_by_its_group_name_contact_name_or_number() {
        let chat = |address: &str, subject: Option<&str>| Chat {
            address: address.into(),
            subject: subject.map(str::to_string),
            lines: Vec::new(),
        };
        let names = BTreeMap::from([(number_key("9800000001"), "Anu".to_string())]);
        assert_eq!(
            title(&chat("120363@g.us", Some("Family")), &names),
            "Family"
        );
        assert_eq!(
            title(&chat("919800000001@s.whatsapp.net", None), &names),
            "Anu"
        );
        assert_eq!(
            title(&chat("919800000009@s.whatsapp.net", None), &names),
            "+919800000009"
        );
    }

    #[test]
    fn a_file_named_outside_the_apps_folder_is_never_opened_from_the_read_page() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("secret.txt"), "not WhatsApp's").unwrap();
        let folders = [App::WhatsApp.folder(), App::WhatsApp.old_folder()];
        let line = Line {
            ms: 0,
            me: false,
            from: None,
            text: String::new(),
            media: Some(db::Media {
                kind: "document",
                path: Some("../secret.txt".into()),
            }),
        };

        let said = said(dir.path(), &folders, &line, false, &BTreeMap::new());

        assert_eq!(
            said.files,
            [("document (not in the backup)".to_string(), None)]
        );
    }

    #[test]
    fn a_chat_keyed_by_a_hidden_id_is_called_someone_with_a_hidden_number() {
        let chat = Chat {
            address: "200000000000001@lid".into(),
            subject: None,
            lines: Vec::new(),
        };

        assert_eq!(
            title(&chat, &BTreeMap::new()),
            "Someone with a hidden number"
        );
    }

    #[test]
    fn a_chat_with_no_address_or_subject_is_an_unknown_chat() {
        let chat = Chat {
            address: String::new(),
            subject: None,
            lines: Vec::new(),
        };

        assert_eq!(title(&chat, &BTreeMap::new()), "Unknown chat");
    }

    #[test]
    fn group_senders_given_as_words_or_an_address_get_no_plus() {
        let folders = [App::WhatsApp.folder(), App::WhatsApp.old_folder()];
        for from in ["Someone in the group", "200000000000001@newsletter"] {
            let line = Line {
                ms: 0,
                me: false,
                from: Some(from.into()),
                text: "Hi".into(),
                media: None,
            };

            let html = line_html(Path::new("none"), &folders, &line, true, &BTreeMap::new());
            let shown = format!("<b dir=\"auto\">{from}</b>");
            assert!(html.contains(&shown), "{html}");
            assert!(!html.contains(&format!("+{from}")), "{html}");

            let page = said(Path::new("none"), &folders, &line, true, &BTreeMap::new());
            assert!(
                page.text.starts_with(&format!("{from}: ")),
                "{:?}",
                page.text
            );
            assert!(!page.text.contains(&format!("+{from}")), "{:?}", page.text);
        }
    }

    #[test]
    fn message_text_cannot_add_to_the_page() {
        let line = Line {
            ms: 0,
            me: false,
            from: None,
            text: "<script>alert(1)</script>".into(),
            media: None,
        };
        let folders = [App::WhatsApp.folder(), App::WhatsApp.old_folder()];
        let html = line_html(Path::new("none"), &folders, &line, false, &BTreeMap::new());
        assert!(!html.contains("<script>"), "{html}");
        assert!(html.contains("&lt;script&gt;"));
    }
}
