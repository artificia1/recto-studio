use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::sync::Arc;

use recto_core::export::imposition::plan_imposition;
use recto_core::model::types::{
    CanvasElement, ImageElement, Page, ParagraphStyle, ProjectState, ShapeElement, Spread,
    StoryContent, TableElement, TextElement, VectorDecoration, VectorPathElement,
};
use recto_layout::color::{convert_rgb_to_cmyk_icc, decode_rgba_from_bytes};
use recto_layout::equations::render_equation;
use recto_layout::fonts::{decode_base64, FontManager};
use recto_layout::knuth_plass::{format_open_type_text, segment_text_with_grep};
use recto_layout::story_layout::{
    compose_footnotes, layout_content_tables, layout_story_paragraphs, reflow_story_frames,
    resolve_paragraph_style, NoteContinuation, StoryCompositionResult, StoryLayoutOptions,
    StoryParagraphIndex, StorySegment,
};
use recto_layout::wrap_geometry::calculate_image_fitting;

use crate::pdf_colors::PdfColorContext;
use crate::pdf_flatten::{
    count_pdf_pages, plan_page_flatten_regions, rasterize_flatten_tiles, render_pdf_page_rgba,
    PixelRect,
};
use crate::pdf_fonts::{
    encode_winansi_hex, format_pdf_text_title, primary_family, PdfFontRegistry,
};
use crate::pdf_writer::{encode_utf16be_hex, escape_pdf_literal, PdfObjectStore, PdfVersion};

const PT_PER_MM: f64 = 72.0 / 25.4;

#[derive(Debug, Clone)]
pub struct PdfExportOptions {
    pub press_standard: Option<String>, // "pdfx1a-2003" | "pdfx4"
    pub accessibility: Option<String>,  // "pdfua1"
    pub transparency: Option<String>,   // "live" | "flatten"
    pub flatten_dpi: f64,
    pub tagged: bool,
    pub strict: bool,
    pub visual_proof: bool,
    pub include_crop_marks: bool,
    pub include_slug_text: bool,
    pub include_bleed: bool,
    pub include_registration_marks: bool,
    pub include_color_bars: bool,
    pub spread_range: Option<Vec<usize>>,
    pub compress: bool,
    pub overprint_black: bool,
    pub booklet: Option<String>, // "saddle-stitch" | "2up" | "mini-zine"
}

impl Default for PdfExportOptions {
    fn default() -> Self {
        Self {
            press_standard: None,
            accessibility: None,
            transparency: None,
            flatten_dpi: 300.0,
            tagged: false,
            strict: false,
            visual_proof: false,
            include_crop_marks: false,
            include_slug_text: false,
            include_bleed: false,
            include_registration_marks: false,
            include_color_bars: false,
            spread_range: None,
            compress: true,
            overprint_black: true,
            booklet: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct PdfExportResult {
    pub bytes: Vec<u8>,
    pub page_count: usize,
    pub warnings: Vec<String>,
}

struct ImageXObjectSpec {
    width: u32,
    height: u32,
    is_cmyk: bool,
    color_data: Arc<Vec<u8>>,
    alpha_data: Option<Vec<u8>>,
}

type PageImages = Vec<(String, Arc<ImageXObjectSpec>)>;

#[derive(Default)]
struct SharedImages {
    by_source: HashMap<Arc<str>, Arc<ImageXObjectSpec>>,
    by_address: HashMap<*const u8, Arc<ImageXObjectSpec>>,
}

type PageElements<'a> = (
    &'a recto_core::model::types::Page,
    Vec<(&'a CanvasElement, bool)>,
);

struct StructTag {
    page_idx: usize,
    mcid: u32,
    role: String,
    alt: Option<String>,
    parent_group: Option<String>,
    attrs: Option<String>,
    order: f64,
}

struct StructGroup {
    id: String,
    role: String,
    parent_id: Option<String>,
    order: f64,
}

fn pt(mm: f64) -> f64 {
    mm * PT_PER_MM
}

fn master_target_page<'a>(
    master_pages: &[Page],
    spread_pages: &'a [Page],
    el_page_id: &str,
) -> Option<&'a Page> {
    let idx = master_pages
        .iter()
        .position(|p| p.id == el_page_id)
        .unwrap_or(0);
    spread_pages.get(idx).or_else(|| spread_pages.first())
}

fn resolve_page_elements<'a>(
    state: &'a ProjectState,
    spread: &'a Spread,
    page: &'a Page,
) -> Vec<(&'a CanvasElement, bool)> {
    let mut items: Vec<(&CanvasElement, bool, i32, i32)> = Vec::new();
    let layers: HashMap<&str, (bool, i32)> = state
        .layers
        .iter()
        .map(|l| {
            (
                l.id.as_str(),
                (l.visible && l.printable.unwrap_or(true), l.order),
            )
        })
        .collect();

    if let Some(ref mid) = spread.master_spread_id {
        let mut chain = Vec::new();
        let mut next = Some(mid);
        let mut seen = HashSet::new();
        while let Some(master) = next
            .filter(|id| seen.insert(*id))
            .and_then(|id| state.master_spreads.iter().find(|m| &m.id == id))
        {
            chain.push(master);
            next = master.parent_master_id.as_ref();
        }
        for master in chain.into_iter().rev() {
            let detached: HashSet<&str> = spread
                .detached_master_element_ids
                .as_deref()
                .unwrap_or(&[])
                .iter()
                .map(String::as_str)
                .collect();
            let overridden: HashSet<&str> = spread
                .elements
                .iter()
                .filter(|e| e.page_id() == page.id)
                .filter_map(|e| match e {
                    CanvasElement::Text(x) => x.master_source_id.as_deref(),
                    CanvasElement::Image(x) => x.master_source_id.as_deref(),
                    CanvasElement::Shape(x) => x.master_source_id.as_deref(),
                    CanvasElement::Table(x) => x.master_source_id.as_deref(),
                    CanvasElement::Path(x) => x.master_source_id.as_deref(),
                })
                .collect();
            for el in &master.elements {
                let target = master_target_page(&master.pages, &spread.pages, el.page_id());
                if target.is_some_and(|p| p.id == page.id)
                    && !detached.contains(el.id())
                    && !overridden.contains(el.id())
                {
                    if let Some((vis, lorder)) = element_layer_state(el, &layers) {
                        if vis {
                            items.push((el, true, lorder, element_z(el)));
                        }
                    }
                }
            }
        }
    }

    for el in &spread.elements {
        if el.page_id() != page.id {
            continue;
        }
        if let Some((vis, lorder)) = element_layer_state(el, &layers) {
            if vis {
                items.push((el, false, lorder, element_z(el)));
            }
        }
    }

    items.sort_by_key(|item| (item.2, item.3));
    items
        .into_iter()
        .map(|(el, is_master, _, _)| (el, is_master))
        .collect()
}

fn element_z(el: &CanvasElement) -> i32 {
    match el {
        CanvasElement::Text(e) => e.z_index,
        CanvasElement::Image(e) => e.z_index,
        CanvasElement::Shape(e) => e.z_index,
        CanvasElement::Table(e) => e.z_index,
        CanvasElement::Path(e) => e.z_index,
    }
}

fn has_text_wrap(el: &CanvasElement) -> bool {
    let wrap = match el {
        CanvasElement::Text(item) => &item.text_wrap,
        CanvasElement::Image(item) => &item.text_wrap,
        CanvasElement::Shape(item) => &item.text_wrap,
        CanvasElement::Table(item) => &item.text_wrap,
        CanvasElement::Path(item) => &item.text_wrap,
    };
    wrap.as_ref()
        .is_some_and(|settings| settings.mode != "none")
}

fn element_layer_state(
    el: &CanvasElement,
    layers: &HashMap<&str, (bool, i32)>,
) -> Option<(bool, i32)> {
    let (pasteboard, editorial, nonprinting, opacity, layer_id) = match el {
        CanvasElement::Text(e) => (
            e.pasteboard.unwrap_or(false),
            e.editorial_only.unwrap_or(false),
            e.nonprinting.unwrap_or(false),
            e.opacity,
            e.layer_id.as_deref(),
        ),
        CanvasElement::Image(e) => (
            e.pasteboard.unwrap_or(false),
            e.editorial_only.unwrap_or(false),
            e.nonprinting.unwrap_or(false),
            e.opacity,
            e.layer_id.as_deref(),
        ),
        CanvasElement::Shape(e) => (
            e.pasteboard.unwrap_or(false),
            e.editorial_only.unwrap_or(false),
            e.nonprinting.unwrap_or(false),
            e.opacity,
            e.layer_id.as_deref(),
        ),
        CanvasElement::Table(e) => (
            e.pasteboard.unwrap_or(false),
            e.editorial_only.unwrap_or(false),
            e.nonprinting.unwrap_or(false),
            e.opacity,
            e.layer_id.as_deref(),
        ),
        CanvasElement::Path(e) => (
            e.pasteboard.unwrap_or(false),
            e.editorial_only.unwrap_or(false),
            e.nonprinting.unwrap_or(false),
            e.opacity,
            e.layer_id.as_deref(),
        ),
    };
    if pasteboard || editorial || nonprinting || opacity <= 0.0 {
        return None;
    }
    let (vis, order) = layers
        .get(layer_id.unwrap_or("layer-1"))
        .copied()
        .unwrap_or((true, 0));
    Some((vis, order))
}

fn is_pure_black_cmyk(cmyk: [f64; 4]) -> bool {
    cmyk[0] == 0.0 && cmyk[1] == 0.0 && cmyk[2] == 0.0 && (cmyk[3] - 1.0).abs() < 1e-4
}

fn emit_fill_cmyk(buf: &mut String, cmyk: [f64; 4], overprint_black: bool) {
    if overprint_black && is_pure_black_cmyk(cmyk) {
        let _ = writeln!(buf, "/GSOverprint gs");
    } else {
        let _ = writeln!(buf, "/GSKnockout gs");
    }
    let _ = writeln!(
        buf,
        "{:.4} {:.4} {:.4} {:.4} k",
        cmyk[0], cmyk[1], cmyk[2], cmyk[3]
    );
}

fn emit_stroke_cmyk(buf: &mut String, cmyk: [f64; 4]) {
    let _ = writeln!(
        buf,
        "{:.4} {:.4} {:.4} {:.4} K",
        cmyk[0], cmyk[1], cmyk[2], cmyk[3]
    );
}

struct PageRenderEnv<'a> {
    state: &'a ProjectState,
    fonts: &'a FontManager,
    pdf_fonts: &'a mut PdfFontRegistry,
    colors: &'a mut PdfColorContext,
    images: &'a mut PageImages,
    shared_images: &'a mut SharedImages,
    tags: &'a mut Vec<StructTag>,
    groups: &'a mut Vec<StructGroup>,
    options: &'a PdfExportOptions,
    threaded_layouts: &'a HashMap<String, (StoryContent, StoryCompositionResult)>,
    origin_mm: f64,
    media_h_mm: f64,
    page_idx: usize,
    page_label: &'a str,
    trace: Option<&'a mut Vec<PdfFrameLayout>>,
    accessible: bool,
    strict_fonts: bool,
}

struct TextRunDraw<'b> {
    x_mm: f64,
    y_baseline_mm: f64,
    text: &'b str,
    family: &'b str,
    size_pt: f64,
    bold: bool,
    italic: bool,
    color: &'b str,
    spot: Option<&'b str>,
}

