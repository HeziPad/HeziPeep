//! Sound shared along with a screen: what the sharing PC plays (all of it: video,
//! music, and also a call's voices), as stereo Opus.
//!
//! Capture: Windows = WASAPI loopback of the default speakers (cpal opens an output
//! device as an input stream in loopback mode); Linux = a PipeWire stream on the default
//! speakers' monitor. Frames are 20 ms of interleaved stereo at 48 kHz.
//! Playback: packets → `audio::JitterBuffer` (FEC, loss concealment) → Opus → a cpal
//! output stream on the speakers chosen in Settings.

use crate::audio::{JitterBuffer, Resampler, Slot, RATE};
use anyhow::{anyhow, bail, Result};
use opus::{Application, Bitrate, Channels, Decoder, Encoder};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

pub const CHANNELS: usize = 2;
/// 20 ms per channel.
pub const FRAME: usize = 960;
pub const FRAME_SAMPLES: usize = FRAME * CHANNELS;
const BITRATE: i32 = 128_000;
const MAX_PACKET: usize = 4000;
/// Captured frames waiting for the encoder (older ones are dropped beyond this).
const CAPTURE_QUEUE: usize = 25;

/// A running capture of this PC's sound. Dropping it stops capturing.
pub struct SoundCapture {
    /// 20 ms frames of interleaved stereo at 48 kHz.
    pub frames: mpsc::Receiver<Vec<f32>>,
    pub _stop: Box<dyn Send>,
}

/// Where shared sound comes from and where it is played (real devices, or fakes in tests).
pub trait SoundBackend: Send + Sync {
    /// Start capturing what this PC plays.
    fn capture(&self) -> Result<SoundCapture>;
    /// Play `player` on `output` (device id; "" = default) until the guard is dropped.
    fn play(&self, output: &str, player: Arc<Player>) -> Result<Box<dyn Send>>;
}

/// Cuts any-size chunks of interleaved stereo into 20 ms frames.
pub struct Framer {
    buf: Vec<f32>,
    tx: mpsc::Sender<Vec<f32>>,
}

impl Framer {
    pub fn new() -> (Self, mpsc::Receiver<Vec<f32>>) {
        let (tx, rx) = mpsc::channel(CAPTURE_QUEUE);
        (Self { buf: Vec::with_capacity(FRAME_SAMPLES * 2), tx }, rx)
    }

    pub fn push(&mut self, stereo: &[f32]) {
        self.buf.extend_from_slice(stereo);
        while self.buf.len() >= FRAME_SAMPLES {
            let rest = self.buf.split_off(FRAME_SAMPLES);
            let frame = std::mem::replace(&mut self.buf, rest);
            let _ = self.tx.try_send(frame); // the encoder is behind: drop
        }
    }
}

/// Turns interleaved frames of any channel count and rate into stereo at 48 kHz.
#[cfg_attr(not(windows), allow(dead_code))]
pub struct ToStereo48 {
    channels: usize,
    resample: Option<(Resampler, Resampler)>,
    l: Vec<f32>,
    r: Vec<f32>,
    out_l: Vec<f32>,
    out_r: Vec<f32>,
    out: Vec<f32>,
}

#[cfg_attr(not(windows), allow(dead_code))]
impl ToStereo48 {
    pub fn new(channels: usize, rate: u32) -> Self {
        Self {
            channels: channels.max(1),
            resample: (rate != RATE).then(|| (Resampler::new(rate, RATE), Resampler::new(rate, RATE))),
            l: Vec::new(),
            r: Vec::new(),
            out_l: Vec::new(),
            out_r: Vec::new(),
            out: Vec::new(),
        }
    }

