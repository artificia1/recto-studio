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

type Frame = (usize, usize);
type FrameIndex<'a> = HashMap<&'a str, (usize, usize, &'a TextElement)>;

fn frame_index(state: &ProjectState) -> Result<FrameIndex<'_>, String> {
    let mut index = HashMap::new();
    for (si, spread) in state.spreads.iter().enumerate() {
        for (ei, el) in spread.elements.iter().enumerate() {
            if let CanvasElement::Text(t) = el {
                if index.insert(t.id.as_str(), (si, ei, t.as_ref())).is_some() {
                    return Err("Duplicate text frame IDs. No replacements were applied.".into());
                }
            }
        }
    }
    Ok(index)
}

fn source(frame: &TextElement) -> std::borrow::Cow<'_, StoryContent> {
    match frame.story_content.as_ref().or(frame.text_content.as_ref()) {
        Some(story) => std::borrow::Cow::Borrowed(story),
        None => std::borrow::Cow::Owned(recto_core::references::content_of(frame)),
    }
}

fn text_frame(state: &ProjectState, (si, ei): Frame) -> &TextElement {
    let CanvasElement::Text(frame) = &state.spreads[si].elements[ei] else {
        unreachable!("search is bound to one document revision")
    };
    frame
}

fn paragraph_text(p: &StoryParagraph) -> String {
    p.runs.iter().map(|r| r.text.as_str()).collect()
}

// Frame ranges use character offsets. Regex matches and edits use byte offsets
// in the original paragraph, even when Unicode case folding changes length.
struct Hit {
    head: Frame,
    paragraph: usize,
    bytes: std::ops::Range<usize>,
    frames: std::ops::Range<usize>,
    chars: std::ops::Range<usize>,
}

#[derive(Default)]
pub(crate) struct SearchResults {
    hits: Vec<Hit>,
    // Shared across all occurrences, in link order.
    frames: Vec<(Frame, std::ops::Range<usize>)>,
    pub(crate) skipped: Vec<String>,
}

#[derive(Default)]
pub(crate) struct Replacements {
    single: Vec<(usize, usize, StoryContent)>,
    linked: Vec<LinkedFrameUpdate>,
    composed_head: Option<String>,
    count: usize,
    skipped: usize,
}

fn thread(
    state: &ProjectState,
    index: &FrameIndex<'_>,
    head: &TextElement,
    story: &StoryContent,
) -> Result<Vec<(usize, Frame)>, String> {
    let mut current = head;
    let mut expected = 0;
    let mut frames = Vec::new();
    let linked = head.next_frame_id.is_some();
    loop {
        let (si, ei, _) = index[current.id.as_str()];
        if !element_is_selectable(&state.spreads[si].elements[ei], &state.layers) {
            return Err(format!("{} is locked or hidden", current.id));
        }
        if !linked {
            return Ok(vec![(usize::MAX, (si, ei))]);
        }
        let Some(end) = current.story_end else {
            return Err("incomplete story ranges".into());
        };
        if current.story_start != Some(expected) || end < expected {
            return Err("inconsistent story ranges".into());
        }
        frames.push((end, (si, ei)));
        let Some(next) = current.next_frame_id.as_deref() else {
            if head.story_content.is_none()
                || end != recto_layout::story_layout::StoryParagraphIndex::new(story).len()
            {
                return Err("incomplete story".into());
            }
            return Ok(frames);
        };
        let Some(&(_, _, frame)) = index.get(next) else {
            return Err("missing linked frame".into());
        };
        if frame.prev_frame_id.as_deref() != Some(current.id.as_str()) {
            return Err("inconsistent frame links".into());
        }
        expected = end;
        current = frame;
    }
}

pub(crate) type Resume = (Frame, usize, usize);

impl SearchResults {
    pub(crate) fn after_change(&self, n: usize, replacement: &str) -> Resume {
        let hit = &self.hits[n];
        (hit.head, hit.paragraph, hit.bytes.start + replacement.len())
    }

    pub(crate) fn resume(&self, cursor: Resume) -> usize {
        self.hits
            .partition_point(|h| (h.head, h.paragraph, h.bytes.start) < cursor)
            % self.len().max(1)
    }

