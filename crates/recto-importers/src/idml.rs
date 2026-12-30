mod styles;
mod tables;
use regex::Regex;
use roxmltree::{Document, Node};
use std::collections::{HashMap, HashSet};
use std::io::{Cursor, Read};
use zip::ZipArchive;

use recto_core::model::defaults::{default_paragraph_styles, initial_editorial_state};
use recto_core::model::types::{
    default_layers, page_preset_dimension, BezierNode, CanvasElement, GradientStop, ImageElement,
    Layer, MasterSpread, Page, PagePreset, Point, ProjectState, ShapeElement, Spread, StoryContent,
    StoryParagraph, StoryRun, TextElement, VectorPathElement,
};
use recto_core::story::story_text;
use recto_layout::fonts::FontManager;

use crate::indd::is_indd_buffer;

const PT_TO_MM: f64 = 25.4 / 72.0;

// Resolve both ends of a link through the same map, even for forward
// references and colliding source names such as A and idml-A.
#[derive(Default)]
struct ElementIds {
    frames: HashMap<String, String>,
    used: HashSet<String>,
}

impl ElementIds {
    fn unique(&mut self, base: String) -> String {
        let mut id = base.clone();
        let mut suffix = 2;
        while !self.used.insert(id.clone()) {
            id = format!("{base}-{suffix}");
            suffix += 1;
        }
        id
    }

    fn frame(&mut self, raw: &str) -> String {
        if let Some(id) = self.frames.get(raw) {
            return id.clone();
        }
        let id = self.unique(format!("idml-{}", raw.strip_prefix("idml-").unwrap_or(raw)));
        self.frames.insert(raw.to_owned(), id.clone());
        id
    }
}

fn precise(mm: f64) -> f64 {
    (mm * 1e6).round() / 1e6
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

fn image_link(raw: &str, files: &HashMap<String, Vec<u8>>) -> (String, Option<String>) {
    let decoded = recto_core::raster::decode_uri_bytes(raw)
        .and_then(|v| String::from_utf8(v).ok())
        .unwrap_or_else(|| raw.to_owned())
        .replace('\\', "/");
    let decoded = decoded.trim_start_matches("./");
    let name = decoded.rsplit('/').next().unwrap_or("");
    if name.is_empty()
        || decoded.contains('\0')
        || decoded.split('/').any(|part| matches!(part, ".." | "."))
    {
        return (String::new(), None);
    }
    // Never open external files during import or resolve a different file
    // just because it has the same basename as an external reference.
    let local = !decoded.starts_with('/') && !decoded.contains(':');
    let data = local
        .then(|| {
            files.get(decoded).or_else(|| {
                if decoded.contains('/') {
                    return None;
                }
                ["Links/", "Resources/", "Resources/Links/"]
                    .iter()
                    .find_map(|dir| files.get(&format!("{dir}{name}")))
            })
        })
        .flatten();
    let src = if let Some(bytes) = data {
        format!(
            "data:{};base64,{}",
            image_mime(name),
            recto_layout::fonts::encode_base64(bytes)
        )
    } else {
        raw.to_owned()
    };
    (src, Some(name.to_owned()))
}

fn image_mime(name: &str) -> &'static str {
    match name
        .rsplit('.')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "png" => "image/png",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "jpg" | "jpeg" => "image/jpeg",
        _ => "application/octet-stream",
    }
}

fn parse_transform(raw: Option<&str>) -> [f64; 6] {
    let mut mat = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
    if let Some(s) = raw {
        let nums: Vec<f64> = s
            .split_whitespace()
            .filter_map(|p| p.parse::<f64>().ok())
            .filter(|v| v.is_finite())
            .collect();
        if nums.len() >= 6 {
            mat.copy_from_slice(&nums[..6]);
        }
    }
    mat
}

fn cmyk_to_hex(c_pct: f64, m_pct: f64, y_pct: f64, k_pct: f64) -> String {
    let c = (c_pct / 100.0).clamp(0.0, 1.0);
    let m = (m_pct / 100.0).clamp(0.0, 1.0);
    let y = (y_pct / 100.0).clamp(0.0, 1.0);
    let k = (k_pct / 100.0).clamp(0.0, 1.0);
    let r = (255.0 * (1.0 - c) * (1.0 - k)).round().clamp(0.0, 255.0) as u8;
    let g = (255.0 * (1.0 - m) * (1.0 - k)).round().clamp(0.0, 255.0) as u8;
    let b = (255.0 * (1.0 - y) * (1.0 - k)).round().clamp(0.0, 255.0) as u8;
    format!("#{r:02x}{g:02x}{b:02x}")
}

fn apply_tint(hex: &str, tint: Option<f64>) -> String {
    if hex == "transparent" {
        return hex.to_string();
    }
    let Some(t_pct) = tint else {
        return hex.to_string();
    };
    if !(0.0..100.0).contains(&t_pct) {
        return hex.to_string();
    }
    let clean = hex.trim_start_matches('#');
    if clean.len() != 6 {
        return hex.to_string();
    }
    let Ok(r) = u8::from_str_radix(&clean[0..2], 16) else {
        return hex.into();
    };
    let Ok(g) = u8::from_str_radix(&clean[2..4], 16) else {
        return hex.into();
    };
    let Ok(b) = u8::from_str_radix(&clean[4..6], 16) else {
        return hex.into();
    };
    let t = t_pct.clamp(0.0, 100.0) / 100.0;
    let tr = (255.0 - (255.0 - f64::from(r)) * t).round() as u8;
    let tg = (255.0 - (255.0 - f64::from(g)) * t).round() as u8;
    let tb = (255.0 - (255.0 - f64::from(b)) * t).round() as u8;
    format!("#{tr:02x}{tg:02x}{tb:02x}")
}

fn resolve_idml_color(
    ref_val: Option<&str>,
    tint: Option<f64>,
    colors: &HashMap<String, String>,
) -> String {
    let Some(raw) = ref_val else {
        return "transparent".into();
    };
    if matches!(
        raw,
        "n" | "None" | "Swatch/None" | "Color/None" | "kInvalidRef"
    ) {
        return "transparent".into();
    }
    let clean = raw
        .strip_prefix("Color/")
        .or_else(|| raw.strip_prefix("Swatch/"))
        .unwrap_or(raw);
    let hex = colors
        .get(raw)
        .or_else(|| colors.get(clean))
        .or_else(|| colors.get(&format!("Color/{clean}")))
        .or_else(|| colors.get(&format!("Swatch/{clean}")))
        .cloned()
        .unwrap_or_else(|| {
            if clean.eq_ignore_ascii_case("paper") {
                "#ffffff".into()
            } else if clean.eq_ignore_ascii_case("black") {
                "#000000".into()
            } else if let Some(caps) = Regex::new(r"(?i)C=(\d+)\s*M=(\d+)\s*Y=(\d+)\s*K=(\d+)")
                .ok()
                .and_then(|re| re.captures(raw))
            {
                cmyk_to_hex(
                    caps[1].parse().unwrap_or(0.0),
                    caps[2].parse().unwrap_or(0.0),
                    caps[3].parse().unwrap_or(0.0),
                    caps[4].parse().unwrap_or(100.0),
                )
            } else {
                "#1a1a1a".into()
            }
        });
    apply_tint(&hex, tint)
}

fn child_prop<'a>(node: Node<'a, 'a>, prop_name: &str) -> Option<String> {
    if let Some(attr) = node.attribute(prop_name) {
        return Some(attr.to_string());
    }
    node.children()
        .find(|c| c.is_element() && c.tag_name().name() == "Properties")
        .and_then(|props| {
            props
                .children()
                .find(|c| c.is_element() && c.tag_name().name() == prop_name)
        })
        .map(|n| n.text().unwrap_or("").trim().to_string())
        .filter(|s| !s.is_empty())
}

