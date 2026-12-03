//! File transfer.
//!
//! 1. The sender offers a file (RPC `FileOffer`); offers to offline peers wait in a queue.
//! 2. The receiver accepts and opens a `KIND_FILE` stream with `{id, offset}`; the sender
//!    streams the file from that offset. Data is written to a `.part` file.
//! 3. When all bytes are in, the receiver renames the file and sends a one-byte ack.
//! If the connection drops, the receiver resumes from the size of its `.part` file.

use crate::discovery::Discovery;
use crate::store::{now_ms, Store, Transfer};
use crate::transport::{Request, Response, Transport, KIND_FILE};
use anyhow::{anyhow, bail, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::SeekFrom;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt, BufWriter};
use tokio::time::timeout;

const CHUNK: usize = 256 * 1024;
const PROGRESS_EVERY: Duration = Duration::from_millis(250);
const RETRY_EVERY: Duration = Duration::from_secs(3);
const ACK_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_HEADER: usize = 4096;
const HEADER_TIMEOUT: Duration = Duration::from_secs(10);
/// A download with no data for this long is treated as interrupted (it resumes later).
const IDLE_TIMEOUT: Duration = Duration::from_secs(30);

// Stream reset/stop codes.
const CODE_CANCELED: u32 = 1;
const CODE_UNAVAILABLE: u32 = 2;
const CODE_UNKNOWN: u32 = 3;

pub type OnTransfer = Arc<dyn Fn(&Transfer) + Send + Sync>;

#[derive(Serialize, Deserialize)]
struct Header {
    id: String,
    offset: u64,
}

struct Inner {
    store: Arc<Store>,
    transport: Transport,
    disc: Discovery,
    me: String,
    on_transfer: OnTransfer,
    download_dir: Mutex<PathBuf>,
    /// Pictures up to this size are accepted without asking (0 = ask for everything).
    auto_images: std::sync::atomic::AtomicU64,
    /// Transfers with a running stream (by `key`) → their cancel flag.
    active: Mutex<HashMap<String, Arc<AtomicBool>>>,
    /// Offers being delivered right now (by `key`), so the retry loop doesn't send duplicates.
    offering: Mutex<std::collections::HashSet<String>>,
}

#[derive(Clone)]
pub struct Files(Arc<Inner>);

/// File names the chat shows as pictures.
pub fn is_picture(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    [".png", ".jpg", ".jpeg", ".gif", ".webp", ".bmp"].iter().any(|e| n.ends_with(e))
}

enum Stop {
    Canceled,
    /// Permanent failure, shown to the user.
    Failed(String),
    /// Connection trouble; try again later.
    Interrupted(anyhow::Error),
}

impl<E: Into<anyhow::Error>> From<E> for Stop {
    fn from(e: E) -> Self {
        Stop::Interrupted(e.into())
    }
}

/// A file sent to a group has the same id for every member, so running work is keyed by both.
fn key(peer_id: &str, id: &str) -> String {
    format!("{peer_id}/{id}")
}

fn new_id() -> Result<String> {
    let mut b = [0u8; 8];
    getrandom::fill(&mut b).map_err(|e| anyhow!("random generator failed: {e}"))?;
    Ok(hex::encode(b))
}

/// A file name that is safe to create on Linux, Windows and macOS.
pub fn safe_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or("");
    let mut s: String = base.chars().filter(|c| !c.is_control() && !r#"<>:"|?*"#.contains(*c)).collect();
    s = s.trim().trim_end_matches(['.', ' ']).to_string();
    if s.is_empty() {
        s = "file".into();
    }
    let stem = s.split('.').next().unwrap_or("").to_ascii_uppercase();
    let reserved = ["CON", "PRN", "AUX", "NUL"].contains(&stem.as_str())
        || ((stem.starts_with("COM") || stem.starts_with("LPT")) && stem.len() == 4 && stem.as_bytes()[3].is_ascii_digit());
    if reserved {
        s = format!("_{s}");
    }
    if s.chars().count() > 200 {
        let ext = Path::new(&s).extension().map(|e| e.to_string_lossy().to_string()).filter(|e| e.len() <= 16);
        let keep: String = s.chars().take(180).collect();
        s = match ext {
            Some(e) => format!("{keep}.{e}"),
            None => keep,
        };
    }
    s
}