    pub(crate) fn scan(state: &ProjectState, query: &str, sensitive: bool) -> Result<Self, String> {
        if query.contains(['\n', '\r']) {
            return Err("Search within one paragraph at a time.".into());
        }
        let re = literal(query, sensitive)?;
        let index = frame_index(state)?;
        let mut results = Self::default();
        // Always follow document order, never the randomized frame index order.
        for (si, spread) in state.spreads.iter().enumerate() {
            for (ei, el) in spread.elements.iter().enumerate() {
                let CanvasElement::Text(head) = el else {
                    continue;
                };
                if let Some(prev) = head.prev_frame_id.as_deref() {
                    if index.get(prev).is_none_or(|(_, _, frame)| {
                        frame.next_frame_id.as_deref() != Some(head.id.as_str())
                    }) && re.is_match(&head.text)
                    {
                        results.skipped.push(format!(
                            "Spread {} · {} · missing or inconsistent previous frame",
                            si + 1,
                            head.id
                        ));
                    }
                    continue;
                }
                let story = source(head);
                let frames = match thread(state, &index, head, &story) {
                    Ok(frames) => frames,
                    Err(reason) => {
                        if story
                            .paragraphs
                            .iter()
                            .any(|p| re.is_match(&paragraph_text(p)))
                        {
                            results.skipped.push(format!(
                                "Spread {} · {} · {reason}",
                                si + 1,
                                head.id
                            ));
                        }
                        continue;
                    }
                };
                let first_frame = results.frames.len();
                let mut start = 0;
                for &(end, frame) in &frames {
                    results.frames.push((frame, start..end));
                    start = end;
                }
                let mut protected_count = 0;
                let mut offset = 0;
                for (paragraph, p) in story.paragraphs.iter().enumerate() {
                    let text = paragraph_text(p);
                    let mut byte = 0;
                    let mut anchors = p
                        .runs
                        .iter()
                        .filter_map(|run| {
                            let start = byte;
                            byte += run.text.len();
                            (run.note_id.is_some()
                                || run.reference.is_some()
                                || run.index_id.is_some())
                            .then_some(start..byte)
                        })
                        .peekable();
                    let mut last = 0;
                    for m in re.find_iter(&text) {
                        while anchors.next_if(|r| r.end <= m.start()).is_some() {}
                        if anchors.peek().is_some_and(|r| r.start < m.end()) {
                            protected_count += 1;
                            continue;
                        }
                        offset += text[last..m.start()].chars().count();
                        last = m.start();
                        let slot = frames.partition_point(|(end, _)| *end <= offset);
                        let end = offset + m.as_str().chars().count();
                        let last = frames.partition_point(|(limit, _)| *limit < end);
                        results.hits.push(Hit {
                            head: (si, ei),
                            paragraph,
                            bytes: m.range(),
                            frames: first_frame + slot..first_frame + last + 1,
                            chars: offset..end,
                        });
                    }
                    offset += text[last..].chars().count() + 1;
                }
                if protected_count > 0 {
                    results.skipped.push(format!("Spread {} · {} · {protected_count} protected by notes, references or index entries",si+1,head.id));
                }
            }
        }
        Ok(results)
    }

