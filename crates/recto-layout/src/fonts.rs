use std::collections::HashMap;
use std::io::Read;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock, RwLock};

use flate2::read::ZlibDecoder;
use rustybuzz::{
    BufferFlags, Direction, Face, GlyphBuffer, Language, Script, ShapePlan, UnicodeBuffer,
};
use serde::{Deserialize, Serialize};
use skrifa::outline::{DrawSettings, OutlinePen};
use skrifa::raw::types::{F2Dot14, NameId};
use skrifa::raw::TableProvider;
use skrifa::{FontRef, MetadataProvider};

use recto_core::model::types::FontAsset;

const PT_TO_MM: f64 = 25.4 / 72.0;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FontMetadata {
    pub family: &'static str,
    pub category: &'static str,
    pub fallback: &'static str,
}

pub const SYSTEM_FONT_CATALOG: &[FontMetadata] = &[
    FontMetadata {
        family: "Georgia",
        category: "serif",
        fallback: "serif",
    },
    FontMetadata {
        family: "Times New Roman",
        category: "serif",
        fallback: "serif",
    },
    FontMetadata {
        family: "Palatino",
        category: "serif",
        fallback: "serif",
    },
    FontMetadata {
        family: "Garamond",
        category: "serif",
        fallback: "serif",
    },
    FontMetadata {
        family: "Arial",
        category: "sans-serif",
        fallback: "sans-serif",
    },
    FontMetadata {
        family: "Helvetica",
        category: "sans-serif",
        fallback: "sans-serif",
    },
    FontMetadata {
        family: "Verdana",
        category: "sans-serif",
        fallback: "sans-serif",
    },
    FontMetadata {
        family: "Trebuchet MS",
        category: "sans-serif",
        fallback: "sans-serif",
    },
    FontMetadata {
        family: "Courier New",
        category: "monospace",
        fallback: "monospace",
    },
    FontMetadata {
        family: "Impact",
        category: "display",
        fallback: "sans-serif",
    },
];

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FontPermissions {
    pub no_embedding: bool,
    pub no_subsetting: bool,
    pub bitmap_only: bool,
    pub editable: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AxisDescriptor {
    pub tag: String,
    pub name: String,
    pub min: f32,
    pub default_value: f32,
    pub max: f32,
}

#[derive(Debug, Clone)]
pub struct PositionedGlyph {
    pub glyph_id: u16,
    pub cluster: u32,
    pub x_advance: i32,
    pub y_advance: i32,
    pub x_offset: i32,
    pub y_offset: i32,
}

#[derive(Debug, Clone)]
pub struct ShapedRun {
    pub glyphs: Vec<PositionedGlyph>,
    pub advance_width: i32,
    pub units_per_em: u16,
}

#[derive(Debug)]
pub struct LoadedFont {
    pub family: String,
    pub sfnt_bytes: Arc<Vec<u8>>,
    pub units_per_em: u16,
    pub ascent: i16,
    pub descent: i16,
    pub line_gap: i16,
    pub italic_angle: f32,
    pub permissions: FontPermissions,
    pub axes: Vec<AxisDescriptor>,
    pub variations: HashMap<String, f32>,
    pub has_cff: bool,
    pub has_cff2: bool,
    pub has_glyf: bool,
    pub is_variable: bool,
    measured_advances: RwLock<HashMap<String, i32>>,
    shape_plans: ShapePlans,
}

type ShapeProperties = (Direction, Script, Option<Language>);

#[derive(Default)]
struct ShapePlans(RwLock<HashMap<ShapeProperties, Arc<ShapePlan>>>);

impl std::fmt::Debug for ShapePlans {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("ShapePlans").finish_non_exhaustive()
    }
}

