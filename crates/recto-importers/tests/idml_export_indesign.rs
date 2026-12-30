//! The shape of an exported IDML package, as Adobe InDesign 21.4 reads it. Each point here was
//! found by opening exports in InDesign: without them the package does not open, or opens with
//! empty frames or extra pages.

use recto_core::model::types::{CanvasElement, ProjectState, TextElement};
use recto_export::idml_export::export_document_to_idml_bytes;
use recto_importers::parse_idml_package;
use std::io::Read;

fn part(bytes: &[u8], name: &str) -> String {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let mut text = String::new();
    zip.by_name(name)
        .unwrap()
        .read_to_string(&mut text)
        .unwrap();
    text
}

fn book() -> ProjectState {
    let mut state = recto_core::model::defaults::initial_editorial_state();
    state.settings.facing_pages = true;
    let spread = &mut state.spreads[0];
    let page_id = spread.pages[0].id.clone();
    spread.elements.push(CanvasElement::from(TextElement {
        id: "check-frame".into(),
        page_id,
        x: 20.0,
        y: 30.0,
        width: 100.0,
        height: 40.0,
        columns: 2,
        column_gutter_mm: 5.0,
        padding_mm: 2.0,
        opacity: 0.5,
        text: "Text".into(),
        ..Default::default()
    }));
    state
}

#[test]
fn the_package_declares_itself_and_names_stories_as_indesign_does() {
    let bytes = export_document_to_idml_bytes(&book()).unwrap();
    let map = part(&bytes, "designmap.xml");
    assert!(map.contains(r#"<?aid style="50" type="document""#));
    let list = map.split(r#"StoryList=""#).nth(1).unwrap();
    let names: Vec<&str> = list.split('"').next().unwrap().split(' ').collect();
    assert!(!names.is_empty());
    for name in names {
        let digits = name.strip_prefix('u').unwrap();
        assert!(digits.chars().all(|c| c.is_ascii_hexdigit()), "{name}");
        assert!(part(&bytes, &format!("Stories/{name}.xml"))
            .contains(&format!(r#"<Story Self="{name}">"#)));
    }
    // Spreads come before the stories they refer to.
    assert!(map.rfind("<idPkg:Spread ").unwrap() < map.find("<idPkg:Story ").unwrap());
}

#[test]
fn values_indesign_reads_from_child_elements_are_written_there() {
    let bytes = export_document_to_idml_bytes(&book()).unwrap();
    let styles = part(&bytes, "Resources/Styles.xml");
    assert!(styles.contains(r#"<Leading type="unit">"#));
    assert!(!styles.contains(r#" Leading=""#));
    let preferences = part(&bytes, "Resources/Preferences.xml");
    assert!(preferences.contains(r#"PagesPerDocument="1""#));
    let spread = part(&bytes, "Spreads/Spread_s1.xml");
    assert!(spread.contains("PageCount="));
    assert!(spread.contains(r#"<TextFramePreference TextColumnCount="2""#));
    assert!(spread.contains(r#"<BlendingSetting Opacity="50"/>"#));
    assert!(part(&bytes, "Resources/Graphic.xml")
        .contains(r#"<StrokeStyle Self="StrokeStyle/$ID/Solid""#));
}

#[test]
fn columns_insets_and_position_survive_the_round_trip() {
    let restored = parse_idml_package(&export_document_to_idml_bytes(&book()).unwrap()).unwrap();
    let frame = restored
        .spreads
        .iter()
        .flat_map(|s| &s.elements)
        .find_map(|e| match e {
            CanvasElement::Text(t) if t.id.contains("check-frame") => Some(t),
            _ => None,
        })
        .expect("the frame");
    assert_eq!(frame.columns, 2);
    assert!((frame.column_gutter_mm - 5.0).abs() < 0.01);
    assert!((frame.padding_mm - 2.0).abs() < 0.01);
    assert!((frame.opacity - 0.5).abs() < 1e-6);
    assert!((frame.x - 20.0).abs() < 0.01, "{}", frame.x);
}

#[test]
fn object_styles_keep_insets_and_opacity_in_child_elements() {
    let mut state = book();
    state.object_styles = Some(vec![recto_core::model::types::ObjectStyle {
        id: "boxed".into(),
        name: "Boxed".into(),
        padding_mm: Some(3.0),
        opacity: Some(0.8),
        ..Default::default()
    }]);
    let bytes = export_document_to_idml_bytes(&state).unwrap();
    let styles = part(&bytes, "Resources/Styles.xml");
    assert!(!styles.contains(r#" InsetSpacing=""#));
    assert!(!styles.contains(r#"<ObjectStyle Self="ObjectStyle/boxed" Name="Boxed" Opacity"#));
    let restored = parse_idml_package(&bytes).unwrap();
    let style = restored
        .object_styles
        .iter()
        .flatten()
        .find(|s| s.id == "boxed")
        .expect("the style");
    assert!((style.padding_mm.unwrap() - 3.0).abs() < 0.01);
    assert!((style.opacity.unwrap() - 0.8).abs() < 1e-6);
}
