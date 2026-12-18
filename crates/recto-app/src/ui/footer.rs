use super::*;
use crate::gpu_canvas::Plate;

impl StudioApp {
    pub(super) fn render_footer(&mut self, ui: &mut egui::Ui) {
        let status_frame = Frame::NONE
            .fill(if self.session.appearance.theme == Theme::Dark {
                Color32::from_gray(22)
            } else {
                ui.visuals().faint_bg_color
            })
            .inner_margin(Margin {
                left: 10,
                right: 10,
                top: 3,
                bottom: 3,
            })
            .stroke(Stroke::new(
                1.0,
                ui.visuals().widgets.noninteractive.bg_stroke.color,
            ));
        egui::Panel::bottom("status_bar")
            .exact_size(46.)
            .frame(status_frame)
            .show(ui, |ui| {
                let wide = ui.available_width() > 1100.;
                ui.spacing_mut().interact_size.y = 18.;
                ui.horizontal(|ui| {
                    ui.set_height(38.);
                    let success = if ui.visuals().dark_mode {
                        Color32::from_rgb(94, 207, 166)
                    } else {
                        Color32::from_rgb(0, 105, 78)
                    };
                    let (save_status, save_color) = if self.project_load.is_some() {
                        ui.spinner();
                        ("Opening…", ui.visuals().text_color())
                    } else if let Some(job) = &self.project_save {
                        ui.spinner();
                        (
                            if job.export_label.is_some() {
                                "Exporting…"
                            } else {
                                "Saving…"
                            },
                            ui.visuals().text_color(),
                        )
                    } else if self.session.current_file.is_none() {
                        ("Unsaved", ui.visuals().text_color())
                    } else if self.session.dirty {
                        ("Modified", ui.visuals().text_color())
                    } else {
                        ("Saved locally", success)
                    };
                    ui.label(
                        egui::RichText::new(save_status)
                            .size(11.0)
                            .color(save_color),
                    );
                    ui.separator();
                    let issues = self.session.preflight_issues().len();
                    let errors = self.session.preflight_error_count();
                    let warnings = issues.saturating_sub(errors);
                    let (preflight, color) = if issues == 0 {
                        ("Preflight: No errors".to_owned(), success)
                    } else {
                        let summary =
                            |n, noun| format!("{n} {noun}{}", if n == 1 { "" } else { "s" });
                        let mut parts = Vec::new();
                        if errors > 0 {
                            parts.push(summary(errors, "error"));
                        }
                        if warnings > 0 {
                            parts.push(summary(warnings, "warning"));
                        }
                        (
                            format!("Preflight · {}", parts.join(" · ")),
                            if errors > 0 {
                                ui.visuals().error_fg_color
                            } else {
                                ui.visuals().warn_fg_color
                            },
                        )
                    };
                    if ui
                        .add(
                            egui::Button::new(
                                egui::RichText::new(preflight).size(11.0).color(color),
                            )
                            .frame(false),
                        )
                        .clicked()
                    {
                        self.preflight_frame_filter = None;
                        self.session.right_tab = RightTab::Preflight;
                        self.show_inspector = true;
                    }
                    ui.separator();
                    let details = &self.session.state.settings;
                    let label = |ui: &mut egui::Ui, text: String| {
                        ui.label(egui::RichText::new(text).weak().size(11.));
                    };
                    if let Some(spread) = self.session.active_spread() {
                        if let (Some(a), Some(b)) = (spread.pages.first(), spread.pages.last()) {
                            label(
                                ui,
                                if a.page_number == b.page_number {
                                    format!("Page {}", a.page_number)
                                } else {
                                    format!("Pages {}–{}", a.page_number, b.page_number)
                                },
                            );
                        }
                    }
                    if wide {
                        label(
                            ui,
                            format!(
                                "Margins: {}/{} mm",
                                details.margins.inside_mm, details.margins.outside_mm
                            ),
                        );
                        label(ui, format!("Bleed: {} mm", details.bleed_mm));
                    }
                    label(
                        ui,
                        format!(
                            "Tool: {}",
                            self.session
                                .tool
                                .label()
                                .split(" (")
                                .next()
                                .unwrap_or_default()
                                .to_uppercase()
                        ),
                    );
                    let room = ui.available_width() - 387.;
                    if room > 25. {
                        let message = &self.session.status_message;
                        let text = if self.gpu_cache.preparing_text()
                            && !self.session.pdf_proof_mode
                            && !self.session.preview_plate.is_process()
                        {
                            "Preparing page text…"
                        } else if message == "Pure-Rust GPU Studio ready." {
                            ""
                        } else {
                            message
                        };
                        ui.add_sized(
                            [room, 20.],
                            egui::Label::new(egui::RichText::new(text).size(11.).weak()).truncate(),
                        )
                        .on_hover_text(message);
                    }
                    self.display_controls(ui);
                });
            });
    }

