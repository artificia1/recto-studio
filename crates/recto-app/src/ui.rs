use egui::{
    self, Align2, Color32, CornerRadius, FontId, Frame, Margin, Pos2, Rect, Sense, Stroke,
    StrokeKind, Vec2,
};
use recto_core::appearance::{Accent, ButtonStyle, PasteboardTone, Theme};
use recto_core::export::imposition::plan_imposition;
use recto_core::model::types::{
    page_preset_dimension, CanvasElement, ColumnRuleSettings, FontAsset, PagePreset, Spread,
    SpreadElements, TextWrapSettings,
};
use recto_core::persistence::RecoveryJournal;
use rfd::FileDialog;

use crate::canvas::{
    element_layer_id, element_layout_editable, element_z_index, looks_like_svg, page_offset_mm,
    FrameLock,
};
use crate::color_wheel::{ColorTarget, ColorWheelState};
use crate::gpu_canvas::{
    canvas_content_rect, hit_test_active_resize_handle, paint_cached_meshes, paint_spread_gpu,
    record_canvas_meshes, spread_transform, CachedMesh, CanvasMotion, GpuRenderCache, ResizeHandle,
};
use crate::snap::hit_test_selectable_element;
use crate::studio::{
    ImportedFont, InterchangeFormat, LinkedTextEdit, ModalDialog, PreparedPublication,
    PublicationExport, RightTab, StudioSession, TextFit, TextFitResult, ToolMode,
};
use crate::theme_icons::{
    apply_studio_style, paint_tool_icon, parse_color32, ACCENT_BLEED, ACCENT_CYAN, ACCENT_WARM,
};

fn spread_label(index: usize, spread: &Spread) -> String {
    match (spread.pages.first(), spread.pages.last()) {
        (Some(first), Some(last)) if first.page_number != last.page_number => {
            format!(
                "Spread {} · pp. {}–{}",
                index + 1,
                first.page_number,
                last.page_number
            )
        }
        (Some(first), _) => format!("Spread {} · p. {}", index + 1, first.page_number),
        _ => format!("Spread {}", index + 1),
    }
}

fn is_embedded_artwork(source: &str) -> bool {
    let source = source.trim_start();
    source.starts_with("data:") || looks_like_svg(source.as_bytes())
}

struct DragMoveOrigin {
    id: String,
    spread: usize,
    revision: u64,
    start_pointer_mm: (f64, f64),
    start_elem_mm: (f64, f64),
    position_mm: (f64, f64),
}

impl DragMoveOrigin {
    fn new(session: &StudioSession, id: String, pointer: (f64, f64), position: (f64, f64)) -> Self {
        Self {
            id,
            spread: session.state.active_spread_index,
            revision: session.canvas_revision,
            start_pointer_mm: pointer,
            start_elem_mm: position,
            position_mm: position,
        }
    }

    fn is_current(&self, session: &StudioSession) -> bool {
        self.spread == session.state.active_spread_index
            && self.revision == session.canvas_revision
            && session.first_selected_id() == Some(self.id.as_str())
    }

    fn translation(&self) -> Option<(f64, f64)> {
        (self.position_mm != self.start_elem_mm).then_some((
            self.position_mm.0 - self.start_elem_mm.0,
            self.position_mm.1 - self.start_elem_mm.1,
        ))
    }
}

#[derive(Clone)]
struct DragResizeOrigin {
    handle: ResizeHandle,
    start_pointer_mm: (f64, f64),
    start_bounds_mm: (f64, f64, f64, f64),
    resized: bool,
}

struct CanvasTextEdit {
    id: String,
    text: String,
    focus: bool,
    focus_click: Option<Pos2>,
    selection_anchor: Option<egui::text::CCursor>,
}

fn canvas_edit_line_x(line: &recto_layout::story_layout::StoryLine, index: usize) -> f32 {
    let line_chars = line.end.saturating_sub(line.start);
    let drawn_chars: usize = line
        .segments
        .iter()
        .map(|segment| segment.text.chars().count())
        .sum();
    let mut offset = index.saturating_sub(line.start).min(line_chars) as f64 * drawn_chars as f64
        / line_chars.max(1) as f64;
    for segment in &line.segments {
        let count = segment.text.chars().count();
        if count != 0 && offset <= count as f64 {
            return (segment.x + segment.width * offset / count as f64) as f32;
        }
        offset -= count as f64;
    }
    line.segments
        .last()
        .map_or(0.0, |segment| (segment.x + segment.width) as f32)
}

fn canvas_edit_hit(
    lines: &[recto_layout::story_layout::StoryLine],
    point: Pos2,
) -> Option<egui::text::CCursor> {
    for line in lines {
        let Some(cap) = line
            .segments
            .first()
            .filter(|segment| segment.baseline_offset_mm > 0.0)
        else {
            continue;
        };
        if (cap.x..=cap.x + cap.width).contains(&f64::from(point.x))
            && (line.y..=line.bottom()).contains(&f64::from(point.y))
        {
            let before = f64::from(point.x) < cap.x + cap.width / 2.0;
            let index = if before {
                line.start
            } else {
                line.start + cap.text.chars().count()
            };
            let mut caret = egui::text::CCursor::new(index);
            caret.prefer_next_row = before;
            return Some(caret);
        }
    }
    let line = lines.iter().min_by(|a, b| {
        let distance = |line: &recto_layout::story_layout::StoryLine| {
            let left = canvas_edit_line_x(line, line.start);
            let right = canvas_edit_line_x(line, line.end);
            let vertical = (line.y as f32 - point.y)
                .max(point.y - (line.y + line.height) as f32)
                .max(0.0);
            let horizontal = (left - point.x).max(point.x - right).max(0.0);
            vertical * vertical + horizontal * horizontal
        };
        distance(a).total_cmp(&distance(b))
    })?;
    // Find the insertion boundary nearest the click without walking every
    // character in a long line.
    let mut first = line.start;
    let mut last = line.end;
    while first < last {
        let mid = first + (last - first) / 2;
        let center = (canvas_edit_line_x(line, mid) + canvas_edit_line_x(line, mid + 1)) * 0.5;
        if point.x < center {
            last = mid;
        } else {
            first = mid + 1;
        }
    }
    let mut caret = egui::text::CCursor::new(first);
    caret.prefer_next_row = first == line.start;
    Some(caret)
}

fn canvas_edit_line_index(
    lines: &[recto_layout::story_layout::StoryLine],
    caret: egui::text::CCursor,
) -> Option<usize> {
    let index: usize = caret.index.into();
    let current = lines
        .partition_point(|line| line.start <= index)
        .saturating_sub(1);
    let previous = current.checked_sub(1);
    if !caret.prefer_next_row && previous.is_some_and(|i| lines[i].end == index) {
        previous
    } else {
        (!lines.is_empty()).then_some(current)
    }
}

fn zoom_canvas_at(session: &mut StudioSession, factor: f32, anchor: Vec2) {
    let old_zoom = session.zoom;
    let new_zoom = (old_zoom * factor).clamp(0.2, 6.0);
    let adjustment = 1.0 - new_zoom / old_zoom;
    session.pan_px[0] += (anchor.x - session.pan_px[0]) * adjustment;
    session.pan_px[1] += (anchor.y - session.pan_px[1]) * adjustment;
    session.zoom = new_zoom;
}

fn typeface_picker(
    ui: &mut egui::Ui,
    id: &str,
    width: f32,
    family: &mut String,
    embedded: &[FontAsset],
) -> (bool, egui::Response) {
    let selected = family.split(',').next().unwrap_or("").trim();
    let mut choice = None;
    let response = egui::ComboBox::from_id_salt(id)
        .width(width)
        .height(260.0)
        .truncate()
        .selected_text(if selected.is_empty() {
            "Default"
        } else {
            selected
        })
        .show_ui(ui, |ui| {
            for (name, value) in [
                ("Georgia", "Georgia, serif"),
                ("Times New Roman", "Times New Roman, serif"),
                ("Inter", "Inter, sans-serif"),
                ("Arial", "Arial, sans-serif"),
                ("Consolas", "Consolas, monospace"),
            ] {
                if ui
                    .selectable_label(family.as_str() == value, name)
                    .clicked()
                {
                    choice = Some(value);
                }
            }
            if !embedded.is_empty() {
                ui.separator();
                ui.weak("Embedded fonts");
                for font in embedded {
                    if ui
                        .selectable_label(family.as_str() == font.family, &font.family)
                        .clicked()
                    {
                        choice = Some(font.family.as_str());
                    }
                }
            }
        })
        .response;
    let changed = choice.is_some_and(|choice| {
        if family.as_str() == choice {
            return false;
        }
        family.clear();
        family.push_str(choice);
        true
    });
    (changed, response)
}

struct ProjectLoad {
    revision: u64,
    font_generation: u64,
    result: std::sync::mpsc::Receiver<Result<LoadedProject, String>>,
}

struct PendingTextFit {
    revision: u64,
    spread: usize,
    font_generation: u64,
    result: std::sync::mpsc::Receiver<Result<TextFitResult, String>>,
}

struct PendingFontImport {
    document: u64,
    result: std::sync::mpsc::Receiver<Result<ImportedFont, String>>,
}

struct PendingLinkedEdit {
    document: u64,
    font_generation: u64,
    original: std::sync::Arc<recto_core::model::types::ProjectState>,
    draft: CanvasTextEdit,
    result: std::sync::mpsc::Receiver<Result<LinkedTextEdit, String>>,
}

struct LoadedProject {
    publication: PreparedPublication,
    save_path: Option<std::path::PathBuf>,
    message: String,
}

struct ProjectSave {
    path: std::path::PathBuf,
    document: u64,
    revision: u64,
    close_after_save: bool,
    export_label: Option<&'static str>,
    result: std::sync::mpsc::Receiver<Result<WriteOutcome, String>>,
}

enum WriteOutcome {
    Saved(u64),
    Exported(String),
}

#[derive(Default)]
struct ArtworkRows {
    key: Option<(u64, usize)>,
    indices: Vec<usize>,
}

fn paint_overview_preview(
    preview: &egui::Painter,
    spread: &Spread,
    page_width_mm: f64,
    page: Rect,
    scale: f32,
    hidden_layers: &[String],
) {
    let mut blocks = egui::Mesh::default();
    let mut visible_elements: Vec<_> = spread
        .elements
        .iter()
        .filter(|element| {
            element_layer_id(element)
                .is_none_or(|id| !hidden_layers.iter().any(|hidden| hidden == id))
        })
        .collect();
    visible_elements.sort_by_key(|element| element_z_index(element));
    // On dense thumbnails, a few evenly spaced marks convey the text frame's
    // extent without uploading thousands of overlapping subpixel line quads.
    let dense = visible_elements.len() >= 64;
    for el in visible_elements {
        let x = el.x() + page_offset_mm(spread, page_width_mm, el.page_id());
        let bounds = Rect::from_min_size(
            page.min + Vec2::new(x as f32, el.y() as f32) * scale,
            Vec2::new(el.width() as f32, el.height() as f32) * scale,
        );
        let visible = bounds.intersect(page);
        if !visible.is_positive() {
            continue;
        }
        if !matches!(el, CanvasElement::Text(_)) && !blocks.is_empty() {
            preview.add(egui::Shape::mesh(std::mem::take(&mut blocks)));
        }
        match el {
            CanvasElement::Text(t) => {
                if t.text.is_empty() || visible.width() < 3.0 {
                    continue;
                }
                let step = ((t.font_size_pt * 0.35 * t.line_height) as f32 * scale).clamp(2.2, 5.0);
                let fg = parse_color32(&t.color, t.opacity).unwrap_or(Color32::from_gray(48));
                let first = bounds.min.y + step * 0.6;
                let skipped = ((visible.min.y - first) / step).ceil().max(0.0);
                let start = (first + skipped * step).max(visible.min.y);
                let line_count = ((visible.max.y - 1.0 - start) / step).ceil().max(0.0) as usize;
                let marks = if dense { line_count.min(4) } else { line_count };
                let half_height = (step * 0.45).max(0.8) / 2.0;
                for mark in 0..marks {
                    let line = mark * line_count.saturating_sub(1) / marks.saturating_sub(1).max(1);
                    let ly = start + line as f32 * step;
                    let mark_bounds = Rect::from_min_max(
                        Pos2::new(bounds.min.x + 1.0, ly - half_height),
                        Pos2::new(bounds.max.x - 1.5, ly + half_height),
                    )
                    .intersect(visible);
                    if mark_bounds.is_positive() {
                        blocks.add_colored_rect(mark_bounds, fg);
                    }
                }
            }
            CanvasElement::Image(_) => {
                preview.rect_filled(bounds, 0, Color32::from_rgb(203, 213, 225));
                preview.line_segment(
                    [bounds.left_top(), bounds.right_bottom()],
                    Stroke::new(0.6, Color32::from_gray(130)),
                );
            }
            CanvasElement::Shape(s) => {
                let col =
                    parse_color32(&s.fill_color, s.opacity).unwrap_or(Color32::from_gray(190));
                preview.rect_filled(bounds, 0, col);
            }
            CanvasElement::Table(_) => {
                preview.rect_filled(bounds, 0, Color32::from_gray(236));
                preview.rect_stroke(
                    bounds,
                    0,
                    Stroke::new(0.8, Color32::from_gray(120)),
                    StrokeKind::Inside,
                );
            }
            CanvasElement::Path(_) => {
                preview.rect_stroke(
                    bounds,
                    0,
                    Stroke::new(0.8, Color32::from_gray(90)),
                    StrokeKind::Inside,
                );
            }
        }
    }
    if !blocks.is_empty() {
        preview.add(egui::Shape::mesh(blocks));
    }
}

#[derive(Default)]
struct OverviewPreviews {
    layout: Option<(u64, u32, u32)>,
    tiles: std::collections::HashMap<usize, OverviewTile>,
    hidden_layers: Vec<String>,
}

impl OverviewPreviews {
    fn retain_visible_and_nearby(&mut self, visible: std::ops::Range<usize>, columns: usize) {
        const NEARBY_MESH_BUDGET_BYTES: usize = 8 * 1024 * 1024;
        if visible.is_empty() {
            self.tiles.clear();
            return;
        }
        // Keep already-built previews just outside view so reversing the scroll
        // direction does not immediately rebuild them. Never draw these tiles.
        let padding = columns * 2;
        let nearby = visible.start.saturating_sub(padding)..visible.end.saturating_add(padding);
        self.tiles.retain(|index, _| nearby.contains(index));
        let mut bytes_left = NEARBY_MESH_BUDGET_BYTES;
        for distance in 0..padding {
            let before = visible.start.checked_sub(distance + 1);
            let after = visible.end + distance;
            for index in before.into_iter().chain([after]) {
                if let Some(tile) = self.tiles.get(&index) {
                    if let Some(remaining) = bytes_left.checked_sub(tile.mesh_bytes) {
                        bytes_left = remaining;
                    } else {
                        self.tiles.remove(&index);
                    }
                }
            }
        }
    }
}

struct OverviewTile {
    elements: SpreadElements,
    page_ids: Vec<String>,
    geometry: (f64, Vec2, f32),
    meshes: Vec<CachedMesh>,
    mesh_bytes: usize,
}

impl OverviewTile {
    fn matches(&self, spread: &Spread, geometry: (f64, Vec2, f32)) -> bool {
        self.geometry == geometry
            && self.elements.as_ptr() == spread.elements.as_ptr()
            && self
                .page_ids
                .iter()
                .eq(spread.pages.iter().map(|page| &page.id))
    }
}

pub struct StudioApp {
    pub session: StudioSession,
    pub gpu_cache: GpuRenderCache,
    pub color_wheel: ColorWheelState,
    drag_move: Option<DragMoveOrigin>,
    drag_resize: Option<DragResizeOrigin>,
    pan_drag_position: Option<Pos2>,
    canvas_press: Option<Pos2>,
    draw_start_mm: Option<(f64, f64)>,
    draw_cur_mm: Option<(f64, f64)>,
    inline_text_buf: String,
    inline_edit_id: Option<String>,
    pending_control_edit: Option<&'static str>,
    show_spread_overview: bool,
    show_inspector: bool,
    inspector_style: Option<(std::sync::Arc<egui::Style>, std::sync::Arc<egui::Style>)>,
    properties_findings: Option<(u64, usize, String, usize)>,
    collaboration: Option<crate::collaboration::LiveSession>,
    collaboration_address: String,
    collaboration_code: String,
    collaboration_status: String,
    collaboration_revision: u64,
    collaboration_document: u64,
    collaboration_accept: Option<(u64, u64, crate::studio::StudioSnapshot)>,
    collaboration_joining: bool,
    collaboration_trusted: bool,
    collaboration_pending: Option<(u64, u64, PreparedPublication, bool)>,
    preflight_frame_filter: Option<(u64, usize, String)>,
    reveal_frame: Option<(u64, usize, String)>,
    reveal_overview_spread: bool,
    canvas_text_edit: Option<CanvasTextEdit>,
    process_ink_percent: [u8; 4],
    title_edited: bool,
    project_load: Option<ProjectLoad>,
    text_fit: Option<PendingTextFit>,
    font_import: Option<PendingFontImport>,
    footnote_draft: Option<(u64, String, String)>,
    linked_edit: Option<PendingLinkedEdit>,
    ui_context: Option<egui::Context>,
    project_save: Option<ProjectSave>,
    thread_source: Option<String>,
    artwork_rows: ArtworkRows,
    overview_previews: OverviewPreviews,
    properties_target: Option<egui::Id>,
    pages_position: Option<(u64, usize)>,
    #[cfg(any(target_os = "windows", test))]
    frame_timings: Vec<(&'static str, std::time::Duration)>,
    #[cfg(test)]
    measure_frame_sections: bool,
}

impl StudioApp {
    #[cfg(not(target_os = "windows"))]
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        Self::new_with_context(&cc.egui_ctx)
    }

    pub fn new_with_context(ctx: &egui::Context) -> Self {
        let mut app = Self::new_headless();
        // Install the editor fonts before egui starts its first pass, so it
        // does not build a default atlas and replace it during the same draw.
        app.sync_theme_and_fonts(ctx);
        app.gpu_cache.start_story_worker(ctx);
        if let Err(error) = app.gpu_cache.start_artwork_worker() {
            eprintln!("Unable to start the artwork preview worker: {error}");
        }
        app
    }

    pub fn new_headless() -> Self {
        Self {
            session: StudioSession::default(),
            gpu_cache: GpuRenderCache::default(),
            color_wheel: ColorWheelState::default(),
            drag_move: None,
            drag_resize: None,
            pan_drag_position: None,
            canvas_press: None,
            draw_start_mm: None,
            draw_cur_mm: None,
            inline_text_buf: String::new(),
            inline_edit_id: None,
            pending_control_edit: None,
            show_spread_overview: false,
            show_inspector: true,
            inspector_style: None,
            properties_findings: None,
            collaboration: None,
            collaboration_address: "127.0.0.1:45782".into(),
            collaboration_code: String::new(),
            collaboration_status: "Disconnected".into(),
            collaboration_revision: 0,
            collaboration_document: 0,
            collaboration_accept: None,
            collaboration_joining: false,
            collaboration_trusted: false,
            collaboration_pending: None,
            preflight_frame_filter: None,
            reveal_frame: None,
            reveal_overview_spread: false,
            canvas_text_edit: None,
            process_ink_percent: [0, 0, 0, 100],
            title_edited: false,
            project_load: None,
            text_fit: None,
            font_import: None,
            footnote_draft: None,
            linked_edit: None,
            ui_context: None,
            project_save: None,
            thread_source: None,
            artwork_rows: ArtworkRows::default(),
            overview_previews: OverviewPreviews::default(),
            properties_target: None,
            pages_position: None,
            #[cfg(any(target_os = "windows", test))]
            frame_timings: Vec::new(),
            #[cfg(test)]
            measure_frame_sections: false,
        }
    }

    fn sync_theme_and_fonts(&mut self, ctx: &egui::Context) {
        if self.session.fonts_dirty {
            ctx.set_fonts(self.session.font_defs.clone());
            self.session.fonts_dirty = false;
        }
        if self.session.theme_dirty {
            apply_studio_style(ctx, &self.session.appearance);
            self.session.theme_dirty = false;
        }
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        let wants_kb = ctx.egui_wants_keyboard_input();
        let (undo, redo, save, find, quick, del, copy, key_tool, toggle_guides, fit_frame) = ctx
            .input(|i| {
                use egui::Key;
                let (mut undo, mut redo, mut save, mut find, mut quick) =
                    (false, false, false, false, false);
                let (mut del, mut copy, mut tool, mut guides) = (false, false, None, false);
                let mut fit_frame = false;
                // A full chord can arrive in one frame, including modifier release.
                for event in &i.events {
                    if matches!(event, egui::Event::Copy) && !wants_kb {
                        copy = true;
                    }
                    let egui::Event::Key {
                        key,
                        pressed: true,
                        modifiers,
                        ..
                    } = event
                    else {
                        continue;
                    };
                    if modifiers.alt {
                        if !wants_kb
                            && *key == Key::C
                            && (modifiers.ctrl || modifiers.mac_cmd || modifiers.command)
                        {
                            fit_frame = true;
                        }
                        continue;
                    }
                    if modifiers.ctrl || modifiers.mac_cmd || modifiers.command {
                        match key {
                            Key::Z if !modifiers.shift => undo = true,
                            Key::Y | Key::Z => redo = true,
                            Key::S => save = true,
                            Key::F => find = true,
                            Key::K => quick = true,
                            Key::C if !wants_kb => copy = true,
                            _ => {}
                        }
                    } else if !wants_kb {
                        match key {
                            Key::Delete => del = true,
                            Key::W => guides = true,
                            Key::V => tool = Some(ToolMode::Select),
                            Key::A => tool = Some(ToolMode::DirectSelect),
                            Key::T => tool = Some(ToolMode::Text),
                            Key::R => tool = Some(ToolMode::Rectangle),
                            Key::O => tool = Some(ToolMode::Ellipse),
                            Key::L => tool = Some(ToolMode::Line),
                            Key::P => tool = Some(ToolMode::Pen),
                            Key::I => tool = Some(ToolMode::Eyedropper),
                            Key::H => tool = Some(ToolMode::Hand),
                            Key::Z => tool = Some(ToolMode::Zoom),
                            _ => {}
                        }
                    }
                }
                (
                    undo, redo, save, find, quick, del, copy, tool, guides, fit_frame,
                )
            });
        if undo && !wants_kb {
            self.finish_title_edit();
            self.session.undo();
        }
        if redo && !wants_kb {
            self.session.redo();
        }
        if save {
            if let Some(path) = self.session.current_file.clone() {
                self.start_project_save(ctx, path);
            } else if let Some(p) = FileDialog::new()
                .add_filter("Recto Publication", &["recto", "rectoarchive"])
                .save_file()
            {
                self.start_project_save(ctx, p);
            }
        }
        if find {
            self.session.modal = Some(ModalDialog::FindChange);
        }
        if quick {
            self.session.modal = Some(ModalDialog::QuickApply);
        }
        if del && self.inline_edit_id.is_none() {
            self.session.delete_selected();
        }
        if copy && self.inline_edit_id.is_none() {
            let _ = self.session.copy_selected_to_clipboard();
        }
        if let Some(t) = key_tool {
            self.session.tool = t;
        }
        if toggle_guides {
            self.session.show_guides = !self.session.show_guides;
        }
        if fit_frame {
            if let Some(id) = self.session.first_selected_id().map(str::to_owned) {
                self.start_text_fit(ctx, &id, TextFit::Frame);
            }
        }
    }

    fn displayed_frame_position(&self, element: &CanvasElement) -> (f64, f64) {
        self.drag_move
            .as_ref()
            .filter(|drag| drag.id == element.id() && drag.is_current(&self.session))
            .map_or((element.x(), element.y()), |drag| drag.position_mm)
    }

    fn render_top_bar(&mut self, ui: &mut egui::Ui) {
        let frame = Frame::NONE
            .fill(ui.visuals().panel_fill)
            .inner_margin(Margin {
                left: 10,
                right: 10,
                top: 5,
                bottom: 5,
            })
            .stroke(Stroke::new(
                1.0,
                ui.visuals().widgets.noninteractive.bg_stroke.color,
            ));
        egui::Panel::top("top_control_bar")
            .frame(frame)
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    // Brand Identity + Doc Title + Menus
                    ui.label(
                        egui::RichText::new("RECTO")
                            .strong()
                            .size(13.0)
                            .color(ui.visuals().text_color()),
                    );
                    ui.label(
                        egui::RichText::new("STUDIO")
                            .size(10.0)
                            .color(ui.visuals().selection.stroke.color)
                            .strong(),
                    );
                    ui.add_space(6.0);

                    let resp = ui.add_sized(
                        [150.0, 22.0],
                        egui::TextEdit::singleline(&mut self.session.state.settings.title)
                            .margin(Vec2::new(6.0, 3.0)),
                    );
                    if resp.changed() {
                        self.session.dirty = true;
                        self.title_edited = true;
                    }
                    if resp.lost_focus() {
                        self.finish_title_edit();
                    }

                    ui.separator();
                    ui.menu_button("File", |ui| {
                        if ui.button("New Publication…").clicked() {
                            self.session.modal = Some(ModalDialog::NewProject);
                            ui.close();
                        }
                        if ui.button("Open (.recto / .rectoarchive)…").clicked() {
                            if let Some(path) = FileDialog::new()
                                .add_filter("Recto Project", &["recto", "rectoarchive", "json"])
                                .pick_file()
                            {
                                self.start_project_load(ui.ctx(), path);
                            }
                            ui.close();
                        }
                        if ui.button("Open Book Manifest (.rectobook)…").clicked() {
                            if let Some(path) = FileDialog::new()
                                .add_filter("Recto Book", &["rectobook", "json"])
                                .pick_file()
                            {
                                if let Err(e) = self.session.open_book_archive_path(&path) {
                                    self.session.status_message = e;
                                }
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
                                    self.import_publication_file(ui.ctx(), path);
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
                                        "png", "jpg", "jpeg", "webp", "tif", "tiff", "gif", "bmp",
                                        "svg", "psd",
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
                                    if let Some(path) =
                                        FileDialog::new().add_filter(title, exts).pick_file()
                                    {
                                        let res = match label {
                                            "Style Set (.rectostyles)…" => {
                                                self.session.import_styles_path(&path).map(|_| ())
                                            }
                                            "Spread Layout (.rectolayout)…" => self
                                                .session
                                                .import_spread_layout_path(&path)
                                                .map(|_| ()),
                                            _ => {
                                                self.import_publication_file(ui.ctx(), path);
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
                        if ui.button("Save Recovery Checkpoint").clicked() {
                            self.session.status_message =
                                match self.session.save_recovery_checkpoint() {
                                    Ok(()) => "Saved crash recovery checkpoint.".into(),
                                    Err(e) => e,
                                };
                            ui.close();
                        }
                        if ui.button("Crash Recovery…").clicked() {
                            self.session.modal = Some(ModalDialog::Recovery);
                            ui.close();
                        }
                    });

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

                    ui.menu_button("Export", |ui| {
                        for (label, preset) in [
                            ("Standard / Proof PDF (Trim)…", "proof"),
                            ("Screen PDF (Compressed)…", "screen"),
                            ("Print-ready PDF (CMYK, Bleed & Marks)…", "press"),
                            ("PDF/X-1a:2003…", "pdfx1a"),
                            ("PDF/X-4…", "pdfx4"),
                            ("Accessible PDF/UA-1…", "pdfua1"),
                        ] {
                            if ui.button(label).clicked() {
                                if let Some(p) =
                                    FileDialog::new().add_filter("PDF", &["pdf"]).save_file()
                                {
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
                                    if let Some(p) =
                                        FileDialog::new().add_filter("PDF", &["pdf"]).save_file()
                                    {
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
                            if let Some(p) =
                                FileDialog::new().add_filter("PDF", &["pdf"]).save_file()
                            {
                                if let Err(e) = self.session.export_cover_wrap_pdf_path(&p) {
                                    self.session.status_message = e;
                                }
                            }
                            ui.close();
                        }
                        if ui.button("Active Spread Image (300 DPI PNG)…").clicked() {
                            if let Some(p) =
                                FileDialog::new().add_filter("PNG", &["png"]).save_file()
                            {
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
                            if let Some(p) =
                                FileDialog::new().add_filter("EPUB", &["epub"]).save_file()
                            {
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
                            if let Some(p) =
                                FileDialog::new().add_filter("EPUB", &["epub"]).save_file()
                            {
                                self.start_document_write(
                                    ui.ctx(),
                                    p,
                                    Some(PublicationExport::Epub { fixed_layout: true }),
                                );
                            }
                            ui.close();
                        }
                        if ui.button("HTML5 Flipbook (.html)…").clicked() {
                            if let Some(p) =
                                FileDialog::new().add_filter("HTML", &["html"]).save_file()
                            {
                                self.start_document_write(
                                    ui.ctx(),
                                    p,
                                    Some(PublicationExport::Flipbook),
                                );
                            }
                            ui.close();
                        }
                        ui.separator();
                        if ui.button("Adobe InDesign Package (.idml)…").clicked() {
                            if let Some(p) =
                                FileDialog::new().add_filter("IDML", &["idml"]).save_file()
                            {
                                self.start_document_write(
                                    ui.ctx(),
                                    p,
                                    Some(PublicationExport::Idml),
                                );
                            }
                            ui.close();
                        }
                        if ui.button("InDesign Validation Kit (.zip)…").clicked() {
                            if let Some(p) =
                                FileDialog::new().add_filter("ZIP", &["zip"]).save_file()
                            {
                                self.start_document_write(
                                    ui.ctx(),
                                    p,
                                    Some(PublicationExport::IdmlValidationKit),
                                );
                            }
                            ui.close();
                        }
                        if ui.button("Print Package (.zip)…").clicked() {
                            if let Some(p) =
                                FileDialog::new().add_filter("ZIP", &["zip"]).save_file()
                            {
                                self.start_document_write(
                                    ui.ctx(),
                                    p,
                                    Some(PublicationExport::PrintPackage),
                                );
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
                    });

                    ui.separator();

                    // Spread switcher + Undo/Redo pills
                    let sp_count = self.session.state.spreads.len().max(1);
                    let cur_sp = self.session.state.active_spread_index;
                    if ui.add_enabled(cur_sp > 0, egui::Button::new("‹")).clicked() {
                        self.open_spread(cur_sp.saturating_sub(1));
                    }
                    ui.label(
                        egui::RichText::new(format!("Spread {}/{}", cur_sp + 1, sp_count))
                            .size(11.5)
                            .color(ui.visuals().weak_text_color()),
                    );
                    if ui
                        .add_enabled(cur_sp + 1 < sp_count, egui::Button::new("›"))
                        .clicked()
                    {
                        self.open_spread((cur_sp + 1).min(sp_count - 1));
                    }
                    if ui.button("+ Page").clicked() {
                        self.session.add_page();
                    }
                    ui.separator();
                    if ui.button("Undo").on_hover_text("Ctrl+Z").clicked() {
                        self.session.undo();
                    }
                    if ui.button("Redo").on_hover_text("Ctrl+Y").clicked() {
                        self.session.redo();
                    }

                    ui.separator();
                    if ui.button("Quick Apply").on_hover_text("Ctrl+K").clicked() {
                        self.session.modal = Some(ModalDialog::QuickApply);
                    }
                    if ui.button("Find").on_hover_text("Ctrl+F").clicked() {
                        self.session.modal = Some(ModalDialog::FindChange);
                    }
                    if ui.button("Appearance").clicked() {
                        self.session.modal = Some(ModalDialog::Appearance);
                    }
                    if ui
                        .add(crate::theme_icons::inspector_choice(
                            if self.collaboration.is_some() {
                                "● Live"
                            } else {
                                "Share"
                            },
                            self.collaboration.is_some(),
                        ))
                        .on_hover_text("Open live collaboration")
                        .clicked()
                    {
                        self.session.right_tab = RightTab::Collab;
                        self.show_inspector = true;
                    }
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
                    let settings = &self.session.state.settings;
                    let paper = match settings.preset {
                        PagePreset::A4 => "A4",
                        PagePreset::UsLetter => "US Letter",
                        PagePreset::BookTrade6x9 => "Trade 6×9",
                        PagePreset::Digest55x85 => "Digest",
                        PagePreset::ZineA5 => "A5",
                        PagePreset::Custom => "Custom",
                    };
                    egui::ComboBox::from_id_salt("paper_size")
                        .width(65.0)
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
                        format!("{:.0}%", self.session.zoom * 100.0)
                    };
                    egui::ComboBox::from_id_salt("view_zoom")
                        .width(56.0)
                        .selected_text(zoom)
                        .show_ui(ui, |ui| {
                            for (label, factor) in [
                                ("25%", 0.25),
                                ("50%", 0.5),
                                ("Fit", 1.0),
                                ("150%", 1.5),
                                ("200%", 2.0),
                                ("400%", 4.0),
                            ] {
                                if ui
                                    .selectable_label(self.session.zoom == factor, label)
                                    .clicked()
                                {
                                    self.session.zoom = factor;
                                    self.session.pan_px = [0.0; 2];
                                }
                            }
                        });
                });
            });
    }

    fn render_control_strip(&mut self, ui: &mut egui::Ui) {
        let frame = Frame::NONE
            .fill(ui.visuals().faint_bg_color)
            .inner_margin(Margin {
                left: 10,
                right: 10,
                top: 4,
                bottom: 4,
            })
            .stroke(Stroke::new(
                1.0,
                ui.visuals().widgets.noninteractive.bg_stroke.color,
            ));
        egui::Panel::top("contextual_control_bar")
            .frame(frame)
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    let Some(el) = self.session.selected_frame() else {
                        let s = &self.session.state.settings;
                        ui.strong(format!("{} × {} mm", s.width_mm, s.height_mm));
                        ui.separator();
                        ui.weak(format!("Bleed {:.1} mm", s.bleed_mm));
                        ui.separator();
                        ui.weak(format!("{} columns", s.column_count));
                        ui.separator();
                        ui.weak(format!(
                            "Margins {:.0}/{:.0}/{:.0}/{:.0} mm",
                            s.margins.top_mm,
                            s.margins.outside_mm,
                            s.margins.bottom_mm,
                            s.margins.inside_mm
                        ))
                        .on_hover_text("Top / outside / bottom / inside");
                        return;
                    };

                    let kind = match el {
                        CanvasElement::Text(_) => "TEXT",
                        CanvasElement::Image(_) => "IMAGE",
                        CanvasElement::Shape(_) => "SHAPE",
                        CanvasElement::Path(_) => "PATH",
                        CanvasElement::Table(_) => "TABLE",
                    };
                    ui.label(
                        egui::RichText::new(kind)
                            .size(11.0)
                            .strong()
                            .color(ui.visuals().selection.stroke.color),
                    );
                    ui.separator();

                    if !element_layout_editable(el, &self.session.state.layers) {
                        ui.weak("Layout locked");
                        return;
                    }
                    let (mut x, mut y) = self.displayed_frame_position(el);
                    let mut w = el.width();
                    let mut h = el.height();
                    let mut geom_changed = false;

                    for (label, help, value, dimension) in [
                        ("X ", "Horizontal position", &mut x, false),
                        ("Y ", "Vertical position", &mut y, false),
                        ("W ", "Width", &mut w, true),
                        ("H ", "Height", &mut h, true),
                    ] {
                        let mut field = egui::DragValue::new(value)
                            .speed(0.4)
                            .max_decimals(2)
                            .update_while_editing(false)
                            .clip_text(true)
                            .prefix(label)
                            .suffix(" mm");
                        if dimension {
                            field = field.range(4.0..=1000.0).clamp_existing_to_range(false);
                        }
                        geom_changed |= ui
                            .add_sized([79.0, ui.spacing().interact_size.y], field)
                            .on_hover_text(help)
                            .changed();
                    }

                    if let CanvasElement::Text(t) = el {
                        ui.separator();
                        let mut font_fam = t.font_family.clone();
                        let mut font_pt = t.font_size_pt;
                        let mut lh = t.line_height;
                        let mut align = t.alignment.clone();
                        let mut cols = t.columns;
                        let mut gutter = t.column_gutter_mm;
                        let mut typo_changed = false;

                        let (family_changed, _) = typeface_picker(
                            ui,
                            "ctrl_font_combo",
                            120.0,
                            &mut font_fam,
                            self.session
                                .state
                                .embedded_fonts
                                .as_deref()
                                .unwrap_or_default(),
                        );
                        typo_changed |= family_changed;

                        typo_changed |= ui
                            .add(
                                egui::DragValue::new(&mut font_pt)
                                    .speed(0.25)
                                    .update_while_editing(false)
                                    .range(4.0..=180.0)
                                    .clamp_existing_to_range(false)
                                    .suffix(" pt"),
                            )
                            .changed();
                        ui.label(
                            egui::RichText::new("Lead")
                                .size(11.0)
                                .color(ui.visuals().weak_text_color()),
                        );
                        typo_changed |= ui
                            .add(
                                egui::DragValue::new(&mut lh)
                                    .speed(0.02)
                                    .update_while_editing(false)
                                    .range(0.8..=3.0)
                                    .clamp_existing_to_range(false),
                            )
                            .changed();
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 2.0;
                            for (label, value, help) in [
                                ("L", "left", "Align left"),
                                ("C", "center", "Center text"),
                                ("R", "right", "Align right"),
                                ("J", "justify", "Justify text"),
                            ] {
                                if ui
                                    .selectable_label(align == value, label)
                                    .on_hover_text(help)
                                    .clicked()
                                {
                                    align = value.into();
                                    typo_changed = true;
                                }
                            }
                        });
                        ui.label(
                            egui::RichText::new("Cols")
                                .size(11.0)
                                .color(ui.visuals().weak_text_color()),
                        );
                        typo_changed |= ui
                            .add(
                                egui::DragValue::new(&mut cols)
                                    .range(1..=16)
                                    .update_while_editing(false)
                                    .clamp_existing_to_range(false),
                            )
                            .changed();

                        if cols > 1 {
                            ui.label(
                                egui::RichText::new("Gutter")
                                    .size(11.0)
                                    .color(ui.visuals().weak_text_color()),
                            );
                            typo_changed |= ui
                                .add(
                                    egui::DragValue::new(&mut gutter)
                                        .speed(0.25)
                                        .update_while_editing(false)
                                        .range(0.0..=120.0)
                                        .clamp_existing_to_range(false)
                                        .suffix(" mm"),
                                )
                                .changed();
                        }

                        if typo_changed {
                            let id = el.id().to_owned();
                            if let Some(CanvasElement::Text(tm)) =
                                self.session.active_frame_mut(&id)
                            {
                                tm.font_family = font_fam;
                                tm.font_size_pt = font_pt;
                                tm.line_height = lh;
                                tm.alignment = align;
                                tm.columns = cols;
                                tm.column_gutter_mm = gutter;
                                tm.paragraph_style_id = None;
                                self.record_control_edit(ui, "Updated typography.");
                            }
                        }
                    }
                    if geom_changed && self.session.resize_selected_live_mm(x, y, w, h) {
                        self.record_control_edit(ui, "Updated geometry.");
                    }
                });
            });
    }

    fn render_tool_palette(&mut self, ui: &mut egui::Ui) {
        let frame = Frame::NONE
            .fill(ui.visuals().panel_fill)
            .inner_margin(Margin {
                left: 5,
                right: 5,
                top: 8,
                bottom: 8,
            })
            .stroke(Stroke::new(
                1.0,
                ui.visuals().widgets.noninteractive.bg_stroke.color,
            ));
        egui::Panel::left("tool_palette")
            .frame(frame)
            .resizable(false)
            .exact_size(42.0)
            .show(ui, |ui| {
                ui.vertical_centered(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.5;
                    let accent = ui.visuals().selection.stroke.color;
                    for tool in ToolMode::ALL {
                        let active = self.session.tool == tool;
                        let (rect, resp) =
                            ui.allocate_exact_size(Vec2::new(29.0, 25.0), Sense::click());
                        let fill = if active {
                            ui.visuals().selection.bg_fill
                        } else if resp.hovered() {
                            ui.visuals().widgets.hovered.bg_fill
                        } else {
                            Color32::TRANSPARENT
                        };
                        ui.painter().rect_filled(rect, CornerRadius::same(4), fill);
                        if active {
                            ui.painter().rect_stroke(
                                rect,
                                CornerRadius::same(4),
                                Stroke::new(1.0, accent),
                                StrokeKind::Inside,
                            );
                        }
                        let fg = if active {
                            accent
                        } else if resp.hovered() {
                            ui.visuals().text_color()
                        } else {
                            Color32::from_rgb(0xB4, 0xB4, 0xBA)
                        };
                        paint_tool_icon(ui.painter(), rect.center(), tool, fg);
                        if resp.on_hover_text(tool.label()).clicked() {
                            self.session.tool = tool;
                        }
                        ui.add_space(2.0);
                    }

                    ui.add_space(8.0);
                    ui.separator();
                    ui.add_space(6.0);

                    // Stacked Fill / Stroke swatch indicator + Swap trigger
                    let (sw_rect, sw_resp) =
                        ui.allocate_exact_size(Vec2::new(34.0, 32.0), Sense::click());
                    let stroke_box = Rect::from_min_size(
                        Pos2::new(sw_rect.min.x + 12.0, sw_rect.min.y + 11.0),
                        Vec2::splat(16.0),
                    );
                    let stroke_col = parse_color32(&self.session.stroke_color_swatch, 1.0)
                        .unwrap_or(Color32::BLACK);
                    ui.painter()
                        .rect_filled(stroke_box, CornerRadius::same(2), stroke_col);
                    ui.painter().rect_stroke(
                        stroke_box,
                        CornerRadius::same(2),
                        Stroke::new(1.0, ui.visuals().window_stroke.color),
                        StrokeKind::Outside,
                    );
                    ui.painter().rect_filled(
                        stroke_box.shrink(4.5),
                        CornerRadius::ZERO,
                        ui.visuals().panel_fill,
                    );

                    let fill_box = Rect::from_min_size(
                        Pos2::new(sw_rect.min.x + 4.0, sw_rect.min.y + 2.0),
                        Vec2::splat(16.0),
                    );
                    let fill_col = parse_color32(&self.session.fill_color_swatch, 1.0)
                        .unwrap_or(Color32::WHITE);
                    ui.painter()
                        .rect_filled(fill_box, CornerRadius::same(2), fill_col);
                    ui.painter().rect_stroke(
                        fill_box,
                        CornerRadius::same(2),
                        Stroke::new(1.0, Color32::WHITE),
                        StrokeKind::Outside,
                    );
                    let sw_resp = sw_resp.on_hover_text(
                        "Click to open Color Wheel · Secondary-click to swap Fill/Stroke",
                    );
                    if sw_resp.clicked() {
                        self.session.right_tab = RightTab::Swatches;
                        self.show_inspector = true;
                    } else if sw_resp.secondary_clicked() {
                        self.session.swap_swatches();
                    }

                    ui.add_space(6.0);
                    let w_active = !self.session.show_guides;
                    let w_btn =
                        egui::Button::new(egui::RichText::new("W").strong().size(11.0).color(
                            if w_active {
                                ui.visuals().text_color()
                            } else {
                                ui.visuals().weak_text_color()
                            },
                        ))
                        .fill(if w_active {
                            ui.visuals().selection.bg_fill
                        } else {
                            ui.visuals().extreme_bg_color
                        })
                        .min_size(Vec2::new(30.0, 22.0));
                    if ui
                        .add(w_btn)
                        .on_hover_text("Toggle Preview Mode (hide guides)")
                        .clicked()
                    {
                        self.session.show_guides = !self.session.show_guides;
                    }
                });
            });
    }

