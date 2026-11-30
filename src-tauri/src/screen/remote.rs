//! Remote control of a share: one viewer at a time may control the sharer's PC, only
//! after the sharer agreed.
//!
//! Either side starts it: the viewer asks (`ControlRequest`, the sharer allows or refuses
//! with `ControlAnswer`) or the sharer offers (`ControlOffer`, the viewer answers with
//! `ControlAnswer`). Once allowed, the viewer opens a `KIND_CONTROL` stream with `{id}` and
//! sends `[len u16][json InputEvent]`; the sharer accepts it only from the current
//! controller (identity from TLS) and answers with single bytes: `1` paused (the sharer is
//! using their own mouse or keyboard), `0` going again. `ControlEnd` from either side, the
//! controller no longer watching, or the share ending stops it; the sharer's injector then
//! releases every key and button it pressed.

use super::*;
use crate::control::{InputEvent, InputSession};
use crate::transport::KIND_CONTROL;

/// Largest input event on the stream (a key code is short).
const MAX_EVENT: usize = 1024;
/// How often the sharer checks that control still stands and whether it is paused.
const CONTROL_POLL: Duration = Duration::from_millis(200);
/// Events from the viewer window waiting to be sent.
const INPUT_QUEUE: usize = 1024;

/// Sharer side: who controls the share, who was offered it, who asks.
#[derive(Default)]
pub(super) struct OutControl {
    pub controller: Option<String>,
    pub offer: Option<String>,
    pub requests: Vec<String>,
    pub paused: bool,
}

impl OutControl {
    pub fn status(&self) -> ControlStatus {
        match (&self.controller, self.paused) {
            (Some(_), true) => ControlStatus::Paused,
            (Some(_), false) => ControlStatus::Active,
            (None, _) => ControlStatus::None,
        }
    }

    /// Make `peer` the controller; returns the previous one, who must be told.
    fn grant(&mut self, peer: &str) -> Option<String> {
        self.requests.retain(|r| r != peer);
        if self.offer.as_deref() == Some(peer) {
            self.offer = None;
        }
        self.paused = false;
        self.controller.replace(peer.to_string()).filter(|p| p != peer)
    }

    /// Forget `peer` (they left or ended it). Returns whether anything changed.
    fn forget(&mut self, peer: &str) -> bool {
        let mut changed = false;
        if self.controller.as_deref() == Some(peer) {
            self.controller = None;
            self.paused = false;
            changed = true;
        }
        if self.offer.as_deref() == Some(peer) {
            self.offer = None;
            changed = true;
        }
        let n = self.requests.len();
        self.requests.retain(|r| r != peer);
        changed || n != self.requests.len()
    }
}

/// Viewer side.
#[derive(Default)]
pub(super) struct InControl {
    pub status: ControlStatus,
    /// Input for the open control stream.
    input: Option<tokio::sync::mpsc::Sender<InputEvent>>,
    /// Runs the control stream; dropping it stops it.
    task: Option<AbortOnDrop>,
    /// Which control stream is current (an old one ending must not reset a new one).
    round: u64,
}

impl InControl {
    pub fn reset(&mut self) {
        self.status = ControlStatus::None;
        self.input = None;
        self.task = None;
    }
}

#[derive(Serialize, Deserialize)]
struct ControlHeader {
    id: String,
}

impl Screen {
    fn emit_outgoing(&self) {
        if let Some(v) = self.outgoing_view() {
            self.emit(v);
        }
    }

    /// Tell the viewer window (and the main window) about a change, with a note.
    fn emit_incoming(&self, id: &str, note: Option<&str>) {
        if let Some(mut v) = self.incoming_view(id) {
            v.reason = note.map(str::to_string);
            self.emit(v);
        }
    }

    fn send_control(&self, peer: String, req: Request) {
        let t = self.0.transport.clone();
        tokio::spawn(async move {
            let _ = t.request(&peer, &req).await;
        });
    }

    // ---- sharer ----

