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
const MAX_WIDTH: usize = 2560;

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
fn convert_pool() -> &'static rayon::ThreadPool {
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

/// Bits per second for a given picture size, tuned for screen content; the same at
/// any frame rate (about 5 Mbit/s at 1080p).
fn bitrate_for(w: usize, h: usize) -> u32 {
    ((w * h) as f64 * 2.4).clamp(1_500_000.0, 8_000_000.0) as u32
}

pub struct VideoEncoder {
    enc: Encoder,
    dims: (usize, usize),
    mode: ShareMode,
}

pub struct Encoded {
    pub data: Vec<u8>,
    pub width: usize,
    pub height: usize,
    pub keyframe: bool,
}

impl VideoEncoder {
    fn new(w: usize, h: usize, mode: ShareMode) -> Result<Self> {
        let cfg = EncoderConfig::new()
            .bitrate(BitRate::from_bps(bitrate_for(w, h)))
            .max_frame_rate(FrameRate::from_hz(mode.fps()))
            .usage_type(UsageType::ScreenContentRealTime)
            .rate_control_mode(RateControlMode::Bitrate)
            // Over budget (a whole screen in motion), frames are dropped rather than
            // going over the bitrate: keeping them all doubles it.
            .skip_frames(true);
        let enc = Encoder::with_api_config(OpenH264API::from_source(), cfg).map_err(|e| anyhow!("H.264 encoder: {e}"))?;
        Ok(Self { enc, dims: (w, h), mode })
    }

    /// Encode one frame taken `ms` milliseconds into the share (real times let the rate
    /// control keep to the bitrate when the frame rate varies). `None` when the encoder
    /// chose to skip it. A new size or mode starts a new encoder, so a keyframe.
    pub fn encode(this: &mut Option<Self>, frame: &RawFrame, force_key: bool, mode: ShareMode, ms: u64) -> Result<Option<Encoded>> {
        let pic = to_i420(frame);
        if pic.width < 16 || pic.height < 16 {
            return Ok(None);
        }
        let dims = (pic.width, pic.height);
        if this.as_ref().is_none_or(|e| e.dims != dims || e.mode != mode) {
            *this = Some(Self::new(dims.0, dims.1, mode)?);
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
            if let Some(e) = VideoEncoder::encode(&mut enc, &frame, i == 0, ShareMode::Sharp, i as u64 * 33).unwrap() {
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
        let runs = [("full motion", &frames), ("scrolling", &scroll)]
            .into_iter()
            .flat_map(|(name, f)| [(name, f, ShareMode::Sharp), (name, f, ShareMode::Smooth)]);
        for (name, frames, mode) in runs {
            let n = (mode.fps() * 4.0) as usize;
            let (mut enc, mut bytes, mut sent) = (None, 0, 0);
            let t1 = std::time::Instant::now();
            for i in 0..n {
                let ms = (i as f64 * 1000.0 / mode.fps() as f64) as u64;
                if let Some(e) = VideoEncoder::encode(&mut enc, &frames[i % frames.len()], i == 0, mode, ms).unwrap() {
                    bytes += e.data.len();
                    sent += 1;
                }
            }
            let ms = t1.elapsed().as_secs_f64() * 1000.0 / n as f64;
            println!("  {name}, {mode:?}: convert+encode {ms:.1} ms per frame (max {:.0} fps), {sent}/{n} frames sent, {:.2} Mbit/s",
                1000.0 / ms, bytes as f64 * 8.0 / 4.0 / 1e6);
        }
    }
}
