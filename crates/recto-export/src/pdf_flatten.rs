use std::sync::Arc;

use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_syntax::Pdf;
use hayro::{render, PixmapSettings, RenderCache, RenderSettings};
use recto_core::model::types::{CanvasElement, ProjectState};
use recto_layout::color::{convert_rgb_to_cmyk_icc, encode_rgba_png, render_svg_to_rgba};

const PT_PER_MM: f64 = 72.0 / 25.4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PixelRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl PixelRect {
    pub fn intersects(self, other: PixelRect) -> bool {
        self.x < other.x + other.width
            && self.x + self.width > other.x
            && self.y < other.y + other.height
            && self.y + self.height > other.y
    }
}

/// Non-overlapping scanline rectangle union so even-odd clipping stays exact on overlaps.
pub fn flatten_regions(rects: &[PixelRect]) -> Vec<PixelRect> {
    if rects.is_empty() {
        return Vec::new();
    }
    let mut ys: Vec<i32> = rects.iter().flat_map(|r| [r.y, r.y + r.height]).collect();
    ys.sort_unstable();
    ys.dedup();
    let mut out = Vec::new();
    for win in ys.windows(2) {
        let (y0, y1) = (win[0], win[1]);
        if y1 <= y0 {
            continue;
        }
        let mut ranges: Vec<(i32, i32)> = rects
            .iter()
            .filter(|r| r.y < y1 && r.y + r.height > y0)
            .map(|r| (r.x, r.x + r.width))
            .collect();
        ranges.sort_by_key(|r| r.0);
        let mut cur: Option<(i32, i32)> = None;
        for (a, b) in ranges {
            match cur {
                None => cur = Some((a, b)),
                Some((l, r)) if a <= r => cur = Some((l, r.max(b))),
                Some((l, r)) => {
                    if r > l {
                        out.push(PixelRect {
                            x: l,
                            y: y0,
                            width: r - l,
                            height: y1 - y0,
                        });
                    }
                    cur = Some((a, b));
                }
            }
        }
        if let Some((l, r)) = cur {
            if r > l {
                out.push(PixelRect {
                    x: l,
                    y: y0,
                    width: r - l,
                    height: y1 - y0,
                });
            }
        }
    }
    out
}

pub fn element_pixel_bounds(el: &CanvasElement, origin_mm: f64, mm_scale: f64) -> PixelRect {
    let (x, y, w, h, rot, stroke, is_text) = match el {
        CanvasElement::Text(e) => (
            e.x,
            e.y,
            e.width,
            e.height,
            e.rotation,
            e.border_width_mm,
            true,
        ),
        CanvasElement::Image(e) => (
            e.x,
            e.y,
            e.width,
            e.height,
            e.rotation,
            e.border_width_mm,
            false,
        ),
        CanvasElement::Shape(e) => (
            e.x,
            e.y,
            e.width,
            e.height,
            e.rotation,
            e.stroke_width_mm,
            false,
        ),
        CanvasElement::Table(e) => (
            e.x,
            e.y,
            e.width,
            e.height,
            e.rotation,
            e.border_width_mm,
            false,
        ),
        CanvasElement::Path(e) => (
            e.x,
            e.y,
            e.width,
            e.height,
            e.rotation,
            e.stroke_width_mm,
            false,
        ),
    };
    let rad = rot.to_radians();
    let c = rad.cos().abs();
    let s = rad.sin().abs();
    let extra = if is_text { 1.2 } else { 0.3 } + stroke.max(0.0) * 2.0;

    if let CanvasElement::Path(p) = el {
        if !p.nodes.is_empty() {
            let cos = rad.cos();
            let sin = rad.sin();
            let mut min_x = f64::INFINITY;
            let mut max_x = f64::NEG_INFINITY;
            let mut min_y = f64::INFINITY;
            let mut max_y = f64::NEG_INFINITY;
            for node in &p.nodes {
                for off in [
                    (0.0, 0.0),
                    node.handle_in
                        .as_ref()
                        .map_or((0.0, 0.0), |pt| (pt.x, pt.y)),
                    node.handle_out
                        .as_ref()
                        .map_or((0.0, 0.0), |pt| (pt.x, pt.y)),
                ] {
                    let px = node.x + off.0 - w / 2.0;
                    let py = node.y + off.1 - h / 2.0;
                    let wx = (origin_mm + x + w / 2.0 + px * cos - py * sin) * mm_scale;
                    let wy = (origin_mm + y + h / 2.0 + px * sin + py * cos) * mm_scale;
                    min_x = min_x.min(wx);
                    max_x = max_x.max(wx);
                    min_y = min_y.min(wy);
                    max_y = max_y.max(wy);
                }
            }
            let x0 = (min_x - extra * mm_scale).floor() as i32;
            let y0 = (min_y - extra * mm_scale).floor() as i32;
            let x1 = (max_x + extra * mm_scale).ceil() as i32;
            let y1 = (max_y + extra * mm_scale).ceil() as i32;
            return PixelRect {
                x: x0,
                y: y0,
                width: (x1 - x0).max(1),
                height: (y1 - y0).max(1),
            };
        }
    }

    let bw = (w * c + h * s + 2.0 * extra) * mm_scale;
    let bh = (w * s + h * c + 2.0 * extra) * mm_scale;
    let cx = (origin_mm + x + w / 2.0) * mm_scale;
    let cy = (origin_mm + y + h / 2.0) * mm_scale;
    PixelRect {
        x: (cx - bw / 2.0).floor() as i32,
        y: (cy - bh / 2.0).floor() as i32,
        width: bw.ceil() as i32 + 1,
        height: bh.ceil() as i32 + 1,
    }
}