impl<'a> PageRenderEnv<'a> {
    fn to_pdf_y(&self, y_mm: f64) -> f64 {
        pt(self.media_h_mm - (self.origin_mm + y_mm))
    }

    fn to_pdf_x(&self, x_mm: f64) -> f64 {
        pt(self.origin_mm + x_mm)
    }

    fn next_mcid(&mut self, role: &str, alt: Option<String>, order: f64) -> Option<u32> {
        if !self.accessible {
            return None;
        }
        let mcid = self
            .tags
            .iter()
            .filter(|t| t.page_idx == self.page_idx)
            .count() as u32;
        self.tags.push(StructTag {
            page_idx: self.page_idx,
            mcid,
            role: role.to_string(),
            alt,
            parent_group: None,
            attrs: None,
            order,
        });
        Some(mcid)
    }

    fn draw_text_run(&mut self, buf: &mut String, run: TextRunDraw<'_>) -> Result<(), String> {
        if run.text.is_empty() {
            return Ok(());
        }
        let px = self.to_pdf_x(run.x_mm);
        let py = self.to_pdf_y(run.y_baseline_mm);
        if let Some(spot) = run.spot.and_then(|name| self.colors.register_spot(name)) {
            let _ = writeln!(buf, "/CS_{spot} cs 1 scn");
        } else {
            let cmyk = self.colors.resolve_cmyk(Some(run.color));
            emit_fill_cmyk(buf, cmyk, self.options.overprint_black);
        }

        if let Some((res, glyphs)) =
            self.pdf_fonts
                .encode_text(run.family, run.text, run.size_pt, self.accessible)?
        {
            let _ = writeln!(buf, "BT /{res} {:.3} Tf", run.size_pt);
            let mut cursor = 0.0_f64;
            for (cid, adv_pt) in glyphs {
                let gx = px + cursor;
                let _ = writeln!(buf, "1 0 0 1 {gx:.3} {py:.3} Tm <{cid:04X}> Tj");
                cursor += adv_pt;
            }
            let _ = writeln!(buf, "ET");
            return Ok(());
        }

        if self.strict_fonts {
            return Err(format!(
                "Print/Accessible PDF requires embedded OpenType fonts for “{}”.",
                run.family
            ));
        }
        let std_res = self
            .pdf_fonts
            .select_std14(run.family, run.bold, run.italic);
        let hex = encode_winansi_hex(run.text);
        let _ = writeln!(
            buf,
            "BT /{std_res} {:.3} Tf 1 0 0 1 {px:.3} {py:.3} Tm {hex} Tj ET",
            run.size_pt
        );
        Ok(())
    }

    fn draw_shape(
        &mut self,
        buf: &mut String,
        shape: &ShapeElement,
        is_master: bool,
    ) -> Result<(), String> {
        let _ = writeln!(buf, "q");
        if self.accessible || is_master {
            let _ = writeln!(buf, "/Artifact BMC");
        }
        if let Some(gs) = self
            .colors
            .register_alpha_blend(shape.opacity, shape.blend_mode.as_deref())
        {
            let _ = writeln!(buf, "/{gs} gs");
        }

        let x = self.to_pdf_x(shape.x);
        let y_top = self.to_pdf_y(shape.y);
        let w = pt(shape.width);
        let h = pt(shape.height);
        let y_bot = y_top - h;

        if shape.rotation.abs() > 1e-4 {
            let cx = x + w / 2.0;
            let cy = y_bot + h / 2.0;
            let a = (-shape.rotation).to_radians();
            let (c, s) = (a.cos(), a.sin());
            let _ = writeln!(
                buf,
                "{c:.5} {s:.5} {ns:.5} {c:.5} {tx:.3} {ty:.3} cm",
                ns = -s,
                tx = cx - c * cx + s * cy,
                ty = cy - s * cx - c * cy
            );
        }

        if shape.shape_kind == "line" {
            let stroke_cmyk = self.colors.resolve_cmyk(Some(&shape.stroke_color));
            emit_stroke_cmyk(buf, stroke_cmyk);
            let _ = writeln!(buf, "{:.3} w", pt(shape.stroke_width_mm.max(0.2)));
            if shape.stroke_dash == "dashed" {
                let _ = writeln!(buf, "[4 2] 0 d");
            }
            let _ = writeln!(
                buf,
                "{x:.3} {y_top:.3} m {x2:.3} {y_bot:.3} l S",
                x2 = x + w
            );
            if self.accessible || is_master {
                let _ = writeln!(buf, "EMC");
            }
            let _ = writeln!(buf, "Q");
            return Ok(());
        }

        let trace_shape = |buf: &mut String| match shape.shape_kind.as_str() {
            "ellipse" => {
                let rx = w / 2.0;
                let ry = h / 2.0;
                let cx = x + rx;
                let cy = y_bot + ry;
                let kx = rx * 0.552_284_75;
                let ky = ry * 0.552_284_75;
                let _ = writeln!(buf, "{:.3} {cy:.3} m", cx + rx);
                let _ = writeln!(
                    buf,
                    "{:.3} {:.3} {:.3} {:.3} {cx:.3} {:.3} c",
                    cx + rx,
                    cy + ky,
                    cx + kx,
                    cy + ry,
                    cy + ry
                );
                let _ = writeln!(
                    buf,
                    "{:.3} {:.3} {:.3} {:.3} {:.3} {cy:.3} c",
                    cx - kx,
                    cy + ry,
                    cx - rx,
                    cy + ky,
                    cx - rx
                );
                let _ = writeln!(
                    buf,
                    "{:.3} {:.3} {:.3} {:.3} {cx:.3} {:.3} c",
                    cx - rx,
                    cy - ky,
                    cx - kx,
                    cy - ry,
                    cy - ry
                );
                let _ = writeln!(
                    buf,
                    "{:.3} {:.3} {:.3} {:.3} {:.3} {cy:.3} c h",
                    cx + kx,
                    cy - ry,
                    cx + rx,
                    cy - ky,
                    cx + rx
                );
            }
            "triangle" => {
                let _ = writeln!(buf, "{:.3} {y_top:.3} m", x + w / 2.0);
                let _ = writeln!(buf, "{:.3} {y_bot:.3} l", x + w);
                let _ = writeln!(buf, "{x:.3} {y_bot:.3} l h");
            }
            _ => {
                let _ = writeln!(buf, "{x:.3} {y_bot:.3} {w:.3} {h:.3} re");
            }
        };

        let has_fill = shape.fill_gradient.is_some()
            || (!shape.fill_color.is_empty()
                && !shape.fill_color.eq_ignore_ascii_case("transparent")
                && !shape.fill_color.eq_ignore_ascii_case("none"));
        let has_stroke = shape.stroke_width_mm > 0.0
            && !shape.stroke_color.is_empty()
            && !shape.stroke_color.eq_ignore_ascii_case("transparent")
            && !shape.stroke_color.eq_ignore_ascii_case("none");

        if let Some(ref grad) = shape.fill_gradient {
            if let Some(sh_name) =
                self.colors
                    .register_gradient(self.page_idx, grad, [x, y_bot, w, h])
            {
                let _ = writeln!(buf, "q");
                trace_shape(buf);
                let _ = writeln!(buf, "W n /{sh_name} sh Q");
            }
        } else if has_fill {
            if let Some(ref sp) = shape.spot_color {
                if let Some(safe) = self.colors.register_spot(sp) {
                    let _ = writeln!(buf, "/CS_{safe} cs 1 scn");
                }
            } else {
                let cmyk = self.colors.resolve_cmyk(Some(&shape.fill_color));
                emit_fill_cmyk(buf, cmyk, self.options.overprint_black);
            }
            trace_shape(buf);
            if has_stroke && shape.decoration.is_none() {
                let stroke_cmyk = self.colors.resolve_cmyk(Some(&shape.stroke_color));
                emit_stroke_cmyk(buf, stroke_cmyk);
                let _ = writeln!(buf, "{:.3} w B", pt(shape.stroke_width_mm));
            } else {
                let _ = writeln!(buf, "f");
            }
        }

        if let Some(ref dec) = shape.decoration {
            self.emit_decoration(
                buf,
                dec,
                [shape.x, shape.y, shape.width, shape.height],
                trace_shape,
            );
        }

        if has_stroke && (shape.fill_gradient.is_some() || !has_fill || shape.decoration.is_some())
        {
            let stroke_cmyk = self.colors.resolve_cmyk(Some(&shape.stroke_color));
            emit_stroke_cmyk(buf, stroke_cmyk);
            let _ = writeln!(buf, "{:.3} w", pt(shape.stroke_width_mm));
            trace_shape(buf);
            let _ = writeln!(buf, "S");
        }

        if self.accessible || is_master {
            let _ = writeln!(buf, "EMC");
        }
        let _ = writeln!(buf, "Q");
        Ok(())
    }

    fn emit_decoration<F: Fn(&mut String)>(
        &mut self,
        buf: &mut String,
        dec: &VectorDecoration,
        bounds_mm: [f64; 4],
        trace: F,
    ) {
        let [x_mm, y_mm, w_mm, h_mm] = bounds_mm;
        let _ = writeln!(buf, "q");
        trace(buf);
        let _ = writeln!(buf, "W n");
        match dec {
            VectorDecoration::Hatch {
                angle,
                spacing,
                weight,
                color,
                crossed,
            } => {
                let stroke_cmyk = self.colors.resolve_cmyk(Some(color));
                emit_stroke_cmyk(buf, stroke_cmyk);
                let _ = writeln!(buf, "{:.3} w [] 0 d", pt(*weight));
                let dist = w_mm.hypot(h_mm) / 2.0;
                let step = spacing.max(0.2);
                let count = (dist / step).ceil().min(2048.0) as i32;
                let angles: &[f64] = if *crossed {
                    &[*angle, *angle + 90.0]
                } else {
                    &[*angle]
                };
                for &deg in angles {
                    let rad = deg.to_radians();
                    let (dx, dy) = (rad.cos(), rad.sin());
                    for i in -count..=count {
                        let off = f64::from(i) * step;
                        let cx = x_mm + w_mm / 2.0 - dy * off;
                        let cy = y_mm + h_mm / 2.0 + dx * off;
                        let x1 = self.to_pdf_x(cx - dx * dist);
                        let y1 = self.to_pdf_y(cy - dy * dist);
                        let x2 = self.to_pdf_x(cx + dx * dist);
                        let y2 = self.to_pdf_y(cy + dy * dist);
                        let _ = writeln!(buf, "{x1:.3} {y1:.3} m {x2:.3} {y2:.3} l S");
                    }
                }
            }
            VectorDecoration::Mesh {
                columns,
                rows,
                colors,
            } => {
                let cols = (*columns).max(2) as usize;
                let rws = (*rows).max(2) as usize;
                let xc = (cols - 1) * 12;
                let yc = (rws - 1) * 12;
                let parsed: Vec<[f64; 4]> = colors
                    .iter()
                    .map(|c| self.colors.resolve_cmyk(Some(c)))
                    .collect();
                for iy in 0..yc {
                    for ix in 0..xc {
                        let c = ix / 12;
                        let r = iy / 12;
                        let a = ((ix % 12) as f64 + 0.5) / 12.0;
                        let b = ((iy % 12) as f64 + 0.5) / 12.0;
                        let top = (r * cols + c).min(parsed.len().saturating_sub(2));
                        let bot = (top + cols).min(parsed.len().saturating_sub(2));
                        let mut ink = [0.0; 4];
                        for ch in 0..4 {
                            let t = parsed[top][ch] * (1.0 - a) + parsed[top + 1][ch] * a;
                            let bt = parsed[bot][ch] * (1.0 - a) + parsed[bot + 1][ch] * a;
                            ink[ch] = t * (1.0 - b) + bt * b;
                        }
                        emit_fill_cmyk(buf, ink, self.options.overprint_black);
                        let cx = self.to_pdf_x(x_mm + (ix as f64 / xc as f64) * w_mm);
                        let cw = pt(w_mm / xc as f64) + 0.05;
                        let ch_pt = pt(h_mm / yc as f64) + 0.05;
                        let cy = self.to_pdf_y(y_mm + ((iy + 1) as f64 / yc as f64) * h_mm);
                        let _ = writeln!(buf, "{cx:.3} {cy:.3} {cw:.3} {ch_pt:.3} re f");
                    }
                }
            }
        }
        let _ = writeln!(buf, "Q");
    }

