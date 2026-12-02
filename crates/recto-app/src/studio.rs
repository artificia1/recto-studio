use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use arboard::Clipboard;
use recto_core::appearance::{Appearance, PasteboardTone, Theme};
use recto_core::book::{
    assemble_book, calculate_cover_spine_metrics, read_book_archive, BindingType, CoverSpineConfig,
    PaperStockPreset, RectoBook,
};
use recto_core::collab::CollaborativeDocument;
use recto_core::data_merge::{
    generate_repeater_spreads, parse_dataset, substitute_element_tokens, substitute_tokens,
};
use recto_core::export::imposition::{plan_imposition, ImpositionPlan};
use recto_core::model::defaults::initial_editorial_state;
use recto_core::model::history::StateHistory;
use recto_core::model::types::{
    BezierNode, CanvasElement, DocumentSettings, EquationSource, FontAsset, ImageElement, Page,
    PagePreset, PreflightIssue, ProjectState, ShapeElement, Spread, TableCell, TableElement,
    TextElement, VectorPathElement,
};
use recto_core::model::validation::{parse_project, validate_project_value};
use recto_core::persistence::{
    create_project_archive, persist_file, persist_file_with, read_project_archive, RecoveryJournal,
};
use recto_core::preflight::{run_editor_preflight, run_frame_preflight, run_spread_preflight};
use recto_core::references::publication_headings;
use recto_core::scripting::run_user_script;
use recto_core::story::{edit_story, plain_story, story_text};
use recto_core::templates::{create_template_spread, TEMPLATES};
use recto_core::translation::{
    apply_xliff_exchange, translation_catalog, write_translation_exchange,
};
use recto_export::epub::{generate_epub_bytes, EpubExportOptions};
use recto_export::flipbook::generate_flipbook_html;
use recto_export::idml_export::{export_document_to_idml_bytes, export_idml_validation_kit_bytes};
use recto_export::package::write_print_package_zip;
use recto_export::pdf_export::{export_document_to_pdf_bytes, PdfExportOptions};
use recto_importers::idml::parse_idml_package;
use recto_importers::indd::parse_indd_to_project_state;
use recto_importers::manuscript::{
    parse_docx_content, parse_markdown_content, parse_xml_manuscript,
};
use recto_importers::psd::parse_psd_file;
use recto_importers::scribus::parse_scribus_document;
use recto_layout::barcodes::{generate_ean13_svg, generate_qr_svg};
use recto_layout::equations::render_equation;
use recto_layout::fonts::FontManager;

use crate::canvas::{
    element_is_selectable, render_spread_pdf_proof_rgba, render_studio_canvas_png,
};
use crate::font_bridge::{build_egui_font_definitions, load_system_fonts, SystemFontBlobs};
use crate::snap::{SnapGuide, SnapTargets};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolMode {
    Select,
    DirectSelect,
    Text,
    Rectangle,
    Ellipse,
    Line,
    Pen,
    Table,
    Image,
    Equation,
    Barcode,
    Eyedropper,
    Measure,
    Hand,
    Zoom,
}

