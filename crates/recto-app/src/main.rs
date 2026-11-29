#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use eframe::egui;
use recto_app::StudioApp;

fn main() -> eframe::Result<()> {
    let mut graphics = eframe::WgpuConfiguration::default();
    if let eframe::egui_wgpu::WgpuSetup::CreateNew(ref mut setup) = graphics.wgpu_setup {
        setup.native_adapter_selector = Some(std::sync::Arc::new(|adapters, surface| {
            use eframe::wgpu::DeviceType;
            if std::env::var_os("RECTO_LOG_GPU").is_some() {
                for adapter in adapters {
                    let info = adapter.get_info();
                    let supported =
                        surface.is_none_or(|surface| adapter.is_surface_supported(surface));
                    eprintln!(
                        "[recto-gpu] candidate: name={:?} backend={:?} type={:?} supported={}",
                        info.name, info.backend, info.device_type, supported
                    );
                }
            }
            adapters
                .iter()
                .filter(|adapter| {
                    surface.is_none_or(|surface| adapter.is_surface_supported(surface))
                })
                .max_by_key(|adapter| match adapter.get_info().device_type {
                    DeviceType::DiscreteGpu => 4,
                    DeviceType::IntegratedGpu => 3,
                    DeviceType::VirtualGpu => 2,
                    DeviceType::Other => 1,
                    DeviceType::Cpu => 0,
                })
                .cloned()
                .ok_or_else(|| "No adapter supports the editor window.".into())
        }));
    }

    let options = eframe::NativeOptions {
        wgpu_options: graphics,
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1280.0, 720.0])
            .with_min_inner_size([960.0, 600.0])
            .with_title("Recto Studio"),
        ..Default::default()
    };
    eframe::run_native(
        "Recto Studio",
        options,
        Box::new(|cc| {
            let mut app = StudioApp::new(cc);
            if let Some(render) = &cc.wgpu_render_state {
                let adapter = render.adapter.get_info();
                if std::env::var_os("RECTO_LOG_GPU").is_some() {
                    eprintln!(
                        "[recto-gpu] selected: name={:?} backend={:?} type={:?}",
                        adapter.name, adapter.backend, adapter.device_type
                    );
                }
                if adapter.device_type == eframe::wgpu::DeviceType::Cpu {
                    cc.egui_ctx
                        .tessellation_options_mut(|options| options.feathering = false);
                    app.session.status_message = format!(
                        "Software {:?} · {} (feathering off)",
                        adapter.backend, adapter.name
                    );
                } else {
                    app.session.status_message = format!(
                        "Hardware {:?} ({:?}) · {}",
                        adapter.device_type, adapter.backend, adapter.name
                    );
                }
            }
            Ok(Box::new(app))
        }),
    )
}