    fn draw_path(
        &mut self,
        buf: &mut String,
        path: &VectorPathElement,
        is_master: bool,
    ) -> Result<(), String> {
        if path.nodes.len() < 2 {
            return Ok(());
        }
        let _ = writeln!(buf, "q");
        if self.accessible || is_master {
            let _ = writeln!(buf, "/Artifact BMC");
        }
        if let Some(gs) = self
            .colors
            .register_alpha_blend(path.opacity, path.blend_mode.as_deref())
        {
            let _ = writeln!(buf, "/{gs} gs");
        }

        let origin_mm = self.origin_mm;
        let media_h_mm = self.media_h_mm;
        let to_x = |mm: f64| pt(origin_mm + mm);
        let to_y = |mm: f64| pt(media_h_mm - (origin_mm + mm));
        let trace = |b: &mut String| {
            let _ = writeln!(
                b,
                "{:.3} {:.3} m",
                to_x(path.x + path.nodes[0].x),
                to_y(path.y + path.nodes[0].y)
            );
            let segs = if path.closed {
                path.nodes.len()
            } else {
                path.nodes.len() - 1
            };
            for i in 0..segs {
                let a = &path.nodes[i];
                let d = &path.nodes[(i + 1) % path.nodes.len()];
                if a.handle_out.is_some() || d.handle_in.is_some() {
                    let c1x = to_x(path.x + a.x + a.handle_out.as_ref().map_or(0.0, |h| h.x));
                    let c1y = to_y(path.y + a.y + a.handle_out.as_ref().map_or(0.0, |h| h.y));
                    let c2x = to_x(path.x + d.x + d.handle_in.as_ref().map_or(0.0, |h| h.x));
                    let c2y = to_y(path.y + d.y + d.handle_in.as_ref().map_or(0.0, |h| h.y));
                    let dx = to_x(path.x + d.x);
                    let dy = to_y(path.y + d.y);
                    let _ = writeln!(b, "{c1x:.3} {c1y:.3} {c2x:.3} {c2y:.3} {dx:.3} {dy:.3} c");
                } else {
                    let dx = to_x(path.x + d.x);
                    let dy = to_y(path.y + d.y);
                    let _ = writeln!(b, "{dx:.3} {dy:.3} l");
                }
            }
            if path.closed {
                let _ = writeln!(b, "h");
            }
        };

        let has_fill = path.closed
            && (path.fill_gradient.is_some()
                || (!path.fill_color.is_empty()
                    && !path.fill_color.eq_ignore_ascii_case("transparent")
                    && !path.fill_color.eq_ignore_ascii_case("none")));
        let has_stroke = path.stroke_width_mm > 0.0
            && !path.stroke_color.is_empty()
            && !path.stroke_color.eq_ignore_ascii_case("transparent")
            && !path.stroke_color.eq_ignore_ascii_case("none");

        if let Some(ref grad) = path.fill_gradient {
            let bx = self.to_pdf_x(path.x);
            let by = self.to_pdf_y(path.y + path.height);
            if let Some(sh) = self.colors.register_gradient(
                self.page_idx,
                grad,
                [bx, by, pt(path.width), pt(path.height)],
            ) {
                let _ = writeln!(buf, "q");
                trace(buf);
                let _ = writeln!(buf, "W n /{sh} sh Q");
            }
        } else if has_fill {
            let fill_cmyk = self.colors.resolve_cmyk(Some(&path.fill_color));
            emit_fill_cmyk(buf, fill_cmyk, self.options.overprint_black);
            trace(buf);
            if has_stroke && path.decoration.is_none() {
                let sc = self.colors.resolve_cmyk(Some(&path.stroke_color));
                emit_stroke_cmyk(buf, sc);
                let _ = writeln!(buf, "{:.3} w B", pt(path.stroke_width_mm));
            } else {
                let _ = writeln!(buf, "f");
            }
        }

        if path.closed {
            if let Some(ref dec) = path.decoration {
                self.emit_decoration(buf, dec, [path.x, path.y, path.width, path.height], trace);
            }
        }

        if has_stroke && (path.fill_gradient.is_some() || !has_fill || path.decoration.is_some()) {
            let sc = self.colors.resolve_cmyk(Some(&path.stroke_color));
            emit_stroke_cmyk(buf, sc);
            let _ = writeln!(buf, "{:.3} w", pt(path.stroke_width_mm));
            if path.stroke_dash == "dashed" {
                let _ = writeln!(buf, "[4 2] 0 d");
            }
            trace(buf);
            let _ = writeln!(buf, "S");
        }

        if self.accessible || is_master {
            let _ = writeln!(buf, "EMC");
        }
        let _ = writeln!(buf, "Q");
        Ok(())
    }

    fn draw_image(
        &mut self,
        buf: &mut String,
        img: &ImageElement,
        is_master: bool,
    ) -> Result<(), String> {
        // Cloned frames can share one allocation. Reopened projects may
        // contain equal data URLs in separate allocations.
        let source =
            (img.equation.is_none() && img.adjustments.is_none() && img.src.starts_with("data:"))
                .then_some(&img.src);
        let cached = source.and_then(|source| {
            self.shared_images
                .by_address
                .get(&source.as_ptr())
                .or_else(|| self.shared_images.by_source.get(source))
                .cloned()
        });
        let spec = if let Some(spec) = cached {
            spec
        } else {
            let Some(spec) = self.prepare_image(img)? else {
                return Ok(());
            };
            let spec = Arc::new(spec);
            if let Some(source) = source {
                self.shared_images
                    .by_source
                    .insert(Arc::clone(source), Arc::clone(&spec));
            }
            spec
        };
        if let Some(source) = source {
            self.shared_images
                .by_address
                .entry(source.as_ptr())
                .or_insert_with(|| Arc::clone(&spec));
        }
        let (w_px, h_px) = (spec.width, spec.height);
        let img_name = format!("RectoImg{}", self.images.len() + 1);
        self.images.push((img_name.clone(), spec));

        self.place_image(buf, img, is_master, &img_name, [w_px, h_px])
    }

    fn prepare_image(&self, img: &ImageElement) -> Result<Option<ImageXObjectSpec>, String> {
        let mut raw_bytes: Option<Vec<u8>> = None;
        if let Some(ref eq) = img.equation {
            let rendered = render_equation(&eq.latex, eq.font_size_pt, &eq.color)?;
            raw_bytes = Some(rendered.svg.into_bytes());
        } else if !img.src.is_empty() {
            if let Some((_, b64)) = img.src.split_once("base64,") {
                raw_bytes = Some(decode_base64(b64)?);
            } else if img.src.starts_with("data:image/svg+xml,") {
                raw_bytes = Some(img.src.as_bytes()["data:image/svg+xml,".len()..].to_vec());
            } else if !img.src.starts_with("http") {
                if let Ok(disk) = std::fs::read(img.src.as_ref()) {
                    raw_bytes = Some(disk);
                }
            }
        }

        let Some(bytes) = raw_bytes else {
            return Ok(None);
        };
        let (w_px, h_px, mut rgba) = decode_rgba_from_bytes(&bytes)?;
        if let Some(ref adj) = img.adjustments {
            recto_layout::color::apply_image_adjustments(&mut rgba, adj);
        }

        let has_alpha = rgba.as_chunks::<4>().0.iter().any(|p| p[3] < 255);
        let alpha_data = if has_alpha {
            Some(rgba.as_chunks::<4>().0.iter().map(|p| p[3]).collect())
        } else {
            None
        };
        let mut rgb = Vec::with_capacity((w_px * h_px * 3) as usize);
        for px in rgba.as_chunks::<4>().0 {
            rgb.extend_from_slice(&px[..3]);
        }

        let (is_cmyk, color_data) = if let Some(ref prof) = self.colors.icc_profile_bytes {
            let cm = self.state.settings.color_management.as_ref().unwrap();
            let cmyk = convert_rgb_to_cmyk_icc(prof, &rgb, &cm.intent, cm.preserve_pure_black)?;
            (true, cmyk)
        } else {
            (false, rgb)
        };

        Ok(Some(ImageXObjectSpec {
            width: w_px,
            height: h_px,
            is_cmyk,
            color_data: Arc::new(color_data),
            alpha_data,
        }))
    }

    fn place_image(
        &mut self,
        buf: &mut String,
        img: &ImageElement,
        is_master: bool,
        img_name: &str,
        [w_px, h_px]: [u32; 2],
    ) -> Result<(), String> {
        let img_w_mm = img.original_width.unwrap_or(f64::from(w_px)) * 25.4 / 96.0;
        let img_h_mm = img.original_height.unwrap_or(f64::from(h_px)) * 25.4 / 96.0;
        let fit = calculate_image_fitting(
            [img.x, img.y, img.width, img.height],
            [img_w_mm, img_h_mm],
            &img.fit_mode,
            img.focal_point.as_ref(),
        );

        let _ = writeln!(buf, "q");
        if self.accessible {
            if !img.decorative.unwrap_or(false) && !is_master {
                let alt = img
                    .alt_text
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or("Describe every meaningful image or mark it as decorative before exporting accessible PDF.")?
                    .to_string();
                let mcid = self
                    .next_mcid("Figure", Some(alt), img.y * 1000.0 + img.x)
                    .unwrap_or(0);
                let _ = writeln!(buf, "/Figure << /MCID {mcid} >> BDC");
            } else {
                let _ = writeln!(buf, "/Artifact BMC");
            }
        }
        if let Some(gs) = self
            .colors
            .register_alpha_blend(img.opacity, img.blend_mode.as_deref())
        {
            let _ = writeln!(buf, "/{gs} gs");
        }

        let fx = self.to_pdf_x(img.x);
        let fy_bot = self.to_pdf_y(img.y + img.height);
        let _ = writeln!(
            buf,
            "{fx:.3} {fy_bot:.3} {:.3} {:.3} re W n",
            pt(img.width),
            pt(img.height)
        );
        let dx = self.to_pdf_x(fit.draw_x);
        let dy_bot = self.to_pdf_y(fit.draw_y + fit.draw_h);
        let _ = writeln!(
            buf,
            "{:.3} 0 0 {:.3} {dx:.3} {dy_bot:.3} cm /{img_name} Do",
            pt(fit.draw_w),
            pt(fit.draw_h)
        );

        if img.border_width_mm > 0.0
            && !img.border_color.is_empty()
            && !img.border_color.eq_ignore_ascii_case("transparent")
        {
            let sc = self.colors.resolve_cmyk(Some(&img.border_color));
            emit_stroke_cmyk(buf, sc);
            let _ = writeln!(
                buf,
                "{:.3} w {fx:.3} {fy_bot:.3} {:.3} {:.3} re S",
                pt(img.border_width_mm),
                pt(img.width),
                pt(img.height)
            );
        }

        if self.accessible {
            let _ = writeln!(buf, "EMC");
        }
        let _ = writeln!(buf, "Q");
        Ok(())
    }

