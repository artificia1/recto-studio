use std::collections::HashMap;
use std::sync::OnceLock;

use recto_core::layout::hyphenation::{hyphenate_word, HyphenationTrie};
use recto_core::model::types::StoryRun;
use unicode_linebreak::{linebreaks, BreakOpportunity};
use unicode_segmentation::UnicodeSegmentation;

// Conservative horizontal subset of JLREQ line-start and line-end prohibitions.
const CJK_NO_START: &str = "、。，．・：；？！‼⁇⁈⁉）〕］｝〉》」』】〙〗〟’”｠»ぁぃぅぇぉっゃゅょゎゕゖァィゥェォッャュョヮヵヶー々〻ゝゞヽヾ";
const CJK_NO_END: &str = "（〔［｛〈《「『【〘〖〝‘“｟«";

const DE_PATTERNS: &[&str] = &[
    ".au4", ".be3r", ".de4s", ".er3", ".ge3", ".un3", ".ver3", ".vor3", ".zu3", "ab1", "an1",
    "auf1", "aus1", "be1", "bei1", "bi1", "da1", "dar1", "de2s", "ei1", "ein1", "en2t", "er1",
    "es2t", "ge1", "he1", "hi1", "in1", "is2t", "ka1", "ke1", "ko1", "la1", "le1", "li1", "lo1",
    "ma1", "me1", "mi1", "na1", "ne1", "ni1", "ob1", "pa1", "pe1", "pro1", "ra1", "re1", "ri1",
    "ro1", "sa1", "sc1h", "se1", "si1", "so1", "sp1", "st1", "ta1", "te1", "ti1", "to1", "tr1",
    "um1", "un1", "ur1", "ve1", "ver1", "vo1", "wa1", "we1", "wi1", "wo1", "ze1", "zu1", "1b",
    "1c", "1d", "1f", "1g", "1h", "1j", "1k", "1l", "1m", "1n", "1p", "1q", "1r", "1s", "1t", "1v",
    "1w", "1x", "1z", "2b.", "2c.", "2ch.", "2ck.", "2d.", "2f.", "2g.", "2h.", "2k.", "2l.",
    "2m.", "2n.", "2p.", "2r.", "2s.", "2ss.", "2st.", "2t.", "2z.", "c2k", "c2h", "p2f", "p2h",
    "s2c", "s2p", "s2t", "t2z", "3chen", "3heit", "3keit", "3lich", "3schaft", "3ung.", "3ungs",
];

const FR_PATTERNS: &[&str] = &[
    ".ac1", ".ap1", ".co1", ".de1", ".en1", ".ex1", ".in1", ".pr1", ".re1", "1b", "1c", "1d", "1f",
    "1g", "1h", "1j", "1k", "1l", "1m", "1n", "1p", "1q", "1r", "1s", "1t", "1v", "1w", "1x", "1z",
    "2bl", "2br", "2ch", "2cl", "2cr", "2dr", "2fl", "2fr", "2gl", "2gn", "2gr", "2ph", "2pl",
    "2pr", "2qu", "2th", "2tr", "2vr", "2b.", "2c.", "2d.", "2e.", "2f.", "2g.", "2l.", "2m.",
    "2n.", "2p.", "2r.", "2s.", "2t.", "2x.", "2z.", "3tion", "3ment", "3ence", "3ance", "3able",
    "3ible", "3ique", "3iste",
];

/// Russian hyphenation patterns and exceptions: `hyph-ru.tex` from the hyph-utf8 package,
/// Copyright (C) 1999-2003 Alexander I. Lebedev, LaTeX Project Public License 1.2 or later.
/// The file is included unmodified (see `data/hyphenation/`).
const RU_TEX: &str = include_str!("../data/hyphenation/hyph-ru.tex");

struct TexHyphenator {
    trie: HyphenationTrie,
    /// Words with their own break points, from `\hyphenation{}`; they win over the patterns.
    exceptions: HashMap<String, Vec<usize>>,
}

/// Body of a `\name{ ... }` block of a TeX hyphenation file, without its comment lines.
fn tex_block<'a>(tex: &'a str, name: &str) -> Vec<&'a str> {
    let Some(start) = tex.find(&format!("\\{name}{{")) else {
        return Vec::new();
    };
    let body = &tex[start + name.len() + 2..];
    let end = body.find('}').unwrap_or(body.len());
    body[..end]
        .lines()
        .filter(|line| !line.trim_start().starts_with('%'))
        .flat_map(str::split_whitespace)
        .collect()
}

impl TexHyphenator {
    fn from_tex(tex: &'static str) -> Self {
        let patterns = tex_block(tex, "patterns");
        let exceptions = tex_block(tex, "hyphenation")
            .into_iter()
            .map(|entry| {
                let mut word = String::new();
                let mut breaks = Vec::new();
                for ch in entry.chars() {
                    if ch == '-' {
                        breaks.push(word.chars().count());
                    } else {
                        word.push(ch);
                    }
                }
                (word, breaks)
            })
            .collect();
        TexHyphenator {
            trie: HyphenationTrie::complete(&patterns),
            exceptions,
        }
    }

