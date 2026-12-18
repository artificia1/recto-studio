use std::io::Cursor;

use image::{DynamicImage, ImageFormat, RgbaImage};
use moxcms::{ColorProfile, Layout, RenderingIntent, TransformOptions};
use serde::{Deserialize, Serialize};

use recto_core::model::types::ImageAdjustments;

pub type Cmyk = [f64; 4];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FreeToneCategory {
    Coated,
    Uncoated,
    Metallic,
    Neutral,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FreeToneSpotColor {
    pub name: &'static str,
    pub code: &'static str,
    pub cmyk: [f64; 4],
    pub lab: [f64; 3],
    pub hex: &'static str,
    pub category: FreeToneCategory,
}

pub const FREETONE_PALETTE: &[FreeToneSpotColor] = &[
    FreeToneSpotColor {
        name: "FreeTone 185 C",
        code: "185 C",
        cmyk: [0.0, 0.93, 0.79, 0.0],
        lab: [50.4, 69.2, 38.6],
        hex: "#e11d48",
        category: FreeToneCategory::Coated,
    },
    FreeToneSpotColor {
        name: "FreeTone 186 C",
        code: "186 C",
        cmyk: [0.0, 1.0, 0.81, 0.04],
        lab: [44.8, 68.3, 37.1],
        hex: "#dc2626",
        category: FreeToneCategory::Coated,
    },
    FreeToneSpotColor {
        name: "FreeTone Warm Red C",
        code: "Warm Red C",
        cmyk: [0.0, 0.83, 0.80, 0.0],
        lab: [54.2, 61.5, 48.0],
        hex: "#f43f5e",
        category: FreeToneCategory::Coated,
    },
    FreeToneSpotColor {
        name: "FreeTone Rubine Red C",
        code: "Rubine Red C",
        cmyk: [0.0, 1.0, 0.22, 0.0],
        lab: [43.1, 74.2, 5.8],
        hex: "#db2777",
        category: FreeToneCategory::Coated,
    },
    FreeToneSpotColor {
        name: "FreeTone Rhodamine Red C",
        code: "Rhodamine Red C",
        cmyk: [0.05, 0.92, 0.0, 0.0],
        lab: [52.8, 77.1, -12.4],
        hex: "#ec4899",
        category: FreeToneCategory::Coated,
    },
    FreeToneSpotColor {
        name: "FreeTone 021 C",
        code: "021 C",
        cmyk: [0.0, 0.65, 1.0, 0.0],
        lab: [61.0, 52.8, 75.3],
        hex: "#ea580c",
        category: FreeToneCategory::Coated,
    },
    FreeToneSpotColor {
        name: "FreeTone Orange 021 U",
        code: "021 U",
        cmyk: [0.0, 0.53, 0.90, 0.0],
        lab: [65.2, 43.1, 62.4],
        hex: "#f97316",
        category: FreeToneCategory::Uncoated,
    },
    FreeToneSpotColor {
        name: "FreeTone 012 C",
        code: "012 C",
        cmyk: [0.0, 0.08, 1.0, 0.0],
        lab: [87.5, 4.2, 98.4],
        hex: "#facc15",
        category: FreeToneCategory::Coated,
    },
    FreeToneSpotColor {
        name: "FreeTone Process Yellow C",
        code: "Yellow C",
        cmyk: [0.0, 0.0, 1.0, 0.0],
        lab: [89.1, -5.2, 93.1],
        hex: "#fde047",
        category: FreeToneCategory::Coated,
    },
    FreeToneSpotColor {
        name: "FreeTone Reflex Blue C",
        code: "Reflex Blue C",
        cmyk: [1.0, 0.89, 0.0, 0.0],
        lab: [18.2, 22.4, -68.3],
        hex: "#1e3a8a",
        category: FreeToneCategory::Coated,
    },
    FreeToneSpotColor {
        name: "FreeTone 286 C",
        code: "286 C",
        cmyk: [1.0, 0.75, 0.0, 0.0],
        lab: [30.1, 14.5, -57.4],
        hex: "#2563eb",
        category: FreeToneCategory::Coated,
    },
    FreeToneSpotColor {
        name: "FreeTone 300 C",
        code: "300 C",
        cmyk: [1.0, 0.44, 0.0, 0.0],
        lab: [44.3, -4.8, -48.2],
        hex: "#0284c7",
        category: FreeToneCategory::Coated,
    },
    FreeToneSpotColor {
        name: "FreeTone Process Cyan C",
        code: "Cyan C",
        cmyk: [1.0, 0.0, 0.0, 0.0],
        lab: [60.5, -34.8, -44.1],
        hex: "#06b6d4",
        category: FreeToneCategory::Coated,
    },
    FreeToneSpotColor {
        name: "FreeTone 2925 C",
        code: "2925 C",
        cmyk: [0.85, 0.24, 0.0, 0.0],
        lab: [54.2, -18.2, -42.8],
        hex: "#38bdf8",
        category: FreeToneCategory::Coated,
    },
    FreeToneSpotColor {
        name: "FreeTone 2685 C",
        code: "2685 C",
        cmyk: [0.82, 0.98, 0.0, 0.12],
        lab: [24.8, 48.2, -46.5],
        hex: "#6b21a8",
        category: FreeToneCategory::Coated,
    },
    FreeToneSpotColor {
        name: "FreeTone Violet C",
        code: "Violet C",
        cmyk: [0.85, 0.95, 0.0, 0.0],
        lab: [29.6, 55.4, -58.2],
        hex: "#7c3aed",
        category: FreeToneCategory::Coated,
    },
    FreeToneSpotColor {
        name: "FreeTone Purple C",
        code: "Purple C",
        cmyk: [0.43, 0.91, 0.0, 0.0],
        lab: [41.2, 65.8, -38.4],
        hex: "#a855f7",
        category: FreeToneCategory::Coated,
    },
    FreeToneSpotColor {
        name: "FreeTone 354 C",
        code: "354 C",
        cmyk: [0.85, 0.0, 0.95, 0.0],
        lab: [58.4, -68.2, 38.4],
        hex: "#10b981",
        category: FreeToneCategory::Coated,
    },
    FreeToneSpotColor {
        name: "FreeTone 368 C",
        code: "368 C",
        cmyk: [0.57, 0.0, 1.0, 0.0],
        lab: [69.2, -48.5, 62.1],
        hex: "#84cc16",
        category: FreeToneCategory::Coated,
    },
    FreeToneSpotColor {
        name: "FreeTone 347 C",
        code: "347 C",
        cmyk: [0.96, 0.0, 0.88, 0.12],
        lab: [46.8, -52.4, 24.2],
        hex: "#047857",
        category: FreeToneCategory::Coated,
    },
    FreeToneSpotColor {
        name: "FreeTone Green C",
        code: "Green C",
        cmyk: [1.0, 0.0, 0.65, 0.0],
        lab: [52.1, -64.2, 12.8],
        hex: "#059669",
        category: FreeToneCategory::Coated,
    },
    FreeToneSpotColor {
        name: "FreeTone 877 C",
        code: "877 C",
        cmyk: [0.10, 0.06, 0.08, 0.22],
        lab: [68.0, -0.5, 1.2],
        hex: "#8e8e93",
        category: FreeToneCategory::Metallic,
    },
    FreeToneSpotColor {
        name: "FreeTone 871 C",
        code: "871 C",
        cmyk: [0.20, 0.30, 0.70, 0.15],
        lab: [62.4, 6.2, 32.1],
        hex: "#d4af37",
        category: FreeToneCategory::Metallic,
    },
    FreeToneSpotColor {
        name: "FreeTone Cool Gray 7 C",
        code: "Cool Gray 7 C",
        cmyk: [0.0, 0.0, 0.0, 0.45],
        lab: [58.2, -0.4, -2.1],
        hex: "#64748b",
        category: FreeToneCategory::Neutral,
    },
    FreeToneSpotColor {
        name: "FreeTone Black 6 C",
        code: "Black 6 C",
        cmyk: [0.40, 0.30, 0.30, 1.0],
        lab: [8.5, 1.2, -1.8],
        hex: "#09090b",
        category: FreeToneCategory::Neutral,
    },
];

pub fn safe_spot_name(spot_name: &str) -> String {
    spot_name
        .trim()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect()
}

pub fn get_freetone_color(query: &str) -> Option<&'static FreeToneSpotColor> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return None;
    }
    let q_compact = q.replace(char::is_whitespace, "");
    FREETONE_PALETTE.iter().find(|c| {
        c.name.to_ascii_lowercase() == q
            || c.code.to_ascii_lowercase() == q
            || safe_spot_name(c.name).to_ascii_lowercase() == q
            || c.name.to_ascii_lowercase().replace(char::is_whitespace, "") == q_compact
    })
}

