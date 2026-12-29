use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use unicode_segmentation::UnicodeSegmentation;

use recto_core::layout::pagination::{footnote_columns, Note, NotePlacement};
use recto_core::model::types::{
    BaselineGridSettings, CanvasElement, CharacterStyle, DocumentSettings, Footnote, Page,
    ParagraphStyle, ProjectState, Spread, StoryContent, StoryParagraph, StoryRun, TableCell,
    TableElement, TextElement,
};

use crate::fonts::FontManager;
use crate::hyphenation::{cjk_run_slices, graphemes, hyphenate_language, nonbreaking};
use crate::wrap_geometry::{available_text_interval, prepare_wrap_obstacles};

const PT_TO_MM: f64 = 25.4 / 72.0;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunStyle {
    pub font_family: String,
    pub font_size_pt: f64,
    pub color: String,
    pub letter_spacing_pt: f64,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorySegment {
    pub text: String,
    pub x: f64,
    pub width: f64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub baseline_offset_mm: f64,
    pub style: RunStyle,
}

fn is_zero(value: &f64) -> bool {
    *value == 0.0
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoryLine {
    pub segments: Vec<StorySegment>,
    pub y: f64,
    pub height: f64,
    pub start: usize,
    pub end: usize,
    pub column: usize,
}

impl StoryLine {
    pub fn bottom(&self) -> f64 {
        self.y
            + self.height
            + self
                .segments
                .first()
                .map_or(0.0, |segment| segment.baseline_offset_mm)
    }
}

#[derive(Debug, Clone)]
pub struct StoryLayoutOptions<'a> {
    pub obstacles: &'a [CanvasElement],
    pub position_text: bool,
    pub baseline_grid: Option<&'a BaselineGridSettings>,
}

impl Default for StoryLayoutOptions<'_> {
    fn default() -> Self {
        Self {
            obstacles: &[],
            position_text: true,
            baseline_grid: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoryCompositionResult {
    pub lines: Vec<StoryLine>,
    pub consumed: usize,
    pub overset: bool,
}

#[derive(Debug, Clone, Default)]
pub struct ResolvedParagraphStyle {
    pub first_line_indent_mm: f64,
    pub left_indent_mm: f64,
    pub right_indent_mm: f64,
    pub space_before_mm: f64,
    pub space_after_mm: f64,
    pub font_family: Option<String>,
    pub font_size_pt: Option<f64>,
    pub line_height: Option<f64>,
    pub letter_spacing_pt: Option<f64>,
    pub color: Option<String>,
    pub alignment: Option<String>,
    pub snap_to_baseline: Option<bool>,
    pub keep_with_next: bool,
    pub keep_together: bool,
    pub orphan_lines: usize,
    pub widow_lines: usize,
    pub hyphenate: bool,
    pub language: Option<String>,
    pub cjk_line_break: bool,
    pub bold: Option<bool>,
    pub italic: Option<bool>,
    pub drop_cap_lines: Option<u32>,
}

pub fn resolve_paragraph_style(
    para: &StoryParagraph,
    styles: &[ParagraphStyle],
) -> ResolvedParagraphStyle {
    let mut res = ResolvedParagraphStyle::default();
    if let Some(sid) = para.style_id.as_deref() {
        if let Some(st) = styles.iter().find(|s| s.id == sid) {
            // Walk only inherited measurements. Zero is a local override.
            let mut current = Some(st);
            let mut measures = [None; 5];
            for _ in 0..styles.len() {
                let Some(style) = current else {
                    break;
                };
                for (slot, value) in measures.iter_mut().zip([
                    style.first_line_indent_mm,
                    style.left_indent_mm,
                    style.right_indent_mm,
                    style.space_before_mm,
                    style.space_after_mm,
                ]) {
                    *slot = slot.or(value);
                }
                current = style
                    .based_on_id
                    .as_ref()
                    .and_then(|id| styles.iter().find(|s| s.id == *id));
            }
            [
                res.first_line_indent_mm,
                res.left_indent_mm,
                res.right_indent_mm,
                res.space_before_mm,
                res.space_after_mm,
            ] = measures.map(|v| v.unwrap_or_default());
            res.font_family = Some(st.font_family.clone());
            res.font_size_pt = Some(st.font_size_pt);
            res.line_height = Some(st.line_height);
            res.letter_spacing_pt = Some(st.letter_spacing_pt);
            res.color = Some(st.color.clone());
            res.alignment = Some(st.alignment.clone());
            res.snap_to_baseline = Some(st.snap_to_baseline);
            res.keep_with_next = st.keep_with_next.unwrap_or(false);
            res.keep_together = st.keep_together.unwrap_or(false);
            res.orphan_lines = st.orphan_lines.unwrap_or(0) as usize;
            res.widow_lines = st.widow_lines.unwrap_or(0) as usize;
            res.hyphenate = st.hyphenate.unwrap_or(false);
            res.language = st.language.clone();
            res.cjk_line_break = st.cjk_line_break.unwrap_or(false);
            res.bold = st.bold;
            res.italic = st.italic;
            res.drop_cap_lines = st.drop_cap_lines;
        }
    }
    if let Some(fmt) = para.formatting.as_ref().and_then(|v| v.as_object()) {
        for (key, slot) in [
            ("firstLineIndentMm", &mut res.first_line_indent_mm),
            ("leftIndentMm", &mut res.left_indent_mm),
            ("rightIndentMm", &mut res.right_indent_mm),
            ("spaceBeforeMm", &mut res.space_before_mm),
            ("spaceAfterMm", &mut res.space_after_mm),
        ] {
            if let Some(v) = fmt.get(key).and_then(|v| v.as_f64()) {
                *slot = v;
            }
        }
        if let Some(v) = fmt.get("fontFamily").and_then(|x| x.as_str()) {
            res.font_family = Some(v.to_string());
        }
        if let Some(v) = fmt.get("fontSizePt").and_then(|x| x.as_f64()) {
            res.font_size_pt = Some(v);
        }
        if let Some(v) = fmt.get("lineHeight").and_then(|x| x.as_f64()) {
            res.line_height = Some(v);
        }
        if let Some(v) = fmt.get("snapToBaseline").and_then(|x| x.as_bool()) {
            res.snap_to_baseline = Some(v);
        }
        if let Some(v) = fmt.get("letterSpacingPt").and_then(|x| x.as_f64()) {
            res.letter_spacing_pt = Some(v);
        }
        if let Some(v) = fmt.get("alignment").and_then(|x| x.as_str()) {
            res.alignment = Some(v.to_string());
        }
        if let Some(v) = fmt.get("color").and_then(|x| x.as_str()) {
            res.color = Some(v.to_string());
        }
        if let Some(v) = fmt.get("hyphenate").and_then(|x| x.as_bool()) {
            res.hyphenate = v;
        }
    }
    if let Some(lang) = para.language.as_deref() {
        let low = lang.to_ascii_lowercase();
        let primary = low.split('-').next().unwrap_or("en");
        res.language = match primary {
            "de" | "fr" | "ru" | "ja" | "zh" | "ko" => Some(primary.to_string()),
            _ if low == "en-us" => Some("en-US".into()),
            _ => res.language,
        };
    }
    res
}

pub fn resolve_run_style(
    frame: &TextElement,
    para: &ResolvedParagraphStyle,
    run: &StoryRun,
    characters: &[CharacterStyle],
) -> RunStyle {
    let char_style = run
        .character_style_id
        .as_deref()
        .map(|id| recto_core::story::resolve_character_formatting(characters, Some(id)));

    let mut font_family = para
        .font_family
        .clone()
        .unwrap_or_else(|| frame.font_family.clone());
    let mut font_size_pt = para.font_size_pt.unwrap_or(frame.font_size_pt);
    let mut color = para.color.clone().unwrap_or_else(|| frame.color.clone());
    let letter_spacing_pt = para.letter_spacing_pt.unwrap_or(frame.letter_spacing_pt);
    let mut bold = para.bold.unwrap_or(false);
    let mut italic = para.italic.unwrap_or(false);
    let mut underline = false;

    if let Some(cs) = char_style {
        if let Some(f) = cs.font_family.as_ref() {
            font_family = f.clone();
        }
        if let Some(sz) = cs.font_size_pt {
            font_size_pt = sz;
        }
        if let Some(c) = cs.color.as_ref() {
            color = c.clone();
        }
        if let Some(b) = cs.bold {
            bold = b;
        }
        if let Some(i) = cs.italic {
            italic = i;
        }
        if let Some(u) = cs.underline {
            underline = u;
        }
    }
    if let Some(f) = run.font_family.as_ref() {
        font_family = f.clone();
    }
    if let Some(sz) = run.font_size_pt {
        font_size_pt = sz;
    }
    if let Some(c) = run.color.as_ref() {
        color = c.clone();
    }
    if let Some(b) = run.bold {
        bold = b;
    }
    if let Some(i) = run.italic {
        italic = i;
    }
    if let Some(u) = run.underline {
        underline = u;
    }

    RunStyle {
        font_family,
        font_size_pt,
        color,
        letter_spacing_pt,
        bold,
        italic,
        underline,
    }
}

fn measure_run(fonts: &FontManager, text: &str, style: &RunStyle) -> f64 {
    fonts.measure_text(
        text,
        &style.font_family,
        style.font_size_pt,
        style.letter_spacing_pt,
    )
}

/// Calculates balanced breaks for conventionally spaced single-run paragraphs.
fn balanced_break_offsets(
    text: &str,
    width: f64,
    language: Option<&str>,
    measure: impl Fn(&str) -> f64,
) -> Vec<usize> {
    if text.len() > 2048
        || text.len() < 32
        || text.starts_with(' ')
        || text.ends_with(' ')
        || text.contains("  ")
        || text.chars().any(|ch| ch.is_whitespace() && ch != ' ')
    {
        return Vec::new();
    }
    use crate::knuth_plass::{ComposerOptions, KnuthPlassComposer};
    let composer = KnuthPlassComposer::new(ComposerOptions {
        enable_hyphenation: false,
        ..Default::default()
    });
    let lines = composer.compose(text, width, language, &measure);
    if lines.len() < 2
        || lines
            .iter()
            .any(|line| line.has_hyphen || measure(&line.text) > width + 1e-4)
    {
        return Vec::new();
    }
    if lines
        .iter()
        .map(|line| line.text.as_str())
        .collect::<Vec<_>>()
        .join(" ")
        != text
    {
        return Vec::new();
    }
    let mut offset = 0;
    lines[..lines.len() - 1]
        .iter()
        .map(|line| {
            offset += line.text.chars().count() + 1;
            offset
        })
        .collect()
}

fn breakable_space(ch: char) -> bool {
    ch.is_whitespace() && !nonbreaking(ch)
}

fn split_story_tokens(mut remaining: &str) -> impl Iterator<Item = &str> {
    std::iter::from_fn(move || {
        let mut chars = remaining.char_indices();
        let (_, first) = chars.next()?;
        let end = if first == '\n' {
            1
        } else {
            chars
                .find(|&(_, ch)| ch == '\n' || breakable_space(ch) != breakable_space(first))
                .map_or(remaining.len(), |(index, _)| index)
        };
        let (token, rest) = remaining.split_at(end);
        remaining = rest;
        Some(token)
    })
}

// A style boundary inside “12 kg” must not introduce a line break. Measure
// the whole group at its first piece while keeping the original styled slices.
fn joined_run_slices(
    runs: &[StoryRun],
    mut measure: impl FnMut(&str, &StoryRun) -> f64,
) -> Vec<(&StoryRun, &str, Option<f64>)> {
    let mut items = Vec::new();
    let mut start = 0;
    let mut joined = false;
    for run in runs {
        for token in split_story_tokens(&run.text) {
            if token.chars().all(breakable_space) {
                if joined {
                    measure_joined(&mut items[start..], &mut measure);
                }
                start = items.len() + 1;
                joined = false;
            } else {
                joined |= token.contains(nonbreaking);
            }
            items.push((run, token, None));
        }
    }
    if joined {
        measure_joined(&mut items[start..], &mut measure);
    }
    items
}

fn measure_joined(
    items: &mut [(&StoryRun, &str, Option<f64>)],
    measure: &mut impl FnMut(&str, &StoryRun) -> f64,
) {
    let mut width = 0.;
    for (run, text, group) in items.iter_mut() {
        width += measure(text, run);
        *group = Some(0.);
    }
    items[0].2 = Some(width);
}

fn render_note_digits(s: &str) -> String {
    const SUPERS: &str = "⁰¹²³⁴⁵⁶⁷⁸⁹";
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if let Some(idx) = SUPERS.chars().position(|d| d == ch) {
            out.push(char::from_digit(idx as u32, 10).unwrap_or(ch));
        } else {
            out.push(ch);
        }
    }
    out
}

struct ComposeEnv<'a> {
    styles: &'a [ParagraphStyle],
    characters: &'a [CharacterStyle],
    fonts: &'a FontManager,
    options: &'a StoryLayoutOptions<'a>,
}

#[derive(Clone, Copy)]
struct ParagraphSource<'a> {
    first: Option<&'a StoryParagraph>,
    rest: &'a [StoryParagraph],
}

