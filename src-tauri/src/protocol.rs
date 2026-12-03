//! Discovery wire format: `HZP1` magic followed by a JSON message.

use serde::{Deserialize, Serialize};
use std::net::SocketAddrV4;

pub const MAGIC: &[u8; 4] = b"HZP1";
pub const MAX_PACKET: usize = 2048;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct PeerInfo {
    pub id: String,
    pub name: String,
    pub os: String,
    pub disc_port: u16,
    /// QUIC port for connections; 0 = none.
    #[serde(default)]
    pub quic_port: u16,
    pub version: String,
    /// Invisible mode: reachable, but shown as offline.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hidden: bool,
    /// The version of the (signed) Windows installer this computer can pass on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update: Option<String>,
    /// Relays between networks (see `relay.rs`): peers at its IP on other ports are relayed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub relay: bool,
    /// Profile color `#rrggbb`; empty = derived from the id by the UI.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub color: String,
    /// Profile picture key (see `profile.rs`); empty = initials.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub avatar: String,
    /// `busy` or `away`; empty = available.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub presence: String,
    /// Their status text, like "At lunch".
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub status: String,
    /// `call` or `share` while in a call or presenting.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub activity: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct GossipPeer {
    pub id: String,
    pub addr: SocketAddrV4,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum Msg {
    /// "I'm here." `reply` asks the receiver to answer with its own Hello.
    Hello { info: PeerInfo, reply: bool },
    /// Ask a known peer for the peers it knows.
    PeersReq { from: String },
    /// Answer to PeersReq, sent in small chunks.
    Peers { from: String, peers: Vec<GossipPeer> },
}

pub fn encode(msg: &Msg) -> Vec<u8> {
    let mut out = MAGIC.to_vec();
    serde_json::to_writer(&mut out, msg).expect("serializing to a Vec can't fail");
    out
}

pub fn decode(buf: &[u8]) -> Option<Msg> {
    let body = buf.strip_prefix(MAGIC)?;
    serde_json::from_slice(body).ok()
}

pub fn valid_id(id: &str) -> bool {
    id.len() == 16 && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub fn clean(s: &str, max: usize) -> String {
    s.chars()
        .filter(|c| !c.is_control())
        .take(max)
        .collect::<String>()
        .trim()
        .to_string()
}

impl PeerInfo {
    /// Make untrusted input safe to store and show. `None` if unusable.
    pub fn sanitize(mut self) -> Option<Self> {
        if !valid_id(&self.id) || self.disc_port == 0 {
            return None;
        }
        self.name = clean(&self.name, 64);
        if self.name.is_empty() {
            self.name = "Unknown".into();
        }
        self.os = clean(&self.os, 16);
        self.version = clean(&self.version, 16);
        if !crate::profile::valid_color(&self.color) {
            self.color.clear();
        }
        if !crate::profile::valid_avatar(&self.avatar) {
            self.avatar.clear();
        }
        if !matches!(self.presence.as_str(), "busy" | "away") {
            self.presence.clear();
        }
        self.status = clean(&self.status, 80);
        if !matches!(self.activity.as_str(), "call" | "share") {
            self.activity.clear();
        }
        Some(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info() -> PeerInfo {
        PeerInfo {
            id: "0123456789abcdef".into(),
            name: "desk".into(),
            os: "linux".into(),
            disc_port: 45454,
            quic_port: 45460,
            version: "0.1.0".into(),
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

    #[test]
    fn roundtrip() {
        let msgs = [
            Msg::Hello { info: info(), reply: true },
            Msg::PeersReq { from: "0123456789abcdef".into() },
            Msg::Peers {
                from: "0123456789abcdef".into(),
                peers: vec![GossipPeer { id: "fedcba9876543210".into(), addr: "10.0.2.5:45454".parse().unwrap() }],
            },
        ];
        for m in msgs {
            assert_eq!(decode(&encode(&m)), Some(m));
        }
    }

    #[test]
    fn gossip_chunk_fits_one_packet() {
        let peers = (0..16)
            .map(|_| GossipPeer { id: "fedcba9876543210".into(), addr: "255.255.255.255:65535".parse().unwrap() })
            .collect();
        let pkt = encode(&Msg::Peers { from: "0123456789abcdef".into(), peers });
        assert!(pkt.len() < 1200, "{}", pkt.len());
    }

    #[test]
    fn rejects_junk() {
        assert_eq!(decode(b"nope"), None);
        assert_eq!(decode(b"HZP1{not json"), None);
        assert_eq!(decode(b"XXXX{\"t\":\"peers_req\",\"from\":\"a\"}"), None);
    }

    #[test]
    fn sanitize() {
        let mut i = info();
        i.name = "  evil\u{0007}name\n ".into();
        assert_eq!(i.clone().sanitize().unwrap().name, "evilname");
        i.name = "x".repeat(500);
        assert_eq!(i.clone().sanitize().unwrap().name.len(), 64);
        i.id = "not-hex-at-all!!".into();
        assert!(i.sanitize().is_none());
    }
}
