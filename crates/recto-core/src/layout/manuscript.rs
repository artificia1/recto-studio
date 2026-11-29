use crate::model::types::{Footnote, StoryContent, StoryParagraph};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, PartialEq)]
pub struct EditRange {
    pub start: usize,
    pub end: usize,
    pub replacement: String,
}

pub fn manuscript_edit_range(before: &str, after: &str) -> Option<EditRange> {
    let before_chars: Vec<char> = before.chars().collect();
    let after_chars: Vec<char> = after.chars().collect();

    let mut start = 0;
    while start < before_chars.len()
        && start < after_chars.len()
        && before_chars[start] == after_chars[start]
    {
        start += 1;
    }

    if start == before_chars.len() && start == after_chars.len() {
        return None;
    }

    let mut suffix = 0;
    while suffix < before_chars.len() - start
        && suffix < after_chars.len() - start
        && before_chars[before_chars.len() - suffix - 1]
            == after_chars[after_chars.len() - suffix - 1]
    {
        suffix += 1;
    }

    let replacement: String = after_chars[start..after_chars.len() - suffix]
        .iter()
        .collect();
    Some(EditRange {
        start,
        end: before_chars.len() - suffix,
        replacement,
    })
}

#[derive(Debug, Clone, PartialEq)]
pub struct ManuscriptChange {
    pub start: usize,
    pub end: usize,
    pub paragraphs: Vec<StoryParagraph>,
    pub conflict: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ImportedNote {
    pub id: String,
    pub kind: String,
    pub text: String,
    pub number: Option<u32>,
}

fn paragraph_key(paragraph: &StoryParagraph, note_map: &HashMap<String, &ImportedNote>) -> String {
    let mut parts = Vec::new();
    let mut text = String::new();
    for run in &paragraph.runs {
        if let Some(note_id) = &run.note_id {
            parts.push(text.clone());
            text.clear();
            if let Some(note) = note_map.get(note_id) {
                parts.push(format!("note:{}:{}", note.kind, note.text));
            } else {
                parts.push("note:null".to_string());
            }
        } else {
            text.push_str(&run.text);
        }
    }
    parts.push(text);
    parts.join("|")
}

pub fn compare_manuscripts(
    before: &StoryContent,
    after: &StoryContent,
    notes: &[Footnote],
    incoming_notes: &[ImportedNote],
) -> Vec<ManuscriptChange> {
    let old_note_objs: Vec<ImportedNote> = notes
        .iter()
        .map(|n| ImportedNote {
            id: n.id.clone(),
            kind: n.kind.clone().unwrap_or_else(|| "footnote".into()),
            text: n.text.clone(),
            number: Some(n.number),
        })
        .collect();

    let old_map: HashMap<String, &ImportedNote> =
        old_note_objs.iter().map(|n| (n.id.clone(), n)).collect();
    let inc_map: HashMap<String, &ImportedNote> =
        incoming_notes.iter().map(|n| (n.id.clone(), n)).collect();

    let existing: Vec<String> = before
        .paragraphs
        .iter()
        .map(|p| paragraph_key(p, &old_map))
        .collect();
    let revised: Vec<String> = after
        .paragraphs
        .iter()
        .map(|p| paragraph_key(p, &inc_map))
        .collect();

    let mut positions: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, key) in revised.iter().enumerate() {
        positions.entry(key.clone()).or_default().push(i);
    }

    // Longest common sequence of anchors
    let anchors = compute_anchors(&existing, &positions);

    let mut changes = Vec::new();
    let mut start = 0;
    let mut next = 0;

    let mut add_change = |start: usize, end: usize, next: usize, until: usize| {
        if start == end && next == until {
            return;
        }
        let conflict = before.paragraphs[start..end].iter().any(|p| {
            p.runs
                .iter()
                .any(|r| r.note_id.is_some() || r.reference.is_some() || r.index_id.is_some())
        });
        changes.push(ManuscriptChange {
            start,
            end,
            paragraphs: after.paragraphs[next..until].to_vec(),
            conflict,
        });
    };

    for &(b_idx, a_idx) in &anchors {
        add_change(start, b_idx, next, a_idx);
        start = b_idx + 1;
        next = a_idx + 1;
    }
    add_change(start, existing.len(), next, revised.len());

    changes
}

fn compute_anchors(
    before: &[String],
    positions: &HashMap<String, Vec<usize>>,
) -> Vec<(usize, usize)> {
    let mut anchors = Vec::new();
    let mut min_after = 0;

    for (b_idx, key) in before.iter().enumerate() {
        if let Some(matches) = positions.get(key) {
            if let Some(&a_idx) = matches.iter().find(|&&pos| pos >= min_after) {
                anchors.push((b_idx, a_idx));
                min_after = a_idx + 1;
            }
        }
    }
    anchors
}

pub struct AssembledUpdate {
    pub content: StoryContent,
    pub notes: Vec<ImportedNote>,
}

pub fn assemble_manuscript_update(
    before: &StoryContent,
    changes: &[ManuscriptChange],
    selected: &HashSet<usize>,
    incoming_notes: &[ImportedNote],
) -> AssembledUpdate {
    let mut paragraphs = Vec::new();
    let mut notes = Vec::new();
    let definitions: HashMap<String, &ImportedNote> =
        incoming_notes.iter().map(|n| (n.id.clone(), n)).collect();

    let mut cursor = 0;
    for (idx, change) in changes.iter().enumerate() {
        if !selected.contains(&idx) {
            continue;
        }
        paragraphs.extend(before.paragraphs[cursor..change.start].iter().cloned());
        for p in &change.paragraphs {
            let mut inserted = p.clone();
            inserted.id = None;
            for run in &mut inserted.runs {
                if let Some(note_id) = &run.note_id {
                    if let Some(&note) = definitions.get(note_id) {
                        let new_id = format!("fn-{}", fastrand_id());
                        run.note_id = Some(new_id.clone());
                        let mut new_note = note.clone();
                        new_note.id = new_id;
                        notes.push(new_note);
                    }
                }
            }
            paragraphs.push(inserted);
        }
        cursor = change.end;
    }
    paragraphs.extend(before.paragraphs[cursor..].iter().cloned());

    AssembledUpdate {
        content: StoryContent {
            version: 1,
            paragraphs,
        },
        notes,
    }
}

fn fastrand_id() -> String {
    use sha2::{Digest, Sha256};
    let time = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let hash = format!("{:x}", Sha256::digest(time.to_le_bytes()));
    hash[..16].to_string()
}