impl ToolMode {
    pub const ALL: [ToolMode; 15] = [
        ToolMode::Select,
        ToolMode::DirectSelect,
        ToolMode::Text,
        ToolMode::Rectangle,
        ToolMode::Ellipse,
        ToolMode::Line,
        ToolMode::Pen,
        ToolMode::Table,
        ToolMode::Image,
        ToolMode::Equation,
        ToolMode::Barcode,
        ToolMode::Eyedropper,
        ToolMode::Measure,
        ToolMode::Hand,
        ToolMode::Zoom,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Select => "Select (V)",
            Self::DirectSelect => "Node (A)",
            Self::Text => "Text (T)",
            Self::Rectangle => "Rect (R)",
            Self::Ellipse => "Ellipse (O)",
            Self::Line => "Line (L)",
            Self::Pen => "Pen (P)",
            Self::Table => "Table",
            Self::Image => "Image",
            Self::Equation => "Eq (∑)",
            Self::Barcode => "Code",
            Self::Eyedropper => "Sample (I)",
            Self::Measure => "Measure",
            Self::Hand => "Pan (H)",
            Self::Zoom => "Zoom (Z)",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RightTab {
    Properties,
    Pages,
    Layers,
    Styles,
    Swatches,
    Preflight,
    Book,
    DataMerge,
    Translation,
    References,
    Scripts,
    Collab,
    Accessibility,
    Proof,
    Links,
    Setup,
}

impl RightTab {
    pub const ALL: [RightTab; 16] = [
        Self::Properties,
        Self::Pages,
        Self::Layers,
        Self::Styles,
        Self::Swatches,
        Self::Preflight,
        Self::Book,
        Self::DataMerge,
        Self::Translation,
        Self::References,
        Self::Scripts,
        Self::Collab,
        Self::Accessibility,
        Self::Proof,
        Self::Links,
        Self::Setup,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Properties => "Properties",
            Self::Pages => "Pages",
            Self::Layers => "Layers",
            Self::Styles => "Styles",
            Self::Swatches => "Swatches",
            Self::Preflight => "Preflight",
            Self::Book => "Book",
            Self::DataMerge => "Merge",
            Self::Translation => "Translate",
            Self::References => "Refs",
            Self::Scripts => "Scripts",
            Self::Collab => "Collab",
            Self::Accessibility => "PDF/UA",
            Self::Proof => "Proof",
            Self::Links => "Links",
            Self::Setup => "Setup",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModalDialog {
    FindChange,
    QuickApply,
    NewProject,
    StoryEditor,
    CoverSpine,
    BookletImposition,
    EquationEditor,
    BarcodeQr,
    Appearance,
    Recovery,
}

#[derive(Clone)]
pub(crate) struct StudioSnapshot {
    metadata: ProjectState,
    spreads: Vec<Arc<Spread>>,
}

pub(crate) struct PreparedPublication {
    state: ProjectState,
    initial_snapshot: StudioSnapshot,
    next_id: u64,
    preflight_issues: Vec<PreflightIssue>,
    preflight_errors: usize,
    fonts: Option<PreparedFonts>,
}

struct PreparedFonts {
    manager: Arc<FontManager>,
    definitions: egui::FontDefinitions,
}

impl PreparedPublication {
    pub(crate) fn new(mut state: ProjectState) -> Self {
        let next_id = next_document_id(&state);
        let preflight_issues = run_editor_preflight(&state);
        let preflight_errors = count_preflight_errors(&preflight_issues);
        let initial_snapshot = StudioSnapshot::capture(&mut state, None, None);
        Self {
            state,
            initial_snapshot,
            next_id,
            preflight_issues,
            preflight_errors,
            fonts: None,
        }
    }

    pub(crate) fn prepare_fonts(&mut self, current: &FontManager, system: &SystemFontBlobs) {
        let manager = Arc::new(current.snapshot());
        let definitions = prepare_editor_fonts(&self.state, system, &manager);
        self.fonts = Some(PreparedFonts {
            manager,
            definitions,
        });
    }
}

fn prepare_editor_fonts(
    state: &ProjectState,
    system: &SystemFontBlobs,
    manager: &FontManager,
) -> egui::FontDefinitions {
    let embedded = state.embedded_fonts.as_deref().unwrap_or_default();
    manager.restore_fonts(embedded);
    build_egui_font_definitions(system, embedded, manager)
}

pub(crate) enum PublicationExport {
    Pdf(PdfExportOptions),
    SpreadPng {
        dpi: f64,
        pasteboard: &'static str,
        show_guides: bool,
    },
    Epub {
        fixed_layout: bool,
    },
    Flipbook,
    Idml,
    IdmlValidationKit,
    PrintPackage,
}

impl PublicationExport {
    pub(crate) fn label(&self) -> &'static str {
        match self {
            Self::Pdf(_) => "PDF",
            Self::SpreadPng { .. } => "spread PNG",
            Self::Epub { .. } => "EPUB",
            Self::Flipbook => "HTML5 flipbook",
            Self::Idml => "IDML",
            Self::IdmlValidationKit => "InDesign validation kit",
            Self::PrintPackage => "print package ZIP",
        }
    }
}

impl StudioSnapshot {
    pub(crate) fn write_export(
        self,
        path: &Path,
        export: PublicationExport,
        fonts: &FontManager,
    ) -> Result<String, String> {
        let label = export.label();
        if matches!(export, PublicationExport::PrintPackage) {
            let state = self.into_project();
            persist_file_with(path, None, |file| {
                write_print_package_zip(&state, fonts, file)
            })?;
            return Ok(format!("Exported {label} to {}.", path.display()));
        }
        let (bytes, pages) = match export {
            PublicationExport::Pdf(options) => {
                let pdf = recto_export::pdf_export::export_document_to_pdf_from_spreads(
                    &self.metadata,
                    &self.spreads,
                    &options,
                    fonts,
                )?;
                (pdf.bytes, Some(pdf.page_count))
            }
            PublicationExport::SpreadPng {
                dpi,
                pasteboard,
                show_guides,
            } => {
                let index = self.metadata.active_spread_index;
                let spread = self
                    .spreads
                    .get(index)
                    .ok_or_else(|| format!("Spread index {index} out of range"))?;
                let (_, _, png) = crate::canvas::render_studio_spread_png(
                    &self.metadata,
                    spread,
                    fonts,
                    dpi,
                    pasteboard,
                    show_guides,
                )?;
                (png, None)
            }
            export => {
                let state = self.into_project();
                let bytes = match export {
                    PublicationExport::Epub { fixed_layout } => generate_epub_bytes(
                        &state,
                        &EpubExportOptions {
                            fixed_layout,
                            strict: false,
                        },
                        fonts,
                    )?,
                    PublicationExport::Flipbook => generate_flipbook_html(&state).into_bytes(),
                    PublicationExport::Idml => export_document_to_idml_bytes(&state)?,
                    PublicationExport::IdmlValidationKit => {
                        export_idml_validation_kit_bytes(&state)?
                    }
                    PublicationExport::Pdf(_)
                    | PublicationExport::SpreadPng { .. }
                    | PublicationExport::PrintPackage => unreachable!("handled before conversion"),
                };
                (bytes, None)
            }
        };
        persist_file(path, &bytes, None)?;
        let detail = pages.map_or_else(
            || format!("{} bytes", bytes.len()),
            |count| format!("{count} pages"),
        );
        Ok(format!(
            "Exported {label} ({detail}) to {}.",
            path.display()
        ))
    }
    pub(crate) fn write_to(self, path: &Path) -> Result<u64, String> {
        write_project(&self.into_project(), path)
    }

    fn into_project(self) -> ProjectState {
        let mut state = self.metadata;
        state.spreads = self.spreads.into_iter().map(Arc::unwrap_or_clone).collect();
        state
    }

    pub(crate) fn render_proof(
        &self,
        spread: usize,
        fonts: &FontManager,
        scale: f32,
    ) -> Result<(u32, u32, Vec<u8>), String> {
        crate::canvas::render_spread_pdf_proof_from_spreads(
            &self.metadata,
            &self.spreads,
            spread,
            fonts,
            scale,
        )
    }
    fn capture(
        state: &mut ProjectState,
        previous: Option<&Self>,
        edited_spread: Option<usize>,
    ) -> Self {
        let spreads = std::mem::take(&mut state.spreads);
        let metadata = state.clone();
        let previous = previous.filter(|snapshot| snapshot.spreads.len() == spreads.len());
        let spreads_in_history = spreads
            .iter()
            .enumerate()
            .map(|(index, spread)| {
                if let Some(old) = previous.and_then(|snapshot| snapshot.spreads.get(index)) {
                    if edited_spread.is_some_and(|edited| index != edited) || old.as_ref() == spread
                    {
                        return Arc::clone(old);
                    }
                }
                Arc::new(spread.clone())
            })
            .collect();
        state.spreads = spreads;
        Self {
            metadata,
            spreads: spreads_in_history,
        }
    }

    fn restore(self, live: &mut ProjectState) -> Vec<usize> {
        let mut previous = std::mem::take(&mut live.spreads).into_iter();
        let mut changed = Vec::new();
        let mut state = self.metadata;
        state.spreads = self
            .spreads
            .into_iter()
            .enumerate()
            .map(|(index, target)| match previous.next() {
                Some(spread) if spread == *target => spread,
                _ => {
                    changed.push(index);
                    Arc::unwrap_or_clone(target)
                }
            })
            .collect();
        *live = state;
        changed
    }
}

fn count_preflight_errors(issues: &[PreflightIssue]) -> usize {
    issues
        .iter()
        .filter(|issue| issue.severity == "error")
        .count()
}

fn next_document_id(state: &ProjectState) -> u64 {
    let spread_ids = state.spreads.iter().flat_map(|spread| {
        std::iter::once(spread.id.as_str())
            .chain(spread.pages.iter().map(|page| page.id.as_str()))
            .chain(spread.elements.iter().map(CanvasElement::id))
    });
    let master_ids = state.master_spreads.iter().flat_map(|spread| {
        std::iter::once(spread.id.as_str())
            .chain(spread.pages.iter().map(|page| page.id.as_str()))
            .chain(spread.elements.iter().map(CanvasElement::id))
    });
    spread_ids
        .chain(master_ids)
        .filter_map(|id| id.rsplit_once('-')?.1.parse::<u32>().ok())
        .max()
        .map_or(1, |n| u64::from(n) + 1)
}

fn write_project(state: &ProjectState, path: &Path) -> Result<u64, String> {
    let is_archive = path
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("rectoarchive"));
    if is_archive {
        let bytes = create_project_archive(state)?;
        persist_file(path, &bytes, None)?;
        return Ok(bytes.len() as u64);
    }
    let mut length = 0;
    persist_file_with(path, None, |file| {
        use std::io::Write;
        let mut output = std::io::BufWriter::with_capacity(128 * 1024, file);
        serde_json::to_writer_pretty(&mut output, state).map_err(|error| error.to_string())?;
        output.flush().map_err(|error| error.to_string())?;
        length = output
            .get_ref()
            .metadata()
            .map_err(|error| error.to_string())?
            .len();
        Ok(())
    })?;
    Ok(length)
}

struct LoadedImageSource {
    src: String,
    width: Option<f64>,
    height: Option<f64>,
    file_size: u64,
    format: String,
}

pub(crate) struct LinkedTextEdit {
    frames: Vec<LinkedFrameUpdate>,
    thread: Vec<(usize, usize)>,
    element_id: String,
}

impl LinkedTextEdit {
    pub(crate) fn still_matches(&self, original: &ProjectState, live: &ProjectState) -> bool {
        original.paragraph_styles == live.paragraph_styles
            && original.character_styles == live.character_styles
            && self.thread.iter().all(|&(spread, element)| {
                let previous = &original.spreads[spread];
                live.spreads.get(spread).is_some_and(|current| {
                    current.id == previous.id
                        && (current.elements.as_ptr() == previous.elements.as_ptr()
                            || current.elements.get(element) == previous.elements.get(element))
                })
            })
    }
}

struct LinkedFrameUpdate {
    spread: usize,
    element: usize,
    range: std::ops::Range<usize>,
    text: String,
    slice: recto_core::model::types::StoryContent,
    source: Option<(String, recto_core::model::types::StoryContent)>,
}

pub struct StudioSession {
    pub state: ProjectState,
    history: StateHistory<StudioSnapshot>,
    pub fonts: Arc<FontManager>,
    pub system_fonts: SystemFontBlobs,
    pub font_defs: egui::FontDefinitions,
    pub fonts_dirty: bool,
    pub theme_dirty: bool,
    pub fill_color_swatch: String,
    pub stroke_color_swatch: String,
    pub appearance: Appearance,
    pub current_file: Option<PathBuf>,
    pub dirty: bool,
    pub tool: ToolMode,
    pub right_tab: RightTab,
    pub modal: Option<ModalDialog>,
    pub selected_ids: Vec<String>,
    snap_targets: Option<(u64, usize, SnapTargets)>,
    pub active_guides: Vec<SnapGuide>,
    pub show_guides: bool,
    pub pdf_proof_mode: bool,
    pub zoom: f32,
    pub pan_px: [f32; 2],
    preflight_issues: Vec<PreflightIssue>,
    preflight_errors: usize,
    pub status_message: String,
    pub canvas_revision: u64,
    pub(crate) document_generation: u64,
    pub(crate) layout_revision: u64,
    pub(crate) preserved_spread_layout: Option<(u64, usize)>,

    // Interactive dialog / panel buffers
    pub find_query: String,
    pub replace_text: String,
    pub find_case_sensitive: bool,
    pub quick_apply_filter: String,
    pub new_title: String,
    pub new_preset: PagePreset,
    pub new_facing: bool,
    pub equation_latex: String,
    pub barcode_value: String,
    pub barcode_is_qr: bool,
    pub script_source: String,
    pub script_logs: Vec<String>,
    pub dataset_raw: String,
    pub dataset_records: Vec<BTreeMap<String, String>>,
    pub dataset_row: usize,
    pub xliff_target_lang: String,
    pub book_manifest: Option<RectoBook>,
    pub imposition_sig: u32,
    pub imposition_mode: u32,
    pub imposition_plan: Option<ImpositionPlan>,
    pub cover_pages: u32,
    pub cover_caliper_mm: f64,
    pub cover_spine_mm: f64,
    pub collab_update_hex: String,
    pub recovery_dir: PathBuf,
    next_id_seq: u64,
}

impl Default for StudioSession {
    fn default() -> Self {
        Self::new(None)
    }
}

impl StudioSession {
    pub fn new(recovery_dir: Option<PathBuf>) -> Self {
        let mut state = initial_editorial_state();
        let fonts = Arc::new(FontManager::new());
        let system_fonts = load_system_fonts(&fonts);
        fonts.restore_fonts(state.embedded_fonts.as_deref().unwrap_or(&[]));
        let font_defs = build_egui_font_definitions(
            &system_fonts,
            state.embedded_fonts.as_deref().unwrap_or(&[]),
            &fonts,
        );
        let mut history = StateHistory::new(80);
        history.push(StudioSnapshot::capture(&mut state, None, None));
        let issues = run_editor_preflight(&state);
        let next_id_seq = next_document_id(&state);
        let rec_dir =
            recovery_dir.unwrap_or_else(|| std::env::temp_dir().join("recto-studio-recovery"));

        let mut session = Self {
            state,
            history,
            fonts,
            system_fonts,
            font_defs,
            fonts_dirty: true,
            theme_dirty: true,
            fill_color_swatch: "#e2e8f0".into(),
            stroke_color_swatch: "#0f172a".into(),
            appearance: Appearance::default(),
            current_file: None,
            dirty: false,
            tool: ToolMode::Select,
            right_tab: RightTab::Properties,
            modal: None,
            selected_ids: Vec::new(),
            active_guides: Vec::new(),
            snap_targets: None,
            show_guides: true,
            pdf_proof_mode: false,
            zoom: 1.0,
            pan_px: [0.0, 0.0],
            preflight_errors: count_preflight_errors(&issues),
            preflight_issues: issues,
            status_message: "Pure-Rust GPU Studio ready.".into(),
            canvas_revision: 1,
            document_generation: 0,
            layout_revision: 1,
            preserved_spread_layout: None,
            find_query: String::new(),
            replace_text: String::new(),
            find_case_sensitive: false,
            quick_apply_filter: String::new(),
            new_title: "Untitled Publication".into(),
            new_preset: PagePreset::BookTrade6x9,
            new_facing: true,
            equation_latex: r"\int_{0}^{\infty} e^{-x^2}\,dx = \frac{\sqrt{\pi}}{2}".into(),
            barcode_value: "9780143127550".into(),
            barcode_is_qr: false,
            script_source: "const doc = getState();\nlet count = 0;\nfor (const sp of doc.spreads) { count++; }\nlog(\"spreads:\", count);".into(),
            script_logs: Vec::new(),
            dataset_raw: "name,city\nElena Vance,Lisbon\nKenji Sato,Kyoto\n".into(),
            dataset_records: Vec::new(),
            dataset_row: 0,
            xliff_target_lang: "fr-FR".into(),
            book_manifest: None,
            imposition_sig: 8,
            imposition_mode: 2,
            imposition_plan: plan_imposition(8, 2, 8),
            cover_pages: 200,
            cover_caliper_mm: 0.1,
            cover_spine_mm: 10.0,
            collab_update_hex: String::new(),
            recovery_dir: rec_dir,
            next_id_seq,
        };
        if let Some(sp) = session.state.spreads.first() {
            if let Some(el) = sp.elements.first() {
                session.selected_ids.push(el.id().to_string());
            }
        }
        session
    }

    pub fn active_spread(&self) -> Option<&Spread> {
        self.state.spreads.get(self.state.active_spread_index)
    }

    pub fn active_spread_mut(&mut self) -> Option<&mut Spread> {
        let idx = self
            .state
            .active_spread_index
            .min(self.state.spreads.len().saturating_sub(1));
        self.state.spreads.get_mut(idx)
    }

    pub fn first_selected_id(&self) -> Option<&str> {
        self.selected_ids.first().map(String::as_str)
    }

    pub fn select_single(&mut self, id: Option<&str>) {
        self.snap_targets = None;
        self.selected_ids.clear();
        if let Some(s) = id {
            self.selected_ids.push(s.to_string());
        }
        self.state.selected_element_id = id.map(str::to_string);
        self.state.selected_element_ids = self.selected_ids.clone();
    }

    pub(crate) fn retain_selectable_frames(&mut self) {
        let active = self.state.spreads.get(self.state.active_spread_index);
        self.selected_ids.retain(|id| {
            active.is_some_and(|spread| {
                spread
                    .elements
                    .iter()
                    .any(|item| item.id() == id && element_is_selectable(item, &self.state.layers))
            })
        });
        self.state.selected_element_id = self.selected_ids.first().cloned();
        self.state
            .selected_element_ids
            .clone_from(&self.selected_ids);
        self.snap_targets = None;
        self.active_guides.clear();
    }

    pub(crate) fn invalidate_layout(&mut self) {
        self.canvas_revision += 1;
        self.layout_revision += 1;
    }

    pub fn commit_mutation(&mut self, msg: impl Into<String>) {
        self.record_document_change(msg);
        self.refresh_preflight();
    }

    fn record_document_change(&mut self, msg: impl Into<String>) {
        self.dirty = true;
        self.invalidate_layout();
        self.history.push(StudioSnapshot::capture(
            &mut self.state,
            self.history.current(),
            None,
        ));
        self.status_message = msg.into();
    }

    pub(crate) fn commit_layer_change(&mut self) {
        // Editor preflight checks physical frame data. Layer flags don't
        // affect those findings, so reuse both the findings and spread snapshots.
        self.canvas_revision += 1;
        self.commit_frame_metadata("Updated layer settings.");
    }

    pub(crate) fn commit_title_edit(&mut self) {
        self.dirty = true;
        self.canvas_revision += 1;
        // A title edit changes export metadata and running title tokens. All
        // spreads except the active one can still share their previous snapshot.
        let active = self.state.active_spread_index;
        self.history.push(StudioSnapshot::capture(
            &mut self.state,
            self.history.current(),
            Some(active),
        ));
        self.status_message = "Renamed publication.".into();
    }

    pub fn commit_active_spread(&mut self, msg: impl Into<String>) {
        self.layout_revision += 1;
        self.record_frame_change(msg);
        self.refresh_active_spread_preflight();
    }

    pub(crate) fn commit_frame_typography(&mut self, msg: impl Into<String>) {
        self.layout_revision += 1;
        self.commit_frame_geometry(msg);
    }

    pub(crate) fn commit_frame_geometry(&mut self, msg: impl Into<String>) {
        self.record_frame_change(msg);
        if let Some(id) = self.first_selected_id().map(str::to_owned) {
            self.refresh_frame_preflight(&id);
        } else {
            self.refresh_active_spread_preflight();
        }
    }

    fn refresh_frame_preflight(&mut self, frame_id: &str) {
        let index = self.state.active_spread_index;
        let Some(spread) = self.active_spread() else {
            self.refresh_active_spread_preflight();
            return;
        };
        let Some((frame_index, frame)) = spread
            .elements
            .iter()
            .enumerate()
            .find(|(_, element)| element.id() == frame_id)
        else {
            self.refresh_active_spread_preflight();
            return;
        };
        let replacement = run_frame_preflight(&self.state.settings, spread, index, frame);
        let spread_range = self.preflight_range(index);
        let issues = &self.preflight_issues[spread_range.clone()];
        let range = if let Some(first) = issues
            .iter()
            .position(|issue| issue.element_id.as_deref() == Some(frame_id))
        {
            let count = issues[first..]
                .iter()
                .take_while(|issue| issue.element_id.as_deref() == Some(frame_id))
                .count();
            let first = spread_range.start + first;
            first..first + count
        } else if replacement.is_empty() {
            return;
        } else {
            // A newly reported frame goes before the next affected frame,
            // preserving the order of a full spread preflight.
            let following: std::collections::HashSet<_> = spread
                .elements
                .iter()
                .skip(frame_index + 1)
                .map(CanvasElement::id)
                .collect();
            let first = spread_range.start
                + issues
                    .iter()
                    .position(|issue| {
                        issue
                            .element_id
                            .as_deref()
                            .is_some_and(|id| following.contains(id))
                    })
                    .unwrap_or(issues.len());
            first..first
        };
        self.replace_preflight_issues(range, replacement);
    }

    fn refresh_active_spread_preflight(&mut self) {
        let index = self.state.active_spread_index;
        let range = self.preflight_range(index);
        let replacement = run_spread_preflight(&self.state, index);
        self.replace_preflight_issues(range, replacement);
    }

    fn replace_preflight_issues(
        &mut self,
        range: std::ops::Range<usize>,
        replacement: Vec<PreflightIssue>,
    ) {
        self.preflight_errors -= count_preflight_errors(&self.preflight_issues[range.clone()]);
        self.preflight_errors += count_preflight_errors(&replacement);
        self.preflight_issues.splice(range, replacement);
    }

    fn refresh_preflight(&mut self) {
        self.preflight_issues = run_editor_preflight(&self.state);
        self.preflight_errors = count_preflight_errors(&self.preflight_issues);
    }

    pub fn preflight_issues(&self) -> &[PreflightIssue] {
        &self.preflight_issues
    }

    pub(crate) fn preflight_error_count(&self) -> usize {
        self.preflight_errors
    }

    fn preflight_range(&self, spread_index: usize) -> std::ops::Range<usize> {
        // Full preflight emits issues in spread order and incremental edits
        // replace only the issue range belonging to the edited spread.
        let start = self
            .preflight_issues
            .partition_point(|issue| issue.spread_index < spread_index);
        let end = start
            + self.preflight_issues[start..]
                .partition_point(|issue| issue.spread_index == spread_index);
        start..end
    }

    pub(crate) fn selected_spread_preflight(&self) -> &[PreflightIssue] {
        &self.preflight_issues[self.preflight_range(self.state.active_spread_index)]
    }

    pub(crate) fn commit_frame_move(&mut self, msg: impl Into<String>) {
        // Image bleed depends on position. The editor's text and ink checks do not.
        let moved_image = self.first_selected_id().is_some_and(|id| {
            self.active_spread().is_some_and(|spread| {
                spread
                    .elements
                    .iter()
                    .any(|element| element.id() == id && matches!(element, CanvasElement::Image(_)))
            })
        });
        if moved_image {
            self.commit_frame_geometry(msg);
        } else {
            self.record_frame_change(msg);
        }
    }

    fn record_frame_change(&mut self, msg: impl Into<String>) {
        self.canvas_revision += 1;
        self.commit_frame_metadata(msg);
    }

    pub(crate) fn commit_frame_metadata(&mut self, msg: impl Into<String>) {
        self.dirty = true;
        let index = self.state.active_spread_index;
        self.history.push(StudioSnapshot::capture(
            &mut self.state,
            self.history.current(),
            Some(index),
        ));
        self.status_message = msg.into();
    }

    fn load_image_source_info(path: &Path) -> Result<LoadedImageSource, String> {
        let extension = path
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let file_size = std::fs::metadata(path)
            .map_err(|error| error.to_string())?
            .len();

        if extension == "psd" {
            let bytes = std::fs::read(path).map_err(|error| error.to_string())?;
            let parsed = parse_psd_file(&bytes)?;
            if parsed.width == 0 || parsed.height == 0 {
                return Err("The Photoshop file has empty dimensions.".into());
            }
            let src = if parsed.composite_rgba.is_empty() {
                return Err(format!(
                    "Photoshop {} mode ({}×{}) has no RGB composite image preview.",
                    parsed.color_mode, parsed.width, parsed.height
                ));
            } else {
                let png = recto_layout::color::encode_rgba_png(
                    parsed.width,
                    parsed.height,
                    &parsed.composite_rgba,
                )?;
                format!(
                    "data:image/png;base64,{}",
                    recto_layout::fonts::encode_base64(&png)
                )
            };
            return Ok(LoadedImageSource {
                src,
                width: Some(f64::from(parsed.width)),
                height: Some(f64::from(parsed.height)),
                file_size,
                format: extension,
            });
        }

        let (width, height) = if extension == "svg" {
            (None, None)
        } else {
            let (width, height) = image::image_dimensions(path)
                .map_err(|error| format!("Unable to read image: {error}"))?;
            (Some(f64::from(width)), Some(f64::from(height)))
        };
        let src = path.canonicalize().map_err(|error| error.to_string())?;
        let src = src
            .to_str()
            .ok_or("The image path must be valid Unicode.")?
            .to_owned();
        Ok(LoadedImageSource {
            src,
            width,
            height,
            file_size,
            format: extension,
        })
    }

    pub fn relink_active_image(&mut self, id: &str, path: &Path) -> Result<(), String> {
        let loaded = Self::load_image_source_info(path)?;
        let Some(CanvasElement::Image(image)) = self.active_spread_mut().and_then(|spread| {
            spread
                .elements
                .iter_mut()
                .find(|element| element.id() == id)
        }) else {
            return Err("Select an image frame to place artwork.".into());
        };
        image.src = loaded.src.into();
        image.proxy_src = None;
        image.asset_id = None;
        image.original_width = loaded.width;
        image.original_height = loaded.height;
        image.actual_dpi = None;
        image.file_size = Some(loaded.file_size);
        image.format = Some(loaded.format);
        self.commit_active_spread("Placed linked image.");
        Ok(())
    }

    pub fn place_image_path(&mut self, path: &Path) -> Result<String, String> {
        let loaded = Self::load_image_source_info(path)?;
        let page_id = self.active_page_id().ok_or("No active page")?;
        let id = self.alloc_id("image");
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("artwork")
            .to_string();
        let (w_mm, h_mm) = match (loaded.width, loaded.height) {
            (Some(px_w), Some(px_h)) if px_w > 0.0 && px_h > 0.0 => {
                let target_w = 90.0_f64.min((self.state.settings.width_mm - 24.0).max(24.0));
                let target_h = (target_w * (px_h / px_w))
                    .clamp(16.0, (self.state.settings.height_mm - 24.0).max(24.0));
                (target_w, target_h)
            }
            _ => (72.0, 54.0),
        };
        let x_mm = ((self.state.settings.width_mm - w_mm) * 0.5).max(8.0);
        let y_mm = ((self.state.settings.height_mm - h_mm) * 0.5).max(12.0);
        let el = CanvasElement::Image(Box::new(ImageElement {
            id: id.clone(),
            page_id,
            x: x_mm,
            y: y_mm,
            width: w_mm,
            height: h_mm,
            opacity: 1.0,
            z_index: 12,
            src: loaded.src.into(),
            fit_mode: "fit".into(),
            border_color: "transparent".into(),
            border_width_mm: 0.0,
            original_width: loaded.width,
            original_height: loaded.height,
            file_size: Some(loaded.file_size),
            format: Some(loaded.format),
            name: Some(name.clone()),
            ..Default::default()
        }));
        if let Some(sp) = self.active_spread_mut() {
            sp.elements.push(el);
        }
        self.select_single(Some(&id));
        self.commit_active_spread(format!("Placed artwork {name}."));
        Ok(id)
    }

    pub fn collaboration_snapshot(&self) -> Result<Vec<u8>, String> {
        CollaborativeDocument::new(&self.state)
            .map(|document| document.encode_full_state())
            .map_err(|error| error.to_string())
    }

    pub fn save_recovery_checkpoint(&self) -> Result<(), String> {
        let journal = RecoveryJournal::new(self.recovery_dir.clone())?;
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let fname = self
            .current_file
            .as_ref()
            .and_then(|p| p.file_name())
            .and_then(|s| s.to_str())
            .map(str::to_string);
        journal.save_checkpoint("active-studio", &self.state, ts, fname)
    }

    pub fn sync_fonts_after_state_load(&mut self) {
        self.font_defs = prepare_editor_fonts(&self.state, &self.system_fonts, &self.fonts);
        self.fonts_dirty = true;
    }

    pub fn undo(&mut self) -> bool {
        if let Some(prev) = self.history.undo() {
            self.restore_history(prev, "Undid last edit.");
            true
        } else {
            false
        }
    }

    pub fn redo(&mut self) -> bool {
        if let Some(next) = self.history.redo() {
            self.restore_history(next, "Redid edit.");
            true
        } else {
            false
        }
    }

    fn restore_history(&mut self, snapshot: StudioSnapshot, message: &str) {
        let fonts_changed = self.state.embedded_fonts != snapshot.metadata.embedded_fonts;
        let settings_changed = self.state.settings != snapshot.metadata.settings;
        let composition_changed = fonts_changed
            || self.state.settings.baseline_grid != snapshot.metadata.settings.baseline_grid
            || self.state.paragraph_styles != snapshot.metadata.paragraph_styles
            || self.state.character_styles != snapshot.metadata.character_styles
            || self.state.master_spreads != snapshot.metadata.master_spreads;
        let current_index = self.state.active_spread_index;
        let current_spread = self.active_spread().and_then(|active| {
            if snapshot
                .spreads
                .get(current_index)
                .is_some_and(|target| target.id == active.id)
            {
                Some(current_index)
            } else {
                snapshot
                    .spreads
                    .iter()
                    .position(|target| target.id == active.id)
            }
        });
        let changed = snapshot.restore(&mut self.state);
        let preserve_layout = !composition_changed
            && current_spread == Some(current_index)
            && changed.binary_search(&current_index).is_err();
        // History restores document content. Keep the viewport on the spread
        // the user was looking at, even if the edit changed its position.
        self.state.active_spread_index = current_spread
            .unwrap_or_else(|| current_index.min(self.state.spreads.len().saturating_sub(1)));
        if current_spread.is_none() {
            self.pan_px = [0.0; 2];
        }
        if fonts_changed {
            self.sync_fonts_after_state_load();
        }
        if settings_changed {
            self.refresh_preflight();
        } else {
            self.refresh_changed_spreads_preflight(&changed);
        }
        self.retain_selectable_frames();
        self.invalidate_layout();
        self.preserved_spread_layout =
            preserve_layout.then_some((self.layout_revision, current_index));
        self.dirty = true;
        self.status_message = message.into();
    }

    /// Refresh findings for sorted, distinct spread indices, including after
    /// history restores a document with fewer spreads.
    fn refresh_changed_spreads_preflight(&mut self, changed: &[usize]) {
        if changed.len() <= 1 {
            let removed = self
                .preflight_issues
                .partition_point(|issue| issue.spread_index < self.state.spreads.len());
            if removed < self.preflight_issues.len() {
                self.preflight_errors -= count_preflight_errors(&self.preflight_issues[removed..]);
                self.preflight_issues.truncate(removed);
            }
            if let Some(&index) = changed.first() {
                let range = self.preflight_range(index);
                let replacement = run_spread_preflight(&self.state, index);
                self.replace_preflight_issues(range, replacement);
            }
        } else {
            let spread_count = self.state.spreads.len();
            self.preflight_issues.retain(|issue| {
                issue.spread_index < spread_count
                    && changed.binary_search(&issue.spread_index).is_err()
            });
            self.preflight_issues.extend(
                changed
                    .iter()
                    .flat_map(|&index| run_spread_preflight(&self.state, index)),
            );
            self.preflight_issues
                .sort_by_key(|issue| issue.spread_index);
            self.preflight_errors = count_preflight_errors(&self.preflight_issues);
        }
    }

    pub fn replace_state(
        &mut self,
        next: ProjectState,
        path: Option<PathBuf>,
        msg: impl Into<String>,
    ) {
        self.replace_prepared_publication(PreparedPublication::new(next), path, msg);
    }

    pub(crate) fn replace_prepared_publication(
        &mut self,
        publication: PreparedPublication,
        path: Option<PathBuf>,
        msg: impl Into<String>,
    ) {
        self.document_generation += 1;
        self.state = publication.state;
        self.next_id_seq = self.next_id_seq.max(publication.next_id);
        if let Some(fonts) = publication.fonts {
            self.fonts = fonts.manager;
            self.font_defs = fonts.definitions;
            self.fonts_dirty = true;
        } else {
            self.sync_fonts_after_state_load();
        }
        self.history = StateHistory::new(80);
        self.history.push(publication.initial_snapshot);
        self.current_file = path;
        self.dirty = false;
        self.selected_ids.clear();
        if let Some(sp) = self.active_spread() {
            if let Some(el) = sp
                .elements
                .iter()
                .find(|el| element_is_selectable(el, &self.state.layers))
            {
                self.selected_ids.push(el.id().to_string());
            }
        }
        self.retain_selectable_frames();
        self.preflight_issues = publication.preflight_issues;
        self.preflight_errors = publication.preflight_errors;
        self.invalidate_layout();
        self.status_message = msg.into();
    }

    pub fn new_publication(&mut self, title: &str, preset: PagePreset, facing: bool) {
        let mut st = initial_editorial_state();
        let dim = recto_core::model::types::page_preset_dimension(&preset);
        st.settings.title = title.trim().to_string();
        st.settings.preset = preset;
        st.settings.width_mm = dim.width_mm;
        st.settings.height_mm = dim.height_mm;
        st.settings.facing_pages = facing;
        if !facing && !st.spreads.is_empty() {
            st.spreads[0].pages.truncate(1);
        }
        self.replace_state(st, None, format!("Created new publication “{title}”."));
    }

    pub fn insert_template_spread(&mut self, template_id: &str) -> Result<(), String> {
        let next_idx = self.state.spreads.len();
        let next_page = self
            .state
            .spreads
            .iter()
            .flat_map(|s| s.pages.iter().map(|p| p.page_number))
            .max()
            .unwrap_or(0)
            + 1;
        let sp = create_template_spread(template_id, next_idx, next_page)
            .ok_or_else(|| format!("Unknown template {template_id}"))?;
        self.state.spreads.push(sp);
        self.state.active_spread_index = next_idx;
        self.commit_mutation(format!("Added template spread ({template_id})."));
        Ok(())
    }

    pub(crate) fn read_project_path(path: &Path) -> Result<ProjectState, String> {
        if path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("rectoarchive"))
        {
            let bytes =
                std::fs::read(path).map_err(|error| format!("Failed reading project: {error}"))?;
            return read_project_archive(&bytes);
        }
        let file = std::fs::File::open(path)
            .map_err(|error| format!("Failed reading project: {error}"))?;
        let reader = std::io::BufReader::with_capacity(128 * 1024, file);
        let value = serde_json::from_reader(reader)
            .map_err(|error| format!("Invalid project JSON: {error}"))?;
        validate_project_value(value, &initial_editorial_state()).map_err(|error| error.to_string())
    }

    pub fn open_project_path(&mut self, path: &Path) -> Result<(), String> {
        let state = Self::read_project_path(path)?;
        self.replace_state(
            state,
            Some(path.to_path_buf()),
            format!("Opened {}.", path.display()),
        );
        Ok(())
    }

    pub fn save_project_path(&mut self, path: &Path) -> Result<(), String> {
        let length = write_project(&self.state, path)
            .map_err(|error| format!("Failed writing project: {error}"))?;
        self.current_file = Some(path.to_path_buf());
        self.dirty = false;
        self.status_message = format!("Saved {} ({length} bytes).", path.display());
        Ok(())
    }

    pub(crate) fn snapshot_for_editor_save(&mut self) -> StudioSnapshot {
        // Editor commands record changes outside the active spread before returning.
        // Capture the active spread explicitly because a drag can still be underway.
        let active = self.state.active_spread_index;
        StudioSnapshot::capture(&mut self.state, self.history.current(), Some(active))
    }

    pub(crate) fn snapshot_for_proof(&self) -> StudioSnapshot {
        self.history
            .current()
            .expect("editor history is initialized")
            .clone()
    }

    pub(crate) fn is_manuscript_path(path: &Path) -> bool {
        path.extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| {
                ["docx", "md", "markdown", "txt", "xml"]
                    .iter()
                    .any(|candidate| extension.eq_ignore_ascii_case(candidate))
            })
    }

