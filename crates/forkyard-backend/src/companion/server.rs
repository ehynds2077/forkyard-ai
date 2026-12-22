//! Opt-in user control transport. Keep the provider/MCP capability server local
//! and separate: a paired phone has user authority, never an agent identity.
use super::{
    lan::{Advertisement, LanIdentity},
    pairing::{Pairing, hex, unhex},
};
use anyhow::{Context, Result, ensure};
use forkyard_protocol::{Wake, backend::PairingStatus};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs::OpenOptions,
    io::{Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use tungstenite::{
    Message,
    handshake::server::{Request, Response},
    protocol::WebSocketConfig,
};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompanionConfig {
    pub port: u16,
    pub token: String,
    #[serde(default)]
    pub lan_port: Option<u16>,
    #[serde(default)]
    pub name: Option<String>,
}
impl CompanionConfig {
    pub fn create(directory: &Path) -> Result<()> {
        std::fs::create_dir_all(directory)?;
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options
            .open(directory.join("companion.json"))
            .context("Companion is already configured, or its configuration cannot be created")?;
        let config = Self {
            port: 47321,
            lan_port: None,
            name: None,
            token: format!(
                "{}{}",
                uuid::Uuid::new_v4().simple(),
                uuid::Uuid::new_v4().simple()
            ),
        };
        file.write_all(&serde_json::to_vec_pretty(&config)?)?;
        file.sync_all()?;
        Ok(())
    }
    pub fn enable_lan(directory: &Path, name: &str) -> Result<()> {
        if !directory.join("companion.json").try_exists()? {
            Self::create(directory)?;
        }
        let mut config: Self =
            serde_json::from_slice(&std::fs::read(directory.join("companion.json"))?)?;
        LanIdentity::load_or_create(directory)?;
        config.lan_port = Some(config.lan_port.unwrap_or(47322));
        ensure!(!name.trim().is_empty(), "Enter a name for this computer");
        config.name = Some(name.trim().into());
        let mut file = tempfile::NamedTempFile::new_in(directory)?;
        file.write_all(&serde_json::to_vec_pretty(&config)?)?;
        file.as_file().sync_all()?;
        file.persist(directory.join("companion.json"))?;
        Ok(())
    }
    pub fn pairing_code(directory: &Path) -> Result<String> {
        let config: Self =
            serde_json::from_slice(&std::fs::read(directory.join("companion.json"))?)?;
        ensure!(config.lan_port.is_some(), "Enable local discovery first");
        Ok(LanIdentity::load(directory)?.pairing_code(&config.token))
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompanionRequest {
    pub id: uuid::Uuid,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}
pub struct CompanionCall {
    pub request: CompanionRequest,
    pub deadline: Instant,
    pub reply: mpsc::SyncSender<std::result::Result<Value, String>>,
}
pub struct CompanionServer {
    pub address: SocketAddr,
    pub calls: mpsc::Receiver<CompanionCall>,
    stopped: Arc<AtomicBool>,
    pub lan_address: Option<SocketAddr>,
    _advertisement: Option<Advertisement>,
    pairing: Arc<Pairing>,
    sender: mpsc::SyncSender<CompanionCall>,
    wake: Wake,
    active: Arc<AtomicUsize>,
}
impl CompanionServer {
    pub fn begin_pairing(&self) -> Result<()> {
        ensure!(self.lan_address.is_some(), "Enable local discovery first");
        self.pairing.open()
    }
    pub fn cancel_pairing(&self) {
        self.pairing.cancel();
    }
    pub fn pairing_status(&self) -> PairingStatus {
        self.pairing.status()
    }

    pub fn from_directory(directory: &Path, wake: Wake) -> Result<Option<Self>> {
        let bytes = match std::fs::read(directory.join("companion.json")) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let config: CompanionConfig = serde_json::from_slice(&bytes)?;
        let identity = config
            .lan_port
            .map(|_| LanIdentity::load(directory))
            .transpose()?;
        Self::start_with_identity(config, wake, identity).map(Some)
    }
    pub fn enable_lan(&mut self, directory: &Path) -> Result<()> {
        if self.lan_address.is_some() {
            return Ok(());
        }
        let config: CompanionConfig =
            serde_json::from_slice(&std::fs::read(directory.join("companion.json"))?)?;
        ensure!(
            config.token == self.pairing.token,
            "Pairing changed. Restart Forkyard to use the new token"
        );
        let port = config.lan_port.context("Local discovery is not enabled")?;
        let identity = LanIdentity::load(directory)?;
        let listener = TcpListener::bind((std::net::Ipv4Addr::UNSPECIFIED, port))?;
        let address = listener.local_addr()?;
        let tls = identity.server_config()?;
        let advertisement = Advertisement::register(
            &identity,
            config.name.as_deref().unwrap_or("Forkyard"),
            address.port(),
        )?;
        accept_connections(
            listener,
            self.pairing.clone(),
            Some((tls, identity.fingerprint())),
            self.sender.clone(),
            self.wake.clone(),
            self.stopped.clone(),
            self.active.clone(),
        );
        self.lan_address = Some(address);
        self._advertisement = Some(advertisement);
        Ok(())
    }
    pub fn start(config: CompanionConfig, wake: Wake) -> Result<Self> {
        ensure!(
            config.lan_port.is_none(),
            "LAN mode needs a persisted companion identity"
        );
        Self::start_with_identity(config, wake, None)
    }
    fn start_with_identity(
        config: CompanionConfig,
        wake: Wake,
        identity: Option<LanIdentity>,
    ) -> Result<Self> {
        ensure!(
            config.token.len() == 64 && config.token.bytes().all(|b| b.is_ascii_hexdigit()),
            "Invalid companion pairing token"
        );
        // Preserve the loopback-only Tailscale endpoint. LAN is a separate,
        // explicitly enabled TLS listener; cleartext never binds to the LAN.
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, config.port))?;
        let address = listener.local_addr()?;
        let lan = if let (Some(port), Some(identity)) = (config.lan_port, identity) {
            let listener = TcpListener::bind((std::net::Ipv4Addr::UNSPECIFIED, port))?;
            let address = listener.local_addr()?;
            let tls = identity.server_config()?;
            let advertisement = Advertisement::register(
                &identity,
                config.name.as_deref().unwrap_or("Forkyard"),
                address.port(),
            )?;
            Some((
                listener,
                address,
                tls,
                advertisement,
                identity.fingerprint(),
            ))
        } else {
            None
        };
        let stopped = Arc::new(AtomicBool::new(false));
        let (sender, calls) = mpsc::sync_channel(8);
        let active = Arc::new(AtomicUsize::new(0));
        let pairing = Arc::new(Pairing::new(config.token));
        accept_connections(
            listener,
            pairing.clone(),
            None,
            sender.clone(),
            wake.clone(),
            stopped.clone(),
            active.clone(),
        );
        let (lan_address, advertisement) =
            if let Some((listener, address, tls, advertisement, pin)) = lan {
                accept_connections(
                    listener,
                    pairing.clone(),
                    Some((tls, pin)),
                    sender.clone(),
                    wake.clone(),
                    stopped.clone(),
                    active.clone(),
                );
                (Some(address), Some(advertisement))
            } else {
                (None, None)
            };
        Ok(Self {
            address,
            calls,
            stopped,
            lan_address,
            _advertisement: advertisement,
            pairing,
            sender,
            wake,
            active,
        })
    }
}
impl Drop for CompanionServer {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Release);
        let _ = TcpStream::connect_timeout(&self.address, Duration::from_millis(100));
        if let Some(address) = self.lan_address {
            let _ = TcpStream::connect_timeout(
                &SocketAddr::from(([127, 0, 0, 1], address.port())),
                Duration::from_millis(100),
            );
        }
    }
}
fn accept_connections(
    listener: TcpListener,
    pairing: Arc<Pairing>,
    tls: Option<(Arc<rustls::ServerConfig>, [u8; 32])>,
    sender: mpsc::SyncSender<CompanionCall>,
    wake: Wake,
    stopped: Arc<AtomicBool>,
    active: Arc<AtomicUsize>,
) {
    std::thread::spawn(move || {
        for connection in listener.incoming() {
            if stopped.load(Ordering::Acquire) {
                break;
            }
            let Ok(stream) = connection else {
                break;
            };
            if active
                .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                    (n < 8).then_some(n + 1)
                })
                .is_err()
            {
                continue;
            }
            let (pairing, sender, wake, stopped, active, tls) = (
                pairing.clone(),
                sender.clone(),
                wake.clone(),
                stopped.clone(),
                active.clone(),
                tls.clone(),
            );
            std::thread::spawn(move || {
                let result = (|| -> Result<()> {
                    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
                    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
                    let pin = tls.as_ref().map(|(_, pin)| *pin);
                    let stream = if let Some((config, _)) = tls {
                        let connection = rustls::ServerConnection::new(config)?;
                        Socket::Tls(Box::new(rustls::StreamOwned::new(connection, stream)))
                    } else {
                        Socket::Plain(stream)
                    };
                    serve(stream, &pairing, pin, &sender, &wake, &stopped)
                })();
                let _ = result; // Do not log tokens or unauthenticated request data.
                active.fetch_sub(1, Ordering::AcqRel);
            });
        }
    });
}
enum Socket {
    Plain(TcpStream),
    Tls(Box<rustls::StreamOwned<rustls::ServerConnection, TcpStream>>),
}
impl Socket {
    fn tcp(&self) -> &TcpStream {
        match self {
            Self::Plain(s) => s,
            Self::Tls(s) => &s.sock,
        }
    }
}
impl Read for Socket {
    fn read(&mut self, bytes: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Self::Plain(s) => s.read(bytes),
            Self::Tls(s) => s.read(bytes),
        }
    }
}
impl Write for Socket {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        match self {
            Self::Plain(s) => s.write(bytes),
            Self::Tls(s) => s.write(bytes),
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Self::Plain(s) => s.flush(),
            Self::Tls(s) => s.flush(),
        }
    }
}

