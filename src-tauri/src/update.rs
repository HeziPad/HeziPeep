//! Updates over the LAN: a computer holding a newer HeziPeep installer passes it to the
//! others, so updates spread without internet.
//!
//! Only installers signed with the release key are kept, offered or installed. The key's
//! public half is built in (`update.pub`); the private half signs releases in CI. A `.sig`
//! file (minisign, as made by `tauri signer sign`) names the installer it is for, and that
//! name carries the version: `HeziPeep_<version>_x64-setup.exe`. A computer keeps only the
//! newest verified installer (in `updates/` in its data folder) and announces its version
//! in discovery beacons. Others fetch it over a `KIND_UPDATE` stream: request `{version}`
//! (u32-length JSON), reply `[sig len u32][sig][size u64][bytes]`.
//!
//! Windows installs it (passive, then restarts the app); other systems only pass it on.

use crate::discovery::Discovery;
use crate::transport::{Transport, KIND_UPDATE};
use anyhow::{anyhow, bail, Context, Result};
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::time::timeout;

/// The release signing key (base64 of the minisign public key file).
pub const RELEASE_KEY: &str = include_str!("../update.pub");
const MAX_SIZE: u64 = 64 << 20;
const MAX_SIG: usize = 4096;
const MAX_HEADER: usize = 1024;
#[cfg(not(test))]
const CHECK_EVERY: Duration = Duration::from_secs(20);
#[cfg(test)]
const CHECK_EVERY: Duration = Duration::from_secs(2);
const HEADER_TIMEOUT: Duration = Duration::from_secs(10);
const IDLE_TIMEOUT: Duration = Duration::from_secs(30);
const CHUNK: usize = 256 * 1024;

/// `x.y.z` → comparable numbers.
pub fn parse_version(v: &str) -> Option<(u64, u64, u64)> {
    let mut it = v.split('.').map(|p| p.parse::<u64>().ok());
    let r = (it.next()??, it.next()??, it.next()??);
    it.next().is_none().then_some(r)
}

fn newer(a: &str, than: &str) -> bool {
    match (parse_version(a), parse_version(than)) {
        (Some(a), Some(b)) => a > b,
        _ => false,
    }
}

pub fn file_name(version: &str) -> String {
    format!("HeziPeep_{version}_x64-setup.exe")
}

/// Check an installer against its `.sig` file (base64 text, as `tauri signer sign` writes
/// it). Returns the version it is signed as.
pub fn verify(key_b64: &str, installer: &[u8], sig_b64: &str) -> Result<String> {
    let decode = |s: &str| -> Result<String> { Ok(String::from_utf8(STANDARD.decode(s.trim())?)?) };
    let key = minisign_verify::PublicKey::decode(&decode(key_b64).context("bad key")?).map_err(|e| anyhow!("bad key: {e}"))?;
    let sig = minisign_verify::Signature::decode(&decode(sig_b64).map_err(|_| anyhow!("The .sig file is damaged."))?)
        .map_err(|_| anyhow!("The .sig file is damaged."))?;
    key.verify(installer, &sig, false).map_err(|_| anyhow!("The installer's signature doesn't check out."))?;
    // The signed comment names the file, and so the version: "timestamp:…\tfile:NAME".
    let name = sig
        .trusted_comment()
        .split('\t')
        .find_map(|p| p.strip_prefix("file:"))
        .ok_or_else(|| anyhow!("The signature doesn't name an installer."))?;
    let version = name
        .strip_prefix("HeziPeep_")
        .and_then(|r| r.strip_suffix("_x64-setup.exe"))
        .filter(|v| parse_version(v).is_some())
        .ok_or_else(|| anyhow!("That's not a HeziPeep Windows installer."))?;
    Ok(version.to_string())
}

#[derive(Clone, Debug, Serialize)]
pub struct UpdateView {
    /// The running version.
    pub current: String,
    /// The newest installer this computer holds (and shares).
    pub held: Option<String>,
    /// Who it came from: a computer's id, or none if loaded from a file.
    pub from: Option<String>,
    /// It's newer than the running version and this system can install it.
    pub can_install: bool,
}

pub type OnUpdate = Arc<dyn Fn(&UpdateView) + Send + Sync>;

struct Held {
    version: String,
    path: PathBuf,
    sig: String,
    from: Option<String>,
}

