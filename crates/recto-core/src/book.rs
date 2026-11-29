use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};

use crate::model::types::{CanvasElement, ProjectState, Spread};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BookReference {
    pub key: String,
    pub chapter_id: String,
    pub element_id: String,
    pub paragraph_id: Option<String>,
    pub format: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BookChapter {
    pub id: String,
    pub file_path: String,
    pub title: String,
    pub force_recto_opening: bool,
    pub start_page_number: u32,
    pub page_count: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RectoBook {
    pub title: String,
    pub style_source_chapter_id: String,
    pub references: Vec<BookReference>,
    pub chapters: Vec<BookChapter>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BookProofPage {
    pub key: String,
    pub page_number: u32,
    pub chapter_id: String,
    pub chapter_title: String,
    pub page_id: Option<String>,
    pub spread_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchivedChapter {
    pub id: String,
    pub name: String,
    pub state: ProjectState,
    pub recto: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BookArchive {
    pub title: String,
    pub chapters: Vec<ArchivedChapter>,
    pub references: Vec<BookReference>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PaperStockPreset {
    Cream60lb,
    White50lb,
    White60lb,
    White70lb,
    Coated80lb,
    Coated100lb,
    Custom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BindingType {
    PaperbackPerfect,
    PaperbackFlaps,
    HardcoverCase,
}

#[derive(Debug, Clone)]
pub struct CoverSpineConfig {
    pub page_count: u32,
    pub stock_preset: PaperStockPreset,
    pub custom_caliper_mm: Option<f64>,
    pub trim_width_mm: f64,
    pub trim_height_mm: f64,
    pub binding_type: BindingType,
    pub bleed_mm: Option<f64>,
    pub french_flap_width_mm: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoverSpineMetrics {
    pub spine_width_mm: f64,
    pub spine_width_inches: f64,
    pub total_wrap_width_mm: f64,
    pub total_wrap_height_mm: f64,
    pub bleed_mm: f64,
    pub hinge_score_mm: f64,
    pub board_overhang_mm: f64,
    pub turn_in_wrap_mm: f64,
    pub flap_width_mm: f64,
    pub safety_margin_mm: f64,
    pub back_cover_x: f64,
    pub spine_x: f64,
    pub front_cover_x: f64,
    pub ingram_spark_compliant: bool,
    pub kdp_compliant: bool,
}

pub fn stock_caliper_mm(preset: PaperStockPreset) -> f64 {
    match preset {
        PaperStockPreset::Cream60lb => 0.0635,
        PaperStockPreset::White50lb => 0.0510,
        PaperStockPreset::White60lb => 0.0572,
        PaperStockPreset::White70lb => 0.0713,
        PaperStockPreset::Coated80lb => 0.0582,
        PaperStockPreset::Coated100lb => 0.0760,
        PaperStockPreset::Custom => 0.0600,
    }
}

pub fn calculate_cover_spine_metrics(config: &CoverSpineConfig) -> CoverSpineMetrics {
    let caliper = match (config.stock_preset, config.custom_caliper_mm) {
        (PaperStockPreset::Custom, Some(c)) if c > 0.0 => c,
        _ => stock_caliper_mm(config.stock_preset),
    };
    let sheets = f64::from(config.page_count.div_ceil(2));
    let spine_width_mm = ((sheets * caliper) * 100.0).round() / 100.0;
    let spine_width_mm = spine_width_mm.max(1.0);
    let spine_width_inches = ((spine_width_mm / 25.4) * 1000.0).round() / 1000.0;

    let mut bleed_mm = config.bleed_mm.unwrap_or(3.175);
    let hinge_score_mm;
    let mut board_overhang_mm = 0.0;
    let mut turn_in_wrap_mm = 0.0;
    let mut flap_width_mm = 0.0;
    let mut safety_margin_mm = 6.35;

    match config.binding_type {
        BindingType::PaperbackPerfect => {
            hinge_score_mm = 0.8;
        }
        BindingType::PaperbackFlaps => {
            hinge_score_mm = 0.8;
            flap_width_mm = config.french_flap_width_mm.unwrap_or(75.0);
        }
        BindingType::HardcoverCase => {
            board_overhang_mm = 3.0;
            hinge_score_mm = 10.0;
            turn_in_wrap_mm = 15.0;
            bleed_mm = turn_in_wrap_mm;
            safety_margin_mm = 12.0;
        }
    }

    let back_cover_width = config.trim_width_mm + board_overhang_mm;
    let front_cover_width = config.trim_width_mm + board_overhang_mm;
    let back_cover_height = config.trim_height_mm + board_overhang_mm * 2.0;
    let total_wrap_width_mm = ((bleed_mm * 2.0
        + flap_width_mm * 2.0
        + back_cover_width
        + front_cover_width
        + spine_width_mm
        + hinge_score_mm * 2.0)
        * 100.0)
        .round()
        / 100.0;
    let total_wrap_height_mm = ((back_cover_height + bleed_mm * 2.0) * 100.0).round() / 100.0;
    let back_cover_x = bleed_mm + flap_width_mm;
    let spine_x = back_cover_x + back_cover_width + hinge_score_mm;
    let front_cover_x = spine_x + spine_width_mm + hinge_score_mm;

    CoverSpineMetrics {
        spine_width_mm,
        spine_width_inches,
        total_wrap_width_mm,
        total_wrap_height_mm,
        bleed_mm,
        hinge_score_mm,
        board_overhang_mm,
        turn_in_wrap_mm,
        flap_width_mm,
        safety_margin_mm,
        back_cover_x,
        spine_x,
        front_cover_x,
        ingram_spark_compliant: spine_width_mm >= 2.5 && total_wrap_width_mm > 100.0,
        kdp_compliant: config.page_count >= 24 && spine_width_mm >= 1.5,
    }
}

/// Assembles multiple chapter snapshots into one continuous publication book with rectified page numbers and synced master styles.
pub fn assemble_book(
    book: &mut RectoBook,
    chapters: &HashMap<String, ProjectState>,
) -> Result<ProjectState, String> {
    if book.chapters.is_empty() {
        return Err("A book requires at least one chapter.".into());
    }
    let style_src = chapters
        .get(&book.style_source_chapter_id)
        .or_else(|| chapters.get(&book.chapters[0].id))
        .ok_or("Missing style source chapter.")?;
    let mut assembled = style_src.clone();
    assembled.settings.title = book.title.clone();
    assembled.spreads.clear();

    let mut page_num = 1u32;
    for chapter in &mut book.chapters {
        let mut ch_state = chapters
            .get(&chapter.id)
            .ok_or_else(|| format!("Missing chapter snapshot {}", chapter.id))?
            .clone();
        if chapter.force_recto_opening && page_num.is_multiple_of(2) {
            page_num += 1;
        }
        chapter.start_page_number = page_num;
        let mut ch_pages = 0u32;
        for mut sp in ch_state.spreads.drain(..) {
            sp.spread_index = assembled.spreads.len() as i32;
            for page in &mut sp.pages {
                page.page_number = page_num;
                page_num += 1;
                ch_pages += 1;
            }
            assembled.spreads.push(sp);
        }
        chapter.page_count = ch_pages;
    }

    let mut seen_ids = HashSet::new();
    for sp in &mut assembled.spreads {
        for el in &mut sp.elements {
            let mut candidate = el.id().to_string();
            if !seen_ids.insert(candidate.clone()) {
                candidate = format!("sp{}-{}", sp.spread_index, candidate);
                set_id(el, candidate);
            }
        }
    }
    Ok(assembled)
}

fn set_id(el: &mut CanvasElement, id: String) {
    match el {
        CanvasElement::Text(e) => e.id = id,
        CanvasElement::Image(e) => e.id = id,
        CanvasElement::Shape(e) => e.id = id,
        CanvasElement::Table(e) => e.id = id,
        CanvasElement::Path(e) => e.id = id,
    }
}

pub fn read_book_archive(
    json_str: &str,
    parse_chapter: &dyn Fn(&str) -> Result<ProjectState, String>,
) -> Result<BookArchive, String> {
    let saved: serde_json::Value =
        serde_json::from_str(json_str).map_err(|_| "Unsupported book archive.".to_string())?;
    let version = saved.get("version").and_then(|v| v.as_u64()).unwrap_or(0);
    let title = saved
        .get("title")
        .and_then(|v| v.as_str())
        .ok_or("Unsupported book archive.")?;
    let raw_chapters = saved
        .get("chapters")
        .and_then(|v| v.as_array())
        .ok_or("Unsupported book archive.")?;
    if !(version == 1 || version == 2) || raw_chapters.len() > 100 {
        return Err("Unsupported book archive.".into());
    }
    let mut chapters = Vec::with_capacity(raw_chapters.len());
    let mut ids = HashSet::new();
    for (idx, entry) in raw_chapters.iter().enumerate() {
        let name = entry
            .get("name")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .ok_or("Invalid chapter entry.")?;
        let recto = entry
            .get("recto")
            .and_then(|v| v.as_bool())
            .ok_or("Invalid chapter entry.")?;
        let id = if version == 2 {
            let raw_id = entry
                .get("id")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty() && s.len() <= 200)
                .ok_or("Invalid chapter entry.")?;
            raw_id.to_string()
        } else {
            format!("chapter-{}", idx + 1)
        };
        if !ids.insert(id.clone()) {
            return Err("Book chapter IDs must be unique.".into());
        }
        let state_val = entry.get("state").ok_or("Invalid chapter entry.")?;
        let state = parse_chapter(&state_val.to_string())?;
        chapters.push(ArchivedChapter {
            id,
            name: name.to_string(),
            state,
            recto,
        });
    }
    let references: Vec<BookReference> = if version == 2 {
        saved
            .get("references")
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .map_err(|_| "Invalid book reference list.".to_string())?
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    Ok(BookArchive {
        title: title.to_string(),
        chapters,
        references,
    })
}

pub fn proof_fingerprint(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub fn count_book_pages(spreads: &[Spread]) -> usize {
    spreads.iter().map(|s| s.pages.len()).sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::defaults::initial_editorial_state;

    #[test]
    fn computes_spine_metrics_and_assembles_book() {
        let metrics = calculate_cover_spine_metrics(&CoverSpineConfig {
            page_count: 250,
            stock_preset: PaperStockPreset::Cream60lb,
            custom_caliper_mm: None,
            trim_width_mm: 140.0,
            trim_height_mm: 216.0,
            binding_type: BindingType::PaperbackPerfect,
            bleed_mm: None,
            french_flap_width_mm: None,
        });
        assert!(metrics.spine_width_mm > 7.5);
        assert!(metrics.ingram_spark_compliant);
        assert!(metrics.kdp_compliant);

        let st = initial_editorial_state();
        let mut book = RectoBook {
            title: "Collected Works".into(),
            style_source_chapter_id: "c1".into(),
            references: vec![],
            chapters: vec![
                BookChapter {
                    id: "c1".into(),
                    file_path: "c1".into(),
                    title: "One".into(),
                    force_recto_opening: true,
                    start_page_number: 1,
                    page_count: 0,
                },
                BookChapter {
                    id: "c2".into(),
                    file_path: "c2".into(),
                    title: "Two".into(),
                    force_recto_opening: true,
                    start_page_number: 1,
                    page_count: 0,
                },
            ],
        };
        let mut map = HashMap::new();
        map.insert("c1".into(), st.clone());
        map.insert("c2".into(), st);
        let assembled = assemble_book(&mut book, &map).unwrap();
        assert_eq!(count_book_pages(&assembled.spreads), 6);
        // 3 pages in c1 -> page_num becomes 4 (even) -> c2 forced recto starts at 5!
        assert_eq!(book.chapters[1].start_page_number, 5);
    }
}
