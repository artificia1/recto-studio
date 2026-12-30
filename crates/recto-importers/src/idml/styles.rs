use super::{child_prop, resolve_idml_color, PT_TO_MM};
use recto_core::model::types::{ObjectStyle, ParagraphStyle};
use roxmltree::{Document, Node};
use std::collections::{HashMap, HashSet};

pub(super) fn key(raw: &str) -> &str {
    let id = raw.trim().trim_start_matches("ParagraphStyle/");
    match id.trim_start_matches("$ID/") {
        "[No paragraph style]" | "NoParagraphStyle" => "[No paragraph style]",
        "NormalParagraphStyle" | "[Basic Paragraph]" => "[Basic Paragraph]",
        _ => id,
    }
}

pub(super) fn number(node: Node<'_, '_>, property: &str) -> Option<f64> {
    child_prop(node, property)?
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite())
}

pub(super) fn alignment(value: &str) -> &'static str {
    if value.contains("Justif") {
        "justify"
    } else if value.contains("Center") {
        "center"
    } else if value.contains("Right") {
        "right"
    } else {
        "left"
    }
}

pub(super) fn snaps(value: &str) -> bool {
    value.eq_ignore_ascii_case("AlignBaseLine") || value.eq_ignore_ascii_case("Baseline")
}

pub(super) fn face(value: &str) -> (bool, bool) {
    let lower = value.to_ascii_lowercase();
    (
        lower.contains("bold"),
        lower.contains("italic") || lower.contains("oblique"),
    )
}

// Keep the source units until the child point size is known. A fixed 18 pt
// leading and a 150% auto leading coincide at 12 pt but diverge at 20 pt.
#[derive(Clone, Default)]
struct Cascade {
    style: ParagraphStyle,
    leading_pt: Option<f64>,
    auto_percent: Option<f64>,
    tracking: f64,
    fill: Option<String>,
    tint: Option<f64>,
}

impl Cascade {
    fn apply(&mut self, node: Node<'_, '_>, colors: &HashMap<String, String>) {
        let s = &mut self.style;
        // Leave missing metrics unset. Layout follows based_on_id, so a
        // subsequent edit to the parent can still change these measurements.
        s.first_line_indent_mm = mm(node, "FirstLineIndent");
        s.left_indent_mm = mm(node, "LeftIndent");
        s.right_indent_mm = mm(node, "RightIndent");
        s.space_before_mm = mm(node, "SpaceBefore");
        s.space_after_mm = mm(node, "SpaceAfter");
        if let Some(f) = child_prop(node, "AppliedFont") {
            s.font_family = f;
        }
        if let Some(pt) = number(node, "PointSize").filter(|v| *v > 0.) {
            s.font_size_pt = pt;
        }
        if let Some(ld) = child_prop(node, "Leading") {
            if ld.eq_ignore_ascii_case("Auto") || ld.eq_ignore_ascii_case("AutoLeading") {
                self.leading_pt = None;
            } else if let Ok(n) = ld.parse::<f64>() {
                if n.is_finite() && n > 0. {
                    self.leading_pt = Some(n);
                }
            }
        }
        if let Some(percent) = number(node, "AutoLeading").filter(|v| *v > 0.) {
            self.auto_percent = Some(percent);
        }
        s.line_height = self.leading_pt.map_or_else(
            || self.auto_percent.unwrap_or(120.) / 100.,
            |ld| ld / s.font_size_pt,
        );
        if let Some(tracking) = number(node, "Tracking") {
            self.tracking = tracking;
        }
        s.letter_spacing_pt = self.tracking * s.font_size_pt / 1000.;
        if let Some(value) = child_prop(node, "GridAlignment") {
            s.snap_to_baseline = snaps(&value);
        }
        if let Some(value) = child_prop(node, "Justification") {
            s.alignment = alignment(&value).into();
        }
        if let Some(value) = child_prop(node, "FontStyle") {
            let (bold, italic) = face(&value);
            s.bold = Some(bold);
            s.italic = Some(italic);
        }
        if let Some(value) = child_prop(node, "DropCapLines").and_then(|v| v.parse().ok()) {
            s.drop_cap_lines = Some(value);
        }
        if let Some(value) = child_prop(node, "FillColor") {
            self.fill = Some(value);
        }
        if let Some(value) = number(node, "FillTint") {
            self.tint = Some(value);
        }
        if let Some(fill) = self.fill.as_deref() {
            s.color = resolve_idml_color(Some(fill), self.tint, colors);
        }
    }
}

