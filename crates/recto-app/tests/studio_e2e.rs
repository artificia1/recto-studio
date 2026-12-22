use recto_app::{ModalDialog, RightTab, StudioApp, StudioSession, ToolMode};
use recto_core::model::types::PagePreset;

#[test]
fn studio_end_to_end_editing_snapping_render_and_export() {
    let tmp = tempfile::tempdir().unwrap();
    let mut session = StudioSession::new(Some(tmp.path().join("recovery")));

    // 1. Create elements, snap-move, edit text, undo/redo, find/replace
    let txt_id = session
        .add_text_frame(20.5, 21.0, 80.0, 40.0, "Hello Chromium-Free World")
        .unwrap();
    session
        .add_shape_element("rect", 110.0, 30.0, 50.0, 35.0, "#2563eb")
        .unwrap();
    session.add_table_element(25.0, 80.0, 3, 2).unwrap();
    session
        .insert_equation_element(r"E = mc^2", 25.0, 120.0)
        .unwrap();
    session
        .insert_barcode_element("https://recto.press", true, 120.0, 120.0)
        .unwrap();

    session.select_single(Some(&txt_id));
    assert!(session.move_selected_mm(0.2, -0.3, true));
    session
        .edit_element_text(&txt_id, "Alpha draft paragraph")
        .unwrap();
    assert_eq!(session.find_and_replace("draft", "final", false), 1);
    assert!(session.undo());
    assert!(session.redo());

    // 2. Render pure-Rust offscreen PNG spread canvas proof with loaded system typography
    #[cfg(windows)]
    {
        assert!(session.fonts.get_font("Georgia").is_some());
        assert!(session
            .fonts
            .get_font("Playfair Display, Georgia, serif")
            .is_some());
    }
    let live_t0 = std::time::Instant::now();
    for step in 0..120 {
        assert!(session.move_selected_live_mm(22.0 + f64::from(step) * 0.1, 22.0, true));
    }
    assert!(
        live_t0.elapsed().as_millis() < 250,
        "120 live drag frames took {} ms",
        live_t0.elapsed().as_millis()
    );
    assert!(session.resize_selected_live_mm(20.0, 20.0, 92.0, 48.0));

    let (w, h, png) = session.render_active_spread_png(96.0).unwrap();
    assert!(w > 200 && h > 200);
    assert_eq!(&png[0..8], b"\x89PNG\r\n\x1a\n");

    // 3. Render true-PDF proof raster via recto-export + hayro
    let (pw, ph, rgba) = session.render_active_spread_proof_rgba(1.0).unwrap();
    assert!(pw > 100 && ph > 100);
    assert_eq!(rgba.len(), (pw * ph * 4) as usize);
    let pages = session.active_spread().unwrap().pages.len() as f64;
    let expected = session.state.settings.width_mm * pages / session.state.settings.height_mm;
    assert!((f64::from(pw) / f64::from(ph) - expected).abs() < 0.02);

    // 4. Crash recovery checkpoint save + list
    session.save_recovery_checkpoint().unwrap();

    // 5. Save & reopen .recto and .rectoarchive
    let proj_path = tmp.path().join("studio.recto");
    let arc_path = tmp.path().join("studio.rectoarchive");
    session.save_project_path(&proj_path).unwrap();
    session.save_project_path(&arc_path).unwrap();
    session.open_project_path(&arc_path).unwrap();

    // 6. Export PDF, EPUB (reflow & fixed), Flipbook, IDML, Print Package ZIP
    let pdf_out = tmp.path().join("studio.pdf");
    let epub_out = tmp.path().join("studio.epub");
    let fxl_out = tmp.path().join("studio-fxl.epub");
    let html_out = tmp.path().join("studio.html");
    let idml_out = tmp.path().join("studio.idml");
    let pkg_out = tmp.path().join("studio.zip");
    assert!(session.export_pdf_path(&pdf_out, "press").unwrap() >= 1);
    session.export_epub_path(&epub_out, false).unwrap();
    session.export_epub_path(&fxl_out, true).unwrap();
    session.export_flipbook_path(&html_out).unwrap();
    session.export_idml_path(&idml_out).unwrap();
    session.export_package_path(&pkg_out).unwrap();
    for f in [
        &pdf_out, &epub_out, &fxl_out, &html_out, &idml_out, &pkg_out,
    ] {
        assert!(f.is_file() && std::fs::metadata(f).unwrap().len() > 200);
    }

    // 7. Data merge & XLIFF roundtrip inside StudioSession
    assert!(session.parse_and_preview_merge().unwrap() >= 2);
    assert!(session.generate_merged_spreads().unwrap() >= 2);
    let xliff = session.export_xliff_string().unwrap();
    assert!(xliff.contains("<xliff"));

    // 8. Execute user script + new publication presets
    assert_eq!(session.apply_script().unwrap(), 1);
    session.new_publication("Novel", PagePreset::BookTrade6x9, true);
    assert_eq!(session.state.settings.title, "Novel");
}

