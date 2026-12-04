//! Wires identity, discovery, transport and chat together.

use crate::chat::{Chat, OnMessage};
use crate::discovery::{self, Discovery, Via};
use crate::capture::ScreenSource;
use crate::devices::AudioBackend;
use crate::screen::{Screen, ShareView};
use crate::files::Files;
use crate::group::{GroupView, Groups};
use crate::update::{UpdateView, Updates};
use crate::voice::{CallEvents, CallView, CallsView, Devices, GroupCallView, Voice};
use crate::identity::Identity;
use crate::profile::Profiles;
use crate::settings::Settings;
use crate::store::{now_ms, CallLogEntry, GroupMessage, Message, Store, Transfer};
use crate::tls;
use crate::transport::{self, DatagramHandler, Request, StreamHandler, Transport};
use anyhow::Result;
use serde::Serialize;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Clone, Debug)]
pub struct Config {
    pub discovery: discovery::Config,
    pub quic_base_port: u16,
    pub quic_port_span: u16,
    /// Where update installers are kept.
    pub update_dir: PathBuf,
    /// Where profile pictures are cached.
    pub avatar_dir: PathBuf,
    /// The release signing key, and the version we are (tests use their own).
    pub release_key: String,
    pub version: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            discovery: discovery::Config::default(),
            quic_base_port: transport::QUIC_BASE_PORT,
            quic_port_span: transport::QUIC_PORT_SPAN,
            update_dir: std::env::temp_dir().join("peeps-updates"),
            avatar_dir: std::env::temp_dir().join("peeps-avatars"),
            release_key: crate::update::RELEASE_KEY.to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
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
    /// Newest message, file or call received from them (0 = none): chats sort by it.
    pub last_in: i64,
    /// The version they run, while online (None when offline or invisible).
    pub version: Option<String>,
    /// Profile color and picture key (empty = default).
    pub color: String,
    pub avatar: String,
    /// `busy`/`away`/"" (available), status text, and `call`/`share`/"" (only while shown online).
    pub presence: String,
    pub status: String,
    pub activity: String,
}

#[derive(Clone)]
pub struct Node {
    pub disc: Discovery,
    pub transport: Transport,
    pub chat: Chat,
    pub files: Files,
    pub voice: Voice,
    pub screen: Screen,
    pub groups: Groups,
    pub updates: Updates,
    pub store: Arc<Store>,
    pub profiles: Profiles,
}

/// Platform media: sound devices and screen capture.
pub struct Media {
    pub audio: Arc<dyn AudioBackend>,
    pub screen: Arc<dyn ScreenSource>,
    /// The PC's sound, shared with a screen (and played when watching one).
    pub sound: Arc<dyn crate::sound::SoundBackend>,
    /// Injects input from someone allowed to control a shared screen.
    pub control: Arc<dyn crate::control::InputBackend>,
}

/// Callbacks into the UI.
pub struct Events {
    pub on_peers: Box<dyn Fn(Vec<PeerView>) + Send + Sync>,
    pub on_message: Box<dyn Fn(&Message) + Send + Sync>,
    pub on_transfer: Box<dyn Fn(&Transfer) + Send + Sync>,
    /// Each call that changed, including ones that just ended.
    pub on_call: Box<dyn Fn(&CallView) + Send + Sync>,
    /// All my calls (active, held, waiting) after any change.
    pub on_calls: Box<dyn Fn(&CallsView) + Send + Sync>,
    pub on_call_log: Box<dyn Fn(&CallLogEntry) + Send + Sync>,
    /// An update installer arrived (or was loaded).
    pub on_update: Box<dyn Fn(&UpdateView) + Send + Sync>,
    pub on_group_calls: Box<dyn Fn(&[GroupCallView]) + Send + Sync>,
    pub on_share: Box<dyn Fn(&ShareView) + Send + Sync>,
    /// A recording of our share was saved (or failed).
    pub on_recording: Box<dyn Fn(&crate::screen::RecordingView) + Send + Sync>,
    pub on_group: Box<dyn Fn(&GroupView) + Send + Sync>,
    pub on_group_message: Box<dyn Fn(&GroupMessage) + Send + Sync>,
    /// They saw my messages up to this time (1:1).
    pub on_chat_read: Box<dyn Fn(&str, i64) + Send + Sync>,
    /// Someone is typing to me (group id when in a group).
    pub on_typing: Box<dyn Fn(&str, Option<&str>) + Send + Sync>,
    /// Someone peeped me (a nudge).
    pub on_peep: Box<dyn Fn(&str) + Send + Sync>,
}