/// `dir/name`, or `dir/name (1).ext`, `(2)`, … if that exists.
pub fn unique_path(dir: &Path, name: &str) -> PathBuf {
    let first = dir.join(name);
    if !first.exists() {
        return first;
    }
    let p = Path::new(name);
    let stem = p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| name.to_string());
    let ext = p.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    (1..)
        .map(|i| dir.join(format!("{stem} ({i}){ext}")))
        .find(|c| !c.exists())
        .expect("some name is free")
}

fn part_path(dir: &Path, name: &str, id: &str) -> PathBuf {
    dir.join(format!("{}.{}.part", name, &id[..id.len().min(8)]))
}

impl Files {
    pub fn new(store: Arc<Store>, transport: Transport, disc: Discovery, me: String, download_dir: PathBuf, on_transfer: OnTransfer) -> Self {
        Self(Arc::new(Inner {
            store,
            transport,
            disc,
            me,
            on_transfer,
            download_dir: Mutex::new(download_dir),
            auto_images: std::sync::atomic::AtomicU64::new(0),
            active: Mutex::default(),
            offering: Mutex::default(),
        }))
    }

    /// Accept pictures up to `max` bytes by themselves (0 = off).
    pub fn set_auto_accept_images(&self, max: u64) {
        self.0.auto_images.store(max, Ordering::Relaxed);
    }

    pub fn set_download_dir(&self, dir: PathBuf) {
        *self.0.download_dir.lock().unwrap() = dir;
    }

