//! Encrypted QUIC connections between devices: one connection per peer, reused
//! for everything. Each request/response pair runs on its own bidirectional stream.

use crate::discovery::Discovery;
use crate::store::Store;
use crate::{identity, tls};
use anyhow::{anyhow, bail, Context, Result};
use quinn::crypto::rustls::{QuicClientConfig, QuicServerConfig};
use quinn::{Connection, Endpoint};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::time::timeout;

pub const QUIC_BASE_PORT: u16 = 45460;
pub const QUIC_PORT_SPAN: u16 = 4;

const KIND_RPC: u8 = 1;
/// A file download: the receiver opens it and asks for a file from an offset.
pub const KIND_FILE: u8 = 2;
/// A screen-share viewer: the viewer opens it and receives video frames.
pub const KIND_SCREEN: u8 = 3;
/// An update: another computer fetches the installer we hold (`update.rs`).
pub const KIND_UPDATE: u8 = 4;
/// Remote control: the viewer the sharer allowed opens it and sends input (`screen/remote.rs`).
pub const KIND_CONTROL: u8 = 5;
const MAX_RPC: usize = 256 * 1024;
const DIAL_TIMEOUT: Duration = Duration::from_secs(5);
const RPC_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum Request {
    Chat {
        id: String,
        ts: i64,
        text: String,
        /// The message this answers (old versions ignore it).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reply_to: Option<String>,
    },
    FileOffer {
        id: String,
        name: String,
        size: u64,
        /// Offered to everyone in this group (older versions ignore it).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        group_id: Option<String>,
    },
    /// Either side stops a transfer; `declined` when the receiver said no.
    FileCancel { id: String, declined: bool },
    CallInvite { id: String },
    CallAnswer { id: String, accept: bool },
    CallEnd { id: String },
    /// "I'm in group call `id`." Sent to every member when joining, and again now and then.
    CallJoin { id: String, group_id: String },
    /// "I left group call `id`."
    CallLeave { id: String },
    /// "I put call `id` on hold" (or took it off hold): stop/start sending me audio.
    CallHold { id: String, held: bool },
    /// "Join group call `id`": rings even if they declined or left it before.
    CallRing { id: String, group_id: String },
    ScreenOffer {
        id: String,
        /// Offered to a whole group (older versions ignore it).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        group_id: Option<String>,
        /// Viewers may ask to control it (older versions leave it out).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        control: bool,
        /// The sharer is recording it (older versions leave it out).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        recording: bool,
    },
    ScreenStop { id: String },
    /// Sharer → viewers: "I started (or stopped) recording share `id`." Older versions
    /// answer with an error, which is ignored.
    ScreenRecording { id: String, on: bool },
    /// Viewer → sharer: "is this share still running?"
    ScreenPing { id: String },
    /// Viewer → sharer: "may I control your screen?"
    ControlRequest { id: String },
    /// Sharer → viewer: "do you want to control my screen?"
    ControlOffer { id: String },
    /// The answer to either of those.
    ControlAnswer { id: String, accept: bool },
    /// Either side: control of share `id` is over (also withdraws a request or an offer).
    ControlEnd { id: String },
    /// The sender's whole copy of a group; the receiver merges it.
    GroupUpdate { group: crate::store::GroupInfo },
    GroupChat { group_id: String, id: String, ts: i64, text: String },
    /// Group messages signed by their authors, sent by the author or passed on by any member.
    GroupMessages { group_id: String, msgs: Vec<crate::group::SignedMsg> },
    /// "Do you have the same signed messages as me since `since`?" (SHA-256 of the sorted ids, hex.)
    /// The answer is `Ok` (same) or `Have` (the ids they have).
    GroupHave { group_id: String, since: i64, digest: String },
    /// A change to an earlier message, 1:1 (`group_id` None) or in a group. Old versions answer
    /// "unknown request"; the change is then dropped for them.
    ChatEvent {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        group_id: Option<String>,
        ev: ChatEv,
    },
    /// "I'm typing" (sent every few seconds while typing; not stored).
    Typing {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        group_id: Option<String>,
    },
    /// A profile picture by key (`profile.rs`); answer `Avatar`.
    GetAvatar { key: String },
    /// A nudge: "Peep!" (`chat.rs`). Old versions answer "unknown request".
    Peep,
}

