use regex::Regex;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use crate::model::types::{
    CanvasElement, IndexEntry, Page, ProjectState, StoryContent, StoryParagraph, StoryRun,
    TextElement,
};
use crate::story::{format_page_label, plain_story, story_text};

pub fn publication_id(prefix: &str, key: &str) -> String {
    let digest = Sha256::digest(key.as_bytes());
    let hex: String = digest.iter().take(6).map(|b| format!("{b:02x}")).collect();
    format!("{prefix}-{hex}")
}

pub fn content_of(frame: &TextElement) -> StoryContent {
    if let Some(sc) = &frame.story_content {
        return sc.clone();
    }
    if let Some(tc) = &frame.text_content {
        return tc.clone();
    }
    plain_story(
        frame.raw_story_text.as_deref().unwrap_or(&frame.text),
        frame.paragraph_style_id.as_deref(),
    )
}

pub fn story_heads(state: &ProjectState) -> Vec<&TextElement> {
    let mut out = Vec::new();
    for spread in &state.spreads {
        for el in &spread.elements {
            if let CanvasElement::Text(t) = el {
                if t.prev_frame_id.is_none() {
                    out.push(t.as_ref());
                }
            }
        }
    }
    out
}

pub fn hidden_edition_ids(state: &ProjectState) -> HashSet<String> {
    state
        .conditions
        .as_deref()
        .unwrap_or_default()
        .iter()
        .filter(|c| !c.visible)
        .map(|c| c.id.clone())
        .collect()
}

pub fn apply_edition_visibility(state: &mut ProjectState) -> Result<(), String> {
    let hidden = hidden_edition_ids(state);
    let nonprinting_layers: HashSet<String> = state
        .layers
        .iter()
        .filter(|l| l.printable == Some(false))
        .map(|l| l.id.clone())
        .collect();
    let mut removed_notes = HashSet::new();
    let mut excluded = HashSet::new();

    for spread in state.spreads.iter_mut() {
        filter_spread_elements(
            &mut spread.elements,
            &hidden,
            &nonprinting_layers,
            &mut removed_notes,
            &mut excluded,
        )?;
    }
    for master in state.master_spreads.iter_mut() {
        filter_spread_elements(
            &mut master.elements,
            &hidden,
            &nonprinting_layers,
            &mut removed_notes,
            &mut excluded,
        )?;
    }

    if !excluded.is_empty() {
        for spread in &mut state.spreads {
            spread.elements.retain(|el| {
                if let CanvasElement::Text(t) = el {
                    let is_cap = t.generated.as_ref().is_some_and(|g| g.kind == "caption");
                    if is_cap {
                        if let Some(target) = &t.caption_for_id {
                            return !excluded.contains(target);
                        }
                    }
                }
                true
            });
        }
    }

    if !removed_notes.is_empty() {
        state
            .settings
            .footnotes
            .retain(|n| !removed_notes.contains(&n.id));
    }
    Ok(())
}

