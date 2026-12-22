//! What a screen reader finds on each page: every control has a name, and nothing drawn only
//! for the eye gets in its way.

use crate::*;
use egui::accesskit::{Action, Node, NodeId, Role};

/// Pages as `PB_FIXTURE` opens them, without the ones that need a real folder.
const PAGES: [&str; 47] = [
    "worst done",
    "worst busy",
    "worst restore checked",
    "worst restore done",
    "worst transfer",
    "worst tools tool=3",
    "worst tools tool=7",
    "one",
    "many",
    "worst",
    "empty",
    "one done",
    "one stopped",
    "one busy",
    "one busy paused stopask",
    "one busy install",
    "choose one",
    "badusb",
    "stuck",
    "noperm",
    "noadb",
    "noadb=failed",
    "wifi",
    "many restore",
    "many restore checked",
    "many history",
    "many delete",
    "many rename",
    "many copy",
    "many password",
    "many password-menu",
    "many unlock",
    "many recovery",
    "many takeover",
    "many transfer",
    "many tools",
    "many tools stoptool",
    "settings sound light",
    "settings sound dark update=new",
    "privacy",
    "never",
    "keys",
    "license",
    "help",
    "intro=0",
    "sell",
    "space=files",
];

/// What `words` puts on the page: the nodes a screen reader gets, and the texts drawn.
fn page(words: &str) -> (Vec<(NodeId, Node)>, Vec<String>) {
    let _alone = crate::jobs::FILE_DIALOG_TESTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let ctx = egui::Context::default();
    ctx.set_fonts(app_fonts(|file| match file {
        "SegUIVar.ttf" => Some(LINUX_TEXT_FONT.to_vec()),
        "SegoeIcons.ttf" => Some(LINUX_ICON_FONT.to_vec()),
        _ => None,
    }));
    ctx.enable_accesskit();
    let mut app = App::with(
        ctx.clone(),
        crate::prefs::Prefs::from_kv(|_| None, env::temp_dir()),
    );
    app.intro = None;
    assert!(app.apply_fixture(&ctx, words).is_empty(), "{words}");
    let input = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1100.0, 3000.0))),
        ..Default::default()
    };
    let mut nodes = Vec::new();
    let mut drawn = Vec::new();
    for _ in 0..3 {
        let mut out = ctx.run_ui(input.clone(), |ui| app.window(ui));
        out.textures_delta.clear();
        drawn.clear();
        for shape in &out.shapes {
            texts(&shape.shape, &mut drawn);
        }
        nodes = out
            .platform_output
            .accesskit_update
            .map(|u| u.nodes)
            .unwrap_or_default();
    }
    app.busy.store(false, Ordering::Relaxed);
    (nodes, drawn)
}

fn texts(shape: &egui::Shape, into: &mut Vec<String>) {
    match shape {
        egui::Shape::Text(t) => into.push(t.galley.job.text.clone()),
        egui::Shape::Vec(all) => all.iter().for_each(|s| texts(s, into)),
        _ => {}
    }
}

/// Words a reader can say: an icon is a letter of the icon font, which it cannot.
fn spoken(s: &str) -> bool {
    s.chars()
        .any(|c| c.is_alphanumeric() && !(0xE000..=0xF8FF).contains(&(c as u32)))
}

/// The names and roles of what can be pressed or typed in.
fn controls(nodes: &[(NodeId, Node)]) -> Vec<(Role, String)> {
    let labels: HashMap<_, _> = nodes
        .iter()
        .map(|(id, n)| (*id, n.label().or(n.value()).unwrap_or_default().to_string()))
        .collect();
    nodes
        .iter()
        .filter(|(_, n)| n.supports_action(Action::Click) || n.role() == Role::TextInput)
        .map(|(_, n)| {
            let name = n.label().map(str::to_string).or_else(|| {
                let by = n.labelled_by().iter().filter_map(|id| labels.get(id));
                by.cloned().reduce(|a, b| a + " " + &b)
            });
            let name = name.or_else(|| n.placeholder().map(str::to_string));
            // Plain text can be selected, so it takes clicks too: its words are its value.
            let name = name.or_else(|| match n.role() {
                Role::Label => n.value().map(str::to_string),
                _ => None,
            });
            (n.role(), name.unwrap_or_default())
        })
        .collect()
}

#[test]
fn every_control_on_every_page_has_a_name() {
    let mut without = Vec::new();
    for words in PAGES {
        let found = controls(&page(words).0);
        assert!(!found.is_empty(), "{words}: nothing can be pressed");
        for (role, name) in found {
            // Every key that scrolls works without the bar, and "›" stands between two names.
            if role == Role::ScrollBar || name == "›" {
                continue;
            }
            if !spoken(&name) {
                without.push(format!("{words}: {role:?} {name:?}"));
            }
        }
    }
    assert!(without.is_empty(), "{}", without.join("\n"));
}

#[test]
fn every_word_on_every_page_can_be_read_aloud() {
    let mut silent = BTreeSet::new();
    for words in PAGES {
        let (nodes, drawn) = page(words);
        let said: String = nodes
            .iter()
            .flat_map(|(_, n)| [n.label(), n.value(), n.placeholder(), n.description()])
            .flatten()
            .collect::<Vec<_>>()
            .join("\n")
            .to_lowercase();
        for text in drawn {
            // "Aa" is part of the picture of a theme, whose name is said.
            if spoken(&text) && text != "Aa" && !said.contains(text.trim().to_lowercase().as_str())
            {
                silent.insert(format!("{text:?} on {words}"));
            }
        }
    }
    assert!(
        silent.is_empty(),
        "{}",
        silent.into_iter().collect::<Vec<_>>().join("\n")
    );
}
