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

mod merge;

/// Assembles multiple chapter snapshots into one continuous publication book with rectified page numbers and synced master styles.
pub fn assemble_book(
    book: &mut RectoBook,
    chapters: &HashMap<String, ProjectState>,
) -> Result<ProjectState, String> {
    assemble_chapters(book, chapters, None, &mut Vec::new())
}

/// During refresh, reserve every retained chapter's identities first. In particular
/// a newly inserted frame in chapter one cannot rename anything in chapter two.
pub fn assemble_chapters(
    book: &mut RectoBook,
    chapters: &HashMap<String, ProjectState>,
    refresh: Option<(&ProjectState, &str)>,
    conflicts: &mut Vec<String>,
) -> Result<ProjectState, String> {
    if book.chapters.is_empty() {
        return Err("A book requires at least one chapter.".into());
    }
    let style_src = chapters
        .get(&book.style_source_chapter_id)
        .or_else(|| chapters.get(&book.chapters[0].id))
        .ok_or("Missing style source chapter.")?;
    let mut assembled = refresh.map_or(style_src, |(base, _)| base).clone();
    assembled.cross_references = None;
    assembled.settings.title = book.title.clone();
    assembled.spreads.clear();

    let mut frame_ids = HashSet::new();
    let mut page_ids = HashSet::new();
    let mut spread_ids = HashSet::new();
    let mut story_ids = HashSet::new();
    let mut paragraph_ids = HashSet::new();
    let mut reference_ids = HashSet::new();
    if let Some((_, target)) = refresh {
        for chapter in book.chapters.iter().filter(|c| c.id != target) {
            let id = &chapter.id;
            let state = chapters
                .get(id)
                .ok_or_else(|| format!("Missing chapter snapshot {id}"))?;
            for sp in &state.spreads {
                spread_ids.insert(sp.id.clone());
                page_ids.extend(sp.pages.iter().map(|p| p.id.clone()));
                for element in &sp.elements {
                    frame_ids.insert(element.id().to_owned());
                    if let Some(story) = story_id(element) {
                        story_ids.insert(story.to_owned());
                    }
                    paragraph_ids.extend(paragraphs(element).map(str::to_owned));
                }
            }
            for r in state.cross_references.iter().flatten() {
                if !reference_ids.insert(r.id.clone()) {
                    return Err(format!("Duplicate reference in chapter {id}"));
                }
            }
        }
    }
    let mut page_num = 1u32;
    for chapter in &mut book.chapters {
        let ch_state = chapters
            .get(&chapter.id)
            .ok_or_else(|| format!("Missing chapter snapshot {}", chapter.id))?;
        if chapter.force_recto_opening && page_num.is_multiple_of(2) {
            page_num += 1;
        }
        chapter.start_page_number = page_num;
        let mut ch_pages = 0u32;
        // Resolve all collisions before copying any frames. A head can link
        // forward into a later spread, including one copied from a template.
        let mut ids = ChapterIds::default();
        let mut local = HashSet::new();
        let retained = refresh.is_some_and(|(_, target)| target != chapter.id);
        if !retained {
            if refresh.is_some() || !std::ptr::eq(ch_state, style_src) {
                ids.merge_metadata(&mut assembled, ch_state, &chapter.id, conflicts)?;
            }
            let mut stories = HashSet::new();
            let mut paragraphs_seen = HashSet::new();
            for spread in &ch_state.spreads {
                for element in &spread.elements {
                    if !local.insert(element.id()) {
                        return Err(format!(
                            "Ambiguous frame ID in chapter {}: {}",
                            chapter.id,
                            element.id()
                        ));
                    }
                    if let Some(new) = unique_id(&mut frame_ids, element.id(), &chapter.id) {
                        ids.frames.insert(element.id().into(), new);
                    }
                    if let Some(id) = story_id(element).filter(|id| stories.insert(*id)) {
                        if let Some(new) = unique_id(&mut story_ids, id, &chapter.id) {
                            ids.stories.insert(id.into(), new);
                        }
                    }
                    for id in paragraphs(element).filter(|id| paragraphs_seen.insert(*id)) {
                        if let Some(new) = unique_id(&mut paragraph_ids, id, &chapter.id) {
                            ids.paragraphs.insert(id.into(), new);
                        }
                    }
                }
            }
            for element in ch_state.spreads.iter().flat_map(|s| s.elements.iter()) {
                check_links(element, &local)?;
            }
        }
        for mut r in ch_state.cross_references.iter().flatten().cloned() {
            if !retained {
                if !local.contains(r.target_element_id.as_str()) {
                    conflicts.push(format!(
                        "{} · skipped unresolved reference {}",
                        chapter.id, r.id
                    ));
                    continue;
                }
                remap(&mut r.target_element_id, &ids.frames);
                if let Some(new) = unique_id(&mut reference_ids, &r.id, &chapter.id) {
                    conflicts.push(format!("Reference {} imported as {new}", r.id));
                    r.id = new;
                }
            }
            assembled.cross_references.get_or_insert_default().push(r);
        }
        for reference in book
            .references
            .iter_mut()
            .filter(|r| r.chapter_id == chapter.id)
        {
            remap(&mut reference.element_id, &ids.frames);
            remap_option(&mut reference.paragraph_id, &ids.paragraphs);
        }
        for mut sp in ch_state.spreads.iter().cloned() {
            sp.spread_index = assembled.spreads.len() as i32;
            if let Some(new) = (!retained)
                .then(|| unique_id(&mut spread_ids, &sp.id, &chapter.id))
                .flatten()
            {
                sp.id = new;
            }
            let mut pages = HashMap::new();
            for page in &mut sp.pages {
                if let Some(new) = (!retained)
                    .then(|| unique_id(&mut page_ids, &page.id, &chapter.id))
                    .flatten()
                {
                    pages.insert(std::mem::replace(&mut page.id, new.clone()), new);
                }
                page.page_number = page_num;
                page_num += 1;
                ch_pages += 1;
            }
            // Mutable iteration detaches shared artwork and story arrays.
            if !pages.is_empty() || ids != ChapterIds::default() {
                for frame in &mut sp.elements {
                    if let Some(new) = pages.get(frame.page_id()) {
                        frame.set_page_id(new.clone());
                    }
                    ids.update(frame);
                }
            }
            assembled.spreads.push(sp);
        }
        if ch_pages == 0 {
            return Err(format!("Empty chapter {}", chapter.id));
        }
        chapter.page_count = ch_pages;
    }

    Ok(assembled)
}

