mod reports;
use super::*;
use crate::studio::links::{Filter, Key};
use recto_core::{
    model::types::PreflightIssue,
    preflight::{print_readiness, Cause},
};
use std::collections::{BTreeMap, HashMap};

#[derive(Default)]
pub(super) struct Checklist {
    key: Option<Key>,
    issues: Vec<PreflightIssue>,
    filter: Option<String>,
    rows: Vec<Row>,
    cursor: Option<usize>,
    approved: bool,
    reports: reports::Reports,
    output: Option<(Key, &'static str, &'static str)>,
}

enum Row {
    Header(Cause, usize, usize),
    Finding(usize),
}

fn findings(session: &StudioSession) -> Vec<PreflightIssue> {
    let mut issues = session.preflight_issues().to_vec();
    let mut positions = HashMap::new();
    let mut extra = |spread: usize, id: &str, page, code: &str, message: String| {
        issues.push(PreflightIssue {
            id: format!("{code}-{spread}-{id}"),
            severity: if code == "MISSING_LINK" {
                "error"
            } else {
                "warning"
            }
            .into(),
            code: code.into(),
            message,
            spread_index: spread,
            page_number: page,
            element_id: Some(id.to_owned()),
            action_label: None,
        });
    };
    for (si, sp) in session.state.spreads.iter().enumerate() {
        for (ei, frame) in sp.elements.iter().enumerate() {
            let page = sp
                .pages
                .iter()
                .find(|p| p.id == frame.page_id())
                .map(|p| p.page_number);
            positions.insert(frame.id(), (si, ei, page));
            if let CanvasElement::Table(t) = frame {
                if let Some(message) = recto_export::idml_export::table_issue(t) {
                    extra(si, frame.id(), page, "IDML_TABLE", message.into());
                }
            }
        }
    }
    for item in print_readiness(&session.state)
        .items
        .into_iter()
        .filter(|i| i.code == "font")
    {
        if let Some(&(si, _, page)) = positions.get(item.element_id.as_str()) {
            extra(
                si,
                &item.element_id,
                page,
                "FONT_NOT_EMBEDDED",
                item.message,
            );
        }
    }
    for link in session.document_links() {
        let code = match link.status {
            Filter::Missing => "MISSING_LINK",
            Filter::Modified => "MODIFIED_LINK",
            _ => continue,
        };
        let page = positions.get(link.id.as_str()).and_then(|p| p.2);
        extra(
            link.spread,
            &link.id,
            page,
            code,
            format!("{} · open Links to relink", link.name),
        );
    }
    issues.sort_by_key(|issue| {
        (
            issue.spread_index,
            issue.page_number,
            issue
                .element_id
                .as_deref()
                .and_then(|id| positions.get(id))
                .map(|p| p.1),
        )
    });
    issues
}

impl Checklist {
    pub(super) fn invalidate(&mut self) {
        self.key = None;
    }
    pub(super) fn output(&mut self, key: Key, label: &'static str, status: &'static str) {
        if status == "Pending" {
            self.reports.invalidate_export(label);
        }
        self.output = Some((key, label, status));
    }
    fn refresh(&mut self, session: &StudioSession, filter: Option<&str>, force: bool) {
        let key = session.link_key();
        self.reports.update(key, force);
        let changed = self.key != Some(key);
        if !changed && !force && self.filter.as_deref() == filter {
            return;
        }
        if changed || force {
            let next = findings(session);
            if changed || next != self.issues {
                self.approved = false;
            }
            if self.output.is_some_and(|(revision, _, _)| revision != key) {
                self.output = None;
            }
            self.cursor = None;
            self.key = Some(key);
            self.issues = next;
        }
        self.filter = filter.map(str::to_owned);
        // A filter changes only the visible rows. Keep the document-order cursor
        // so leaving a frame starts from the finding the user was reviewing.
        if let Some(id) = filter {
            if self
                .cursor
                .is_none_or(|i| self.issues[i].element_id.as_deref() != Some(id))
            {
                self.cursor = self
                    .issues
                    .iter()
                    .position(|issue| issue.element_id.as_deref() == Some(id));
            }
        }
        self.rows.clear();
        let mut groups = BTreeMap::<Cause, Vec<usize>>::new();
        for (i, issue) in self.issues.iter().enumerate() {
            if filter.is_none() || issue.element_id.as_deref() == filter {
                groups.entry(Cause::of(issue)).or_default().push(i);
            }
        }
        for (group, indices) in groups {
            let errors = indices
                .iter()
                .filter(|&&i| self.issues[i].severity == "error")
                .count();
            self.rows
                .push(Row::Header(group, errors, indices.len() - errors));
            self.rows.extend(indices.into_iter().map(Row::Finding));
        }
    }

