//! Peer discovery over UDP, entirely offline.
//!
//! How peers are found:
//! 1. Same subnet: multicast (239.255.42.99) and broadcast beacons every few seconds.
//! 2. Other subnets: unicast probes to the IP ranges in Settings.
//! 3. Gossip: known peers are asked for the peers they know, which are then probed.
//! 4. Manual: addresses/hostnames in Settings are probed regularly.
//! 5. Relay: a PC with "Relay between networks" on answers gossip with its own relay
//!    ports for peers on other networks (`relay.rs`).
//! Peers on other subnets are kept alive with unicast Hellos.
//!
//! Each running copy binds the first free port in `base_port..base_port+span`
//! and beacons to all of them, so several copies can run on one machine.

use crate::protocol::{self, GossipPeer, Msg, PeerInfo};
use crate::ranges;
use crate::relay::{self, Relay};
use crate::settings::Settings;
use anyhow::{anyhow, bail, Result};
use ipnet::Ipv4Net;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, ToSocketAddrs};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::net::UdpSocket;
use tokio::sync::Notify;
use tokio::time::sleep;

pub const GROUP: Ipv4Addr = Ipv4Addr::new(239, 255, 42, 99);
pub const BASE_PORT: u16 = 45454;
pub const PORT_SPAN: u16 = 4;

const BEACON_EVERY: Duration = Duration::from_secs(3);
const TICK: Duration = Duration::from_secs(2);
const STALE_AFTER: Duration = Duration::from_secs(7);
const KEEPALIVE_EVERY: Duration = Duration::from_secs(5);
const OFFLINE_AFTER: Duration = Duration::from_secs(20);
const OFFLINE_PROBE_EVERY: Duration = Duration::from_secs(30);
const FORGET_AFTER: Duration = Duration::from_secs(600);
const MANUAL_EVERY: Duration = Duration::from_secs(10);
const RESCAN_EVERY: Duration = Duration::from_secs(300);
const UI_REFRESH: Duration = Duration::from_secs(5);
const SCAN_BATCH: usize = 50; // 50 probes per 50 ms ≈ 1000/s
const SCAN_BATCH_PAUSE: Duration = Duration::from_millis(50);
const MAX_PEERS: usize = 4096;
const MAX_ORIGINS: usize = 200_000;
const GOSSIP_CHUNK: usize = 16;
/// A relayed address doesn't replace a direct one heard from this recently.
const DIRECT_PREFERRED: Duration = Duration::from_secs(15);

#[derive(Clone, Debug)]
pub struct Config {
    pub base_port: u16,
    pub port_span: u16,
    pub beacons: bool,
    pub gossip_every: Duration,
    /// Ports the relay may use when turned on.
    pub relay: relay::Config,
    /// Tests: relay every peer, even ones on the same subnet.
    pub relay_all: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            base_port: BASE_PORT,
            port_span: PORT_SPAN,
            beacons: true,
            gossip_every: Duration::from_secs(60),
            relay: relay::Config::default(),
            relay_all: false,
        }
    }
}

/// How a peer was first found.
#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Via {
    /// Same subnet (beacon) or same machine.
    Lan,
    /// Probe of a configured IP range.
    Scan,
    /// Another peer told us about it.
    Gossip,
    /// Address typed in Settings.
    Manual,
    /// It found us first.
    Direct,
    /// Through a relay PC.
    Relay,
}

#[derive(Clone, Debug, Serialize)]
pub struct Peer {
    pub id: String,
    pub name: String,
    pub os: String,
    pub ip: String,
    pub addr: String,
    pub quic_port: u16,
    /// Reachable right now (even if invisible).
    pub online: bool,
    /// In invisible mode: the UI shows them offline.
    pub hidden: bool,
    /// The newer installer they can pass on, if any.
    pub update: Option<String>,
    /// The version they run.
    pub version: String,
    pub via: Via,
    pub last_seen_secs: u64,
    pub color: String,
    pub avatar: String,
    pub presence: String,
    pub status: String,
    pub activity: String,
}

struct Entry {
    info: PeerInfo,
    addr: SocketAddrV4,
    via: Via,
    last_seen: Instant,
    last_probe: Instant,
    online: bool,
}

