use serde::{Deserialize, Serialize};
use std::collections::HashSet;

use crate::model::types::{CanvasElement, DocumentSettings, PreflightIssue, ProjectState, Spread};
use crate::story::master_dependencies;

pub fn calculate_tac_percentage(color_str: Option<&str>) -> u32 {
    let Some(raw) = color_str else { return 0 };
    let str_val = raw.trim();
    if str_val.is_empty()
        || str_val.eq_ignore_ascii_case("transparent")
        || str_val.eq_ignore_ascii_case("none")
    {
        return 0;
    }
    let lower = str_val.to_ascii_lowercase();
    if let Some(inner) = lower
        .strip_prefix("cmyk(")
        .and_then(|s| s.strip_suffix(')'))
    {
        let sum: f64 = inner
            .split(',')
            .take(4)
            .filter_map(|p| p.trim().trim_end_matches('%').parse::<f64>().ok())
            .sum();
        return sum.round().max(0.0) as u32;
    }
    let hex = str_val.strip_prefix('#').unwrap_or(str_val);
    let expanded = if hex.len() == 3 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        hex.chars().flat_map(|c| [c, c]).collect::<String>()
    } else if hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        hex.to_string()
    } else {
        return 0;
    };
    let r = u8::from_str_radix(&expanded[0..2], 16).unwrap_or(0) as f64 / 255.0;
    let g = u8::from_str_radix(&expanded[2..4], 16).unwrap_or(0) as f64 / 255.0;
    let b = u8::from_str_radix(&expanded[4..6], 16).unwrap_or(0) as f64 / 255.0;
    let k = 1.0 - r.max(g).max(b);
    if k >= 0.99 {
        return 100;
    }
    let c = (1.0 - r - k) / (1.0 - k);
    let m = (1.0 - g - k) / (1.0 - k);
    let y = (1.0 - b - k) / (1.0 - k);
    ((c + m + y + k) * 100.0).round() as u32
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Cause {
    Overset,
    Links,
    Fonts,
    Geometry,
    Interchange,
    Other,
}

impl Cause {
    pub fn label(self) -> &'static str {
        match self {
            Self::Overset => "Overset text",
            Self::Links => "Missing / modified links",
            Self::Fonts => "Fonts",
            Self::Geometry => "Geometry / bleed / margins",
            Self::Interchange => "Interchange / IDML",
            Self::Other => "Other",
        }
    }
    pub fn of(issue: &PreflightIssue) -> Self {
        match issue.code.as_str() {
            "OVERSET_TEXT" => Self::Overset,
            "MISSING_LINK" | "MODIFIED_LINK" => Self::Links,
            "MISSING_FONT" | "FONT_NOT_EMBEDDED" => Self::Fonts,
            "INSUFFICIENT_BLEED" | "OUTSIDE_MARGIN" | "INVALID_GEOMETRY" => Self::Geometry,
            code if code.starts_with("IDML_") => Self::Interchange,
            _ => Self::Other,
        }
    }
}

pub fn run_editor_preflight(snapshot: &ProjectState) -> Vec<PreflightIssue> {
    snapshot
        .spreads
        .iter()
        .enumerate()
        .flat_map(|(index, _)| run_spread_preflight(snapshot, index))
        .collect()
}

fn estimated_overset_lines(text: &str, lines: f64, chars_per_line: f64) -> Option<usize> {
    // UTF-8 byte length bounds the character count from above. Most fitting
    // frames can skip scanning their text entirely.
    let capacity = lines * chars_per_line;
    if text.len() as f64 <= capacity * 1.15 {
        return None;
    }

    let mut characters = 0;
    let mut used_lines = 0.0;
    for (index, paragraph) in text.split('\n').enumerate() {
        let count = if paragraph.is_ascii() {
            paragraph.len()
        } else {
            paragraph.chars().count()
        };
        characters += count + usize::from(index > 0);
        used_lines += (count as f64 / chars_per_line).ceil().max(1.0);
    }
    (used_lines > lines && characters as f64 > capacity * 1.15).then(|| {
        ((used_lines - lines) as usize)
            .max(((characters as f64 - capacity) / chars_per_line).ceil() as usize)
    })
}

pub fn run_spread_preflight(snapshot: &ProjectState, spread_idx: usize) -> Vec<PreflightIssue> {
    let Some(spread) = snapshot.spreads.get(spread_idx) else {
        return Vec::new();
    };
    let mut issues = Vec::new();
    for element in &spread.elements {
        check_frame(&snapshot.settings, spread, spread_idx, element, &mut issues);
    }
    issues
}

pub fn run_frame_preflight(
    settings: &DocumentSettings,
    spread: &Spread,
    spread_idx: usize,
    element: &CanvasElement,
) -> Vec<PreflightIssue> {
    let mut issues = Vec::new();
    check_frame(settings, spread, spread_idx, element, &mut issues);
    issues
}

