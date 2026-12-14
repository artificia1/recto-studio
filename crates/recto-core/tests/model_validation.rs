use recto_core::model::*;

#[test]
fn validates_a_long_text_thread_and_rejects_a_loop() {
    let mut state = ProjectState::default();
    let spread = &mut state.spreads[0];
    let page_id = spread.pages[0].id.clone();
    let count = 2048usize;
    spread.elements = (0..count)
        .map(|index| {
            CanvasElement::from(TextElement {
                id: format!("frame-{index}"),
                page_id: page_id.clone(),
                prev_frame_id: index.checked_sub(1).map(|prev| format!("frame-{prev}")),
                next_frame_id: (index + 1 < count).then(|| format!("frame-{}", index + 1)),
                story_content: Some(recto_core::story::plain_story("A line of text.", None)),
                ..Default::default()
            })
        })
        .collect();
    let defaults = ProjectState::default();
    let parsed = parse_project(&serde_json::to_string(&state).unwrap(), &defaults).unwrap();
    assert_eq!(parsed.spreads[0].elements.len(), count);

    let elements = &mut state.spreads[0].elements;
    let CanvasElement::Text(head) = &mut elements[0] else {
        unreachable!()
    };
    head.prev_frame_id = Some(format!("frame-{}", count - 1));
    let CanvasElement::Text(tail) = &mut elements[count - 1] else {
        unreachable!()
    };
    tail.next_frame_id = Some("frame-0".into());
    let error = parse_project(&serde_json::to_string(&state).unwrap(), &defaults).unwrap_err();
    assert_eq!(error.problem, "circular text-frame link");
}

#[test]
fn test_default_project_initialization() {
    let default_state = ProjectState::default();
    assert_eq!(default_state.settings.title, "Recto Editorial Spread");
    assert_eq!(default_state.settings.width_mm, 210.0);
    assert_eq!(default_state.settings.height_mm, 297.0);
    assert_eq!(default_state.spreads.len(), 1);
    assert_eq!(default_state.spreads[0].pages.len(), 1);
    assert_eq!(default_state.layers.len(), 3);
    assert_eq!(default_state.active_layer_id, "layer-1");

    // Serialize and deserialize round-trip
    let json = serde_json::to_string(&default_state).expect("Serialization failed");
    let parsed = parse_project(&json, &default_state).expect("Parsing default project failed");
    assert_eq!(parsed.settings.title, default_state.settings.title);
    assert_eq!(parsed.settings.width_mm, default_state.settings.width_mm);
    assert_eq!(parsed.settings.height_mm, default_state.settings.height_mm);
}

#[test]
fn test_corrupt_state_handling_and_repair() {
    let default_state = ProjectState::default();

    // Rejects non-JSON
    assert!(parse_project("invalid json", &default_state).is_err());
    assert!(parse_project("null", &default_state).is_err());
    assert!(parse_project("[]", &default_state).is_err());
    assert!(parse_project("{}", &default_state).is_err());

    // Rejects negative dimensions
    let mut invalid = serde_json::to_value(&default_state).unwrap();
    invalid["settings"]["widthMm"] = serde_json::json!(-10.0);
    let err = parse_project(&invalid.to_string(), &default_state).unwrap_err();
    assert_eq!(err.path, "Project.settings.widthMm");

    // Rejects empty spreads
    let mut invalid = serde_json::to_value(&default_state).unwrap();
    invalid["spreads"] = serde_json::json!([]);
    let err = parse_project(&invalid.to_string(), &default_state).unwrap_err();
    assert_eq!(err.path, "Project.spreads");

    // Rejects negative element dimensions
    let mut invalid = serde_json::to_value(&default_state).unwrap();
    invalid["spreads"][0]["elements"] = serde_json::json!([
        {
            "id": "e1",
            "pageId": "page-1",
            "type": "text",
            "x": 10,
            "y": 10,
            "width": -5,
            "height": 20,
            "rotation": 0,
            "opacity": 1,
            "zIndex": 1,
            "locked": false,
            "text": "Hello",
            "fontFamily": "Inter",
            "fontSizePt": 12,
            "lineHeight": 1.2,
            "letterSpacingPt": 0,
            "alignment": "left",
            "columns": 1,
            "columnGutterMm": 4,
            "backgroundColor": "transparent",
            "borderColor": "transparent",
            "borderWidthMm": 0
        }
    ]);
    let err = parse_project(&invalid.to_string(), &default_state).unwrap_err();
    assert_eq!(err.path, "Project.spreads[0].elements[0].width");

    // Repair stale selection, spread index, and zoom
    let mut repair_case = serde_json::to_value(&default_state).unwrap();
    repair_case["activeSpreadIndex"] = serde_json::json!(999);
    repair_case["selectedElementIds"] = serde_json::json!(["missing-element-id"]);
    repair_case["zoom"] = serde_json::json!(10.0);

    let repaired = parse_project(&repair_case.to_string(), &default_state).expect("Repair failed");
    assert_eq!(
        repaired.active_spread_index,
        default_state.spreads.len() - 1
    );
    assert_eq!(repaired.selected_element_ids.len(), 0);
    assert_eq!(repaired.selected_element_id, None);
    assert_eq!(repaired.zoom, 3.0); // clamped to 3.0

    // Repair legacy single-page spread element referencing obsolete pageId
    let mut legacy_page = serde_json::to_value(&default_state).unwrap();
    legacy_page["spreads"][0]["elements"] = serde_json::json!([
        {
            "id": "e1",
            "pageId": "obsolete-page-id",
            "type": "shape",
            "x": 0,
            "y": 0,
            "width": 10,
            "height": 10,
            "rotation": 0,
            "opacity": 1,
            "zIndex": 1,
            "locked": false,
            "shapeKind": "rectangle",
            "fillColor": "#000",
            "strokeColor": "#000",
            "strokeWidthMm": 1,
            "strokeDash": "solid"
        }
    ]);
    let repaired_page =
        parse_project(&legacy_page.to_string(), &default_state).expect("Page ID repair failed");
    assert_eq!(repaired_page.spreads[0].elements[0].page_id(), "page-1");
}

#[test]
fn test_units_and_coordinate_transformations() {
    // mm to pt at 72 DPI (1 inch = 25.4 mm = 72 pt)
    let one_inch_mm = 25.4;
    assert!((mm_to_pt(one_inch_mm) - 72.0).abs() < 1e-6);
    assert!((pt_to_mm(72.0) - 25.4).abs() < 1e-6);

    // mm to px at 72 DPI
    assert!((mm_to_px(one_inch_mm, 72.0) - 72.0).abs() < 1e-6);
    assert!((px_to_mm(72.0, 72.0) - 25.4).abs() < 1e-6);

    // mm to px at 300 DPI
    assert!((mm_to_px(one_inch_mm, 300.0) - 300.0).abs() < 1e-6);
    assert!((px_to_mm(300.0, 300.0) - 25.4).abs() < 1e-6);

    // Screen 96 DPI
    assert!((mm_to_screen_px(one_inch_mm, 1.0) - 96.0).abs() < 1e-6);
    assert!((screen_px_to_mm(96.0, 1.0) - 25.4).abs() < 1e-6);
    assert!((mm_to_screen_px(one_inch_mm, 2.0) - 192.0).abs() < 1e-6);

    // A4 dimensions in pt: 210 x 297 mm
    let a4_w_pt = mm_to_pt(210.0);
    let a4_h_pt = mm_to_pt(297.0);
    assert!((a4_w_pt - 595.27559).abs() < 0.01);
    assert!((a4_h_pt - 841.88976).abs() < 0.01);
}