    pub fn convert(&mut self, input: impl Iterator<Item = f32>) -> &[f32] {
        let ch = self.channels;
        self.l.clear();
        self.r.clear();
        let mut frame = Vec::with_capacity(ch);
        for s in input {
            frame.push(s);
            if frame.len() == ch {
                self.l.push(frame[0]);
                self.r.push(if ch > 1 { frame[1] } else { frame[0] });
                frame.clear();
            }
        }
        let (l, r) = match &mut self.resample {
            Some((rl, rr)) => {
                rl.push(&self.l);
                rr.push(&self.r);
                self.out_l.clear();
                self.out_r.clear();
                rl.drain_into(&mut self.out_l);
                rr.drain_into(&mut self.out_r);
                (&self.out_l, &self.out_r)
            }
            None => (&self.l, &self.r),
        };
        self.out.clear();
        for (a, b) in l.iter().zip(r.iter()) {
            self.out.push(*a);
            self.out.push(*b);
        }
        &self.out
    }
}

/// Stereo Opus for music and video sound.
pub struct SoundEncoder {
    enc: Encoder,
    out: Vec<u8>,
}

impl SoundEncoder {
    pub fn new() -> Result<Self> {
        let mut enc = Encoder::new(RATE, Channels::Stereo, Application::Audio).map_err(|e| anyhow!("opus: {e}"))?;
        enc.set_bitrate(Bitrate::Bits(BITRATE)).map_err(|e| anyhow!("opus: {e}"))?;
        enc.set_inband_fec(true).map_err(|e| anyhow!("opus: {e}"))?;
        enc.set_packet_loss_perc(5).map_err(|e| anyhow!("opus: {e}"))?;
        Ok(Self { enc, out: vec![0; MAX_PACKET] })
    }

    /// Encode one 20 ms frame (`FRAME_SAMPLES` interleaved samples).
    pub fn encode(&mut self, frame: &[f32]) -> Result<Vec<u8>> {
        let n = self.enc.encode_float(frame, &mut self.out).map_err(|e| anyhow!("opus: {e}"))?;
        Ok(self.out[..n].to_vec())
    }
}

/// Plays one share's sound: packets in, interleaved stereo 48 kHz out.
pub struct Player {
    state: Mutex<PlayerState>,
    /// Volume 0..=1, as f32 bits.
    volume: AtomicU32,
    last_packet: Mutex<Instant>,
}

struct PlayerState {
    jitter: JitterBuffer,
    decoder: Decoder,
    pcm: VecDeque<f32>,
}

impl Player {
    pub fn new(volume: f32) -> Result<Self> {
        Ok(Self {
            state: Mutex::new(PlayerState {
                jitter: JitterBuffer::default(),
                decoder: Decoder::new(RATE, Channels::Stereo).map_err(|e| anyhow!("opus: {e}"))?,
                pcm: VecDeque::with_capacity(FRAME_SAMPLES * 4),
            }),
            volume: AtomicU32::new(volume.clamp(0.0, 1.0).to_bits()),
            last_packet: Mutex::new(Instant::now()),
        })
    }

    pub fn receive(&self, seq: u32, packet: &[u8]) {
        self.state.lock().unwrap().jitter.insert(seq, packet.to_vec());
        *self.last_packet.lock().unwrap() = Instant::now();
    }

    pub fn set_volume(&self, v: f32) {
        self.volume.store(v.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }

    /// Time since the last packet (the sharer turned sound off, or left).
    pub fn idle(&self) -> Duration {
        self.last_packet.lock().unwrap().elapsed()
    }

    /// Fill `out` (interleaved stereo, 48 kHz).
    pub fn pull(&self, out: &mut [f32]) {
        let vol = f32::from_bits(self.volume.load(Ordering::Relaxed));
        let mut st = self.state.lock().unwrap();
        let PlayerState { jitter, decoder, pcm } = &mut *st;
        while pcm.len() < out.len() {
            let mut frame = [0f32; FRAME_SAMPLES];
            let r = match jitter.pop() {
                Slot::Silence => Ok(FRAME),
                Slot::Packet(p) => decoder.decode_float(&p, &mut frame, false),
                Slot::Fec(next) => decoder.decode_float(&next, &mut frame, true),
                Slot::Lost => decoder.decode_float(&[], &mut frame, false),
            };
            if r.is_err() {
                frame.fill(0.0);
            }
            pcm.extend(frame);
        }
        let n = out.len();
        for (o, s) in out.iter_mut().zip(pcm.drain(..n)) {
            *o = s * vol;
        }
    }
}

/// The real devices.
pub struct SystemSound;

impl SoundBackend for SystemSound {
    fn capture(&self) -> Result<SoundCapture> {
        #[cfg(windows)]
        return windows_loopback();
        #[cfg(target_os = "linux")]
        return linux_impl::capture();
        #[cfg(not(any(windows, target_os = "linux")))]
        bail!("Sharing sound isn't supported on this system yet.")
    }

