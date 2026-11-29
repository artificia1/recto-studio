use serde_json::{Map as JsonMap, Value};
use std::collections::{HashMap, HashSet};
use yrs::types::ToJson;
use yrs::updates::decoder::Decode;
use yrs::updates::encoder::Encode;
use yrs::{
    Any, Doc, GetString, Map, MapRef, Out, ReadTxn, StateVector, Text, TextRef, Transact, Update,
};

use crate::model::types::{ProjectState, StoryContent, StoryParagraph, StoryRun};
use crate::story::{plain_story, story_text};

pub const SHARED_PROJECT_KEYS: &[&str] = &[
    "settings",
    "spreads",
    "masterSpreads",
    "paragraphStyles",
    "characterStyles",
    "layers",
    "objectStyles",
    "conditions",
    "crossReferences",
    "indexEntries",
    "storyRevisions",
    "embeddedFonts",
    "comments",
];

fn is_collection_key(key: &str) -> bool {
    matches!(
        key,
        "spreads"
            | "masterSpreads"
            | "paragraphStyles"
            | "characterStyles"
            | "layers"
            | "objectStyles"
            | "conditions"
            | "crossReferences"
            | "indexEntries"
            | "storyRevisions"
            | "embeddedFonts"
            | "comments"
            | "pages"
            | "elements"
            | "footnotes"
    )
}

fn is_derived_text_key(key: &str) -> bool {
    matches!(
        key,
        "text"
            | "rawStoryText"
            | "storyContent"
            | "textContent"
            | "storyStart"
            | "storyEnd"
            | "autoPaginationError"
    )
}

fn json_to_any(v: &Value) -> Any {
    match v {
        Value::Null => Any::Null,
        Value::Bool(b) => Any::Bool(*b),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Any::Number(yrs::any::Number::Int(i))
            } else {
                Any::Number(yrs::any::Number::Float(n.as_f64().unwrap_or(0.0)))
            }
        }
        Value::String(s) => Any::String(s.clone().into()),
        Value::Array(arr) => Any::Array(arr.iter().map(json_to_any).collect()),
        Value::Object(obj) => {
            let map: HashMap<String, Any> = obj
                .iter()
                .map(|(k, v)| (k.clone(), json_to_any(v)))
                .collect();
            Any::Map(map.into())
        }
    }
}

fn any_to_json(v: &Any) -> Value {
    match v {
        Any::Null | Any::Undefined => Value::Null,
        Any::Bool(b) => Value::Bool(*b),
        Any::Number(yrs::any::Number::Int(i)) => serde_json::json!(*i),
        Any::Number(yrs::any::Number::Float(n)) => serde_json::json!(*n),
        Any::String(s) => Value::String(s.to_string()),
        Any::Array(arr) => Value::Array(arr.iter().map(any_to_json).collect()),
        Any::Map(obj) => {
            let mut map = JsonMap::new();
            for (k, v) in obj.iter() {
                map.insert(k.clone(), any_to_json(v));
            }
            Value::Object(map)
        }
        Any::Buffer(buf) => Value::Array(buf.iter().map(|b| serde_json::json!(*b)).collect()),
    }
}

fn ensure_wrapper(
    txn: &mut yrs::TransactionMut<'_>,
    parent: &MapRef,
    key: &str,
    kind: &str,
) -> MapRef {
    if let Some(Out::YMap(existing)) = parent.get(txn, key) {
        if let Some(Out::Any(Any::String(k))) = existing.get(txn, "kind") {
            if k.as_ref() == kind {
                return existing;
            }
        }
    }
    let wrapper = parent.insert(txn, key, yrs::MapPrelim::default());
    wrapper.insert(txn, "kind", kind);
    if kind == "story" {
        wrapper.insert(txn, "data", yrs::TextPrelim::new(""));
    } else {
        wrapper.insert(txn, "data", yrs::MapPrelim::default());
    }
    wrapper
}

fn sync_story_text(txn: &mut yrs::TransactionMut<'_>, text_ref: &TextRef, content: &StoryContent) {
    let target = story_text(content);
    let current = text_ref.get_string(txn);
    if current != target {
        let len = current.chars().count() as u32;
        let old_chars: Vec<char> = current.chars().collect();
        let new_chars: Vec<char> = target.chars().collect();
        let mut prefix = 0usize;
        while prefix < old_chars.len()
            && prefix < new_chars.len()
            && old_chars[prefix] == new_chars[prefix]
        {
            prefix += 1;
        }
        let mut suffix = 0usize;
        while suffix < old_chars.len() - prefix
            && suffix < new_chars.len() - prefix
            && old_chars[old_chars.len() - 1 - suffix] == new_chars[new_chars.len() - 1 - suffix]
        {
            suffix += 1;
        }
        let remove = (len as usize) - prefix - suffix;
        if remove > 0 {
            text_ref.remove_range(txn, prefix as u32, remove as u32);
        }
        let insert_str: String = new_chars[prefix..new_chars.len() - suffix].iter().collect();
        if !insert_str.is_empty() {
            text_ref.insert(txn, prefix as u32, &insert_str);
        }
    }
}

