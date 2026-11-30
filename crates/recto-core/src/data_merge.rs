use crate::model::types::{CanvasElement, Page, Spread, StoryContent, StoryParagraph, StoryRun};
use crate::story::{edit_story, story_text};
use regex::Regex;
use std::collections::{BTreeMap, HashMap, HashSet};

const MAX_DATA_BYTES: usize = 4 * 1024 * 1024;
const MAX_COLUMNS: usize = 256;
const MAX_RECORDS: usize = 10_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataMergeResult {
    pub headers: Vec<String>,
    pub records: Vec<BTreeMap<String, String>>,
}

/// Parses RFC-4180 CSV/TSV with quoted fields, embedded newlines, CRLF, and strict validation.
pub fn parse_delimited(text: &str, delimiter: char) -> Result<Vec<Vec<String>>, String> {
    if text.len() > MAX_DATA_BYTES {
        return Err("Data input must be smaller than 4 MB.".into());
    }
    let clean = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut closed = false;

    let mut chars = clean.chars().peekable();
    let push_field =
        |row: &mut Vec<String>, field: &mut String, closed: &mut bool| -> Result<(), String> {
            row.push(std::mem::take(field));
            *closed = false;
            if row.len() > MAX_COLUMNS {
                return Err("Use at most 256 columns.".into());
            }
            Ok(())
        };
    let push_row = |rows: &mut Vec<Vec<String>>,
                    row: &mut Vec<String>,
                    field: &mut String,
                    closed: &mut bool|
     -> Result<(), String> {
        push_field(row, field, closed)?;
        rows.push(std::mem::take(row));
        if rows.len() > MAX_RECORDS + 1 {
            return Err("Use at most 10,000 data records.".into());
        }
        Ok(())
    };

    while let Some(ch) = chars.next() {
        if quoted {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    quoted = false;
                    closed = true;
                }
            } else {
                field.push(ch);
            }
        } else if ch == delimiter {
            push_field(&mut row, &mut field, &mut closed)?;
        } else if ch == '\n' || ch == '\r' {
            if ch == '\r' && chars.peek() == Some(&'\n') {
                chars.next();
            }
            push_row(&mut rows, &mut row, &mut field, &mut closed)?;
        } else if ch == '"' && field.is_empty() && !closed {
            quoted = true;
        } else if closed && ch.is_whitespace() {
            continue;
        } else if closed || ch == '"' {
            return Err("Invalid quoted field. Escape quotes by doubling them.".into());
        } else {
            field.push(ch);
        }
    }
    if quoted {
        return Err("A quoted field is missing its closing quote.".into());
    }
    if !field.is_empty() || !row.is_empty() || closed {
        push_row(&mut rows, &mut row, &mut field, &mut closed)?;
    }
    Ok(rows)
}

pub fn parse_table_data(text: &str, delimiter: Option<char>) -> Result<Vec<Vec<String>>, String> {
    let delim = delimiter.unwrap_or_else(|| if text.contains('\t') { '\t' } else { ',' });
    let rows = parse_delimited(text, delim)?;
    if rows.is_empty() || rows.len() > 200 || rows[0].len() > 20 {
        return Err("Use between 1 and 200 rows and at most 20 columns.".into());
    }
    let columns = rows[0].len();
    if rows.iter().any(|r| r.len() != columns) {
        return Err("Every table row must have the same number of columns.".into());
    }
    Ok(rows)
}

pub fn parse_csv(csv_text: &str) -> Result<DataMergeResult, String> {
    let rows: Vec<Vec<String>> = parse_delimited(csv_text, ',')?
        .into_iter()
        .filter(|row| row.iter().any(|v| !v.trim().is_empty()))
        .collect();
    if rows.is_empty() {
        return Ok(DataMergeResult {
            headers: Vec::new(),
            records: Vec::new(),
        });
    }
    let headers: Vec<String> = rows[0].iter().map(|v| v.trim().to_string()).collect();
    let unique: HashSet<&String> = headers.iter().collect();
    if headers.iter().any(String::is_empty) || unique.len() != headers.len() {
        return Err("Column names must be nonempty and unique.".into());
    }
    let mut records = Vec::with_capacity(rows.len().saturating_sub(1));
    for row in rows.into_iter().skip(1) {
        if row.len() != headers.len() {
            return Err("Every data row must match the header column count.".into());
        }
        let mut map = BTreeMap::new();
        for (h, val) in headers.iter().zip(row) {
            map.insert(h.clone(), val);
        }
        records.push(map);
    }
    Ok(DataMergeResult { headers, records })
}

