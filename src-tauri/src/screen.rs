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

use crate::audio::MicTap;
use crate::capture::{Capture, RawFrame, ScreenSource};
use crate::control::{InputBackend, Target};
use crate::discovery::Discovery;
use crate::record::{Recording, Saved, Video};
use crate::group::is_joined;
use crate::store::Store;
use crate::transport::{Request, Response, Transport, KIND_SCREEN};
use crate::sound::{Player, SoundBackend, SoundEncoder};
use crate::video::{ShareMode, VideoDecoder, VideoEncoder};
use anyhow::{anyhow, bail, Result};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::AsyncReadExt;
use tokio::sync::watch;

mod remote;

const MAX_FRAME_BYTES: usize = 16 << 20;
const MAX_HEADER: usize = 1024;
const KEYFRAME_REQUEST: u8 = 1;
/// Viewer → sharer: one more frame finished (decoded, or skipped). Sharers before 0.3.4
/// ignore it.
const FRAME_DONE: u8 = 2;
/// A viewer that acknowledges frames holds the encoder back while more than this many
/// frames it was sent are not decoded yet: a slow decoder lowers the frame rate instead
/// of falling behind and freezing.
const MAX_UNDECODED: u64 = 3;
/// In a group, a viewer that stays behind this long stops holding everyone back (and
/// skips to keyframes instead) until it has kept up this long again.
const SLOW_VIEWER: Duration = Duration::from_secs(2);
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
const MIN_KEY_GAP: Duration = Duration::from_millis(500);
/// QUIC datagram kind for a share's sound: `[3][share tag u32][seq u32][opus]`. Older
/// versions drop it (voice only takes kinds 1 and 2).
pub const DGRAM_SOUND: u8 = 3;
/// A share's sound stops playing (and frees the speakers) this long after its last packet.
const SOUND_IDLE: Duration = Duration::from_secs(3);

/// Two members who start presenting within this time: the larger share id stays.
const TAKEOVER_GRACE: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    /// We are sharing.
    Sharing,
    /// The peer is sharing with us; not watching.
    Offered,
    /// The peer is sharing with us and we are watching.
    Watching,
    #[default]
    Ended,
}

/// Remote control of a share. Incoming: where we are with controlling it. Outgoing: the
/// state of whoever controls it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ControlStatus {
    #[default]
    None,
    /// Incoming: we asked and wait for the sharer.
    Requested,
    /// Incoming: the sharer offered us control.
    Offered,
    /// Controlling (incoming), or being controlled (outgoing).
    Active,
    /// Like active, but the sharer is using their own mouse or keyboard right now.
    Paused,
}

#[derive(Clone, Debug, Default, Serialize)]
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
    /// Outgoing: the PC's sound is shared too.
    pub sound: bool,
    /// Incoming: we may ask to control it. Outgoing: it can be controlled.
    pub can_control: bool,
    pub control: ControlStatus,
    /// Outgoing: who controls it.
    pub controller: Option<String>,
    /// Outgoing: who we offered control to (waiting for their answer).
    pub control_offer: Option<String>,
    /// Outgoing: viewers asking for control, oldest first.
    pub control_requests: Vec<String>,
    /// Outgoing: who is watching.
    pub watchers: Vec<String>,
    /// Outgoing: we're recording it. Incoming: the sharer is recording it.
    pub recording: bool,
}

/// A recording of our share that finished (sent as the `recording` event).
#[derive(Clone, Debug, Default, Serialize)]
pub struct RecordingView {
    pub share_id: String,
    /// 1:1: who we shared with. Group: empty.
    pub peer_id: String,
    pub group_id: Option<String>,
    /// The files saved (more than one if the picture size changed while recording).
    pub files: Vec<String>,
    /// Why it stopped early, or why nothing was saved.
    pub error: Option<String>,
}

pub type OnRecording = Arc<dyn Fn(&RecordingView) + Send + Sync>;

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
    /// Keyframes made (sharer) or received (viewer).
    keys: AtomicU64,
    /// Viewer: times it dropped frames to start over at a keyframe.
    restarts: AtomicU64,
    /// Sharer: time the encoder waited for viewers (network or decoding).
    wait_us: AtomicU64,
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
            keys: l(&self.keys),
            restarts: l(&self.restarts),
            wait_us: l(&self.wait_us),
            lost_packets: 0,
            rtt_ms: 0.0,
            sound: false,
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
    pub keys: u64,
    pub restarts: u64,
    pub wait_us: u64,
    /// Viewer: packets the connection lost so far, and its round-trip time.
    pub lost_packets: u64,
    pub rtt_ms: f64,
    /// Viewer: the share's sound is playing.
    pub sound: bool,
}

pub type OnShare = Arc<dyn Fn(&ShareView) + Send + Sync>;

#[derive(Serialize, Deserialize)]
struct Header {
    id: String,
    /// The viewer sends `FRAME_DONE` for every frame (0.3.4 on).
    #[serde(default)]
    acks: bool,
}