fn check_frame(
    settings: &DocumentSettings,
    spread: &Spread,
    spread_idx: usize,
    el: &CanvasElement,
    issues: &mut Vec<PreflightIssue>,
) {
    let page_w = settings.width_mm;
    let page_h = settings.height_mm;
    let bleed_mm = settings.bleed_mm;
    let tac_limit = settings
        .color_management
        .as_ref()
        .map(|c| c.tac_limit as u32)
        .unwrap_or(300);

    let page_num = spread
        .pages
        .iter()
        .find(|p| p.id == el.page_id())
        .or_else(|| spread.pages.first())
        .map(|p| p.page_number)
        .unwrap_or(spread_idx as u32 + 1);

    match el {
        CanvasElement::Text(t) if t.pasteboard != Some(true) => {
            if t.next_frame_id.is_none() && !t.text.is_empty() {
                let pad = t.padding_mm;
                let cols = t.columns.max(1) as f64;
                let col_w =
                    ((t.width - pad * 2.0 - (cols - 1.0) * t.column_gutter_mm) / cols).max(10.0);
                let height = (t.height - pad * 2.0).max(10.0);
                let font_pt = t.font_size_pt.max(1.0);
                let lines = (height / (font_pt * t.line_height.max(0.5) * 25.4 / 72.0))
                    .floor()
                    .max(1.0)
                    * cols;
                let chars_per_line = (col_w / (font_pt * 0.45 * 25.4 / 72.0)).floor().max(10.0);
                if let Some(excess) = estimated_overset_lines(&t.text, lines, chars_per_line) {
                    issues.push(PreflightIssue {
                            id: format!("preflight-overset-{spread_idx}-{}", t.id),
                            severity: "error".into(),
                            code: "OVERSET_TEXT".into(),
                            message: format!("Text frame overflows available area by ~{excess} lines. Link to next frame or enlarge frame."),
                            spread_index: spread_idx,
                            page_number: Some(page_num),
                            element_id: Some(t.id.clone()),
                            action_label: None,
                        });
                }
            }
            if calculate_tac_percentage(Some(&t.color)) > tac_limit {
                issues.push(PreflightIssue {
                    id: format!("preflight-tac-{spread_idx}-{}", t.id),
                    severity: "warning".into(),
                    code: "EXCESSIVE_INK_COVERAGE".into(),
                    message: format!("Text color exceeds total ink coverage limit ({tac_limit}%)."),
                    spread_index: spread_idx,
                    page_number: Some(page_num),
                    element_id: Some(t.id.clone()),
                    action_label: None,
                });
            }
        }
        CanvasElement::Image(img) if img.pasteboard != Some(true) => {
            if let Some(dpi) = img.actual_dpi {
                if dpi < 300.0 {
                    issues.push(PreflightIssue {
                            id: format!("preflight-dpi-{spread_idx}-{}", img.id),
                            severity: if dpi < 150.0 { "error" } else { "warning" }.into(),
                            code: "LOW_RESOLUTION_IMAGE".into(),
                            message: format!("Image effective resolution is {:.0} PPI (below 300 PPI press minimum).", dpi),
                            spread_index: spread_idx,
                            page_number: Some(page_num),
                            element_id: Some(img.id.clone()),
                            action_label: None,
                        });
                }
            }
            let touches_edge = img.x < 1.0
                || img.y < 1.0
                || img.x + img.width > page_w - 1.0
                || img.y + img.height > page_h - 1.0;
            if bleed_mm > 0.0
                && touches_edge
                && (img.x > -bleed_mm + 0.5 || img.y > -bleed_mm + 0.5)
            {
                issues.push(PreflightIssue {
                    id: format!("preflight-bleed-{spread_idx}-{}", img.id),
                    severity: "warning".into(),
                    code: "INSUFFICIENT_BLEED".into(),
                    message: "Edge image stops near trim without extending to full bleed box."
                        .into(),
                    spread_index: spread_idx,
                    page_number: Some(page_num),
                    element_id: Some(img.id.clone()),
                    action_label: None,
                });
            }
        }
        _ => {}
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PrintReadinessItem {
    pub code: String,
    pub element_id: String,
    pub message: String,
    pub severity: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrintReadinessReport {
    pub format: String,
    pub certified_pdf_x: bool,
    pub icc_conversion: bool,
    pub items: Vec<PrintReadinessItem>,
}

pub fn print_readiness(state: &ProjectState) -> PrintReadinessReport {
    let master_refs: Vec<Option<String>> = state
        .spreads
        .iter()
        .map(|s| s.master_spread_id.clone())
        .collect();
    let used_masters = master_dependencies(&state.master_spreads, &master_refs);
    let hidden_layers: HashSet<&str> = state
        .layers
        .iter()
        .filter(|l| !l.visible)
        .map(|l| l.id.as_str())
        .collect();

    let mut items = Vec::new();
    let mut seen = HashSet::new();

    let mut check_element = |el: &CanvasElement| {
        if !seen.insert(el.id().to_string()) {
            return;
        }
        let (pb, ed, lid, opacity, blend, shadow, spot) = match el {
            CanvasElement::Text(e) => (
                e.pasteboard == Some(true),
                e.editorial_only == Some(true),
                e.layer_id.as_deref(),
                e.opacity,
                e.blend_mode.as_deref(),
                e.shadow.is_some(),
                e.spot_color.is_some(),
            ),
            CanvasElement::Image(e) => (
                e.pasteboard == Some(true),
                e.editorial_only == Some(true),
                e.layer_id.as_deref(),
                e.opacity,
                e.blend_mode.as_deref(),
                e.shadow.is_some(),
                e.spot_color.is_some(),
            ),
            CanvasElement::Shape(e) => (
                e.pasteboard == Some(true),
                e.editorial_only == Some(true),
                e.layer_id.as_deref(),
                e.opacity,
                e.blend_mode.as_deref(),
                e.shadow.is_some(),
                e.spot_color.is_some(),
            ),
            CanvasElement::Table(e) => (
                e.pasteboard == Some(true),
                e.editorial_only == Some(true),
                e.layer_id.as_deref(),
                e.opacity,
                e.blend_mode.as_deref(),
                e.shadow.is_some(),
                e.spot_color.is_some(),
            ),
            CanvasElement::Path(e) => (
                e.pasteboard == Some(true),
                e.editorial_only == Some(true),
                e.layer_id.as_deref(),
                e.opacity,
                e.blend_mode.as_deref(),
                e.shadow.is_some(),
                e.spot_color.is_some(),
            ),
        };
        if pb || ed || lid.is_some_and(|l| hidden_layers.contains(l)) {
            return;
        }
        if opacity < 1.0 {
            items.push(PrintReadinessItem {
                code: "transparency".into(),
                element_id: el.id().into(),
                message: "Live object opacity requires a transparency-capable printer workflow."
                    .into(),
                severity: "review".into(),
            });
        }
        if blend.is_some_and(|b| b != "normal") {
            items.push(PrintReadinessItem {
                code: "transparency".into(),
                element_id: el.id().into(),
                message:
                    "Live PDF blending is preserved; review blending color space and separations."
                        .into(),
                severity: "review".into(),
            });
        }
        if shadow {
            items.push(PrintReadinessItem {
                code: "shadow".into(),
                element_id: el.id().into(),
                message: "Object drop shadows should be rasterized or flattened before press."
                    .into(),
                severity: "review".into(),
            });
        }
        if spot {
            items.push(PrintReadinessItem {
                code: "spot".into(),
                element_id: el.id().into(),
                message: "Confirm spot ink, overprint and trapping settings with the printer."
                    .into(),
                severity: "review".into(),
            });
        }
        if let CanvasElement::Text(t) = el {
            let primary = t
                .font_family
                .split(',')
                .next()
                .unwrap_or("")
                .trim()
                .trim_matches(|c| c == '\'' || c == '"');
            let embedded = state
                .embedded_fonts
                .as_deref()
                .unwrap_or_default()
                .iter()
                .any(|f| f.family == primary);
            if !embedded {
                items.push(PrintReadinessItem {
                    code: "font".into(),
                    element_id: t.id.clone(),
                    message: format!(
                        "The font “{}” has no matching embedded source file.",
                        t.font_family
                    ),
                    severity: "review".into(),
                });
            }
        }
    };

    for sp in &state.spreads {
        for el in &sp.elements {
            check_element(el);
        }
    }
    for ms in &state.master_spreads {
        if used_masters.contains(&ms.id) {
            for el in &ms.elements {
                check_element(el);
            }
        }
    }

    let icc_conversion = state
        .settings
        .color_management
        .as_ref()
        .is_some_and(|c| c.convert_pdf);
    PrintReadinessReport {
        format: "PDF/X Ready".into(),
        certified_pdf_x: false,
        icc_conversion,
        items,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::defaults::initial_editorial_state;

    #[test]
    fn overset_estimate_matches_character_and_line_thresholds() {
        for text in [
            "",
            "short",
            "one\ntwo\n\nthree\n",
            "Жёлтая ёлка\n文字🌿",
            "🍎🍎🍎",
        ] {
            for lines in [1.0, 2.0, 5.0] {
                for per_line in [2.0, 5.0, 10.0] {
                    let capacity = lines * per_line;
                    let characters = text.chars().count() as f64;
                    let used: f64 = text
                        .split('\n')
                        .map(|line| (line.chars().count() as f64 / per_line).ceil().max(1.0))
                        .sum();
                    let expected = (used > lines && characters > capacity * 1.15).then(|| {
                        ((used - lines) as usize)
                            .max(((characters - capacity) / per_line).ceil() as usize)
                    });
                    assert_eq!(estimated_overset_lines(text, lines, per_line), expected);
                }
            }
        }
    }

    #[test]
    fn computes_cmyk_and_hex_tac_and_preflights_state() {
        assert_eq!(
            calculate_tac_percentage(Some("cmyk(100%, 80%, 80%, 90%)")),
            350
        );
        assert_eq!(calculate_tac_percentage(Some("#000000")), 100);
        let state = initial_editorial_state();
        let report = print_readiness(&state);
        assert!(!report.items.is_empty());
        let _ = run_editor_preflight(&state);
    }
}
