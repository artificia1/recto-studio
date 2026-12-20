use super::{StudioApp, StudioSession};
use crate::studio::{Replacements, Resume, SearchResults};
use std::sync::{
    mpsc::{sync_channel, Receiver, TryRecvError},
    Arc,
};

enum Outcome {
    Found(SearchResults, Option<Resume>),
    Replace(Replacements, Option<Resume>),
}

enum Request {
    Find(Option<Resume>),
    Change(Option<usize>),
}

#[derive(Clone)]
struct SearchKey {
    document: u64,
    revision: (u64, u64),
    fonts: u64,
    query: String,
    sensitive: bool,
}

impl SearchKey {
    fn new(s: &StudioSession) -> Self {
        Self {
            document: s.document_generation,
            revision: s.document_revision(),
            fonts: s.fonts.generation(),
            query: s.find_query.clone(),
            sensitive: s.find_case_sensitive,
        }
    }

    fn valid(&self, s: &StudioSession) -> bool {
        self.document == s.document_generation
            && self.revision == s.document_revision()
            && self.fonts == s.fonts.generation()
            && self.query == s.find_query
            && self.sensitive == s.find_case_sensitive
    }
}

pub(super) struct Pending {
    key: SearchKey,
    result: Receiver<Result<Outcome, String>>,
}

pub(super) struct Preview {
    key: SearchKey,
    results: Arc<SearchResults>,
    current: usize,
    context: [String; 3],
    spread: usize,
}

impl StudioApp {
    pub(super) fn edit_in_progress(&self) -> bool {
        self.title_edited
            || self.pending_control_edit.is_some()
            || self.drag_move.is_some()
            || self.drag_resize.is_some()
            || self.canvas_text_edit.is_some()
            || self.linked_edit.is_some()
    }

