use super::{ModalDialog, StudioApp};
use egui::{Align, Button, Layout, RichText, ScrollArea, Ui};

impl StudioApp {
    pub(super) fn open_history(&mut self) {
        self.finish_title_edit();
        self.finish_canvas_text_edit();
        self.session.modal = Some(ModalDialog::History);
    }

    pub(super) fn history_controls(&mut self, ui: &mut Ui) {
        ui.set_width(354.);
        let current = self.session.history_position();
        let total = self.session.history_entries().len();
        let busy = self.edit_in_progress() || self.search.is_some();
        let mut target = None;
        ui.add_enabled_ui(!busy, |ui| {
            ui.horizontal(|ui| {
                if ui.add_enabled(current > 0, Button::new("Undo")).clicked() {
                    target = current.checked_sub(1);
                }
                if ui
                    .add_enabled(current + 1 < total, Button::new("Redo"))
                    .clicked()
                {
                    target = Some(current + 1);
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.weak(format!("State {} of {total}", current + 1));
                });
            });
            ui.separator();
            let key = ui.scope_id().with("history-position");
            let position = (
                self.session.document_generation,
                self.session.document_revision(),
                current,
            );
            let reveal = ui.data_mut(|data| {
                let changed = data.get_temp(key) != Some(position);
                data.insert_temp(key, position);
                changed
            });
            ScrollArea::vertical()
                .max_height(258.)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for (index, label) in self.session.history_entries().enumerate().rev() {
                        let selected = index == current;
                        let title = RichText::new(label.trim_end_matches('.'));
                        let (title, status) = if selected {
                            (title.strong(), "Current")
                        } else if index > current {
                            (title.weak(), "Redo")
                        } else {
                            (title, "")
                        };
                        let row = Button::selectable(selected, title)
                            .shortcut_text(status)
                            .truncate();
                        let response = ui
                            .add_sized([ui.available_width(), 25.], row)
                            .on_hover_text(label);
                        if selected && reveal {
                            response.scroll_to_me(Some(Align::Center));
                        }
                        if response.clicked() && !selected {
                            target = Some(index);
                        }
                    }
                });
        });
        ui.separator();
        if busy {
            ui.weak("Finish the current edit or search to navigate history.");
        } else if current + 1 < total {
            ui.label("Making a new edit here will discard the later steps.");
        } else {
            ui.weak("Select a step to return to it. Edits are kept for this session.");
        }
        ui.add_space(4.);
        if ui
            .add_enabled(!busy, Button::new("Recovery checkpoints…"))
            .clicked()
        {
            self.session.modal = Some(ModalDialog::Recovery);
        }
        if let Some(index) = target {
            self.session.jump_to_edit(index);
            ui.ctx().request_repaint();
        }
    }
}
