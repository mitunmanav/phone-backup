//! Conversations as web pages that open offline in any browser: one page for each conversation,
//! and a list of them. The browser's Print turns a page into a PDF.

use super::format::{html_escape, page, who};
use super::read::Files;
use super::text::{Message, number_key};
use super::time::when_ms;
use crate::{disk, store};
use std::collections::HashSet;
use std::fs;
use std::path::Path;

/// The folder in `exports` that holds the text conversations' pages.
pub(super) const MESSAGES: &str = "messages";

/// The folder beside the pages that holds the pictures of a password-protected backup, opened.
const PICTURES: &str = "pictures";

/// Pictures a browser shows. A sender chooses an attachment's name, so nothing else is linked:
/// a click must never open a program or a page.
const SHOWN: [&str; 6] = ["jpg", "jpeg", "png", "gif", "webp", "bmp"];

/// One conversation's page.
pub(crate) struct Chat {
    pub title: String,
    pub messages: usize,
    /// When its last message came.
    pub last: String,
    pub body: String,
}

/// The name of one conversation's page, by its place in the list.
fn page_name(n: usize) -> String {
    format!("chat-{n:04}.html")
}

/// Writes one page for each of `chats` and `index.html`, the list of them, into `out`. Pages
/// left there by an earlier export of more conversations are removed.
pub(crate) fn save_chats(
    out: &Path,
    title: &str,
    chats: impl Iterator<Item = Chat>,
) -> Result<(), String> {
    fs::create_dir_all(out).map_err(|e| format!("Cannot create {}: {e}", out.display()))?;
    let write = |name: &str, html: String| {
        disk::write_whole(&out.join(name), html.as_bytes())
            .map_err(|e| format!("Cannot write {name}: {e}. Close it in other programs."))
    };
    let mut list =
        String::from("<table><tr><th>Chat</th><th>Messages</th><th>Last message</th></tr>\n");
    let mut n: usize = 0;
    for chat in chats {
        n = n.saturating_add(1);
        let (name, title) = (page_name(n), html_escape(&chat.title));
        let back = "<p class=\"back\"><a href=\"index.html\">All conversations</a></p>\n";
        write(&name, page(&title, &format!("{back}{}", chat.body)))?;
        list += &format!(
            "<tr><td dir=\"auto\"><a href=\"{name}\">{title}</a></td><td>{}</td><td>{}</td></tr>\n",
            chat.messages,
            html_escape(&chat.last)
        );
    }
    list += "</table>";
    write("index.html", page(title, &list))?;
    remove_from(out, n.saturating_add(1));
    Ok(())
}

/// Removes the pages in `out` from number `first` on, left by an earlier export.
fn remove_from(out: &Path, first: usize) {
    for old in first.. {
        if fs::remove_file(out.join(page_name(old))).is_err() {
            break;
        }
    }
}

/// Removes the pages an earlier export made in `<out>/messages/`: the backup has no messages now.
pub(super) fn remove_messages(out: &Path) {
    let out = out.join(MESSAGES);
    if !out.join("index.html").is_file() {
        return;
    }
    remove_from(&out, 1);
    remove_pictures(&out, &HashSet::new());
    let _ = fs::remove_file(out.join("index.html"));
    // Only an empty folder goes, so a file someone else put there stays.
    let _ = fs::remove_dir(out.join(PICTURES));
    let _ = fs::remove_dir(&out);
}

/// Removes the opened pictures in `out` that are not among `kept`, copied by an earlier export.
fn remove_pictures(out: &Path, kept: &HashSet<String>) {
    for old in fs::read_dir(out.join(PICTURES))
        .into_iter()
        .flatten()
        .flatten()
    {
        if !kept.contains(&*old.file_name().to_string_lossy()) {
            let _ = fs::remove_file(old.path());
        }
    }
}

