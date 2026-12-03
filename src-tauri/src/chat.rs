//! Text chat: messages are stored locally first, then delivered over the transport.
//! Messages to offline peers wait in the outbox and are sent when the peer is back.

//!
//! Changes to earlier messages (edits, deletes, reactions, read receipts), 1:1 and in groups,
//! wait in `events_out` and go to each peer after its pending messages (`ChatEvent`). The
//! connection proves who sent them, so unlike group messages they need no signature: an edit or
//! delete is applied only to the sender's own message.

use crate::discovery::Discovery;
use crate::group::{is_joined, valid_ref};
use crate::store::{now_ms, scope_group, scope_peer, CallLogEntry, GroupMessage, Message, Store};
use crate::transport::{ChatEv, Request, Response, Transport};
use anyhow::{anyhow, bail, Context, Result};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const MAX_TEXT_CHARS: usize = 16_000;
const RETRY_EVERY: Duration = Duration::from_secs(3);

pub type OnMessage = Arc<dyn Fn(&Message) + Send + Sync>;
pub type OnGroupMessage = Arc<dyn Fn(&GroupMessage) + Send + Sync>;
/// They saw my messages up to this time.
pub type OnRead = Arc<dyn Fn(&str, i64) + Send + Sync>;
/// Someone is typing (to me, or in a group).
pub type OnTyping = Arc<dyn Fn(&str, Option<&str>) + Send + Sync>;
pub type OnCallLog = Arc<dyn Fn(&CallLogEntry) + Send + Sync>;
pub type OnPeep = Arc<dyn Fn(&str) + Send + Sync>;

/// Callbacks for the page.
pub struct ChatEvents {
    pub on_message: OnMessage,
    pub on_group_message: OnGroupMessage,
    pub on_read: OnRead,
    pub on_typing: OnTyping,
    /// Peeps go into the call log (a line in the chat).
    pub on_call_log: OnCallLog,
    /// Someone peeped me (and I accept Peeps).
    pub on_peep: OnPeep,
}

/// At most one Peep per person this often, each way.
pub const PEEP_EVERY: Duration = Duration::from_secs(10);
const PEEP_TIMEOUT: Duration = Duration::from_secs(5);
const PEEPS_OFF: &str = "peeps off";

const MAX_EMOJI_BYTES: usize = 32;
const TYPING_TIMEOUT: Duration = Duration::from_secs(3);

struct Inner {
    store: Arc<Store>,
    transport: Transport,
    disc: Discovery,
    me: String,
    ev: ChatEvents,
    delivering: Mutex<HashSet<String>>,
    /// Send read receipts (setting); off = theirs are ignored too.
    receipts: AtomicBool,
    accept_peeps: AtomicBool,
    /// Last Peep sent to ("out:<id>") or accepted from ("in:<id>") each person.
    peeps: Mutex<HashMap<String, Instant>>,
}

#[derive(Clone)]
pub struct Chat(Arc<Inner>);

fn new_id() -> Result<String> {
    let mut b = [0u8; 8];
    getrandom::fill(&mut b).map_err(|e| anyhow!("random generator failed: {e}"))?;
    Ok(hex::encode(b))
}

impl Chat {
    pub fn new(store: Arc<Store>, transport: Transport, disc: Discovery, me: String, ev: ChatEvents) -> Self {
        Self(Arc::new(Inner {
            store,
            transport,
            disc,
            me,
            ev,
            delivering: Mutex::default(),
            receipts: AtomicBool::new(true),
            accept_peeps: AtomicBool::new(true),
            peeps: Mutex::default(),
        }))
    }

    pub fn set_accept_peeps(&self, on: bool) {
        self.0.accept_peeps.store(on, Ordering::Relaxed);
    }

    /// Claim the Peep slot for `key`; false if one went less than `PEEP_EVERY` ago.
    fn peep_slot(&self, key: String) -> bool {
        let mut m = self.0.peeps.lock().unwrap();
        let now = Instant::now();
        m.retain(|_, t| now.duration_since(*t) < PEEP_EVERY);
        if m.contains_key(&key) {
            return false;
        }
        m.insert(key, now);
        true
    }

