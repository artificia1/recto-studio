use super::{InterchangeFormat, RecoveryJournal, StudioApp, StudioSession};
use std::path::PathBuf;

pub(super) enum Action {
    Open(PathBuf),
    Book(PathBuf),
    Import(PathBuf),
    Restore(String),
    Close,
}

pub(super) struct Prompt {
    action: Action,
    document: u64,
    revision: (u64, u64),
}

enum Choice {
    Save,
    Discard,
    Cancel,
}

impl StudioApp {
    pub(super) fn settle_edits(&mut self) -> bool {
        self.finish_canvas_text_edit();
        self.finish_title_edit();
        if let Some(message) = self.pending_control_edit.take() {
            self.commit_control_edit(message);
        }
        if self.edit_in_progress() {
            self.session.status_message =
                "Finish editing or wait for story reflow before continuing.".into();
            return false;
        }
        true
    }

    fn confirm(&mut self, action: Action) {
        self.unsaved = Some(Prompt {
            action,
            document: self.session.document_generation,
            revision: self.session.document_revision(),
        });
    }

    pub(super) fn request_import(&mut self, ctx: &egui::Context, path: PathBuf) {
        if StudioSession::is_manuscript_path(&path)
            || InterchangeFormat::from_path(&path).is_some()
            || path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("rectobook"))
        {
            self.request_document(ctx, Action::Import(path));
        } else {
            // Placing artwork and importing styles modify the existing project.
            self.import_publication_file(ctx, path);
        }
    }

    pub(super) fn request_document(&mut self, ctx: &egui::Context, action: Action) {
        if self.unsaved.is_some() || !self.settle_edits() {
            return;
        }
        if self.project_load.is_some() || self.project_save.is_some() {
            self.session.status_message = "Wait for the current file operation to finish.".into();
        } else if self.session.dirty {
            self.confirm(action);
        } else {
            self.continue_document(ctx, action);
        }
    }

    pub(crate) fn defer_close_for_save(&mut self) -> bool {
        if self.unsaved.is_some() || !self.settle_edits() {
            return true;
        }
        if let Some(save) = &mut self.project_save {
            if save.after.is_none() {
                save.after = Some(Action::Close);
            }
            return true;
        }
        if self.session.dirty {
            self.confirm(Action::Close);
            return true;
        }
        false
    }

    pub(super) fn continue_document(&mut self, ctx: &egui::Context, action: Action) {
        match action {
            Action::Book(path) => self.start_book_load(ctx, path),
            Action::Open(path) => self.start_project_load(ctx, path),
            Action::Import(path) => self.import_publication_file(ctx, path),
            Action::Restore(id) => {
                match RecoveryJournal::new(self.session.recovery_dir.clone())
                    .and_then(|journal| journal.load_checkpoint(&id))
                {
                    Ok(record) => {
                        self.session.replace_state(
                            record.state,
                            None,
                            format!("Recovered {id}. Save a copy to keep these edits."),
                        );
                        self.session.dirty = true;
                        self.session.modal = None;
                        self.show_spread_overview = false;
                    }
                    Err(e) => self.session.status_message = format!("Recovery failed. {e}"),
                }
            }
            Action::Close => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
        }
    }

    fn resolve_unsaved(&mut self, ctx: &egui::Context, choice: Choice) {
        let Some(prompt) = self.unsaved.take() else {
            return;
        };
        if matches!(choice, Choice::Cancel) {
            return;
        }
        if prompt.document != self.session.document_generation
            || prompt.revision != self.session.document_revision()
            || self.edit_in_progress()
            || self.project_save.is_some()
        {
            self.session.status_message =
                "The publication changed. Review the latest edits before continuing.".into();
            return;
        }
        match choice {
            Choice::Save => {
                self.save_current(ctx);
                if let Some(save) = &mut self.project_save {
                    save.after = Some(prompt.action);
                }
            }
            Choice::Discard => self.continue_document(ctx, prompt.action),
            Choice::Cancel => {}
        }
    }

    pub(super) fn render_unsaved(&mut self, ctx: &egui::Context) {
        let Some(prompt) = &self.unsaved else { return };
        let next = match prompt.action {
            Action::Book(_) | Action::Open(_) => "opening another publication",
            Action::Import(_) => "importing another publication",
            Action::Restore(_) => "restoring the checkpoint",
            Action::Close => "closing Recto",
        };
        let mut choice = None;
        let modal = egui::Modal::new(egui::Id::unique("unsaved_publication")).show(ctx, |ui| {
            ui.set_width(340.);
            ui.heading("Save changes?");
            ui.label(format!(
                "Save “{}” before {next}?",
                self.session.state.settings.title
            ));
            ui.add_space(8.);
            ui.horizontal(|ui| {
                if ui.button("Cancel").clicked() {
                    choice = Some(Choice::Cancel);
                }
                if ui.button("Discard changes").clicked() {
                    choice = Some(Choice::Discard);
                }
                if ui.button("Save and continue").clicked() {
                    choice = Some(Choice::Save);
                }
            });
        });
        if modal.should_close() {
            choice = Some(Choice::Cancel);
        }
        if let Some(choice) = choice {
            self.resolve_unsaved(ctx, choice);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn finish(app: &mut StudioApp, ctx: &egui::Context) {
        let deadline = Instant::now() + Duration::from_secs(15);
        while app.project_save.is_some() || app.project_load.is_some() {
            app.finish_project_save(ctx);
            app.finish_project_load();
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn failed_save_never_consumes_recovery_or_replaces_the_document() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = egui::Context::default();
        let mut app = StudioApp::new_headless();
        app.session.recovery_dir = dir.path().join("recovery");
        let saved = dir.path().join("saved.recto");
        app.session.state.settings.title = "Original".into();
        app.session.save_project_path(&saved).unwrap();
        app.session.save_recovery_checkpoint().unwrap();
        app.session.state.settings.title = "Current".into();
        app.session.commit_mutation("Change title");
        // A regular file as parent fails even on privileged runners.
        app.session.current_file = Some(saved.join("bad.recto"));
        app.request_document(&ctx, Action::Restore("active-studio".into()));
        app.resolve_unsaved(&ctx, Choice::Save);
        finish(&mut app, &ctx);
        assert!(app.session.status_message.contains("failed"));
        assert!(app.session.dirty);
        assert_eq!(app.session.state.settings.title, "Current");
        assert_eq!(
            StudioSession::read_project_path(&saved)
                .unwrap()
                .settings
                .title,
            "Original"
        );
        app.request_document(&ctx, Action::Restore("active-studio".into()));
        app.resolve_unsaved(&ctx, Choice::Discard);
        assert_eq!(app.session.state.settings.title, "Original");
        assert!(app.session.current_file.is_none() && app.session.dirty);
        assert!(app.defer_close_for_save());
        app.resolve_unsaved(&ctx, Choice::Cancel);
        assert!(app.session.dirty);
    }

    #[test]
    fn stale_confirmation_and_late_save_cannot_replace_new_edits() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = egui::Context::default();
        let mut app = StudioApp::new_headless();
        let target = dir.path().join("other.recto");
        app.session.save_project_path(&target).unwrap();
        let current = dir.path().join("current.recto");
        app.session.current_file = Some(current.clone());
        app.session.commit_mutation("First");
        app.request_import(&ctx, dir.path().join("external.idml"));
        assert!(app.unsaved.is_some());
        app.session.commit_mutation("Changed while reviewing");
        app.resolve_unsaved(&ctx, Choice::Discard);
        assert!(app.project_load.is_none() && app.session.dirty);
        app.request_document(&ctx, Action::Open(target.clone()));
        app.resolve_unsaved(&ctx, Choice::Save);
        assert!(app.project_save.is_some());
        app.session.state.settings.title = "Most recent".into();
        app.session.commit_mutation("Edit in flight");
        finish(&mut app, &ctx);
        assert!(app.session.dirty);
        assert_eq!(app.session.state.settings.title, "Most recent");
        assert_ne!(
            StudioSession::read_project_path(&current)
                .unwrap()
                .settings
                .title,
            "Most recent"
        );
        app.request_document(&ctx, Action::Open(target.clone()));
        app.resolve_unsaved(&ctx, Choice::Save);
        finish(&mut app, &ctx);
        assert_eq!(app.session.current_file.as_ref(), Some(&target));
        assert!(!app.session.dirty);
        assert_eq!(
            StudioSession::read_project_path(&current)
                .unwrap()
                .settings
                .title,
            "Most recent"
        );
    }
}
