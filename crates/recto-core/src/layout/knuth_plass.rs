#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ItemKind {
    Box,
    Glue,
    Penalty,
}

#[derive(Debug, Clone, PartialEq)]
pub struct KnuthItem {
    pub kind: ItemKind,
    pub width: f64,
    pub stretch: f64,
    pub shrink: f64,
    pub penalty: f64,
    pub flagged: bool,
    pub value: String,
}

impl KnuthItem {
    pub fn new_box(width: f64, value: String) -> Self {
        KnuthItem {
            kind: ItemKind::Box,
            width,
            stretch: 0.0,
            shrink: 0.0,
            penalty: 0.0,
            flagged: false,
            value,
        }
    }

    pub fn new_glue(width: f64, stretch: f64, shrink: f64) -> Self {
        KnuthItem {
            kind: ItemKind::Glue,
            width,
            stretch,
            shrink,
            penalty: 0.0,
            flagged: false,
            value: String::new(),
        }
    }

    pub fn new_penalty(width: f64, penalty: f64, flagged: bool) -> Self {
        KnuthItem {
            kind: ItemKind::Penalty,
            width,
            stretch: 0.0,
            shrink: 0.0,
            penalty,
            flagged,
            value: String::new(),
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Metrics {
    width: f64,
    stretch: f64,
    shrink: f64,
}

#[derive(Clone)]
struct Break {
    item: usize,
    previous: usize,
    line: usize,
    fitness: usize,
    cost: f64,
    ratio: f64,
    metrics: Metrics,
}

pub fn optimal_breaks(
    items: &[KnuthItem],
    widths: &[f64],
    tolerance: f64,
    hyphen_cost: f64,
) -> Option<Vec<(usize, f64)>> {
    if items.is_empty() {
        return Some(Vec::new());
    }
    let mut active = vec![Break {
        item: usize::MAX,
        previous: 0,
        line: 0,
        fitness: 1,
        cost: 0.0,
        ratio: 0.0,
        metrics: Metrics::default(),
    }];
    let mut eligible = vec![0];
    let can_prune = items.iter().all(|item| match item.kind {
        ItemKind::Box | ItemKind::Penalty => item.width.is_finite() && item.width >= 0.0,
        ItemKind::Glue => item.width.is_finite() && item.shrink >= 0.0 && item.width >= item.shrink,
    });
    let mut terminal = None;

    for (index, item) in items.iter().enumerate() {
        let legal = (item.kind == ItemKind::Penalty && item.penalty < 10_000.0)
            || (item.kind == ItemKind::Glue && index > 0 && items[index - 1].kind == ItemKind::Box);
        let mut candidates: [Option<Break>; 4] = Default::default();
        let mut order = [0; 4];
        let mut count = 0;

        eligible.retain(|&previous| {
            let node = &mut active[previous];
            let target = widths[node.line.min(widths.len() - 1)];
            if legal {
                let penalty = if item.kind == ItemKind::Penalty {
                    item.penalty
                } else {
                    0.0
                };
                let end_width = if penalty > 0.0 { item.width } else { 0.0 };
                let diff = target - (node.metrics.width + end_width);
                let ratio = if diff > 0.0 && node.metrics.stretch > 0.0 {
                    diff / node.metrics.stretch
                } else if diff < 0.0 {
                    if node.metrics.shrink > 0.0 {
                        diff / node.metrics.shrink
                    } else {
                        -10.0
                    }
                } else {
                    0.0
                };

                if ratio >= -1.0 && ratio <= tolerance {
                    let fitness = if ratio < -0.5 {
                        0
                    } else if ratio <= 0.5 {
                        1
                    } else if ratio <= 1.0 {
                        2
                    } else {
                        3
                    };
                    let r = ratio.abs();
                    let badness = 1.0 + 100.0 * (r * r * r);
                    let mut cost = (badness + penalty.max(0.0)).powi(2);
                    if penalty < 0.0 && penalty > -10_000.0 {
                        cost -= penalty * penalty;
                    }
                    if item.flagged && previous > 0 && items[node.item].flagged {
                        cost += hyphen_cost;
                    }
                    if node.fitness.abs_diff(fitness) > 1 {
                        cost += 1000.0;
                    }
                    cost += node.cost;

                    let candidate = &mut candidates[fitness];
                    if candidate.is_none() {
                        order[count] = fitness;
                        count += 1;
                    }
                    if candidate.as_ref().is_none_or(|best| cost < best.cost) {
                        *candidate = Some(Break {
                            item: index,
                            previous,
                            line: node.line + 1,
                            fitness,
                            cost,
                            ratio,
                            metrics: Metrics::default(),
                        });
                    }
                }
            }
            if item.kind == ItemKind::Box || item.kind == ItemKind::Glue {
                node.metrics.width += item.width;
            }
            if item.kind == ItemKind::Glue {
                node.metrics.stretch += item.stretch;
                node.metrics.shrink += item.shrink;
            }
            let slack = (node.metrics.width + target.abs() + 1.0) * 1e-10;
            !can_prune
                || !slack.is_finite()
                || node.metrics.width - node.metrics.shrink <= target + slack
        });

        for &fitness in &order[..count] {
            let candidate = candidates[fitness].take().unwrap();
            if index + 1 == items.len()
                && terminal.is_none_or(|best: usize| candidate.cost < active[best].cost)
            {
                terminal = Some(active.len());
            }
            eligible.push(active.len());
            active.push(candidate);
        }
    }

    let mut index = terminal?;
    let mut path = Vec::with_capacity(active[index].line);
    while index != 0 {
        let node = &active[index];
        path.push((node.item, node.ratio));
        index = node.previous;
    }
    path.reverse();
    Some(path)
}

#[derive(Debug, Clone)]
pub struct ComposedLine {
    pub text: String,
    pub adjustment_ratio: f64,
    pub has_hyphen: bool,
    pub is_last_line: bool,
}

pub struct KnuthPlassComposer {
    pub tolerance: f64,
    pub hyphen_penalty: f64,
    pub consecutive_hyphen_penalty: f64,
    pub space_stretch_ratio: f64,
    pub space_shrink_ratio: f64,
    pub enable_hyphenation: bool,
}

impl Default for KnuthPlassComposer {
    fn default() -> Self {
        KnuthPlassComposer {
            tolerance: 2.5,
            hyphen_penalty: 50.0,
            consecutive_hyphen_penalty: 3000.0,
            space_stretch_ratio: 0.5,
            space_shrink_ratio: 0.33,
            enable_hyphenation: true,
        }
    }
}

impl KnuthPlassComposer {
    pub fn tokenize(&self, text: &str, mut measure: impl FnMut(&str) -> f64) -> Vec<KnuthItem> {
        let mut items = Vec::new();
        let words: Vec<&str> = text.split_whitespace().collect();
        let space_w = measure(" ");
        let hyphen_w = measure("-");

        for (i, word) in words.iter().enumerate() {
            if self.enable_hyphenation && word.len() >= 7 {
                let syllables = super::hyphenation::hyphenate_word(word, "en-US");
                if syllables.len() > 1 {
                    for (s_idx, syl) in syllables.iter().enumerate() {
                        items.push(KnuthItem::new_box(measure(syl), syl.clone()));
                        if s_idx < syllables.len() - 1 {
                            items.push(KnuthItem::new_penalty(hyphen_w, self.hyphen_penalty, true));
                        }
                    }
                } else {
                    items.push(KnuthItem::new_box(measure(word), word.to_string()));
                }
            } else {
                items.push(KnuthItem::new_box(measure(word), word.to_string()));
            }

            if i < words.len() - 1 {
                items.push(KnuthItem::new_glue(
                    space_w,
                    space_w * self.space_stretch_ratio,
                    space_w * self.space_shrink_ratio,
                ));
            }
        }

        // Paragraph closing glue and penalty
        items.push(KnuthItem::new_glue(0.0, 1000.0, 0.0));
        items.push(KnuthItem::new_penalty(0.0, -10_000.0, true));
        items
    }

    pub fn break_lines(&self, items: &[KnuthItem], widths: &[f64]) -> Vec<ComposedLine> {
        let breaks = match optimal_breaks(
            items,
            widths,
            self.tolerance,
            self.consecutive_hyphen_penalty,
        ) {
            Some(b) => b,
            None => {
                // Emergency recovery with high tolerance
                optimal_breaks(items, widths, 10.0, self.consecutive_hyphen_penalty)
                    .unwrap_or_default()
            }
        };

        let mut lines = Vec::new();
        let mut start_idx = 0;

        for (line_num, (break_idx, ratio)) in breaks.iter().enumerate() {
            let mut line_words = Vec::new();
            let mut has_hyphen = false;
            let is_last = line_num + 1 == breaks.len();

            for idx in start_idx..=*break_idx {
                if idx >= items.len() {
                    break;
                }
                let item = &items[idx];
                if item.kind == ItemKind::Box {
                    line_words.push(item.value.clone());
                } else if item.kind == ItemKind::Penalty && item.flagged && idx == *break_idx {
                    has_hyphen = true;
                }
            }

            let mut line_text = line_words.join(" ");
            if has_hyphen {
                line_text.push('-');
            }

            lines.push(ComposedLine {
                text: line_text,
                adjustment_ratio: *ratio,
                has_hyphen,
                is_last_line: is_last,
            });

            start_idx = break_idx + 1;
        }

        lines
    }
}
