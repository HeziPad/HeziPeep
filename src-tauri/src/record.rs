//! Recording a screen share to an MP4 file: the share's own H.264 frames (no second
//! encode) and its sound, which is what the PC plays mixed with the sharer's microphone
//! while they're in a call, as stereo Opus.
//!
//! The file is a fragmented MP4: a header, then a `moof`+`mdat` pair about once a second,
//! so everything up to the last fragment still plays if the app or the PC dies. A clean
//! stop adds an `mfra` index for fast seeking. A change of picture size (a shared window
//! resized) closes the file and continues in "… (part 2).mp4".
//!
//! Everything runs on one thread that owns the file, so disk writes never hold up the
//! encoder. Sound is built on a fixed 20 ms clock rather than as it arrives: Windows'
//! loopback capture delivers nothing while the PC is silent, and the microphone runs on
//! its own clock. Each 20 ms is mixed `AUDIO_DELAY` late so that capture jitter doesn't
//! leave gaps.

use crate::audio::MicTap;
use crate::sound::{SoundEncoder, FRAME, FRAME_SAMPLES};
use anyhow::{anyhow, Result};
use std::collections::VecDeque;
use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};

const VIDEO_SCALE: u64 = 90_000;
const AUDIO_SCALE: u32 = 48_000;
/// Samples the Opus decoder drops at the start (the encoder's look-ahead at 48 kHz).
const PRE_SKIP: u16 = 312;
/// A fragment is written about this often.
const FRAGMENT: Duration = Duration::from_secs(1);
/// Sound is mixed this long after it was due, so late captured chunks still make it.
const AUDIO_DELAY: Duration = Duration::from_millis(60);
/// More queued sound than this (clock drift between devices) is cut back to `AUDIO_KEEP`.
const AUDIO_MAX: Duration = Duration::from_millis(200);
const AUDIO_KEEP: Duration = Duration::from_millis(80);
/// Encoded frames waiting for the writer (a few seconds); beyond this frames are dropped
/// until the next keyframe.
const VIDEO_QUEUE: usize = 240;
/// 20 ms chunks of the PC's sound, and 10 ms chunks of the microphone, waiting.
const SOUND_QUEUE: usize = 50;
const MIC_QUEUE: usize = 100;
const TICK: Duration = Duration::from_millis(10);
/// The last frame of a file is shown this long (1/30 s).
const LAST_FRAME: u64 = VIDEO_SCALE / 30;

const FLAGS_KEY: u32 = 0x0200_0000; // depends on nothing
const FLAGS_DELTA: u32 = 0x0101_0000; // depends on others, not a sync sample

/// One encoded frame of the share.
pub struct Video {
    /// When it was taken.
    pub at: Instant,
    /// Frame number of the share: a gap means frames were lost.
    pub seq: u64,
    pub key: bool,
    pub width: u16,
    pub height: u16,
    /// H.264 Annex B (start codes), as openh264 makes it.
    pub data: bytes::Bytes,
}

/// What a finished recording left behind.
#[derive(Debug, Default)]
pub struct Saved {
    /// The files written (more than one when the picture size changed).
    pub files: Vec<PathBuf>,
    /// Why it stopped early, or why nothing was saved.
    pub error: Option<String>,
}

/// A running recording. Stopping it (or dropping it) lets the writer finish the file and
/// report through the `done` callback given to `start`.
pub struct Recording {
    video: SyncSender<Video>,
    sound: SyncSender<Vec<f32>>,
    stop: Arc<AtomicBool>,
}

