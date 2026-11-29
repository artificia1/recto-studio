use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use recto_layout::fonts::{FontManager, LoadedFont};
use skrifa::raw::TableProvider;
use skrifa::FontRef;
use subsetter::GlyphRemapper;

use crate::pdf_writer::{encode_utf16be_hex, PdfObjectStore};

pub type EncodedGlyphRun = (String, Vec<(u16, f64)>);

#[derive(Debug, Clone)]
pub struct EncodedGlyph {
    pub orig_gid: u16,
    pub cid: u16,
    pub unicode: String,
    pub width_1000: u32,
}

pub struct EmbeddedFontRecord {
    pub resource: String,
    pub loaded: Arc<LoadedFont>,
    pub remapper: GlyphRemapper,
    pub can_subset: bool,
    pub glyph_map: HashMap<(u16, String), EncodedGlyph>,
    pub cid_to_unicode: BTreeMap<u16, String>,
    pub cid_widths: BTreeMap<u16, u32>,
}

pub enum FontSelection<'a> {
    Embedded {
        resource: String,
        glyph_cids: Vec<(u16, f64, f64)>, // (cid, x_off_pt, y_off_pt)
    },
    Standard14 {
        resource: String,
    },
    _Marker(&'a ()),
}

pub struct PdfFontRegistry {
    embedded: HashMap<String, usize>,
    records: Vec<EmbeddedFontRecord>,
    std14_used: BTreeMap<String, &'static str>,
}

impl Default for PdfFontRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl PdfFontRegistry {
    pub fn new() -> Self {
        Self {
            embedded: HashMap::new(),
            records: Vec::new(),
            std14_used: BTreeMap::new(),
        }
    }

    pub fn register_manager_fonts(
        &mut self,
        fonts: &FontManager,
        families: &[String],
        strict: bool,
    ) -> Result<Vec<String>, String> {
        let mut warnings = Vec::new();
        for family in families {
            let key = family.trim().to_ascii_lowercase();
            if self.embedded.contains_key(&key) {
                continue;
            }
            let Some(loaded) = fonts.get_font(family) else {
                continue;
            };
            if loaded.permissions.no_embedding || loaded.permissions.bitmap_only {
                let msg = format!(
                    "Font “{family}” cannot be embedded due to licensing or bitmap-only tables."
                );
                if strict {
                    return Err(msg);
                }
                warnings.push(msg);
                continue;
            }
            let idx = self.records.len();
            let resource = format!("RectoFont{}", idx + 1);
            let mut remapper = GlyphRemapper::new();
            remapper.remap(0);
            let can_subset = !loaded.permissions.no_subsetting
                && subsetter::subset(&loaded.sfnt_bytes, 0, &remapper).is_ok();
            self.records.push(EmbeddedFontRecord {
                resource,
                loaded,
                remapper,
                can_subset,
                glyph_map: HashMap::new(),
                cid_to_unicode: BTreeMap::new(),
                cid_widths: BTreeMap::new(),
            });
            self.embedded.insert(key, idx);
        }
        Ok(warnings)
    }

    pub fn has_embedded_font(&self, family: &str) -> bool {
        let key = primary_family(family).to_ascii_lowercase();
        self.embedded.contains_key(&key)
    }

    pub fn select_std14(&mut self, family: &str, bold: bool, italic: bool) -> String {
        let low = family.to_ascii_lowercase();
        let is_mono = low.contains("mono") || low.contains("courier") || low.contains("code");
        let is_sans = low.contains("sans")
            || low.contains("inter")
            || low.contains("arial")
            || low.contains("helvetica")
            || low.contains("roboto");

        let base = if is_mono {
            match (bold, italic) {
                (true, true) => "Courier-BoldOblique",
                (true, false) => "Courier-Bold",
                (false, true) => "Courier-Oblique",
                (false, false) => "Courier",
            }
        } else if is_sans {
            match (bold, italic) {
                (true, true) => "Helvetica-BoldOblique",
                (true, false) => "Helvetica-Bold",
                (false, true) => "Helvetica-Oblique",
                (false, false) => "Helvetica",
            }
        } else {
            match (bold, italic) {
                (true, true) => "Times-BoldItalic",
                (true, false) => "Times-Bold",
                (false, true) => "Times-Italic",
                (false, false) => "Times-Roman",
            }
        };
        let res = format!("Std{}", base.replace('-', ""));
        self.std14_used.insert(res.clone(), base);
        res
    }