fn filter_spread_elements(
    elements: &mut Vec<CanvasElement>,
    hidden: &HashSet<String>,
    nonprinting_layers: &HashSet<String>,
    removed_notes: &mut HashSet<String>,
    excluded: &mut HashSet<String>,
) -> Result<(), String> {
    let mut kept = Vec::with_capacity(elements.len());
    for mut el in elements.drain(..) {
        let (nonprinting, layer_id, condition_id, linked) = match &el {
            CanvasElement::Text(t) => (
                t.nonprinting == Some(true),
                t.layer_id.as_deref().unwrap_or("layer-1"),
                t.condition_id.as_deref(),
                t.prev_frame_id.is_some() || t.next_frame_id.is_some(),
            ),
            CanvasElement::Table(tbl) => (
                tbl.nonprinting == Some(true),
                tbl.layer_id.as_deref().unwrap_or("layer-1"),
                tbl.condition_id.as_deref(),
                tbl.prev_frame_id.is_some() || tbl.next_frame_id.is_some(),
            ),
            CanvasElement::Image(i) => (
                i.nonprinting == Some(true),
                i.layer_id.as_deref().unwrap_or("layer-1"),
                i.condition_id.as_deref(),
                false,
            ),
            CanvasElement::Shape(s) => (
                s.nonprinting == Some(true),
                s.layer_id.as_deref().unwrap_or("layer-1"),
                s.condition_id.as_deref(),
                false,
            ),
            CanvasElement::Path(p) => (
                p.nonprinting == Some(true),
                p.layer_id.as_deref().unwrap_or("layer-1"),
                p.condition_id.as_deref(),
                false,
            ),
        };
        let cond_hidden = condition_id.is_some_and(|cid| hidden.contains(cid));
        let layer_hidden = nonprinting_layers.contains(layer_id);
        if nonprinting || layer_hidden || cond_hidden {
            if linked {
                return Err(
                    "An excluded frame is linked. Include it in the publication or unlink it before export.".into(),
                );
            }
            excluded.insert(el.id().to_string());
            if let CanvasElement::Text(t) = &el {
                if let Some(sc) = &t.story_content {
                    for p in &sc.paragraphs {
                        for r in &p.runs {
                            if let Some(nid) = &r.note_id {
                                removed_notes.insert(nid.clone());
                            }
                        }
                    }
                }
            }
            continue;
        }
        if let CanvasElement::Text(t) = &mut el {
            if t.prev_frame_id.is_none() {
                if let Some(sc) = &t.story_content {
                    let orig_len = sc.paragraphs.len();
                    let mut remaining = Vec::new();
                    for p in &sc.paragraphs {
                        if let Some(cid) = &p.condition_id {
                            if hidden.contains(cid) {
                                for r in &p.runs {
                                    if let Some(nid) = &r.note_id {
                                        removed_notes.insert(nid.clone());
                                    }
                                }
                                continue;
                            }
                        }
                        remaining.push(p.clone());
                    }
                    if remaining.len() != orig_len {
                        let new_content = StoryContent {
                            version: 1,
                            paragraphs: if remaining.is_empty() {
                                vec![StoryParagraph {
                                    runs: vec![StoryRun::default()],
                                    ..Default::default()
                                }]
                            } else {
                                remaining
                            },
                        };
                        let plain = story_text(&new_content);
                        t.story_content = Some(new_content.clone());
                        t.text_content = Some(new_content);
                        t.raw_story_text = Some(plain.clone());
                        t.text = plain;
                    }
                }
            }
        }
        kept.push(el);
    }
    *elements = kept;
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicationCaption {
    pub id: String,
    pub kind: String,
    pub number: String,
    pub label: String,
    pub title: String,
    pub page: String,
    pub page_number: u32,
}

pub fn can_caption(element: &CanvasElement) -> bool {
    match element {
        CanvasElement::Image(_) => true,
        CanvasElement::Table(t) => t.prev_frame_id.is_none(),
        _ => false,
    }
}

pub fn publication_captions(state: &ProjectState) -> Vec<PublicationCaption> {
    let pages: Vec<&Page> = state.spreads.iter().flat_map(|s| s.pages.iter()).collect();
    let mut chapters = HashMap::new();
    let mut chapter = 1u32;
    for (idx, p) in pages.iter().enumerate() {
        if idx > 0 && p.section.is_some() {
            chapter += 1;
        }
        chapters.insert(p.id.as_str(), chapter);
    }
    let hidden: HashSet<&str> = state
        .layers
        .iter()
        .filter(|l| !l.visible)
        .map(|l| l.id.as_str())
        .collect();
    let editions: HashSet<&str> = state
        .conditions
        .as_deref()
        .unwrap_or_default()
        .iter()
        .filter(|c| !c.visible)
        .map(|c| c.id.as_str())
        .collect();

    let visible_elements: Vec<&CanvasElement> = state
        .spreads
        .iter()
        .flat_map(|s| s.elements.iter())
        .filter(|el| !element_hidden(el, &hidden, &editions))
        .collect();
    let by_id: HashMap<&str, &CanvasElement> =
        visible_elements.iter().map(|el| (el.id(), *el)).collect();
    let page_map: HashMap<&str, (usize, &Page)> = pages
        .iter()
        .enumerate()
        .map(|(idx, p)| (p.id.as_str(), (idx, *p)))
        .collect();

    let mut caps: Vec<(&TextElement, &CanvasElement, usize)> = Vec::new();
    for el in &visible_elements {
        if let CanvasElement::Text(t) = el {
            if t.generated.as_ref().is_some_and(|g| g.kind == "caption") {
                if let Some(target_id) = &t.caption_for_id {
                    if let Some(target) = by_id.get(target_id.as_str()) {
                        if can_caption(target) {
                            if let Some((idx, _)) = page_map.get(target.page_id()) {
                                caps.push((t.as_ref(), *target, *idx));
                            }
                        }
                    }
                }
            }
        }
    }
    caps.sort_by(|a, b| {
        a.2.cmp(&b.2).then_with(|| {
            element_pos(a.1)
                .partial_cmp(&element_pos(b.1))
                .unwrap_or(std::cmp::Ordering::Equal)
        })
    });

    let mut counters: HashMap<(u32, &str), u32> = HashMap::new();
    caps.into_iter()
        .map(|(frame, target, idx)| {
            let kind = if matches!(target, CanvasElement::Table(_)) {
                "Table"
            } else {
                "Figure"
            };
            let ch = *chapters.get(target.page_id()).unwrap_or(&1);
            let count = counters.entry((ch, kind)).or_insert(0);
            *count += 1;
            let number = format!("{ch}.{}", *count);
            let page_obj = page_map
                .get(frame.page_id.as_str())
                .map(|(_, p)| *p)
                .unwrap_or(pages[idx]);
            let label = format!("{kind} {number}");
            let title = frame
                .generated
                .as_ref()
                .map(|g| g.title.clone())
                .unwrap_or_default();
            PublicationCaption {
                id: frame.id.clone(),
                kind: kind.into(),
                number,
                label,
                title,
                page: format_page_label(page_obj, page_obj.page_number),
                page_number: pages[idx].page_number,
            }
        })
        .collect()
}

fn element_hidden(el: &CanvasElement, hidden: &HashSet<&str>, editions: &HashSet<&str>) -> bool {
    let (pb, ed_only, lid, cid) = match el {
        CanvasElement::Text(t) => (
            t.pasteboard == Some(true),
            t.editorial_only == Some(true),
            t.layer_id.as_deref(),
            t.condition_id.as_deref(),
        ),
        CanvasElement::Image(i) => (
            i.pasteboard == Some(true),
            i.editorial_only == Some(true),
            i.layer_id.as_deref(),
            i.condition_id.as_deref(),
        ),
        CanvasElement::Shape(s) => (
            s.pasteboard == Some(true),
            s.editorial_only == Some(true),
            s.layer_id.as_deref(),
            s.condition_id.as_deref(),
        ),
        CanvasElement::Table(tbl) => (
            tbl.pasteboard == Some(true),
            tbl.editorial_only == Some(true),
            tbl.layer_id.as_deref(),
            tbl.condition_id.as_deref(),
        ),
        CanvasElement::Path(p) => (
            p.pasteboard == Some(true),
            p.editorial_only == Some(true),
            p.layer_id.as_deref(),
            p.condition_id.as_deref(),
        ),
    };
    pb || ed_only
        || lid.is_some_and(|l| hidden.contains(l))
        || cid.is_some_and(|c| editions.contains(c))
}

fn element_pos(el: &CanvasElement) -> (f64, f64, i32) {
    match el {
        CanvasElement::Text(e) => (e.y, e.x, e.z_index),
        CanvasElement::Image(e) => (e.y, e.x, e.z_index),
        CanvasElement::Shape(e) => (e.y, e.x, e.z_index),
        CanvasElement::Table(e) => (e.y, e.x, e.z_index),
        CanvasElement::Path(e) => (e.y, e.x, e.z_index),
    }
}

pub fn reading_order_key(el: &CanvasElement) -> (f64, f64, f64, i32) {
    let ro = match el {
        CanvasElement::Text(e) => e.reading_order,
        CanvasElement::Image(e) => e.reading_order,
        CanvasElement::Shape(e) => e.reading_order,
        CanvasElement::Table(e) => e.reading_order,
        CanvasElement::Path(e) => e.reading_order,
    }
    .map(f64::from)
    .unwrap_or(f64::INFINITY);
    let (y, x, z) = element_pos(el);
    (ro, y, x, z)
}

#[derive(Debug, Clone)]
pub struct ReadingEntry<'a> {
    pub spread_index: usize,
    pub element: &'a CanvasElement,
    pub page: u32,
    pub page_id: String,
    pub rank: usize,
}