    pub(crate) fn read_manuscript_path(
        path: &Path,
        settings: DocumentSettings,
        embedded_fonts: Option<Vec<FontAsset>>,
        fonts: &FontManager,
    ) -> Result<(ProjectState, String), String> {
        use std::io::Read;
        const LIMIT: u64 = 16 * 1024 * 1024;
        let ext = path
            .extension()
            .unwrap_or_default()
            .to_string_lossy()
            .to_ascii_lowercase();
        let fname = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("manuscript");
        let mut bytes = Vec::new();
        std::fs::File::open(path)
            .and_then(|input| input.take(LIMIT + 1).read_to_end(&mut bytes))
            .map_err(|error| format!("Failed reading input: {error}"))?;
        if bytes.len() as u64 > LIMIT {
            return Err("This import accepts files up to 16 MiB.".into());
        }
        let ingested = if ext == "docx" {
            parse_docx_content(&bytes)?
        } else {
            let source = std::str::from_utf8(&bytes)
                .map_err(|_| "Manuscript must be valid UTF-8.".to_string())?;
            match ext.as_str() {
                "xml" => parse_xml_manuscript(source)?,
                "txt" => {
                    let mut input = parse_markdown_content("");
                    input.content = plain_story(source, Some("style-body"));
                    input.word_count = source.split_whitespace().count();
                    input
                }
                _ => parse_markdown_content(source),
            }
        };
        let plain = story_text(&ingested.content);
        if plain.trim().is_empty() {
            return Err("The manuscript has no readable text.".into());
        }
        let mut book = initial_editorial_state();
        book.spreads.clear();
        book.master_spreads.clear();
        book.settings = settings;
        book.active_spread_index = 0;
        book.settings.facing_pages = false;
        book.settings.column_count = 1;
        book.settings.baseline_grid.enabled = false;
        book.settings.title = ingested
            .content
            .paragraphs
            .iter()
            .find(|para| {
                matches!(
                    para.style_id.as_deref(),
                    Some("style-chapter" | "style-title")
                )
            })
            .map(|para| {
                para.runs
                    .iter()
                    .map(|run| run.text.as_str())
                    .collect::<String>()
            })
            .filter(|title| !title.trim().is_empty())
            .unwrap_or_else(|| {
                path.file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned()
            });
        book.settings.footnotes = ingested
            .notes
            .into_iter()
            .enumerate()
            .map(|(index, note)| recto_core::model::types::Footnote {
                id: note.id,
                number: index as u32 + 1,
                text: note.text,
                kind: Some(note.kind),
                anchor_version: Some(1),
                element_id: Some("compiled-body-1".into()),
                page_id: Some("compiled-page-1".into()),
            })
            .collect();
        book.embedded_fonts = embedded_fonts;
        for style in &mut book.paragraph_styles {
            style.snap_to_baseline = false;
            style.drop_cap_lines = Some(0);
            style.keep_with_next = Some(matches!(
                style.id.as_str(),
                "style-title" | "style-chapter" | "style-subhead"
            ));
        }
        let font_family = book
            .paragraph_styles
            .iter()
            .find(|style| style.id == "style-body")
            .map(|style| style.font_family.as_str())
            .unwrap_or("Times")
            .to_owned();
        recto_layout::story_layout::paginate_manuscript(
            &mut book,
            &ingested.content,
            &font_family,
            fonts,
            500,
        )?;
        let pages = book.spreads.len();
        Ok((
            book,
            format!("Imported {fname} into {pages} editable pages."),
        ))
    }

