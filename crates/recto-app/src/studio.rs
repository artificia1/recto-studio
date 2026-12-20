mod find;
pub(crate) use find::{Replacements, Resume, SearchResults};
use std::cell::{Cell, Ref, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use arboard::Clipboard;
use recto_core::appearance::{Appearance, PasteboardTone, Theme};
use recto_core::book::{
    assemble_book, calculate_cover_spine_metrics, read_book_archive_value, BindingType,
    CoverSpineConfig, PaperStockPreset, RectoBook,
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
use recto_core::model::validation::validate_project_value;
use recto_core::persistence::{
    persist_file, persist_file_with, read_project_archive_from_reader, write_project_archive,
    RecoveryJournal,
};
use recto_core::preflight::{run_editor_preflight, run_frame_preflight, run_spread_preflight};
use recto_core::references::publication_headings;
use recto_core::scripting::run_user_script;
use recto_core::story::{apply_story_edit, edit_story, plain_story, story_text};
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
use recto_layout::fonts::{encode_base64, FontManager, LoadedFont};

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
    Templates,
    Setup,
}

impl RightTab {
    pub const ALL: [RightTab; 17] = [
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
        Self::Templates,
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
            Self::Templates => "Templates",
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
    History,
    Recovery,
}

#[derive(Clone)]
pub(crate) struct StudioSnapshot {
    label: Arc<str>,
    metadata: Arc<ProjectState>,
    spreads: Vec<Arc<Spread>>,
}

pub(crate) struct PreparedPublication {
    state: ProjectState,
    initial_snapshot: StudioSnapshot,
    next_id: u64,
    preflight_issues: Vec<PreflightIssue>,
    preflight_errors: usize,
    fonts: Option<PreparedFonts>,
    composed_head: Option<String>,
    book: Option<RectoBook>,
}

pub(crate) enum InterchangeFormat {
    Idml,
    Scribus,
    Indd,
    Pdf,
}

impl InterchangeFormat {
    pub(crate) fn from_path(path: &Path) -> Option<Self> {
        match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
            "idml" => Some(Self::Idml),
            "sla" | "gz" => Some(Self::Scribus),
            "indd" => Some(Self::Indd),
            "pdf" => Some(Self::Pdf),
            _ => None,
        }
    }

    pub(crate) fn read(self, path: &Path) -> Result<(PreparedPublication, String), String> {
        if matches!(self, Self::Pdf) {
            let limit = 128 * 1024 * 1024;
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
        let (state, message) = match self {
            Self::Idml => {
                let st = parse_idml_package(&bytes)?;
                (st, format!("Imported IDML {fname}."))
            }
            Self::Scribus => {
                let rep = parse_scribus_document(&bytes, fname)?;
                (
                    rep.project,
                    format!("Imported Scribus {fname} ({} items).", rep.imported),
                )
            }
            Self::Indd => {
                let st = parse_indd_to_project_state(&bytes, Some(fname))?;
                (st, format!("Recovered INDD text from {fname}."))
            }
            Self::Pdf => {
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
                (
                    project,
                    format!("Placed {pages} pages from {fname} as images."),
                )
            }
        };
        Ok((PreparedPublication::new(state), message))
    }
}

#[derive(Clone, Copy)]
pub(crate) enum TextFit {
    Frame,
    Copy,
}

pub(crate) struct TextFitRequest {
    frame: TextElement,
    spread: Spread,
    settings: DocumentSettings,
    paragraph_styles: Vec<recto_core::model::types::ParagraphStyle>,
    character_styles: Vec<recto_core::model::types::CharacterStyle>,
    fonts: Arc<FontManager>,
}

pub(crate) struct TextFitResult {
    frame: TextElement,
    message: String,
}

impl TextFitRequest {
    pub(crate) fn solve(mut self, mode: TextFit) -> Result<TextFitResult, String> {
        use recto_layout::{compose_footnotes, layout_story_paragraphs, StoryLayoutOptions};

        let content = recto_core::references::content_of(&self.frame);
        if story_text(&content).trim().is_empty() {
            return Err("The text frame is empty.".into());
        }
        let settings = &self.settings;
        let options = StoryLayoutOptions {
            obstacles: self.spread.elements.as_slice(),
            position_text: false,
            baseline_grid: settings
                .baseline_grid
                .enabled
                .then_some(&settings.baseline_grid),
        };
        let fits = |frame: &TextElement| {
            let compose = |reserve| {
                layout_story_paragraphs(
                    &content.paragraphs,
                    frame,
                    &self.paragraph_styles,
                    &self.character_styles,
                    &self.fonts,
                    reserve,
                    &options,
                )
            };
            let body = compose(0.0);
            if body.overset {
                return false;
            }
            if settings.footnotes.is_empty() {
                return true;
            }
            let notes = compose_footnotes(
                settings,
                frame,
                &content,
                &body.lines,
                &settings.footnotes,
                &[],
                &self.fonts,
            );
            !notes.overflow
                && notes.carry.is_empty()
                && (notes.reserved_height <= 0.0 || !compose(notes.reserved_height).overset)
        };
        let message = match mode {
            TextFit::Frame => {
                let mut low = 4.0;
                let mut high = self.frame.height.clamp(low, 10_000.0);
                self.frame.height = high;
                while !fits(&self.frame) {
                    low = high;
                    high = (high * 2.0).min(10_000.0);
                    if high == low {
                        return Err("The text could not fit at the current frame width.".into());
                    }
                    self.frame.height = high;
                }
                while high - low > 0.1 {
                    self.frame.height = (low + high) * 0.5;
                    if fits(&self.frame) {
                        high = self.frame.height;
                    } else {
                        low = self.frame.height;
                    }
                }
                let verified_height = high;
                self.frame.height = ((high + 0.25) * 10.0).ceil().min(100_000.0) / 10.0;
                if !fits(&self.frame) {
                    self.frame.height = verified_height;
                }
                format!("Fit frame to {:.1} mm high.", self.frame.height)
            }
            TextFit::Copy => {
                if fits(&self.frame) {
                    return Ok(TextFitResult {
                        frame: self.frame,
                        message: "The copy already fits.".into(),
                    });
                }
                self.frame.letter_spacing_pt -=
                    (0.20_f64).min((self.frame.letter_spacing_pt + 0.4).max(0.0));
                if !fits(&self.frame) {
                    self.frame.line_height -=
                        (0.05_f64).min((self.frame.line_height - 1.15).max(0.0));
                }
                if !fits(&self.frame) {
                    self.frame.font_size_pt -=
                        (0.50_f64).min((self.frame.font_size_pt - 6.0).max(0.0));
                }
                if !fits(&self.frame) {
                    return Err("Small type adjustments could not fit this story. Use Fit Frame to Content or continue it in another frame.".into());
                }
                "Copyfit applied. Frame dimensions and text are preserved.".into()
            }
        };
        Ok(TextFitResult {
            frame: self.frame,
            message,
        })
    }
}

struct PreparedFonts {
    manager: Arc<FontManager>,
    definitions: egui::FontDefinitions,
}

pub(crate) struct ImportedFont {
    asset: FontAsset,
    font: LoadedFont,
}

impl ImportedFont {
    pub(crate) fn read(path: &Path) -> Result<Self, String> {
        use std::io::Read;
        let file_name = path
            .file_name()
            .ok_or("Choose a font file.")?
            .to_string_lossy()
            .into_owned();
        const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;
        let file = std::fs::File::open(path).map_err(|error| error.to_string())?;
        let mut bytes = Vec::new();
        file.take(MAX_FILE_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| error.to_string())?;
        if bytes.len() as u64 > MAX_FILE_BYTES {
            return Err("Font files must be 64 MiB or smaller.".into());
        }
        if bytes.starts_with(b"ttcf") {
            return Err("Choose an individual font face in TTF or OTF format.".into());
        }
        let mut font = LoadedFont::from_bytes(file_name.clone(), bytes, Default::default())?;
        if font.permissions.no_embedding
            || font.permissions.bitmap_only
            || !font.permissions.editable
        {
            return Err(
                "This font's embedding permissions do not allow saving it in an editable project."
                    .into(),
            );
        }
        let original = font.display_name().unwrap_or_else(|| {
            path.file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        });
        let clean_name = original.replace(
            |ch: char| ch.is_control() || matches!(ch, ',' | '"' | '\'' | '\\'),
            " ",
        );
        let family: String = clean_name.trim().chars().take(200).collect();
        font.family = if family.is_empty() {
            "Imported Font".into()
        } else {
            family
        };
        let extension = if font.has_cff || font.has_cff2 {
            "otf"
        } else {
            "ttf"
        };
        let file_name = format!(
            "{}.{extension}",
            path.file_stem().unwrap_or_default().to_string_lossy()
        );
        let asset = FontAsset {
            family: font.family.clone(),
            file_name,
            data: encode_base64(&font.sfnt_bytes).into(),
            variations: None,
        };
        Ok(Self { asset, font })
    }
}

impl PreparedPublication {
    pub(crate) fn new(mut state: ProjectState) -> Self {
        share_embedded_artwork(&mut state);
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
            composed_head: None,
            book: None,
        }
    }

    pub(crate) fn prepare_fonts(&mut self, current: &FontManager, system: &SystemFontBlobs) {
        if self.fonts.is_some() {
            return;
        }
        let manager = Arc::new(current.snapshot());
        let definitions = prepare_editor_fonts(&self.state, system, &manager);
        self.fonts = Some(PreparedFonts {
            manager,
            definitions,
        });
    }

    pub(crate) fn prepare_shared(
        mut state: ProjectState,
        current: &FontManager,
        system: &SystemFontBlobs,
    ) -> Self {
        let manager = Arc::new(current.snapshot());
        let definitions = prepare_editor_fonts(&state, system, &manager);
        // Collaborative text stores an authoritative manuscript at the head.
        // Rebuild local text slices before showing or exporting the document.
        let mut replacements = Vec::new();
        {
            let index = recto_core::story::index_story_frames(&state.spreads);
            for head in index
                .values()
                .filter(|frame| frame.prev_frame_id.is_none() && frame.next_frame_id.is_some())
            {
                let chain = recto_core::story::story_frames_from_index(&index, &head.id);
                let content = recto_core::references::content_of(head);
                let paragraphs = recto_layout::story_layout::StoryParagraphIndex::new(&content);
                let ranges = paragraphs.reflow_ranges(
                    &chain,
                    &state.paragraph_styles,
                    state.character_styles.as_deref().unwrap_or_default(),
                    &manager,
                );
                let last = chain.len().saturating_sub(1);
                for (position, (frame, range)) in chain.iter().zip(ranges).enumerate() {
                    let end = if position == last {
                        paragraphs.len()
                    } else {
                        range.end
                    };
                    let slice = recto_core::model::types::StoryContent {
                        version: content.version,
                        paragraphs: paragraphs.slice(range.start, end),
                    };
                    replacements.push((frame.id.clone(), range.start, end, slice));
                }
            }
        }
        let mut replacements: HashMap<_, _> = replacements
            .into_iter()
            .map(|(id, start, end, slice)| (id, (start, end, slice)))
            .collect();
        for spread in &mut state.spreads {
            for element in &mut spread.elements {
                if let CanvasElement::Text(frame) = element {
                    if let Some((start, end, slice)) = replacements.remove(&frame.id) {
                        frame.text = story_text(&slice);
                        frame.story_start = Some(start);
                        frame.story_end = Some(end);
                        frame.text_content = Some(slice.clone());
                        if frame.prev_frame_id.is_some() {
                            frame.story_content = Some(slice);
                            frame.raw_story_text = None;
                        }
                    }
                }
            }
        }
        let mut publication = Self::new(state);
        publication.fonts = Some(PreparedFonts {
            manager,
            definitions,
        });
        publication
    }

    fn from_manuscript(
        state: ProjectState,
        fonts: Arc<FontManager>,
        system: &SystemFontBlobs,
    ) -> Self {
        let mut publication = Self::new(state);
        publication.composed_head = publication
            .state
            .spreads
            .first()
            .and_then(|spread| spread.elements.first())
            .and_then(|element| match element {
                CanvasElement::Text(frame) if frame.next_frame_id.is_some() => {
                    Some(frame.id.clone())
                }
                _ => None,
            });
        let definitions = build_egui_font_definitions(
            system,
            publication
                .state
                .embedded_fonts
                .as_deref()
                .unwrap_or_default(),
            &fonts,
        );
        publication.fonts = Some(PreparedFonts {
            manager: fonts,
            definitions,
        });
        publication
    }
}

// Slice parsing avoids per-byte reader overhead on embedded artwork. Keep
// the transient input buffer bounded, even when a file grows during a read.
fn read_json_file(path: &Path) -> Result<serde_json::Value, String> {
    use std::io::{BufReader, Read};
    const BUFFER_LIMIT: u64 = 32 * 1024 * 1024;
    let mut file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let parse_error = |e| format!("Invalid project JSON: {e}");
    if let Ok(meta) = file.metadata() {
        if meta.is_file() && meta.len() < BUFFER_LIMIT {
            let mut bytes = Vec::with_capacity(meta.len() as usize + 1);
            file.by_ref()
                .take(BUFFER_LIMIT)
                .read_to_end(&mut bytes)
                .map_err(|e| e.to_string())?;
            if bytes.len() < BUFFER_LIMIT as usize {
                return serde_json::from_slice(&bytes).map_err(parse_error);
            }
            return serde_json::from_reader(bytes.as_slice().chain(BufReader::new(file)))
                .map_err(parse_error);
        }
    }
    serde_json::from_reader(BufReader::with_capacity(128 * 1024, file)).map_err(parse_error)
}

fn share_embedded_artwork(state: &mut ProjectState) {
    let mut sources = std::collections::HashSet::<Arc<str>>::new();
    let mut shared_source = |element: &CanvasElement| {
        let CanvasElement::Image(image) = element else {
            return None;
        };
        if !image.src.starts_with("data:") {
            return None;
        }
        if let Some(source) = sources.get(&image.src) {
            return (!Arc::ptr_eq(source, &image.src)).then(|| Arc::clone(source));
        }
        sources.insert(Arc::clone(&image.src));
        None
    };
    for spread in &mut state.spreads {
        for index in 0..spread.elements.len() {
            if let Some(source) = shared_source(&spread.elements[index]) {
                if let CanvasElement::Image(image) = &mut spread.elements[index] {
                    image.src = source;
                }
            }
        }
    }
    for element in state
        .master_spreads
        .iter_mut()
        .flat_map(|master| &mut master.elements)
    {
        if let Some(source) = shared_source(element) {
            if let CanvasElement::Image(image) = element {
                image.src = source;
            }
        }
    }
}

fn prepare_editor_fonts(
    state: &ProjectState,
    system: &SystemFontBlobs,
    manager: &FontManager,
) -> egui::FontDefinitions {
    let embedded = state.embedded_fonts.as_deref().unwrap_or_default();
    manager.reset_document_fonts(embedded);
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

    pub(crate) fn into_project(self) -> ProjectState {
        let mut state = Arc::unwrap_or_clone(self.metadata);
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
        // The metadata contains styles, master pages, comments and revisions.
        // Keep one immutable copy while edits only touch spread contents.
        let metadata = match previous {
            Some(old) if old.metadata.as_ref() == state => Arc::clone(&old.metadata),
            _ => Arc::new(state.clone()),
        };
        // General captures compare each spread they can match. The active-only
        // fast path still requires a stable spread count and ordering.
        let edited_spread = edited_spread
            .filter(|_| previous.is_some_and(|snapshot| snapshot.spreads.len() == spreads.len()));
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
            label: Arc::from("Initial state"),
            metadata,
            spreads: spreads_in_history,
        }
    }

    fn restore(self, live: &mut ProjectState) -> Vec<usize> {
        let mut previous = std::mem::take(&mut live.spreads).into_iter();
        let mut changed = Vec::new();
        if self.metadata.as_ref() != live {
            *live = Arc::unwrap_or_clone(self.metadata);
        }
        live.spreads = self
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
    let mut length = 0;
    persist_file_with(path, None, |file| {
        if is_archive {
            length = write_project_archive(state, file)?;
            return Ok(());
        }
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

#[cfg_attr(test, derive(PartialEq))]
pub(crate) struct LinkedTextEdit {
    frames: Vec<LinkedFrameUpdate>,
    thread: Vec<(usize, usize)>,
    element_id: String,
    head_id: String,
}

impl LinkedTextEdit {
    pub(crate) fn still_matches(&self, original: &ProjectState, live: &ProjectState) -> bool {
        original.paragraph_styles == live.paragraph_styles
            && original.character_styles == live.character_styles
            && original.layers == live.layers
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

#[cfg_attr(test, derive(PartialEq))]
struct LinkedFrameUpdate {
    spread: usize,
    element: usize,
    range: std::ops::Range<usize>,
    // A shifted continuation needs only new character offsets.
    content: Option<LinkedFrameContent>,
}

#[cfg_attr(test, derive(PartialEq))]
struct LinkedFrameContent {
    text: String,
    slice: recto_core::model::types::StoryContent,
    source: Option<(String, recto_core::model::types::StoryContent)>,
}

#[derive(Default)]
struct SelectedFrameIndices {
    revision: Option<(u64, usize, usize)>,
    ids: Vec<String>,
    indices: Vec<(usize, usize)>,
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
    last_frame_index: Cell<Option<usize>>,
    selected_frame_indices: RefCell<SelectedFrameIndices>,
    snap_targets: Option<(u64, usize, SnapTargets)>,
    pub active_guides: Vec<SnapGuide>,
    pub show_guides: bool,
    pub pdf_proof_mode: bool,
    pub(crate) fast_display: bool,
    pub(crate) preview_plate: crate::gpu_canvas::Plate,
    pub(crate) tac_overlay: bool,
    pub zoom: f32,
    pub pan_px: [f32; 2],
    preflight_issues: Vec<PreflightIssue>,
    preflight_errors: usize,
    pub status_message: String,
    pub canvas_revision: u64,
    metadata_revision: u64,
    pub(crate) document_generation: u64,
    pub(crate) collaboration_id_prefix: Option<String>,
    pub(crate) layout_revision: u64,
    linked_reflow_stamp: Option<(u64, u64, String)>,
    pub(crate) preserved_spread_layout: Option<(u64, usize)>,

    // Interactive dialog / panel buffers
    pub find_query: String,
    pub replace_text: String,
    pub find_case_sensitive: bool,
    pub quick_apply_filter: String,
    pub new_title: String,
    pub new_preset: PagePreset,
    pub new_facing: bool,
    pub(crate) new_pages: u32,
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
            last_frame_index: Cell::new(None),
            selected_frame_indices: RefCell::default(),
            active_guides: Vec::new(),
            snap_targets: None,
            show_guides: true,
            pdf_proof_mode: false,
            fast_display: false,
            preview_plate: Default::default(),
            tac_overlay: false,
            zoom: 1.0,
            pan_px: [0.0, 0.0],
            preflight_errors: count_preflight_errors(&issues),
            preflight_issues: issues,
            status_message: "Pure-Rust GPU Studio ready.".into(),
            canvas_revision: 1,
            metadata_revision: 0,
            collaboration_id_prefix: None,
            document_generation: 0,
            linked_reflow_stamp: None,
            layout_revision: 1,
            preserved_spread_layout: None,
            find_query: String::new(),
            replace_text: String::new(),
            find_case_sensitive: false,
            quick_apply_filter: String::new(),
            new_title: "Untitled Publication".into(),
            new_preset: PagePreset::BookTrade6x9,
            new_facing: true,
            new_pages: 1,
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

    fn frame_index_in(&self, spread: &Spread, id: &str) -> Option<usize> {
        if let Some(index) = self.last_frame_index.get() {
            if spread
                .elements
                .get(index)
                .is_some_and(|frame| frame.id() == id)
            {
                return Some(index);
            }
        }
        // The index is only a hint. Selection, undo, and stacking changes may
        // replace or reorder the element list without updating it.
        let index = spread.elements.iter().position(|frame| frame.id() == id);
        self.last_frame_index.set(index);
        index
    }

    pub(crate) fn frame_in<'a>(&self, spread: &'a Spread, id: &str) -> Option<&'a CanvasElement> {
        spread.elements.get(self.frame_index_in(spread, id)?)
    }

    pub(crate) fn selected_frame_indices(&self, spread: &Spread) -> Ref<'_, [(usize, usize)]> {
        {
            let mut cache = self.selected_frame_indices.borrow_mut();
            let revision = (
                self.canvas_revision,
                self.state.active_spread_index,
                spread.elements.len(),
            );
            if cache.revision != Some(revision)
                || cache.ids != self.selected_ids
                || cache.indices.iter().any(|&(index, rank)| {
                    spread
                        .elements
                        .get(index)
                        .is_none_or(|frame| frame.id() != self.selected_ids[rank])
                })
            {
                cache.revision = Some(revision);
                cache.ids.clone_from(&self.selected_ids);
                cache.indices.clear();
                let mut priorities = HashMap::with_capacity(self.selected_ids.len());
                for (rank, id) in self.selected_ids.iter().enumerate() {
                    priorities.entry(id.as_str()).or_insert(rank);
                }
                cache
                    .indices
                    .extend(
                        spread
                            .elements
                            .iter()
                            .enumerate()
                            .filter_map(|(index, frame)| {
                                priorities.get(frame.id()).map(|&rank| (index, rank))
                            }),
                    );
            }
        }
        Ref::map(self.selected_frame_indices.borrow(), |cache| {
            cache.indices.as_slice()
        })
    }

    pub(crate) fn active_frame(&self, id: &str) -> Option<&CanvasElement> {
        self.frame_in(self.active_spread()?, id)
    }

    pub(crate) fn selected_frame(&self) -> Option<&CanvasElement> {
        self.active_frame(self.first_selected_id()?)
    }

    pub(crate) fn active_frame_mut(&mut self, id: &str) -> Option<&mut CanvasElement> {
        let index = self.frame_index_in(self.active_spread()?, id)?;
        self.active_spread_mut()?.elements.get_mut(index)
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

    pub(crate) fn focus_selected_frame(&mut self, id: &str) {
        match self.selected_ids.iter().position(|selected| selected == id) {
            Some(0) => {}
            Some(index) => {
                self.selected_ids[..=index].rotate_right(1);
                self.state.selected_element_id = Some(id.to_owned());
                self.state
                    .selected_element_ids
                    .clone_from(&self.selected_ids);
                self.snap_targets = None;
            }
            None => self.select_single(Some(id)),
        }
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

    pub(crate) fn active_frame_layout_editable(&self, id: &str) -> bool {
        self.active_frame(id)
            .is_some_and(|frame| crate::canvas::element_layout_editable(frame, &self.state.layers))
    }

    pub(crate) fn prepare_text_fit(&self, id: &str) -> Result<TextFitRequest, String> {
        let spread = self
            .active_spread()
            .ok_or("Open a spread to fit a frame.")?;
        let element = spread
            .elements
            .iter()
            .find(|element| element.id() == id)
            .ok_or("Select a text frame.")?;
        let CanvasElement::Text(frame) = element else {
            return Err("Select a text frame.".into());
        };
        if !crate::canvas::element_layout_editable(element, &self.state.layers) {
            return Err("Unlock the frame before fitting text.".into());
        }
        if frame.prev_frame_id.is_some() || frame.next_frame_id.is_some() {
            return Err("Fit commands apply to unthreaded frames.".into());
        }
        if !frame.height.is_finite() || !frame.width.is_finite() || frame.width <= 0.0 {
            return Err("Set valid dimensions before fitting text.".into());
        }
        Ok(TextFitRequest {
            frame: frame.as_ref().clone(),
            spread: spread.clone(),
            settings: self.state.settings.clone(),
            paragraph_styles: self.state.paragraph_styles.clone(),
            character_styles: self.state.character_styles.clone().unwrap_or_default(),
            fonts: Arc::clone(&self.fonts),
        })
    }

    pub(crate) fn apply_text_fit(&mut self, result: TextFitResult) -> Option<String> {
        let id = result.frame.id.clone();
        if !self.active_frame_layout_editable(&id) {
            return None;
        }
        let CanvasElement::Text(current) = self
            .active_spread_mut()?
            .elements
            .iter_mut()
            .find(|element| element.id() == id)?
        else {
            return None;
        };
        let changed = **current != result.frame;
        if changed {
            **current = result.frame;
            self.layout_revision += 1;
            self.record_frame_change(result.message);
            self.refresh_frame_preflight(&id);
            Some(id)
        } else {
            self.status_message = result.message;
            None
        }
    }

    pub(crate) fn set_frame_lock(&mut self, id: &str, lock: crate::canvas::FrameLock) {
        let Some(element) = self.active_spread_mut().and_then(|spread| {
            spread
                .elements
                .iter_mut()
                .find(|element| element.id() == id)
        }) else {
            return;
        };
        if crate::canvas::FrameLock::of(element) == lock {
            return;
        }
        lock.apply(element);
        self.retain_selectable_frames();
        self.record_frame_change("Updated frame protection.");
    }

    pub(crate) fn set_frame_reading_order(&mut self, id: &str, value: Option<u32>) {
        let layers = &self.state.layers;
        let Some(element) = self
            .state
            .spreads
            .get_mut(self.state.active_spread_index)
            .and_then(|spread| {
                spread
                    .elements
                    .iter_mut()
                    .find(|element| element.id() == id)
            })
            .filter(|element| crate::canvas::element_layout_editable(element, layers))
        else {
            return;
        };
        let order = match element {
            CanvasElement::Text(frame) => &mut frame.reading_order,
            CanvasElement::Image(frame) => &mut frame.reading_order,
            CanvasElement::Shape(frame) => &mut frame.reading_order,
            CanvasElement::Path(frame) => &mut frame.reading_order,
            CanvasElement::Table(frame) => &mut frame.reading_order,
        };
        if *order != value {
            *order = value;
            self.commit_frame_metadata("Updated EPUB reading order.");
        }
    }

    pub(crate) fn apply_frame_paragraph_style(
        &mut self,
        id: &str,
        style: Option<String>,
    ) -> Result<(), String> {
        if !self.active_frame_layout_editable(id) {
            return Err("Unlock the frame before applying a style.".into());
        }
        let Some(CanvasElement::Text(frame)) = self.active_spread_mut().and_then(|spread| {
            spread
                .elements
                .iter_mut()
                .find(|element| element.id() == id)
        }) else {
            return Err("Select a text frame to apply a paragraph style.".into());
        };
        if frame.prev_frame_id.is_some() || frame.next_frame_id.is_some() {
            return Err("Apply a paragraph style to threaded text in Story Editor.".into());
        }
        let mut content = recto_core::references::content_of(frame);
        if frame.paragraph_style_id == style
            && content
                .paragraphs
                .iter()
                .all(|paragraph| paragraph.style_id == style)
        {
            return Ok(());
        }
        for paragraph in &mut content.paragraphs {
            paragraph.style_id.clone_from(&style);
        }
        frame.paragraph_style_id = style;
        frame.story_content = Some(content.clone());
        frame.text_content = Some(content);
        self.commit_frame_typography("Updated paragraph style.");
        Ok(())
    }

    pub(crate) fn arrange_frame(&mut self, id: &str, front: bool) {
        use crate::canvas::{element_layout_editable, element_z_index};

        let layers = &self.state.layers;
        let Some(spread) = self.state.spreads.get_mut(self.state.active_spread_index) else {
            return;
        };
        let Some(index) = spread
            .elements
            .iter()
            .position(|element| element.id() == id)
        else {
            return;
        };
        if !element_layout_editable(&spread.elements[index], layers) {
            return;
        }
        // Stable z-order sorting uses storage order to break ties. Move to the
        // corresponding end as well, including at the integer boundary.
        let last = spread.elements.len() - 1;
        let boundary = if front { last } else { 0 };
        let first_z = element_z_index(&spread.elements[index]);
        let target_z = spread
            .elements
            .iter()
            .map(element_z_index)
            .fold(
                first_z,
                |z, other| {
                    if front {
                        z.max(other)
                    } else {
                        z.min(other)
                    }
                },
            );
        if target_z == first_z && boundary == index {
            return;
        }
        let mut element = spread.elements.remove(index);
        match &mut element {
            CanvasElement::Text(frame) => frame.z_index = target_z,
            CanvasElement::Image(frame) => frame.z_index = target_z,
            CanvasElement::Shape(frame) => frame.z_index = target_z,
            CanvasElement::Path(frame) => frame.z_index = target_z,
            CanvasElement::Table(frame) => frame.z_index = target_z,
        }
        spread.elements.insert(boundary, element);
        self.record_frame_change(if front {
            "Brought frame to front."
        } else {
            "Sent frame to back."
        });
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
        self.push_edit(msg.into(), None);
    }

    fn push_edit(&mut self, message: String, edited_spread: Option<usize>) {
        let mut snapshot =
            StudioSnapshot::capture(&mut self.state, self.history.current(), edited_spread);
        snapshot.label = Arc::from(message.as_str());
        self.history.push(snapshot);
        self.status_message = message;
    }

    pub(crate) fn commit_layer_change(&mut self) {
        // Editor preflight checks physical frame data. Layer flags don't
        // affect those findings, so reuse both the findings and spread snapshots.
        self.canvas_revision += 1;
        self.layout_revision += 1;
        self.commit_frame_metadata("Updated layer settings.");
    }

    pub(crate) fn commit_title_edit(&mut self) {
        self.dirty = true;
        self.canvas_revision += 1;
        // A title edit changes export metadata and running title tokens. All
        // spreads except the active one can still share their previous snapshot.
        let active = self.state.active_spread_index;
        self.push_edit("Renamed publication.".into(), Some(active));
    }

    pub fn commit_active_spread(&mut self, msg: impl Into<String>) {
        self.layout_revision += 1;
        self.record_frame_change(msg);
        self.refresh_active_spread_preflight();
    }

    pub(crate) fn commit_frame_typography(&mut self, msg: impl Into<String>) {
        self.commit_frame_layout_edit(msg, true);
    }

    pub(crate) fn commit_frame_geometry(&mut self, msg: impl Into<String>) {
        self.commit_frame_layout_edit(msg, false);
    }

    pub(crate) fn commit_frame_opacity(&mut self) {
        if let Some(id) = self.first_selected_id().map(str::to_owned) {
            self.commit_frame_appearance(&id, "Updated opacity.");
        }
    }

    pub(crate) fn commit_frame_appearance(&mut self, id: &str, message: &str) {
        let previous_revision = self.canvas_revision;
        self.record_frame_change(message);
        // Paint-only edits preserve line breaks. Advance a current stamp
        // without reviving one invalidated by an earlier layout edit.
        if let Some((revision, _, _)) = &mut self.linked_reflow_stamp {
            if *revision == previous_revision {
                *revision = self.canvas_revision;
            }
        }
        self.refresh_frame_preflight(id);
    }

    pub(crate) fn set_frame_blend(&mut self, id: &str, blend: Option<String>) {
        if !self.active_frame_layout_editable(id) {
            return;
        }
        let Some(element) = self.active_spread_mut().and_then(|spread| {
            spread
                .elements
                .iter_mut()
                .find(|element| element.id() == id)
        }) else {
            return;
        };
        let mode = match element {
            CanvasElement::Text(frame) => &mut frame.blend_mode,
            CanvasElement::Image(frame) => &mut frame.blend_mode,
            CanvasElement::Shape(frame) => &mut frame.blend_mode,
            CanvasElement::Path(frame) => &mut frame.blend_mode,
            CanvasElement::Table(frame) => &mut frame.blend_mode,
        };
        if *mode != blend {
            *mode = blend;
            self.commit_frame_appearance(id, "Updated object blend.");
        }
    }

    pub(crate) fn commit_footnote_style(&mut self) {
        self.invalidate_layout();
        self.commit_frame_metadata("Updated footnote style.");
    }

    fn commit_frame_layout_edit(&mut self, msg: impl Into<String>, typography: bool) {
        if typography
            || self.selected_text_dimensions_changed()
            || self.selected_text_can_snap()
            || self.active_spread_has_wrap()
        {
            self.layout_revision += 1;
        }
        self.record_frame_change(msg);
        if let Some(id) = self.first_selected_id().map(str::to_owned) {
            self.refresh_frame_preflight(&id);
        } else {
            self.refresh_active_spread_preflight();
        }
    }

    fn selected_text_dimensions_changed(&self) -> bool {
        let Some(CanvasElement::Text(frame)) = self.selected_frame() else {
            return false;
        };
        self.history
            .current()
            .and_then(|snapshot| snapshot.spreads.get(self.state.active_spread_index))
            .and_then(|spread| self.frame_in(spread, &frame.id))
            .is_some_and(|previous| {
                (previous.width(), previous.height()) != (frame.width, frame.height)
            })
    }

    fn selected_text_can_snap(&self) -> bool {
        self.state.settings.baseline_grid.enabled
            && matches!(self.selected_frame(), Some(CanvasElement::Text(frame))
                if frame.snap_to_baseline == Some(true)
                    || self.state.paragraph_styles.iter().any(|style| style.snap_to_baseline))
    }

    fn active_spread_has_wrap(&self) -> bool {
        self.active_spread().is_some_and(|spread| {
            spread.elements.iter().any(crate::canvas::has_text_wrap)
                || self
                    .state
                    .master_spreads
                    .iter()
                    .any(|master| master.elements.iter().any(crate::canvas::has_text_wrap))
        })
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

    fn shift_preflight_spreads(&mut self, start: usize, delta: isize) {
        let first = self
            .preflight_issues
            .partition_point(|issue| issue.spread_index < start);
        for issue in &mut self.preflight_issues[first..] {
            let index = issue
                .spread_index
                .checked_add_signed(delta)
                .expect("shifted preflight spread index is valid");
            // Editor finding IDs use preflight-kind-spread-frame.
            let mut parts = issue.id.splitn(4, '-');
            if let (Some("preflight"), Some(kind), Some(_), Some(frame)) =
                (parts.next(), parts.next(), parts.next(), parts.next())
            {
                issue.id = format!("preflight-{kind}-{index}-{frame}");
            }
            issue.spread_index = index;
            if self.state.spreads[index].pages.is_empty() {
                issue.page_number = Some(index as u32 + 1);
            }
        }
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
        let moved_image = matches!(self.selected_frame(), Some(CanvasElement::Image(_)));
        if moved_image || self.selected_text_can_snap() || self.active_spread_has_wrap() {
            self.commit_frame_geometry(msg);
        } else {
            self.record_frame_change(msg);
        }
    }

    fn record_frame_change(&mut self, msg: impl Into<String>) {
        self.canvas_revision += 1;
        self.commit_frame_metadata(msg);
    }

    // Alt text and reading order can change without repainting the canvas.
    // A pending file operation still needs to detect those edits.
    pub(crate) fn document_revision(&self) -> (u64, u64) {
        (self.canvas_revision, self.metadata_revision)
    }

    pub(crate) fn commit_frame_metadata(&mut self, msg: impl Into<String>) {
        self.metadata_revision += 1;
        self.dirty = true;
        let index = self.state.active_spread_index;
        self.push_edit(msg.into(), Some(index));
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
        if !self.active_frame_layout_editable(id) {
            return Err("Unlock the image frame before replacing its artwork.".into());
        }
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
        image.alpha_contour = None;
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
        let manager = Arc::new(self.fonts.snapshot());
        self.font_defs = prepare_editor_fonts(&self.state, &self.system_fonts, &manager);
        self.fonts = manager;
        self.fonts_dirty = true;
    }

    pub(crate) fn add_document_font(&mut self, mut imported: ImportedFont) {
        let embedded = self.state.embedded_fonts.get_or_insert_with(Vec::new);
        if let Some(existing) = embedded.iter().find(|asset| {
            asset.file_name == imported.asset.file_name && asset.data == imported.asset.data
        }) {
            self.status_message =
                format!("{} is already available in this document.", existing.family);
            return;
        }
        let base = imported.asset.family.clone();
        let mut suffix = 2;
        while embedded
            .iter()
            .any(|asset| asset.family.eq_ignore_ascii_case(&imported.asset.family))
            || self.fonts.has_exact_family(&imported.asset.family)
        {
            imported.asset.family = format!("{base} ({suffix})");
            suffix += 1;
        }
        let family = imported.asset.family.clone();
        imported.font.family.clone_from(&family);
        let manager = Arc::new(self.fonts.snapshot());
        manager.register_loaded_font(imported.font);
        embedded.push(imported.asset);
        self.font_defs = build_egui_font_definitions(&self.system_fonts, embedded, &manager);
        self.fonts = manager;
        self.fonts_dirty = true;
        self.record_document_change(format!("Imported {family}. Choose it under Typeface."));
    }

    pub(crate) fn history_entries(
        &self,
    ) -> impl DoubleEndedIterator<Item = &str> + ExactSizeIterator {
        self.history.entries().map(|entry| entry.label.as_ref())
    }

    pub(crate) fn history_position(&self) -> usize {
        self.history
            .position()
            .expect("editor history is initialized")
    }

    pub(crate) fn jump_to_edit(&mut self, index: usize) -> bool {
        let Some(snapshot) = self.history.jump_to(index) else {
            return false;
        };
        let message = format!("History · {}", snapshot.label);
        self.restore_history(snapshot, &message);
        true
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
        self.book_manifest = publication.book;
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
        self.selected_ids
            .clone_from(&self.state.selected_element_ids);
        if self.selected_ids.is_empty() {
            self.selected_ids
                .extend(self.state.selected_element_id.iter().cloned());
        }
        self.retain_selectable_frames();
        self.preflight_issues = publication.preflight_issues;
        self.preflight_errors = publication.preflight_errors;
        self.invalidate_layout();
        self.linked_reflow_stamp = publication
            .composed_head
            .map(|head| (self.canvas_revision, self.fonts.generation(), head));
        self.status_message = msg.into();
    }

    pub(crate) fn apply_shared_publication(
        &mut self,
        publication: PreparedPublication,
        joining: bool,
    ) {
        let old_spread = self.active_spread().map(|spread| spread.id.clone());
        let selected = self.selected_ids.clone();
        let path = if joining {
            None
        } else {
            self.current_file.clone()
        };
        let pan = self.pan_px;
        let generation = self.document_generation;
        let font_cache = (!joining
            && self.state.embedded_fonts == publication.state.embedded_fonts)
            .then(|| {
                (
                    Arc::clone(&self.fonts),
                    self.font_defs.clone(),
                    self.fonts_dirty,
                )
            });
        self.replace_prepared_publication(
            publication,
            path,
            "Received shared publication changes.",
        );
        if let Some((manager, definitions, dirty)) = font_cache {
            self.fonts = manager;
            self.font_defs = definitions;
            self.fonts_dirty = dirty;
        }
        if !joining {
            self.document_generation = generation;
            if let Some(index) = old_spread
                .and_then(|id| self.state.spreads.iter().position(|spread| spread.id == id))
            {
                self.state.active_spread_index = index;
                self.pan_px = pan;
                self.selected_ids = selected;
                self.retain_selectable_frames();
            }
        }
        self.dirty = true;
    }

    pub fn new_publication(&mut self, title: &str, preset: PagePreset, facing: bool) {
        self.create_blank_publication(title, preset, facing, 1);
    }

    pub(crate) fn create_blank_publication(
        &mut self,
        title: &str,
        preset: PagePreset,
        facing: bool,
        pages: u32,
    ) {
        use recto_core::model::defaults::{
            default_conditions, default_master_spreads, default_object_styles,
            default_paragraph_styles,
        };
        let dim = recto_core::model::types::page_preset_dimension(&preset);
        let title = title.trim();
        let mut spreads = Vec::<Spread>::new();
        for n in 1..=pages.clamp(1, 500) {
            let side = if !facing {
                "single"
            } else if n % 2 == 0 {
                "left"
            } else {
                "right"
            };
            let page = Page {
                id: format!("page-{n}"),
                page_number: n,
                side: side.into(),
                section: None,
            };
            if facing && n > 1 && n % 2 == 1 {
                spreads.last_mut().unwrap().pages.push(page);
            } else {
                spreads.push(Spread {
                    id: format!("spread-{}", spreads.len() + 1),
                    spread_index: spreads.len() as i32,
                    pages: vec![page],
                    elements: Default::default(),
                    master_spread_id: None,
                    detached_master_element_ids: None,
                });
            }
        }
        let state = ProjectState {
            settings: DocumentSettings {
                title: title.into(),
                preset,
                width_mm: dim.width_mm,
                height_mm: dim.height_mm,
                facing_pages: facing,
                ..Default::default()
            },
            spreads,
            paragraph_styles: default_paragraph_styles(),
            master_spreads: default_master_spreads(),
            object_styles: Some(default_object_styles()),
            conditions: Some(default_conditions()),
            ..Default::default()
        };
        self.replace_state(state, None, format!("Created “{title}”."));
        self.pan_px = [0.0; 2];
        self.zoom = 1.0;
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
        self.record_document_change(format!("Added template spread ({template_id})."));
        self.refresh_active_spread_preflight();
        Ok(())
    }

    pub(crate) fn read_project_path(path: &Path) -> Result<ProjectState, String> {
        if path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("rectoarchive"))
        {
            let file = std::fs::File::open(path)
                .map_err(|error| format!("Failed reading project: {error}"))?;
            return read_project_archive_from_reader(std::io::BufReader::new(file));
        }
        let value =
            read_json_file(path).map_err(|error| format!("Failed reading project: {error}"))?;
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
        fonts: Arc<FontManager>,
        system: &SystemFontBlobs,
    ) -> Result<(PreparedPublication, String), String> {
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
            &fonts,
            500,
        )?;
        let pages = book.spreads.len();
        Ok((
            PreparedPublication::from_manuscript(book, fonts, system),
            format!("Imported {fname} into {pages} editable pages."),
        ))
    }

    pub fn import_path(&mut self, path: &Path) -> Result<(), String> {
        if Self::is_manuscript_path(path) {
            let (book, message) = Self::read_manuscript_path(
                path,
                self.state.settings.clone(),
                self.state.embedded_fonts.clone(),
                Arc::clone(&self.fonts),
                &self.system_fonts,
            )?;
            self.replace_prepared_publication(book, None, message);
            return Ok(());
        }
        if let Some(format) = InterchangeFormat::from_path(path) {
            let (publication, message) = format.read(path)?;
            self.replace_prepared_publication(publication, None, message);
            return Ok(());
        }
        let ext = path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let fname = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("import");
        match ext.as_str() {
            "rectobook" => {
                let count = self.open_book_archive_path(path)?;
                self.status_message = format!("Opened book archive {fname} ({count} chapters).");
            }
            "csv" | "tsv" => {
                self.import_dataset_path(path)?;
            }
            "xlf" | "xliff" => {
                let xml = std::fs::read_to_string(path).map_err(|error| {
                    if error.kind() == std::io::ErrorKind::InvalidData {
                        "XLIFF file must be valid UTF-8.".to_string()
                    } else {
                        format!("Failed reading input: {error}")
                    }
                })?;
                self.import_xliff_string(&xml)?;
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
        self.record_document_change(format!(
            "Imported spread layout into Spread {}.",
            new_idx + 1
        ));
        self.refresh_active_spread_preflight();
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
        if let Some(session) = &self.collaboration_id_prefix {
            format!("{prefix}-{session}-{n}")
        } else {
            format!("{prefix}-{n}")
        }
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
            drop_cap_lines: Some(0),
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
        let sp_idx = self.state.active_spread_index;
        let (index, (x, y)) = self.resolve_frame_move(abs_x_mm, abs_y_mm, snap)?;
        let current = &self.state.spreads[sp_idx].elements[index];
        if (x, y) == (current.x(), current.y()) {
            return Some(false);
        }
        set_element_bounds(
            &mut self.state.spreads[sp_idx].elements[index],
            x,
            y,
            None,
            None,
        );
        Some(true)
    }

    pub(crate) fn preview_frame_move(&mut self, x: f64, y: f64, snap: bool) -> Option<(f64, f64)> {
        self.resolve_frame_move(x, y, snap)
            .map(|(_, position)| position)
    }

    fn resolve_frame_move(
        &mut self,
        abs_x_mm: f64,
        abs_y_mm: f64,
        snap: bool,
    ) -> Option<(usize, (f64, f64))> {
        let sel_id = self.first_selected_id()?;
        let sp_idx = self.state.active_spread_index;
        let spread = self.state.spreads.get(sp_idx)?;
        let element_index = self.frame_index_in(spread, sel_id)?;
        let el = &spread.elements[element_index];
        if !crate::canvas::element_layout_editable(el, &self.state.layers) {
            return None;
        }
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
        Some((element_index, (nx, ny)))
    }

    pub fn resize_selected_live_mm(&mut self, nx: f64, ny: f64, nw: f64, nh: f64) -> bool {
        let sp_idx = self.state.active_spread_index;
        if let Some((element_index, element)) = self.active_spread().and_then(|spread| {
            let index = self.frame_index_in(spread, self.first_selected_id()?)?;
            Some((index, &spread.elements[index]))
        }) {
            if !crate::canvas::element_layout_editable(element, &self.state.layers) {
                return false;
            }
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
        for (spread, element) in [from, to] {
            if !crate::canvas::element_layout_editable(
                &self.state.spreads[spread].elements[element],
                &self.state.layers,
            ) {
                return Err("Unlock both frames before changing the thread.".into());
            }
        }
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

    pub(crate) fn append_footnote(&mut self, frame_id: &str, text: &str) -> Result<(), String> {
        use recto_core::model::types::{Footnote, StoryParagraph};
        if text.trim().is_empty() {
            return Err("Enter the footnote text.".into());
        }
        if !self.active_frame_layout_editable(frame_id) {
            return Err("Unlock the frame before adding a footnote.".into());
        }
        let mut note_number = self
            .state
            .settings
            .footnotes
            .iter()
            .map(|note| note.number)
            .max()
            .unwrap_or(0)
            .checked_add(1)
            .ok_or("No more footnote numbers are available.")?;
        let mut note_id = format!("editor-note-{note_number}");
        while self
            .state
            .settings
            .footnotes
            .iter()
            .any(|note| note.id == note_id)
        {
            note_number = note_number
                .checked_add(1)
                .ok_or("No more footnote numbers are available.")?;
            note_id = format!("editor-note-{note_number}");
        }
        let Some(CanvasElement::Text(frame)) = self.active_spread_mut().and_then(|spread| {
            spread
                .elements
                .iter_mut()
                .find(|element| element.id() == frame_id)
        }) else {
            return Err("Select a text frame to insert a footnote.".into());
        };
        if frame.prev_frame_id.is_some() || frame.next_frame_id.is_some() {
            return Err("Footnote insertion currently requires an unthreaded text frame.".into());
        }
        let mut content = recto_core::references::content_of(frame);
        if content.paragraphs.is_empty() {
            content.paragraphs.push(StoryParagraph::default());
        }
        let mut run = content
            .paragraphs
            .last()
            .and_then(|paragraph| paragraph.runs.last())
            .cloned()
            .unwrap_or_default();
        run.text = note_number.to_string();
        run.note_id = Some(note_id.clone());
        run.index_id = None;
        run.reference = None;
        content.paragraphs.last_mut().unwrap().runs.push(run);
        frame.text = recto_core::story::story_text(&content);
        frame.raw_story_text = frame.raw_story_text.as_ref().map(|_| frame.text.clone());
        frame.text_content = Some(content.clone());
        frame.story_content = Some(content);
        let page_id = frame.page_id.clone();
        self.state.settings.footnotes.push(Footnote {
            kind: Some("footnote".into()),
            anchor_version: Some(1),
            id: note_id,
            number: note_number,
            text: text.trim().into(),
            element_id: Some(frame_id.into()),
            page_id: Some(page_id),
        });
        self.commit_active_spread("Inserted footnote.");
        Ok(())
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
        if !element_is_selectable(
            &self.state.spreads[spread_index].elements[element_index],
            &self.state.layers,
        ) {
            return Err("Unlock the text frame before editing its story.".into());
        }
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
            let edit = Self::prepare_linked_text_edit(
                &self.state,
                &self.fonts,
                element_id,
                new_text,
                self.validated_linked_head(),
            )?;
            self.apply_linked_text_edit(edit);
            return Ok(false);
        }
        self.commit_mutation(format!("Updated text in {element_id}."));
        Ok(false)
    }

    pub(crate) fn validated_linked_head(&self) -> Option<&str> {
        self.linked_reflow_stamp
            .as_ref()
            .filter(|(revision, fonts, _)| {
                *revision == self.canvas_revision && *fonts == self.fonts.generation()
            })
            .map(|(_, _, head)| head.as_str())
    }

    pub(crate) fn prepare_linked_text_edit(
        state: &ProjectState,
        fonts: &FontManager,
        element_id: &str,
        new_text: &str,
        validated_head: Option<&str>,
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
        let original = head
            .story_content
            .as_ref()
            .or(head.text_content.as_ref())
            .map(std::borrow::Cow::Borrowed)
            .unwrap_or_else(|| std::borrow::Cow::Owned(recto_core::references::content_of(head)));
        let normalized = if new_text.contains('\r') {
            std::borrow::Cow::Owned(new_text.replace("\r\n", "\n").replace('\r', "\n"))
        } else {
            std::borrow::Cow::Borrowed(new_text)
        };
        let mut edit =
            recto_core::layout::manuscript::manuscript_edit_range(&selected.text, &normalized)
                .ok_or("The story has no edit to apply.")?;
        let first_char = start
            .checked_add(edit.start)
            .ok_or("Invalid story range.")?;
        let last_char = start.checked_add(edit.end).ok_or("Invalid story range.")?;
        if last_char > end {
            return Err("The selected frame no longer matches its stored story range.".into());
        }
        let original_index = recto_layout::story_layout::StoryParagraphIndex::new(&original);
        if last_char > original_index.len() {
            return Err("Invalid story range.".into());
        }
        edit.start = first_char;
        edit.end = last_char;
        let story = apply_story_edit(&original, edit);
        let previous = (validated_head == Some(head.id.as_str())
            && story.version == original.version)
            .then_some(&original_index);
        Self::reflow_changed_story(
            state,
            fonts,
            &frame_index,
            head,
            story,
            previous,
            element_id,
        )
    }

    fn reflow_changed_story(
        state: &ProjectState,
        fonts: &FontManager,
        frame_index: &HashMap<&str, (usize, usize, &TextElement)>,
        head: &TextElement,
        story: recto_core::model::types::StoryContent,
        previous: Option<&recto_layout::story_layout::StoryParagraphIndex<'_>>,
        element_id: &str,
    ) -> Result<LinkedTextEdit, String> {
        let mut thread = Vec::new();
        let mut locations = Vec::new();
        let mut next = Some(head.id.as_str());
        let mut seen = std::collections::HashSet::new();
        while let Some(id) = next {
            if !seen.insert(id) {
                return Err("The story has a circular frame link.".into());
            }
            let &(si, ei, frame) = frame_index
                .get(id)
                .ok_or("A linked story frame is missing.")?;
            if !element_is_selectable(&state.spreads[si].elements[ei], &state.layers) {
                return Err("Unlock the entire text thread before editing its story.".into());
            }
            locations.push((si, ei));
            // Reflow reads geometry and styles from each frame.
            thread.push(frame);
            next = frame.next_frame_id.as_deref();
        }
        let paragraphs = recto_layout::story_layout::StoryParagraphIndex::new(&story);
        let plan = paragraphs.reflow_edit(
            previous,
            &thread,
            &state.paragraph_styles,
            state.character_styles.as_deref().unwrap_or(&[]),
            fonts,
        );
        let mut frames = Vec::new();
        for (index, range) in plan.ranges.into_iter().enumerate() {
            let frame = thread[index];
            let (spread, element) = locations[index];
            let content = if index == 0 || plan.recomposed.contains(&index) {
                let slice = recto_core::model::types::StoryContent {
                    version: story.version,
                    paragraphs: paragraphs.slice(range.start, range.end),
                };
                let text = story_text(&slice);
                if index != 0
                    && frame.text == text
                    && frame.text_content.as_ref() == Some(&slice)
                    && frame.story_content.as_ref() == Some(&slice)
                    && frame.raw_story_text.is_none()
                {
                    None
                } else {
                    Some(LinkedFrameContent {
                        text,
                        slice,
                        source: None,
                    })
                }
            } else {
                None
            };
            if content.is_none()
                && frame.story_start == Some(range.start)
                && frame.story_end == Some(range.end)
            {
                continue;
            }
            frames.push(LinkedFrameUpdate {
                spread,
                element,
                range,
                content,
            });
        }
        if let Some(head) = frames
            .first_mut()
            .and_then(|update| update.content.as_mut())
        {
            head.source = Some((story_text(&story), story));
        }
        Ok(LinkedTextEdit {
            frames,
            thread: locations,
            element_id: element_id.to_owned(),
            head_id: head.id.clone(),
        })
    }

    fn install_linked_frames(&mut self, frames: Vec<LinkedFrameUpdate>) -> Vec<usize> {
        let mut changed = Vec::with_capacity(frames.len());
        for updated in frames {
            let CanvasElement::Text(frame) =
                &mut self.state.spreads[updated.spread].elements[updated.element]
            else {
                unreachable!("prepared linked text frame")
            };
            // Offsets still enter history, but only a changed slice (or a
            // newly threaded frame) can change local rendering and preflight.
            if updated.content.is_some() || frame.story_start.is_none() {
                changed.push(updated.spread);
            }
            frame.story_start = Some(updated.range.start);
            frame.story_end = Some(updated.range.end);
            let Some(updated) = updated.content else {
                continue;
            };
            frame.text = updated.text;
            frame.text_content = Some(updated.slice.clone());
            let (raw, content) = match updated.source {
                Some((raw, story)) => (Some(raw), story),
                None => (None, updated.slice),
            };
            frame.story_content = Some(content);
            frame.raw_story_text = raw;
        }
        changed
    }

    pub(crate) fn apply_linked_text_edit(&mut self, edit: LinkedTextEdit) {
        let mut changed = self.install_linked_frames(edit.frames);
        changed.sort_unstable();
        changed.dedup();
        self.record_document_change(format!("Updated text in {}.", edit.element_id));
        self.linked_reflow_stamp =
            Some((self.canvas_revision, self.fonts.generation(), edit.head_id));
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
        let layers = &self.state.layers;
        let mut removed = 0usize;
        if let Some(sp) = self.state.spreads.get_mut(self.state.active_spread_index) {
            let before = sp.elements.len();
            sp.elements.retain(|el| {
                !ids.iter().any(|id| id == el.id())
                    || !crate::canvas::element_layout_editable(el, layers)
            });
            removed = before - sp.elements.len();
        }
        if removed > 0 {
            self.select_single(None);
            self.commit_mutation(format!("Deleted {removed} frame(s)."));
        }
        removed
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

    pub(crate) fn read_book_path(path: &Path) -> Result<(PreparedPublication, usize), String> {
        let dir = path.parent().unwrap_or_else(|| Path::new("."));
        let defaults = initial_editorial_state();
        let value = read_json_file(path).map_err(|e| format!("Failed reading book: {e}"))?;
        let archive = read_book_archive_value(value, |chapter| {
            validate_project_value(chapter, &defaults).map_err(|e| e.to_string())
        })?;
        let mut map = HashMap::with_capacity(archive.chapters.len());
        let mut metas = Vec::with_capacity(archive.chapters.len());
        for ch in archive.chapters {
            metas.push(recto_core::book::BookChapter {
                id: ch.id.clone(),
                file_path: dir.join(&ch.name).to_string_lossy().into_owned(),
                title: ch.state.settings.title.clone(),
                force_recto_opening: ch.recto,
                start_page_number: 1,
                page_count: 0, // Filled by assemble_book, including recto offsets.
            });
            map.insert(ch.id, ch.state);
        }
        let mut book = RectoBook {
            title: archive.title,
            style_source_chapter_id: metas.first().map(|c| c.id.clone()).unwrap_or_default(),
            references: archive.references,
            chapters: metas,
        };
        let assembled = assemble_book(&mut book, &map)?;
        drop(map);
        let count = book.chapters.len();
        let mut publication = PreparedPublication::new(assembled);
        publication.book = Some(book);
        Ok((publication, count))
    }

    pub fn open_book_archive_path(&mut self, path: &Path) -> Result<usize, String> {
        let (publication, count) = Self::read_book_path(path)?;
        self.replace_prepared_publication(
            publication,
            None,
            format!("Assembled book archive ({count} chapters)."),
        );
        Ok(count)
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
        self.record_document_change(format!("Added page {next_num}."));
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
        self.record_document_change(format!(
            "Duplicated spread into position {}.",
            insert_idx + 1
        ));
        self.shift_preflight_spreads(insert_idx, 1);
        self.refresh_active_spread_preflight();
        Ok(insert_idx)
    }

    pub fn delete_active_spread(&mut self) -> Result<(), String> {
        if self.state.spreads.len() <= 1 {
            return Err("A publication must keep at least one spread.".into());
        }
        let idx = self.state.active_spread_index;
        let findings = self.preflight_range(idx);
        self.state.spreads.remove(idx);
        for (i, sp) in self.state.spreads.iter_mut().enumerate() {
            sp.spread_index = i as i32;
        }
        self.state.active_spread_index = idx.min(self.state.spreads.len().saturating_sub(1));
        self.select_single(None);
        self.record_document_change("Deleted active spread.");
        self.replace_preflight_issues(findings, Vec::new());
        self.shift_preflight_spreads(idx + 1, -1);
        Ok(())
    }

    pub fn move_active_spread(&mut self, delta: isize) -> Result<usize, String> {
        let len = self.state.spreads.len() as isize;
        let cur = self.state.active_spread_index as isize;
        let target = cur
            .checked_add(delta)
            .filter(|target| (0..len).contains(target))
            .ok_or("Spread is already at that edge.")? as usize;
        let cur = cur as usize;
        if target == cur {
            return Ok(target);
        }
        self.state.spreads.swap(cur, target);
        // Older projects can carry stale stored indices. Keep normalizing
        // those while refreshing findings only where page content moved.
        for (i, sp) in self.state.spreads.iter_mut().enumerate() {
            sp.spread_index = i as i32;
        }
        self.state.active_spread_index = target;
        self.record_document_change(format!("Moved spread to position {}.", target + 1));
        for index in [cur, target] {
            let range = self.preflight_range(index);
            let replacement = run_spread_preflight(&self.state, index);
            self.replace_preflight_issues(range, replacement);
        }
        Ok(target)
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
        if !self.active_frame_layout_editable(&id) {
            return;
        }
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
    fn history_jump_restores_once_and_keeps_redo_until_an_edit() {
        let mut studio = StudioSession::default();
        studio.new_publication("Journal", PagePreset::A4, false);
        let id = studio.add_text_frame(10., 10., 60., 40., "Draft").unwrap();
        let original = studio.state.spreads.clone();
        studio.edit_element_text(&id, "Second draft").unwrap();
        studio.state.settings.title = "Final title".into();
        studio.commit_title_edit();
        studio.add_page();
        let final_state = studio.state.clone();
        let revision = studio.canvas_revision;
        assert_eq!(studio.history_position(), 4);
        assert_eq!(
            studio.history_entries().nth(3),
            Some("Renamed publication.")
        );
        assert!(studio.jump_to_edit(1));
        assert_eq!(studio.canvas_revision, revision + 1);
        assert_eq!(studio.state.settings.title, "Journal");
        assert_eq!(studio.state.spreads, original);
        assert_eq!(
            studio.preflight_issues(),
            run_editor_preflight(&studio.state)
        );
        assert!(!studio.jump_to_edit(1));
        assert!(!studio.jump_to_edit(999));
        assert_eq!(studio.canvas_revision, revision + 1);
        assert!(studio.jump_to_edit(4));
        assert_eq!(studio.state.spreads, final_state.spreads);
        assert_eq!(studio.state.settings.title, "Final title");
        assert!(studio.jump_to_edit(1));
        studio.edit_element_text(&id, "New direction").unwrap();
        assert_eq!(studio.history_entries().len(), 3);
        assert!(!studio.redo());
        assert!(studio.undo());
        assert_eq!(studio.state.spreads, original);
        studio.new_publication("Clean", PagePreset::A4, false);
        assert_eq!(
            studio.history_entries().collect::<Vec<_>>(),
            ["Initial state"]
        );
    }

    #[test]
    fn history_shares_metadata_and_embedded_fonts_across_eighty_states() {
        let mut studio = StudioSession::default();
        studio.new_publication("Book", PagePreset::A4, false);
        let id = studio
            .add_text_frame(10., 10., 100., 30., "Original")
            .unwrap();
        let payload: Arc<str> = "A".repeat(1024 * 1024).into();
        studio.state.embedded_fonts = Some(vec![FontAsset {
            family: "Fixture".into(),
            file_name: "fixture.ttf".into(),
            data: Arc::clone(&payload),
            variations: None,
        }]);
        studio.commit_mutation("Added fixture.");
        let first = studio.snapshot_for_proof();
        for i in 1..80 {
            if i == 40 {
                studio.state.settings.title = "Revised".into();
                studio.commit_title_edit();
            } else {
                studio
                    .edit_element_text(&id, &format!("Revision {i}"))
                    .unwrap();
            }
        }
        let last = studio.snapshot_for_proof();
        assert_eq!(studio.history_entries().len(), 80);
        assert!(!Arc::ptr_eq(&first.metadata, &last.metadata));
        for (i, entry) in studio.history.entries().enumerate() {
            let font = &entry.metadata.embedded_fonts.as_ref().unwrap()[0];
            assert!(Arc::ptr_eq(&font.data, &payload));
            assert!(Arc::ptr_eq(
                &entry.metadata,
                if i < 40 {
                    &first.metadata
                } else {
                    &last.metadata
                }
            ));
        }
        assert!(studio.jump_to_edit(0));
        assert_eq!(studio.state.settings.title, "Book");
        assert!(studio.jump_to_edit(79));
        assert_eq!(studio.state.settings.title, "Revised");
        let frozen = studio.snapshot_for_editor_save();
        studio.state.embedded_fonts.as_mut().unwrap()[0].data = "other".into();
        assert!(Arc::ptr_eq(
            &frozen.into_project().embedded_fonts.unwrap()[0].data,
            &payload
        ));
    }

    #[test]
    fn blank_publication_pairs_pages_without_sample_artwork() {
        let mut session = StudioSession::default();
        session.create_blank_publication("  Reader  ", PagePreset::Digest55x85, true, 6);
        assert_eq!(session.state.settings.title, "Reader");
        assert_eq!(session.state.settings.width_mm, 139.7);
        assert_eq!(session.state.active_spread_index, 0);
        assert!(session.state.spreads.iter().all(|s| s.elements.is_empty()));
        let pages: Vec<_> = session
            .state
            .spreads
            .iter()
            .map(|spread| {
                spread
                    .pages
                    .iter()
                    .map(|p| p.page_number)
                    .collect::<Vec<_>>()
            })
            .collect();
        assert_eq!(pages, [vec![1], vec![2, 3], vec![4, 5], vec![6]]);
        assert_eq!(session.state.spreads[0].pages[0].side, "right");
        assert_eq!(session.state.spreads[3].pages[0].side, "left");
        assert!(!session.undo());
        session.create_blank_publication("Poster", PagePreset::A4, false, 2);
        assert_eq!(session.state.spreads.len(), 2);
        assert!(session
            .state
            .spreads
            .iter()
            .all(|s| s.pages.len() == 1 && s.pages[0].side == "single"));
        assert!(session.add_text_frame(10., 10., 80., 30., "Test").is_ok());
        assert!(session.undo());
        assert!(session.state.spreads[0].elements.is_empty());
    }

    #[test]
    fn prepared_publications_share_reopened_embedded_sources() {
        let mut state = initial_editorial_state();
        for spread in &mut state.spreads {
            spread.elements.push(CanvasElement::from(ImageElement {
                src: "data:image/png;base64,AA==".into(),
                ..Default::default()
            }));
        }
        let prepared = PreparedPublication::new(state);
        let source = |index: usize| match prepared.state.spreads[index].elements.last().unwrap() {
            CanvasElement::Image(image) => &image.src,
            _ => panic!("expected embedded image"),
        };
        assert!(Arc::ptr_eq(source(0), source(1)));
    }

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
        assert_eq!(
            studio.preflight_issues(),
            run_editor_preflight(&studio.state)
        );
        assert!(studio.undo());
        assert_eq!(
            studio.preflight_issues(),
            run_editor_preflight(&studio.state)
        );
        assert_eq!(studio.state.active_spread_index, 0);
        assert_eq!(studio.active_spread().unwrap().id, visible);
        assert_eq!(studio.pan_px, pan);
        assert!(studio.redo());
        assert_eq!(studio.state.active_spread_index, 1);
        assert_eq!(studio.active_spread().unwrap().id, visible);
        assert_eq!(
            studio.preflight_issues(),
            run_editor_preflight(&studio.state)
        );
    }

    #[test]
    fn duplicating_and_deleting_spreads_preserves_preflight_findings() {
        let mut studio = StudioSession::default();
        for (index, spread) in studio.state.spreads.iter_mut().enumerate() {
            spread.elements.push(CanvasElement::from(ImageElement {
                id: format!("low-dpi-image-{index}"),
                page_id: spread.pages[0].id.clone(),
                actual_dpi: Some(100.0),
                ..Default::default()
            }));
        }
        studio.commit_mutation("Added low-resolution artwork.");
        let check = |studio: &StudioSession| {
            let expected = run_editor_preflight(&studio.state);
            assert_eq!(studio.preflight_issues(), expected);
            assert_eq!(
                studio.preflight_error_count(),
                count_preflight_errors(&expected)
            );
        };
        studio.state.active_spread_index = 0;
        studio.duplicate_active_spread().unwrap();
        check(&studio);
        studio.delete_active_spread().unwrap();
        check(&studio);
        assert!(studio.undo());
        check(&studio);
        assert!(studio.redo());
        check(&studio);
    }

    #[test]
    fn undoing_a_new_spread_opens_a_neighbor_with_a_centered_view() {
        let mut studio = StudioSession::default();
        let previous = studio.history.current().unwrap().spreads.clone();
        let previous_last = studio.state.spreads.last().unwrap().id.clone();
        studio.add_page();
        let appended = studio.history.current().unwrap();
        assert_eq!(appended.spreads.len(), previous.len() + 1);
        assert!(previous
            .iter()
            .zip(&appended.spreads)
            .all(|(old, new)| Arc::ptr_eq(old, new)));
        assert_eq!(
            studio.preflight_issues(),
            run_editor_preflight(&studio.state)
        );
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
    fn fit_frame_preserves_all_copy_and_uses_both_columns() {
        let mut studio = StudioSession::default();
        let copy = [
            "An opening paragraph for a small editorial layout.",
            "Several words and longer phrases fill the second paragraph.",
            "The final sentence must remain visible after fitting.",
        ]
        .join("\n\n")
        .repeat(4);
        let id = studio
            .add_text_frame(12.0, 22.0, 100.0, 12.0, &copy)
            .unwrap();
        let CanvasElement::Text(frame) = studio
            .active_spread_mut()
            .unwrap()
            .elements
            .iter_mut()
            .find(|element| element.id() == id)
            .unwrap()
        else {
            panic!("expected a text frame");
        };
        frame.columns = 2;
        frame.column_gutter_mm = 6.0;
        studio.commit_frame_typography("Set two columns.");
        let result = studio
            .prepare_text_fit(&id)
            .unwrap()
            .solve(TextFit::Frame)
            .unwrap();
        let fitted = result.frame.clone();
        assert!(fitted.height > 12.0);
        assert_eq!((fitted.width, fitted.x, fitted.y), (100.0, 12.0, 22.0));
        assert_eq!(fitted.text, copy);
        let content = recto_core::references::content_of(&fitted);
        let layout = recto_layout::layout_story_paragraphs(
            &content.paragraphs,
            &fitted,
            &studio.state.paragraph_styles,
            studio.state.character_styles.as_deref().unwrap_or_default(),
            &studio.fonts,
            0.0,
            &recto_layout::StoryLayoutOptions {
                baseline_grid: Some(&studio.state.settings.baseline_grid),
                ..Default::default()
            },
        );
        assert!(!layout.overset);
        assert!(layout.lines.iter().any(|line| line.column == 1));
        assert_eq!(studio.apply_text_fit(result).as_deref(), Some(id.as_str()));
        let copyfit = studio
            .prepare_text_fit(&id)
            .unwrap()
            .solve(TextFit::Copy)
            .unwrap();
        assert_eq!(copyfit.frame, fitted);
        assert!(studio.undo());
        assert_eq!(
            studio
                .active_spread()
                .unwrap()
                .elements
                .iter()
                .find(|element| element.id() == id)
                .unwrap()
                .height(),
            12.0
        );
    }

    #[test]
    fn imported_opentype_font_is_undoable_and_survives_archive_round_trip() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../recto-export/tests/fixtures/fonts/SourceSansPro-Regular.otf");
        let mut studio = StudioSession::default();
        let imported = ImportedFont::read(&path).unwrap();
        assert!(imported.font.has_cff);
        studio.add_document_font(imported);
        let assets = studio.state.embedded_fonts.as_ref().unwrap();
        let family = assets.last().unwrap().family.clone();
        assert!(family.contains("Source Sans"), "{family}");
        assert!(studio.fonts.has_exact_family(&family));
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("fonts.recto");
        studio.save_project_path(&archive).unwrap();
        assert!(studio.undo());
        assert!(!studio.fonts.has_exact_family(&family));
        assert!(studio.redo());
        assert!(studio.fonts.has_exact_family(&family));
        studio.open_project_path(&archive).unwrap();
        assert!(studio.fonts.has_exact_family(&family));
        assert!(studio
            .font_defs
            .families
            .contains_key(&egui::FontFamily::Name(family.to_ascii_lowercase().into())));
    }

    #[test]
    fn footnote_insertion_keeps_the_marker_and_body_in_one_undo_step() {
        let mut studio = StudioSession::default();
        let id = studio
            .add_text_frame(20.0, 20.0, 100.0, 80.0, "A source")
            .unwrap();
        studio.append_footnote(&id, "The source details.").unwrap();
        let note = &studio.state.settings.footnotes[0];
        let CanvasElement::Text(frame) = studio
            .active_spread()
            .unwrap()
            .elements
            .iter()
            .find(|element| element.id() == id)
            .unwrap()
        else {
            panic!("expected text frame")
        };
        let content = recto_core::references::content_of(frame);
        assert_eq!(
            content.paragraphs[0]
                .runs
                .last()
                .unwrap()
                .note_id
                .as_deref(),
            Some(note.id.as_str())
        );
        assert_eq!(frame.text, "A source1");
        assert_eq!(note.text, "The source details.");
        assert!(studio.undo());
        assert!(studio.state.settings.footnotes.is_empty());
        assert!(studio.redo());
        assert_eq!(studio.state.settings.footnotes.len(), 1);
    }

    #[test]
    fn frame_protection_distinguishes_layout_from_copy() {
        use crate::canvas::FrameLock;
        let mut studio = StudioSession::default();
        let id = studio
            .add_text_frame(12.0, 22.0, 80.0, 40.0, "Original")
            .unwrap();
        studio.set_frame_lock(&id, FrameLock::Editorial);
        let exported = recto_core::references::reading_entries(&studio.state);
        assert!(exported.iter().any(|entry| entry.element.id() == id));
        assert_eq!(studio.first_selected_id(), Some(id.as_str()));
        assert!(!studio.move_selected_live_mm(32.0, 22.0, false));
        assert!(!studio.resize_selected_live_mm(12.0, 22.0, 100.0, 40.0));
        assert_eq!(studio.delete_selected(), 0);
        studio.edit_element_text(&id, "Revised").unwrap();
        studio.set_frame_lock(&id, FrameLock::Full);
        assert!(studio.first_selected_id().is_none());
        assert!(studio.edit_element_text(&id, "Blocked").is_err());
        assert_eq!(studio.find_and_replace("Revised", "Blocked", true), 0);
        assert!(studio.undo());
        studio.edit_element_text(&id, "Editorial copy").unwrap();
        studio.set_frame_lock(&id, FrameLock::Unlocked);
        studio.select_single(Some(&id));
        assert!(studio.move_selected_live_mm(32.0, 22.0, false));
    }

    #[test]
    fn frame_stacking_changes_depth_and_undo_restores_order() {
        let mut studio = StudioSession::default();
        let first = studio
            .add_text_frame(12.0, 22.0, 80.0, 40.0, "First")
            .unwrap();
        let second = studio
            .add_text_frame(12.0, 22.0, 80.0, 40.0, "Second")
            .unwrap();
        let relative_order = |studio: &StudioSession| {
            let elements = &studio.active_spread().unwrap().elements;
            let key = |id: &str| {
                elements
                    .iter()
                    .enumerate()
                    .find_map(|(i, el)| {
                        (el.id() == id).then(|| (crate::canvas::element_z_index(el), i))
                    })
                    .unwrap()
            };
            key(&first).cmp(&key(&second))
        };
        assert!(relative_order(&studio).is_lt());
        assert_eq!(studio.selected_frame().unwrap().id(), second);
        let original_index = studio.last_frame_index.get();
        studio.arrange_frame(&first, true);
        assert!(relative_order(&studio).is_gt());
        assert_eq!(studio.selected_frame().unwrap().id(), second);
        assert_ne!(studio.last_frame_index.get(), original_index);
        assert!(studio.undo());
        assert!(relative_order(&studio).is_lt());
        assert_eq!(studio.selected_frame().unwrap().id(), second);
        assert_eq!(studio.last_frame_index.get(), original_index);
        studio.arrange_frame(&second, false);
        assert!(relative_order(&studio).is_gt());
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
    fn replacing_image_artwork_keeps_the_frame_and_clears_the_previous_contour() {
        use recto_core::model::types::AlphaContourSpan;

        let mut studio = StudioSession::default();
        let artwork = tempfile::Builder::new().suffix(".svg").tempfile().unwrap();
        std::fs::write(
            artwork.path(),
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"/>"#,
        )
        .unwrap();
        let id = studio.place_image_path(artwork.path()).unwrap();
        let CanvasElement::Image(image) = studio
            .active_spread_mut()
            .unwrap()
            .elements
            .iter_mut()
            .find(|frame| frame.id() == id)
            .unwrap()
        else {
            panic!("expected image frame")
        };
        image.alt_text = Some("Product photograph".into());
        image.fit_mode = "fill".into();
        image.alpha_contour = Some(vec![AlphaContourSpan {
            min_x: 1.0,
            max_x: 5.0,
        }]);
        let original = image.clone();
        studio.commit_active_spread("Prepared image frame.");
        let replacement = tempfile::Builder::new().suffix(".svg").tempfile().unwrap();
        std::fs::write(
            replacement.path(),
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20"/>"#,
        )
        .unwrap();

        studio.relink_active_image(&id, replacement.path()).unwrap();
        let active_image = |studio: &StudioSession| {
            studio
                .active_spread()
                .unwrap()
                .elements
                .iter()
                .find_map(|frame| match frame {
                    CanvasElement::Image(image) if image.id == id => Some(image.clone()),
                    _ => None,
                })
                .unwrap()
        };
        let after = active_image(&studio);
        assert_ne!(after.src, original.src);
        assert_eq!(
            (after.x, after.y, after.width, after.height),
            (original.x, original.y, original.width, original.height)
        );
        assert_eq!(after.fit_mode, original.fit_mode);
        assert_eq!(after.alt_text, original.alt_text);
        assert!(after.alpha_contour.is_none());
        assert!(studio.undo());
        assert_eq!(active_image(&studio), original);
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
    fn manuscript_import_reuses_verified_pagination_for_the_first_late_edit() {
        let mut studio = StudioSession::default();
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("manuscript.md");
        let paragraph = "A paragraph with enough words to exercise linked composition. ".repeat(8);
        std::fs::write(
            &path,
            format!("# Chapter\n\n{}", format!("{paragraph}\n\n").repeat(45)),
        )
        .unwrap();
        studio.import_path(&path).unwrap();
        assert!(studio.state.spreads.len() > 3);
        let CanvasElement::Text(tail) = &studio.state.spreads.last().unwrap().elements[0] else {
            panic!("Expected manuscript frame");
        };
        let edited = format!("Revised. {}", tail.text);
        let head = studio
            .validated_linked_head()
            .expect("import composed the linked frames");
        let prepare = |validated| {
            StudioSession::prepare_linked_text_edit(
                &studio.state,
                &studio.fonts,
                &tail.id,
                &edited,
                validated,
            )
            .unwrap()
        };
        let full = prepare(None);
        let incremental = prepare(Some(head));
        assert!(
            full == incremental,
            "Imported ranges must match a full reflow."
        );
        let archive = directory.path().join("manuscript.recto");
        studio.save_project_path(&archive).unwrap();
        studio.open_project_path(&archive).unwrap();
        assert!(studio.validated_linked_head().is_none());
    }

    fn linked_manuscript(lines: usize) -> StudioSession {
        let mut studio = StudioSession::default();
        let mut state = studio.state.clone();
        state.spreads.clear();
        let manuscript = plain_story(
            &"A small paragraph in the manuscript.\n".repeat(lines),
            None,
        );
        recto_layout::story_layout::paginate_manuscript(
            &mut state,
            &manuscript,
            "Georgia",
            &studio.fonts,
            500,
        )
        .unwrap();
        studio.replace_state(state, None, "Opened manuscript.");
        studio
    }

    #[test]
    fn incremental_reflow_shifts_ranges_and_keeps_undo_and_find_in_sync() {
        let mut studio = linked_manuscript(320);
        let before = studio.state.clone();
        let last = before.spreads.len() - 1;
        assert!(last > 3);
        let CanvasElement::Text(head) = &before.spreads[0].elements[0] else {
            panic!()
        };
        let CanvasElement::Text(old_tail) = &before.spreads[last].elements[0] else {
            panic!()
        };
        let next = head.text.replacen("small", "smaller", 1);
        let prepare = |validated| {
            StudioSession::prepare_linked_text_edit(
                &studio.state,
                &studio.fonts,
                &head.id,
                &next,
                validated,
            )
            .unwrap()
        };
        let full = prepare(None);
        let update = prepare(Some(&head.id));
        assert!(full == update);
        assert_eq!(update.frames.len(), before.spreads.len());
        assert!(update
            .frames
            .iter()
            .skip(1)
            .all(|frame| frame.content.is_none()));
        studio.state.active_spread_index = last;
        studio.apply_linked_text_edit(update);
        let CanvasElement::Text(tail) = &studio.state.spreads[last].elements[0] else {
            panic!()
        };
        assert_eq!(tail.text_content, old_tail.text_content);
        assert_eq!(tail.story_start, old_tail.story_start.map(|n| n + 2));
        assert_eq!(tail.story_end, old_tail.story_end.map(|n| n + 2));
        assert_eq!(
            studio.preserved_spread_layout,
            Some((studio.layout_revision, last))
        );
        let after = studio.state.clone();
        assert_eq!(studio.find_and_replace("smaller", "small", true), 1);
        assert_eq!(studio.validated_linked_head(), Some(head.id.as_str()));
        let CanvasElement::Text(restored) = &studio.state.spreads[last].elements[0] else {
            panic!()
        };
        assert_eq!(restored, old_tail);
        assert!(studio.undo());
        assert_eq!(studio.state.spreads, after.spreads);
        assert!(studio.undo());
        assert_eq!(studio.state.spreads, before.spreads);
        assert!(studio.redo());
        assert_eq!(studio.state.spreads, after.spreads);
    }

    #[test]
    #[ignore = "same-machine diagnostic for repeated edits at the start of a book"]
    fn report_incremental_reflow() {
        let studio = linked_manuscript(4000);
        let CanvasElement::Text(head) = &studio.state.spreads[0].elements[0] else {
            panic!()
        };
        let next = head.text.replacen("small", "smaller", 1);
        let prepare = |validated| {
            StudioSession::prepare_linked_text_edit(
                &studio.state,
                &studio.fonts,
                &head.id,
                &next,
                validated,
            )
            .unwrap()
        };
        let mut samples = [Vec::new(), Vec::new()];
        for round in 0..6 {
            let mut results = [None, None];
            for mode in [round % 2, 1 - round % 2] {
                let start = std::time::Instant::now();
                let edit = prepare((mode == 1).then_some(head.id.as_str()));
                let elapsed = start.elapsed().as_secs_f64() * 1000.;
                if round > 0 {
                    samples[mode].push(elapsed);
                }
                results[mode] = Some(edit);
            }
            assert!(results[0] == results[1]);
        }
        for set in &mut samples {
            set.sort_by(f64::total_cmp);
        }
        println!("{} frames, first-paragraph edit preparation median over five runs: full {:.2} ms, incremental {:.2} ms",studio.state.spreads.len(), samples[0][2],samples[1][2]);
    }

    #[test]
    fn repeat_linked_edit_matches_full_reflow_and_invalidates_after_undo() {
        let mut studio = StudioSession::default();
        let mut book = studio.state.clone();
        book.spreads.clear();
        let manuscript = plain_story(
            &"A long paragraph with enough words to cross pages. "
                .repeat(25)
                .repeat(8)
                .replace("pages. A", "pages.\nA"),
            None,
        );
        recto_layout::story_layout::paginate_manuscript(
            &mut book,
            &manuscript,
            "Georgia",
            &studio.fonts,
            100,
        )
        .unwrap();
        assert!(book.spreads.len() > 3);
        studio.replace_state(book, None, "Opened manuscript.");
        let (tail_id, tail_text) = studio
            .state
            .spreads
            .iter()
            .rev()
            .flat_map(|spread| spread.elements.iter())
            .find_map(|element| match element {
                CanvasElement::Text(frame)
                    if frame.prev_frame_id.is_some() && !frame.text.is_empty() =>
                {
                    Some((frame.id.clone(), frame.text.clone()))
                }
                _ => None,
            })
            .unwrap();
        studio
            .edit_element_text(&tail_id, &format!("{tail_text} First revision."))
            .unwrap();
        let head = studio.validated_linked_head().unwrap().to_owned();
        studio.set_frame_blend(&head, Some("multiply".into()));
        assert_eq!(studio.validated_linked_head(), Some(head.as_str()));
        let trusted = studio
            .validated_linked_head()
            .expect("the first edit verified the ranges");
        let next = format!("{tail_text} First revision. Second revision.");
        let full = StudioSession::prepare_linked_text_edit(
            &studio.state,
            &studio.fonts,
            &tail_id,
            &next,
            None,
        )
        .unwrap();
        let incremental = StudioSession::prepare_linked_text_edit(
            &studio.state,
            &studio.fonts,
            &tail_id,
            &next,
            Some(trusted),
        )
        .unwrap();
        assert!(
            incremental == full,
            "Repeated edit changed the reflow result."
        );
        studio.apply_linked_text_edit(incremental);
        assert!(studio.undo());
        assert!(studio.validated_linked_head().is_none());
        studio.set_frame_blend(&head, None);
        assert!(studio.validated_linked_head().is_none());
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