pub fn reading_entries(state: &ProjectState) -> Vec<ReadingEntry<'_>> {
    let hidden_layers: HashSet<&str> = state
        .layers
        .iter()
        .filter(|l| !l.visible || l.printable == Some(false))
        .map(|l| l.id.as_str())
        .collect();
    let hidden_editions: HashSet<&str> = state
        .conditions
        .as_deref()
        .unwrap_or_default()
        .iter()
        .filter(|c| !c.visible)
        .map(|c| c.id.as_str())
        .collect();
    let mut entries = Vec::new();
    for (spread_index, spread) in state.spreads.iter().enumerate() {
        let mut by_page: HashMap<&str, Vec<&CanvasElement>> = HashMap::new();
        for el in &spread.elements {
            let (nonprint, opacity) = match el {
                CanvasElement::Text(e) => (e.nonprinting == Some(true), e.opacity),
                CanvasElement::Image(e) => (e.nonprinting == Some(true), e.opacity),
                CanvasElement::Shape(e) => (e.nonprinting == Some(true), e.opacity),
                CanvasElement::Table(e) => (e.nonprinting == Some(true), e.opacity),
                CanvasElement::Path(e) => (e.nonprinting == Some(true), e.opacity),
            };
            if nonprint || opacity <= 0.0 || element_hidden(el, &hidden_layers, &hidden_editions) {
                continue;
            }
            by_page.entry(el.page_id()).or_default().push(el);
        }
        for page in &spread.pages {
            if let Some(mut list) = by_page.remove(page.id.as_str()) {
                list.sort_by(|a, b| {
                    reading_order_key(a)
                        .partial_cmp(&reading_order_key(b))
                        .unwrap_or(std::cmp::Ordering::Equal)
                });
                for (rank, element) in list.into_iter().enumerate() {
                    entries.push(ReadingEntry {
                        spread_index,
                        element,
                        page: page.page_number,
                        page_id: page.id.clone(),
                        rank,
                    });
                }
            }
        }
    }
    entries
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicationHeading {
    pub spread_index: usize,
    pub paragraph_index: usize,
    /// Frame-local Unicode scalar range, excluding paragraph separators.
    pub range: std::ops::Range<usize>,
    pub element_id: String,
    pub paragraph_id: Option<String>,
    pub title: String,
    pub level: u8,
    pub page_number: u32,
    pub page_id: String,
}