    pub fn import_path(&mut self, path: &Path) -> Result<(), String> {
        if Self::is_manuscript_path(path) {
            let (book, message) = Self::read_manuscript_path(
                path,
                self.state.settings.clone(),
                self.state.embedded_fonts.clone(),
                &self.fonts,
            )?;
            self.replace_state(book, None, message);
            return Ok(());
        }
        let ext = path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let limit = match ext.as_str() {
            "pdf" => Some(128 * 1024 * 1024),
            _ => None,
        };
        if let Some(limit) = limit {
            let size = std::fs::metadata(path)
                .map_err(|error| format!("Failed reading input: {error}"))?
                .len();
            if size > limit {
                return Err(format!(
                    "This import accepts files up to {} MiB.",
                    limit / (1024 * 1024)
                ));
            }
        }
        let bytes = std::fs::read(path).map_err(|e| format!("Failed reading input: {e}"))?;
        let fname = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("import");
        match ext.as_str() {
            "idml" => {
                let st = parse_idml_package(&bytes)?;
                self.replace_state(st, None, format!("Imported IDML {fname}."));
            }
            "sla" | "gz" => {
                let rep = parse_scribus_document(&bytes, fname)?;
                self.replace_state(
                    rep.project,
                    None,
                    format!("Imported Scribus {fname} ({} items).", rep.imported),
                );
            }
            "indd" => {
                let st = parse_indd_to_project_state(&bytes, Some(fname))?;
                self.replace_state(st, None, format!("Recovered INDD text from {fname}."));
            }
            "pdf" => {
                let mut project = initial_editorial_state();
                project.spreads.clear();
                project.master_spreads.clear();
                project.settings.facing_pages = false;
                project.settings.preset = PagePreset::Custom;
                project.settings.title = path
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                project.active_spread_index = 0;
                let mut encoded_bytes = 0usize;
                recto_export::pdf_flatten::visit_pdf_page_previews(
                    bytes,
                    100,
                    |index, [w, h], width, height, rgba| {
                        use recto_layout::{color::encode_rgba_png, fonts::encode_base64};
                        let png = encode_rgba_png(width, height, rgba)?;
                        encoded_bytes += png.len().div_ceil(3) * 4;
                        if encoded_bytes > 40 * 1024 * 1024 {
                            return Err(
                                "PDF preview images exceed 40 MiB. Import a smaller section."
                                    .into(),
                            );
                        }
                        if index == 0 {
                            project.settings.width_mm = w;
                            project.settings.height_mm = h;
                            project.settings.bleed_mm = 0.0;
                        }
                        let scale =
                            (project.settings.width_mm / w).min(project.settings.height_mm / h);
                        let page_number = index as u32 + 1;
                        let page_id = format!("placed-pdf-page-{page_number}");
                        let image = ImageElement {
                            id: format!("placed-pdf-image-{page_number}"),
                            page_id: page_id.clone(),
                            opacity: 1.0,
                            width: w * scale,
                            height: h * scale,
                            x: (project.settings.width_mm - w * scale) * 0.5,
                            y: (project.settings.height_mm - h * scale) * 0.5,
                            src: format!("data:image/png;base64,{}", encode_base64(&png)).into(),
                            name: Some(format!("PDF page {page_number}")),
                            ..Default::default()
                        };
                        project.spreads.push(Spread {
                            id: format!("placed-pdf-spread-{page_number}"),
                            spread_index: index as i32,
                            master_spread_id: None,
                            detached_master_element_ids: None,
                            pages: vec![Page {
                                id: page_id,
                                page_number,
                                side: "single".into(),
                                section: None,
                            }],
                            elements: vec![CanvasElement::from(image)].into(),
                        });
                        Ok(())
                    },
                )?;
                let pages = project.spreads.len();
                self.replace_state(
                    project,
                    None,
                    format!("Placed {pages} pages from {fname} as images."),
                );
            }
            "rectobook" => {
                let count = self.open_book_archive_path(path)?;
                self.status_message = format!("Opened book archive {fname} ({count} chapters).");
            }
            "csv" | "tsv" => {
                self.import_dataset_path(path)?;
            }
            "xlf" | "xliff" => {
                let xml = std::str::from_utf8(&bytes)
                    .map_err(|_| "XLIFF file must be valid UTF-8.".to_string())?;
                self.import_xliff_string(xml)?;
            }
            "rectostyles" => {
                self.import_styles_path(path)?;
            }
            "rectolayout" => {
                self.import_spread_layout_path(path)?;
            }
            "png" | "jpg" | "jpeg" | "webp" | "tif" | "tiff" | "gif" | "bmp" | "svg" | "psd" => {
                self.place_image_path(path)?;
            }
            other => return Err(format!("Unsupported import format .{other}")),
        }
        Ok(())
    }

    pub fn import_dataset_path(&mut self, path: &Path) -> Result<usize, String> {
        let raw =
            std::fs::read_to_string(path).map_err(|e| format!("Failed reading dataset: {e}"))?;
        self.dataset_raw = raw;
        let count = self.parse_and_preview_merge()?;
        self.right_tab = RightTab::DataMerge;
        Ok(count)
    }

    pub(crate) fn pdf_preset(preset: &str) -> PdfExportOptions {
        match preset {
            "screen" | "proof" => PdfExportOptions {
                compress: true,
                ..Default::default()
            },
            "pdfx1a" => PdfExportOptions {
                press_standard: Some("pdfx1a-2003".into()),
                flatten_dpi: 300.0,
                include_bleed: true,
                compress: true,
                strict: true,
                ..Default::default()
            },
            "pdfx4" => PdfExportOptions {
                press_standard: Some("pdfx4".into()),
                include_bleed: true,
                compress: true,
                strict: true,
                ..Default::default()
            },
            "pdfua1" | "accessible" => PdfExportOptions {
                accessibility: Some("pdfua1".into()),
                tagged: true,
                compress: true,
                strict: true,
                ..Default::default()
            },
            _ => PdfExportOptions {
                compress: true,
                include_bleed: true,
                include_crop_marks: true,
                include_registration_marks: true,
                include_color_bars: true,
                ..Default::default()
            },
        }
    }

    pub fn export_pdf_path(&mut self, path: &Path, preset: &str) -> Result<usize, String> {
        let opts = Self::pdf_preset(preset);
        let pdf = export_document_to_pdf_bytes(&self.state, &opts, &self.fonts)?;
        std::fs::write(path, &pdf.bytes).map_err(|e| format!("Failed writing PDF: {e}"))?;
        self.status_message = format!(
            "Exported PDF ({} pages) to {}.",
            pdf.page_count,
            path.display()
        );
        Ok(pdf.page_count)
    }

    pub(crate) fn booklet_pdf_options(mode: &str) -> PdfExportOptions {
        PdfExportOptions {
            booklet: Some(mode.to_string()),
            include_bleed: true,
            include_crop_marks: true,
            include_registration_marks: true,
            compress: true,
            ..Default::default()
        }
    }

    pub fn export_booklet_pdf_path(&mut self, path: &Path, mode: &str) -> Result<usize, String> {
        let opts = Self::booklet_pdf_options(mode);
        let pdf = export_document_to_pdf_bytes(&self.state, &opts, &self.fonts)?;
        std::fs::write(path, &pdf.bytes).map_err(|e| format!("Failed writing booklet PDF: {e}"))?;
        self.status_message = format!(
            "Exported imposed {mode} booklet PDF ({} sheets) to {}.",
            pdf.page_count,
            path.display()
        );
        Ok(pdf.page_count)
    }

    pub fn export_cover_wrap_pdf_path(&mut self, path: &Path) -> Result<usize, String> {
        let metrics = calculate_cover_spine_metrics(&CoverSpineConfig {
            page_count: self.cover_pages.max(24),
            stock_preset: PaperStockPreset::Custom,
            custom_caliper_mm: Some(self.cover_caliper_mm.clamp(0.04, 0.40)),
            trim_width_mm: self.state.settings.width_mm,
            trim_height_mm: self.state.settings.height_mm,
            binding_type: BindingType::PaperbackPerfect,
            bleed_mm: Some(self.state.settings.bleed_mm.max(3.0)),
            french_flap_width_mm: None,
        });
        let mut cover_doc = initial_editorial_state();
        cover_doc.master_spreads.clear();
        cover_doc.settings.title = format!("{} — Wrap Cover", self.state.settings.title);
        cover_doc.settings.facing_pages = false;
        cover_doc.settings.preset = PagePreset::Custom;
        cover_doc.settings.width_mm = metrics.total_wrap_width_mm;
        cover_doc.settings.height_mm = metrics.total_wrap_height_mm;
        cover_doc.settings.bleed_mm = metrics.bleed_mm;
        let cover_page_id = "cover-wrap-page".to_string();
        let trim_w = self.state.settings.width_mm;
        let trim_h = self.state.settings.height_mm;
        let title_text = self.state.settings.title.clone();
        let front_el = CanvasElement::Text(Box::new(TextElement {
            id: "cover-front-title".into(),
            page_id: cover_page_id.clone(),
            x: metrics.front_cover_x + 12.0,
            y: metrics.bleed_mm + trim_h * 0.28,
            width: (trim_w - 24.0).max(20.0),
            height: 48.0,
            opacity: 1.0,
            z_index: 10,
            text: title_text.clone(),
            raw_story_text: Some(title_text.clone()),
            story_content: Some(plain_story(&title_text, Some("style-title"))),
            text_content: Some(plain_story(&title_text, Some("style-title"))),
            font_family: "Georgia, serif".into(),
            font_size_pt: 28.0,
            line_height: 1.15,
            alignment: "center".into(),
            color: "#18181b".into(),
            columns: 1,
            column_gutter_mm: 4.0,
            paragraph_style_id: Some("style-title".into()),
            ..Default::default()
        }));
        let back_el = CanvasElement::Text(Box::new(TextElement {
            id: "cover-back-summary".into(),
            page_id: cover_page_id.clone(),
            x: metrics.back_cover_x + 16.0,
            y: metrics.bleed_mm + 24.0,
            width: (trim_w - 32.0).max(20.0),
            height: 60.0,
            opacity: 1.0,
            z_index: 10,
            text: format!(
                "{title_text}\n\nTrim: {trim_w:.1} × {trim_h:.1} mm · Spine: {:.2} mm ({} pp)",
                metrics.spine_width_mm, self.cover_pages
            ),
            raw_story_text: None,
            story_content: None,
            text_content: None,
            font_family: "Georgia, serif".into(),
            font_size_pt: 11.0,
            line_height: 1.4,
            alignment: "left".into(),
            color: "#334155".into(),
            columns: 1,
            column_gutter_mm: 4.0,
            paragraph_style_id: Some("style-body".into()),
            ..Default::default()
        }));
        let spine_fold_l = CanvasElement::Shape(Box::new(ShapeElement {
            id: "cover-spine-fold-left".into(),
            page_id: cover_page_id.clone(),
            x: metrics.spine_x,
            y: 0.0,
            width: 0.5,
            height: metrics.total_wrap_height_mm,
            opacity: 0.65,
            z_index: 4,
            shape_kind: "rect".into(),
            fill_color: "#94a3b8".into(),
            stroke_color: "transparent".into(),
            stroke_width_mm: 0.0,
            stroke_dash: "solid".into(),
            ..Default::default()
        }));
        let spine_fold_r = CanvasElement::Shape(Box::new(ShapeElement {
            id: "cover-spine-fold-right".into(),
            page_id: cover_page_id.clone(),
            x: metrics.front_cover_x,
            y: 0.0,
            width: 0.5,
            height: metrics.total_wrap_height_mm,
            opacity: 0.65,
            z_index: 4,
            shape_kind: "rect".into(),
            fill_color: "#94a3b8".into(),
            stroke_color: "transparent".into(),
            stroke_width_mm: 0.0,
            stroke_dash: "solid".into(),
            ..Default::default()
        }));
        cover_doc.spreads = vec![Spread {
            id: "cover-wrap-spread".into(),
            spread_index: 0,
            pages: vec![Page {
                id: cover_page_id,
                page_number: 1,
                side: "single".into(),
                section: None,
            }],
            elements: vec![spine_fold_l, spine_fold_r, back_el, front_el].into(),
            master_spread_id: None,
            detached_master_element_ids: None,
        }];
        let opts = PdfExportOptions {
            compress: true,
            include_bleed: true,
            include_crop_marks: true,
            ..Default::default()
        };
        let pdf = export_document_to_pdf_bytes(&cover_doc, &opts, &self.fonts)?;
        std::fs::write(path, &pdf.bytes).map_err(|e| format!("Failed writing cover PDF: {e}"))?;
        self.status_message = format!(
            "Exported full wrap cover PDF ({:.1} × {:.1} mm, spine {:.2} mm) to {}.",
            metrics.total_wrap_width_mm,
            metrics.total_wrap_height_mm,
            metrics.spine_width_mm,
            path.display()
        );
        Ok(pdf.page_count)
    }