    fn hyphenate(&self, word: &str) -> Vec<String> {
        let Some(breaks) = self.exceptions.get(&word.to_lowercase()) else {
            return self.trie.hyphenate(word);
        };
        let chars: Vec<char> = word.chars().collect();
        let mut parts = Vec::new();
        let mut start = 0;
        for &at in breaks.iter().chain(std::iter::once(&chars.len())) {
            if at > start && at <= chars.len() {
                parts.push(chars[start..at].iter().collect());
                start = at;
            }
        }
        parts
    }
}

fn is_cjk_char(c: char) -> bool {
    matches!(
        c as u32,
        0x3040..=0x309F
            | 0x30A0..=0x30FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xAC00..=0xD7AF
            | 0xF900..=0xFAFF
            | 0x20000..=0x2A6DF
    )
}

pub fn graphemes(text: &str) -> Vec<String> {
    text.graphemes(true).map(str::to_string).collect()
}

pub(crate) fn nonbreaking(ch: char) -> bool {
    matches!(ch, '\u{00a0}' | '\u{202f}' | '\u{2007}')
}

pub fn cjk_groups(text: &str) -> Vec<String> {
    let chars = graphemes(text);
    let mut groups: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut previous = String::new();
    let mut previous_non_space = String::new();

    for ch_str in chars {
        let ch = ch_str.chars().next().unwrap_or('\0');
        let prev_ch = previous.chars().next().unwrap_or('\0');
        let prev_ns = previous_non_space.chars().next().unwrap_or('\0');

        let western_word = !previous.is_empty()
            && !is_cjk_char(prev_ch)
            && !is_cjk_char(ch)
            && prev_ch.is_alphanumeric()
            && ch.is_alphanumeric();
        let prev_is_ws = !previous.is_empty() && previous.chars().all(char::is_whitespace);
        let ch_is_ws = ch_str.chars().all(char::is_whitespace);

        let join = !current.is_empty()
            && ch != '\n'
            && prev_ch != '\n'
            && (nonbreaking(ch)
                || nonbreaking(prev_ch)
                || CJK_NO_START.contains(ch)
                || CJK_NO_END.contains(prev_ch)
                || (CJK_NO_END.contains(prev_ns) && prev_is_ws)
                || western_word);

        let cur_is_ws = !current.is_empty() && current.chars().all(char::is_whitespace);
        if CJK_NO_START.contains(ch)
            && cur_is_ws
            && !current.contains('\n')
            && !groups.is_empty()
            && groups.last().is_some_and(|g| g != "\n")
        {
            let prev_group = groups.pop().unwrap_or_default();
            current = format!("{prev_group}{current}");
        }

        if !join && !current.is_empty() {
            groups.push(std::mem::take(&mut current));
        }
        current.push_str(&ch_str);
        previous = ch_str.clone();
        if !ch_is_ws || ch == '\n' {
            previous_non_space = ch_str;
        }
    }

    if !current.is_empty() {
        groups.push(current);
    }
    groups
}

#[derive(Debug, Clone)]
pub struct CjkRunToken {
    pub run: StoryRun,
    pub text: String,
    pub group_width: Option<f64>,
}

pub fn cjk_run_tokens<F>(runs: &[StoryRun], mut measure: F) -> Vec<CjkRunToken>
where
    F: FnMut(&str, &StoryRun) -> f64,
{
    cjk_run_slices(runs, &mut measure)
        .into_iter()
        .map(|(run, text, group_width)| CjkRunToken {
            run: run.clone(),
            text: text.to_owned(),
            group_width,
        })
        .collect()
}

// Composition borrows the run and its text. Cloning a run for each glyph
// would copy the entire paragraph-sized string once per token.
pub(crate) fn cjk_run_slices<F>(
    runs: &[StoryRun],
    mut measure: F,
) -> Vec<(&StoryRun, &str, Option<f64>)>
where
    F: FnMut(&str, &StoryRun) -> f64,
{
    let joined: String = runs.iter().map(|r| r.text.as_str()).collect();
    let groups = cjk_groups(&joined);
    let mut tokens = Vec::new();
    let mut run_idx = 0usize;
    let mut run_offset = 0usize;

    for group in groups {
        let mut remaining = group.len();
        let start_idx = tokens.len();
        let mut group_width = 0.0_f64;

        while remaining > 0 && run_idx < runs.len() {
            let run = &runs[run_idx];
            let avail = run.text.len() - run_offset;
            let take = remaining.min(avail);
            if take > 0 {
                let slice = &run.text[run_offset..run_offset + take];
                group_width += measure(slice, run);
                tokens.push((run, slice, None));
            }
            remaining -= take;
            run_offset += take;
            if run_offset == run.text.len() {
                run_idx += 1;
                run_offset = 0;
            }
        }
        if tokens.len() > start_idx {
            tokens[start_idx].2 = Some(group_width);
        }
    }
    tokens
}