    fn display_controls(&mut self, ui: &mut egui::Ui) {
        let session = &mut self.session;
        let mut quality = if session.pdf_proof_mode {
            "High"
        } else if session.fast_display {
            "Fast"
        } else {
            "Typical"
        };
        ui.allocate_ui_with_layout(
            Vec2::new(72., 38.),
            egui::Layout::top_down(egui::Align::Center),
            |ui| {
                ui.label(egui::RichText::new("Display").size(11.).weak());
                egui::ComboBox::from_id_salt("display_quality")
                    .selected_text(quality)
                    .width(70.)
                    .show_ui(ui, |ui| {
                        for (choice, detail) in [
                            ("Fast", "Skip image decoding and show image frames"),
                            ("Typical", "Editable canvas"),
                            ("High", "Render the PDF proof"),
                        ] {
                            if ui
                                .selectable_value(&mut quality, choice, choice)
                                .on_hover_text(detail)
                                .clicked()
                            {
                                session.fast_display = quality == "Fast";
                                session.pdf_proof_mode = quality == "High";
                                if quality == "Fast" {
                                    session.preview_plate = Plate::All;
                                }
                            }
                        }
                    });
            },
        );
        let plates = [
            (Plate::All, "All (CMYK)"),
            (Plate::Cyan, "Cyan"),
            (Plate::Magenta, "Magenta"),
            (Plate::Yellow, "Yellow"),
            (Plate::Black, "Black (K)"),
            (Plate::Spot, "Spot & Finishing"),
        ];
        let plate_hint = "Estimated process colors from the RGB proof. Spot view marks tagged frames. Verify separations in your print workflow.";
        ui.allocate_ui_with_layout(
            Vec2::new(115., 38.),
            egui::Layout::top_down(egui::Align::Center),
            |ui| {
                ui.label(egui::RichText::new("Plates").size(11.).weak());
                let selected = plates
                    .iter()
                    .find(|(p, _)| *p == session.preview_plate)
                    .unwrap()
                    .1;
                egui::ComboBox::from_id_salt("ink_plate")
                    .selected_text(selected)
                    .width(114.)
                    .show_ui(ui, |ui| {
                        for (plate, name) in plates {
                            if ui
                                .selectable_value(&mut session.preview_plate, plate, name)
                                .changed()
                                && plate.is_process()
                            {
                                session.fast_display = false;
                            }
                        }
                    })
                    .response
                    .on_hover_text(plate_hint);
            },
        );
        let enabled = session.tac_overlay;
        let toggle = egui::Button::selectable(
            enabled,
            if enabled {
                "TAC Heatmap: ON"
            } else {
                "TAC Heatmap: OFF"
            },
        )
        .frame_when_inactive(true);
        let hint = "Highlight frame colors above the document’s total ink limit. Excludes image pixels and overlapping inks.";
        if ui
            .add_sized([116., 22.], toggle)
            .on_hover_text(hint)
            .clicked()
        {
            session.tac_overlay = !enabled;
        }
        ui.separator();
        ui.label(
            egui::RichText::new(concat!("v", env!("CARGO_PKG_VERSION")))
                .weak()
                .size(11.),
        );
    }
}
