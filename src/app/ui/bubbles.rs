//! A conversation as bubbles, the owner's on the right: on the Read page and on the Phone page.

use crate::*;

/// Messages this far above and below the view are drawn too, so a short scroll finds them ready.
const VIEW_MARGIN: f32 = 400.0;

/// How high each bubble was when last drawn, at the width it was drawn in.
#[derive(Default)]
pub(crate) struct Bubbles {
    heights: HashMap<usize, f32>,
    width: f32,
}

/// What a conversation shows: which messages, by their number, and what is known of each.
pub(super) struct Talk<'a> {
    /// Tells one conversation's place in its list from another's.
    pub(super) id: egui::Id,
    pub(super) rows: &'a [usize],
    /// How much of the page it leaves for what comes below it.
    pub(super) below: f32,
    /// Whether the owner said it.
    pub(super) mine: &'a dyn Fn(usize) -> bool,
    /// A message's height before it is first drawn, given the width of a bubble's inside.
    pub(super) guess: &'a dyn Fn(usize, f32) -> f32,
}

impl Bubbles {
    pub(super) fn forget(&mut self) {
        self.heights.clear();
    }

    /// Draws the conversation, newest at the bottom, with `inside` for what each bubble holds.
    /// Only the messages in view are drawn; the others take the height they had when last drawn,
    /// or a guess until then. Gives the ones drawn.
    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        t: &Tokens,
        talk: &Talk,
        mut inside: impl FnMut(&mut egui::Ui, usize),
    ) -> Vec<usize> {
        let rows = talk.rows;
        let gap = ui.spacing().item_spacing.y;
        let room = (ui.available_height() - talk.below).max(80.0);
        egui::ScrollArea::vertical()
            .id_salt(talk.id)
            .auto_shrink(false)
            .max_height(room)
            .stick_to_bottom(true)
            .show_viewport(ui, |ui, view| {
                ui.set_width(ui.available_width());
                let width = ui.available_width();
                if (self.width - width).abs() > 0.5 {
                    self.heights.clear();
                    self.width = width;
                }
                let heights = &mut self.heights;
                let bubble = (width * 0.8 - 24.0).max(120.0);
                let tops = row_tops(rows.iter().map(|&i| {
                    let known = heights.get(&i).copied();
                    known.unwrap_or_else(|| (talk.guess)(i, bubble)) + gap
                }));
                ui.set_height(tops.last().copied().unwrap_or(0.0));
                let near = egui::Rangef::new(view.min.y - VIEW_MARGIN, view.max.y + VIEW_MARGIN);
                let drawn = rows_in_view(&tops, near);
                let top = ui.max_rect().top();
                for at in drawn.clone() {
                    let i = rows[at];
                    let place = Rect::from_min_size(
                        egui::pos2(ui.max_rect().left(), top + tops[at]),
                        vec2(width, f32::INFINITY),
                    );
                    let (side, fill) = match (talk.mine)(i) {
                        true => (Align::Max, t.info),
                        false => (Align::Min, t.surface),
                    };
                    let drew = ui.scope_builder(
                        egui::UiBuilder::new()
                            .max_rect(place)
                            .layout(Layout::top_down(side))
                            .id_salt(("message", i)),
                        |ui| {
                            egui::Frame::new()
                                .fill(fill)
                                .stroke(Stroke::new(1.0, t.line))
                                .corner_radius(8)
                                .inner_margin(egui::Margin::symmetric(12, 6))
                                .show(ui, |ui| {
                                    // Stays on its side's layout: the bubble then hugs what is
                                    // inside.
                                    ui.set_max_width(bubble);
                                    ui.spacing_mut().item_spacing.y = 2.0;
                                    inside(ui, i);
                                });
                        },
                    );
                    heights.insert(i, drew.response.rect.height());
                }
                rows[drawn].to_vec()
            })
            .inner
    }
}

/// Where each row starts, from the rows' heights, and where the last ends.
pub(super) fn row_tops(heights: impl Iterator<Item = f32>) -> Vec<f32> {
    let mut tops = vec![0.0];
    let mut y = 0.0;
    for h in heights {
        y += h;
        tops.push(y);
    }
    tops
}

/// The rows that reach into `view`, given where each starts (`tops`, as `row_tops` makes it).
pub(super) fn rows_in_view(tops: &[f32], view: egui::Rangef) -> std::ops::Range<usize> {
    let rows = tops.len().saturating_sub(1);
    let first = tops[1..].partition_point(|&end| end <= view.min);
    let last = tops[..rows].partition_point(|&start| start < view.max);
    first.min(last)..last
}

/// A message's height before it is first drawn: its lines of text at about 7 points a letter,
/// and `each` for each of its files.
pub(super) fn guess_height(text: &str, files: usize, each: f32, width: f32) -> f32 {
    let per_line = ((width - 24.0) / 7.0).max(10.0) as usize;
    let lines: usize = text
        .lines()
        .map(|l| l.chars().count().div_ceil(per_line).max(1))
        .sum();
    12.0 + 16.0 + 18.0 * lines as f32 + each * files as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_rows_that_reach_into_the_view_are_drawn() {
        let tops = row_tops([10.0; 5].into_iter());
        assert_eq!(tops, [0.0, 10.0, 20.0, 30.0, 40.0, 50.0]);
        assert_eq!(rows_in_view(&tops, egui::Rangef::new(25.0, 45.0)), 2..5);
        assert_eq!(rows_in_view(&tops, egui::Rangef::new(0.0, 10.0)), 0..1);
        assert_eq!(rows_in_view(&tops, egui::Rangef::new(-400.0, 1000.0)), 0..5);
        assert_eq!(rows_in_view(&tops, egui::Rangef::new(60.0, 90.0)), 5..5);
        assert_eq!(
            rows_in_view(&row_tops([].into_iter()), egui::Rangef::new(0.0, 9.0)),
            0..0
        );
    }
}