    pub(super) fn search_controls(&mut self, ui: &mut egui::Ui) {
        use egui::Button;
        ui.set_width(378.);
        let busy = self.search.is_some();
        let mut enter = false;
        let mut changed = false;
        ui.add_enabled_ui(!busy, |ui| {
            egui::Grid::new("find-fields")
                .num_columns(2)
                .spacing([12., 8.])
                .show(ui, |ui| {
                    ui.label("Find");
                    let field = ui.add(
                        egui::TextEdit::singleline(&mut self.session.find_query)
                            .desired_width(282.)
                            .hint_text("Search the publication"),
                    );
                    changed = field.changed();
                    enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    ui.end_row();
                    ui.label("Change to");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.session.replace_text)
                            .desired_width(282.)
                            .hint_text("Leave blank to delete"),
                    );
                    ui.end_row();
                });
            ui.add_space(4.);
            ui.horizontal(|ui| {
                changed |= ui
                    .checkbox(&mut self.session.find_case_sensitive, "Case sensitive")
                    .changed();
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let can_find = !self.session.find_query.is_empty();
                    if ui
                        .add_enabled(can_find, Button::new("Find matches"))
                        .clicked()
                        || (can_find && enter)
                    {
                        self.start_search(ui.ctx(), Request::Find(None));
                    }
                });
            });
        });
        ui.separator();
        if changed {
            self.search_preview = None;
            self.search_notice = None;
        }
        if self.search.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Checking publication…");
                if ui.button("Cancel").clicked() {
                    self.search = None;
                    self.session.status_message = "Cancelled. No pending changes applied.".into();
                    self.search_notice = Some(self.session.status_message.clone());
                }
            });
            return;
        }
        if self
            .search_preview
            .as_ref()
            .is_some_and(|p| !p.key.valid(&self.session))
        {
            self.search_preview = None;
        }
        let Some(p) = self.search_preview.as_ref() else {
            ui.weak("Find matches to review changes before applying them.");
            if let Some(message) = &self.search_notice {
                ui.add(egui::Label::new(message).wrap());
            }
            return;
        };
        let total = p.results.len();
        let current = p.current;
        let mut destination = None;
        let mut action = None;
        if total == 0 {
            ui.label("No editable matches.");
        } else {
            ui.horizontal(|ui| {
                ui.strong(format!("{} of {total}", current + 1));
                ui.weak(format!("Spread {}", p.spread + 1));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add_enabled(total > 1, Button::new("Next")).clicked() {
                        destination = Some((current + 1) % total);
                    }
                    if ui.add_enabled(total > 1, Button::new("Previous")).clicked() {
                        destination = Some((current + total - 1) % total);
                    }
                });
            });
            egui::Frame::group(ui.style())
                .fill(ui.visuals().extreme_bg_color)
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    let [before, matched, after] = &p.context;
                    let mut job = egui::text::LayoutJob::default();
                    for (text, highlight) in [(before, false), (matched, true), (after, false)] {
                        let mut format = egui::TextFormat {
                            font_id: egui::TextStyle::Body.resolve(ui.style()),
                            color: ui.visuals().text_color(),
                            ..Default::default()
                        };
                        if highlight {
                            format.background = ui.visuals().selection.bg_fill;
                            format.color = ui.visuals().selection.stroke.color;
                        }
                        job.append(text, 0., format);
                    }
                    ui.add(egui::Label::new(job).wrap());
                });
            ui.add_space(4.);
            ui.horizontal(|ui| {
                let delete = self.session.replace_text.is_empty();
                let change = if delete { "Delete match" } else { "Change" };
                if ui.add_enabled(p.context[1] != self.session.replace_text, Button::new(change))
                    .on_hover_text("Change this occurrence and advance to the next match.")
                    .clicked()
                {
                    action = Some(Request::Change(Some(current)));
                }
                let label = if delete { "Delete all" } else { "Replace All" };
                if ui.button(format!("{label} ({total})"))
                    .on_hover_text("Apply all editable matches in one undo step. Changes inherit the first character’s style.")
                    .clicked()
                {
                    action = Some(Request::Change(None));
                }
            });
        }
        let skipped = &p.results.skipped;
        if !skipped.is_empty() {
            ui.collapsing(format!("Skipped entries ({})", skipped.len()), |ui| {
                egui::ScrollArea::vertical()
                    .max_height(108.)
                    .show(ui, |ui| {
                        for reason in skipped {
                            ui.label(reason);
                        }
                    });
            });
        }
        if let Some(n) = destination {
            self.show_match(n);
        }
        if let Some(request) = action {
            self.start_search(ui.ctx(), request);
        }
    }

    pub(super) fn paint_search(
        &self,
        painter: &egui::Painter,
        to_screen: &dyn Fn(f64, f64) -> egui::Pos2,
        scale: f32,
    ) {
        let Some(p) = &self.search_preview else {
            return;
        };
        if self.session.modal != Some(super::ModalDialog::FindChange)
            || !p.key.valid(&self.session)
            || self.edit_in_progress()
            || self.search.is_some()
        {
            return;
        }
        let state = &self.session.state;
        if !p.results.spans(p.current).all(|((si, ei), _)| {
            state
                .spreads
                .get(si)
                .and_then(|spread| spread.elements.get(ei))
                .is_some_and(|element| crate::canvas::element_is_selectable(element, &state.layers))
        }) {
            return;
        }
        for ((si, ei), range) in p.results.spans(p.current) {
            if si != state.active_spread_index {
                continue;
            }
            let spread = &state.spreads[si];
            if let recto_core::model::types::CanvasElement::Text(frame) = &spread.elements[ei] {
                let dx =
                    crate::canvas::page_offset_mm(spread, state.settings.width_mm, &frame.page_id);
                self.gpu_cache.paint_match(
                    painter,
                    &self.session,
                    frame,
                    range,
                    &|x, y| to_screen(x + dx, y),
                    scale,
                );
            }
        }
    }

    fn show_match(&mut self, n: usize) {
        let Some(p) = &mut self.search_preview else {
            return;
        };
        if !p.key.valid(&self.session) || n >= p.results.len() || self.canvas_text_edit.is_some() {
            return;
        }
        let (spread, id, context) = p.results.preview(&self.session.state, n);
        p.current = n;
        p.context = context;
        p.spread = spread;
        self.reveal_on_canvas(spread, Some(id));
    }

    fn start_search(&mut self, ctx: &egui::Context, request: Request) {
        self.finish_canvas_text_edit();
        self.search_notice = None;
        if self.edit_in_progress() || self.search.is_some() {
            self.session.status_message = "Finish the current edit before searching.".into();
            self.search_notice = Some(self.session.status_message.clone());
            return;
        }
        let session = &mut self.session;
        let key = SearchKey::new(session);
        let preview = self
            .search_preview
            .as_ref()
            .filter(|p| p.key.valid(session))
            .map(|p| Arc::clone(&p.results));
        if matches!(request, Request::Change(_)) && preview.is_none() {
            self.search_preview = None;
            session.status_message = "Publication changed. Find matches again.".into();
            self.search_notice = Some(session.status_message.clone());
            return;
        }
        let state = session.state.clone();
        let fonts = session.fonts.clone();
        let replacement = session.replace_text.clone();
        let worker_key = key.clone();
        let validated_head = session.validated_linked_head().map(str::to_owned);
        let (send, result) = sync_channel(1);
        let ctx = ctx.clone();
        match std::thread::Builder::new()
            .name("recto-find".into())
            .spawn(move || {
                crate::lower_background_thread_priority();
                let outcome = match request {
                    Request::Find(cursor) => {
                        SearchResults::scan(&state, &worker_key.query, worker_key.sensitive)
                            .map(|results| Outcome::Found(results, cursor))
                    }
                    Request::Change(only) => {
                        let results = preview.expect("validated search");
                        results
                            .plan(
                                &state,
                                &fonts,
                                &replacement,
                                only,
                                validated_head.as_deref(),
                            )
                            .map(|changes| {
                                Outcome::Replace(
                                    changes,
                                    only.map(|n| results.after_change(n, &replacement)),
                                )
                            })
                    }
                };
                let _ = send.send(outcome);
                ctx.request_repaint();
            }) {
            Ok(_) => {
                self.search = Some(Pending { key, result });
                session.status_message = "Checking publication…".into();
            }
            Err(e) => {
                session.status_message = format!("Could not start search: {e}");
                self.search_notice = Some(session.status_message.clone());
            }
        }
    }

    pub(super) fn finish_search(&mut self, ctx: &egui::Context) {
        let Some(pending) = &self.search else { return };
        let outcome = match pending.result.try_recv() {
            Ok(value) => value,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("Search stopped unexpectedly.".into()),
        };
        let key = self.search.take().unwrap().key;
        self.search_preview = None;
        if !key.valid(&self.session) || self.edit_in_progress() {
            self.session.status_message =
                "Publication changed. Search again to use the latest edits.".into();
            self.search_notice = Some(self.session.status_message.clone());
            return;
        }
        match outcome {
            Err(e) => self.session.status_message = e,
            Ok(Outcome::Replace(changes, cursor)) => {
                if self.session.commit_replacements(changes) > 0 && cursor.is_some() {
                    self.start_search(ctx, Request::Find(cursor));
                }
            }
            Ok(Outcome::Found(results, cursor)) => {
                let current = cursor.map_or_else(
                    || results.first_on_or_after(self.session.state.active_spread_index),
                    |position| results.resume(position),
                );
                self.session.status_message = format!("Editable matches found: {}.", results.len());
                self.search_preview = Some(Preview {
                    key,
                    results: Arc::new(results),
                    current,
                    context: Default::default(),
                    spread: 0,
                });
                self.show_match(current);
            }
        }
        if self.search.is_none() && self.search_preview.is_none() {
            self.search_notice = Some(self.session.status_message.clone());
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use recto_core::model::types::PagePreset;

    fn wait(app: &mut StudioApp) {
        let start = std::time::Instant::now();
        while app.search.is_some() {
            app.finish_search(&egui::Context::default());
            assert!(start.elapsed().as_secs() < 10);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    #[test]
    fn search_overlay_tracks_both_frames_and_rejects_stale_or_locked_matches() {
        use crate::gpu_canvas::{paint_spread_gpu, CanvasMotion};
        use recto_core::model::types::CanvasElement;
        let mut app = StudioApp::new_headless();
        let ctx = egui::Context::default();
        app.session.new_publication("Match", PagePreset::A4, false);
        let text = (0..55).map(|n| format!("Wi{n:02} ")).collect::<String>();
        let head = app
            .session
            .add_text_frame(20., 30., 65., 18., &text)
            .unwrap();
        let tail = app
            .session
            .add_text_frame(100., 30., 85., 190., "")
            .unwrap();
        app.session.link_empty_text_frame(&head, &tail).unwrap();
        let Some(CanvasElement::Text(frame)) = app.session.active_frame(&head) else {
            panic!()
        };
        let edge = frame.story_end.unwrap();
        app.session.find_query = text.chars().skip(edge - 4).take(8).collect();
        app.session.modal = Some(crate::studio::ModalDialog::FindChange);
        app.start_search(&ctx, Request::Find(None));
        wait(&mut app);
        let draw = |app: &mut StudioApp, scale: f32| {
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900., 850.));
                let painter = ui.painter_at(rect);
                paint_spread_gpu(
                    &painter,
                    rect,
                    &app.session,
                    &mut app.gpu_cache,
                    app.session.active_spread().unwrap(),
                    None,
                    CanvasMotion::Idle,
                );
                app.paint_search(
                    &painter,
                    &|x, y| egui::pos2(x as f32 * scale, y as f32 * scale),
                    scale,
                );
            });
            out.textures_delta.clear();
            out.shapes
                .into_iter()
                .filter_map(|shape| match shape.shape {
                    egui::Shape::Rect(r)
                        if r.fill == egui::Color32::from_rgba_unmultiplied(255, 180, 22, 108) =>
                    {
                        Some(r.rect)
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let rects = draw(&mut app, 2.);
        assert!(
            rects.iter().any(|r| r.left() >= 40. && r.right() <= 170.),
            "{rects:?}"
        );
        assert!(
            rects.iter().any(|r| r.left() >= 200. && r.right() <= 370.),
            "{rects:?}"
        );
        let enlarged = draw(&mut app, 4.);
        assert_eq!(rects.len(), enlarged.len());
        for (a, b) in rects.iter().zip(enlarged) {
            assert!((2. * a.width() - b.width()).abs() < 0.01);
        }
        let set_lock = |app: &mut StudioApp, locked| {
            let CanvasElement::Text(frame) = &mut app.session.state.spreads[0].elements[1] else {
                panic!()
            };
            frame.locked = locked;
        };
        set_lock(&mut app, true);
        assert!(draw(&mut app, 2.).is_empty());
        set_lock(&mut app, false);
        app.session.commit_mutation("Intervening edit");
        assert!(draw(&mut app, 2.).is_empty());
    }

    #[test]
    fn change_one_advances_past_the_inserted_word_and_undo_restores_the_original() {
        let mut app = StudioApp::new_headless();
        let ctx = egui::Context::default();
        app.session.new_publication("Test", PagePreset::A4, false);
        let id = app
            .session
            .add_text_frame(10., 20., 120., 80., "İ echo ECHO echo")
            .unwrap();
        let before = app.session.state.clone();
        app.session.find_query = "echo".into();
        app.session.find_case_sensitive = false;
        app.session.replace_text = "echoes".into();
        app.start_search(&ctx, Request::Find(None));
        wait(&mut app);
        app.show_match(1);
        let preview = app.search_preview.as_ref().unwrap();
        assert_eq!(preview.context, ["İ echo ", "ECHO", " echo"]);
        assert_eq!(preview.results.len(), 3);
        app.start_search(&ctx, Request::Change(Some(1)));
        wait(&mut app);
        let Some(recto_core::model::types::CanvasElement::Text(t)) = app.session.active_frame(&id)
        else {
            panic!()
        };
        assert_eq!(t.text, "İ echo echoes echo");
        let preview = app.search_preview.as_ref().unwrap();
        assert_eq!(preview.current, 2);
        assert_eq!(preview.context[0], "İ echo echoes ");
        assert!(app.session.undo());
        assert_eq!(app.session.state.spreads, before.spreads);
        app.start_search(&ctx, Request::Change(Some(2)));
        assert!(app.search.is_none());
        assert!(app.search_preview.is_none());
        assert_eq!(app.session.state.spreads, before.spreads);
    }

    #[test]
    fn changing_query_or_case_prevents_editing_the_old_results() {
        let mut app = StudioApp::new_headless();
        let ctx = egui::Context::default();
        app.session.new_publication("Test", PagePreset::A4, false);
        app.session
            .add_text_frame(10., 20., 90., 40., "One one")
            .unwrap();
        let before = app.session.state.clone();
        app.session.find_query = "one".into();
        app.start_search(&ctx, Request::Find(None));
        wait(&mut app);
        app.session.find_case_sensitive = !app.session.find_case_sensitive;
        app.start_search(&ctx, Request::Change(None));
        assert!(app.search.is_none());
        app.start_search(&ctx, Request::Find(None));
        app.session.find_query = "two".into();
        wait(&mut app);
        assert!(app.search_preview.is_none());
        assert_eq!(app.session.state.spreads, before.spreads);
    }

    #[test]
    fn find_cycles_and_an_intervening_edit_invalidates_replacements() {
        let mut app = StudioApp::new_headless();
        let ctx = egui::Context::default();
        app.session.new_publication("Test", PagePreset::A4, false);
        let first = app
            .session
            .add_text_frame(10., 20., 100., 25., "Body")
            .unwrap();
        app.session.add_page();
        let second = app
            .session
            .add_text_frame(10., 20., 100., 25., "BODY")
            .unwrap();
        app.session.find_query = "body".into();
        app.session.find_case_sensitive = false;
        app.session.replace_text = "Heading".into();
        app.session.select_single(Some(&second));
        app.start_search(&ctx, Request::Find(None));
        wait(&mut app);
        assert_eq!(app.session.first_selected_id(), Some(second.as_str()));
        app.show_match(0);
        assert_eq!(app.session.first_selected_id(), Some(first.as_str()));
        app.start_search(&ctx, Request::Change(None));
        app.session.add_page();
        let newer = app.session.state.clone();
        wait(&mut app);
        assert_eq!(app.session.state.spreads, newer.spreads);
        assert!(app.session.status_message.contains("changed"));
        app.start_search(&ctx, Request::Find(None));
        wait(&mut app);
        app.start_search(&ctx, Request::Change(None));
        wait(&mut app);
        assert_eq!(app.session.status_message, "Replaced 2 matches.");
    }
}