fn sync_value(
    txn: &mut yrs::TransactionMut<'_>,
    parent: &MapRef,
    key: &str,
    value: &Value,
    item_kind: Option<&str>,
) {
    if let Value::Array(arr) = value {
        if is_collection_key(key) {
            let wrapper = ensure_wrapper(txn, parent, key, "list");
            let Some(Out::YMap(items)) = wrapper.get(txn, "data") else {
                return;
            };
            let mut active = HashSet::new();
            for (idx, item) in arr.iter().enumerate() {
                let id = item
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("idx-{idx}"));
                active.insert(id.clone());
                let entry_map = match items.get(txn, id.as_str()) {
                    Some(Out::YMap(m)) => m,
                    _ => items.insert(txn, id.as_str(), yrs::MapPrelim::default()),
                };
                if let Some(obj) = item.as_object() {
                    sync_object(txn, &entry_map, obj, Some(key));
                }
            }
            let existing_keys: Vec<String> = items.keys(txn).map(str::to_string).collect();
            for k in existing_keys {
                if !active.contains(&k) {
                    items.remove(txn, &k);
                }
            }
            return;
        }
    }
    let _ = item_kind;
    let new_any = json_to_any(value);
    let unchanged = match parent.get(txn, key) {
        Some(Out::Any(existing)) => existing == new_any,
        _ => false,
    };
    if !unchanged {
        parent.insert(txn, key, new_any);
    }
}

