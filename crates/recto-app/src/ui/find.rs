use super::{StudioApp, StudioSession};
use crate::studio::Replacements;
use std::sync::mpsc::{sync_channel, Receiver, TryRecvError};

enum Outcome {
    Frames(Vec<(usize, String)>),
    Replace(Replacements),
}

pub(super) struct Pending {
    document: u64,
    revision: (u64, u64),
    fonts: u64,
    result: Receiver<Result<Outcome, String>>,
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
        ui.set_width(332.);
        ui.add_enabled_ui(self.search.is_none(), |ui| {
            egui::Grid::new("find-fields").show(ui, |ui| {
                ui.label("Find");
                ui.text_edit_singleline(&mut self.session.find_query);
                ui.end_row();
                ui.label("Change to");
                ui.text_edit_singleline(&mut self.session.replace_text);
                ui.end_row();
            });
            ui.checkbox(&mut self.session.find_case_sensitive, "Case sensitive");
            ui.add_space(5.);
            ui.add_enabled_ui(!self.session.find_query.is_empty(), |ui| {
                ui.horizontal(|ui| {
                    if ui.button("Find next frame").on_hover_text("Cycle through matching text frames. A phrase split across two frames can only be found by Replace All.").clicked() {
                        self.start_search(ui.ctx(), false);
                    }
                    if ui.button("Replace All").on_hover_text("Edit all unlocked stories in one undo step. Replacement uses the first character’s style.").clicked() {
                        self.start_search(ui.ctx(), true);
                    }
                });
            });
        });
        if self.search.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Searching publication…");
                if ui.button("Cancel").clicked() {
                    self.search = None;
                    self.session.status_message = "Search cancelled. No changes applied.".into();
                }
            });
        } else {
            ui.add(egui::Label::new(&self.session.status_message).wrap());
        }
    }

    fn start_search(&mut self, ctx: &egui::Context, replace: bool) {
        self.finish_canvas_text_edit();
        if self.edit_in_progress() || self.search.is_some() {
            self.session.status_message = "Finish the current edit before searching.".into();
            return;
        }
        let session = &mut self.session;
        let state = session.state.clone();
        let fonts = session.fonts.clone();
        let generation = fonts.generation();
        let query = session.find_query.clone();
        let replacement = session.replace_text.clone();
        let sensitive = session.find_case_sensitive;
        let (send, result) = sync_channel(1);
        let ctx = ctx.clone();
        match std::thread::Builder::new()
            .name("recto-find".into())
            .spawn(move || {
                crate::lower_background_thread_priority();
                let outcome = if replace {
                    StudioSession::plan_replacements(
                        &state,
                        &fonts,
                        &query,
                        &replacement,
                        sensitive,
                    )
                    .map(Outcome::Replace)
                } else {
                    StudioSession::matching_frames(&state, &query, sensitive).map(Outcome::Frames)
                };
                let _ = send.send(outcome);
                ctx.request_repaint();
            }) {
            Ok(_) => {
                self.search = Some(Pending {
                    document: session.document_generation,
                    revision: session.document_revision(),
                    fonts: generation,
                    result,
                });
                session.status_message = "Searching publication…".into();
            }
            Err(e) => session.status_message = format!("Could not start search: {e}"),
        }
    }

    pub(super) fn finish_search(&mut self) {
        let Some(pending) = &self.search else { return };
        let outcome = match pending.result.try_recv() {
            Ok(value) => value,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("Search stopped unexpectedly.".into()),
        };
        let valid = pending.document == self.session.document_generation
            && pending.revision == self.session.document_revision()
            && pending.fonts == self.session.fonts.generation()
            && !self.edit_in_progress();
        self.search = None;
        if !valid {
            self.session.status_message =
                "Publication changed. Search again to use the latest edits.".into();
            return;
        }
        match outcome {
            Err(e) => self.session.status_message = e,
            Ok(Outcome::Replace(changes)) => {
                self.session.commit_replacements(changes);
            }
            Ok(Outcome::Frames(frames)) if frames.is_empty() => {
                self.session.status_message = "No matching frames.".into();
            }
            Ok(Outcome::Frames(frames)) => {
                let active = self.session.state.active_spread_index;
                let next = frames
                    .iter()
                    .position(|(si, id)| {
                        *si == active && Some(id.as_str()) == self.session.first_selected_id()
                    })
                    .map(|i| (i + 1) % frames.len())
                    .or_else(|| frames.iter().position(|(si, _)| *si >= active))
                    .unwrap_or(0);
                let (spread, id) = &frames[next];
                self.reveal_on_canvas(*spread, Some(id.clone()));
                self.session.status_message =
                    format!("Matching frame {} of {}.", next + 1, frames.len());
            }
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
            app.finish_search();
            assert!(start.elapsed().as_secs() < 10);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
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
        for id in [first, second] {
            app.start_search(&ctx, false);
            wait(&mut app);
            assert_eq!(app.session.first_selected_id(), Some(id.as_str()));
        }
        app.start_search(&ctx, true);
        app.session.add_page();
        let newer = app.session.state.clone();
        wait(&mut app);
        assert_eq!(app.session.state.spreads, newer.spreads);
        assert!(app.session.status_message.contains("changed"));
        app.start_search(&ctx, true);
        wait(&mut app);
        assert_eq!(app.session.status_message, "Replaced 2 matches.");
    }
}