impl Recording {
    /// Start recording into `path` (created now, so a bad folder fails here). Frames are
    /// written from the first keyframe on; `request_key` asks the encoder for one.
    pub fn start(path: PathBuf, mic: Arc<MicTap>, request_key: Box<dyn Fn() + Send>, done: Box<dyn FnOnce(Saved) + Send>) -> Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| anyhow!("Can't create the folder {}: {e}", dir.display()))?;
        }
        let file = File::create(&path).map_err(|e| anyhow!("Can't create {}: {e}", path.display()))?;
        let (video_tx, video_rx) = sync_channel(VIDEO_QUEUE);
        let (sound_tx, sound_rx) = sync_channel(SOUND_QUEUE);
        let (mic_tx, mic_rx) = sync_channel(MIC_QUEUE);
        let mic_token = mic.attach(mic_tx);
        let stop = Arc::new(AtomicBool::new(false));
        let st = stop.clone();
        let p = path.clone();
        let spawned = std::thread::Builder::new().name("hezipeep-record".into()).spawn(move || {
            let mut w = Writer::new(p, file, request_key);
            let r = w.run(&st, &video_rx, &sound_rx, &mic_rx);
            mic.detach(mic_token);
            done(w.saved(r));
        });
        if let Err(e) = spawned {
            let _ = std::fs::remove_file(&path);
            return Err(anyhow!("Can't start recording: {e}"));
        }
        Ok(Self { video: video_tx, sound: sound_tx, stop })
    }

    /// Hand over an encoded frame; false when the writer is behind and it was dropped.
    pub fn video(&self, v: Video) -> bool {
        self.video.try_send(v).is_ok()
    }

    /// Hand over 20 ms of the PC's sound (interleaved stereo, 48 kHz).
    pub fn sound(&self, frame: Vec<f32>) {
        let _ = self.sound.try_send(frame);
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The video frame written last, held until the next one says how long it lasts.
struct Held {
    ts: u64,
    data: Vec<u8>,
    key: bool,
}

struct Writer {
    first: PathBuf,
    /// The current part's path, and its file until the first keyframe starts it.
    path: PathBuf,
    file: Option<File>,
    mp4: Option<Mp4>,
    files: Vec<PathBuf>,
    part: u32,
    request_key: Box<dyn Fn() + Send>,
    /// When the current part starts (its first keyframe).
    t0: Option<Instant>,
    dims: (u16, u16),
    last_seq: u64,
    need_key: bool,
    held: Option<Held>,
    /// 20 ms sound frames written in this part.
    audio_frames: u64,
    pc: VecDeque<f32>,
    mic: VecDeque<f32>,
    enc: Option<SoundEncoder>,
    last_flush: Instant,
}

impl Writer {
    fn new(path: PathBuf, file: File, request_key: Box<dyn Fn() + Send>) -> Self {
        Self {
            first: path.clone(),
            path,
            file: Some(file),
            mp4: None,
            files: Vec::new(),
            part: 1,
            request_key,
            t0: None,
            dims: (0, 0),
            last_seq: 0,
            need_key: true,
            held: None,
            audio_frames: 0,
            pc: VecDeque::new(),
            mic: VecDeque::new(),
            enc: None,
            last_flush: Instant::now(),
        }
    }

    fn run(&mut self, stop: &AtomicBool, video: &Receiver<Video>, sound: &Receiver<Vec<f32>>, mic: &Receiver<Vec<f32>>) -> Result<()> {
        loop {
            let mut stopping = stop.load(Ordering::SeqCst);
            loop {
                match video.try_recv() {
                    Ok(v) => self.on_video(v)?,
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        stopping = true;
                        break;
                    }
                }
            }
            let started = self.t0.is_some();
            while let Ok(f) = sound.try_recv() {
                if started {
                    self.pc.extend(f);
                }
            }
            while let Ok(f) = mic.try_recv() {
                if started {
                    self.mic.extend(f);
                }
            }
            let now = Instant::now();
            self.audio_until(if stopping { now } else { now.checked_sub(AUDIO_DELAY).unwrap_or(now) })?;
            if let Some(m) = self.mp4.as_mut() {
                if stopping || self.last_flush.elapsed() >= FRAGMENT {
                    m.flush()?;
                    self.last_flush = Instant::now();
                }
            }
            if stopping {
                return self.finish_part(None);
            }
            std::thread::sleep(TICK);
        }
    }

    fn ts(&self, at: Instant) -> u64 {
        let t0 = self.t0.unwrap_or(at);
        (at.saturating_duration_since(t0).as_micros() as u64) * VIDEO_SCALE / 1_000_000
    }

    fn on_video(&mut self, v: Video) -> Result<()> {
        if v.seq != self.last_seq + 1 {
            self.need_key = true; // frames were lost in between
        }
        self.last_seq = v.seq;
        if self.need_key && !v.key {
            (self.request_key)();
            return Ok(());
        }
        let nals = nal_units(&v.data);
        if self.mp4.is_some() && (v.width, v.height) != self.dims {
            if !v.key {
                self.need_key = true;
                (self.request_key)();
                return Ok(());
            }
            // A new picture size: finish this file and go on in the next part.
            self.finish_part(Some(v.at))?;
            self.part += 1;
            let dir = self.first.parent().unwrap_or(Path::new("."));
            let stem = self.first.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
            self.path = crate::files::unique_path(dir, &format!("{stem} (part {}).mp4", self.part));
            self.file = Some(File::create(&self.path).map_err(|e| anyhow!("Can't create {}: {e}", self.path.display()))?);
        }
        if self.mp4.is_none() {
            let sps = nals.iter().find(|n| n.first().is_some_and(|b| b & 0x1f == 7));
            let pps = nals.iter().find(|n| n.first().is_some_and(|b| b & 0x1f == 8));
            let (Some(sps), Some(pps), Some(file)) = (sps, pps, self.file.take()) else {
                self.need_key = true;
                (self.request_key)();
                return Ok(());
            };
            self.mp4 = Some(Mp4::new(file, v.width, v.height, sps, pps)?);
            self.files.push(self.path.clone());
            self.dims = (v.width, v.height);
            self.t0 = Some(v.at);
            self.audio_frames = 0;
            self.pc.clear();
            self.mic.clear();
            self.last_flush = Instant::now();
        }
        self.need_key = false;
        let mut ts = self.ts(v.at);
        if let Some(h) = self.held.take() {
            ts = ts.max(h.ts + 1);
            self.mp4.as_mut().expect("started").push_video(&h.data, (ts - h.ts) as u32, h.key);
        }
        self.held = Some(Held { ts, data: length_prefixed(&nals), key: v.key });
        Ok(())
    }

    /// Mix and write the sound frames due by `until`.
    fn audio_until(&mut self, until: Instant) -> Result<()> {
        let (Some(t0), Some(_)) = (self.t0, self.mp4.as_ref()) else { return Ok(()) };
        let per_ms = AUDIO_SCALE as usize / 1000;
        let (max, keep) = (AUDIO_MAX.as_millis() as usize * per_ms, AUDIO_KEEP.as_millis() as usize * per_ms);
        loop {
            let due = t0 + Duration::from_millis(20 * (self.audio_frames + 1));
            if due > until {
                return Ok(());
            }
            if self.pc.len() > max * 2 {
                let cut = self.pc.len() - keep * 2;
                self.pc.drain(..cut);
            }
            if self.mic.len() > max {
                let cut = self.mic.len() - keep;
                self.mic.drain(..cut);
            }
            let mut f = vec![0f32; FRAME_SAMPLES];
            let n = self.pc.len().min(FRAME_SAMPLES);
            for (o, s) in f.iter_mut().zip(self.pc.drain(..n)) {
                *o = s;
            }
            let n = self.mic.len().min(FRAME);
            for (i, m) in self.mic.drain(..n).enumerate() {
                f[2 * i] += m;
                f[2 * i + 1] += m;
            }
            for s in &mut f {
                *s = s.clamp(-1.0, 1.0);
            }
            if self.enc.is_none() {
                self.enc = Some(SoundEncoder::new()?);
            }
            let pkt = self.enc.as_mut().expect("just set").encode(&f)?;
            self.mp4.as_mut().expect("started").push_audio(&pkt, FRAME as u32);
            self.audio_frames += 1;
        }
    }

    /// Write the last frame and close the current file. `end`: when the next part starts.
    fn finish_part(&mut self, end: Option<Instant>) -> Result<()> {
        let end_ts = end.map(|e| self.ts(e));
        if let Some(mut m) = self.mp4.take() {
            if let Some(h) = self.held.take() {
                let dur = end_ts.map_or(LAST_FRAME, |e| e.saturating_sub(h.ts)).max(1);
                m.push_video(&h.data, dur as u32, h.key);
            }
            m.finish()?;
        }
        self.t0 = None;
        self.enc = None;
        Ok(())
    }

    fn saved(&mut self, r: Result<()>) -> Saved {
        let mut error = r.err().map(|e| format!("The recording stopped: {e}"));
        if error.is_some() {
            // Close what we can: the fragments so far still play.
            let _ = self.finish_part(None);
        }
        if self.file.take().is_some() {
            // Created but never started (no keyframe came, or the next part's file).
            let _ = std::fs::remove_file(&self.path);
        }
        if self.files.is_empty() && error.is_none() {
            error = Some("Nothing was recorded.".into());
        }
        Saved { files: std::mem::take(&mut self.files), error }
    }
}