#[test]
fn headless_egui_frame_renders_all_panels_and_modals_without_panic() {
    let ctx = egui::Context::default();
    let mut app = StudioApp::new_headless();
    let modals = [
        None,
        Some(ModalDialog::FindChange),
        Some(ModalDialog::QuickApply),
        Some(ModalDialog::NewProject),
        Some(ModalDialog::StoryEditor),
        Some(ModalDialog::CoverSpine),
        Some(ModalDialog::BookletImposition),
        Some(ModalDialog::EquationEditor),
        Some(ModalDialog::BarcodeQr),
        Some(ModalDialog::Appearance),
        Some(ModalDialog::Recovery),
    ];

    let raw = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::Vec2::new(1440.0, 900.0),
        )),
        ..Default::default()
    };

    for (idx, tab) in RightTab::ALL.into_iter().enumerate() {
        app.session.right_tab = tab;
        app.session.tool = ToolMode::Select;
        app.session.modal = modals[idx % modals.len()];
        let mut out = ctx.run_ui(raw.clone(), |ui| {
            app.render_ui_frame(ui);
        });
        assert!(out.shapes.len() > 20, "expected full IDE + spread shapes");
        out.textures_delta.clear();
    }
    assert!(app
        .session
        .font_defs
        .families
        .contains_key(&egui::FontFamily::Name("serif".into())));
}

#[test]
fn image_decoder_supports_files_data_uris_svgs_and_live_color_wheel() {
    use recto_app::canvas::decode_image_source_rgba;
    use recto_app::color_wheel::{hsv_to_srgb, srgb_to_hsv, ColorTarget};

    let tmp = tempfile::tempdir().unwrap();
    let svg_markup = r##"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32"><rect width="32" height="32" fill="#e07a5f"/></svg>"##;

    // 1. SVG file path & file:// URI
    let svg_path = tmp.path().join("swatch.svg");
    std::fs::write(&svg_path, svg_markup).unwrap();
    let (w, h, rgba) =
        decode_image_source_rgba(svg_path.to_str().unwrap(), Some(32), Some(32)).unwrap();
    assert_eq!((w, h, rgba.len()), (32, 32, 32 * 32 * 4));

    let file_uri = format!("file:///{}", svg_path.to_str().unwrap().replace('\\', "/"));
    assert!(decode_image_source_rgba(&file_uri, Some(24), Some(24)).is_some());

    // 2. Percent-encoded SVG data URI & raw inline SVG
    let pct_uri = "data:image/svg+xml;utf8,%3Csvg%20xmlns%3D%22http%3A//www.w3.org/2000/svg%22%20width%3D%2224%22%20height%3D%2224%22%3E%3Ccircle%20cx%3D%2212%22%20cy%3D%2212%22%20r%3D%2210%22%20fill%3D%22%230d99ff%22/%3E%3C/svg%3E";
    let (pw, ph, _) = decode_image_source_rgba(pct_uri, Some(24), Some(24)).unwrap();
    assert_eq!((pw, ph), (24, 24));
    assert!(decode_image_source_rgba(svg_markup, Some(16), Some(16)).is_some());

    // 3. Local raster PNG file path
    let png_path = tmp.path().join("tile.png");
    let png_bytes = recto_layout::color::encode_rgba_png(4, 4, &[200u8; 64]).unwrap();
    std::fs::write(&png_path, png_bytes).unwrap();
    let (rw, rh, rbytes) =
        decode_image_source_rgba(png_path.to_str().unwrap(), Some(12), Some(12)).unwrap();
    assert_eq!((rw, rh, rbytes.len()), (12, 12, 12 * 12 * 4));

    // 4. HSV <-> sRGB roundtrip & live Color Wheel application
    let (h_v, s_v, v_v) = srgb_to_hsv(224, 122, 95);
    let [r, g, b] = hsv_to_srgb(h_v, s_v, v_v);
    assert!((i16::from(r) - 224).abs() <= 1);
    assert!((i16::from(g) - 122).abs() <= 1);
    assert!((i16::from(b) - 95).abs() <= 1);

    let mut app = StudioApp::new_headless();
    let shape_id = app
        .session
        .add_shape_element("rect", 15.0, 15.0, 40.0, 25.0, "#111111")
        .unwrap();
    app.session.select_single(Some(&shape_id));
    app.session.apply_live_color(ColorTarget::Fill, "#e07a5f");
    app.session.apply_live_color(ColorTarget::Stroke, "#f4a261");
    assert_eq!(app.session.fill_color_swatch, "#e07a5f");
    assert_eq!(app.session.stroke_color_swatch, "#f4a261");
}

