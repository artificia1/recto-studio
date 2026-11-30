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
    BaselineGridSettings, CanvasElement, CharacterStyle, ImageElement, ParagraphStyle,
    ProjectState, ShapeElement, Spread, TableElement, TextElement, VectorPathElement,
};
use recto_layout::fonts::FontManager;
use recto_layout::story_layout::{
    layout_story_paragraphs, StoryCompositionResult, StoryLayoutOptions,
};

use crate::canvas::{decode_canvas_image_rgba, SpreadGeometry};
use crate::font_bridge::egui_font_id_for_style;
use crate::snap::SnapGuide;
use crate::studio::StudioSession;
use crate::theme_icons::{
    parse_color32, pasteboard_color, ACCENT_BLEED, ACCENT_CYAN, ACCENT_MAGENTA,
};

const PT_TO_MM: f64 = 25.4 / 72.0;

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

struct CachedStory {
    size: (u64, u64),
    comp: StoryCompositionResult,
    paint_scale: Option<(u32, u32)>,
    text: Vec<PreparedText>,
    next_line: usize,
    next_segment: usize,
}

#[derive(Clone, PartialEq)]
struct CanvasView {
    revision: u64,
    spread: usize,
    rect: Rect,
    scale: f32,
    pan: [f32; 2],
    guides: bool,
    appearance: recto_core::appearance::Appearance,
    font_generation: u64,
    pixels_per_point: f32,
    live_element: Option<String>,
}

impl CanvasView {
    fn same_content_and_zoom(&self, other: &Self) -> bool {
        self.revision == other.revision
            && self.spread == other.spread
            && self.rect == other.rect
            && self.scale == other.scale
            && self.guides == other.guides
            && self.appearance == other.appearance
            && self.font_generation == other.font_generation
            && self.pixels_per_point == other.pixels_per_point
            && self.live_element == other.live_element
    }
}

struct ElementDrawCache {
    view: CanvasView,
    shapes: HashMap<String, Vec<egui::epaint::ClippedShape>>,
}

struct CanvasMeshes {
    view: CanvasView,
    atlas_size: [usize; 2],
    meshes: Vec<(Rect, Arc<egui::Mesh>)>,
}

struct TranslatedFrame {
    view: CanvasView,
    atlas_size: [usize; 2],
    origin: Pos2,
    meshes: Vec<(Rect, Arc<egui::Mesh>)>,
}

#[derive(PartialEq)]
struct RulerView {
    canvas: Rect,
    origin: Pos2,
    scale: f32,
    pixels_per_point: f32,
    font_generation: u64,
    colors: [Color32; 5],
    border: Stroke,
}