    fn log_peep(&self, peer: &str, outgoing: bool) -> Result<()> {
        let e = CallLogEntry {
            id: new_id()?,
            peer_id: peer.into(),
            group_id: String::new(),
            outgoing,
            outcome: "peep".into(),
            ts: now_ms(),
            duration_ms: 0,
            read: true,
        };
        self.0.store.insert_call_log(&e)?;
        (self.0.ev.on_call_log)(&e);
        Ok(())
    }

    /// Nudge someone: their window shakes and peeps (if they allow it).
    pub async fn peep(&self, peer: &str) -> Result<()> {
        if !self.0.disc.is_online(peer) {
            bail!("They're offline.");
        }
        if !self.peep_slot(format!("out:{peer}")) {
            bail!("You just peeped them. Give them a few seconds.");
        }
        let r = tokio::time::timeout(PEEP_TIMEOUT, self.0.transport.request(peer, &Request::Peep)).await;
        let r = match r {
            Ok(Ok(r)) => r,
            Ok(Err(e)) => {
                self.0.peeps.lock().unwrap().remove(&format!("out:{peer}"));
                return Err(e).context("couldn't reach them");
            }
            Err(_) => {
                self.0.peeps.lock().unwrap().remove(&format!("out:{peer}"));
                bail!("They didn't answer.");
            }
        };
        if matches!(r, Response::Error { .. }) {
            self.0.peeps.lock().unwrap().remove(&format!("out:{peer}"));
        }
        match r {
            Response::Error { message } if message == PEEPS_OFF => bail!("They've switched Peeps off."),
            Response::Error { message } if message.contains("unknown request") => bail!("Their Peeps is too old to get a Peep."),
            Response::Error { message } => bail!("{message}"),
            _ => self.log_peep(peer, true),
        }
    }

    pub fn on_peep(&self, from: &str) -> Response {
        if !self.0.accept_peeps.load(Ordering::Relaxed) {
            return Response::Error { message: PEEPS_OFF.into() };
        }
        // Too soon after the last one: quietly ignored (their side limits this too).
        if self.peep_slot(format!("in:{from}")) {
            let _ = self.log_peep(from, false);
            (self.0.ev.on_peep)(from);
        }
        Response::Ok
    }

    pub fn set_receipts(&self, on: bool) {
        self.0.receipts.store(on, Ordering::Relaxed);
    }

