use std::collections::HashMap;

use image::GenericImageView;
use recto_core::model::types::{
    CanvasElement, ImageElement, Layer, ProjectState, ShapeElement, Spread, TableElement,
    TextElement, VectorPathElement,
};
use recto_export::pdf_export::{export_document_to_pdf_from_spreads, PdfExportOptions};
use recto_export::pdf_flatten::visit_pdf_page_previews_owned;
use recto_layout::color::{encode_rgba_png, render_svg_to_rgba};
use recto_layout::fonts::{decode_base64, FontManager};
use recto_layout::story_layout::{layout_story_paragraphs, StoryLayoutOptions};
use skrifa::outline::{DrawSettings, OutlinePen};
use skrifa::raw::TableProvider;
use skrifa::{FontRef, MetadataProvider};
use tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, Stroke, Transform};

const PT_TO_MM: f64 = 25.4 / 72.0;

#[derive(Debug, Clone, Copy)]
pub struct SpreadGeometry {
    pub spread_width_mm: f64,
    pub spread_height_mm: f64,
    pub pasteboard_margin_mm: f64,
    pub bleed_mm: f64,
}

impl SpreadGeometry {
    pub fn for_spread(state: &ProjectState, spread: &Spread) -> Self {
        let pages = spread.pages.len().max(1) as f64;
        Self {
            spread_width_mm: state.settings.width_mm * pages,
            spread_height_mm: state.settings.height_mm,
            pasteboard_margin_mm: 18.0,
            bleed_mm: state.settings.bleed_mm.max(0.0),
        }
    }

    pub fn total_width_mm(&self) -> f64 {
        self.spread_width_mm + self.pasteboard_margin_mm * 2.0
    }

    pub fn total_height_mm(&self) -> f64 {
        self.spread_height_mm + self.pasteboard_margin_mm * 2.0
    }
}

pub(crate) fn page_offset_mm(spread: &Spread, page_width_mm: f64, page_id: &str) -> f64 {
    spread
        .pages
        .iter()
        .position(|page| page.id == page_id)
        .unwrap_or(0) as f64
        * page_width_mm
}

pub(crate) fn element_layer_id(element: &CanvasElement) -> Option<&str> {
    match element {
        CanvasElement::Text(item) => item.layer_id.as_deref(),
        CanvasElement::Image(item) => item.layer_id.as_deref(),
        CanvasElement::Shape(item) => item.layer_id.as_deref(),
        CanvasElement::Table(item) => item.layer_id.as_deref(),
        CanvasElement::Path(item) => item.layer_id.as_deref(),
    }
}

pub(crate) fn element_z_index(element: &CanvasElement) -> i32 {
    match element {
        CanvasElement::Text(item) => item.z_index,
        CanvasElement::Image(item) => item.z_index,
        CanvasElement::Shape(item) => item.z_index,
        CanvasElement::Table(item) => item.z_index,
        CanvasElement::Path(item) => item.z_index,
    }
}

pub(crate) fn text_wrap(
    element: &CanvasElement,
) -> Option<&recto_core::model::types::TextWrapSettings> {
    match element {
        CanvasElement::Text(frame) => frame.text_wrap.as_ref(),
        CanvasElement::Image(frame) => frame.text_wrap.as_ref(),
        CanvasElement::Shape(frame) => frame.text_wrap.as_ref(),
        CanvasElement::Table(frame) => frame.text_wrap.as_ref(),
        CanvasElement::Path(frame) => frame.text_wrap.as_ref(),
    }
}

pub(crate) fn has_text_wrap(element: &CanvasElement) -> bool {
    text_wrap(element).is_some_and(|wrap| wrap.mode != "none")
}

