use flate2::read::GzDecoder;
use roxmltree::{Document, Node};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::io::Read;

use recto_core::model::defaults::initial_editorial_state;
use recto_core::model::types::{
    CanvasElement, FillGradient, GradientStop, ImageElement, Layer, MasterSpread, Page, Point,
    ProjectState, ShapeElement, Spread, StoryContent, StoryParagraph, StoryRun, TextElement,
    VectorPathElement,
};
use recto_core::story::story_text;

const MAX_SLA_BYTES: usize = 32 * 1024 * 1024;
const MAX_SLA_OBJECTS: usize = 5_000;
const PT_TO_MM: f64 = 25.4 / 72.0;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScribusImportReport {
    pub project: ProjectState,
    pub imported: usize,
    pub skipped: usize,
    pub warnings: Vec<String>,
}

fn mm(pt: f64) -> f64 {
    ((pt * PT_TO_MM) * 1000.0).round() / 1000.0
}

fn attr_num(node: Node<'_, '_>, key: &str, fallback: f64) -> f64 {
    node.attribute(key)
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|v| v.is_finite())
        .unwrap_or(fallback)
}

pub fn is_gzip_buffer(bytes: &[u8]) -> bool {
    bytes.len() >= 2 && bytes[0] == 0x1f && bytes[1] == 0x8b
}

pub fn decode_scribus_xml(bytes: &[u8]) -> Result<String, String> {
    if bytes.len() > MAX_SLA_BYTES {
        return Err("Scribus document exceeds 32 MiB limit.".into());
    }
    if is_gzip_buffer(bytes) {
        let decoder = GzDecoder::new(bytes);
        let mut raw = Vec::new();
        decoder
            .take((MAX_SLA_BYTES + 1) as u64)
            .read_to_end(&mut raw)
            .map_err(|_| "Could not decompress .sla.gz Scribus file.".to_string())?;
        if raw.len() > MAX_SLA_BYTES {
            return Err("Uncompressed Scribus XML exceeds 32 MiB limit.".into());
        }
        String::from_utf8(raw).map_err(|_| "Scribus XML contains invalid UTF-8.".to_string())
    } else {
        std::str::from_utf8(bytes)
            .map(str::to_string)
            .map_err(|_| "Scribus XML contains invalid UTF-8.".to_string())
    }
}

fn decode_path_tokens(raw: &str) -> Option<(Vec<recto_core::model::types::BezierNode>, bool)> {
    let tokens: Vec<&str> = raw.split_whitespace().collect();
    if tokens.is_empty() {
        return None;
    }
    let mut nodes = Vec::new();
    let mut closed = false;
    let mut i = 0usize;
    while i < tokens.len() {
        match tokens[i] {
            "M" | "L" if i + 2 < tokens.len() => {
                let x: f64 = mm(tokens[i + 1].parse().ok()?);
                let y: f64 = mm(tokens[i + 2].parse().ok()?);
                nodes.push(recto_core::model::types::BezierNode {
                    x,
                    y,
                    handle_in: None,
                    handle_out: None,
                });
                i += 3;
            }
            "C" if i + 6 < tokens.len() => {
                let c1x = mm(tokens[i + 1].parse().ok()?);
                let c1y = mm(tokens[i + 2].parse().ok()?);
                let c2x = mm(tokens[i + 3].parse().ok()?);
                let c2y = mm(tokens[i + 4].parse().ok()?);
                let x = mm(tokens[i + 5].parse().ok()?);
                let y = mm(tokens[i + 6].parse().ok()?);
                if let Some(prev) = nodes.last_mut() {
                    prev.handle_out = Some(Point { x: c1x, y: c1y });
                }
                nodes.push(recto_core::model::types::BezierNode {
                    x,
                    y,
                    handle_in: Some(Point { x: c2x, y: c2y }),
                    handle_out: None,
                });
                i += 7;
            }
            "Z" | "z" => {
                closed = true;
                i += 1;
            }
            _ => i += 1,
        }
    }
    (!nodes.is_empty()).then_some((nodes, closed))
}

