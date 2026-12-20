use crate::canvas::page_offset_mm;
use std::collections::{HashMap, VecDeque};
use std::hash::{Hash, Hasher};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};

use egui::{
    self, Align2, Color32, ColorImage, CornerRadius, FontId, Painter, Pos2, Rect, Stroke,
    StrokeKind, TextureHandle, TextureOptions, Vec2,
};
use recto_core::model::types::{
    BaselineGridSettings, CanvasElement, CharacterStyle, ImageElement, Layer, PageMargins,
    ParagraphStyle, ProjectState, ShapeElement, Spread, TableElement, TextElement,
    VectorPathElement,
};
use recto_layout::fonts::FontManager;
use recto_layout::story_layout::{
    layout_story_paragraphs, StoryCompositionResult, StoryLayoutOptions, StoryLine,
};

use crate::canvas::{
    decode_canvas_image_rgba, element_is_selectable, element_is_visible, element_layout_editable,
    element_z_index, looks_like_svg, SpreadGeometry,
};
use crate::font_bridge::egui_font_id_for_style;
use crate::snap::SnapGuide;
use crate::studio::StudioSession;
use crate::theme_icons::{parse_color32, pasteboard_color, ACCENT_BLEED, ACCENT_MAGENTA};

const PT_TO_MM: f64 = 25.4 / 72.0;
const CANVAS_OVERSCAN: f32 = 256.0;
const MAX_CACHED_ZOOM_SCALE: f32 = 1.5;
const ZOOM_SETTLE: std::time::Duration = std::time::Duration::from_millis(120);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResizeHandle {
    Nw,
    N,
    Ne,
    E,
    Se,
    S,
    Sw,
    W,
}

impl ResizeHandle {
    pub const ALL: [ResizeHandle; 8] = [
        Self::Nw,
        Self::N,
        Self::Ne,
        Self::E,
        Self::Se,
        Self::S,
        Self::Sw,
        Self::W,
    ];

    pub fn pos(self, r: Rect) -> Pos2 {
        let cx = r.center().x;
        let cy = r.center().y;
        match self {
            Self::Nw => r.left_top(),
            Self::N => Pos2::new(cx, r.min.y),
            Self::Ne => r.right_top(),
            Self::E => Pos2::new(r.max.x, cy),
            Self::Se => r.right_bottom(),
            Self::S => Pos2::new(cx, r.max.y),
            Self::Sw => r.left_bottom(),
            Self::W => Pos2::new(r.min.x, cy),
        }
    }

    pub fn cursor(self) -> egui::CursorIcon {
        match self {
            Self::Nw | Self::Se => egui::CursorIcon::ResizeNwSe,
            Self::Ne | Self::Sw => egui::CursorIcon::ResizeNeSw,
            Self::N | Self::S => egui::CursorIcon::ResizeVertical,
            Self::E | Self::W => egui::CursorIcon::ResizeHorizontal,
        }
    }
}

struct PreparedText {
    pos: Vec2,
    galley: Arc<egui::Galley>,
    color: Color32,
    underline: Option<(f32, f32, f32)>,
}

#[derive(Default)]
struct PreparedLine {
    segments: Vec<PreparedText>,
    next_segment: usize,
    scale: f32,
    // Retain at most one earlier rendition while the replacement is built.
    previous: Option<Box<PreviousLine>>,
}

struct PreviousLine {
    scale: f32,
    segments: Vec<PreparedText>,
    next_segment: usize,
}

impl PreparedLine {
    fn start_scale(&mut self, scale: f32) {
        if self.scale == scale {
            return;
        }
        if self.previous.as_ref().is_some_and(|old| old.scale == scale) {
            let old = self.previous.take().expect("matched previous scale");
            self.scale = old.scale;
            self.segments = old.segments;
            self.next_segment = old.next_segment;
            return;
        }
        // A second zoom may interrupt a partially prepared line. Never
        // replace the last readable copy with a shorter prefix.
        if !self.segments.is_empty()
            && self
                .previous
                .as_ref()
                .is_none_or(|old| old.next_segment < self.next_segment)
        {
            self.previous = Some(Box::new(PreviousLine {
                scale: self.scale,
                segments: std::mem::take(&mut self.segments),
                next_segment: self.next_segment,
            }));
        } else {
            self.segments.clear();
        }
        self.next_segment = 0;
        self.scale = scale;
    }

    fn visible(&self) -> (f32, &[PreparedText]) {
        match &self.previous {
            Some(old) => (old.scale, &old.segments),
            None => (self.scale, &self.segments),
        }
    }
}

#[derive(Default)]
struct SharedGlyphs {
    by_font: HashMap<(egui::FontFamily, u32), HashMap<String, Arc<egui::Galley>>>,
    entries: usize,
}

impl SharedGlyphs {
    fn layout(
        &mut self,
        fonts: &mut egui::epaint::text::FontsView<'_>,
        text: &str,
        font: &FontId,
    ) -> Arc<egui::Galley> {
        const MAX_ENTRIES: usize = 2048;
        const MAX_TEXT_BYTES: usize = 48;
        let key = (font.family.clone(), font.size.to_bits());
        if text.len() <= MAX_TEXT_BYTES {
            if let Some(galley) = self.by_font.get(&key).and_then(|words| words.get(text)) {
                return Arc::clone(galley);
            }
        }
        let galley = fonts.layout(
            text.to_owned(),
            font.clone(),
            Color32::PLACEHOLDER,
            f32::INFINITY,
        );
        if self.entries < MAX_ENTRIES && text.len() <= MAX_TEXT_BYTES {
            self.by_font
                .entry(key)
                .or_default()
                .insert(text.to_owned(), Arc::clone(&galley));
            self.entries += 1;
        }
        galley
    }
}

struct CachedStory {
    size: (u64, u64),
    comp: StoryCompositionResult,
    line_font_sizes: Vec<f64>,
    max_line_font_size: f64,
    line_runs: Vec<std::ops::Range<usize>>,
    pixels_per_point: Option<f32>,
    text: HashMap<usize, PreparedLine>,
    notes: Vec<StoryLine>,
}

impl CachedStory {
    // Visit the galleys actually drawn, including the previous zoom rendition
    // while sharper glyphs are pending. Never request layout from the overlay.
    fn match_rects(
        &self,
        range: std::ops::Range<usize>,
        bounds: Rect,
        scale: f32,
        mut emit: impl FnMut(Rect),
    ) {
        let first = self
            .comp
            .lines
            .partition_point(|line| line.end <= range.start);
        for (i, line) in self.comp.lines.iter().enumerate().skip(first) {
            if line.start >= range.end {
                break;
            }
            let Some(prepared) = self.text.get(&i) else {
                continue;
            };
            let (source_scale, visible) = prepared.visible();
            let mut drawn = visible.iter();
            let mut start = line.start;
            for segment in &line.segments {
                let end = start + segment.text.chars().count();
                let lo = range.start.max(start);
                let hi = range.end.min(end);
                let whitespace = skip_glyphs(segment);
                let glyphs = if whitespace {
                    None
                } else {
                    let Some(item) = drawn.next() else { break };
                    Some(item)
                };
                if lo < hi {
                    let rect = if let Some(item) = glyphs {
                        let Some(row) = item.galley.rows.first() else {
                            break;
                        };
                        let ratio = scale / source_scale;
                        let origin = bounds.min + (item.pos + row.pos.to_vec2()) * ratio;
                        let x = |offset: usize| row.x_offset((offset - start).into()) * ratio;
                        Rect::from_min_max(
                            origin + Vec2::new(x(lo), 0.),
                            origin + Vec2::new(x(hi), row.height() * ratio),
                        )
                    } else {
                        let x = |offset: usize| {
                            segment.x
                                + segment.width * (offset - start) as f64 / (end - start) as f64
                        };
                        Rect::from_min_max(
                            bounds.min + Vec2::new(x(lo) as f32, line.y as f32) * scale,
                            bounds.min
                                + Vec2::new(x(hi) as f32, (line.y + line.height) as f32) * scale,
                        )
                    }
                    .intersect(bounds);
                    if rect.is_positive() {
                        emit(rect);
                    }
                }
                if end >= range.end {
                    break;
                }
                start = end;
            }
        }
    }

    fn new(size: FrameSize, comp: StoryCompositionResult, notes: Vec<StoryLine>) -> Self {
        let line_font_sizes: Vec<_> = comp
            .lines
            .iter()
            .map(|line| {
                line.segments
                    .iter()
                    .map(|segment| segment.style.font_size_pt)
                    .fold(0.0, f64::max)
            })
            .collect();
        Self {
            size,
            max_line_font_size: line_font_sizes.iter().copied().fold(0.0, f64::max),
            line_runs: vertical_line_runs(&comp.lines),
            comp,
            line_font_sizes,
            pixels_per_point: None,
            text: HashMap::new(),
            notes,
        }
    }
}

fn line_baseline(line: &StoryLine) -> f64 {
    line.y + line.height * 0.72
}

fn vertical_line_runs(lines: &[StoryLine]) -> Vec<std::ops::Range<usize>> {
    let mut runs = Vec::new();
    let mut start = 0;
    // Columns can return to the top. Index each run without changing paint order.
    for (index, pair) in lines.windows(2).enumerate() {
        if line_baseline(&pair[1]) < line_baseline(&pair[0]) {
            runs.push(start..index + 1);
            start = index + 1;
        }
    }
    if start < lines.len() {
        runs.push(start..lines.len());
    }
    runs
}

fn text_line_padding(font_size_pt: f64, scale: f32) -> f32 {
    (font_size_pt as f32 * PT_TO_MM as f32 * scale).max(2.5) * 2.0 + 2.0
}

#[derive(Clone, PartialEq)]
struct CanvasView {
    revision: u64,
    spread: usize,
    rect: Rect,
    scale: f32,
    pan: [f32; 2],
    guides: bool,
    fast: bool,
    appearance: recto_core::appearance::Appearance,
    font_generation: u64,
    pixels_per_point: f32,
    live_element: Option<String>,
}

impl CanvasView {
    fn same_content(&self, other: &Self) -> bool {
        self.revision == other.revision
            && self.spread == other.spread
            && self.rect == other.rect
            && self.guides == other.guides
            && self.fast == other.fast
            && self.appearance == other.appearance
            && self.font_generation == other.font_generation
            && self.pixels_per_point == other.pixels_per_point
            && self.live_element == other.live_element
    }

    fn transform_from(&self, old: &Self) -> egui::emath::TSTransform {
        if self.scale == old.scale {
            return egui::emath::TSTransform::from_translation(
                Vec2::from(self.pan) - Vec2::from(old.pan),
            );
        }
        let scale = self.scale / old.scale;
        let center = canvas_content_rect(self.rect).center().to_vec2();
        let from = center + Vec2::from(old.pan);
        let to = center + Vec2::from(self.pan);
        egui::emath::TSTransform::new(to - from * scale, scale)
    }

    fn reusable_zoom(&self, old: &Self) -> bool {
        (MAX_CACHED_ZOOM_SCALE.recip()..=MAX_CACHED_ZOOM_SCALE).contains(&(self.scale / old.scale))
    }
}

struct ElementDrawCache {
    view: CanvasView,
    shapes: HashMap<String, Vec<egui::epaint::ClippedShape>>,
}

struct SpreadPaintOrder {
    revision: u64,
    spread: usize,
    element_count: usize,
    inherited: Arc<Vec<CanvasElement>>,
    indices: Arc<Vec<usize>>,
}

pub(crate) struct CachedMesh {
    clip_rect: Rect,
    visible_bounds: Rect,
    mesh: Arc<egui::Mesh>,
}

impl CachedMesh {
    pub(crate) fn bytes_used(&self) -> usize {
        self.mesh.bytes_used()
    }
}

struct CanvasMeshes {
    view: CanvasView,
    atlas_size: [usize; 2],
    coverage: Rect,
    meshes: Vec<CachedMesh>,
    foreground: Vec<CachedMesh>,
    complete: bool,
    contains_all_artwork: bool,
}

impl CanvasMeshes {
    fn covers(&self, source_view: Rect) -> bool {
        self.contains_all_artwork || self.coverage.contains_rect(source_view)
    }
}

#[derive(PartialEq)]
struct PaperGuides {
    bleed_mm: f64,
    facing_pages: bool,
    margins: PageMargins,
    column_count: u32,
    gutter_mm: f64,
    baseline: Option<BaselineGridSettings>,
}

struct PaperMeshes {
    view: CanvasView,
    dimensions: [f64; 2],
    page_sides: Vec<String>,
    guides: Option<PaperGuides>,
    coverage: Rect,
    meshes: Vec<CachedMesh>,
}

struct TranslatedFrame {
    view: CanvasView,
    atlas_size: [usize; 2],
    origin: Pos2,
    coverage: Rect,
    text_preview: bool,
    meshes: Vec<CachedMesh>,
}

#[derive(PartialEq)]
struct RulerView {
    canvas: Rect,
    scale: f32,
    pixels_per_point: f32,
    font_generation: u64,
    colors: [Color32; 5],
    border: Stroke,
}

struct RulerMeshes {
    view: RulerView,
    atlas_size: [usize; 2],
    strips: [Option<RulerStrip>; 2],
}

struct RulerStrip {
    origin: f32,
    meshes: Vec<CachedMesh>,
    labels: Vec<CachedMesh>,
}

#[derive(Clone, Copy, PartialEq)]
pub enum CanvasMotion {
    Idle,
    Move((f64, f64)),
    LayoutPreview,
    Edit,
}

impl CanvasMotion {
    fn translation(self) -> Option<(f64, f64)> {
        match self {
            Self::Move(offset) => Some(offset),
            _ => None,
        }
    }
}

#[derive(Clone)]
struct ImageKey {
    source: Arc<str>,
    svg_size: Option<(u32, u32)>,
}

impl PartialEq for ImageKey {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.source, &other.source) && self.svg_size == other.svg_size
    }
}

impl Eq for ImageKey {}

impl Hash for ImageKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.source.as_ptr().hash(state);
        self.svg_size.hash(state);
    }
}
mod separations;
pub(crate) use separations::Plate;
type ProofKey = (u64, usize, u64, Plate);

struct PendingProof {
    key: ProofKey,
    result: std::sync::mpsc::Receiver<Result<ColorImage, String>>,
}

struct PendingArtwork {
    key: ImageKey,
    spread: usize,
    raster_limit: u32,
    result: std::sync::mpsc::Receiver<Option<ColorImage>>,
}

struct ArtworkJob {
    key: ImageKey,
    raster_limit: u32,
    result: std::sync::mpsc::SyncSender<Option<ColorImage>>,
    redraw: egui::Context,
}

struct ArtworkPreview {
    texture: TextureHandle,
    raster_limit: u32,
    last_used: u64,
}

fn raster_preview_limit(display_side: u32, texture_limit: u32) -> u32 {
    // Size to the display in steps so small zoom changes reuse the same upload.
    display_side
        .clamp(256, 1536)
        .next_power_of_two()
        .min(1536)
        .min(texture_limit)
}

type StoryEpoch = (u64, u64, usize);
type FrameSize = (u64, u64);

struct StoryJob {
    epoch: StoryEpoch,
    ticket: u64,
    frame: TextElement,
    fonts: Arc<FontManager>,
    styles: Vec<ParagraphStyle>,
    characters: Vec<CharacterStyle>,
    baseline: Option<BaselineGridSettings>,
    draft_revision: Option<u64>,
    source_id: Option<String>,
    obstacles: Arc<Vec<CanvasElement>>,
    note_settings: Option<Arc<PreviewNotes>>,
}

struct PreviewNotes {
    style: Option<recto_core::model::types::FootnoteSettings>,
    by_id: HashMap<String, recto_core::model::types::Footnote>,
}

impl PreviewNotes {
    fn from_document(settings: &recto_core::model::types::DocumentSettings) -> Option<Arc<Self>> {
        (!settings.footnotes.is_empty()).then(|| {
            Arc::new(Self {
                style: settings.footnote_settings.clone(),
                by_id: settings
                    .footnotes
                    .iter()
                    .map(|note| (note.id.clone(), note.clone()))
                    .collect(),
            })
        })
    }
}

struct PreparedStory {
    epoch: StoryEpoch,
    ticket: u64,
    frame_id: String,
    story: Option<CachedStory>,
    draft: bool,
}

struct StoryWorker {
    tasks: std::sync::mpsc::SyncSender<Option<StoryJob>>,
    results: std::sync::mpsc::Receiver<PreparedStory>,
    pending: std::collections::HashSet<(StoryEpoch, String)>,
    ticket: Arc<AtomicU64>,
    latest_draft: Arc<std::sync::Mutex<Option<StoryJob>>>,
    draft_revision: Arc<AtomicU64>,
}

impl StoryWorker {
    fn start(ctx: egui::Context) -> std::io::Result<Self> {
        let (tasks, jobs) = std::sync::mpsc::sync_channel::<Option<StoryJob>>(4);
        let (send, results) = std::sync::mpsc::sync_channel(4);
        let ticket = Arc::new(AtomicU64::new(0));
        let current_ticket = Arc::clone(&ticket);
        let latest_draft = Arc::new(std::sync::Mutex::new(None::<StoryJob>));
        let draft_slot = Arc::clone(&latest_draft);
        let draft_revision = Arc::new(AtomicU64::new(0));
        let current_draft = Arc::clone(&draft_revision);
        std::thread::Builder::new()
            .name("recto-story-preview".into())
            .spawn(move || loop {
                let priority = draft_slot.lock().unwrap().take();
                let job = match priority {
                    Some(job) => job,
                    None => match jobs.recv() {
                        Ok(Some(job)) => job,
                        Ok(None) => continue,
                        Err(_) => break,
                    },
                };
                let is_current = || {
                    current_ticket.load(Ordering::Relaxed) == job.ticket
                        && job.draft_revision.is_none_or(|revision| {
                            current_draft.load(Ordering::Relaxed) == revision
                        })
                };
                let story = is_current()
                    .then(|| {
                        let (comp, notes) = compose_frame(
                            &job.frame,
                            &job.styles,
                            &job.characters,
                            &job.fonts,
                            job.baseline.as_ref(),
                            &job.obstacles,
                            job.note_settings.as_deref(),
                        );
                        CachedStory::new(frame_size(&job.frame), comp, notes)
                    })
                    .filter(|_| is_current());
                if send
                    .send(PreparedStory {
                        epoch: job.epoch,
                        ticket: job.ticket,
                        frame_id: job.source_id.unwrap_or(job.frame.id),
                        story,
                        draft: job.draft_revision.is_some(),
                    })
                    .is_err()
                {
                    break;
                }
                ctx.request_repaint();
            })?;
        Ok(Self {
            tasks,
            results,
            pending: Default::default(),
            ticket,
            latest_draft,
            draft_revision,
        })
    }

    fn submit(&self, job: StoryJob) -> bool {
        if job.draft_revision.is_some() {
            *self.latest_draft.lock().unwrap() = Some(job);
            // Wake an idle worker. A full queue already guarantees a wakeup.
            !matches!(
                self.tasks.try_send(None),
                Err(std::sync::mpsc::TrySendError::Disconnected(_))
            )
        } else {
            self.tasks.try_send(Some(job)).is_ok()
        }
    }
}

fn frame_size(frame: &TextElement) -> FrameSize {
    (frame.width.to_bits(), frame.height.to_bits())
}

// A preview owns only its display text. A thread head may also store the
// entire manuscript in story_content and raw_story_text.
fn preview_content(frame: &TextElement) -> Option<&recto_core::model::types::StoryContent> {
    if frame.story_start.is_some() {
        frame.text_content.as_ref().or(frame.story_content.as_ref())
    } else {
        frame.story_content.as_ref().or(frame.text_content.as_ref())
    }
}

fn preview_frame(frame: &TextElement, id: &str) -> TextElement {
    let content = preview_content(frame);
    let mut preview = preview_layout(frame, id);
    if let Some(content) = content {
        preview.text_content = Some(content.clone());
    } else {
        preview.text = frame
            .raw_story_text
            .as_deref()
            .unwrap_or(&frame.text)
            .to_owned();
    }
    preview
}

// Resolve page markers only in the preview copy. Text editing, search,
// saving and IDML export must retain the original token.
fn page_preview(frame: &TextElement, state: &ProjectState) -> TextElement {
    let mut preview = preview_frame(frame, &frame.id);
    let Some(page) = state
        .spreads
        .get(state.active_spread_index)
        .and_then(|spread| spread.pages.iter().find(|p| p.id == frame.page_id))
    else {
        return preview;
    };
    let replace = |text: &mut String| {
        if text.contains("{{page}}") {
            *text = text.replace("{{page}}", &page.page_number.to_string());
        }
    };
    if let Some(content) = &mut preview.text_content {
        for run in content.paragraphs.iter_mut().flat_map(|p| &mut p.runs) {
            replace(&mut run.text);
        }
    } else {
        replace(&mut preview.text);
    }
    preview
}

fn preview_layout(frame: &TextElement, id: &str) -> TextElement {
    TextElement {
        id: id.into(),
        page_id: frame.page_id.clone(),
        x: frame.x,
        y: frame.y,
        width: frame.width,
        height: frame.height,
        rotation: frame.rotation,
        opacity: frame.opacity,
        background_color: frame.background_color.clone(),
        border_color: frame.border_color.clone(),
        border_width_mm: frame.border_width_mm,
        column_rule: frame.column_rule.clone(),
        font_family: frame.font_family.clone(),
        font_size_pt: frame.font_size_pt,
        line_height: frame.line_height,
        letter_spacing_pt: frame.letter_spacing_pt,
        color: frame.color.clone(),
        spot_color: frame.spot_color.clone(),
        alignment: frame.alignment.clone(),
        columns: frame.columns,
        column_gutter_mm: frame.column_gutter_mm,
        padding_mm: frame.padding_mm,
        span_columns: frame.span_columns,
        split_columns: frame.split_columns,
        vertical_align: frame.vertical_align.clone(),
        paragraph_style_id: frame.paragraph_style_id.clone(),
        snap_to_baseline: frame.snap_to_baseline,
        optical_margin_alignment: frame.optical_margin_alignment,
        drop_cap_lines: frame.drop_cap_lines,
        ..Default::default()
    }
}

fn compose_frame(
    frame: &TextElement,
    styles: &[ParagraphStyle],
    characters: &[CharacterStyle],
    fonts: &FontManager,
    baseline: Option<&BaselineGridSettings>,
    obstacles: &[CanvasElement],
    note_settings: Option<&PreviewNotes>,
) -> (StoryCompositionResult, Vec<StoryLine>) {
    let plain;
    let content = if let Some(content) = preview_content(frame) {
        content
    } else {
        plain = recto_core::references::content_of(frame);
        &plain
    };
    let options = StoryLayoutOptions {
        baseline_grid: baseline,
        obstacles,
        ..Default::default()
    };
    let compose = |reserved| {
        layout_story_paragraphs(
            &content.paragraphs,
            frame,
            styles,
            characters,
            fonts,
            reserved,
            &options,
        )
    };
    let body = compose(0.0);
    let Some(settings) = note_settings else {
        return (body, Vec::new());
    };
    let notes = recto_layout::story_layout::compose_footnotes_with_lookup(
        settings.style.as_ref(),
        frame,
        content,
        &body.lines,
        |id| settings.by_id.get(id),
        &[],
        fonts,
    );
    if notes.reserved_height <= 0.0 {
        return (body, Vec::new());
    }
    let padding = frame.padding_mm.max(0.0);
    let size = settings
        .style
        .as_ref()
        .and_then(|notes| notes.font_size_pt)
        .unwrap_or(8.0);
    let family = settings
        .style
        .as_ref()
        .and_then(|notes| notes.font_family.as_deref())
        .unwrap_or(&frame.font_family);
    let height = size * PT_TO_MM / 0.72;
    let top = frame.height - padding - notes.reserved_height + 3.0;
    let lines = notes
        .lines
        .into_iter()
        .map(|line| StoryLine {
            segments: vec![recto_layout::story_layout::StorySegment {
                width: fonts.measure_text(&line.text, family, size, 0.0),
                text: line.text,
                x: padding + line.x,
                baseline_offset_mm: 0.0,
                style: recto_layout::story_layout::RunStyle {
                    font_family: family.into(),
                    font_size_pt: size,
                    color: frame.color.clone(),
                    letter_spacing_pt: 0.0,
                    bold: false,
                    italic: false,
                    underline: false,
                },
            }],
            y: top + line.y,
            height,
            start: 0,
            end: 0,
            column: line.column,
        })
        .collect();
    let mut body = compose(notes.reserved_height);
    body.overset |= notes.overflow;
    (body, lines)
}

struct RecentSpread {
    index: usize,
    stories: HashMap<String, CachedStory>,
}

const RECENT_SPREAD_LIMIT: usize = 2;
const RECENT_SEGMENT_LIMIT: usize = 12_000;
const CROSS_SPREAD_ARTWORK_BYTES: usize = 24 * 1024 * 1024;
const ARTWORK_DECODERS: usize = 2;
const STORY_PREVIEW_QUEUE_LIMIT: usize = 4;
const INTERACTIVE_GLYPH_BUDGET_MS: u64 = 10;
const IDLE_GLYPH_BUDGET_MS: u64 = 18;

