/// Updates only this app's Dock tile, without changing the installed app or other previews.
#[derive(Default)]
pub struct DockBadge {
    count: Option<usize>,
}

impl DockBadge {
    /// Call from App::logic so updates continue while the window is hidden or minimized.
    pub fn update(&mut self, count: usize) {
        if self.count != Some(count) && set_count(count) {
            self.count = Some(count);
        }
    }
}

#[cfg(target_os = "macos")]
fn set_count(count: usize) -> bool {
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSApplication;
    use objc2_foundation::NSString;

    let Some(main_thread) = MainThreadMarker::new() else {
        return false;
    };
    let app = NSApplication::sharedApplication(main_thread);
    let label = (count > 0).then(|| NSString::from_str(&count.to_string()));
    app.dockTile().setBadgeLabel(label.as_deref());
    true
}

#[cfg(not(target_os = "macos"))]
fn set_count(_: usize) -> bool {
    true
}
