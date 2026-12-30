mod styles;
mod tables;
pub use tables::table_issue;
mod assets;
pub use assets::{image_source, ImageSource};
use std::collections::HashMap;
use std::fmt::Write as _;
use std::io::{Cursor, Write as _};

use recto_core::model::types::{CanvasElement, ProjectState, StoryContent, StoryRun, TextElement};
use recto_core::story::{plain_story, resolve_character_formatting, story_text, text_threads};
use recto_layout::color::{explicit_cmyk, rgb_color};
use recto_layout::story_layout::{resolve_paragraph_style, resolve_run_style};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, DateTime, ZipWriter};

use crate::pdf_export::escape_xml;

const MM_TO_PT: f64 = 72.0 / 25.4;
const IDML_NS: &str = "http://ns.adobe.com/AdobeInDesign/idml/1.0/packaging";

fn swatch_color_id(color: Option<&str>, swatches: &mut HashMap<String, String>) -> String {
    let Some(raw) = color.map(str::trim) else {
        return "Swatch/None".into();
    };
    if raw.is_empty() || raw.eq_ignore_ascii_case("transparent") || raw.eq_ignore_ascii_case("none")
    {
        return "Swatch/None".into();
    }
    if let Some(cmyk) = explicit_cmyk(raw) {
        // Use round-tripping decimal channels. Rounding to tenths merged
        // nearby process colors. Normalize negative zero before interning.
        let values = cmyk
            .map(|v| if v == 0.0 { "0".into() } else { v.to_string() })
            .join(" ");
        let name = format!("Recto CMYK {values}");
        let id = format!(
            "Color/Recto_CMYK_{}",
            values.replace(' ', "_").replace('.', "p")
        );
        swatches.entry(id.clone()).or_insert_with(|| {
            format!(
                r#"<Color Self="{id}" Name="{name}" Model="Process" Space="CMYK" ColorValue="{values}"/>"#
            )
        });
        return id;
    }
    if let Some([r, g, b]) = rgb_color(raw) {
        let name = format!("Recto RGB {r} {g} {b}");
        let id = format!("Color/Recto_RGB_{r}_{g}_{b}");
        swatches.entry(id.clone()).or_insert_with(|| {
            format!(
                r#"<Color Self="{id}" Name="{name}" Model="Process" Space="RGB" ColorValue="{r} {g} {b}"/>"#
            )
        });
        return id;
    }
    "Color/Black".into()
}

fn face(bold: bool, italic: bool) -> &'static str {
    match (bold, italic) {
        (true, true) => "Bold Italic",
        (true, false) => "Bold",
        (false, true) => "Italic",
        (false, false) => "Regular",
    }
}

fn justification(align: &str) -> &'static str {
    match align {
        "center" => "CenterAlign",
        "right" => "RightAlign",
        "justify" => "LeftJustified",
        _ => "LeftAlign",
    }
}

fn grid_alignment(snap: bool) -> &'static str {
    if snap {
        "AlignBaseLine"
    } else {
        "None"
    }
}

fn source(frame: &TextElement) -> std::borrow::Cow<'_, StoryContent> {
    if frame.next_frame_id.is_some() {
        if let Some(story) = &frame.story_content {
            return std::borrow::Cow::Borrowed(story);
        }
        if let Some(text) = &frame.raw_story_text {
            return std::borrow::Cow::Owned(plain_story(text, frame.paragraph_style_id.as_deref()));
        }
    }
    if let Some(content) = frame
        .text_content
        .as_ref()
        .or(frame.story_content.as_ref())
        .filter(|c| story_text(c) == frame.text)
    {
        return std::borrow::Cow::Borrowed(content);
    }
    std::borrow::Cow::Owned(plain_story(
        &frame.text,
        frame.paragraph_style_id.as_deref(),
    ))
}

#[derive(Default, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IdmlHandoff {
    pub stories: usize,
    pub parent_stories: usize,
    pub parent_spreads: usize,
    pub object_styles: usize,
    pub review: Vec<String>,
    pub threaded_stories: usize,
    pub text_frames: usize,
    pub character_styles: usize,
    pub embedded_images: usize,
    pub external_links: usize,
    pub image_issues: Vec<String>,
    pub tables: usize,
    pub skipped_tables: usize,
    pub overset_heads: Vec<String>,
}

fn parent_threads(state: &ProjectState) -> Result<Vec<Vec<&TextElement>>, String> {
    recto_core::story::element_threads(state.master_spreads.iter().flat_map(|m| &m.elements))
}