/// Split H.264 Annex B into NAL units (without start codes).
pub(crate) fn nal_units(data: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new(); // (where the start code begins, where the NAL begins)
    let mut i = 0;
    while i + 3 <= data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            starts.push((i, i + 3));
            i += 3;
        } else {
            i += 1;
        }
    }
    if starts.is_empty() {
        return if data.is_empty() { vec![] } else { vec![data] };
    }
    let mut out = Vec::with_capacity(starts.len());
    for (k, &(_, p)) in starts.iter().enumerate() {
        let mut end = starts.get(k + 1).map_or(data.len(), |s| s.0);
        // The zero of a 4-byte start code (and any trailing zeros) isn't part of the NAL.
        while end > p && data[end - 1] == 0 {
            end -= 1;
        }
        if end > p {
            out.push(&data[p..end]);
        }
    }
    out
}

/// NAL units with 4-byte lengths, as MP4 stores them.
fn length_prefixed(nals: &[&[u8]]) -> Vec<u8> {
    let mut v = Vec::with_capacity(nals.iter().map(|n| n.len() + 4).sum());
    for n in nals {
        v.extend_from_slice(&(n.len() as u32).to_be_bytes());
        v.extend_from_slice(n);
    }
    v
}

// ---- MP4 boxes ----

fn bx(kind: &[u8; 4], parts: &[&[u8]]) -> Vec<u8> {
    let len: usize = 8 + parts.iter().map(|p| p.len()).sum::<usize>();
    let mut v = Vec::with_capacity(len);
    v.extend_from_slice(&(len as u32).to_be_bytes());
    v.extend_from_slice(kind);
    for p in parts {
        v.extend_from_slice(p);
    }
    v
}

fn full(kind: &[u8; 4], version: u8, flags: u32, parts: &[&[u8]]) -> Vec<u8> {
    let head = ((version as u32) << 24 | (flags & 0x00ff_ffff)).to_be_bytes();
    let mut all: Vec<&[u8]> = vec![&head];
    all.extend_from_slice(parts);
    bx(kind, &all)
}

#[derive(Default)]
struct B(Vec<u8>);

impl B {
    fn u8(&mut self, x: u8) -> &mut Self {
        self.0.push(x);
        self
    }
    fn u16(&mut self, x: u16) -> &mut Self {
        self.0.extend_from_slice(&x.to_be_bytes());
        self
    }
    fn u32(&mut self, x: u32) -> &mut Self {
        self.0.extend_from_slice(&x.to_be_bytes());
        self
    }
    fn u64(&mut self, x: u64) -> &mut Self {
        self.0.extend_from_slice(&x.to_be_bytes());
        self
    }
    fn zeros(&mut self, n: usize) -> &mut Self {
        self.0.resize(self.0.len() + n, 0);
        self
    }
    fn bytes(&mut self, b: &[u8]) -> &mut Self {
        self.0.extend_from_slice(b);
        self
    }
    fn take(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.0)
    }
}

