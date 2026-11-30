use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use recto_core::model::types::{
    CanvasElement, ImageAdjustments, ImageElement, ProjectState, ShapeElement, StrokePattern,
    TableCell, TableElement, TextElement, VectorDecoration,
};
use recto_core::references::{content_of, story_heads};
use recto_core::story::{plain_story, story_frames, story_text};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::project::{
    sha256_hex, validate_project_bytes, LoadedProject, PublishingWorkspace, MAX_EXCHANGE_BYTES,
    MAX_IMAGE_BYTES, MAX_PAGES, MAX_PROJECT_BYTES,
};

const MAX_PLANS: usize = 4;
const PLAN_TTL: Duration = Duration::from_secs(15 * 60);

#[derive(Clone)]
struct StagedPlan {
    id: String,
    source: String,
    revision: String,
    bytes: Vec<u8>,
    expires: Instant,
    inputs: Vec<(String, String)>,
}

#[derive(Default)]
pub struct DraftPlans {
    items: VecDeque<StagedPlan>,
    seq: u64,
}

impl DraftPlans {
    fn next_uuid(&mut self, bytes: &[u8]) -> String {
        self.seq += 1;
        let digest = Sha256::digest([bytes, &self.seq.to_le_bytes()].concat());
        format!(
            "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-4{:x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
            digest[0], digest[1], digest[2], digest[3],
            digest[4], digest[5], digest[6] & 0x0f, digest[7],
            (digest[8] & 0x3f) | 0x80, digest[9],
            digest[10], digest[11], digest[12], digest[13], digest[14], digest[15]
        )
    }

    pub fn stage(
        &mut self,
        project: &LoadedProject,
        draft: &ProjectState,
        inputs: Vec<(String, String)>,
    ) -> Result<Value, String> {
        let bytes = serde_json::to_vec(draft).map_err(|e| e.to_string())?;
        if bytes.len() > MAX_PROJECT_BYTES {
            return Err("The draft exceeds the 32 MiB project size limit.".into());
        }
        let now = Instant::now();
        self.items.retain(|p| p.expires > now);
        while self.items.len() >= MAX_PLANS {
            self.items.pop_front();
        }
        let id = self.next_uuid(&bytes);
        self.items.push_back(StagedPlan {
            id: id.clone(),
            source: project.file.clone(),
            revision: project.revision.clone(),
            bytes,
            expires: now + PLAN_TTL,
            inputs,
        });
        Ok(json!({
            "planId": id,
            "sourceRevision": project.revision,
            "expiresInSeconds": PLAN_TTL.as_secs(),
        }))
    }

    fn current(
        &mut self,
        workspace: &PublishingWorkspace,
        plan_id: &str,
    ) -> Result<StagedPlan, String> {
        let now = Instant::now();
        self.items.retain(|p| p.expires > now);
        let plan = self
            .items
            .iter()
            .find(|p| p.id == plan_id)
            .cloned()
            .ok_or("The preview expired or was already saved. Run the preview again.")?;
        workspace.confirm_revision(&plan.source, &plan.revision)?;
        for (file, rev) in &plan.inputs {
            let (_, cur_rev) =
                workspace.read_bytes(file, Some(&[".xlf", ".xliff"]), MAX_EXCHANGE_BYTES)?;
            if &cur_rev != rev {
                return Err("The translation exchange changed. Run the preview again.".into());
            }
        }
        Ok(plan)
    }

    pub fn preview(
        &mut self,
        workspace: &PublishingWorkspace,
        plan_id: &str,
    ) -> Result<(LoadedProject, Vec<(String, String)>), String> {
        let plan = self.current(workspace, plan_id)?;
        let source = validate_project_bytes(&plan.bytes)?;
        Ok((
            LoadedProject {
                file: plan.source,
                revision: plan.revision,
                source,
            },
            plan.inputs,
        ))
    }