pub(crate) fn element_is_visible(element: &CanvasElement, layers: &[Layer]) -> bool {
    element_layer_id(element).is_none_or(|id| {
        layers
            .iter()
            .find(|layer| layer.id == id)
            .is_none_or(|layer| layer.visible)
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum FrameLock {
    Unlocked,
    Editorial,
    Full,
}

impl FrameLock {
    pub(crate) fn of(element: &CanvasElement) -> Self {
        let (locked, editorial) = match element {
            CanvasElement::Text(frame) => (frame.locked, frame.editorial_locked),
            CanvasElement::Image(frame) => (frame.locked, frame.editorial_locked),
            CanvasElement::Shape(frame) => (frame.locked, frame.editorial_locked),
            CanvasElement::Table(frame) => (frame.locked, frame.editorial_locked),
            CanvasElement::Path(frame) => (frame.locked, frame.editorial_locked),
        };
        if locked {
            Self::Full
        } else if editorial == Some(true) {
            Self::Editorial
        } else {
            Self::Unlocked
        }
    }

    pub(crate) fn apply(self, element: &mut CanvasElement) {
        let (locked, editorial) = match element {
            CanvasElement::Text(frame) => (&mut frame.locked, &mut frame.editorial_locked),
            CanvasElement::Image(frame) => (&mut frame.locked, &mut frame.editorial_locked),
            CanvasElement::Shape(frame) => (&mut frame.locked, &mut frame.editorial_locked),
            CanvasElement::Table(frame) => (&mut frame.locked, &mut frame.editorial_locked),
            CanvasElement::Path(frame) => (&mut frame.locked, &mut frame.editorial_locked),
        };
        *locked = self == Self::Full;
        *editorial = (self == Self::Editorial).then_some(true);
    }
}

pub(crate) fn element_is_selectable(element: &CanvasElement, layers: &[Layer]) -> bool {
    FrameLock::of(element) != FrameLock::Full
        && element_layer_id(element).is_none_or(|id| {
            layers
                .iter()
                .find(|layer| layer.id == id)
                .is_none_or(|layer| layer.visible && !layer.locked)
        })
}

pub(crate) fn element_layout_editable(element: &CanvasElement, layers: &[Layer]) -> bool {
    FrameLock::of(element) == FrameLock::Unlocked && element_is_selectable(element, layers)
}

pub fn parse_hex_rgba(hex: &str, opacity: f64) -> Option<Color> {
    let trimmed = hex.trim().trim_start_matches('#');
    if trimmed.eq_ignore_ascii_case("transparent") || trimmed.eq_ignore_ascii_case("none") {
        return None;
    }
    let alpha = (opacity.clamp(0.0, 1.0) * 255.0).round() as u8;
    if let Some([c, m, y, k]) = recto_layout::color::explicit_cmyk(trimmed) {
        let display = |ink: f64| ((1.0 - ink / 100.0) * (1.0 - k / 100.0) * 255.0).round() as u8;
        return Some(Color::from_rgba8(display(c), display(m), display(y), alpha));
    }
    if !trimmed.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let (r, g, b, a) = match trimmed.len() {
        3 => {
            let r = u8::from_str_radix(&trimmed[0..1], 16).ok()? * 17;
            let g = u8::from_str_radix(&trimmed[1..2], 16).ok()? * 17;
            let b = u8::from_str_radix(&trimmed[2..3], 16).ok()? * 17;
            (r, g, b, alpha)
        }
        6 => {
            let r = u8::from_str_radix(&trimmed[0..2], 16).ok()?;
            let g = u8::from_str_radix(&trimmed[2..4], 16).ok()?;
            let b = u8::from_str_radix(&trimmed[4..6], 16).ok()?;
            (r, g, b, alpha)
        }
        8 => {
            let r = u8::from_str_radix(&trimmed[0..2], 16).ok()?;
            let g = u8::from_str_radix(&trimmed[2..4], 16).ok()?;
            let b = u8::from_str_radix(&trimmed[4..6], 16).ok()?;
            let aa =
                ((u8::from_str_radix(&trimmed[6..8], 16).ok()? as f64) * opacity).round() as u8;
            (r, g, b, aa)
        }
        _ => return None,
    };
    Some(Color::from_rgba8(r, g, b, a))
}

struct TinyPen {
    pb: PathBuilder,
    ox: f32,
    oy: f32,
}

impl OutlinePen for TinyPen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.pb.move_to(self.ox + x, self.oy - y);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.pb.line_to(self.ox + x, self.oy - y);
    }
    fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
        self.pb
            .quad_to(self.ox + cx0, self.oy - cy0, self.ox + x, self.oy - y);
    }
    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        self.pb.cubic_to(
            self.ox + cx0,
            self.oy - cy0,
            self.ox + cx1,
            self.oy - cy1,
            self.ox + x,
            self.oy - y,
        );
    }
    fn close(&mut self) {
        self.pb.close();
    }
}

fn fill_rect(pixmap: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, color: Color) {
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    if let Some(rect) = tiny_skia::Rect::from_xywh(x, y, w, h) {
        let mut paint = Paint::default();
        paint.set_color(color);
        paint.anti_alias = true;
        pixmap.fill_rect(rect, &paint, Transform::identity(), None);
    }
}

fn stroke_rect(pixmap: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, width: f32, color: Color) {
    if w <= 0.0 || h <= 0.0 || width <= 0.0 {
        return;
    }
    if let Some(rect) = tiny_skia::Rect::from_xywh(x, y, w, h) {
        let path = PathBuilder::from_rect(rect);
        let mut paint = Paint::default();
        paint.set_color(color);
        paint.anti_alias = true;
        let stroke = Stroke {
            width,
            ..Default::default()
        };
        pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }
}