    /// Start the loop that delivers queued offers and resumes interrupted downloads.
    pub fn start(&self) {
        let f = self.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(RETRY_EVERY).await;
                for t in f.0.store.transfers_with_status(true, "pending").unwrap_or_default() {
                    if f.0.disc.is_online(&t.peer_id) {
                        tokio::spawn(f.clone().offer(t.peer_id, t.id));
                    }
                }
                for t in f.0.store.transfers_with_status(false, "transferring").unwrap_or_default() {
                    if f.0.disc.is_online(&t.peer_id) && !f.is_active(&t.peer_id, &t.id) {
                        tokio::spawn(f.clone().download(t.peer_id, t.id));
                    }
                }
            }
        });
    }

    pub fn list(&self, peer_id: &str) -> Result<Vec<Transfer>> {
        self.0.store.transfers(peer_id)
    }

    fn emit(&self, peer_id: &str, id: &str, rate: u64) {
        if let Ok(Some(mut t)) = self.0.store.transfer(peer_id, id) {
            t.rate = rate;
            (self.0.on_transfer)(&t);
        }
    }

    fn is_active(&self, peer_id: &str, id: &str) -> bool {
        self.0.active.lock().unwrap().contains_key(&key(peer_id, id))
    }

    /// Register a running stream. With `replace`, an older stream for the same transfer is stopped.
    fn activate(&self, peer_id: &str, id: &str, replace: bool) -> Option<Arc<AtomicBool>> {
        let id = &key(peer_id, id);
        let mut a = self.0.active.lock().unwrap();
        if let Some(old) = a.get(id) {
            if !replace {
                return None;
            }
            old.store(true, Ordering::SeqCst);
        }
        let flag = Arc::new(AtomicBool::new(false));
        a.insert(id.to_string(), flag.clone());
        Some(flag)
    }

    fn deactivate(&self, peer_id: &str, id: &str, flag: &Arc<AtomicBool>) {
        let id = &key(peer_id, id);
        let mut a = self.0.active.lock().unwrap();
        if a.get(id).is_some_and(|f| Arc::ptr_eq(f, flag)) {
            a.remove(id);
        }
    }

    fn cancel_active(&self, peer_id: &str, id: &str) {
        if let Some(f) = self.0.active.lock().unwrap().get(&key(peer_id, id)) {
            f.store(true, Ordering::SeqCst);
        }
    }

    // ---- sending ----

    pub fn send_paths(&self, peer_id: &str, paths: &[PathBuf]) -> Result<Vec<Transfer>> {
        self.send_to(&[peer_id.to_string()], "", paths)
    }

    /// Offer files to every member of a group. Each member downloads on its own.
    pub fn send_to_group(&self, group_id: &str, paths: &[PathBuf]) -> Result<Vec<Transfer>> {
        let g = self.0.store.group(group_id)?.ok_or_else(|| anyhow!("There's no such group."))?;
        if !crate::group::is_joined(&g, &self.0.me) {
            bail!("You're no longer in this group.");
        }
        let peers: Vec<String> = g.members.iter().filter(|m| m.joined && m.id != self.0.me).map(|m| m.id.clone()).collect();
        if peers.is_empty() {
            bail!("There's nobody else in this group.");
        }
        self.send_to(&peers, group_id, paths)
    }

    fn send_to(&self, peers: &[String], group_id: &str, paths: &[PathBuf]) -> Result<Vec<Transfer>> {
        // Check every file first so a bad one doesn't leave half the batch sent.
        let mut files = Vec::new();
        for p in paths {
            let meta = std::fs::metadata(p).map_err(|e| anyhow!("Can't read “{}”: {e}", p.display()))?;
            if meta.is_dir() {
                bail!("“{}” is a folder. Only files can be sent for now.", p.display());
            }
            let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "file".into());
            files.push((p, name, meta.len()));
        }
        let mut out = Vec::new();
        for (p, name, size) in files {
            let (id, ts) = (new_id()?, now_ms());
            for peer_id in peers {
                let t = Transfer {
                    id: id.clone(),
                    peer_id: peer_id.clone(),
                    outgoing: true,
                    name: name.clone(),
                    size,
                    bytes: 0,
                    status: "pending".into(),
                    ts,
                    path: p.to_string_lossy().to_string(),
                    error: None,
                    rate: 0,
                    group_id: group_id.to_string(),
                };
                self.0.store.insert_transfer(&t)?;
                (self.0.on_transfer)(&t);
                tokio::spawn(self.clone().offer(t.peer_id.clone(), t.id.clone()));
                out.push(t);
            }
        }
        Ok(out)
    }

    async fn offer(self, peer_id: String, id: String) {
        let k = key(&peer_id, &id);
        if !self.0.offering.lock().unwrap().insert(k.clone()) {
            return; // already being offered
        }
        self.offer_once(&peer_id, &id).await;
        self.0.offering.lock().unwrap().remove(&k);
    }

    async fn offer_once(&self, peer_id: &str, id: &str) {
        let (peer_id, id) = (peer_id.to_string(), id.to_string());
        let Ok(Some(t)) = self.0.store.transfer(&peer_id, &id) else { return };
        if t.status != "pending" {
            return;
        }
        let group_id = (!t.group_id.is_empty()).then(|| t.group_id.clone());
        let req = Request::FileOffer { id: id.clone(), name: t.name.clone(), size: t.size, group_id };
        match self.0.transport.request(&peer_id, &req).await {
            Ok(Response::Ok | Response::Have { .. } | Response::Avatar { .. }) => {
                let _ = self.0.store.transition(&peer_id, &id, &["pending"], "offered", None);
                self.emit(&peer_id, &id, 0);
            }
            // The group hasn't reached them yet: stay queued and offer again later.
            Ok(Response::Error { message }) if message == "unknown group" => log::debug!("{peer_id} doesn't know group {} yet", t.group_id),
            Ok(Response::Error { message }) => {
                let _ = self.0.store.transition(&peer_id, &id, &["pending"], "failed", Some(&message));
                self.emit(&peer_id, &id, 0);
            }
            Err(e) => log::debug!("offer to {peer_id} failed: {e:#}"),
        }
    }

    /// Serve a download stream opened by the receiver.
    pub async fn serve(self, from: String, mut send: quinn::SendStream, mut recv: quinn::RecvStream) -> Result<()> {
        let h: Header = timeout(HEADER_TIMEOUT, async {
            let mut len = [0u8; 4];
            recv.read_exact(&mut len).await?;
            let n = u32::from_be_bytes(len) as usize;
            if n > MAX_HEADER {
                bail!("header too large");
            }
            let mut h = vec![0u8; n];
            recv.read_exact(&mut h).await?;
            Ok(serde_json::from_slice(&h)?)
        })
        .await
        .map_err(|_| anyhow!("receiver sent no header"))??;

        let t = match self.0.store.transfer(&from, &h.id)? {
            Some(t) if t.outgoing && (t.status == "offered" || t.status == "transferring") && h.offset <= t.size => t,
            _ => {
                let _ = send.reset(CODE_UNKNOWN.into());
                return Ok(());
            }
        };
        let flag = self.activate(&from, &t.id, true).expect("replace always succeeds");
        let r = self.send_file(&t, h.offset, &flag, &mut send, &mut recv).await;
        self.deactivate(&from, &t.id, &flag);
        match r {
            Ok(()) => {
                self.0.store.set_transfer_bytes(&from, &t.id, t.size)?;
                self.0.store.transition(&from, &t.id, &["transferring"], "done", None)?;
            }
            Err(Stop::Canceled) => {
                let _ = send.reset(CODE_CANCELED.into());
                self.0.store.transition(&from, &t.id, &["offered", "transferring"], "canceled", None)?;
            }
            Err(Stop::Failed(msg)) => {
                let _ = send.reset(CODE_UNAVAILABLE.into());
                self.0.store.transition(&from, &t.id, &["offered", "transferring"], "failed", Some(&msg))?;
            }
            Err(Stop::Interrupted(e)) => log::info!("sending {} interrupted: {e:#}", t.name),
        }
        self.emit(&from, &t.id, 0);
        Ok(())
    }

    async fn send_file(
        &self,
        t: &Transfer,
        offset: u64,
        flag: &AtomicBool,
        send: &mut quinn::SendStream,
        recv: &mut quinn::RecvStream,
    ) -> Result<(), Stop> {
        let mut file = match tokio::fs::File::open(&t.path).await {
            Ok(f) => f,
            Err(_) => return Err(Stop::Failed("The file was moved or deleted before it was sent.".into())),
        };
        if file.metadata().await?.len() != t.size {
            return Err(Stop::Failed("The file changed before it was sent.".into()));
        }
        self.0.store.transition(&t.peer_id, &t.id, &["offered"], "transferring", None)?;
        file.seek(SeekFrom::Start(offset)).await?;

        let mut buf = vec![0u8; CHUNK];
        let mut bytes = offset;
        let mut progress = Progress::new(bytes);
        loop {
            if flag.load(Ordering::SeqCst) {
                return Err(Stop::Canceled);
            }
            let n = file.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            match send.write_all(&buf[..n]).await {
                Ok(()) => {}
                Err(quinn::WriteError::Stopped(code)) if code.into_inner() == CODE_CANCELED as u64 => return Err(Stop::Canceled),
                Err(e) => return Err(e.into()),
            }
            bytes += n as u64;
            if let Some(rate) = progress.tick(bytes) {
                self.0.store.set_transfer_bytes(&t.peer_id, &t.id, bytes)?;
                self.emit(&t.peer_id, &t.id, rate);
            }
        }
        send.finish()?;
        let mut ack = [0u8; 1];
        timeout(ACK_TIMEOUT, recv.read_exact(&mut ack))
            .await
            .map_err(|_| Stop::Interrupted(anyhow!("no confirmation from receiver")))??;
        Ok(())
    }

    // ---- receiving ----

    pub fn receive_offer(&self, from: &str, id: String, name: String, size: u64, group_id: Option<String>) -> Response {
        if id.is_empty() || id.len() > 64 || !id.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return Response::Error { message: "invalid transfer id".into() };
        }
        let group_id = match group_id {
            None => String::new(),
            Some(gid) => match self.0.store.group(&gid) {
                Ok(Some(g)) if crate::group::is_joined(&g, from) && crate::group::is_joined(&g, &self.0.me) => gid,
                // We haven't heard of the group (or them in it) yet: the offer comes again later.
                Ok(_) => return Response::Error { message: "unknown group".into() },
                Err(e) => {
                    log::warn!("can't read group: {e:#}");
                    return Response::Error { message: "storage error".into() };
                }
            },
        };
        let t = Transfer {
            id,
            peer_id: from.to_string(),
            outgoing: false,
            name: safe_name(&name),
            size,
            bytes: 0,
            status: "offered".into(),
            ts: now_ms(),
            path: String::new(),
            error: None,
            rate: 0,
            group_id,
        };
        match self.0.store.insert_transfer(&t) {
            Ok(true) => {
                (self.0.on_transfer)(&t);
                let max = self.0.auto_images.load(Ordering::Relaxed);
                if max > 0 && t.size <= max && is_picture(&t.name) {
                    if let Err(e) = self.accept(&t.peer_id, &t.id) {
                        log::warn!("auto-accepting a picture failed: {e:#}");
                    }
                }
                Response::Ok
            }
            Ok(false) => Response::Ok,
            Err(e) => {
                log::warn!("can't store offer: {e:#}");
                Response::Error { message: "storage error".into() }
            }
        }
    }

    pub fn accept(&self, peer_id: &str, id: &str) -> Result<()> {
        let t = self.0.store.transfer(peer_id, id)?.ok_or_else(|| anyhow!("unknown transfer"))?;
        if t.outgoing || t.status != "offered" {
            bail!("This file can't be accepted any more.");
        }
        let dir = self.0.download_dir.lock().unwrap().clone();
        std::fs::create_dir_all(&dir).map_err(|e| anyhow!("Can't create the download folder {}: {e}", dir.display()))?;
        let part = part_path(&dir, &t.name, &t.id);
        self.0.store.set_transfer_path(peer_id, id, &part.to_string_lossy())?;
        self.0.store.transition(peer_id, id, &["offered"], "transferring", None)?;
        self.emit(peer_id, id, 0);
        tokio::spawn(self.clone().download(peer_id.to_string(), id.to_string()));
        Ok(())
    }

    async fn download(self, peer_id: String, id: String) {
        let Some(flag) = self.activate(&peer_id, &id, false) else { return };
        let r = self.download_inner(&peer_id, &id, &flag).await;
        self.deactivate(&peer_id, &id, &flag);
        let store = &self.0.store;
        match r {
            Ok(()) => {}
            Err(Stop::Canceled) => {
                let _ = store.transition(&peer_id, &id, &["transferring"], "canceled", None);
                self.remove_part(&peer_id, &id);
            }
            Err(Stop::Failed(msg)) => {
                let _ = store.transition(&peer_id, &id, &["transferring"], "failed", Some(&msg));
                self.remove_part(&peer_id, &id);
            }
            Err(Stop::Interrupted(e)) => log::info!("download {id} interrupted, will resume: {e:#}"),
        }
        self.emit(&peer_id, &id, 0);
    }

    async fn download_inner(&self, peer_id: &str, id: &str, flag: &AtomicBool) -> Result<(), Stop> {
        let Some(t) = self.0.store.transfer(peer_id, id)? else { return Ok(()) };
        if t.status != "transferring" || t.outgoing {
            return Ok(());
        }
        let part = PathBuf::from(&t.path);
        let mut offset = tokio::fs::metadata(&part).await.map(|m| m.len()).unwrap_or(0);
        if offset > t.size {
            offset = 0;
        }
        let mut file = tokio::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(false)
            .open(&part)
            .await
            .map_err(|e| Stop::Failed(format!("Can't write to {}: {e}", part.display())))?;
        file.set_len(offset).await?;
        file.seek(SeekFrom::Start(offset)).await?;

        let (mut send, mut recv) = self.0.transport.open_stream(peer_id, KIND_FILE).await?;
        let h = serde_json::to_vec(&Header { id: id.to_string(), offset })?;
        send.write_all(&(h.len() as u32).to_be_bytes()).await?;
        send.write_all(&h).await?;

        let mut w = BufWriter::with_capacity(1 << 20, file);
        let mut bytes = offset;
        let mut progress = Progress::new(bytes);
        self.0.store.set_transfer_bytes(peer_id, id, bytes)?;
        loop {
            if flag.load(Ordering::SeqCst) {
                let _ = recv.stop(CODE_CANCELED.into());
                return Err(Stop::Canceled);
            }
            let chunk = match timeout(IDLE_TIMEOUT, recv.read_chunk(CHUNK, true)).await {
                Ok(r) => r,
                Err(_) => {
                    w.flush().await?;
                    self.0.store.set_transfer_bytes(peer_id, id, bytes)?;
                    let _ = recv.stop(0u32.into());
                    return Err(Stop::Interrupted(anyhow!("no data for {} s", IDLE_TIMEOUT.as_secs())));
                }
            };
            match chunk {
                Ok(Some(chunk)) => {
                    bytes += chunk.bytes.len() as u64;
                    if bytes > t.size {
                        return Err(Stop::Failed("Received more data than expected.".into()));
                    }
                    w.write_all(&chunk.bytes).await?;
                    if let Some(rate) = progress.tick(bytes) {
                        w.flush().await?;
                        self.0.store.set_transfer_bytes(peer_id, id, bytes)?;
                        self.emit(peer_id, id, rate);
                    }
                }
                Ok(None) => break,
                Err(quinn::ReadError::Reset(code)) => {
                    w.flush().await?;
                    return Err(match code.into_inner() as u32 {
                        CODE_CANCELED => Stop::Canceled,
                        CODE_UNAVAILABLE => Stop::Failed("The sender's file was moved, changed or deleted.".into()),
                        CODE_UNKNOWN => Stop::Failed("The sender no longer offers this file.".into()),
                        c => Stop::Interrupted(anyhow!("stream reset with code {c}")),
                    });
                }
                Err(e) => {
                    w.flush().await?;
                    self.0.store.set_transfer_bytes(peer_id, id, bytes)?;
                    return Err(e.into());
                }
            }
        }
        w.flush().await?;
        let file = w.into_inner();
        file.sync_all().await?;
        drop(file);
        if bytes != t.size {
            return Err(Stop::Failed(format!("The transfer ended early ({bytes} of {} bytes).", t.size)));
        }

        let dir = part.parent().map(Path::to_path_buf).unwrap_or_default();
        let dest = unique_path(&dir, &t.name);
        tokio::fs::rename(&part, &dest)
            .await
            .map_err(|e| Stop::Failed(format!("Can't save the file: {e}")))?;
        self.0.store.set_transfer_path(peer_id, id, &dest.to_string_lossy())?;
        self.0.store.set_transfer_bytes(peer_id, id, bytes)?;
        if !self.0.store.transition(peer_id, id, &["transferring"], "done", None)? {
            // Canceled at the very last moment: honor it.
            let _ = std::fs::remove_file(&dest);
            return Ok(());
        }
        let _ = send.write_all(&[1]).await;
        let _ = send.finish();
        log::info!("received {} ({} bytes)", t.name, t.size);
        Ok(())
    }

    fn remove_part(&self, peer_id: &str, id: &str) {
        if let Ok(Some(t)) = self.0.store.transfer(peer_id, id) {
            if !t.outgoing && t.path.ends_with(".part") {
                let _ = std::fs::remove_file(&t.path);
            }
        }
    }

    // ---- stopping ----

    /// The local user cancels (or, for an incoming offer, declines) a transfer.
    pub fn cancel(&self, peer_id: &str, id: &str) -> Result<()> {
        let t = self.0.store.transfer(peer_id, id)?.ok_or_else(|| anyhow!("unknown transfer"))?;
        let declined = !t.outgoing && t.status == "offered";
        let to = if declined { "declined" } else { "canceled" };
        if !self.0.store.transition(peer_id, id, &["pending", "offered", "transferring"], to, None)? {
            return Ok(()); // already finished
        }
        self.cancel_active(peer_id, id);
        self.remove_part(peer_id, id);
        self.emit(peer_id, id, 0);
        if t.status != "pending" {
            let (f, peer, id) = (self.clone(), peer_id.to_string(), id.to_string());
            tokio::spawn(async move {
                let _ = f.0.transport.request(&peer, &Request::FileCancel { id, declined }).await;
            });
        }
        Ok(())
    }

    /// The peer canceled or declined.
    pub fn receive_cancel(&self, from: &str, id: &str, declined: bool) -> Response {
        let to = if declined { "declined" } else { "canceled" };
        if let Ok(true) = self.0.store.transition(from, id, &["pending", "offered", "transferring"], to, None) {
            self.cancel_active(from, id);
            self.remove_part(from, id);
            self.emit(from, id, 0);
        }
        Response::Ok
    }

    pub fn path_of(&self, peer_id: &str, id: &str) -> Result<PathBuf> {
        let t = self.0.store.transfer(peer_id, id)?.ok_or_else(|| anyhow!("unknown transfer"))?;
        if !t.outgoing && t.status != "done" {
            bail!("The file isn't saved yet.");
        }
        Ok(PathBuf::from(t.path))
    }
}

