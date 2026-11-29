use regex::Regex;
use serde::{Deserialize, Serialize};

use recto_core::model::types::{GrepStyleRule, OpenTypeFeatures};

use crate::hyphenation::hyphenate_language;

#[derive(Debug, Clone)]
pub enum KnuthItem {
    Box {
        width: f64,
        value: String,
    },
    Glue {
        width: f64,
        stretch: f64,
        shrink: f64,
    },
    Penalty {
        width: f64,
        penalty: f64,
        flagged: bool,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComposedLine {
    pub text: String,
    pub adjustment_ratio: f64,
    pub has_hyphen: bool,
    pub is_last_line: bool,
    pub words: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct ComposerOptions {
    pub tolerance: f64,
    pub hyphen_penalty: f64,
    pub consecutive_hyphen_penalty: f64,
    pub space_stretch_ratio: f64,
    pub space_shrink_ratio: f64,
    pub enable_hyphenation: bool,
}

impl Default for ComposerOptions {
    fn default() -> Self {
        Self {
            tolerance: 2.5,
            hyphen_penalty: 50.0,
            consecutive_hyphen_penalty: 3000.0,
            space_stretch_ratio: 0.5,
            space_shrink_ratio: 0.33,
            enable_hyphenation: true,
        }
    }
}

#[derive(Clone)]
struct BreakNode {
    item_index: usize,
    line: usize,
    fitness_class: usize,
    total_demerits: f64,
    ratio: f64,
    prev: Option<usize>,
}

pub struct KnuthPlassComposer {
    pub options: ComposerOptions,
}

impl KnuthPlassComposer {
    pub fn new(options: ComposerOptions) -> Self {
        Self { options }
    }

    pub fn tokenize<F>(&self, text: &str, language: Option<&str>, mut measure: F) -> Vec<KnuthItem>
    where
        F: FnMut(&str) -> f64,
    {
        let mut items = Vec::new();
        let words: Vec<&str> = text.split_whitespace().collect();
        let space_w = measure(" ");
        let hyphen_w = measure("-");

        for (i, word) in words.iter().enumerate() {
            if self.options.enable_hyphenation && word.chars().count() >= 7 {
                let syllables = hyphenate_language(word, language);
                if syllables.len() > 1 {
                    for (s_idx, syl) in syllables.iter().enumerate() {
                        items.push(KnuthItem::Box {
                            width: measure(syl),
                            value: syl.clone(),
                        });
                        if s_idx + 1 < syllables.len() {
                            items.push(KnuthItem::Penalty {
                                width: hyphen_w,
                                penalty: self.options.hyphen_penalty,
                                flagged: true,
                            });
                        }
                    }
                } else {
                    items.push(KnuthItem::Box {
                        width: measure(word),
                        value: (*word).to_string(),
                    });
                }
            } else {
                items.push(KnuthItem::Box {
                    width: measure(word),
                    value: (*word).to_string(),
                });
            }

            if i + 1 < words.len() {
                items.push(KnuthItem::Glue {
                    width: space_w,
                    stretch: space_w * self.options.space_stretch_ratio,
                    shrink: space_w * self.options.space_shrink_ratio,
                });
            }
        }

        items.push(KnuthItem::Glue {
            width: 0.0,
            stretch: 1e7,
            shrink: 0.0,
        });
        items.push(KnuthItem::Penalty {
            width: 0.0,
            penalty: -10_000.0,
            flagged: false,
        });
        items
    }

    pub fn compose<F>(
        &self,
        text: &str,
        line_width: f64,
        language: Option<&str>,
        measure: F,
    ) -> Vec<ComposedLine>
    where
        F: FnMut(&str) -> f64,
    {
        if text.trim().is_empty() || line_width <= 0.0 {
            return Vec::new();
        }
        let items = self.tokenize(text, language, measure);
        if items.len() <= 2 {
            return Vec::new();
        }

        let n = items.len();
        let mut prefix_w = vec![0.0_f64; n + 1];
        let mut prefix_stretch = vec![0.0_f64; n + 1];
        let mut prefix_shrink = vec![0.0_f64; n + 1];
        for (i, item) in items.iter().enumerate() {
            prefix_w[i + 1] = prefix_w[i];
            prefix_stretch[i + 1] = prefix_stretch[i];
            prefix_shrink[i + 1] = prefix_shrink[i];
            match item {
                KnuthItem::Box { width, .. } => prefix_w[i + 1] += width,
                KnuthItem::Glue {
                    width,
                    stretch,
                    shrink,
                } => {
                    prefix_w[i + 1] += width;
                    prefix_stretch[i + 1] += stretch;
                    prefix_shrink[i + 1] += shrink;
                }
                KnuthItem::Penalty { .. } => {}
            }
        }

        let mut arena: Vec<BreakNode> = vec![BreakNode {
            item_index: 0,
            line: 0,
            fitness_class: 1,
            total_demerits: 0.0,
            ratio: 0.0,
            prev: None,
        }];
        let mut active: Vec<usize> = vec![0];

        let line_metrics = |start: usize, end: usize| -> (f64, f64, f64) {
            let mut s = start;
            if s > 0 && s < n {
                s += 1;
            }
            while s < end {
                if matches!(items[s], KnuthItem::Glue { .. })
                    || matches!(items[s], KnuthItem::Penalty { penalty, .. } if penalty > -10_000.0)
                {
                    s += 1;
                } else {
                    break;
                }
            }
            let mut actual_w = prefix_w[end] - prefix_w[s];
            let stretch = prefix_stretch[end] - prefix_stretch[s];
            let shrink = prefix_shrink[end] - prefix_shrink[s];
            if let KnuthItem::Penalty { width, .. } = items[end] {
                actual_w += width;
            }
            (actual_w, stretch, shrink)
        };

        for idx in 0..n {
            let is_break = match items[idx] {
                KnuthItem::Penalty { penalty, .. } => penalty < 10_000.0,
                KnuthItem::Glue { .. } => {
                    idx > 0 && matches!(items[idx - 1], KnuthItem::Box { .. })
                }
                KnuthItem::Box { .. } => false,
            };
            if !is_break {
                continue;
            }

            let mut best_by_class: [Option<BreakNode>; 4] = [None, None, None, None];
            let mut fallback: Option<BreakNode> = None;

            for &prev_idx in &active {
                let prev_node = &arena[prev_idx];
                let (actual_w, stretch, shrink) = line_metrics(prev_node.item_index, idx);
                let diff = line_width - actual_w;
                let ratio = if diff >= 0.0 {
                    if stretch > 0.0 {
                        diff / stretch
                    } else {
                        10_000.0
                    }
                } else if shrink > 0.0 {
                    diff / shrink
                } else {
                    -10_000.0
                };

                let fitness: usize = if ratio < -0.5 {
                    0
                } else if ratio <= 0.5 {
                    1
                } else if ratio <= 1.0 {
                    2
                } else {
                    3
                };

                let penalty_val = match items[idx] {
                    KnuthItem::Penalty { penalty, .. } => penalty,
                    _ => 0.0,
                };
                let flagged = matches!(items[idx], KnuthItem::Penalty { flagged: true, .. });
                let prev_flagged = matches!(
                    items[prev_node.item_index],
                    KnuthItem::Penalty { flagged: true, .. }
                );
                let badness = 100.0 * ratio.abs().powi(3) + 1.0;
                let mut demerits = if penalty_val >= 0.0 {
                    (badness + penalty_val).powi(2)
                } else if penalty_val > -10_000.0 {
                    badness.powi(2) - penalty_val.powi(2)
                } else {
                    badness.powi(2)
                };
                if flagged && prev_flagged {
                    demerits += self.options.consecutive_hyphen_penalty;
                }
                if fitness.abs_diff(prev_node.fitness_class) > 1 {
                    demerits += 100.0;
                }
                let cand = BreakNode {
                    item_index: idx,
                    line: prev_node.line + 1,
                    fitness_class: fitness,
                    total_demerits: prev_node.total_demerits + demerits,
                    ratio,
                    prev: Some(prev_idx),
                };

                if fallback
                    .as_ref()
                    .is_none_or(|b| cand.total_demerits < b.total_demerits)
                {
                    fallback = Some(cand.clone());
                }
                if ratio >= -1.0 && ratio <= self.options.tolerance {
                    let slot = &mut best_by_class[fitness];
                    if slot
                        .as_ref()
                        .is_none_or(|b| cand.total_demerits < b.total_demerits)
                    {
                        *slot = Some(cand);
                    }
                }
            }

            let mut next_active = Vec::new();
            for &aid in &active {
                let (actual_w, _, shrink) = line_metrics(arena[aid].item_index, idx);
                if actual_w - shrink <= line_width + 1e-6 {
                    next_active.push(aid);
                }
            }
            for cand in best_by_class.into_iter().flatten() {
                let id = arena.len();
                arena.push(cand);
                next_active.push(id);
            }
            if next_active.is_empty() {
                if let Some(fb) = fallback {
                    let id = arena.len();
                    arena.push(fb);
                    next_active.push(id);
                }
            }
            active = next_active;
        }

        let best_end = active
            .iter()
            .copied()
            .filter(|&id| arena[id].item_index == n - 1)
            .min_by(|&a, &b| arena[a].total_demerits.total_cmp(&arena[b].total_demerits))
            .or_else(|| {
                active
                    .iter()
                    .copied()
                    .min_by(|&a, &b| arena[a].total_demerits.total_cmp(&arena[b].total_demerits))
            });

        let Some(mut cur) = best_end else {
            return Vec::new();
        };

        let mut chain = Vec::new();
        while let Some(prev) = arena[cur].prev {
            chain.push(cur);
            cur = prev;
        }
        chain.reverse();

        let total_lines = chain.len();
        let mut out = Vec::with_capacity(total_lines);
        for (l_idx, &node_id) in chain.iter().enumerate() {
            let end = arena[node_id].item_index;
            let mut start = arena[node_id].prev.map_or(0, |p| arena[p].item_index);
            if start > 0 {
                start += 1;
            }
            while start < end && matches!(items[start], KnuthItem::Glue { .. }) {
                start += 1;
            }

            let mut line_str = String::new();
            for item in &items[start..=end] {
                match item {
                    KnuthItem::Box { value, .. } => line_str.push_str(value),
                    KnuthItem::Glue { width, .. } if *width > 0.0 => line_str.push(' '),
                    _ => {}
                }
            }
            let has_hyphen = matches!(items[end], KnuthItem::Penalty { flagged: true, .. });
            if has_hyphen {
                line_str.push('-');
            }
            let trimmed = line_str.trim().to_string();
            let words = trimmed.split_whitespace().map(str::to_string).collect();
            out.push(ComposedLine {
                text: trimmed,
                adjustment_ratio: arena[node_id].ratio,
                has_hyphen,
                is_last_line: l_idx + 1 == total_lines,
                words,
            });
        }
        out
    }
}

pub fn format_open_type_text(input: &str, features: Option<&OpenTypeFeatures>) -> String {
    let Some(ft) = features else {
        return input.to_string();
    };
    let mut res = input.to_string();
    if ft.fractions.unwrap_or(false) {
        for (pat, rep) in [
            ("1/2", "½"),
            ("1/4", "¼"),
            ("3/4", "¾"),
            ("1/3", "⅓"),
            ("2/3", "⅔"),
            ("1/8", "⅛"),
            ("3/8", "⅜"),
            ("5/8", "⅝"),
            ("7/8", "⅞"),
        ] {
            let re = Regex::new(&format!(r"\b{}\b", regex::escape(pat))).ok();
            if let Some(rx) = re {
                res = rx.replace_all(&res, rep).into_owned();
            }
        }
    }
    if ft.ligatures.unwrap_or(false) {
        res = res
            .replace("ffi", "ﬃ")
            .replace("ffl", "ﬄ")
            .replace("fi", "ﬁ")
            .replace("fl", "ﬂ")
            .replace("ff", "ﬀ");
    }
    res
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextRunSegment {
    pub text: String,
    pub bold: Option<bool>,
    pub italic: Option<bool>,
    pub color: Option<String>,
}

pub fn segment_text_with_grep(
    line_text: &str,
    grep_rules: Option<&[GrepStyleRule]>,
    default_color: Option<&str>,
) -> Vec<TextRunSegment> {
    let def_col = default_color.map(str::to_string);
    let Some(rules) = grep_rules.filter(|r| !r.is_empty()) else {
        return vec![TextRunSegment {
            text: line_text.to_string(),
            bold: None,
            italic: None,
            color: def_col,
        }];
    };
    if line_text.is_empty() {
        return vec![TextRunSegment {
            text: String::new(),
            bold: None,
            italic: None,
            color: def_col,
        }];
    }

    let mut matches: Vec<(usize, usize, &GrepStyleRule)> = Vec::new();
    for rule in rules {
        if rule.pattern.is_empty() {
            continue;
        }
        if let Ok(rx) = Regex::new(&rule.pattern) {
            for m in rx.find_iter(line_text) {
                if m.start() < m.end() {
                    matches.push((m.start(), m.end(), rule));
                }
            }
        }
    }
    if matches.is_empty() {
        return vec![TextRunSegment {
            text: line_text.to_string(),
            bold: None,
            italic: None,
            color: def_col,
        }];
    }
    matches.sort_by_key(|m| m.0);

    let mut segments = Vec::new();
    let mut curr = 0usize;
    for (start, end, rule) in matches {
        if start > curr {
            segments.push(TextRunSegment {
                text: line_text[curr..start].to_string(),
                bold: None,
                italic: None,
                color: def_col.clone(),
            });
        }
        if end > curr {
            let s = curr.max(start);
            segments.push(TextRunSegment {
                text: line_text[s..end].to_string(),
                bold: rule.bold,
                italic: rule.italic,
                color: rule.color.clone().or_else(|| def_col.clone()),
            });
            curr = end;
        }
    }
    if curr < line_text.len() {
        segments.push(TextRunSegment {
            text: line_text[curr..].to_string(),
            bold: None,
            italic: None,
            color: def_col,
        });
    }
    segments
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn composes_balanced_lines_with_knuth_plass_and_grep_styles() {
        let composer = KnuthPlassComposer::new(ComposerOptions::default());
        let sample = "In the beginning the typography of a book defines the quiet rhythm between every printed word and margin.";
        let lines = composer.compose(sample, 42.0, Some("en-US"), |s| {
            s.chars().count() as f64 * 1.9
        });
        assert!(lines.len() >= 3);
        assert!(lines.last().unwrap().is_last_line);

        let rules = vec![GrepStyleRule {
            id: "r1".into(),
            pattern: r"\$\d+".into(),
            color: Some("#cc0000".into()),
            bold: Some(true),
            italic: None,
            underline: None,
        }];
        let segs = segment_text_with_grep("Price is $42 today", Some(&rules), Some("#111111"));
        assert_eq!(segs.len(), 3);
        assert_eq!(segs[1].text, "$42");
        assert_eq!(segs[1].bold, Some(true));
        assert_eq!(segs[1].color.as_deref(), Some("#cc0000"));
    }
}
