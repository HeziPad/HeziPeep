//! Relay for networks that can't reach each other (e.g. isolated VLANs) but can all reach
//! one PC. That PC turns on "Relay between networks" and gives every computer X that talks
//! to it two UDP ports: `D_X` (discovery) and `Q_X` (connections). Each port stands in for X:
//! a packet arriving on `Q_B` from A's real connection address goes on to B **from `Q_A`**, so
//! B sees A at `relay:Q_A`, answers there, and the relay passes it back to A from `Q_B`.
//!
//! QUIC packets are forwarded untouched (no wrapping: no MTU loss, TLS stays end to end; the
//! relay can't read anything). On the discovery ports only `Hello`s are forwarded, with their
//! ports rewritten to the sender's relay ports; gossip through the relay is dropped.
//! Packets from addresses that aren't registered computers are dropped.

use crate::protocol::{self, Msg};
use serde::Serialize;
use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::net::UdpSocket;
use tokio::task::JoinHandle;
use tokio::time::sleep;

pub const BASE_PORT: u16 = 45500;
pub const PORT_SPAN: u16 = 500;
/// A computer not heard from directly for this long loses its relay ports.
const EXPIRE_AFTER: Duration = Duration::from_secs(60);
const REAP_EVERY: Duration = Duration::from_secs(10);
/// Like the connection socket: video bursts overflow small default buffers.
const UDP_BUFFER: usize = 8 << 20;

#[derive(Clone, Copy, Debug)]
pub struct Config {
    pub base_port: u16,
    pub port_span: u16,
}

impl Default for Config {
    fn default() -> Self {
        Self { base_port: BASE_PORT, port_span: PORT_SPAN }
    }
}

#[derive(Clone, Debug, Default, Serialize, PartialEq, Eq)]
pub struct Stats {
    /// Computers with relay ports.
    pub clients: usize,
    /// Packets and bytes passed on since the relay started.
    pub packets: u64,
    pub bytes: u64,
}

struct Client {
    disc: Arc<UdpSocket>,
    quic: Arc<UdpSocket>,
    disc_port: u16,
    quic_port: u16,
    real_disc: SocketAddrV4,
    real_quic: Option<SocketAddrV4>,
    last_seen: Instant,
    tasks: [JoinHandle<()>; 2],
}

impl Drop for Client {
    fn drop(&mut self) {
        for t in &self.tasks {
            t.abort();
        }
    }
}

#[derive(Default)]
struct State {
    clients: HashMap<String, Client>,
    by_disc: HashMap<SocketAddrV4, String>,
    by_quic: HashMap<SocketAddrV4, String>,
    /// Where the next port search starts, so freed ports aren't reused at once.
    cursor: u16,
}

impl State {
    fn remove(&mut self, id: &str) {
        if let Some(c) = self.clients.remove(id) {
            if self.by_disc.get(&c.real_disc).is_some_and(|x| x == id) {
                self.by_disc.remove(&c.real_disc);
            }
            if let Some(q) = c.real_quic {
                if self.by_quic.get(&q).is_some_and(|x| x == id) {
                    self.by_quic.remove(&q);
                }
            }
        }
    }
}

struct Inner {
    cfg: Config,
    state: Mutex<State>,
    packets: AtomicU64,
    bytes: AtomicU64,
}

#[derive(Clone, Copy)]
enum Kind {
    Disc,
    Quic,
}

/// Where a packet goes: out of the sender's own relay socket, to the target's real address.
struct Route {
    out: Arc<UdpSocket>,
    to: SocketAddrV4,
    sender: String,
    disc_port: u16,
    quic_port: u16,
}

impl Inner {
    fn route(&self, target: &str, src: SocketAddrV4, kind: Kind) -> Option<Route> {
        let st = self.state.lock().unwrap();
        let sender = match kind {
            Kind::Disc => st.by_disc.get(&src),
            Kind::Quic => st.by_quic.get(&src),
        }?;
        if sender == target {
            return None;
        }
        let (s, t) = (st.clients.get(sender)?, st.clients.get(target)?);
        let (out, to) = match kind {
            Kind::Disc => (s.disc.clone(), t.real_disc),
            Kind::Quic => (s.quic.clone(), t.real_quic?),
        };
        Some(Route { out, to, sender: sender.clone(), disc_port: s.disc_port, quic_port: s.quic_port })
    }

