//! Voice calls, 1:1 and in groups, with call waiting and hold.
//!
//! Audio goes over QUIC datagrams: `[1][call tag: u32][seq: u32][opus packet]`, sent
//! directly to every other participant (full mesh); the receiver mixes all speakers.
//! Every second each side also sends `[2][call tag]` ("still here") to everyone in its
//! calls, so a participant who sends no audio (no microphone, or on hold) isn't taken
//! for gone. Someone not heard from at all for `GONE_TIMEOUT` is dropped.
//!
//! I can have up to three calls at once: the `active` one (with sound devices), one
//! `held`, and one `waiting` (ringing). A second caller rings as `waiting`; answering
//! holds or ends the active call. When the active call ends, the held one resumes.
//! Holding tells the others (`CallHold`), who then stop sending me audio.
//!
//! 1:1 signaling: `CallInvite` → `CallAnswer` → `CallEnd`, with a ring timeout.
//!
//! Group calls have no owner. Joining sends `CallJoin { id, group_id }` to every online
//! member: members in that call add the joiner and answer with their own `CallJoin`, so
//! both sides send to each other; members not in it see that a call is going on, and it
//! rings for them once: after declining, missing or leaving it, only an explicit
//! `CallRing` from someone in the call rings them again. People in the call repeat the
//! announcement now and then for members who come online later. If two people start a
//! call at the same moment, everyone moves to the call with the lower id. `CallLeave`
//! says goodbye; a participant who goes silent is dropped, but the call goes on.
//!
//! Every call that ends is written to the call log (shown in the chat with that person
//! or group; missed calls count as unread).

use crate::audio::{Engine, MicTap, Stats};
use crate::devices::AudioBackend;
use crate::discovery::Discovery;
use crate::group::is_joined;
use crate::store::{now_ms, CallLogEntry, Store};
use crate::transport::{Request, Response, Transport};
use anyhow::{anyhow, bail, Result};
use bytes::{BufMut, Bytes, BytesMut};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const DGRAM_VOICE: u8 = 1;
const DGRAM_KEEPALIVE: u8 = 2;
#[cfg(not(test))]
const RING_TIMEOUT: Duration = Duration::from_secs(30);
#[cfg(test)]
const RING_TIMEOUT: Duration = Duration::from_secs(6);
/// A participant not heard from (audio or keepalive) for this long is gone.
pub(crate) const GONE_TIMEOUT: Duration = Duration::from_secs(10);
/// Someone who said goodbye isn't re-added by their last stray packets for this long.
const LEFT_GRACE: Duration = Duration::from_secs(5);
/// How often people in a group call tell the other members it's going on.
#[cfg(not(test))]
const ANNOUNCE_EVERY: Duration = Duration::from_secs(10);
#[cfg(test)]
const ANNOUNCE_EVERY: Duration = Duration::from_secs(2);
/// A group call we heard about is forgotten if nobody mentions it for this long.
const AVAILABLE_TTL: Duration = Duration::from_secs(25);

// Why a call ended; also decides how it's logged (see `outcome`).
const R_THEY_DECLINED: &str = "They declined.";
const R_BUSY: &str = "They're on another call.";
const R_NO_ANSWER: &str = "No answer.";
const R_CALL_ENDED: &str = "Call ended.";
const R_YOU_DECLINED: &str = "You declined.";
const R_YOU_DIDNT_JOIN: &str = "You didn't join.";
const R_YOU_LEFT: &str = "You left the call.";
const R_LOST: &str = "The connection was lost.";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    /// Outgoing, invite not delivered yet.
    Calling,
    Ringing,
    /// Accepted, audio starting.
    Connecting,
    Active,
    Ended,
}

/// What to do with the active call when answering another.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AcceptMode {
    Hold,
    End,
}

#[derive(Clone, Debug, Serialize)]
pub struct ParticipantView {
    pub id: String,
    /// How loud they are right now, 0..=1.
    pub level: f32,
    /// They put this call on hold.
    pub held: bool,
    /// We muted them (for us only).
    pub muted: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct CallView {
    pub id: String,
    /// 1:1: the other person. Group: who rang us (or empty).
    pub peer_id: String,
    pub group_id: Option<String>,
    pub outgoing: bool,
    pub status: Status,
    pub muted: bool,
    /// When audio started, ms since epoch.
    pub started_ms: Option<i64>,
    pub ended_reason: Option<String>,
    pub stats: Option<CallStats>,
    /// Everyone else in the call.
    pub participants: Vec<ParticipantView>,
}

#[derive(Clone, Debug, Serialize)]
pub struct CallStats {
    #[serde(flatten)]
    pub audio: Stats,
    pub rtt_ms: u32,
}

/// All my calls.
#[derive(Clone, Debug, Serialize, Default)]
pub struct CallsView {
    /// The call I'm talking in.
    pub active: Option<CallView>,
    /// A call I put on hold.
    pub held: Option<CallView>,
    /// An incoming call ringing (possibly while I'm in another).
    pub waiting: Option<CallView>,
}

/// A call going on in one of my groups that I'm not in.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct GroupCallView {
    pub group_id: String,
    pub id: String,
    pub participants: Vec<String>,
}

struct Call {
    id: String,
    /// Shared with the audio sender, which stamps it on every packet (it can change
    /// when a group call merges into another).
    tag: Arc<AtomicU32>,
    peer_id: String,
    group_id: Option<String>,
    outgoing: bool,
    status: Status,
    created_ms: i64,
    started_ms: Option<i64>,
    /// Only the active call has these.
    engine: Option<Arc<Engine>>,
    audio: Option<Box<dyn Send>>,
    /// Others in the call → when we last heard from them.
    participants: HashMap<String, Instant>,
    /// Participants who put the call on hold.
    held_by: HashSet<String>,
    /// Who said goodbye (`CallLeave`), and when.
    left: HashMap<String, Instant>,
    /// Who the audio goes to: participants not holding the call.
    targets: Arc<Mutex<Vec<String>>>,
    muted: bool,
    /// People we muted for ourselves.
    silenced: HashSet<String>,
}

