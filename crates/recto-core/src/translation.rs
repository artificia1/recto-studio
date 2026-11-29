use regex::Regex;
use roxmltree::Document;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use crate::model::types::{CanvasElement, ProjectState, StoryContent, StoryRun, TextElement};
use crate::references::{content_of, publication_id, story_heads};
use crate::story::{plain_story, table_grid};

pub const XLIFF_NAMESPACE: &str = "urn:oasis:names:tc:xliff:document:2.0";
pub const MAX_TRANSLATION_UNITS: usize = 12_000;
pub const MAX_UNIT_LENGTH: usize = 24_000;
pub const MAX_XLIFF_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_MEMORY_BYTES: usize = 8 * 1024 * 1024;
const MAX_MEMORY_ENTRIES: usize = 6_000;
const MAX_ALTERNATIVES: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum TranslationAddress {
    Paragraph {
        frame_id: String,
        index: usize,
        paragraph_id: Option<String>,
    },
    Note {
        note_id: String,
    },
    Cell {
        frame_id: String,
        row: usize,
        column: usize,
    },
    Image {
        frame_id: String,
        field: String,
    },
    Caption {
        frame_id: String,
    },
    Parent {
        parent_id: String,
        frame_id: String,
        index: usize,
    },
    Title,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum TranslationPart {
    Text { text: String },
    Format { id: String, text: String },
    Marker { id: String },
}

#[derive(Debug, Clone)]
pub struct TranslationUnit {
    pub key: String,
    pub address: TranslationAddress,
    pub group: String,
    pub label: String,
    pub frame_id: Option<String>,
    pub page: Option<u32>,
    pub source: Vec<TranslationPart>,
    pub codes: HashMap<String, StoryRun>,
}

#[derive(Debug, Clone)]
pub struct TranslationGroup {
    pub id: String,
    pub label: String,
    pub page: Option<u32>,
    pub restricted: Option<String>,
    pub units: Vec<TranslationUnit>,
}

pub fn language_tag(value: &str) -> Result<String, String> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.len() > 64 {
        return Err("Enter a language tag such as en-US, fr-CA or ja.".into());
    }
    let parts: Vec<&str> = trimmed.split(['-', '_']).collect();
    let Some(primary) = parts.first() else {
        return Err("Enter a valid language tag such as en-US, fr-CA or ja.".into());
    };
    if !(2..=3).contains(&primary.len()) || !primary.bytes().all(|b| b.is_ascii_alphabetic()) {
        return Err("Enter a valid language tag such as en-US, fr-CA or ja.".into());
    }
    for sub in &parts[1..] {
        if sub.is_empty() || sub.len() > 8 || !sub.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return Err("Enter a valid language tag such as en-US, fr-CA or ja.".into());
        }
    }
    let mut out = vec![primary.to_ascii_lowercase()];
    for sub in &parts[1..] {
        if sub.len() == 4 && sub.bytes().all(|b| b.is_ascii_alphabetic()) {
            let mut chars = sub.chars();
            if let Some(first) = chars.next() {
                out.push(format!(
                    "{}{}",
                    first.to_ascii_uppercase(),
                    chars.as_str().to_ascii_lowercase()
                ));
            }
        } else if (sub.len() == 2 && sub.bytes().all(|b| b.is_ascii_alphabetic()))
            || (sub.len() == 3 && sub.bytes().all(|b| b.is_ascii_digit()))
        {
            out.push(sub.to_ascii_uppercase());
        } else {
            out.push(sub.to_ascii_lowercase());
        }
    }
    Ok(out.join("-"))
}

fn clean_text(text: &str) -> Result<String, String> {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    if normalized.chars().count() > MAX_UNIT_LENGTH {
        return Err(
            "A translation unit exceeds 24,000 characters. Split the source paragraph or cell."
                .into(),
        );
    }
    if normalized.chars().any(|c| {
        let code = c as u32;
        code < 0x20 && c != '\t' && c != '\n'
    }) {
        return Err(
            "A translation unit contains characters that cannot be exchanged in XML.".into(),
        );
    }
    Ok(normalized)
}