#[test]
fn native_manuscript_import_paginates_styles_and_keeps_linked_text_editable() {
    use recto_core::model::types::CanvasElement;
    use recto_core::story::story_text;

    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("sample.md");
    let body =
        "A sentence for the printing workflow, with enough words to fill many composed lines.";
    let manuscript = format!("# Opening chapter\n\n{}", format!("{body}\n\n").repeat(52));
    std::fs::write(&path, manuscript).unwrap();
    let mut studio = StudioSession::new(Some(tmp.path().join("recovery")));
    studio.import_path(&path).unwrap();
    assert!(studio.state.spreads.len() > 1);
    let first = |project: &StudioSession| match &project.state.spreads[0].elements[0] {
        CanvasElement::Text(frame) => frame.id.clone(),
        _ => panic!("manuscript should be a text frame"),
    };
    let id = first(&studio);
    let CanvasElement::Text(frame) = &studio.state.spreads[0].elements[0] else {
        panic!("manuscript should be a text frame");
    };
    let story = frame.story_content.as_ref().unwrap();
    assert_eq!(
        story.paragraphs[0].style_id.as_deref(),
        Some("style-chapter")
    );
    let original = story_text(story);
    assert!(frame.next_frame_id.is_some());
    let changed = frame.text.replacen("Opening chapter", "Edited chapter", 1);
    studio.edit_element_text(&id, &changed).unwrap();
    let CanvasElement::Text(frame) = &studio.state.spreads[0].elements[0] else {
        panic!("manuscript should be a text frame");
    };
    assert_eq!(
        story_text(frame.story_content.as_ref().unwrap()),
        original.replacen("Opening chapter", "Edited chapter", 1)
    );
    assert!(studio.undo());
}

#[test]
fn native_xml_and_pdf_placement_and_cmyk_export() {
    use recto_app::color_wheel::ColorTarget;
    use recto_core::model::types::CanvasElement;

    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("issue.xml");
    std::fs::write(
        &source,
        "<article><title>Press proof</title><p>One native proof.</p></article>",
    )
    .unwrap();
    let mut studio = StudioSession::new(Some(tmp.path().join("recovery")));
    studio.import_path(&source).unwrap();
    assert_eq!(studio.state.settings.title, "Press proof");
    let id = studio
        .add_shape_element("rect", 20.0, 20.0, 20.0, 20.0, "#ffffff")
        .unwrap();
    studio.select_single(Some(&id));
    studio.apply_live_color(ColorTarget::Fill, "cmyk(100%, 0%, 0%, 0%)");
    let path = tmp.path().join("screen.pdf");
    assert!(studio.export_pdf_path(&path, "screen").unwrap() > 0);
    studio.import_path(&path).unwrap();
    assert!(
        matches!(&studio.state.spreads[0].elements[0], CanvasElement::Image(image)
            if image.src.starts_with("data:image/png;base64,")
        )
    );
    assert_eq!(
        recto_app::theme_icons::parse_color32("cmyk(100%, 0%, 0%, 0%)", 1.0),
        Some(egui::Color32::CYAN)
    );
}

#[test]
fn all_spreads_workflows_multi_exports_and_imports() {
    let tmp = tempfile::tempdir().unwrap();
    let mut app = StudioApp::new_headless();
    let base_spreads = app.session.state.spreads.len();

    // 1. Spread operations: duplicate, reorder, delete
    let start_idx = app.session.state.active_spread_index;
    let dup_idx = app.session.duplicate_active_spread().unwrap();
    assert_eq!(dup_idx, start_idx + 1);
    assert_eq!(app.session.state.spreads.len(), base_spreads + 1);
    assert_eq!(app.session.move_active_spread(-1).unwrap(), start_idx);
    app.session.delete_active_spread().unwrap();
    assert_eq!(app.session.state.spreads.len(), base_spreads);

    // 2. Multi-format exports: proof, screen, press, saddle-stitch booklet, cover wrap, PNG, IDML kit, styles, layout
    let proof_pdf = tmp.path().join("proof.pdf");
    let booklet_pdf = tmp.path().join("booklet.pdf");
    let cover_pdf = tmp.path().join("cover-wrap.pdf");
    let spread_png = tmp.path().join("spread.png");
    let idml_kit = tmp.path().join("idml-kit.zip");
    let styles_path = tmp.path().join("styles.rectostyles");
    let layout_path = tmp.path().join("snippet.rectolayout");

    assert!(app.session.export_pdf_path(&proof_pdf, "proof").unwrap() >= 1);
    assert!(
        app.session
            .export_booklet_pdf_path(&booklet_pdf, "saddle-stitch")
            .unwrap()
            >= 1
    );
    assert_eq!(
        app.session.export_cover_wrap_pdf_path(&cover_pdf).unwrap(),
        1
    );
    app.session
        .export_spread_png_path(&spread_png, 96.0)
        .unwrap();
    app.session
        .export_idml_validation_kit_path(&idml_kit)
        .unwrap();
    app.session.export_styles_path(&styles_path).unwrap();
    app.session.export_spread_layout_path(&layout_path).unwrap();

    for p in [
        &proof_pdf,
        &booklet_pdf,
        &cover_pdf,
        &spread_png,
        &idml_kit,
        &styles_path,
        &layout_path,
    ] {
        assert!(
            p.is_file() && std::fs::metadata(p).unwrap().len() > 150,
            "missing export {}",
            p.display()
        );
    }

    // 3. Multi-format imports: styles, layout snippet, CSV dataset, raster PNG artwork
    assert!(app.session.import_styles_path(&styles_path).unwrap() >= 1);
    let added_idx = app.session.import_spread_layout_path(&layout_path).unwrap();
    assert_eq!(added_idx, app.session.state.spreads.len() - 1);

    let csv_path = tmp.path().join("catalog.csv");
    std::fs::write(&csv_path, "name,city\nAsha Rao,Pune\nLeo Cruz,Madrid\n").unwrap();
    app.session.import_path(&csv_path).unwrap();
    assert_eq!(app.session.dataset_records.len(), 2);

    let art_path = tmp.path().join("art.png");
    std::fs::write(&art_path, std::fs::read(&spread_png).unwrap()).unwrap();
    app.session.import_path(&art_path).unwrap();
    assert!(app.session.first_selected_id().is_some());
}

