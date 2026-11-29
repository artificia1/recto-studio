use recto_core::export::*;
use recto_core::model::types::*;

#[test]
fn test_pdf_geometry_and_slug_calculations() {
    let default_state = ProjectState::default();
    assert_eq!(default_state.settings.width_mm, 210.0);
    assert_eq!(default_state.settings.height_mm, 297.0);
    assert_eq!(default_state.settings.bleed_mm, 3.0);

    let geom = PdfPageGeometry::new(
        default_state.settings.width_mm,
        default_state.settings.height_mm,
        true,
        default_state.settings.bleed_mm,
        true,
    );

    // 210 + 3*2 + 14*2 = 244 mm
    assert_eq!(geom.total_width_mm, 244.0);
    // 297 + 3*2 + 14*2 = 331 mm
    assert_eq!(geom.total_height_mm, 331.0);
}

#[test]
fn test_pdf_geometry_trimmed_bleed_free() {
    let default_state = ProjectState::default();
    let geom = PdfPageGeometry::new(
        default_state.settings.width_mm,
        default_state.settings.height_mm,
        false,
        default_state.settings.bleed_mm,
        false,
    );

    assert_eq!(geom.total_width_mm, 210.0);
    assert_eq!(geom.total_height_mm, 297.0);
}

#[test]
fn test_imposition_plan_mini_zine() {
    let plan = plan_imposition(8, 3, 8).expect("Imposition failed");
    assert_eq!(plan.sheets, 1);
    assert_eq!(plan.side_count(), 1);

    let side = plan.side(0).expect("Side 0 failed");
    assert_eq!(side.panels, [5, 4, 3, 2, 6, 7, 8, 1]);
}

#[test]
fn test_imposition_plan_saddle_stitch() {
    let plan = plan_imposition(16, 0, 16).expect("Imposition failed");
    assert_eq!(plan.sheets, 4);
    assert_eq!(plan.side_count(), 8);

    let front0 = plan.side(0).expect("Side 0 failed");
    assert!(!front0.back);
    assert_eq!(front0.panels[0], 16);
    assert_eq!(front0.panels[1], 1);

    let back0 = plan.side(1).expect("Side 1 failed");
    assert!(back0.back);
    assert_eq!(back0.panels[0], 2);
    assert_eq!(back0.panels[1], 15);
}
