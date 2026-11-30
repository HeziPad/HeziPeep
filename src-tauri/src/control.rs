//! Remote control of a shared screen: input events from the allowed viewer, injected on
//! the sharer's PC (Windows for now; see `screen/remote.rs` for who may control).
//!
//! Positions are fractions of the shared picture, so they don't depend on the viewer's
//! window size or on a 4K screen being halved for sending. Keys are physical key
//! positions (`KeyboardEvent.code`) sent as scan codes, so the sharer's keyboard layout
//! applies (typing Hebrew or English works as on their own keyboard).
//!
//! The sharer's own mouse and keyboard win: for `LOCAL_GRACE` after they touch them,
//! remote presses and moves are ignored (releases still go through).

use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
#[cfg(test)]
use std::sync::Mutex;

/// Remote input pauses this long after the sharer's own input.
#[cfg_attr(not(windows), allow(dead_code))]
pub const LOCAL_GRACE_MS: u64 = 1000;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum InputEvent {
    /// Pointer position as a fraction of the shared picture (0..=1 each way).
    Move { x: f32, y: f32 },
    /// Browser button numbers: 0 left, 1 middle, 2 right, 3 back, 4 forward.
    Button { b: u8, down: bool },
    /// Scrolling in wheel units (120 = one notch); positive `dy` scrolls down, `dx` right.
    Wheel { dx: i32, dy: i32 },
    /// A key by its position (`KeyboardEvent.code`, e.g. "KeyA", "ShiftLeft").
    Key { code: String, down: bool },
}

impl InputEvent {
    pub fn valid(&self) -> bool {
        match self {
            InputEvent::Move { x, y } => x.is_finite() && y.is_finite(),
            InputEvent::Button { b, .. } => *b <= 4,
            InputEvent::Wheel { dx, dy } => dx.abs() <= 120 * 100 && dy.abs() <= 120 * 100,
            InputEvent::Key { code, .. } => scancode(code).is_some(),
        }
    }

    /// Starts something (as opposed to releasing): ignored while the sharer uses their PC.
    #[cfg_attr(not(windows), allow(dead_code))]
    fn starts(&self) -> bool {
        match self {
            InputEvent::Button { down, .. } | InputEvent::Key { down, .. } => *down,
            _ => true,
        }
    }
}

/// What a share shows, so pointer positions can be placed on the desktop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    /// A screen at this place on the desktop (pixels).
    #[cfg_attr(not(any(windows, test)), allow(dead_code))]
    Screen { x: i32, y: i32, w: i32, h: i32 },
    /// A window (its handle); where it is gets read for every event, so moving it is fine.
    #[cfg_attr(not(windows), allow(dead_code))]
    Window(isize),
}

pub trait InputBackend: Send + Sync {
    /// Whether a share of `target` (None: unknown) can be controlled.
    fn supports(&self, target: Option<Target>) -> bool;
    /// Start injecting input. Dropping the session releases every key and button it holds.
    fn start(&self, target: Option<Target>) -> Result<Box<dyn InputSession>>;
}

pub trait InputSession: Send {
    /// Must not block.
    fn inject(&mut self, e: InputEvent);
    /// The sharer used their own mouse or keyboard just now; remote input waits.
    fn paused(&self) -> bool;
}

/// The input backend for this system.
pub fn system() -> Arc<dyn InputBackend> {
    #[cfg(windows)]
    {
        Arc::new(win::WinInput)
    }
    #[cfg(not(windows))]
    {
        if std::env::var_os("HEZIPEEP_FAKE_CONTROL").is_some_and(|v| v == "1") {
            Arc::new(LogInput)
        } else {
            Arc::new(NoInput)
        }
    }
}

/// Systems where we can't inject input yet.
#[cfg_attr(windows, allow(dead_code))]
pub struct NoInput;

impl InputBackend for NoInput {
    fn supports(&self, _: Option<Target>) -> bool {
        false
    }
    fn start(&self, _: Option<Target>) -> Result<Box<dyn InputSession>> {
        anyhow::bail!("Remote control isn't supported on this system yet.")
    }
}

