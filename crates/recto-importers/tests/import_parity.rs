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
