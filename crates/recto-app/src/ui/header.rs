use super::*;
use egui::{containers::menu::MenuButton, Button, RichText, Ui};

#[derive(Clone, Copy)]
enum Action {
    Quick,
    Find,
    Fullscreen,
    Appearance,
}

fn icon_button(ui: &mut Ui, action: Action, label: &str, expanded: bool) -> bool {
    let response = ui.add_sized(
        [if expanded { 104. } else { 29. }, 28.],
        Button::new(if expanded { label } else { "" }),
    );
    if !expanded {
        let p = ui.painter();
        let c = response.rect.center();
        let pen = Stroke::new(1.3, ui.visuals().text_color());
        let line = |a: (f32, f32), b: (f32, f32)| {
            p.line_segment([c + Vec2::from(a), c + Vec2::from(b)], pen);
        };
        match action {
            Action::Quick => {
                for y in [-5., 0., 5.] {
                    line((-6., y), (-5., y));
                    line((-3., y), (6., y));
                }
            }
            Action::Find => {
                p.circle_stroke(c - Vec2::splat(1.5), 4.5, pen);
                line((2., 2.), (6., 6.));
            }
            Action::Fullscreen => {
                for x in [-6., 6.] {
                    for y in [-6., 6.] {
                        line((x, y), (x * 0.4, y));
                        line((x, y), (x, y * 0.4));
                    }
                }
            }
            Action::Appearance => {
                p.circle_stroke(c, 6., pen);
                for (x, y) in [(-3., -1.), (0., -3.), (3., -1.), (-1., 2.)] {
                    p.circle_filled(c + Vec2::new(x, y), 0.95, pen.color);
                }
            }
        }
    }
    response.on_hover_text(label).clicked()
}

fn triangle(ui: &Ui, center: Pos2, direction: Vec2, color: Color32) {
    let normal = Vec2::new(-direction.y, direction.x);
    let base = center - direction * 2.5;
    ui.painter().add(egui::Shape::convex_polygon(
        vec![
            base + normal * 3.5,
            base - normal * 3.5,
            center + direction * 3.,
        ],
        color,
        Stroke::NONE,
    ));
}

fn turn(ui: &mut Ui, redo: bool) -> bool {
    let response = ui.add_sized([21., 28.], Button::new(""));
    let center = response.rect.center();
    let sign = if redo { -1. } else { 1. };
    let color = ui.visuals().text_color();
    let path = (0..=18)
        .map(|i| {
            let a = -1.45 + i as f32 * 0.3;
            center + Vec2::new(sign * a.cos(), a.sin()) * 4.
        })
        .collect();
    ui.painter()
        .add(egui::Shape::line(path, Stroke::new(1.2, color)));
    let tip = center + Vec2::new(-3. * sign, -3.);
    ui.painter()
        .line_segment([tip, tip + Vec2::new(-sign, 3.)], Stroke::new(1.3, color));
    ui.painter().line_segment(
        [tip, tip + Vec2::new(3. * sign, 0.)],
        Stroke::new(1.3, color),
    );
    response
        .on_hover_text(if redo {
            "Redo (Ctrl+Y)"
        } else {
            "Undo (Ctrl+Z)"
        })
        .clicked()
}

fn spread_arrow(ui: &mut Ui, enabled: bool, next: bool) -> bool {
    let response = ui.add_enabled(enabled, Button::new("").min_size(Vec2::new(23., 28.)));
    triangle(
        ui,
        response.rect.center(),
        Vec2::new(if next { 1. } else { -1. }, 0.),
        if enabled {
            ui.visuals().text_color()
        } else {
            ui.visuals().weak_text_color()
        },
    );
    response
        .on_hover_text(if next {
            "Next spread"
        } else {
            "Previous spread"
        })
        .clicked()
}