    pub fn save(
        &mut self,
        workspace: &PublishingWorkspace,
        plan_id: &str,
        output: &str,
    ) -> Result<Value, String> {
        let plan = self.current(workspace, plan_id)?;
        let res = workspace.write_new_file(output, Some(".recto"), &plan.bytes)?;
        self.items.retain(|p| p.id != plan_id);
        Ok(res)
    }

    pub fn offer(
        &mut self,
        workspace: &PublishingWorkspace,
        plan_id: &str,
        output: &str,
    ) -> Result<Value, String> {
        let plan = self.current(workspace, plan_id)?;
        let leaf = output.rsplit('/').next().unwrap_or("");
        let valid_name = leaf
            .strip_prefix("recto-proposal-")
            .and_then(|s| s.strip_suffix(".rectoproposal"))
            .is_some_and(|mid| mid.len() == 20 && mid.bytes().all(|b| b.is_ascii_alphanumeric()));
        if !valid_name {
            return Err("Use the proposal filename shown in the desktop review dialog.".into());
        }
        let payload = format!(
            "{{\"format\":\"recto-proposal\",\"version\":1,\"sourceRevision\":\"{}\",\"draft\":{}}}",
            plan.revision,
            std::str::from_utf8(&plan.bytes).map_err(|_| "Draft JSON is invalid UTF-8.")?
        );
        if payload.len() > MAX_PROJECT_BYTES {
            return Err("This proposal exceeds 32 MiB.".into());
        }
        workspace.write_new_file(output, Some(".rectoproposal"), payload.as_bytes())
    }
}

pub fn resolve_story(
    state: &ProjectState,
    frame_id: &str,
) -> Result<(TextElement, Vec<TextElement>), String> {
    let mut by_id: HashMap<&str, &TextElement> = HashMap::new();
    for sp in &state.spreads {
        for el in &sp.elements {
            if let CanvasElement::Text(t) = el {
                by_id.insert(t.id.as_str(), t.as_ref());
            }
        }
    }
    let Some(mut cur) = by_id.get(frame_id).copied() else {
        return Err("Choose a text frame from the publication.".into());
    };
    let mut seen = std::collections::HashSet::new();
    while let Some(ref prev) = cur.prev_frame_id {
        if !seen.insert(cur.id.clone()) {
            return Err("The linked story is circular.".into());
        }
        cur = by_id
            .get(prev.as_str())
            .copied()
            .ok_or("The linked story is incomplete.")?;
    }
    let head = cur.clone();
    let thread: Vec<TextElement> = story_frames(&state.spreads, head.id.as_str())
        .into_iter()
        .cloned()
        .collect();
    Ok((head, thread))
}

