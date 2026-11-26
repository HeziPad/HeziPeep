//! 1:1 voice calls. Signaling goes over RPC (invite / answer / end); audio goes
//! over QUIC datagrams: `[1][call tag: u32][seq: u32][opus packet]`.

use crate::audio::{Engine, Stats};
use crate::devices::AudioBackend;
use crate::store::now_ms;
use crate::transport::{Request, Response, Transport};
use anyhow::{anyhow, bail, Result};
use bytes::{BufMut, Bytes, BytesMut};
use serde::Serialize;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const DGRAM_VOICE: u8 = 1;
const RING_TIMEOUT: Duration = Duration::from_secs(30);
const SILENCE_TIMEOUT: Duration = Duration::from_secs(10);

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
pub struct CallView {
    pub id: String,
    pub peer_id: String,
    pub outgoing: bool,
    pub status: Status,
    pub muted: bool,
    /// When audio started, ms since epoch.
    pub started_ms: Option<i64>,
    pub ended_reason: Option<String>,
    pub stats: Option<CallStats>,
}

#[derive(Clone, Debug, Serialize)]
pub struct CallStats {
    #[serde(flatten)]
    pub audio: Stats,
    pub rtt_ms: u32,
}

struct Call {
    id: String,
    tag: u32,
    peer_id: String,
    outgoing: bool,
    status: Status,
    started_ms: Option<i64>,
    engine: Option<Arc<Engine>>,
    audio: Option<Box<dyn Send>>,
    last_rx: Instant,
    muted: bool,
}

impl Call {
    fn view(&self) -> CallView {
        CallView {
            id: self.id.clone(),
            peer_id: self.peer_id.clone(),
            outgoing: self.outgoing,
            status: self.status,
            muted: self.muted,
            started_ms: self.started_ms,
            ended_reason: None,
            stats: None,
        }
    }
}

pub type OnCall = Arc<dyn Fn(&CallView) + Send + Sync>;

pub struct Devices {
    pub input: String,
    pub output: String,
    /// Echo cancellation, noise suppression and gain control.
    pub processing: bool,
}

struct Inner {
    transport: Transport,
    backend: Arc<dyn AudioBackend>,
    on_call: OnCall,
    call: Mutex<Option<Call>>,
    devices: Mutex<Devices>,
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
    pub fn new(transport: Transport, backend: Arc<dyn AudioBackend>, devices: Devices, on_call: OnCall) -> Self {
        Self(Arc::new(Inner { transport, backend, on_call, call: Mutex::new(None), devices: Mutex::new(devices) }))
    }

    pub fn set_devices(&self, d: Devices) {
        *self.0.devices.lock().unwrap() = d;
    }

