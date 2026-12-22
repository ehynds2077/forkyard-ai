//! A controller with a session host of its own, for tests.
use crate::controller::Controller;
use anyhow::Result;
use forkyard_core::{Store, Workspace};
use forkyard_protocol::{host::Client, service::ServiceControl};
use forkyard_session_host::HostThread;
use std::{
    ops::{Deref, DerefMut},
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

/// Dropping it also stops the host and everything the host runs, as quitting
/// Forkyard does. A workspace folder can only have one at a time.
pub(crate) struct TestController {
    controller: Controller,
    _host: HostThread,
}

impl TestController {
    pub fn new(store: Store, workspace: Workspace, root: &Path) -> Result<Self> {
        let host = start_host(root)?;
        Ok(Self {
            controller: Controller::new(
                store,
                workspace,
                root.into(),
                Client::read(root)?,
                Arc::new(|| {}),
            )?,
            _host: host,
        })
    }
}

/// Other tests start programs from this same process, and each one briefly holds
/// a copy of every open lock. So the lock of a host that just ended can outlive
/// it for a moment.
fn start_host(root: &Path) -> Result<HostThread> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match HostThread::start(root, ServiceControl::default()) {
            Err(_) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(5)),
            result => return result,
        }
    }
}

impl Deref for TestController {
    type Target = Controller;
    fn deref(&self) -> &Controller {
        &self.controller
    }
}

impl DerefMut for TestController {
    fn deref_mut(&mut self) -> &mut Controller {
        &mut self.controller
    }
}