pub fn peer_views(found: Vec<discovery::Peer>, store: &Store) -> Vec<PeerView> {
    let known: HashMap<String, _> = store.known_peers().unwrap_or_default().into_iter().map(|k| (k.id.clone(), k)).collect();
    let unread = store.unread_counts().unwrap_or_default();
    let last_in = store.last_incoming().unwrap_or_default();
    let now = now_ms();
    let mut out: Vec<PeerView> = found
        .into_iter()
        .map(|p| {
            let k = known.get(&p.id);
            PeerView {
                unread: unread.get(&p.id).copied().unwrap_or(0),
                last_in: last_in.get(&p.id).copied().unwrap_or(0),
                known: k.is_some(),
                verified: k.is_some_and(|k| k.verified),
                fingerprint: k.map(|k| k.fingerprint.clone()),
                via: Some(p.via),
                id: p.id,
                name: p.name,
                os: p.os,
                addr: p.addr,
                ip: p.ip,
                // Invisible peers stay reachable but look offline (last seen: when we
                // last connected, not their beacons).
                online: p.online && !p.hidden,
                version: (p.online && !p.hidden).then_some(p.version),
                color: p.color,
                avatar: p.avatar,
                presence: if p.online && !p.hidden { p.presence } else { String::new() },
                status: if p.online && !p.hidden { p.status } else { String::new() },
                activity: if p.online && !p.hidden { p.activity } else { String::new() },
                last_seen_secs: match k {
                    Some(k) if p.hidden => ((now - k.last_seen).max(0) / 1000) as u64,
                    _ => p.last_seen_secs,
                },
            }
        })
        .collect();
    for (id, k) in known {
        if out.iter().any(|p| p.id == id) {
            continue;
        }
        out.push(PeerView {
            unread: unread.get(&id).copied().unwrap_or(0),
            last_in: last_in.get(&id).copied().unwrap_or(0),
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
            version: None,
            color: k.color,
            avatar: k.avatar,
            presence: String::new(),
            status: String::new(),
            activity: String::new(),
        });
    }
    out.sort_by(|a, b| b.last_in.cmp(&a.last_in).then(b.online.cmp(&a.online)).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    out
}

impl Node {
    /// Start everything. Must run inside a tokio runtime.
    pub async fn start(
        cfg: Config,
        identity: &Identity,
        store: Arc<Store>,
        settings: Settings,
        download_dir: PathBuf,
        media: Media,
        events: Events,
    ) -> Result<Self> {
        let Events {
            on_peers,
            on_message,
            on_transfer,
            on_call,
            on_calls,
            on_call_log,
            on_update,
            on_group_calls,
            on_share,
            on_recording,
            on_group,
            on_group_message,
            on_chat_read,
            on_typing,
            on_peep,
        } = events;
        let on_call_log: crate::chat::OnCallLog = Arc::from(on_call_log);
        let Media { audio, screen: screen_source, sound, control } = media;
        let speaker = settings.output_device.clone();
        let devices = Devices {
            input: settings.input_device.clone(),
            output: settings.output_device.clone(),
            processing: settings.voice_processing,
        };
        let creds = tls::Credentials::new(&identity.key)?;
        let transport = Transport::bind(cfg.quic_base_port, cfg.quic_port_span, identity.id.clone(), creds, store.clone())?;
        let s = store.clone();
        let disc = Discovery::start(cfg.discovery, identity.id.clone(), transport.port(), settings, move |peers| {
            // Remember how known peers look, so they keep it while offline.
            for p in peers.iter().filter(|p| p.online) {
                let _ = s.update_looks(&p.id, &p.name, &p.color, &p.avatar);
            }
            on_peers(peer_views(peers, &s))
        })
        .await?;
        let on_message: OnMessage = Arc::from(on_message);
        let on_group_message: crate::chat::OnGroupMessage = Arc::from(on_group_message);
        let chat = Chat::new(
            store.clone(),
            transport.clone(),
            disc.clone(),
            identity.id.clone(),
            crate::chat::ChatEvents {
                on_message,
                on_group_message: on_group_message.clone(),
                on_read: Arc::from(on_chat_read),
                on_typing: Arc::from(on_typing),
                on_call_log: on_call_log.clone(),
                on_peep: Arc::from(on_peep),
            },
        );
        let files = Files::new(store.clone(), transport.clone(), disc.clone(), identity.id.clone(), download_dir, Arc::from(on_transfer));
        let voice = Voice::new(
            transport.clone(),
            store.clone(),
            disc.clone(),
            identity.id.clone(),
            audio,
            devices,
            CallEvents {
                on_call: Arc::from(on_call),
                on_calls: Arc::from(on_calls),
                on_group_calls: Arc::from(on_group_calls),
                on_call_log,
            },
        );
        let screen = Screen::new(
            transport.clone(),
            store.clone(),
            disc.clone(),
            identity.id.clone(),
            screen_source,
            sound,
            control,
            speaker,
            Arc::from(on_share),
            voice.mic_tap(),
            Arc::from(on_recording),
        );
        let groups = Groups::new(
            store.clone(),
            transport.clone(),
            disc.clone(),
            identity.id.clone(),
            identity.key.clone(),
            Arc::from(on_group),
            Arc::from(on_group_message),
        );
        let profiles = Profiles::new(cfg.avatar_dir.clone(), transport.clone());
        let (c, f, v, sc, g, pr) = (chat.clone(), files.clone(), voice.clone(), screen.clone(), groups.clone(), profiles.clone());
        let sc2 = screen.clone();
        let screen_stream: StreamHandler = Arc::new(move |from, send, recv| Box::pin(sc2.clone().serve(from, send, recv)));
        let sc4 = screen.clone();
        let control_stream: StreamHandler = Arc::new(move |from, send, recv| Box::pin(sc4.clone().serve_control(from, send, recv)));
        let (v2, sc3) = (voice.clone(), screen.clone());
        let datagrams: DatagramHandler = Arc::new(move |from, d| match d.first() {
            Some(&crate::screen::DGRAM_SOUND) => sc3.on_sound(from, &d),
            _ => v2.on_datagram(from, d),
        });
        let updates = Updates::new(cfg.update_dir.clone(), cfg.release_key.clone(), cfg.version.clone(), transport.clone(), disc.clone(), Arc::from(on_update));
        let u2 = updates.clone();
        let update_stream: StreamHandler = Arc::new(move |from, send, recv| Box::pin(u2.clone().serve(from, send, recv)));
        let f2 = files.clone();
        let file_stream: StreamHandler = Arc::new(move |from, send, recv| Box::pin(f2.clone().serve(from, send, recv)));
        transport.start(
            disc.clone(),
            Arc::new(move |from, req| match req {
                Request::Chat { id, ts, text, reply_to } => c.receive(&from, id, ts, text, reply_to),
                Request::ChatEvent { group_id, ev } => c.on_event(&from, group_id, ev),
                Request::Typing { group_id } => c.on_typing(&from, group_id),
                Request::Peep => c.on_peep(&from),
                Request::FileOffer { id, name, size, group_id } => f.receive_offer(&from, id, name, size, group_id),
                Request::FileCancel { id, declined } => f.receive_cancel(&from, &id, declined),
                Request::CallInvite { id } => v.on_invite(&from, id),
                Request::CallAnswer { id, accept } => v.on_answer(&from, id, accept),
                Request::CallEnd { id } => v.on_end(&from, &id),
                Request::CallJoin { id, group_id } => v.on_join(&from, id, group_id),
                Request::CallLeave { id } => v.on_leave(&from, &id),
                Request::CallHold { id, held } => v.on_hold(&from, &id, held),
                Request::CallRing { id, group_id } => v.on_ring(&from, id, group_id),
                Request::ScreenOffer { id, group_id, control, recording } => sc.on_offer(&from, id, group_id, control, recording),
                Request::ScreenStop { id } => sc.on_stop(&from, &id),
                Request::ScreenRecording { id, on } => sc.on_recording(&from, &id, on),
                Request::ScreenPing { id } => sc.on_ping(&from, &id),
                Request::ControlRequest { id } => sc.on_control_request(&from, &id),
                Request::ControlOffer { id } => sc.on_control_offer(&from, &id),
                Request::ControlAnswer { id, accept } => sc.on_control_answer(&from, &id, accept),
                Request::ControlEnd { id } => sc.on_control_end(&from, &id),
                Request::GroupUpdate { group } => g.on_update(&from, group),
                Request::GroupChat { group_id, id, ts, text } => g.on_chat(&from, group_id, id, ts, text),
                Request::GroupMessages { group_id, msgs } => g.on_messages(&from, group_id, msgs),
                Request::GroupHave { group_id, since, digest } => g.on_have(&from, group_id, since, digest),
                Request::GetAvatar { key } => pr.serve(&key),
            }),
            HashMap::from([
                (transport::KIND_FILE, file_stream),
                (transport::KIND_SCREEN, screen_stream),
                (transport::KIND_UPDATE, update_stream),
                (transport::KIND_CONTROL, control_stream),
            ]),
            datagrams,
        );
        chat.start();
        files.start();
        voice.start();
        screen.start();
        groups.start();
        updates.start();
        Ok(Self { disc, transport, chat, files, voice, screen, groups, updates, store, profiles })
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
    use crate::video::{ShareMode, BITRATE_AUTO};

    /// Room for up to 8 copies (discovery and connection ranges must not overlap).
    fn cfg8(disc_base: u16, quic_base: u16) -> Config {
        let mut c = cfg(disc_base, quic_base);
        c.discovery.port_span = 8;
        c.quic_port_span = 8;
        c
    }

    /// Test ports stay below 49152: Windows reserves random blocks of the dynamic range above it.
    fn cfg(disc_base: u16, quic_base: u16) -> Config {
        Config {
            discovery: discovery::Config {
                base_port: disc_base,
                port_span: 4,
                beacons: true,
                gossip_every: Duration::from_secs(60),
                ..discovery::Config::default()
            },
            quic_base_port: quic_base,
            quic_port_span: 4,
            ..Config::default()
        }
    }

    fn ident(seed: u8) -> Identity {
        let dir = std::env::temp_dir().join(format!("peeps-node-{}-{seed}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let id = Identity::load_or_create(&dir).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        id
    }

    struct TestNode {
        node: Node,
        inbox: Arc<Mutex<Vec<Message>>>,
        transfers: Arc<Mutex<Vec<Transfer>>>,
        calls: Arc<Mutex<Vec<CallView>>>,
        logs: Arc<Mutex<Vec<CallLogEntry>>>,
        shares: Arc<Mutex<Vec<ShareView>>>,
        recordings: Arc<Mutex<Vec<crate::screen::RecordingView>>>,
        group_views: Arc<Mutex<Vec<GroupView>>>,
        group_msgs: Arc<Mutex<Vec<GroupMessage>>>,
        played: Arc<Mutex<Vec<f32>>>,
        /// Loudness (left, right) of each 20 ms of a watched share's sound that was played.
        sound_played: Arc<Mutex<Vec<(f32, f32)>>>,
        /// Input injected by someone controlling our shared screen.
        input: crate::control::FakeInput,
        downloads: PathBuf,
    }

    impl TestNode {
        fn last_transfer(&self) -> Option<Transfer> {
            self.transfers.lock().unwrap().last().cloned()
        }

        fn last_share(&self) -> Option<ShareView> {
            self.shares.lock().unwrap().last().cloned()
        }

        fn last_call(&self) -> Option<CallView> {
            self.calls.lock().unwrap().last().cloned()
        }

        fn call_status(&self, s: crate::voice::Status) -> bool {
            self.last_call().is_some_and(|c| c.status == s)
        }
    }

    /// Fake sound devices: the "microphone" plays a tone, the "speaker" records.
    struct FakeAudio {
        played: Arc<Mutex<Vec<f32>>>,
        /// false: a computer without a microphone (listen only).
        mic: bool,
    }

    struct FakeGuard(Arc<std::sync::atomic::AtomicBool>);
    impl Drop for FakeGuard {
        fn drop(&mut self) {
            self.0.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }

    impl crate::devices::AudioBackend for FakeAudio {
        fn start(&self, engine: Arc<crate::audio::Engine>, _: &str, _: &str) -> Result<Box<dyn Send>> {
            use crate::audio::{FRAME_10MS, RATE};
            let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let (s2, played, mic_on) = (stop.clone(), self.played.clone(), self.mic);
            if !mic_on {
                engine.set_no_mic();
            }
            std::thread::spawn(move || {
                let mut n = 0usize;
                let mut out = vec![0f32; FRAME_10MS];
                while !s2.load(std::sync::atomic::Ordering::SeqCst) {
                    let mic: Vec<f32> = (n..n + FRAME_10MS)
                        .map(|i| (i as f32 / RATE as f32 * 440.0 * std::f32::consts::TAU).sin() * 0.3)
                        .collect();
                    n += FRAME_10MS;
                    if mic_on {
                        engine.capture(&mic);
                    }
                    engine.playout(&mut out);
                    played.lock().unwrap().extend_from_slice(&out);
                    std::thread::sleep(Duration::from_millis(10));
                }
            });
            Ok(Box::new(FakeGuard(stop)))
        }
    }

    async fn start(c: Config, id: &Identity, name: &str) -> TestNode {
        start_with(c, id, name, true, false).await
    }

    async fn start_with(c: Config, id: &Identity, name: &str, mic: bool, invisible: bool) -> TestNode {
        let settings = Settings { display_name: name.into(), voice_processing: false, invisible, ..Settings::default() };
        start_settings(c, id, settings, mic).await
    }

    async fn start_settings(c: Config, id: &Identity, settings: Settings, mic: bool) -> TestNode {
        start_media(c, id, settings, mic, Arc::new(crate::capture::FakeSource)).await
    }

    async fn start_media(c: Config, id: &Identity, settings: Settings, mic: bool, screen: Arc<dyn crate::capture::ScreenSource>) -> TestNode {
        let inbox = Arc::new(Mutex::new(Vec::new()));
        let transfers = Arc::new(Mutex::new(Vec::new()));
        let calls = Arc::new(Mutex::new(Vec::new()));
        let played = Arc::new(Mutex::new(Vec::new()));
        let shares = Arc::new(Mutex::new(Vec::new()));
        let (i, t, cl, sh) = (inbox.clone(), transfers.clone(), calls.clone(), shares.clone());
        let recordings = Arc::new(Mutex::new(Vec::new()));
        let rc = recordings.clone();
        let group_views = Arc::new(Mutex::new(Vec::new()));
        let group_msgs = Arc::new(Mutex::new(Vec::new()));
        let (gr, gm) = (group_views.clone(), group_msgs.clone());
        let logs = Arc::new(Mutex::new(Vec::new()));
        let lg = logs.clone();
        let downloads = std::env::temp_dir().join(format!("peeps-dl-{}-{}", std::process::id(), id.id));
        let _ = std::fs::remove_dir_all(&downloads);
        let events = Events {
            on_peers: Box::new(|_| {}),
            on_message: Box::new(move |m| i.lock().unwrap().push(m.clone())),
            on_transfer: Box::new(move |x| t.lock().unwrap().push(x.clone())),
            on_call: Box::new(move |x| cl.lock().unwrap().push(x.clone())),
            on_calls: Box::new(|_| {}),
            on_call_log: Box::new(move |x| lg.lock().unwrap().push(x.clone())),
            on_update: Box::new(|_| {}),
            on_group_calls: Box::new(|_| {}),
            on_share: Box::new(move |x| sh.lock().unwrap().push(x.clone())),
            on_recording: Box::new(move |x| rc.lock().unwrap().push(x.clone())),
            on_group: Box::new(move |x| gr.lock().unwrap().push(x.clone())),
            on_group_message: Box::new(move |x| gm.lock().unwrap().push(x.clone())),
            on_chat_read: Box::new(|_, _| {}),
            on_typing: Box::new(|_, _| {}),
            on_peep: Box::new(|_| {}),
        };
        let sound_played = Arc::new(Mutex::new(Vec::new()));
        let input = crate::control::FakeInput::default();
        let media = Media {
            audio: Arc::new(FakeAudio { played: played.clone(), mic }),
            screen,
            sound: Arc::new(crate::sound::FakeSound { played: sound_played.clone() }),
            control: Arc::new(input.clone()),
        };
        let mut c = c;
        c.update_dir = downloads.with_extension("updates");
        c.avatar_dir = downloads.with_extension("avatars");
        let _ = std::fs::remove_dir_all(&c.avatar_dir);
        let _ = std::fs::remove_dir_all(&c.update_dir);
        c.release_key = crate::update::tests::TEST_KEY.to_string();
        let node = Node::start(c, id, Arc::new(Store::memory()), settings, downloads.clone(), media, events).await.unwrap();
        TestNode { node, inbox, transfers, calls, logs, shares, recordings, group_views, group_msgs, played, sound_played, input, downloads }
    }

    fn test_file(name: &str, len: usize) -> (PathBuf, Vec<u8>) {
        let dir = std::env::temp_dir().join(format!("peeps-src-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let data: Vec<u8> = (0..len).map(|i| (i * 7 + i / 251) as u8).collect();
        let p = dir.join(name);
        std::fs::write(&p, &data).unwrap();
        (p, data)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn profile_color_and_picture() {
        let (ia, ib) = (ident(74), ident(75));
        let a = start(cfg(18454, 18460), &ia, "A").await;
        let b = start(cfg(18454, 18460), &ib, "B").await;
        until("discovery", || a.node.disc.is_online(&ib.id) && b.node.disc.is_online(&ia.id)).await;

        // A picks a color and a custom picture; B sees both in A's beacon.
        let jpeg = [&[0xffu8, 0xd8, 0xff, 0xe0][..], &[7u8; 5000]].concat();
        let key = a.node.profiles.save_own(&jpeg).unwrap();
        let settings = Settings { display_name: "A".into(), color: "#ff8800".into(), avatar: key.clone(), ..Settings::default() };
        a.node.disc.update_settings(settings);
        until("looks", || b.node.disc.peer(&ia.id).is_some_and(|p| p.color == "#ff8800" && p.avatar == key)).await;

        // B fetches it once; after that it comes from B's cache (no peer needed).
        assert_eq!(b.node.profiles.image(&key, Some(&ia.id)).await.unwrap(), jpeg);
        assert_eq!(b.node.profiles.image(&key, None).await.unwrap(), jpeg);
        // A key A doesn't have, and things that aren't pictures, are refused.
        let other = format!("c:{}", "0".repeat(32));
        assert!(b.node.profiles.image(&other, Some(&ia.id)).await.is_err());
        assert!(a.node.profiles.save_own(b"<html>").is_err());
        assert!(a.node.profiles.save_own(&vec![0xff; crate::profile::MAX_BYTES + 1]).is_err());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn replies_reactions_edits_and_receipts() {
        let (ia, ib) = (ident(76), ident(77));
        let a = start(cfg(17454, 17460), &ia, "A").await;
        let b = start(cfg(17454, 17460), &ib, "B").await;
        until("discovery", || a.node.disc.is_online(&ib.id) && b.node.disc.is_online(&ia.id)).await;
        let msg = |n: &TestNode, peer: &str, id: &str| n.node.store.message(peer, id).unwrap();

        // 1:1: a reply, a reaction, an edit, a read receipt, a delete.
        let first = a.node.chat.send(&ib.id, "lunch?", None).unwrap();
        until("first", || msg(&b, &ia.id, &first.id).is_some()).await;
        let reply = b.node.chat.send(&ia.id, "yes!", Some(first.id.clone())).unwrap();
        until("reply", || msg(&a, &ib.id, &reply.id).is_some_and(|m| m.reply_to == first.id)).await;
        b.node.chat.react(Some(&ia.id), None, &first.id, "👍", true).unwrap();
        until("reaction", || msg(&a, &ib.id, &first.id).is_some_and(|m| m.reactions.len() == 1 && m.reactions[0].by == [ib.id.clone()])).await;
        a.node.chat.edit(Some(&ib.id), None, &first.id, "lunch at 1?").unwrap();
        until("edit", || msg(&b, &ia.id, &first.id).is_some_and(|m| m.edited_text.as_deref() == Some("lunch at 1?"))).await;
        // B can't edit A's message.
        assert!(b.node.chat.edit(Some(&ia.id), None, &first.id, "hacked").is_err());
        b.node.chat.mark_read(&ia.id).unwrap();
        until("read", || msg(&a, &ib.id, &first.id).is_some_and(|m| m.status == "read")).await;
        a.node.chat.delete(Some(&ib.id), None, &first.id).unwrap();
        until("delete", || msg(&b, &ia.id, &first.id).is_some_and(|m| m.deleted && m.text.is_empty())).await;
        assert!(a.node.store.search_messages(&ib.id, "yes", 10).unwrap().len() == 1);
        assert!(a.node.store.search_messages(&ib.id, "lunch", 10).unwrap().is_empty(), "deleted messages aren't found");

        // Group: mention, reaction, edit (the signed original stays for passing on), delete.
        let g = a.node.groups.create("Pair", "A", &[(ib.id.clone(), "B".to_string())]).unwrap();
        until("group synced", || b.node.groups.list().unwrap().len() == 1).await;
        let gm = a.node.groups.send(&g.id, "@B look", None, vec![ib.id.clone()]).unwrap();
        let gmsg = |n: &TestNode| n.node.store.group_message(&g.id, &gm.id).unwrap();
        until("group message", || gmsg(&b).is_some_and(|m| m.mentions == [ib.id.clone()])).await;
        b.node.chat.react(None, Some(&g.id), &gm.id, "🎉", true).unwrap();
        until("group reaction", || gmsg(&a).is_some_and(|m| m.reactions.len() == 1)).await;
        a.node.chat.edit(None, Some(&g.id), &gm.id, "@B look here").unwrap();
        until("group edit", || gmsg(&b).is_some_and(|m| m.edited_text.as_deref() == Some("@B look here") && m.text == "@B look")).await;
        assert!(b.node.chat.delete(None, Some(&g.id), &gm.id).is_err(), "only the author deletes");
        a.node.chat.delete(None, Some(&g.id), &gm.id).unwrap();
        until("group delete", || gmsg(&b).is_some_and(|m| m.deleted)).await;
        assert!(b.node.store.events_for(&ia.id).unwrap().is_empty() && a.node.store.events_for(&ib.id).unwrap().is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn peep_limits_and_switch() {
        let (ia, ib) = (ident(78), ident(79));
        let a = start(cfg(16454, 16460), &ia, "A").await;
        let b = start(cfg(16454, 16460), &ib, "B").await;
        until("discovery", || a.node.disc.is_online(&ib.id) && b.node.disc.is_online(&ia.id)).await;
        let peeps = |n: &TestNode, peer: &str| {
            n.node.store.call_log(Some(peer), None).unwrap().into_iter().filter(|e| e.outcome == "peep").count()
        };
        a.node.chat.peep(&ib.id).await.unwrap();
        assert_eq!((peeps(&a, &ib.id), peeps(&b, &ia.id)), (1, 1));
        assert!(a.node.chat.peep(&ib.id).await.is_err(), "one Peep per 10 s");
        a.node.chat.set_accept_peeps(false);
        let e = b.node.chat.peep(&ia.id).await.unwrap_err().to_string();
        assert!(e.contains("switched Peeps off"), "{e}");
        assert_eq!(peeps(&a, &ib.id), 1, "a refused Peep isn't logged");
        a.node.chat.set_accept_peeps(true);
        b.node.chat.peep(&ia.id).await.unwrap();
        assert_eq!(peeps(&a, &ib.id), 2, "a refused Peep doesn't use up the sender's turn");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn file_transfer_accept_decline_and_resume() {
        let (ia, ib) = (ident(6), ident(7));
        let a = start(cfg(30454, 30460), &ia, "A").await;
        let b = start(cfg(30454, 30460), &ib, "B").await;
        until("discovery", || a.node.disc.is_online(&ib.id) && b.node.disc.is_online(&ia.id)).await;

        // 1. Normal transfer of an 8 MB file.
        let (src, data) = test_file("big video.mp4", 8 << 20);
        let sent = a.node.files.send_paths(&ib.id, &[src.clone()]).unwrap().remove(0);
        until("offer", || b.last_transfer().is_some_and(|t| t.id == sent.id && t.status == "offered")).await;
        b.node.files.accept(&ia.id, &sent.id).unwrap();
        until("received", || b.last_transfer().is_some_and(|t| t.id == sent.id && t.status == "done")).await;
        until("sender done", || a.node.store.transfer(&ib.id, &sent.id).unwrap().unwrap().status == "done").await;
        let saved = b.node.files.path_of(&ia.id, &sent.id).unwrap();
        assert_eq!(saved, b.downloads.join("big video.mp4"));
        assert_eq!(std::fs::read(&saved).unwrap(), data);

        // 2. Same name again lands next to it; this time resume from a half-written part file.
        let again = a.node.files.send_paths(&ib.id, &[src.clone()]).unwrap().remove(0);
        until("offer 2", || b.last_transfer().is_some_and(|t| t.id == again.id)).await;
        let part = crate::files::tests_part_path(&b.downloads, "big video.mp4", &again.id);
        std::fs::write(&part, &data[..3 << 20]).unwrap();
        b.node.files.accept(&ia.id, &again.id).unwrap();
        until("received 2", || b.node.store.transfer(&ia.id, &again.id).unwrap().unwrap().status == "done").await;
        let saved2 = b.node.files.path_of(&ia.id, &again.id).unwrap();
        assert_eq!(saved2, b.downloads.join("big video (1).mp4"));
        assert_eq!(std::fs::read(&saved2).unwrap(), data);
        assert!(!part.exists());

        // 3. Declined offers are reported back to the sender.
        let (small, _) = test_file("note.txt", 100);
        let no = a.node.files.send_paths(&ib.id, &[small.clone()]).unwrap().remove(0);
        until("offer 3", || b.last_transfer().is_some_and(|t| t.id == no.id)).await;
        b.node.files.cancel(&ia.id, &no.id).unwrap();
        until("declined", || a.node.store.transfer(&ib.id, &no.id).unwrap().unwrap().status == "declined").await;

        // 4. Folders are refused up front.
        assert!(a.node.files.send_paths(&ib.id, &[std::env::temp_dir()]).is_err());
        cleanup(&[&a, &b], &[&src, &small]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn cancel_during_transfer_stops_both_sides() {
        let (ia, ib) = (ident(8), ident(9));
        let a = start(cfg(31454, 31460), &ia, "A").await;
        let b = start(cfg(31454, 31460), &ib, "B").await;
        until("discovery", || a.node.disc.is_online(&ib.id) && b.node.disc.is_online(&ia.id)).await;

        let (src, _) = test_file("huge.bin", 512 << 20);
        let t = a.node.files.send_paths(&ib.id, &[src.clone()]).unwrap().remove(0);
        until("offer", || b.last_transfer().is_some_and(|x| x.id == t.id)).await;
        b.node.files.accept(&ia.id, &t.id).unwrap();
        until("progress", || b.last_transfer().is_some_and(|x| x.id == t.id && x.bytes > 0 && x.status == "transferring")).await;

        a.node.files.cancel(&ib.id, &t.id).unwrap();
        until("receiver canceled", || b.node.store.transfer(&ia.id, &t.id).unwrap().unwrap().status == "canceled").await;
        assert_eq!(a.node.store.transfer(&ib.id, &t.id).unwrap().unwrap().status, "canceled");
        let part = b.node.store.transfer(&ia.id, &t.id).unwrap().unwrap().path;
        sleep(Duration::from_millis(300)).await;
        assert!(!std::path::Path::new(&part).exists(), "partial file is removed");
        assert!(!b.downloads.join("huge.bin").exists());
        cleanup(&[&a, &b], &[&src]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn voice_call_end_to_end() {
        use crate::voice::Status;
        let (ia, ib, ic) = (ident(10), ident(11), ident(12));
        let a = start(cfg(32454, 32460), &ia, "A").await;
        let b = start(cfg(32454, 32460), &ib, "B").await;
        let c = start(cfg(32454, 32460), &ic, "C").await;
        until("discovery", || a.node.disc.is_online(&ib.id) && c.node.disc.is_online(&ib.id) && b.node.disc.is_online(&ia.id)).await;

        // Declined call.
        a.node.voice.call(&ib.id).unwrap();
        until("ringing at B", || b.call_status(Status::Ringing)).await;
        b.node.voice.decline().unwrap();
        until("declined at A", || a.last_call().is_some_and(|x| x.status == Status::Ended && x.ended_reason.as_deref() == Some("They declined."))).await;

        // Answered call carries audio both ways.
        a.node.voice.call(&ib.id).unwrap();
        until("ringing again", || b.call_status(Status::Ringing)).await;
        b.node.voice.accept(crate::voice::AcceptMode::Hold).await.unwrap();
        until("active at A", || a.call_status(Status::Active)).await;
        until("active at B", || b.call_status(Status::Active)).await;

        // C calling B while B is in a call rings as a second call; B declines it.
        c.node.voice.call(&ib.id).unwrap();
        until("waiting at B", || b.node.voice.state().waiting.is_some()).await;
        assert!(b.node.voice.current().is_some_and(|x| x.status == Status::Active), "B's call goes on");
        b.node.voice.decline().unwrap();
        until("declined at C", || c.last_call().is_some_and(|x| x.ended_reason.as_deref() == Some("They declined."))).await;

        sleep(Duration::from_millis(1500)).await;
        for (n, who) in [(&a, "A"), (&b, "B")] {
            let p = n.played.lock().unwrap();
            let tail = &p[p.len().saturating_sub(24_000)..];
            let rms = (tail.iter().map(|s| s * s).sum::<f32>() / tail.len().max(1) as f32).sqrt();
            assert!(rms > 0.1, "{who} hears audio (rms {rms})");
        }
        let stats = a.last_call().and_then(|x| x.stats).expect("stats are reported");
        assert!(stats.audio.loss_pct < 5.0, "{stats:?}");

        // Mute: B stops hearing A's tone.
        a.node.voice.set_muted(true);
        sleep(Duration::from_millis(800)).await;
        {
            let p = b.played.lock().unwrap();
            let tail = &p[p.len() - 9_600..];
            let rms = (tail.iter().map(|s| s * s).sum::<f32>() / tail.len() as f32).sqrt();
            assert!(rms < 0.02, "muted (rms {rms})");
        }

        a.node.voice.hang_up();
        until("ended at B", || b.last_call().is_some_and(|x| x.status == Status::Ended && x.ended_reason.as_deref() == Some("They hung up."))).await;
        assert!(a.node.voice.current().is_none() && b.node.voice.current().is_none());
    }

    /// The sharer's sound reaches a watching viewer only when switched on, in stereo.
    #[tokio::test(flavor = "multi_thread")]
    async fn share_sound_on_request() {
        use crate::screen::Status;
        let (ia, ib) = (ident(70), ident(71));
        let a = start(cfg(26454, 26460), &ia, "A").await;
        let b = start(cfg(26454, 26460), &ib, "B").await;
        until("discovery", || a.node.disc.is_online(&ib.id) && b.node.disc.is_online(&ia.id)).await;
        let share = a.node.screen.start_share(&ib.id, ShareMode::Sharp, BITRATE_AUTO, false).await.unwrap();
        assert!(!share.sound);
        until("offer", || b.last_share().is_some_and(|s| s.id == share.id && s.status == Status::Offered)).await;
        let loud = |n: &TestNode| n.sound_played.lock().unwrap().iter().filter(|(l, r)| *l > 0.1 && *r > 0.1).count();

        // On, but B isn't watching: nothing plays.
        a.node.screen.set_sound(true);
        until("sound shown", || a.last_share().is_some_and(|s| s.sound)).await;
        sleep(Duration::from_millis(600)).await;
        assert_eq!(loud(&b), 0, "not watching: not played");

        // Watching: the stereo tone plays.
        b.node.screen.watch(&share.id).unwrap();
        until("sound plays", || loud(&b) > 10).await;
        assert!(b.node.screen.watch_stats(&share.id).unwrap().sound, "the viewer knows sound is on");

        // Off: it stops (silence is played until the speakers are freed).
        a.node.screen.set_sound(false);
        sleep(Duration::from_millis(500)).await;
        let n = loud(&b);
        sleep(Duration::from_millis(500)).await;
        assert!(loud(&b) <= n + 2, "stopped after switching off");

        // Volume 0, and stopping watching.
        a.node.screen.set_sound(true);
        until("again", || loud(&b) > n + 10).await;
        b.node.screen.set_volume(&share.id, 0.0);
        sleep(Duration::from_millis(300)).await;
        let m = loud(&b);
        sleep(Duration::from_millis(400)).await;
        assert!(loud(&b) <= m + 2, "volume 0 is silent");
        b.node.screen.unwatch(&share.id);
        let len = b.sound_played.lock().unwrap().len();
        sleep(Duration::from_millis(300)).await;
        assert!(b.sound_played.lock().unwrap().len() <= len + 2, "the player stops with watching");
        a.node.screen.stop_share();
    }

    /// The sharer records a share nobody watches yet, during a call: viewers see that it's
    /// recorded, and the file has the video, the PC's sound and the sharer's microphone.
    #[tokio::test(flavor = "multi_thread")]
    async fn record_a_share() {
        use crate::record::tests::{decode_sound, samples, tone_blocks as tone};
        use crate::screen::Status;
        let (ia, ib) = (ident(72), ident(73));
        let a = start(cfg(20454, 20460), &ia, "A").await;
        let b = start(cfg(20454, 20460), &ib, "B").await;
        until("discovery", || a.node.disc.is_online(&ib.id) && b.node.disc.is_online(&ia.id)).await;
        a.node.voice.call(&ib.id).unwrap();
        until("ringing", || b.call_status(crate::voice::Status::Ringing)).await;
        b.node.voice.accept(crate::voice::AcceptMode::Hold).await.unwrap();
        until("in a call", || a.call_status(crate::voice::Status::Active)).await;

        let share = a.node.screen.start_share(&ib.id, ShareMode::Sharp, BITRATE_AUTO, false).await.unwrap();
        until("offer", || b.last_share().is_some_and(|s| s.id == share.id && s.status == Status::Offered)).await;
        let dir = a.downloads.join("Recordings");
        let view = a.node.screen.start_recording(&dir, "Share with B").unwrap();
        assert!(view.recording);
        assert!(a.node.screen.start_recording(&dir, "again").is_err(), "one recording at a time");
        until("B sees it's recorded", || b.last_share().is_some_and(|s| s.id == share.id && s.recording)).await;
        sleep(Duration::from_millis(1500)).await;
        // Nobody watched, yet frames were encoded for the recording.
        assert!(a.node.screen.frames_encoded() > 5, "encoded while recording ({})", a.node.screen.frames_encoded());
        b.node.screen.watch(&share.id).unwrap();
        until("viewer counted", || a.last_share().is_some_and(|s| s.viewers == 1)).await;
        sleep(Duration::from_millis(1000)).await;
        a.node.screen.stop_recording();
        until("B sees it stopped", || b.last_share().is_some_and(|s| s.id == share.id && !s.recording)).await;
        until("saved", || a.recordings.lock().unwrap().len() == 1).await;
        let r = a.recordings.lock().unwrap()[0].clone();
        assert_eq!((r.share_id.as_str(), r.peer_id.as_str()), (share.id.as_str(), ib.id.as_str()));
        assert!(r.error.is_none(), "{:?}", r.error);
        assert_eq!(r.files, vec![dir.join("Share with B.mp4").to_string_lossy().to_string()]);

        let data = std::fs::read(&r.files[0]).unwrap();
        let video = samples(&data, 1);
        assert!(video.len() > 20, "video frames ({})", video.len());
        let pcm = decode_sound(&data);
        let secs = pcm.len() as f32 / 2.0 / 48_000.0;
        assert!(secs > 2.0, "sound lasts ({secs} s)");
        let mid = &pcm[pcm.len() / 4..pcm.len() * 3 / 4];
        // PC: left 440 Hz, right 660 Hz. Microphone: 440 Hz on both sides.
        let (pc_right, mic_right) = (tone(mid, 1, 660.0), tone(mid, 1, 440.0));
        assert!(pc_right > 0.15, "the PC's sound is in it ({pc_right})");
        assert!(mic_right > 0.1, "the microphone is in it ({mic_right})");

        // A new recording doesn't overwrite the first file; stopping the share ends it.
        a.node.screen.start_recording(&dir, "Share with B").unwrap();
        sleep(Duration::from_millis(500)).await;
        a.node.screen.stop_share();
        until("saved again", || a.recordings.lock().unwrap().len() == 2).await;
        let r = a.recordings.lock().unwrap()[1].clone();
        assert_eq!(r.files, vec![dir.join("Share with B (1).mp4").to_string_lossy().to_string()]);
        a.node.voice.hang_up();
        let _ = std::fs::remove_dir_all(&a.downloads);
    }

    /// A viewer whose window doesn't keep up holds the sharer back (fewer frames encoded)
    /// instead of falling behind, and the pace recovers when it catches up.
    #[tokio::test(flavor = "multi_thread")]
    async fn slow_viewer_sets_the_pace() {
        use crate::screen::Status;
        let (ia, ib) = (ident(68), ident(69));
        let a = start(cfg(45454, 45460), &ia, "A").await;
        let b = start(cfg(45454, 45460), &ib, "B").await;
        until("discovery", || a.node.disc.is_online(&ib.id) && b.node.disc.is_online(&ia.id)).await;
        let share = a.node.screen.start_share(&ib.id, ShareMode::Sharp, BITRATE_AUTO, false).await.unwrap();
        until("offer", || b.last_share().is_some_and(|s| s.id == share.id && s.status == Status::Offered)).await;
        b.node.screen.watch(&share.id).unwrap();
        b.node.screen.set_packets(&share.id, true);
        let encoded = || a.node.screen.share_stats().unwrap().frames_out;
        let rate = |secs: u64| async move {
            let n0 = encoded();
            sleep(Duration::from_secs(secs)).await;
            (encoded() - n0) as f64 / secs as f64
        };

        // Keeping up: the window takes everything and shows it at once (fake source ≈20 fps).
        let poll = {
            let (screen, id) = (b.node.screen.clone(), share.id.clone());
            tokio::spawn(async move {
                loop {
                    screen.packets(&id, 0);
                    sleep(Duration::from_millis(10)).await;
                }
            })
        };
        sleep(Duration::from_secs(1)).await;
        let fast = rate(2).await;
        poll.abort();
        // The window stops taking frames: the sharer slows to a crawl (it waits up to
        // 250 ms per frame for the viewer).
        sleep(Duration::from_millis(500)).await;
        let slow = rate(2).await;
        assert!(fast >= 12.0, "keeping up: {fast} fps");
        assert!(slow <= 5.0, "held back: {slow} fps (was {fast})");
        let waited = a.node.screen.share_stats().unwrap().wait_us;
        assert!(waited > 1_000_000, "waiting counted ({waited} µs)");

        // It catches up: full speed again, without starting over at a keyframe.
        let restarts = b.node.screen.watch_stats(&share.id).unwrap().restarts;
        let poll = {
            let (screen, id) = (b.node.screen.clone(), share.id.clone());
            tokio::spawn(async move {
                loop {
                    screen.packets(&id, 0);
                    sleep(Duration::from_millis(10)).await;
                }
            })
        };
        sleep(Duration::from_millis(500)).await;
        let again = rate(2).await;
        poll.abort();
        assert!(again >= 12.0, "recovered: {again} fps");
        assert_eq!(b.node.screen.watch_stats(&share.id).unwrap().restarts, restarts, "no restarts");
        b.node.screen.unwatch(&share.id);

        // A viewer from before acknowledgements (0.3.3) reads frames and never acks: it
        // must not hold the sharer back.
        let (mut send, mut recv) = b.node.transport.open_stream(&ia.id, crate::transport::KIND_SCREEN).await.unwrap();
        let h = format!(r#"{{"id":"{}"}}"#, share.id);
        send.write_all(&(h.len() as u32).to_be_bytes()).await.unwrap();
        send.write_all(h.as_bytes()).await.unwrap();
        let reader = tokio::spawn(async move {
            let mut buf = vec![0u8; 1 << 16];
            while let Ok(Some(_)) = recv.read(&mut buf).await {}
        });
        sleep(Duration::from_millis(500)).await;
        let old = rate(2).await;
        assert!(old >= 12.0, "old viewer doesn't pace: {old} fps");
        reader.abort();
        a.node.screen.stop_share();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn screen_share_end_to_end() {
        use crate::screen::Status;
        let (ia, ib) = (ident(13), ident(14));
        let a = start(cfg(33454, 33460), &ia, "A").await;
        let b = start(cfg(33454, 33460), &ib, "B").await;
        until("discovery", || a.node.disc.is_online(&ib.id) && b.node.disc.is_online(&ia.id)).await;

        let share = a.node.screen.start_share(&ib.id, ShareMode::Sharp, BITRATE_AUTO, false).await.unwrap();
        assert_eq!(share.status, Status::Sharing);
        assert!(a.node.screen.start_share(&ib.id, ShareMode::Sharp, BITRATE_AUTO, false).await.is_err(), "one share at a time");
        until("offer at B", || b.last_share().is_some_and(|s| s.id == share.id && s.status == Status::Offered)).await;

        b.node.screen.watch(&share.id).unwrap();
        until("viewer counted", || a.last_share().is_some_and(|s| s.viewers == 1)).await;
        until("first frame", || b.node.screen.frame(&share.id, 0).is_some()).await;

        // Frames keep coming, with the right size and colours.
        let f1 = b.node.screen.frame(&share.id, 0).unwrap();
        let seq1 = u32::from_le_bytes(f1[0..4].try_into().unwrap());
        until("more frames", || b.node.screen.frame(&share.id, seq1).is_some()).await;
        let f = b.node.screen.frame(&share.id, 0).unwrap();
        let (w, h) = (u32::from_le_bytes(f[4..8].try_into().unwrap()), u32::from_le_bytes(f[8..12].try_into().unwrap()));
        assert_eq!((w, h), (640, 360));
        // Most of the picture is the background colour (Y≈98); the moving bar is white.
        let ys = &f[12..12 + 640 * 360];
        let background = ys.iter().filter(|&&y| (y as i32 - 98).abs() <= 6).count();
        assert!(background > 640 * 360 * 3 / 4, "mostly background colour ({background})");

        // Switching to smooth and another bitrate mid-share: the viewer keeps getting
        // frames (a new encoder, so a keyframe). Both sides count for the stats lines.
        let got = b.node.screen.watch_stats(&share.id).unwrap();
        assert!(got.bytes > 0 && got.frames_in > 0 && got.frames_out > 0, "viewer counts: {got:?}");
        let sent = a.node.screen.share_stats().unwrap();
        assert!(sent.frames_in > 0 && sent.frames_out > 0 && sent.busy_n > 0, "sharer counts: {sent:?}");
        a.node.screen.set_mode(ShareMode::Smooth);
        a.node.screen.set_bitrate(10_000);
        until("mode shown", || a.last_share().is_some_and(|s| s.mode == ShareMode::Smooth && s.bitrate_kbps == 10_000)).await;
        let seq2 = u32::from_le_bytes(b.node.screen.frame(&share.id, 0).unwrap()[0..4].try_into().unwrap());
        until("frames after switching", || b.node.screen.frame(&share.id, seq2).is_some()).await;
        assert!(b.node.screen.watch_stats(&share.id).unwrap().bytes > got.bytes);
        a.node.screen.set_mode(ShareMode::Sharp);
        a.node.screen.set_bitrate(BITRATE_AUTO);

        // A window that decodes by itself gets encoded frames instead: in order, starting
        // with a keyframe, and decodable.
        b.node.screen.set_packets(&share.id, true);
        let buf = Mutex::new(Vec::new());
        until("packets", || {
            let mut got = buf.lock().unwrap();
            got.extend(b.node.screen.packets(&share.id, 0));
            // At least two whole packets.
            got.len() > 9 && got.len() > 9 + u32::from_le_bytes(got[5..9].try_into().unwrap()) as usize + 9
        })
        .await;
        let got = buf.into_inner().unwrap();
        let mut dec = crate::video::VideoDecoder::new().unwrap();
        let (mut at, mut decoded, mut prev_seq) = (0, 0, None);
        while at + 9 <= got.len() {
            let seq = u32::from_le_bytes(got[at..at + 4].try_into().unwrap());
            let flags = got[at + 4];
            let n = u32::from_le_bytes(got[at + 5..at + 9].try_into().unwrap()) as usize;
            if prev_seq.is_none() {
                assert_eq!(flags & 1, 1, "starts with a keyframe");
            }
            assert!(prev_seq.is_none_or(|p: u32| seq == p + 1), "in order");
            prev_seq = Some(seq);
            if dec.decode(&got[at + 9..at + 9 + n], seq).unwrap().is_some() {
                decoded += 1;
            }
            at += 9 + n;
        }
        assert_eq!(at, got.len(), "whole packets");
        assert!(decoded >= 2, "decodable ({decoded})");
        b.node.screen.set_packets(&share.id, false);
        let seq3 = u32::from_le_bytes(b.node.screen.frame(&share.id, 0).unwrap()[0..4].try_into().unwrap());
        until("pictures again", || b.node.screen.frame(&share.id, seq3).is_some()).await;

        // Viewer leaves and comes back.
        b.node.screen.unwatch(&share.id);
        until("viewer left", || a.last_share().is_some_and(|s| s.viewers == 0)).await;
        b.node.screen.watch(&share.id).unwrap();
        until("viewer back", || a.last_share().is_some_and(|s| s.viewers == 1)).await;

        a.node.screen.stop_share();
        until("ended at B", || b.last_share().is_some_and(|s| s.status == Status::Ended)).await;
        assert!(b.node.screen.frame(&share.id, 0).is_none());
        assert!(a.node.screen.list().is_empty() && b.node.screen.list().is_empty());

        // The sharer vanishes without saying so (crash): the viewer notices and drops it.
        let share2 = a.node.screen.start_share(&ib.id, ShareMode::Sharp, BITRATE_AUTO, false).await.unwrap();
        until("offer 2", || b.last_share().is_some_and(|s| s.id == share2.id && s.status == Status::Offered)).await;
        a.node.screen.forget_share_silently();
        until("stale share dropped", || {
            b.last_share().is_some_and(|s| s.id == share2.id && s.status == Status::Ended && s.reason.as_deref() == Some("They stopped sharing."))
        })
        .await;
        assert!(b.node.screen.list().is_empty());
    }

    /// Everything at once between two peers, under a hard time limit so any deadlock or
    /// hang fails the test instead of stalling it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn stress_everything_at_once() {
        tokio::time::timeout(Duration::from_secs(90), stress_body()).await.expect("stress test hung");
    }

    async fn stress_body() {
        use crate::screen::Status as SS;
        use crate::voice::Status as VS;
        let (ia, ib) = (ident(15), ident(16));
        let a = start(cfg(34454, 34460), &ia, "A").await;
        let b = start(cfg(34454, 34460), &ib, "B").await;
        until("discovery", || a.node.disc.is_online(&ib.id) && b.node.disc.is_online(&ia.id)).await;

        // Call + screen share running for the whole test.
        a.node.voice.call(&ib.id).unwrap();
        until("ringing", || b.call_status(VS::Ringing)).await;
        b.node.voice.accept(crate::voice::AcceptMode::Hold).await.unwrap();
        until("call active", || a.call_status(VS::Active) && b.call_status(VS::Active)).await;
        let share = a.node.screen.start_share(&ib.id, ShareMode::Sharp, BITRATE_AUTO, false).await.unwrap();
        until("offer", || b.last_share().is_some_and(|s| s.status == SS::Offered)).await;
        b.node.screen.watch(&share.id).unwrap();

        // Three files both ways, offered while 400 messages fly.
        let (f1, d1) = test_file("stress-1.bin", 6 << 20);
        let (f2, d2) = test_file("stress-2.bin", 3 << 20);
        let (f3, d3) = test_file("stress-3.bin", 1 << 20);
        let ab = a.node.files.send_paths(&ib.id, &[f1.clone(), f2.clone()]).unwrap();
        let ba = b.node.files.send_paths(&ia.id, &[f3.clone()]).unwrap();
        let (ca, cb) = (a.node.chat.clone(), b.node.chat.clone());
        let (idb, ida) = (ib.id.clone(), ia.id.clone());
        let senders = [
            tokio::spawn(async move {
                for i in 0..200 {
                    ca.send(&idb, &format!("a{i}"), None).unwrap();
                    if i % 20 == 0 {
                        tokio::task::yield_now().await;
                    }
                }
            }),
            tokio::spawn(async move {
                for i in 0..200 {
                    cb.send(&ida, &format!("b{i}"), None).unwrap();
                    if i % 20 == 0 {
                        tokio::task::yield_now().await;
                    }
                }
            }),
        ];
        for s in senders {
            s.await.unwrap();
        }
        until("offers arrive", || {
            ab.iter().all(|t| b.node.store.transfer(&ia.id, &t.id).ok().flatten().is_some())
                && a.node.store.transfer(&ib.id, &ba[0].id).ok().flatten().is_some()
        })
        .await;
        for t in &ab {
            b.node.files.accept(&ia.id, &t.id).unwrap();
        }
        a.node.files.accept(&ib.id, &ba[0].id).unwrap();

        let slow = |what: &'static str, f: Box<dyn Fn() -> bool + Send>| async move {
            for _ in 0..600 {
                if f() {
                    return;
                }
                sleep(Duration::from_millis(100)).await;
            }
            panic!("timed out waiting for {what}");
        };
        let (sa, sb) = (a.node.store.clone(), b.node.store.clone());
        let (ia2, ib2) = (ia.id.clone(), ib.id.clone());
        slow("all messages delivered", Box::new(move || {
            let got_b = sb.messages(&ia2, None, 1000).unwrap().iter().filter(|m| !m.outgoing).count();
            let got_a = sa.messages(&ib2, None, 1000).unwrap().iter().filter(|m| !m.outgoing).count();
            let pending = sa.pending(&ib2).unwrap().len() + sb.pending(&ia2).unwrap().len();
            got_a == 200 && got_b == 200 && pending == 0
        }))
        .await;
        let (sa, sb) = (a.node.store.clone(), b.node.store.clone());
        let (ia2, ib2) = (ia.id.clone(), ib.id.clone());
        let ids: Vec<String> = ab.iter().map(|t| t.id.clone()).collect();
        let back = ba[0].id.clone();
        slow("all files done", Box::new(move || {
            ids.iter().all(|id| sb.transfer(&ia2, id).unwrap().unwrap().status == "done")
                && sa.transfer(&ib2, &back).unwrap().unwrap().status == "done"
        }))
        .await;
        for (t, data) in ab.iter().zip([&d1, &d2]) {
            assert_eq!(&std::fs::read(b.node.files.path_of(&ia.id, &t.id).unwrap()).unwrap(), data, "{} intact", t.name);
        }
        assert_eq!(std::fs::read(a.node.files.path_of(&ib.id, &ba[0].id).unwrap()).unwrap(), d3);

        // The call and the share survived all of that.
        assert!(a.call_status(VS::Active) && b.call_status(VS::Active), "call still up");
        let seq = b.node.screen.frame(&share.id, 0).map(|f| u32::from_le_bytes(f[0..4].try_into().unwrap())).unwrap_or(0);
        until("share still updating", || b.node.screen.frame(&share.id, seq).is_some()).await;
        {
            let p = b.played.lock().unwrap();
            let tail = &p[p.len().saturating_sub(24_000)..];
            let rms = (tail.iter().map(|s| s * s).sum::<f32>() / tail.len().max(1) as f32).sqrt();
            assert!(rms > 0.1, "B still hears A (rms {rms})");
        }

        a.node.voice.hang_up();
        a.node.screen.stop_share();
        until("all stopped", || b.node.voice.current().is_none() && b.node.screen.list().is_empty()).await;
        cleanup(&[&a, &b], &[&f1, &f2, &f3]);
    }

    fn rss_mb() -> f64 {
        std::fs::read_to_string("/proc/self/status")
            .ok()
            .and_then(|s| s.lines().find(|l| l.starts_with("VmRSS:")).map(|l| l.to_string()))
            .and_then(|l| l.split_whitespace().nth(1).and_then(|kb| kb.parse::<f64>().ok()))
            .map(|kb| kb / 1024.0)
            .unwrap_or(0.0)
    }

    /// Long run with a call, a screen share and steady chat; memory must level off.
    /// Run with: PEEPS_SOAK_SECS=300 cargo test soak -- --ignored --nocapture
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    #[ignore]
    async fn soak_memory() {
        use crate::voice::Status as VS;
        let secs: u64 = std::env::var("PEEPS_SOAK_SECS").ok().and_then(|v| v.parse().ok()).unwrap_or(90);
        let (ia, ib) = (ident(17), ident(18));
        let a = start(cfg(35454, 35460), &ia, "A").await;
        let b = start(cfg(35454, 35460), &ib, "B").await;
        until("discovery", || a.node.disc.is_online(&ib.id)).await;
        a.node.voice.call(&ib.id).unwrap();
        until("ringing", || b.call_status(VS::Ringing)).await;
        b.node.voice.accept(crate::voice::AcceptMode::Hold).await.unwrap();
        let share = a.node.screen.start_share(&ib.id, ShareMode::Sharp, BITRATE_AUTO, false).await.unwrap();
        until("offer", || b.node.screen.list().iter().any(|s| s.id == share.id)).await;
        b.node.screen.watch(&share.id).unwrap();

        let mut samples = Vec::new();
        let t0 = std::time::Instant::now();
        let mut i = 0u64;
        while t0.elapsed() < Duration::from_secs(secs) {
            a.node.chat.send(&ib.id, &format!("soak {i}"), None).unwrap();
            i += 1;
            sleep(Duration::from_millis(100)).await;
            if i % 50 == 0 {
                // The test's fake speaker keeps everything it "plays"; trim it.
                for n in [&a, &b] {
                    let mut p = n.played.lock().unwrap();
                    let keep = p.len().saturating_sub(48_000);
                    p.drain(..keep);
                }
                a.calls.lock().unwrap().clear();
                b.calls.lock().unwrap().clear();
                samples.push((t0.elapsed().as_secs(), rss_mb()));
                println!("t={:>4}s rss={:.1} MB", t0.elapsed().as_secs(), rss_mb());
            }
        }
        assert!(a.call_status(VS::Active) || a.node.voice.current().is_some_and(|c| c.status == VS::Active));
        // Compare the second half with the first sample after warm-up.
        let warm = samples[samples.len() / 4].1;
        let end = samples.last().unwrap().1;
        println!("messages sent: {i}; rss after warm-up {warm:.1} MB, at end {end:.1} MB");
        assert!(end - warm < 30.0, "memory grew {:.1} MB", end - warm);
        a.node.voice.hang_up();
        a.node.screen.stop_share();
    }

    fn cleanup(nodes: &[&TestNode], files: &[&std::path::Path]) {
        for n in nodes {
            let _ = std::fs::remove_dir_all(&n.downloads);
        }
        for f in files {
            if let Some(d) = f.parent() {
                let _ = std::fs::remove_dir_all(d);
            }
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn remote_control_request_offer_and_end() {
        use crate::control::InputEvent;
        use crate::screen::ControlStatus;
        use std::sync::atomic::Ordering;
        let (ia, ib) = (ident(60), ident(61));
        let a = start(cfg(27454, 27460), &ia, "A").await;
        let b = start(cfg(27454, 27460), &ib, "B").await;
        until("discovery", || a.node.disc.is_online(&ib.id) && b.node.disc.is_online(&ia.id)).await;
        let view = |n: &TestNode, id: &str| n.node.screen.list().into_iter().find(|s| s.id == id);
        let open = || a.input.open.load(Ordering::SeqCst);

        let share = a.node.screen.start_share(&ib.id, ShareMode::Sharp, BITRATE_AUTO, false).await.unwrap();
        let id = share.id.clone();
        assert!(share.can_control, "the fake capture says where it is");
        until("offer at B", || view(&b, &id).is_some_and(|s| s.can_control)).await;
        assert!(b.node.screen.request_control(&id).await.is_err(), "must watch first");
        assert!(a.node.screen.offer_control(&ib.id).is_err(), "not watching yet");
        b.node.screen.watch(&id).unwrap();
        until("watching", || view(&a, &id).is_some_and(|s| s.watchers == vec![ib.id.clone()])).await;

        // B asks; A refuses.
        b.node.screen.request_control(&id).await.unwrap();
        assert_eq!(view(&b, &id).unwrap().control, ControlStatus::Requested);
        until("request at A", || view(&a, &id).is_some_and(|s| s.control_requests == vec![ib.id.clone()])).await;
        a.node.screen.answer_control_request(&ib.id, false).unwrap();
        until("refused", || b.last_share().is_some_and(|s| s.control == ControlStatus::None && s.reason.is_some())).await;
        assert!(view(&a, &id).unwrap().control_requests.is_empty());
        assert!(a.node.screen.answer_control_request(&ib.id, true).is_err(), "nobody asks any more");

        // B asks again; A allows. B's input reaches A's injector (bad events are dropped).
        b.node.screen.request_control(&id).await.unwrap();
        until("request again", || view(&a, &id).is_some_and(|s| !s.control_requests.is_empty())).await;
        a.node.screen.answer_control_request(&ib.id, true).unwrap();
        until("B controls", || view(&b, &id).is_some_and(|s| s.control == ControlStatus::Active)).await;
        let sharer = view(&a, &id).unwrap();
        assert_eq!((sharer.control, sharer.controller.as_deref()), (ControlStatus::Active, Some(ib.id.as_str())));
        until("injector started", || open() == 1).await;
        let sent = vec![
            InputEvent::Move { x: 0.25, y: 0.75 },
            InputEvent::Button { b: 0, down: true },
            InputEvent::Button { b: 0, down: false },
            InputEvent::Key { code: "NotAKey".into(), down: true },
            InputEvent::Key { code: "KeyA".into(), down: true },
            InputEvent::Wheel { dx: 0, dy: 120 },
        ];
        b.node.screen.control_input(&id, sent.clone());
        until("input injected", || a.input.events.lock().unwrap().len() == 5).await;
        let expect: Vec<InputEvent> = sent.into_iter().filter(InputEvent::valid).collect();
        assert_eq!(*a.input.events.lock().unwrap(), expect);

        // The sharer touches their own mouse: B sees it paused, then going again.
        a.input.paused.store(true, Ordering::SeqCst);
        until("paused at B", || view(&b, &id).is_some_and(|s| s.control == ControlStatus::Paused)).await;
        assert_eq!(view(&a, &id).unwrap().control, ControlStatus::Paused);
        a.input.paused.store(false, Ordering::SeqCst);
        until("going again", || view(&b, &id).is_some_and(|s| s.control == ControlStatus::Active)).await;

        // A takes control back: B is told and the injector lets go of everything.
        a.node.screen.end_control();
        until("ended at B", || view(&b, &id).is_some_and(|s| s.control == ControlStatus::None)).await;
        until("injector released", || open() == 0).await;
        assert_eq!(view(&a, &id).unwrap().controller, None);

        // A stream from a viewer who isn't allowed is refused, and nothing gets injected.
        let before = a.input.events.lock().unwrap().len();
        let (mut send, mut recv) = b.node.transport.open_stream(&ia.id, transport::KIND_CONTROL).await.unwrap();
        let h = format!(r#"{{"id":"{id}"}}"#);
        send.write_all(&(h.len() as u32).to_be_bytes()).await.unwrap();
        send.write_all(h.as_bytes()).await.unwrap();
        let j = br#"{"t":"key","code":"KeyB","down":true}"#;
        send.write_all(&(j.len() as u16).to_be_bytes()).await.unwrap();
        send.write_all(j).await.unwrap();
        let mut buf = [0u8; 8];
        assert!(!matches!(recv.read(&mut buf).await, Ok(Some(_))), "refused");
        sleep(Duration::from_millis(300)).await;
        assert_eq!(a.input.events.lock().unwrap().len(), before);
        assert_eq!(open(), 0);

        // A offers; B declines, then accepts the next offer.
        a.node.screen.offer_control(&ib.id).unwrap();
        until("offered", || view(&b, &id).is_some_and(|s| s.control == ControlStatus::Offered)).await;
        assert_eq!(view(&a, &id).unwrap().control_offer.as_deref(), Some(ib.id.as_str()));
        b.node.screen.answer_control_offer(&id, false).await.unwrap();
        until("declined", || view(&a, &id).is_some_and(|s| s.control_offer.is_none())).await;
        a.node.screen.offer_control(&ib.id).unwrap();
        until("offered again", || view(&b, &id).is_some_and(|s| s.control == ControlStatus::Offered)).await;
        b.node.screen.answer_control_offer(&id, true).await.unwrap();
        until("A controlled again", || view(&a, &id).is_some_and(|s| s.controller.as_deref() == Some(ib.id.as_str()))).await;
        until("injector again", || open() == 1).await;

        // B stops watching: control ends with it.
        b.node.screen.unwatch(&id);
        until("ended with watching", || view(&a, &id).is_some_and(|s| s.controller.is_none() && s.watchers.is_empty())).await;
        until("injector released again", || open() == 0).await;

        // Controlling when the share stops: everything is let go.
        b.node.screen.watch(&id).unwrap();
        until("watching again", || view(&a, &id).is_some_and(|s| !s.watchers.is_empty())).await;
        b.node.screen.request_control(&id).await.unwrap();
        until("asks again", || view(&a, &id).is_some_and(|s| !s.control_requests.is_empty())).await;
        a.node.screen.answer_control_request(&ib.id, true).unwrap();
        until("injector for the last time", || open() == 1).await;
        a.node.screen.stop_share();
        until("injector released at the end", || open() == 0).await;
        until("share ended at B", || view(&b, &id).is_none()).await;
    }

    /// A 1080p film-like share (a scene cut every second) at each bitrate, watched by a
    /// viewer that decodes like the window does: prints the longest freeze and how often
    /// the viewer had to wait for a keyframe. cargo test scene_cut_share -- --ignored --nocapture
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn scene_cut_share() {
        let (ia, ib) = (ident(90), ident(91));
        let settings = |n: &str| Settings { display_name: n.into(), voice_processing: false, ..Settings::default() };
        let a = start_media(cfg(47454, 47460), &ia, settings("A"), true, Arc::new(crate::capture::SceneCutSource)).await;
        let b = start_settings(cfg(47454, 47460), &ib, settings("B"), true).await;
        until("discovery", || a.node.disc.is_online(&ib.id) && b.node.disc.is_online(&ia.id)).await;
        let kbps: u32 = std::env::var("PEEPS_KBPS").ok().and_then(|k| k.parse().ok()).unwrap_or(BITRATE_AUTO);
        let share = a.node.screen.start_share(&ib.id, ShareMode::Smooth, kbps, false).await.unwrap();
        until("offer at B", || b.last_share().is_some_and(|s| s.id == share.id)).await;
        b.node.screen.watch(&share.id).unwrap();
        b.node.screen.set_packets(&share.id, true);
        let mut dec = crate::video::VideoDecoder::new().unwrap();
        let (mut buf, mut last, mut worst, mut frames) = (Vec::new(), None::<std::time::Instant>, Duration::ZERO, 0u32);
        let t0 = std::time::Instant::now();
        while t0.elapsed() < Duration::from_secs(8) {
            buf.extend(b.node.screen.packets(&share.id, 0));
            let mut at = 0;
            while at + 9 <= buf.len() {
                let n = u32::from_le_bytes(buf[at + 5..at + 9].try_into().unwrap()) as usize;
                if at + 9 + n > buf.len() {
                    break;
                }
                let seq = u32::from_le_bytes(buf[at..at + 4].try_into().unwrap());
                if dec.decode(&buf[at + 9..at + 9 + n], seq).ok().flatten().is_some() {
                    let now = std::time::Instant::now();
                    if t0.elapsed() > Duration::from_secs(2) {
                        frames += 1;
                        if let Some(l) = last {
                            worst = worst.max(now - l);
                        }
                    }
                    last = Some(now);
                }
                at += 9 + n;
            }
            buf.drain(..at);
            sleep(Duration::from_millis(16)).await;
        }
        let (v, s) = (b.node.screen.watch_stats(&share.id).unwrap(), a.node.screen.share_stats().unwrap());
        println!(
            "kbps {kbps}: {:.1} fps shown, longest freeze {} ms; viewer restarts {} keys {}; sharer frames {} dropped {} keys {}, {:.1} Mbit/s",
            f64::from(frames) / 6.0, worst.as_millis(), v.restarts, v.keys, s.frames_out, s.dropped, s.keys, s.bytes as f64 * 8.0 / 8e6
        );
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
        let a = start(cfg(28454, 28460), &ia, "A").await;

        // B isn't running yet: the message waits in A's outbox.
        let sent = a.node.chat.send(&ib.id, "hello while you were away", None).unwrap();
        assert_eq!(sent.status, "pending");

        let b = start(cfg(28454, 28460), &ib, "B").await;
        until("delivery", || b.inbox.lock().unwrap().iter().any(|m| m.text == "hello while you were away")).await;
        until("sent status", || a.inbox.lock().unwrap().iter().any(|m| m.id == sent.id && m.status == "sent")).await;

        // And back, over the existing connection.
        b.node.chat.send(&ia.id, "hi A", None).unwrap();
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

    /// Both sides dial at once (as right after one starts): one connection is dropped as a
    /// duplicate, and requests already on it must still get their answer. Closing it at once
    /// lost a screen offer's reply, so the sharer stopped a share the viewer had just shown.
    #[tokio::test(flavor = "multi_thread")]
    async fn requests_survive_duplicate_connections() {
        let (ia, ib) = (ident(92), ident(93));
        let a = start(cfg(15454, 15460), &ia, "A").await;
        let b = start(cfg(15454, 15460), &ib, "B").await;
        until("A sees B", || a.node.peers().iter().any(|p| p.id == ib.id && p.online)).await;
        until("B sees A", || b.node.peers().iter().any(|p| p.id == ia.id && p.online)).await;
        let req = Request::ScreenPing { id: "x".into() };
        for round in 0..20 {
            a.node.transport.forget(&ib.id);
            b.node.transport.forget(&ia.id);
            let (ra, rb) = tokio::join!(
                a.node.transport.request(&ib.id, &req),
                b.node.transport.request(&ia.id, &req),
            );
            assert!(ra.is_ok() && rb.is_ok(), "round {round}: {ra:?} / {rb:?}");
        }
    }

    /// A and B can't reach each other (they only know S, and S relays everyone): chat, a
    /// file (a raw stream), a call (datagrams), a screen share and remote control all go
    /// through S's relay.
    #[tokio::test(flavor = "multi_thread")]
    async fn everything_through_a_relay() {
        use crate::voice::Status;
        let (is, ia, ib) = (ident(40), ident(41), ident(42));
        let mut c = cfg8(19454, 19470);
        c.discovery.beacons = false;
        c.discovery.relay = crate::relay::Config { base_port: 19500, port_span: 40 };
        c.discovery.relay_all = true;
        let base = |name: &str| Settings { display_name: name.into(), voice_processing: false, ..Settings::default() };
        let s = start_settings(c.clone(), &is, Settings { relay: true, ..base("S") }, true).await;
        let hub = format!("127.0.0.1:{}", s.node.disc.port());
        let a = start_settings(c.clone(), &ia, Settings { manual_peers: vec![hub.clone()], ..base("A") }, true).await;
        let b = start_settings(c.clone(), &ib, Settings { manual_peers: vec![hub], ..base("B") }, true).await;
        let relayed = |n: &TestNode, id: &str| n.node.disc.peer(id).is_some_and(|p| p.online && p.via == Via::Relay);
        until("relayed discovery", || relayed(&a, &ib.id) && relayed(&b, &ia.id)).await;
        let pa = a.node.disc.peer(&ib.id).unwrap();
        assert_ne!(pa.quic_port, b.node.transport.port(), "B is reached on a relay port");

        // Chat both ways.
        a.node.chat.send(&ib.id, "via the server", None).unwrap();
        until("chat", || b.inbox.lock().unwrap().iter().any(|m| m.text == "via the server")).await;
        b.node.chat.send(&ia.id, "back", None).unwrap();
        until("reply", || a.inbox.lock().unwrap().iter().any(|m| m.text == "back" && !m.outgoing)).await;

        // A file.
        let (src, data) = test_file("relayed.bin", 2 << 20);
        let t = a.node.files.send_paths(&ib.id, &[src.clone()]).unwrap().remove(0);
        until("offer", || b.last_transfer().is_some_and(|x| x.id == t.id)).await;
        b.node.files.accept(&ia.id, &t.id).unwrap();
        until("received", || b.node.store.transfer(&ia.id, &t.id).unwrap().unwrap().status == "done").await;
        assert_eq!(std::fs::read(b.node.files.path_of(&ia.id, &t.id).unwrap()).unwrap(), data);

        // A call: datagrams carry the voice.
        a.node.voice.call(&ib.id).unwrap();
        until("ringing", || b.call_status(Status::Ringing)).await;
        b.node.voice.accept(crate::voice::AcceptMode::Hold).await.unwrap();
        until("active", || a.call_status(Status::Active) && b.call_status(Status::Active)).await;
        sleep(Duration::from_millis(1500)).await;
        {
            let p = b.played.lock().unwrap();
            let tail = &p[p.len().saturating_sub(24_000)..];
            let rms = (tail.iter().map(|s| s * s).sum::<f32>() / tail.len().max(1) as f32).sqrt();
            assert!(rms > 0.1, "B hears A (rms {rms})");
        }
        a.node.voice.hang_up();
        until("ended", || b.call_status(Status::Ended)).await;

        // A screen share, and remote control of it.
        let share = a.node.screen.start_share(&ib.id, ShareMode::Sharp, BITRATE_AUTO, false).await.unwrap();
        let id = share.id.clone();
        let view = |n: &TestNode, id: &str| n.node.screen.list().into_iter().find(|s| s.id == id);
        until("share offered", || view(&b, &id).is_some()).await;
        b.node.screen.watch(&id).unwrap();
        until("first frame", || b.node.screen.frame(&id, 0).is_some()).await;
        let seq = u32::from_le_bytes(b.node.screen.frame(&id, 0).unwrap()[0..4].try_into().unwrap());
        until("more frames", || b.node.screen.frame(&id, seq).is_some()).await;
        b.node.screen.request_control(&id).await.unwrap();
        until("control request", || view(&a, &id).is_some_and(|s| !s.control_requests.is_empty())).await;
        a.node.screen.answer_control_request(&ib.id, true).unwrap();
        until("B controls", || view(&b, &id).is_some_and(|s| s.control == crate::screen::ControlStatus::Active)).await;
        let input = vec![crate::control::InputEvent::Move { x: 0.5, y: 0.5 }];
        b.node.screen.control_input(&id, input.clone());
        until("input injected", || *a.input.events.lock().unwrap() == input).await;
        a.node.screen.stop_share();

        let st = s.node.disc.relay_stats().expect("relay on");
        assert_eq!(st.clients, 2);
        assert!(st.bytes > 2 << 20, "the file went through the relay: {st:?}");
        assert!(!s.inbox.lock().unwrap().iter().any(|m| m.text == "via the server"), "S only passes packets on");
        cleanup(&[&a, &b, &s], &[&src]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn impostor_is_rejected() {
        let (ia, ib) = (ident(3), ident(4));
        let a = start(cfg(29454, 29460), &ia, "A").await;
        // The impostor announces B's id but holds a different key.
        let mut fake = ident(5);
        fake.id = ib.id.clone();
        let evil = start(cfg(29454, 29460), &fake, "B (fake)").await;
        until("impostor discovered", || a.node.disc.is_online(&ib.id)).await;

        a.node.chat.send(&ib.id, "secret", None).unwrap();
        sleep(Duration::from_secs(4)).await;
        assert!(evil.inbox.lock().unwrap().is_empty(), "impostor must not receive messages");
        assert_eq!(a.node.store.pending(&ib.id).unwrap().len(), 1, "message stays queued");
        assert!(!a.node.transport.is_connected(&ib.id));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn group_chat_three_nodes_with_offline_member() {
        let (ia, ib, ic) = (ident(20), ident(21), ident(22));
        let a = start(cfg(36454, 36460), &ia, "A").await;
        let b = start(cfg(36454, 36460), &ib, "B").await;
        until("discovery", || a.node.disc.is_online(&ib.id) && b.node.disc.is_online(&ia.id)).await;

        // C isn't running yet.
        let members = vec![(ib.id.clone(), "B".to_string()), (ic.id.clone(), "C".to_string())];
        let g = a.node.groups.create("Team", "A", &members).unwrap();
        assert_eq!(g.members.len(), 3);
        until("B gets the group", || b.group_views.lock().unwrap().iter().any(|v| v.id == g.id && v.members.len() == 3)).await;

        let m1 = a.node.groups.send(&g.id, "hello team", None, vec![]).unwrap();
        assert_eq!((m1.recipients, m1.pending), (2, 2));
        until("B gets A's message", || b.group_msgs.lock().unwrap().iter().any(|m| m.text == "hello team" && m.sender == ia.id)).await;
        until("delivered to B", || a.group_msgs.lock().unwrap().iter().any(|m| m.id == m1.id && m.pending == 1)).await;
        b.node.groups.send(&g.id, "hi from B", None, vec![]).unwrap();
        until("A gets B's message", || a.group_msgs.lock().unwrap().iter().any(|m| m.text == "hi from B" && !m.outgoing)).await;

        // C comes online and catches up on the group and both messages.
        let c = start(cfg(36454, 36460), &ic, "C").await;
        until("C gets the group", || c.node.groups.list().unwrap().iter().any(|v| v.id == g.id && v.joined)).await;
        until("C gets both messages", || {
            let got = c.group_msgs.lock().unwrap();
            got.iter().any(|m| m.text == "hello team") && got.iter().any(|m| m.text == "hi from B")
        })
        .await;
        until("delivered to all", || a.node.store.group_message(&g.id, &m1.id).unwrap().unwrap().pending == 0).await;
        assert_eq!(c.node.groups.list().unwrap()[0].unread, 2);

        // B renames, C leaves: everyone converges.
        b.node.groups.rename(&g.id, "Team 2").unwrap();
        c.node.groups.leave(&g.id).unwrap();
        for n in [&a, &b] {
            until("converged", || {
                let v = n.node.groups.list().unwrap();
                v[0].name == "Team 2" && v[0].members.len() == 2 && !v[0].members.iter().any(|m| m.id == ic.id)
            })
            .await;
        }
        assert!(!c.node.groups.list().unwrap()[0].joined);
        // Messages after leaving don't go to C.
        let m2 = a.node.groups.send(&g.id, "C is gone", None, vec![]).unwrap();
        assert_eq!(m2.recipients, 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn group_file_pulled_by_two_members() {
        let (ia, ib, ic) = (ident(23), ident(24), ident(25));
        let a = start(cfg(37454, 37460), &ia, "A").await;
        let b = start(cfg(37454, 37460), &ib, "B").await;
        let c = start(cfg(37454, 37460), &ic, "C").await;
        until("discovery", || a.node.disc.is_online(&ib.id) && a.node.disc.is_online(&ic.id)).await;
        let members = vec![(ib.id.clone(), "B".to_string()), (ic.id.clone(), "C".to_string())];
        let g = a.node.groups.create("Team", "A", &members).unwrap();

        // Sent right away: the offer may beat the group to the members, and must wait, not fail.
        let (src, data) = test_file("group report.pdf", 3 << 20);
        let sent = a.node.files.send_to_group(&g.id, &[src.clone()]).unwrap();
        assert_eq!(sent.len(), 2);
        assert!(sent.iter().all(|t| t.id == sent[0].id && t.group_id == g.id));
        let id = sent[0].id.clone();
        for (n, from) in [(&b, &ia.id), (&c, &ia.id)] {
            until("offer", || n.last_transfer().is_some_and(|t| t.id == id && t.status == "offered" && t.group_id == g.id)).await;
            n.node.files.accept(from, &id).unwrap();
        }
        // Both download at the same time from the same sender.
        for n in [&b, &c] {
            until("received", || n.node.store.transfer(&ia.id, &id).unwrap().is_some_and(|t| t.status == "done")).await;
            assert_eq!(std::fs::read(n.node.files.path_of(&ia.id, &id).unwrap()).unwrap(), data);
        }
        for p in [&ib.id, &ic.id] {
            until("sender done", || a.node.store.transfer(p, &id).unwrap().unwrap().status == "done").await;
        }
        // Group files live in the group, not in the 1:1 chats.
        assert_eq!(a.node.store.group_transfers(&g.id).unwrap().len(), 2);
        assert!(a.node.store.transfers(&ib.id).unwrap().is_empty());
        assert_eq!(b.node.store.group_transfers(&g.id).unwrap().len(), 1);
        cleanup(&[&a, &b, &c], &[&src]);
    }

    fn rms_tail(n: &TestNode) -> f32 {
        let p = n.played.lock().unwrap();
        let tail = &p[p.len().saturating_sub(24_000)..];
        (tail.iter().map(|s| s * s).sum::<f32>() / tail.len().max(1) as f32).sqrt()
    }

    fn in_call_with(n: &TestNode, others: &[&str]) -> bool {
        n.node.voice.current().is_some_and(|c| {
            c.status == crate::voice::Status::Active
                && c.participants.len() == others.len()
                && others.iter().all(|o| c.participants.iter().any(|p| p.id == *o))
        })
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn group_call_three_way() {
        use crate::voice::Status;
        let (ia, ib, ic) = (ident(26), ident(27), ident(28));
        let a = start(cfg(38454, 38460), &ia, "A").await;
        let b = start(cfg(38454, 38460), &ib, "B").await;
        let c = start(cfg(38454, 38460), &ic, "C").await;
        until("discovery", || {
            [(&a, &ib.id), (&a, &ic.id), (&b, &ia.id), (&b, &ic.id), (&c, &ia.id), (&c, &ib.id)].iter().all(|(n, p)| n.node.disc.is_online(p))
        })
        .await;
        let members = vec![(ib.id.clone(), "B".to_string()), (ic.id.clone(), "C".to_string())];
        let g = a.node.groups.create("Team", "A", &members).unwrap();
        until("group synced", || b.node.groups.list().unwrap().len() == 1 && c.node.groups.list().unwrap().len() == 1).await;

        // A starts the call (alone at first); B and C ring.
        let started = a.node.voice.join_group(&g.id).await.unwrap();
        assert_eq!(started.status, Status::Active);
        assert!(started.participants.is_empty(), "alone until someone joins");
        until("B rings", || b.call_status(Status::Ringing)).await;
        until("C rings", || c.call_status(Status::Ringing)).await;
        assert_eq!(b.node.voice.state().waiting.unwrap().group_id.as_deref(), Some(g.id.as_str()));

        b.node.voice.accept(crate::voice::AcceptMode::Hold).await.unwrap();
        c.node.voice.join_group(&g.id).await.unwrap(); // joining from the group also answers the ring
        until("A with B and C", || in_call_with(&a, &[&ib.id, &ic.id])).await;
        until("B with A and C", || in_call_with(&b, &[&ia.id, &ic.id])).await;
        until("C with A and B", || in_call_with(&c, &[&ia.id, &ib.id])).await;
        assert!(a.node.voice.current().iter().chain(&b.node.voice.current()).all(|x| x.id == started.id));

        // Everyone hears the other two mixed together.
        sleep(Duration::from_millis(1500)).await;
        for (n, who) in [(&a, "A"), (&b, "B"), (&c, "C")] {
            let rms = rms_tail(n);
            assert!(rms > 0.1, "{who} hears audio (rms {rms})");
            let view = n.last_call().unwrap();
            assert!(view.participants.iter().all(|p| p.level > 0.0), "{who} hears both: {:?}", view.participants);
        }

        // C leaves: A and B carry on, and C sees the call is still going on.
        c.node.voice.hang_up();
        until("A and B only", || in_call_with(&a, &[&ib.id]) && in_call_with(&b, &[&ia.id])).await;
        assert!(c.node.voice.current().is_none());
        until("C sees the call", || c.node.voice.group_calls().iter().any(|x| x.group_id == g.id)).await;

        // A leaves too: B stays, alone, until hanging up.
        a.node.voice.hang_up();
        until("B alone", || in_call_with(&b, &[])).await;
        b.node.voice.hang_up();
        until("no calls listed", || c.node.voice.group_calls().is_empty()).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn group_calls_started_together_merge() {
        let (ia, ib) = (ident(29), ident(30));
        let a = start(cfg(39454, 39460), &ia, "A").await;
        let b = start(cfg(39454, 39460), &ib, "B").await;
        until("discovery", || a.node.disc.is_online(&ib.id) && b.node.disc.is_online(&ia.id)).await;
        let g = a.node.groups.create("Pair", "A", &[(ib.id.clone(), "B".to_string())]).unwrap();
        until("group synced", || b.node.groups.list().unwrap().len() == 1).await;

        // Both start a call before hearing of the other's.
        let (x, y) = tokio::join!(a.node.voice.join_group(&g.id), b.node.voice.join_group(&g.id));
        let (x, y) = (x.unwrap(), y.unwrap());
        let lower = x.id.clone().min(y.id.clone());
        until("merged", || {
            in_call_with(&a, &[&ib.id])
                && in_call_with(&b, &[&ia.id])
                && a.node.voice.current().unwrap().id == lower
                && b.node.voice.current().unwrap().id == lower
        })
        .await;
        sleep(Duration::from_millis(1500)).await;
        assert!(rms_tail(&a) > 0.1 && rms_tail(&b) > 0.1, "audio flows after merging");
    }

    fn frame_seq(n: &TestNode, id: &str) -> u32 {
        n.node.screen.frame(id, u32::MAX).map_or(0, |f| u32::from_le_bytes(f[0..4].try_into().unwrap()))
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn group_screen_share_and_takeover() {
        use crate::screen::Status;
        let (ia, ib, ic) = (ident(31), ident(32), ident(33));
        let a = start(cfg(40454, 40460), &ia, "A").await;
        let b = start(cfg(40454, 40460), &ib, "B").await;
        let c = start(cfg(40454, 40460), &ic, "C").await;
        until("discovery", || {
            [(&a, &ib.id), (&a, &ic.id), (&b, &ia.id), (&b, &ic.id), (&c, &ia.id), (&c, &ib.id)].iter().all(|(n, p)| n.node.disc.is_online(p))
        })
        .await;
        let members = vec![(ib.id.clone(), "B".to_string()), (ic.id.clone(), "C".to_string())];
        let g = a.node.groups.create("Team", "A", &members).unwrap();
        until("group synced", || b.node.groups.list().unwrap().len() == 1 && c.node.groups.list().unwrap().len() == 1).await;

        // A presents to the group; B and C both watch the same encoded stream.
        let share = a.node.screen.start_group_share(&g.id, ShareMode::Sharp, BITRATE_AUTO, false).await.unwrap();
        assert_eq!(share.group_id.as_deref(), Some(g.id.as_str()));
        for n in [&b, &c] {
            until("offered", || n.last_share().is_some_and(|s| s.id == share.id && s.status == Status::Offered && s.group_id.is_some())).await;
            n.node.screen.watch(&share.id).unwrap();
        }
        until("two viewers", || a.last_share().is_some_and(|s| s.viewers == 2)).await;
        until("frames at B and C", || frame_seq(&b, &share.id) > 10 && frame_seq(&c, &share.id) > 10).await;
        let encoded = a.node.screen.frames_encoded();
        let (fb, fc) = (frame_seq(&b, &share.id) as u64, frame_seq(&c, &share.id) as u64);
        assert!(fb + fc > encoded, "one encoder feeds both viewers (encoded {encoded}, B got {fb}, C got {fc})");

        // B takes over: A's share stops for everyone, B's is offered to A and C.
        let share_b = b.node.screen.start_group_share(&g.id, ShareMode::Sharp, BITRATE_AUTO, false).await.unwrap();
        until("A stopped", || {
            a.shares.lock().unwrap().iter().any(|s| s.id == share.id && s.status == Status::Ended && s.reason.as_deref() == Some("Someone else started presenting."))
        })
        .await;
        until("C sees A's end and B's offer", || {
            let l = c.node.screen.list();
            l.len() == 1 && l[0].id == share_b.id && l[0].peer_id == ib.id
        })
        .await;
        until("A is offered B's share", || a.node.screen.list().iter().any(|s| s.id == share_b.id && !s.outgoing)).await;
        b.node.screen.stop_share();
        until("all clear", || [&a, &b, &c].iter().all(|n| n.node.screen.list().is_empty())).await;
    }

    fn all_online(nodes: &[(&TestNode, &Identity)]) -> bool {
        nodes.iter().all(|(n, me)| nodes.iter().all(|(_, other)| other.id == me.id || n.node.disc.is_online(&other.id)))
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn voice_call_without_microphone() {
        use crate::voice::{AcceptMode, Status};
        let (ia, ib, ic) = (ident(34), ident(35), ident(36));
        let a = start(cfg(41454, 41460), &ia, "A").await;
        let b = start_with(cfg(41454, 41460), &ib, "B", false, false).await; // no microphone
        let c = start(cfg(41454, 41460), &ic, "C").await;
        until("discovery", || all_online(&[(&a, &ia), (&b, &ib), (&c, &ic)])).await;

        // 1:1: B can't send audio but stays in the call well past the timeout, and hears A.
        a.node.voice.call(&ib.id).unwrap();
        until("ringing", || b.node.voice.state().waiting.is_some()).await;
        b.node.voice.accept(AcceptMode::Hold).await.unwrap();
        until("active", || a.call_status(Status::Active) && b.node.voice.current().is_some_and(|x| x.status == Status::Active)).await;
        let past_timeout = crate::voice::GONE_TIMEOUT + Duration::from_secs(2);
        sleep(past_timeout).await;
        assert!(a.node.voice.current().is_some_and(|x| x.status == Status::Active), "A still in the call");
        assert!(b.node.voice.current().is_some_and(|x| x.status == Status::Active), "B still in the call");
        assert!(rms_tail(&b) > 0.1, "B hears A");
        let mic = |n: &TestNode| n.node.voice.state().active.and_then(|x| x.stats).map(|s| s.audio.mic_ok);
        assert_eq!(mic(&b), Some(false), "B is told there's no microphone");
        assert_eq!(mic(&a), Some(true));
        a.node.voice.hang_up();
        until("ended", || b.node.voice.current().is_none()).await;

        // Group: same, with three people.
        let members = vec![(ib.id.clone(), "B".to_string()), (ic.id.clone(), "C".to_string())];
        let g = a.node.groups.create("Team", "A", &members).unwrap();
        until("group synced", || b.node.groups.list().unwrap().len() == 1 && c.node.groups.list().unwrap().len() == 1).await;
        a.node.voice.join_group(&g.id).await.unwrap();
        until("B rings", || b.node.voice.state().waiting.is_some()).await;
        b.node.voice.join_group(&g.id).await.unwrap();
        c.node.voice.join_group(&g.id).await.unwrap();
        until("all in", || in_call_with(&a, &[&ib.id, &ic.id]) && in_call_with(&b, &[&ia.id, &ic.id]) && in_call_with(&c, &[&ia.id, &ib.id])).await;
        sleep(past_timeout).await;
        assert!(in_call_with(&a, &[&ib.id, &ic.id]) && in_call_with(&c, &[&ia.id, &ib.id]), "nobody dropped B");
        assert!(in_call_with(&b, &[&ia.id, &ic.id]));
        assert!(rms_tail(&b) > 0.1, "B hears the others");

        // If A drops B during a gap, B's keepalives bring B back into A's list.
        a.node.voice.drop_participant(&ib.id);
        assert!(!in_call_with(&a, &[&ib.id, &ic.id]));
        until("B back at A", || in_call_with(&a, &[&ib.id, &ic.id])).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn group_call_rings_once() {
        use crate::voice::{AcceptMode, Status};
        let (ia, ib, ic) = (ident(37), ident(38), ident(39));
        let a = start(cfg(42454, 42460), &ia, "A").await;
        let b = start(cfg(42454, 42460), &ib, "B").await;
        let c = start(cfg(42454, 42460), &ic, "C").await;
        until("discovery", || all_online(&[(&a, &ia), (&b, &ib), (&c, &ic)])).await;
        let members = vec![(ib.id.clone(), "B".to_string()), (ic.id.clone(), "C".to_string())];
        let g = a.node.groups.create("Team", "A", &members).unwrap();
        until("group synced", || b.node.groups.list().unwrap().len() == 1 && c.node.groups.list().unwrap().len() == 1).await;

        let ringing = |n: &TestNode| n.node.voice.state().waiting.is_some_and(|w| w.status == Status::Ringing);
        a.node.voice.join_group(&g.id).await.unwrap();
        until("B and C ring", || ringing(&b) && ringing(&c)).await;
        b.node.voice.decline().unwrap();
        c.node.voice.accept(AcceptMode::Hold).await.unwrap();
        until("A with C", || in_call_with(&a, &[&ic.id])).await;

        // C leaves. Neither B (declined) nor C (left) is rung again by the announcements,
        // but both can still see the call.
        c.node.voice.hang_up();
        until("A alone", || in_call_with(&a, &[])).await;
        for _ in 0..50 {
            assert!(!ringing(&b) && !ringing(&c), "rang again");
            sleep(Duration::from_millis(100)).await;
        }
        assert!(b.node.voice.group_calls().iter().any(|x| x.group_id == g.id));
        assert!(c.node.voice.group_calls().iter().any(|x| x.group_id == g.id));
        let logged = |n: &TestNode, outcome: &str| n.logs.lock().unwrap().iter().any(|e| e.group_id == g.id && e.outcome == outcome);
        assert!(logged(&b, "declined") && logged(&c, "answered"));

        // An explicit invite rings them again.
        a.node.voice.ring(&ic.id).await.unwrap();
        a.node.voice.ring(&ib.id).await.unwrap();
        until("both ring", || ringing(&b) && ringing(&c)).await;
        b.node.voice.accept(AcceptMode::Hold).await.unwrap();
        c.node.voice.join_group(&g.id).await.unwrap();
        until("all in", || in_call_with(&a, &[&ib.id, &ic.id]) && in_call_with(&b, &[&ia.id, &ic.id]) && in_call_with(&c, &[&ia.id, &ib.id])).await;
        assert!(a.node.voice.ring(&ib.id).await.is_err(), "already in the call");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn call_waiting_hold_swap_and_resume() {
        use crate::voice::{AcceptMode, Status};
        let (ia, ib, ic, id) = (ident(40), ident(41), ident(42), ident(43));
        let a = start(cfg(43454, 43460), &ia, "A").await;
        let b = start(cfg(43454, 43460), &ib, "B").await;
        let c = start(cfg(43454, 43460), &ic, "C").await;
        let d = start(cfg(43454, 43460), &id, "D").await;
        until("discovery", || all_online(&[(&a, &ia), (&b, &ib), (&c, &ic), (&d, &id)])).await;
        let active_with = |n: &TestNode, peer: &str| {
            n.node.voice.current().is_some_and(|x| x.status == Status::Active && x.peer_id == peer)
        };
        let held_with = |n: &TestNode, peer: &str| n.node.voice.state().held.is_some_and(|x| x.peer_id == peer);
        // `Some(true)`: everyone else holds my call; `None`: I'm not in a call.
        let held_by_all = |n: &TestNode| n.node.voice.current().map(|x| x.participants.iter().all(|p| p.held));
        let they_hold = |n: &TestNode| held_by_all(n) == Some(true);
        let they_dont = |n: &TestNode| held_by_all(n) == Some(false);

        // A and B talk.
        b.node.voice.call(&ia.id).unwrap();
        until("A rings", || a.node.voice.state().waiting.is_some()).await;
        a.node.voice.accept(AcceptMode::Hold).await.unwrap();
        until("A-B", || active_with(&a, &ib.id) && active_with(&b, &ia.id)).await;

        // C calls A: it waits. D calling now gets busy (A has a call and one ringing).
        c.node.voice.call(&ia.id).unwrap();
        until("C waiting at A", || a.node.voice.state().waiting.is_some_and(|w| w.peer_id == ic.id)).await;
        d.node.voice.call(&ia.id).unwrap();
        until("D busy", || d.last_call().is_some_and(|x| x.ended_reason.as_deref() == Some("They're on another call."))).await;

        // Hold & answer: A talks with C, B is on hold and told so.
        a.node.voice.accept(AcceptMode::Hold).await.unwrap();
        until("A-C, B held", || active_with(&a, &ic.id) && held_with(&a, &ib.id) && active_with(&c, &ia.id)).await;
        until("B sees hold", || they_hold(&b)).await;
        sleep(Duration::from_millis(1500)).await;
        assert!(rms_tail(&c) > 0.1, "C hears A");
        assert!(rms_tail(&b) < 0.05, "B hears nothing while held");
        sleep(crate::voice::GONE_TIMEOUT + Duration::from_secs(2)).await;
        assert!(held_with(&a, &ib.id) && active_with(&b, &ia.id), "a held call isn't dropped");

        // Swap: back to B; C is held.
        a.node.voice.swap().await.unwrap();
        until("swapped", || active_with(&a, &ib.id) && held_with(&a, &ic.id)).await;
        until("C sees hold, B doesn't", || they_hold(&c) && they_dont(&b)).await;

        // B hangs up: A goes back to C by itself, with audio.
        b.node.voice.hang_up();
        until("resumed C", || active_with(&a, &ic.id) && a.node.voice.state().held.is_none()).await;
        until("C not held", || they_dont(&c)).await;
        sleep(Duration::from_millis(1500)).await;
        assert!(rms_tail(&c) > 0.1, "C hears A again");

        // End & answer: D calls again; A ends C's call and takes D's.
        d.node.voice.call(&ia.id).unwrap();
        until("D waiting", || a.node.voice.state().waiting.is_some_and(|w| w.peer_id == id.id)).await;
        a.node.voice.accept(AcceptMode::End).await.unwrap();
        until("A-D", || active_with(&a, &id.id) && active_with(&d, &ia.id)).await;
        until("C ended", || c.node.voice.current().is_none()).await;
        assert!(a.node.voice.state().held.is_none());
        let outcomes: Vec<(String, String)> = a.logs.lock().unwrap().iter().map(|e| (e.peer_id.clone(), e.outcome.clone())).collect();
        assert!(outcomes.contains(&(ib.id.clone(), "answered".into())) && outcomes.contains(&(ic.id.clone(), "answered".into())), "{outcomes:?}");
        assert!(d.logs.lock().unwrap().iter().any(|e| e.outcome == "busy"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn missed_call_is_logged_and_unread() {
        let (ia, ib) = (ident(44), ident(45));
        let a = start(cfg(44454, 44460), &ia, "A").await;
        let b = start(cfg(44454, 44460), &ib, "B").await;
        until("discovery", || all_online(&[(&a, &ia), (&b, &ib)])).await;
        a.node.voice.call(&ib.id).unwrap();
        until("ringing", || b.node.voice.state().waiting.is_some()).await;
        until("no answer", || a.logs.lock().unwrap().iter().any(|e| e.outcome == "no_answer")).await;
        until("missed", || b.logs.lock().unwrap().iter().any(|e| e.outcome == "missed" && e.peer_id == ia.id && !e.read)).await;
        let log = b.node.store.call_log(Some(&ia.id), None).unwrap();
        assert_eq!(log.len(), 1);
        let unread = |n: &TestNode| n.node.peers().into_iter().find(|p| p.id == ia.id).map(|p| p.unread);
        assert_eq!(unread(&b), Some(1));
        b.node.store.mark_read(&ia.id).unwrap();
        assert_eq!(unread(&b), Some(0));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn invisible_peer_looks_offline_but_works() {
        use crate::voice::{AcceptMode, Status};
        let (ia, ib) = (ident(46), ident(47));
        let a = start(cfg(21454, 21460), &ia, "A").await;
        let b = start_with(cfg(21454, 21460), &ib, "B", true, true).await; // invisible
        until("discovery", || all_online(&[(&a, &ia), (&b, &ib)])).await;
        let shown = a.node.peers().into_iter().find(|p| p.id == ib.id).expect("B is listed");
        assert!(!shown.online, "B looks offline");
        assert_eq!(shown.version, None, "an invisible peer's version doesn't give it away");
        let seen = b.node.peers().into_iter().find(|p| p.id == ia.id).expect("B sees A");
        assert!(seen.online, "B sees A");
        assert_eq!(seen.version.as_deref(), Some(env!("CARGO_PKG_VERSION")), "A's version is shown");

        a.node.chat.send(&ib.id, "hello", None).unwrap();
        until("message delivered", || b.inbox.lock().unwrap().iter().any(|m| m.text == "hello")).await;
        a.node.voice.call(&ib.id).unwrap();
        until("ringing", || b.node.voice.state().waiting.is_some()).await;
        b.node.voice.accept(AcceptMode::Hold).await.unwrap();
        until("active", || a.call_status(Status::Active)).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn group_remove_member_and_waiting_for() {
        let (ia, ib, ic, ghost) = (ident(50), ident(51), ident(52), ident(53));
        let a = start(cfg(22454, 22460), &ia, "A").await;
        let b = start(cfg(22454, 22460), &ib, "B").await;
        let c = start(cfg(22454, 22460), &ic, "C").await;
        until("discovery", || all_online(&[(&a, &ia), (&b, &ib), (&c, &ic)])).await;
        // "Ghost" is an old identity that will never come online again.
        let members = [(ib.id.clone(), "B".to_string()), (ic.id.clone(), "C".into()), (ghost.id.clone(), "Old PC".into())];
        let g = a.node.groups.create("Team", "A", &members).unwrap();
        until("synced", || [&b, &c].iter().all(|n| n.node.groups.list().unwrap().len() == 1)).await;

        let m = a.node.groups.send(&g.id, "hello", None, vec![]).unwrap();
        until("B and C got it", || a.node.groups.waiting_for(&g.id, &m.id).unwrap() == vec![ghost.id.clone()]).await;

        // Removing the old identity clears the clock.
        a.node.groups.remove_member(&g.id, &ghost.id).unwrap();
        assert!(a.node.groups.waiting_for(&g.id, &m.id).unwrap().is_empty());
        assert_eq!(a.node.store.group_message(&g.id, &m.id).unwrap().unwrap().pending, 0);
        until("B sees the removal", || b.node.groups.list().unwrap()[0].members.len() == 3).await;

        // A removed member learns it and can't put themselves back.
        a.node.groups.remove_member(&g.id, &ic.id).unwrap();
        until("C learns", || !c.node.groups.list().unwrap()[0].joined).await;
        until("B learns", || !b.node.groups.list().unwrap()[0].members.iter().any(|mm| mm.id == ic.id)).await;
        let mut forged = c.node.groups.get(&g.id).unwrap();
        for mm in forged.members.iter_mut().filter(|mm| mm.id == ic.id) {
            mm.joined = true;
            mm.ts = now_ms() + 1000;
        }
        let r = b.node.groups.on_update(&ic.id, forged);
        assert!(matches!(r, crate::transport::Response::Error { .. }), "{r:?}");
        assert!(!b.node.groups.list().unwrap()[0].members.iter().any(|mm| mm.id == ic.id));
        assert!(a.node.groups.remove_member(&g.id, &ia.id).is_err(), "removing yourself is Leave");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn group_messages_pass_through_other_members() {
        let (ia, ib, ic, id, ie) = (ident(54), ident(55), ident(56), ident(57), ident(58));
        let a = start(cfg8(23454, 23470), &ia, "A").await;
        let b = start(cfg8(23454, 23470), &ib, "B").await;
        until("discovery", || all_online(&[(&a, &ia), (&b, &ib)])).await;
        let g = a.node.groups.create("Team", "A", &[(ib.id.clone(), "B".into()), (ic.id.clone(), "C".into())]).unwrap();
        until("B has the group", || b.node.groups.list().unwrap().len() == 1).await;
        let m = a.node.groups.send(&g.id, "for C, via B", None, vec![]).unwrap();
        until("B got it", || b.group_msgs.lock().unwrap().iter().any(|x| x.id == m.id)).await;

        // A stops sending (as if switched off). C comes online and gets A's message from B.
        a.node.groups.pause(true);
        let c = start(cfg8(23454, 23470), &ic, "C").await;
        until("C got it via B", || c.group_msgs.lock().unwrap().iter().any(|x| x.id == m.id && x.sender == ia.id && !x.outgoing)).await;
        assert_eq!(a.node.store.group_message(&g.id, &m.id).unwrap().unwrap().pending, 1, "A doesn't know yet");
        // When A is back, it learns C has it: the clock clears.
        a.node.groups.pause(false);
        until("A sees it delivered", || a.node.store.group_message(&g.id, &m.id).unwrap().unwrap().pending == 0).await;

        // Forged or altered messages are dropped.
        let mut bad = to_signed_for_test(&a, &g.id, &m.id);
        bad.text = "altered".into();
        bad.id = "x1".into();
        c.node.groups.on_messages(&ib.id, g.id.clone(), vec![bad.clone()]);
        bad.pk = hex::encode([7u8; 32]);
        c.node.groups.on_messages(&ib.id, g.id.clone(), vec![bad]);
        assert!(c.node.store.group_message(&g.id, "x1").unwrap().is_none());

        // New members: D gets the recent history, E (added without it) doesn't.
        b.node.groups.add_members(&g.id, &[(id.id.clone(), "D".into())], true).unwrap();
        b.node.groups.add_members(&g.id, &[(ie.id.clone(), "E".into())], false).unwrap();
        let d = start(cfg8(23454, 23470), &id, "D").await;
        let e = start(cfg8(23454, 23470), &ie, "E").await;
        until("D got the history", || d.group_msgs.lock().unwrap().iter().any(|x| x.id == m.id)).await;
        until("E is in", || e.node.groups.list().unwrap().first().is_some_and(|v| v.joined)).await;
        let later = c.node.groups.send(&g.id, "after E joined", None, vec![]).unwrap();
        until("E gets new messages", || e.group_msgs.lock().unwrap().iter().any(|x| x.id == later.id)).await;
        sleep(Duration::from_secs(3)).await;
        assert!(!e.group_msgs.lock().unwrap().iter().any(|x| x.id == m.id), "no history for E");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn group_resent_to_member_that_lost_it() {
        let (ia, ib) = (ident(59), ident(64));
        let a = start(cfg(24454, 24460), &ia, "A").await;
        let g = a.node.groups.create("Team", "A", &[(ib.id.clone(), "B".into())]).unwrap();
        // A believes B already has the group (as after B reinstalled with the same identity).
        let (_, version) = a.node.store.group_versioned(&g.id).unwrap().unwrap();
        a.node.store.set_sent_rev(&g.id, &ib.id, version).unwrap();
        let m = a.node.groups.send(&g.id, "still there?", None, vec![]).unwrap();
        let b = start(cfg(24454, 24460), &ib, "B").await;
        until("B gets group and message", || {
            b.node.groups.list().unwrap().len() == 1 && b.group_msgs.lock().unwrap().iter().any(|x| x.id == m.id)
        })
        .await;
    }

    fn to_signed_for_test(n: &TestNode, group_id: &str, id: &str) -> crate::group::SignedMsg {
        let m = n.node.store.group_message(group_id, id).unwrap().unwrap();
        crate::group::SignedMsg {
            id: m.id,
            sender: m.sender,
            ts: m.ts,
            text: m.text,
            pk: hex::encode(m.pk.unwrap()),
            sig: hex::encode(m.sig.unwrap()),
            reply_to: String::new(),
            mentions: vec![],
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn update_spreads_over_the_lan() {
        use crate::update::tests::{NEW, NEW_SIG};
        let (ia, ib, ic) = (ident(65), ident(66), ident(67));
        let a = start(cfg(25454, 25460), &ia, "A").await;
        let b = start(cfg(25454, 25460), &ib, "B").await;
        until("discovery", || all_online(&[(&a, &ia), (&b, &ib)])).await;

        // Someone loads the released installer (with its .sig next to it) on A.
        let dir = a.downloads.with_extension("seed");
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("Peeps_9.9.9_x64-setup.exe");
        std::fs::write(&exe, NEW).unwrap();
        assert!(a.node.updates.load_file(&exe).await.is_err(), "no .sig next to it");
        std::fs::write(dir.join("Peeps_9.9.9_x64-setup.exe.sig"), NEW_SIG).unwrap();
        let v = a.node.updates.load_file(&exe).await.unwrap();
        assert_eq!(v.held.as_deref(), Some("9.9.9"));

        // B fetches it from A, checks it and holds it; C, starting later, gets it too.
        until("B has it", || b.node.updates.view().held.as_deref() == Some("9.9.9")).await;
        assert_eq!(b.node.updates.view().from.as_deref(), Some(ia.id.as_str()));
        let c = start(cfg(25454, 25460), &ic, "C").await;
        until("C has it", || c.node.updates.view().held.as_deref() == Some("9.9.9")).await;
        let kept = std::fs::read(b.downloads.with_extension("updates").join("Peeps_9.9.9_x64-setup.exe")).unwrap();
        assert_eq!(kept, NEW);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
