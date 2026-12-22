//! Image files dragged into the window from another app.
use eframe::egui;
use std::path::Path;

pub fn is_image_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            ["png", "jpg", "jpeg", "gif", "webp"]
                .iter()
                .any(|format| ext.eq_ignore_ascii_case(format))
        })
}

/// Where files are being dragged over the window, or were just dropped.
pub fn file_drag_position(ctx: &egui::Context) -> Option<egui::Pos2> {
    #[cfg(target_os = "macos")]
    if let Some(position) = native_position(ctx) {
        return Some(position);
    }
    ctx.pointer_hover_pos()
}

#[cfg(target_os = "macos")]
fn native_position(ctx: &egui::Context) -> Option<egui::Pos2> {
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSApplication;

    // Winit supplies the files without a pointer position during a Finder drag.
    let app = NSApplication::sharedApplication(MainThreadMarker::new()?);
    let windows = app.windows();
    let window = windows
        .iter()
        .find(|window| window.isVisible() && window.canBecomeMainWindow())?;
    let view = window.contentView()?;
    let point = view.convertPoint_fromView(window.mouseLocationOutsideOfEventStream(), None);
    let bounds = view.bounds();
    let x = point.x - bounds.origin.x;
    let y = point.y - bounds.origin.y;
    let y = if view.isFlipped() {
        y
    } else {
        bounds.size.height - y
    };
    Some(egui::pos2(x as f32, y as f32) / ctx.zoom_factor())
}
