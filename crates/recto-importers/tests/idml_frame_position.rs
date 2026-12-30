//! Where a frame lands on its page. InDesign puts the vertical origin of a spread at the middle
//! of its pages, so a frame's y is measured from there, not from the top of the page.
//!
//! The package built here is small and written the way InDesign writes IDML.
//! `layout-cases.idml` is a real InDesign 21.4 document (10 pages, 160 x 220 mm).

use recto_core::model::types::{CanvasElement, ProjectState};
use recto_importers::parse_idml_package;
use std::io::Write;
use zip::write::SimpleFileOptions;
use zip::ZipWriter;

fn build_zip(entries: &[(&str, String)]) -> Vec<u8> {
    let mut cursor = std::io::Cursor::new(Vec::new());
    {
        let mut zip = ZipWriter::new(&mut cursor);
        for (name, text) in entries {
            zip.start_file(*name, SimpleFileOptions::default()).unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
    }
    cursor.into_inner()
}

/// A 160 x 220 mm page (453.54 x 623.62 pt). Its transform moves the origin to the page's
/// vertical middle: ty = -311.81. The frame is 20 mm from the left and 27 mm from the top.
fn book() -> Vec<u8> {
    let page = "Page Self=\"page\" GeometricBounds=\"0 0 623.62 453.54\" ItemTransform=\"1 0 0 1 0 -311.81\"";
    // Frame bounds are in the frame's own coordinates; its transform puts it on the spread.
    // 56.69 pt = 20 mm; the top is -311.81 + 76.54 pt = 27 mm below the page top.
    let spread = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<idPkg:Spread xmlns:idPkg="http://ns.adobe.com/AdobeInDesign/idml/1.0/packaging">
  <Spread Self="one">
    <{page}/>
    <TextFrame Self="frame" ParentStory="story" ItemTransform="1 0 0 1 0 -311.81"
      GeometricBounds="76.54 56.69 546.61 396.85"/>
    <Rectangle Self="box" ItemTransform="1 0 0 1 0 -311.81"
      GeometricBounds="76.54 56.69 546.61 396.85"/>
  </Spread>
</idPkg:Spread>"#
    );
    build_zip(&[
        (
            "designmap.xml",
            r#"<Document><idPkg:Spread src="Spreads/Spread_one.xml"/></Document>"#.into(),
        ),
        ("Spreads/Spread_one.xml", spread),
        (
            "Stories/Story_story.xml",
            r#"<Story Self="story"><ParagraphStyleRange><CharacterStyleRange><Content>Text</Content></CharacterStyleRange></ParagraphStyleRange></Story>"#.into(),
        ),
    ])
}

fn frames(project: &ProjectState) -> Vec<(String, f64, f64, f64, f64)> {
    project
        .spreads
        .iter()
        .flat_map(|spread| spread.elements.iter())
        .filter_map(|element| match element {
            CanvasElement::Text(t) => Some((t.page_id.clone(), t.x, t.y, t.width, t.height)),
            _ => None,
        })
        .collect()
}

#[test]
fn frame_is_measured_from_the_top_of_its_page() {
    let project = parse_idml_package(&book()).unwrap();
    let f = frames(&project);
    assert_eq!(f.len(), 1);
    let (_, x, y, w, h) = f[0].clone();
    // The fixture writes points to two decimals and the importer keeps that precision.
    assert!(
        (x - 20.0).abs() < 0.01 && (y - 27.0).abs() < 0.01,
        "{x}, {y}"
    );
    assert!(
        (w - 120.0).abs() < 0.2 && (h - 166.0).abs() < 0.2,
        "{w} x {h}"
    );
}

#[test]
fn other_page_items_are_measured_from_the_top_too() {
    let project = parse_idml_package(&book()).unwrap();
    let shape = project
        .spreads
        .iter()
        .flat_map(|spread| spread.elements.iter())
        .find_map(|element| match element {
            CanvasElement::Shape(s) => Some((s.x, s.y)),
            _ => None,
        })
        .expect("the rectangle");
    assert!(
        (shape.0 - 20.0).abs() < 0.01 && (shape.1 - 27.0).abs() < 0.01,
        "{shape:?}"
    );
}

#[test]
fn every_frame_of_the_real_document_lies_inside_its_page() {
    let bytes = include_bytes!("fixtures/idml/layout-cases.idml");
    let project = parse_idml_package(bytes).unwrap();
    let (page_w, page_h) = (project.settings.width_mm, project.settings.height_mm);
    let all = frames(&project);
    assert_eq!(all.len(), 9, "one text frame on every page but one");
    for (page, x, y, w, h) in all {
        // Small tolerance for rounding to 0.1 mm.
        assert!(
            x >= -0.2 && y >= -0.2 && x + w <= page_w + 0.2 && y + h <= page_h + 0.2,
            "frame on {page} is at {x}, {y} ({w} x {h}) on a {page_w} x {page_h} page"
        );
    }
}