    /// Viewer → sharer: they ask to control our screen.
    pub fn on_control_request(&self, from: &str, id: &str) -> Response {
        let r = {
            let mut out = self.0.outgoing.lock().unwrap();
            match out.as_mut().filter(|o| o.id == id) {
                None => Err("not sharing"),
                Some(o) if !o.can_control => Err("This screen can't be controlled."),
                Some(o) if !o.shared.watchers.lock().unwrap().contains_key(from) => Err("not watching"),
                Some(o) => {
                    let already = o.control.controller.as_deref() == Some(from);
                    if !already && !o.control.requests.iter().any(|r| r == from) {
                        o.control.requests.push(from.to_string());
                    }
                    Ok(already)
                }
            }
        };
        match r {
            Ok(already) => {
                if already {
                    // They lost our answer: say yes again.
                    self.send_control(from.to_string(), Request::ControlAnswer { id: id.to_string(), accept: true });
                }
                self.emit_outgoing();
                Response::Ok
            }
            Err(m) => Response::Error { message: m.into() },
        }
    }

    /// The sharer allows or refuses a viewer who asked.
    pub fn answer_control_request(&self, peer: &str, allow: bool) -> Result<()> {
        let (id, prev) = {
            let mut out = self.0.outgoing.lock().unwrap();
            let o = out.as_mut().ok_or_else(|| anyhow!("You're not sharing your screen."))?;
            let asked = o.control.requests.iter().any(|r| r == peer);
            o.control.requests.retain(|r| r != peer);
            if !asked {
                bail!("They're no longer asking.");
            }
            (o.id.clone(), if allow { o.control.grant(peer) } else { None })
        };
        self.emit_outgoing();
        if let Some(prev) = prev {
            self.send_control(prev, Request::ControlEnd { id: id.clone() });
        }
        let (s, peer) = (self.clone(), peer.to_string());
        tokio::spawn(async move {
            let r = s.0.transport.request(&peer, &Request::ControlAnswer { id: id.clone(), accept: allow }).await;
            if allow && !matches!(r, Ok(Response::Ok)) {
                s.forget_controller(&id, &peer);
            }
        });
        Ok(())
    }

    /// The sharer offers control to a viewer.
    pub fn offer_control(&self, peer: &str) -> Result<()> {
        let (id, prev) = {
            let mut out = self.0.outgoing.lock().unwrap();
            let o = out.as_mut().ok_or_else(|| anyhow!("You're not sharing your screen."))?;
            if !o.can_control {
                bail!("This screen can't be controlled.");
            }
            if !o.shared.watchers.lock().unwrap().contains_key(peer) {
                bail!("They aren't watching.");
            }
            if o.control.controller.as_deref() == Some(peer) {
                return Ok(());
            }
            (o.id.clone(), o.control.offer.replace(peer.to_string()).filter(|p| p != peer))
        };
        self.emit_outgoing();
        if let Some(prev) = prev {
            self.send_control(prev, Request::ControlEnd { id: id.clone() });
        }
        let (s, peer) = (self.clone(), peer.to_string());
        tokio::spawn(async move {
            if !matches!(s.0.transport.request(&peer, &Request::ControlOffer { id: id.clone() }).await, Ok(Response::Ok)) {
                let changed = match s.0.outgoing.lock().unwrap().as_mut().filter(|o| o.id == id) {
                    Some(o) if o.control.offer.as_deref() == Some(&peer) => {
                        o.control.offer = None;
                        true
                    }
                    _ => false,
                };
                if changed {
                    s.emit_outgoing();
                }
            }
        });
        Ok(())
    }

    /// The sharer takes control back (and withdraws an offer).
    pub fn end_control(&self) {
        let (id, tell) = {
            let mut out = self.0.outgoing.lock().unwrap();
            let Some(o) = out.as_mut() else { return };
            let tell: Vec<String> = o.control.controller.take().into_iter().chain(o.control.offer.take()).collect();
            o.control.paused = false;
            (o.id.clone(), tell)
        };
        self.emit_outgoing();
        for p in tell {
            self.send_control(p, Request::ControlEnd { id: id.clone() });
        }
    }

    /// `peer` no longer controls share `id` (nor asks or is offered it).
    fn forget_controller(&self, id: &str, peer: &str) {
        let changed = self.0.outgoing.lock().unwrap().as_mut().filter(|o| o.id == id).is_some_and(|o| o.control.forget(peer));
        if changed {
            self.emit_outgoing();
        }
    }

    /// A viewer closed its last stream: it can't control the share any more.
    pub(super) fn control_viewer_left(&self, id: &str, peer: &str) {
        self.forget_controller(id, peer);
    }

