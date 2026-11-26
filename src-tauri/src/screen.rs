//! 1:1 screen sharing.
//!
//! The sharer captures its screen and offers it (RPC `ScreenOffer`). The viewer opens a
//! `KIND_SCREEN` stream with `{id}`; the sharer then sends H.264 frames as
//! `[len u32][flags u8][width u16][height u16][data]`. The sharer encodes a new frame
//! only after the previous one was written, so a slow link lowers the frame rate
//! instead of adding delay. The viewer can send byte `1` to ask for a keyframe.

use crate::capture::{Capture, RawFrame, ScreenSource};
use crate::transport::{Request, Response, Transport, KIND_SCREEN};
use crate::video::{VideoDecoder, VideoEncoder, FPS};
use anyhow::{anyhow, bail, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::AsyncReadExt;
use tokio::sync::watch;

const MAX_FRAME_BYTES: usize = 16 << 20;
const MAX_HEADER: usize = 1024;
const KEYFRAME_REQUEST: u8 = 1;
const FLAG_KEY: u8 = 1;
/// How often a viewer checks that a share it was offered still exists.
const PING_EVERY: Duration = Duration::from_secs(4);
/// Unanswered checks before the share is considered gone (the sharer crashed or left).
const MAX_MISSED_PINGS: u32 = 2;
/// Encoded frames waiting for the decoder; beyond this the viewer skips to the next keyframe.
const DECODE_QUEUE: usize = 4;
/// A viewer that sends no header within this time is dropped.
const HEADER_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    /// We are sharing.
    Sharing,
    /// The peer is sharing with us; not watching.
    Offered,
    /// The peer is sharing with us and we are watching.
    Watching,
    Ended,
}

#[derive(Clone, Debug, Serialize)]
pub struct ShareView {
    pub id: String,
    pub peer_id: String,
    pub outgoing: bool,
    pub status: Status,
    pub reason: Option<String>,
    /// Outgoing: how many viewers are connected.
    pub viewers: usize,
}

pub type OnShare = Arc<dyn Fn(&ShareView) + Send + Sync>;

#[derive(Serialize, Deserialize)]
struct Header {
    id: String,
}

struct Outgoing {
    id: String,
    peer_id: String,
    frames: watch::Receiver<Option<Arc<RawFrame>>>,
    stop: watch::Sender<bool>,
    viewers: Arc<std::sync::atomic::AtomicUsize>,
    _capture: Capture,
}

struct Incoming {
    peer_id: String,
    missed_pings: u32,
    watching: Option<tokio::task::AbortHandle>,
    latest: Arc<Mutex<Option<Arc<Vec<u8>>>>>,
}

struct Inner {
    transport: Transport,
    source: Arc<dyn ScreenSource>,
    on_share: OnShare,
    outgoing: Mutex<Option<Outgoing>>,
    /// Guards against starting two shares while the system picker is open.
    starting: AtomicBool,
    incoming: Mutex<HashMap<String, Incoming>>,
}

#[derive(Clone)]
pub struct Screen(Arc<Inner>);

fn new_id() -> Result<String> {
    let mut b = [0u8; 8];
    getrandom::fill(&mut b).map_err(|e| anyhow!("random generator failed: {e}"))?;
    Ok(hex::encode(b))
}