impl ShapePlans {
    fn shape(&self, face: &Face<'_>, mut buffer: UnicodeBuffer) -> GlyphBuffer {
        buffer.guess_segment_properties();
        let script = buffer.script();
        if script == rustybuzz::script::UNKNOWN {
            return rustybuzz::shape(face, &[], buffer);
        }
        let key = (buffer.direction(), script, buffer.language());
        let cached = self.0.read().unwrap().get(&key).cloned();
        let plan = cached.unwrap_or_else(|| {
            let plan = Arc::new(ShapePlan::new(
                face,
                key.0,
                Some(key.1),
                key.2.as_ref(),
                &[],
            ));
            let mut cache = self.0.write().unwrap();
            if cache.len() < 32 {
                cache.entry(key).or_insert_with(|| Arc::clone(&plan));
            }
            plan
        });
        rustybuzz::shape_with_plan(face, &plan, buffer)
    }
}

fn read_u16_be(b: &[u8], off: usize) -> Option<u16> {
    Some(u16::from_be_bytes(b.get(off..off + 2)?.try_into().ok()?))
}

fn read_u32_be(b: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(off..off + 4)?.try_into().ok()?))
}

fn write_u16_be(b: &mut [u8], off: usize, v: u16) {
    b[off..off + 2].copy_from_slice(&v.to_be_bytes());
}

fn write_u32_be(b: &mut [u8], off: usize, v: u32) {
    b[off..off + 4].copy_from_slice(&v.to_be_bytes());
}

/// Decodes WOFF1 (`wOFF`) container into a standalone SFNT buffer.
pub fn unpack_woff1_to_sfnt(woff: &[u8]) -> Result<Vec<u8>, String> {
    if woff.len() < 44 || &woff[0..4] != b"wOFF" {
        return Err("Not a valid WOFF1 font.".into());
    }
    let flavor = read_u32_be(woff, 4).ok_or("Missing WOFF flavor")?;
    let num_tables = read_u16_be(woff, 12).ok_or("Missing WOFF numTables")? as usize;
    let dir_size = 12 + num_tables * 16;
    if !(1..=4095).contains(&num_tables) || 44 + num_tables * 20 > woff.len() {
        return Err("Truncated WOFF1 table directory.".into());
    }

    let mut search_range = 16usize;
    let mut entry_selector = 0u16;
    while search_range * 2 <= num_tables * 16 {
        search_range *= 2;
        entry_selector += 1;
    }
    let range_shift = (num_tables * 16).saturating_sub(search_range);

    let mut tables: Vec<([u8; 4], Vec<u8>)> = Vec::with_capacity(num_tables);
    let mut total_size = dir_size;
    for i in 0..num_tables {
        let entry_off = 44 + i * 20;
        let tag: [u8; 4] = woff[entry_off..entry_off + 4].try_into().unwrap();
        let offset = read_u32_be(woff, entry_off + 4).unwrap() as usize;
        let comp_len = read_u32_be(woff, entry_off + 8).unwrap() as usize;
        let orig_len = read_u32_be(woff, entry_off + 12).unwrap() as usize;
        // Bound both individual table inflation and the combined allocation.
        const MAX_SFNT_BYTES: usize = 64 * 1024 * 1024;
        if comp_len > orig_len || orig_len > MAX_SFNT_BYTES {
            return Err("Invalid or oversized WOFF1 table.".into());
        }
        total_size += (orig_len + 3) & !3;
        if total_size > MAX_SFNT_BYTES {
            return Err("The decoded WOFF1 font exceeds 64 MiB.".into());
        }
        let end = offset.checked_add(comp_len).ok_or("WOFF offset overflow")?;
        let slice = woff.get(offset..end).ok_or("WOFF table out of bounds")?;
        let raw = if comp_len < orig_len {
            let mut dec = ZlibDecoder::new(slice).take(orig_len as u64 + 1);
            let mut buf = Vec::new();
            dec.read_to_end(&mut buf)
                .map_err(|e| format!("WOFF inflate failed: {e}"))?;
            if buf.len() != orig_len {
                return Err("WOFF1 table length does not match its directory.".into());
            }
            buf
        } else {
            slice.to_vec()
        };
        tables.push((tag, raw));
    }

    let mut sfnt = vec![0u8; total_size];
    write_u32_be(&mut sfnt, 0, flavor);
    write_u16_be(&mut sfnt, 4, num_tables as u16);
    write_u16_be(&mut sfnt, 6, search_range as u16);
    write_u16_be(&mut sfnt, 8, entry_selector);
    write_u16_be(&mut sfnt, 10, range_shift as u16);

    let mut cursor = dir_size;
    for (i, (tag, raw)) in tables.iter().enumerate() {
        let mut csum = 0u32;
        for chunk in raw.chunks(4) {
            let mut word = [0u8; 4];
            word[..chunk.len()].copy_from_slice(chunk);
            csum = csum.wrapping_add(u32::from_be_bytes(word));
        }
        let dir_off = 12 + i * 16;
        sfnt[dir_off..dir_off + 4].copy_from_slice(tag);
        write_u32_be(&mut sfnt, dir_off + 4, csum);
        write_u32_be(&mut sfnt, dir_off + 8, cursor as u32);
        write_u32_be(&mut sfnt, dir_off + 12, raw.len() as u32);
        sfnt[cursor..cursor + raw.len()].copy_from_slice(raw);
        cursor += (raw.len() + 3) & !3;
    }
    Ok(sfnt)
}