const MATRIX: [u32; 9] = [0x0001_0000, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000];
const VIDEO_TRACK: u32 = 1;
const AUDIO_TRACK: u32 = 2;

fn matrix(b: &mut B) {
    for m in MATRIX {
        b.u32(m);
    }
}

fn tkhd(track: u32, audio: bool, w: u16, h: u16) -> Vec<u8> {
    let mut b = B::default();
    b.u32(0).u32(0).u32(track).u32(0).u32(0).zeros(8).u16(0).u16(0).u16(if audio { 0x0100 } else { 0 }).u16(0);
    matrix(&mut b);
    b.u32((w as u32) << 16).u32((h as u32) << 16);
    full(b"tkhd", 0, 3, &[&b.take()])
}

fn mdhd(scale: u32) -> Vec<u8> {
    let mut b = B::default();
    b.u32(0).u32(0).u32(scale).u32(0).u16(0x55c4).u16(0); // language "und"
    full(b"mdhd", 0, 0, &[&b.take()])
}

fn hdlr(kind: &[u8; 4], name: &str) -> Vec<u8> {
    let mut b = B::default();
    b.u32(0).bytes(kind).zeros(12).bytes(name.as_bytes()).u8(0);
    full(b"hdlr", 0, 0, &[&b.take()])
}

fn dinf() -> Vec<u8> {
    let url = full(b"url ", 0, 1, &[]);
    let dref = full(b"dref", 0, 0, &[&1u32.to_be_bytes(), &url]);
    bx(b"dinf", &[&dref])
}

fn stbl(entry: &[u8]) -> Vec<u8> {
    let stsd = full(b"stsd", 0, 0, &[&1u32.to_be_bytes(), entry]);
    let stts = full(b"stts", 0, 0, &[&0u32.to_be_bytes()]);
    let stsc = full(b"stsc", 0, 0, &[&0u32.to_be_bytes()]);
    let stsz = full(b"stsz", 0, 0, &[&0u32.to_be_bytes(), &0u32.to_be_bytes()]);
    let stco = full(b"stco", 0, 0, &[&0u32.to_be_bytes()]);
    bx(b"stbl", &[&stsd, &stts, &stsc, &stsz, &stco])
}

fn avc1(w: u16, h: u16, sps: &[u8], pps: &[u8]) -> Vec<u8> {
    let mut c = B::default();
    c.u8(1).u8(sps.get(1).copied().unwrap_or(66)).u8(sps.get(2).copied().unwrap_or(0)).u8(sps.get(3).copied().unwrap_or(31));
    c.u8(0xff).u8(0xe1).u16(sps.len() as u16).bytes(sps).u8(1).u16(pps.len() as u16).bytes(pps);
    if matches!(sps.get(1), Some(100 | 110 | 122 | 144)) {
        c.u8(0xfd).u8(0xf8).u8(0xf8).u8(0); // 4:2:0, 8 bit, no SPS extensions
    }
    let avcc = bx(b"avcC", &[&c.take()]);
    let mut b = B::default();
    b.zeros(6).u16(1).u16(0).u16(0).zeros(12).u16(w).u16(h).u32(0x0048_0000).u32(0x0048_0000).u32(0).u16(1).zeros(32).u16(0x0018).u16(0xffff);
    bx(b"avc1", &[&b.take(), &avcc])
}

fn opus_entry() -> Vec<u8> {
    let mut d = B::default();
    d.u8(0).u8(2).u16(PRE_SKIP).u32(AUDIO_SCALE).u16(0).u8(0);
    let dops = bx(b"dOps", &[&d.take()]);
    let mut b = B::default();
    b.zeros(6).u16(1).zeros(8).u16(2).u16(16).u16(0).u16(0).u32(AUDIO_SCALE << 16);
    bx(b"Opus", &[&b.take(), &dops])
}

fn trak(track: u32, w: u16, h: u16, entry: &[u8]) -> Vec<u8> {
    let audio = track == AUDIO_TRACK;
    let media_head = if audio { full(b"smhd", 0, 0, &[&[0u8; 4]]) } else { full(b"vmhd", 0, 1, &[&[0u8; 8]]) };
    let minf = bx(b"minf", &[&media_head, &dinf(), &stbl(entry)]);
    let (scale, handler) = if audio { (AUDIO_SCALE, hdlr(b"soun", "SoundHandler")) } else { (VIDEO_SCALE as u32, hdlr(b"vide", "VideoHandler")) };
    let mdia = bx(b"mdia", &[&mdhd(scale), &handler, &minf]);
    bx(b"trak", &[&tkhd(track, audio, w, h), &mdia])
}

fn trex(track: u32) -> Vec<u8> {
    let mut b = B::default();
    b.u32(track).u32(1).u32(0).u32(0).u32(0);
    full(b"trex", 0, 0, &[&b.take()])
}

struct Sample {
    dur: u32,
    size: u32,
    flags: u32,
}

/// Samples of one track waiting for the next fragment.
#[derive(Default)]
struct Run {
    samples: Vec<Sample>,
    data: Vec<u8>,
    /// Decode time of the first waiting sample.
    base: u64,
}

impl Run {
    fn push(&mut self, data: &[u8], dur: u32, flags: u32) {
        self.samples.push(Sample { dur, size: data.len() as u32, flags });
        self.data.extend_from_slice(data);
    }