impl<'a> ParagraphSource<'a> {
    fn borrowed(rest: &'a [StoryParagraph]) -> Self {
        Self { first: None, rest }
    }

    fn len(self) -> usize {
        usize::from(self.first.is_some()) + self.rest.len()
    }

    fn iter(self) -> impl Iterator<Item = &'a StoryParagraph> {
        self.first.into_iter().chain(self.rest)
    }

    fn first(self) -> Option<&'a StoryParagraph> {
        self.first.or_else(|| self.rest.first())
    }
}

impl std::ops::Index<usize> for ParagraphSource<'_> {
    type Output = StoryParagraph;

    fn index(&self, index: usize) -> &Self::Output {
        match self.first {
            Some(first) if index == 0 => first,
            Some(_) => &self.rest[index - 1],
            None => &self.rest[index],
        }
    }
}

fn compose_story_with_breaks(
    paragraphs: ParagraphSource<'_>,
    frame: &TextElement,
    env: &ComposeEnv<'_>,
    reserve_bottom: f64,
    breaks: &HashSet<usize>,
) -> StoryCompositionResult {
    let ComposeEnv {
        styles,
        characters,
        fonts,
        options,
    } = *env;
    let padding = frame.padding_mm.max(0.0);
    let cols = if frame.span_columns.unwrap_or(false) {
        1usize
    } else {
        (frame.split_columns.unwrap_or(frame.columns)).max(1) as usize
    };
    let gutter = frame.column_gutter_mm;
    let width = (frame.width - padding * 2.0 - (cols.saturating_sub(1) as f64) * gutter).max(0.0)
        / cols as f64;
    let bottom = frame.height - padding - reserve_bottom;
    let mut lines: Vec<StoryLine> = Vec::new();
    let position_text = options.position_text;
    let wrap_obstacles = prepare_wrap_obstacles(options.obstacles, frame);

    if width <= 0.0 || bottom <= padding {
        let overset = paragraphs.len() > 1
            || paragraphs
                .first()
                .is_some_and(|p| p.runs.iter().any(|r| !r.text.is_empty()));
        return StoryCompositionResult {
            lines,
            consumed: 0,
            overset,
        };
    }

    let mut column = 0usize;
    let mut y = padding;
    let mut offset = 0usize;
    let mut consumed = 0usize;
    let mut applied_breaks = HashSet::new();
    let mut frame_cap_placed = false;

    for (pi, para) in paragraphs.iter().enumerate() {
        let pstyle = resolve_paragraph_style(para, styles);
        let base_run = StoryRun::default();
        let base_style = resolve_run_style(frame, &pstyle, &base_run, characters);
        let leading = pstyle.line_height.unwrap_or(frame.line_height).max(0.1);
        let max_pt = para.runs.iter().fold(base_style.font_size_pt, |mx, r| {
            mx.max(resolve_run_style(frame, &pstyle, r, characters).font_size_pt)
        });
        let para_height = max_pt * PT_TO_MM * leading;
        let paragraph_start = offset;
        if y > padding {
            y += pstyle.space_before_mm.max(0.);
        }

        let mut segments: Vec<StorySegment> = Vec::new();
        let mut line_width = 0.0_f64;
        let mut line_height = para_height;
        let mut has_text = false;
        let mut line_start = offset;
        let mut avail_w = width;
        let mut inset = 0.0_f64;
        let drop_cap = std::cell::Cell::new(None::<(usize, f64, f64)>);

        let pitch = if pstyle
            .snap_to_baseline
            .or(frame.snap_to_baseline)
            .unwrap_or(false)
        {
            options
                .baseline_grid
                .filter(|g| g.enabled && g.increment_pt > 0.0)
                .map_or(0.0, |g| g.increment_pt * PT_TO_MM)
        } else {
            0.0
        };
        let grid_start = options.baseline_grid.map_or(0.0, |g| g.start_mm);

        let prepare = |has_text: bool,
                       line_start: usize,
                       column: &mut usize,
                       y: &mut f64,
                       inset: &mut f64,
                       avail_w: &mut f64,
                       line_h: f64,
                       applied: &mut HashSet<usize>|
         -> bool {
            if has_text {
                return true;
            }
            if breaks.contains(&line_start) && !applied.contains(&line_start) {
                applied.insert(line_start);
                *column += 1;
                *y = padding;
            }
            for _ in 0..4096 {
                if pitch > 0.0 {
                    let steps = ((frame.y + *y - grid_start) / pitch - 1e-5).ceil().max(0.0);
                    *y = grid_start - frame.y + steps * pitch;
                }
                if *y + line_h > bottom + 1e-4 {
                    *column += 1;
                    *y = padding;
                }
                if *column >= cols || *y + line_h > bottom + 1e-4 {
                    return false;
                }
                let left = pstyle.left_indent_mm
                    + if line_start == paragraph_start {
                        pstyle.first_line_indent_mm
                    } else {
                        0.
                    };
                let usable = width - left - pstyle.right_indent_mm;
                if usable <= 0. {
                    return false;
                }
                if wrap_obstacles.is_empty() {
                    *inset = left
                        + drop_cap
                            .get()
                            .filter(|&(cap_column, cap_bottom, _)| {
                                cap_column == *column && *y < cap_bottom - 1e-4
                            })
                            .map_or(0.0, |(_, _, inset)| inset);
                    *avail_w = width - *inset - pstyle.right_indent_mm;
                    if *avail_w > 1.0 {
                        return true;
                    }
                    // Match the obstacle path's advancement for an unusably narrow column.
                    *y += line_h;
                    continue;
                }
                let col_left = frame.x + padding + (*column as f64) * (width + gutter);
                let space = available_text_interval(
                    &wrap_obstacles,
                    col_left + left,
                    usable,
                    frame.y + *y,
                    line_h,
                );
                *inset = space.left - col_left;
                *avail_w = space.width;
                if *avail_w > 1.0 {
                    return true;
                }
                *y += line_h;
            }
            false
        };

        let flush = |last: bool,
                     has_text: &mut bool,
                     line_start: &mut usize,
                     offset_now: usize,
                     consumed_out: &mut usize,
                     column: &mut usize,
                     y: &mut f64,
                     inset: &mut f64,
                     avail_w: &mut f64,
                     line_w: &mut f64,
                     line_h: &mut f64,
                     segs: &mut Vec<StorySegment>,
                     applied: &mut HashSet<usize>,
                     lines_out: &mut Vec<StoryLine>|
         -> bool {
            if !prepare(
                *has_text,
                *line_start,
                column,
                y,
                inset,
                avail_w,
                *line_h,
                applied,
            ) {
                return false;
            }
            let mut positioned = Vec::new();
            if position_text {
                let align = pstyle.alignment.as_deref().unwrap_or(&frame.alignment);
                let optical = frame.optical_margin_alignment.unwrap_or(false);
                let full_line: String = if optical {
                    segs.iter().map(|s| s.text.as_str()).collect()
                } else {
                    String::new()
                };
                let first_ch = full_line.trim_start().chars().next();
                let last_ch = full_line.trim_end().chars().last();
                let leading_hang = if optical {
                    first_ch
                        .filter(|c| "“‘\"'«‹([".contains(*c))
                        .map_or(0.0, |c| {
                            segs.first()
                                .map_or(0.0, |s| measure_run(fonts, &c.to_string(), &s.style) / 2.0)
                        })
                } else {
                    0.0
                };
                let trailing_hang = if optical {
                    last_ch
                        .filter(|c| ".,-–—:;”’\"'»›!?)]".contains(*c))
                        .map_or(0.0, |c| {
                            segs.last()
                                .map_or(0.0, |s| measure_run(fonts, &c.to_string(), &s.style) / 2.0)
                        })
                } else {
                    0.0
                };
                let mut shift = match align {
                    "right" => *avail_w - *line_w + trailing_hang,
                    "center" => (*avail_w - *line_w - leading_hang + trailing_hang) / 2.0,
                    _ => -leading_hang,
                };
                let spaces: usize = if align == "justify"
                    && !last
                    && *line_w < *avail_w + leading_hang + trailing_hang
                {
                    segs.iter().map(|s| s.text.matches(' ').count()).sum()
                } else {
                    0
                };
                let extra = if align == "justify" && !last && spaces > 0 {
                    (*avail_w - *line_w + leading_hang + trailing_hang).max(0.0) / spaces as f64
                } else {
                    0.0
                };
                for seg in segs.iter() {
                    if extra > 0.0 && seg.text.contains(' ') {
                        let mut local = 0.0_f64;
                        let mut buf = String::new();
                        let flush_buf =
                            |part: &str,
                             local: &mut f64,
                             shift: &mut f64,
                             out: &mut Vec<StorySegment>| {
                                if part.is_empty() {
                                    return;
                                }
                                let w = measure_run(fonts, part, &seg.style);
                                out.push(StorySegment {
                                    text: part.to_string(),
                                    width: w,
                                    style: seg.style.clone(),
                                    baseline_offset_mm: 0.0,
                                    x: padding
                                        + (*column as f64) * (width + gutter)
                                        + *inset
                                        + seg.x
                                        + *local
                                        + *shift,
                                });
                                *local += w;
                                if part == " " {
                                    *shift += extra;
                                }
                            };
                        for ch in seg.text.chars() {
                            if ch == ' ' {
                                if !buf.is_empty() {
                                    flush_buf(&buf, &mut local, &mut shift, &mut positioned);
                                    buf.clear();
                                }
                                flush_buf(" ", &mut local, &mut shift, &mut positioned);
                            } else {
                                buf.push(ch);
                            }
                        }
                        if !buf.is_empty() {
                            flush_buf(&buf, &mut local, &mut shift, &mut positioned);
                        }
                    } else {
                        positioned.push(StorySegment {
                            text: seg.text.clone(),
                            width: seg.width,
                            style: seg.style.clone(),
                            baseline_offset_mm: seg.baseline_offset_mm,
                            x: padding
                                + (*column as f64) * (width + gutter)
                                + seg.x
                                + if seg.baseline_offset_mm > 0.0 {
                                    0.0
                                } else {
                                    *inset + shift
                                },
                        });
                    }
                }
            }
            lines_out.push(StoryLine {
                segments: positioned,
                y: *y,
                height: *line_h,
                start: *line_start,
                end: offset_now,
                column: *column,
            });
            *y += *line_h;
            *consumed_out = offset_now;
            segs.clear();
            *has_text = false;
            *line_w = 0.0;
            *line_start = offset_now;
            *line_h = para_height;
            true
        };

        let mut initial_bytes = 0;
        let cap_lines = para
            .formatting
            .as_ref()
            .and_then(|formatting| formatting.get("dropCapLines"))
            .and_then(|value| value.as_u64())
            .map(|value| value.min(8) as u32)
            .or(frame
                .drop_cap_lines
                .map(|lines| if frame_cap_placed { 0 } else { lines }))
            .or(pstyle.drop_cap_lines)
            .unwrap_or(0)
            .min(8);
        if cap_lines >= 2 && wrap_obstacles.is_empty() && !pstyle.cjk_line_break {
            if let Some((initial, run)) = para
                .runs
                .iter()
                .find(|run| !run.text.is_empty())
                .filter(|run| run.note_id.is_none())
                .and_then(|run| {
                    run.text
                        .graphemes(true)
                        .next()
                        .map(|initial| (initial, run))
                })
                .filter(|(initial, _)| initial.starts_with(char::is_alphabetic))
            {
                let mut style = resolve_run_style(frame, &pstyle, run, characters);
                let row_pitch = if pitch > 0.0 {
                    (para_height / pitch - 1e-5).ceil().max(1.0) * pitch
                } else {
                    para_height
                };
                let baseline_offset_mm = (f64::from(cap_lines) - 1.0) * row_pitch;
                style.font_size_pt *=
                    1.0 + baseline_offset_mm / (0.88 * style.font_size_pt * PT_TO_MM);
                let cap_width = measure_run(fonts, initial, &style);
                let gap = (base_style.font_size_pt * PT_TO_MM * 0.2).max(0.5);
                let cap_height = baseline_offset_mm + para_height;
                if cap_width + gap <= width * 0.5 {
                    if !prepare(
                        false,
                        line_start,
                        &mut column,
                        &mut y,
                        &mut inset,
                        &mut avail_w,
                        cap_height,
                        &mut applied_breaks,
                    ) {
                        return StoryCompositionResult {
                            lines,
                            consumed,
                            overset: true,
                        };
                    }
                    inset = cap_width + gap;
                    avail_w = width - inset;
                    drop_cap.set(Some((column, y + cap_height, inset)));
                    frame_cap_placed = true;
                    initial_bytes = initial.len();
                    offset += initial.chars().count();
                    has_text = true;
                    if position_text {
                        segments.push(StorySegment {
                            text: initial.to_owned(),
                            x: 0.0,
                            width: cap_width,
                            style,
                            baseline_offset_mm,
                        });
                    }
                }
            }
        }
        let planned_breaks = if wrap_obstacles.is_empty()
            && initial_bytes == 0
            && pstyle.alignment.as_deref().unwrap_or(&frame.alignment) == "justify"
            && !pstyle.hyphenate
            && !pstyle.cjk_line_break
            && para.runs.len() == 1
            && para.runs[0].note_id.is_none()
        {
            let run = &para.runs[0];
            let style = resolve_run_style(frame, &pstyle, run, characters);
            balanced_break_offsets(&run.text, width, pstyle.language.as_deref(), |text| {
                measure_run(fonts, text, &style)
            })
        } else {
            Vec::new()
        };
        let cjk = pstyle.cjk_line_break;
        let measure = |t: &str, r: &StoryRun| {
            let mut rs = resolve_run_style(frame, &pstyle, r, characters);
            if r.note_id.is_some() {
                rs.font_size_pt *= 0.7;
            }
            measure_run(fonts, t, &rs)
        };
        let grouped = if cjk {
            cjk_run_slices(&para.runs, measure)
        } else if initial_bytes == 0
            && para
                .runs
                .iter()
                .any(|r| !r.text.is_ascii() && r.text.contains(nonbreaking))
        {
            joined_run_slices(&para.runs, measure)
        } else {
            Vec::new()
        };
        let direct = grouped.is_empty();
        let runs = grouped.into_iter().chain(
            para.runs
                .iter()
                .filter(|_| direct)
                .map(|run| (run, run.text.as_str(), None)),
        );
        for (run, item_text, group_width) in runs {
            let indivisible = cjk || group_width.is_some();
            let item_text = if !item_text.is_empty() && initial_bytes > 0 {
                &item_text[std::mem::take(&mut initial_bytes)..]
            } else {
                item_text
            };
            let mut run_style = resolve_run_style(frame, &pstyle, run, characters);
            let rendered = if run.note_id.is_some() {
                run_style.font_size_pt *= 0.7;
                Cow::Owned(render_note_digits(item_text))
            } else {
                Cow::Borrowed(item_text)
            };
            let tokens =
                indivisible
                    .then_some(rendered.as_ref())
                    .into_iter()
                    .chain(split_story_tokens(if indivisible {
                        ""
                    } else {
                        rendered.as_ref()
                    }));

            for mut token in tokens {
                if !prepare(
                    has_text,
                    line_start,
                    &mut column,
                    &mut y,
                    &mut inset,
                    &mut avail_w,
                    line_height,
                    &mut applied_breaks,
                ) {
                    return StoryCompositionResult {
                        lines,
                        consumed,
                        overset: true,
                    };
                }
                if let Some(gw) = group_width {
                    if token != "\n"
                        && line_width > 0.0
                        && line_width + gw > avail_w + 1e-4
                        && (!flush(
                            false,
                            &mut has_text,
                            &mut line_start,
                            offset,
                            &mut consumed,
                            &mut column,
                            &mut y,
                            &mut inset,
                            &mut avail_w,
                            &mut line_width,
                            &mut line_height,
                            &mut segments,
                            &mut applied_breaks,
                            &mut lines,
                        ) || !prepare(
                            has_text,
                            line_start,
                            &mut column,
                            &mut y,
                            &mut inset,
                            &mut avail_w,
                            line_height,
                            &mut applied_breaks,
                        ))
                    {
                        return StoryCompositionResult {
                            lines,
                            consumed,
                            overset: true,
                        };
                    }
                    if token != "\n" && gw > avail_w + 1e-4 {
                        return StoryCompositionResult {
                            lines,
                            consumed,
                            overset: true,
                        };
                    }
                }
                if token == "\n" {
                    offset += 1;
                    if !flush(
                        true,
                        &mut has_text,
                        &mut line_start,
                        offset,
                        &mut consumed,
                        &mut column,
                        &mut y,
                        &mut inset,
                        &mut avail_w,
                        &mut line_width,
                        &mut line_height,
                        &mut segments,
                        &mut applied_breaks,
                        &mut lines,
                    ) {
                        return StoryCompositionResult {
                            lines,
                            consumed,
                            overset: true,
                        };
                    }
                    continue;
                }

                let mut tok_w = measure_run(fonts, token, &run_style);
                if !indivisible && pstyle.hyphenate && token.chars().all(char::is_alphabetic) {
                    while tok_w > avail_w - line_width + 1e-4 {
                        let syllables = hyphenate_language(token, pstyle.language.as_deref());
                        let mut prefix = String::new();
                        let mut fitting = None;
                        for part in syllables.iter().take(syllables.len().saturating_sub(1)) {
                            prefix.push_str(part);
                            prefix.push('-');
                            let width = measure_run(fonts, &prefix, &run_style);
                            prefix.pop();
                            if width <= avail_w - line_width {
                                fitting = Some((prefix.len(), width));
                            }
                        }
                        let Some((fit_bytes, hyp_w)) = fitting else {
                            if line_width == 0.0 {
                                break;
                            }
                            if !flush(
                                false,
                                &mut has_text,
                                &mut line_start,
                                offset,
                                &mut consumed,
                                &mut column,
                                &mut y,
                                &mut inset,
                                &mut avail_w,
                                &mut line_width,
                                &mut line_height,
                                &mut segments,
                                &mut applied_breaks,
                                &mut lines,
                            ) || !prepare(
                                has_text,
                                line_start,
                                &mut column,
                                &mut y,
                                &mut inset,
                                &mut avail_w,
                                line_height,
                                &mut applied_breaks,
                            ) {
                                return StoryCompositionResult {
                                    lines,
                                    consumed,
                                    overset: true,
                                };
                            }
                            continue;
                        };
                        if position_text {
                            segments.push(StorySegment {
                                text: format!("{}-", &prefix[..fit_bytes]),
                                x: line_width,
                                width: hyp_w,
                                style: run_style.clone(),
                                baseline_offset_mm: 0.0,
                            });
                        }
                        has_text = true;
                        line_width += hyp_w;
                        let fit_chars = prefix[..fit_bytes].chars().count();
                        offset += fit_chars;
                        token = token
                            .char_indices()
                            .nth(fit_chars)
                            .map_or("", |(index, _)| &token[index..]);
                        tok_w = measure_run(fonts, token, &run_style);
                        if !flush(
                            false,
                            &mut has_text,
                            &mut line_start,
                            offset,
                            &mut consumed,
                            &mut column,
                            &mut y,
                            &mut inset,
                            &mut avail_w,
                            &mut line_width,
                            &mut line_height,
                            &mut segments,
                            &mut applied_breaks,
                            &mut lines,
                        ) || !prepare(
                            has_text,
                            line_start,
                            &mut column,
                            &mut y,
                            &mut inset,
                            &mut avail_w,
                            line_height,
                            &mut applied_breaks,
                        ) {
                            return StoryCompositionResult {
                                lines,
                                consumed,
                                overset: true,
                            };
                        }
                    }
                }

                if run.note_id.is_some() && tok_w > avail_w {
                    return StoryCompositionResult {
                        lines,
                        consumed,
                        overset: true,
                    };
                }
                let tok_ws = token.chars().all(breakable_space);
                if !indivisible
                    && line_width > 0.0
                    && (line_width + tok_w > avail_w
                        || planned_breaks
                            .binary_search(&(offset - paragraph_start))
                            .is_ok())
                    && !tok_ws
                    && (!flush(
                        false,
                        &mut has_text,
                        &mut line_start,
                        offset,
                        &mut consumed,
                        &mut column,
                        &mut y,
                        &mut inset,
                        &mut avail_w,
                        &mut line_width,
                        &mut line_height,
                        &mut segments,
                        &mut applied_breaks,
                        &mut lines,
                    ) || !prepare(
                        has_text,
                        line_start,
                        &mut column,
                        &mut y,
                        &mut inset,
                        &mut avail_w,
                        line_height,
                        &mut applied_breaks,
                    ))
                {
                    return StoryCompositionResult {
                        lines,
                        consumed,
                        overset: true,
                    };
                }

                let split = !indivisible && !tok_ws && tok_w > avail_w;
                let parts = (!split)
                    .then_some(token)
                    .into_iter()
                    .chain(if split { token } else { "" }.graphemes(true));
                for part in parts {
                    if !prepare(
                        has_text,
                        line_start,
                        &mut column,
                        &mut y,
                        &mut inset,
                        &mut avail_w,
                        line_height,
                        &mut applied_breaks,
                    ) {
                        return StoryCompositionResult {
                            lines,
                            consumed,
                            overset: true,
                        };
                    }
                    let w = if part == token {
                        tok_w
                    } else {
                        measure_run(fonts, part, &run_style)
                    };
                    if !indivisible
                        && !tok_ws
                        && line_width > 0.0
                        && line_width + w > avail_w + 1e-4
                        && (!flush(
                            false,
                            &mut has_text,
                            &mut line_start,
                            offset,
                            &mut consumed,
                            &mut column,
                            &mut y,
                            &mut inset,
                            &mut avail_w,
                            &mut line_width,
                            &mut line_height,
                            &mut segments,
                            &mut applied_breaks,
                            &mut lines,
                        ) || !prepare(
                            has_text,
                            line_start,
                            &mut column,
                            &mut y,
                            &mut inset,
                            &mut avail_w,
                            line_height,
                            &mut applied_breaks,
                        ))
                    {
                        return StoryCompositionResult {
                            lines,
                            consumed,
                            overset: true,
                        };
                    }
                    if w > avail_w + 1e-4 && !indivisible && !tok_ws {
                        return StoryCompositionResult {
                            lines,
                            consumed,
                            overset: true,
                        };
                    }
                    if position_text {
                        segments.push(StorySegment {
                            text: part.to_owned(),
                            x: line_width,
                            width: w,
                            style: run_style.clone(),
                            baseline_offset_mm: 0.0,
                        });
                    }
                    has_text = true;
                    line_width += w;
                    offset += part.chars().count();
                    line_height = line_height.max(run_style.font_size_pt * PT_TO_MM * leading);
                }
            }
        }
        if pi + 1 < paragraphs.len() {
            offset += 1;
        }
        if !flush(
            true,
            &mut has_text,
            &mut line_start,
            offset,
            &mut consumed,
            &mut column,
            &mut y,
            &mut inset,
            &mut avail_w,
            &mut line_width,
            &mut line_height,
            &mut segments,
            &mut applied_breaks,
            &mut lines,
        ) {
            return StoryCompositionResult {
                lines,
                consumed,
                overset: true,
            };
        }
        if let Some((cap_column, cap_bottom, _)) = drop_cap.get() {
            if column == cap_column {
                y = y.max(cap_bottom);
            }
        }
        y += pstyle.space_after_mm.max(0.);
    }

    StoryCompositionResult {
        lines,
        consumed,
        overset: false,
    }
}

