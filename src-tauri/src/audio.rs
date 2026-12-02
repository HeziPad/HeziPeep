//! Voice audio pipeline, independent of sound devices.
//!
//! Capture: mono 48 kHz → echo cancel / noise suppress / gain (sonora, 10 ms frames)
//!          → Opus 20 ms frames → `send(seq, packet)`.
//! Playback: packets → adaptive jitter buffer → Opus decode (with FEC and loss concealment)
//!          → mono 48 kHz; the played audio is also fed to the echo canceller as reference.

use anyhow::{anyhow, Result};
use opus::{Application, Bitrate, Channels, Decoder, Encoder};
use sonora::config::{EchoCanceller, GainController2, NoiseSuppression};
use sonora::{AudioProcessing, Config, StreamConfig};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The microphone counts as not working if it delivered nothing for this long.
const MIC_STALL: Duration = Duration::from_secs(3);

pub const RATE: u32 = 48_000;
pub const FRAME_10MS: usize = 480;
pub const FRAME: usize = 960; // 20 ms
const MAX_PACKET: usize = 1000;

const MIN_TARGET: usize = 2; // 40 ms
const MAX_TARGET: usize = 6; // 120 ms
const CLEAN_FRAMES_TO_SHRINK: u32 = 500; // 10 s without loss
const REBUFFER_AFTER_MISSES: u32 = 10; // 200 ms

// ---------------------------------------------------------------------------
// Jitter buffer

#[derive(Debug, PartialEq, Eq)]
pub enum Slot {
    /// Not started yet: play silence.
    Silence,
    Packet(Vec<u8>),
    /// The frame is missing but the next packet carries FEC for it.
    Fec(Vec<u8>),
    /// Missing: conceal.
    Lost,
}

pub struct JitterBuffer {
    packets: BTreeMap<u32, Vec<u8>>,
    next: Option<u32>,
    started: bool,
    target: usize,
    misses: u32,
    clean: u32,
    pub lost: u64,
    pub played: u64,
}

impl Default for JitterBuffer {
    fn default() -> Self {
        Self { packets: BTreeMap::new(), next: None, started: false, target: MIN_TARGET, misses: 0, clean: 0, lost: 0, played: 0 }
    }
}

impl JitterBuffer {
    pub fn insert(&mut self, seq: u32, data: Vec<u8>) {
        if let Some(n) = self.next {
            if seq < n {
                return; // too late
            }
            if seq > n + 500 {
                // The sender restarted or we fell far behind: start over.
                self.reset();
            }
        }
        if self.packets.len() < 200 {
            self.packets.insert(seq, data);
        }
    }

    fn reset(&mut self) {
        self.packets.clear();
        self.next = None;
        self.started = false;
        self.misses = 0;
    }

    /// Buffered audio in milliseconds.
    pub fn delay_ms(&self) -> u32 {
        self.packets.len() as u32 * 20
    }

    pub fn target_ms(&self) -> u32 {
        self.target as u32 * 20
    }

    pub fn pop(&mut self) -> Slot {
        if !self.started {
            if self.packets.len() < self.target {
                return Slot::Silence;
            }
            self.started = true;
            self.next = self.packets.keys().next().copied();
        }
        let mut n = self.next.expect("started implies next");
        // Far more buffered than needed (e.g. after a burst): skip a frame to cut delay.
        if self.packets.len() > self.target + 3 {
            if let Some((k, _)) = self.packets.pop_first() {
                n = n.max(k + 1);
            }
        }
        self.next = Some(n + 1);
        self.played += 1;
        if let Some(d) = self.packets.remove(&n) {
            self.misses = 0;
            self.clean += 1;
            if self.clean >= CLEAN_FRAMES_TO_SHRINK && self.target > MIN_TARGET {
                self.target -= 1;
                self.clean = 0;
            }
            return Slot::Packet(d);
        }
        // Drop anything older than what we just played.
        while self.packets.first_key_value().is_some_and(|(k, _)| *k < n) {
            self.packets.pop_first();
        }
        self.lost += 1;
        self.clean = 0;
        self.misses += 1;
        if self.misses == 1 {
            self.target = (self.target + 1).min(MAX_TARGET);
        }
        if self.misses >= REBUFFER_AFTER_MISSES {
            self.reset();
            return Slot::Lost;
        }
        match self.packets.get(&(n + 1)) {
            Some(next) => Slot::Fec(next.clone()),
            None => Slot::Lost,
        }
    }
}