    fn traf(&self, track: u32, data_offset: u32) -> Vec<u8> {
        let tfhd = full(b"tfhd", 0, 0x02_0000, &[&track.to_be_bytes()]); // base is the moof
        let tfdt = full(b"tfdt", 1, 0, &[&self.base.to_be_bytes()]);
        let mut t = B::default();
        t.u32(self.samples.len() as u32).u32(data_offset);
        for s in &self.samples {
            t.u32(s.dur).u32(s.size).u32(s.flags);
        }
        // data offset, and duration, size and flags per sample
        let trun = full(b"trun", 0, 0x0701, &[&t.take()]);
        bx(b"traf", &[&tfhd, &tfdt, &trun])
    }

    fn clear(&mut self) {
        self.base += self.samples.iter().map(|s| s.dur as u64).sum::<u64>();
        self.samples.clear();
        self.data.clear();
    }
}

/// A fragmented MP4 being written: video track 1 (H.264), sound track 2 (Opus).
struct Mp4 {
    out: BufWriter<File>,
    pos: u64,
    seq: u32,
    video: Run,
    audio: Run,
    /// For `mfra`: (time, fragment offset, sample number) of the first keyframe of each
    /// fragment that has one.
    keys: Vec<(u64, u64, u32)>,
    /// Where the durations of `mvhd` (u32) and `mehd` (u64) are, in ms.
    durations: (u64, u64),
}

impl Mp4 {
    fn new(file: File, w: u16, h: u16, sps: &[u8], pps: &[u8]) -> Result<Self> {
        let mut out = BufWriter::new(file);
        let mut ft = B::default();
        ft.bytes(b"isom").u32(0x200).bytes(b"isom").bytes(b"iso6").bytes(b"iso2").bytes(b"avc1").bytes(b"mp41");
        let ftyp = bx(b"ftyp", &[&ft.take()]);
        let mut mv = B::default();
        mv.u32(0).u32(0).u32(1000).u32(0).u32(0x0001_0000).u16(0x0100).u16(0).zeros(8);
        matrix(&mut mv);
        mv.zeros(24).u32(3);
        let mvhd = full(b"mvhd", 0, 0, &[&mv.take()]);
        let video = trak(VIDEO_TRACK, w, h, &avc1(w, h, sps, pps));
        let audio = trak(AUDIO_TRACK, 0, 0, &opus_entry());
        // The whole length, filled in when the recording ends (players show it).
        let mehd = full(b"mehd", 1, 0, &[&0u64.to_be_bytes()]);
        let mvex = bx(b"mvex", &[&mehd, &trex(VIDEO_TRACK), &trex(AUDIO_TRACK)]);
        let moov = bx(b"moov", &[&mvhd, &video, &audio, &mvex]);
        out.write_all(&ftyp)?;
        out.write_all(&moov)?;
        out.flush()?;
        let moov_at = ftyp.len() as u64;
        let durations = (moov_at + 8 + 24, moov_at + (moov.len() - mvex.len()) as u64 + 8 + 12);
        Ok(Self { out, pos: (ftyp.len() + moov.len()) as u64, seq: 0, video: Run::default(), audio: Run::default(), keys: Vec::new(), durations })
    }

    fn push_video(&mut self, data: &[u8], dur: u32, key: bool) {
        self.video.push(data, dur, if key { FLAGS_KEY } else { FLAGS_DELTA });
    }

    fn push_audio(&mut self, data: &[u8], dur: u32) {
        self.audio.push(data, dur, FLAGS_KEY);
    }

    fn moof(&self, offsets: (u32, u32)) -> Vec<u8> {
        let mfhd = full(b"mfhd", 0, 0, &[&self.seq.to_be_bytes()]);
        let mut parts = vec![mfhd];
        if !self.video.samples.is_empty() {
            parts.push(self.video.traf(VIDEO_TRACK, offsets.0));
        }
        if !self.audio.samples.is_empty() {
            parts.push(self.audio.traf(AUDIO_TRACK, offsets.1));
        }
        let refs: Vec<&[u8]> = parts.iter().map(|p| p.as_slice()).collect();
        bx(b"moof", &refs)
    }

    /// Write the waiting samples as one fragment.
    fn flush(&mut self) -> Result<()> {
        if self.video.samples.is_empty() && self.audio.samples.is_empty() {
            return Ok(());
        }
        self.seq += 1;
        let size = self.moof((0, 0)).len() as u32;
        let first = size + 8; // after the mdat header
        let moof = self.moof((first, first + self.video.data.len() as u32));
        if let Some(i) = self.video.samples.iter().position(|s| s.flags == FLAGS_KEY) {
            let t = self.video.base + self.video.samples[..i].iter().map(|s| s.dur as u64).sum::<u64>();
            self.keys.push((t, self.pos, i as u32 + 1));
        }
        let mdat_len = 8 + self.video.data.len() + self.audio.data.len();
        self.out.write_all(&moof)?;
        self.out.write_all(&(mdat_len as u32).to_be_bytes())?;
        self.out.write_all(b"mdat")?;
        self.out.write_all(&self.video.data)?;
        self.out.write_all(&self.audio.data)?;
        self.out.flush()?;
        self.pos += (moof.len() + mdat_len) as u64;
        self.video.clear();
        self.audio.clear();
        Ok(())
    }

