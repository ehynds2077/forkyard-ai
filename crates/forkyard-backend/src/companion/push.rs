//! APNs provider for the paired iPhone. The signing key lives in macOS Keychain;
//! only public configuration and device subscriptions are persisted in the workspace.
use anyhow::{Context, Result, ensure};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use ring::{
    rand::SystemRandom,
    signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use zeroize::Zeroizing;

const TOPIC: &str = "ai.forkyard.companion";
#[cfg(target_os = "macos")]
const KEY_SERVICE: &str = "ai.forkyard.companion.apns";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Environment {
    Development,
    Production,
}
impl Environment {
    fn host(self) -> &'static str {
        match self {
            Self::Development => "api.sandbox.push.apple.com",
            Self::Production => "api.push.apple.com",
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PushConfig {
    pub team_id: String,
    pub key_id: String,
    pub environment: Environment,
}
impl PushConfig {
    #[cfg(target_os = "macos")]
    fn account(&self) -> String {
        format!(
            "{}.{}.{}",
            self.team_id,
            self.key_id,
            self.environment.host()
        )
    }
    fn validate(&self) -> Result<()> {
        for id in [&self.team_id, &self.key_id] {
            ensure!(
                id.len() == 10
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit()),
                "Team ID and Key ID must each contain 10 uppercase letters or digits"
            );
        }
        Ok(())
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PushDevice {
    pub installation_id: uuid::Uuid,
    pub token: String,
    pub environment: Environment,
    pub badge: bool,
    pub sound: bool,
}
impl PushDevice {
    pub fn validate(&self) -> Result<()> {
        // Apple does not promise a fixed token length.
        ensure!(
            (2..=512).contains(&self.token.len())
                && self.token.len().is_multiple_of(2)
                && self.token.bytes().all(|b| b.is_ascii_hexdigit()),
            "Invalid APNs device token"
        );
        Ok(())
    }
}
#[derive(Default, Serialize, Deserialize)]
struct Subscriptions {
    pairing_hash: String,
    devices: Vec<PushDevice>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlertKind {
    Finished,
    NeedsInput,
    NeedsAttention,
    Test,
}
impl AlertKind {
    fn body(self) -> &'static str {
        match self {
            Self::Finished => "Your agent finished.",
            Self::NeedsInput => "Your agent needs your input.",
            Self::NeedsAttention => "Your agent needs your attention.",
            Self::Test => "Push notifications are ready.",
        }
    }
}
#[derive(Clone)]
pub struct PushNotification {
    pub session_id: Option<uuid::Uuid>,
    pub title: String,
    pub kind: Option<AlertKind>,
    pub badge: usize,
}
impl PushNotification {
    fn payload(&self, device: &PushDevice) -> Value {
        let mut aps = json!({});
        if let Some(kind) = self.kind {
            aps["alert"] = json!({"title": self.title.chars().take(120).collect::<String>(), "body": kind.body()});
            if device.sound {
                aps["sound"] = json!("default");
            }
            if let Some(id) = self.session_id {
                aps["thread-id"] = json!(id);
            }
        }
        if device.badge {
            aps["badge"] = json!(self.badge);
        }
        let mut payload = json!({"aps": aps});
        if let Some(id) = self.session_id {
            payload["session_id"] = json!(id);
        }
        payload
    }
}
struct Delivery {
    device: PushDevice,
    notification: PushNotification,
    pairing_hash: String,
    created_at: Instant,
}
impl Delivery {
    fn deliver(
        &self,
        directory: &Path,
        active: &Mutex<HashMap<uuid::Uuid, PushDevice>>,
        provider: &mut Option<Provider>,
        open_provider: impl FnOnce(KeychainAccess) -> Result<Provider>,
    ) -> Option<Report> {
        let provider = match provider {
            Some(provider) => provider,
            None => {
                self.current_device(directory, active)?;
                let access = if self.notification.kind == Some(AlertKind::Test) {
                    KeychainAccess::UserInitiated
                } else {
                    KeychainAccess::Background
                };
                match open_provider(access) {
                    Ok(opened) => provider.insert(opened),
                    Err(e) => return Some(Report::Failed(format!("{e:#}"))),
                }
            }
        };
        // A subscription or delivery may have expired while waiting for Keychain.
        let device = self.current_device(directory, active)?;
        Some(match provider.send(&device, &self.notification) {
            Ok(()) => Report::Delivered,
            Err(SendFailure::InvalidToken) => {
                Report::InvalidToken(device.installation_id, device.token)
            }
            Err(SendFailure::Other(message)) => Report::Failed(message),
        })
    }

    fn current_device(
        &self,
        directory: &Path,
        active: &Mutex<HashMap<uuid::Uuid, PushDevice>>,
    ) -> Option<PushDevice> {
        if self.created_at.elapsed() > Duration::from_secs(300)
            || pairing_hash(directory).ok()? != self.pairing_hash
        {
            return None;
        }
        active
            .lock()
            .ok()?
            .get(&self.device.installation_id)
            .filter(|d| {
                d.token == self.device.token && (d.badge || self.notification.kind.is_some())
            })
            .cloned()
    }
}
enum Report {
    Failed(String),
    InvalidToken(uuid::Uuid, String),
    Delivered,
}

pub struct PushService {
    directory: PathBuf,
    config: Option<PushConfig>,
    subscriptions: Subscriptions,
    sender: mpsc::SyncSender<Delivery>,
    receiver: mpsc::Receiver<Report>,
    active: Arc<Mutex<HashMap<uuid::Uuid, PushDevice>>>,
    pub available: bool,
    pub error: Option<String>,
}
impl PushService {
    pub fn new(directory: &Path, wake: forkyard_protocol::Wake) -> Self {
        Self::with_provider(directory, wake, Provider::new)
    }

    fn with_provider(
        directory: &Path,
        wake: forkyard_protocol::Wake,
        open_provider: impl Fn(PushConfig, KeychainAccess) -> Result<Provider> + Send + 'static,
    ) -> Self {
        let (sender, deliveries) = mpsc::sync_channel::<Delivery>(128);
        let (reports, receiver) = mpsc::channel();
        let loaded = load_config(directory);
        let mut error = None;
        let config = match loaded {
            Ok(c) => c,
            Err(e) => {
                error = Some(format!("{e:#}"));
                None
            }
        };
        let current_pairing = pairing_hash(directory).unwrap_or_default();
        let subscriptions =
            match read_optional::<Subscriptions>(&directory.join("push-devices.json")) {
                Ok(Some(s)) if s.pairing_hash == current_pairing && !current_pairing.is_empty() => {
                    s
                }
                Ok(_) => Subscriptions {
                    pairing_hash: current_pairing,
                    devices: vec![],
                },
                Err(_) => {
                    error = Some("Could not read saved push subscriptions".into());
                    Subscriptions {
                        pairing_hash: current_pairing,
                        devices: vec![],
                    }
                }
            };
        let active = Arc::new(Mutex::new(
            subscriptions
                .devices
                .iter()
                .map(|d| (d.installation_id, d.clone()))
                .collect::<HashMap<_, _>>(),
        ));
        let mut available = false;
        if cfg!(not(target_os = "macos")) && config.is_some() {
            error = Some("Push key storage currently requires macOS".into());
        } else if let Some(config) = config.clone() {
            let active = active.clone();
            let directory = directory.to_owned();
            let worker = std::thread::Builder::new()
                .name("forkyard-apns".into())
                .spawn(move || {
                    let mut provider = None;
                    for delivery in deliveries {
                        if let Some(report) =
                            delivery.deliver(&directory, &active, &mut provider, |access| {
                                open_provider(config.clone(), access)
                            })
                        {
                            let _ = reports.send(report);
                            wake();
                        }
                    }
                });
            available = worker.is_ok();
            if !available {
                error = Some("Could not start the push notification sender".into());
            }
        }
        Self {
            directory: directory.into(),
            config,
            subscriptions,
            sender,
            receiver,
            active,
            available,
            error,
        }
    }
    pub fn poll(&mut self) {
        while let Ok(report) = self.receiver.try_recv() {
            match report {
                Report::Failed(error) => self.error = Some(error),
                Report::Delivered => self.error = None,
                Report::InvalidToken(id, token) => {
                    // A delayed rejection must not remove a newly rotated token.
                    self.subscriptions
                        .devices
                        .retain(|d| d.installation_id != id || d.token != token);
                    self.publish_subscriptions();
                    if self.save().is_err() {
                        self.error = Some("Could not remove an expired push subscription".into());
                    }
                }
            }
        }
    }
    pub fn register(&mut self, mut device: PushDevice) -> Result<()> {
        ensure!(
            self.available,
            "Push notifications are not configured on this computer yet"
        );
        device.validate()?;
        ensure!(
            Some(device.environment) == self.config.as_ref().map(|c| c.environment),
            "The iPhone and this computer use different APNs environments"
        );
        let current_pairing = pairing_hash(&self.directory)?;
        ensure!(
            !current_pairing.is_empty(),
            "Enable companion pairing first"
        );
        if current_pairing != self.subscriptions.pairing_hash {
            self.subscriptions = Subscriptions {
                pairing_hash: current_pairing,
                devices: vec![],
            };
        }
        device.token.make_ascii_lowercase();
        let mut next = self.subscriptions.devices.clone();
        next.retain(|d| d.installation_id != device.installation_id && d.token != device.token);
        ensure!(next.len() < 16, "Too many registered iPhones");
        next.push(device);
        let previous = std::mem::replace(&mut self.subscriptions.devices, next);
        if let Err(error) = self.save() {
            self.subscriptions.devices = previous;
            return Err(error);
        }
        self.publish_subscriptions();
        Ok(())
    }
    pub fn unregister(&mut self, id: uuid::Uuid) -> Result<()> {
        let previous = self.subscriptions.devices.clone();
        self.subscriptions
            .devices
            .retain(|d| d.installation_id != id);
        if let Err(error) = self.save() {
            self.subscriptions.devices = previous;
            return Err(error);
        }
        self.publish_subscriptions();
        Ok(())
    }
    pub fn notify(&mut self, notification: PushNotification) {
        if !self.available {
            return;
        }
        // Turning off/replacing companion pairing revokes all subscriptions.
        if pairing_hash(&self.directory).ok().as_deref() != Some(&self.subscriptions.pairing_hash) {
            return;
        }
        for device in &self.subscriptions.devices {
            if notification.kind.is_none() && !device.badge {
                continue;
            }
            if self
                .sender
                .try_send(Delivery {
                    device: device.clone(),
                    notification: notification.clone(),
                    pairing_hash: self.subscriptions.pairing_hash.clone(),
                    created_at: Instant::now(),
                })
                .is_err()
            {
                self.error = Some("Push notification sender is busy or unavailable".into());
            }
        }
    }
    fn publish_subscriptions(&self) {
        if let Ok(mut active) = self.active.lock() {
            *active = self
                .subscriptions
                .devices
                .iter()
                .map(|d| (d.installation_id, d.clone()))
                .collect();
        }
    }
    pub fn test(&mut self, installation: uuid::Uuid, badge: usize) -> Result<()> {
        ensure!(
            self.available,
            "Push notifications are not configured on this computer yet"
        );
        let device = self
            .subscriptions
            .devices
            .iter()
            .find(|d| d.installation_id == installation)
            .context("Register this iPhone first")?
            .clone();
        self.sender
            .try_send(Delivery {
                device,
                notification: PushNotification {
                    session_id: None,
                    title: "Forkyard".into(),
                    kind: Some(AlertKind::Test),
                    badge,
                },
                pairing_hash: self.subscriptions.pairing_hash.clone(),
                created_at: Instant::now(),
            })
            .map_err(|_| anyhow::anyhow!("Push notification sender is busy"))?;
        Ok(())
    }
    fn save(&self) -> Result<()> {
        write_private(
            &self.directory.join("push-devices.json"),
            &self.subscriptions,
        )
    }
    pub fn environment(&self) -> Option<Environment> {
        self.config.as_ref().map(|c| c.environment)
    }
}

fn pairing_hash(directory: &Path) -> Result<String> {
    use sha2::{Digest, Sha256};
    let config = read_optional::<crate::companion::server::CompanionConfig>(
        &directory.join("companion.json"),
    )?;
    Ok(config
        .map(|c| format!("{:x}", Sha256::digest(c.token.as_bytes())))
        .unwrap_or_default())
}
fn read_optional<T: serde::de::DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}
fn write_private(path: &Path, value: &impl Serialize) -> Result<()> {
    use std::io::Write;
    let parent = path
        .parent()
        .context("Missing push configuration directory")?;
    std::fs::create_dir_all(parent)?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        temp.as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    temp.write_all(&serde_json::to_vec_pretty(value)?)?;
    temp.as_file().sync_all()?;
    temp.persist(path)?;
    Ok(())
}
fn load_config(directory: &Path) -> Result<Option<PushConfig>> {
    let config = read_optional::<PushConfig>(&directory.join("push.json"))?;
    if let Some(config) = &config {
        config.validate()?;
    }
    Ok(config)
}
fn signing_key(pem: &[u8]) -> Result<EcdsaKeyPair> {
    let text = std::str::from_utf8(pem).context("APNs key must be a .p8 PEM file")?;
    ensure!(
        text.contains("-----BEGIN PRIVATE KEY-----") && text.contains("-----END PRIVATE KEY-----"),
        "APNs key must be a PKCS#8 .p8 file"
    );
    let encoded = Zeroizing::new(
        text.lines()
            .filter(|line| !line.starts_with("-----"))
            .collect::<String>(),
    );
    let der = Zeroizing::new(
        STANDARD
            .decode(encoded.as_bytes())
            .context("Invalid APNs key encoding")?,
    );
    EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &der, &SystemRandom::new())
        .map_err(|_| anyhow::anyhow!("APNs key must be an ES256 private key"))
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KeychainAccess {
    Background,
    UserInitiated,
}

#[cfg(target_os = "macos")]
fn key_from_keychain(config: &PushConfig, access: KeychainAccess) -> Result<Zeroizing<Vec<u8>>> {
    use security_framework::os::macos::keychain::SecKeychain;

    // The APNs item is in the file-based login keychain. Keep its UI policy
    // scoped to this lookup and respect an already noninteractive process.
    let _interaction =
        if access == KeychainAccess::Background && SecKeychain::user_interaction_allowed()? {
            Some(SecKeychain::disable_user_interaction()?)
        } else {
            None
        };
    security_framework::passwords::get_generic_password(KEY_SERVICE, &config.account())
        .map(Zeroizing::new)
        .context(match access {
            KeychainAccess::Background => "Could not read the APNs key in the background. Tap “Send test notification” on your paired iPhone to authorize Forkyard on your Mac",
            KeychainAccess::UserInitiated => "Could not read the APNs key from Keychain. Check Keychain access or configure push notifications again",
        })
}
#[cfg(not(target_os = "macos"))]
fn key_from_keychain(_: &PushConfig, _: KeychainAccess) -> Result<Zeroizing<Vec<u8>>> {
    anyhow::bail!("Push key storage currently requires macOS")
}

pub fn configure(directory: &Path, config: PushConfig, key_path: &Path) -> Result<()> {
    config.validate()?;
    let pem = Zeroizing::new(std::fs::read(key_path).context("Read APNs .p8 key")?);
    let _ = signing_key(&pem)?;
    #[cfg(target_os = "macos")]
    {
        security_framework::passwords::set_generic_password(KEY_SERVICE, &config.account(), &pem)
            .context("Store APNs key in Keychain")?;
        write_private(&directory.join("push.json"), &config)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = directory;
        anyhow::bail!("Push key storage currently requires macOS")
    }
}

struct Provider {
    config: PushConfig,
    key: EcdsaKeyPair,
    client: reqwest::blocking::Client,
    jwt: Option<(u64, String)>,
}
enum SendFailure {
    InvalidToken,
    Other(String),
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
impl Provider {
    fn new(config: PushConfig, access: KeychainAccess) -> Result<Self> {
        let key = signing_key(&key_from_keychain(&config, access)?)?;
        let client = reqwest::blocking::Client::builder()
            .https_only(true)
            .http2_prior_knowledge()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(10))
            .build()?;
        Ok(Self {
            config,
            key,
            client,
            jwt: None,
        })
    }
    fn token(&mut self) -> Result<String> {
        let time = now();
        if let Some((issued, token)) = &self.jwt
            && time >= *issued
            && time - issued < 50 * 60
        {
            return Ok(token.clone());
        }
        let header = URL_SAFE_NO_PAD.encode(serde_json::to_vec(
            &json!({"alg":"ES256","kid":self.config.key_id}),
        )?);
        let claims = URL_SAFE_NO_PAD.encode(serde_json::to_vec(
            &json!({"iss":self.config.team_id,"iat":time}),
        )?);
        let message = format!("{header}.{claims}");
        let signature = self
            .key
            .sign(&SystemRandom::new(), message.as_bytes())
            .map_err(|_| anyhow::anyhow!("Could not sign APNs request"))?;
        let token = format!("{message}.{}", URL_SAFE_NO_PAD.encode(signature.as_ref()));
        self.jwt = Some((time, token.clone()));
        Ok(token)
    }
    fn send(
        &mut self,
        device: &PushDevice,
        notification: &PushNotification,
    ) -> std::result::Result<(), SendFailure> {
        if device.environment != self.config.environment {
            return Err(SendFailure::Other("APNs environment mismatch".into()));
        }
        let token = self
            .token()
            .map_err(|e| SendFailure::Other(e.to_string()))?;
        let payload = notification.payload(device);
        let url = format!(
            "https://{}/3/device/{}",
            self.config.environment.host(),
            device.token
        );
        let collapse_id = notification
            .session_id
            .map(|id| id.to_string())
            .unwrap_or_else(|| "forkyard-badge".into());
        for attempt in 0..3 {
            let response = self
                .client
                .post(&url)
                .bearer_auth(&token)
                .header("apns-topic", TOPIC)
                .header("apns-push-type", "alert")
                .header(
                    "apns-priority",
                    if notification.kind.is_some() {
                        "10"
                    } else {
                        "5"
                    },
                )
                .header("apns-expiration", (now() + 300).to_string())
                .header("apns-collapse-id", &collapse_id)
                .json(&payload)
                .send();
            match response {
                Ok(response) => {
                    let status = response.status().as_u16();
                    if status == 200 {
                        return Ok(());
                    }
                    let reason = response
                        .json::<Value>()
                        .ok()
                        .and_then(|v| v["reason"].as_str().map(str::to_owned))
                        .unwrap_or_else(|| "Unknown error".into());
                    if status == 410
                        || reason == "BadDeviceToken"
                        || reason == "DeviceTokenNotForTopic"
                    {
                        return Err(SendFailure::InvalidToken);
                    }
                    if attempt < 2 && (status == 429 || status >= 500) {
                        std::thread::sleep(Duration::from_secs(1 << attempt));
                        continue;
                    }
                    return Err(SendFailure::Other(format!(
                        "Apple rejected a push notification ({status}: {reason})"
                    )));
                }
                Err(_) if attempt < 2 => std::thread::sleep(Duration::from_secs(1 << attempt)),
                Err(_) => {
                    return Err(SendFailure::Other(
                        "Could not reach Apple’s push notification service".into(),
                    ));
                }
            }
        }
        unreachable!()
    }
}

/// Deliberate diagnostic notification, never called merely by launching Forkyard.
pub fn send_test(directory: &Path) -> Result<usize> {
    let config = load_config(directory)?.context("Configure an APNs key first")?;
    let subscriptions = read_optional::<Subscriptions>(&directory.join("push-devices.json"))?
        .context("Enable push notifications in the iPhone app first")?;
    ensure!(
        subscriptions.pairing_hash == pairing_hash(directory)?,
        "Pairing changed; register your iPhone again"
    );
    ensure!(
        !subscriptions.devices.is_empty(),
        "Enable push notifications in the iPhone app first"
    );
    let mut provider = Provider::new(config, KeychainAccess::UserInitiated)?;
    let mut sent = 0;
    for device in &subscriptions.devices {
        // Test alerts deliberately omit a badge so the real count remains intact.
        let mut device = device.clone();
        device.badge = false;
        provider
            .send(
                &device,
                &PushNotification {
                    session_id: None,
                    title: "Forkyard".into(),
                    kind: Some(AlertKind::Test),
                    badge: 0,
                },
            )
            .map_err(|e| match e {
                SendFailure::InvalidToken => {
                    anyhow::anyhow!("Open the iPhone app to refresh its push registration")
                }
                SendFailure::Other(s) => anyhow::anyhow!(s),
            })?;
        sent += 1;
    }
    Ok(sent)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{ECDSA_P256_SHA256_FIXED, KeyPair, UnparsedPublicKey};
    fn device() -> PushDevice {
        PushDevice {
            installation_id: uuid::Uuid::new_v4(),
            token: "ab".repeat(32),
            environment: Environment::Development,
            badge: true,
            sound: true,
        }
    }
    #[cfg(target_os = "macos")]
    #[test]
    fn only_a_requested_test_can_prompt_for_the_key() {
        let dir = tempfile::tempdir().unwrap();
        crate::companion::server::CompanionConfig::create(dir.path()).unwrap();
        let config = PushConfig {
            team_id: "ABCDEFGHIJ".into(),
            key_id: "0123456789".into(),
            environment: Environment::Development,
        };
        write_private(&dir.path().join("push.json"), &config).unwrap();
        let start = || {
            let (attempts, observed) = mpsc::channel();
            let service =
                PushService::with_provider(dir.path(), Arc::new(|| {}), move |_, access| {
                    attempts.send(access).unwrap();
                    anyhow::bail!("Keychain requires approval")
                });
            (service, observed)
        };
        let device = device();
        let (mut service, observed) = start();
        service.register(device.clone()).unwrap();
        drop(service);
        assert_eq!(
            observed.recv_timeout(Duration::from_secs(5)),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );

        // An already-subscribed phone is also idle on restart. The first
        // badge uses a silent lookup, and a refusal leaves the test path usable.
        let (mut service, observed) = start();
        service.notify(PushNotification {
            session_id: None,
            title: String::new(),
            kind: None,
            badge: 1,
        });
        service.test(device.installation_id, 1).unwrap();
        drop(service);
        for expected in [KeychainAccess::Background, KeychainAccess::UserInitiated] {
            assert_eq!(
                observed.recv_timeout(Duration::from_secs(5)).unwrap(),
                expected
            );
        }
        assert_eq!(
            observed.recv_timeout(Duration::from_secs(5)),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
    }
    #[test]
    fn payload_contains_session_title_navigation_and_current_badge_without_conversation_text() {
        let id = uuid::Uuid::new_v4();
        let notification = PushNotification {
            session_id: Some(id),
            title: "Fix mobile settings".into(),
            kind: Some(AlertKind::Finished),
            badge: 3,
        };
        let payload = notification.payload(&device());
        assert_eq!(
            payload["aps"]["alert"],
            json!({"title":"Fix mobile settings","body":"Your agent finished."})
        );
        assert_eq!(payload["session_id"], id.to_string());
        assert_eq!(payload["aps"]["thread-id"], id.to_string());
        assert_eq!(payload["aps"]["badge"], 3);
        assert_eq!(payload["aps"]["sound"], "default");
        let mut quiet = device();
        quiet.badge = false;
        quiet.sound = false;
        let payload = notification.payload(&quiet);
        assert!(payload["aps"].get("badge").is_none());
        assert!(payload["aps"].get("sound").is_none());
    }
    #[test]
    fn badge_only_clears_to_zero_without_an_alert_and_unicode_title_is_bounded() {
        let notification = PushNotification {
            session_id: None,
            title: String::new(),
            kind: None,
            badge: 0,
        };
        assert_eq!(notification.payload(&device()), json!({"aps":{"badge":0}}));
        let notification = PushNotification {
            session_id: None,
            title: "😀".repeat(5000),
            kind: Some(AlertKind::NeedsInput),
            badge: 2,
        };
        let payload = notification.payload(&device());
        assert!(serde_json::to_vec(&payload).unwrap().len() < 4096);
        assert_eq!(
            payload["aps"]["alert"]["title"]
                .as_str()
                .unwrap()
                .chars()
                .count(),
            120
        );
    }
    #[test]
    fn token_validation_rejects_paths_and_does_not_assume_32_bytes() {
        let mut d = device();
        d.token = "../other".into();
        assert!(d.validate().is_err());
        d.token = "ab".repeat(40);
        assert!(d.validate().is_ok());
        d.token = "abc".into();
        assert!(d.validate().is_err());
    }
    #[test]
    fn jwt_uses_es256_fixed_signature_and_is_reused() {
        let pkcs8 =
            EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &SystemRandom::new())
                .unwrap();
        let pem = format!(
            "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
            STANDARD.encode(pkcs8.as_ref())
        );
        let key = signing_key(pem.as_bytes()).unwrap();
        let public = key.public_key().as_ref().to_vec();
        let mut provider = Provider {
            config: PushConfig {
                team_id: "ABCDEFGHIJ".into(),
                key_id: "ABCDEFGHIJ".into(),
                environment: Environment::Development,
            },
            key,
            client: reqwest::blocking::Client::new(),
            jwt: None,
        };
        let token = provider.token().unwrap();
        assert_eq!(provider.token().unwrap(), token);
        let parts: Vec<_> = token.split('.').collect();
        assert_eq!(parts.len(), 3);
        let header: Value =
            serde_json::from_slice(&URL_SAFE_NO_PAD.decode(parts[0]).unwrap()).unwrap();
        assert_eq!(header, json!({"alg":"ES256","kid":"ABCDEFGHIJ"}));
        let signature = URL_SAFE_NO_PAD.decode(parts[2]).unwrap();
        assert_eq!(signature.len(), 64);
        UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, public)
            .verify(format!("{}.{}", parts[0], parts[1]).as_bytes(), &signature)
            .unwrap();
    }
    #[test]
    fn registration_replaces_tokens_and_unsubscribe_revokes_queued_work() {
        let dir = tempfile::tempdir().unwrap();
        crate::companion::server::CompanionConfig::create(dir.path()).unwrap();
        let mut service = PushService::new(dir.path(), std::sync::Arc::new(|| {}));
        service.available = true;
        service.config = Some(PushConfig {
            team_id: "ABCDEFGHIJ".into(),
            key_id: "ABCDEFGHIJ".into(),
            environment: Environment::Development,
        });
        let mut d = device();
        service.register(d.clone()).unwrap();
        d.token = "cd".repeat(32);
        service.register(d.clone()).unwrap();
        assert_eq!(service.subscriptions.devices.len(), 1);
        assert_eq!(
            service.active.lock().unwrap()[&d.installation_id].token,
            d.token
        );
        service.unregister(d.installation_id).unwrap();
        assert!(service.active.lock().unwrap().is_empty());
        assert!(
            read_optional::<Subscriptions>(&dir.path().join("push-devices.json"))
                .unwrap()
                .unwrap()
                .devices
                .is_empty()
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(dir.path().join("push-devices.json"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
        d.environment = Environment::Production;
        assert!(service.register(d).is_err());
    }
}
