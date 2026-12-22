//! Local discovery advertises only public metadata. Trust comes from the pairing
//! exchange with the desktop (or a legacy out-of-band pin), never from mDNS.
use anyhow::{Context, Result, ensure};
#[cfg(not(target_os = "macos"))]
use mdns_sd::{IfKind, ServiceDaemon, ServiceInfo};
use rustls::{
    ServerConfig,
    pki_types::{CertificateDer, PrivatePkcs8KeyDer},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{io::Write, path::Path, sync::Arc};

#[cfg(not(target_os = "macos"))]
pub(crate) const SERVICE_TYPE: &str = "_forkyard._tcp.local.";

#[derive(Serialize, Deserialize)]
pub(crate) struct LanIdentity {
    pub id: uuid::Uuid,
    pub hostname: String,
    pub certificate: Vec<u8>,
    private_key: Vec<u8>,
}
impl LanIdentity {
    pub fn load(directory: &Path) -> Result<Self> {
        let path = directory.join("companion-identity.json");
        let identity: Self = serde_json::from_slice(
            &std::fs::read(&path)
                .context("Read companion identity. Re-enable local discovery to create it")?,
        )?;
        // Validate a corrupt identity before exposing a listener or a pairing code.
        identity.server_config()?;
        Ok(identity)
    }
    pub fn load_or_create(directory: &Path) -> Result<Self> {
        let path = directory.join("companion-identity.json");
        if path.try_exists()? {
            return Self::load(directory);
        }
        let id = uuid::Uuid::new_v4();
        let hostname = format!("forkyard-{}.local", id.simple());
        let rcgen::CertifiedKey { cert, signing_key } =
            rcgen::generate_simple_self_signed(vec![hostname.clone()])?;
        let identity = Self {
            id,
            hostname,
            certificate: cert.der().to_vec(),
            private_key: signing_key.serialize_der(),
        };
        let mut file = tempfile::NamedTempFile::new_in(directory)?;
        file.write_all(&serde_json::to_vec(&identity)?)?;
        file.as_file().sync_all()?;
        match file.persist_noclobber(path) {
            Ok(_) => Ok(identity),
            Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => {
                Self::load(directory)
            }
            Err(error) => Err(error.error.into()),
        }
    }
    pub fn server_config(&self) -> Result<Arc<ServerConfig>> {
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from(self.certificate.clone())],
                PrivatePkcs8KeyDer::from(self.private_key.clone()).into(),
            )?;
        Ok(Arc::new(config))
    }
    pub fn pairing_code(&self, token: &str) -> String {
        format!("forkyard1:{token}:{:x}", Sha256::digest(&self.certificate))
    }
    pub fn fingerprint(&self) -> [u8; 32] {
        Sha256::digest(&self.certificate).into()
    }
}

fn instance_name(identity: &LanIdentity, label: &str) -> String {
    let label: String = label
        .chars()
        .scan(0, |bytes, c| {
            *bytes += c.len_utf8();
            (*bytes <= 42).then_some(c)
        })
        .collect();
    format!(
        "{} ({})",
        label.trim(),
        &identity.id.simple().to_string()[..8]
    )
}

// Register with the system responder on macOS. A separate UDP mDNS responder
// can bind successfully without its advertisements reaching Apple's browsers.
// Bonjour also keeps the host's address records current across network changes.
#[cfg(target_os = "macos")]
pub(crate) struct Advertisement {
    // Drop the registration before its event loop so Bonjour sends the goodbye.
    _registration: async_dnssd::Registration,
    _runtime: tokio::runtime::Runtime,
}
#[cfg(target_os = "macos")]
impl Advertisement {
    pub fn register(identity: &LanIdentity, label: &str, port: u16) -> Result<Self> {
        ensure!(port != 0, "Cannot advertise an unbound companion port");
        let name = instance_name(identity, label);
        // Only public protocol metadata goes into this length-prefixed TXT record.
        let id = format!("id={}", identity.id);
        let txt: Vec<u8> = ["v=1", "tls=1", id.as_str()]
            .into_iter()
            .flat_map(|entry| std::iter::once(entry.len() as u8).chain(entry.bytes()))
            .collect();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("forkyard-bonjour")
            .enable_all()
            .build()?;
        let registration = runtime
            .block_on(async {
                let pending = async_dnssd::register_extended(
                    "_forkyard._tcp",
                    port,
                    async_dnssd::RegisterData {
                        name: Some(&name),
                        domain: Some("local."),
                        // Use Bonjour's own host and address records. Certificate
                        // trust still comes from the authenticated pairing exchange.
                        txt: &txt,
                        ..Default::default()
                    },
                )?;
                let (registration, _) =
                    tokio::time::timeout(std::time::Duration::from_secs(5), pending)
                        .await
                        .context("Timed out registering local discovery with Bonjour")??;
                Ok::<_, anyhow::Error>(registration)
            })
            .context(
                "Register Forkyard with Bonjour. Check Local Network access in System Settings",
            )?;
        Ok(Self {
            _registration: registration,
            _runtime: runtime,
        })
    }
}

#[cfg(not(target_os = "macos"))]
pub(crate) struct Advertisement {
    daemon: ServiceDaemon,
    fullname: String,
}
#[cfg(not(target_os = "macos"))]
impl Advertisement {
    pub fn register(identity: &LanIdentity, label: &str, port: u16) -> Result<Self> {
        ensure!(port != 0, "Cannot advertise an unbound companion port");
        let daemon = ServiceDaemon::new()?;
        let mut advertisement = Self {
            daemon,
            fullname: String::new(),
        };
        // The LAN listener is IPv4; don't publish unreachable IPv6 addresses.
        advertisement.daemon.disable_interface(IfKind::IPv6)?;
        let instance = instance_name(identity, label);
        let id = identity.id.to_string();
        let properties = [("v", "1"), ("tls", "1"), ("id", id.as_str())];
        let info = ServiceInfo::new(
            SERVICE_TYPE,
            &instance,
            &format!("{}.", identity.hostname),
            "",
            port,
            &properties[..],
        )?
        .enable_addr_auto();
        advertisement.fullname = info.get_fullname().into();
        advertisement.daemon.register(info)?;
        Ok(advertisement)
    }
}
#[cfg(not(target_os = "macos"))]
impl Drop for Advertisement {
    fn drop(&mut self) {
        if !self.fullname.is_empty() {
            let _ = self.daemon.unregister(&self.fullname);
        }
        let _ = self.daemon.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn identity_and_pairing_pin_survive_restart_without_disclosing_the_key() {
        let directory = tempfile::tempdir().unwrap();
        let first = LanIdentity::load_or_create(directory.path()).unwrap();
        let second = LanIdentity::load_or_create(directory.path()).unwrap();
        assert_eq!(first.certificate, second.certificate);
        assert_eq!(
            first.pairing_code(&"a".repeat(64)),
            second.pairing_code(&"a".repeat(64))
        );
        assert_eq!(first.pairing_code(&"a".repeat(64)).split(':').count(), 3);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(directory.path().join("companion-identity.json"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
    }
}
