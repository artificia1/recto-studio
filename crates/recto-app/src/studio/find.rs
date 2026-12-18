use super::*;
use recto_core::model::types::{StoryContent, StoryParagraph};
use regex::{Regex, RegexBuilder};

fn literal(query: &str, sensitive: bool) -> Result<Regex, String> {
    if query.is_empty() {
        return Err("Enter text to find.".into());
    }
    RegexBuilder::new(&regex::escape(query))
        .case_insensitive(!sensitive)
        .build()
        .map_err(|e| format!("Unable to search: {e}"))
}

// Apply all matches in one pass over each paragraph. Byte boundaries come
// from the original UTF-8 string, even when case folding changes its length.
// Keep the run that begins a match as its style donor and never replace a
// note number, generated cross-reference or index anchor.
fn replace_paragraph(
    p: &StoryParagraph,
    re: &Regex,
    replacement: &str,
) -> Option<(StoryParagraph, usize)> {
    let text: String = p.runs.iter().map(|r| r.text.as_str()).collect();
    let mut found = re.find_iter(&text).peekable();
    found.peek()?;
    let mut result = p.without_runs();
    let mut offset = 0;
    let mut count = 0;
    let mut skip_until = 0;
    let mut protected = Vec::new();
    for run in &p.runs {
        let end = offset + run.text.len();
        if run.note_id.is_some() || run.reference.is_some() || run.index_id.is_some() {
            protected.push(offset..end);
        }
        offset = end;
    }
    offset = 0;
    let mut protected = protected.into_iter().peekable();
    for run in &p.runs {
        let end = offset + run.text.len();
        let mut cursor = skip_until.max(offset).min(end);
        let mut new_text = String::new();
        while let Some(m) = found.next_if(|m| m.start() < end) {
            while protected.next_if(|r| r.end <= m.start()).is_some() {}
            if protected.peek().is_some_and(|r| r.start < m.end()) || m.as_str() == replacement {
                continue;
            }
            new_text.push_str(&text[cursor..m.start()]);
            new_text.push_str(replacement);
            skip_until = m.end();
            cursor = skip_until.min(end);
            count += 1;
        }
        new_text.push_str(&text[cursor..end]);
        if !new_text.is_empty() || run.text.is_empty() {
            result.runs.push(run.with_text(new_text));
        }
        offset = end;
    }
    if result.runs.is_empty() {
        result.runs.push(Default::default());
    }
    (count > 0).then_some((result, count))
}

#[derive(Default)]
pub(crate) struct Replacements {
    single: Vec<(usize, usize, StoryContent)>,
    linked: Vec<LinkedFrameUpdate>,
    count: usize,
    skipped: usize,
}

impl StudioSession {
    pub(crate) fn matching_frames(
        state: &ProjectState,
        query: &str,
        sensitive: bool,
    ) -> Result<Vec<(usize, String)>, String> {
        let re = literal(query, sensitive)?;
        let mut matches = Vec::new();
        for (si, spread) in state.spreads.iter().enumerate() {
            for element in &spread.elements {
                if let CanvasElement::Text(frame) = element {
                    if element_is_selectable(element, &state.layers) && re.is_match(&frame.text) {
                        matches.push((si, frame.id.clone()));
                    }
                }
            }
        }
        Ok(matches)
    }