pub fn encode_base64(input: &[u8]) -> String {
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

pub fn decode_base64(input: &str) -> Result<Vec<u8>, String> {
    const INVALID: u8 = 255;
    const VALUES: [u8; 256] = {
        let mut table = [INVALID; 256];
        let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut index = 0;
        while index < alphabet.len() {
            table[alphabet[index] as usize] = index as u8;
            index += 1;
        }
        table
    };
    let filtered;
    let clean = if input.bytes().any(|byte| byte.is_ascii_whitespace()) {
        filtered = input
            .bytes()
            .filter(|byte| !byte.is_ascii_whitespace())
            .collect::<Vec<_>>();
        filtered.as_slice()
    } else {
        input.as_bytes()
    };
    if !clean.len().is_multiple_of(4) {
        return Err("Invalid base64 padding length.".into());
    }
    let mut out = Vec::with_capacity(clean.len() / 4 * 3);
    for &[a, b, c, d] in clean.as_chunks::<4>().0 {
        let b0 = VALUES[usize::from(a)];
        let b1 = VALUES[usize::from(b)];
        let pad2 = c == b'=';
        let pad3 = d == b'=';
        let b2 = if pad2 { 0 } else { VALUES[usize::from(c)] };
        let b3 = if pad3 { 0 } else { VALUES[usize::from(d)] };
        if (b0 | b1 | b2 | b3) == INVALID {
            return Err("Invalid base64 character".into());
        }
        out.push((b0 << 2) | (b1 >> 4));
        if !pad2 {
            out.push((b1 << 4) | (b2 >> 2));
        }
        if !pad3 {
            out.push((b2 << 6) | b3);
        }
    }
    Ok(out)
}

impl LoadedFont {
    pub fn display_name(&self) -> Option<String> {
        let font = FontRef::from_index(&self.sfnt_bytes, 0).ok()?;
        font.localized_strings(NameId::FULL_NAME)
            .english_or_first()
            .or_else(|| {
                font.localized_strings(NameId::FAMILY_NAME)
                    .english_or_first()
            })
            .map(|name| name.to_string())
    }

    pub fn from_bytes(
        family: String,
        bytes: Vec<u8>,
        variations: HashMap<String, f32>,
    ) -> Result<Self, String> {
        let sfnt_bytes = if bytes.starts_with(b"wOFF") {
            unpack_woff1_to_sfnt(&bytes)?
        } else if bytes.starts_with(b"wOF2") {
            return Err(
                "Convert WOFF2 font to OTF/TTF/WOFF1 before pure-Rust SFNT subsetting.".into(),
            );
        } else {
            bytes
        };

        let font_ref = FontRef::from_index(&sfnt_bytes, 0)
            .map_err(|e| format!("Invalid SFNT font {family}: {e}"))?;
        let head = font_ref
            .head()
            .map_err(|_| "Font is missing head table".to_string())?;
        let hhea = font_ref
            .hhea()
            .map_err(|_| "Font is missing hhea table".to_string())?;
        let units_per_em = head.units_per_em();

        let (ascent, descent, line_gap) = (
            hhea.ascender().to_i16(),
            hhea.descender().to_i16(),
            hhea.line_gap().to_i16(),
        );
        let italic_angle = font_ref
            .post()
            .map(|p| p.italic_angle().to_f32())
            .unwrap_or(0.0);

        let fs_type = font_ref.os2().map(|os2| os2.fs_type()).unwrap_or(0);
        let perm_bits = fs_type & 0x0F;
        let permissions = FontPermissions {
            no_embedding: (perm_bits & 0x02) != 0 && (perm_bits & 0x0C) == 0,
            no_subsetting: (fs_type & 0x0100) != 0,
            bitmap_only: (fs_type & 0x0200) != 0,
            editable: (perm_bits & 0x08) != 0 || perm_bits == 0,
        };

        let mut axes = Vec::new();
        for axis in font_ref.axes().iter() {
            axes.push(AxisDescriptor {
                tag: axis.tag().to_string(),
                name: axis.tag().to_string(),
                min: axis.min_value(),
                default_value: axis.default_value(),
                max: axis.max_value(),
            });
        }

        let has_cff = font_ref.table_data(skrifa::Tag::new(b"CFF ")).is_some();
        let has_cff2 = font_ref.table_data(skrifa::Tag::new(b"CFF2")).is_some();
        let has_glyf = font_ref.table_data(skrifa::Tag::new(b"glyf")).is_some();
        let is_variable = font_ref.table_data(skrifa::Tag::new(b"fvar")).is_some();

        Ok(Self {
            family,
            sfnt_bytes: Arc::new(sfnt_bytes),
            units_per_em,
            ascent,
            descent,
            line_gap,
            italic_angle,
            permissions,
            axes,
            variations,
            has_cff,
            has_cff2,
            has_glyf,
            is_variable,
            measured_advances: Default::default(),
            shape_plans: ShapePlans::default(),
        })
    }

    fn shape_buffer(&self, text: &str) -> Option<GlyphBuffer> {
        let mut face = Face::from_slice(&self.sfnt_bytes, 0)?;

        if !self.variations.is_empty() {
            let vars: Vec<rustybuzz::Variation> = self
                .variations
                .iter()
                .filter_map(|(k, v)| {
                    let bytes = k.as_bytes();
                    if bytes.len() == 4 {
                        Some(rustybuzz::Variation {
                            tag: rustybuzz::ttf_parser::Tag::from_bytes(&[
                                bytes[0], bytes[1], bytes[2], bytes[3],
                            ]),
                            value: *v,
                        })
                    } else {
                        None
                    }
                })
                .collect();
            if !vars.is_empty() {
                face.set_variations(&vars);
            }
        }

        let mut buffer = UnicodeBuffer::new();
        buffer.set_flags(BufferFlags::BEGINNING_OF_TEXT | BufferFlags::END_OF_TEXT);
        buffer.push_str(text);
        if text
            .chars()
            .any(|c| matches!(c as u32, 0x0590..=0x08FF | 0xFB1D..=0xFEFF))
        {
            buffer.set_direction(Direction::RightToLeft);
        }

        Some(self.shape_plans.shape(&face, buffer))
    }

    pub fn shape(&self, text: &str) -> ShapedRun {
        let Some(glyph_buf) = self.shape_buffer(text) else {
            return ShapedRun {
                glyphs: Vec::new(),
                advance_width: 0,
                units_per_em: self.units_per_em,
            };
        };
        let infos = glyph_buf.glyph_infos();
        let positions = glyph_buf.glyph_positions();

        let mut glyphs = Vec::with_capacity(infos.len());
        let mut advance_width = 0i32;
        for (info, pos) in infos.iter().zip(positions.iter()) {
            advance_width += pos.x_advance;
            glyphs.push(PositionedGlyph {
                glyph_id: info.glyph_id as u16,
                cluster: info.cluster,
                x_advance: pos.x_advance,
                y_advance: pos.y_advance,
                x_offset: pos.x_offset,
                y_offset: pos.y_offset,
            });
        }

        ShapedRun {
            glyphs,
            advance_width,
            units_per_em: self.units_per_em,
        }
    }

    pub fn measure_mm(&self, text: &str, font_size_pt: f64) -> f64 {
        let measure = || {
            self.shape_buffer(text).map_or(0, |buffer| {
                buffer
                    .glyph_positions()
                    .iter()
                    .map(|glyph| glyph.x_advance)
                    .sum()
            })
        };
        // The font's design advance is independent of point size and tracking.
        let advance = if text.len() <= 128 {
            let cached = self.measured_advances.read().unwrap().get(text).copied();
            if let Some(value) = cached {
                value
            } else {
                let value = measure();
                let mut cache = self.measured_advances.write().unwrap();
                if cache.len() >= 4096 {
                    cache.clear();
                }
                cache.insert(text.to_owned(), value);
                value
            }
        } else {
            measure()
        };
        if self.units_per_em == 0 {
            return fallback_measure_mm(text, font_size_pt);
        }
        (f64::from(advance) / f64::from(self.units_per_em)) * font_size_pt * PT_TO_MM
    }

    pub fn glyph_svg_path(&self, glyph_id: u16, size_px: Option<f32>) -> Option<String> {
        struct PathRecorder(String);
        impl OutlinePen for PathRecorder {
            fn move_to(&mut self, x: f32, y: f32) {
                self.0.push_str(&format!("M{x:.2},{y:.2} "));
            }
            fn line_to(&mut self, x: f32, y: f32) {
                self.0.push_str(&format!("L{x:.2},{y:.2} "));
            }
            fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
                self.0
                    .push_str(&format!("Q{cx0:.2},{cy0:.2} {x:.2},{y:.2} "));
            }
            fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
                self.0.push_str(&format!(
                    "C{cx0:.2},{cy0:.2} {cx1:.2},{cy1:.2} {x:.2},{y:.2} "
                ));
            }
            fn close(&mut self) {
                self.0.push_str("Z ");
            }
        }

        let font_ref = FontRef::from_index(&self.sfnt_bytes, 0).ok()?;
        let outlines = font_ref.outline_glyphs();
        let glyph = outlines.get(skrifa::GlyphId::from(glyph_id))?;
        let size = size_px
            .map(skrifa::instance::Size::new)
            .unwrap_or_else(skrifa::instance::Size::unscaled);
        let coords: Vec<F2Dot14> = if self.variations.is_empty() {
            Vec::new()
        } else {
            let settings: Vec<(&str, f32)> = self
                .variations
                .iter()
                .map(|(k, v)| (k.as_str(), *v))
                .collect();
            font_ref.axes().location(settings).coords().to_vec()
        };
        let loc = skrifa::instance::LocationRef::new(&coords);
        let mut pen = PathRecorder(String::new());
        glyph
            .draw(DrawSettings::unhinted(size, loc), &mut pen)
            .ok()?;
        Some(pen.0.trim().to_string())
    }
}