/// Rate-limited progress reporting with a smoothed transfer rate.
struct Progress {
    last: Instant,
    last_bytes: u64,
    rate: f64,
}

impl Progress {
    fn new(bytes: u64) -> Self {
        Self { last: Instant::now(), last_bytes: bytes, rate: 0.0 }
    }

    fn tick(&mut self, bytes: u64) -> Option<u64> {
        let dt = self.last.elapsed();
        if dt < PROGRESS_EVERY {
            return None;
        }
        let r = (bytes - self.last_bytes) as f64 / dt.as_secs_f64();
        self.rate = if self.rate == 0.0 { r } else { self.rate * 0.6 + r * 0.4 };
        self.last = Instant::now();
        self.last_bytes = bytes;
        Some(self.rate as u64)
    }
}

#[cfg(test)]
pub fn tests_part_path(dir: &Path, name: &str, id: &str) -> PathBuf {
    part_path(dir, name, id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_names() {
        assert_eq!(safe_name("../../etc/passwd"), "passwd");
        assert_eq!(safe_name("C:\\Users\\x\\report.pdf"), "report.pdf");
        assert_eq!(safe_name("what?.txt"), "what.txt");
        assert_eq!(safe_name("CON.txt"), "_CON.txt");
        assert_eq!(safe_name("com1"), "_com1");
        assert_eq!(safe_name("trailing. . "), "trailing");
        assert_eq!(safe_name(""), "file");
        assert_eq!(safe_name(".."), "file");
        let long = format!("{}.mp4", "a".repeat(300));
        let s = safe_name(&long);
        assert!(s.ends_with(".mp4") && s.chars().count() <= 200);
    }

    #[test]
    fn unique_paths() {
        let dir = std::env::temp_dir().join(format!("hezipeep-uniq-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(unique_path(&dir, "a.txt"), dir.join("a.txt"));
        std::fs::write(dir.join("a.txt"), "x").unwrap();
        assert_eq!(unique_path(&dir, "a.txt"), dir.join("a (1).txt"));
        std::fs::write(dir.join("a (1).txt"), "x").unwrap();
        assert_eq!(unique_path(&dir, "a.txt"), dir.join("a (2).txt"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