// ---------------------------------------------------------------------------
// Resampler (linear; good enough for voice between 44.1/48 kHz devices)

pub struct Resampler {
    step: f64,
    pos: f64,
    buf: VecDeque<f32>,
}

impl Resampler {
    pub fn new(from_rate: u32, to_rate: u32) -> Self {
        Self { step: from_rate as f64 / to_rate as f64, pos: 0.0, buf: VecDeque::new() }
    }

    pub fn push(&mut self, input: &[f32]) {
        self.buf.extend(input);
    }

    /// Produce as many output samples as the buffered input allows.
    pub fn drain_into(&mut self, out: &mut Vec<f32>) {
        while (self.pos as usize) + 1 < self.buf.len() {
            let i = self.pos as usize;
            let frac = (self.pos - i as f64) as f32;
            out.push(self.buf[i] * (1.0 - frac) + self.buf[i + 1] * frac);
            self.pos += self.step;
        }
        let used = (self.pos as usize).min(self.buf.len());
        self.buf.drain(..used);
        self.pos -= used as f64;
    }
}

// ---------------------------------------------------------------------------
// Engine

pub type SendFn = Box<dyn Fn(u32, &[u8]) + Send + Sync>;

struct CaptureState {
    pending: Vec<f32>,
    frame: Vec<f32>,
    encoder: Encoder,
    seq: u32,
    out: Vec<u8>,
}

/// Playback of one remote speaker.
struct Source {
    jitter: JitterBuffer,
    decoder: Decoder,
    pcm: VecDeque<f32>,
    /// Peak of the last decoded frame, 0..=1.
    level: f32,
}

impl Source {
    fn new() -> Result<Self> {
        Ok(Self {
            jitter: JitterBuffer::default(),
            decoder: Decoder::new(RATE, Channels::Mono).map_err(|e| anyhow!("opus: {e}"))?,
            pcm: VecDeque::with_capacity(4096),
            level: 0.0,
        })
    }

    /// Decode until at least `n` samples are buffered.
    fn fill(&mut self, n: usize) {
        while self.pcm.len() < n {
            let mut frame = [0f32; FRAME];
            let decoded = match self.jitter.pop() {
                Slot::Silence => Ok(FRAME),
                Slot::Packet(p) => self.decoder.decode_float(&p, &mut frame, false),
                Slot::Fec(next) => self.decoder.decode_float(&next, &mut frame, true),
                Slot::Lost => self.decoder.decode_float(&[], &mut frame, false),
            };
            if decoded.is_err() {
                frame.fill(0.0);
            }
            self.level = frame.iter().fold(0f32, |m, s| m.max(s.abs())).min(1.0);
            self.pcm.extend(frame);
        }
    }
}

struct PlayState {
    /// Remote speaker id → its playback.
    sources: HashMap<String, Source>,
    /// Mixed audio not yet given to the echo canceller (it takes 10 ms at a time).
    render: Vec<f32>,
    /// Speakers the user muted for themselves: still decoded (so they stay in step),
    /// not played.
    silenced: HashSet<String>,
}

/// Keep loud mixes from clipping harshly: linear up to 0.8, then a soft knee towards 1.
fn soft_clip(x: f32) -> f32 {
    const KNEE: f32 = 0.8;
    let a = x.abs();
    if a <= KNEE {
        x
    } else {
        x.signum() * (KNEE + (1.0 - KNEE) * ((a - KNEE) / (1.0 - KNEE)).tanh())
    }
}

/// Hands a call's processed microphone audio (10 ms chunks, after echo cancelling, silent
/// while muted) to a recording. Shared by every call; empty while nothing records.
#[derive(Default)]
pub struct MicTap {
    tx: Mutex<Option<(u64, std::sync::mpsc::SyncSender<Vec<f32>>)>>,
    next: AtomicU64,
}

impl MicTap {
    /// Send microphone audio to `tx` until `detach` with the returned token.
    pub fn attach(&self, tx: std::sync::mpsc::SyncSender<Vec<f32>>) -> u64 {
        let token = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        *self.tx.lock().unwrap() = Some((token, tx));
        token
    }

