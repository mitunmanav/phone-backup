#[cfg(test)]
use eframe::egui;

mod backup_tab;
mod courier;
mod device;
mod docs;
#[cfg(test)]
pub(crate) mod on_screen;
mod picker;
mod previews;
mod progress;
mod read_page;
mod recovery_key;
mod restore_preview;
mod restore_tab;
mod result_words;

mod settings;
mod shell;
mod theme;
mod thumbs;
mod tools_page;
mod transfer_tab;
mod widgets;
mod wifi;

pub(crate) use backup_tab::{DriveFailing, Fresh};
pub(crate) use device::NOT_FOUND_YET;
pub(crate) use picker::*;
pub(crate) use progress::{Pace, problems};
pub(crate) use read_page::*;
pub(crate) use restore_preview::{lines_kept, narrows, parts_of};
pub(crate) use result_words::{GOES_ON, WAITS_FOR_PASSWORD, sorted, waits_for_password};
pub(crate) use shell::{WAIT_FOR_JOB, side_page};
pub(crate) use theme::*;
pub(crate) use thumbs::{forget_thumbs, thumbnail};
pub(crate) use tools_page::DupesTicked;
#[cfg(any(debug_assertions, test))]
pub(crate) use tools_page::TOOL_COUNT;
pub(crate) use widgets::*;
pub(crate) use wifi::WifiStep;

/// The test fonts: the proportional family for the named families the app draws with.
#[cfg(test)]
pub(crate) fn test_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let plain = fonts.families[&egui::FontFamily::Proportional].clone();
    for name in ["semibold", "icons"] {
        fonts
            .families
            .insert(egui::FontFamily::Name(name.into()), plain.clone());
    }
    ctx.set_fonts(fonts);
}

/// Every line of text `shape` draws, recursively, for tests.
#[cfg(test)]
pub(crate) fn add_text(shape: &egui::Shape, text: &mut String) {
    match shape {
        egui::Shape::Text(t) => {
            text.push_str(t.galley.text());
            text.push('\n');
        }
        egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| add_text(s, text)),
        _ => {}
    }
}

/// Key presses and releases for `keys`, in order, as raw input for a test frame.
#[cfg(test)]
pub(crate) fn key_input(keys: &[egui::Key]) -> egui::RawInput {
    let events = keys
        .iter()
        .flat_map(|&key| {
            [true, false].map(|pressed| egui::Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            })
        })
        .collect();
    egui::RawInput {
        events,
        ..Default::default()
    }
}

/// The final frame's accessibility nodes after two frames of `page`.
#[cfg(test)]
pub(crate) fn accesskit_nodes(
    ctx: &egui::Context,
    mut page: impl FnMut(&mut egui::Ui),
) -> Vec<(egui::accesskit::NodeId, egui::accesskit::Node)> {
    ctx.enable_accesskit();
    let mut nodes = Vec::new();
    for _ in 0..2 {
        let mut out = ctx.run_ui(Default::default(), |ui| page(ui));
        out.textures_delta.clear();
        if let Some(update) = out.platform_output.accesskit_update {
            nodes = update.nodes;
        }
    }
    nodes
}
