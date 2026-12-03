//! Video helpers: RGB → I420 conversion (BT.601 limited range), H.264 encoding and
//! decoding with openh264, and the packed frame format handed to the viewer window.

use crate::capture::{PixFmt, RawFrame};
use anyhow::{anyhow, Result};
use openh264::decoder::Decoder;
use openh264::encoder::{BitRate, Encoder, EncoderConfig, FrameRate, FrameType, RateControlMode, UsageType};
use openh264::formats::{YUVSlices, YUVSource};
use openh264::{OpenH264API, Timestamp};
use serde::{Deserialize, Serialize};

/// Frames wider than this are halved before encoding (4K → 1080p-ish).
pub(crate) const MAX_WIDTH: usize = 2560;

/// How a share trades detail against motion. Both use the same bitrate, so
/// "smooth" costs the network no more: it spreads the bits over more frames.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ShareMode {
    /// 30 fps: text and documents stay crisp.
    #[default]
    Sharp,
    /// Up to 60 fps: scrolling and video look fluid, fine detail is a little softer.
    Smooth,
}

impl ShareMode {
    pub fn fps(self) -> f32 {
        match self {
            ShareMode::Sharp => 30.0,
            ShareMode::Smooth => 60.0,
        }
    }
}

pub struct I420 {
    pub width: usize,
    pub height: usize,
    pub y: Vec<u8>,
    pub u: Vec<u8>,
    pub v: Vec<u8>,
}

/// Byte offsets of red, green and blue inside a 4-byte pixel.
fn channel_offsets(f: PixFmt) -> (usize, usize, usize) {
    match f {
        PixFmt::Bgrx => (2, 1, 0),
        PixFmt::Rgbx => (0, 1, 2),
        PixFmt::Xbgr => (3, 2, 1),
        PixFmt::Xrgb => (1, 2, 3),
    }
}

#[inline]
fn luma(r: i32, g: i32, b: i32) -> u8 {
    (((66 * r + 129 * g + 25 * b + 128) >> 8) + 16) as u8
}

/// Threads for colour conversion: a few, so the encoder and the rest of the PC
/// (a call's audio, the UI) keep a core of their own.
pub(crate) fn convert_pool() -> &'static rayon::ThreadPool {
    static POOL: std::sync::OnceLock<rayon::ThreadPool> = std::sync::OnceLock::new();
    POOL.get_or_init(|| {
        let cores = std::thread::available_parallelism().map_or(2, |n| n.get());
        rayon::ThreadPoolBuilder::new()
            .num_threads((cores - 1).clamp(1, 4))
            .thread_name(|i| format!("screen-convert-{i}"))
            .build()
            .expect("thread pool")
    })
}