    /// Start the loop that reports call stats and detects dead calls.
    pub fn start(&self) {
        let v = self.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(1)).await;
                let mut dead = None;
                let view = {
                    let call = v.0.call.lock().unwrap();
                    match call.as_ref() {
                        Some(c) if c.status == Status::Active => {
                            if c.last_rx.elapsed() > SILENCE_TIMEOUT {
                                dead = Some(c.id.clone());
                            }
                            let mut view = c.view();
                            view.stats = c.engine.as_ref().map(|e| CallStats {
                                audio: e.stats(),
                                rtt_ms: v.0.transport.rtt(&c.peer_id).map(|d| d.as_millis() as u32).unwrap_or(0),
                            });
                            Some(view)
                        }
                        _ => None,
                    }
                };
                if let Some(view) = view {
                    (v.0.on_call)(&view);
                }
                if let Some(id) = dead {
                    v.end(&id, "The connection was lost.", true);
                }
            }
        });
    }

    pub fn current(&self) -> Option<CallView> {
        self.0.call.lock().unwrap().as_ref().map(Call::view)
    }

    fn emit(&self) {
        if let Some(v) = self.current() {
            (self.0.on_call)(&v);
        }
    }

    fn new_call(&self, id: String, peer_id: &str, outgoing: bool, status: Status) -> Result<()> {
        let mut call = self.0.call.lock().unwrap();
        if call.is_some() {
            bail!("You're already in a call.");
        }
        *call = Some(Call {
            tag: tag_of(&id),
            id,
            peer_id: peer_id.to_string(),
            outgoing,
            status,
            started_ms: None,
            engine: None,
            audio: None,
            last_rx: Instant::now(),
            muted: false,
        });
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
    fn end(&self, id: &str, reason: &str, notify_peer: bool) {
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
        if notify_peer {
            let t = self.0.transport.clone();
            let (peer, id) = (c.peer_id.clone(), c.id.clone());
            tokio::spawn(async move {
                let _ = t.request(&peer, &Request::CallEnd { id }).await;
            });
        }
    }

    fn ring_timeout(&self, id: String, reason: &'static str, notify_peer: bool) {
        let v = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(RING_TIMEOUT).await;
            let still_ringing = v
                .0
                .call
                .lock()
                .unwrap()
                .as_ref()
                .is_some_and(|c| c.id == id && matches!(c.status, Status::Calling | Status::Ringing));
            if still_ringing {
                v.end(&id, reason, notify_peer);
            }
        });
    }

    // ---- local actions ----

    pub fn call(&self, peer_id: &str) -> Result<CallView> {
        let id = new_id()?;
        self.new_call(id.clone(), peer_id, true, Status::Calling)?;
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
        let (id, peer) = {
            let call = self.0.call.lock().unwrap();
            match call.as_ref() {
                Some(c) if !c.outgoing && c.status == Status::Ringing => (c.id.clone(), c.peer_id.clone()),
                _ => bail!("There's no incoming call to answer."),
            }
        };
        self.transition(&id, &[Status::Ringing], Status::Connecting);
        self.emit();
        match self.0.transport.request(&peer, &Request::CallAnswer { id: id.clone(), accept: true }).await {
            Ok(Response::Ok) => self.start_audio(&id).await,
            _ => {
                self.end(&id, "Couldn't reach them.", false);
                Ok(())
            }
        }
    }

    pub fn decline(&self) -> Result<()> {
        let (id, peer) = {
            let call = self.0.call.lock().unwrap();
            match call.as_ref() {
                Some(c) if !c.outgoing && c.status == Status::Ringing => (c.id.clone(), c.peer_id.clone()),
                _ => bail!("There's no incoming call."),
            }
        };
        self.end(&id, "You declined.", false);
        let t = self.0.transport.clone();
        tokio::spawn(async move {
            let _ = t.request(&peer, &Request::CallAnswer { id, accept: false }).await;
        });
        Ok(())
    }

    pub fn hang_up(&self) {
        if let Some(c) = self.current() {
            self.end(&c.id, "Call ended.", true);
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
        let (peer, tag, muted) = match self.0.call.lock().unwrap().as_ref() {
            Some(c) if c.id == id => (c.peer_id.clone(), c.tag, c.muted),
            _ => return Ok(()),
        };
        let (input, output, processing) = {
            let d = self.0.devices.lock().unwrap();
            (d.input.clone(), d.output.clone(), d.processing)
        };
        let t = self.0.transport.clone();
        let p2 = peer.clone();
        let engine = Arc::new(Engine::new(
            processing,
            Box::new(move |seq, pkt| {
                let mut b = BytesMut::with_capacity(9 + pkt.len());
                b.put_u8(DGRAM_VOICE);
                b.put_u32(tag);
                b.put_u32(seq);
                b.put_slice(pkt);
                let _ = t.send_datagram(&p2, b.freeze());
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
                self.end(id, &msg, true);
                return Err(e);
            }
        };
        let ok = {
            let mut call = self.0.call.lock().unwrap();
            match call.as_mut() {
                Some(c) if c.id == id && c.status != Status::Ended => {
                    c.engine = Some(engine);
                    c.audio = Some(guard);
                    c.status = Status::Active;
                    c.started_ms = Some(now_ms());
                    c.last_rx = Instant::now();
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

    // ---- from the peer ----

    pub fn on_invite(&self, from: &str, id: String) -> Response {
        if !valid_id(&id) {
            return Response::Error { message: "invalid call".into() };
        }
        if self.current().is_some_and(|c| c.id == id) {
            return Response::Ok; // retry of the same invite
        }
        if self.new_call(id.clone(), from, false, Status::Ringing).is_err() {
            return Response::Error { message: "busy".into() };
        }
        self.emit();
        self.ring_timeout(id, "Missed call.", false);
        Response::Ok
    }

    pub fn on_answer(&self, from: &str, id: String, accept: bool) -> Response {
        let ours = self.current().is_some_and(|c| c.id == id && c.peer_id == from && c.outgoing);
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
        if self.current().is_some_and(|c| c.id == id && c.peer_id == from) {
            let reason = match self.current().map(|c| c.status) {
                Some(Status::Ringing) if self.current().is_some_and(|c| !c.outgoing) => "Missed call.",
                _ => "They hung up.",
            };
            self.end(id, reason, false);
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
                Some(c) if c.peer_id == from && c.tag == tag => {
                    c.last_rx = Instant::now();
                    c.engine.clone()
                }
                _ => None,
            }
        };
        if let Some(e) = engine {
            e.receive(seq, &d[9..]);
        }
    }
}
