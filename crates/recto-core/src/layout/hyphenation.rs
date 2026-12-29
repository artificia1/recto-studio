use std::collections::HashMap;
use std::sync::OnceLock;

const EN_PATTERNS: &[&str] = &[
    "al1l", "am2a", "an2a", "an3te", "ar1a", "as2s", "at2a", "ba3b", "ba4bl", "be1c", "be1g",
    "be1t", "bi1b", "bi2bl", "bl2u", "bu4bl", "ca2b", "ca4bl", "ch3i", "ci2a", "ci3e", "co3i",
    "da3b", "de1c", "de3cl", "de1g", "de1m", "de1p", "de1r", "di1c", "di1g", "di1p", "di1s",
    "du4bl", "ed2i", "el3e", "em1b", "em1m", "en3a", "en3c", "en3g", "en3t", "ep3i", "er3a",
    "es3t", "ex1c", "ex1p", "fa3b", "fi3b", "fo4bl", "ga3b", "ge3n", "gr2a", "ha3b", "he3a",
    "ho3b", "hy3ph", "he2n", "ic3a", "id3e", "im3p", "in3c", "in3d", "in3g", "in3s", "in3t",
    "ir3a", "is3m", "is3t", "it3e", "ju3b", "la3b", "le3a", "le4bl", "li3a", "li3e", "lo3b",
    "lu3b", "ma3b", "me3a", "mi3b", "mo3b", "mu3b", "na3b", "ne3a", "ni3b", "no3b", "nu3b", "ob3l",
    "oc3u", "op1p", "or3a", "pa3b", "pe3a", "ph3o", "pi3b", "pl2a", "po3b", "pr2a", "pu3b", "qu2a",
    "ra3b", "re1a", "re1c", "re1d", "re1g", "re1p", "re1s", "re1v", "ro3b", "ru3b", "sa3b", "sc2h",
    "se3a", "si3a", "so3b", "st2a", "su3b", "ta3b", "te3a", "ti3a", "ti3e", "ti3o", "to3b", "tr2a",
    "tu3b", "un1a", "un1d", "un1e", "un1i", "un1o", "un1u", "va3b", "ve3a", "vi3b", "vo3b", "vu3b",
    "wa3b", "we3a", "wi3b", "wo3b", "wu3b", "ya3b", "ye3a", "yi3b", "yo3b", "yu3b", "za3b", "ze3a",
    "zi3b", "zo3b", "zu3b", "4tion", "3sion", "2ment", "2ance", "2ence", "2able", "2ible", "2ular",
    "2less", "2ness", "2ward", "2wise", "2like", "2fold", "2ship", "2hood", "2some", "2most",
    "2full", "2ish", "3ing", "2ling", "2er", "2est", "2ism", "2ist", "2ity", "2ive", "2ous", "2al",
    "2ial", "pub1l", "1ish", "ish1ing",
];

pub struct HyphenationTrie {
    patterns: HashMap<String, Vec<u8>>,
    max_pattern_chars: usize,
    min_pattern_chars: usize,
}

impl HyphenationTrie {
    /// Patterns of at least two letters apply. This is how the built-in English, German and
    /// French lists have always been read; their one-letter entries are ignored.
    pub fn new(patterns: &[&str]) -> Self {
        Self::with_min_pattern_chars(patterns, 2)
    }

    /// Every pattern applies, one-letter ones included (`1г` allows a break before "г"), as in
    /// a TeX pattern file such as `hyph-ru.tex`.
    pub fn complete(patterns: &[&str]) -> Self {
        Self::with_min_pattern_chars(patterns, 1)
    }

    fn with_min_pattern_chars(patterns: &[&str], min_pattern_chars: usize) -> Self {
        let mut map = HashMap::new();
        for &raw in patterns {
            let mut clean = String::new();
            let mut points = Vec::new();
            let mut cur_point = 0u8;

            for ch in raw.chars() {
                if ch.is_ascii_digit() {
                    cur_point = ch.to_digit(10).unwrap() as u8;
                } else {
                    points.push(cur_point);
                    cur_point = 0;
                    clean.push(ch);
                }
            }
            points.push(cur_point);
            map.insert(clean, points);
        }
        let max_pattern_chars = map
            .keys()
            .map(|pattern| pattern.chars().count())
            .max()
            .unwrap_or(0);
        HyphenationTrie {
            patterns: map,
            max_pattern_chars,
            min_pattern_chars,
        }
    }

    pub fn hyphenate(&self, word: &str) -> Vec<String> {
        if word.len() < 5 {
            return vec![word.to_string()];
        }

        let original_chars: Vec<char> = word.chars().collect();
        let word_len = original_chars.len();
        if word_len < 5 {
            return vec![word.to_owned()];
        }
        let lower = word.to_lowercase();
        // A lowercase expansion changes pattern offsets relative to the source.
        if lower.chars().count() != word_len {
            return vec![word.to_owned()];
        }
        let padded = format!(".{lower}.");
        let boundaries: Vec<usize> = padded
            .char_indices()
            .map(|(offset, _)| offset)
            .chain(std::iter::once(padded.len()))
            .collect();
        let n = boundaries.len() - 1;
        let mut levels = vec![0u8; n + 1];

        for index in 0..n {
            for length in self.min_pattern_chars..=self.max_pattern_chars.min(n - index) {
                let pattern = &padded[boundaries[index]..boundaries[index + length]];
                if let Some(points) = self.patterns.get(pattern) {
                    for (level, &point) in levels[index..].iter_mut().zip(points) {
                        *level = (*level).max(point);
                    }
                }
            }
        }

        let mut syllables = Vec::new();
        let mut start = 0;
        for i in 1..word_len {
            // Must have at least 2 chars on either side
            if i >= 2 && (word_len - i) >= 2 {
                let lvl = levels[i + 1];
                if lvl % 2 == 1 {
                    let part: String = original_chars[start..i].iter().collect();
                    syllables.push(part);
                    start = i;
                }
            }
        }

        let remaining: String = original_chars[start..].iter().collect();
        syllables.push(remaining);

        if syllables.is_empty() {
            vec![word.to_string()]
        } else {
            syllables
        }
    }
}

pub fn hyphenate_word(word: &str, _language: &str) -> Vec<String> {
    static ENGLISH: OnceLock<HyphenationTrie> = OnceLock::new();
    ENGLISH
        .get_or_init(|| HyphenationTrie::new(EN_PATTERNS))
        .hyphenate(word)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_patterns_on_character_boundaries() {
        let patterns = HyphenationTrie::new(&["é1c"]);
        assert_eq!(patterns.hyphenate("décafé"), ["dé", "café"]);
        assert_eq!(patterns.hyphenate("İstanbul").concat(), "İstanbul");
        assert_eq!(hyphenate_word("rédaction", "en").concat(), "rédaction");
    }

    #[test]
    fn test_hyphenate_english() {
        let syllables = hyphenate_word("hyphenation", "en-US");
        assert!(syllables.len() > 1);
        assert_eq!(syllables.concat(), "hyphenation");

        let pub_syl = hyphenate_word("publishing", "en-US");
        assert!(pub_syl.len() > 1);
        assert_eq!(pub_syl.concat(), "publishing");
    }
}
