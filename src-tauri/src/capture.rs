//! Screen capture.
//!
//! Linux: xdg-desktop-portal ScreenCast (the desktop shows its own "choose a screen or
//! window" dialog) + PipeWire for the frames. Works on Wayland and X11.
//! Windows: Windows Graphics Capture with the system picker (Windows 10 1903 or later).
//! macOS: not implemented yet; it can still watch shared screens.

use anyhow::Result;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use tokio::sync::watch;

pub const CANCELED: &str = "Screen sharing was canceled.";

/// Byte order of a 4-byte pixel in memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PixFmt {
    Bgrx,
    Rgbx,
    Xbgr,
    Xrgb,
}

#[derive(Debug)]
pub struct RawFrame {
    pub width: usize,
    pub height: usize,
    pub stride: usize,
    pub format: PixFmt,
    pub data: Vec<u8>,
}

impl RawFrame {
    /// Copy a frame out of the capture's buffer (`src`: rows `stride` bytes apart; the last
    /// one may be shorter). Very wide frames (4K) are halved here, averaging 2×2 blocks:
    /// copying all 33 MB of a 4K frame and halving it later capped 4K capture at ~35 fps.
    pub fn from_mapped(src: &[u8], width: usize, height: usize, stride: usize, format: PixFmt) -> Option<RawFrame> {
        use rayon::prelude::*;
        if width == 0 || height == 0 || stride < width * 4 || src.len() < stride * (height - 1) + width * 4 {
            return None;
        }
        if width <= crate::video::MAX_WIDTH {
            let need = stride * (height - 1) + width * 4;
            return Some(RawFrame { width, height, stride, format, data: src[..need].to_vec() });
        }
        // Averaging each byte works for any channel order.
        let (w, h) = (width / 2, height / 2);
        let mut data = vec![0u8; w * h * 4];
        crate::video::convert_pool().install(|| {
            data.par_chunks_mut(w * 4).enumerate().with_min_len(8).for_each(|(y, row)| {
                let (a, b) = (&src[2 * y * stride..], &src[(2 * y + 1) * stride..]);
                for x in 0..w {
                    for c in 0..4 {
                        let i = x * 8 + c;
                        row[x * 4 + c] = ((a[i] as u16 + a[i + 4] as u16 + b[i] as u16 + b[i + 4] as u16 + 2) / 4) as u8;
                    }
                }
            });
        });
        Some(RawFrame { width: w, height: h, stride: w * 4, format, data })
    }
}

/// A running capture. Dropping it stops capturing.
pub struct Capture {
    /// The latest frame (older ones are dropped automatically).
    pub frames: watch::Receiver<Option<Arc<RawFrame>>>,
    /// Becomes true when capture stops by itself (e.g. "Stop sharing" in the desktop's menu).
    pub closed: watch::Receiver<bool>,
    /// Where the shared screen or window is, for remote control (None: unknown).
    pub target: Option<crate::control::Target>,
    pub _stop: Box<dyn Send>,
}

pub type CaptureFuture = Pin<Box<dyn Future<Output = Result<Capture>> + Send>>;

pub trait ScreenSource: Send + Sync {
    fn start(&self) -> CaptureFuture;
}

pub struct SystemSource;

#[cfg(target_os = "linux")]
impl ScreenSource for SystemSource {
    fn start(&self) -> CaptureFuture {
        Box::pin(linux::start())
    }
}

