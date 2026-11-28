//! Screen sharing, with one person or a whole group.
//!
//! The sharer captures its screen and offers it (RPC `ScreenOffer`): to one peer, or to
//! every online member of a group (and to members who come online later). A viewer opens
//! a `KIND_SCREEN` stream with `{id}`; the sharer then sends H.264 frames as
//! `[len u32][flags u8][width u16][height u16][data]`. The viewer can send byte `1` to ask
//! for a keyframe.
//!
//! Each share is encoded once, however many people watch. The encoder waits (briefly)
//! until every viewer has sent the previous frame, so a slow link lowers the frame rate
//! instead of adding delay; a viewer that falls further behind skips to the next keyframe.
//!
//! In a group, one person presents at a time: an offer from another member stops our own
//! share in that group.

use crate::capture::{Capture, RawFrame, ScreenSource};
use crate::discovery::Discovery;
use crate::group::is_joined;
use crate::store::Store;
use crate::transport::{Request, Response, Transport, KIND_SCREEN};
use crate::video::{ShareMode, VideoDecoder, VideoEncoder};
use anyhow::{anyhow, bail, Result};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::AsyncReadExt;
use tokio::sync::watch;

const MAX_FRAME_BYTES: usize = 16 << 20;
const MAX_HEADER: usize = 1024;
const KEYFRAME_REQUEST: u8 = 1;
const FLAG_KEY: u8 = 1;
/// How often a viewer checks that a share it was offered still exists (and a group
/// sharer offers its share to members who came online).
const PING_EVERY: Duration = Duration::from_secs(4);
/// Unanswered checks before the share is considered gone (the sharer crashed or left).
const MAX_MISSED_PINGS: u32 = 2;
/// Encoded frames waiting for the decoder; beyond this the viewer skips to the next keyframe.
const DECODE_QUEUE: usize = 4;
/// Encoded frames waiting for a viewer window that decodes them itself (about half a
/// second at 60 fps); beyond this it skips to the next keyframe.
const PACKET_QUEUE: usize = 30;
const PACKET_QUEUE_BYTES: usize = 32 << 20;
/// A viewer that sends no header within this time is dropped.
const HEADER_TIMEOUT: Duration = Duration::from_secs(10);
/// The encoder waits at most this long for slow viewers before encoding the next frame.
const MAX_WAIT_FOR_VIEWERS: Duration = Duration::from_millis(250);
/// Keyframes asked for by viewers are made at most this often (they are large).
const MIN_KEY_GAP: Duration = Duration::from_secs(1);
/// Two members who start presenting within this time: the larger share id stays.
const TAKEOVER_GRACE: Duration = Duration::from_secs(2);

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
    /// Incoming: who is sharing. Outgoing 1:1: who we share with. Outgoing group: empty.
    pub peer_id: String,
    pub group_id: Option<String>,
    pub outgoing: bool,
    pub status: Status,
    pub reason: Option<String>,
    /// Outgoing: how many viewers are connected.
    pub viewers: usize,
    /// Outgoing: sharp (30 fps) or smooth (60 fps).
    pub mode: ShareMode,
    /// Outgoing: bitrate limit in kbit/s (`video::BITRATE_AUTO` / `BITRATE_UNLIMITED`).
    pub bitrate_kbps: u32,
}

/// Running totals for the stats line; the UI turns them into rates once a second.
#[derive(Default)]
struct Stats {
    /// Sharer: frames the capture delivered. Viewer: frames received.
    frames_in: AtomicU64,
    /// Sharer: frames encoded and sent. Viewer: frames decoded.
    frames_out: AtomicU64,
    /// Sharer: frames the rate control dropped (over the bitrate). Viewer: frames dropped
    /// because the decoder fell behind.
    dropped: AtomicU64,
    /// Sharer: encoded bytes. Viewer: received bytes.
    bytes: AtomicU64,
    /// Time spent converting + encoding (sharer) or decoding (viewer), and how many times.
    busy_us: AtomicU64,
    busy_n: AtomicU64,
}