pub fn fallback_measure_mm(text: &str, font_size_pt: f64) -> f64 {
    let units: f64 = text
        .chars()
        .map(|c| {
            if c.is_whitespace() {
                0.28
            } else if "ilI.,!|;:'`".contains(c) {
                0.27
            } else if "MW@#%&".contains(c) {
                0.85
            } else if c as u32 >= 0x3000 {
                0.98
            } else {
                0.52
            }
        })
        .sum();
    units * font_size_pt * PT_TO_MM
}

#[derive(Default)]
pub struct FontManager {
    fonts: RwLock<HashMap<String, Arc<LoadedFont>>>,
    generation: RwLock<u64>,
}

static SYSTEM_FONT_CACHE: OnceLock<Vec<(String, Arc<LoadedFont>)>> = OnceLock::new();

fn cached_system_fonts() -> &'static Vec<(String, Arc<LoadedFont>)> {
    SYSTEM_FONT_CACHE.get_or_init(|| {
        let dirs = FontManager::system_font_paths();
        let candidates: &[(&[&str], &[&str])] = &[
            (
                &[
                    "georgia.ttf",
                    "Georgia.ttf",
                    "LiberationSerif-Regular.ttf",
                    "DejaVuSerif.ttf",
                ],
                &["georgia", "serif", "playfair display", "merriweather"],
            ),
            (
                &[
                    "georgiab.ttf",
                    "Georgia Bold.ttf",
                    "LiberationSerif-Bold.ttf",
                    "DejaVuSerif-Bold.ttf",
                ],
                &["georgia bold", "serif bold"],
            ),
            (
                &[
                    "georgiai.ttf",
                    "Georgia Italic.ttf",
                    "LiberationSerif-Italic.ttf",
                    "DejaVuSerif-Italic.ttf",
                ],
                &["georgia italic", "serif italic"],
            ),
            (
                &[
                    "times.ttf",
                    "Times New Roman.ttf",
                    "Times.ttc",
                    "LiberationSerif-Regular.ttf",
                ],
                &["times", "times new roman"],
            ),
            (
                &[
                    "segoeui.ttf",
                    "Inter-Regular.ttf",
                    "LiberationSans-Regular.ttf",
                    "DejaVuSans.ttf",
                    "SFNS.ttf",
                ],
                &["segoe ui", "inter"],
            ),
            (
                &[
                    "segoeuib.ttf",
                    "Inter-Bold.ttf",
                    "LiberationSans-Bold.ttf",
                    "DejaVuSans-Bold.ttf",
                ],
                &["segoe ui bold", "inter bold"],
            ),
            (
                &[
                    "arial.ttf",
                    "Arial.ttf",
                    "LiberationSans-Regular.ttf",
                    "DejaVuSans.ttf",
                ],
                &["arial", "helvetica", "sans-serif", "sans"],
            ),
            (
                &[
                    "arialbd.ttf",
                    "Arial Bold.ttf",
                    "LiberationSans-Bold.ttf",
                    "DejaVuSans-Bold.ttf",
                ],
                &["arial bold", "sans bold"],
            ),
            (
                &[
                    "consola.ttf",
                    "cour.ttf",
                    "Courier New.ttf",
                    "LiberationMono-Regular.ttf",
                    "DejaVuSansMono.ttf",
                ],
                &["consolas", "courier new", "monospace", "mono"],
            ),
        ];

        let mut loaded_list = Vec::new();
        for (files, aliases) in candidates {
            let mut found_bytes: Option<Vec<u8>> = None;
            for dir in &dirs {
                if !dir.is_dir() {
                    continue;
                }
                for fname in *files {
                    let p = dir.join(fname);
                    if p.is_file() {
                        if let Ok(bytes) = std::fs::read(&p) {
                            found_bytes = Some(bytes);
                            break;
                        }
                    }
                }
                if found_bytes.is_some() {
                    break;
                }
            }
            if let Some(bytes) = found_bytes {
                if let Ok(loaded) =
                    LoadedFont::from_bytes(aliases[0].to_string(), bytes, HashMap::new())
                {
                    let arc = Arc::new(loaded);
                    for alias in *aliases {
                        loaded_list.push(((*alias).to_string(), Arc::clone(&arc)));
                    }
                }
            }
        }
        loaded_list
    })
}

