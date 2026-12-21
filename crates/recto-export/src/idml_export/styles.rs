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
        for (key, value, base, factor) in [
            ("StrokeWeight", self.width, parent.width, MM_TO_PT),
            ("Opacity", self.opacity, parent.opacity, 100.),
            ("InsetSpacing", self.padding, parent.padding, MM_TO_PT),
        ] {
            if let Some(v) = value.filter(|v| base.is_none_or(|b| (v - b).abs() > 1e-8)) {
                let _ = write!(xml, r#" {key}="{}""#, v * factor);
            }
        }
        if let Some(dash) = self
            .dash
            .filter(|d| !d.is_empty() && Some(*d) != parent.dash)
        {
            let _ = write!(xml, r#" StrokeType="StrokeStyle/{}""#, escape_xml(dash));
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
        let attrs = Paint::style(s).attributes(Paint::default(), colors);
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
        xml.push_str("</ObjectStyle>");
    }
    Ok(xml)
}

pub(super) fn item(
    el: &CanvasElement,
    state: &ProjectState,
    colors: &mut HashMap<String, String>,
) -> String {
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
    xml.push_str(&paint.attributes(base.as_ref().map(Paint::style).unwrap_or_default(), colors));
    xml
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
                r#"  <Section Self="Section_{}" PageStart="{}" PageNumberStart="{}" PageNumberStyle="{numbering}" ContinueNumbering="false" SectionPrefix="{}" Marker="{}"/>"#,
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
