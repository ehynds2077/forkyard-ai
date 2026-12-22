use super::*;
use crate::wire::{read_frame, write_frame};
use anyhow::{Context, Result, ensure};
use serde::de::DeserializeOwned;
use std::{
    fs,
    io::Write,
    net::TcpStream,
    path::Path,
    time::{Duration, Instant},
};
use uuid::Uuid;

#[derive(Clone)]
pub struct Client {
    pub endpoint: Endpoint,
    pub backend: Uuid,
}
impl Client {
    pub fn read(root: &Path) -> Result<Self> {
        let endpoint: Endpoint =
            serde_json::from_slice(&fs::read(root.join("session-host/endpoint.json"))?)?;
        ensure!(
            endpoint.address.ip().is_loopback(),
            "Session host must be local"
        );
        Ok(Self {
            endpoint,
            backend: Uuid::new_v4(),
        })
    }
    pub fn instance(&self) -> Uuid {
        self.endpoint.instance
    }
    pub fn pid(&self) -> u32 {
        self.endpoint.pid
    }
    /// The content hash naming the pinned build this host runs, comparable
    /// with [`crate::launch::session_host_build`].
    pub fn build(&self) -> Option<String> {
        let mut components = self.endpoint.helper.components();
        components.find(|c| c.as_os_str() == "builds")?;
        Some(components.next()?.as_os_str().to_str()?.to_owned())
    }
    pub fn attach(&self) -> Result<()> {
        self.call(Command::Attach)
    }
    pub fn shutdown(&self) -> Result<()> {
        self.call(Command::Shutdown)
    }
    pub fn probe(&self) -> Result<()> {
        self.call(Command::Ping)
    }
    pub fn publish_status(&self, status: crate::service::Status) -> Result<()> {
        self.call(Command::Status(status))
    }
    pub fn call<T: DeserializeOwned>(&self, command: Command) -> Result<T> {
        ensure!(
            self.endpoint.protocol == VERSION,
            "The running session host uses an incompatible protocol. It has been left running; stop sessions explicitly before upgrading it"
        );
        let mut stream = TcpStream::connect_timeout(&self.endpoint.address, Duration::from_secs(1))
            .context("Session host is unavailable; live state has not been replaced")?;
        stream.set_nodelay(true)?;
        stream.set_read_timeout(Some(Duration::from_secs(5)))?;
        stream.set_write_timeout(Some(Duration::from_secs(5)))?;
        write_frame(
            &mut stream,
            &Request {
                protocol: VERSION,
                instance: self.endpoint.instance,
                token: self.endpoint.token.clone(),
                backend: self.backend,
                id: Uuid::new_v4(),
                command,
            },
        )?;
        // Keep the host's wire format, but avoid building and then dismantling
        // a JSON Value tree for every terminal cell on each refresh.
        let reply: Result<T, String> = read_frame(&mut stream)?;
        reply.map_err(anyhow::Error::msg)
    }
}

pub fn ensure_running(root: &Path, executable: &Path) -> Result<Client> {
    fs::create_dir_all(root)?;
    let _startup = forkyard_core::Store::new(root.join("session-host-startup.json"))
        .acquire_lock()
        .context("Another backend is starting the session host")?;
    if let Ok(client) = Client::read(root)
        && TcpStream::connect_timeout(&client.endpoint.address, Duration::from_millis(300)).is_ok()
    {
        client.probe()?;
        return Ok(client);
    }
    // A live but temporarily unreachable host must never be replaced.
    drop(
        forkyard_core::Store::new(root.join("session-host/owner.json"))
            .acquire_lock()
            .context("Session host still owns the runtime; it has not been replaced")?,
    );
    let executable = crate::launch::pin_executable(root, executable, "session-host")?;
    let directory = root.join("session-host");
    fs::create_dir_all(&directory)?;
    let log = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(directory.join("service.log"))?;
    let mut child = crate::launch::service_command(&executable)
        .arg("--session-host")
        .arg(root)
        .stdout(log.try_clone()?)
        .stderr(log)
        .spawn()
        .context("Start persistent session host")?;
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        if let Some(status) = child.try_wait()? {
            anyhow::bail!(
                "Session host exited ({status}); see {}",
                directory.join("service.log").display()
            );
        }
        if let Ok(client) = Client::read(root)
            && client.pid() == child.id()
            && client.probe().is_ok()
        {
            return Ok(client);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    anyhow::bail!(
        "Session host is still starting; see {}",
        directory.join("service.log").display()
    )
}

pub fn save_endpoint(root: &Path, endpoint: &Endpoint) -> Result<()> {
    let directory = root.join("session-host");
    fs::create_dir_all(&directory)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&directory, fs::Permissions::from_mode(0o700))?;
    }
    let mut file = tempfile::NamedTempFile::new_in(&directory)?;
    serde_json::to_writer(&mut file, endpoint)?;
    file.flush()?;
    file.as_file().sync_all()?;
    file.persist(directory.join("endpoint.json"))?;
    Ok(())
}