/// `path` as a link in a page: every byte a link could read as something else is written as a
/// number.
pub(crate) fn href(path: &str) -> String {
    path.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => {
                char::from(b).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// A picture in a message, which opens whole on a click.
pub(crate) fn picture(href: &str, called: &str) -> String {
    format!(
        "<a href=\"{href}\"><img src=\"{href}\" alt=\"{}\" loading=\"lazy\" style=\"max-width:100%\"></a><br>",
        html_escape(called)
    )
}

/// One message in its bubble; `body` is HTML already.
pub(crate) fn bubble(me: bool, when: &str, body: &str) -> String {
    // dir="auto": Arabic or Hebrew text reads right to left, with its punctuation in place.
    format!(
        "<div class=\"msg{}\"><span class=\"when\">{}</span><div dir=\"auto\">{body}</div></div>\n",
        if me { " me" } else { "" },
        html_escape(when),
    )
}

/// Saves the text conversations of the backup at `root` in `<out>/messages/`, one page each,
/// newest conversation first. `messages` are sorted by conversation, each with its attachments.
pub(super) fn save_messages(
    root: &Path,
    out: &Path,
    messages: &[(Message, Files)],
) -> Result<(), String> {
    let out = out.join(MESSAGES);
    if !disk::no_link_below(root, &out) {
        return Err(format!(
            "Cannot write {}: {}",
            out.display(),
            disk::LINK_IN_THE_WAY
        ));
    }
    let mut chats: Vec<&[(Message, Files)]> = messages
        .chunk_by(|(a, _), (b, _)| number_key(&a.1) == number_key(&b.1))
        .collect();
    chats.sort_by_key(|c| std::cmp::Reverse(c.last().map_or(0, |(m, _)| m.0)));
    let mut opened = HashSet::new();
    let pages = chats.iter().filter_map(|chat| {
        let ((last, number, name, ..), _) = chat.last()?;
        let body = chat
            .iter()
            .map(|((ms, _, _, me, text), files)| {
                let pictures: String = files
                    .iter()
                    .filter_map(|(called, at)| {
                        let link = linked(root, &out, at.as_deref()?, &mut opened)?;
                        Some(picture(&link, called))
                    })
                    .collect();
                let body = format!("{pictures}{}", html_escape(text));
                bubble(*me, &when_ms(*ms), &body)
            })
            .collect();
        Some(Chat {
            title: match who(number, name) {
                w if w.is_empty() => "Unknown number".into(),
                w => w,
            },
            messages: chat.len(),
            last: when_ms(*last),
            body,
        })
    });
    save_chats(&out, "Messages", pages)?;
    remove_pictures(&out, &opened);
    Ok(())
}

/// The link from a page in `out` to the attachment kept at `at`: to the backup's own file, or,
/// when that is sealed, to an opened copy made beside the pages. None for a file a browser does
/// not show, or one that cannot be read.
fn linked(root: &Path, out: &Path, at: &Path, opened: &mut HashSet<String>) -> Option<String> {
    let plain = store::plain_path(at);
    let ext = plain.extension()?.to_string_lossy().to_lowercase();
    if !SHOWN.contains(&ext.as_str()) {
        return None;
    }
    if !store::is_sealed(at) {
        let below = plain
            .strip_prefix(root)
            .ok()?
            .to_string_lossy()
            .into_owned();
        return Some(href(&format!("../../{}", below.replace('\\', "/"))));
    }
    let name = plain.file_name()?.to_string_lossy().into_owned();
    let bytes = store::read_file(at).ok()?;
    let folder = out.join(PICTURES);
    fs::create_dir_all(&folder).ok()?;
    disk::write_whole(&folder.join(&name), &bytes).ok()?;
    let link = href(&format!("{PICTURES}/{name}"));
    opened.insert(name);
    Some(link)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chat(title: &str) -> Chat {
        Chat {
            title: title.into(),
            messages: 1,
            last: "2026-01-01 10:00".into(),
            body: bubble(false, "2026-01-01 10:00", "Hi"),
        }
    }

    #[test]
    fn an_export_of_fewer_conversations_leaves_no_page_of_an_earlier_one() {
        let dir = tempfile::tempdir().unwrap();
        save_chats(
            dir.path(),
            "Messages",
            [chat("Ann"), chat("Bob")].into_iter(),
        )
        .unwrap();
        assert!(dir.path().join("chat-0002.html").is_file());

        save_chats(dir.path(), "Messages", [chat("Bob")].into_iter()).unwrap();

        assert!(!dir.path().join("chat-0002.html").exists());
        let list = fs::read_to_string(dir.path().join("index.html")).unwrap();
        assert!(
            list.contains("<a href=\"chat-0001.html\">Bob</a>"),
            "{list}"
        );
        assert!(!list.contains("Ann"), "{list}");
    }

    #[test]
    fn only_a_picture_is_linked_from_a_page() {
        let dir = tempfile::tempdir().unwrap();
        let mut opened = HashSet::new();
        let mut link = |name: &str| {
            let at = dir.path().join("data/mms").join(name);
            linked(
                dir.path(),
                &dir.path().join("exports/messages"),
                &at,
                &mut opened,
            )
        };
        assert_eq!(
            link("7_a #1.jpg").as_deref(),
            Some("../../data/mms/7_a%20%231.jpg")
        );
        for name in ["8_run.bat", "9_page.html", "10_drawing.svg", "11_none"] {
            assert_eq!(link(name), None, "{name}");
        }
    }
}