/// Column divider geometry in frame-local millimeters, with stroke width in points.
pub fn column_rules(frame: &TextElement) -> Option<ColumnRules<'_>> {
    let rule = frame.column_rule.as_ref().filter(|rule| rule.enabled)?;
    let columns = frame.split_columns.unwrap_or(frame.columns);
    if frame.span_columns == Some(true) || !(2..=64).contains(&columns) {
        return None;
    }
    let padding = frame.padding_mm.max(0.0);
    let gap = frame.column_gutter_mm;
    let width = (frame.width - 2.0 * padding - f64::from(columns - 1) * gap) / f64::from(columns);
    let inset = rule.inset_mm.unwrap_or(0.0).max(0.0);
    let top = padding + inset;
    let bottom = frame.height - top;
    let width_pt = rule.width_pt.unwrap_or(0.5);
    let color = rule.color.as_deref().unwrap_or(&frame.color);
    if ![gap, width, top, bottom, width_pt]
        .iter()
        .all(|value| value.is_finite())
        || width <= 0.0
        || gap < 0.0
        || bottom <= top
        || width_pt <= 0.0
        || color.is_empty()
        || matches!(color, "transparent" | "none")
    {
        return None;
    }
    Some(ColumnRules {
        top,
        bottom,
        width_pt,
        color,
        columns,
        first: padding + width + gap / 2.0,
        step: width + gap,
    })
}