#[cfg(windows)]
impl ScreenSource for SystemSource {
    fn start(&self) -> CaptureFuture {
        Box::pin(windows_impl::start())
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
impl ScreenSource for SystemSource {
    fn start(&self) -> CaptureFuture {
        Box::pin(async { anyhow::bail!("Sharing your screen from this system isn't supported yet. You can still watch others.") })
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use anyhow::anyhow;
    use ashpd::desktop::screencast::{CursorMode, Screencast, SelectSourcesOptions, SourceType};
    use ashpd::desktop::{PersistMode, ResponseError, Session};
    use pipewire as pw;
    use pw::{properties::properties, spa};
    use std::os::fd::OwnedFd;

    fn portal_err(e: ashpd::Error) -> anyhow::Error {
        match e {
            ashpd::Error::Response(ResponseError::Cancelled) => anyhow!(CANCELED),
            e => anyhow!("Screen sharing isn't available on this desktop ({e})."),
        }
    }

    struct Stop {
        quit: pw::channel::Sender<()>,
        session: Option<Session<Screencast>>,
    }

    impl Drop for Stop {
        fn drop(&mut self) {
            let _ = self.quit.send(());
            if let (Some(s), Ok(rt)) = (self.session.take(), tokio::runtime::Handle::try_current()) {
                rt.spawn(async move {
                    let _ = s.close().await;
                });
            }
        }
    }

    pub async fn start() -> Result<Capture> {
        let proxy = Screencast::new().await.map_err(portal_err)?;
        let session = proxy.create_session(Default::default()).await.map_err(portal_err)?;
        let cursor = match proxy.available_cursor_modes().await {
            Ok(m) if m.contains(CursorMode::EMBEDDED) => CursorMode::EMBEDDED,
            _ => CursorMode::HIDDEN,
        };
        proxy
            .select_sources(
                &session,
                SelectSourcesOptions::default()
                    .set_cursor_mode(cursor)
                    .set_sources(SourceType::MONITOR | SourceType::WINDOW)
                    .set_multiple(false)
                    .set_persist_mode(PersistMode::DoNot),
            )
            .await
            .map_err(portal_err)?;
        let resp = proxy
            .start(&session, None, Default::default())
            .await
            .map_err(portal_err)?
            .response()
            .map_err(portal_err)?;
        let node = resp.streams().first().ok_or_else(|| anyhow!(CANCELED))?.pipe_wire_node_id();
        let fd = proxy.open_pipe_wire_remote(&session, Default::default()).await.map_err(portal_err)?;

        let (tx, frames) = watch::channel(None);
        let (closed_tx, closed) = watch::channel(false);
        let (quit, quit_rx) = pw::channel::channel::<()>();
        std::thread::Builder::new().name("hezipeep-pipewire".into()).spawn(move || {
            if let Err(e) = run(node, fd, tx, quit_rx) {
                log::warn!("screen capture stopped: {e}");
            }
            let _ = closed_tx.send(true);
        })?;
        Ok(Capture { frames, closed, target: None, _stop: Box::new(Stop { quit, session: Some(session) }) })
    }

    struct UserData {
        format: spa::param::video::VideoInfoRaw,
        tx: watch::Sender<Option<Arc<RawFrame>>>,
        streaming: bool,
    }

    fn run(node: u32, fd: OwnedFd, tx: watch::Sender<Option<Arc<RawFrame>>>, quit: pw::channel::Receiver<()>) -> Result<()> {
        use spa::param::video::VideoFormat as F;
        pw::init();
        let mainloop = pw::main_loop::MainLoopRc::new(None)?;
        let context = pw::context::ContextRc::new(&mainloop, None)?;
        let core = context.connect_fd_rc(fd, None)?;

        let ml = mainloop.clone();
        let _quit = quit.attach(mainloop.loop_(), move |_| ml.quit());

        let stream = pw::stream::StreamRc::new(
            core,
            "hezipeep-screen",
            properties! {
                *pw::keys::MEDIA_TYPE => "Video",
                *pw::keys::MEDIA_CATEGORY => "Capture",
                *pw::keys::MEDIA_ROLE => "Screen",
            },
        )?;

        let ml = mainloop.clone();
        let _listener = stream
            .add_local_listener_with_user_data(UserData { format: Default::default(), tx, streaming: false })
            .state_changed(move |_, ud, _old, new| match new {
                pw::stream::StreamState::Streaming => ud.streaming = true,
                pw::stream::StreamState::Error(e) => {
                    log::warn!("screen stream error: {e}");
                    ml.quit();
                }
                // The user stopped sharing from the desktop, or the source went away.
                pw::stream::StreamState::Unconnected if ud.streaming => ml.quit(),
                _ => {}
            })
            .param_changed(|_, ud, id, param| {
                let Some(param) = param else { return };
                if id != spa::param::ParamType::Format.as_raw() {
                    return;
                }
                if let Ok((spa::param::format::MediaType::Video, spa::param::format::MediaSubtype::Raw)) =
                    spa::param::format_utils::parse_format(param)
                {
                    if ud.format.parse(param).is_ok() {
                        log::info!(
                            "screen capture: {:?} {}x{}",
                            ud.format.format(),
                            ud.format.size().width,
                            ud.format.size().height
                        );
                    }
                }
            })
            .process(|stream, ud| {
                let Some(mut buffer) = stream.dequeue_buffer() else { return };
                let datas = buffer.datas_mut();
                let Some(d) = datas.first_mut() else { return };
                let (offset, size, stride) = (d.chunk().offset() as usize, d.chunk().size() as usize, d.chunk().stride());
                if size == 0 {
                    return; // cursor-only or empty update
                }
                let format = match ud.format.format() {
                    F::BGRx | F::BGRA => PixFmt::Bgrx,
                    F::RGBx | F::RGBA => PixFmt::Rgbx,
                    F::xBGR | F::ABGR => PixFmt::Xbgr,
                    F::xRGB | F::ARGB => PixFmt::Xrgb,
                    _ => return,
                };
                let (width, height) = (ud.format.size().width as usize, ud.format.size().height as usize);
                let stride = if stride > 0 { stride as usize } else { width * 4 };
                let Some(bytes) = d.data() else { return };
                let Some(src) = bytes.get(offset..) else { return };
                let Some(frame) = RawFrame::from_mapped(src, width, height, stride, format) else { return };
                let _ = ud.tx.send(Some(Arc::new(frame)));
            })
            .register()?;

        let obj = spa::pod::object!(
            spa::utils::SpaTypes::ObjectParamFormat,
            spa::param::ParamType::EnumFormat,
            spa::pod::property!(spa::param::format::FormatProperties::MediaType, Id, spa::param::format::MediaType::Video),
            spa::pod::property!(spa::param::format::FormatProperties::MediaSubtype, Id, spa::param::format::MediaSubtype::Raw),
            spa::pod::property!(
                spa::param::format::FormatProperties::VideoFormat,
                Choice,
                Enum,
                Id,
                F::BGRx,
                F::BGRx,
                F::BGRA,
                F::RGBx,
                F::RGBA,
                F::xRGB,
                F::xBGR
            ),
            spa::pod::property!(
                spa::param::format::FormatProperties::VideoSize,
                Choice,
                Range,
                Rectangle,
                spa::utils::Rectangle { width: 1920, height: 1080 },
                spa::utils::Rectangle { width: 1, height: 1 },
                spa::utils::Rectangle { width: 8192, height: 8192 }
            ),
            spa::pod::property!(
                spa::param::format::FormatProperties::VideoFramerate,
                Choice,
                Range,
                Fraction,
                spa::utils::Fraction { num: 30, denom: 1 },
                spa::utils::Fraction { num: 0, denom: 1 },
                spa::utils::Fraction { num: 60, denom: 1 }
            ),
        );
        let values: Vec<u8> = spa::pod::serialize::PodSerializer::serialize(std::io::Cursor::new(Vec::new()), &spa::pod::Value::Object(obj))
            .map_err(|e| anyhow!("pod: {e:?}"))?
            .0
            .into_inner();
        let mut params = [spa::pod::Pod::from_bytes(&values).ok_or_else(|| anyhow!("bad pod"))?];
        stream.connect(
            spa::utils::Direction::Input,
            Some(node),
            pw::stream::StreamFlags::AUTOCONNECT | pw::stream::StreamFlags::MAP_BUFFERS,
            &mut params,
        )?;
        mainloop.run();
        Ok(())
    }
}

#[cfg(windows)]
mod windows_impl {
    use super::*;
    use anyhow::anyhow;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use crate::control::Target;
    use windows::Graphics::Capture::GraphicsCaptureItem;
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, HMONITOR, MONITORINFO};
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
    use windows::Win32::UI::HiDpi::{SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
    use windows_capture::monitor::Monitor;
    use windows_capture::window::Window;
    use windows::Win32::UI::WindowsAndMessaging::{PostThreadMessageW, WM_QUIT};
    use windows_capture::capture::{Context, GraphicsCaptureApiHandler};
    use windows_capture::frame::Frame;
    use windows_capture::graphics_capture_api::InternalCaptureControl;
    use windows_capture::graphics_capture_picker::{Error as PickError, GraphicsCapturePicker};
    use windows_capture::settings::{
        ColorFormat, CursorCaptureSettings, DirtyRegionSettings, DrawBorderSettings, MinimumUpdateIntervalSettings,
        SecondaryWindowSettings, Settings,
    };

    type BoxError = Box<dyn std::error::Error + Send + Sync>;

    struct Shared {
        tx: watch::Sender<Option<Arc<RawFrame>>>,
        closed: watch::Sender<bool>,
        /// Thread running the capture's message loop (0 until known).
        thread: Arc<AtomicU32>,
        stop: Arc<AtomicBool>,
    }

    struct Handler(Shared);

    impl GraphicsCaptureApiHandler for Handler {
        type Flags = Shared;
        type Error = BoxError;

        fn new(ctx: Context<Self::Flags>) -> Result<Self, Self::Error> {
            ctx.flags.thread.store(unsafe { GetCurrentThreadId() }, Ordering::SeqCst);
            Ok(Self(ctx.flags))
        }

        fn on_frame_arrived(&mut self, frame: &mut Frame, control: InternalCaptureControl) -> Result<(), Self::Error> {
            if self.0.stop.load(Ordering::SeqCst) {
                control.stop();
                return Ok(());
            }
            let mut buf = frame.buffer()?;
            let (width, height, stride) = (buf.width() as usize, buf.height() as usize, buf.row_pitch() as usize);
            let raw = buf.as_raw_buffer();
            if let Some(frame) = RawFrame::from_mapped(raw, width, height, stride, PixFmt::Bgrx) {
                let _ = self.0.tx.send(Some(Arc::new(frame)));
            }
            Ok(())
        }

        fn on_closed(&mut self) -> Result<(), Self::Error> {
            // The shared window was closed or the screen went away.
            let _ = self.0.closed.send(true);
            Ok(())
        }
    }

    struct Stop {
        thread: Arc<AtomicU32>,
        stop: Arc<AtomicBool>,
    }

    impl Drop for Stop {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            let t = self.thread.load(Ordering::SeqCst);
            if t != 0 {
                // Ends the capture's message loop even when no new frames arrive.
                let _ = unsafe { PostThreadMessageW(t, WM_QUIT, WPARAM(0), LPARAM(0)) };
            }
        }
    }

    pub async fn start() -> Result<Capture> {
        let (tx, frames) = watch::channel(None);
        let (closed_tx, closed) = watch::channel(false);
        let thread = Arc::new(AtomicU32::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = tokio::sync::oneshot::channel::<Result<Option<Target>>>();
        let shared = Shared { tx, closed: closed_tx.clone(), thread: thread.clone(), stop: stop.clone() };
        // The picked item can't move between threads, so pick and capture on one thread.
        std::thread::Builder::new().name("hezipeep-capture".into()).spawn(move || {
            let item = match GraphicsCapturePicker::pick_item() {
                Ok(Some(item)) => item,
                Ok(None) | Err(PickError::Canceled) => {
                    let _ = ready_tx.send(Err(anyhow!(CANCELED)));
                    return;
                }
                Err(e) => {
                    let _ = ready_tx.send(Err(anyhow!("Screen sharing isn't available on this computer ({e}).")));
                    return;
                }
            };
            let target = find_target(&item.item);
            let settings = Settings::new(
                item,
                CursorCaptureSettings::WithCursor,
                DrawBorderSettings::Default,
                SecondaryWindowSettings::Default,
                MinimumUpdateIntervalSettings::Default,
                DirtyRegionSettings::Default,
                ColorFormat::Bgra8,
                shared,
            );
            let _ = ready_tx.send(Ok(target));
            if let Err(e) = Handler::start(settings) {
                log::warn!("screen capture stopped: {e}");
            }
            let _ = closed_tx.send(true);
        })?;
        let target = ready_rx.await.map_err(|_| anyhow!("Screen capture couldn't start."))??;
        Ok(Capture { frames, closed, target, _stop: Box::new(Stop { thread, stop }) })
    }

    /// Which screen or window the picker's item is. The picker doesn't say, so make an item
    /// for each screen and window and compare names and sizes; None unless exactly one matches.
    fn find_target(item: &GraphicsCaptureItem) -> Option<Target> {
        // Physical pixels, as the remote-control thread uses; restored afterwards.
        struct Dpi(DPI_AWARENESS_CONTEXT);
        impl Drop for Dpi {
            fn drop(&mut self) {
                unsafe { SetThreadDpiAwarenessContext(self.0) };
            }
        }
        let _dpi = Dpi(unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) });
        let (name, size) = (item.DisplayName().ok()?, item.Size().ok()?);
        let same = |i: windows::core::Result<GraphicsCaptureItem>| {
            i.ok().is_some_and(|i| i.DisplayName().ok() == Some(name.clone()) && i.Size().ok() == Some(size))
        };
        let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>().ok()?;
        let mut found = Vec::new();
        for m in Monitor::enumerate().unwrap_or_default() {
            let h = HMONITOR(m.as_raw_hmonitor());
            if !same(unsafe { interop.CreateForMonitor(h) }) {
                continue;
            }
            let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            if unsafe { GetMonitorInfoW(h, &mut info) }.as_bool() {
                let r = info.rcMonitor;
                found.push(Target::Screen { x: r.left, y: r.top, w: r.right - r.left, h: r.bottom - r.top });
            }
        }
        if found.is_empty() {
            for w in Window::enumerate().unwrap_or_default() {
                let h = HWND(w.as_raw_hwnd());
                if w.title().ok().as_deref() == Some(&name.to_string()) && same(unsafe { interop.CreateForWindow(h) }) {
                    found.push(Target::Window(h.0 as isize));
                }
            }
        }
        log::info!("sharing \"{name}\" {}x{}: {}", size.Width, size.Height, match found.len() {
            1 => "remote control possible",
            0 => "not found, no remote control",
            _ => "ambiguous, no remote control",
        });
        (found.len() == 1).then(|| found[0])
    }
}

/// Test source: an animated 640x360 picture at about 20 fps.
#[cfg(test)]
pub struct FakeSource;

#[cfg(test)]
impl ScreenSource for FakeSource {
    fn start(&self) -> CaptureFuture {
        Box::pin(async {
            let (tx, frames) = watch::channel(None);
            let (closed_tx, closed) = watch::channel(false);
            let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let s2 = stop.clone();
            std::thread::spawn(move || {
                let (w, h) = (640usize, 360usize);
                let mut t = 0usize;
                while !s2.load(std::sync::atomic::Ordering::SeqCst) {
                    let mut data = vec![0u8; w * h * 4];
                    for y in 0..h {
                        for x in 0..w {
                            let i = (y * w + x) * 4;
                            // Background B=50 G=50 R=200, with a white bar moving across.
                            let bar = (x + 640 - (t * 8) % 640) % 640 < 40;
                            let (b, g, r) = if bar { (255, 255, 255) } else { (50, 50, 200) };
                            data[i..i + 4].copy_from_slice(&[b, g, r, 255]);
                        }
                    }
                    let _ = tx.send(Some(Arc::new(RawFrame { width: w, height: h, stride: w * 4, format: PixFmt::Bgrx, data })));
                    t += 1;
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                let _ = closed_tx.send(true);
            });
            struct StopGuard(Arc<std::sync::atomic::AtomicBool>);
            impl Drop for StopGuard {
                fn drop(&mut self) {
                    self.0.store(true, std::sync::atomic::Ordering::SeqCst);
                }
            }
            let target = Some(crate::control::Target::Screen { x: 0, y: 0, w: 640, h: 360 });
            Ok(Capture { frames, closed, target, _stop: Box::new(StopGuard(stop)) })
        })
    }
}

/// Test source: a detailed 1920x1080 picture panning at 60 fps that cuts to a completely
/// different one every second (like scene changes in a film).
#[cfg(test)]
pub struct SceneCutSource;

#[cfg(test)]
impl ScreenSource for SceneCutSource {
    fn start(&self) -> CaptureFuture {
        Box::pin(async {
            let (tx, frames) = watch::channel(None);
            let (closed_tx, closed) = watch::channel(false);
            let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let s2 = stop.clone();
            std::thread::spawn(move || {
                let (w, h, extra) = (1920usize, 1080usize, 400usize);
                let tw = w + extra;
                let texture = |seed: u32| -> Vec<u8> {
                    let mut s = seed.wrapping_mul(2654435761) | 1;
                    let mut d = vec![0u8; tw * h * 4];
                    for y in 0..h {
                        for x in 0..tw {
                            s ^= s << 13;
                            s ^= s >> 17;
                            s ^= s << 5;
                            let n = (s % 60) as i32;
                            let base = ((x * (seed as usize + 1) + y * 3) / 9 % 200) as i32;
                            let c = |k: i32| (base + n + k).clamp(0, 255) as u8;
                            d[(y * tw + x) * 4..(y * tw + x) * 4 + 4].copy_from_slice(&[c(seed as i32 * 30), c(40), c(-30), 255]);
                        }
                    }
                    d
                };
                let scenes = [texture(1), texture(5), texture(3)];
                let start = std::time::Instant::now();
                let mut t = 0usize;
                while !s2.load(std::sync::atomic::Ordering::SeqCst) {
                    let src = &scenes[(t / 60) % scenes.len()];
                    let off = (t * 2) % extra;
                    let mut data = Vec::with_capacity(w * h * 4);
                    for y in 0..h {
                        data.extend_from_slice(&src[(y * tw + off) * 4..(y * tw + off + w) * 4]);
                    }
                    let _ = tx.send(Some(Arc::new(RawFrame { width: w, height: h, stride: w * 4, format: PixFmt::Bgrx, data })));
                    t += 1;
                    let due = start + std::time::Duration::from_micros(t as u64 * 16_667);
                    std::thread::sleep(due.saturating_duration_since(std::time::Instant::now()));
                }
                let _ = closed_tx.send(true);
            });
            struct StopGuard(Arc<std::sync::atomic::AtomicBool>);
            impl Drop for StopGuard {
                fn drop(&mut self) {
                    self.0.store(true, std::sync::atomic::Ordering::SeqCst);
                }
            }
            Ok(Capture { frames, closed, target: None, _stop: Box::new(StopGuard(stop)) })
        })
    }
}

#[cfg(all(test, target_os = "linux"))]
mod real_tests {
    use super::*;

