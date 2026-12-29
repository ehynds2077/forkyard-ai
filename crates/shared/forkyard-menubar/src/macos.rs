use anyhow::{Context, Result};
use forkyard_protocol::service::ServiceControl;
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, rc::Retained, sel,
};
use objc2_app_kit::{
    NSAlert, NSApplication, NSApplicationActivationPolicy, NSEventMask, NSMenu, NSMenuItem,
    NSStatusBar,
};
use objc2_foundation::{NSDate, NSDefaultRunLoopMode, NSObject, NSObjectProtocol, NSString};
use std::{path::PathBuf, sync::atomic::Ordering};

struct Actions {
    control: ServiceControl,
    executable: PathBuf,
    root: PathBuf,
}
define_class!(
    // SAFETY: NSObject has no extra subclass requirements. Instances and callbacks
    // remain on the AppKit main thread and are retained for the menu's lifetime.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[ivars = Actions]
    struct Target;
    unsafe impl NSObjectProtocol for Target {}
    impl Target {
        #[unsafe(method(openForkyard:))]
        fn open_forkyard(&self, _: &NSObject) {
            if let Err(error) = open_viewer(self.ivars()) {
                eprintln!("Open Forkyard: {error}");
            }
        }
        #[unsafe(method(stopBackend:))]
        fn stop_backend(&self, _: &NSObject) {
            let mtm=self.mtm();
            let alert=NSAlert::new(mtm);
            alert.setMessageText(&NSString::from_str("Stop Forkyard and all running sessions?"));
            alert.setInformativeText(&NSString::from_str("Agents and terminals will stop. You can close the Forkyard window instead to leave work running."));
            alert.addButtonWithTitle(&NSString::from_str("Keep running"));
            alert.addButtonWithTitle(&NSString::from_str("Stop all sessions"));
            if alert.runModal()==1001 {self.ivars().control.stop.store(true,Ordering::Release);}
        }
    }
);
fn open_viewer(state: &Actions) -> Result<()> {
    let executable: PathBuf = std::fs::read(state.root.join("backend/viewer.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_else(|| state.executable.clone());
    // A GUI can be reopened while its workspace backend is being updated.
    forkyard_protocol::backend::connection::ensure_running(&state.root, &executable, "Forkyard")?;
    let mut command = if let Some(bundle) = executable
        .ancestors()
        .find(|path| path.extension().is_some_and(|extension| extension == "app"))
    {
        let mut command = std::process::Command::new("/usr/bin/open");
        command.arg("-a").arg(bundle).arg("--args");
        command
    } else {
        std::process::Command::new(&executable)
    };
    // Launch Services does not inherit arbitrary environment from `open`.
    // Pass the workspace as an argument, including for custom data directories.
    command.arg("--connect").arg(&state.root).spawn()?;
    Ok(())
}
fn item(mtm: MainThreadMarker, title: &str) -> Retained<NSMenuItem> {
    let item = NSMenuItem::new(mtm);
    item.setTitle(&NSString::from_str(title));
    item
}
fn accessory_application() -> Result<Retained<NSApplication>> {
    let mtm = MainThreadMarker::new().context("AppKit must start on the main thread")?;
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    app.finishLaunching();
    Ok(app)
}

fn next_event(app: &NSApplication) {
    let date = NSDate::dateWithTimeIntervalSinceNow(0.25);
    // SAFETY: Foundation's run-loop mode is a process-lifetime constant.
    if let Some(event) = app.nextEventMatchingMask_untilDate_inMode_dequeue(
        NSEventMask::Any,
        Some(&date),
        unsafe { NSDefaultRunLoopMode },
        true,
    ) {
        app.sendEvent(&event);
    }
}

/// taskpolicy launches the executable directly. Register its application
/// with macOS so Activity Monitor can show the bundle icon. Keep AppKit
/// responsive without coupling controller polling to the event loop.
pub fn run_backend(run: impl FnOnce() -> Result<()> + Send + 'static) -> Result<()> {
    let app = accessory_application()?;
    let backend = std::thread::Builder::new()
        .name("forkyard-backend".into())
        .spawn(run)?;
    while !backend.is_finished() {
        objc2::rc::autoreleasepool(|_| next_event(&app));
    }
    backend
        .join()
        .map_err(|_| anyhow::anyhow!("Backend thread failed"))?
}

pub fn run(control: ServiceControl, name: &str, executable: PathBuf, root: PathBuf) -> Result<()> {
    let app = accessory_application()?;
    let mtm = app.mtm();
    // SAFETY: init is NSObject's initializer and the allocated target has its
    // required Rust ivars initialized before it can receive any callbacks.
    let allocated = Target::alloc(mtm).set_ivars(Actions {
        control: control.clone(),
        executable,
        root,
    });
    let target: Retained<Target> = unsafe { msg_send![super(allocated), init] };
    let bar = NSStatusBar::systemStatusBar();
    let status = bar.statusItemWithLength(-1.0);
    let menu = NSMenu::new(mtm);
    menu.setAutoenablesItems(false);
    let title = item(mtm, name);
    title.setEnabled(false);
    menu.addItem(&title);
    let running = item(mtm, "Starting session host…");
    running.setEnabled(false);
    menu.addItem(&running);
    let activity = item(mtm, "");
    activity.setEnabled(false);
    menu.addItem(&activity);
    menu.addItem(&NSMenuItem::separatorItem(mtm));
    let open = item(mtm, &format!("Open {name}"));
    let stop = item(mtm, "Stop Forkyard and all sessions…");
    // SAFETY: selectors match Target's one-object-argument callbacks above. Target
    // is retained until after status/menu teardown, so unretained action targets live.
    unsafe {
        open.setTarget(Some(&target));
        open.setAction(Some(sel!(openForkyard:)));
        stop.setTarget(Some(&target));
        stop.setAction(Some(sel!(stopBackend:)));
    }
    menu.addItem(&open);
    menu.addItem(&stop);
    status.setMenu(Some(&menu));
    let label = if name.contains("Preview") {
        "Forkyard P"
    } else {
        "Forkyard"
    };
    while !control.stop.load(Ordering::Acquire) {
        objc2::rc::autoreleasepool(|_| {
            if let Ok(value) = control.status.lock() {
                if let Some(button) = status.button(mtm) {
                    button.setTitle(&NSString::from_str(&format!("{label} {}", value.running)));
                    button.setToolTip(Some(&NSString::from_str(&format!(
                        "{} working · {} waiting for you",
                        value.working, value.attention
                    ))));
                }
                running.setTitle(&NSString::from_str(&format!(
                    "{} sessions connected · {} viewers",
                    value.running, value.clients
                )));
                activity.setTitle(&NSString::from_str(&value.error.clone().unwrap_or_else(
                    || {
                        format!(
                            "{} working · {} waiting for you",
                            value.working, value.attention
                        )
                    },
                )));
            }
            next_event(&app);
        });
    }
    status.setMenu(None);
    bar.removeStatusItem(&status);
    Ok(())
}