/// Logs input instead of injecting it (`HEZIPEEP_FAKE_CONTROL=1`), to try the whole flow
/// between two copies on Linux.
#[cfg_attr(windows, allow(dead_code))]
pub struct LogInput;

impl InputBackend for LogInput {
    fn supports(&self, _: Option<Target>) -> bool {
        true
    }
    fn start(&self, target: Option<Target>) -> Result<Box<dyn InputSession>> {
        log::info!("remote control started ({target:?})");
        Ok(Box::new(LogSession))
    }
}

struct LogSession;

impl InputSession for LogSession {
    fn inject(&mut self, e: InputEvent) {
        log::info!("remote input: {e:?}");
    }
    fn paused(&self) -> bool {
        false
    }
}

impl Drop for LogSession {
    fn drop(&mut self) {
        log::info!("remote control ended");
    }
}

/// Test backend: records events; `open` counts live sessions, `paused` pauses them.
#[cfg(test)]
#[derive(Default, Clone)]
pub struct FakeInput {
    pub events: Arc<Mutex<Vec<InputEvent>>>,
    pub open: Arc<std::sync::atomic::AtomicUsize>,
    pub paused: Arc<std::sync::atomic::AtomicBool>,
}

#[cfg(test)]
impl InputBackend for FakeInput {
    fn supports(&self, target: Option<Target>) -> bool {
        target.is_some()
    }
    fn start(&self, _: Option<Target>) -> Result<Box<dyn InputSession>> {
        self.open.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(Box::new(FakeSession(self.clone())))
    }
}

#[cfg(test)]
struct FakeSession(FakeInput);

#[cfg(test)]
impl InputSession for FakeSession {
    fn inject(&mut self, e: InputEvent) {
        self.0.events.lock().unwrap().push(e);
    }
    fn paused(&self) -> bool {
        self.0.paused.load(std::sync::atomic::Ordering::SeqCst)
    }
}

