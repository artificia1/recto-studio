use super::*;
use egui::{Button, RichText, Ui};

impl StudioApp {
    pub(super) fn inspector_tabs(&mut self, ui: &mut Ui) {
        let tabs = [
            (RightTab::Properties, 59.),
            (RightTab::Styles, 44.),
            (RightTab::Pages, 44.),
            (RightTab::Layers, 46.),
            (RightTab::Links, 41.),
            (RightTab::Templates, 62.),
            (RightTab::Setup, 44.),
        ];
        let height = if self.session.appearance.compact {
            29.
        } else {
            35.
        };
        let (row, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::hover());
        let row = row.expand2(Vec2::new(13., 0.));
        let bar = ui.visuals().faint_bg_color;
        let accent = ui.visuals().selection.stroke.color;
        ui.painter().rect_filled(row, 0, bar);
        ui.painter().hline(
            row.x_range(),
            row.bottom(),
            ui.visuals().widgets.noninteractive.bg_stroke,
        );
        let mut x = row.left();
        for (tab, fraction) in tabs {
            let width = fraction * row.width() / 340.;
            let r = Rect::from_min_size(Pos2::new(x, row.top()), Vec2::new(width, height));
            x += width;
            let response = ui.interact(r, ui.scope_id().with(tab.label()), Sense::click());
            if response.clicked() {
                self.session.right_tab = tab;
            }
            let selected = self.session.right_tab == tab;
            let color = if selected {
                ui.painter().rect_filled(r, 0, ui.visuals().panel_fill);
                ui.painter()
                    .hline(r.x_range(), r.bottom() - 1., Stroke::new(2., accent));
                accent
            } else if response.hovered() {
                ui.visuals().text_color()
            } else {
                ui.visuals().weak_text_color()
            };
            let font = FontId::proportional((11. * row.width() / 340.).clamp(9., 11.));
            let label = if row.width() < 295. {
                match tab {
                    RightTab::Properties => "Props",
                    RightTab::Templates => "Layouts",
                    _ => tab.label(),
                }
            } else {
                tab.label()
            };
            ui.painter().with_clip_rect(r).text(
                r.center(),
                Align2::CENTER_CENTER,
                label,
                font,
                color,
            );
            response.on_hover_text(tab.label());
        }
        ui.add_space(12.);
    }

    pub(super) fn templates_panel(&mut self, ui: &mut Ui) {
        ui.heading("Templates");
        ui.weak("Add an editable spread to this publication.");
        for tpl in self.session.templates() {
            ui.add_space(8.);
            ui.separator();
            ui.strong(tpl.name);
            ui.weak(tpl.description);
            ui.push_id(tpl.id, |ui| {
                if ui.button("Add spread").clicked() {
                    self.finish_canvas_text_edit();
                    if let Err(e) = self.session.insert_template_spread(tpl.id) {
                        self.session.status_message = e;
                    } else {
                        self.show_spread_overview = false;
                        self.session.pan_px = [0.; 2];
                        self.session.select_single(None);
                    }
                }
            });
        }
    }

    pub(super) fn document_strip(&self, ui: &mut Ui) {
        let state = &self.session.state;
        let s = &state.settings;
        let m = &s.margins;
        let mode = if s.facing_pages { "Facing" } else { "Single" };
        let preset = match s.preset {
            PagePreset::A4 => "A4",
            PagePreset::UsLetter => "US Letter",
            PagePreset::BookTrade6x9 => "Trade",
            PagePreset::Digest55x85 => "Digest",
            PagePreset::ZineA5 => "A5",
            PagePreset::Custom => "Custom",
        };
        let stroke = ui.visuals().widgets.hovered.bg_stroke;
        Frame::new()
            .corner_radius(3)
            .stroke(stroke)
            .fill(ui.visuals().panel_fill)
            .inner_margin(Margin::symmetric(5, 1))
            .show(ui, |ui| {
                ui.label(
                    RichText::new("DOCUMENT")
                        .size(9.)
                        .weak()
                        .extra_letter_spacing(0.5),
                );
            });
        for (i, (label, value)) in [
            (
                "PAGE SIZE:",
                format!(
                    "{preset} ({} × {} mm)",
                    (s.width_mm * 10.).round() / 10.,
                    (s.height_mm * 10.).round() / 10.
                ),
            ),
            ("SPREADS:", format!("{} ({mode})", state.spreads.len())),
            ("BLEED:", format!("{} mm", s.bleed_mm)),
            (
                "MARGINS:",
                format!(
                    "T: {} · B: {} · In: {} · Out: {} mm",
                    m.top_mm, m.bottom_mm, m.inside_mm, m.outside_mm
                ),
            ),
        ]
        .into_iter()
        .enumerate()
        {
            ui.add_space(5.);
            if i != 0 {
                ui.separator();
                ui.add_space(5.);
            }
            ui.label(
                RichText::new(label)
                    .weak()
                    .size(10.)
                    .extra_letter_spacing(0.35),
            );
            ui.label(RichText::new(value).strong().size(12.));
        }
    }