    fn count(&self, n: usize) {
        self.packets.fetch_add(1, Ordering::Relaxed);
        self.bytes.fetch_add(n as u64, Ordering::Relaxed);
    }
}

pub struct Relay {
    inner: Arc<Inner>,
    reaper: JoinHandle<()>,
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.reaper.abort();
        // Dropping the clients aborts their tasks (which hold `inner`).
        let clients = std::mem::take(&mut *self.inner.state.lock().unwrap());
        drop(clients);
    }
}

fn bind(port: u16, big: bool) -> std::io::Result<UdpSocket> {
    use socket2::{Domain, Protocol, Socket, Type};
    let s = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    if big {
        let _ = s.set_recv_buffer_size(UDP_BUFFER);
        let _ = s.set_send_buffer_size(UDP_BUFFER);
    }
    s.set_nonblocking(true)?;
    s.bind(&SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, port).into())?;
    UdpSocket::from_std(s.into())
}

/// Receive errors that just mean "keep going" (Windows reports ICMP port unreachable this way).
async fn recv_error(e: std::io::Error) {
    if e.kind() != std::io::ErrorKind::ConnectionReset {
        log::debug!("relay receive failed: {e}");
        sleep(Duration::from_millis(20)).await;
    }
}

async fn run_disc(inner: Arc<Inner>, me: String, sock: Arc<UdpSocket>) {
    let mut buf = vec![0u8; protocol::MAX_PACKET];
    loop {
        let (n, src) = match sock.recv_from(&mut buf).await {
            Ok((n, SocketAddr::V4(src))) => (n, src),
            Ok(_) => continue,
            Err(e) => {
                recv_error(e).await;
                continue;
            }
        };
        let Some(Msg::Hello { mut info, reply }) = protocol::decode(&buf[..n]) else { continue };
        let Some(r) = inner.route(&me, src, Kind::Disc) else { continue };
        if info.id != r.sender {
            continue;
        }
        info.disc_port = r.disc_port;
        if info.quic_port != 0 {
            info.quic_port = r.quic_port;
        }
        let pkt = protocol::encode(&Msg::Hello { info, reply });
        if r.out.send_to(&pkt, r.to).await.is_ok() {
            inner.count(pkt.len());
        }
    }
}

async fn run_quic(inner: Arc<Inner>, me: String, sock: Arc<UdpSocket>) {
    let mut buf = vec![0u8; 65536];
    loop {
        let (n, src) = match sock.recv_from(&mut buf).await {
            Ok((n, SocketAddr::V4(src))) => (n, src),
            Ok(_) => continue,
            Err(e) => {
                recv_error(e).await;
                continue;
            }
        };
        let Some(r) = inner.route(&me, src, Kind::Quic) else { continue };
        if r.out.send_to(&buf[..n], r.to).await.is_ok() {
            inner.count(n);
        }
    }
}

impl Relay {
    /// Start relaying. Must run inside a tokio runtime.
    pub fn start(cfg: Config) -> Self {
        let inner = Arc::new(Inner { cfg, state: Mutex::default(), packets: AtomicU64::new(0), bytes: AtomicU64::new(0) });
        let i = inner.clone();
        let reaper = tokio::spawn(async move {
            loop {
                sleep(REAP_EVERY).await;
                let mut st = i.state.lock().unwrap();
                let old: Vec<String> = st
                    .clients
                    .iter()
                    .filter(|(_, c)| c.last_seen.elapsed() > EXPIRE_AFTER)
                    .map(|(id, _)| id.clone())
                    .collect();
                for id in old {
                    log::info!("relay: {id} expired");
                    st.remove(&id);
                }
            }
        });
        log::info!("relay on (UDP {}-{})", cfg.base_port, cfg.base_port + cfg.port_span - 1);
        Self { inner, reaper }
    }