#[cfg(test)]
impl Drop for FakeSession {
    fn drop(&mut self) {
        self.0.open.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// Set-1 scan code of a key (`KeyboardEvent.code`), and whether it is an extended (E0) key.
pub fn scancode(code: &str) -> Option<(u16, bool)> {
    let k = |s: u16| Some((s, false));
    let e = |s: u16| Some((s, true));
    match code {
        "Escape" => k(0x01),
        "Digit1" => k(0x02),
        "Digit2" => k(0x03),
        "Digit3" => k(0x04),
        "Digit4" => k(0x05),
        "Digit5" => k(0x06),
        "Digit6" => k(0x07),
        "Digit7" => k(0x08),
        "Digit8" => k(0x09),
        "Digit9" => k(0x0A),
        "Digit0" => k(0x0B),
        "Minus" => k(0x0C),
        "Equal" => k(0x0D),
        "Backspace" => k(0x0E),
        "Tab" => k(0x0F),
        "KeyQ" => k(0x10),
        "KeyW" => k(0x11),
        "KeyE" => k(0x12),
        "KeyR" => k(0x13),
        "KeyT" => k(0x14),
        "KeyY" => k(0x15),
        "KeyU" => k(0x16),
        "KeyI" => k(0x17),
        "KeyO" => k(0x18),
        "KeyP" => k(0x19),
        "BracketLeft" => k(0x1A),
        "BracketRight" => k(0x1B),
        "Enter" => k(0x1C),
        "ControlLeft" => k(0x1D),
        "KeyA" => k(0x1E),
        "KeyS" => k(0x1F),
        "KeyD" => k(0x20),
        "KeyF" => k(0x21),
        "KeyG" => k(0x22),
        "KeyH" => k(0x23),
        "KeyJ" => k(0x24),
        "KeyK" => k(0x25),
        "KeyL" => k(0x26),
        "Semicolon" => k(0x27),
        "Quote" => k(0x28),
        "Backquote" => k(0x29),
        "ShiftLeft" => k(0x2A),
        "Backslash" => k(0x2B),
        "KeyZ" => k(0x2C),
        "KeyX" => k(0x2D),
        "KeyC" => k(0x2E),
        "KeyV" => k(0x2F),
        "KeyB" => k(0x30),
        "KeyN" => k(0x31),
        "KeyM" => k(0x32),
        "Comma" => k(0x33),
        "Period" => k(0x34),
        "Slash" => k(0x35),
        "ShiftRight" => k(0x36),
        "NumpadMultiply" => k(0x37),
        "AltLeft" => k(0x38),
        "Space" => k(0x39),
        "CapsLock" => k(0x3A),
        "F1" => k(0x3B),
        "F2" => k(0x3C),
        "F3" => k(0x3D),
        "F4" => k(0x3E),
        "F5" => k(0x3F),
        "F6" => k(0x40),
        "F7" => k(0x41),
        "F8" => k(0x42),
        "F9" => k(0x43),
        "F10" => k(0x44),
        // Injected with the extended flag, or Windows reads it as Pause.
        "NumLock" => e(0x45),
        "ScrollLock" => k(0x46),
        "Numpad7" => k(0x47),
        "Numpad8" => k(0x48),
        "Numpad9" => k(0x49),
        "NumpadSubtract" => k(0x4A),
        "Numpad4" => k(0x4B),
        "Numpad5" => k(0x4C),
        "Numpad6" => k(0x4D),
        "NumpadAdd" => k(0x4E),
        "Numpad1" => k(0x4F),
        "Numpad2" => k(0x50),
        "Numpad3" => k(0x51),
        "Numpad0" => k(0x52),
        "NumpadDecimal" => k(0x53),
        "IntlBackslash" => k(0x56),
        "F11" => k(0x57),
        "F12" => k(0x58),
        "IntlRo" => k(0x73),
        "IntlYen" => k(0x7D),
        "NumpadEnter" => e(0x1C),
        "ControlRight" => e(0x1D),
        "NumpadDivide" => e(0x35),
        "PrintScreen" => e(0x37),
        "AltRight" => e(0x38),
        "Home" => e(0x47),
        "ArrowUp" => e(0x48),
        "PageUp" => e(0x49),
        "ArrowLeft" => e(0x4B),
        "ArrowRight" => e(0x4D),
        "End" => e(0x4F),
        "ArrowDown" => e(0x50),
        "PageDown" => e(0x51),
        "Insert" => e(0x52),
        "Delete" => e(0x53),
        "MetaLeft" | "OSLeft" => e(0x5B),
        "MetaRight" | "OSRight" => e(0x5C),
        "ContextMenu" => e(0x5D),
        "AudioVolumeMute" | "VolumeMute" => e(0x20),
        "AudioVolumeDown" | "VolumeDown" => e(0x2E),
        "AudioVolumeUp" | "VolumeUp" => e(0x30),
        "MediaPlayPause" => e(0x22),
        "MediaStop" => e(0x24),
        "MediaTrackNext" => e(0x19),
        "MediaTrackPrevious" => e(0x10),
        _ => None,
    }
}

/// Where a fraction of the shared picture lands on the desktop.
#[cfg_attr(not(windows), allow(dead_code))]
fn place(rect: (i32, i32, i32, i32), x: f32, y: f32) -> (i32, i32) {
    let (left, top, w, h) = rect;
    let px = left + (x.clamp(0.0, 1.0) * (w - 1).max(0) as f32).round() as i32;
    let py = top + (y.clamp(0.0, 1.0) * (h - 1).max(0) as f32).round() as i32;
    (px, py)
}

/// A desktop pixel in `SendInput`'s absolute units (0..=65535 across all screens).
#[cfg_attr(not(windows), allow(dead_code))]
fn absolute(p: (i32, i32), virt: (i32, i32, i32, i32)) -> (i32, i32) {
    let (vx, vy, vw, vh) = virt;
    let f = |v: i32, origin: i32, span: i32| (((v - origin) as f64 * 65535.0) / (span - 1).max(1) as f64).round().clamp(0.0, 65535.0) as i32;
    (f(p.0, vx, vw), f(p.1, vy, vh))
}

#[cfg(windows)]
mod win {
    use super::*;
    use std::collections::HashSet;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TrySendError};
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::SystemInformation::GetTickCount64;
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::HiDpi::{SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_EXTENDEDKEY,
        KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN,
        MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN,
        MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL, MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP,
        MOUSEINPUT, MOUSE_EVENT_FLAGS, VIRTUAL_KEY,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, DispatchMessageW, GetMessageW, GetSystemMetrics, GetWindowRect, IsIconic, IsWindow,
        PostThreadMessageW, SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, KBDLLHOOKSTRUCT, LLKHF_INJECTED,
        LLMHF_INJECTED, MSG, MSLLHOOKSTRUCT, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
        SM_YVIRTUALSCREEN, WH_KEYBOARD_LL, WH_MOUSE_LL, WM_QUIT,
    };

    /// When the sharer last used their own mouse or keyboard (`GetTickCount64`, ms).
    static LAST_LOCAL: AtomicU64 = AtomicU64::new(0);

    fn now_ms() -> u64 {
        unsafe { GetTickCount64() }
    }

    fn local_recently() -> bool {
        let last = LAST_LOCAL.load(Ordering::Relaxed);
        last != 0 && now_ms().saturating_sub(last) < LOCAL_GRACE_MS
    }

    unsafe extern "system" fn mouse_hook(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
        if code >= 0 {
            let info = unsafe { &*(l.0 as *const MSLLHOOKSTRUCT) };
            if info.flags & LLMHF_INJECTED == 0 {
                LAST_LOCAL.store(now_ms(), Ordering::Relaxed);
            }
        }
        unsafe { CallNextHookEx(None, code, w, l) }
    }

    unsafe extern "system" fn key_hook(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
        if code >= 0 {
            let info = unsafe { &*(l.0 as *const KBDLLHOOKSTRUCT) };
            if info.flags.0 & LLKHF_INJECTED.0 == 0 {
                LAST_LOCAL.store(now_ms(), Ordering::Relaxed);
            }
        }
        unsafe { CallNextHookEx(None, code, w, l) }
    }

    /// Notices the sharer's own input: low-level hooks on a thread with a message loop
    /// (the hooks only run while it pumps messages).
    struct Hooks {
        thread: u32,
    }

    impl Hooks {
        fn start() -> Option<Hooks> {
            let (tx, rx) = std::sync::mpsc::channel::<u32>();
            std::thread::Builder::new()
                .name("hezipeep-control-hooks".into())
                .spawn(move || unsafe {
                    let module = GetModuleHandleW(None).ok();
                    let m = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), module.map(Into::into), 0);
                    let k = SetWindowsHookExW(WH_KEYBOARD_LL, Some(key_hook), module.map(Into::into), 0);
                    if m.is_err() || k.is_err() {
                        log::warn!("input hooks unavailable; the sharer's own input won't pause remote control");
                    }
                    let _ = tx.send(GetCurrentThreadId());
                    let mut msg = MSG::default();
                    while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                    if let Ok(h) = m {
                        let _ = UnhookWindowsHookEx(h);
                    }
                    if let Ok(h) = k {
                        let _ = UnhookWindowsHookEx(h);
                    }
                })
                .ok()?;
            let thread = rx.recv_timeout(std::time::Duration::from_secs(2)).ok()?;
            Some(Hooks { thread })
        }
    }

    impl Drop for Hooks {
        fn drop(&mut self) {
            let _ = unsafe { PostThreadMessageW(self.thread, WM_QUIT, WPARAM(0), LPARAM(0)) };
        }
    }

    pub struct WinInput;

    impl InputBackend for WinInput {
        fn supports(&self, target: Option<Target>) -> bool {
            target.is_some()
        }

        fn start(&self, target: Option<Target>) -> Result<Box<dyn InputSession>> {
            let target = target.ok_or_else(|| anyhow::anyhow!("Can't tell where the shared screen is."))?;
            LAST_LOCAL.store(0, Ordering::Relaxed);
            let hooks = Hooks::start();
            let (tx, rx) = sync_channel::<InputEvent>(1024);
            std::thread::Builder::new().name("hezipeep-control".into()).spawn(move || inject_loop(target, rx))?;
            Ok(Box::new(WinSession { tx, _hooks: hooks }))
        }
    }

    struct WinSession {
        tx: SyncSender<InputEvent>,
        _hooks: Option<Hooks>,
    }

    impl InputSession for WinSession {
        fn inject(&mut self, e: InputEvent) {
            if let Err(TrySendError::Full(e)) = self.tx.try_send(e) {
                log::debug!("remote input queue full, dropped {e:?}");
            }
        }
        fn paused(&self) -> bool {
            local_recently()
        }
    }

    /// Keys and buttons we pressed and haven't released yet.
    #[derive(Default)]
    struct Held {
        keys: HashSet<(u16, bool)>,
        buttons: [bool; 5],
    }

    fn send(inputs: &[INPUT]) {
        let n = unsafe { SendInput(inputs, std::mem::size_of::<INPUT>() as i32) };
        if (n as usize) < inputs.len() {
            // Blocked by Windows, e.g. an elevated window (Task Manager, UAC) has focus.
            log::debug!("SendInput injected {n} of {}", inputs.len());
        }
    }

    fn mouse(flags: MOUSE_EVENT_FLAGS, dx: i32, dy: i32, data: i32) -> INPUT {
        INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 { mi: MOUSEINPUT { dx, dy, mouseData: data as u32, dwFlags: flags, time: 0, dwExtraInfo: 0 } },
        }
    }

    fn key(scan: u16, ext: bool, down: bool) -> INPUT {
        let mut flags: KEYBD_EVENT_FLAGS = KEYEVENTF_SCANCODE;
        if ext {
            flags |= KEYEVENTF_EXTENDEDKEY;
        }
        if !down {
            flags |= KEYEVENTF_KEYUP;
        }
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VIRTUAL_KEY(0), wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: 0 } },
        }
    }

    fn button(b: u8, down: bool) -> INPUT {
        const XBUTTON1: i32 = 1;
        const XBUTTON2: i32 = 2;
        let (flags, data) = match (b, down) {
            (0, true) => (MOUSEEVENTF_LEFTDOWN, 0),
            (0, false) => (MOUSEEVENTF_LEFTUP, 0),
            (1, true) => (MOUSEEVENTF_MIDDLEDOWN, 0),
            (1, false) => (MOUSEEVENTF_MIDDLEUP, 0),
            (2, true) => (MOUSEEVENTF_RIGHTDOWN, 0),
            (2, false) => (MOUSEEVENTF_RIGHTUP, 0),
            (3, true) => (MOUSEEVENTF_XDOWN, XBUTTON1),
            (3, false) => (MOUSEEVENTF_XUP, XBUTTON1),
            (_, true) => (MOUSEEVENTF_XDOWN, XBUTTON2),
            (_, false) => (MOUSEEVENTF_XUP, XBUTTON2),
        };
        mouse(flags, 0, 0, data)
    }

    /// Where the shared screen or window is now (left, top, width, height), in pixels.
    fn target_rect(t: Target) -> Option<(i32, i32, i32, i32)> {
        match t {
            Target::Screen { x, y, w, h } => Some((x, y, w, h)),
            Target::Window(h) => unsafe {
                let hwnd = HWND(h as *mut std::ffi::c_void);
                if !IsWindow(Some(hwnd)).as_bool() || IsIconic(hwnd).as_bool() {
                    return None;
                }
                let mut r = RECT::default();
                // The visible frame (GetWindowRect includes the invisible resize borders).
                if DwmGetWindowAttribute(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut RECT as *mut _, std::mem::size_of::<RECT>() as u32)
                    .is_err()
                {
                    GetWindowRect(hwnd, &mut r).ok()?;
                }
                Some((r.left, r.top, r.right - r.left, r.bottom - r.top))
            },
        }
    }

    fn virtual_screen() -> (i32, i32, i32, i32) {
        unsafe {
            (
                GetSystemMetrics(SM_XVIRTUALSCREEN),
                GetSystemMetrics(SM_YVIRTUALSCREEN),
                GetSystemMetrics(SM_CXVIRTUALSCREEN),
                GetSystemMetrics(SM_CYVIRTUALSCREEN),
            )
        }
    }

    fn inject_loop(target: Target, rx: Receiver<InputEvent>) {
        // Physical pixels, matching what the capture delivers, on every monitor scale.
        unsafe {
            let _ = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        }
        let mut held = Held::default();
        for e in rx {
            if e.starts() && local_recently() {
                continue;
            }
            match e {
                InputEvent::Move { x, y } => {
                    let Some(rect) = target_rect(target) else { continue };
                    let (ax, ay) = absolute(place(rect, x, y), virtual_screen());
                    send(&[mouse(MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK, ax, ay, 0)]);
                }
                InputEvent::Button { b, down } => {
                    let b = b.min(4);
                    // A release only for a press we made (a press may have been skipped).
                    if held.buttons[b as usize] != down {
                        held.buttons[b as usize] = down;
                        send(&[button(b, down)]);
                    }
                }
                InputEvent::Wheel { dx, dy } => {
                    if dy != 0 {
                        send(&[mouse(MOUSEEVENTF_WHEEL, 0, 0, -dy)]);
                    }
                    if dx != 0 {
                        send(&[mouse(MOUSEEVENTF_HWHEEL, 0, 0, dx)]);
                    }
                }
                InputEvent::Key { code, down } => {
                    let Some((scan, ext)) = scancode(&code) else { continue };
                    if down {
                        // Repeats while held are how auto-repeat works: send them all.
                        held.keys.insert((scan, ext));
                    } else if !held.keys.remove(&(scan, ext)) {
                        continue;
                    }
                    send(&[key(scan, ext, down)]);
                }
            }
        }
        // Control ended: let go of everything, so no Ctrl or mouse button stays down.
        let mut ups: Vec<INPUT> = held.keys.drain().map(|(s, e)| key(s, e, false)).collect();
        ups.extend((0..5u8).filter(|b| held.buttons[*b as usize]).map(|b| button(b, false)));
        if !ups.is_empty() {
            send(&ups);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scancodes_are_unique() {
        let codes = [
            "Escape", "Digit1", "Digit0", "Minus", "Equal", "Backspace", "Tab", "KeyQ", "KeyP", "Enter", "ControlLeft", "KeyA",
            "KeyL", "Semicolon", "Quote", "Backquote", "ShiftLeft", "Backslash", "KeyZ", "KeyM", "Comma", "Period", "Slash",
            "ShiftRight", "AltLeft", "Space", "CapsLock", "F1", "F10", "F11", "F12", "NumpadEnter", "ControlRight", "AltRight",
            "Home", "End", "ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight", "PageUp", "PageDown", "Insert", "Delete",
            "MetaLeft", "ContextMenu", "Numpad0", "NumpadDecimal", "NumLock", "PrintScreen", "NumpadMultiply",
        ];
        let mut seen = std::collections::HashSet::new();
        for c in codes {
            let s = scancode(c).unwrap_or_else(|| panic!("{c} has no scan code"));
            assert!(seen.insert(s), "{c} shares {s:?}");
        }
        assert_eq!(scancode("KeyA"), Some((0x1E, false)));
        assert_eq!(scancode("ArrowUp"), Some((0x48, true)));
        assert!(scancode("Fn").is_none());
    }

    #[test]
    fn positions_map_onto_the_desktop() {
        // Second screen to the left of the main one, 125 % scaled sizes don't matter here.
        let rect = (-1920, 0, 1920, 1080);
        assert_eq!(place(rect, 0.0, 0.0), (-1920, 0));
        assert_eq!(place(rect, 1.0, 1.0), (-1, 1079));
        assert_eq!(place(rect, 2.0, -1.0), (-1, 0), "clamped to the shared screen");
        let virt = (-1920, 0, 3840, 1080);
        assert_eq!(absolute((-1920, 0), virt), (0, 0));
        assert_eq!(absolute((1919, 1079), virt), (65535, 65535));
        assert_eq!(absolute((0, 540), virt).0, 32776);
    }

    #[test]
    fn events_are_checked() {
        assert!(InputEvent::Move { x: 0.5, y: 0.5 }.valid());
        assert!(!InputEvent::Move { x: f32::NAN, y: 0.5 }.valid());
        assert!(!InputEvent::Button { b: 9, down: true }.valid());
        assert!(!InputEvent::Key { code: "Nope".into(), down: true }.valid());
        let json = serde_json::to_string(&InputEvent::Key { code: "KeyA".into(), down: true }).unwrap();
        assert_eq!(json, r#"{"t":"key","code":"KeyA","down":true}"#);
    }
}