#[derive(Clone)]
struct LocalIf {
    ip: Ipv4Addr,
    net: Ipv4Net,
    broadcast: Option<Ipv4Addr>,
}

struct Inner {
    cfg: Config,
    sock: UdpSocket,
    me: Mutex<PeerInfo>,
    peers: Mutex<HashMap<String, Entry>>,
    settings: Mutex<Settings>,
    /// Why we probed an address; used to label peers that answer.
    origins: Mutex<HashMap<Ipv4Addr, Via>>,
    ifaces: Mutex<Vec<LocalIf>>,
    joined: Mutex<HashSet<Ipv4Addr>>,
    /// Multicast sends switch the outgoing interface; serialize them.
    mcast_send: tokio::sync::Mutex<()>,
    dirty: Notify,
    wake_beacon: Notify,
    wake_scan: Notify,
    wake_manual: Notify,
    scan_gen: AtomicU64,
    relay: Mutex<Option<Relay>>,
}

#[derive(Clone)]
pub struct Discovery(Arc<Inner>);

impl Discovery {
    /// Bind the socket and start all discovery tasks. Must run inside a tokio runtime.
    pub async fn start(
        cfg: Config,
        id: String,
        quic_port: u16,
        settings: Settings,
        on_change: impl Fn(Vec<Peer>) + Send + Sync + 'static,
    ) -> Result<Self> {
        let (std_sock, port) = bind_socket(&cfg, settings.multicast_ttl)?;
        let sock = UdpSocket::from_std(std_sock)?;
        log::info!("discovery listening on UDP {port}");
        let me = PeerInfo {
            id,
            name: settings.display_name.clone(),
            os: std::env::consts::OS.into(),
            disc_port: port,
            quic_port,
            version: env!("CARGO_PKG_VERSION").into(),
            hidden: settings.invisible,
            update: None,
            relay: false,
            color: settings.color.clone(),
            avatar: settings.avatar.clone(),
            presence: if settings.presence == "available" { String::new() } else { settings.presence.clone() },
            status: settings.status_text.clone(),
            activity: String::new(),
        };
        let relay_on = settings.relay;
        let inner = Arc::new(Inner {
            cfg,
            sock,
            me: Mutex::new(me),
            peers: Mutex::default(),
            settings: Mutex::new(settings),
            origins: Mutex::default(),
            ifaces: Mutex::default(),
            joined: Mutex::default(),
            mcast_send: tokio::sync::Mutex::new(()),
            dirty: Notify::new(),
            wake_beacon: Notify::new(),
            wake_scan: Notify::new(),
            wake_manual: Notify::new(),
            scan_gen: AtomicU64::new(0),
            relay: Mutex::new(None),
        });
        inner.refresh_ifaces();
        inner.set_relay(relay_on);

        tokio::spawn(inner.clone().recv_loop());
        tokio::spawn(inner.clone().beacon_loop());
        tokio::spawn(inner.clone().tick_loop());
        tokio::spawn(inner.clone().manual_loop());
        tokio::spawn(inner.clone().scan_loop());
        let i = inner.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = i.dirty.notified() => sleep(Duration::from_millis(250)).await,
                    _ = sleep(UI_REFRESH) => {}
                }
                on_change(i.snapshot());
            }
        });
        Ok(Self(inner))
    }

    pub fn port(&self) -> u16 {
        self.0.me.lock().unwrap().disc_port
    }

    pub fn local_ips(&self) -> Vec<String> {
        self.0.ifaces.lock().unwrap().iter().map(|i| i.ip.to_string()).collect()
    }

    pub fn peers(&self) -> Vec<Peer> {
        self.0.snapshot()
    }

    pub fn peer(&self, id: &str) -> Option<Peer> {
        self.0.peers.lock().unwrap().get(id).map(|e| self.0.view(e, Instant::now()))
    }

    pub fn is_online(&self, id: &str) -> bool {
        self.0.is_online(id)
    }

    /// Announce how we are: `busy`/`away`/"" (available), a status text, and `call`/`share`/"".
    pub fn set_presence(&self, presence: &str, status: &str, activity: &str) {
        let changed = {
            let mut me = self.0.me.lock().unwrap();
            let p = if presence == "available" { "" } else { presence };
            let changed = me.presence != p || me.status != status || me.activity != activity;
            me.presence = p.into();
            me.status = status.into();
            me.activity = activity.into();
            changed
        };
        if changed {
            self.0.wake_beacon.notify_one();
        }
    }

    /// Announce the installer version we can pass on.
    pub fn set_update(&self, version: Option<String>) {
        let changed = {
            let mut me = self.0.me.lock().unwrap();
            std::mem::replace(&mut me.update, version.clone()) != version
        };
        if changed {
            self.0.wake_beacon.notify_one();
        }
    }

    pub fn update_settings(&self, new: Settings) {
        let i = &self.0;
        let old = std::mem::replace(&mut *i.settings.lock().unwrap(), new.clone());
        {
            let mut me = i.me.lock().unwrap();
            me.name = new.display_name.clone();
            me.hidden = new.invisible;
            me.color = new.color.clone();
            me.avatar = new.avatar.clone();
        }
        if old.multicast_ttl != new.multicast_ttl {
            if let Err(e) = i.sock.set_multicast_ttl_v4(new.multicast_ttl) {
                log::warn!("setting multicast TTL failed: {e}");
            }
        }
        if old.scan_ranges != new.scan_ranges {
            i.restart_scan();
        }
        if old.manual_peers != new.manual_peers {
            i.wake_manual.notify_one();
        }
        if old.relay != new.relay {
            i.set_relay(new.relay);
        }
        i.wake_beacon.notify_one();
    }

    /// The relay's numbers, while it is on.
    pub fn relay_stats(&self) -> Option<relay::Stats> {
        self.0.relay.lock().unwrap().as_ref().map(|r| r.stats())
    }

    /// Probe everything again right now.
    pub fn rescan(&self) {
        self.0.restart_scan();
        self.0.wake_manual.notify_one();
        self.0.wake_beacon.notify_one();
    }
}