    fn play(&self, output: &str, player: Arc<Player>) -> Result<Box<dyn Send>> {
        let output = output.to_string();
        on_device_thread("hezipeep-share-sound", move || open_player(&output, player))
    }
}

/// Run `open` on its own thread and keep what it returns (cpal streams aren't `Send`)
/// until the returned guard is dropped.
fn on_device_thread<T: 'static>(name: &str, open: impl FnOnce() -> Result<T> + Send + 'static) -> Result<Box<dyn Send>> {
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<()>>();
    let (stop_tx, stop_rx) = std::sync::mpsc::channel::<()>();
    std::thread::Builder::new().name(name.into()).spawn(move || match open() {
        Ok(streams) => {
            let _ = ready_tx.send(Ok(()));
            let _ = stop_rx.recv(); // returns when the guard is dropped
            drop(streams);
        }
        Err(e) => {
            let _ = ready_tx.send(Err(e));
        }
    })?;
    ready_rx.recv_timeout(Duration::from_secs(10)).map_err(|_| anyhow!("The sound device didn't respond."))??;
    Ok(Box::new(stop_tx))
}

fn open_player(output: &str, player: Arc<Player>) -> Result<cpal::Stream> {
    use cpal::traits::StreamTrait;
    use cpal::SampleFormat;
    let dev = crate::devices::pick(output, false)?;
    let (cfg, fmt) = crate::devices::choose_config(&dev, false).map_err(|e| anyhow!("Can't use the speakers: {e}"))?;
    log::info!("share sound on {dev}: {} Hz x{} {fmt:?}", cfg.sample_rate, cfg.channels);
    let stream = match fmt {
        SampleFormat::F32 => build_player::<f32>(&dev, cfg, player),
        SampleFormat::I16 => build_player::<i16>(&dev, cfg, player),
        SampleFormat::U16 => build_player::<u16>(&dev, cfg, player),
        SampleFormat::I32 => build_player::<i32>(&dev, cfg, player),
        other => bail!("Unsupported speaker format {other:?}."),
    }?;
    stream.play()?;
    Ok(stream)
}