    pub(crate) fn plan_replacements(
        state: &ProjectState,
        fonts: &FontManager,
        query: &str,
        replacement: &str,
        sensitive: bool,
    ) -> Result<Replacements, String> {
        if replacement.contains(['\n', '\r']) || query.contains(['\n', '\r']) {
            return Err("Search within one paragraph at a time.".into());
        }
        let re = literal(query, sensitive)?;
        let mut changes = Replacements::default();
        let mut index = HashMap::new();
        for (si, spread) in state.spreads.iter().enumerate() {
            for (ei, el) in spread.elements.iter().enumerate() {
                if let CanvasElement::Text(t) = el {
                    if index.insert(t.id.as_str(), (si, ei, t.as_ref())).is_some() {
                        return Err(
                            "Duplicate text frame IDs. No replacements were applied.".into()
                        );
                    }
                }
            }
        }
        for &(si, ei, head) in index.values().filter(|(_, _, f)| f.prev_frame_id.is_none()) {
            let plain;
            let source = if let Some(s) = head.story_content.as_ref().or(head.text_content.as_ref())
            {
                s
            } else {
                if !re.is_match(head.raw_story_text.as_deref().unwrap_or(&head.text)) {
                    continue;
                }
                plain = recto_core::references::content_of(head);
                &plain
            };
            let mut changed = None;
            let mut hits = 0;
            for (i, p) in source.paragraphs.iter().enumerate() {
                if let Some((paragraph, n)) = replace_paragraph(p, &re, replacement) {
                    let story = changed.get_or_insert_with(|| source.clone());
                    story.paragraphs[i] = paragraph;
                    hits += n;
                }
            }
            let Some(story) = changed else { continue };
            if !element_is_selectable(&state.spreads[si].elements[ei], &state.layers) {
                changes.skipped += 1;
                continue;
            }
            if head.next_frame_id.is_some() {
                // An imported thread may only have per-frame slices. Reflow
                // only when the head actually owns the complete story.
                let mut expected = 0;
                let mut current = head;
                let complete = loop {
                    let Some(end) = current.story_end else {
                        break false;
                    };
                    if current.story_start != Some(expected) || end < expected {
                        break false;
                    }
                    let Some(next) = current.next_frame_id.as_deref() else {
                        break head.story_content.is_some()
                            && end
                                == recto_layout::story_layout::StoryParagraphIndex::new(source)
                                    .len();
                    };
                    let Some(&(_, _, frame)) = index.get(next) else {
                        break false;
                    };
                    if frame.prev_frame_id.as_deref() != Some(current.id.as_str()) {
                        break false;
                    }
                    expected = end;
                    current = frame;
                };
                if !complete {
                    changes.skipped += 1;
                    continue;
                }
                let Ok(edit) =
                    Self::reflow_changed_story(state, fonts, &index, head, story, 0, &head.id)
                else {
                    changes.skipped += 1;
                    continue;
                };
                changes.linked.extend(edit.frames);
            } else {
                changes.single.push((si, ei, story));
            }
            changes.count += hits;
        }
        Ok(changes)
    }

    pub(crate) fn commit_replacements(&mut self, changes: Replacements) -> usize {
        let mut message = match changes.count {
            0 => "No editable matches changed.".to_owned(),
            1 => "Replaced 1 match.".to_owned(),
            n => format!("Replaced {n} matches."),
        };
        if changes.skipped > 0 {
            message.push_str(&format!(
                " Skipped {} locked or incomplete stories.",
                changes.skipped
            ));
        }
        if changes.count == 0 {
            self.status_message = message;
            return 0;
        }
        let mut touched = self.install_linked_frames(changes.linked);
        for (si, ei, story) in changes.single {
            let CanvasElement::Text(t) = &mut self.state.spreads[si].elements[ei] else {
                unreachable!()
            };
            t.text = story_text(&story);
            t.raw_story_text = Some(t.text.clone());
            t.story_content = Some(story.clone());
            t.text_content = Some(story);
            touched.push(si);
        }
        touched.sort_unstable();
        touched.dedup();
        self.record_document_change(message);
        self.refresh_changed_spreads_preflight(&touched);
        changes.count
    }