pub fn render_pdf_page_rgba(
    pdf_bytes: Vec<u8>,
    page_index: usize,
    scale: f32,
) -> Result<(u32, u32, Vec<u8>), String> {
    let pdf = Pdf::new(Arc::new(pdf_bytes))
        .map_err(|e| format!("Failed to parse PDF for rasterization: {e:?}"))?;
    let page = pdf
        .pages()
        .get(page_index)
        .ok_or_else(|| format!("Page index {page_index} out of bounds"))?;
    Ok(render_loaded_page_rgba(page, scale))
}

fn render_loaded_page_rgba(
    page: &hayro::hayro_syntax::page::Page,
    scale: f32,
) -> (u32, u32, Vec<u8>) {
    let cache = RenderCache::new();
    let pixmap = render(
        page,
        &cache,
        &InterpreterSettings::default(),
        &RenderSettings::default(),
        &PixmapSettings {
            x_scale: scale,
            y_scale: scale,
            bg_color: hayro::vello_cpu::color::palette::css::WHITE,
        },
    );
    let w = u32::from(pixmap.width());
    let h = u32::from(pixmap.height());
    let data = pixmap.data();
    let mut raw = Vec::with_capacity(data.len() * 4);
    for px in data {
        if px.a == 255 || px.a == 0 {
            raw.extend_from_slice(&[px.r, px.g, px.b, px.a]);
        } else {
            let a = u16::from(px.a);
            let half = a / 2;
            let r = ((u16::from(px.r) * 255 + half) / a).min(255) as u8;
            let g = ((u16::from(px.g) * 255 + half) / a).min(255) as u8;
            let b = ((u16::from(px.b) * 255 + half) / a).min(255) as u8;
            raw.extend_from_slice(&[r, g, b, px.a]);
        }
    }
    (w, h, raw)
}

/// Visits each PDF page once, supplying a bounded raster and its original physical size.
pub fn visit_pdf_page_previews(
    bytes: Vec<u8>,
    page_limit: usize,
    visit: impl FnMut(usize, [f64; 2], u32, u32, &[u8]) -> Result<(), String>,
) -> Result<(), String> {
    visit_pdf_page_previews_at_scale(bytes, page_limit, 2.0, visit)
}

pub fn visit_pdf_page_previews_at_scale(
    bytes: Vec<u8>,
    page_limit: usize,
    preferred_scale: f32,
    mut visit: impl FnMut(usize, [f64; 2], u32, u32, &[u8]) -> Result<(), String>,
) -> Result<(), String> {
    visit_pdf_page_previews_owned(
        bytes,
        page_limit,
        preferred_scale,
        |index, size, width, height, rgba| visit(index, size, width, height, &rgba),
    )
}

