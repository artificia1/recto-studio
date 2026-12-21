use super::*;
use recto_core::book::{ArchivedChapter, BookReference};
use recto_core::persistence::portable_snapshot;
use std::collections::HashSet;
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};

pub(crate) struct Refresh {
    key: links::Key,
    book: RectoBook,
    state: ProjectState,
    issues: Vec<PreflightIssue>,
    pub pages: i64,
    pub blanks: Vec<String>,
    pub openings: Vec<String>,
    pub updated: Vec<String>,
    pub broken: Vec<String>,
    pub headings: i64,
    pub overset: i64,
    pub errors: i64,
    pub conflicts: Vec<String>,
    pub chapter: String,
}

// The core assembler reserves even folios. Give those folios real empty pages
// in the editor so page navigation and exported sheet counts agree.
pub(super) fn insert_blanks(state: &mut ProjectState) {
    let mut used: HashSet<_> = state
        .spreads
        .iter()
        .flat_map(|s| std::iter::once(s.id.clone()).chain(s.pages.iter().map(|p| p.id.clone())))
        .collect();
    let mut next = 1;
    for mut s in std::mem::take(&mut state.spreads) {
        if s.pages.first().is_some_and(|p| p.page_number > next) {
            let mut id = format!("recto-blank-{next}");
            while !used.insert(id.clone()) || !used.insert(format!("{id}-page")) {
                id.push('_');
            }
            state.spreads.push(Spread {
                pages: vec![Page {
                    id: format!("{id}-page"),
                    page_number: next,
                    side: "left".into(),
                    section: None,
                }],
                id,
                spread_index: state.spreads.len() as i32,
                elements: Default::default(),
                master_spread_id: None,
                detached_master_element_ids: None,
            });
            next += 1;
        }
        next += s.pages.len() as u32;
        s.spread_index = state.spreads.len() as i32;
        state.spreads.push(s);
    }
}

// Never infer chapter membership from a changed page count or silently drop
// artwork a user added to a generated blank.
fn split(state: &ProjectState, book: &RectoBook) -> Result<Vec<ArchivedChapter>, String> {
    let changed="Chapter boundaries changed. Restore the original spreads before refreshing or saving a book.";
    let mut metadata = state.clone();
    metadata.spreads.clear();
    let mut chapters = Vec::with_capacity(book.chapters.len());
    let mut spreads = state.spreads.iter();
    let mut next = 1;
    for chapter in &book.chapters {
        if next < chapter.start_page_number {
            let blank = spreads.next().ok_or(changed)?;
            if blank.pages.len() != 1
                || !blank.id.starts_with("recto-blank-")
                || !blank.elements.is_empty()
                || blank.master_spread_id.is_some()
                || blank.pages[0].section.is_some()
            {
                return Err("Restore the empty recto spacer before continuing.".into());
            }
            next += 1;
        }
        let mut part = metadata.clone();
        part.settings.title.clone_from(&chapter.title);
        part.selected_element_id = None;
        part.selected_element_ids.clear();
        part.linking_from_frame_id = None;
        part.active_spread_index = 0;
        let end = chapter.start_page_number + chapter.page_count;
        while next < end {
            let mut s = spreads.next().ok_or(changed)?.clone();
            if s.pages.is_empty() {
                return Err(changed.into());
            }
            for page in &s.pages {
                if page.page_number != next {
                    return Err(changed.into());
                }
                next += 1;
            }
            s.spread_index = part.spreads.len() as i32;
            part.spreads.push(s);
        }
        if next != end {
            return Err(changed.into());
        }
        if let Some(refs) = &mut part.cross_references {
            let frames: HashSet<_> = part
                .spreads
                .iter()
                .flat_map(|s| s.elements.iter().map(CanvasElement::id))
                .collect();
            refs.retain(|r| frames.contains(r.target_element_id.as_str()));
        }
        chapters.push(ArchivedChapter {
            id: chapter.id.clone(),
            name: Path::new(&chapter.file_path)
                .file_name()
                .and_then(|name| name.to_str())
                .filter(|name| !name.trim().is_empty())
                .or_else(|| Some(chapter.title.trim()).filter(|title| !title.is_empty()))
                .unwrap_or(&chapter.id)
                .to_owned(),
            state: part,
            recto: chapter.force_recto_opening,
        });
    }
    if spreads.next().is_some() {
        return Err(changed.into());
    }
    Ok(chapters)
}

