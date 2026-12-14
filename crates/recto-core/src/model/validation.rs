use super::types::*;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub struct ProjectValidationError {
    pub path: String,
    pub problem: String,
}

impl fmt::Display for ProjectValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.path, self.problem)
    }
}

impl std::error::Error for ProjectValidationError {}

fn fail<T>(path: &str, problem: &str) -> Result<T, ProjectValidationError> {
    Err(ProjectValidationError {
        path: path.to_string(),
        problem: problem.to_string(),
    })
}

pub fn parse_project(
    json_str: &str,
    defaults: &ProjectState,
) -> Result<ProjectState, ProjectValidationError> {
    let value: Value = serde_json::from_str(json_str).map_err(|_| ProjectValidationError {
        path: "Project".into(),
        problem: "the file is not valid JSON".into(),
    })?;
    validate_project_value(value, defaults)
}

pub fn validate_project_value(
    mut value: Value,
    defaults: &ProjectState,
) -> Result<ProjectState, ProjectValidationError> {
    let root = match value.as_object_mut() {
        Some(map) => map,
        None => return fail("Project", "expected an object"),
    };

    let settings_val = root
        .get_mut("settings")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| ProjectValidationError {
            path: "Project.settings".into(),
            problem: "expected an object".into(),
        })?;

    // Check title, widthMm, heightMm
    let title = settings_val
        .get("title")
        .and_then(Value::as_str)
        .ok_or_else(|| ProjectValidationError {
            path: "Project.settings.title".into(),
            problem: "expected text".into(),
        })?;
    if title.is_empty() {
        // empty title allowed if text
    }

    let width_mm = settings_val
        .get("widthMm")
        .and_then(Value::as_f64)
        .ok_or_else(|| ProjectValidationError {
            path: "Project.settings.widthMm".into(),
            problem: "expected a finite number".into(),
        })?;
    if width_mm <= 0.0 || !width_mm.is_finite() {
        return fail("Project.settings.widthMm", "must be greater than zero");
    }

    let height_mm = settings_val
        .get("heightMm")
        .and_then(Value::as_f64)
        .ok_or_else(|| ProjectValidationError {
            path: "Project.settings.heightMm".into(),
            problem: "expected a finite number".into(),
        })?;
    if height_mm <= 0.0 || !height_mm.is_finite() {
        return fail("Project.settings.heightMm", "must be greater than zero");
    }

    // Default missing settings fields from defaults.settings
    if !settings_val.contains_key("preset") {
        settings_val.insert(
            "preset".into(),
            serde_json::to_value(&defaults.settings.preset).unwrap(),
        );
    }
    if !settings_val.contains_key("facingPages") {
        settings_val.insert(
            "facingPages".into(),
            Value::Bool(defaults.settings.facing_pages),
        );
    }
    if !settings_val.contains_key("bleedMm") {
        settings_val.insert(
            "bleedMm".into(),
            serde_json::json!(defaults.settings.bleed_mm),
        );
    }
    if !settings_val.contains_key("margins") {
        settings_val.insert(
            "margins".into(),
            serde_json::to_value(&defaults.settings.margins).unwrap(),
        );
    }
    if !settings_val.contains_key("columnCount") {
        settings_val.insert(
            "columnCount".into(),
            serde_json::json!(defaults.settings.column_count),
        );
    }
    if !settings_val.contains_key("columnGutterMm") {
        settings_val.insert(
            "columnGutterMm".into(),
            serde_json::json!(defaults.settings.column_gutter_mm),
        );
    }
    if !settings_val.contains_key("baselineGrid") {
        settings_val.insert(
            "baselineGrid".into(),
            serde_json::to_value(&defaults.settings.baseline_grid).unwrap(),
        );
    }

    // Validate settings fields
    let margins_val = settings_val
        .get("margins")
        .and_then(Value::as_object)
        .ok_or_else(|| ProjectValidationError {
            path: "Project.settings.margins".into(),
            problem: "expected an object".into(),
        })?;
    for k in ["topMm", "bottomMm", "insideMm", "outsideMm"] {
        let v =
            margins_val
                .get(k)
                .and_then(Value::as_f64)
                .ok_or_else(|| ProjectValidationError {
                    path: format!("Project.settings.margins.{k}"),
                    problem: "expected a finite number".into(),
                })?;
        if v < 0.0 || !v.is_finite() {
            return fail(
                &format!("Project.settings.margins.{k}"),
                "cannot be negative",
            );
        }
    }

    // Check bleed / slug / TAC bounds
    for k in ["bleedMm", "slugMm"] {
        if let Some(v) = settings_val.get(k).and_then(Value::as_f64) {
            if !(0.0..=100.0).contains(&v) || !v.is_finite() {
                return fail(
                    &format!("Project.settings.{k}"),
                    "must be between 0 and 100",
                );
            }
        }
    }
    if let Some(cm) = settings_val
        .get("colorManagement")
        .and_then(Value::as_object)
    {
        if let Some(tac) = cm.get("tacLimit").and_then(Value::as_f64) {
            if !(100.0..=400.0).contains(&tac) || !tac.is_finite() {
                return fail(
                    "Project.settings.colorManagement.tacLimit",
                    "must be between 100 and 400",
                );
            }
        }
    }

    let bg_val = settings_val
        .get("baselineGrid")
        .and_then(Value::as_object)
        .ok_or_else(|| ProjectValidationError {
            path: "Project.settings.baselineGrid".into(),
            problem: "expected an object".into(),
        })?;
    if !bg_val.get("enabled").is_some_and(Value::is_boolean) {
        return fail(
            "Project.settings.baselineGrid.enabled",
            "expected true or false",
        );
    }
    let inc = bg_val
        .get("incrementPt")
        .and_then(Value::as_f64)
        .ok_or_else(|| ProjectValidationError {
            path: "Project.settings.baselineGrid.incrementPt".into(),
            problem: "expected a finite number".into(),
        })?;
    if inc <= 0.0 || !inc.is_finite() {
        return fail(
            "Project.settings.baselineGrid.incrementPt",
            "must be greater than zero",
        );
    }
    let start_mm = bg_val
        .get("startMm")
        .and_then(Value::as_f64)
        .ok_or_else(|| ProjectValidationError {
            path: "Project.settings.baselineGrid.startMm".into(),
            problem: "expected a finite number".into(),
        })?;
    if !start_mm.is_finite() {
        return fail(
            "Project.settings.baselineGrid.startMm",
            "expected a finite number",
        );
    }

    // Default top-level project fields if missing
    if !root.contains_key("layers") {
        root.insert(
            "layers".into(),
            serde_json::to_value(&defaults.layers).unwrap(),
        );
    }
    if !root.contains_key("activeLayerId") {
        root.insert(
            "activeLayerId".into(),
            Value::String(defaults.active_layer_id.clone()),
        );
    }
    if !root.contains_key("activeSpreadIndex") {
        root.insert(
            "activeSpreadIndex".into(),
            serde_json::json!(defaults.active_spread_index),
        );
    }
    if !root.contains_key("selectedElementIds") {
        root.insert("selectedElementIds".into(), Value::Array(Vec::new()));
    }
    if !root.contains_key("activeTool") {
        root.insert("activeTool".into(), Value::String("select".into()));
    }
    if !root.contains_key("zoom") {
        root.insert("zoom".into(), serde_json::json!(1.0));
    }
    if !root.contains_key("panX") {
        root.insert("panX".into(), serde_json::json!(0.0));
    }
    if !root.contains_key("panY") {
        root.insert("panY".into(), serde_json::json!(0.0));
    }
    if !root.contains_key("showGuides") {
        root.insert("showGuides".into(), Value::Bool(true));
    }
    if !root.contains_key("showBleed") {
        root.insert("showBleed".into(), Value::Bool(true));
    }
    if !root.contains_key("showBaselineGrid") {
        root.insert("showBaselineGrid".into(), Value::Bool(true));
    }
    if !root.contains_key("snapToGuides") {
        root.insert("snapToGuides".into(), Value::Bool(true));
    }
    if !root.contains_key("displayQuality") {
        root.insert("displayQuality".into(), Value::String("typical".into()));
    }
    if !root.contains_key("paragraphStyles") {
        root.insert(
            "paragraphStyles".into(),
            serde_json::to_value(&defaults.paragraph_styles).unwrap(),
        );
    }
    if !root.contains_key("masterSpreads") {
        root.insert(
            "masterSpreads".into(),
            serde_json::to_value(&defaults.master_spreads).unwrap(),
        );
    }

    // Spreads check
    let spreads_arr = root
        .get("spreads")
        .and_then(Value::as_array)
        .ok_or_else(|| ProjectValidationError {
            path: "Project.spreads".into(),
            problem: "at least one spread is required".into(),
        })?;
    if spreads_arr.is_empty() {
        return fail("Project.spreads", "at least one spread is required");
    }

    // Layers check
    let layers_arr = root
        .get("layers")
        .and_then(Value::as_array)
        .ok_or_else(|| ProjectValidationError {
            path: "Project.layers".into(),
            problem: "expected a list".into(),
        })?;
    if layers_arr.is_empty() {
        return fail("Project.layers", "at least one layer is required");
    }
    let mut layer_ids = HashSet::new();
    for (i, l) in layers_arr.iter().enumerate() {
        let lid = l
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| ProjectValidationError {
                path: format!("Project.layers[{i}].id"),
                problem: "expected text".into(),
            })?;
        if !layer_ids.insert(lid.to_string()) {
            return fail("Project.layers", "duplicate layer ID");
        }
    }

    // Check optional objectStyles
    if let Some(os) = root.get("objectStyles") {
        if !os.is_array() {
            return fail("Project.objectStyles", "expected a list");
        }
    }
    // Check optional comments
    if let Some(cm) = root.get("comments") {
        if !cm.is_array() {
            return fail("Project.comments", "expected a list");
        }
        for (i, c) in cm.as_array().unwrap().iter().enumerate() {
            if !c.is_object() {
                return fail(&format!("Project.comments[{i}]"), "expected an object");
            }
        }
    }

    // Validate elements within spreads and master spreads
    let mut all_spread_ids = HashSet::new();
    let mut all_element_ids = HashSet::new();

    let spreads_val = root
        .get_mut("spreads")
        .and_then(Value::as_array_mut)
        .unwrap();
    for (spread_idx, sp) in spreads_val.iter_mut().enumerate() {
        let sp_obj = sp.as_object_mut().ok_or_else(|| ProjectValidationError {
            path: format!("Project.spreads[{spread_idx}]"),
            problem: "expected an object".into(),
        })?;
        let sp_id =
            sp_obj
                .get("id")
                .and_then(Value::as_str)
                .ok_or_else(|| ProjectValidationError {
                    path: format!("Project.spreads[{spread_idx}].id"),
                    problem: "ID cannot be empty".into(),
                })?;
        if !all_spread_ids.insert(sp_id.to_string()) {
            return fail(
                &format!("Project spreads/masters[{spread_idx}]"),
                "duplicate spread ID",
            );
        }

        let pages_arr = sp_obj
            .get("pages")
            .and_then(Value::as_array)
            .ok_or_else(|| ProjectValidationError {
                path: format!("Project.spreads[{spread_idx}].pages"),
                problem: "expected a list".into(),
            })?;
        if pages_arr.is_empty() {
            return fail(
                &format!("Project spreads/masters[{spread_idx}]"),
                "at least one page is required",
            );
        }
        let mut page_ids = HashSet::new();
        let mut single_page_id = None;
        if pages_arr.len() == 1 {
            single_page_id = pages_arr[0]
                .get("id")
                .and_then(Value::as_str)
                .map(|s| s.to_string());
        }
        for (p_idx, p) in pages_arr.iter().enumerate() {
            let pid =
                p.get("id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| ProjectValidationError {
                        path: format!("Project.spreads[{spread_idx}].pages[{p_idx}].id"),
                        problem: "ID cannot be empty".into(),
                    })?;
            if !page_ids.insert(pid.to_string()) {
                return fail(
                    &format!("Project spreads/masters[{spread_idx}]"),
                    "duplicate page ID",
                );
            }
        }

        let elements_arr = sp_obj
            .get_mut("elements")
            .and_then(Value::as_array_mut)
            .ok_or_else(|| ProjectValidationError {
                path: format!("Project.spreads[{spread_idx}].elements"),
                problem: "expected a list".into(),
            })?;
        for (el_idx, el) in elements_arr.iter_mut().enumerate() {
            let path_prefix = format!("Project.spreads[{spread_idx}].elements[{el_idx}]");
            validate_element(
                el,
                &path_prefix,
                &page_ids,
                single_page_id.as_deref(),
                &mut all_element_ids,
            )?;
        }
    }

    // Also validate masterSpreads array and elements cleanly
    if let Some(masters_arr) = root.get_mut("masterSpreads").and_then(Value::as_array_mut) {
        let mut master_ids = HashSet::new();
        let mut parent_links: HashMap<String, String> = HashMap::new();
        for (m_idx, sp) in masters_arr.iter_mut().enumerate() {
            let sp_obj = sp.as_object_mut().ok_or_else(|| ProjectValidationError {
                path: format!("Project.masterSpreads[{m_idx}]"),
                problem: "expected an object".into(),
            })?;
            let sp_id = sp_obj
                .get("id")
                .and_then(Value::as_str)
                .ok_or_else(|| ProjectValidationError {
                    path: format!("Project.masterSpreads[{m_idx}].id"),
                    problem: "ID cannot be empty".into(),
                })?
                .to_string();
            if !master_ids.insert(sp_id.clone()) || !all_spread_ids.insert(sp_id.clone()) {
                return fail(
                    &format!("Project.masterSpreads[{m_idx}]"),
                    "duplicate master spread ID",
                );
            }
            if let Some(pid) = sp_obj.get("parentMasterId").and_then(Value::as_str) {
                parent_links.insert(sp_id, pid.to_string());
            }
            let pages_arr = sp_obj
                .get("pages")
                .and_then(Value::as_array)
                .ok_or_else(|| ProjectValidationError {
                    path: format!("Project.masterSpreads[{m_idx}].pages"),
                    problem: "expected a list".into(),
                })?;
            let mut page_ids = HashSet::new();
            let single_page_id = if pages_arr.len() == 1 {
                pages_arr[0]
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            } else {
                None
            };
            for (p_idx, p) in pages_arr.iter().enumerate() {
                let pid =
                    p.get("id")
                        .and_then(Value::as_str)
                        .ok_or_else(|| ProjectValidationError {
                            path: format!("Project.masterSpreads[{m_idx}].pages[{p_idx}].id"),
                            problem: "ID cannot be empty".into(),
                        })?;
                page_ids.insert(pid.to_string());
            }
            let elements_arr = sp_obj
                .get_mut("elements")
                .and_then(Value::as_array_mut)
                .ok_or_else(|| ProjectValidationError {
                    path: format!("Project.masterSpreads[{m_idx}].elements"),
                    problem: "expected a list".into(),
                })?;
            for (el_idx, el) in elements_arr.iter_mut().enumerate() {
                let path_prefix = format!("Project.masterSpreads[{m_idx}].elements[{el_idx}]");
                validate_element(
                    el,
                    &path_prefix,
                    &page_ids,
                    single_page_id.as_deref(),
                    &mut all_element_ids,
                )?;
            }
        }
        for mid in parent_links.keys() {
            let mut visited = HashSet::new();
            let mut cur = Some(mid);
            while let Some(c) = cur {
                if !visited.insert(c) {
                    return fail("Project.masterSpreads", "circular master page inheritance");
                }
                cur = parent_links.get(c);
            }
        }
    }

    // Deserialize into typed ProjectState
    let mut project: ProjectState =
        serde_json::from_value(value).map_err(|e| ProjectValidationError {
            path: "Project".into(),
            problem: e.to_string(),
        })?;

    // Cascade paragraph styles
    project.paragraph_styles = cascade_styles(project.paragraph_styles);

    // Active layer repair
    if !layer_ids.contains(&project.active_layer_id) && !project.layers.is_empty() {
        project.active_layer_id = project.layers[0].id.clone();
    }

    // Clamp active spread index
    if project.active_spread_index >= project.spreads.len() {
        project.active_spread_index = project.spreads.len().saturating_sub(1);
    }

    // Filter selection to active spread elements
    let active_ids: HashSet<String> = project.spreads[project.active_spread_index]
        .elements
        .iter()
        .map(|e| e.id().to_string())
        .collect();
    project
        .selected_element_ids
        .retain(|id| active_ids.contains(id));
    project.selected_element_id = project.selected_element_ids.first().cloned();

    // Clamp zoom to 0.2..=3.0
    project.zoom = project.zoom.clamp(0.2, 3.0);
    project.linking_from_frame_id = None;

    // Validate story linkages
    let text_frames = crate::story::index_story_frames(&project.spreads);
    let mut checked = HashMap::new();
    let mut ancestors = Vec::new();
    for frame in text_frames.values() {
        if frame.story_content.is_none() && frame.text_content.is_none() {
            continue;
        }
        if let Some(next_id) = &frame.next_frame_id {
            let next_frame = text_frames.get(next_id.as_str());
            if next_frame.and_then(|f| f.prev_frame_id.as_deref()) != Some(&frame.id) {
                return fail(&format!("Story {}", frame.id), "broken text-frame link");
            }
        }
        if let Some(prev_id) = &frame.prev_frame_id {
            let prev_frame = text_frames.get(prev_id.as_str());
            if prev_frame.and_then(|f| f.next_frame_id.as_deref()) != Some(&frame.id) {
                return fail(&format!("Story {}", frame.id), "broken text-frame link");
            }
        }
        // Each validated prefix ends at a head with a manuscript. Reuse
        // that result when checking the next frame in a long story.
        let mut current = *frame;
        loop {
            match checked.entry(current.id.as_str()) {
                std::collections::hash_map::Entry::Occupied(entry) if *entry.get() => break,
                std::collections::hash_map::Entry::Occupied(_) => {
                    return fail(&format!("Story {}", frame.id), "circular text-frame link");
                }
                std::collections::hash_map::Entry::Vacant(entry) => {
                    entry.insert(false);
                    ancestors.push(current.id.as_str());
                }
            }
            let Some(prev_id) = current.prev_frame_id.as_deref() else {
                if current.story_content.is_none() {
                    return fail(
                        &format!("Story {}", frame.id),
                        "the first frame is missing its manuscript",
                    );
                }
                break;
            };
            let Some(prev) = text_frames.get(prev_id) else {
                return fail(&format!("Story {}", frame.id), "missing text frame");
            };
            current = *prev;
        }
        for id in ancestors.drain(..) {
            *checked.get_mut(id).expect("ancestor is being checked") = true;
        }
    }

    // Clear stale master assignments
    let master_ids: HashSet<String> = project
        .master_spreads
        .iter()
        .map(|m| m.id.clone())
        .collect();
    for sp in &mut project.spreads {
        if let Some(mid) = &sp.master_spread_id {
            if !master_ids.contains(mid) {
                sp.master_spread_id = None;
            }
        }
    }

    Ok(project)
}