#[test]
fn pan_and_frame_drag_reuse_the_canvas_meshes() {
    use recto_app::gpu_canvas::{paint_spread_gpu, CanvasMotion, GpuRenderCache};

    let mut session = StudioSession::default();
    let mut spread = session.active_spread().unwrap().clone();
    // This check isolates panning from legitimate invalidations on image decode.
    spread
        .elements
        .retain(|element| !matches!(element, recto_core::model::types::CanvasElement::Image(_)));
    let mut cache = GpuRenderCache::default();
    let ctx = egui::Context::default();
    let canvas = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::new(1100.0, 700.0));
    let raw = egui::RawInput {
        screen_rect: Some(canvas),
        ..Default::default()
    };
    let mut paint = |session: &StudioSession, spread: &recto_core::model::types::Spread, motion| {
        let mut output = ctx.run_ui(raw.clone(), |ui| {
            paint_spread_gpu(
                ui.painter(),
                canvas,
                session,
                &mut cache,
                spread,
                None,
                motion,
            );
        });
        output.textures_delta.clear();
        output.shapes
    };
    let before = paint(&session, &spread, CanvasMotion::Idle);
    let delta = egui::Vec2::new(20.0, 10.0);
    session.pan_px = [delta.x, delta.y];
    let after = paint(&session, &spread, CanvasMotion::Idle);
    let reused_with_translation = |before: &[egui::epaint::ClippedShape],
                                   after: &[egui::epaint::ClippedShape],
                                   expected: egui::Vec2| {
        after.iter().any(|shape| {
            let egui::Shape::Mesh(mesh) = &shape.shape else {
                return false;
            };
            (shape.transform_after_tessellation.translation - expected).length() < 0.001
                && before.iter().any(|previous| {
                    matches!(&previous.shape, egui::Shape::Mesh(original) if std::sync::Arc::ptr_eq(original, mesh))
                })
        })
    };
    assert!(
        reused_with_translation(&before, &after, delta),
        "panning should translate a shared canvas mesh"
    );

    let selected = spread.elements.last().unwrap();
    let id = selected.id().to_owned();
    *session.active_spread_mut().unwrap() = spread;
    session.select_single(Some(&id));
    let spread = session.active_spread().unwrap();
    let (_, scale, _) = recto_app::gpu_canvas::spread_transform(
        canvas,
        &session.state,
        spread,
        session.zoom,
        session.pan_px,
    );
    let before = paint(&session, spread, CanvasMotion::Move((0.0, 0.0)));
    let after = paint(&session, spread, CanvasMotion::Move((6.0, 3.0)));
    assert!(
        reused_with_translation(&before, &after, egui::vec2(6.0, 3.0) * scale),
        "dragging should translate the frame's existing mesh"
    );
}

