use crate::model::types::{
    CanvasElement, CharacterStyle, MasterSpread, Page, ParagraphStyle, SectionSettings,
    StoryContent, StoryParagraph, StoryRevision, StoryRun, TableCell, TextElement, TextFormatting,
};
use std::collections::{HashMap, HashSet};

pub fn plain_story(text: &str, style_id: Option<&str>) -> StoryContent {
    let clean = text.replace("\r\n", "\n").replace('\r', "\n");
    let paragraphs = clean
        .split('\n')
        .map(|line| StoryParagraph {
            style_id: style_id.map(str::to_string),
            runs: vec![StoryRun {
                text: line.to_string(),
                ..Default::default()
            }],
            ..Default::default()
        })
        .collect();
    StoryContent {
        version: 1,
        paragraphs,
    }
}

pub fn story_text(content: &StoryContent) -> String {
    let bytes = content.paragraphs.len().saturating_sub(1)
        + content
            .paragraphs
            .iter()
            .flat_map(|paragraph| &paragraph.runs)
            .map(|run| run.text.len())
            .sum::<usize>();
    let mut text = String::with_capacity(bytes);
    for (index, paragraph) in content.paragraphs.iter().enumerate() {
        if index != 0 {
            text.push('\n');
        }
        for run in &paragraph.runs {
            text.push_str(&run.text);
        }
    }
    text
}

pub fn compact_runs(runs: Vec<StoryRun>) -> Vec<StoryRun> {
    let mut out: Vec<StoryRun> = Vec::new();
    for run in runs {
        if run.text.is_empty() {
            continue;
        }
        if let Some(prev) = out.last_mut() {
            let same_style = prev.character_style_id == run.character_style_id
                && prev.bold == run.bold
                && prev.italic == run.italic
                && prev.underline == run.underline
                && prev.font_family == run.font_family
                && prev.font_size_pt == run.font_size_pt
                && prev.color == run.color
                && prev.note_id.is_none()
                && run.note_id.is_none()
                && prev.reference.is_none()
                && run.reference.is_none()
                && prev.index_id.is_none()
                && run.index_id.is_none();
            if same_style {
                prev.text.push_str(&run.text);
                continue;
            }
        }
        out.push(run);
    }
    if out.is_empty() {
        out.push(StoryRun::default());
    }
    out
}

/// Applies plain-text replacement across a formatted StoryContent while keeping paragraph styles & run styling where intact.
pub fn edit_story(content: &StoryContent, next_text: &str) -> StoryContent {
    let prev = story_text(content);
    let normalized = if next_text.contains('\r') {
        std::borrow::Cow::Owned(next_text.replace("\r\n", "\n").replace('\r', "\n"))
    } else {
        std::borrow::Cow::Borrowed(next_text)
    };
    if prev == normalized.as_ref() {
        return content.clone();
    }
    let edit = crate::layout::manuscript::manuscript_edit_range(&prev, &normalized)
        .expect("changed story text");
    apply_story_edit(content, edit)
}