fn unique_id(seen: &mut HashSet<String>, id: &str, chapter: &str) -> Option<String> {
    if seen.insert(id.to_owned()) {
        return None;
    }
    let mut new = format!("{chapter}-{id}");
    while !seen.insert(new.clone()) {
        new.push('_');
    }
    Some(new)
}

fn remap(id: &mut String, map: &HashMap<String, String>) {
    if let Some(new) = map.get(id) {
        id.clone_from(new);
    }
}

fn story_id(element: &CanvasElement) -> Option<&str> {
    match element {
        CanvasElement::Text(t) => t.story_id.as_deref(),
        CanvasElement::Table(t) => t.table_story_id.as_deref(),
        _ => None,
    }
}
fn paragraphs(element: &CanvasElement) -> impl Iterator<Item = &str> {
    let content = match element {
        CanvasElement::Text(t) => [t.story_content.as_ref(), t.text_content.as_ref()],
        _ => [None, None],
    };
    content
        .into_iter()
        .flatten()
        .flat_map(|c| c.paragraphs.iter())
        .filter_map(|p| p.id.as_deref())
}
fn check_links(element: &CanvasElement, local: &HashSet<&str>) -> Result<(), String> {
    let check = |id: &str| {
        if local.contains(id) {
            Ok(())
        } else {
            Err(format!(
                "Frame {} links outside its chapter to {id}",
                element.id()
            ))
        }
    };
    let anchor = match element {
        CanvasElement::Text(t) => {
            for id in [&t.prev_frame_id, &t.next_frame_id, &t.caption_for_id]
                .into_iter()
                .flatten()
            {
                check(id)?;
            }
            &t.anchor
        }
        CanvasElement::Table(t) => {
            for id in [&t.prev_frame_id, &t.next_frame_id].into_iter().flatten() {
                check(id)?;
            }
            &t.anchor
        }
        CanvasElement::Shape(s) => &s.anchor,
        CanvasElement::Path(p) => &p.anchor,
        CanvasElement::Image(i) => &i.anchor,
    };
    if let Some(a) = anchor {
        check(&a.parent_text_id)?;
    }
    Ok(())
}
fn remap_option(id: &mut Option<String>, map: &HashMap<String, String>) {
    if let Some(id) = id {
        remap(id, map);
    }
}

