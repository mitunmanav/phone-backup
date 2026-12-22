//! What a screen reader finds on each page: every control has a name, and nothing drawn only
//! for the eye gets in its way.

use crate::*;
use egui::accesskit::{Action, Node, NodeId, Role};

/// Pages as `PB_FIXTURE` opens them, without the ones that need a real folder.
const PAGES: [&str; 64] = [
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
    "one done oldtexts",
    "one choose oldtexts",
    "contacts=list",
    "contacts=edit",
    "contacts=new",
    "contacts=delete",
    "contacts=save",
    "contacts=twins",
    "contacts=copies",
    "texts=list",
    "texts=open",
    "texts=reply",
    "texts=pick",
    "texts=new",
    "texts=older",
    "texts=delete",
    "texts=kept",
];

/// What `words` puts on the page: the nodes a screen reader gets, and the texts drawn.
fn page(words: &str) -> (Vec<(NodeId, Node)>, Vec<String>) {
    let (nodes, drawn) = page_of(words, 1100.0);
    (nodes, drawn.into_iter().map(|(text, _)| text).collect())
}

/// The same in a window this wide; with each text goes whether it was too long for its place.
fn page_of(words: &str, width: f32) -> (Vec<(NodeId, Node)>, Vec<Drawn>) {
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
        screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 3000.0))),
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

/// A text on the page, and whether it was cut to fit.
type Drawn = (String, bool);

fn texts(shape: &egui::Shape, into: &mut Vec<Drawn>) {
    match shape {
        egui::Shape::Text(t) => into.push((t.galley.job.text.clone(), t.galley.elided)),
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

#[test]
fn every_word_the_app_shows_can_be_translated() {
    // Names of the made-up phones, backups, folders and keys, and the app's own.
    const DATA: [&str; 14] = [
        "Phone Backup",
        "Jo",
        "Download",
        "Music",
        "DCIM",
        "Pictures",
        "WhatsApp",
        "Backup from old phone before factory reset (Aleksandra)",
        "Mum's old phone: before the reset",
        "MiTV AYFR0",
        "MiTV AYFR0, Pixel 8, Galaxy S23 Ultra, Redmi Note 13 Pro+ 5G",
        "Pixel 8",
        "Redmi Note 13 Pro+ 5G",
        "K7QF-M2XA-PL4D-RRTE-WB3N-C6HJ-ZS5V-GU2Y",
    ];
    // Of the made-up contacts and texts, wherever they stand in a line.
    const PEOPLE: [&str; 14] = [
        "Aleksandra Featherstonehaugh",
        "aleksandra.featherstonehaugh@example.com",
        "Google (ann@example.com)",
        "Aleksandra",
        "Lakeside Dental",
        "Family",
        "Anna",
        "Dana",
        "HDFCBK",
        "Jio",
        "On my way.",
        "Thanks!",
        "See you at seven, at the usual place.",
        "Can you bring the blue folder with the papers for the house? The bank wants the first two pages and the one with the stamp, and they close at four on Fridays.",
    ];
    let words_in = |s: &str| {
        let s = PEOPLE
            .iter()
            .fold(s.to_string(), |s, said| s.replace(said, ""));
        let path = s.contains('/') || s.contains('\\') || s.ends_with(".mp4");
        // The helper's checksum, shown once a build holds the helper.
        let sum = s.len() == 64 && s.chars().all(|c| c.is_ascii_hexdigit());
        !path && !sum && s.chars().any(char::is_alphabetic)
    };
    crate::lang::speak_nth(crate::lang::MARKED);
    let mut fixed = BTreeSet::new();
    for words in PAGES {
        for text in page(words).1 {
            if words_in(&text)
                && spoken(&text)
                && !text.contains('⟦')
                && !DATA.contains(&text.as_str())
            {
                fixed.insert(format!("{text:?} on {words}"));
            }
        }
    }
    assert!(
        fixed.is_empty(),
        "{}",
        fixed.into_iter().collect::<Vec<_>>().join("\n")
    );
}

#[test]
fn no_translation_is_too_long_for_its_place() {
    let extra = [
        "intro=1",
        "intro=2",
        "intro=3",
        "intro=4",
        "many tools tool=1",
        "many tools tool=2",
        "many tools tool=3",
        "many tools tool=4",
        "many tools tool=5",
        "many tools tool=6",
        "many tools tool=7",
        "many tools tool=8",
        "many tools tool=9",
        "many tools tool=10",
        "many tools tool=11",
        "many tools tool=12",
        "many tools tool=13",
        "many tools tool=14",
    ];
    let pages: Vec<&str> = PAGES.into_iter().chain(extra).collect();
    // The usual width of the window, less what a scroll bar takes.
    let cut = |words: &&str| -> BTreeSet<String> {
        let drawn = page_of(words, 940.0).1;
        drawn.into_iter().filter(|t| t.1).map(|t| t.0).collect()
    };
    let in_english: Vec<_> = pages.iter().map(cut).collect();
    let mut too_long = BTreeSet::new();
    for (n, lang) in crate::lang::LANGS.iter().enumerate().skip(1) {
        let book = crate::lang::book(n);
        let english: HashMap<&str, &str> = book.words.iter().map(|(en, to)| (*to, *en)).collect();
        crate::lang::speak_nth(n);
        for (words, in_english) in pages.iter().zip(&in_english) {
            for text in cut(words) {
                if let Some(en) = english.get(text.as_str())
                    && !in_english.contains(*en)
                {
                    too_long.insert(format!("{} {en:?} -> {text:?} on {words}", lang.code));
                }
            }
        }
    }
    assert!(
        too_long.is_empty(),
        "{}",
        too_long.into_iter().collect::<Vec<_>>().join("\n")
    );
}
