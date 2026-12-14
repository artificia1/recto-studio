use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::{Arc, Mutex, Weak};

use recto_layout::fonts::{FontManager, LoadedFont};
use skrifa::raw::TableProvider;
use skrifa::FontRef;
use subsetter::GlyphRemapper;

use crate::pdf_writer::{encode_utf16be_hex, PdfObjectStore};

pub type EncodedGlyphRun = (String, Vec<(u16, f64)>);

const MAX_CACHED_RUNS: usize = 4096;
const MAX_CACHED_RUN_BYTES: usize = 128;
const MAX_CACHED_SUBSETS: usize = 8;
const MAX_CACHED_SUBSET_BYTES: usize = 256 * 1024;

struct CachedSubset {
    source: Weak<Vec<u8>>,
    glyph_order: Vec<u16>,
    bytes: Arc<Vec<u8>>,
}

static FONT_SUBSETS: Mutex<VecDeque<CachedSubset>> = Mutex::new(VecDeque::new());

fn subset_font(
    source: &Arc<Vec<u8>>,
    remapper: &GlyphRemapper,
) -> Result<Arc<Vec<u8>>, subsetter::Error> {
    let identity = Arc::downgrade(source);
    {
        let mut cache = FONT_SUBSETS
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        cache.retain(|entry| entry.source.strong_count() != 0);
        if let Some(index) = cache.iter().position(|entry| {
            entry.source.ptr_eq(&identity)
                && entry
                    .glyph_order
                    .iter()
                    .copied()
                    .eq(remapper.remapped_gids())
        }) {
            let entry = cache.remove(index).expect("matching subset exists");
            let bytes = Arc::clone(&entry.bytes);
            cache.push_front(entry);
            return Ok(bytes);
        }
    }
    let bytes = Arc::new(subsetter::subset(source, 0, remapper)?);
    if bytes.len() <= MAX_CACHED_SUBSET_BYTES {
        let mut cache = FONT_SUBSETS
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        cache.push_front(CachedSubset {
            source: identity,
            glyph_order: remapper.remapped_gids().collect(),
            bytes: Arc::clone(&bytes),
        });
        cache.truncate(MAX_CACHED_SUBSETS);
    }
    Ok(bytes)
}

