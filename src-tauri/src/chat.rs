//! Text chat: messages are stored locally first, then delivered over the transport.
//! Messages to offline peers wait in the outbox and are sent when the peer is back.

use crate::discovery::Discovery;
use crate::store::{now_ms, Message, Store};
use crate::transport::{Request, Response, Transport};
use anyhow::{anyhow, bail, Result};
use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const MAX_TEXT_CHARS: usize = 16_000;
const RETRY_EVERY: Duration = Duration::from_secs(3);

pub type OnMessage = Arc<dyn Fn(&Message) + Send + Sync>;

struct Inner {
    store: Arc<Store>,
    transport: Transport,
    disc: Discovery,
    on_message: OnMessage,
    delivering: Mutex<HashSet<String>>,
}

#[derive(Clone)]
pub struct Chat(Arc<Inner>);

fn new_id() -> Result<String> {
    let mut b = [0u8; 8];
    getrandom::fill(&mut b).map_err(|e| anyhow!("random generator failed: {e}"))?;
    Ok(hex::encode(b))
}

impl Chat {
    pub fn new(store: Arc<Store>, transport: Transport, disc: Discovery, on_message: OnMessage) -> Self {
        Self(Arc::new(Inner { store, transport, disc, on_message, delivering: Mutex::default() }))
    }

    /// Start the outbox retry loop.
    pub fn start(&self) {
        let c = self.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(RETRY_EVERY).await;
                match c.0.store.peers_with_pending() {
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

    pub fn send(&self, peer_id: &str, text: &str) -> Result<Message> {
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
        };
        self.0.store.insert_message(&m)?;
        (self.0.on_message)(&m);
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
            let req = Request::Chat { id: m.id.clone(), ts: m.ts, text: m.text.clone() };
            match self.0.transport.request(&peer_id, &req).await {
                Ok(Response::Ok | Response::Have { .. } | Response::Avatar { .. }) => {
                    if let Err(e) = self.0.store.mark_sent(&peer_id, &m.id) {
                        log::warn!("can't mark message sent: {e:#}");
                        break;
                    }
                    m.status = "sent".into();
                    (self.0.on_message)(&m);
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
        self.0.delivering.lock().unwrap().remove(&peer_id);
    }

    /// Handle a chat message received from a verified peer.
    pub fn receive(&self, from: &str, id: String, ts: i64, text: String) -> Response {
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
        };
        match self.0.store.insert_message(&m) {
            Ok(true) => {
                (self.0.on_message)(&m);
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
