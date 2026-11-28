//! Sound devices (microphone and speakers) via cpal, adapted to the engine's
//! mono 48 kHz format. Streams live on their own thread because cpal streams
//! aren't `Send` on every platform.

use crate::audio::{Engine, Resampler, FRAME_10MS, RATE};
use anyhow::{anyhow, bail, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{BufferSize, Device, FromSample, SampleFormat, SizedSample, StreamConfig, SupportedBufferSize};
use serde::Serialize;
use std::collections::VecDeque;
use std::sync::mpsc;
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone, Debug, Serialize)]
pub struct DeviceInfo {
    pub id: String,
    pub name: String,
    pub default: bool,
}

#[derive(Clone, Debug, Serialize, Default)]
pub struct DeviceList {
    pub inputs: Vec<DeviceInfo>,
    pub outputs: Vec<DeviceInfo>,
}

/// Something that connects an engine to real (or fake) sound devices.
/// The returned guard stops the audio when dropped.
pub trait AudioBackend: Send + Sync {
    fn start(&self, engine: Arc<Engine>, input: &str, output: &str) -> Result<Box<dyn Send>>;
}

pub struct CpalBackend;

fn info(d: &Device, default_id: &Option<String>) -> Option<DeviceInfo> {
    let id = d.id().ok()?.to_string();
    Some(DeviceInfo { default: default_id.as_deref() == Some(id.as_str()), name: d.to_string(), id })
}

pub fn list() -> DeviceList {
    let host = cpal::default_host();
    let din = host.default_input_device().and_then(|d| d.id().ok()).map(|i| i.to_string());
    let dout = host.default_output_device().and_then(|d| d.id().ok()).map(|i| i.to_string());
    DeviceList {
        inputs: tidy(host.input_devices().map(|it| it.filter_map(|d| info(&d, &din)).collect()).unwrap_or_default()),
        outputs: tidy(host.output_devices().map(|it| it.filter_map(|d| info(&d, &dout)).collect()).unwrap_or_default()),
    }
}

/// Drop placeholder and duplicate entries (ALSA lists one per plugin), default first.
fn tidy(mut v: Vec<DeviceInfo>) -> Vec<DeviceInfo> {
    v.retain(|d| !d.name.starts_with("Discard all samples"));
    v.sort_by_key(|d| !d.default);
    let mut seen = std::collections::HashSet::new();
    v.retain(|d| seen.insert(d.name.clone()));
    v
}

pub(crate) fn pick(id: &str, input: bool) -> Result<Device> {
    let host = cpal::default_host();
    if !id.is_empty() {
        if let Ok(parsed) = id.parse() {
            if let Some(d) = host.device_by_id(&parsed) {
                return Ok(d);
            }
        }
        log::warn!("audio device {id} not found; using the default");
    }
    if input {
        host.default_input_device().ok_or_else(|| anyhow!("No microphone found."))
    } else {
        host.default_output_device().ok_or_else(|| anyhow!("No speakers or headphones found."))
    }
}

/// Prefer 48 kHz (no resampling) and a 10 ms buffer when the device allows it.
pub(crate) fn choose_config(dev: &Device, input: bool) -> Result<(StreamConfig, SampleFormat)> {
    let default = if input { dev.default_input_config()? } else { dev.default_output_config()? };
    let ranges: Vec<_> = if input {
        dev.supported_input_configs()?.collect()
    } else {
        dev.supported_output_configs()?.collect()
    };
    let chosen = ranges
        .iter()
        .filter(|r| r.sample_format() == default.sample_format() && r.channels() == default.channels())
        .find_map(|r| r.clone().try_with_sample_rate(RATE))
        .unwrap_or(default);
    let mut cfg = chosen.config();
    if let SupportedBufferSize::Range { min, max } = chosen.buffer_size() {
        let want = cfg.sample_rate / 100; // 10 ms
        if (*min..=*max).contains(&want) {
            cfg.buffer_size = BufferSize::Fixed(want);
        }
    }
    Ok((cfg, chosen.sample_format()))
}

fn build_input<T>(dev: &Device, cfg: StreamConfig, engine: Arc<Engine>) -> Result<cpal::Stream>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let ch = cfg.channels.max(1) as usize;
    let mut resampler = (cfg.sample_rate != RATE).then(|| Resampler::new(cfg.sample_rate, RATE));
    let mut mono = Vec::with_capacity(4096);
    let mut out = Vec::with_capacity(4096);
    let stream = dev.build_input_stream::<T, _, _>(
        cfg,
        move |data: &[T], _| {
            mono.clear();
            mono.extend(data.chunks(ch).map(|f| f.iter().map(|s| s.to_sample::<f32>()).sum::<f32>() / ch as f32));
            match &mut resampler {
                Some(r) => {
                    r.push(&mono);
                    out.clear();
                    r.drain_into(&mut out);
                    engine.capture(&out);
                }
                None => engine.capture(&mono),
            }
        },
        |e| log::warn!("microphone error: {e}"),
        None,
    )?;
    Ok(stream)
}

