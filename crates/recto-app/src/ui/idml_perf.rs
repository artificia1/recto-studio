//! Same headless References view and viewport as tests/publication_perf.rs.
//! The local fixture is synthetic. It is not the external editorial benchmark.
use super::{RightTab, StudioApp};
use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

fn median(values: &mut [Duration]) -> Duration {
    values.sort_unstable();
    values[values.len() / 2]
}

#[test]
#[ignore = "release-profile diagnostic, run on an otherwise idle machine"]
fn report_idml_warm_sections() {
    let external = std::env::var_os("RECTO_FIXTURES")
        .map(|p| Path::new(&p).join("editorial-interchange.idml"));
    let fixture = external.clone().unwrap_or_else(|| {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/synthetic-thread.idml")
    });
    let mut app = StudioApp::new_headless();
    let mut opens = Vec::new();
    for _ in 0..6 {
        let start = Instant::now();
        app.session.import_path(&fixture).unwrap();
        opens.push(start.elapsed());
    }
    let state = &app.session.state;
    assert_eq!(
        state.spreads.iter().map(|s| s.pages.len()).sum::<usize>(),
        2
    );
    if external.is_none() {
        let threads = recto_core::story::text_threads(&state.spreads).unwrap();
        assert_eq!(threads.len(), 1);
        assert_eq!(threads[0].len(), 2);
        assert!(threads[0].iter().all(|f| !f.text.is_empty()));
        assert!(state
            .character_styles
            .as_ref()
            .is_some_and(|styles| !styles.is_empty()));
        assert!(state.spreads[0].elements.iter().any(|el| {
            matches!(el, recto_core::model::types::CanvasElement::Image(img)
                if img.src.starts_with("data:image/png"))
        }));
    }
    println!(
        "{} open {:?} headings {} issues {}",
        fixture.display(),
        median(&mut opens[1..]),
        app.session.headings_summary().len(),
        app.session.preflight_issues().len()
    );
    app.session.right_tab = RightTab::References;
    let ctx = egui::Context::default();
    app.measure_frame_sections = true;
    let mut sections = BTreeMap::<_, Vec<Duration>>::new();
    let mut all = Vec::new();
    let mut scans = 0;
    let mut lookups = 0;
    for pass in 0..5 {
        let mut group = Vec::new();
        for frame in 0..32 {
            let previous_scans = app.outline.scans;
            let previous_lookups = crate::font_bridge::FACE_LOOKUPS.get();
            let start = Instant::now();
            let mut out = ctx.run_ui(super::tests::desktop_input(), |ui| app.render_ui_frame(ui));
            out.textures_delta.clear();
            drop(out);
            let elapsed = start.elapsed();
            let timings = app.take_frame_timings();
            if frame == 0 {
                continue;
            }
            scans += app.outline.scans - previous_scans;
            lookups += crate::font_bridge::FACE_LOOKUPS.get() - previous_lookups;
            for (name, time) in timings {
                sections.entry(name).or_default().push(time);
            }
            group.push(elapsed);
            all.push(elapsed);
        }
        println!(
            "run {} median {:?} p95 {:?}",
            pass + 1,
            median(&mut group),
            group[29]
        );
    }
    println!(
        "155 frames median {:?} p95 {:?}",
        median(&mut all),
        all[147]
    );
    println!("warm outline scans {scans}, canvas face lookups {lookups}");
    for (name, mut times) in sections {
        println!(
            "{name} median {:?} p95 {:?}",
            median(&mut times),
            times[147]
        );
    }
    app.gpu_cache.measure_canvas_stages = true;
    let mut out = ctx.run_ui(super::tests::desktop_input(), |ui| app.render_ui_frame(ui));
    out.textures_delta.clear();
}