pub fn unicode_line_break_offsets(text: &str) -> Vec<(usize, bool)> {
    linebreaks(text)
        .map(|(idx, opp)| (idx, opp == BreakOpportunity::Mandatory))
        .collect()
}

pub fn hyphenate_language(word: &str, language: Option<&str>) -> Vec<String> {
    if word.is_empty() || !word.chars().all(char::is_alphabetic) {
        return vec![word.to_string()];
    }
    static GERMAN: OnceLock<HyphenationTrie> = OnceLock::new();
    static FRENCH: OnceLock<HyphenationTrie> = OnceLock::new();
    static RUSSIAN: OnceLock<TexHyphenator> = OnceLock::new();
    let primary = language.unwrap_or("en").split('-').next().unwrap_or("en");
    let primary = if primary.eq_ignore_ascii_case("en") {
        "en"
    } else if primary.eq_ignore_ascii_case("de") {
        "de"
    } else if primary.eq_ignore_ascii_case("fr") {
        "fr"
    } else if primary.eq_ignore_ascii_case("ru") {
        "ru"
    } else {
        ""
    };

    match primary {
        "en" => hyphenate_word(word, "en-US"),
        "de" => GERMAN
            .get_or_init(|| HyphenationTrie::new(DE_PATTERNS))
            .hyphenate(word),
        "fr" => FRENCH
            .get_or_init(|| HyphenationTrie::new(FR_PATTERNS))
            .hyphenate(word),
        "ru" => RUSSIAN
            .get_or_init(|| TexHyphenator::from_tex(RU_TEX))
            .hyphenate(word),
        _ => vec![word.to_string()],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cjk_group_borrows_styled_utf8_slices_across_run_boundaries() {
        let runs = [
            StoryRun {
                text: "「猫".into(),
                ..Default::default()
            },
            StoryRun {
                text: "」魚".into(),
                bold: Some(true),
                ..Default::default()
            },
        ];
        let tokens = cjk_run_slices(&runs, |text, _| text.chars().count() as f64);
        assert_eq!(
            tokens
                .iter()
                .map(|(_, text, width)| (*text, *width))
                .collect::<Vec<_>>(),
            [("「猫", Some(3.0)), ("」", None), ("魚", Some(1.0))]
        );
        assert!(std::ptr::eq(tokens[0].0, &runs[0]));
        assert!(std::ptr::eq(tokens[1].0, &runs[1]));
        assert_eq!(tokens[1].1.as_ptr(), runs[1].text.as_ptr());
    }

    #[test]
    fn hyphenates_multiple_languages_and_cjk_jlreq() {
        let en = hyphenate_language("hyphenation", Some("en-US"));
        assert!(en.len() > 1, "expected English syllables, got {en:?}");
        assert!(hyphenate_language("publishing", Some("en-US")).len() > 1);

        let de = hyphenate_language("drucksache", Some("de"));
        assert!(de.len() > 1, "expected German syllables, got {de:?}");

        let fr = hyphenate_language("composition", Some("fr"));
        assert!(fr.len() > 1, "expected French syllables, got {fr:?}");

        let cjk = cjk_groups("日本語「テスト」です。");
        assert!(cjk.iter().any(|g| g.contains("「テ")));
        assert!(cjk.iter().any(|g| g.contains("。")));
    }

    #[test]
    fn hyphenates_russian_with_the_hyph_utf8_patterns() {
        let ru = |word: &str| hyphenate_language(word, Some("ru")).join("-");
        // Expected values were checked against an independent Liang implementation of the file.
        assert_eq!(ru("Название"), "На-зва-ние");
        assert_eq!(ru("Волшебство"), "Вол-шеб-ство");
        assert_eq!(ru("Сторожила"), "Сто-ро-жи-ла");
        // Short words stay whole.
        assert_eq!(ru("Беда"), "Беда");
        // The tag may carry a region, and any case.
        assert_eq!(
            ru("Название"),
            hyphenate_language("Название", Some("RU-ru")).join("-")
        );
    }

    #[test]
    fn russian_exceptions_win_over_the_patterns() {
        // `\hyphenation{ас-бест}`: the file's own break points.
        assert_eq!(
            hyphenate_language("асбест", Some("ru")).join("-"),
            "ас-бест"
        );
        // A word listed without a hyphen is never broken.
        assert_eq!(hyphenate_language("бездн", Some("ru")).join("-"), "бездн");
    }

    #[test]
    fn patterns_of_a_single_letter_apply() {
        // "1г" and "1ш" are patterns of one letter: a break may go before "г" and "ш".
        assert_eq!(hyphenate_language("Когда", Some("ru")).join("-"), "Ко-гда");
        assert_eq!(
            hyphenate_language("Дальше", Some("ru")).join("-"),
            "Даль-ше"
        );
    }
}