/// Apply a validated edit in story-wide Unicode scalar offsets.
pub fn apply_story_edit(
    content: &StoryContent,
    edit: crate::layout::manuscript::EditRange,
) -> StoryContent {
    let insert_slice = edit.replacement;
    let del_start = edit.start;
    let del_end = edit.end;

    let paragraphs = &content.paragraphs;
    if paragraphs.is_empty() {
        return plain_story(&insert_slice, None);
    }

    // Flatten with paragraph break tracking at char indices
    let mut char_cursor = 0usize;
    let mut result_paras = Vec::with_capacity(paragraphs.len());
    let mut current_runs: Vec<StoryRun> = Vec::new();
    let mut current_meta = paragraphs[0].without_runs();
    let mut inserted = false;

    for (p_idx, para) in paragraphs.iter().enumerate() {
        if p_idx > 0 {
            let br_pos = char_cursor;
            char_cursor += 1;
            let keep_break = br_pos < del_start || br_pos >= del_end;
            if !inserted && br_pos >= del_start {
                inserted = true;
                push_inserted_text(
                    &mut current_runs,
                    &mut result_paras,
                    &mut current_meta,
                    &insert_slice,
                    None,
                );
            }
            if keep_break {
                current_meta.runs = compact_runs(std::mem::take(&mut current_runs));
                result_paras.push(current_meta);
                current_meta = para.without_runs();
            }
        }
        for run in &para.runs {
            let r_start = char_cursor;
            let r_end = char_cursor + run.text.chars().count();
            char_cursor = r_end;
            let byte_at = |offset| {
                run.text
                    .char_indices()
                    .nth(offset)
                    .map_or(run.text.len(), |(byte, _)| byte)
            };

            if !inserted && del_start <= r_end && del_start >= r_start {
                let before_len = del_start - r_start;
                if before_len > 0 {
                    current_runs.push(run.with_text(run.text[..byte_at(before_len)].to_owned()));
                }
                inserted = true;
                let template_run = if del_start < r_end || before_len > 0 {
                    Some(run)
                } else {
                    None
                };
                push_inserted_text(
                    &mut current_runs,
                    &mut result_paras,
                    &mut current_meta,
                    &insert_slice,
                    template_run,
                );
                if del_end < r_end {
                    let after_idx = del_end - r_start;
                    current_runs.push(run.with_text(run.text[byte_at(after_idx)..].to_owned()));
                }
            } else if r_end <= del_start || r_start >= del_end {
                current_runs.push(run.clone());
            } else if r_start < del_start && r_end > del_start {
                current_runs
                    .push(run.with_text(run.text[..byte_at(del_start - r_start)].to_owned()));
            } else if r_start < del_end && r_end > del_end {
                current_runs.push(run.with_text(run.text[byte_at(del_end - r_start)..].to_owned()));
            }
        }
    }
    if !inserted {
        push_inserted_text(
            &mut current_runs,
            &mut result_paras,
            &mut current_meta,
            &insert_slice,
            None,
        );
    }
    current_meta.runs = compact_runs(current_runs);
    result_paras.push(current_meta);
    StoryContent {
        version: 1,
        paragraphs: result_paras,
    }
}

fn push_inserted_text(
    current_runs: &mut Vec<StoryRun>,
    result_paras: &mut Vec<StoryParagraph>,
    current_meta: &mut StoryParagraph,
    inserted: &str,
    template: Option<&StoryRun>,
) {
    if inserted.is_empty() {
        return;
    }
    for (i, part) in inserted.split('\n').enumerate() {
        if i > 0 {
            let mut finished = current_meta.without_runs();
            finished.runs = compact_runs(std::mem::take(current_runs));
            result_paras.push(finished);
            current_meta.id = None;
        }
        if !part.is_empty() {
            let text = part.to_owned();
            let mut r = match template {
                Some(run) => run.with_text(text),
                None => StoryRun {
                    text,
                    ..Default::default()
                },
            };
            r.note_id = None;
            r.reference = None;
            r.index_id = None;
            current_runs.push(r);
        }
    }
}

pub fn resolve_paragraph_style(
    styles: &[ParagraphStyle],
    style_id: Option<&str>,
) -> Option<ParagraphStyle> {
    let target_id = style_id?;
    // Paragraph styles already contain the effective values. The last
    // definition wins, as in the previous ID map, even with a missing parent.
    styles.iter().rev().find(|s| s.id == target_id).cloned()
}

pub fn resolve_character_formatting(
    styles: &[CharacterStyle],
    style_id: Option<&str>,
) -> TextFormatting {
    let mut result = TextFormatting::default();
    let mut cursor = style_id;
    let mut seen = HashSet::new();
    while let Some(id) = cursor {
        let Some(style) = styles.iter().find(|s| s.id == id) else {
            break;
        };
        // Child values win, including explicit false. Bound cyclic input.
        result.bold = result.bold.or(style.bold);
        result.italic = result.italic.or(style.italic);
        result.underline = result.underline.or(style.underline);
        result.font_size_pt = result.font_size_pt.or(style.font_size_pt);
        result.font_family = result.font_family.or_else(|| style.font_family.clone());
        result.color = result.color.or_else(|| style.color.clone());
        cursor = style.based_on_id.as_deref();
        if cursor.is_none() || !seen.insert(id) || seen.len() >= 64 {
            break;
        }
    }
    result
}