impl Stats {
    fn busy(&self, since: Instant) {
        self.busy_us.fetch_add(since.elapsed().as_micros() as u64, Ordering::Relaxed);
        self.busy_n.fetch_add(1, Ordering::Relaxed);
    }

    fn view(&self) -> StatsView {
        let l = |a: &AtomicU64| a.load(Ordering::Relaxed);
        StatsView {
            frames_in: l(&self.frames_in),
            frames_out: l(&self.frames_out),
            dropped: l(&self.dropped),
            bytes: l(&self.bytes),
            busy_us: l(&self.busy_us),
            busy_n: l(&self.busy_n),
        }
    }
}

/// See `Stats`.
#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct StatsView {
    pub frames_in: u64,
    pub frames_out: u64,
    pub dropped: u64,
    pub bytes: u64,
    pub busy_us: u64,
    pub busy_n: u64,
}

pub type OnShare = Arc<dyn Fn(&ShareView) + Send + Sync>;

#[derive(Serialize, Deserialize)]
struct Header {
    id: String,
}

/// One encoded frame, shared by every viewer.
struct EncodedFrame {
    seq: u64,
    key: bool,
    head: [u8; 9],
    data: Vec<u8>,
}

/// State shared between a share's encoder and its viewers.
struct Shared {
    encoded: watch::Sender<Option<Arc<EncodedFrame>>>,
    want_key: AtomicBool,
    /// Viewers in the middle of sending a frame.
    in_flight: AtomicUsize,
    /// Signalled whenever a viewer finished sending a frame.
    sent: tokio::sync::Notify,
    viewers: AtomicUsize,
    /// Frames encoded so far.
    frames: AtomicU64,
    /// Smooth (60 fps) instead of sharp (30 fps); can change while sharing.
    smooth: AtomicBool,
    /// Bitrate limit in kbit/s; can change while sharing.
    kbps: AtomicU32,
    stats: Stats,
}

impl Shared {
    fn mode(&self) -> ShareMode {
        if self.smooth.load(Ordering::SeqCst) { ShareMode::Smooth } else { ShareMode::Sharp }
    }
}

struct Outgoing {
    id: String,
    /// 1:1: the one viewer. Group: empty.
    peer_id: String,
    group_id: Option<String>,
    started: Instant,
    /// Members the share was offered to.
    offered: HashSet<String>,
    stop: watch::Sender<bool>,
    shared: Arc<Shared>,
    _encoder: AbortOnDrop,
    _counter: AbortOnDrop,
    _capture: Capture,
}

struct Incoming {
    peer_id: String,
    group_id: Option<String>,
    missed_pings: u32,
    watching: Option<tokio::task::AbortHandle>,
    latest: Arc<Mutex<Option<Arc<Vec<u8>>>>>,
    stats: Arc<Stats>,
    packets: Arc<Packets>,
}

/// Encoded frames for a viewer window that decodes them itself (WebCodecs). Handing it a
/// 100 KB packet instead of a 3 MB decoded picture is what lets it show 60 fps: on
/// Windows, moving a decoded frame into the web view took ~50 ms.
#[derive(Default)]
struct Packets {
    on: AtomicBool,
    /// The window started over: wait for a keyframe before queueing again.
    restart: AtomicBool,
    queue: Mutex<PacketQueue>,
    /// Asks the sharer for a keyframe (set while receiving).
    key_req: Mutex<Option<tokio::sync::mpsc::Sender<()>>>,
}

#[derive(Default)]
struct PacketQueue {
    seq: u32,
    items: VecDeque<(u32, u8, Vec<u8>)>,
    bytes: usize,
    /// Overflowed since the window last fetched: ask for a keyframe when it's back.
    stale: bool,
}

