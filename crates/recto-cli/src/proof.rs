use std::collections::{BTreeSet, HashMap};
use std::io::Cursor;
use std::sync::Arc;

use hayro::hayro_interpret::font::GlyphRun;
use hayro::hayro_interpret::hayro_cmap::BfString;
use hayro::hayro_interpret::{
    interpret_page, BlendMode, ClipPath, Context, Device, DrawMode, DrawProps, Image,
    ImageDrawProps, InterpreterCache, InterpreterSettings, SoftMask, TransformExt,
};
use hayro::hayro_syntax::object::Array;
use hayro::hayro_syntax::object::Dict;
use hayro::hayro_syntax::object::Name;
use hayro::hayro_syntax::Pdf;
use hayro::kurbo::{BezPath, Rect};
use image::{ImageFormat, Rgba, RgbaImage};
use recto_core::model::types::ProjectState;
use recto_export::pdf_export::{export_document_to_pdf_bytes, PdfExportOptions};
use recto_export::pdf_flatten::render_pdf_page_rgba;
use recto_layout::fonts::FontManager;
use serde_json::{json, Value};

use crate::project::sha256_hex;

#[derive(Debug, Clone)]
pub struct ProofImage {
    pub width: u32,
    pub height: u32,
    pub width_pt: f64,
    pub height_pt: f64,
    pub dpi: f64,
    pub rgba: Vec<u8>,
    pub png: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct VisualDiffResult {
    pub comparable: bool,
    pub changed_pixels: usize,
    pub changed_bounds: Option<[f64; 4]>,
    pub png: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct ScannedPage {
    pub text: String,
    pub digest: String,
    pub char_count: usize,
}

#[derive(Debug, Clone)]
pub struct GlyphBox {
    pub ch: String,
    pub box_norm: [f64; 4], // [left, top, right, bottom] 0..1
}

pub fn encode_png(w: u32, h: u32, rgba: &[u8]) -> Result<Vec<u8>, String> {
    let img = RgbaImage::from_raw(w, h, rgba.to_vec())
        .ok_or_else(|| "Invalid RGBA dimensions for PNG encoding.".to_string())?;
    let mut out = Vec::new();
    img.write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
        .map_err(|e| format!("PNG encoding failed: {e}"))?;
    Ok(out)
}

pub fn render_pdf_page_scaled(
    pdf_bytes: &[u8],
    page_num_1based: usize,
    max_edge: u32,
) -> Result<ProofImage, String> {
    if page_num_1based == 0 {
        return Err("Page numbers start at 1.".into());
    }
    let pdf = Pdf::new(Arc::new(pdf_bytes.to_vec()))
        .map_err(|e| format!("Failed to parse PDF: {e:?}"))?;
    let page = pdf.pages().get(page_num_1based - 1).ok_or_else(|| {
        format!(
            "Page {page_num_1based} is outside this {}-page PDF.",
            pdf.pages().len()
        )
    })?;
    let (w_pt, h_pt) = page.render_dimensions();
    let max_dim = f64::from(w_pt.max(h_pt)).max(1.0);
    let scale = (f64::from(max_edge.clamp(64, 3600)) / max_dim).clamp(0.1, 8.0) as f32;
    let (w, h, rgba) = render_pdf_page_rgba(pdf_bytes.to_vec(), page_num_1based - 1, scale)?;
    let png = encode_png(w, h, &rgba)?;
    Ok(ProofImage {
        width: w,
        height: h,
        width_pt: f64::from(w_pt),
        height_pt: f64::from(h_pt),
        dpi: f64::from(scale) * 72.0,
        rgba,
        png,
    })
}

pub fn render_pdf_region(
    pdf_bytes: &[u8],
    page_num_1based: usize,
    bounds: [f64; 4], // [left, top, right, bottom] normalized 0..1
    max_edge: u32,
) -> Result<ProofImage, String> {
    if page_num_1based == 0 {
        return Err("Page numbers start at 1.".into());
    }
    let [l, t, r, b] = [
        bounds[0].clamp(0.0, 1.0),
        bounds[1].clamp(0.0, 1.0),
        bounds[2].clamp(0.0, 1.0),
        bounds[3].clamp(0.0, 1.0),
    ];
    if r <= l || b <= t {
        return Err("Region bounds must have positive width and height.".into());
    }
    let pdf = Pdf::new(Arc::new(pdf_bytes.to_vec()))
        .map_err(|e| format!("Failed to parse PDF: {e:?}"))?;
    let page = pdf
        .pages()
        .get(page_num_1based - 1)
        .ok_or_else(|| format!("Page {page_num_1based} is out of bounds."))?;
    let (w_pt, h_pt) = page.render_dimensions();
    let rw_pt = f64::from(w_pt) * (r - l);
    let rh_pt = f64::from(h_pt) * (b - t);
    let region_max = rw_pt.max(rh_pt).max(1.0);
    let scale = (f64::from(max_edge.clamp(64, 2400)) / region_max).clamp(0.5, 6.0) as f32;
    let (fw, fh, full_rgba) = render_pdf_page_rgba(pdf_bytes.to_vec(), page_num_1based - 1, scale)?;

    let x0 = ((l * f64::from(fw)).floor() as u32).min(fw.saturating_sub(1));
    let y0 = ((t * f64::from(fh)).floor() as u32).min(fh.saturating_sub(1));
    let x1 = ((r * f64::from(fw)).ceil() as u32).clamp(x0 + 1, fw);
    let y1 = ((b * f64::from(fh)).ceil() as u32).clamp(y0 + 1, fh);
    let cw = x1 - x0;
    let ch = y1 - y0;

    let mut cropped = Vec::with_capacity((cw * ch * 4) as usize);
    for row in y0..y1 {
        let start = ((row * fw + x0) * 4) as usize;
        let end = ((row * fw + x1) * 4) as usize;
        cropped.extend_from_slice(&full_rgba[start..end]);
    }
    let png = encode_png(cw, ch, &cropped)?;
    Ok(ProofImage {
        width: cw,
        height: ch,
        width_pt: rw_pt,
        height_pt: rh_pt,
        dpi: f64::from(scale) * 72.0,
        rgba: cropped,
        png,
    })
}

pub fn visual_diff(before: &ProofImage, after: &ProofImage) -> Result<VisualDiffResult, String> {
    if before.width != after.width || before.height != after.height {
        return Ok(VisualDiffResult {
            comparable: false,
            changed_pixels: 0,
            changed_bounds: None,
            png: after.png.clone(),
        });
    }
    let mut out = after.rgba.clone();
    let mut changed = 0usize;
    let mut min_x = u32::MAX;
    let mut min_y = u32::MAX;
    let mut max_x = 0u32;
    let mut max_y = 0u32;

    for y in 0..after.height {
        for x in 0..after.width {
            let off = ((y * after.width + x) * 4) as usize;
            let dr = (i16::from(before.rgba[off]) - i16::from(after.rgba[off])).abs();
            let dg = (i16::from(before.rgba[off + 1]) - i16::from(after.rgba[off + 1])).abs();
            let db = (i16::from(before.rgba[off + 2]) - i16::from(after.rgba[off + 2])).abs();
            if dr + dg + db > 12 {
                changed += 1;
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x + 1);
                max_y = max_y.max(y + 1);
                // Highlight changed pixel cleanly in amber/magenta
                out[off] = 225;
                out[off + 1] = ((u16::from(after.rgba[off + 1])) / 3) as u8;
                out[off + 2] = 60;
                out[off + 3] = 255;
            }
        }
    }
    let bounds = (changed > 0).then(|| {
        [
            f64::from(min_x) / f64::from(after.width),
            f64::from(min_y) / f64::from(after.height),
            f64::from(max_x) / f64::from(after.width),
            f64::from(max_y) / f64::from(after.height),
        ]
    });
    let png = encode_png(after.width, after.height, &out)?;
    Ok(VisualDiffResult {
        comparable: true,
        changed_pixels: changed,
        changed_bounds: bounds,
        png,
    })
}

struct TextCollector {
    w_pt: f64,
    h_pt: f64,
    glyphs: Vec<GlyphBox>,
}

impl Device<'_> for TextCollector {
    fn draw_path(&mut self, _: &BezPath, _: DrawProps<'_>, _: &DrawMode) {}
    fn push_clip_path(&mut self, _: &ClipPath) {}
    fn push_transparency_group(&mut self, _: f32, _: Option<SoftMask<'_>>, _: BlendMode) {}
    fn draw_image(&mut self, _: Image<'_, '_>, _: ImageDrawProps<'_>) {}
    fn pop_clip(&mut self) {}
    fn pop_transparency_group(&mut self) {}

    fn draw_glyph_run(&mut self, glyph_run: &GlyphRun<'_, '_>, _: DrawProps<'_>, _: &DrawMode) {
        for g in glyph_run.glyphs() {
            let Some(uni) = g.as_unicode() else {
                continue;
            };
            let s = match uni {
                BfString::Char(c) => c.to_string(),
                BfString::String(st) => st,
            };
            if s.is_empty() {
                continue;
            }
            let c = g.transform().as_coeffs();
            let gx = c[4];
            let gy = c[5];
            let scale_x = c[0].hypot(c[1]).max(6.0);
            let scale_y = c[2].hypot(c[3]).max(8.0);
            let left = (gx / self.w_pt).clamp(0.0, 1.0);
            let right = ((gx + scale_x * 0.6) / self.w_pt).clamp(left, 1.0);
            let top = ((gy - scale_y * 0.85) / self.h_pt).clamp(0.0, 1.0);
            let bottom = ((gy + scale_y * 0.25) / self.h_pt).clamp(top, 1.0);
            self.glyphs.push(GlyphBox {
                ch: s,
                box_norm: [left, top, right, bottom],
            });
        }
    }
}

pub fn extract_page_glyphs(pdf: &Pdf, page_idx: usize) -> Result<Vec<GlyphBox>, String> {
    let page = pdf
        .pages()
        .get(page_idx)
        .ok_or_else(|| format!("Page {} does not exist.", page_idx + 1))?;
    let (w_pt, h_pt) = page.render_dimensions();
    let transform = page.initial_transform(true).to_kurbo();
    let target = Rect::new(0.0, 0.0, f64::from(w_pt), f64::from(h_pt));
    let cache = InterpreterCache::new();
    let mut ctx = Context::new(
        transform,
        target,
        &cache,
        page.xref(),
        InterpreterSettings::default(),
    );
    let mut collector = TextCollector {
        w_pt: f64::from(w_pt).max(1.0),
        h_pt: f64::from(h_pt).max(1.0),
        glyphs: Vec::new(),
    };
    interpret_page(page, &mut ctx, &mut collector);
    Ok(collector.glyphs)
}

pub fn scan_pdf_pages(
    pdf_bytes: &[u8],
    indices: Option<&[usize]>,
) -> Result<Vec<ScannedPage>, String> {
    let pdf = Pdf::new(Arc::new(pdf_bytes.to_vec()))
        .map_err(|e| format!("Failed to parse PDF: {e:?}"))?;
    let total = pdf.pages().len();
    let idxs: Vec<usize> = match indices {
        Some(list) => list.to_vec(),
        None => (0..total).collect(),
    };
    let mut out = Vec::with_capacity(idxs.len());
    for i in idxs {
        let glyphs = extract_page_glyphs(&pdf, i)?;
        let text: String = glyphs.iter().map(|g| g.ch.as_str()).collect();
        let norm: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let digest = sha256_hex(norm.as_bytes());
        out.push(ScannedPage {
            char_count: norm.chars().count(),
            text: norm,
            digest,
        });
    }
    Ok(out)
}

pub fn locate_pdf_text(
    pdf_bytes: &[u8],
    quote: &str,
    match_case: bool,
    start_page: usize,
    page_limit: usize,
) -> Result<(Value, Option<Vec<u8>>), String> {
    let pdf = Pdf::new(Arc::new(pdf_bytes.to_vec()))
        .map_err(|e| format!("Failed to parse PDF: {e:?}"))?;
    let total = pdf.pages().len();
    if total > 500 || start_page == 0 || start_page > total {
        return Err("Choose a page within a PDF of up to 500 pages.".into());
    }
    let needle = if match_case {
        quote.to_string()
    } else {
        quote.to_ascii_lowercase()
    };
    let end_page = (start_page - 1 + page_limit).min(total);
    let mut matches = Vec::new();
    let mut first_highlight: Option<(usize, Vec<[f64; 4]>)> = None;

    for p_idx in (start_page - 1)..end_page {
        let glyphs = extract_page_glyphs(&pdf, p_idx)?;
        if glyphs.is_empty() {
            continue;
        }
        let mut hay = String::new();
        let mut char_to_glyph = Vec::new();
        for (gi, g) in glyphs.iter().enumerate() {
            let chunk = if match_case {
                g.ch.clone()
            } else {
                g.ch.to_ascii_lowercase()
            };
            for ch in chunk.chars() {
                hay.push(ch);
                char_to_glyph.push(gi);
            }
        }
        let mut search_from = 0usize;
        let mut page_boxes = Vec::new();
        while let Some(pos) = hay[search_from..].find(&needle) {
            let byte_start = search_from + pos;
            let byte_end = byte_start + needle.len();
            let c_start = hay[..byte_start].chars().count();
            let c_end = c_start + needle.chars().count();
            if let (Some(&gs), Some(&ge)) = (
                char_to_glyph.get(c_start),
                char_to_glyph.get(c_end.saturating_sub(1)),
            ) {
                let mut l = 1.0f64;
                let mut t = 1.0f64;
                let mut r = 0.0f64;
                let mut b = 0.0f64;
                for gb in &glyphs[gs..=ge] {
                    l = l.min(gb.box_norm[0]);
                    t = t.min(gb.box_norm[1]);
                    r = r.max(gb.box_norm[2]);
                    b = b.max(gb.box_norm[3]);
                }
                page_boxes.push([l, t, r, b]);
            }
            search_from = byte_end;
            if page_boxes.len() >= 10 {
                break;
            }
        }
        if !page_boxes.is_empty() {
            if first_highlight.is_none() {
                first_highlight = Some((p_idx, page_boxes.clone()));
            }
            matches.push(json!({
                "page": p_idx + 1,
                "count": page_boxes.len(),
                "boxes": page_boxes.iter().map(|[l, t, r, b]| json!({
                    "left": l, "top": t, "right": r, "bottom": b
                })).collect::<Vec<_>>(),
            }));
            if matches.len() >= 30 {
                break;
            }
        }
    }

    let preview_png = if let Some((p_idx, boxes)) = first_highlight {
        let mut img_res = render_pdf_page_scaled(pdf_bytes, p_idx + 1, 960)?;
        if let Some(mut rgba_img) = RgbaImage::from_raw(
            img_res.width,
            img_res.height,
            std::mem::take(&mut img_res.rgba),
        ) {
            for [l, t, r, b] in boxes {
                let x0 = ((l * f64::from(img_res.width)).floor() as u32).min(img_res.width);
                let y0 = ((t * f64::from(img_res.height)).floor() as u32).min(img_res.height);
                let x1 = ((r * f64::from(img_res.width)).ceil() as u32).min(img_res.width);
                let y1 = ((b * f64::from(img_res.height)).ceil() as u32).min(img_res.height);
                for py in y0..y1 {
                    for px in x0..x1 {
                        let p = rgba_img.get_pixel_mut(px, py);
                        p.0[0] = ((u16::from(p.0[0]) * 7 + 255 * 3) / 10) as u8;
                        p.0[1] = ((u16::from(p.0[1]) * 7 + 161 * 3) / 10) as u8;
                        p.0[2] = ((u16::from(p.0[2]) * 7) / 10) as u8;
                        *p = Rgba(p.0);
                    }
                }
            }
            let mut buf = Vec::new();
            rgba_img
                .write_to(&mut Cursor::new(&mut buf), ImageFormat::Png)
                .map_err(|e| e.to_string())?;
            Some(buf)
        } else {
            None
        }
    } else {
        None
    };

    Ok((
        json!({
            "query": quote,
            "matchCase": match_case,
            "pageCount": total,
            "matches": matches,
        }),
        preview_png,
    ))
}

pub fn inspect_delivery_pdf(
    pdf_bytes: &[u8],
    offset: usize,
    limit: usize,
) -> Result<Value, String> {
    let raw_txt = String::from_utf8_lossy(pdf_bytes);
    let header_ver = raw_txt
        .lines()
        .next()
        .unwrap_or("%PDF-1.6")
        .trim()
        .to_string();
    let marked = raw_txt.contains("/StructTreeRoot") && raw_txt.contains("/MarkInfo");
    let has_output_intent = raw_txt.contains("/OutputIntents");
    let pdf = Pdf::new(Arc::new(pdf_bytes.to_vec()))
        .map_err(|e| format!("Failed to parse PDF: {e:?}"))?;
    let total = pdf.pages().len();

    let mut font_names = BTreeSet::new();
    let mut pages_out = Vec::new();
    let mut findings = Vec::new();

    for (idx, page) in pdf.pages().iter().enumerate() {
        let mb = page.media_box();
        let cb = page.crop_box();
        let raw = page.raw();
        let has_trim = raw.get::<Array<'_>>(b"TrimBox").is_some();
        let has_bleed = raw.get::<Array<'_>>(b"BleedBox").is_some();
        if !has_trim {
            findings.push(json!({
                "severity": "warning",
                "page": idx + 1,
                "message": "Page is missing a /TrimBox."
            }));
        }
        let _res: Option<Dict<'_>> = raw.get::<Dict<'_>>(b"Resources");
        let fonts_dict = &page.resources().fonts;
        for fname in fonts_dict.keys() {
            let label = fonts_dict
                .get::<Dict<'_>>(fname.as_ref())
                .and_then(|d| d.get::<Name<'_>>(b"BaseFont"))
                .map(|n| n.as_str().to_string())
                .unwrap_or_else(|| fname.as_str().to_string());
            font_names.insert(label);
        }
        if idx >= offset && pages_out.len() < limit {
            pages_out.push(json!({
                "page": idx + 1,
                "mediaBoxPt": [mb.x0, mb.y0, mb.x1, mb.y1],
                "cropBoxPt": [cb.x0, cb.y0, cb.x1, cb.y1],
                "hasTrimBox": has_trim,
                "hasBleedBox": has_bleed,
            }));
        }
    }

    let fonts_vec: Vec<String> = font_names.into_iter().collect();
    Ok(json!({
        "header": header_ver,
        "pageCount": total,
        "tagged": marked,
        "hasOutputIntent": has_output_intent,
        "pages": pages_out,
        "nextOffset": (offset + pages_out.len() < total).then_some(offset + pages_out.len()),
        "fonts": fonts_vec.iter().take(50).collect::<Vec<_>>(),
        "fontCount": fonts_vec.len(),
        "findings": findings.iter().take(50).collect::<Vec<_>>(),
        "findingCount": findings.len(),
    }))
}

pub fn render_publication_proof(
    state: &ProjectState,
    spread_or_page: Result<usize /* 1-based spread */, usize /* 1-based page */>,
    max_edge: u32,
) -> Result<(ProofImage, usize, Vec<u32>, Vec<String>), String> {
    let fonts = FontManager::with_system_fonts();
    fonts.restore_fonts(state.embedded_fonts.as_deref().unwrap_or(&[]));

    let (spread_idx, target_pages): (usize, Vec<u32>) = match spread_or_page {
        Ok(sp_num) => {
            let idx = sp_num.saturating_sub(1);
            let sp = state
                .spreads
                .get(idx)
                .ok_or("The requested spread is missing from this layout.")?;
            (idx, sp.pages.iter().map(|p| p.page_number).collect())
        }
        Err(pg_num) => {
            let idx = state
                .spreads
                .iter()
                .position(|s| s.pages.iter().any(|p| p.page_number == pg_num as u32))
                .ok_or("The requested page is missing from this layout.")?;
            (idx, vec![pg_num as u32])
        }
    };

    let pdf_res = export_document_to_pdf_bytes(
        state,
        &PdfExportOptions {
            spread_range: Some(vec![spread_idx]),
            visual_proof: true,
            overprint_black: false,
            ..Default::default()
        },
        &fonts,
    )?;
    let sp = &state.spreads[spread_idx];
    let local_idx = match spread_or_page {
        Ok(_) => 1usize,
        Err(pg) => sp
            .pages
            .iter()
            .position(|p| p.page_number == pg as u32)
            .map_or(1, |i| i + 1),
    };
    let proof = render_pdf_page_scaled(&pdf_res.bytes, local_idx, max_edge)?;
    Ok((proof, spread_idx + 1, target_pages, pdf_res.warnings))
}

pub fn match_proof_pages(before: &[ScannedPage], after: &[ScannedPage]) -> Vec<Value> {
    let mut after_map: HashMap<&str, Vec<usize>> = HashMap::new();
    for (idx, p) in after.iter().enumerate() {
        after_map.entry(p.digest.as_str()).or_default().push(idx);
    }
    let mut rows = Vec::new();
    let mut matched_after = vec![false; after.len()];
    for (bi, bp) in before.iter().enumerate() {
        let candidate = after_map
            .get(bp.digest.as_str())
            .and_then(|list| (list.len() == 1).then(|| list[0]));
        if let Some(ai) = candidate {
            matched_after[ai] = true;
            rows.push(json!({
                "status": if ai == bi { "matched" } else { "moved" },
                "before": bi + 1,
                "after": ai + 1,
                "charCount": bp.char_count,
                "excerpt": bp.text.chars().take(120).collect::<String>(),
            }));
        } else {
            rows.push(json!({
                "status": "unmatched",
                "before": bi + 1,
                "after": null,
                "charCount": bp.char_count,
                "excerpt": bp.text.chars().take(120).collect::<String>(),
            }));
        }
    }
    for (ai, used) in matched_after.into_iter().enumerate() {
        if !used {
            rows.push(json!({
                "status": "added-or-uncertain",
                "before": null,
                "after": ai + 1,
            }));
        }
    }
    rows
}