pub fn idml_style_review(state: &ProjectState) -> Vec<String> {
    let mut warnings = Vec::new();
    let mut used = std::collections::HashSet::new();
    for el in state
        .spreads
        .iter()
        .flat_map(|s| s.elements.iter())
        .chain(state.master_spreads.iter().flat_map(|m| m.elements.iter()))
    {
        let mut id = match el {
            CanvasElement::Text(t) => &t.object_style_id,
            CanvasElement::Image(t) => &t.object_style_id,
            CanvasElement::Shape(t) => &t.object_style_id,
            CanvasElement::Path(t) => &t.object_style_id,
            CanvasElement::Table(t) => &t.object_style_id,
        }
        .as_deref();
        while let Some(key) = id.filter(|key| used.insert(*key)) {
            let Some(style) = state.object_styles.iter().flatten().find(|s| s.id == key) else {
                warnings.push(format!("Unresolved object style {key}"));
                break;
            };
            id = style.based_on_id.as_deref();
        }
    }
    for style in state.object_styles.iter().flatten() {
        if used.contains(style.id.as_str()) && (style.shadow.is_some() || style.text_wrap.is_some())
        {
            warnings.push(format!(
                "Object style {} · review shadow and text wrap in InDesign",
                style.name
            ));
        }
    }
    for sp in &state.spreads {
        if sp
            .detached_master_element_ids
            .as_ref()
            .is_some_and(|ids| !ids.is_empty())
        {
            warnings.push(format!(
                "Spread {} · detached parent items require manual review",
                sp.id
            ));
        }
    }
    warnings
}

pub fn idml_review(state: &ProjectState) -> Vec<String> {
    let mut warnings = idml_style_review(state);
    for el in state
        .spreads
        .iter()
        .flat_map(|s| s.elements.iter())
        .chain(state.master_spreads.iter().flat_map(|m| m.elements.iter()))
    {
        match el {
            CanvasElement::Table(t) => {
                if let Some(reason) = table_issue(t) {
                    warnings.push(format!("Table {} omitted · {reason}", t.id));
                }
            }
            CanvasElement::Shape(t)
                if t.fill_gradient.is_some()
                    || t.decoration.is_some()
                    || t.spot_color.is_some() =>
            {
                warnings.push(format!(
                    "{} · verify gradients, decorations and spot inks",
                    t.id
                ))
            }
            CanvasElement::Path(t) if t.fill_gradient.is_some() || t.decoration.is_some() => {
                warnings.push(format!("{} · complex path fill simplified", t.id))
            }
            _ => {}
        }
    }
    warnings
}

/// Counts refer to the package. Overflow is a Recto composition estimate,
/// since receiving applications can substitute fonts and change page breaks.
pub fn idml_handoff(state: &ProjectState) -> Result<IdmlHandoff, String> {
    use recto_layout::{
        fonts::FontManager,
        story_layout::{reflow_story_frames, StoryLayoutOptions},
    };
    let fonts = FontManager::with_system_fonts();
    fonts.restore_fonts(state.embedded_fonts.as_deref().unwrap_or_default());
    let characters = state.character_styles.as_deref().unwrap_or_default();
    let mut report = IdmlHandoff {
        character_styles: characters.len(),
        parent_spreads: state.master_spreads.len(),
        parent_stories: parent_threads(state)?.len(),
        object_styles: state.object_styles.as_ref().map_or(0, Vec::len),
        review: idml_review(state),
        ..Default::default()
    };
    let items = state
        .spreads
        .iter()
        .flat_map(|s| &s.elements)
        .map(|el| (false, el));
    let parents = state
        .master_spreads
        .iter()
        .flat_map(|m| &m.elements)
        .map(|el| (true, el));
    for (is_master, el) in items.chain(parents) {
        if let CanvasElement::Table(t) = el {
            if table_issue(t).is_some() {
                report.skipped_tables += 1;
            } else {
                report.tables += 1;
                if is_master {
                    report.parent_stories += 1;
                } else {
                    report.stories += 1;
                    report.text_frames += 1;
                }
            }
        }
        if let CanvasElement::Image(img) = el {
            match image_source(&img.src) {
                ImageSource::Embedded(..) => report.embedded_images += 1,
                ImageSource::External(_) => report.external_links += 1,
                ImageSource::Invalid(reason) => {
                    report.image_issues.push(format!("{}: {reason}", img.id))
                }
            }
        }
    }
    let options = StoryLayoutOptions {
        position_text: false,
        baseline_grid: Some(&state.settings.baseline_grid),
        ..Default::default()
    };
    for chain in text_threads(&state.spreads)? {
        report.stories += 1;
        report.threaded_stories += usize::from(chain.len() > 1);
        report.text_frames += chain.len();
        let content = source(chain[0]);
        let layouts = reflow_story_frames(
            &chain,
            &content,
            &state.paragraph_styles,
            characters,
            &fonts,
            &options,
        );
        if layouts.last().is_some_and(|f| f.overset) {
            report.overset_heads.push(chain[0].id.clone());
        }
    }
    Ok(report)
}

// IDML names a whole font face. Keep track of which axis was a direct
// override when Recto supplied only one, so an inherited axis stays live.
fn inherited_axis(bold: Option<bool>, italic: Option<bool>) -> &'static str {
    match (bold, italic) {
        (Some(_), None) => "<?recto-inherit italic?>",
        (None, Some(_)) => "<?recto-inherit bold?>",
        _ => "",
    }
}