pub fn resolve_master_spread(
    masters: &[MasterSpread],
    master_id: Option<&str>,
    page_sides: &[String],
) -> Vec<CanvasElement> {
    let Some(start_id) = master_id else {
        return Vec::new();
    };
    let by_id: HashMap<&str, &MasterSpread> = masters.iter().map(|m| (m.id.as_str(), m)).collect();
    let mut chain = Vec::new();
    let mut seen = HashSet::new();
    let mut cursor = Some(start_id);
    while let Some(id) = cursor {
        if !seen.insert(id) || chain.len() >= 32 {
            break;
        }
        let Some(m) = by_id.get(id).copied() else {
            break;
        };
        chain.push(m);
        cursor = m.parent_master_id.as_deref();
    }
    let mut out = Vec::new();
    for m in chain.into_iter().rev() {
        for el in &m.elements {
            let side_matches = m
                .pages
                .iter()
                .find(|p| p.id == el.page_id())
                .is_none_or(|mp| {
                    page_sides
                        .iter()
                        .any(|s| s == &mp.side || mp.side == "single")
                });
            if side_matches {
                out.push(el.clone());
            }
        }
    }
    out
}

pub fn master_dependencies(
    masters: &[MasterSpread],
    used_ids: &[Option<String>],
) -> HashSet<String> {
    let by_id: HashMap<&str, &MasterSpread> = masters.iter().map(|m| (m.id.as_str(), m)).collect();
    let mut out = HashSet::new();
    for mid in used_ids.iter().flatten() {
        let mut cursor = Some(mid.as_str());
        while let Some(id) = cursor {
            if !out.insert(id.to_string()) {
                break;
            }
            cursor = by_id.get(id).and_then(|m| m.parent_master_id.as_deref());
        }
    }
    out
}

pub fn format_page_number(number: u32, numbering: &str) -> String {
    match numbering {
        "lower-alpha" | "lowerAlpha" => alpha_number(number, false),
        "upper-alpha" | "upperAlpha" => alpha_number(number, true),
        "lower-roman" | "lowerRoman" => roman_number(number).to_lowercase(),
        "upper-roman" | "upperRoman" => roman_number(number),
        _ => number.to_string(),
    }
}

fn alpha_number(mut n: u32, upper: bool) -> String {
    if n == 0 {
        return "0".to_string();
    }
    let base = if upper { b'A' } else { b'a' };
    let mut chars = Vec::new();
    while n > 0 {
        n -= 1;
        chars.push((base + (n % 26) as u8) as char);
        n /= 26;
    }
    chars.into_iter().rev().collect()
}

fn roman_number(mut n: u32) -> String {
    if n == 0 {
        return "0".to_string();
    }
    const TABLE: [(u32, &str); 13] = [
        (1000, "M"),
        (900, "CM"),
        (500, "D"),
        (400, "CD"),
        (100, "C"),
        (90, "XC"),
        (50, "L"),
        (40, "XL"),
        (10, "X"),
        (9, "IX"),
        (5, "V"),
        (4, "IV"),
        (1, "I"),
    ];
    let mut out = String::new();
    for (val, sym) in TABLE {
        while n >= val {
            out.push_str(sym);
            n -= val;
        }
    }
    out
}

pub fn format_page_label(page: &Page, fallback_number: u32) -> String {
    match &page.section {
        Some(SectionSettings {
            numbering,
            prefix,
            start_number,
            ..
        }) => format!("{prefix}{}", format_page_number(*start_number, numbering)),
        None => fallback_number.to_string(),
    }
}

#[derive(Debug, Clone)]
pub struct GridCell<'a> {
    pub row: usize,
    pub column: usize,
    pub col_span: usize,
    pub row_span: usize,
    pub cell: &'a TableCell,
}

pub fn table_grid(cells: &[Vec<TableCell>]) -> Vec<Vec<GridCell<'_>>> {
    let rows = cells.len();
    let cols = cells.first().map_or(0, Vec::len);
    let mut covered = vec![vec![false; cols]; rows];
    let mut grid: Vec<Vec<GridCell<'_>>> = Vec::with_capacity(rows);

    for (r, row_cells) in cells.iter().enumerate() {
        let mut grid_row = Vec::new();
        for (c, cell) in row_cells.iter().enumerate() {
            if covered[r][c] {
                continue;
            }
            let cs = (cell.col_span.unwrap_or(1) as usize).max(1).min(cols - c);
            let rs = (cell.row_span.unwrap_or(1) as usize).max(1).min(rows - r);
            for cov_r in &mut covered[r..r + rs] {
                for slot in &mut cov_r[c..c + cs] {
                    *slot = true;
                }
            }
            grid_row.push(GridCell {
                row: r,
                column: c,
                col_span: cs,
                row_span: rs,
                cell,
            });
        }
        grid.push(grid_row);
    }
    grid
}