    /// Stop sending, unless someone else attached since.
    pub fn detach(&self, token: u64) {
        let mut tx = self.tx.lock().unwrap();
        if tx.as_ref().is_some_and(|(t, _)| *t == token) {
            *tx = None;
        }
    }

    pub fn send(&self, samples: &[f32]) {
        if let Some((_, tx)) = &*self.tx.lock().unwrap() {
            let _ = tx.try_send(samples.to_vec()); // the recording is behind: drop
        }
    }
}

pub struct Engine {
    capture: Mutex<CaptureState>,
    /// Where processed microphone audio also goes (a recording).
    tap: Option<Arc<MicTap>>,
    play: Mutex<PlayState>,
    apm: Option<Mutex<AudioProcessing>>,
    send: SendFn,
    pub muted: AtomicBool,
    /// Peak capture level of the last 20 ms, 0..=1000.
    mic_level: AtomicU32,
    /// No microphone could be opened: listen only.
    no_mic: AtomicBool,
    created: Instant,
    /// When the microphone last delivered audio.
    last_capture: Mutex<Option<Instant>>,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct Stats {
    pub loss_pct: f32,
    pub buffer_ms: u32,
    pub target_ms: u32,
    pub mic_level: f32,
    /// The microphone is delivering audio (false: none, or it stalled).
    pub mic_ok: bool,
}

impl Engine {
    /// `processing` turns on echo cancellation, noise suppression and gain control.
    pub fn new(processing: bool, send: SendFn) -> Result<Self> {
        let mut encoder = Encoder::new(RATE, Channels::Mono, Application::Voip).map_err(|e| anyhow!("opus: {e}"))?;
        encoder.set_bitrate(Bitrate::Bits(32_000)).map_err(|e| anyhow!("opus: {e}"))?;
        encoder.set_inband_fec(true).map_err(|e| anyhow!("opus: {e}"))?;
        encoder.set_packet_loss_perc(10).map_err(|e| anyhow!("opus: {e}"))?;
        let apm = processing.then(|| {
            let config = Config {
                echo_canceller: Some(EchoCanceller::default()),
                noise_suppression: Some(NoiseSuppression::default()),
                gain_controller2: Some(GainController2::default()),
                ..Default::default()
            };
            let mut apm = AudioProcessing::builder()
                .config(config)
                .capture_config(StreamConfig::new(RATE, 1))
                .render_config(StreamConfig::new(RATE, 1))
                .build();
            let _ = apm.set_stream_delay_ms(60);
            Mutex::new(apm)
        });
        Ok(Self {
            capture: Mutex::new(CaptureState { pending: Vec::with_capacity(4096), frame: Vec::with_capacity(FRAME), encoder, seq: 0, out: vec![0; MAX_PACKET] }),
            play: Mutex::new(PlayState { sources: HashMap::new(), render: Vec::with_capacity(4096), silenced: HashSet::new() }),
            apm,
            send,
            tap: None,
            muted: AtomicBool::new(false),
            mic_level: AtomicU32::new(0),
            no_mic: AtomicBool::new(false),
            created: Instant::now(),
            last_capture: Mutex::new(None),
        })
    }

    /// Also hand processed microphone audio to `tap`.
    pub fn with_tap(mut self, tap: Arc<MicTap>) -> Self {
        self.tap = Some(tap);
        self
    }

    /// There's no usable microphone; the call goes on listen-only.
    pub fn set_no_mic(&self) {
        self.no_mic.store(true, Ordering::Relaxed);
    }

    fn mic_ok(&self) -> bool {
        if self.no_mic.load(Ordering::Relaxed) {
            return false;
        }
        match *self.last_capture.lock().unwrap() {
            Some(t) => t.elapsed() < MIC_STALL,
            None => self.created.elapsed() < MIC_STALL,
        }
    }

