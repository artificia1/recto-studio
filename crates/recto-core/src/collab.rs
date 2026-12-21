use serde_json::{Map as JsonMap, Value};
use std::collections::{HashMap, HashSet};
use yrs::types::ToJson;
use yrs::updates::decoder::Decode;
use yrs::updates::encoder::Encode;
use yrs::{
    Any, Doc, GetString, Map, MapRef, Out, ReadTxn, StateVector, Text, TextRef, Transact, Update,
};

use crate::model::types::{ProjectState, StoryContent, StoryParagraph, StoryRun};
use crate::story::{edit_story, plain_story, story_text};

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
        let offset = old_chars[..prefix]
            .iter()
            .map(|c| c.len_utf8())
            .sum::<usize>();
        let remove = old_chars[prefix..old_chars.len() - suffix]
            .iter()
            .map(|c| c.len_utf8())
            .sum::<usize>();
        if remove > 0 {
            text_ref.remove_range(txn, offset as u32, remove as u32);
        }
        let insert_str: String = new_chars[prefix..new_chars.len() - suffix].iter().collect();
        if !insert_str.is_empty() {
            text_ref.insert(txn, offset as u32, &insert_str);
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
    if key == "settings" {
        if let Some(object) = value.as_object() {
            let wrapper = ensure_wrapper(txn, parent, key, "object");
            if let Some(Out::YMap(data)) = wrapper.get(txn, "data") {
                sync_object(txn, &data, object, None);
                return;
            }
        }
    }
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
                let position = Any::Number(yrs::any::Number::Int(idx as i64));
                if !matches!(entry_map.get(txn, "__rectoOrder"), Some(Out::Any(ref old)) if old == &position)
                {
                    entry_map.insert(txn, "__rectoOrder", position);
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
    let generated = obj.get("generated").is_some_and(|value| !value.is_null());
    let mut wanted = HashMap::new();
    for (k, v) in obj {
        if v.is_null() {
            continue;
        }
        if is_text_el && !generated && is_derived_text_key(k) {
            continue;
        }
        wanted.insert(k.as_str(), v);
    }

    let existing: Vec<String> = map.keys(txn).map(str::to_string).collect();
    for k in existing {
        if k != "manuscript" && k != "__rectoOrder" && !wanted.contains_key(k.as_str()) {
            map.remove(txn, &k);
        }
    }
    let mut keys: Vec<&&str> = wanted.keys().collect();
    keys.sort();
    for k in keys {
        sync_value(txn, map, k, wanted[*k], collection_kind);
    }

    if is_text_el {
        let is_head = obj.get("prevFrameId").is_none() && !generated;
        if is_head {
            let wrapper = ensure_wrapper(txn, map, "manuscript", "story");
            let story: StoryContent = obj
                .get("storyContent")
                .or_else(|| obj.get("textContent"))
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_else(|| {
                    let raw = obj
                        .get("rawStoryText")
                        .or_else(|| obj.get("text"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    plain_story(raw, obj.get("paragraphStyleId").and_then(Value::as_str))
                });
            if let Some(Out::YText(text_ref)) = wrapper.get(txn, "data") {
                sync_story_text(txn, &text_ref, &story);
            }
            let meta = json_to_any(&serde_json::to_value(&story).unwrap_or(Value::Null));
            if !matches!(wrapper.get(txn, "meta"), Some(Out::Any(ref old)) if old == &meta) {
                wrapper.insert(txn, "meta", meta);
            }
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

    /// New connections have independent Yrs clocks. Compare the actual shared
    /// values, excluding local view state and derived text slices. A difference
    /// cannot safely be classified as newer or older without a common history.
    pub fn matches_publication(&self, local: &ProjectState) -> Result<bool, String> {
        Ok(self.to_project_value() == Self::new(local)?.to_project_value())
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

    /// Materialize the shared document into the normal portable project schema.
    /// Local viewport and selection fields are deliberately supplied by the caller.
    pub fn materialize(&self, local: &ProjectState) -> Result<ProjectState, String> {
        let mut value = serde_json::to_value(local).map_err(|e| e.to_string())?;
        let root = value.as_object_mut().ok_or("Invalid local project")?;
        let shared = self.to_project_value();
        let fields = shared.as_object().ok_or("Invalid shared project")?;
        for &key in SHARED_PROJECT_KEYS {
            match fields.get(key) {
                Some(value) => {
                    root.insert(key.into(), restore_value(value)?);
                }
                None => {
                    root.remove(key);
                }
            }
        }
        crate::model::validation::validate_project_value(value, local).map_err(|e| e.to_string())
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

fn restore_value(value: &Value) -> Result<Value, String> {
    let Some(object) = value.as_object() else {
        return Ok(value.clone());
    };
    if object.get("kind").and_then(Value::as_str) == Some("list") {
        let data = object
            .get("data")
            .and_then(Value::as_object)
            .ok_or("Invalid shared collection")?;
        let mut ordered: Vec<_> = data.iter().collect();
        ordered.sort_by(|(id_a, a), (id_b, b)| {
            let order = |item: &Value| {
                item.get("__rectoOrder")
                    .and_then(Value::as_i64)
                    .unwrap_or(i64::MAX)
            };
            order(a).cmp(&order(b)).then_with(|| id_a.cmp(id_b))
        });
        return ordered
            .into_iter()
            .map(|(_, item)| restore_value(item))
            .collect::<Result<Vec<_>, _>>()
            .map(Value::Array);
    }
    if object.get("kind").and_then(Value::as_str) == Some("object") {
        return restore_value(object.get("data").ok_or("Invalid shared object")?);
    }
    let mut result = JsonMap::new();
    for (key, val) in object {
        if key != "__rectoOrder" && key != "manuscript" {
            result.insert(key.clone(), restore_value(val)?);
        }
    }
    if let Some(manuscript) = object.get("manuscript").and_then(Value::as_object) {
        let text = manuscript
            .get("data")
            .and_then(Value::as_str)
            .ok_or("Invalid shared manuscript")?;
        let style = result.get("paragraphStyleId").and_then(Value::as_str);
        let metadata = manuscript
            .get("meta")
            .and_then(|value| serde_json::from_value::<StoryContent>(value.clone()).ok())
            .unwrap_or_else(|| plain_story(text, style));
        let content = edit_story(&metadata, text);
        let story = serde_json::to_value(&content).map_err(|e| e.to_string())?;
        result.insert("storyContent".into(), story.clone());
        result.insert("rawStoryText".into(), Value::String(text.into()));
        result.insert("textContent".into(), story);
        result.insert("text".into(), Value::String(text.into()));
    } else if result.get("type").and_then(Value::as_str) == Some("text")
        && !result.contains_key("text")
    {
        result.insert("text".into(), Value::String(String::new()));
    }
    Ok(Value::Object(result))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::defaults::initial_editorial_state;
    use crate::model::types::CanvasElement;

    #[test]
    fn reconnect_compares_shared_content_across_independent_clocks() {
        let mut state = initial_editorial_state();
        let remote = CollaborativeDocument::new(&state).unwrap();
        let peer = CollaborativeDocument::from_update(&remote.encode_full_state()).unwrap();
        state.zoom += 0.25;
        assert!(peer.matches_publication(&state).unwrap());
        state.settings.title.push_str(" · offline");
        assert!(!peer.matches_publication(&state).unwrap());
    }

    #[test]
    fn concurrent_geometry_and_manuscript_edits_converge() {
        let mut base = initial_editorial_state();
        let spread = &mut base.spreads[0];
        let index = spread
            .elements
            .iter()
            .position(|element| matches!(element, CanvasElement::Text(_)))
            .unwrap();
        let CanvasElement::Text(frame) = &mut spread.elements[index] else {
            unreachable!()
        };
        frame.story_content = Some(plain_story("Original text", None));
        frame.text_content = frame.story_content.clone();
        frame.text = "Original text".into();
        let mut editor = base.clone();
        let mut designer = base.clone();
        let a = CollaborativeDocument::new(&base).unwrap();
        let b = CollaborativeDocument::from_update(&a.encode_full_state()).unwrap();
        let CanvasElement::Text(frame) = &mut editor.spreads[0].elements[index] else {
            unreachable!()
        };
        frame.story_content = Some(plain_story("Revised text", None));
        frame.text_content = frame.story_content.clone();
        frame.text = "Revised text".into();
        let CanvasElement::Text(frame) = &mut designer.spreads[0].elements[index] else {
            unreachable!()
        };
        frame.x += 12.0;
        let expected_x = frame.x;
        let shared = a.state_vector();
        a.apply_local_state(&editor).unwrap();
        b.apply_local_state(&designer).unwrap();
        let update_a = a.encode_diff(&shared).unwrap();
        let update_b = b.encode_diff(&shared).unwrap();
        a.apply_update(&update_b).unwrap();
        b.apply_update(&update_a).unwrap();
        for replica in [&a, &b] {
            let project = replica.materialize(&base).unwrap();
            let CanvasElement::Text(frame) = &project.spreads[0].elements[index] else {
                unreachable!()
            };
            assert_eq!(frame.text, "Revised text");
            assert_eq!(frame.x, expected_x);
        }
    }

    #[test]
    fn materializes_unicode_manuscripts_and_preserves_page_order() {
        let mut project = initial_editorial_state();
        let spread_id = project.spreads[0].id.clone();
        let element_id = project.spreads[0]
            .elements
            .iter()
            .find_map(|element| match element {
                CanvasElement::Text(frame) => Some(frame.id.clone()),
                _ => None,
            })
            .unwrap();
        let edit = |state: &mut ProjectState, text: &str| {
            if let Some(CanvasElement::Text(frame)) = state.spreads[0]
                .elements
                .iter_mut()
                .find(|element| element.id() == element_id)
            {
                frame.text = text.into();
                frame.raw_story_text = Some(text.into());
                frame.story_content = Some(plain_story(text, None));
                frame.text_content = frame.story_content.clone();
            }
        };
        edit(&mut project, "Русский 😀 日本語");
        let host = CollaborativeDocument::new(&project).unwrap();
        let guest = CollaborativeDocument::from_update(&host.encode_full_state()).unwrap();
        edit(&mut project, "Русский 😀 新しい 日本語");
        host.apply_local_state(&project).unwrap();
        guest
            .apply_update(&host.encode_diff(&guest.state_vector()).unwrap())
            .unwrap();
        let merged = guest.materialize(&project).unwrap();
        assert_eq!(
            host.read_manuscript_text(&spread_id, &element_id).unwrap(),
            "Русский 😀 新しい 日本語"
        );
        assert_eq!(
            merged
                .spreads
                .iter()
                .map(|spread| &spread.id)
                .collect::<Vec<_>>(),
            project
                .spreads
                .iter()
                .map(|spread| &spread.id)
                .collect::<Vec<_>>()
        );
        assert!(merged.spreads[0].elements.iter().any(|element| {
            matches!(element, CanvasElement::Text(frame) if frame.id == element_id && frame.text == "Русский 😀 新しい 日本語")
        }));
    }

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
