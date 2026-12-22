//! Saves WhatsApp chats as web pages that open offline in any browser: one page for each chat
//! and a list of them, inside the backup's exports folder. Pictures WhatsApp kept in the backup
//! show in place.

use super::crypt15::{self, Key};
use super::db::{self, Chat, Line};
use super::find::{App, folder_in, in_backup};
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
        None => chat.address.clone(),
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
fn link(app: App, path: &str) -> Option<String> {
    if !stays_inside(path) {
        return None;
    }
    let whole = format!("../../files/{}/{path}", app.folder());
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
    app: App,
    line: &Line,
    group: bool,
    names: &BTreeMap<String, String>,
) -> String {
    let mut body = String::new();
    if group
        && !line.me
        && let Some(from) = &line.from
    {
        let who = names
            .get(&number_key(from))
            .cloned()
            .unwrap_or_else(|| format!("+{from}"));
        body += &format!("<b dir=\"auto\">{}</b><br>", html_escape(&who));
    }
    if let Some(media) = &line.media {
        let kept = media
            .path
            .as_deref()
            .filter(|p| folder_in(root, app).join(p).is_file())
            .and_then(|p| Some((p, link(app, p)?)));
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

/// The chats of `app` in the backup at `root`, opened with `key` in memory only, newest chat
/// first, with the names the backup's contacts give phone numbers.
fn opened(
    root: &Path,
    app: App,
    key: &Key,
) -> Result<(Vec<Chat>, BTreeMap<String, String>), JobError> {
    let Some((found, file)) = in_backup(root).into_iter().find(|(c, _)| c.app == app) else {
        return Err(format!(
            "This backup has no {} chat backup. In WhatsApp, open Settings, Chats, Chat backup \
             and tap Back up, then back up the phone here again.",
            app.name()
        )
        .into());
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
    let mut chats = db::read(&opened)?;
    drop(opened);
    // Newest chat first, as WhatsApp lists them.
    chats.sort_by_key(|c| std::cmp::Reverse(c.lines.last().map_or(0, |l| l.ms)));
    let contacts = read_data(root, &root.join("data").join("contacts.txt"))?.unwrap_or_default();
    Ok((chats, names(&people(&contacts))))
}

/// The chats of `app` in the backup at `root`, opened with `key`, for the Read page: newest
/// chat first, each with its messages oldest first. A file WhatsApp kept in the backup opens from
/// its message, and in a group each message says who sent it. Only reads: nothing is written,
/// and the chats stay in memory.
pub fn chats_book(root: &Path, app: App, key: &Key) -> Result<Book, JobError> {
    let (chats, names) = opened(root, app, key)?;
    let _zone = time::hold_zone();
    let folder = folder_in(root, app);
    let threads = chats
        .iter()
        .filter(|chat| !chat.lines.is_empty())
        .map(|chat| Thread {
            who: title(chat, &names),
            messages: chat
                .lines
                .iter()
                .map(|line| said(&folder, line, chat.is_group(), &names))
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

/// One message for the Read page. `folder` is the app's folder in the backup.
fn said(folder: &Path, line: &Line, group: bool, names: &BTreeMap<String, String>) -> Said {
    let mut text = String::new();
    if group
        && !line.me
        && let Some(from) = &line.from
    {
        let who = names
            .get(&number_key(from))
            .cloned()
            .unwrap_or_else(|| format!("+{from}"));
        text += &format!("{who}: ");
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
                .and_then(|p| Some((p, store::stored(&folder.join(p))?)));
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
    let (chats, names) = opened(root, app, key)?;
    let _zone = time::hold_zone();

    let out = root.join(EXPORTS).join(app.slug());
    fs::create_dir_all(&out).map_err(|e| format!("Cannot create {}: {e}", out.display()))?;
    let mut list =
        String::from("<table><tr><th>Chat</th><th>Messages</th><th>Last message</th></tr>\n");
    for (n, chat) in chats.iter().enumerate() {
        let name = title(chat, &names);
        let mut body = String::new();
        for line in &chat.lines {
            body += &line_html(root, app, line, chat.is_group(), &names);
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
            link(App::WhatsApp, "Media/WhatsApp Images/IMG 1#2.jpg").unwrap(),
            "../../files/Android/media/com.whatsapp/WhatsApp/Media/WhatsApp%20Images/IMG%201%232.jpg"
        );
        assert_eq!(link(App::WhatsApp, "../../../secret.txt"), None);
        assert_eq!(link(App::WhatsApp, "/etc/passwd"), None);
        assert_eq!(link(App::WhatsApp, ""), None);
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
        let folder = dir.path().join("WhatsApp");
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

        let said = said(&folder, &line, false, &BTreeMap::new());

        assert_eq!(
            said.files,
            [("document (not in the backup)".to_string(), None)]
        );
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
        let html = line_html(
            Path::new("none"),
            App::WhatsApp,
            &line,
            false,
            &BTreeMap::new(),
        );
        assert!(!html.contains("<script>"), "{html}");
        assert!(html.contains("&lt;script&gt;"));
    }
}