fn build_player<T>(dev: &cpal::Device, cfg: cpal::StreamConfig, player: Arc<Player>) -> Result<cpal::Stream>
where
    T: cpal::SizedSample + cpal::FromSample<f32>,
{
    use cpal::traits::DeviceTrait;
    let ch = cfg.channels.max(1) as usize;
    let mut resample = (cfg.sample_rate != RATE).then(|| (Resampler::new(RATE, cfg.sample_rate), Resampler::new(RATE, cfg.sample_rate)));
    let (mut l, mut r): (VecDeque<f32>, VecDeque<f32>) = (VecDeque::new(), VecDeque::new());
    let mut chunk = vec![0f32; FRAME_SAMPLES];
    let (mut tl, mut tr, mut ol, mut or) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let stream = dev.build_output_stream::<T, _, _>(
        cfg,
        move |data: &mut [T], _| {
            let frames = data.len() / ch;
            while l.len() < frames || r.len() < frames {
                player.pull(&mut chunk);
                tl.clear();
                tr.clear();
                for f in chunk.chunks(2) {
                    tl.push(f[0]);
                    tr.push(f[1]);
                }
                match &mut resample {
                    Some((rl, rr)) => {
                        rl.push(&tl);
                        rr.push(&tr);
                        ol.clear();
                        or.clear();
                        rl.drain_into(&mut ol);
                        rr.drain_into(&mut or);
                        l.extend(&ol);
                        r.extend(&or);
                    }
                    None => {
                        l.extend(&tl);
                        r.extend(&tr);
                    }
                }
            }
            for f in data.chunks_mut(ch) {
                let (a, b) = (l.pop_front().unwrap_or(0.0), r.pop_front().unwrap_or(0.0));
                if ch == 1 {
                    f[0] = T::from_sample((a + b) * 0.5);
                } else {
                    f[0] = T::from_sample(a);
                    f[1] = T::from_sample(b);
                    for s in &mut f[2..] {
                        *s = T::from_sample(0.0);
                    }
                }
            }
        },
        |e| log::warn!("share sound speaker error: {e}"),
        None,
    )?;
    Ok(stream)
}

/// Windows: loopback of the default speakers (everything the PC plays).
#[cfg(windows)]
fn windows_loopback() -> Result<SoundCapture> {
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use cpal::SampleFormat;
    let (framer, frames) = Framer::new();
    let guard = on_device_thread("hezipeep-loopback", move || {
        let host = cpal::default_host();
        let dev = host.default_output_device().ok_or_else(|| anyhow!("No speakers found to take the sound from."))?;
        let sup = dev.default_output_config()?;
        let (fmt, cfg) = (sup.sample_format(), sup.config());
        log::info!("share sound from {dev}: {} Hz x{} {fmt:?}", cfg.sample_rate, cfg.channels);
        let stream = match fmt {
            SampleFormat::F32 => build_loopback::<f32>(&dev, cfg, framer),
            SampleFormat::I16 => build_loopback::<i16>(&dev, cfg, framer),
            SampleFormat::U16 => build_loopback::<u16>(&dev, cfg, framer),
            SampleFormat::I32 => build_loopback::<i32>(&dev, cfg, framer),
            other => bail!("Unsupported sound format {other:?}."),
        }?;
        stream.play()?;
        Ok(stream)
    })?;
    Ok(SoundCapture { frames, _stop: guard })
}

#[cfg(windows)]
fn build_loopback<T>(dev: &cpal::Device, cfg: cpal::StreamConfig, mut framer: Framer) -> Result<cpal::Stream>
where
    T: cpal::SizedSample,
    f32: cpal::FromSample<T>,
{
    use cpal::traits::DeviceTrait;
    use cpal::Sample;
    let mut conv = ToStereo48::new(cfg.channels as usize, cfg.sample_rate);
    // cpal opens an output device's input stream in loopback mode.
    let stream = dev.build_input_stream::<T, _, _>(
        cfg,
        move |data: &[T], _| {
            let stereo = conv.convert(data.iter().map(|s| s.to_sample::<f32>()));
            framer.push(stereo);
        },
        |e| log::warn!("share sound capture error: {e}"),
        None,
    )?;
    Ok(stream)
}

#[cfg(target_os = "linux")]
mod linux_impl {
    use super::*;
    use pipewire as pw;
    use pw::{properties::properties, spa};

    struct Stop(pw::channel::Sender<()>);

    impl Drop for Stop {
        fn drop(&mut self) {
            let _ = self.0.send(());
        }
    }

    /// PipeWire: the default speakers' monitor.
    pub fn capture() -> Result<SoundCapture> {
        let (framer, frames) = Framer::new();
        let (quit, quit_rx) = pw::channel::channel::<()>();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<()>>();
        std::thread::Builder::new().name("hezipeep-loopback".into()).spawn(move || {
            if let Err(e) = run(framer, quit_rx, &ready_tx) {
                log::warn!("share sound capture stopped: {e:#}");
                let _ = ready_tx.send(Err(e));
            }
        })?;
        ready_rx.recv_timeout(Duration::from_secs(10)).map_err(|_| anyhow!("The sound system didn't respond."))??;
        Ok(SoundCapture { frames, _stop: Box::new(Stop(quit)) })
    }