    fn render_right_inspector(&mut self, ui: &mut egui::Ui) {
        let dock_width = (ui.available_width() * 0.38).clamp(230.0, 440.0);
        let frame = Frame::NONE
            .fill(ui.visuals().panel_fill)
            .inner_margin(Margin {
                left: 10,
                right: 10,
                top: 8,
                bottom: 8,
            })
            .stroke(Stroke::new(
                1.0,
                ui.visuals().widgets.noninteractive.bg_stroke.color,
            ));
        egui::Panel::right("inspector_dock")
            .frame(frame)
            .default_size(300.0_f32.min(dock_width))
            .min_size(230.0)
            .max_size(dock_width)
            .show(ui, |ui| {
                let source = ui.style();
                if self.inspector_style.as_ref().is_none_or(|(base, _)| !std::sync::Arc::ptr_eq(base, source)) {
                    let mut styled = source.as_ref().clone();
                    crate::theme_icons::style_inspector_controls(&mut styled);
                    self.inspector_style = Some((source.clone(), styled.into()));
                }
                if let Some((_, styled)) = &self.inspector_style {
                    ui.set_style(styled.clone());
                }
                let primary = if ui.available_width() >= 260.0 {
                    &[RightTab::Properties, RightTab::Styles, RightTab::Pages, RightTab::Layers][..]
                } else {
                    &[RightTab::Properties, RightTab::Styles, RightTab::Pages][..]
                };
                ui.horizontal_wrapped(|ui| {
                    for &tab in primary {
                        let sel = self.session.right_tab == tab;
                        let btn = crate::theme_icons::inspector_choice(tab.label(), sel);
                        let response = ui.add(btn);
                        if response.clicked() {
                            self.session.right_tab = tab;
                        }
                    }
                    let active = self.session.right_tab;
                    let label = egui::RichText::new("Panels").color(if primary.contains(&active) {
                        ui.visuals().text_color()
                    } else {
                        ui.visuals().selection.stroke.color
                    });
                    ui.menu_button(label, |ui| {
                        for (group, tabs) in [
                            ("Document", &[
                                (RightTab::Layers, "Layers"),
                                (RightTab::Links, "Artwork and font links"),
                                (RightTab::Setup, "Document setup"),
                                (RightTab::Swatches, "Swatches"),
                            ][..]),
                            ("Publishing", &[
                                (RightTab::Book, "Book"),
                                (RightTab::DataMerge, "Data merge"),
                                (RightTab::Translation, "Translation"),
                                (RightTab::References, "References"),
                            ][..]),
                            ("Production", &[
                                (RightTab::Preflight, "Preflight"),
                                (RightTab::Proof, "Proof"),
                                (RightTab::Accessibility, "PDF accessibility"),
                            ][..]),
                            ("Workflow", &[
                                (RightTab::Scripts, "Scripts"),
                                (RightTab::Collab, "Collaboration"),
                            ][..]),
                        ] {
                            ui.weak(group);
                            for &(tab, name) in tabs.iter().filter(|(tab, _)| !primary.contains(tab)) {
                                if ui.selectable_label(active == tab, name).clicked() {
                                    self.session.right_tab = tab;
                                    ui.close();
                                }
                            }
                            ui.add_space(3.0);
                        }
                    }).response.on_hover_text(if primary.contains(&active) { "More panels" } else { active.label() });
                });
                ui.add_space(6.0);
                ui.separator();
                ui.add_space(4.0);
                match self.session.right_tab {
                    RightTab::Properties => { self.render_properties_inspector(ui); return; }
                    RightTab::Preflight => { self.ui_preflight_tab(ui); return; }
                    RightTab::Pages => { self.ui_pages_tab(ui); return; }
                    RightTab::Links => { self.ui_links_tab(ui); return; }
                    _ => {}
                }
                egui::ScrollArea::vertical().id_salt(self.session.right_tab.label()).show(ui, |ui| match self.session.right_tab {
                    RightTab::Layers => self.ui_layers_tab(ui),
                    RightTab::Setup => self.ui_setup_tab(ui),
                    RightTab::Styles => self.ui_styles_tab(ui),
                    RightTab::Swatches => self.ui_swatches_tab(ui),
                    RightTab::Properties | RightTab::Pages | RightTab::Preflight | RightTab::Links => unreachable!("tab owns its scroll area"),
                    RightTab::Book => self.ui_book_tab(ui),
                    RightTab::DataMerge => self.ui_data_merge_tab(ui),
                    RightTab::Translation => self.ui_translation_tab(ui),
                    RightTab::References => {
                        let headings = self.session.headings_summary();
                        if headings.is_empty() {
                            ui.label(
                                egui::RichText::new("No headings indexed yet.").color(ui.visuals().weak_text_color()),
                            );
                        } else {
                            for (title, lvl, pg) in headings {
                                ui.label(format!("H{lvl}  p.{pg}  —  {title}"));
                            }
                        }
                    }
                    RightTab::Scripts => {
                        ui.label(egui::RichText::new("Pure-Rust Script Console").strong());
                        ui.add(
                            egui::TextEdit::multiline(&mut self.session.script_source)
                                .desired_rows(8)
                                .desired_width(f32::INFINITY)
                                .code_editor(),
                        );
                        if ui.button("Run Script").clicked() {
                            if let Err(e) = self.session.apply_script() {
                                self.session.status_message = e;
                            }
                        }
                        for line in &self.session.script_logs {
                            ui.monospace(line);
                        }
                    }
                    RightTab::Collab => {
                        self.ui_collaboration(ui);
                    }
                    RightTab::Accessibility => {
                        ui.label(egui::RichText::new("PDF/UA-1 Metadata").strong());
                        let mut title = self.session.state.settings.title.clone();
                        if ui.text_edit_singleline(&mut title).changed() {
                            self.session.state.settings.title = title;
                            self.session.commit_title_edit();
                        }
                        if ui.button("Export PDF/UA-1 Now…").clicked() {
                            if let Some(p) =
                                FileDialog::new().add_filter("PDF", &["pdf"]).save_file()
                            {
                                self.start_pdf_export(ui.ctx(), p, "pdfua1");
                            }
                        }
                    }
                    RightTab::Proof => {
                        ui.checkbox(
                            &mut self.session.pdf_proof_mode,
                            "True PDF Proof Overlay (hayro)",
                        );
                        ui.label(
                            egui::RichText::new(
                                "PDF Proof rasterizes the exported PDF. Switch it off for normal editing.",
                            )
                            .size(11.5)
                            .color(ui.visuals().weak_text_color()),
                        );
                    }
                });
            });
    }

    fn ui_preflight_tab(&mut self, ui: &mut egui::Ui) {
        ui.heading("Preflight");
        if self
            .preflight_frame_filter
            .as_ref()
            .is_some_and(|(document, spread, _)| {
                *document != self.session.document_generation
                    || *spread != self.session.state.active_spread_index
            })
        {
            self.preflight_frame_filter = None;
        }
        if self.preflight_frame_filter.is_some() {
            ui.horizontal_wrapped(|ui| {
                ui.weak("Selected frame");
                if ui.button("Show all findings").clicked() {
                    self.preflight_frame_filter = None;
                }
            });
        }
        let filtered;
        let issues = self.session.preflight_issues();
        let focused_issues = if let Some((_, _, id)) = &self.preflight_frame_filter {
            filtered = self
                .session
                .selected_spread_preflight()
                .iter()
                .filter(|issue| issue.element_id.as_deref() == Some(id))
                .collect::<Vec<_>>();
            Some(filtered.as_slice())
        } else {
            None
        };
        let rows = focused_issues.map_or(issues.len(), |items| items.len());
        if rows == 0 {
            ui.label("No issues found.");
            return;
        }
        ui.weak(format!("{rows} findings"));
        ui.add_space(6.0);
        let mut open = None;
        let row_height = 43.0;
        egui::ScrollArea::vertical()
            .id_salt(("preflight_findings", &self.preflight_frame_filter))
            .max_height(ui.available_height().min(ui.clip_rect().height()))
            .show_rows(ui, row_height, rows, |ui, rows| {
                for row in rows {
                    let issue = focused_issues.map_or_else(|| &issues[row], |items| items[row]);
                    let severity = if issue.severity == "error" {
                        "Error"
                    } else {
                        "Warning"
                    };
                    let label = format!(
                        "{severity} · {}",
                        issue.code.replace('_', " ").to_ascii_lowercase()
                    );
                    let location = issue.page_number.map_or_else(
                        || format!("Spread {}", issue.spread_index + 1),
                        |page| format!("Page {page}"),
                    );
                    let button = egui::Button::new(egui::RichText::new(label).strong()).truncate();
                    ui.vertical(|ui| {
                        ui.set_min_height(row_height);
                        ui.horizontal(|ui| {
                            ui.weak(location);
                            let go = ui.add(button).on_hover_text(&issue.message).clicked();
                            if go {
                                open = Some((issue.spread_index, issue.element_id.clone()));
                            }
                        });
                        ui.add(
                            egui::Label::new(egui::RichText::new(&issue.message).size(11.0))
                                .truncate(),
                        )
                        .on_hover_text(&issue.message);
                    })
                    .response
                    .on_hover_text(&issue.message);
                }
            });
        if let Some((spread, element)) = open {
            self.reveal_on_canvas(spread, element);
        }
    }

    fn render_properties_inspector(
        &mut self,
        ui: &mut egui::Ui,
    ) -> egui::scroll_area::ScrollAreaOutput<()> {
        let target = egui::Id::unique((
            "properties_target",
            self.session.document_generation,
            self.session.state.active_spread_index,
            self.session.first_selected_id(),
        ));
        let mut scroll = egui::ScrollArea::vertical().id_salt(RightTab::Properties.label());
        if self.properties_target.replace(target) != Some(target) {
            scroll = scroll.vertical_scroll_offset(0.0);
        }
        scroll.show(ui, |ui| {
            // An unfinished numeric edit belongs to the frame it started on.
            ui.push_id(target, |ui| self.ui_properties_tab(ui));
        })
    }