    pub fn export_spread_png_path(&mut self, path: &Path, dpi: f64) -> Result<(), String> {
        let (w, h, png) = self.render_active_spread_png(dpi)?;
        std::fs::write(path, &png).map_err(|e| format!("Failed writing PNG: {e}"))?;
        self.status_message = format!("Exported {w}×{h} PNG spread proof to {}.", path.display());
        Ok(())
    }

    pub fn export_idml_validation_kit_path(&mut self, path: &Path) -> Result<(), String> {
        let bytes = export_idml_validation_kit_bytes(&self.state)?;
        std::fs::write(path, &bytes)
            .map_err(|e| format!("Failed writing IDML validation kit: {e}"))?;
        self.status_message = format!(
            "Exported InDesign Validation Kit ZIP to {}.",
            path.display()
        );
        Ok(())
    }

    pub fn export_styles_path(&mut self, path: &Path) -> Result<(), String> {
        let payload = serde_json::json!({
            "version": 1,
            "paragraphStyles": self.state.paragraph_styles,
            "characterStyles": self.state.character_styles.clone().unwrap_or_default(),
        });
        let bytes = serde_json::to_vec_pretty(&payload).map_err(|e| e.to_string())?;
        std::fs::write(path, &bytes).map_err(|e| format!("Failed writing style set: {e}"))?;
        self.status_message = format!("Exported style set to {}.", path.display());
        Ok(())
    }

    pub fn import_styles_path(&mut self, path: &Path) -> Result<usize, String> {
        let raw =
            std::fs::read_to_string(path).map_err(|e| format!("Failed reading style set: {e}"))?;
        let val: serde_json::Value =
            serde_json::from_str(&raw).map_err(|e| format!("Invalid style set JSON: {e}"))?;
        let mut count = 0usize;
        if let Some(p_arr) = val.get("paragraphStyles") {
            let parsed: Vec<recto_core::model::types::ParagraphStyle> =
                serde_json::from_value(p_arr.clone())
                    .map_err(|e| format!("Invalid paragraph styles: {e}"))?;
            for st in parsed {
                if let Some(existing) = self
                    .state
                    .paragraph_styles
                    .iter_mut()
                    .find(|s| s.id == st.id)
                {
                    *existing = st;
                } else {
                    self.state.paragraph_styles.push(st);
                }
                count += 1;
            }
        }
        if let Some(c_arr) = val.get("characterStyles") {
            let parsed: Vec<recto_core::model::types::CharacterStyle> =
                serde_json::from_value(c_arr.clone())
                    .map_err(|e| format!("Invalid character styles: {e}"))?;
            let list = self.state.character_styles.get_or_insert_with(Vec::new);
            for st in parsed {
                if let Some(existing) = list.iter_mut().find(|s| s.id == st.id) {
                    *existing = st;
                } else {
                    list.push(st);
                }
                count += 1;
            }
        }
        self.commit_mutation(format!(
            "Imported {count} style(s) from {}.",
            path.display()
        ));
        Ok(count)
    }

    pub fn export_spread_layout_path(&mut self, path: &Path) -> Result<(), String> {
        let sp = self.active_spread().ok_or("No active spread")?;
        let bytes = serde_json::to_vec_pretty(sp).map_err(|e| e.to_string())?;
        std::fs::write(path, &bytes).map_err(|e| format!("Failed writing spread layout: {e}"))?;
        self.status_message = format!("Exported spread layout snippet to {}.", path.display());
        Ok(())
    }

    pub fn import_spread_layout_path(&mut self, path: &Path) -> Result<usize, String> {
        let raw = std::fs::read_to_string(path)
            .map_err(|e| format!("Failed reading spread layout: {e}"))?;
        let mut sp: Spread =
            serde_json::from_str(&raw).map_err(|e| format!("Invalid spread layout JSON: {e}"))?;
        let new_idx = self.state.spreads.len();
        sp.id = self.alloc_id("spread-import");
        sp.spread_index = new_idx as i32;
        self.state.spreads.push(sp);
        self.state.active_spread_index = new_idx;
        self.commit_mutation(format!(
            "Imported spread layout into Spread {}.",
            new_idx + 1
        ));
        Ok(new_idx)
    }

    pub fn export_epub_path(&mut self, path: &Path, fixed_layout: bool) -> Result<(), String> {
        let bytes = generate_epub_bytes(
            &self.state,
            &EpubExportOptions {
                fixed_layout,
                strict: false,
            },
            &self.fonts,
        )?;
        std::fs::write(path, &bytes).map_err(|e| format!("Failed writing EPUB: {e}"))?;
        self.status_message = format!(
            "Exported EPUB ({} bytes) to {}.",
            bytes.len(),
            path.display()
        );
        Ok(())
    }

    pub fn export_flipbook_path(&mut self, path: &Path) -> Result<(), String> {
        let html = generate_flipbook_html(&self.state);
        std::fs::write(path, html.as_bytes()).map_err(|e| format!("Failed writing HTML: {e}"))?;
        self.status_message = format!("Exported HTML5 Flipbook to {}.", path.display());
        Ok(())
    }

    pub fn export_idml_path(&mut self, path: &Path) -> Result<(), String> {
        let bytes = export_document_to_idml_bytes(&self.state)?;
        std::fs::write(path, &bytes).map_err(|e| format!("Failed writing IDML: {e}"))?;
        self.status_message = format!("Exported IDML to {}.", path.display());
        Ok(())
    }

    pub fn export_package_path(&mut self, path: &Path) -> Result<(), String> {
        persist_file_with(path, None, |file| {
            write_print_package_zip(&self.state, &self.fonts, file)
        })
        .map_err(|e| format!("Failed writing print package: {e}"))?;
        self.status_message = format!("Exported print package ZIP to {}.", path.display());
        Ok(())
    }

    fn alloc_id(&mut self, prefix: &str) -> String {
        let n = self.next_id_seq;
        self.next_id_seq += 1;
        format!("{prefix}-{n}")
    }

    fn active_page_id(&self) -> Option<String> {
        self.active_spread()
            .and_then(|sp| sp.pages.first())
            .map(|p| p.id.clone())
    }

    pub fn add_text_frame(
        &mut self,
        x_mm: f64,
        y_mm: f64,
        w_mm: f64,
        h_mm: f64,
        text: &str,
    ) -> Result<String, String> {
        let page_id = self.active_page_id().ok_or("No active page")?;
        let id = self.alloc_id("text");
        let story = plain_story(text, Some("style-body"));
        let el = CanvasElement::Text(Box::new(TextElement {
            id: id.clone(),
            page_id,
            x: x_mm,
            y: y_mm,
            width: w_mm.max(10.0),
            height: h_mm.max(8.0),
            opacity: 1.0,
            z_index: 10,
            text: text.to_string(),
            raw_story_text: Some(text.to_string()),
            story_content: Some(story.clone()),
            text_content: Some(story),
            font_family: "Times".into(),
            font_size_pt: 11.0,
            line_height: 1.4,
            alignment: "left".into(),
            color: "#18181b".into(),
            columns: 1,
            column_gutter_mm: 5.0,
            paragraph_style_id: Some("style-body".into()),
            ..Default::default()
        }));
        if let Some(sp) = self.active_spread_mut() {
            sp.elements.push(el);
        }
        self.select_single(Some(&id));
        self.commit_mutation(format!("Added text frame {id}."));
        Ok(id)
    }

    pub fn add_shape_element(
        &mut self,
        shape_kind: &str,
        x_mm: f64,
        y_mm: f64,
        w_mm: f64,
        h_mm: f64,
        fill_color: &str,
    ) -> Result<String, String> {
        let page_id = self.active_page_id().ok_or("No active page")?;
        let id = self.alloc_id("shape");
        let el = CanvasElement::Shape(Box::new(ShapeElement {
            id: id.clone(),
            page_id,
            x: x_mm,
            y: y_mm,
            width: w_mm.max(5.0),
            height: h_mm.max(2.0),
            opacity: 1.0,
            z_index: 5,
            shape_kind: shape_kind.into(),
            fill_color: fill_color.into(),
            stroke_color: "#0f172a".into(),
            stroke_width_mm: 0.4,
            stroke_dash: "solid".into(),
            ..Default::default()
        }));
        if let Some(sp) = self.active_spread_mut() {
            sp.elements.push(el);
        }
        self.select_single(Some(&id));
        self.commit_mutation(format!("Added {shape_kind} {id}."));
        Ok(id)
    }

    pub fn add_pen_path(&mut self, x_mm: f64, y_mm: f64) -> Result<String, String> {
        let page_id = self.active_page_id().ok_or("No active page")?;
        let id = self.alloc_id("path");
        let el = CanvasElement::Path(Box::new(VectorPathElement {
            id: id.clone(),
            page_id,
            x: x_mm,
            y: y_mm,
            width: 40.0,
            height: 28.0,
            opacity: 1.0,
            z_index: 8,
            nodes: vec![
                BezierNode {
                    x: 0.0,
                    y: 24.0,
                    handle_in: None,
                    handle_out: None,
                },
                BezierNode {
                    x: 20.0,
                    y: 0.0,
                    handle_in: None,
                    handle_out: None,
                },
                BezierNode {
                    x: 40.0,
                    y: 24.0,
                    handle_in: None,
                    handle_out: None,
                },
            ],
            closed: true,
            fill_color: "#e2e8f0".into(),
            stroke_color: "#1e293b".into(),
            stroke_width_mm: 0.5,
            stroke_cap: "round".into(),
            stroke_join: "round".into(),
            stroke_dash: "solid".into(),
            ..Default::default()
        }));
        if let Some(sp) = self.active_spread_mut() {
            sp.elements.push(el);
        }
        self.select_single(Some(&id));
        self.commit_mutation(format!("Added vector path {id}."));
        Ok(id)
    }

    pub fn add_table_element(
        &mut self,
        x_mm: f64,
        y_mm: f64,
        rows: u32,
        cols: u32,
    ) -> Result<String, String> {
        let page_id = self.active_page_id().ok_or("No active page")?;
        let id = self.alloc_id("table");
        let mut grid = Vec::with_capacity(rows as usize);
        for r in 0..rows {
            let mut row = Vec::with_capacity(cols as usize);
            for c in 0..cols {
                row.push(TableCell {
                    text: if r == 0 {
                        format!("Header {}", c + 1)
                    } else {
                        format!("R{r}C{}", c + 1)
                    },
                    is_header: Some(r == 0),
                    ..Default::default()
                });
            }
            grid.push(row);
        }
        let el = CanvasElement::Table(Box::new(TableElement {
            id: id.clone(),
            page_id,
            x: x_mm,
            y: y_mm,
            width: 120.0,
            height: (rows as f64 * 9.0).max(24.0),
            opacity: 1.0,
            z_index: 6,
            rows,
            cols,
            cells: grid,
            header_row_count: 1,
            header_fill_color: "#1e293b".into(),
            header_text_color: "#ffffff".into(),
            border_color: "#94a3b8".into(),
            border_width_mm: 0.3,
            cell_padding_mm: 2.0,
            font_family: "Times".into(),
            font_size_pt: 10.0,
            row_sizing: Some("content".into()),
            ..Default::default()
        }));
        if let Some(sp) = self.active_spread_mut() {
            sp.elements.push(el);
        }
        self.select_single(Some(&id));
        self.commit_mutation(format!("Added {rows}×{cols} table {id}."));
        Ok(id)
    }

    pub fn insert_equation_element(
        &mut self,
        latex: &str,
        x_mm: f64,
        y_mm: f64,
    ) -> Result<String, String> {
        let rendered = render_equation(latex, 16.0, "#111827")?;
        let page_id = self.active_page_id().ok_or("No active page")?;
        let id = self.alloc_id("eq");
        let el = CanvasElement::Image(Box::new(ImageElement {
            id: id.clone(),
            page_id,
            x: x_mm,
            y: y_mm,
            width: rendered.width_mm.max(12.0),
            height: rendered.height_mm.max(8.0),
            opacity: 1.0,
            z_index: 12,
            src: rendered.data_url.into(),
            fit_mode: "contain".into(),
            border_color: "transparent".into(),
            border_width_mm: 0.0,
            alt_text: Some(format!("Equation: {latex}")),
            equation: Some(EquationSource {
                latex: latex.to_string(),
                font_size_pt: 16.0,
                color: "#111827".into(),
                display_mode: true,
            }),
            ..Default::default()
        }));
        if let Some(sp) = self.active_spread_mut() {
            sp.elements.push(el);
        }
        self.select_single(Some(&id));
        self.commit_mutation("Inserted pure-Rust LaTeX equation.".to_string());
        Ok(id)
    }

