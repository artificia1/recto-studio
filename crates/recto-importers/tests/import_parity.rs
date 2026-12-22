use flate2::write::GzEncoder;
use flate2::Compression;
use recto_core::model::defaults::initial_editorial_state;
use recto_core::model::types::CanvasElement;
use recto_core::model::validation::validate_project_value;
use recto_importers::{
    ingest_manuscript, parse_docx_content, parse_idml_package, parse_indd_to_project_state,
    parse_psd_file, parse_scribus_document,
};
use std::io::Write;
use zip::write::SimpleFileOptions;
use zip::ZipWriter;

fn build_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut cursor = std::io::Cursor::new(Vec::new());
    {
        let mut zip = ZipWriter::new(&mut cursor);
        let opts = SimpleFileOptions::default();
        for (name, bytes) in entries {
            zip.start_file(*name, opts).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap();
    }
    cursor.into_inner()
}

#[test]
fn parses_editorial_interchange_idml_and_custom_idml_elements() {
    let designmap = br#"<?xml version="1.0" encoding="UTF-8"?>
<Document xmlns:idPkg="http://ns.adobe.com/AdobeInDesign/idml/1.0/packaging" Name="Parity.idml">
  <idPkg:Spread src="Spreads/Spread_1.xml"/>
  <idPkg:Story src="Stories/Story_1.xml"/>
  <idPkg:Styles src="Resources/Styles.xml"/>
  <idPkg:Graphic src="Resources/Graphic.xml"/>
</Document>"#;
    let styles = br#"<?xml version="1.0" encoding="UTF-8"?>
<idPkg:Styles xmlns:idPkg="http://ns.adobe.com/AdobeInDesign/idml/1.0/packaging">
  <RootParagraphStyleGroup>
    <ParagraphStyle Self="ParagraphStyle/Headline" Name="Headline" PointSize="24" FontStyle="Bold" AppliedFont="Georgia" Leading="28"/>
  </RootParagraphStyleGroup>
</idPkg:Styles>"#;
    let graphic = br##"<?xml version="1.0" encoding="UTF-8"?>
<idPkg:Graphic xmlns:idPkg="http://ns.adobe.com/AdobeInDesign/idml/1.0/packaging">
  <Color Self="Color/Ink" ColorValue="10 20 30 40"/>
  <Swatch Self="Swatch/Blue" ColorValue="100 50 0 0"/>
</idPkg:Graphic>"##;
    let story = br#"<?xml version="1.0" encoding="UTF-8"?>
<idPkg:Story xmlns:idPkg="http://ns.adobe.com/AdobeInDesign/idml/1.0/packaging">
  <Story Self="s1">
    <ParagraphStyleRange AppliedParagraphStyle="ParagraphStyle/Headline">
      <CharacterStyleRange><Content>Chapter One</Content></CharacterStyleRange>
    </ParagraphStyleRange>
  </Story>
</idPkg:Story>"#;
    let spread = br#"<?xml version="1.0" encoding="UTF-8"?>
<idPkg:Spread xmlns:idPkg="http://ns.adobe.com/AdobeInDesign/idml/1.0/packaging">
  <Spread Self="sp1">
    <Page Self="p1" GeometricBounds="0 0 841.89 595.28" ItemTransform="1 0 0 1 0 0"/>
    <TextFrame Self="tf1" ParentStory="s1" ItemTransform="1 0 0 1 72 72">
      <Properties><PathGeometry><GeometryPathType PathOpen="false"><PathPointArray>
        <PathPointType Anchor="0 0" LeftDirection="0 0" RightDirection="0 0"/>
        <PathPointType Anchor="200 0" LeftDirection="200 0" RightDirection="200 0"/>
        <PathPointType Anchor="200 100" LeftDirection="200 100" RightDirection="200 100"/>
        <PathPointType Anchor="0 100" LeftDirection="0 100" RightDirection="0 100"/>
      </PathPointArray></GeometryPathType></PathGeometry></Properties>
    </TextFrame>
    <Polygon Self="poly1" ItemTransform="1 0 0 1 72 200" FillColor="Color/Ink">
      <Properties><PathGeometry><GeometryPathType PathOpen="false"><PathPointArray>
        <PathPointType Anchor="0 0" LeftDirection="0 0" RightDirection="0 0"/>
        <PathPointType Anchor="50 0" LeftDirection="50 0" RightDirection="50 0"/>
        <PathPointType Anchor="25 40" LeftDirection="25 40" RightDirection="25 40"/>
      </PathPointArray></GeometryPathType></PathGeometry></Properties>
    </Polygon>
  </Spread>
</idPkg:Spread>"#;

    let zip = build_zip(&[
        ("designmap.xml", designmap),
        ("Resources/Styles.xml", styles),
        ("Resources/Graphic.xml", graphic),
        ("Stories/Story_1.xml", story),
        ("Spreads/Spread_1.xml", spread),
    ]);
    let state = parse_idml_package(&zip).unwrap();
    assert_eq!(state.spreads.len(), 1);
    assert!(
        state.spreads[0]
            .elements
            .iter()
            .any(|el| matches!(el, CanvasElement::Text(t) if t.text.contains("Chapter One"))),
        "elements={:?}",
        state.spreads[0].elements
    );
    assert!(state.spreads[0]
        .elements
        .iter()
        .any(|el| matches!(el, CanvasElement::Path(p) if p.nodes.len() == 3)));
}

