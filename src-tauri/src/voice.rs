//! Voice calls, 1:1 and in groups.
//!
//! Audio goes over QUIC datagrams: `[1][call tag: u32][seq: u32][opus packet]`, sent
//! directly to every other participant (full mesh); the receiver mixes all speakers.
//!
//! 1:1 signaling: `CallInvite` → `CallAnswer` → `CallEnd`, with a ring timeout.
//!
//! Group calls have no owner. Joining sends `CallJoin { id, group_id }` to every online
//! member: members in that call add the joiner and answer with their own `CallJoin`, so
//! both sides send to each other; members not in it see that a call is going on (and it
//! rings once). People in the call repeat the announcement now and then for members who
//! come online later. If two people start a call at the same moment, everyone moves to
//! the call with the lower id. `CallLeave` says goodbye; a participant who goes silent
//! is dropped, but the call goes on.

use crate::audio::{Engine, Stats};
use crate::devices::AudioBackend;
use crate::discovery::Discovery;
use crate::group::is_joined;
use crate::store::{now_ms, Store};
use crate::transport::{Request, Response, Transport};
use anyhow::{anyhow, bail, Result};
use bytes::{BufMut, Bytes, BytesMut};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const DGRAM_VOICE: u8 = 1;
const RING_TIMEOUT: Duration = Duration::from_secs(30);
const SILENCE_TIMEOUT: Duration = Duration::from_secs(10);
/// How often people in a group call tell the other members it's going on.
const ANNOUNCE_EVERY: Duration = Duration::from_secs(10);
/// A group call we heard about is forgotten if nobody mentions it for this long.
const AVAILABLE_TTL: Duration = Duration::from_secs(25);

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

#[derive(Clone, Debug, Serialize)]
pub struct ParticipantView {
    pub id: String,
    /// How loud they are right now, 0..=1.
    pub level: f32,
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
    started_ms: Option<i64>,
    engine: Option<Arc<Engine>>,
    audio: Option<Box<dyn Send>>,
    /// Others in the call → when we last heard audio from them.
    participants: HashMap<String, Instant>,
    /// Who the audio goes to (kept equal to `participants`' keys).
    targets: Arc<Mutex<Vec<String>>>,
    muted: bool,
}

impl Call {
    fn view(&self) -> CallView {
        let levels = self.engine.as_ref().map(|e| e.levels()).unwrap_or_default();
        let mut participants: Vec<ParticipantView> = self
            .participants
            .keys()
            .map(|id| ParticipantView { id: id.clone(), level: levels.get(id).copied().unwrap_or(0.0) })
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
        self.targets.lock().unwrap().retain(|p| p != peer);
        if let Some(e) = &self.engine {
            e.remove_source(peer);
        }
        true
    }

    fn set_id(&mut self, id: &str) {
        self.id = id.to_string();
        self.tag.store(tag_of(id), Ordering::SeqCst);
    }

    fn in_group(&self, group_id: &str) -> bool {
        self.group_id.as_deref() == Some(group_id)
    }
}

struct Available {
    id: String,
    participants: HashSet<String>,
    seen: Instant,
}

pub type OnCall = Arc<dyn Fn(&CallView) + Send + Sync>;
pub type OnGroupCalls = Arc<dyn Fn(&[GroupCallView]) + Send + Sync>;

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
    on_call: OnCall,
    on_group_calls: OnGroupCalls,
    call: Mutex<Option<Call>>,
    devices: Mutex<Devices>,
    /// group id → a call going on there that I'm not in.
    available: Mutex<HashMap<String, Available>>,
    /// Group calls I declined or missed: they don't ring again.
    dismissed: Mutex<HashSet<String>>,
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

