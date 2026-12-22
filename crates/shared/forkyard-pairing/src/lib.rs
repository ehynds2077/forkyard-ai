//! Shared pairing primitives. SPAKE2 binds the short code to the TLS leaf
//! fingerprint, then confirms the client before releasing encrypted credentials.
#![deny(unsafe_code)]

use aes_gcm::{
    Aes256Gcm, KeyInit, Nonce,
    aead::{Aead, Payload},
};
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use rand::{Rng, RngCore, rngs::OsRng};
use sha2::Sha256;
use spake2::{Ed25519Group, Identity, Password, Spake2};
use zeroize::Zeroizing;

pub const CONTEXT: &[u8] = b"forkyard-pairing-v1";
pub type Exchange = Spake2<Ed25519Group>;

pub fn random_code() -> String {
    format!("{:06}", OsRng.gen_range(0..1_000_000u32))
}

pub fn start(code: &str, certificate_sha256: &[u8; 32], client: bool) -> (Exchange, Vec<u8>) {
    let phone = Identity::new(b"forkyard-pairing-v1/phone");
    let mut desktop = b"forkyard-pairing-v1/desktop/".to_vec();
    desktop.extend_from_slice(certificate_sha256);
    let desktop = Identity::new(&desktop);
    if client {
        Exchange::start_a(&Password::new(code.as_bytes()), &phone, &desktop)
    } else {
        Exchange::start_b(&Password::new(code.as_bytes()), &phone, &desktop)
    }
}

fn derive(key: &[u8], label: &[u8]) -> Zeroizing<[u8; 32]> {
    let mut output = Zeroizing::new([0; 32]);
    Hkdf::<Sha256>::new(Some(CONTEXT), key)
        .expand(label, output.as_mut())
        .expect("valid HKDF length");
    output
}

pub fn client_proof(key: &[u8]) -> [u8; 32] {
    let proof_key = derive(key, b"client-proof");
    let mut mac =
        <Hmac<Sha256> as Mac>::new_from_slice(proof_key.as_ref()).expect("valid HMAC key");
    mac.update(CONTEXT);
    mac.finalize().into_bytes().into()
}

pub fn verify_client(key: &[u8], proof: &[u8]) -> bool {
    let proof_key = derive(key, b"client-proof");
    let mut mac =
        <Hmac<Sha256> as Mac>::new_from_slice(proof_key.as_ref()).expect("valid HMAC key");
    mac.update(CONTEXT);
    mac.verify_slice(proof).is_ok()
}

pub fn seal_credentials(key: &[u8], credentials: &[u8]) -> Result<Vec<u8>, aes_gcm::Error> {
    let encryption_key = derive(key, b"credentials");
    let cipher = Aes256Gcm::new_from_slice(encryption_key.as_ref()).expect("valid AES key");
    let mut nonce = [0u8; 12];
    OsRng.fill_bytes(&mut nonce);
    let ciphertext = cipher.encrypt(
        Nonce::from_slice(&nonce),
        Payload {
            msg: credentials,
            aad: CONTEXT,
        },
    )?;
    Ok([nonce.as_slice(), ciphertext.as_slice()].concat())
}

#[cfg(feature = "ffi")]
#[allow(unsafe_code)] // Required only for the three unique no_mangle exports.
mod ffi;

#[cfg(test)]
mod tests {
    use super::*;
    fn keys(code: &str, pin: [u8; 32]) -> (Vec<u8>, Vec<u8>) {
        let (a, am) = start(code, &pin, true);
        let (b, bm) = start("012345", &[7; 32], false);
        (a.finish(&bm).unwrap(), b.finish(&am).unwrap())
    }
    #[test]
    fn authenticates_code_and_certificate_before_credentials() {
        let (a, b) = keys("012345", [7; 32]);
        assert_eq!(a, b);
        assert!(verify_client(&b, &client_proof(&a)));
        let encrypted = seal_credentials(&b, b"private credential").unwrap();
        let key = derive(&a, b"credentials");
        let cipher = Aes256Gcm::new_from_slice(key.as_ref()).unwrap();
        let open = |bytes: &[u8]| {
            cipher.decrypt(
                Nonce::from_slice(&bytes[..12]),
                Payload {
                    msg: &bytes[12..],
                    aad: CONTEXT,
                },
            )
        };
        assert_eq!(open(&encrypted).unwrap(), b"private credential");
        let mut tampered = encrypted;
        *tampered.last_mut().unwrap() ^= 1;
        assert!(open(&tampered).is_err());
        for (code, pin) in [("012346", [7; 32]), ("012345", [8; 32])] {
            let (a, b) = keys(code, pin);
            assert!(!verify_client(&b, &client_proof(&a)));
        }
        assert!(!verify_client(&b, &[]));
    }
}