#[derive(Default)]
pub struct GpuRenderCache {
    #[cfg(test)]
    pub(crate) measure_canvas_stages: bool,
    stories: HashMap<String, CachedStory>,
    recent_spreads: VecDeque<RecentSpread>,
    ruler_unit_galley: Option<Arc<egui::Galley>>,
    shared_glyphs: SharedGlyphs,
    canvas_meshes: Option<CanvasMeshes>,
    paper_meshes: Option<PaperMeshes>,
    translated_frame: Option<TranslatedFrame>,
    ruler_meshes: Option<RulerMeshes>,
    text_prep_pending: bool,
    refining_text: bool,
    zoom_until: f64,
    zoom_active: bool,
    text_prep_deadline: Option<std::time::Instant>,
    idle_text_prep: bool,
    text_viewport: Option<Rect>,
    element_draw: Option<ElementDrawCache>,
    paint_order: Option<SpreadPaintOrder>,
    inherited: Arc<Vec<CanvasElement>>,
    wrap_obstacles: Arc<Vec<CanvasElement>>,
    note_settings: Option<Arc<PreviewNotes>>,
    note_revision: Option<(u64, u64)>,
    story_epoch: Option<StoryEpoch>,
    story_worker: Option<StoryWorker>,
    text_draft: Option<(String, Arc<CanvasElement>)>,
    text_draft_sequence: u64,
    images: HashMap<ImageKey, ArtworkPreview>,
    artwork_use_sequence: u64,
    artwork_document: Option<u64>,
    failed_artwork: std::collections::HashSet<ImageKey>,
    artwork_worker: Option<std::sync::mpsc::SyncSender<ArtworkJob>>,
    pending_artwork: Vec<PendingArtwork>,
    artwork_preview_ready: bool,
    proofs: VecDeque<(ProofKey, TextureHandle)>,
    proof_error: Option<(ProofKey, String)>,
    pending_proofs: Vec<PendingProof>,
}

impl GpuRenderCache {
    pub(crate) fn set_text_draft(&mut self, frame: &TextElement, text: &str) {
        if text == frame.text {
            self.clear_text_draft();
            return;
        }
        if self.text_draft.as_ref().is_some_and(|(id, element)| {
            id == &frame.id
                && matches!(element.as_ref(), CanvasElement::Text(draft) if draft.text == text)
        }) {
            return;
        }
        self.clear_text_draft();
        self.text_draft_sequence += 1;
        let draft_id = format!("{}#editor-draft-{}", frame.id, self.text_draft_sequence);
        let mut draft = preview_layout(frame, &draft_id);
        let original;
        let styled = if frame.story_start.is_some() {
            frame.text_content.as_ref()
        } else {
            preview_content(frame)
        };
        let content = if let Some(styled) = styled {
            styled
        } else {
            let plain = if frame.story_start.is_some() {
                &frame.text
            } else {
                frame.raw_story_text.as_ref().unwrap_or(&frame.text)
            };
            original = recto_core::story::plain_story(plain, frame.paragraph_style_id.as_deref());
            &original
        };
        draft.text = text.to_owned();
        draft.text_content = Some(recto_core::story::edit_story(content, text));
        self.text_draft = Some((frame.id.clone(), Arc::new(CanvasElement::from(draft))));
    }

    pub(crate) fn clear_text_draft(&mut self) {
        if let Some((_, draft)) = self.text_draft.take() {
            self.stories.remove(draft.id());
            if let Some(worker) = &mut self.story_worker {
                worker.draft_revision.fetch_add(1, Ordering::Relaxed);
                worker.latest_draft.lock().unwrap().take();
                worker.pending.retain(|(_, id)| id != draft.id());
            }
        }
    }

    pub(crate) fn paint_match(
        &self,
        painter: &Painter,
        session: &StudioSession,
        frame: &TextElement,
        range: std::ops::Range<usize>,
        to_screen: &dyn Fn(f64, f64) -> Pos2,
        scale: f32,
    ) {
        let epoch = (
            session.layout_revision,
            session.fonts.generation(),
            session.state.active_spread_index,
        );
        if self.story_epoch != Some(epoch) || frame.opacity <= 0.0 {
            return;
        }
        let bounds = text_frame_rect(frame, to_screen);
        if let Some(story) = self
            .stories
            .get(&frame.id)
            .filter(|s| s.size == frame_size(frame) && bounds.intersects(painter.clip_rect()))
        {
            story.match_rects(range, bounds, scale, |rect| {
                painter.rect_filled(rect, 0, Color32::from_rgba_unmultiplied(255, 180, 22, 108));
            });
        }
    }

    pub(crate) fn editing_lines(&self, frame_id: &str) -> &[StoryLine] {
        let draft = self.text_draft.as_ref().and_then(|(id, element)| {
            (id == frame_id)
                .then(|| self.stories.get(element.id()))
                .flatten()
        });
        draft
            .or_else(|| self.stories.get(frame_id))
            .map_or(&[], |story| story.comp.lines.as_slice())
    }
    #[cfg(test)]
    pub(crate) fn loaded_artwork_count(&self) -> usize {
        self.images.len()
    }

    #[cfg(test)]
    pub(crate) fn loaded_artwork_bytes(&self) -> usize {
        self.images
            .values()
            .map(|item| item.texture.byte_size())
            .sum()
    }

    pub(crate) fn finish_frame_geometry_edit(&mut self, session: &StudioSession) {
        let Some(id) = session.first_selected_id() else {
            return;
        };
        if self.geometry_layout_changed(session) && !self.update_geometry_layout(session, id) {
            return;
        }
        self.reuse_frame_draw_cache(session, id);
    }

    pub(crate) fn finish_frame_move(&mut self, session: &StudioSession) {
        let layout_changed = self.geometry_layout_changed(session);
        self.finish_frame_geometry_edit(session);
        if layout_changed {
            return;
        }
        let Some(id) = session.first_selected_id() else {
            return;
        };
        let Some(meshes) = &mut self.canvas_meshes else {
            return;
        };
        let Some(frame) = &mut self.translated_frame else {
            return;
        };
        if meshes.view.live_element.as_deref() == Some(id)
            && frame.view.live_element.as_deref() == Some(id)
            && !frame.text_preview
            && meshes.view.spread == session.state.active_spread_index
            && frame.view.spread == meshes.view.spread
            && meshes.view.revision.checked_add(1) == Some(session.canvas_revision)
            && frame.view.revision == meshes.view.revision
        {
            // The two surrounding meshes already exclude the moved frame.
            // Its translated mesh can paint the final position in the same stack.
            meshes.view.revision = session.canvas_revision;
            frame.view.revision = session.canvas_revision;
        }
    }

    fn update_geometry_layout(&mut self, session: &StudioSession, id: &str) -> bool {
        let epoch = (
            session.layout_revision,
            session.fonts.generation(),
            session.state.active_spread_index,
        );
        if !self.story_epoch.is_some_and(|(revision, font, spread)| {
            revision.checked_add(1) == Some(epoch.0) && (font, spread) == (epoch.1, epoch.2)
        }) {
            return false;
        }
        let Some(spread) = session.active_spread() else {
            return false;
        };
        let Some(element) = session.frame_in(spread, id) else {
            return false;
        };
        // Keep the previous lines clipped to the new bounds while the worker
        // prepares a resized frame. Position-only edits can change the layout
        // without changing its size, so they must invalidate the old result.
        let keep_resize_preview = self.story_worker.is_some()
            && matches!(element, CanvasElement::Text(text)
                if self.stories.get(id).is_some_and(|story| story.size != frame_size(text)));
        if !keep_resize_preview {
            self.stories.remove(id);
        }
        if let Some(index) = self
            .wrap_obstacles
            .iter()
            .position(|obstacle| obstacle.id() == id)
        {
            Arc::make_mut(&mut self.wrap_obstacles)[index] = element.clone();
            // Text wrap only considers obstacles on the frame's own page.
            for frame in spread.elements.iter().chain(self.inherited.iter()) {
                if matches!(frame, CanvasElement::Text(_)) && frame.page_id() == element.page_id() {
                    self.stories.remove(frame.id());
                    if let Some(draw) = &mut self.element_draw {
                        draw.shapes.remove(frame.id());
                    }
                }
            }
        }
        self.story_epoch = Some(epoch);
        if let Some(worker) = &self.story_worker {
            worker.ticket.fetch_add(1, Ordering::Relaxed);
        }
        if let CanvasElement::Text(frame) = element {
            // Start final composition as soon as the edit commits so it can
            // overlap painting the release frame and its retained text.
            self.queue_story_preview(frame, &session.state, &session.fonts);
        }
        true
    }

    fn geometry_layout_changed(&self, session: &StudioSession) -> bool {
        self.story_epoch
            .is_some_and(|(revision, _, _)| revision != session.layout_revision)
    }

    fn reuse_frame_draw_cache(&mut self, session: &StudioSession, id: &str) {
        let Some(draw) = &mut self.element_draw else {
            return;
        };
        if draw.view.revision.checked_add(1) == Some(session.canvas_revision)
            && draw.view.spread == session.state.active_spread_index
        {
            draw.shapes.remove(id);
            draw.view.revision = session.canvas_revision;
        }
    }

    pub(crate) fn finish_frame_text_change(&mut self, session: &StudioSession, id: &str) {
        if self.wrap_layout_changed(session) {
            return;
        }
        let epoch = (
            session.layout_revision,
            session.fonts.generation(),
            session.state.active_spread_index,
        );
        if self.story_epoch.is_some_and(|(revision, font, spread)| {
            revision.checked_add(1) == Some(epoch.0) && (font, spread) == (epoch.1, epoch.2)
        }) {
            // Composition in this canvas is per frame. Keep the other frames'
            // completed previews, and discard stale in-flight jobs.
            self.story_epoch = Some(epoch);
            self.stories.remove(id);
            if let Some(worker) = &self.story_worker {
                worker.ticket.fetch_add(1, Ordering::Relaxed);
            }
            if let Some(CanvasElement::Text(frame)) = session.active_frame(id) {
                self.queue_story_preview(frame, &session.state, &session.fonts);
            }
        }
        self.reuse_frame_draw_cache(session, id);
    }

    fn wrap_layout_changed(&self, session: &StudioSession) -> bool {
        !self.wrap_obstacles.is_empty()
            && self
                .story_epoch
                .is_some_and(|(revision, _, _)| revision != session.layout_revision)
    }

    pub(crate) fn preparing_text(&self) -> bool {
        self.text_prep_pending
            || self
                .story_worker
                .as_ref()
                .is_some_and(|worker| !worker.pending.is_empty())
    }

    #[cfg(test)]
    pub(crate) fn has_prepared_text(&self, text: &str) -> bool {
        self.stories.values().any(|story| {
            story
                .text
                .values()
                .flat_map(|line| &line.segments)
                .any(|segment| segment.galley.text() == text)
        })
    }

    #[cfg(test)]
    pub(crate) fn has_prepared_frame_glyphs(&self, id: &str) -> bool {
        self.stories.get(id).is_some_and(|story| {
            story
                .text
                .values()
                .flat_map(|line| &line.segments)
                .any(|segment| !segment.galley.is_empty())
        })
    }

    #[cfg(test)]
    pub(crate) fn prepared_frame_size(&self, id: &str) -> Option<(f64, f64)> {
        self.stories
            .get(id)
            .map(|story| (f64::from_bits(story.size.0), f64::from_bits(story.size.1)))
    }

    #[cfg(test)]
    pub(crate) fn frame_layout_pending(&self, id: &str) -> bool {
        self.story_worker
            .as_ref()
            .is_some_and(|worker| worker.pending.iter().any(|(_, frame_id)| frame_id == id))
    }

    #[cfg(test)]
    pub(crate) fn discard_recent_glyphs_for_benchmark(&mut self) {
        for spread in &mut self.recent_spreads {
            for story in spread.stories.values_mut() {
                story.text.clear();
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn preview_work_pending(&self) -> (bool, bool) {
        (
            self.story_worker
                .as_ref()
                .is_some_and(|worker| !worker.pending.is_empty()),
            self.text_prep_pending,
        )
    }

    #[cfg(test)]
    pub(crate) fn resize_preview_mesh(&self) -> Option<Arc<egui::Mesh>> {
        let frame = self
            .translated_frame
            .as_ref()
            .filter(|frame| frame.text_preview)?;
        frame.meshes.first().map(|mesh| Arc::clone(&mesh.mesh))
    }

    fn proof_key(session: &StudioSession) -> ProofKey {
        (
            session.canvas_revision,
            session.state.active_spread_index,
            session.fonts.generation(),
            session.preview_plate,
        )
    }

    pub(crate) fn proof_message(&self, session: &StudioSession) -> Option<&str> {
        let key = Self::proof_key(session);
        if self.proofs.iter().any(|(cached, _)| *cached == key) {
            None
        } else {
            Some(
                self.proof_error
                    .as_ref()
                    .filter(|(failed, _)| *failed == key)
                    .map_or("Rendering PDF proof…", |(_, error)| error.as_str()),
            )
        }
    }

    fn prepare_proof(
        &mut self,
        ctx: &egui::Context,
        session: &StudioSession,
    ) -> Option<TextureHandle> {
        let key = Self::proof_key(session);
        let same_revision = |other: ProofKey| (other.0, other.2) == (key.0, key.2);
        self.proofs.retain(|(cached, _)| same_revision(*cached));
        self.pending_proofs.retain(|pending| {
            use std::sync::mpsc::TryRecvError;
            let result = match pending.result.try_recv() {
                Ok(result) => result,
                Err(TryRecvError::Empty) => return true,
                Err(TryRecvError::Disconnected) => Err("The PDF proof worker stopped.".into()),
            };
            if same_revision(pending.key) {
                match result {
                    Ok(image) => {
                        let texture =
                            ctx.load_texture("recto-pdf-proof", image, TextureOptions::LINEAR);
                        self.proofs.push_front((pending.key, texture));
                    }
                    Err(error) if pending.key == key => {
                        self.proof_error = Some((key, error));
                    }
                    Err(_) => {}
                }
            }
            false
        });
        if let Some(index) = self.proofs.iter().position(|(cached, _)| *cached == key) {
            let entry = self.proofs.remove(index).expect("cached proof exists");
            let texture = entry.1.clone();
            self.proofs.push_front(entry);
            self.proofs.truncate(2);
            return Some(texture);
        }
        self.proofs.truncate(2);
        // Let the newly selected spread render alongside the previous one.
        // Keep the worker count bounded during rapid navigation.
        if self.pending_proofs.len() >= 2
            || self.pending_proofs.iter().any(|pending| pending.key == key)
        {
            return None;
        }
        if self
            .proof_error
            .as_ref()
            .is_some_and(|(failed, _)| *failed == key)
        {
            return None;
        }
        self.proof_error = None;
        let snapshot = session.snapshot_for_proof();
        let fonts = session.fonts.snapshot();
        let (sender, result) = std::sync::mpsc::sync_channel(1);
        let redraw = ctx.clone();
        match std::thread::Builder::new()
            .name("recto-pdf-proof".into())
            .spawn(move || {
                crate::lower_background_thread_priority();
                let preview =
                    snapshot
                        .render_proof(key.1, &fonts, 1.5)
                        .map(|(width, height, mut pixels)| {
                            key.3.tint(&mut pixels);
                            ColorImage::from_rgba_unmultiplied(
                                [width as usize, height as usize],
                                &pixels,
                            )
                        });
                let _ = sender.send(preview);
                redraw.request_repaint();
            }) {
            Ok(_) => self.pending_proofs.push(PendingProof { key, result }),
            Err(error) => {
                self.proof_error = Some((key, format!("Unable to start PDF proof: {error}")))
            }
        }
        None
    }

    fn retain_recent_embedded_artwork(&mut self, budget: usize) {
        // Linked files may have changed while their spread was closed.
        self.images.retain(|key, _| key.source.starts_with("data:"));
        let mut bytes: usize = self
            .images
            .values()
            .map(|image| image.texture.byte_size())
            .sum();
        if bytes <= budget {
            return;
        }
        let mut by_use: Vec<_> = self
            .images
            .iter()
            .map(|(key, image)| (image.last_used, key.clone()))
            .collect();
        by_use.sort_unstable_by_key(|(used, _)| *used);
        for (_, key) in by_use {
            if let Some(image) = self.images.remove(&key) {
                bytes -= image.texture.byte_size();
            }
            if bytes <= budget {
                break;
            }
        }
    }

    fn prepare_spread(&mut self, revision: u64, font_generation: u64, spread: usize) {
        let epoch = (revision, font_generation, spread);
        if self.story_epoch == Some(epoch) {
            return;
        }

        if let Some((old_revision, old_font, previous)) = self.story_epoch {
            if previous != spread {
                self.artwork_preview_ready = false;
                self.element_draw = None;
                self.canvas_meshes = None;
                self.translated_frame = None;
                self.retain_recent_embedded_artwork(CROSS_SPREAD_ARTWORK_BYTES);
            }
            if old_revision == revision && old_font == font_generation {
                let previous_stories = std::mem::take(&mut self.stories);
                if let Some(position) = self
                    .recent_spreads
                    .iter()
                    .position(|item| item.index == spread)
                {
                    self.stories = self
                        .recent_spreads
                        .remove(position)
                        .expect("cached spread exists")
                        .stories;
                }

                let cost = previous_stories
                    .values()
                    .flat_map(|story| story.comp.lines.iter().chain(&story.notes))
                    .map(|line| line.segments.len())
                    .sum::<usize>();
                if cost <= RECENT_SEGMENT_LIMIT {
                    self.recent_spreads.push_front(RecentSpread {
                        index: previous,
                        stories: previous_stories,
                    });
                    self.recent_spreads.truncate(RECENT_SPREAD_LIMIT);
                }
            } else {
                self.stories.clear();
                self.recent_spreads.clear();
            }
        }
        if let Some(worker) = &self.story_worker {
            worker.ticket.fetch_add(1, Ordering::Relaxed);
        }
        self.failed_artwork.clear();
        self.story_epoch = Some(epoch);
    }

    fn refresh_font_atlas(&mut self, painter: &Painter) {
        let unit = painter.layout_no_wrap(
            "mm".into(),
            FontId::proportional(RULER_LABEL_SIZE),
            Color32::PLACEHOLDER,
        );
        // egui clears cached galleys when it repacks the atlas, which can
        // happen without a size change. Touch the unit label every canvas pass
        // so losing its cached galley also invalidates our atlas references.
        if self
            .ruler_unit_galley
            .as_ref()
            .is_some_and(|old| !Arc::ptr_eq(old, &unit))
        {
            self.shared_glyphs = SharedGlyphs::default();
            for story in self.stories.values_mut().chain(
                self.recent_spreads
                    .iter_mut()
                    .flat_map(|spread| spread.stories.values_mut()),
            ) {
                story.text.clear();
            }
            self.canvas_meshes = None;
            self.element_draw = None;
            self.paper_meshes = None;
            self.translated_frame = None;
            self.ruler_meshes = None;
        }
        self.ruler_unit_galley = Some(unit);
    }

    pub(crate) fn start_story_worker(&mut self, ctx: &egui::Context) {
        match StoryWorker::start(ctx.clone()) {
            Ok(worker) => self.story_worker = Some(worker),
            Err(error) => eprintln!("Unable to start the text preview worker: {error}"),
        }
    }

    pub(crate) fn start_artwork_worker(&mut self) -> std::io::Result<()> {
        if self.artwork_worker.is_some() {
            return Ok(());
        }
        let (send, jobs) = std::sync::mpsc::sync_channel::<ArtworkJob>(ARTWORK_DECODERS);
        let jobs = Arc::new(std::sync::Mutex::new(jobs));
        let mut started = 0;
        for index in 0..ARTWORK_DECODERS {
            let jobs = Arc::clone(&jobs);
            let worker = std::thread::Builder::new()
                .name(format!("recto-image-preview-{index}"))
                .spawn(move || {
                    crate::lower_background_thread_priority();
                    loop {
                        let job = jobs.lock().expect("artwork queue lock").recv();
                        let Ok(job) = job else { break };
                        let image = decode_canvas_image_rgba(
                            &job.key.source,
                            job.raster_limit,
                            job.key.svg_size,
                        )
                        .map(|(w, h, rgba)| {
                            ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba)
                        });
                        let _ = job.result.send(image);
                        job.redraw.request_repaint();
                    }
                });
            match worker {
                Ok(_) => started += 1,
                Err(error) if started == 0 => return Err(error),
                Err(_) => break,
            }
        }
        self.artwork_worker = Some(send);
        Ok(())
    }

    fn receive_story(&mut self) {
        for _ in 0..4 {
            let Some(worker) = self.story_worker.as_mut() else {
                return;
            };
            match worker.results.try_recv() {
                Ok(result) => {
                    let key = (result.epoch, result.frame_id);
                    worker.pending.remove(&key);
                    let rendered_id = if result.draft {
                        self.text_draft
                            .as_ref()
                            .and_then(|(id, draft)| (draft.id() == key.1).then_some(id.as_str()))
                    } else {
                        Some(key.1.as_str())
                    };
                    // A job frees a queue slot, so retry incomplete stationary
                    // artwork. A completed split mesh excludes the live frame
                    // and can survive a text result for that frame.
                    if self.canvas_meshes.as_ref().is_some_and(|meshes| {
                        !meshes.complete
                            || rendered_id.is_none()
                            || meshes.view.live_element.as_deref() != rendered_id
                    }) {
                        self.canvas_meshes = None;
                    }
                    let current = result.ticket == worker.ticket.load(Ordering::Relaxed)
                        && Some(key.0) == self.story_epoch
                        && (!result.draft
                            || self
                                .text_draft
                                .as_ref()
                                .is_some_and(|(_, draft)| draft.id() == key.1));
                    if let Some(story) = result.story.filter(|_| current) {
                        if self.translated_frame.as_ref().is_some_and(|frame| {
                            frame.view.live_element.as_deref() == Some(key.1.as_str())
                        }) {
                            self.translated_frame = None;
                        }
                        self.store_story_preview(key.1, story);
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => return,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.story_worker = None;
                    self.canvas_meshes = None;
                    return;
                }
            }
        }
    }

    fn store_story_preview(&mut self, id: String, story: CachedStory) {
        if let Some(draw) = &mut self.element_draw {
            draw.shapes.remove(&id);
        }
        self.stories.insert(id, story);
    }

    #[cfg(test)]
    fn store_story(&mut self, id: String, size: FrameSize, comp: StoryCompositionResult) {
        self.store_story_preview(id, CachedStory::new(size, comp, Vec::new()));
    }

    fn get_or_layout_story(
        &mut self,
        frame: &TextElement,
        state: &ProjectState,
        fonts: &Arc<FontManager>,
    ) -> Option<&mut CachedStory> {
        let size = frame_size(frame);
        if self
            .stories
            .get(&frame.id)
            .is_some_and(|story| story.size == size)
        {
            return self.stories.get_mut(&frame.id);
        }

        if self.story_worker.is_some() {
            self.queue_story_preview(frame, state, fonts);
        } else {
            let original = self
                .draft_source(frame)
                .map(|id| preview_frame(frame, id))
                .or_else(|| {
                    frame
                        .text
                        .contains("{{page}}")
                        .then(|| page_preview(frame, state))
                });
            let grid = &state.settings.baseline_grid;
            let (comp, notes) = compose_frame(
                original.as_ref().unwrap_or(frame),
                &state.paragraph_styles,
                state.character_styles.as_deref().unwrap_or_default(),
                fonts,
                grid.enabled.then_some(grid),
                &self.wrap_obstacles,
                self.note_settings.as_deref(),
            );
            self.store_story_preview(frame.id.clone(), CachedStory::new(size, comp, notes));
        }
        self.stories.get_mut(&frame.id)
    }

    fn draft_source(&self, frame: &TextElement) -> Option<&str> {
        self.text_draft
            .as_ref()
            .filter(|(_, draft)| draft.id() == frame.id)
            .map(|(id, _)| id.as_str())
    }

    fn queue_story_preview(
        &mut self,
        frame: &TextElement,
        state: &ProjectState,
        fonts: &Arc<FontManager>,
    ) {
        let Some(worker) = self.story_worker.as_mut() else {
            return;
        };
        let epoch = self.story_epoch.expect("active canvas epoch");
        let key = (epoch, frame.id.clone());
        let original_id = self
            .text_draft
            .as_ref()
            .filter(|(_, draft)| draft.id() == frame.id)
            .map(|(id, _)| id.as_str());
        if (original_id.is_none() && worker.pending.len() >= STORY_PREVIEW_QUEUE_LIMIT)
            || worker.pending.contains(&key)
        {
            return;
        }
        let characters = state.character_styles.as_deref().unwrap_or_default();
        let grid = &state.settings.baseline_grid;
        if worker.submit(StoryJob {
            epoch,
            ticket: worker.ticket.load(Ordering::Relaxed),
            frame: match original_id {
                Some(id) => preview_frame(frame, id),
                None if frame.text.contains("{{page}}") => page_preview(frame, state),
                None => preview_frame(frame, &frame.id),
            },
            fonts: Arc::clone(fonts),
            styles: state.paragraph_styles.clone(),
            characters: characters.to_vec(),
            baseline: grid.enabled.then(|| grid.clone()),
            draft_revision: original_id.map(|_| worker.draft_revision.load(Ordering::Relaxed)),
            source_id: original_id.map(|_| frame.id.clone()),
            obstacles: Arc::clone(&self.wrap_obstacles),
            note_settings: self.note_settings.clone(),
        }) {
            worker.pending.insert(key);
        }
    }

    fn get_or_load_image(
        &mut self,
        ctx: &egui::Context,
        im: &ImageElement,
        target_w_px: u32,
        target_h_px: u32,
    ) -> (Option<TextureHandle>, bool) {
        if im.src.is_empty() {
            return (None, true);
        }
        let source = im.src.trim_start();
        let is_svg = source.starts_with("data:image/svg")
            || looks_like_svg(source.as_bytes())
            || source
                .get(source.len().saturating_sub(4)..)
                .is_some_and(|suffix| suffix.eq_ignore_ascii_case(".svg"));
        let svg_size = (
            target_w_px.clamp(64, 1024).div_ceil(64) * 64,
            target_h_px.clamp(64, 1024).div_ceil(64) * 64,
        );
        let key = ImageKey {
            source: Arc::clone(&im.src),
            svg_size: is_svg.then_some(svg_size),
        };
        let max_side = ctx.input(|input| input.max_texture_side).min(1536) as u32;
        let display_side = match (im.fit_mode.as_str(), im.original_width, im.original_height) {
            ("fill", Some(w), Some(h)) if w > 0.0 && h > 0.0 => {
                // A cropped image can extend well beyond the visible frame.
                let scale = (f64::from(target_w_px) / w).max(f64::from(target_h_px) / h);
                (w.max(h) * scale).ceil() as u32
            }
            _ => target_w_px.max(target_h_px),
        };
        let raster_limit = raster_preview_limit(display_side, max_side);
        let previous = self.images.get_mut(&key).map(|preview| {
            self.artwork_use_sequence += 1;
            preview.last_used = self.artwork_use_sequence;
            &*preview
        });
        let texture = previous.map(|preview| preview.texture.clone());
        self.artwork_preview_ready |= texture.is_some();
        if previous.is_some_and(|preview| is_svg || preview.raster_limit >= raster_limit)
            || self.failed_artwork.contains(&key)
        {
            return (texture, true);
        }
        let decoder_limit = if self.artwork_preview_ready {
            ARTWORK_DECODERS
        } else {
            1
        };
        if self.pending_artwork.len() >= decoder_limit
            || self.pending_artwork.iter().any(|job| job.key == key)
        {
            return (texture, false);
        }

        let (send, result) = std::sync::mpsc::sync_channel(1);
        if let Err(error) = self.start_artwork_worker() {
            eprintln!("Unable to start the artwork preview worker: {error}");
            self.failed_artwork.insert(key);
            return (texture, true);
        }
        if let Err(error) = self
            .artwork_worker
            .as_ref()
            .expect("worker started")
            .try_send(ArtworkJob {
                key: key.clone(),
                raster_limit,
                result: send,
                redraw: ctx.clone(),
            })
        {
            if matches!(error, std::sync::mpsc::TrySendError::Full(_)) {
                return (texture, false);
            }
            self.artwork_worker = None;
            self.failed_artwork.insert(key);
            return (texture, true);
        }
        self.pending_artwork.push(PendingArtwork {
            spread: self.story_epoch.map_or(0, |epoch| epoch.2),
            raster_limit,
            key,
            result,
        });
        (texture, false)
    }

    fn receive_artwork(&mut self, ctx: &egui::Context, spread: usize) {
        // Upload at most one texture per UI pass and never wait for a slower
        // request when another decoder has already finished.
        let Some((index, result)) =
            self.pending_artwork
                .iter()
                .enumerate()
                .find_map(|(index, job)| match job.result.try_recv() {
                    Err(std::sync::mpsc::TryRecvError::Empty) => None,
                    result => Some((index, result)),
                })
        else {
            return;
        };
        let result = match result {
            Ok(image) => image,
            Err(std::sync::mpsc::TryRecvError::Empty) => unreachable!("empty results are skipped"),
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.artwork_worker = None;
                None
            }
        };
        let pending = self.pending_artwork.remove(index);
        if !self.pending_artwork.is_empty() {
            ctx.request_repaint();
        }
        // Revisit the current spread even if this job belonged to another one.
        // A visible image may have been waiting for a decoder slot.
        self.canvas_meshes = None;
        if pending.spread == spread {
            if let Some(image) = result {
                let texture =
                    ctx.load_texture("placed-artwork-preview", image, TextureOptions::LINEAR);
                self.artwork_preview_ready = true;
                self.artwork_use_sequence += 1;
                let replaced = self.images.insert(
                    pending.key,
                    ArtworkPreview {
                        texture,
                        raster_limit: pending.raster_limit,
                        last_used: self.artwork_use_sequence,
                    },
                );
                if let Some(previous) = replaced {
                    // Other frames can share this texture, but text and unrelated
                    // artwork keep their recorded shapes.
                    let texture_id = previous.texture.id();
                    if let Some(draw) = &mut self.element_draw {
                        draw.shapes.retain(|_, shapes| {
                            !shapes.iter().any(|shape| {
                                matches!(&shape.shape, egui::Shape::Mesh(mesh) if mesh.texture_id == texture_id)
                            })
                        });
                    }
                    if self.translated_frame.as_ref().is_some_and(|frame| {
                        frame
                            .meshes
                            .iter()
                            .any(|mesh| mesh.mesh.texture_id == texture_id)
                    }) {
                        self.translated_frame = None;
                    }
                }
            } else {
                self.failed_artwork.insert(pending.key);
            }
        }
    }
}

pub fn spread_transform(
    canvas_rect: Rect,
    state: &ProjectState,
    spread: &Spread,
    zoom: f32,
    pan_px: [f32; 2],
) -> (SpreadGeometry, f32, Pos2) {
    let geom = SpreadGeometry::for_spread(state, spread);
    let content = canvas_content_rect(canvas_rect);
    let padding = 64.0_f32.min(content.width().min(content.height()).max(1.0) * 0.25);
    let fit_scale = ((content.width() - padding).max(1.0) / geom.total_width_mm() as f32)
        .min((content.height() - padding).max(1.0) / geom.total_height_mm() as f32);
    let px_per_mm = fit_scale * zoom;
    let total_w = geom.total_width_mm() as f32 * px_per_mm;
    let total_h = geom.total_height_mm() as f32 * px_per_mm;
    let origin = Pos2::new(
        content.center().x - total_w * 0.5 + pan_px[0],
        content.center().y - total_h * 0.5 + pan_px[1],
    );
    (geom, px_per_mm, origin)
}

pub fn hit_test_resize_handle(
    spread: &Spread,
    selected_ids: &[String],
    layers: &[Layer],
    page_width_mm: f64,
    pointer_pos: Pos2,
    mm_to_pos: &dyn Fn(f64, f64) -> Pos2,
) -> Option<(String, ResizeHandle)> {
    find_resize_handle(
        spread,
        selected_ids,
        layers,
        page_width_mm,
        pointer_pos,
        mm_to_pos,
    )
    .map(|(frame, handle)| (frame.id().to_owned(), handle))
}

pub(crate) fn hit_test_active_resize_handle<'a>(
    session: &'a StudioSession,
    pointer: Pos2,
    mm_to_pos: &dyn Fn(f64, f64) -> Pos2,
) -> Option<(&'a CanvasElement, ResizeHandle)> {
    let spread = session.active_spread()?;
    let selected = &session.selected_ids;
    let layers = &session.state.layers;
    let page_width = session.state.settings.width_mm;
    match selected.as_slice() {
        [] => None,
        [id] => {
            let frame = session.frame_in(spread, id)?;
            let handle = resize_handle_at(frame, spread, layers, page_width, pointer, mm_to_pos)?;
            Some((frame, handle))
        }
        _ => {
            let indices = session.selected_frame_indices(spread);
            let mut best = None;
            for &(index, rank) in indices.iter() {
                if best.is_some_and(|(previous, _, _)| rank >= previous) {
                    continue;
                }
                let frame = &spread.elements[index];
                if let Some(handle) =
                    resize_handle_at(frame, spread, layers, page_width, pointer, mm_to_pos)
                {
                    best = Some((rank, frame, handle));
                    if rank == 0 {
                        break;
                    }
                }
            }
            best.map(|(_, frame, handle)| (frame, handle))
        }
    }
}

fn resize_handle_at(
    element: &CanvasElement,
    spread: &Spread,
    layers: &[Layer],
    page_width_mm: f64,
    pointer_pos: Pos2,
    mm_to_pos: &dyn Fn(f64, f64) -> Pos2,
) -> Option<ResizeHandle> {
    if !element_layout_editable(element, layers) {
        return None;
    }
    let x = element.x() + page_offset_mm(spread, page_width_mm, element.page_id());
    let bounds = Rect::from_min_max(
        mm_to_pos(x, element.y()),
        mm_to_pos(x + element.width(), element.y() + element.height()),
    );
    if !bounds.expand(7.0).contains(pointer_pos) {
        return None;
    }
    ResizeHandle::ALL
        .into_iter()
        .find(|handle| (handle.pos(bounds) - pointer_pos).length_sq() <= 49.0)
}

fn find_resize_handle<'a>(
    spread: &'a Spread,
    selected_ids: &[String],
    layers: &[Layer],
    page_width_mm: f64,
    pointer_pos: Pos2,
    mm_to_pos: &dyn Fn(f64, f64) -> Pos2,
) -> Option<(&'a CanvasElement, ResizeHandle)> {
    let hit =
        |frame| resize_handle_at(frame, spread, layers, page_width_mm, pointer_pos, mm_to_pos);
    match selected_ids {
        [] => None,
        [id] => spread
            .elements
            .iter()
            .find(|element| element.id() == id && element_layout_editable(element, layers))
            .and_then(|element| hit(element).map(|handle| (element, handle))),
        ids => {
            let mut priorities = HashMap::with_capacity(ids.len());
            for (index, id) in ids.iter().enumerate() {
                priorities.entry(id.as_str()).or_insert(index);
            }
            let mut best = None;
            for element in &spread.elements {
                let Some(&rank) = priorities.get(element.id()) else {
                    continue;
                };
                if best.is_some_and(|(previous, _, _)| rank >= previous) {
                    continue;
                }
                if let Some(handle) = hit(element) {
                    best = Some((rank, element, handle));
                    if rank == 0 {
                        break;
                    }
                }
            }
            best.map(|(_, element, handle)| (element, handle))
        }
    }
}