pub fn story_translation_parts(
    runs: &[StoryRun],
) -> Result<(Vec<TranslationPart>, HashMap<String, StoryRun>), String> {
    let mut parts: Vec<TranslationPart> = Vec::new();
    let mut codes: HashMap<String, StoryRun> = HashMap::new();
    let controls = Regex::new(
        r"(?i)\{\{(?:page|physicalPage|totalPages|docTitle|sectionTitle|chapterTitle)\}\}|\{(?:xref|index|cond):[^}]+\}|\{\/cond\}",
    )
    .map_err(|e| e.to_string())?;

    let mut append = |run: StoryRun, protected: bool| -> Result<(), String> {
        if run.text.is_empty() {
            return Ok(());
        }
        if protected {
            let id = publication_id(
                &format!("m{}", codes.len() + 1),
                &format!(
                    "{:?}|{:?}|{:?}|{}",
                    run.note_id, run.reference, run.index_id, run.text
                ),
            );
            parts.push(TranslationPart::Marker { id: id.clone() });
            codes.insert(id, run);
            return Ok(());
        }
        let text = clean_text(&run.text)?;
        let has_formatting = run.character_style_id.is_some()
            || run.bold.is_some()
            || run.italic.is_some()
            || run.underline.is_some()
            || run.font_family.is_some()
            || run.font_size_pt.is_some()
            || run.color.is_some();
        if has_formatting {
            let id = (codes.len() + 1).to_string();
            parts.push(TranslationPart::Format {
                id: id.clone(),
                text,
            });
            codes.insert(id, run);
            return Ok(());
        }
        if let Some(TranslationPart::Text { text: prev }) = parts.last_mut() {
            prev.push_str(&text);
        } else {
            parts.push(TranslationPart::Text { text });
        }
        Ok(())
    };

    for run in runs {
        if run.note_id.is_some() || run.reference.is_some() || run.index_id.is_some() {
            append(run.clone(), true)?;
            continue;
        }
        let mut start = 0usize;
        for m in controls.find_iter(&run.text) {
            if m.start() > start {
                let mut r = run.clone();
                r.text = run.text[start..m.start()].to_string();
                append(r, false)?;
            }
            let mut mr = run.clone();
            mr.text = m.as_str().to_string();
            append(mr, true)?;
            start = m.end();
        }
        if start < run.text.len() {
            let mut r = run.clone();
            r.text = run.text[start..].to_string();
            append(r, false)?;
        }
    }
    Ok((parts, codes))
}

pub fn translation_text(
    parts: &[TranslationPart],
    codes: Option<&HashMap<String, StoryRun>>,
) -> String {
    parts
        .iter()
        .map(|part| match part {
            TranslationPart::Text { text } | TranslationPart::Format { text, .. } => text.as_str(),
            TranslationPart::Marker { id } => codes
                .and_then(|map| map.get(id))
                .map(|r| r.text.as_str())
                .unwrap_or("〔marker〕"),
        })
        .collect()
}