pub fn record_story_revision(
    revisions: &mut Vec<StoryRevision>,
    story_id: &str,
    before: &StoryContent,
    replacement: &str,
    author: &str,
    note: &str,
) {
    let rev = StoryRevision {
        id: format!("rev-{story_id}-{}", revisions.len() + 1),
        story_id: story_id.to_string(),
        author: author.to_string(),
        note: note.to_string(),
        created_at: 0.0,
        resolved_at: None,
        status: "pending".to_string(),
        before: before.clone(),
        start: 0,
        end: 0,
        replacement: replacement.to_string(),
    };
    revisions.push(rev);
}

/// Heads follow document order. The links, never the stacking order, determine
/// the order of continuation frames. Refuse ambiguous ownership before writing.
pub fn text_threads(
    spreads: &[crate::model::types::Spread],
) -> Result<Vec<Vec<&TextElement>>, String> {
    element_threads(spreads.iter().flat_map(|s| &s.elements))
}

/// Resolve a separate namespace, such as the parent spreads, without copying its artwork.
pub fn element_threads<'a>(
    elements: impl Iterator<Item = &'a CanvasElement>,
) -> Result<Vec<Vec<&'a TextElement>>, String> {
    let mut index = HashMap::new();
    let mut heads = Vec::new();
    for element in elements {
        let CanvasElement::Text(frame) = element else {
            continue;
        };
        if index.insert(frame.id.as_str(), frame.as_ref()).is_some() {
            return Err(format!("Duplicate text frame ID: {}", frame.id));
        }
        if frame.prev_frame_id.is_none() {
            heads.push(frame.as_ref());
        }
    }
    let mut threads = Vec::with_capacity(heads.len());
    let mut seen = HashSet::new();
    for head in heads {
        let mut chain = vec![head];
        let mut frame = head;
        loop {
            if !seen.insert(frame.id.as_str()) {
                return Err(format!("Repeated text frame: {}", frame.id));
            }
            let Some(id) = frame.next_frame_id.as_deref() else {
                break;
            };
            let next = *index
                .get(id)
                .ok_or_else(|| format!("Missing continuation: {id}"))?;
            if next.prev_frame_id.as_deref() != Some(&frame.id) {
                return Err(format!(
                    "Inconsistent text frame link: {} to {id}",
                    frame.id
                ));
            }
            chain.push(next);
            frame = next;
        }
        threads.push(chain);
    }
    if seen.len() != index.len() {
        return Err("A text thread has a missing head or cyclic links.".into());
    }
    Ok(threads)
}

pub fn story_frames<'a>(
    spreads: &'a [crate::model::types::Spread],
    head_id: &str,
) -> Vec<&'a TextElement> {
    story_frames_from_index(&index_story_frames(spreads), head_id)
}

pub fn index_story_frames(
    spreads: &[impl std::borrow::Borrow<crate::model::types::Spread>],
) -> HashMap<&str, &TextElement> {
    spreads
        .iter()
        .flat_map(|s| s.borrow().elements.iter())
        .filter_map(|el| match el {
            CanvasElement::Text(t) => Some((t.id.as_str(), t.as_ref())),
            _ => None,
        })
        .collect()
}

pub fn story_frames_from_index<'a>(
    by_id: &HashMap<&str, &'a TextElement>,
    head_id: &str,
) -> Vec<&'a TextElement> {
    let mut frames = Vec::new();
    let mut cursor = Some(head_id);
    let mut seen = HashSet::new();
    while let Some(id) = cursor {
        if !seen.insert(id) {
            break;
        }
        let Some(frame) = by_id.get(id).copied() else {
            break;
        };
        frames.push(frame);
        cursor = frame.next_frame_id.as_deref();
    }
    frames
}

