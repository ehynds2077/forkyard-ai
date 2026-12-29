//! Native status item owned by the background service, never by a GUI window,
//! and the links macOS gives the GUI.
pub mod links;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::{run, run_backend};

#[cfg(not(target_os = "macos"))]
pub fn run_backend(run: impl FnOnce() -> anyhow::Result<()>) -> anyhow::Result<()> {
    run()
}

#[cfg(not(target_os = "macos"))]
pub fn run(
    control: forkyard_protocol::service::ServiceControl,
    _: &str,
    _: std::path::PathBuf,
    _: std::path::PathBuf,
) -> anyhow::Result<()> {
    while !control.stop.load(std::sync::atomic::Ordering::Acquire) {
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    Ok(())
}