pub fn publication_headings(state: &ProjectState) -> Vec<PublicationHeading> {
    let styles: HashMap<&str, Option<&str>> = state
        .paragraph_styles
        .iter()
        .map(|s| (s.id.as_str(), s.pdf_tag.as_deref()))
        .collect();
    let level_for =
        |style: Option<&str>| match style.and_then(|id| styles.get(id).copied().flatten()) {
            Some("Title" | "H1") => 1,
            Some("H2") => 2,
            Some("H3") => 3,
            Some("H4") => 4,
            Some("H5") => 5,
            Some("H6") => 6,
            _ => 0,
        };
    let mut headings = Vec::new();
    for entry in reading_entries(state) {
        let CanvasElement::Text(t) = entry.element else {
            continue;
        };
        let frame_style = t.paragraph_style_id.as_deref();
        let mut offset = 0;
        let mut push =
            |level, paragraph_index, paragraph_id: Option<&String>, title: &str, offset: usize| {
                let start = offset + title.chars().take_while(|c| c.is_whitespace()).count();
                let title = title.trim();
                if !title.is_empty() {
                    headings.push(PublicationHeading {
                        spread_index: entry.spread_index,
                        paragraph_index,
                        range: start..start + title.chars().count(),
                        element_id: t.id.clone(),
                        paragraph_id: paragraph_id.cloned(),
                        title: title.to_owned(),
                        level,
                        page_number: entry.page,
                        page_id: entry.page_id.clone(),
                    });
                }
            };
        // A thread head stores the entire manuscript, including later pages.
        // Index its composed slice when available so downstream headings
        // point to their own frame. Borrow paragraphs instead of cloning them.
        let linked = t.next_frame_id.is_some() || t.prev_frame_id.is_some();
        let content = if linked {
            t.text_content.as_ref()
        } else {
            t.story_content.as_ref().or(t.text_content.as_ref())
        };
        if let Some(content) = content {
            for (index, para) in content.paragraphs.iter().enumerate() {
                let level = level_for(para.style_id.as_deref().or(frame_style));
                if level > 0 {
                    let title: String = para.runs.iter().map(|r| r.text.as_str()).collect();
                    push(level, index, para.id.as_ref(), &title, offset);
                }
                offset += para
                    .runs
                    .iter()
                    .map(|r| r.text.chars().count())
                    .sum::<usize>()
                    + 1;
            }
        } else {
            let level = level_for(frame_style);
            if level > 0 {
                let text = if linked {
                    &t.text
                } else {
                    t.raw_story_text.as_deref().unwrap_or(&t.text)
                };
                for (index, line) in text.split(['\r', '\n']).enumerate() {
                    push(level, index, None, line, offset);
                    offset += line.chars().count() + 1;
                }
            }
        }
    }
    headings
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConcordanceTerm {
    pub term: String,
    pub topic: String,
    pub subtopics: Vec<String>,
    pub see: Option<String>,
    pub see_also: Option<Vec<String>>,
}

pub fn parse_concordance(source: &str) -> Result<Vec<ConcordanceTerm>, String> {
    if source.len() > 200_000 {
        return Err("The concordance is limited to 200,000 characters.".into());
    }
    let rows: Vec<&str> = source
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .collect();
    if rows.len() > 500 {
        return Err("Use up to 500 concordance terms at a time.".into());
    }
    let mut terms = Vec::with_capacity(rows.len());
    for (idx, line) in rows.iter().enumerate() {
        let cols: Vec<&str> = line.split('\t').map(str::trim).collect();
        let term = cols.first().copied().unwrap_or("");
        let path = cols
            .get(1)
            .copied()
            .filter(|s| !s.is_empty())
            .unwrap_or(term);
        let xref = cols.get(2).copied().unwrap_or("");
        let mut path_parts = path.split('>').map(str::trim);
        let topic = path_parts.next().unwrap_or("").to_string();
        let subtopics: Vec<String> = path_parts.map(str::to_string).collect();
        if term.is_empty()
            || term.len() > 300
            || topic.is_empty()
            || subtopics.len() > 3
            || subtopics.iter().any(String::is_empty)
        {
            return Err(format!(
                "Invalid concordance row {}. Use a term, then a tab and up to four topic levels.",
                idx + 1
            ));
        }
        let lower_xref = xref.to_ascii_lowercase();
        let see_also = if lower_xref.starts_with("see also:") {
            let list: Vec<String> = xref[9..]
                .split(';')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect();
            Some(list)
        } else {
            None
        };
        let see = if see_also.is_none() && lower_xref.starts_with("see:") {
            Some(xref[4..].trim().to_string())
        } else {
            None
        };
        if !xref.is_empty() && see.is_none() && see_also.as_ref().is_none_or(Vec::is_empty) {
            return Err(format!(
                "Row {}: use “See:” or “See also:” followed by a topic.",
                idx + 1
            ));
        }
        terms.push(ConcordanceTerm {
            term: term.to_string(),
            topic,
            subtopics,
            see,
            see_also,
        });
    }
    Ok(terms)
}

pub fn apply_concordance(
    state: &mut ProjectState,
    terms: &[ConcordanceTerm],
    whole_words: bool,
) -> Result<usize, String> {
    let locked_layers: HashSet<String> = state
        .layers
        .iter()
        .filter(|l| l.locked)
        .map(|l| l.id.clone())
        .collect();
    let page_numbers: HashMap<String, u32> = state
        .spreads
        .iter()
        .flat_map(|s| s.pages.iter().map(|p| (p.id.clone(), p.page_number)))
        .collect();
    let patterns: Vec<Regex> = terms
        .iter()
        .map(|t| {
            let escaped = regex::escape(&t.term);
            let pat = if whole_words {
                format!(r"(?i)\b{escaped}\b")
            } else {
                format!(r"(?i){escaped}")
            };
            Regex::new(&pat).map_err(|e| e.to_string())
        })
        .collect::<Result<_, _>>()?;

    let mut total_matches = 0usize;
    let entries = state.index_entries.get_or_insert_with(Vec::new);
    for spread in &mut state.spreads {
        for el in &mut spread.elements {
            let CanvasElement::Text(t) = el else { continue };
            if t.prev_frame_id.is_some()
                || t.generated.is_some()
                || t.pasteboard == Some(true)
                || t.locked
                || t.layer_id
                    .as_deref()
                    .is_some_and(|l| locked_layers.contains(l))
            {
                continue;
            }
            let content = content_of(t);
            let text = story_text(&content);
            let mut accepted: Vec<(usize, usize, usize)> = Vec::new();
            for (t_idx, re) in patterns.iter().enumerate() {
                for m in re.find_iter(&text) {
                    if accepted
                        .iter()
                        .any(|(s, e, _)| m.start() < *e && m.end() > *s)
                    {
                        continue;
                    }
                    accepted.push((m.start(), m.end(), t_idx));
                    total_matches += 1;
                    if total_matches > 10_000 {
                        return Err("More than 10,000 matches. Apply a smaller concordance.".into());
                    }
                }
            }
            if accepted.is_empty() {
                continue;
            }
            let page_number = page_numbers.get(&t.page_id).copied().unwrap_or(1);
            for (m_idx, (_, _, term_idx)) in accepted.iter().enumerate() {
                let term = &terms[*term_idx];
                entries.push(IndexEntry {
                    id: format!("conc-{}-{}-{}", t.id, page_number, m_idx),
                    topic: term.topic.clone(),
                    subtopic: term.subtopics.first().cloned(),
                    subtopics: Some(term.subtopics.clone()),
                    see: term.see.clone(),
                    see_also: term.see_also.clone(),
                    page_number: f64::from(page_number),
                    element_id: Some(t.id.clone()),
                    authority_category: None,
                });
            }
        }
    }
    Ok(total_matches)
}

#[derive(Default)]
struct IndexNode {
    children: BTreeMap<String, IndexNode>,
    pages: BTreeMap<u32, (String, Option<String>)>,
    see: BTreeSet<String>,
    see_also: BTreeSet<String>,
}

pub fn hierarchical_index(entries: &[IndexEntry], pages: &[Page]) -> Vec<StoryParagraph> {
    let by_num: HashMap<u32, &Page> = pages.iter().map(|p| (p.page_number, p)).collect();
    let mut roots: BTreeMap<String, IndexNode> = BTreeMap::new();

    for entry in entries {
        let mut path = vec![entry.topic.clone()];
        if let Some(subs) = &entry.subtopics {
            path.extend(subs.iter().cloned());
        } else if let Some(sub) = &entry.subtopic {
            path.push(sub.clone());
        }
        path.truncate(4);

        let mut cursor = &mut roots;
        let mut target_node: Option<*mut IndexNode> = None;
        for segment in path {
            let node = cursor.entry(segment).or_default();
            target_node = Some(node as *mut IndexNode);
            cursor = &mut node.children;
        }
        if let Some(ptr) = target_node {
            // Safe: unique mutable borrow of a node inside our local tree.
            let node = unsafe { &mut *ptr };
            if let Some(s) = &entry.see {
                node.see.insert(s.clone());
            }
            if let Some(sa) = &entry.see_also {
                for item in sa {
                    node.see_also.insert(item.clone());
                }
            }
            if entry.see.is_none() && entry.page_number > 0.0 {
                let pn = entry.page_number.round() as u32;
                if let Some(p) = by_num.get(&pn) {
                    let label = format_page_label(p, pn);
                    node.pages.insert(pn, (label, entry.element_id.clone()));
                }
            }
        }
    }

    fn visit(name: &str, node: &IndexNode, depth: usize, out: &mut Vec<StoryParagraph>) {
        let mut runs = vec![StoryRun {
            text: format!(
                "{}{}{}",
                "    ".repeat(depth),
                name,
                if node.pages.is_empty() { "" } else { "  " }
            ),
            ..Default::default()
        }];
        let labels: Vec<(u32, String, Option<String>)> = node
            .pages
            .iter()
            .map(|(n, (l, el))| (*n, l.clone(), el.clone()))
            .collect();
        let mut i = 0usize;
        while i < labels.len() {
            if i > 0 {
                runs.push(StoryRun {
                    text: ", ".into(),
                    ..Default::default()
                });
            }
            let mut last = i;
            while last + 1 < labels.len() && labels[last + 1].0 == labels[last].0 + 1 {
                last += 1;
            }
            runs.push(StoryRun {
                text: labels[i].1.clone(),
                ..Default::default()
            });
            if last >= i + 2 {
                runs.push(StoryRun {
                    text: "–".into(),
                    ..Default::default()
                });
                runs.push(StoryRun {
                    text: labels[last].1.clone(),
                    ..Default::default()
                });
                i = last;
            }
            i += 1;
        }
        if !node.see.is_empty() {
            let sep = if node.pages.is_empty() { "  " } else { ". " };
            runs.push(StoryRun {
                text: format!(
                    "{sep}See {}",
                    node.see.iter().cloned().collect::<Vec<_>>().join("; ")
                ),
                italic: Some(true),
                ..Default::default()
            });
        }
        if !node.see_also.is_empty() {
            let sep = if node.pages.is_empty() { "  " } else { ". " };
            runs.push(StoryRun {
                text: format!(
                    "{sep}See also {}",
                    node.see_also.iter().cloned().collect::<Vec<_>>().join("; ")
                ),
                italic: Some(true),
                ..Default::default()
            });
        }
        out.push(StoryParagraph {
            runs,
            ..Default::default()
        });
        for (child_name, child) in &node.children {
            visit(child_name, child, depth + 1, out);
        }
    }

    let mut out = Vec::new();
    let mut initial = String::new();
    for (name, node) in &roots {
        let letter = name
            .chars()
            .next()
            .map(|c| c.to_uppercase().to_string())
            .unwrap_or_else(|| "#".into());
        if letter != initial {
            initial = letter.clone();
            out.push(StoryParagraph {
                runs: vec![StoryRun {
                    text: format!("[ {letter} ]"),
                    bold: Some(true),
                    ..Default::default()
                }],
                ..Default::default()
            });
        }
        visit(name, node, 0, &mut out);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headings_use_visible_thread_slices_and_their_own_page_numbers() {
        let mut state = crate::model::defaults::initial_editorial_state();
        let mut first = plain_story("Opening", Some("style-h1"));
        first.paragraphs[0].id = Some("start".into());
        let second = plain_story("Continuation", Some("style-h2"));
        let mut whole = first.clone();
        whole.paragraphs.extend(second.paragraphs.clone());
        state.spreads[0].elements = vec![CanvasElement::from(TextElement {
            id: "head".into(),
            page_id: "page-1".into(),
            next_frame_id: Some("tail".into()),
            story_content: Some(whole),
            text_content: Some(first),
            ..Default::default()
        })]
        .into();
        // Chapters from separate files can reuse page IDs.
        state.spreads[1].pages[0].id = "page-1".into();
        state.spreads[1].elements = vec![
            CanvasElement::from(TextElement {
                id: "tail".into(),
                page_id: "page-1".into(),
                prev_frame_id: Some("head".into()),
                text_content: Some(second),
                ..Default::default()
            }),
            CanvasElement::from(TextElement {
                id: "plain".into(),
                page_id: "page-3".into(),
                raw_story_text: Some("  First \r\n\rLast ".into()),
                paragraph_style_id: Some("style-title".into()),
                ..Default::default()
            }),
        ]
        .into();
        let headings = publication_headings(&state);
        assert_eq!(headings.len(), 4);
        assert_eq!(headings[0].paragraph_id.as_deref(), Some("start"));
        assert_eq!(headings[0].page_number, 1);
        assert_eq!(headings[1].page_number, 2);
        assert_eq!(headings[1].element_id, "tail");
        assert_eq!(headings[1].spread_index, 1);
        assert_eq!(headings[1].range, 0..12);
        assert_eq!(headings[1].level, 2);
        assert_eq!(headings[2].title, "First");
        assert_eq!(headings[3].title, "Last");
    }

    #[test]
    fn parses_concordance_and_builds_index() {
        let terms =
            parse_concordance("Knuth\tTypography>Knuth-Plass\tSee also: Justification; Hyphens")
                .unwrap();
        assert_eq!(terms.len(), 1);
        assert_eq!(terms[0].topic, "Typography");
        assert_eq!(terms[0].subtopics, vec!["Knuth-Plass"]);

        let entries = vec![
            IndexEntry {
                id: "1".into(),
                topic: "Kerning".into(),
                subtopic: None,
                subtopics: None,
                see: None,
                see_also: None,
                page_number: 1.0,
                element_id: None,
                authority_category: None,
            },
            IndexEntry {
                id: "2".into(),
                topic: "Kerning".into(),
                subtopic: None,
                subtopics: None,
                see: None,
                see_also: None,
                page_number: 2.0,
                element_id: None,
                authority_category: None,
            },
            IndexEntry {
                id: "3".into(),
                topic: "Kerning".into(),
                subtopic: None,
                subtopics: None,
                see: None,
                see_also: None,
                page_number: 3.0,
                element_id: None,
                authority_category: None,
            },
        ];
        let pages: Vec<Page> = (1..=3)
            .map(|n| Page {
                id: format!("p-{n}"),
                page_number: n,
                side: "right".into(),
                section: None,
            })
            .collect();
        let paras = hierarchical_index(&entries, &pages);
        let flat: String = paras
            .iter()
            .flat_map(|p| p.runs.iter().map(|r| r.text.as_str()))
            .collect();
        assert!(flat.contains("1–3"));
    }
}