    fn draw_table(
        &mut self,
        buf: &mut String,
        table: &TableElement,
        is_master: bool,
    ) -> Result<(), String> {
        let _ = writeln!(buf, "q");
        if let Some(gs) = self
            .colors
            .register_alpha_blend(table.opacity, table.blend_mode.as_deref())
        {
            let _ = writeln!(buf, "/{gs} gs");
        }
        let grp_id = if self.accessible && !table.decorative.unwrap_or(false) && !is_master {
            let gid = format!("table:{}:{}", self.page_idx, table.id);
            self.groups.push(StructGroup {
                id: gid.clone(),
                role: "Table".into(),
                parent_id: None,
                order: table.y * 1000.0 + table.x,
            });
            Some(gid)
        } else {
            if self.accessible {
                let _ = writeln!(buf, "/Artifact BMC");
            }
            None
        };

        let (frames, _) = layout_content_tables(std::slice::from_ref(table), self.fonts);
        if let Some(layout) = frames.first() {
            for row in &layout.rows {
                let tr_id = grp_id.as_ref().map(|tid| {
                    let rid = format!("{tid}:r:{}", row.index);
                    self.groups.push(StructGroup {
                        id: rid.clone(),
                        role: "TR".into(),
                        parent_id: Some(tid.clone()),
                        order: f64::from(row.index as u32),
                    });
                    rid
                });
                for cellbox in &row.cells {
                    let cx = table.x + cellbox.x;
                    let cy = table.y + row.y;
                    let fill = if row.kind == "header" {
                        table.header_fill_color.as_str()
                    } else if row.kind == "footer" {
                        table.footer_fill_color.as_deref().unwrap_or("#f3f4f6")
                    } else if row.index % 2 == 1 {
                        table
                            .alternate_row_color
                            .as_deref()
                            .or(cellbox.cell.fill_color.as_deref())
                            .unwrap_or("transparent")
                    } else {
                        cellbox.cell.fill_color.as_deref().unwrap_or("transparent")
                    };

                    if grp_id.is_some() {
                        let _ = writeln!(buf, "/Artifact BMC");
                    }
                    if !fill.is_empty() && fill != "transparent" && fill != "none" {
                        let fc = self.colors.resolve_cmyk(Some(fill));
                        emit_fill_cmyk(buf, fc, self.options.overprint_black);
                        let px = self.to_pdf_x(cx);
                        let py_bot = self.to_pdf_y(cy + cellbox.height);
                        let _ = writeln!(
                            buf,
                            "{px:.3} {py_bot:.3} {:.3} {:.3} re f",
                            pt(cellbox.width),
                            pt(cellbox.height)
                        );
                    }

                    if table.border_width_mm > 0.0 && table.border_color != "transparent" {
                        let sc = self.colors.resolve_cmyk(Some(&table.border_color));
                        emit_stroke_cmyk(buf, sc);
                        let px = self.to_pdf_x(cx);
                        let py_bot = self.to_pdf_y(cy + cellbox.height);
                        let _ = writeln!(
                            buf,
                            "{:.3} w {px:.3} {py_bot:.3} {:.3} {:.3} re S",
                            pt(table.border_width_mm),
                            pt(cellbox.width),
                            pt(cellbox.height)
                        );
                    }
                    if grp_id.is_some() {
                        let _ = writeln!(buf, "EMC");
                    }

                    let txt_color = if row.kind == "header" {
                        table.header_text_color.as_str()
                    } else if row.kind == "footer" {
                        table.footer_text_color.as_deref().unwrap_or("#111111")
                    } else {
                        cellbox.cell.text_color.as_deref().unwrap_or("#111111")
                    };
                    let leading_mm = table.font_size_pt * 25.4 / 72.0 * 1.35;
                    let pad = table.cell_padding_mm.max(0.5);
                    if let Some(ref rid) = tr_id {
                        let role = if row.kind == "header" { "TH" } else { "TD" };
                        let mut attr_parts = Vec::new();
                        if role == "TH" {
                            attr_parts.push("/Scope /Column".to_string());
                        }
                        if let Some(cs) = cellbox.cell.col_span.filter(|&n| n > 1) {
                            attr_parts.push(format!("/ColSpan {cs}"));
                        }
                        if let Some(rs) = cellbox.cell.row_span.filter(|&n| n > 1) {
                            attr_parts.push(format!("/RowSpan {rs}"));
                        }
                        let attrs = (!attr_parts.is_empty())
                            .then(|| format!(" /A << /O /Table {} >>", attr_parts.join(" ")));
                        let mcid = self
                            .tags
                            .iter()
                            .filter(|t| t.page_idx == self.page_idx)
                            .count() as u32;
                        self.tags.push(StructTag {
                            page_idx: self.page_idx,
                            mcid,
                            role: role.into(),
                            alt: None,
                            parent_group: Some(rid.clone()),
                            attrs,
                            order: cy * 1000.0 + cx,
                        });
                        let _ = writeln!(buf, "/{role} << /MCID {mcid} >> BDC");
                    }
                    for (li, line) in cellbox.lines.iter().enumerate() {
                        let ly = cy + pad + (li as f64 + 0.85) * leading_mm;
                        self.draw_text_run(
                            buf,
                            TextRunDraw {
                                x_mm: cx + pad,
                                y_baseline_mm: ly,
                                text: line,
                                family: &table.font_family,
                                size_pt: table.font_size_pt,
                                bold: row.kind == "header",
                                italic: false,
                                color: txt_color,
                                spot: None,
                            },
                        )?;
                    }
                    if grp_id.is_some() {
                        let _ = writeln!(buf, "EMC");
                    }
                }
            }
        }
        if self.accessible && grp_id.is_none() {
            let _ = writeln!(buf, "EMC");
        }
        let _ = writeln!(buf, "Q");
        Ok(())
    }