    pub fn insert_barcode_element(
        &mut self,
        value: &str,
        is_qr: bool,
        x_mm: f64,
        y_mm: f64,
    ) -> Result<String, String> {
        let (svg, w, h, label) = if is_qr {
            (
                generate_qr_svg(value, 32.0)?,
                32.0,
                32.0,
                format!("QR: {value}"),
            )
        } else {
            (
                generate_ean13_svg(value, true)?,
                38.0,
                24.0,
                format!("ISBN/EAN: {value}"),
            )
        };
        let encoded = encode_b64_bytes(svg.as_bytes());
        let data_url = format!("data:image/svg+xml;base64,{encoded}");
        let page_id = self.active_page_id().ok_or("No active page")?;
        let id = self.alloc_id("code");
        let el = CanvasElement::Image(Box::new(ImageElement {
            id: id.clone(),
            page_id,
            x: x_mm,
            y: y_mm,
            width: w,
            height: h,
            opacity: 1.0,
            z_index: 12,
            src: data_url.into(),
            fit_mode: "contain".into(),
            border_color: "transparent".into(),
            border_width_mm: 0.0,
            alt_text: Some(label),
            ..Default::default()
        }));
        if let Some(sp) = self.active_spread_mut() {
            sp.elements.push(el);
        }
        self.select_single(Some(&id));
        self.commit_mutation("Inserted vector barcode/QR artwork.".to_string());
        Ok(id)
    }

    pub fn move_selected_live_mm(&mut self, abs_x_mm: f64, abs_y_mm: f64, snap: bool) -> bool {
        self.update_live_frame_position(abs_x_mm, abs_y_mm, snap)
            .is_some()
    }

    /// Returns whether the frame moved, or `None` when no frame is selected.
    pub(crate) fn update_live_frame_position(
        &mut self,
        abs_x_mm: f64,
        abs_y_mm: f64,
        snap: bool,
    ) -> Option<bool> {
        let sel_id = self.first_selected_id()?.to_owned();
        let sp_idx = self.state.active_spread_index;
        let spread = self.state.spreads.get(sp_idx)?;
        let (element_index, el) = spread
            .elements
            .iter()
            .enumerate()
            .find(|(_, e)| e.id() == sel_id)?;
        let page_x =
            crate::canvas::page_offset_mm(spread, self.state.settings.width_mm, el.page_id());
        let (nx, ny, guides) = if snap {
            let revision = self.canvas_revision;
            if self
                .snap_targets
                .as_ref()
                .is_none_or(|(old_revision, old_spread, _)| {
                    *old_revision != revision || *old_spread != sp_idx
                })
            {
                self.snap_targets = Some((
                    revision,
                    sp_idx,
                    SnapTargets::new(
                        spread,
                        &self.state.settings,
                        &self.state.layers,
                        &self.selected_ids,
                    ),
                ));
            }
            let (_, _, targets) = self
                .snap_targets
                .as_ref()
                .expect("initialized snap targets");
            let res = targets.snap(
                [abs_x_mm + page_x, abs_y_mm, el.width(), el.height()],
                2.5 / f64::from(self.zoom.max(0.25)),
            );
            (res.x_mm - page_x, res.y_mm, res.guides)
        } else {
            (abs_x_mm, abs_y_mm, Vec::new())
        };
        self.active_guides = guides;
        if (nx, ny) == (el.x(), el.y()) {
            return Some(false);
        }
        let element = &mut self.state.spreads[sp_idx].elements[element_index];
        set_element_bounds(element, nx, ny, None, None);
        Some(true)
    }

    pub fn resize_selected_live_mm(&mut self, nx: f64, ny: f64, nw: f64, nh: f64) -> bool {
        let Some(sel_id) = self.first_selected_id().map(str::to_string) else {
            return false;
        };
        let sp_idx = self.state.active_spread_index;
        if let Some((element_index, element)) = self.state.spreads.get(sp_idx).and_then(|s| {
            s.elements
                .iter()
                .enumerate()
                .find(|(_, e)| e.id() == sel_id)
        }) {
            // Editing one field must preserve imported dimensions in the others.
            let width = (nw != element.width()).then_some(nw.max(4.0));
            let height = (nh != element.height()).then_some(nh.max(4.0));
            if (
                nx,
                ny,
                width.unwrap_or(element.width()),
                height.unwrap_or(element.height()),
            ) == (element.x(), element.y(), element.width(), element.height())
            {
                return false;
            }
            set_element_bounds(
                &mut self.state.spreads[sp_idx].elements[element_index],
                nx,
                ny,
                width,
                height,
            );
            true
        } else {
            false
        }
    }

    pub fn move_selected_mm(&mut self, dx_mm: f64, dy_mm: f64, snap: bool) -> bool {
        let Some(sel_id) = self.first_selected_id().map(str::to_string) else {
            return false;
        };
        let sp_idx = self.state.active_spread_index;
        let Some(spread) = self.state.spreads.get(sp_idx) else {
            return false;
        };
        let Some(el) = spread.elements.iter().find(|e| e.id() == sel_id) else {
            return false;
        };
        let raw_x = el.x() + dx_mm;
        let raw_y = el.y() + dy_mm;
        if self.update_live_frame_position(raw_x, raw_y, snap) == Some(true) {
            if let Some(moved) = self
                .state
                .spreads
                .get(sp_idx)
                .and_then(|s| s.elements.iter().find(|e| e.id() == sel_id))
            {
                let mx = moved.x();
                let my = moved.y();
                self.commit_frame_move(format!("Moved {sel_id} to ({mx:.1}, {my:.1}) mm."));
            }
            true
        } else {
            false
        }
    }

    pub fn link_empty_text_frame(
        &mut self,
        source_id: &str,
        destination_id: &str,
    ) -> Result<(), String> {
        if source_id == destination_id {
            return Err("Choose a different text frame to continue the story.".into());
        }
        let locate = |id: &str| {
            self.state
                .spreads
                .iter()
                .enumerate()
                .find_map(|(spread, item)| {
                    item.elements
                        .iter()
                        .enumerate()
                        .find_map(|(element, item)| match item {
                            CanvasElement::Text(frame) if frame.id == id => {
                                Some(((spread, element), frame.as_ref()))
                            }
                            _ => None,
                        })
                })
        };
        let (from, source) = locate(source_id).ok_or("The source text frame was removed.")?;
        let (to, destination) = locate(destination_id).ok_or("Select a text frame.")?;
        if source.prev_frame_id.is_some()
            || source.next_frame_id.is_some()
            || destination.prev_frame_id.is_some()
            || destination.next_frame_id.is_some()
            || !destination.text.trim().is_empty()
            || !recto_core::story::story_text(&recto_core::references::content_of(destination))
                .trim()
                .is_empty()
        {
            return Err("Choose an empty, unlinked destination for an unlinked story.".into());
        }
        let content = recto_core::references::content_of(source);
        let full_text = story_text(&content);
        use recto_layout::story_layout::{
            reflow_story_frames, slice_story_content, StoryLayoutOptions,
        };
        let layouts = reflow_story_frames(
            &[source.clone(), destination.clone()],
            &content,
            &self.state.paragraph_styles,
            self.state.character_styles.as_deref().unwrap_or_default(),
            &self.fonts,
            &StoryLayoutOptions::default(),
        );
        for (index, ((spread, element), layout)) in [from, to].into_iter().zip(layouts).enumerate()
        {
            let CanvasElement::Text(frame) = &mut self.state.spreads[spread].elements[element]
            else {
                unreachable!("looked up a text frame")
            };
            let end = if index == 0 {
                layout.end
            } else {
                full_text.chars().count()
            };
            let slice = recto_core::model::types::StoryContent {
                version: content.version,
                paragraphs: slice_story_content(&content, layout.start, Some(end)),
            };
            frame.text = story_text(&slice);
            frame.text_content = Some(slice.clone());
            frame.story_content = Some(if index == 0 { content.clone() } else { slice });
            frame.raw_story_text = (index == 0).then(|| full_text.clone());
            frame.prev_frame_id = (index != 0).then(|| source_id.to_owned());
            frame.next_frame_id = (index == 0).then(|| destination_id.to_owned());
            frame.story_start = Some(layout.start);
            frame.story_end = Some(end);
        }
        self.commit_mutation("Linked text frames.");
        Ok(())
    }

    pub fn edit_element_text(&mut self, element_id: &str, new_text: &str) -> Result<(), String> {
        self.edit_text_content(element_id, new_text).map(|_| ())
    }

    /// Returns whether only one frame on the active spread changed.
    pub(crate) fn edit_text_content(
        &mut self,
        element_id: &str,
        new_text: &str,
    ) -> Result<bool, String> {
        let locate = |id: &str| {
            self.state
                .spreads
                .iter()
                .enumerate()
                .find_map(|(si, spread)| {
                    spread
                        .elements
                        .iter()
                        .enumerate()
                        .find_map(|(ei, element)| match element {
                            CanvasElement::Text(frame) if frame.id == id => {
                                Some((si, ei, frame.as_ref()))
                            }
                            _ => None,
                        })
                })
        };
        let active = self.state.active_spread_index;
        let on_active = self.active_spread().and_then(|spread| {
            spread
                .elements
                .iter()
                .enumerate()
                .find_map(|(index, element)| match element {
                    CanvasElement::Text(frame) if frame.id == element_id => {
                        Some((active, index, frame.as_ref()))
                    }
                    _ => None,
                })
        });
        let Some((spread_index, element_index, selected)) =
            on_active.or_else(|| locate(element_id))
        else {
            return Err(format!("Text element {element_id} not found."));
        };
        if selected.text == new_text {
            return Ok(false);
        }

        if selected.prev_frame_id.is_none() && selected.next_frame_id.is_none() {
            let original = recto_core::references::content_of(selected);
            let story = edit_story(&original, new_text);
            let CanvasElement::Text(frame) =
                &mut self.state.spreads[spread_index].elements[element_index]
            else {
                unreachable!("located text frame")
            };
            frame.text = story_text(&story);
            frame.raw_story_text = Some(frame.text.clone());
            frame.story_content = Some(story.clone());
            frame.text_content = Some(story);
            if spread_index == self.state.active_spread_index {
                self.layout_revision += 1;
                self.record_frame_change(format!("Updated text in {element_id}."));
                self.refresh_frame_preflight(element_id);
                return Ok(true);
            }
        } else {
            let edit =
                Self::prepare_linked_text_edit(&self.state, &self.fonts, element_id, new_text)?;
            self.apply_linked_text_edit(edit);
            return Ok(false);
        }
        self.commit_mutation(format!("Updated text in {element_id}."));
        Ok(false)
    }

    pub(crate) fn prepare_linked_text_edit(
        state: &ProjectState,
        fonts: &FontManager,
        element_id: &str,
        new_text: &str,
    ) -> Result<LinkedTextEdit, String> {
        let selected = state
            .spreads
            .iter()
            .flat_map(|spread| &spread.elements)
            .find_map(|element| match element {
                CanvasElement::Text(frame) if frame.id == element_id => Some(frame.as_ref()),
                _ => None,
            })
            .ok_or("The linked frame is missing.")?;
        let (Some(start), Some(end)) = (selected.story_start, selected.story_end) else {
            return Err("This linked story has no stored text ranges. Changing one frame could overwrite other pages.".into());
        };
        let mut frame_index = std::collections::HashMap::new();
        for (si, spread) in state.spreads.iter().enumerate() {
            for (ei, element) in spread.elements.iter().enumerate() {
                if let CanvasElement::Text(frame) = element {
                    frame_index
                        .entry(frame.id.as_str())
                        .or_insert((si, ei, frame.as_ref()));
                }
            }
        }
        let mut head = selected;
        let mut seen = std::collections::HashSet::new();
        while let Some(id) = head.prev_frame_id.as_deref() {
            if !seen.insert(id) {
                return Err("The story has a circular frame link.".into());
            }
            head = frame_index
                .get(id)
                .ok_or("The previous story frame is missing.")?
                .2;
        }
        let original = recto_core::references::content_of(head);
        let mut updated = story_text(&original);
        let edit = recto_core::layout::manuscript::manuscript_edit_range(&selected.text, new_text)
            .ok_or("The story has no edit to apply.")?;
        let first_char = start
            .checked_add(edit.start)
            .ok_or("Invalid story range.")?;
        let last_char = start.checked_add(edit.end).ok_or("Invalid story range.")?;
        if last_char > end {
            return Err("The selected frame no longer matches its stored story range.".into());
        }
        let mut boundaries = updated
            .char_indices()
            .map(|(index, _)| index)
            .chain(std::iter::once(updated.len()));
        let first = boundaries.nth(first_char).ok_or("Invalid story range.")?;
        let last = if last_char == first_char {
            first
        } else {
            boundaries
                .nth(last_char - first_char - 1)
                .ok_or("Invalid story range.")?
        };
        updated.replace_range(first..last, &edit.replacement);
        let story = edit_story(&original, &updated);
        let mut thread = Vec::new();
        let mut locations = Vec::new();
        let mut next = Some(head.id.as_str());
        seen.clear();
        while let Some(id) = next {
            if !seen.insert(id) {
                return Err("The story has a circular frame link.".into());
            }
            let &(si, ei, frame) = frame_index
                .get(id)
                .ok_or("A linked story frame is missing.")?;
            locations.push((si, ei));
            // Reflow reads geometry and styles from each frame.
            thread.push(frame);
            next = frame.next_frame_id.as_deref();
        }
        let paragraphs = recto_layout::story_layout::StoryParagraphIndex::new(&story);
        let layout = paragraphs.reflow_ranges(
            &thread,
            &state.paragraph_styles,
            state.character_styles.as_deref().unwrap_or(&[]),
            fonts,
        );
        let last_frame = layout.len().saturating_sub(1);
        let story_end = updated.chars().count();
        let frames = layout
            .into_iter()
            .zip(locations.iter().copied())
            .enumerate()
            .filter_map(|(index, (layout, (si, ei)))| {
                // Keep the tail's unplaced text so overset stays editable and visible to preflight.
                let end = if index == last_frame {
                    story_end
                } else {
                    layout.end
                };
                let slice = recto_core::model::types::StoryContent {
                    version: story.version,
                    paragraphs: paragraphs.slice(layout.start, end),
                };
                let frame = thread[index];
                let text = story_text(&slice);
                if index != 0
                    && frame.story_start == Some(layout.start)
                    && frame.story_end == Some(end)
                    && frame.text == text
                    && frame.text_content.as_ref() == Some(&slice)
                    && frame.story_content.as_ref() == Some(&slice)
                    && frame.raw_story_text.is_none()
                {
                    return None;
                }
                Some(LinkedFrameUpdate {
                    spread: si,
                    element: ei,
                    range: layout.start..end,
                    text,
                    slice,
                    source: (index == 0).then(|| (updated.clone(), story.clone())),
                })
            })
            .collect();
        Ok(LinkedTextEdit {
            frames,
            thread: locations,
            element_id: element_id.to_owned(),
        })
    }