#[derive(Debug, Clone)]
struct PageSpreadBox {
    id: String,
    page_number: u32,
    spread_left: f64,
    spread_right: f64,
    width_mm: f64,
    height_mm: f64,
    side: String,
}

fn parse_spread_pages(
    root: Node<'_, '_>,
    start_page: u32,
    facing_pages: bool,
    default_w_mm: f64,
    default_h_mm: f64,
) -> Vec<PageSpreadBox> {
    let default_w_pt = default_w_mm / PT_TO_MM;
    let default_h_pt = default_h_mm / PT_TO_MM;
    let page_nodes: Vec<_> = root
        .descendants()
        .filter(|n| n.is_element() && n.tag_name().name() == "Page")
        .collect();
    let mut boxes = Vec::new();
    for (idx, p) in page_nodes.iter().enumerate() {
        let p_num = start_page + idx as u32;
        let id = p.attribute("Self").unwrap_or("").to_string();
        let final_id = if id.is_empty() {
            format!("idml-p-{p_num}")
        } else {
            id
        };
        let [a, _b, _c, d, tx, _ty] = parse_transform(p.attribute("ItemTransform"));
        let gb: Vec<f64> = p
            .attribute("GeometricBounds")
            .unwrap_or("0 0 841.89 595.28")
            .split_whitespace()
            .filter_map(|s| s.parse::<f64>().ok())
            .collect();
        let (y1, x1, y2, x2) = if gb.len() == 4 {
            (gb[0], gb[1], gb[2], gb[3])
        } else {
            (0.0, 0.0, default_h_pt, default_w_pt)
        };
        let l = (a * x1 + tx).min(a * x2 + tx);
        let r = (a * x1 + tx).max(a * x2 + tx);
        let _h_pt = (d * (y2 - y1)).abs().max(10.0);
        let side = if facing_pages {
            if page_nodes.len() == 1 {
                if p_num.is_multiple_of(2) {
                    "left"
                } else {
                    "right"
                }
            } else if idx == 0 {
                "left"
            } else {
                "right"
            }
        } else {
            "single"
        };
        boxes.push(PageSpreadBox {
            id: final_id,
            page_number: p_num,
            spread_left: l,
            spread_right: r,
            width_mm: round1((x2 - x1).abs().max(default_w_pt.min(10.0)) * PT_TO_MM),
            height_mm: round1((y2 - y1).abs().max(default_h_pt.min(10.0)) * PT_TO_MM),
            side: side.into(),
        });
    }
    if boxes.is_empty() {
        boxes.push(PageSpreadBox {
            id: format!("idml-p-{start_page}"),
            page_number: start_page,
            spread_left: 0.0,
            spread_right: default_w_pt,
            width_mm: default_w_mm,
            height_mm: default_h_mm,
            side: if facing_pages { "right" } else { "single" }.into(),
        });
    }
    boxes
}

fn parse_element_bounds(node: Node<'_, '_>) -> (f64, f64, f64, f64) {
    // Keep small but valid native frames. Only degenerate bounds need a fallback.
    let span = |v: f64| if v > 0. { v } else { 10. };
    let [a, b, c, d, tx, ty] = parse_transform(node.attribute("ItemTransform"));
    let mut min_x = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_y = f64::NEG_INFINITY;

    for pt_node in node
        .descendants()
        .filter(|n| n.is_element() && n.tag_name().name() == "PathPointType")
    {
        if let Some(anchor) = pt_node.attribute("Anchor") {
            let coords: Vec<f64> = anchor
                .split_whitespace()
                .filter_map(|s| s.parse().ok())
                .collect();
            if coords.len() == 2 {
                let wx = a * coords[0] + c * coords[1] + tx;
                let wy = b * coords[0] + d * coords[1] + ty;
                if wx.is_finite() && wy.is_finite() {
                    min_x = min_x.min(wx);
                    max_x = max_x.max(wx);
                    min_y = min_y.min(wy);
                    max_y = max_y.max(wy);
                }
            }
        }
    }
    if min_x.is_finite() {
        return (min_x, min_y, span(max_x - min_x), span(max_y - min_y));
    }

    if let Some(gb) = child_prop(node, "GeometricBounds") {
        let coords: Vec<f64> = gb
            .split_whitespace()
            .filter_map(|s| s.parse().ok())
            .collect();
        if coords.len() == 4 {
            let (y1, x1, y2, x2) = (coords[0], coords[1], coords[2], coords[3]);
            let gx1 = a * x1 + c * y1 + tx;
            let gx2 = a * x2 + c * y2 + tx;
            let gy1 = b * x1 + d * y1 + ty;
            let gy2 = b * x2 + d * y2 + ty;
            return (
                gx1.min(gx2),
                gy1.min(gy2),
                span((gx2 - gx1).abs()),
                span((gy2 - gy1).abs()),
            );
        }
    }
    (56.7, 56.7, 200.0, 100.0)
}

fn is_dark_color(hex: &str) -> bool {
    let clean = hex.trim_start_matches('#');
    if clean.len() != 6 {
        return false;
    }
    let r = u8::from_str_radix(&clean[0..2], 16).unwrap_or(255) as f64;
    let g = u8::from_str_radix(&clean[2..4], 16).unwrap_or(255) as f64;
    let b = u8::from_str_radix(&clean[4..6], 16).unwrap_or(255) as f64;
    (r * 0.299 + g * 0.587 + b * 0.114) < 135.0
}

pub fn parse_idml_package(bytes: &[u8]) -> Result<ProjectState, String> {
    parse_idml_package_with_fonts(bytes, None)
}

