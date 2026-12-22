use super::*;
use crate::studio::links::{Filter, Key, Link, Preview, Staged};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc::{sync_channel, Receiver, TryRecvError},
    Arc,
};

enum Outcome {
    Plan(Preview),
    Ready(Staged),
}
struct Pending {
    key: Key,
    cancel: Arc<AtomicBool>,
    result: Receiver<Result<Outcome, String>>,
}
impl Drop for Pending {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

fn ambiguous_names(names: &[String]) -> Vec<String> {
    let mut counts = std::collections::BTreeMap::new();
    for name in names {
        *counts.entry(name).or_insert(0usize) += 1;
    }
    counts
        .into_iter()
        .map(|(name, n)| {
            if n == 1 {
                name.clone()
            } else {
                format!("{name} ({n} frames)")
            }
        })
        .collect()
}

// Ownership moves only when the worker can actually receive the plan.
fn start_with_preview(
    preview: &mut Option<Preview>,
    spawn: impl FnOnce(Receiver<Option<Preview>>) -> std::io::Result<()>,
) -> std::io::Result<()> {
    let (sender, receiver) = sync_channel(1);
    spawn(receiver)?;
    if let Err(e) = sender.send(preview.take()) {
        *preview = e.0;
        return Err(std::io::Error::other("Link scan worker stopped"));
    }
    Ok(())
}

#[derive(Default)]
pub(super) struct ArtworkRows {
    key: Option<Key>,
    rows: Vec<Link>,
    pub(super) indices: Vec<usize>,
    filter: Filter,
    preview: Option<Preview>,
    pending: Option<Pending>,
    ambiguous: Vec<String>,
    #[cfg(test)]
    pub(super) scans: usize,
}

impl ArtworkRows {
    fn start(
        &mut self,
        ctx: &egui::Context,
        session: &mut StudioSession,
        folder: Option<std::path::PathBuf>,
    ) {
        let key = session.link_key();
        let (tx, result) = sync_channel(1);
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        let rows = self.rows.clone();
        let snapshot = folder.is_none().then(|| session.snapshot_for_editor_save());
        let ctx = ctx.clone();
        match start_with_preview(&mut self.preview, |receive_plan| {
            std::thread::Builder::new()
                .name("recto-link-scan".into())
                .spawn(move || {
                    crate::lower_background_thread_priority();
                    let Ok(plan) = receive_plan.recv() else {
                        return;
                    };
                    let outcome = match (folder, plan, snapshot) {
                        (Some(dir), _, _) => {
                            Preview::new(key, &rows, &dir, &stop).map(Outcome::Plan)
                        }
                        (None, Some(plan), Some(snapshot)) => plan
                            .prepare(&snapshot.into_project(), &stop)
                            .map(Outcome::Ready),
                        _ => Err("Preview the links again.".into()),
                    };
                    let _ = tx.send(outcome);
                    ctx.request_repaint();
                })
                .map(|_| ())
        }) {
            Ok(()) => {
                self.pending = Some(Pending {
                    key,
                    cancel,
                    result,
                })
            }
            Err(e) => session.status_message = format!("Cannot scan folder · {e}"),
        }
    }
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
    pub(super) fn finish_link_scan(&mut self) {
        let Some(task) = &self.artwork_rows.pending else {
            return;
        };
        if task.key != self.session.link_key() || self.edit_in_progress() {
            self.artwork_rows.pending = None;
            self.session.status_message = "Document changed. Relink scan canceled.".into();
            return;
        }
        let result = match task.result.try_recv() {
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("Folder scan stopped.".to_owned()),
            Ok(result) => result,
        };
        self.artwork_rows.pending = None;
        match result {
            Ok(Outcome::Plan(plan)) => {
                self.artwork_rows.ambiguous = ambiguous_names(&plan.ambiguous);
                self.artwork_rows.preview = Some(plan);
            }
            Ok(Outcome::Ready(staged)) => {
                if let Err(e) = staged.apply(&mut self.session) {
                    self.session.status_message = e;
                }
                self.artwork_rows.key = None;
                self.checks.invalidate();
            }
            Err(e) => self.session.status_message = e,
        }
    }

    pub(super) fn ui_links_tab(&mut self, ui: &mut egui::Ui) {
        let links = &mut self.artwork_rows;
        links.refresh(&self.session);
        if links.pending.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Checking folder…");
                if ui.button("Cancel").clicked() {
                    links.pending = None;
                }
            });
        } else {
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
                    self.checks.invalidate();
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
                        links.start(ui.ctx(), &mut self.session, Some(dir));
                    }
                }
            });
        }
        if let Some(plan) = &links.preview {
            ui.strong(format!(
                "{} will relink · {} frames skipped as ambiguous",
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
                    for name in &links.ambiguous {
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
                links.start(ui.ctx(), &mut self.session, None);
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn relink_preview_survives_failed_spawn_and_closed_receiver() {
        let session = StudioSession::default();
        let folder = tempfile::tempdir().unwrap();
        let mut preview = Some(
            Preview::new(
                session.link_key(),
                &[],
                folder.path(),
                &AtomicBool::new(false),
            )
            .unwrap(),
        );
        assert!(
            start_with_preview(&mut preview, |_| Err(std::io::Error::other("spawn failed")))
                .is_err()
        );
        assert!(preview.is_some());
        assert!(start_with_preview(&mut preview, |_| Ok(())).is_err());
        assert!(preview.is_some());
    }

    #[test]
    fn relink_scan_cancel_and_edit_reject_pending_results() {
        let mut app = StudioApp::new_headless();
        let dir = tempfile::tempdir().unwrap();
        let ctx = egui::Context::default();
        let folder = Some(dir.path().to_owned());
        app.artwork_rows.refresh(&app.session);
        app.artwork_rows
            .start(&ctx, &mut app.session, folder.clone());
        let token = app.artwork_rows.pending.as_ref().unwrap().cancel.clone();
        app.artwork_rows.pending = None;
        assert!(token.load(Ordering::Relaxed));
        app.artwork_rows.start(&ctx, &mut app.session, folder);
        let token = app.artwork_rows.pending.as_ref().unwrap().cancel.clone();
        app.session.commit_title_edit();
        app.finish_link_scan();
        assert!(token.load(Ordering::Relaxed));
        assert!(app.artwork_rows.pending.is_none() && app.artwork_rows.preview.is_none());
        assert_eq!(
            ambiguous_names(&["shared.png".into(), "shared.png".into()]),
            ["shared.png (2 frames)"]
        );
    }
}