pub fn parse_merge_data(text: &str) -> Result<DataMergeResult, String> {
    if !text.trim_start().starts_with('[') {
        return parse_csv(text);
    }
    if text.len() > MAX_DATA_BYTES {
        return Err("Data input must be smaller than 4 MB.".into());
    }
    let rows: serde_json::Value =
        serde_json::from_str(text).map_err(|e| format!("Invalid JSON data: {e}"))?;
    let Some(arr) = rows.as_array() else {
        return Err("Choose a JSON array of at most 10,000 records.".into());
    };
    if arr.len() > MAX_RECORDS {
        return Err("Choose a JSON array of at most 10,000 records.".into());
    }
    let mut headers = Vec::new();
    let mut seen_headers = HashSet::new();
    let mut records = Vec::with_capacity(arr.len());
    for row in arr {
        let Some(obj) = row.as_object() else {
            return Err("Each record needs an object with at most 256 scalar fields.".into());
        };
        if obj.len() > MAX_COLUMNS {
            return Err("Each record needs an object with at most 256 scalar fields.".into());
        }
        let mut rec = BTreeMap::new();
        for (k, v) in obj {
            if k.trim().is_empty() {
                return Err(
                    "JSON fields must have names and string, number or boolean values.".into(),
                );
            }
            let scalar = match v {
                serde_json::Value::String(s) => s.clone(),
                serde_json::Value::Number(n) => n.to_string(),
                serde_json::Value::Bool(b) => b.to_string(),
                _ => {
                    return Err(
                        "JSON fields must have names and string, number or boolean values.".into(),
                    )
                }
            };
            if seen_headers.insert(k.clone()) {
                headers.push(k.clone());
            }
            rec.insert(k.clone(), scalar);
        }
        records.push(rec);
    }
    if headers.len() > MAX_COLUMNS {
        return Err("Use at most 256 unique fields.".into());
    }
    Ok(DataMergeResult { headers, records })
}

pub fn parse_dataset(raw_input: &str) -> Result<DataMergeResult, String> {
    let trimmed = raw_input.trim();
    if trimmed.is_empty() {
        return Ok(DataMergeResult {
            headers: Vec::new(),
            records: Vec::new(),
        });
    }
    if trimmed.starts_with('[') || trimmed.starts_with('{') {
        if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(trimmed) {
            let items: Vec<&serde_json::Value> = match &parsed {
                serde_json::Value::Array(arr) => arr.iter().collect(),
                serde_json::Value::Object(obj) => {
                    let candidates = [
                        "products", "data", "records", "items", "rows", "catalog", "users",
                        "entries",
                    ];
                    if let Some(arr) = candidates
                        .iter()
                        .find_map(|k| obj.get(*k).and_then(|v| v.as_array()))
                        .or_else(|| obj.values().find_map(|v| v.as_array()))
                    {
                        arr.iter().collect()
                    } else {
                        vec![&parsed]
                    }
                }
                _ => Vec::new(),
            };
            if items.is_empty() {
                return Ok(DataMergeResult {
                    headers: Vec::new(),
                    records: Vec::new(),
                });
            }
            let mut headers = Vec::new();
            let mut seen = HashSet::new();
            for item in &items {
                if let Some(obj) = item.as_object() {
                    for k in obj.keys() {
                        if seen.insert(k.clone()) {
                            headers.push(k.clone());
                        }
                    }
                }
            }
            let mut records = Vec::with_capacity(items.len());
            for item in items {
                let mut rec = BTreeMap::new();
                for h in &headers {
                    let val = item
                        .as_object()
                        .and_then(|o| o.get(h))
                        .map(|v| match v {
                            serde_json::Value::Null => String::new(),
                            serde_json::Value::String(s) => s.clone(),
                            other => other.to_string(),
                        })
                        .unwrap_or_default();
                    rec.insert(h.clone(), val);
                }
                records.push(rec);
            }
            return Ok(DataMergeResult { headers, records });
        }
    }
    parse_csv(raw_input)
}