struct Inner {
    dir: PathBuf,
    key: String,
    current: String,
    transport: Transport,
    disc: Discovery,
    held: Mutex<Option<Held>>,
    fetching: AtomicBool,
    on_update: OnUpdate,
}

#[derive(Clone)]
pub struct Updates(Arc<Inner>);

#[derive(Serialize, Deserialize)]
struct Header {
    version: String,
}

impl Updates {
    /// `dir`: where installers are kept. `key`: the release key; `current`: our version.
    pub fn new(dir: PathBuf, key: String, current: String, transport: Transport, disc: Discovery, on_update: OnUpdate) -> Self {
        let u = Self(Arc::new(Inner {
            dir,
            key,
            current,
            transport,
            disc,
            held: Mutex::new(None),
            fetching: AtomicBool::new(false),
            on_update,
        }));
        if let Err(e) = u.load_existing() {
            log::warn!("can't read stored updates: {e:#}");
        }
        u
    }

    /// Pick up the installer kept from earlier (the newest one that still verifies).
    fn load_existing(&self) -> Result<()> {
        let Ok(entries) = std::fs::read_dir(&self.0.dir) else { return Ok(()) };
        let mut best: Option<(String, PathBuf, String)> = None;
        for e in entries.flatten() {
            let path = e.path();
            if path.extension().is_none_or(|x| x != "exe") {
                continue;
            }
            let (Ok(bytes), Ok(sig)) = (std::fs::read(&path), std::fs::read_to_string(sig_path(&path))) else { continue };
            match verify(&self.0.key, &bytes, &sig) {
                Ok(v) if best.as_ref().is_none_or(|(b, _, _)| newer(&v, b)) => best = Some((v, path, sig)),
                Ok(_) => {}
                Err(e) => log::warn!("ignoring stored update {}: {e:#}", path.display()),
            }
        }
        if let Some((version, path, sig)) = best {
            self.set_held(Held { version, path, sig, from: None });
        }
        Ok(())
    }

    fn set_held(&self, h: Held) {
        let version = h.version.clone();
        // Only the newest is kept.
        if let Some(old) = self.0.held.lock().unwrap().replace(h) {
            if old.version != version {
                let _ = std::fs::remove_file(sig_path(&old.path));
                let _ = std::fs::remove_file(&old.path);
            }
        }
        self.0.disc.set_update(Some(version));
        (self.0.on_update)(&self.view());
    }

    pub fn view(&self) -> UpdateView {
        let held = self.0.held.lock().unwrap();
        let version = held.as_ref().map(|h| h.version.clone());
        UpdateView {
            current: self.0.current.clone(),
            can_install: cfg!(windows) && version.as_deref().is_some_and(|v| newer(v, &self.0.current)),
            from: held.as_ref().and_then(|h| h.from.clone()),
            held: version,
        }
    }

    fn held_version(&self) -> Option<String> {
        self.0.held.lock().unwrap().as_ref().map(|h| h.version.clone())
    }

    /// Store a verified installer (and its `.sig`) as the one we hold.
    async fn keep(&self, version: &str, installer: &Path, sig: &str, from: Option<String>) -> Result<()> {
        tokio::fs::create_dir_all(&self.0.dir).await?;
        let dest = self.0.dir.join(file_name(version));
        if installer != dest {
            tokio::fs::copy(installer, &dest).await.context("saving the installer")?;
        }
        tokio::fs::write(sig_path(&dest), sig).await?;
        self.set_held(Held { version: version.to_string(), path: dest, sig: sig.to_string(), from });
        Ok(())
    }

    /// The user picked an installer file (its `.sig` must be next to it).
    pub async fn load_file(&self, path: &Path) -> Result<UpdateView> {
        let sig = tokio::fs::read_to_string(sig_path(path))
            .await
            .map_err(|_| anyhow!("Put the matching .sig file (from the same release) next to the installer."))?;
        let bytes = tokio::fs::read(path).await.context("reading the installer")?;
        let version = verify(&self.0.key, &bytes, &sig)?;
        if newer(&self.0.current, &version) {
            bail!("That's version {version}, older than the one running ({}).", self.0.current);
        }
        if let Some(h) = self.held_version() {
            if !newer(&version, &h) {
                bail!("This computer already has version {h} to share.");
            }
        }
        self.keep(&version, path, &sig, None).await?;
        Ok(self.view())
    }