#[test]
fn converts_docx_and_ingests_markdown_manuscript() {
    let document_xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p>
      <w:pPr><w:pStyle w:val="Heading1"/></w:pPr>
      <w:r><w:t>Rust Publishing</w:t></w:r>
    </w:p>
    <w:p>
      <w:r><w:rPr><w:b/></w:rPr><w:t>Bold</w:t></w:r>
      <w:r><w:t> copy</w:t></w:r>
    </w:p>
  </w:body>
</w:document>"#;
    let docx = build_zip(&[("word/document.xml", document_xml)]);
    let story = parse_docx_content(&docx).unwrap();
    assert!(story.formatted_text.contains("Rust Publishing"));
    assert!(story.formatted_text.contains("Bold copy"));

    let md = ingest_manuscript("chapter.md", b"# Rust Publishing\n\nBody paragraph.").unwrap();
    assert!(md.word_count >= 4);
    assert!(md.content.paragraphs.len() >= 2);
}

#[test]
fn imports_gzipped_scribus_and_carves_indd_and_psd() {
    let sla = br#"<?xml version="1.0" encoding="UTF-8"?>
<SCRIBUSUTF8NEW Version="1.6.1">
  <DOCUMENT PAGEWIDTH="595.28" PAGEHEIGHT="841.89" MARGINS="36 36 36 36" PAGETITLE="ParityZine">
    <COLOR NAME="ProcessCyan" CMYK="1.0 0 0 0"/>
    <LAYER NAME="Main" NUM="0" VIEW="1" PRINT="1" EDIT="1"/>
    <PAGE PAGEWITH="0" NUM="0" PAGEXPOS="100" PAGEYPOS="20" PAGEWIDTH="595.28" PAGEHEIGHT="841.89"/>
    <PAGEOBJECT OwnPage="0" PTYPE="4" XPOS="140" YPOS="60" WIDTH="200" HEIGHT="120" LAYER="0">
      <StoryText><ITEXT CH="Hello Scribus"/></StoryText>
    </PAGEOBJECT>
  </DOCUMENT>
</SCRIBUSUTF8NEW>"#;
    let mut gz = GzEncoder::new(Vec::new(), Compression::default());
    gz.write_all(sla).unwrap();
    let gz_bytes = gz.finish().unwrap();
    let res = parse_scribus_document(&gz_bytes, "parity.sla.gz").unwrap();
    assert!(res.project.spreads[0]
        .elements
        .iter()
        .any(|el| matches!(el, CanvasElement::Text(t) if t.text.contains("Hello Scribus"))));

    // Minimal valid empty RGB 1x1 uncompressed PSD
    let mut rgb_psd = vec![0u8; 26 + 4 + 4 + 4 + 2 + 3];
    rgb_psd[0..4].copy_from_slice(b"8BPS");
    rgb_psd[4..6].copy_from_slice(&1u16.to_be_bytes());
    rgb_psd[12..14].copy_from_slice(&3u16.to_be_bytes());
    rgb_psd[14..18].copy_from_slice(&1u32.to_be_bytes());
    rgb_psd[18..22].copy_from_slice(&1u32.to_be_bytes());
    rgb_psd[22..24].copy_from_slice(&8u16.to_be_bytes());
    rgb_psd[24..26].copy_from_slice(&3u16.to_be_bytes());
    let summary = parse_psd_file(&rgb_psd).unwrap();
    assert_eq!(summary.width, 1);
    assert_eq!(summary.height, 1);
    assert_eq!(summary.color_mode, "RGB");
    assert_eq!(summary.composite_rgba.len(), 4);

    // INDD invalid signature returns clean Err
    assert!(parse_indd_to_project_state(b"not indd", Some("bad.indd")).is_err());
}