#[allow(clippy::result_large_err)] // tungstenite's handshake callback requires this error type.
fn serve(
    stream: Socket,
    pairing: &Pairing,
    pin: Option<[u8; 32]>,
    sender: &mpsc::SyncSender<CompanionCall>,
    wake: &Wake,
    stopped: &AtomicBool,
) -> Result<()> {
    let expected = format!("Bearer {}", pairing.token);
    let pairing_request = Arc::new(AtomicBool::new(false));
    let pairing_route = pairing_request.clone();
    let mut socket = tungstenite::accept_hdr_with_config(
        stream,
        move |request: &Request, response: Response| {
            // Native clients only. Never accept browser Origin headers or URL tokens.
            let native =
                request.uri().query().is_none() && !request.headers().contains_key("Origin");
            let is_pairing = native
                && pin.is_some()
                && request.uri().path() == "/v1/pair"
                && !request.headers().contains_key("Authorization");
            pairing_route.store(is_pairing, Ordering::Relaxed);
            let authorized = native
                && request.uri().path() == "/v1/companion"
                && request
                    .headers()
                    .get("Authorization")
                    .and_then(|v| v.to_str().ok())
                    .is_some_and(|v| constant_time_equal(v.as_bytes(), expected.as_bytes()));
            if authorized || is_pairing {
                Ok(response)
            } else {
                Err(tungstenite::http::Response::builder()
                    .status(401)
                    .body(Some("Unauthorized".into()))
                    .expect("valid response"))
            }
        },
        Some(
            WebSocketConfig::default()
                .max_message_size(Some(128 * 1024))
                .max_frame_size(Some(128 * 1024)),
        ),
    )?;
    if pairing_request.load(Ordering::Relaxed) {
        let result = serve_pairing(
            &mut socket,
            pairing,
            &pin.context("Pairing requires TLS")?,
            stopped,
        );
        if let Err(error) = result {
            let _ = socket.send(Message::Text(
                json!({"error": error.to_string()}).to_string().into(),
            ));
        }
        let _ = socket.close(None);
        wake();
        return Ok(());
    }
    // The phone polls while active; idle/suspended clients release their slot.
    socket
        .get_ref()
        .tcp()
        .set_read_timeout(Some(Duration::from_secs(20)))?;
    while !stopped.load(Ordering::Acquire) {
        let message = socket.read()?;
        match message {
            Message::Text(text) => {
                let request: CompanionRequest = serde_json::from_str(&text)?;
                let id = request.id;
                let (reply, receiver) = mpsc::sync_channel(1);
                let call = CompanionCall {
                    request,
                    deadline: Instant::now() + Duration::from_secs(10),
                    reply,
                };
                let result = match sender.try_send(call) {
                    Ok(()) => {
                        wake();
                        receiver
                            .recv_timeout(Duration::from_secs(12))
                            .unwrap_or_else(|_| {
                                Err(
                                    "Desktop did not respond. Refresh before retrying an action."
                                        .into(),
                                )
                            })
                    }
                    Err(_) => Err("Desktop is busy. Try again shortly.".into()),
                };
                let response = match result {
                    Ok(value) => json!({"id":id,"result":value}),
                    Err(error) => json!({"id":id,"error":error}),
                };
                socket.send(Message::Text(response.to_string().into()))?;
            }
            Message::Ping(_) => {
                socket.flush()?;
            }
            Message::Close(_) => break,
            Message::Pong(_) => {}
            _ => anyhow::bail!("Expected JSON text"),
        }
    }
    Ok(())
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PairingHello {
    version: u8,
    message: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PairingProof {
    proof: String,
}
fn pairing_frame<T: serde::de::DeserializeOwned>(
    socket: &mut tungstenite::WebSocket<Socket>,
) -> Result<T> {
    match socket.read()? {
        Message::Text(text) if text.len() <= 512 => Ok(serde_json::from_str(&text)?),
        _ => anyhow::bail!("Invalid pairing message"),
    }
}
fn serve_pairing(
    socket: &mut tungstenite::WebSocket<Socket>,
    pairing: &Pairing,
    pin: &[u8; 32],
    stopped: &AtomicBool,
) -> Result<()> {
    socket.send(Message::Text(json!({"pairing":1}).to_string().into()))?;
    let hello: PairingHello = pairing_frame(socket)?;
    ensure!(
        hello.version == 1,
        "Update Forkyard Companion to pair with this computer"
    );
    // Only this endpoint accepts unauthenticated messages. It never dispatches
    // session RPCs, and credentials remain encrypted under the PAKE session key.
    let message = unhex(&hello.message, 33)?;
    let (attempt, reply) = pairing.begin(&message, pin, Instant::now())?;
    socket.send(Message::Text(
        json!({"version":1,"message":hex(&reply)})
            .to_string()
            .into(),
    ))?;
    let proof: PairingProof = pairing_frame(socket)?;
    ensure!(!stopped.load(Ordering::Acquire), "Pairing stopped");
    let encrypted = pairing.complete(attempt, &unhex(&proof.proof, 32)?, pin, Instant::now())?;
    socket.send(Message::Text(
        json!({"credentials":hex(&encrypted)}).to_string().into(),
    ))?;
    Ok(())
}
fn constant_time_equal(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter()
        .zip(b)
        .fold(0u8, |different, (a, b)| different | (a ^ b))
        == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use tungstenite::client::IntoClientRequest;
    #[test]
    fn lan_requires_tls_and_the_trusted_identity_before_token_authentication() {
        let directory = tempfile::tempdir().unwrap();
        CompanionConfig::enable_lan(directory.path(), "Forkyard test").unwrap();
        let identity = LanIdentity::load(directory.path()).unwrap();
        let hostname = identity.hostname.clone();
        let certificate = identity.certificate.clone();
        let token = "a".repeat(64);
        let server = CompanionServer::start_with_identity(
            CompanionConfig {
                port: 0,
                token: token.clone(),
                lan_port: Some(0),
                name: Some("Forkyard test".into()),
            },
            Arc::new(|| {}),
            Some(identity),
        )
        .unwrap();
        let address = SocketAddr::from(([127, 0, 0, 1], server.lan_address.unwrap().port()));
        let tls_client = |trusted: bool| {
            let mut roots = rustls::RootCertStore::empty();
            if trusted {
                roots
                    .add(rustls::pki_types::CertificateDer::from(certificate.clone()))
                    .unwrap();
            }
            let config = rustls::ClientConfig::builder_with_provider(Arc::new(
                rustls::crypto::ring::default_provider(),
            ))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
            let connection = rustls::ClientConnection::new(
                Arc::new(config),
                rustls::pki_types::ServerName::try_from(hostname.clone()).unwrap(),
            )
            .unwrap();
            let tcp = TcpStream::connect(address).unwrap();
            tcp.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            rustls::StreamOwned::new(connection, tcp)
        };
        let request = || {
            let mut request = format!("wss://{hostname}:{}/v1/companion", address.port())
                .into_client_request()
                .unwrap();
            request
                .headers_mut()
                .insert("Authorization", format!("Bearer {token}").parse().unwrap());
            request
        };
        assert!(tungstenite::client(request(), tls_client(false)).is_err());
        assert!(tungstenite::client(request(), TcpStream::connect(address).unwrap()).is_err());
        let pairing_request = || {
            format!("wss://{hostname}:{}/v1/pair", address.port())
                .into_client_request()
                .unwrap()
        };
        // Pairing never makes the cleartext listener or browser requests into
        // an unauthenticated path to user-authority session actions.
        assert!(
            tungstenite::client(
                pairing_request(),
                TcpStream::connect(server.address).unwrap()
            )
            .is_err()
        );
        let mut browser = pairing_request();
        browser
            .headers_mut()
            .insert("Origin", "https://example.com".parse().unwrap());
        assert!(tungstenite::client(browser, tls_client(true)).is_err());
        let mut query = pairing_request();
        *query.uri_mut() = format!("wss://{hostname}:{}/v1/pair?code=012345", address.port())
            .parse()
            .unwrap();
        assert!(tungstenite::client(query, tls_client(true)).is_err());
        let (mut unpaired, _) = tungstenite::client(pairing_request(), tls_client(true)).unwrap();
        unpaired.read().unwrap(); // Pairing-only greeting.
        unpaired
            .send(Message::Text(
                json!({"id":uuid::Uuid::new_v4(), "method":"snapshot"})
                    .to_string()
                    .into(),
            ))
            .unwrap();
        let response = unpaired.read().unwrap().into_text().unwrap();
        assert!(serde_json::from_str::<Value>(&response).unwrap()["error"].is_string());
        assert!(server.calls.try_recv().is_err());
        let (mut client, _) = tungstenite::client(request(), tls_client(true)).unwrap();
        client
            .send(Message::Text(
                json!({"id":uuid::Uuid::new_v4(),"method":"snapshot"})
                    .to_string()
                    .into(),
            ))
            .unwrap();
        let call = server.calls.recv_timeout(Duration::from_secs(3)).unwrap();
        call.reply.send(Ok(json!({"protocol_version":1}))).unwrap();
        let response: Value =
            serde_json::from_str(&client.read().unwrap().into_text().unwrap()).unwrap();
        assert_eq!(response["result"]["protocol_version"], 1);
    }
    fn connect(
        server: &CompanionServer,
        token: &str,
        origin: bool,
    ) -> Result<tungstenite::WebSocket<TcpStream>> {
        let mut request = format!("ws://{}/v1/companion", server.address)
            .into_client_request()
            .unwrap();
        request
            .headers_mut()
            .insert("Authorization", format!("Bearer {token}").parse().unwrap());
        if origin {
            request
                .headers_mut()
                .insert("Origin", "https://example.com".parse().unwrap());
        }
        tungstenite::client(request, TcpStream::connect(server.address).unwrap())
            .map(|(s, _)| s)
            .map_err(Into::into)
    }
    #[test]
    fn authenticates_before_dispatch_and_round_trips() {
        let token = "a".repeat(64);
        let server = CompanionServer::start(
            CompanionConfig {
                port: 0,
                lan_port: None,
                name: None,
                token: token.clone(),
            },
            Arc::new(|| {}),
        )
        .unwrap();
        assert!(server.address.ip().is_loopback());
        assert!(connect(&server, &"b".repeat(64), false).is_err());
        assert!(connect(&server, "012345", false).is_err());
        assert!(connect(&server, &token, true).is_err());
        assert!(server.calls.try_recv().is_err());
        let mut client = connect(&server, &token, false).unwrap();
        let id = uuid::Uuid::new_v4();
        client
            .send(Message::Text(
                json!({"id":id,"method":"snapshot"}).to_string().into(),
            ))
            .unwrap();
        let call = server.calls.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(call.request.id, id);
        call.reply.send(Ok(json!({"protocol_version":1}))).unwrap();
        let reply: Value =
            serde_json::from_str(&client.read().unwrap().into_text().unwrap()).unwrap();
        assert_eq!(reply["id"], id.to_string());
        assert_eq!(reply["result"]["protocol_version"], 1);
    }
    #[test]
    fn configuration_is_opt_in_and_never_overwrites_pairing() {
        let directory = tempfile::tempdir().unwrap();
        assert!(
            CompanionServer::from_directory(directory.path(), Arc::new(|| {}))
                .unwrap()
                .is_none()
        );
        CompanionConfig::create(directory.path()).unwrap();
        let before = std::fs::read(directory.path().join("companion.json")).unwrap();
        assert!(CompanionConfig::create(directory.path()).is_err());
        assert_eq!(
            before,
            std::fs::read(directory.path().join("companion.json")).unwrap()
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(directory.path().join("companion.json"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
    }
}