fn draw_shape(pixmap: &mut Pixmap, sh: &ShapeElement, ox: f64, oy: f64, px_per_mm: f64) {
    let x = ((ox + sh.x) * px_per_mm) as f32;
    let y = ((oy + sh.y) * px_per_mm) as f32;
    let w = (sh.width.max(0.5) * px_per_mm) as f32;
    let h = (sh.height.max(0.5) * px_per_mm) as f32;

    let mut pb = PathBuilder::new();
    match sh.shape_kind.as_str() {
        "ellipse" | "circle" => {
            if let Some(r) = tiny_skia::Rect::from_xywh(x, y, w, h) {
                pb.push_oval(r);
            }
        }
        "line" => {
            pb.move_to(x, y + h * 0.5);
            pb.line_to(x + w, y + h * 0.5);
        }
        _ => {
            if let Some(r) = tiny_skia::Rect::from_xywh(x, y, w, h) {
                pb.push_rect(r);
            }
        }
    }
    let Some(path) = pb.finish() else {
        return;
    };

    if sh.shape_kind != "line" {
        if let Some(fill) = parse_hex_rgba(&sh.fill_color, sh.opacity) {
            let mut paint = Paint::default();
            paint.set_color(fill);
            paint.anti_alias = true;
            pixmap.fill_path(
                &path,
                &paint,
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
    }
    if sh.stroke_width_mm > 0.0 {
        if let Some(sc) = parse_hex_rgba(&sh.stroke_color, sh.opacity) {
            let mut paint = Paint::default();
            paint.set_color(sc);
            paint.anti_alias = true;
            let stroke = Stroke {
                width: (sh.stroke_width_mm * px_per_mm) as f32,
                ..Default::default()
            };
            pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
        }
    }
}

fn draw_vector_path(pixmap: &mut Pixmap, vp: &VectorPathElement, ox: f64, oy: f64, px_per_mm: f64) {
    if vp.nodes.is_empty() {
        return;
    }
    let mut pb = PathBuilder::new();
    let px = |x: f64| ((ox + vp.x + x) * px_per_mm) as f32;
    let py = |y: f64| ((oy + vp.y + y) * px_per_mm) as f32;
    let first = &vp.nodes[0];
    pb.move_to(px(first.x), py(first.y));
    for win in vp.nodes.windows(2) {
        let a = &win[0];
        let b = &win[1];
        let c1 = a
            .handle_out
            .as_ref()
            .map(|p| (p.x, p.y))
            .unwrap_or((a.x, a.y));
        let c2 = b
            .handle_in
            .as_ref()
            .map(|p| (p.x, p.y))
            .unwrap_or((b.x, b.y));
        pb.cubic_to(px(c1.0), py(c1.1), px(c2.0), py(c2.1), px(b.x), py(b.y));
    }
    if vp.closed && vp.nodes.len() > 1 {
        let a = &vp.nodes[vp.nodes.len() - 1];
        let b = &vp.nodes[0];
        let c1 = a
            .handle_out
            .as_ref()
            .map(|p| (p.x, p.y))
            .unwrap_or((a.x, a.y));
        let c2 = b
            .handle_in
            .as_ref()
            .map(|p| (p.x, p.y))
            .unwrap_or((b.x, b.y));
        pb.cubic_to(px(c1.0), py(c1.1), px(c2.0), py(c2.1), px(b.x), py(b.y));
        pb.close();
    }
    let Some(path) = pb.finish() else {
        return;
    };
    if let Some(fill) = parse_hex_rgba(&vp.fill_color, vp.opacity) {
        let mut paint = Paint::default();
        paint.set_color(fill);
        paint.anti_alias = true;
        pixmap.fill_path(
            &path,
            &paint,
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    }
    if vp.stroke_width_mm > 0.0 {
        if let Some(sc) = parse_hex_rgba(&vp.stroke_color, vp.opacity) {
            let mut paint = Paint::default();
            paint.set_color(sc);
            paint.anti_alias = true;
            let stroke = Stroke {
                width: (vp.stroke_width_mm * px_per_mm) as f32,
                ..Default::default()
            };
            pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
        }
    }
}

fn percent_decode_bytes(input: &str) -> Vec<u8> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(v) = u8::from_str_radix(hex, 16) {
                    out.push(v);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

pub(crate) fn looks_like_svg(bytes: &[u8]) -> bool {
    let head = bytes[..bytes.len().min(512)].trim_ascii_start();
    head.starts_with(b"<svg")
        || (head.starts_with(b"<?xml") && head.windows(4).any(|part| part == b"<svg"))
}

pub fn decode_image_source_rgba(
    src: &str,
    target_w_px: Option<u32>,
    target_h_px: Option<u32>,
) -> Option<(u32, u32, Vec<u8>)> {
    decode_image_rgba(src, target_w_px, target_h_px, None)
}

pub(crate) fn decode_canvas_image_rgba(
    src: &str,
    raster_preview_limit: u32,
    svg_size: Option<(u32, u32)>,
) -> Option<(u32, u32, Vec<u8>)> {
    let (width, height) = svg_size.unzip();
    decode_image_rgba(src, width, height, Some(raster_preview_limit))
}

fn decode_image_rgba(
    src: &str,
    target_w_px: Option<u32>,
    target_h_px: Option<u32>,
    raster_preview_limit: Option<u32>,
) -> Option<(u32, u32, Vec<u8>)> {
    let trimmed = src.trim();
    if trimmed.is_empty() {
        return None;
    }

    let (is_svg, bytes): (bool, Vec<u8>) = if trimmed.starts_with("data:") {
        let (meta, payload) = trimmed.split_once(',')?;
        let meta_low = meta.to_ascii_lowercase();
        let bytes = if meta_low.contains(";base64") {
            decode_base64(payload).ok()?
        } else {
            percent_decode_bytes(payload)
        };
        (
            meta_low.contains("image/svg") || looks_like_svg(&bytes),
            bytes,
        )
    } else if looks_like_svg(trimmed.as_bytes()) {
        (true, trimmed.as_bytes().to_vec())
    } else {
        let path_str = if let Some(rest) = trimmed.strip_prefix("file:///") {
            if cfg!(windows) {
                rest.to_string()
            } else {
                format!("/{rest}")
            }
        } else if let Some(rest) = trimmed.strip_prefix("file://") {
            rest.to_string()
        } else {
            trimmed.to_string()
        };
        let path = std::path::Path::new(&path_str);
        if !path.is_file() {
            return None;
        }
        let bytes = std::fs::read(path).ok()?;
        let ext_svg = path
            .extension()
            .and_then(|s| s.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("svg"));
        (ext_svg || looks_like_svg(&bytes), bytes)
    };

    if is_svg {
        let svg = std::str::from_utf8(&bytes).ok()?;
        return render_svg_to_rgba(svg, target_w_px, target_h_px).ok();
    }

    let img = image::load_from_memory(&bytes).ok()?;
    drop(bytes);
    let (iw, ih) = img.dimensions();
    if iw == 0 || ih == 0 {
        return None;
    }
    if let Some(limit) = raster_preview_limit {
        let image = downsample_raster_preview(img, limit.max(1));
        return Some((image.width(), image.height(), image.into_rgba8().into_raw()));
    }
    if let (Some(w), Some(h)) = (target_w_px, target_h_px) {
        let resized = img.resize_exact(w.max(1), h.max(1), image::imageops::FilterType::Triangle);
        Some((w.max(1), h.max(1), resized.to_rgba8().into_raw()))
    } else {
        Some((iw, ih, img.to_rgba8().into_raw()))
    }
}

fn downsample_raster_preview(img: image::DynamicImage, limit: u32) -> image::DynamicImage {
    let (width, height) = img.dimensions();
    let longest = width.max(height);
    if longest <= limit {
        return img;
    }

    // Whole source pixels form exact blocks at this scale. Integer averaging
    // avoids the intermediate raster needed by the separable triangle filter.
    let factor = longest / limit;
    if factor > 1
        && longest.is_multiple_of(limit)
        && width.is_multiple_of(factor)
        && height.is_multiple_of(factor)
        && (!img.color().has_alpha()
            || img
                .as_rgba8()
                .is_some_and(|rgba| rgba.pixels().all(|pixel| pixel.0[3] == 255)))
    {
        img.thumbnail_exact(width / factor, height / factor)
    } else {
        img.resize(limit, limit, image::imageops::FilterType::Triangle)
    }
}

#[cfg(test)]
#[test]
fn raster_preview_averages_aligned_opaque_pixels_and_filters_alpha() {
    let opaque = image::RgbaImage::from_fn(8, 4, |x, y| {
        let v = if (x + y).is_multiple_of(2) { 0 } else { 255 };
        image::Rgba([v, v, v, 255])
    });
    let preview = downsample_raster_preview(opaque.clone().into(), 2).into_rgba8();
    assert_eq!(preview.dimensions(), (2, 1));
    assert!(preview
        .pixels()
        .all(|pixel| pixel.0 == [128, 128, 128, 255]));

    let mut transparent = opaque;
    transparent.get_pixel_mut(0, 0).0[3] = 0;
    let transparent = image::DynamicImage::from(transparent);
    let expected = transparent.resize(2, 2, image::imageops::FilterType::Triangle);
    assert_eq!(downsample_raster_preview(transparent, 2), expected);
}

fn draw_image_element(pixmap: &mut Pixmap, im: &ImageElement, ox: f64, oy: f64, px_per_mm: f64) {
    let src = im.src.as_ref();
    let border_color = im.border_color.as_str();
    let border_width_mm = im.border_width_mm;
    let ex = im.x;
    let ey = im.y;
    let ew = im.width;
    let eh = im.height;
    let opacity = im.opacity;
    let x = ((ox + ex) * px_per_mm) as f32;
    let y = ((oy + ey) * px_per_mm) as f32;
    let w = (ew.max(0.5) * px_per_mm).round().max(1.0) as u32;
    let h = (eh.max(0.5) * px_per_mm).round().max(1.0) as u32;

    if let Some((rw, rh, rgba)) = decode_image_source_rgba(src, Some(w), Some(h)) {
        blit_rgba(pixmap, x, y, rw, rh, &rgba);
    } else {
        fill_rect(
            pixmap,
            x,
            y,
            w as f32,
            h as f32,
            Color::from_rgba8(226, 232, 240, (opacity * 255.0) as u8),
        );
    }

    if border_width_mm > 0.0 {
        if let Some(bc) = parse_hex_rgba(border_color, opacity) {
            stroke_rect(
                pixmap,
                x,
                y,
                w as f32,
                h as f32,
                (border_width_mm * px_per_mm) as f32,
                bc,
            );
        }
    }
}

fn blit_rgba(pixmap: &mut Pixmap, dx: f32, dy: f32, w: u32, h: u32, rgba: &[u8]) {
    let Some(sub) = tiny_skia::PixmapRef::from_bytes(rgba, w, h) else {
        return;
    };
    let mut pre = Pixmap::new(w, h).unwrap();
    for (dst, src) in pre
        .data_mut()
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(sub.data().as_chunks::<4>().0)
    {
        let a = u16::from(src[3]);
        dst[0] = ((u16::from(src[0]) * a) / 255) as u8;
        dst[1] = ((u16::from(src[1]) * a) / 255) as u8;
        dst[2] = ((u16::from(src[2]) * a) / 255) as u8;
        dst[3] = src[3];
    }
    pixmap.draw_pixmap(
        dx.round() as i32,
        dy.round() as i32,
        pre.as_ref(),
        &tiny_skia::PixmapPaint::default(),
        Transform::identity(),
        None,
    );
}

fn draw_table(pixmap: &mut Pixmap, tbl: &TableElement, ox: f64, oy: f64, px_per_mm: f64) {
    let rows = tbl.rows.max(1) as usize;
    let cols = tbl.cols.max(1) as usize;
    let tx = (ox + tbl.x) * px_per_mm;
    let ty = (oy + tbl.y) * px_per_mm;
    let tw = tbl.width.max(4.0) * px_per_mm;
    let th = tbl.height.max(4.0) * px_per_mm;
    let rh = th / rows as f64;
    let cw = tw / cols as f64;

    for r in 0..rows {
        let is_hdr = r < tbl.header_row_count as usize;
        for c in 0..cols {
            let cell = tbl.cells.get(r).and_then(|row| row.get(c));
            let fill_hex = cell.and_then(|cl| cl.fill_color.as_deref()).or(if is_hdr {
                Some(tbl.header_fill_color.as_str())
            } else {
                None
            });
            if let Some(hex) = fill_hex {
                if let Some(col) = parse_hex_rgba(hex, tbl.opacity) {
                    fill_rect(
                        pixmap,
                        (tx + c as f64 * cw) as f32,
                        (ty + r as f64 * rh) as f32,
                        cw as f32,
                        rh as f32,
                        col,
                    );
                }
            }
            let border = parse_hex_rgba(&tbl.border_color, tbl.opacity)
                .unwrap_or_else(|| Color::from_rgba8(148, 163, 184, 255));
            stroke_rect(
                pixmap,
                (tx + c as f64 * cw) as f32,
                (ty + r as f64 * rh) as f32,
                cw as f32,
                rh as f32,
                (tbl.border_width_mm.max(0.2) * px_per_mm) as f32,
                border,
            );
        }
    }
}

fn draw_text_element(
    pixmap: &mut Pixmap,
    state: &ProjectState,
    t: &TextElement,
    fonts: &FontManager,
    ox: f64,
    oy: f64,
    px_per_mm: f64,
) {
    if let Some(bg) = parse_hex_rgba(&t.background_color, t.opacity) {
        fill_rect(
            pixmap,
            ((ox + t.x) * px_per_mm) as f32,
            ((oy + t.y) * px_per_mm) as f32,
            (t.width * px_per_mm) as f32,
            (t.height * px_per_mm) as f32,
            bg,
        );
    }

    let content = recto_core::references::content_of(t);
    let char_styles = state.character_styles.as_deref().unwrap_or(&[]);
    let opts = StoryLayoutOptions {
        baseline_grid: state
            .settings
            .baseline_grid
            .enabled
            .then_some(&state.settings.baseline_grid),
        ..Default::default()
    };
    let comp = layout_story_paragraphs(
        &content.paragraphs,
        t,
        &state.paragraph_styles,
        char_styles,
        fonts,
        0.0,
        &opts,
    );

    for line in &comp.lines {
        for seg in &line.segments {
            let base_y_px = ((oy + t.y + line.y + line.height * 0.72 + seg.baseline_offset_mm)
                * px_per_mm) as f32;
            let color = parse_hex_rgba(&seg.style.color, t.opacity)
                .unwrap_or_else(|| Color::from_rgba8(24, 24, 27, 255));
            let font_opt = if seg.style.bold {
                fonts
                    .get_font(&format!("{} bold", seg.style.font_family))
                    .or_else(|| fonts.get_font(&seg.style.font_family))
            } else if seg.style.italic {
                fonts
                    .get_font(&format!("{} italic", seg.style.font_family))
                    .or_else(|| fonts.get_font(&seg.style.font_family))
            } else {
                fonts.get_font(&seg.style.font_family)
            };
            let seg_x_px = ((ox + t.x + seg.x) * px_per_mm) as f32;
            let font_px = (seg.style.font_size_pt * PT_TO_MM * px_per_mm) as f32;

            if let Some(loaded) = font_opt {
                if let Ok(font_ref) = FontRef::new(&loaded.sfnt_bytes) {
                    let cmap = font_ref.charmap();
                    let scale_px = skrifa::instance::Size::new(font_px.max(2.0));
                    let glyphs = font_ref.outline_glyphs();
                    let upem = loaded.units_per_em.max(1) as f32;
                    let hmetrics = font_ref.hmtx().ok();
                    let mut pen_x = seg_x_px;
                    for ch in seg.text.chars() {
                        let gid = cmap.map(ch).unwrap_or_default();
                        if let Some(glyph) = glyphs.get(gid) {
                            let mut pen = TinyPen {
                                pb: PathBuilder::new(),
                                ox: pen_x,
                                oy: base_y_px,
                            };
                            if glyph
                                .draw(
                                    DrawSettings::unhinted(
                                        scale_px,
                                        skrifa::instance::LocationRef::default(),
                                    ),
                                    &mut pen,
                                )
                                .is_ok()
                            {
                                if let Some(path) = pen.pb.finish() {
                                    let mut paint = Paint::default();
                                    paint.set_color(color);
                                    paint.anti_alias = true;
                                    pixmap.fill_path(
                                        &path,
                                        &paint,
                                        FillRule::Winding,
                                        Transform::identity(),
                                        None,
                                    );
                                }
                            }
                        }
                        let adv_u = hmetrics
                            .as_ref()
                            .and_then(|h| h.advance(gid))
                            .unwrap_or((upem * 0.52) as u16)
                            as f32;
                        pen_x += (adv_u / upem) * font_px
                            + (seg.style.letter_spacing_pt as f32)
                                * PT_TO_MM as f32
                                * px_per_mm as f32;
                    }
                    continue;
                }
            }

            // Crisp schematic line bar when Standard-14 system font has no raw SFNT bytes
            let w_px = (seg.width.max(0.5) * px_per_mm) as f32;
            let bar_h = (font_px * 0.58).max(1.5);
            let bar_color = Color::from_rgba8(
                (color.red() * 255.0) as u8,
                (color.green() * 255.0) as u8,
                (color.blue() * 255.0) as u8,
                ((color.alpha() * 0.72) * 255.0) as u8,
            );
            fill_rect(pixmap, seg_x_px, base_y_px - bar_h, w_px, bar_h, bar_color);
        }
    }

    if comp.overset {
        let bx = ((ox + t.x + t.width - 3.5) * px_per_mm) as f32;
        let by = ((oy + t.y + t.height - 3.5) * px_per_mm) as f32;
        let sz = (3.5 * px_per_mm) as f32;
        fill_rect(pixmap, bx, by, sz, sz, Color::from_rgba8(220, 38, 38, 255));
    }
}

pub fn render_spread_pixmap(
    state: &ProjectState,
    spread_idx: usize,
    fonts: &FontManager,
    dpi: f64,
    pasteboard_hex: &str,
    show_guides: bool,
) -> Result<Pixmap, String> {
    let spread = state
        .spreads
        .get(spread_idx)
        .ok_or_else(|| format!("Spread index {spread_idx} out of range"))?;
    render_spread_pixmap_for_spread(state, spread, fonts, dpi, pasteboard_hex, show_guides)
}

fn render_spread_pixmap_for_spread(
    state: &ProjectState,
    spread: &Spread,
    fonts: &FontManager,
    dpi: f64,
    pasteboard_hex: &str,
    show_guides: bool,
) -> Result<Pixmap, String> {
    let geom = SpreadGeometry::for_spread(state, spread);
    let px_per_mm = (dpi / 25.4).clamp(1.0, 24.0);
    let width_px = ((geom.total_width_mm() * px_per_mm).ceil() as u32).clamp(16, 8192);
    let height_px = ((geom.total_height_mm() * px_per_mm).ceil() as u32).clamp(16, 8192);

    let mut pixmap = Pixmap::new(width_px, height_px).ok_or("Failed to allocate spread pixmap")?;
    let pb_color =
        parse_hex_rgba(pasteboard_hex, 1.0).unwrap_or_else(|| Color::from_rgba8(30, 30, 34, 255));
    pixmap.fill(pb_color);

    let ox = geom.pasteboard_margin_mm;
    let oy = geom.pasteboard_margin_mm;

    // Bleed & Page paper background
    if geom.bleed_mm > 0.0 && show_guides {
        stroke_rect(
            &mut pixmap,
            ((ox - geom.bleed_mm) * px_per_mm) as f32,
            ((oy - geom.bleed_mm) * px_per_mm) as f32,
            ((geom.spread_width_mm + geom.bleed_mm * 2.0) * px_per_mm) as f32,
            ((geom.spread_height_mm + geom.bleed_mm * 2.0) * px_per_mm) as f32,
            1.0,
            Color::from_rgba8(239, 68, 68, 175),
        );
    }

    for (pi, page) in spread.pages.iter().enumerate() {
        let px0 = ox + pi as f64 * state.settings.width_mm;
        // Shadow + paper
        fill_rect(
            &mut pixmap,
            (px0 * px_per_mm) as f32 + 4.0,
            (oy * px_per_mm) as f32 + 5.0,
            (state.settings.width_mm * px_per_mm) as f32,
            (state.settings.height_mm * px_per_mm) as f32,
            Color::from_rgba8(0, 0, 0, 72),
        );
        fill_rect(
            &mut pixmap,
            (px0 * px_per_mm) as f32,
            (oy * px_per_mm) as f32,
            (state.settings.width_mm * px_per_mm) as f32,
            (state.settings.height_mm * px_per_mm) as f32,
            Color::WHITE,
        );
        if show_guides {
            let left_m = if state.settings.facing_pages && page.side == "left" {
                state.settings.margins.outside_mm
            } else {
                state.settings.margins.inside_mm
            };
            let right_m = if state.settings.facing_pages && page.side == "left" {
                state.settings.margins.inside_mm
            } else {
                state.settings.margins.outside_mm
            };
            let mw = (state.settings.width_mm - left_m - right_m).max(0.0);
            let mh = (state.settings.height_mm
                - state.settings.margins.top_mm
                - state.settings.margins.bottom_mm)
                .max(0.0);
            stroke_rect(
                &mut pixmap,
                ((px0 + left_m) * px_per_mm) as f32,
                ((oy + state.settings.margins.top_mm) * px_per_mm) as f32,
                (mw * px_per_mm) as f32,
                (mh * px_per_mm) as f32,
                1.0,
                Color::from_rgba8(192, 132, 252, 160),
            );
            if state.settings.baseline_grid.enabled
                && state.settings.baseline_grid.increment_pt > 0.0
            {
                let step_mm = state.settings.baseline_grid.increment_pt * PT_TO_MM;
                let mut gy = state.settings.margins.top_mm + step_mm;
                while gy < state.settings.height_mm - state.settings.margins.bottom_mm {
                    fill_rect(
                        &mut pixmap,
                        ((px0 + left_m) * px_per_mm) as f32,
                        ((oy + gy) * px_per_mm) as f32,
                        (mw * px_per_mm) as f32,
                        1.0,
                        Color::from_rgba8(56, 189, 248, 85),
                    );
                    gy += step_mm;
                }
            }
        }
    }

    let hidden_layers: HashMap<&str, bool> = state
        .layers
        .iter()
        .map(|l| (l.id.as_str(), l.visible))
        .collect();

    let mut elements: Vec<&CanvasElement> = spread.elements.iter().collect();
    elements.sort_by_key(|el| match el {
        CanvasElement::Text(e) => e.z_index,
        CanvasElement::Image(e) => e.z_index,
        CanvasElement::Shape(e) => e.z_index,
        CanvasElement::Table(e) => e.z_index,
        CanvasElement::Path(e) => e.z_index,
    });

    for el in elements {
        let ox = ox + page_offset_mm(spread, state.settings.width_mm, el.page_id());
        let lid = match el {
            CanvasElement::Text(e) => e.layer_id.as_deref(),
            CanvasElement::Image(e) => e.layer_id.as_deref(),
            CanvasElement::Shape(e) => e.layer_id.as_deref(),
            CanvasElement::Table(e) => e.layer_id.as_deref(),
            CanvasElement::Path(e) => e.layer_id.as_deref(),
        }
        .unwrap_or("layer-1");
        if hidden_layers.get(lid).copied() == Some(false) {
            continue;
        }
        match el {
            CanvasElement::Shape(sh) => draw_shape(&mut pixmap, sh, ox, oy, px_per_mm),
            CanvasElement::Path(vp) => draw_vector_path(&mut pixmap, vp, ox, oy, px_per_mm),
            CanvasElement::Image(im) => draw_image_element(&mut pixmap, im, ox, oy, px_per_mm),
            CanvasElement::Table(tbl) => draw_table(&mut pixmap, tbl, ox, oy, px_per_mm),
            CanvasElement::Text(t) => {
                draw_text_element(&mut pixmap, state, t, fonts, ox, oy, px_per_mm)
            }
        }
    }

    // Center fold crease for facing spreads
    if spread.pages.len() > 1 {
        let fold_x = ((ox + state.settings.width_mm) * px_per_mm) as f32;
        fill_rect(
            &mut pixmap,
            fold_x - 0.5,
            (oy * px_per_mm) as f32,
            1.0,
            (geom.spread_height_mm * px_per_mm) as f32,
            Color::from_rgba8(148, 163, 184, 150),
        );
    }

    Ok(pixmap)
}

pub fn unpremultiply_pixmap(pixmap: &Pixmap) -> Vec<u8> {
    let mut unpre = vec![0u8; pixmap.data().len()];
    for (dst, src) in unpre
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(pixmap.data().as_chunks::<4>().0)
    {
        let a = src[3];
        if a == 0 {
            continue;
        }
        if a == 255 {
            dst.copy_from_slice(src);
        } else {
            let af = f32::from(a);
            dst[0] = ((f32::from(src[0]) * 255.0) / af).clamp(0.0, 255.0) as u8;
            dst[1] = ((f32::from(src[1]) * 255.0) / af).clamp(0.0, 255.0) as u8;
            dst[2] = ((f32::from(src[2]) * 255.0) / af).clamp(0.0, 255.0) as u8;
            dst[3] = a;
        }
    }
    unpre
}

pub fn render_studio_canvas_png(
    state: &ProjectState,
    spread_idx: usize,
    fonts: &FontManager,
    dpi: f64,
    pasteboard_hex: &str,
    show_guides: bool,
) -> Result<(u32, u32, Vec<u8>), String> {
    let spread = state
        .spreads
        .get(spread_idx)
        .ok_or_else(|| format!("Spread index {spread_idx} out of range"))?;
    render_studio_spread_png(state, spread, fonts, dpi, pasteboard_hex, show_guides)
}

pub(crate) fn render_studio_spread_png(
    state: &ProjectState,
    spread: &Spread,
    fonts: &FontManager,
    dpi: f64,
    pasteboard_hex: &str,
    show_guides: bool,
) -> Result<(u32, u32, Vec<u8>), String> {
    let pixmap =
        render_spread_pixmap_for_spread(state, spread, fonts, dpi, pasteboard_hex, show_guides)?;
    let w = pixmap.width();
    let h = pixmap.height();
    let unpre = unpremultiply_pixmap(&pixmap);
    let png = encode_rgba_png(w, h, &unpre)?;
    Ok((w, h, png))
}

pub fn render_spread_pdf_proof_rgba(
    state: &ProjectState,
    spread_idx: usize,
    fonts: &FontManager,
    scale: f32,
) -> Result<(u32, u32, Vec<u8>), String> {
    render_spread_pdf_proof_from_spreads(state, &state.spreads, spread_idx, fonts, scale)
}

pub(crate) fn render_spread_pdf_proof_from_spreads(
    state: &ProjectState,
    spreads: &[impl std::borrow::Borrow<Spread>],
    spread_idx: usize,
    fonts: &FontManager,
    scale: f32,
) -> Result<(u32, u32, Vec<u8>), String> {
    let pdf = export_document_to_pdf_from_spreads(
        state,
        spreads,
        &PdfExportOptions {
            spread_range: Some(vec![spread_idx]),
            visual_proof: true,
            // The intermediate bytes are consumed locally by the rasterizer.
            compress: false,
            ..Default::default()
        },
        fonts,
    )?;
    let page_count = spreads
        .get(spread_idx)
        .ok_or("Missing spread")?
        .borrow()
        .pages
        .len();
    let mut pages = Vec::new();
    let mut pixels = 0u64;
    visit_pdf_page_previews_owned(pdf.bytes, page_count, scale, |_, _, width, height, rgba| {
        pixels += u64::from(width) * u64::from(height);
        if pixels > 16 * 1024 * 1024 {
            return Err("The spread is too large for a PDF preview.".into());
        }
        pages.push((width, height, rgba));
        Ok(())
    })?;
    if pages.len() == 1 {
        return Ok(pages.pop().expect("one page"));
    }
    let width: u32 = pages.iter().map(|page| page.0).sum();
    let height = pages.iter().map(|page| page.1).max().unwrap_or(0);
    if u64::from(width) * u64::from(height) > 16 * 1024 * 1024 {
        return Err("The spread is too large for a PDF preview.".into());
    }
    let mut spread = vec![255; width as usize * height as usize * 4];
    let mut x = 0usize;
    for (page_width, _, rgba) in pages {
        let stride = page_width as usize * 4;
        for (row, pixels) in rgba.chunks_exact(stride).enumerate() {
            let offset = (row * width as usize + x) * 4;
            spread[offset..offset + stride].copy_from_slice(pixels);
        }
        x += page_width as usize;
    }
    Ok((width, height, spread))
}
