use recto_core::model::defaults::initial_editorial_state;
use recto_core::model::types::{
    BezierNode, CanvasElement, ColorManagementSettings, FillGradient, GradientStop,
    IccProfileAsset, ImageElement, Point, ShapeElement, StoryContent, StoryParagraph, StoryRun,
    TableCell, TableElement, TextElement, VectorDecoration, VectorPathElement,
};
use recto_export::{
    count_pdf_pages, export_document_to_idml_bytes, export_document_to_pdf_bytes,
    export_print_package_zip, generate_epub_bytes, generate_flipbook_html, render_pdf_page_png,
    EpubExportOptions, PdfExportOptions,
};
use recto_layout::fonts::FontManager;
use std::io::Read;
use zip::ZipArchive;

fn encode_base64(input: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(T[((n >> 18) & 63) as usize] as char);
        out.push(T[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            T[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            T[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

#[test]
fn pdf_shares_embedded_artwork_and_its_alpha_mask_across_pages() {
    let mut state = initial_editorial_state();
    state.master_spreads.clear();
    let png = recto_layout::color::encode_rgba_png(1, 1, &[220, 40, 100, 160]).unwrap();
    let source: std::sync::Arc<str> =
        format!("data:image/png;base64,{}", encode_base64(&png)).into();
    for (index, spread) in state.spreads.iter_mut().enumerate() {
        spread.master_spread_id = None;
        spread.elements = vec![CanvasElement::from(ImageElement {
            id: format!("shared-artwork-{index}"),
            page_id: spread.pages[0].id.clone(),
            src: source.clone(),
            x: 15.0,
            y: 20.0,
            width: 40.0,
            height: 40.0,
            opacity: 1.0,
            ..Default::default()
        })]
        .into();
    }
    assert!(state.spreads.len() >= 2);
    let reopened: recto_core::model::types::ProjectState =
        serde_json::from_slice(&serde_json::to_vec(&state).unwrap()).unwrap();
    let image_source = |spread_index: usize| match &reopened.spreads[spread_index].elements[0] {
        CanvasElement::Image(image) => &image.src,
        _ => panic!("expected embedded artwork"),
    };
    assert_eq!(image_source(0), image_source(1));
    assert!(!std::sync::Arc::ptr_eq(image_source(0), image_source(1)));

    let fonts = FontManager::new();
    let options = PdfExportOptions::default();
    let original_pdf = export_document_to_pdf_bytes(&state, &options, &fonts).unwrap();
    let reopened_pdf = export_document_to_pdf_bytes(&reopened, &options, &fonts).unwrap();
    assert_eq!(original_pdf.bytes, reopened_pdf.bytes);
    let syntax = String::from_utf8_lossy(&reopened_pdf.bytes);
    assert_eq!(syntax.matches("/Subtype /Image ").count(), 2);
    assert!(syntax.matches("/RectoImg1 ").count() >= 2);
    assert_eq!(
        count_pdf_pages(reopened_pdf.bytes).unwrap(),
        reopened_pdf.page_count
    );
}

#[test]
fn ranged_pdf_keeps_text_flow_from_the_previous_spread() {
    let mut state = initial_editorial_state();
    let text = "Text flows from the first frame into the second. ".repeat(30);
    for (index, spread) in state.spreads.iter_mut().enumerate() {
        let mut frame = TextElement {
            id: format!("thread-{index}"),
            page_id: spread.pages[0].id.clone(),
            x: 24.0,
            y: 20.0,
            width: 80.0,
            height: 26.0,
            opacity: 1.0,
            font_family: "Times".into(),
            font_size_pt: 11.0,
            line_height: 1.2,
            color: "#111111".into(),
            ..Default::default()
        };
        if index == 0 {
            frame.text.clone_from(&text);
            frame.story_content = Some(recto_core::story::plain_story(&text, None));
            frame.next_frame_id = Some("thread-1".into());
        } else {
            frame.prev_frame_id = Some("thread-0".into());
        }
        spread.elements = vec![CanvasElement::from(frame)].into();
    }
    let fonts = FontManager::new();
    let whole = export_document_to_pdf_bytes(&state, &PdfExportOptions::default(), &fonts).unwrap();
    let partial = export_document_to_pdf_bytes(
        &state,
        &PdfExportOptions {
            spread_range: Some(vec![1]),
            visual_proof: true,
            ..Default::default()
        },
        &fonts,
    )
    .unwrap();
    use recto_export::pdf_flatten::render_pdf_page_rgba;
    let expected = render_pdf_page_rgba(whole.bytes, state.spreads[0].pages.len(), 1.0).unwrap();
    let actual = render_pdf_page_rgba(partial.bytes, 0, 1.0).unwrap();
    assert!(actual
        .2
        .as_chunks::<4>()
        .0
        .iter()
        .any(|pixel| pixel[0] < 100));
    assert_eq!(actual, expected);
}

#[test]
fn independent_spread_proof_matches_the_corresponding_export_page() {
    let state = initial_editorial_state();
    let fonts = FontManager::new();
    let full = export_document_to_pdf_bytes(&state, &PdfExportOptions::default(), &fonts).unwrap();
    let proof = export_document_to_pdf_bytes(
        &state,
        &PdfExportOptions {
            spread_range: Some(vec![1]),
            visual_proof: true,
            ..Default::default()
        },
        &fonts,
    )
    .unwrap();
    use recto_export::pdf_flatten::render_pdf_page_rgba;
    let before = render_pdf_page_rgba(full.bytes, state.spreads[0].pages.len(), 0.5).unwrap();
    let after = render_pdf_page_rgba(proof.bytes, 0, 0.5).unwrap();
    assert_eq!(before, after);
}

fn make_rich_state() -> recto_core::model::types::ProjectState {
    let mut state = initial_editorial_state();
    let p1 = state.spreads[0].pages[0].id.clone();
    state.spreads[0].elements.clear();

    let text = TextElement {
        id: "t1".into(),
        page_id: p1.clone(),
        x: 20.0,
        y: 20.0,
        width: 120.0,
        height: 60.0,
        opacity: 1.0,
        text: "Studio export validation".into(),
        story_content: Some(StoryContent {
            version: 1,
            paragraphs: vec![
                StoryParagraph {
                    runs: vec![StoryRun {
                        text: "Heading".into(),
                        bold: Some(true),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
                StoryParagraph {
                    runs: vec![
                        StoryRun {
                            text: "Studio export validation ".into(),
                            ..Default::default()
                        },
                        StoryRun {
                            text: "italic".into(),
                            italic: Some(true),
                            ..Default::default()
                        },
                    ],
                    ..Default::default()
                },
            ],
        }),
        ..Default::default()
    };

    let rect = ShapeElement {
        id: "s1".into(),
        page_id: p1.clone(),
        x: 20.0,
        y: 90.0,
        width: 60.0,
        height: 25.0,
        opacity: 1.0,
        shape_kind: "rectangle".into(),
        fill_color: "#e11d48".into(),
        fill_gradient: Some(FillGradient {
            kind: "linear".into(),
            start: Point { x: 0.0, y: 0.0 },
            end: Point { x: 1.0, y: 0.0 },
            stops: vec![
                GradientStop {
                    offset: 0.0,
                    color: "#e11d48".into(),
                },
                GradientStop {
                    offset: 1.0,
                    color: "#1e3a8a".into(),
                },
            ],
        }),
        stroke_color: "#000000".into(),
        stroke_width_mm: 0.5,
        stroke_dash: "solid".into(),
        spot_color: Some("FreeTone 185 C".into()),
        decoration: Some(VectorDecoration::Hatch {
            angle: 45.0,
            spacing: 4.0,
            weight: 0.25,
            color: "#ffffff".into(),
            crossed: false,
        }),
        ..Default::default()
    };

    let path = VectorPathElement {
        id: "p1".into(),
        page_id: p1.clone(),
        x: 90.0,
        y: 90.0,
        width: 40.0,
        height: 25.0,
        opacity: 0.85,
        nodes: vec![
            BezierNode {
                x: 0.0,
                y: 0.0,
                handle_in: None,
                handle_out: Some(Point { x: 10.0, y: 0.0 }),
            },
            BezierNode {
                x: 40.0,
                y: 12.0,
                handle_in: None,
                handle_out: None,
            },
            BezierNode {
                x: 10.0,
                y: 25.0,
                handle_in: None,
                handle_out: None,
            },
        ],
        closed: true,
        fill_color: "#0284c7".into(),
        stroke_color: "#111111".into(),
        stroke_width_mm: 0.4,
        ..Default::default()
    };

    let table = TableElement {
        id: "tbl1".into(),
        page_id: p1,
        x: 20.0,
        y: 130.0,
        width: 110.0,
        height: 40.0,
        opacity: 1.0,
        rows: 2,
        cols: 2,
        cells: vec![
            vec![
                TableCell {
                    text: "Edition".into(),
                    is_header: Some(true),
                    row_span: None,
                    col_span: None,
                    align: None,
                    vertical_align: None,
                    fill_color: None,
                    text_color: None,
                },
                TableCell {
                    text: "Format".into(),
                    is_header: Some(true),
                    row_span: None,
                    col_span: None,
                    align: None,
                    vertical_align: None,
                    fill_color: None,
                    text_color: None,
                },
            ],
            vec![
                TableCell {
                    text: "Print".into(),
                    row_span: None,
                    col_span: None,
                    align: None,
                    vertical_align: None,
                    fill_color: None,
                    text_color: None,
                    is_header: None,
                },
                TableCell {
                    text: "Pure Rust".into(),
                    row_span: None,
                    col_span: None,
                    align: None,
                    vertical_align: None,
                    fill_color: None,
                    text_color: None,
                    is_header: None,
                },
            ],
        ],
        header_row_count: 1,
        header_fill_color: "#18181b".into(),
        header_text_color: "#ffffff".into(),
        border_color: "#d4d4d8".into(),
        border_width_mm: 0.3,
        cell_padding_mm: 2.0,
        font_family: "Inter".into(),
        font_size_pt: 9.0,
        row_sizing: Some("content".into()),
        ..Default::default()
    };

    state.spreads[0].elements = vec![
        CanvasElement::from(text),
        CanvasElement::from(rect),
        CanvasElement::from(path),
        CanvasElement::from(table),
    ]
    .into();
    state.spreads.truncate(1);
    state.spreads[0].pages.truncate(1);
    state
}

#[test]
fn exports_pdf_and_rasterizes_with_hayro() {
    let state = make_rich_state();
    let fonts = FontManager::new();
    let res = export_document_to_pdf_bytes(
        &state,
        &PdfExportOptions {
            include_crop_marks: true,
            include_bleed: true,
            include_registration_marks: true,
            include_color_bars: true,
            ..Default::default()
        },
        &fonts,
    )
    .unwrap();
    assert_eq!(res.page_count, 1);
    assert_eq!(count_pdf_pages(res.bytes.clone()).unwrap(), 1);
    let txt = String::from_utf8_lossy(&res.bytes);
    assert!(txt.contains("/TrimBox") && txt.contains("/BleedBox"));
    let png = render_pdf_page_png(res.bytes, 0, 1.0).unwrap();
    assert_eq!(&png[0..4], b"\x89PNG");
}

#[test]
fn pdf_exports_text_spot_as_a_named_separation() {
    let mut state = make_rich_state();
    for element in &mut state.spreads[0].elements {
        if let CanvasElement::Text(frame) = element {
            frame.spot_color = Some("FreeTone 185 C".into());
        }
    }
    let output =
        export_document_to_pdf_bytes(&state, &PdfExportOptions::default(), &FontManager::new())
            .unwrap();
    let pdf = String::from_utf8_lossy(&output.bytes);
    let name = recto_layout::color::safe_spot_name("FreeTone 185 C");
    assert!(pdf.contains(&format!("/Separation /{name}")));
    assert!(pdf.contains(&format!("/CS_{name}")));
}

#[test]
fn pdf_exports_object_blend_modes_including_tables() {
    let mut state = make_rich_state();
    for element in &mut state.spreads[0].elements {
        match element {
            CanvasElement::Table(table) => table.blend_mode = Some("screen".into()),
            CanvasElement::Text(frame) => frame.blend_mode = Some("multiply".into()),
            _ => {}
        }
    }
    let output =
        export_document_to_pdf_bytes(&state, &PdfExportOptions::default(), &FontManager::new())
            .unwrap();
    let pdf = String::from_utf8_lossy(&output.bytes);
    assert!(pdf.contains("/BM /Multiply"));
    assert!(pdf.contains("/BM /Screen"));
}

#[test]
fn pdf_draws_column_rules_in_the_gutters() {
    use recto_core::model::types::ColumnRuleSettings;

    let mut state = make_rich_state();
    let spread = &mut state.spreads[0];
    let frame = TextElement {
        id: "dividers".into(),
        page_id: spread.pages[0].id.clone(),
        x: 20.0,
        y: 20.0,
        width: 120.0,
        height: 80.0,
        columns: 3,
        padding_mm: 4.0,
        column_gutter_mm: 8.0,
        column_rule: Some(ColumnRuleSettings {
            enabled: true,
            width_pt: Some(2.0),
            color: Some("#000000".into()),
            inset_mm: Some(6.0),
        }),
        ..Default::default()
    };
    spread.elements = vec![CanvasElement::from(frame)].into();
    let output =
        export_document_to_pdf_bytes(&state, &PdfExportOptions::default(), &FontManager::new())
            .unwrap();
    let (width, _, pixels) = recto_export::render_pdf_page_rgba(output.bytes, 0, 1.0).unwrap();
    let row = |y: f64| {
        let start = (y * 72.0 / 25.4).round() as usize * width as usize * 4;
        pixels[start..start + width as usize * 4].as_chunks::<4>().0
    };
    for x in [60.0_f64, 100.0] {
        let x = (x * 72.0 / 25.4).round() as usize;
        assert!(row(50.0)[x][0] < 128, "Missing column rule at {x}");
        assert!(row(25.0)[x][0] > 200, "Column rule ignored its inset");
    }
}

#[test]
fn bottom_aligned_text_moves_down_in_the_exported_pdf() {
    let mut state = make_rich_state();
    let spread = &mut state.spreads[0];
    let mut frame = TextElement {
        id: "aligned".into(),
        page_id: spread.pages[0].id.clone(),
        x: 20.0,
        y: 20.0,
        width: 100.0,
        height: 80.0,
        text: "Alignment proof".into(),
        ..Default::default()
    };
    let fonts = FontManager::with_system_fonts();
    let mut ink_top = |frame: &TextElement| {
        state.spreads[0].elements = vec![CanvasElement::from(frame.clone())].into();
        let output =
            export_document_to_pdf_bytes(&state, &PdfExportOptions::default(), &fonts).unwrap();
        let (width, _, pixels) = recto_export::render_pdf_page_rgba(output.bytes, 0, 1.0).unwrap();
        pixels
            .chunks_exact(width as usize * 4)
            .position(|row| {
                row.as_chunks::<4>()
                    .0
                    .iter()
                    .any(|pixel| pixel[3] > 128 && pixel[..3].iter().all(|&channel| channel < 96))
            })
            .unwrap()
    };
    let top = ink_top(&frame);
    frame.vertical_align = Some("bottom".into());
    let bottom = ink_top(&frame);
    assert!(bottom > top + 150, "Top ink y={top}, bottom ink y={bottom}");
}

#[test]
fn pdf_places_the_drop_cap_across_multiple_body_lines() {
    use recto_export::render_pdf_page_rgba;

    let mut state = make_rich_state();
    state.spreads.truncate(1);
    let spread = &mut state.spreads[0];
    let mut frame = TextElement {
        id: "opening".into(),
        page_id: spread.pages[0].id.clone(),
        x: 20.0,
        y: 20.0,
        width: 70.0,
        height: 50.0,
        font_size_pt: 12.0,
        line_height: 1.2,
        text: "T".into(),
        ..Default::default()
    };
    let fonts = FontManager::with_system_fonts();
    let mut ink_rows = |frame: &TextElement| {
        state.spreads[0].elements = vec![CanvasElement::from(frame.clone())].into();
        let output =
            export_document_to_pdf_bytes(&state, &PdfExportOptions::default(), &fonts).unwrap();
        let (width, _, pixels) = render_pdf_page_rgba(output.bytes, 0, 1.0).unwrap();
        pixels
            .chunks_exact(width as usize * 4)
            .enumerate()
            .filter_map(|(index, row)| {
                row.as_chunks::<4>()
                    .0
                    .iter()
                    .any(|pixel| pixel[3] > 128 && pixel[..3].iter().all(|&channel| channel < 96))
                    .then_some(index)
            })
            .collect::<Vec<_>>()
    };
    let normal = ink_rows(&frame);
    frame.drop_cap_lines = Some(3);
    let cap = ink_rows(&frame);
    assert!(!normal.is_empty());
    assert!(cap.len() > 2 * normal.len());
    assert!(cap.last().unwrap() > &(normal.last().unwrap() + 18));
}

#[test]
fn epub_reading_order_is_independent_of_visual_stacking() {
    let mut state = make_rich_state();
    state.spreads.truncate(1);
    let spread = &mut state.spreads[0];
    spread.pages.truncate(1);
    let page = &spread.pages[0];
    let frame = |id: &str, text: &str, order, z_index| {
        CanvasElement::from(TextElement {
            id: id.into(),
            page_id: page.id.clone(),
            text: text.into(),
            width: 120.0,
            height: 40.0,
            opacity: 1.0,
            reading_order: Some(order),
            z_index,
            ..TextElement::default()
        })
    };
    spread.elements = vec![
        frame("below", "Alpha proof", 2, 10),
        frame("above", "Bravo proof", 1, 20),
    ]
    .into();
    let page_number = page.page_number;
    for fixed_layout in [false, true] {
        let options = EpubExportOptions {
            fixed_layout,
            strict: false,
        };
        let bytes = generate_epub_bytes(&state, &options, &FontManager::new()).unwrap();
        let mut epub = ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
        let path = if fixed_layout {
            format!("OEBPS/page-{page_number}.xhtml")
        } else {
            "OEBPS/chapter-1.xhtml".into()
        };
        let mut xhtml = String::new();
        epub.by_name(&path)
            .unwrap()
            .read_to_string(&mut xhtml)
            .unwrap();
        let bravo = xhtml.find("Bravo").unwrap();
        let alpha = xhtml.find("Alpha").unwrap();
        assert!(bravo < alpha);
        if fixed_layout {
            assert!(xhtml[..bravo].contains("z-index:1;"));
            assert!(xhtml[bravo..alpha].contains("z-index:0;"));
        }
    }
}

#[test]
fn exports_valid_epub_flipbook_package_and_idml_roundtrip() {
    let state = make_rich_state();
    let fonts = FontManager::new();

    let epub = generate_epub_bytes(&state, &EpubExportOptions::default(), &fonts).unwrap();
    let mut za = ZipArchive::new(std::io::Cursor::new(&epub)).unwrap();
    let mut mime = String::new();
    za.by_index(0).unwrap().read_to_string(&mut mime).unwrap();
    assert_eq!(mime, "application/epub+zip");

    let fxl = generate_epub_bytes(
        &state,
        &EpubExportOptions {
            fixed_layout: true,
            strict: false,
        },
        &fonts,
    )
    .unwrap();
    assert!(ZipArchive::new(std::io::Cursor::new(&fxl)).unwrap().len() >= 4);

    let html = generate_flipbook_html(&state);
    assert!(html.contains("<!DOCTYPE html>"));
    assert!(html.contains("ArrowRight"));
    assert!(html.contains("Studio export validation"));

    let pkg = export_print_package_zip(&state, &fonts).unwrap();
    let mut pzip = ZipArchive::new(std::io::Cursor::new(&pkg)).unwrap();
    let mut has_instr = false;
    let mut has_pdf = false;
    let mut project = None;
    for i in 0..pzip.len() {
        let name = pzip
            .by_index(i)
            .unwrap()
            .name()
            .map(|s| s.into_owned())
            .unwrap();
        if name == "Instructions.txt" {
            has_instr = true;
        }
        if name.ends_with(".pdf") {
            has_pdf = true;
        }
        if name.ends_with(".recto") {
            project = Some(
                serde_json::from_reader::<_, serde_json::Value>(pzip.by_index(i).unwrap()).unwrap(),
            );
        }
    }
    assert!(has_instr && has_pdf);
    assert_eq!(project.unwrap(), serde_json::to_value(&state).unwrap());

    let idml = export_document_to_idml_bytes(&state).unwrap();
    assert!(ZipArchive::new(std::io::Cursor::new(&idml)).unwrap().len() >= 6);
    std::fs::create_dir_all("../../build/production-benchmark").unwrap();
    std::fs::write(
        "../../build/production-benchmark/editorial-interchange.idml",
        &idml,
    )
    .unwrap();
}

fn fixture_fonts() -> Vec<recto_core::model::types::FontAsset> {
    let manifest = env!("CARGO_MANIFEST_DIR");
    let specs = [
        (
            "Open Sans",
            "OpenSans-Regular.ttf",
            "tests/fixtures/fonts/OpenSans-Regular.ttf",
        ),
        (
            "Roboto",
            "Roboto-Variable.ttf",
            "tests/fixtures/fonts/Roboto-Variable.ttf",
        ),
        (
            "Source Sans Pro",
            "SourceSansPro-Regular.otf",
            "tests/fixtures/fonts/SourceSansPro-Regular.otf",
        ),
        (
            "Recto CFF Test",
            "RectoCffTest-Variable.otf",
            "tests/fixtures/fonts/RectoCffTest-Variable.otf",
        ),
    ];
    specs
        .into_iter()
        .map(|(family, file_name, rel)| {
            let bytes = std::fs::read(format!("{manifest}/{rel}")).unwrap();
            recto_core::model::types::FontAsset {
                family: family.into(),
                file_name: file_name.into(),
                data: format!("data:font/ttf;base64,{}", encode_base64(&bytes)).into(),
                variations: None,
            }
        })
        .collect()
}

fn icc_cm() -> ColorManagementSettings {
    let manifest = env!("CARGO_MANIFEST_DIR");
    let prof = std::fs::read(format!(
        "{manifest}/tests/fixtures/icc/lcms-test-output.icc"
    ))
    .unwrap();
    ColorManagementSettings {
        output_profile: IccProfileAsset {
            id: "cgats-test".into(),
            name: "CGATS001Compat-v2-micro".into(),
            description: "Synthetic CMYK profile for engineering tests".into(),
            data: encode_base64(&prof),
        },
        intent: "relative-colorimetric".into(),
        black_point_compensation: true,
        preserve_pure_black: true,
        convert_pdf: true,
        tac_limit: 300.0,
    }
}

#[test]
fn validates_pdfx1a_pdfx4_pdfua1_and_stage_fixtures_for_external_validators() {
    let fonts_assets = fixture_fonts();
    let fonts = FontManager::new();
    fonts.restore_fonts(&fonts_assets);

    let out_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../test-results/export-validation");
    std::fs::create_dir_all(&out_dir).unwrap();

    for landscape in [false, true] {
        let mut st = make_rich_state();
        st.embedded_fonts = Some(vec![fonts_assets[0].clone()]);
        if landscape {
            st.settings.width_mm = 297.0;
            st.settings.height_mm = 210.0;
        }
        for print_mode in [false, true] {
            let res = export_document_to_pdf_bytes(
                &st,
                &PdfExportOptions {
                    include_bleed: print_mode,
                    include_crop_marks: print_mode,
                    include_registration_marks: print_mode,
                    include_color_bars: print_mode,
                    include_slug_text: print_mode,
                    ..Default::default()
                },
                &fonts,
            )
            .unwrap();
            let fname = format!(
                "{}-{}.pdf",
                if landscape { "landscape" } else { "portrait" },
                if print_mode { "print" } else { "clean" }
            );
            std::fs::write(out_dir.join(fname), &res.bytes).unwrap();
        }
    }

    // PDF/X-1a:2003 (flattened) and PDF/X-4 (live transparency at opacity 0.5)
    let mut press = make_rich_state();
    press.embedded_fonts = Some(vec![fonts_assets[0].clone()]);
    for st in &mut press.paragraph_styles {
        st.font_family = "Open Sans".into();
    }
    for el in &mut press.spreads[0].elements {
        match el {
            CanvasElement::Text(t) => t.font_family = "Open Sans".into(),
            CanvasElement::Table(tbl) => tbl.font_family = "Open Sans".into(),
            _ => {}
        }
    }
    press.settings.color_management = Some(icc_cm());
    if let CanvasElement::Path(ref mut p) = press.spreads[0].elements[2] {
        p.opacity = 0.5;
    }
    let x1a = export_document_to_pdf_bytes(
        &press,
        &PdfExportOptions {
            press_standard: Some("pdfx1a-2003".into()),
            transparency: Some("flatten".into()),
            include_bleed: true,
            include_crop_marks: true,
            ..Default::default()
        },
        &fonts,
    )
    .unwrap();
    assert!(x1a.bytes.starts_with(b"%PDF-1.4"));
    std::fs::write(out_dir.join("pdfx1a-2003.pdf"), &x1a.bytes).unwrap();

    let x4 = export_document_to_pdf_bytes(
        &press,
        &PdfExportOptions {
            press_standard: Some("pdfx4".into()),
            transparency: Some("live".into()),
            include_bleed: true,
            include_crop_marks: true,
            ..Default::default()
        },
        &fonts,
    )
    .unwrap();
    assert!(x4.bytes.starts_with(b"%PDF-1.6"));
    let x4_txt = String::from_utf8_lossy(&x4.bytes);
    assert!(x4_txt.contains("/Group << /Type /Group /S /Transparency /CS /DeviceCMYK >>"));
    std::fs::write(out_dir.join("pdfx4.pdf"), &x4.bytes).unwrap();

    // Accessible PDF/UA-1 across TrueType, Variable TTF, CFF OTF, and CFF2 Variable OTF
    for (fname, fidx) in [
        ("accessible-ua1.pdf", 0usize),
        ("accessible-continuation.pdf", 0usize),
        ("accessible-full-truetype.pdf", 0usize),
        ("accessible-variable.pdf", 1usize),
        ("accessible-cff.pdf", 2usize),
        ("accessible-full-cff.pdf", 2usize),
        ("accessible-cff2.pdf", 3usize),
    ] {
        let mut ua = initial_editorial_state();
        ua.embedded_fonts = Some(vec![fonts_assets[fidx].clone()]);
        ua.settings.language = Some("en-US".into());
        ua.settings.title = "Accessible editorial publication".into();
        let fam = &fonts_assets[fidx].family;
        ua.paragraph_styles
            .push(recto_core::model::types::ParagraphStyle {
                id: "ua-h1".into(),
                name: "Heading".into(),
                font_family: fam.clone(),
                font_size_pt: 18.0,
                line_height: 1.3,
                letter_spacing_pt: 0.0,
                alignment: "left".into(),
                color: "#111111".into(),
                pdf_tag: Some("H1".into()),
                ..Default::default()
            });
        let (h1_txt, body_txt, c0, c1, r0, r1) = if fidx == 3 {
            (
                "Orange",
                "café trees east Ångström",
                "item",
                "rate",
                "mint",
                "fine",
            )
        } else {
            (
                "Accessible publishing",
                "Unicode text: café, naïve, and readable copy.",
                "Category",
                "Amount",
                "Group A",
                "100",
            )
        };
        let p1 = ua.spreads[0].pages[0].id.clone();
        let body = TextElement {
            id: "ua-body".into(),
            page_id: p1.clone(),
            x: 15.0,
            y: 15.0,
            width: 175.0,
            height: 95.0,
            opacity: 1.0,
            font_family: fam.clone(),
            font_size_pt: 11.0,
            story_content: Some(StoryContent {
                version: 1,
                paragraphs: vec![
                    StoryParagraph {
                        style_id: Some("ua-h1".into()),
                        runs: vec![StoryRun {
                            text: h1_txt.into(),
                            ..Default::default()
                        }],
                        ..Default::default()
                    },
                    StoryParagraph {
                        runs: vec![StoryRun {
                            text: body_txt.into(),
                            ..Default::default()
                        }],
                        ..Default::default()
                    },
                ],
            }),
            ..Default::default()
        };
        let tbl = TableElement {
            id: "ua-tbl".into(),
            page_id: p1,
            x: 15.0,
            y: 120.0,
            width: 175.0,
            height: 55.0,
            opacity: 1.0,
            rows: 2,
            cols: 2,
            cells: vec![
                vec![
                    TableCell {
                        text: c0.into(),
                        is_header: Some(true),
                        row_span: None,
                        col_span: None,
                        align: None,
                        vertical_align: None,
                        fill_color: None,
                        text_color: None,
                    },
                    TableCell {
                        text: c1.into(),
                        is_header: Some(true),
                        row_span: None,
                        col_span: None,
                        align: None,
                        vertical_align: None,
                        fill_color: None,
                        text_color: None,
                    },
                ],
                vec![
                    TableCell {
                        text: r0.into(),
                        row_span: None,
                        col_span: None,
                        align: None,
                        vertical_align: None,
                        fill_color: None,
                        text_color: None,
                        is_header: None,
                    },
                    TableCell {
                        text: r1.into(),
                        row_span: None,
                        col_span: None,
                        align: None,
                        vertical_align: None,
                        fill_color: None,
                        text_color: None,
                        is_header: None,
                    },
                ],
            ],
            header_row_count: 1,
            header_fill_color: "#222222".into(),
            header_text_color: "#ffffff".into(),
            border_color: "#333333".into(),
            border_width_mm: 0.2,
            cell_padding_mm: 2.0,
            font_family: fam.clone(),
            font_size_pt: 10.0,
            row_sizing: Some("content".into()),
            ..Default::default()
        };
        if let Some(ref mut s) = ua.spreads[0].elements.get_mut(0) {
            let _ = s;
        }
        ua.spreads[0].master_spread_id = None;
        ua.spreads[0].elements = vec![CanvasElement::from(body), CanvasElement::from(tbl)].into();
        ua.spreads.truncate(1);
        ua.spreads[0].pages.truncate(1);
        let ua_res = export_document_to_pdf_bytes(
            &ua,
            &PdfExportOptions {
                accessibility: Some("pdfua1".into()),
                tagged: true,
                strict: true,
                ..Default::default()
            },
            &fonts,
        )
        .unwrap();
        let ua_txt = String::from_utf8_lossy(&ua_res.bytes);
        assert!(ua_txt.contains("/StructTreeRoot") && ua_txt.contains("pdfuaid:part=\"1\""));
        std::fs::write(out_dir.join(fname), &ua_res.bytes).unwrap();
    }

    // EPUB & Manuscript & Package fixtures
    let mut pub_st = make_rich_state();
    pub_st.embedded_fonts = Some(vec![fonts_assets[0].clone()]);
    let epub_bytes = generate_epub_bytes(&pub_st, &EpubExportOptions::default(), &fonts).unwrap();
    std::fs::write(out_dir.join("publication.epub"), &epub_bytes).unwrap();
    let fxl_bytes = generate_epub_bytes(
        &pub_st,
        &EpubExportOptions {
            fixed_layout: true,
            strict: false,
        },
        &fonts,
    )
    .unwrap();
    std::fs::write(out_dir.join("fixed-layout.epub"), &fxl_bytes).unwrap();

    // Manuscript (bold + italic + heading)
    let mut ms = initial_editorial_state();
    ms.spreads.truncate(1);
    ms.spreads[0].pages.truncate(1);
    let p1 = ms.spreads[0].pages[0].id.clone();
    ms.paragraph_styles
        .push(recto_core::model::types::ParagraphStyle {
            id: "ms-h1".into(),
            name: "H1".into(),
            font_family: "Times".into(),
            font_size_pt: 22.0,
            line_height: 1.25,
            letter_spacing_pt: 0.0,
            alignment: "left".into(),
            color: "#111111".into(),
            pdf_tag: Some("H1".into()),
            ..Default::default()
        });
    ms.spreads[0].elements = vec![CanvasElement::from(TextElement {
        id: "ms1".into(),
        page_id: p1,
        x: 20.0,
        y: 20.0,
        width: 160.0,
        height: 120.0,
        opacity: 1.0,
        font_family: "Times".into(),
        font_size_pt: 11.0,
        story_content: Some(StoryContent {
            version: 1,
            paragraphs: vec![
                StoryParagraph {
                    style_id: Some("ms-h1".into()),
                    runs: vec![StoryRun {
                        text: "Heading".into(),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
                StoryParagraph {
                    runs: vec![
                        StoryRun {
                            text: "bold".into(),
                            bold: Some(true),
                            ..Default::default()
                        },
                        StoryRun {
                            text: " and ".into(),
                            ..Default::default()
                        },
                        StoryRun {
                            text: "italic".into(),
                            italic: Some(true),
                            ..Default::default()
                        },
                    ],
                    ..Default::default()
                },
            ],
        }),
        ..Default::default()
    })]
    .into();
    let ms_pdf = export_document_to_pdf_bytes(&ms, &PdfExportOptions::default(), &fonts).unwrap();
    std::fs::write(out_dir.join("manuscript.pdf"), &ms_pdf.bytes).unwrap();
    let ms_epub = generate_epub_bytes(&ms, &EpubExportOptions::default(), &fonts).unwrap();
    std::fs::write(out_dir.join("manuscript.epub"), &ms_epub).unwrap();

    let mut land_pkg = make_rich_state();
    land_pkg.settings.width_mm = 297.0;
    land_pkg.settings.height_mm = 210.0;
    let pkg = export_print_package_zip(&land_pkg, &fonts).unwrap();
    std::fs::write(out_dir.join("publication.zip"), &pkg).unwrap();

    // Booklet imposition test
    let mut b_state = initial_editorial_state();
    while b_state.spreads.len() < 4 {
        let mut s = b_state.spreads[0].clone();
        s.id = format!("sp-{}", b_state.spreads.len() + 1);
        s.spread_index = b_state.spreads.len() as i32;
        s.pages[0].id = format!("pg-{}", b_state.spreads.len() + 1);
        s.pages[0].page_number = (b_state.spreads.len() + 1) as u32;
        b_state.spreads.push(s);
    }
    let expected_pages: usize = b_state.spreads.iter().map(|s| s.pages.len()).sum();
    let imp = export_document_to_pdf_bytes(
        &b_state,
        &PdfExportOptions {
            booklet: Some("saddle-stitch".into()),
            ..Default::default()
        },
        &fonts,
    )
    .unwrap();
    assert_eq!(imp.page_count, expected_pages);
}
