//! Profile pictures.
//!
//! Beacons carry only a key: `b:<name>` is one of the UI's built-in pictures, `c:<hash>` a custom
//! one (first 16 bytes of the image's SHA-256, hex). Custom pictures are fetched from the peer with
//! `GetAvatar` when first needed, checked against the hash and cached in `avatars/`. Any cached
//! picture is served to whoever asks, so a picture can also come from someone else who has it.

use crate::transport::{Request, Response, Transport};
use anyhow::{bail, Context, Result};
use base64::Engine as _;
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::time::Duration;

/// Largest picture accepted (the UI makes ~20 KB JPEGs of 256×256).
pub const MAX_BYTES: usize = 128 * 1024;
const FETCH_TIMEOUT: Duration = Duration::from_secs(10);

pub fn valid_color(c: &str) -> bool {
    c.is_empty() || (c.len() == 7 && c.starts_with('#') && c[1..].bytes().all(|b| b.is_ascii_hexdigit()))
}

pub fn valid_avatar(a: &str) -> bool {
    if a.is_empty() {
        return true;
    }
    if let Some(name) = a.strip_prefix("b:") {
        return (1..=24).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    }
    custom_hash(a).is_some()
}

/// The hash part of a custom picture key.
fn custom_hash(key: &str) -> Option<&str> {
    key.strip_prefix("c:").filter(|h| h.len() == 32 && h.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
}

fn key_of(bytes: &[u8]) -> String {
    format!("c:{}", hex::encode(&Sha256::digest(bytes)[..16]))
}

/// PNG, JPEG, WebP or GIF, by their first bytes.
fn looks_like_image(b: &[u8]) -> bool {
    b.starts_with(b"\x89PNG\r\n\x1a\n")
        || b.starts_with(&[0xff, 0xd8, 0xff])
        || (b.len() > 12 && &b[..4] == b"RIFF" && &b[8..12] == b"WEBP")
        || b.starts_with(b"GIF8")
}

#[derive(Clone)]
pub struct Profiles {
    dir: PathBuf,
    transport: Transport,
}

impl Profiles {
    pub fn new(dir: PathBuf, transport: Transport) -> Self {
        Self { dir, transport }
    }

    fn path(&self, key: &str) -> Option<PathBuf> {
        custom_hash(key).map(|h| self.dir.join(h))
    }

    /// Keep our own new picture; returns its key for the settings.
    pub fn save_own(&self, bytes: &[u8]) -> Result<String> {
        if bytes.len() > MAX_BYTES {
            bail!("The picture is too big (at most {} KB).", MAX_BYTES / 1024);
        }
        if !looks_like_image(bytes) {
            bail!("That isn't a picture HeziPeep can use.");
        }
        let key = key_of(bytes);
        std::fs::create_dir_all(&self.dir)?;
        std::fs::write(self.path(&key).unwrap(), bytes).context("couldn't save the picture")?;
        Ok(key)
    }

    fn cached(&self, key: &str) -> Option<Vec<u8>> {
        std::fs::read(self.path(key)?).ok()
    }

    /// Answer to `GetAvatar` (a small file read; handlers must not block for long).
    pub fn serve(&self, key: &str) -> Response {
        match self.cached(key) {
            Some(b) => Response::Avatar { data: base64::engine::general_purpose::STANDARD.encode(b) },
            None => Response::Error { message: "no such picture".into() },
        }
    }

    /// The picture for `key`, fetched from `peer_id` if we don't have it yet.
    pub async fn image(&self, key: &str, peer_id: Option<&str>) -> Result<Vec<u8>> {
        let path = self.path(key).context("not a custom picture")?;
        if let Some(b) = self.cached(key) {
            return Ok(b);
        }
        let peer_id = peer_id.context("picture not available")?;
        let resp = tokio::time::timeout(FETCH_TIMEOUT, self.transport.request(peer_id, &Request::GetAvatar { key: key.into() }))
            .await
            .context("fetching the picture timed out")??;
        let Response::Avatar { data } = resp else { bail!("the peer has no picture") };
        let bytes = base64::engine::general_purpose::STANDARD.decode(data)?;
        if bytes.len() > MAX_BYTES || !looks_like_image(&bytes) || key_of(&bytes) != key {
            bail!("the peer sent a wrong picture");
        }
        std::fs::create_dir_all(&self.dir)?;
        // Write then rename, so a half-written file is never served.
        let tmp = path.with_extension("part");
        std::fs::write(&tmp, &bytes)?;
        std::fs::rename(&tmp, &path)?;
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_and_colors() {
        assert!(valid_color("") && valid_color("#12abEF"));
        assert!(!valid_color("12abef") && !valid_color("#12abeg") && !valid_color("#12abef0"));
        assert!(valid_avatar("") && valid_avatar("b:fox") && valid_avatar("b:little-owl2"));
        assert!(!valid_avatar("b:") && !valid_avatar("b:Fox") && !valid_avatar("x:fox"));
        let k = key_of(b"hello");
        assert!(valid_avatar(&k));
        assert!(!valid_avatar(&k.to_uppercase()) && !valid_avatar(&k[..20]));
        assert!(!valid_avatar("c:../../../../etc/passwd0000000000"));
    }
}