fn bind_socket(cfg: &Config, ttl: u32) -> Result<(std::net::UdpSocket, u16)> {
    use socket2::{Domain, Protocol, Socket, Type};
    let mut last_err = None;
    for port in cfg.base_port..cfg.base_port + cfg.port_span {
        let s = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
        s.set_broadcast(true)?;
        s.set_multicast_loop_v4(true)?;
        s.set_multicast_ttl_v4(ttl)?;
        s.set_nonblocking(true)?;
        match s.bind(&SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, port).into()) {
            Ok(()) => return Ok((s.into(), port)),
            Err(e) => last_err = Some(e),
        }
    }
    Err(anyhow!(
        "UDP ports {}-{} are all in use ({})",
        cfg.base_port,
        cfg.base_port + cfg.port_span - 1,
        last_err.map(|e| e.to_string()).unwrap_or_default()
    ))
}

/// Split a manual entry into host and optional port, validating both.
pub fn parse_manual(spec: &str) -> Result<(String, Option<u16>)> {
    let s = spec.trim();
    let (host, port) = match s.rsplit_once(':') {
        Some((h, p)) => (h, Some(p.parse::<u16>().map_err(|_| anyhow!("“{p}” is not a port number"))?)),
        None => (s, None),
    };
    if host.is_empty() || host.contains(char::is_whitespace) {
        bail!("enter an IP address or host name");
    }
    if port == Some(0) {
        bail!("port 0 is not allowed");
    }
    Ok((host.to_string(), port))
}

fn resolve_manual(spec: &str, cfg: &Config) -> Vec<SocketAddrV4> {
    let Ok((host, port)) = parse_manual(spec) else { return vec![] };
    let ips: Vec<Ipv4Addr> = match (host.as_str(), 0).to_socket_addrs() {
        Ok(it) => {
            let mut v: Vec<Ipv4Addr> = it
                .filter_map(|a| match a {
                    SocketAddr::V4(a) => Some(*a.ip()),
                    _ => None,
                })
                .collect();
            v.dedup();
            v
        }
        Err(e) => {
            log::debug!("can't resolve {host}: {e}");
            vec![]
        }
    };
    let ports: Vec<u16> = match port {
        Some(p) => vec![p],
        None => (cfg.base_port..cfg.base_port + cfg.port_span).collect(),
    };
    ips.iter().flat_map(|ip| ports.iter().map(|p| SocketAddrV4::new(*ip, *p))).collect()
}

impl Inner {
    fn id(&self) -> String {
        self.me.lock().unwrap().id.clone()
    }

