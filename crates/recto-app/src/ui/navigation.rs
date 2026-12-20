use super::{RightTab, StudioApp, StudioSession};
use egui::{Button, RichText, ScrollArea, TextEdit, Ui};
use recto_core::references::{publication_headings, PublicationHeading};
use recto_core::story::format_page_label;

#[derive(Default)]
pub(super) struct Outline {
    #[cfg(test)]
    pub(super) scans: usize,
    revision: Option<(u64, (u64, u64))>,
    headings: Vec<PublicationHeading>,
    query: String,
    matches: Vec<usize>,
    page: Option<(usize, String)>,
    focus: bool,
}

impl Outline {
    fn refresh(&mut self, session: &StudioSession) -> bool {
        let key = (session.document_generation, session.document_revision());
        if self.revision == Some(key) {
            return false;
        }
        let new_document = self.revision.is_none_or(|(doc, _)| doc != key.0);
        if new_document {
            self.query.clear();
        }
        #[cfg(test)]
        {
            self.scans += 1;
        }
        self.headings = publication_headings(&session.state);
        self.revision = Some(key);
        self.filter(session);
        new_document
    }

    fn filter(&mut self, session: &StudioSession) {
        let query = self.query.trim().to_lowercase();
        self.matches.clear();
        self.page = None;
        if query.is_empty() {
            self.matches.extend(0..self.headings.len());
            return;
        }
        self.matches.extend(
            self.headings
                .iter()
                .enumerate()
                .filter_map(|(i, h)| h.title.to_lowercase().contains(&query).then_some(i)),
        );
        // Prefer an exact printed label over a physical number when sections restart.
        let number = query.parse::<u32>().ok();
        for (index, spread) in session.state.spreads.iter().enumerate() {
            for page in &spread.pages {
                if page.section.is_some() {
                    let label = format_page_label(page, page.page_number);
                    if label.to_lowercase() == query {
                        self.page = Some((index, label));
                        return;
                    }
                }
                if number == Some(page.page_number) && self.page.is_none() {
                    self.page = Some((index, page.page_number.to_string()));
                }
            }
        }
    }
}

impl StudioApp {
    pub(super) fn show_outline(&mut self) {
        self.show_inspector = true;
        self.session.right_tab = RightTab::References;
        self.outline.focus = true;
    }

    pub(super) fn ui_outline(&mut self, ui: &mut Ui) {
        let outline = &mut self.outline;
        let mut reset_scroll = outline.refresh(&self.session);
        ui.heading("Document outline");
        ui.add_space(4.0);
        let mut submit = false;
        ui.horizontal(|ui| {
            let input = ui.add(
                TextEdit::singleline(&mut outline.query)
                    .hint_text("Heading or page label")
                    .desired_width((ui.available_width() - 60.0).max(60.0)),
            );
            if std::mem::take(&mut outline.focus) {
                input.request_focus();
            }
            submit = input.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let clear = ui
                .add_enabled(!outline.query.is_empty(), Button::new("Clear"))
                .clicked();
            if clear {
                outline.query.clear();
                input.request_focus();
            }
            if clear || input.changed() {
                outline.filter(&self.session);
                reset_scroll = true;
            }
        });
        if let Some((index, label)) = &outline.page {
            let jump = Button::new(format!("Go to page {label}"))
                .shortcut_text(format!("Spread {}", index + 1))
                .truncate();
            if ui.add_sized([ui.available_width(), 28.0], jump).clicked() || submit {
                let index = *index;
                self.reveal_on_canvas(index, None);
                self.session.pan_px = [0.0; 2];
                return;
            }
        }

        let count = outline.matches.len();
        if count == 0 {
            if outline.page.is_none() {
                ui.add_space(6.0);
                if outline.query.trim().is_empty() {
                    ui.strong("No headings yet");
                    ui.weak("Apply a Title or H1–H6 paragraph style to build the outline. You can also enter a page number above.");
                } else {
                    ui.weak("No matching heading or page. Try a shorter title or a page number.");
                }
            }
            return;
        }
        ui.add_space(4.0);
        ui.weak(if count == 1 {
            "1 heading".into()
        } else {
            format!("{count} headings")
        });
        let mut selected = submit.then(|| outline.matches[0]);
        let mut list = ScrollArea::vertical().id_salt("outline_results");
        if reset_scroll {
            list = list.vertical_scroll_offset(0.0);
        }
        let active = self.session.first_selected_id();
        let accent = ui.visuals().selection.stroke.color;
        let height = ui.spacing().interact_size.y.max(27.0);
        list.show_rows(ui, height, count, |ui, rows| {
            for row in rows {
                let i = outline.matches[row];
                let heading = &outline.headings[i];
                let indent = f32::from(heading.level.saturating_sub(1)) * 7.0;
                ui.horizontal(|ui| {
                    ui.add_space(indent);
                    let title = RichText::new(&heading.title);
                    let title = if heading.level == 1 {
                        title.strong()
                    } else {
                        title
                    };
                    let tag = RichText::new(format!("H{}", heading.level))
                        .small()
                        .color(accent);
                    let button = Button::selectable(
                        active == Some(heading.element_id.as_str()),
                        (tag, title),
                    )
                    .shortcut_text(format!("p. {}", heading.page_number))
                    .truncate();
                    if ui
                        .add_sized([ui.available_width(), height], button)
                        .on_hover_text(&heading.title)
                        .clicked()
                    {
                        selected = Some(i);
                    }
                });
            }
        });
        if let Some(i) = selected {
            let heading = &outline.headings[i];
            // Page IDs may be reused across chapters in an assembled book.
            if let Some(index) = self.session.state.spreads.iter().position(|spread| {
                spread
                    .pages
                    .iter()
                    .any(|p| p.id == heading.page_id && p.page_number == heading.page_number)
            }) {
                let id = heading.element_id.clone();
                self.reveal_on_canvas(index, Some(id));
            }
        }
    }