    fn draw_text(
        &mut self,
        buf: &mut String,
        frame: &TextElement,
        is_master: bool,
        obstacles: &[CanvasElement],
    ) -> Result<(), String> {
        let _ = writeln!(buf, "q");
        if let Some(gs) = self
            .colors
            .register_alpha_blend(frame.opacity, frame.blend_mode.as_deref())
        {
            let _ = writeln!(buf, "/{gs} gs");
        }

        let rules = recto_layout::story_layout::column_rules(frame);
        let bg_stroke = (!frame.background_color.is_empty()
            && frame.background_color != "transparent"
            && frame.background_color != "none")
            || (frame.border_width_mm > 0.0 && frame.border_color != "transparent")
            || rules.is_some();
        if bg_stroke {
            if self.accessible {
                let _ = writeln!(buf, "/Artifact BMC");
            }
            let px = self.to_pdf_x(frame.x);
            let py_bot = self.to_pdf_y(frame.y + frame.height);
            let has_fill = !frame.background_color.is_empty()
                && frame.background_color != "transparent"
                && frame.background_color != "none";
            if has_fill {
                let fc = self.colors.resolve_cmyk(Some(&frame.background_color));
                emit_fill_cmyk(buf, fc, self.options.overprint_black);
                let _ = writeln!(
                    buf,
                    "{px:.3} {py_bot:.3} {:.3} {:.3} re f",
                    pt(frame.width),
                    pt(frame.height)
                );
            }
            if frame.border_width_mm > 0.0 && frame.border_color != "transparent" {
                let sc = self.colors.resolve_cmyk(Some(&frame.border_color));
                emit_stroke_cmyk(buf, sc);
                let _ = writeln!(
                    buf,
                    "{:.3} w {px:.3} {py_bot:.3} {:.3} {:.3} re S",
                    pt(frame.border_width_mm),
                    pt(frame.width),
                    pt(frame.height)
                );
            }
            if let Some(rules) = rules {
                emit_stroke_cmyk(buf, self.colors.resolve_cmyk(Some(rules.color)));
                let top = self.to_pdf_y(frame.y + rules.top);
                let bottom = self.to_pdf_y(frame.y + rules.bottom);
                let _ = writeln!(buf, "{:.3} w", rules.width_pt);
                for position in rules.positions() {
                    let x = self.to_pdf_x(frame.x + position);
                    let _ = writeln!(buf, "{x:.3} {top:.3} m {x:.3} {bottom:.3} l S");
                }
            }
            if self.accessible {
                let _ = writeln!(buf, "EMC");
            }
        }

        let threaded_hit = self.threaded_layouts.get(&frame.id);
        let mut content = threaded_hit
            .map(|(content, _)| content)
            .or(frame.text_content.as_ref())
            .or(frame.story_content.as_ref())
            .map(Cow::Borrowed)
            .unwrap_or_else(|| {
                let paragraphs = frame
                    .raw_story_text
                    .as_deref()
                    .unwrap_or(&frame.text)
                    .split('\n')
                    .map(|line| {
                        let grep_segs = segment_text_with_grep(
                            line,
                            frame.grep_styles.as_deref(),
                            Some(&frame.color),
                        );
                        let runs = grep_segs
                            .into_iter()
                            .map(|seg| recto_core::model::types::StoryRun {
                                text: format_open_type_text(
                                    &seg.text,
                                    frame.open_type_features.as_ref(),
                                ),
                                bold: seg.bold,
                                italic: seg.italic,
                                color: seg.color,
                                ..Default::default()
                            })
                            .collect();
                        recto_core::model::types::StoryParagraph {
                            style_id: frame.paragraph_style_id.clone(),
                            runs,
                            ..Default::default()
                        }
                    })
                    .collect();
                Cow::Owned(StoryContent {
                    version: 1,
                    paragraphs,
                })
            });

        let has_dynamic_tokens = content
            .paragraphs
            .iter()
            .flat_map(|para| &para.runs)
            .any(|run| run.text.contains("{{page}}") || run.text.contains("{{title}}"));
        if has_dynamic_tokens {
            let page_num_str = self.page_label;
            for run in content
                .to_mut()
                .paragraphs
                .iter_mut()
                .flat_map(|para| &mut para.runs)
            {
                if run.text.contains("{{page}}") {
                    run.text = run.text.replace("{{page}}", page_num_str);
                }
                if run.text.contains("{{title}}") {
                    run.text = run.text.replace("{{title}}", &self.state.settings.title);
                }
            }
        }

        let opts = StoryLayoutOptions {
            obstacles,
            position_text: true,
            baseline_grid: Some(&self.state.settings.baseline_grid),
        };
        let char_styles = self.state.character_styles.as_deref().unwrap_or(&[]);
        let preview = threaded_hit
            .filter(|_| !has_dynamic_tokens && obstacles.is_empty())
            .map(|(_, layout)| Cow::Borrowed(layout))
            .unwrap_or_else(|| {
                Cow::Owned(layout_story_paragraphs(
                    &content.paragraphs,
                    frame,
                    &self.state.paragraph_styles,
                    char_styles,
                    self.fonts,
                    0.0,
                    &opts,
                ))
            });
        let note_comp = compose_footnotes(
            &self.state.settings,
            frame,
            &content,
            &preview.lines,
            &self.state.settings.footnotes,
            &[],
            self.fonts,
        );
        let composed = if note_comp.reserved_height > 0.0 {
            Cow::Owned(layout_story_paragraphs(
                &content.paragraphs,
                frame,
                &self.state.paragraph_styles,
                char_styles,
                self.fonts,
                note_comp.reserved_height,
                &opts,
            ))
        } else {
            preview
        };

        if !is_master {
            if let Some(trace) = &mut self.trace {
                trace.push(PdfFrameLayout {
                    page_label: self.page_label.to_owned(),
                    lines: composed
                        .lines
                        .iter()
                        .map(|line| line.segments.iter().map(|s| s.text.as_str()).collect())
                        .collect(),
                    overset: composed.overset,
                    styles: content
                        .paragraphs
                        .iter()
                        .map(|p| p.style_id.clone())
                        .collect(),
                });
            }
        }
        let default_role = frame
            .paragraph_style_id
            .as_deref()
            .and_then(|sid| self.state.paragraph_styles.iter().find(|s| s.id == sid))
            .and_then(|s| s.pdf_tag.as_deref())
            .or(frame.reading_role.as_deref())
            .unwrap_or("P");

        if self.accessible && !frame.decorative.unwrap_or(false) && !is_master {
            let mut para_idx = 0usize;
            let mut para_end = content
                .paragraphs
                .first()
                .map_or(0, |p| p.runs.iter().map(|r| r.text.chars().count()).sum());
            let mut current_mcid: Option<(usize, u32)> = None;

            for line in &composed.lines {
                while para_idx + 1 < content.paragraphs.len() && line.start > para_end {
                    para_idx += 1;
                    para_end += 1 + content.paragraphs[para_idx]
                        .runs
                        .iter()
                        .map(|r| r.text.chars().count())
                        .sum::<usize>();
                }
                if current_mcid.is_none_or(|(pi, _)| pi != para_idx) {
                    if current_mcid.is_some() {
                        let _ = writeln!(buf, "EMC");
                    }
                    let role = resolve_para_pdf_tag(
                        &content.paragraphs[para_idx],
                        &self.state.paragraph_styles,
                        default_role,
                    );
                    let mcid = self
                        .next_mcid(&role, None, frame.y * 1000.0 + frame.x + para_idx as f64)
                        .unwrap_or(0);
                    let _ = writeln!(buf, "/{role} << /MCID {mcid} >> BDC");
                    current_mcid = Some((para_idx, mcid));
                }
                for seg in coalesce_line_segments(&line.segments) {
                    let base_y = frame.y + line.y + line.height * 0.72 + seg.baseline_offset_mm;
                    self.draw_text_run(
                        buf,
                        TextRunDraw {
                            x_mm: frame.x + seg.x,
                            y_baseline_mm: base_y,
                            text: &seg.text,
                            family: &seg.style.font_family,
                            size_pt: seg.style.font_size_pt,
                            bold: seg.style.bold,
                            italic: seg.style.italic,
                            color: &seg.style.color,
                            spot: frame.spot_color.as_deref(),
                        },
                    )?;
                }
            }
            if current_mcid.is_some() {
                let _ = writeln!(buf, "EMC");
            }
        } else {
            if self.accessible {
                let _ = writeln!(buf, "/Artifact BMC");
            }
            for line in &composed.lines {
                for seg in coalesce_line_segments(&line.segments) {
                    let base_y = frame.y + line.y + line.height * 0.72 + seg.baseline_offset_mm;
                    self.draw_text_run(
                        buf,
                        TextRunDraw {
                            x_mm: frame.x + seg.x,
                            y_baseline_mm: base_y,
                            text: &seg.text,
                            family: &seg.style.font_family,
                            size_pt: seg.style.font_size_pt,
                            bold: seg.style.bold,
                            italic: seg.style.italic,
                            color: &seg.style.color,
                            spot: frame.spot_color.as_deref(),
                        },
                    )?;
                }
            }
            if self.accessible {
                let _ = writeln!(buf, "EMC");
            }
        }

        if !note_comp.lines.is_empty() {
            let fsize = self
                .state
                .settings
                .footnote_settings
                .as_ref()
                .and_then(|s| s.font_size_pt)
                .unwrap_or(8.0);
            let ffamily = self
                .state
                .settings
                .footnote_settings
                .as_ref()
                .and_then(|s| s.font_family.as_deref())
                .unwrap_or(&frame.font_family);
            let pad = frame.padding_mm.max(0.0);
            let base_note_y = frame.height - pad - note_comp.reserved_height + 3.0;
            let mut ruled_columns = std::collections::HashSet::new();
            for nl in &note_comp.lines {
                if ruled_columns.insert(nl.column) {
                    let x = pad + nl.x;
                    if let Some((end, y, stroke)) = recto_layout::story_layout::footnote_rule(
                        self.state.settings.footnote_settings.as_ref(),
                        frame,
                        x,
                        base_note_y + nl.y,
                    ) {
                        if self.accessible {
                            let _ = writeln!(buf, "/Artifact BMC");
                        }
                        emit_stroke_cmyk(buf, self.colors.resolve_cmyk(Some(&frame.color)));
                        let y = self.to_pdf_y(frame.y + y);
                        let a = self.to_pdf_x(frame.x + x);
                        let b = self.to_pdf_x(frame.x + end);
                        let _ = writeln!(buf, "{stroke:.3} w {a:.3} {y:.3} m {b:.3} {y:.3} l S");
                        if self.accessible {
                            let _ = writeln!(buf, "EMC");
                        }
                    }
                }
                if self.accessible && !frame.decorative.unwrap_or(false) && !is_master {
                    let mcid = self
                        .next_mcid("Note", None, frame.y * 1000.0 + frame.x + nl.y)
                        .unwrap_or(0);
                    let _ = writeln!(buf, "/Note << /MCID {mcid} >> BDC");
                } else if self.accessible {
                    let _ = writeln!(buf, "/Artifact BMC");
                }
                self.draw_text_run(
                    buf,
                    TextRunDraw {
                        x_mm: frame.x + pad + nl.x,
                        y_baseline_mm: frame.y + base_note_y + nl.y + fsize * 25.4 / 72.0,
                        text: &nl.text,
                        family: ffamily,
                        size_pt: fsize,
                        bold: false,
                        italic: false,
                        color: &frame.color,
                        spot: None,
                    },
                )?;
                if self.accessible {
                    let _ = writeln!(buf, "EMC");
                }
            }
        }

        let _ = writeln!(buf, "Q");
        let _ = NoteContinuation {
            note: recto_core::model::types::Footnote {
                kind: None,
                anchor_version: None,
                id: String::new(),
                number: 0,
                text: String::new(),
                element_id: None,
                page_id: None,
            },
            rows: Vec::new(),
            started: false,
        };
        Ok(())
    }
}

fn coalesce_line_segments(segments: &[StorySegment]) -> Vec<StorySegment> {
    let mut out: Vec<StorySegment> = Vec::with_capacity(segments.len());
    for seg in segments {
        if let Some(last) = out.last_mut() {
            let same_style = last.baseline_offset_mm == seg.baseline_offset_mm
                && last.style.font_family == seg.style.font_family
                && (last.style.font_size_pt - seg.style.font_size_pt).abs() < 1e-4
                && last.style.color == seg.style.color
                && (last.style.letter_spacing_pt - seg.style.letter_spacing_pt).abs() < 1e-4
                && last.style.bold == seg.style.bold
                && last.style.italic == seg.style.italic
                && last.style.underline == seg.style.underline;
            let max_gap = (last.style.font_size_pt * 25.4 / 72.0 * 0.6).max(1.2);
            let gap = seg.x - (last.x + last.width);
            if same_style && gap >= -0.2 && gap <= max_gap {
                if gap > (last.style.font_size_pt * 25.4 / 72.0 * 0.15)
                    && !last.text.ends_with(' ')
                    && !seg.text.starts_with(' ')
                {
                    last.text.push(' ');
                }
                last.text.push_str(&seg.text);
                last.width = (seg.x + seg.width) - last.x;
                continue;
            }
        }
        out.push(seg.clone());
    }
    out
}

fn resolve_para_pdf_tag(
    para: &recto_core::model::types::StoryParagraph,
    styles: &[ParagraphStyle],
    fallback_role: &str,
) -> String {
    let style_tag = para
        .style_id
        .as_deref()
        .and_then(|sid| styles.iter().find(|s| s.id == sid))
        .and_then(|s| s.pdf_tag.as_deref());
    let st = resolve_paragraph_style(para, styles);
    let _ = st;
    match style_tag.unwrap_or(fallback_role) {
        r @ ("H1" | "H2" | "H3" | "H4" | "H5" | "H6" | "P" | "BlockQuote" | "Caption") => {
            r.to_string()
        }
        "LI" => "P".into(),
        _ => "P".into(),
    }
}

struct MarksSpec<'b> {
    width_mm: f64,
    height_mm: f64,
    origin_mm: f64,
    media_h_mm: f64,
    bleed_mm: f64,
    page_num: u32,
    title: &'b str,
    accessible: bool,
}

fn emit_printer_marks(buf: &mut String, spec: &MarksSpec<'_>, options: &PdfExportOptions) {
    let MarksSpec {
        width_mm,
        height_mm,
        origin_mm,
        media_h_mm,
        bleed_mm,
        page_num,
        title,
        accessible,
    } = *spec;
    let _ = writeln!(buf, "q");
    if accessible {
        let _ = writeln!(buf, "/Artifact BMC");
    }
    let trim_x0 = pt(origin_mm);
    let trim_x1 = pt(origin_mm + width_mm);
    let trim_y_top = pt(media_h_mm - origin_mm);
    let trim_y_bot = pt(media_h_mm - (origin_mm + height_mm));
    let off = pt(bleed_mm + 2.0);
    let len = pt(5.0);

    let _ = writeln!(buf, "0 0 0 1 K 0.25 w");
    if options.include_crop_marks {
        for (tx, sx) in [(trim_x0, -1.0), (trim_x1, 1.0)] {
            for (ty, sy) in [(trim_y_top, 1.0), (trim_y_bot, -1.0)] {
                let hx1 = tx + sx * off;
                let hx2 = hx1 + sx * len;
                let vy1 = ty + sy * off;
                let vy2 = vy1 + sy * len;
                let _ = writeln!(buf, "{hx1:.3} {ty:.3} m {hx2:.3} {ty:.3} l S");
                let _ = writeln!(buf, "{tx:.3} {vy1:.3} m {tx:.3} {vy2:.3} l S");
            }
        }
    }
    if options.include_registration_marks {
        let r = pt(2.0);
        let cx = (trim_x0 + trim_x1) / 2.0;
        let cy = trim_y_top + pt(bleed_mm + 5.0);
        let _ = writeln!(
            buf,
            "{:.3} {cy:.3} m {:.3} {cy:.3} l S {cx:.3} {:.3} m {cx:.3} {:.3} l S",
            cx - r,
            cx + r,
            cy - r,
            cy + r
        );
    }
    if options.include_color_bars {
        let bar_y = trim_y_top + pt(bleed_mm + 3.0);
        for (i, [c, m, y, k]) in [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ]
        .iter()
        .enumerate()
        {
            let bx = trim_x0 + pt(i as f64 * 4.5);
            let _ = writeln!(buf, "{c} {m} {y} {k} k {bx:.3} {bar_y:.3} 10 10 re f");
        }
    }
    let _ = (page_num, title);
    if accessible {
        let _ = writeln!(buf, "EMC");
    }
    let _ = writeln!(buf, "Q");
}