    fn hello(&self, reply: bool) -> Vec<u8> {
        protocol::encode(&Msg::Hello { info: self.me.lock().unwrap().clone(), reply })
    }

    fn ports(&self) -> impl Iterator<Item = u16> {
        self.cfg.base_port..self.cfg.base_port + self.cfg.port_span
    }

    async fn send(&self, pkt: &[u8], to: SocketAddrV4) {
        if let Err(e) = self.sock.send_to(pkt, to).await {
            log::trace!("send to {to} failed: {e}");
        }
    }

    fn set_relay(&self, on: bool) {
        let mut r = self.relay.lock().unwrap();
        if on && r.is_none() {
            *r = Some(Relay::start(self.cfg.relay));
        } else if !on {
            *r = None;
        }
        self.me.lock().unwrap().relay = on;
    }

    /// Whether peers at `a` and `b` need the relay to reach each other: they aren't on
    /// one of our subnets together.
    fn should_relay(&self, a: &Ipv4Addr, b: &Ipv4Addr) -> bool {
        self.cfg.relay_all || !self.ifaces.lock().unwrap().iter().any(|i| i.net.contains(a) && i.net.contains(b))
    }

    fn restart_scan(&self) {
        self.scan_gen.fetch_add(1, Ordering::SeqCst);
        self.wake_scan.notify_one();
    }

    fn note_origin(&self, ip: Ipv4Addr, via: Via, overwrite: bool) {
        let mut o = self.origins.lock().unwrap();
        if o.len() >= MAX_ORIGINS {
            o.clear();
        }
        if overwrite {
            o.insert(ip, via);
        } else {
            o.entry(ip).or_insert(via);
        }
    }

    fn is_own_ip(&self, ip: Ipv4Addr) -> bool {
        ip.is_loopback() || self.ifaces.lock().unwrap().iter().any(|i| i.ip == ip)
    }