pub struct ColumnRules<'a> {
    pub top: f64,
    pub bottom: f64,
    pub width_pt: f64,
    pub color: &'a str,
    columns: u32,
    first: f64,
    step: f64,
}

impl ColumnRules<'_> {
    pub fn positions(&self) -> impl Iterator<Item = f64> {
        let (first, step) = (self.first, self.step);
        (0..self.columns - 1).map(move |index| first + f64::from(index) * step)
    }
}

pub fn layout_story_paragraphs(
    source: &[StoryParagraph],
    frame: &TextElement,
    styles: &[ParagraphStyle],
    characters: &[CharacterStyle],
    fonts: &FontManager,
    reserve_bottom: f64,
    options: &StoryLayoutOptions<'_>,
) -> StoryCompositionResult {
    layout_paragraph_source(
        ParagraphSource::borrowed(source),
        frame,
        styles,
        characters,
        fonts,
        reserve_bottom,
        options,
    )
}

fn layout_paragraph_source(
    source: ParagraphSource<'_>,
    frame: &TextElement,
    styles: &[ParagraphStyle],
    characters: &[CharacterStyle],
    fonts: &FontManager,
    reserve_bottom: f64,
    options: &StoryLayoutOptions<'_>,
) -> StoryCompositionResult {
    let mut breaks = HashSet::new();
    let padding = frame.padding_mm.max(0.0);
    let capacity = frame.height - padding * 2.0 - reserve_bottom;
    let env = ComposeEnv {
        styles,
        characters,
        fonts,
        options,
    };
    let mut result = compose_story_with_breaks(source, frame, &env, reserve_bottom, &breaks);

    // The first pass only visits the text that fits. Preserve that bound when
    // resolving keeps in a frame whose source is an entire threaded story.
    let mut para_bounds = Vec::new();

    let mut full_cache: HashMap<usize, Vec<f64>> = HashMap::new();
    let cols_eff = if frame.span_columns.unwrap_or(false) {
        1.0
    } else {
        (frame.split_columns.unwrap_or(frame.columns)).max(1) as f64
    };
    let single_col_w = (frame.width - padding * 2.0 - (cols_eff - 1.0) * frame.column_gutter_mm)
        / cols_eff
        + padding * 2.0;
    let probe = std::cell::OnceCell::new();

    let max_passes = (source.len() * 4 + 4).min(128);
    for _pass in 0..max_passes {
        let mut move_break: Option<usize> = None;
        let mut line_idx = 0usize;

        for idx in 0..source.len() {
            if line_idx >= result.lines.len() || move_break.is_some() {
                break;
            }
            if idx == para_bounds.len() {
                let start = para_bounds.last().map_or(0, |&(_, end, _)| end + 1);
                let para = &source[idx];
                let length: usize = para.runs.iter().map(|run| run.text.chars().count()).sum();
                para_bounds.push((start, start + length, resolve_paragraph_style(para, styles)));
            }
            let (start, end, ref pstyle) = para_bounds[idx];
            let first = line_idx;
            while line_idx < result.lines.len() && result.lines[line_idx].start <= end {
                line_idx += 1;
            }
            if !pstyle.keep_together
                && !pstyle.keep_with_next
                && pstyle.orphan_lines == 0
                && pstyle.widow_lines == 0
            {
                continue;
            }
            let visible = &result.lines[first..line_idx];
            if visible.is_empty() {
                continue;
            }

            let mut groups: HashMap<usize, Vec<&StoryLine>> = HashMap::new();
            let mut col_order = Vec::new();
            for l in visible {
                if !groups.contains_key(&l.column) {
                    col_order.push(l.column);
                }
                groups.entry(l.column).or_default().push(l);
            }

            let split = groups.len() > 1 || result.consumed < end;
            let mut measure = |p_idx: usize, prefix: usize| -> (usize, f64) {
                let heights = full_cache.entry(p_idx).or_insert_with(|| {
                    // The probe has no obstacles or baseline grid. It only
                    // needs column geometry and the frame's type defaults.
                    let probe = probe.get_or_init(|| TextElement {
                        width: single_col_w,
                        height: frame.height.max(100_000.0),
                        padding_mm: frame.padding_mm,
                        span_columns: Some(true),
                        font_family: frame.font_family.clone(),
                        font_size_pt: frame.font_size_pt,
                        line_height: frame.line_height,
                        letter_spacing_pt: frame.letter_spacing_pt,
                        color: frame.color.clone(),
                        alignment: frame.alignment.clone(),
                        drop_cap_lines: frame.drop_cap_lines,
                        ..Default::default()
                    });
                    let probe_opts = StoryLayoutOptions {
                        position_text: false,
                        ..Default::default()
                    };
                    let probe_env = ComposeEnv {
                        options: &probe_opts,
                        ..env
                    };
                    compose_story_with_breaks(
                        ParagraphSource::borrowed(std::slice::from_ref(&source[p_idx])),
                        probe,
                        &probe_env,
                        0.0,
                        &HashSet::new(),
                    )
                    .lines
                    .into_iter()
                    .map(|line| line.height)
                    .collect()
                });
                (heights.len(), heights.iter().take(prefix).sum())
            };

            if split {
                let (line_count, full_h) = measure(idx, usize::MAX);
                if pstyle.keep_together && full_h <= capacity && visible[0].y > padding + 0.001 {
                    move_break = Some(start);
                }
                let mut shown = 0usize;
                for col in &col_order {
                    let group = &groups[col];
                    shown += group.len();
                    let remaining = line_count.saturating_sub(shown);
                    if remaining == 0 {
                        continue;
                    }
                    let orphans = pstyle.orphan_lines.max(1).min(line_count);
                    let widows = pstyle.widow_lines.max(1).min(line_count);
                    if group.len() < orphans && group[0].y > padding + 0.001 {
                        move_break = Some(group[0].start);
                        break;
                    }
                    if remaining < widows && group.len() > 1 {
                        let retain = group.len().saturating_sub(widows - remaining);
                        let cand = if retain >= orphans {
                            group[retain]
                        } else {
                            group[0]
                        };
                        if cand.y > padding + 0.001 {
                            move_break = Some(cand.start);
                            break;
                        }
                    }
                }
            }

            if move_break.is_none()
                && pstyle.keep_with_next
                && idx + 1 < source.len()
                && result.consumed >= end
            {
                let last_col = visible.last().unwrap().column;
                let min_next = para_bounds
                    .get(idx + 1)
                    .map_or_else(
                        || resolve_paragraph_style(&source[idx + 1], styles).orphan_lines,
                        |(_, _, next)| next.orphan_lines,
                    )
                    .max(1);
                let mut next_count = 0usize;
                for nl in &result.lines[line_idx..] {
                    if nl.column == last_col {
                        next_count += 1;
                    }
                    if next_count >= min_next {
                        break;
                    }
                }
                if next_count < min_next {
                    let (_, full_h) = measure(idx, usize::MAX);
                    let (_, next_h) = measure(idx + 1, min_next);
                    if full_h + next_h <= capacity && visible[0].y > padding + 0.001 {
                        move_break = Some(start);
                    }
                }
            }
        }

        let Some(mb) = move_break else {
            break;
        };
        if !breaks.insert(mb) {
            break;
        }
        result = compose_story_with_breaks(source, frame, &env, reserve_bottom, &breaks);
    }

    if options.position_text && !result.overset {
        align_frame_text(&mut result.lines, frame, reserve_bottom, options);
    }
    result
}

fn align_frame_text(
    lines: &mut [StoryLine],
    frame: &TextElement,
    reserve_bottom: f64,
    options: &StoryLayoutOptions<'_>,
) {
    let factor = match frame.vertical_align.as_deref() {
        Some("middle" | "center") => 0.5,
        Some("bottom") => 1.0,
        _ => return,
    };
    let Some(text_bottom) = lines.iter().map(StoryLine::bottom).reduce(f64::max) else {
        return;
    };
    let padding = frame.padding_mm.max(0.0);
    let mut shift = (frame.height - padding - reserve_bottom - text_bottom) * factor;
    if let Some(grid) = options
        .baseline_grid
        .filter(|grid| grid.enabled && grid.increment_pt > 0.0)
    {
        // A whole number of grid increments preserves every snapped baseline,
        // including lines whose paragraph style enables snapping.
        let pitch = grid.increment_pt * PT_TO_MM;
        shift = (shift / pitch).floor() * pitch;
    }
    if !shift.is_finite() || shift <= 0.0 {
        return;
    }

    let obstacles = prepare_wrap_obstacles(options.obstacles, frame);
    if !obstacles.is_empty() {
        let columns = if frame.span_columns == Some(true) {
            1
        } else {
            frame.split_columns.unwrap_or(frame.columns).max(1)
        };
        let gutter = frame.column_gutter_mm;
        let width =
            (frame.width - padding * 2.0 - f64::from(columns - 1) * gutter) / f64::from(columns);
        // Keep the original legal composition if shifting it would cross an
        // obstacle. A vertical offset cannot change where the words break.
        if lines.iter().any(|line| {
            let left = frame.x + padding + line.column as f64 * (width + gutter);
            let interval = available_text_interval(
                &obstacles,
                left,
                width,
                frame.y + line.y + shift,
                line.height,
            );
            line.segments.iter().any(|segment| {
                let x = frame.x + segment.x;
                x < interval.left - 0.001
                    || x + segment.width > interval.left + interval.width + 0.001
            })
        }) {
            return;
        }
    }
    for line in lines {
        line.y += shift;
    }
}