    fn panel(&mut self, ui: &mut egui::Ui, key: Key, editing: bool) {
        let errors = self.issues.iter().filter(|i| i.severity == "error").count();
        ui.collapsing("Pre-export checklist", |ui| {
            ui.strong("1   Output generation");
            ui.label(self.output.map_or_else(
                || "Pending · no current export".into(),
                |(_, label, state)| format!("{label} · {state}"),
            ));
            ui.strong("2   Automated checks");
            ui.label(format!(
                "Preflight · {errors} errors · {} warnings",
                self.issues.len() - errors
            ));
            ui.weak("veraPDF · Not run");
            ui.weak("EPUBCheck · Not run");
            self.reports.panel(ui, key, editing);
            ui.strong("3   Printer approval");
            ui.checkbox(&mut self.approved, "Printer approved this revision");
        });
    }
}

impl StudioApp {
    fn step_issue(&mut self, forward: bool) {
        self.preflight_frame_filter = None;
        self.checks.refresh(&self.session, None, false);
        let n = self.checks.issues.len();
        if n == 0 {
            return;
        }
        let index = match (self.checks.cursor, forward) {
            (None, true) => 0,
            (None, false) => n - 1,
            (Some(i), true) => (i + 1) % n,
            (Some(i), false) => (i + n - 1) % n,
        };
        self.open_issue(index);
    }

    fn open_issue(&mut self, index: usize) {
        self.checks.cursor = Some(index);
        let issue = &self.checks.issues[index];
        self.reveal_on_canvas(issue.spread_index, issue.element_id.clone());
    }