pub(super) fn save(state: &ProjectState, book: &RectoBook, path: &Path) -> Result<(), String> {
    #[derive(serde::Serialize)]
    struct Archive<'a> {
        version: u8,
        title: &'a str,
        chapters: Vec<ArchivedChapter>,
        references: &'a [BookReference],
    }
    persist_file_with(path, None, |file| {
        let portable = portable_snapshot(state)?;
        let archive = Archive {
            version: 2,
            title: &portable.settings.title,
            chapters: split(&portable, book)?,
            references: &book.references,
        };
        let mut out = std::io::BufWriter::new(file);
        serde_json::to_writer(&mut out, &archive).map_err(|e| e.to_string())?;
        out.flush().map_err(|e| e.to_string())
    })
}

#[derive(PartialEq)]
struct Destination {
    frame: String,
    page: u32,
    title: Option<String>,
}

fn destinations(
    state: &ProjectState,
    book: &RectoBook,
    headings: &[recto_core::references::PublicationHeading],
) -> Vec<Option<Destination>> {
    let mut pages = HashMap::new();
    for s in &state.spreads {
        for el in &s.elements {
            if let Some(page) = s.pages.iter().find(|p| p.id == el.page_id()) {
                pages.insert(el.id(), page.page_number);
            }
        }
    }
    book.references
        .iter()
        .map(|r| {
            let ch = book.chapters.iter().find(|c| c.id == r.chapter_id)?;
            let range = ch.start_page_number..ch.start_page_number + ch.page_count;
            let mut matches = headings.iter().filter(|h| {
                range.contains(&h.page_number)
                    && match &r.paragraph_id {
                        Some(id) => h.paragraph_id.as_ref() == Some(id),
                        None => h.element_id == r.element_id,
                    }
            });
            if let Some(h) = matches.next() {
                if r.paragraph_id.is_some() && matches.next().is_some() {
                    return None;
                }
                return Some(Destination {
                    frame: h.element_id.clone(),
                    page: h.page_number,
                    title: Some(h.title.clone()),
                });
            }
            let page = *pages.get(r.element_id.as_str())?;
            (range.contains(&page) && r.paragraph_id.is_none()).then(|| Destination {
                frame: r.element_id.clone(),
                page,
                title: None,
            })
        })
        .collect()
}