    fn run(framer: Framer, quit: pw::channel::Receiver<()>, ready: &std::sync::mpsc::Sender<Result<()>>) -> Result<()> {
        pw::init();
        let mainloop = pw::main_loop::MainLoopRc::new(None)?;
        let context = pw::context::ContextRc::new(&mainloop, None)?;
        let core = context.connect_rc(None)?;
        let ml = mainloop.clone();
        let _quit = quit.attach(mainloop.loop_(), move |_| ml.quit());

        let stream = pw::stream::StreamRc::new(
            core,
            "hezipeep-share-sound",
            properties! {
                *pw::keys::MEDIA_TYPE => "Audio",
                *pw::keys::MEDIA_CATEGORY => "Capture",
                *pw::keys::MEDIA_ROLE => "Music",
                *pw::keys::STREAM_CAPTURE_SINK => "true",
            },
        )?;
        let _listener = stream
            .add_local_listener_with_user_data(framer)
            .process(|stream, framer| {
                let Some(mut buffer) = stream.dequeue_buffer() else { return };
                let datas = buffer.datas_mut();
                let Some(d) = datas.first_mut() else { return };
                let (offset, size) = (d.chunk().offset() as usize, d.chunk().size() as usize);
                let Some(bytes) = d.data() else { return };
                let Some(b) = bytes.get(offset..offset + size) else { return };
                let samples: Vec<f32> = b.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
                framer.push(&samples);
            })
            .register()?;

        let mut info = spa::param::audio::AudioInfoRaw::new();
        info.set_format(spa::param::audio::AudioFormat::F32LE);
        info.set_rate(RATE);
        info.set_channels(CHANNELS as u32);
        let obj = spa::pod::Object {
            type_: spa::utils::SpaTypes::ObjectParamFormat.as_raw(),
            id: spa::param::ParamType::EnumFormat.as_raw(),
            properties: info.into(),
        };
        let values: Vec<u8> = spa::pod::serialize::PodSerializer::serialize(std::io::Cursor::new(Vec::new()), &spa::pod::Value::Object(obj))
            .map_err(|e| anyhow!("pod: {e:?}"))?
            .0
            .into_inner();
        let mut params = [spa::pod::Pod::from_bytes(&values).ok_or_else(|| anyhow!("bad pod"))?];
        stream.connect(
            spa::utils::Direction::Input,
            None,
            pw::stream::StreamFlags::AUTOCONNECT | pw::stream::StreamFlags::MAP_BUFFERS | pw::stream::StreamFlags::RT_PROCESS,
            &mut params,
        )?;
        let _ = ready.send(Ok(()));
        mainloop.run();
        Ok(())
    }
}

/// Test backend: a stereo tone (left 440 Hz, right 660 Hz) as captured sound, and a
/// player that pulls 20 ms every 20 ms and keeps the loudness of what it played.
#[cfg(test)]
#[derive(Default)]
pub struct FakeSound {
    /// RMS of each 20 ms played, per channel.
    pub played: Arc<Mutex<Vec<(f32, f32)>>>,
}