    /// Write what's left and the index of keyframes.
    fn finish(mut self) -> Result<()> {
        self.flush()?;
        let mut t = B::default();
        t.u32(VIDEO_TRACK).u32(0b00_00_11).u32(self.keys.len() as u32); // 1-byte traf/trun numbers, 4-byte sample numbers
        for (time, offset, sample) in &self.keys {
            t.u64(*time).u64(*offset).u8(1).u8(1).u32(*sample);
        }
        let tfra = full(b"tfra", 1, 0, &[&t.take()]);
        let mfra_len = 8 + tfra.len() + 16;
        let mfro = full(b"mfro", 0, 0, &[&(mfra_len as u32).to_be_bytes()]);
        self.out.write_all(&bx(b"mfra", &[&tfra, &mfro]))?;
        let ms = (self.video.base * 1000 / VIDEO_SCALE).max(self.audio.base * 1000 / AUDIO_SCALE as u64);
        self.out.seek(SeekFrom::Start(self.durations.0))?;
        self.out.write_all(&(ms.min(u32::MAX as u64) as u32).to_be_bytes())?;
        self.out.seek(SeekFrom::Start(self.durations.1))?;
        self.out.write_all(&ms.to_be_bytes())?;
        self.out.flush()?;
        self.out.get_ref().sync_all()?;
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::capture::{PixFmt, RawFrame};
    use crate::video::{ShareMode, VideoEncoder};

    /// Top-level and nested boxes of an MP4 file: (path like "moof/traf/trun", body).
    pub fn boxes(data: &[u8]) -> Vec<(String, Vec<u8>)> {
        fn walk(data: &[u8], prefix: &str, out: &mut Vec<(String, Vec<u8>)>) {
            let mut i = 0;
            while i + 8 <= data.len() {
                let len = u32::from_be_bytes(data[i..i + 4].try_into().unwrap()) as usize;
                assert!(len >= 8 && i + len <= data.len(), "box at {i} of {prefix} has a bad length {len}");
                let kind = String::from_utf8_lossy(&data[i + 4..i + 8]).to_string();
                let path = if prefix.is_empty() { kind.clone() } else { format!("{prefix}/{kind}") };
                let body = &data[i + 8..i + len];
                out.push((path.clone(), body.to_vec()));
                let inner: Option<&[u8]> = match kind.as_str() {
                    "moov" | "trak" | "mdia" | "minf" | "stbl" | "dinf" | "mvex" | "moof" | "traf" | "mfra" => Some(body),
                    "stsd" => Some(&body[8..]),
                    "avc1" => Some(&body[78..]),
                    "Opus" => Some(&body[28..]),
                    _ => None,
                };
                if let Some(b) = inner {
                    walk(b, &path, out);
                }
                i += len;
            }
            assert_eq!(i, data.len(), "{prefix} ends cleanly");
        }
        let mut out = Vec::new();
        walk(data, "", &mut out);
        out
    }

    /// Sample counts and total duration per track, from every `trun`.
    pub fn track_totals(data: &[u8]) -> HashMap<u32, (usize, u64)> {
        let mut totals = HashMap::new();
        let mut track = 0;
        for (path, body) in boxes(data) {
            if path == "moof/traf/tfhd" {
                track = u32::from_be_bytes(body[4..8].try_into().unwrap());
            }
            if path == "moof/traf/trun" {
                let n = u32::from_be_bytes(body[4..8].try_into().unwrap()) as usize;
                let e = totals.entry(track).or_insert((0, 0u64));
                e.0 += n;
                for k in 0..n {
                    let o = 12 + k * 12;
                    e.1 += u32::from_be_bytes(body[o..o + 4].try_into().unwrap()) as u64;
                }
            }
        }
        totals
    }
    use std::collections::HashMap;

    /// The samples of one track, in order.
    pub fn samples(data: &[u8], track: u32) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        let mut i = 0;
        while i + 8 <= data.len() {
            let len = u32::from_be_bytes(data[i..i + 4].try_into().unwrap()) as usize;
            if &data[i + 4..i + 8] == b"moof" {
                let mut tr = 0;
                for (path, body) in boxes(&data[i..i + len]) {
                    if path == "moof/traf/tfhd" {
                        tr = u32::from_be_bytes(body[4..8].try_into().unwrap());
                    }
                    if path == "moof/traf/trun" && tr == track {
                        let n = u32::from_be_bytes(body[4..8].try_into().unwrap()) as usize;
                        let mut at = i + u32::from_be_bytes(body[8..12].try_into().unwrap()) as usize;
                        for k in 0..n {
                            let size = u32::from_be_bytes(body[16 + k * 12..20 + k * 12].try_into().unwrap()) as usize;
                            out.push(data[at..at + size].to_vec());
                            at += size;
                        }
                    }
                }
            }
            i += len;
        }
        out
    }

    /// Decoded sound of a recording, interleaved stereo.
    pub fn decode_sound(data: &[u8]) -> Vec<f32> {
        let mut dec = opus::Decoder::new(48_000, opus::Channels::Stereo).unwrap();
        let mut pcm = Vec::new();
        let mut buf = vec![0f32; FRAME_SAMPLES * 3];
        for p in samples(data, AUDIO_TRACK) {
            let n = dec.decode_float(&p, &mut buf, false).unwrap();
            pcm.extend_from_slice(&buf[..n * 2]);
        }
        pcm
    }