/// Use supplied faces for initial thread composition when the sender provides
/// fonts separately from the IDML. Otherwise resolve system faces lazily.
pub fn parse_idml_package_with_fonts(
    bytes: &[u8],
    supplied: Option<&FontManager>,
) -> Result<ProjectState, String> {
    if is_indd_buffer(bytes) {
        return Err(
            "This is a native INDD file, not an IDML package. Export IDML from InDesign first."
                .into(),
        );
    }
    let mut zip = ZipArchive::new(Cursor::new(bytes))
        .map_err(|e| format!("Failed to open IDML archive: {e}"))?;

    let mut files: HashMap<String, Vec<u8>> = HashMap::new();
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).map_err(|e| e.to_string())?;
        let name = entry.name().map_err(|e| e.to_string())?.into_owned();
        if entry.is_file() {
            let mut buf = Vec::new();
            entry.read_to_end(&mut buf).map_err(|e| e.to_string())?;
            files.insert(name, buf);
        }
    }

    // 1. Colors & Swatches
    let mut colors: HashMap<String, String> = HashMap::from([
        ("Color/Black".into(), "#000000".into()),
        ("Color/Paper".into(), "#ffffff".into()),
        ("Color/None".into(), "transparent".into()),
        ("Swatch/None".into(), "transparent".into()),
        ("None".into(), "transparent".into()),
        ("n".into(), "transparent".into()),
        ("kInvalidRef".into(), "transparent".into()),
    ]);
    let mut process_inks: HashMap<String, String> = HashMap::new();
    let mut gradients: HashMap<String, (&str, Vec<GradientStop>)> = HashMap::new();

    for (fname, data) in &files {
        let lower = fname.to_ascii_lowercase();
        if !(lower.contains("graphic.xml") || lower.contains("colors.xml")) {
            continue;
        }
        let Ok(xml) = std::str::from_utf8(data) else {
            continue;
        };
        let Ok(doc) = Document::parse(xml) else {
            continue;
        };
        for cnode in doc
            .descendants()
            .filter(|n| n.is_element() && n.tag_name().name() == "Color")
        {
            let Some(self_id) = cnode.attribute("Self") else {
                continue;
            };
            let space = cnode
                .attribute("Space")
                .unwrap_or("CMYK")
                .to_ascii_uppercase();
            let vals: Vec<f64> = cnode
                .attribute("ColorValue")
                .unwrap_or("")
                .split_whitespace()
                .filter_map(|s| s.parse().ok())
                .collect();
            if vals.len() < 3 {
                continue;
            }
            let hex = if space == "RGB" {
                format!(
                    "#{:02x}{:02x}{:02x}",
                    vals[0].round().clamp(0.0, 255.0) as u8,
                    vals[1].round().clamp(0.0, 255.0) as u8,
                    vals[2].round().clamp(0.0, 255.0) as u8
                )
            } else {
                if space == "CMYK" && vals.len() >= 4 && cnode.attribute("Model") != Some("Spot") {
                    process_inks.insert(
                        self_id.into(),
                        format!("cmyk({},{},{},{})", vals[0], vals[1], vals[2], vals[3]),
                    );
                }
                cmyk_to_hex(vals[0], vals[1], vals[2], *vals.get(3).unwrap_or(&0.0))
            };
            let short = self_id
                .strip_prefix("Color/")
                .or_else(|| self_id.strip_prefix("Swatch/"))
                .unwrap_or(self_id);
            colors.insert(self_id.to_string(), hex.clone());
            colors.insert(short.to_string(), hex);
        }
        for tnode in doc
            .descendants()
            .filter(|n| n.is_element() && n.tag_name().name() == "Tint")
        {
            if let (Some(self_id), Some(base)) =
                (tnode.attribute("Self"), tnode.attribute("BaseColor"))
            {
                let tv = tnode
                    .attribute("TintValue")
                    .and_then(|s| s.parse::<f64>().ok());
                let resolved = resolve_idml_color(Some(base), tv, &colors);
                if resolved != "transparent" {
                    let short = self_id
                        .strip_prefix("Color/")
                        .or_else(|| self_id.strip_prefix("Swatch/"))
                        .unwrap_or(self_id);
                    colors.insert(self_id.to_string(), resolved.clone());
                    colors.insert(short.to_string(), resolved);
                }
            }
        }
    }
    let _ = &mut gradients;

    // 2. Preferences + Designmap variables & layers
    let mut page_w_mm = 210.0;
    let mut page_h_mm = 297.0;
    let mut facing_pages = true;
    let mut bleed_mm = 3.0;
    let mut top_mm = 20.0;
    let mut bot_mm = 20.0;
    let mut in_mm = 25.0;
    let mut out_mm = 18.0;
    let mut col_count = 2u32;
    let mut col_gutter = 5.0;
    let mut grid_increment = 12.;
    let mut grid_offset = None;
    let mut relative_to_margin = false;
    let mut grid_shown = false;

    if let Some(pref_bytes) = files
        .get("Resources/Preferences.xml")
        .or_else(|| files.get("designmap.xml"))
    {
        if let Ok(xml) = std::str::from_utf8(pref_bytes) {
            if let Ok(doc) = Document::parse(xml) {
                for node in doc.descendants().filter(|n| n.is_element()) {
                    if let Some(pw) = node
                        .attribute("PageWidth")
                        .and_then(|s| s.parse::<f64>().ok())
                    {
                        if pw > 0.0 {
                            page_w_mm = round1(pw * PT_TO_MM);
                        }
                    }
                    if let Some(ph) = node
                        .attribute("PageHeight")
                        .and_then(|s| s.parse::<f64>().ok())
                    {
                        if ph > 0.0 {
                            page_h_mm = round1(ph * PT_TO_MM);
                        }
                    }
                    if let Some(fp) = node.attribute("FacingPages") {
                        facing_pages = fp.eq_ignore_ascii_case("true");
                    } else if let Some(pps) = node
                        .attribute("PagesPerSpread")
                        .and_then(|s| s.parse::<u32>().ok())
                    {
                        facing_pages = pps > 1;
                    }
                    if let Some(bl) = node
                        .attribute("DocumentBleedTopOffset")
                        .and_then(|s| s.parse::<f64>().ok())
                    {
                        if bl >= 0.0 {
                            bleed_mm = round1(bl * PT_TO_MM);
                        }
                    }
                    if node.has_tag_name("GridPreference") {
                        if let Some(n) =
                            styles::number(node, "BaselineDivision").filter(|n| *n > 0.)
                        {
                            grid_increment = n;
                        }
                        grid_offset = styles::number(node, "BaselineStart")
                            .filter(|n| *n >= 0.)
                            .map(|v| v * PT_TO_MM);
                        relative_to_margin = matches!(
                            child_prop(node, "BaselineGridRelativeOption").as_deref(),
                            Some(
                                "TopOfMargin"
                                    | "TopOfPageMargin"
                                    | "TopOfMarginOfBaselineGridRelativeOption"
                            )
                        );
                        // InDesign writes `BaselineGridShown`.
                        grid_shown = child_prop(node, "BaselineGridShown")
                            .or_else(|| child_prop(node, "BaselineShown"))
                            .as_deref()
                            == Some("true");
                    }
                    if node.tag_name().name() == "MarginPreference" {
                        if let Some(v) = node.attribute("Top").and_then(|s| s.parse::<f64>().ok()) {
                            top_mm = (v * PT_TO_MM * 1000.).round() / 1000.;
                        }
                        if let Some(v) =
                            node.attribute("Bottom").and_then(|s| s.parse::<f64>().ok())
                        {
                            bot_mm = (v * PT_TO_MM * 1000.).round() / 1000.;
                        }
                        if let Some(v) = node.attribute("Left").and_then(|s| s.parse::<f64>().ok())
                        {
                            in_mm = (v * PT_TO_MM * 1000.).round() / 1000.;
                        }
                        if let Some(v) = node.attribute("Right").and_then(|s| s.parse::<f64>().ok())
                        {
                            out_mm = (v * PT_TO_MM * 1000.).round() / 1000.;
                        }
                        if let Some(v) = node
                            .attribute("ColumnCount")
                            .and_then(|s| s.parse::<u32>().ok())
                        {
                            col_count = v.max(1);
                        }
                        if let Some(v) = node
                            .attribute("ColumnGutter")
                            .and_then(|s| s.parse::<f64>().ok())
                        {
                            col_gutter = (v * PT_TO_MM * 1000.).round() / 1000.;
                        }
                    }
                }
            }
        }
    }

    let mut text_variables: HashMap<String, String> = HashMap::new();
    let mut layers: Vec<Layer> = Vec::new();
    let mut layer_ids: HashMap<String, String> = HashMap::new();
    let mut story_order: Vec<String> = Vec::new();
    let mut spread_order: Vec<String> = Vec::new();
    let mut active_layer_attr: Option<String> = None;
    let mut master_files = Vec::<String>::new();
    let mut sections = HashMap::new();
    let mut title = None;

    if let Some(dm_bytes) = files.get("designmap.xml") {
        if let Ok(dm_xml) = std::str::from_utf8(dm_bytes) {
            if let Ok(dm) = Document::parse(dm_xml) {
                title = dm.root_element().attribute("Name").map(str::to_owned);
                for node in dm.descendants().filter(|n| n.has_tag_name("Section")) {
                    if let Some(page) = node.attribute("PageStart") {
                        let numbering = match child_prop(node, "PageNumberStyle").as_deref() {
                            Some("LowerRoman") => "lower-roman",
                            Some("UpperRoman") => "upper-roman",
                            Some("LowerLetters") => "lower-alpha",
                            Some("UpperLetters") => "upper-alpha",
                            _ => "arabic",
                        };
                        sections.insert(
                            page.to_owned(),
                            recto_core::model::types::SectionSettings {
                                title: node.attribute("Marker").unwrap_or_default().into(),
                                prefix: node.attribute("SectionPrefix").unwrap_or_default().into(),
                                start_number: node
                                    .attribute("PageNumberStart")
                                    .and_then(|s| s.parse().ok())
                                    .unwrap_or(1),
                                numbering: numbering.into(),
                            },
                        );
                    }
                }
                active_layer_attr = dm
                    .root_element()
                    .attribute("ActiveLayer")
                    .map(str::to_string);
                for tv in dm
                    .descendants()
                    .filter(|n| n.is_element() && n.tag_name().name() == "TextVariable")
                {
                    if let Some(sid) = tv.attribute("Self") {
                        if tv.attribute("VariableType") == Some("CustomTextType") {
                            if let Some(val) = tv
                                .descendants()
                                .find(|n| n.is_element() && n.tag_name().name() == "Contents")
                                .map(|n| n.text().unwrap_or("").to_string())
                            {
                                text_variables.insert(sid.into(), val);
                            }
                        }
                    }
                }
                let palette = default_layers();
                for l in dm
                    .descendants()
                    .filter(|n| n.is_element() && n.tag_name().name() == "Layer")
                {
                    if let Some(sid) = l.attribute("Self") {
                        if layer_ids.contains_key(sid) {
                            continue;
                        }
                        let ord = layers.len();
                        let id = sid.to_owned();
                        layer_ids.insert(sid.into(), id.clone());
                        layers.push(Layer {
                            id,
                            order: ord as i32,
                            name: l.attribute("Name").unwrap_or("Layer").to_string(),
                            color_hex: palette[ord % palette.len()].color_hex.clone(),
                            visible: l.attribute("Visible") != Some("false"),
                            locked: l.attribute("Locked") == Some("true"),
                            printable: Some(l.attribute("Printable") != Some("false")),
                        });
                    }
                }
                for node in dm.descendants().filter(Node::is_element) {
                    if let Some(src) = node.attribute("src") {
                        match node.tag_name().name() {
                            "MasterSpread" => master_files.push(src.into()),
                            "Spread" => spread_order.push(src.into()),
                            "Story" => story_order.push(src.into()),
                            _ => {}
                        }
                    }
                }
            }
        }
    }
    if layers.is_empty() {
        layers = default_layers();
    }
    if spread_order.is_empty() {
        spread_order = files
            .keys()
            .filter(|k| k.starts_with("Spreads/Spread_") && k.ends_with(".xml"))
            .cloned()
            .collect();
        spread_order.sort();
    }

    // 3. Paragraph styles
    let mut parsed_styles = default_paragraph_styles();
    let (style_refs, character_styles, object_styles) = files
        .get("Resources/Styles.xml")
        .and_then(|b| std::str::from_utf8(b).ok())
        .and_then(|xml| Document::parse(xml).ok())
        .map(|doc| {
            (
                styles::parse(&doc, &colors, &mut parsed_styles),
                styles::parse_characters(&doc, &colors),
                styles::objects(&doc, &colors),
            )
        })
        .unwrap_or_default();

    // 4. Stories
    struct StoryInfo {
        text: String,
        content: StoryContent,
        style_id: Option<String>,
        font_family: Option<String>,
        font_size_pt: Option<f64>,
        line_height: Option<f64>,
        alignment: Option<String>,
        color: Option<String>,
    }
    let mut inline_grid = false;
    let mut table_stories = HashMap::new();
    let mut stories_map: HashMap<String, StoryInfo> = HashMap::new();
    if story_order.is_empty() {
        story_order.extend(
            files
                .keys()
                .filter(|name| name.starts_with("Stories/") && name.ends_with(".xml"))
                .cloned(),
        );
        story_order.sort();
    }
    for fname in &story_order {
        let Some(data) = files.get(fname) else {
            continue;
        };
        let Ok(xml) = std::str::from_utf8(data) else {
            continue;
        };
        let Ok(doc) = Document::parse(xml) else {
            continue;
        };
        let story_id = doc
            .descendants()
            .find(|n| {
                n.is_element() && n.tag_name().name() == "Story" && n.attribute("Self").is_some()
            })
            .and_then(|n| n.attribute("Self"))
            .unwrap_or_else(|| {
                fname
                    .trim_start_matches("Stories/")
                    .trim_end_matches(".xml")
            })
            .to_string();

        if let Some(table) =
            tables::parse(&doc, &colors).map_err(|err| format!("{fname}: {err}"))?
        {
            table_stories.insert(story_id, Some(table));
            continue;
        }
        let mut paragraphs: Vec<StoryParagraph> = Vec::new();
        let mut style_id = None;
        let mut font_size = None;
        let mut font_family = None;
        let mut line_height = None;
        let mut alignment = None;
        let mut color = None;

        for pr in doc
            .descendants()
            .filter(|n| n.is_element() && n.tag_name().name() == "ParagraphStyleRange")
        {
            let applied_p = pr.attribute("AppliedParagraphStyle");
            let matched_ps = applied_p.and_then(|ap| {
                style_refs
                    .get(styles::key(ap))
                    .map(|&i| &parsed_styles[i])
                    .or_else(|| {
                        parsed_styles
                            .iter()
                            .find(|s| s.name.eq_ignore_ascii_case(styles::key(ap)))
                    })
            });
            let first = paragraphs.is_empty();
            let before = paragraphs.len();
            let mut formatting = serde_json::Map::new();
            styles::metrics(pr, &mut formatting);
            let para_size = styles::number(pr, "PointSize").filter(|v| *v > 0.);
            if let Some(pt) = para_size {
                formatting.insert("fontSizePt".into(), pt.into());
            }
            if let Some(font) = child_prop(pr, "AppliedFont") {
                formatting.insert("fontFamily".into(), font.into());
            }
            if let Some(tracking) = styles::number(pr, "Tracking") {
                let pt = para_size
                    .or_else(|| matched_ps.map(|s| s.font_size_pt))
                    .unwrap_or(10.);
                formatting.insert("letterSpacingPt".into(), (tracking * pt / 1000.).into());
            }
            if let Some(just) = child_prop(pr, "Justification") {
                formatting.insert("alignment".into(), styles::alignment(&just).into());
            }
            if let Some(grid) = child_prop(pr, "GridAlignment") {
                inline_grid |= styles::snaps(&grid);
                formatting.insert("snapToBaseline".into(), styles::snaps(&grid).into());
            }
            if first {
                style_id = matched_ps.map(|s| s.id.clone());
                alignment = formatting
                    .get("alignment")
                    .and_then(|v| v.as_str())
                    .map(str::to_owned)
                    .or_else(|| matched_ps.map(|s| s.alignment.clone()));
            }

            let mut runs: Vec<StoryRun> = Vec::new();
            for cr in pr
                .descendants()
                .filter(|n| n.is_element() && n.tag_name().name() == "CharacterStyleRange")
            {
                let cr_pt = cr
                    .attribute("PointSize")
                    .and_then(|s| s.parse::<f64>().ok())
                    .filter(|&v| v.is_finite() && v > 0.0);
                let cr_font = child_prop(cr, "AppliedFont");
                if runs.is_empty() && paragraphs.len() == before {
                    let size = para_size
                        .or(cr_pt)
                        .or_else(|| matched_ps.map(|s| s.font_size_pt))
                        .unwrap_or(10.);
                    let leading = child_prop(cr, "Leading")
                        .or_else(|| child_prop(pr, "Leading"))
                        .and_then(|ld| {
                            if ld.eq_ignore_ascii_case("Auto")
                                || ld.eq_ignore_ascii_case("AutoLeading")
                            {
                                Some(
                                    styles::number(cr, "AutoLeading")
                                        .or_else(|| styles::number(pr, "AutoLeading"))
                                        .filter(|v| *v > 0.)
                                        .unwrap_or(120.)
                                        / 100.,
                                )
                            } else {
                                ld.parse::<f64>()
                                    .ok()
                                    .filter(|v| v.is_finite() && *v > 0.)
                                    .map(|v| v / size)
                            }
                        });
                    if let Some(ld) = leading {
                        formatting.insert("lineHeight".into(), ld.into());
                    }
                    if first {
                        font_size = Some(size);
                        font_family = cr_font
                            .clone()
                            .or_else(|| child_prop(pr, "AppliedFont"))
                            .or_else(|| matched_ps.map(|s| s.font_family.clone()));
                        line_height = leading.or_else(|| matched_ps.map(|s| s.line_height));
                    }
                }
                let cr_color = cr.attribute("FillColor").map(|fc| {
                    let tint = cr.attribute("FillTint").and_then(|s| s.parse::<f64>().ok());
                    resolve_idml_color(Some(fc), tint, &colors)
                });
                if first && runs.is_empty() && paragraphs.len() == before {
                    color = cr_color
                        .clone()
                        .filter(|c| c != "transparent")
                        .or_else(|| matched_ps.map(|s| s.color.clone()));
                }

                let mut range_text = String::new();
                for node in cr.descendants().filter(|n| n.is_element()) {
                    match node.tag_name().name() {
                        "Content" => {
                            for ch in node.children() {
                                if ch.is_text() {
                                    range_text.push_str(ch.text().unwrap_or(""));
                                } else if ch.pi().is_some_and(|pi| {
                                    pi.target == "ACE" && pi.value.map(str::trim) == Some("18")
                                }) {
                                    range_text.push_str("{{page}}");
                                }
                            }
                        }
                        "Br" => range_text.push('\n'),
                        "TextVariableInstance" => {
                            let val = node
                                .attribute("AssociatedTextVariable")
                                .and_then(|id| text_variables.get(id))
                                .map(String::as_str)
                                .unwrap_or_else(|| node.attribute("ResultText").unwrap_or(""));
                            range_text.push_str(val);
                        }
                        _ => {}
                    }
                }
                let (bold, italic) = styles::face_overrides(cr);
                let character_style_id = cr
                    .attribute("AppliedCharacterStyle")
                    .and_then(styles::character_id);
                let underline = cr.attribute("Underline").map(|u| u == "true");

                // Color and face overrides belong to the actual run. Turning
                // them into GREP rules restyles unrelated copies of the word.
                for (seg_idx, seg) in range_text.split('\n').enumerate() {
                    if seg_idx > 0 {
                        let flushed = if runs.is_empty() {
                            vec![StoryRun::default()]
                        } else {
                            std::mem::take(&mut runs)
                        };
                        paragraphs.push(StoryParagraph {
                            style_id: matched_ps.map(|s| s.id.clone()),
                            formatting: (!formatting.is_empty()).then(|| formatting.clone().into()),
                            runs: flushed,
                            ..Default::default()
                        });
                    }
                    if !seg.is_empty() {
                        runs.push(StoryRun {
                            text: seg.to_string(),
                            character_style_id: character_style_id.map(str::to_owned),
                            bold,
                            italic,
                            underline,
                            font_family: cr_font.clone(),
                            font_size_pt: cr_pt,
                            color: cr_color.clone().filter(|c| c != "transparent"),
                            ..Default::default()
                        });
                    }
                }
            }
            // A terminal Br already finished this paragraph. Consecutive
            // breaks still preserve intentional blank paragraphs.
            if runs.is_empty() && paragraphs.len() > before {
                continue;
            }
            let flushed = if runs.is_empty() {
                vec![StoryRun::default()]
            } else {
                runs
            };
            paragraphs.push(StoryParagraph {
                style_id: matched_ps.map(|s| s.id.clone()),
                formatting: (!formatting.is_empty()).then(|| formatting.into()),
                runs: flushed,
                ..Default::default()
            });
        }
        if paragraphs.is_empty() {
            paragraphs.push(StoryParagraph {
                runs: vec![StoryRun::default()],
                ..Default::default()
            });
        }
        let content = StoryContent {
            version: 1,
            paragraphs,
        };
        let text = story_text(&content);
        stories_map.insert(
            story_id,
            StoryInfo {
                text,
                content,
                style_id,
                font_family,
                font_size_pt: font_size,
                line_height,
                alignment,
                color,
            },
        );
    }

    // 5. Spreads + MasterSpreads
    if master_files.is_empty() {
        master_files = files
            .keys()
            .filter(|k| k.starts_with("MasterSpreads/MasterSpread_") && k.ends_with(".xml"))
            .cloned()
            .collect();
        master_files.sort();
    }
    let mut ids = ElementIds::default();
    let doc_count = spread_order.len();
    let mut ordered_files = spread_order;
    ordered_files.extend(master_files);

    let mut spreads = Vec::new();
    let mut master_spreads = Vec::new();
    let mut global_page = 1u32;
    let mut parents = HashMap::new();

    for (s_idx, s_file) in ordered_files.iter().enumerate() {
        let Some(s_bytes) = files.get(s_file) else {
            continue;
        };
        let Ok(xml) = std::str::from_utf8(s_bytes) else {
            continue;
        };
        let Ok(doc) = Document::parse(xml) else {
            continue;
        };
        let is_master = s_idx >= doc_count;
        let parsed_pages = parse_spread_pages(
            doc.root_element(),
            if is_master { 1 } else { global_page },
            facing_pages
                || (is_master
                    && doc
                        .descendants()
                        .filter(|n| n.has_tag_name("Page"))
                        .nth(1)
                        .is_some()),
            page_w_mm,
            page_h_mm,
        );
        if !is_master {
            global_page += parsed_pages.len() as u32;
        }
        if !is_master && s_idx == 0 {
            page_w_mm = parsed_pages[0].width_mm;
            page_h_mm = parsed_pages[0].height_mm;
        }

        let pages: Vec<Page> = parsed_pages
            .iter()
            .map(|p| Page {
                id: p.id.clone(),
                page_number: p.page_number,
                side: p.side.clone(),
                section: if is_master {
                    None
                } else {
                    sections.remove(&p.id)
                },
            })
            .collect();

        let find_target = |sx: f64, sy: f64, w_pt: f64| -> (&PageSpreadBox, f64, f64) {
            let cx = sx + w_pt / 2.0;
            let p = parsed_pages
                .iter()
                .find(|p| cx >= p.spread_left && cx <= p.spread_right)
                .unwrap_or(&parsed_pages[0]);
            (
                p,
                precise((sx - p.spread_left) * PT_TO_MM),
                precise(sy * PT_TO_MM),
            )
        };

        let mut elements: Vec<CanvasElement> = Vec::new();
        let default_layer_id = layers[0].id.clone();

        for (tf_idx, tf) in doc
            .descendants()
            .filter(|n| n.is_element() && n.tag_name().name() == "TextFrame")
            .enumerate()
        {
            let (sx, sy, w_pt, h_pt) = parse_element_bounds(tf);
            let (tpage, lx, ly) = find_target(sx, sy, w_pt);
            let paint = styles::item(tf, &object_styles, &colors);
            if let Some(slot) = tf
                .attribute("ParentStory")
                .and_then(|id| table_stories.get_mut(id))
            {
                if ["PreviousTextFrame", "NextTextFrame"].iter().any(|key| {
                    tf.attribute(*key)
                        .is_some_and(|id| !matches!(id, "n" | "kInvalidRef" | ""))
                }) {
                    return Err("Linked IDML tables require manual splitting before import".into());
                }
                let mut t = slot
                    .take()
                    .ok_or("Multiple frames reference the same IDML table")?;
                t.id = ids.unique(
                    tf.attribute("Self")
                        .map(str::to_owned)
                        .unwrap_or_else(|| format!("idml-table-{s_idx}-{tf_idx}")),
                );
                t.page_id = tpage.id.clone();
                t.object_style_id = (!paint.id.is_empty()).then_some(paint.id);
                t.opacity = paint.opacity.unwrap_or(1.);
                t.layer_id = Some(
                    tf.attribute("ItemLayer")
                        .and_then(|l| layer_ids.get(l).cloned())
                        .unwrap_or_else(|| default_layer_id.clone()),
                );
                t.locked = tf.attribute("Locked") == Some("true");
                t.nonprinting = tf.attribute("Nonprinting").map(|v| v == "true");
                t.x = (sx - tpage.spread_left) * PT_TO_MM;
                t.y = sy * PT_TO_MM;
                t.width = w_pt * PT_TO_MM;
                t.height = h_pt * PT_TO_MM;
                t.z_index = (10 + tf_idx) as i32;
                elements.push(t.into());
                continue;
            }
            let story = tf
                .attribute("ParentStory")
                .and_then(|sid| stories_map.get(sid));
            let bg = paint
                .background_color
                .unwrap_or_else(|| "transparent".into());
            let mut text_color = story
                .and_then(|s| s.color.clone())
                .unwrap_or_else(|| "#1a1a1a".into());
            if (text_color == "#1a1a1a" || text_color == "#000000")
                && bg != "transparent"
                && is_dark_color(&bg)
            {
                text_color = "#ffffff".into();
            }
            let el_id = match tf.attribute("Self") {
                Some(id) => ids.frame(id),
                None => ids.unique(format!("idml-text-{s_idx}-{tf_idx}")),
            };
            if let Some(parent) = tf.attribute("ParentStory") {
                parents.insert(el_id.clone(), parent.to_owned());
            }
            let next_frame_id = tf
                .attribute("NextTextFrame")
                .filter(|&s| s != "n" && s != "kInvalidRef")
                .map(|s| ids.frame(s));
            let prev_frame_id = tf
                .attribute("PreviousTextFrame")
                .filter(|&s| s != "n" && s != "kInvalidRef")
                .map(|s| ids.frame(s));

            // Keep exactly one complete copy until every spread has been parsed.
            let owner = story.filter(|_| prev_frame_id.is_none());
            // InDesign keeps the columns in the frame's `TextFramePreference`.
            let preference = tf
                .children()
                .find(|n| n.has_tag_name("TextFramePreference"));
            let column_setting = |name| {
                preference
                    .and_then(|p| p.attribute(name))
                    .or(tf.attribute(name))
            };
            let cols = column_setting("TextColumnCount")
                .and_then(|s| s.parse::<u32>().ok())
                .unwrap_or(1)
                .max(1);
            let gutter_mm = column_setting("TextColumnGutter")
                .and_then(|s| s.parse::<f64>().ok())
                .map(|g| precise(g * PT_TO_MM))
                .unwrap_or(4.0);
            let layer_id = tf
                .attribute("ItemLayer")
                .and_then(|l| layer_ids.get(l).cloned())
                .unwrap_or_else(|| default_layer_id.clone());

            elements.push(CanvasElement::from(TextElement {
                id: el_id,
                page_id: tpage.id.clone(),
                x: lx,
                y: ly,
                width: precise(w_pt * PT_TO_MM),
                height: precise(h_pt * PT_TO_MM),
                z_index: (10 + tf_idx) as i32,
                locked: tf.attribute("Locked") == Some("true"),
                layer_id: Some(layer_id),
                nonprinting: (tf.attribute("Nonprinting") == Some("true")).then_some(true),
                text: owner
                    .map(|s| s.text.clone())
                    .unwrap_or_else(|| "Text Frame".into()),
                raw_story_text: owner.map(|s| s.text.clone()),
                story_content: owner.map(|s| s.content.clone()),
                font_family: story
                    .and_then(|s| s.font_family.clone())
                    .unwrap_or_else(|| "serif".into()),
                font_size_pt: story.and_then(|s| s.font_size_pt).unwrap_or(10.0),
                line_height: story.and_then(|s| s.line_height).unwrap_or(1.2),
                color: text_color,
                alignment: story
                    .and_then(|s| s.alignment.clone())
                    .unwrap_or_else(|| "left".into()),
                columns: cols,
                column_gutter_mm: gutter_mm,
                background_color: bg,
                object_style_id: (!paint.id.is_empty()).then_some(paint.id),
                opacity: paint.opacity.unwrap_or(1.),
                padding_mm: paint.padding_mm.unwrap_or_default(),
                border_color: paint.border_color.unwrap_or_else(|| "transparent".into()),
                border_width_mm: paint.border_width_mm.unwrap_or_default(),
                paragraph_style_id: story.and_then(|s| s.style_id.clone()),
                next_frame_id,
                prev_frame_id,
                ..Default::default()
            }));
        }

        let native_line = |node: Node<'_, '_>| {
            node.has_tag_name("GraphicLine")
                && node
                    .children()
                    .any(|n| n.pi().is_some_and(|pi| pi.target == "recto-line"))
        };
        for (r_idx, rect) in doc
            .descendants()
            .filter(|n| n.has_tag_name("Rectangle") || native_line(*n))
            .enumerate()
        {
            let (sx, sy, w_pt, h_pt) = parse_element_bounds(rect);
            let (tpage, lx, ly) = find_target(sx, sy, w_pt);
            let paint = styles::item(rect, &object_styles, &colors);
            let is_img = rect.attribute("ContentType") == Some("GraphicType")
                || rect
                    .descendants()
                    .any(|n| n.is_element() && n.tag_name().name() == "Image");
            let layer_id = rect
                .attribute("ItemLayer")
                .and_then(|l| layer_ids.get(l).cloned())
                .unwrap_or_else(|| default_layer_id.clone());

            if is_img {
                let raw_uri = rect
                    .descendants()
                    .find_map(|n| {
                        n.attribute("AssetURL")
                            .or_else(|| n.attribute("LinkResourceURI"))
                    })
                    .unwrap_or("");
                let (mut img_src, base_name) = image_link(raw_uri, &files);
                if let Some(contents) = rect
                    .descendants()
                    .find(|n| n.has_tag_name("Contents"))
                    .and_then(|n| n.text())
                {
                    let b64: String = contents.split_whitespace().collect();
                    if !b64.is_empty() {
                        img_src = format!("data:{};base64,{b64}", image_mime(raw_uri));
                    }
                }
                elements.push(CanvasElement::from(ImageElement {
                    id: ids.unique(
                        rect.attribute("Self")
                            .map(str::to_owned)
                            .unwrap_or_else(|| format!("idml-img-{s_idx}-{r_idx}")),
                    ),
                    page_id: tpage.id.clone(),
                    name: rect
                        .attribute("Name")
                        .filter(|name| !name.is_empty())
                        .map(str::to_owned)
                        .or(base_name),
                    locked: rect.attribute("Locked") == Some("true"),
                    nonprinting: rect.attribute("Nonprinting").map(|v| v == "true"),
                    x: (sx - tpage.spread_left) * PT_TO_MM,
                    y: sy * PT_TO_MM,
                    width: w_pt * PT_TO_MM,
                    height: h_pt * PT_TO_MM,
                    opacity: paint.opacity.unwrap_or(1.),
                    object_style_id: (!paint.id.is_empty()).then_some(paint.id),
                    z_index: (5 + r_idx) as i32,
                    layer_id: Some(layer_id),
                    src: img_src.into(),
                    fit_mode: "fill".into(),
                    border_color: paint.border_color.unwrap_or_else(|| "#111111".into()),
                    border_width_mm: paint.border_width_mm.unwrap_or_default(),
                    ..Default::default()
                }));
            } else {
                elements.push(CanvasElement::from(ShapeElement {
                    id: ids.unique(
                        rect.attribute("Self")
                            .map(str::to_owned)
                            .unwrap_or_else(|| format!("idml-rect-{s_idx}-{r_idx}")),
                    ),
                    page_id: tpage.id.clone(),
                    x: lx,
                    y: ly,
                    width: precise(w_pt * PT_TO_MM),
                    height: precise(h_pt * PT_TO_MM),
                    opacity: paint.opacity.unwrap_or(1.),
                    object_style_id: (!paint.id.is_empty()).then_some(paint.id),
                    z_index: (4 + r_idx) as i32,
                    layer_id: Some(layer_id),
                    shape_kind: if native_line(rect) {
                        "line"
                    } else {
                        "rectangle"
                    }
                    .into(),

                    locked: rect.attribute("Locked") == Some("true"),
                    nonprinting: rect.attribute("Nonprinting").map(|v| v == "true"),
                    fill_color: paint
                        .background_color
                        .unwrap_or_else(|| "transparent".into()),
                    stroke_color: paint.border_color.unwrap_or_else(|| "transparent".into()),
                    stroke_width_mm: paint.border_width_mm.unwrap_or_default(),
                    stroke_dash: paint.stroke_dash.unwrap_or_else(|| "solid".into()),
                    ..Default::default()
                }));
            }
        }

        for (o_idx, oval) in doc
            .descendants()
            .filter(|n| n.is_element() && n.tag_name().name() == "Oval")
            .enumerate()
        {
            let (sx, sy, w_pt, h_pt) = parse_element_bounds(oval);
            let (tpage, lx, ly) = find_target(sx, sy, w_pt);
            let paint = styles::item(oval, &object_styles, &colors);
            elements.push(CanvasElement::from(ShapeElement {
                id: ids.unique(
                    oval.attribute("Self")
                        .map(str::to_owned)
                        .unwrap_or_else(|| format!("idml-oval-{s_idx}-{o_idx}")),
                ),
                page_id: tpage.id.clone(),
                x: lx,
                y: ly,
                width: precise(w_pt * PT_TO_MM),
                height: precise(h_pt * PT_TO_MM),
                opacity: paint.opacity.unwrap_or(1.),
                object_style_id: (!paint.id.is_empty()).then_some(paint.id),
                z_index: (4 + o_idx) as i32,
                shape_kind: "ellipse".into(),
                layer_id: oval
                    .attribute("ItemLayer")
                    .and_then(|l| layer_ids.get(l).cloned()),
                locked: oval.attribute("Locked") == Some("true"),
                nonprinting: oval.attribute("Nonprinting").map(|v| v == "true"),
                fill_color: paint
                    .background_color
                    .unwrap_or_else(|| "transparent".into()),
                stroke_color: paint.border_color.unwrap_or_else(|| "transparent".into()),
                stroke_width_mm: paint.border_width_mm.unwrap_or_default(),
                stroke_dash: paint.stroke_dash.unwrap_or_else(|| "solid".into()),
                ..Default::default()
            }));
        }

        for (p_idx, item) in doc
            .descendants()
            .filter(|n| {
                n.is_element()
                    && matches!(n.tag_name().name(), "Polygon" | "GraphicLine")
                    && !native_line(*n)
            })
            .enumerate()
        {
            if item
                .descendants()
                .any(|n| n.is_element() && n.tag_name().name() == "Image")
            {
                continue;
            }
            let Some(contour) = item
                .descendants()
                .find(|n| n.is_element() && n.tag_name().name() == "GeometryPathType")
            else {
                continue;
            };
            let [a, b, c, d, tx, ty] = parse_transform(item.attribute("ItemTransform"));
            let pts: Vec<_> = contour
                .descendants()
                .filter(|n| n.is_element() && n.tag_name().name() == "PathPointType")
                .collect();
            if pts.len() < 2 {
                continue;
            }
            let transform_pt = |attr: Option<&str>| -> Option<Point> {
                let coords: Vec<f64> = attr?
                    .split_whitespace()
                    .filter_map(|s| s.parse().ok())
                    .collect();
                (coords.len() == 2).then_some(Point {
                    x: a * coords[0] + c * coords[1] + tx,
                    y: b * coords[0] + d * coords[1] + ty,
                })
            };
            let anchors: Vec<Point> = pts
                .iter()
                .filter_map(|p| transform_pt(p.attribute("Anchor")))
                .collect();
            if anchors.len() != pts.len() {
                continue;
            }
            let min_x = anchors.iter().map(|p| p.x).fold(f64::INFINITY, f64::min);
            let max_x = anchors
                .iter()
                .map(|p| p.x)
                .fold(f64::NEG_INFINITY, f64::max);
            let min_y = anchors.iter().map(|p| p.y).fold(f64::INFINITY, f64::min);
            let max_y = anchors
                .iter()
                .map(|p| p.y)
                .fold(f64::NEG_INFINITY, f64::max);
            let (w_pt, h_pt) = (max_x - min_x, max_y - min_y);
            let (tpage, lx, ly) = find_target(min_x, min_y, w_pt);
            let nodes: Vec<BezierNode> = pts
                .iter()
                .zip(anchors.iter())
                .map(|(tag, anc)| {
                    let mk = |attr_name: &str| {
                        transform_pt(tag.attribute(attr_name))
                            .filter(|p| (p.x - anc.x).abs() > 1e-6 || (p.y - anc.y).abs() > 1e-6)
                            .map(|p| Point {
                                x: (p.x - anc.x) * PT_TO_MM,
                                y: (p.y - anc.y) * PT_TO_MM,
                            })
                    };
                    BezierNode {
                        x: (anc.x - min_x) * PT_TO_MM,
                        y: (anc.y - min_y) * PT_TO_MM,
                        handle_in: mk("LeftDirection"),
                        handle_out: mk("RightDirection"),
                    }
                })
                .collect();
            let closed = item.tag_name().name() == "Polygon"
                && contour.attribute("PathOpen") != Some("true");
            let paint = styles::item(item, &object_styles, &colors);
            elements.push(CanvasElement::from(VectorPathElement {
                id: ids.unique(
                    item.attribute("Self")
                        .map(str::to_owned)
                        .unwrap_or_else(|| format!("idml-path-{s_idx}-{p_idx}")),
                ),
                page_id: tpage.id.clone(),
                x: lx,
                y: ly,
                width: w_pt * PT_TO_MM,
                height: h_pt * PT_TO_MM,
                opacity: paint.opacity.unwrap_or(1.),
                object_style_id: (!paint.id.is_empty()).then_some(paint.id),
                z_index: (4 + p_idx) as i32,
                layer_id: item
                    .attribute("ItemLayer")
                    .and_then(|l| layer_ids.get(l).cloned()),
                locked: item.attribute("Locked") == Some("true"),
                nonprinting: item.attribute("Nonprinting").map(|v| v == "true"),
                nodes,
                closed,
                fill_color: paint
                    .background_color
                    .unwrap_or_else(|| "transparent".into()),
                stroke_color: paint.border_color.unwrap_or_else(|| "transparent".into()),
                stroke_width_mm: paint.border_width_mm.unwrap_or_default(),
                stroke_dash: paint.stroke_dash.unwrap_or_else(|| "solid".into()),
                stroke_cap: "butt".into(),
                stroke_join: "miter".into(),
                ..Default::default()
            }));
        }

        // Parsing is grouped by type. Restore XML item order before assigning stacking order.
        let order: HashMap<_, _> = doc
            .descendants()
            .enumerate()
            .filter_map(|(i, n)| n.attribute("Self").map(|id| (id, i)))
            .collect();
        elements.sort_by_key(|e| order.get(e.id()).copied().unwrap_or(usize::MAX));
        for (index, element) in elements.iter_mut().enumerate() {
            let z = match element {
                CanvasElement::Text(t) => &mut t.z_index,
                CanvasElement::Shape(t) => &mut t.z_index,
                CanvasElement::Image(t) => &mut t.z_index,
                CanvasElement::Table(t) => &mut t.z_index,
                CanvasElement::Path(t) => &mut t.z_index,
            };
            *z = index as i32 + 1;
        }
        let spread_node = doc
            .descendants()
            .find(|n| {
                n.is_element()
                    && matches!(n.tag_name().name(), "Spread" | "MasterSpread")
                    && n.attribute("Self").is_some()
            })
            .unwrap_or_else(|| doc.root_element());

        let applied_master = spread_node
            .attribute("AppliedMaster")
            .or_else(|| {
                spread_node
                    .children()
                    .find(|n| n.has_tag_name("Page"))
                    .and_then(|n| n.attribute("AppliedMaster"))
            })
            .filter(|&id| !matches!(id, "n" | "kInvalidRef" | "None" | "$ID/[None]" | ""))
            .map(str::to_string);

        if is_master {
            if let Some(id) = spread_node.attribute("Self") {
                master_spreads.push(MasterSpread {
                    id: id.into(),
                    name: spread_node
                        .attribute("BaseName")
                        .or_else(|| spread_node.attribute("Name"))
                        .unwrap_or("Parent")
                        .into(),
                    prefix: spread_node.attribute("NamePrefix").unwrap_or("A").into(),
                    pages,
                    elements,
                    parent_master_id: applied_master,
                });
            }
        } else {
            spreads.push(Spread {
                id: format!("idml-spread-{s_idx}"),
                spread_index: s_idx as i32,
                pages,
                elements: elements.into(),
                master_spread_id: applied_master,
                detached_master_element_ids: None,
            });
        }
    }

    if spreads.is_empty() {
        spreads.push(Spread {
            id: "idml-spread-0".into(),
            spread_index: 0,
            pages: vec![Page {
                id: "idml-p-1".into(),
                page_number: 1,
                side: if facing_pages { "right" } else { "single" }.into(),
                section: None,
            }],
            elements: Default::default(),
            master_spread_id: None,
            detached_master_element_ids: None,
        });
    }

    let mut project = initial_editorial_state();
    project.settings.title = title.unwrap_or_else(|| "Imported InDesign Project".into());
    project.settings.preset = [
        PagePreset::A4,
        PagePreset::UsLetter,
        PagePreset::BookTrade6x9,
        PagePreset::Digest55x85,
        PagePreset::ZineA5,
    ]
    .into_iter()
    .find(|preset| {
        let d = page_preset_dimension(preset);
        (page_w_mm - d.width_mm).abs() < 0.15 && (page_h_mm - d.height_mm).abs() < 0.15
    })
    .unwrap_or(PagePreset::Custom);
    project.settings.width_mm = page_w_mm;
    project.settings.height_mm = page_h_mm;
    project.settings.facing_pages = facing_pages;
    project.settings.bleed_mm = bleed_mm;
    project.settings.margins.top_mm = top_mm;
    project.settings.margins.bottom_mm = bot_mm;
    project.settings.margins.inside_mm = in_mm;
    project.settings.margins.outside_mm = out_mm;
    project.settings.column_count = col_count;
    project.settings.column_gutter_mm = col_gutter;
    // Hidden guides must not disable paragraph snapping.
    project.show_baseline_grid = grid_shown;
    project.settings.baseline_grid.enabled = grid_shown
        || inline_grid
        || style_refs
            .values()
            .any(|&i| parsed_styles[i].snap_to_baseline);
    project.settings.baseline_grid.increment_pt = grid_increment;
    project.settings.baseline_grid.start_mm = grid_offset.map_or(top_mm, |offset| {
        if relative_to_margin {
            top_mm + offset
        } else {
            offset
        }
    });
    project.spreads = spreads;
    project.paragraph_styles = parsed_styles;
    project.character_styles = Some(character_styles);
    project.master_spreads = master_spreads;
    project.object_styles = Some(object_styles);
    project.active_layer_id = active_layer_attr
        .and_then(|a| layer_ids.get(&a).cloned())
        .unwrap_or_else(|| layers[0].id.clone());
    project.layers = layers;
    project.active_spread_index = 0;
    project.selected_element_id = None;
    project.selected_element_ids.clear();

    distribute_threads(&mut project, &parents, supplied)?;
    Ok(project)
}