    pub fn find_and_replace(
        &mut self,
        query: &str,
        replacement: &str,
        case_sensitive: bool,
    ) -> usize {
        match Self::plan_replacements(&self.state, &self.fonts, query, replacement, case_sensitive)
        {
            Ok(changes) => self.commit_replacements(changes),
            Err(e) => {
                self.status_message = e;
                0
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use recto_core::model::types::StoryRun;

    #[test]
    fn search_handles_unicode_boundaries_and_preserves_styles_and_anchors() {
        let paragraph = StoryParagraph {
            id: Some("intro".into()),
            style_id: Some("style-h1".into()),
            runs: vec![
                StoryRun {
                    text: "İſ ab".into(),
                    bold: Some(true),
                    ..Default::default()
                },
                StoryRun {
                    text: "cd ABCD".into(),
                    italic: Some(true),
                    ..Default::default()
                },
                StoryRun {
                    text: "abcd".into(),
                    note_id: Some("note".into()),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let (p, n) = replace_paragraph(&paragraph, &literal("abcd", false).unwrap(), "$1").unwrap();
        assert_eq!(n, 2);
        assert_eq!(p.id, paragraph.id);
        assert_eq!(p.style_id, paragraph.style_id);
        assert_eq!(p.runs[0].text, "İſ $1");
        assert_eq!(p.runs[0].bold, Some(true));
        assert_eq!(p.runs[1].text, " $1");
        assert_eq!(p.runs[1].italic, Some(true));
        assert_eq!(p.runs[2], paragraph.runs[2]);
    }

    #[test]
    fn a_linked_story_is_reflowed_once_and_protected_as_a_unit() {
        let mut s = StudioSession::default();
        s.new_publication("Test", PagePreset::A4, false);
        let text = "The original phrase. ".repeat(45);
        let head = s.add_text_frame(20., 40., 75., 18., &text).unwrap();
        let tail = s.add_text_frame(110., 40., 75., 21., "").unwrap();
        s.link_empty_text_frame(&head, &tail).unwrap();
        s.set_frame_lock(&tail, crate::canvas::FrameLock::Full);
        assert_eq!(s.find_and_replace("original", "edited", false), 0);
        assert!(s.status_message.contains("Skipped 1"));
        s.set_frame_lock(&tail, crate::canvas::FrameLock::Unlocked);
        let before = s.state.clone();
        assert_eq!(s.find_and_replace("original", "edited", false), 45);
        let expected = text.replace("original", "edited");
        let Some(CanvasElement::Text(first)) = s.active_frame(&head) else {
            panic!()
        };
        let Some(CanvasElement::Text(last)) = s.active_frame(&tail) else {
            panic!()
        };
        assert_eq!(first.raw_story_text.as_deref(), Some(expected.as_str()));
        assert_eq!(first.story_end, last.story_start);
        assert_eq!(last.story_end, Some(expected.chars().count()));
        let after = s.state.clone();
        assert!(s.undo());
        assert_eq!(s.state.spreads, before.spreads);
        assert!(s.redo());
        assert_eq!(s.state.spreads, after.spreads);
        let CanvasElement::Text(last) = &mut s.state.spreads[0].elements[1] else {
            panic!()
        };
        last.story_end = Some(9999);
        assert_eq!(s.find_and_replace("edited", "oops", false), 0);
    }

    #[test]
    fn replace_all_is_one_undo_and_a_miss_keeps_shared_spreads() {
        let mut s = StudioSession::default();
        s.new_publication("Test", PagePreset::A4, false);
        s.add_text_frame(20., 30., 100., 20., "İ hello hello")
            .unwrap();
        s.add_page();
        s.add_text_frame(20., 30., 100., 20., "HELLO").unwrap();
        let before = s.state.clone();
        let revision = s.document_revision();
        assert_eq!(s.find_and_replace("missing", "gone", false), 0);
        assert_eq!(revision, s.document_revision());
        assert!(std::ptr::eq(
            s.state.spreads[0].elements.as_ptr(),
            before.spreads[0].elements.as_ptr()
        ));
        assert_eq!(s.find_and_replace("hello", "world", false), 3);
        assert!(s.undo());
        assert_eq!(s.state.spreads, before.spreads);
    }
}
