//! Per-device identity: an Ed25519 keypair stored in the app config dir.
//! The device id is derived from the public key, so it is stable and unique.

use anyhow::{anyhow, Context, Result};
use ed25519_dalek::SigningKey;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::Path;

const FILE: &str = "identity.json";

#[derive(Serialize, Deserialize)]
struct Stored {
    secret_key: String,
}

pub struct Identity {
    #[allow(dead_code)] // used by the QUIC transport (milestone 3)
    pub key: SigningKey,
    pub id: String,
    pub fingerprint: String,
}

impl Identity {
    pub fn load_or_create(dir: &Path) -> Result<Self> {
        let path = dir.join(FILE);
        let key = match std::fs::read_to_string(&path) {
            Ok(text) => match parse(&text) {
                Ok(k) => k,
                Err(e) => {
                    // Keep the broken file for inspection and start fresh.
                    log::warn!("identity file unreadable ({e}); creating a new identity");
                    let _ = std::fs::rename(&path, dir.join("identity.json.bad"));
                    create(dir)?
                }
            },
            Err(_) => create(dir)?,
        };
        let pk = key.verifying_key().to_bytes();
        Ok(Self {
            id: device_id(&pk),
            fingerprint: fingerprint(&pk),
            key,
        })
    }
}

fn parse(text: &str) -> Result<SigningKey> {
    let s: Stored = serde_json::from_str(text)?;
    let bytes: [u8; 32] = hex::decode(s.secret_key)?
        .try_into()
        .map_err(|_| anyhow!("wrong key length"))?;
    Ok(SigningKey::from_bytes(&bytes))
}

fn create(dir: &Path) -> Result<SigningKey> {
    let mut b = [0u8; 32];
    getrandom::fill(&mut b).map_err(|e| anyhow!("random generator failed: {e}"))?;
    std::fs::create_dir_all(dir)?;
    let json = serde_json::to_string(&Stored { secret_key: hex::encode(b) })?;
    write_private(&dir.join(FILE), json.as_bytes()).context("saving identity")?;
    Ok(SigningKey::from_bytes(&b))
}

#[cfg(unix)]
fn write_private(path: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    f.write_all(data)
}

#[cfg(not(unix))]
fn write_private(path: &Path, data: &[u8]) -> std::io::Result<()> {
    std::fs::write(path, data)
}

/// 16 hex chars identifying a device.
pub fn device_id(public_key: &[u8; 32]) -> String {
    hex::encode(&Sha256::digest(public_key)[..8])
}

/// Short human-checkable fingerprint, e.g. `A1B2-C3D4-E5F6-0718-293A`.
pub fn fingerprint(public_key: &[u8; 32]) -> String {
    let h = hex::encode_upper(&Sha256::digest(public_key)[..10]);
    h.as_bytes()
        .chunks(4)
        .map(|c| std::str::from_utf8(c).unwrap())
        .collect::<Vec<_>>()
        .join("-")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_persists() {
        let dir = std::env::temp_dir().join(format!("hezipeep-id-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let a = Identity::load_or_create(&dir).unwrap();
        let b = Identity::load_or_create(&dir).unwrap();
        assert_eq!(a.id, b.id);
        assert_eq!(a.id.len(), 16);
        assert_eq!(a.fingerprint.len(), 24);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