    fn ui_properties_tab(&mut self, ui: &mut egui::Ui) {
        let Some(el) = self.session.selected_frame() else {
            let settings = &self.session.state.settings;
            ui.add_space(6.0);
            ui.heading("Document summary");
            ui.add_space(4.0);
            let facts = [
                (
                    "Page size",
                    format!("{:.1} × {:.1} mm", settings.width_mm, settings.height_mm),
                ),
                (
                    "Facing pages",
                    if settings.facing_pages {
                        "Enabled"
                    } else {
                        "Disabled"
                    }
                    .into(),
                ),
                ("Bleed", format!("{:.1} mm", settings.bleed_mm)),
                (
                    "Column grid",
                    format!(
                        "{} cols · {:.1} mm gutter",
                        settings.column_count, settings.column_gutter_mm
                    ),
                ),
            ];
            egui::Frame::new()
                .fill(ui.visuals().faint_bg_color)
                .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
                .corner_radius(6)
                .inner_margin(10)
                .show(ui, |ui| {
                    for (label, value) in facts {
                        ui.horizontal(|ui| {
                            ui.add_sized(
                                [76.0, 20.0],
                                egui::Label::new(egui::RichText::new(label).weak()).truncate(),
                            );
                            ui.add_sized(
                                [ui.available_width(), 20.0],
                                egui::Label::new(egui::RichText::new(&value).strong()).truncate(),
                            )
                            .on_hover_text(value);
                        });
                    }
                });
            ui.add_space(9.0);
            ui.weak("Select a frame or shape to edit its properties.");
            return;
        };
        let sel_id = el.id().to_owned();

        let mut opacity = match el {
            CanvasElement::Text(frame) => frame.opacity,
            CanvasElement::Image(frame) => frame.opacity,
            CanvasElement::Shape(frame) => frame.opacity,
            CanvasElement::Path(frame) => frame.opacity,
            CanvasElement::Table(frame) => frame.opacity,
        } * 100.0;
        let (mut x, mut y) = self.displayed_frame_position(el);
        let (mut w, mut h) = (el.width(), el.height());
        let kind = match el {
            CanvasElement::Text(_) => "Text frame",
            CanvasElement::Image(_) => "Image frame",
            CanvasElement::Shape(_) => "Shape",
            CanvasElement::Path(_) => "Vector path",
            CanvasElement::Table(_) => "Table",
        };
        let is_text = matches!(el, CanvasElement::Text(_));
        let mut blend = match el {
            CanvasElement::Text(frame) => &frame.blend_mode,
            CanvasElement::Image(frame) => &frame.blend_mode,
            CanvasElement::Shape(frame) => &frame.blend_mode,
            CanvasElement::Path(frame) => &frame.blend_mode,
            CanvasElement::Table(frame) => &frame.blend_mode,
        }
        .as_deref()
        .unwrap_or("normal")
        .to_owned();
        let is_image = matches!(el, CanvasElement::Image(_));
        let wrap = crate::canvas::text_wrap(el).cloned();
        let reading_order = match el {
            CanvasElement::Text(frame) => frame.reading_order,
            CanvasElement::Image(frame) => frame.reading_order,
            CanvasElement::Shape(frame) => frame.reading_order,
            CanvasElement::Path(frame) => frame.reading_order,
            CanvasElement::Table(frame) => frame.reading_order,
        };
        let lock = FrameLock::of(el);
        let frame_name = match el {
            CanvasElement::Text(frame) => &frame.name,
            CanvasElement::Image(frame) => &frame.name,
            CanvasElement::Shape(frame) => &frame.name,
            CanvasElement::Path(frame) => &frame.name,
            CanvasElement::Table(frame) => &frame.name,
        };
        ui.add_space(4.0);
        let edit_story = ui
            .horizontal_wrapped(|ui| {
                ui.heading(kind).on_hover_text(&sel_id);
                is_text && ui.button("Edit Story…").clicked()
            })
            .inner;
        if let Some(name) = frame_name.as_deref().filter(|name| !name.trim().is_empty()) {
            ui.add(egui::Label::new(egui::RichText::new(name).weak()).truncate())
                .on_hover_text(name);
        }
        if edit_story {
            self.open_story_editor(sel_id.clone());
        }
        ui.add_space(4.0);
        let protection = Frame::new()
            .fill(ui.visuals().faint_bg_color)
            .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
            .corner_radius(6)
            .inner_margin(8)
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    let editorial = ui
                        .add(crate::theme_icons::inspector_choice(
                            "Editorial lock",
                            lock == FrameLock::Editorial,
                        ))
                        .on_hover_text("Protect frame layout while allowing text edits.")
                        .clicked();
                    let full = ui
                        .button("Full lock")
                        .on_hover_text("Protect the entire frame. Unlock it in Layers.")
                        .clicked();
                    if editorial {
                        Some(if lock == FrameLock::Editorial {
                            FrameLock::Unlocked
                        } else {
                            FrameLock::Editorial
                        })
                    } else {
                        full.then_some(FrameLock::Full)
                    }
                })
                .inner
            })
            .inner;
        if let Some(protection) = protection {
            self.finish_canvas_text_edit();
            self.session.set_frame_lock(&sel_id, protection);
            ui.ctx().request_repaint();
            return;
        }
        if lock == FrameLock::Editorial {
            ui.weak("Layout protected. Text remains editable.");
            ui.disable();
        }
        ui.add_space(5.0);
        ui.separator();
        ui.strong("Geometry & Transform · mm");
        let mut geometry_changed = false;
        let mut fields = [
            ("X", &mut x, false),
            ("Y", &mut y, false),
            ("Width", &mut w, true),
            ("Height", &mut h, true),
        ];
        egui::Frame::new()
            .fill(ui.visuals().faint_bg_color)
            .corner_radius(5)
            .inner_margin(8)
            .show(ui, |ui| {
                for row in fields.chunks_mut(2) {
                    ui.columns(2, |columns| {
                        for (column, (label, value, dimension)) in columns.iter_mut().zip(row) {
                            let label = column.weak(*label);
                            let mut control = egui::DragValue::new(&mut **value)
                                .speed(0.25)
                                .update_while_editing(false)
                                .clip_text(true)
                                .max_decimals(2);
                            if *dimension {
                                control =
                                    control.range(4.0..=1000.0).clamp_existing_to_range(false);
                            }
                            geometry_changed |= column
                                .add_sized([column.available_width(), 22.0], control)
                                .labelled_by(label.id)
                                .changed();
                        }
                    });
                }
            });
        if geometry_changed && self.session.resize_selected_live_mm(x, y, w, h) {
            self.record_control_edit(ui, "Updated geometry.");
        }
        ui.horizontal_wrapped(|ui| {
            if ui.button("Bring to front").clicked() {
                self.session.arrange_frame(&sel_id, true);
            }
            if ui.button("Send to back").clicked() {
                self.session.arrange_frame(&sel_id, false);
            }
        });
        Self::property_row(ui, "EPUB order", |ui, label| {
            let mut order = reading_order.unwrap_or(0);
            if ui
                .add(
                    egui::DragValue::new(&mut order)
                        .range(0..=u32::MAX)
                        .update_while_editing(false)
                        .custom_formatter(|value, _| {
                            if value == 0.0 { "Auto".into() } else { format!("{value:.0}") }
                        })
                        .custom_parser(|value| {
                            if value.eq_ignore_ascii_case("Auto") { Some(0.0) } else { value.parse().ok() }
                        }),
                )
                .labelled_by(label)
                .on_hover_text("Set the frame's reading position on this page. Zero uses its position on the page.")
                .changed()
            {
                self.session.set_frame_reading_order(&sel_id, (order != 0).then_some(order));
            }
        });
        Self::property_group(ui, "Appearance", true, |ui| {
            let blend_changed = Self::property_row(ui, "Object blend", |ui, label| {
                let modes = [
                    ("normal", "Normal"),
                    ("multiply", "Multiply"),
                    ("screen", "Screen"),
                    ("overlay", "Overlay"),
                ];
                let caption = modes
                    .iter()
                    .find(|(key, _)| *key == blend)
                    .map_or("Unsupported blend", |(_, name)| *name);
                let response = egui::ComboBox::from_id_salt("object_blend")
                    .selected_text(caption)
                    .width(ui.available_width())
                    .truncate()
                    .show_ui(ui, |ui| {
                        let mut changed = false;
                        for (key, name) in modes {
                            changed |= ui
                                .selectable_value(&mut blend, key.to_owned(), name)
                                .changed();
                        }
                        changed
                    });
                response
                    .response
                    .labelled_by(label)
                    .on_hover_text("Blend mode is visible in PDF Proof and PDF export.");
                response.inner.unwrap_or(false)
            });
            if blend_changed {
                self.session
                    .set_frame_blend(&sel_id, (blend != "normal").then_some(blend.clone()));
            }
            if blend != "normal" && ui.button("Preview blend in PDF Proof").clicked() {
                self.session.pdf_proof_mode = true;
            }
            let opacity_changed = ui
                .scope(|ui| {
                    ui.spacing_mut().slider_width =
                        (ui.available_width() - 58.0).clamp(42.0, 170.0);
                    let label = ui.label("Opacity");
                    ui.add(
                        egui::Slider::new(&mut opacity, 0.0..=100.0)
                            .clamping(egui::SliderClamping::Edits)
                            .update_while_editing(false)
                            .suffix("%")
                            .fixed_decimals(0),
                    )
                    .labelled_by(label.id)
                    .changed()
                })
                .inner;
            if opacity_changed {
                if let Some(el) = self.session.active_frame_mut(&sel_id) {
                    let value = opacity / 100.0;
                    match el {
                        CanvasElement::Text(frame) => frame.opacity = value,
                        CanvasElement::Image(frame) => frame.opacity = value,
                        CanvasElement::Shape(frame) => frame.opacity = value,
                        CanvasElement::Path(frame) => frame.opacity = value,
                        CanvasElement::Table(frame) => frame.opacity = value,
                    }
                    self.record_control_edit(ui, "Updated opacity.");
                }
            }
        });
        if is_image {
            self.ui_image_properties(ui, &sel_id);
        } else {
            if is_text {
                self.ui_text_frame_properties(ui, &sel_id);
                Self::property_group(ui, "Frame colors", false, |ui| {
                    self.ui_text_frame_colors(ui, &sel_id);
                });
            }
            ui.push_id(&sel_id, |ui| {
                Self::property_group(ui, "Color", false, |ui| self.render_color_wheel_widget(ui));
            });
        }
        Self::property_group(
            ui,
            "Text wrap",
            wrap.as_ref().is_some_and(|wrap| wrap.mode != "none"),
            |ui| self.ui_text_wrap(ui, &sel_id, wrap.as_ref()),
        );
        let issue_count = self.property_finding_count(&sel_id);
        if issue_count > 0 {
            Self::properties_section(ui, "Preflight");
            let findings = if issue_count == 1 {
                "finding"
            } else {
                "findings"
            };
            if ui
                .button(format!("View {issue_count} {findings}"))
                .clicked()
            {
                self.preflight_frame_filter = Some((
                    self.session.document_generation,
                    self.session.state.active_spread_index,
                    sel_id.clone(),
                ));
                self.session.right_tab = RightTab::Preflight;
            }
        }

        ui.add_space(10.0);
        ui.separator();
        let del_btn = egui::Button::new(
            egui::RichText::new("Delete Selected")
                .size(11.5)
                .color(ui.visuals().error_fg_color),
        );
        if ui.add(del_btn).clicked() {
            self.session.delete_selected();
        }
    }

    fn property_finding_count(&mut self, id: &str) -> usize {
        let revision = self.session.canvas_revision;
        let spread = self.session.state.active_spread_index;
        if let Some((cached_revision, cached_spread, cached_id, count)) = &self.properties_findings
        {
            if *cached_revision == revision && *cached_spread == spread && cached_id == id {
                return *count;
            }
        }
        let count = self
            .session
            .selected_spread_preflight()
            .iter()
            .filter(|issue| issue.element_id.as_deref() == Some(id))
            .count();
        self.properties_findings = Some((revision, spread, id.to_owned(), count));
        count
    }

    fn ui_text_frame_colors(&mut self, ui: &mut egui::Ui, id: &str) {
        let Some(CanvasElement::Text(frame)) = self.session.active_frame(id) else {
            return;
        };
        let mut updates = [None, None];
        let mut invalid = false;
        for (index, (caption, saved)) in [
            ("Text color", frame.color.as_str()),
            ("Background", frame.background_color.as_str()),
        ]
        .into_iter()
        .enumerate()
        {
            Self::property_row(ui, caption, |ui, label| {
                let field_id = ui.make_persistent_id(("frame_color", index));
                let saved = if saved.is_empty() {
                    "transparent"
                } else {
                    saved
                };
                let mut draft = ui.data_mut(|data| {
                    data.get_temp::<(String, String)>(field_id)
                        .filter(|(source, _)| source == saved)
                        .map_or_else(|| saved.to_owned(), |(_, draft)| draft)
                });
                let (swatch, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                let edge = ui.visuals().widgets.noninteractive.bg_stroke;
                ui.painter().rect_filled(
                    swatch,
                    3,
                    parse_color32(saved, 1.0).unwrap_or(ui.visuals().extreme_bg_color),
                );
                ui.painter()
                    .rect_stroke(swatch, 3, edge, StrokeKind::Inside);
                let response = ui
                    .add(
                        egui::TextEdit::singleline(&mut draft)
                            .id(field_id)
                            .desired_width(ui.available_width())
                            .char_limit(96),
                    )
                    .labelled_by(label)
                    .on_hover_text(
                        "Enter #RRGGBB or cmyk(0, 0, 0, 100). Background also accepts transparent.",
                    );
                if response.lost_focus() && draft != saved {
                    let value = draft.trim();
                    let rgb = value.strip_prefix('#').is_some_and(|hex| {
                        matches!(hex.len(), 3 | 6)
                            && hex.bytes().all(|byte| byte.is_ascii_hexdigit())
                    });
                    if rgb
                        || recto_layout::color::explicit_cmyk(value).is_some()
                        || (index == 1 && value.eq_ignore_ascii_case("transparent"))
                    {
                        updates[index] = Some(value.to_owned());
                    } else {
                        invalid = true;
                    }
                    ui.data_mut(|data| data.remove_temp::<(String, String)>(field_id));
                } else if response.changed() {
                    ui.data_mut(|data| data.insert_temp(field_id, (saved.to_owned(), draft)));
                }
            });
        }
        let mut spot = frame.spot_color.clone();
        if invalid {
            self.session.status_message = "Enter a hex or process CMYK color.".into();
        }
        let spot_changed = Self::property_row(ui, "Spot ink", |ui, label| {
            let mut changed = false;
            let caption = spot.as_deref().unwrap_or("Process color");
            egui::ComboBox::from_id_salt("frame_spot_ink")
                .selected_text(caption)
                .width(ui.available_width())
                .truncate()
                .show_ui(ui, |ui| {
                    changed |= ui
                        .selectable_value(&mut spot, None, "Process color")
                        .changed();
                    for ink in recto_layout::color::FREETONE_PALETTE {
                        changed |= ui
                            .selectable_value(&mut spot, Some(ink.name.into()), ink.name)
                            .changed();
                    }
                })
                .response
                .labelled_by(label)
                .on_hover_text("Apply a named spot separation to the frame’s body text.");
            changed
        });
        let [text_color, background] = updates;
        if text_color.is_none() && background.is_none() && !spot_changed {
            return;
        }
        if let Some(CanvasElement::Text(frame)) =
            self.session.active_spread_mut().and_then(|spread| {
                spread
                    .elements
                    .iter_mut()
                    .find(|element| element.id() == id)
            })
        {
            let changes_text = text_color.is_some();
            if spot_changed {
                frame.spot_color = spot;
            }
            if let Some(color) = text_color {
                frame.color = color;
            }
            if let Some(color) = background {
                frame.background_color = color;
            }
            if changes_text {
                self.session
                    .commit_frame_typography("Updated frame colors.");
                self.gpu_cache.finish_frame_text_change(&self.session, id);
            } else {
                self.session
                    .commit_frame_appearance(id, "Updated frame colors.");
                self.gpu_cache.finish_frame_geometry_edit(&self.session);
            }
        }
    }

    fn ui_text_wrap(&mut self, ui: &mut egui::Ui, id: &str, wrap: Option<&TextWrapSettings>) {
        let mut mode = wrap.map_or("none", |wrap| wrap.mode.as_str());
        let mut gap = wrap.map_or(3.0, |wrap| wrap.standoff_mm);
        let mut changed = Self::property_row(ui, "Wrap around", |ui, label| {
            let choices = [
                ("none", "None"),
                ("boundingBox", "Bounding box"),
                ("contour", "Contour"),
            ];
            let current = choices
                .iter()
                .find(|(value, _)| *value == mode)
                .map_or(mode, |(_, label)| label);
            egui::ComboBox::from_id_salt("text_wrap_mode")
                .selected_text(current)
                .show_ui(ui, |ui| {
                    for (value, label) in choices {
                        ui.selectable_value(&mut mode, value, label);
                    }
                })
                .response
                .labelled_by(label);
            mode != wrap.map_or("none", |wrap| wrap.mode.as_str())
        });
        if mode != "none" {
            changed |= Self::property_row(ui, "Gap", |ui, label| {
                ui.add(
                    egui::DragValue::new(&mut gap)
                        .range(0.0..=120.0)
                        .speed(0.1)
                        .suffix(" mm")
                        .update_while_editing(false)
                        .clamp_existing_to_range(false),
                )
                .labelled_by(label)
                .changed()
            });
        }
        if changed {
            if let Some(element) = self.session.active_spread_mut().and_then(|spread| {
                spread
                    .elements
                    .iter_mut()
                    .find(|element| element.id() == id)
            }) {
                let setting = match element {
                    CanvasElement::Text(frame) => &mut frame.text_wrap,
                    CanvasElement::Image(frame) => &mut frame.text_wrap,
                    CanvasElement::Shape(frame) => &mut frame.text_wrap,
                    CanvasElement::Table(frame) => &mut frame.text_wrap,
                    CanvasElement::Path(frame) => &mut frame.text_wrap,
                };
                *setting = (mode != "none").then(|| TextWrapSettings {
                    mode: mode.to_owned(),
                    standoff_mm: gap,
                });
                self.record_control_edit(ui, "Updated text wrap.");
            }
        }
    }

    fn properties_section(ui: &mut egui::Ui, title: &str) {
        ui.add_space(8.0);
        ui.separator();
        ui.add_space(3.0);
        ui.strong(title);
    }

    fn property_group(
        ui: &mut egui::Ui,
        title: &str,
        default_open: bool,
        body: impl FnOnce(&mut egui::Ui),
    ) {
        ui.add_space(6.0);
        egui::CollapsingHeader::new(egui::RichText::new(title).strong())
            .show_background(true)
            .default_open(default_open)
            .show_unindented(ui, body);
    }

    fn property_row<T>(
        ui: &mut egui::Ui,
        label: &str,
        control: impl FnOnce(&mut egui::Ui, egui::Id) -> T,
    ) -> T {
        ui.horizontal(|ui| {
            let label = ui.add_sized(
                [84.0, 22.0],
                egui::Label::new(egui::RichText::new(label).weak()).truncate(),
            );
            control(ui, label.id)
        })
        .inner
    }

    fn ui_image_properties(&mut self, ui: &mut egui::Ui, id: &str) {
        Self::properties_section(ui, "Image");
        let Some(CanvasElement::Image(image)) = self.session.active_frame(id) else {
            return;
        };
        let source = if is_embedded_artwork(&image.src) {
            "Embedded artwork"
        } else if image.src.is_empty() {
            "Empty image frame"
        } else {
            image.src.rsplit(['/', '\\']).next().unwrap_or(&image.src)
        };
        ui.add(egui::Label::new(source).truncate())
            .on_hover_text(source);
        if let (Some(width), Some(height)) = (image.original_width, image.original_height) {
            let x_ppi = width * 25.4 / image.width.max(0.1);
            let y_ppi = height * 25.4 / image.height.max(0.1);
            let ppi = if image.fit_mode == "fit" {
                x_ppi.max(y_ppi)
            } else {
                x_ppi.min(y_ppi)
            };
            ui.label(format!(
                "{width:.0} × {height:.0} px · {ppi:.0} effective PPI"
            ));
        }
        let mut fit_mode = image.fit_mode.clone();
        let mut changed = false;
        ui.horizontal(|ui| {
            ui.label("Fit");
            egui::ComboBox::from_id_salt(("image_fit", id))
                .selected_text(match fit_mode.as_str() {
                    "fill" => "Fill frame",
                    "fit" => "Fit inside",
                    _ => "Stretch",
                })
                .show_ui(ui, |ui| {
                    changed |= ui
                        .selectable_value(&mut fit_mode, "fill".into(), "Fill frame")
                        .changed();
                    changed |= ui
                        .selectable_value(&mut fit_mode, "fit".into(), "Fit inside")
                        .changed();
                    changed |= ui
                        .selectable_value(&mut fit_mode, "stretch".into(), "Stretch")
                        .changed();
                });
        });
        let alt_label = ui.label("Alternative text");
        let mut alt = image.alt_text.clone().unwrap_or_default();
        let saved_alt = ui
            .add(egui::TextEdit::singleline(&mut alt).desired_width(f32::INFINITY))
            .labelled_by(alt_label.id)
            .changed();
        if changed || saved_alt {
            if let Some(CanvasElement::Image(image)) =
                self.session.active_spread_mut().and_then(|spread| {
                    spread
                        .elements
                        .iter_mut()
                        .find(|element| element.id() == id)
                })
            {
                image.fit_mode = fit_mode;
                if saved_alt {
                    image.alt_text = (!alt.is_empty()).then_some(alt);
                }
            }
        }
        if changed {
            self.record_control_edit(ui, "Updated image fit.");
        } else if saved_alt {
            self.session
                .commit_frame_metadata("Updated image alternative text.");
        }
        if ui.button("Place or relink image…").clicked() {
            self.choose_replacement_image(id);
        }
    }

    fn choose_replacement_image(&mut self, id: &str) {
        if !self.session.active_frame_layout_editable(id) {
            self.session.status_message =
                "Unlock the image frame before replacing its artwork.".into();
            return;
        }
        if let Some(path) = FileDialog::new()
            .set_title("Replace image in frame")
            .add_filter(
                "Image",
                &[
                    "png", "jpg", "jpeg", "webp", "tif", "tiff", "gif", "bmp", "svg", "psd",
                ],
            )
            .pick_file()
        {
            if let Err(error) = self.session.relink_active_image(id, &path) {
                self.session.status_message = error;
            }
        }
    }

    fn ui_text_frame_properties(&mut self, ui: &mut egui::Ui, id: &str) {
        let Some(CanvasElement::Text(frame)) = self.session.active_frame(id) else {
            return;
        };
        let mut family = frame.font_family.clone();
        let mut size = frame.font_size_pt;
        let mut leading = frame.line_height;
        let mut alignment = frame.alignment.clone();
        let mut vertical_alignment = frame.vertical_align.as_deref();
        let mut tracking = frame.letter_spacing_pt;
        let mut snap_to_baseline = frame.snap_to_baseline.unwrap_or(false);
        let mut optical_margins = frame.optical_margin_alignment.unwrap_or(false);
        let mut drop_cap = frame.drop_cap_lines;
        let mut paragraph_style = frame.paragraph_style_id.clone();
        let threaded = frame.prev_frame_id.is_some() || frame.next_frame_id.is_some();
        Self::properties_section(ui, "Typography");
        let style_changed = Self::property_row(ui, "Paragraph style", |ui, label| {
            ui.add_enabled_ui(!threaded, |ui| {
                let current = self
                    .session
                    .state
                    .paragraph_styles
                    .iter()
                    .find(|style| Some(&style.id) == paragraph_style.as_ref())
                    .map_or("Custom / None", |style| style.name.as_str());
                let mut changed = false;
                egui::ComboBox::from_id_salt(("frame_paragraph_style", id))
                    .width(ui.available_width().max(56.0))
                    .truncate()
                    .selected_text(current)
                    .show_ui(ui, |ui| {
                        changed |= ui
                            .selectable_value(&mut paragraph_style, None, "Custom / None")
                            .changed();
                        for style in &self.session.state.paragraph_styles {
                            changed |= ui
                                .selectable_value(
                                    &mut paragraph_style,
                                    Some(style.id.clone()),
                                    &style.name,
                                )
                                .changed();
                        }
                    })
                    .response
                    .labelled_by(label);
                changed
            })
            .inner
        });
        let mut typography_changed = Self::property_row(ui, "Typeface", |ui, label| {
            let width = ui.available_width().clamp(56.0, 170.0);
            let (changed, response) = typeface_picker(
                ui,
                "frame_typeface",
                width,
                &mut family,
                self.session
                    .state
                    .embedded_fonts
                    .as_deref()
                    .unwrap_or_default(),
            );
            response.labelled_by(label);
            changed
        });
        let import_font = ui
            .add_enabled(
                self.font_import.is_none(),
                egui::Button::new(if self.font_import.is_some() {
                    "Importing font…"
                } else {
                    "Import font…"
                }),
            )
            .on_hover_text("Embed a TTF, OTF, or WOFF font in this publication.")
            .clicked();
        for (label, control) in [
            (
                "Size",
                egui::DragValue::new(&mut size)
                    .range(4.0..=180.0)
                    .speed(0.25)
                    .suffix(" pt"),
            ),
            (
                "Line spacing",
                egui::DragValue::new(&mut leading)
                    .range(0.8..=3.0)
                    .speed(0.02)
                    .suffix(" ×"),
            ),
        ] {
            typography_changed |= Self::property_row(ui, label, |ui, label| {
                ui.add_sized(
                    [72.0, 22.0],
                    control
                        .update_while_editing(false)
                        .clamp_existing_to_range(false),
                )
                .labelled_by(label)
                .changed()
            });
        }
        Self::properties_section(ui, "Text layout");
        let mut columns = frame.columns;
        let mut span_columns = frame.span_columns.unwrap_or(false);
        let mut split_columns = frame.split_columns;
        let mut rule = frame.column_rule.clone().unwrap_or(ColumnRuleSettings {
            enabled: false,
            width_pt: None,
            color: None,
            inset_mm: None,
        });
        let mut gutter = frame.column_gutter_mm;
        let mut inset = frame.padding_mm;
        let mut changed = false;
        let controls = [
            (
                "Columns",
                egui::DragValue::new(&mut columns)
                    .range(1..=16)
                    .clamp_existing_to_range(false),
            ),
            (
                "Gutter",
                egui::DragValue::new(&mut gutter)
                    .range(0.0..=120.0)
                    .clamp_existing_to_range(false)
                    .speed(0.2)
                    .suffix(" mm"),
            ),
            (
                "Inset",
                egui::DragValue::new(&mut inset)
                    .range(0.0..=120.0)
                    .clamp_existing_to_range(false)
                    .speed(0.2)
                    .suffix(" mm"),
            ),
        ];
        for (label, control) in controls {
            changed |= Self::property_row(ui, label, |ui, label| {
                ui.add_sized([72.0, 22.0], control.update_while_editing(false))
                    .labelled_by(label)
                    .changed()
            });
        }
        let mut rule_changed = false;
        Self::property_group(
            ui,
            "Column options",
            span_columns || split_columns.is_some() || rule.enabled,
            |ui| {
                changed |= ui.checkbox(&mut span_columns, "Span columns").changed();
                ui.add_enabled_ui(!span_columns, |ui| {
                    let mut split = split_columns.is_some();
                    if ui.checkbox(&mut split, "Use subcolumns").changed() {
                        split_columns = split.then_some(columns.max(2));
                        changed = true;
                    }
                    if let Some(count) = &mut split_columns {
                        changed |= Self::property_row(ui, "Subcolumns", |ui, label| {
                            ui.add(
                                egui::DragValue::new(count)
                                    .range(2..=16)
                                    .clamp_existing_to_range(false)
                                    .update_while_editing(false),
                            )
                            .labelled_by(label)
                            .changed()
                        });
                    }
                });
                rule_changed = ui
                    .add_enabled_ui(
                        !span_columns && split_columns.unwrap_or(columns) > 1,
                        |ui| {
                            let mut changed =
                                ui.checkbox(&mut rule.enabled, "Column dividers").changed();
                            if rule.enabled {
                                let mut width = rule.width_pt.unwrap_or(0.5);
                                let mut inset = rule.inset_mm.unwrap_or(0.0);
                                for (caption, value, range, unit) in [
                                    ("Rule width", &mut width, 0.05..=12.0, " pt"),
                                    ("Rule inset", &mut inset, 0.0..=120.0, " mm"),
                                ] {
                                    changed |= Self::property_row(ui, caption, |ui, label| {
                                        ui.add(
                                            egui::DragValue::new(value)
                                                .range(range)
                                                .suffix(unit)
                                                .speed(0.1)
                                                .clamp_existing_to_range(false)
                                                .update_while_editing(false),
                                        )
                                        .labelled_by(label)
                                        .changed()
                                    });
                                }
                                if width != rule.width_pt.unwrap_or(0.5) {
                                    rule.width_pt = Some(width);
                                }
                                if inset != rule.inset_mm.unwrap_or(0.0) {
                                    rule.inset_mm = Some(inset);
                                }
                            }
                            changed
                        },
                    )
                    .inner;
            },
        );
        changed |= rule_changed;
        ui.horizontal_wrapped(|ui| {
            for (label, value) in [
                ("Left", "left"),
                ("Center", "center"),
                ("Right", "right"),
                ("Justify", "justify"),
            ] {
                if ui
                    .add(crate::theme_icons::inspector_choice(
                        label,
                        alignment == value,
                    ))
                    .clicked()
                {
                    alignment = value.into();
                    typography_changed = true;
                }
            }
        });
        let selected_vertical = match vertical_alignment {
            Some("center" | "middle") => "middle",
            Some("bottom") => "bottom",
            _ => "top",
        };
        let vertical_changed = Self::property_row(ui, "Vertical align", |ui, label| {
            let choices = [("top", "Top"), ("middle", "Middle"), ("bottom", "Bottom")];
            let mut selected = selected_vertical;
            let spacing = ui.spacing().item_spacing.x;
            let padding = ui.spacing().button_padding.x;
            let button_width: f32 = choices
                .iter()
                .map(|(_, title)| {
                    ui.painter()
                        .layout_no_wrap(
                            (*title).into(),
                            egui::TextStyle::Button.resolve(ui.style()),
                            ui.visuals().text_color(),
                        )
                        .size()
                        .x
                        + 2.0 * padding
                        + 2.0
                })
                .sum::<f32>()
                + 2.0 * spacing;
            if button_width <= ui.available_width() {
                for (value, caption) in choices {
                    if ui
                        .add(crate::theme_icons::inspector_choice(
                            caption,
                            selected == value,
                        ))
                        .labelled_by(label)
                        .clicked()
                    {
                        selected = value;
                    }
                }
            } else {
                let caption = choices
                    .iter()
                    .find(|(value, _)| *value == selected)
                    .map_or("Top", |(_, caption)| *caption);
                egui::ComboBox::from_id_salt("vertical_alignment")
                    .width(ui.available_width())
                    .truncate()
                    .selected_text(caption)
                    .show_ui(ui, |ui| {
                        for (value, caption) in choices {
                            ui.selectable_value(&mut selected, value, caption);
                        }
                    })
                    .response
                    .labelled_by(label);
            }
            if selected != selected_vertical {
                vertical_alignment = (selected != "top").then_some(selected);
                true
            } else {
                false
            }
        });
        let vertical_alignment = vertical_changed.then(|| vertical_alignment.map(str::to_owned));
        changed |= vertical_changed;
        let mut drop_cap_changed = false;
        let mut tracking_changed = false;
        let mut baseline_changed = false;
        let mut optical_changed = false;
        Self::property_group(ui, "Microtypography", false, |ui| {
            drop_cap_changed = Self::property_row(ui, "Drop cap", |ui, label| {
                let caption = match drop_cap {
                    None => "From paragraph style".to_owned(),
                    Some(0 | 1) => "None".to_owned(),
                    Some(lines) => format!("{lines} lines"),
                };
                let mut changed = false;
                egui::ComboBox::from_id_salt("drop_cap")
                    .width(ui.available_width())
                    .truncate()
                    .selected_text(caption)
                    .show_ui(ui, |ui| {
                        changed |= ui
                            .selectable_value(&mut drop_cap, None, "From paragraph style")
                            .changed();
                        changed |= ui
                            .selectable_value(&mut drop_cap, Some(0), "None")
                            .changed();
                        for lines in 2..=8 {
                            changed |= ui
                                .selectable_value(
                                    &mut drop_cap,
                                    Some(lines),
                                    format!("{lines} lines"),
                                )
                                .changed();
                        }
                    })
                    .response
                    .labelled_by(label)
                    .on_hover_text("Enlarge the first letter of the opening paragraph.");
                changed
            });
            tracking_changed = Self::property_row(ui, "Tracking", |ui, label| {
                ui.add_sized(
                    [72.0, 22.0],
                    egui::DragValue::new(&mut tracking)
                        .range(-5.0..=20.0)
                        .speed(0.05)
                        .suffix(" pt")
                        .update_while_editing(false)
                        .clamp_existing_to_range(false),
                )
                .labelled_by(label)
                .changed()
            });
            baseline_changed = ui
                .checkbox(&mut snap_to_baseline, "Snap to baseline")
                .changed();
            optical_changed = ui
                .checkbox(&mut optical_margins, "Optical margins")
                .changed();
        });
        changed |= tracking_changed || baseline_changed || optical_changed || drop_cap_changed;
        let previous = frame.prev_frame_id.clone();
        let next = frame.next_frame_id.clone();
        if import_font {
            if let Some(path) = FileDialog::new()
                .add_filter("Font files", &["ttf", "otf", "woff"])
                .pick_file()
            {
                self.start_font_import(ui.ctx(), path);
            }
        }
        if style_changed {
            self.apply_properties_paragraph_style(id, paragraph_style);
        }
        if changed || typography_changed {
            if let Some(CanvasElement::Text(frame)) = self.session.active_frame_mut(id) {
                frame.columns = columns;
                if span_columns != frame.span_columns.unwrap_or(false) {
                    frame.span_columns = Some(span_columns);
                }
                frame.split_columns = split_columns;
                if rule_changed {
                    frame.column_rule = Some(rule);
                }
                frame.column_gutter_mm = gutter;
                frame.padding_mm = inset;
                if let Some(alignment) = vertical_alignment {
                    frame.vertical_align = alignment;
                }
                if typography_changed {
                    frame.font_family = family;
                    frame.font_size_pt = size;
                    frame.line_height = leading;
                    frame.alignment = alignment;
                    frame.paragraph_style_id = None;
                }
                if tracking_changed {
                    frame.letter_spacing_pt = tracking;
                }
                if baseline_changed {
                    frame.snap_to_baseline = Some(snap_to_baseline);
                }
                if optical_changed {
                    frame.optical_margin_alignment = Some(optical_margins);
                }
                if drop_cap_changed {
                    frame.drop_cap_lines = drop_cap;
                }
            }
            self.record_control_edit(
                ui,
                if typography_changed {
                    "Updated typography."
                } else {
                    "Updated text frame."
                },
            );
        }
        Self::property_group(ui, "Fitting", false, |ui| {
            let can_fit = previous.is_none() && next.is_none() && self.text_fit.is_none();
            ui.add_enabled_ui(can_fit, |ui| {
                for (label, mode, tip) in [
                    (
                        "Fit Frame to Content",
                        TextFit::Frame,
                        "Adjust frame height using the composed text.",
                    ),
                    (
                        "Auto Copyfit",
                        TextFit::Copy,
                        "Fit text with small typography adjustments inside the current frame.",
                    ),
                ] {
                    let button =
                        egui::Button::new(label).min_size(Vec2::new(ui.available_width(), 24.0));
                    if ui.add(button).on_hover_text(tip).clicked() {
                        self.start_text_fit(ui.ctx(), id, mode);
                    }
                }
            });
            if previous.is_some() || next.is_some() {
                ui.weak("Fitting is available for unthreaded frames.");
            }
        });
        Self::property_group(ui, "Footnotes", false, |ui| {
            let notes = &self.session.state.settings.footnotes;
            for note in notes
                .iter()
                .filter(|note| note.element_id.as_deref() == Some(id))
            {
                ui.add(egui::Label::new(format!("{}. {}", note.number, note.text)).truncate())
                    .on_hover_text(&note.text);
            }
            if ui
                .add_enabled(!threaded, egui::Button::new("Append footnote…"))
                .clicked()
            {
                self.finish_canvas_text_edit();
                self.footnote_draft = Some((
                    self.session.document_generation,
                    id.to_owned(),
                    String::new(),
                ));
            }
            ui.weak("Document footnote style");
            let settings = self.session.state.settings.footnote_settings.as_ref();
            let mut size = settings.and_then(|style| style.font_size_pt).unwrap_or(8.0);
            let mut rule = settings
                .and_then(|style| style.separator_rule_width_mm)
                .unwrap_or(0.0);
            let size_changed = Self::property_row(ui, "Note size", |ui, label| {
                ui.add(
                    egui::DragValue::new(&mut size)
                        .range(4.0..=72.0)
                        .suffix(" pt")
                        .speed(0.1)
                        .update_while_editing(false)
                        .clamp_existing_to_range(false),
                )
                .labelled_by(label)
                .changed()
            });
            let rule_changed = Self::property_row(ui, "Rule length", |ui, label| {
                ui.add(
                    egui::DragValue::new(&mut rule)
                        .range(0.0..=500.0)
                        .suffix(" mm")
                        .speed(0.2)
                        .update_while_editing(false)
                        .clamp_existing_to_range(false),
                )
                .labelled_by(label)
                .on_hover_text("Set to zero to hide the separator.")
                .changed()
            });
            if size_changed || rule_changed {
                let settings = self
                    .session
                    .state
                    .settings
                    .footnote_settings
                    .get_or_insert_with(Default::default);
                if size_changed {
                    settings.font_size_pt = Some(size);
                }
                if rule_changed {
                    settings.separator_rule_width_mm = Some(rule);
                }
                self.record_control_edit(ui, "Updated footnote style.");
            }
        });
        Self::property_group(ui, "Text thread", true, |ui| {
            if let Some(source) = self.thread_source.as_deref() {
                let source = source.to_owned();
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(source != id, egui::Button::new("Link to this frame"))
                        .clicked()
                    {
                        match self.session.link_empty_text_frame(&source, id) {
                            Ok(()) => self.thread_source = None,
                            Err(error) => self.session.status_message = error,
                        }
                    }
                    if ui.button("Cancel link").clicked() {
                        self.thread_source = None;
                    }
                });
            } else if previous.is_none()
                && next.is_none()
                && ui.button("Link to another frame…").clicked()
            {
                self.thread_source = Some(id.to_owned());
                self.session.status_message =
                    "Select an empty text frame, then choose Link to this frame.".into();
            }
            for (label, target) in [("Previous frame", previous), ("Next frame", next)] {
                if let Some(target) = target {
                    if ui.button(label).clicked() {
                        if let Some(index) = self.session.state.spreads.iter().position(|spread| {
                            spread.elements.iter().any(|element| element.id() == target)
                        }) {
                            self.open_spread(index);
                            self.session.select_single(Some(&target));
                        } else {
                            self.session.status_message =
                                format!("The linked frame {target} is missing.");
                        }
                    }
                }
            }
        });
    }

    fn render_footnote_dialog(&mut self, ctx: &egui::Context) {
        let Some((document, id, mut text)) = self.footnote_draft.take() else {
            return;
        };
        if document != self.session.document_generation {
            return;
        }
        let mut open = true;
        let mut insert = false;
        let mut cancel = false;
        egui::Window::new("Append footnote")
            .open(&mut open)
            .resizable(false)
            .collapsible(false)
            .show(ctx, |ui| {
                ui.label("Add a note at the end of the text frame.");
                ui.add(
                    egui::TextEdit::multiline(&mut text)
                        .desired_width(340.0)
                        .desired_rows(5),
                );
                ui.horizontal(|ui| {
                    cancel = ui.button("Cancel").clicked();
                    insert = ui
                        .add_enabled(!text.trim().is_empty(), egui::Button::new("Insert"))
                        .clicked();
                });
            });
        if insert {
            if let Err(error) = self.session.append_footnote(&id, &text) {
                self.session.status_message = error;
                self.footnote_draft = Some((document, id, text));
            }
        } else if open && !cancel {
            self.footnote_draft = Some((document, id, text));
        }
    }

    fn ui_pages_tab(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            if ui.button("+ Page").clicked() {
                self.session.add_page();
            }
            if ui.button("Duplicate").clicked() {
                if let Err(e) = self.session.duplicate_active_spread() {
                    self.session.status_message = e;
                }
            }
            if ui
                .button("◀")
                .on_hover_text("Move spread earlier")
                .clicked()
            {
                let _ = self.session.move_active_spread(-1);
            }
            if ui.button("▶").on_hover_text("Move spread later").clicked() {
                let _ = self.session.move_active_spread(1);
            }
            if ui
                .add_enabled(
                    self.session.state.spreads.len() > 1,
                    egui::Button::new("Delete"),
                )
                .clicked()
            {
                if let Err(e) = self.session.delete_active_spread() {
                    self.session.status_message = e;
                }
            }
        });
        ui.horizontal_wrapped(|ui| {
            if ui.button("Export .rectolayout…").clicked() {
                if let Some(p) = FileDialog::new()
                    .add_filter("Recto Layout", &["rectolayout"])
                    .save_file()
                {
                    if let Err(e) = self.session.export_spread_layout_path(&p) {
                        self.session.status_message = e;
                    }
                }
            }
            if ui.button("Import .rectolayout…").clicked() {
                if let Some(p) = FileDialog::new()
                    .add_filter("Recto Layout", &["rectolayout", "json"])
                    .pick_file()
                {
                    if let Err(e) = self.session.import_spread_layout_path(&p) {
                        self.session.status_message = e;
                    }
                }
            }
        });
        ui.menu_button("Add from template", |ui| {
            for tpl in self.session.templates() {
                if ui.button(tpl.name).clicked() {
                    if let Err(e) = self.session.insert_template_spread(tpl.id) {
                        self.session.status_message = e;
                    }
                    ui.close();
                }
            }
        });
        ui.separator();
        ui.strong("Parent pages");
        let active = self.session.state.active_spread_index;
        let current = self
            .session
            .active_spread()
            .and_then(|spread| spread.master_spread_id.clone());
        let name = current
            .as_deref()
            .and_then(|id| {
                self.session
                    .state
                    .master_spreads
                    .iter()
                    .find(|parent| parent.id == id)
                    .map(|parent| parent.name.as_str())
            })
            .unwrap_or("None");
        let mut choice = None;
        egui::ComboBox::from_id_salt("spread_parent")
            .selected_text(name)
            .show_ui(ui, |ui| {
                if ui.selectable_label(current.is_none(), "None").clicked() {
                    choice = Some(None);
                }
                for parent in &self.session.state.master_spreads {
                    let label = format!("{} · {}", parent.prefix, parent.name);
                    if ui
                        .selectable_label(current.as_deref() == Some(parent.id.as_str()), label)
                        .clicked()
                    {
                        choice = Some(Some(parent.id.clone()));
                    }
                }
            });
        if let Some(choice) = choice {
            if choice != current {
                if let Some(spread) = self.session.state.spreads.get_mut(active) {
                    spread.master_spread_id = choice;
                    self.session.commit_mutation("Changed spread parent.");
                }
            }
        }
        ui.separator();
        let active = self.session.state.active_spread_index;
        let spreads = &self.session.state.spreads;
        let mut selected = None;
        let list_id = ui.make_persistent_id("pages_spread_list");
        let row_height = ui.spacing().interact_size.y;
        let stride = row_height + ui.spacing().item_spacing.y;
        let viewport_height = ui.available_height().min(ui.clip_rect().height()).max(0.0);
        let position = (self.session.document_generation, active);
        let previous = self.pages_position.replace(position);
        let mut list = egui::ScrollArea::vertical()
            .id_salt("pages_spread_list")
            .max_height(viewport_height);
        if previous != Some(position) {
            let offset = egui::scroll_area::State::load(ui.ctx(), list_id)
                .map_or(0.0, |state| state.clamped_offset().y);
            let top = active as f32 * stride;
            let bottom = top + row_height;
            if previous.is_none_or(|(document, _)| document != position.0)
                || top < offset
                || bottom > offset + viewport_height
            {
                let max_offset =
                    (spreads.len() as f32 * stride - ui.spacing().item_spacing.y - viewport_height)
                        .max(0.0);
                list = list.vertical_scroll_offset(
                    (top - (viewport_height - row_height) * 0.5).clamp(0.0, max_offset),
                );
            }
        }
        list.show_rows(ui, row_height, spreads.len(), |ui, rows| {
            for index in rows {
                if ui
                    .add_sized(
                        [ui.available_width(), ui.spacing().interact_size.y],
                        egui::Button::selectable(
                            index == active,
                            spread_label(index, &spreads[index]),
                        )
                        .truncate(),
                    )
                    .clicked()
                {
                    selected = Some(index);
                }
            }
        });
        if let Some(index) = selected {
            self.open_spread(index);
            self.show_spread_overview = false;
        }
    }

    fn ui_layers_tab(&mut self, ui: &mut egui::Ui) {
        ui.heading("Layers");
        ui.add_space(4.0);
        let layers = &self.session.state.layers;
        if layers.is_empty() {
            ui.weak("This document has no layers.");
            return;
        }
        let mut change = None;
        let button_width = 54.0;
        let row_height = ui.spacing().interact_size.y.max(22.0);
        egui::Grid::new("document_layers")
            .striped(true)
            .spacing([6.0, 4.0])
            .show(ui, |ui| {
                let name_width = (ui.available_width() - 2.0 * (button_width + 6.0)).max(24.0);
                ui.weak("Name");
                ui.weak("Visibility");
                ui.weak("Lock");
                ui.end_row();
                for (index, layer) in layers.iter().enumerate() {
                    let name = ui.add_sized(
                        [name_width, row_height],
                        egui::Label::new(&layer.name).truncate(),
                    );
                    if let Some(color) = parse_color32(&layer.color_hex, 1.0) {
                        ui.painter().line_segment(
                            [name.rect.left_top(), name.rect.left_bottom()],
                            egui::Stroke::new(2.0, color),
                        );
                    }
                    let visibility = if layer.visible { "Visible" } else { "Hidden" };
                    let lock = if layer.locked { "Locked" } else { "Unlocked" };
                    if ui
                        .add_sized([button_width, row_height], egui::Button::new(visibility))
                        .on_hover_text(format!(
                            "{} {}",
                            if layer.visible { "Hide" } else { "Show" },
                            layer.name
                        ))
                        .clicked()
                    {
                        change = Some((index, !layer.visible, layer.locked));
                    }
                    if ui
                        .add_sized([button_width, row_height], egui::Button::new(lock))
                        .on_hover_text(format!(
                            "{} {}",
                            if layer.locked { "Unlock" } else { "Lock" },
                            layer.name
                        ))
                        .clicked()
                    {
                        change = Some((index, layer.visible, !layer.locked));
                    }
                    ui.end_row();
                }
            });
        if let Some((index, visible, locked)) = change {
            self.finish_canvas_text_edit();
            let layer = &mut self.session.state.layers[index];
            layer.visible = visible;
            layer.locked = locked;
            self.session.retain_selectable_frames();
            self.session.commit_layer_change();
        }
        let mut unlock = None;
        if let Some(spread) = self.session.active_spread() {
            let mut locked = spread
                .elements
                .iter()
                .filter(|element| FrameLock::of(element) == FrameLock::Full)
                .peekable();
            if locked.peek().is_some() {
                Self::properties_section(ui, "Locked frames on this spread");
                for frame in locked {
                    ui.horizontal(|ui| {
                        let width = (ui.available_width() - 63.0).max(24.0);
                        ui.add_sized([width, 22.0], egui::Label::new(frame.id()).truncate())
                            .on_hover_text(frame.id());
                        if ui.button("Unlock").clicked() {
                            unlock = Some(frame.id().to_owned());
                        }
                    });
                }
            }
        }
        if let Some(id) = unlock {
            self.session.set_frame_lock(&id, FrameLock::Unlocked);
            self.session.select_single(Some(&id));
        }
    }

    fn ui_setup_tab(&mut self, ui: &mut egui::Ui) {
        ui.strong("Document setup");
        let settings = &mut self.session.state.settings;
        let mut changed = false;
        egui::Grid::new("document_setup")
            .num_columns(2)
            .show(ui, |ui| {
                ui.label("Bleed");
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut settings.bleed_mm)
                            .range(0.0..=50.0)
                            .update_while_editing(false)
                            .clamp_existing_to_range(false)
                            .speed(0.1)
                            .suffix(" mm"),
                    )
                    .changed();
                ui.end_row();
                ui.label("Columns");
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut settings.column_count)
                            .range(1..=16)
                            .update_while_editing(false)
                            .clamp_existing_to_range(false),
                    )
                    .changed();
                ui.end_row();
                ui.label("Column gutter");
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut settings.column_gutter_mm)
                            .range(0.0..=120.0)
                            .update_while_editing(false)
                            .clamp_existing_to_range(false)
                            .speed(0.1)
                            .suffix(" mm"),
                    )
                    .changed();
                ui.end_row();
                for (label, value) in [
                    ("Top margin", &mut settings.margins.top_mm),
                    ("Bottom margin", &mut settings.margins.bottom_mm),
                    ("Inside margin", &mut settings.margins.inside_mm),
                    ("Outside margin", &mut settings.margins.outside_mm),
                ] {
                    ui.label(label);
                    changed |= ui
                        .add(
                            egui::DragValue::new(value)
                                .range(0.0..=300.0)
                                .update_while_editing(false)
                                .clamp_existing_to_range(false)
                                .speed(0.2)
                                .suffix(" mm"),
                        )
                        .changed();
                    ui.end_row();
                }
            });
        changed |= ui
            .checkbox(&mut settings.baseline_grid.enabled, "Baseline grid")
            .changed();
        if changed {
            self.record_control_edit(ui, "Updated document setup.");
        }
    }

    fn ui_links_tab(&mut self, ui: &mut egui::Ui) {
        let elements = self
            .session
            .active_spread()
            .map_or(&[][..], |spread| spread.elements.as_slice());
        let key = (
            self.session.layout_revision,
            self.session.state.active_spread_index,
        );
        if self.artwork_rows.key != Some(key) {
            self.artwork_rows.indices.clear();
            self.artwork_rows
                .indices
                .extend(elements.iter().enumerate().filter_map(|(index, element)| {
                    matches!(element, CanvasElement::Image(_)).then_some(index)
                }));
            self.artwork_rows.key = Some(key);
        }

        let artwork = &self.artwork_rows.indices;
        let fonts = self
            .session
            .state
            .embedded_fonts
            .as_deref()
            .unwrap_or_default();
        let selected_id = self.session.first_selected_id();
        let mut selected = None;
        let fonts_heading = artwork.len() + 1;
        let row_height = ui.spacing().interact_size.y;
        egui::ScrollArea::vertical()
            .id_salt("links_list")
            .show_rows(
                ui,
                row_height,
                fonts_heading + 1 + fonts.len().max(1),
                |ui, rows| {
                    for row in rows {
                        let width = ui.available_width();
                        if row == 0 || row == fonts_heading {
                            let title = if row == 0 {
                                format!("Artwork on this spread ({})", artwork.len())
                            } else {
                                format!("Document fonts ({})", fonts.len())
                            };
                            ui.add_sized(
                                [width, row_height],
                                egui::Label::new(egui::RichText::new(title).strong()).truncate(),
                            );
                        } else if row < fonts_heading {
                            let CanvasElement::Image(image) = &elements[artwork[row - 1]] else {
                                continue;
                            };
                            let name = image.name.as_deref().unwrap_or(&image.id);
                            let status = if is_embedded_artwork(&image.src) {
                                "Embedded"
                            } else if image.src.is_empty() {
                                "No artwork"
                            } else {
                                "Linked"
                            };
                            ui.horizontal(|ui| {
                                let status_width = 69.0;
                                let name_width =
                                    (width - status_width - ui.spacing().item_spacing.x).max(1.0);
                                if ui
                                    .add_sized(
                                        [name_width, row_height],
                                        egui::Button::selectable(
                                            selected_id == Some(&image.id),
                                            name,
                                        )
                                        .truncate(),
                                    )
                                    .on_hover_text(name)
                                    .clicked()
                                {
                                    selected = Some(image.id.clone());
                                }
                                ui.add_sized(
                                    [status_width, row_height],
                                    egui::Label::new(egui::RichText::new(status).weak()).truncate(),
                                );
                            });
                        } else {
                            let label = fonts
                                .get(row - fonts_heading - 1)
                                .map_or("No embedded fonts", |font| &font.family);
                            ui.add_sized([width, row_height], egui::Label::new(label).truncate());
                        }
                    }
                },
            );
        if let Some(id) = selected {
            self.reveal_on_canvas(self.session.state.active_spread_index, Some(id));
            if self.session.first_selected_id().is_some() {
                self.session.right_tab = RightTab::Properties;
            }
        }
    }

    fn ui_collaboration(&mut self, ui: &mut egui::Ui) {
        ui.heading("Live collaboration");
        ui.weak("Work on the same publication with another editor.");
        ui.add_space(8.0);
        let connected = self.collaboration.is_some();
        Frame::new()
            .fill(ui.visuals().faint_bg_color)
            .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
            .corner_radius(7)
            .inner_margin(10)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let color = if self.collaboration_status.starts_with("Connected") {
                        Color32::from_rgb(37, 184, 130)
                    } else if connected {
                        Color32::from_rgb(210, 157, 57)
                    } else {
                        ui.visuals().weak_text_color()
                    };
                    ui.colored_label(color, "●");
                    ui.strong(&self.collaboration_status);
                });
                if connected {
                    ui.weak("You can close this panel and continue editing. Keep Recto open to receive changes.");
                    ui.add_space(6.0);
                    if ui.button("Disconnect").clicked() {
                        self.disconnect_collaboration("Disconnected");
                    }
                }
            });
        ui.add_space(7.0);
        ui.add_enabled_ui(!connected, |ui| {
            ui.label("Local network address");
            ui.add(egui::TextEdit::singleline(&mut self.collaboration_address).desired_width(f32::INFINITY));
            ui.weak("Host: enter your computer's private IPv4 address and port. Join: enter the host's address and invitation code.");
            ui.label("Invitation code");
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut self.collaboration_code)
                    .password(true).desired_width((ui.available_width() - 78.0).max(60.0)));
                if ui.button("Generate").clicked() {
                    match crate::collaboration::random_id() {
                        Ok(code) => self.collaboration_code = code,
                        Err(error) => self.collaboration_status = error,
                    }
                }
            });
            ui.weak("Direct LAN connection for two trusted editors. Traffic is unencrypted. Use a private network or encrypted VPN.");
            ui.checkbox(&mut self.collaboration_trusted, "I trust this network and editor");
            ui.add_enabled_ui(self.collaboration_trusted, |ui| {
                ui.horizontal(|ui| {
                    if ui.button("Host publication").clicked() {
                        self.start_collaboration(ui.ctx(), false);
                    }
                    if ui.button("Join").on_hover_text("Open a shared copy in this editor").clicked() {
                        if self.session.dirty {
                            self.collaboration_status = "Save the current publication before joining.".into();
                        } else {
                            self.start_collaboration(ui.ctx(), true);
                        }
                    }
                });
            });
        });
        if !self.collaboration_code.is_empty() && ui.button("Copy invitation code").clicked() {
            ui.ctx().copy_text(self.collaboration_code.clone());
        }
        ui.add_space(8.0);
        Self::property_group(ui, "Offline exchange", false, |ui| {
            if ui.button("Export CRDT snapshot").clicked() {
                match self.session.collaboration_snapshot() {
                    Ok(bytes) if bytes.len() <= 1024 * 1024 => {
                        self.session.collab_update_hex =
                            bytes.iter().map(|b| format!("{b:02x}")).collect();
                    }
                    Ok(_) => {
                        self.session.status_message =
                            "Snapshot is too large for the text field.".into()
                    }
                    Err(error) => self.session.status_message = error,
                }
            }
            ui.add(
                egui::TextEdit::multiline(&mut self.session.collab_update_hex)
                    .desired_rows(4)
                    .desired_width(f32::INFINITY),
            );
        });
    }

    fn start_collaboration(&mut self, ctx: &egui::Context, joining: bool) {
        use crate::collaboration::{random_id, trusted_address, LiveSession, SessionMode};
        let result = (|| {
            let address = trusted_address(&self.collaboration_address)?;
            if self.collaboration_code.is_empty() && !joining {
                self.collaboration_code = random_id()?;
            }
            let token = self.collaboration_code.trim().to_owned();
            if token.len() != 32 || !token.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                return Err("Enter a 32-character invitation code.".into());
            }
            let id = random_id()?;
            let snapshot = self.session.snapshot_for_editor_save();
            let mode = if joining {
                SessionMode::Join { address, token }
            } else {
                SessionMode::Host {
                    address,
                    token,
                    snapshot: snapshot.clone(),
                }
            };
            let live = LiveSession::start(
                mode,
                snapshot,
                self.session.canvas_revision,
                self.session.fonts.clone(),
                self.session.system_fonts.clone(),
                ctx.clone(),
            )?;
            self.session.collaboration_id_prefix = Some(id);
            self.collaboration = Some(live);
            self.collaboration_revision = self.session.canvas_revision;
            self.collaboration_document = self.session.document_generation;
            self.collaboration_accept = None;
            self.collaboration_pending = None;
            self.collaboration_joining = joining;
            self.collaboration_status = if joining {
                "Connecting…"
            } else {
                "Starting session…"
            }
            .into();
            Ok::<(), String>(())
        })();
        if let Err(error) = result {
            self.collaboration_status = error;
        }
    }

    fn disconnect_collaboration(&mut self, status: &str) {
        self.collaboration = None;
        self.collaboration_pending = None;
        self.collaboration_accept = None;
        self.collaboration_joining = false;
        self.session.collaboration_id_prefix = None;
        self.collaboration_status = status.to_owned();
    }

    fn update_collaboration(&mut self, ctx: &egui::Context) {
        use crate::collaboration::{Command, Event};
        if self.collaboration.is_none() {
            return;
        }
        if self.session.document_generation != self.collaboration_document {
            self.disconnect_collaboration("Disconnected when the publication changed.");
            return;
        }
        while let Some(event) = self
            .collaboration
            .as_ref()
            .and_then(|live| live.events.try_recv().ok())
        {
            match event {
                Event::Listening => self.collaboration_status = "Waiting for an editor…".into(),
                Event::Connected => self.collaboration_status = "Connected · 2 editors".into(),
                Event::Publication {
                    revision,
                    serial,
                    publication,
                    joining,
                } => {
                    self.collaboration_pending = Some((revision, serial, publication, joining));
                }
                Event::Error(error) => {
                    self.disconnect_collaboration(&error);
                    return;
                }
            }
        }
        if self.drag_move.is_some()
            || self.drag_resize.is_some()
            || self.pending_control_edit.is_some()
            || self.canvas_text_edit.is_some()
            || self.linked_edit.is_some()
            || self.title_edited
            || self.project_load.is_some()
        {
            return;
        }
        if self.collaboration_joining && self.session.canvas_revision != self.collaboration_revision
        {
            self.disconnect_collaboration(
                "Join canceled because the local publication was edited.",
            );
            return;
        }
        if let Some((revision, serial, publication, joining)) = self.collaboration_pending.take() {
            if revision == self.session.canvas_revision {
                self.session.apply_shared_publication(publication, joining);
                self.collaboration_document = self.session.document_generation;
                self.collaboration_accept = Some((
                    serial,
                    self.session.canvas_revision,
                    self.session.snapshot_for_editor_save(),
                ));
                self.collaboration_joining = false;
            } else {
                // Publish the current committed state first. The worker merges
                // against the replica that this editor actually observed.
                self.collaboration_revision = 0;
            }
        }
        if self.collaboration_revision != self.session.canvas_revision
            || self.collaboration_accept.is_some()
        {
            let (accepted, revision, snapshot) =
                if let Some((serial, revision, snapshot)) = &self.collaboration_accept {
                    (Some(*serial), *revision, snapshot.clone())
                } else {
                    (
                        None,
                        self.session.canvas_revision,
                        self.session.snapshot_for_editor_save(),
                    )
                };
            let command = Command::Publish {
                revision,
                snapshot,
                accepted,
            };
            match self.collaboration.as_ref().unwrap().publish(command) {
                Ok(true) => {
                    self.collaboration_revision = revision;
                    self.collaboration_accept = None;
                    if revision != self.session.canvas_revision {
                        ctx.request_repaint();
                    }
                }
                Ok(false) => ctx.request_repaint_after(std::time::Duration::from_millis(30)),
                Err(error) => self.disconnect_collaboration(&error),
            }
        }
    }

    fn ui_styles_tab(&mut self, ui: &mut egui::Ui) {
        ui.heading("Paragraph styles");
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            if ui
                .button("Export styles…")
                .on_hover_text("Save a .rectostyles file")
                .clicked()
            {
                if let Some(p) = FileDialog::new()
                    .add_filter("Recto Styles", &["rectostyles"])
                    .save_file()
                {
                    if let Err(e) = self.session.export_styles_path(&p) {
                        self.session.status_message = e;
                    }
                }
            }
            if ui
                .button("Import styles…")
                .on_hover_text("Open a .rectostyles or JSON file")
                .clicked()
            {
                if let Some(p) = FileDialog::new()
                    .add_filter("Recto Styles", &["rectostyles", "json"])
                    .pick_file()
                {
                    if let Err(e) = self.session.import_styles_path(&p) {
                        self.session.status_message = e;
                    }
                }
            }
        });
        ui.separator();
        if self.session.state.paragraph_styles.is_empty() {
            ui.weak("No paragraph styles in this document.");
            return;
        }
        let mut style_to_apply = None;
        let selected = match self.session.selected_frame() {
            Some(CanvasElement::Text(frame)) => Some(frame.paragraph_style_id.as_deref()),
            _ => None,
        };
        for s in &self.session.state.paragraph_styles {
            let fam = s
                .font_family
                .split(',')
                .next()
                .unwrap_or(&s.font_family)
                .trim();
            Frame::NONE
                .fill(ui.visuals().faint_bg_color)
                .inner_margin(Margin::same(6))
                .corner_radius(CornerRadius::same(7))
                .stroke(Stroke::new(
                    1.0,
                    ui.visuals().widgets.noninteractive.bg_stroke.color,
                ))
                .show(ui, |ui| {
                    let active = selected.flatten() == Some(s.id.as_str());
                    if ui
                        .add_enabled(
                            selected.is_some(),
                            crate::theme_icons::inspector_choice(&s.name, active)
                                .min_size(Vec2::new(ui.available_width(), 24.0))
                                .truncate(),
                        )
                        .on_hover_text(&s.name)
                        .clicked()
                    {
                        style_to_apply = Some(s.id.clone());
                    }
                    ui.label(
                        egui::RichText::new(format!("{fam} · {:.1} pt", s.font_size_pt))
                            .size(11.0)
                            .color(ui.visuals().weak_text_color()),
                    );
                });
            ui.add_space(4.0);
        }
        if let (Some(style), Some(id)) = (
            style_to_apply,
            self.session.first_selected_id().map(str::to_owned),
        ) {
            self.apply_properties_paragraph_style(&id, Some(style));
        }
    }

    fn apply_properties_paragraph_style(&mut self, id: &str, style: Option<String>) {
        self.finish_canvas_text_edit();
        match self.session.apply_frame_paragraph_style(id, style) {
            Ok(()) => self.gpu_cache.finish_frame_text_change(&self.session, id),
            Err(error) => self.session.status_message = error,
        }
    }

    fn render_color_wheel_widget(&mut self, ui: &mut egui::Ui) {
        let sync_hex = match self.color_wheel.target {
            ColorTarget::Fill | ColorTarget::Text => &self.session.fill_color_swatch,
            ColorTarget::Stroke => &self.session.stroke_color_swatch,
        };
        self.color_wheel.sync_from_hex(sync_hex);
        let tgt = self.color_wheel.target;
        let (changed, released, hex) = self.color_wheel.ui(ui);
        if changed {
            self.session.apply_live_color(tgt, &hex);
        }
        if released {
            self.session
                .commit_mutation(format!("Updated {} color to {hex}.", tgt.label()));
        }
    }

    fn ui_swatches_tab(&mut self, ui: &mut egui::Ui) {
        ui.heading("Process ink");
        ui.horizontal(|ui| {
            for (label, channel) in ["C", "M", "Y", "K"]
                .into_iter()
                .zip(&mut self.process_ink_percent)
            {
                ui.label(label);
                ui.add(egui::DragValue::new(channel).range(0..=100));
            }
        });
        let [c, m, y, k] = self.process_ink_percent;
        let value = format!("cmyk({c}%, {m}%, {y}%, {k}%)");
        let total = self
            .process_ink_percent
            .iter()
            .map(|&v| u16::from(v))
            .sum::<u16>();
        ui.label(format!("Total ink: {total}%"));
        let selected = self.session.first_selected_id().is_some();
        ui.horizontal(|ui| {
            for (label, target) in [
                ("Apply Fill / Text", ColorTarget::Fill),
                ("Apply Stroke", ColorTarget::Stroke),
            ] {
                if ui.add_enabled(selected, egui::Button::new(label)).clicked() {
                    self.session.apply_live_color(target, &value);
                    self.session.commit_mutation("Applied process ink.");
                }
            }
        });
        ui.separator();
        ui.heading("Output ink settings");
        if ui.button("Choose CMYK ICC profile…").clicked() {
            if let Some(path) = FileDialog::new()
                .add_filter("ICC profile", &["icc", "icm"])
                .pick_file()
            {
                if let Err(error) = self.session.load_cmyk_output_profile(&path) {
                    self.session.status_message = error;
                }
            }
        }
        if let Some(settings) = self.session.state.settings.color_management.as_mut() {
            ui.label(&settings.output_profile.name);
            let mut changed = ui
                .checkbox(&mut settings.convert_pdf, "Convert PDF output to CMYK")
                .changed();
            changed |= ui
                .checkbox(&mut settings.preserve_pure_black, "Preserve pure black")
                .changed();
            changed |= ui
                .checkbox(
                    &mut settings.black_point_compensation,
                    "Black point compensation",
                )
                .changed();
            ui.horizontal(|ui| {
                ui.label("Maximum ink coverage");
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut settings.tac_limit)
                            .range(100.0..=400.0)
                            .update_while_editing(false)
                            .clamp_existing_to_range(false)
                            .suffix("%"),
                    )
                    .changed();
            });
            let current = settings.intent.clone();
            egui::ComboBox::from_id_salt("ink_intent")
                .selected_text(&current)
                .show_ui(ui, |ui| {
                    for (label, intent) in [
                        ("Relative colorimetric", "relative-colorimetric"),
                        ("Perceptual", "perceptual"),
                        ("Saturation", "saturation"),
                        ("Absolute colorimetric", "absolute-colorimetric"),
                    ] {
                        if ui.selectable_label(current == intent, label).clicked() {
                            settings.intent = intent.to_string();
                            changed = true;
                        }
                    }
                });
            if changed {
                self.record_control_edit(ui, "Updated output ink settings.");
            }
        }
        ui.separator();
        Frame::NONE
            .fill(ui.visuals().extreme_bg_color)
            .inner_margin(Margin::same(10))
            .corner_radius(CornerRadius::same(8))
            .stroke(Stroke::new(
                1.0,
                ui.visuals().widgets.noninteractive.bg_stroke.color,
            ))
            .show(ui, |ui| {
                ui.label(
                    egui::RichText::new("Live Color Wheel")
                        .strong()
                        .size(12.0)
                        .color(ACCENT_WARM),
                );
                ui.add_space(4.0);
                self.render_color_wheel_widget(ui);
            });

        ui.add_space(8.0);
        ui.label(
            egui::RichText::new("Press & UI Swatches")
                .size(11.5)
                .color(ui.visuals().weak_text_color()),
        );
        ui.add_space(4.0);
        let swatches = [
            ("#0f172a", "Rich Black"),
            ("#18181b", "Paper Ink"),
            ("#dc2626", "Vermilion"),
            ("#2563eb", "Cobalt"),
            ("#0d99ff", "Recto Cyan"),
            ("#e07a5f", "Terracotta"),
            ("#059669", "Emerald"),
            ("#f59e0b", "Amber"),
            ("#b5179e", "Magenta"),
            ("#e2e8f0", "Warm Slate"),
            ("#ffffff", "Paper White"),
        ];
        ui.horizontal_wrapped(|ui| {
            for (hex, name) in swatches {
                let col = parse_color32(hex, 1.0).unwrap_or(Color32::GRAY);
                let (rect, resp) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::click());
                ui.painter().rect_filled(rect, CornerRadius::same(6), col);
                ui.painter().rect_stroke(
                    rect,
                    CornerRadius::same(6),
                    Stroke::new(
                        1.0,
                        if resp.hovered() {
                            Color32::WHITE
                        } else {
                            ui.visuals().window_stroke.color
                        },
                    ),
                    StrokeKind::Outside,
                );
                if resp.on_hover_text(format!("{name} ({hex})")).clicked() {
                    let tgt = self.color_wheel.target;
                    self.session.apply_live_color(tgt, hex);
                    self.color_wheel.sync_from_hex(hex);
                    self.session
                        .commit_mutation(format!("Applied {name} ({hex})."));
                }
            }
        });
    }

    fn ui_book_tab(&mut self, ui: &mut egui::Ui) {
        if ui.button("Open Book Archive (.rectobook)…").clicked() {
            if let Some(p) = FileDialog::new()
                .add_filter("Recto Book", &["rectobook", "json"])
                .pick_file()
            {
                if let Err(e) = self.session.open_book_archive_path(&p) {
                    self.session.status_message = e;
                }
            }
        }
        if let Some(ref b) = self.session.book_manifest {
            ui.strong(&b.title);
            for ch in &b.chapters {
                ui.label(format!(
                    "• {} (p.{}, {}pp)",
                    ch.title, ch.start_page_number, ch.page_count
                ));
            }
        }
    }

    fn ui_data_merge_tab(&mut self, ui: &mut egui::Ui) {
        ui.label("CSV / JSON Dataset");
        ui.add(
            egui::TextEdit::multiline(&mut self.session.dataset_raw)
                .desired_rows(5)
                .desired_width(f32::INFINITY),
        );
        ui.horizontal(|ui| {
            if ui.button("Parse Rows").clicked() {
                if let Err(e) = self.session.parse_and_preview_merge() {
                    self.session.status_message = e;
                }
            }
            if ui.button("Merge Spreads").clicked() {
                if let Err(e) = self.session.generate_merged_spreads() {
                    self.session.status_message = e;
                }
            }
        });
        ui.label(format!(
            "Parsed records: {}",
            self.session.dataset_records.len()
        ));
    }

    fn ui_translation_tab(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label("Target Locale:");
            ui.text_edit_singleline(&mut self.session.xliff_target_lang);
        });
        if ui.button("Export XLIFF 2.0…").clicked() {
            match self.session.export_xliff_string() {
                Ok(xml) => {
                    if let Some(p) = FileDialog::new().add_filter("XLIFF", &["xlf"]).save_file() {
                        let _ = std::fs::write(p, xml);
                        self.session.status_message = "Exported XLIFF 2.0 exchange.".into();
                    }
                }
                Err(e) => self.session.status_message = e,
            }
        }
        if ui.button("Import XLIFF 2.0…").clicked() {
            if let Some(p) = FileDialog::new()
                .add_filter("XLIFF", &["xlf", "xliff"])
                .pick_file()
            {
                if let Ok(xml) = std::fs::read_to_string(p) {
                    if let Err(e) = self.session.import_xliff_string(&xml) {
                        self.session.status_message = e;
                    }
                }
            }
        }
    }

    fn finish_canvas_text_edit(&mut self) {
        self.gpu_cache.clear_text_draft();
        if let Some(edit) = self.canvas_text_edit.take() {
            self.apply_text_edit(&edit.id, &edit.text);
        }
    }

    fn apply_text_edit(&mut self, id: &str, text: &str) {
        if self.linked_edit.is_some() {
            self.session.status_message = "Wait for the linked story to finish reflowing.".into();
            return;
        }
        let needs_reflow = self.session.active_spread().is_some_and(|spread| {
            spread.elements.iter().any(|element| {
                matches!(element,
                    CanvasElement::Text(frame) if frame.id == id && frame.text != text
                        && (frame.prev_frame_id.is_some() || frame.next_frame_id.is_some())
                )
            })
        });
        if let Some(ctx) = self.ui_context.clone().filter(|_| needs_reflow) {
            let original = std::sync::Arc::new(self.session.state.clone());
            let state = original.clone();
            let fonts = self.session.fonts.clone();
            let draft = CanvasTextEdit {
                id: id.to_owned(),
                text: text.to_owned(),
                focus: true,
                focus_click: None,
                selection_anchor: None,
            };
            let (send, result) = std::sync::mpsc::sync_channel(1);
            let frame_id = draft.id.clone();
            let revision_text = draft.text.clone();
            let validated_head = self.session.validated_linked_head().map(str::to_owned);
            match std::thread::Builder::new()
                .name("recto-story-reflow".into())
                .spawn(move || {
                    let _ = send.send(StudioSession::prepare_linked_text_edit(
                        &state,
                        &fonts,
                        &frame_id,
                        &revision_text,
                        validated_head.as_deref(),
                    ));
                    ctx.request_repaint();
                }) {
                Ok(_) => {
                    self.linked_edit = Some(PendingLinkedEdit {
                        document: self.session.document_generation,
                        font_generation: self.session.fonts.generation(),
                        original,
                        draft,
                        result,
                    });
                    self.session.status_message = "Reflowing linked story…".into();
                }
                Err(error) => {
                    self.restore_linked_draft(draft, format!("Could not start reflow: {error}"))
                }
            }
            return;
        }
        match self.session.edit_text_content(id, text) {
            Ok(true) => self.gpu_cache.finish_frame_text_change(&self.session, id),
            Ok(false) => {}
            Err(error) => self.session.status_message = error,
        }
    }

    fn finish_linked_edit(&mut self) {
        // Apply between gestures so history records the whole drag separately.
        if self.pending_control_edit.is_some()
            || self.drag_move.is_some()
            || self.drag_resize.is_some()
            || self.title_edited
        {
            return;
        }
        let Some(pending) = &self.linked_edit else {
            return;
        };
        let outcome = match pending.result.try_recv() {
            Ok(outcome) => outcome,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                Err("The story layout worker stopped.".into())
            }
        };
        let pending = self.linked_edit.take().expect("pending story reflow");
        if self.session.document_generation != pending.document {
            return;
        }
        match outcome {
            Ok(edit)
                if self.session.fonts.generation() == pending.font_generation
                    && edit.still_matches(&pending.original, &self.session.state) =>
            {
                self.session.apply_linked_text_edit(edit);
            }
            Ok(_) => self.restore_linked_draft(
                pending.draft,
                "The document changed during reflow. Review your draft before applying it again."
                    .into(),
            ),
            Err(error) => self.restore_linked_draft(pending.draft, error),
        }
    }

    fn restore_linked_draft(&mut self, draft: CanvasTextEdit, error: String) {
        self.inline_edit_id = Some(draft.id);
        self.inline_text_buf = draft.text;
        self.session.modal = Some(ModalDialog::StoryEditor);
        self.session.status_message = error;
    }

    fn render_canvas_text_edit(
        &mut self,
        ui: &mut egui::Ui,
        to_pos: &dyn Fn(f64, f64) -> Pos2,
        scale: f32,
    ) {
        let Some(edit) = self.canvas_text_edit.as_mut() else {
            return;
        };
        let Some(frame) = self.session.active_spread().and_then(|spread| {
            spread.elements.iter().find_map(|element| match element {
                CanvasElement::Text(frame) if frame.id == edit.id => Some(frame),
                _ => None,
            })
        }) else {
            self.finish_canvas_text_edit();
            return;
        };
        let spread = self
            .session
            .active_spread()
            .expect("text frame is on the active spread");
        let x =
            frame.x + page_offset_mm(spread, self.session.state.settings.width_mm, &frame.page_id);
        let bounds = Rect::from_min_max(
            to_pos(x, frame.y),
            to_pos(x + frame.width, frame.y + frame.height),
        );
        if ui.input(|input| input.key_pressed(egui::Key::Escape)) {
            self.canvas_text_edit = None;
            self.gpu_cache.clear_text_draft();
            return;
        }
        if !edit.focus
            && ui.input(|input| {
                input.pointer.any_pressed()
                    && input
                        .pointer
                        .interact_pos()
                        .is_some_and(|point| !bounds.contains(point))
            })
        {
            self.finish_canvas_text_edit();
            return;
        }
        let font = crate::font_bridge::egui_font_id_for_style(
            &frame.font_family,
            false,
            false,
            (frame.font_size_pt as f32 * 25.4 / 72.0 * scale).max(6.0),
            &self.session.font_defs,
        );
        let mut editor = ui.new_child(
            egui::UiBuilder::new()
                .id_salt("direct_story_edit")
                .max_rect(bounds),
        );
        editor.set_clip_rect(ui.clip_rect().intersect(bounds));
        editor.visuals_mut().text_cursor.stroke = Stroke::NONE;
        editor.visuals_mut().text_cursor.preview = false;
        editor.visuals_mut().selection.bg_fill = Color32::TRANSPARENT;
        let inner = bounds.shrink(2.0);
        if inner.is_positive() {
            let input_id = egui::Id::unique(("canvas_story_input", &edit.id));
            let lines = self.gpu_cache.editing_lines(&edit.id);
            let mut moves = Vec::new();
            if !lines.is_empty() && ui.memory(|memory| memory.has_focus(input_id)) {
                ui.input_mut(|input| {
                    input.events.retain(|event| {
                        if let egui::Event::Key {
                            key,
                            pressed: true,
                            modifiers,
                            ..
                        } = event
                        {
                            if !modifiers.command
                                && !modifiers.ctrl
                                && !modifiers.alt
                                && matches!(
                                    key,
                                    egui::Key::ArrowUp
                                        | egui::Key::ArrowDown
                                        | egui::Key::Home
                                        | egui::Key::End
                                )
                            {
                                moves.push((*key, modifiers.shift));
                                return false;
                            }
                        }
                        true
                    });
                });
            }
            let mut output = editor
                .scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
                    egui::TextEdit::multiline(&mut edit.text)
                        .id(input_id)
                        .font(font)
                        .text_color(Color32::TRANSPARENT)
                        .frame(Frame::NONE)
                        .desired_rows(1)
                        .desired_width(inner.width())
                        .show(ui)
                })
                .inner;
            let cursor_at = |point: Pos2| {
                let local = Pos2::ZERO + (point - bounds.min) / scale;
                canvas_edit_hit(lines, local)
                    .unwrap_or_else(|| output.galley.cursor_from_pos(point - output.galley_pos))
            };
            let mut range = output.cursor_range;
            let (pressed, down, pointer, extend) = ui.input(|input| {
                (
                    input.pointer.primary_pressed(),
                    input.pointer.primary_down(),
                    input.pointer.interact_pos(),
                    input.modifiers.shift,
                )
            });
            if std::mem::take(&mut edit.focus) {
                output.response.request_focus();
                let caret = edit
                    .focus_click
                    .take()
                    .map_or_else(|| output.galley.end(), cursor_at);
                range = Some(egui::text::CCursorRange::one(caret));
            } else if let Some(point) = pointer.filter(|point| bounds.contains(*point)) {
                if pressed {
                    let caret = cursor_at(point);
                    let anchor = range
                        .filter(|_| extend)
                        .map_or(caret, |range| range.secondary);
                    edit.selection_anchor = Some(anchor);
                }
                if let Some(anchor) = edit.selection_anchor.filter(|_| pressed || down) {
                    range = Some(egui::text::CCursorRange::two(anchor, cursor_at(point)));
                }
            }
            if !down {
                edit.selection_anchor = None;
            }
            if let Some(mut range) = range {
                for (key, extend) in moves {
                    let Some(index) = canvas_edit_line_index(lines, range.primary) else {
                        break;
                    };
                    let line = &lines[index];
                    let target = match key {
                        egui::Key::ArrowUp => index.saturating_sub(1),
                        egui::Key::ArrowDown => (index + 1).min(lines.len() - 1),
                        _ => index,
                    };
                    let next = &lines[target];
                    let left = canvas_edit_line_x(line, line.start);
                    let preferred = range.h_pos.unwrap_or_else(|| {
                        canvas_edit_line_x(line, range.primary.index.into()) - left
                    });
                    let index = match key {
                        egui::Key::Home => line.start,
                        egui::Key::End => line.end,
                        _ => canvas_edit_hit(
                            std::slice::from_ref(next),
                            Pos2::new(
                                canvas_edit_line_x(next, next.start) + preferred,
                                next.y as f32,
                            ),
                        )
                        .map(|caret| caret.index.into())
                        .unwrap_or(next.start),
                    };
                    let mut caret = egui::text::CCursor::new(index);
                    caret.prefer_next_row = index == next.start;
                    if extend {
                        range.primary = caret;
                    } else {
                        range = egui::text::CCursorRange::one(caret);
                    }
                    range.h_pos = matches!(key, egui::Key::ArrowUp | egui::Key::ArrowDown)
                        .then_some(preferred);
                }
                output.state.cursor.set_char_range(Some(range));
                output.state.store(ui.ctx(), output.response.id);
                let painter = ui.painter_at(bounds);
                let accent = ui.visuals().selection.stroke.color;
                let start: usize = range.primary.index.min(range.secondary.index).into();
                let end: usize = range.primary.index.max(range.secondary.index).into();
                if start != end {
                    for line in lines
                        .iter()
                        .filter(|line| line.start < end && line.end > start)
                    {
                        let left = canvas_edit_line_x(line, start.max(line.start));
                        let right = canvas_edit_line_x(line, end.min(line.end));
                        let top = line.y as f32;
                        let bottom = (line.y + line.height) as f32;
                        let min = bounds.min + Vec2::new(left, top) * scale;
                        let max = bounds.min + Vec2::new(right, bottom) * scale;
                        if right > left && bottom > top {
                            painter.rect_filled(
                                Rect::from_min_max(min, max),
                                0,
                                accent.gamma_multiply(0.24),
                            );
                        }
                    }
                }
                let caret: usize = range.primary.index.into();
                if let Some(line) =
                    canvas_edit_line_index(lines, range.primary).map(|index| &lines[index])
                {
                    let x = canvas_edit_line_x(line, caret);
                    let top = bounds.min + Vec2::new(x, line.y as f32) * scale;
                    painter.line_segment(
                        [top, top + Vec2::Y * (line.height as f32 * scale).max(3.0)],
                        Stroke::new(1.0, accent),
                    );
                } else {
                    let corner = bounds.min + Vec2::splat(frame.padding_mm as f32 * scale);
                    painter
                        .line_segment([corner, corner + Vec2::Y * 12.0], Stroke::new(1.0, accent));
                }
            }
            if output.response.changed() || pressed {
                ui.ctx().request_repaint();
            }
        }
        self.gpu_cache.set_text_draft(frame, &edit.text);
        if ui.input(|input| {
            input.events.iter().any(|event| {
                matches!(
                    event, egui::Event::Key { key: egui::Key::Enter, pressed: true, modifiers, .. }
                        if modifiers.command || modifiers.ctrl || modifiers.mac_cmd
                )
            })
        }) {
            self.finish_canvas_text_edit();
        }
    }

    fn open_story_editor(&mut self, id: String) {
        if self.linked_edit.is_some() {
            self.session.status_message = "Wait for the linked story to finish reflowing.".into();
            return;
        }
        let text = self.session.active_spread().and_then(|spread| {
            spread.elements.iter().find_map(|element| match element {
                CanvasElement::Text(frame) if frame.id == id => Some(frame.text.clone()),
                _ => None,
            })
        });
        if let Some(text) = text {
            self.inline_edit_id = Some(id);
            self.inline_text_buf = text;
            self.session.modal = Some(ModalDialog::StoryEditor);
        }
    }

    fn start_text_fit(&mut self, ctx: &egui::Context, id: &str, mode: TextFit) {
        if self.text_fit.is_some() {
            return;
        }
        self.finish_canvas_text_edit();
        let request = match self.session.prepare_text_fit(id) {
            Ok(request) => request,
            Err(error) => {
                self.session.status_message = error;
                return;
            }
        };
        let (send, result) = std::sync::mpsc::sync_channel(1);
        let ctx = ctx.clone();
        match std::thread::Builder::new()
            .name("recto-text-fit".into())
            .spawn(move || {
                let _ = send.send(request.solve(mode));
                ctx.request_repaint();
            }) {
            Ok(_) => {
                self.text_fit = Some(PendingTextFit {
                    revision: self.session.canvas_revision,
                    spread: self.session.state.active_spread_index,
                    font_generation: self.session.fonts.generation(),
                    result,
                });
                self.session.status_message = "Measuring composed text…".into();
            }
            Err(error) => {
                self.session.status_message = format!("Could not start text fitting: {error}")
            }
        }
    }

    fn start_font_import(&mut self, ctx: &egui::Context, path: std::path::PathBuf) {
        let (send, result) = std::sync::mpsc::sync_channel(1);
        let ctx = ctx.clone();
        match std::thread::Builder::new()
            .name("recto-font-import".into())
            .spawn(move || {
                let _ = send.send(ImportedFont::read(&path));
                ctx.request_repaint();
            }) {
            Ok(_) => {
                self.font_import = Some(PendingFontImport {
                    document: self.session.document_generation,
                    result,
                });
                self.session.status_message = "Reading font…".into();
            }
            Err(error) => {
                self.session.status_message = format!("Could not start font import: {error}")
            }
        }
    }

    fn finish_font_import(&mut self) {
        let Some(pending) = &self.font_import else {
            return;
        };
        if pending.document != self.session.document_generation {
            self.font_import = None;
            return;
        }
        if self.canvas_text_edit.is_some()
            || self.linked_edit.is_some()
            || self.drag_move.is_some()
            || self.drag_resize.is_some()
            || self.pending_control_edit.is_some()
        {
            return;
        }
        let result = match pending.result.try_recv() {
            Ok(result) => result,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                Err("The font import worker stopped.".into())
            }
        };
        self.font_import = None;
        match result {
            Ok(font) => self.session.add_document_font(font),
            Err(error) => self.session.status_message = format!("Could not import font: {error}"),
        }
    }

    fn finish_text_fit(&mut self) {
        let Some(pending) = self.text_fit.as_ref() else {
            return;
        };
        let result = match pending.result.try_recv() {
            Ok(result) => result,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                Err("The text fitting worker stopped.".into())
            }
        };
        let pending = self.text_fit.take().expect("checked pending fit");
        if pending.revision != self.session.canvas_revision
            || pending.spread != self.session.state.active_spread_index
            || pending.font_generation != self.session.fonts.generation()
            || self.pending_control_edit.is_some()
            || self.drag_move.is_some()
            || self.drag_resize.is_some()
            || self.canvas_text_edit.is_some()
            || self.linked_edit.is_some()
        {
            self.session.status_message =
                "Text fitting canceled because the document changed.".into();
            return;
        }
        match result {
            Ok(result) => {
                if let Some(id) = self.session.apply_text_fit(result) {
                    self.gpu_cache.finish_frame_text_change(&self.session, &id);
                }
            }
            Err(error) => self.session.status_message = error,
        }
    }

    fn commit_control_edit(&mut self, message: &'static str) {
        if message == "Updated footnote style." {
            self.session.commit_footnote_style();
        } else if matches!(
            message,
            "Updated output ink settings." | "Updated document setup."
        ) {
            self.session.commit_mutation(message);
        } else if matches!(message, "Updated typography." | "Updated text frame.") {
            self.session.commit_frame_typography(message);
            if let Some(id) = self.session.first_selected_id() {
                self.gpu_cache.finish_frame_text_change(&self.session, id);
            }
        } else if message == "Updated opacity." {
            self.session.commit_frame_opacity();
            self.gpu_cache.finish_frame_geometry_edit(&self.session);
        } else if matches!(message, "Updated geometry." | "Updated image fit.") {
            self.session.commit_frame_geometry(message);
            self.gpu_cache.finish_frame_geometry_edit(&self.session);
        } else {
            self.session.commit_active_spread(message);
        }
    }

    fn record_control_edit(&mut self, ui: &egui::Ui, message: &'static str) {
        if ui.input(|input| input.pointer.primary_down()) {
            self.session.dirty = true;
            // Paper guides follow their live values. Defer document-wide layout
            // and preflight invalidation until the user finishes the edit.
            self.pending_control_edit = Some(message);
        } else {
            self.commit_control_edit(message);
        }
    }

    fn reveal_on_canvas(&mut self, spread: usize, element: Option<String>) {
        if spread >= self.session.state.spreads.len() {
            return;
        }
        self.open_spread(spread);
        self.show_spread_overview = false;
        let selected = element.as_deref().filter(|id| {
            self.session.active_frame(id).is_some_and(|frame| {
                crate::canvas::element_is_selectable(frame, &self.session.state.layers)
            })
        });
        self.session.select_single(selected);
        self.reveal_frame = element.map(|id| (self.session.document_generation, spread, id));
    }

    fn open_spread(&mut self, index: usize) {
        if index == self.session.state.active_spread_index {
            return;
        }
        self.finish_canvas_text_edit();
        self.session.state.active_spread_index = index;
        self.session.pan_px = [0.0; 2];
        self.session.select_single(None);
        self.session.active_guides.clear();
    }

    fn toggle_spread_overview(&mut self) {
        self.finish_canvas_text_edit();
        self.show_spread_overview = !self.show_spread_overview;
        self.reveal_overview_spread = self.show_spread_overview;
    }

    fn render_spread_overview(&mut self, ui: &mut egui::Ui) {
        let total_pages: usize = self
            .session
            .state
            .spreads
            .iter()
            .map(|s| s.pages.len())
            .sum();
        ui.horizontal_wrapped(|ui| {
            ui.label(
                egui::RichText::new(format!(
                    "All Spreads  •  {} spread(s) · {} page(s)",
                    self.session.state.spreads.len(),
                    total_pages
                ))
                .strong()
                .size(12.5),
            );
            ui.separator();
            if ui.button("+ Blank Page").clicked() {
                self.session.add_page();
            }
            if ui.button("+ Duplicate Spread").clicked() {
                if let Err(e) = self.session.duplicate_active_spread() {
                    self.session.status_message = e;
                }
            }
            if ui.button("Move earlier").clicked() {
                let _ = self.session.move_active_spread(-1);
            }
            if ui.button("Move later").clicked() {
                let _ = self.session.move_active_spread(1);
            }
            if ui
                .add_enabled(
                    self.session.state.spreads.len() > 1,
                    egui::Button::new("Delete Spread"),
                )
                .clicked()
            {
                if let Err(e) = self.session.delete_active_spread() {
                    self.session.status_message = e;
                }
            }
            ui.menu_button("+ Template Spread", |ui| {
                for tpl in self.session.templates() {
                    if ui.button(tpl.name).clicked() {
                        if let Err(e) = self.session.insert_template_spread(tpl.id) {
                            self.session.status_message = e;
                        }
                        ui.close();
                    }
                }
            });
        });
        ui.separator();

        let count = self.session.state.spreads.len();
        let mut selected = None;
        let gap = 14.0;
        let columns = ((ui.available_width() / 172.0).floor() as usize).clamp(1, 10);
        let tile_width = ((ui.available_width() - 22.0) / columns as f32 - gap).clamp(90.0, 250.0);
        let viewport_height = ui.available_height().min(ui.clip_rect().height()).max(0.0);
        let pixels_per_point = ui.ctx().pixels_per_point();
        let layout = (
            self.session.document_generation,
            tile_width.to_bits(),
            pixels_per_point.to_bits(),
        );
        if self.overview_previews.layout.replace(layout) != Some(layout) {
            self.overview_previews.tiles.clear();
        }
        let hidden_layers = self
            .session
            .state
            .layers
            .iter()
            .filter(|layer| !layer.visible)
            .map(|layer| &layer.id);
        if !self
            .overview_previews
            .hidden_layers
            .iter()
            .eq(hidden_layers.clone())
        {
            self.overview_previews.hidden_layers = hidden_layers.cloned().collect();
            self.overview_previews.tiles.clear();
        }
        let mut visible_tiles = 0..0;
        let tile_height = 136.0;
        let row_count = count.div_ceil(columns);
        let mut scroll = egui::ScrollArea::vertical()
            .id_salt("spread_overview")
            .max_height(viewport_height);
        if std::mem::take(&mut self.reveal_overview_spread) && count > 0 {
            let spacing = ui.spacing().item_spacing.y;
            let stride = tile_height + spacing;
            let row = self.session.state.active_spread_index.min(count - 1) / columns;
            let centered = row as f32 * stride - (viewport_height - tile_height) * 0.5;
            let max_offset = (row_count as f32 * stride - spacing - viewport_height).max(0.0);
            scroll = scroll.vertical_scroll_offset(centered.clamp(0.0, max_offset));
        }
        const PREVIEW_ELEMENTS_PER_FRAME: usize = 512;
        let mut preview_elements = 0usize;
        let mut previews_deferred = false;
        scroll.show_rows(ui, tile_height, row_count, |ui, rows| {
            visible_tiles = rows.start * columns..(rows.end * columns).min(count);
            for row in rows {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    for index in row * columns..((row + 1) * columns).min(count) {
                        let spread = &self.session.state.spreads[index];
                        let (tile, response) = ui.allocate_exact_size(
                            Vec2::new(tile_width, tile_height),
                            Sense::click(),
                        );
                        let active = index == self.session.state.active_spread_index;
                        let colors = ui.visuals();
                        let painter = ui.painter_at(tile);
                        if active || response.hovered() {
                            painter.rect_filled(tile, 6, colors.selection.bg_fill);
                        }
                        if active {
                            painter.rect_stroke(
                                tile,
                                6,
                                Stroke::new(1.5, colors.selection.stroke.color),
                                StrokeKind::Inside,
                            );
                        }
                        let geometry =
                            crate::canvas::SpreadGeometry::for_spread(&self.session.state, spread);
                        let scale = ((tile_width - 18.0) / geometry.spread_width_mm as f32)
                            .min(98.0 / geometry.spread_height_mm as f32);
                        let page_size = Vec2::new(
                            geometry.spread_width_mm as f32 * scale,
                            geometry.spread_height_mm as f32 * scale,
                        );
                        let page =
                            Rect::from_center_size(tile.center() - Vec2::new(0.0, 11.0), page_size);
                        painter.rect_filled(
                            page.translate(Vec2::new(2.0, 2.0)),
                            1,
                            Color32::from_black_alpha(70),
                        );
                        painter.rect_filled(page, 0, Color32::WHITE);
                        let geometry = (self.session.state.settings.width_mm, page_size, scale);
                        let changing = active && self.pending_control_edit.is_some();
                        let needs_preview =
                            self.overview_previews
                                .tiles
                                .get(&index)
                                .is_none_or(|cached| {
                                    cached.geometry != geometry
                                        || (!changing && !cached.matches(spread, geometry))
                                });
                        // Keep scrolling and selection responsive while a new
                        // viewport fills in. Always make progress on at least
                        // one preview, even when a single spread is very dense.
                        let cost = spread.elements.len().max(1);
                        let can_build = active
                            || preview_elements == 0
                            || preview_elements.saturating_add(cost) <= PREVIEW_ELEMENTS_PER_FRAME;
                        if needs_preview && can_build {
                            preview_elements = preview_elements.saturating_add(cost);
                            let local_page = Rect::from_min_size(Pos2::ZERO, page_size);
                            let layer = egui::LayerId::new(
                                egui::Order::Background,
                                egui::Id::unique(("spread_overview_preview", index)),
                            );
                            let ctx = painter.ctx();
                            let recorder = egui::Painter::new(ctx.clone(), layer, local_page);
                            paint_overview_preview(
                                &recorder,
                                spread,
                                self.session.state.settings.width_mm,
                                local_page,
                                scale,
                                &self.overview_previews.hidden_layers,
                            );
                            let meshes = record_canvas_meshes(ctx, layer, pixels_per_point);
                            let mesh_bytes = meshes.iter().map(CachedMesh::bytes_used).sum();
                            self.overview_previews.tiles.insert(
                                index,
                                OverviewTile {
                                    elements: spread.elements.clone(),
                                    page_ids: spread
                                        .pages
                                        .iter()
                                        .map(|page| page.id.clone())
                                        .collect(),
                                    geometry,
                                    meshes,
                                    mesh_bytes,
                                },
                            );
                        } else if needs_preview {
                            previews_deferred = true;
                        }
                        if let Some(preview) =
                            self.overview_previews.tiles.get(&index).filter(|preview| {
                                preview.geometry == geometry
                                    && (changing || preview.matches(spread, geometry))
                            })
                        {
                            paint_cached_meshes(
                                &painter,
                                page,
                                &preview.meshes,
                                page.min.to_vec2(),
                            );
                        }
                        if spread.pages.len() == 2 {
                            painter.vline(
                                page.center().x,
                                page.y_range(),
                                Stroke::new(1.0, Color32::from_gray(170)),
                            );
                        }
                        if spread.master_spread_id.is_some() {
                            let badge = Rect::from_min_size(
                                page.left_top() + Vec2::new(3.0, 3.0),
                                Vec2::new(13.0, 12.0),
                            );
                            painter.rect_filled(badge, 2, colors.selection.bg_fill);
                            painter.text(
                                badge.center(),
                                Align2::CENTER_CENTER,
                                "M",
                                FontId::proportional(8.5),
                                colors.text_color(),
                            );
                        }
                        painter.text(
                            Pos2::new(tile.center().x, tile.bottom() - 5.0),
                            Align2::CENTER_BOTTOM,
                            spread_label(index, spread),
                            FontId::proportional(11.0),
                            colors.text_color(),
                        );
                        if response.on_hover_text("Click to open spread").clicked() {
                            selected = Some(index);
                        }
                    }
                });
            }
        });
        self.overview_previews
            .retain_visible_and_nearby(visible_tiles, columns);
        if let Some(index) = selected {
            self.open_spread(index);
            self.show_spread_overview = false;
        } else if previews_deferred {
            ui.ctx().request_repaint();
        }
    }

    fn render_center_canvas(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        let panel_frame = Frame::NONE.fill(ui.visuals().faint_bg_color);
        egui::CentralPanel::default()
            .frame(panel_frame)
            .show(ui, |ui| {
                let (bar, _) =
                    ui.allocate_exact_size(Vec2::new(ui.available_width(), 28.0), Sense::hover());
                let button = Rect::from_min_size(
                    Pos2::new((bar.right() - 110.0).max(bar.left()), bar.top() + 3.0),
                    Vec2::new(104.0, 22.0),
                );
                let mut controls = ui.new_child(
                    egui::UiBuilder::new()
                        .id_salt("canvas_controls")
                        .max_rect(bar),
                );
                let preview_message = if self.session.pdf_proof_mode {
                    self.gpu_cache.proof_message(&self.session)
                } else {
                    self.gpu_cache
                        .preparing_text()
                        .then_some("Preparing page text…")
                };
                if let Some(message) = preview_message.filter(|_| !self.show_spread_overview) {
                    let status = Rect::from_min_max(
                        bar.min + Vec2::new(10.0, 0.0),
                        Pos2::new(button.left() - 6.0, bar.bottom()),
                    );
                    ui.painter().with_clip_rect(status).text(
                        Pos2::new(bar.left() + 10.0, bar.center().y),
                        Align2::LEFT_CENTER,
                        message,
                        FontId::proportional(11.0),
                        ui.visuals().weak_text_color(),
                    );
                }
                let label = if self.show_spread_overview {
                    "Back to spread"
                } else {
                    "All spreads"
                };
                if controls.put(button, egui::Button::new(label)).clicked() {
                    self.toggle_spread_overview();
                }
                if self.show_spread_overview {
                    self.render_spread_overview(ui);
                    return;
                }
                let rect = ui.available_rect_before_wrap();
                let content_rect = canvas_content_rect(rect);
                ui.allocate_rect(rect, Sense::hover());
                let resp = ui.interact(
                    content_rect,
                    ui.scope_id().with("spread_content"),
                    Sense::click_and_drag(),
                );

                if self.session.active_spread().is_none() {
                    ui.centered_and_justified(|ui| ui.label("No active spread"));
                    return;
                }

                let page_width_mm = self.session.state.settings.width_mm;
                let mouse_pos = ctx.input(|i| i.pointer.hover_pos());
                if resp.hovered() {
                    let (scroll, zoom_delta, horizontal) =
                        ctx.input(|i| (i.smooth_scroll_delta, i.zoom_delta(), i.modifiers.shift));
                    if (zoom_delta - 1.0).abs() > 1e-3 {
                        let anchor = mouse_pos.map_or_else(
                            || Vec2::from(self.session.pan_px),
                            |pointer| pointer - content_rect.center(),
                        );
                        zoom_canvas_at(&mut self.session, zoom_delta, anchor);
                    } else if horizontal && scroll.x == 0.0 {
                        self.session.pan_px[0] += scroll.y;
                    } else {
                        self.session.pan_px[0] += scroll.x;
                        self.session.pan_px[1] += scroll.y;
                    }
                }

                let spread = self.session.active_spread().expect("active spread");
                let (geom, px_per_mm, mut origin) = spread_transform(
                    rect,
                    &self.session.state,
                    spread,
                    self.session.zoom,
                    self.session.pan_px,
                );
                if let Some((document, index, id)) = self.reveal_frame.take() {
                    if document == self.session.document_generation
                        && index == self.session.state.active_spread_index
                    {
                        if let Some(frame) = self.session.frame_in(spread, &id).filter(|frame| {
                            crate::canvas::element_is_visible(frame, &self.session.state.layers)
                        }) {
                            let x =
                                frame.x() + page_offset_mm(spread, page_width_mm, frame.page_id());
                            let center = origin
                                + Vec2::new(
                                    (geom.pasteboard_margin_mm + x + frame.width() * 0.5) as f32,
                                    (geom.pasteboard_margin_mm + frame.y() + frame.height() * 0.5)
                                        as f32,
                                ) * px_per_mm;
                            if center.x.is_finite()
                                && center.y.is_finite()
                                && !content_rect.shrink(16.0).contains(center)
                            {
                                let delta = content_rect.center() - center;
                                self.session.pan_px[0] += delta.x;
                                self.session.pan_px[1] += delta.y;
                                origin += delta;
                            }
                        }
                    }
                }
                let mm_to_pos = |xmm: f64, ymm: f64| -> Pos2 {
                    Pos2::new(
                        origin.x + (geom.pasteboard_margin_mm + xmm) as f32 * px_per_mm,
                        origin.y + (geom.pasteboard_margin_mm + ymm) as f32 * px_per_mm,
                    )
                };
                let pos_to_mm = |p: Pos2| -> (f64, f64) {
                    (
                        f64::from(p.x - origin.x) / f64::from(px_per_mm)
                            - geom.pasteboard_margin_mm,
                        f64::from(p.y - origin.y) / f64::from(px_per_mm)
                            - geom.pasteboard_margin_mm,
                    )
                };

                // Keep the resize cursor steady, even when the pointer leaves the handle.
                if let Some(resize) = &self.drag_resize {
                    ctx.set_cursor_icon(resize.handle.cursor());
                } else if self.drag_move.is_none()
                    && self.pan_drag_position.is_none()
                    && matches!(self.session.tool, ToolMode::Select | ToolMode::DirectSelect)
                {
                    if let Some(mp) = mouse_pos.filter(|pos| content_rect.contains(*pos)) {
                        if let Some((_, handle)) =
                            hit_test_active_resize_handle(&self.session, mp, &mm_to_pos)
                        {
                            ctx.set_cursor_icon(handle.cursor());
                        }
                    }
                }

                // egui can discard a drag if the release arrives before it
                // has observed a frame with the pointer beyond the click threshold.
                let quick_drag = if matches!(
                    self.session.tool,
                    ToolMode::Select | ToolMode::DirectSelect | ToolMode::Hand
                ) && self.canvas_text_edit.is_none()
                    && self.session.modal.is_none()
                    && self.drag_move.is_none()
                    && self.drag_resize.is_none()
                    && self.pan_drag_position.is_none()
                    && !resp.drag_started()
                {
                    let events = ctx.input(|input| {
                        input
                            .events
                            .iter()
                            .filter_map(|event| match *event {
                                egui::Event::PointerButton {
                                    pos,
                                    button: egui::PointerButton::Primary,
                                    pressed,
                                    modifiers,
                                } => Some((pos, pressed, modifiers.alt)),
                                _ => None,
                            })
                            .collect::<Vec<_>>()
                    });
                    let mut drag = None;
                    for (pos, pressed, alt) in events {
                        if pressed {
                            self.canvas_press = (content_rect.contains(pos)
                                && ctx.layer_id_at(pos) == Some(ui.layer_id()))
                            .then_some(pos);
                            drag = None;
                        } else if let Some(from) = self.canvas_press.take() {
                            if from.distance(pos) > 6.0 {
                                drag = Some((from, pos, alt));
                            }
                        }
                    }
                    if !ctx.input(|input| input.pointer.primary_down()) {
                        self.canvas_press = None;
                    }
                    drag
                } else {
                    self.canvas_press = None;
                    None
                };
                if resp.clicked() && quick_drag.is_none() {
                    if let Some(pos) = resp.interact_pointer_pos() {
                        let (mx, my) = pos_to_mm(pos);
                        match self.session.tool {
                            ToolMode::Zoom => {
                                let factor = if ctx.input(|input| input.modifiers.alt) {
                                    0.8
                                } else {
                                    1.25
                                };
                                zoom_canvas_at(
                                    &mut self.session,
                                    factor,
                                    pos - content_rect.center(),
                                );
                                ctx.request_repaint();
                            }
                            ToolMode::Pen => {
                                let _ = self.session.add_pen_path(mx, my);
                            }
                            ToolMode::Table => {
                                let _ = self.session.add_table_element(mx, my, 4, 3);
                            }
                            ToolMode::Equation => {
                                self.session.modal = Some(ModalDialog::EquationEditor);
                            }
                            ToolMode::Barcode => {
                                self.session.modal = Some(ModalDialog::BarcodeQr);
                            }
                            _ => {
                                let hit = self
                                    .session
                                    .active_spread()
                                    .and_then(|spread| {
                                        hit_test_selectable_element(
                                            spread,
                                            &self.session.state.layers,
                                            page_width_mm,
                                            mx,
                                            my,
                                        )
                                    })
                                    .map(|e| e.id().to_string());
                                if self.session.first_selected_id() != hit.as_deref()
                                    || self.session.selected_ids.len() > 1
                                {
                                    self.session.select_single(hit.as_deref());
                                    // The inspector and toolbar already painted this frame.
                                    ctx.request_repaint();
                                }
                            }
                        }
                    }
                }

                if resp.double_clicked()
                    && quick_drag.is_none()
                    && self.linked_edit.is_none()
                    && matches!(
                        self.session.tool,
                        ToolMode::Select | ToolMode::DirectSelect | ToolMode::Text
                    )
                {
                    if let Some(position) = resp.interact_pointer_pos() {
                        let (x, y) = pos_to_mm(position);
                        let hit = self.session.active_spread().and_then(|spread| {
                            hit_test_selectable_element(
                                spread,
                                &self.session.state.layers,
                                page_width_mm,
                                x,
                                y,
                            )
                        });
                        match hit {
                            Some(CanvasElement::Text(frame)) => {
                                let edit = CanvasTextEdit {
                                    id: frame.id.clone(),
                                    text: frame.text.clone(),
                                    focus: true,
                                    focus_click: Some(position),
                                    selection_anchor: None,
                                };
                                self.session.select_single(Some(&edit.id));
                                self.canvas_text_edit = Some(edit);
                            }
                            Some(CanvasElement::Image(frame))
                                if self.session.tool != ToolMode::Text =>
                            {
                                let id = frame.id.clone();
                                self.session.select_single(Some(&id));
                                self.choose_replacement_image(&id);
                                ctx.request_repaint();
                            }
                            _ => {}
                        }
                    }
                }

                if resp.drag_started() || quick_drag.is_some() {
                    let spread = self.session.active_spread().expect("active spread");
                    if let Some(pos) = quick_drag
                        .map(|(from, _, _)| from)
                        .or_else(|| ctx.input(|input| input.pointer.press_origin()))
                        .or_else(|| resp.interact_pointer_pos())
                    {
                        let (mx, my) = pos_to_mm(pos);
                        let pan = matches!(self.session.tool, ToolMode::Hand)
                            || ctx
                                .input(|i| i.pointer.middle_down() || i.key_down(egui::Key::Space));
                        if pan {
                            self.pan_drag_position = Some(pos);
                        } else if matches!(
                            self.session.tool,
                            ToolMode::Select | ToolMode::DirectSelect
                        ) {
                            if let Some((el, handle)) =
                                hit_test_active_resize_handle(&self.session, pos, &mm_to_pos)
                            {
                                self.drag_resize = Some(DragResizeOrigin {
                                    handle,
                                    start_pointer_mm: (mx, my),
                                    start_bounds_mm: (el.x(), el.y(), el.width(), el.height()),
                                    resized: false,
                                });
                                if self.session.selected_ids.len() > 1 {
                                    let id = el.id().to_owned();
                                    self.session.select_single(Some(&id));
                                }
                            } else if let Some(el) = hit_test_selectable_element(
                                spread,
                                &self.session.state.layers,
                                page_width_mm,
                                mx,
                                my,
                            ) {
                                let eid = el.id().to_string();
                                let ex = el.x();
                                let ey = el.y();
                                let movable =
                                    element_layout_editable(el, &self.session.state.layers);
                                if self.session.first_selected_id() != Some(&eid) {
                                    if movable {
                                        self.session.focus_selected_frame(&eid);
                                    } else if !self.session.selected_ids.contains(&eid) {
                                        self.session.select_single(Some(&eid));
                                    }
                                    ctx.request_repaint();
                                }
                                self.drag_move = movable.then(|| {
                                    DragMoveOrigin::new(&self.session, eid, (mx, my), (ex, ey))
                                });
                            }
                        } else if matches!(
                            self.session.tool,
                            ToolMode::Text
                                | ToolMode::Rectangle
                                | ToolMode::Ellipse
                                | ToolMode::Line
                        ) {
                            self.draw_start_mm = Some((mx, my));
                            self.draw_cur_mm = Some((mx, my));
                        }
                    }
                }

                if self
                    .drag_move
                    .as_ref()
                    .is_some_and(|drag| !drag.is_current(&self.session))
                {
                    self.drag_move = None;
                    self.session.active_guides.clear();
                }
                let frame_drag = self.drag_move.is_some() || self.drag_resize.is_some();
                // Windows can deliver the final pointer move and button release in one frame.
                let drag_position = quick_drag
                    .map(|(_, to, _)| to)
                    .or_else(|| resp.interact_pointer_pos());
                let drag_finished = resp.drag_stopped() || quick_drag.is_some();
                if let Some(previous) = self.pan_drag_position {
                    if let Some(pos) = drag_position {
                        let delta = pos - previous;
                        self.session.pan_px[0] += delta.x;
                        self.session.pan_px[1] += delta.y;
                        self.pan_drag_position = Some(pos);
                    }
                    if drag_finished || !resp.dragged() {
                        self.pan_drag_position = None;
                    }
                } else if resp.dragged() || (frame_drag && drag_finished) {
                    if let Some(ref mut dr) = self.drag_resize {
                        if let Some(pos) = drag_position {
                            let (mx, my) = pos_to_mm(pos);
                            let dx = mx - dr.start_pointer_mm.0;
                            let dy = my - dr.start_pointer_mm.1;
                            let (sx, sy, sw, sh) = dr.start_bounds_mm;
                            let mut nx = sx;
                            let mut ny = sy;
                            let mut nw = sw;
                            let mut nh = sh;
                            match dr.handle {
                                ResizeHandle::Nw => {
                                    nx = (sx + dx).min(sx + sw - 4.0);
                                    ny = (sy + dy).min(sy + sh - 4.0);
                                    nw = (sw - dx).max(4.0);
                                    nh = (sh - dy).max(4.0);
                                }
                                ResizeHandle::N => {
                                    ny = (sy + dy).min(sy + sh - 4.0);
                                    nh = (sh - dy).max(4.0);
                                }
                                ResizeHandle::Ne => {
                                    ny = (sy + dy).min(sy + sh - 4.0);
                                    nw = (sw + dx).max(4.0);
                                    nh = (sh - dy).max(4.0);
                                }
                                ResizeHandle::E => {
                                    nw = (sw + dx).max(4.0);
                                }
                                ResizeHandle::Se => {
                                    nw = (sw + dx).max(4.0);
                                    nh = (sh + dy).max(4.0);
                                }
                                ResizeHandle::S => {
                                    nh = (sh + dy).max(4.0);
                                }
                                ResizeHandle::Sw => {
                                    nx = (sx + dx).min(sx + sw - 4.0);
                                    nw = (sw - dx).max(4.0);
                                    nh = (sh + dy).max(4.0);
                                }
                                ResizeHandle::W => {
                                    nx = (sx + dx).min(sx + sw - 4.0);
                                    nw = (sw - dx).max(4.0);
                                }
                            }
                            dr.resized |= self.session.resize_selected_live_mm(nx, ny, nw, nh);
                        }
                    } else if let Some(ref mut dm) = self.drag_move {
                        if let Some(pos) = drag_position {
                            let (mx, my) = pos_to_mm(pos);
                            let target_x = dm.start_elem_mm.0 + (mx - dm.start_pointer_mm.0);
                            let target_y = dm.start_elem_mm.1 + (my - dm.start_pointer_mm.1);
                            let snap = !quick_drag
                                .map_or_else(|| ctx.input(|i| i.modifiers.alt), |(_, _, alt)| alt);
                            if let Some(position) =
                                self.session.preview_frame_move(target_x, target_y, snap)
                            {
                                dm.position_mm = position;
                            }
                        }
                    } else if self.draw_start_mm.is_some() {
                        if let Some(pos) = resp.interact_pointer_pos() {
                            self.draw_cur_mm = Some(pos_to_mm(pos));
                        }
                    }
                }

                if drag_finished {
                    self.draw_cur_mm = None;
                    if let Some(dr) = self.drag_resize.take() {
                        if dr.resized {
                            self.session
                                .commit_frame_geometry("Resized selected frame.");
                            self.gpu_cache.finish_frame_geometry_edit(&self.session);
                        }
                    } else if let Some(dm) = self.drag_move.take() {
                        if dm.translation().is_some()
                            && self.session.update_live_frame_position(
                                dm.position_mm.0,
                                dm.position_mm.1,
                                false,
                            ) == Some(true)
                        {
                            self.session.commit_frame_move("Moved selected frame.");
                            self.gpu_cache.finish_frame_move(&self.session);
                        }
                        self.session.active_guides.clear();
                    } else if let (Some((sx, sy)), Some(pos)) =
                        (self.draw_start_mm.take(), resp.interact_pointer_pos())
                    {
                        let (ex, ey) = pos_to_mm(pos);
                        let x = sx.min(ex);
                        let y = sy.min(ey);
                        let w = (ex - sx).abs().max(24.0);
                        let h = (ey - sy).abs().max(16.0);
                        match self.session.tool {
                            ToolMode::Text => {
                                let _ = self.session.add_text_frame(x, y, w, h, "New text frame");
                            }
                            ToolMode::Rectangle => {
                                let fill = self.session.fill_color_swatch.clone();
                                let _ = self.session.add_shape_element("rect", x, y, w, h, &fill);
                            }
                            ToolMode::Ellipse => {
                                let fill = self.session.fill_color_swatch.clone();
                                let _ =
                                    self.session.add_shape_element("ellipse", x, y, w, h, &fill);
                            }
                            ToolMode::Line => {
                                let _ = self.session.add_shape_element(
                                    "line",
                                    x,
                                    y,
                                    w,
                                    2.0,
                                    "transparent",
                                );
                            }
                            _ => {}
                        }
                        self.session.tool = ToolMode::Select;
                    }
                }

                let painter = ui.painter_at(rect);
                let spread = self.session.active_spread().expect("active spread");
                paint_spread_gpu(
                    &painter,
                    rect,
                    &self.session,
                    &mut self.gpu_cache,
                    spread,
                    mouse_pos,
                    if let Some(translation) = self
                        .drag_move
                        .as_ref()
                        .and_then(DragMoveOrigin::translation)
                    {
                        CanvasMotion::Move(translation)
                    } else if self.drag_resize.as_ref().is_some_and(|drag| drag.resized)
                        || matches!(
                            self.pending_control_edit,
                            Some(
                                "Updated geometry." | "Updated typography." | "Updated text frame."
                            )
                        )
                    {
                        CanvasMotion::LayoutPreview
                    } else if self.canvas_text_edit.is_some()
                        || matches!(
                            self.pending_control_edit,
                            Some("Updated opacity." | "Updated image fit.")
                        )
                    {
                        CanvasMotion::Edit
                    } else {
                        CanvasMotion::Idle
                    },
                );

                self.render_canvas_text_edit(ui, &mm_to_pos, px_per_mm);

                // Live marquee preview while dragging out a new frame
                let accent = ui.visuals().selection.stroke.color;
                if let (Some((sx, sy)), Some((cx, cy))) = (self.draw_start_mm, self.draw_cur_mm) {
                    let p0 = mm_to_pos(sx.min(cx), sy.min(cy));
                    let p1 = mm_to_pos(sx.max(cx), sy.max(cy));
                    let mrect = Rect::from_min_max(p0, p1);
                    painter.rect_filled(mrect, CornerRadius::ZERO, accent.gamma_multiply(0.12));
                    painter.rect_stroke(
                        mrect,
                        CornerRadius::ZERO,
                        Stroke::new(1.2, accent),
                        StrokeKind::Outside,
                    );
                }

                // Coordinate readout pill during active drag/resize
                if self.drag_move.is_some() || self.drag_resize.is_some() {
                    if let Some(el) = self.session.selected_frame() {
                        let (x, y) = self.displayed_frame_position(el);
                        let txt = format!(
                            "X {:.1}  Y {:.1}  W {:.1}  H {:.1} mm",
                            x,
                            y,
                            el.width(),
                            el.height()
                        );
                        let badge = Rect::from_min_size(
                            Pos2::new(rect.min.x + 28.0, rect.max.y - 34.0),
                            Vec2::new(220.0, 22.0),
                        );
                        painter.rect_filled(badge, CornerRadius::same(4), ui.visuals().panel_fill);
                        painter.rect_stroke(
                            badge,
                            CornerRadius::same(4),
                            Stroke::new(1.0, accent),
                            StrokeKind::Inside,
                        );
                        painter.text(
                            badge.center(),
                            Align2::CENTER_CENTER,
                            txt,
                            FontId::proportional(11.0),
                            ui.visuals().text_color(),
                        );
                    }
                }
            });
    }

    fn render_modals(&mut self, ctx: &egui::Context) {
        let Some(modal) = self.session.modal else {
            return;
        };
        let mut open = true;
        match modal {
            ModalDialog::FindChange => {
                egui::Window::new("Find / Change")
                    .open(&mut open)
                    .show(ctx, |ui| {
                        ui.horizontal(|ui| {
                            ui.label("Find:");
                            ui.text_edit_singleline(&mut self.session.find_query);
                        });
                        ui.horizontal(|ui| {
                            ui.label("Change to:");
                            ui.text_edit_singleline(&mut self.session.replace_text);
                        });
                        ui.checkbox(&mut self.session.find_case_sensitive, "Case sensitive");
                        if ui.button("Replace All").clicked() {
                            let q = self.session.find_query.clone();
                            let r = self.session.replace_text.clone();
                            let c = self.session.find_case_sensitive;
                            self.session.find_and_replace(&q, &r, c);
                        }
                    });
            }
            ModalDialog::QuickApply => {
                egui::Window::new("Quick Apply")
                    .open(&mut open)
                    .show(ctx, |ui| {
                        ui.text_edit_singleline(&mut self.session.quick_apply_filter);
                        let filt = self.session.quick_apply_filter.to_ascii_lowercase();
                        let style_ids: Vec<(String, String)> = self
                            .session
                            .state
                            .paragraph_styles
                            .iter()
                            .filter(|s| {
                                filt.is_empty() || s.name.to_ascii_lowercase().contains(&filt)
                            })
                            .map(|s| (s.id.clone(), s.name.clone()))
                            .collect();
                        for (sid, sname) in style_ids {
                            if ui.button(format!("Paragraph Style: {sname}")).clicked() {
                                if let Some(eid) =
                                    self.session.first_selected_id().map(str::to_string)
                                {
                                    self.apply_properties_paragraph_style(&eid, Some(sid));
                                }
                            }
                        }
                    });
            }
            ModalDialog::NewProject => {
                egui::Window::new("New Publication")
                    .open(&mut open)
                    .show(ctx, |ui| {
                        ui.text_edit_singleline(&mut self.session.new_title);
                        ui.checkbox(&mut self.session.new_facing, "Facing Pages");
                        ui.horizontal(|ui| {
                            for (label, p) in [
                                ("Trade 6×9", PagePreset::BookTrade6x9),
                                ("A4", PagePreset::A4),
                                ("US Letter", PagePreset::UsLetter),
                                ("Zine A5", PagePreset::ZineA5),
                            ] {
                                ui.selectable_value(&mut self.session.new_preset, p, label);
                            }
                        });
                        if ui
                            .add_enabled(
                                self.linked_edit.is_none(),
                                egui::Button::new("Create Document"),
                            )
                            .clicked()
                        {
                            let t = self.session.new_title.clone();
                            let p = self.session.new_preset.clone();
                            let f = self.session.new_facing;
                            self.session.new_publication(&t, p, f);
                            self.session.modal = None;
                        }
                    });
            }
            ModalDialog::StoryEditor => {
                egui::Window::new("Story Editor")
                    .open(&mut open)
                    .show(ctx, |ui| {
                        ui.add(
                            egui::TextEdit::multiline(&mut self.inline_text_buf).desired_rows(12),
                        );
                        if ui.button("Apply Story Changes").clicked() {
                            let id = self
                                .inline_edit_id
                                .take()
                                .or_else(|| self.session.first_selected_id().map(str::to_string));
                            self.session.modal = None;
                            if let Some(id) = id {
                                let buf = self.inline_text_buf.clone();
                                self.apply_text_edit(&id, &buf);
                            }
                        }
                    });
            }
            ModalDialog::CoverSpine => {
                egui::Window::new("Cover Wrap & Spine Calculator")
                    .open(&mut open)
                    .show(ctx, |ui| {
                        let mut chg = false;
                        chg |= ui
                            .add(
                                egui::DragValue::new(&mut self.session.cover_pages)
                                    .prefix("Pages: ")
                                    .range(24..=1200),
                            )
                            .changed();
                        chg |= ui
                            .add(
                                egui::DragValue::new(&mut self.session.cover_caliper_mm)
                                    .speed(0.005)
                                    .prefix("Caliper mm: ")
                                    .range(0.05..=0.35),
                            )
                            .changed();
                        if chg {
                            self.session.cover_spine_mm = self.session.cover_pages as f64 / 2.0
                                * self.session.cover_caliper_mm;
                        }
                        ui.strong(format!(
                            "Spine Width: {:.2} mm",
                            self.session.cover_spine_mm
                        ));
                        ui.add_space(4.0);
                        if ui.button("Export Full Wrap Cover PDF…").clicked() {
                            if let Some(p) =
                                FileDialog::new().add_filter("PDF", &["pdf"]).save_file()
                            {
                                if let Err(e) = self.session.export_cover_wrap_pdf_path(&p) {
                                    self.session.status_message = e;
                                }
                            }
                        }
                    });
            }
            ModalDialog::BookletImposition => {
                egui::Window::new("Booklet Imposition Planner")
                    .open(&mut open)
                    .show(ctx, |ui| {
                        let pages: u32 = self
                            .session
                            .state
                            .spreads
                            .iter()
                            .map(|s| s.pages.len() as u32)
                            .sum();
                        let mut recalc = false;
                        ui.horizontal(|ui| {
                            ui.label("Mode:");
                            for (lbl, mode_idx) in
                                [("Saddle-Stitch", 0), ("2-Up", 1), ("Mini-Zine", 3)]
                            {
                                if ui
                                    .selectable_label(self.session.imposition_mode == mode_idx, lbl)
                                    .clicked()
                                {
                                    self.session.imposition_mode = mode_idx;
                                    recalc = true;
                                }
                            }
                        });
                        ui.horizontal(|ui| {
                            ui.label("Signature Size:");
                            recalc |= ui
                                .add(
                                    egui::DragValue::new(&mut self.session.imposition_sig)
                                        .range(4..=64),
                                )
                                .changed();
                        });
                        if recalc {
                            self.session.imposition_plan = plan_imposition(
                                pages,
                                self.session.imposition_mode,
                                self.session.imposition_sig,
                            );
                        }
                        if let Some(ref plan) = self.session.imposition_plan {
                            ui.label(format!(
                                "Blank pad pages: {}, sheets: {}",
                                plan.padded.saturating_sub(plan.pages),
                                plan.sheets
                            ));
                        }
                        ui.add_space(4.0);
                        if ui.button("Export Imposed Booklet PDF…").clicked() {
                            let mode = match self.session.imposition_mode {
                                0 => "saddle-stitch",
                                3 => "mini-zine",
                                _ => "2up",
                            };
                            if let Some(p) =
                                FileDialog::new().add_filter("PDF", &["pdf"]).save_file()
                            {
                                self.start_booklet_export(ui.ctx(), p, mode);
                            }
                        }
                    });
            }
            ModalDialog::EquationEditor => {
                egui::Window::new("LaTeX Equation")
                    .open(&mut open)
                    .show(ctx, |ui| {
                        ui.text_edit_multiline(&mut self.session.equation_latex);
                        if ui.button("Insert SVG Equation").clicked() {
                            let lx = self.session.equation_latex.clone();
                            match self.session.insert_equation_element(&lx, 24.0, 28.0) {
                                Ok(_) => self.session.modal = None,
                                Err(e) => self.session.status_message = e,
                            }
                        }
                    });
            }
            ModalDialog::BarcodeQr => {
                egui::Window::new("Barcode & QR Generator")
                    .open(&mut open)
                    .show(ctx, |ui| {
                        ui.checkbox(
                            &mut self.session.barcode_is_qr,
                            "QR Code (instead of EAN-13/ISBN)",
                        );
                        ui.text_edit_singleline(&mut self.session.barcode_value);
                        if ui.button("Insert Artwork").clicked() {
                            let val = self.session.barcode_value.clone();
                            let qr = self.session.barcode_is_qr;
                            match self.session.insert_barcode_element(&val, qr, 24.0, 24.0) {
                                Ok(_) => self.session.modal = None,
                                Err(e) => self.session.status_message = e,
                            }
                        }
                    });
            }
            ModalDialog::Appearance => {
                egui::Window::new("Studio Appearance")
                    .open(&mut open)
                    .show(ctx, |ui| {
                        ui.label("Theme:");
                        ui.horizontal(|ui| {
                            for (lbl, th) in [
                                ("Dark", Theme::Dark),
                                ("Light", Theme::Light),
                                ("Midnight", Theme::Midnight),
                                ("OLED", Theme::Oled),
                            ] {
                                if ui
                                    .selectable_label(self.session.appearance.theme == th, lbl)
                                    .clicked()
                                {
                                    self.session.appearance.theme = th;
                                    self.session.theme_dirty = true;
                                }
                            }
                        });
                        ui.label("Buttons");
                        ui.horizontal(|ui| {
                            for (label, style) in [
                                ("Classic", ButtonStyle::Classic),
                                ("Minimal", ButtonStyle::Minimal),
                                ("Glass", ButtonStyle::Glass),
                            ] {
                                if ui
                                    .selectable_label(
                                        self.session.appearance.button_style == style,
                                        label,
                                    )
                                    .clicked()
                                {
                                    self.session.appearance.button_style = style;
                                    self.session.theme_dirty = true;
                                }
                            }
                        });
                        ui.label("Accent");
                        ui.horizontal(|ui| {
                            for (label, accent) in [
                                ("Blue", Accent::Blue),
                                ("Jade", Accent::Jade),
                                ("Violet", Accent::Violet),
                                ("Amber", Accent::Amber),
                            ] {
                                if ui
                                    .selectable_label(
                                        self.session.appearance.accent == accent,
                                        label,
                                    )
                                    .clicked()
                                {
                                    self.session.appearance.accent = accent;
                                    self.session.theme_dirty = true;
                                }
                            }
                            let mut color =
                                parse_color32(&self.session.appearance.custom_accent, 1.0)
                                    .unwrap_or(ACCENT_CYAN);
                            if ui
                                .color_edit_button_srgba(&mut color)
                                .on_hover_text("Custom accent")
                                .changed()
                            {
                                self.session.appearance.accent = Accent::Custom;
                                self.session.appearance.custom_accent =
                                    format!("#{:02x}{:02x}{:02x}", color.r(), color.g(), color.b());
                                self.session.theme_dirty = true;
                            }
                        });
                        if ui
                            .checkbox(&mut self.session.appearance.compact, "Compact controls")
                            .changed()
                        {
                            self.session.theme_dirty = true;
                        }
                        ui.label("Pasteboard Tone:");
                        ui.horizontal(|ui| {
                            for (lbl, pb) in [
                                ("Charcoal", PasteboardTone::Charcoal),
                                ("Gray", PasteboardTone::Gray),
                                ("Light", PasteboardTone::Light),
                            ] {
                                if ui
                                    .selectable_label(self.session.appearance.pasteboard == pb, lbl)
                                    .clicked()
                                {
                                    self.session.set_pasteboard(pb);
                                }
                            }
                        });
                    });
            }
            ModalDialog::Recovery => {
                egui::Window::new("Crash Recovery Checkpoints")
                    .open(&mut open)
                    .show(ctx, |ui| {
                        if let Ok(j) = RecoveryJournal::new(self.session.recovery_dir.clone()) {
                            if let Ok(entries) = j.list_checkpoints() {
                                if entries.is_empty() {
                                    ui.label("No recovery checkpoints found.");
                                }
                                for entry in entries {
                                    if ui
                                        .button(format!("Restore “{}” ({})", entry.title, entry.id))
                                        .clicked()
                                    {
                                        if let Ok(rec) = j.load_checkpoint(&entry.id) {
                                            self.session.replace_state(
                                                rec.state,
                                                None,
                                                format!("Recovered {}.", entry.id),
                                            );
                                            self.session.modal = None;
                                        }
                                    }
                                }
                            }
                        }
                    });
            }
        }
        if !open {
            self.session.modal = None;
        }
    }

    fn start_project_load(&mut self, ctx: &egui::Context, path: std::path::PathBuf) {
        let message = format!(
            "Opening {}…",
            path.file_name().unwrap_or_default().to_string_lossy()
        );
        self.start_publication_load(ctx, message, move || {
            let state = StudioSession::read_project_path(&path)?;
            let message = format!("Opened {}.", path.display());
            Ok(LoadedProject {
                publication: PreparedPublication::new(state),
                save_path: Some(path),
                message,
            })
        });
    }

    fn start_project_save(&mut self, ctx: &egui::Context, path: std::path::PathBuf) {
        self.start_document_write(ctx, path, None);
    }

    fn finish_title_edit(&mut self) {
        if std::mem::take(&mut self.title_edited) {
            self.session.commit_title_edit();
        }
    }

    fn start_pdf_export(&mut self, ctx: &egui::Context, path: std::path::PathBuf, preset: &str) {
        self.start_document_write(
            ctx,
            path,
            Some(PublicationExport::Pdf(StudioSession::pdf_preset(preset))),
        );
    }

    fn start_booklet_export(&mut self, ctx: &egui::Context, path: std::path::PathBuf, mode: &str) {
        self.start_document_write(
            ctx,
            path,
            Some(PublicationExport::Pdf(StudioSession::booklet_pdf_options(
                mode,
            ))),
        );
    }

    fn start_document_write(
        &mut self,
        ctx: &egui::Context,
        path: std::path::PathBuf,
        export: Option<PublicationExport>,
    ) {
        if self.project_save.is_some() {
            self.session.status_message = "A save or export is already in progress.".into();
            return;
        }
        self.finish_canvas_text_edit();
        if self.linked_edit.is_some() {
            self.session.status_message =
                "The story is reflowing. Save or export after it finishes.".into();
            return;
        }
        self.finish_title_edit();
        if let Some(message) = self.pending_control_edit.take() {
            self.commit_control_edit(message);
        }
        let snapshot = self.session.snapshot_for_editor_save();
        let (send, result) = std::sync::mpsc::sync_channel(1);
        let destination = path.clone();
        let redraw = ctx.clone();
        let export_label = export.as_ref().map(PublicationExport::label);
        let export = export.map(|options| (options, self.session.fonts.snapshot()));
        match std::thread::Builder::new()
            .name("recto-document-writer".into())
            .spawn(move || {
                crate::lower_background_thread_priority();
                let outcome = if let Some((options, fonts)) = export {
                    snapshot
                        .write_export(&destination, options, &fonts)
                        .map(WriteOutcome::Exported)
                } else {
                    snapshot.write_to(&destination).map(WriteOutcome::Saved)
                };
                let _ = send.send(outcome);
                redraw.request_repaint();
            }) {
            Ok(_) => {
                self.session.status_message = format!(
                    "{} {}…",
                    if export_label.is_some() {
                        "Exporting"
                    } else {
                        "Saving"
                    },
                    path.file_name().unwrap_or_default().to_string_lossy()
                );
                self.project_save = Some(ProjectSave {
                    path,
                    document: self.session.document_generation,
                    revision: self.session.canvas_revision,
                    close_after_save: false,
                    export_label,
                    result,
                });
            }
            Err(error) => {
                self.session.status_message = format!("Unable to start document writer: {error}")
            }
        }
    }

    pub(crate) fn defer_close_for_save(&mut self) -> bool {
        self.finish_canvas_text_edit();
        if self.linked_edit.is_some() {
            self.session.status_message = "The story is reflowing. Close after it finishes.".into();
            return true;
        }
        if let Some(save) = &mut self.project_save {
            save.close_after_save = true;
            true
        } else {
            false
        }
    }

    fn finish_project_save(&mut self, ctx: &egui::Context) {
        let Some(save) = self.project_save.as_ref() else {
            return;
        };
        let result = match save.result.try_recv() {
            Ok(result) => result,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                Err("The document writer stopped.".into())
            }
        };
        let save = self.project_save.take().expect("checked pending save");
        match result {
            Ok(WriteOutcome::Exported(message)) => {
                self.session.status_message = message;
                if save.close_after_save
                    && self.session.document_generation == save.document
                    && self.session.canvas_revision == save.revision
                    && !self.session.dirty
                    && self.drag_move.is_none()
                {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
            Ok(WriteOutcome::Saved(length))
                if self.session.document_generation == save.document =>
            {
                let up_to_date = self.session.canvas_revision == save.revision
                    && !self.title_edited
                    && self.drag_resize.as_ref().is_none_or(|drag| !drag.resized)
                    && self.pending_control_edit.is_none()
                    && self.linked_edit.is_none()
                    && self.canvas_text_edit.is_none();
                self.session.dirty = !up_to_date;
                self.session.status_message = if up_to_date {
                    format!("Saved {} ({length} bytes).", save.path.display())
                } else {
                    format!("Saved {}. Newer edits are unsaved.", save.path.display())
                };
                self.session.current_file = Some(save.path);
                if save.close_after_save && up_to_date && self.drag_move.is_none() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
            Ok(_) => {}
            Err(error) => {
                let action = save
                    .export_label
                    .map_or_else(|| "Save".to_string(), |label| format!("{label} export"));
                self.session.status_message =
                    format!("{action} failed for {}: {error}", save.path.display())
            }
        }
    }

    fn import_publication_file(&mut self, ctx: &egui::Context, path: std::path::PathBuf) {
        if StudioSession::is_manuscript_path(&path) {
            let message = format!(
                "Paginating {}…",
                path.file_name().unwrap_or_default().to_string_lossy()
            );
            let settings = self.session.state.settings.clone();
            let embedded_fonts = self.session.state.embedded_fonts.clone();
            let fonts = std::sync::Arc::clone(&self.session.fonts);
            let system = self.session.system_fonts.clone();
            self.start_publication_load(ctx, message, move || {
                let (publication, message) = StudioSession::read_manuscript_path(
                    &path,
                    settings,
                    embedded_fonts,
                    fonts,
                    &system,
                )?;
                Ok(LoadedProject {
                    publication,
                    save_path: None,
                    message,
                })
            });
        } else if let Some(format) = InterchangeFormat::from_path(&path) {
            let message = format!(
                "Importing {}…",
                path.file_name().unwrap_or_default().to_string_lossy()
            );
            self.start_publication_load(ctx, message, move || {
                let (publication, message) = format.read(&path)?;
                Ok(LoadedProject {
                    publication,
                    save_path: None,
                    message,
                })
            });
        } else {
            match self.session.import_path(&path) {
                Ok(()) => {
                    self.show_spread_overview = false;
                    self.session.pan_px = [0.0; 2];
                }
                Err(error) => self.session.status_message = error,
            }
        }
    }

    fn start_publication_load(
        &mut self,
        ctx: &egui::Context,
        message: String,
        load: impl FnOnce() -> Result<LoadedProject, String> + Send + 'static,
    ) {
        if self.project_load.is_some() {
            self.session.status_message = "A publication is already opening.".into();
            return;
        }
        self.finish_canvas_text_edit();
        if self.linked_edit.is_some() {
            self.session.status_message =
                "The story is reflowing. Open another document after it finishes.".into();
            return;
        }
        let (send, result) = std::sync::mpsc::sync_channel(1);
        let ctx = ctx.clone();
        let fonts = std::sync::Arc::clone(&self.session.fonts);
        let font_generation = fonts.generation();
        let system_fonts = self.session.system_fonts.clone();
        match std::thread::Builder::new()
            .name("recto-open-project".into())
            .spawn(move || {
                crate::lower_background_thread_priority();
                let loaded = load().map(|mut project| {
                    project.publication.prepare_fonts(&fonts, &system_fonts);
                    project
                });
                let _ = send.send(loaded);
                ctx.request_repaint();
            }) {
            Ok(_) => {
                self.session.status_message = message;
                self.project_load = Some(ProjectLoad {
                    revision: self.session.canvas_revision,
                    font_generation,
                    result,
                });
            }
            Err(error) => {
                self.session.status_message = format!("Unable to start project loader: {error}")
            }
        }
    }

    fn finish_project_load(&mut self) {
        let Some(pending) = self.project_load.as_ref() else {
            return;
        };
        let result = match pending.result.try_recv() {
            Ok(result) => result,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                Err("The project loader stopped.".into())
            }
        };
        let pending = self.project_load.take().expect("checked pending load");
        match result {
            Ok(project)
                if self.session.canvas_revision == pending.revision
                    && self.session.fonts.generation() == pending.font_generation
                    && !self.title_edited
                    && self.pending_control_edit.is_none()
                    && self.drag_move.is_none()
                    && self.drag_resize.is_none()
                    && self.canvas_text_edit.is_none()
                    && self.linked_edit.is_none() =>
            {
                self.session.replace_prepared_publication(
                    project.publication,
                    project.save_path,
                    project.message,
                );
                self.show_spread_overview = false;
                self.session.pan_px = [0.0; 2];
            }
            Ok(_) => {
                self.session.status_message =
                    "Load canceled because the current document was edited.".into()
            }
            Err(error) => self.session.status_message = error,
        }
    }

    #[cfg(any(target_os = "windows", test))]
    pub(crate) fn take_frame_timings(&mut self) -> Vec<(&'static str, std::time::Duration)> {
        std::mem::take(&mut self.frame_timings)
    }

    pub fn render_ui_frame(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.ui_context = Some(ctx.clone());
        #[cfg(any(target_os = "windows", test))]
        let measure =
            ctx.cumulative_frame_nr() == 0 && std::env::var_os("RECTO_LOG_FRAME_TIMES").is_some();
        #[cfg(test)]
        let measure = measure || self.measure_frame_sections;
        #[cfg(any(target_os = "windows", test))]
        let mut checkpoint = measure.then(std::time::Instant::now);
        #[cfg(any(target_os = "windows", test))]
        let mut timings = Vec::new();
        #[cfg(any(target_os = "windows", test))]
        let mut log_section = |section| {
            if let Some(previous) = checkpoint.as_mut() {
                let now = std::time::Instant::now();
                timings.push((section, now.duration_since(*previous)));
                *previous = now;
            }
        };
        #[cfg(not(any(target_os = "windows", test)))]
        let log_section = |_: &str| {};
        if ctx.input(|input| input.viewport().close_requested()) && self.defer_close_for_save() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        }
        self.finish_project_save(&ctx);
        self.finish_linked_edit();
        self.finish_project_load();
        self.finish_text_fit();
        self.finish_font_import();
        self.update_collaboration(&ctx);
        self.sync_theme_and_fonts(&ctx);
        if !ctx.input(|input| input.pointer.primary_down()) {
            if let Some(message) = self.pending_control_edit.take() {
                self.commit_control_edit(message);
            }
        }
        self.handle_shortcuts(&ctx);
        if let Some(path) = ctx.input(|input| {
            input
                .raw
                .dropped_files
                .first()
                .map(|file| file.path().to_path_buf())
        }) {
            self.finish_canvas_text_edit();
            let extension = path
                .extension()
                .and_then(|ext| ext.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if matches!(extension.as_str(), "recto" | "rectoarchive" | "json") {
                self.start_project_load(&ctx, path);
            } else {
                self.import_publication_file(&ctx, path);
            }
        }

        log_section("document and input");
        self.render_top_bar(ui);
        log_section("main toolbar");
        self.render_control_strip(ui);
        log_section("contextual controls");

        let status_frame = Frame::NONE
            .fill(ui.visuals().faint_bg_color)
            .inner_margin(Margin {
                left: 10,
                right: 10,
                top: 3,
                bottom: 3,
            })
            .stroke(Stroke::new(
                1.0,
                ui.visuals().widgets.noninteractive.bg_stroke.color,
            ));
        egui::Panel::bottom("status_bar")
            .frame(status_frame)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let (save_status, save_color) = if self.session.dirty {
                        ("Modified", ui.visuals().text_color())
                    } else {
                        ("Saved locally", Color32::from_rgb(0x10, 0x91, 0x73))
                    };
                    ui.label(
                        egui::RichText::new(save_status)
                            .size(11.0)
                            .color(save_color),
                    );
                    ui.separator();
                    let issues = self.session.preflight_issues().len();
                    let errors = self.session.preflight_error_count() > 0;
                    let (preflight, color) = match (errors, issues) {
                        (_, 0) => (
                            "Preflight: No issues".to_owned(),
                            Color32::from_rgb(0x10, 0x91, 0x73),
                        ),
                        (true, _) => (format!("Preflight: {issues} issues"), ACCENT_BLEED),
                        (false, _) => (
                            format!("Preflight: {issues} warnings"),
                            ui.visuals().text_color(),
                        ),
                    };
                    if ui
                        .add(
                            egui::Button::new(
                                egui::RichText::new(preflight).size(11.0).color(color),
                            )
                            .frame(false),
                        )
                        .clicked()
                    {
                        self.preflight_frame_filter = None;
                        self.session.right_tab = RightTab::Preflight;
                        self.show_inspector = true;
                    }
                    ui.separator();
                    ui.label(egui::RichText::new(self.session.tool.label()).size(11.0));
                    ui.separator();
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(&self.session.status_message)
                                .size(11.0)
                                .color(ui.visuals().weak_text_color()),
                        )
                        .truncate(),
                    )
                    .on_hover_text(&self.session.status_message);
                });
            });

        self.render_tool_palette(ui);
        log_section("status and tools");
        if self.show_inspector {
            self.render_right_inspector(ui);
        }
        log_section("inspector");
        self.render_center_canvas(&ctx, ui);
        self.render_modals(&ctx);
        self.render_footnote_dialog(&ctx);
        log_section("canvas and dialogs");
        #[cfg(any(target_os = "windows", test))]
        if !timings.is_empty() {
            self.frame_timings = timings;
        }
        if self.session.theme_dirty {
            ctx.request_repaint();
        }
    }
}

