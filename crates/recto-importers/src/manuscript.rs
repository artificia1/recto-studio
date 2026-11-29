use pulldown_cmark::{Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use roxmltree::{Document, Node};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::io::{Cursor, Read};
use zip::ZipArchive;

use recto_core::model::types::{StoryContent, StoryParagraph, StoryRun};
use recto_core::story::{compact_runs, plain_story, story_text};

use crate::indd::{is_indd_buffer, parse_indd_metadata, InddMetadata};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedNote {
    pub id: String,
    pub kind: String,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IngestedStory {
    pub formatted_text: String,
    pub word_count: usize,
    pub content: StoryContent,
    pub detected_style_id: String,
    pub warnings: Vec<String>,
    pub notes: Vec<ImportedNote>,
    pub indd_metadata: Option<InddMetadata>,
}

pub fn parse_xml_manuscript(xml: &str) -> Result<IngestedStory, String> {
    let document =
        Document::parse(xml).map_err(|error| format!("Invalid manuscript XML: {error}"))?;
    let mut paragraphs = Vec::new();
    for node in document.descendants().filter(Node::is_element) {
        let style = match node.tag_name().name().to_ascii_lowercase().as_str() {
            "title" | "h1" => "style-chapter",
            "subtitle" | "h2" | "h3" | "h4" | "h5" | "h6" | "head" => "style-subhead",
            "p" | "para" | "paragraph" | "item" => "style-body",
            _ => continue,
        };
        let text = node
            .descendants()
            .filter(Node::is_text)
            .filter_map(|child| child.text())
            .collect::<String>();
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if !text.is_empty() {
            paragraphs.push(StoryParagraph {
                style_id: Some(style.into()),
                runs: vec![StoryRun {
                    text,
                    ..Default::default()
                }],
                ..Default::default()
            });
        }
    }
    if paragraphs.is_empty() {
        return Err("XML manuscript needs title, heading, or paragraph elements.".into());
    }
    let content = StoryContent {
        version: 1,
        paragraphs,
    };
    let formatted_text = story_text(&content);
    Ok(IngestedStory {
        word_count: formatted_text.split_whitespace().count(),
        formatted_text,
        content,
        detected_style_id: "style-body".into(),
        warnings: Vec::new(),
        notes: Vec::new(),
        indd_metadata: None,
    })
}

fn suggested_style(source_style: &str) -> String {
    let lower = source_style.to_ascii_lowercase();
    if lower.contains("heading 1") || lower.contains("title") || lower == "h1" {
        "style-chapter".into()
    } else if lower.contains("heading 2") || lower.contains("subtitle") || lower == "h2" {
        "style-subhead".into()
    } else if lower.contains("quote") || lower.contains("pull") {
        "style-pullquote".into()
    } else if lower.contains("caption") {
        "style-caption".into()
    } else {
        "style-body".into()
    }
}

fn word_count(text: &str) -> usize {
    text.split_whitespace().count()
}

pub fn parse_markdown_content(markdown: &str) -> IngestedStory {
    let clean = markdown.replace("\r\n", "\n").replace('\r', "\n");
    let mut opts = Options::empty();
    opts.insert(Options::ENABLE_STRIKETHROUGH);
    opts.insert(Options::ENABLE_TABLES);
    let parser = Parser::new_ext(&clean, opts);

    let mut paragraphs: Vec<StoryParagraph> = Vec::new();
    let mut current_runs: Vec<StoryRun> = Vec::new();
    let mut current_style = String::from("Body");
    let mut bold = false;
    let mut italic = false;
    let mut warnings = Vec::new();

    let flush = |runs: &mut Vec<StoryRun>, style: &str, out: &mut Vec<StoryParagraph>| {
        let taken = std::mem::take(runs);
        let merged = compact_runs(taken);
        if !merged.is_empty() && !(merged.len() == 1 && merged[0].text.is_empty()) {
            out.push(StoryParagraph {
                style_id: Some(suggested_style(style)),
                source_style: Some(style.to_string()),
                runs: merged,
                ..Default::default()
            });
        }
    };

    for event in parser {
        match event {
            Event::Start(Tag::Heading { level, .. }) => {
                flush(&mut current_runs, &current_style, &mut paragraphs);
                current_style = format!(
                    "Heading {}",
                    match level {
                        HeadingLevel::H1 => 1,
                        HeadingLevel::H2 => 2,
                        HeadingLevel::H3 => 3,
                        HeadingLevel::H4 => 4,
                        HeadingLevel::H5 => 5,
                        HeadingLevel::H6 => 6,
                    }
                );
                bold = true;
            }
            Event::End(TagEnd::Heading(_)) => {
                bold = false;
                flush(&mut current_runs, &current_style, &mut paragraphs);
                current_style = "Body".into();
            }
            Event::Start(Tag::Paragraph) => {}
            Event::End(TagEnd::Paragraph) => {
                flush(&mut current_runs, &current_style, &mut paragraphs);
                current_style = "Body".into();
            }
            Event::Start(Tag::BlockQuote(_)) => {
                current_style = "Quote".into();
            }
            Event::End(TagEnd::BlockQuote(_)) => {
                flush(&mut current_runs, &current_style, &mut paragraphs);
                current_style = "Body".into();
            }
            Event::Start(Tag::Strong) => bold = true,
            Event::End(TagEnd::Strong) => bold = false,
            Event::Start(Tag::Emphasis) => italic = true,
            Event::End(TagEnd::Emphasis) => italic = false,
            Event::Text(t) | Event::Code(t) => {
                current_runs.push(StoryRun {
                    text: t.into_string(),
                    bold: bold.then_some(true),
                    italic: italic.then_some(true),
                    ..Default::default()
                });
            }
            Event::SoftBreak => current_runs.push(StoryRun {
                text: " ".into(),
                bold: bold.then_some(true),
                italic: italic.then_some(true),
                ..Default::default()
            }),
            Event::HardBreak => current_runs.push(StoryRun {
                text: "\n".into(),
                ..Default::default()
            }),
            Event::Rule => {
                flush(&mut current_runs, &current_style, &mut paragraphs);
                paragraphs.push(StoryParagraph {
                    style_id: Some("style-body".into()),
                    source_style: Some("Scene break".into()),
                    runs: vec![StoryRun {
                        text: "* * *".into(),
                        ..Default::default()
                    }],
                    ..Default::default()
                });
            }
            Event::Start(Tag::Table(_)) => {
                warnings.push("Markdown tables were flattened into paragraphs.".into());
            }
            _ => {}
        }
    }
    flush(&mut current_runs, &current_style, &mut paragraphs);
    if paragraphs.is_empty() {
        paragraphs.push(StoryParagraph {
            style_id: Some("style-body".into()),
            runs: vec![StoryRun::default()],
            ..Default::default()
        });
    }

    let content = StoryContent {
        version: 1,
        paragraphs,
    };
    let formatted_text = story_text(&content);
    let wc = word_count(&formatted_text);
    IngestedStory {
        formatted_text,
        word_count: wc,
        detected_style_id: content
            .paragraphs
            .first()
            .and_then(|p| p.style_id.clone())
            .unwrap_or_else(|| "style-body".into()),
        content,
        warnings,
        notes: Vec::new(),
        indd_metadata: None,
    }
}

#[derive(Default, Clone)]
struct DocxMarks {
    bold: Option<bool>,
    italic: Option<bool>,
    underline: Option<bool>,
    font_family: Option<String>,
    font_size_pt: Option<f64>,
    color: Option<String>,
}

fn read_zip_utf8(archive: &mut ZipArchive<Cursor<&[u8]>>, name: &str) -> Option<String> {
    let mut f = archive.by_name(name).ok()?;
    let mut out = String::new();
    f.read_to_string(&mut out).ok()?;
    Some(out)
}

fn attr_val<'a>(node: Node<'a, 'a>, attr: &str) -> Option<&'a str> {
    node.attributes()
        .find(|a| a.name() == attr || a.name().ends_with(&format!(":{attr}")))
        .map(|a| a.value())
}

fn parse_rpr(rpr: Option<Node<'_, '_>>) -> DocxMarks {
    let Some(rpr) = rpr else {
        return DocxMarks::default();
    };
    let mut marks = DocxMarks::default();
    for ch in rpr.children().filter(|n| n.is_element()) {
        match ch.tag_name().name() {
            "b" => {
                let off = attr_val(ch, "val") == Some("0") || attr_val(ch, "val") == Some("false");
                marks.bold = Some(!off);
            }
            "i" => {
                let off = attr_val(ch, "val") == Some("0") || attr_val(ch, "val") == Some("false");
                marks.italic = Some(!off);
            }
            "u" => {
                let off = attr_val(ch, "val") == Some("none");
                marks.underline = Some(!off);
            }
            "rFonts" => {
                if let Some(f) = attr_val(ch, "ascii").or_else(|| attr_val(ch, "hAnsi")) {
                    marks.font_family = Some(f.to_string());
                }
            }
            "sz" => {
                if let Some(hp) = attr_val(ch, "val").and_then(|v| v.parse::<f64>().ok()) {
                    marks.font_size_pt = Some(hp / 2.0);
                }
            }
            "color" => {
                if let Some(c) = attr_val(ch, "val") {
                    if c != "auto" && c.len() == 6 && c.bytes().all(|b| b.is_ascii_hexdigit()) {
                        marks.color = Some(format!("#{c}"));
                    }
                }
            }
            _ => {}
        }
    }
    marks
}

fn merge_marks(base: &DocxMarks, over: &DocxMarks) -> DocxMarks {
    DocxMarks {
        bold: over.bold.or(base.bold),
        italic: over.italic.or(base.italic),
        underline: over.underline.or(base.underline),
        font_family: over
            .font_family
            .clone()
            .or_else(|| base.font_family.clone()),
        font_size_pt: over.font_size_pt.or(base.font_size_pt),
        color: over.color.clone().or_else(|| base.color.clone()),
    }
}

pub fn parse_docx_content(bytes: &[u8]) -> Result<IngestedStory, String> {
    let mut archive = ZipArchive::new(Cursor::new(bytes))
        .map_err(|_| "Could not open DOCX archive.".to_string())?;
    let doc_xml = read_zip_utf8(&mut archive, "word/document.xml")
        .ok_or("Missing word/document.xml in DOCX file.")?;
    let styles_xml = read_zip_utf8(&mut archive, "word/styles.xml");

    let mut style_defs: HashMap<String, (String, Option<String>, DocxMarks)> = HashMap::new();
    if let Some(sxml) = &styles_xml {
        if let Ok(sdoc) = Document::parse(sxml) {
            for node in sdoc
                .descendants()
                .filter(|n| n.is_element() && n.tag_name().name() == "style")
            {
                if let Some(sid) = attr_val(node, "styleId") {
                    let name = node
                        .children()
                        .find(|c| c.is_element() && c.tag_name().name() == "name")
                        .and_then(|c| attr_val(c, "val"))
                        .unwrap_or(sid)
                        .to_string();
                    let base = node
                        .children()
                        .find(|c| c.is_element() && c.tag_name().name() == "basedOn")
                        .and_then(|c| attr_val(c, "val"))
                        .map(str::to_string);
                    let rpr = node
                        .children()
                        .find(|c| c.is_element() && c.tag_name().name() == "rPr");
                    style_defs.insert(sid.to_string(), (name, base, parse_rpr(rpr)));
                }
            }
        }
    }

    let resolve_marks = |style_id: Option<&str>| -> DocxMarks {
        let mut chain = Vec::new();
        let mut seen = HashSet::new();
        let mut cur = style_id.map(str::to_string);
        while let Some(id) = cur {
            if !seen.insert(id.clone()) || chain.len() > 16 {
                break;
            }
            if let Some((_, base, marks)) = style_defs.get(&id) {
                chain.push(marks.clone());
                cur = base.clone();
            } else {
                break;
            }
        }
        let mut out = DocxMarks::default();
        for m in chain.into_iter().rev() {
            out = merge_marks(&out, &m);
        }
        out
    };

    let mut note_bodies: HashMap<String, String> = HashMap::new();
    let mut warnings = Vec::new();
    for kind in ["footnote", "endnote"] {
        let fname = format!("word/{kind}s.xml");
        if let Some(nxml) = read_zip_utf8(&mut archive, &fname) {
            if let Ok(ndoc) = Document::parse(&nxml) {
                for node in ndoc
                    .descendants()
                    .filter(|n| n.is_element() && n.tag_name().name() == kind)
                {
                    if attr_val(node, "type").is_some_and(|t| t != "normal") {
                        continue;
                    }
                    let Some(nid) = attr_val(node, "id") else {
                        continue;
                    };
                    if nid.parse::<i64>().unwrap_or(-1) < 0 {
                        continue;
                    }
                    let mut p_texts = Vec::new();
                    for p in node
                        .descendants()
                        .filter(|n| n.is_element() && n.tag_name().name() == "p")
                    {
                        let txt: String = p
                            .descendants()
                            .filter(|t| t.is_element() && t.tag_name().name() == "t")
                            .filter_map(|t| t.text())
                            .collect();
                        p_texts.push(txt);
                    }
                    note_bodies.insert(format!("{kind}:{nid}"), p_texts.join("\n"));
                }
            }
        }
    }

    let doc = Document::parse(&doc_xml).map_err(|e| format!("Invalid DOCX XML: {e}"))?;
    let body = doc
        .descendants()
        .find(|n| n.is_element() && n.tag_name().name() == "body")
        .ok_or("Missing document body in DOCX.")?;

    let mut notes = Vec::new();
    let mut paragraphs = Vec::new();

    for p in body
        .descendants()
        .filter(|n| n.is_element() && n.tag_name().name() == "p")
    {
        let ppr = p
            .children()
            .find(|n| n.is_element() && n.tag_name().name() == "pPr");
        let p_style_id = ppr
            .and_then(|n| {
                n.children()
                    .find(|c| c.is_element() && c.tag_name().name() == "pStyle")
            })
            .and_then(|n| attr_val(n, "val"));
        let source_style = p_style_id
            .and_then(|id| style_defs.get(id).map(|(n, _, _)| n.as_str()))
            .or(p_style_id)
            .unwrap_or("Body")
            .to_string();

        let mut runs: Vec<StoryRun> = Vec::new();
        for child in p
            .children()
            .filter(|n| n.is_element() && n.tag_name().name() != "pPr")
        {
            let walk_targets: Vec<Node<'_, '_>> = if child.tag_name().name() == "r" {
                vec![child]
            } else {
                child
                    .descendants()
                    .filter(|n| n.is_element() && n.tag_name().name() == "r")
                    .collect()
            };
            for r in walk_targets {
                let rpr = r
                    .children()
                    .find(|c| c.is_element() && c.tag_name().name() == "rPr");
                let r_style_id = rpr
                    .and_then(|n| {
                        n.children()
                            .find(|c| c.is_element() && c.tag_name().name() == "rStyle")
                    })
                    .and_then(|n| attr_val(n, "val"));
                let m = merge_marks(
                    &merge_marks(&resolve_marks(p_style_id), &resolve_marks(r_style_id)),
                    &parse_rpr(rpr),
                );
                let mut text = String::new();
                for item in r.children().filter(|c| c.is_element()) {
                    match item.tag_name().name() {
                        "t" => {
                            if let Some(t) = item.text() {
                                text.push_str(t);
                            }
                        }
                        "tab" => text.push('\t'),
                        "br" | "cr" => text.push('\n'),
                        "noBreakHyphen" => text.push('\u{2011}'),
                        "softHyphen" => text.push('\u{00ad}'),
                        "footnoteReference" | "endnoteReference" => {
                            if !text.is_empty() {
                                runs.push(StoryRun {
                                    text: std::mem::take(&mut text),
                                    bold: m.bold,
                                    italic: m.italic,
                                    underline: m.underline,
                                    font_family: m.font_family.clone(),
                                    font_size_pt: m.font_size_pt,
                                    color: m.color.clone(),
                                    ..Default::default()
                                });
                            }
                            let kind = if item.tag_name().name() == "footnoteReference" {
                                "footnote"
                            } else {
                                "endnote"
                            };
                            let ref_id = attr_val(item, "id").unwrap_or("");
                            let note_text = note_bodies
                                .get(&format!("{kind}:{ref_id}"))
                                .cloned()
                                .unwrap_or_else(|| {
                                    warnings.push(format!("A {kind} body is missing."));
                                    String::new()
                                });
                            let note_id = format!("import-note-{}", notes.len() + 1);
                            notes.push(ImportedNote {
                                id: note_id.clone(),
                                kind: kind.into(),
                                text: note_text,
                            });
                            runs.push(StoryRun {
                                text: notes.len().to_string(),
                                note_id: Some(note_id),
                                bold: m.bold,
                                italic: m.italic,
                                underline: m.underline,
                                font_family: m.font_family.clone(),
                                font_size_pt: m.font_size_pt,
                                color: m.color.clone(),
                                ..Default::default()
                            });
                        }
                        _ => {}
                    }
                }
                if !text.is_empty() {
                    runs.push(StoryRun {
                        text,
                        bold: m.bold,
                        italic: m.italic,
                        underline: m.underline,
                        font_family: m.font_family.clone(),
                        font_size_pt: m.font_size_pt,
                        color: m.color.clone(),
                        ..Default::default()
                    });
                }
            }
        }
        if ppr.is_some_and(|n| {
            n.children()
                .any(|c| c.is_element() && c.tag_name().name() == "numPr")
        }) {
            runs.insert(
                0,
                StoryRun {
                    text: "• ".into(),
                    ..Default::default()
                },
            );
        }
        paragraphs.push(StoryParagraph {
            style_id: Some(suggested_style(&source_style)),
            source_style: Some(source_style),
            runs: compact_runs(runs),
            ..Default::default()
        });
    }

    let content = StoryContent {
        version: 1,
        paragraphs,
    };
    let formatted_text = story_text(&content);
    let wc = word_count(&formatted_text);
    Ok(IngestedStory {
        formatted_text,
        word_count: wc,
        detected_style_id: "style-body".into(),
        content,
        warnings,
        notes,
        indd_metadata: None,
    })
}

pub fn ingest_manuscript(file_name: &str, bytes: &[u8]) -> Result<IngestedStory, String> {
    if bytes.len() > 32 * 1024 * 1024 {
        return Err("Please use a manuscript smaller than 32 MB.".into());
    }
    let lower = file_name.to_ascii_lowercase();
    if lower.ends_with(".indd") || is_indd_buffer(bytes) {
        let meta = parse_indd_metadata(bytes);
        let formatted_text = format!(
            "{}\nPages: {}",
            meta.title
                .as_deref()
                .unwrap_or("Untitled InDesign Document"),
            meta.page_count
        );
        let content = plain_story(&formatted_text, Some("style-body"));
        return Ok(IngestedStory {
            word_count: word_count(&formatted_text),
            formatted_text,
            content,
            detected_style_id: "style-body".into(),
            warnings: vec![
                "This is a metadata preview. Use Import INDD for document recovery.".into(),
            ],
            notes: Vec::new(),
            indd_metadata: Some(meta),
        });
    }
    if lower.ends_with(".docx") {
        return parse_docx_content(bytes);
    }
    if !(lower.ends_with(".md") || lower.ends_with(".markdown") || lower.ends_with(".txt")) {
        return Err("Choose a DOCX, Markdown, or plain text manuscript.".into());
    }
    let text = std::str::from_utf8(bytes)
        .map_err(|_| "Manuscript file is not valid UTF-8.".to_string())?
        .trim_start_matches('\u{feff}');
    if lower.ends_with(".md") || lower.ends_with(".markdown") {
        return Ok(parse_markdown_content(text));
    }
    let content = plain_story(text, Some("style-body"));
    let formatted_text = story_text(&content);
    Ok(IngestedStory {
        word_count: word_count(&formatted_text),
        formatted_text,
        content,
        detected_style_id: "style-body".into(),
        warnings: Vec::new(),
        notes: Vec::new(),
        indd_metadata: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ingests_markdown_with_headings_emphasis_and_scene_breaks() {
        let md = "# Chapter One\n\nSome **bold** and *italic* prose.\n\n---\n\nNext scene.";
        let res = ingest_manuscript("book.md", md.as_bytes()).unwrap();
        assert_eq!(
            res.content.paragraphs[0].style_id.as_deref(),
            Some("style-chapter")
        );
        assert!(res.formatted_text.contains("* * *"));
        assert!(res.word_count >= 10);
    }
}