#[test]
fn idml_style_inheritance_and_cycles_do_not_hang() {
    let designmap = br#"<?xml version="1.0" encoding="UTF-8"?>
<Document xmlns:idPkg="http://ns.adobe.com/AdobeInDesign/idml/1.0/packaging">
  <idPkg:Spread src="Spreads/Spread_one.xml"/>
  <idPkg:Story src="Stories/Story_one.xml"/>
  <idPkg:Styles src="Resources/Styles.xml"/>
</Document>"#;
    let styles = br#"<?xml version="1.0" encoding="UTF-8"?>
<idPkg:Styles xmlns:idPkg="http://ns.adobe.com/AdobeInDesign/idml/1.0/packaging">
  <RootParagraphStyleGroup>
    <ParagraphStyle Self="ParagraphStyle/Heading&amp;Review" Name="Heading/Review" PointSize="12">
      <Properties><BasedOn type="object">ParagraphStyle/Middle</BasedOn></Properties>
    </ParagraphStyle>
    <ParagraphStyle Self="ParagraphStyle/Middle" Name="Middle" BasedOn="ParagraphStyle/Base" />
    <ParagraphStyle Self="ParagraphStyle/Base" Name="Base" Leading="18" Justification="CenterAlign">
      <Properties><AppliedFont type="string">Open Sans</AppliedFont></Properties>
    </ParagraphStyle>
    <ParagraphStyle Self="ParagraphStyle/A" Name="Cycle A" BasedOn="ParagraphStyle/B" AppliedFont="Georgia"/>
    <ParagraphStyle Self="ParagraphStyle/B" Name="Cycle B" BasedOn="ParagraphStyle/A" Justification="RightAlign"/>
  </RootParagraphStyleGroup>
</idPkg:Styles>"#;
    let story = br#"<?xml version="1.0" encoding="UTF-8"?>
<idPkg:Story xmlns:idPkg="http://ns.adobe.com/AdobeInDesign/idml/1.0/packaging">
  <Story Self="story1">
    <ParagraphStyleRange AppliedParagraphStyle="ParagraphStyle/Heading&amp;Review">
      <CharacterStyleRange><Content>Editorial review</Content></CharacterStyleRange>
    </ParagraphStyleRange>
  </Story>
</idPkg:Story>"#;
    let spread = br#"<?xml version="1.0" encoding="UTF-8"?>
<idPkg:Spread xmlns:idPkg="http://ns.adobe.com/AdobeInDesign/idml/1.0/packaging">
  <Spread Self="sp1">
    <Page Self="p1"/><Page Self="p2"/>
    <TextFrame Self="tf1" ParentStory="story1" GeometricBounds="0 0 200 400"/>
  </Spread>
</idPkg:Spread>"#;
    let zip = build_zip(&[
        ("designmap.xml", designmap),
        ("Resources/Styles.xml", styles),
        ("Stories/Story_one.xml", story),
        ("Spreads/Spread_one.xml", spread),
    ]);
    let project = parse_idml_package(&zip).expect("IDML parse with cyclic styles failed");
    assert!(validate_project_value(
        serde_json::to_value(&project).unwrap(),
        &initial_editorial_state()
    )
    .is_ok());
    let get = |name: &str| {
        project
            .paragraph_styles
            .iter()
            .find(|s| s.name == name)
            .unwrap()
    };
    let heading = get("Heading/Review");
    assert_eq!(heading.font_family, "Open Sans");
    assert_eq!(heading.line_height, 1.5);
    assert_eq!(heading.alignment, "center");
    assert_eq!(heading.based_on_id.as_ref(), Some(&get("Middle").id));
    assert_eq!(get("Cycle A").based_on_id, None);
    assert_eq!(get("Cycle B").based_on_id, None);
    assert_eq!(get("Cycle B").alignment, "right");
    assert_eq!(project.spreads[0].pages.len(), 2);
}

