//! Wires identity, discovery, transport and chat together.

use crate::chat::{Chat, OnMessage};
use crate::discovery::{self, Discovery, Via};
use crate::identity::Identity;
use crate::settings::Settings;
use crate::store::{now_ms, Message, Store};
use crate::tls;
use crate::transport::{self, Request, Transport};
use anyhow::Result;
use serde::Serialize;
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Clone, Debug)]
pub struct Config {
    pub discovery: discovery::Config,
    pub quic_base_port: u16,
    pub quic_port_span: u16,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            discovery: discovery::Config::default(),
            quic_base_port: transport::QUIC_BASE_PORT,
            quic_port_span: transport::QUIC_PORT_SPAN,
        }
    }
}

/// A peer as the UI sees it: discovered now, or remembered from earlier.
#[derive(Clone, Debug, Serialize)]
pub struct PeerView {
    pub id: String,
    pub name: String,
    pub os: String,
    /// Empty when the peer is only remembered.
    pub addr: String,
    pub ip: String,
    pub online: bool,
    pub via: Option<Via>,
    pub last_seen_secs: u64,
    /// We have connected before and pinned its key.
    pub known: bool,
    pub verified: bool,
    pub fingerprint: Option<String>,
    pub unread: u32,
}

#[derive(Clone)]
pub struct Node {
    pub disc: Discovery,
    pub transport: Transport,
    pub chat: Chat,
    pub store: Arc<Store>,
}

