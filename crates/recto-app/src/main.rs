#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(target_os = "windows")]
fn main() -> Result<(), String> {
    recto_app::d3d11_host::run_studio()
}

#[cfg(not(target_os = "windows"))]
fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1280.0, 720.0])
            .with_min_inner_size([960.0, 600.0])
            .with_title("Recto Studio"),
        ..Default::default()
    };
    eframe::run_native(
        "Recto Studio",
        options,
        Box::new(|cc| Ok(Box::new(recto_app::StudioApp::new(cc)))),
    )
}