fn build_output<T>(dev: &Device, cfg: StreamConfig, engine: Arc<Engine>) -> Result<cpal::Stream>
where
    T: SizedSample + FromSample<f32>,
{
    let ch = cfg.channels.max(1) as usize;
    let mut resampler = (cfg.sample_rate != RATE).then(|| Resampler::new(RATE, cfg.sample_rate));
    let mut ready: VecDeque<f32> = VecDeque::with_capacity(8192);
    let mut chunk = vec![0f32; FRAME_10MS];
    let mut tmp = Vec::with_capacity(1024);
    let stream = dev.build_output_stream::<T, _, _>(
        cfg,
        move |data: &mut [T], _| {
            let frames = data.len() / ch;
            while ready.len() < frames {
                engine.playout(&mut chunk);
                match &mut resampler {
                    Some(r) => {
                        r.push(&chunk);
                        tmp.clear();
                        r.drain_into(&mut tmp);
                        ready.extend(&tmp);
                    }
                    None => ready.extend(&chunk),
                }
            }
            for f in data.chunks_mut(ch) {
                let v = T::from_sample(ready.pop_front().unwrap_or(0.0));
                f.fill(v);
            }
        },
        |e| log::warn!("speaker error: {e}"),
        None,
    )?;
    Ok(stream)
}

fn open_input(engine: Arc<Engine>, input: &str) -> Result<cpal::Stream> {
    let idev = pick(input, true)?;
    let (icfg, ifmt) = choose_config(&idev, true).map_err(|e| anyhow!("Can't use the microphone: {e}"))?;
    log::info!("microphone {idev}: {} Hz x{} {ifmt:?}", icfg.sample_rate, icfg.channels);
    let istream = match ifmt {
        SampleFormat::F32 => build_input::<f32>(&idev, icfg, engine),
        SampleFormat::I16 => build_input::<i16>(&idev, icfg, engine),
        SampleFormat::U16 => build_input::<u16>(&idev, icfg, engine),
        SampleFormat::I32 => build_input::<i32>(&idev, icfg, engine),
        other => bail!("Unsupported microphone format {other:?}."),
    }
    .map_err(|e| anyhow!("Can't open the microphone: {e}"))?;
    istream.play()?;
    Ok(istream)
}

/// Open the speakers, and the microphone if there is one: without a microphone
/// the call goes on listen-only (the engine is told, so the UI can say so).
fn open(engine: Arc<Engine>, input: &str, output: &str) -> Result<(Option<cpal::Stream>, cpal::Stream)> {
    let odev = pick(output, false)?;
    let (ocfg, ofmt) = choose_config(&odev, false).map_err(|e| anyhow!("Can't use the speakers: {e}"))?;
    log::info!("speakers {odev}: {} Hz x{} {ofmt:?}", ocfg.sample_rate, ocfg.channels);
    let ostream = match ofmt {
        SampleFormat::F32 => build_output::<f32>(&odev, ocfg, engine.clone()),
        SampleFormat::I16 => build_output::<i16>(&odev, ocfg, engine.clone()),
        SampleFormat::U16 => build_output::<u16>(&odev, ocfg, engine.clone()),
        SampleFormat::I32 => build_output::<i32>(&odev, ocfg, engine.clone()),
        other => bail!("Unsupported speaker format {other:?}."),
    }
    .map_err(|e| anyhow!("Can't open the speakers: {e}"))?;
    let istream = match open_input(engine.clone(), input) {
        Ok(s) => Some(s),
        Err(e) => {
            log::warn!("no microphone, listening only: {e:#}");
            engine.set_no_mic();
            None
        }
    };
    ostream.play()?;
    Ok((istream, ostream))
}

impl AudioBackend for CpalBackend {
    fn start(&self, engine: Arc<Engine>, input: &str, output: &str) -> Result<Box<dyn Send>> {
        let (ready_tx, ready_rx) = mpsc::channel::<Result<()>>();
        let (stop_tx, stop_rx) = mpsc::channel::<()>();
        let (input, output) = (input.to_string(), output.to_string());
        std::thread::Builder::new().name("hezipeep-audio".into()).spawn(move || match open(engine, &input, &output) {
            Ok(streams) => {
                let _ = ready_tx.send(Ok(()));
                let _ = stop_rx.recv(); // returns when the guard is dropped
                drop(streams);
            }
            Err(e) => {
                let _ = ready_tx.send(Err(e));
            }
        })?;
        ready_rx
            .recv_timeout(Duration::from_secs(10))
            .map_err(|_| anyhow!("The sound devices didn't respond."))??;
        Ok(Box::new(stop_tx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Opens the real microphone and speakers for two seconds (plays only silence).
    /// Run with: cargo test real_devices -- --ignored --nocapture
    #[test]
    #[ignore]
    fn real_devices() {
        let l = list();
        println!("inputs:  {:?}", l.inputs.iter().map(|d| (&d.name, d.default)).collect::<Vec<_>>());
        println!("outputs: {:?}", l.outputs.iter().map(|d| (&d.name, d.default)).collect::<Vec<_>>());
        let engine = Arc::new(Engine::new(true, Box::new(|_, _| {})).unwrap());
        let guard = CpalBackend.start(engine.clone(), "", "").expect("devices open");
        let mut peak = 0f32;
        for _ in 0..20 {
            std::thread::sleep(Duration::from_millis(100));
            peak = peak.max(engine.stats().mic_level);
        }
        drop(guard);
        println!("microphone peak level: {peak:.4}");
    }
}