    /// The controller's input stream: inject what it sends while it may control.
    pub async fn serve_control(self, from: String, mut send: quinn::SendStream, mut recv: quinn::RecvStream) -> Result<()> {
        let h: ControlHeader = tokio::time::timeout(HEADER_TIMEOUT, async {
            let n = recv.read_u32().await? as usize;
            if n > MAX_HEADER {
                bail!("header too large");
            }
            let mut h = vec![0u8; n];
            recv.read_exact(&mut h).await?;
            Ok(serde_json::from_slice(&h)?)
        })
        .await
        .map_err(|_| anyhow!("controller sent no header"))??;
        let target = self
            .0
            .outgoing
            .lock()
            .unwrap()
            .as_ref()
            .filter(|o| o.id == h.id && o.can_control && o.control.controller.as_deref() == Some(&from))
            .map(|o| o.target);
        let Some(target) = target else {
            let _ = send.reset(1u32.into());
            return Ok(());
        };
        let session: Box<dyn InputSession> = match self.0.input.start(target) {
            Ok(s) => s,
            Err(e) => {
                log::warn!("remote control couldn't start: {e:#}");
                let _ = send.reset(2u32.into());
                self.forget_controller(&h.id, &from);
                self.send_control(from, Request::ControlEnd { id: h.id });
                return Ok(());
            }
        };
        let session = Arc::new(Mutex::new(session));

        // Events on their own task: quinn's reads aren't cancel-safe, so no select! over them.
        let s2 = session.clone();
        let mut reader = tokio::spawn(async move {
            loop {
                let n = recv.read_u16().await? as usize;
                if n > MAX_EVENT {
                    bail!("input event too large");
                }
                let mut b = vec![0u8; n];
                recv.read_exact(&mut b).await?;
                match serde_json::from_slice::<InputEvent>(&b) {
                    Ok(e) if e.valid() => s2.lock().unwrap().inject(e),
                    _ => log::debug!("ignored remote input {:?}", String::from_utf8_lossy(&b)),
                }
            }
            #[allow(unreachable_code)]
            Ok::<(), anyhow::Error>(())
        });
        let mut paused = false;
        loop {
            tokio::select! {
                _ = &mut reader => break,
                _ = tokio::time::sleep(CONTROL_POLL) => {}
            }
            let still = self.0.outgoing.lock().unwrap().as_ref().is_some_and(|o| o.id == h.id && o.control.controller.as_deref() == Some(&from));
            if !still {
                break;
            }
            let p = session.lock().unwrap().paused();
            if p != paused {
                paused = p;
                if send.write_all(&[p as u8]).await.is_err() {
                    break;
                }
                if let Some(o) = self.0.outgoing.lock().unwrap().as_mut().filter(|o| o.id == h.id) {
                    o.control.paused = p;
                }
                self.emit_outgoing();
            }
        }
        reader.abort();
        drop(session); // releases held keys and buttons
        let _ = send.finish();
        // The viewer went away (or the connection broke) while in control.
        self.forget_controller(&h.id, &from);
        Ok(())
    }

    // ---- viewer ----

    /// Sharer → viewer: they offer us control.
    pub fn on_control_offer(&self, from: &str, id: &str) -> Response {
        let ok = match self.0.incoming.lock().unwrap().get_mut(id).filter(|i| i.peer_id == from && i.watching.is_some()) {
            Some(i) => {
                if matches!(i.control.status, ControlStatus::None | ControlStatus::Requested) {
                    i.control.status = ControlStatus::Offered;
                }
                true
            }
            None => false,
        };
        if !ok {
            return Response::Error { message: "not watching".into() };
        }
        self.emit_incoming(id, None);
        Response::Ok
    }

    /// Either side answered: the viewer to our offer, or the sharer to our request.
    pub fn on_control_answer(&self, from: &str, id: &str, accept: bool) -> Response {
        let sharer = self.0.outgoing.lock().unwrap().as_ref().is_some_and(|o| o.id == id);
        if sharer {
            let r = {
                let mut out = self.0.outgoing.lock().unwrap();
                match out.as_mut().filter(|o| o.id == id && o.control.offer.as_deref() == Some(from)) {
                    Some(o) => {
                        o.control.offer = None;
                        Some(if accept { o.control.grant(from) } else { None })
                    }
                    None => None,
                }
            };
            let Some(prev) = r else { return Response::Error { message: "no offer".into() } };
            self.emit_outgoing();
            if let Some(prev) = prev {
                self.send_control(prev, Request::ControlEnd { id: id.to_string() });
            }
            return Response::Ok;
        }
        // The sharer answered our request.
        let waiting = self
            .0
            .incoming
            .lock()
            .unwrap()
            .get_mut(id)
            .filter(|i| i.peer_id == from && matches!(i.control.status, ControlStatus::Requested | ControlStatus::Offered))
            .map(|i| {
                if !accept {
                    i.control.reset();
                }
            })
            .is_some();
        if !waiting {
            return Response::Error { message: "not asking".into() };
        }
        if accept {
            self.start_control(id);
        } else {
            self.emit_incoming(id, Some("They didn't allow control."));
        }
        Response::Ok
    }