pub fn propose_story_change(
    state: &ProjectState,
    frame_id: &str,
    change: &Value,
) -> Result<ProjectState, String> {
    let (head, frames) = resolve_story(state, frame_id)?;
    let locked_layers: std::collections::HashSet<&str> = state
        .layers
        .iter()
        .filter(|l| l.locked)
        .map(|l| l.id.as_str())
        .collect();
    if frames.iter().any(|f| {
        f.generated.is_some()
            || f.locked
            || f.editorial_only.unwrap_or(false)
            || locked_layers.contains(f.layer_id.as_deref().unwrap_or("layer-1"))
    }) {
        return Err("Make the generated story static and unlock its frames before editing.".into());
    }

    let mut draft = state.clone();
    let kind = change
        .get("kind")
        .and_then(Value::as_str)
        .ok_or("Choose a story change kind.")?;
    match kind {
        "replace" => {
            let start = change
                .get("start")
                .and_then(Value::as_u64)
                .ok_or("Specify start offset.")? as usize;
            let end = change
                .get("end")
                .and_then(Value::as_u64)
                .ok_or("Specify end offset.")? as usize;
            let expected = change
                .get("expectedText")
                .and_then(Value::as_str)
                .ok_or("Specify expectedText.")?;
            let replacement = change
                .get("text")
                .and_then(Value::as_str)
                .ok_or("Specify replacement text.")?;
            let mut content = content_of(&head);
            let full = story_text(&content);
            let units: Vec<u16> = full.encode_utf16().collect();
            if start > end || end > units.len() {
                return Err("Choose a valid UTF-16 range inside the story.".into());
            }
            let slice = String::from_utf16(&units[start..end])
                .map_err(|_| "Offsets must not split a surrogate pair.".to_string())?;
            if slice != expected {
                return Err("The story text no longer matches expectedText.".into());
            }
            // Reject edits crossing protected markers (footnote / reference / index)
            let mut off = 0usize;
            for p in &content.paragraphs {
                for r in &p.runs {
                    let r_len = r.text.encode_utf16().count();
                    let r_end = off + r_len;
                    let protected =
                        r.note_id.is_some() || r.reference.is_some() || r.index_id.is_some();
                    if protected && r_end > start && off < end {
                        return Err(
                            "The edit range touches a protected note, cross-reference, or index marker."
                                .into(),
                        );
                    }
                    off = r_end;
                }
                off += 1;
            }
            let prefix = String::from_utf16(&units[..start]).map_err(|_| "Invalid UTF-16.")?;
            let suffix = String::from_utf16(&units[end..]).map_err(|_| "Invalid UTF-16.")?;
            let next_full = format!("{prefix}{replacement}{suffix}");
            content = recto_core::story::edit_story(&content, &next_full);
            for sp in &mut draft.spreads {
                for el in &mut sp.elements {
                    if let CanvasElement::Text(t) = el {
                        if t.id == head.id {
                            t.story_content = Some(content.clone());
                            t.text_content = Some(content.clone());
                            t.raw_story_text = Some(next_full.clone());
                            t.text = next_full.clone();
                        }
                    }
                }
            }
        }
        "tracking" => {
            let delta = change
                .get("deltaPerThousandEm")
                .and_then(Value::as_f64)
                .filter(|d| (-30.0..=30.0).contains(d) && *d != 0.0)
                .ok_or("Specify non-zero tracking deltaPerThousandEm in [-30, 30].")?;
            let frame_ids: std::collections::HashSet<&str> =
                frames.iter().map(|f| f.id.as_str()).collect();
            for sp in &mut draft.spreads {
                for el in &mut sp.elements {
                    if let CanvasElement::Text(t) = el {
                        if frame_ids.contains(t.id.as_str()) {
                            t.letter_spacing_pt += t.font_size_pt * delta / 1000.0;
                        }
                    }
                }
            }
        }
        _ => return Err(format!("Unsupported story change kind “{kind}”.")),
    }
    Ok(draft)
}

fn find_frame_mut<'a>(
    draft: &'a mut ProjectState,
    frame_id: &str,
) -> Result<(usize, &'a mut CanvasElement), String> {
    let locked_layers: std::collections::HashSet<String> = draft
        .layers
        .iter()
        .filter(|l| l.locked)
        .map(|l| l.id.clone())
        .collect();
    for (si, sp) in draft.spreads.iter_mut().enumerate() {
        for el in &mut sp.elements {
            if el.id() == frame_id {
                let (locked, lid) = match el {
                    CanvasElement::Text(e) => {
                        (e.locked, e.layer_id.as_deref().unwrap_or("layer-1"))
                    }
                    CanvasElement::Image(e) => {
                        (e.locked, e.layer_id.as_deref().unwrap_or("layer-1"))
                    }
                    CanvasElement::Shape(e) => {
                        (e.locked, e.layer_id.as_deref().unwrap_or("layer-1"))
                    }
                    CanvasElement::Table(e) => {
                        (e.locked, e.layer_id.as_deref().unwrap_or("layer-1"))
                    }
                    CanvasElement::Path(e) => {
                        (e.locked, e.layer_id.as_deref().unwrap_or("layer-1"))
                    }
                };
                if locked || locked_layers.contains(lid) {
                    return Err("Unlock the frame and its layer first.".into());
                }
                return Ok((si, el));
            }
        }
    }
    Err("Choose an existing publication frame.".into())
}

