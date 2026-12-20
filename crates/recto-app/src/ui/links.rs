use super::*;
use crate::studio::links::{Filter, Key, Link, Preview};

#[derive(Default)]
pub(super) struct ArtworkRows {
    key: Option<Key>,
    rows: Vec<Link>,
    pub(super) indices: Vec<usize>,
    filter: Filter,
    preview: Option<Preview>,
    #[cfg(test)]
    pub(super) scans: usize,
}

impl ArtworkRows {
    fn filter_rows(&mut self) {
        self.indices.clear();
        self.indices.extend(
            self.rows
                .iter()
                .enumerate()
                .filter_map(|(i, row)| self.filter.matches(row.status).then_some(i)),
        );
    }
    fn refresh(&mut self, session: &StudioSession) {
        let key = session.link_key();
        if self.key == Some(key) {
            return;
        }
        self.rows = session.document_links();
        self.key = Some(key);
        self.preview = None;
        self.filter_rows();
        #[cfg(test)]
        {
            self.scans += 1;
        }
    }
}

impl StudioApp {
    pub(super) fn ui_links_tab(&mut self, ui: &mut egui::Ui) {
        let links = &mut self.artwork_rows;
        links.refresh(&self.session);
        ui.horizontal_wrapped(|ui| {
            let before = links.filter;
            egui::ComboBox::from_id_salt("link_filter")
                .selected_text(format!("{before:?}"))
                .show_ui(ui, |ui| {
                    for option in Filter::ALL {
                        ui.selectable_value(&mut links.filter, option, format!("{option:?}"));
                    }
                });
            if before != links.filter {
                links.filter_rows();
            }
            if ui
                .button("Refresh")
                .on_hover_text("Check external files for changes")
                .clicked()
            {
                links.key = None;
                links.refresh(&self.session);
            }
            if ui
                .button("Match folder…")
                .on_hover_text("Check all external links across the document")
                .clicked()
            {
                if let Some(dir) = FileDialog::new()
                    .set_title("Find replacement artwork")
                    .pick_folder()
                {
                    links.preview = match Preview::new(self.session.link_key(), &links.rows, &dir) {
                        Ok(plan) => Some(plan),
                        Err(e) => {
                            self.session.status_message = e;
                            None
                        }
                    };
                }
            }
        });
        if let Some(plan) = &links.preview {
            ui.strong(format!(
                "{} will relink · {} skipped as ambiguous",
                plan.count(),
                plan.ambiguous.len()
            ));
            ui.label(format!(
                "{} still missing · {} locked",
                plan.missing, plan.locked
            ));
            egui::ScrollArea::vertical()
                .id_salt("link_preview")
                .max_height(96.)
                .show(ui, |ui| {
                    for name in &plan.ambiguous {
                        ui.colored_label(
                            ui.visuals().warn_fg_color,
                            format!("Choose manually · {name}"),
                        );
                    }
                    for path in plan.paths() {
                        ui.label(path.to_string_lossy().as_ref());
                    }
                });
            let (apply, cancel) = ui
                .horizontal(|ui| {
                    (
                        ui.add_enabled(plan.count() > 0, egui::Button::new("Apply relink"))
                            .clicked(),
                        ui.button("Cancel").clicked(),
                    )
                })
                .inner;
            if apply {
                let plan = links.preview.take().unwrap();
                if let Err(e) = plan.apply(&mut self.session) {
                    self.session.status_message = e;
                }
                links.key = None;
                links.refresh(&self.session);
            } else if cancel {
                links.preview = None;
            }
        }
        ui.separator();
        ui.strong(format!(
            "Artwork · {} of {} frames",
            links.indices.len(),
            links.rows.len()
        ));
        let mut action = None;
        let height = ui.spacing().interact_size.y * 3. + 12.;
        let fonts = self
            .session
            .state
            .embedded_fonts
            .as_deref()
            .unwrap_or_default();
        egui::ScrollArea::vertical()
            .id_salt("links_list")
            .show_rows(
                ui,
                height,
                links.indices.len() + 1 + fonts.len().max(1),
                |ui, range| {
                    for i in range {
                        ui.allocate_ui(Vec2::new(ui.available_width(), height), |ui| {
                            if i == links.indices.len() {
                                ui.strong(format!("Document fonts ({})", fonts.len()));
                            } else if i > links.indices.len() {
                                ui.label(
                                    fonts
                                        .get(i - links.indices.len() - 1)
                                        .map_or("No embedded fonts", |f| &f.family),
                                );
                            } else {
                                let row = &links.rows[links.indices[i]];
                                let selected = self.session.first_selected_id() == Some(&row.id);
                                let name = ui
                                    .add(egui::Button::selectable(selected, &row.name).truncate());
                                let mut jump = name.clicked();
                                if row.status != Filter::Embedded {
                                    name.on_hover_text(&*row.source);
                                }
                                let mut choose = false;
                                ui.horizontal(|ui| {
                                    jump |= ui.small_button(&row.location).clicked();
                                    let color =
                                        if matches!(row.status, Filter::Missing | Filter::Modified)
                                        {
                                            ui.visuals().warn_fg_color
                                        } else {
                                            ui.visuals().text_color()
                                        };
                                    ui.colored_label(color, format!("{:?}", row.status));
                                    choose = ui
                                        .add_enabled(
                                            row.editable,
                                            egui::Button::new("Choose…").small(),
                                        )
                                        .on_hover_text("Replace this frame only")
                                        .clicked();
                                });
                                ui.horizontal(|ui| {
                                    if row.duplicate {
                                        ui.colored_label(
                                            ui.visuals().warn_fg_color,
                                            "Duplicate name",
                                        );
                                    }
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(&row.details).weak().small(),
                                        )
                                        .truncate(),
                                    )
                                    .on_hover_text(&row.details);
                                });
                                if jump || choose {
                                    action = Some((row.spread, row.id.clone(), choose));
                                }
                            }
                        });
                    }
                },
            );
        if let Some((spread, id, choose)) = action {
            self.reveal_on_canvas(spread, Some(id.clone()));
            if choose {
                self.choose_replacement_image(&id);
            }
        }
    }
}