    /// Either side ended control (or withdrew a request or an offer).
    pub fn on_control_end(&self, from: &str, id: &str) -> Response {
        let sharer = self.0.outgoing.lock().unwrap().as_ref().is_some_and(|o| o.id == id);
        if sharer {
            self.forget_controller(id, from);
            return Response::Ok;
        }
        let was = self.0.incoming.lock().unwrap().get_mut(id).filter(|i| i.peer_id == from).map(|i| {
            let was = i.control.status;
            i.control.reset();
            was
        });
        let note = match was {
            Some(ControlStatus::Active | ControlStatus::Paused) => Some("They took back control."),
            Some(ControlStatus::Offered) => Some("They withdrew the offer."),
            Some(ControlStatus::Requested) => Some("They didn't allow control."),
            _ => None,
        };
        if was.is_some_and(|w| w != ControlStatus::None) {
            self.emit_incoming(id, note);
        }
        Response::Ok
    }

    /// Ask the sharer for control (or accept their offer).
    pub async fn request_control(&self, id: &str) -> Result<()> {
        let peer = {
            let mut inc = self.0.incoming.lock().unwrap();
            let i = inc.get_mut(id).ok_or_else(|| anyhow!("They're no longer sharing."))?;
            if i.watching.is_none() {
                bail!("Open the shared screen first.");
            }
            if !i.can_control {
                bail!("This screen can't be controlled.");
            }
            match i.control.status {
                ControlStatus::None => {
                    i.control.status = ControlStatus::Requested;
                    Some(i.peer_id.clone())
                }
                ControlStatus::Offered => None,
                _ => return Ok(()),
            }
        };
        let Some(peer) = peer else { return self.answer_control_offer(id, true).await };
        self.emit_incoming(id, None);
        let r = self.0.transport.request(&peer, &Request::ControlRequest { id: id.to_string() }).await;
        if matches!(r, Ok(Response::Ok)) {
            return Ok(());
        }
        let reset = self
            .0
            .incoming
            .lock()
            .unwrap()
            .get_mut(id)
            .filter(|i| i.control.status == ControlStatus::Requested)
            .map(|i| i.control.reset())
            .is_some();
        if reset {
            self.emit_incoming(id, None);
        }
        match r {
            Ok(Response::Error { message }) => bail!("Couldn't ask for control: {message}"),
            _ => bail!("Couldn't reach them."),
        }
    }

    /// Accept or decline the sharer's offer of control.
    pub async fn answer_control_offer(&self, id: &str, accept: bool) -> Result<()> {
        let peer = {
            let mut inc = self.0.incoming.lock().unwrap();
            let i = inc.get_mut(id).filter(|i| i.control.status == ControlStatus::Offered).ok_or_else(|| anyhow!("The offer is no longer open."))?;
            if !accept {
                i.control.reset();
            }
            i.peer_id.clone()
        };
        let req = Request::ControlAnswer { id: id.to_string(), accept };
        if !accept {
            self.emit_incoming(id, None);
            self.send_control(peer, req);
            return Ok(());
        }
        let r = self.0.transport.request(&peer, &req).await;
        let still = self.0.incoming.lock().unwrap().get(id).is_some_and(|i| i.control.status == ControlStatus::Offered);
        match r {
            Ok(Response::Ok) if still => {
                self.start_control(id);
                Ok(())
            }
            Ok(Response::Ok) => Ok(()),
            _ => {
                if let Some(i) = self.0.incoming.lock().unwrap().get_mut(id) {
                    i.control.reset();
                }
                self.emit_incoming(id, Some("The offer is no longer open."));
                bail!("The offer is no longer open.")
            }
        }
    }

