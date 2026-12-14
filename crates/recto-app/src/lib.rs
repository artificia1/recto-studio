pub mod canvas;
mod collaboration;
pub mod color_wheel;
#[cfg(target_os = "windows")]
pub mod d3d11_host;
pub mod font_bridge;
pub mod gpu_canvas;
pub mod snap;
pub mod studio;
pub mod theme_icons;
pub mod ui;

pub use studio::{ModalDialog, RightTab, StudioSession, ToolMode};
pub use ui::StudioApp;

/// Yield CPU time to the editor when document processing runs on another thread.
pub(crate) fn lower_background_thread_priority() {
    #[cfg(target_os = "windows")]
    {
        use windows::Win32::System::Threading::{
            GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
        };
        // SAFETY: The pseudo-handle belongs to the calling worker. The
        // operation is best-effort and does not alter the UI thread.
        let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL) };
    }
}