fn sync_object(
    txn: &mut yrs::TransactionMut<'_>,
    map: &MapRef,
    obj: &JsonMap<String, Value>,
    collection_kind: Option<&str>,
) {
    let is_text_el = collection_kind == Some("elements")
        && obj.get("type").and_then(Value::as_str) == Some("text");
    let mut wanted = HashMap::new();
    for (k, v) in obj {
        if v.is_null() {
            continue;
        }
        if is_text_el && is_derived_text_key(k) {
            continue;
        }
        if collection_kind == Some("spreads") && k == "spreadIndex" {
            continue;
        }
        if collection_kind == Some("pages") && k == "pageNumber" {
            continue;
        }
        wanted.insert(k.as_str(), v);
    }

    let existing: Vec<String> = map.keys(txn).map(str::to_string).collect();
    for k in existing {
        if k != "manuscript" && !wanted.contains_key(k.as_str()) {
            map.remove(txn, &k);
        }
    }
    let mut keys: Vec<&&str> = wanted.keys().collect();
    keys.sort();
    for k in keys {
        sync_value(txn, map, k, wanted[*k], collection_kind);
    }

    if is_text_el {
        let is_head = obj.get("prevFrameId").is_none() && obj.get("generated").is_none();
        if is_head {
            let wrapper = ensure_wrapper(txn, map, "manuscript", "story");
            let story: StoryContent = obj
                .get("storyContent")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_else(|| {
                    let raw = obj
                        .get("rawStoryText")
                        .or_else(|| obj.get("text"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    plain_story(raw, None)
                });
            if let Some(Out::YText(text_ref)) = wrapper.get(txn, "data") {
                sync_story_text(txn, &text_ref, &story);
            }
            wrapper.insert(
                txn,
                "meta",
                json_to_any(&serde_json::to_value(&story).unwrap_or(Value::Null)),
            );
        } else {
            map.remove(txn, "manuscript");
        }
    }
}

pub struct CollaborativeDocument {
    pub doc: Doc,
    root: MapRef,
}

impl CollaborativeDocument {
    pub fn new(initial: &ProjectState) -> Result<Self, String> {
        let doc = Doc::new();
        let root = doc.get_or_insert_map("recto_project");
        let col = Self { doc, root };
        col.apply_local_state(initial)?;
        Ok(col)
    }

    pub fn from_update(initial_update: &[u8]) -> Result<Self, String> {
        let doc = Doc::new();
        let root = doc.get_or_insert_map("recto_project");
        let col = Self { doc, root };
        col.apply_update(initial_update)?;
        Ok(col)
    }

    pub fn apply_local_state(&self, state: &ProjectState) -> Result<(), String> {
        let json = serde_json::to_value(state).map_err(|e| e.to_string())?;
        let obj = json.as_object().ok_or("Expected project object")?;
        let mut subset = JsonMap::new();
        for key in SHARED_PROJECT_KEYS {
            if let Some(val) = obj.get(*key) {
                subset.insert((*key).to_string(), val.clone());
            }
        }
        let mut txn = self.doc.transact_mut();
        sync_object(&mut txn, &self.root, &subset, None);
        Ok(())
    }

    pub fn state_vector(&self) -> Vec<u8> {
        self.doc.transact().state_vector().encode_v1()
    }

    pub fn encode_diff(&self, remote_sv: &[u8]) -> Result<Vec<u8>, String> {
        let sv = StateVector::decode_v1(remote_sv).map_err(|e| e.to_string())?;
        Ok(self.doc.transact().encode_diff_v1(&sv))
    }

    pub fn encode_full_state(&self) -> Vec<u8> {
        self.doc
            .transact()
            .encode_state_as_update_v1(&StateVector::default())
    }

    pub fn apply_update(&self, update_bytes: &[u8]) -> Result<(), String> {
        let update = Update::decode_v1(update_bytes).map_err(|e| e.to_string())?;
        self.doc
            .transact_mut()
            .apply_update(update)
            .map_err(|e| e.to_string())
    }

    pub fn to_project_value(&self) -> Value {
        let txn = self.doc.transact();
        any_to_json(&self.root.to_json(&txn))
    }

    pub fn read_manuscript_text(&self, spread_id: &str, element_id: &str) -> Option<String> {
        let txn = self.doc.transact();
        let Out::YMap(spreads_wrapper) = self.root.get(&txn, "spreads")? else {
            return None;
        };
        let Out::YMap(spreads_map) = spreads_wrapper.get(&txn, "data")? else {
            return None;
        };
        let Out::YMap(spread) = spreads_map.get(&txn, spread_id)? else {
            return None;
        };
        let Out::YMap(el_wrapper) = spread.get(&txn, "elements")? else {
            return None;
        };
        let Out::YMap(el_map) = el_wrapper.get(&txn, "data")? else {
            return None;
        };
        let Out::YMap(el) = el_map.get(&txn, element_id)? else {
            return None;
        };
        let Out::YMap(ms_wrapper) = el.get(&txn, "manuscript")? else {
            return None;
        };
        let Out::YText(text_ref) = ms_wrapper.get(&txn, "data")? else {
            return None;
        };
        Some(text_ref.get_string(&txn))
    }

    pub fn story_from_plain(text: &str) -> StoryContent {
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::defaults::initial_editorial_state;
    use crate::model::types::CanvasElement;

    #[test]
    fn syncs_changes_between_two_yrs_replicas() {
        let base = initial_editorial_state();
        let doc_a = CollaborativeDocument::new(&base).unwrap();
        let mut modified = base.clone();
        let spread_id = modified.spreads[0].id.clone();
        let first_text_id = modified.spreads[0]
            .elements
            .iter()
            .find_map(|el| match el {
                CanvasElement::Text(t) => Some(t.id.clone()),
                _ => None,
            })
            .unwrap();
        if let Some(CanvasElement::Text(t)) = modified.spreads[0]
            .elements
            .iter_mut()
            .find(|el| el.id() == first_text_id)
        {
            t.text = "RECTO CRDT SYNCED".into();
            t.raw_story_text = Some("RECTO CRDT SYNCED".into());
        }

        let doc_b = CollaborativeDocument::from_update(&doc_a.encode_full_state()).unwrap();
        doc_a.apply_local_state(&modified).unwrap();

        let update = doc_a.encode_diff(&doc_b.state_vector()).unwrap();
        doc_b.apply_update(&update).unwrap();

        let synced = doc_b
            .read_manuscript_text(&spread_id, &first_text_id)
            .unwrap();
        assert_eq!(synced, "RECTO CRDT SYNCED");

        // Verify peer B -> peer A reverse sync too
        if let Some(CanvasElement::Text(t)) = modified.spreads[0]
            .elements
            .iter_mut()
            .find(|el| el.id() == first_text_id)
        {
            t.text = "RECTO CRDT BIDIRECTIONAL".into();
            t.raw_story_text = Some("RECTO CRDT BIDIRECTIONAL".into());
        }
        doc_b.apply_local_state(&modified).unwrap();
        let back_update = doc_b.encode_diff(&doc_a.state_vector()).unwrap();
        doc_a.apply_update(&back_update).unwrap();
        assert_eq!(
            doc_a
                .read_manuscript_text(&spread_id, &first_text_id)
                .unwrap(),
            "RECTO CRDT BIDIRECTIONAL"
        );
    }
}