    /// Stop controlling (or withdraw our request).
    pub fn stop_control(&self, id: &str) {
        let peer = self.0.incoming.lock().unwrap().get_mut(id).filter(|i| i.control.status != ControlStatus::None).map(|i| {
            i.control.reset();
            i.peer_id.clone()
        });
        if let Some(peer) = peer {
            self.emit_incoming(id, None);
            self.send_control(peer, Request::ControlEnd { id: id.to_string() });
        }
    }

    /// Input from the viewer window, sent while we control the share.
    pub fn control_input(&self, id: &str, events: Vec<InputEvent>) {
        let tx = self.0.incoming.lock().unwrap().get(id).and_then(|i| i.control.input.clone());
        let Some(tx) = tx else { return };
        for e in events.into_iter().filter(InputEvent::valid) {
            if tx.try_send(e).is_err() {
                break;
            }
        }
    }

    /// We may control the share now: open the input stream.
    fn start_control(&self, id: &str) {
        let (tx, rx) = tokio::sync::mpsc::channel(INPUT_QUEUE);
        let (peer, round) = {
            let mut inc = self.0.incoming.lock().unwrap();
            let Some(i) = inc.get_mut(id) else { return };
            i.control.round += 1;
            i.control.status = ControlStatus::Active;
            i.control.input = Some(tx);
            (i.peer_id.clone(), i.control.round)
        };
        let (s, id2) = (self.clone(), id.to_string());
        let task = tokio::spawn(async move {
            let r = s.control_stream(&id2, &peer, rx, round).await;
            if let Err(e) = &r {
                log::info!("remote control of {id2} stopped: {e:#}");
            }
            let ended = s
                .0
                .incoming
                .lock()
                .unwrap()
                .get_mut(&id2)
                .filter(|i| i.control.round == round && i.control.status != ControlStatus::None)
                .map(|i| {
                    i.control.status = ControlStatus::None;
                    i.control.input = None;
                    // Not `reset()`: that would drop (abort) this very task's handle mid-cleanup.
                })
                .is_some();
            if ended {
                s.emit_incoming(&id2, Some(if r.is_err() { "The control connection was interrupted." } else { "Control ended." }));
            }
        });
        if let Some(i) = self.0.incoming.lock().unwrap().get_mut(id).filter(|i| i.control.round == round) {
            i.control.task = Some(AbortOnDrop(task));
        }
        self.emit_incoming(id, None);
    }

    async fn control_stream(&self, id: &str, peer: &str, mut rx: tokio::sync::mpsc::Receiver<InputEvent>, round: u64) -> Result<()> {
        let (mut send, mut recv) = self.0.transport.open_stream(peer, KIND_CONTROL).await?;
        let h = serde_json::to_vec(&ControlHeader { id: id.to_string() })?;
        send.write_all(&(h.len() as u32).to_be_bytes()).await?;
        send.write_all(&h).await?;

        // "Paused" / "going again" from the sharer, read on their own task.
        let (s, id2) = (self.clone(), id.to_string());
        let mut reader = AbortOnDrop(tokio::spawn(async move {
            let mut b = [0u8; 16];
            while let Ok(Some(n)) = recv.read(&mut b).await {
                let Some(&last) = b[..n].last() else { continue };
                let status = if last == 1 { ControlStatus::Paused } else { ControlStatus::Active };
                let changed = s
                    .0
                    .incoming
                    .lock()
                    .unwrap()
                    .get_mut(&id2)
                    .filter(|i| i.control.round == round && matches!(i.control.status, ControlStatus::Active | ControlStatus::Paused) && i.control.status != status)
                    .map(|i| i.control.status = status)
                    .is_some();
                if changed {
                    s.emit_incoming(&id2, None);
                }
            }
        }));
        let mut buf = Vec::new();
        let result = loop {
            let e = tokio::select! {
                e = rx.recv() => e,
                _ = &mut reader.0 => break Err(anyhow!("the sharer closed the control stream")),
            };
            let Some(e) = e else { break Ok(()) };
            // Send what's queued in one write.
            buf.clear();
            let mut next = Some(e);
            while let Some(e) = next {
                let j = serde_json::to_vec(&e)?;
                buf.extend_from_slice(&(j.len() as u16).to_be_bytes());
                buf.extend_from_slice(&j);
                next = rx.try_recv().ok();
            }
            if let Err(e) = send.write_all(&buf).await {
                break Err(e.into());
            }
        };
        drop(reader);
        let _ = send.finish();
        result
    }
}