/// Convert to I420, halving the size first when the frame is very wide.
/// Output dimensions are even (H.264 4:2:0 requirement). Bands of rows run in parallel.
pub fn to_i420(f: &RawFrame) -> I420 {
    use rayon::prelude::*;
    let scale = if f.width > MAX_WIDTH { 2 } else { 1 };
    let w = (f.width / scale) & !1;
    let h = (f.height / scale) & !1;
    let (cw, ch) = (w / 2, h / 2);
    let mut y = vec![0u8; w * h];
    let mut u = vec![0u8; cw * ch];
    let mut v = vec![0u8; cw * ch];
    if cw == 0 || ch == 0 {
        return I420 { width: w, height: h, y, u, v };
    }
    let (ro, go, bo) = channel_offsets(f.format);
    let (data, stride) = (&f.data[..], f.stride);
    // One output pixel: a source pixel, or the average of a 2×2 block when halving.
    let px = |ox: usize, oy: usize| -> (i32, i32, i32) {
        if scale == 1 {
            let i = oy * stride + ox * 4;
            return (data[i + ro] as i32, data[i + go] as i32, data[i + bo] as i32);
        }
        let (i, j) = (oy * 2 * stride + ox * 8, (oy * 2 + 1) * stride + ox * 8);
        let sum = |o: usize| data[i + o] as i32 + data[i + 4 + o] as i32 + data[j + o] as i32 + data[j + 4 + o] as i32;
        (sum(ro) / 4, sum(go) / 4, sum(bo) / 4)
    };
    // Each chroma row covers two luma rows.
    let row = |by: usize, yr: &mut [u8], ur: &mut [u8], vr: &mut [u8]| {
        let (y0, y1) = yr.split_at_mut(w);
        for bx in 0..cw {
            let (mut rs, mut gs, mut bs) = (0, 0, 0);
            for dy in 0..2 {
                let out = if dy == 0 { &mut *y0 } else { &mut *y1 };
                for dx in 0..2 {
                    let ox = bx * 2 + dx;
                    let (r, g, b) = px(ox, by * 2 + dy);
                    out[ox] = luma(r, g, b);
                    rs += r;
                    gs += g;
                    bs += b;
                }
            }
            let (r, g, b) = (rs / 4, gs / 4, bs / 4);
            ur[bx] = (((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128) as u8;
            vr[bx] = (((112 * r - 94 * g - 18 * b + 128) >> 8) + 128) as u8;
        }
    };
    convert_pool().install(|| {
        y.par_chunks_mut(2 * w)
            .zip(u.par_chunks_mut(cw))
            .zip(v.par_chunks_mut(cw))
            .enumerate()
            .with_min_len(16)
            .for_each(|(by, ((yr, ur), vr))| row(by, yr, ur, vr));
    });
    I420 { width: w, height: h, y, u, v }
}

/// Bitrate limits in kbit/s, as stored in settings: 0 = automatic (by picture size).
pub const BITRATE_AUTO: u32 = 0;
/// No limit: quality and the CPU decide.
pub const BITRATE_UNLIMITED: u32 = u32::MAX;

/// Target bits per second; the same at any frame rate. Automatic is about 5 Mbit/s at
/// 1080p. `None` = no limit.
fn target_bps(kbps: u32, w: usize, h: usize) -> Option<u32> {
    match kbps {
        BITRATE_AUTO => Some(((w * h) as f64 * 2.4).clamp(1_500_000.0, 8_000_000.0) as u32),
        BITRATE_UNLIMITED => None,
        k => Some(k.clamp(500, 200_000) * 1000),
    }
}

/// Encoder threads (one horizontal slice each).
fn encoder_threads() -> u32 {
    std::thread::available_parallelism().map_or(1, |n| n.get()).min(4) as u32
}

pub struct VideoEncoder {
    enc: Encoder,
    dims: (usize, usize),
    mode: ShareMode,
    kbps: u32,
}

pub struct Encoded {
    pub data: Vec<u8>,
    pub width: usize,
    pub height: usize,
    pub keyframe: bool,
}

impl VideoEncoder {
    fn new(w: usize, h: usize, mode: ShareMode, kbps: u32) -> Result<Self> {
        let target = target_bps(kbps, w, h);
        // openh264's "camera" mode, not its "screen content" mode: on screen pictures it is
        // about twice as fast, can use several threads, and keeps scrolling text far sharper
        // (PSNR ~52 vs ~38 dB in `bench_1080p`); the screen mode spent below its budget.
        let cfg = EncoderConfig::new()
            .bitrate(BitRate::from_bps(target.unwrap_or(100_000_000)))
            .max_frame_rate(FrameRate::from_hz(mode.fps()))
            .usage_type(UsageType::CameraVideoRealTime)
            .rate_control_mode(RateControlMode::Bitrate)
            // Over budget (a whole screen in motion), frames are dropped rather than going
            // over the bitrate. Without a limit, every frame is kept.
            .skip_frames(target.is_some());
        let mut enc = Encoder::with_api_config(OpenH264API::from_source(), cfg).map_err(|e| anyhow!("H.264 encoder: {e}"))?;
        let threads = encoder_threads();
        if threads > 1 {
            // The crate always configures a single slice, and openh264 only uses threads
            // across slices. Once the crate has set the encoder up (on its first frame),
            // switch to one slice per thread.
            let (y, u, v) = (vec![16u8; w * h], vec![128u8; w * h / 4], vec![128u8; w * h / 4]);
            enc.encode(&YUVSlices::new((&y, &u, &v), (w, h), (w, w / 2, w / 2))).map_err(|e| anyhow!("H.264 encoder: {e}"))?;
            // SAFETY: plain C calls on the live encoder with a parameter struct it filled in.
            let ok = unsafe {
                use openh264_sys2::{SEncParamExt, ENCODER_OPTION_SVC_ENCODE_PARAM_EXT, SM_FIXEDSLCNUM_SLICE};
                let api = enc.raw_api();
                let mut p: SEncParamExt = std::mem::zeroed();
                api.get_option(ENCODER_OPTION_SVC_ENCODE_PARAM_EXT, std::ptr::addr_of_mut!(p).cast()) == 0 && {
                    p.iMultipleThreadIdc = threads as u16;
                    p.sSpatialLayers[0].sSliceArgument.uiSliceMode = SM_FIXEDSLCNUM_SLICE;
                    p.sSpatialLayers[0].sSliceArgument.uiSliceNum = threads;
                    api.set_option(ENCODER_OPTION_SVC_ENCODE_PARAM_EXT, std::ptr::addr_of_mut!(p).cast()) == 0
                }
            };
            if !ok {
                log::info!("H.264 encoder: using one thread");
            }
            enc.force_intra_frame();
        }
        Ok(Self { enc, dims: (w, h), mode, kbps })
    }

    /// Encode one frame taken `ms` milliseconds into the share (real times let the rate
    /// control keep to the bitrate when the frame rate varies). `None` when the encoder
    /// chose to skip it. A new size, mode or bitrate (kbit/s, see `BITRATE_AUTO`) starts a
    /// new encoder, so a keyframe.
    pub fn encode(this: &mut Option<Self>, frame: &RawFrame, force_key: bool, mode: ShareMode, kbps: u32, ms: u64) -> Result<Option<Encoded>> {
        let pic = to_i420(frame);
        if pic.width < 16 || pic.height < 16 {
            return Ok(None);
        }
        let dims = (pic.width, pic.height);
        if this.as_ref().is_none_or(|e| e.dims != dims || e.mode != mode || e.kbps != kbps) {
            *this = Some(Self::new(dims.0, dims.1, mode, kbps)?);
        }
        let me = this.as_mut().expect("just set");
        if force_key {
            me.enc.force_intra_frame();
        }
        let yuv = YUVSlices::new((&pic.y, &pic.u, &pic.v), dims, (dims.0, dims.0 / 2, dims.0 / 2));
        let bs = me.enc.encode_at(&yuv, Timestamp::from_millis(ms)).map_err(|e| anyhow!("H.264 encode: {e}"))?;
        let ft = bs.frame_type();
        if matches!(ft, FrameType::Skip | FrameType::Invalid) {
            return Ok(None);
        }
        let data = bs.to_vec();
        if data.is_empty() {
            return Ok(None);
        }
        Ok(Some(Encoded { data, width: dims.0, height: dims.1, keyframe: matches!(ft, FrameType::IDR | FrameType::I) }))
    }
}

/// A decoded frame packed for the viewer: `[seq u32][width u32][height u32]` (little endian)
/// followed by tightly packed Y, U and V planes.
pub fn pack(seq: u32, w: usize, h: usize, yp: &[u8], up: &[u8], vp: &[u8], strides: (usize, usize, usize)) -> Vec<u8> {
    let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
    let mut out = Vec::with_capacity(12 + w * h + 2 * cw * ch);
    out.extend_from_slice(&seq.to_le_bytes());
    out.extend_from_slice(&(w as u32).to_le_bytes());
    out.extend_from_slice(&(h as u32).to_le_bytes());
    for row in 0..h {
        out.extend_from_slice(&yp[row * strides.0..row * strides.0 + w]);
    }
    for (plane, stride) in [(up, strides.1), (vp, strides.2)] {
        for row in 0..ch {
            out.extend_from_slice(&plane[row * stride..row * stride + cw]);
        }
    }
    out
}

pub struct VideoDecoder {
    dec: Decoder,
}

impl VideoDecoder {
    pub fn new() -> Result<Self> {
        Ok(Self { dec: Decoder::new().map_err(|e| anyhow!("H.264 decoder: {e}"))? })
    }

    /// Decode a packet into a packed frame (see `pack`), or `None` if no picture came out.
    pub fn decode(&mut self, packet: &[u8], seq: u32) -> Result<Option<Vec<u8>>> {
        let Some(yuv) = self.dec.decode(packet).map_err(|e| anyhow!("H.264 decode: {e}"))? else {
            return Ok(None);
        };
        let (w, h) = yuv.dimensions();
        Ok(Some(pack(seq, w, h, yuv.y(), yuv.u(), yuv.v(), yuv.strides())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(w: usize, h: usize, bgr: (u8, u8, u8)) -> RawFrame {
        let mut data = Vec::with_capacity(w * h * 4 + 64 * h);
        for _ in 0..h {
            for _ in 0..w {
                data.extend_from_slice(&[bgr.0, bgr.1, bgr.2, 255]);
            }
            data.extend_from_slice(&[0u8; 64]); // row padding
        }
        RawFrame { width: w, height: h, stride: w * 4 + 64, format: PixFmt::Bgrx, data }
    }

    #[test]
    fn converts_colours_and_sizes() {
        let pic = to_i420(&solid(101, 51, (255, 255, 255)));
        assert_eq!((pic.width, pic.height), (100, 50), "odd sizes are trimmed to even");
        assert!(pic.y.iter().all(|&v| v == 235), "white is Y=235");
        assert!(pic.u.iter().chain(&pic.v).all(|&v| v == 128), "no colour");
        let red = to_i420(&solid(16, 16, (0, 0, 255)));
        assert_eq!(red.y[0], 82);
        assert_eq!(red.v[0], 240);
        let big = to_i420(&solid(3840, 2160, (0, 0, 0)));
        assert_eq!((big.width, big.height), (1920, 1080), "4K is halved");
        assert!(big.y.iter().all(|&v| v == 16));
    }

    #[test]
    fn h264_roundtrip() {
        let frame = solid(320, 240, (50, 50, 200));
        let mut enc = None;
        let mut dec = VideoDecoder::new().unwrap();
        let mut got = None;
        for i in 0..5 {
            if let Some(e) = VideoEncoder::encode(&mut enc, &frame, i == 0, ShareMode::Sharp, BITRATE_AUTO, i as u64 * 33).unwrap() {
                if i == 0 {
                    assert!(e.keyframe);
                }
                if let Some(p) = dec.decode(&e.data, i).unwrap() {
                    got = Some(p);
                }
            }
        }
        let p = got.expect("decoded a frame");
        assert_eq!(u32::from_le_bytes(p[4..8].try_into().unwrap()), 320);
        assert_eq!(u32::from_le_bytes(p[8..12].try_into().unwrap()), 240);
        assert_eq!(p.len(), 12 + 320 * 240 + 2 * 160 * 120);
        let y = p[12 + 120 * 320 + 160] as i32; // centre pixel
        assert!((y - 98).abs() <= 4, "luma {y}");
    }
}

#[cfg(test)]
mod bench {
    use super::*;

    /// Writes a scrolling 1920×1200 share in the viewer's packet format (see
    /// `Screen::packets`), to check that a browser's WebCodecs decodes our H.264:
    /// HEZIPEEP_DUMP=out.bin cargo test dump_packets -- --ignored
    #[test]
    #[ignore]
    fn dump_packets() {
        let path = std::env::var("HEZIPEEP_DUMP").expect("set HEZIPEEP_DUMP to the output file");
        let (w, h) = (1920, 1200);
        let page: Vec<u8> = (0..h * 2)
            .flat_map(|y| {
                (0..w).flat_map(move |x| {
                    let ink = y % 22 < 12 && (x / 9 + y / 22) % 7 != 0 && x % 9 < 6 && x > 100 && x < 1500;
                    if ink { [30u8, 30, 30, 255] } else { [250, 240, 230, 255] }
                })
            })
            .collect();
        let (mut enc, mut out, mut seq) = (None, Vec::new(), 0u32);
        for t in 0..90usize {
            let off = (t * 6 % h) * w * 4;
            let f = RawFrame { width: w, height: h, stride: w * 4, format: PixFmt::Bgrx, data: page[off..off + w * h * 4].to_vec() };
            if let Some(e) = VideoEncoder::encode(&mut enc, &f, t == 0, ShareMode::Smooth, BITRATE_AUTO, t as u64 * 16).unwrap() {
                seq += 1;
                out.extend_from_slice(&seq.to_le_bytes());
                out.push(e.keyframe as u8);
                out.extend_from_slice(&(e.data.len() as u32).to_le_bytes());
                out.extend_from_slice(&e.data);
            }
        }
        std::fs::write(&path, &out).unwrap();
        println!("{seq} packets, {} bytes", out.len());
    }

    /// A video-like 1080p picture (detailed, slowly panning) that cuts to a completely
    /// different one: prints the longest run of skipped frames after the cut, which the
    /// viewer sees as a freeze. cargo test scene_cut -- --ignored --nocapture
    #[test]
    #[ignore]
    fn scene_cut() {
        let (w, h) = (1920, 1080);
        // Detailed texture: noise over a gradient, `seed` picks the scene.
        let texture = |seed: u32| -> Vec<u8> {
            let mut s = seed.wrapping_mul(2654435761) | 1;
            let (tw, th) = (w + 400, h);
            let mut d = vec![0u8; tw * th * 4];
            for y in 0..th {
                for x in 0..tw {
                    s ^= s << 13;
                    s ^= s >> 17;
                    s ^= s << 5;
                    let n = (s % 60) as i32;
                    let base = ((x * (seed as usize + 1) + y * 3) / 9 % 200) as i32;
                    let i = (y * tw + x) * 4;
                    let c = |k: i32| (base + n + k).clamp(0, 255) as u8;
                    d[i..i + 4].copy_from_slice(&[c(seed as i32 * 30), c(40), c(-30), 255]);
                }
            }
            d
        };
        let scenes = [texture(1), texture(5)];
        let frame = |scene: usize, t: usize| {
            let tw = w + 400;
            let src = &scenes[scene];
            let off = (t * 2) % 400;
            let mut data = Vec::with_capacity(w * h * 4);
            for y in 0..h {
                data.extend_from_slice(&src[(y * tw + off) * 4..(y * tw + off + w) * 4]);
            }
            RawFrame { width: w, height: h, stride: w * 4, format: PixFmt::Bgrx, data }
        };
        for (mode, kbps) in [(ShareMode::Smooth, BITRATE_AUTO), (ShareMode::Sharp, BITRATE_AUTO), (ShareMode::Smooth, BITRATE_UNLIMITED)] {
            let fps = mode.fps() as usize;
            let cut = fps; // one second in
            let mut enc = None;
            let (mut last_kept, mut worst_gap, mut cut_bytes) = (0usize, 0usize, 0usize);
            for i in 0..fps * 3 {
                let f = frame(usize::from(i >= cut), i);
                let ms = (i * 1000 / fps) as u64;
                if let Some(e) = VideoEncoder::encode(&mut enc, &f, i == 0, mode, kbps, ms).unwrap() {
                    if i >= cut {
                        worst_gap = worst_gap.max(i - last_kept);
                        if cut_bytes == 0 {
                            cut_bytes = e.data.len();
                        }
                    }
                    last_kept = i;
                }
            }
            println!(
                "{mode:?} kbps {kbps}: first frame after cut {} KB, longest freeze after cut {} ms",
                cut_bytes / 1024,
                worst_gap.saturating_sub(1) * 1000 / fps
            );
        }
    }

    /// Encode speed at 1080p. Run with: cargo test bench_1080p -- --ignored --nocapture
    #[test]
    #[ignore]
    fn bench_1080p() {
        let (w, h) = (1920, 1080);
        let mut frames = Vec::new();
        for t in 0..60usize {
            // Busy "desktop": gradients plus a moving block of text-like stripes.
            let mut data = vec![0u8; w * h * 4];
            for y in 0..h {
                for x in 0..w {
                    let i = (y * w + x) * 4;
                    let stripe = ((x / 3 + y / 7 + t) % 9 < 2) && (x / 200 + t) % 3 == 0;
                    let v = if stripe { 20 } else { ((x + y) / 12) as u8 };
                    data[i..i + 4].copy_from_slice(&[v, v.wrapping_add(40), 230 - v / 2, 255]);
                }
            }
            frames.push(RawFrame { width: w, height: h, stride: w * 4, format: PixFmt::Bgrx, data });
        }
        let t0 = std::time::Instant::now();
        let conv: Vec<_> = frames.iter().map(to_i420).collect();
        let conv_ms = t0.elapsed().as_secs_f64() * 1000.0 / frames.len() as f64;
        drop(conv);
        println!("1080p: convert {conv_ms:.1} ms per frame");
        // A page of text-like lines, scrolling 6 px a frame (a typical "moving" screen).
        let page: Vec<u8> = (0..h * 3)
            .flat_map(|y| {
                (0..w).flat_map(move |x| {
                    let ink = y % 22 < 12 && (x / 9 + y / 22) % 7 != 0 && x % 9 < 6 && x > 100 && x < 1500;
                    if ink { [30u8, 30, 30, 255] } else { [250, 250, 250, 255] }
                })
            })
            .collect();
        let scroll: Vec<RawFrame> = (0..120)
            .map(|t| {
                let off = (t * 6 % (h * 2)) * w * 4;
                RawFrame { width: w, height: h, stride: w * 4, format: PixFmt::Bgrx, data: page[off..off + w * h * 4].to_vec() }
            })
            .collect();
        // Four seconds in each mode, with the timestamps of real time.
        println!("encoder threads: {}", encoder_threads());
        let mut runs = Vec::new();
        for (name, f) in [("full motion", &frames), ("scrolling", &scroll)] {
            runs.push((name, f, ShareMode::Sharp, BITRATE_AUTO));
            for kbps in [BITRATE_AUTO, 10_000, 20_000, BITRATE_UNLIMITED] {
                runs.push((name, f, ShareMode::Smooth, kbps));
            }
        }
        for (name, frames, mode, kbps) in runs {
            let n = (mode.fps() * 4.0) as usize;
            let (mut enc, mut bytes, mut packets) = (None, 0, Vec::new());
            let t1 = std::time::Instant::now();
            for i in 0..n {
                let ms = (i as f64 * 1000.0 / mode.fps() as f64) as u64;
                if let Some(e) = VideoEncoder::encode(&mut enc, &frames[i % frames.len()], i == 0, mode, kbps, ms).unwrap() {
                    bytes += e.data.len();
                    packets.push((i, e.data));
                }
            }
            let ms = t1.elapsed().as_secs_f64() * 1000.0 / n as f64;
            // Picture quality: PSNR of the decoded luma against the original.
            let mut dec = VideoDecoder::new().unwrap();
            let (mut psnr, mut counted) = (0.0, 0);
            for (k, (i, p)) in packets.iter().enumerate() {
                let Some(out) = dec.decode(p, k as u32).unwrap() else { continue };
                let orig = to_i420(&frames[i % frames.len()]);
                let mse = out[12..12 + orig.y.len()].iter().zip(&orig.y).map(|(&a, &b)| (a as f64 - b as f64).powi(2)).sum::<f64>()
                    / orig.y.len() as f64;
                psnr += 10.0 * (255.0f64.powi(2) / mse.max(1e-3)).log10();
                counted += 1;
            }
            let limit = match kbps { BITRATE_AUTO => "auto".to_string(), BITRATE_UNLIMITED => "no limit".into(), k => format!("{} Mbit/s", k / 1000) };
            println!("  {name}, {mode:?}, {limit}: convert+encode {ms:.1} ms per frame (max {:.0} fps), {}/{n} frames sent, {:.2} Mbit/s, PSNR {:.1} dB",
                1000.0 / ms, packets.len(), bytes as f64 * 8.0 / 4.0 / 1e6, psnr / counted.max(1) as f64);
        }
    }
}
