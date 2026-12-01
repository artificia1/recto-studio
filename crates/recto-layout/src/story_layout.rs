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
use crate::hyphenation::{cjk_run_tokens, graphemes, hyphenate_language};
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
    pub style: RunStyle,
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
}

pub fn resolve_paragraph_style(
    para: &StoryParagraph,
    styles: &[ParagraphStyle],
) -> ResolvedParagraphStyle {
    let mut res = ResolvedParagraphStyle::default();
    if let Some(sid) = para.style_id.as_deref() {
        if let Some(st) = styles.iter().find(|s| s.id == sid) {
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
        }
    }
    if let Some(fmt) = para.formatting.as_ref().and_then(|v| v.as_object()) {
        if let Some(v) = fmt.get("fontFamily").and_then(|x| x.as_str()) {
            res.font_family = Some(v.to_string());
        }
        if let Some(v) = fmt.get("fontSizePt").and_then(|x| x.as_f64()) {
            res.font_size_pt = Some(v);
        }
        if let Some(v) = fmt.get("lineHeight").and_then(|x| x.as_f64()) {
            res.line_height = Some(v);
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
            "de" | "fr" | "ja" | "zh" | "ko" => Some(primary.to_string()),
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
        .and_then(|id| characters.iter().find(|c| c.id == id));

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

fn split_story_tokens(mut remaining: &str) -> impl Iterator<Item = &str> {
    std::iter::from_fn(move || {
        let mut chars = remaining.char_indices();
        let (_, first) = chars.next()?;
        let end = if first == '\n' {
            1
        } else {
            chars
                .find(|&(_, ch)| ch == '\n' || ch.is_whitespace() != first.is_whitespace())
                .map_or(remaining.len(), |(index, _)| index)
        };
        let (token, rest) = remaining.split_at(end);
        remaining = rest;
        Some(token)
    })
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

    for (pi, para) in paragraphs.iter().enumerate() {
        let pstyle = resolve_paragraph_style(para, styles);
        let base_run = StoryRun::default();
        let base_style = resolve_run_style(frame, &pstyle, &base_run, characters);
        let leading = pstyle.line_height.unwrap_or(frame.line_height).max(0.1);
        let max_pt = para.runs.iter().fold(base_style.font_size_pt, |mx, r| {
            mx.max(resolve_run_style(frame, &pstyle, r, characters).font_size_pt)
        });
        let para_height = max_pt * PT_TO_MM * leading;

        let mut segments: Vec<StorySegment> = Vec::new();
        let mut line_width = 0.0_f64;
        let mut line_height = para_height;
        let mut has_text = false;
        let mut line_start = offset;
        let mut avail_w = width;
        let mut inset = 0.0_f64;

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
                let col_left = frame.x + padding + (*column as f64) * (width + gutter);
                let space =
                    available_text_interval(&wrap_obstacles, col_left, width, frame.y + *y, line_h);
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
                            x: padding
                                + (*column as f64) * (width + gutter)
                                + *inset
                                + seg.x
                                + shift,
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

        let paragraph_start = offset;
        let planned_breaks = if wrap_obstacles.is_empty()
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
        let cjk_items = if cjk {
            cjk_run_tokens(&para.runs, |t, r| {
                let mut rs = resolve_run_style(frame, &pstyle, r, characters);
                if r.note_id.is_some() {
                    rs.font_size_pt *= 0.7;
                }
                measure_run(fonts, t, &rs)
            })
        } else {
            Vec::new()
        };
        let runs = cjk_items
            .iter()
            .map(|token| (&token.run, token.text.as_str(), token.group_width))
            .chain(
                para.runs
                    .iter()
                    .filter(|_| !cjk)
                    .map(|run| (run, run.text.as_str(), None)),
            );

        for (run, item_text, group_width) in runs {
            let mut run_style = resolve_run_style(frame, &pstyle, run, characters);
            let rendered = if run.note_id.is_some() {
                run_style.font_size_pt *= 0.7;
                Cow::Owned(render_note_digits(item_text))
            } else {
                Cow::Borrowed(item_text)
            };
            let tokens = cjk
                .then_some(rendered.as_ref())
                .into_iter()
                .chain(split_story_tokens(if cjk { "" } else { rendered.as_ref() }));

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
                    if cjk
                        && token != "\n"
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
                    if cjk && token != "\n" && gw > avail_w + 1e-4 {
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

                if !cjk && pstyle.hyphenate && token.chars().all(char::is_alphabetic) {
                    while measure_run(fonts, token, &run_style) > avail_w - line_width + 1e-4 {
                        let syllables = hyphenate_language(token, pstyle.language.as_deref());
                        let mut prefix = String::new();
                        let mut fitting = String::new();
                        for part in syllables.iter().take(syllables.len().saturating_sub(1)) {
                            prefix.push_str(part);
                            let cand = format!("{prefix}-");
                            if measure_run(fonts, &cand, &run_style) <= avail_w - line_width {
                                fitting = prefix.clone();
                            }
                        }
                        if fitting.is_empty() {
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
                        }
                        let hyp_text = format!("{fitting}-");
                        let hyp_w = measure_run(fonts, &hyp_text, &run_style);
                        if position_text {
                            segments.push(StorySegment {
                                text: hyp_text,
                                x: line_width,
                                width: hyp_w,
                                style: run_style.clone(),
                            });
                        }
                        has_text = true;
                        line_width += hyp_w;
                        let fit_chars = fitting.chars().count();
                        offset += fit_chars;
                        token = token
                            .char_indices()
                            .nth(fit_chars)
                            .map_or("", |(index, _)| &token[index..]);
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

                let tok_w = measure_run(fonts, token, &run_style);
                if run.note_id.is_some() && tok_w > avail_w {
                    return StoryCompositionResult {
                        lines,
                        consumed,
                        overset: true,
                    };
                }
                let tok_ws = token.chars().all(char::is_whitespace);
                if !cjk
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

                let split = !cjk && tok_w > avail_w;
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
                    if !cjk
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
                    if w > avail_w + 1e-4 && !cjk {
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
    }

    StoryCompositionResult {
        lines,
        consumed,
        overset: false,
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

    let mut full_cache: HashMap<usize, Vec<StoryLine>> = HashMap::new();
    let cols_eff = if frame.span_columns.unwrap_or(false) {
        1.0
    } else {
        (frame.split_columns.unwrap_or(frame.columns)).max(1) as f64
    };
    let single_col_w = (frame.width - padding * 2.0 - (cols_eff - 1.0) * frame.column_gutter_mm)
        / cols_eff
        + padding * 2.0;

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
            let mut all_lines = |p_idx: usize| -> Vec<StoryLine> {
                if let Some(cached) = full_cache.get(&p_idx) {
                    return cached.clone();
                }
                let mut probe = frame.clone();
                probe.columns = 1;
                probe.split_columns = Some(1);
                probe.span_columns = Some(true);
                probe.width = single_col_w;
                probe.height = frame.height.max(100_000.0);
                let probe_opts = StoryLayoutOptions {
                    obstacles: &[],
                    position_text: false,
                    baseline_grid: None,
                };
                let probe_env = ComposeEnv {
                    styles,
                    characters,
                    fonts,
                    options: &probe_opts,
                };
                let out = compose_story_with_breaks(
                    ParagraphSource::borrowed(std::slice::from_ref(&source[p_idx])),
                    &probe,
                    &probe_env,
                    0.0,
                    &HashSet::new(),
                )
                .lines;
                full_cache.insert(p_idx, out.clone());
                out
            };

            if split {
                let full = all_lines(idx);
                let full_h: f64 = full.iter().map(|l| l.height).sum();
                if pstyle.keep_together && full_h <= capacity && visible[0].y > padding + 0.001 {
                    move_break = Some(start);
                }
                let mut shown = 0usize;
                for col in &col_order {
                    let group = &groups[col];
                    shown += group.len();
                    let remaining = full.len().saturating_sub(shown);
                    if remaining == 0 {
                        continue;
                    }
                    let orphans = pstyle.orphan_lines.max(1).min(full.len());
                    let widows = pstyle.widow_lines.max(1).min(full.len());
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
                    let full_h: f64 = all_lines(idx).iter().map(|l| l.height).sum();
                    let next_h: f64 = all_lines(idx + 1)
                        .into_iter()
                        .take(min_next)
                        .map(|l| l.height)
                        .sum();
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

    result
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
    let mut clipped = StoryParagraph {
        id: para.id.clone(),
        style_id: para.style_id.clone(),
        source_style: para.source_style.clone(),
        condition_id: para.condition_id.clone(),
        language: para.language.clone(),
        formatting: para.formatting.clone(),
        runs: Vec::new(),
    };
    let mut run_start = offset;
    for run in &para.runs {
        let length = run.text.chars().count();
        let first = start.saturating_sub(run_start).min(length);
        let last = end.saturating_sub(run_start).min(length);
        run_start += length;
        if first == 0 && last == length && (length > 0 || (start..=end).contains(&run_start)) {
            clipped.runs.push(run.clone());
        } else if last > first {
            let mut selected = StoryRun {
                character_style_id: run.character_style_id.clone(),
                note_id: run.note_id.clone(),
                index_id: run.index_id.clone(),
                reference: run.reference.clone(),
                bold: run.bold,
                italic: run.italic,
                underline: run.underline,
                font_family: run.font_family.clone(),
                font_size_pt: run.font_size_pt,
                color: run.color.clone(),
                text: String::new(),
            };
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
            selected.text = run.text[start_byte..end_byte].to_owned();
            clipped.runs.push(selected);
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

/// Character offsets for repeated composition and slicing of the same story.
pub struct StoryParagraphIndex<'a> {
    paragraphs: &'a [StoryParagraph],
    ranges: Vec<(usize, usize)>,
    length: usize,
}

impl<'a> StoryParagraphIndex<'a> {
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
        let env = ComposeEnv {
            styles,
            characters,
            fonts,
            options: &StoryLayoutOptions {
                position_text: false,
                ..StoryLayoutOptions::default()
            },
        };
        let mut cursor = 0;
        thread
            .iter()
            .map(|frame| {
                let start = cursor;
                cursor = self.compose_frame_end(start, frame.borrow(), &env).0;
                start..cursor
            })
            .collect()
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
    let fsize = settings
        .footnote_settings
        .as_ref()
        .and_then(|s| s.font_size_pt)
        .unwrap_or(8.0);
    let ffamily = settings
        .footnote_settings
        .as_ref()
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

    let by_id: HashMap<&str, &Footnote> = notes.iter().map(|n| (n.id.as_str(), n)).collect();
    let mut at_column: Vec<Vec<NoteContinuation>> = vec![Vec::new(); columns];
    let mut offset = 0usize;
    for para in &content.paragraphs {
        for run in &para.runs {
            if let Some(note) = run.note_id.as_deref().and_then(|id| by_id.get(id)) {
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
    use super::*;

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