pub fn peer_views(found: Vec<discovery::Peer>, store: &Store) -> Vec<PeerView> {
    let known: HashMap<String, _> = store.known_peers().unwrap_or_default().into_iter().map(|k| (k.id.clone(), k)).collect();
    let unread = store.unread_counts().unwrap_or_default();
    let mut out: Vec<PeerView> = found
        .into_iter()
        .map(|p| {
            let k = known.get(&p.id);
            PeerView {
                unread: unread.get(&p.id).copied().unwrap_or(0),
                known: k.is_some(),
                verified: k.is_some_and(|k| k.verified),
                fingerprint: k.map(|k| k.fingerprint.clone()),
                via: Some(p.via),
                id: p.id,
                name: p.name,
                os: p.os,
                addr: p.addr,
                ip: p.ip,
                online: p.online,
                last_seen_secs: p.last_seen_secs,
            }
        })
        .collect();
    let now = now_ms();
    for (id, k) in known {
        if out.iter().any(|p| p.id == id) {
            continue;
        }
        out.push(PeerView {
            unread: unread.get(&id).copied().unwrap_or(0),
            id,
            name: k.name,
            os: k.os,
            addr: String::new(),
            ip: String::new(),
            online: false,
            via: None,
            last_seen_secs: ((now - k.last_seen).max(0) / 1000) as u64,
            known: true,
            verified: k.verified,
            fingerprint: Some(k.fingerprint),
        });
    }
    out.sort_by(|a, b| b.online.cmp(&a.online).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    out
}

impl Node {
    /// Start everything. Must run inside a tokio runtime.
    pub async fn start(
        cfg: Config,
        identity: &Identity,
        store: Arc<Store>,
        settings: Settings,
        on_peers: impl Fn(Vec<PeerView>) + Send + Sync + 'static,
        on_message: impl Fn(&Message) + Send + Sync + 'static,
    ) -> Result<Self> {
        let creds = tls::Credentials::new(&identity.key)?;
        let transport = Transport::bind(cfg.quic_base_port, cfg.quic_port_span, identity.id.clone(), creds, store.clone())?;
        let s = store.clone();
        let disc = Discovery::start(cfg.discovery, identity.id.clone(), transport.port(), settings, move |peers| {
            on_peers(peer_views(peers, &s))
        })
        .await?;
        let on_message: OnMessage = Arc::new(on_message);
        let chat = Chat::new(store.clone(), transport.clone(), disc.clone(), on_message);
        let c = chat.clone();
        transport.start(
            disc.clone(),
            Arc::new(move |from, req| match req {
                Request::Chat { id, ts, text } => c.receive(&from, id, ts, text),
            }),
        );
        chat.start();
        Ok(Self { disc, transport, chat, store })
    }

    pub fn peers(&self) -> Vec<PeerView> {
        peer_views(self.disc.peers(), &self.store)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::time::Duration;
    use tokio::time::sleep;

    fn cfg(disc_base: u16, quic_base: u16) -> Config {
        Config {
            discovery: discovery::Config { base_port: disc_base, port_span: 4, beacons: true, gossip_every: Duration::from_secs(60) },
            quic_base_port: quic_base,
            quic_port_span: 4,
        }
    }

    fn ident(seed: u8) -> Identity {
        let dir = std::env::temp_dir().join(format!("heziboop-node-{}-{seed}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        Identity::load_or_create(&dir).unwrap()
    }

    struct TestNode {
        node: Node,
        inbox: Arc<Mutex<Vec<Message>>>,
    }

    async fn start(c: Config, id: &Identity, name: &str) -> TestNode {
        let inbox = Arc::new(Mutex::new(Vec::new()));
        let i = inbox.clone();
        let settings = Settings { display_name: name.into(), ..Settings::default() };
        let node = Node::start(c, id, Arc::new(Store::memory()), settings, |_| {}, move |m| i.lock().unwrap().push(m.clone()))
            .await
            .unwrap();
        TestNode { node, inbox }
    }

    async fn until(what: &str, f: impl Fn() -> bool) {
        for _ in 0..100 {
            if f() {
                return;
            }
            sleep(Duration::from_millis(100)).await;
        }
        panic!("timed out waiting for {what}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn chat_end_to_end_with_offline_queue() {
        let (ia, ib) = (ident(1), ident(2));
        let a = start(cfg(48454, 48460), &ia, "A").await;

        // B isn't running yet: the message waits in A's outbox.
        let sent = a.node.chat.send(&ib.id, "hello while you were away").unwrap();
        assert_eq!(sent.status, "pending");

        let b = start(cfg(48454, 48460), &ib, "B").await;
        until("delivery", || b.inbox.lock().unwrap().iter().any(|m| m.text == "hello while you were away")).await;
        until("sent status", || a.inbox.lock().unwrap().iter().any(|m| m.id == sent.id && m.status == "sent")).await;

        // And back, over the existing connection.
        b.node.chat.send(&ia.id, "hi A").unwrap();
        until("reply", || a.inbox.lock().unwrap().iter().any(|m| m.text == "hi A" && !m.outgoing)).await;

        // Both sides pinned each other and show unread counts.
        let pa = a.node.peers();
        let pb = pa.iter().find(|p| p.id == ib.id).unwrap();
        assert!(pb.known && pb.online);
        assert_eq!(pb.fingerprint.as_deref(), Some(ib.fingerprint.as_str()));
        assert_eq!(pb.unread, 1);
        assert_eq!(a.node.store.messages(&ib.id, None, 10).unwrap().len(), 2);
        assert!(a.node.transport.is_connected(&ib.id));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn impostor_is_rejected() {
        let (ia, ib) = (ident(3), ident(4));
        let a = start(cfg(49454, 49460), &ia, "A").await;
        // The impostor announces B's id but holds a different key.
        let mut fake = ident(5);
        fake.id = ib.id.clone();
        let evil = start(cfg(49454, 49460), &fake, "B (fake)").await;
        until("impostor discovered", || a.node.disc.is_online(&ib.id)).await;

        a.node.chat.send(&ib.id, "secret").unwrap();
        sleep(Duration::from_secs(4)).await;
        assert!(evil.inbox.lock().unwrap().is_empty(), "impostor must not receive messages");
        assert_eq!(a.node.store.pending(&ib.id).unwrap().len(), 1, "message stays queued");
        assert!(!a.node.transport.is_connected(&ib.id));
    }
}