    /// Asks the desktop for a screen (pick one in the dialog), then records 3 seconds
    /// and encodes it. Run with: cargo test real_screen_capture -- --ignored --nocapture
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn real_screen_capture() {
        let mut cap = SystemSource.start().await.expect("capture starts");
        let t0 = std::time::Instant::now();
        let (mut n, mut info, mut enc, mut encoded, mut enc_ms) = (0, String::new(), None, 0usize, 0f64);
        while t0.elapsed() < std::time::Duration::from_secs(3) {
            if tokio::time::timeout(std::time::Duration::from_secs(1), cap.frames.changed()).await.is_err() {
                continue; // screen didn't change
            }
            let Some(f) = cap.frames.borrow_and_update().clone() else { continue };
            n += 1;
            info = format!("{}x{} stride {} {:?}", f.width, f.height, f.stride, f.format);
            let t = std::time::Instant::now();
            if let Some(e) = crate::video::VideoEncoder::encode(&mut enc, &f, n == 1, crate::video::ShareMode::Smooth, crate::video::BITRATE_AUTO, t0.elapsed().as_millis() as u64).unwrap() {
                encoded += e.data.len();
            }
            enc_ms += t.elapsed().as_secs_f64() * 1000.0;
        }
        println!("frames: {n} in 3 s ({info}); encode {:.1} ms/frame; {:.2} Mbit/s",
            enc_ms / n.max(1) as f64, encoded as f64 * 8.0 / 3.0 / 1e6);
        assert!(n > 0, "got frames");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn halves_4k_while_copying() {
        let (w, h, stride) = (3840, 2160, 3840 * 4 + 64);
        let mut src = vec![0u8; stride * h];
        for y in 0..h {
            for x in 0..w {
                // A 2×2 checker of two shades averages to the middle one.
                let v = if (x + y) % 2 == 0 { 100 } else { 50 };
                src[y * stride + x * 4..y * stride + x * 4 + 4].copy_from_slice(&[v, 200, 10, 255]);
            }
        }
        let t = std::time::Instant::now();
        let f = RawFrame::from_mapped(&src, w, h, stride, PixFmt::Bgrx).unwrap();
        println!("4K halved in {:.1} ms", t.elapsed().as_secs_f64() * 1000.0);
        assert_eq!((f.width, f.height, f.stride, f.data.len()), (1920, 1080, 1920 * 4, 1920 * 1080 * 4));
        assert!(f.data.chunks(4).all(|p| p == [75, 200, 10, 255]), "averaged");

        // Narrower frames are copied as they are; a short last row is fine.
        let small = vec![7u8; 1920 * 4 * 1079 + 1920 * 4];
        let f = RawFrame::from_mapped(&small, 1920, 1080, 1920 * 4, PixFmt::Rgbx).unwrap();
        assert_eq!((f.width, f.height, f.data.len()), (1920, 1080, small.len()));
        assert!(RawFrame::from_mapped(&small[..100], 1920, 1080, 1920 * 4, PixFmt::Rgbx).is_none(), "too short");
    }
}
