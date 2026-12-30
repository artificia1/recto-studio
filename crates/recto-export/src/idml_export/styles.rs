use super::*;
use recto_core::model::types::{ObjectStyle, ParagraphStyle};

pub(super) fn paragraph_metrics(style: &ParagraphStyle) -> String {
    let mut xml = String::new();
    for (key, value) in [
        ("FirstLineIndent", style.first_line_indent_mm),
        ("LeftIndent", style.left_indent_mm),
        ("RightIndent", style.right_indent_mm),
        ("SpaceBefore", style.space_before_mm),
        ("SpaceAfter", style.space_after_mm),
    ] {
        if let Some(mm) = value {
            let _ = write!(xml, r#" {key}="{}""#, mm * MM_TO_PT);
        }
    }
    xml
}

pub(super) fn range_metrics(xml: &mut String, para: &recto_core::model::types::StoryParagraph) {
    if let Some(fmt) = &para.formatting {
        for (key, property) in [
            ("FirstLineIndent", "firstLineIndentMm"),
            ("LeftIndent", "leftIndentMm"),
            ("RightIndent", "rightIndentMm"),
            ("SpaceBefore", "spaceBeforeMm"),
            ("SpaceAfter", "spaceAfterMm"),
        ] {
            if let Some(mm) = fmt.get(property).and_then(|v| v.as_f64()) {
                let _ = write!(xml, r#" {key}="{}""#, mm * MM_TO_PT);
            }
        }
    }
}

#[derive(Default)]
struct Paint<'a> {
    fill: Option<&'a str>,
    stroke: Option<&'a str>,
    width: Option<f64>,
    opacity: Option<f64>,
    dash: Option<&'a str>,
    padding: Option<f64>,
}
impl<'a> Paint<'a> {
    fn style(s: &'a ObjectStyle) -> Self {
        Self {
            fill: s.background_color.as_deref(),
            stroke: s.border_color.as_deref(),
            width: s.border_width_mm,
            opacity: s.opacity,
            dash: s.stroke_dash.as_deref(),
            padding: s.padding_mm,
        }
    }

    fn attributes(&self, parent: Self, colors: &mut HashMap<String, String>) -> String {
        let mut xml = String::new();
        for (key, value, base) in [
            ("FillColor", self.fill, parent.fill),
            ("StrokeColor", self.stroke, parent.stroke),
        ] {
            if let Some(color) = value.filter(|c| !base.is_some_and(|b| b.eq_ignore_ascii_case(c)))
            {
                let id = swatch_color_id(Some(color), colors);
                let _ = write!(xml, r#" {key}="{id}""#);
            }
        }
        let width = self
            .width
            .filter(|v| parent.width.is_none_or(|b| (v - b).abs() > 1e-8));
        if let Some(v) = width {
            let _ = write!(xml, r#" StrokeWeight="{}""#, v * MM_TO_PT);
        }
        if let Some(dash) = self
            .dash
            .filter(|d| !d.is_empty() && Some(*d) != parent.dash)
        {
            let _ = write!(xml, r#" StrokeType="{}""#, escape_xml(&stroke_style(dash)));
        }
        xml
    }
}

pub(super) fn objects(
    state: &ProjectState,
    colors: &mut HashMap<String, String>,
) -> Result<String, String> {
    let mut xml = String::new();
    let mut ids = std::collections::HashSet::new();
    for s in state.object_styles.iter().flatten() {
        if s.id.is_empty() || !ids.insert(&s.id) {
            return Err(format!("Missing or duplicate object style ID: {}", s.id));
        }
        let paint = Paint::style(s);
        let effects = Effects {
            opacity: paint.opacity,
            padding_mm: paint.padding,
        };
        let attrs = paint.attributes(Paint::default(), colors);
        let _ = write!(
            xml,
            r#"<ObjectStyle Self="ObjectStyle/{}" Name="{}"{attrs}>"#,
            escape_xml(&s.id),
            escape_xml(&s.name)
        );
        if let Some(parent) = &s.based_on_id {
            let _ = write!(
                xml,
                r#"<Properties><BasedOn type="object">ObjectStyle/{}</BasedOn></Properties>"#,
                escape_xml(parent)
            );
        }
        xml.push_str(&effects.transparency());
        xml.push_str(&effects.text_frame_preference(None));
        xml.push_str("</ObjectStyle>");
    }
    Ok(xml)
}

/// InDesign's name for a built-in stroke style.
fn stroke_style(dash: &str) -> String {
    let mut name = dash.to_owned();
    if let Some(first) = name.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    format!("StrokeStyle/$ID/{name}")
}

/// Definitions for the stroke styles the document refers to.
pub(super) fn stroke_styles(state: &ProjectState) -> String {
    let mut used = std::collections::BTreeSet::from([stroke_style("solid")]);
    let styles = state.object_styles.iter().flatten();
    used.extend(
        styles
            .filter_map(|s| s.stroke_dash.as_deref())
            .filter(|d| !d.is_empty())
            .map(stroke_style),
    );
    let elements = state
        .spreads
        .iter()
        .flat_map(|s| &s.elements)
        .chain(state.master_spreads.iter().flat_map(|m| &m.elements));
    for element in elements {
        let dash = match element {
            CanvasElement::Shape(t) => &t.stroke_dash,
            CanvasElement::Path(t) => &t.stroke_dash,
            _ => continue,
        };
        if !dash.is_empty() {
            used.insert(stroke_style(dash));
        }
    }
    used.iter()
        .map(|id| {
            let name = id.trim_start_matches("StrokeStyle/");
            format!(
                r#"<StrokeStyle Self="{}" Name="{}"/>"#,
                escape_xml(id),
                escape_xml(name)
            )
        })
        .collect()
}

/// What InDesign keeps in child elements of a page item rather than in its attributes.
#[derive(Default)]
pub(super) struct Effects {
    opacity: Option<f64>,
    padding_mm: Option<f64>,
}

impl Effects {
    pub(super) fn transparency(&self) -> String {
        self.opacity.map_or_else(String::new, |v| {
            format!(
                r#"<TransparencySetting><BlendingSetting Opacity="{}"/></TransparencySetting>"#,
                v * 100.
            )
        })
    }

    pub(super) fn text_frame_preference(&self, columns: Option<(u32, f64)>) -> String {
        if columns.is_none() && self.padding_mm.is_none() {
            return String::new();
        }
        let mut xml = String::from("<TextFramePreference");
        if let Some((count, gutter)) = columns {
            let _ = write!(
                xml,
                r#" TextColumnCount="{count}" TextColumnGutter="{gutter}""#
            );
        }
        xml.push('>');
        if let Some(mm) = self.padding_mm {
            let item = format!(r#"<ListItem type="unit">{}</ListItem>"#, mm * MM_TO_PT);
            let _ = write!(
                xml,
                r#"<Properties><InsetSpacing type="list">{}</InsetSpacing></Properties>"#,
                item.repeat(4)
            );
        }
        xml.push_str("</TextFramePreference>");
        xml
    }
}

pub(super) fn item(
    el: &CanvasElement,
    state: &ProjectState,
    colors: &mut HashMap<String, String>,
) -> (String, Effects) {
    let (style_id, paint) = match el {
        CanvasElement::Text(t) => (
            &t.object_style_id,
            Paint {
                fill: Some(&t.background_color),
                stroke: Some(&t.border_color),
                width: Some(t.border_width_mm),
                opacity: Some(t.opacity),
                padding: Some(t.padding_mm),
                dash: None,
            },
        ),
        CanvasElement::Shape(t) => (
            &t.object_style_id,
            Paint {
                fill: Some(&t.fill_color),
                stroke: Some(&t.stroke_color),
                width: Some(t.stroke_width_mm),
                opacity: Some(t.opacity),
                dash: Some(&t.stroke_dash),
                padding: None,
            },
        ),
        CanvasElement::Path(t) => (
            &t.object_style_id,
            Paint {
                fill: Some(&t.fill_color),
                stroke: Some(&t.stroke_color),
                width: Some(t.stroke_width_mm),
                opacity: Some(t.opacity),
                dash: Some(&t.stroke_dash),
                padding: None,
            },
        ),
        CanvasElement::Image(t) => (
            &t.object_style_id,
            Paint {
                stroke: Some(&t.border_color),
                width: Some(t.border_width_mm),
                opacity: Some(t.opacity),
                ..Default::default()
            },
        ),
        CanvasElement::Table(t) => (
            &t.object_style_id,
            Paint {
                opacity: Some(t.opacity),
                ..Default::default()
            },
        ),
    };
    let mut xml = String::new();
    let base = style_id.as_ref().and_then(|id| {
        recto_core::story::resolved_object_style(
            state.object_styles.as_deref().unwrap_or_default(),
            id,
        )
    });
    if let Some(s) = &base {
        let _ = write!(
            xml,
            r#" AppliedObjectStyle="ObjectStyle/{}""#,
            escape_xml(&s.id)
        );
    }
    let base = base.as_ref().map(Paint::style).unwrap_or_default();
    let differs =
        |v: Option<f64>, b: Option<f64>| v.filter(|v| b.is_none_or(|b| (v - b).abs() > 1e-8));
    let effects = Effects {
        opacity: differs(paint.opacity, base.opacity)
            .filter(|v| base.opacity.is_some() || (v - 1.).abs() > 1e-8),
        padding_mm: differs(paint.padding, base.padding)
            .filter(|v| base.padding.is_some() || v.abs() > 1e-8),
    };
    let paint = Paint {
        opacity: None,
        padding: None,
        ..paint
    };
    xml.push_str(&paint.attributes(base, colors));
    (xml, effects)
}

pub(super) fn sections(state: &ProjectState) -> String {
    let mut xml = String::new();
    for p in state.spreads.iter().flat_map(|s| &s.pages) {
        if let Some(s) = &p.section {
            let numbering = match s.numbering.as_str() {
                "lower-roman" => "LowerRoman",
                "upper-roman" => "UpperRoman",
                "lower-alpha" => "LowerLetters",
                "upper-alpha" => "UpperLetters",
                _ => "Arabic",
            };
            let _ = writeln!(
                xml,
                r#"  <Section Self="Section_{}" ContinueNumbering="false" PageStart="{}" PageNumberStart="{}" SectionPrefix="{}" Marker="{}"><Properties><PageNumberStyle type="enumeration">{numbering}</PageNumberStyle></Properties></Section>"#,
                p.page_number,
                escape_xml(&p.id),
                s.start_number,
                escape_xml(&s.prefix),
                escape_xml(&s.title)
            );
        }
    }
    xml
}