    /// Feed microphone audio (mono, 48 kHz, any length).
    pub fn capture(&self, samples: &[f32]) {
        *self.last_capture.lock().unwrap() = Some(Instant::now());
        let mut st = self.capture.lock().unwrap();
        st.pending.extend_from_slice(samples);
        let mut processed = [0f32; FRAME_10MS];
        while st.pending.len() >= FRAME_10MS {
            let chunk: Vec<f32> = st.pending.drain(..FRAME_10MS).collect();
            match &self.apm {
                Some(apm) => {
                    if apm.lock().unwrap().process_capture_f32(&[&chunk], &mut [&mut processed]).is_err() {
                        processed.copy_from_slice(&chunk);
                    }
                }
                None => processed.copy_from_slice(&chunk),
            }
            if self.muted.load(Ordering::Relaxed) {
                processed.fill(0.0);
            }
            if let Some(t) = &self.tap {
                t.send(&processed);
            }
            st.frame.extend_from_slice(&processed);
            if st.frame.len() == FRAME {
                let peak = st.frame.iter().fold(0f32, |m, s| m.max(s.abs())).min(1.0);
                self.mic_level.store((peak * 1000.0) as u32, Ordering::Relaxed);
                let CaptureState { frame, encoder, out, seq, .. } = &mut *st;
                match encoder.encode_float(frame, out) {
                    Ok(n) => (self.send)(*seq, &out[..n]),
                    Err(e) => log::warn!("opus encode failed: {e}"),
                }
                *seq = seq.wrapping_add(1);
                frame.clear();
            }
        }
    }

    /// A packet arrived from the network from speaker `source`.
    pub fn receive(&self, source: &str, seq: u32, packet: &[u8]) {
        let mut st = self.play.lock().unwrap();
        if !st.sources.contains_key(source) {
            match Source::new() {
                Ok(s) => {
                    st.sources.insert(source.to_string(), s);
                }
                Err(e) => {
                    log::warn!("can't add speaker: {e:#}");
                    return;
                }
            }
        }
        if let Some(s) = st.sources.get_mut(source) {
            s.jitter.insert(seq, packet.to_vec());
        }
    }

    /// Stop playing a speaker who left.
    pub fn remove_source(&self, source: &str) {
        self.play.lock().unwrap().sources.remove(source);
    }

    /// Fill `out` with the mix of all speakers (mono, 48 kHz).
    /// Stop or start playing one speaker (only for us; they still hear us).
    pub fn set_silenced(&self, source: &str, silenced: bool) {
        let mut st = self.play.lock().unwrap();
        if silenced {
            st.silenced.insert(source.to_string());
        } else {
            st.silenced.remove(source);
        }
    }

    pub fn playout(&self, out: &mut [f32]) {
        let mut st = self.play.lock().unwrap();
        out.fill(0.0);
        let n = out.len();
        let PlayState { sources, silenced, .. } = &mut *st;
        let mut mixed = 0;
        for (id, src) in sources.iter_mut() {
            src.fill(n);
            let pcm = src.pcm.drain(..n);
            if silenced.contains(id) {
                continue;
            }
            mixed += 1;
            for (o, s) in out.iter_mut().zip(pcm) {
                *o += s;
            }
        }
        if mixed > 1 {
            out.iter_mut().for_each(|s| *s = soft_clip(*s));
        }
        // The echo canceller must hear exactly what the speakers play.
        if let Some(apm) = &self.apm {
            st.render.extend_from_slice(out);
            let mut apm = apm.lock().unwrap();
            let mut sink = [0f32; FRAME_10MS];
            let whole = st.render.len() / FRAME_10MS * FRAME_10MS;
            for chunk in st.render[..whole].chunks(FRAME_10MS) {
                let _ = apm.process_render_f32(&[chunk], &mut [&mut sink]);
            }
            st.render.drain(..whole);
        }
    }

    /// Combined stats over all speakers.
    pub fn stats(&self) -> Stats {
        let st = self.play.lock().unwrap();
        let (lost, played) = st.sources.values().fold((0, 0), |(l, p), s| (l + s.jitter.lost, p + s.jitter.played));
        Stats {
            loss_pct: if played > 0 { lost as f32 * 100.0 / played as f32 } else { 0.0 },
            buffer_ms: st.sources.values().map(|s| s.jitter.delay_ms()).max().unwrap_or(0),
            target_ms: st.sources.values().map(|s| s.jitter.target_ms()).max().unwrap_or(0),
            mic_level: self.mic_level.load(Ordering::Relaxed) as f32 / 1000.0,
            mic_ok: self.mic_ok(),
        }
    }