    pub fn encode_text(
        &mut self,
        family: &str,
        text: &str,
        font_size_pt: f64,
        require_no_notdef: bool,
    ) -> Result<Option<EncodedGlyphRun>, String> {
        let key = primary_family(family).to_ascii_lowercase();
        let Some(&idx) = self.embedded.get(&key) else {
            return Ok(None);
        };
        let shaped = self.records[idx].loaded.shape(text);
        if require_no_notdef && shaped.glyphs.iter().any(|g| g.glyph_id == 0) {
            return Err(format!(
                "The font “{family}” is missing a glyph used by this publication. Choose a font covering all characters."
            ));
        }

        let upem = f64::from(self.records[idx].loaded.units_per_em.max(1));
        let widths_1000: Vec<u32> = {
            let font_ref = FontRef::from_index(&self.records[idx].loaded.sfnt_bytes, 0)
                .map_err(|e| format!("Font metrics error: {e}"))?;
            let hmtx = font_ref.hmtx().ok();
            shaped
                .glyphs
                .iter()
                .map(|g| {
                    let adv_units = hmtx
                        .as_ref()
                        .and_then(|h| h.advance(skrifa::GlyphId::from(g.glyph_id)))
                        .unwrap_or(0);
                    ((f64::from(adv_units) * 1000.0) / upem).round() as u32
                })
                .collect()
        };

        let rec = &mut self.records[idx];
        let clusters: Vec<u32> = shaped.glyphs.iter().map(|g| g.cluster).collect();
        let mut encoded = Vec::with_capacity(shaped.glyphs.len());

        for (i, g) in shaped.glyphs.iter().enumerate() {
            let start = g.cluster as usize;
            let end = clusters
                .get(i + 1)
                .copied()
                .map(|c| c as usize)
                .unwrap_or(text.len())
                .max(start)
                .min(text.len());
            let uni = if start < end && text.is_char_boundary(start) && text.is_char_boundary(end) {
                text[start..end].to_string()
            } else {
                " ".to_string()
            };

            let cid = if rec.can_subset {
                rec.remapper.remap(g.glyph_id)
            } else {
                g.glyph_id
            };

            rec.cid_widths.insert(cid, widths_1000[i]);
            if !uni.is_empty() {
                rec.cid_to_unicode.entry(cid).or_insert(uni);
            }
            let adv_pt = (f64::from(g.x_advance) / upem) * font_size_pt;
            encoded.push((cid, adv_pt));
        }

        Ok(Some((rec.resource.clone(), encoded)))
    }

