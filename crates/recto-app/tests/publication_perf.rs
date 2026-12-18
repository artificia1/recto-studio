//! Local diagnostic for the external publication fixtures. No files are written.
use recto_app::{RightTab, StudioApp};
use std::path::PathBuf;
use std::time::{Duration, Instant};

fn median(samples: usize, mut run: impl FnMut()) -> Duration {
    let mut times = Vec::with_capacity(samples);
    run(); // Warm filesystem, fonts and widget caches.
    for _ in 0..samples {
        let start = Instant::now();
        run();
        times.push(start.elapsed());
    }
    times.sort_unstable();
    times[samples / 2]
}

#[test]
#[ignore = "requires RECTO_FIXTURES pointing at the publication benchmark directory"]
fn publication_timings() {
    let dir = PathBuf::from(std::env::var_os("RECTO_FIXTURES").expect("set RECTO_FIXTURES"));
    for (name, expected) in [
        ("nonfiction.rectobook", 250),
        ("magazine.recto", 40),
        ("editorial-interchange.idml", 2),
    ] {
        let path = dir.join(name);
        let mut app = StudioApp::new_headless();
        let open = median(5, || {
            if name.ends_with(".recto") {
                app.session.open_project_path(&path).unwrap();
            } else {
                app.session.import_path(&path).unwrap();
            }
        });
        let pages = app
            .session
            .state
            .spreads
            .iter()
            .map(|s| s.pages.len())
            .sum::<usize>();
        assert_eq!(pages, expected);
        let headings = app.session.headings_summary().len();
        app.session.right_tab = RightTab::References;
        let ctx = egui::Context::default();
        let frame = median(31, || {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1366.0, 768.0),
                )),
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| app.render_ui_frame(ui));
            output.textures_delta.clear();
        });
        println!("{name} pages={pages} headings={headings} issues={} open={open:?} references_frame={frame:?}", app.session.preflight_issues().len());
    }
}