#[test]
fn idml_typography_survives_import_and_project_validation() {
    let styles = br#"<Styles>
        <ParagraphStyle Self="ParagraphStyle/Title" Name="Title" BasedOn="$ID/NormalParagraphStyle"
                        PointSize="20" Leading="Auto" AutoLeading="135" GridAlignment="None"
                        Tracking="-25" FontStyle="Regular" Justification="CenterAlign"/>
        <ParagraphStyle Self="ParagraphStyle/$ID/NormalParagraphStyle" Name="$ID/NormalParagraphStyle"
                        PointSize="12" GridAlignment="AlignBaseLine">
            <Properties><BasedOn type="object">$ID/[No paragraph style]</BasedOn></Properties>
        </ParagraphStyle>
        <ParagraphStyle Self="ParagraphStyle/$ID/[No paragraph style]" Name="$ID/[No paragraph style]"
                        FontStyle="Bold Italic" Tracking="50">
            <Properties><AppliedFont type="string">Literata</AppliedFont>
                <Leading type="enumeration">Auto</Leading></Properties>
        </ParagraphStyle>
    </Styles>"#;
    let prefs = br#"<Preferences>
        <GridPreference BaselineStart="9" BaselineDivision="14.4" BaselineGridRelativeOption="TopOfMargin" BaselineShown="false"/>
        <MarginPreference Top="36"/>
    </Preferences>"#;
    let story = br#"<Story Self="s">
        <ParagraphStyleRange AppliedParagraphStyle="ParagraphStyle/Title">
            <CharacterStyleRange><Content>Page <?ACE 18?></Content><Br/></CharacterStyleRange>
        </ParagraphStyleRange>
        <ParagraphStyleRange AppliedParagraphStyle="$ID/NormalParagraphStyle">
            <CharacterStyleRange><Content>Body</Content><Br/><Br/><Content>Next</Content></CharacterStyleRange>
        </ParagraphStyleRange>
    </Story>"#;
    let spread = br#"<Spread Self="sp"><Page Self="p" GeometricBounds="0 0 648 432"/><TextFrame Self="t" ParentStory="s" GeometricBounds="0 0 200 400"/></Spread>"#;
    let package = build_zip(&[
        ("Resources/Styles.xml", styles),
        ("Resources/Preferences.xml", prefs),
        ("Stories/Story_1.xml", story),
        ("Spreads/Spread_1.xml", spread),
    ]);
    let state = parse_idml_package(&package).unwrap();
    let project = validate_project_value(
        serde_json::to_value(state).unwrap(),
        &initial_editorial_state(),
    )
    .unwrap();
    assert_eq!(
        project.settings.preset,
        recto_core::model::types::PagePreset::BookTrade6x9
    );
    let grid = &project.settings.baseline_grid;
    assert!((grid.increment_pt - 14.4).abs() < 1e-8);
    assert!((grid.start_mm - 45. * 25.4 / 72.).abs() < 1e-6);
    assert!(grid.enabled);
    assert!(!project.show_baseline_grid);
    let CanvasElement::Text(frame) = &project.spreads[0].elements[0] else {
        panic!()
    };
    assert_eq!(frame.text, "Page {{page}}\nBody\n\nNext");
    assert_eq!(frame.font_family, "Literata");
    assert_eq!(frame.font_size_pt, 20.);
    assert_eq!(frame.alignment, "center");
    let paras = &frame.story_content.as_ref().unwrap().paragraphs;
    let style = |i: usize| {
        project
            .paragraph_styles
            .iter()
            .find(|s| Some(&s.id) == paras[i].style_id.as_ref())
            .unwrap()
    };
    let title = style(0);
    assert_eq!(title.line_height, 1.35);
    assert_eq!(title.letter_spacing_pt, -0.5);
    assert!(!title.snap_to_baseline);
    assert_eq!((title.bold, title.italic), (Some(false), Some(false)));
    let body = style(1);
    assert_eq!(body.name, "[Basic Paragraph]");
    assert_eq!(body.font_family, "Literata");
    assert_eq!(body.line_height, 1.2);
    assert_eq!(body.letter_spacing_pt, 0.6);
    assert!(body.snap_to_baseline);
    assert_eq!((body.bold, body.italic), (Some(true), Some(true)));
}