    fn refresh_ifaces(&self) {
        let list: Vec<LocalIf> = if_addrs::get_if_addrs()
            .unwrap_or_default()
            .into_iter()
            .filter(|i| !i.is_loopback())
            .filter_map(|i| match i.addr {
                if_addrs::IfAddr::V4(v4) => Some(LocalIf {
                    ip: v4.ip,
                    net: Ipv4Net::new(v4.ip, v4.prefixlen).ok()?.trunc(),
                    broadcast: v4.broadcast,
                }),
                _ => None,
            })
            .collect();
        let mut joined = self.joined.lock().unwrap();
        joined.retain(|ip| list.iter().any(|i| i.ip == *ip));
        for i in &list {
            if joined.contains(&i.ip) {
                continue;
            }
            match self.sock.join_multicast_v4(GROUP, i.ip) {
                Ok(()) => {
                    joined.insert(i.ip);
                }
                Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
                    joined.insert(i.ip);
                }
                Err(e) => log::debug!("joining multicast on {} failed: {e}", i.ip),
            }
        }
        *self.ifaces.lock().unwrap() = list;
    }

    fn snapshot(&self) -> Vec<Peer> {
        let now = Instant::now();
        let mut v: Vec<Peer> = self
            .peers
            .lock()
            .unwrap()
            .values()
            .map(|e| self.view(e, now))
            .collect();
        v.sort_by(|a, b| b.online.cmp(&a.online).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
        v
    }

    fn view(&self, e: &Entry, now: Instant) -> Peer {
        Peer {
            id: e.info.id.clone(),
            name: e.info.name.clone(),
            os: e.info.os.clone(),
            ip: e.addr.ip().to_string(),
            addr: e.addr.to_string(),
            quic_port: e.info.quic_port,
            online: e.online,
            hidden: e.info.hidden,
            update: e.info.update.clone(),
            version: e.info.version.clone(),
            via: e.via,
            last_seen_secs: (now - e.last_seen).as_secs(),
            color: e.info.color.clone(),
            avatar: e.info.avatar.clone(),
            presence: e.info.presence.clone(),
            status: e.info.status.clone(),
            activity: e.info.activity.clone(),
        }
    }

    fn classify(&self, ip: &Ipv4Addr) -> Via {
        if ip.is_loopback() || self.ifaces.lock().unwrap().iter().any(|i| i.net.contains(ip)) {
            return Via::Lan;
        }
        self.origins.lock().unwrap().get(ip).copied().unwrap_or(Via::Direct)
    }

    /// Returns (is_new, changed).
    fn upsert(&self, info: PeerInfo, addr: SocketAddrV4) -> (bool, bool) {
        let now = Instant::now();
        let classified = self.classify(addr.ip());
        let mut peers = self.peers.lock().unwrap();
        // A relay PC's IP on another port is a peer it relays for us.
        let relayed = peers.values().any(|e| e.info.relay && e.info.id != info.id && e.addr.ip() == addr.ip() && e.addr != addr);
        let via = if relayed { Via::Relay } else { classified };
        if let Some(e) = peers.get_mut(&info.id) {
            // Same-network neighbours also hear each other directly: that path wins.
            if relayed && e.via != Via::Relay && e.online && now - e.last_seen < DIRECT_PREFERRED {
                return (false, false);
            }
            let mut changed = !e.online || e.info != info;
            // A copy on this machine is heard both via loopback and the LAN;
            // keep showing the LAN address.
            let keep_old = addr.ip().is_loopback() && !e.addr.ip().is_loopback();
            if !keep_old && e.addr != addr {
                e.addr = addr;
                if relayed || e.via == Via::Relay {
                    e.via = via;
                }
                changed = true;
            }
            e.info = info;
            e.online = true;
            e.last_seen = now;
            (false, changed)
        } else if peers.len() < MAX_PEERS {
            log::info!("found {} ({}) at {addr} via {via:?}", info.name, info.id);
            peers.insert(info.id.clone(), Entry { info, addr, via, last_seen: now, last_probe: now, online: true });
            (true, true)
        } else {
            (false, false)
        }
    }

    fn is_online(&self, id: &str) -> bool {
        self.peers.lock().unwrap().get(id).is_some_and(|e| e.online)
    }

    async fn recv_loop(self: Arc<Self>) {
        let mut buf = vec![0u8; protocol::MAX_PACKET];
        loop {
            match self.sock.recv_from(&mut buf).await {
                Ok((n, SocketAddr::V4(src))) => {
                    if let Some(msg) = protocol::decode(&buf[..n]) {
                        self.handle(msg, src).await;
                    }
                }
                Ok(_) => {}
                // Windows reports ICMP "port unreachable" from earlier probes as recv errors.
                Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => {}
                Err(e) => {
                    log::debug!("recv failed: {e}");
                    sleep(Duration::from_millis(20)).await;
                }
            }
        }
    }

    async fn handle(&self, msg: Msg, src: SocketAddrV4) {
        let my_id = self.id();
        match msg {
            Msg::Hello { info, reply } => {
                if info.id == my_id {
                    return;
                }
                let Some(info) = info.sanitize() else { return };
                let addr = SocketAddrV4::new(*src.ip(), info.disc_port);
                if let Some(r) = self.relay.lock().unwrap().as_ref() {
                    r.register(&info.id, addr, info.quic_port);
                }
                let (is_new, changed) = self.upsert(info, addr);
                if reply {
                    self.send(&self.hello(false), src).await;
                }
                if is_new {
                    self.send(&protocol::encode(&Msg::PeersReq { from: my_id }), addr).await;
                }
                if changed {
                    self.dirty.notify_one();
                }
            }
            Msg::PeersReq { from } => {
                // Only answer peers we know, so we can't be used to flood others.
                if !self.is_online(&from) {
                    return;
                }
                // As a relay: peers the asker can't reach go through our relay ports.
                let relay_ports = self.relay.lock().unwrap().as_ref().map(|r| r.disc_ports()).unwrap_or_default();
                let seen_as = if relay_ports.contains_key(&from) { relay::local_ip_toward(*src.ip()) } else { None };
                let list: Vec<GossipPeer> = self
                    .peers
                    .lock()
                    .unwrap()
                    .values()
                    .filter(|e| e.online && e.info.id != from)
                    .filter(|e| src.ip().is_loopback() || !e.addr.ip().is_loopback())
                    .map(|e| {
                        let relayed = match (seen_as, relay_ports.get(&e.info.id)) {
                            (Some(ip), Some(&port)) if self.should_relay(src.ip(), e.addr.ip()) => {
                                Some(SocketAddrV4::new(ip, port))
                            }
                            _ => None,
                        };
                        GossipPeer { id: e.info.id.clone(), addr: relayed.unwrap_or(e.addr) }
                    })
                    .collect();
                for chunk in list.chunks(GOSSIP_CHUNK) {
                    let pkt = protocol::encode(&Msg::Peers { from: my_id.clone(), peers: chunk.to_vec() });
                    self.send(&pkt, src).await;
                }
            }
            Msg::Peers { from, peers } => {
                if !self.is_online(&from) {
                    return;
                }
                let hello = self.hello(true);
                for gp in peers.into_iter().take(GOSSIP_CHUNK) {
                    // Known and online: nothing to learn. Known but offline: this may be a
                    // new way to reach it (e.g. through a relay).
                    if gp.id == my_id || !protocol::valid_id(&gp.id) || self.is_online(&gp.id) {
                        continue;
                    }
                    if gp.addr.ip().is_loopback() && !src.ip().is_loopback() {
                        continue;
                    }
                    self.note_origin(*gp.addr.ip(), Via::Gossip, false);
                    self.send(&hello, gp.addr).await;
                }
            }
        }
    }

    async fn beacon_loop(self: Arc<Self>) {
        loop {
            self.refresh_ifaces();
            if self.cfg.beacons {
                self.send_beacons().await;
            }
            tokio::select! {
                _ = sleep(BEACON_EVERY) => {}
                _ = self.wake_beacon.notified() => {}
            }
        }
    }

    async fn send_beacons(&self) {
        let pkt = self.hello(false);
        let ifaces = self.ifaces.lock().unwrap().clone();
        let my_port = self.me.lock().unwrap().disc_port;
        {
            let _g = self.mcast_send.lock().await;
            for i in &ifaces {
                if let Err(e) = socket2::SockRef::from(&self.sock).set_multicast_if_v4(&i.ip) {
                    log::debug!("multicast on {} unavailable: {e}", i.ip);
                    continue;
                }
                for p in self.ports() {
                    self.send(&pkt, SocketAddrV4::new(GROUP, p)).await;
                    if let Some(b) = i.broadcast {
                        self.send(&pkt, SocketAddrV4::new(b, p)).await;
                    }
                }
            }
        }
        // Other copies on this machine, even with no network at all.
        for p in self.ports().filter(|p| *p != my_port) {
            self.send(&pkt, SocketAddrV4::new(Ipv4Addr::LOCALHOST, p)).await;
        }
    }

    async fn tick_loop(self: Arc<Self>) {
        let mut last_gossip = Instant::now();
        loop {
            sleep(TICK).await;
            let now = Instant::now();
            let gossip = now - last_gossip >= self.cfg.gossip_every;
            if gossip {
                last_gossip = now;
            }
            let mut probe = Vec::new();
            let mut ask = Vec::new();
            let mut changed = false;
            {
                let mut peers = self.peers.lock().unwrap();
                let before = peers.len();
                peers.retain(|_, e| now - e.last_seen < FORGET_AFTER);
                changed |= peers.len() != before;
                for e in peers.values_mut() {
                    let age = now - e.last_seen;
                    if e.online && age > OFFLINE_AFTER {
                        log::info!("{} went offline", e.info.name);
                        e.online = false;
                        changed = true;
                    }
                    let every = if e.online { KEEPALIVE_EVERY } else { OFFLINE_PROBE_EVERY };
                    if age > STALE_AFTER && now - e.last_probe > every {
                        e.last_probe = now;
                        probe.push(e.addr);
                    }
                    if gossip && e.online {
                        ask.push(e.addr);
                    }
                }
            }
            if changed {
                self.dirty.notify_one();
            }
            let hello = self.hello(true);
            for a in probe {
                self.send(&hello, a).await;
            }
            let req = protocol::encode(&Msg::PeersReq { from: self.id() });
            for a in ask {
                self.send(&req, a).await;
            }
        }
    }

    async fn manual_loop(self: Arc<Self>) {
        loop {
            let specs = self.settings.lock().unwrap().manual_peers.clone();
            let hello = self.hello(true);
            for spec in specs {
                let cfg = self.cfg.clone();
                let addrs = tokio::task::spawn_blocking(move || resolve_manual(&spec, &cfg))
                    .await
                    .unwrap_or_default();
                for a in addrs {
                    self.note_origin(*a.ip(), Via::Manual, true);
                    self.send(&hello, a).await;
                }
            }
            tokio::select! {
                _ = sleep(MANUAL_EVERY) => {}
                _ = self.wake_manual.notified() => {}
            }
        }
    }

    async fn scan_loop(self: Arc<Self>) {
        loop {
            let generation = self.scan_gen.load(Ordering::SeqCst);
            let specs = self.settings.lock().unwrap().scan_ranges.clone();
            let hello = self.hello(true);
            let mut sent = 0usize;
            'scan: for spec in specs {
                let Ok(ips) = ranges::expand(&spec) else { continue };
                log::info!("scanning {spec} ({} addresses)", ips.len());
                for ip in ips {
                    if self.is_own_ip(ip) {
                        continue;
                    }
                    self.note_origin(ip, Via::Scan, false);
                    self.send(&hello, SocketAddrV4::new(ip, self.cfg.base_port)).await;
                    sent += 1;
                    if sent % SCAN_BATCH == 0 {
                        sleep(SCAN_BATCH_PAUSE).await;
                        if self.scan_gen.load(Ordering::SeqCst) != generation {
                            break 'scan;
                        }
                    }
                }
            }
            tokio::select! {
                _ = sleep(RESCAN_EVERY) => {}
                _ = self.wake_scan.notified() => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(base: u16, beacons: bool) -> Config {
        Config { base_port: base, port_span: 4, beacons, gossip_every: Duration::from_secs(1), ..Config::default() }
    }

    fn settings(name: &str, manual: &[&str]) -> Settings {
        Settings {
            display_name: name.into(),
            manual_peers: manual.iter().map(|s| s.to_string()).collect(),
            ..Settings::default()
        }
    }

    async fn start(c: Config, id: &str, s: Settings) -> Discovery {
        Discovery::start(c, id.into(), 0, s, |_| {}).await.unwrap()
    }

    async fn wait_for(d: &Discovery, id: &str) -> Peer {
        for _ in 0..80 {
            if let Some(p) = d.peers().into_iter().find(|p| p.id == id && p.online) {
                return p;
            }
            sleep(Duration::from_millis(100)).await;
        }
        panic!("peer {id} not found; have {:?}", d.peers());
    }

    #[test]
    fn manual_parsing() {
        assert_eq!(parse_manual("10.0.0.5").unwrap(), ("10.0.0.5".into(), None));
        assert_eq!(parse_manual(" pc.local:45455 ").unwrap(), ("pc.local".into(), Some(45455)));
        assert!(parse_manual("pc:99999").is_err());
        assert!(parse_manual("pc:0").is_err());
        assert!(parse_manual("my pc").is_err());
        assert!(parse_manual("").is_err());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn two_copies_find_each_other_and_see_renames() {
        let a = start(cfg(46454, true), "aaaaaaaaaaaaaaaa", settings("Alpha", &[])).await;
        let b = start(cfg(46454, true), "bbbbbbbbbbbbbbbb", settings("Beta", &[])).await;
        assert_ne!(a.port(), b.port());
        assert_eq!(wait_for(&a, "bbbbbbbbbbbbbbbb").await.name, "Beta");
        assert_eq!(wait_for(&b, "aaaaaaaaaaaaaaaa").await.name, "Alpha");

        a.update_settings(settings("Alpha 2", &[]));
        for _ in 0..80 {
            if b.peers().iter().any(|p| p.name == "Alpha 2") {
                return;
            }
            sleep(Duration::from_millis(100)).await;
        }
        panic!("rename not seen");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn gossip_introduces_peers() {
        // No beacons: A and C only know B (manually), and must learn of each other via B.
        let b = start(cfg(47454, false), "bbbbbbbbbbbbbbbb", settings("B", &[])).await;
        let hub = format!("127.0.0.1:{}", b.port());
        let a = start(cfg(47454, false), "aaaaaaaaaaaaaaaa", settings("A", &[&hub])).await;
        let c = start(cfg(47454, false), "cccccccccccccccc", settings("C", &[&hub])).await;
        wait_for(&a, "cccccccccccccccc").await;
        wait_for(&c, "aaaaaaaaaaaaaaaa").await;
    }
}