pub(super) fn parse(
    doc: &Document<'_>,
    colors: &HashMap<String, String>,
    styles: &mut Vec<ParagraphStyle>,
) -> HashMap<String, usize> {
    let native = doc
        .descendants()
        .any(|n| n.pi().is_some_and(|pi| pi.target == "recto-style-ids"));
    if native {
        styles.clear();
    }
    let mut ids: HashSet<_> = styles.iter().map(|s| s.id.clone()).collect();
    let mut indices = HashMap::new();
    let mut records = Vec::new();
    for node in doc
        .descendants()
        .filter(|n| n.has_tag_name("ParagraphStyle"))
    {
        let Some(raw) = node.attribute("Self") else {
            continue;
        };
        if native && raw == "ParagraphStyle/$ID/NormalParagraphStyle" {
            continue;
        }
        let sid = key(raw);
        if sid.is_empty() || indices.contains_key(sid) {
            continue;
        }
        let name = match sid {
            "[Basic Paragraph]" | "[No paragraph style]" => sid,
            _ => node
                .attribute("Name")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(sid),
        };
        let slug: String = name
            .chars()
            .map(|c| {
                if c.is_alphanumeric() {
                    c.to_ascii_lowercase()
                } else {
                    '-'
                }
            })
            .collect();
        let mut id = if native {
            sid.to_owned()
        } else {
            format!("idml-style-{slug}")
        };
        let mut suffix = 2;
        while !ids.insert(id.clone()) {
            id = format!("idml-style-{slug}-{suffix}");
            suffix += 1;
        }
        indices.insert(sid.to_owned(), records.len());
        records.push((node, id, name));
    }

    // Resolve forward references once, without recursion. Ignore parent
    // links inside a cycle, retaining each member's own local overrides.
    let mut parents: Vec<_> = records
        .iter()
        .map(|(node, _, _)| {
            child_prop(*node, "BasedOn").and_then(|id| indices.get(key(&id)).copied())
        })
        .collect();
    let mut resolved: Vec<Option<Cascade>> = vec![None; records.len()];
    let mut visiting = vec![false; records.len()];
    for start in 0..records.len() {
        let mut path = Vec::new();
        let mut cursor = Some(start);
        while let Some(i) = cursor {
            if resolved[i].is_some() {
                break;
            }
            if visiting[i] {
                for &j in path.iter().rev() {
                    parents[j] = None;
                    if j == i {
                        break;
                    }
                }
                break;
            }
            visiting[i] = true;
            path.push(i);
            cursor = parents[i];
        }
        for i in path.into_iter().rev() {
            let (node, id, name) = &records[i];
            let parent = parents[i].and_then(|p| resolved[p].as_ref());
            let mut values = parent.cloned().unwrap_or_else(|| Cascade {
                style: ParagraphStyle {
                    font_size_pt: 10.,
                    snap_to_baseline: false,
                    ..Default::default()
                },
                ..Default::default()
            });
            values.style.based_on_id = parent.map(|p| p.style.id.clone());
            values.style.id = id.clone();
            values.style.name = (*name).to_string();
            values.apply(*node, colors);
            resolved[i] = Some(values);
        }
    }
    for index in indices.values_mut() {
        *index += styles.len();
    }
    styles.extend(resolved.into_iter().flatten().map(|v| v.style));
    indices
}

pub(super) fn character_id(raw: &str) -> Option<&str> {
    let id = raw.strip_prefix("CharacterStyle/").unwrap_or(raw);
    (!matches!(
        id,
        "" | "n" | "$ID/[No character style]" | "[No character style]" | "$ID/NoCharacterStyle"
    ))
    .then_some(id)
}

pub(super) fn face_overrides(node: Node<'_, '_>) -> (Option<bool>, Option<bool>) {
    let Some(value) = child_prop(node, "FontStyle") else {
        return (None, None);
    };
    let (bold, italic) = face(&value);
    let inherited = node
        .children()
        .filter_map(|child| child.pi())
        .find(|pi| pi.target == "recto-inherit")
        .and_then(|pi| pi.value);
    (
        (inherited != Some("bold")).then_some(bold),
        (inherited != Some("italic")).then_some(italic),
    )
}