pub fn substitute_tokens(template_str: &str, record: &BTreeMap<String, String>) -> String {
    if template_str.is_empty() {
        return String::new();
    }
    let Ok(re) = Regex::new(r"\{\{\s*([a-zA-Z0-9_.\[\]-]+)\s*\}\}") else {
        return template_str.to_string();
    };
    re.replace_all(template_str, |caps: &regex::Captures| {
        let key = &caps[1];
        if let Some(v) = record.get(key) {
            return v.clone();
        }
        let lower = key.to_lowercase();
        for (rk, rv) in record {
            if rk.to_lowercase() == lower {
                return rv.clone();
            }
        }
        caps[0].to_string()
    })
    .into_owned()
}

pub fn substitute_element_tokens(
    element: &CanvasElement,
    record: &BTreeMap<String, String>,
) -> CanvasElement {
    let mut cloned = element.clone();
    match &mut cloned {
        CanvasElement::Text(t) => {
            t.text = substitute_tokens(&t.text, record);
            if let Some(raw) = &mut t.raw_story_text {
                *raw = substitute_tokens(raw, record);
            }
            if let Some(sc) = &mut t.story_content {
                let next_text = substitute_tokens(&story_text(sc), record);
                *sc = edit_story(sc, &next_text);
            }
            if let Some(tc) = &mut t.text_content {
                let next_text = substitute_tokens(&story_text(tc), record);
                *tc = edit_story(tc, &next_text);
            }
        }
        CanvasElement::Image(img) => {
            let next_src = substitute_tokens(&img.src, record);
            if next_src != img.src.as_ref() {
                img.src = next_src.into();
                img.asset_id = None;
                img.proxy_src = None;
                img.original_width = None;
                img.original_height = None;
                img.actual_dpi = None;
            }
            if let Some(cap) = &mut img.caption {
                *cap = substitute_tokens(cap, record);
            }
        }
        CanvasElement::Table(tbl) => {
            for row in &mut tbl.cells {
                for cell in row {
                    cell.text = substitute_tokens(&cell.text, record);
                }
            }
        }
        CanvasElement::Shape(_) | CanvasElement::Path(_) => {}
    }
    cloned
}

pub fn generate_merged_spreads(
    template_spread: &Spread,
    records: &[BTreeMap<String, String>],
    start_spread_index: usize,
    start_page_number: u32,
) -> Vec<Spread> {
    let mut merged = Vec::with_capacity(records.len());
    let mut page_counter = start_page_number;

    for (r_idx, record) in records.iter().enumerate() {
        let spread_index = start_spread_index + r_idx;
        let spread_id = format!("merged-spread-{spread_index}-{r_idx}");
        let mut page_id_map = HashMap::new();
        let mut new_pages = Vec::with_capacity(template_spread.pages.len());

        for old_p in &template_spread.pages {
            let new_page_id = format!("merged-page-{page_counter}");
            page_id_map.insert(old_p.id.clone(), new_page_id.clone());
            new_pages.push(Page {
                id: new_page_id,
                page_number: page_counter,
                side: old_p.side.clone(),
                section: None,
            });
            page_counter += 1;
        }

        let element_ids: HashMap<String, String> = template_spread
            .elements
            .iter()
            .enumerate()
            .map(|(idx, el)| (el.id().to_string(), format!("{spread_id}-el-{idx}")))
            .collect();

        let fallback_page = new_pages
            .first()
            .map(|p| p.id.as_str())
            .unwrap_or_default()
            .to_string();
        let new_elements: Vec<_> = template_spread
            .elements
            .iter()
            .map(|el| {
                let mut c = substitute_element_tokens(el, record);
                let new_id = element_ids.get(el.id()).cloned().unwrap_or_default();
                let new_page = page_id_map
                    .get(el.page_id())
                    .cloned()
                    .unwrap_or_else(|| fallback_page.clone());
                rewrite_cloned_element_refs(&mut c, &new_id, &new_page, &spread_id, &element_ids);
                c
            })
            .collect();

        merged.push(Spread {
            id: spread_id,
            spread_index: spread_index as i32,
            pages: new_pages,
            elements: new_elements.into(),
            master_spread_id: template_spread.master_spread_id.clone(),
            detached_master_element_ids: None,
        });
    }
    merged
}