/// Resolve only missing attributes. Keep the stored child sparse so a later
/// change to a parent still propagates and explicit zeroes remain overrides.
pub fn resolved_object_style(
    styles: &[crate::model::types::ObjectStyle],
    id: &str,
) -> Option<crate::model::types::ObjectStyle> {
    let mut resolved = styles.iter().find(|s| s.id == id)?.clone();
    let mut next = resolved.based_on_id.as_deref();
    let mut visited = std::collections::HashSet::from([id]);
    while let Some(parent) = next
        .filter(|id| visited.insert(*id))
        .and_then(|id| styles.iter().find(|s| s.id == id))
    {
        resolved.background_color = resolved
            .background_color
            .or_else(|| parent.background_color.clone());
        resolved.border_color = resolved
            .border_color
            .or_else(|| parent.border_color.clone());
        resolved.border_width_mm = resolved.border_width_mm.or(parent.border_width_mm);
        resolved.opacity = resolved.opacity.or(parent.opacity);
        resolved.stroke_dash = resolved.stroke_dash.or_else(|| parent.stroke_dash.clone());
        resolved.padding_mm = resolved.padding_mm.or(parent.padding_mm);
        resolved.shadow = resolved.shadow.or_else(|| parent.shadow.clone());
        resolved.text_wrap = resolved.text_wrap.or_else(|| parent.text_wrap.clone());
        next = parent.based_on_id.as_deref();
    }
    Some(resolved)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paragraph_resolution_returns_the_last_effective_definition() {
        let mut styles = crate::model::defaults::default_paragraph_styles();
        let mut child = styles[0].clone();
        child.based_on_id = Some(child.id.clone());
        child.keep_together = Some(true);
        styles.push(child.clone());
        assert_eq!(
            resolve_paragraph_style(&styles, Some(&child.id)).as_ref(),
            Some(&child)
        );
        assert!(resolve_paragraph_style(&styles, Some("absent")).is_none());
    }

    #[test]
    fn edits_story_keeping_formatting_runs() {
        let content = StoryContent {
            version: 1,
            paragraphs: vec![StoryParagraph {
                id: Some("p1".into()),
                style_id: Some("style-body".into()),
                runs: vec![
                    StoryRun {
                        text: "Hello ".into(),
                        bold: Some(true),
                        ..Default::default()
                    },
                    StoryRun {
                        text: "world".into(),
                        italic: Some(true),
                        ..Default::default()
                    },
                ],
                ..Default::default()
            }],
        };
        let edited = edit_story(&content, "Hello rust world");
        assert_eq!(story_text(&edited), "Hello rust world");
        assert_eq!(edited.paragraphs[0].style_id.as_deref(), Some("style-body"));

        let multilingual = plain_story("Я🍎本\n古い文🌿", Some("style-body"));
        for revised in [
            "Я🍎新しい本\n古い文🌿",
            "Я🍎本\n古い文",
            "Я🍎本\n古い文🌿末",
            "🍎本\n古い文🌿",
        ] {
            let edited = edit_story(&multilingual, revised);
            assert_eq!(story_text(&edited), revised);
            assert_eq!(edited.paragraphs[0].style_id.as_deref(), Some("style-body"));
        }
    }

    #[test]
    fn explicit_story_edit_preserves_identical_text_in_other_styled_runs() {
        let mut content = plain_story("猫\n猫", None);
        content.paragraphs[0].id = Some("first".into());
        content.paragraphs[1].id = Some("second".into());
        content.paragraphs[1].runs[0].bold = Some(true);
        let revised = apply_story_edit(
            &content,
            crate::layout::manuscript::EditRange {
                start: 2,
                end: 3,
                replacement: "魚".into(),
            },
        );
        assert_eq!(story_text(&revised), "猫\n魚");
        assert_eq!(revised.paragraphs[0], content.paragraphs[0]);
        assert_eq!(revised.paragraphs[1].id.as_deref(), Some("second"));
        assert_eq!(revised.paragraphs[1].runs[0].bold, Some(true));
    }

    #[test]
    fn formats_roman_and_alpha_page_numbers() {
        assert_eq!(format_page_number(4, "lower-roman"), "iv");
        assert_eq!(format_page_number(27, "upper-alpha"), "AA");
        assert_eq!(format_page_number(1999, "upper-roman"), "MCMXCIX");
    }
}