impl FontManager {
    /// Captures the currently registered faces for a background document operation.
    pub fn snapshot(&self) -> Self {
        Self {
            fonts: RwLock::new(self.fonts.read().unwrap().clone()),
            generation: RwLock::new(self.generation()),
        }
    }

    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_system_fonts() -> Self {
        let mgr = Self::new();
        mgr.load_system_fonts();
        mgr
    }

    pub fn load_system_fonts(&self) -> usize {
        let entries = cached_system_fonts();
        if entries.is_empty() {
            return 0;
        }
        {
            let mut guard = self.fonts.write().unwrap();
            for (k, font) in entries {
                guard.entry(k.clone()).or_insert_with(|| Arc::clone(font));
            }
        }
        *self.generation.write().unwrap() += 1;
        entries.len()
    }

    pub fn generation(&self) -> u64 {
        *self.generation.read().unwrap()
    }

    pub fn restore_fonts(&self, assets: &[FontAsset]) -> Vec<String> {
        let mut warnings = Vec::new();
        for asset in assets {
            let data_str = asset
                .data
                .split_once("base64,")
                .map_or(asset.data.as_str(), |(_, b)| b);
            match decode_base64(data_str) {
                Ok(bytes) => {
                    let vars: HashMap<String, f32> = asset
                        .variations
                        .as_ref()
                        .map(|m| m.iter().map(|(k, v)| (k.clone(), *v as f32)).collect())
                        .unwrap_or_default();
                    match LoadedFont::from_bytes(asset.family.clone(), bytes, vars) {
                        Ok(loaded) => {
                            self.fonts
                                .write()
                                .unwrap()
                                .insert(asset.family.to_ascii_lowercase(), Arc::new(loaded));
                            *self.generation.write().unwrap() += 1;
                        }
                        Err(err) => warnings.push(format!("Font {}: {err}", asset.family)),
                    }
                }
                Err(err) => warnings.push(format!("Font {} decode failed: {err}", asset.family)),
            }
        }
        warnings
    }