    /// Speaker id → how loud they are right now (0..=1).
    pub fn levels(&self) -> HashMap<String, f32> {
        self.play.lock().unwrap().sources.iter().map(|(k, s)| (k.clone(), s.level)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn p(n: u8) -> Vec<u8> {
        vec![n]
    }

    #[test]
    fn jitter_waits_then_plays_in_order() {
        let mut j = JitterBuffer::default();
        j.insert(11, p(11));
        assert_eq!(j.pop(), Slot::Silence, "waits for the target");
        j.insert(10, p(10)); // reordered
        assert_eq!(j.pop(), Slot::Packet(p(10)));
        assert_eq!(j.pop(), Slot::Packet(p(11)));
        j.insert(9, p(9)); // late: dropped
        j.insert(13, p(13));
        assert_eq!(j.pop(), Slot::Fec(p(13)), "12 missing, 13 has FEC for it");
        assert_eq!(j.pop(), Slot::Packet(p(13)));
        assert_eq!(j.pop(), Slot::Lost);
        assert!(j.target_ms() > 40, "losses grow the buffer");
    }

    #[test]
    fn jitter_rebuffers_after_long_gap_and_trims_backlog() {
        let mut j = JitterBuffer::default();
        j.insert(0, p(0));
        j.insert(1, p(1));
        assert_eq!(j.pop(), Slot::Packet(p(0)));
        assert_eq!(j.pop(), Slot::Packet(p(1)));
        for _ in 0..REBUFFER_AFTER_MISSES {
            j.pop();
        }
        assert_eq!(j.pop(), Slot::Silence, "rebuffering");
        // A burst of 20 packets arrives; the backlog is trimmed while playing.
        for s in 100..120 {
            j.insert(s, p(s as u8));
        }
        let mut played = 0;
        while let Slot::Packet(_) = j.pop() {
            played += 1;
        }
        assert!(played < 20, "some frames were skipped to reduce delay");
    }

    #[test]
    fn resampler_converts_rate() {
        let mut r = Resampler::new(44_100, 48_000);
        let mut out = Vec::new();
        for _ in 0..10 {
            r.push(&vec![0.5f32; 441]);
            r.drain_into(&mut out);
        }
        assert!((out.len() as i64 - 4800).abs() <= 2, "{}", out.len());
        assert!(out.iter().all(|s| (s - 0.5).abs() < 1e-6));
    }

    fn tone(n: usize, start: usize) -> Vec<f32> {
        // A "voice-like" signal: 300 Hz tone with a 4 Hz amplitude envelope.
        (start..start + n)
            .map(|i| {
                let t = i as f32 / RATE as f32;
                (t * 300.0 * std::f32::consts::TAU).sin() * 0.4 * (0.5 + 0.5 * (t * 4.0 * std::f32::consts::TAU).sin())
            })
            .collect()
    }

    fn rms(v: &[f32]) -> f32 {
        (v.iter().map(|s| s * s).sum::<f32>() / v.len().max(1) as f32).sqrt()
    }

    fn loopback(processing: bool, drop_every: Option<u32>) -> (Vec<f32>, Stats) {
        let rx: Arc<Mutex<Option<Arc<Engine>>>> = Arc::default();
        let r2 = rx.clone();
        let tx = Engine::new(processing, Box::new(move |seq, pkt| {
            if drop_every.is_some_and(|d| seq % d == d - 1) {
                return;
            }
            if let Some(e) = r2.lock().unwrap().as_ref() {
                e.receive("tx", seq, pkt);
            }
        }))
        .unwrap();
        let receiver = Arc::new(Engine::new(processing, Box::new(|_, _| {})).unwrap());
        *rx.lock().unwrap() = Some(receiver.clone());
        let mut played = Vec::new();
        let mut buf = vec![0f32; FRAME_10MS];
        for i in 0..300 {
            tx.capture(&tone(FRAME_10MS, i * FRAME_10MS));
            receiver.playout(&mut buf);
            played.extend_from_slice(&buf);
        }
        (played, receiver.stats())
    }

    #[test]
    fn opus_loopback_carries_audio() {
        let (played, stats) = loopback(false, None);
        let tail = &played[played.len() - RATE as usize..];
        assert!(rms(tail) > 0.1, "rms {}", rms(tail));
        assert_eq!(stats.loss_pct, 0.0);
    }

    #[test]
    fn survives_packet_loss() {
        let (played, stats) = loopback(false, Some(10));
        let tail = &played[played.len() - RATE as usize..];
        assert!(rms(tail) > 0.08, "rms {}", rms(tail));
        assert!(stats.loss_pct > 5.0 && stats.loss_pct < 15.0, "{}", stats.loss_pct);
    }

    #[test]
    fn processing_pipeline_runs() {
        let (played, _) = loopback(true, None);
        assert!(played.iter().all(|s| s.is_finite()));
    }

    #[test]
    fn mute_sends_silence() {
        let sent: Arc<Mutex<Vec<usize>>> = Arc::default();
        let s2 = sent.clone();
        let e = Engine::new(false, Box::new(move |_, pkt| s2.lock().unwrap().push(pkt.len()))).unwrap();
        e.muted.store(true, Ordering::Relaxed);
        for i in 0..20 {
            e.capture(&tone(FRAME_10MS, i * FRAME_10MS));
        }
        assert_eq!(sent.lock().unwrap().len(), 10, "keeps sending packets");
        assert_eq!(e.stats().mic_level, 0.0);
        assert!(e.stats().mic_ok, "muted is not broken");
    }

    #[test]
    fn reports_missing_microphone() {
        let e = Engine::new(false, Box::new(|_, _| {})).unwrap();
        assert!(e.stats().mic_ok, "grace period after starting");
        e.set_no_mic();
        assert!(!e.stats().mic_ok);
    }

    #[test]
    fn mixes_several_speakers() {
        // Two senders with different tones; one receiver plays both at once.
        let receiver = Arc::new(Engine::new(false, Box::new(|_, _| {})).unwrap());
        let senders: Vec<Engine> = ["a", "b"]
            .into_iter()
            .map(|name| {
                let r = receiver.clone();
                Engine::new(false, Box::new(move |seq, pkt| r.receive(name, seq, pkt))).unwrap()
            })
            .collect();
        let mut played = Vec::new();
        let mut buf = vec![0f32; FRAME_10MS];
        for i in 0..300 {
            senders[0].capture(&tone(FRAME_10MS, i * FRAME_10MS));
            senders[1].capture(&tone(FRAME_10MS, i * FRAME_10MS + 7919));
            receiver.playout(&mut buf);
            played.extend_from_slice(&buf);
        }
        let tail = &played[played.len() - RATE as usize..];
        assert!(rms(tail) > 0.12, "both voices are heard: rms {}", rms(tail));
        assert!(tail.iter().all(|s| s.abs() <= 1.0), "no clipping beyond full scale");
        let levels = receiver.levels();
        assert_eq!(levels.len(), 2);
        assert!(levels.values().all(|l| *l > 0.0));

        receiver.remove_source("a");
        assert_eq!(receiver.levels().len(), 1);
    }

    #[test]
    fn muted_speaker_is_not_played() {
        let receiver = Arc::new(Engine::new(false, Box::new(|_, _| {})).unwrap());
        let r = receiver.clone();
        let sender = Engine::new(false, Box::new(move |seq, pkt| r.receive("a", seq, pkt))).unwrap();
        let mut buf = vec![0f32; FRAME_10MS];
        let mut run = |frames: usize, from: usize| {
            let mut played = Vec::new();
            for i in from..from + frames {
                sender.capture(&tone(FRAME_10MS, i * FRAME_10MS));
                receiver.playout(&mut buf);
                played.extend_from_slice(&buf);
            }
            rms(&played[played.len() / 2..])
        };
        assert!(run(200, 0) > 0.05, "heard");
        receiver.set_silenced("a", true);
        assert!(run(100, 200) < 0.001, "muted for us");
        receiver.set_silenced("a", false);
        assert!(run(100, 300) > 0.05, "heard again, without a gap to catch up");
    }

    #[test]
    fn soft_clip_is_gentle() {
        assert_eq!(soft_clip(0.5), 0.5);
        assert!(soft_clip(3.0) <= 1.0 && soft_clip(3.0) > 0.95);
        assert!(soft_clip(0.9) < 0.9 && soft_clip(0.9) > 0.8, "compressed above the knee");
        assert_eq!(soft_clip(-3.0), -soft_clip(3.0));
    }
}