pub fn slice_story_content(
    content: &StoryContent,
    start: usize,
    end: Option<usize>,
) -> Vec<StoryParagraph> {
    let mut out = Vec::new();
    let mut offset = 0usize;
    let total_end = end.unwrap_or(usize::MAX);

    for (pi, para) in content.paragraphs.iter().enumerate() {
        let plen: usize = para.runs.iter().map(|r| r.text.chars().count()).sum();
        let p_end = offset + plen;
        if p_end >= start && offset < total_end {
            out.push(clip_paragraph(para, offset, start, total_end));
        }
        offset = p_end + usize::from(pi + 1 < content.paragraphs.len());
        if offset >= total_end {
            break;
        }
    }
    out
}

fn clip_paragraph(
    para: &StoryParagraph,
    offset: usize,
    start: usize,
    end: usize,
) -> StoryParagraph {
    // Copy the paragraph metadata and only the runs that intersect the slice.
    // A single source paragraph can extend across many threaded frames.
    let mut clipped = para.without_runs();
    if start > offset {
        // A continuation starts inside the original paragraph. Keep its style,
        // but never enlarge the first character of the remaining text.
        let formatting = clipped
            .formatting
            .get_or_insert_with(|| serde_json::json!({}));
        if let Some(properties) = formatting.as_object_mut() {
            properties.insert("dropCapLines".into(), 0.into());
            properties.insert("firstLineIndentMm".into(), 0.into());
            properties.insert("spaceBeforeMm".into(), 0.into());
        }
    }
    let mut run_start = offset;
    for run in &para.runs {
        let length = run.text.chars().count();
        let first = start.saturating_sub(run_start).min(length);
        let last = end.saturating_sub(run_start).min(length);
        run_start += length;
        if first == 0 && last == length && (length > 0 || (start..=end).contains(&run_start)) {
            clipped.runs.push(run.clone());
        } else if last > first {
            let mut boundaries = run
                .text
                .char_indices()
                .map(|(byte, _)| byte)
                .chain(std::iter::once(run.text.len()));
            let start_byte = boundaries.nth(first).expect("valid run range");
            let end_byte = if last == length {
                run.text.len()
            } else {
                boundaries.nth(last - first - 1).expect("valid run range")
            };
            clipped
                .runs
                .push(run.with_text(run.text[start_byte..end_byte].to_owned()));
        }
        if run_start > end {
            break;
        }
    }
    if clipped.runs.is_empty() {
        clipped.runs.push(StoryRun::default());
    }
    clipped
}

/// Stored frame ranges and the span that needs freshly sliced text.
pub struct ThreadReflow {
    pub ranges: Vec<std::ops::Range<usize>>,
    pub recomposed: std::ops::Range<usize>,
}

/// Character offsets for repeated composition and slicing of the same story.
pub struct StoryParagraphIndex<'a> {
    paragraphs: &'a [StoryParagraph],
    ranges: Vec<(usize, usize)>,
    length: usize,
}

impl<'a> StoryParagraphIndex<'a> {
    pub fn len(&self) -> usize {
        self.length
    }

    pub fn is_empty(&self) -> bool {
        self.length == 0
    }

    pub fn new(content: &'a StoryContent) -> Self {
        let mut length = 0;
        let ranges = content
            .paragraphs
            .iter()
            .map(|paragraph| {
                let start = length;
                let count: usize = paragraph
                    .runs
                    .iter()
                    .map(|run| run.text.chars().count())
                    .sum();
                length += count + 1;
                (start, start + count)
            })
            .collect();
        Self {
            paragraphs: &content.paragraphs,
            ranges,
            length: length.saturating_sub(1),
        }
    }

    fn paragraph_range(&self, start: usize, end: usize) -> std::ops::Range<usize> {
        let first = self.ranges.partition_point(|&(_, finish)| finish < start);
        let stop = self.ranges.partition_point(|&(begin, _)| begin < end);
        first.min(stop)..stop
    }

    pub fn slice(&self, start: usize, end: usize) -> Vec<StoryParagraph> {
        self.paragraph_range(start, end)
            .map(|index| clip_paragraph(&self.paragraphs[index], self.ranges[index].0, start, end))
            .collect()
    }

    /// Reflow a thread when the caller needs styled slices, rather than
    /// positioned lines or a second plain-text copy of each frame.
    pub fn reflow_ranges(
        &self,
        thread: &[impl std::borrow::Borrow<TextElement>],
        styles: &[ParagraphStyle],
        characters: &[CharacterStyle],
        fonts: &FontManager,
    ) -> Vec<std::ops::Range<usize>> {
        self.reflow_ranges_from(0, thread, styles, characters, fonts)
    }

    /// Earlier frames must already be valid for this story and composition environment.
    pub fn reflow_ranges_from(
        &self,
        offset: usize,
        thread: &[impl std::borrow::Borrow<TextElement>],
        styles: &[ParagraphStyle],
        characters: &[CharacterStyle],
        fonts: &FontManager,
    ) -> Vec<std::ops::Range<usize>> {
        let env = ComposeEnv {
            styles,
            characters,
            fonts,
            options: &StoryLayoutOptions {
                position_text: false,
                ..StoryLayoutOptions::default()
            },
        };
        let mut cursor = offset.min(self.length);
        thread
            .iter()
            .map(|frame| {
                let start = cursor;
                cursor = self.compose_frame_end(start, frame.borrow(), &env).0;
                start..cursor
            })
            .collect()
    }

    // Count the identical styled text at the end, in Unicode scalar values.
    // A frame beginning inside a paragraph is laid out from a clipped copy.
    // Stay strictly inside both copies at a partial match, so neither copy
    // can acquire a drop cap or an empty anchor at the cut.
    fn shared_tail(&self, old: &Self) -> usize {
        let common = self
            .paragraphs
            .iter()
            .rev()
            .zip(old.paragraphs.iter().rev())
            .take_while(|(a, b)| a == b)
            .count();
        let first = self.paragraphs.len() - common;
        let old_first = old.paragraphs.len() - common;
        let whole = self
            .ranges
            .get(first)
            .map_or(0, |&(start, _)| self.length - start);
        if first == 0 || old_first == 0 {
            return whole;
        }
        let new_p = &self.paragraphs[first - 1];
        let old_p = &old.paragraphs[old_first - 1];
        if new_p.without_runs() != old_p.without_runs() {
            return whole;
        }
        let mut chars = 0;
        for (a, b) in new_p.runs.iter().rev().zip(old_p.runs.iter().rev()) {
            if a == b {
                chars += a.text.chars().count();
                continue;
            }
            if a.with_text(String::new()) == b.with_text(String::new()) {
                chars += a
                    .text
                    .chars()
                    .rev()
                    .zip(b.text.chars().rev())
                    .take_while(|(x, y)| x == y)
                    .count();
            }
            break;
        }
        whole + (chars + usize::from(common > 0)).saturating_sub(1)
    }

    /// Ranges for editable frames, including all overset text in the last
    /// frame. Supply a previous index only for the same verified thread,
    /// geometry, fonts and styles. Missing or broken ranges force full layout.
    pub fn reflow_edit(
        &self,
        previous: Option<&Self>,
        thread: &[&TextElement],
        styles: &[ParagraphStyle],
        characters: &[CharacterStyle],
        fonts: &FontManager,
    ) -> ThreadReflow {
        self.reflow_edit_on_grid(previous, thread, styles, characters, fonts, None)
    }

    /// Match the grid used by the canvas and PDF. Ignoring the grid can
    /// assign more characters to a frame than the renderer can display.
    pub fn reflow_edit_on_grid(
        &self,
        previous: Option<&Self>,
        thread: &[&TextElement],
        styles: &[ParagraphStyle],
        characters: &[CharacterStyle],
        fonts: &FontManager,
        baseline_grid: Option<&BaselineGridSettings>,
    ) -> ThreadReflow {
        let previous = previous.filter(|old| {
            let mut end = 0;
            for frame in thread {
                let Some(next) = frame.story_end else {
                    return false;
                };
                if frame.story_start != Some(end) || next < end {
                    return false;
                }
                end = next;
            }
            end == old.len()
        });
        let mut ranges = Vec::with_capacity(thread.len());
        let mut cursor = 0;
        let mut tail = 0;
        if let Some(old) = previous {
            let common = old
                .paragraphs
                .iter()
                .zip(self.paragraphs)
                .take_while(|(a, b)| a == b)
                .count();
            // Keep-with-next can make the preceding paragraph move too.
            let first_change = old
                .ranges
                .get(common)
                .map_or(old.length, |&(start, _)| start);
            let before = old.reflow_lookbehind_start(first_change);
            for frame in thread {
                let end = frame.story_end.expect("validated range");
                if end <= cursor || end >= before {
                    break;
                }
                ranges.push(cursor..end);
                cursor = end;
            }
            tail = self.shared_tail(old);
        }
        let first = ranges.len();
        let env = ComposeEnv {
            styles,
            characters,
            fonts,
            options: &StoryLayoutOptions {
                position_text: false,
                baseline_grid,
                ..Default::default()
            },
        };
        for (index, frame) in thread.iter().enumerate().skip(first) {
            let remaining = self.length - cursor;
            if let Some(old) = previous.filter(|old| {
                tail > 0
                    && remaining <= tail
                    && old.length - frame.story_start.expect("validated range") == remaining
            }) {
                // Identical remaining content starts in the identical frame.
                // Transfer boundaries from the end, allowing insertions and
                // deletions without signed offsets or byte/character mixing.
                for frame in &thread[index..] {
                    let end =
                        self.length - (old.length - frame.story_end.expect("validated range"));
                    ranges.push(cursor..end);
                    cursor = end;
                }
                return ThreadReflow {
                    ranges,
                    recomposed: first..index,
                };
            }
            let start = cursor;
            cursor = if index + 1 == thread.len() {
                self.length
            } else {
                self.compose_frame_end(start, frame, &env).0
            };
            ranges.push(start..cursor);
        }
        ThreadReflow {
            ranges,
            recomposed: first..thread.len(),
        }
    }

    /// Exclude the edited paragraph and its predecessor when reusing frame ranges.
    /// Keep-with-next can measure that next paragraph before placing any of it.
    pub fn reflow_lookbehind_start(&self, offset: usize) -> usize {
        let paragraph = self.ranges.partition_point(|&(_, end)| end < offset);
        self.ranges
            .get(paragraph.saturating_sub(1))
            .map_or(0, |&(start, _)| start)
    }

    fn compose_frame_end(
        &self,
        start: usize,
        frame: &TextElement,
        env: &ComposeEnv<'_>,
    ) -> (usize, StoryCompositionResult) {
        let composed = self.compose_from(start, usize::MAX, frame, env);
        let end = if composed.overset {
            (start + composed.consumed).min(self.length)
        } else {
            self.length
        };
        (end, composed)
    }

    fn compose_from(
        &self,
        start: usize,
        end: usize,
        frame: &TextElement,
        env: &ComposeEnv<'_>,
    ) -> StoryCompositionResult {
        let range = self.paragraph_range(start, end);
        let first = range.start;
        let mut rest = &self.paragraphs[range];
        let mut clipped_first = None;
        if let Some(paragraph) = rest.first() {
            let (begin, _) = self.ranges[first];
            if begin < start {
                clipped_first = Some(clip_paragraph(paragraph, begin, start, end));
                rest = &rest[1..];
            }
        }
        layout_paragraph_source(
            ParagraphSource {
                first: clipped_first.as_ref(),
                rest,
            },
            frame,
            env.styles,
            env.characters,
            env.fonts,
            0.0,
            env.options,
        )
    }
}