    pub(crate) fn apply_linked_text_edit(&mut self, edit: LinkedTextEdit) {
        let mut changed = Vec::with_capacity(edit.frames.len());
        for updated in edit.frames {
            changed.push(updated.spread);
            let CanvasElement::Text(frame) =
                &mut self.state.spreads[updated.spread].elements[updated.element]
            else {
                unreachable!("prepared linked text frame")
            };
            frame.text = updated.text;
            frame.story_start = Some(updated.range.start);
            frame.story_end = Some(updated.range.end);
            frame.text_content = Some(updated.slice.clone());
            let (raw, content) = match updated.source {
                Some((raw, story)) => (Some(raw), story),
                None => (None, updated.slice),
            };
            frame.story_content = Some(content);
            frame.raw_story_text = raw;
        }
        changed.sort_unstable();
        changed.dedup();
        self.record_document_change(format!("Updated text in {}.", edit.element_id));
        let active = self.state.active_spread_index;
        self.preserved_spread_layout = changed
            .binary_search(&active)
            .is_err()
            .then_some((self.layout_revision, active));
        self.refresh_changed_spreads_preflight(&changed);
    }

    pub fn delete_selected(&mut self) -> usize {
        if self.selected_ids.is_empty() {
            return 0;
        }
        let ids = self.selected_ids.clone();
        let mut removed = 0usize;
        if let Some(sp) = self.active_spread_mut() {
            let before = sp.elements.len();
            sp.elements.retain(|el| !ids.iter().any(|id| id == el.id()));
            removed = before - sp.elements.len();
        }
        if removed > 0 {
            self.select_single(None);
            self.commit_mutation(format!("Deleted {removed} frame(s)."));
        }
        removed
    }

    pub fn find_and_replace(
        &mut self,
        query: &str,
        replacement: &str,
        case_sensitive: bool,
    ) -> usize {
        if query.is_empty() {
            return 0;
        }
        let mut count = 0usize;
        for sp in &mut self.state.spreads {
            for el in &mut sp.elements {
                if let CanvasElement::Text(t) = el {
                    let current = t.text.clone();
                    let updated = if case_sensitive {
                        let hits = current.matches(query).count();
                        if hits == 0 {
                            continue;
                        }
                        count += hits;
                        current.replace(query, replacement)
                    } else {
                        let low_src = current.to_lowercase();
                        let low_q = query.to_lowercase();
                        let hits = low_src.matches(&low_q).count();
                        if hits == 0 {
                            continue;
                        }
                        count += hits;
                        let mut res = String::with_capacity(current.len());
                        let mut pos = 0usize;
                        while let Some(rel) = low_src[pos..].find(&low_q) {
                            res.push_str(&current[pos..pos + rel]);
                            res.push_str(replacement);
                            pos += rel + low_q.len();
                        }
                        res.push_str(&current[pos..]);
                        res
                    };
                    let story = plain_story(&updated, t.paragraph_style_id.as_deref());
                    t.text = updated.clone();
                    t.raw_story_text = Some(updated);
                    t.story_content = Some(story.clone());
                    t.text_content = Some(story);
                }
            }
        }
        if count > 0 {
            self.commit_mutation(format!("Replaced {count} occurrence(s) of “{query}”."));
        }
        count
    }

    pub fn apply_script(&mut self) -> Result<usize, String> {
        let res = run_user_script(&self.script_source, &self.state)?;
        let n = res.logs.len();
        self.script_logs = res.logs;
        self.state = res.state;
        self.commit_mutation(format!("Executed pure-Rust script ({n} log lines)."));
        Ok(n)
    }

    pub fn parse_and_preview_merge(&mut self) -> Result<usize, String> {
        let parsed = parse_dataset(&self.dataset_raw)?;
        self.dataset_records = parsed.records;
        self.dataset_row = 0;
        let count = self.dataset_records.len();
        self.status_message = format!("Parsed {count} data-merge record(s).");
        Ok(count)
    }

    pub fn generate_merged_spreads(&mut self) -> Result<usize, String> {
        if self.dataset_records.is_empty() {
            self.parse_and_preview_merge()?;
        }
        let sp = self.active_spread().cloned().ok_or("No active spread")?;
        if self.dataset_records.len() == 1 {
            let rec = self.dataset_records[0].clone();
            self.state.settings.title = substitute_tokens(&self.state.settings.title, &rec);
            if let Some(target_sp) = self.active_spread_mut() {
                target_sp.elements = target_sp
                    .elements
                    .iter()
                    .map(|el| substitute_element_tokens(el, &rec))
                    .collect();
            }
            self.commit_mutation("Merged single dataset record.".to_string());
            return Ok(1);
        }
        let generated = generate_repeater_spreads(&sp, &self.dataset_records, 0, 1, None);
        let total = generated.len();
        self.state.spreads = generated;
        self.state.active_spread_index = 0;
        self.commit_mutation(format!("Generated {total} data-merged spread(s)."));
        Ok(total)
    }

    pub fn export_xliff_string(&self) -> Result<String, String> {
        let groups = translation_catalog(&self.state)?;
        let src_lang = self.state.settings.language.as_deref().unwrap_or("en");
        write_translation_exchange(&groups, src_lang, &self.xliff_target_lang, &HashMap::new())
    }

    pub fn import_xliff_string(&mut self, xml: &str) -> Result<usize, String> {
        let rep = apply_xliff_exchange(&mut self.state, xml, None)?;
        self.commit_mutation(format!(
            "Applied {} translated unit(s) ({} blocked).",
            rep.applied_count, rep.blocked_count
        ));
        Ok(rep.applied_count)
    }

    pub fn open_book_archive_path(&mut self, path: &Path) -> Result<usize, String> {
        let txt = std::fs::read_to_string(path).map_err(|e| format!("Failed reading book: {e}"))?;
        let dir = path.parent().unwrap_or_else(|| Path::new("."));
        let defaults = initial_editorial_state();
        let archive = read_book_archive(&txt, &|raw| {
            parse_project(raw, &defaults).map_err(|e| e.to_string())
        })?;
        let mut map = HashMap::new();
        let mut metas = Vec::new();
        for ch in &archive.chapters {
            map.insert(ch.id.clone(), ch.state.clone());
            metas.push(recto_core::book::BookChapter {
                id: ch.id.clone(),
                file_path: dir.join(&ch.name).to_string_lossy().to_string(),
                title: ch.state.settings.title.clone(),
                force_recto_opening: ch.recto,
                start_page_number: 1,
                page_count: ch.state.spreads.iter().map(|s| s.pages.len() as u32).sum(),
            });
        }
        let mut book = RectoBook {
            title: archive.title.clone(),
            style_source_chapter_id: metas.first().map(|c| c.id.clone()).unwrap_or_default(),
            references: archive.references.clone(),
            chapters: metas,
        };
        let assembled = assemble_book(&mut book, &map)?;
        let ch_count = book.chapters.len();
        self.book_manifest = Some(book);
        self.replace_state(
            assembled,
            None,
            format!("Assembled book archive ({ch_count} chapters)."),
        );
        Ok(ch_count)
    }

    pub fn copy_selected_to_clipboard(&mut self) -> Result<(), String> {
        let Some(sel_id) = self.first_selected_id() else {
            return Err("Select an element first.".into());
        };
        let Some(el) = self
            .active_spread()
            .and_then(|s| s.elements.iter().find(|e| e.id() == sel_id))
        else {
            return Err("Selected element not found.".into());
        };
        let json = serde_json::to_string(el).map_err(|e| e.to_string())?;
        if let Ok(mut cb) = Clipboard::new() {
            let _ = cb.set_text(json);
        }
        self.status_message = format!("Copied {sel_id} to system clipboard.");
        Ok(())
    }

    pub fn add_page(&mut self) {
        let next_num = self
            .state
            .spreads
            .iter()
            .flat_map(|s| s.pages.iter().map(|p| p.page_number))
            .max()
            .unwrap_or(0)
            + 1;
        let sp_idx = self.state.spreads.len();
        let spread_id = self.alloc_id("spread");
        let page_id = self.alloc_id("page");
        self.state.spreads.push(Spread {
            id: spread_id,
            spread_index: sp_idx as i32,
            pages: vec![Page {
                id: page_id,
                page_number: next_num,
                side: if next_num % 2 == 1 { "right" } else { "left" }.into(),
                section: None,
            }],
            elements: Default::default(),
            master_spread_id: None,
            detached_master_element_ids: None,
        });
        self.state.active_spread_index = sp_idx;
        self.commit_mutation(format!("Added page {next_num}."));
    }

    pub fn duplicate_active_spread(&mut self) -> Result<usize, String> {
        let cur_idx = self.state.active_spread_index;
        let mut cloned = self
            .state
            .spreads
            .get(cur_idx)
            .cloned()
            .ok_or("No active spread")?;
        let next_page_num = self
            .state
            .spreads
            .iter()
            .flat_map(|s| s.pages.iter().map(|p| p.page_number))
            .max()
            .unwrap_or(0)
            + 1;
        cloned.id = self.alloc_id("spread");
        let mut page_map = HashMap::new();
        for (offset, p) in cloned.pages.iter_mut().enumerate() {
            let old = p.id.clone();
            let new_pid = self.alloc_id("page");
            p.id = new_pid.clone();
            p.page_number = next_page_num + offset as u32;
            page_map.insert(old, new_pid);
        }
        for el in &mut cloned.elements {
            let new_eid = self.alloc_id(el.element_type());
            let mapped_pid = page_map
                .get(el.page_id())
                .cloned()
                .or_else(|| cloned.pages.first().map(|p| p.id.clone()))
                .unwrap_or_default();
            el.set_page_id(mapped_pid);
            match el {
                CanvasElement::Text(t) => {
                    t.id = new_eid;
                    t.prev_frame_id = None;
                    t.next_frame_id = None;
                }
                CanvasElement::Image(im) => im.id = new_eid,
                CanvasElement::Shape(sh) => sh.id = new_eid,
                CanvasElement::Table(tbl) => tbl.id = new_eid,
                CanvasElement::Path(vp) => vp.id = new_eid,
            }
        }
        let insert_idx = cur_idx + 1;
        self.state.spreads.insert(insert_idx, cloned);
        for (i, sp) in self.state.spreads.iter_mut().enumerate() {
            sp.spread_index = i as i32;
        }
        self.state.active_spread_index = insert_idx;
        self.select_single(None);
        self.commit_mutation(format!(
            "Duplicated spread into position {}.",
            insert_idx + 1
        ));
        Ok(insert_idx)
    }

    pub fn delete_active_spread(&mut self) -> Result<(), String> {
        if self.state.spreads.len() <= 1 {
            return Err("A publication must keep at least one spread.".into());
        }
        let idx = self.state.active_spread_index;
        self.state.spreads.remove(idx);
        for (i, sp) in self.state.spreads.iter_mut().enumerate() {
            sp.spread_index = i as i32;
        }
        self.state.active_spread_index = idx.min(self.state.spreads.len().saturating_sub(1));
        self.select_single(None);
        self.commit_mutation("Deleted active spread.");
        Ok(())
    }

    pub fn move_active_spread(&mut self, delta: isize) -> Result<usize, String> {
        let len = self.state.spreads.len() as isize;
        let cur = self.state.active_spread_index as isize;
        let target = cur + delta;
        if target < 0 || target >= len {
            return Err("Spread is already at that edge.".into());
        }
        self.state.spreads.swap(cur as usize, target as usize);
        for (i, sp) in self.state.spreads.iter_mut().enumerate() {
            sp.spread_index = i as i32;
        }
        self.state.active_spread_index = target as usize;
        self.commit_mutation(format!("Moved spread to position {}.", target + 1));
        Ok(target as usize)
    }