impl Packets {
    fn request_key(&self) {
        let tx = self.key_req.lock().unwrap().clone();
        if let Some(tx) = tx {
            let _ = tx.try_send(());
        }
    }
}

struct Inner {
    transport: Transport,
    store: Arc<Store>,
    disc: Discovery,
    me: String,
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

/// Counts a viewer as sending until dropped (also on errors), and wakes the encoder.
struct InFlight<'a>(&'a Shared);

impl<'a> InFlight<'a> {
    fn new(s: &'a Shared) -> Self {
        s.in_flight.fetch_add(1, Ordering::SeqCst);
        Self(s)
    }
}

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        self.0.in_flight.fetch_sub(1, Ordering::SeqCst);
        self.0.sent.notify_waiters();
    }
}

/// Wait until no viewer is still sending the previous frame, at most `MAX_WAIT_FOR_VIEWERS`.
async fn wait_for_viewers(shared: &Shared) {
    let deadline = tokio::time::Instant::now() + MAX_WAIT_FOR_VIEWERS;
    loop {
        let sent = shared.sent.notified();
        tokio::pin!(sent);
        sent.as_mut().enable(); // registered before checking, so no wake-up is missed
        if shared.in_flight.load(Ordering::SeqCst) == 0 {
            return;
        }
        if tokio::time::timeout_at(deadline, sent).await.is_err() {
            return;
        }
    }
}

/// Windows' timer ticks every 15.6 ms by default, so short sleeps (pacing 60 fps) overshoot
/// and halve the frame rate. Ask for 1 ms ticks while sharing, as media players do.
struct FineTimer;

impl FineTimer {
    fn new() -> Self {
        #[cfg(windows)]
        unsafe {
            windows::Win32::Media::timeBeginPeriod(1);
        }
        FineTimer
    }
}

impl Drop for FineTimer {
    fn drop(&mut self) {
        #[cfg(windows)]
        unsafe {
            windows::Win32::Media::timeEndPeriod(1);
        }
    }
}

/// Encode the newest captured frame whenever someone is watching.
async fn encode_loop(shared: Arc<Shared>, mut frames: watch::Receiver<Option<Arc<RawFrame>>>, mut stop: watch::Receiver<bool>) {
    let mut encoder: Option<VideoEncoder> = None;
    let _timer = FineTimer::new();
    let started = Instant::now();
    let mut last = started - Duration::from_secs(1);
    let mut last_key: Option<Instant> = None;
    let mut seq = 0u64;
    frames.mark_changed(); // the current picture counts as new
    loop {
        tokio::select! {
            r = frames.changed() => if r.is_err() { break },
            _ = stop.changed() => break,
        }
        if shared.viewers.load(Ordering::SeqCst) == 0 {
            shared.want_key.store(true, Ordering::SeqCst);
            continue;
        }
        // Frames start one frame time apart (measured from the start of the previous
        // encode: measuring from its end added the encode time to every frame).
        let mode = shared.mode();
        let wait = Duration::from_secs_f32(1.0 / mode.fps()).saturating_sub(last.elapsed());
        if wait > Duration::from_millis(1) {
            tokio::time::sleep(wait).await;
        }
        // Let viewers finish the previous frame: a slow link lowers the frame rate.
        wait_for_viewers(&shared).await;
        let Some(frame) = frames.borrow_and_update().clone() else { continue };
        let kbps = shared.kbps.load(Ordering::SeqCst);
        let key = shared.want_key.load(Ordering::SeqCst) && last_key.is_none_or(|t| t.elapsed() >= MIN_KEY_GAP);
        if key {
            shared.want_key.store(false, Ordering::SeqCst);
        }
        let t = Instant::now();
        last = t;
        let r = tokio::task::block_in_place(|| {
            VideoEncoder::encode(&mut encoder, &frame, key, mode, kbps, started.elapsed().as_millis() as u64)
        });
        shared.stats.busy(t);
        let e = match r {
            Ok(Some(e)) => e,
            Ok(None) => {
                shared.stats.dropped.fetch_add(1, Ordering::Relaxed);
                continue;
            }
            Err(e) => {
                log::warn!("screen encoding failed: {e:#}");
                encoder = None; // start over with a fresh encoder
                shared.want_key.store(true, Ordering::SeqCst);
                continue;
            }
        };
        if e.keyframe {
            last_key = Some(t);
        }
        seq += 1;
        shared.frames.fetch_add(1, Ordering::Relaxed);
        shared.stats.frames_out.fetch_add(1, Ordering::Relaxed);
        shared.stats.bytes.fetch_add(e.data.len() as u64, Ordering::Relaxed);
        let mut head = [0u8; 9];
        head[0..4].copy_from_slice(&(e.data.len() as u32).to_be_bytes());
        head[4] = if e.keyframe { FLAG_KEY } else { 0 };
        head[5..7].copy_from_slice(&(e.width as u16).to_be_bytes());
        head[7..9].copy_from_slice(&(e.height as u16).to_be_bytes());
        shared.encoded.send_replace(Some(Arc::new(EncodedFrame { seq, key: e.keyframe, head, data: e.data })));
    }
}

