use super::{RightTab, StudioApp, StudioSession};
use crate::studio::{book::Refresh, links::Key};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc::{self, Receiver, TryRecvError},
    Arc,
};

pub(super) struct ChapterScan {
    key: Key,
    cancel: Arc<AtomicBool>,
    result: Receiver<Result<Refresh, String>>,
}

impl Drop for ChapterScan {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}
use egui::{Button, RichText, ScrollArea, TextEdit, Ui};
use recto_core::references::{publication_headings, PublicationHeading};
use recto_core::story::format_page_label;

#[derive(Hash, PartialEq, Eq)]
enum SectionKey {
    Paragraph(String, String),
    Position(String, usize),
}

fn section_key(h: &PublicationHeading) -> SectionKey {
    match h.paragraph_id.as_deref().filter(|id| !id.is_empty()) {
        Some(id) => SectionKey::Paragraph(h.element_id.clone(), id.to_owned()),
        None => SectionKey::Position(h.element_id.clone(), h.paragraph_index),
    }
}

#[derive(Default)]
pub(super) struct Outline {
    #[cfg(test)]
    pub(super) scans: usize,
    revision: Option<(u64, (u64, u64))>,
    headings: Vec<PublicationHeading>,
    query: String,
    matches: Vec<usize>,
    pages: Vec<(usize, String, String)>,
    collapsed: std::collections::HashSet<SectionKey>,
    cursor: usize,
    pub(super) selected: Option<usize>,
    reveal: bool,
    pub(super) page_target: Option<(crate::studio::links::Key, usize, String)>,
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
        self.selected = None;
        self.headings = publication_headings(&session.state);
        if new_document {
            self.collapsed.clear();
        } else if !self.collapsed.is_empty() {
            let present: std::collections::HashSet<_> = self
                .headings
                .iter()
                .filter(|h| h.level == 1)
                .map(section_key)
                .collect();
            self.collapsed.retain(|key| present.contains(key));
        }
        self.revision = Some(key);
        self.filter(session);
        new_document
    }

    fn filter(&mut self, session: &StudioSession) {
        let query = self.query.trim().to_lowercase();
        self.matches.clear();
        self.pages.clear();
        self.cursor = 0;
        let mut hidden = false;
        for (i, h) in self.headings.iter().enumerate() {
            if h.level == 1 {
                hidden = self.collapsed.contains(&section_key(h));
            }
            let visible = if query.is_empty() {
                h.level == 1 || !hidden
            } else {
                h.title.to_lowercase().contains(&query)
            };
            if visible {
                self.matches.push(i);
            }
        }
        if query.is_empty() {
            return;
        }
        let mut physical = None;
        let number = query.parse::<u32>().ok();
        for (index, spread) in session.state.spreads.iter().enumerate() {
            for page in &spread.pages {
                let label = format_page_label(page, page.page_number);
                let exact = label.to_lowercase() == query;
                if exact || number == Some(page.page_number) {
                    let title = page.section.as_ref().map_or("", |s| s.title.as_str());
                    let description = format!(
                        "{label} · page {} · spread {}  {title}",
                        page.page_number,
                        index + 1
                    );
                    let target = (index, page.id.clone(), description);
                    if exact {
                        self.pages.push(target);
                    } else {
                        physical = Some(target);
                    }
                }
            }
        }
        self.pages.extend(physical);
    }
    fn toggle(&mut self, i: usize, session: &StudioSession) {
        let key = section_key(&self.headings[i]);
        if !self.collapsed.remove(&key) {
            self.collapsed.insert(key);
        }
        self.filter(session);
        self.cursor = self
            .matches
            .iter()
            .position(|&m| m == i)
            .unwrap_or_default();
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
        let mut focused = false;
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
            focused = input.has_focus();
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
        let pages = outline.pages.len();
        let count = pages + outline.matches.len();
        if count == 0 {
            ui.weak(if outline.query.trim().is_empty() {
                "Apply a Title or H1–H6 paragraph style, or enter a page number."
            } else {
                "No matching heading or page."
            });
            return;
        }
        let mut step = false;
        if focused {
            let delta = ui.input_mut(|i| {
                if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown) {
                    1
                } else if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp) {
                    count - 1
                } else {
                    0
                }
            });
            if delta > 0 {
                outline.cursor = (outline.cursor + delta) % count;
                step = true;
            }
        }
        ui.weak(format!(
            "{} headings · {pages} page matches",
            outline.matches.len()
        ));
        let mut selected = submit.then_some(outline.cursor);
        let mut toggle = None;
        let height = ui.spacing().interact_size.y.max(27.);
        let mut list = ScrollArea::vertical().id_salt("outline_results");
        if reset_scroll || step {
            list = list.vertical_scroll_offset(
                outline.cursor.saturating_sub(2) as f32 * (height + ui.spacing().item_spacing.y),
            );
        }
        let accent = ui.visuals().selection.stroke.color;
        list.show_rows(ui, height, count, |ui, rows| {
            for row in rows {
                if row < pages {
                    let label = &outline.pages[row].2;
                    if ui
                        .add_sized(
                            [ui.available_width(), height],
                            Button::selectable(row == outline.cursor, label).truncate(),
                        )
                        .on_hover_text(label)
                        .clicked()
                    {
                        selected = Some(row);
                    }
                    continue;
                }
                let i = outline.matches[row - pages];
                let h = &outline.headings[i];
                ui.horizontal(|ui| {
                    if h.level == 1
                        && outline.headings.get(i + 1).is_some_and(|h| h.level > 1)
                        && outline.query.trim().is_empty()
                    {
                        let closed = outline.collapsed.contains(&section_key(h));
                        if ui
                            .small_button(if closed { "▶" } else { "▼" })
                            .on_hover_text(if closed {
                                "Expand section"
                            } else {
                                "Collapse section"
                            })
                            .clicked()
                        {
                            toggle = Some(i);
                        }
                    } else {
                        ui.add_space(f32::from(h.level.saturating_sub(1)) * 7.);
                    }
                    let title = RichText::new(&h.title);
                    let title = if h.level == 1 { title.strong() } else { title };
                    let tag = RichText::new(format!("H{}", h.level)).small().color(accent);
                    let button = Button::selectable(row == outline.cursor, (tag, title))
                        .shortcut_text(format!("p. {}", h.page_number))
                        .truncate();
                    if ui
                        .add_sized([ui.available_width(), height], button)
                        .on_hover_text(&h.title)
                        .clicked()
                    {
                        selected = Some(row);
                    }
                });
            }
        });
        if let Some(i) = toggle {
            outline.toggle(i, &self.session);
        } else if let Some(row) = selected {
            self.jump_outline(row);
        }
    }

    fn jump_outline(&mut self, row: usize) {
        self.outline.cursor = row;
        if let Some((spread, id, _)) = self.outline.pages.get(row).cloned() {
            self.reveal_on_canvas(spread, None);
            self.outline.page_target = Some((self.session.link_key(), spread, id));
        } else if let Some(&i) = self.outline.matches.get(row - self.outline.pages.len()) {
            let h = &self.outline.headings[i];
            self.reveal_on_canvas(h.spread_index, Some(h.element_id.clone()));
            self.outline.selected = Some(i);
            self.outline.reveal = true;
        }
    }

    pub(super) fn paint_outline(
        &mut self,
        painter: &egui::Painter,
        to_screen: &dyn Fn(f64, f64) -> egui::Pos2,
        scale: f32,
    ) {
        let Some(h) = self
            .outline
            .selected
            .and_then(|i| self.outline.headings.get(i))
        else {
            return;
        };
        if self.outline.revision != Some(self.session.link_key())
            || self.session.first_selected_id() != Some(&h.element_id)
            || self.session.state.active_spread_index != h.spread_index
            || self.edit_in_progress()
        {
            return;
        }
        let Some(recto_core::model::types::CanvasElement::Text(frame)) =
            self.session.active_frame(&h.element_id)
        else {
            return;
        };
        let spread = &self.session.state.spreads[h.spread_index];
        let dx = crate::canvas::page_offset_mm(
            spread,
            self.session.state.settings.width_mm,
            &frame.page_id,
        );
        self.gpu_cache.paint_match(
            painter,
            &self.session,
            frame,
            h.range.clone(),
            &|x, y| to_screen(x + dx, y),
            scale,
        );
        if self.outline.reveal {
            let lines = self.gpu_cache.editing_lines(&h.element_id);
            if let Some(line) = lines.get(lines.partition_point(|l| l.end <= h.range.start)) {
                let pos = to_screen(
                    frame.x + dx + line.segments.first().map_or(0., |s| s.x),
                    frame.y + line.y + line.height * 0.5,
                );
                self.outline.reveal = false;
                if !painter.clip_rect().shrink(12.).contains(pos) {
                    let delta = painter.clip_rect().center() - pos;
                    self.session.pan_px[0] += delta.x;
                    self.session.pan_px[1] += delta.y;
                    painter.ctx().request_repaint();
                }
            }
        }
    }

    fn start_chapter_scan(&mut self, ctx: &egui::Context, id: String, path: std::path::PathBuf) {
        let key = self.session.link_key();
        let snapshot = self.session.snapshot_for_proof();
        let (tx, result) = mpsc::sync_channel(1);
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        let ctx = ctx.clone();
        match std::thread::Builder::new()
            .name("recto-chapter-compare".into())
            .spawn(move || {
                crate::lower_background_thread_priority();
                let preview = snapshot.compare_chapter(key, &id, &path, &stop);
                if tx.send(preview).is_ok() {
                    ctx.request_repaint();
                }
            }) {
            Ok(_) => {
                self.chapter_scan = Some(ChapterScan {
                    key,
                    cancel,
                    result,
                })
            }
            Err(e) => self.session.status_message = format!("Cannot compare chapter · {e}"),
        }
    }

    pub(super) fn finish_chapter_scan(&mut self) {
        if self.chapter_scan.is_none() && self.book_refresh.is_none() {
            return;
        }
        if self.edit_in_progress()
            || self.project_load.is_some()
            || self
                .chapter_scan
                .as_ref()
                .is_some_and(|scan| scan.key != self.session.link_key())
            || self
                .book_refresh
                .as_ref()
                .is_some_and(|p| !p.current(&self.session))
        {
            self.chapter_scan = None;
            self.book_refresh = None;
            self.session.status_message = "Book changed. Compare the chapter again.".into();
            return;
        }
        let Some(scan) = &self.chapter_scan else {
            return;
        };
        match scan.result.try_recv() {
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {
                self.session.status_message = "Chapter comparison stopped.".into()
            }
            Ok(Err(e)) => self.session.status_message = e,
            Ok(Ok(preview)) => self.book_refresh = Some(preview),
        }
        self.chapter_scan = None;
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
        if self.session.book_manifest.is_some() && ui.button("Save portable book copy…").clicked()
        {
            if let Some(path) = rfd::FileDialog::new()
                .add_filter("Recto Book", &["rectobook"])
                .set_file_name("Book.rectobook")
                .save_file()
            {
                self.start_document_write(ui.ctx(), path, Some(super::PublicationExport::Book));
            }
        }
        if self.chapter_scan.is_some() {
            ui.horizontal_wrapped(|ui| {
                ui.spinner();
                ui.label("Comparing chapter…");
                if ui.button("Cancel").clicked() {
                    self.chapter_scan = None;
                    self.session.status_message = "Chapter comparison canceled.".into();
                }
            });
            return;
        }
        if let Some(p) = &self.book_refresh {
            ui.separator();
            ui.strong(format!("Replace chapter {}?", p.chapter));
            ui.label(format!("{:+} pages · {:+} headings", p.pages, p.headings));
            ui.label(format!(
                "{:+} overset · {:+} preflight errors",
                p.overset, p.errors
            ));
            for (label, rows) in [
                ("Blank pages", &p.blanks),
                ("New openings", &p.openings),
                ("Updated references", &p.updated),
                ("Broken references", &p.broken),
                ("Merge conflicts", &p.conflicts),
            ] {
                if !rows.is_empty() {
                    ui.strong(format!("{label} ({})", rows.len()));
                    for row in rows {
                        ui.label(row);
                    }
                }
            }
            ui.horizontal(|ui| {
                if ui.button("Apply refresh").clicked() && self.settle_edits() {
                    if let Err(e) = self
                        .session
                        .apply_chapter(self.book_refresh.take().unwrap())
                    {
                        self.session.status_message = e;
                    }
                }
                if ui.button("Cancel").clicked() {
                    self.book_refresh = None;
                }
            });
            return;
        }
        let Some(book) = &self.session.book_manifest else {
            ui.weak("Open a .rectobook archive to browse its chapters in one publication.");
            return;
        };
        ui.strong(&self.session.state.settings.title);
        if !self.session.book_notices.is_empty() {
            ui.collapsing("Import conflicts", |ui| {
                for msg in &self.session.book_notices {
                    ui.label(msg);
                }
            });
        }
        let mut refresh = None;
        let pages: u32 = book.chapters.iter().map(|ch| ch.page_count).sum();
        ui.weak(format!(
            "{} chapters · {pages} chapter pages",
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
            if ui.small_button("Refresh chapter…").clicked() {
                refresh = Some(chapter.id.clone());
            }
        }
        if let Some(id) = refresh {
            if self.settle_edits() {
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("Recto chapter", &["recto", "rectoarchive"])
                    .pick_file()
                {
                    self.start_chapter_scan(ui.ctx(), id, path);
                }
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
    fn chapter_worker_rejects_cancel_edits_and_document_changes() {
        let mut app = StudioApp::new_headless();
        let dir = tempfile::tempdir().unwrap();
        let book = dir.path().join("proof.rectobook");
        let chapter = dir.path().join("updated.recto");
        let ctx = egui::Context::default();
        app.session
            .new_publication("Chapter", PagePreset::A4, false);
        std::fs::write(
            &book,
            serde_json::json!({"version":2,"title":"Proof","chapters":[
              {"id":"a","name":"part.recto","state":app.session.state,"recto":true}
            ]})
            .to_string(),
        )
        .unwrap();
        app.session.state.settings.title = "Updated".into();
        app.session.save_project_path(&chapter).unwrap();
        app.session.open_book_archive_path(&book).unwrap();
        let start = |app: &mut StudioApp| {
            app.start_chapter_scan(&ctx, "a".into(), chapter.clone());
            app.chapter_scan.as_ref().unwrap().cancel.clone()
        };
        let token = start(&mut app);
        app.chapter_scan = None;
        assert!(token.load(Ordering::Relaxed));
        let token = start(&mut app);
        app.session.commit_title_edit();
        app.finish_chapter_scan();
        assert!(token.load(Ordering::Relaxed) && app.book_refresh.is_none());
        let token = start(&mut app);
        app.title_edited = true;
        app.finish_chapter_scan();
        assert!(token.load(Ordering::Relaxed) && app.book_refresh.is_none());
        app.title_edited = false;
        start(&mut app);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while app.chapter_scan.is_some() {
            assert!(std::time::Instant::now() < deadline);
            app.finish_chapter_scan();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(app.book_refresh.is_some(), "{}", app.session.status_message);
        assert_eq!(
            app.session.book_manifest.as_ref().unwrap().chapters[0].title,
            "Chapter"
        );
        app.session.commit_frame_metadata("New reading order");
        app.finish_chapter_scan();
        assert!(app.book_refresh.is_none());
        let token = start(&mut app);
        app.session.open_book_archive_path(&book).unwrap();
        app.finish_chapter_scan();
        assert!(token.load(Ordering::Relaxed) && app.book_refresh.is_none());
    }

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
            assert_eq!(outline.pages.first().map(|p| p.0), expected);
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

    #[test]
    fn outline_jumps_to_distinct_unicode_paragraphs_and_restarted_folios() {
        let mut app = StudioApp::new_headless();
        let id = app
            .session
            .add_text_frame(10., 20., 90., 60., "É🌲\nRésumé")
            .unwrap();
        app.session
            .apply_frame_paragraph_style(&id, Some("style-h1".into()))
            .unwrap();
        for (i, spread) in app.session.state.spreads.iter_mut().enumerate() {
            spread.pages[0].section = Some(SectionSettings {
                title: format!("Part {i}"),
                start_number: 1,
                numbering: "arabic".into(),
                prefix: String::new(),
            });
        }
        app.outline.refresh(&app.session);
        let rows: Vec<_> = app
            .outline
            .headings
            .iter()
            .enumerate()
            .filter_map(|(i, h)| (h.element_id == id).then_some(i))
            .collect();
        assert_eq!(rows.len(), 2);
        for (n, range) in [0..2, 3..9].into_iter().enumerate() {
            app.jump_outline(rows[n]);
            let h = &app.outline.headings[app.outline.selected.unwrap()];
            assert_eq!(h.range, range);
            assert_eq!(h.paragraph_index, n);
            assert_eq!(app.session.first_selected_id(), Some(id.as_str()));
        }
        app.outline.query = "1".into();
        app.outline.filter(&app.session);
        assert_eq!(app.outline.pages.len(), 2);
        app.jump_outline(1);
        assert_eq!(app.session.state.active_spread_index, 1);
        assert_eq!(
            app.outline.page_target.as_ref().unwrap().2,
            app.session.state.spreads[1].pages[0].id
        );
    }
    #[test]
    fn outline_search_reveals_collapsed_children_without_rescanning() {
        let mut session = StudioSession::default();
        session.new_publication("Outline", PagePreset::A4, false);
        let text = (0..505)
            .map(|i| format!("Section {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let id = session.add_text_frame(10., 10., 100., 80., &text).unwrap();
        let mut content = recto_core::story::plain_story(&text, Some("style-h2"));
        content.paragraphs[0].style_id = Some("style-h1".into());
        let frame = session.state.spreads[0]
            .elements
            .iter_mut()
            .find(|e| e.id() == id)
            .unwrap();
        let recto_core::model::types::CanvasElement::Text(t) = frame else {
            panic!()
        };
        t.story_content = Some(content);
        let mut outline = Outline::default();
        outline.refresh(&session);
        outline.scans = 0;
        outline.toggle(0, &session);
        assert_eq!(outline.matches, [0]);
        outline.query = "section 501".into();
        outline.filter(&session);
        assert_eq!(outline.matches, [501]);
        outline.query.clear();
        outline.filter(&session);
        assert_eq!(outline.matches, [0]);
        outline.toggle(0, &session);
        assert_eq!(outline.matches.len(), 505);
        for _ in 0..20 {
            outline.refresh(&session);
        }
        assert_eq!(outline.scans, 0);
    }

    #[test]
    fn outline_collapse_survives_edits_and_prunes_removed_sections() {
        let mut session = StudioSession::default();
        session.new_publication("One", PagePreset::A4, false);
        let id = session
            .add_text_frame(10., 10., 100., 80., "Head\nChild")
            .unwrap();
        let mut content = recto_core::story::plain_story("Head\nChild", Some("style-h2"));
        content.paragraphs[0].style_id = Some("style-h1".into());
        content.paragraphs[0].id = Some("stable".into());
        let set = |session: &mut StudioSession, content| {
            let el = session.state.spreads[0]
                .elements
                .iter_mut()
                .find(|e| e.id() == id)
                .unwrap();
            let recto_core::model::types::CanvasElement::Text(t) = el else {
                panic!()
            };
            t.story_content = Some(content);
            session.commit_mutation("Update paragraphs");
        };
        set(&mut session, content.clone());
        let mut outline = Outline::default();
        outline.refresh(&session);
        outline.toggle(0, &session);
        session.commit_title_edit();
        outline.refresh(&session);
        assert_eq!(outline.matches, [0]);
        content.paragraphs.insert(
            0,
            recto_core::story::plain_story("Start", Some("style-h1"))
                .paragraphs
                .remove(0),
        );
        set(&mut session, content.clone());
        outline.refresh(&session);
        assert_eq!(outline.matches, [0, 1]);
        outline.scans = 0;
        for _ in 0..10 {
            outline.refresh(&session);
        }
        assert_eq!(outline.scans, 0);
        content.paragraphs.remove(1);
        set(&mut session, content);
        outline.refresh(&session);
        assert!(outline.collapsed.is_empty());
        outline.toggle(0, &session);
        session.new_publication("Two", PagePreset::A4, false);
        outline.refresh(&session);
        assert!(outline.collapsed.is_empty());
    }
}