    /// Intersect once per visible continuation. Offsets are local to the
    /// composition painted in that frame, including at paragraph boundaries.
    pub(crate) fn spans(
        &self,
        n: usize,
    ) -> impl Iterator<Item = (Frame, std::ops::Range<usize>)> + '_ {
        self.hits.get(n).into_iter().flat_map(|hit| {
            self.frames[hit.frames.clone()]
                .iter()
                .filter_map(move |(frame, range)| {
                    let start = hit.chars.start.max(range.start);
                    let end = hit.chars.end.min(range.end);
                    (start < end).then(|| (*frame, start - range.start..end - range.start))
                })
        })
    }

    pub(crate) fn len(&self) -> usize {
        self.hits.len()
    }

    pub(crate) fn first_on_or_after(&self, spread: usize) -> usize {
        self.hits
            .iter()
            .position(|h| {
                let ((si, _), _) = &self.frames[h.frames.start];
                *si >= spread
            })
            .unwrap_or(0)
    }

    // Only allocate context for the selected occurrence. A book can contain
    // tens of thousands of hits for a common word.
    pub(crate) fn preview(&self, state: &ProjectState, n: usize) -> (usize, String, [String; 3]) {
        let hit = &self.hits[n];
        let (location, _) = &self.frames[hit.frames.start];
        let frame = text_frame(state, *location);
        let story = source(text_frame(state, hit.head));
        let text = paragraph_text(&story.paragraphs[hit.paragraph]);
        let before = &text[..hit.bytes.start];
        let after = &text[hit.bytes.end..];
        let begin = before.char_indices().rev().nth(39).map_or(0, |(i, _)| i);
        let end = after.char_indices().nth(40).map_or(after.len(), |(i, _)| i);
        (
            location.0,
            frame.id.clone(),
            [
                format!("{}{}", if begin > 0 { "…" } else { "" }, &before[begin..]),
                text[hit.bytes.clone()].to_owned(),
                format!(
                    "{}{}",
                    &after[..end],
                    if end < after.len() { "…" } else { "" }
                ),
            ],
        )
    }

    pub(crate) fn plan(
        &self,
        state: &ProjectState,
        fonts: &FontManager,
        replacement: &str,
        only: Option<usize>,
        validated_head: Option<&str>,
    ) -> Result<Replacements, String> {
        if replacement.contains(['\n', '\r']) {
            return Err("Change within one paragraph at a time.".into());
        }
        let hits = match only {
            Some(n) => std::slice::from_ref(self.hits.get(n).ok_or("Select a match first.")?),
            None => &self.hits[..],
        };
        let mut changes = Replacements {
            skipped: if only.is_some() {
                0
            } else {
                self.skipped.len()
            },
            ..Default::default()
        };
        let index = hits
            .iter()
            .any(|hit| text_frame(state, hit.head).next_frame_id.is_some())
            .then(|| frame_index(state))
            .transpose()?;
        for group in hits.chunk_by(|a, b| a.head == b.head) {
            let (si, ei) = group[0].head;
            let head = text_frame(state, (si, ei));
            let mut story = source(head);
            let mut count = 0;
            for matches in group.chunk_by(|a, b| a.paragraph == b.paragraph) {
                let i = matches[0].paragraph;
                if let Some((paragraph, n)) =
                    replace_paragraph(&story.paragraphs[i], matches, replacement)
                {
                    story.to_mut().paragraphs[i] = paragraph;
                    count += n;
                }
            }
            if count == 0 {
                continue;
            }
            if head.next_frame_id.is_some() {
                let previous = head
                    .story_content
                    .as_ref()
                    .filter(|_| validated_head == Some(head.id.as_str()))
                    .map(recto_layout::story_layout::StoryParagraphIndex::new);
                let edit = StudioSession::reflow_changed_story(
                    state,
                    fonts,
                    index.as_ref().expect("linked story index"),
                    head,
                    story.into_owned(),
                    previous.as_ref(),
                    &head.id,
                )?;
                changes.composed_head = Some(edit.head_id);
                changes.linked.extend(edit.frames);
            } else {
                changes.single.push((si, ei, story.into_owned()));
            }
            changes.count += count;
        }
        Ok(changes)
    }
}