    /// Look for computers offering a newer installer, now and then.
    pub fn start(&self) {
        let u = self.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(CHECK_EVERY).await;
                u.check().await;
            }
        });
    }

    async fn check(&self) {
        let have = self.held_version().unwrap_or_else(|| self.0.current.clone());
        let best = self
            .0
            .disc
            .peers()
            .into_iter()
            .filter(|p| p.online)
            .filter_map(|p| p.update.clone().filter(|v| newer(v, &have)).map(|v| (v, p.id)))
            .max_by(|a, b| parse_version(&a.0).cmp(&parse_version(&b.0)));
        let Some((version, peer)) = best else { return };
        if self.0.fetching.swap(true, Ordering::SeqCst) {
            return;
        }
        log::info!("fetching update {version} from {peer}");
        match self.fetch(&peer, &version).await {
            Ok(()) => log::info!("update {version} received from {peer}"),
            Err(e) => log::info!("fetching update {version} from {peer} failed: {e:#}"),
        }
        self.0.fetching.store(false, Ordering::SeqCst);
    }

    async fn fetch(&self, peer: &str, version: &str) -> Result<()> {
        tokio::fs::create_dir_all(&self.0.dir).await?;
        let part = self.0.dir.join(format!("{}.part", file_name(version)));
        let (mut send, mut recv) = self.0.transport.open_stream(peer, KIND_UPDATE).await?;
        let h = serde_json::to_vec(&Header { version: version.to_string() })?;
        send.write_all(&(h.len() as u32).to_be_bytes()).await?;
        send.write_all(&h).await?;
        send.finish()?;

        let (sig, size) = timeout(HEADER_TIMEOUT, async {
            let mut n = [0u8; 4];
            recv.read_exact(&mut n).await?;
            let n = u32::from_be_bytes(n) as usize;
            if n > MAX_SIG {
                bail!("signature too large");
            }
            let mut sig = vec![0u8; n];
            recv.read_exact(&mut sig).await?;
            let mut size = [0u8; 8];
            recv.read_exact(&mut size).await?;
            Ok((String::from_utf8(sig)?, u64::from_be_bytes(size)))
        })
        .await
        .map_err(|_| anyhow!("no answer"))??;
        if size > MAX_SIZE {
            bail!("installer too large ({size} bytes)");
        }
        let mut file = tokio::fs::File::create(&part).await?;
        let mut got = 0u64;
        while got < size {
            match timeout(IDLE_TIMEOUT, recv.read_chunk(CHUNK, true)).await.map_err(|_| anyhow!("stalled"))?? {
                Some(c) => {
                    got += c.bytes.len() as u64;
                    if got > size {
                        bail!("more data than announced");
                    }
                    file.write_all(&c.bytes).await?;
                }
                None => break,
            }
        }
        file.flush().await?;
        drop(file);
        if got != size {
            let _ = tokio::fs::remove_file(&part).await;
            bail!("ended early ({got} of {size} bytes)");
        }
        let bytes = tokio::fs::read(&part).await?;
        let checked = verify(&self.0.key, &bytes, &sig);
        let result = match checked {
            Ok(v) if v == version => {
                let dest = self.0.dir.join(file_name(version));
                tokio::fs::rename(&part, &dest).await?;
                self.keep(version, &dest, &sig, Some(peer.to_string())).await
            }
            Ok(v) => Err(anyhow!("they sent version {v}, not {version}")),
            Err(e) => Err(e),
        };
        let _ = tokio::fs::remove_file(&part).await;
        result
    }

    /// Another computer fetches our installer.
    pub async fn serve(self, from: String, mut send: quinn::SendStream, mut recv: quinn::RecvStream) -> Result<()> {
        let h: Header = timeout(HEADER_TIMEOUT, async {
            let mut n = [0u8; 4];
            recv.read_exact(&mut n).await?;
            let n = u32::from_be_bytes(n) as usize;
            if n > MAX_HEADER {
                bail!("header too large");
            }
            let mut h = vec![0u8; n];
            recv.read_exact(&mut h).await?;
            Ok(serde_json::from_slice(&h)?)
        })
        .await
        .map_err(|_| anyhow!("no request"))??;
        let found = {
            let held = self.0.held.lock().unwrap();
            held.as_ref().filter(|x| x.version == h.version).map(|x| (x.path.clone(), x.sig.clone()))
        };
        let Some((path, sig)) = found else {
            let _ = send.reset(0u32.into());
            return Ok(());
        };
        log::info!("sending update {} to {from}", h.version);
        let bytes = tokio::fs::read(&path).await?;
        send.write_all(&(sig.len() as u32).to_be_bytes()).await?;
        send.write_all(sig.as_bytes()).await?;
        send.write_all(&(bytes.len() as u64).to_be_bytes()).await?;
        send.write_all(&bytes).await?;
        send.finish()?;
        let _ = timeout(IDLE_TIMEOUT, send.stopped()).await;
        Ok(())
    }

    /// Run the newer installer: passive (a progress bar), and it restarts HeziPeep.
    pub fn install(&self) -> Result<()> {
        let path = {
            let held = self.0.held.lock().unwrap();
            match held.as_ref() {
                Some(h) if newer(&h.version, &self.0.current) => h.path.clone(),
                _ => bail!("There's no newer version to install."),
            }
        };
        run_installer(&path)
    }
}