    /// Strength of `freq` in one channel (Goertzel), roughly the tone's amplitude.
    pub fn tone(pcm: &[f32], channel: usize, freq: f32) -> f32 {
        let x: Vec<f32> = pcm.iter().skip(channel).step_by(2).copied().collect();
        let w = std::f32::consts::TAU * freq / 48_000.0;
        let (mut s1, mut s2) = (0f32, 0f32);
        for v in &x {
            let s0 = v + 2.0 * w.cos() * s1 - s2;
            s2 = s1;
            s1 = s0;
        }
        let power = s1 * s1 + s2 * s2 - 2.0 * w.cos() * s1 * s2;
        2.0 * power.max(0.0).sqrt() / x.len().max(1) as f32
    }

    /// `tone` in 40 ms blocks, median: a tone with small gaps (a source a bit slower than
    /// real time) still counts, where one long measurement cancels out at the phase jumps.
    pub fn tone_blocks(pcm: &[f32], channel: usize, freq: f32) -> f32 {
        let mut v: Vec<f32> = pcm.chunks_exact(2 * 1920).map(|b| tone(b, channel, freq)).collect();
        if v.is_empty() {
            return 0.0;
        }
        v.sort_by(|a, b| a.total_cmp(b));
        v[v.len() / 2]
    }