pub fn generate_repeater_spreads(
    template_spread: &Spread,
    records: &[BTreeMap<String, String>],
    start_spread_index: usize,
    start_page_number: u32,
    records_per_spread: Option<usize>,
) -> Vec<Spread> {
    if records.is_empty() {
        return Vec::new();
    }
    let mut items_per_spread = records_per_spread.unwrap_or(1).max(1);
    if records_per_spread.is_none() {
        let mut max_detected = 0usize;
        if let Ok(re) = Regex::new(
            r"(?i)\{\{\s*(?:items|records|products|item|product)?\[?(\d+)\]?[._]([a-zA-Z0-9_.-]+)\s*\}\}",
        ) {
            for el in &template_spread.elements {
                let text = match el {
                    CanvasElement::Text(t) => t.text.as_str(),
                    CanvasElement::Image(i) => i.src.as_ref(),
                    _ => "",
                };
                for caps in re.captures_iter(text) {
                    if let Ok(idx) = caps[1].parse::<usize>() {
                        max_detected = max_detected.max(idx + 1);
                    }
                }
            }
        }
        if max_detected > 1 {
            items_per_spread = max_detected;
        }
    }

    let mut page_counter = start_page_number;
    let total_spreads = records.len().div_ceil(items_per_spread);
    let mut merged = Vec::with_capacity(total_spreads);

    for s_idx in 0..total_spreads {
        let spread_index = start_spread_index + s_idx;
        let spread_id = format!("repeater-spread-{spread_index}-{s_idx}");
        let batch_start = s_idx * items_per_spread;
        let batch_end = (batch_start + items_per_spread).min(records.len());
        let batch = &records[batch_start..batch_end];

        let mut page_id_map = HashMap::new();
        let mut new_pages = Vec::with_capacity(template_spread.pages.len());
        for old_p in &template_spread.pages {
            let new_page_id = format!("repeater-page-{page_counter}");
            page_id_map.insert(old_p.id.clone(), new_page_id.clone());
            new_pages.push(Page {
                id: new_page_id,
                page_number: page_counter,
                side: old_p.side.clone(),
                section: None,
            });
            page_counter += 1;
        }

        let mut spread_record = BTreeMap::new();
        if let Some(first) = batch.first() {
            for (k, v) in first {
                spread_record.insert(k.clone(), v.clone());
            }
        }
        for (slot, rec) in batch.iter().enumerate() {
            for (k, v) in rec {
                spread_record.insert(format!("[{slot}].{k}"), v.clone());
                spread_record.insert(format!("{slot}.{k}"), v.clone());
                spread_record.insert(format!("item[{slot}].{k}"), v.clone());
                spread_record.insert(format!("items[{slot}].{k}"), v.clone());
                spread_record.insert(format!("product[{slot}].{k}"), v.clone());
                spread_record.insert(format!("products[{slot}].{k}"), v.clone());
                spread_record.insert(format!("{k}_{slot}"), v.clone());
                spread_record.insert(format!("{k}_{}", slot + 1), v.clone());
            }
        }

        let fallback_page = new_pages
            .first()
            .map(|p| p.id.as_str())
            .unwrap_or_default()
            .to_string();
        let new_elements: Vec<_> = template_spread
            .elements
            .iter()
            .enumerate()
            .map(|(el_idx, el)| {
                let mut cloned = substitute_element_tokens(el, &spread_record);
                let id = format!("repeater-el-{spread_index}-{el_idx}");
                let page_id = page_id_map
                    .get(el.page_id())
                    .cloned()
                    .unwrap_or_else(|| fallback_page.clone());
                set_element_id_and_page(&mut cloned, id, page_id);
                cloned
            })
            .collect();

        merged.push(Spread {
            id: spread_id,
            spread_index: spread_index as i32,
            pages: new_pages,
            elements: new_elements.into(),
            master_spread_id: template_spread.master_spread_id.clone(),
            detached_master_element_ids: None,
        });
    }
    merged
}

fn set_element_id_and_page(el: &mut CanvasElement, id: String, page_id: String) {
    match el {
        CanvasElement::Text(t) => {
            t.id = id;
            t.page_id = page_id;
        }
        CanvasElement::Image(i) => {
            i.id = id;
            i.page_id = page_id;
        }
        CanvasElement::Shape(s) => {
            s.id = id;
            s.page_id = page_id;
        }
        CanvasElement::Table(tbl) => {
            tbl.id = id;
            tbl.page_id = page_id;
        }
        CanvasElement::Path(p) => {
            p.id = id;
            p.page_id = page_id;
        }
    }
}