/// One encoded frame, shared by every viewer.
struct EncodedFrame {
    seq: u64,
    key: bool,
    head: [u8; 9],
    data: bytes::Bytes,
}

/// Our share's recording, while it runs.
struct ActiveRecording {
    /// Tells this recording apart from a later one (its end is reported from its thread).
    n: u64,
    rec: Recording,
}

/// State shared between a share's encoder and its viewers.
struct Shared {
    encoded: watch::Sender<Option<Arc<EncodedFrame>>>,
    want_key: AtomicBool,
    /// Viewers in the middle of sending a frame.
    in_flight: AtomicUsize,
    /// Signalled whenever a viewer finished sending a frame or decoding one.
    sent: tokio::sync::Notify,
    /// Viewers that acknowledge decoded frames.
    paced: Mutex<Vec<Arc<Pace>>>,
    viewers: AtomicUsize,
    /// Frames encoded so far.
    frames: AtomicU64,
    /// Smooth (60 fps) instead of sharp (30 fps); can change while sharing.
    smooth: AtomicBool,
    /// Bitrate limit in kbit/s; can change while sharing.
    kbps: AtomicU32,
    /// Share the PC's sound too; can change while sharing.
    sound: AtomicBool,
    /// Who is watching (peer id → open streams), for the sound datagrams.
    watchers: Mutex<HashMap<String, usize>>,
    stats: Stats,
    /// Frames and sound also go here while recording.
    recording: Mutex<Option<ActiveRecording>>,
    /// Wakes the encoder without a new captured picture (a recording started on a still screen).
    kick: tokio::sync::Notify,
}

impl Shared {
    fn mode(&self) -> ShareMode {
        if self.smooth.load(Ordering::SeqCst) { ShareMode::Smooth } else { ShareMode::Sharp }
    }

    fn recording(&self) -> bool {
        self.recording.lock().unwrap().is_some()
    }

    /// Sending the PC's sound to viewers: switched on and someone watches.
    fn sending_sound(&self) -> bool {
        self.sound.load(Ordering::SeqCst) && !self.watchers.lock().unwrap().is_empty()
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
    _sound: AbortOnDrop,
    /// Where the shared screen or window is (for remote control).
    target: Option<Target>,
    can_control: bool,
    control: remote::OutControl,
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
    /// The share's sound, while it is coming in.
    sound: Option<IncomingSound>,
    /// Volume for its sound, 0..=1.
    volume: f32,
    /// The sharer lets us ask for control.
    can_control: bool,
    control: remote::InControl,
    /// The sharer is recording it.
    recording: bool,
}

struct IncomingSound {
    player: Arc<Player>,
    /// The open speakers (set once the device opened).
    _out: Option<Box<dyn Send>>,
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
    /// Messages to the sharer (set while receiving).
    up: Mutex<Option<Arc<Upstream>>>,
    /// Frames handed to the window, and how many of those were acknowledged to the sharer
    /// (both since receiving started).
    handed: AtomicU64,
    acked: AtomicU64,
}

/// Messages from a viewer to the sharer, written by one task: a keyframe request and
/// acknowledgements of finished frames.
#[derive(Default)]
struct Upstream {
    key: AtomicBool,
    done: AtomicU64,
    wake: tokio::sync::Notify,
}

impl Upstream {
    fn request_key(&self) {
        self.key.store(true, Ordering::SeqCst);
        self.wake.notify_one();
    }

    fn done(&self, n: u64) {
        if n > 0 {
            self.done.fetch_add(n, Ordering::SeqCst);
            self.wake.notify_one();
        }
    }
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
    fn upstream(&self) -> Option<Arc<Upstream>> {
        self.up.lock().unwrap().clone()
    }

    fn request_key(&self) {
        if let Some(up) = self.upstream() {
            up.request_key();
        }
    }