#[test]
fn idml_thread_and_named_character_inheritance_survive_two_packages() {
    use recto_core::story::{resolve_character_formatting, story_text, text_threads};
    use recto_export::idml_export::{export_document_to_idml_bytes, idml_handoff};
    use std::io::{Cursor, Read};

    let body = format!("{}Overset Épilogue", "long text ".repeat(140));
    let story = format!(
        r#"<Story Self="S"><ParagraphStyleRange><CharacterStyleRange AppliedCharacterStyle="CharacterStyle/Child" Underline="false"><Content>{body}</Content></CharacterStyleRange></ParagraphStyleRange></Story>"#
    );
    let package = build_zip(&[
        ("designmap.xml", br#"<Document xmlns:idPkg="http://ns.adobe.com/AdobeInDesign/idml/1.0/packaging"><idPkg:Spread src="Spreads/Spread_1.xml"/><idPkg:Spread src="Spreads/Spread_2.xml"/></Document>"#),
        ("Resources/Styles.xml",br#"<RootCharacterStyleGroup>
        <CharacterStyle Self="CharacterStyle/Child" Name="Emphasis" Underline="true"><Properties><BasedOn type="object">CharacterStyle/Base</BasedOn></Properties></CharacterStyle>
        <CharacterStyle Self="CharacterStyle/Base" Name="Body" PointSize="13" FontStyle="Bold"><Properties><AppliedFont type="string">Serif</AppliedFont></Properties></CharacterStyle>
        </RootCharacterStyleGroup>"#),
        ("Stories/Story_1.xml",story.as_bytes()),
        ("Spreads/Spread_1.xml",br#"<Spread Self="s1"><Page Self="p1"/><TextFrame Self="A" ParentStory="S" PreviousTextFrame="n" NextTextFrame="B" GeometricBounds="20 20 100 240"/></Spread>"#),
        ("Spreads/Spread_2.xml",br#"<Spread Self="s2"><Page Self="p2"/><TextFrame Self="B" ParentStory="S" PreviousTextFrame="A" NextTextFrame="n" GeometricBounds="20 20 100 240"/></Spread>"#),
    ]);
    let source = parse_idml_package(&package).unwrap();
    let bytes = export_document_to_idml_bytes(&source).unwrap();
    let mut zip = zip::ZipArchive::new(Cursor::new(&bytes)).unwrap();
    assert_eq!(
        zip.file_names()
            .map(Result::unwrap)
            .filter(|s| s.starts_with("Stories/"))
            .count(),
        1
    );
    let mut xml = |name: &str| {
        let mut text = String::new();
        zip.by_name(name)
            .unwrap()
            .read_to_string(&mut text)
            .unwrap();
        text
    };
    let story = xml("Stories/Story_u1.xml");
    assert_eq!(story.matches("Overset Épilogue").count(), 1);
    assert!(
        story.contains(r#"AppliedCharacterStyle="CharacterStyle/Child" Underline="false""#),
        "{story}"
    );
    assert!(!story.contains("PointSize=\"13\"") && !story.contains("FontStyle="));
    assert!(xml("Resources/Styles.xml").contains(">CharacterStyle/Base</BasedOn>"));
    assert!(xml("Spreads/Spread_s1.xml").contains(r#"NextTextFrame="idml-B""#));
    assert!(xml("Spreads/Spread_s2.xml").contains(r#"PreviousTextFrame="idml-A""#));
    let restored = parse_idml_package(&bytes).unwrap();
    for project in [&source, &restored] {
        let threads = text_threads(&project.spreads).unwrap();
        assert_eq!(threads.len(), 1);
        let chain = &threads[0];
        assert_eq!(chain.len(), 2);
        let (head, tail) = (chain[0], chain[1]);
        assert!(head.story_end.unwrap() > 0 && head.story_end == tail.story_start);
        assert_eq!(tail.story_end, Some(body.chars().count()));
        assert!(tail.raw_story_text.is_none());
        assert_eq!(format!("{}{}", head.text, tail.text), body);
        let content = head.story_content.as_ref().unwrap();
        assert_eq!(story_text(content), body);
        let run = &content.paragraphs[0].runs[0];
        assert_eq!(run.character_style_id.as_deref(), Some("Child"));
        assert_eq!(run.underline, Some(false));
        assert_eq!(run.font_size_pt, None);
        let styles = project.character_styles.as_ref().unwrap();
        assert_eq!(styles[0].based_on_id.as_deref(), Some("Base"));
        let effective = resolve_character_formatting(styles, Some("Child"));
        assert_eq!(effective.font_size_pt, Some(13.));
        assert_eq!(effective.bold, Some(true));
        let report = idml_handoff(project).unwrap();
        assert_eq!(
            (
                report.stories,
                report.threaded_stories,
                report.text_frames,
                report.character_styles
            ),
            (1, 1, 2, 2)
        );
        assert_eq!(report.overset_heads, std::slice::from_ref(&head.id));
    }
}

#[test]
fn idml_facing_artwork_and_skipped_table_handoff() {
    use recto_core::model::types::TableElement;
    use recto_export::idml_export::{
        export_document_to_idml_bytes, export_idml_validation_kit_bytes,
    };
    let spread = br#"<Spread><Page Self="left" GeometricBounds="0 0 800 600"/>
    <Page Self="right" GeometricBounds="0 600 800 1200"/>
    <Rectangle Self="r" GeometricBounds="40 650 90 700"/>
    <Rectangle Self="i" GeometricBounds="120 710 160 770"><Image/></Rectangle>
    <Polygon Self="p" ItemTransform="1 0 0 1 780 180"><GeometryPathType PathOpen="false"><PathPointArray>
    <PathPointType Anchor="0 0"/><PathPointType Anchor="30 0"/><PathPointType Anchor="0 30"/>
    </PathPointArray></GeometryPathType></Polygon></Spread>"#;
    let mut state = parse_idml_package(&build_zip(&[("Spreads/Spread_1.xml", spread)])).unwrap();
    state.spreads[0].elements.push(
        TableElement {
            id: "table".into(),
            page_id: "right".into(),
            ..Default::default()
        }
        .into(),
    );
    let restored = parse_idml_package(&export_document_to_idml_bytes(&state).unwrap()).unwrap();
    let items = &restored.spreads[0].elements;
    assert_eq!(items.len(), 3);
    for (kind, x, y) in [
        ("shape", 50., 40.),
        ("image", 110., 120.),
        ("path", 180., 180.),
    ] {
        let item = items.iter().find(|el| el.element_type() == kind).unwrap();
        assert_eq!(item.page_id(), "right", "{kind}");
        assert_eq!(
            item.id(),
            match kind {
                "shape" => "r",
                "path" => "p",
                _ => "i",
            }
        );
        assert!(
            (item.x() - x * 25.4 / 72.).abs() < 0.1,
            "{kind}: {}",
            item.x()
        );
        assert!(
            (item.y() - y * 25.4 / 72.).abs() < 0.1,
            "{kind}: {}",
            item.y()
        );
    }
    let mut kit = zip::ZipArchive::new(std::io::Cursor::new(
        export_idml_validation_kit_bytes(&state).unwrap(),
    ))
    .unwrap();
    let report: serde_json::Value =
        serde_json::from_reader(kit.by_name("handoff.json").unwrap()).unwrap();
    assert_eq!(report["skippedTables"], 1);
    assert!(report["review"].as_array().unwrap().iter().any(|v| v
        .as_str()
        .is_some_and(|s| s.contains("Table table omitted"))));
}

#[test]
fn idml_designmap_story_paths_and_colliding_frame_ids_are_stable() {
    use recto_core::story::text_threads;
    use recto_export::idml_export::export_document_to_idml_bytes;
    let design=br#"<Document xmlns:idPkg="urn:pkg"><idPkg:Story src="Stories/ChapterOne.xml"/></Document>"#;
    let spread = br#"<Spread><Page Self="p"/>
    <TextFrame Self="A" NextTextFrame="idml-A" ParentStory="S" GeometricBounds="10 10 80 200"/>
    <TextFrame Self="idml-A" PreviousTextFrame="A" ParentStory="S" GeometricBounds="90 10 160 200"/>
    <TextFrame Self="B" ParentStory="unused" GeometricBounds="170 10 240 200"/></Spread>"#;
    let story=br#"<Story Self="S"><ParagraphStyleRange><CharacterStyleRange><Content>Chapter one</Content></CharacterStyleRange></ParagraphStyleRange></Story>"#;
    let orphan=br#"<Story Self="unused"><ParagraphStyleRange><CharacterStyleRange><Content>Ignore me</Content></CharacterStyleRange></ParagraphStyleRange></Story>"#;
    let mut state = parse_idml_package(&build_zip(&[
        ("designmap.xml", design),
        ("Spreads/Spread_1.xml", spread),
        ("Stories/ChapterOne.xml", story),
        ("Stories/Story_old.xml", orphan),
    ]))
    .unwrap();
    for round in 0..=2 {
        let chains = text_threads(&state.spreads).unwrap();
        assert_eq!(chains[0].len(), 2);
        let (a, b) = (chains[0][0], chains[0][1]);
        assert_eq!(a.id, "idml-A");
        assert_eq!(b.id, "idml-A-2");
        assert_eq!(a.next_frame_id.as_ref(), Some(&b.id));
        assert_eq!(b.prev_frame_id.as_ref(), Some(&a.id));
        assert_eq!(a.text, "Chapter one");
        assert!(!chains[1][0].text.contains("Ignore me"));
        if round < 2 {
            state = parse_idml_package(&export_document_to_idml_bytes(&state).unwrap()).unwrap();
        }
    }
    let fallback = parse_idml_package(&build_zip(&[
        ("Spreads/Spread_1.xml", spread),
        ("Stories/ChapterOne.xml", story),
    ]))
    .unwrap();
    assert_eq!(
        text_threads(&fallback.spreads).unwrap()[0][0].text,
        "Chapter one"
    );
}

#[test]
fn idml_packaged_images_are_deduplicated_and_links_are_safe() {
    use recto_export::idml_export::{export_document_to_idml_bytes, idml_handoff};
    use recto_layout::fonts::encode_base64;
    let logo = include_bytes!("../../../public/logo-192.png");
    let svg =
        br#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><circle r="4"/></svg>"#;
    let spread=br#"<Spread><Page Self="left" GeometricBounds="0 0 800 600"/><Page Self="right" GeometricBounds="0 600 800 1200"/>
        <Rectangle Self="one" GeometricBounds="10 10 110 110"><Image><Link LinkResourceURI="Links/logo.png"/></Image></Rectangle>
        <Rectangle Self="two" Nonprinting="true" StrokeWeight="2" StrokeColor="Color/Black" GeometricBounds="10 610 110 710"><Image><Link LinkResourceURI="Links/logo.png"/></Image></Rectangle>
        <Rectangle Self="three" GeometricBounds="50 100 150 200"><Image><Link LinkResourceURI="Links/Blue%20Star.svg"/></Image></Rectangle>
        <Rectangle Self="four" GeometricBounds="200 10 240 50"><Image><Link LinkResourceURI="/missing/logo.png"/></Image></Rectangle>
        <Rectangle Self="bad"><Image><Link LinkResourceURI="Links/%2e%2e/logo.png"/></Image></Rectangle></Spread>"#;
    let state = parse_idml_package(&build_zip(&[
        ("Spreads/Spread_1.xml", spread),
        ("Links/logo.png", logo),
        ("Links/Blue Star.svg", svg),
    ]))
    .unwrap();
    let report = idml_handoff(&state).unwrap();
    assert_eq!(
        (
            report.embedded_images,
            report.external_links,
            report.image_issues.len()
        ),
        (3, 1, 1)
    );
    let bytes = export_document_to_idml_bytes(&state).unwrap();
    if let Some(out) = std::env::var_os("RECTO_IMAGE_FIXTURE") {
        std::fs::write(out, &bytes).unwrap();
    }
    let zip = zip::ZipArchive::new(std::io::Cursor::new(&bytes)).unwrap();
    let names = zip
        .file_names()
        .map(Result::unwrap)
        .filter(|s| s.starts_with("Links/"))
        .collect::<Vec<_>>();
    assert_eq!(names.len(), 2);
    assert_eq!(names.iter().filter(|n| n.ends_with(".png")).count(), 1);
    let restored = parse_idml_package(&bytes).unwrap();
    let image = |id: &str| {
        restored.spreads[0]
            .elements
            .iter()
            .find_map(|el| match el {
                CanvasElement::Image(i) if i.id == id => Some(i),
                _ => None,
            })
            .unwrap()
    };
    for id in ["one", "two"] {
        assert_eq!(
            &*image(id).src,
            format!("data:image/png;base64,{}", encode_base64(logo))
        );
    }
    let right = image("two");
    assert_eq!(right.page_id, "right");
    assert!((right.x - 3.5).abs() < 0.1 && (right.width - 35.28).abs() < 0.1);
    assert_eq!(right.nonprinting, Some(true));
    assert!((right.border_width_mm - 2. * 25.4 / 72.).abs() < 0.001);
    assert_eq!(right.layer_id.as_ref(), Some(&state.layers[0].id));
    assert_eq!(image("three").name.as_deref(), Some("Blue Star.svg"));
    assert_eq!(
        &*image("three").src,
        format!("data:image/svg+xml;base64,{}", encode_base64(svg))
    );
    assert_eq!(&*image("four").src, "/missing/logo.png");
    assert!(image("bad").src.is_empty());
}

#[test]
fn idml_table_story_is_exclusive_and_bounds_checked() {
    let spread=br#"<Spread><Page Self="p"/><TextFrame Self="f" ParentStory="S" GeometricBounds="10 10 100 200"/></Spread>"#;
    for (extra, cell, reason) in [
        ("<Content>Prose</Content>", "", "Mixed prose"),
        ("", "<Table/>", "nested"),
        ("", "", "span"),
    ] {
        let story = format!(
            r#"<Story Self="S">{extra}<Table BodyRowCount="1" ColumnCount="1"><Cell Name="0:0" RowSpan="2">{cell}</Cell></Table></Story>"#
        );
        let bytes = build_zip(&[
            ("Stories/Story_S.xml", story.as_bytes()),
            ("Spreads/Spread_1.xml", spread),
        ]);
        assert!(parse_idml_package(&bytes).unwrap_err().contains(reason));
    }
}

#[test]
fn idml_parent_chains_object_overrides_and_point_measurements() {
    use recto_export::idml_export::{export_document_to_idml_bytes, idml_handoff};
    use std::io::{Cursor, Read};
    let package=build_zip(&[
        ("designmap.xml",br#"<Document xmlns:idPkg="http://ns.adobe.com/AdobeInDesign/idml/1.0/packaging">
        <idPkg:MasterSpread src="MasterSpreads/Base.xml"/><idPkg:MasterSpread src="MasterSpreads/Child.xml"/>
        <idPkg:Spread src="Spreads/Spread_1.xml"/><idPkg:Spread src="Spreads/Spread_2.xml"/><idPkg:Spread src="Spreads/Spread_3.xml"/></Document>"#),
        ("Resources/Styles.xml",br#"<Styles><RootObjectStyleGroup>
        <ObjectStyle Self="ObjectStyle/Child" Name="Child" BasedOn="ObjectStyle/Base" StrokeWeight="1.8"/>
        <ObjectStyle Self="ObjectStyle/Base" Name="Base" FillColor="Color/Paper" StrokeColor="Color/Black" StrokeWeight="3.6" Opacity="80" StrokeType="StrokeStyle/Dashed"/>
        </RootObjectStyleGroup><ParagraphStyle Self="ParagraphStyle/Body" Name="Body" FirstLineIndent="-7.2" LeftIndent="14.4" RightIndent="3.6" SpaceBefore="7.2" SpaceAfter="18"/></Styles>"#),
        ("Stories/Story_1.xml",br#"<Story Self="s"><ParagraphStyleRange AppliedParagraphStyle="ParagraphStyle/Body" FirstLineIndent="0" LeftIndent="3.6" RightIndent="7.2" SpaceBefore="18" SpaceAfter="36"><CharacterStyleRange><Content>Body text</Content></CharacterStyleRange></ParagraphStyleRange></Story>"#),
        ("Stories/Story_P.xml",br#"<Story Self="p"><ParagraphStyleRange><CharacterStyleRange><Content>Parent only</Content></CharacterStyleRange></ParagraphStyleRange></Story>"#),
        ("MasterSpreads/Base.xml",br#"<MasterSpread Self="A" BaseName="Parent" NamePrefix="A"><Page Self="pa"/><TextFrame Self="header" ParentStory="p" NextTextFrame="footer" GeometricBounds="10 20 40 230"/><TextFrame Self="footer" PreviousTextFrame="header" ParentStory="p" GeometricBounds="70 20 120 230"/></MasterSpread>"#),
        ("MasterSpreads/Child.xml",br#"<MasterSpread Self="B" AppliedMaster="A"><Page Self="pb"/><Rectangle Self="rule" Locked="true" Nonprinting="true" GeometricBounds="36 72 37 144" AppliedObjectStyle="ObjectStyle/Child"/></MasterSpread>"#),
        ("Spreads/Spread_1.xml",br#"<Spread Self="one" AppliedMaster="B"><Page Self="p1"/><TextFrame Self="body" AppliedObjectStyle="ObjectStyle/Child" StrokeWeight="0" ParentStory="s" GeometricBounds="40 72 420 440"/></Spread>"#),
        ("Spreads/Spread_2.xml",br#"<Spread Self="two"><Page Self="p2" AppliedMaster="A"/><Rectangle Self="box" AppliedObjectStyle="ObjectStyle/Child" FillColor="Color/Black" GeometricBounds="20 30 120 200"/></Spread>"#),
        ("Spreads/Spread_3.xml",br#"<Spread Self="three"><Page Self="p3"/></Spread>"#),
    ]);
    let mut state = parse_idml_package(&package).unwrap();
    for pass in 0..=1 {
        assert_eq!(state.master_spreads.len(), 2);
        assert_eq!(
            state.master_spreads[1].parent_master_id.as_deref(),
            Some("A")
        );
        assert_eq!(
            state
                .spreads
                .iter()
                .map(|s| s.master_spread_id.as_deref())
                .collect::<Vec<_>>(),
            [Some("B"), Some("A"), None]
        );
        let CanvasElement::Text(footer) = &state.master_spreads[0].elements[1] else {
            panic!()
        };
        assert!(
            footer.prev_frame_id.is_some()
                && footer.story_start.is_some()
                && footer.raw_story_text.is_none()
        );
        let CanvasElement::Shape(rule) = &state.master_spreads[1].elements[0] else {
            panic!()
        };
        assert!((rule.x - 25.4).abs() < 1e-5 && (rule.height - 25.4 / 72.).abs() < 1e-5);
        assert_eq!(rule.object_style_id.as_deref(), Some("Child"));
        assert_eq!(rule.fill_color, "#ffffff");
        assert_eq!(rule.stroke_color, "#000000");
        assert_eq!(rule.stroke_width_mm, 0.635);
        assert!(rule.locked && rule.nonprinting == Some(true));
        assert_eq!(rule.opacity, 0.8);
        assert_eq!(rule.stroke_dash, "dashed");
        let CanvasElement::Shape(rect) = &state.spreads[1].elements[0] else {
            panic!()
        };
        assert_eq!(rect.fill_color, "#000000");
        let CanvasElement::Text(t) = &state.spreads[0].elements[0] else {
            panic!()
        };
        assert_eq!(t.object_style_id.as_deref(), Some("Child"));
        assert_eq!(t.border_width_mm, 0.);
        let style = state
            .paragraph_styles
            .iter()
            .find(|s| s.name == "Body")
            .unwrap();
        assert_eq!(
            [
                style.first_line_indent_mm,
                style.left_indent_mm,
                style.right_indent_mm,
                style.space_before_mm,
                style.space_after_mm
            ],
            [Some(-2.54), Some(5.08), Some(1.27), Some(2.54), Some(6.35)]
        );
        let props = t.story_content.as_ref().unwrap().paragraphs[0]
            .formatting
            .as_ref()
            .unwrap();
        for (k, v) in [
            ("firstLineIndentMm", 0.),
            ("leftIndentMm", 1.27),
            ("rightIndentMm", 2.54),
            ("spaceBeforeMm", 6.35),
            ("spaceAfterMm", 12.7),
        ] {
            assert_eq!(props[k].as_f64(), Some(v));
        }
        let report = idml_handoff(&state).unwrap();
        assert_eq!(
            (report.stories, report.parent_stories, report.parent_spreads),
            (1, 1, 2)
        );
        if pass == 0 {
            let bytes = export_document_to_idml_bytes(&state).unwrap();
            let mut zip = zip::ZipArchive::new(Cursor::new(&bytes)).unwrap();
            let mut xml = |path: &str| {
                let mut s = String::new();
                zip.by_name(path).unwrap().read_to_string(&mut s).unwrap();
                s
            };
            assert_eq!(
                xml("designmap.xml").matches("idPkg:MasterSpread").count(),
                2
            );
            let styles = xml("Resources/Styles.xml");
            assert!(
                styles.contains("RootObjectStyleGroup")
                    && styles.contains(">ObjectStyle/Base</BasedOn>")
            );
            let parent = xml("MasterSpreads/MasterSpread_2.xml");
            assert!(
                parent.contains("AppliedMaster=\"A\"")
                    && !parent.contains("FillColor=")
                    && !parent.contains("StrokeWeight=")
            );
            let first = xml("Spreads/Spread_s1.xml");
            assert!(first.contains("StrokeWeight=\"0\"") && !first.contains("FillColor="));
            state = parse_idml_package(&bytes).unwrap();
        }
    }
}