    /// Start the outbox retry loop.
    pub fn start(&self) {
        let c = self.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(RETRY_EVERY).await;
                let peers = c.0.store.peers_with_pending().and_then(|mut p| {
                    p.extend(c.0.store.peers_with_events()?);
                    p.sort();
                    p.dedup();
                    Ok(p)
                });
                match peers {
                    Ok(peers) => {
                        for p in peers.into_iter().filter(|p| c.0.disc.is_online(p)) {
                            tokio::spawn(c.clone().deliver(p));
                        }
                    }
                    Err(e) => log::warn!("outbox check failed: {e:#}"),
                }
            }
        });
    }

    pub fn send(&self, peer_id: &str, text: &str, reply_to: Option<String>) -> Result<Message> {
        let text = text.trim_end();
        if text.trim().is_empty() {
            bail!("Message is empty.");
        }
        if text.chars().count() > MAX_TEXT_CHARS {
            bail!("Message is too long (at most {MAX_TEXT_CHARS} characters).");
        }
        let m = Message {
            id: new_id()?,
            peer_id: peer_id.to_string(),
            outgoing: true,
            text: text.to_string(),
            ts: now_ms(),
            status: "pending".into(),
            read: true,
            reply_to: reply_to.filter(|r| valid_ref(r)).unwrap_or_default(),
            ..Default::default()
        };
        self.0.store.insert_message(&m)?;
        (self.0.ev.on_message)(&m);
        tokio::spawn(self.clone().deliver(peer_id.to_string()));
        Ok(m)
    }

    /// Send all queued messages for one peer, in order; stop at the first failure.
    async fn deliver(self, peer_id: String) {
        if !self.0.delivering.lock().unwrap().insert(peer_id.clone()) {
            return; // already running for this peer
        }
        let pending = self.0.store.pending(&peer_id).unwrap_or_default();
        for mut m in pending {
            let reply_to = (!m.reply_to.is_empty()).then(|| m.reply_to.clone());
            let req = Request::Chat { id: m.id.clone(), ts: m.ts, text: m.text.clone(), reply_to };
            match self.0.transport.request(&peer_id, &req).await {
                Ok(Response::Ok | Response::Have { .. } | Response::Avatar { .. }) => {
                    if let Err(e) = self.0.store.mark_sent(&peer_id, &m.id) {
                        log::warn!("can't mark message sent: {e:#}");
                        break;
                    }
                    m.status = "sent".into();
                    if let Ok(Some(full)) = self.0.store.message(&peer_id, &m.id) {
                        m = full;
                    }
                    (self.0.ev.on_message)(&m);
                }
                Ok(Response::Error { message }) => {
                    log::info!("{peer_id} refused a message: {message}");
                    break;
                }
                Err(e) => {
                    log::debug!("delivery to {peer_id} failed: {e:#}");
                    break;
                }
            }
        }
        // Then the changes, in order, once their messages are there (a group's messages travel
        // on their own outbox).
        if self.0.store.pending(&peer_id).map(|p| p.is_empty()).unwrap_or(false) {
            let group_waiting: HashSet<String> =
                self.0.store.outbox_for(&peer_id).unwrap_or_default().into_iter().map(|m| m.group_id).collect();
            for e in self.0.store.events_for(&peer_id).unwrap_or_default() {
                if !e.group_id.is_empty() && group_waiting.contains(&e.group_id) {
                    continue;
                }
                let Ok(req) = serde_json::from_str::<Request>(&e.body) else {
                    let _ = self.0.store.event_done(e.seq);
                    continue;
                };
                match self.0.transport.request(&peer_id, &req).await {
                    Ok(Response::Error { message }) if message == "unknown request" => {
                        // An older version: it can't show this change.
                        let _ = self.0.store.event_done(e.seq);
                    }
                    Ok(Response::Error { message }) => {
                        log::info!("{peer_id} refused a change: {message}");
                        let _ = self.0.store.event_done(e.seq);
                    }
                    Ok(_) => {
                        let _ = self.0.store.event_done(e.seq);
                    }
                    Err(e) => {
                        log::debug!("sending a change to {peer_id} failed: {e:#}");
                        break;
                    }
                }
            }
        }
        self.0.delivering.lock().unwrap().remove(&peer_id);
    }

    /// Queue a change for each peer and start sending.
    fn queue(&self, peers: &[String], group_id: Option<&str>, kind: &str, ev: ChatEv) -> Result<()> {
        let body = serde_json::to_string(&Request::ChatEvent { group_id: group_id.map(String::from), ev })?;
        for p in peers {
            self.0.store.queue_event(p, group_id.unwrap_or(""), kind, &body)?;
            if self.0.disc.is_online(p) {
                tokio::spawn(self.clone().deliver(p.clone()));
            }
        }
        Ok(())
    }

    /// Everyone else still in the group (or an error if I'm not).
    fn others(&self, group_id: &str) -> Result<Vec<String>> {
        let g = self.0.store.group(group_id)?.context("unknown group")?;
        if !is_joined(&g, &self.0.me) {
            bail!("You're no longer in this group.");
        }
        Ok(g.members.iter().filter(|m| m.joined && m.id != self.0.me).map(|m| m.id.clone()).collect())
    }

    fn emit_peer(&self, peer_id: &str, id: &str) {
        if let Ok(Some(m)) = self.0.store.message(peer_id, id) {
            (self.0.ev.on_message)(&m);
        }
    }

    fn emit_group(&self, group_id: &str, id: &str) {
        if let Ok(Some(m)) = self.0.store.group_message(group_id, id) {
            (self.0.ev.on_group_message)(&m);
        }
    }

    /// Change the text of one of my messages, 1:1 (`peer`) or in a group.
    pub fn edit(&self, peer_id: Option<&str>, group_id: Option<&str>, id: &str, text: &str) -> Result<()> {
        let text = text.trim_end();
        if text.trim().is_empty() {
            bail!("Message is empty.");
        }
        if text.chars().count() > MAX_TEXT_CHARS {
            bail!("Message is too long (at most {MAX_TEXT_CHARS} characters).");
        }
        let ts = now_ms();
        let ev = ChatEv::Edit { id: id.into(), text: text.into(), ts };
        match (peer_id, group_id) {
            (_, Some(g)) => {
                let others = self.others(g)?;
                if !self.0.store.edit_group_message(g, id, &self.0.me, text, ts)? {
                    bail!("That message can't be changed.");
                }
                self.emit_group(g, id);
                self.queue(&others, Some(g), "edit", ev)
            }
            (Some(p), None) => {
                if !self.0.store.edit_message(p, id, true, text, ts)? {
                    bail!("That message can't be changed.");
                }
                self.emit_peer(p, id);
                self.queue(&[p.to_string()], None, "edit", ev)
            }
            _ => bail!("which chat?"),
        }
    }

    /// Delete one of my messages for everyone.
    pub fn delete(&self, peer_id: Option<&str>, group_id: Option<&str>, id: &str) -> Result<()> {
        let ev = ChatEv::Delete { id: id.into() };
        match (peer_id, group_id) {
            (_, Some(g)) => {
                let others = self.others(g)?;
                if !self.0.store.delete_group_message(g, id, &self.0.me)? {
                    bail!("That message can't be deleted.");
                }
                self.emit_group(g, id);
                self.queue(&others, Some(g), "delete", ev)
            }
            (Some(p), None) => {
                if !self.0.store.delete_message(p, id, true)? {
                    bail!("That message can't be deleted.");
                }
                self.emit_peer(p, id);
                self.queue(&[p.to_string()], None, "delete", ev)
            }
            _ => bail!("which chat?"),
        }
    }

    /// React to a message with an emoji (`on`) or take it back.
    pub fn react(&self, peer_id: Option<&str>, group_id: Option<&str>, id: &str, emoji: &str, on: bool) -> Result<()> {
        if emoji.is_empty() || emoji.len() > MAX_EMOJI_BYTES || !valid_ref(id) {
            bail!("invalid reaction");
        }
        let ev = ChatEv::React { id: id.into(), emoji: emoji.into(), on };
        match (peer_id, group_id) {
            (_, Some(g)) => {
                let others = self.others(g)?;
                if self.0.store.set_reaction(&scope_group(g), id, &self.0.me, emoji, on)? {
                    self.emit_group(g, id);
                    self.queue(&others, Some(g), "react", ev)?;
                }
                Ok(())
            }
            (Some(p), None) => {
                if self.0.store.set_reaction(&scope_peer(p), id, &self.0.me, emoji, on)? {
                    self.emit_peer(p, id);
                    self.queue(&[p.to_string()], None, "react", ev)?;
                }
                Ok(())
            }
            _ => bail!("which chat?"),
        }
    }

    /// I read the chat with `peer_id`: mark it, and tell them (if receipts are on).
    pub fn mark_read(&self, peer_id: &str) -> Result<()> {
        self.0.store.mark_read(peer_id)?;
        if self.0.receipts.load(Ordering::Relaxed) {
            if let Some(ts) = self.0.store.last_incoming_ts(peer_id)? {
                self.queue(&[peer_id.to_string()], None, "read", ChatEv::Read { ts })?;
            }
        }
        Ok(())
    }

    /// Tell them I'm typing (best effort, not queued).
    pub fn typing(&self, peer_id: Option<&str>, group_id: Option<&str>) -> Result<()> {
        let to: Vec<String> = match (peer_id, group_id) {
            (_, Some(g)) => self.others(g)?,
            (Some(p), None) => vec![p.to_string()],
            _ => bail!("which chat?"),
        };
        let req = Request::Typing { group_id: group_id.map(String::from) };
        for p in to.into_iter().filter(|p| self.0.disc.is_online(p)) {
            let (t, req) = (self.0.transport.clone(), req.clone());
            tokio::spawn(async move {
                let _ = tokio::time::timeout(TYPING_TIMEOUT, t.request(&p, &req)).await;
            });
        }
        Ok(())
    }

    pub fn on_typing(&self, from: &str, group_id: Option<String>) -> Response {
        if let Some(g) = &group_id {
            match self.0.store.group(g) {
                Ok(Some(info)) if is_joined(&info, from) => {}
                _ => return Response::Ok,
            }
        }
        (self.0.ev.on_typing)(from, group_id.as_deref());
        Response::Ok
    }

    /// A change to an earlier message from `from` (already authenticated by the connection).
    pub fn on_event(&self, from: &str, group_id: Option<String>, ev: ChatEv) -> Response {
        let r = match group_id {
            Some(g) => self.group_event(from, &g, ev),
            None => self.peer_event(from, ev),
        };
        match r {
            Ok(()) => Response::Ok,
            Err(e) => Response::Error { message: format!("{e:#}") },
        }
    }

    fn peer_event(&self, from: &str, ev: ChatEv) -> Result<()> {
        let store = &self.0.store;
        match ev {
            ChatEv::Edit { id, text, ts } => {
                if text.trim().is_empty() || text.chars().count() > MAX_TEXT_CHARS {
                    bail!("invalid edit");
                }
                // Their message to me (outgoing = false on my side).
                if store.edit_message(from, &id, false, &text, ts.min(now_ms()))? {
                    self.emit_peer(from, &id);
                }
            }
            ChatEv::Delete { id } => {
                if store.delete_message(from, &id, false)? {
                    self.emit_peer(from, &id);
                }
            }
            ChatEv::React { id, emoji, on } => {
                if emoji.is_empty() || emoji.len() > MAX_EMOJI_BYTES || !valid_ref(&id) {
                    bail!("invalid reaction");
                }
                if store.set_reaction(&scope_peer(from), &id, from, &emoji, on)? {
                    self.emit_peer(from, &id);
                }
            }
            ChatEv::Read { ts } => {
                if self.0.receipts.load(Ordering::Relaxed) && store.mark_read_by_peer(from, ts)? {
                    (self.0.ev.on_read)(from, ts);
                }
            }
        }
        Ok(())
    }

    fn group_event(&self, from: &str, group_id: &str, ev: ChatEv) -> Result<()> {
        let store = &self.0.store;
        let Some(g) = store.group(group_id)? else { return Ok(()) };
        if !g.members.iter().any(|m| m.id == from) {
            bail!("not a member");
        }
        match ev {
            ChatEv::Edit { id, text, ts } => {
                if text.trim().is_empty() || text.chars().count() > MAX_TEXT_CHARS {
                    bail!("invalid edit");
                }
                // Only the author's own message changes (sender = from).
                if store.edit_group_message(group_id, &id, from, &text, ts.min(now_ms()))? {
                    self.emit_group(group_id, &id);
                }
            }
            ChatEv::Delete { id } => {
                if store.delete_group_message(group_id, &id, from)? {
                    self.emit_group(group_id, &id);
                }
            }
            ChatEv::React { id, emoji, on } => {
                if emoji.is_empty() || emoji.len() > MAX_EMOJI_BYTES || !valid_ref(&id) {
                    bail!("invalid reaction");
                }
                if store.set_reaction(&scope_group(group_id), &id, from, &emoji, on)? {
                    self.emit_group(group_id, &id);
                }
            }
            ChatEv::Read { .. } => {}
        }
        Ok(())
    }

    /// Handle a chat message received from a verified peer.
    pub fn receive(&self, from: &str, id: String, ts: i64, text: String, reply_to: Option<String>) -> Response {
        if id.is_empty() || id.len() > 64 || text.chars().count() > MAX_TEXT_CHARS || text.trim().is_empty() {
            return Response::Error { message: "invalid message".into() };
        }
        let m = Message {
            id,
            peer_id: from.to_string(),
            outgoing: false,
            text,
            // Don't let a peer's clock put messages in our future.
            ts: ts.min(now_ms()),
            status: "received".into(),
            read: false,
            reply_to: reply_to.filter(|r| valid_ref(r)).unwrap_or_default(),
            ..Default::default()
        };
        match self.0.store.insert_message(&m) {
            Ok(true) => {
                (self.0.ev.on_message)(&m);
                Response::Ok
            }
            Ok(false) => Response::Ok, // duplicate after a retry
            Err(e) => {
                log::warn!("can't store message: {e:#}");
                Response::Error { message: "storage error".into() }
            }
        }
    }
}