/// What changed about an earlier message.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(tag = "k", rename_all = "snake_case")]
pub enum ChatEv {
    /// The author changed the text (`ts` = when; newer edits win).
    Edit { id: String, text: String, ts: i64 },
    /// The author deleted it.
    Delete { id: String },
    /// The sender reacted with `emoji` (or took it back).
    React { id: String, emoji: String, on: bool },
    /// 1:1 only: the sender has seen my messages up to `ts`.
    Read { ts: i64 },
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum Response {
    Ok,
    Error { message: String },
    /// Answer to `GroupHave`: the ids of the signed messages I have in that window.
    Have { ids: Vec<String> },
    /// Answer to `GetAvatar`: the picture, base64.
    Avatar { data: String },
}

/// Handles a request from the (verified) peer with the given id.
pub type Handler = Arc<dyn Fn(String, Request) -> Response + Send + Sync>;

/// Handles an unreliable datagram from a peer.
pub type DatagramHandler = Arc<dyn Fn(&str, bytes::Bytes) + Send + Sync>;

/// Handles a raw stream of a given kind opened by the peer with the given id.
pub type StreamHandler = Arc<
    dyn Fn(String, quinn::SendStream, quinn::RecvStream) -> Pin<Box<dyn Future<Output = Result<()>> + Send>> + Send + Sync,
>;

struct Link {
    conn: Connection,
    dialer: String,
}

struct Inner {
    endpoint: Endpoint,
    port: u16,
    my_id: String,
    creds: tls::Credentials,
    disc: OnceLock<Discovery>,
    store: Arc<Store>,
    links: Mutex<HashMap<String, Link>>,
    dial_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    handler: OnceLock<Handler>,
    stream_handlers: OnceLock<HashMap<u8, StreamHandler>>,
    datagram_handler: OnceLock<DatagramHandler>,
}

#[derive(Clone)]
pub struct Transport(Arc<Inner>);

fn transport_config() -> Arc<quinn::TransportConfig> {
    let mut t = quinn::TransportConfig::default();
    t.keep_alive_interval(Some(Duration::from_secs(4)));
    t.max_idle_timeout(Some(Duration::from_secs(15).try_into().expect("valid idle timeout")));
    // Larger windows so file transfers can fill a gigabit LAN.
    t.stream_receive_window((16u32 << 20).into());
    t.receive_window((32u32 << 20).into());
    t.send_window(32 << 20);
    Arc::new(t)
}

/// Kernel buffer for the connection socket. Defaults (~64 KB on Windows) overflow when a
/// large video frame arrives in one burst; QUIC then loses packets and slows down.
const UDP_BUFFER: usize = 8 << 20;

/// A QUIC endpoint on `port` with large socket buffers.
fn endpoint_on(server: &quinn::ServerConfig, port: u16) -> std::io::Result<Endpoint> {
    use socket2::{Domain, Protocol, Socket, Type};
    let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    // Best effort: the system may cap it (Linux: net.core.rmem_max).
    let _ = socket.set_recv_buffer_size(UDP_BUFFER);
    let _ = socket.set_send_buffer_size(UDP_BUFFER);
    socket.bind(&SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), port).into())?;
    log::debug!(
        "UDP {port} buffers: receive {:?}, send {:?}",
        socket.recv_buffer_size().ok(),
        socket.send_buffer_size().ok()
    );
    Endpoint::new(quinn::EndpointConfig::default(), Some(server.clone()), socket.into(), Arc::new(quinn::TokioRuntime))
}

impl Transport {
    /// Bind the first free UDP port in `base..base+span`. Must run inside a tokio runtime.
    pub fn bind(base: u16, span: u16, my_id: String, creds: tls::Credentials, store: Arc<Store>) -> Result<Self> {
        let mut server = quinn::ServerConfig::with_crypto(Arc::new(QuicServerConfig::try_from(tls::server_config(&creds)?)?));
        server.transport_config(transport_config());
        let mut last_err = None;
        let mut bound = None;
        for port in base..base + span {
            match endpoint_on(&server, port) {
                Ok(endpoint) => {
                    bound = Some((endpoint, port));
                    break;
                }
                Err(e) => last_err = Some(e),
            }
        }
        // Tests run many nodes at once, and Windows reserves random port ranges: fall back
        // to any free port (peers learn it from discovery beacons).
        #[cfg(test)]
        if bound.is_none() {
            let endpoint = endpoint_on(&server, 0)?;
            let port = endpoint.local_addr()?.port();
            bound = Some((endpoint, port));
        }
        let Some((endpoint, port)) = bound else {
            bail!("UDP ports {base}-{} are all in use ({:?})", base + span - 1, last_err)
        };
        log::info!("connections on UDP {port}");
        Ok(Self(Arc::new(Inner {
            endpoint,
            port,
            my_id,
            creds,
            disc: OnceLock::new(),
            store,
            links: Mutex::default(),
            dial_locks: Mutex::default(),
            handler: OnceLock::new(),
            stream_handlers: OnceLock::new(),
            datagram_handler: OnceLock::new(),
        })))
    }

    pub fn port(&self) -> u16 {
        self.0.port
    }

