//! The restore preview on the Restore page: after "Check restore", a table of what the backup
//! holds, what the phone has already and what a restore adds, for each kind of thing, with a
//! tick to leave a kind out before pressing "Restore now".

use crate::*;
use phone_backup::restore::{Part, Row};

/// True when `plan` is the checked plan `checked` with some kinds left out: the check still
/// says what it restores, so it need not run again.
pub(crate) fn narrows(checked: &Plan, plan: &Plan) -> bool {
    let within = |now: bool, then: bool| !now || then;
    checked.0 == plan.0
        && checked.1 == plan.1
        && within(plan.2, checked.2)
        && within(plan.3, checked.3)
        && (!plan.2 || plan.4 == checked.4)
        && (0..4).all(|k| within(plan.5[k], checked.5[k]))
}

/// True when `plan` restores what `part` names.
pub(crate) fn takes(plan: &Plan, part: Part) -> bool {
    match part {
        Part::Files => plan.2,
        Part::Apps => plan.3,
        Part::Personal(k) => plan.5.get(k).copied().unwrap_or(false),
    }
}

/// Every part `plan` restores.
pub(crate) fn parts_of(plan: &Plan) -> Vec<Part> {
    let personal = (0..restore::PERSONAL.len()).map(Part::Personal);
    let all = [Part::Files, Part::Apps].into_iter().chain(personal);
    all.filter(|part| takes(plan, *part)).collect()
}

/// The check's lines without those about the kinds `plan` leaves out: each such line starts
/// with the kind's name and a colon.
pub(crate) fn lines_kept(said: &str, rows: &[Row], plan: &Plan) -> String {
    said.lines()
        .filter(|line| {
            !rows
                .iter()
                .any(|r| !takes(plan, r.part) && line.starts_with(&format!("{}:", r.kind)))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

impl App {
    /// The rows of the last check, while `plan` is what was checked or narrows it.
    pub(crate) fn rows_for(&self, plan: Option<&Plan>) -> Option<&[Row]> {
        let plan = plan?;
        self.rows
            .as_ref()
            .filter(|(checked, _)| narrows(checked, plan))
            .map(|(_, rows)| rows.as_slice())
    }

    /// The table of `rows`, never wider than the room there is. Unticking a row leaves that kind
    /// out of the restore.
    pub(crate) fn preview_table(
        &mut self,
        ui: &mut egui::Ui,
        t: &Tokens,
        rows: &[Row],
        plan: &Plan,
    ) {
        let room = ui.available_width();
        if room < TABLE_FITS {
            ui.spacing_mut().item_spacing.y = 2.0;
            for row in rows {
                let on = self.kind_tick(ui, row, plan);
                let ink = if on { t.ink } else { t.muted };
                ui.indent(row.kind, |ui| {
                    let said = format!(
                        "Will add {}. In the backup: {}. On the phone already: {}.",
                        will_add(row),
                        count(row.in_backup),
                        count(row.already),
                    );
                    ui.add(egui::Label::new(RichText::new(said).color(ink)).wrap());
                });
            }
            return;
        }
        // The examples take what the numbers leave, and go first when that is too little.
        let examples = room - TABLE_FITS;
        let examples = (examples >= 120.0).then_some(examples);
        let head = |s: &str| RichText::new(s).font(semibold(13.0)).color(t.muted);
        egui::Grid::new("restore_preview")
            .num_columns(5)
            .spacing([18.0, 6.0])
            .show(ui, |ui| {
                for name in ["Restore", "In backup", "On phone already", "Will add"] {
                    ui.label(head(name));
                }
                if examples.is_some() {
                    ui.label(head("For example"));
                }
                ui.end_row();
                for row in rows {
                    let on = self.kind_tick(ui, row, plan);
                    let ink = if on { t.ink } else { t.muted };
                    ui.label(RichText::new(count(row.in_backup)).color(ink));
                    ui.label(RichText::new(count(row.already)).color(ink));
                    ui.label(RichText::new(will_add(row)).font(semibold(14.0)).color(ink));
                    if let Some(w) = examples {
                        ui.scope(|ui| {
                            ui.set_max_width(w);
                            let all = row.examples.join(", ");
                            let text = RichText::new(&all).color(t.muted);
                            ui.add(egui::Label::new(text).truncate());
                        });
                    }
                    ui.end_row();
                }
            });
    }

    /// The tick of one kind in the check's table. Returns whether it is restored.
    fn kind_tick(&mut self, ui: &mut egui::Ui, row: &Row, plan: &Plan) -> bool {
        let busy = self.busy.load(Ordering::Relaxed);
        let mut on = takes(plan, row.part);
        let tick = ui.add_enabled(!busy, egui::Checkbox::new(&mut on, row.kind));
        if tick.changed() {
            match row.part {
                Part::Files => self.restore_files = on,
                Part::Apps => self.restore_apps = on,
                Part::Personal(k) => {
                    if let Some(p) = self.restore_personal.get_mut(k) {
                        *p = on;
                    }
                }
            }
        }
        on
    }
}

/// The width the table's four columns of ticks and numbers need.
const TABLE_FITS: f32 = 500.0;

fn will_add(row: &Row) -> String {
    match row.bytes {
        Some(b) if row.add > 0 => format!("{} ({})", count(row.add), size(b)),
        _ => count(row.add),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(files: bool, apps: bool, personal: [bool; 4]) -> Plan {
        (
            "R58M".into(),
            PathBuf::from("Pixel_1"),
            files,
            apps,
            None,
            personal,
        )
    }

    fn row(kind: &'static str, part: Part) -> Row {
        Row {
            kind,
            part,
            in_backup: 3,
            already: 1,
            add: 2,
            bytes: None,
            examples: Vec::new(),
        }
    }

    #[test]
    fn leaving_a_kind_out_keeps_the_check() {
        let checked = plan(true, true, [true; 4]);

        assert!(narrows(
            &checked,
            &plan(true, false, [true, false, true, true])
        ));
        assert!(narrows(&checked, &checked));
    }

    #[test]
    fn adding_a_kind_or_another_phone_needs_a_new_check() {
        let checked = plan(true, false, [true, false, false, false]);
        let mut other_phone = checked.clone();
        other_phone.0 = "ZY22".into();

        assert!(!narrows(
            &checked,
            &plan(true, true, [true, false, false, false])
        ));
        assert!(!narrows(
            &checked,
            &plan(true, false, [true, true, false, false])
        ));
        assert!(!narrows(&checked, &other_phone));
    }

    #[test]
    fn the_lines_of_a_kind_left_out_are_not_shown() {
        let said = "Files: will copy 2 files (4 MB) to the phone.\nApps: will install 1 of 3, for example org.example.\nContacts: will add 2 of 3.";
        let rows = [
            row("Files", Part::Files),
            row("Apps", Part::Apps),
            row("Contacts", Part::Personal(0)),
        ];

        let kept = lines_kept(said, &rows, &plan(true, false, [true, false, false, false]));

        assert_eq!(
            kept,
            "Files: will copy 2 files (4 MB) to the phone.\nContacts: will add 2 of 3."
        );
    }
}