#[derive(Default, PartialEq)]
struct ChapterIds {
    paragraphs: HashMap<String, String>,
    paragraph_styles: HashMap<String, String>,
    character_styles: HashMap<String, String>,
    object_styles: HashMap<String, String>,
    frames: HashMap<String, String>,
    stories: HashMap<String, String>,
}

impl ChapterIds {
    fn update(&self, element: &mut CanvasElement) {
        if let Some(new) = self.frames.get(element.id()) {
            set_id(element, new.clone());
        }
        let object = match element {
            CanvasElement::Text(t) => {
                remap_option(&mut t.paragraph_style_id, &self.paragraph_styles);
                &mut t.object_style_id
            }
            CanvasElement::Image(t) => &mut t.object_style_id,
            CanvasElement::Table(t) => &mut t.object_style_id,
            CanvasElement::Shape(t) => &mut t.object_style_id,
            CanvasElement::Path(t) => &mut t.object_style_id,
        };
        remap_option(object, &self.object_styles);
        let anchor = match element {
            CanvasElement::Text(t) => {
                for id in [
                    &mut t.prev_frame_id,
                    &mut t.next_frame_id,
                    &mut t.caption_for_id,
                ]
                .into_iter()
                .flatten()
                {
                    remap(id, &self.frames);
                }
                if let Some(id) = &mut t.story_id {
                    remap(id, &self.stories);
                }
                for content in [&mut t.story_content, &mut t.text_content]
                    .into_iter()
                    .flatten()
                {
                    for paragraph in &mut content.paragraphs {
                        remap_option(&mut paragraph.id, &self.paragraphs);
                        remap_option(&mut paragraph.style_id, &self.paragraph_styles);
                        for run in &mut paragraph.runs {
                            remap_option(&mut run.character_style_id, &self.character_styles);
                            if let Some(reference) = &mut run.reference {
                                remap(&mut reference.target_element_id, &self.frames);
                                remap_option(&mut reference.target_paragraph_id, &self.paragraphs);
                            }
                        }
                    }
                }
                &mut t.anchor
            }
            CanvasElement::Table(t) => {
                for id in [&mut t.prev_frame_id, &mut t.next_frame_id]
                    .into_iter()
                    .flatten()
                {
                    remap(id, &self.frames);
                }
                if let Some(id) = &mut t.table_story_id {
                    remap(id, &self.stories);
                }
                &mut t.anchor
            }
            CanvasElement::Image(i) => &mut i.anchor,
            CanvasElement::Shape(s) => &mut s.anchor,
            CanvasElement::Path(p) => &mut p.anchor,
        };
        if let Some(anchor) = anchor {
            remap(&mut anchor.parent_text_id, &self.frames);
        }
    }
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
    let value =
        serde_json::from_str(json_str).map_err(|_| "Unsupported book archive.".to_string())?;
    read_book_archive_value(value, |chapter| parse_chapter(&chapter.to_string()))
}

