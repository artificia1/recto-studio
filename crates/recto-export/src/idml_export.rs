use std::collections::HashMap;
use std::fmt::Write as _;
use std::io::{Cursor, Write as _};

use recto_core::model::types::{CanvasElement, ProjectState, StoryRun, TextElement};
use recto_core::story::{plain_story, story_text};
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
    // A threaded head may contain the whole manuscript. Export only this
    // frame's composed slice, falling back to its current text after edits.
    let plain;
    let content = if let Some(c) = frame
        .text_content
        .as_ref()
        .or(frame.story_content.as_ref())
        .filter(|c| story_text(c) == frame.text)
    {
        c
    } else {
        plain = plain_story(&frame.text, frame.paragraph_style_id.as_deref());
        &plain
    };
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
            let explicit = run.character_style_id.is_some();
            xml.push_str(r#"<CharacterStyleRange AppliedCharacterStyle="CharacterStyle/$ID/[No character style]""#);
            if explicit || run.font_size_pt.is_some() {
                let _ = write!(xml, r#" PointSize="{}""#, rs.font_size_pt);
            }
            if explicit || run.color.is_some() || direct("color") {
                let color = swatch_color_id(Some(&rs.color), swatches);
                let _ = write!(xml, r#" FillColor="{color}""#);
            }
            if explicit || run.bold.is_some() || run.italic.is_some() {
                let _ = write!(xml, r#" FontStyle="{}""#, face(rs.bold, rs.italic));
            }
            if explicit || run.underline.is_some() {
                let _ = write!(xml, r#" Underline="{}""#, rs.underline);
            }
            xml.push('>');
            if explicit || run.font_family.is_some() || direct("fontFamily") {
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

    let styles = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<idPkg:Styles xmlns:idPkg="{IDML_NS}" DOMVersion="8.0">
  <RootParagraphStyleGroup Self="RootParagraphStyleGroup">
    <ParagraphStyle Self="ParagraphStyle/$ID/NormalParagraphStyle" Name="$ID/NormalParagraphStyle" PointSize="10"/>
{style_xml}  </RootParagraphStyleGroup>
  <RootCharacterStyleGroup Self="RootCharacterStyleGroup"><CharacterStyle Self="CharacterStyle/$ID/[No character style]" Name="$ID/[No character style]"/></RootCharacterStyleGroup>
</idPkg:Styles>"#
    );
    files.push(("Resources/Styles.xml".into(), styles.into_bytes()));

    let mut story_refs = String::new();
    let mut spread_refs = String::new();
    let mut story_idx = 0usize;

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
            match el {
                CanvasElement::Text(t) => {
                    story_idx += 1;
                    let story_id = format!("Story_u{story_idx}");
                    let story_path = format!("Stories/{story_id}.xml");
                    let _ = writeln!(story_refs, r#"  <idPkg:Story src="{story_path}"/>"#);
                    let story_xml = story_xml(t, &story_id, state, &style_ids, &mut swatches);
                    files.push((story_path, story_xml.into_bytes()));

                    let x = t.x * MM_TO_PT;
                    let y = t.y * MM_TO_PT;
                    let w = t.width * MM_TO_PT;
                    let h = t.height * MM_TO_PT;
                    let _ = writeln!(
                        items_xml,
                        r#"    <TextFrame Self="{}" ParentStory="{story_id}" ItemTransform="1 0 0 1 {x:.2} {y:.2}"><Properties><PathGeometry><GeometryPathType PathOpen="false"><PathPointArray><PathPointType Anchor="0 0" LeftDirection="0 0" RightDirection="0 0"/><PathPointType Anchor="{w:.2} 0" LeftDirection="{w:.2} 0" RightDirection="{w:.2} 0"/><PathPointType Anchor="{w:.2} {h:.2}" LeftDirection="{w:.2} {h:.2}" RightDirection="{w:.2} {h:.2}"/><PathPointType Anchor="0 {h:.2}" LeftDirection="0 {h:.2}" RightDirection="0 {h:.2}"/></PathPointArray></GeometryPathType></PathGeometry></Properties></TextFrame>"#,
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
                    let x = s.x * MM_TO_PT;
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
                    let x = p.x * MM_TO_PT;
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
                    let x = img.x * MM_TO_PT;
                    let y = img.y * MM_TO_PT;
                    let w = img.width * MM_TO_PT;
                    let h = img.height * MM_TO_PT;
                    let _ = writeln!(
                        items_xml,
                        r#"    <Rectangle Self="{}" ItemTransform="1 0 0 1 {x:.2} {y:.2}"><Properties><PathGeometry><GeometryPathType PathOpen="false"><PathPointArray><PathPointType Anchor="0 0" LeftDirection="0 0" RightDirection="0 0"/><PathPointType Anchor="{w:.2} 0" LeftDirection="{w:.2} 0" RightDirection="{w:.2} 0"/><PathPointType Anchor="{w:.2} {h:.2}" LeftDirection="{w:.2} {h:.2}" RightDirection="{w:.2} {h:.2}"/><PathPointType Anchor="0 {h:.2}" LeftDirection="0 {h:.2}" RightDirection="0 {h:.2}"/></PathPointArray></GeometryPathType></PathGeometry></Properties></Rectangle>"#,
                        escape_xml(&img.id)
                    );
                }
                CanvasElement::Table(_) => {}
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

    let swatch_defs: String = swatches.values().cloned().collect::<Vec<_>>().join("\n  ");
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
    let jsx = format!(
        r#"// Recto Studio InDesign Validation Kit Script
var scriptFile = new File($.fileName);
var idmlFile = new File(scriptFile.parent.fsName + "/{idml_name}");
if (!idmlFile.exists) {{
  alert("Place {idml_name} next to this script before running.");
}} else {{
  var doc = app.open(idmlFile);
  alert("Opened " + doc.name + " · Pages: " + doc.pages.length + " · Stories: " + doc.stories.length);
}}
"#
    );
    let readme = format!(
        "Recto Studio InDesign Validation Kit\n\nContents:\n- {idml_name}: Adobe InDesign IDML interchange package\n- Recto-Validate-IDML.jsx: ExtendScript round-trip validation check for Adobe InDesign\n"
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
        ] {
            zip.start_file(name, deflated).map_err(|e| e.to_string())?;
            zip.write_all(bytes).map_err(|e| e.to_string())?;
        }
        zip.finish().map_err(|e| e.to_string())?;
    }
    Ok(cursor.into_inner())
}