/// Adds paginated, editable manuscript frames to an empty publication.
pub fn paginate_manuscript(
    state: &mut ProjectState,
    content: &StoryContent,
    font_family: &str,
    fonts: &FontManager,
    page_limit: usize,
) -> Result<(), String> {
    use recto_core::story::story_text;

    if !state.spreads.is_empty() {
        return Err("Manuscript pagination requires an empty publication.".into());
    }
    let margins = &state.settings.margins;
    let box_w = state.settings.width_mm - margins.inside_mm - margins.outside_mm;
    let box_h = state.settings.height_mm - margins.top_mm - margins.bottom_mm;
    // Paginate paragraphs into sequential facing-page spreads using the exact story composer.
    let indexed = StoryParagraphIndex::new(content);
    let story_len = indexed.length;
    let mut offset = 0usize;
    let mut page_num = 1u32;
    let char_styles = state.character_styles.as_deref().unwrap_or(&[]);

    loop {
        if page_num as usize > page_limit {
            return Err(format!("Manuscript exceeds the {page_limit}-page limit."));
        }
        let page_id = format!("compiled-page-{page_num}");
        let frame_id = format!("compiled-body-{page_num}");
        let x_pos = if page_num % 2 == 1 {
            margins.inside_mm
        } else {
            margins.outside_mm
        };
        let mut frame = TextElement {
            id: frame_id.clone(),
            page_id: page_id.clone(),
            x: x_pos,
            y: margins.top_mm,
            width: box_w,
            height: box_h,
            opacity: 1.0,
            z_index: 1,
            font_family: font_family.to_owned(),
            font_size_pt: 11.0,
            line_height: 1.4,
            paragraph_style_id: Some("style-body".into()),
            alignment: "left".into(),
            columns: 1,
            column_gutter_mm: 0.0,
            padding_mm: 0.0,
            ..Default::default()
        };
        let opts = StoryLayoutOptions {
            position_text: false,
            baseline_grid: Some(&state.settings.baseline_grid),
            ..StoryLayoutOptions::default()
        };
        let env = ComposeEnv {
            styles: &state.paragraph_styles,
            characters: char_styles,
            fonts,
            options: &opts,
        };
        let comp = indexed.compose_from(offset, story_len, &frame, &env);
        let step = comp.consumed;
        if comp.overset && step == 0 {
            return Err(format!(
                "No text fits on page {page_num}. Check the trim size and text styles."
            ));
        }
        let next_offset = if comp.overset {
            (offset + step).min(story_len)
        } else {
            story_len
        };
        let slice_paras = indexed.slice(offset, next_offset);
        let slice = StoryContent {
            version: content.version,
            paragraphs: slice_paras,
        };
        frame.text = story_text(&slice);
        frame.story_start = Some(offset);
        frame.story_end = Some(next_offset);
        frame.text_content = Some(slice.clone());
        frame.story_content = Some(slice);
        if page_num > 1 {
            frame.prev_frame_id = Some(format!("compiled-body-{}", page_num - 1));
        }
        state.spreads.push(Spread {
            id: format!("compiled-spread-{page_num}"),
            spread_index: (page_num - 1) as i32,
            master_spread_id: None,
            detached_master_element_ids: None,
            pages: vec![Page {
                id: page_id,
                page_number: page_num,
                side: if page_num % 2 == 1 { "right" } else { "left" }.into(),
                section: None,
            }],
            elements: vec![CanvasElement::from(frame)].into(),
        });
        if next_offset >= story_len {
            break;
        }
        offset = next_offset;
        page_num += 1;
    }

    for i in 0..state.spreads.len() {
        let has_next = i + 1 < state.spreads.len();
        let next_id = has_next.then(|| format!("compiled-body-{}", i + 2));
        if let Some(CanvasElement::Text(t)) = state.spreads[i].elements.first_mut() {
            t.next_frame_id = next_id;
            if i == 0 {
                t.story_content = Some(content.clone());
            }
        }
    }

    Ok(())
}

#[derive(Debug, Clone)]
pub struct FrameStoryLayout {
    pub frame_id: String,
    pub start: usize,
    pub end: usize,
    pub text: String,
    pub lines: Vec<StoryLine>,
    pub overset: bool,
}

pub fn reflow_story_frames(
    thread: &[impl std::borrow::Borrow<TextElement>],
    content: &StoryContent,
    styles: &[ParagraphStyle],
    characters: &[CharacterStyle],
    fonts: &FontManager,
    options: &StoryLayoutOptions<'_>,
) -> Vec<FrameStoryLayout> {
    let indexed = StoryParagraphIndex::new(content);
    let env = ComposeEnv {
        styles,
        characters,
        fonts,
        options,
    };
    let full_chars: Vec<char> = recto_core::story::story_text(content).chars().collect();
    let full_len = full_chars.len();
    let mut cursor = 0usize;
    let mut out = Vec::with_capacity(thread.len());

    for (idx, frame) in thread.iter().enumerate() {
        let frame = frame.borrow();
        let (end, composed) = indexed.compose_frame_end(cursor, frame, &env);
        let frame_text: String = full_chars[cursor..end].iter().collect();
        let overset = composed.overset || (idx + 1 == thread.len() && end < full_len);
        out.push(FrameStoryLayout {
            frame_id: frame.id.clone(),
            start: cursor,
            end,
            text: frame_text,
            lines: composed.lines,
            overset,
        });
        cursor = end;
    }
    out
}

#[derive(Debug, Clone)]
pub struct NoteContinuation {
    pub note: Footnote,
    pub rows: Vec<String>,
    pub started: bool,
}

#[derive(Debug, Clone)]
pub struct NoteLine {
    pub text: String,
    pub note_id: String,
    pub column: usize,
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone)]
pub struct FootnoteComposition {
    pub lines: Vec<NoteLine>,
    pub carry: Vec<NoteContinuation>,
    pub reserved_height: f64,
    pub overflow: bool,
}

/// Separator geometry in frame-local millimeters. Stroke width is in points.
pub fn footnote_rule(
    settings: Option<&recto_core::model::types::FootnoteSettings>,
    frame: &TextElement,
    note_x: f64,
    note_top: f64,
) -> Option<(f64, f64, f64)> {
    let settings = settings?;
    let width = settings.separator_rule_width_mm.unwrap_or(0.0);
    let stroke = settings.separator_rule_thickness_pt.unwrap_or(0.5);
    let columns = if frame.span_columns == Some(true) {
        1
    } else {
        frame.split_columns.unwrap_or(frame.columns).max(1)
    };
    let available = (frame.width
        - 2.0 * frame.padding_mm.max(0.0)
        - frame.column_gutter_mm * f64::from(columns - 1))
        / f64::from(columns);
    let width = width.min(available);
    (width.is_finite() && width > 0.0 && stroke.is_finite() && stroke > 0.0).then_some((
        note_x + width,
        note_top - 1.5,
        stroke,
    ))
}

pub fn wrap_footnote(
    text: &str,
    width: f64,
    font_size_pt: f64,
    font_family: &str,
    fonts: &FontManager,
) -> Vec<String> {
    let style = RunStyle {
        font_family: font_family.to_string(),
        font_size_pt,
        color: "#000000".into(),
        letter_spacing_pt: 0.0,
        bold: false,
        italic: false,
        underline: false,
    };
    let mut rows = Vec::new();
    for para in text.split('\n') {
        let mut line = String::new();
        for tok in split_story_tokens(para) {
            if tok == "\n" {
                continue;
            }
            if !line.is_empty() && !tok.chars().all(char::is_whitespace) {
                let probe = format!("{line}{tok}");
                if measure_run(fonts, &probe, &style) > width {
                    rows.push(line.trim_end().to_string());
                    line.clear();
                }
            }
            for ch in tok.chars() {
                if line.is_empty() && ch.is_whitespace() {
                    continue;
                }
                let probe = format!("{line}{ch}");
                if !line.is_empty() && measure_run(fonts, &probe, &style) > width {
                    rows.push(line.trim_end().to_string());
                    line.clear();
                }
                if !line.is_empty() || !ch.is_whitespace() {
                    line.push(ch);
                }
            }
        }
        rows.push(line);
    }
    rows
}

pub fn compose_footnotes(
    settings: &DocumentSettings,
    frame: &TextElement,
    content: &StoryContent,
    body_lines: &[StoryLine],
    notes: &[Footnote],
    incoming: &[NoteContinuation],
    fonts: &FontManager,
) -> FootnoteComposition {
    let by_id: HashMap<_, _> = notes.iter().map(|note| (note.id.as_str(), note)).collect();
    compose_footnotes_with_lookup(
        settings.footnote_settings.as_ref(),
        frame,
        content,
        body_lines,
        |id| by_id.get(id).copied(),
        incoming,
        fonts,
    )
}

pub fn compose_footnotes_with_lookup<'a>(
    settings: Option<&recto_core::model::types::FootnoteSettings>,
    frame: &TextElement,
    content: &StoryContent,
    body_lines: &[StoryLine],
    lookup: impl Fn(&str) -> Option<&'a Footnote>,
    incoming: &[NoteContinuation],
    fonts: &FontManager,
) -> FootnoteComposition {
    let fsize = settings.and_then(|s| s.font_size_pt).unwrap_or(8.0);
    let ffamily = settings
        .and_then(|s| s.font_family.as_deref())
        .unwrap_or(&frame.font_family);
    let columns = if frame.span_columns.unwrap_or(false) {
        1usize
    } else {
        (frame.split_columns.unwrap_or(frame.columns)).max(1) as usize
    };
    let gutter = frame.column_gutter_mm;
    let padding = frame.padding_mm.max(0.0);
    let col_width = ((frame.width - 2.0 * padding - gutter * columns.saturating_sub(1) as f64)
        / columns as f64)
        .max(1.0);
    let note_line_h = fsize * PT_TO_MM * 1.35;
    let body_line_h = frame.font_size_pt * frame.line_height * PT_TO_MM;
    let mut anchor_bottom = padding + body_line_h;

    let mut at_column: Vec<Vec<NoteContinuation>> = vec![Vec::new(); columns];
    let mut offset = 0usize;
    let visible_end = body_lines.last().map_or(0, |line| line.end);
    'paragraphs: for para in &content.paragraphs {
        for run in &para.runs {
            if offset >= visible_end {
                break 'paragraphs;
            }
            if let Some(note) = run.note_id.as_deref().and_then(&lookup) {
                if let Some(line) = body_lines
                    .iter()
                    .find(|l| offset >= l.start && offset < l.end)
                {
                    anchor_bottom = anchor_bottom.max(line.y + line.height);
                    let col_idx = line.column.min(columns - 1);
                    let rows = wrap_footnote(
                        &format!("{}. {}", note.number, note.text),
                        col_width,
                        fsize,
                        ffamily,
                        fonts,
                    );
                    at_column[col_idx].push(NoteContinuation {
                        note: (*note).clone(),
                        rows,
                        started: false,
                    });
                }
            }
            offset += run.text.chars().count();
        }
        offset += 1;
    }

    let capacity = ((frame.height - padding - anchor_bottom - 3.0) / note_line_h)
        .floor()
        .max(0.0) as usize;
    let carry: Vec<NoteContinuation> = incoming
        .iter()
        .map(|item| NoteContinuation {
            note: item.note.clone(),
            rows: item
                .rows
                .iter()
                .flat_map(|r| wrap_footnote(r, col_width, fsize, ffamily, fonts))
                .collect(),
            started: item.started,
        })
        .collect();

    let mut all_notes: Vec<(NoteContinuation, u32, Vec<String>)> = Vec::new();
    for item in carry {
        let lbl = wrap_footnote(
            &format!("{}. Continued", item.note.number),
            col_width,
            fsize,
            ffamily,
            fonts,
        );
        all_notes.push((item, u32::MAX, lbl));
    }
    for (col_idx, col_items) in at_column.into_iter().enumerate() {
        for item in col_items {
            let lbl = wrap_footnote(
                &format!("{}. Continued", item.note.number),
                col_width,
                fsize,
                ffamily,
                fonts,
            );
            all_notes.push((item, col_idx as u32, lbl));
        }
    }

    let note_specs: Vec<Note> = all_notes
        .iter()
        .map(|(item, anchor, lbl)| Note {
            rows: item.rows.len() as u32,
            label_rows: lbl.len() as u32,
            anchor: *anchor,
            started: item.started,
        })
        .collect();

    let mut placements: Vec<NotePlacement> = Vec::new();
    let (rem, max_rows, unplaced) =
        footnote_columns(&note_specs, columns as u32, capacity as u32, |p| {
            placements.push(p);
            true
        })
        .unwrap_or_default();

    let mut lines = Vec::new();
    for p in placements {
        let (ref item, _, ref lbl) = all_notes[p.index];
        let mut cur_row = p.row;
        for text in lbl.iter().take(p.label as usize) {
            lines.push(NoteLine {
                text: text.clone(),
                note_id: item.note.id.clone(),
                column: p.column as usize,
                x: f64::from(p.column) * (col_width + gutter),
                y: f64::from(cur_row) * note_line_h,
            });
            cur_row += 1;
        }
        for text in item
            .rows
            .iter()
            .skip(p.start as usize)
            .take(p.count as usize)
        {
            lines.push(NoteLine {
                text: text.clone(),
                note_id: item.note.id.clone(),
                column: p.column as usize,
                x: f64::from(p.column) * (col_width + gutter),
                y: f64::from(cur_row) * note_line_h,
            });
            cur_row += 1;
        }
    }

    let next_carry: Vec<NoteContinuation> = rem
        .into_iter()
        .filter_map(|(idx, start)| {
            let (ref item, _, _) = all_notes[idx];
            let tail: Vec<String> = item.rows.iter().skip(start as usize).cloned().collect();
            (!tail.is_empty()).then_some(NoteContinuation {
                note: item.note.clone(),
                rows: tail,
                started: true,
            })
        })
        .collect();

    FootnoteComposition {
        lines,
        overflow: unplaced > 0 || !next_carry.is_empty(),
        carry: next_carry,
        reserved_height: if max_rows > 0 {
            f64::from(max_rows) * note_line_h + 3.0
        } else {
            0.0
        },
    }
}