#[test]
fn idml_roundtrip_preserves_run_boundaries_grid_and_page_numbers() {
    use recto_core::model::types::{CanvasElement, ParagraphStyle, StoryRun};
    use recto_core::story::plain_story;
    use recto_layout::story_layout::{resolve_paragraph_style, resolve_run_style};
    let mut session = StudioSession::default();
    session.new_publication("Proof", PagePreset::A4, false);
    let text = "Page {{page}}\n\nred & black <red>";
    let id = session.add_text_frame(12., 12., 120., 65., text).unwrap();
    let state = &mut session.state;
    state.settings.baseline_grid.enabled = true;
    state.settings.baseline_grid.increment_pt = 13.5;
    state.settings.baseline_grid.start_mm = 7.;
    state.show_baseline_grid = false;
    state.paragraph_styles.push(ParagraphStyle {
        id: "body-special".into(),
        name: "Body & Copy".into(),
        font_family: "Liberation Serif".into(),
        font_size_pt: 11.,
        line_height: 1.35,
        letter_spacing_pt: 0.22,
        alignment: "justify".into(),
        snap_to_baseline: true,
        ..Default::default()
    });
    let CanvasElement::Text(frame) = state.spreads[0]
        .elements
        .iter_mut()
        .find(|e| e.id() == id)
        .unwrap()
    else {
        panic!()
    };
    let mut content = plain_story(text, Some("body-special"));
    content.paragraphs[0].formatting =
        Some(serde_json::json!({"alignment":"right","snapToBaseline":false}));
    content.paragraphs[2].runs = vec![
        StoryRun {
            text: "red".into(),
            bold: Some(true),
            color: Some("#ff0000".into()),
            ..Default::default()
        },
        StoryRun {
            text: " & black <red>".into(),
            italic: Some(true),
            underline: Some(true),
            ..Default::default()
        },
    ];
    frame.text_content = Some(content.clone());
    frame.story_content = Some(content);
    let bytes = recto_export::export_document_to_idml_bytes(state).unwrap();
    let project = recto_importers::parse_idml_package(&bytes).unwrap();
    let grid = &project.settings.baseline_grid;
    assert!(grid.enabled && !project.show_baseline_grid);
    assert!((grid.increment_pt - 13.5).abs() < 1e-6);
    assert!((grid.start_mm - 7.).abs() < 1e-6);
    let CanvasElement::Text(frame) = &project.spreads[0].elements[0] else {
        panic!()
    };
    assert_eq!(frame.text, text);
    assert!(frame.grep_styles.is_none());
    let paras = &frame.story_content.as_ref().unwrap().paragraphs;
    assert_eq!(paras.len(), 3);
    let header = resolve_paragraph_style(&paras[0], &project.paragraph_styles);
    assert_eq!(header.alignment.as_deref(), Some("right"));
    assert_eq!(header.snap_to_baseline, Some(false));
    let body = resolve_paragraph_style(&paras[2], &project.paragraph_styles);
    assert_eq!(body.alignment.as_deref(), Some("justify"));
    assert_eq!(body.snap_to_baseline, Some(true));
    assert_eq!(body.letter_spacing_pt, Some(0.22));
    assert!((body.line_height.unwrap() - 1.35).abs() < 1e-6);
    let runs = &paras[2].runs;
    assert_eq!(runs.len(), 2);
    assert!(
        paras[2].formatting.is_none(),
        "Named paragraph style must remain editable"
    );
    assert!(
        runs[1].color.is_none(),
        "Inherited color should not be a local override"
    );
    let a = resolve_run_style(frame, &body, &runs[0], &[]);
    let b = resolve_run_style(frame, &body, &runs[1], &[]);
    assert!(a.bold && !a.italic);
    assert!(!b.bold && b.italic && b.underline);
    assert_eq!(a.color.to_ascii_lowercase(), "#ff0000");
    assert_eq!(b.color, "#000000");
}