pub fn export_document_to_pdf_bytes(
    state: &ProjectState,
    options: &PdfExportOptions,
    fonts: &FontManager,
) -> Result<PdfExportResult, String> {
    export_document_to_pdf_from_spreads(state, &state.spreads, options, fonts)
}

/// Exports with shared or owned spread storage and metadata from the same snapshot.
pub fn export_document_to_pdf_from_spreads(
    state: &ProjectState,
    spreads: &[impl std::borrow::Borrow<Spread>],
    options: &PdfExportOptions,
    fonts: &FontManager,
) -> Result<PdfExportResult, String> {
    render_document(state, spreads, options, fonts, None)
}

/// Optional parity evidence from the actual final, positioned PDF composition.
/// Normal production exports do not retain an extra copy of a manuscript.
#[derive(Debug, PartialEq, Eq)]
pub struct PdfFrameLayout {
    pub page_label: String,
    pub lines: Vec<String>,
    pub overset: bool,
    pub styles: Vec<Option<String>>,
}

pub fn export_document_to_pdf_with_layout(
    state: &ProjectState,
    options: &PdfExportOptions,
    fonts: &FontManager,
) -> Result<(PdfExportResult, Vec<PdfFrameLayout>), String> {
    let mut frames = Vec::new();
    let result = render_document(state, &state.spreads, options, fonts, Some(&mut frames))?;
    Ok((result, frames))
}

fn render_document(
    state: &ProjectState,
    spreads: &[impl std::borrow::Borrow<Spread>],
    options: &PdfExportOptions,
    fonts: &FontManager,
    mut trace: Option<&mut Vec<PdfFrameLayout>>,
) -> Result<PdfExportResult, String> {
    let is_pdfx1a = options.press_standard.as_deref() == Some("pdfx1a-2003");
    let is_pdfx4 = options.press_standard.as_deref() == Some("pdfx4");
    if let Some(ref std) = options.press_standard {
        if std != "pdfx1a-2003" && std != "pdfx4" {
            return Err("Unsupported PDF/X target.".into());
        }
        if options.tagged || options.accessibility.is_some() {
            return Err("Export separate accessible screen and PDF/X print editions.".into());
        }
        if is_pdfx4 && options.transparency.as_deref() == Some("flatten") {
            return Err(
                "Use the PDF/X-1a target for flattened output or PDF/X-4 for live transparency."
                    .into(),
            );
        }
    }
    let accessible = options.accessibility.as_deref() == Some("pdfua1") || options.tagged;
    if let Some(ref acc) = options.accessibility {
        if acc != "pdfua1" {
            return Err("Only PDF/UA-1 output is supported.".into());
        }
        if options.spread_range.is_some() {
            return Err("Accessible PDF exports the entire publication.".into());
        }
    }
    let flatten = is_pdfx1a || options.transparency.as_deref() == Some("flatten");
    if flatten && accessible {
        return Err("Use separate tagged screen and flattened print exports.".into());
    }
    let strict_fonts = is_pdfx1a || is_pdfx4 || accessible;

    if (is_pdfx1a || is_pdfx4) && state.settings.title.trim().is_empty() {
        return Err("Set a document title before preparing PDF/X.".into());
    }
    if accessible && state.settings.title.trim().is_empty() {
        return Err("Accessible PDF requires a document title.".into());
    }
    if is_pdfx1a || is_pdfx4 {
        let cm = state
            .settings
            .color_management
            .as_ref()
            .filter(|c| c.convert_pdf)
            .ok_or(
                "PDF/X preparation requires a CMYK output ICC profile and enabled PDF conversion.",
            )?;
        let prof_bytes = decode_base64(&cm.output_profile.data)?;
        let header = recto_layout::color::inspect_icc_header(&prof_bytes)?;
        if is_pdfx1a && header.version != 2 {
            return Err("PDF/X-1a:2003 requires an ICC v2 output profile.".into());
        }
    }

    let mut colors = PdfColorContext::from_state(state, options.overprint_black)?;
    let include_marks = options.include_crop_marks
        || options.include_registration_marks
        || options.include_color_bars
        || options.include_slug_text;
    let bleed_mm = if options.include_bleed || include_marks {
        state.settings.bleed_mm
    } else {
        0.0
    };
    let inset_mm = if include_marks { 17.0 } else { 0.0 };
    let bleed_inset_mm = if include_marks {
        (17.0 - state.settings.bleed_mm).max(0.0)
    } else {
        0.0
    };
    let page_w_mm = state.settings.width_mm;
    let page_h_mm = state.settings.height_mm;
    let media_w_mm = page_w_mm + inset_mm * 2.0;
    let media_h_mm = page_h_mm + inset_mm * 2.0;

    let spread_indices: Vec<usize> = options
        .spread_range
        .clone()
        .unwrap_or_else(|| (0..spreads.len()).collect());

    let mut pages_data: Vec<PageElements<'_>> = Vec::new();
    for &si in &spread_indices {
        let Some(spread) = spreads.get(si).map(std::borrow::Borrow::borrow) else {
            continue;
        };
        for page in &spread.pages {
            let elements = resolve_page_elements(state, spread, page);
            pages_data.push((page, elements));
        }
    }

    let elements_on_requested_pages = || {
        pages_data
            .iter()
            .flat_map(|(_, elements)| elements.iter().map(|(element, _)| *element))
    };
    // A proof of independent frames has no need to inspect stories on
    // unrelated spreads. Threaded frames can inherit content from elsewhere.
    let independent_proof = options.visual_proof
        && !strict_fonts
        && options.spread_range.is_some()
        && !elements_on_requested_pages().any(|element| {
            matches!(element, CanvasElement::Text(frame)
                if frame.prev_frame_id.is_some() || frame.next_frame_id.is_some())
        });
    let mut used_families = if independent_proof {
        collect_fonts_from_elements(state, elements_on_requested_pages())
    } else {
        collect_font_families(state, spreads)
    };
    used_families.sort();
    let mut pdf_fonts = PdfFontRegistry::new();
    let mut warnings = pdf_fonts.register_manager_fonts(fonts, &used_families, strict_fonts)?;
    if accessible {
        for fam in &used_families {
            if !pdf_fonts.has_embedded_font(fam) {
                return Err(format!(
                    "Accessible PDF requires an embedded font for “{fam}”."
                ));
            }
        }
    }

    // Optional booklet imposition sheet ordering:
    if let Some(ref bmode) = options.booklet {
        let mode = match bmode.as_str() {
            "2up" => 2,
            "mini-zine" => 3,
            _ => 0,
        };
        let panel_count = if mode == 3 { 8 } else { 2 };
        if let Some(plan) = plan_imposition(pages_data.len() as u32, mode, 16) {
            let ordered: Vec<_> = (0..plan.side_count())
                .filter_map(|s| plan.side(s))
                .flat_map(|side| side.panels.into_iter().take(panel_count))
                .filter_map(|pnum| {
                    (pnum > 0)
                        .then(|| pages_data.get(pnum as usize - 1).cloned())
                        .flatten()
                })
                .collect();
            if !ordered.is_empty() {
                pages_data = ordered;
            }
        }
    }

    let mut page_streams: Vec<String> = Vec::with_capacity(pages_data.len());
    let mut page_images: Vec<PageImages> = Vec::with_capacity(pages_data.len());
    let mut shared_images = SharedImages::default();
    let mut tags: Vec<StructTag> = Vec::new();
    let mut groups: Vec<StructGroup> = Vec::new();

    let mut threaded_layouts: HashMap<String, (StoryContent, StoryCompositionResult)> =
        HashMap::new();
    let char_styles_global = state.character_styles.as_deref().unwrap_or(&[]);
    let thread_opts = StoryLayoutOptions {
        obstacles: &[],
        position_text: true,
        baseline_grid: Some(&state.settings.baseline_grid),
    };
    let requested_frames: HashSet<_> = pages_data
        .iter()
        .flat_map(|(_, elements)| elements)
        .filter_map(|(element, _)| match element {
            CanvasElement::Text(frame) => Some(frame.id.as_str()),
            _ => None,
        })
        .collect();
    let story_spreads = if independent_proof {
        &spreads[..0]
    } else {
        spreads
    };
    let frame_index = recto_core::story::index_story_frames(story_spreads);
    for sp in story_spreads.iter().map(std::borrow::Borrow::borrow) {
        for el in &sp.elements {
            if let CanvasElement::Text(head) = el {
                if head.prev_frame_id.is_none() && head.next_frame_id.is_some() {
                    let chain = recto_core::story::story_frames_from_index(&frame_index, &head.id);
                    let Some(last) = chain
                        .iter()
                        .rposition(|frame| requested_frames.contains(frame.id.as_str()))
                    else {
                        continue;
                    };
                    if chain.len() > 1
                        && chain[1..].iter().any(|f| {
                            f.text.is_empty()
                                && f.text_content.is_none()
                                && f.story_content.is_none()
                        })
                    {
                        let head_content = recto_core::references::content_of(head);
                        let flowed = reflow_story_frames(
                            &chain[..=last],
                            &head_content,
                            &state.paragraph_styles,
                            char_styles_global,
                            fonts,
                            &thread_opts,
                        );
                        let paragraphs = StoryParagraphIndex::new(&head_content);
                        for fl in flowed
                            .into_iter()
                            .filter(|layout| requested_frames.contains(layout.frame_id.as_str()))
                        {
                            let sliced = StoryContent {
                                version: head_content.version,
                                paragraphs: paragraphs.slice(fl.start, fl.end),
                            };
                            let comp = StoryCompositionResult {
                                lines: fl.lines,
                                consumed: fl.end.saturating_sub(fl.start),
                                overset: fl.overset,
                            };
                            threaded_layouts.insert(fl.frame_id, (sliced, comp));
                        }
                    }
                }
            }
        }
    }

    for (p_idx, (page, elements)) in pages_data.iter().enumerate() {
        let page_label = recto_core::story::format_page_label(page, page.page_number);
        let mut buf = String::new();
        let mut imgs = Vec::new();
        let wrap_elements: Vec<CanvasElement> = elements
            .iter()
            .map(|(element, _)| *element)
            .filter(|element| has_text_wrap(element))
            .cloned()
            .collect();

        {
            let mut env = PageRenderEnv {
                state,
                fonts,
                pdf_fonts: &mut pdf_fonts,
                colors: &mut colors,
                images: &mut imgs,
                shared_images: &mut shared_images,
                tags: &mut tags,
                groups: &mut groups,
                options,
                threaded_layouts: &threaded_layouts,
                origin_mm: inset_mm,
                media_h_mm,
                page_idx: p_idx,
                page_label: &page_label,
                trace: trace.as_deref_mut(),
                accessible,
                strict_fonts,
            };
            for (el, is_master) in elements {
                match el {
                    CanvasElement::Text(t) => {
                        env.draw_text(&mut buf, t, *is_master, &wrap_elements)?
                    }
                    CanvasElement::Image(img) => env.draw_image(&mut buf, img, *is_master)?,
                    CanvasElement::Shape(sh) => env.draw_shape(&mut buf, sh, *is_master)?,
                    CanvasElement::Table(tbl) => env.draw_table(&mut buf, tbl, *is_master)?,
                    CanvasElement::Path(p) => env.draw_path(&mut buf, p, *is_master)?,
                }
            }
        }

        if include_marks {
            emit_printer_marks(
                &mut buf,
                &MarksSpec {
                    width_mm: page_w_mm,
                    height_mm: page_h_mm,
                    origin_mm: inset_mm,
                    media_h_mm,
                    bleed_mm,
                    page_num: page.page_number,
                    title: &state.settings.title,
                    accessible,
                },
                options,
            );
        }
        page_streams.push(buf);
        page_images.push(imgs);
    }

    if accessible {
        validate_heading_hierarchy(&tags)?;
    }

    // Serialize initial PDF (used directly when not flattening, or as vector source when flattening).
    let version = if accessible {
        PdfVersion::V1_7
    } else if is_pdfx4 || !flatten {
        PdfVersion::V1_6
    } else {
        PdfVersion::V1_4
    };

    let live_bytes = serialize_complete_pdf(
        state,
        &pages_data,
        options,
        &colors,
        &pdf_fonts,
        &page_streams,
        &page_images,
        &tags,
        &groups,
        [
            media_w_mm,
            media_h_mm,
            inset_mm,
            bleed_inset_mm,
            page_w_mm,
            page_h_mm,
        ],
        version,
        accessible,
        true,
        is_pdfx1a,
        is_pdfx4,
    )?;

    if !flatten {
        let _ = count_pdf_pages;
        let _ = render_pdf_page_rgba;
        return Ok(PdfExportResult {
            bytes: live_bytes,
            page_count: page_streams.len(),
            warnings,
        });
    }

    // Flatten transparent regions via pure-Rust `hayro` + `moxcms` into DeviceCMYK raster tiles.
    let prof_bytes = colors
        .icc_profile_bytes
        .clone()
        .ok_or("CMYK ICC profile missing during transparency flattening.")?;
    let cm = state.settings.color_management.as_ref().unwrap();
    let media_w_pt = pt(media_w_mm);
    let media_h_pt = pt(media_h_mm);
    let scale_px = options.flatten_dpi / 72.0;

    let gs_re = regex::Regex::new(r"/GS_\d+_[A-Za-z]+ gs\s*").map_err(|e| e.to_string())?;
    let mut flattened_streams = page_streams.clone();
    let mut flattened_images = Vec::with_capacity(page_images.len());
    let mut opaque_images = HashMap::new();
    for (p_idx, imgs) in page_images.into_iter().enumerate() {
        let els: Vec<&CanvasElement> = pages_data[p_idx].1.iter().map(|(e, _)| *e).collect();
        let regions =
            plan_page_flatten_regions(&els, media_w_pt, media_h_pt, inset_mm, options.flatten_dpi)?;
        let mut p_imgs = Vec::new();
        for (name, mut spec) in imgs {
            if spec.alpha_data.is_some() {
                let key = Arc::as_ptr(&spec.color_data);
                spec = Arc::clone(opaque_images.entry(key).or_insert_with(|| {
                    Arc::new(ImageXObjectSpec {
                        width: spec.width,
                        height: spec.height,
                        is_cmyk: spec.is_cmyk,
                        color_data: Arc::clone(&spec.color_data),
                        alpha_data: None,
                    })
                }));
            }
            p_imgs.push((name, spec));
        }
        if !regions.is_empty() {
            let tiles = rasterize_flatten_tiles(
                live_bytes.clone(),
                p_idx,
                &regions,
                options.flatten_dpi,
                &prof_bytes,
                &cm.intent,
                cm.preserve_pure_black,
            )?;
            let mut prefix = format!("q 0 0 {media_w_pt:.3} {media_h_pt:.3} re\n");
            for r in &regions {
                let rx = f64::from(r.x) / scale_px;
                let ry = media_h_pt - f64::from(r.y + r.height) / scale_px;
                let rw = f64::from(r.width) / scale_px;
                let rh = f64::from(r.height) / scale_px;
                let _ = writeln!(prefix, "{rx:.3} {ry:.3} {rw:.3} {rh:.3} re");
            }
            let _ = writeln!(prefix, "W* n");
            let mut suffix = String::from("Q\n");
            for (ti, tile) in tiles.into_iter().enumerate() {
                let tname = format!("RectoFlat_{p_idx}_{ti}");
                let PixelRect {
                    x,
                    y,
                    width,
                    height,
                } = tile.rect;
                let tx = f64::from(x) / scale_px;
                let ty = media_h_pt - f64::from(y + height) / scale_px;
                let tw = f64::from(width) / scale_px;
                let th = f64::from(height) / scale_px;
                let _ = writeln!(
                    suffix,
                    "q {tw:.3} 0 0 {th:.3} {tx:.3} {ty:.3} cm /{tname} Do Q"
                );
                p_imgs.push((
                    tname,
                    Arc::new(ImageXObjectSpec {
                        width: width as u32,
                        height: height as u32,
                        is_cmyk: true,
                        color_data: Arc::new(tile.cmyk_bytes),
                        alpha_data: None,
                    }),
                ));
            }
            let stripped = gs_re.replace_all(&flattened_streams[p_idx], "");
            flattened_streams[p_idx] = format!("{prefix}{stripped}\n{suffix}");
        } else {
            flattened_streams[p_idx] = gs_re
                .replace_all(&flattened_streams[p_idx], "")
                .into_owned();
        }
        flattened_images.push(p_imgs);
    }

    let flat_bytes = serialize_complete_pdf(
        state,
        &pages_data,
        options,
        &colors,
        &pdf_fonts,
        &flattened_streams,
        &flattened_images,
        &tags,
        &groups,
        [
            media_w_mm,
            media_h_mm,
            inset_mm,
            bleed_inset_mm,
            page_w_mm,
            page_h_mm,
        ],
        PdfVersion::V1_4,
        false,
        false,
        is_pdfx1a,
        false,
    )?;

    warnings.push("Transparent artwork flattened to CMYK tiles at press resolution.".into());
    Ok(PdfExportResult {
        bytes: flat_bytes,
        page_count: flattened_streams.len(),
        warnings,
    })
}