#[cfg(not(target_os = "windows"))]
impl eframe::App for StudioApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.render_ui_frame(ui);
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    fn desktop_input() -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1366.0, 768.0))),
            ..Default::default()
        }
    }

    fn render_test_frame(ctx: &egui::Context, app: &mut StudioApp) -> egui::FullOutput {
        let mut output = ctx.run_ui(desktop_input(), |ui| app.render_ui_frame(ui));
        output.textures_delta.clear();
        output
    }

    #[test]
    fn revealing_a_frame_exits_overview_and_pans_an_offscreen_target_only_once() {
        let mut app = StudioApp::new_headless();
        let ctx = egui::Context::default();
        app.session.state.active_spread_index = 1;
        app.session.zoom = 4.0;
        let initial = [1500.0, -1500.0];
        app.session.pan_px = initial;
        app.show_spread_overview = true;
        app.reveal_on_canvas(1, Some("elem-img-left".into()));
        assert!(!app.show_spread_overview);
        assert_eq!(app.session.first_selected_id(), Some("elem-img-left"));
        let _ = render_test_frame(&ctx, &mut app);
        let revealed = app.session.pan_px;
        assert_ne!(initial, revealed);
        assert_eq!(app.session.zoom, 4.0);
        assert!(app.reveal_frame.is_none());
        let _ = render_test_frame(&ctx, &mut app);
        assert_eq!(app.session.pan_px, revealed);
    }

    #[test]
    fn canvas_zoom_keeps_the_panned_anchor_fixed() {
        let mut session = StudioSession::default();
        session.pan_px = [50.0, -20.0];
        let anchor = Vec2::new(270.0, 110.0);
        let document_offset = (anchor - Vec2::from(session.pan_px)) / session.zoom;
        for factor in [1.25, 0.8, 30.0, 0.001] {
            zoom_canvas_at(&mut session, factor, anchor);
            let projected = Vec2::from(session.pan_px) + document_offset * session.zoom;
            assert!((projected - anchor).length() < 0.01);
        }
    }

    #[test]
    fn startup_document_summary_lays_out_in_one_pass() {
        let ctx = egui::Context::default();
        let mut app = StudioApp::new_with_context(&ctx);
        app.session.select_single(None);
        let output = render_test_frame(&ctx, &mut app);
        assert_eq!(output.platform_output.num_completed_passes, 1);
        for label in [
            "Document summary",
            "Page size",
            "Facing pages",
            "Column grid",
        ] {
            assert!(
                output.shapes.iter().any(|item| matches!(
                    &item.shape, egui::Shape::Text(text) if text.galley.text() == label
                )),
                "missing startup property {label}"
            );
        }
    }

    #[test]
    fn canvas_selection_refreshes_the_inspector_without_another_input() {
        let ctx = egui::Context::default();
        let mut app = StudioApp::new_headless();
        let id = app
            .session
            .add_text_frame(65.0, 65.0, 80.0, 60.0, "Select me")
            .unwrap();
        render_test_frame(&ctx, &mut app);
        let output = render_test_frame(&ctx, &mut app);
        let position = output
            .shapes
            .iter()
            .find_map(|item| match &item.shape {
                egui::Shape::Rect(rect)
                    if rect.stroke.color == ACCENT_CYAN
                        && rect.rect.width() > 50.0
                        && rect.rect.height() > 30.0 =>
                {
                    Some(rect.rect.center())
                }
                _ => None,
            })
            .expect("selected frame outline");
        app.session.select_single(None);
        render_test_frame(&ctx, &mut app);

        for pressed in [true, false] {
            let mut input = desktop_input();
            input.events = vec![
                egui::Event::PointerMoved(position),
                egui::Event::PointerButton {
                    pos: position,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ];
            let mut output = ctx.run_ui(input, |ui| app.render_ui_frame(ui));
            output.textures_delta.clear();
            if !pressed {
                assert_eq!(
                    output.viewport_output[&egui::ViewportId::ROOT].repaint_delay,
                    std::time::Duration::ZERO
                );
            }
        }
        assert_eq!(app.session.first_selected_id(), Some(id.as_str()));
        let output = render_test_frame(&ctx, &mut app);
        assert!(output.shapes.iter().any(|item| matches!(
            &item.shape, egui::Shape::Text(text) if text.galley.text() == "Edit Story…"
        )));
    }

    #[test]
    fn undo_chord_uses_the_modifiers_on_the_keypress() {
        let ctx = egui::Context::default();
        let mut app = StudioApp::new_headless();
        let id = app
            .session
            .add_text_frame(20.0, 35.0, 80.0, 60.0, "Undo me")
            .unwrap();
        assert!(app.session.move_selected_mm(10.0, 0.0, false));
        let mut send_chord = |shift| {
            let ctrl = egui::Modifiers {
                ctrl: true,
                command: true,
                shift,
                ..Default::default()
            };
            let mut input = desktop_input();
            input.events = vec![
                egui::Event::ModifiersChanged(ctrl),
                egui::Event::Key {
                    key: egui::Key::Z,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: ctrl,
                },
                egui::Event::ModifiersChanged(egui::Modifiers::NONE),
            ];
            let mut output = ctx.run_ui(input, |ui| app.render_ui_frame(ui));
            output.textures_delta.clear();
            assert_eq!(app.session.tool, ToolMode::Select);
            app.session
                .active_spread()
                .unwrap()
                .elements
                .iter()
                .find(|element| element.id() == id)
                .unwrap()
                .x()
        };
        assert_eq!(send_chord(false), 20.0);
        assert_eq!(send_chord(true), 30.0);
    }

    #[test]
    fn typed_geometry_is_applied_only_when_the_number_is_committed() {
        let ctx = egui::Context::default();
        let mut app = StudioApp::new_headless();
        let id = app
            .session
            .add_text_frame(65.0, 72.0, 80.0, 60.0, "Position me")
            .unwrap();
        render_test_frame(&ctx, &mut app);
        let output = render_test_frame(&ctx, &mut app);
        let position = output
            .shapes
            .iter()
            .find_map(|item| match &item.shape {
                egui::Shape::Text(text)
                    if text.pos.y < 120.0
                        && (text.galley.text().starts_with("X 65")
                            || text.galley.text().trim().parse::<f64>().ok() == Some(65.0)) =>
                {
                    Some(text.visual_bounding_rect().center())
                }
                _ => None,
            })
            .expect("toolbar X field");
        let x = |app: &StudioApp| {
            app.session
                .active_spread()
                .unwrap()
                .elements
                .iter()
                .find(|element| element.id() == id)
                .unwrap()
                .x()
        };
        let mut send = |events| {
            let mut input = desktop_input();
            input.events = events;
            let mut output = ctx.run_ui(input, |ui| app.render_ui_frame(ui));
            output.textures_delta.clear();
            x(&app)
        };
        for pressed in [true, false] {
            send(vec![
                egui::Event::PointerMoved(position),
                egui::Event::PointerButton {
                    pos: position,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ]);
        }
        send(Vec::new());
        assert_eq!(send(vec![egui::Event::Text("90".into())]), 65.0);
        send(vec![egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }]);
        assert_eq!(send(Vec::new()), 90.0);
        assert!(app.session.undo());
        assert_eq!(x(&app), 65.0);
    }

    #[test]
    fn frame_drag_applies_pointer_movement_delivered_with_release() {
        let ctx = egui::Context::default();
        let mut app = StudioApp::new_headless();
        let other_id = app
            .session
            .add_text_frame(65.0, 165.0, 80.0, 30.0, "Leave this frame in place")
            .unwrap();
        let id = app
            .session
            .add_text_frame(65.0, 65.0, 80.0, 60.0, "Drag me")
            .unwrap();
        let _ = render_test_frame(&ctx, &mut app);
        let output = render_test_frame(&ctx, &mut app);
        let origin = output
            .shapes
            .iter()
            .find_map(|item| match &item.shape {
                egui::Shape::Rect(rect)
                    if rect.stroke.color == ACCENT_CYAN
                        && rect.rect.width() > 50.0
                        && rect.rect.height() > 30.0 =>
                {
                    Some(rect.rect.center())
                }
                _ => None,
            })
            .expect("selected frame outline");
        let pointer_button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::ALT,
        };
        let intermediate = origin + Vec2::new(12.0, 0.0);
        let end = origin + Vec2::new(64.0, 0.0);
        let before = app.session.active_spread().unwrap().elements.clone();
        for (frame_number, events) in [
            vec![
                egui::Event::PointerMoved(origin),
                pointer_button(origin, true),
            ],
            vec![egui::Event::PointerMoved(intermediate)],
            vec![egui::Event::PointerMoved(end), pointer_button(end, false)],
        ]
        .into_iter()
        .enumerate()
        {
            let mut input = desktop_input();
            input.events = events;
            let mut output = ctx.run_ui(input, |ui| app.render_ui_frame(ui));
            output.textures_delta.clear();
            if frame_number == 1 {
                let elements = &app.session.active_spread().unwrap().elements;
                assert_eq!(
                    elements.as_ptr(),
                    before.as_ptr(),
                    "drag copied the spread before release"
                );
                assert!(
                    output.shapes.iter().any(|item| {
                        matches!(&item.shape, egui::Shape::Rect(rect)
                        if rect.stroke.color == ACCENT_CYAN
                            && (rect.rect.center() - intermediate).length() < 4.0
                            && rect.rect.width() > 50.0)
                    }),
                    "selection outline did not follow the drag preview"
                );
            }
        }
        let frame = app
            .session
            .active_spread()
            .unwrap()
            .elements
            .iter()
            .find(|element| element.id() == id)
            .unwrap();
        assert!(frame.x() > 80.0, "release position was lost: {}", frame.x());
        assert!(app.session.undo());
        app.session.select_single(Some(&other_id));
        app.session.selected_ids.push(id.clone());
        app.session.state.selected_element_ids = app.session.selected_ids.clone();
        let _ = render_test_frame(&ctx, &mut app);
        let mut input = desktop_input();
        input.events = vec![
            egui::Event::PointerMoved(origin),
            pointer_button(origin, true),
            egui::Event::PointerMoved(end),
            pointer_button(end, false),
        ];
        let mut output = ctx.run_ui(input, |ui| app.render_ui_frame(ui));
        output.textures_delta.clear();
        let frame = app
            .session
            .active_spread()
            .unwrap()
            .elements
            .iter()
            .find(|element| element.id() == id)
            .unwrap();
        assert!(frame.x() > 80.0, "same-frame drag was lost: {}", frame.x());
        assert_eq!(app.session.selected_ids, [id, other_id.clone()]);
        let other_frame = app
            .session
            .active_spread()
            .unwrap()
            .elements
            .iter()
            .find(|element| element.id() == other_id)
            .unwrap();
        assert_eq!(other_frame.x(), 65.0);
        assert!(app.session.undo());

        app.session.tool = ToolMode::Hand;
        let _ = render_test_frame(&ctx, &mut app);
        for frame_count in [1, 2, 3] {
            app.session.pan_px = [0.0; 2];
            let press = [
                egui::Event::PointerMoved(origin),
                pointer_button(origin, true),
            ];
            let release = [egui::Event::PointerMoved(end), pointer_button(end, false)];
            let frames = match frame_count {
                1 => vec![press.into_iter().chain(release).collect()],
                2 => vec![press.to_vec(), release.to_vec()],
                _ => vec![
                    press.to_vec(),
                    vec![egui::Event::PointerMoved(intermediate)],
                    release.to_vec(),
                ],
            };
            for events in frames {
                let mut input = desktop_input();
                input.events = events;
                let mut output = ctx.run_ui(input, |ui| app.render_ui_frame(ui));
                output.textures_delta.clear();
            }
            assert_eq!(app.session.pan_px, [64.0, 0.0]);
            assert!(app.pan_drag_position.is_none());
        }
    }

    #[test]
    fn canvas_outlines_only_the_selected_frame_with_the_chosen_accent() {
        let ctx = egui::Context::default();
        let mut app = StudioApp::new_headless();
        let id = app
            .session
            .add_text_frame(65.0, 65.0, 80.0, 60.0, "Accent preview")
            .unwrap();
        app.session.appearance.accent = Accent::Jade;
        app.session.theme_dirty = true;
        let output = render_test_frame(&ctx, &mut app);
        let accent = ctx.global_style().visuals.selection.stroke.color;
        assert_ne!(accent, ACCENT_CYAN);
        assert_eq!(app.session.first_selected_id(), Some(id.as_str()));
        let outlines = |output: &egui::FullOutput| {
            output
                .shapes
                .iter()
                .filter(|item| {
                    matches!(
                        &item.shape,
                        egui::Shape::Rect(rect) if rect.stroke.color == accent
                            && rect.stroke.width == 1.5 && rect.rect.width() > 50.0
                            && rect.rect.height() > 30.0
                    )
                })
                .count()
        };
        assert_eq!(outlines(&output), 1);
        let layer_id = app.session.state.layers[0].id.clone();
        let spread = app.session.active_spread_mut().unwrap();
        let frame = spread
            .elements
            .iter_mut()
            .find_map(|element| match element {
                CanvasElement::Text(frame) if frame.id == id => Some(frame),
                _ => None,
            })
            .unwrap();
        frame.layer_id = Some(layer_id);
        let (x, y) = (frame.x + 5.0, frame.y + 5.0);
        let hit_frame = |app: &StudioApp| {
            hit_test_selectable_element(
                app.session.active_spread().unwrap(),
                &app.session.state.layers,
                app.session.state.settings.width_mm,
                x,
                y,
            )
            .is_some_and(|element| element.id() == id)
        };
        assert!(hit_frame(&app));
        app.session.state.layers[0].visible = false;
        app.session.invalidate_layout();
        assert!(!hit_frame(&app));
        assert_eq!(outlines(&render_test_frame(&ctx, &mut app)), 0);
        app.session.retain_selectable_frames();
        assert_eq!(app.session.first_selected_id(), None);
        assert!(app.session.state.selected_element_ids.is_empty());
        app.session.state.layers[0].visible = true;
        assert!(hit_frame(&app));
        app.session.select_single(Some(&id));
        app.session.state.layers[0].locked = true;
        app.session.retain_selectable_frames();
        assert!(!hit_frame(&app));
        assert_eq!(app.session.first_selected_id(), None);
        app.session.state.layers[0].locked = false;
        assert!(hit_frame(&app));
        app.session.select_single(None);
        assert_eq!(outlines(&render_test_frame(&ctx, &mut app)), 0);
    }

    #[test]
    fn pdf_proof_reuses_recent_spreads_until_the_document_changes() {
        let mut app = StudioApp::new_headless();
        let ctx = egui::Context::default();
        app.session.pdf_proof_mode = true;
        let start = std::time::Instant::now();
        let _ = render_test_frame(&ctx, &mut app);
        assert_eq!(
            app.gpu_cache.proof_message(&app.session),
            Some("Rendering PDF proof…")
        );
        app.open_spread(0);
        while app.gpu_cache.proof_message(&app.session).is_some() {
            assert!(
                start.elapsed() < std::time::Duration::from_secs(15),
                "{:?}",
                app.gpu_cache.proof_message(&app.session)
            );
            let _ = render_test_frame(&ctx, &mut app);
            std::thread::sleep(std::time::Duration::from_millis(4));
        }
        app.open_spread(1);
        while app.gpu_cache.proof_message(&app.session).is_some() {
            assert!(start.elapsed() < std::time::Duration::from_secs(15));
            let _ = render_test_frame(&ctx, &mut app);
            std::thread::sleep(std::time::Duration::from_millis(4));
        }
        app.open_spread(0);
        assert_eq!(app.gpu_cache.proof_message(&app.session), None);
        let _ = render_test_frame(&ctx, &mut app);
        assert_eq!(app.gpu_cache.proof_message(&app.session), None);
        app.session.commit_mutation("Changed proof source.");
        assert_eq!(
            app.gpu_cache.proof_message(&app.session),
            Some("Rendering PDF proof…")
        );
    }

    #[test]
    fn desktop_pdf_export_keeps_the_project_path_and_newer_edits() {
        let directory = tempfile::tempdir().unwrap();
        let project = directory.path().join("source.recto");
        let destination = directory.path().join("proof.pdf");
        let mut app = StudioApp::new_headless();
        app.session.current_file = Some(project.clone());
        let expected_pages: usize = app
            .session
            .state
            .spreads
            .iter()
            .map(|spread| spread.pages.len())
            .sum();
        let ctx = egui::Context::default();
        app.start_pdf_export(&ctx, destination.clone(), "screen");
        assert!(app
            .project_save
            .as_ref()
            .is_some_and(|write| write.export_label == Some("PDF")));
        app.session.state.settings.title = "Later edit".into();
        app.session.commit_mutation("Edited title.");
        let start = std::time::Instant::now();
        while app.project_save.is_some() {
            app.finish_project_save(&ctx);
            assert!(start.elapsed() < std::time::Duration::from_secs(15));
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(
            recto_export::count_pdf_pages(std::fs::read(destination).unwrap()).unwrap(),
            expected_pages
        );
        assert_eq!(app.session.current_file.as_ref(), Some(&project));
        assert_eq!(app.session.state.settings.title, "Later edit");
        assert!(app.session.dirty);
    }

    #[test]
    fn desktop_booklet_export_matches_the_existing_preset() {
        let directory = tempfile::tempdir().unwrap();
        let destination = directory.path().join("booklet.pdf");
        let reference = directory.path().join("reference.pdf");
        let mut app = StudioApp::new_headless();
        let expected = app
            .session
            .export_booklet_pdf_path(&reference, "2up")
            .unwrap();
        let ctx = egui::Context::default();
        app.start_booklet_export(&ctx, destination.clone(), "2up");
        assert!(app
            .project_save
            .as_ref()
            .is_some_and(|write| write.export_label == Some("PDF")));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while app.project_save.is_some() {
            app.finish_project_save(&ctx);
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let actual = std::fs::read(destination).unwrap();
        assert_eq!(actual, std::fs::read(reference).unwrap());
        assert_eq!(recto_export::count_pdf_pages(actual).unwrap(), expected);
    }

    #[test]
    fn desktop_publication_exports_use_the_queued_snapshot() {
        let directory = tempfile::tempdir().unwrap();
        let destination = directory.path().join("publication.zip");
        let reference = directory.path().join("reference.zip");
        let mut app = StudioApp::new_headless();
        app.session.export_package_path(&reference).unwrap();
        let ctx = egui::Context::default();
        app.start_document_write(
            &ctx,
            destination.clone(),
            Some(PublicationExport::PrintPackage),
        );
        assert!(app
            .project_save
            .as_ref()
            .is_some_and(|job| job.export_label == Some("print package ZIP")));
        app.session.state.settings.title = "Edited during export".into();
        app.session.commit_mutation("Changed title.");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while app.project_save.is_some() {
            app.finish_project_save(&ctx);
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(
            std::fs::read(destination).unwrap(),
            std::fs::read(reference).unwrap()
        );
        assert!(app.session.dirty);
        assert_eq!(app.session.state.settings.title, "Edited during export");

        let destination = directory.path().join("proof.png");
        let (_, _, expected) = app.session.render_active_spread_png(48.0).unwrap();
        let export = PublicationExport::SpreadPng {
            dpi: 48.0,
            pasteboard: app.session.pasteboard_hex(),
            show_guides: app.session.show_guides,
        };
        app.start_document_write(&ctx, destination.clone(), Some(export));
        app.open_spread(0);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while app.project_save.is_some() {
            app.finish_project_save(&ctx);
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(std::fs::read(destination).unwrap(), expected);
    }

    #[test]
    fn project_save_finishes_without_clearing_newer_edits() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("publication.recto");
        let mut app = StudioApp::new_headless();
        let original = app.session.state.settings.title.clone();
        let frame = app
            .session
            .add_text_frame(23.0, 42.0, 70.0, 40.0, "Saving a move")
            .unwrap();
        assert!(app.session.move_selected_live_mm(41.0, 42.0, false));
        let ctx = egui::Context::default();
        app.start_project_save(&ctx, path.clone());
        assert!(app.defer_close_for_save());
        app.session.state.settings.title = "Newer title".into();
        app.session.commit_mutation("Edited title.");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while app.project_save.is_some() {
            app.finish_project_save(&ctx);
            assert!(
                std::time::Instant::now() < deadline,
                "save worker did not finish"
            );
            std::thread::sleep(std::time::Duration::from_millis(4));
        }
        let saved = StudioSession::read_project_path(&path).unwrap();
        assert_eq!(saved.settings.title, original);
        assert_eq!(
            saved.spreads[saved.active_spread_index]
                .elements
                .iter()
                .find(|element| element.id() == frame)
                .unwrap()
                .x(),
            41.0
        );
        assert_eq!(app.session.state.settings.title, "Newer title");
        assert_eq!(app.session.current_file.as_ref(), Some(&path));
        assert!(app.session.dirty);
    }

    #[test]
    fn project_worker_adopts_fonts_preflight_and_initial_history() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("publication.recto");
        let mut fixture = StudioSession::default();
        fixture.state.settings.title = "Prepared publication".into();
        fixture.state.embedded_fonts = Some(vec![FontAsset {
            family: "Project Fixture Sans".into(),
            file_name: "OpenSans-Regular.ttf".into(),
            data: recto_layout::fonts::encode_base64(include_bytes!(
                "../../recto-export/tests/fixtures/fonts/OpenSans-Regular.ttf"
            )),
            variations: None,
        }]);
        let selected = fixture
            .add_text_frame(20.0, 40.0, 20.0, 15.0, &"Overset copy. ".repeat(80))
            .unwrap();
        fixture.save_project_path(&path).unwrap();
        let expected = recto_core::preflight::run_editor_preflight(&fixture.state);
        assert!(expected.iter().any(|issue| issue.code == "OVERSET_TEXT"));

        let mut app = StudioApp::new_headless();
        let ctx = egui::Context::default();
        let previous_fonts = std::sync::Arc::clone(&app.session.fonts);
        let previous_generation = previous_fonts.generation();
        app.start_project_load(&ctx, path.clone());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while app.project_load.is_some() {
            app.finish_project_load();
            assert!(std::time::Instant::now() < deadline, "project load stalled");
            std::thread::sleep(std::time::Duration::from_millis(4));
        }
        assert_eq!(app.session.current_file.as_ref(), Some(&path));
        assert_eq!(app.session.preflight_issues(), expected.as_slice());
        assert_eq!(app.session.first_selected_id(), Some(selected.as_str()));
        assert_eq!(previous_fonts.generation(), previous_generation);
        let embedded = app.session.fonts.get_font("Project Fixture Sans").unwrap();
        assert_eq!(embedded.family, "Project Fixture Sans");
        assert!(app
            .session
            .font_defs
            .font_data
            .contains_key("emb_project fixture sans"));
        app.session.state.settings.title = "Edited publication".into();
        app.session.commit_title_edit();
        assert!(app.session.undo());
        assert_eq!(app.session.state.settings.title, "Prepared publication");
    }

    #[test]
    fn manuscript_worker_keeps_the_current_spread_until_import_finishes() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("test.md");
        std::fs::write(&path, "# New publication\n\nText to lay out.").unwrap();
        let mut app = StudioApp::new_headless();
        let initial_title = app.session.state.settings.title.clone();
        let ctx = egui::Context::default();
        app.import_publication_file(&ctx, path);
        assert!(app.project_load.is_some());
        assert_eq!(app.session.state.settings.title, initial_title);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while app.project_load.is_some() {
            let _ = render_test_frame(&ctx, &mut app);
            assert!(
                std::time::Instant::now() < deadline,
                "manuscript worker did not finish"
            );
            std::thread::sleep(std::time::Duration::from_millis(4));
        }
        assert_eq!(app.session.state.settings.title, "New publication");
        assert!(app.session.current_file.is_none());
    }

    #[test]
    fn interchange_import_keeps_current_publication_until_the_worker_finishes() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("interchange.SLA");
        std::fs::write(
            &path,
            r#"<SCRIBUSUTF8NEW Version="1.6.1">
<DOCUMENT PAGEWIDTH="595.28" PAGEHEIGHT="841.89">
  <PAGE NUM="0" PAGEWIDTH="595.28" PAGEHEIGHT="841.89"/>
  <PAGEOBJECT OwnPage="0" PTYPE="4" XPOS="36" YPOS="36" WIDTH="200" HEIGHT="120">
    <StoryText><ITEXT CH="Hello Scribus"/></StoryText>
  </PAGEOBJECT>
</DOCUMENT>
</SCRIBUSUTF8NEW>"#,
        )
        .unwrap();
        let mut app = StudioApp::new_headless();
        let generation = app.session.document_generation;
        let ctx = egui::Context::default();
        app.import_publication_file(&ctx, path);
        assert!(app.project_load.is_some());
        assert_eq!(app.session.document_generation, generation);

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while app.project_load.is_some() {
            app.finish_project_load();
            assert!(
                std::time::Instant::now() < deadline,
                "interchange import stalled"
            );
            std::thread::sleep(std::time::Duration::from_millis(4));
        }
        assert_eq!(app.session.document_generation, generation + 1);
        assert!(app.session.current_file.is_none());
        assert!(app.session.active_spread().unwrap().elements.iter().any(
            |element| matches!(element, CanvasElement::Text(frame) if frame.text == "Hello Scribus")
        ));
    }

    #[test]
    fn opening_overview_reveals_the_current_spread_in_a_large_book() {
        let ctx = egui::Context::default();
        let mut app = StudioApp::new_headless();
        let template = app.session.active_spread().unwrap().clone();
        app.session.state.spreads = vec![template; 256];
        app.session.state.active_spread_index = 240;
        app.toggle_spread_overview();
        render_test_frame(&ctx, &mut app);
        assert!(app.overview_previews.tiles.contains_key(&240));
        assert!(!app.overview_previews.tiles.contains_key(&0));

        app.toggle_spread_overview();
        app.open_spread(17);
        app.toggle_spread_overview();
        render_test_frame(&ctx, &mut app);
        assert!(app.overview_previews.tiles.contains_key(&17));
        assert!(!app.overview_previews.tiles.contains_key(&240));
    }

    #[test]
    fn overview_refreshes_cached_artwork_when_layers_are_hidden_or_shown() {
        use recto_core::model::types::ShapeElement;

        let mut app = StudioApp::new_headless();
        let layer = app.session.state.layers[0].id.clone();
        let spread = app.session.active_spread_mut().unwrap();
        spread.elements.push(CanvasElement::from(ShapeElement {
            id: "overview-layer-check".into(),
            page_id: spread.pages[0].id.clone(),
            x: 25.0,
            y: 25.0,
            width: 60.0,
            height: 45.0,
            opacity: 1.0,
            fill_color: "#419b67".into(),
            layer_id: Some(layer),
            ..Default::default()
        }));
        app.show_spread_overview = true;
        let ctx = egui::Context::default();
        let visible = |app: &mut StudioApp| {
            render_test_frame(&ctx, app).shapes.iter().any(|item| {
                matches!(&item.shape, egui::Shape::Mesh(mesh)
                    if mesh.vertices.iter().any(|vertex| vertex.color == Color32::from_rgb(0x41, 0x9b, 0x67)))
            })
        };
        assert!(visible(&mut app));
        app.session.state.layers[0].visible = false;
        assert!(!visible(&mut app));
        app.session.state.layers[0].visible = true;
        assert!(visible(&mut app));
    }

    #[test]
    fn overview_paint_work_scales_with_viewport() {
        let mut app = StudioApp::new_headless();
        let spread = app.session.active_spread().unwrap().clone();
        app.session.state.active_spread_index = 0;
        app.session.state.spreads = vec![spread; 64];
        app.show_spread_overview = true;
        let ctx = egui::Context::default();
        let _ = render_test_frame(&ctx, &mut app);
        let short = render_test_frame(&ctx, &mut app);
        let spread = app.session.active_spread().unwrap().clone();
        app.session.state.spreads = vec![spread; 256];
        let long = render_test_frame(&ctx, &mut app);
        assert!(short.shapes.len() > 100);
        assert!(
            long.shapes.len() <= short.shapes.len() + 8,
            "{} shapes for 64 spreads, {} for 256",
            short.shapes.len(),
            long.shapes.len()
        );
    }

    #[test]
    fn overview_keeps_nearby_previews_within_the_mesh_budget() {
        let mut previews = OverviewPreviews::default();
        for index in 0..12 {
            previews.tiles.insert(
                index,
                OverviewTile {
                    elements: SpreadElements::default(),
                    page_ids: Vec::new(),
                    geometry: (0.0, Vec2::ZERO, 0.0),
                    meshes: Vec::new(),
                    mesh_bytes: 4 * 1024 * 1024,
                },
            );
        }
        previews.retain_visible_and_nearby(5..7, 2);
        let mut retained: Vec<_> = previews.tiles.keys().copied().collect();
        retained.sort_unstable();
        assert_eq!(retained, [4, 5, 6, 7]);
        previews.retain_visible_and_nearby(20..22, 2);
        assert!(previews.tiles.is_empty());
    }

    #[test]
    fn dense_overview_builds_visible_previews_over_multiple_frames() {
        let mut app = StudioApp::new_headless();
        let mut spread = app.session.active_spread().unwrap().clone();
        let element = spread.elements[0].clone();
        spread.elements = vec![element; 256].into();
        app.session.state.spreads = vec![spread; 64];
        app.session.state.active_spread_index = 0;
        app.show_spread_overview = true;
        let ctx = egui::Context::default();

        let _ = render_test_frame(&ctx, &mut app);
        let initial = app.overview_previews.tiles.len();
        assert!(initial > 0 && initial <= 2);
        assert!(app.overview_previews.tiles.contains_key(&0));
        for _ in 0..12 {
            let _ = render_test_frame(&ctx, &mut app);
        }
        assert!(app.overview_previews.tiles.len() > initial);
    }

    #[test]
    fn overview_reuses_dense_preview_meshes_until_the_document_changes() {
        let mut app = StudioApp::new_headless();
        let spread = app.session.active_spread_mut().unwrap();
        let text = spread
            .elements
            .iter()
            .find_map(|element| match element {
                CanvasElement::Text(frame) => Some(frame.as_ref().clone()),
                _ => None,
            })
            .unwrap();
        spread.elements = (0..128)
            .map(|index| {
                let mut frame = text.clone();
                frame.id = format!("overview-frame-{index}");
                frame.height = 180.0;
                CanvasElement::from(frame)
            })
            .collect();
        let active = app.session.state.active_spread_index;
        let neighboring = 1 - active;
        let neighboring_page = app.session.state.spreads[neighboring].pages[0].id.clone();
        let mut neighboring_elements = app.session.state.spreads[active].elements.clone();
        for element in &mut neighboring_elements {
            if let CanvasElement::Text(frame) = element {
                frame.page_id.clone_from(&neighboring_page);
            }
        }
        app.session.state.spreads[neighboring].elements = neighboring_elements;
        app.show_spread_overview = true;
        let ctx = egui::Context::default();
        let batches = |output: egui::FullOutput| {
            output
                .shapes
                .into_iter()
                .filter_map(|item| match item.shape {
                    egui::Shape::Mesh(mesh) if mesh.vertices.len() > 1024 => Some(mesh),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        render_test_frame(&ctx, &mut app);
        let first = batches(render_test_frame(&ctx, &mut app));
        let second = batches(render_test_frame(&ctx, &mut app));
        assert_eq!(first.len(), 2);
        assert_eq!(second.len(), 2);
        assert!(first.iter().all(|mesh| mesh.vertices.len() <= 128 * 4 * 4));
        assert!(first
            .iter()
            .zip(&second)
            .all(|(before, after)| std::sync::Arc::ptr_eq(before, after)));

        app.session.active_spread_mut().unwrap().elements.clear();
        app.session
            .commit_active_spread("Removed the dense preview frames.");
        let after_edit = batches(render_test_frame(&ctx, &mut app));
        assert_eq!(after_edit.len(), 1);
        assert!(std::sync::Arc::ptr_eq(&first[neighboring], &after_edit[0]));
    }

    #[test]
    fn links_sidebar_draws_visible_artwork_and_refreshes_after_deletion() {
        use recto_core::model::types::ImageElement;
        let mut app = StudioApp::new_headless();
        let spread = app.session.active_spread_mut().unwrap();
        let page_id = spread.pages[0].id.clone();
        spread.elements = (0..64)
            .map(|index| {
                CanvasElement::Image(Box::new(ImageElement {
                    id: format!("artwork-{index}"),
                    page_id: page_id.clone(),
                    ..Default::default()
                }))
            })
            .collect();
        app.session.commit_active_spread("Added artwork.");
        app.session.right_tab = RightTab::Links;
        app.show_spread_overview = true;
        let ctx = egui::Context::default();
        let _ = render_test_frame(&ctx, &mut app);
        let count_rows = |output: egui::FullOutput| {
            output.shapes.iter().filter(|item| {
                matches!(&item.shape, egui::Shape::Text(text) if text.galley.text().starts_with("artwork-"))
            }).count()
        };
        let short = count_rows(render_test_frame(&ctx, &mut app));
        app.session
            .active_spread_mut()
            .unwrap()
            .elements
            .extend((64..512).map(|index| {
                CanvasElement::Image(Box::new(ImageElement {
                    id: format!("artwork-{index}"),
                    page_id: page_id.clone(),
                    ..Default::default()
                }))
            }));
        app.session.commit_active_spread("Added more artwork.");
        let long = count_rows(render_test_frame(&ctx, &mut app));
        assert!(
            (1..64).contains(&short),
            "expected visible artwork rows, got {short}"
        );
        assert_eq!(short, long);
        app.session.select_single(Some("artwork-0"));
        assert_eq!(app.session.delete_selected(), 1);
        let _ = render_test_frame(&ctx, &mut app);
        assert_eq!(app.artwork_rows.indices.len(), 511);
    }

    #[test]
    fn pages_sidebar_only_builds_visible_spread_rows() {
        let mut app = StudioApp::new_headless();
        let spread = app.session.active_spread().unwrap().clone();
        app.session.state.active_spread_index = 0;
        app.session.state.spreads = vec![spread.clone(); 64];
        app.session.right_tab = RightTab::Pages;
        let ctx = egui::Context::default();
        let _ = render_test_frame(&ctx, &mut app);
        let count_rows = |output: egui::FullOutput| {
            output.shapes.iter().filter(|item| {
                matches!(&item.shape, egui::Shape::Text(text) if text.galley.text().starts_with("Spread ") && text.galley.text().contains(" · p"))
            }).count()
        };
        let short = count_rows(render_test_frame(&ctx, &mut app));
        app.session.state.spreads.resize(512, spread);
        let long = count_rows(render_test_frame(&ctx, &mut app));
        assert!(
            (1..64).contains(&short),
            "expected visible spread rows, got {short}"
        );
        assert_eq!(long, short);
        app.open_spread(450);
        let output = render_test_frame(&ctx, &mut app);
        assert!(output.shapes.iter().any(|item| {
            matches!(&item.shape, egui::Shape::Text(text) if text.galley.text().starts_with("Spread 451 · p"))
        }));
    }

    #[test]
    fn appearance_updates_shell_and_controls_in_light_and_oled() {
        let mut app = StudioApp::new_headless();
        let ctx = egui::Context::default();
        for (theme, expected_panel) in [
            (Theme::Light, Color32::from_rgb(0xf6, 0xf8, 0xfb)),
            (Theme::Oled, Color32::BLACK),
        ] {
            app.session.appearance.theme = theme;
            app.session.appearance.button_style = ButtonStyle::Minimal;
            app.session.appearance.accent = Accent::Jade;
            app.session.theme_dirty = true;
            app.session.modal = Some(ModalDialog::Appearance);
            let output = render_test_frame(&ctx, &mut app);
            let style = ctx.style_of(ctx.theme());
            assert_eq!(style.visuals.panel_fill, expected_panel);
            assert_eq!(
                style.visuals.widgets.inactive.weak_bg_fill,
                Color32::TRANSPARENT
            );
            assert_ne!(style.visuals.selection.stroke.color, ACCENT_CYAN);
            assert!(output.shapes.len() > 20);
        }
    }

    #[test]
    fn image_inspector_shows_image_controls_instead_of_text_or_fill_controls() {
        let mut app = StudioApp::new_headless();
        app.session.state.active_spread_index = 1;
        let image = app
            .session
            .active_spread_mut()
            .unwrap()
            .elements
            .iter_mut()
            .find_map(|element| match element {
                CanvasElement::Image(image) if image.id == "elem-img-left" => Some(image),
                _ => None,
            })
            .unwrap();
        image.src = format!(
            "<?xml version=\"1.0\"?><svg xmlns=\"http://www.w3.org/2000/svg\" width=\"12\" height=\"12\"><desc>{}</desc></svg>",
            "é".repeat(256 * 1024)
        )
        .into();
        app.session.select_single(Some("elem-img-left"));
        let ctx = egui::Context::default();
        let output = render_test_frame(&ctx, &mut app);
        let text: Vec<&str> = output
            .shapes
            .iter()
            .filter_map(|item| match &item.shape {
                egui::Shape::Text(text) => Some(text.galley.text()),
                _ => None,
            })
            .collect();
        assert!(text.contains(&"Place or relink image…"), "{text:?}");
        assert!(text.contains(&"Alternative text"));
        assert!(text.contains(&"Embedded artwork"));
        assert!(!text.contains(&"Live Color Wheel"));
    }

    #[test]
    fn inspecting_imported_values_preserves_geometry_and_typography() {
        let mut app = StudioApp::new_headless();
        app.session.state.active_spread_index = 1;
        let frame = app
            .session
            .active_spread_mut()
            .unwrap()
            .elements
            .iter_mut()
            .find_map(|element| match element {
                CanvasElement::Text(frame) => Some(frame),
                _ => None,
            })
            .unwrap();
        frame.width = 1050.0;
        frame.height = 3.5;
        frame.columns = 8;
        frame.font_size_pt = 3.75;
        frame.padding_mm = 125.0;
        let id = frame.id.clone();
        let expected = frame.clone();
        app.session.select_single(Some(&id));
        let revision = app.session.canvas_revision;
        let dirty = app.session.dirty;
        let ctx = egui::Context::default();
        for _ in 0..2 {
            render_test_frame(&ctx, &mut app);
        }
        let frame = |app: &StudioApp| {
            app.session
                .active_spread()
                .unwrap()
                .elements
                .iter()
                .find_map(|element| match element {
                    CanvasElement::Text(frame) if frame.id == id => Some(frame.clone()),
                    _ => None,
                })
                .unwrap()
        };
        assert_eq!(frame(&app), expected);
        assert_eq!(app.session.canvas_revision, revision);
        assert_eq!(app.session.dirty, dirty);

        assert!(app.session.resize_selected_live_mm(
            expected.x + 2.0,
            expected.y,
            expected.width,
            expected.height,
        ));
        assert_eq!(frame(&app).height, expected.height);
        assert_eq!(frame(&app).width, expected.width);
    }

    #[test]
    fn properties_scroll_resets_for_a_new_frame_and_stays_put_on_refresh() {
        let mut app = StudioApp::new_headless();
        app.session.state.active_spread_index = 1;
        app.session.select_single(Some("elem-img-left"));
        let ctx = egui::Context::default();
        let input = || egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(300.0, 150.0))),
            ..Default::default()
        };
        let render = |app: &mut StudioApp| {
            let mut offset = 0.0;
            let mut output = ctx.run_ui(input(), |ui| {
                offset = app.render_properties_inspector(ui).state.clamped_offset().y;
            });
            output.textures_delta.clear();
            offset
        };
        assert_eq!(render(&mut app), 0.0);
        let mut output = ctx.run_ui(input(), |ui| {
            egui::ScrollArea::vertical()
                .id_salt(RightTab::Properties.label())
                .vertical_scroll_offset(60.0)
                .show(ui, |ui| ui.add_space(500.0));
        });
        output.textures_delta.clear();
        assert_eq!(render(&mut app), 60.0);
        assert_eq!(render(&mut app), 60.0);

        app.session.select_single(Some("elem-headline-right"));
        assert_eq!(render(&mut app), 0.0);
    }

    #[test]
    fn vertical_alignment_remains_visible_in_a_narrow_properties_panel() {
        let mut app = StudioApp::new_headless();
        app.session.state.active_spread_index = 1;
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(205.0, 1000.0));
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| app.ui_text_frame_properties(ui, "elem-headline-right"),
        );
        output.textures_delta.clear();
        for caption in ["Vertical align", "Top"] {
            let (text, clip) = output
                .shapes
                .iter()
                .find_map(|item| match &item.shape {
                    egui::Shape::Text(text) if text.galley.text() == caption => {
                        Some((text, item.clip_rect))
                    }
                    _ => None,
                })
                .expect(caption);
            let bounds = Rect::from_min_size(text.pos, text.galley.size());
            assert!(
                clip.intersect(screen).expand(1.0).contains_rect(bounds),
                "{caption} is clipped"
            );
        }
    }

    #[test]
    fn compact_inspector_keeps_transform_labels_inside_the_dock() {
        let mut app = StudioApp::new_headless();
        app.session.select_single(Some("elem-headline-right"));
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(960.0, 600.0));
        for _ in 0..2 {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| app.render_ui_frame(ui),
            );
            output.textures_delta.clear();
            let mut dimensions_y = [0.0; 2];
            for label in [
                "Geometry & Transform · mm",
                "Width",
                "Height",
                "EPUB order",
                "Opacity",
            ] {
                let (text, clip) = output
                    .shapes
                    .iter()
                    .find_map(|shape| match &shape.shape {
                        egui::Shape::Text(text) if text.galley.text() == label => {
                            Some((text, shape.clip_rect))
                        }
                        _ => None,
                    })
                    .expect(label);
                assert!(
                    clip.intersect(screen)
                        .expand(1.0)
                        .contains_rect(Rect::from_min_size(text.pos, text.galley.size())),
                    "{label} is clipped"
                );
                match label {
                    "Width" => dimensions_y[0] = text.pos.y,
                    "Height" => dimensions_y[1] = text.pos.y,
                    _ => {}
                }
            }
            assert!((dimensions_y[0] - dimensions_y[1]).abs() < 1.0);
        }
    }

    #[test]
    fn right_page_object_is_hit_on_the_right_page() {
        let mut app = StudioApp::new_headless();
        app.session.state.active_spread_index = 1;
        let spread = app.session.active_spread().unwrap();
        let width = app.session.state.settings.width_mm;
        let headline = spread
            .elements
            .iter()
            .find(|item| item.id() == "elem-headline-right")
            .unwrap();
        let x = headline.x() + 5.0;
        let y = headline.y() + 5.0;
        assert_eq!(
            hit_test_selectable_element(spread, &app.session.state.layers, width, x + width, y)
                .unwrap()
                .id(),
            headline.id()
        );
        assert_ne!(
            hit_test_selectable_element(spread, &app.session.state.layers, width, x, y)
                .map(CanvasElement::id),
            Some(headline.id())
        );
    }

    #[test]
    fn resizing_keeps_a_text_preview_until_the_final_layout_is_ready() {
        let mut app = StudioApp::new_headless();
        let spread = app.session.active_spread_mut().unwrap();
        spread.master_spread_id = None;
        spread.elements.clear();
        let id = app
            .session
            .add_text_frame(23.0, 45.0, 110.0, 55.0, "Resize preview")
            .unwrap();
        let ctx = egui::Context::default();
        for _ in 0..3 {
            render_test_frame(&ctx, &mut app);
        }
        assert_eq!(app.gpu_cache.prepared_frame_size(&id), Some((110.0, 55.0)));

        app.gpu_cache.start_story_worker(&ctx);
        app.drag_resize = Some(DragResizeOrigin {
            handle: ResizeHandle::E,
            start_pointer_mm: (133.0, 45.0),
            start_bounds_mm: (23.0, 45.0, 110.0, 55.0),
            resized: true,
        });
        let mut mesh = None;
        for width in [105.0, 100.0, 90.0, 80.0] {
            assert!(app.session.resize_selected_live_mm(23.0, 45.0, width, 55.0));
            let _ = render_test_frame(&ctx, &mut app);
            assert_eq!(app.gpu_cache.prepared_frame_size(&id), Some((110.0, 55.0)));
            assert!(!app.gpu_cache.frame_layout_pending(&id));
            let current = app
                .gpu_cache
                .resize_preview_mesh()
                .expect("cached resize glyphs");
            // The first drag frame can grow the egui font atlas by
            // introducing the coordinate readout. Compare subsequent frames.
            if width <= 100.0 {
                if let Some(previous) = &mesh {
                    assert!(std::sync::Arc::ptr_eq(previous, &current));
                }
                mesh = Some(current);
            }
        }

        app.drag_resize = None;
        app.commit_control_edit("Updated geometry.");
        assert!(app.gpu_cache.frame_layout_pending(&id));
        assert_eq!(app.gpu_cache.prepared_frame_size(&id), Some((110.0, 55.0)));
        let _ = render_test_frame(&ctx, &mut app);
        assert!(app.gpu_cache.has_prepared_frame_glyphs(&id));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while app.gpu_cache.prepared_frame_size(&id) != Some((80.0, 55.0)) {
            let _ = render_test_frame(&ctx, &mut app);
            assert!(
                std::time::Instant::now() < deadline,
                "final text layout did not arrive"
            );
            std::thread::sleep(std::time::Duration::from_millis(4));
        }
        assert!(app.session.undo());
        assert_eq!(
            app.session
                .active_spread()
                .unwrap()
                .elements
                .last()
                .unwrap()
                .width(),
            110.0
        );
    }

    #[test]
    fn linked_edit_is_applied_only_after_worker_completion() {
        let mut app = StudioApp::new_headless();
        let source = app
            .session
            .add_text_frame(15.0, 20.0, 110.0, 70.0, "Original story")
            .unwrap();
        let target = app
            .session
            .add_text_frame(15.0, 100.0, 110.0, 70.0, "")
            .unwrap();
        app.session.link_empty_text_frame(&source, &target).unwrap();
        let ctx = egui::Context::default();
        app.ui_context = Some(ctx);
        let finish = |app: &mut StudioApp| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while app.linked_edit.is_some() {
                app.finish_linked_edit();
                assert!(std::time::Instant::now() < deadline);
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        };
        let revision = app.session.canvas_revision;
        app.apply_text_edit(&source, "Revised story");
        assert!(app.linked_edit.is_some());
        assert_eq!(app.session.canvas_revision, revision);
        finish(&mut app);
        assert_eq!(app.session.canvas_revision, revision + 1);
        let source_text = |app: &StudioApp| {
            app.session
                .active_spread()
                .unwrap()
                .elements
                .iter()
                .find_map(|element| match element {
                    CanvasElement::Text(frame) if frame.id == source => Some(frame.text.clone()),
                    _ => None,
                })
                .unwrap()
        };
        assert_eq!(source_text(&app), "Revised story");
        app.apply_text_edit(&source, "Second revision");
        app.session
            .add_text_frame(20.0, 180.0, 100.0, 30.0, "Unrelated frame")
            .unwrap();
        finish(&mut app);
        assert_eq!(source_text(&app), "Second revision");
        assert!(app
            .session
            .active_spread()
            .unwrap()
            .elements
            .iter()
            .any(|element| {
                matches!(element, CanvasElement::Text(frame) if frame.text == "Unrelated frame")
            }));
        app.apply_text_edit(&source, "Conflicting draft");
        assert!(app.linked_edit.is_some());
        app.session.select_single(Some(&source));
        assert!(app.session.move_selected_mm(5.0, 0.0, false));
        finish(&mut app);
        assert_eq!(source_text(&app), "Second revision");
        assert_eq!(app.inline_text_buf, "Conflicting draft");
        assert!(matches!(app.session.modal, Some(ModalDialog::StoryEditor)));

        app.session.modal = None;
        let other_spread = usize::from(app.session.state.active_spread_index == 0);
        app.apply_text_edit(&source, "Revised while navigating");
        assert!(app.linked_edit.is_some());
        app.open_spread(other_spread);
        finish(&mut app);
        assert_eq!(
            app.session.preserved_spread_layout,
            Some((app.session.layout_revision, other_spread))
        );
    }

    #[test]
    fn double_click_types_into_the_composed_frame_without_replacing_its_copy() {
        let ctx = egui::Context::default();
        let mut app = StudioApp::new_headless();
        let id = app
            .session
            .add_text_frame(24.0, 50.0, 105.0, 55.0, "Visible copy")
            .unwrap();
        let _ = render_test_frame(&ctx, &mut app);
        let output = render_test_frame(&ctx, &mut app);
        let click = output
            .shapes
            .iter()
            .find_map(|item| match &item.shape {
                egui::Shape::Rect(shape)
                    if shape.stroke.color == ACCENT_CYAN
                        && shape.rect.width() > 70.0
                        && shape.rect.height() > 35.0 =>
                {
                    Some(shape.rect.min + Vec2::new(15.0, 8.0))
                }
                _ => None,
            })
            .expect("text frame outline");
        let send = |app: &mut StudioApp, events, time| {
            let mut input = desktop_input();
            input.time = Some(time);
            input.events = events;
            let mut output = ctx.run_ui(input, |ui| app.render_ui_frame(ui));
            output.textures_delta.clear();
        };
        for (step, pressed) in [true, false, true, false].into_iter().enumerate() {
            send(
                &mut app,
                vec![
                    egui::Event::PointerMoved(click),
                    egui::Event::PointerButton {
                        pos: click,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                1.0 + step as f64 * 0.05,
            );
        }
        assert_eq!(
            app.canvas_text_edit.as_ref().map(|edit| edit.id.as_str()),
            Some(id.as_str())
        );
        send(&mut app, vec![egui::Event::Text("X".into())], 1.3);
        send(&mut app, Vec::new(), 1.4);
        let draft = &app.canvas_text_edit.as_ref().unwrap().text;
        assert!(draft.contains('X'), "typed character must be inserted");
        assert_eq!(draft.replace('X', ""), "Visible copy");
        assert!(app.gpu_cache.editing_lines(&id).iter().any(|line| {
            line.segments
                .iter()
                .any(|segment| segment.text.contains('X'))
        }));
    }

    #[test]
    fn native_text_is_painted_and_canvas_editor_commits_to_the_frame() {
        let mut app = StudioApp::new_headless();
        let id = app
            .session
            .add_text_frame(23.0, 45.0, 110.0, 55.0, "Visible")
            .unwrap();
        let ctx = egui::Context::default();
        let _ = render_test_frame(&ctx, &mut app);
        let output = render_test_frame(&ctx, &mut app);
        assert!(output
            .shapes
            .iter()
            .any(|item| matches!(&item.shape, egui::Shape::Mesh(_))));
        assert!(app.gpu_cache.has_prepared_text("Visible"));
        app.canvas_text_edit = Some(CanvasTextEdit {
            id: id.clone(),
            text: "Edited".into(),
            focus: true,
            focus_click: None,
            selection_anchor: None,
        });
        let _ = render_test_frame(&ctx, &mut app);
        let input = egui::TextEdit::load_state(&ctx, egui::Id::unique(("canvas_story_input", &id)))
            .unwrap();
        assert!(input.cursor.char_range().unwrap().is_empty());
        let _ = render_test_frame(&ctx, &mut app);
        assert!(app
            .gpu_cache
            .editing_lines(&id)
            .iter()
            .any(|line| { line.segments.iter().any(|segment| segment.text == "Edited") }));
        assert!(app.session.active_spread().unwrap().elements.iter().any(|element| {
            matches!(element, CanvasElement::Text(frame) if frame.id == id && frame.text == "Visible")
        }));
        app.finish_canvas_text_edit();
        assert!(!app.gpu_cache.has_prepared_text("Visible"));
        assert!(app
            .session
            .active_spread()
            .unwrap()
            .elements
            .iter()
            .any(|element| matches!(
                element, CanvasElement::Text(frame) if frame.id == id && frame.text == "Edited"
            )));
    }

    #[test]
    fn text_layout_control_preserves_other_prepared_frames() {
        let mut app = StudioApp::new_headless();
        let neighbor = app
            .session
            .add_text_frame(25.0, 30.0, 90.0, 40.0, "Neighbor")
            .unwrap();
        let target = app
            .session
            .add_text_frame(25.0, 80.0, 90.0, 40.0, "Target")
            .unwrap();
        let ctx = egui::Context::default();
        let _ = render_test_frame(&ctx, &mut app);
        let _ = render_test_frame(&ctx, &mut app);
        assert!(app.gpu_cache.has_prepared_text("Neighbor"));
        assert!(app.gpu_cache.has_prepared_text("Target"));
        let Some(CanvasElement::Text(frame)) = app
            .session
            .active_spread_mut()
            .unwrap()
            .elements
            .iter_mut()
            .find(|item| item.id() == target)
        else {
            panic!("expected target text frame")
        };
        frame.columns = 2;
        frame.column_gutter_mm = 7.0;
        app.gpu_cache.start_story_worker(&ctx);
        app.commit_control_edit("Updated text frame.");
        assert!(app.gpu_cache.prepared_frame_size(&neighbor).is_some());
        assert!(!app.gpu_cache.has_prepared_text("Target"));
        assert!(app.gpu_cache.frame_layout_pending(&target));

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !app.gpu_cache.has_prepared_text("Target") {
            let _ = render_test_frame(&ctx, &mut app);
            assert!(app.gpu_cache.prepared_frame_size(&neighbor).is_some());
            assert!(
                std::time::Instant::now() < deadline,
                "updated text never appeared"
            );
            std::thread::sleep(std::time::Duration::from_millis(4));
        }
        assert!(app.session.undo());
        assert!(app.session.active_spread().unwrap().elements.iter().any(|item| {
            matches!(item, CanvasElement::Text(frame) if frame.id == target && frame.columns == 1)
        }));
    }

    #[test]
    fn clicking_below_the_first_line_on_a_drop_cap_positions_the_caret_in_the_initial() {
        let story = recto_core::story::plain_story(
            "The first letter occupies several lines. The text continues beside it.",
            None,
        );
        let frame = recto_core::model::types::TextElement {
            width: 70.0,
            height: 60.0,
            drop_cap_lines: Some(3),
            ..Default::default()
        };
        let layout = recto_layout::layout_story_paragraphs(
            &story.paragraphs,
            &frame,
            &[],
            &[],
            &recto_layout::fonts::FontManager::new(),
            0.0,
            &Default::default(),
        );
        let first = &layout.lines[0];
        let cap = &first.segments[0];
        let y = (first.y + cap.baseline_offset_mm) as f32;
        for (fraction, expected) in [(0.2, 0), (0.8, 1)] {
            let position = Pos2::new((cap.x + fraction * cap.width) as f32, y);
            let caret = canvas_edit_hit(&layout.lines, position).unwrap();
            assert_eq!(usize::from(caret.index), expected);
        }
    }

    #[test]
    fn undo_on_another_spread_keeps_the_visible_text_preview() {
        let mut app = StudioApp::new_headless();
        app.open_spread(0);
        let visible = app
            .session
            .add_text_frame(25.0, 30.0, 98.0, 40.0, "Visible")
            .unwrap();
        app.open_spread(1);
        app.session
            .add_text_frame(25.0, 30.0, 98.0, 40.0, "Elsewhere")
            .unwrap();
        app.open_spread(0);
        let ctx = egui::Context::default();
        let _ = render_test_frame(&ctx, &mut app);
        let _ = render_test_frame(&ctx, &mut app);
        assert!(app.gpu_cache.has_prepared_text("Visible"));
        app.gpu_cache.start_story_worker(&ctx);
        assert!(app.session.undo());
        assert_eq!(
            app.session.preserved_spread_layout,
            Some((app.session.layout_revision, 0))
        );
        let _ = render_test_frame(&ctx, &mut app);
        assert!(app.gpu_cache.prepared_frame_size(&visible).is_some());
        assert!(!app.gpu_cache.frame_layout_pending(&visible));
        assert!(app.session.redo());
        let _ = render_test_frame(&ctx, &mut app);
        assert!(app.gpu_cache.prepared_frame_size(&visible).is_some());
        assert!(!app.gpu_cache.frame_layout_pending(&visible));
    }

    #[test]
    fn background_worker_prepares_text_after_switching_spreads() {
        let mut app = StudioApp::new_headless();
        app.session
            .add_text_frame(25.0, 30.0, 98.0, 40.0, "Background")
            .unwrap();
        let ctx = egui::Context::default();
        app.gpu_cache.start_story_worker(&ctx);
        let output = render_test_frame(&ctx, &mut app);
        assert!(!output.shapes.is_empty());
        let active = app.session.state.active_spread_index;
        app.open_spread(0);
        let _ = render_test_frame(&ctx, &mut app);
        app.open_spread(active);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !app.gpu_cache.has_prepared_text("Background") {
            let _ = render_test_frame(&ctx, &mut app);
            assert!(
                std::time::Instant::now() < deadline,
                "spread text never appeared"
            );
            std::thread::sleep(std::time::Duration::from_millis(4));
        }
    }

    #[test]
    #[ignore = "reports drag and release timing for a large publication"]
    fn report_large_spread_drag_times() {
        if let Some(path) = std::env::var_os("RECTO_BENCHMARK_PUBLICATION") {
            let path = std::path::PathBuf::from(path);
            let mut app = StudioApp::new_headless();
            let start = std::time::Instant::now();
            if path.extension().is_some_and(|ext| ext == "recto") {
                app.session.open_project_path(&path).unwrap();
            } else {
                app.session.import_path(&path).unwrap();
            }
            let (index, id) = app
                .session
                .state
                .spreads
                .iter()
                .enumerate()
                .flat_map(|(index, spread)| {
                    spread.elements.iter().map(move |element| (index, element))
                })
                .filter_map(|(index, element)| match element {
                    CanvasElement::Text(frame) if !frame.locked && !frame.text.is_empty() => {
                        Some((index, frame))
                    }
                    _ => None,
                })
                .max_by_key(|(_, frame)| frame.text.len())
                .map(|(index, frame)| (index, frame.id.clone()))
                .expect("benchmark publication needs an editable text frame");
            app.open_spread(index);
            println!(
                "Prepared {} spreads in {:.2} ms",
                app.session.state.spreads.len(),
                start.elapsed().as_secs_f64() * 1000.0
            );
            if std::env::var_os("RECTO_BENCHMARK_SPREAD_ONLY").is_some() {
                measure_spread_drag(app, &id, true, false);
                return;
            }
            let linked_frame = app.session.state.spreads.iter().enumerate().rev().find_map(
                |(spread_index, spread)| {
                    spread.elements.iter().find_map(|element| match element {
                        CanvasElement::Text(frame)
                            if !frame.locked
                                && frame.prev_frame_id.is_some()
                                && !frame.text.is_empty() =>
                        {
                            Some((spread_index, frame.id.clone(), frame.text.clone()))
                        }
                        _ => None,
                    })
                },
            );
            if let Some((linked_spread, frame_id, original)) = linked_frame {
                let ctx = egui::Context::default();
                app.open_spread(linked_spread);
                for _ in 0..3 {
                    let output = render_test_frame(&ctx, &mut app);
                    let _ = ctx.tessellate(output.shapes, output.pixels_per_point);
                }
                let revision = app.session.canvas_revision;
                let revised = format!("Revised. {original}");
                let start = std::time::Instant::now();
                app.apply_text_edit(&frame_id, &revised);
                let queue_ms = start.elapsed().as_secs_f64() * 1000.0;
                assert!(app.linked_edit.is_some());
                let mut max_frame_ms = 0.0_f64;
                while app.linked_edit.is_some() {
                    let before = std::time::Instant::now();
                    let output = render_test_frame(&ctx, &mut app);
                    let _ = ctx.tessellate(output.shapes, output.pixels_per_point);
                    max_frame_ms = max_frame_ms.max(before.elapsed().as_secs_f64() * 1000.0);
                    assert!(start.elapsed() < std::time::Duration::from_secs(30));
                    if app.linked_edit.is_some() {
                        std::thread::sleep(std::time::Duration::from_millis(8));
                    }
                }
                assert_eq!(
                    app.session.canvas_revision,
                    revision + 1,
                    "{}",
                    app.session.status_message
                );
                let edit_ms = start.elapsed().as_secs_f64() * 1000.0;
                let repeat = app
                    .session
                    .active_spread()
                    .and_then(|spread| {
                        spread.elements.iter().find_map(|element| match element {
                            CanvasElement::Text(frame) if frame.id == frame_id => {
                                Some(format!("Further revision. {}", frame.text))
                            }
                            _ => None,
                        })
                    })
                    .expect("edited frame remains on the spread");
                let trusted = app
                    .session
                    .validated_linked_head()
                    .expect("first edit verified the story");
                let prepare = |head| {
                    StudioSession::prepare_linked_text_edit(
                        &app.session.state,
                        &app.session.fonts,
                        &frame_id,
                        &repeat,
                        head,
                    )
                    .unwrap()
                };
                let mut timings = [Vec::new(), Vec::new()];
                for sample in 0..3 {
                    let mut results = [None, None];
                    for mode in [sample % 2, 1 - sample % 2] {
                        let start = std::time::Instant::now();
                        let result = prepare((mode == 1).then_some(trusted));
                        timings[mode].push(start.elapsed().as_secs_f64() * 1000.0);
                        results[mode] = Some(result);
                    }
                    assert!(
                        results[0] == results[1],
                        "Incremental reflow differs from full reflow."
                    );
                }
                timings
                    .iter_mut()
                    .for_each(|values| values.sort_by(f64::total_cmp));
                println!(
                    "Repeat linked edit preparation median: full {:.2} ms, incremental {:.2} ms",
                    timings[0][1], timings[1][1],
                );
                let undo = std::time::Instant::now();
                assert!(app.session.undo());
                println!(
                    "Linked story edit queued in {queue_ms:.2} ms, slowest CPU frame {max_frame_ms:.2} ms, applied in {edit_ms:.2} ms, undo {:.2} ms",
                    undo.elapsed().as_secs_f64() * 1000.0
                );
                app.open_spread(index);
            }
            measure_spread_drag(app, &id, true, true);
            return;
        }
        report_spread_drag(false);
        report_spread_drag(true);
    }

    fn report_spread_drag(background: bool) {
        let mut app = StudioApp::new_headless();
        let id = app
            .session
            .add_text_frame(
                18.0,
                35.0,
                140.0,
                140.0,
                &"Editable book text. ".repeat(160),
            )
            .unwrap();
        let mut document = app.session.state.clone();
        let mut spread = app.session.active_spread().unwrap().clone();
        for index in 0..64 {
            let Some(CanvasElement::Text(frame)) = spread.elements.last() else {
                panic!("expected selected text frame");
            };
            let mut copy = frame.as_ref().clone();
            copy.id = format!("benchmark-frame-{index}");
            copy.x = 18.0 + f64::from(index % 8) * 22.0;
            copy.y = 34.0 + f64::from(index / 8) * 26.0;
            copy.width = 20.0;
            copy.height = 24.0;
            spread.elements.insert(0, CanvasElement::from(copy));
        }
        document.spreads.resize(256, spread.clone());
        document.spreads[0] = spread;
        document.active_spread_index = 0;
        app.session.replace_state(document, None, "Benchmark");
        measure_spread_drag(app, &id, background, false);
    }

    fn prepare_interaction_frame(ctx: &egui::Context, output: egui::FullOutput) {
        #[cfg(target_os = "windows")]
        let _ =
            crate::d3d11_host::prepare_frame_meshes(ctx, output.shapes, output.pixels_per_point);
        #[cfg(not(target_os = "windows"))]
        let _ = ctx.tessellate(output.shapes, output.pixels_per_point);
    }

    fn measure_spread_drag(mut app: StudioApp, id: &str, background: bool, export_pdf: bool) {
        let item = app
            .session
            .active_spread()
            .unwrap()
            .elements
            .iter()
            .find(|item| item.id() == id)
            .unwrap();
        let (x, y) = (item.x(), item.y());
        app.session.select_single(Some(id));
        app.drag_move = Some(DragMoveOrigin::new(
            &app.session,
            id.to_owned(),
            (x, y),
            (x, y),
        ));
        let ctx = egui::Context::default();
        if background {
            app.gpu_cache.start_story_worker(&ctx);
        }
        ctx.tessellation_options_mut(|options| options.feathering = false);
        // Warm the native chrome and font atlas before switching to an unrendered spread.
        app.show_spread_overview = true;
        for _ in 0..3 {
            let output = render_test_frame(&ctx, &mut app);
            prepare_interaction_frame(&ctx, output);
        }
        app.show_spread_overview = false;
        let trace_first_frame = std::env::var_os("RECTO_LOG_FRAME_TIMES").is_some();
        app.measure_frame_sections = trace_first_frame;
        app.gpu_cache.measure_canvas_stages = trace_first_frame;
        let began = std::time::Instant::now();
        let mut settled = None;
        let mut composition_wait_frames = 0;
        let mut glyph_wait_frames = 0;
        let mut durations = Vec::new();
        let mut first_frame = 0.0;
        for step in 0..84 {
            let start = std::time::Instant::now();
            let position = app
                .session
                .preview_frame_move(x + f64::from(step) * 0.35, y, true)
                .unwrap();
            app.drag_move.as_mut().unwrap().position_mm = position;
            let after_move = start.elapsed();
            let output = render_test_frame(&ctx, &mut app);
            let after_ui = start.elapsed();
            prepare_interaction_frame(&ctx, output);
            let duration = start.elapsed();
            if duration.as_millis() >= 100 {
                println!(
                    "Slow frame {step}: move {:.1} ms, UI {:.1} ms, mesh preparation {:.1} ms",
                    after_move.as_secs_f64() * 1000.0,
                    (after_ui - after_move).as_secs_f64() * 1000.0,
                    (duration - after_ui).as_secs_f64() * 1000.0,
                );
            }
            if settled.is_none() && !app.gpu_cache.preparing_text() {
                settled = Some(began.elapsed().as_secs_f64() * 1000.0);
            }
            let (composition_pending, glyphs_pending) = app.gpu_cache.preview_work_pending();
            composition_wait_frames += usize::from(composition_pending);
            glyph_wait_frames += usize::from(glyphs_pending);
            if step == 0 {
                first_frame = duration.as_secs_f64() * 1000.0;
                if trace_first_frame {
                    for (section, elapsed) in app.take_frame_timings() {
                        println!("  {section}: {:.2} ms", elapsed.as_secs_f64() * 1000.0);
                    }
                    app.measure_frame_sections = false;
                    app.gpu_cache.measure_canvas_stages = false;
                }
            }
            if step >= 12 {
                durations.push(duration.as_secs_f64() * 1000.0);
            }
        }
        println!(
            "Background composition {background}: first spread frame {first_frame:.2} ms, settled by {settled:?} ms"
        );
        println!("Frames awaiting story composition: {composition_wait_frames}; awaiting glyph preparation: {glyph_wait_frames}");
        durations.sort_by(f64::total_cmp);
        let start = std::time::Instant::now();
        let position = app.drag_move.take().unwrap().position_mm;
        assert!(app
            .session
            .move_selected_live_mm(position.0, position.1, false));
        app.session.commit_frame_move("Moved selected frame.");
        app.gpu_cache.finish_frame_move(&app.session);
        let output = render_test_frame(&ctx, &mut app);
        prepare_interaction_frame(&ctx, output);
        println!(
            "Dense spread drag CPU p50 {:.2} ms, p95 {:.2} ms, max {:.2} ms, release {:.2} ms",
            durations[durations.len() / 2],
            durations[durations.len() * 95 / 100],
            durations[durations.len() - 1],
            start.elapsed().as_secs_f64() * 1000.0
        );
        if background {
            measure_frame_resize(&ctx, &mut app, id);
        }
        for (action, restore) in [
            (
                "undo",
                StudioSession::undo as fn(&mut StudioSession) -> bool,
            ),
            ("redo", StudioSession::redo),
        ] {
            let start = std::time::Instant::now();
            assert!(restore(&mut app.session));
            let restored = start.elapsed();
            let output = render_test_frame(&ctx, &mut app);
            prepare_interaction_frame(&ctx, output);
            println!(
                "{action}: state {:.2} ms, first frame {:.2} ms total",
                restored.as_secs_f64() * 1000.0,
                start.elapsed().as_secs_f64() * 1000.0
            );
        }
        if background {
            if std::env::var_os("RECTO_BENCHMARK_REVISIT").is_some() {
                measure_spread_revisit(&ctx, &mut app, id);
            }
            let directory = tempfile::tempdir().unwrap();
            let target = directory.path().join("benchmark.recto");
            let start = std::time::Instant::now();
            app.start_project_save(&ctx, target.clone());
            let scheduled = start.elapsed();
            assert!(app.project_save.is_some());
            let output = render_test_frame(&ctx, &mut app);
            prepare_interaction_frame(&ctx, output);
            let painted = start.elapsed();
            while app.project_save.is_some() {
                app.finish_project_save(&ctx);
                assert!(
                    // The dense fixture writes over 200 MiB even in a debug build.
                    start.elapsed() < std::time::Duration::from_secs(120),
                    "benchmark save timed out"
                );
                std::thread::sleep(std::time::Duration::from_millis(4));
            }
            assert_eq!(app.session.current_file.as_ref(), Some(&target));
            println!(
                "save: queued in {:.2} ms, first frame {:.2} ms, wrote {} bytes in {:.2} ms",
                scheduled.as_secs_f64() * 1000.0,
                painted.as_secs_f64() * 1000.0,
                std::fs::metadata(&target).unwrap().len(),
                start.elapsed().as_secs_f64() * 1000.0
            );
            app.session.pdf_proof_mode = true;
            let start = std::time::Instant::now();
            let output = render_test_frame(&ctx, &mut app);
            prepare_interaction_frame(&ctx, output);
            let first_frame = start.elapsed();
            while let Some(message) = app.gpu_cache.proof_message(&app.session) {
                assert_eq!(message, "Rendering PDF proof…");
                assert!(
                    start.elapsed() < std::time::Duration::from_secs(30),
                    "benchmark proof timed out"
                );
                std::thread::sleep(std::time::Duration::from_millis(10));
                let _ = render_test_frame(&ctx, &mut app);
            }
            println!(
                "PDF proof: first frame {:.2} ms, preview ready in {:.2} ms",
                first_frame.as_secs_f64() * 1000.0,
                start.elapsed().as_secs_f64() * 1000.0
            );
            if export_pdf {
                app.session.pdf_proof_mode = false;
                let _ = render_test_frame(&ctx, &mut app);
                let exports = [
                    (
                        "benchmark.pdf",
                        PublicationExport::Pdf(StudioSession::pdf_preset("screen")),
                    ),
                    ("benchmark.zip", PublicationExport::PrintPackage),
                ];
                for (filename, export) in exports {
                    let label = export.label();
                    let path = directory.path().join(filename);
                    let start = std::time::Instant::now();
                    app.start_document_write(&ctx, path.clone(), Some(export));
                    let queued = start.elapsed();
                    assert!(app.project_save.is_some());
                    let output = render_test_frame(&ctx, &mut app);
                    prepare_interaction_frame(&ctx, output);
                    let first_frame = start.elapsed();
                    let mut slowest_frame = first_frame.saturating_sub(queued);
                    while app.project_save.is_some() {
                        let frame_start = std::time::Instant::now();
                        app.finish_project_save(&ctx);
                        assert!(
                            start.elapsed().as_secs() < 180,
                            "benchmark {label} export timed out"
                        );
                        let output = render_test_frame(&ctx, &mut app);
                        prepare_interaction_frame(&ctx, output);
                        slowest_frame = slowest_frame.max(frame_start.elapsed());
                        std::thread::sleep(std::time::Duration::from_millis(16));
                    }
                    let finished = start.elapsed();
                    assert_eq!(app.session.current_file.as_ref(), Some(&target));
                    assert!(
                        app.session.status_message.starts_with("Exported"),
                        "{}",
                        app.session.status_message
                    );
                    if filename.ends_with(".pdf") {
                        let pages =
                            recto_export::count_pdf_pages(std::fs::read(&path).unwrap()).unwrap();
                        assert_eq!(
                            pages,
                            app.session
                                .state
                                .spreads
                                .iter()
                                .map(|spread| spread.pages.len())
                                .sum::<usize>()
                        );
                    }
                    println!(
                        "{label} export: queued in {:.2} ms, first frame {:.2} ms, slowest CPU frame {:.2} ms, wrote {} bytes in {:.2} ms",
                        queued.as_secs_f64() * 1000.0,
                        first_frame.as_secs_f64() * 1000.0,
                        slowest_frame.as_secs_f64() * 1000.0,
                        path.metadata().unwrap().len(),
                        finished.as_secs_f64() * 1000.0
                    );
                }
            }
        }
    }

    fn measure_spread_revisit(ctx: &egui::Context, app: &mut StudioApp, id: &str) {
        let current = app.session.state.active_spread_index;
        let other = if current > 0 {
            current - 1
        } else {
            current + 1
        };
        assert!(other < app.session.state.spreads.len());
        let settle = |app: &mut StudioApp| {
            let start = std::time::Instant::now();
            loop {
                prepare_interaction_frame(ctx, render_test_frame(ctx, app));
                if !app.gpu_cache.preparing_text() {
                    return start.elapsed().as_secs_f64() * 1000.0;
                }
                assert!(
                    start.elapsed().as_secs() < 15,
                    "spread preview did not settle"
                );
                std::thread::sleep(std::time::Duration::from_millis(4));
            }
        };
        settle(app);
        assert!(app.gpu_cache.has_prepared_frame_glyphs(id));
        let mut samples = [Vec::new(), Vec::new()];
        for retain in [true, false, false, true, true, false] {
            app.open_spread(other);
            settle(app);
            if !retain {
                app.gpu_cache.discard_recent_glyphs_for_benchmark();
            }
            app.open_spread(current);
            samples[usize::from(retain)].push(settle(app));
            assert!(app.gpu_cache.has_prepared_frame_glyphs(id));
        }
        for timings in &mut samples {
            timings.sort_by(f64::total_cmp);
        }
        println!(
            "Spread revisit settled median: rebuild glyphs {:.2} ms, retained glyphs {:.2} ms",
            samples[0][1], samples[1][1]
        );
    }

    fn measure_frame_resize(ctx: &egui::Context, app: &mut StudioApp, id: &str) {
        let item = app
            .session
            .active_spread()
            .unwrap()
            .elements
            .iter()
            .find(|element| element.id() == id)
            .unwrap();
        let (x, y, width, height) = (item.x(), item.y(), item.width(), item.height());
        app.drag_resize = Some(DragResizeOrigin {
            handle: ResizeHandle::E,
            start_pointer_mm: (x + width, y),
            start_bounds_mm: (x, y, width, height),
            resized: true,
        });
        let mut durations = Vec::new();
        for step in 1..=60 {
            let start = std::time::Instant::now();
            assert!(app.session.resize_selected_live_mm(
                x,
                y,
                width + f64::from(step) * 0.25,
                height
            ));
            let output = render_test_frame(ctx, app);
            prepare_interaction_frame(ctx, output);
            durations.push(start.elapsed().as_secs_f64() * 1000.0);
        }
        let start = std::time::Instant::now();
        app.drag_resize = None;
        app.commit_control_edit("Updated geometry.");
        let output = render_test_frame(ctx, app);
        prepare_interaction_frame(ctx, output);
        let release = start.elapsed();
        while app.gpu_cache.prepared_frame_size(id) != Some((width + 15.0, height)) {
            assert!(
                start.elapsed().as_secs() < 15,
                "resize layout did not settle"
            );
            std::thread::sleep(std::time::Duration::from_millis(8));
            let _ = render_test_frame(ctx, app);
        }
        durations.sort_by(f64::total_cmp);
        println!(
            "Frame resize CPU p95 {:.2} ms, max {:.2} ms, release {:.2} ms, final layout {:.2} ms after release",
            durations[durations.len() * 95 / 100],
            durations[durations.len() - 1],
            release.as_secs_f64() * 1000.0,
            start.elapsed().as_secs_f64() * 1000.0,
        );
    }

    #[test]
    #[ignore = "measures editor CPU frame times on a spread with large embedded images"]
    fn report_artwork_heavy_drag_times() {
        use recto_core::model::types::ImageElement;
        use std::time::{Duration, Instant};

        let print_ui_timings = |app: &mut StudioApp| {
            for (section, elapsed) in app.take_frame_timings() {
                eprintln!(
                    "[recto-ui] {section} {:.2} ms",
                    elapsed.as_secs_f64() * 1000.0
                );
            }
        };
        let mut app = StudioApp::new_headless();
        let ctx = egui::Context::default();
        // Match the desktop pipeline, including composition of inherited text.
        app.gpu_cache.start_story_worker(&ctx);
        app.gpu_cache.start_artwork_worker().unwrap();
        let spread = app.session.active_spread_mut().unwrap();
        let page_id = spread.pages[0].id.clone();
        spread.elements.clear();
        let mut source_bytes = 0;
        for index in 0..12 {
            let side = 1024;
            // Deterministic noise makes the embedded PNG large enough to expose source copies.
            let mut seed = index + 1_u32;
            let mut pixels = vec![255; side * side * 4];
            for pixel in pixels.as_chunks_mut::<4>().0 {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                pixel[..3].copy_from_slice(&seed.to_le_bytes()[..3]);
            }
            let png =
                recto_layout::color::encode_rgba_png(side as u32, side as u32, &pixels).unwrap();
            let src = format!(
                "data:image/png;base64,{}",
                recto_layout::fonts::encode_base64(&png)
            );
            source_bytes += src.len();
            spread.elements.push(CanvasElement::from(ImageElement {
                id: format!("benchmark-artwork-{index}"),
                page_id: page_id.clone(),
                x: 10.0 + f64::from(index % 4) * 45.0,
                y: 24.0 + f64::from(index / 4) * 65.0,
                width: 42.0,
                height: 56.0,
                opacity: 1.0,
                src: src.into(),
                ..Default::default()
            }));
        }
        app.session
            .commit_active_spread("Prepared artwork fixture.");
        app.show_spread_overview = true;
        for _ in 0..3 {
            let output = render_test_frame(&ctx, &mut app);
            let _ = ctx.tessellate(output.shapes, output.pixels_per_point);
        }
        app.show_spread_overview = false;
        app.measure_frame_sections = true;
        app.gpu_cache.measure_canvas_stages = true;
        let opened_at = Instant::now();
        let output = render_test_frame(&ctx, &mut app);
        let open_ui = opened_at.elapsed();
        let _ = ctx.tessellate(output.shapes, output.pixels_per_point);
        let first_spread_ms = opened_at.elapsed().as_secs_f64() * 1000.0;
        let mut first_image_ms =
            (app.gpu_cache.loaded_artwork_count() > 0).then_some(first_spread_ms);
        print_ui_timings(&mut app);
        println!(
            "Artwork open mesh processing {:.2} ms",
            first_spread_ms - open_ui.as_secs_f64() * 1000.0
        );
        app.session.select_single(Some("benchmark-artwork-0"));
        let selected_at = Instant::now();
        let output = render_test_frame(&ctx, &mut app);
        let _ = ctx.tessellate(output.shapes, output.pixels_per_point);
        let select_ms = selected_at.elapsed().as_secs_f64() * 1000.0;
        if first_image_ms.is_none() && app.gpu_cache.loaded_artwork_count() > 0 {
            first_image_ms = Some(opened_at.elapsed().as_secs_f64() * 1000.0);
        }
        print_ui_timings(&mut app);
        let position = (10.0, 24.0);
        app.drag_move = Some(DragMoveOrigin::new(
            &app.session,
            "benchmark-artwork-0".into(),
            position,
            position,
        ));
        let start = Instant::now();
        let mut frame_times = Vec::new();
        while app.gpu_cache.loaded_artwork_count() < 12 {
            let frame_start = Instant::now();
            let x = 10.0 + (frame_times.len() % 24) as f64 * 0.3;
            app.drag_move.as_mut().unwrap().position_mm =
                app.session.preview_frame_move(x, 24.0, false).unwrap();
            let output = render_test_frame(&ctx, &mut app);
            let before_mesh = frame_start.elapsed();
            let _ = ctx.tessellate(output.shapes, output.pixels_per_point);
            let frame_time = frame_start.elapsed();
            if first_image_ms.is_none() && app.gpu_cache.loaded_artwork_count() > 0 {
                first_image_ms = Some(opened_at.elapsed().as_secs_f64() * 1000.0);
            }
            frame_times.push(frame_time.as_secs_f64() * 1000.0);
            if frame_times.len() == 1 {
                app.measure_frame_sections = false;
                app.gpu_cache.measure_canvas_stages = false;
                print_ui_timings(&mut app);
                println!(
                    "Artwork first drag mesh processing {:.2} ms",
                    frame_time.saturating_sub(before_mesh).as_secs_f64() * 1000.0
                );
            }
            assert!(
                start.elapsed() < Duration::from_secs(60),
                "artwork previews did not finish"
            );
            std::thread::sleep(Duration::from_millis(8));
        }
        let first = frame_times.first().copied().unwrap_or_default();
        frame_times.sort_by(f64::total_cmp);
        println!(
            "Artwork preview textures: {} bytes",
            app.gpu_cache.loaded_artwork_bytes()
        );
        println!(
            "First artwork preview ready in {:.2} ms",
            first_image_ms.unwrap()
        );
        println!(
            "Artwork drag with {source_bytes} embedded bytes: open {first_spread_ms:.2} ms, select {select_ms:.2} ms, first drag {:.2} ms, p95 {:.2} ms, max {:.2} ms, previews settled in {:.2} s",
            first,
            frame_times.get(frame_times.len() * 95 / 100).copied().unwrap_or_default(),
            frame_times.last().copied().unwrap_or_default(),
            opened_at.elapsed().as_secs_f64()
        );

        app.drag_move = None;
        let original = app.session.state.active_spread_index;
        app.session.add_page();
        let other = app.session.state.active_spread_index;
        assert_ne!(other, original);
        prepare_interaction_frame(&ctx, render_test_frame(&ctx, &mut app));
        let retained_count = app.gpu_cache.loaded_artwork_count();
        assert_eq!(retained_count, 12);
        let started = Instant::now();
        app.open_spread(original);
        prepare_interaction_frame(&ctx, render_test_frame(&ctx, &mut app));
        assert_eq!(app.gpu_cache.loaded_artwork_count(), retained_count);
        println!(
            "Artwork spread revisit: {retained_count} textures retained, first frame {:.2} ms",
            started.elapsed().as_secs_f64() * 1000.0
        );
    }

    #[test]
    #[ignore = "measures CPU time while scrolling a dense 256-spread overview"]
    fn report_dense_overview_scroll_times() {
        let mut app = StudioApp::new_headless();
        let spread = app.session.active_spread_mut().unwrap();
        let template = spread
            .elements
            .iter()
            .find_map(|element| match element {
                CanvasElement::Text(frame) => Some(frame.as_ref().clone()),
                _ => None,
            })
            .unwrap();
        spread.elements = (0..128)
            .map(|index| {
                let mut frame = template.clone();
                frame.id = format!("overview-scroll-{index}");
                frame.height = 120.0;
                frame.y = 20.0 + f64::from(index % 9) * 15.0;
                CanvasElement::from(frame)
            })
            .collect();
        let spread = spread.clone();
        app.session.state.spreads = vec![spread; 256];

        for retain_cache in [false, true] {
            app.overview_previews.tiles.clear();
            app.session.state.active_spread_index = 0;
            app.show_spread_overview = false;
            app.toggle_spread_overview();
            let ctx = egui::Context::default();
            for _ in 0..3 {
                let output = render_test_frame(&ctx, &mut app);
                let _ = ctx.tessellate(output.shapes, output.pixels_per_point);
            }
            let mut times = Vec::new();
            let mut furthest_tile = 0;
            for frame in 0..96 {
                let mut input = desktop_input();
                let travel = if (frame / 24) % 2 == 0 { -160.0 } else { 160.0 };
                input.events.extend([
                    egui::Event::PointerMoved(Pos2::new(580.0, 390.0)),
                    egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: Vec2::new(0.0, travel),
                        phase: egui::TouchPhase::Move,
                        source: egui::MouseWheelSource::Wheel,
                        modifiers: egui::Modifiers::NONE,
                    },
                ]);
                if !retain_cache {
                    app.overview_previews.tiles.clear();
                }
                let start = std::time::Instant::now();
                let mut output = ctx.run_ui(input, |ui| app.render_ui_frame(ui));
                output.textures_delta.clear();
                let _ = ctx.tessellate(output.shapes, output.pixels_per_point);
                times.push(start.elapsed().as_secs_f64() * 1000.0);
                furthest_tile = furthest_tile.max(
                    app.overview_previews
                        .tiles
                        .keys()
                        .copied()
                        .max()
                        .unwrap_or(0),
                );
            }
            assert!(
                furthest_tile >= 60,
                "the benchmark did not scroll through the book"
            );
            times.sort_by(f64::total_cmp);
            println!(
                "Overview cache {retain_cache}: 256 spreads × 128 text frames, p50 {:.2} ms, p95 {:.2} ms, max {:.2} ms",
                times[times.len() / 2],
                times[times.len() * 95 / 100],
                times.last().unwrap(),
            );
        }
    }

    #[test]
    #[ignore = "measures editor responsiveness during a large project open"]
    fn report_large_project_open_times() {
        use recto_core::model::types::TextElement;
        use std::time::{Duration, Instant};

        let fixture = tempfile::tempdir().unwrap();
        let path = fixture.path().join("large-publication.recto");
        let mut document = StudioSession::default();
        let template = document.state.spreads[0].clone();
        document.state.spreads = (0..256)
            .map(|index| {
                let mut spread = template.clone();
                spread.id = format!("benchmark-spread-{index}");
                spread.spread_index = index;
                spread.pages.truncate(1);
                let page = &mut spread.pages[0];
                page.id = format!("benchmark-page-{index}");
                page.page_number = index as u32 + 1;
                spread.elements = (0..16)
                    .map(|frame| {
                        CanvasElement::from(TextElement {
                            id: format!("benchmark-frame-{}", 16 * index + frame),
                            page_id: page.id.clone(),
                            x: 15.0 + f64::from(frame % 4) * 45.0,
                            y: 20.0 + f64::from(frame / 4) * 60.0,
                            width: 40.0,
                            height: 54.0,
                            opacity: 1.0,
                            text: "An editable line from the publication. ".repeat(64),
                            ..Default::default()
                        })
                    })
                    .collect();
                spread
            })
            .collect();
        document.state.active_spread_index = 0;
        let selection = std::env::var_os("RECTO_BENCHMARK_OPEN_WITH_SELECTION")
            .is_some()
            .then_some("benchmark-frame-0");
        document.select_single(selection);
        document.save_project_path(&path).unwrap();
        let bytes = std::fs::metadata(&path).unwrap().len();
        drop(document);

        let mut app = StudioApp::new_headless();
        let ctx = egui::Context::default();
        app.gpu_cache.start_story_worker(&ctx);
        let mut sections = Vec::new();
        let mut paint = |app: &mut StudioApp| {
            sections.clear();
            let start = Instant::now();
            let mut output = ctx.run_ui(desktop_input(), |ui| {
                app.render_ui_frame(ui);
                sections.extend(app.take_frame_timings());
            });
            let ui_time = start.elapsed();
            let _ = ctx.tessellate(output.shapes, output.pixels_per_point);
            output.textures_delta.clear();
            (
                start.elapsed(),
                ui_time,
                output.platform_output.num_completed_passes,
            )
        };
        for _ in 0..3 {
            paint(&mut app);
        }
        app.measure_frame_sections = true;
        let start = Instant::now();
        app.start_project_load(&ctx, path);
        let queued = start.elapsed();
        let mut max_during_load = Duration::ZERO;
        let (activated, activate_ui, passes) = loop {
            let timing = paint(&mut app);
            if app.project_load.is_none() {
                break timing;
            }
            max_during_load = max_during_load.max(timing.0);
            assert!(start.elapsed() < Duration::from_secs(60));
            std::thread::sleep(Duration::from_millis(8));
        };
        assert_eq!(app.session.state.spreads.len(), 256);
        assert_eq!(app.session.first_selected_id(), selection);
        let ms = |time: Duration| time.as_secs_f64() * 1_000.0;
        println!(
            "256-page project open ({bytes} bytes): queued {:.2} ms, slowest waiting frame {:.2} ms, activation frame {:.2} ms, total {:.2} ms",
            ms(queued), ms(max_during_load), ms(activated), ms(start.elapsed())
        );
        println!("  UI {:.2} ms across {passes} passes", ms(activate_ui));
        for (section, elapsed) in sections {
            println!("  {section}: {:.2} ms", ms(elapsed));
        }

        let mut insertion = Vec::new();
        let mut reference_scan = Vec::new();
        let mut repaint = Vec::new();
        for _ in 0..12 {
            let start = Instant::now();
            app.session.add_page();
            insertion.push(start.elapsed());
            let start = Instant::now();
            let output = render_test_frame(&ctx, &mut app);
            prepare_interaction_frame(&ctx, output);
            repaint.push(start.elapsed());
            let start = Instant::now();
            let expected = recto_core::preflight::run_editor_preflight(&app.session.state);
            reference_scan.push(start.elapsed());
            assert_eq!(app.session.preflight_issues(), expected);
        }
        assert_eq!(app.session.state.spreads.len(), 268);
        let mut spread_edits = [Vec::new(), Vec::new(), Vec::new()];
        for _ in 0..12 {
            app.open_spread(127);
            for (operation, timings) in spread_edits.iter_mut().enumerate() {
                let start = Instant::now();
                match operation {
                    0 => {
                        app.session.duplicate_active_spread().unwrap();
                    }
                    1 => {
                        app.session.move_active_spread(1).unwrap();
                    }
                    2 => {
                        app.session.delete_active_spread().unwrap();
                    }
                    _ => unreachable!(),
                }
                prepare_interaction_frame(&ctx, render_test_frame(&ctx, &mut app));
                timings.push(start.elapsed());
                assert_eq!(
                    app.session.preflight_issues(),
                    recto_core::preflight::run_editor_preflight(&app.session.state)
                );
            }
        }
        assert_eq!(app.session.state.spreads.len(), 268);
        let [duplicate, reorder, delete] = spread_edits;
        for (label, mut timings) in [
            ("Append blank page", insertion),
            ("First CPU frame after insertion", repaint),
            ("Full preflight scan for reference", reference_scan),
            ("Duplicate spread and first CPU frame", duplicate),
            ("Reorder spread and first CPU frame", reorder),
            ("Delete spread and first CPU frame", delete),
        ] {
            timings.sort_unstable();
            println!(
                "{label}: median {:.2} ms, max {:.2} ms",
                ms(timings[timings.len() / 2]),
                ms(*timings.last().unwrap())
            );
        }
    }

    #[test]
    #[ignore = "reports CPU frame timing for a simulated 256-spread publication"]
    fn report_warm_editor_frame_times() {
        let mut app = StudioApp::new_headless();
        app.session
            .add_text_frame(
                20.0,
                35.0,
                160.0,
                160.0,
                &"An editable line of book text. ".repeat(120),
            )
            .unwrap();
        let spread = app.session.active_spread().unwrap().clone();
        app.session.state.active_spread_index = 0;
        app.session.state.spreads = vec![spread; 256];
        let ctx = egui::Context::default();
        app.measure_frame_sections = true;
        let mut durations = Vec::new();
        let mut paint_times = Vec::new();
        let mut section_times = std::collections::BTreeMap::<_, Vec<f64>>::new();
        #[cfg(target_os = "windows")]
        let mut preparation_times = [Vec::new(), Vec::new()];
        for step in 0..144 {
            let start = std::time::Instant::now();
            let mut input = desktop_input();
            input.events.push(egui::Event::PointerMoved(Pos2::new(
                250.0 + (step % 80) as f32,
                330.0,
            )));
            let mut out = ctx.run_ui(input, |ui| app.render_ui_frame(ui));
            out.textures_delta.clear();
            let paint_time = start.elapsed().as_secs_f64() * 1000.0;
            let timings = app.take_frame_timings();
            #[cfg(target_os = "windows")]
            let measurements = {
                let samples = [out.shapes.clone(), out.shapes.clone()];
                let mut elapsed = [0.0; 2];
                for (offset, shapes) in samples.into_iter().enumerate() {
                    let index = (offset + step) % 2;
                    let start = std::time::Instant::now();
                    if index == 0 {
                        let _ = ctx.tessellate(shapes, out.pixels_per_point);
                    } else {
                        let _ = crate::d3d11_host::prepare_frame_meshes(
                            &ctx,
                            shapes,
                            out.pixels_per_point,
                        );
                    }
                    elapsed[index] = start.elapsed().as_secs_f64() * 1000.0;
                }
                elapsed
            };
            #[cfg(not(target_os = "windows"))]
            let _meshes = ctx.tessellate(out.shapes, out.pixels_per_point);
            if step >= 24 {
                for (section, duration) in timings {
                    section_times
                        .entry(section)
                        .or_default()
                        .push(duration.as_secs_f64() * 1000.0);
                }
                #[cfg(target_os = "windows")]
                {
                    durations.push(paint_time + measurements[1]);
                    for (values, elapsed) in preparation_times.iter_mut().zip(measurements) {
                        values.push(elapsed);
                    }
                }
                #[cfg(not(target_os = "windows"))]
                durations.push(start.elapsed().as_secs_f64() * 1000.0);
                paint_times.push(paint_time);
            }
        }
        paint_times.sort_by(f64::total_cmp);
        println!(
            "CPU UI and paint preparation p95 {:.2} ms",
            paint_times[paint_times.len() * 95 / 100]
        );
        for (section, mut values) in section_times {
            values.sort_by(f64::total_cmp);
            println!(
                "  {section}: p50 {:.2} ms, p95 {:.2} ms",
                values[values.len() / 2],
                values[values.len() * 95 / 100]
            );
        }
        durations.sort_by(f64::total_cmp);
        #[cfg(target_os = "windows")]
        for (label, values) in ["egui tessellation", "Windows submission preparation"]
            .into_iter()
            .zip(&mut preparation_times)
        {
            values.sort_by(f64::total_cmp);
            println!(
                "{label}: p50 {:.2} ms, p95 {:.2} ms",
                values[values.len() / 2],
                values[values.len() * 95 / 100]
            );
        }
        println!(
            "256 spread pointer movement, CPU layout and tessellation, p50 {:.2} ms, p95 {:.2} ms, max {:.2} ms",
            durations[durations.len() / 2],
            durations[durations.len() * 95 / 100],
            durations[durations.len() - 1]
        );
    }
}