pub(super) fn parse_characters(
    doc: &Document<'_>,
    colors: &HashMap<String, String>,
) -> Vec<recto_core::model::types::CharacterStyle> {
    let mut seen = HashSet::new();
    doc.descendants()
        .filter(|node| node.has_tag_name("CharacterStyle"))
        .filter_map(|node| {
            let id = character_id(node.attribute("Self")?)?;
            if !seen.insert(id) {
                return None;
            }
            let (bold, italic) = face_overrides(node);
            Some(recto_core::model::types::CharacterStyle {
                id: id.to_owned(),
                name: node.attribute("Name").unwrap_or(id).to_owned(),
                based_on_id: child_prop(node, "BasedOn")
                    .as_deref()
                    .and_then(character_id)
                    .filter(|parent| *parent != id)
                    .map(str::to_owned),
                bold,
                italic,
                underline: child_prop(node, "Underline").map(|v| v == "true"),
                font_family: child_prop(node, "AppliedFont"),
                font_size_pt: number(node, "PointSize").filter(|v| *v > 0.),
                color: child_prop(node, "FillColor")
                    .map(|color| resolve_idml_color(Some(&color), number(node, "FillTint"), colors))
                    .filter(|v| v != "transparent"),
            })
        })
        .collect()
}

fn mm(node: Node<'_, '_>, name: &str) -> Option<f64> {
    number(node, name).map(|pt| (pt * PT_TO_MM * 1e8).round() / 1e8)
}

pub(super) fn metrics(node: Node<'_, '_>, fmt: &mut serde_json::Map<String, serde_json::Value>) {
    for (name, key) in [
        ("FirstLineIndent", "firstLineIndentMm"),
        ("LeftIndent", "leftIndentMm"),
        ("RightIndent", "rightIndentMm"),
        ("SpaceBefore", "spaceBeforeMm"),
        ("SpaceAfter", "spaceAfterMm"),
    ] {
        if let Some(value) = mm(node, name) {
            fmt.insert(key.into(), value.into());
        }
    }
}

fn object_id(raw: &str) -> Option<&str> {
    let key = raw.strip_prefix("ObjectStyle/").unwrap_or(raw);
    (!matches!(key, "" | "n" | "kInvalidRef" | "$ID/[None]")).then_some(key)
}

fn paint(node: Node<'_, '_>, s: &mut ObjectStyle, colors: &HashMap<String, String>) {
    for (key, tint, slot) in [
        ("FillColor", "FillTint", &mut s.background_color),
        ("StrokeColor", "StrokeTint", &mut s.border_color),
    ] {
        if let Some(raw) = child_prop(node, key) {
            *slot = Some(resolve_idml_color(Some(&raw), number(node, tint), colors));
        }
    }
    if let Some(width) = mm(node, "StrokeWeight") {
        s.border_width_mm = Some(width.max(0.));
    }
    if let Some(value) = number(node, "Opacity").or_else(|| {
        node.descendants()
            .find(|n| n.has_tag_name("BlendingSetting"))
            .and_then(|n| number(n, "Opacity"))
    }) {
        s.opacity = Some((value / 100.).clamp(0., 1.));
    }
    if let Some(kind) = child_prop(node, "StrokeType") {
        s.stroke_dash = Some(
            kind.trim_start_matches("StrokeStyle/")
                .trim_start_matches("$ID/")
                .to_lowercase(),
        );
    }
    // InDesign lists the four insets of a text frame in its preference; Recto has one.
    let inset = node
        .children()
        .find(|n| n.has_tag_name("TextFramePreference"))
        .and_then(|p| {
            p.descendants()
                .find(|n| n.has_tag_name("InsetSpacing"))
                .and_then(|n| n.children().find(|c| c.has_tag_name("ListItem")))
        })
        .and_then(|item| item.text()?.trim().parse::<f64>().ok())
        .map(|pt| pt * PT_TO_MM);
    if let Some(padding) = mm(node, "InsetSpacing").or(inset) {
        s.padding_mm = Some(padding.max(0.));
    }
}

pub(super) fn objects(doc: &Document<'_>, colors: &HashMap<String, String>) -> Vec<ObjectStyle> {
    let mut seen = HashSet::new();
    doc.descendants()
        .filter(|n| n.has_tag_name("ObjectStyle"))
        .filter_map(|node| {
            let id = object_id(node.attribute("Self")?)?;
            if !seen.insert(id) {
                return None;
            }
            let mut s = ObjectStyle {
                id: id.into(),
                name: node.attribute("Name").unwrap_or(id).into(),
                based_on_id: child_prop(node, "BasedOn")
                    .as_deref()
                    .and_then(object_id)
                    .map(str::to_owned),
                ..Default::default()
            };
            paint(node, &mut s, colors);
            Some(s)
        })
        .collect()
}

pub(super) fn item(
    node: Node<'_, '_>,
    styles: &[ObjectStyle],
    colors: &HashMap<String, String>,
) -> ObjectStyle {
    let mut style = child_prop(node, "AppliedObjectStyle")
        .as_deref()
        .and_then(object_id)
        .and_then(|id| recto_core::story::resolved_object_style(styles, id))
        .unwrap_or_default();
    paint(node, &mut style, colors);
    style
}