pub fn paint_spread_gpu(
    painter: &Painter,
    canvas_rect: Rect,
    session: &StudioSession,
    cache: &mut GpuRenderCache,
    spread: &Spread,
    mouse_pos: Option<Pos2>,
    motion: CanvasMotion,
) {
    #[cfg(test)]
    let mut checkpoint = cache.measure_canvas_stages.then(std::time::Instant::now);
    #[cfg(test)]
    let mut trace = |stage: &str| {
        if let Some(previous) = checkpoint.as_mut() {
            let now = std::time::Instant::now();
            eprintln!(
                "[recto-canvas] {stage} {:.2} ms",
                now.duration_since(*previous).as_secs_f64() * 1000.0
            );
            *previous = now;
        }
    };
    #[cfg(not(test))]
    let trace = |_: &str| {};
    let ctx = painter.ctx();
    cache.refresh_font_atlas(painter);
    let generation = session.fonts.generation();
    let epoch = (
        session.layout_revision,
        generation,
        session.state.active_spread_index,
    );
    if session.preserved_spread_layout == Some((epoch.0, epoch.2))
        && cache.story_epoch.is_some_and(|(revision, font, spread)| {
            revision.checked_add(1) == Some(epoch.0) && (font, spread) == (epoch.1, epoch.2)
        })
    {
        // Only the visible spread was verified unchanged. Drop other previews
        // so they cannot reuse text from before this edit.
        cache.story_epoch = Some(epoch);
        cache.recent_spreads.clear();
        if let Some(worker) = &cache.story_worker {
            worker.ticket.fetch_add(1, Ordering::Relaxed);
        }
    }
    let note_revision = (session.document_generation, session.layout_revision);
    if cache.note_revision != Some(note_revision) {
        cache.note_settings = PreviewNotes::from_document(&session.state.settings);
        cache.note_revision = Some(note_revision);
    }
    if cache.story_epoch != Some(epoch) {
        cache.inherited = Arc::new(parent_items(session, spread));
        cache.wrap_obstacles = Arc::new(
            cache
                .inherited
                .iter()
                .chain(spread.elements.iter())
                .filter(|element| {
                    crate::canvas::has_text_wrap(element)
                        && crate::canvas::element_is_visible(element, &session.state.layers)
                })
                .cloned()
                .collect(),
        );
    }
    if cache.artwork_document.replace(session.document_generation)
        != Some(session.document_generation)
    {
        cache.images.clear();
        cache.artwork_preview_ready = false;
        cache.failed_artwork.clear();
        for job in &mut cache.pending_artwork {
            job.spread = usize::MAX;
        }
        cache.canvas_meshes = None;
        cache.element_draw = None;
        cache.translated_frame = None;
    }
    cache.prepare_spread(epoch.0, epoch.1, epoch.2);
    cache.receive_artwork(ctx, epoch.2);
    cache.receive_story();
    cache.text_prep_pending = false;
    cache.refining_text = false;
    cache.text_prep_deadline = None;
    let (now, zoom_input) = ctx.input(|i| (i.time, i.zoom_delta() != 1.0));
    if zoom_input {
        cache.zoom_until = now + ZOOM_SETTLE.as_secs_f64();
    }
    cache.zoom_active = motion == CanvasMotion::Idle && now < cache.zoom_until;
    if cache.zoom_active {
        // An intervening paint (e.g. pointer motion) consumes egui's timer.
        ctx.request_repaint_after_secs((cache.zoom_until - now) as f32);
    }
    cache.text_viewport = Some(canvas_content_rect(canvas_rect).intersect(painter.clip_rect()));
    cache.idle_text_prep = motion == CanvasMotion::Idle
        && !ctx.input(|input| {
            input.pointer.any_down()
                || input.pointer.delta() != Vec2::ZERO
                || input.smooth_scroll_delta != Vec2::ZERO
                || input.zoom_delta() != 1.0
        });
    let live_element = (motion != CanvasMotion::Idle)
        .then(|| session.first_selected_id())
        .flatten();
    trace("prepare spread");
    // Keep the frame under the pointer responsive while the rest of the page prepares.
    if motion != CanvasMotion::LayoutPreview && cache.story_worker.is_some() {
        if let Some(CanvasElement::Text(frame)) =
            live_element.and_then(|id| session.frame_in(spread, id))
        {
            cache.get_or_layout_story(frame, &session.state, &session.fonts);
        }
    }
    let (geom, scale, origin) = spread_transform(
        canvas_rect,
        &session.state,
        spread,
        session.zoom,
        session.pan_px,
    );
    let to_pos = |x: f64, y: f64| {
        origin
            + Vec2::new(
                (geom.pasteboard_margin_mm + x) as f32 * scale,
                (geom.pasteboard_margin_mm + y) as f32 * scale,
            )
    };

    painter.rect_filled(
        canvas_rect,
        CornerRadius::ZERO,
        pasteboard_color(session.appearance.pasteboard, session.appearance.theme),
    );
    if let Some(texture) = (session.pdf_proof_mode || session.preview_plate.is_process())
        .then(|| cache.prepare_proof(ctx, session))
        .flatten()
    {
        painter.image(
            texture.id(),
            Rect::from_min_max(
                to_pos(0.0, 0.0),
                to_pos(geom.spread_width_mm, geom.spread_height_mm),
            ),
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
            Color32::WHITE,
        );
    } else {
        let mut view = CanvasView {
            revision: session.canvas_revision,
            spread: session.state.active_spread_index,
            rect: canvas_rect,
            scale: session.zoom,
            pan: session.pan_px,
            guides: session.show_guides,
            fast: session.fast_display,
            appearance: session.appearance.clone(),
            font_generation: session.fonts.generation(),
            pixels_per_point: ctx.pixels_per_point(),
            live_element: live_element.map(str::to_owned),
        };
        let atlas_size = ctx.fonts(|fonts| fonts.font_image_size());
        let content_rect = canvas_content_rect(canvas_rect);
        let retained_move = motion == CanvasMotion::Idle
            && cache.canvas_meshes.as_ref().is_some_and(|cached| {
                let Some(id) = cached.view.live_element.as_ref() else {
                    return false;
                };
                view.live_element = Some(id.clone());
                let transform = view.transform_from(&cached.view);
                cached.atlas_size == atlas_size
                    && cached.view.same_content(&view)
                    && view.reusable_zoom(&cached.view)
                    && transform.is_valid()
                    && cached.covers(transform.inverse() * content_rect)
                    && cache.translated_frame.as_ref().is_some_and(|frame| {
                        !frame.text_preview
                            && frame.view.same_content(&view)
                            && view.reusable_zoom(&frame.view)
                    })
            });
        if !retained_move {
            view.live_element = live_element.map(str::to_owned);
            if !matches!(motion, CanvasMotion::Move(_) | CanvasMotion::LayoutPreview) {
                cache.translated_frame = None;
            }
        }
        let live_element = view.live_element.clone();
        let live_element = live_element.as_deref();
        let mut paper_view = view.clone();
        paper_view.live_element = None;
        let settings = &session.state.settings;
        let paper_dimensions = [settings.width_mm, settings.height_mm];
        let paper_guides = view.guides.then(|| PaperGuides {
            bleed_mm: settings.bleed_mm,
            facing_pages: settings.facing_pages,
            margins: settings.margins.clone(),
            column_count: settings.column_count,
            gutter_mm: settings.column_gutter_mm,
            baseline: session
                .state
                .show_baseline_grid
                .then(|| settings.baseline_grid.clone()),
        });
        if cache.paper_meshes.as_ref().is_none_or(|paper| {
            let offset = Vec2::new(
                paper.view.pan[0] - view.pan[0],
                paper.view.pan[1] - view.pan[1],
            );
            paper.view.spread != paper_view.spread
                || paper.view.rect != paper_view.rect
                || paper.view.scale != paper_view.scale
                || paper.guides != paper_guides
                || paper.view.pixels_per_point != paper_view.pixels_per_point
                || paper.dimensions != paper_dimensions
                || paper
                    .page_sides
                    .iter()
                    .map(String::as_str)
                    .ne(spread.pages.iter().map(|page| page.side.as_str()))
                || !paper.coverage.contains_rect(content_rect.translate(offset))
        }) {
            let layer = egui::LayerId::new(
                egui::Order::Background,
                egui::Id::unique("recto_paper_meshes"),
            );
            let recorder = Painter::new(ctx.clone(), layer, Rect::EVERYTHING);
            paint_spread_paper(&recorder, session, spread, &geom, scale, &to_pos);
            let grid = &session.state.settings.baseline_grid;
            let coverage = if view.guides && grid.enabled && session.state.show_baseline_grid {
                let coverage = content_rect.expand(CANVAS_OVERSCAN);
                let page = Rect::from_min_max(
                    to_pos(0.0, 0.0),
                    to_pos(geom.spread_width_mm, geom.spread_height_mm),
                );
                paint_baseline_grid(&recorder.with_clip_rect(coverage), page, scale, grid);
                coverage
            } else {
                Rect::EVERYTHING
            };
            cache.paper_meshes = Some(PaperMeshes {
                view: paper_view,
                dimensions: paper_dimensions,
                page_sides: spread.pages.iter().map(|page| page.side.clone()).collect(),
                guides: paper_guides,
                coverage,
                meshes: record_canvas_meshes(ctx, layer, view.pixels_per_point),
            });
        }
        if let Some(paper) = &cache.paper_meshes {
            let delta = Vec2::new(
                view.pan[0] - paper.view.pan[0],
                view.pan[1] - paper.view.pan[1],
            );
            paint_cached_meshes(painter, content_rect, &paper.meshes, delta);
        }
        trace("paper and guides");
        let cached_transform = cache.canvas_meshes.as_ref().and_then(|cached| {
            if cached.atlas_size != atlas_size || !cached.view.same_content(&view) {
                return None;
            }
            let transform = view.transform_from(&cached.view);
            // During a pinch or wheel gesture, transform the whole spread
            // even across resolution thresholds. Never stretch uncovered
            // regions or reuse an edited, incomplete or split spread.
            let gesture = cache.zoom_active && cached.complete && live_element.is_none();
            if transform.scaling != 1.0
                && (motion != CanvasMotion::Idle || (!gesture && !view.reusable_zoom(&cached.view)))
            {
                return None;
            }
            if !transform.is_valid() || !cached.covers(transform.inverse() * content_rect) {
                return None;
            }
            Some(transform)
        });
        if cached_transform.is_none() {
            // Artwork textures and font galleys are shared across entries. The
            // recorded shapes only survive when their positions and styling match.
            let mut element_view = view.clone();
            element_view.live_element = None;
            if cache
                .element_draw
                .as_ref()
                .is_none_or(|draw| draw.view != element_view)
            {
                cache.element_draw = Some(ElementDrawCache {
                    view: element_view,
                    shapes: HashMap::new(),
                });
            }
            let layer = egui::LayerId::new(
                egui::Order::Background,
                egui::Id::unique("recto_canvas_meshes"),
            );
            // Record a margin around the viewport for nearby pans. Once the
            // viewport leaves that area, record the newly revealed artwork.
            let coverage = content_rect.expand(CANVAS_OVERSCAN);
            let recorder = Painter::new(ctx.clone(), layer, coverage);
            let foreground = live_element.map(|_| {
                let layer = egui::LayerId::new(
                    egui::Order::Background,
                    egui::Id::unique("recto_canvas_foreground"),
                );
                Painter::new(ctx.clone(), layer, coverage)
            });
            let (complete, contains_all_artwork, coverage) = paint_spread_content(
                ctx,
                &recorder,
                canvas_rect,
                session,
                cache,
                spread,
                live_element.zip(foreground.as_ref()),
            );
            trace("record artwork");
            let meshes = record_canvas_meshes(ctx, layer, view.pixels_per_point);
            let foreground = foreground.map_or_else(Vec::new, |recorder| {
                record_canvas_meshes(ctx, recorder.layer_id(), view.pixels_per_point)
            });
            trace("tessellate artwork");
            let atlas_size = ctx.fonts(|fonts| fonts.font_image_size());
            cache.canvas_meshes = Some(CanvasMeshes {
                view: view.clone(),
                atlas_size,
                coverage,
                meshes,
                foreground,
                complete,
                contains_all_artwork,
            });
        }
        let stationary_text_pending = cache.text_prep_pending || cache.refining_text;
        let transform = cached_transform.unwrap_or(egui::emath::TSTransform::IDENTITY);
        if let Some(cached) = &cache.canvas_meshes {
            paint_transformed_cached_meshes(painter, canvas_rect, &cached.meshes, transform);
        }
        if let Some(element) = live_element.and_then(|id| session.frame_in(spread, id)) {
            let clip = canvas_content_rect(canvas_rect);
            let offset = page_offset_mm(spread, session.state.settings.width_mm, element.page_id());
            let (dx, dy) = motion.translation().unwrap_or_default();
            let to_page_pos = |x, y| to_pos(x + offset + dx, y + dy);
            let draft = cache.text_draft.as_ref().and_then(|(id, draft)| {
                (id == element.id() && motion == CanvasMotion::Edit).then(|| Arc::clone(draft))
            });
            let element = if let Some(draft) = draft.as_deref() {
                if let CanvasElement::Text(text) = draft {
                    if cache
                        .get_or_layout_story(text, &session.state, &session.fonts)
                        .is_some()
                    {
                        draft
                    } else {
                        element
                    }
                } else {
                    element
                }
            } else {
                element
            };
            if retained_move
                || motion.translation().is_some()
                || (motion == CanvasMotion::LayoutPreview
                    && matches!(element, CanvasElement::Text(_)))
            {
                paint_translated_frame(
                    painter,
                    clip,
                    session,
                    cache,
                    element,
                    &to_page_pos,
                    scale,
                    view.clone(),
                    motion == CanvasMotion::LayoutPreview,
                );
            } else {
                paint_element(
                    ctx,
                    &painter.with_clip_rect(clip),
                    session,
                    cache,
                    element,
                    &to_page_pos,
                    scale,
                );
            }
        }
        if let Some(cached) = &cache.canvas_meshes {
            if !cached.foreground.is_empty() {
                paint_transformed_cached_meshes(
                    painter,
                    canvas_rect,
                    &cached.foreground,
                    transform,
                );
            }
        }
        if stationary_text_pending {
            cache.canvas_meshes = None;
        }
    }
    if session.tac_overlay || session.preview_plate == Plate::Spot {
        separations::paint_overlay(
            &painter.with_clip_rect(canvas_content_rect(canvas_rect)),
            session,
            spread,
            &to_pos,
        );
    }
    let accent = ctx.global_style().visuals.selection.stroke.color;
    let selection_bounds = paint_selection_and_guides(
        &painter.with_clip_rect(canvas_content_rect(canvas_rect)),
        spread,
        session,
        &to_pos,
        &geom,
        accent,
        motion.translation(),
    );
    trace("artwork and selection");
    paint_cached_rulers(
        painter,
        cache,
        canvas_rect,
        to_pos(0.0, 0.0),
        scale,
        generation,
        selection_bounds,
    );
    paint_ruler_cursor(painter, canvas_rect, mouse_pos, accent);
    trace("rulers");
    if cache.text_prep_pending || (cache.refining_text && !cache.zoom_active) {
        ctx.request_repaint();
    }
}