fn validate_element(
    el: &mut Value,
    path: &str,
    page_ids: &HashSet<String>,
    single_page_id: Option<&str>,
    all_element_ids: &mut HashSet<String>,
) -> Result<(), ProjectValidationError> {
    let obj = el.as_object_mut().ok_or_else(|| ProjectValidationError {
        path: path.into(),
        problem: "expected an object".into(),
    })?;

    let id = obj
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| ProjectValidationError {
            path: format!("{path}.id"),
            problem: "ID cannot be empty".into(),
        })?;
    if id.trim().is_empty() {
        return fail(&format!("{path}.id"), "ID cannot be empty");
    }
    if !all_element_ids.insert(id.to_string()) {
        return fail(
            "Project spreads/masters",
            &format!("duplicate element ID {id}"),
        );
    }

    let el_page_id =
        obj.get("pageId")
            .and_then(Value::as_str)
            .ok_or_else(|| ProjectValidationError {
                path: format!("{path}.pageId"),
                problem: "ID cannot be empty".into(),
            })?;
    if !page_ids.contains(el_page_id) {
        if let Some(target) = single_page_id {
            obj.insert("pageId".into(), Value::String(target.to_string()));
        } else {
            return fail(
                "Project spreads/masters",
                &format!("element {id} refers to a missing page"),
            );
        }
    }

    let el_type =
        obj.get("type")
            .and_then(Value::as_str)
            .ok_or_else(|| ProjectValidationError {
                path: format!("{path}.type"),
                problem: "unknown element type".into(),
            })?;
    if !matches!(el_type, "text" | "image" | "shape" | "table" | "path") {
        return fail(&format!("{path}.type"), "unknown element type");
    }

    let width = obj
        .get("width")
        .and_then(Value::as_f64)
        .ok_or_else(|| ProjectValidationError {
            path: format!("{path}.width"),
            problem: "expected a finite number".into(),
        })?;
    if width < 0.0 || !width.is_finite() {
        return fail(&format!("{path}.width"), "cannot be negative");
    }

    let height =
        obj.get("height")
            .and_then(Value::as_f64)
            .ok_or_else(|| ProjectValidationError {
                path: format!("{path}.height"),
                problem: "expected a finite number".into(),
            })?;
    if height < 0.0 || !height.is_finite() {
        return fail(&format!("{path}.height"), "cannot be negative");
    }

    if let Some(opacity) = obj.get("opacity").and_then(Value::as_f64) {
        if opacity < 0.0 || opacity > 1.0 || !opacity.is_finite() {
            return fail(&format!("{path}.opacity"), "must be between zero and one");
        }
    }

    if el_type == "text" {
        if !obj.contains_key("columnGutterMm") {
            obj.insert("columnGutterMm".into(), serde_json::json!(4.0));
        }
        if !obj.contains_key("backgroundColor") {
            obj.insert(
                "backgroundColor".into(),
                Value::String("transparent".into()),
            );
        }
        if !obj.contains_key("borderColor") {
            obj.insert("borderColor".into(), Value::String("transparent".into()));
        }
        if !obj.contains_key("borderWidthMm") {
            obj.insert("borderWidthMm".into(), serde_json::json!(0.0));
        }
        if !obj.contains_key("letterSpacingPt") {
            obj.insert("letterSpacingPt".into(), serde_json::json!(0.0));
        }
        if !obj.contains_key("alignment") {
            obj.insert("alignment".into(), Value::String("left".into()));
        }
        if !obj.contains_key("color") {
            obj.insert("color".into(), Value::String("#000000".into()));
        }
    } else if el_type == "table" {
        let rows =
            obj.get("rows")
                .and_then(Value::as_u64)
                .ok_or_else(|| ProjectValidationError {
                    path: format!("{path}.rows"),
                    problem: "expected a whole number".into(),
                })? as usize;
        let cols =
            obj.get("cols")
                .and_then(Value::as_u64)
                .ok_or_else(|| ProjectValidationError {
                    path: format!("{path}.cols"),
                    problem: "expected a whole number".into(),
                })? as usize;
        if cols > 200 {
            return fail(
                &format!("{path}.cols"),
                "tables support at most 200 columns",
            );
        }
        let cells =
            obj.get("cells")
                .and_then(Value::as_array)
                .ok_or_else(|| ProjectValidationError {
                    path: format!("{path}.cells"),
                    problem: "expected a list".into(),
                })?;
        if cells.len() != rows
            || cells
                .iter()
                .any(|r| r.as_array().is_none_or(|c| c.len() != cols))
        {
            return fail(
                &format!("{path}.cells"),
                "cell dimensions must match rows and cols",
            );
        }
    } else if el_type == "path" {
        let nodes =
            obj.get("nodes")
                .and_then(Value::as_array)
                .ok_or_else(|| ProjectValidationError {
                    path: format!("{path}.nodes"),
                    problem: "expected a list".into(),
                })?;
        for (ni, node) in nodes.iter().enumerate() {
            for coord in ["x", "y"] {
                if !node.get(coord).is_some_and(Value::is_number) {
                    return fail(
                        &format!("{path}.nodes[{ni}].{coord}"),
                        "expected a finite number",
                    );
                }
            }
            if let Some(hin) = node.get("handleIn") {
                for coord in ["x", "y"] {
                    if let Some(v) = hin.get(coord) {
                        if !v.is_number() {
                            return fail(
                                &format!("{path}.nodes[{ni}].handleIn.{coord}"),
                                "expected a finite number",
                            );
                        }
                    }
                }
            }
            if let Some(hout) = node.get("handleOut") {
                for coord in ["x", "y"] {
                    if let Some(v) = hout.get(coord) {
                        if !v.is_number() {
                            return fail(
                                &format!("{path}.nodes[{ni}].handleOut.{coord}"),
                                "expected a finite number",
                            );
                        }
                    }
                }
            }
        }
    } else if el_type == "image" {
        if let Some(fp) = obj.get("focalPoint").and_then(Value::as_object) {
            for coord in ["x", "y"] {
                if let Some(v) = fp.get(coord).and_then(Value::as_f64) {
                    if !(0.0..=1.0).contains(&v) || !v.is_finite() {
                        return fail(
                            &format!("{path}.focalPoint.{coord}"),
                            "must be between zero and one",
                        );
                    }
                }
            }
        }
    }

    Ok(())
}

pub fn cascade_styles(mut styles: Vec<ParagraphStyle>) -> Vec<ParagraphStyle> {
    let map: HashMap<String, ParagraphStyle> =
        styles.iter().map(|s| (s.id.clone(), s.clone())).collect();
    for style in &mut styles {
        let mut visited = HashSet::new();
        visited.insert(style.id.clone());
        let mut curr_based_on = style.based_on_id.clone();
        while let Some(parent_id) = curr_based_on {
            if !visited.insert(parent_id.clone()) {
                break; // Cycle detected, isolate
            }
            if let Some(parent) = map.get(&parent_id) {
                if style.font_family.is_empty() || style.font_family == "serif" {
                    style.font_family = parent.font_family.clone();
                }
                curr_based_on = parent.based_on_id.clone();
            } else {
                break;
            }
        }
    }
    styles
}