fn character_xml(
    state: &ProjectState,
    swatches: &mut HashMap<String, String>,
) -> Result<String, String> {
    let mut xml = String::new();
    let characters = state.character_styles.as_deref().unwrap_or_default();
    let mut ids = std::collections::HashSet::new();
    for style in characters {
        if style.id.is_empty() || !ids.insert(&style.id) {
            return Err(format!(
                "Missing or duplicate character style ID: {}",
                style.id
            ));
        }
        let _ = write!(
            xml,
            r#"<CharacterStyle Self="CharacterStyle/{}" Name="{}""#,
            escape_xml(&style.id),
            escape_xml(&style.name)
        );
        if let Some(size) = style.font_size_pt {
            let _ = write!(xml, r#" PointSize="{size}""#);
        }
        if let Some(color) = style.color.as_deref() {
            let fill = swatch_color_id(Some(color), swatches);
            let _ = write!(xml, r#" FillColor="{fill}""#);
        }
        if let Some(underline) = style.underline {
            let _ = write!(xml, r#" Underline="{underline}""#);
        }
        if style.bold.is_some() || style.italic.is_some() {
            let effective = resolve_character_formatting(characters, Some(&style.id));
            let _ = write!(
                xml,
                r#" FontStyle="{}""#,
                face(
                    effective.bold.unwrap_or(false),
                    effective.italic.unwrap_or(false)
                )
            );
        }
        xml.push('>');
        xml.push_str(inherited_axis(style.bold, style.italic));
        xml.push_str("<Properties>");
        if let Some(parent) = &style.based_on_id {
            let _ = write!(
                xml,
                r#"<BasedOn type="object">CharacterStyle/{}</BasedOn>"#,
                escape_xml(parent)
            );
        }
        if let Some(font) = &style.font_family {
            let _ = write!(
                xml,
                r#"<AppliedFont type="string">{}</AppliedFont>"#,
                escape_xml(font)
            );
        }
        xml.push_str("</Properties></CharacterStyle>\n");
    }
    Ok(xml)
}

fn story_xml(
    frame: &TextElement,
    story_id: &str,
    state: &ProjectState,
    style_ids: &HashMap<&str, String>,
    swatches: &mut HashMap<String, String>,
) -> String {
    let mut xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<idPkg:Story xmlns:idPkg="{IDML_NS}" DOMVersion="8.0"><Story Self="{story_id}">"#
    );
    let content = source(frame);
    let empty = StoryRun::default();
    for (i, para) in content.paragraphs.iter().enumerate() {
        let id = para
            .style_id
            .as_deref()
            .or(frame.paragraph_style_id.as_deref());
        let named = id.and_then(|id| style_ids.get(id));
        let sid = named.map_or("ParagraphStyle/$ID/NormalParagraphStyle", String::as_str);
        let style = if para.style_id.is_none() && id.is_some() {
            let mut inherited = para.without_runs();
            inherited.style_id = frame.paragraph_style_id.clone();
            resolve_paragraph_style(&inherited, &state.paragraph_styles)
        } else {
            resolve_paragraph_style(para, &state.paragraph_styles)
        };
        let direct = |name: &str| {
            named.is_none()
                || para
                    .formatting
                    .as_ref()
                    .is_some_and(|v| v.get(name).is_some())
        };
        let pt = style.font_size_pt.unwrap_or(frame.font_size_pt);
        let align = justification(style.alignment.as_deref().unwrap_or(&frame.alignment));
        let grid = grid_alignment(
            state.settings.baseline_grid.enabled
                && style
                    .snap_to_baseline
                    .or(frame.snap_to_baseline)
                    .unwrap_or(false),
        );
        let lead = style.line_height.unwrap_or(frame.line_height) * pt;
        let tracking =
            style.letter_spacing_pt.unwrap_or(frame.letter_spacing_pt) * 1000. / pt.max(0.01);
        // Do not bake inherited values into every range. A later change
        // to the named style should still affect the imported story.
        let _ = write!(xml, r#"<ParagraphStyleRange AppliedParagraphStyle="{sid}""#);
        styles::range_metrics(&mut xml, para);
        if direct("alignment") {
            let _ = write!(xml, r#" Justification="{align}""#);
        }
        if direct("snapToBaseline") {
            let _ = write!(xml, r#" GridAlignment="{grid}""#);
        }
        if direct("fontSizePt") {
            let _ = write!(xml, r#" PointSize="{pt}""#);
        }
        if direct("letterSpacingPt") {
            let _ = write!(xml, r#" Tracking="{tracking}""#);
        }
        xml.push('>');
        if direct("lineHeight") {
            let _ = write!(
                xml,
                r#"<Properties><Leading type="unit">{lead}</Leading></Properties>"#
            );
        }
        let runs = if para.runs.is_empty() {
            std::slice::from_ref(&empty)
        } else {
            para.runs.as_slice()
        };
        for (j, run) in runs.iter().enumerate() {
            let rs = resolve_run_style(
                frame,
                &style,
                run,
                state.character_styles.as_deref().unwrap_or_default(),
            );
            let named_character = run.character_style_id.as_deref().filter(|id| {
                state
                    .character_styles
                    .as_deref()
                    .unwrap_or_default()
                    .iter()
                    .any(|s| s.id == *id)
            });
            let applied = named_character.unwrap_or("$ID/[No character style]");
            let _ = write!(
                xml,
                r#"<CharacterStyleRange AppliedCharacterStyle="CharacterStyle/{}""#,
                escape_xml(applied)
            );
            if run.font_size_pt.is_some() {
                let _ = write!(xml, r#" PointSize="{}""#, rs.font_size_pt);
            }
            if run.color.is_some() || (named_character.is_none() && direct("color")) {
                let color = swatch_color_id(Some(&rs.color), swatches);
                let _ = write!(xml, r#" FillColor="{color}""#);
            }
            if run.bold.is_some() || run.italic.is_some() {
                let _ = write!(xml, r#" FontStyle="{}""#, face(rs.bold, rs.italic));
            }
            if run.underline.is_some() {
                let _ = write!(xml, r#" Underline="{}""#, rs.underline);
            }
            xml.push('>');
            xml.push_str(inherited_axis(run.bold, run.italic));
            if run.font_family.is_some() || (named_character.is_none() && direct("fontFamily")) {
                let _ = write!(
                    xml,
                    r#"<Properties><AppliedFont type="string">{}</AppliedFont></Properties>"#,
                    escape_xml(&rs.font_family)
                );
            }
            xml.push_str("<Content>");
            xml.push_str(&escape_xml(&run.text).replace("{{page}}", "<?ACE 18?>"));
            xml.push_str("</Content>");
            if j + 1 == runs.len() && i + 1 < content.paragraphs.len() {
                xml.push_str("<Br/>");
            }
            xml.push_str("</CharacterStyleRange>");
        }
        xml.push_str("</ParagraphStyleRange>");
    }
    xml.push_str("</Story></idPkg:Story>");
    xml
}

/// Story names as InDesign makes them: "u" and a hexadecimal number. It rejects other names,
/// such as `Story_u1`, and the frames then open empty.
struct StoryIds {
    used: std::collections::HashSet<String>,
    next: u32,
}

impl StoryIds {
    fn new(state: &ProjectState) -> Self {
        let pages = state
            .spreads
            .iter()
            .flat_map(|s| &s.pages)
            .chain(state.master_spreads.iter().flat_map(|m| &m.pages))
            .map(|p| p.id.clone());
        let elements = state
            .spreads
            .iter()
            .flat_map(|s| &s.elements)
            .chain(state.master_spreads.iter().flat_map(|m| &m.elements))
            .map(|e| e.id().to_owned());
        let parents = state.master_spreads.iter().map(|m| m.id.clone());
        let layers = state.layers.iter().map(|l| l.id.clone());
        Self {
            used: pages.chain(elements).chain(parents).chain(layers).collect(),
            next: 0xf0_0000,
        }
    }

    fn next_id(&mut self) -> String {
        loop {
            let id = format!("u{:x}", self.next);
            self.next += 1;
            if !self.used.contains(&id) {
                return id;
            }
        }
    }
}

pub fn export_document_to_idml_bytes(state: &ProjectState) -> Result<Vec<u8>, String> {
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    files.push((
        "mimetype".into(),
        b"application/vnd.adobe.indesign-idml-package".to_vec(),
    ));
    files.push((
        "META-INF/container.xml".into(),
        r#"<?xml version="1.0" encoding="UTF-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles>
    <rootfile full-path="designmap.xml" media-type="text/xml"/>
  </rootfiles>
</container>"#
            .as_bytes()
            .to_vec(),
    ));

    let pw = (state.settings.width_mm * MM_TO_PT * 100.0).round() / 100.0;
    let ph = (state.settings.height_mm * MM_TO_PT * 100.0).round() / 100.0;
    let bleed = (state.settings.bleed_mm * MM_TO_PT * 100.0).round() / 100.0;

    let grid = &state.settings.baseline_grid;
    let prefs = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<idPkg:Preferences xmlns:idPkg="{IDML_NS}" DOMVersion="8.0">
  <DocumentPreference PageWidth="{pw}" PageHeight="{ph}" PagesPerDocument="1" AllowPageShuffle="false" FacingPages="{}" DocumentBleedTopOffset="{bleed}" DocumentBleedBottomOffset="{bleed}" DocumentBleedInsideOrLeftOffset="{bleed}" DocumentBleedOutsideOrRightOffset="{bleed}"/>
  <MarginPreference Top="{:.2}" Bottom="{:.2}" Left="{:.2}" Right="{:.2}" ColumnCount="{}" ColumnGutter="{:.2}"/>
  <GridPreference BaselineStart="{}" BaselineDivision="{}" BaselineGridShown="{}" BaselineGridRelativeOption="TopOfPageOfBaselineGridRelativeOption"/>
</idPkg:Preferences>"#,
        state.settings.facing_pages,
        state.settings.margins.top_mm * MM_TO_PT,
        state.settings.margins.bottom_mm * MM_TO_PT,
        state.settings.margins.inside_mm * MM_TO_PT,
        state.settings.margins.outside_mm * MM_TO_PT,
        state.settings.column_count.max(1),
        state.settings.column_gutter_mm * MM_TO_PT,
        grid.start_mm * MM_TO_PT,
        grid.increment_pt,
        grid.enabled && state.show_baseline_grid,
    );
    files.push(("Resources/Preferences.xml".into(), prefs.into_bytes()));

    let mut swatches = HashMap::new();
    let mut style_xml = String::new();
    let mut style_ids = HashMap::new();
    for st in &state.paragraph_styles {
        let sid = format!("ParagraphStyle/{}", escape_xml(&st.id));
        if st.id.is_empty() || style_ids.insert(st.id.as_str(), sid.clone()).is_some() {
            return Err(format!(
                "Missing or duplicate paragraph style ID: {}",
                st.id
            ));
        }
        let metrics = styles::paragraph_metrics(st);
        let parent = st.based_on_id.as_deref().map_or_else(String::new, |id| {
            format!(
                r#"<BasedOn type="object">ParagraphStyle/{}</BasedOn>"#,
                escape_xml(id)
            )
        });
        let fc = swatch_color_id(Some(&st.color), &mut swatches);
        let lead = st.font_size_pt * st.line_height;
        let tracking = st.letter_spacing_pt * 1000. / st.font_size_pt.max(0.01);
        let name = face(st.bold.unwrap_or(false), st.italic.unwrap_or(false));
        let align = justification(&st.alignment);
        let snap = grid_alignment(grid.enabled && st.snap_to_baseline);
        let _ = writeln!(
            style_xml,
            r#"    <ParagraphStyle Self="{sid}" Name="{}" PointSize="{}" FillColor="{fc}" Tracking="{tracking}" FontStyle="{name}" Justification="{align}" GridAlignment="{snap}"{metrics}><Properties>{parent}<Leading type="unit">{lead}</Leading><AppliedFont type="string">{}</AppliedFont></Properties></ParagraphStyle>"#,
            escape_xml(&st.name),
            st.font_size_pt,
            escape_xml(&st.font_family)
        );
    }

    let characters = character_xml(state, &mut swatches)?;
    let objects = styles::objects(state, &mut swatches)?;
    let styles = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<idPkg:Styles xmlns:idPkg="{IDML_NS}" DOMVersion="8.0">
  <?recto-style-ids?>
  <RootObjectStyleGroup Self="RootObjectStyleGroup">{objects}</RootObjectStyleGroup>
  <RootParagraphStyleGroup Self="RootParagraphStyleGroup">
    <ParagraphStyle Self="ParagraphStyle/$ID/NormalParagraphStyle" Name="$ID/NormalParagraphStyle" PointSize="10"/>
{style_xml}  </RootParagraphStyleGroup>
  <RootCharacterStyleGroup Self="RootCharacterStyleGroup"><CharacterStyle Self="CharacterStyle/$ID/[No character style]" Name="$ID/[No character style]"/>{characters}</RootCharacterStyleGroup>
</idPkg:Styles>"#
    );
    files.push(("Resources/Styles.xml".into(), styles.into_bytes()));

    let mut assets = assets::Assets::default();
    let mut story_refs = String::new();
    let mut spread_refs = String::new();
    let mut story_by_frame = HashMap::new();
    let mut story_ids = StoryIds::new(state);
    let mut story_list = Vec::new();
    // Independent namespaces keep a repeated parent from claiming a document story.
    for threads in [text_threads(&state.spreads)?, parent_threads(state)?] {
        for chain in threads {
            let story_id = story_ids.next_id();
            story_list.push(story_id.clone());
            let story_path = format!("Stories/{story_id}.xml");
            let _ = writeln!(story_refs, r#"  <idPkg:Story src="{story_path}"/>"#);
            let xml = story_xml(chain[0], &story_id, state, &style_ids, &mut swatches);
            files.push((story_path, xml.into_bytes()));
            for frame in chain {
                if story_by_frame
                    .insert(frame.id.as_str(), story_id.clone())
                    .is_some()
                {
                    return Err(format!(
                        "Repeated text frame across parent and document: {}",
                        frame.id
                    ));
                }
            }
        }
    }

    let mut master_refs = String::new();
    let documents = state
        .spreads
        .iter()
        .map(|s| (&s.pages, s.elements.as_slice(), &s.master_spread_id, None));
    let parents = state.master_spreads.iter().map(|m| {
        (
            &m.pages,
            m.elements.as_slice(),
            &m.parent_master_id,
            Some(m),
        )
    });
    for (s_idx, (pages, elements, parent, master)) in documents.chain(parents).enumerate() {
        let (kind, spread_id, spread_path, meta) = if let Some(m) = master {
            let path = format!(
                "MasterSpreads/MasterSpread_{}.xml",
                s_idx + 1 - state.spreads.len()
            );
            let _ = writeln!(master_refs, r#"  <idPkg:MasterSpread src="{path}"/>"#);
            (
                "MasterSpread",
                escape_xml(&m.id),
                path,
                format!(
                    r#" BaseName="{}" NamePrefix="{}""#,
                    escape_xml(&m.name),
                    escape_xml(&m.prefix)
                ),
            )
        } else {
            let id = format!("Spread_s{}", s_idx + 1);
            let path = format!("Spreads/{id}.xml");
            let _ = writeln!(spread_refs, r#"  <idPkg:Spread src="{path}"/>"#);
            ("Spread", id, path, String::new())
        };
        let applied = escape_xml(parent.as_deref().unwrap_or("n"));
        // InDesign's spread coordinates start at the spine.
        let left_of_spine = pages.len() > 1 || pages.first().is_some_and(|p| p.side == "left");
        let spine = if left_of_spine { pw } else { 0. };
        let mut page_xml = String::new();
        for (p_idx, page) in pages.iter().enumerate() {
            let x_off = p_idx as f64 * pw - spine;
            let _ = writeln!(
                page_xml,
                r#"    <Page Self="{}" AppliedMaster="{applied}" GeometricBounds="0 0 {ph:.8} {pw:.8}" ItemTransform="1 0 0 1 {x_off:.8} 0"/>"#,
                escape_xml(&page.id)
            );
        }

        let mut items_xml = String::new();
        for el in elements {
            let page = pages
                .iter()
                .position(|page| page.id == el.page_id())
                .unwrap_or(0);
            let x = el.x() * MM_TO_PT + page as f64 * pw - spine;
            let (mut appearance, effects) = styles::item(el, state, &mut swatches);
            let (layer, locked, nonprinting) = match el {
                CanvasElement::Text(t) => (&t.layer_id, t.locked, t.nonprinting),
                CanvasElement::Shape(t) => (&t.layer_id, t.locked, t.nonprinting),
                CanvasElement::Path(t) => (&t.layer_id, t.locked, t.nonprinting),
                CanvasElement::Image(t) => (&t.layer_id, t.locked, t.nonprinting),
                CanvasElement::Table(t) => (&t.layer_id, t.locked, t.nonprinting),
            };
            let _ = write!(
                appearance,
                r#" ItemLayer="{}" Locked="{locked}" Nonprinting="{}""#,
                escape_xml(layer.as_deref().unwrap_or(&state.active_layer_id)),
                nonprinting.unwrap_or(false)
            );
            match el {
                CanvasElement::Text(t) => {
                    let story_id = &story_by_frame[t.id.as_str()];
                    let previous = escape_xml(t.prev_frame_id.as_deref().unwrap_or("n"));
                    let next = escape_xml(t.next_frame_id.as_deref().unwrap_or("n"));
                    let cols = t.columns;
                    let gutter = t.column_gutter_mm * MM_TO_PT;
                    let y = t.y * MM_TO_PT;
                    let w = t.width * MM_TO_PT;
                    let h = t.height * MM_TO_PT;
                    let _ = writeln!(
                        items_xml,
                        r#"    <TextFrame Self="{}" ParentStory="{story_id}"{appearance} PreviousTextFrame="{previous}" NextTextFrame="{next}" ItemTransform="1 0 0 1 {x:.8} {y:.8}"><Properties><PathGeometry><GeometryPathType PathOpen="false"><PathPointArray><PathPointType Anchor="0 0" LeftDirection="0 0" RightDirection="0 0"/><PathPointType Anchor="{w:.8} 0" LeftDirection="{w:.8} 0" RightDirection="{w:.8} 0"/><PathPointType Anchor="{w:.8} {h:.8}" LeftDirection="{w:.8} {h:.8}" RightDirection="{w:.8} {h:.8}"/><PathPointType Anchor="0 {h:.8}" LeftDirection="0 {h:.8}" RightDirection="0 {h:.8}"/></PathPointArray></GeometryPathType></PathGeometry></Properties>{}{}</TextFrame>"#,
                        escape_xml(&t.id),
                        effects.transparency(),
                        effects.text_frame_preference(Some((cols, gutter)))
                    );
                }
                CanvasElement::Shape(s) => {
                    let tag = if s.shape_kind == "ellipse" {
                        "Oval"
                    } else {
                        "Rectangle"
                    };
                    let y = s.y * MM_TO_PT;
                    let w = s.width * MM_TO_PT;
                    let h = s.height * MM_TO_PT;
                    if s.shape_kind == "line" {
                        let _ = writeln!(
                            items_xml,
                            r#"    <GraphicLine Self="{}"{appearance} ItemTransform="1 0 0 1 {x:.8} {y:.8}"><?recto-line?><Properties><PathGeometry><GeometryPathType PathOpen="true"><PathPointArray><PathPointType Anchor="0 0" LeftDirection="0 0" RightDirection="0 0"/><PathPointType Anchor="{w:.8} {h:.8}" LeftDirection="{w:.8} {h:.8}" RightDirection="{w:.8} {h:.8}"/></PathPointArray></GeometryPathType></PathGeometry></Properties>{}</GraphicLine>"#,
                            escape_xml(&s.id),
                            effects.transparency()
                        );
                        continue;
                    }
                    let _ = writeln!(
                        items_xml,
                        r#"    <{tag} Self="{}"{appearance} ItemTransform="1 0 0 1 {x:.8} {y:.8}"><Properties><PathGeometry><GeometryPathType PathOpen="false"><PathPointArray><PathPointType Anchor="0 0" LeftDirection="0 0" RightDirection="0 0"/><PathPointType Anchor="{w:.8} 0" LeftDirection="{w:.8} 0" RightDirection="{w:.8} 0"/><PathPointType Anchor="{w:.8} {h:.8}" LeftDirection="{w:.8} {h:.8}" RightDirection="{w:.8} {h:.8}"/><PathPointType Anchor="0 {h:.8}" LeftDirection="0 {h:.8}" RightDirection="0 {h:.8}"/></PathPointArray></GeometryPathType></PathGeometry></Properties>{}</{tag}>"#,
                        escape_xml(&s.id),
                        effects.transparency()
                    );
                }
                CanvasElement::Path(p) => {
                    let y = p.y * MM_TO_PT;
                    let mut pts = String::new();
                    for n in &p.nodes {
                        let nx = n.x * MM_TO_PT;
                        let ny = n.y * MM_TO_PT;
                        let _ = write!(
                            pts,
                            r#"<PathPointType Anchor="{nx:.8} {ny:.8}" LeftDirection="{nx:.8} {ny:.8}" RightDirection="{nx:.8} {ny:.8}"/>"#
                        );
                    }
                    let _ = writeln!(
                        items_xml,
                        r#"    <Polygon Self="{}"{appearance} ItemTransform="1 0 0 1 {x:.8} {y:.8}"><Properties><PathGeometry><GeometryPathType PathOpen="{}"><PathPointArray>{pts}</PathPointArray></GeometryPathType></PathGeometry></Properties>{}</Polygon>"#,
                        escape_xml(&p.id),
                        !p.closed,
                        effects.transparency()
                    );
                }
                CanvasElement::Image(img) => {
                    let image = assets.xml(img, &mut files);
                    let name = escape_xml(img.name.as_deref().unwrap_or_default());
                    let y = img.y * MM_TO_PT;
                    let w = img.width * MM_TO_PT;
                    let h = img.height * MM_TO_PT;
                    let _ = writeln!(
                        items_xml,
                        r#"    <Rectangle Self="{}" ContentType="GraphicType" Name="{name}"{appearance} ItemTransform="1 0 0 1 {x:.6} {y:.6}"><Properties><PathGeometry><GeometryPathType PathOpen="false"><PathPointArray><PathPointType Anchor="0 0" LeftDirection="0 0" RightDirection="0 0"/><PathPointType Anchor="{w:.6} 0" LeftDirection="{w:.6} 0" RightDirection="{w:.6} 0"/><PathPointType Anchor="{w:.6} {h:.6}" LeftDirection="{w:.6} {h:.6}" RightDirection="{w:.6} {h:.6}"/><PathPointType Anchor="0 {h:.6}" LeftDirection="0 {h:.6}" RightDirection="0 {h:.6}"/></PathPointArray></GeometryPathType></PathGeometry></Properties>{image}{}</Rectangle>"#,
                        escape_xml(&img.id),
                        effects.transparency()
                    );
                }
                CanvasElement::Table(t) => {
                    if table_issue(t).is_some() {
                        continue;
                    }
                    let id = story_ids.next_id();
                    story_list.push(id.clone());
                    let path = format!("Stories/{id}.xml");
                    let _ = writeln!(story_refs, r#"  <idPkg:Story src="{path}"/>"#);
                    files.push((path, tables::xml(t, &id, &mut swatches).into_bytes()));
                    let frame = escape_xml(&t.id);
                    let (y, w, h) = (t.y * MM_TO_PT, t.width * MM_TO_PT, t.height * MM_TO_PT);
                    let _ = writeln!(
                        items_xml,
                        r#"    <TextFrame Self="{frame}" ParentStory="{id}"{appearance} PreviousTextFrame="n" NextTextFrame="n" ItemTransform="1 0 0 1 {x:.6} {y:.6}"><Properties><PathGeometry><GeometryPathType PathOpen="false"><PathPointArray><PathPointType Anchor="0 0" LeftDirection="0 0" RightDirection="0 0"/><PathPointType Anchor="{w} 0" LeftDirection="{w} 0" RightDirection="{w} 0"/><PathPointType Anchor="{w} {h}" LeftDirection="{w} {h}" RightDirection="{w} {h}"/><PathPointType Anchor="0 {h}" LeftDirection="0 {h}" RightDirection="0 {h}"/></PathPointArray></GeometryPathType></PathGeometry></Properties>{}{}</TextFrame>"#,
                        effects.transparency(),
                        effects.text_frame_preference(None)
                    );
                }
            }
        }

        // Parents are applied on each page. Spreads are stacked down the pasteboard.
        let placement = if master.is_some() {
            String::from(r#" ItemTransform="1 0 0 1 0 0""#)
        } else {
            format!(
                r#" BindingLocation="{}" AllowPageShuffle="false" ItemTransform="1 0 0 1 0 {:.8}""#,
                u8::from(left_of_spine),
                s_idx as f64 * (ph + 144.)
            )
        };
        let page_count = pages.len();
        let spread_xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<idPkg:{kind} xmlns:idPkg="{IDML_NS}" DOMVersion="8.0">
  <{kind} Self="{spread_id}"{meta} PageCount="{page_count}"{placement}>
{page_xml}{items_xml}  </{kind}>
</idPkg:{kind}>"#
        );
        files.push((spread_path, spread_xml.into_bytes()));
    }

    let mut definitions: Vec<_> = swatches.into_values().collect();
    definitions.sort_unstable();
    let swatch_defs = definitions.join("\n  ");
    let stroke_styles = styles::stroke_styles(state);
    let graphic = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<idPkg:Graphic xmlns:idPkg="{IDML_NS}" DOMVersion="8.0">
  <Color Self="Color/Black" Name="Black" Model="Process" Space="CMYK" ColorValue="0 0 0 100"/>
  <Swatch Self="Swatch/None" Name="None"/>
  {swatch_defs}
  {stroke_styles}
</idPkg:Graphic>"#
    );
    files.push(("Resources/Graphic.xml".into(), graphic.into_bytes()));

    let mut layer_xml = String::new();
    for l in &state.layers {
        let _ = writeln!(
            layer_xml,
            r#"  <Layer Self="{}" Name="{}" Visible="{}" Locked="{}" Printable="{}"/>"#,
            escape_xml(&l.id),
            escape_xml(&l.name),
            l.visible,
            l.locked,
            l.printable.unwrap_or(true)
        );
    }

    let sections = styles::sections(state);
    // InDesign refuses a package without the `aid` instruction. It reads stories after the
    // spreads that refer to them, as it writes them.
    let story_list = story_list.join(" ");
    let designmap = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<?aid style="50" type="document" readerVersion="6.0" featureSet="257" product="8.0(370)" ?>
<Document xmlns:idPkg="{IDML_NS}" DOMVersion="8.0" Name="{}" ActiveLayer="{}" StoryList="{story_list}">
  <idPkg:Graphic src="Resources/Graphic.xml"/>
  <idPkg:Styles src="Resources/Styles.xml"/>
  <idPkg:Preferences src="Resources/Preferences.xml"/>
{layer_xml}{sections}{master_refs}{spread_refs}{story_refs}</Document>"#,
        escape_xml(&state.settings.title),
        escape_xml(&state.active_layer_id)
    );
    files.push(("designmap.xml".into(), designmap.into_bytes()));

    let mut cursor = Cursor::new(Vec::new());
    {
        let mut zip = ZipWriter::new(&mut cursor);
        let stored = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Stored)
            .last_modified_time(DateTime::default());
        let deflated = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Deflated)
            .last_modified_time(DateTime::default());
        for (name, bytes) in &files {
            let opts = if name == "mimetype" { stored } else { deflated };
            zip.start_file(name, opts).map_err(|e| e.to_string())?;
            zip.write_all(bytes).map_err(|e| e.to_string())?;
        }
        zip.finish().map_err(|e| e.to_string())?;
    }
    Ok(cursor.into_inner())
}

pub fn export_idml_validation_kit_bytes(state: &ProjectState) -> Result<Vec<u8>, String> {
    let idml_bytes = export_document_to_idml_bytes(state)?;
    let report = serde_json::to_vec_pretty(&idml_handoff(state)?).map_err(|e| e.to_string())?;
    let slug: String = state
        .settings
        .title
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect::<String>()
        .trim_matches('-')
        .to_string();
    let base = if slug.is_empty() {
        "publication"
    } else {
        &slug
    };
    let idml_name = format!("{base}.idml");
    // This script is an exported asset for licensed InDesign. Recto does
    // not execute it or require a script engine.
    let jsx = include_str!("../../../public/conversion/Recto-Validate-IDML.jsx");
    let readme = format!(
        "Recto Studio InDesign Validation Kit\n\nContents:\n- {idml_name}: Adobe InDesign IDML interchange package\n- handoff.json: Recto story and style counts and estimated overset heads\n- Recto-Validate-IDML.jsx: ExtendScript round-trip validation check for Adobe InDesign\n"
    );

    let mut cursor = Cursor::new(Vec::new());
    {
        let mut zip = ZipWriter::new(&mut cursor);
        let deflated = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Deflated)
            .last_modified_time(DateTime::default());
        for (name, bytes) in [
            (idml_name.as_str(), idml_bytes.as_slice()),
            ("Recto-Validate-IDML.jsx", jsx.as_bytes()),
            ("README.txt", readme.as_bytes()),
            ("handoff.json", report.as_slice()),
        ] {
            zip.start_file(name, deflated).map_err(|e| e.to_string())?;
            zip.write_all(bytes).map_err(|e| e.to_string())?;
        }
        zip.finish().map_err(|e| e.to_string())?;
    }
    Ok(cursor.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swatch_ids_are_safe_distinct_and_canonical() {
        let mut definitions = HashMap::new();
        for (color, id) in [
            ("#ff0000", "RGB_255_0_0"),
            ("#011700", "RGB_1_23_0"),
            ("#0c0300", "RGB_12_3_0"),
            ("cmyk(1,23,0,0)", "CMYK_1_23_0_0"),
            ("cmyk(12,3,0,0)", "CMYK_12_3_0_0"),
            ("cmyk(10.01,20,0,100)", "CMYK_10p01_20_0_100"),
            ("cmyk(10.02,20,0,100)", "CMYK_10p02_20_0_100"),
        ] {
            let actual = swatch_color_id(Some(color), &mut definitions);
            assert_eq!(actual, format!("Color/Recto_{id}"));
            assert!(definitions[&actual].contains(&format!(r#"Self="{actual}""#)));
        }
        for alias in ["red", "rgb(255,0,0)", "CMYK(10.010%,20,-0,100)"] {
            swatch_color_id(Some(alias), &mut definitions);
        }
        assert_eq!(definitions.len(), 7);
        let swatch = &definitions["Color/Recto_CMYK_10p01_20_0_100"];
        assert!(swatch.contains(r#"Name="Recto CMYK 10.01 20 0 100""#));
        assert!(swatch.contains(r#"ColorValue="10.01 20 0 100""#));
        assert!(definitions["Color/Recto_RGB_255_0_0"].contains(r#"Name="Recto RGB 255 0 0""#));
    }
}