#[derive(Debug, Clone)]
pub struct TableLayoutCell {
    pub cell: TableCell,
    pub column: usize,
    pub x: f64,
    pub width: f64,
    pub lines: Vec<String>,
    pub height: f64,
}

#[derive(Debug, Clone)]
pub struct TableLayoutRow {
    pub index: usize,
    pub kind: String,
    pub y: f64,
    pub height: f64,
    pub cells: Vec<TableLayoutCell>,
    pub horizontal_overflow: bool,
}

#[derive(Debug, Clone)]
pub struct TableFrameLayout {
    pub frame_id: String,
    pub rows: Vec<TableLayoutRow>,
    pub used_height: f64,
    pub horizontal_overflow: bool,
}

pub fn wrap_table_text(
    text: &str,
    width: f64,
    frame: &TableElement,
    fonts: &FontManager,
) -> (Vec<String>, bool) {
    let mut lines = Vec::new();
    let mut overflow = width <= 0.0;
    let measure = |s: &str| fonts.measure_text(s, &frame.font_family, frame.font_size_pt, 0.0);

    for para in text.split('\n') {
        let clean = para.trim_end_matches('\r');
        let mut line = String::new();
        for tok in split_story_tokens(clean) {
            if tok == "\n" {
                continue;
            }
            if !line.is_empty() && measure(&format!("{line}{}", tok.trim_end())) > width {
                lines.push(line.trim_end().to_string());
                line.clear();
            }
            if measure(tok.trim_end()) <= width {
                line.push_str(tok);
            } else {
                for ch in graphemes(tok) {
                    if !line.is_empty() && measure(&format!("{line}{ch}")) > width {
                        lines.push(line.trim_end().to_string());
                        line.clear();
                    }
                    if measure(&ch) > width {
                        overflow = true;
                    }
                    line.push_str(&ch);
                }
            }
        }
        lines.push(line.trim_end().to_string());
    }
    (lines, overflow)
}

fn table_cell_span(row: &[TableCell], col: usize) -> usize {
    let mut c = 0usize;
    while c < row.len() {
        let span = row[c].col_span.unwrap_or(1).max(1) as usize;
        let clamped = span.min(row.len() - c);
        if c == col {
            return clamped;
        }
        if col < c + clamped {
            return 0;
        }
        c += clamped;
    }
    0
}

pub fn layout_content_tables(
    thread: &[TableElement],
    fonts: &FontManager,
) -> (Vec<TableFrameLayout>, Vec<usize>) {
    let Some(source) = thread.first() else {
        return (Vec::new(), Vec::new());
    };
    let count = source.cells.len();
    let headers = (source.header_row_count as usize).min(count);
    let footers =
        (source.footer_row_count.unwrap_or(0) as usize).min(count.saturating_sub(headers));
    let body_end = count.saturating_sub(footers);
    let mut next_row = headers;
    let mut frames = Vec::with_capacity(thread.len());

    for (frame_idx, frame) in thread.iter().enumerate() {
        let pad = frame.cell_padding_mm.max(0.0);
        let leading = frame.font_size_pt * PT_TO_MM * 1.35;
        let cols = source.cols.max(1) as usize;
        let weights: Vec<f64> = (0..cols)
            .map(|c| {
                source
                    .col_widths_mm
                    .as_ref()
                    .and_then(|v| v.get(c))
                    .copied()
                    .filter(|&w| w > 0.0)
                    .unwrap_or(1.0)
            })
            .collect();
        let total_w: f64 = weights.iter().sum();
        let widths: Vec<f64> = weights.iter().map(|w| frame.width * w / total_w).collect();

        let make_row = |idx: usize, kind: &str| -> TableLayoutRow {
            let mut cells = Vec::new();
            let mut x = 0.0;
            let mut row_h = leading + pad * 2.0;
            let mut row_ovf = false;
            let values = &source.cells[idx];
            let mut c = 0usize;
            while c < cols {
                let span = table_cell_span(values, c).max(1);
                let cell_w: f64 = widths[c..(c + span).min(cols)].iter().sum();
                let cell = values.get(c).cloned().unwrap_or(TableCell {
                    row_span: None,
                    col_span: None,
                    text: String::new(),
                    align: None,
                    vertical_align: None,
                    fill_color: None,
                    text_color: None,
                    is_header: None,
                });
                let (wrapped, ovf) = wrap_table_text(&cell.text, cell_w - 2.0 * pad, frame, fonts);
                row_ovf |= ovf;
                let cell_h = wrapped.len() as f64 * leading + pad * 2.0;
                row_h = row_h.max(cell_h);
                cells.push(TableLayoutCell {
                    cell,
                    column: c,
                    x,
                    width: cell_w,
                    lines: wrapped,
                    height: cell_h,
                });
                x += cell_w;
                c += span;
            }
            let min_h = source
                .row_heights_mm
                .as_ref()
                .and_then(|v| v.get(idx))
                .copied()
                .unwrap_or(0.0);
            TableLayoutRow {
                index: idx,
                kind: kind.to_string(),
                y: 0.0,
                height: row_h.max(min_h),
                cells,
                horizontal_overflow: row_ovf,
            }
        };

        let header_rows: Vec<TableLayoutRow> =
            if frame_idx == 0 || frame.repeat_header_on_overflow.unwrap_or(true) {
                (0..headers).map(|i| make_row(i, "header")).collect()
            } else {
                Vec::new()
            };
        let footer_rows: Vec<TableLayoutRow> =
            if frame_idx + 1 == thread.len() || frame.repeat_footer_on_overflow.unwrap_or(true) {
                (0..footers)
                    .map(|i| make_row(body_end + i, "footer"))
                    .collect()
            } else {
                Vec::new()
            };
        let header_h: f64 = header_rows.iter().map(|r| r.height).sum();
        let footer_h: f64 = footer_rows.iter().map(|r| r.height).sum();
        let mut rows = Vec::new();
        let mut used_h = 0.0_f64;
        let mut horiz_ovf = false;

        if header_h + footer_h <= frame.height + 1e-3 {
            for mut r in header_rows {
                r.y = used_h;
                used_h += r.height;
                horiz_ovf |= r.horizontal_overflow;
                rows.push(r);
            }
            while next_row < body_end {
                let mut r = make_row(next_row, "body");
                if used_h + r.height + footer_h > frame.height + 1e-3 {
                    break;
                }
                r.y = used_h;
                used_h += r.height;
                horiz_ovf |= r.horizontal_overflow;
                rows.push(r);
                next_row += 1;
            }
            for mut r in footer_rows {
                r.y = used_h;
                used_h += r.height;
                horiz_ovf |= r.horizontal_overflow;
                rows.push(r);
            }
        } else {
            horiz_ovf = true;
        }

        frames.push(TableFrameLayout {
            frame_id: frame.id.clone(),
            rows,
            used_height: used_h,
            horizontal_overflow: horiz_ovf,
        });
    }

    let pending: Vec<usize> = (next_row..body_end).collect();
    (frames, pending)
}

#[cfg(test)]
mod tests {
    fn stored_frames(
        story: &StoryContent,
        styles: &[ParagraphStyle],
        fonts: &FontManager,
    ) -> Vec<TextElement> {
        let mut frames = vec![
            TextElement {
                width: 95.,
                height: 32.,
                font_size_pt: 11.,
                line_height: 1.3,
                ..Default::default()
            };
            24
        ];
        let source = StoryParagraphIndex::new(story);
        let ranges = source.reflow_ranges(&frames, styles, &[], fonts);
        for (frame, range) in frames.iter_mut().zip(ranges) {
            frame.story_start = Some(range.start);
            frame.story_end = Some(range.end);
        }
        frames.last_mut().unwrap().story_end = Some(source.len());
        frames
    }

    fn check_reflow(
        old: &StoryContent,
        new: &StoryContent,
        frames: &[TextElement],
        styles: &[ParagraphStyle],
        fonts: &FontManager,
    ) -> std::ops::Range<usize> {
        let old = StoryParagraphIndex::new(old);
        let new = StoryParagraphIndex::new(new);
        let mut expected = new.reflow_ranges(frames, styles, &[], fonts);
        expected.last_mut().unwrap().end = new.len();
        let thread = frames.iter().collect::<Vec<_>>();
        let plan = new.reflow_edit(Some(&old), &thread, styles, &[], fonts);
        assert_eq!(plan.ranges, expected);
        for (i, (frame, range)) in frames.iter().zip(&plan.ranges).enumerate() {
            if !plan.recomposed.contains(&i) {
                assert_eq!(
                    old.slice(frame.story_start.unwrap(), frame.story_end.unwrap()),
                    new.slice(range.start, range.end),
                    "stale styled text on frame {i}"
                );
            }
        }
        plan.recomposed
    }