#[cfg(test)]
impl SoundBackend for FakeSound {
    fn capture(&self) -> Result<SoundCapture> {
        let (mut framer, frames) = Framer::new();
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let s = stop.clone();
        std::thread::spawn(move || {
            let mut t = 0usize;
            while !s.load(Ordering::Relaxed) {
                let mut f = Vec::with_capacity(FRAME_SAMPLES);
                for _ in 0..FRAME {
                    let x = t as f32 / RATE as f32 * std::f32::consts::TAU;
                    f.push((x * 440.0).sin() * 0.3);
                    f.push((x * 660.0).sin() * 0.3);
                    t += 1;
                }
                framer.push(&f);
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        struct StopFlag(Arc<std::sync::atomic::AtomicBool>);
        impl Drop for StopFlag {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Relaxed);
            }
        }
        Ok(SoundCapture { frames, _stop: Box::new(StopFlag(stop)) })
    }

    fn play(&self, _output: &str, player: Arc<Player>) -> Result<Box<dyn Send>> {
        let played = self.played.clone();
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let s = stop.clone();
        std::thread::spawn(move || {
            let mut buf = vec![0f32; FRAME_SAMPLES];
            while !s.load(Ordering::Relaxed) {
                player.pull(&mut buf);
                let rms = |c: usize| (buf.iter().skip(c).step_by(2).map(|x| x * x).sum::<f32>() / FRAME as f32).sqrt();
                played.lock().unwrap().push((rms(0), rms(1)));
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        struct StopFlag(Arc<std::sync::atomic::AtomicBool>);
        impl Drop for StopFlag {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Relaxed);
            }
        }
        Ok(Box::new(StopFlag(stop)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stereo_survives_encoding() {
        let mut enc = SoundEncoder::new().unwrap();
        let player = Player::new(1.0).unwrap();
        let mut t = 0usize;
        for seq in 0..50u32 {
            let mut f = Vec::with_capacity(FRAME_SAMPLES);
            for _ in 0..FRAME {
                let x = t as f32 / RATE as f32 * std::f32::consts::TAU;
                f.push((x * 440.0).sin() * 0.5); // left only
                f.push(0.0);
                t += 1;
            }
            player.receive(seq, &enc.encode(&f).unwrap());
        }
        let mut out = vec![0f32; FRAME_SAMPLES * 40];
        player.pull(&mut out);
        let tail = &out[out.len() / 2..];
        let rms = |c: usize| (tail.iter().skip(c).step_by(2).map(|x| x * x).sum::<f32>() / (tail.len() / 2) as f32).sqrt();
        assert!(rms(0) > 0.2, "left carries the tone ({})", rms(0));
        assert!(rms(1) < rms(0) / 5.0, "right stays quiet ({} vs {})", rms(1), rms(0));
        player.set_volume(0.0);
        player.pull(&mut out);
        assert!(out.iter().all(|s| *s == 0.0), "volume 0 is silent");
    }

    #[test]
    fn converts_to_stereo_48k() {
        let mut c = ToStereo48::new(1, 24_000);
        let out = c.convert((0..2400).map(|i| (i % 2) as f32)).to_vec();
        assert!((out.len() as i32 - 9600).abs() <= 4, "mono 24 kHz → stereo 48 kHz ({})", out.len());
        assert!(out.chunks(2).all(|f| f[0] == f[1]), "mono goes to both sides");
        let mut c = ToStereo48::new(6, RATE);
        let out = c.convert((0..60).map(|i| (i % 6) as f32)).to_vec();
        assert_eq!(out.len(), 20);
        assert!(out.chunks(2).all(|f| f == [0.0, 1.0]), "front left and right of 5.1");
    }

    /// Captures this PC's sound for 3 s (play something meanwhile).
    /// Run with: cargo test real_share_sound -- --ignored --nocapture
    #[tokio::test]
    #[ignore]
    async fn real_share_sound() {
        let mut cap = SystemSound.capture().expect("capture starts");
        let (mut n, mut peak) = (0, 0f32);
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_secs(3) {
            if let Ok(Some(f)) = tokio::time::timeout(Duration::from_millis(500), cap.frames.recv()).await {
                n += 1;
                peak = f.iter().fold(peak, |m, s| m.max(s.abs()));
            }
        }
        println!("{n} frames of 20 ms in 3 s, peak {peak:.3}");
        assert!(n > 100, "frames keep coming");
    }
}