    fn done(&self, n: u64) {
        if let Some(up) = self.upstream() {
            up.done(n);
        }
    }
}

struct Inner {
    transport: Transport,
    store: Arc<Store>,
    disc: Discovery,
    me: String,
    source: Arc<dyn ScreenSource>,
    sound: Arc<dyn SoundBackend>,
    /// Injects a remote controller's input.
    input: Arc<dyn InputBackend>,
    /// Speakers for shares' sound (device id; "" = default).
    speaker: Mutex<String>,
    on_share: OnShare,
    outgoing: Mutex<Option<Outgoing>>,
    /// Guards against starting two shares while the system picker is open.
    starting: AtomicBool,
    incoming: Mutex<HashMap<String, Incoming>>,
    /// The active call's microphone, mixed into recordings.
    mic: Arc<MicTap>,
    on_recording: OnRecording,
    /// Recordings end on their own thread; work from there is spawned on this runtime.
    rt: tokio::runtime::Handle,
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

/// How far a viewer that acknowledges frames is behind.
#[derive(Default)]
struct Pace {
    sent: AtomicU64,
    done: AtomicU64,
    state: Mutex<PaceState>,
}

struct PaceState {
    /// Whether this viewer currently holds the encoder back.
    pacing: bool,
    /// Start of the current run of being behind (while pacing) or keeping up (while not).
    since: Option<Instant>,
}

impl Default for PaceState {
    fn default() -> Self {
        Self { pacing: true, since: None }
    }
}

impl Pace {
    /// Whether the encoder should wait for this viewer. With other viewers watching, one
    /// that stays behind for `SLOW_VIEWER` stops counting until it keeps up again.
    fn holds_back(&self, others: bool) -> bool {
        let behind = self.sent.load(Ordering::SeqCst).saturating_sub(self.done.load(Ordering::SeqCst)) > MAX_UNDECODED;
        let mut s = self.state.lock().unwrap();
        if !others {
            *s = PaceState::default();
            return behind;
        }
        // A change of streak: behind while pacing, or keeping up while not.
        let streak = if s.pacing { behind } else { !behind };
        if !streak {
            s.since = None;
        } else if s.since.get_or_insert_with(Instant::now).elapsed() >= SLOW_VIEWER {
            s.pacing = !s.pacing;
            s.since = None;
        }
        s.pacing && behind
    }
}

/// Wait until no viewer is still sending the previous frame or has too many frames left to
/// decode, at most `MAX_WAIT_FOR_VIEWERS`.
async fn wait_for_viewers(shared: &Shared) {
    let t = Instant::now();
    let deadline = tokio::time::Instant::now() + MAX_WAIT_FOR_VIEWERS;
    loop {
        let sent = shared.sent.notified();
        tokio::pin!(sent);
        sent.as_mut().enable(); // registered before checking, so no wake-up is missed
        let busy = shared.in_flight.load(Ordering::SeqCst) > 0 || {
            let paced = shared.paced.lock().unwrap();
            let others = shared.viewers.load(Ordering::SeqCst) > 1;
            paced.iter().any(|p| p.holds_back(others))
        };
        if !busy || tokio::time::timeout_at(deadline, sent).await.is_err() {
            break;
        }
    }
    shared.stats.wait_us.fetch_add(t.elapsed().as_micros() as u64, Ordering::Relaxed);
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
    // When the next frame is due. Frames keep to a fixed grid of frame times: measuring
    // each wait from the previous frame let timer overshoot (≥1 ms per frame) pile up
    // until a captured frame was skipped, about once a second at 60 Hz (a visible hiccup),
    // and a 75 or 144 Hz screen came out at ~56 fps with uneven gaps.
    let mut next = tokio::time::Instant::now();
    let mut last_key: Option<Instant> = None;
    let mut seq = 0u64;
    frames.mark_changed(); // the current picture counts as new
    loop {
        tokio::select! {
            r = frames.changed() => if r.is_err() { break },
            _ = shared.kick.notified() => {}
            _ = stop.changed() => break,
        }
        if shared.viewers.load(Ordering::SeqCst) == 0 && !shared.recording() {
            shared.want_key.store(true, Ordering::SeqCst);
            continue;
        }
        // A frame that comes a little early for its slot (within `slack`, capture jitter)
        // goes at once; earlier than that, wait for the slot and take the newest picture then.
        let mode = shared.mode();
        let period = Duration::from_secs_f32(1.0 / mode.fps());
        let slack = period / 4;
        if next.saturating_duration_since(tokio::time::Instant::now()) > slack {
            tokio::time::sleep_until(next).await;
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
        // Stay on the grid; after a late frame (slow viewers, a static screen) start a new
        // grid rather than sending a burst to catch up.
        next = (next + period).max(tokio::time::Instant::now() + period - slack);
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
        if e.keyframe {
            shared.stats.keys.fetch_add(1, Ordering::Relaxed);
        }
        let mut head = [0u8; 9];
        head[0..4].copy_from_slice(&(e.data.len() as u32).to_be_bytes());
        head[4] = if e.keyframe { FLAG_KEY } else { 0 };
        head[5..7].copy_from_slice(&(e.width as u16).to_be_bytes());
        head[7..9].copy_from_slice(&(e.height as u16).to_be_bytes());
        let data = bytes::Bytes::from(e.data);
        if let Some(r) = shared.recording.lock().unwrap().as_ref() {
            // A frame the recording had no room for: it waits for the next keyframe.
            let v = Video { at: t, seq, key: e.keyframe, width: e.width as u16, height: e.height as u16, data: data.clone() };
            if !r.rec.video(v) {
                shared.want_key.store(true, Ordering::SeqCst);
            }
        }
        shared.encoded.send_replace(Some(Arc::new(EncodedFrame { seq, key: e.keyframe, head, data })));
    }
}

impl Screen {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        transport: Transport,
        store: Arc<Store>,
        disc: Discovery,
        me: String,
        source: Arc<dyn ScreenSource>,
        sound: Arc<dyn SoundBackend>,
        input: Arc<dyn InputBackend>,
        speaker: String,
        on_share: OnShare,
        mic: Arc<MicTap>,
        on_recording: OnRecording,
    ) -> Self {
        Self(Arc::new(Inner {
            transport,
            store,
            disc,
            me,
            source,
            sound,
            input,
            speaker: Mutex::new(speaker),
            on_share,
            outgoing: Mutex::new(None),
            starting: AtomicBool::new(false),
            incoming: Mutex::default(),
            mic,
            on_recording,
            rt: tokio::runtime::Handle::current(),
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
                // Free the speakers of shares whose sound stopped.
                for i in s.0.incoming.lock().unwrap().values_mut() {
                    if i.sound.as_ref().is_some_and(|x| x.player.idle() > SOUND_IDLE) {
                        i.sound = None;
                    }
                }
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
                ..Default::default()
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
            sound: o.shared.sound.load(Ordering::SeqCst),
            can_control: o.can_control,
            control: o.control.status(),
            controller: o.control.controller.clone(),
            control_offer: o.control.offer.clone(),
            control_requests: o.control.requests.clone(),
            watchers: {
                let mut w: Vec<String> = o.shared.watchers.lock().unwrap().keys().cloned().collect();
                w.sort();
                w
            },
            recording: o.shared.recording(),
        })
    }

    fn incoming_view(&self, id: &str) -> Option<ShareView> {
        self.0.incoming.lock().unwrap().get(id).map(|i| ShareView {
            id: id.to_string(),
            peer_id: i.peer_id.clone(),
            group_id: i.group_id.clone(),
            outgoing: false,
            status: if i.watching.is_some() { Status::Watching } else { Status::Offered },
            can_control: i.can_control,
            control: i.control.status,
            recording: i.recording,
            ..Default::default()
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
    pub async fn start_share(&self, peer_id: &str, mode: ShareMode, kbps: u32, sound: bool) -> Result<ShareView> {
        self.start_sharing(peer_id, None, mode, kbps, sound).await
    }

    /// Ask the system which screen or window to share, then offer it to the whole group.
    pub async fn start_group_share(&self, group_id: &str, mode: ShareMode, kbps: u32, sound: bool) -> Result<ShareView> {
        match self.0.store.group(group_id)? {
            Some(g) if is_joined(&g, &self.0.me) => {}
            _ => bail!("You're not in this group."),
        }
        self.start_sharing("", Some(group_id.to_string()), mode, kbps, sound).await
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

    /// Share the PC's sound with the current share, or stop.
    pub fn set_sound(&self, on: bool) {
        let shared = self.0.outgoing.lock().unwrap().as_ref().map(|o| o.shared.clone());
        let Some(shared) = shared else { return };
        shared.sound.store(on, Ordering::SeqCst);
        if let Some(v) = self.outgoing_view() {
            self.emit(v);
        }
    }

    /// Record the current share into `dir/<title>.mp4` (or `<title> (1).mp4`, … if taken).
    pub fn start_recording(&self, dir: &Path, title: &str) -> Result<ShareView> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let found = self.0.outgoing.lock().unwrap().as_ref().map(|o| (o.id.clone(), o.peer_id.clone(), o.group_id.clone(), o.shared.clone()));
        let Some((id, peer_id, group_id, shared)) = found else { bail!("You're not sharing your screen.") };
        if shared.recording() {
            bail!("You're already recording.");
        }
        let path = crate::files::unique_path(dir, &crate::files::safe_name(&format!("{}.mp4", title.trim())));
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let sh = shared.clone();
        let request_key = Box::new(move || sh.want_key.store(true, Ordering::SeqCst));
        let s = self.clone();
        let (id2, sh2) = (id.clone(), shared.clone());
        let done = Box::new(move |saved: Saved| {
            // Runs on the recording's thread once its file is closed. If it stopped by
            // itself (a write error), the share stops showing it as recording.
            let ours = {
                let mut r = sh2.recording.lock().unwrap();
                if r.as_ref().is_some_and(|r| r.n == n) { r.take() } else { None }
            };
            if let Some(r) = ours {
                // Dropping it here (not in the lock) only sets a flag: this thread is done.
                drop(r);
                if let Some(v) = s.outgoing_view().filter(|v| v.id == id2) {
                    s.emit(v);
                    s.tell_recording(&id2, false);
                }
            }
            (s.0.on_recording)(&RecordingView {
                share_id: id2,
                peer_id,
                group_id,
                files: saved.files.iter().map(|f| f.to_string_lossy().to_string()).collect(),
                error: saved.error,
            });
        });
        let rec = Recording::start(path, self.0.mic.clone(), request_key, done)?;
        {
            let mut r = shared.recording.lock().unwrap();
            if r.is_some() {
                bail!("You're already recording.");
            }
            *r = Some(ActiveRecording { n, rec });
        }
        shared.want_key.store(true, Ordering::SeqCst);
        shared.kick.notify_one();
        self.tell_recording(&id, true);
        let view = self.outgoing_view().ok_or_else(|| anyhow!("You're not sharing your screen."))?;
        self.emit(view.clone());
        Ok(view)
    }

    /// Stop recording the current share (the file is finished in the background and
    /// reported with the `recording` event).
    pub fn stop_recording(&self) {
        let found = self.0.outgoing.lock().unwrap().as_ref().map(|o| (o.id.clone(), o.shared.clone()));
        let Some((id, shared)) = found else { return };
        let taken = shared.recording.lock().unwrap().take();
        if taken.is_some() {
            drop(taken);
            self.tell_recording(&id, false);
            if let Some(v) = self.outgoing_view() {
                self.emit(v);
            }
        }
    }

    /// Tell everyone our share was offered to that we started or stopped recording it.
    fn tell_recording(&self, id: &str, on: bool) {
        let tell = match self.0.outgoing.lock().unwrap().as_ref().filter(|o| o.id == id) {
            Some(o) => {
                let mut t = o.offered.clone();
                if !o.peer_id.is_empty() {
                    t.insert(o.peer_id.clone());
                }
                t
            }
            None => return,
        };
        for p in tell {
            let (t, req) = (self.0.transport.clone(), Request::ScreenRecording { id: id.to_string(), on });
            self.0.rt.spawn(async move {
                let _ = t.request(&p, &req).await;
            });
        }
    }

    /// Speakers for shares' sound (from Settings).
    pub fn set_speaker(&self, device: &str) {
        *self.0.speaker.lock().unwrap() = device.to_string();
    }

    /// Volume of a watched share's sound, 0..=1.
    pub fn set_volume(&self, id: &str, volume: f32) {
        if let Some(i) = self.0.incoming.lock().unwrap().get_mut(id) {
            i.volume = volume.clamp(0.0, 1.0);
            if let Some(x) = &i.sound {
                x.player.set_volume(i.volume);
            }
        }
    }

    async fn start_sharing(&self, peer_id: &str, group_id: Option<String>, mode: ShareMode, kbps: u32, sound: bool) -> Result<ShareView> {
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
            paced: Mutex::default(),
            viewers: AtomicUsize::new(0),
            frames: AtomicU64::new(0),
            smooth: AtomicBool::new(mode == ShareMode::Smooth),
            kbps: AtomicU32::new(kbps),
            sound: AtomicBool::new(sound),
            watchers: Mutex::default(),
            stats: Stats::default(),
            recording: Mutex::default(),
            kick: tokio::sync::Notify::new(),
        });
        let encoder = tokio::spawn(encode_loop(shared.clone(), capture.frames.clone(), stop.subscribe()));
        let sound_task = tokio::spawn(sound_loop(self.clone(), shared.clone(), share_tag(&id), stop.subscribe()));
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
                _sound: AbortOnDrop(sound_task),
                target: capture.target,
                can_control: self.0.input.supports(capture.target),
                control: remote::OutControl::default(),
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
        let control = view.can_control;
        match self.0.transport.request(peer_id, &Request::ScreenOffer { id: id.clone(), group_id: None, control, recording: false }).await {
            Ok(Response::Ok | Response::Have { .. } | Response::Avatar { .. }) => {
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
        let (id, gid, offered, control, shared) = match self.0.outgoing.lock().unwrap().as_ref() {
            Some(o) => match &o.group_id {
                Some(g) => (o.id.clone(), g.clone(), o.offered.clone(), o.can_control, o.shared.clone()),
                None => return,
            },
            None => return,
        };
        let recording = shared.recording();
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
            let req = Request::ScreenOffer { id: id.clone(), group_id: Some(gid.clone()), control, recording };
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
        // The recording finishes its file and reports on its own.
        drop(out.shared.recording.lock().unwrap().take());
        self.emit(ShareView {
            id: out.id.clone(),
            peer_id: out.peer_id.clone(),
            group_id: out.group_id.clone(),
            outgoing: true,
            status: Status::Ended,
            reason: Some(reason.to_string()),
            viewers: 0,
            ..Default::default()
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
        *shared.watchers.lock().unwrap().entry(from.clone()).or_insert(0) += 1;
        if let Some(v) = self.outgoing_view() {
            self.emit(v);
        }

        // A viewer that acknowledges frames sets the pace (see `wait_for_viewers`).
        let pace = h.acks.then(|| {
            let p = Arc::new(Pace::default());
            shared.paced.lock().unwrap().push(p.clone());
            p
        });
        struct Unpace(Arc<Shared>, Option<Arc<Pace>>);
        impl Drop for Unpace {
            fn drop(&mut self) {
                if let Some(p) = &self.1 {
                    self.0.paced.lock().unwrap().retain(|x| !Arc::ptr_eq(x, p));
                    self.0.sent.notify_waiters();
                }
            }
        }
        let _unpace = Unpace(shared.clone(), pace.clone());

        // Keyframe requests and acknowledgements from the viewer; EOF means it left.
        let (gone_tx, mut gone) = watch::channel(false);
        let (sh, pc) = (shared.clone(), pace.clone());
        tokio::spawn(async move {
            let mut b = [0u8; 256];
            while let Ok(Some(n)) = recv.read(&mut b).await {
                for &m in &b[..n] {
                    match m {
                        KEYFRAME_REQUEST => sh.want_key.store(true, Ordering::SeqCst),
                        FRAME_DONE => {
                            if let Some(p) = &pc {
                                p.done.fetch_add(1, Ordering::SeqCst);
                            }
                        }
                        _ => {}
                    }
                }
                sh.sent.notify_waiters();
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
                if let Some(p) = &pace {
                    p.sent.fetch_add(1, Ordering::SeqCst);
                }
                let _sending = InFlight::new(&shared);
                send.write_all(&f.head).await?;
                send.write_all(&f.data).await?;
                #[cfg(test)]
                if let Some(mbps) = std::env::var("HEZIPEEP_TEST_LINK_MBPS").ok().and_then(|m| m.parse::<f64>().ok()) {
                    // A slower link than loopback, for tests.
                    tokio::time::sleep(Duration::from_secs_f64(f.data.len() as f64 * 8.0 / (mbps * 1e6))).await;
                }
            }
            Ok(())
        }
        .await;
        let _ = send.finish();
        shared.viewers.fetch_sub(1, Ordering::SeqCst);
        let left = {
            let mut w = shared.watchers.lock().unwrap();
            match w.get_mut(&from) {
                Some(n) => {
                    *n -= 1;
                    *n == 0 && w.remove(&from).is_some()
                }
                None => false,
            }
        };
        if left {
            self.control_viewer_left(&h.id, &from);
        }
        if let Some(v) = self.outgoing_view() {
            self.emit(v);
        }
        if let Err(e) = result {
            log::debug!("screen viewer stream ended: {e:#}");
        }
        Ok(())
    }

    // ---- watching ----

    pub fn on_offer(&self, from: &str, id: String, group_id: Option<String>, control: bool, recording: bool) -> Response {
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
        let mut inc = self.0.incoming.lock().unwrap();
        let i = inc.entry(id.clone()).or_insert_with(|| Incoming {
            peer_id: from.to_string(),
            group_id: group_id.clone(),
            missed_pings: 0,
            watching: None,
            latest: Arc::default(),
            stats: Arc::default(),
            packets: Arc::default(),
            sound: None,
            volume: 1.0,
            can_control: control,
            control: remote::InControl::default(),
            recording,
        });
        if i.peer_id == from {
            i.recording = recording;
        }
        drop(inc);
        if let Some(v) = self.incoming_view(&id) {
            self.emit(v);
        }
        Response::Ok
    }

    pub fn on_stop(&self, from: &str, id: &str) -> Response {
        self.drop_incoming(id, from, "They stopped sharing.");
        Response::Ok
    }

    /// The sharer started or stopped recording a share offered to us.
    pub fn on_recording(&self, from: &str, id: &str, on: bool) -> Response {
        let changed = match self.0.incoming.lock().unwrap().get_mut(id) {
            Some(i) if i.peer_id == from => std::mem::replace(&mut i.recording, on) != on,
            _ => return Response::Error { message: "unknown share".into() },
        };
        if changed {
            if let Some(v) = self.incoming_view(id) {
                self.emit(v);
            }
        }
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
                        i.sound = None;
                        i.control.reset();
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
        self.stop_control(id);
        let h = self.0.incoming.lock().unwrap().get_mut(id).and_then(|i| {
            i.sound = None;
            i.watching.take()
        });
        if let Some(h) = h {
            h.abort();
            if let Some(v) = self.incoming_view(id) {
                self.emit(v);
            }
        }
    }

    async fn receive(&self, id: &str, peer: &str, latest: Arc<Mutex<Option<Arc<Vec<u8>>>>>, stats: Arc<Stats>, packets: Arc<Packets>) -> Result<()> {
        let (mut send, mut recv) = self.0.transport.open_stream(peer, KIND_SCREEN).await?;
        let h = serde_json::to_vec(&Header { id: id.to_string(), acks: true })?;
        send.write_all(&(h.len() as u32).to_be_bytes()).await?;
        send.write_all(&h).await?;

        // Keyframe requests and acknowledgements go out on their own task. Reading and
        // writing in one `select!` would cancel half-finished reads (quinn's `read_exact`
        // is not cancel-safe) and desynchronize the frame stream.
        let up = Arc::new(Upstream::default());
        let up2 = up.clone();
        let writer = tokio::spawn(async move {
            loop {
                up2.wake.notified().await;
                if up2.key.swap(false, Ordering::SeqCst) && send.write_all(&[KEYFRAME_REQUEST]).await.is_err() {
                    break;
                }
                let mut n = up2.done.swap(0, Ordering::SeqCst);
                while n > 0 {
                    let k = n.min(256);
                    if send.write_all(&vec![FRAME_DONE; k as usize]).await.is_err() {
                        return;
                    }
                    n -= k;
                }
            }
            let _ = send.finish();
        });
        let _writer = AbortOnDrop(writer);
        *packets.up.lock().unwrap() = Some(up.clone());
        packets.handed.store(0, Ordering::SeqCst);
        packets.acked.store(0, Ordering::SeqCst);

        // Decode on a dedicated thread with a small queue; ask for a keyframe if
        // decoding fails or the decoder falls behind.
        let (pkt_tx, pkt_rx) = std::sync::mpsc::sync_channel::<Vec<u8>>(DECODE_QUEUE);
        let up3 = up.clone();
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
                up3.done(1);
                match r {
                    Ok(Some(frame)) => {
                        seq = seq.wrapping_add(1);
                        st.frames_out.fetch_add(1, Ordering::Relaxed);
                        *latest.lock().unwrap() = Some(Arc::new(frame));
                    }
                    Ok(None) => {}
                    Err(e) => {
                        log::debug!("{e:#}");
                        up3.request_key();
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
            if flags & FLAG_KEY != 0 {
                stats.keys.fetch_add(1, Ordering::Relaxed);
            }
            if packets.restart.swap(false, Ordering::SeqCst) {
                need_key = true;
            }
            if need_key && flags & FLAG_KEY == 0 {
                up.done(1); // skipped
                continue;
            }
            need_key = false;
            if packets.on.load(Ordering::SeqCst) {
                let mut q = packets.queue.lock().unwrap();
                if q.items.len() >= PACKET_QUEUE || q.bytes + len > PACKET_QUEUE_BYTES {
                    // The window isn't keeping up (or is hidden): start over at a keyframe.
                    up.done(q.items.len() as u64 + 1);
                    q.items.clear();
                    q.bytes = 0;
                    q.stale = true;
                    stats.dropped.fetch_add(1, Ordering::Relaxed);
                    stats.restarts.fetch_add(1, Ordering::Relaxed);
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
                    up.done(1);
                    stats.dropped.fetch_add(1, Ordering::Relaxed);
                    stats.restarts.fetch_add(1, Ordering::Relaxed);
                    need_key = true;
                    up.request_key();
                }
                Err(std::sync::mpsc::TrySendError::Disconnected(_)) => bail!("decoder stopped"),
            }
        }
    }

    /// A sound datagram from a sharer (`DGRAM_SOUND`). Played only while watching.
    pub fn on_sound(&self, from: &str, d: &[u8]) {
        if d.len() < 10 {
            return;
        }
        let tag = u32::from_be_bytes([d[1], d[2], d[3], d[4]]);
        let seq = u32::from_be_bytes([d[5], d[6], d[7], d[8]]);
        let opened = {
            let mut inc = self.0.incoming.lock().unwrap();
            let Some((id, i)) = inc
                .iter_mut()
                .find(|(id, i)| i.peer_id == from && i.watching.is_some() && share_tag(id) == tag)
            else {
                return;
            };
            match &i.sound {
                Some(x) => {
                    x.player.receive(seq, &d[9..]);
                    None
                }
                None => {
                    let Ok(player) = Player::new(i.volume) else { return };
                    let player = Arc::new(player);
                    player.receive(seq, &d[9..]);
                    i.sound = Some(IncomingSound { player: player.clone(), _out: None });
                    Some((id.clone(), player))
                }
            }
        };
        // Open the speakers off this task (it can take a moment).
        if let Some((id, player)) = opened {
            let (s, backend, speaker) = (self.clone(), self.0.sound.clone(), self.0.speaker.lock().unwrap().clone());
            tokio::task::spawn_blocking(move || match backend.play(&speaker, player.clone()) {
                Ok(out) => {
                    let mut inc = s.0.incoming.lock().unwrap();
                    if let Some(x) = inc.get_mut(&id).and_then(|i| i.sound.as_mut()).filter(|x| Arc::ptr_eq(&x.player, &player)) {
                        x._out = Some(out);
                    }
                }
                Err(e) => log::warn!("can't play the shared sound: {e:#}"),
            });
        }
    }

    /// Have the viewer window decode the video itself (`on`), or get decoded pictures
    /// from `frame`. Either way it starts over at the next keyframe.
    pub fn set_packets(&self, id: &str, on: bool) {
        let p = self.0.incoming.lock().unwrap().get(id).map(|i| i.packets.clone());
        let Some(p) = p else { return };
        p.on.store(on, Ordering::SeqCst);
        let dropped = {
            let mut q = p.queue.lock().unwrap();
            let n = q.items.len() as u64;
            q.items.clear();
            q.bytes = 0;
            q.stale = false;
            n
        };
        p.done(dropped);
        p.restart.store(true, Ordering::SeqCst);
        p.request_key();
    }

    /// Encoded frames received since the last call, for a window that decodes them
    /// itself: `[seq u32 LE][flags u8][len u32 LE][H.264 data]` each, in order. After a gap
    /// the first one is a keyframe. `backlog`: frames the window was given but hasn't
    /// shown yet; everything else it was given counts as done (acknowledged to the sharer).
    /// Reporting the backlog rather than a count can't drift, and it resets with the decoder.
    pub fn packets(&self, id: &str, backlog: u64) -> Vec<u8> {
        let p = self.0.incoming.lock().unwrap().get(id).map(|i| i.packets.clone());
        let Some(p) = p else { return Vec::new() };
        let done = p.handed.load(Ordering::SeqCst).saturating_sub(backlog);
        let before = p.acked.fetch_max(done, Ordering::SeqCst);
        p.done(done.saturating_sub(before));
        let (items, stale) = {
            let mut q = p.queue.lock().unwrap();
            q.bytes = 0;
            (std::mem::take(&mut q.items), std::mem::take(&mut q.stale))
        };
        if stale {
            p.request_key();
        }
        p.handed.fetch_add(items.len() as u64, Ordering::SeqCst);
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
        let (mut v, peer) = {
            let inc = self.0.incoming.lock().unwrap();
            let i = inc.get(id)?;
            let mut v = i.stats.view();
            v.sound = i.sound.as_ref().is_some_and(|x| x.player.idle() < Duration::from_secs(1));
            (v, i.peer_id.clone())
        };
        if let Some((lost, rtt)) = self.0.transport.path_stats(&peer) {
            v.lost_packets = lost;
            v.rtt_ms = rtt.as_secs_f64() * 1000.0;
        }
        Some(v)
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

/// Identifies a share in sound datagrams: the first 4 bytes of its id.
fn share_tag(id: &str) -> u32 {
    id.get(..8).and_then(|h| u32::from_str_radix(h, 16).ok()).unwrap_or(0)
}

/// Capture, encode and send the PC's sound while it is switched on and someone watches.
async fn sound_loop(screen: Screen, shared: Arc<Shared>, tag: u32, mut stop: watch::Receiver<bool>) {
    let (backend, transport) = (screen.0.sound.clone(), screen.0.transport.clone());
    // Captured while it goes to viewers, or while recording (a recording always has the
    // PC's sound; the switch only decides what viewers hear).
    let wanted = |s: &Shared| s.sending_sound() || s.recording();
    let mut seq = 0u32;
    loop {
        // Off, or nobody watching.
        while !wanted(&shared) {
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis(200)) => {}
                _ = stop.changed() => return,
            }
        }
        let b = backend.clone();
        let mut cap = match tokio::task::spawn_blocking(move || b.capture()).await {
            Ok(Ok(c)) => c,
            Ok(Err(e)) => {
                log::warn!("can't capture the sound: {e:#}");
                if shared.sound.swap(false, Ordering::SeqCst) {
                    if let Some(mut v) = screen.outgoing_view() {
                        v.reason = Some(format!("The sound can't be shared: {e}"));
                        screen.emit(v);
                    }
                }
                // A recording goes on without sound; try again now and then.
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(5)) => {}
                    _ = stop.changed() => return,
                }
                continue;
            }
            Err(_) => return,
        };
        let mut enc = match SoundEncoder::new() {
            Ok(e) => e,
            Err(e) => return log::warn!("{e:#}"),
        };
        while wanted(&shared) {
            let frame = tokio::select! {
                f = cap.frames.recv() => f,
                _ = stop.changed() => return,
                _ = tokio::time::sleep(Duration::from_millis(200)) => continue,
            };
            let Some(frame) = frame else { break }; // the capture ended
            if let Some(r) = shared.recording.lock().unwrap().as_ref() {
                r.rec.sound(frame.clone());
            }
            if !shared.sending_sound() {
                continue;
            }
            let Ok(pkt) = enc.encode(&frame) else { continue };
            seq = seq.wrapping_add(1);
            let mut b = Vec::with_capacity(9 + pkt.len());
            b.push(DGRAM_SOUND);
            b.extend_from_slice(&tag.to_be_bytes());
            b.extend_from_slice(&seq.to_be_bytes());
            b.extend_from_slice(&pkt);
            let b = bytes::Bytes::from(b);
            let to: Vec<String> = shared.watchers.lock().unwrap().keys().cloned().collect();
            for p in to {
                let _ = transport.send_datagram(&p, b.clone());
            }
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stuck_viewer_stops_holding_a_group_back() {
        let p = Pace::default();
        p.sent.store(10, Ordering::SeqCst);
        p.done.store(10 - MAX_UNDECODED, Ordering::SeqCst);
        assert!(!p.holds_back(true), "a few frames in flight are fine");
        p.done.store(0, Ordering::SeqCst);
        assert!(p.holds_back(false) && p.holds_back(true), "behind: holds back");
        std::thread::sleep(SLOW_VIEWER + Duration::from_millis(50));
        assert!(!p.holds_back(true), "behind too long in a group: no longer");
        assert!(p.holds_back(false), "alone, it always sets the pace");
        assert!(p.holds_back(true), "...which also resets the group rule");
        std::thread::sleep(SLOW_VIEWER + Duration::from_millis(50));
        assert!(!p.holds_back(true));
        // Caught up: it counts again only after keeping up for a while.
        p.done.store(10, Ordering::SeqCst);
        assert!(!p.holds_back(true));
        p.done.store(0, Ordering::SeqCst);
        assert!(!p.holds_back(true), "not yet pacing again");
        p.done.store(10, Ordering::SeqCst);
        assert!(!p.holds_back(true)); // the encoder checks every frame; this starts the run
        std::thread::sleep(SLOW_VIEWER + Duration::from_millis(50));
        assert!(!p.holds_back(true));
        p.done.store(0, Ordering::SeqCst);
        assert!(p.holds_back(true), "pacing again after keeping up");
    }
}