struct CachedRun {
    glyphs: Vec<(u16, i32)>,
    missing_glyph: bool,
}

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
    can_subset: Option<bool>,
    pub glyph_map: HashMap<(u16, String), EncodedGlyph>,
    pub cid_to_unicode: BTreeMap<u16, String>,
    pub cid_widths: BTreeMap<u16, u32>,
    runs: HashMap<String, CachedRun>,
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
    cached_runs: usize,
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
            cached_runs: 0,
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
            self.records.push(EmbeddedFontRecord {
                resource,
                loaded,
                remapper,
                can_subset: None,
                glyph_map: HashMap::new(),
                cid_to_unicode: BTreeMap::new(),
                cid_widths: BTreeMap::new(),
                runs: HashMap::new(),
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
        let rec = &mut self.records[idx];
        let missing_glyph_error = || {
            format!(
            "The font “{family}” is missing a glyph used by this publication. Choose a font covering all characters."
        )
        };
        let upem = f64::from(rec.loaded.units_per_em.max(1));
        let scale = |run: &CachedRun| {
            run.glyphs
                .iter()
                .map(|&(cid, advance)| (cid, (f64::from(advance) / upem) * font_size_pt))
                .collect()
        };

        if let Some(cached) = rec.runs.get(text) {
            if require_no_notdef && cached.missing_glyph {
                return Err(missing_glyph_error());
            }
            return Ok(Some((rec.resource.clone(), scale(cached))));
        }

        let shaped = rec.loaded.shape(text);
        let missing_glyph = shaped.glyphs.iter().any(|glyph| glyph.glyph_id == 0);
        if require_no_notdef && missing_glyph {
            return Err(missing_glyph_error());
        }
        let font_ref = FontRef::from_index(&rec.loaded.sfnt_bytes, 0)
            .map_err(|error| format!("Font metrics error: {error}"))?;
        let hmtx = font_ref.hmtx().ok();
        // A spread proof may register many fonts used elsewhere in the book.
        // Probe subsetting only once the font actually contributes glyphs.
        let can_subset = !shaped.glyphs.is_empty()
            && *rec.can_subset.get_or_insert_with(|| {
                !rec.loaded.permissions.no_subsetting
                    && subset_font(&rec.loaded.sfnt_bytes, &rec.remapper).is_ok()
            });
        let mut glyphs = Vec::with_capacity(shaped.glyphs.len());
        for (index, glyph) in shaped.glyphs.iter().enumerate() {
            let cid = if can_subset {
                rec.remapper.remap(glyph.glyph_id)
            } else {
                glyph.glyph_id
            };
            rec.cid_widths.entry(cid).or_insert_with(|| {
                let width = hmtx
                    .as_ref()
                    .and_then(|metrics| metrics.advance(skrifa::GlyphId::from(glyph.glyph_id)))
                    .unwrap_or(0);
                ((f64::from(width) * 1000.0) / upem).round() as u32
            });
            rec.cid_to_unicode.entry(cid).or_insert_with(|| {
                let start = glyph.cluster as usize;
                let end = shaped
                    .glyphs
                    .get(index + 1)
                    .map_or(text.len(), |next| (next.cluster as usize).min(text.len()));
                text.get(start..end)
                    .filter(|part| !part.is_empty())
                    .unwrap_or(" ")
                    .to_owned()
            });
            glyphs.push((cid, glyph.x_advance));
        }
        let run = CachedRun {
            glyphs,
            missing_glyph,
        };
        let encoded = scale(&run);
        if self.cached_runs < MAX_CACHED_RUNS && text.len() <= MAX_CACHED_RUN_BYTES {
            rec.runs.insert(text.to_owned(), run);
            self.cached_runs += 1;
        }
        Ok(Some((rec.resource.clone(), encoded)))
    }

    pub fn write_font_resources(&self, store: &mut PdfObjectStore) -> Result<String, String> {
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
            let subset = if rec.can_subset == Some(true) {
                // Page streams already contain remapped glyph IDs. Embedding
                // the original font here would make those IDs point elsewhere.
                Some(
                    subset_font(&rec.loaded.sfnt_bytes, &rec.remapper).map_err(|error| {
                        format!("Unable to subset font “{}”: {error}.", rec.loaded.family)
                    })?,
                )
            } else {
                None
            };
            let subset_bytes = subset.as_deref().unwrap_or(&rec.loaded.sfnt_bytes);

            let is_cff = rec.loaded.has_cff && !rec.loaded.has_glyf;
            let file_stream_id = if is_cff {
                store.push_stream("/Subtype /OpenType", subset_bytes, true)
            } else {
                store.push_stream(
                    &format!("/Length1 {}", subset_bytes.len()),
                    subset_bytes,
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

        Ok(if entries.is_empty() {
            String::new()
        } else {
            format!("/Font << {} >>", entries.join(" "))
        })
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn font_subsets_reuse_only_identical_sources_and_glyph_order() {
        let source =
            Arc::new(include_bytes!("../tests/fixtures/fonts/OpenSans-Regular.ttf").to_vec());
        let first = GlyphRemapper::new_from_glyphs(&[1, 2]);
        let other_order = GlyphRemapper::new_from_glyphs(&[2, 1]);
        let bytes = subset_font(&source, &first).unwrap();
        assert!(Arc::ptr_eq(&bytes, &subset_font(&source, &first).unwrap()));
        assert!(!Arc::ptr_eq(
            &bytes,
            &subset_font(&source, &other_order).unwrap()
        ));
        let other_source = Arc::new(source.as_ref().clone());
        assert!(!Arc::ptr_eq(
            &bytes,
            &subset_font(&other_source, &first).unwrap()
        ));
    }

    #[test]
    fn cached_pdf_runs_scale_and_keep_strict_missing_glyph_checks() {
        let fonts = FontManager::new();
        let family = "Open Sans".to_owned();
        let bytes = include_bytes!("../tests/fixtures/fonts/OpenSans-Regular.ttf");
        fonts.register_font_bytes(&family, bytes.to_vec()).unwrap();
        let mut registry = PdfFontRegistry::new();
        registry
            .register_manager_fonts(&fonts, std::slice::from_ref(&family), true)
            .unwrap();
        assert_eq!(registry.records[0].can_subset, None);

        let (resource, small) = registry
            .encode_text(&family, "office", 12.0, true)
            .unwrap()
            .unwrap();
        assert!(!small.is_empty());
        assert_eq!(registry.records[0].can_subset, Some(true));
        let (again, large) = registry
            .encode_text(&family, "office", 24.0, true)
            .unwrap()
            .unwrap();
        assert_eq!(registry.cached_runs, 1);
        assert_eq!(resource, again);
        assert_eq!(small.len(), large.len());
        for ((small_cid, small_width), (large_cid, large_width)) in small.iter().zip(&large) {
            assert_eq!(small_cid, large_cid);
            assert_eq!(*small_width * 2.0, *large_width);
        }
        let missing = "\u{10FFFF}";
        assert!(registry
            .encode_text(&family, missing, 12.0, false)
            .unwrap()
            .is_some());
        assert_eq!(registry.cached_runs, 2);
        assert!(registry.encode_text(&family, missing, 12.0, true).is_err());

        let mut store = PdfObjectStore::new();
        assert!(registry.write_font_resources(&mut store).is_ok());
        registry.records[0].remapper.remap(u16::MAX);
        let error = registry.write_font_resources(&mut store).unwrap_err();
        assert!(
            error.contains("Unable to subset font “Open Sans”"),
            "{error}"
        );
    }
}
