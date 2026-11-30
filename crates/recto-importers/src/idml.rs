use regex::Regex;
use roxmltree::{Document, Node};
use std::collections::{HashMap, HashSet};
use std::io::{Cursor, Read};
use zip::ZipArchive;

use recto_core::model::defaults::{
    default_master_spreads, default_paragraph_styles, initial_editorial_state,
};
use recto_core::model::types::{
    default_layers, BezierNode, CanvasElement, GradientStop, GrepStyleRule, ImageElement, Layer,
    MasterSpread, Page, ParagraphStyle, Point, ProjectState, ShapeElement, Spread, StoryContent,
    StoryParagraph, StoryRun, TextElement, VectorPathElement,
};
use recto_core::story::story_text;

use crate::indd::is_indd_buffer;

const PT_TO_MM: f64 = 25.4 / 72.0;

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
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
        return (
            min_x,
            min_y,
            (max_x - min_x).max(10.0),
            (max_y - min_y).max(10.0),
        );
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
                (gx2 - gx1).abs().max(10.0),
                (gy2 - gy1).abs().max(10.0),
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
                    if node.tag_name().name() == "MarginPreference" {
                        if let Some(v) = node.attribute("Top").and_then(|s| s.parse::<f64>().ok()) {
                            top_mm = (v * PT_TO_MM).round();
                        }
                        if let Some(v) =
                            node.attribute("Bottom").and_then(|s| s.parse::<f64>().ok())
                        {
                            bot_mm = (v * PT_TO_MM).round();
                        }
                        if let Some(v) = node.attribute("Left").and_then(|s| s.parse::<f64>().ok())
                        {
                            in_mm = (v * PT_TO_MM).round();
                        }
                        if let Some(v) = node.attribute("Right").and_then(|s| s.parse::<f64>().ok())
                        {
                            out_mm = (v * PT_TO_MM).round();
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
                            col_gutter = (v * PT_TO_MM).round();
                        }
                    }
                }
            }
        }
    }

    let mut text_variables: HashMap<String, String> = HashMap::new();
    let mut layers: Vec<Layer> = Vec::new();
    let mut layer_ids: HashMap<String, String> = HashMap::new();
    let mut spread_order: Vec<String> = Vec::new();
    let mut active_layer_attr: Option<String> = None;

    if let Some(dm_bytes) = files.get("designmap.xml") {
        if let Ok(dm_xml) = std::str::from_utf8(dm_bytes) {
            if let Ok(dm) = Document::parse(dm_xml) {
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
                        let id = format!("idml-layer-{}", ord + 1);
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
                for sref in dm
                    .descendants()
                    .filter(|n| n.is_element() && n.tag_name().name() == "Spread")
                {
                    if let Some(src) = sref.attribute("src") {
                        spread_order.push(src.into());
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
    let mut style_refs: HashMap<String, ParagraphStyle> = HashMap::new();
    if let Some(s_bytes) = files.get("Resources/Styles.xml") {
        if let Ok(s_xml) = std::str::from_utf8(s_bytes) {
            if let Ok(s_doc) = Document::parse(s_xml) {
                let mut used_ids: HashSet<String> =
                    parsed_styles.iter().map(|s| s.id.clone()).collect();
                for ps in s_doc
                    .descendants()
                    .filter(|n| n.is_element() && n.tag_name().name() == "ParagraphStyle")
                {
                    let Some(sid) = ps.attribute("Self") else {
                        continue;
                    };
                    let name = ps.attribute("Name").unwrap_or("").trim();
                    if name.is_empty() || name.starts_with("$ID") || name == "NormalParagraphStyle"
                    {
                        continue;
                    }
                    let pt = ps
                        .attribute("PointSize")
                        .and_then(|s| s.parse::<f64>().ok())
                        .filter(|&v| v > 0.0)
                        .unwrap_or(10.0);
                    let leading = child_prop(ps, "Leading")
                        .and_then(|s| s.parse::<f64>().ok())
                        .unwrap_or(13.0);
                    let just = ps.attribute("Justification").unwrap_or("LeftAlign");
                    let alignment = if just.contains("Center") {
                        "center"
                    } else if just.contains("Right") {
                        "right"
                    } else if just.contains("Just") {
                        "justify"
                    } else {
                        "left"
                    };
                    let slug: String = name
                        .to_ascii_lowercase()
                        .chars()
                        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                        .collect();
                    let base_id = format!("idml-style-{slug}");
                    let mut final_id = base_id.clone();
                    let mut n = 2;
                    while !used_ids.insert(final_id.clone()) {
                        final_id = format!("{base_id}-{n}");
                        n += 1;
                    }
                    let style = ParagraphStyle {
                        id: final_id,
                        name: name.into(),
                        font_family: child_prop(ps, "AppliedFont")
                            .unwrap_or_else(|| "serif".into()),
                        font_size_pt: pt,
                        line_height: if leading > 0.0 {
                            round2(leading / pt)
                        } else {
                            1.3
                        },
                        color: resolve_idml_color(
                            ps.attribute("FillColor"),
                            ps.attribute("FillTint").and_then(|s| s.parse().ok()),
                            &colors,
                        ),
                        alignment: alignment.into(),
                        snap_to_baseline: true,
                        drop_cap_lines: ps.attribute("DropCapLines").and_then(|s| s.parse().ok()),
                        ..Default::default()
                    };
                    style_refs.insert(sid.into(), style.clone());
                    parsed_styles.push(style);
                }
            }
        }
    }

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
        grep_styles: Vec<GrepStyleRule>,
    }
    let mut stories_map: HashMap<String, StoryInfo> = HashMap::new();
    for (fname, data) in &files {
        if !(fname.starts_with("Stories/Story_") && fname.ends_with(".xml")) {
            continue;
        }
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

        let mut paragraphs: Vec<StoryParagraph> = Vec::new();
        let mut style_id = None;
        let mut font_size = None;
        let mut font_family = None;
        let mut line_height = None;
        let mut alignment = None;
        let mut color = None;
        let mut grep_styles = Vec::new();

        for pr in doc
            .descendants()
            .filter(|n| n.is_element() && n.tag_name().name() == "ParagraphStyleRange")
        {
            let applied_p = pr.attribute("AppliedParagraphStyle");
            let matched_ps = applied_p.and_then(|ap| {
                style_refs.get(ap).or_else(|| {
                    let clean = ap.trim_start_matches("ParagraphStyle/");
                    parsed_styles
                        .iter()
                        .find(|s| s.name.eq_ignore_ascii_case(clean))
                })
            });
            if style_id.is_none() {
                style_id = matched_ps.map(|s| s.id.clone());
            }
            if let Some(just) = pr.attribute("Justification") {
                alignment = Some(
                    if just.contains("Center") {
                        "center"
                    } else if just.contains("Right") {
                        "right"
                    } else if just.contains("Just") {
                        "justify"
                    } else {
                        "left"
                    }
                    .to_string(),
                );
            }

            let mut runs: Vec<StoryRun> = Vec::new();
            for cr in pr
                .descendants()
                .filter(|n| n.is_element() && n.tag_name().name() == "CharacterStyleRange")
            {
                let cr_pt = cr
                    .attribute("PointSize")
                    .and_then(|s| s.parse::<f64>().ok())
                    .filter(|&v| v > 0.0);
                if font_size.is_none() {
                    font_size = cr_pt;
                }
                let cr_font = child_prop(cr, "AppliedFont");
                if font_family.is_none() {
                    font_family = cr_font.clone();
                }
                if line_height.is_none() {
                    if let (Some(ld), Some(fs)) = (
                        child_prop(cr, "Leading").and_then(|s| s.parse::<f64>().ok()),
                        font_size,
                    ) {
                        line_height = Some(round2(ld / fs));
                    }
                }
                let cr_color = cr.attribute("FillColor").map(|fc| {
                    let tint = cr.attribute("FillTint").and_then(|s| s.parse::<f64>().ok());
                    resolve_idml_color(Some(fc), tint, &colors)
                });
                if color.is_none() {
                    if let Some(ref c) = cr_color {
                        if c != "transparent" {
                            color = Some(c.clone());
                        }
                    }
                }

                let mut range_text = String::new();
                for node in cr.descendants().filter(|n| n.is_element()) {
                    match node.tag_name().name() {
                        "Content" => {
                            for ch in node.children().filter(|c| c.is_text()) {
                                range_text.push_str(ch.text().unwrap_or(""));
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
                let fs_lower = cr.attribute("FontStyle").unwrap_or("").to_ascii_lowercase();
                let bold = (!fs_lower.is_empty()).then(|| fs_lower.contains("bold"));
                let italic = (!fs_lower.is_empty())
                    .then(|| fs_lower.contains("italic") || fs_lower.contains("oblique"));
                let underline = cr.attribute("Underline").map(|u| u == "true");

                let trimmed = range_text.trim();
                if let Some(ref c) = cr_color {
                    if c != "transparent"
                        && !trimmed.is_empty()
                        && trimmed.len() <= 80
                        && !trimmed.contains('\n')
                    {
                        grep_styles.push(GrepStyleRule {
                            id: format!("{story_id}-grep-{}", grep_styles.len() + 1),
                            pattern: regex::escape(trimmed),
                            color: Some(c.clone()),
                            bold: Some(bold.unwrap_or(false)),
                            italic: Some(italic.unwrap_or(false)),
                            underline: None,
                        });
                    }
                }

                for (seg_idx, seg) in range_text.split('\n').enumerate() {
                    if seg_idx > 0 {
                        let flushed = if runs.is_empty() {
                            vec![StoryRun::default()]
                        } else {
                            std::mem::take(&mut runs)
                        };
                        paragraphs.push(StoryParagraph {
                            style_id: matched_ps.map(|s| s.id.clone()),
                            runs: flushed,
                            ..Default::default()
                        });
                    }
                    if !seg.is_empty() {
                        runs.push(StoryRun {
                            text: seg.to_string(),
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
            let flushed = if runs.is_empty() {
                vec![StoryRun::default()]
            } else {
                runs
            };
            paragraphs.push(StoryParagraph {
                style_id: matched_ps.map(|s| s.id.clone()),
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
                grep_styles,
            },
        );
    }

    // 5. Spreads + MasterSpreads
    let master_files: Vec<String> = files
        .keys()
        .filter(|k| k.starts_with("MasterSpreads/MasterSpread_") && k.ends_with(".xml"))
        .cloned()
        .collect();
    let mut ordered_files = spread_order;
    ordered_files.extend(master_files);

    let mut spreads = Vec::new();
    let mut master_spreads = Vec::new();
    let mut global_page = 1u32;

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
        let is_master = s_file.starts_with("MasterSpreads/");
        let parsed_pages = parse_spread_pages(
            doc.root_element(),
            if is_master { 1 } else { global_page },
            facing_pages,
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
                section: None,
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
                round1((sx - p.spread_left) * PT_TO_MM),
                round1(sy * PT_TO_MM),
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
            let story = tf
                .attribute("ParentStory")
                .and_then(|sid| stories_map.get(sid));
            let bg = tf
                .attribute("FillColor")
                .map(|fc| {
                    resolve_idml_color(
                        Some(fc),
                        tf.attribute("FillTint").and_then(|s| s.parse().ok()),
                        &colors,
                    )
                })
                .unwrap_or_else(|| "transparent".into());
            let sw = tf
                .attribute("StrokeWeight")
                .and_then(|s| s.parse::<f64>().ok())
                .unwrap_or(0.0);
            let sc = if sw > 0.0 {
                resolve_idml_color(
                    tf.attribute("StrokeColor"),
                    tf.attribute("StrokeTint").and_then(|s| s.parse().ok()),
                    &colors,
                )
            } else {
                "transparent".into()
            };
            let mut text_color = story
                .and_then(|s| s.color.clone())
                .unwrap_or_else(|| "#1a1a1a".into());
            if (text_color == "#1a1a1a" || text_color == "#000000")
                && bg != "transparent"
                && is_dark_color(&bg)
            {
                text_color = "#ffffff".into();
            }
            let el_id = tf
                .attribute("Self")
                .map(|id| format!("idml-{id}"))
                .unwrap_or_else(|| format!("idml-text-{s_idx}-{tf_idx}"));
            let next_frame_id = tf
                .attribute("NextTextFrame")
                .filter(|&s| s != "n" && s != "kInvalidRef")
                .map(|s| format!("idml-{s}"));
            let prev_frame_id = tf
                .attribute("PreviousTextFrame")
                .filter(|&s| s != "n" && s != "kInvalidRef")
                .map(|s| format!("idml-{s}"));

            let cols = tf
                .attribute("TextColumnCount")
                .and_then(|s| s.parse::<u32>().ok())
                .unwrap_or(1)
                .max(1);
            let gutter_mm = tf
                .attribute("TextColumnGutter")
                .and_then(|s| s.parse::<f64>().ok())
                .map(|g| (g * PT_TO_MM).round())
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
                width: round1(w_pt * PT_TO_MM).max(5.0),
                height: round1(h_pt * PT_TO_MM).max(5.0),
                z_index: (10 + tf_idx) as i32,
                locked: tf.attribute("Locked") == Some("true"),
                layer_id: Some(layer_id),
                nonprinting: (tf.attribute("Nonprinting") == Some("true")).then_some(true),
                text: story
                    .map(|s| s.text.clone())
                    .unwrap_or_else(|| "Text Frame".into()),
                raw_story_text: story.map(|s| s.text.clone()),
                story_content: story.map(|s| s.content.clone()),
                font_family: story
                    .and_then(|s| s.font_family.clone())
                    .unwrap_or_else(|| "serif".into()),
                font_size_pt: story.and_then(|s| s.font_size_pt).unwrap_or(10.0),
                line_height: story.and_then(|s| s.line_height).unwrap_or(1.3),
                color: text_color,
                alignment: story
                    .and_then(|s| s.alignment.clone())
                    .unwrap_or_else(|| "left".into()),
                columns: cols,
                column_gutter_mm: gutter_mm,
                background_color: bg,
                border_color: sc.clone(),
                border_width_mm: if sc != "transparent" {
                    round1(sw * PT_TO_MM)
                } else {
                    0.0
                },
                paragraph_style_id: story.and_then(|s| s.style_id.clone()),
                grep_styles: story
                    .filter(|s| !s.grep_styles.is_empty())
                    .map(|s| s.grep_styles.clone()),
                next_frame_id,
                prev_frame_id,
                ..Default::default()
            }));
        }

        for (r_idx, rect) in doc
            .descendants()
            .filter(|n| n.is_element() && n.tag_name().name() == "Rectangle")
            .enumerate()
        {
            let (sx, sy, w_pt, h_pt) = parse_element_bounds(rect);
            let (tpage, lx, ly) = find_target(sx, sy, w_pt);
            let sw = rect
                .attribute("StrokeWeight")
                .and_then(|s| s.parse::<f64>().ok())
                .unwrap_or(0.0);
            let sc = if sw > 0.0 {
                resolve_idml_color(
                    rect.attribute("StrokeColor"),
                    rect.attribute("StrokeTint").and_then(|s| s.parse().ok()),
                    &colors,
                )
            } else {
                "transparent".into()
            };
            let is_img = rect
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
                let base_name = raw_uri
                    .replace('\\', "/")
                    .rsplit('/')
                    .next()
                    .unwrap_or("")
                    .to_string();
                let mut img_src = String::new();
                if let Some(cnode) = rect
                    .descendants()
                    .find(|n| n.is_element() && n.tag_name().name() == "Contents")
                {
                    let b64: String = cnode
                        .text()
                        .unwrap_or("")
                        .chars()
                        .filter(|c| !c.is_whitespace())
                        .collect();
                    if !b64.is_empty() {
                        let mime = if base_name.to_ascii_lowercase().ends_with(".png") {
                            "image/png"
                        } else {
                            "image/jpeg"
                        };
                        img_src = format!("data:{mime};base64,{b64}");
                    }
                }
                if img_src.is_empty() && !base_name.is_empty() {
                    let candidates = [
                        base_name.clone(),
                        format!("Links/{base_name}"),
                        format!("Resources/{base_name}"),
                        format!("Resources/Links/{base_name}"),
                    ];
                    if let Some(bytes) = candidates.iter().find_map(|k| files.get(k)) {
                        let mime = if base_name.to_ascii_lowercase().ends_with(".png") {
                            "image/png"
                        } else {
                            "image/jpeg"
                        };
                        img_src = format!("data:{mime};base64,{}", encode_base64(bytes));
                    }
                }
                elements.push(CanvasElement::from(ImageElement {
                    id: format!("idml-img-{s_idx}-{r_idx}"),
                    page_id: tpage.id.clone(),
                    name: (!base_name.is_empty()).then_some(base_name),
                    x: lx,
                    y: ly,
                    width: round1(w_pt * PT_TO_MM).max(5.0),
                    height: round1(h_pt * PT_TO_MM).max(5.0),
                    opacity: 1.0,
                    z_index: (5 + r_idx) as i32,
                    layer_id: Some(layer_id),
                    src: img_src.into(),
                    fit_mode: "fill".into(),
                    border_color: if sc == "transparent" {
                        "#111111".into()
                    } else {
                        sc.clone()
                    },
                    border_width_mm: if sc != "transparent" {
                        round1(sw * PT_TO_MM)
                    } else {
                        0.0
                    },
                    ..Default::default()
                }));
            } else {
                let fc = rect
                    .attribute("FillColor")
                    .map(|c| {
                        resolve_idml_color(
                            Some(c),
                            rect.attribute("FillTint").and_then(|s| s.parse().ok()),
                            &colors,
                        )
                    })
                    .unwrap_or_else(|| "transparent".into());
                elements.push(CanvasElement::from(ShapeElement {
                    id: format!("idml-rect-{s_idx}-{r_idx}"),
                    page_id: tpage.id.clone(),
                    x: lx,
                    y: ly,
                    width: round1(w_pt * PT_TO_MM).max(5.0),
                    height: round1(h_pt * PT_TO_MM).max(5.0),
                    opacity: 1.0,
                    z_index: (4 + r_idx) as i32,
                    layer_id: Some(layer_id),
                    shape_kind: "rectangle".into(),
                    fill_color: fc,
                    stroke_color: sc.clone(),
                    stroke_width_mm: if sc != "transparent" {
                        round1(sw * PT_TO_MM)
                    } else {
                        0.0
                    },
                    stroke_dash: "solid".into(),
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
            let fc = oval
                .attribute("FillColor")
                .map(|c| {
                    resolve_idml_color(
                        Some(c),
                        oval.attribute("FillTint").and_then(|s| s.parse().ok()),
                        &colors,
                    )
                })
                .unwrap_or_else(|| "transparent".into());
            let sw = oval
                .attribute("StrokeWeight")
                .and_then(|s| s.parse::<f64>().ok())
                .unwrap_or(0.0);
            let sc = if sw > 0.0 {
                resolve_idml_color(
                    oval.attribute("StrokeColor"),
                    oval.attribute("StrokeTint").and_then(|s| s.parse().ok()),
                    &colors,
                )
            } else {
                "transparent".into()
            };
            elements.push(CanvasElement::from(ShapeElement {
                id: format!("idml-oval-{s_idx}-{o_idx}"),
                page_id: tpage.id.clone(),
                x: lx,
                y: ly,
                width: round1(w_pt * PT_TO_MM).max(5.0),
                height: round1(h_pt * PT_TO_MM).max(5.0),
                opacity: 1.0,
                z_index: (4 + o_idx) as i32,
                shape_kind: "ellipse".into(),
                fill_color: fc,
                stroke_color: sc.clone(),
                stroke_width_mm: if sc != "transparent" {
                    round1(sw * PT_TO_MM)
                } else {
                    0.0
                },
                stroke_dash: "solid".into(),
                ..Default::default()
            }));
        }

        for (p_idx, item) in doc
            .descendants()
            .filter(|n| n.is_element() && matches!(n.tag_name().name(), "Polygon" | "GraphicLine"))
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
            let fc = if closed {
                resolve_idml_color(
                    item.attribute("FillColor"),
                    item.attribute("FillTint").and_then(|s| s.parse().ok()),
                    &colors,
                )
            } else {
                "transparent".into()
            };
            let sw = item
                .attribute("StrokeWeight")
                .and_then(|s| s.parse::<f64>().ok())
                .unwrap_or(0.0);
            let sc = resolve_idml_color(
                item.attribute("StrokeColor"),
                item.attribute("StrokeTint").and_then(|s| s.parse().ok()),
                &colors,
            );

            elements.push(CanvasElement::from(VectorPathElement {
                id: format!("idml-path-{s_idx}-{p_idx}"),
                page_id: tpage.id.clone(),
                x: lx,
                y: ly,
                width: w_pt * PT_TO_MM,
                height: h_pt * PT_TO_MM,
                opacity: 1.0,
                z_index: (4 + p_idx) as i32,
                nodes,
                closed,
                fill_color: fc,
                stroke_color: sc,
                stroke_width_mm: (sw * PT_TO_MM).max(0.0),
                stroke_dash: "solid".into(),
                stroke_cap: "butt".into(),
                stroke_join: "miter".into(),
                ..Default::default()
            }));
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
            .filter(|&id| id != "n" && id != "kInvalidRef")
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
    project.settings.title = "Imported InDesign Project".into();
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
    project.settings.baseline_grid.enabled = true;
    project.settings.baseline_grid.increment_pt = 12.0;
    project.settings.baseline_grid.start_mm = top_mm;
    project.spreads = spreads;
    project.paragraph_styles = parsed_styles;
    project.master_spreads = if master_spreads.is_empty() {
        default_master_spreads()
    } else {
        master_spreads
    };
    project.active_layer_id = active_layer_attr
        .and_then(|a| layer_ids.get(&a).cloned())
        .unwrap_or_else(|| layers[0].id.clone());
    project.layers = layers;
    project.active_spread_index = 0;
    project.selected_element_id = None;
    project.selected_element_ids.clear();

    Ok(project)
}
