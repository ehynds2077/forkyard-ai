//! Locally opened, five-minute pairing windows. Each exchange reserves one of
//! five attempts before sending anything useful for testing a password guess.
use anyhow::{Context, Result, ensure};
use forkyard_protocol::backend::PairingStatus;
use std::{
    sync::Mutex,
    time::{Duration, Instant},
};
use zeroize::{Zeroize, Zeroizing};

const LIFETIME: Duration = Duration::from_secs(300);
const ATTEMPTS: u8 = 5;

struct Window {
    id: uuid::Uuid,
    code: Zeroizing<String>,
    expires: Instant,
    attempts: u8,
    used: bool,
}

pub(crate) struct Pairing {
    pub token: String,
    window: Mutex<Option<Window>>,
}
pub(crate) struct Attempt {
    id: uuid::Uuid,
    key: Zeroizing<Vec<u8>>,
}
impl Pairing {
    pub fn new(token: String) -> Self {
        Self {
            token,
            window: Mutex::new(None),
        }
    }
    pub fn open(&self) -> Result<()> {
        *self
            .window
            .lock()
            .map_err(|_| anyhow::anyhow!("Pairing unavailable"))? = Some(Window {
            id: uuid::Uuid::new_v4(),
            code: Zeroizing::new(forkyard_pairing::random_code()),
            expires: Instant::now() + LIFETIME,
            attempts: 0,
            used: false,
        });
        Ok(())
    }
    pub fn cancel(&self) {
        if let Ok(mut window) = self.window.lock() {
            *window = None;
        }
    }
    pub fn status(&self) -> PairingStatus {
        self.status_at(Instant::now())
    }
    fn status_at(&self, now: Instant) -> PairingStatus {
        let Ok(window) = self.window.lock() else {
            return PairingStatus::Closed;
        };
        let Some(window) = window.as_ref() else {
            return PairingStatus::Closed;
        };
        if window.used {
            PairingStatus::Paired
        } else if now >= window.expires {
            PairingStatus::Expired
        } else if window.attempts >= ATTEMPTS {
            PairingStatus::Locked
        } else {
            PairingStatus::Active {
                code: window.code.to_string(),
                seconds_left: window.expires.duration_since(now).as_secs() + 1,
            }
        }
    }
    pub fn begin(
        &self,
        message: &[u8],
        pin: &[u8; 32],
        now: Instant,
    ) -> Result<(Attempt, Vec<u8>)> {
        let mut window = self
            .window
            .lock()
            .map_err(|_| anyhow::anyhow!("Pairing unavailable"))?;
        let window = window
            .as_mut()
            .context("On your computer, open Settings and choose Pair iPhone")?;
        ensure!(
            now < window.expires && !window.used && window.attempts < ATTEMPTS,
            "Pairing code expired or unavailable. Generate a new code on your computer"
        );
        window.attempts += 1; // Includes malformed messages and abandoned exchanges.
        let (exchange, reply) = forkyard_pairing::start(&window.code, pin, false);
        let key = exchange
            .finish(message)
            .map_err(|_| anyhow::anyhow!("Pairing failed. Check the code and try again"))?;
        Ok((
            Attempt {
                id: window.id,
                key: Zeroizing::new(key),
            },
            reply,
        ))
    }
    pub fn complete(
        &self,
        attempt: Attempt,
        proof: &[u8],
        pin: &[u8; 32],
        now: Instant,
    ) -> Result<Vec<u8>> {
        let mut window = self
            .window
            .lock()
            .map_err(|_| anyhow::anyhow!("Pairing unavailable"))?;
        let window = window
            .as_mut()
            .context("Pairing canceled. Generate a new code on your computer")?;
        ensure!(
            window.id == attempt.id && now < window.expires && !window.used,
            "Pairing code expired or unavailable. Generate a new code on your computer"
        );
        ensure!(
            forkyard_pairing::verify_client(&attempt.key, proof),
            "Pairing failed. Check the code and try again"
        );
        let credential = Zeroizing::new(format!("forkyard1:{}:{}", self.token, hex(pin)));
        let sealed = forkyard_pairing::seal_credentials(&attempt.key, credential.as_bytes())
            .map_err(|_| anyhow::anyhow!("Could not finish pairing"))?;
        window.used = true;
        window.code.zeroize();
        Ok(sealed)
    }
}
pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
pub(crate) fn unhex(value: &str, size: usize) -> Result<Vec<u8>> {
    ensure!(
        value.len() == size * 2 && value.bytes().all(|b| b.is_ascii_hexdigit()),
        "Invalid pairing message"
    );
    (0..value.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&value[i..i + 2], 16).map_err(Into::into))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn code(pairing: &Pairing) -> String {
        match pairing.status() {
            PairingStatus::Active { code, .. } => code,
            _ => panic!("no code"),
        }
    }
    fn attempt(pairing: &Pairing, code: &str) -> (Attempt, Vec<u8>) {
        let (client, message) = forkyard_pairing::start(code, &[1; 32], true);
        let (attempt, response) = pairing.begin(&message, &[1; 32], Instant::now()).unwrap();
        (attempt, client.finish(&response).unwrap())
    }
    #[test]
    fn pairing_is_opt_in_expires_and_limits_guesses_globally() {
        let pairing = Pairing::new("a".repeat(64));
        assert!(pairing.begin(&[], &[1; 32], Instant::now()).is_err());
        pairing.open().unwrap();
        let code = code(&pairing);
        assert_eq!(code.len(), 6);
        assert!(code.bytes().all(|b| b.is_ascii_digit()));
        let wrong = format!("{:06}", (code.parse::<u32>().unwrap() + 1) % 1_000_000);
        for _ in 0..ATTEMPTS {
            let (attempt, key) = attempt(&pairing, &wrong);
            assert!(
                pairing
                    .complete(
                        attempt,
                        &forkyard_pairing::client_proof(&key),
                        &[1; 32],
                        Instant::now()
                    )
                    .is_err()
            );
        }
        assert!(matches!(pairing.status(), PairingStatus::Locked));
        assert!(pairing.begin(&[], &[1; 32], Instant::now()).is_err());
        pairing.open().unwrap();
        assert!(matches!(
            pairing.status_at(Instant::now() + LIFETIME),
            PairingStatus::Expired
        ));
        assert!(
            pairing
                .begin(&[], &[1; 32], Instant::now() + LIFETIME)
                .is_err()
        );
    }
    #[test]
    fn success_is_single_use_and_rotation_cancel_and_expiry_reject_in_flight_proofs() {
        let pairing = Pairing::new("a".repeat(64));
        pairing.open().unwrap();
        let (first, key) = attempt(&pairing, &code(&pairing));
        let (second, key2) = attempt(&pairing, &code(&pairing));
        assert!(
            pairing
                .complete(
                    first,
                    &forkyard_pairing::client_proof(&key),
                    &[1; 32],
                    Instant::now()
                )
                .is_ok()
        );
        assert!(matches!(pairing.status(), PairingStatus::Paired));
        assert!(
            pairing
                .complete(
                    second,
                    &forkyard_pairing::client_proof(&key2),
                    &[1; 32],
                    Instant::now()
                )
                .is_err()
        );
        for action in [0, 1, 2] {
            pairing.open().unwrap();
            let (pending, key) = attempt(&pairing, &code(&pairing));
            let now = match action {
                0 => {
                    pairing.open().unwrap();
                    Instant::now()
                }
                1 => {
                    pairing.cancel();
                    Instant::now()
                }
                _ => Instant::now() + LIFETIME,
            };
            assert!(
                pairing
                    .complete(
                        pending,
                        &forkyard_pairing::client_proof(&key),
                        &[1; 32],
                        now
                    )
                    .is_err()
            );
        }
    }
}