    pub fn pasteboard_hex(&self) -> &'static str {
        self.appearance.pasteboard.hex()
    }

    pub fn is_dark_theme(&self) -> bool {
        !matches!(self.appearance.theme, Theme::Light)
    }

    pub fn set_pasteboard(&mut self, tone: PasteboardTone) {
        self.appearance.pasteboard = tone;
        self.canvas_revision += 1;
        self.theme_dirty = true;
    }

    pub fn load_cmyk_output_profile(&mut self, path: &Path) -> Result<(), String> {
        use recto_core::model::types::{ColorManagementSettings, IccProfileAsset};
        use recto_layout::{
            color::{inspect_icc_header, MAX_ICC_BYTES},
            fonts::encode_base64,
        };
        if std::fs::metadata(path)
            .map_err(|error| error.to_string())?
            .len()
            > MAX_ICC_BYTES as u64
        {
            return Err("ICC profiles must be 16 MiB or smaller.".into());
        }
        let data = std::fs::read(path).map_err(|error| error.to_string())?;
        let header = inspect_icc_header(&data)?;
        if header.color_space != "CMYK" || header.profile_class != "prtr" {
            return Err("Choose a CMYK printer output profile.".into());
        }
        let name = path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let profile = IccProfileAsset {
            id: recto_core::references::publication_id("icc", &name),
            description: name.clone(),
            name,
            data: encode_base64(&data),
        };
        if let Some(settings) = self.state.settings.color_management.as_mut() {
            settings.output_profile = profile;
        } else {
            self.state.settings.color_management = Some(ColorManagementSettings {
                output_profile: profile,
                intent: "relative-colorimetric".into(),
                black_point_compensation: true,
                preserve_pure_black: true,
                convert_pdf: true,
                tac_limit: 300.0,
            });
        }
        self.commit_mutation("Loaded CMYK output profile.");
        Ok(())
    }

    pub fn apply_live_color(&mut self, target: crate::color_wheel::ColorTarget, hex: &str) {
        use crate::color_wheel::ColorTarget;
        match target {
            ColorTarget::Fill | ColorTarget::Text => self.fill_color_swatch = hex.into(),
            ColorTarget::Stroke => self.stroke_color_swatch = hex.into(),
        }
        let Some(id) = self.first_selected_id().map(str::to_string) else {
            return;
        };
        let sp_idx = self.state.active_spread_index;
        if let Some(el) = self
            .state
            .spreads
            .get_mut(sp_idx)
            .and_then(|s| s.elements.iter_mut().find(|e| e.id() == id))
        {
            match (el, target) {
                (CanvasElement::Text(t), ColorTarget::Text | ColorTarget::Fill) => {
                    t.color = hex.into();
                }
                (CanvasElement::Text(t), ColorTarget::Stroke) => {
                    t.background_color = hex.into();
                }
                (CanvasElement::Shape(s), ColorTarget::Fill | ColorTarget::Text) => {
                    s.fill_color = hex.into();
                }
                (CanvasElement::Shape(s), ColorTarget::Stroke) => {
                    s.stroke_color = hex.into();
                }
                (CanvasElement::Path(p), ColorTarget::Fill | ColorTarget::Text) => {
                    p.fill_color = hex.into();
                }
                (CanvasElement::Path(p), ColorTarget::Stroke) => {
                    p.stroke_color = hex.into();
                }
                (CanvasElement::Image(im), ColorTarget::Stroke) => {
                    im.border_color = hex.into();
                }
                (CanvasElement::Table(tbl), ColorTarget::Fill | ColorTarget::Text) => {
                    tbl.header_fill_color = hex.into();
                }
                (CanvasElement::Table(tbl), ColorTarget::Stroke) => {
                    tbl.border_color = hex.into();
                }
                _ => {}
            }
        }
    }

    pub fn swap_swatches(&mut self) {
        std::mem::swap(&mut self.fill_color_swatch, &mut self.stroke_color_swatch);
        if let Some(id) = self.first_selected_id().map(str::to_string) {
            let fill = self.fill_color_swatch.clone();
            let stroke = self.stroke_color_swatch.clone();
            let sp_idx = self.state.active_spread_index;
            if let Some(el) = self
                .state
                .spreads
                .get_mut(sp_idx)
                .and_then(|s| s.elements.iter_mut().find(|e| e.id() == id))
            {
                match el {
                    CanvasElement::Text(t) => t.color = fill,
                    CanvasElement::Shape(s) => {
                        s.fill_color = fill;
                        s.stroke_color = stroke;
                    }
                    CanvasElement::Path(p) => {
                        p.fill_color = fill;
                        p.stroke_color = stroke;
                    }
                    _ => {}
                }
                self.commit_mutation(format!("Swapped fill/stroke on {id}."));
            }
        }
    }

    pub fn render_active_spread_png(&self, dpi: f64) -> Result<(u32, u32, Vec<u8>), String> {
        render_studio_canvas_png(
            &self.state,
            self.state.active_spread_index,
            &self.fonts,
            dpi,
            self.pasteboard_hex(),
            self.show_guides,
        )
    }

    pub fn render_active_spread_proof_rgba(
        &self,
        scale: f32,
    ) -> Result<(u32, u32, Vec<u8>), String> {
        render_spread_pdf_proof_rgba(
            &self.state,
            self.state.active_spread_index,
            &self.fonts,
            scale,
        )
    }

    pub fn headings_summary(&self) -> Vec<(String, u8, u32)> {
        publication_headings(&self.state)
            .into_iter()
            .map(|h| (h.title, h.level, h.page_number))
            .collect()
    }

    pub fn templates(&self) -> &'static [recto_core::templates::TemplateInfo] {
        TEMPLATES
    }
}

fn set_element_bounds(el: &mut CanvasElement, nx: f64, ny: f64, nw: Option<f64>, nh: Option<f64>) {
    match el {
        CanvasElement::Text(e) => {
            e.x = nx;
            e.y = ny;
            if let Some(w) = nw {
                e.width = w;
            }
            if let Some(h) = nh {
                e.height = h;
            }
        }
        CanvasElement::Image(e) => {
            e.x = nx;
            e.y = ny;
            if let Some(w) = nw {
                e.width = w;
            }
            if let Some(h) = nh {
                e.height = h;
            }
        }
        CanvasElement::Shape(e) => {
            e.x = nx;
            e.y = ny;
            if let Some(w) = nw {
                e.width = w;
            }
            if let Some(h) = nh {
                e.height = h;
            }
        }
        CanvasElement::Table(e) => {
            e.x = nx;
            e.y = ny;
            if let Some(w) = nw {
                e.width = w;
            }
            if let Some(h) = nh {
                e.height = h;
            }
        }
        CanvasElement::Path(e) => {
            e.x = nx;
            e.y = ny;
            if let Some(w) = nw {
                e.width = w;
            }
            if let Some(h) = nh {
                e.height = h;
            }
        }
    }
}

fn encode_b64_bytes(input: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(T[((n >> 18) & 63) as usize] as char);
        out.push(T[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            T[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            T[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

#[cfg(test)]
mod history_tests {
    use super::*;

    #[test]
    fn history_keeps_the_viewed_spread_when_it_moves_or_another_spread_changes() {
        let mut studio = StudioSession::default();
        let original_title = studio.state.settings.title.clone();
        studio.state.settings.title = "Revised title".into();
        studio.commit_title_edit();
        studio.state.active_spread_index = 0;
        let visible = studio.active_spread().unwrap().id.clone();
        let pan = [90.0, -30.0];
        studio.pan_px = pan;

        assert!(studio.undo());
        assert_eq!(studio.state.settings.title, original_title);
        assert_eq!(studio.active_spread().unwrap().id, visible);
        assert_eq!(studio.pan_px, pan);
        assert!(studio.redo());
        assert_eq!(studio.active_spread().unwrap().id, visible);

        assert_eq!(studio.move_active_spread(1), Ok(1));
        assert!(studio.undo());
        assert_eq!(studio.state.active_spread_index, 0);
        assert_eq!(studio.active_spread().unwrap().id, visible);
        assert_eq!(studio.pan_px, pan);
        assert!(studio.redo());
        assert_eq!(studio.state.active_spread_index, 1);
        assert_eq!(studio.active_spread().unwrap().id, visible);
    }

    #[test]
    fn undoing_a_new_spread_opens_a_neighbor_with_a_centered_view() {
        let mut studio = StudioSession::default();
        let previous_last = studio.state.spreads.last().unwrap().id.clone();
        studio.add_page();
        let new_spread = studio.active_spread().unwrap();
        assert_eq!(
            studio
                .state
                .spreads
                .iter()
                .filter(|spread| spread.id == new_spread.id)
                .count(),
            1
        );
        studio.pan_px = [180.0, 90.0];
        assert!(studio.undo());
        assert_eq!(studio.active_spread().unwrap().id, previous_last);
        assert_eq!(studio.pan_px, [0.0; 2]);
    }

    #[test]
    fn new_ids_follow_existing_numeric_ids_after_opening_a_project() {
        let mut studio = StudioSession::default();
        let mut opened = studio.state.clone();
        opened.spreads[0].id = "spread-4000".into();
        studio.replace_state(opened, None, "Opened test publication.");
        studio.add_page();
        assert_eq!(studio.active_spread().unwrap().id, "spread-4001");
    }

    #[test]
    fn preflight_error_count_updates_after_spread_edits_and_history_restore() {
        let mut studio = StudioSession::default();
        studio.state.active_spread_index = 1;
        studio.select_single(Some("elem-img-left"));
        let original_count = studio.preflight_error_count();
        let set_dpi = |studio: &mut StudioSession, dpi| {
            let CanvasElement::Image(image) = studio
                .active_spread_mut()
                .unwrap()
                .elements
                .iter_mut()
                .find(|element| element.id() == "elem-img-left")
                .unwrap()
            else {
                panic!("Expected the demo image");
            };
            image.actual_dpi = Some(dpi);
            studio.commit_frame_geometry("Changed the demo image resolution.");
            assert_eq!(
                studio.preflight_issues(),
                run_editor_preflight(&studio.state)
            );
        };
        set_dpi(&mut studio, 120.0);
        assert_eq!(studio.preflight_error_count(), original_count + 1);
        set_dpi(&mut studio, 200.0);
        assert_eq!(studio.preflight_error_count(), original_count);
        assert!(studio.undo());
        assert_eq!(studio.preflight_error_count(), original_count + 1);
        assert_eq!(
            studio.preflight_issues(),
            run_editor_preflight(&studio.state)
        );
        assert!(studio.redo());
        assert_eq!(studio.preflight_error_count(), original_count);
        assert_eq!(
            studio.preflight_issues(),
            run_editor_preflight(&studio.state)
        );
    }

    #[test]
    fn title_edit_preserves_layout_and_is_undoable() {
        let mut studio = StudioSession::default();
        let original = studio.state.settings.title.clone();
        let layout_revision = studio.layout_revision;
        let before = studio.history.current().unwrap().spreads.clone();
        studio.state.settings.title = "Revised title".into();
        studio.commit_title_edit();
        assert_eq!(studio.layout_revision, layout_revision);
        let after = &studio.history.current().unwrap().spreads;
        assert!(before.iter().zip(after).all(|(a, b)| Arc::ptr_eq(a, b)));
        assert!(studio.undo());
        assert_eq!(studio.state.settings.title, original);
    }

    #[test]
    fn alternative_text_edit_preserves_the_canvas_and_can_be_undone() {
        let mut studio = StudioSession::default();
        studio.state.active_spread_index = 1;
        let set_alt = |studio: &mut StudioSession, value: Option<String>| {
            let element = studio
                .active_spread_mut()
                .unwrap()
                .elements
                .iter_mut()
                .find(|item| item.id() == "elem-img-left")
                .unwrap();
            let CanvasElement::Image(image) = element else {
                panic!("Expected the demo image");
            };
            std::mem::replace(&mut image.alt_text, value)
        };
        let canvas_revision = studio.canvas_revision;
        let layout_revision = studio.layout_revision;
        let original = set_alt(&mut studio, Some("A printing press".into()));
        studio.commit_frame_metadata("Updated image alternative text.");
        assert_eq!(studio.canvas_revision, canvas_revision);
        assert_eq!(studio.layout_revision, layout_revision);
        assert!(studio.dirty);
        assert!(studio.undo());
        assert_eq!(set_alt(&mut studio, None), original);
        assert!(studio.redo());
        assert_eq!(
            set_alt(&mut studio, None).as_deref(),
            Some("A printing press")
        );
    }

    #[test]
    fn links_empty_continuation_without_discarding_overset_text() {
        let mut studio = StudioSession::default();
        let text = "A continuation should keep every word. ".repeat(75);
        let source = studio
            .add_text_frame(20.0, 40.0, 75.0, 18.0, &text)
            .unwrap();
        let destination = studio.add_text_frame(110.0, 40.0, 75.0, 21.0, "").unwrap();
        studio.link_empty_text_frame(&source, &destination).unwrap();
        let frames = &studio.active_spread().unwrap().elements;
        let head = frames.iter().find(|frame| frame.id() == source).unwrap();
        let tail = frames
            .iter()
            .find(|frame| frame.id() == destination)
            .unwrap();
        let (CanvasElement::Text(head), CanvasElement::Text(tail)) = (head, tail) else {
            panic!("Expected text frames");
        };
        assert_eq!(head.next_frame_id.as_deref(), Some(destination.as_str()));
        assert_eq!(tail.prev_frame_id.as_deref(), Some(source.as_str()));
        assert_eq!(head.story_end, tail.story_start);
        assert_eq!(tail.story_end, Some(text.chars().count()));
        assert!(!tail.text.is_empty());
        assert!(studio.undo());
    }

    #[test]
    fn active_spread_edit_shares_the_rest_of_the_book_and_can_be_undone() {
        let mut studio = StudioSession::default();
        let mut book = initial_editorial_state();
        book.active_spread_index = 0;
        book.spreads.resize(256, book.spreads[0].clone());
        studio.replace_state(book, None, "Opened large publication.");
        let previous = Arc::clone(&studio.history.current().unwrap().spreads[255]);
        let unchanged_elements = studio.state.spreads[255].elements.as_ptr();
        let original_elements = studio.state.spreads[0].elements.as_ptr();
        assert_eq!(
            studio.history.current().unwrap().spreads[0]
                .elements
                .as_ptr(),
            original_elements
        );
        let font_generation = studio.fonts.generation();
        let id = studio.active_spread().unwrap().elements[0].id().to_owned();
        let x = studio.active_spread().unwrap().elements[0].x();
        let y = studio.active_spread().unwrap().elements[0].y();
        studio.select_single(Some(&id));
        assert_eq!(studio.update_live_frame_position(x, y, false), Some(false));
        assert_eq!(studio.state.spreads[0].elements.as_ptr(), original_elements);
        assert!(studio.move_selected_live_mm(x + 5.0, 20.0, false));
        studio.commit_active_spread("Moved frame.");
        let edited_elements = studio.state.spreads[0].elements.as_ptr();
        assert_ne!(edited_elements, original_elements);
        assert!(Arc::ptr_eq(
            &previous,
            &studio.history.current().unwrap().spreads[255]
        ));
        assert_eq!(studio.active_spread().unwrap().elements[0].x(), x + 5.0);
        assert!(studio.undo());
        assert_eq!(studio.state.spreads[0].elements.as_ptr(), original_elements);
        assert_eq!(
            studio.state.spreads[255].elements.as_ptr(),
            unchanged_elements
        );
        assert_eq!(studio.fonts.generation(), font_generation);
        assert_eq!(studio.active_spread().unwrap().elements[0].x(), x);
        assert!(studio.redo());
        assert_eq!(studio.state.spreads[0].elements.as_ptr(), edited_elements);
        assert_eq!(
            studio.state.spreads[255].elements.as_ptr(),
            unchanged_elements
        );
        assert_eq!(studio.active_spread().unwrap().elements[0].x(), x + 5.0);
    }
}