    pub fn frame(w: usize, h: usize, t: usize) -> RawFrame {
        let mut data = vec![0u8; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let i = (y * w + x) * 4;
                let bar = (x + w - (t * 8) % w) % w < 40;
                let (b, g, r) = if bar { (255, 255, 255) } else { (50, 50 + (y % 50) as u8, 200) };
                data[i..i + 4].copy_from_slice(&[b, g, r, 255]);
            }
        }
        RawFrame { width: w, height: h, stride: w * 4, format: PixFmt::Bgrx, data }
    }

    fn record(dir: &Path, sizes: &[(usize, usize, usize)], sound: bool) -> Saved {
        let _ = std::fs::remove_dir_all(dir);
        let mic = Arc::new(MicTap::default());
        let (tx, rx) = std::sync::mpsc::channel();
        let rec = Recording::start(dir.join("test.mp4"), mic.clone(), Box::new(|| {}), Box::new(move |s| tx.send(s).unwrap())).unwrap();
        let mut enc = None;
        let (mut seq, t0, mut n0) = (0u64, Instant::now(), 0usize);
        for &(w, h, n) in sizes {
            for i in 0..n {
                let at = Instant::now();
                let f = frame(w, h, i);
                let e = VideoEncoder::encode(&mut enc, &f, i == 0, ShareMode::Sharp, 0, t0.elapsed().as_millis() as u64).unwrap();
                if let Some(e) = e {
                    seq += 1;
                    let v = Video { at, seq, key: e.keyframe, width: e.width as u16, height: e.height as u16, data: e.data.into() };
                    assert!(rec.video(v));
                }
                // Sound arrives in real time, whatever the loop's pace.
                while sound && n0 < t0.elapsed().as_micros() as usize * 48 / 1000 {
                    // PC: left 440 Hz, right 660 Hz. Microphone: 1 kHz.
                    let wave = |f: f32, k: usize| (k as f32 / 48_000.0 * f * std::f32::consts::TAU).sin();
                    let pc: Vec<f32> = (0..FRAME).flat_map(|k| [wave(440.0, n0 + k) * 0.3, wave(660.0, n0 + k) * 0.3]).collect();
                    let m: Vec<f32> = (0..FRAME).map(|k| wave(1000.0, n0 + k) * 0.2).collect();
                    rec.sound(pc);
                    mic.send(&m[..480]);
                    mic.send(&m[480..]);
                    n0 += FRAME;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        drop(rec);
        rx.recv_timeout(Duration::from_secs(10)).expect("the recording finishes")
    }

    #[test]
    fn splits_annex_b() {
        let d = [0, 0, 0, 1, 0x67, 1, 2, 0, 0, 1, 0x68, 3, 0, 0, 0, 1, 0x65, 4, 5, 0];
        let n = nal_units(&d);
        assert_eq!(n, vec![&[0x67, 1, 2][..], &[0x68, 3][..], &[0x65, 4, 5][..]]);
        assert_eq!(length_prefixed(&n[..1]), vec![0, 0, 0, 3, 0x67, 1, 2]);
    }

    #[test]
    fn writes_a_fragmented_mp4() {
        let dir = std::env::temp_dir().join(format!("hezipeep-rec-{}", std::process::id()));
        let saved = record(&dir, &[(320, 240, 60)], true);
        assert!(saved.error.is_none(), "{:?}", saved.error);
        assert_eq!(saved.files.len(), 1);
        let data = std::fs::read(&saved.files[0]).unwrap();
        let b = boxes(&data);
        let paths: Vec<&str> = b.iter().map(|(p, _)| p.as_str()).collect();
        for p in ["ftyp", "moov/mvhd", "moov/trak/tkhd", "moov/trak/mdia/minf/stbl/stsd/avc1/avcC", "moov/trak/mdia/minf/stbl/stsd/Opus/dOps", "moov/mvex/trex", "moof/traf/trun", "mdat", "mfra/tfra", "mfra/mfro"] {
            assert!(paths.contains(&p), "has {p}: {paths:?}");
        }
        assert!(paths.iter().filter(|p| **p == "moof").count() >= 1);
        // avcC carries the SPS the encoder made.
        let avcc = &b.iter().find(|(p, _)| p.ends_with("avcC")).unwrap().1;
        assert_eq!(avcc[0], 1);
        let sps_len = u16::from_be_bytes([avcc[6], avcc[7]]) as usize;
        assert_eq!(avcc[8] & 0x1f, 7, "an SPS");
        assert_eq!(avcc[9], avcc[1], "profile matches the SPS");
        assert_eq!(avcc[8 + sps_len], 1, "one PPS");
        let totals = track_totals(&data);
        let (vn, vd) = totals[&VIDEO_TRACK];
        let (an, ad) = totals[&AUDIO_TRACK];
        assert!(vn >= 50, "video frames ({vn})");
        let (vs, as_) = (vd as f64 / VIDEO_SCALE as f64, ad as f64 / AUDIO_SCALE as f64);
        assert!(vs > 1.0, "video lasts ({vs} s)");
        assert!(an > 40 && (as_ - vs).abs() < 0.3, "sound keeps up with the video ({as_} s vs {vs} s)");
        // The PC's sound and the microphone (on both sides) are mixed.
        let pcm = decode_sound(&data);
        let mid = &pcm[pcm.len() / 4..pcm.len() * 3 / 4];
        let levels = [tone(mid, 0, 440.0), tone(mid, 1, 660.0), tone(mid, 0, 1000.0), tone(mid, 1, 1000.0), tone(mid, 0, 660.0)];
        assert!(levels[0] > 0.2 && levels[1] > 0.2, "PC sound: {levels:?}");
        assert!(levels[2] > 0.12 && levels[3] > 0.12, "microphone: {levels:?}");
        assert!(levels[4] < 0.05, "sides stay apart: {levels:?}");
        // The length is filled in (ms).
        let mehd = &b.iter().find(|(p, _)| p == "moov/mvex/mehd").unwrap().1;
        let ms = u64::from_be_bytes(mehd[4..12].try_into().unwrap());
        let mvhd = &b.iter().find(|(p, _)| p == "moov/mvhd").unwrap().1;
        assert_eq!(u32::from_be_bytes(mvhd[16..20].try_into().unwrap()) as u64, ms);
        assert!((ms as f64 / 1000.0 - vs).abs() < 0.2, "length {ms} ms, video {vs} s");
        // mfro holds the size of mfra, so readers find it from the end.
        let tail = u32::from_be_bytes(data[data.len() - 4..].try_into().unwrap()) as usize;
        assert_eq!(&data[data.len() - tail + 4..data.len() - tail + 8], b"mfra");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_new_picture_size_starts_a_new_part() {
        let dir = std::env::temp_dir().join(format!("hezipeep-rec-parts-{}", std::process::id()));
        let saved = record(&dir, &[(320, 240, 15), (240, 160, 15)], false);
        assert!(saved.error.is_none(), "{:?}", saved.error);
        assert_eq!(saved.files.len(), 2, "{:?}", saved.files);
        assert!(saved.files[1].to_string_lossy().ends_with("test (part 2).mp4"));
        for f in &saved.files {
            let data = std::fs::read(f).unwrap();
            assert!(track_totals(&data)[&VIDEO_TRACK].0 >= 10);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn nothing_recorded_leaves_no_file() {
        let dir = std::env::temp_dir().join(format!("hezipeep-rec-empty-{}", std::process::id()));
        let saved = record(&dir, &[], false);
        assert!(saved.files.is_empty());
        assert!(saved.error.is_some());
        assert!(!dir.join("test.mp4").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Writes a 5 s sample to the temp folder for playing in a real player.
    /// Run with: cargo test recording_sample -- --ignored --nocapture
    #[test]
    #[ignore]
    fn recording_sample() {
        let dir = std::env::temp_dir().join("hezipeep-recording-sample");
        let mic = Arc::new(MicTap::default());
        let _ = std::fs::remove_dir_all(&dir);
        let (tx, rx) = std::sync::mpsc::channel();
        let rec = Recording::start(dir.join("sample.mp4"), mic.clone(), Box::new(|| {}), Box::new(move |s| tx.send(s).unwrap())).unwrap();
        let mut enc = None;
        let t0 = Instant::now();
        let mut phase = 0usize;
        for i in 0..250usize {
            let at = Instant::now();
            if let Some(e) = VideoEncoder::encode(&mut enc, &frame(640, 360, i), i == 0, ShareMode::Sharp, 0, t0.elapsed().as_millis() as u64).unwrap() {
                rec.video(Video { at, seq: i as u64 + 1, key: e.keyframe, width: e.width as u16, height: e.height as u16, data: e.data.into() });
            }
            let mut f = Vec::with_capacity(FRAME_SAMPLES);
            for _ in 0..FRAME {
                let x = phase as f32 / 48_000.0 * std::f32::consts::TAU;
                f.push((x * 440.0).sin() * 0.3);
                f.push((x * 660.0).sin() * 0.3);
                phase += 1;
            }
            rec.sound(f);
            std::thread::sleep(Duration::from_millis(20));
        }
        drop(rec);
        let saved = rx.recv().unwrap();
        println!("{saved:?}");
    }
}
