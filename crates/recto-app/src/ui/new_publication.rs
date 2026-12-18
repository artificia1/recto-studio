use super::{page_preset_dimension, PagePreset, RightTab, StudioApp};
use egui::{Button, ComboBox, DragValue, Rect, Sense, Stroke, StrokeKind, TextEdit, Ui};

impl StudioApp {
    pub(super) fn new_publication_dialog(&mut self, ui: &mut Ui) {
        ui.set_width(372.0);
        ui.strong("Publication title");
        ui.add(TextEdit::singleline(&mut self.session.new_title).desired_width(f32::INFINITY));
        ui.add_space(8.0);
        ui.strong("Trim size");
        ComboBox::from_id_salt("new_trim")
            .width(ui.available_width())
            .selected_text(page_preset_dimension(&self.session.new_preset).name)
            .show_ui(ui, |ui| {
                for preset in [
                    PagePreset::BookTrade6x9,
                    PagePreset::Digest55x85,
                    PagePreset::ZineA5,
                    PagePreset::A4,
                    PagePreset::UsLetter,
                ] {
                    let label = page_preset_dimension(&preset).name;
                    ui.selectable_value(&mut self.session.new_preset, preset, label);
                }
            });
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label("Pages");
            ui.add(DragValue::new(&mut self.session.new_pages).range(1..=500));
            ui.add_space(14.0);
            ui.checkbox(&mut self.session.new_facing, "Facing pages");
        });
        ui.add_space(8.0);
        let dim = page_preset_dimension(&self.session.new_preset);
        let pages = self.session.new_pages;
        let spreads = if self.session.new_facing {
            1 + pages / 2
        } else {
            pages
        };
        egui::Frame::new()
            .fill(ui.visuals().faint_bg_color)
            .corner_radius(6)
            .inner_margin(10)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    let (area, _) = ui.allocate_exact_size(egui::vec2(140.0, 84.0), Sense::hover());
                    let width = (84.0 * dim.width_mm / dim.height_mm) as f32;
                    let facing = self.session.new_facing && pages >= 3;
                    let accent = ui.visuals().selection.stroke.color;
                    for offset in if facing { &[-0.5, 0.5][..] } else { &[0.0][..] } {
                        let page = Rect::from_center_size(
                            area.center() + egui::vec2(offset * (width + 2.0), 0.0),
                            egui::vec2(width, 84.0),
                        );
                        ui.painter().rect_filled(page, 1, ui.visuals().panel_fill);
                        ui.painter().rect_stroke(
                            page,
                            1,
                            Stroke::new(1.0, accent),
                            StrokeKind::Inside,
                        );
                        ui.painter().rect_stroke(
                            page.shrink(7.0),
                            0,
                            ui.visuals().widgets.hovered.bg_stroke,
                            StrokeKind::Inside,
                        );
                    }
                    ui.vertical(|ui| {
                        ui.add_space(12.0);
                        ui.strong(format!("{:.1} × {:.1} mm", dim.width_mm, dim.height_mm));
                        ui.label(format!(
                            "{spreads} spread{}",
                            if spreads == 1 { "" } else { "s" }
                        ));
                        ui.weak(if self.session.new_facing {
                            "Starts on the right"
                        } else {
                            "Single pages"
                        });
                    });
                });
            });
        ui.add_space(8.0);
        if self.session.dirty {
            ui.checkbox(
                &mut self.discard_for_new,
                "Discard unsaved changes to the current publication",
            );
        }
        let title = self.session.new_title.trim().to_owned();
        let ready = !title.is_empty()
            && (!self.session.dirty || self.discard_for_new)
            && self.linked_edit.is_none()
            && self.project_load.is_none();
        if title.is_empty() {
            ui.weak("Enter a title to create the publication.");
        }
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    ready,
                    Button::new("Create publication")
                        .fill(ui.visuals().selection.bg_fill)
                        .stroke(ui.visuals().selection.stroke)
                        .min_size(egui::vec2(152.0, 28.0)),
                )
                .clicked()
            {
                self.session.create_blank_publication(
                    &title,
                    self.session.new_preset.clone(),
                    self.session.new_facing,
                    pages,
                );
                self.show_spread_overview = false;
                self.session.right_tab = RightTab::Properties;
                self.session.modal = None;
            }
            if ui.button("Cancel").clicked() {
                self.session.modal = None;
            }
        });
    }
}
