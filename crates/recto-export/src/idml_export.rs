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
        let key = format!(
            "CMYK {:.1} {:.1} {:.1} {:.1}",
            cmyk[0], cmyk[1], cmyk[2], cmyk[3]
        );
        let name = format!("Recto {key}");
        let id = format!("Color/{name}");
        swatches.entry(id.clone()).or_insert_with(|| {
            format!(
                r#"<Color Self="{id}" Name="{name}" Model="Process" Space="CMYK" ColorValue="{:.1} {:.1} {:.1} {:.1}"/>"#,
                cmyk[0], cmyk[1], cmyk[2], cmyk[3]
            )
        });
        return id;
    }
    if let Some([r, g, b]) = rgb_color(raw) {
        let name = format!("Recto RGB {r} {g} {b}");
        let id = format!("Color/{name}");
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
        ..Default::default()
    };
    for el in state.spreads.iter().flat_map(|s| &s.elements) {
        if let CanvasElement::Table(t) = el {
            if table_issue(t).is_some() {
                report.skipped_tables += 1;
            } else {
                report.tables += 1;
                report.stories += 1;
                report.text_frames += 1;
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
        if direct("alignment") {
            let _ = write!(xml, r#" Justification="{align}""#);
        }
        if direct("snapToBaseline") {
            let _ = write!(xml, r#" GridAlignment="{grid}""#);
        }
        if direct("lineHeight") {
            let _ = write!(xml, r#" Leading="{lead}""#);
        }
        if direct("fontSizePt") {
            let _ = write!(xml, r#" PointSize="{pt}""#);
        }
        if direct("letterSpacingPt") {
            let _ = write!(xml, r#" Tracking="{tracking}""#);
        }
        xml.push('>');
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
  <DocumentPreference PageWidth="{pw}" PageHeight="{ph}" PagesPerSpread="{}" FacingPages="{}" DocumentBleedTopOffset="{bleed}" DocumentBleedBottomOffset="{bleed}" DocumentBleedInsideOrLeftOffset="{bleed}" DocumentBleedOutsideOrRightOffset="{bleed}"/>
  <MarginPreference Top="{:.2}" Bottom="{:.2}" Left="{:.2}" Right="{:.2}" ColumnCount="{}" ColumnGutter="{:.2}"/>
  <GridPreference BaselineStart="{}" BaselineDivision="{}" BaselineShown="{}" BaselineGridRelativeOption="TopOfPage"/>
</idPkg:Preferences>"#,
        if state.settings.facing_pages { 2 } else { 1 },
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
    for (idx, st) in state.paragraph_styles.iter().enumerate() {
        let sid = format!("ParagraphStyle/RectoStyle{}", idx + 1);
        style_ids.insert(st.id.as_str(), sid.clone());
        let fc = swatch_color_id(Some(&st.color), &mut swatches);
        let lead = st.font_size_pt * st.line_height;
        let tracking = st.letter_spacing_pt * 1000. / st.font_size_pt.max(0.01);
        let name = face(st.bold.unwrap_or(false), st.italic.unwrap_or(false));
        let align = justification(&st.alignment);
        let snap = grid_alignment(grid.enabled && st.snap_to_baseline);
        let _ = writeln!(
            style_xml,
            r#"    <ParagraphStyle Self="{sid}" Name="{}" PointSize="{}" Leading="{lead}" FillColor="{fc}" Tracking="{tracking}" FontStyle="{name}" Justification="{align}" GridAlignment="{snap}"><Properties><AppliedFont type="string">{}</AppliedFont></Properties></ParagraphStyle>"#,
            escape_xml(&st.name),
            st.font_size_pt,
            escape_xml(&st.font_family)
        );
    }

    let characters = character_xml(state, &mut swatches)?;
    let styles = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<idPkg:Styles xmlns:idPkg="{IDML_NS}" DOMVersion="8.0">
  <RootParagraphStyleGroup Self="RootParagraphStyleGroup">
    <ParagraphStyle Self="ParagraphStyle/$ID/NormalParagraphStyle" Name="$ID/NormalParagraphStyle" PointSize="10"/>
{style_xml}  </RootParagraphStyleGroup>
  <RootCharacterStyleGroup Self="RootCharacterStyleGroup"><CharacterStyle Self="CharacterStyle/$ID/[No character style]" Name="$ID/[No character style]"/>{characters}</RootCharacterStyleGroup>
</idPkg:Styles>"#
    );
    files.push(("Resources/Styles.xml".into(), styles.into_bytes()));

    let mut table_index = 0;
    let mut assets = assets::Assets::default();
    let mut story_refs = String::new();
    let mut spread_refs = String::new();
    let mut story_by_frame = HashMap::new();
    for (idx, chain) in text_threads(&state.spreads)?.into_iter().enumerate() {
        let story_id = format!("Story_u{}", idx + 1);
        let story_path = format!("Stories/{story_id}.xml");
        let _ = writeln!(story_refs, r#"  <idPkg:Story src="{story_path}"/>"#);
        let xml = story_xml(chain[0], &story_id, state, &style_ids, &mut swatches);
        files.push((story_path, xml.into_bytes()));
        for frame in chain {
            story_by_frame.insert(frame.id.as_str(), story_id.clone());
        }
    }

    for (s_idx, spread) in state.spreads.iter().enumerate() {
        let spread_id = format!("Spread_s{}", s_idx + 1);
        let spread_path = format!("Spreads/{spread_id}.xml");
        let _ = writeln!(spread_refs, r#"  <idPkg:Spread src="{spread_path}"/>"#);

        let mut page_xml = String::new();
        for (p_idx, page) in spread.pages.iter().enumerate() {
            let x_off = p_idx as f64 * pw;
            let _ = writeln!(
                page_xml,
                r#"    <Page Self="{}" GeometricBounds="0 {x_off:.2} {ph:.2} {:.2}" ItemTransform="1 0 0 1 0 0"/>"#,
                escape_xml(&page.id),
                x_off + pw
            );
        }

        let mut items_xml = String::new();
        for el in &spread.elements {
            let page = spread
                .pages
                .iter()
                .position(|page| page.id == el.page_id())
                .unwrap_or(0);
            let x = el.x() * MM_TO_PT + page as f64 * pw;
            match el {
                CanvasElement::Text(t) => {
                    let story_id = &story_by_frame[t.id.as_str()];
                    let previous = escape_xml(t.prev_frame_id.as_deref().unwrap_or("n"));
                    let next = escape_xml(t.next_frame_id.as_deref().unwrap_or("n"));
                    let y = t.y * MM_TO_PT;
                    let w = t.width * MM_TO_PT;
                    let h = t.height * MM_TO_PT;
                    let _ = writeln!(
                        items_xml,
                        r#"    <TextFrame Self="{}" ParentStory="{story_id}" PreviousTextFrame="{previous}" NextTextFrame="{next}" ItemTransform="1 0 0 1 {x:.2} {y:.2}"><Properties><PathGeometry><GeometryPathType PathOpen="false"><PathPointArray><PathPointType Anchor="0 0" LeftDirection="0 0" RightDirection="0 0"/><PathPointType Anchor="{w:.2} 0" LeftDirection="{w:.2} 0" RightDirection="{w:.2} 0"/><PathPointType Anchor="{w:.2} {h:.2}" LeftDirection="{w:.2} {h:.2}" RightDirection="{w:.2} {h:.2}"/><PathPointType Anchor="0 {h:.2}" LeftDirection="0 {h:.2}" RightDirection="0 {h:.2}"/></PathPointArray></GeometryPathType></PathGeometry></Properties></TextFrame>"#,
                        escape_xml(&t.id)
                    );
                }
                CanvasElement::Shape(s) => {
                    let fc = swatch_color_id(Some(&s.fill_color), &mut swatches);
                    let sc = swatch_color_id(Some(&s.stroke_color), &mut swatches);
                    let tag = if s.shape_kind == "ellipse" {
                        "Oval"
                    } else {
                        "Rectangle"
                    };
                    let y = s.y * MM_TO_PT;
                    let w = s.width * MM_TO_PT;
                    let h = s.height * MM_TO_PT;
                    let _ = writeln!(
                        items_xml,
                        r#"    <{tag} Self="{}" FillColor="{fc}" StrokeColor="{sc}" StrokeWeight="{:.2}" ItemTransform="1 0 0 1 {x:.2} {y:.2}"><Properties><PathGeometry><GeometryPathType PathOpen="false"><PathPointArray><PathPointType Anchor="0 0" LeftDirection="0 0" RightDirection="0 0"/><PathPointType Anchor="{w:.2} 0" LeftDirection="{w:.2} 0" RightDirection="{w:.2} 0"/><PathPointType Anchor="{w:.2} {h:.2}" LeftDirection="{w:.2} {h:.2}" RightDirection="{w:.2} {h:.2}"/><PathPointType Anchor="0 {h:.2}" LeftDirection="0 {h:.2}" RightDirection="0 {h:.2}"/></PathPointArray></GeometryPathType></PathGeometry></Properties></{tag}>"#,
                        escape_xml(&s.id),
                        s.stroke_width_mm * MM_TO_PT
                    );
                }
                CanvasElement::Path(p) => {
                    let fc = swatch_color_id(Some(&p.fill_color), &mut swatches);
                    let y = p.y * MM_TO_PT;
                    let mut pts = String::new();
                    for n in &p.nodes {
                        let nx = n.x * MM_TO_PT;
                        let ny = n.y * MM_TO_PT;
                        let _ = write!(
                            pts,
                            r#"<PathPointType Anchor="{nx:.2} {ny:.2}" LeftDirection="{nx:.2} {ny:.2}" RightDirection="{nx:.2} {ny:.2}"/>"#
                        );
                    }
                    let _ = writeln!(
                        items_xml,
                        r#"    <Polygon Self="{}" FillColor="{fc}" ItemTransform="1 0 0 1 {x:.2} {y:.2}"><Properties><PathGeometry><GeometryPathType PathOpen="{}"><PathPointArray>{pts}</PathPointArray></GeometryPathType></PathGeometry></Properties></Polygon>"#,
                        escape_xml(&p.id),
                        !p.closed
                    );
                }
                CanvasElement::Image(img) => {
                    let image = assets.xml(img, &mut files);
                    let name = escape_xml(img.name.as_deref().unwrap_or_default());
                    let layer =
                        escape_xml(img.layer_id.as_deref().unwrap_or(&state.active_layer_id));
                    let nonprinting = img.nonprinting.unwrap_or(false);
                    let border = swatch_color_id(Some(&img.border_color), &mut swatches);
                    let weight = img.border_width_mm * MM_TO_PT;
                    let y = img.y * MM_TO_PT;
                    let w = img.width * MM_TO_PT;
                    let h = img.height * MM_TO_PT;
                    let _ = writeln!(
                        items_xml,
                        r#"    <Rectangle Self="{}" ContentType="GraphicType" Name="{name}" ItemLayer="{layer}" Nonprinting="{nonprinting}" StrokeColor="{border}" StrokeWeight="{weight:.6}" ItemTransform="1 0 0 1 {x:.6} {y:.6}"><Properties><PathGeometry><GeometryPathType PathOpen="false"><PathPointArray><PathPointType Anchor="0 0" LeftDirection="0 0" RightDirection="0 0"/><PathPointType Anchor="{w:.6} 0" LeftDirection="{w:.6} 0" RightDirection="{w:.6} 0"/><PathPointType Anchor="{w:.6} {h:.6}" LeftDirection="{w:.6} {h:.6}" RightDirection="{w:.6} {h:.6}"/><PathPointType Anchor="0 {h:.6}" LeftDirection="0 {h:.6}" RightDirection="0 {h:.6}"/></PathPointArray></GeometryPathType></PathGeometry></Properties>{image}</Rectangle>"#,
                        escape_xml(&img.id)
                    );
                }
                CanvasElement::Table(t) => {
                    if table_issue(t).is_some() {
                        continue;
                    }
                    table_index += 1;
                    let id = format!("Story_table{table_index}");
                    let path = format!("Stories/{id}.xml");
                    let _ = writeln!(story_refs, r#"  <idPkg:Story src="{path}"/>"#);
                    files.push((path, tables::xml(t, &id, &mut swatches).into_bytes()));
                    let frame = escape_xml(&t.id);
                    let layer = escape_xml(t.layer_id.as_deref().unwrap_or(&state.active_layer_id));
                    let (y, w, h) = (t.y * MM_TO_PT, t.width * MM_TO_PT, t.height * MM_TO_PT);
                    let _ = writeln!(
                        items_xml,
                        r#"    <TextFrame Self="{frame}" ParentStory="{id}" ItemLayer="{layer}" PreviousTextFrame="n" NextTextFrame="n" Nonprinting="{}" ItemTransform="1 0 0 1 {x:.6} {y:.6}"><Properties><PathGeometry><GeometryPathType PathOpen="false"><PathPointArray><PathPointType Anchor="0 0"/><PathPointType Anchor="{w} 0"/><PathPointType Anchor="{w} {h}"/><PathPointType Anchor="0 {h}"/></PathPointArray></GeometryPathType></PathGeometry></Properties></TextFrame>"#,
                        t.nonprinting.unwrap_or(false)
                    );
                }
            }
        }

        let spread_xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<idPkg:Spread xmlns:idPkg="{IDML_NS}" DOMVersion="8.0">
  <Spread Self="{spread_id}">
{page_xml}{items_xml}  </Spread>
</idPkg:Spread>"#
        );
        files.push((spread_path, spread_xml.into_bytes()));
    }

    let mut definitions: Vec<_> = swatches.into_values().collect();
    definitions.sort_unstable();
    let swatch_defs = definitions.join("\n  ");
    let graphic = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<idPkg:Graphic xmlns:idPkg="{IDML_NS}" DOMVersion="8.0">
  <Color Self="Color/Black" Name="Black" Model="Process" Space="CMYK" ColorValue="0 0 0 100"/>
  <Swatch Self="Swatch/None" Name="None"/>
  {swatch_defs}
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

    let designmap = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Document xmlns:idPkg="{IDML_NS}" DOMVersion="8.0" Name="{}" ActiveLayer="{}">
  <idPkg:Graphic src="Resources/Graphic.xml"/>
  <idPkg:Styles src="Resources/Styles.xml"/>
  <idPkg:Preferences src="Resources/Preferences.xml"/>
{layer_xml}{story_refs}{spread_refs}</Document>"#,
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
