//! Private, per-session Codex endpoints. TCP is loopback-only and authenticated;
//! this is a local transport, not Forkyard's future cross-machine control API.
use std::{
    io::{Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    time::Duration,
};

use anyhow::{Context, Result, bail};
use forkyard_agents::LaunchPlan;
use sha2::{Digest, Sha256};
use tungstenite::{WebSocket, client::IntoClientRequest, protocol::WebSocketConfig};

const TOKEN_ENV: &str = "FORKYARD_CODEX_REMOTE_TOKEN";

pub(crate) trait LocalStream: Read + Write + Send + Sync {
    fn read_timeout(&self, timeout: Duration) -> std::io::Result<()>;
}
impl LocalStream for TcpStream {
    fn read_timeout(&self, timeout: Duration) -> std::io::Result<()> {
        self.set_read_timeout(Some(timeout))
    }
}
#[cfg(unix)]
impl LocalStream for std::os::unix::net::UnixStream {
    fn read_timeout(&self, timeout: Duration) -> std::io::Result<()> {
        self.set_read_timeout(Some(timeout))
    }
}
pub(crate) type LocalSocket = WebSocket<Box<dyn LocalStream>>;

pub(crate) enum LocalEndpoint {
    #[cfg(unix)]
    Unix(tempfile::TempDir),
    WebSocket {
        address: SocketAddr,
        token: String,
    },
}

impl LocalEndpoint {
    pub fn new() -> Result<Self> {
        match std::env::var("FORKYARD_CODEX_TRANSPORT").as_deref() {
            Ok("websocket") => Self::websocket(),
            #[cfg(unix)]
            Ok("unix") | Err(_) => Ok(Self::Unix(
                // Keep below the Unix socket path limit, including on macOS.
                tempfile::Builder::new()
                    .prefix("forkyard-codex-")
                    .tempdir_in("/tmp")?,
            )),
            #[cfg(not(unix))]
            Err(_) => Self::websocket(),
            Ok(value) => bail!("Unsupported FORKYARD_CODEX_TRANSPORT: {value}"),
        }
    }

    fn websocket() -> Result<Self> {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
        let address = listener.local_addr()?;
        // Codex cannot inherit the listener. If the port is taken after this is
        // dropped, its bind fails. The app-server requires a fresh capability
        // from both Forkyard and the terminal; it never accepts unauthenticated
        // clients just because they are on loopback.
        Ok(Self::WebSocket {
            address,
            token: format!(
                "{}{}",
                uuid::Uuid::new_v4().simple(),
                uuid::Uuid::new_v4().simple()
            ),
        })
    }

    fn url(&self) -> String {
        match self {
            #[cfg(unix)]
            Self::Unix(directory) => {
                format!("unix://{}", directory.path().join("server.sock").display())
            }
            Self::WebSocket { address, .. } => format!("ws://{address}"),
        }
    }

    pub fn configure(&self, server: &mut LaunchPlan, terminal: &mut LaunchPlan) {
        server
            .args
            .extend(["app-server".into(), "--listen".into(), self.url().into()]);
        // The TUI checks for updates independently of the app-server. Keep
        // session startup uninterrupted; updates are handled separately.
        terminal.args = vec![
            "-c".into(),
            "check_for_update_on_startup=false".into(),
            "--remote".into(),
            self.url().into(),
        ];
        if let Some(token) = self.token() {
            server.args.extend([
                "--ws-auth".into(),
                "capability-token".into(),
                "--ws-token-sha256".into(),
                format!("{:x}", Sha256::digest(token.as_bytes())).into(),
            ]);
            terminal
                .args
                .extend(["--remote-auth-token-env".into(), TOKEN_ENV.into()]);
            terminal.env.insert(TOKEN_ENV.into(), token.into());
        }
    }

    fn token(&self) -> Option<&str> {
        match self {
            #[cfg(unix)]
            Self::Unix(_) => None,
            Self::WebSocket { token, .. } => Some(token),
        }
    }

    pub fn connect_stream(&self) -> std::io::Result<Box<dyn LocalStream>> {
        let timeout = Some(Duration::from_secs(5));
        match self {
            #[cfg(unix)]
            Self::Unix(directory) => {
                let stream =
                    std::os::unix::net::UnixStream::connect(directory.path().join("server.sock"))?;
                stream.set_read_timeout(timeout)?;
                stream.set_write_timeout(timeout)?;
                Ok(Box::new(stream))
            }
            Self::WebSocket { address, .. } => {
                let stream = TcpStream::connect_timeout(address, Duration::from_millis(200))?;
                stream.set_read_timeout(timeout)?;
                stream.set_write_timeout(timeout)?;
                stream.set_nodelay(true)?;
                Ok(Box::new(stream))
            }
        }
    }

    pub fn handshake(&self, stream: Box<dyn LocalStream>) -> Result<LocalSocket> {
        let mut request = match self {
            #[cfg(unix)]
            Self::Unix(_) => "ws://localhost/".into_client_request()?,
            Self::WebSocket { .. } => self.url().into_client_request()?,
        };
        if let Some(token) = self.token() {
            request
                .headers_mut()
                .insert("Authorization", format!("Bearer {token}").parse()?);
        }
        // Codex answers a resume with the whole conversation in one message,
        // and a long one is larger than the 16 MiB a frame may be by default.
        // The limits guard against strangers; this peer is the app-server the
        // session started itself.
        let unlimited = WebSocketConfig::default()
            .max_message_size(None)
            .max_frame_size(None);
        let (socket, _) = tungstenite::client::client_with_config(request, stream, Some(unlimited))
            .context("Connect to the private Codex app-server")?;
        socket.get_ref().read_timeout(Duration::from_millis(5))?;
        Ok(socket)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tungstenite::{
        Message,
        handshake::server::{Request, Response},
    };

    #[test]
    fn fresh_and_resumed_terminals_skip_updates_without_server_overrides() {
        let mut endpoints = vec![LocalEndpoint::websocket().unwrap()];
        #[cfg(unix)]
        endpoints.push(LocalEndpoint::Unix(tempfile::tempdir().unwrap()));
        for endpoint in endpoints {
            for resume in [false, true] {
                let mut server = forkyard_agents::terminal_plan(
                    forkyard_core::Provider::Codex,
                    std::path::Path::new("."),
                    "",
                );
                server.args = vec!["-c".into(), "developer_instructions=\"worker\"".into()];
                let mut terminal = server.clone();
                endpoint.configure(&mut server, &mut terminal);
                if resume {
                    terminal
                        .args
                        .extend(["resume".into(), "existing-thread".into()]);
                }
                terminal
                    .args
                    .extend(["--".into(), "Continue working".into()]);
                assert_eq!(terminal.args[0], "-c");
                assert_eq!(terminal.args[1], "check_for_update_on_startup=false");
                assert_eq!(terminal.args[2], "--remote");
                assert_eq!(terminal.args[3], endpoint.url().as_str());
                assert!(
                    !terminal
                        .args
                        .iter()
                        .any(|arg| arg == "developer_instructions=\"worker\"")
                );
                assert_eq!(server.args[1], "developer_instructions=\"worker\"");
                assert_eq!(server.args[2], "app-server");
                assert_eq!(terminal.args.last().unwrap(), "Continue working");
            }
        }
    }

    #[test]
    #[allow(clippy::result_large_err)] // tungstenite fixes this callback's error type.
    fn loopback_transport_authenticates_and_exchanges_messages() {
        let endpoint = LocalEndpoint::websocket().unwrap();
        let address = match &endpoint {
            LocalEndpoint::WebSocket { address, .. } => address,
            #[cfg(unix)]
            _ => panic!("TCP endpoint"),
        };
        assert!(address.ip().is_loopback());
        let token = endpoint.token().unwrap().to_owned();
        let listener = TcpListener::bind(address).unwrap();
        let peer = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut socket =
                tungstenite::accept_hdr(stream, |request: &Request, response: Response| {
                    assert_eq!(
                        request.headers()["Authorization"],
                        format!("Bearer {token}")
                    );
                    Ok(response)
                })
                .unwrap();
            assert_eq!(socket.read().unwrap().into_text().unwrap(), "initialize");
            socket.send(Message::Text("ready".into())).unwrap();
        });
        let mut socket = endpoint
            .handshake(endpoint.connect_stream().unwrap())
            .unwrap();
        socket
            .get_ref()
            .read_timeout(Duration::from_secs(5))
            .unwrap();
        socket.send(Message::Text("initialize".into())).unwrap();
        assert_eq!(socket.read().unwrap().into_text().unwrap(), "ready");
        peer.join().unwrap();
    }

    /// A long conversation comes back from a resume as one message of tens
    /// of megabytes.
    #[test]
    fn a_message_larger_than_the_default_frame_limit_is_read() {
        const LENGTH: usize = 20 << 20;
        let endpoint = LocalEndpoint::websocket().unwrap();
        let LocalEndpoint::WebSocket { address, .. } = &endpoint else {
            panic!("TCP endpoint")
        };
        let listener = TcpListener::bind(address).unwrap();
        let peer = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut socket = tungstenite::accept(stream).unwrap();
            socket
                .send(Message::Text("x".repeat(LENGTH).into()))
                .unwrap();
            // Holds the connection open until the other side has read it all.
            let _ = socket.read();
        });
        let mut socket = endpoint
            .handshake(endpoint.connect_stream().unwrap())
            .unwrap();
        socket
            .get_ref()
            .read_timeout(Duration::from_secs(30))
            .unwrap();
        assert_eq!(socket.read().unwrap().into_text().unwrap().len(), LENGTH);
        drop(socket);
        peer.join().unwrap();
    }

    #[test]
    fn capability_is_unique_and_only_passed_to_terminal_environment() {
        let endpoint = LocalEndpoint::websocket().unwrap();
        let other = LocalEndpoint::websocket().unwrap();
        let token = endpoint.token().unwrap();
        let other_token = other.token().unwrap();
        assert_ne!(token, other_token);
        let mut server = forkyard_agents::shell_plan(std::path::Path::new("."));
        let mut terminal = server.clone();
        endpoint.configure(&mut server, &mut terminal);
        assert_eq!(
            terminal.env.get(std::ffi::OsStr::new(TOKEN_ENV)).unwrap(),
            token
        );
        assert!(
            !server
                .args
                .iter()
                .chain(&terminal.args)
                .any(|a| a.to_string_lossy().contains(token))
        );
        assert!(
            server
                .args
                .iter()
                .any(|a| a == format!("{:x}", Sha256::digest(token.as_bytes())).as_str())
        );
    }
}