fn distribute_threads(
    project: &mut ProjectState,
    parents: &HashMap<String, String>,
    supplied: Option<&FontManager>,
) -> Result<(), String> {
    use recto_layout::story_layout::StoryParagraphIndex;
    let mut slices = HashMap::new();
    let mut fonts = None;
    let parent_threads = recto_core::story::element_threads(
        project.master_spreads.iter().flat_map(|m| &m.elements),
    )?;
    for chain in recto_core::story::text_threads(&project.spreads)?
        .into_iter()
        .chain(parent_threads)
    {
        if chain.len() == 1 {
            continue;
        }
        let head = chain[0];
        let parent = parents
            .get(&head.id)
            .ok_or_else(|| format!("Missing ParentStory for {}", head.id))?;
        if chain
            .iter()
            .any(|frame| parents.get(&frame.id) != Some(parent))
        {
            return Err(format!(
                "Linked frames disagree on ParentStory for {}",
                head.id
            ));
        }
        let story = head
            .story_content
            .as_ref()
            .ok_or_else(|| format!("Missing IDML story {parent}"))?;
        let paragraphs = StoryParagraphIndex::new(story);
        let plan = paragraphs.reflow_edit_on_grid(
            None,
            &chain,
            &project.paragraph_styles,
            project.character_styles.as_deref().unwrap_or_default(),
            supplied.unwrap_or_else(|| fonts.get_or_insert_with(FontManager::with_system_fonts)),
            Some(&project.settings.baseline_grid),
        );
        for (frame, range) in chain.into_iter().zip(plan.ranges) {
            let slice = StoryContent {
                version: story.version,
                paragraphs: paragraphs.slice(range.start, range.end),
            };
            slices.insert(frame.id.clone(), (range, slice));
        }
    }
    if slices.is_empty() {
        return Ok(());
    }
    for items in project
        .spreads
        .iter_mut()
        .map(|s| s.elements.as_mut_slice())
        .chain(
            project
                .master_spreads
                .iter_mut()
                .map(|m| m.elements.as_mut_slice()),
        )
    {
        for element in items {
            let CanvasElement::Text(frame) = element else {
                continue;
            };
            if let Some((range, slice)) = slices.remove(&frame.id) {
                frame.story_start = Some(range.start);
                frame.story_end = Some(range.end);
                frame.text = story_text(&slice);
                if frame.prev_frame_id.is_some() {
                    frame.story_content = Some(slice.clone());
                    frame.raw_story_text = None;
                }
                frame.text_content = Some(slice);
            }
        }
    }
    Ok(())
}
