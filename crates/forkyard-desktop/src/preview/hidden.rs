//! A Preview that runs out of sight: `forkyard dev --hidden` launches the GUI with
//! no window on screen and no Dock icon, and `forkyard screenshot` still gets its
//! frames (see `app::window_capture`). One hidden GUI runs per workspace. It holds a
//! lock while it lives, and quits when `forkyard dev` asks it to, when nobody has
//! taken a screenshot for a while, or when it is activated: a visible Preview
//! then takes its place.

use anyhow::{Context, Result, bail, ensure};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

/// A hidden GUI nobody takes screenshots of is only using memory.
const IDLE_LIMIT: Duration = Duration::from_secs(30 * 60);

fn lock(root: &Path) -> Result<fs::File> {
    forkyard_core::Store::new(root.join("hidden-preview.json")).acquire_lock()
}

/// Written by the hidden GUI once it can answer screenshot requests.
fn ready_file(root: &Path) -> PathBuf {
    root.join("hidden-preview.json")
}

fn stop_file(root: &Path) -> PathBuf {
    root.join("hidden-preview.stop")
}

/// The hidden GUI has no terminal and shows no dialogs; its errors go here.
pub fn log_file(root: &Path) -> PathBuf {
    root.join("hidden-preview.log")
}

/// Asks the workspace's hidden GUI to quit and waits until it has. Returns
/// whether one was running.
pub fn stop(root: &Path) -> Result<bool> {
    if !root.is_dir() || lock(root).is_ok() {
        return Ok(false);
    }
    fs::write(stop_file(root), "")?;
    let deadline = Instant::now() + Duration::from_secs(15);
    let stopped = loop {
        if lock(root).is_ok() {
            break true;
        }
        if Instant::now() > deadline {
            break false;
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let _ = fs::remove_file(stop_file(root));
    ensure!(stopped, "The hidden preview did not quit");
    Ok(true)
}

/// Waits for the hidden GUI launched after `forget_ready` to come up, so that a
/// screenshot can be taken as soon as `forkyard dev --hidden` returns. Returns
/// its process ID.
pub fn wait_until_running(root: &Path) -> Result<u32> {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if let Ok(bytes) = fs::read(ready_file(root))
            && let Ok(pid) = serde_json::from_slice(&bytes)
        {
            return Ok(pid);
        }
        let log = fs::read_to_string(log_file(root)).unwrap_or_default();
        let failed = log.contains("Error: ");
        if failed || Instant::now() > deadline {
            // The build being previewed is the checkout's, not this command's.
            ensure!(
                !log.contains("Unknown Forkyard arguments"),
                "This checkout's build cannot run hidden yet. Merge the latest main into it and rebuild"
            );
            bail!(
                "The hidden preview did not start{}{}",
                if log.trim().is_empty() { "" } else { ":\n" },
                log.trim()
            );
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Clears what an earlier hidden GUI left, before the next one is launched.
pub fn forget_ready(root: &Path) {
    let _ = fs::remove_file(ready_file(root));
    let _ = fs::remove_file(log_file(root));
}

/// What the hidden GUI should do next.
#[derive(Debug, PartialEq)]
pub enum Next {
    Stay,
    Quit,
    /// Someone asked for the app: quit, then `open_visible`.
    Reveal,
}

pub struct HiddenWindow {
    root: PathBuf,
    _lock: fs::File,
    last_capture: Instant,
    /// Launching must not activate the app, so it starts out inactive. Only
    /// after that does becoming active mean someone asked for it.
    seen_inactive: bool,
    /// eframe has shown the window, and it has been taken off screen again.
    off_screen: bool,
}

impl HiddenWindow {
    /// Call once the window exists and before its first frame is painted.
    pub fn claim(root: &Path) -> Result<Self> {
        // `forkyard dev` waits for the last hidden GUI to quit before it launches
        // this one; allow for the moment in which it was checking that.
        let deadline = Instant::now() + Duration::from_secs(2);
        let lock = loop {
            match lock(root) {
                Ok(lock) => break lock,
                Err(_) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(50))
                }
                Err(_) => bail!("A hidden preview of this workspace is already running"),
            }
        };
        let _ = fs::remove_file(stop_file(root));
        make_windows_invisible();
        fs::write(ready_file(root), serde_json::to_vec(&std::process::id())?)
            .context("Record the hidden preview")?;
        Ok(Self {
            root: root.to_path_buf(),
            _lock: lock,
            last_capture: Instant::now(),
            seen_inactive: false,
            off_screen: false,
        })
    }

    /// Call every tick. `capturing`: a screenshot is being taken.
    pub fn tick(&mut self, capturing: bool) -> Next {
        self.off_screen |= order_windows_out();
        self.next(capturing, app_is_active(), stop_file(&self.root).exists())
    }

    /// How long the idle app may wait for its next tick. Each one paints a
    /// frame nobody sees, so they are rare once the window is off screen.
    pub fn heartbeat(&self) -> Duration {
        Duration::from_millis(if self.off_screen { 1000 } else { 100 })
    }

    fn next(&mut self, capturing: bool, active: bool, stop: bool) -> Next {
        if capturing {
            self.last_capture = Instant::now();
        }
        if stop || self.last_capture.elapsed() > IDLE_LIMIT {
            return Next::Quit;
        }
        if !active {
            self.seen_inactive = true;
        } else if self.seen_inactive {
            self.seen_inactive = false;
            return Next::Reveal;
        }
        Next::Stay
    }
}

impl Drop for HiddenWindow {
    fn drop(&mut self) {
        let _ = fs::remove_file(ready_file(&self.root));
    }
}

/// Opens this Preview build as an ordinary, visible app. Call it once the
/// hidden GUI has saved and released its layout, so that the window shows what
/// the hidden one had open.
pub fn open_visible() -> Result<()> {
    let executable = std::env::current_exe()?;
    let bundle = executable
        .ancestors()
        .find(|path| path.extension().is_some_and(|extension| extension == "app"))
        .context("The hidden preview is not running from an app bundle")?;
    ensure!(
        Command::new("/usr/bin/open")
            .env_remove("NO_COLOR")
            .args(["-n", "-a"])
            .arg(bundle)
            .status()?
            .success(),
        "Could not open {}",
        bundle.display()
    );
    Ok(())
}

#[cfg(target_os = "macos")]
fn each_window(act: impl Fn(&objc2_app_kit::NSWindow)) {
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSApplication;

    let Some(main_thread) = MainThreadMarker::new() else {
        return;
    };
    for window in NSApplication::sharedApplication(main_thread)
        .windows()
        .iter()
    {
        act(&window);
    }
}

/// eframe shows its window once the first frame is painted. Nothing may be seen
/// of that, and nothing may land on it, until `order_windows_out` removes it.
#[cfg(target_os = "macos")]
fn make_windows_invisible() {
    each_window(|window| {
        window.setAlphaValue(0.0);
        window.setHasShadow(false);
        window.setIgnoresMouseEvents(true);
    });
}

/// Takes the window off screen, and returns whether it was on it. It is still
/// painted: macOS reports a window as hidden only after it has been seen, which
/// this one never is.
#[cfg(target_os = "macos")]
fn order_windows_out() -> bool {
    let shown = std::cell::Cell::new(false);
    each_window(|window| {
        if window.isVisible() {
            window.orderOut(None);
            shown.set(true);
        }
    });
    shown.get()
}

#[cfg(target_os = "macos")]
fn app_is_active() -> bool {
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSApplication;

    MainThreadMarker::new()
        .is_some_and(|main_thread| NSApplication::sharedApplication(main_thread).isActive())
}

#[cfg(not(target_os = "macos"))]
fn make_windows_invisible() {}

#[cfg(not(target_os = "macos"))]
fn order_windows_out() -> bool {
    false
}

#[cfg(not(target_os = "macos"))]
fn app_is_active() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(root: &Path) -> HiddenWindow {
        HiddenWindow {
            root: root.to_path_buf(),
            _lock: lock(root).unwrap(),
            last_capture: Instant::now(),
            seen_inactive: false,
            off_screen: false,
        }
    }

    #[test]
    fn a_hidden_gui_is_revealed_only_by_being_activated_after_launch() {
        let dir = tempfile::tempdir().unwrap();
        let mut hidden = window(dir.path());
        // Active from the start is the launch, not a request.
        assert_eq!(hidden.next(false, true, false), Next::Stay);
        assert_eq!(hidden.next(false, false, false), Next::Stay);
        assert_eq!(hidden.next(false, true, false), Next::Reveal);
        // One request reveals once.
        assert_eq!(hidden.next(false, true, false), Next::Stay);
    }

    #[test]
    fn a_hidden_gui_quits_when_asked_or_when_left_without_screenshots() {
        let dir = tempfile::tempdir().unwrap();
        let mut hidden = window(dir.path());
        assert_eq!(hidden.next(false, false, true), Next::Quit);
        assert_eq!(hidden.next(false, false, false), Next::Stay);
        let long_ago = Instant::now() - IDLE_LIMIT - Duration::from_secs(1);
        hidden.last_capture = long_ago;
        assert_eq!(hidden.next(false, false, false), Next::Quit);
        hidden.last_capture = long_ago;
        assert_eq!(hidden.next(true, false, false), Next::Stay);
    }

    #[test]
    fn stopping_waits_for_the_running_gui_and_leaves_no_request_behind() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        assert!(!stop(&root.join("missing")).unwrap());
        assert!(!root.join("missing").exists());
        assert!(!stop(&root).unwrap());

        let hidden = window(&root);
        let gui = std::thread::spawn(move || {
            let mut hidden = hidden;
            while hidden.next(false, false, stop_file(&hidden.root).exists()) != Next::Quit {
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        assert!(stop(&root).unwrap());
        gui.join().unwrap();
        assert!(!stop_file(&root).exists());
        assert!(!stop(&root).unwrap());
    }

    #[test]
    fn launching_waits_for_the_gui_and_reports_why_it_did_not_start() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(ready_file(dir.path()), "41").unwrap();
        assert_eq!(wait_until_running(dir.path()).unwrap(), 41);
        forget_ready(dir.path());
        fs::write(log_file(dir.path()), "Error: Backend exited\n").unwrap();
        let error = wait_until_running(dir.path()).unwrap_err().to_string();
        assert!(error.contains("did not start:\nError: Backend exited"));
        // A checkout from before hidden previews rejects the launch argument.
        fs::write(
            log_file(dir.path()),
            "Error: Unknown Forkyard arguments. Use --help\n",
        )
        .unwrap();
        let error = wait_until_running(dir.path()).unwrap_err().to_string();
        assert!(error.contains("Merge the latest main"), "{error}");
    }
}