    pub(super) fn ui_book_tab(&mut self, ui: &mut Ui) {
        ui.heading("Book");
        if ui.button("Open book archive…").clicked() {
            if let Some(path) = rfd::FileDialog::new()
                .add_filter("Recto Book", &["rectobook", "json"])
                .pick_file()
            {
                self.request_document(ui.ctx(), super::unsaved::Action::Book(path));
            }
        }
        ui.add_space(6.0);
        let Some(book) = &self.session.book_manifest else {
            ui.weak("Open a .rectobook archive to browse its chapters in one publication.");
            return;
        };
        ui.strong(&book.title);
        let pages: u32 = book.chapters.iter().map(|ch| ch.page_count).sum();
        ui.weak(format!(
            "{} chapters · {pages} pages at import",
            book.chapters.len()
        ));
        ui.separator();
        let current = self
            .session
            .active_spread()
            .and_then(|s| s.pages.first())
            .map(|p| p.page_number);
        let mut destination = None;
        for chapter in &book.chapters {
            let start = chapter.start_page_number;
            let active =
                current.is_some_and(|page| (start..start + chapter.page_count).contains(&page));
            let button = Button::selectable(active, &chapter.title)
                .shortcut_text(format!("p. {start}"))
                .truncate();
            if ui
                .add_sized([ui.available_width(), 28.0], button)
                .on_hover_text(&chapter.title)
                .clicked()
            {
                destination = Some(start);
            }
        }
        if let Some(page) = destination {
            if let Some(index) = self
                .session
                .state
                .spreads
                .iter()
                .position(|s| s.pages.iter().any(|p| p.page_number == page))
            {
                self.reveal_on_canvas(index, None);
                self.session.pan_px = [0.0; 2];
            } else {
                self.session.status_message = format!("Page {page} is no longer in the document.");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use recto_core::model::types::{PagePreset, SectionSettings};

    #[test]
    fn outline_reuses_headings_until_edit_and_resets_on_new_document() {
        let mut session = StudioSession::default();
        session.new_publication("Draft", PagePreset::A4, false);
        let id = session
            .add_text_frame(20., 30., 100., 40., "Résumé")
            .unwrap();
        session
            .apply_frame_paragraph_style(&id, Some("style-h1".into()))
            .unwrap();
        let mut outline = Outline::default();
        assert!(outline.refresh(&session));
        outline.query = " RÉSUMÉ ".into();
        outline.filter(&session);
        assert_eq!(outline.matches, [0]);
        let cached = outline.headings.as_ptr();
        session.select_single(None);
        assert!(!outline.refresh(&session));
        assert_eq!(outline.headings.as_ptr(), cached);
        session
            .apply_frame_paragraph_style(&id, Some("style-body".into()))
            .unwrap();
        assert!(!outline.refresh(&session));
        assert!(outline.matches.is_empty());
        assert!(session.undo());
        outline.refresh(&session);
        assert_eq!(outline.matches, [0]);
        session.new_publication("Next", PagePreset::A4, false);
        assert!(outline.refresh(&session));
        assert!(outline.query.is_empty());
        assert!(outline.headings.is_empty());
    }

    #[test]
    fn outline_resolves_page_numbers_and_prefixed_roman_labels() {
        let mut session = StudioSession::default();
        session.state.spreads[1].pages[1].section = Some(SectionSettings {
            title: "Front matter".into(),
            start_number: 4,
            numbering: "lower-roman".into(),
            prefix: "A-".into(),
        });
        let mut outline = Outline::default();
        outline.refresh(&session);
        for (query, expected) in [
            ("a-IV", Some(1)),
            (" 3 ", Some(1)),
            ("1", Some(0)),
            ("999", None),
        ] {
            outline.query = query.into();
            outline.filter(&session);
            assert_eq!(outline.page.as_ref().map(|p| p.0), expected);
        }
    }

    #[test]
    fn long_outline_draws_only_visible_rows_and_click_reveals_frame() {
        use egui::{Event, PointerButton, Pos2, Rect};
        let mut app = StudioApp::new_headless();
        app.session.state.active_spread_index = 1;
        let text = (0..500)
            .map(|i| format!("Chapter {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let id = app
            .session
            .add_text_frame(20., 30., 100., 40., &text)
            .unwrap();
        app.session
            .apply_frame_paragraph_style(&id, Some("style-h1".into()))
            .unwrap();
        app.open_spread(0);
        app.show_outline();
        let ctx = egui::Context::default();
        let mut frame = |events| {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(220., 360.))),
                    events,
                    ..Default::default()
                },
                |ui| app.ui_outline(ui),
            );
            output.textures_delta.clear();
            output
        };
        let _ = frame(vec![]);
        let output = frame(vec![]);
        let rows: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|item| match &item.shape {
                egui::Shape::Text(text) if text.galley.text().starts_with("Chapter ") => {
                    Some(text.pos + text.galley.size() * 0.5)
                }
                _ => None,
            })
            .collect();
        assert!(
            (1..20).contains(&rows.len()),
            "visible rows: {}",
            rows.len()
        );
        let pos = rows[0];
        let click = |pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        let _ = frame(vec![Event::PointerMoved(pos), click(true)]);
        let _ = frame(vec![click(false)]);
        assert_eq!(app.session.state.active_spread_index, 1);
        assert_eq!(app.session.first_selected_id(), Some(id.as_str()));
    }
}