    pub(super) fn document_overview(&mut self, ui: &mut Ui) {
        let state = &self.session.state;
        let s = &state.settings;
        let pages: usize = state.spreads.iter().map(|sp| sp.pages.len()).sum();
        let mode = if s.facing_pages { "Facing" } else { "Single" };
        let paper = page_preset_dimension(&s.preset);
        let paper = paper.name.split(" (").next().unwrap_or("Custom");
        ui.label(RichText::new("Document overview").strong().size(16.));
        ui.add_space(6.);
        ui.label(
            RichText::new("Select an object on the page to edit its properties.")
                .weak()
                .size(11.),
        );
        ui.add_space(11.);
        let input = ui.visuals().extreme_bg_color;
        let border = ui.visuals().widgets.noninteractive.bg_stroke;
        let accent = ui.visuals().selection.stroke.color;
        let mut setup = false;
        Frame::new()
            .fill(input)
            .corner_radius(8)
            .stroke(border)
            .inner_margin(10)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    let page = Vec2::new(s.width_mm as f32, s.height_mm as f32);
                    let size = (page * (34. / page.max_elem().max(1.))).max(Vec2::splat(7.));
                    let faces = if s.facing_pages {
                        &[-0.5, 0.5][..]
                    } else {
                        &[0.0][..]
                    };
                    let w = (size.x * faces.len() as f32 + 14.).max(48.);
                    let (area, _) = ui.allocate_exact_size(Vec2::new(w, 46.), Sense::hover());
                    ui.painter()
                        .rect_filled(area, 4, ui.visuals().selection.bg_fill);
                    for f in faces {
                        let r = Rect::from_center_size(
                            area.center() + Vec2::new(f * (size.x + 2.), 0.),
                            size,
                        );
                        ui.painter()
                            .rect(r, 2, input, Stroke::new(1., accent), StrokeKind::Inside);
                    }
                    ui.add_space(7.);
                    ui.vertical(|ui| {
                        ui.add_space(4.);
                        ui.label(RichText::new(paper).strong().size(14.));
                        ui.label(
                            RichText::new(format!("{} × {} mm", s.width_mm, s.height_mm))
                                .weak()
                                .size(11.),
                        );
                    });
                });
                ui.add_space(4.);
                ui.separator();
                ui.add_space(3.);
                for (label, value) in [
                    ("Pages", format!("{pages} · {mode}")),
                    ("Bleed", format!("{} mm", s.bleed_mm)),
                    (
                        "Columns",
                        if s.column_count > 1 {
                            format!("{} · {} mm gutter", s.column_count, s.column_gutter_mm)
                        } else {
                            "1".into()
                        },
                    ),
                ] {
                    ui.horizontal(|ui| {
                        ui.set_height(18.);
                        ui.label(RichText::new(label).weak().size(11.));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(RichText::new(value).size(11.));
                        });
                    });
                }
                ui.add_space(3.);
                setup = ui
                    .add_sized(
                        [ui.available_width(), 28.],
                        Button::new("Page setup").right_text(">").corner_radius(4),
                    )
                    .clicked();
            });
        if setup {
            self.session.right_tab = RightTab::Setup;
        }
    }
}