/// Transfers each rendered raster to callers that retain it after the visit.
pub fn visit_pdf_page_previews_owned(
    bytes: Vec<u8>,
    page_limit: usize,
    preferred_scale: f32,
    mut visit: impl FnMut(usize, [f64; 2], u32, u32, Vec<u8>) -> Result<(), String>,
) -> Result<(), String> {
    let pdf =
        Pdf::new(Arc::new(bytes)).map_err(|error| format!("Failed to read PDF: {error:?}"))?;
    if pdf.pages().is_empty() || pdf.pages().len() > page_limit {
        return Err(format!("Choose a PDF with 1–{page_limit} pages."));
    }
    for (index, page) in pdf.pages().iter().enumerate() {
        let (width_pt, height_pt) = page.render_dimensions();
        if width_pt <= 0.0 || height_pt <= 0.0 || !width_pt.is_finite() || !height_pt.is_finite() {
            return Err(format!("Invalid dimensions for PDF page {}.", index + 1));
        }
        let scale = (2048.0 / width_pt.max(height_pt)).min(preferred_scale.clamp(0.5, 4.0));
        let (width, height, rgba) = render_loaded_page_rgba(page, scale);
        visit(
            index,
            [
                f64::from(width_pt) / PT_PER_MM,
                f64::from(height_pt) / PT_PER_MM,
            ],
            width,
            height,
            rgba,
        )?;
    }
    Ok(())
}

pub fn render_pdf_page_png(
    pdf_bytes: Vec<u8>,
    page_index: usize,
    scale: f32,
) -> Result<Vec<u8>, String> {
    let (w, h, rgba) = render_pdf_page_rgba(pdf_bytes, page_index, scale)?;
    encode_rgba_png(w, h, &rgba)
}

pub fn count_pdf_pages(pdf_bytes: Vec<u8>) -> Result<usize, String> {
    let pdf = Pdf::new(Arc::new(pdf_bytes)).map_err(|e| format!("Failed to parse PDF: {e:?}"))?;
    Ok(pdf.pages().len())
}

pub fn element_needs_flattening(el: &CanvasElement) -> bool {
    let (opacity, blend_mode) = match el {
        CanvasElement::Text(e) => (e.opacity, e.blend_mode.as_deref()),
        CanvasElement::Image(e) => {
            let non_jpeg = e.equation.is_some()
                || !(e.src.starts_with("data:image/jpeg") || e.src.starts_with("data:image/jpg"));
            if non_jpeg {
                return true;
            }
            (e.opacity, e.blend_mode.as_deref())
        }
        CanvasElement::Shape(e) => (e.opacity, e.blend_mode.as_deref()),
        CanvasElement::Table(e) => (e.opacity, e.blend_mode.as_deref()),
        CanvasElement::Path(e) => (e.opacity, e.blend_mode.as_deref()),
    };
    opacity < 1.0 || blend_mode.is_some_and(|bm| bm != "normal")
}