/// Consume each chapter once. Callers with a parsed JSON validator can avoid
/// serializing and parsing the entire manuscript a second time.
pub fn read_book_archive_value(
    mut saved: serde_json::Value,
    parse_chapter: impl Fn(serde_json::Value) -> Result<ProjectState, String>,
) -> Result<BookArchive, String> {
    let version = saved.get("version").and_then(|v| v.as_u64()).unwrap_or(0);
    let title = saved
        .get("title")
        .and_then(|v| v.as_str())
        .ok_or("Unsupported book archive.")?
        .to_owned();
    let raw_chapters = saved
        .get_mut("chapters")
        .and_then(|v| v.as_array_mut())
        .ok_or("Unsupported book archive.")?;
    if !(version == 1 || version == 2) || raw_chapters.len() > 100 {
        return Err("Unsupported book archive.".into());
    }
    let mut chapters = Vec::with_capacity(raw_chapters.len());
    let mut ids = HashSet::new();
    for (idx, entry) in raw_chapters.iter_mut().enumerate() {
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
        let name = name.to_owned();
        let state_val = entry
            .get_mut("state")
            .ok_or("Invalid chapter entry.")?
            .take();
        let state = parse_chapter(state_val)?;
        chapters.push(ArchivedChapter {
            id,
            name,
            state,
            recto,
        });
    }
    let references: Vec<BookReference> = if version == 2 {
        saved
            .get_mut("references")
            .map(serde_json::Value::take)
            .map(serde_json::from_value)
            .transpose()
            .map_err(|_| "Invalid book reference list.".to_string())?
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    Ok(BookArchive {
        title,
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
        assert!(std::ptr::eq(
            &assembled.spreads[0].elements[0],
            &map["c1"].spreads[0].elements[0]
        ));
        assert_ne!(
            assembled.spreads[2].elements[0].id(),
            map["c2"].spreads[0].elements[0].id()
        );
        assert_ne!(assembled.spreads[0].id, assembled.spreads[2].id);
        assert_ne!(
            assembled.spreads[0].pages[0].id,
            assembled.spreads[2].pages[0].id
        );
        // 3 pages in c1 -> page_num becomes 4 (even) -> c2 forced recto starts at 5!
        assert_eq!(book.chapters[1].start_page_number, 5);
    }

    #[test]
    fn repeated_template_preserves_chapter_local_threads_and_references() {
        let mut state = initial_editorial_state();
        let mut frames = state.spreads.iter_mut().flat_map(|s| {
            s.elements
                .iter_mut()
                .filter_map(|el| match el {
                    CanvasElement::Text(t) => Some(t),
                    _ => None,
                })
                .take(1)
        });
        let head = frames.next().unwrap();
        let tail = frames.next().unwrap();
        head.next_frame_id = Some(tail.id.clone());
        tail.prev_frame_id = Some(head.id.clone());
        head.story_id = Some("intro".into());
        tail.story_id = head.story_id.clone();
        let mut book = RectoBook {
            title: "Anthology".into(),
            style_source_chapter_id: "a".into(),
            references: vec![BookReference {
                key: "key".into(),
                chapter_id: "b".into(),
                element_id: tail.id.clone(),
                paragraph_id: None,
                format: "page".into(),
            }],
            chapters: ["a", "b"]
                .map(|id| BookChapter {
                    id: id.into(),
                    title: id.into(),
                    file_path: String::new(),
                    force_recto_opening: false,
                    start_page_number: 0,
                    page_count: 0,
                })
                .to_vec(),
        };
        let chapters = HashMap::from([("a".to_owned(), state.clone()), ("b".to_owned(), state)]);
        let result = assemble_book(&mut book, &chapters).unwrap();
        let frames: Vec<_> = result
            .spreads
            .iter()
            .flat_map(|s| s.elements.iter())
            .filter_map(|e| match e {
                CanvasElement::Text(t) if t.story_id.is_some() => Some(t),
                _ => None,
            })
            .collect();
        assert_eq!(frames.len(), 4);
        assert_ne!(frames[0].story_id, frames[2].story_id);
        assert_eq!(frames[2].story_id, frames[3].story_id);
        assert_eq!(frames[2].next_frame_id.as_ref(), Some(&frames[3].id));
        assert_eq!(frames[3].prev_frame_id.as_ref(), Some(&frames[2].id));
        assert_eq!(book.references[0].element_id, frames[3].id);
        assert!(result.spreads[3]
            .pages
            .iter()
            .any(|p| p.id == frames[3].page_id));
    }
}