    /// Finish wiring and start accepting connections.
    pub fn start(
        &self,
        disc: Discovery,
        handler: Handler,
        stream_handlers: HashMap<u8, StreamHandler>,
        datagram_handler: DatagramHandler,
    ) {
        let _ = self.0.datagram_handler.set(datagram_handler);
        let _ = self.0.disc.set(disc);
        let _ = self.0.handler.set(handler);
        let _ = self.0.stream_handlers.set(stream_handlers);
        let t = self.clone();
        tokio::spawn(async move {
            while let Some(incoming) = t.0.endpoint.accept().await {
                let t = t.clone();
                tokio::spawn(async move {
                    if let Err(e) = t.accept(incoming).await {
                        log::info!("rejected incoming connection: {e:#}");
                    }
                });
            }
        });
    }

    #[cfg_attr(not(test), allow(dead_code))] // used by tests; the UI will show it later
    pub fn is_connected(&self, peer_id: &str) -> bool {
        self.0.live(peer_id).is_some()
    }

    /// Forget the connection to a peer without closing it, so the next request dials again.
    #[cfg(test)]
    pub fn forget(&self, peer_id: &str) {
        self.0.links.lock().unwrap().remove(peer_id);
    }

    /// Packets lost so far on the connection to this peer, and its round-trip time.
    pub fn path_stats(&self, peer_id: &str) -> Option<(u64, Duration)> {
        self.0.live(peer_id).map(|c| {
            let p = c.stats().path;
            (p.lost_packets, p.rtt)
        })
    }

    async fn accept(&self, incoming: quinn::Incoming) -> Result<()> {
        let conn = timeout(DIAL_TIMEOUT, incoming).await??;
        let id = identity::device_id(&tls::peer_key(&conn)?);
        self.adopt(conn, id.clone(), id)?;
        Ok(())
    }

    async fn connect(&self, peer_id: &str) -> Result<Connection> {
        if let Some(c) = self.0.live(peer_id) {
            return Ok(c);
        }
        let lock = self.0.dial_locks.lock().unwrap().entry(peer_id.to_string()).or_default().clone();
        let _guard = lock.lock().await;
        if let Some(c) = self.0.live(peer_id) {
            return Ok(c);
        }
        let disc = self.0.disc.get().ok_or_else(|| anyhow!("not started"))?;
        let peer = disc.peer(peer_id).filter(|p| p.online).ok_or_else(|| anyhow!("{peer_id} is not online"))?;
        if peer.quic_port == 0 {
            bail!("{} runs an older Peeps without connections", peer.name);
        }
        let addr = SocketAddr::new(peer.ip.parse()?, peer.quic_port);
        let mut cfg = quinn::ClientConfig::new(Arc::new(QuicClientConfig::try_from(tls::client_config(&self.0.creds, peer_id)?)?));
        cfg.transport_config(transport_config());
        let conn = timeout(DIAL_TIMEOUT, self.0.endpoint.connect_with(cfg, addr, tls::SERVER_NAME)?)
            .await
            .context("connection timed out")??;
        self.adopt(conn, peer_id.to_string(), self.0.my_id.clone())
    }

    /// Pin the peer's key and register the connection, resolving duplicates when both
    /// sides dialed at once: the connection dialed by the smaller id wins.
    fn adopt(&self, conn: Connection, peer_id: String, dialer: String) -> Result<Connection> {
        let key = tls::peer_key(&conn)?;
        if identity::device_id(&key) != peer_id {
            conn.close(2u32.into(), b"wrong identity");
            bail!("peer key does not match {peer_id}");
        }
        let (name, os) = self
            .0
            .disc
            .get()
            .and_then(|d| d.peer(&peer_id))
            .map(|p| (p.name, p.os))
            .unwrap_or_default();
        if let Err(e) = self.0.store.pin(&peer_id, &key, &name, &os) {
            conn.close(3u32.into(), b"key changed");
            return Err(e);
        }

        let preferred = std::cmp::min(self.0.my_id.clone(), peer_id.clone());
        let mut links = self.0.links.lock().unwrap();
        if let Some(old) = links.get(&peer_id) {
            if old.conn.close_reason().is_none() && old.dialer == preferred && dialer != preferred {
                let keep = old.conn.clone();
                drop(links);
                // The other side may already have sent on it: answer until it closes.
                tokio::spawn(self.clone().serve(conn.clone(), peer_id));
                retire(conn);
                return Ok(keep);
            }
            if old.conn.stable_id() != conn.stable_id() {
                retire(old.conn.clone());
            }
        }
        log::info!("connected to {name} ({peer_id})");
        links.insert(peer_id.clone(), Link { conn: conn.clone(), dialer });
        drop(links);
        tokio::spawn(self.clone().serve(conn.clone(), peer_id));
        Ok(conn)
    }

