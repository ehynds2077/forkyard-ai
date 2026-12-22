use crate::Host;
use anyhow::Result;
use forkyard_protocol::service::ServiceControl;
use std::{path::Path, sync::atomic::Ordering, thread::JoinHandle};

/// A host on a thread of its own, so the process can also show its menu bar
/// item. Tests use it as a host that ends with them.
pub struct HostThread {
    control: ServiceControl,
    worker: Option<JoinHandle<Result<()>>>,
}

impl HostThread {
    /// `control` stops when the host does.
    pub fn start(root: &Path, control: ServiceControl) -> Result<Self> {
        let host = Host::bind(root)?;
        let running = control.clone();
        let worker = std::thread::spawn(move || {
            let result = host.run(running.clone());
            running.stop.store(true, Ordering::Release);
            result
        });
        Ok(Self {
            control,
            worker: Some(worker),
        })
    }

    /// Stops every agent and terminal, then waits for the host to finish.
    pub fn stop(mut self) -> Result<()> {
        self.finish()
    }

    fn finish(&mut self) -> Result<()> {
        self.control.stop.store(true, Ordering::Release);
        let Some(worker) = self.worker.take() else {
            return Ok(());
        };
        worker
            .join()
            .map_err(|_| anyhow::anyhow!("Session host thread failed"))?
    }
}

impl Drop for HostThread {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}
