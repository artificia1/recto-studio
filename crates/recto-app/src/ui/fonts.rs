use super::StudioApp;
use egui::{Button, ScrollArea, TextEdit};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};

struct Face {
    label: String,
    search: String,
    path: PathBuf,
    index: u32,
}

fn installed_faces() -> Vec<Face> {
    let mut database = fontdb::Database::new();
    database.load_system_fonts();
    let mut faces: Vec<_> = database
        .faces()
        .filter_map(|face| {
            let path = match &face.source {
                fontdb::Source::File(path) | fontdb::Source::SharedFile(path, _) => path.clone(),
                fontdb::Source::Binary(_) => return None,
            };
            let family = &face.families.first()?.0;
            let style = face
                .post_script_name
                .split_once('-')
                .map(|(_, style)| style)
                .unwrap_or("Regular");
            let label = format!("{family} · {style}");
            let search = format!("{label} {}", face.post_script_name).to_lowercase();
            Some(Face {
                label,
                search,
                path,
                index: face.index,
            })
        })
        .collect();
    faces.sort_by(|a, b| a.search.cmp(&b.search));
    faces
}

#[derive(Default)]
pub(super) struct FontBrowser {
    pub open: bool,
    pub skipped: Vec<String>,
    pub document: u64,
    faces: Option<Vec<Face>>,
    pending: Option<Receiver<Vec<Face>>>,
    query: String,
    matches: Vec<usize>,
    error: Option<String>,
}

impl FontBrowser {
    fn scan(&mut self, ctx: &egui::Context) {
        let (tx, rx) = mpsc::sync_channel(1);
        let ctx = ctx.clone();
        self.error = None;
        match std::thread::Builder::new()
            .name("recto-font-list".into())
            .spawn(move || {
                crate::lower_background_thread_priority();
                let _ = tx.send(installed_faces());
                ctx.request_repaint();
            }) {
            Ok(_) => self.pending = Some(rx),
            Err(e) => self.error = Some(format!("Unable to list fonts: {e}")),
        }
    }

    fn filter(&mut self) {
        let query = self.query.trim().to_lowercase();
        self.matches.clear();
        if let Some(faces) = &self.faces {
            self.matches
                .extend(faces.iter().enumerate().filter_map(|(i, face)| {
                    query
                        .split_whitespace()
                        .all(|word| face.search.contains(word))
                        .then_some(i)
                }));
        }
    }

    fn update(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.pending {
            match rx.try_recv() {
                Ok(faces) => {
                    self.faces = Some(faces);
                    self.pending = None;
                    self.filter();
                }
                Err(TryRecvError::Disconnected) => {
                    self.error = Some("Could not scan installed fonts.".into());
                    self.pending = None;
                }
                Err(TryRecvError::Empty) => {}
            }
        } else if self.faces.is_none() && self.error.is_none() {
            self.scan(ctx);
        }
    }
}

impl StudioApp {
    pub(super) fn choose_font_files(&mut self, ctx: &egui::Context) {
        if let Some(files) = rfd::FileDialog::new()
            .add_filter("Font files", &["ttf", "otf", "ttc", "otc", "woff", "woff2"])
            .add_filter("All files", &["*"])
            .pick_files()
        {
            self.start_font_import(ctx, files.into_iter().map(|path| (path, None)).collect());
        }
    }

    pub(super) fn render_font_browser(&mut self, ctx: &egui::Context) {
        let browser = &mut self.font_browser;
        if browser.document != self.session.document_generation {
            browser.skipped.clear();
            browser.document = self.session.document_generation;
        }
        if !browser.open {
            return;
        }
        browser.update(ctx);
        let mut open = true;
        let mut files = false;
        let mut picked = None;
        let ready = self.font_import.is_none();
        let embedded = self
            .session
            .state
            .embedded_fonts
            .as_deref()
            .unwrap_or_default();
        egui::Window::new("Font library")
            .open(&mut open)
            .resizable(false)
            .show(ctx, |ui| {
                ui.set_width(410.);
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(ready, Button::new("Import files…"))
                        .clicked()
                    {
                        files = true;
                    }
                    ui.weak("TTF   OTF   TTC   OTC   WOFF   WOFF2");
                    if !ready {
                        ui.spinner();
                    }
                });
                ui.add_space(4.);
                ui.label("Add fonts to this publication, then choose them under Typeface.");
                if !browser.skipped.is_empty() {
                    ui.collapsing(format!("Skipped fonts ({})", browser.skipped.len()), |ui| {
                        ScrollArea::vertical()
                            .id_salt("font-errors")
                            .max_height(86.)
                            .show(ui, |ui| {
                                for reason in &browser.skipped {
                                    ui.label(reason);
                                }
                            });
                    });
                }
                if !embedded.is_empty() {
                    ui.collapsing(format!("In this document ({})", embedded.len()), |ui| {
                        ScrollArea::vertical()
                            .id_salt("document-fonts")
                            .max_height(96.)
                            .show(ui, |ui| {
                                for font in embedded.iter().rev() {
                                    ui.label(
                                        egui::RichText::new(&font.family)
                                            .family(egui::FontFamily::Name(
                                                font.family.to_ascii_lowercase().into(),
                                            ))
                                            .size(16.),
                                    );
                                }
                            });
                    });
                }
                ui.separator();
                ui.horizontal(|ui| {
                    ui.strong("Installed fonts");
                    if browser.pending.is_some() {
                        ui.spinner();
                    } else {
                        ui.weak(format!("{} faces", browser.matches.len()));
                        if ui.small_button("Refresh").clicked() {
                            browser.scan(ctx);
                        }
                    }
                });
                if ui
                    .add(
                        TextEdit::singleline(&mut browser.query)
                            .desired_width(f32::INFINITY)
                            .hint_text("Search by family or style"),
                    )
                    .changed()
                {
                    browser.filter();
                }
                if let Some(error) = &browser.error {
                    ui.label(error);
                }
                if let Some(faces) = &browser.faces {
                    if browser.matches.is_empty() {
                        ui.weak("No matching fonts. Try another search or import files.");
                    }
                    let height = 25.;
                    ScrollArea::vertical()
                        .id_salt("installed-fonts")
                        .max_height(240.)
                        .show_rows(ui, height, browser.matches.len(), |ui, range| {
                            for i in range {
                                let face = &faces[browser.matches[i]];
                                let row = Button::selectable(false, &face.label)
                                    .shortcut_text("Add")
                                    .truncate()
                                    .min_size(egui::vec2(ui.available_width(), height));
                                if ui
                                    .add_enabled(ready, row)
                                    .on_hover_text(face.path.display().to_string())
                                    .clicked()
                                {
                                    picked = Some((face.path.clone(), Some(face.index)));
                                }
                            }
                        });
                }
                ui.separator();
                ui.weak("Fonts must allow embedding in editable documents.");
            });
        browser.open = open;
        if files {
            self.choose_font_files(ctx);
        }
        if let Some(face) = picked {
            self.start_font_import(ctx, vec![face]);
        }
    }
}