fn sig_path(installer: &Path) -> PathBuf {
    let mut s = installer.as_os_str().to_owned();
    s.push(".sig");
    PathBuf::from(s)
}

#[cfg(windows)]
fn run_installer(path: &Path) -> Result<()> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    // `start` goes through the shell, which shows the administrator prompt the installer needs.
    std::process::Command::new("cmd")
        .args(["/C", "start", ""])
        .arg(path)
        .args(["/P", "/R"])
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .context("starting the installer")?;
    Ok(())
}

#[cfg(not(windows))]
fn run_installer(_: &Path) -> Result<()> {
    bail!("Updates can be installed this way on Windows only. Download the new version for this system instead.")
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub const TEST_KEY: &str = include_str!("update_fixtures/test.pub");
    pub const NEW: &[u8] = include_bytes!("update_fixtures/HeziPeep_9.9.9_x64-setup.exe");
    pub const NEW_SIG: &str = include_str!("update_fixtures/HeziPeep_9.9.9_x64-setup.exe.sig");
    const OLD: &[u8] = include_bytes!("update_fixtures/HeziPeep_0.0.1_x64-setup.exe");
    const OLD_SIG: &str = include_str!("update_fixtures/HeziPeep_0.0.1_x64-setup.exe.sig");

    /// Check a downloaded release against the built-in release key:
    /// HEZIPEEP_VERIFY=path/to/HeziPeep_x.y.z_x64-setup.exe cargo test verify_release -- --ignored --nocapture
    #[test]
    #[ignore]
    fn verify_release() {
        let exe = std::env::var("HEZIPEEP_VERIFY").expect("set HEZIPEEP_VERIFY to the installer path");
        let bytes = std::fs::read(&exe).unwrap();
        let sig = std::fs::read_to_string(format!("{exe}.sig")).unwrap();
        println!("verified as version {}", verify(RELEASE_KEY, &bytes, &sig).unwrap());
    }

    #[test]
    fn versions() {
        assert!(newer("0.3.0", "0.2.9") && newer("1.0.0", "0.99.99") && !newer("0.3.0", "0.3.0"));
        assert!(parse_version("1.2").is_none() && parse_version("1.2.3.4").is_none() && parse_version("a.b.c").is_none());
    }

    #[test]
    fn only_signed_installers_verify() {
        assert_eq!(verify(TEST_KEY, NEW, NEW_SIG).unwrap(), "9.9.9");
        assert_eq!(verify(TEST_KEY, OLD, OLD_SIG).unwrap(), "0.0.1");
        let mut tampered = NEW.to_vec();
        tampered[0] ^= 1;
        assert!(verify(TEST_KEY, &tampered, NEW_SIG).is_err(), "changed installer");
        assert!(verify(TEST_KEY, NEW, OLD_SIG).is_err(), "someone else's signature");
        assert!(verify(RELEASE_KEY, NEW, NEW_SIG).is_err(), "signed with another key");
        assert!(verify(TEST_KEY, NEW, "garbage").is_err());
    }
}
