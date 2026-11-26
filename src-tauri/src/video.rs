//! Video helpers: RGB → I420 conversion (BT.601 limited range), H.264 encoding and
//! decoding with openh264, and the packed frame format handed to the viewer window.

use crate::capture::{PixFmt, RawFrame};
use anyhow::{anyhow, Result};
use openh264::decoder::Decoder;
use openh264::encoder::{BitRate, Encoder, EncoderConfig, FrameRate, FrameType, RateControlMode, UsageType};
use openh264::formats::{YUVSlices, YUVSource};
use openh264::OpenH264API;

/// Frames wider than this are halved before encoding (4K → 1080p-ish).
const MAX_WIDTH: usize = 2560;
pub const FPS: f32 = 30.0;

pub struct I420 {
    pub width: usize,
    pub height: usize,
    pub y: Vec<u8>,
    pub u: Vec<u8>,
    pub v: Vec<u8>,
}

#[inline]
fn rgb_at(f: &RawFrame, x: usize, y: usize) -> (i32, i32, i32) {
    let i = y * f.stride + x * 4;
    let p = &f.data[i..i + 4];
    let (r, g, b) = match f.format {
        PixFmt::Bgrx => (p[2], p[1], p[0]),
        PixFmt::Rgbx => (p[0], p[1], p[2]),
        PixFmt::Xbgr => (p[3], p[2], p[1]),
        PixFmt::Xrgb => (p[1], p[2], p[3]),
    };
    (r as i32, g as i32, b as i32)
}

#[inline]
fn luma(r: i32, g: i32, b: i32) -> u8 {
    (((66 * r + 129 * g + 25 * b + 128) >> 8) + 16) as u8
}

/// Convert to I420, halving the size first when the frame is very wide.
/// Output dimensions are even (H.264 4:2:0 requirement).
pub fn to_i420(f: &RawFrame) -> I420 {
    let scale = if f.width > MAX_WIDTH { 2 } else { 1 };
    let w = (f.width / scale) & !1;
    let h = (f.height / scale) & !1;
    let (cw, ch) = (w / 2, h / 2);
    let mut y = vec![0u8; w * h];
    let mut u = vec![0u8; cw * ch];
    let mut v = vec![0u8; cw * ch];
    // Average `scale`×`scale` source pixels into one output pixel.
    let px = |ox: usize, oy: usize| -> (i32, i32, i32) {
        if scale == 1 {
            return rgb_at(f, ox, oy);
        }
        let (sx, sy) = (ox * 2, oy * 2);
        let a = rgb_at(f, sx, sy);
        let b = rgb_at(f, sx + 1, sy);
        let c = rgb_at(f, sx, sy + 1);
        let d = rgb_at(f, sx + 1, sy + 1);
        ((a.0 + b.0 + c.0 + d.0) / 4, (a.1 + b.1 + c.1 + d.1) / 4, (a.2 + b.2 + c.2 + d.2) / 4)
    };
    for by in 0..ch {
        for bx in 0..cw {
            let (mut rs, mut gs, mut bs) = (0, 0, 0);
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let (ox, oy) = (bx * 2 + dx, by * 2 + dy);
                let (r, g, b) = px(ox, oy);
                y[oy * w + ox] = luma(r, g, b);
                rs += r;
                gs += g;
                bs += b;
            }
            let (r, g, b) = (rs / 4, gs / 4, bs / 4);
            u[by * cw + bx] = (((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128) as u8;
            v[by * cw + bx] = (((112 * r - 94 * g - 18 * b + 128) >> 8) + 128) as u8;
        }
    }
    I420 { width: w, height: h, y, u, v }
}

/// Bits per second for a given picture size, tuned for screen content.
fn bitrate_for(w: usize, h: usize) -> u32 {
    ((w * h) as f64 * FPS as f64 * 0.08).clamp(1_500_000.0, 8_000_000.0) as u32
}

pub struct VideoEncoder {
    enc: Encoder,
    dims: (usize, usize),
}

pub struct Encoded {
    pub data: Vec<u8>,
    pub width: usize,
    pub height: usize,
    pub keyframe: bool,
}

impl VideoEncoder {
    fn new(w: usize, h: usize) -> Result<Self> {
        let cfg = EncoderConfig::new()
            .bitrate(BitRate::from_bps(bitrate_for(w, h)))
            .max_frame_rate(FrameRate::from_hz(FPS))
            .usage_type(UsageType::ScreenContentRealTime)
            .rate_control_mode(RateControlMode::Bitrate)
            .skip_frames(true);
        let enc = Encoder::with_api_config(OpenH264API::from_source(), cfg).map_err(|e| anyhow!("H.264 encoder: {e}"))?;
        Ok(Self { enc, dims: (w, h) })
    }

    /// Encode one frame. `None` when the encoder chose to skip it.
    pub fn encode(this: &mut Option<Self>, frame: &RawFrame, force_key: bool) -> Result<Option<Encoded>> {
        let pic = to_i420(frame);
        if pic.width < 16 || pic.height < 16 {
            return Ok(None);
        }
        let dims = (pic.width, pic.height);
        if this.as_ref().is_none_or(|e| e.dims != dims) {
            *this = Some(Self::new(dims.0, dims.1)?);
        }
        let me = this.as_mut().expect("just set");
        if force_key {
            me.enc.force_intra_frame();
        }
        let yuv = YUVSlices::new((&pic.y, &pic.u, &pic.v), dims, (dims.0, dims.0 / 2, dims.0 / 2));
        let bs = me.enc.encode(&yuv).map_err(|e| anyhow!("H.264 encode: {e}"))?;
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
            if let Some(e) = VideoEncoder::encode(&mut enc, &frame, i == 0).unwrap() {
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
        let mut enc = None;
        let mut bytes = 0;
        let t1 = std::time::Instant::now();
        for (i, f) in frames.iter().enumerate() {
            if let Some(e) = VideoEncoder::encode(&mut enc, f, i == 0).unwrap() {
                bytes += e.data.len();
            }
        }
        let total_ms = t1.elapsed().as_secs_f64() * 1000.0 / frames.len() as f64;
        println!("1080p: convert {conv_ms:.1} ms, convert+encode {total_ms:.1} ms per frame, {:.2} Mbit/s at 30 fps",
            bytes as f64 * 8.0 / frames.len() as f64 * 30.0 / 1e6);
    }
}