    /// A computer said Hello to us directly, from `real_disc`, with its connection port.
    /// Gives it relay ports if it has none (and some are free). Must run inside tokio.
    pub fn register(&self, id: &str, real_disc: SocketAddrV4, quic_port: u16) {
        let real_quic = (quic_port != 0).then(|| SocketAddrV4::new(*real_disc.ip(), quic_port));
        let mut guard = self.inner.state.lock().unwrap();
        let st = &mut *guard;
        if let Some(c) = st.clients.get_mut(id) {
            c.last_seen = Instant::now();
            if c.real_disc != real_disc {
                if st.by_disc.get(&c.real_disc).is_some_and(|x| x == id) {
                    st.by_disc.remove(&c.real_disc);
                }
                c.real_disc = real_disc;
                st.by_disc.insert(real_disc, id.to_string());
            }
            if c.real_quic != real_quic {
                if let Some(old) = c.real_quic {
                    if st.by_quic.get(&old).is_some_and(|x| x == id) {
                        st.by_quic.remove(&old);
                    }
                }
                c.real_quic = real_quic;
                if let Some(q) = real_quic {
                    st.by_quic.insert(q, id.to_string());
                }
            }
            return;
        }

        let Config { base_port, port_span } = self.inner.cfg;
        let mut socks: Vec<(UdpSocket, u16)> = Vec::with_capacity(2);
        for step in 0..port_span {
            let off = (st.cursor + step) % port_span;
            let port = base_port + off;
            if let Ok(s) = bind(port, !socks.is_empty()) {
                socks.push((s, port));
                if socks.len() == 2 {
                    st.cursor = (off + 1) % port_span;
                    break;
                }
            }
        }
        if socks.len() < 2 {
            log::warn!("relay: no free ports for {id} ({} computers)", st.clients.len());
            return;
        }
        let (quic, quic_port_r) = socks.pop().expect("two sockets");
        let (disc, disc_port_r) = socks.pop().expect("two sockets");
        let (disc, quic) = (Arc::new(disc), Arc::new(quic));
        let tasks = [
            tokio::spawn(run_disc(self.inner.clone(), id.to_string(), disc.clone())),
            tokio::spawn(run_quic(self.inner.clone(), id.to_string(), quic.clone())),
        ];
        log::info!("relay: {id} at {real_disc} gets UDP {disc_port_r}/{quic_port_r}");
        st.by_disc.insert(real_disc, id.to_string());
        if let Some(q) = real_quic {
            st.by_quic.insert(q, id.to_string());
        }
        st.clients.insert(
            id.to_string(),
            Client {
                disc,
                quic,
                disc_port: disc_port_r,
                quic_port: quic_port_r,
                real_disc,
                real_quic,
                last_seen: Instant::now(),
                tasks,
            },
        );
    }

    /// Each registered computer's relay discovery port.
    pub fn disc_ports(&self) -> HashMap<String, u16> {
        self.inner.state.lock().unwrap().clients.iter().map(|(id, c)| (id.clone(), c.disc_port)).collect()
    }

    pub fn stats(&self) -> Stats {
        Stats {
            clients: self.inner.state.lock().unwrap().clients.len(),
            packets: self.inner.packets.load(Ordering::Relaxed),
            bytes: self.inner.bytes.load(Ordering::Relaxed),
        }
    }
}