#[test]
fn idml_linked_overset_and_named_styles_survive_reopen_and_editing() {
    use recto_core::model::types::{CanvasElement, CharacterStyle};
    use recto_core::story::{story_text, text_threads};
    use recto_export::idml_export::idml_handoff;
    use recto_layout::story_layout::{resolve_paragraph_style, resolve_run_style};
    let tmp = tempfile::tempdir().unwrap();
    let mut studio = StudioSession::default();
    studio.new_publication("Threads", PagePreset::A4, false);
    let body = format!("{}Overset marker", "Styled material ".repeat(120));
    let head = studio.add_text_frame(20., 20., 65., 26., &body).unwrap();
    let tail = studio.add_text_frame(100., 20., 65., 26., "").unwrap();
    studio.state.character_styles = Some(vec![
        CharacterStyle {
            id: "base".into(),
            name: "Parent & body".into(),
            font_size_pt: Some(12.),
            bold: Some(true),
            ..Default::default()
        },
        CharacterStyle {
            id: "em".into(),
            name: "Emphasis".into(),
            based_on_id: Some("base".into()),
            italic: Some(true),
            ..Default::default()
        },
    ]);
    let CanvasElement::Text(frame) = &mut studio.state.spreads[0].elements[0] else {
        panic!()
    };
    let story = frame.story_content.as_mut().unwrap();
    story.paragraphs[0].runs[0].character_style_id = Some("em".into());
    frame.text_content = Some(story.clone());
    studio.link_empty_text_frame(&head, &tail).unwrap();
    let path = tmp.path().join("thread.idml");
    studio.export_idml_path(&path).unwrap();
    studio.import_path(&path).unwrap();
    let archive = tmp.path().join("reopened.recto");
    studio.save_project_path(&archive).unwrap();
    studio.open_project_path(&archive).unwrap();
    let report = idml_handoff(&studio.state).unwrap();
    assert_eq!(
        (
            report.stories,
            report.threaded_stories,
            report.character_styles,
            report.text_frames
        ),
        (1, 1, 2, 2)
    );
    let threads = text_threads(&studio.state.spreads).unwrap();
    let [first, last] = threads[0].as_slice() else {
        panic!()
    };
    assert_eq!(report.overset_heads, std::slice::from_ref(&first.id));
    assert_eq!(first.next_frame_id.as_ref(), Some(&last.id));
    assert_eq!(last.prev_frame_id.as_ref(), Some(&first.id));
    assert_eq!(first.story_end, last.story_start);
    assert_eq!(last.story_end, Some(body.chars().count()));
    assert!(last.text.ends_with("Overset marker"));
    let story = first.story_content.as_ref().unwrap();
    assert_eq!(story_text(story), body);
    let p = &story.paragraphs[0];
    let run = &p.runs[0];
    assert_eq!(run.character_style_id.as_deref(), Some("em"));
    assert_eq!((run.bold, run.italic, run.font_size_pt), (None, None, None));
    let para = resolve_paragraph_style(p, &studio.state.paragraph_styles);
    let styles = studio.state.character_styles.as_mut().unwrap();
    assert_eq!(styles[1].based_on_id.as_deref(), Some("base"));
    assert_eq!(styles[1].bold, None);
    let style = resolve_run_style(first, &para, run, styles);
    assert!(style.bold && style.italic);
    assert_eq!(style.font_size_pt, 12.);
    styles[0].bold = Some(false);
    assert!(!resolve_run_style(first, &para, run, styles).bold);
    assert_eq!(
        studio.find_and_replace("Overset marker", "Corrected", true),
        1
    );
    assert!(studio.undo());
}

#[test]
fn idml_table_roundtrip_retains_merged_grid_on_right_page() {
    use recto_core::model::types::{CanvasElement, Page};
    use recto_export::idml_export::idml_handoff;
    let dir = tempfile::tempdir().unwrap();
    let mut studio = StudioSession::default();
    studio.new_publication("Tables", PagePreset::A4, true);
    studio.add_table_element(16., 24., 4, 3).unwrap();
    let sp = &mut studio.state.spreads[0];
    sp.pages.truncate(1);
    sp.pages[0].side = "left".into();
    sp.pages.push(Page {
        id: "right".into(),
        page_number: 2,
        side: "right".into(),
        section: None,
    });
    let CanvasElement::Table(t) = &mut sp.elements[0] else {
        panic!()
    };
    t.page_id = "right".into();
    t.footer_row_count = Some(1);
    t.footer_fill_color = Some("#aaddff".into());
    t.footer_text_color = Some("#111111".into());
    t.row_heights_mm = Some(vec![8., 9., 10., 9.]);
    t.col_widths_mm = Some(vec![20., 60., 40.]);
    t.cells[1][0].row_span = Some(2);
    t.cells[1][0].col_span = Some(2);
    t.cells[1][0].text = "Café\u{00a0}12\u{202f}kg & <total>\n東京".into();
    t.cells[1][0].fill_color = Some("#ab1234".into());
    t.cells[1][0].text_color = Some("#ffffff".into());
    t.cells[1][0].align = Some("center".into());
    for (r, c) in [(1, 1), (2, 0), (2, 1)] {
        t.cells[r][c] = Default::default();
    }
    let original = t.clone();
    for pass in 0..2 {
        let path = dir.path().join(format!("table-{pass}.idml"));
        studio.export_idml_path(&path).unwrap();
        if let Some(out) = std::env::var_os("RECTO_TABLE_FIXTURE") {
            std::fs::copy(&path, out).unwrap();
        }
        studio.import_path(&path).unwrap();
        if pass == 0 {
            let archive = dir.path().join("tables.recto");
            studio.save_project_path(&archive).unwrap();
            studio.open_project_path(&archive).unwrap();
        }
        let report = idml_handoff(&studio.state).unwrap();
        assert_eq!(
            (
                report.tables,
                report.skipped_tables,
                report.text_frames,
                report.stories
            ),
            (1, 0, 1, 1)
        );
        let [CanvasElement::Table(t)] = studio.state.spreads[0].elements.as_slice() else {
            panic!("expected just one native table")
        };
        assert_eq!(
            (t.rows, t.cols, t.header_row_count, t.footer_row_count),
            (4, 3, 1, Some(1))
        );
        assert_eq!(t.id, original.id);
        assert_eq!(t.page_id, "right");
        for (a, b) in [
            (t.x, 16.),
            (t.y, 24.),
            (t.width, 120.),
            (t.height, 36.),
            (t.border_width_mm, 0.3),
            (t.cell_padding_mm, 2.),
        ] {
            assert!((a - b).abs() < 0.001, "{a} vs {b}");
        }
        assert_eq!(t.cells, original.cells);
        assert_eq!(t.col_widths_mm, original.col_widths_mm);
        assert_eq!(t.row_heights_mm, original.row_heights_mm);
        assert_eq!(t.border_color, original.border_color);
        assert_eq!(t.header_fill_color, original.header_fill_color);
        assert_eq!(t.footer_fill_color, original.footer_fill_color);
    }
}