impl Call {
    fn new(id: String, peer_id: &str, group_id: Option<String>, outgoing: bool, status: Status) -> Self {
        let mut c = Call {
            tag: Arc::new(AtomicU32::new(tag_of(&id))),
            id,
            peer_id: peer_id.to_string(),
            group_id,
            outgoing,
            status,
            created_ms: now_ms(),
            started_ms: None,
            engine: None,
            audio: None,
            participants: HashMap::new(),
            held_by: HashSet::new(),
            left: HashMap::new(),
            targets: Arc::default(),
            muted: false,
            silenced: HashSet::new(),
        };
        if !peer_id.is_empty() {
            c.add(peer_id);
        }
        c
    }

    fn view(&self) -> CallView {
        let levels = self.engine.as_ref().map(|e| e.levels()).unwrap_or_default();
        let mut participants: Vec<ParticipantView> = self
            .participants
            .keys()
            .map(|id| ParticipantView {
                id: id.clone(),
                level: levels.get(id).copied().unwrap_or(0.0),
                held: self.held_by.contains(id),
                muted: self.silenced.contains(id),
            })
            .collect();
        participants.sort_by(|a, b| a.id.cmp(&b.id));
        CallView {
            id: self.id.clone(),
            peer_id: self.peer_id.clone(),
            group_id: self.group_id.clone(),
            outgoing: self.outgoing,
            status: self.status,
            muted: self.muted,
            started_ms: self.started_ms,
            ended_reason: None,
            stats: None,
            participants,
        }
    }

    fn add(&mut self, peer: &str) -> bool {
        if self.participants.insert(peer.to_string(), Instant::now()).is_some() {
            return false;
        }
        self.targets.lock().unwrap().push(peer.to_string());
        true
    }

    fn remove(&mut self, peer: &str) -> bool {
        if self.participants.remove(peer).is_none() {
            return false;
        }
        self.held_by.remove(peer);
        self.targets.lock().unwrap().retain(|p| p != peer);
        if let Some(e) = &self.engine {
            e.remove_source(peer);
        }
        true
    }

    fn set_held_by(&mut self, peer: &str, held: bool) -> bool {
        if !self.participants.contains_key(peer) {
            return false;
        }
        let mut targets = self.targets.lock().unwrap();
        if held {
            targets.retain(|p| p != peer);
            if let Some(e) = &self.engine {
                e.remove_source(peer);
            }
            self.held_by.insert(peer.to_string())
        } else {
            if !targets.iter().any(|p| p == peer) {
                targets.push(peer.to_string());
            }
            self.held_by.remove(peer)
        }
    }

    fn set_id(&mut self, id: &str) {
        self.id = id.to_string();
        self.tag.store(tag_of(id), Ordering::SeqCst);
    }

    fn in_group(&self, group_id: &str) -> bool {
        self.group_id.as_deref() == Some(group_id)
    }