    /// Restore the document's exact face set, including removing faces on undo or open.
    pub fn reset_document_fonts(&self, assets: &[FontAsset]) -> Vec<String> {
        self.fonts.write().unwrap().clear();
        *self.generation.write().unwrap() += 1;
        self.load_system_fonts();
        self.restore_fonts(assets)
    }

    pub fn register_loaded_font(&self, font: LoadedFont) {
        self.fonts
            .write()
            .unwrap()
            .insert(font.family.trim().to_ascii_lowercase(), Arc::new(font));
        *self.generation.write().unwrap() += 1;
    }

    pub fn register_font_bytes(&self, family: &str, bytes: Vec<u8>) -> Result<(), String> {
        let loaded = LoadedFont::from_bytes(family.to_string(), bytes, HashMap::new())?;
        self.register_loaded_font(loaded);
        Ok(())
    }

    pub fn get_font(&self, family: &str) -> Option<Arc<LoadedFont>> {
        let key = family.trim().to_ascii_lowercase();
        let guard = self.fonts.read().unwrap();
        if let Some(f) = guard.get(&key) {
            return Some(Arc::clone(f));
        }
        for candidate in key.split(',') {
            let clean = candidate.trim().trim_matches(['"', '\'']);
            if clean.is_empty() {
                continue;
            }
            if let Some(f) = guard.get(clean) {
                return Some(Arc::clone(f));
            }
        }
        if key.contains("mono") || key.contains("courier") || key.contains("consola") {
            for fb in ["monospace", "consolas", "courier new"] {
                if let Some(f) = guard.get(fb) {
                    return Some(Arc::clone(f));
                }
            }
        } else if key.contains("sans")
            || key.contains("inter")
            || key.contains("arial")
            || key.contains("helvetica")
        {
            for fb in ["sans-serif", "inter", "segoe ui", "arial"] {
                if let Some(f) = guard.get(fb) {
                    return Some(Arc::clone(f));
                }
            }
        } else {
            for fb in ["serif", "georgia", "times new roman", "times"] {
                if let Some(f) = guard.get(fb) {
                    return Some(Arc::clone(f));
                }
            }
        }
        None
    }