pub fn plan_page_flatten_regions(
    elements: &[&CanvasElement],
    page_w_pt: f64,
    page_h_pt: f64,
    origin_mm: f64,
    dpi: f64,
) -> Result<Vec<PixelRect>, String> {
    if !(150.0..=600.0).contains(&dpi) {
        return Err("Flattening resolution must be between 150 and 600 dpi.".into());
    }
    let scale = dpi / 72.0;
    let mm_scale = dpi / 25.4;
    let px_w = (page_w_pt * scale).ceil() as i32;
    let px_h = (page_h_pt * scale).ceil() as i32;

    if elements.iter().any(|el| match el {
        CanvasElement::Text(e) => e.shadow.is_some(),
        CanvasElement::Image(e) => e.shadow.is_some(),
        CanvasElement::Shape(e) => e.shadow.is_some(),
        CanvasElement::Table(e) => e.shadow.is_some(),
        CanvasElement::Path(e) => e.shadow.is_some(),
    }) {
        return Err(
            "Supply pre-rendered shadow artwork before flattening. This PDF exporter does not reproduce object shadows."
                .into(),
        );
    }

    let mut rects = Vec::new();
    for el in elements {
        if !element_needs_flattening(el) {
            continue;
        }
        if let CanvasElement::Table(t) = el {
            if t.row_sizing.as_deref() != Some("content") {
                return Err(
                    "Choose content-sized rows before flattening a transparent table.".into(),
                );
            }
        }
        let b = element_pixel_bounds(el, origin_mm, mm_scale);
        let x0 = b.x.max(0);
        let y0 = b.y.max(0);
        let x1 = (b.x + b.width).min(px_w);
        let y1 = (b.y + b.height).min(px_h);
        if x1 > x0 && y1 > y0 {
            rects.push(PixelRect {
                x: x0,
                y: y0,
                width: x1 - x0,
                height: y1 - y0,
            });
        }
    }

    let regions = if rects.len() > 500 {
        vec![PixelRect {
            x: 0,
            y: 0,
            width: px_w,
            height: px_h,
        }]
    } else {
        flatten_regions(&rects)
    };

    for el in elements {
        let has_spot = match el {
            CanvasElement::Text(e) => e.spot_color.is_some(),
            CanvasElement::Image(e) => e.spot_color.is_some(),
            CanvasElement::Shape(e) => e.spot_color.is_some(),
            CanvasElement::Table(e) => e.spot_color.is_some(),
            CanvasElement::Path(e) => e.spot_color.is_some(),
        };
        if has_spot {
            let b = element_pixel_bounds(el, origin_mm, mm_scale);
            if regions.iter().any(|r| r.intersects(b)) {
                return Err(
                    "A transparency region intersects a spot ink. Use live transparency or have the printer flatten this spot-colour interaction."
                        .into(),
                );
            }
        }
    }

    let _ = PT_PER_MM;
    let _ = render_svg_to_rgba;
    let _ = std::marker::PhantomData::<ProjectState>;
    Ok(regions)
}

pub struct FlattenedTileCmyk {
    pub rect: PixelRect,
    pub cmyk_bytes: Vec<u8>,
}

pub fn rasterize_flatten_tiles(
    pdf_bytes: Vec<u8>,
    page_index: usize,
    regions: &[PixelRect],
    dpi: f64,
    icc_profile: &[u8],
    intent: &str,
    preserve_pure_black: bool,
) -> Result<Vec<FlattenedTileCmyk>, String> {
    if regions.is_empty() {
        return Ok(Vec::new());
    }
    let scale = (dpi / 72.0) as f32;
    let (full_w, full_h, rgba) = render_pdf_page_rgba(pdf_bytes, page_index, scale)?;
    let mut tiles = Vec::new();
    let mut total_pixels = 0usize;

    for region in regions {
        let mut y = 0;
        while y < region.height {
            let h = (region.height - y).min(1024);
            let mut x = 0;
            while x < region.width {
                let w = (region.width - x).min(1024);
                let rx = region.x + x;
                let ry = region.y + y;
                let wu = w as usize;
                let hu = h as usize;
                total_pixels += wu * hu;
                if total_pixels > 250_000_000 || tiles.len() >= 4096 {
                    return Err(
                        "This flattening job exceeds 250 million pixels or 4,096 tiles.".into(),
                    );
                }

                let mut rgb = Vec::with_capacity(wu * hu * 3);
                for row in 0..hu {
                    let sy = (ry as usize + row).min(full_h.saturating_sub(1) as usize);
                    for col in 0..wu {
                        let sx = (rx as usize + col).min(full_w.saturating_sub(1) as usize);
                        let off = (sy * full_w as usize + sx) * 4;
                        let a = u16::from(rgba[off + 3]);
                        for ch in 0..3 {
                            let val = 255 - ((255 - u16::from(rgba[off + ch])) * a + 127) / 255;
                            rgb.push(val as u8);
                        }
                    }
                }
                let cmyk_bytes =
                    convert_rgb_to_cmyk_icc(icc_profile, &rgb, intent, preserve_pure_black)?;
                tiles.push(FlattenedTileCmyk {
                    rect: PixelRect {
                        x: rx,
                        y: ry,
                        width: w,
                        height: h,
                    },
                    cmyk_bytes,
                });
                x += 1024;
            }
            y += 1024;
        }
    }
    Ok(tiles)
}