/// Our address as seen from `ip` (the interface the route to it leaves through).
pub fn local_ip_toward(ip: Ipv4Addr) -> Option<Ipv4Addr> {
    let s = std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    s.connect((ip, 9)).ok()?;
    match s.local_addr().ok()? {
        SocketAddr::V4(a) if !a.ip().is_unspecified() => Some(*a.ip()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::PeerInfo;

    fn info(id: &str, disc: u16, quic: u16) -> PeerInfo {
        PeerInfo {
            id: id.into(),
            name: id[..1].into(),
            os: "linux".into(),
            disc_port: disc,
            quic_port: quic,
            version: "0.0.0".into(),
            hidden: false,
            update: None,
            relay: false,
            color: String::new(),
            avatar: String::new(),
            presence: String::new(),
            status: String::new(),
            activity: String::new(),
        }
    }

    async fn sock() -> (UdpSocket, SocketAddrV4) {
        let s = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let SocketAddr::V4(a) = s.local_addr().unwrap() else { unreachable!() };
        (s, a)
    }

    async fn recv(s: &UdpSocket) -> Option<(Vec<u8>, SocketAddrV4)> {
        let mut buf = vec![0u8; 4096];
        match tokio::time::timeout(Duration::from_millis(500), s.recv_from(&mut buf)).await {
            Ok(Ok((n, SocketAddr::V4(src)))) => Some((buf[..n].to_vec(), src)),
            _ => None,
        }
    }

    const A: &str = "aaaaaaaaaaaaaaaa";
    const B: &str = "bbbbbbbbbbbbbbbb";

    #[tokio::test]
    async fn forwards_rewrites_and_drops_strangers() {
        let relay = Relay::start(Config { base_port: 19600, port_span: 20 });
        let (a_disc, a_disc_addr) = sock().await;
        let (a_quic, a_quic_addr) = sock().await;
        let (b_disc, b_disc_addr) = sock().await;
        let (b_quic, b_quic_addr) = sock().await;
        relay.register(A, a_disc_addr, a_quic_addr.port());
        relay.register(B, b_disc_addr, b_quic_addr.port());
        let ports = relay.disc_ports();
        let (da, db) = (ports[A], ports[B]);
        assert_ne!(da, db);
        let lo = Ipv4Addr::LOCALHOST;

        // A's Hello to B's relay port reaches B from A's relay port, with A's ports rewritten.
        let hello = protocol::encode(&Msg::Hello { info: info(A, a_disc_addr.port(), a_quic_addr.port()), reply: true });
        a_disc.send_to(&hello, SocketAddrV4::new(lo, db)).await.unwrap();
        let (pkt, from) = recv(&b_disc).await.expect("hello relayed");
        assert_eq!(from, SocketAddrV4::new(lo, da));
        let Some(Msg::Hello { info: got, reply: true }) = protocol::decode(&pkt) else { panic!("not a hello") };
        assert_eq!(got.disc_port, da);
        let qa = got.quic_port;
        assert_ne!(qa, a_quic_addr.port());

        // B answers on A's relay connection port; it arrives at A from B's relay connection port.
        b_quic.send_to(b"quic bytes", SocketAddrV4::new(lo, qa)).await.unwrap();
        let (pkt, from) = recv(&a_quic).await.expect("quic relayed");
        assert_eq!(pkt, b"quic bytes");
        let qb = from.port();
        a_quic.send_to(b"back", SocketAddrV4::new(lo, qb)).await.unwrap();
        let (pkt, from) = recv(&b_quic).await.expect("quic relayed back");
        assert_eq!((pkt.as_slice(), from.port()), (&b"back"[..], qa));

        // Gossip through the relay, Hellos claiming another id, and strangers are dropped.
        let req = protocol::encode(&Msg::PeersReq { from: A.into() });
        a_disc.send_to(&req, SocketAddrV4::new(lo, db)).await.unwrap();
        let forged = protocol::encode(&Msg::Hello { info: info(B, 1, 1), reply: false });
        a_disc.send_to(&forged, SocketAddrV4::new(lo, db)).await.unwrap();
        let (stranger, _) = sock().await;
        stranger.send_to(b"x", SocketAddrV4::new(lo, qa)).await.unwrap();
        assert!(recv(&b_disc).await.is_none());
        assert!(recv(&a_quic).await.is_none());

        let s = relay.stats();
        assert_eq!((s.clients, s.packets), (2, 3));

        // Stopping frees the ports.
        drop(relay);
        sleep(Duration::from_millis(50)).await;
        assert!(bind(da, false).is_ok());
    }
}