    pub(super) fn ui_preflight_tab(&mut self, ui: &mut egui::Ui) {
        ui.heading("Preflight");
        if self
            .preflight_frame_filter
            .as_ref()
            .is_some_and(|(doc, spread, _)| {
                *doc != self.session.document_generation
                    || *spread != self.session.state.active_spread_index
            })
            || (self.preflight_frame_filter.is_some() && ui.button("Show all findings").clicked())
        {
            self.preflight_frame_filter = None;
        }
        let (prev, next, force) = ui
            .horizontal_wrapped(|ui| {
                (
                    ui.button("Previous").clicked(),
                    ui.button("Next").clicked(),
                    ui.button("Refresh").clicked(),
                )
            })
            .inner;
        let filter = self
            .preflight_frame_filter
            .as_ref()
            .map(|(_, _, id)| id.as_str());
        self.checks.refresh(&self.session, filter, force);
        if prev || next {
            self.step_issue(next);
        }
        self.checks.panel(
            ui,
            self.session.link_key(),
            self.edit_in_progress() || self.project_load.is_some() || self.project_save.is_some(),
        );
        let checks = &self.checks;
        if checks.rows.is_empty() {
            ui.weak("No issues found.");
            return;
        }
        let mut list = egui::ScrollArea::vertical()
            .id_salt(("preflight_findings", &self.preflight_frame_filter));
        let height = 40.;
        if prev || next {
            if let Some(row) = checks
                .rows
                .iter()
                .position(|r| matches!(r,Row::Finding(i) if Some(*i)==checks.cursor))
            {
                list = list.vertical_scroll_offset(
                    row.saturating_sub(1) as f32 * (height + ui.spacing().item_spacing.y),
                );
            }
        }
        let mut target = None;
        list.show_rows(ui, height, checks.rows.len(), |ui, rows| {
            for row in rows {
                match checks.rows[row] {
                    Row::Header(cause, errors, warnings) => {
                        ui.vertical(|ui| {
                            ui.set_min_height(height);
                            ui.strong(cause.label());
                            ui.weak(format!("{errors} errors · {warnings} warnings"));
                        });
                    }
                    Row::Finding(i) => {
                        let issue = &checks.issues[i];
                        let location = issue.page_number.map_or_else(
                            || format!("Sp. {}", issue.spread_index + 1),
                            |p| format!("p. {p}"),
                        );
                        let text = format!(
                            "{} · {location} · {}\n{}",
                            issue.severity,
                            issue.code.replace('_', " ").to_lowercase(),
                            issue.message
                        );
                        if ui
                            .add_sized(
                                [ui.available_width(), height],
                                egui::Button::selectable(checks.cursor == Some(i), text).truncate(),
                            )
                            .on_hover_text(&issue.message)
                            .clicked()
                        {
                            target = Some(i);
                        }
                    }
                }
            }
        });
        if let Some(i) = target {
            self.open_issue(i);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn grouped_preflight_cycles_fixes_and_resets_approval() {
        let mut app = StudioApp::new_headless();
        let s = &mut app.session;
        for sp in &mut s.state.spreads {
            sp.elements.clear();
        }
        s.state.active_spread_index = 0;
        let id = s
            .add_text_frame(20., 20., 40., 12., &"overflow ".repeat(200))
            .unwrap();
        let sp = &mut s.state.spreads[1];
        sp.elements.push(
            recto_core::model::types::ImageElement {
                id: "missing".into(),
                page_id: sp.pages[0].id.clone(),
                src: "/absent/recto-missing.png".into(),
                ..Default::default()
            }
            .into(),
        );
        s.commit_mutation("Two spreads");
        app.checks.refresh(s, None, false);
        assert!(matches!(
            app.checks.rows[0],
            Row::Header(Cause::Overset, 1, 0)
        ));
        assert!(app
            .checks
            .rows
            .iter()
            .any(|r| matches!(r, Row::Header(Cause::Links, 1, 0))));
        assert!(app
            .checks
            .rows
            .iter()
            .any(|r| matches!(r, Row::Header(Cause::Fonts, 0, 1))));
        app.step_issue(true);
        assert_eq!(app.session.first_selected_id(), Some(id.as_str()));
        app.step_issue(false);
        assert_eq!(app.session.state.active_spread_index, 1);
        assert_eq!(app.session.first_selected_id(), Some("missing"));
        app.step_issue(true);
        assert_eq!(app.session.state.active_spread_index, 0);
        app.checks.approved = true;
        app.checks
            .output(app.session.link_key(), "PDF", "File created");
        let CanvasElement::Text(t) = &mut app.session.state.spreads[0].elements[0] else {
            panic!()
        };
        t.text.clear();
        app.session.commit_active_spread("Fix overset");
        app.checks.refresh(&app.session, None, false);
        assert!(!app.checks.approved && app.checks.output.is_none());
        assert!(!app
            .checks
            .rows
            .iter()
            .any(|r| matches!(r, Row::Header(Cause::Overset, _, _))));
    }

    #[test]
    fn preflight_step_leaves_frame_filter_at_current_finding() {
        let mut app = StudioApp::new_headless();
        let s = &mut app.session;
        for sp in &mut s.state.spreads {
            sp.elements.clear();
        }
        for y in [10., 40., 70.] {
            s.add_text_frame(10., y, 40., 15., "Test").unwrap();
        }
        app.checks.refresh(s, None, false);
        let id = app.checks.issues[1].element_id.clone().unwrap();
        for (forward, expected) in [(true, 2), (false, 0)] {
            app.preflight_frame_filter = Some((app.session.document_generation, 0, id.clone()));
            app.checks.refresh(&app.session, Some(&id), false);
            app.open_issue(1);
            app.step_issue(forward);
            assert_eq!(app.checks.cursor, Some(expected));
            assert!(app.preflight_frame_filter.is_none());
            assert_eq!(
                app.session.first_selected_id(),
                app.checks.issues[expected].element_id.as_deref()
            );
        }
    }
}
