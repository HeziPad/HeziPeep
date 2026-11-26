//! Wires identity, discovery, transport and chat together.

use crate::chat::{Chat, OnMessage};
use crate::discovery::{self, Discovery, Via};
use crate::capture::ScreenSource;
use crate::devices::AudioBackend;
use crate::screen::{Screen, ShareView};
use crate::files::Files;
use crate::voice::{CallView, Devices, Voice};
use crate::identity::Identity;
use crate::settings::Settings;
use crate::store::{now_ms, Message, Store, Transfer};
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
    pub files: Files,
    pub voice: Voice,
    pub screen: Screen,
    pub store: Arc<Store>,
}

/// Platform media: sound devices and screen capture.
pub struct Media {
    pub audio: Arc<dyn AudioBackend>,
    pub screen: Arc<dyn ScreenSource>,
}

/// Callbacks into the UI.
pub struct Events {
    pub on_peers: Box<dyn Fn(Vec<PeerView>) + Send + Sync>,
    pub on_message: Box<dyn Fn(&Message) + Send + Sync>,
    pub on_transfer: Box<dyn Fn(&Transfer) + Send + Sync>,
    pub on_call: Box<dyn Fn(&CallView) + Send + Sync>,
    pub on_share: Box<dyn Fn(&ShareView) + Send + Sync>,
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
        download_dir: PathBuf,
        media: Media,
        events: Events,
    ) -> Result<Self> {
        let Events { on_peers, on_message, on_transfer, on_call, on_share } = events;
        let Media { audio, screen: screen_source } = media;
        let devices = Devices {
            input: settings.input_device.clone(),
            output: settings.output_device.clone(),
            processing: settings.voice_processing,
        };
        let creds = tls::Credentials::new(&identity.key)?;
        let transport = Transport::bind(cfg.quic_base_port, cfg.quic_port_span, identity.id.clone(), creds, store.clone())?;
        let s = store.clone();
        let disc = Discovery::start(cfg.discovery, identity.id.clone(), transport.port(), settings, move |peers| {
            on_peers(peer_views(peers, &s))
        })
        .await?;
        let on_message: OnMessage = Arc::from(on_message);
        let chat = Chat::new(store.clone(), transport.clone(), disc.clone(), on_message);
        let files = Files::new(store.clone(), transport.clone(), disc.clone(), download_dir, Arc::from(on_transfer));
        let voice = Voice::new(transport.clone(), audio, devices, Arc::from(on_call));
        let screen = Screen::new(transport.clone(), screen_source, Arc::from(on_share));
        let (c, f, v, sc) = (chat.clone(), files.clone(), voice.clone(), screen.clone());
        let sc2 = screen.clone();
        let screen_stream: StreamHandler = Arc::new(move |from, send, recv| Box::pin(sc2.clone().serve(from, send, recv)));
        let v2 = voice.clone();
        let datagrams: DatagramHandler = Arc::new(move |from, d| v2.on_datagram(from, d));
        let f2 = files.clone();
        let file_stream: StreamHandler = Arc::new(move |from, send, recv| Box::pin(f2.clone().serve(from, send, recv)));
        transport.start(
            disc.clone(),
            Arc::new(move |from, req| match req {
                Request::Chat { id, ts, text } => c.receive(&from, id, ts, text),
                Request::FileOffer { id, name, size } => f.receive_offer(&from, id, name, size),
                Request::FileCancel { id, declined } => f.receive_cancel(&from, &id, declined),
                Request::CallInvite { id } => v.on_invite(&from, id),
                Request::CallAnswer { id, accept } => v.on_answer(&from, id, accept),
                Request::CallEnd { id } => v.on_end(&from, &id),
                Request::ScreenOffer { id } => sc.on_offer(&from, id),
                Request::ScreenStop { id } => sc.on_stop(&from, &id),
                Request::ScreenPing { id } => sc.on_ping(&from, &id),
            }),
            HashMap::from([(transport::KIND_FILE, file_stream), (transport::KIND_SCREEN, screen_stream)]),
            datagrams,
        );
        chat.start();
        files.start();
        voice.start();
        screen.start();
        Ok(Self { disc, transport, chat, files, voice, screen, store })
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
        let id = Identity::load_or_create(&dir).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        id
    }

    struct TestNode {
        node: Node,
        inbox: Arc<Mutex<Vec<Message>>>,
        transfers: Arc<Mutex<Vec<Transfer>>>,
        calls: Arc<Mutex<Vec<CallView>>>,
        shares: Arc<Mutex<Vec<ShareView>>>,
        played: Arc<Mutex<Vec<f32>>>,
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
            let (s2, played) = (stop.clone(), self.played.clone());
            std::thread::spawn(move || {
                let mut n = 0usize;
                let mut out = vec![0f32; FRAME_10MS];
                while !s2.load(std::sync::atomic::Ordering::SeqCst) {
                    let mic: Vec<f32> = (n..n + FRAME_10MS)
                        .map(|i| (i as f32 / RATE as f32 * 440.0 * std::f32::consts::TAU).sin() * 0.3)
                        .collect();
                    n += FRAME_10MS;
                    engine.capture(&mic);
                    engine.playout(&mut out);
                    played.lock().unwrap().extend_from_slice(&out);
                    std::thread::sleep(Duration::from_millis(10));
                }
            });
            Ok(Box::new(FakeGuard(stop)))
        }
    }

    async fn start(c: Config, id: &Identity, name: &str) -> TestNode {
        let inbox = Arc::new(Mutex::new(Vec::new()));
        let transfers = Arc::new(Mutex::new(Vec::new()));
        let calls = Arc::new(Mutex::new(Vec::new()));
        let played = Arc::new(Mutex::new(Vec::new()));
        let shares = Arc::new(Mutex::new(Vec::new()));
        let (i, t, cl, sh) = (inbox.clone(), transfers.clone(), calls.clone(), shares.clone());
        let settings = Settings { display_name: name.into(), voice_processing: false, ..Settings::default() };
        let downloads = std::env::temp_dir().join(format!("heziboop-dl-{}-{}", std::process::id(), id.id));
        let _ = std::fs::remove_dir_all(&downloads);
        let events = Events {
            on_peers: Box::new(|_| {}),
            on_message: Box::new(move |m| i.lock().unwrap().push(m.clone())),
            on_transfer: Box::new(move |x| t.lock().unwrap().push(x.clone())),
            on_call: Box::new(move |x| cl.lock().unwrap().push(x.clone())),
            on_share: Box::new(move |x| sh.lock().unwrap().push(x.clone())),
        };
        let media = Media { audio: Arc::new(FakeAudio { played: played.clone() }), screen: Arc::new(crate::capture::FakeSource) };
        let node = Node::start(c, id, Arc::new(Store::memory()), settings, downloads.clone(), media, events).await.unwrap();
        TestNode { node, inbox, transfers, calls, shares, played, downloads }
    }

    fn test_file(name: &str, len: usize) -> (PathBuf, Vec<u8>) {
        let dir = std::env::temp_dir().join(format!("heziboop-src-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let data: Vec<u8> = (0..len).map(|i| (i * 7 + i / 251) as u8).collect();
        let p = dir.join(name);
        std::fs::write(&p, &data).unwrap();
        (p, data)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn file_transfer_accept_decline_and_resume() {
        let (ia, ib) = (ident(6), ident(7));
        let a = start(cfg(50454, 50460), &ia, "A").await;
        let b = start(cfg(50454, 50460), &ib, "B").await;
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
        let a = start(cfg(51454, 51460), &ia, "A").await;
        let b = start(cfg(51454, 51460), &ib, "B").await;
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
        let a = start(cfg(52454, 52460), &ia, "A").await;
        let b = start(cfg(52454, 52460), &ib, "B").await;
        let c = start(cfg(52454, 52460), &ic, "C").await;
        until("discovery", || a.node.disc.is_online(&ib.id) && c.node.disc.is_online(&ib.id) && b.node.disc.is_online(&ia.id)).await;

        // Declined call.
        a.node.voice.call(&ib.id).unwrap();
        until("ringing at B", || b.call_status(Status::Ringing)).await;
        b.node.voice.decline().unwrap();
        until("declined at A", || a.last_call().is_some_and(|x| x.status == Status::Ended && x.ended_reason.as_deref() == Some("They declined."))).await;

        // Answered call carries audio both ways.
        a.node.voice.call(&ib.id).unwrap();
        until("ringing again", || b.call_status(Status::Ringing)).await;
        b.node.voice.accept().await.unwrap();
        until("active at A", || a.call_status(Status::Active)).await;
        until("active at B", || b.call_status(Status::Active)).await;
        assert!(a.node.voice.call(&ic.id).is_err(), "one call at a time");

        // C calling B gets a busy signal.
        c.node.voice.call(&ib.id).unwrap();
        until("busy", || c.last_call().is_some_and(|x| x.ended_reason.as_deref() == Some("They're on another call."))).await;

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

    #[tokio::test(flavor = "multi_thread")]
    async fn screen_share_end_to_end() {
        use crate::screen::Status;
        let (ia, ib) = (ident(13), ident(14));
        let a = start(cfg(53454, 53460), &ia, "A").await;
        let b = start(cfg(53454, 53460), &ib, "B").await;
        until("discovery", || a.node.disc.is_online(&ib.id) && b.node.disc.is_online(&ia.id)).await;

        let share = a.node.screen.start_share(&ib.id).await.unwrap();
        assert_eq!(share.status, Status::Sharing);
        assert!(a.node.screen.start_share(&ib.id).await.is_err(), "one share at a time");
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
        let share2 = a.node.screen.start_share(&ib.id).await.unwrap();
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
        let a = start(cfg(54454, 54460), &ia, "A").await;
        let b = start(cfg(54454, 54460), &ib, "B").await;
        until("discovery", || a.node.disc.is_online(&ib.id) && b.node.disc.is_online(&ia.id)).await;

        // Call + screen share running for the whole test.
        a.node.voice.call(&ib.id).unwrap();
        until("ringing", || b.call_status(VS::Ringing)).await;
        b.node.voice.accept().await.unwrap();
        until("call active", || a.call_status(VS::Active) && b.call_status(VS::Active)).await;
        let share = a.node.screen.start_share(&ib.id).await.unwrap();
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
                    ca.send(&idb, &format!("a{i}")).unwrap();
                    if i % 20 == 0 {
                        tokio::task::yield_now().await;
                    }
                }
            }),
            tokio::spawn(async move {
                for i in 0..200 {
                    cb.send(&ida, &format!("b{i}")).unwrap();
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
    /// Run with: HEZIBOOP_SOAK_SECS=300 cargo test soak -- --ignored --nocapture
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    #[ignore]
    async fn soak_memory() {
        use crate::voice::Status as VS;
        let secs: u64 = std::env::var("HEZIBOOP_SOAK_SECS").ok().and_then(|v| v.parse().ok()).unwrap_or(90);
        let (ia, ib) = (ident(17), ident(18));
        let a = start(cfg(55454, 55460), &ia, "A").await;
        let b = start(cfg(55454, 55460), &ib, "B").await;
        until("discovery", || a.node.disc.is_online(&ib.id)).await;
        a.node.voice.call(&ib.id).unwrap();
        until("ringing", || b.call_status(VS::Ringing)).await;
        b.node.voice.accept().await.unwrap();
        let share = a.node.screen.start_share(&ib.id).await.unwrap();
        until("offer", || b.node.screen.list().iter().any(|s| s.id == share.id)).await;
        b.node.screen.watch(&share.id).unwrap();

        let mut samples = Vec::new();
        let t0 = std::time::Instant::now();
        let mut i = 0u64;
        while t0.elapsed() < Duration::from_secs(secs) {
            a.node.chat.send(&ib.id, &format!("soak {i}")).unwrap();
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