impl Refresh {
    pub(crate) fn current(&self, s: &StudioSession) -> bool {
        self.key == s.link_key()
    }
}
impl StudioSnapshot {
    pub(crate) fn compare_chapter(
        mut self,
        key: links::Key,
        id: &str,
        path: &Path,
        cancel: &AtomicBool,
    ) -> Result<Refresh, String> {
        let checkpoint = || {
            if cancel.load(Ordering::Relaxed) {
                Err("Chapter comparison canceled.")
            } else {
                Ok(())
            }
        };
        checkpoint()?;
        let manifest = self.book.take().ok_or("Open a book first.")?;
        let old = manifest.as_ref();
        let original = self.into_project();
        let mut book = old.clone();
        book.title.clone_from(&original.settings.title);
        let chapter = book
            .chapters
            .iter_mut()
            .find(|c| c.id == id)
            .ok_or("Unknown chapter.")?;
        let replacement = StudioSession::read_project_path(path)?;
        checkpoint()?;
        chapter.title.clone_from(&replacement.settings.title);
        chapter.file_path = path.to_string_lossy().into_owned();
        let mut chapters: HashMap<_, _> = split(&original, old)?
            .into_iter()
            .map(|c| (c.id, c.state))
            .collect();
        chapters.insert(id.to_owned(), replacement);
        checkpoint()?;
        let mut conflicts = Vec::new();
        let mut state =
            assemble_chapters(&mut book, &chapters, Some((&original, id)), &mut conflicts)?;
        checkpoint()?;
        insert_blanks(&mut state);
        let mut blanks = Vec::new();
        let mut openings = Vec::new();
        let mut pages = 0;
        let (mut prev, mut next) = (1, 1);
        for (a, b) in old.chapters.iter().zip(&book.chapters) {
            if b.id == id {
                pages = i64::from(b.page_count) - i64::from(a.page_count);
                state.active_spread_index = state
                    .spreads
                    .iter()
                    .position(|s| {
                        s.pages
                            .first()
                            .is_some_and(|p| p.page_number == b.start_page_number)
                    })
                    .unwrap_or(0);
            }
            if a.start_page_number != b.start_page_number {
                openings.push(format!(
                    "{} · p. {} → {}",
                    b.title, a.start_page_number, b.start_page_number
                ));
            }
            if prev != a.start_page_number && (next == b.start_page_number || prev != next) {
                blanks.push(format!("Remove verso p. {prev}"));
            }
            if next != b.start_page_number && (prev == a.start_page_number || prev != next) {
                blanks.push(format!("Insert verso p. {next}"));
            }
            prev = a.start_page_number + a.page_count;
            next = b.start_page_number + b.page_count;
        }
        let old_headings = publication_headings(&original);
        let new_headings = publication_headings(&state);
        let before = destinations(&original, old, &old_headings);
        let after = destinations(&state, &book, &new_headings);
        let mut updated = Vec::new();
        let mut broken = Vec::new();
        for ((r, a), b) in book.references.iter_mut().zip(before).zip(after) {
            match b {
                Some(dest)
                    if dest.title.is_some() || a.as_ref().is_none_or(|d| d.title.is_none()) =>
                {
                    if Some(&dest) != a.as_ref() || r.element_id != dest.frame {
                        updated.push(format!("{} → p. {}", r.key, dest.page));
                        r.element_id = dest.frame;
                    }
                }
                _ => broken.push(r.key.clone()),
            }
        }
        let headings = new_headings.len() as i64 - old_headings.len() as i64;
        let counts = |issues: &[PreflightIssue]| {
            (
                issues.iter().filter(|i| i.code == "OVERSET_TEXT").count() as i64,
                issues.iter().filter(|i| i.severity == "error").count() as i64,
            )
        };
        checkpoint()?;
        let (old_o, old_e) = counts(&run_editor_preflight(&original));
        checkpoint()?;
        let issues = run_editor_preflight(&state);
        let (o, e) = counts(&issues);
        Ok(Refresh {
            key,
            issues,
            chapter: id.into(),
            book,
            state,
            pages,
            blanks,
            openings,
            updated,
            broken,
            headings,
            overset: o - old_o,
            errors: e - old_e,
            conflicts,
        })
    }
}
impl StudioSession {
    pub(crate) fn apply_chapter(&mut self, preview: Refresh) -> Result<(), String> {
        if self.link_key() != preview.key {
            return Err("The book changed. Compare the chapter again.".into());
        }
        self.state = preview.state;
        self.next_id_seq = self.next_id_seq.max(next_document_id(&self.state));
        self.book_manifest = Some(Arc::new(preview.book));
        self.sync_fonts_after_state_load();
        self.select_single(None);
        self.pan_px = [0.; 2];
        // The accepted snapshot has already been checked on the worker.
        self.preflight_issues = preview.issues;
        self.preflight_errors = count_preflight_errors(&self.preflight_issues);
        self.record_document_change(format!(
            "Refreshed chapter {} · {} broken references.",
            preview.chapter,
            preview.broken.len()
        ));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use recto_core::model::types::{AnchoredObjectSettings, CrossReference};

    fn template() -> ProjectState {
        let mut state = initial_editorial_state();
        for (i, s) in state.spreads.iter_mut().enumerate() {
            let (id, title) = if i == 0 {
                ("head", "First")
            } else {
                ("tail", "Last")
            };
            let mut content = plain_story(title, Some("style-h1"));
            content.paragraphs[0].id = Some(format!("p-{id}"));
            let mut t = s
                .elements
                .iter()
                .find_map(|e| {
                    if let CanvasElement::Text(t) = e {
                        Some(t.clone())
                    } else {
                        None
                    }
                })
                .unwrap();
            t.id = id.into();
            t.page_id = s.pages[0].id.clone();
            t.story_id = Some("story".into());
            t.next_frame_id = (i == 0).then(|| "tail".into());
            t.prev_frame_id = (i == 1).then(|| "head".into());
            t.story_content = (i == 0).then(|| {
                let mut story = plain_story("First\nLast", Some("style-h1"));
                story.paragraphs[0].id = Some("p-head".into());
                story.paragraphs[1].id = Some("p-tail".into());
                story
            });
            t.text_content = Some(content);
            t.text = title.into();
            s.elements = vec![
                CanvasElement::Text(t),
                CanvasElement::Table(Box::new(TableElement {
                    id: format!("table-{id}"),
                    page_id: s.pages[0].id.clone(),
                    table_story_id: Some("grid".into()),
                    prev_frame_id: (i == 1).then(|| "table-head".into()),
                    next_frame_id: (i == 0).then(|| "table-tail".into()),
                    anchor: Some(AnchoredObjectSettings {
                        parent_text_id: id.into(),
                        mode: None,
                        offset_y_mm: None,
                        alignment: None,
                    }),
                    ..Default::default()
                })),
            ]
            .into();
        }
        state.cross_references = Some(vec![CrossReference {
            id: "end".into(),
            target_element_id: "tail".into(),
            label: None,
        }]);
        state
    }
    fn open(path: &Path) -> StudioSession {
        let t = template();
        let archive = serde_json::json!({"version":2,"title":"Test","chapters":[
            {"id":"a","name":"a.recto","state":t,"recto":true},
            {"id":"b","name":"b.recto","state":t,"recto":true}],
            "references":[{"key":"start","chapterId":"a","elementId":"head","paragraphId":"p-head","format":"page"},
            {"key":"end","chapterId":"b","elementId":"tail","paragraphId":"p-tail","format":"page"}]});
        std::fs::write(path, archive.to_string()).unwrap();
        let mut s = StudioSession::default();
        s.open_book_archive_path(path).unwrap();
        s
    }
    fn check(s: &StudioSession, opening: u32) {
        let book = s.book_manifest.as_ref().unwrap();
        assert_eq!(book.chapters[1].start_page_number, opening);
        let mut ids = HashSet::new();
        for spread in &s.state.spreads {
            assert!(ids.insert(spread.id.as_str()));
            for p in &spread.pages {
                assert!(ids.insert(&p.id));
            }
            for e in &spread.elements {
                assert!(ids.insert(e.id()));
            }
        }
        let mut stories = HashSet::new();
        for (i, ch) in split(&s.state, book).unwrap().into_iter().enumerate() {
            let [CanvasElement::Text(head), CanvasElement::Table(first)] =
                &ch.state.spreads[0].elements[..]
            else {
                panic!()
            };
            let [CanvasElement::Text(tail), CanvasElement::Table(last)] =
                &ch.state.spreads[1].elements[..]
            else {
                panic!()
            };
            assert!(stories.insert(head.story_id.clone().unwrap()));
            assert!(stories.insert(first.table_story_id.clone().unwrap()));
            assert_eq!(head.story_id, tail.story_id);
            assert_eq!(head.next_frame_id.as_ref(), Some(&tail.id));
            assert_eq!(tail.prev_frame_id.as_ref(), Some(&head.id));
            assert_eq!(first.next_frame_id.as_ref(), Some(&last.id));
            assert_eq!(last.prev_frame_id.as_ref(), Some(&first.id));
            assert_eq!(last.anchor.as_ref().unwrap().parent_text_id, tail.id);
            assert_eq!(
                ch.state.cross_references.as_ref().unwrap()[0].target_element_id,
                tail.id
            );
            let target = if i == 0 { head } else { tail };
            assert_eq!(book.references[i].element_id, target.id);
            assert_eq!(
                book.references[i].paragraph_id,
                target.text_content.as_ref().unwrap().paragraphs[0].id
            );
        }
    }
    #[test]
    fn book_refresh_isolates_templates_and_roundtrips_one_history_step() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.rectobook");
        let mut s = open(&path);
        check(&s, 5);
        let mut next = template();
        for i in 0..3 {
            let mut sp = next.spreads[0].clone();
            sp.id = format!("extra-{i}");
            sp.pages[0].id = format!("new-page-{i}");
            sp.elements = Default::default();
            next.spreads.push(sp);
        }
        next.paragraph_styles
            .iter_mut()
            .find(|p| p.id == "style-h1")
            .unwrap()
            .name = "New title".into();
        let source = dir.path().join("updated.rectoarchive");
        write_project(&next, &source).unwrap();
        let preview = s
            .snapshot_for_proof()
            .compare_chapter(s.link_key(), "a", &source, &AtomicBool::new(false))
            .unwrap();
        assert_eq!(preview.pages, 3);
        assert_eq!(preview.blanks.len(), 1);
        assert_eq!(preview.openings.len(), 1);
        assert_eq!(preview.updated.len(), 1);
        assert!(preview.broken.is_empty());
        assert!(preview.conflicts.iter().any(|c| c.contains("style-h1")));
        check(&s, 5);
        s.apply_chapter(preview).unwrap();
        check(&s, 7);
        assert!(s.undo());
        check(&s, 5);
        assert!(s.redo());
        check(&s, 7);
        let snapshot = s.snapshot_for_editor_save();
        s.commit_title_edit();
        snapshot
            .write_export(&path, PublicationExport::Book, &s.fonts)
            .unwrap();
        assert!(s.dirty);
        s.open_book_archive_path(&path).unwrap();
        check(&s, 7);
    }
    #[test]
    fn book_missing_heading_and_interrupted_save_preserve_original() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.rectobook");
        let mut s = open(&path);
        let original = std::fs::read(&path).unwrap();
        let mut next = template();
        let CanvasElement::Text(head) = &mut next.spreads[0].elements[0] else {
            panic!()
        };
        head.text_content.as_mut().unwrap().paragraphs[0].style_id = Some("style-body".into());
        let source = dir.path().join("updated.recto");
        write_project(&next, &source).unwrap();
        let preview = s
            .snapshot_for_proof()
            .compare_chapter(s.link_key(), "a", &source, &AtomicBool::new(false))
            .unwrap();
        assert_eq!(preview.broken, ["start"]);
        assert_eq!(preview.headings, -1);
        s.commit_title_edit();
        assert!(s.apply_chapter(preview).is_err());
        let mut broken = s.state.clone();
        broken.spreads.pop();
        assert!(save(&broken, s.book_manifest.as_ref().unwrap(), &path).is_err());
        assert!(persist_file_with(&path, None, |file| {
            file.write_all(b"{").unwrap();
            Err("interrupted".into())
        })
        .is_err());
        assert_eq!(std::fs::read(&path).unwrap(), original);
        assert!(s.dirty);
        s.open_book_archive_path(&path).unwrap();
        check(&s, 5);
    }

    #[test]
    fn book_reference_follows_paragraph_moved_to_a_continuation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.rectobook");
        let mut s = open(&path);
        let mut next = template();
        let CanvasElement::Text(head) = &mut next.spreads[0].elements[0] else {
            panic!()
        };
        let manuscript = head.story_content.clone();
        head.text_content = Some(plain_story("", None));
        head.text.clear();
        let CanvasElement::Text(tail) = &mut next.spreads[1].elements[0] else {
            panic!()
        };
        tail.text = story_text(manuscript.as_ref().unwrap());
        tail.text_content = manuscript;
        let source = dir.path().join("move.recto");
        write_project(&next, &source).unwrap();
        let preview = s
            .snapshot_for_proof()
            .compare_chapter(s.link_key(), "a", &source, &AtomicBool::new(false))
            .unwrap();
        assert_eq!(preview.updated, ["start → p. 2"]);
        assert!(preview.broken.is_empty());
        s.apply_chapter(preview).unwrap();
        assert_eq!(
            s.book_manifest.as_ref().unwrap().references[0].element_id,
            "tail"
        );
        assert!(s.undo());
        assert_eq!(
            s.book_manifest.as_ref().unwrap().references[0].element_id,
            "head"
        );
        assert!(s.redo());
        assert_eq!(
            s.book_manifest.as_ref().unwrap().references[0].element_id,
            "tail"
        );
    }

    #[test]
    fn book_empty_path_uses_title_then_id_on_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("portable.rectobook");
        let mut s = open(&path);
        let book = Arc::make_mut(s.book_manifest.as_mut().unwrap());
        for ch in &mut book.chapters {
            ch.file_path.clear();
        }
        book.chapters[0].title = "  Opening  ".into();
        book.chapters[1].title = "   ".into();
        save(&s.state, book, &path).unwrap();
        s.open_book_archive_path(&path).unwrap();
        let chapters = &s.book_manifest.as_ref().unwrap().chapters;
        assert_eq!(
            Path::new(&chapters[0].file_path),
            dir.path().join("Opening")
        );
        assert_eq!(Path::new(&chapters[1].file_path), dir.path().join("b"));
        check(&s, 5);
    }
}