    pub fn write_font_resources(&self, store: &mut PdfObjectStore) -> String {
        let mut entries = Vec::new();
        for (res, base_name) in &self.std14_used {
            let id = store.push(
                format!("<< /Type /Font /Subtype /Type1 /BaseFont /{base_name} /Encoding /WinAnsiEncoding >>")
                    .into_bytes(),
            );
            entries.push(format!("/{res} {id} 0 R"));
        }

        for rec in &self.records {
            if rec.cid_widths.is_empty() {
                continue;
            }
            let subset_bytes = if rec.can_subset {
                subsetter::subset(&rec.loaded.sfnt_bytes, 0, &rec.remapper)
                    .unwrap_or_else(|_| (*rec.loaded.sfnt_bytes).clone())
            } else {
                (*rec.loaded.sfnt_bytes).clone()
            };

            let is_cff = rec.loaded.has_cff && !rec.loaded.has_glyf;
            let file_stream_id = if is_cff {
                store.push_stream("/Subtype /OpenType", &subset_bytes, true)
            } else {
                store.push_stream(
                    &format!("/Length1 {}", subset_bytes.len()),
                    &subset_bytes,
                    true,
                )
            };
            let font_file_key = if is_cff { "/FontFile3" } else { "/FontFile2" };

            let safe_base: String = rec
                .loaded
                .family
                .chars()
                .filter(char::is_ascii_alphanumeric)
                .collect();
            let base_font = format!(
                "RECTOA+{}",
                if safe_base.is_empty() {
                    "Embedded"
                } else {
                    &safe_base
                }
            );
            let upem = f64::from(rec.loaded.units_per_em.max(1));
            let ascent = (f64::from(rec.loaded.ascent) * 1000.0 / upem).round() as i32;
            let descent = (f64::from(rec.loaded.descent) * 1000.0 / upem).round() as i32;

            let desc_id = store.push(
                format!(
                    "<< /Type /FontDescriptor /FontName /{base_font} /Flags 32 /FontBBox [-500 {descent} 1500 {ascent}] /ItalicAngle {} /Ascent {ascent} /Descent {descent} /CapHeight {ascent} /StemV 80 {font_file_key} {file_stream_id} 0 R >>",
                    rec.loaded.italic_angle
                )
                .into_bytes(),
            );

            let mut w_parts = Vec::with_capacity(rec.cid_widths.len());
            for (cid, width) in &rec.cid_widths {
                w_parts.push(format!("{cid} [{width}]"));
            }
            let cid_subtype = if is_cff {
                "CIDFontType0"
            } else {
                "CIDFontType2"
            };
            let cid_map_entry = if is_cff {
                ""
            } else {
                " /CIDToGIDMap /Identity"
            };
            let cid_font_id = store.push(
                format!(
                    "<< /Type /Font /Subtype /{cid_subtype} /BaseFont /{base_font} /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> /FontDescriptor {desc_id} 0 R /DW 500 /W [{}]{cid_map_entry} >>",
                    w_parts.join(" ")
                )
                .into_bytes(),
            );

            let cmap = build_tounicode_cmap(&rec.cid_to_unicode);
            let tounicode_id = store.push_stream("", cmap.as_bytes(), true);

            let type0_id = store.push(
                format!(
                    "<< /Type /Font /Subtype /Type0 /BaseFont /{base_font} /Encoding /Identity-H /DescendantFonts [{cid_font_id} 0 R] /ToUnicode {tounicode_id} 0 R >>"
                )
                .into_bytes(),
            );
            entries.push(format!("/{} {type0_id} 0 R", rec.resource));
        }

        if entries.is_empty() {
            String::new()
        } else {
            format!("/Font << {} >>", entries.join(" "))
        }
    }
}

pub fn primary_family(family: &str) -> &str {
    family
        .split(',')
        .next()
        .unwrap_or(family)
        .trim()
        .trim_matches(['"', '\''])
}

fn build_tounicode_cmap(map: &BTreeMap<u16, String>) -> String {
    let entries: Vec<String> = map
        .iter()
        .map(|(cid, uni)| {
            let mut hex = String::with_capacity(uni.len() * 4);
            for unit in uni.encode_utf16() {
                hex.push_str(&format!("{unit:04X}"));
            }
            format!("<{cid:04X}> <{hex}>")
        })
        .collect();

    let mut out = String::from(
        "/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n/CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n/CMapName /Adobe-Identity-UCS def\n/CMapType 2 def\n1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n",
    );
    for chunk in entries.chunks(100) {
        out.push_str(&format!("{} beginbfchar\n", chunk.len()));
        for row in chunk {
            out.push_str(row);
            out.push('\n');
        }
        out.push_str("endbfchar\n");
    }
    out.push_str("endcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n");
    out
}

pub fn encode_winansi_hex(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 2 + 2);
    out.push('<');
    for ch in text.chars() {
        let b = match ch as u32 {
            0x20..=0x7E => ch as u8,
            0x2013 => 0x96, // en dash
            0x2014 => 0x97, // em dash
            0x2018 => 0x91,
            0x2019 => 0x92,
            0x201C => 0x93,
            0x201D => 0x94,
            0x2022 => 0x95, // bullet
            0x00A0..=0x00FF => ch as u8,
            _ => b'?',
        };
        out.push_str(&format!("{b:02X}"));
    }
    out.push('>');
    out
}

pub fn format_pdf_text_title(s: &str) -> String {
    encode_utf16be_hex(s)
}
