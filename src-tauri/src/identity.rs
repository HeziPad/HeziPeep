//! Per-device identity: an Ed25519 keypair stored in the app config dir.
//! The device id is derived from the public key, so it is stable and unique.
//!
//! It can be backed up to a file and restored after a reinstall (or onto a replacement
//! computer), so the computer stays "the same person" to everyone else. The backup holds
//! the secret key in plain form: whoever has it can appear as this computer.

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

/// A backup file.
#[derive(Serialize, Deserialize)]
struct Backup {
    hezipeep_identity: u32,
    id: String,
    /// The name this computer had, for the user's benefit.
    #[serde(default)]
    name: String,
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

impl Identity {
    /// Write a backup of this identity to `path`.
    pub fn export(&self, path: &Path, name: &str) -> Result<()> {
        let b = Backup { hezipeep_identity: 1, id: self.id.clone(), name: name.to_string(), secret_key: hex::encode(self.key.to_bytes()) };
        write_private(path, serde_json::to_string_pretty(&b)?.as_bytes()).context("saving the backup")?;
        Ok(())
    }
}

/// Make the identity in backup file `path` this computer's identity (in `dir`), keeping
/// the current one as `identity.json.old`. Takes effect on the next start. Returns its id.
pub fn import(dir: &Path, path: &Path) -> Result<String> {
    let text = std::fs::read_to_string(path).context("reading the backup")?;
    let b: Backup = serde_json::from_str(&text).map_err(|_| anyhow!("This isn't a HeziPeep identity backup."))?;
    if b.hezipeep_identity != 1 {
        return Err(anyhow!("This backup is from a newer HeziPeep."));
    }
    let key = parse(&serde_json::to_string(&Stored { secret_key: b.secret_key.clone() })?)
        .map_err(|_| anyhow!("The backup is damaged."))?;
    let id = device_id(&key.verifying_key().to_bytes());
    if id != b.id {
        return Err(anyhow!("The backup is damaged (its key doesn't match its id)."));
    }
    std::fs::create_dir_all(dir)?;
    let current = dir.join(FILE);
    if current.exists() {
        std::fs::copy(&current, dir.join("identity.json.old")).context("keeping the current identity")?;
    }
    let json = serde_json::to_string(&Stored { secret_key: b.secret_key })?;
    write_private(&current, json.as_bytes()).context("saving identity")?;
    Ok(id)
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

    #[test]
    fn backup_and_restore() {
        let base = std::env::temp_dir().join(format!("hezipeep-id-backup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (old_pc, new_pc) = (base.join("old"), base.join("new"));
        let a = Identity::load_or_create(&old_pc).unwrap();
        let file = base.join("backup.json");
        a.export(&file, "Desk").unwrap();

        // A reinstalled computer starts with a fresh identity, then restores the backup.
        let fresh = Identity::load_or_create(&new_pc).unwrap();
        assert_ne!(fresh.id, a.id);
        assert_eq!(import(&new_pc, &file).unwrap(), a.id);
        let restored = Identity::load_or_create(&new_pc).unwrap();
        assert_eq!((restored.id, restored.fingerprint), (a.id.clone(), a.fingerprint.clone()));
        assert!(new_pc.join("identity.json.old").exists(), "the replaced identity is kept");

        // Junk and tampered files are refused.
        std::fs::write(base.join("junk.json"), "{}").unwrap();
        assert!(import(&new_pc, &base.join("junk.json")).is_err());
        let text = std::fs::read_to_string(&file).unwrap().replace(&a.id, "0000000000000000");
        std::fs::write(base.join("bad.json"), text).unwrap();
        assert!(import(&new_pc, &base.join("bad.json")).is_err());
        std::fs::remove_dir_all(&base).unwrap();
    }
}