fn valid_id(id: &str) -> bool {
    id.len() == 16 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

impl Screen {
    pub fn new(transport: Transport, source: Arc<dyn ScreenSource>, on_share: OnShare) -> Self {
        Self(Arc::new(Inner {
            transport,
            source,
            on_share,
            outgoing: Mutex::new(None),
            starting: AtomicBool::new(false),
            incoming: Mutex::default(),
        }))
    }

    /// Start the loop that drops offered shares whose sharer is gone without saying so.
    pub fn start(&self) {
        let s = self.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(PING_EVERY).await;
                let list: Vec<(String, String)> =
                    s.0.incoming.lock().unwrap().iter().map(|(id, i)| (id.clone(), i.peer_id.clone())).collect();
                for (id, peer) in list {
                    let s = s.clone();
                    tokio::spawn(async move { s.check(&id, &peer).await });
                }
            }
        });
    }

    async fn check(&self, id: &str, peer: &str) {
        let reply = tokio::time::timeout(PING_EVERY, self.0.transport.request(peer, &Request::ScreenPing { id: id.to_string() })).await;
        let gone = match reply {
            Ok(Ok(Response::Ok)) => {
                if let Some(i) = self.0.incoming.lock().unwrap().get_mut(id) {
                    i.missed_pings = 0;
                }
                None
            }
            Ok(Ok(Response::Error { .. })) => Some("They stopped sharing."),
            _ => {
                let mut inc = self.0.incoming.lock().unwrap();
                match inc.get_mut(id) {
                    Some(i) => {
                        i.missed_pings += 1;
                        (i.missed_pings >= MAX_MISSED_PINGS).then_some("They're no longer reachable.")
                    }
                    None => None,
                }
            }
        };
        if let Some(reason) = gone {
            self.drop_incoming(id, peer, reason);
        }
    }

    fn drop_incoming(&self, id: &str, peer: &str, reason: &str) {
        let removed = {
            let mut inc = self.0.incoming.lock().unwrap();
            if inc.get(id).is_some_and(|i| i.peer_id == peer) { inc.remove(id) } else { None }
        };
        if let Some(i) = removed {
            if let Some(h) = i.watching {
                h.abort();
            }
            self.emit(ShareView {
                id: id.to_string(),
                peer_id: peer.to_string(),
                outgoing: false,
                status: Status::Ended,
                reason: Some(reason.to_string()),
                viewers: 0,
            });
        }
    }

    /// Sharer side of `ScreenPing`.
    pub fn on_ping(&self, from: &str, id: &str) -> Response {
        let ok = self.0.outgoing.lock().unwrap().as_ref().is_some_and(|o| o.id == id && o.peer_id == from);
        if ok { Response::Ok } else { Response::Error { message: "not sharing".into() } }
    }

    /// Test hook: forget the share without telling the viewer, as if this app had crashed.
    #[cfg(test)]
    pub fn forget_share_silently(&self) {
        self.0.outgoing.lock().unwrap().take();
    }

    fn emit(&self, v: ShareView) {
        (self.0.on_share)(&v);
    }

    fn outgoing_view(&self) -> Option<ShareView> {
        self.0.outgoing.lock().unwrap().as_ref().map(|o| ShareView {
            id: o.id.clone(),
            peer_id: o.peer_id.clone(),
            outgoing: true,
            status: Status::Sharing,
            reason: None,
            viewers: o.viewers.load(Ordering::SeqCst),
        })
    }

    fn incoming_view(&self, id: &str) -> Option<ShareView> {
        self.0.incoming.lock().unwrap().get(id).map(|i| ShareView {
            id: id.to_string(),
            peer_id: i.peer_id.clone(),
            outgoing: false,
            status: if i.watching.is_some() { Status::Watching } else { Status::Offered },
            reason: None,
            viewers: 0,
        })
    }

    /// All current shares, for a UI that just opened.
    pub fn list(&self) -> Vec<ShareView> {
        let mut v: Vec<ShareView> = self.outgoing_view().into_iter().collect();
        let ids: Vec<String> = self.0.incoming.lock().unwrap().keys().cloned().collect();
        v.extend(ids.iter().filter_map(|id| self.incoming_view(id)));
        v
    }

    // ---- sharing ----

    /// Ask the system which screen or window to share, then offer it to the peer.
    pub async fn start_share(&self, peer_id: &str) -> Result<ShareView> {
        if self.0.outgoing.lock().unwrap().is_some() {
            bail!("You're already sharing your screen.");
        }
        if self.0.starting.swap(true, Ordering::SeqCst) {
            bail!("Choose what to share in the window that's already open.");
        }
        let capture = self.0.source.start().await;
        self.0.starting.store(false, Ordering::SeqCst);
        let capture = capture?;
        let id = new_id()?;
        let (stop, _) = watch::channel(false);
        let mut closed = capture.closed.clone();
        {
            let mut out = self.0.outgoing.lock().unwrap();
            if out.is_some() {
                bail!("You're already sharing your screen.");
            }
            *out = Some(Outgoing {
                id: id.clone(),
                peer_id: peer_id.to_string(),
                frames: capture.frames.clone(),
                stop,
                viewers: Arc::default(),
                _capture: capture,
            });
        }
        let view = self.outgoing_view().expect("just set");
        self.emit(view.clone());

        // Stopped from the desktop's own "stop sharing" control.
        let s = self.clone();
        let id2 = id.clone();
        tokio::spawn(async move {
            while closed.changed().await.is_ok() {
                if *closed.borrow() {
                    break;
                }
            }
            s.stop_share_id(&id2, "Sharing stopped.");
        });

        match self.0.transport.request(peer_id, &Request::ScreenOffer { id: id.clone() }).await {
            Ok(Response::Ok) => Ok(view),
            Ok(Response::Error { message }) => {
                self.stop_share_id(&id, &format!("They couldn't watch: {message}"));
                bail!("They couldn't watch: {message}")
            }
            Err(e) => {
                log::info!("screen offer failed: {e:#}");
                self.stop_share_id(&id, "Couldn't reach them.");
                bail!("Couldn't reach them.")
            }
        }
    }

    pub fn stop_share(&self) {
        let id = self.0.outgoing.lock().unwrap().as_ref().map(|o| o.id.clone());
        if let Some(id) = id {
            self.stop_share_id(&id, "You stopped sharing.");
        }
    }

    fn stop_share_id(&self, id: &str, reason: &str) {
        let out = {
            let mut o = self.0.outgoing.lock().unwrap();
            if o.as_ref().is_some_and(|o| o.id == id) { o.take() } else { None }
        };
        let Some(out) = out else { return };
        let _ = out.stop.send(true);
        self.emit(ShareView {
            id: out.id.clone(),
            peer_id: out.peer_id.clone(),
            outgoing: true,
            status: Status::Ended,
            reason: Some(reason.to_string()),
            viewers: 0,
        });
        let t = self.0.transport.clone();
        tokio::spawn(async move {
            let _ = t.request(&out.peer_id, &Request::ScreenStop { id: out.id.clone() }).await;
            drop(out); // stops the capture
        });
    }

    /// A viewer opened a stream: send it frames until it leaves or sharing stops.
    pub async fn serve(self, from: String, mut send: quinn::SendStream, mut recv: quinn::RecvStream) -> Result<()> {
        let h: Header = tokio::time::timeout(HEADER_TIMEOUT, async {
            let n = recv.read_u32().await? as usize;
            if n > MAX_HEADER {
                bail!("header too large");
            }
            let mut h = vec![0u8; n];
            recv.read_exact(&mut h).await?;
            Ok(serde_json::from_slice(&h)?)
        })
        .await
        .map_err(|_| anyhow!("viewer sent no header"))??;
        let found = {
            let o = self.0.outgoing.lock().unwrap();
            o.as_ref()
                .filter(|o| o.id == h.id && o.peer_id == from)
                .map(|o| (o.frames.clone(), o.stop.subscribe(), o.viewers.clone()))
        };
        let Some((mut frames, mut stop, viewers)) = found else {
            let _ = send.reset(1u32.into());
            return Ok(());
        };
        viewers.fetch_add(1, Ordering::SeqCst);
        if let Some(v) = self.outgoing_view() {
            self.emit(v);
        }

        // Keyframe requests from the viewer; EOF means it left.
        let want_key = Arc::new(AtomicBool::new(true));
        let (gone_tx, mut gone) = watch::channel(false);
        let wk = want_key.clone();
        tokio::spawn(async move {
            let mut b = [0u8; 1];
            while recv.read_exact(&mut b).await.is_ok() {
                if b[0] == KEYFRAME_REQUEST {
                    wk.store(true, Ordering::SeqCst);
                }
            }
            let _ = gone_tx.send(true);
        });

        let mut encoder: Option<VideoEncoder> = None;
        let frame_time = Duration::from_secs_f32(1.0 / FPS);
        let mut last = Instant::now() - frame_time;
        frames.mark_changed(); // send the current picture right away
        let result: Result<()> = async {
            loop {
                tokio::select! {
                    r = frames.changed() => r?,
                    _ = stop.changed() => break,
                    _ = gone.changed() => break,
                }
                let wait = frame_time.saturating_sub(last.elapsed());
                if !wait.is_zero() {
                    tokio::time::sleep(wait).await;
                }
                let Some(frame) = frames.borrow_and_update().clone() else { continue };
                let key = want_key.swap(false, Ordering::SeqCst);
                let enc = tokio::task::block_in_place(|| VideoEncoder::encode(&mut encoder, &frame, key))?;
                let Some(e) = enc else { continue };
                last = Instant::now();
                let mut head = Vec::with_capacity(9);
                head.extend_from_slice(&(e.data.len() as u32).to_be_bytes());
                head.push(if e.keyframe { FLAG_KEY } else { 0 });
                head.extend_from_slice(&(e.width as u16).to_be_bytes());
                head.extend_from_slice(&(e.height as u16).to_be_bytes());
                send.write_all(&head).await?;
                send.write_all(&e.data).await?;
            }
            Ok(())
        }
        .await;
        let _ = send.finish();
        viewers.fetch_sub(1, Ordering::SeqCst);
        if let Some(v) = self.outgoing_view() {
            self.emit(v);
        }
        if let Err(e) = result {
            log::debug!("screen viewer stream ended: {e:#}");
        }
        Ok(())
    }

    // ---- watching ----

    pub fn on_offer(&self, from: &str, id: String) -> Response {
        if !valid_id(&id) {
            return Response::Error { message: "invalid share".into() };
        }
        self.0.incoming.lock().unwrap().entry(id.clone()).or_insert_with(|| Incoming {
            peer_id: from.to_string(),
            missed_pings: 0,
            watching: None,
            latest: Arc::default(),
        });
        if let Some(v) = self.incoming_view(&id) {
            self.emit(v);
        }
        Response::Ok
    }

    pub fn on_stop(&self, from: &str, id: &str) -> Response {
        self.drop_incoming(id, from, "They stopped sharing.");
        Response::Ok
    }

    pub fn watch(&self, id: &str) -> Result<()> {
        let (peer, latest) = {
            let inc = self.0.incoming.lock().unwrap();
            let i = inc.get(id).ok_or_else(|| anyhow!("They're no longer sharing."))?;
            if i.watching.is_some() {
                return Ok(());
            }
            (i.peer_id.clone(), i.latest.clone())
        };
        let s = self.clone();
        let id2 = id.to_string();
        // The task waits until its handle is stored, so it can't finish (and clear
        // `watching`) before we set it — that would leave the share stuck on "watching".
        let (go_tx, go_rx) = tokio::sync::oneshot::channel::<()>();
        let task = tokio::spawn(async move {
            let _ = go_rx.await;
            let r = s.receive(&id2, &peer, latest).await;
            if let Err(e) = &r {
                log::info!("watching {id2} stopped: {e:#}");
            }
            let still_offered = {
                let mut inc = s.0.incoming.lock().unwrap();
                match inc.get_mut(&id2) {
                    Some(i) => {
                        i.watching = None;
                        true
                    }
                    None => false,
                }
            };
            if still_offered {
                if let Some(mut v) = s.incoming_view(&id2) {
                    v.reason = r.err().map(|_| "The connection was interrupted.".to_string());
                    s.emit(v);
                }
            }
        });
        {
            let mut inc = self.0.incoming.lock().unwrap();
            match inc.get_mut(id) {
                Some(i) if i.watching.is_none() => i.watching = Some(task.abort_handle()),
                // Stopped meanwhile, or another watch() won the race.
                _ => {
                    task.abort();
                    return Ok(());
                }
            }
        }
        let _ = go_tx.send(());
        if let Some(v) = self.incoming_view(id) {
            self.emit(v);
        }
        Ok(())
    }

    pub fn unwatch(&self, id: &str) {
        let h = self.0.incoming.lock().unwrap().get_mut(id).and_then(|i| i.watching.take());
        if let Some(h) = h {
            h.abort();
            if let Some(v) = self.incoming_view(id) {
                self.emit(v);
            }
        }
    }

    async fn receive(&self, id: &str, peer: &str, latest: Arc<Mutex<Option<Arc<Vec<u8>>>>>) -> Result<()> {
        let (mut send, mut recv) = self.0.transport.open_stream(peer, KIND_SCREEN).await?;
        let h = serde_json::to_vec(&Header { id: id.to_string() })?;
        send.write_all(&(h.len() as u32).to_be_bytes()).await?;
        send.write_all(&h).await?;

        // Keyframe requests go out on their own task. Reading and writing in one
        // `select!` would cancel half-finished reads (quinn's `read_exact` is not
        // cancel-safe) and desynchronize the frame stream.
        let (key_tx, mut key_rx) = tokio::sync::mpsc::channel::<()>(1);
        let writer = tokio::spawn(async move {
            while key_rx.recv().await.is_some() {
                if send.write_all(&[KEYFRAME_REQUEST]).await.is_err() {
                    break;
                }
            }
            let _ = send.finish();
        });
        let _writer = AbortOnDrop(writer);

        // Decode on a dedicated thread with a small queue; ask for a keyframe if
        // decoding fails or the decoder falls behind.
        let (pkt_tx, pkt_rx) = std::sync::mpsc::sync_channel::<Vec<u8>>(DECODE_QUEUE);
        let key2 = key_tx.clone();
        std::thread::Builder::new().name("heziboop-decoder".into()).spawn(move || {
            let mut dec = match VideoDecoder::new() {
                Ok(d) => d,
                Err(e) => return log::warn!("{e:#}"),
            };
            let mut seq = 0u32;
            for p in pkt_rx {
                match dec.decode(&p, seq.wrapping_add(1)) {
                    Ok(Some(frame)) => {
                        seq = seq.wrapping_add(1);
                        *latest.lock().unwrap() = Some(Arc::new(frame));
                    }
                    Ok(None) => {}
                    Err(e) => {
                        log::debug!("{e:#}");
                        let _ = key2.try_send(());
                    }
                }
            }
        })?;

        // After dropping a frame, later frames refer to it; skip until a keyframe.
        let mut need_key = false;
        loop {
            let Some((len, flags)) = read_head(&mut recv).await? else { return Ok(()) };
            let mut data = vec![0u8; len];
            recv.read_exact(&mut data).await?;
            if need_key && flags & FLAG_KEY == 0 {
                continue;
            }
            need_key = false;
            match pkt_tx.try_send(data) {
                Ok(()) => {}
                Err(std::sync::mpsc::TrySendError::Full(_)) => {
                    need_key = true;
                    let _ = key_tx.try_send(());
                }
                Err(std::sync::mpsc::TrySendError::Disconnected(_)) => bail!("decoder stopped"),
            }
        }
    }

    /// The newest decoded frame if it is newer than `after` (packed, see `video::pack`).
    pub fn frame(&self, id: &str, after: u32) -> Option<Arc<Vec<u8>>> {
        let latest = self.0.incoming.lock().unwrap().get(id)?.latest.clone();
        let f = latest.lock().unwrap().clone()?;
        let seq = u32::from_le_bytes(f[0..4].try_into().ok()?);
        (seq != after).then_some(f)
    }
}

struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Read a frame header `(length, flags)`; `None` at a clean end of stream.
async fn read_head(recv: &mut quinn::RecvStream) -> Result<Option<(usize, u8)>> {
    let mut head = [0u8; 9];
    match recv.read_exact(&mut head).await {
        Ok(()) => {}
        Err(quinn::ReadExactError::FinishedEarly(0)) => return Ok(None),
        Err(e) => return Err(e.into()),
    }
    let len = u32::from_be_bytes(head[0..4].try_into().unwrap()) as usize;
    if len > MAX_FRAME_BYTES {
        bail!("frame too large");
    }
    Ok(Some((len, head[4])))
}
