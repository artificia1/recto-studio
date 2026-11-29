use recto_core::layout::*;
use recto_core::model::types::{StoryContent, StoryParagraph, StoryRun};

#[test]
fn test_liang_hyphenation_accuracy() {
    let syllables = hyphenate_word("hyphenation", "en-US");
    assert!(syllables.len() > 1);
    assert_eq!(syllables.concat(), "hyphenation");

    let pub_syl = hyphenate_word("publishing", "en-US");
    assert!(pub_syl.len() > 1);
    assert_eq!(pub_syl.concat(), "publishing");
}

#[test]
fn test_knuth_plass_tokenization_and_breaking() {
    let composer = KnuthPlassComposer::default();
    let measure = |s: &str| s.len() as f64 * 6.0;
    let items = composer.tokenize("Desktop publishing engines format text.", measure);

    assert!(items.iter().any(|item| item.kind == ItemKind::Box));
    assert!(items.iter().any(|item| item.kind == ItemKind::Glue));
    assert!(items.iter().any(|item| item.kind == ItemKind::Penalty));

    let widths = [180.0];
    let lines = composer.break_lines(&items, &widths);
    assert!(!lines.is_empty());
    assert!(!lines[0].text.is_empty());
}

#[test]
fn test_footnote_columns_allocation() {
    // Porting the logic from footnoteFlow.test.ts
    let notes = vec![
        Note {
            rows: 3,
            label_rows: 1,
            anchor: u32::MAX,
            started: true,
        },
        Note {
            rows: 2,
            label_rows: 0,
            anchor: 0,
            started: false,
        },
    ];
    let mut placed = Vec::new();
    let result = footnote_columns(&notes, 2, 10, |p| {
        placed.push(p);
        true
    });
    assert!(result.is_some());
    let (carry, max_rows, unplaced) = result.unwrap();
    assert_eq!(unplaced, 0);
    assert!(max_rows > 0);
    assert_eq!(carry.len(), 0);
}

#[test]
fn test_table_rows_split_and_pagination() {
    let rows = vec![
        TableRow {
            height: 20.0,
            minimum: 10.0,
            lines: 2,
            group_end: 1,
        },
        TableRow {
            height: 30.0,
            minimum: 15.0,
            lines: 3,
            group_end: 2,
        },
    ];
    let mut allocated = Vec::new();
    let res = table_rows(
        &rows,
        recto_core::layout::pagination::TablePaginationOptions {
            frame: 100.0,
            used: 0.0,
            footer: 0.0,
            padding: 2.0,
            leading: 10.0,
            consumed: 0.0,
            allow_split: true,
        },
        |idx, h, count| {
            allocated.push((idx, h, count));
            true
        },
    );
    assert!(res.is_some());
    assert_eq!(allocated.len(), 2);
}

#[test]
fn test_manuscript_unicode_edit_range() {
    let r = manuscript_edit_range("a😀z", "a😃z");
    assert!(r.is_some());
    let edit = r.unwrap();
    assert_eq!(edit.start, 1);
    assert_eq!(edit.end, 2);
    assert_eq!(edit.replacement, "😃");
}

#[test]
fn test_manuscript_compare_and_assemble() {
    let original = StoryContent {
        version: 1,
        paragraphs: vec![
            StoryParagraph {
                id: Some("chapter-heading".into()),
                style_id: None,
                source_style: None,
                condition_id: None,
                language: None,
                formatting: None,
                runs: vec![StoryRun {
                    text: "Chapter".into(),
                    character_style_id: None,
                    note_id: None,
                    index_id: None,
                    reference: None,
                    bold: Some(true),
                    italic: None,
                    underline: None,
                    font_family: None,
                    font_size_pt: None,
                    color: None,
                }],
            },
            StoryParagraph {
                id: None,
                style_id: None,
                source_style: None,
                condition_id: None,
                language: None,
                formatting: None,
                runs: vec![StoryRun {
                    text: "Replace me".into(),
                    character_style_id: None,
                    note_id: None,
                    index_id: None,
                    reference: None,
                    bold: None,
                    italic: None,
                    underline: None,
                    font_family: None,
                    font_size_pt: None,
                    color: None,
                }],
            },
        ],
    };

    let updated = StoryContent {
        version: 1,
        paragraphs: vec![
            StoryParagraph {
                id: None,
                style_id: None,
                source_style: None,
                condition_id: None,
                language: None,
                formatting: None,
                runs: vec![StoryRun {
                    text: "Chapter".into(),
                    character_style_id: None,
                    note_id: None,
                    index_id: None,
                    reference: None,
                    bold: None,
                    italic: None,
                    underline: None,
                    font_family: None,
                    font_size_pt: None,
                    color: None,
                }],
            },
            StoryParagraph {
                id: None,
                style_id: None,
                source_style: None,
                condition_id: None,
                language: None,
                formatting: None,
                runs: vec![StoryRun {
                    text: "New paragraph".into(),
                    character_style_id: None,
                    note_id: None,
                    index_id: None,
                    reference: None,
                    bold: None,
                    italic: None,
                    underline: None,
                    font_family: None,
                    font_size_pt: None,
                    color: None,
                }],
            },
        ],
    };

    let changes = compare_manuscripts(&original, &updated, &[], &[]);
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].start, 1);
    assert_eq!(changes[0].end, 2);
    assert_eq!(changes[0].paragraphs[0].runs[0].text, "New paragraph");

    let mut selected = std::collections::HashSet::new();
    selected.insert(0);
    let assembled = assemble_manuscript_update(&original, &changes, &selected, &[]);
    assert_eq!(assembled.content.paragraphs.len(), 2);
    assert_eq!(assembled.content.paragraphs[0].runs[0].text, "Chapter");
    assert_eq!(
        assembled.content.paragraphs[1].runs[0].text,
        "New paragraph"
    );
}