impl StudioApp {
    pub(super) fn render_top_bar(&mut self, ui: &mut Ui) {
        let width = ui.available_width();
        let narrow = width <= 1250.;
        let frame = Frame::NONE
            .fill(ui.visuals().panel_fill)
            .inner_margin(Margin::symmetric(11, 7))
            .stroke(ui.visuals().widgets.noninteractive.bg_stroke);
        egui::Panel::top("top_control_bar")
            .exact_size(if narrow { 76. } else { 44. })
            .frame(frame)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = Vec2::new(6., 4.);
                ui.spacing_mut().interact_size.y = 28.;
                ui.spacing_mut().button_padding = Vec2::new(6., 3.);
                ui.horizontal(|ui| {
                    let logo = self.logo.get_or_insert_with(|| {
                        let img = image::load_from_memory(include_bytes!(
                            "../../../../public/logo-192.png"
                        ))
                        .expect("bundled logo")
                        .thumbnail(32, 32)
                        .to_rgba8();
                        ui.ctx().load_texture(
                            "recto-logo",
                            egui::ColorImage::from_rgba_unmultiplied([32, 32], &img),
                            Default::default(),
                        )
                    });
                    ui.image((logo.id(), Vec2::splat(16.)));
                    ui.label(
                        RichText::new("RECTO")
                            .strong()
                            .size(13.)
                            .extra_letter_spacing(1.6),
                    );
                    if width > 1580. {
                        ui.weak("STUDIO");
                    }
                    let title_width = (ui.available_width()
                        - 384.
                        - if narrow {
                            0.
                        } else if width > 1580. {
                            862.
                        } else if width > 1400. {
                            661.
                        } else {
                            567.
                        })
                    .max(84.);
                    let title_width = if narrow {
                        title_width - 4.
                    } else {
                        title_width
                    };
                    let title = ui.add_sized(
                        [title_width, 28.],
                        egui::TextEdit::singleline(&mut self.session.state.settings.title)
                            .margin(Vec2::new(7., 6.))
                            .font(FontId::proportional(11.)),
                    );
                    if title.changed() {
                        self.session.dirty = true;
                        self.title_edited = true;
                    }
                    if title.lost_focus() {
                        self.finish_title_edit();
                    }
                    ui.add_space(4.);
                    ui.scope(|ui| {
                        ui.spacing_mut().item_spacing.x = 0.;
                        if turn(ui, false) {
                            self.session.undo();
                        }
                        if turn(ui, true) {
                            self.session.redo();
                        }
                        if ui.button("?").on_hover_text("Keyboard shortcuts").clicked() {
                            self.show_shortcuts = true;
                        }
                    });
                    ui.scope(|ui| {
                        ui.spacing_mut().item_spacing.x = 0.;
                        let cur = self.session.state.active_spread_index;
                        let count = self.session.state.spreads.len();
                        if spread_arrow(ui, cur > 0, false) {
                            self.open_spread(cur - 1);
                        }
                        if ui
                            .add_sized(
                                [64., 28.],
                                Button::new(
                                    RichText::new(format!("Sp. {}/{}", cur + 1, count)).weak(),
                                ),
                            )
                            .on_hover_text("Go to page or heading (Ctrl+G)")
                            .clicked()
                        {
                            self.show_outline();
                        }
                        if spread_arrow(ui, cur + 1 < count, true) {
                            self.open_spread(cur + 1);
                        }
                    });
                    self.paper_and_zoom(ui);
                    if !narrow {
                        self.header_actions(ui, width);
                    }
                });
                if narrow {
                    ui.horizontal(|ui| self.header_actions(ui, width));
                }
            });
        if self.show_shortcuts {
            egui::Window::new("Keyboard shortcuts")
                .open(&mut self.show_shortcuts)
                .resizable(false)
                .show(ui.ctx(), |ui| {
                    egui::Grid::new("shortcut_list")
                        .spacing([32., 7.])
                        .show(ui, |ui| {
                            for (key, name) in [
                                ("Ctrl+S", "Save publication"),
                                ("Ctrl+Z / Ctrl+Y", "Undo / redo"),
                                ("Ctrl+G", "Go to page or heading"),
                                ("Ctrl+K", "Quick Apply"),
                                ("Ctrl+F", "Find / Change"),
                                ("V / A", "Select / direct select"),
                                ("T / P", "Type / pen"),
                                ("R / O / L", "Rectangle / ellipse / line"),
                                ("H / Z", "Pan / zoom"),
                                ("W", "Preview without guides"),
                            ] {
                                ui.strong(key);
                                ui.label(name);
                                ui.end_row();
                            }
                        });
                });
        }
    }

    fn header_actions(&mut self, ui: &mut Ui, width: f32) {
        let wide = width > 1580.;
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.x = 0.;
            if ui.button("New").clicked() {
                self.begin_new();
            }
            let menu = MenuButton::from_button(Button::new("").min_size(Vec2::new(25., 28.)))
                .ui(ui, |ui| {
                    for (label, preset, facing) in [
                        ("Blank editorial magazine · A4", PagePreset::A4, true),
                        ("Blank novel · Trade 6 × 9", PagePreset::BookTrade6x9, true),
                        ("Blank magazine · US Letter", PagePreset::UsLetter, true),
                        ("Blank digest · 5.5 × 8.5", PagePreset::Digest55x85, true),
                        ("Blank zine · A5", PagePreset::ZineA5, true),
                        ("Single sheet / poster · A4", PagePreset::A4, false),
                    ] {
                        if ui.button(label).clicked() {
                            self.session.new_preset = preset;
                            self.session.new_facing = facing;
                            self.begin_new();
                            ui.close();
                        }
                    }
                })
                .0
                .on_hover_text("Publication presets");
            triangle(ui, menu.rect.center(), Vec2::Y, ui.visuals().text_color());
        });
        if ui
            .button("Save")
            .on_hover_text("Save publication (Ctrl+S)")
            .clicked()
        {
            self.save_current(ui.ctx());
        }
        let file = MenuButton::from_button(Button::new("File    "))
            .ui(ui, |ui| self.file_menu(ui))
            .0;
        triangle(
            ui,
            file.rect.right_center() - Vec2::new(8., 0.),
            Vec2::Y,
            ui.visuals().text_color(),
        );
        if icon_button(ui, Action::Quick, "Quick Apply", wide) {
            self.session.modal = Some(ModalDialog::QuickApply);
        }
        if icon_button(ui, Action::Find, "Find", wide) {
            self.session.modal = Some(ModalDialog::FindChange);
        }
        if ui
            .add_sized([64., 28.], Button::new("History"))
            .on_hover_text("Review edits and recovery checkpoints")
            .clicked()
        {
            self.open_history();
        }
        let live = self.collaboration.is_some();
        let button = ui.button(if live { "    Live" } else { "    Collaborate" });
        ui.painter().circle_filled(
            button.rect.left_center() + Vec2::new(9., 0.),
            3.5,
            if live {
                Color32::from_rgb(16, 185, 129)
            } else {
                Color32::from_rgb(107, 114, 128)
            },
        );
        if button.clicked() {
            self.show_inspector = true;
            self.session.right_tab = RightTab::Collab;
        }
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.x = 0.;
            let bg = if ui.visuals().dark_mode {
                Color32::from_rgb(7, 104, 170)
            } else {
                Color32::from_rgb(0, 99, 162)
            };
            let primary = |text: &'static str| {
                Button::new(RichText::new(text).strong().color(Color32::WHITE))
                    .fill(bg)
                    .stroke(Stroke::NONE)
            };
            if ui
                .add(primary("Export PDF"))
                .on_hover_text("Export clean proof PDF")
                .clicked()
            {
                if let Some(path) = FileDialog::new().add_filter("PDF", &["pdf"]).save_file() {
                    self.start_pdf_export(ui.ctx(), path, "proof");
                }
            }
            let menu = MenuButton::from_button(primary("").min_size(Vec2::new(26., 28.)))
                .ui(ui, |ui| self.export_menu(ui))
                .0
                .on_hover_text("More export formats");
            triangle(ui, menu.rect.center(), Vec2::Y, Color32::WHITE);
        });
        if icon_button(ui, Action::Fullscreen, "Fullscreen", wide) {
            let full = ui.input(|input| input.viewport().fullscreen.unwrap_or(false));
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::Fullscreen(!full));
        }
        if icon_button(ui, Action::Appearance, "Appearance", width > 1400.) {
            self.session.modal = Some(ModalDialog::Appearance);
        }
    }

    fn begin_new(&mut self) {
        self.finish_canvas_text_edit();
        self.discard_for_new = false;
        self.session.modal = Some(ModalDialog::NewProject);
    }

    pub(super) fn save_current(&mut self, ctx: &egui::Context) {
        if let Some(path) = self.session.current_file.clone() {
            self.start_project_save(ctx, path);
        } else if let Some(p) = FileDialog::new()
            .add_filter("Recto Publication", &["recto", "rectoarchive"])
            .save_file()
        {
            self.start_project_save(ctx, p);
        }
    }

    fn paper_and_zoom(&mut self, ui: &mut Ui) {
        let settings = &self.session.state.settings;
        let paper = match settings.preset {
            PagePreset::A4 => "A4 (210×297)",
            PagePreset::UsLetter => "US Letter",
            PagePreset::BookTrade6x9 => "Trade 6×9",
            PagePreset::Digest55x85 => "Digest",
            PagePreset::ZineA5 => "A5",
            PagePreset::Custom => "Custom",
        };
        egui::ComboBox::from_id_salt("paper_size")
            .width(104.0)
            .selected_text(paper)
            .show_ui(ui, |ui| {
                for preset in [
                    PagePreset::A4,
                    PagePreset::UsLetter,
                    PagePreset::BookTrade6x9,
                    PagePreset::Digest55x85,
                    PagePreset::ZineA5,
                ] {
                    let dimension = page_preset_dimension(&preset);
                    if ui
                        .selectable_label(
                            self.session.state.settings.preset == preset,
                            dimension.name,
                        )
                        .clicked()
                        && self.session.state.settings.preset != preset
                    {
                        let settings = &mut self.session.state.settings;
                        settings.preset = preset;
                        settings.width_mm = dimension.width_mm;
                        settings.height_mm = dimension.height_mm;
                        self.session.commit_mutation("Changed page size.");
                    }
                }
            });
        let zoom = if self.session.zoom == 1.0 {
            "Fit".into()
        } else {
            format!("{:.0}%", self.session.zoom * self.fit_ratio * 100.0)
        };
        egui::ComboBox::from_id_salt("view_zoom")
            .width(84.0)
            .selected_text(zoom)
            .show_ui(ui, |ui| {
                for (label, factor) in [
                    ("25%", 0.25),
                    ("50%", 0.5),
                    ("Fit", 0.0),
                    ("100%", 1.0),
                    ("150%", 1.5),
                    ("200%", 2.0),
                    ("400%", 4.0),
                ] {
                    let factor = if factor == 0. {
                        1.
                    } else {
                        (factor / self.fit_ratio).clamp(0.2, 6.)
                    };
                    if ui
                        .selectable_label(self.session.zoom == factor, label)
                        .clicked()
                    {
                        self.session.zoom = factor;
                        self.session.pan_px = [0.0; 2];
                    }
                }
            });
    }
    fn file_menu(&mut self, ui: &mut Ui) {
        if ui.button("New Publication…").clicked() {
            self.begin_new();
            ui.close();
        }
        if ui.button("Open (.recto / .rectoarchive)…").clicked() {
            if let Some(path) = FileDialog::new()
                .add_filter("Recto Project", &["recto", "rectoarchive", "json"])
                .pick_file()
            {
                self.request_document(ui.ctx(), unsaved::Action::Open(path));
            }
            ui.close();
        }
        if ui.button("Open Book Archive (.rectobook)…").clicked() {
            if let Some(path) = FileDialog::new()
                .add_filter("Recto Book", &["rectobook", "json"])
                .pick_file()
            {
                self.request_document(ui.ctx(), unsaved::Action::Book(path));
            }
            ui.close();
        }
        if ui.button("Save As (.recto / .rectoarchive)…").clicked() {
            if let Some(path) = FileDialog::new()
                .add_filter("Recto Project", &["recto", "rectoarchive"])
                .save_file()
            {
                self.start_project_save(ui.ctx(), path);
            }
            ui.close();
        }
        ui.separator();
        ui.menu_button("Import & Place", |ui| {
            if ui.button("Any Supported Format…").clicked() {
                if let Some(path) = FileDialog::new()
                    .add_filter(
                        "All Recto Formats",
                        &[
                            "idml",
                            "sla",
                            "gz",
                            "indd",
                            "pdf",
                            "xml",
                            "docx",
                            "md",
                            "markdown",
                            "txt",
                            "csv",
                            "tsv",
                            "xlf",
                            "xliff",
                            "rectobook",
                            "rectostyles",
                            "rectolayout",
                            "png",
                            "jpg",
                            "jpeg",
                            "webp",
                            "tif",
                            "tiff",
                            "svg",
                            "psd",
                        ],
                    )
                    .pick_file()
                {
                    self.request_import(ui.ctx(), path);
                }
                ui.close();
            }
            ui.separator();
            for (label, title, exts) in [
                ("InDesign Package (.idml)…", "InDesign IDML", &["idml"][..]),
                ("InDesign Recovery (.indd)…", "InDesign INDD", &["indd"][..]),
                (
                    "Scribus Document (.sla / .gz)…",
                    "Scribus",
                    &["sla", "gz"][..],
                ),
                (
                    "Word / Markdown / XML / TXT…",
                    "Manuscript",
                    &["docx", "md", "markdown", "xml", "txt"][..],
                ),
                ("Place PDF Pages (.pdf)…", "PDF Document", &["pdf"][..]),
                (
                    "Place Artwork / Photoshop (.png, .svg, .psd)…",
                    "Images & PSD",
                    &[
                        "png", "jpg", "jpeg", "webp", "tif", "tiff", "gif", "bmp", "svg", "psd",
                    ][..],
                ),
                (
                    "Data Merge Dataset (.csv / .tsv)…",
                    "Dataset",
                    &["csv", "tsv"][..],
                ),
                (
                    "XLIFF Translation (.xlf / .xliff)…",
                    "XLIFF",
                    &["xlf", "xliff"][..],
                ),
                (
                    "Style Set (.rectostyles)…",
                    "Styles",
                    &["rectostyles", "json"][..],
                ),
                (
                    "Spread Layout (.rectolayout)…",
                    "Layout",
                    &["rectolayout", "json"][..],
                ),
            ] {
                if ui.button(label).clicked() {
                    if let Some(path) = FileDialog::new().add_filter(title, exts).pick_file() {
                        let res = match label {
                            "Style Set (.rectostyles)…" => {
                                self.session.import_styles_path(&path).map(|_| ())
                            }
                            "Spread Layout (.rectolayout)…" => {
                                self.session.import_spread_layout_path(&path).map(|_| ())
                            }
                            _ => {
                                self.request_import(ui.ctx(), path);
                                Ok(())
                            }
                        };
                        if let Err(e) = res {
                            self.session.status_message = e;
                        }
                    }
                    ui.close();
                }
            }
        });
        if ui.button("Font library…").clicked() {
            self.font_browser.open = true;
            ui.close();
        }
        if ui.button("Save Recovery Checkpoint").clicked() {
            self.session.status_message = match self.session.save_recovery_checkpoint() {
                Ok(()) => "Saved crash recovery checkpoint.".into(),
                Err(e) => e,
            };
            ui.close();
        }
        if ui.button("Crash Recovery…").clicked() {
            self.session.modal = Some(ModalDialog::Recovery);
            ui.close();
        }
        ui.menu_button("Edit", |ui| {
            if ui.button("Undo (Ctrl+Z)").clicked() {
                self.session.undo();
                ui.close();
            }
            if ui.button("Redo (Ctrl+Y)").clicked() {
                self.session.redo();
                ui.close();
            }
            ui.separator();
            if ui.button("Go to page or heading (Ctrl+G)…").clicked() {
                self.show_outline();
                ui.close();
            }
            if ui.button("Find / Change (Ctrl+F)…").clicked() {
                self.session.modal = Some(ModalDialog::FindChange);
                ui.close();
            }
            if ui.button("Quick Apply (Ctrl+K)…").clicked() {
                self.session.modal = Some(ModalDialog::QuickApply);
                ui.close();
            }
            if ui.button("Story Editor…").clicked() {
                self.session.modal = Some(ModalDialog::StoryEditor);
                ui.close();
            }
        });

        ui.menu_button("Tools", |ui| {
            for mode in ToolMode::ALL {
                if ui
                    .selectable_label(mode == self.session.tool, mode.label())
                    .clicked()
                {
                    self.session.tool = mode;
                    ui.close();
                }
            }
        });
        ui.menu_button("Layout", |ui| {
            if ui.button("Add Page").clicked() {
                self.session.add_page();
                ui.close();
            }
            if ui.button("Booklet Imposition…").clicked() {
                self.session.modal = Some(ModalDialog::BookletImposition);
                ui.close();
            }
            if ui.button("Cover & Spine Calculator…").clicked() {
                self.session.modal = Some(ModalDialog::CoverSpine);
                ui.close();
            }
            if ui.button("Insert Equation (LaTeX)…").clicked() {
                self.session.modal = Some(ModalDialog::EquationEditor);
                ui.close();
            }
            if ui.button("Insert Barcode / QR…").clicked() {
                self.session.modal = Some(ModalDialog::BarcodeQr);
                ui.close();
            }
        });

        ui.menu_button("View", |ui| {
            if ui
                .selectable_label(self.show_spread_overview, "All spreads")
                .clicked()
            {
                self.toggle_spread_overview();
                ui.close();
            }
            if ui
                .selectable_label(self.show_inspector, "Inspector")
                .clicked()
            {
                self.show_inspector = !self.show_inspector;
                if self.show_inspector {
                    self.properties_target = None;
                }
                ui.close();
            }
            if ui
                .selectable_label(self.session.pdf_proof_mode, "PDF Proof")
                .clicked()
            {
                self.session.pdf_proof_mode = !self.session.pdf_proof_mode;
                ui.close();
            }
            if ui
                .selectable_label(self.session.show_guides, "Guides (W)")
                .clicked()
            {
                self.session.show_guides = !self.session.show_guides;
                ui.close();
            }
        });

        ui.menu_button("Panels", |ui| {
            let active = self.session.right_tab;
            for (group, tabs) in [
                (
                    "Document",
                    &[
                        (RightTab::Layers, "Layers"),
                        (RightTab::Links, "Artwork and font links"),
                        (RightTab::Setup, "Document setup"),
                        (RightTab::Swatches, "Swatches"),
                    ][..],
                ),
                (
                    "Publishing",
                    &[
                        (RightTab::Book, "Book"),
                        (RightTab::DataMerge, "Data merge"),
                        (RightTab::Translation, "Translation"),
                        (RightTab::References, "Document outline"),
                    ][..],
                ),
                (
                    "Production",
                    &[
                        (RightTab::Preflight, "Preflight"),
                        (RightTab::Proof, "Proof"),
                        (RightTab::Accessibility, "PDF accessibility"),
                    ][..],
                ),
                (
                    "Workflow",
                    &[
                        (RightTab::Scripts, "Scripts"),
                        (RightTab::Collab, "Collaboration"),
                    ][..],
                ),
            ] {
                ui.weak(group);
                for &(tab, name) in tabs {
                    if ui.selectable_label(active == tab, name).clicked() {
                        self.session.right_tab = tab;
                        self.show_inspector = true;
                        ui.close();
                    }
                }
                ui.add_space(3.0);
            }
        });
    }
    fn export_menu(&mut self, ui: &mut Ui) {
        for (label, preset) in [
            ("Standard / Proof PDF (Trim)…", "proof"),
            ("Screen PDF (Compressed)…", "screen"),
            ("Print-ready PDF (CMYK, Bleed & Marks)…", "press"),
            ("PDF/X-1a:2003…", "pdfx1a"),
            ("PDF/X-4…", "pdfx4"),
            ("Accessible PDF/UA-1…", "pdfua1"),
        ] {
            if ui.button(label).clicked() {
                if let Some(p) = FileDialog::new().add_filter("PDF", &["pdf"]).save_file() {
                    self.start_pdf_export(ui.ctx(), p, preset);
                }
                ui.close();
            }
        }
        ui.menu_button("Imposed Booklet PDF", |ui| {
            for (label, mode) in [
                ("Saddle-Stitch Signatures…", "saddle-stitch"),
                ("2-Up Sheets…", "2up"),
                ("Mini-Zine Sheet…", "mini-zine"),
            ] {
                if ui.button(label).clicked() {
                    if let Some(p) = FileDialog::new().add_filter("PDF", &["pdf"]).save_file() {
                        self.start_booklet_export(ui.ctx(), p, mode);
                    }
                    ui.close();
                }
            }
        });
        if ui
            .button("Full Wrap Cover PDF (Calculated Spine)…")
            .clicked()
        {
            if let Some(p) = FileDialog::new().add_filter("PDF", &["pdf"]).save_file() {
                if let Err(e) = self.session.export_cover_wrap_pdf_path(&p) {
                    self.session.status_message = e;
                }
            }
            ui.close();
        }
        if ui.button("Active Spread Image (300 DPI PNG)…").clicked() {
            if let Some(p) = FileDialog::new().add_filter("PNG", &["png"]).save_file() {
                self.start_document_write(
                    ui.ctx(),
                    p,
                    Some(PublicationExport::SpreadPng {
                        dpi: 300.0,
                        pasteboard: self.session.pasteboard_hex(),
                        show_guides: self.session.show_guides,
                    }),
                );
            }
            ui.close();
        }
        ui.separator();
        if ui.button("EPUB 3 (Reflowable)…").clicked() {
            if let Some(p) = FileDialog::new().add_filter("EPUB", &["epub"]).save_file() {
                self.start_document_write(
                    ui.ctx(),
                    p,
                    Some(PublicationExport::Epub {
                        fixed_layout: false,
                    }),
                );
            }
            ui.close();
        }
        if ui.button("EPUB 3 (Fixed Layout)…").clicked() {
            if let Some(p) = FileDialog::new().add_filter("EPUB", &["epub"]).save_file() {
                self.start_document_write(
                    ui.ctx(),
                    p,
                    Some(PublicationExport::Epub { fixed_layout: true }),
                );
            }
            ui.close();
        }
        if ui.button("HTML5 Flipbook (.html)…").clicked() {
            if let Some(p) = FileDialog::new().add_filter("HTML", &["html"]).save_file() {
                self.start_document_write(ui.ctx(), p, Some(PublicationExport::Flipbook));
            }
            ui.close();
        }
        ui.separator();
        if ui.button("Adobe InDesign Package (.idml)…").clicked() {
            if let Some(p) = FileDialog::new().add_filter("IDML", &["idml"]).save_file() {
                self.start_document_write(ui.ctx(), p, Some(PublicationExport::Idml));
            }
            ui.close();
        }
        if ui.button("InDesign Validation Kit (.zip)…").clicked() {
            if let Some(p) = FileDialog::new().add_filter("ZIP", &["zip"]).save_file() {
                self.start_document_write(ui.ctx(), p, Some(PublicationExport::IdmlValidationKit));
            }
            ui.close();
        }
        if ui.button("Print Package (.zip)…").clicked() {
            if let Some(p) = FileDialog::new().add_filter("ZIP", &["zip"]).save_file() {
                self.start_document_write(ui.ctx(), p, Some(PublicationExport::PrintPackage));
            }
            ui.close();
        }
        ui.separator();
        if ui.button("Editable Archive (.rectoarchive)…").clicked() {
            if let Some(p) = FileDialog::new()
                .add_filter("Recto Archive", &["rectoarchive"])
                .save_file()
            {
                self.start_project_save(ui.ctx(), p);
            }
            ui.close();
        }
        if ui.button("Style Set (.rectostyles)…").clicked() {
            if let Some(p) = FileDialog::new()
                .add_filter("Recto Styles", &["rectostyles"])
                .save_file()
            {
                if let Err(e) = self.session.export_styles_path(&p) {
                    self.session.status_message = e;
                }
            }
            ui.close();
        }
        if ui.button("Spread Layout Snippet (.rectolayout)…").clicked() {
            if let Some(p) = FileDialog::new()
                .add_filter("Recto Layout", &["rectolayout"])
                .save_file()
            {
                if let Err(e) = self.session.export_spread_layout_path(&p) {
                    self.session.status_message = e;
                }
            }
            ui.close();
        }
    }
}