#[test]
fn idml_priority_three_manuscript_through_pdf() {
    use recto_app::studio::FontBatch;
    use recto_core::{
        model::types::{CanvasElement, MasterSpread, ParagraphStyle, SectionSettings},
        story::{format_page_label, plain_story, story_text, text_threads},
    };
    use recto_export::{
        idml_export::idml_handoff, pdf_export::export_document_to_pdf_with_layout, PdfExportOptions,
    };
    let tmp = tempfile::tempdir().unwrap();
    let mut studio = StudioSession::default();
    studio.new_publication("Production proof", PagePreset::A4, false);
    let font = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../recto-export/tests/fixtures/fonts/OpenSans-Regular.ttf");
    let fixture = std::fs::read(&font).unwrap();
    let skipped = studio.add_document_fonts(FontBatch::read(vec![(font, None)]));
    assert!(skipped.is_empty(), "{skipped:?}");
    let family = studio.state.embedded_fonts.as_ref().unwrap()[0]
        .family
        .clone();
    let mut second = studio.state.spreads[0].clone();
    second.id = "spread-2".into();
    second.spread_index = 1;
    second.pages[0].id = "page-2".into();
    second.pages[0].page_number = 2;
    let mut third = second.clone();
    third.id = "spread-3".into();
    third.spread_index = 2;
    third.pages[0].id = "page-3".into();
    third.pages[0].page_number = 3;
    studio.state.spreads.extend([second, third]);
    let mut parent_page = studio.state.spreads[0].pages[0].clone();
    parent_page.id = "parent-page".into();
    studio.state.master_spreads.push(MasterSpread {
        id: "second".into(),
        prefix: "B".into(),
        name: "Part B".into(),
        pages: vec![parent_page],
        elements: vec![],
        parent_master_id: Some("master-a".into()),
    });
    studio.state.spreads[0].master_spread_id = Some("master-a".into());
    studio.state.spreads[1].master_spread_id = Some("second".into());
    for (i, sp) in studio.state.spreads.iter_mut().enumerate() {
        sp.pages[0].section = Some(SectionSettings {
            title: format!("Part {i}"),
            start_number: 1,
            numbering: if i == 0 { "lower-roman" } else { "arabic" }.into(),
            prefix: if i == 2 { "B-" } else { "" }.into(),
        });
    }
    studio.state.paragraph_styles.push(ParagraphStyle {
        id: "body-proof".into(),
        name: "Body proof".into(),
        font_family: family.clone(),
        font_size_pt: 11.,
        line_height: 1.25,
        first_line_indent_mm: Some(2.),
        left_indent_mm: Some(3.),
        right_indent_mm: Some(5.),
        space_before_mm: Some(1.),
        space_after_mm: Some(2.),
        snap_to_baseline: false,
        ..Default::default()
    });
    let text = format!(
        "Café\u{00a0}12 kg — début\n{}Fin",
        "Édition 42 and résumé. ".repeat(48)
    );
    let head = studio.add_text_frame(20., 20., 82., 36., &text).unwrap();
    let CanvasElement::Text(t) = &mut studio.state.spreads[0].elements[0] else {
        panic!()
    };
    let mut story = plain_story(&text, Some("body-proof"));
    story.paragraphs[0].formatting =
        Some(serde_json::json!({"firstLineIndentMm":0.,"spaceAfterMm":3.}));
    t.story_content = Some(story.clone());
    t.text_content = Some(story);
    t.paragraph_style_id = Some("body-proof".into());
    studio.state.active_spread_index = 1;
    let tail = studio.add_text_frame(20., 20., 82., 30., "").unwrap();
    studio.link_empty_text_frame(&head, &tail).unwrap();
    studio.state.active_spread_index = 2;
    studio
        .add_shape_element("rect", 20., 20., 70., 30., "#f4f4f5")
        .unwrap();
    let CanvasElement::Shape(shape) = &mut studio.state.spreads[2].elements[0] else {
        panic!()
    };
    shape.object_style_id = Some("obj-callout".into());
    shape.stroke_color = "#e4e4e7".into();
    shape.stroke_width_mm = 0.5;
    studio.add_table_element(20., 70., 3, 2).unwrap();
    let CanvasElement::Table(table) = &mut studio.state.spreads[2].elements[1] else {
        panic!()
    };
    table.cells[1][1].text = "Résumé\u{00a0}42".into();
    studio.commit_mutation("Proof");
    let report = idml_handoff(&studio.state).unwrap();
    assert!(report.review.iter().any(|m| m.contains("shadow")));
    let capture = |s: &StudioSession| {
        let state = &s.state;
        assert_eq!(
            state
                .paragraph_styles
                .iter()
                .find(|style| style.id == "body-proof")
                .unwrap()
                .font_family,
            family
        );
        assert_eq!(
            s.fonts.get_font(&family).unwrap().sfnt_bytes.as_slice(),
            fixture.as_slice()
        );
        assert_eq!(
            state
                .spreads
                .iter()
                .map(|s| s.master_spread_id.as_deref())
                .collect::<Vec<_>>(),
            [Some("master-a"), Some("second"), None]
        );
        assert_eq!(
            state.master_spreads[1].parent_master_id.as_deref(),
            Some("master-a")
        );
        assert!(
            matches!(&state.master_spreads[0].elements[0],CanvasElement::Shape(s) if s.shape_kind=="line" && s.locked && (s.height-1.).abs()<1e-6)
        );
        let threads = text_threads(&state.spreads).unwrap();
        assert_eq!(threads.len(), 1);
        let chain = &threads[0];
        assert_eq!(chain.len(), 2);
        assert_eq!(story_text(chain[0].story_content.as_ref().unwrap()), text);
        assert_eq!(chain[0].story_end, chain[1].story_start);
        assert!(chain[1].text.ends_with("Fin"));
        let labels: Vec<_> = state
            .spreads
            .iter()
            .flat_map(|s| &s.pages)
            .map(|p| format_page_label(p, p.page_number))
            .collect();
        assert_eq!(labels, ["i", "1", "B-1"]);
        let third = &state.spreads[2].elements;
        assert!(third.iter().any(|el|matches!(el,CanvasElement::Shape(shape) if shape.object_style_id.as_deref()==Some("obj-callout")&&shape.stroke_width_mm==0.5)));
        assert!(third.iter().any(
            |el| matches!(el,CanvasElement::Table(t) if t.cells[1][1].text=="Résumé\u{00a0}42")
        ));
        let (pdf, trace) =
            export_document_to_pdf_with_layout(state, &PdfExportOptions::default(), &s.fonts)
                .unwrap();
        assert_eq!(pdf.page_count, 3);
        let catalog = String::from_utf8_lossy(&pdf.bytes);
        assert!(catalog.contains("/PageLabels"));
        for label in &labels {
            assert!(catalog.contains(&format!(
                "/P <{}>",
                recto_export::pdf_fonts::format_pdf_text_title(label)
            )));
        }
        assert_eq!(trace.len(), 2);
        assert_eq!([trace[0].overset, trace[1].overset], [false, true]);
        assert_eq!(
            [trace[0].page_label.as_str(), trace[1].page_label.as_str()],
            ["i", "1"]
        );
        let a = "Édition 42 and résumé. Édition 42 and ";
        let b = "résumé. Édition 42 and résumé. Édition ";
        let c = "42 and résumé. Édition 42 and résumé. ";
        assert_eq!(trace[0].lines, ["Café\u{00a0}12 kg — début", a, b, c, a, b]);
        assert_eq!(trace[1].lines, [c, a, b, c, a, b]);
        assert_eq!(chain[0].story_end, Some(211));
        assert!(trace.iter().all(|frame| frame.lines.len() >= 2
            && !frame.styles.is_empty()
            && frame
                .styles
                .iter()
                .all(|id| id.as_deref() == Some("body-proof"))));
        (trace, labels, chain[0].story_end)
    };
    let expected = capture(&studio);
    let path = tmp.path().join("mixed.idml");
    studio.export_idml_path(&path).unwrap();
    // IDML references faces by name. Supply the same checked-in bytes before
    // the importer splits the story, then carry them into the native archive.
    let mut imported = recto_importers::idml::parse_idml_package_with_fonts(
        &std::fs::read(&path).unwrap(),
        Some(&studio.fonts),
    )
    .unwrap();
    imported.embedded_fonts = studio.state.embedded_fonts.clone();
    studio.replace_state(imported, None, "Imported manuscript");
    assert_eq!(capture(&studio), expected);
    let saved = tmp.path().join("mixed.recto");
    studio.save_project_path(&saved).unwrap();
    studio.open_project_path(&saved).unwrap();
    assert_eq!(capture(&studio), expected);
    println!("IDML exit record {expected:?}");
}