#[allow(clippy::too_many_arguments)]
fn serialize_complete_pdf(
    state: &ProjectState,
    pages: &[PageElements<'_>],
    options: &PdfExportOptions,
    colors: &PdfColorContext,
    pdf_fonts: &PdfFontRegistry,
    page_streams: &[String],
    page_images: &[PageImages],
    tags: &[StructTag],
    groups: &[StructGroup],
    dims_mm: [f64; 6], // [media_w, media_h, trim_inset, bleed_inset, trim_w, trim_h]
    version: PdfVersion,
    accessible: bool,
    allow_live_transparency: bool,
    is_pdfx1a: bool,
    is_pdfx4: bool,
) -> Result<Vec<u8>, String> {
    let mut store = PdfObjectStore::new();
    let catalog_id = store.alloc();
    let pages_id = store.alloc();

    let font_res = pdf_fonts.write_font_resources(&mut store)?;
    let media_w = pt(dims_mm[0]);
    let media_h = pt(dims_mm[1]);
    let trim_x0 = pt(dims_mm[2]);
    let trim_y0 = pt(dims_mm[2]);
    let trim_x1 = trim_x0 + pt(dims_mm[4]);
    let trim_y1 = trim_y0 + pt(dims_mm[5]);
    let bleed_x0 = pt(dims_mm[3]);
    let bleed_y0 = pt(dims_mm[3]);
    let bleed_x1 = bleed_x0 + pt(dims_mm[4] + (dims_mm[2] - dims_mm[3]) * 2.0);
    let bleed_y1 = bleed_y0 + pt(dims_mm[5] + (dims_mm[2] - dims_mm[3]) * 2.0);

    let mut page_ids = Vec::with_capacity(page_streams.len());
    let mut image_ids = HashMap::new();
    for (p_idx, (stream, imgs)) in page_streams.iter().zip(page_images.iter()).enumerate() {
        let page_id = store.alloc();
        page_ids.push(page_id);
        let content_id = store.push_stream("", stream.as_bytes(), options.compress);

        let mut xobj_entries = Vec::new();
        for (name, spec) in imgs {
            let key = Arc::as_ptr(spec);
            if let Some(id) = image_ids.get(&key) {
                xobj_entries.push(format!("/{name} {id} 0 R"));
                continue;
            }
            let smask_entry = if let Some(ref alpha) = spec.alpha_data {
                let smask_id = store.push_stream(
                    &format!(
                        "/Type /XObject /Subtype /Image /Width {} /Height {} /ColorSpace /DeviceGray /BitsPerComponent 8",
                        spec.width, spec.height
                    ),
                    alpha,
                    true,
                );
                format!(" /SMask {smask_id} 0 R")
            } else {
                String::new()
            };
            let cs = if spec.is_cmyk {
                "/DeviceCMYK"
            } else {
                "/DeviceRGB"
            };
            let img_id = store.push_stream(
                &format!(
                    "/Type /XObject /Subtype /Image /Width {} /Height {} /ColorSpace {cs} /BitsPerComponent 8{smask_entry}",
                    spec.width, spec.height
                ),
                &spec.color_data,
                true,
            );
            xobj_entries.push(format!("/{name} {img_id} 0 R"));
            image_ids.insert(key, img_id);
        }
        let xobj_res = if xobj_entries.is_empty() {
            String::new()
        } else {
            format!("/XObject << {} >>", xobj_entries.join(" "))
        };

        let (gs_res, cs_res, sh_res) =
            colors.write_page_color_resources(&mut store, p_idx, allow_live_transparency);
        let resources = format!(
            "<< /ProcSet [/PDF /Text /ImageB /ImageC /ImageI] {font_res} {xobj_res} {gs_res} {cs_res} {sh_res} >>"
        );
        let res_id = store.push(resources.into_bytes());

        let group_entry = if is_pdfx4 || (allow_live_transparency && !accessible) {
            " /Group << /Type /Group /S /Transparency /CS /DeviceCMYK >>"
        } else {
            ""
        };
        let struct_entries = if accessible {
            format!(" /StructParents {p_idx} /Tabs /S")
        } else {
            String::new()
        };

        store.set(
            page_id,
            format!(
                "<< /Type /Page /Parent {pages_id} 0 R /MediaBox [0 0 {media_w:.3} {media_h:.3}] /BleedBox [{bleed_x0:.3} {bleed_y0:.3} {bleed_x1:.3} {bleed_y1:.3}] /TrimBox [{trim_x0:.3} {trim_y0:.3} {trim_x1:.3} {trim_y1:.3}] /Resources {res_id} 0 R /Contents {content_id} 0 R{group_entry}{struct_entries} >>"
            )
            .into_bytes(),
        );
    }

    let kids: Vec<String> = page_ids.iter().map(|id| format!("{id} 0 R")).collect();
    store.set(
        pages_id,
        format!(
            "<< /Type /Pages /Kids [{}] /Count {} >>",
            kids.join(" "),
            page_ids.len()
        )
        .into_bytes(),
    );

    let mut catalog_extra = String::new();
    if pages.iter().any(|(p, _)| p.section.is_some()) {
        catalog_extra.push_str(" /PageLabels << /Nums [");
        for (i, (page, _)) in pages.iter().enumerate() {
            let label = recto_core::story::format_page_label(page, page.page_number);
            let _ = write!(
                catalog_extra,
                "{i} << /P <{}> >> ",
                format_pdf_text_title(&label)
            );
        }
        catalog_extra.push_str("] >>");
    }
    if let Some(ref icc) = colors.icc_profile_bytes {
        let prof_id = store.push_stream("/N 4 /Alternate /DeviceCMYK", icc, true);
        let desc = escape_pdf_literal(&colors.icc_description);
        let intent_id = store.push(
            format!(
                "<< /Type /OutputIntent /S /GTS_PDFX /OutputConditionIdentifier (Custom) /Info ({desc}) /DestOutputProfile {prof_id} 0 R >>"
            )
            .into_bytes(),
        );
        let _ = write!(catalog_extra, " /OutputIntents [{intent_id} 0 R]");
    }

    if accessible {
        let struct_root_id = store.alloc();
        let doc_elem_id = store.alloc();
        let mut parent_nums = Vec::new();
        let mut root_children: Vec<(f64, u32)> = Vec::new();
        let mut group_ids: HashMap<&str, u32> = HashMap::new();
        let mut group_kids: HashMap<&str, Vec<(f64, u32)>> = HashMap::new();

        for g in groups {
            let gid = store.alloc();
            group_ids.insert(&g.id, gid);
            group_kids.insert(&g.id, Vec::new());
        }
        for g in groups {
            let gid = group_ids[g.id.as_str()];
            if let Some(ref pid) = g.parent_id {
                if let Some(vec) = group_kids.get_mut(pid.as_str()) {
                    vec.push((g.order, gid));
                }
            } else {
                root_children.push((g.order, gid));
            }
        }

        for (p_idx, &page_id) in page_ids.iter().enumerate() {
            let mut p_refs = Vec::new();
            for tag in tags.iter().filter(|t| t.page_idx == p_idx) {
                let parent = tag
                    .parent_group
                    .as_deref()
                    .and_then(|g| group_ids.get(g).copied())
                    .unwrap_or(doc_elem_id);
                let alt_entry = tag
                    .alt
                    .as_deref()
                    .map(|a| format!(" /Alt <{}>", encode_utf16be_hex(a)))
                    .unwrap_or_default();
                let attrs_entry = tag.attrs.as_deref().unwrap_or("");
                let se_id = store.push(
                    format!(
                        "<< /Type /StructElem /S /{} /P {parent} 0 R /Pg {page_id} 0 R /K {}{attrs_entry}{alt_entry} >>",
                        tag.role, tag.mcid
                    )
                    .into_bytes(),
                );
                if let Some(ref pg) = tag.parent_group {
                    if let Some(vec) = group_kids.get_mut(pg.as_str()) {
                        vec.push((tag.order, se_id));
                    }
                } else {
                    root_children.push((tag.order, se_id));
                }
                p_refs.push(format!("{se_id} 0 R"));
            }
            let arr_id = store.push(format!("[{}]", p_refs.join(" ")).into_bytes());
            parent_nums.push(format!("{p_idx} {arr_id} 0 R"));
        }

        for g in groups {
            let gid = group_ids[g.id.as_str()];
            let parent = g
                .parent_id
                .as_deref()
                .and_then(|p| group_ids.get(p).copied())
                .unwrap_or(doc_elem_id);
            let mut klist = group_kids.remove(g.id.as_str()).unwrap_or_default();
            klist.sort_by(|a, b| a.0.total_cmp(&b.0));
            let ks: Vec<String> = klist
                .into_iter()
                .map(|(_, id)| format!("{id} 0 R"))
                .collect();
            store.set(
                gid,
                format!(
                    "<< /Type /StructElem /S /{} /P {parent} 0 R /K [{}] >>",
                    g.role,
                    ks.join(" ")
                )
                .into_bytes(),
            );
        }

        root_children.sort_by(|a, b| a.0.total_cmp(&b.0));
        let root_k: Vec<String> = root_children
            .into_iter()
            .map(|(_, id)| format!("{id} 0 R"))
            .collect();
        store.set(
            doc_elem_id,
            format!(
                "<< /Type /StructElem /S /Document /P {struct_root_id} 0 R /K [{}] >>",
                root_k.join(" ")
            )
            .into_bytes(),
        );
        let ptree_id = store.push(format!("<< /Nums [{}] >>", parent_nums.join(" ")).into_bytes());
        store.set(
            struct_root_id,
            format!(
                "<< /Type /StructTreeRoot /K [{doc_elem_id} 0 R] /ParentTree {ptree_id} 0 R >>"
            )
            .into_bytes(),
        );

        let lang = state.settings.language.as_deref().unwrap_or("en-US");
        let meta_xml = format!(
            concat!(
                "<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\n",
                "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">",
                "<rdf:Description rdf:about=\"\" xmlns:pdfuaid=\"http://www.aiim.org/pdfua/ns/id/\" pdfuaid:part=\"1\"/>",
                "<rdf:Description rdf:about=\"\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\">",
                "<dc:title><rdf:Alt><rdf:li xml:lang=\"x-default\">{title}</rdf:li></rdf:Alt></dc:title>",
                "<dc:creator><rdf:Seq><rdf:li>{author}</rdf:li></rdf:Seq></dc:creator></rdf:Description>",
                "</rdf:RDF></x:xmpmeta>\n<?xpacket end=\"w\"?>"
            ),
            title = escape_xml(&state.settings.title),
            author = escape_xml(state.settings.author.as_deref().unwrap_or("Recto Studio"))
        );
        let meta_id =
            store.push_stream("/Type /Metadata /Subtype /XML", meta_xml.as_bytes(), false);
        let _ = write!(
            catalog_extra,
            " /MarkInfo << /Marked true >> /Lang ({}) /ViewerPreferences << /DisplayDocTitle true >> /StructTreeRoot {struct_root_id} 0 R /Metadata {meta_id} 0 R",
            escape_pdf_literal(lang)
        );
    }

    store.set(
        catalog_id,
        format!("<< /Type /Catalog /Pages {pages_id} 0 R{catalog_extra} >>").into_bytes(),
    );

    let mut info_fields = format!(
        "/Title <{}> /Producer (Recto Studio)",
        format_pdf_text_title(&state.settings.title)
    );
    if let Some(ref author) = state.settings.author {
        let _ = write!(info_fields, " /Author <{}>", format_pdf_text_title(author));
    }
    if is_pdfx1a {
        info_fields.push_str(" /GTS_PDFXVersion (PDF/X-1a:2003) /Trapped /False");
    } else if is_pdfx4 {
        info_fields.push_str(" /GTS_PDFXVersion (PDF/X-4) /Trapped /False");
    }
    let info_id = store.push(format!("<< {info_fields} >>").into_bytes());

    Ok(store.serialize(version, catalog_id, Some(info_id)))
}

fn validate_heading_hierarchy(tags: &[StructTag]) -> Result<(), String> {
    let mut ordered: Vec<&StructTag> = tags.iter().collect();
    ordered.sort_by(|a, b| a.order.total_cmp(&b.order));
    let mut current = 0u8;
    for tag in ordered {
        if let Some(rest) = tag.role.strip_prefix('H') {
            if let Ok(lvl) = rest.parse::<u8>() {
                if lvl > current + 1 {
                    return Err("Accessible PDF headings must start at H1 and must not skip heading levels in reading order.".into());
                }
                current = lvl;
            }
        }
    }
    Ok(())
}

fn collect_font_families(
    state: &ProjectState,
    spreads: &[impl std::borrow::Borrow<Spread>],
) -> Vec<String> {
    let used_masters: HashSet<&str> = spreads
        .iter()
        .filter_map(|s| s.borrow().master_spread_id.as_deref())
        .collect();
    collect_fonts_from_elements(
        state,
        spreads
            .iter()
            .flat_map(|s| s.borrow().elements.iter())
            .chain(
                state
                    .master_spreads
                    .iter()
                    .filter(|m| used_masters.contains(m.id.as_str()))
                    .flat_map(|m| m.elements.iter()),
            ),
    )
}

fn collect_fonts_from_elements<'a>(
    state: &'a ProjectState,
    elements: impl IntoIterator<Item = &'a CanvasElement>,
) -> Vec<String> {
    let mut out = HashSet::new();
    for asset in state.embedded_fonts.as_deref().unwrap_or(&[]) {
        out.insert(asset.family.as_str());
    }
    let pstyles: HashMap<&str, &str> = state
        .paragraph_styles
        .iter()
        .map(|s| (s.id.as_str(), primary_family(&s.font_family)))
        .collect();
    let cstyles: HashMap<&str, &str> = state
        .character_styles
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .filter_map(|s| {
            s.font_family
                .as_deref()
                .map(|f| (s.id.as_str(), primary_family(f)))
        })
        .collect();

    for el in elements {
        match el {
            CanvasElement::Text(t)
                if !t.pasteboard.unwrap_or(false) && !t.editorial_only.unwrap_or(false) =>
            {
                out.insert(primary_family(&t.font_family));
                if let Some(ref pid) = t.paragraph_style_id {
                    if let Some(&fam) = pstyles.get(pid.as_str()) {
                        out.insert(fam);
                    }
                }
                if let Some(sc) = t.text_content.as_ref().or(t.story_content.as_ref()) {
                    for p in &sc.paragraphs {
                        if let Some(ref pid) = p.style_id {
                            if let Some(&fam) = pstyles.get(pid.as_str()) {
                                out.insert(fam);
                            }
                        }
                        if let Some(pf) = p
                            .formatting
                            .as_ref()
                            .and_then(|f| f.get("fontFamily"))
                            .and_then(|v| v.as_str())
                        {
                            out.insert(primary_family(pf));
                        }
                        for r in &p.runs {
                            if let Some(ref cid) = r.character_style_id {
                                if let Some(&fam) = cstyles.get(cid.as_str()) {
                                    out.insert(fam);
                                }
                            }
                            if let Some(ref rf) = r.font_family {
                                out.insert(primary_family(rf));
                            }
                        }
                    }
                }
            }
            CanvasElement::Table(tbl)
                if !tbl.pasteboard.unwrap_or(false) && !tbl.editorial_only.unwrap_or(false) =>
            {
                out.insert(primary_family(&tbl.font_family));
            }
            _ => {}
        }
    }
    out.into_iter().map(str::to_owned).collect()
}

pub fn escape_xml(str_val: &str) -> String {
    let mut out = String::with_capacity(str_val.len());
    for ch in str_val.chars() {
        if matches!(ch as u32, 0x00..=0x08 | 0x0B..=0x0C | 0x0E..=0x1F) {
            continue;
        }
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}