fn rewrite_cloned_element_refs(
    el: &mut CanvasElement,
    new_id: &str,
    new_page: &str,
    spread_id: &str,
    element_ids: &HashMap<String, String>,
) {
    set_element_id_and_page(el, new_id.to_string(), new_page.to_string());
    match el {
        CanvasElement::Text(t) => {
            if let Some(g) = &mut t.group_id {
                *g = format!("{spread_id}-group-{g}");
            }
            if let Some(anchor) = &mut t.anchor {
                if let Some(mapped) = element_ids.get(&anchor.parent_text_id) {
                    anchor.parent_text_id = mapped.clone();
                }
            }
            t.prev_frame_id = t
                .prev_frame_id
                .as_ref()
                .and_then(|id| element_ids.get(id).cloned());
            t.next_frame_id = t
                .next_frame_id
                .as_ref()
                .and_then(|id| element_ids.get(id).cloned());
        }
        CanvasElement::Image(i) => {
            if let Some(g) = &mut i.group_id {
                *g = format!("{spread_id}-group-{g}");
            }
            if let Some(anchor) = &mut i.anchor {
                if let Some(mapped) = element_ids.get(&anchor.parent_text_id) {
                    anchor.parent_text_id = mapped.clone();
                }
            }
        }
        CanvasElement::Shape(s) => {
            if let Some(g) = &mut s.group_id {
                *g = format!("{spread_id}-group-{g}");
            }
            if let Some(anchor) = &mut s.anchor {
                if let Some(mapped) = element_ids.get(&anchor.parent_text_id) {
                    anchor.parent_text_id = mapped.clone();
                }
            }
        }
        CanvasElement::Table(tbl) => {
            if let Some(g) = &mut tbl.group_id {
                *g = format!("{spread_id}-group-{g}");
            }
            if let Some(anchor) = &mut tbl.anchor {
                if let Some(mapped) = element_ids.get(&anchor.parent_text_id) {
                    anchor.parent_text_id = mapped.clone();
                }
            }
            tbl.prev_frame_id = tbl
                .prev_frame_id
                .as_ref()
                .and_then(|id| element_ids.get(id).cloned());
            tbl.next_frame_id = tbl
                .next_frame_id
                .as_ref()
                .and_then(|id| element_ids.get(id).cloned());
        }
        CanvasElement::Path(p) => {
            if let Some(g) = &mut p.group_id {
                *g = format!("{spread_id}-group-{g}");
            }
            if let Some(anchor) = &mut p.anchor {
                if let Some(mapped) = element_ids.get(&anchor.parent_text_id) {
                    anchor.parent_text_id = mapped.clone();
                }
            }
        }
    }
}

pub fn story_content_with_plain_text(text: &str) -> StoryContent {
    let paragraphs = text
        .split('\n')
        .map(|line| StoryParagraph {
            runs: vec![StoryRun {
                text: line.to_string(),
                ..Default::default()
            }],
            ..Default::default()
        })
        .collect();
    StoryContent {
        version: 1,
        paragraphs,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_csv_and_merges_spreads() {
        let csv = "Name,Price\n\"Alpha, Beta\",\"$12\"\nGamma,\"$18\"";
        let res = parse_merge_data(csv).unwrap();
        assert_eq!(res.headers, vec!["Name", "Price"]);
        assert_eq!(res.records.len(), 2);
        assert_eq!(res.records[0].get("Name").unwrap(), "Alpha, Beta");

        let sub = substitute_tokens("Hello {{ name }} ({{Price}})", &res.records[0]);
        assert_eq!(sub, "Hello Alpha, Beta ($12)");
    }

    #[test]
    fn parses_nested_json_envelope_and_repeater_slots() {
        let json = r#"{"products":[{"title":"A"},{"title":"B"},{"title":"C"}]}"#;
        let res = parse_dataset(json).unwrap();
        assert_eq!(res.records.len(), 3);
        let template = crate::model::defaults::initial_editorial_state().spreads[0].clone();
        let out = generate_repeater_spreads(&template, &res.records, 0, 1, Some(2));
        assert_eq!(out.len(), 2);
    }
}