pub fn explicit_cmyk(value: &str) -> Option<Cmyk> {
    let s = value.trim();
    let inner = s
        .strip_prefix("cmyk(")
        .or_else(|| s.strip_prefix("CMYK("))?
        .strip_suffix(')')?;
    let parts: Vec<&str> = inner.split(',').collect();
    if parts.len() != 4 {
        return None;
    }
    let mut ch = [0.0_f64; 4];
    for (i, part) in parts.iter().enumerate() {
        let v: f64 = part.trim().trim_end_matches('%').parse().ok()?;
        if !v.is_finite() || !(0.0..=100.0).contains(&v) {
            return None;
        }
        ch[i] = v;
    }
    Some(ch)
}

pub fn rgb_color(value: &str) -> Option<[u8; 3]> {
    let raw = value.trim().to_ascii_lowercase();
    let named = match raw.as_str() {
        "black" => "#000000",
        "white" => "#ffffff",
        "red" => "#ff0000",
        "green" => "#008000",
        "blue" => "#0000ff",
        "lime" => "#00ff00",
        "yellow" => "#ffff00",
        "cyan" | "aqua" => "#00ffff",
        "magenta" | "fuchsia" => "#ff00ff",
        "gray" | "grey" => "#808080",
        "silver" => "#c0c0c0",
        "navy" => "#000080",
        "teal" => "#008080",
        "purple" => "#800080",
        "maroon" => "#800000",
        "olive" => "#808000",
        "orange" => "#ffa500",
        _ => raw.as_str(),
    };
    if let Some(hex) = named.strip_prefix('#') {
        if hex.len() == 3 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
            let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
            let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
            return Some([r, g, b]);
        }
        if hex.len() >= 6 && hex[..6].bytes().all(|b| b.is_ascii_hexdigit()) {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            return Some([r, g, b]);
        }
    }
    let body = named
        .strip_prefix("rgb(")
        .or_else(|| named.strip_prefix("rgba("))?
        .strip_suffix(')')?;
    let parts: Vec<&str> = body.split(',').collect();
    if parts.len() < 3 {
        return None;
    }
    let mut out = [0u8; 3];
    for (i, part) in parts[..3].iter().enumerate() {
        let trimmed = part.trim();
        let (num_str, scale) = if let Some(p) = trimmed.strip_suffix('%') {
            (p, 2.55)
        } else {
            (trimmed, 1.0)
        };
        let v = num_str.trim().parse::<f64>().ok()? * scale;
        if !v.is_finite() || !(0.0..=255.0001).contains(&v) {
            return None;
        }
        out[i] = v.round().clamp(0.0, 255.0) as u8;
    }
    Some(out)
}