impl Voice {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        transport: Transport,
        store: Arc<Store>,
        disc: Discovery,
        me: String,
        backend: Arc<dyn AudioBackend>,
        devices: Devices,
        on_call: OnCall,
        on_group_calls: OnGroupCalls,
    ) -> Self {
        Self(Arc::new(Inner {
            transport,
            store,
            disc,
            me,
            backend,
            on_call,
            on_group_calls,
            call: Mutex::new(None),
            devices: Mutex::new(devices),
            available: Mutex::default(),
            dismissed: Mutex::default(),
        }))
    }

    pub fn set_devices(&self, d: Devices) {
        *self.0.devices.lock().unwrap() = d;
    }

    /// Start the loop that reports call stats, drops silent participants and keeps
    /// group calls announced.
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
        let mut dead_call = None;
        let mut dropped = Vec::new();
        let view = {
            let mut call = self.0.call.lock().unwrap();
            match call.as_mut() {
                Some(c) if c.status == Status::Active => {
                    let silent: Vec<String> =
                        c.participants.iter().filter(|(_, t)| t.elapsed() > SILENCE_TIMEOUT).map(|(p, _)| p.clone()).collect();
                    if c.group_id.is_none() {
                        if !silent.is_empty() {
                            dead_call = Some(c.id.clone());
                        }
                    } else {
                        for p in &silent {
                            c.remove(p);
                        }
                        dropped = silent;
                    }
                    let mut view = c.view();
                    view.stats = c.engine.as_ref().map(|e| CallStats {
                        audio: e.stats(),
                        rtt_ms: c
                            .participants
                            .keys()
                            .filter_map(|p| self.0.transport.rtt(p))
                            .max()
                            .map(|d| d.as_millis() as u32)
                            .unwrap_or(0),
                    });
                    Some(view)
                }
                _ => None,
            }
        };
        if !dropped.is_empty() {
            log::info!("dropped silent call participants: {dropped:?}");
        }
        if let Some(view) = view {
            (self.0.on_call)(&view);
        }
        if let Some(id) = dead_call {
            self.end(&id, "The connection was lost.", true);
        }
    }

    pub fn current(&self) -> Option<CallView> {
        self.0.call.lock().unwrap().as_ref().map(Call::view)
    }

    fn emit(&self) {
        if let Some(v) = self.current() {
            (self.0.on_call)(&v);
        }
    }

    fn new_call(&self, id: String, peer_id: &str, group_id: Option<String>, outgoing: bool, status: Status) -> Result<()> {
        let mut call = self.0.call.lock().unwrap();
        if call.is_some() {
            bail!("You're already in a call.");
        }
        let mut c = Call {
            tag: Arc::new(AtomicU32::new(tag_of(&id))),
            id,
            peer_id: peer_id.to_string(),
            group_id,
            outgoing,
            status,
            started_ms: None,
            engine: None,
            audio: None,
            participants: HashMap::new(),
            targets: Arc::default(),
            muted: false,
        };
        if !peer_id.is_empty() {
            c.add(peer_id);
        }
        *call = Some(c);
        Ok(())
    }

    /// Change status if the current call has this id and one of the `from` statuses.
    fn transition(&self, id: &str, from: &[Status], to: Status) -> bool {
        let mut call = self.0.call.lock().unwrap();
        match call.as_mut() {
            Some(c) if c.id == id && from.contains(&c.status) => {
                c.status = to;
                true
            }
            _ => false,
        }
    }

    /// End the call with this id (if it's still the current one).
    fn end(&self, id: &str, reason: &str, notify: bool) {
        let ended = {
            let mut call = self.0.call.lock().unwrap();
            if call.as_ref().is_some_and(|c| c.id == id) { call.take() } else { None }
        };
        let Some(mut c) = ended else { return };
        drop(c.audio.take()); // stops the sound devices
        log::info!("call {} ended: {reason}", c.id);
        let mut view = c.view();
        view.status = Status::Ended;
        view.ended_reason = Some(reason.to_string());
        (self.0.on_call)(&view);
        if !notify {
            return;
        }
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

    fn ring_timeout(&self, id: String, reason: &'static str, notify_peer: bool) {
        let v = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(RING_TIMEOUT).await;
            let ringing = v.0.call.lock().unwrap().as_ref().and_then(|c| {
                (c.id == id && matches!(c.status, Status::Calling | Status::Ringing)).then(|| c.group_id.is_some())
            });
            if let Some(group) = ringing {
                if group {
                    v.0.dismissed.lock().unwrap().insert(id.clone());
                }
                v.end(&id, reason, notify_peer);
            }
        });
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

    /// Tell every online member that we're in this group call.
    fn announce(&self) {
        let Some((id, gid)) = self.0.call.lock().unwrap().as_ref().and_then(|c| {
            (c.status == Status::Active).then(|| c.group_id.clone().map(|g| (c.id.clone(), g))).flatten()
        }) else {
            return;
        };
        self.send_join(self.online_members(&gid), &id, &gid);
    }

    /// Remind members who aren't in our group call (yet) that it's going on.
    fn announce_to_absent(&self) {
        let Some((id, gid, inside)) = self.0.call.lock().unwrap().as_ref().and_then(|c| {
            let gid = c.group_id.clone()?;
            (c.status == Status::Active).then(|| (c.id.clone(), gid, c.participants.keys().cloned().collect::<HashSet<_>>()))
        }) else {
            return;
        };
        let absent = self.online_members(&gid).into_iter().filter(|p| !inside.contains(p)).collect();
        self.send_join(absent, &id, &gid);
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
        (self.0.on_group_calls)(&self.group_calls());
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

    /// Join the call going on in a group, or start one.
    pub async fn join_group(&self, group_id: &str) -> Result<CallView> {
        let ringing_here = self
            .0
            .call
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|c| c.in_group(group_id) && c.status == Status::Ringing);
        if ringing_here {
            self.accept().await?;
            return self.current().ok_or_else(|| anyhow!("The call ended."));
        }
        match self.0.store.group(group_id)? {
            Some(g) if is_joined(&g, &self.0.me) => {}
            _ => bail!("You're not in this group."),
        }
        let existing = self.0.available.lock().unwrap().get(group_id).map(|a| (a.id.clone(), a.participants.clone()));
        let (id, others) = match existing {
            Some((id, p)) => (id, p),
            None => (new_id()?, HashSet::new()),
        };
        self.new_call(id.clone(), "", Some(group_id.to_string()), true, Status::Connecting)?;
        if let Some(c) = self.0.call.lock().unwrap().as_mut() {
            for p in &others {
                c.add(p);
            }
        }
        self.0.available.lock().unwrap().remove(group_id);
        self.emit_group_calls();
        self.emit();
        self.start_audio(&id).await?;
        self.announce();
        self.current().ok_or_else(|| anyhow!("The call ended."))
    }

    // ---- local actions ----

    pub fn call(&self, peer_id: &str) -> Result<CallView> {
        let id = new_id()?;
        self.new_call(id.clone(), peer_id, None, true, Status::Calling)?;
        self.emit();
        let v = self.clone();
        let (peer, cid) = (peer_id.to_string(), id.clone());
        tokio::spawn(async move {
            match v.0.transport.request(&peer, &Request::CallInvite { id: cid.clone() }).await {
                Ok(Response::Ok) => {
                    if v.transition(&cid, &[Status::Calling], Status::Ringing) {
                        v.emit();
                    }
                }
                Ok(Response::Error { message }) if message == "busy" => v.end(&cid, "They're on another call.", false),
                Ok(Response::Error { message }) => v.end(&cid, &format!("Call failed: {message}"), false),
                Err(e) => {
                    log::info!("call invite failed: {e:#}");
                    v.end(&cid, "Couldn't reach them.", false)
                }
            }
        });
        self.ring_timeout(id, "No answer.", true);
        Ok(self.current().expect("just created"))
    }

    pub async fn accept(&self) -> Result<()> {
        let (id, peer, group) = {
            let call = self.0.call.lock().unwrap();
            match call.as_ref() {
                Some(c) if !c.outgoing && c.status == Status::Ringing => (c.id.clone(), c.peer_id.clone(), c.group_id.clone()),
                _ => bail!("There's no incoming call to answer."),
            }
        };
        self.transition(&id, &[Status::Ringing], Status::Connecting);
        self.emit();
        if let Some(gid) = group {
            // Our ring list may be stale; joining takes whatever the call is called now.
            if let Some(a) = self.0.available.lock().unwrap().remove(&gid) {
                if let Some(c) = self.0.call.lock().unwrap().as_mut() {
                    if c.id == id && a.id < c.id {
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
            self.announce();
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

    pub fn decline(&self) -> Result<()> {
        let (id, peer, group) = {
            let call = self.0.call.lock().unwrap();
            match call.as_ref() {
                Some(c) if !c.outgoing && c.status == Status::Ringing => (c.id.clone(), c.peer_id.clone(), c.group_id.is_some()),
                _ => bail!("There's no incoming call."),
            }
        };
        if group {
            // A group call goes on without us; it can still be joined from the group.
            self.0.dismissed.lock().unwrap().insert(id.clone());
            self.end(&id, "You didn't join.", false);
            return Ok(());
        }
        self.end(&id, "You declined.", false);
        let t = self.0.transport.clone();
        tokio::spawn(async move {
            let _ = t.request(&peer, &Request::CallAnswer { id, accept: false }).await;
        });
        Ok(())
    }

    pub fn hang_up(&self) {
        if let Some(c) = self.current() {
            let reason = if c.group_id.is_some() { "You left the call." } else { "Call ended." };
            self.end(&c.id, reason, true);
        }
    }

    pub fn set_muted(&self, muted: bool) {
        let mut call = self.0.call.lock().unwrap();
        if let Some(c) = call.as_mut() {
            c.muted = muted;
            if let Some(e) = &c.engine {
                e.muted.store(muted, Ordering::Relaxed);
            }
        }
        drop(call);
        self.emit();
    }

    async fn start_audio(&self, id: &str) -> Result<()> {
        let (tag, targets, muted) = match self.0.call.lock().unwrap().as_ref() {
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
        )?);
        engine.muted.store(muted, Ordering::Relaxed);
        let backend = self.0.backend.clone();
        let e2 = engine.clone();
        let started = tokio::task::spawn_blocking(move || backend.start(e2, &input, &output)).await?;
        let guard = match started {
            Ok(g) => g,
            Err(e) => {
                let msg = e.to_string();
                // The id may have changed if a group call merged while devices opened.
                let cur = self.current().map(|c| c.id).unwrap_or_else(|| id.to_string());
                self.end(&cur, &msg, true);
                return Err(e);
            }
        };
        let ok = {
            let mut call = self.0.call.lock().unwrap();
            match call.as_mut() {
                Some(c) if Arc::ptr_eq(&c.tag, &this_call) && c.status != Status::Ended && c.engine.is_none() => {
                    c.engine = Some(engine);
                    c.audio = Some(guard);
                    c.status = Status::Active;
                    c.started_ms = Some(now_ms());
                    for t in c.participants.values_mut() {
                        *t = Instant::now();
                    }
                    true
                }
                _ => false, // ended while devices were opening; guard drops here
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
        if self.current().is_some_and(|c| c.id == id) {
            return Response::Ok; // retry of the same invite
        }
        if self.new_call(id.clone(), from, None, false, Status::Ringing).is_err() {
            return Response::Error { message: "busy".into() };
        }
        self.emit();
        self.ring_timeout(id, "Missed call.", false);
        Response::Ok
    }

    pub fn on_answer(&self, from: &str, id: String, accept: bool) -> Response {
        let ours = self.current().is_some_and(|c| c.id == id && c.peer_id == from && c.outgoing && c.group_id.is_none());
        if !ours {
            return Response::Error { message: "no such call".into() };
        }
        if !accept {
            self.end(&id, "They declined.", false);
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
        let cur = self.current();
        if cur.as_ref().is_some_and(|c| c.id == id && c.peer_id == from && c.group_id.is_none()) {
            let reason = match cur.map(|c| (c.status, c.outgoing)) {
                Some((Status::Ringing, false)) => "Missed call.",
                _ => "They hung up.",
            };
            self.end(id, reason, false);
        }
        Response::Ok
    }

    /// Someone is in group call `id`.
    pub fn on_join(&self, from: &str, id: String, group_id: String) -> Response {
        if !valid_id(&id) || !valid_id(&group_id) {
            return Response::Error { message: "invalid call".into() };
        }
        match self.0.store.group(&group_id) {
            Ok(Some(g)) if is_joined(&g, from) && is_joined(&g, &self.0.me) => {}
            Ok(_) => return Response::Error { message: "unknown group".into() },
            Err(e) => {
                log::warn!("can't read group: {e:#}");
                return Response::Error { message: "storage error".into() };
            }
        }
        enum Then {
            Nothing,
            Emit,
            /// They're new to our call: say hello back so they send to us too.
            Greet(String),
            /// We moved to their (lower) call id: tell everyone.
            Moved,
            Available { ring: bool },
        }
        let then = {
            let mut call = self.0.call.lock().unwrap();
            match call.as_mut() {
                Some(c) if c.in_group(&group_id) && c.status == Status::Ringing => {
                    if id < c.id {
                        c.set_id(&id);
                    }
                    c.add(from);
                    Then::Emit
                }
                Some(c) if c.in_group(&group_id) => {
                    if id == c.id {
                        if c.add(from) { Then::Greet(c.id.clone()) } else { Then::Nothing }
                    } else if id < c.id {
                        c.set_id(&id);
                        c.add(from);
                        Then::Moved
                    } else {
                        // They should move to ours.
                        c.add(from);
                        Then::Greet(c.id.clone())
                    }
                }
                other => {
                    let idle = other.is_none();
                    let mut avail = self.0.available.lock().unwrap();
                    let fresh = match avail.get_mut(&group_id) {
                        Some(a) if a.id == id => {
                            a.participants.insert(from.to_string());
                            a.seen = Instant::now();
                            false
                        }
                        Some(a) if a.id < id => {
                            a.seen = Instant::now();
                            false
                        }
                        _ => {
                            avail.insert(
                                group_id.clone(),
                                Available { id: id.clone(), participants: HashSet::from([from.to_string()]), seen: Instant::now() },
                            );
                            true
                        }
                    };
                    let ring = idle && fresh && !self.0.dismissed.lock().unwrap().contains(&id);
                    Then::Available { ring }
                }
            }
        };
        match then {
            Then::Nothing => {}
            Then::Emit => self.emit(),
            Then::Greet(our_id) => {
                self.emit();
                if self.current().is_some_and(|c| c.status == Status::Active) {
                    self.send_join(vec![from.to_string()], &our_id, &group_id);
                }
            }
            Then::Moved => {
                self.emit();
                self.announce();
            }
            Then::Available { ring } => {
                self.emit_group_calls();
                if ring && self.new_call(id.clone(), from, Some(group_id), false, Status::Ringing).is_ok() {
                    self.emit();
                    self.ring_timeout(id, "Missed group call.", false);
                }
            }
        }
        Response::Ok
    }

    /// Someone left group call `id`.
    pub fn on_leave(&self, from: &str, id: &str) -> Response {
        let (changed, ringing_alone) = {
            let mut call = self.0.call.lock().unwrap();
            match call.as_mut() {
                Some(c) if c.id == id && c.group_id.is_some() => {
                    let changed = c.remove(from);
                    (changed, c.status == Status::Ringing && c.participants.is_empty())
                }
                _ => (false, false),
            }
        };
        if ringing_alone {
            // Everyone who was in it left before we answered.
            self.0.dismissed.lock().unwrap().insert(id.to_string());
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

    pub fn on_datagram(&self, from: &str, d: Bytes) {
        if d.len() < 9 || d[0] != DGRAM_VOICE {
            return;
        }
        let tag = u32::from_be_bytes([d[1], d[2], d[3], d[4]]);
        let seq = u32::from_be_bytes([d[5], d[6], d[7], d[8]]);
        let engine = {
            let mut call = self.0.call.lock().unwrap();
            match call.as_mut() {
                Some(c) if c.tag.load(Ordering::Relaxed) == tag => match c.participants.get_mut(from) {
                    Some(t) => {
                        *t = Instant::now();
                        c.engine.clone()
                    }
                    None => None,
                },
                _ => None,
            }
        };
        if let Some(e) = engine {
            e.receive(from, seq, &d[9..]);
        }
    }
}