pub fn parse_scribus_document(bytes: &[u8], filename: &str) -> Result<ScribusImportReport, String> {
    let xml = decode_scribus_xml(bytes)?;
    let doc_tree =
        Document::parse(&xml).map_err(|_| "Could not parse Scribus XML document.".to_string())?;
    let doc = doc_tree
        .descendants()
        .find(|n| n.is_element() && n.tag_name().name() == "DOCUMENT")
        .ok_or("Not a valid Scribus .sla document (missing <DOCUMENT>).")?;

    let page_width_pt = attr_num(doc, "PAGEWIDTH", 595.28).max(10.0);
    let page_height_pt = attr_num(doc, "PAGEHEIGHT", 841.89).max(10.0);
    let bleed_max_pt = [
        attr_num(doc, "BleedTop", 0.0),
        attr_num(doc, "BleedBottom", 0.0),
        attr_num(doc, "BleedLeft", 0.0),
        attr_num(doc, "BleedRight", 0.0),
    ]
    .into_iter()
    .fold(0.0_f64, f64::max);

    let mut warnings = Vec::new();
    let mut warn_set = HashSet::new();
    let mut warn = |msg: &str| {
        if warn_set.insert(msg.to_string()) {
            warnings.push(msg.to_string());
        }
    };

    // Swatches
    let colors: HashMap<&str, Node<'_, '_>> = doc
        .children()
        .filter(|n| n.is_element() && n.tag_name().name() == "COLOR")
        .filter_map(|n| Some((n.attribute("NAME")?, n)))
        .collect();
    let resolve_color = |name_opt: Option<&str>,
                         shade: f64,
                         warn_fn: &mut dyn FnMut(&str)|
     -> String {
        let Some(name) = name_opt else {
            return "transparent".into();
        };
        if name == "None" || name.is_empty() {
            return "transparent".into();
        }
        let tint = shade.clamp(0.0, 100.0) / 100.0;
        if let Some(cnode) = colors.get(name) {
            if cnode.attribute("Spot") == Some("1") || cnode.attribute("Register") == Some("1") {
                warn_fn("Spot and registration colours were imported as process colours. Reassign the plates before printing.");
            }
            match cnode.attribute("SPACE").unwrap_or("RGB") {
                "CMYK" => {
                    let c = (attr_num(*cnode, "C", 0.0).clamp(0.0, 100.0) * tint * 1000.0).round()
                        / 1000.0;
                    let m = (attr_num(*cnode, "M", 0.0).clamp(0.0, 100.0) * tint * 1000.0).round()
                        / 1000.0;
                    let y = (attr_num(*cnode, "Y", 0.0).clamp(0.0, 100.0) * tint * 1000.0).round()
                        / 1000.0;
                    let k = (attr_num(*cnode, "K", 0.0).clamp(0.0, 100.0) * tint * 1000.0).round()
                        / 1000.0;
                    return format!("cmyk({c},{m},{y},{k})");
                }
                "RGB" => {
                    let ch = |k: &str| {
                        (255.0 - (255.0 - attr_num(*cnode, k, 0.0).clamp(0.0, 255.0)) * tint)
                            .round() as u8
                    };
                    return format!("rgb({},{},{})", ch("R"), ch("G"), ch("B"));
                }
                _ => {}
            }
        }
        if name == "Black" {
            return format!("cmyk(0,0,0,{})", (tint * 100.0).round() as u32);
        }
        if name == "White" {
            return "#ffffff".into();
        }
        "#000000".into()
    };

    // Layers
    let layer_nodes: Vec<Node<'_, '_>> = doc
        .children()
        .filter(|n| n.is_element() && n.tag_name().name() == "LAYERS")
        .collect();
    let mut layers = Vec::new();
    let mut layer_ids = HashMap::new();
    let mut nonprinting_layers = HashSet::new();
    for (idx, lnode) in layer_nodes.iter().enumerate() {
        let num = lnode.attribute("NUMMER").unwrap_or("0");
        let id = format!("sla-layer-{}", idx + 1);
        layer_ids.insert(num.to_string(), id.clone());
        let printable = lnode.attribute("DRUCKEN") != Some("0");
        if !printable {
            nonprinting_layers.insert(num.to_string());
        }
        layers.push(Layer {
            id,
            name: lnode.attribute("NAME").unwrap_or("Layer").to_string(),
            color_hex: "#0d99ff".into(),
            visible: lnode.attribute("SICHTBAR") != Some("0"),
            printable: Some(printable),
            locked: lnode.attribute("EDIT") == Some("0"),
            order: idx as i32,
        });
    }
    if layers.is_empty() {
        layers.push(Layer {
            id: "layer-1".into(),
            name: "Background".into(),
            color_hex: "#0d99ff".into(),
            visible: true,
            printable: Some(true),
            locked: false,
            order: 0,
        });
    }
    let active_layer_id = layers[0].id.clone();

    // Named gradients
    let named_gradients: HashMap<&str, Node<'_, '_>> = doc
        .children()
        .filter(|n| n.is_element() && n.tag_name().name() == "Gradient")
        .filter_map(|n| Some((n.attribute("Name")?, n)))
        .collect();

    // Master pages & normal pages
    let master_nodes: Vec<Node<'_, '_>> = doc
        .children()
        .filter(|n| n.is_element() && n.tag_name().name() == "MASTERPAGE")
        .collect();
    let page_nodes: Vec<Node<'_, '_>> = doc
        .children()
        .filter(|n| n.is_element() && n.tag_name().name() == "PAGE")
        .collect();

    struct Bucket<'a> {
        page: Page,
        x_pt: f64,
        y_pt: f64,
        elements: Vec<CanvasElement>,
        master_name: Option<&'a str>,
        master_id: String,
    }

    let mut masters: Vec<Bucket<'_>> = master_nodes
        .iter()
        .enumerate()
        .map(|(idx, n)| {
            let pid = format!("sla-master-page-{}", idx + 1);
            Bucket {
                page: Page {
                    id: pid,
                    page_number: 1,
                    side: "single".into(),
                    section: None,
                },
                x_pt: attr_num(*n, "PAGEXPOS", 0.0),
                y_pt: attr_num(*n, "PAGEYPOS", 0.0),
                elements: Vec::new(),
                master_name: n.attribute("NAM"),
                master_id: format!("sla-master-{}", idx + 1),
            }
        })
        .collect();
    let mut master_by_name: HashMap<String, usize> = HashMap::new();
    for (idx, m) in masters.iter().enumerate() {
        if let Some(name) = m.master_name {
            master_by_name.insert(name.to_string(), idx);
        }
    }

    let mut pages: Vec<Bucket<'_>> = page_nodes
        .iter()
        .enumerate()
        .map(|(idx, n)| Bucket {
            page: Page {
                id: format!("sla-page-{}", idx + 1),
                page_number: idx as u32 + 1,
                side: "single".into(),
                section: None,
            },
            x_pt: attr_num(*n, "PAGEXPOS", 0.0),
            y_pt: attr_num(*n, "PAGEYPOS", 0.0),
            elements: Vec::new(),
            master_name: n.attribute("MNAM"),
            master_id: String::new(),
        })
        .collect();
    let mut page_by_num: HashMap<String, usize> = HashMap::new();
    for (idx, n) in page_nodes.iter().enumerate() {
        if let Some(num) = n.attribute("NUM") {
            page_by_num.insert(num.to_string(), idx);
        }
    }

    // Object placement (flatten non-rotated groups)
    let objects: Vec<Node<'_, '_>> = doc
        .children()
        .filter(|n| {
            n.is_element()
                && (n.tag_name().name() == "PAGEOBJECT" || n.tag_name().name() == "MASTEROBJECT")
        })
        .collect();

    struct Entry<'a> {
        node: Node<'a, 'a>,
        is_master: bool,
        target_idx: usize,
        group_id: Option<String>,
        locked: bool,
        nonprinting: bool,
    }
    struct CollectCtx<'a, 'b> {
        nonprinting_layers: &'b HashSet<String>,
        scanned: usize,
        skipped: usize,
        entries: Vec<Entry<'a>>,
    }

    let mut ctx = CollectCtx {
        nonprinting_layers: &nonprinting_layers,
        scanned: 0,
        skipped: 0,
        entries: Vec::new(),
    };

    fn collect_entry<'a>(entry: Entry<'a>, ctx: &mut CollectCtx<'a, '_>) -> Result<(), String> {
        ctx.scanned += 1;
        if ctx.scanned > MAX_SLA_OBJECTS {
            return Err(
                "Scribus import supports up to 5,000 objects, including group members.".into(),
            );
        }
        let node = entry.node;
        if node.attribute("PTYPE") != Some("12") {
            ctx.entries.push(entry);
            return Ok(());
        }
        let rot = attr_num(node, "ROT", 0.0) % 360.0;
        let w = attr_num(node, "WIDTH", 0.0);
        let h = attr_num(node, "HEIGHT", 0.0);
        let gw = attr_num(node, "groupWidth", w);
        let gh = attr_num(node, "groupHeight", h);
        if rot.abs() > 0.001 || (gw - w).abs() > 0.01 || (gh - h).abs() > 0.01 {
            ctx.skipped += 1;
            return Ok(());
        }
        let gid = entry
            .group_id
            .unwrap_or_else(|| format!("sla-group-{}", ctx.scanned));
        for member in node
            .children()
            .filter(|c| c.is_element() && c.tag_name().name() == "PAGEOBJECT")
        {
            let m_lock = entry.locked || node.attribute("LOCK") == Some("1");
            let m_np = entry.nonprinting
                || node.attribute("PRINTABLE") == Some("0")
                || node
                    .attribute("LAYER")
                    .is_some_and(|l| ctx.nonprinting_layers.contains(l));
            collect_entry(
                Entry {
                    node: member,
                    is_master: entry.is_master,
                    target_idx: entry.target_idx,
                    group_id: Some(gid.clone()),
                    locked: m_lock,
                    nonprinting: m_np,
                },
                ctx,
            )?;
        }
        Ok(())
    }

    for node in objects {
        let is_master = node.tag_name().name() == "MASTEROBJECT";
        let target_idx = if is_master {
            node.attribute("OnMasterPage")
                .and_then(|n| master_by_name.get(n).copied())
        } else {
            node.attribute("OwnPage")
                .and_then(|n| page_by_num.get(n).copied())
        };
        if let Some(target_idx) = target_idx {
            collect_entry(
                Entry {
                    node,
                    is_master,
                    target_idx,
                    group_id: None,
                    locked: false,
                    nonprinting: false,
                },
                &mut ctx,
            )?;
        } else {
            ctx.skipped += 1;
        }
    }
    let CollectCtx {
        entries,
        mut skipped,
        ..
    } = ctx;

    let mut imported = 0usize;
    let mut missing_images = 0usize;
    let mut frame_links: HashMap<String, (usize, bool, usize, Option<String>)> = HashMap::new();

    for (idx, entry) in entries.iter().enumerate() {
        let node = entry.node;
        let ptype = attr_num(node, "PTYPE", -1.0) as i32;
        let w = attr_num(node, "WIDTH", 0.0);
        let h = attr_num(node, "HEIGHT", 0.0);
        if w < 0.0 || h < 0.0 || (w == 0.0 && h == 0.0) || w > 14400.0 || h > 14400.0 {
            skipped += 1;
            continue;
        }
        let target_bucket = if entry.is_master {
            &masters[entry.target_idx]
        } else {
            &pages[entry.target_idx]
        };
        let rot = attr_num(node, "ROT", 0.0) % 360.0;
        let angle = rot.to_radians();
        let cx = w / 2.0;
        let cy = h.max(0.0) / 2.0;
        let x = mm(
            attr_num(node, "XPOS", 0.0) - target_bucket.x_pt + cx * (angle.cos() - 1.0)
                - cy * angle.sin(),
        );
        let y = mm(attr_num(node, "YPOS", 0.0) - target_bucket.y_pt
            + cx * angle.sin()
            + cy * (angle.cos() - 1.0));
        let width = mm(w);
        let height = mm(h.max(0.0));
        let el_id = format!("sla-object-{}", idx + 1);
        let page_id = target_bucket.page.id.clone();
        let name = node
            .attribute("ANAME")
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let locked = entry.locked || node.attribute("LOCK") == Some("1");
        let opacity = 1.0 - attr_num(node, "TransValue", 0.0).clamp(0.0, 1.0);
        let layer_id = node
            .attribute("LAYER")
            .and_then(|l| layer_ids.get(l).cloned())
            .or_else(|| Some(active_layer_id.clone()));
        let nonprinting =
            (entry.nonprinting || node.attribute("PRINTABLE") == Some("0")).then_some(true);

        let fill = resolve_color(
            node.attribute("PCOLOR"),
            attr_num(node, "SHADE", 100.0),
            &mut warn,
        );
        let stroke = resolve_color(
            node.attribute("PCOLOR2"),
            attr_num(node, "SHADE2", 100.0),
            &mut warn,
        );
        let stroke_width_mm = mm(attr_num(node, "PWIDTH", 0.0).max(0.0));
        let frame_type = attr_num(node, "FRTYPE", 0.0) as i32;

        let mut element = match ptype {
            4 | 8 => {
                let story_node = node
                    .children()
                    .find(|c| c.is_element() && c.tag_name().name() == "StoryText")
                    .unwrap_or(node);
                let mut paragraphs = Vec::new();
                let mut runs: Vec<StoryRun> = Vec::new();
                for token in story_node.children().filter(|c| c.is_element()) {
                    match token.tag_name().name() {
                        "ITEXT" => {
                            if let Some(ch) = token.attribute("CH") {
                                runs.push(StoryRun {
                                    text: ch.replace("\r\n", "\n").replace('\r', "\n"),
                                    font_family: token
                                        .attribute("FONT")
                                        .or_else(|| token.attribute("CFONT"))
                                        .map(str::to_string),
                                    font_size_pt: token
                                        .attribute("FONTSIZE")
                                        .or_else(|| token.attribute("CSIZE"))
                                        .and_then(|s| s.parse().ok()),
                                    ..Default::default()
                                });
                            } else if let Some(u) = token
                                .attribute("Unicode")
                                .and_then(|s| s.parse::<u32>().ok())
                                .and_then(char::from_u32)
                            {
                                runs.push(StoryRun {
                                    text: u.to_string(),
                                    ..Default::default()
                                });
                            }
                        }
                        "para" | "trail" => {
                            let flushed = if runs.is_empty() {
                                vec![StoryRun::default()]
                            } else {
                                std::mem::take(&mut runs)
                            };
                            paragraphs.push(StoryParagraph {
                                runs: flushed,
                                ..Default::default()
                            });
                        }
                        "tab" => runs.push(StoryRun {
                            text: "\t".into(),
                            ..Default::default()
                        }),
                        "nbspace" => runs.push(StoryRun {
                            text: "\u{00a0}".into(),
                            ..Default::default()
                        }),
                        "nbhyphen" => runs.push(StoryRun {
                            text: "\u{2011}".into(),
                            ..Default::default()
                        }),
                        "breakline" | "breakcol" | "breakframe" => runs.push(StoryRun {
                            text: "\n".into(),
                            ..Default::default()
                        }),
                        _ => {}
                    }
                }
                if !runs.is_empty() || paragraphs.is_empty() {
                    let flushed = if runs.is_empty() {
                        vec![StoryRun::default()]
                    } else {
                        runs
                    };
                    paragraphs.push(StoryParagraph {
                        runs: flushed,
                        ..Default::default()
                    });
                }
                let content = StoryContent {
                    version: 1,
                    paragraphs,
                };
                let text = story_text(&content);
                if text.len() > 500_000 {
                    return Err(
                        "A Scribus story exceeds the 500,000-character import limit.".into(),
                    );
                }
                let pad_mm = mm(["EXTRA", "REXTRA", "TEXTRA", "BEXTRA"]
                    .into_iter()
                    .map(|k| attr_num(node, k, 0.0).max(0.0))
                    .fold(0.0_f64, f64::max));
                CanvasElement::from(TextElement {
                    id: el_id.clone(),
                    page_id,
                    name,
                    x,
                    y,
                    width,
                    height,
                    rotation: rot,
                    opacity,
                    z_index: idx as i32,
                    locked,
                    layer_id,
                    nonprinting,
                    group_id: entry.group_id.clone(),
                    text: text.clone(),
                    raw_story_text: Some(text),
                    story_content: Some(content),
                    font_family: "serif".into(),
                    font_size_pt: attr_num(node, "FONTSIZE", 12.0).clamp(1.0, 1000.0),
                    line_height: 1.2,
                    color: "#000000".into(),
                    alignment: match attr_num(node, "ALIGN", 0.0) as i32 {
                        1 => "center",
                        2 => "right",
                        3 | 4 => "justify",
                        _ => "left",
                    }
                    .into(),
                    columns: (attr_num(node, "COLUMNS", 1.0) as u32).clamp(1, 20),
                    column_gutter_mm: mm(attr_num(node, "COLGAP", 0.0).max(0.0)),
                    background_color: fill,
                    border_color: stroke,
                    border_width_mm: stroke_width_mm,
                    padding_mm: pad_mm,
                    ..Default::default()
                })
            }
            2 => {
                let pfile = node.attribute("PFILE");
                if pfile.is_some() || node.attribute("isInlineImage") == Some("1") {
                    missing_images += 1;
                }
                let img_name = pfile
                    .and_then(|p| p.rsplit(['/', '\\']).next())
                    .map(str::to_string)
                    .or(name);
                CanvasElement::from(ImageElement {
                    id: el_id.clone(),
                    page_id,
                    name: img_name,
                    x,
                    y,
                    width,
                    height,
                    rotation: rot,
                    opacity,
                    z_index: idx as i32,
                    locked,
                    layer_id,
                    nonprinting,
                    group_id: entry.group_id.clone(),
                    src: Default::default(),
                    fit_mode: "fit".into(),
                    border_color: stroke,
                    border_width_mm: stroke_width_mm,
                    ..Default::default()
                })
            }
            5 => CanvasElement::from(ShapeElement {
                id: el_id.clone(),
                page_id,
                name,
                x,
                y,
                width,
                height,
                rotation: rot,
                opacity,
                z_index: idx as i32,
                locked,
                layer_id,
                nonprinting,
                group_id: entry.group_id.clone(),
                shape_kind: "line".into(),
                fill_color: "transparent".into(),
                stroke_color: stroke,
                stroke_width_mm,
                stroke_dash: if attr_num(node, "PLINEART", 1.0) > 1.5 {
                    "dashed"
                } else {
                    "solid"
                }
                .into(),
                ..Default::default()
            }),
            6 if (frame_type == 0 || frame_type == 1)
                && attr_num(node, "CLIPEDIT", 0.0) == 0.0
                && attr_num(node, "RADRECT", 0.0) == 0.0 =>
            {
                CanvasElement::from(ShapeElement {
                    id: el_id.clone(),
                    page_id,
                    name,
                    x,
                    y,
                    width,
                    height,
                    rotation: rot,
                    opacity,
                    z_index: idx as i32,
                    locked,
                    layer_id,
                    nonprinting,
                    group_id: entry.group_id.clone(),
                    shape_kind: if frame_type == 1 {
                        "ellipse"
                    } else {
                        "rectangle"
                    }
                    .into(),
                    fill_color: fill,
                    stroke_color: stroke,
                    stroke_width_mm,
                    stroke_dash: if attr_num(node, "PLINEART", 1.0) > 1.5 {
                        "dashed"
                    } else {
                        "solid"
                    }
                    .into(),
                    ..Default::default()
                })
            }
            6 | 7 => {
                let Some((nodes, closed)) = node.attribute("path").and_then(decode_path_tokens)
                else {
                    skipped += 1;
                    continue;
                };
                CanvasElement::from(VectorPathElement {
                    id: el_id.clone(),
                    page_id,
                    name,
                    x,
                    y,
                    width,
                    height,
                    rotation: rot,
                    opacity,
                    z_index: idx as i32,
                    locked,
                    layer_id,
                    nonprinting,
                    group_id: entry.group_id.clone(),
                    nodes,
                    closed,
                    fill_color: if closed { fill } else { "transparent".into() },
                    stroke_color: stroke,
                    stroke_width_mm,
                    stroke_dash: if attr_num(node, "PLINEART", 1.0) > 1.5 {
                        "dashed"
                    } else {
                        "solid"
                    }
                    .into(),
                    stroke_cap: "butt".into(),
                    stroke_join: "miter".into(),
                    ..Default::default()
                })
            }
            _ => {
                skipped += 1;
                continue;
            }
        };

        let grtyp = attr_num(node, "GRTYP", 0.0) as i32;
        if grtyp != 0 && node.attribute("pattern").is_none() && (grtyp == 6 || grtyp == 7) {
            let gnode = node
                .attribute("GRNAME")
                .and_then(|gname| named_gradients.get(gname).copied())
                .unwrap_or(node);
            let stops: Vec<GradientStop> = gnode
                .children()
                .filter(|c| c.is_element() && c.tag_name().name() == "CSTOP")
                .map(|c| GradientStop {
                    offset: attr_num(c, "RAMP", 0.0),
                    color: resolve_color(
                        c.attribute("NAME"),
                        attr_num(c, "SHADE", 100.0),
                        &mut warn,
                    ),
                })
                .collect();
            if stops.len() >= 2 && w > 0.0 && h > 0.0 {
                let grad = FillGradient {
                    kind: if grtyp == 7 { "radial" } else { "linear" }.into(),
                    start: Point {
                        x: attr_num(node, "GRSTARTX", 0.0) / w,
                        y: attr_num(node, "GRSTARTY", 0.0) / h,
                    },
                    end: Point {
                        x: attr_num(node, "GRENDX", w) / w,
                        y: attr_num(node, "GRENDY", 0.0) / h,
                    },
                    stops,
                };
                if let CanvasElement::Shape(ref mut sh) = element {
                    if sh.shape_kind != "line" {
                        sh.fill_color = grad.stops[0].color.clone();
                        sh.fill_gradient = Some(grad);
                    }
                } else if let CanvasElement::Path(ref mut p) = element {
                    if p.closed {
                        p.fill_color = grad.stops[0].color.clone();
                        p.fill_gradient = Some(grad);
                    }
                }
            }
        }

        let bucket = if entry.is_master {
            &mut masters[entry.target_idx]
        } else {
            &mut pages[entry.target_idx]
        };
        let el_idx = bucket.elements.len();
        if !entry.is_master && ptype == 4 {
            if let Some(item_id) = node.attribute("ItemID") {
                let next = node
                    .attribute("NEXTITEM")
                    .filter(|s| *s != "-1")
                    .map(str::to_string);
                frame_links.insert(
                    item_id.to_string(),
                    (entry.target_idx, entry.is_master, el_idx, next),
                );
            }
        }
        bucket.elements.push(element);
        imported += 1;
    }

    // Connect valid acyclic Scribus frame threads
    let link_snapshot: Vec<(String, usize, usize, String)> = frame_links
        .iter()
        .filter_map(|(k, (b_idx, _, e_idx, next))| {
            next.as_ref()
                .map(|nx| (k.clone(), *b_idx, *e_idx, nx.clone()))
        })
        .collect();
    for (_from_item, from_bucket, from_el, next_item) in link_snapshot {
        if let Some((to_bucket, false, to_el, _)) = frame_links.get(&next_item).cloned() {
            let from_id = pages[from_bucket].elements[from_el].id().to_string();
            let to_id = pages[to_bucket].elements[to_el].id().to_string();
            if from_id == to_id {
                continue;
            }
            let target_empty = matches!(&pages[to_bucket].elements[to_el], CanvasElement::Text(t) if t.text.is_empty());
            if target_empty {
                if let CanvasElement::Text(ref mut ft) = pages[from_bucket].elements[from_el] {
                    ft.next_frame_id = Some(to_id);
                }
                if let CanvasElement::Text(ref mut tt) = pages[to_bucket].elements[to_el] {
                    tt.prev_frame_id = Some(from_id);
                    tt.story_content = None;
                    tt.raw_story_text = None;
                }
            }
        }
    }

    if missing_images > 0 {
        warn(&format!(
            "{missing_images} image frame(s) need relinking. Scribus image files and embedded image data were not loaded."
        ));
    }

    let master_spreads: Vec<MasterSpread> = masters
        .into_iter()
        .map(|m| MasterSpread {
            id: m.master_id,
            name: m.master_name.unwrap_or("Master").to_string(),
            prefix: String::new(),
            pages: vec![m.page],
            elements: m.elements,
            parent_master_id: None,
        })
        .collect();
    let spreads: Vec<Spread> = pages
        .into_iter()
        .enumerate()
        .map(|(i, p)| {
            let master_spread_id = p
                .master_name
                .and_then(|mn| master_by_name.get(mn).copied())
                .map(|m_idx| format!("sla-master-{}", m_idx + 1));
            Spread {
                id: format!("sla-spread-{}", i + 1),
                spread_index: i as i32,
                pages: vec![p.page],
                elements: p.elements.into(),
                master_spread_id,
                detached_master_element_ids: None,
            }
        })
        .collect();

    let mut project = initial_editorial_state();
    let title = doc
        .attribute("TITLE")
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            filename
                .trim_end_matches(".gz")
                .trim_end_matches(".sla")
                .to_string()
        });
    project.settings.title = title;
    project.settings.width_mm = mm(page_width_pt);
    project.settings.height_mm = mm(page_height_pt);
    project.settings.facing_pages = false;
    project.settings.author = doc
        .attribute("AUTHOR")
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    project.settings.bleed_mm = mm(bleed_max_pt);
    project.settings.column_count = 1;
    project.settings.margins.top_mm = mm(attr_num(doc, "BORDERTOP", 0.0).max(0.0));
    project.settings.margins.bottom_mm = mm(attr_num(doc, "BORDERBOTTOM", 0.0).max(0.0));
    project.settings.margins.inside_mm = mm(attr_num(doc, "BORDERLEFT", 0.0).max(0.0));
    project.settings.margins.outside_mm = mm(attr_num(doc, "BORDERRIGHT", 0.0).max(0.0));
    project.settings.baseline_grid.enabled = false;
    if !spreads.is_empty() {
        project.spreads = spreads;
    }
    project.master_spreads = master_spreads;
    project.layers = layers;
    project.active_layer_id = active_layer_id;
    project.paragraph_styles.clear();
    project.active_spread_index = 0;
    project.selected_element_id = None;
    project.selected_element_ids.clear();

    Ok(ScribusImportReport {
        project,
        imported,
        skipped,
        warnings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imports_scribus_page_and_cmyk_shape() {
        let sla = br#"<?xml version="1.0" encoding="UTF-8"?>
<SCRIBUSUTF8NEW Version="1.6.1">
  <DOCUMENT PAGEWIDTH="595.28" PAGEHEIGHT="841.89" TITLE="Zine Sample">
    <COLOR NAME="Ruby" SPACE="CMYK" C="0" M="90" Y="60" K="0"/>
    <LAYERS NUMMER="0" NAME="Content" SICHTBAR="1" DRUCKEN="1" EDIT="1"/>
    <PAGE PAGEXPOS="0" PAGEYPOS="0" NUM="0"/>
    <PAGEOBJECT PTYPE="6" FRTYPE="0" XPOS="50" YPOS="60" WIDTH="200" HEIGHT="100" PCOLOR="Ruby" PCOLOR2="None" PWIDTH="0" LAYER="0" OwnPage="0"/>
  </DOCUMENT>
</SCRIBUSUTF8NEW>"#;
        let report = parse_scribus_document(sla, "sample.sla").unwrap();
        assert_eq!(report.project.settings.title, "Zine Sample");
        assert_eq!(report.imported, 1);
        assert_eq!(report.project.spreads[0].elements.len(), 1);
    }
}