pub fn color_to_cmyk(color_str: Option<&str>) -> Cmyk {
    let Some(raw) = color_str.map(str::trim) else {
        return [0.0, 0.0, 0.0, 0.0];
    };
    if raw.is_empty() || raw.eq_ignore_ascii_case("transparent") || raw.eq_ignore_ascii_case("none")
    {
        return [0.0, 0.0, 0.0, 0.0];
    }
    if let Some(cmyk) = explicit_cmyk(raw) {
        return cmyk;
    }
    let Some([r, g, b]) = rgb_color(raw) else {
        return [0.0, 0.0, 0.0, 100.0];
    };
    if r == 0 && g == 0 && b == 0 {
        return [0.0, 0.0, 0.0, 100.0];
    }
    if r == 255 && g == 255 && b == 255 {
        return [0.0, 0.0, 0.0, 0.0];
    }
    let rn = f64::from(r) / 255.0;
    let gn = f64::from(g) / 255.0;
    let bn = f64::from(b) / 255.0;
    let kn = 1.0 - rn.max(gn).max(bn);
    if kn >= 0.999 {
        return [0.0, 0.0, 0.0, 100.0];
    }
    let cn = (1.0 - rn - kn) / (1.0 - kn);
    let mn = (1.0 - gn - kn) / (1.0 - kn);
    let yn = (1.0 - bn - kn) / (1.0 - kn);
    [
        (cn * 100.0).round(),
        (mn * 100.0).round(),
        (yn * 100.0).round(),
        (kn * 100.0).round(),
    ]
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IccProfileHeader {
    pub version: u8,
    pub color_space: String,
    pub profile_class: String,
    pub pcs: String,
}

pub const MAX_ICC_BYTES: usize = 16 * 1024 * 1024;

pub fn inspect_icc_header(bytes: &[u8]) -> Result<IccProfileHeader, String> {
    if bytes.len() < 132 || bytes.len() > MAX_ICC_BYTES {
        return Err("ICC profiles must be between 132 bytes and 16 MiB.".into());
    }
    let declared = u32::from_be_bytes(bytes[0..4].try_into().unwrap()) as usize;
    if declared != bytes.len() || &bytes[36..40] != b"acsp" {
        return Err("This file is not a complete ICC profile.".into());
    }
    let version = bytes[8];
    if version != 2 && version != 4 {
        return Err("Use an ICC v2 or v4 profile.".into());
    }
    let profile_class = String::from_utf8_lossy(&bytes[12..16]).into_owned();
    let color_space = String::from_utf8_lossy(&bytes[16..20]).into_owned();
    let pcs = String::from_utf8_lossy(&bytes[20..24]).into_owned();
    if !matches!(color_space.as_str(), "CMYK" | "RGB ") || !matches!(pcs.as_str(), "XYZ " | "Lab ")
    {
        return Err("Use an RGB or CMYK profile with an XYZ or Lab connection space.".into());
    }
    let count = u32::from_be_bytes(bytes[128..132].try_into().unwrap()) as usize;
    let table_end = 132usize
        .checked_add(count.checked_mul(12).ok_or("Invalid ICC tag count")?)
        .ok_or("Invalid ICC tag table")?;
    if count == 0 || count > 512 || table_end > bytes.len() {
        return Err("The ICC tag table is invalid or too large.".into());
    }
    for i in 0..count {
        let off = 132 + i * 12;
        let start = u32::from_be_bytes(bytes[off + 4..off + 8].try_into().unwrap()) as usize;
        let size = u32::from_be_bytes(bytes[off + 8..off + 12].try_into().unwrap()) as usize;
        if !start.is_multiple_of(4)
            || start < table_end
            || size == 0
            || start.saturating_add(size) > bytes.len()
        {
            return Err("An ICC tag points outside the profile data.".into());
        }
    }
    Ok(IccProfileHeader {
        version,
        color_space,
        profile_class,
        pcs,
    })
}

fn parse_intent(intent: &str) -> RenderingIntent {
    match intent.to_ascii_lowercase().as_str() {
        "relative-colorimetric" | "relative" => RenderingIntent::RelativeColorimetric,
        "saturation" => RenderingIntent::Saturation,
        "absolute-colorimetric" | "absolute" => RenderingIntent::AbsoluteColorimetric,
        _ => RenderingIntent::Perceptual,
    }
}

pub fn convert_rgb_to_cmyk_icc(
    profile_bytes: &[u8],
    rgb_pixels: &[u8],
    intent: &str,
    preserve_pure_black: bool,
) -> Result<Vec<u8>, String> {
    inspect_icc_header(profile_bytes)?;
    if !rgb_pixels.len().is_multiple_of(3) {
        return Err("RGB pixel buffer length must be a multiple of 3.".into());
    }
    let src = ColorProfile::new_srgb();
    let dst = ColorProfile::new_from_slice(profile_bytes).map_err(|e| format!("ICC error: {e}"))?;
    let opts = TransformOptions {
        rendering_intent: parse_intent(intent),
        ..Default::default()
    };
    let transform = src
        .create_transform_8bit(Layout::Rgb, &dst, Layout::Rgba, opts)
        .map_err(|e| format!("ICC transform creation failed: {e}"))?;
    let count = rgb_pixels.len() / 3;
    let mut out = vec![0u8; count * 4];
    transform
        .transform(rgb_pixels, &mut out)
        .map_err(|e| format!("ICC transform failed: {e}"))?;
    if preserve_pure_black {
        for (rgb, cmyk) in rgb_pixels
            .as_chunks::<3>()
            .0
            .iter()
            .zip(out.as_chunks_mut::<4>().0)
        {
            if *rgb == [0, 0, 0] {
                *cmyk = [0, 0, 0, 255];
            } else if *rgb == [255, 255, 255] {
                *cmyk = [0, 0, 0, 0];
            }
        }
    }
    Ok(out)
}

pub fn convert_cmyk_to_rgb_icc(
    profile_bytes: &[u8],
    cmyk_pixels: &[u8],
    intent: &str,
) -> Result<Vec<u8>, String> {
    inspect_icc_header(profile_bytes)?;
    if !cmyk_pixels.len().is_multiple_of(4) {
        return Err("CMYK pixel buffer length must be a multiple of 4.".into());
    }
    let src = ColorProfile::new_from_slice(profile_bytes).map_err(|e| format!("ICC error: {e}"))?;
    let dst = ColorProfile::new_srgb();
    let opts = TransformOptions {
        rendering_intent: parse_intent(intent),
        ..Default::default()
    };
    let transform = src
        .create_transform_8bit(Layout::Rgba, &dst, Layout::Rgb, opts)
        .map_err(|e| format!("ICC transform creation failed: {e}"))?;
    let count = cmyk_pixels.len() / 4;
    let mut out = vec![0u8; count * 3];
    transform
        .transform(cmyk_pixels, &mut out)
        .map_err(|e| format!("ICC transform failed: {e}"))?;
    Ok(out)
}

pub fn adjustment_lookup(settings: &ImageAdjustments) -> [u8; 256] {
    let mut points = Vec::with_capacity(settings.curve.len() + 2);
    points.push((0.0_f64, 0.0_f64));
    for pt in &settings.curve {
        points.push((pt.x, pt.y));
    }
    points.push((255.0_f64, 255.0_f64));

    let denom = (settings.white - settings.black).max(1e-6);
    let inv_gamma = 1.0 / settings.gamma.max(1e-4);
    let mut lut = [0u8; 256];
    let mut segment = 0usize;
    for (i, slot) in lut.iter_mut().enumerate() {
        let normalized = ((f64::from(i as u8) - settings.black) / denom).clamp(0.0, 1.0);
        let level = 255.0 * normalized.powf(inv_gamma);
        while segment + 2 < points.len() && level > points[segment + 1].0 {
            segment += 1;
        }
        let (x0, y0) = points[segment];
        let (x1, y1) = points[segment + 1];
        let span = (x1 - x0).max(1e-6);
        let val = y0 + (y1 - y0) * (level - x0) / span;
        *slot = val.round().clamp(0.0, 255.0) as u8;
    }
    lut
}

pub fn apply_image_adjustments(rgba: &mut [u8], settings: &ImageAdjustments) {
    let lut = adjustment_lookup(settings);
    let grayscale = settings.grayscale.unwrap_or(false);
    recto_core::raster::apply_tone(rgba, &lut, grayscale);
}

pub fn decode_rgba_from_bytes(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    if let Ok(text) = std::str::from_utf8(bytes) {
        if text.trim_start().starts_with("<svg") || text.contains("<svg") {
            return render_svg_to_rgba(text, None, None);
        }
    }
    let img = image::load_from_memory(bytes).map_err(|e| format!("Image decode failed: {e}"))?;
    let rgba = img.to_rgba8();
    Ok((rgba.width(), rgba.height(), rgba.into_raw()))
}

pub fn encode_rgba_png(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, String> {
    let img = RgbaImage::from_raw(width, height, rgba.to_vec())
        .ok_or("Invalid RGBA dimensions for PNG encoding")?;
    let dyn_img = DynamicImage::ImageRgba8(img);
    let mut out = Cursor::new(Vec::new());
    dyn_img
        .write_to(&mut out, ImageFormat::Png)
        .map_err(|e| format!("PNG encode failed: {e}"))?;
    Ok(out.into_inner())
}

// usvg starts with an empty database, so even an SVG with a generic
// serif label can silently lose the label. Reuse the editor’s cached faces
// without rescanning the machine for every image or copying font bytes.
fn svg_fonts() -> &'static std::sync::Arc<resvg::usvg::fontdb::Database> {
    use resvg::usvg::fontdb::{Database, Source};
    use std::sync::{Arc, OnceLock};
    static DB: OnceLock<Arc<Database>> = OnceLock::new();
    DB.get_or_init(|| {
        let fonts = crate::fonts::FontManager::with_system_fonts();
        let mut db = Database::new();
        for family in [
            "serif",
            "serif bold",
            "serif italic",
            "sans-serif",
            "sans bold",
            "monospace",
            "times",
            "inter",
        ] {
            if !fonts.has_exact_family(family) {
                continue;
            }
            let Some(font) = fonts.get_font(family) else {
                continue;
            };
            let ids = db.load_font_source(Source::Binary(font.sfnt_bytes.clone()));
            let Some(name) = ids
                .first()
                .and_then(|id| db.face(*id))
                .and_then(|f| f.families.first())
                .map(|(name, _)| name.clone())
            else {
                continue;
            };
            match family {
                "serif" => db.set_serif_family(name),
                "sans-serif" => db.set_sans_serif_family(name),
                "monospace" => db.set_monospace_family(name),
                _ => {}
            }
        }
        Arc::new(db)
    })
}

pub fn render_svg_to_rgba(
    svg_xml: &str,
    target_w: Option<u32>,
    target_h: Option<u32>,
) -> Result<(u32, u32, Vec<u8>), String> {
    let mut opts = resvg::usvg::Options::default();
    if svg_xml.contains("<text") || svg_xml.contains(":text") {
        opts.fontdb = svg_fonts().clone();
        opts.font_family = opts
            .fontdb
            .family_name(&resvg::usvg::fontdb::Family::Serif)
            .to_owned();
    }
    let tree =
        resvg::usvg::Tree::from_str(svg_xml, &opts).map_err(|e| format!("SVG parse error: {e}"))?;
    let size = tree.size();
    let w = target_w.unwrap_or_else(|| size.width().ceil().max(1.0) as u32);
    let h = target_h.unwrap_or_else(|| size.height().ceil().max(1.0) as u32);
    let mut pixmap = tiny_skia::Pixmap::new(w, h).ok_or("Failed to allocate SVG pixmap")?;
    let sx = w as f32 / size.width().max(1.0);
    let sy = h as f32 / size.height().max(1.0);
    let transform = tiny_skia::Transform::from_scale(sx, sy);
    resvg::render(&tree, transform, &mut pixmap.as_mut());
    // Un-premultiply tiny_skia RGBA pixels for standard straight RGBA consumers.
    let mut data = pixmap.take();
    for px in data.as_chunks_mut::<4>().0 {
        let a = px[3];
        if a > 0 && a < 255 {
            let af = f32::from(a) / 255.0;
            px[0] = (f32::from(px[0]) / af).round().clamp(0.0, 255.0) as u8;
            px[1] = (f32::from(px[1]) / af).round().clamp(0.0, 255.0) as u8;
            px[2] = (f32::from(px[2]) / af).round().clamp(0.0, 255.0) as u8;
        }
    }
    Ok((w, h, data))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn svg_generic_serif_text_renders_when_a_face_is_available() {
        if !crate::fonts::FontManager::with_system_fonts().has_exact_family("serif") {
            return;
        }
        let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="90" height="24"><text x="2" y="18" font-family="serif">Recto</text></svg>"#;
        let (_, _, pixels) = render_svg_to_rgba(svg, None, None).unwrap();
        assert!(pixels.as_chunks::<4>().0.iter().any(|p| p[3] > 0));
    }

    #[test]
    fn resolves_cmyk_spots_and_renders_svg_to_png() {
        assert_eq!(color_to_cmyk(Some("#000000")), [0.0, 0.0, 0.0, 100.0]);
        assert_eq!(
            color_to_cmyk(Some("cmyk(10, 20, 30, 40)")),
            [10.0, 20.0, 30.0, 40.0]
        );
        let spot = get_freetone_color("185 C").unwrap();
        assert_eq!(spot.name, "FreeTone 185 C");

        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24"><rect width="24" height="24" fill="#e11d48"/></svg>"##;
        let (w, h, rgba) = render_svg_to_rgba(svg, None, None).unwrap();
        assert_eq!((w, h), (24, 24));
        assert_eq!(rgba.len(), 24 * 24 * 4);
        assert_eq!(rgba[0], 0xe1);
        let png = encode_rgba_png(w, h, &rgba).unwrap();
        assert_eq!(&png[0..4], b"\x89PNG");
    }
}