fn load_placed_image(
    workspace: &PublishingWorkspace,
    rel: &str,
) -> Result<(String, String, u64), String> {
    let (bytes, _) = workspace.read_bytes(
        rel,
        Some(&[".png", ".jpg", ".jpeg", ".webp", ".gif", ".svg"]),
        MAX_IMAGE_BYTES,
    )?;
    let low = rel.to_ascii_lowercase();
    let mime = if low.ends_with(".png") {
        "image/png"
    } else if low.ends_with(".svg") {
        "image/svg+xml"
    } else if low.ends_with(".webp") {
        "image/webp"
    } else if low.ends_with(".gif") {
        "image/gif"
    } else {
        "image/jpeg"
    };
    let b64 = encode_base64(&bytes);
    let data_url = format!("data:{mime};base64,{b64}");
    let name = rel.rsplit('/').next().unwrap_or(rel).to_string();
    Ok((data_url, name, bytes.len() as u64))
}

fn encode_base64(input: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(T[((n >> 18) & 63) as usize] as char);
        out.push(T[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            T[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            T[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

pub fn propose_document_changes(
    workspace: &PublishingWorkspace,
    source: &ProjectState,
    changes: &[Value],
) -> Result<(ProjectState, Vec<String>), String> {
    let mut draft = source.clone();
    let mut created_ids = Vec::new();
    let mut id_counter = 0u64;

    for ch in changes {
        let kind = ch
            .get("kind")
            .and_then(Value::as_str)
            .ok_or("Each change requires a kind field.")?;
        match kind {
            "metadata" => {
                let title = ch
                    .get("title")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && s.len() <= 300)
                    .ok_or("Supply a valid metadata title.")?;
                draft.settings.title = title.into();
            }
            "layer" => {
                let lid = ch
                    .get("layerId")
                    .and_then(Value::as_str)
                    .ok_or("Missing layerId.")?;
                let layer = draft
                    .layers
                    .iter_mut()
                    .find(|l| l.id == lid)
                    .ok_or("The selected layer does not exist.")?;
                if let Some(v) = ch.get("visible").and_then(Value::as_bool) {
                    layer.visible = v;
                }
                if let Some(p) = ch.get("printable").and_then(Value::as_bool) {
                    layer.printable = Some(p);
                }
                if let Some(l) = ch.get("locked").and_then(Value::as_bool) {
                    layer.locked = l;
                }
            }
            "edition" => {
                let cid = ch
                    .get("conditionId")
                    .and_then(Value::as_str)
                    .ok_or("Missing conditionId.")?;
                let vis = ch
                    .get("visible")
                    .and_then(Value::as_bool)
                    .ok_or("Missing visible.")?;
                let cond = draft
                    .conditions
                    .as_deref_mut()
                    .unwrap_or(&mut [])
                    .iter_mut()
                    .find(|c| c.id == cid)
                    .ok_or("The selected edition condition does not exist.")?;
                cond.visible = vis;
            }
            "parent" => {
                let sp_num = ch.get("spread").and_then(Value::as_u64).unwrap_or(0) as usize;
                let parent_id = ch
                    .get("parentId")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                if let Some(ref pid) = parent_id {
                    if !draft.master_spreads.iter().any(|m| &m.id == pid) {
                        return Err("Choose an existing parent spread.".into());
                    }
                }
                let sp = draft
                    .spreads
                    .get_mut(sp_num.saturating_sub(1))
                    .ok_or("Choose an existing spread.")?;
                sp.master_spread_id = parent_id;
            }
            "add-text" | "add-shape" | "add-image" | "add-table" => {
                id_counter += 1;
                let page_id = ch
                    .get("pageId")
                    .and_then(Value::as_str)
                    .ok_or("Missing pageId.")?;
                let layer_id = ch
                    .get("layerId")
                    .and_then(Value::as_str)
                    .unwrap_or(draft.active_layer_id.as_str())
                    .to_string();
                if !draft
                    .layers
                    .iter()
                    .any(|l| l.id == layer_id && l.visible && !l.locked)
                {
                    return Err("Choose a visible, unlocked layer.".into());
                }
                let sp = draft
                    .spreads
                    .iter_mut()
                    .find(|s| s.pages.iter().any(|p| p.id == page_id))
                    .ok_or("Choose an existing page.")?;
                let x = ch
                    .get("xMm")
                    .and_then(Value::as_f64)
                    .ok_or("Missing xMm.")?;
                let y = ch
                    .get("yMm")
                    .and_then(Value::as_f64)
                    .ok_or("Missing yMm.")?;
                let w = ch
                    .get("widthMm")
                    .and_then(Value::as_f64)
                    .filter(|v| *v >= 0.1)
                    .ok_or("Invalid widthMm.")?;
                let h = ch
                    .get("heightMm")
                    .and_then(Value::as_f64)
                    .filter(|v| *v >= 0.1)
                    .ok_or("Invalid heightMm.")?;
                let next_z = sp
                    .elements
                    .iter()
                    .map(|e| match e {
                        CanvasElement::Text(x) => x.z_index,
                        CanvasElement::Image(x) => x.z_index,
                        CanvasElement::Shape(x) => x.z_index,
                        CanvasElement::Table(x) => x.z_index,
                        CanvasElement::Path(x) => x.z_index,
                    })
                    .max()
                    .unwrap_or(0)
                    + 1;
                let fid = format!("frame-mcp-{id_counter}");

                let el = match kind {
                    "add-text" => {
                        let txt = ch.get("text").and_then(Value::as_str).unwrap_or("");
                        let sid = ch.get("paragraphStyleId").and_then(Value::as_str);
                        let content = plain_story(txt, sid);
                        CanvasElement::from(TextElement {
                            id: fid.clone(),
                            page_id: page_id.into(),
                            layer_id: Some(layer_id),
                            x,
                            y,
                            width: w,
                            height: h,
                            opacity: 1.0,
                            z_index: next_z,
                            text: txt.into(),
                            story_content: Some(content.clone()),
                            text_content: Some(content),
                            paragraph_style_id: sid.map(str::to_string),
                            font_family: "Times".into(),
                            font_size_pt: ch
                                .get("fontSizePt")
                                .and_then(Value::as_f64)
                                .unwrap_or(11.0),
                            line_height: 1.35,
                            color: "#111111".into(),
                            alignment: "left".into(),
                            columns: 1,
                            column_gutter_mm: 4.0,
                            padding_mm: 2.0,
                            ..Default::default()
                        })
                    }
                    "add-shape" => CanvasElement::from(ShapeElement {
                        id: fid.clone(),
                        page_id: page_id.into(),
                        layer_id: Some(layer_id),
                        x,
                        y,
                        width: w,
                        height: h,
                        opacity: 1.0,
                        z_index: next_z,
                        shape_kind: ch
                            .get("shape")
                            .and_then(Value::as_str)
                            .unwrap_or("rectangle")
                            .into(),
                        fill_color: ch
                            .get("fill")
                            .and_then(Value::as_str)
                            .unwrap_or("#111111")
                            .into(),
                        stroke_color: ch
                            .get("stroke")
                            .and_then(Value::as_str)
                            .unwrap_or("transparent")
                            .into(),
                        stroke_width_mm: ch
                            .get("strokeWidthMm")
                            .and_then(Value::as_f64)
                            .unwrap_or(0.0),
                        stroke_dash: "solid".into(),
                        ..Default::default()
                    }),
                    "add-image" => {
                        let src_path = ch
                            .get("source")
                            .and_then(Value::as_str)
                            .ok_or("Missing image source.")?;
                        let (data_url, name, size) = load_placed_image(workspace, src_path)?;
                        CanvasElement::from(ImageElement {
                            id: fid.clone(),
                            page_id: page_id.into(),
                            layer_id: Some(layer_id),
                            x,
                            y,
                            width: w,
                            height: h,
                            opacity: 1.0,
                            z_index: next_z,
                            src: data_url.into(),
                            name: Some(name),
                            file_size: Some(size),
                            alt_text: ch
                                .get("altText")
                                .and_then(Value::as_str)
                                .map(str::to_string),
                            fit_mode: ch
                                .get("fit")
                                .and_then(Value::as_str)
                                .unwrap_or("fit")
                                .into(),
                            ..Default::default()
                        })
                    }
                    _ => {
                        let rows_val = ch
                            .get("rows")
                            .and_then(Value::as_array)
                            .ok_or("Missing table rows.")?;
                        let cols = rows_val
                            .first()
                            .and_then(Value::as_array)
                            .map_or(0, Vec::len);
                        let cells: Vec<Vec<TableCell>> = rows_val
                            .iter()
                            .map(|r| {
                                r.as_array()
                                    .unwrap_or(&Vec::new())
                                    .iter()
                                    .map(|c| TableCell {
                                        text: c.as_str().unwrap_or("").into(),
                                        row_span: None,
                                        col_span: None,
                                        align: None,
                                        vertical_align: None,
                                        fill_color: None,
                                        text_color: None,
                                        is_header: None,
                                    })
                                    .collect()
                            })
                            .collect();
                        CanvasElement::from(TableElement {
                            id: fid.clone(),
                            page_id: page_id.into(),
                            layer_id: Some(layer_id),
                            x,
                            y,
                            width: w,
                            height: h,
                            opacity: 1.0,
                            z_index: next_z,
                            rows: cells.len() as u32,
                            cols: cols as u32,
                            cells,
                            header_row_count: if ch
                                .get("header")
                                .and_then(Value::as_bool)
                                .unwrap_or(true)
                            {
                                1
                            } else {
                                0
                            },
                            header_fill_color: "#111111".into(),
                            header_text_color: "#FFFFFF".into(),
                            border_color: "#BABABA".into(),
                            border_width_mm: 0.2,
                            cell_padding_mm: 1.0,
                            font_family: "Helvetica".into(),
                            font_size_pt: 10.0,
                            ..Default::default()
                        })
                    }
                };
                sp.elements.push(el);
                created_ids.push(fid);
            }
            "update-frame" => {
                let fid = ch
                    .get("frameId")
                    .and_then(Value::as_str)
                    .ok_or("Missing frameId.")?;
                let (_, el) = find_frame_mut(&mut draft, fid)?;
                let apply_geom = |x: &mut f64,
                                  y: &mut f64,
                                  w: &mut f64,
                                  h: &mut f64,
                                  rot: &mut f64,
                                  op: &mut f64| {
                    if let Some(v) = ch.get("xMm").and_then(Value::as_f64) {
                        *x = v;
                    }
                    if let Some(v) = ch.get("yMm").and_then(Value::as_f64) {
                        *y = v;
                    }
                    if let Some(v) = ch.get("widthMm").and_then(Value::as_f64) {
                        *w = v;
                    }
                    if let Some(v) = ch.get("heightMm").and_then(Value::as_f64) {
                        *h = v;
                    }
                    if let Some(v) = ch.get("rotation").and_then(Value::as_f64) {
                        *rot = v;
                    }
                    if let Some(v) = ch.get("opacity").and_then(Value::as_f64) {
                        *op = v;
                    }
                };
                match el {
                    CanvasElement::Text(e) => apply_geom(
                        &mut e.x,
                        &mut e.y,
                        &mut e.width,
                        &mut e.height,
                        &mut e.rotation,
                        &mut e.opacity,
                    ),
                    CanvasElement::Image(e) => apply_geom(
                        &mut e.x,
                        &mut e.y,
                        &mut e.width,
                        &mut e.height,
                        &mut e.rotation,
                        &mut e.opacity,
                    ),
                    CanvasElement::Shape(e) => apply_geom(
                        &mut e.x,
                        &mut e.y,
                        &mut e.width,
                        &mut e.height,
                        &mut e.rotation,
                        &mut e.opacity,
                    ),
                    CanvasElement::Table(e) => apply_geom(
                        &mut e.x,
                        &mut e.y,
                        &mut e.width,
                        &mut e.height,
                        &mut e.rotation,
                        &mut e.opacity,
                    ),
                    CanvasElement::Path(e) => apply_geom(
                        &mut e.x,
                        &mut e.y,
                        &mut e.width,
                        &mut e.height,
                        &mut e.rotation,
                        &mut e.opacity,
                    ),
                }
            }
            "arrange" => {
                let sp_num = ch.get("spread").and_then(Value::as_u64).unwrap_or(0) as usize;
                let op = ch
                    .get("operation")
                    .and_then(Value::as_str)
                    .ok_or("Missing operation.")?;
                let ids: Vec<String> = ch
                    .get("frameIds")
                    .and_then(Value::as_array)
                    .ok_or("Missing frameIds.")?
                    .iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect();
                let sp = draft
                    .spreads
                    .get_mut(sp_num.saturating_sub(1))
                    .ok_or("Spread does not exist.")?;
                let boxes: Vec<(f64, f64, f64, f64)> = sp
                    .elements
                    .iter()
                    .filter(|e| ids.iter().any(|id| id == e.id()))
                    .map(|e| (e.x(), e.y(), e.width(), e.height()))
                    .collect();
                if boxes.len() < 2 {
                    return Err("Select at least two frames on the spread to arrange.".into());
                }
                let min_x = boxes.iter().map(|b| b.0).fold(f64::INFINITY, f64::min);
                let min_y = boxes.iter().map(|b| b.1).fold(f64::INFINITY, f64::min);
                let max_x = boxes
                    .iter()
                    .map(|b| b.0 + b.2)
                    .fold(f64::NEG_INFINITY, f64::max);
                let max_y = boxes
                    .iter()
                    .map(|b| b.1 + b.3)
                    .fold(f64::NEG_INFINITY, f64::max);
                for el in &mut sp.elements {
                    if !ids.iter().any(|id| id == el.id()) {
                        continue;
                    }
                    let (nx, ny) = match op {
                        "left" => (min_x, el.y()),
                        "center" => ((min_x + max_x - el.width()) / 2.0, el.y()),
                        "right" => (max_x - el.width(), el.y()),
                        "top" => (el.x(), min_y),
                        "middle" => (el.x(), (min_y + max_y - el.height()) / 2.0),
                        "bottom" => (el.x(), max_y - el.height()),
                        _ => (el.x(), el.y()),
                    };
                    match el {
                        CanvasElement::Text(e) => {
                            e.x = nx;
                            e.y = ny;
                        }
                        CanvasElement::Image(e) => {
                            e.x = nx;
                            e.y = ny;
                        }
                        CanvasElement::Shape(e) => {
                            e.x = nx;
                            e.y = ny;
                        }
                        CanvasElement::Table(e) => {
                            e.x = nx;
                            e.y = ny;
                        }
                        CanvasElement::Path(e) => {
                            e.x = nx;
                            e.y = ny;
                        }
                    }
                }
            }
            "relink-image" => {
                let fid = ch
                    .get("frameId")
                    .and_then(Value::as_str)
                    .ok_or("Missing frameId.")?;
                let src_path = ch
                    .get("source")
                    .and_then(Value::as_str)
                    .ok_or("Missing source.")?;
                let (data_url, name, size) = load_placed_image(workspace, src_path)?;
                let (_, el) = find_frame_mut(&mut draft, fid)?;
                let CanvasElement::Image(img) = el else {
                    return Err("Select an image frame.".into());
                };
                img.src = data_url.into();
                img.name = Some(name);
                img.file_size = Some(size);
            }
            "image-adjustments" => {
                let fid = ch
                    .get("frameId")
                    .and_then(Value::as_str)
                    .ok_or("Missing frameId.")?;
                let (_, el) = find_frame_mut(&mut draft, fid)?;
                let CanvasElement::Image(img) = el else {
                    return Err("Select a raster image frame.".into());
                };
                if let Some(adj_val) = ch.get("adjustments") {
                    if adj_val.is_null() {
                        img.adjustments = None;
                    } else {
                        let parsed: ImageAdjustments =
                            serde_json::from_value(adj_val.clone()).map_err(|e| e.to_string())?;
                        img.adjustments = Some(parsed);
                    }
                }
            }
            "vector-decoration" => {
                let fid = ch
                    .get("frameId")
                    .and_then(Value::as_str)
                    .ok_or("Missing frameId.")?;
                let (_, el) = find_frame_mut(&mut draft, fid)?;
                let dec: Option<VectorDecoration> = ch
                    .get("decoration")
                    .and_then(|v| (!v.is_null()).then(|| serde_json::from_value(v.clone())))
                    .transpose()
                    .map_err(|e| e.to_string())?;
                let pat: Option<StrokePattern> = ch
                    .get("pattern")
                    .and_then(|v| (!v.is_null()).then(|| serde_json::from_value(v.clone())))
                    .transpose()
                    .map_err(|e| e.to_string())?;
                match el {
                    CanvasElement::Shape(s) => {
                        if ch.get("decoration").is_some() {
                            s.decoration = dec;
                        }
                        if ch.get("pattern").is_some() {
                            s.stroke_pattern = pat;
                        }
                    }
                    CanvasElement::Path(p) => {
                        if ch.get("decoration").is_some() {
                            p.decoration = dec;
                        }
                        if ch.get("pattern").is_some() {
                            p.stroke_pattern = pat;
                        }
                    }
                    _ => return Err("Choose a vector shape or path.".into()),
                }
            }
            "table-cell" => {
                let fid = ch
                    .get("frameId")
                    .and_then(Value::as_str)
                    .ok_or("Missing frameId.")?;
                let r = ch.get("row").and_then(Value::as_u64).unwrap_or(0) as usize;
                let c = ch.get("column").and_then(Value::as_u64).unwrap_or(0) as usize;
                let txt = ch.get("text").and_then(Value::as_str).unwrap_or("");
                let (_, el) = find_frame_mut(&mut draft, fid)?;
                let CanvasElement::Table(tbl) = el else {
                    return Err("Select a table frame.".into());
                };
                let cell = tbl
                    .cells
                    .get_mut(r.saturating_sub(1))
                    .and_then(|row| row.get_mut(c.saturating_sub(1)))
                    .ok_or("Choose an existing 1-based table cell.")?;
                cell.text = txt.into();
            }
            "view" => {
                if let Some(v) = ch.get("showGuides").and_then(Value::as_bool) {
                    draft.show_guides = v;
                }
                if let Some(v) = ch.get("showBleed").and_then(Value::as_bool) {
                    draft.show_bleed = v;
                }
                if let Some(v) = ch.get("showBaselineGrid").and_then(Value::as_bool) {
                    draft.show_baseline_grid = v;
                }
                if let Some(v) = ch.get("snapToGuides").and_then(Value::as_bool) {
                    draft.snap_to_guides = v;
                }
                if let Some(v) = ch.get("showReadingOrder").and_then(Value::as_bool) {
                    draft.show_reading_order = Some(v);
                }
                if let Some(v) = ch.get("showSlugBanner").and_then(Value::as_bool) {
                    draft.show_slug_banner = Some(v);
                }
            }
            other => {
                return Err(format!("Unsupported layout change kind “{other}”."));
            }
        }
    }

    let pages: usize = draft.spreads.iter().map(|s| s.pages.len()).sum();
    if pages > MAX_PAGES {
        return Err("The edited publication would exceed 500 pages.".into());
    }
    let json_before = serde_json::to_vec(source).map_err(|e| e.to_string())?;
    let json_after = serde_json::to_vec(&draft).map_err(|e| e.to_string())?;
    if sha256_hex(&json_before) == sha256_hex(&json_after) {
        return Err("These settings leave the publication unchanged.".into());
    }
    let validated = validate_project_bytes(&json_after)?;
    let _ = story_heads(&validated);
    Ok((validated, created_ids))
}