struct RulerMeshes {
    view: RulerView,
    atlas_size: [usize; 2],
    meshes: Vec<(Rect, Arc<egui::Mesh>)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CanvasMotion {
    Idle,
    Move,
    Edit,
}

type ImageKey = (u64, Option<(u32, u32)>);
type ProofKey = (u64, usize, u64);

struct PendingProof {
    key: ProofKey,
    result: std::sync::mpsc::Receiver<Result<ColorImage, String>>,
}

struct PendingArtwork {
    key: ImageKey,
    spread: usize,
    result: std::sync::mpsc::Receiver<Option<ColorImage>>,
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
}

struct PreparedStory {
    epoch: StoryEpoch,
    frame_id: String,
    size: FrameSize,
    comp: Option<StoryCompositionResult>,
}

struct StoryWorker {
    tasks: std::sync::mpsc::SyncSender<StoryJob>,
    results: std::sync::mpsc::Receiver<PreparedStory>,
    pending: std::collections::HashSet<(StoryEpoch, String)>,
    ticket: Arc<AtomicU64>,
}

impl StoryWorker {
    fn start(ctx: egui::Context) -> std::io::Result<Self> {
        let (tasks, jobs) = std::sync::mpsc::sync_channel::<StoryJob>(4);
        let (send, results) = std::sync::mpsc::sync_channel(4);
        let ticket = Arc::new(AtomicU64::new(0));
        let current_ticket = Arc::clone(&ticket);
        std::thread::Builder::new()
            .name("recto-story-preview".into())
            .spawn(move || {
                while let Ok(job) = jobs.recv() {
                    let comp = (current_ticket.load(Ordering::Relaxed) == job.ticket).then(|| {
                        compose_frame(
                            &job.frame,
                            &job.styles,
                            &job.characters,
                            &job.fonts,
                            job.baseline.as_ref(),
                        )
                    });
                    let size = frame_size(&job.frame);
                    if send
                        .send(PreparedStory {
                            epoch: job.epoch,
                            frame_id: job.frame.id,
                            size,
                            comp,
                        })
                        .is_err()
                    {
                        break;
                    }
                    ctx.request_repaint();
                }
            })?;
        Ok(Self {
            tasks,
            results,
            pending: Default::default(),
            ticket,
        })
    }
}

fn frame_size(frame: &TextElement) -> FrameSize {
    (frame.width.to_bits(), frame.height.to_bits())
}

fn compose_frame(
    frame: &TextElement,
    styles: &[ParagraphStyle],
    characters: &[CharacterStyle],
    fonts: &FontManager,
    baseline: Option<&BaselineGridSettings>,
) -> StoryCompositionResult {
    let plain;
    let styled = if frame.story_start.is_some() {
        frame.text_content.as_ref().or(frame.story_content.as_ref())
    } else {
        frame.story_content.as_ref().or(frame.text_content.as_ref())
    };
    let content = if let Some(content) = styled {
        content
    } else {
        plain = recto_core::references::content_of(frame);
        &plain
    };
    layout_story_paragraphs(
        &content.paragraphs,
        frame,
        styles,
        characters,
        fonts,
        0.0,
        &StoryLayoutOptions {
            baseline_grid: baseline,
            ..Default::default()
        },
    )
}

struct RecentSpread {
    index: usize,
    stories: HashMap<String, CachedStory>,
}

const RECENT_SPREAD_LIMIT: usize = 2;
const RECENT_SEGMENT_LIMIT: usize = 12_000;

#[derive(Default)]
pub struct GpuRenderCache {
    stories: HashMap<String, CachedStory>,
    recent_spreads: VecDeque<RecentSpread>,
    canvas_meshes: Option<CanvasMeshes>,
    translated_frame: Option<TranslatedFrame>,
    ruler_meshes: Option<RulerMeshes>,
    text_prep_pending: bool,
    text_prep_deadline: Option<std::time::Instant>,
    element_draw: Option<ElementDrawCache>,
    inherited: Arc<Vec<CanvasElement>>,
    story_epoch: Option<StoryEpoch>,
    story_worker: Option<StoryWorker>,
    image_sources: HashMap<String, (u64, bool)>,
    images: HashMap<ImageKey, TextureHandle>,
    failed_artwork: std::collections::HashSet<ImageKey>,
    pending_artwork: Option<PendingArtwork>,
    proof: Option<(ProofKey, Result<TextureHandle, String>)>,
    pending_proof: Option<PendingProof>,
}

impl GpuRenderCache {
    pub(crate) fn finish_frame_move(&mut self, session: &StudioSession) {
        let Some(draw) = &mut self.element_draw else {
            return;
        };
        if draw.view.revision.checked_add(1) == Some(session.canvas_revision)
            && draw.view.spread == session.state.active_spread_index
        {
            if let Some(id) = session.first_selected_id() {
                draw.shapes.remove(id);
                draw.view.revision = session.canvas_revision;
            }
        }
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
                .iter()
                .any(|segment| segment.galley.text() == text)
        })
    }

    fn proof_key(session: &StudioSession) -> ProofKey {
        (
            session.canvas_revision,
            session.state.active_spread_index,
            session.fonts.generation(),
        )
    }

    pub(crate) fn proof_message(&self, session: &StudioSession) -> Option<&str> {
        match &self.proof {
            Some((key, Ok(_))) if *key == Self::proof_key(session) => None,
            Some((key, Err(error))) if *key == Self::proof_key(session) => Some(error),
            _ => Some("Rendering PDF proof…"),
        }
    }

    fn prepare_proof(
        &mut self,
        ctx: &egui::Context,
        session: &StudioSession,
    ) -> Option<TextureHandle> {
        let key = Self::proof_key(session);
        if let Some(pending) = &self.pending_proof {
            let result = match pending.result.try_recv() {
                Ok(result) => result,
                Err(std::sync::mpsc::TryRecvError::Empty) => return None,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    Err("The PDF proof worker stopped.".into())
                }
            };
            if pending.key == key {
                self.proof = Some((
                    key,
                    result.map(|image| {
                        ctx.load_texture("recto-pdf-proof", image, TextureOptions::LINEAR)
                    }),
                ));
            }
            self.pending_proof = None;
        }
        if let Some((cached, result)) = &self.proof {
            if *cached == key {
                return result.as_ref().ok().cloned();
            }
        }
        self.proof = None;
        let snapshot = session.snapshot_for_proof();
        let fonts = session.fonts.snapshot();
        let (sender, result) = std::sync::mpsc::sync_channel(1);
        let redraw = ctx.clone();
        match std::thread::Builder::new()
            .name("recto-pdf-proof".into())
            .spawn(move || {
                let preview =
                    snapshot
                        .render_proof(key.1, &fonts, 1.5)
                        .map(|(width, height, pixels)| {
                            ColorImage::from_rgba_unmultiplied(
                                [width as usize, height as usize],
                                &pixels,
                            )
                        });
                let _ = sender.send(preview);
                redraw.request_repaint();
            }) {
            Ok(_) => self.pending_proof = Some(PendingProof { key, result }),
            Err(error) => {
                self.proof = Some((key, Err(format!("Unable to start PDF proof: {error}"))))
            }
        }
        None
    }

    fn prepare_spread(&mut self, revision: u64, font_generation: u64, spread: usize) {
        let epoch = (revision, font_generation, spread);
        if self.story_epoch == Some(epoch) {
            return;
        }

        if let Some((old_revision, old_font, previous)) = self.story_epoch {
            if previous != spread {
                self.images.clear();
            }
            if old_revision == revision && old_font == font_generation {
                let mut previous_stories = std::mem::take(&mut self.stories);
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
                    .flat_map(|story| &story.comp.lines)
                    .map(|line| line.segments.len())
                    .sum::<usize>();
                if cost <= RECENT_SEGMENT_LIMIT {
                    for story in previous_stories.values_mut() {
                        // Keep composition independent of the window's current font atlas.
                        story.paint_scale = None;
                        story.text = Vec::new();
                    }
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
        self.image_sources.clear();
        self.failed_artwork.clear();
        self.story_epoch = Some(epoch);
    }

    pub(crate) fn start_story_worker(&mut self, ctx: &egui::Context) {
        match StoryWorker::start(ctx.clone()) {
            Ok(worker) => self.story_worker = Some(worker),
            Err(error) => eprintln!("Unable to start the text preview worker: {error}"),
        }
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
                    if let Some(comp) = result.comp.filter(|_| Some(key.0) == self.story_epoch) {
                        if self.translated_frame.as_ref().is_some_and(|frame| {
                            frame.view.live_element.as_deref() == Some(key.1.as_str())
                        }) {
                            self.translated_frame = None;
                        }
                        self.store_story(key.1, result.size, comp);
                        self.canvas_meshes = None;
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

    fn store_story(&mut self, id: String, size: FrameSize, comp: StoryCompositionResult) {
        if let Some(draw) = &mut self.element_draw {
            draw.shapes.remove(&id);
        }
        self.stories.insert(
            id,
            CachedStory {
                size,
                comp,
                paint_scale: None,
                text: Vec::new(),
                next_line: 0,
                next_segment: 0,
            },
        );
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

        let characters = state.character_styles.as_deref().unwrap_or_default();
        let grid = &state.settings.baseline_grid;
        let baseline = grid.enabled.then_some(grid);
        if let Some(worker) = self.story_worker.as_mut() {
            let epoch = self.story_epoch.expect("active canvas epoch");
            let key = (epoch, frame.id.clone());
            if worker.pending.len() < 4
                && !worker.pending.contains(&key)
                && worker
                    .tasks
                    .try_send(StoryJob {
                        epoch,
                        ticket: worker.ticket.load(Ordering::Relaxed),
                        frame: frame.clone(),
                        fonts: Arc::clone(fonts),
                        styles: state.paragraph_styles.clone(),
                        characters: characters.to_vec(),
                        baseline: baseline.cloned(),
                    })
                    .is_ok()
            {
                worker.pending.insert(key);
            }
        } else {
            let comp = compose_frame(frame, &state.paragraph_styles, characters, fonts, baseline);
            self.store_story(frame.id.clone(), size, comp);
        }
        self.stories.get_mut(&frame.id)
    }

    fn get_or_load_image(
        &mut self,
        ctx: &egui::Context,
        im: &ImageElement,
        target_w_px: u32,
        target_h_px: u32,
    ) -> Option<TextureHandle> {
        if im.src.is_empty() {
            return None;
        }
        let (source_key, is_svg) = match self.image_sources.get(&im.id) {
            Some(&source) => source,
            None => {
                let source = im.src.trim_start();
                let is_svg = source.starts_with("data:image/svg")
                    || source.starts_with("<svg")
                    || source
                        .get(source.len().saturating_sub(4)..)
                        .is_some_and(|suffix| suffix.eq_ignore_ascii_case(".svg"));
                let mut hasher = std::collections::hash_map::DefaultHasher::new();
                im.src.hash(&mut hasher);
                let entry = (hasher.finish(), is_svg);
                self.image_sources.insert(im.id.clone(), entry);
                entry
            }
        };
        let svg_size = (
            target_w_px.clamp(64, 1024).div_ceil(64) * 64,
            target_h_px.clamp(64, 1024).div_ceil(64) * 64,
        );
        let key = (source_key, is_svg.then_some(svg_size));
        if let Some(tex) = self.images.get(&key) {
            return Some(tex.clone());
        }
        if self.pending_artwork.is_some() || self.failed_artwork.contains(&key) {
            return None;
        }
        let max_side = ctx.input(|input| input.max_texture_side).min(1536) as u32;
        let path = im.src.clone();
        let (send, result) = std::sync::mpsc::sync_channel(1);
        let ctx = ctx.clone();
        if std::thread::Builder::new()
            .name("recto-image-preview".into())
            .spawn(move || {
                let image = decode_canvas_image_rgba(&path, max_side, key.1).map(|(w, h, rgba)| {
                    ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba)
                });
                let _ = send.send(image);
                ctx.request_repaint();
            })
            .is_ok()
        {
            self.pending_artwork = Some(PendingArtwork {
                key,
                spread: self.story_epoch.map_or(0, |epoch| epoch.2),
                result,
            });
        }
        None
    }

    fn receive_artwork(&mut self, ctx: &egui::Context, spread: usize) {
        let Some(pending) = &self.pending_artwork else {
            return;
        };
        let result = match pending.result.try_recv() {
            Ok(image) => image,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => None,
        };
        let pending = self
            .pending_artwork
            .take()
            .expect("checked pending artwork");
        if pending.spread == spread {
            if let Some(image) = result {
                let texture =
                    ctx.load_texture("placed-artwork-preview", image, TextureOptions::LINEAR);
                self.images.insert(pending.key, texture);
            } else {
                self.failed_artwork.insert(pending.key);
            }
            self.canvas_meshes = None;
            self.translated_frame = None;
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
    let fit_scale = ((canvas_rect.width() - 64.0).max(120.0) / geom.total_width_mm() as f32)
        .min((canvas_rect.height() - 64.0).max(120.0) / geom.total_height_mm() as f32)
        .max(0.4);
    let px_per_mm = fit_scale * zoom;
    let total_w = geom.total_width_mm() as f32 * px_per_mm;
    let total_h = geom.total_height_mm() as f32 * px_per_mm;
    let origin = Pos2::new(
        canvas_rect.center().x - total_w * 0.5 + pan_px[0],
        canvas_rect.center().y - total_h * 0.5 + pan_px[1],
    );
    (geom, px_per_mm, origin)
}

pub fn hit_test_resize_handle(
    spread: &Spread,
    selected_ids: &[String],
    page_width_mm: f64,
    pointer_pos: Pos2,
    mm_to_pos: &dyn Fn(f64, f64) -> Pos2,
) -> Option<(String, ResizeHandle)> {
    for sel_id in selected_ids {
        if let Some(el) = spread.elements.iter().find(|e| e.id() == sel_id) {
            let x = el.x() + page_offset_mm(spread, page_width_mm, el.page_id());
            let tl = mm_to_pos(x, el.y());
            let br = mm_to_pos(x + el.width(), el.y() + el.height());
            let r = Rect::from_min_max(tl, br);
            for handle in ResizeHandle::ALL {
                if handle.pos(r).distance(pointer_pos) <= 7.0 {
                    return Some((sel_id.clone(), handle));
                }
            }
        }
    }
    None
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
    let ctx = painter.ctx();
    let generation = session.fonts.generation();
    let epoch = (
        session.layout_revision,
        generation,
        session.state.active_spread_index,
    );
    if cache.story_epoch != Some(epoch) {
        cache.inherited = Arc::new(parent_items(session, spread));
    }
    cache.prepare_spread(epoch.0, epoch.1, epoch.2);
    cache.receive_artwork(ctx, epoch.2);
    cache.receive_story();
    cache.text_prep_pending = false;
    cache.text_prep_deadline = None;
    if motion != CanvasMotion::Move {
        cache.translated_frame = None;
    }
    let live_element = (motion != CanvasMotion::Idle)
        .then(|| session.first_selected_id())
        .flatten();
    // Keep the frame under the pointer responsive while the rest of the page prepares.
    if cache.story_worker.is_some() {
        if let Some(CanvasElement::Text(frame)) =
            live_element.and_then(|id| spread.elements.iter().find(|element| element.id() == id))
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
    if let Some(texture) = session
        .pdf_proof_mode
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
        let view = CanvasView {
            revision: session.canvas_revision,
            spread: session.state.active_spread_index,
            rect: canvas_rect,
            scale: session.zoom,
            pan: session.pan_px,
            guides: session.show_guides,
            appearance: session.appearance.clone(),
            font_generation: session.fonts.generation(),
            pixels_per_point: ctx.pixels_per_point(),
            live_element: live_element.map(str::to_owned),
        };
        let atlas_size = ctx.fonts(|fonts| fonts.font_image_size());
        let needs_recording = cache.canvas_meshes.as_ref().is_none_or(|cached| {
            cached.atlas_size != atlas_size || !cached.view.same_content_and_zoom(&view)
        });
        if needs_recording {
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
            let unlimited = Rect::from_min_max(
                canvas_rect.min - Vec2::splat(4096.0),
                canvas_rect.max + Vec2::splat(4096.0),
            );
            let recorder = Painter::new(ctx.clone(), layer, unlimited);
            paint_spread_content(
                ctx,
                &recorder,
                canvas_rect,
                session,
                cache,
                spread,
                live_element,
            );
            let meshes = record_canvas_meshes(ctx, layer, view.pixels_per_point);
            let atlas_size = ctx.fonts(|fonts| fonts.font_image_size());
            cache.canvas_meshes = Some(CanvasMeshes {
                view: view.clone(),
                atlas_size,
                meshes,
            });
        }
        if let Some(cached) = &cache.canvas_meshes {
            let delta = Vec2::new(
                view.pan[0] - cached.view.pan[0],
                view.pan[1] - cached.view.pan[1],
            );
            paint_cached_meshes(painter, canvas_rect, &cached.meshes, delta);
        }
        if let Some(element) =
            live_element.and_then(|id| spread.elements.iter().find(|item| item.id() == id))
        {
            let clip = canvas_content_rect(canvas_rect);
            let offset = page_offset_mm(spread, session.state.settings.width_mm, element.page_id());
            let to_page_pos = |x, y| to_pos(x + offset, y);
            if motion == CanvasMotion::Move {
                paint_translated_frame(
                    painter,
                    clip,
                    session,
                    cache,
                    element,
                    &to_page_pos,
                    scale,
                    view,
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
    }
    paint_selection_and_guides(painter, spread, session, &to_pos, &geom);
    paint_cached_rulers(
        painter,
        cache,
        canvas_rect,
        to_pos(0.0, 0.0),
        scale,
        generation,
    );
    paint_ruler_cursor(painter, canvas_rect, mouse_pos);
    if cache.text_prep_pending {
        cache.canvas_meshes = None;
        cache.translated_frame = None;
        ctx.request_repaint();
    }
}

fn paint_cached_meshes(
    painter: &Painter,
    viewport: Rect,
    meshes: &[(Rect, Arc<egui::Mesh>)],
    delta: Vec2,
) {
    let source_view = viewport.intersect(painter.clip_rect()).translate(-delta);
    painter.ctx().graphics_mut(|layers| {
        let list = layers.entry(painter.layer_id());
        let start = list.next_idx();
        for (clip, mesh) in meshes {
            let clipped = clip.intersect(source_view);
            if clipped.is_positive() {
                list.add(clipped, egui::Shape::Mesh(Arc::clone(mesh)));
            }
        }
        if delta != Vec2::ZERO {
            list.transform_after_rounding_range(
                start,
                list.next_idx(),
                egui::emath::TSTransform::from_translation(delta),
            );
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
) {
    let ctx = painter.ctx();
    let origin = to_page_pos(element.x(), element.y());
    let atlas_size = ctx.fonts(|fonts| fonts.font_image_size());
    if cache.translated_frame.as_ref().is_none_or(|frame| {
        frame.atlas_size != atlas_size || !frame.view.same_content_and_zoom(&view)
    }) {
        let layer = egui::LayerId::new(
            egui::Order::Background,
            egui::Id::unique("recto_translated_frame"),
        );
        let recorder = Painter::new(ctx.clone(), layer, Rect::EVERYTHING);
        paint_element(ctx, &recorder, session, cache, element, to_page_pos, scale);
        let meshes = record_canvas_meshes(ctx, layer, view.pixels_per_point);
        cache.translated_frame = Some(TranslatedFrame {
            view,
            atlas_size: ctx.fonts(|fonts| fonts.font_image_size()),
            origin,
            meshes,
        });
    }
    if let Some(frame) = &cache.translated_frame {
        paint_cached_meshes(painter, clip, &frame.meshes, origin - frame.origin);
    }
}

fn record_canvas_meshes(
    ctx: &egui::Context,
    layer: egui::LayerId,
    pixels_per_point: f32,
) -> Vec<(Rect, Arc<egui::Mesh>)> {
    let shapes = ctx.graphics_mut(|layers| {
        let list = std::mem::take(layers.entry(layer));
        list.all_entries().cloned().collect()
    });
    ctx.tessellate(shapes, pixels_per_point)
        .into_iter()
        .filter_map(|item| match item.primitive {
            egui::epaint::Primitive::Mesh(mesh) => Some((item.clip_rect, Arc::new(mesh))),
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

fn paint_spread_content(
    ctx: &egui::Context,
    painter: &Painter,
    canvas_rect: Rect,
    session: &StudioSession,
    cache: &mut GpuRenderCache,
    spread: &Spread,
    skip_element: Option<&str>,
) {
    let (geom, px_per_mm, origin) = spread_transform(
        canvas_rect,
        &session.state,
        spread,
        session.zoom,
        session.pan_px,
    );

    let mm_to_pos = |xmm: f64, ymm: f64| -> Pos2 {
        Pos2::new(
            origin.x + (geom.pasteboard_margin_mm + xmm) as f32 * px_per_mm,
            origin.y + (geom.pasteboard_margin_mm + ymm) as f32 * px_per_mm,
        )
    };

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

        if session.state.settings.baseline_grid.enabled {
            let step = (session.state.settings.baseline_grid.increment_pt * PT_TO_MM).max(1.0);
            let mut y = session.state.settings.baseline_grid.start_mm;
            let grid_stroke = Stroke::new(0.6, Color32::from_rgba_unmultiplied(14, 165, 233, 45));
            while y < geom.spread_height_mm - 2.0 {
                painter.line_segment(
                    [mm_to_pos(0.0, y), mm_to_pos(geom.spread_width_mm, y)],
                    grid_stroke,
                );
                y += step;
            }
        }
    }

    painter.rect_stroke(
        spread_rect,
        CornerRadius::ZERO,
        Stroke::new(1.0, Color32::from_rgb(148, 163, 184)),
        StrokeKind::Outside,
    );

    // Sort and draw elements natively on GPU
    let inherited = Arc::clone(&cache.inherited);
    let mut ordered: Vec<&CanvasElement> = inherited
        .iter()
        .chain(&spread.elements)
        .filter(|element| {
            let layer_id = match element {
                CanvasElement::Text(item) => item.layer_id.as_deref(),
                CanvasElement::Image(item) => item.layer_id.as_deref(),
                CanvasElement::Shape(item) => item.layer_id.as_deref(),
                CanvasElement::Table(item) => item.layer_id.as_deref(),
                CanvasElement::Path(item) => item.layer_id.as_deref(),
            };
            session
                .state
                .layers
                .iter()
                .find(|layer| Some(layer.id.as_str()) == layer_id)
                .is_none_or(|layer| layer.visible)
        })
        .collect();
    ordered.sort_by_key(|el| match el {
        CanvasElement::Text(e) => e.z_index,
        CanvasElement::Image(e) => e.z_index,
        CanvasElement::Shape(e) => e.z_index,
        CanvasElement::Table(e) => e.z_index,
        CanvasElement::Path(e) => e.z_index,
    });

    for el in ordered {
        if Some(el.id()) == skip_element {
            continue;
        }
        let page_x = page_offset_mm(spread, session.state.settings.width_mm, el.page_id());
        let to_page_pos = |x, y| mm_to_pos(page_x + x, y);
        // Image placeholders still need to poll the artwork queue. Text that
        // hasn't been composed also needs another visit to enqueue its job.
        let reusable = cache
            .element_draw
            .as_ref()
            .is_some_and(|draw| draw.shapes.len() < 512 || draw.shapes.contains_key(el.id()))
            && match el {
                CanvasElement::Image(_) => false,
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
                for shape in shapes {
                    painter
                        .with_clip_rect(shape.clip_rect)
                        .add(shape.shape.clone());
                }
                continue;
            }
        }
        let layer = painter.layer_id();
        let start = reusable.then(|| {
            ctx.graphics(|layers| layers.get(layer).map_or(0, |list| list.all_entries().len()))
        });
        paint_element(ctx, painter, session, cache, el, &to_page_pos, px_per_mm);
        let prepared = match el {
            CanvasElement::Text(frame) => cache
                .stories
                .get(&frame.id)
                .is_some_and(|story| story.next_line == story.comp.lines.len()),
            _ => true,
        };
        if let Some(start) = start.filter(|_| prepared) {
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
}

fn paint_element(
    ctx: &egui::Context,
    painter: &Painter,
    session: &StudioSession,
    cache: &mut GpuRenderCache,
    element: &CanvasElement,
    to_pos: &dyn Fn(f64, f64) -> Pos2,
    scale: f32,
) {
    match element {
        CanvasElement::Shape(item) => paint_shape(painter, item, to_pos, scale),
        CanvasElement::Path(item) => paint_vector_path(painter, item, to_pos, scale),
        CanvasElement::Image(item) => paint_image(ctx, painter, cache, item, to_pos, scale),
        CanvasElement::Table(item) => paint_table(painter, item, to_pos, scale, session),
        CanvasElement::Text(item) => paint_text(painter, item, to_pos, scale, session, cache),
    }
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

    if vp.closed {
        if let Some(fill) = parse_color32(&vp.fill_color, vp.opacity) {
            let pts: Vec<Pos2> = vp.nodes.iter().map(|n| to_pos(n.x, n.y)).collect();
            painter.add(egui::Shape::convex_polygon(pts, fill, Stroke::NONE));
        }
    }

    let mut segs = Vec::with_capacity(vp.nodes.len());
    for w in vp.nodes.windows(2) {
        segs.push((&w[0], &w[1]));
    }
    if vp.closed {
        segs.push((&vp.nodes[vp.nodes.len() - 1], &vp.nodes[0]));
    }
    for (a, b) in segs {
        let p0 = to_pos(a.x, a.y);
        let c1 = a
            .handle_out
            .as_ref()
            .map(|h| to_pos(h.x, h.y))
            .unwrap_or(p0);
        let p3 = to_pos(b.x, b.y);
        let c2 = b.handle_in.as_ref().map(|h| to_pos(h.x, h.y)).unwrap_or(p3);
        let bez = egui::epaint::CubicBezierShape::from_points_stroke(
            [p0, c1, c2, p3],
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
) {
    let tl = mm_to_pos(im.x, im.y);
    let br = mm_to_pos(im.x + im.width.max(1.0), im.y + im.height.max(1.0));
    let rect = Rect::from_min_max(tl, br);
    let stroke_width = (im.border_width_mm as f32 * px_per_mm).max(0.5);
    if !rect
        .expand(stroke_width * 0.5)
        .intersects(painter.clip_rect())
    {
        return;
    }
    let tw = (rect.width().round().max(32.0)) as u32;
    let th = (rect.height().round().max(32.0)) as u32;

    if let Some(tex) = cache.get_or_load_image(ctx, im, tw, th) {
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

    for r in first_row..last_row.min(rows) {
        let is_hdr = r < tbl.header_row_count as usize;
        for c in first_col..last_col.min(cols) {
            let x0 = tbl.x + c as f64 * col_w;
            let y0 = tbl.y + r as f64 * row_h;
            let cell_rect =
                Rect::from_min_max(mm_to_pos(x0, y0), mm_to_pos(x0 + col_w, y0 + row_h));
            let cell = tbl.cells.get(r).and_then(|row| row.get(c));
            let fill_hex = cell.and_then(|cl| cl.fill_color.as_deref()).or(if is_hdr {
                Some(tbl.header_fill_color.as_str())
            } else {
                None
            });
            if let Some(hex) = fill_hex {
                if let Some(col) = parse_color32(hex, tbl.opacity) {
                    painter.rect_filled(cell_rect, CornerRadius::ZERO, col);
                }
            }
            painter.rect_stroke(cell_rect, CornerRadius::ZERO, bstroke, StrokeKind::Middle);

            if let Some(cl) = cell {
                if !cl.text.trim().is_empty() && font_px >= 4.0 {
                    let fg = if is_hdr {
                        parse_color32(&tbl.header_text_color, tbl.opacity).unwrap_or(Color32::WHITE)
                    } else {
                        Color32::from_rgb(24, 24, 27)
                    };
                    let fid = egui_font_id_for_style(
                        &tbl.font_family,
                        is_hdr,
                        false,
                        font_px,
                        &session.font_defs,
                    );
                    let clipped = painter.with_clip_rect(cell_rect);
                    clipped.text(
                        Pos2::new(cell_rect.min.x + pad, cell_rect.center().y),
                        Align2::LEFT_CENTER,
                        &cl.text,
                        fid,
                        fg,
                    );
                }
            }
        }
    }
}

fn paint_text(
    painter: &Painter,
    t: &TextElement,
    mm_to_pos: &dyn Fn(f64, f64) -> Pos2,
    px_per_mm: f32,
    session: &StudioSession,
    cache: &mut GpuRenderCache,
) {
    let tl = mm_to_pos(t.x, t.y);
    let br = mm_to_pos(t.x + t.width.max(4.0), t.y + t.height.max(4.0));
    let frame_rect = Rect::from_min_max(tl, br);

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

    let visible = frame_rect.intersect(painter.clip_rect());
    if !visible.is_positive() {
        return;
    }
    let deadline =
        if cache.story_worker.is_some() && cache.stories.contains_key(&t.id) {
            Some(*cache.text_prep_deadline.get_or_insert_with(|| {
                std::time::Instant::now() + std::time::Duration::from_millis(5)
            }))
        } else {
            None
        };
    let Some(story) = cache.get_or_layout_story(t, &session.state, &session.fonts) else {
        return;
    };
    let paint_scale = (
        px_per_mm.to_bits(),
        painter.ctx().pixels_per_point().to_bits(),
    );
    if story.paint_scale != Some(paint_scale) {
        story.text.clear();
        story.next_line = 0;
        story.next_segment = 0;
        story.paint_scale = Some(paint_scale);
    }
    while let Some(line) = story.comp.lines.get(story.next_line) {
        let baseline = (line.y + line.height * 0.72) as f32 * px_per_mm;
        while let Some(segment) = line.segments.get(story.next_segment) {
            if deadline.is_some_and(|deadline| std::time::Instant::now() >= deadline) {
                break;
            }
            story.next_segment += 1;
            if segment.text.trim().is_empty() && !segment.style.underline {
                continue;
            }
            let font_px =
                (segment.style.font_size_pt as f32 * PT_TO_MM as f32 * px_per_mm).max(2.5);
            let font = egui_font_id_for_style(
                &segment.style.font_family,
                segment.style.bold,
                segment.style.italic,
                font_px,
                &session.font_defs,
            );
            let color = parse_color32(&segment.style.color, 1.0)
                .unwrap_or_else(|| Color32::from_rgb(24, 24, 27));
            let galley = painter.layout_no_wrap(segment.text.clone(), font, Color32::PLACEHOLDER);
            let underline = segment.style.underline.then(|| {
                (
                    baseline + font_px * 0.12,
                    (segment.width as f32 * px_per_mm).max(2.0),
                    (font_px * 0.06).max(0.8),
                )
            });
            story.text.push(PreparedText {
                pos: Vec2::new(segment.x as f32 * px_per_mm, baseline - font_px * 0.88),
                galley,
                color,
                underline,
            });
        }
        if story.next_segment != line.segments.len() {
            break;
        }
        story.next_line += 1;
        story.next_segment = 0;
    }
    let pending = story.next_line < story.comp.lines.len();
    let clipped = painter.with_clip_rect(visible);
    for segment in &story.text {
        let pos = tl + segment.pos;
        if !Rect::from_min_size(pos, segment.galley.size())
            .expand(2.0)
            .intersects(visible)
        {
            continue;
        }
        let color = segment
            .color
            .gamma_multiply(t.opacity.clamp(0.0, 1.0) as f32);
        clipped.galley(pos, Arc::clone(&segment.galley), color);
        if let Some((y, width, stroke)) = segment.underline {
            clipped.line_segment(
                [
                    Pos2::new(pos.x, tl.y + y),
                    Pos2::new(pos.x + width, tl.y + y),
                ],
                Stroke::new(stroke, color),
            );
        }
    }

    if story.comp.overset {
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
}

fn paint_selection_and_guides(
    painter: &Painter,
    spread: &Spread,
    session: &StudioSession,
    mm_to_pos: &dyn Fn(f64, f64) -> Pos2,
    geom: &SpreadGeometry,
) {
    for sel_id in &session.selected_ids {
        if let Some(el) = spread.elements.iter().find(|e| e.id() == sel_id) {
            let x = el.x() + page_offset_mm(spread, session.state.settings.width_mm, el.page_id());
            let srect = Rect::from_min_max(
                mm_to_pos(x, el.y()),
                mm_to_pos(x + el.width(), el.y() + el.height()),
            );
            painter.rect_stroke(
                srect,
                CornerRadius::ZERO,
                Stroke::new(1.5, ACCENT_CYAN),
                StrokeKind::Outside,
            );
            for handle in ResizeHandle::ALL {
                let hrect = Rect::from_center_size(handle.pos(srect), Vec2::splat(6.5));
                painter.rect_filled(hrect, CornerRadius::same(1), Color32::WHITE);
                painter.rect_stroke(
                    hrect,
                    CornerRadius::same(1),
                    Stroke::new(1.2, ACCENT_CYAN),
                    StrokeKind::Outside,
                );
            }
        }
    }

    paint_snap_guides(painter, &session.active_guides, mm_to_pos, geom);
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

const RULER_WIDTH: f32 = 42.0;
const RULER_HEIGHT: f32 = 24.0;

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

fn paint_cached_rulers(
    painter: &Painter,
    cache: &mut GpuRenderCache,
    canvas: Rect,
    origin: Pos2,
    scale: f32,
    font_generation: u64,
) {
    let theme = painter.ctx().global_style();
    let colors = &theme.visuals;
    let ctx = painter.ctx();
    let view = RulerView {
        canvas,
        origin,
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
        let layer = egui::LayerId::new(egui::Order::Background, egui::Id::unique("recto_rulers"));
        let recorder = Painter::new(ctx.clone(), layer, canvas);
        paint_rulers(&recorder, &view);
        let meshes = record_canvas_meshes(ctx, layer, view.pixels_per_point);
        cache.ruler_meshes = Some(RulerMeshes {
            view,
            atlas_size: ctx.fonts(|fonts| fonts.font_image_size()),
            meshes,
        });
    }
    if let Some(cached) = &cache.ruler_meshes {
        paint_cached_meshes(painter, canvas, &cached.meshes, Vec2::ZERO);
    }
}

fn paint_rulers(painter: &Painter, view: &RulerView) {
    let RulerView {
        canvas,
        origin,
        scale,
        border,
        colors: [panel, badge_fill, label_color, faint, accent],
        ..
    } = *view;
    let corner = canvas_content_rect(canvas).min;
    let horizontal = Rect::from_min_max(
        Pos2::new(corner.x, canvas.top()),
        Pos2::new(canvas.right(), corner.y),
    );
    let vertical = Rect::from_min_max(
        Pos2::new(canvas.left(), corner.y),
        Pos2::new(corner.x, canvas.bottom()),
    );
    let major = ruler_spacing(scale);
    let decimals = (-major.log10().floor()).clamp(0.0, 6.0) as usize;

    for (axis, bounds) in [(0, horizontal), (1, vertical)] {
        painter.rect_filled(bounds, 0, panel);
        if !bounds.is_positive() || !scale.is_finite() || scale <= 0.0 {
            continue;
        }
        let ruler = painter.with_clip_rect(bounds);
        let divisions = 5;
        let step = major / f64::from(divisions);
        let start = f64::from((bounds.min[axis] - origin[axis]) / scale);
        let end = f64::from((bounds.max[axis] - origin[axis]) / scale);
        for index in (start / step).ceil() as i64..=(end / step).floor() as i64 {
            let mm = index as f64 * step;
            let position = origin[axis] + mm as f32 * scale;
            let labeled = index.rem_euclid(i64::from(divisions)) == 0;
            let tick = if index == 0 {
                10.0
            } else if labeled {
                7.0
            } else {
                4.0
            };
            let (from, to, label_pos, align) = if axis == 0 {
                (
                    Pos2::new(position, bounds.bottom() - tick),
                    Pos2::new(position, bounds.bottom()),
                    Pos2::new(position, bounds.top() + 3.0),
                    Align2::CENTER_TOP,
                )
            } else {
                (
                    Pos2::new(bounds.right() - tick, position),
                    Pos2::new(bounds.right(), position),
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
            ruler.line_segment([from, to], Stroke::new(1.0, color));
            if labeled {
                let value = if mm == 0.0 { 0.0 } else { mm };
                let label = ruler.layout_no_wrap(
                    format!("{value:.decimals$}"),
                    FontId::monospace(10.0),
                    color,
                );
                let label_rect = align.anchor_size(label_pos, label.size());
                if bounds.contains_rect(label_rect) {
                    ruler.galley(label_rect.min, label, color);
                }
            }
        }

        if axis == 0 {
            painter.hline(bounds.x_range(), bounds.bottom(), border);
        } else {
            painter.vline(bounds.right(), bounds.y_range(), border);
        }
    }
    let badge = Rect::from_min_max(canvas.min, corner);
    painter.rect_filled(badge, 0, badge_fill);
    painter.text(
        badge.center(),
        Align2::CENTER_CENTER,
        "mm",
        FontId::monospace(10.0),
        faint,
    );
}

fn paint_ruler_cursor(painter: &Painter, canvas_rect: Rect, mouse_pos: Option<Pos2>) {
    if let Some(mp) = mouse_pos {
        let content = canvas_content_rect(canvas_rect);
        if content.contains(mp) {
            painter.line_segment(
                [
                    Pos2::new(mp.x, canvas_rect.min.y),
                    Pos2::new(mp.x, canvas_rect.min.y + RULER_HEIGHT),
                ],
                Stroke::new(1.2, ACCENT_CYAN),
            );
            painter.line_segment(
                [
                    Pos2::new(canvas_rect.min.x, mp.y),
                    Pos2::new(canvas_rect.min.x + RULER_WIDTH, mp.y),
                ],
                Stroke::new(1.2, ACCENT_CYAN),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