    /// Stop the sound devices (holding or ending).
    fn take_audio(&mut self) -> Option<Box<dyn Send>> {
        self.engine = None;
        self.audio.take()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Slot {
    Active,
    Held,
    Waiting,
}

const SLOTS: [Slot; 3] = [Slot::Active, Slot::Held, Slot::Waiting];

#[derive(Default)]
struct Calls {
    active: Option<Call>,
    held: Option<Call>,
    waiting: Option<Call>,
}

impl Calls {
    fn slot(&mut self, s: Slot) -> &mut Option<Call> {
        match s {
            Slot::Active => &mut self.active,
            Slot::Held => &mut self.held,
            Slot::Waiting => &mut self.waiting,
        }
    }

    fn get(&self, s: Slot) -> Option<&Call> {
        match s {
            Slot::Active => self.active.as_ref(),
            Slot::Held => self.held.as_ref(),
            Slot::Waiting => self.waiting.as_ref(),
        }
    }

    fn find(&self, id: &str) -> Option<Slot> {
        SLOTS.into_iter().find(|s| self.get(*s).is_some_and(|c| c.id == id))
    }

    fn by_id(&mut self, id: &str) -> Option<&mut Call> {
        let s = self.find(id)?;
        self.slot(s).as_mut()
    }

    fn in_group(&self, group_id: &str) -> Option<Slot> {
        SLOTS.into_iter().find(|s| self.get(*s).is_some_and(|c| c.in_group(group_id)))
    }

    fn all(&self) -> impl Iterator<Item = &Call> {
        SLOTS.into_iter().filter_map(|s| self.get(s))
    }

    /// Room for another incoming call to ring.
    fn can_ring(&self) -> bool {
        self.waiting.is_none() && !(self.active.is_some() && self.held.is_some())
    }
}

struct Available {
    id: String,
    participants: HashSet<String>,
    seen: Instant,
}

pub type OnCall = Arc<dyn Fn(&CallView) + Send + Sync>;
pub type OnCalls = Arc<dyn Fn(&CallsView) + Send + Sync>;
pub type OnGroupCalls = Arc<dyn Fn(&[GroupCallView]) + Send + Sync>;
pub type OnCallLog = Arc<dyn Fn(&CallLogEntry) + Send + Sync>;

/// Callbacks into the UI.
pub struct CallEvents {
    /// Each call that changed, including ones that just ended (status `Ended`).
    pub on_call: OnCall,
    /// All my calls, after any change.
    pub on_calls: OnCalls,
    pub on_group_calls: OnGroupCalls,
    pub on_call_log: OnCallLog,
}

pub struct Devices {
    pub input: String,
    pub output: String,
    /// Echo cancellation, noise suppression and gain control.
    pub processing: bool,
}

struct Inner {
    transport: Transport,
    store: Arc<Store>,
    disc: Discovery,
    me: String,
    backend: Arc<dyn AudioBackend>,
    events: CallEvents,
    calls: Mutex<Calls>,
    devices: Mutex<Devices>,
    /// group id → a call going on there that I'm not in.
    available: Mutex<HashMap<String, Available>>,
    /// Group calls I declined, missed or left: they don't ring again by themselves.
    dismissed: Mutex<HashSet<String>>,
    /// The active call's microphone, for a recording of a screen share.
    mic_tap: Arc<MicTap>,
}

#[derive(Clone)]
pub struct Voice(Arc<Inner>);

fn tag_of(id: &str) -> u32 {
    u32::from_str_radix(&id[..id.len().min(8)], 16).unwrap_or(0)
}

fn new_id() -> Result<String> {
    let mut b = [0u8; 8];
    getrandom::fill(&mut b).map_err(|e| anyhow!("random generator failed: {e}"))?;
    Ok(hex::encode(b))
}

fn valid_id(id: &str) -> bool {
    id.len() == 16 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

/// How an ended call goes in the log.
fn outcome(c: &Call, reason: &str) -> &'static str {
    if c.started_ms.is_some() {
        return "answered";
    }
    if c.outgoing {
        match reason {
            R_THEY_DECLINED => "declined",
            R_BUSY => "busy",
            R_NO_ANSWER => "no_answer",
            R_CALL_ENDED => "canceled",
            _ => "failed",
        }
    } else {
        match reason {
            R_YOU_DECLINED | R_YOU_DIDNT_JOIN => "declined",
            _ => "missed",
        }
    }
}

impl Voice {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        transport: Transport,
        store: Arc<Store>,
        disc: Discovery,
        me: String,
        backend: Arc<dyn AudioBackend>,
        devices: Devices,
        events: CallEvents,
    ) -> Self {
        Self(Arc::new(Inner {
            transport,
            store,
            disc,
            me,
            backend,
            events,
            calls: Mutex::default(),
            devices: Mutex::new(devices),
            available: Mutex::default(),
            dismissed: Mutex::default(),
            mic_tap: Arc::default(),
        }))
    }

    /// Where calls hand their processed microphone audio (for share recordings).
    pub fn mic_tap(&self) -> Arc<MicTap> {
        self.0.mic_tap.clone()
    }

    pub fn set_devices(&self, d: Devices) {
        *self.0.devices.lock().unwrap() = d;
    }

    /// Start the loop that reports call stats, sends keepalives, drops participants
    /// who are gone and keeps group calls announced.
    pub fn start(&self) {
        let v = self.clone();
        tokio::spawn(async move {
            let mut last_announce = Instant::now();
            loop {
                tokio::time::sleep(Duration::from_secs(1)).await;
                v.tick();
                if last_announce.elapsed() >= ANNOUNCE_EVERY {
                    last_announce = Instant::now();
                    v.announce_to_absent();
                }
                v.expire_available();
            }
        });
    }

    fn tick(&self) {
        let mut lost_calls = Vec::new();
        let mut dropped = Vec::new();
        let mut keepalives: Vec<(u32, Vec<String>)> = Vec::new();
        let any = {
            let mut calls = self.0.calls.lock().unwrap();
            let mut any = false;
            for s in [Slot::Active, Slot::Held] {
                let Some(c) = calls.slot(s).as_mut() else { continue };
                if c.status != Status::Active {
                    continue;
                }
                any = true;
                keepalives.push((c.tag.load(Ordering::Relaxed), c.participants.keys().cloned().collect()));
                let gone: Vec<String> =
                    c.participants.iter().filter(|(_, t)| t.elapsed() > GONE_TIMEOUT).map(|(p, _)| p.clone()).collect();
                if c.group_id.is_none() {
                    if !gone.is_empty() {
                        lost_calls.push(c.id.clone());
                    }
                } else {
                    for p in &gone {
                        c.remove(p);
                    }
                    dropped.extend(gone);
                }
            }
            any
        };
        for (tag, to) in keepalives {
            let mut b = BytesMut::with_capacity(5);
            b.put_u8(DGRAM_KEEPALIVE);
            b.put_u32(tag);
            let b = b.freeze();
            for p in to {
                let _ = self.0.transport.send_datagram(&p, b.clone());
            }
        }
        if !dropped.is_empty() {
            log::info!("dropped call participants who went away: {dropped:?}");
        }
        if any {
            self.emit(); // levels and stats
        }
        for id in lost_calls {
            self.end(&id, R_LOST, true);
        }
    }

    /// All my calls.
    pub fn state(&self) -> CallsView {
        let calls = self.0.calls.lock().unwrap();
        let mut active = calls.active.as_ref().map(Call::view);
        if let (Some(v), Some(c)) = (active.as_mut(), calls.active.as_ref()) {
            v.stats = c.engine.as_ref().map(|e| CallStats {
                audio: e.stats(),
                rtt_ms: c
                    .participants
                    .keys()
                    .filter_map(|p| self.0.transport.rtt(p))
                    .max()
                    .map(|d| d.as_millis() as u32)
                    .unwrap_or(0),
            });
        }
        CallsView { active, held: calls.held.as_ref().map(Call::view), waiting: calls.waiting.as_ref().map(Call::view) }
    }

    /// The call I'm talking in.
    pub fn current(&self) -> Option<CallView> {
        self.0.calls.lock().unwrap().active.as_ref().map(Call::view)
    }

    fn emit(&self) {
        let st = self.state();
        for v in [&st.active, &st.held, &st.waiting].into_iter().flatten() {
            (self.0.events.on_call)(v);
        }
        (self.0.events.on_calls)(&st);
    }

    /// Change status if the call with this id has one of the `from` statuses.
    fn transition(&self, id: &str, from: &[Status], to: Status) -> bool {
        let mut calls = self.0.calls.lock().unwrap();
        match calls.by_id(id) {
            Some(c) if from.contains(&c.status) => {
                c.status = to;
                true
            }
            _ => false,
        }
    }

    /// End the call with this id (if it's still going); the held call resumes if
    /// this was the active one.
    fn end(&self, id: &str, reason: &str, notify: bool) {
        self.end_with(id, reason, notify, true);
    }

    fn end_with(&self, id: &str, reason: &str, notify: bool, resume: bool) {
        let (ended, was_active) = {
            let mut calls = self.0.calls.lock().unwrap();
            match calls.find(id) {
                Some(s) => (calls.slot(s).take(), s == Slot::Active),
                None => (None, false),
            }
        };
        let Some(mut c) = ended else { return };
        drop(c.take_audio()); // stops the sound devices
        log::info!("call {} ended: {reason}", c.id);
        if c.group_id.is_some() {
            self.0.dismissed.lock().unwrap().insert(c.id.clone());
        }
        self.log_call(&c, reason);
        let mut view = c.view();
        view.status = Status::Ended;
        view.ended_reason = Some(reason.to_string());
        (self.0.events.on_call)(&view);
        (self.0.events.on_calls)(&self.state());
        if notify {
            let t = self.0.transport.clone();
            match &c.group_id {
                None => {
                    let (peer, id) = (c.peer_id.clone(), c.id.clone());
                    tokio::spawn(async move {
                        let _ = t.request(&peer, &Request::CallEnd { id }).await;
                    });
                }
                // Tell everyone: those in the call stop sending, the others stop showing it.
                Some(gid) => {
                    for p in self.online_members(gid) {
                        let (t, id) = (t.clone(), c.id.clone());
                        tokio::spawn(async move {
                            let _ = t.request(&p, &Request::CallLeave { id }).await;
                        });
                    }
                }
            }
        }
        if was_active && resume && self.0.calls.lock().unwrap().held.is_some() {
            let v = self.clone();
            tokio::spawn(async move {
                if let Err(e) = v.resume().await {
                    log::info!("resuming the held call failed: {e:#}");
                }
            });
        }
    }

    fn log_call(&self, c: &Call, reason: &str) {
        let outcome = outcome(c, reason);
        let e = CallLogEntry {
            id: c.id.clone(),
            peer_id: c.peer_id.clone(),
            group_id: c.group_id.clone().unwrap_or_default(),
            outgoing: c.outgoing,
            outcome: outcome.to_string(),
            ts: c.created_ms,
            duration_ms: c.started_ms.map(|s| (now_ms() - s).max(0)).unwrap_or(0),
            read: outcome != "missed",
        };
        match self.0.store.insert_call_log(&e) {
            Ok(()) => (self.0.events.on_call_log)(&e),
            Err(err) => log::warn!("can't log call: {err:#}"),
        }
    }

    fn ring_timeout(&self, id: String, reason: &'static str, notify_peer: bool) {
        let v = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(RING_TIMEOUT).await;
            let ringing = {
                let calls = v.0.calls.lock().unwrap();
                calls.find(&id).and_then(|s| calls.get(s)).is_some_and(|c| matches!(c.status, Status::Calling | Status::Ringing))
            };
            if ringing {
                v.end(&id, reason, notify_peer);
            }
        });
    }

    /// Tell the others in call `id` that I put it on hold (or took it off hold).
    fn send_hold(&self, id: &str, held: bool) {
        let to: Vec<String> =
            self.0.calls.lock().unwrap().by_id(id).map(|c| c.participants.keys().cloned().collect()).unwrap_or_default();
        self.send_hold_to(id, held, to);
    }

    fn send_hold_to(&self, id: &str, held: bool, to: Vec<String>) {
        for p in to {
            let t = self.0.transport.clone();
            let req = Request::CallHold { id: id.to_string(), held };
            tokio::spawn(async move {
                let _ = t.request(&p, &req).await;
            });
        }
    }

    /// Put the active call on hold (nothing to do without one).
    fn hold_active(&self) -> Result<()> {
        let (id, guard) = {
            let mut calls = self.0.calls.lock().unwrap();
            match calls.active.as_ref() {
                None => return Ok(()),
                Some(_) if calls.held.is_some() => bail!("You already have a call on hold. End it or switch to it first."),
                Some(c) if c.status != Status::Active => bail!("Hang up the call you're making first."),
                Some(_) => {}
            }
            let mut c = calls.active.take().expect("checked above");
            let guard = c.take_audio();
            let id = c.id.clone();
            calls.held = Some(c);
            (id, guard)
        };
        drop(guard);
        log::info!("call {id} on hold");
        self.send_hold(&id, true);
        self.emit();
        Ok(())
    }

    /// Take the held call off hold (when there's no active call).
    pub async fn resume(&self) -> Result<()> {
        let id = {
            let mut calls = self.0.calls.lock().unwrap();
            if calls.active.is_some() {
                bail!("You're in another call.");
            }
            let Some(c) = calls.held.take() else { bail!("There's no call on hold.") };
            let id = c.id.clone();
            calls.active = Some(c);
            id
        };
        log::info!("call {id} resumed");
        self.send_hold(&id, false);
        self.emit();
        self.start_audio(&id).await
    }

    /// Switch between the active and the held call.
    pub async fn swap(&self) -> Result<()> {
        if self.0.calls.lock().unwrap().active.is_none() {
            return self.resume().await;
        }
        let (to_hold, to_resume, guard) = {
            let mut calls = self.0.calls.lock().unwrap();
            if calls.held.is_none() {
                bail!("There's no call on hold.");
            }
            match calls.active.as_ref() {
                None => bail!("There's no call to switch from."),
                Some(c) if c.status != Status::Active => bail!("Hang up the call you're making first."),
                Some(_) => {}
            }
            let mut a = calls.active.take().expect("checked above");
            let guard = a.take_audio();
            let h = calls.held.take().expect("checked above");
            let ids = (a.id.clone(), h.id.clone());
            calls.held = Some(a);
            calls.active = Some(h);
            (ids.0, ids.1, guard)
        };
        drop(guard);
        self.send_hold(&to_hold, true);
        self.send_hold(&to_resume, false);
        self.emit();
        self.start_audio(&to_resume).await
    }

    /// Hang up the call on hold.
    pub fn end_held(&self) {
        let held = self.0.calls.lock().unwrap().held.as_ref().map(|c| (c.id.clone(), c.group_id.is_some()));
        if let Some((id, group)) = held {
            self.end(&id, if group { R_YOU_LEFT } else { R_CALL_ENDED }, true);
        }
    }

    // ---- groups ----

    /// Online members of a group other than me (empty if I'm not in it).
    fn online_members(&self, group_id: &str) -> Vec<String> {
        match self.0.store.group(group_id) {
            Ok(Some(g)) if is_joined(&g, &self.0.me) => g
                .members
                .iter()
                // An open connection counts too: discovery can lag behind.
                .filter(|m| m.joined && m.id != self.0.me && (self.0.disc.is_online(&m.id) || self.0.transport.is_connected(&m.id)))
                .map(|m| m.id.clone())
                .collect(),
            _ => Vec::new(),
        }
    }

    fn send_join(&self, peers: Vec<String>, id: &str, group_id: &str) {
        for p in peers {
            let t = self.0.transport.clone();
            let req = Request::CallJoin { id: id.to_string(), group_id: group_id.to_string() };
            tokio::spawn(async move {
                let _ = t.request(&p, &req).await;
            });
        }
    }

    /// Tell every online member that we're in group call `id`.
    fn announce(&self, id: &str) {
        let Some(gid) = self.0.calls.lock().unwrap().by_id(id).and_then(|c| {
            (c.status == Status::Active).then(|| c.group_id.clone()).flatten()
        }) else {
            return;
        };
        self.send_join(self.online_members(&gid), id, &gid);
    }

    /// Remind members who aren't in our group calls (yet) that they're going on.
    fn announce_to_absent(&self) {
        let ours: Vec<(String, String, HashSet<String>)> = self
            .0
            .calls
            .lock()
            .unwrap()
            .all()
            .filter(|c| c.status == Status::Active)
            .filter_map(|c| Some((c.id.clone(), c.group_id.clone()?, c.participants.keys().cloned().collect())))
            .collect();
        for (id, gid, inside) in ours {
            let absent = self.online_members(&gid).into_iter().filter(|p| !inside.contains(p)).collect();
            self.send_join(absent, &id, &gid);
        }
    }

    pub fn group_calls(&self) -> Vec<GroupCallView> {
        let mut v: Vec<GroupCallView> = self
            .0
            .available
            .lock()
            .unwrap()
            .iter()
            .map(|(g, a)| {
                let mut participants: Vec<String> = a.participants.iter().cloned().collect();
                participants.sort();
                GroupCallView { group_id: g.clone(), id: a.id.clone(), participants }
            })
            .collect();
        v.sort_by(|a, b| a.group_id.cmp(&b.group_id));
        v
    }

    fn emit_group_calls(&self) {
        (self.0.events.on_group_calls)(&self.group_calls());
    }

    fn expire_available(&self) {
        let changed = {
            let mut a = self.0.available.lock().unwrap();
            let before = a.len();
            a.retain(|_, x| x.seen.elapsed() < AVAILABLE_TTL);
            a.len() != before
        };
        if changed {
            self.emit_group_calls();
        }
    }

    /// Remember that `from` is in group call `id`. True if it's a call we didn't know of.
    fn note_available(&self, group_id: &str, id: &str, from: &str) -> bool {
        let mut avail = self.0.available.lock().unwrap();
        let known = avail.get(group_id).map(|a| a.id.clone());
        match known {
            Some(k) if k == id => {
                let a = avail.get_mut(group_id).expect("just found");
                a.participants.insert(from.to_string());
                a.seen = Instant::now();
                false
            }
            Some(k) if k.as_str() < id => {
                // They'll move to the lower one.
                avail.get_mut(group_id).expect("just found").seen = Instant::now();
                false
            }
            _ => {
                // A call moving to a lower id is still the same call: if I'd dismissed
                // it, it stays dismissed.
                if let Some(old) = known {
                    let mut d = self.0.dismissed.lock().unwrap();
                    if d.contains(&old) {
                        d.insert(id.to_string());
                    }
                }
                avail.insert(
                    group_id.to_string(),
                    Available { id: id.to_string(), participants: HashSet::from([from.to_string()]), seen: Instant::now() },
                );
                true
            }
        }
    }

    /// Both of us are members of this group (else the error to answer with).
    fn check_group(&self, from: &str, group_id: &str) -> Option<Response> {
        match self.0.store.group(group_id) {
            Ok(Some(g)) if is_joined(&g, from) && is_joined(&g, &self.0.me) => None,
            Ok(_) => Some(Response::Error { message: "unknown group".into() }),
            Err(e) => {
                log::warn!("can't read group: {e:#}");
                Some(Response::Error { message: "storage error".into() })
            }
        }
    }

    /// Join the call going on in a group, or start one. A call I'm in is put on hold.
    pub async fn join_group(&self, group_id: &str) -> Result<CallView> {
        let here = self.0.calls.lock().unwrap().in_group(group_id);
        match here {
            Some(Slot::Active) => return self.current().ok_or_else(|| anyhow!("The call ended.")),
            Some(Slot::Waiting) => {
                self.accept(AcceptMode::Hold).await?;
                return self.current().ok_or_else(|| anyhow!("The call ended."));
            }
            Some(Slot::Held) => {
                self.swap().await?;
                return self.current().ok_or_else(|| anyhow!("The call ended."));
            }
            None => {}
        }
        match self.0.store.group(group_id)? {
            Some(g) if is_joined(&g, &self.0.me) => {}
            _ => bail!("You're not in this group."),
        }
        self.hold_active()?;
        let existing = self.0.available.lock().unwrap().get(group_id).map(|a| (a.id.clone(), a.participants.clone()));
        let (id, others) = match existing {
            Some((id, p)) => (id, p),
            None => (new_id()?, HashSet::new()),
        };
        {
            let mut calls = self.0.calls.lock().unwrap();
            if calls.active.is_some() {
                bail!("You're already in a call.");
            }
            let mut c = Call::new(id.clone(), "", Some(group_id.to_string()), true, Status::Connecting);
            for p in &others {
                c.add(p);
            }
            // Someone else started this group's call at the same moment and it began ringing
            // here: it's the same call (the ids merge), so take its people instead of ringing.
            if calls.waiting.as_ref().is_some_and(|w| w.in_group(group_id)) {
                let stray = calls.waiting.take().expect("checked");
                for p in stray.participants.keys() {
                    c.add(p);
                }
            }
            calls.active = Some(c);
        }
        self.0.available.lock().unwrap().remove(group_id);
        self.emit_group_calls();
        self.emit();
        self.start_audio(&id).await?;
        self.announce(&id);
        self.current().ok_or_else(|| anyhow!("The call ended."))
    }

    /// Ring a group member who isn't in my group call.
    pub async fn ring(&self, peer: &str) -> Result<()> {
        let (id, gid, inside) = {
            let calls = self.0.calls.lock().unwrap();
            match calls.active.as_ref() {
                Some(c) if c.status == Status::Active && c.group_id.is_some() => {
                    (c.id.clone(), c.group_id.clone().expect("checked"), c.participants.contains_key(peer))
                }
                _ => bail!("Start or join a group call first."),
            }
        };
        if inside {
            bail!("They're already in the call.");
        }
        match self.0.store.group(&gid)? {
            Some(g) if is_joined(&g, peer) => {}
            _ => bail!("They're not in this group."),
        }
        match self.0.transport.request(peer, &Request::CallRing { id, group_id: gid }).await {
            Ok(Response::Error { message }) if message == "busy" => bail!("{R_BUSY}"),
            Ok(Response::Error { message }) => bail!("Couldn't ring them: {message}"),
            Ok(_) => Ok(()),
            Err(e) => {
                log::info!("ring failed: {e:#}");
                bail!("Couldn't reach them.")
            }
        }
    }

    // ---- local actions ----

    /// Call someone; a call I'm in is put on hold.
    pub fn call(&self, peer_id: &str) -> Result<CallView> {
        let with_them = self.0.calls.lock().unwrap().all().any(|c| c.group_id.is_none() && c.peer_id == peer_id);
        if with_them {
            bail!("You're already in a call with them.");
        }
        self.hold_active()?;
        let id = new_id()?;
        // The view is taken now: the call may already be over by the time we return
        // (a quick "busy" answer), and that's not an error of starting it.
        let view = {
            let mut calls = self.0.calls.lock().unwrap();
            if calls.active.is_some() {
                bail!("You're already in a call.");
            }
            let c = Call::new(id.clone(), peer_id, None, true, Status::Calling);
            let view = c.view();
            calls.active = Some(c);
            view
        };
        self.emit();
        let v = self.clone();
        let (peer, cid) = (peer_id.to_string(), id.clone());
        tokio::spawn(async move {
            match v.0.transport.request(&peer, &Request::CallInvite { id: cid.clone() }).await {
                Ok(Response::Ok | Response::Have { .. } | Response::Avatar { .. }) => {
                    if v.transition(&cid, &[Status::Calling], Status::Ringing) {
                        v.emit();
                    }
                }
                Ok(Response::Error { message }) if message == "busy" => v.end(&cid, R_BUSY, false),
                Ok(Response::Error { message }) => v.end(&cid, &format!("Call failed: {message}"), false),
                Err(e) => {
                    log::info!("call invite failed: {e:#}");
                    v.end(&cid, "Couldn't reach them.", false)
                }
            }
        });
        self.ring_timeout(id, R_NO_ANSWER, true);
        Ok(view)
    }

    /// Answer the ringing call. A call I'm in is put on hold or ended (`mode`).
    pub async fn accept(&self, mode: AcceptMode) -> Result<()> {
        let ringing = self.0.calls.lock().unwrap().waiting.as_ref().is_some_and(|c| !c.outgoing && c.status == Status::Ringing);
        if !ringing {
            bail!("There's no incoming call to answer.");
        }
        let active = self.0.calls.lock().unwrap().active.as_ref().map(|c| (c.id.clone(), c.group_id.is_some()));
        if let Some((aid, group)) = active {
            match mode {
                AcceptMode::Hold => self.hold_active()?,
                AcceptMode::End => self.end_with(&aid, if group { R_YOU_LEFT } else { R_CALL_ENDED }, true, false),
            }
        }
        let (id, peer, group) = {
            let mut calls = self.0.calls.lock().unwrap();
            if calls.active.is_some() {
                bail!("You're already in a call.");
            }
            match calls.waiting.take() {
                Some(mut c) if c.status == Status::Ringing => {
                    c.status = Status::Connecting;
                    let r = (c.id.clone(), c.peer_id.clone(), c.group_id.clone());
                    calls.active = Some(c);
                    r
                }
                other => {
                    calls.waiting = other;
                    bail!("The call ended.");
                }
            }
        };
        self.emit();
        if let Some(gid) = group {
            // Our ring list may be stale; joining takes whatever the call is called now.
            if let Some(a) = self.0.available.lock().unwrap().remove(&gid) {
                let mut calls = self.0.calls.lock().unwrap();
                if let Some(c) = calls.active.as_mut().filter(|c| c.id == id) {
                    if a.id < c.id {
                        c.set_id(&a.id);
                    }
                    for p in &a.participants {
                        c.add(p);
                    }
                }
            }
            self.emit_group_calls();
            let id = self.current().map(|c| c.id).unwrap_or(id);
            self.start_audio(&id).await?;
            self.announce(&id);
            return Ok(());
        }
        match self.0.transport.request(&peer, &Request::CallAnswer { id: id.clone(), accept: true }).await {
            Ok(Response::Ok) => self.start_audio(&id).await,
            _ => {
                self.end(&id, "Couldn't reach them.", false);
                Ok(())
            }
        }
    }

    /// Decline the ringing call.
    pub fn decline(&self) -> Result<()> {
        let (id, peer, group) = {
            let calls = self.0.calls.lock().unwrap();
            match calls.waiting.as_ref() {
                Some(c) if !c.outgoing && c.status == Status::Ringing => (c.id.clone(), c.peer_id.clone(), c.group_id.is_some()),
                _ => bail!("There's no incoming call."),
            }
        };
        if group {
            // A group call goes on without us; it can still be joined from the group.
            self.end(&id, R_YOU_DIDNT_JOIN, false);
            return Ok(());
        }
        self.end(&id, R_YOU_DECLINED, false);
        let t = self.0.transport.clone();
        tokio::spawn(async move {
            let _ = t.request(&peer, &Request::CallAnswer { id, accept: false }).await;
        });
        Ok(())
    }

    /// Hang up the active call (the held one resumes), or the held one if that's all.
    pub fn hang_up(&self) {
        let target = {
            let calls = self.0.calls.lock().unwrap();
            calls.active.as_ref().or(calls.held.as_ref()).map(|c| (c.id.clone(), c.group_id.is_some()))
        };
        if let Some((id, group)) = target {
            self.end(&id, if group { R_YOU_LEFT } else { R_CALL_ENDED }, true);
        }
    }

    pub fn set_muted(&self, muted: bool) {
        let mut calls = self.0.calls.lock().unwrap();
        if let Some(c) = calls.active.as_mut() {
            c.muted = muted;
            if let Some(e) = &c.engine {
                e.muted.store(muted, Ordering::Relaxed);
            }
        }
        drop(calls);
        self.emit();
    }

    /// Mute or unmute one person, for us only (they still hear us; others still hear them).
    pub fn set_peer_muted(&self, peer: &str, muted: bool) {
        let mut calls = self.0.calls.lock().unwrap();
        for s in [Slot::Active, Slot::Held] {
            let Some(c) = calls.slot(s).as_mut() else { continue };
            if !c.participants.contains_key(peer) {
                continue;
            }
            if muted {
                c.silenced.insert(peer.to_string());
            } else {
                c.silenced.remove(peer);
            }
            if let Some(e) = &c.engine {
                e.set_silenced(peer, muted);
            }
        }
        drop(calls);
        self.emit();
    }

    /// Open the sound devices for the active call `id`.
    async fn start_audio(&self, id: &str) -> Result<()> {
        let (tag, targets, muted) = match self.0.calls.lock().unwrap().active.as_ref() {
            Some(c) if c.id == id => (c.tag.clone(), c.targets.clone(), c.muted),
            _ => return Ok(()),
        };
        let (input, output, processing) = {
            let d = self.0.devices.lock().unwrap();
            (d.input.clone(), d.output.clone(), d.processing)
        };
        // Identifies this call even if its id changes (a group call merging into another).
        let this_call = tag.clone();
        let t = self.0.transport.clone();
        let engine = Arc::new(Engine::new(
            processing,
            Box::new(move |seq, pkt| {
                let mut b = BytesMut::with_capacity(9 + pkt.len());
                b.put_u8(DGRAM_VOICE);
                b.put_u32(tag.load(Ordering::Relaxed));
                b.put_u32(seq);
                b.put_slice(pkt);
                let b = b.freeze();
                let to = targets.lock().unwrap().clone();
                for p in to {
                    let _ = t.send_datagram(&p, b.clone());
                }
            }),
        )?
        .with_tap(self.0.mic_tap.clone()));
        engine.muted.store(muted, Ordering::Relaxed);
        let backend = self.0.backend.clone();
        let e2 = engine.clone();
        let started = tokio::task::spawn_blocking(move || backend.start(e2, &input, &output)).await?;
        let guard = match started {
            Ok(g) => g,
            Err(e) => {
                let msg = e.to_string();
                // The id may have changed if a group call merged while devices opened.
                let cur = self.0.calls.lock().unwrap().all().find(|c| Arc::ptr_eq(&c.tag, &this_call)).map(|c| c.id.clone());
                if let Some(cur) = cur {
                    self.end(&cur, &msg, true);
                }
                return Err(e);
            }
        };
        let ok = {
            let mut calls = self.0.calls.lock().unwrap();
            match calls.active.as_mut() {
                Some(c) if Arc::ptr_eq(&c.tag, &this_call) && c.status != Status::Ended && c.engine.is_none() => {
                    for p in &c.silenced {
                        engine.set_silenced(p, true);
                    }
                    c.engine = Some(engine);
                    c.audio = Some(guard);
                    c.status = Status::Active;
                    c.started_ms.get_or_insert_with(now_ms);
                    for t in c.participants.values_mut() {
                        *t = Instant::now();
                    }
                    true
                }
                _ => false, // ended or put on hold while devices were opening; guard drops here
            }
        };
        if ok {
            self.emit();
        }
        Ok(())
    }

    // ---- from peers ----

    pub fn on_invite(&self, from: &str, id: String) -> Response {
        if !valid_id(&id) {
            return Response::Error { message: "invalid call".into() };
        }
        {
            let mut calls = self.0.calls.lock().unwrap();
            if calls.find(&id).is_some() {
                return Response::Ok; // retry of the same invite
            }
            if !calls.can_ring() || calls.all().any(|c| c.group_id.is_none() && c.peer_id == from) {
                return Response::Error { message: "busy".into() };
            }
            calls.waiting = Some(Call::new(id.clone(), from, None, false, Status::Ringing));
        }
        self.emit();
        self.ring_timeout(id, "Missed call.", false);
        Response::Ok
    }

    pub fn on_answer(&self, from: &str, id: String, accept: bool) -> Response {
        let ours = self
            .0
            .calls
            .lock()
            .unwrap()
            .active
            .as_ref()
            .is_some_and(|c| c.id == id && c.peer_id == from && c.outgoing && c.group_id.is_none());
        if !ours {
            return Response::Error { message: "no such call".into() };
        }
        if !accept {
            self.end(&id, R_THEY_DECLINED, false);
            return Response::Ok;
        }
        if self.transition(&id, &[Status::Calling, Status::Ringing], Status::Connecting) {
            self.emit();
            let v = self.clone();
            tokio::spawn(async move {
                let _ = v.start_audio(&id).await;
            });
        }
        Response::Ok
    }

    pub fn on_end(&self, from: &str, id: &str) -> Response {
        let found = {
            let calls = self.0.calls.lock().unwrap();
            calls
                .find(id)
                .and_then(|s| calls.get(s))
                .filter(|c| c.peer_id == from && c.group_id.is_none())
                .map(|c| (c.status, c.outgoing))
        };
        if let Some(st) = found {
            let reason = match st {
                (Status::Ringing, false) => "Missed call.",
                _ => "They hung up.",
            };
            self.end(id, reason, false);
        }
        Response::Ok
    }

    /// They put call `id` on hold, or took it off hold.
    pub fn on_hold(&self, from: &str, id: &str, held: bool) -> Response {
        let changed = self.0.calls.lock().unwrap().by_id(id).is_some_and(|c| c.set_held_by(from, held));
        if changed {
            self.emit();
        }
        Response::Ok
    }

    /// Someone is in group call `id`.
    pub fn on_join(&self, from: &str, id: String, group_id: String) -> Response {
        if !valid_id(&id) || !valid_id(&group_id) {
            return Response::Error { message: "invalid call".into() };
        }
        if let Some(r) = self.check_group(from, &group_id) {
            return r;
        }
        enum Then {
            Nothing,
            Emit,
            /// They're new to our call: say hello back so they send to us too.
            Greet { our_id: String, held: bool },
            /// We moved to their (lower) call id: tell everyone.
            Moved(String),
            Available { ring: bool },
        }
        let then = {
            let mut calls = self.0.calls.lock().unwrap();
            match calls.in_group(&group_id) {
                Some(Slot::Waiting) => {
                    let c = calls.waiting.as_mut().expect("found");
                    if c.status == Status::Ringing {
                        if id < c.id {
                            c.set_id(&id);
                        }
                        c.add(from);
                        Then::Emit
                    } else {
                        Then::Nothing
                    }
                }
                Some(slot) => {
                    let c = calls.slot(slot).as_mut().expect("found");
                    let held = slot == Slot::Held;
                    if id == c.id {
                        if c.add(from) { Then::Greet { our_id: c.id.clone(), held } } else { Then::Nothing }
                    } else if id < c.id {
                        c.set_id(&id);
                        c.add(from);
                        Then::Moved(id.clone())
                    } else {
                        // They should move to ours.
                        c.add(from);
                        Then::Greet { our_id: c.id.clone(), held }
                    }
                }
                None => {
                    let can_ring = calls.can_ring();
                    let fresh = self.note_available(&group_id, &id, from);
                    let ring = can_ring && fresh && !self.0.dismissed.lock().unwrap().contains(&id);
                    if ring {
                        calls.waiting = Some(Call::new(id.clone(), from, Some(group_id.clone()), false, Status::Ringing));
                    }
                    Then::Available { ring }
                }
            }
        };
        match then {
            Then::Nothing => {}
            Then::Emit => self.emit(),
            Then::Greet { our_id, held } => {
                self.emit();
                let active = self.0.calls.lock().unwrap().by_id(&our_id).is_some_and(|c| c.status == Status::Active);
                if active {
                    self.send_join(vec![from.to_string()], &our_id, &group_id);
                    if held {
                        self.send_hold_to(&our_id, true, vec![from.to_string()]);
                    }
                }
            }
            Then::Moved(id) => {
                self.emit();
                self.announce(&id);
            }
            Then::Available { ring } => {
                self.emit_group_calls();
                if ring {
                    self.emit();
                    self.ring_timeout(id, "Missed group call.", false);
                }
            }
        }
        Response::Ok
    }

    /// Someone in group call `id` rings me on purpose (even if I'd dismissed it).
    pub fn on_ring(&self, from: &str, id: String, group_id: String) -> Response {
        if !valid_id(&id) || !valid_id(&group_id) {
            return Response::Error { message: "invalid call".into() };
        }
        if let Some(r) = self.check_group(from, &group_id) {
            return r;
        }
        {
            let mut calls = self.0.calls.lock().unwrap();
            if calls.in_group(&group_id).is_some() {
                return Response::Ok; // already in it, or it's ringing
            }
            if !calls.can_ring() {
                return Response::Error { message: "busy".into() };
            }
            self.0.dismissed.lock().unwrap().remove(&id);
            self.note_available(&group_id, &id, from);
            calls.waiting = Some(Call::new(id.clone(), from, Some(group_id), false, Status::Ringing));
        }
        self.emit_group_calls();
        self.emit();
        self.ring_timeout(id, "Missed group call.", false);
        Response::Ok
    }

    /// Someone left group call `id`.
    pub fn on_leave(&self, from: &str, id: &str) -> Response {
        let (changed, ringing_alone) = {
            let mut calls = self.0.calls.lock().unwrap();
            match calls.by_id(id) {
                Some(c) if c.group_id.is_some() => {
                    c.left.insert(from.to_string(), Instant::now());
                    let changed = c.remove(from);
                    (changed, c.status == Status::Ringing && c.participants.is_empty())
                }
                _ => (false, false),
            }
        };
        if ringing_alone {
            // Everyone who was in it left before we answered.
            self.end(id, "The group call ended.", false);
        } else if changed {
            self.emit();
        }
        let avail_changed = {
            let mut avail = self.0.available.lock().unwrap();
            let mut changed = false;
            avail.retain(|_, a| {
                if a.id == id && a.participants.remove(from) {
                    changed = true;
                }
                !a.participants.is_empty()
            });
            changed
        };
        if avail_changed {
            self.emit_group_calls();
        }
        Response::Ok
    }

    fn rejoin(&self, from: &str, group_id: &str, id: &str, held: bool) {
        if self.check_group(from, group_id).is_some() {
            return;
        }
        let added = self.0.calls.lock().unwrap().by_id(id).is_some_and(|c| c.add(from));
        if added {
            log::info!("{from} is back in call {id}");
            if held {
                self.send_hold_to(id, true, vec![from.to_string()]);
            }
            self.emit();
        }
    }

    /// Tests: forget a participant as if they'd gone quiet for too long.
    #[cfg(test)]
    pub fn drop_participant(&self, peer: &str) {
        if let Some(c) = self.0.calls.lock().unwrap().active.as_mut() {
            c.remove(peer);
        }
    }

    pub fn on_datagram(&self, from: &str, d: Bytes) {
        let kind = d.first().copied();
        let ok = match kind {
            Some(DGRAM_VOICE) => d.len() >= 9,
            Some(DGRAM_KEEPALIVE) => d.len() >= 5,
            _ => false,
        };
        if !ok {
            return;
        }
        let tag = u32::from_be_bytes([d[1], d[2], d[3], d[4]]);
        let mut rejoin = None;
        let engine = {
            let mut calls = self.0.calls.lock().unwrap();
            let mut engine = None;
            for s in [Slot::Active, Slot::Held] {
                let Some(c) = calls.slot(s).as_mut() else { continue };
                if c.tag.load(Ordering::Relaxed) != tag {
                    continue;
                }
                if let Some(t) = c.participants.get_mut(from) {
                    *t = Instant::now();
                    if s == Slot::Active && kind == Some(DGRAM_VOICE) {
                        engine = c.engine.clone();
                    }
                } else if c.status == Status::Active && c.left.get(from).is_none_or(|t| t.elapsed() > LEFT_GRACE) {
                    // They're sending to us in our group call, so they count us in: we must
                    // have dropped them during a gap. Take them back (else that half of the
                    // call stays silent: their announcements only go to people they miss).
                    rejoin = c.group_id.clone().map(|g| (g, c.id.clone(), s == Slot::Held));
                }
                break;
            }
            engine
        };
        if let Some((gid, id, held)) = rejoin {
            self.rejoin(from, &gid, &id, held);
        }
        if let Some(e) = engine {
            let seq = u32::from_be_bytes([d[5], d[6], d[7], d[8]]);
            e.receive(from, seq, &d[9..]);
        }
    }
}