pub(crate) fn paint_cached_meshes<'a>(
    painter: &Painter,
    viewport: Rect,
    meshes: impl IntoIterator<Item = &'a CachedMesh>,
    delta: Vec2,
) {
    paint_transformed_cached_meshes(
        painter,
        viewport,
        meshes,
        egui::emath::TSTransform::from_translation(delta),
    );
}

fn paint_transformed_cached_meshes<'a>(
    painter: &Painter,
    viewport: Rect,
    meshes: impl IntoIterator<Item = &'a CachedMesh>,
    transform: egui::emath::TSTransform,
) {
    let source_view = transform.inverse() * viewport.intersect(painter.clip_rect());
    if !source_view.is_positive() {
        return;
    }
    painter.ctx().graphics_mut(|layers| {
        let list = layers.entry(painter.layer_id());
        let start = list.next_idx();
        for cached in meshes {
            if cached.visible_bounds.intersect(source_view).is_positive() {
                let clipped = cached.clip_rect.intersect(source_view);
                list.add(clipped, egui::Shape::Mesh(Arc::clone(&cached.mesh)));
            }
        }
        if transform != egui::emath::TSTransform::IDENTITY {
            list.transform_after_rounding_range(start, list.next_idx(), transform);
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn paint_translated_frame(
    painter: &Painter,
    clip: Rect,
    session: &StudioSession,
    cache: &mut GpuRenderCache,
    element: &CanvasElement,
    to_page_pos: &dyn Fn(f64, f64) -> Pos2,
    scale: f32,
    view: CanvasView,
    text_preview: bool,
) {
    let ctx = painter.ctx();
    let origin = to_page_pos(element.x(), element.y());
    let viewport = clip.intersect(painter.clip_rect());
    let resizing = match element {
        CanvasElement::Text(text) if text_preview => Some(text),
        _ => None,
    };
    let clip = if let Some(text) = resizing {
        let bounds = text_frame_rect(text, to_page_pos);
        paint_text_frame(&painter.with_clip_rect(clip), text, bounds, scale);
        bounds.intersect(viewport)
    } else {
        viewport
    };
    if !clip.is_positive() {
        return;
    }
    let atlas_size = ctx.fonts(|fonts| fonts.font_image_size());
    let transform_from = |frame: &TranslatedFrame| {
        let scale = view.scale / frame.view.scale;
        egui::emath::TSTransform::new(origin.to_vec2() - frame.origin.to_vec2() * scale, scale)
    };
    if cache.translated_frame.as_ref().is_none_or(|frame| {
        let transform = transform_from(frame);
        frame.atlas_size != atlas_size
            || frame.text_preview != text_preview
            || !frame.view.same_content(&view)
            || !view.reusable_zoom(&frame.view)
            || !transform.is_valid()
            || !frame.coverage.contains_rect(transform.inverse() * viewport)
    }) {
        cache.translated_frame = None;
        let layer = egui::LayerId::new(
            egui::Order::Background,
            egui::Id::unique("recto_translated_frame"),
        );
        // Retain enough nearby artwork to translate the same mesh during a
        // drag while bounding the preparation work for very large frames.
        let coverage = viewport.expand(CANVAS_OVERSCAN);
        let recorder = Painter::new(ctx.clone(), layer, coverage);
        let complete = if let Some(text) = resizing {
            if let Some(size) = cache.stories.get(&text.id).map(|story| story.size) {
                // Cache the old glyph geometry once. The live frame is drawn
                // separately and clips the same glyphs at each new size.
                let bounds = Rect::from_min_max(
                    origin,
                    to_page_pos(
                        text.x + f64::from_bits(size.0).max(4.0),
                        text.y + f64::from_bits(size.1).max(4.0),
                    ),
                );
                paint_text_content(&recorder, text, bounds, scale, session, cache, true)
            } else {
                false
            }
        } else {
            paint_element(ctx, &recorder, session, cache, element, to_page_pos, scale)
        };
        let meshes = record_canvas_meshes(ctx, layer, view.pixels_per_point);
        if !complete {
            // Paint the partial preview this frame and retry on the next one.
            paint_cached_meshes(painter, clip, &meshes, Vec2::ZERO);
            return;
        }
        cache.translated_frame = Some(TranslatedFrame {
            view: view.clone(),
            atlas_size: ctx.fonts(|fonts| fonts.font_image_size()),
            origin,
            coverage,
            text_preview,
            meshes,
        });
    }
    if let Some(frame) = &cache.translated_frame {
        paint_transformed_cached_meshes(painter, clip, &frame.meshes, transform_from(frame));
    }
}

pub(crate) fn record_canvas_meshes(
    ctx: &egui::Context,
    layer: egui::LayerId,
    pixels_per_point: f32,
) -> Vec<CachedMesh> {
    let shapes = ctx.graphics_mut(|layers| {
        let list = std::mem::take(layers.entry(layer));
        list.all_entries().cloned().collect()
    });
    ctx.tessellate(shapes, pixels_per_point)
        .into_iter()
        .filter_map(|item| match item.primitive {
            egui::epaint::Primitive::Mesh(mesh) => {
                let visible_bounds = mesh.calc_bounds().intersect(item.clip_rect);
                visible_bounds.is_positive().then(|| CachedMesh {
                    clip_rect: item.clip_rect,
                    visible_bounds,
                    mesh: Arc::new(mesh),
                })
            }
            egui::epaint::Primitive::Callback(_) => None,
        })
        .collect()
}

fn parent_items(session: &StudioSession, spread: &Spread) -> Vec<CanvasElement> {
    let sides = spread
        .pages
        .iter()
        .map(|page| page.side.clone())
        .collect::<Vec<_>>();
    let detached = spread
        .detached_master_element_ids
        .as_deref()
        .unwrap_or_default();
    fn source_id(element: &CanvasElement) -> Option<&str> {
        match element {
            CanvasElement::Text(item) => item.master_source_id.as_deref(),
            CanvasElement::Image(item) => item.master_source_id.as_deref(),
            CanvasElement::Shape(item) => item.master_source_id.as_deref(),
            CanvasElement::Table(item) => item.master_source_id.as_deref(),
            CanvasElement::Path(item) => item.master_source_id.as_deref(),
        }
    }
    recto_core::story::resolve_master_spread(
        &session.state.master_spreads,
        spread.master_spread_id.as_deref(),
        &sides,
    )
    .into_iter()
    .filter_map(|mut item| {
        if detached.iter().any(|id| id == item.id())
            || spread
                .elements
                .iter()
                .any(|local| source_id(local) == Some(item.id()))
        {
            return None;
        }
        let side = session
            .state
            .master_spreads
            .iter()
            .flat_map(|master| &master.pages)
            .find(|page| page.id == item.page_id())
            .map(|page| page.side.as_str());
        let page = spread
            .pages
            .iter()
            .find(|page| Some(page.side.as_str()) == side)
            .or_else(|| spread.pages.first())?;
        item.set_page_id(page.id.clone());
        Some(item)
    })
    .collect()
}

fn paint_spread_paper(
    painter: &Painter,
    session: &StudioSession,
    spread: &Spread,
    geom: &SpreadGeometry,
    px_per_mm: f32,
    mm_to_pos: &dyn Fn(f64, f64) -> Pos2,
) {
    let spread_tl = mm_to_pos(0.0, 0.0);
    let spread_br = mm_to_pos(geom.spread_width_mm, geom.spread_height_mm);
    let spread_rect = Rect::from_min_max(spread_tl, spread_br);

    // Soft ambient paper shadow
    for (expand, alpha) in [(10.0, 18), (5.0, 34), (2.0, 52)] {
        let sr = spread_rect.translate(Vec2::new(0.0, 3.0)).expand(expand);
        painter.rect_filled(
            sr,
            CornerRadius::same(2),
            Color32::from_rgba_unmultiplied(0, 0, 0, alpha),
        );
    }

    // Crisp white paper sheet
    painter.rect_filled(spread_rect, CornerRadius::ZERO, Color32::WHITE);

    // Central spine crease & facing-page subtle shading
    if spread.pages.len() > 1 {
        let spine_x = mm_to_pos(session.state.settings.width_mm, 0.0).x;
        let gutter_w = (4.5 * px_per_mm).clamp(4.0, 22.0);
        painter.rect_filled(
            Rect::from_min_max(
                Pos2::new(spine_x - gutter_w, spread_rect.min.y),
                Pos2::new(spine_x, spread_rect.max.y),
            ),
            CornerRadius::ZERO,
            Color32::from_rgba_unmultiplied(15, 23, 42, 16),
        );
        painter.line_segment(
            [
                Pos2::new(spine_x, spread_rect.min.y),
                Pos2::new(spine_x, spread_rect.max.y),
            ],
            Stroke::new(1.0, Color32::from_rgba_unmultiplied(100, 116, 139, 90)),
        );
    }

    // Bleed, trim, margins, columns & baseline guides
    if session.show_guides {
        let bleed = session.state.settings.bleed_mm.max(0.0);
        if bleed > 0.0 {
            let bl_rect = Rect::from_min_max(
                mm_to_pos(-bleed, -bleed),
                mm_to_pos(geom.spread_width_mm + bleed, geom.spread_height_mm + bleed),
            );
            painter.rect_stroke(
                bl_rect,
                CornerRadius::ZERO,
                Stroke::new(0.9, ACCENT_BLEED),
                StrokeKind::Middle,
            );
        }

        let pw = session.state.settings.width_mm;
        let ph = session.state.settings.height_mm;
        let m = &session.state.settings.margins;
        for (pi, page) in spread.pages.iter().enumerate() {
            let px0 = pi as f64 * pw;
            let left_m = if session.state.settings.facing_pages && page.side == "left" {
                m.outside_mm
            } else {
                m.inside_mm
            };
            let right_m = if session.state.settings.facing_pages && page.side == "left" {
                m.inside_mm
            } else {
                m.outside_mm
            };
            let margin_rect = Rect::from_min_max(
                mm_to_pos(px0 + left_m, m.top_mm),
                mm_to_pos(px0 + pw - right_m, ph - m.bottom_mm),
            );
            painter.rect_stroke(
                margin_rect,
                CornerRadius::ZERO,
                Stroke::new(0.85, Color32::from_rgba_unmultiplied(181, 23, 158, 130)),
                StrokeKind::Middle,
            );
            if session.state.settings.column_count > 1 {
                let cw_total = (pw - left_m - right_m).max(1.0);
                let gutter = session.state.settings.column_gutter_mm;
                let cols = session.state.settings.column_count;
                let col_w = (cw_total - gutter * (cols as f64 - 1.0)) / cols as f64;
                let col_stroke =
                    Stroke::new(0.75, Color32::from_rgba_unmultiplied(181, 23, 158, 95));
                for c in 1..cols {
                    let gx = px0 + left_m + c as f64 * col_w + (c - 1) as f64 * gutter;
                    painter.line_segment(
                        [mm_to_pos(gx, m.top_mm), mm_to_pos(gx, ph - m.bottom_mm)],
                        col_stroke,
                    );
                    painter.line_segment(
                        [
                            mm_to_pos(gx + gutter, m.top_mm),
                            mm_to_pos(gx + gutter, ph - m.bottom_mm),
                        ],
                        col_stroke,
                    );
                }
            }
        }
    }

    painter.rect_stroke(
        spread_rect,
        CornerRadius::ZERO,
        Stroke::new(1.0, Color32::from_rgb(148, 163, 184)),
        StrokeKind::Outside,
    );
}

fn paint_baseline_grid(painter: &Painter, page: Rect, scale: f32, grid: &BaselineGridSettings) {
    let visible = page.intersect(painter.clip_rect());
    if !visible.is_positive() || !scale.is_finite() || scale <= 0.0 {
        return;
    }
    let scale = f64::from(scale);
    let step = (grid.increment_pt * PT_TO_MM).max(1.0) * scale;
    let origin = f64::from(page.top()) + grid.start_mm * scale;
    if !step.is_finite() || !origin.is_finite() {
        return;
    }
    // Skip lines at low zoom and start at the first visible grid line. Keep
    // the original phase so panning never shifts the grid relative to the page.
    let step = step * (2.0 / step).ceil().max(1.0);
    let top = f64::from(visible.top());
    let bottom = f64::from(visible.bottom()).min(f64::from(page.bottom()) - 2.0 * scale);
    let first = if top > origin {
        top + (origin.rem_euclid(step) - top.rem_euclid(step)).rem_euclid(step)
    } else {
        origin
    };
    let count = ((bottom - first) / step).ceil().max(0.0) as usize;
    if count == 0 {
        return;
    }
    let color = Color32::from_rgba_unmultiplied(14, 165, 233, 45);
    let mut lines = egui::Mesh::default();
    lines.vertices.reserve(count * 4);
    lines.indices.reserve(count * 6);
    for index in 0..count {
        let y = (first + index as f64 * step) as f32;
        lines.add_colored_rect(
            Rect::from_min_max(
                Pos2::new(visible.left(), y - 0.3),
                Pos2::new(visible.right(), y + 0.3),
            ),
            color,
        );
    }
    painter.add(egui::Shape::mesh(lines));
}

fn paint_spread_content(
    ctx: &egui::Context,
    painter: &Painter,
    canvas_rect: Rect,
    session: &StudioSession,
    cache: &mut GpuRenderCache,
    spread: &Spread,
    split_at: Option<(&str, &Painter)>,
) -> (bool, bool, Rect) {
    let (geom, px_per_mm, origin) = spread_transform(
        canvas_rect,
        &session.state,
        spread,
        session.zoom,
        session.pan_px,
    );
    let mm_to_pos = |x: f64, y: f64| {
        origin
            + Vec2::new(
                (geom.pasteboard_margin_mm + x) as f32 * px_per_mm,
                (geom.pasteboard_margin_mm + y) as f32 * px_per_mm,
            )
    };
    let inherited = Arc::clone(&cache.inherited);
    let items = |index| {
        if index < inherited.len() {
            &inherited[index]
        } else {
            &spread.elements[index - inherited.len()]
        }
    };
    if cache.paint_order.as_ref().is_none_or(|order| {
        order.revision != session.canvas_revision
            || order.spread != session.state.active_spread_index
            || order.element_count != spread.elements.len()
            || !Arc::ptr_eq(&order.inherited, &inherited)
    }) {
        let mut indices: Vec<_> = (0..inherited.len() + spread.elements.len())
            .filter(|&index| element_is_visible(items(index), &session.state.layers))
            .collect();
        indices.sort_by_key(|&index| element_z_index(items(index)));
        cache.paint_order = Some(SpreadPaintOrder {
            revision: session.canvas_revision,
            spread: session.state.active_spread_index,
            element_count: spread.elements.len(),
            inherited: Arc::clone(&inherited),
            indices: Arc::new(indices),
        });
    }
    let order = Arc::clone(
        &cache
            .paint_order
            .as_ref()
            .expect("paint order prepared")
            .indices,
    );

    // The paint pass includes overscan for panning. Fill the worker queue
    // with on-screen text first, without changing the spread's paint order.
    if let Some(viewport) = cache.text_viewport.filter(|rect| rect.is_positive()) {
        for &index in order.iter() {
            if cache
                .story_worker
                .as_ref()
                .is_none_or(|worker| worker.pending.len() >= STORY_PREVIEW_QUEUE_LIMIT)
            {
                break;
            }
            let CanvasElement::Text(frame) = items(index) else {
                continue;
            };
            if split_at.is_some_and(|(id, _)| id == frame.id)
                || cache
                    .stories
                    .get(&frame.id)
                    .is_some_and(|story| story.size == frame_size(frame))
            {
                continue;
            }
            let offset = page_offset_mm(spread, session.state.settings.width_mm, &frame.page_id);
            let bounds = text_frame_rect(frame, &|x, y| mm_to_pos(x + offset, y));
            if viewport.intersects(bounds) {
                cache.queue_story_preview(frame, &session.state, &session.fonts);
            }
        }
    }

    #[cfg(test)]
    let measure = cache.measure_canvas_stages;
    let mut painter = painter;
    let mut complete = true;
    let mut contains_all_artwork = true;
    let mut coverage = painter.clip_rect();
    for &index in order.iter() {
        let el = items(index);
        if let Some((_, foreground)) = split_at.filter(|(id, _)| *id == el.id()) {
            // Only the moving frame is drawn live. Keep the surrounding meshes
            // in their original order, including frames with the same z-index.
            painter = foreground;
            continue;
        }
        let page_x = page_offset_mm(spread, session.state.settings.width_mm, el.page_id());
        let to_page_pos = |x, y| mm_to_pos(page_x + x, y);
        if let (CanvasElement::Text(frame), Some(viewport)) = (el, cache.text_viewport) {
            if cache.story_worker.is_some()
                && cache
                    .stories
                    .get(&frame.id)
                    .is_none_or(|story| story.size != frame_size(frame))
            {
                let bounds = text_frame_rect(frame, &to_page_pos).expand(16.0);
                if bounds.intersects(painter.clip_rect()) && !bounds.intersects(viewport) {
                    coverage = exclude_offscreen_text(coverage, viewport, bounds);
                    contains_all_artwork = false;
                    continue;
                }
            }
        }
        contains_all_artwork = contains_all_artwork
            && artwork_inside_clip(el, &to_page_pos, px_per_mm, painter.clip_rect());
        // Only store completed artwork and text. Placeholders must be revisited
        // when a preview job frees a slot or supplies the actual content.
        let reusable = cache
            .element_draw
            .as_ref()
            .is_some_and(|draw| draw.shapes.len() < 512 || draw.shapes.contains_key(el.id()))
            && match el {
                CanvasElement::Text(frame) => cache
                    .stories
                    .get(&frame.id)
                    .is_some_and(|story| story.size == frame_size(frame)),
                _ => true,
            };
        if reusable {
            if let Some(shapes) = cache
                .element_draw
                .as_ref()
                .and_then(|draw| draw.shapes.get(el.id()))
            {
                if !shapes.is_empty() {
                    // The recorder is always fully opaque. Replay the saved
                    // shapes under one graphics lock instead of locking for
                    // every glyph, path segment, or table cell.
                    ctx.graphics_mut(|layers| {
                        let list = layers.entry(painter.layer_id());
                        for shape in shapes {
                            list.add(shape.clip_rect, shape.shape.clone());
                        }
                    });
                }
                continue;
            }
        }
        let layer = painter.layer_id();
        let start = reusable.then(|| {
            ctx.graphics(|layers| layers.get(layer).map_or(0, |list| list.all_entries().len()))
        });
        #[cfg(test)]
        let paint_started = measure.then(std::time::Instant::now);
        let drawn = paint_element(ctx, painter, session, cache, el, &to_page_pos, px_per_mm);
        complete &= drawn;
        #[cfg(test)]
        if let Some(started) = paint_started {
            let elapsed = started.elapsed();
            if elapsed.as_millis() >= 5 {
                eprintln!(
                    "[recto-canvas] draw {} {:.2} ms",
                    el.element_type(),
                    elapsed.as_secs_f64() * 1000.0
                );
            }
        }
        if let Some(start) = start.filter(|_| drawn) {
            let shapes = ctx.graphics(|layers| {
                layers
                    .get(layer)
                    .map(|list| list.all_entries().skip(start).cloned().collect())
                    .unwrap_or_default()
            });
            if let Some(draw) = &mut cache.element_draw {
                draw.shapes.insert(el.id().to_owned(), shapes);
            }
        }
    }
    (complete, contains_all_artwork, coverage)
}

fn exclude_offscreen_text(coverage: Rect, viewport: Rect, bounds: Rect) -> Rect {
    // Keep the largest rectangle that still covers the viewport and excludes
    // this frame. A frame located diagonally offers two possible crops.
    let mut best = viewport;
    for axis in 0..2 {
        let mut candidate = coverage;
        if bounds.max[axis] <= viewport.min[axis] {
            candidate.min[axis] = candidate.min[axis].max(bounds.max[axis]);
        } else if bounds.min[axis] >= viewport.max[axis] {
            candidate.max[axis] = candidate.max[axis].min(bounds.min[axis]);
        } else {
            continue;
        }
        if candidate.area() > best.area() {
            best = candidate;
        }
    }
    best
}

fn artwork_inside_clip(
    element: &CanvasElement,
    to_pos: &dyn Fn(f64, f64) -> Pos2,
    scale: f32,
    clip: Rect,
) -> bool {
    let (minimum_size, padding) = match element {
        // Text is clipped to its frame. The overset badge can extend past
        // the edge of a very small frame.
        CanvasElement::Text(_) => (4.0, 16.0),
        CanvasElement::Image(image) => (1.0, (image.border_width_mm as f32 * scale).max(1.0)),
        CanvasElement::Shape(shape) => (0.5, (shape.stroke_width_mm as f32 * scale).max(1.5)),
        CanvasElement::Table(table) => (
            4.0,
            (table.border_width_mm.max(0.25) as f32 * scale).max(0.5),
        ),
        CanvasElement::Path(path) => return vector_path_inside_clip(path, to_pos, scale, clip),
    };
    let bounds = Rect::from_min_max(
        to_pos(element.x(), element.y()),
        to_pos(
            element.x() + element.width().max(minimum_size),
            element.y() + element.height().max(minimum_size),
        ),
    );
    clip.contains_rect(bounds.expand(padding + 2.0))
}

fn vector_path_inside_clip(
    path: &VectorPathElement,
    to_pos: &dyn Fn(f64, f64) -> Pos2,
    scale: f32,
    clip: Rect,
) -> bool {
    if path.nodes.len() < 2 {
        return true;
    }
    let padding = (path.stroke_width_mm as f32 * scale).max(1.0) * 2.0 + 2.0;
    let clip = clip.shrink(padding);
    // A cubic segment stays inside the hull of its anchors and control
    // handles. Ignore unused handles on the ends of an open path.
    let last = path.nodes.len() - 1;
    path.nodes.iter().enumerate().all(|(index, node)| {
        let inside = |x, y| clip.contains(to_pos(path.x + x, path.y + y));
        inside(node.x, node.y)
            && (index == 0 && !path.closed
                || node
                    .handle_in
                    .as_ref()
                    .is_none_or(|point| inside(point.x, point.y)))
            && (index == last && !path.closed
                || node
                    .handle_out
                    .as_ref()
                    .is_none_or(|point| inside(point.x, point.y)))
    })
}

fn paint_element(
    ctx: &egui::Context,
    painter: &Painter,
    session: &StudioSession,
    cache: &mut GpuRenderCache,
    element: &CanvasElement,
    to_pos: &dyn Fn(f64, f64) -> Pos2,
    scale: f32,
) -> bool {
    match element {
        CanvasElement::Shape(item) => paint_shape(painter, item, to_pos, scale),
        CanvasElement::Path(item) => paint_vector_path(painter, item, to_pos, scale),
        CanvasElement::Image(item) if session.fast_display => {
            let r = Rect::from_min_max(
                to_pos(item.x, item.y),
                to_pos(item.x + item.width, item.y + item.height),
            );
            let stroke = Stroke::new(1., Color32::GRAY);
            painter.rect_stroke(r, 0, stroke, StrokeKind::Inside);
            painter.line_segment([r.left_top(), r.right_bottom()], stroke);
            painter.line_segment([r.left_bottom(), r.right_top()], stroke);
        }
        CanvasElement::Image(item) => return paint_image(ctx, painter, cache, item, to_pos, scale),
        CanvasElement::Table(item) => paint_table(painter, item, to_pos, scale, session),
        CanvasElement::Text(item) => {
            return paint_text(painter, item, to_pos, scale, session, cache);
        }
    }
    true
}

fn paint_shape(
    painter: &Painter,
    sh: &ShapeElement,
    mm_to_pos: &dyn Fn(f64, f64) -> Pos2,
    px_per_mm: f32,
) {
    let tl = mm_to_pos(sh.x, sh.y);
    let br = mm_to_pos(sh.x + sh.width.max(0.5), sh.y + sh.height.max(0.5));
    let r = Rect::from_min_max(tl, br);
    let fill = parse_color32(&sh.fill_color, sh.opacity);
    let stroke = (sh.stroke_width_mm > 0.0)
        .then(|| parse_color32(&sh.stroke_color, sh.opacity))
        .flatten()
        .map(|c| Stroke::new((sh.stroke_width_mm as f32 * px_per_mm).max(0.5), c))
        .unwrap_or(Stroke::NONE);
    // Include the stroke and antialiasing fringe at the viewport edge.
    if !r
        .expand(stroke.width.max(1.5) * 0.5 + 1.0)
        .intersects(painter.clip_rect())
    {
        return;
    }

    match sh.shape_kind.as_str() {
        "line" => {
            let cy = r.center().y;
            let lstroke = if stroke == Stroke::NONE {
                Stroke::new(1.5, Color32::from_rgb(15, 23, 42))
            } else {
                stroke
            };
            painter.line_segment([Pos2::new(r.min.x, cy), Pos2::new(r.max.x, cy)], lstroke);
        }
        "ellipse" | "circle" => {
            painter.add(egui::Shape::ellipse_filled(
                r.center(),
                r.size() * 0.5,
                fill.unwrap_or(Color32::TRANSPARENT),
            ));
            if stroke != Stroke::NONE {
                painter.add(egui::Shape::ellipse_stroke(
                    r.center(),
                    r.size() * 0.5,
                    stroke,
                ));
            }
        }
        _ => {
            if let Some(fc) = fill {
                painter.rect_filled(r, CornerRadius::ZERO, fc);
            }
            if stroke != Stroke::NONE {
                painter.rect_stroke(r, CornerRadius::ZERO, stroke, StrokeKind::Middle);
            }
        }
    }
}

fn paint_vector_path(
    painter: &Painter,
    vp: &VectorPathElement,
    mm_to_pos: &dyn Fn(f64, f64) -> Pos2,
    px_per_mm: f32,
) {
    if vp.nodes.len() < 2 {
        return;
    }
    let to_pos = |nx: f64, ny: f64| mm_to_pos(vp.x + nx, vp.y + ny);
    let stroke = (vp.stroke_width_mm > 0.0)
        .then(|| parse_color32(&vp.stroke_color, vp.opacity))
        .flatten()
        .map(|c| Stroke::new((vp.stroke_width_mm as f32 * px_per_mm).max(0.8), c))
        .unwrap_or(Stroke::new(1.0, Color32::from_rgb(30, 41, 59)));

    let clip = painter.clip_rect().expand(stroke.width * 2.0 + 2.0);
    if vp.closed {
        if let Some(fill) = parse_color32(&vp.fill_color, vp.opacity) {
            let points = vp.nodes.iter().map(|node| to_pos(node.x, node.y));
            let mut bounds = Rect::NOTHING;
            for point in points.clone() {
                bounds.extend_with(point);
            }
            if bounds.intersects(clip) {
                let pts = points.collect();
                painter.add(egui::Shape::convex_polygon(pts, fill, Stroke::NONE));
            }
        }
    }

    let closing = vp
        .closed
        .then(|| (&vp.nodes[vp.nodes.len() - 1], &vp.nodes[0]));
    for (a, b) in vp
        .nodes
        .windows(2)
        .map(|pair| (&pair[0], &pair[1]))
        .chain(closing)
    {
        let p0 = to_pos(a.x, a.y);
        let c1 = a
            .handle_out
            .as_ref()
            .map(|h| to_pos(h.x, h.y))
            .unwrap_or(p0);
        let p3 = to_pos(b.x, b.y);
        let c2 = b.handle_in.as_ref().map(|h| to_pos(h.x, h.y)).unwrap_or(p3);
        // A Bézier segment lies inside the hull of its anchors and handles.
        // Either anchor can be off-screen even when the curve crosses the viewport.
        let points = [p0, c1, c2, p3];
        let bounds = Rect::from_points(&points);
        if !bounds.intersects(clip) {
            continue;
        }
        let bez = egui::epaint::CubicBezierShape::from_points_stroke(
            points,
            false,
            Color32::TRANSPARENT,
            stroke,
        );
        painter.add(bez);
    }
}

fn paint_image(
    ctx: &egui::Context,
    painter: &Painter,
    cache: &mut GpuRenderCache,
    im: &ImageElement,
    mm_to_pos: &dyn Fn(f64, f64) -> Pos2,
    px_per_mm: f32,
) -> bool {
    let tl = mm_to_pos(im.x, im.y);
    let br = mm_to_pos(im.x + im.width.max(1.0), im.y + im.height.max(1.0));
    let rect = Rect::from_min_max(tl, br);
    let stroke_width = (im.border_width_mm as f32 * px_per_mm).max(0.5);
    if !rect
        .expand(stroke_width * 0.5)
        .intersects(painter.clip_rect())
    {
        return true;
    }
    let dpi = ctx.pixels_per_point();
    let tw = (rect.width() * dpi).ceil() as u32;
    let th = (rect.height() * dpi).ceil() as u32;
    let (texture, prepared) = cache.get_or_load_image(ctx, im, tw, th);
    if let Some(tex) = texture {
        let tint = Color32::from_rgba_unmultiplied(
            255,
            255,
            255,
            (im.opacity.clamp(0.0, 1.0) * 255.0).round() as u8,
        );
        let [width, height] = tex.size();
        let fitted = recto_layout::calculate_image_fitting(
            [im.x, im.y, im.width, im.height],
            [
                im.original_width.unwrap_or(width as f64),
                im.original_height.unwrap_or(height as f64),
            ],
            &im.fit_mode,
            im.focal_point.as_ref(),
        );
        let bounds = Rect::from_min_max(
            mm_to_pos(fitted.draw_x, fitted.draw_y),
            mm_to_pos(fitted.draw_x + fitted.draw_w, fitted.draw_y + fitted.draw_h),
        );
        painter
            .with_clip_rect(rect.intersect(painter.clip_rect()))
            .image(
                tex.id(),
                bounds,
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                tint,
            );
    } else {
        painter.rect_filled(rect, CornerRadius::ZERO, Color32::from_rgb(226, 232, 240));
        let xs = Stroke::new(1.0, Color32::from_rgb(148, 163, 184));
        painter.line_segment([rect.left_top(), rect.right_bottom()], xs);
        painter.line_segment([rect.right_top(), rect.left_bottom()], xs);
    }

    if im.border_width_mm > 0.0 {
        if let Some(bc) = parse_color32(&im.border_color, im.opacity) {
            painter.rect_stroke(
                rect,
                CornerRadius::ZERO,
                Stroke::new(stroke_width, bc),
                StrokeKind::Middle,
            );
        }
    }
    prepared
}

fn paint_table(
    painter: &Painter,
    tbl: &TableElement,
    mm_to_pos: &dyn Fn(f64, f64) -> Pos2,
    px_per_mm: f32,
    session: &StudioSession,
) {
    let rows = tbl.rows.max(1) as usize;
    let cols = tbl.cols.max(1) as usize;
    let row_h = tbl.height.max(4.0) / rows as f64;
    let col_w = tbl.width.max(4.0) / cols as f64;
    let border = parse_color32(&tbl.border_color, tbl.opacity)
        .unwrap_or_else(|| Color32::from_rgb(148, 163, 184));
    let bstroke = Stroke::new(
        (tbl.border_width_mm.max(0.25) as f32 * px_per_mm).max(0.5),
        border,
    );
    let font_px = (tbl.font_size_pt as f32 * PT_TO_MM as f32 * px_per_mm).max(4.0);
    let pad = (tbl.cell_padding_mm as f32 * px_per_mm).max(2.0);

    let bounds = Rect::from_min_max(
        mm_to_pos(tbl.x, tbl.y),
        mm_to_pos(tbl.x + tbl.width.max(4.0), tbl.y + tbl.height.max(4.0)),
    );
    if !bounds
        .expand(bstroke.width * 0.5)
        .intersects(painter.clip_rect())
    {
        return;
    }
    let visible = painter.clip_rect().expand(bstroke.width * 0.5);
    let row_px = row_h as f32 * px_per_mm;
    let col_px = col_w as f32 * px_per_mm;
    let first_row = ((visible.top() - bounds.top()) / row_px).floor() as usize;
    let last_row = ((visible.bottom() - bounds.top()) / row_px).ceil() as usize;
    let first_col = ((visible.left() - bounds.left()) / col_px).floor() as usize;
    let last_col = ((visible.right() - bounds.left()) / col_px).ceil() as usize;

    let header_fill = parse_color32(&tbl.header_fill_color, tbl.opacity);
    let header_text = parse_color32(&tbl.header_text_color, tbl.opacity).unwrap_or(Color32::WHITE);
    let fonts = [false, true].map(|header| {
        egui_font_id_for_style(&tbl.font_family, header, false, font_px, &session.font_defs)
    });
    let mut geometry = Vec::new();
    for r in first_row..last_row.min(rows) {
        let is_hdr = r < tbl.header_row_count as usize;
        for c in first_col..last_col.min(cols) {
            let x0 = tbl.x + c as f64 * col_w;
            let y0 = tbl.y + r as f64 * row_h;
            let cell_rect =
                Rect::from_min_max(mm_to_pos(x0, y0), mm_to_pos(x0 + col_w, y0 + row_h));
            let cell = tbl.cells.get(r).and_then(|row| row.get(c));
            let fill = match cell.and_then(|cl| cl.fill_color.as_deref()) {
                Some(hex) => parse_color32(hex, tbl.opacity),
                None if is_hdr => header_fill,
                None => None,
            };
            if let Some(color) = fill {
                geometry.push(egui::Shape::rect_filled(
                    cell_rect,
                    CornerRadius::ZERO,
                    color,
                ));
            }
            geometry.push(egui::Shape::rect_stroke(
                cell_rect,
                CornerRadius::ZERO,
                bstroke,
                StrokeKind::Middle,
            ));

            if let Some(cl) = cell {
                if cell_rect.width() > pad
                    && cell_rect.intersects(painter.clip_rect())
                    && !cl.text.trim().is_empty()
                {
                    let fg = if is_hdr {
                        header_text
                    } else {
                        Color32::from_rgb(24, 24, 27)
                    };
                    // Preserve the original cell paint order while batching
                    // borders and fills for cells without visible text.
                    painter.extend(geometry.drain(..));
                    let clipped = painter.with_clip_rect(cell_rect);
                    clipped.text(
                        Pos2::new(cell_rect.min.x + pad, cell_rect.center().y),
                        Align2::LEFT_CENTER,
                        &cl.text,
                        fonts[usize::from(is_hdr)].clone(),
                        fg,
                    );
                }
            }
        }
    }
    painter.extend(geometry);
}

fn paint_text(
    painter: &Painter,
    t: &TextElement,
    mm_to_pos: &dyn Fn(f64, f64) -> Pos2,
    px_per_mm: f32,
    session: &StudioSession,
    cache: &mut GpuRenderCache,
) -> bool {
    let bounds = text_frame_rect(t, mm_to_pos);
    if !bounds.expand(1.0).intersects(painter.clip_rect()) {
        return true;
    }
    paint_text_frame(painter, t, bounds, px_per_mm);
    paint_text_content(painter, t, bounds, px_per_mm, session, cache, false)
}

fn text_frame_rect(t: &TextElement, mm_to_pos: &dyn Fn(f64, f64) -> Pos2) -> Rect {
    Rect::from_min_max(
        mm_to_pos(t.x, t.y),
        mm_to_pos(t.x + t.width.max(4.0), t.y + t.height.max(4.0)),
    )
}

fn paint_text_frame(painter: &Painter, t: &TextElement, frame_rect: Rect, px_per_mm: f32) {
    if let Some(bg) = parse_color32(&t.background_color, t.opacity) {
        painter.rect_filled(frame_rect, CornerRadius::ZERO, bg);
    }
    if t.border_width_mm > 0.0 {
        if let Some(color) = parse_color32(&t.border_color, t.opacity) {
            painter.rect_stroke(
                frame_rect,
                0,
                Stroke::new(t.border_width_mm as f32 * px_per_mm, color),
                StrokeKind::Inside,
            );
        }
    }
    if let Some(rules) = recto_layout::story_layout::column_rules(t) {
        if let Some(color) = parse_color32(rules.color, t.opacity) {
            let painter = painter.with_clip_rect(frame_rect.intersect(painter.clip_rect()));
            let width = (rules.width_pt * 25.4 / 72.0) as f32 * px_per_mm;
            let top = frame_rect.top() + rules.top as f32 * px_per_mm;
            let bottom = frame_rect.top() + rules.bottom as f32 * px_per_mm;
            for position in rules.positions() {
                let x = frame_rect.left() + position as f32 * px_per_mm;
                painter.line_segment(
                    [Pos2::new(x, top), Pos2::new(x, bottom)],
                    Stroke::new(width, color),
                );
            }
        }
    }
}

fn skip_glyphs(segment: &recto_layout::story_layout::StorySegment) -> bool {
    segment.text.trim().is_empty() && !segment.style.underline
}

#[allow(clippy::too_many_arguments)]
fn prepare_line_glyphs(
    painter: &Painter,
    session: &StudioSession,
    shared_glyphs: &mut SharedGlyphs,
    prepared: &mut PreparedLine,
    line: &StoryLine,
    baseline: f32,
    px_per_mm: f32,
    deadline: Option<std::time::Instant>,
    zoom_active: bool,
) {
    // Newly exposed lines still need glyphs. Spend the budget on those
    // before sharpening lines that are already readable during a gesture.
    if zoom_active
        && (prepared.previous.is_some()
            || (prepared.scale != px_per_mm
                && prepared.next_segment == line.segments.len()
                && prepared.scale > 0.))
    {
        return;
    }
    prepared.start_scale(px_per_mm);
    if prepared.next_segment < line.segments.len()
        && deadline.is_none_or(|deadline| std::time::Instant::now() < deadline)
    {
        // Keep the atlas locked for a line instead of acquiring it for each word.
        painter.fonts_mut(|fonts| {
            let mut last_style = None;
            while let Some(segment) = line.segments.get(prepared.next_segment) {
                if deadline.is_some_and(|deadline| std::time::Instant::now() >= deadline) {
                    break;
                }
                prepared.next_segment += 1;
                if skip_glyphs(segment) {
                    continue;
                }
                let style = &segment.style;
                let key = (
                    style.font_family.as_str(),
                    style.font_size_pt.to_bits(),
                    style.bold,
                    style.italic,
                    style.color.as_str(),
                );
                if last_style
                    .as_ref()
                    .is_none_or(|(previous, _, _)| *previous != key)
                {
                    let font_px =
                        (style.font_size_pt as f32 * PT_TO_MM as f32 * px_per_mm).max(2.5);
                    let font = egui_font_id_for_style(
                        &style.font_family,
                        style.bold,
                        style.italic,
                        font_px,
                        &session.font_defs,
                    );
                    let color = parse_color32(&style.color, 1.0)
                        .unwrap_or_else(|| Color32::from_rgb(24, 24, 27));
                    last_style = Some((key, font, color));
                }
                let (_, font, color) = last_style.as_ref().expect("resolved segment style");
                let font_px = font.size;
                let baseline = baseline + segment.baseline_offset_mm as f32 * px_per_mm;
                let galley = shared_glyphs.layout(fonts, &segment.text, font);
                let underline = segment.style.underline.then(|| {
                    (
                        baseline + font_px * 0.12,
                        (segment.width as f32 * px_per_mm).max(2.0),
                        (font_px * 0.06).max(0.8),
                    )
                });
                prepared.segments.push(PreparedText {
                    pos: Vec2::new(segment.x as f32 * px_per_mm, baseline - font_px * 0.88),
                    galley,
                    color: *color,
                    underline,
                });
            }
        });
    }
    if prepared.next_segment == line.segments.len() {
        prepared.previous = None;
    }
}

fn paint_text_content(
    painter: &Painter,
    t: &TextElement,
    frame_rect: Rect,
    px_per_mm: f32,
    session: &StudioSession,
    cache: &mut GpuRenderCache,
    use_previous_layout: bool,
) -> bool {
    let tl = frame_rect.min;
    let visible = frame_rect.intersect(painter.clip_rect());
    if !visible.is_positive() {
        return true;
    }
    let deadline = if cache.story_worker.is_some() && cache.stories.contains_key(&t.id) {
        let budget = if cache.idle_text_prep {
            IDLE_GLYPH_BUDGET_MS
        } else {
            INTERACTIVE_GLYPH_BUDGET_MS
        };
        Some(*cache.text_prep_deadline.get_or_insert_with(|| {
            std::time::Instant::now() + std::time::Duration::from_millis(budget)
        }))
    } else {
        None
    };
    // Keep the last composition clipped to the live bounds until the size settles.
    // Pointer samples can arrive faster than a paragraph can be recomposed.
    if !use_previous_layout {
        cache.get_or_layout_story(t, &session.state, &session.fonts);
    }
    let Some(story) = cache.stories.get_mut(&t.id) else {
        return false;
    };
    let shared_glyphs = &mut cache.shared_glyphs;
    let pixels_per_point = painter.ctx().pixels_per_point();
    if story.pixels_per_point != Some(pixels_per_point) {
        story.text.clear();
        story.pixels_per_point = Some(pixels_per_point);
    }
    let clipped = painter.with_clip_rect(visible);
    let opacity = t.opacity.clamp(0.0, 1.0) as f32;
    let spot_preview = t
        .spot_color
        .as_deref()
        .and_then(recto_layout::color::get_freetone_color)
        .and_then(|ink| parse_color32(ink.hex, 1.0));
    let overset = !use_previous_layout && story.comp.overset && story.size == frame_size(t);
    if opacity == 0.0 && !overset {
        return true;
    }
    let mut shapes = Vec::new();
    if opacity > 0.0 && !story.notes.is_empty() {
        let mut columns = std::collections::HashSet::new();
        let color = parse_color32(&t.color, t.opacity).unwrap_or(Color32::BLACK);
        for line in &story.notes {
            if !columns.insert(line.column) {
                continue;
            }
            let start = line.segments[0].x;
            if let Some((end, y, stroke)) = recto_layout::story_layout::footnote_rule(
                session.state.settings.footnote_settings.as_ref(),
                t,
                start,
                line.y,
            ) {
                shapes.push(egui::Shape::line_segment(
                    [
                        tl + Vec2::new(start as f32, y as f32) * px_per_mm,
                        tl + Vec2::new(end as f32, y as f32) * px_per_mm,
                    ],
                    Stroke::new((stroke * PT_TO_MM) as f32 * px_per_mm, color),
                ));
            }
        }
    }
    let mut pending = false;
    let mut refining = false;
    let mut scaled_ranges = Vec::new();
    let max_padding = text_line_padding(story.max_line_font_size, px_per_mm);
    let visible_indices = story
        .line_runs
        .iter()
        .flat_map(|run| {
            let lines = &story.comp.lines[run.clone()];
            let above = lines.partition_point(|line| {
                tl.y + line_baseline(line) as f32 * px_per_mm + max_padding < visible.top()
            });
            let through = lines.partition_point(|line| {
                tl.y + line_baseline(line) as f32 * px_per_mm - max_padding <= visible.bottom()
            });
            run.start + above..run.start + through
        })
        .chain(story.comp.lines.len()..story.comp.lines.len() + story.notes.len());
    let line_info = |index: usize| {
        let (line, size) = if index < story.comp.lines.len() {
            (&story.comp.lines[index], story.line_font_sizes[index])
        } else {
            let note = &story.notes[index - story.comp.lines.len()];
            (note, note.segments[0].style.font_size_pt)
        };
        let baseline = line_baseline(line) as f32 * px_per_mm;
        let padding = text_line_padding(size, px_per_mm);
        (line, baseline, padding)
    };
    let intersects = |clip: Rect, baseline: f32, padding: f32| {
        tl.y + baseline + padding >= clip.top() && tl.y + baseline - padding <= clip.bottom()
    };

    // Composed lines outside the viewport are kept for nearby panning. Give
    // the actual viewport the first share of the glyph budget.
    if let Some(viewport) = cache
        .text_viewport
        .filter(|viewport| deadline.is_some() && opacity > 0.0 && !viewport.contains_rect(visible))
    {
        let viewport = viewport.intersect(visible);
        if viewport.is_positive() {
            for index in visible_indices.clone() {
                if deadline.is_some_and(|deadline| std::time::Instant::now() >= deadline) {
                    break;
                }
                let (line, baseline, padding) = line_info(index);
                if intersects(viewport, baseline, padding) {
                    prepare_line_glyphs(
                        painter,
                        session,
                        shared_glyphs,
                        story.text.entry(index).or_default(),
                        line,
                        baseline,
                        px_per_mm,
                        deadline,
                        cache.zoom_active,
                    );
                }
            }
        }
    }
    for index in visible_indices.filter(|_| opacity > 0.0) {
        let (line, baseline, padding) = line_info(index);
        if !intersects(visible, baseline, padding) {
            continue;
        }
        let prepared = story.text.entry(index).or_default();
        prepare_line_glyphs(
            painter,
            session,
            shared_glyphs,
            prepared,
            line,
            baseline,
            px_per_mm,
            deadline,
            cache.zoom_active,
        );
        let (source_scale, segments) = prepared.visible();
        let ratio = px_per_mm / source_scale;
        let start = shapes.len();
        let transform = egui::emath::TSTransform::new(tl.to_vec2() * (1. - ratio), ratio);
        let source_clip = transform.inverse() * visible;
        if ratio != 1. || prepared.previous.is_some() {
            refining = true;
        }
        pending |= prepared.previous.is_none() && prepared.next_segment != line.segments.len();
        for segment in segments {
            let pos = tl + segment.pos;
            if !Rect::from_min_size(pos, segment.galley.size())
                .expand(2.0)
                .intersects(source_clip)
            {
                continue;
            }
            let color = if index < story.comp.lines.len() {
                spot_preview.unwrap_or(segment.color)
            } else {
                segment.color
            }
            .gamma_multiply(opacity);
            if !segment.galley.is_empty() {
                shapes.push(egui::Shape::galley(pos, Arc::clone(&segment.galley), color));
            }
            if let Some((y, width, stroke)) = segment.underline {
                shapes.push(egui::Shape::line_segment(
                    [
                        Pos2::new(pos.x, tl.y + y),
                        Pos2::new(pos.x + width, tl.y + y),
                    ],
                    Stroke::new(stroke, color),
                ));
            }
        }
        if ratio != 1. && start != shapes.len() {
            scaled_ranges.push((start..shapes.len(), transform));
        }
    }
    if scaled_ranges.is_empty() {
        clipped.extend(shapes);
    } else {
        // Scale only the older lines, including their underlines, about
        // the frame origin. Transform after tessellation to reuse glyphs
        // without copying galleys. Preserve z-order and the frame clip.
        painter.ctx().graphics_mut(|layers| {
            let list = layers.entry(painter.layer_id());
            let mut shapes = shapes.into_iter();
            let mut cursor = 0;
            for (range, transform) in scaled_ranges {
                list.extend(visible, shapes.by_ref().take(range.start - cursor));
                let start = list.next_idx();
                list.extend(
                    transform.inverse() * visible,
                    shapes.by_ref().take(range.len()),
                );
                list.transform_after_rounding_range(start, list.next_idx(), transform);
                cursor = range.end;
            }
            list.extend(visible, shapes);
        });
    }

    if overset {
        let sz = (3.8 * px_per_mm).clamp(8.0, 14.0);
        let badge = Rect::from_min_size(
            Pos2::new(frame_rect.max.x - sz - 2.0, frame_rect.max.y - sz - 2.0),
            Vec2::splat(sz),
        );
        painter.rect_filled(badge, CornerRadius::same(2), ACCENT_BLEED);
        painter.text(
            badge.center(),
            Align2::CENTER_CENTER,
            "+",
            FontId::proportional((sz * 0.85).max(8.0)),
            Color32::WHITE,
        );
    }
    cache.text_prep_pending |= pending;
    cache.refining_text |= refining;
    !pending && !refining
}

fn paint_selection_and_guides(
    painter: &Painter,
    spread: &Spread,
    session: &StudioSession,
    mm_to_pos: &dyn Fn(f64, f64) -> Pos2,
    geom: &SpreadGeometry,
    accent: Color32,
    translation: Option<(f64, f64)>,
) -> Option<Rect> {
    let clip = painter.clip_rect();
    if !clip.is_positive() {
        return None;
    }
    let mut selection_bounds: Option<Rect> = None;
    let mut marks = Vec::new();
    let mut paint_selected = |el: &CanvasElement| {
        if element_is_selectable(el, &session.state.layers) {
            let (dx, dy) = translation
                .filter(|_| session.first_selected_id() == Some(el.id()))
                .unwrap_or_default();
            let x =
                el.x() + page_offset_mm(spread, session.state.settings.width_mm, el.page_id()) + dx;
            let y = el.y() + dy;
            let srect =
                Rect::from_min_max(mm_to_pos(x, y), mm_to_pos(x + el.width(), y + el.height()));
            if !clip.intersects(srect.expand(5.0)) {
                return;
            }
            selection_bounds = Some(selection_bounds.map_or(srect, |bounds| bounds.union(srect)));
            marks.push(egui::Shape::rect_stroke(
                srect,
                CornerRadius::ZERO,
                Stroke::new(1.5, accent),
                StrokeKind::Outside,
            ));
            if !element_layout_editable(el, &session.state.layers) {
                return;
            }
            for handle in ResizeHandle::ALL {
                let hrect = Rect::from_center_size(handle.pos(srect), Vec2::splat(6.5));
                if !clip.intersects(hrect.expand(1.2)) {
                    continue;
                }
                marks.push(egui::Shape::rect_filled(
                    hrect,
                    CornerRadius::same(1),
                    Color32::WHITE,
                ));
                marks.push(egui::Shape::rect_stroke(
                    hrect,
                    CornerRadius::same(1),
                    Stroke::new(1.2, accent),
                    StrokeKind::Outside,
                ));
            }
        }
    };
    if let [id] = session.selected_ids.as_slice() {
        if let Some(element) = session.frame_in(spread, id) {
            paint_selected(element);
        }
    } else if !session.selected_ids.is_empty() {
        for &(index, _) in session.selected_frame_indices(spread).iter() {
            paint_selected(&spread.elements[index]);
        }
    }

    if !marks.is_empty() {
        painter.extend(marks);
    }
    paint_snap_guides(painter, &session.active_guides, mm_to_pos, geom);
    selection_bounds
}

fn paint_snap_guides(
    painter: &Painter,
    guides: &[SnapGuide],
    mm_to_pos: &dyn Fn(f64, f64) -> Pos2,
    geom: &SpreadGeometry,
) {
    for g in guides {
        if g.vertical {
            let p0 = mm_to_pos(g.coord_mm, -8.0);
            let p1 = mm_to_pos(g.coord_mm, geom.spread_height_mm + 8.0);
            painter.line_segment([p0, p1], Stroke::new(1.0, ACCENT_MAGENTA));
        } else {
            let p0 = mm_to_pos(-8.0, g.coord_mm);
            let p1 = mm_to_pos(geom.spread_width_mm + 8.0, g.coord_mm);
            painter.line_segment([p0, p1], Stroke::new(1.0, ACCENT_MAGENTA));
        }
    }
}

const RULER_WIDTH: f32 = 24.0;
const RULER_HEIGHT: f32 = 24.0;
const RULER_OVERSCAN: f32 = 128.0;
const RULER_LABEL_SIZE: f32 = 11.0;

pub(crate) fn canvas_content_rect(canvas: Rect) -> Rect {
    Rect::from_min_max(
        canvas.min + Vec2::new(RULER_WIDTH, RULER_HEIGHT),
        canvas.max,
    )
}

fn ruler_spacing(scale: f32) -> f64 {
    let minimum = f64::from(52.0 / scale.max(0.01));
    let power = 10.0_f64.powf(minimum.log10().floor());
    [power, 2.0 * power, 5.0 * power, 10.0 * power]
        .into_iter()
        .find(|step| *step >= minimum)
        .unwrap_or(10.0 * power)
}

fn ruler_divisions(major: f64, scale: f64) -> i64 {
    let magnitude = 10.0_f64.powf(major.log10().floor());
    let candidates = if (1.5..2.5).contains(&(major / magnitude)) {
        [10, 4, 2]
    } else {
        [10, 5, 2]
    };
    candidates
        .into_iter()
        .find(|&count| major * scale / count as f64 >= 7.0)
        .unwrap_or(1)
}

fn paint_cached_rulers(
    painter: &Painter,
    cache: &mut GpuRenderCache,
    canvas: Rect,
    origin: Pos2,
    scale: f32,
    font_generation: u64,
    selection_bounds: Option<Rect>,
) {
    let theme = painter.ctx().global_style();
    let colors = &theme.visuals;
    let ctx = painter.ctx();
    let view = RulerView {
        canvas,
        scale,
        font_generation,
        pixels_per_point: ctx.pixels_per_point(),
        colors: [
            colors.panel_fill,
            colors.faint_bg_color,
            colors.text_color(),
            colors.weak_text_color(),
            colors.selection.stroke.color,
        ],
        border: colors.widgets.noninteractive.bg_stroke,
    };
    let atlas_size = ctx.fonts(|fonts| fonts.font_image_size());
    if cache
        .ruler_meshes
        .as_ref()
        .is_none_or(|cached| cached.view != view || cached.atlas_size != atlas_size)
    {
        cache.ruler_meshes = Some(RulerMeshes {
            view,
            atlas_size,
            strips: [None, None],
        });
    }
    let cached = cache
        .ruler_meshes
        .as_mut()
        .expect("ruler cache initialized");
    let [panel, badge_fill, _, faint, accent] = cached.view.colors;
    let corner = canvas_content_rect(canvas).min;
    let horizontal = Rect::from_min_max(
        Pos2::new(corner.x, canvas.top()),
        Pos2::new(canvas.right(), corner.y),
    );
    let vertical = Rect::from_min_max(
        Pos2::new(canvas.left(), corner.y),
        Pos2::new(corner.x, canvas.bottom()),
    );
    for (axis, bounds) in [(0, horizontal), (1, vertical)] {
        painter.rect_filled(bounds, 0, panel);
        if let Some(selection) = selection_bounds {
            let mut band = bounds;
            band.min[axis] = bounds.min[axis].max(selection.min[axis]);
            band.max[axis] = bounds.max[axis].min(selection.max[axis]);
            band.min[1 - axis] = (bounds.max[1 - axis] - 3.0).max(bounds.min[1 - axis]);
            if band.is_positive() {
                painter.rect_filled(band, 0, accent.gamma_multiply(0.7));
            }
        }
        if bounds.is_positive() && scale.is_finite() && scale > 0.0 && origin[axis].is_finite() {
            let along = if axis == 0 { Vec2::X } else { Vec2::Y };
            if cached.strips[axis]
                .as_ref()
                .is_none_or(|strip| (origin[axis] - strip.origin).abs() > RULER_OVERSCAN)
            {
                let layer = egui::LayerId::new(
                    egui::Order::Background,
                    egui::Id::unique(("recto_ruler_strip", axis)),
                );
                let label_layer = egui::LayerId::new(
                    egui::Order::Background,
                    egui::Id::unique(("recto_ruler_labels", axis)),
                );
                let margin = along * RULER_OVERSCAN;
                let coverage = Rect::from_min_max(bounds.min - margin, bounds.max + margin);
                let recorder = Painter::new(ctx.clone(), layer, coverage);
                let labels = Painter::new(ctx.clone(), label_layer, coverage);
                paint_ruler_ticks(&recorder, &labels, &cached.view, axis, origin[axis]);
                cached.strips[axis] = Some(RulerStrip {
                    origin: origin[axis],
                    meshes: record_canvas_meshes(ctx, layer, cached.view.pixels_per_point),
                    labels: record_canvas_meshes(ctx, label_layer, cached.view.pixels_per_point),
                });
            }
            let strip = cached.strips[axis]
                .as_ref()
                .expect("ruler strip initialized");
            let delta = along * (origin[axis] - strip.origin);
            paint_cached_meshes(painter, bounds, &strip.meshes, delta);
            let source_bounds = bounds.intersect(painter.clip_rect()).translate(-delta);
            let visible_labels = strip
                .labels
                .iter()
                .filter(|label| source_bounds.contains_rect(label.clip_rect));
            paint_cached_meshes(painter, bounds, visible_labels, delta);
        }
        if axis == 0 {
            painter.hline(bounds.x_range(), bounds.bottom(), cached.view.border);
        } else {
            painter.vline(bounds.right(), bounds.y_range(), cached.view.border);
        }
    }
    let badge = Rect::from_min_max(canvas.min, corner);
    let badge_painter = painter.with_clip_rect(badge.intersect(painter.clip_rect()));
    badge_painter.rect_filled(badge, 0, badge_fill);
    badge_painter.line_segment(
        [badge.left_bottom(), badge.right_bottom()],
        cached.view.border,
    );
    badge_painter.line_segment(
        [badge.right_top(), badge.right_bottom()],
        cached.view.border,
    );
    let unit = cache.ruler_unit_galley.clone().unwrap_or_else(|| {
        painter.layout_no_wrap(
            "mm".into(),
            FontId::proportional(RULER_LABEL_SIZE),
            Color32::PLACEHOLDER,
        )
    });
    badge_painter.galley(
        Align2::CENTER_CENTER
            .anchor_size(badge.center(), unit.size())
            .min,
        unit,
        faint,
    );
    if cached.atlas_size != ctx.fonts(|fonts| fonts.font_image_size()) {
        ctx.request_repaint();
    }
}

fn paint_ruler_ticks(
    ruler: &Painter,
    labels: &Painter,
    view: &RulerView,
    axis: usize,
    origin: f32,
) {
    let bounds = ruler.clip_rect();
    let [_, _, label_color, faint, accent] = view.colors;
    let scale = f64::from(view.scale);
    let origin = f64::from(origin);
    let major = ruler_spacing(view.scale);
    let decimals = (-major.log10().floor()).clamp(0.0, 6.0) as usize;
    // Use more detail when it fits without crowding adjacent ticks.
    let divisions = ruler_divisions(major, scale);
    let step = major / divisions as f64;
    let start = (f64::from(bounds.min[axis]) - origin) / scale;
    let end = (f64::from(bounds.max[axis]) - origin) / scale;
    let tick_width = view.pixels_per_point.recip();
    let mut ticks = egui::Mesh::default();
    for index in (start / step).ceil() as i64..=(end / step).floor() as i64 {
        let mm = index as f64 * step;
        let position = mm.mul_add(scale, origin) as f32;
        let phase = index.rem_euclid(divisions);
        let labeled = phase == 0;
        let tick = if index == 0 {
            10.0
        } else if labeled {
            7.0
        } else if divisions % 2 == 0 && phase == divisions / 2 {
            5.5
        } else {
            4.0
        };
        let edge = (position * view.pixels_per_point).round() * tick_width;
        let (tick_rect, label_pos, align) = if axis == 0 {
            (
                Rect::from_min_size(
                    Pos2::new(edge, bounds.bottom() - tick),
                    Vec2::new(tick_width, tick),
                ),
                Pos2::new(position, bounds.top() + 3.0),
                Align2::CENTER_TOP,
            )
        } else {
            (
                Rect::from_min_size(
                    Pos2::new(bounds.right() - tick, edge),
                    Vec2::new(tick, tick_width),
                ),
                Pos2::new(bounds.right() - 9.0, position),
                Align2::RIGHT_CENTER,
            )
        };
        let color = if index == 0 {
            accent
        } else if labeled {
            label_color
        } else {
            faint
        };
        ticks.add_colored_rect(tick_rect, color);
        if labeled {
            let value = if mm == 0.0 { 0.0 } else { mm };
            let caption = if value < 0.0 {
                format!("−{:.decimals$}", value.abs())
            } else {
                format!("{value:.decimals$}")
            };
            // Share the chrome's small font and its warmed digits on first paint.
            let mut label = labels.layout_no_wrap(
                caption.clone(),
                FontId::proportional(RULER_LABEL_SIZE),
                color,
            );
            let available = if axis == 0 {
                (major * scale) as f32 - 6.0
            } else {
                label_pos.x - bounds.left() - 2.0
            };
            if label.size().x > available {
                let size = (RULER_LABEL_SIZE * available / label.size().x)
                    .floor()
                    .max(8.0);
                label = labels.layout_no_wrap(caption, FontId::proportional(size), color);
            }
            let label_rect = align.anchor_size(label_pos, label.size());
            if label.size().x <= available && bounds.contains_rect(label_rect) {
                // A separate clip keeps each label in its own mesh, so a
                // translated strip can omit edge labels without remeshing.
                labels
                    .with_clip_rect(label_rect.expand(0.75))
                    .galley(label_rect.min, label, color);
            }
        }
    }
    if !ticks.is_empty() {
        ruler.add(egui::Shape::mesh(ticks));
    }
}

fn paint_ruler_cursor(
    painter: &Painter,
    canvas_rect: Rect,
    mouse_pos: Option<Pos2>,
    accent: Color32,
) {
    if let Some(mp) = mouse_pos {
        let content = canvas_content_rect(canvas_rect);
        if content.contains(mp) {
            for (tip, inward, along) in [
                (Pos2::new(mp.x, content.top()), -Vec2::Y, Vec2::X),
                (Pos2::new(content.left(), mp.y), -Vec2::X, Vec2::Y),
            ] {
                let base = tip + inward * 6.0;
                painter.add(egui::Shape::convex_polygon(
                    vec![tip, base + along * 3.0, base - along * 3.0],
                    accent,
                    Stroke::NONE,
                ));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn overlapping_resize_handles_keep_selection_priority_and_skip_locked_frames() {
        let mut session = StudioSession::default();
        let a = session
            .add_text_frame(20.0, 30.0, 90.0, 45.0, "First")
            .unwrap();
        let b = session
            .add_text_frame(20.0, 30.0, 90.0, 45.0, "Second")
            .unwrap();
        let selection = [b.clone(), a.clone()];
        session.selected_ids = selection.to_vec();
        let hit = |session: &StudioSession| {
            hit_test_resize_handle(
                session.active_spread().unwrap(),
                &selection,
                &session.state.layers,
                session.state.settings.width_mm,
                Pos2::new(20.0, 30.0),
                &|x, y| Pos2::new(x as f32, y as f32),
            )
            .map(|(id, _)| id)
        };
        let active_hit = |session: &StudioSession, pointer| {
            hit_test_active_resize_handle(session, pointer, &|x, y| Pos2::new(x as f32, y as f32))
                .map(|(frame, _)| frame.id().to_owned())
        };
        assert_eq!(hit(&session), Some(b.clone()));
        assert_eq!(active_hit(&session, Pos2::new(20.0, 30.0)), Some(b.clone()));
        session.set_frame_lock(&b, crate::canvas::FrameLock::Editorial);
        assert_eq!(hit(&session), Some(a.clone()));
        assert_eq!(active_hit(&session, Pos2::new(20.0, 30.0)), Some(a.clone()));

        session.select_single(Some(&a));
        assert_eq!(active_hit(&session, Pos2::new(20.0, 30.0)), Some(a));
        assert_eq!(active_hit(&session, Pos2::new(30.0, 40.0)), None);
    }

    #[test]
    fn selection_marks_only_visible_selected_objects_and_clips_to_document_view() {
        let mut session = StudioSession::default();
        session.active_spread_mut().unwrap().elements.clear();
        let visible = session
            .add_text_frame(20.0, 30.0, 90.0, 45.0, "Visible")
            .unwrap();
        let offscreen = session
            .add_text_frame(600.0, 30.0, 90.0, 45.0, "Offscreen")
            .unwrap();
        session
            .add_text_frame(140.0, 30.0, 40.0, 40.0, "Unselected")
            .unwrap();
        session.selected_ids = vec![visible, offscreen];
        let ctx = egui::Context::default();
        let clip = Rect::from_min_max(Pos2::new(42.0, 24.0), Pos2::new(350.0, 250.0));
        let spread = session.active_spread().unwrap();
        let geom = SpreadGeometry::for_spread(&session.state, spread);
        let accent = Color32::from_rgb(36, 100, 230);
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            paint_selection_and_guides(
                &ui.painter_at(clip),
                spread,
                &session,
                &|x, y| Pos2::new(x as f32, y as f32),
                &geom,
                accent,
                None,
            );
        });
        output.textures_delta.clear();
        let marks: Vec<_> = output.shapes.iter().filter(|item| {
            matches!(&item.shape, egui::Shape::Rect(rect) if rect.stroke.color == accent)
        }).collect();
        assert_eq!(marks.len(), 6, "outline and five in-view handles");
        assert!(marks.iter().all(|item| clip.contains_rect(item.clip_rect)));
    }

    #[test]
    fn spot_ink_changes_reuse_galleys_and_restore_process_preview() {
        let mut session = StudioSession::default();
        let id = session
            .add_text_frame(20.0, 20.0, 80.0, 30.0, "Ink proof")
            .unwrap();
        let ctx = egui::Context::default();
        let mut cache = GpuRenderCache::default();
        let ink = recto_layout::color::get_freetone_color("185 C").unwrap();
        let spot = parse_color32(ink.hex, 1.0).unwrap();
        let paint = |session: &StudioSession, cache: &mut GpuRenderCache| {
            let element = session
                .active_spread()
                .unwrap()
                .elements
                .iter()
                .find(|element| element.id() == id)
                .unwrap();
            let CanvasElement::Text(frame) = element else {
                panic!("expected text")
            };
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                let bounds = Rect::from_min_size(Pos2::new(30.0, 30.0), Vec2::new(240.0, 90.0));
                assert!(paint_text_content(
                    &ui.painter_at(bounds),
                    frame,
                    bounds,
                    3.0,
                    session,
                    cache,
                    false
                ));
            });
            output.textures_delta.clear();
            let galley = Arc::clone(&cache.stories[&id].text[&0].segments[0].galley);
            let uses_spot = output.shapes.iter().any(|item| {
                matches!(&item.shape, egui::Shape::Text(text) if text.fallback_color == spot)
            });
            (galley, uses_spot)
        };
        let (original, uses_spot) = paint(&session, &mut cache);
        assert!(!uses_spot);
        let revision = session.layout_revision;
        for enabled in [true, false] {
            let CanvasElement::Text(frame) = session
                .active_spread_mut()
                .unwrap()
                .elements
                .iter_mut()
                .find(|element| element.id() == id)
                .unwrap()
            else {
                panic!("expected text")
            };
            frame.spot_color = enabled.then(|| ink.name.to_owned());
            session.commit_frame_appearance(&id, "Updated frame colors.");
            cache.finish_frame_geometry_edit(&session);
            let (galley, uses_spot) = paint(&session, &mut cache);
            assert!(Arc::ptr_eq(&original, &galley));
            assert_eq!(uses_spot, enabled);
            assert_eq!(session.layout_revision, revision);
        }
    }

    #[test]
    fn ruler_tick_density_tracks_zoom_without_crowding() {
        for scale in [0.1_f32, 0.5, 1.0, 4.0, 20.0, 200.0] {
            let major = ruler_spacing(scale);
            let divisions = ruler_divisions(major, f64::from(scale));
            assert!(major * f64::from(scale) / divisions as f64 >= 7.0);
        }
        assert!(ruler_divisions(20.0, 5.0) > ruler_divisions(20.0, 2.6));
    }

    #[test]
    fn newest_text_draft_replaces_older_jobs_even_when_background_queue_is_full() {
        let (tasks, jobs) = std::sync::mpsc::sync_channel(1);
        let (_, results) = std::sync::mpsc::sync_channel(1);
        let worker = StoryWorker {
            tasks,
            results,
            pending: Default::default(),
            ticket: Default::default(),
            latest_draft: Default::default(),
            draft_revision: Default::default(),
        };
        let job = |id: &str, draft_revision| StoryJob {
            epoch: (1, 1, 0),
            ticket: 0,
            frame: TextElement {
                id: id.into(),
                ..Default::default()
            },
            fonts: Arc::new(FontManager::new()),
            styles: Vec::new(),
            characters: Vec::new(),
            baseline: None,
            draft_revision,
            source_id: None,
            obstacles: Arc::default(),
            note_settings: None,
        };
        assert!(worker.submit(job("background", None)));
        assert!(worker.submit(job("obsolete draft", Some(0))));
        assert!(worker.submit(job("latest draft", Some(1))));
        assert_eq!(
            worker.latest_draft.lock().unwrap().take().unwrap().frame.id,
            "latest draft",
        );
        assert_eq!(jobs.try_recv().unwrap().unwrap().frame.id, "background");
    }

    #[test]
    fn page_marker_preview_uses_the_frame_page_without_editing_the_source() {
        let mut state = recto_core::model::defaults::initial_editorial_state();
        state.active_spread_index = 1;
        let page = &state.spreads[1].pages[1];
        let text = "Page {{page}}";
        let mut frame = TextElement {
            id: "number".into(),
            page_id: page.id.clone(),
            text: text.into(),
            ..Default::default()
        };
        assert_eq!(
            page_preview(&frame, &state).text,
            format!("Page {}", page.page_number)
        );
        frame.story_content = Some(recto_core::story::plain_story(text, None));
        let preview = page_preview(&frame, &state);
        assert_eq!(
            recto_core::story::story_text(preview_content(&preview).unwrap()),
            format!("Page {}", page.page_number)
        );
        assert_eq!(
            recto_core::story::story_text(preview_content(&frame).unwrap()),
            text
        );
    }

    #[test]
    fn queued_thread_head_preview_owns_only_its_visible_story_slice() {
        let frame = TextElement {
            id: "head".into(),
            text: "Visible text".into(),
            story_start: Some(0),
            story_content: Some(recto_core::story::plain_story(
                &"Full manuscript ".repeat(4096),
                None,
            )),
            raw_story_text: Some("Full manuscript ".repeat(4096)),
            text_content: Some(recto_core::story::plain_story("Visible text", None)),
            background_color: "#faead0".into(),
            border_width_mm: 0.5,
            ..Default::default()
        };
        let preview = preview_frame(&frame, &frame.id);
        assert_eq!(preview.id, frame.id);
        assert_eq!(preview.text_content, frame.text_content);
        assert!(preview.story_content.is_none());
        assert!(preview.raw_story_text.is_none());
        let fonts = FontManager::new();
        let compose =
            |frame: &TextElement| compose_frame(frame, &[], &[], &fonts, None, &[], None).0;
        assert_eq!(
            serde_json::to_value(compose(&frame)).unwrap(),
            serde_json::to_value(compose(&preview)).unwrap(),
        );
        let mut cache = GpuRenderCache::default();
        cache.set_text_draft(&frame, "Edited text");
        let (_, draft) = cache.text_draft.as_ref().unwrap();
        let CanvasElement::Text(draft) = draft.as_ref() else {
            panic!("Expected a text draft");
        };
        assert_eq!(draft.text, "Edited text");
        assert_eq!(draft.background_color, frame.background_color);
        assert_eq!(draft.border_width_mm, frame.border_width_mm);
        assert!(draft.story_content.is_none());
        assert!(draft.raw_story_text.is_none());
        assert_eq!(
            recto_core::story::story_text(draft.text_content.as_ref().unwrap()),
            "Edited text"
        );
    }

    #[test]
    fn canvas_composes_the_inserted_footnote_below_the_body() {
        let mut session = StudioSession::default();
        let id = session
            .add_text_frame(20.0, 20.0, 100.0, 80.0, "A source")
            .unwrap();
        session.append_footnote(&id, "The source details.").unwrap();
        let CanvasElement::Text(frame) = session
            .active_spread()
            .unwrap()
            .elements
            .iter()
            .find(|element| element.id() == id)
            .unwrap()
        else {
            panic!("expected text frame")
        };
        let preview_notes = PreviewNotes::from_document(&session.state.settings).unwrap();
        let (body, notes) = compose_frame(
            frame,
            &[],
            &[],
            &session.fonts,
            None,
            &[],
            Some(&preview_notes),
        );
        assert!(!body.overset);
        assert_eq!(notes[0].segments[0].text, "1. The source details.");
        assert!(notes[0].y > body.lines[0].y + body.lines[0].height);
        assert!(line_baseline(&notes[0]) < frame.height);
    }

    #[test]
    fn moving_a_wrap_obstacle_recomposes_another_frame_on_canvas() {
        use recto_core::model::types::TextWrapSettings;

        let mut session = StudioSession::default();
        session.active_spread_mut().unwrap().elements.clear();
        let text = session
            .add_text_frame(20.0, 20.0, 120.0, 80.0, &"Sample text ".repeat(12))
            .unwrap();
        let facing = session
            .add_text_frame(20.0, 20.0, 120.0, 80.0, "Facing page")
            .unwrap();
        let shape = session
            .add_shape_element("rectangle", 20.0, 20.0, 40.0, 35.0, "#aaaaaa")
            .unwrap();
        let spread = session.active_spread_mut().unwrap();
        let page_id = spread.pages[1].id.clone();
        let CanvasElement::Text(other) = spread
            .elements
            .iter_mut()
            .find(|element| element.id() == facing)
            .unwrap()
        else {
            panic!("expected text frame")
        };
        other.page_id = page_id;
        let item = spread
            .elements
            .iter_mut()
            .find(|element| element.id() == shape)
            .unwrap();
        let CanvasElement::Shape(item) = item else {
            panic!("expected shape")
        };
        item.text_wrap = Some(TextWrapSettings {
            mode: "boundingBox".into(),
            standoff_mm: 3.0,
        });
        session.commit_active_spread("Set text wrap.");
        let ctx = egui::Context::default();
        let mut cache = GpuRenderCache::default();
        let paint = |session: &StudioSession, cache: &mut GpuRenderCache| {
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                let bounds = Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 800.0));
                paint_spread_gpu(
                    &ui.painter_at(bounds),
                    bounds,
                    session,
                    cache,
                    session.active_spread().unwrap(),
                    None,
                    CanvasMotion::Idle,
                );
            });
            output.textures_delta.clear();
            cache.stories[&text].comp.lines[0].segments[0].x
        };
        let wrapped_x = paint(&session, &mut cache);
        assert!(cache.stories.contains_key(&facing));
        session.select_single(Some(&shape));
        let layout_revision = session.layout_revision;
        let CanvasElement::Shape(obstacle) = session
            .active_spread_mut()
            .unwrap()
            .elements
            .iter_mut()
            .find(|element| element.id() == shape)
            .unwrap()
        else {
            panic!("expected wrap obstacle");
        };
        obstacle.opacity = 0.5;
        session.commit_frame_opacity();
        cache.finish_frame_geometry_edit(&session);
        assert_eq!(session.layout_revision, layout_revision);
        assert_eq!(paint(&session, &mut cache), wrapped_x);
        assert!(session.move_selected_live_mm(20.0, 140.0, false));
        session.commit_frame_move("Moved wrap obstacle.");
        cache.finish_frame_geometry_edit(&session);
        assert!(!cache.stories.contains_key(&text));
        assert!(cache.stories.contains_key(&facing));
        let clear_x = paint(&session, &mut cache);
        assert!(wrapped_x > clear_x + 30.0, "{wrapped_x} vs {clear_x}");

        let spread = session.active_spread_mut().unwrap();
        spread.elements.retain(|element| element.id() != shape);
        spread.master_spread_id = None;
        session.state.settings.baseline_grid.enabled = true;
        session.state.settings.baseline_grid.increment_pt = 12.0;
        session.state.settings.baseline_grid.start_mm = 0.0;
        session.commit_active_spread("Enabled the baseline grid.");
        paint(&session, &mut cache);
        let local_y = cache.stories[&text].comp.lines[0].y;
        session.select_single(Some(&text));
        assert!(session.move_selected_live_mm(20.0, 21.25, false));
        session.commit_frame_move("Moved text on the grid.");
        cache.finish_frame_move(&session);
        assert!(!cache.stories.contains_key(&text));
        assert!(cache.stories.contains_key(&facing));
        paint(&session, &mut cache);
        let moved_y = cache.stories[&text].comp.lines[0].y;
        assert!((moved_y - local_y).abs() > 0.1);
    }

    use super::*;

    fn story_preview_priority_fixture(viewport: Rect, offscreen_count: usize) -> StudioSession {
        let mut session = StudioSession::default();
        let spread = session.active_spread().unwrap();
        let (geometry, scale, origin) = spread_transform(
            viewport,
            &session.state,
            spread,
            session.zoom,
            session.pan_px,
        );
        let first_page_x = origin.x + geometry.pasteboard_margin_mm as f32 * scale;
        let edge = f64::from((canvas_content_rect(viewport).left() - first_page_x) / scale);
        let spread = session.active_spread_mut().unwrap();
        spread.master_spread_id = None;
        spread.elements = (0..=offscreen_count)
            .map(|index| {
                CanvasElement::from(TextElement {
                    id: format!("priority-{index}"),
                    page_id: spread.pages[0].id.clone(),
                    x: if index == offscreen_count {
                        edge + 20.0
                    } else {
                        edge - 70.0
                    },
                    y: 90.0,
                    width: 35.0,
                    height: 25.0,
                    opacity: 1.0,
                    text: "Preview text from a dense editorial spread. ".repeat(24),
                    ..Default::default()
                })
            })
            .collect();
        session
    }

    #[test]
    fn visible_text_gets_the_first_story_preview_slot() {
        let viewport = Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 650.0));
        let session = story_preview_priority_fixture(viewport, 4);
        let mut cache = GpuRenderCache::default();
        let (tasks, jobs) = std::sync::mpsc::sync_channel(STORY_PREVIEW_QUEUE_LIMIT);
        let (_sender, results) = std::sync::mpsc::sync_channel(1);
        cache.story_worker = Some(StoryWorker {
            tasks,
            results,
            pending: Default::default(),
            ticket: Default::default(),
            latest_draft: Default::default(),
            draft_revision: Default::default(),
        });
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            paint_spread_gpu(
                &ui.painter_at(viewport),
                viewport,
                &session,
                &mut cache,
                session.active_spread().unwrap(),
                None,
                CanvasMotion::Idle,
            );
        });
        output.textures_delta.clear();
        assert_eq!(jobs.try_recv().unwrap().unwrap().frame.id, "priority-4");
        assert!(matches!(
            jobs.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Empty)
        ));
        let content = canvas_content_rect(viewport);
        let coverage = cache.canvas_meshes.as_ref().unwrap().coverage;
        assert!(coverage.contains_rect(content.translate(Vec2::new(-4.0, 0.0))));
        assert!(!coverage.contains_rect(content.translate(Vec2::new(-100.0, 0.0))));
    }

    #[test]
    #[ignore = "reports time to the first visible text preview"]
    fn report_cold_visible_text_times() {
        use std::time::{Duration, Instant};

        let viewport = Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 650.0));
        let mut session = story_preview_priority_fixture(viewport, 127);
        let spread = session.active_spread().unwrap().clone();
        session.state.spreads = vec![spread; 256];
        let mut cold_samples = Vec::new();
        let mut pan_samples = Vec::new();
        for _ in 0..12 {
            let ctx = egui::Context::default();
            let mut cache = GpuRenderCache::default();
            cache.start_story_worker(&ctx);
            session.pan_px = [0.0; 2];
            let mut wait_for_text = |session: &StudioSession, id| {
                let start = Instant::now();
                let mut slowest_frame = Duration::ZERO;
                loop {
                    let frame_start = Instant::now();
                    let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                        paint_spread_gpu(
                            &ui.painter_at(viewport),
                            viewport,
                            session,
                            &mut cache,
                            session.active_spread().unwrap(),
                            None,
                            CanvasMotion::Idle,
                        );
                    });
                    output.textures_delta.clear();
                    let _ = ctx.tessellate(output.shapes, output.pixels_per_point);
                    slowest_frame = slowest_frame.max(frame_start.elapsed());
                    if cache.has_prepared_frame_glyphs(id) {
                        return (start.elapsed(), slowest_frame);
                    }
                    assert!(
                        start.elapsed() < Duration::from_secs(5),
                        "visible text never prepared"
                    );
                    std::thread::sleep(Duration::from_millis(1));
                }
            };
            cold_samples.push(wait_for_text(&session, "priority-127"));
            session.pan_px[0] = 180.0;
            pan_samples.push(wait_for_text(&session, "priority-0"));
        }
        let ms = |duration: Duration| duration.as_secs_f64() * 1_000.0;
        for (label, mut samples) in [
            ("Cold spread", cold_samples),
            ("Pan to uncached text", pan_samples),
        ] {
            samples.sort_unstable();
            println!(
                "{label} (256 spreads, 128 active frames): first visible glyphs median {:.2} ms, max {:.2} ms; slowest CPU frame {:.2} ms",
                ms(samples[samples.len() / 2].0),
                ms(samples.last().unwrap().0),
                ms(samples.iter().map(|sample| sample.1).max().unwrap())
            );
        }
    }

    #[test]
    fn pdf_proof_harvests_the_current_spread_while_an_older_job_is_pending() {
        let session = StudioSession::default();
        let key = GpuRenderCache::proof_key(&session);
        let (_older, older_result) = std::sync::mpsc::sync_channel(1);
        let (current, current_result) = std::sync::mpsc::sync_channel(1);
        current
            .send(Ok(ColorImage::filled([2, 2], Color32::WHITE)))
            .unwrap();
        let mut cache = GpuRenderCache::default();
        cache.pending_proofs.extend([
            PendingProof {
                key: (key.0, key.1 + 1, key.2, key.3),
                result: older_result,
            },
            PendingProof {
                key,
                result: current_result,
            },
        ]);
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(egui::RawInput::default(), |_| {
            assert!(cache.prepare_proof(&ctx, &session).is_some());
        });
        output.textures_delta.clear();
        assert_eq!(cache.pending_proofs.len(), 1);
        assert_eq!(cache.proof_message(&session), None);
    }

    #[test]
    fn zoom_keeps_visible_text_even_when_no_glyph_budget_remains() {
        let ctx = egui::Context::default();
        let mut session = StudioSession::default();
        let id = session
            .add_text_frame(0., 0., 110., 60., "Keep this text on screen.")
            .unwrap();
        let Some(CanvasElement::Text(frame)) = session.active_frame(&id) else {
            panic!()
        };
        let mut cache = GpuRenderCache::default();
        let origin = Pos2::new(57., 43.);
        let paint = |cache: &mut GpuRenderCache, scale: f32, expired: bool| {
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                let bounds = Rect::from_min_size(origin, Vec2::new(110., 60.) * scale);
                // Model exhausted and available budgets deterministically.
                // A real interactive deadline can expire during test scheduling.
                let budget = if expired {
                    std::time::Duration::ZERO
                } else {
                    std::time::Duration::from_secs(5)
                };
                cache.text_prep_deadline = Some(std::time::Instant::now() + budget);
                paint_text_content(
                    &ui.painter_at(bounds),
                    frame,
                    bounds,
                    scale,
                    &session,
                    cache,
                    false,
                );
            });
            out.textures_delta.clear();
            let mut words = Vec::new();
            for shape in &out.shapes {
                if let egui::Shape::Text(t) = &shape.shape {
                    let pos = shape.transform_after_tessellation * t.pos;
                    words.push((t.galley.text().to_string(), (pos - origin) / scale));
                }
            }
            let meshes = ctx.tessellate(out.shapes, out.pixels_per_point);
            let vertices: usize = meshes
                .iter()
                .map(|m| match &m.primitive {
                    egui::epaint::Primitive::Mesh(m) => m.vertices.len(),
                    _ => 0,
                })
                .sum();
            (words, vertices)
        };
        let (original, vertices) = paint(&mut cache, 2., false);
        assert!(original.len() > 1 && vertices > 0);
        cache.start_story_worker(&ctx);
        for scale in [4.5, 1.25, 5., 2., 3.5] {
            let (words, count) = paint(&mut cache, scale, true);
            assert_eq!(words.len(), original.len(), "text disappeared at {scale}");
            assert_eq!(count, vertices);
            for ((word, pos), (expected, source)) in words.iter().zip(&original) {
                assert_eq!(word, expected);
                assert!((*pos - *source).length() < 0.001);
            }
        }
        assert!(cache.refining_text);
        assert!(!cache.preparing_text());
        cache.refining_text = false;
        let (sharp, _) = paint(&mut cache, 3.5, false);
        assert!(!cache.refining_text);
        assert!(cache.stories[&id]
            .text
            .values()
            .all(|line| line.previous.is_none() && line.scale == 3.5));
        assert_eq!(sharp.len(), original.len());
        assert!(cache.story_worker.as_ref().unwrap().pending.is_empty());
    }

    #[test]
    fn zoom_gesture_reuses_the_spread_then_sharpens_at_rest() {
        let mut session = StudioSession::default();
        session.new_publication("Zoom", recto_core::model::types::PagePreset::A4, false);
        let id = session
            .add_text_frame(60., 110., 90., 60., "One two three four five.")
            .unwrap();
        let ctx = egui::Context::default();
        let mut cache = GpuRenderCache::default();
        let canvas = Rect::from_min_size(Pos2::ZERO, Vec2::new(1050., 780.));
        let paint = |cache: &mut GpuRenderCache, session: &StudioSession, time, delta: f32| {
            let input = egui::RawInput {
                time: Some(time),
                screen_rect: Some(canvas),
                events: if delta == 1. {
                    vec![]
                } else {
                    vec![egui::Event::Zoom(delta)]
                },
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                paint_spread_gpu(
                    &ui.painter_at(canvas),
                    canvas,
                    session,
                    cache,
                    session.active_spread().unwrap(),
                    None,
                    CanvasMotion::Idle,
                );
            });
            out.textures_delta.clear();
            out.shapes
        };
        paint(&mut cache, &session, 0., 1.);
        paint(&mut cache, &session, 0.01, 1.);
        let original = cache.canvas_meshes.as_ref().unwrap();
        let mesh = Arc::clone(&original.meshes[0].mesh);
        let galley = Arc::clone(&cache.stories[&id].text[&0].segments[0].galley);
        let start = session.zoom;
        for (time, scale) in [(0.02, 1.8), (0.05, 2.3), (0.08, 0.55), (0.10, 2.)] {
            let delta = start * scale / session.zoom;
            session.zoom = start * scale;
            let shapes = paint(&mut cache, &session, time, delta);
            assert!(shapes.iter().any(
                |s| matches!(&s.shape,egui::Shape::Mesh(m) if Arc::ptr_eq(m,&mesh))
                    && (s.transform_after_tessellation.scaling - scale).abs() < 1e-4
            ));
            assert!(Arc::ptr_eq(
                &galley,
                &cache.stories[&id].text[&0].segments[0].galley
            ));
        }
        paint(&mut cache, &session, 0.15, 1.);
        assert!(cache.zoom_active);
        paint(&mut cache, &session, 0.30, 1.);
        assert!(!cache.zoom_active);
        assert_eq!(
            cache.canvas_meshes.as_ref().unwrap().view.scale,
            session.zoom
        );
        assert!(!Arc::ptr_eq(
            &galley,
            &cache.stories[&id].text[&0].segments[0].galley
        ));
    }

    #[test]
    fn zoom_keeps_reusing_canvas_meshes_after_input_stops() {
        use recto_core::model::types::{BezierNode, Point};

        let mut session = StudioSession::default();
        let spread = session.active_spread_mut().unwrap();
        spread.elements.clear();
        spread.master_spread_id = None;
        session
            .add_text_frame(
                22.0,
                34.0,
                110.0,
                70.0,
                &"This copy keeps its line breaks. ".repeat(8),
            )
            .unwrap();
        let spread = session.active_spread_mut().unwrap();
        let page_id = spread.pages[0].id.clone();
        spread.elements.push(CanvasElement::from(ShapeElement {
            id: "zoom-shape".into(),
            page_id: page_id.clone(),
            x: 55.0,
            y: 110.0,
            width: 45.0,
            height: 30.0,
            shape_kind: "rectangle".into(),
            fill_color: "#456789".into(),
            opacity: 1.0,
            ..Default::default()
        }));
        spread.elements.push(CanvasElement::from(ImageElement {
            id: "zoom-image-frame".into(),
            page_id: page_id.clone(),
            x: 110.0,
            y: 110.0,
            width: 45.0,
            height: 30.0,
            opacity: 1.0,
            ..Default::default()
        }));
        spread.elements.push(CanvasElement::from(VectorPathElement {
            id: "zoom-curve".into(),
            page_id,
            x: 25.0,
            y: 140.0,
            nodes: vec![
                BezierNode {
                    x: 0.0,
                    y: 0.0,
                    handle_in: Some(Point { x: -5000.0, y: 0.0 }),
                    handle_out: Some(Point { x: 25.0, y: -15.0 }),
                },
                BezierNode {
                    x: 40.0,
                    y: 0.0,
                    handle_in: None,
                    handle_out: None,
                },
            ],
            opacity: 1.0,
            ..Default::default()
        }));
        let ctx = egui::Context::default();
        let mut cache = GpuRenderCache::default();
        let paint = |session: &StudioSession, cache: &mut GpuRenderCache| {
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                let canvas = Rect::from_min_size(Pos2::ZERO, Vec2::new(1050.0, 780.0));
                paint_spread_gpu(
                    &ui.painter_at(canvas),
                    canvas,
                    session,
                    cache,
                    session.active_spread().unwrap(),
                    None,
                    CanvasMotion::Idle,
                );
            });
            out.textures_delta.clear();
            out.shapes
        };
        paint(&session, &mut cache);
        paint(&session, &mut cache);
        let original = cache.canvas_meshes.as_ref().unwrap();
        let original_zoom = original.view.scale;
        let mesh = Arc::clone(&original.meshes[0].mesh);
        assert!(original.contains_all_artwork);
        let recorded_coverage = original.coverage;
        session.zoom = original_zoom * 1.15;
        let shapes = paint(&session, &mut cache);
        assert_eq!(
            cache.canvas_meshes.as_ref().unwrap().view.scale,
            original_zoom
        );
        assert!(shapes.iter().any(|shape| {
            matches!(&shape.shape, egui::Shape::Mesh(existing) if Arc::ptr_eq(existing, &mesh))
                && (shape.transform_after_tessellation.scaling - 1.15).abs() < 0.001
        }));
        // Cross the old refresh delay without changing the view.
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert!(paint(&session, &mut cache).iter().any(|shape| {
            matches!(&shape.shape, egui::Shape::Mesh(existing) if Arc::ptr_eq(existing, &mesh))
        }));
        session.zoom = original_zoom * 0.9;
        assert!(paint(&session, &mut cache).iter().any(|shape| {
            matches!(&shape.shape, egui::Shape::Mesh(existing) if Arc::ptr_eq(existing, &mesh))
                && (shape.transform_after_tessellation.scaling - 0.9).abs() < 0.001
        }));
        session.zoom = original_zoom * 0.7;
        session.pan_px[0] += 160.0;
        assert!(paint(&session, &mut cache).iter().any(|shape| {
            matches!(&shape.shape, egui::Shape::Mesh(existing) if Arc::ptr_eq(existing, &mesh))
                && (shape.transform_after_tessellation.scaling - 0.7).abs() < 0.001
                && !recorded_coverage.contains_rect(
                    shape.transform_after_tessellation.inverse()
                        * canvas_content_rect(Rect::from_min_size(
                            Pos2::ZERO,
                            Vec2::new(1050.0, 780.0),
                        )),
                )
        }));
        session.zoom = original_zoom * 1.8;
        paint(&session, &mut cache);
        assert_eq!(
            cache.canvas_meshes.as_ref().unwrap().view.scale,
            session.zoom
        );
    }

    #[test]
    fn dragging_preserves_the_paint_order_of_overlapping_frames() {
        let ctx = egui::Context::default();
        let mut session = StudioSession::default();
        let spread = session.active_spread_mut().unwrap();
        spread.master_spread_id = None;
        let colors = [
            Color32::from_rgb(0x34, 0x56, 0x98),
            Color32::from_rgb(0x39, 0x91, 0x67),
            Color32::from_rgb(0x93, 0x58, 0x2c),
        ];
        spread.elements = ["below", "moving", "above"]
            .into_iter()
            .zip(colors)
            .map(|(id, color)| {
                CanvasElement::from(ShapeElement {
                    id: id.into(),
                    page_id: spread.pages[0].id.clone(),
                    x: 60.0,
                    y: 60.0,
                    width: 50.0,
                    height: 40.0,
                    shape_kind: "rectangle".into(),
                    opacity: 1.0,
                    fill_color: format!("#{:02x}{:02x}{:02x}", color.r(), color.g(), color.b()),
                    ..Default::default()
                })
            })
            .collect();
        session.select_single(Some("moving"));
        let canvas = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0));
        let mut cache = GpuRenderCache::default();
        let paint = |session: &StudioSession, cache: &mut GpuRenderCache, motion| {
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                paint_spread_gpu(
                    &ui.painter_at(canvas),
                    canvas,
                    session,
                    cache,
                    session.active_spread().unwrap(),
                    None,
                    motion,
                );
            });
            output.textures_delta.clear();
            output
                .shapes
                .iter()
                .filter_map(|shape| {
                    let egui::Shape::Mesh(mesh) = &shape.shape else {
                        return None;
                    };
                    colors
                        .into_iter()
                        .find(|color| mesh.vertices.iter().any(|vertex| vertex.color == *color))
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            paint(&session, &mut cache, CanvasMotion::Move((6.0, 0.0))),
            colors
        );
        let order = Arc::clone(&cache.paint_order.as_ref().unwrap().indices);
        cache.canvas_meshes = None;
        assert_eq!(
            paint(&session, &mut cache, CanvasMotion::Move((9.0, 0.0))),
            colors
        );
        assert!(Arc::ptr_eq(
            &order,
            &cache.paint_order.as_ref().unwrap().indices
        ));
        let paper = Arc::clone(&cache.paper_meshes.as_ref().unwrap().meshes[0].mesh);
        let below = Arc::clone(&cache.canvas_meshes.as_ref().unwrap().meshes[0].mesh);
        let above = Arc::clone(&cache.canvas_meshes.as_ref().unwrap().foreground[0].mesh);
        assert!(session.move_selected_live_mm(65.0, 60.0, false));
        session.commit_frame_move("Moved frame.");
        cache.finish_frame_move(&session);
        assert_eq!(paint(&session, &mut cache, CanvasMotion::Idle), colors);
        let cached = cache.canvas_meshes.as_ref().unwrap();
        assert!(Arc::ptr_eq(&below, &cached.meshes[0].mesh));
        assert!(Arc::ptr_eq(&above, &cached.foreground[0].mesh));
        assert!(Arc::ptr_eq(
            &paper,
            &cache.paper_meshes.as_ref().unwrap().meshes[0].mesh
        ));

        let moved = Arc::clone(&cache.translated_frame.as_ref().unwrap().meshes[0].mesh);
        session.zoom *= 1.15;
        assert_eq!(paint(&session, &mut cache, CanvasMotion::Idle), colors);
        let cached = cache.canvas_meshes.as_ref().unwrap();
        assert!(Arc::ptr_eq(&below, &cached.meshes[0].mesh));
        assert!(Arc::ptr_eq(&above, &cached.foreground[0].mesh));
        assert!(Arc::ptr_eq(
            &moved,
            &cache.translated_frame.as_ref().unwrap().meshes[0].mesh
        ));

        // Completing a live preview should preserve both stationary meshes.
        let epoch = cache.story_epoch.unwrap();
        let (tasks, _jobs) = std::sync::mpsc::sync_channel(1);
        let (sender, results) = std::sync::mpsc::sync_channel(1);
        cache.story_worker = Some(StoryWorker {
            tasks,
            results,
            pending: [(epoch, "moving".into())].into(),
            ticket: Default::default(),
            latest_draft: Default::default(),
            draft_revision: Default::default(),
        });
        assert!(sender
            .send(PreparedStory {
                epoch,
                ticket: 0,
                frame_id: "moving".into(),
                draft: false,
                story: Some(CachedStory::new(
                    (0, 0),
                    StoryCompositionResult {
                        lines: Vec::new(),
                        consumed: 0,
                        overset: false,
                    },
                    Vec::new()
                )),
            })
            .is_ok());
        cache.receive_story();
        let cached = cache.canvas_meshes.as_ref().unwrap();
        assert!(Arc::ptr_eq(&below, &cached.meshes[0].mesh));
        assert!(Arc::ptr_eq(&above, &cached.foreground[0].mesh));
    }

    #[test]
    fn fit_centers_the_spread_inside_the_rulers_even_for_large_pages() {
        let mut session = StudioSession::default();
        session.state.settings.width_mm = 1000.0;
        session.state.settings.height_mm = 1000.0;
        let spread = session.active_spread().unwrap();
        for size in [Vec2::new(320.0, 240.0), Vec2::new(960.0, 600.0)] {
            let canvas = Rect::from_min_size(Pos2::new(30.0, 50.0), size);
            let content = canvas_content_rect(canvas);
            let (geom, scale, origin) =
                spread_transform(canvas, &session.state, spread, 1.0, [0.0; 2]);
            let fitted = Rect::from_min_size(
                origin,
                Vec2::new(geom.total_width_mm() as f32, geom.total_height_mm() as f32) * scale,
            );
            assert!(content.contains_rect(fitted));
            assert!(content.center().distance(fitted.center()) < 0.01);
        }
    }

    #[test]
    fn ruler_markers_point_to_the_canvas_and_disappear_outside_it() {
        let ctx = egui::Context::default();
        let canvas = Rect::from_min_size(Pos2::ZERO, Vec2::new(500.0, 400.0));
        let accent = Color32::from_rgb(19, 173, 154);
        let pointer = Pos2::new(164.0, 127.0);
        let render = |pointer| {
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                paint_ruler_cursor(&ui.painter_at(canvas), canvas, Some(pointer), accent);
            });
            output.textures_delta.clear();
            output
                .shapes
                .into_iter()
                .filter_map(|item| match item.shape {
                    egui::Shape::Path(path) if path.fill == accent => Some(path.points[0]),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let content = canvas_content_rect(canvas);
        assert_eq!(
            render(pointer),
            [
                Pos2::new(pointer.x, content.top()),
                Pos2::new(content.left(), pointer.y)
            ]
        );
        assert!(render(Pos2::new(pointer.x, content.top() - 1.0)).is_empty());
    }

    #[test]
    fn tall_frame_prepares_text_near_the_viewport_and_reuses_previous_lines() {
        use recto_layout::story_layout::{RunStyle, StorySegment};
        let ctx = egui::Context::default();
        let session = StudioSession::default();
        let mut cache = GpuRenderCache::default();
        let text = TextElement {
            id: "tall".into(),
            width: 200.0,
            height: 12_000.0,
            opacity: 1.0,
            ..Default::default()
        };
        let bounds = Rect::from_min_size(Pos2::ZERO, Vec2::new(200.0, 12_000.0));
        let style = RunStyle {
            font_family: "Times".into(),
            font_size_pt: 10.0,
            color: "#18181b".into(),
            letter_spacing_pt: 0.0,
            bold: false,
            italic: false,
            underline: false,
        };
        cache.store_story(
            text.id.clone(),
            frame_size(&text),
            StoryCompositionResult {
                lines: (0..2000)
                    .map(|index| StoryLine {
                        segments: vec![StorySegment {
                            text: format!("Line {index}"),
                            x: if index < 1000 { 0.0 } else { 100.0 },
                            width: 60.0,
                            baseline_offset_mm: 0.0,
                            style: style.clone(),
                        }],
                        y: (index % 1000) as f64 * 12.0,
                        height: 10.0,
                        start: 0,
                        end: 0,
                        column: index / 1000,
                    })
                    .collect(),
                consumed: 2000,
                overset: false,
            },
        );
        let paint = |cache: &mut GpuRenderCache, top| {
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                let clip = Rect::from_min_size(Pos2::new(0.0, top), Vec2::new(200.0, 90.0));
                assert!(paint_text_content(
                    &ui.painter_at(clip),
                    &text,
                    bounds,
                    1.0,
                    &session,
                    cache,
                    true
                ));
            });
            output.textures_delta.clear();
        };
        paint(&mut cache, 6000.0);
        let lines = &cache.stories[&text.id].text;
        assert!(lines.contains_key(&500));
        assert!(lines.contains_key(&1500));
        assert!(lines.len() < 32);
        assert!(!lines.contains_key(&0));
        assert!(!lines.contains_key(&1000));
        let galley = Arc::clone(&lines[&500].segments[0].galley);
        paint(&mut cache, 0.0);
        paint(&mut cache, 6000.0);
        let lines = &cache.stories[&text.id].text;
        assert!(lines.contains_key(&0));
        assert!(Arc::ptr_eq(&galley, &lines[&500].segments[0].galley));

        let clip = Rect::from_min_size(Pos2::ZERO, Vec2::new(200.0, 90.0));
        let view = CanvasView {
            revision: 0,
            spread: 0,
            rect: clip,
            scale: 1.0,
            pan: [0.0; 2],
            guides: false,
            fast: false,
            appearance: session.appearance.clone(),
            font_generation: 0,
            pixels_per_point: 1.0,
            live_element: Some(text.id.clone()),
        };
        let element = CanvasElement::from(text.clone());
        let drag = |cache: &mut GpuRenderCache, offset: f32| {
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                paint_translated_frame(
                    &ui.painter_at(clip),
                    clip,
                    &session,
                    cache,
                    &element,
                    &|x, y| Pos2::new(x as f32, y as f32 + offset),
                    1.0,
                    view.clone(),
                    false,
                );
            });
            output.textures_delta.clear();
        };
        drag(&mut cache, -6_000.0);
        let prepared = &cache.stories[&text.id].text;
        assert!(prepared.keys().filter(|&&index| index < 1000).count() < 70);
        assert!(prepared.keys().filter(|&&index| index >= 1000).count() < 70);
        let cached_origin = cache.translated_frame.as_ref().unwrap().origin;
        drag(&mut cache, -6_030.0);
        assert_eq!(
            cache.translated_frame.as_ref().unwrap().origin,
            cached_origin
        );
        drag(&mut cache, -9_000.0);
        assert_eq!(cache.translated_frame.as_ref().unwrap().origin.y, -9_000.0);
        let prepared = &cache.stories[&text.id].text;
        assert!(prepared.contains_key(&750));
        assert!(prepared.contains_key(&1750));
        assert!(prepared.len() < 2 * 130);
    }

    #[test]
    fn rulers_reuse_tick_meshes_across_small_pans_and_rebuild_only_the_moved_axis() {
        let ctx = egui::Context::default();
        let canvas = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0));
        let mut cache = GpuRenderCache::default();
        let paint = |cache: &mut GpuRenderCache, origin, selection| {
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                paint_cached_rulers(
                    &ui.painter_at(canvas),
                    cache,
                    canvas,
                    origin,
                    4.0,
                    0,
                    selection,
                );
            });
            output.textures_delta.clear();
            output
        };
        let original = Pos2::new(100.0, 110.0);
        paint(&mut cache, original, None);
        let initial = paint(&mut cache, original, None);
        let corner = canvas_content_rect(canvas).min;
        let label_at = |output: &egui::FullOutput, x| {
            output.shapes.iter().any(|item| {
                matches!(item.shape, egui::Shape::Mesh(_))
                    && item.clip_rect.width() < 40.0
                    && item.clip_rect.bottom() <= corner.y
                    && item.clip_rect.contains(Pos2::new(x, canvas.top() + 7.0))
            })
        };
        assert!(label_at(&initial, original.x));
        let at_edge = paint(&mut cache, Pos2::new(corner.x, original.y), None);
        assert!(!label_at(&at_edge, corner.x));
        let key = |cache: &GpuRenderCache, axis: usize| {
            let strip = cache.ruler_meshes.as_ref().unwrap().strips[axis]
                .as_ref()
                .unwrap();
            (strip.origin, Arc::clone(&strip.meshes[0].mesh))
        };
        let (old_x, old_horizontal) = key(&cache, 0);
        let (_, old_vertical) = key(&cache, 1);
        assert_eq!(old_x, original.x);
        let selection = Rect::from_min_max(Pos2::new(118.0, 93.0), Pos2::new(213.0, 176.0));
        let move_preview = paint(
            &mut cache,
            original + Vec2::new(40.0, 20.0),
            Some(selection),
        );
        let tint = ctx
            .global_style()
            .visuals
            .selection
            .stroke
            .color
            .gamma_multiply(0.7);
        let bands: Vec<_> = move_preview
            .shapes
            .iter()
            .filter_map(|item| match &item.shape {
                egui::Shape::Rect(shape) if shape.fill == tint => Some(shape.rect),
                _ => None,
            })
            .collect();
        assert_eq!(
            bands,
            [
                Rect::from_min_max(
                    Pos2::new(selection.left(), corner.y - 3.0),
                    Pos2::new(selection.right(), corner.y)
                ),
                Rect::from_min_max(
                    Pos2::new(corner.x - 3.0, selection.top()),
                    Pos2::new(corner.x, selection.bottom())
                ),
            ]
        );
        assert_eq!(key(&cache, 0).0, old_x);
        assert!(Arc::ptr_eq(&old_horizontal, &key(&cache, 0).1));
        assert!(Arc::ptr_eq(&old_vertical, &key(&cache, 1).1));

        let far_x = original.x + RULER_OVERSCAN + 40.0;
        paint(&mut cache, Pos2::new(far_x, original.y + 20.0), None);
        assert_eq!(key(&cache, 0).0, far_x);
        assert!(!Arc::ptr_eq(&old_horizontal, &key(&cache, 0).1));
        assert!(Arc::ptr_eq(&old_vertical, &key(&cache, 1).1));
    }

    #[test]
    fn panning_reuses_nearby_meshes_and_records_newly_visible_artwork() {
        let ctx = egui::Context::default();
        let mut session = StudioSession::default();
        let spread = session.active_spread_mut().unwrap();
        spread.elements = vec![CanvasElement::Shape(Box::new(ShapeElement {
            id: "distant-rectangle".into(),
            page_id: spread.pages[0].id.clone(),
            x: 12_000.0,
            y: 35.0,
            width: 30.0,
            height: 20.0,
            shape_kind: "rectangle".into(),
            fill_color: "#123456".into(),
            opacity: 1.0,
            ..Default::default()
        }))]
        .into();
        let viewport = Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 600.0));
        let (_, scale, _) = spread_transform(
            viewport,
            &session.state,
            session.active_spread().unwrap(),
            session.zoom,
            session.pan_px,
        );
        let mut cache = GpuRenderCache::default();
        let paint = |session: &StudioSession, cache: &mut GpuRenderCache| {
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                paint_spread_gpu(
                    &ui.painter_at(viewport),
                    viewport,
                    session,
                    cache,
                    session.active_spread().unwrap(),
                    None,
                    CanvasMotion::Idle,
                );
            });
            output.textures_delta.clear();
        };
        let recorded_color = |cache: &GpuRenderCache| {
            cache
                .canvas_meshes
                .as_ref()
                .unwrap()
                .meshes
                .iter()
                .any(|item| {
                    item.mesh
                        .vertices
                        .iter()
                        .any(|vertex| vertex.color == Color32::from_rgb(0x12, 0x34, 0x56))
                })
        };

        paint(&session, &mut cache);
        assert!(!recorded_color(&cache));
        let paper = cache.paper_meshes.as_ref().unwrap();
        assert!(paper.coverage.is_finite());
        let original_paper = Arc::clone(&paper.meshes[0].mesh);
        session.pan_px = [-100.0, 0.0];
        paint(&session, &mut cache);
        assert_eq!(cache.canvas_meshes.as_ref().unwrap().view.pan, [0.0, 0.0]);
        assert!(Arc::ptr_eq(
            &original_paper,
            &cache.paper_meshes.as_ref().unwrap().meshes[0].mesh
        ));

        session.pan_px = [-12_000.0 * scale, 0.0];
        paint(&session, &mut cache);
        assert!(recorded_color(&cache));
        assert_eq!(
            cache.canvas_meshes.as_ref().unwrap().view.pan,
            session.pan_px
        );
        assert_eq!(
            cache.paper_meshes.as_ref().unwrap().view.pan,
            session.pan_px
        );

        let artwork = Arc::clone(&cache.canvas_meshes.as_ref().unwrap().meshes[0].mesh);
        let paper = Arc::clone(&cache.paper_meshes.as_ref().unwrap().meshes[0].mesh);
        session.state.settings.column_gutter_mm += 2.0;
        paint(&session, &mut cache);
        assert!(Arc::ptr_eq(
            &artwork,
            &cache.canvas_meshes.as_ref().unwrap().meshes[0].mesh
        ));
        assert!(!Arc::ptr_eq(
            &paper,
            &cache.paper_meshes.as_ref().unwrap().meshes[0].mesh
        ));
    }

    #[test]
    fn baseline_grid_culls_extreme_offsets_and_keeps_visible_lines_aligned() {
        let ctx = egui::Context::default();
        let clip = Rect::from_min_max(Pos2::new(5.0, 10.0), Pos2::new(105.0, 25.0));
        let page = Rect::from_min_max(Pos2::ZERO, Pos2::new(200.0, 5000.0));
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            paint_baseline_grid(
                &ui.painter_at(clip),
                page,
                1.0,
                &BaselineGridSettings {
                    enabled: true,
                    increment_pt: 6.0 / PT_TO_MM,
                    start_mm: -1_000_000_001.0,
                },
            );
        });
        output.textures_delta.clear();
        let mesh = output
            .shapes
            .iter()
            .find_map(|item| match &item.shape {
                egui::Shape::Mesh(mesh) if item.clip_rect == clip => Some(mesh),
                _ => None,
            })
            .unwrap();
        assert_eq!(mesh.indices.len(), 12);
        let rows: Vec<_> = mesh
            .vertices
            .as_chunks::<4>()
            .0
            .iter()
            .map(|vertices| {
                let rect = Rect::from_points(
                    &vertices.iter().map(|vertex| vertex.pos).collect::<Vec<_>>(),
                );
                assert_eq!(rect.left(), clip.left());
                assert_eq!(rect.right(), clip.right());
                rect.center().y
            })
            .collect();
        assert_eq!(rows, [13.0, 19.0]);
    }

    #[test]
    fn vector_culling_keeps_curves_with_offscreen_anchors_and_visible_handles() {
        use recto_core::model::types::{BezierNode, Point};

        let ctx = egui::Context::default();
        let clip = Rect::from_min_max(Pos2::new(40.0, 40.0), Pos2::new(100.0, 100.0));
        let path = VectorPathElement {
            nodes: vec![
                BezierNode {
                    x: 20.0,
                    y: 50.0,
                    handle_out: Some(Point { x: 90.0, y: 50.0 }),
                    handle_in: None,
                },
                BezierNode {
                    x: 20.0,
                    y: 80.0,
                    handle_out: None,
                    handle_in: Some(Point { x: 90.0, y: 80.0 }),
                },
                BezierNode {
                    x: 10.0,
                    y: 90.0,
                    handle_in: None,
                    handle_out: None,
                },
            ],
            opacity: 1.0,
            ..Default::default()
        };
        assert!(!vector_path_inside_clip(
            &path,
            &|x, y| Pos2::new(x as f32, y as f32),
            1.0,
            clip,
        ));
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            paint_vector_path(
                &ui.painter_at(clip),
                &path,
                &|x, y| Pos2::new(x as f32, y as f32),
                1.0,
            );
        });
        output.textures_delta.clear();
        assert_eq!(
            output
                .shapes
                .iter()
                .filter(|item| { matches!(item.shape, egui::Shape::CubicBezier(_)) })
                .count(),
            1
        );
    }

    #[test]
    fn switching_spreads_keeps_small_embedded_previews_and_releases_linked_previews() {
        let ctx = egui::Context::default();
        let mut cache = GpuRenderCache::default();
        cache.prepare_spread(1, 1, 0);
        let mut output = ctx.run_ui(egui::RawInput::default(), |_| {
            for source in ["data:image/png;base64,AA==", "artwork.png"] {
                cache.images.insert(
                    ImageKey {
                        source: source.into(),
                        svg_size: None,
                    },
                    ArtworkPreview {
                        texture: ctx.load_texture(
                            source,
                            ColorImage::filled([1, 1], Color32::WHITE),
                            TextureOptions::LINEAR,
                        ),
                        raster_limit: 256,
                        last_used: 0,
                    },
                );
            }
        });
        output.textures_delta.clear();
        cache.prepare_spread(1, 1, 1);
        assert_eq!(cache.images.len(), 1);
        assert!(cache
            .images
            .keys()
            .next()
            .unwrap()
            .source
            .starts_with("data:"));
    }

    #[test]
    fn artwork_budget_evicts_only_the_least_recent_preview() {
        let ctx = egui::Context::default();
        let mut cache = GpuRenderCache::default();
        let keys = ["data:recent", "data:oldest", "data:older"].map(|source| ImageKey {
            source: source.into(),
            svg_size: None,
        });
        let mut output = ctx.run_ui(egui::RawInput::default(), |_| {
            for (key, last_used) in keys.iter().zip([3, 1, 2]) {
                cache.images.insert(
                    key.clone(),
                    ArtworkPreview {
                        texture: ctx.load_texture(
                            key.source.as_ref(),
                            ColorImage::filled([1, 1], Color32::WHITE),
                            TextureOptions::LINEAR,
                        ),
                        raster_limit: 256,
                        last_used,
                    },
                );
            }
        });
        output.textures_delta.clear();
        cache.retain_recent_embedded_artwork(8);
        assert!(cache.images.contains_key(&keys[0]));
        assert!(!cache.images.contains_key(&keys[1]));
        assert!(cache.images.contains_key(&keys[2]));
    }

    #[test]
    fn artwork_cache_keys_share_image_sources_across_document_snapshots() {
        let artwork = ImageElement {
            id: "queued-artwork".into(),
            src: "data:image/png;base64,AA==".into(),
            ..Default::default()
        };
        let cloned = artwork.clone();
        let original_key = ImageKey {
            source: artwork.src,
            svg_size: None,
        };
        let cloned_key = ImageKey {
            source: cloned.src,
            svg_size: None,
        };
        let replaced_key = ImageKey {
            source: "data:image/png;base64,AA==".into(),
            svg_size: None,
        };
        let keys = std::collections::HashSet::from([original_key]);
        assert!(keys.contains(&cloned_key));
        assert!(!keys.contains(&replaced_key));
    }

    #[test]
    fn raster_previews_reuse_resolution_between_zoom_steps() {
        assert_eq!(raster_preview_limit(40, 4096), 256);
        assert_eq!(raster_preview_limit(160, 4096), 256);
        assert_eq!(raster_preview_limit(340, 4096), 512);
        assert_eq!(raster_preview_limit(1500, 4096), 1536);
        assert_eq!(raster_preview_limit(u32::MAX, 768), 768);
    }

    #[test]
    fn returning_to_a_spread_does_not_apply_an_old_layout_job() {
        let mut cache = GpuRenderCache::default();
        let epoch = (1, 1, 0);
        cache.prepare_spread(epoch.0, epoch.1, epoch.2);
        let (tasks, _jobs) = std::sync::mpsc::sync_channel(1);
        let (sender, results) = std::sync::mpsc::sync_channel(1);
        let ticket = Arc::new(AtomicU64::new(0));
        let key = (epoch, "frame".to_owned());
        cache.story_worker = Some(StoryWorker {
            tasks,
            results,
            pending: [key.clone()].into(),
            ticket: Arc::clone(&ticket),
            latest_draft: Default::default(),
            draft_revision: Default::default(),
        });
        cache.prepare_spread(1, 1, 1);
        cache.prepare_spread(epoch.0, epoch.1, epoch.2);

        for (generation, consumed) in [(0, 10), (ticket.load(Ordering::Relaxed), 25)] {
            sender
                .send(PreparedStory {
                    epoch,
                    ticket: generation,
                    frame_id: key.1.clone(),
                    draft: false,
                    story: Some(CachedStory::new(
                        (0, 0),
                        StoryCompositionResult {
                            lines: Vec::new(),
                            consumed,
                            overset: false,
                        },
                        Vec::new(),
                    )),
                })
                .unwrap();
            cache.receive_story();
            assert_eq!(
                cache.stories.get(&key.1).map(|story| story.comp.consumed),
                (generation != 0).then_some(consumed),
            );
        }
    }

    #[test]
    fn obsolete_preview_jobs_release_slots_and_refresh_the_current_spread() {
        let ctx = egui::Context::default();
        let mut cache = GpuRenderCache::default();
        let session = StudioSession::default();
        let spread = session.active_spread().unwrap();
        let viewport = Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 600.0));
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            paint_spread_gpu(
                &ui.painter_at(viewport),
                viewport,
                &session,
                &mut cache,
                spread,
                None,
                CanvasMotion::Idle,
            );
        });
        output.textures_delta.clear();
        let meshes = cache.canvas_meshes.take().expect("canvas recorded");
        let old_spread = session.state.active_spread_index + 1;
        let old_epoch = (
            session.layout_revision,
            session.fonts.generation(),
            old_spread,
        );
        let (tasks, _jobs) = std::sync::mpsc::sync_channel(1);
        let (story_sender, results) = std::sync::mpsc::sync_channel(1);
        cache.story_worker = Some(StoryWorker {
            tasks,
            results,
            pending: [(old_epoch, "obsolete".to_owned())].into(),
            ticket: Arc::new(AtomicU64::new(0)),
            latest_draft: Default::default(),
            draft_revision: Default::default(),
        });
        assert!(story_sender
            .send(PreparedStory {
                epoch: old_epoch,
                ticket: 0,
                frame_id: "obsolete".to_owned(),
                draft: false,
                story: None,
            })
            .is_ok());
        cache.canvas_meshes = Some(meshes);
        cache.receive_story();
        assert!(cache.canvas_meshes.is_none());
        assert!(cache.story_worker.as_ref().unwrap().pending.is_empty());

        let (artwork_sender, result) = std::sync::mpsc::sync_channel(1);
        let obsolete_key = ImageKey {
            source: "obsolete.svg".into(),
            svg_size: None,
        };
        cache.pending_artwork.clear();
        cache.pending_artwork.push(PendingArtwork {
            key: obsolete_key.clone(),
            spread: old_spread,
            raster_limit: 256,
            result,
        });
        assert!(artwork_sender.send(None).is_ok());
        // Hold the new job in the queue so a second UI pass cannot complete it.
        let (artwork_tasks, artwork_jobs) = std::sync::mpsc::sync_channel(1);
        cache.artwork_worker = Some(artwork_tasks);
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            paint_spread_gpu(
                &ui.painter_at(viewport),
                viewport,
                &session,
                &mut cache,
                spread,
                None,
                CanvasMotion::Idle,
            );
        });
        output.textures_delta.clear();
        assert!(cache
            .pending_artwork
            .iter()
            .any(|job| { job.spread == session.state.active_spread_index }));
        assert!(artwork_jobs.try_recv().is_ok());
        assert!(!cache.failed_artwork.contains(&obsolete_key));
    }

    #[test]
    fn artwork_completion_invalidates_only_shapes_using_replaced_texture() {
        let ctx = egui::Context::default();
        let session = StudioSession::default();
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::splat(100.0));
        let mut cache = GpuRenderCache::default();
        let key = ImageKey {
            source: "preview.png".into(),
            svg_size: None,
        };
        let complete_image = |cache: &mut GpuRenderCache, raster_limit| {
            let (sender, result) = std::sync::mpsc::sync_channel(1);
            cache.pending_artwork.push(PendingArtwork {
                key: key.clone(),
                spread: 0,
                raster_limit,
                result,
            });
            sender
                .send(Some(ColorImage::filled([2, 2], Color32::WHITE)))
                .unwrap();
            cache.receive_artwork(&ctx, 0);
        };
        let drag = |texture_id| {
            let mut mesh = egui::Mesh::with_texture(texture_id);
            mesh.add_rect_with_uv(rect, rect, Color32::WHITE);
            TranslatedFrame {
                view: CanvasView {
                    revision: 0,
                    spread: 0,
                    rect,
                    scale: 1.0,
                    pan: [0.0; 2],
                    guides: false,
                    fast: false,
                    appearance: session.appearance.clone(),
                    font_generation: 0,
                    pixels_per_point: 1.0,
                    live_element: None,
                },
                atlas_size: [0; 2],
                origin: Pos2::ZERO,
                coverage: rect,
                text_preview: false,
                meshes: vec![CachedMesh {
                    clip_rect: rect,
                    visible_bounds: rect,
                    mesh: Arc::new(mesh),
                }],
            }
        };
        cache.translated_frame = Some(drag(egui::TextureId::default()));
        complete_image(&mut cache, 256);
        assert!(cache.translated_frame.is_some());
        complete_image(&mut cache, 512);
        assert!(cache.translated_frame.is_some());
        let previous_texture = cache.images[&key].texture.id();
        cache.translated_frame = Some(drag(previous_texture));
        let recorded_shape = |texture_id| egui::epaint::ClippedShape {
            clip_rect: rect,
            shape: egui::Shape::Mesh(Arc::clone(&drag(texture_id).meshes[0].mesh)),
            transform_after_tessellation: egui::emath::TSTransform::IDENTITY,
        };
        cache.element_draw = Some(ElementDrawCache {
            view: drag(previous_texture).view,
            shapes: HashMap::from([
                ("image".to_owned(), vec![recorded_shape(previous_texture)]),
                (
                    "text".to_owned(),
                    vec![recorded_shape(egui::TextureId::default())],
                ),
            ]),
        });
        complete_image(&mut cache, 1024);
        assert!(cache.translated_frame.is_none());
        let draw = cache.element_draw.unwrap();
        assert!(!draw.shapes.contains_key("image"));
        assert!(draw.shapes.contains_key("text"));
    }

    #[test]
    fn cached_meshes_use_geometry_bounds_after_translation() {
        let ctx = egui::Context::default();
        let viewport = Rect::from_min_size(Pos2::ZERO, Vec2::splat(100.0));
        let mut mesh = egui::Mesh::default();
        let bounds = Rect::from_min_size(Pos2::new(120.0, 10.0), Vec2::splat(20.0));
        mesh.add_colored_rect(bounds, Color32::WHITE);
        let cached = [CachedMesh {
            clip_rect: Rect::EVERYTHING,
            visible_bounds: mesh.calc_bounds(),
            mesh: Arc::new(mesh),
        }];
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let painter = ui.painter_at(viewport);
            paint_cached_meshes(&painter, viewport, &cached, Vec2::ZERO);
            paint_cached_meshes(&painter, viewport, &cached, Vec2::new(-30.0, 0.0));
        });
        output.textures_delta.clear();
        assert_eq!(
            output
                .shapes
                .iter()
                .filter(|shape| matches!(shape.shape, egui::Shape::Mesh(_)))
                .count(),
            1
        );
    }

    #[test]
    fn recent_spreads_reuse_glyphs_until_the_atlas_changes() {
        let ctx = egui::Context::default();
        let mut cache = GpuRenderCache::default();
        let refresh = |cache: &mut GpuRenderCache, max_texture_side| {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    max_texture_side: Some(max_texture_side),
                    ..Default::default()
                },
                |ui| cache.refresh_font_atlas(ui.painter()),
            );
            output.textures_delta.clear();
        };
        refresh(&mut cache, 2048);
        cache.prepare_spread(1, 1, 0);
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            cache.refresh_font_atlas(ui.painter());
            ui.painter().fonts_mut(|fonts| {
                cache
                    .shared_glyphs
                    .layout(fonts, "Heading", &FontId::proportional(12.0));
            });
        });
        output.textures_delta.clear();
        let word = cache.shared_glyphs.by_font.values().next().unwrap()["Heading"].clone();
        cache.store_story(
            "frame".into(),
            (0, 0),
            StoryCompositionResult {
                lines: Vec::new(),
                consumed: 12,
                overset: false,
            },
        );
        cache
            .stories
            .get_mut("frame")
            .unwrap()
            .text
            .insert(0, PreparedLine::default());

        cache.prepare_spread(1, 1, 1);
        refresh(&mut cache, 2048);
        cache.prepare_spread(1, 1, 0);
        assert!(cache.stories["frame"].text.contains_key(&0));
        assert!(Arc::ptr_eq(
            &word,
            &cache.shared_glyphs.by_font.values().next().unwrap()["Heading"],
        ));

        cache.prepare_spread(1, 1, 1);
        refresh(&mut cache, 4096);
        cache.prepare_spread(1, 1, 0);
        assert!(cache.stories["frame"].text.is_empty());
        assert!(cache.shared_glyphs.by_font.is_empty());
        assert_eq!(cache.stories["frame"].comp.consumed, 12);
    }

    #[test]
    fn recent_spreads_keep_composition_until_layout_changes() {
        let mut cache = GpuRenderCache::default();
        cache.prepare_spread(1, 1, 8);
        cache.store_story(
            "frame".into(),
            (0, 0),
            StoryCompositionResult {
                lines: Vec::new(),
                consumed: 12,
                overset: false,
            },
        );
        cache.prepare_spread(1, 1, 9);
        assert!(cache.stories.is_empty());
        cache.prepare_spread(1, 1, 8);
        assert_eq!(cache.stories["frame"].comp.consumed, 12);
        cache.prepare_spread(2, 1, 9);
        cache.prepare_spread(2, 1, 8);
        assert!(cache.stories.is_empty());
    }
}