pub fn translation_catalog(state: &ProjectState) -> Result<Vec<TranslationGroup>, String> {
    let hidden_layers: HashSet<&str> = state
        .layers
        .iter()
        .filter(|l| !l.visible || l.printable == Some(false))
        .map(|l| l.id.as_str())
        .collect();
    let inactive_editions: HashSet<&str> = state
        .conditions
        .as_deref()
        .unwrap_or_default()
        .iter()
        .filter(|c| !c.visible)
        .map(|c| c.id.as_str())
        .collect();

    let mut locations: Vec<(&CanvasElement, Option<u32>)> = Vec::new();
    let mut loc_map: HashMap<&str, (&CanvasElement, Option<u32>)> = HashMap::new();
    for spread in &state.spreads {
        let pages: HashMap<&str, u32> = spread
            .pages
            .iter()
            .map(|p| (p.id.as_str(), p.page_number))
            .collect();
        for el in &spread.elements {
            let (pb, ed_only, np) = match el {
                CanvasElement::Text(e) => (
                    e.pasteboard == Some(true),
                    e.editorial_only == Some(true),
                    e.nonprinting == Some(true),
                ),
                CanvasElement::Image(e) => (
                    e.pasteboard == Some(true),
                    e.editorial_only == Some(true),
                    e.nonprinting == Some(true),
                ),
                CanvasElement::Shape(e) => (
                    e.pasteboard == Some(true),
                    e.editorial_only == Some(true),
                    e.nonprinting == Some(true),
                ),
                CanvasElement::Table(e) => (
                    e.pasteboard == Some(true),
                    e.editorial_only == Some(true),
                    e.nonprinting == Some(true),
                ),
                CanvasElement::Path(e) => (
                    e.pasteboard == Some(true),
                    e.editorial_only == Some(true),
                    e.nonprinting == Some(true),
                ),
            };
            if !pb && !ed_only && !np {
                let page = pages.get(el.page_id()).copied();
                locations.push((el, page));
                loc_map.insert(el.id(), (el, page));
            }
        }
    }

    let restricted = |el: &CanvasElement| -> Option<String> {
        let (lid, cid) = match el {
            CanvasElement::Text(e) => (e.layer_id.as_deref(), e.condition_id.as_deref()),
            CanvasElement::Image(e) => (e.layer_id.as_deref(), e.condition_id.as_deref()),
            CanvasElement::Shape(e) => (e.layer_id.as_deref(), e.condition_id.as_deref()),
            CanvasElement::Table(e) => (e.layer_id.as_deref(), e.condition_id.as_deref()),
            CanvasElement::Path(e) => (e.layer_id.as_deref(), e.condition_id.as_deref()),
        };
        if lid.is_some_and(|l| hidden_layers.contains(l)) {
            Some("hidden layer".into())
        } else if cid.is_some_and(|c| inactive_editions.contains(c)) {
            Some("inactive edition".into())
        } else {
            None
        }
    };

    let mut groups: Vec<TranslationGroup> = Vec::new();
    let mut group_idx: HashMap<String, usize> = HashMap::new();
    let mut unit_count = 0usize;

    fn ensure_group(
        groups: &mut Vec<TranslationGroup>,
        group_idx: &mut HashMap<String, usize>,
        id: String,
        label: String,
        page: Option<u32>,
        restr: Option<String>,
    ) -> usize {
        if let Some(&idx) = group_idx.get(&id) {
            return idx;
        }
        let idx = groups.len();
        groups.push(TranslationGroup {
            id: id.clone(),
            label,
            page,
            restricted: restr,
            units: Vec::new(),
        });
        group_idx.insert(id, idx);
        idx
    }

    fn push_unit(
        grp: &mut TranslationGroup,
        unit_count: &mut usize,
        address: TranslationAddress,
        label: String,
        source: Vec<TranslationPart>,
        codes: HashMap<String, StoryRun>,
        frame_id: Option<String>,
    ) -> Result<(), String> {
        let has_content = source.iter().any(|p| match p {
            TranslationPart::Marker { .. } => false,
            TranslationPart::Text { text } | TranslationPart::Format { text, .. } => {
                !text.trim().is_empty()
            }
        });
        if !has_content {
            return Ok(());
        }
        clean_text(&translation_text(&source, Some(&codes)))?;
        *unit_count += 1;
        if *unit_count > MAX_TRANSLATION_UNITS {
            return Err("This publication exceeds 12,000 translation units. Split it into chapters before exchanging translations.".into());
        }
        let key_payload = serde_json::to_string(&address).map_err(|e| e.to_string())?;
        grp.units.push(TranslationUnit {
            key: publication_id("u", &key_payload),
            address,
            group: grp.id.clone(),
            label,
            frame_id,
            page: grp.page,
            source,
            codes,
        });
        Ok(())
    }

    if !state.settings.title.trim().is_empty() {
        let g = ensure_group(
            &mut groups,
            &mut group_idx,
            "publication".into(),
            "Publication details".into(),
            None,
            None,
        );
        push_unit(
            &mut groups[g],
            &mut unit_count,
            TranslationAddress::Title,
            "Publication title".into(),
            vec![TranslationPart::Text {
                text: clean_text(&state.settings.title)?,
            }],
            HashMap::new(),
            None,
        )?;
    }

    for head in story_heads(state) {
        let gen_non_caption = head.generated.as_ref().is_some_and(|g| g.kind != "caption");
        let Some((head_el, head_page)) = loc_map.get(head.id.as_str()).copied() else {
            continue;
        };
        if gen_non_caption || head.data_binding.is_some() {
            continue;
        }
        let content = content_of(head);
        for (idx, para) in content.paragraphs.iter().enumerate() {
            let restr = restricted(head_el).or_else(|| {
                para.condition_id.as_deref().and_then(|cid| {
                    inactive_editions
                        .contains(cid)
                        .then(|| "inactive edition".into())
                })
            });
            let gid = publication_id(
                if restr.is_some() {
                    "restricted-story"
                } else {
                    "story"
                },
                &head.id,
            );
            let (parts, codes) = story_translation_parts(&para.runs)?;
            let preview: String = translation_text(&parts, Some(&codes))
                .trim()
                .chars()
                .take(75)
                .collect();
            let title = head
                .name
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(if preview.is_empty() {
                    "Story"
                } else {
                    &preview
                })
                .to_string();
            let g = ensure_group(&mut groups, &mut group_idx, gid, title, head_page, restr);
            push_unit(
                &mut groups[g],
                &mut unit_count,
                TranslationAddress::Paragraph {
                    frame_id: head.id.clone(),
                    index: idx,
                    paragraph_id: para.id.clone(),
                },
                format!("Paragraph {}", idx + 1),
                parts,
                codes,
                Some(head.id.clone()),
            )?;
        }
    }

    for (el, page) in &locations {
        match el {
            CanvasElement::Table(tbl) if tbl.prev_frame_id.is_none() => {
                let g = ensure_group(
                    &mut groups,
                    &mut group_idx,
                    publication_id("table", &tbl.id),
                    tbl.name
                        .as_deref()
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or("Table")
                        .to_string(),
                    *page,
                    restricted(el),
                );
                let grid = table_grid(&tbl.cells);
                for row_cells in grid {
                    for cell in row_cells {
                        push_unit(
                            &mut groups[g],
                            &mut unit_count,
                            TranslationAddress::Cell {
                                frame_id: tbl.id.clone(),
                                row: cell.row,
                                column: cell.column,
                            },
                            format!("Row {}, column {}", cell.row + 1, cell.column + 1),
                            vec![TranslationPart::Text {
                                text: clean_text(&cell.cell.text)?,
                            }],
                            HashMap::new(),
                            Some(tbl.id.clone()),
                        )?;
                    }
                }
            }
            CanvasElement::Image(img) => {
                let g = ensure_group(
                    &mut groups,
                    &mut group_idx,
                    publication_id("image", &img.id),
                    img.name
                        .as_deref()
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or("Image")
                        .to_string(),
                    *page,
                    restricted(el),
                );
                if let Some(alt) = &img.alt_text {
                    push_unit(
                        &mut groups[g],
                        &mut unit_count,
                        TranslationAddress::Image {
                            frame_id: img.id.clone(),
                            field: "altText".into(),
                        },
                        "Image description".into(),
                        vec![TranslationPart::Text {
                            text: clean_text(alt)?,
                        }],
                        HashMap::new(),
                        Some(img.id.clone()),
                    )?;
                }
                if let Some(cap) = &img.caption {
                    push_unit(
                        &mut groups[g],
                        &mut unit_count,
                        TranslationAddress::Image {
                            frame_id: img.id.clone(),
                            field: "caption".into(),
                        },
                        "Image caption".into(),
                        vec![TranslationPart::Text {
                            text: clean_text(cap)?,
                        }],
                        HashMap::new(),
                        Some(img.id.clone()),
                    )?;
                }
            }
            CanvasElement::Text(t) if t.generated.as_ref().is_some_and(|g| g.kind == "caption") => {
                let title = t.generated.as_ref().map(|g| g.title.as_str()).unwrap_or("");
                let g = ensure_group(
                    &mut groups,
                    &mut group_idx,
                    publication_id("caption", &t.id),
                    "Generated caption".into(),
                    *page,
                    restricted(el),
                );
                push_unit(
                    &mut groups[g],
                    &mut unit_count,
                    TranslationAddress::Caption {
                        frame_id: t.id.clone(),
                    },
                    "Caption wording".into(),
                    vec![TranslationPart::Text {
                        text: clean_text(title)?,
                    }],
                    HashMap::new(),
                    Some(t.id.clone()),
                )?;
            }
            _ => {}
        }
    }

    if !state.settings.footnotes.is_empty() {
        let mut seen = HashSet::new();
        for note in &state.settings.footnotes {
            if !seen.insert(note.id.as_str()) {
                return Err("Repair duplicate note IDs before exchanging translations.".into());
            }
            let Some(el_id) = &note.element_id else {
                continue;
            };
            let Some((el, page)) = loc_map.get(el_id.as_str()).copied() else {
                continue;
            };
            let kind_label = if note.kind.as_deref() == Some("endnote") {
                "Endnote"
            } else {
                "Footnote"
            };
            let g = ensure_group(
                &mut groups,
                &mut group_idx,
                publication_id("note", &note.id),
                format!("{kind_label} {}", note.number),
                page,
                restricted(el),
            );
            push_unit(
                &mut groups[g],
                &mut unit_count,
                TranslationAddress::Note {
                    note_id: note.id.clone(),
                },
                kind_label.into(),
                vec![TranslationPart::Text {
                    text: clean_text(&note.text)?,
                }],
                HashMap::new(),
                Some(el_id.clone()),
            )?;
        }
    }

    Ok(groups.into_iter().filter(|g| !g.units.is_empty()).collect())
}