    pub fn has_exact_family(&self, family: &str) -> bool {
        self.fonts
            .read()
            .unwrap()
            .contains_key(&family.trim().to_ascii_lowercase())
    }

    pub fn measure_text(
        &self,
        text: &str,
        family: &str,
        font_size_pt: f64,
        letter_spacing_pt: f64,
    ) -> f64 {
        let base = if let Some(font) = self.get_font(family) {
            font.measure_mm(text, font_size_pt)
        } else {
            fallback_measure_mm(text, font_size_pt)
        };
        if letter_spacing_pt.abs() > 1e-6 {
            base + text.chars().count() as f64 * letter_spacing_pt * PT_TO_MM
        } else {
            base
        }
    }

    pub fn system_font_paths() -> Vec<PathBuf> {
        let mut dirs = Vec::new();
        #[cfg(windows)]
        {
            if let Ok(win) = std::env::var("WINDIR") {
                dirs.push(PathBuf::from(win).join("Fonts"));
            }
        }
        #[cfg(target_os = "macos")]
        {
            dirs.push(PathBuf::from("/System/Library/Fonts"));
            dirs.push(PathBuf::from("/Library/Fonts"));
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            // The Debian and Fedora packages place the same font files
            // under different families. Probe known locations once, without
            // enumerating every installed face during startup.
            let root = PathBuf::from("/usr/share/fonts");
            dirs.extend(
                [
                    "truetype/liberation2",
                    "truetype/liberation",
                    "liberation-serif",
                    "liberation-sans",
                    "liberation-mono",
                    "liberation",
                    "truetype/dejavu",
                    "dejavu",
                    "dejavu-serif-fonts",
                    "dejavu-sans-fonts",
                    "dejavu-sans-mono-fonts",
                ]
                .map(|sub| root.join(sub)),
            );
            dirs.push(root);
        }
        dirs
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn woff1_rejects_an_oversized_table_before_decoding() {
        let mut header = vec![0; 64];
        header[..4].copy_from_slice(b"wOFF");
        header[12..14].copy_from_slice(&1u16.to_be_bytes());
        header[56..60].copy_from_slice(&u32::MAX.to_be_bytes());
        let error = super::unpack_woff1_to_sfnt(&header).unwrap_err();
        assert!(error.contains("oversized"), "{error}");
    }

    use super::*;

    #[test]
    fn reused_shape_plans_preserve_glyphs_and_measurements() {
        let bytes = include_bytes!("../../recto-export/tests/fixtures/fonts/OpenSans-Regular.ttf");
        let font =
            LoadedFont::from_bytes("Open Sans".into(), bytes.to_vec(), HashMap::new()).unwrap();
        let face = Face::from_slice(bytes, 0).unwrap();
        for _ in 0..2 {
            for (text, rtl) in [
                ("office AV", false),
                ("Русский", false),
                ("سلام", true),
                ("123", false),
            ] {
                let mut input = UnicodeBuffer::new();
                input.set_flags(BufferFlags::BEGINNING_OF_TEXT | BufferFlags::END_OF_TEXT);
                input.push_str(text);
                if rtl {
                    input.set_direction(Direction::RightToLeft);
                }
                let expected = rustybuzz::shape(&face, &[], input);
                let actual = font.shape(text);
                assert_eq!(actual.glyphs.len(), expected.len());
                for ((glyph, info), position) in actual
                    .glyphs
                    .iter()
                    .zip(expected.glyph_infos())
                    .zip(expected.glyph_positions())
                {
                    assert_eq!(u32::from(glyph.glyph_id), info.glyph_id);
                    assert_eq!(glyph.cluster, info.cluster);
                    assert_eq!(
                        (
                            glyph.x_advance,
                            glyph.y_advance,
                            glyph.x_offset,
                            glyph.y_offset
                        ),
                        (
                            position.x_advance,
                            position.y_advance,
                            position.x_offset,
                            position.y_offset
                        )
                    );
                }
                let expected_mm = f64::from(actual.advance_width) / f64::from(font.units_per_em)
                    * 12.0
                    * PT_TO_MM;
                assert_eq!(font.measure_mm(text, 12.0), expected_mm);
            }
        }
    }

    #[test]
    fn fallback_metrics_scale_linearly_with_point_size() {
        let mgr = FontManager::new();
        let w10 = mgr.measure_text("Typography", "Georgia", 10.0, 0.0);
        let w20 = mgr.measure_text("Typography", "Georgia", 20.0, 0.0);
        assert!((w20 - w10 * 2.0).abs() < 1e-6);
        assert!(
            mgr.measure_text("AB", "Georgia", 12.0, 1.0)
                > mgr.measure_text("AB", "Georgia", 12.0, 0.0)
        );
    }
}