// Walk the original runs once. A replacement inherits the style of its
// first character, even when the selected phrase spans several runs.
fn replace_paragraph(
    p: &StoryParagraph,
    matches: &[Hit],
    replacement: &str,
) -> Option<(StoryParagraph, usize)> {
    let text = paragraph_text(p);
    let mut found = matches
        .iter()
        .map(|h| &h.bytes)
        .filter(|r| &text[(*r).clone()] != replacement)
        .peekable();
    found.peek()?;
    let mut result = p.without_runs();
    let mut offset = 0;
    let mut count = 0;
    let mut skip_until = 0;
    for run in &p.runs {
        let end = offset + run.text.len();
        let mut cursor = skip_until.max(offset).min(end);
        let mut new_text = String::new();
        while let Some(m) = found.next_if(|m| m.start < end) {
            new_text.push_str(&text[cursor..m.start]);
            new_text.push_str(replacement);
            skip_until = m.end;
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
    Some((result, count))
}

impl StudioSession {
    pub(crate) fn commit_replacements(&mut self, changes: Replacements) -> usize {
        let mut message = match changes.count {
            0 => "No editable matches changed.".to_owned(),
            1 => "Replaced 1 match.".to_owned(),
            n => format!("Replaced {n} matches."),
        };
        if changes.skipped > 0 {
            message.push_str(&format!(
                " Skipped {} locked, incomplete or protected entries.",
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
        if let Some(head) = changes.composed_head {
            self.linked_reflow_stamp = Some((self.canvas_revision, self.fonts.generation(), head));
        }
        self.refresh_changed_spreads_preflight(&touched);
        changes.count
    }

    pub fn find_and_replace(
        &mut self,
        query: &str,
        replacement: &str,
        case_sensitive: bool,
    ) -> usize {
        match SearchResults::scan(&self.state, query, case_sensitive).and_then(|hits| {
            hits.plan(
                &self.state,
                &self.fonts,
                replacement,
                None,
                self.validated_linked_head(),
            )
        }) {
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
        let mut session = StudioSession::default();
        session.new_publication("Test", PagePreset::A4, false);
        session.add_text_frame(10., 10., 80., 60., "").unwrap();
        let CanvasElement::Text(t) = &mut session.state.spreads[0].elements[0] else {
            panic!()
        };
        t.story_content.as_mut().unwrap().paragraphs[0] = paragraph.clone();
        let hits = SearchResults::scan(&session.state, "abcd", false).unwrap();
        assert_eq!(hits.skipped.len(), 1);
        let (p, n) = replace_paragraph(&paragraph, &hits.hits, "$1").unwrap();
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
    fn a_match_across_a_frame_break_survives_reflow_and_reopening() {
        let tmp = tempfile::tempdir().unwrap();
        let mut s = StudioSession::new(Some(tmp.path().join("recovery")));
        s.new_publication("Thread", PagePreset::A4, false);
        let text = format!(
            "İ intro. {}",
            (0..55).map(|n| format!("word{n:02} ")).collect::<String>()
        );
        let head = s.add_text_frame(20., 30., 65., 18., &text).unwrap();
        let tail = s.add_text_frame(100., 30., 85., 190., "").unwrap();
        s.link_empty_text_frame(&head, &tail).unwrap();
        let edge = text_frame(&s.state, (0, 0)).story_end.unwrap();
        assert!(edge > 6 && edge + 6 < text.chars().count());
        let phrase = text.chars().skip(edge - 6).take(12).collect::<String>();
        let matches = SearchResults::scan(&s.state, &phrase, true).unwrap();
        assert_eq!(matches.len(), 1);
        assert_eq!(
            matches.spans(0).collect::<Vec<_>>(),
            vec![((0, 0), edge - 6..edge), ((0, 1), 0..6)]
        );
        let (_, id, preview) = matches.preview(&s.state, 0);
        assert_eq!(id, head);
        assert_eq!(preview[1], phrase);
        let rest = text.chars().skip(edge).take(8).collect::<String>();
        let later = SearchResults::scan(&s.state, &rest, true).unwrap();
        assert_eq!(later.preview(&s.state, 0).1, tail);
        let plan = matches
            .plan(&s.state, &s.fonts, "revised", Some(0), None)
            .unwrap();
        assert_eq!(s.commit_replacements(plan), 1);
        let path = tmp.path().join("thread.recto");
        s.save_project_path(&path).unwrap();
        s.open_project_path(&path).unwrap();
        let first = text_frame(&s.state, (0, 0));
        let last = text_frame(&s.state, (0, 1));
        assert_eq!(
            first.raw_story_text.as_ref().unwrap(),
            &text.replacen(&phrase, "revised", 1)
        );
        assert_eq!(first.story_end, last.story_start);
        assert_eq!(last.prev_frame_id.as_deref(), Some(head.as_str()));
        assert_eq!(
            SearchResults::scan(&s.state, "revised", true)
                .unwrap()
                .len(),
            1
        );
        s.export_pdf_path(&tmp.path().join("thread.pdf"), "press")
            .unwrap();
    }

    #[test]
    fn styled_find_round_trip_preserves_unicode_notes_and_pdf_reading_order() {
        let tmp = tempfile::tempdir().unwrap();
        let mut s = StudioSession::new(Some(tmp.path().join("recovery")));
        s.new_publication("Reading order", PagePreset::A4, false);
        let font = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../recto-export/tests/fixtures/fonts/OpenSans-Regular.ttf");
        assert!(s
            .add_document_fonts(FontBatch::read(vec![(font, None)]))
            .is_empty());
        let family = s.state.embedded_fonts.as_ref().unwrap()[0].family.clone();
        let words = (0..45).map(|i| format!("row{i:02} ")).collect::<String>();
        let text = format!("First Straße İ café\n{words}end\nLast ß Élan");
        let head = s.add_text_frame(20., 20., 110., 26., &text).unwrap();
        let tail = s.add_text_frame(20., 70., 110., 150., "").unwrap();
        let CanvasElement::Text(frame) = &mut s.state.spreads[0].elements[0] else {
            panic!()
        };
        let story = frame.story_content.as_mut().unwrap();
        for p in &mut story.paragraphs {
            p.runs[0].font_family = Some(family.clone());
        }
        story.paragraphs[0].runs[0].underline = Some(true);
        story.paragraphs[1].runs[0].color = Some("#112288".into());
        frame.text_content = Some(story.clone());
        s.append_footnote(&head, "Source note").unwrap();
        s.link_empty_text_frame(&head, &tail).unwrap();
        assert_eq!(s.find_and_replace("Straße", "STRASSE", true), 1);
        assert_eq!(s.find_and_replace("İ", "i", true), 1);
        let before = text_frame(&s.state, (0, 0));
        let edge = before.story_end.unwrap();
        let raw = before.raw_story_text.clone().unwrap();
        assert_eq!(
            raw,
            format!("First STRASSE i café\n{words}end\nLast ß Élan1")
        );
        let query = raw.chars().skip(edge - 6).take(12).collect::<String>();
        let hits = SearchResults::scan(&s.state, &query, true).unwrap();
        assert_eq!(hits.spans(0).count(), 2, "{query:?} at {edge}");
        assert_eq!(s.find_and_replace("Élan1", "lost", true), 0);
        assert_eq!(s.find_and_replace(&query, " revised ", true), 1);
        let expected = raw.replacen(&query, " revised ", 1);
        let path = tmp.path().join("unicode.recto");
        s.save_project_path(&path).unwrap();
        s.open_project_path(&path).unwrap();
        let first = text_frame(&s.state, (0, 0));
        let last = text_frame(&s.state, (0, 1));
        assert_eq!(first.next_frame_id.as_ref(), Some(&tail));
        assert_eq!(last.prev_frame_id.as_ref(), Some(&head));
        assert_eq!(first.story_start, Some(0));
        assert_eq!(first.story_end, last.story_start);
        assert_eq!(last.story_end, Some(expected.chars().count()));
        let story = first.story_content.as_ref().unwrap();
        assert_eq!(story_text(story), expected);
        assert_eq!(story.paragraphs[0].runs[0].underline, Some(true));
        assert_eq!(
            story.paragraphs[1].runs[0].color.as_deref(),
            Some("#112288")
        );
        assert_eq!(
            story.paragraphs[2].runs.last().unwrap().note_id.as_ref(),
            Some(&s.state.settings.footnotes[0].id)
        );
        let folder =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../test-results/text-validation");
        std::fs::create_dir_all(&folder).unwrap();
        let pdf = folder.join("find.pdf");
        s.export_pdf_path(&pdf, "screen").unwrap();
        std::fs::write(folder.join("find.txt"), &expected).unwrap();
        // CI extracts the same fixture with pypdf in validate-exports.py.
        // Poppler also checks it on machines without the Python validators.
        let output = match std::process::Command::new("pdftotext")
            .arg("-raw")
            .arg(&pdf)
            .arg("-")
            .output()
        {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
            other => other.unwrap(),
        };
        assert!(output.status.success());
        let actual = String::from_utf8(output.stdout).unwrap();
        let compact = |s: &str| s.split_whitespace().collect::<String>();
        assert!(compact(&actual).contains(&compact(&expected)), "{actual}");
        let lines: Vec<_> = actual.lines().map(compact).collect();
        let line_of = |token: &str| lines.iter().position(|line| line.contains(token)).unwrap();
        assert!(line_of("First") < line_of("row00"));
        assert!(line_of("row00") < line_of("revised"));
        assert!(line_of("revised") < line_of("row44"));
        assert!(line_of("row44") < line_of("Last"));
        assert_eq!(actual.matches("revised").count(), 1);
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
        let blocked = SearchResults::scan(&s.state, "original", false).unwrap();
        assert_eq!(blocked.len(), 0);
        assert_eq!(blocked.skipped.len(), 1);
        assert!(blocked.skipped[0].contains(&tail));
        assert_eq!(s.find_and_replace("original", "edited", false), 0);
        assert!(s.status_message.contains("Skipped 1"));
        s.set_frame_lock(&tail, crate::canvas::FrameLock::Unlocked);
        let before = s.state.clone();
        assert_eq!(s.find_and_replace("original", "edited", false), 45);
        assert_eq!(s.validated_linked_head(), Some(head.as_str()));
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