    async fn serve(self, conn: Connection, peer_id: String) {
        let (c2, id2, t2) = (conn.clone(), peer_id.clone(), self.clone());
        tokio::spawn(async move {
            while let Ok(d) = c2.read_datagram().await {
                if let Some(h) = t2.0.datagram_handler.get() {
                    h(&id2, d);
                }
            }
        });
        while let Ok((send, recv)) = conn.accept_bi().await {
            let t = self.clone();
            let id = peer_id.clone();
            tokio::spawn(async move {
                if let Err(e) = t.handle_stream(id, send, recv).await {
                    log::debug!("stream error: {e:#}");
                }
            });
        }
        let mut links = self.0.links.lock().unwrap();
        if links.get(&peer_id).is_some_and(|l| l.conn.stable_id() == conn.stable_id()) {
            links.remove(&peer_id);
            log::info!("disconnected from {peer_id}");
        }
    }

    async fn handle_stream(&self, peer_id: String, mut send: quinn::SendStream, mut recv: quinn::RecvStream) -> Result<()> {
        let mut kind = [0u8; 1];
        recv.read_exact(&mut kind).await?;
        match kind[0] {
            KIND_RPC => {
                let body = timeout(RPC_TIMEOUT, recv.read_to_end(MAX_RPC)).await??;
                let resp = match serde_json::from_slice::<Request>(&body) {
                    Ok(req) => match self.0.handler.get() {
                        Some(h) => h(peer_id, req),
                        None => Response::Error { message: "not ready".into() },
                    },
                    Err(_) => Response::Error { message: "unknown request".into() },
                };
                send.write_all(&serde_json::to_vec(&resp)?).await?;
                send.finish()?;
                Ok(())
            }
            other => match self.0.stream_handlers.get().and_then(|h| h.get(&other)) {
                Some(h) => h(peer_id, send, recv).await,
                None => bail!("unknown stream kind {other}"),
            },
        }
    }

    /// Send an unreliable datagram over an existing connection (never dials).
    pub fn send_datagram(&self, peer_id: &str, data: bytes::Bytes) -> Result<()> {
        let conn = self.0.live(peer_id).ok_or_else(|| anyhow!("not connected"))?;
        conn.send_datagram(data)?;
        Ok(())
    }

    /// Round-trip time of the connection to a peer.
    pub fn rtt(&self, peer_id: &str) -> Option<Duration> {
        self.0.live(peer_id).map(|c| c.rtt())
    }

    /// Open a raw stream of the given kind to a peer.
    pub async fn open_stream(&self, peer_id: &str, kind: u8) -> Result<(quinn::SendStream, quinn::RecvStream)> {
        let conn = self.connect(peer_id).await?;
        // Opening waits when the peer's stream limit is reached; don't wait forever.
        let (mut send, recv) = timeout(RPC_TIMEOUT, conn.open_bi()).await.context("opening a stream timed out")??;
        send.write_all(&[kind]).await?;
        Ok((send, recv))
    }

    pub async fn request(&self, peer_id: &str, req: &Request) -> Result<Response> {
        let conn = self.connect(peer_id).await?;
        let r = timeout(RPC_TIMEOUT, async {
            let (mut send, mut recv) = conn.open_bi().await?;
            send.write_all(&[KIND_RPC]).await?;
            send.write_all(&serde_json::to_vec(req)?).await?;
            send.finish()?;
            let body = recv.read_to_end(MAX_RPC).await?;
            Ok::<_, anyhow::Error>(serde_json::from_slice::<Response>(&body)?)
        })
        .await
        .context("request timed out")
        .and_then(|r| r);
        if r.is_err() && conn.close_reason().is_some() {
            self.0.links.lock().unwrap().retain(|_, l| l.conn.stable_id() != conn.stable_id());
        }
        r
    }
}

/// Close a duplicate connection once requests already on it have had time to finish.
/// Closing it at once lost them: a share offer reached the viewer (its bar showed), but the
/// reply died with the connection, so the sharer gave up and stopped the share. New requests
/// use the connection kept in `links`, so the duplicate only drains.
fn retire(conn: Connection) {
    tokio::spawn(async move {
        tokio::time::sleep(RPC_TIMEOUT + Duration::from_secs(1)).await;
        conn.close(1u32.into(), b"duplicate");
    });
}

impl Inner {
    fn live(&self, peer_id: &str) -> Option<Connection> {
        self.links
            .lock()
            .unwrap()
            .get(peer_id)
            .filter(|l| l.conn.close_reason().is_none())
            .map(|l| l.conn.clone())
    }
}