impl Screen {
    pub fn new(transport: Transport, store: Arc<Store>, disc: Discovery, me: String, source: Arc<dyn ScreenSource>, on_share: OnShare) -> Self {
        Self(Arc::new(Inner {
            transport,
            store,
            disc,
            me,
            source,
            on_share,
            outgoing: Mutex::new(None),
            starting: AtomicBool::new(false),
            incoming: Mutex::default(),
        }))
    }

    /// Start the loop that drops offered shares whose sharer is gone without saying so,
    /// and offers a group share to members who came online.
    pub fn start(&self) {
        let s = self.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(PING_EVERY).await;
                s.offer_to_group();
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
                group_id: i.group_id,
                outgoing: false,
                status: Status::Ended,
                reason: Some(reason.to_string()),
                viewers: 0,
                mode: ShareMode::default(),
                bitrate_kbps: 0,
            });
        }
    }

    /// Whether both `peer` and I are in this group.
    fn both_in_group(&self, group_id: &str, peer: &str) -> bool {
        matches!(self.0.store.group(group_id), Ok(Some(g)) if is_joined(&g, peer) && is_joined(&g, &self.0.me))
    }

    /// May `from` watch our current share with this id?
    fn may_watch(&self, id: &str, from: &str) -> bool {
        let target = self.0.outgoing.lock().unwrap().as_ref().filter(|o| o.id == id).map(|o| (o.peer_id.clone(), o.group_id.clone()));
        match target {
            Some((_, Some(g))) => self.both_in_group(&g, from),
            Some((peer, None)) => peer == from,
            None => false,
        }
    }

    /// Sharer side of `ScreenPing`.
    pub fn on_ping(&self, from: &str, id: &str) -> Response {
        if self.may_watch(id, from) { Response::Ok } else { Response::Error { message: "not sharing".into() } }
    }

    /// Test hook: forget the share without telling the viewer, as if this app had crashed.
    #[cfg(test)]
    pub fn forget_share_silently(&self) {
        self.0.outgoing.lock().unwrap().take();
    }

    /// Test hook: frames encoded for the current share (however many watch it).
    #[cfg(test)]
    pub fn frames_encoded(&self) -> u64 {
        self.0.outgoing.lock().unwrap().as_ref().map_or(0, |o| o.shared.frames.load(Ordering::Relaxed))
    }

    fn emit(&self, v: ShareView) {
        (self.0.on_share)(&v);
    }

    fn outgoing_view(&self) -> Option<ShareView> {
        self.0.outgoing.lock().unwrap().as_ref().map(|o| ShareView {
            id: o.id.clone(),
            peer_id: o.peer_id.clone(),
            group_id: o.group_id.clone(),
            outgoing: true,
            status: Status::Sharing,
            reason: None,
            viewers: o.shared.viewers.load(Ordering::SeqCst),
            mode: o.shared.mode(),
            bitrate_kbps: o.shared.kbps.load(Ordering::SeqCst),
        })
    }

    fn incoming_view(&self, id: &str) -> Option<ShareView> {
        self.0.incoming.lock().unwrap().get(id).map(|i| ShareView {
            id: id.to_string(),
            peer_id: i.peer_id.clone(),
            group_id: i.group_id.clone(),
            outgoing: false,
            status: if i.watching.is_some() { Status::Watching } else { Status::Offered },
            reason: None,
            viewers: 0,
            mode: ShareMode::default(),
            bitrate_kbps: 0,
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
    pub async fn start_share(&self, peer_id: &str, mode: ShareMode, kbps: u32) -> Result<ShareView> {
        self.start_sharing(peer_id, None, mode, kbps).await
    }

    /// Ask the system which screen or window to share, then offer it to the whole group.
    pub async fn start_group_share(&self, group_id: &str, mode: ShareMode, kbps: u32) -> Result<ShareView> {
        match self.0.store.group(group_id)? {
            Some(g) if is_joined(&g, &self.0.me) => {}
            _ => bail!("You're not in this group."),
        }
        self.start_sharing("", Some(group_id.to_string()), mode, kbps).await
    }

    /// Switch the current share between sharp and smooth (the next frame starts a new
    /// encoder, so viewers get a keyframe).
    pub fn set_mode(&self, mode: ShareMode) {
        let shared = self.0.outgoing.lock().unwrap().as_ref().map(|o| o.shared.clone());
        let Some(shared) = shared else { return };
        shared.smooth.store(mode == ShareMode::Smooth, Ordering::SeqCst);
        if let Some(v) = self.outgoing_view() {
            self.emit(v);
        }
    }

    /// Change the bitrate limit of the current share (kbit/s, see `video::BITRATE_AUTO`).
    pub fn set_bitrate(&self, kbps: u32) {
        let shared = self.0.outgoing.lock().unwrap().as_ref().map(|o| o.shared.clone());
        let Some(shared) = shared else { return };
        shared.kbps.store(kbps, Ordering::SeqCst);
        if let Some(v) = self.outgoing_view() {
            self.emit(v);
        }
    }

    /// Totals for the current share's stats line.
    pub fn share_stats(&self) -> Option<StatsView> {
        self.0.outgoing.lock().unwrap().as_ref().map(|o| o.shared.stats.view())
    }

    async fn start_sharing(&self, peer_id: &str, group_id: Option<String>, mode: ShareMode, kbps: u32) -> Result<ShareView> {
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
        let shared = Arc::new(Shared {
            encoded: watch::channel(None).0,
            want_key: AtomicBool::new(true),
            in_flight: AtomicUsize::new(0),
            sent: tokio::sync::Notify::new(),
            viewers: AtomicUsize::new(0),
            frames: AtomicU64::new(0),
            smooth: AtomicBool::new(mode == ShareMode::Smooth),
            kbps: AtomicU32::new(kbps),
            stats: Stats::default(),
        });
        let encoder = tokio::spawn(encode_loop(shared.clone(), capture.frames.clone(), stop.subscribe()));
        // Count captured frames (the encoder only sees the newest one).
        let counter = {
            let (mut rx, sh) = (capture.frames.clone(), shared.clone());
            tokio::spawn(async move {
                while rx.changed().await.is_ok() {
                    sh.stats.frames_in.fetch_add(1, Ordering::Relaxed);
                }
            })
        };
        {
            let mut out = self.0.outgoing.lock().unwrap();
            if out.is_some() {
                bail!("You're already sharing your screen.");
            }
            *out = Some(Outgoing {
                id: id.clone(),
                peer_id: peer_id.to_string(),
                group_id: group_id.clone(),
                started: Instant::now(),
                offered: HashSet::new(),
                stop,
                shared,
                _encoder: AbortOnDrop(encoder),
                _counter: AbortOnDrop(counter),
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

        if group_id.is_some() {
            self.offer_to_group();
            return Ok(view);
        }
        match self.0.transport.request(peer_id, &Request::ScreenOffer { id: id.clone(), group_id: None }).await {
            Ok(Response::Ok | Response::Have { .. }) => {
                if let Some(o) = self.0.outgoing.lock().unwrap().as_mut().filter(|o| o.id == id) {
                    o.offered.insert(peer_id.to_string());
                }
                Ok(view)
            }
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

    /// Offer our group share to online members who haven't had it yet.
    fn offer_to_group(&self) {
        let (id, gid, offered) = match self.0.outgoing.lock().unwrap().as_ref() {
            Some(o) => match &o.group_id {
                Some(g) => (o.id.clone(), g.clone(), o.offered.clone()),
                None => return,
            },
            None => return,
        };
        let members: Vec<String> = match self.0.store.group(&gid) {
            Ok(Some(g)) if is_joined(&g, &self.0.me) => g
                .members
                .iter()
                .filter(|m| m.joined && m.id != self.0.me && !offered.contains(&m.id))
                .filter(|m| self.0.disc.is_online(&m.id) || self.0.transport.is_connected(&m.id))
                .map(|m| m.id.clone())
                .collect(),
            _ => return,
        };
        for p in members {
            // Mark first so the next round doesn't send it twice; undone if it fails.
            match self.0.outgoing.lock().unwrap().as_mut().filter(|o| o.id == id) {
                Some(o) => o.offered.insert(p.clone()),
                None => return,
            };
            let s = self.clone();
            let req = Request::ScreenOffer { id: id.clone(), group_id: Some(gid.clone()) };
            let id = id.clone();
            tokio::spawn(async move {
                let ok = matches!(s.0.transport.request(&p, &req).await, Ok(Response::Ok));
                if !ok {
                    if let Some(o) = s.0.outgoing.lock().unwrap().as_mut().filter(|o| o.id == id) {
                        o.offered.remove(&p);
                    }
                }
            });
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
            group_id: out.group_id.clone(),
            outgoing: true,
            status: Status::Ended,
            reason: Some(reason.to_string()),
            viewers: 0,
            mode: ShareMode::default(),
            bitrate_kbps: 0,
        });
        let mut tell = out.offered.clone();
        if !out.peer_id.is_empty() {
            tell.insert(out.peer_id.clone());
        }
        let t = self.0.transport.clone();
        tokio::spawn(async move {
            let id = out.id.clone();
            drop(out); // stops the capture and the encoder
            for p in tell {
                let (t, id) = (t.clone(), id.clone());
                tokio::spawn(async move {
                    let _ = t.request(&p, &Request::ScreenStop { id }).await;
                });
            }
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
        let found = if self.may_watch(&h.id, &from) {
            let o = self.0.outgoing.lock().unwrap();
            o.as_ref().filter(|o| o.id == h.id).map(|o| (o.shared.clone(), o.stop.subscribe()))
        } else {
            None
        };
        let Some((shared, mut stop)) = found else {
            let _ = send.reset(1u32.into());
            return Ok(());
        };
        let mut encoded = shared.encoded.subscribe();
        shared.want_key.store(true, Ordering::SeqCst);
        shared.viewers.fetch_add(1, Ordering::SeqCst);
        if let Some(v) = self.outgoing_view() {
            self.emit(v);
        }

        // Keyframe requests from the viewer; EOF means it left.
        let (gone_tx, mut gone) = watch::channel(false);
        let sh = shared.clone();
        tokio::spawn(async move {
            let mut b = [0u8; 1];
            while recv.read_exact(&mut b).await.is_ok() {
                if b[0] == KEYFRAME_REQUEST {
                    sh.want_key.store(true, Ordering::SeqCst);
                }
            }
            let _ = gone_tx.send(true);
        });

        let mut last_seq = 0u64;
        let mut need_key = true;
        encoded.mark_changed();
        let result: Result<()> = async {
            loop {
                tokio::select! {
                    r = encoded.changed() => r?,
                    _ = stop.changed() => break,
                    _ = gone.changed() => break,
                }
                let Some(f) = encoded.borrow_and_update().clone() else { continue };
                // A missed frame breaks the ones after it: wait for a keyframe.
                if (need_key || f.seq != last_seq + 1) && !f.key {
                    need_key = true;
                    shared.want_key.store(true, Ordering::SeqCst);
                    continue;
                }
                need_key = false;
                last_seq = f.seq;
                let _sending = InFlight::new(&shared);
                send.write_all(&f.head).await?;
                send.write_all(&f.data).await?;
            }
            Ok(())
        }
        .await;
        let _ = send.finish();
        shared.viewers.fetch_sub(1, Ordering::SeqCst);
        if let Some(v) = self.outgoing_view() {
            self.emit(v);
        }
        if let Err(e) = result {
            log::debug!("screen viewer stream ended: {e:#}");
        }
        Ok(())
    }

    // ---- watching ----

    pub fn on_offer(&self, from: &str, id: String, group_id: Option<String>) -> Response {
        if !valid_id(&id) {
            return Response::Error { message: "invalid share".into() };
        }
        if let Some(g) = &group_id {
            if !self.both_in_group(g, from) {
                return Response::Error { message: "unknown group".into() };
            }
            // One presenter per group: they take over from us. If we both just started,
            // the larger share id stays (both sides decide the same way).
            let ours = self.0.outgoing.lock().unwrap().as_ref().and_then(|o| {
                (o.group_id.as_ref() == Some(g) && o.id != id).then(|| (o.id.clone(), o.started.elapsed()))
            });
            if let Some((our_id, age)) = ours {
                if age >= TAKEOVER_GRACE || our_id < id {
                    self.stop_share_id(&our_id, "Someone else started presenting.");
                } else {
                    return Response::Error { message: "someone else is presenting".into() };
                }
            }
        }
        self.0.incoming.lock().unwrap().entry(id.clone()).or_insert_with(|| Incoming {
            peer_id: from.to_string(),
            group_id: group_id.clone(),
            missed_pings: 0,
            watching: None,
            latest: Arc::default(),
            stats: Arc::default(),
            packets: Arc::default(),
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
        let (peer, latest, stats, packets) = {
            let inc = self.0.incoming.lock().unwrap();
            let i = inc.get(id).ok_or_else(|| anyhow!("They're no longer sharing."))?;
            if i.watching.is_some() {
                return Ok(());
            }
            (i.peer_id.clone(), i.latest.clone(), i.stats.clone(), i.packets.clone())
        };
        let s = self.clone();
        let id2 = id.to_string();
        // The task waits until its handle is stored, so it can't finish (and clear
        // `watching`) before we set it — that would leave the share stuck on "watching".
        let (go_tx, go_rx) = tokio::sync::oneshot::channel::<()>();
        let task = tokio::spawn(async move {
            let _ = go_rx.await;
            let r = s.receive(&id2, &peer, latest, stats, packets).await;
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

    async fn receive(&self, id: &str, peer: &str, latest: Arc<Mutex<Option<Arc<Vec<u8>>>>>, stats: Arc<Stats>, packets: Arc<Packets>) -> Result<()> {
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
        *packets.key_req.lock().unwrap() = Some(key_tx.clone());

        // Decode on a dedicated thread with a small queue; ask for a keyframe if
        // decoding fails or the decoder falls behind.
        let (pkt_tx, pkt_rx) = std::sync::mpsc::sync_channel::<Vec<u8>>(DECODE_QUEUE);
        let key2 = key_tx.clone();
        let st = stats.clone();
        std::thread::Builder::new().name("hezipeep-decoder".into()).spawn(move || {
            let mut dec = match VideoDecoder::new() {
                Ok(d) => d,
                Err(e) => return log::warn!("{e:#}"),
            };
            let mut seq = 0u32;
            for p in pkt_rx {
                let t = Instant::now();
                let r = dec.decode(&p, seq.wrapping_add(1));
                st.busy(t);
                match r {
                    Ok(Some(frame)) => {
                        seq = seq.wrapping_add(1);
                        st.frames_out.fetch_add(1, Ordering::Relaxed);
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
            stats.bytes.fetch_add(9 + len as u64, Ordering::Relaxed);
            stats.frames_in.fetch_add(1, Ordering::Relaxed);
            if packets.restart.swap(false, Ordering::SeqCst) {
                need_key = true;
            }
            if need_key && flags & FLAG_KEY == 0 {
                continue;
            }
            need_key = false;
            if packets.on.load(Ordering::SeqCst) {
                let mut q = packets.queue.lock().unwrap();
                if q.items.len() >= PACKET_QUEUE || q.bytes + len > PACKET_QUEUE_BYTES {
                    // The window isn't keeping up (or is hidden): start over at a keyframe.
                    q.items.clear();
                    q.bytes = 0;
                    q.stale = true;
                    stats.dropped.fetch_add(1, Ordering::Relaxed);
                    need_key = true;
                    continue;
                }
                q.seq = q.seq.wrapping_add(1);
                let seq = q.seq;
                q.bytes += len;
                q.items.push_back((seq, flags, data));
                continue;
            }
            match pkt_tx.try_send(data) {
                Ok(()) => {}
                Err(std::sync::mpsc::TrySendError::Full(_)) => {
                    stats.dropped.fetch_add(1, Ordering::Relaxed);
                    need_key = true;
                    let _ = key_tx.try_send(());
                }
                Err(std::sync::mpsc::TrySendError::Disconnected(_)) => bail!("decoder stopped"),
            }
        }
    }

    /// Have the viewer window decode the video itself (`on`), or get decoded pictures
    /// from `frame`. Either way it starts over at the next keyframe.
    pub fn set_packets(&self, id: &str, on: bool) {
        let p = self.0.incoming.lock().unwrap().get(id).map(|i| i.packets.clone());
        let Some(p) = p else { return };
        p.on.store(on, Ordering::SeqCst);
        {
            let mut q = p.queue.lock().unwrap();
            q.items.clear();
            q.bytes = 0;
            q.stale = false;
        }
        p.restart.store(true, Ordering::SeqCst);
        p.request_key();
    }

    /// Encoded frames received since the last call, for a window that decodes them
    /// itself: `[seq u32 LE][flags u8][len u32 LE][H.264 data]` each, in order. After a gap
    /// the first one is a keyframe.
    pub fn packets(&self, id: &str) -> Vec<u8> {
        let p = self.0.incoming.lock().unwrap().get(id).map(|i| i.packets.clone());
        let Some(p) = p else { return Vec::new() };
        let (items, stale) = {
            let mut q = p.queue.lock().unwrap();
            q.bytes = 0;
            (std::mem::take(&mut q.items), std::mem::take(&mut q.stale))
        };
        if stale {
            p.request_key();
        }
        let mut out = Vec::with_capacity(items.iter().map(|i| 9 + i.2.len()).sum());
        for (seq, flags, data) in items {
            out.extend_from_slice(&seq.to_le_bytes());
            out.push(flags);
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&data);
        }
        out
    }

    /// Totals for a watched share's stats line.
    pub fn watch_stats(&self, id: &str) -> Option<StatsView> {
        self.0.incoming.lock().unwrap().get(id).map(|i| i.stats.view())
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