fn escape_xml(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn parts_xml(parts: &[TranslationPart], codes: &HashMap<String, StoryRun>, source: bool) -> String {
    parts
        .iter()
        .map(|part| match part {
            TranslationPart::Text { text } => escape_xml(text),
            TranslationPart::Format { id, text } => {
                let policy = if source {
                    r#" canCopy="no" canDelete="no""#
                } else {
                    ""
                };
                format!(
                    r#"<pc id="{}"{policy}>{}</pc>"#,
                    escape_xml(id),
                    escape_xml(text)
                )
            }
            TranslationPart::Marker { id } => {
                let policy = if source {
                    r#" canCopy="no" canDelete="no""#
                } else {
                    ""
                };
                let disp = if source {
                    let run = codes.get(id);
                    let label = if run.is_some_and(|r| r.note_id.is_some()) {
                        "Note marker"
                    } else if run.is_some_and(|r| r.reference.is_some()) {
                        "Cross-reference"
                    } else if run.is_some_and(|r| r.index_id.is_some()) {
                        "Index marker"
                    } else {
                        "Publication field"
                    };
                    format!(r#" disp="{label}""#)
                } else {
                    String::new()
                };
                format!(r#"<ph id="{}"{policy}{disp}/>"#, escape_xml(id))
            }
        })
        .collect()
}

pub fn write_translation_exchange(
    groups: &[TranslationGroup],
    source: &str,
    target: &str,
    translations: &HashMap<String, Vec<TranslationPart>>,
) -> Result<String, String> {
    let source_lang = language_tag(source)?;
    let target_lang = language_tag(target)?;
    if source_lang == target_lang {
        return Err("Choose a target language different from the source.".into());
    }
    if !groups.iter().any(|g| !g.units.is_empty()) {
        return Err("Select at least one group to translate.".into());
    }
    let mut entries = String::new();
    for group in groups {
        entries.push_str(&format!("<group id=\"{}\">\n", escape_xml(&group.id)));
        for unit in &group.units {
            let source_xml = parts_xml(&unit.source, &unit.codes, true);
            let target_xml = match translations.get(&unit.key) {
                Some(tgt) => format!(
                    "<target xml:space=\"preserve\">{}</target>",
                    parts_xml(tgt, &unit.codes, false)
                ),
                None => String::new(),
            };
            let state_attr = if target_xml.is_empty() {
                ""
            } else {
                r#" state="reviewed""#
            };
            let mut ctx_parts = vec![group.label.as_str(), unit.label.as_str()];
            let page_str;
            if let Some(p) = unit.page {
                page_str = format!("Page {p}");
                ctx_parts.push(&page_str);
            }
            let ctx = ctx_parts.join(" · ");
            entries.push_str(&format!(
                "<unit id=\"{}\" canResegment=\"no\"><notes><note>{}</note></notes><segment id=\"s1\"{state_attr}><source xml:space=\"preserve\">{source_xml}</source>{target_xml}</segment></unit>\n",
                escape_xml(&unit.key),
                escape_xml(&ctx),
            ));
        }
        entries.push_str("</group>\n");
    }
    let out = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<xliff xmlns=\"{XLIFF_NAMESPACE}\" version=\"2.0\" srcLang=\"{source_lang}\" trgLang=\"{target_lang}\">\n<file id=\"recto-publication\">\n{entries}</file>\n</xliff>\n"
    );
    if out.len() > MAX_XLIFF_BYTES {
        return Err("The XLIFF exceeds 16 MiB. Export smaller selections.".into());
    }
    Ok(out)
}

#[derive(Debug, Clone)]
pub struct ReturnedUnit {
    pub key: String,
    pub source: Vec<TranslationPart>,
    pub target: Option<Vec<TranslationPart>>,
    pub target_error: Option<String>,
    pub state: String,
}

#[derive(Debug, Clone)]
pub struct ReturnedTranslation {
    pub source_language: String,
    pub target_language: String,
    pub units: Vec<ReturnedUnit>,
}

fn parse_inline_parts(container: roxmltree::Node<'_, '_>) -> Result<Vec<TranslationPart>, String> {
    let mut parts: Vec<TranslationPart> = Vec::new();
    for child in container.children() {
        if child.is_text() {
            let txt = child.text().unwrap_or("");
            if !txt.is_empty() {
                if let Some(TranslationPart::Text { text }) = parts.last_mut() {
                    text.push_str(txt);
                } else {
                    parts.push(TranslationPart::Text {
                        text: txt.to_string(),
                    });
                }
            }
            continue;
        }
        if child.is_comment() {
            continue;
        }
        if !child.is_element() {
            return Err("Unsupported inline content in the translation.".into());
        }
        let tag = child.tag_name();
        if tag.namespace() != Some(XLIFF_NAMESPACE) || (tag.name() != "ph" && tag.name() != "pc") {
            return Err("Preserve the original inline codes. This exchange supports the XLIFF pc and ph elements.".into());
        }
        let id = child.attribute("id").unwrap_or("");
        if id.is_empty()
            || child.children().any(|c| c.is_element())
            || child.has_attribute("copyOf")
        {
            return Err("An inline code was changed, copied or nested.".into());
        }
        if tag.name() == "ph" {
            if child.text().is_some_and(|t| !t.is_empty()) {
                return Err("A protected marker contains unexpected text.".into());
            }
            parts.push(TranslationPart::Marker { id: id.to_string() });
        } else {
            parts.push(TranslationPart::Format {
                id: id.to_string(),
                text: child.text().unwrap_or("").to_string(),
            });
        }
    }
    if translation_text(&parts, None).chars().count() > MAX_UNIT_LENGTH {
        return Err("A translation unit exceeds 24,000 characters.".into());
    }
    Ok(parts)
}

pub fn read_translation_exchange(xml: &str) -> Result<ReturnedTranslation, String> {
    if xml.len() > MAX_XLIFF_BYTES {
        return Err("Choose an XLIFF smaller than 16 MiB.".into());
    }
    let upper = xml.to_ascii_uppercase();
    if upper.contains("<!DOCTYPE") || upper.contains("<!ENTITY") {
        return Err("XLIFF files cannot contain document type or entity declarations.".into());
    }
    let doc = Document::parse(xml)
        .map_err(|_| "Choose a well-formed XLIFF 2.0 file exported from Recto.".to_string())?;
    let root = doc.root_element();
    if root.tag_name().name() != "xliff"
        || root.tag_name().namespace() != Some(XLIFF_NAMESPACE)
        || root.attribute("version") != Some("2.0")
    {
        return Err("Choose a well-formed XLIFF 2.0 file exported from Recto.".into());
    }
    let source_language = language_tag(root.attribute("srcLang").unwrap_or(""))?;
    let target_language = language_tag(root.attribute("trgLang").unwrap_or(""))?;
    if source_language == target_language {
        return Err("The XLIFF source and target languages match.".into());
    }

    let files: Vec<_> = root
        .children()
        .filter(|n| {
            n.is_element()
                && n.tag_name().namespace() == Some(XLIFF_NAMESPACE)
                && n.tag_name().name() == "file"
        })
        .collect();
    if files.len() != 1 || files[0].attribute("id") != Some("recto-publication") {
        return Err("Choose a Recto exchange with its original file ID.".into());
    }

    let mut stack: Vec<_> = files[0].children().filter(|n| n.is_element()).collect();
    stack.reverse();
    let mut visited = 0usize;
    let mut seen_keys = HashSet::new();
    let mut units = Vec::new();

    while let Some(node) = stack.pop() {
        visited += 1;
        if visited > MAX_TRANSLATION_UNITS * 4 {
            return Err("The XLIFF has too many groups or units.".into());
        }
        if node.tag_name().namespace() != Some(XLIFF_NAMESPACE) {
            continue;
        }
        match node.tag_name().name() {
            "group" => {
                let mut kids: Vec<_> = node.children().filter(|n| n.is_element()).collect();
                kids.reverse();
                stack.extend(kids);
            }
            "unit" => {
                if units.len() >= MAX_TRANSLATION_UNITS {
                    return Err("The XLIFF exceeds 12,000 units.".into());
                }
                let key = node.attribute("id").unwrap_or("");
                if !key.starts_with("u-") || key.len() < 4 || !seen_keys.insert(key.to_string()) {
                    return Err("The XLIFF contains an invalid or duplicate unit ID.".into());
                }
                let segments: Vec<_> = node
                    .children()
                    .filter(|n| {
                        n.is_element()
                            && n.tag_name().namespace() == Some(XLIFF_NAMESPACE)
                            && n.tag_name().name() == "segment"
                    })
                    .collect();
                let has_ignorable = node.children().any(|n| {
                    n.is_element()
                        && n.tag_name().namespace() == Some(XLIFF_NAMESPACE)
                        && n.tag_name().name() == "ignorable"
                });
                if segments.len() != 1 || has_ignorable {
                    return Err("Keep each Recto unit in its original single segment.".into());
                }
                let seg = segments[0];
                let sources: Vec<_> = seg
                    .children()
                    .filter(|n| {
                        n.is_element()
                            && n.tag_name().namespace() == Some(XLIFF_NAMESPACE)
                            && n.tag_name().name() == "source"
                    })
                    .collect();
                let targets: Vec<_> = seg
                    .children()
                    .filter(|n| {
                        n.is_element()
                            && n.tag_name().namespace() == Some(XLIFF_NAMESPACE)
                            && n.tag_name().name() == "target"
                    })
                    .collect();
                if sources.len() != 1 || targets.len() > 1 {
                    return Err("Each unit must have one source and at most one target.".into());
                }
                let status = seg.attribute("state").unwrap_or("initial");
                if !matches!(status, "initial" | "translated" | "reviewed" | "final") {
                    return Err("An XLIFF segment has an invalid state.".into());
                }
                let source = parse_inline_parts(sources[0])?;
                let (target, target_error) = match targets.first() {
                    Some(t) => match parse_inline_parts(*t) {
                        Ok(parts) => (Some(parts), None),
                        Err(err) => (None, Some(err)),
                    },
                    None => (None, None),
                };
                units.push(ReturnedUnit {
                    key: key.to_string(),
                    source,
                    target,
                    target_error,
                    state: status.to_string(),
                });
            }
            _ => {}
        }
    }
    if units.is_empty() {
        return Err("The XLIFF contains no translation units.".into());
    }
    Ok(ReturnedTranslation {
        source_language,
        target_language,
        units,
    })
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MemoryPair {
    pub source: String,
    pub targets: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TranslationMemory {
    pub version: u32,
    pub source_language: String,
    pub target_language: String,
    pub entries: Vec<MemoryPair>,
}

pub fn read_translation_memory(json_str: &str) -> Result<TranslationMemory, String> {
    if json_str.len() > MAX_MEMORY_BYTES {
        return Err("Choose a memory file smaller than 8 MiB.".into());
    }
    let parsed: TranslationMemory = serde_json::from_str(json_str)
        .map_err(|_| "Choose a valid Recto translation memory.".to_string())?;
    if parsed.version != 1 || parsed.entries.len() > MAX_MEMORY_ENTRIES {
        return Err("Choose a valid Recto translation memory.".into());
    }
    let src_lang = language_tag(&parsed.source_language)?;
    let tgt_lang = language_tag(&parsed.target_language)?;
    if src_lang == tgt_lang {
        return Err("Choose two different languages for the translation memory.".into());
    }
    let mut sources = HashSet::new();
    let mut entries = Vec::with_capacity(parsed.entries.len());
    for entry in parsed.entries {
        if entry.source.trim().is_empty()
            || entry.targets.is_empty()
            || entry.targets.len() > MAX_ALTERNATIVES
            || entry.targets.iter().any(|t| t.trim().is_empty())
        {
            return Err("A translation memory entry is invalid.".into());
        }
        let s = clean_text(&entry.source)?;
        if !sources.insert(s.clone()) {
            return Err("A translation memory contains duplicate source entries.".into());
        }
        let mut unique_targets = Vec::new();
        let mut seen_t = HashSet::new();
        for t in entry.targets {
            let ct = clean_text(&t)?;
            if seen_t.insert(ct.clone()) {
                unique_targets.push(ct);
            }
        }
        entries.push(MemoryPair {
            source: s,
            targets: unique_targets,
        });
    }
    Ok(TranslationMemory {
        version: 1,
        source_language: src_lang,
        target_language: tgt_lang,
        entries,
    })
}

pub fn combine_translation_memories(
    current: &TranslationMemory,
    incoming: &TranslationMemory,
) -> Result<TranslationMemory, String> {
    if current.source_language != incoming.source_language
        || current.target_language != incoming.target_language
    {
        return Err("Both memories must use the same source and target languages.".into());
    }
    let mut merged: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for e in &current.entries {
        merged
            .entry(e.source.clone())
            .or_default()
            .extend(e.targets.iter().cloned());
    }
    for e in &incoming.entries {
        let set = merged.entry(e.source.clone()).or_default();
        set.extend(e.targets.iter().cloned());
        if set.len() > MAX_ALTERNATIVES {
            return Err(
                "Resolve older conflicting translations before merging more alternatives.".into(),
            );
        }
    }
    if merged.len() > MAX_MEMORY_ENTRIES {
        return Err("The combined translation memory exceeds 6,000 entries.".into());
    }
    Ok(TranslationMemory {
        version: 1,
        source_language: current.source_language.clone(),
        target_language: current.target_language.clone(),
        entries: merged
            .into_iter()
            .map(|(source, targets)| MemoryPair {
                source,
                targets: targets.into_iter().collect(),
            })
            .collect(),
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlossaryEntry {
    pub source: String,
    pub target: String,
}

pub fn parse_translation_glossary(value: &str) -> Result<Vec<GlossaryEntry>, String> {
    if value.chars().count() > 24_000 {
        return Err("Use a glossary smaller than 24,000 characters.".into());
    }
    let mut terms = HashMap::new();
    let mut ordered = Vec::new();
    for (idx, line) in value.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let delim = if line.contains('\t') { '\t' } else { '→' };
        let parts: Vec<&str> = line.split(delim).map(str::trim).collect();
        if parts.len() != 2
            || parts
                .iter()
                .any(|p| p.is_empty() || p.chars().count() > 120)
        {
            return Err(format!(
                "Glossary line {} needs one source term and one preferred translation.",
                idx + 1
            ));
        }
        if terms.contains_key(parts[0]) {
            return Err(format!("Glossary line {} repeats a source term.", idx + 1));
        }
        terms.insert(parts[0].to_string(), parts[1].to_string());
        ordered.push(GlossaryEntry {
            source: parts[0].to_string(),
            target: parts[1].to_string(),
        });
        if ordered.len() > 150 {
            return Err("Use up to 150 glossary terms.".into());
        }
    }
    Ok(ordered)
}

pub fn apply_translated_text_to_frame(frame: &mut TextElement, target: &str) {
    let content: StoryContent = plain_story(target, frame.paragraph_style_id.as_deref());
    frame.story_content = Some(content.clone());
    frame.text_content = Some(content);
    frame.raw_story_text = Some(target.to_string());
    frame.text = target.to_string();
}

#[derive(Debug, Clone, Default)]
pub struct XliffApplyReport {
    pub applied_count: usize,
    pub blocked_count: usize,
}

fn runs_from_parts(parts: &[TranslationPart], codes: &HashMap<String, StoryRun>) -> Vec<StoryRun> {
    let mut out = Vec::with_capacity(parts.len());
    for part in parts {
        match part {
            TranslationPart::Text { text } => {
                if !text.is_empty() {
                    out.push(StoryRun {
                        text: text.clone(),
                        ..Default::default()
                    });
                }
            }
            TranslationPart::Format { id, text } => {
                let mut run = codes.get(id).cloned().unwrap_or_default();
                run.text = text.clone();
                out.push(run);
            }
            TranslationPart::Marker { id } => {
                if let Some(run) = codes.get(id) {
                    out.push(run.clone());
                }
            }
        }
    }
    if out.is_empty() {
        out.push(StoryRun::default());
    }
    out
}

pub fn apply_xliff_exchange(
    state: &mut ProjectState,
    xml: &str,
    filter_keys: Option<&HashSet<String>>,
) -> Result<XliffApplyReport, String> {
    let returned = read_translation_exchange(xml)?;
    let groups = translation_catalog(state)?;
    let mut by_key: HashMap<String, (bool, TranslationAddress, HashMap<String, StoryRun>)> =
        HashMap::new();
    for g in groups {
        let is_restricted = g.restricted.is_some();
        for u in g.units {
            by_key.insert(u.key, (is_restricted, u.address, u.codes));
        }
    }

    let mut report = XliffApplyReport::default();
    for ru in returned.units {
        if filter_keys.is_some_and(|keys| !keys.contains(&ru.key)) {
            continue;
        }
        if ru.target_error.is_some() {
            report.blocked_count += 1;
            continue;
        }
        let Some(tgt_parts) = ru.target else {
            continue;
        };
        let Some((is_restricted, addr, codes)) = by_key.get(&ru.key) else {
            report.blocked_count += 1;
            continue;
        };
        if *is_restricted {
            report.blocked_count += 1;
            continue;
        }

        let mut applied = false;
        match addr {
            TranslationAddress::Title => {
                state.settings.title = translation_text(&tgt_parts, Some(codes));
                applied = true;
            }
            TranslationAddress::Note { note_id } => {
                let txt = translation_text(&tgt_parts, Some(codes));
                for n in &mut state.settings.footnotes {
                    if &n.id == note_id {
                        n.text = txt.clone();
                        applied = true;
                    }
                }
            }
            TranslationAddress::Image { frame_id, field } => {
                let txt = translation_text(&tgt_parts, Some(codes));
                for sp in &mut state.spreads {
                    for el in &mut sp.elements {
                        if let CanvasElement::Image(img) = el {
                            if &img.id == frame_id {
                                if field == "caption" {
                                    img.caption = Some(txt.clone());
                                } else {
                                    img.alt_text = Some(txt.clone());
                                }
                                applied = true;
                            }
                        }
                    }
                }
            }
            TranslationAddress::Caption { frame_id } => {
                let txt = translation_text(&tgt_parts, Some(codes));
                for sp in &mut state.spreads {
                    for el in &mut sp.elements {
                        if let CanvasElement::Text(t) = el {
                            if &t.id == frame_id {
                                if let Some(ref mut g) = t.generated {
                                    g.title = txt.clone();
                                }
                                apply_translated_text_to_frame(t, &txt);
                                applied = true;
                            }
                        }
                    }
                }
            }
            TranslationAddress::Paragraph {
                frame_id,
                index,
                paragraph_id,
            } => {
                let new_runs = runs_from_parts(&tgt_parts, codes);
                'outer: for sp in &mut state.spreads {
                    for el in &mut sp.elements {
                        if let CanvasElement::Text(t) = el {
                            if &t.id == frame_id {
                                let mut content = content_of(t);
                                let target_idx = paragraph_id
                                    .as_deref()
                                    .and_then(|pid| {
                                        content
                                            .paragraphs
                                            .iter()
                                            .position(|p| p.id.as_deref() == Some(pid))
                                    })
                                    .unwrap_or(*index);
                                if let Some(para) = content.paragraphs.get_mut(target_idx) {
                                    para.runs = new_runs;
                                    let plain = crate::story::story_text(&content);
                                    t.story_content = Some(content.clone());
                                    t.text_content = Some(content);
                                    t.raw_story_text = Some(plain.clone());
                                    t.text = plain;
                                    applied = true;
                                }
                                break 'outer;
                            }
                        }
                    }
                }
            }
            TranslationAddress::Parent {
                parent_id,
                frame_id,
                index,
            } => {
                let new_runs = runs_from_parts(&tgt_parts, codes);
                'master: for ms in &mut state.master_spreads {
                    if &ms.id != parent_id {
                        continue;
                    }
                    for el in &mut ms.elements {
                        if let CanvasElement::Text(t) = el {
                            if &t.id == frame_id {
                                let mut content = content_of(t);
                                if let Some(para) = content.paragraphs.get_mut(*index) {
                                    para.runs = new_runs;
                                    let plain = crate::story::story_text(&content);
                                    t.story_content = Some(content.clone());
                                    t.text_content = Some(content);
                                    t.raw_story_text = Some(plain.clone());
                                    t.text = plain;
                                    applied = true;
                                }
                                break 'master;
                            }
                        }
                    }
                }
            }
            TranslationAddress::Cell {
                frame_id,
                row,
                column,
            } => {
                let txt = translation_text(&tgt_parts, Some(codes));
                'tbl: for sp in &mut state.spreads {
                    for el in &mut sp.elements {
                        if let CanvasElement::Table(tbl) = el {
                            if &tbl.id == frame_id {
                                if let Some(cell) =
                                    tbl.cells.get_mut(*row).and_then(|r| r.get_mut(*column))
                                {
                                    cell.text = txt;
                                    applied = true;
                                }
                                break 'tbl;
                            }
                        }
                    }
                }
            }
        }
        if applied {
            report.applied_count += 1;
        } else {
            report.blocked_count += 1;
        }
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::defaults::initial_editorial_state;

    #[test]
    fn generates_and_roundtrips_xliff_translation_exchange() {
        let state = initial_editorial_state();
        let catalog = translation_catalog(&state).unwrap();
        assert!(!catalog.is_empty());

        let mut translations = HashMap::new();
        translations.insert(
            catalog[0].units[0].key.clone(),
            vec![TranslationPart::Text {
                text: "Titre traduit".into(),
            }],
        );
        let xml = write_translation_exchange(&catalog, "en-US", "fr-FR", &translations).unwrap();
        let returned = read_translation_exchange(&xml).unwrap();
        assert_eq!(returned.source_language, "en-US");
        assert_eq!(returned.target_language, "fr-FR");
        assert_eq!(
            returned.units.len(),
            catalog.iter().map(|g| g.units.len()).sum::<usize>()
        );
        assert!(returned.units[0].target.is_some());
    }
}