    #[test]
    fn inherited_paragraph_measurements_apply_once_and_allow_zero_overrides() {
        let mut story =
            recto_core::story::plain_story("First line\nSecond line\nThird line", Some("child"));
        story.paragraphs[1].formatting =
            Some(serde_json::json!({"firstLineIndentMm":0,"spaceBeforeMm":0}));
        let styles = [
            ParagraphStyle {
                id: "base".into(),
                left_indent_mm: Some(6.),
                right_indent_mm: Some(8.),
                first_line_indent_mm: Some(-2.),
                space_before_mm: Some(3.),
                space_after_mm: Some(4.),
                ..Default::default()
            },
            ParagraphStyle {
                id: "child".into(),
                based_on_id: Some("base".into()),
                ..Default::default()
            },
        ];
        let frame = TextElement {
            width: 95.,
            height: 90.,
            padding_mm: 0.,
            ..Default::default()
        };
        let layout = layout_story_paragraphs(
            &story.paragraphs,
            &frame,
            &styles,
            &[],
            &FontManager::new(),
            0.,
            &StoryLayoutOptions::default(),
        );
        let [a, b, c] = layout.lines.as_slice() else {
            panic!("expected three lines")
        };
        assert_eq!(a.segments[0].x, 4.);
        assert_eq!(a.y, 0.); // Before spacing is suppressed at the column top.
        assert!((c.y - b.bottom() - 7.).abs() < 1e-6);
        assert_eq!(b.segments[0].x, 6.);
        assert!((b.y - a.bottom() - 4.).abs() < 1e-6);
        let continuation = StoryParagraphIndex::new(&story).slice(2, 9);
        let resumed = resolve_paragraph_style(&continuation[0], &styles);
        assert_eq!(
            (
                resumed.first_line_indent_mm,
                resumed.space_before_mm,
                resumed.right_indent_mm
            ),
            (0., 0., 8.)
        );
    }

    #[test]
    fn incremental_reflow_converges_after_unicode_inserts_and_deletions() {
        let fonts = FontManager::new();
        let original = recto_core::story::plain_story(&"A short line of text.\n".repeat(220), None);
        let mut frames = stored_frames(&original, &[], &fonts);
        assert!(frames[22].story_end.unwrap() < frames[23].story_end.unwrap());
        for text in [
            "A short line.",
            "A short line of text. É中🙂",
            "X short line of text.",
        ] {
            let mut revised = original.clone();
            revised.paragraphs[40].runs[0].text = text.to_owned();
            let touched = check_reflow(&original, &revised, &frames, &[], &fonts);
            assert!(
                touched.start > 0 && touched.len() <= 3 && touched.end < frames.len(),
                "{touched:?}"
            );
        }
        frames[19].story_start = None;
        let mut revised = original.clone();
        revised.paragraphs[40].runs[0].text.push('!');
        assert_eq!(
            check_reflow(&original, &revised, &frames, &[], &fonts),
            0..frames.len()
        );
    }

    #[test]
    fn incremental_reflow_checks_styles_keeps_and_paragraph_boundaries() {
        let fonts = FontManager::new();
        let styles = [ParagraphStyle {
            id: "heading".into(),
            keep_with_next: Some(true),
            orphan_lines: Some(2),
            widow_lines: Some(2),
            ..Default::default()
        }];
        let mut original = recto_core::story::plain_story(
            &"Section\nA longer line of body text. More words and a second sentence.\n".repeat(100),
            None,
        );
        for (i, p) in original.paragraphs.iter_mut().enumerate() {
            p.id = Some(format!("p-{i}"));
            if i % 2 == 0 {
                p.style_id = Some("heading".into());
            }
        }
        let frames = stored_frames(&original, &styles, &fonts);
        for i in [0, 6, 17, 42, 100, 199] {
            let mut revised = original.clone();
            revised.paragraphs[i].runs[0].font_size_pt = Some(16.);
            revised.paragraphs[i].runs[0].bold = Some(true);
            check_reflow(&original, &revised, &frames, &styles, &fonts);
            revised.paragraphs.remove(i);
            check_reflow(&original, &revised, &frames, &styles, &fonts);
        }
        let mut revised = original.clone();
        revised.paragraphs[0].runs[0].text.push('!');
        revised.paragraphs[35].runs[0].note_id = Some("note".into());
        let touched = check_reflow(&original, &revised, &frames, &styles, &fonts);
        assert!(touched.end > 1);
    }

    #[test]
    fn incremental_reflow_can_stop_inside_a_long_styled_paragraph() {
        let fonts = FontManager::new();
        let mut original = recto_core::story::plain_story(
            &"The river flows west across the valley. ".repeat(150),
            None,
        );
        original.paragraphs[0].runs[0].italic = Some(true);
        let frames = stored_frames(&original, &[], &fonts);
        let mut revised = original.clone();
        revised.paragraphs[0].runs[0].text.replace_range(..3, "the");
        let span = check_reflow(&original, &revised, &frames, &[], &fonts);
        assert_eq!(span, 0..1);
        revised.paragraphs[0].runs[0].italic = Some(false);
        let span = check_reflow(&original, &revised, &frames, &[], &fonts);
        assert_eq!(span, 0..frames.len());
    }

    #[test]
    fn vertical_alignment_preserves_line_breaks_and_reserved_note_space() {
        let story = recto_core::story::plain_story("First line\nSecond line", None);
        let mut frame = TextElement {
            width: 100.0,
            height: 80.0,
            padding_mm: 4.0,
            ..Default::default()
        };
        let fonts = FontManager::new();
        let compose = |frame: &TextElement| {
            layout_story_paragraphs(
                &story.paragraphs,
                frame,
                &[],
                &[],
                &fonts,
                14.0,
                &StoryLayoutOptions::default(),
            )
        };
        let top = compose(&frame);
        frame.vertical_align = Some("middle".into());
        let middle = compose(&frame);
        frame.vertical_align = Some("bottom".into());
        let bottom = compose(&frame);
        assert!(!bottom.overset);
        assert_eq!(top.consumed, bottom.consumed);
        let last = bottom.lines.last().unwrap();
        assert!((last.y + last.height - 62.0).abs() < 0.001);
        for ((top, middle), bottom) in top.lines.iter().zip(&middle.lines).zip(&bottom.lines) {
            assert_eq!((top.start, top.end), (bottom.start, bottom.end));
            assert!((middle.y - (top.y + bottom.y) * 0.5).abs() < 0.001);
        }
    }

    use super::*;

    #[test]
    fn drop_cap_wrap_preserves_graphemes_and_thread_continuations() {
        let manuscript =
            "A\u{301} long opening paragraph with enough words to fill several lines. ".repeat(12);
        let story = recto_core::story::plain_story(&manuscript, Some("opening"));
        let styles = [ParagraphStyle {
            id: "opening".into(),
            drop_cap_lines: Some(3),
            ..Default::default()
        }];
        let fonts = FontManager::new();
        let frame = TextElement {
            width: 60.0,
            height: 28.0,
            ..Default::default()
        };
        let compose = |paragraphs: &[StoryParagraph], frame: &TextElement| {
            layout_story_paragraphs(
                paragraphs,
                frame,
                &styles,
                &[],
                &fonts,
                0.0,
                &StoryLayoutOptions::default(),
            )
        };
        let layout = compose(&story.paragraphs, &frame);
        let first = &layout.lines[0];
        let cap = &first.segments[0];
        assert_eq!(cap.text, "A\u{301}");
        assert_eq!(cap.baseline_offset_mm, 2.0 * first.height);
        for line in &layout.lines[1..3] {
            assert!(line.segments[0].x > cap.x + cap.width);
        }
        assert_eq!(layout.lines[3].segments[0].x, cap.x);

        let index = StoryParagraphIndex::new(&story);
        let ranges = index.reflow_ranges(&[&frame, &frame], &styles, &[], &fonts);
        assert_eq!(ranges[0].end, layout.consumed);
        let continuation = compose(&index.slice(ranges[1].start, ranges[1].end), &frame);
        assert!(!continuation.lines.is_empty());
        assert!(continuation
            .lines
            .iter()
            .flat_map(|line| &line.segments)
            .all(|segment| segment.baseline_offset_mm == 0.0));
    }

    #[test]
    fn short_drop_cap_paragraph_keeps_the_next_paragraph_below_it() {
        let story = recto_core::story::plain_story("A\nNext paragraph", None);
        let frame = TextElement {
            width: 90.0,
            height: 80.0,
            drop_cap_lines: Some(3),
            ..Default::default()
        };
        let layout = layout_story_paragraphs(
            &story.paragraphs,
            &frame,
            &[],
            &[],
            &FontManager::new(),
            0.0,
            &StoryLayoutOptions::default(),
        );
        assert!(!layout.overset);
        assert!(layout.lines[0].segments[0].baseline_offset_mm > 0.0);
        assert!(layout.lines[1].y >= layout.lines[0].bottom() - 1e-4);
        assert_eq!(layout.lines[1].segments[0].baseline_offset_mm, 0.0);
        assert_eq!(layout.consumed, "A\nNext paragraph".chars().count());
    }

    #[test]
    fn indexed_story_ranges_match_existing_slices_and_composition() {
        let mut content = recto_core::story::plain_story("Épreuve 📖\n\nРусский текст\n猫\n", None);
        content.paragraphs[1].runs.clear();
        let index = StoryParagraphIndex::new(&content);
        let frame = TextElement {
            width: 48.0,
            height: 18.0,
            ..Default::default()
        };
        let fonts = FontManager::new();
        let options = StoryLayoutOptions::default();
        let env = ComposeEnv {
            styles: &[],
            characters: &[],
            fonts: &fonts,
            options: &options,
        };
        for start in 0..=index.length {
            for end in start..=index.length {
                assert_eq!(
                    index.slice(start, end),
                    slice_story_content(&content, start, Some(end))
                );
            }
            for end in [index.length, usize::MAX] {
                let expected = layout_story_paragraphs(
                    &slice_story_content(&content, start, Some(end)),
                    &frame,
                    &[],
                    &[],
                    &fonts,
                    0.0,
                    &options,
                );
                let actual = index.compose_from(start, end, &frame, &env);
                assert_eq!(actual.consumed, expected.consumed);
                assert_eq!(actual.overset, expected.overset);
                assert_eq!(
                    serde_json::to_value(actual.lines).unwrap(),
                    serde_json::to_value(expected.lines).unwrap()
                );
            }
        }
    }

    #[test]
    fn story_tokens_preserve_unicode_whitespace_and_line_breaks() {
        let tokens: Vec<_> = split_story_tokens("кошка  naïve\n\n猫\t魚").collect();
        assert_eq!(
            tokens,
            ["кошка", "  ", "naïve", "\n", "\n", "猫", "\t", "魚"]
        );
    }

    #[test]
    fn reflows_story_across_threaded_frames_with_widow_orphan_keeps() {
        let fonts = FontManager::new();
        let frame1 = TextElement {
            id: "tf1".into(),
            width: 55.0,
            height: 18.0,
            padding_mm: 2.0,
            ..Default::default()
        };

        let mut frame2 = frame1.clone();
        frame2.id = "tf2".into();
        frame2.height = 40.0;

        let content = StoryContent {
            version: 1,
            paragraphs: vec![
                StoryParagraph {
                    runs: vec![StoryRun {
                        text: "Editorial typography relies on steady rhythm, balanced measures, and clear visual hierarchy across columns.".into(),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
                StoryParagraph {
                    runs: vec![StoryRun {
                        text: "Threaded story frames carry remaining lines cleanly to the next page container.".into(),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
            ],
        };

        let thread = [frame1, frame2];
        let flowed = reflow_story_frames(
            &thread,
            &content,
            &[],
            &[],
            &fonts,
            &StoryLayoutOptions::default(),
        );
        assert_eq!(flowed.len(), 2);
        assert!(!flowed[0].lines.is_empty());
        assert!(!flowed[1].text.is_empty());
        assert!(!flowed[1].overset);
        assert_eq!(
            StoryParagraphIndex::new(&content).reflow_ranges(&thread, &[], &[], &fonts),
            flowed
                .iter()
                .map(|frame| frame.start..frame.end)
                .collect::<Vec<_>>()
        );
    }
}
